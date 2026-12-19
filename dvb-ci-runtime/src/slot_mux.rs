//! CI-slot multiplexer (#5080): services from several transport streams
//! through one CI slot.
//!
//! [`CaDescrambler`](crate::descrambler::CaDescrambler) is one slot = one
//! input TS. A host with more tuners (or more muxes) than CI slots merges
//! services from several sources into one slot with [`CiSlotMux`], which
//! owns the PID and programme-number translation on both sides of the CAM:
//!
//! - **Write path** ([`CiSlotMux::write_packet`]): each `(source, PID)`
//!   packet is written to the CAM exactly once, whatever the number of
//!   selected services of that source listing the PID, its transport header
//!   PID rewritten to the slot PID ([`SlotPidMap`], ISO/IEC 13818-1 §2.4.3.2
//!   Table 2-2 header; §2.4.3.3).
//! - **Control path** ([`CiSlotMux::add_service`] and friends): one `ca_pmt`
//!   per selected programme, built with [`dvb_ci::builder`] (EN 50221
//!   §8.4.3.4 Table 25) from a PMT whose programme number, elementary stream
//!   PIDs and `CA_descriptor` `CA_PID`s (ISO/IEC 13818-1 §2.6.16) are
//!   rewritten to the slot's numbers, sent as `only`/`add`/`update` +
//!   `ok_descrambling` and, on deselect, `update` + `not_selected`.
//! - **Read path** ([`CiSlotMux::read_back`]): every descrambled packet is
//!   restored to its original PID through the inverse map and delivered once
//!   to each selected service of its source that lists that PID.
//! - **EMM/CAT**: each source's CAT ([`CiSlotMux::set_cat`]) flows under the
//!   same `(source, PID)` rule, so two networks' EMM PIDs do not merge.
//! - **Filtering**: `required_pids` per source — the source's selected
//!   services' ES PIDs, ECM PIDs, EMM PIDs and dedicated PCR PIDs, plus the
//!   source's CAT PID — mirroring
//!   [`CaDescrambler::required_pids`](crate::descrambler::CaDescrambler::required_pids).
//!
//! # Identity when free
//!
//! A slot PID is the source's own PID while that PID is free in the slot; a
//! programme keeps its own number while that number is free. A single-source
//! caller therefore gets byte-identical packets and `ca_pmt`s to the
//! [`CaDescrambler`](crate::descrambler::CaDescrambler) path. A collision
//! allocates from the user PID range (`0x0020..=0x1FFE`, ETSI EN 300 468
//! §5.1.3: `0x0000..=0x001F` are the signalling PIDs; ISO/IEC 13818-1
//! §2.4.3.3 Table 2-3) or the programme-number range (`1..=0xFFFE`,
//! `0x0000` is the NIT), avoiding every PID the slot already uses.
//!
//! An allocation is stable for the life of a selection: it never changes
//! while the service that holds it is selected, so a `ca_pmt` already sent
//! keeps naming the PIDs the CAM is receiving. A collision-allocated mapping
//! is released when its last holder is deselected. A PID that is already
//! carried by an earlier selection (same source or another source) is shared,
//! not re-mapped: the CAM receives it once and the read path demultiplexes
//! it to every selected service listing it, in order, with its continuity
//! counter untouched — one copy on the slot, so the counter stays continuous
//! as long as the source's own stream is.
//!
//! # Usage
//!
//! Drive a slot: select one programme from each of two sources, write their
//! packets to the CAM, read the descrambled slot stream back to the
//! services:
//!
//! ```rust
//! use dvb_ci_runtime::slot_mux::{SlotPidMap, SourceId};
//! use mpeg_ts::pid::Pid;
//! use mpeg_ts::ts::{TS_PACKET_SIZE, TS_SYNC_BYTE, TsHeader};
//!
//! fn packet(pid: Pid, cc: u8, fill: u8) -> [u8; TS_PACKET_SIZE] {
//!     let mut p = [fill; TS_PACKET_SIZE];
//!     let header = TsHeader::parse(&[
//!         TS_SYNC_BYTE,
//!         0x40 | ((pid.value() >> 8) as u8 & 0x1F),
//!         pid.value() as u8,
//!         0x10 | (cc & 0x0F),
//!     ])
//!     .expect("four header bytes");
//!     let bytes = header.to_bytes();
//!     p[..4].copy_from_slice(&bytes);
//!     p
//! }
//!
//! let mut map = SlotPidMap::new();
//! let es = Pid::from_const(0x0100);
//! // First source: PID 0x0100 stays 0x0100.
//! let a = map.bind(SourceId::new(1), es).expect("slot PID");
//! // Second source: the same PID number collides and is remapped.
//! let b = map.bind(SourceId::new(2), es).expect("slot PID");
//! assert_eq!(a, es);
//! assert_ne!(b, es);
//! // The inverse map tells whose packet a read-back slot PID is.
//! assert_eq!(map.source_of(b), Some(SourceId::new(2)));
//! assert_eq!(map.original_pid(b), Some(es));
//! # let _ = packet(es, 0, 0);
//! ```
//!
//! # Driving a real slot
//!
//! [`SlotMuxIo`] wraps one [`CiSlotMux`] with a [`Driver`] and a
//! [`CiDataDevice`], the way [`CaDescrambler`](crate::descrambler::CaDescrambler)
//! wraps a single TS: select services with [`SlotMuxIo::add_service`] (the
//! `ca_pmt` goes out on the driver), feed packets with
//! [`SlotMuxIo::feed_packet`], which returns the descrambled packets
//! delivered per service as [`ServiceDelivery`] values.
//!
//! A host that only drives the control plane with its own [`Driver`] uses
//! [`CiSlotMux`] directly and writes the packets returned by
//! [`CiSlotMux::write_packet`] to its own data device.

use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::time::Duration;

use broadcast_core::reserved::ReservedOnes;
use broadcast_core::{Parse, Serialize};
use dvb_ci::builder::build_ca_pmt;
use dvb_ci::objects::ca_pmt::{CaPmtCmdId, CaPmtListManagement};
use dvb_si::descriptors::DescriptorLoop;
use dvb_si::descriptors::ca::{CaDescriptor, TAG as CA_DESCRIPTOR_TAG};
use dvb_si::tables::cat::CatSection;
use dvb_si::tables::pmt::{
    PMT_RESERVED_LENGTH_BITS, PMT_RESERVED_PID_BITS, PmtSection, PmtStream, StreamType,
};
use dvb_si::tables::{SectionBits, SectionVersion};
use mpeg_ts::pid::Pid;
use mpeg_ts::pid::well_known::{CAT as CAT_PID, NULL as NULL_PID};
use mpeg_ts::ts::{TS_PACKET_SIZE, TS_SYNC_BYTE, TsHeader};

use crate::dataplane::{CiDataDevice, partial_write_progress};
use crate::device::CaDevice;
use crate::driver::Driver;
use crate::event::Notification;
use crate::managed::CaError;

/// The user PID range (ETSI EN 300 468 §5.1.3: `0x0000..=0x001F` carry the
/// signalling tables; the user-defined PIDs above them run to `0x1FFE`).
const USER_PID_FIRST: u16 = 0x0020;
/// Last user PID (`0x1FFE`; `0x1FFF` is the null PID, ISO/IEC 13818-1
/// §2.4.3.3 Table 2-3).
const USER_PID_LAST: u16 = 0x1FFE;
/// First programme number a `ca_pmt` rename may allocate: `0` is reserved for
/// the Network Information Table (ISO/IEC 13818-1 §2.4.4.8).
const PROGRAM_NUMBER_FIRST: u16 = 1;
/// Last programme number a `ca_pmt` rename may allocate.
const PROGRAM_NUMBER_LAST: u16 = 0xFFFE;
/// Whole packets drained from the data device per `read` call in
/// [`SlotMuxIo::feed_packet`]: a batch buffer size, not a wire value.
const READ_BATCH_PACKETS: usize = 32;

/// Caller-defined identity of one input transport stream ("source").
///
/// An opaque number; the caller assigns one per tuner/mux and uses the same
/// value on every packet, PMT, CAT and service key for that stream.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct SourceId(u16);

impl SourceId {
    /// Construct a source id from its 16-bit value.
    #[must_use]
    pub const fn new(value: u16) -> Self {
        Self(value)
    }

    /// The raw value.
    #[must_use]
    pub const fn value(self) -> u16 {
        self.0
    }
}

impl std::fmt::Display for SourceId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.0)
    }
}

/// A 16-bit programme number (`program_number`, ISO/IEC 13818-1 §2.4.4.8).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ProgramNumber(u16);

impl ProgramNumber {
    /// Construct a programme number from its 16-bit value.
    #[must_use]
    pub const fn new(value: u16) -> Self {
        Self(value)
    }

    /// The raw value.
    #[must_use]
    pub const fn value(self) -> u16 {
        self.0
    }
}

impl std::fmt::Display for ProgramNumber {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.0)
    }
}

/// Which input transport stream a service belongs to and its programme
/// number there: the key a host selects, updates and deselects by, and the
/// key a read-back delivery names.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[non_exhaustive]
pub struct ServiceKey {
    /// The source the service is carried on.
    pub source: SourceId,
    /// The service's own `program_number` in that source.
    pub program_number: ProgramNumber,
}

impl ServiceKey {
    /// Construct a service key.
    #[must_use]
    pub const fn new(source: SourceId, program_number: ProgramNumber) -> Self {
        Self {
            source,
            program_number,
        }
    }
}

/// One descrambled packet read back from the slot, addressed to the service
/// whose source carried it.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct ServiceDelivery {
    /// The service the packet belongs to.
    pub service: ServiceKey,
    /// The source's original PID, restored in the packet header.
    pub pid: Pid,
    /// The whole 188-byte packet with its header PID restored.
    pub packet: Vec<u8>,
}

/// One service selected in the slot.
#[derive(Debug, Clone)]
struct SelectedService {
    identity: ServiceKey,
    pmt_raw: Vec<u8>,
    es_pids: Vec<Pid>,
    ca_pids: Vec<Pid>,
    pcr_pid: Pid,
}

/// The injective `(source, PID) -> slot PID` map: identity when the slot PID
/// is free, otherwise allocated from the user PID range; stable while any
/// selection holds the mapping, released when the last holder is deselected.
///
/// A mapping is *shared*: several selections of the same source (or of
/// different sources whose services list a PID the slot already carries) may
/// hold the same slot PID, and the map keeps one slot PID per
/// `(source, PID)` until the last holder unbinds it.
#[derive(Debug, Clone)]
pub struct SlotPidMap {
    forward: BTreeMap<(SourceId, Pid), Pid>,
    reverse: BTreeMap<Pid, (SourceId, Pid)>,
    next_pid: u16,
}

impl Default for SlotPidMap {
    fn default() -> Self {
        Self::new()
    }
}

impl SlotPidMap {
    /// An empty map; the first allocation scans from `0x0020`.
    #[must_use]
    pub fn new() -> Self {
        Self {
            forward: BTreeMap::new(),
            reverse: BTreeMap::new(),
            next_pid: USER_PID_FIRST,
        }
    }

    /// The slot PID for `(source, pid)`: the existing mapping when there is
    /// one (the slot PID never moves under a sent `ca_pmt`), otherwise the
    /// source PID itself when that PID is free in the slot, otherwise a fresh
    /// slot PID from the user range.
    ///
    /// # Errors
    /// [`SlotMuxError::PidSpaceExhausted`] when every user PID is in use.
    pub fn bind(&mut self, source: SourceId, pid: Pid) -> Result<Pid, SlotMuxError> {
        let key = (source, pid);
        if let Some(&slot) = self.forward.get(&key) {
            return Ok(slot);
        }
        let slot = if self.reserve_identity(pid) {
            pid
        } else {
            self.allocate_pid()?
        };
        self.forward.insert(key, slot);
        self.reverse.insert(slot, key);
        Ok(slot)
    }

    /// Release the mapping for `(source, pid)` if it is bound, freeing both
    /// PIDs. Returns the slot PID that was released.
    pub fn release(&mut self, source: SourceId, pid: Pid) -> Option<Pid> {
        let key = (source, pid);
        let slot = self.forward.remove(&key)?;
        self.reverse.remove(&slot);
        Some(slot)
    }

    /// The slot PID for `(source, pid)`, if bound.
    #[must_use]
    pub fn lookup(&self, source: SourceId, pid: Pid) -> Option<Pid> {
        self.forward.get(&(source, pid)).copied()
    }

    /// The `(source, pid)` a slot PID was taken from, if bound.
    #[must_use]
    pub fn inverse(&self, slot_pid: Pid) -> Option<(SourceId, Pid)> {
        self.reverse.get(&slot_pid).copied()
    }

    /// The source whose packets carry this slot PID.
    #[must_use]
    pub fn source_of(&self, slot_pid: Pid) -> Option<SourceId> {
        self.inverse(slot_pid).map(|(source, _)| source)
    }

    /// The source's original PID a slot PID was taken from.
    #[must_use]
    pub fn original_pid(&self, slot_pid: Pid) -> Option<Pid> {
        self.inverse(slot_pid).map(|(_, pid)| pid)
    }

    /// The number of bound `(source, PID)` pairs.
    #[must_use]
    pub fn len(&self) -> usize {
        self.forward.len()
    }

    /// Whether no mapping is bound.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.forward.is_empty()
    }

    /// Whether `pid` may be the identity slot PID of `(source, pid)`: a user
    /// PID that no other pair holds. `0x0000..=0x001F` (signalling, CAT, null)
    /// is excluded.
    fn reserve_identity(&mut self, pid: Pid) -> bool {
        let free_user_pid = (USER_PID_FIRST..=USER_PID_LAST).contains(&pid.value());
        if !free_user_pid {
            return false;
        }
        if self.reverse.contains_key(&pid) {
            return false;
        }
        self.advance_past(pid.value());
        true
    }

    /// Allocate the first free user PID from the rotating cursor; the cursor
    /// is what keeps successive allocations O(1).
    fn allocate_pid(&mut self) -> Result<Pid, SlotMuxError> {
        let span = usize::from(USER_PID_LAST - USER_PID_FIRST) + 1;
        for _ in 0..span {
            let candidate = self.next_pid;
            self.next_pid = if self.next_pid == USER_PID_LAST {
                USER_PID_FIRST
            } else {
                self.next_pid + 1
            };
            if !self.reverse.contains_key(&Pid::from_const(candidate)) {
                return Ok(Pid::from_const(candidate));
            }
        }
        Err(SlotMuxError::PidSpaceExhausted)
    }

    /// Move the cursor past a value that is now in use, so the next scan does
    /// not start on it.
    fn advance_past(&mut self, used: u16) {
        if self.next_pid == used {
            self.next_pid = if used == USER_PID_LAST {
                USER_PID_FIRST
            } else {
                used + 1
            };
        }
    }
}

/// The injective `(source, program_number) -> ca_pmt program_number` map,
/// identity when the number is free in the slot.
#[derive(Debug, Clone)]
struct ProgramNumberMap {
    forward: BTreeMap<(SourceId, ProgramNumber), u16>,
    reverse: BTreeMap<u16, (SourceId, ProgramNumber)>,
    next_number: u16,
}

impl Default for ProgramNumberMap {
    fn default() -> Self {
        Self {
            forward: BTreeMap::new(),
            reverse: BTreeMap::new(),
            next_number: PROGRAM_NUMBER_FIRST,
        }
    }
}

impl ProgramNumberMap {
    fn bind(
        &mut self,
        source: SourceId,
        program_number: ProgramNumber,
    ) -> Result<u16, SlotMuxError> {
        let key = (source, program_number);
        if let Some(&slot) = self.forward.get(&key) {
            return Ok(slot);
        }
        let value = program_number.value();
        let identity_allowed = (PROGRAM_NUMBER_FIRST..=PROGRAM_NUMBER_LAST).contains(&value);
        let slot = if identity_allowed && !self.reverse.contains_key(&value) {
            value
        } else {
            self.allocate()?
        };
        self.forward.insert(key, slot);
        self.reverse.insert(slot, key);
        Ok(slot)
    }

    fn release(&mut self, source: SourceId, program_number: ProgramNumber) -> Option<u16> {
        let key = (source, program_number);
        let slot = self.forward.remove(&key)?;
        self.reverse.remove(&slot);
        Some(slot)
    }

    fn allocate(&mut self) -> Result<u16, SlotMuxError> {
        let span = usize::from(PROGRAM_NUMBER_LAST - PROGRAM_NUMBER_FIRST) + 1;
        for _ in 0..span {
            let candidate = self.next_number;
            self.next_number = if self.next_number == PROGRAM_NUMBER_LAST {
                PROGRAM_NUMBER_FIRST
            } else {
                self.next_number + 1
            };
            if !self.reverse.contains_key(&candidate) {
                return Ok(candidate);
            }
        }
        Err(SlotMuxError::ProgramNumberSpaceExhausted)
    }
}

/// Errors from the CI-slot multiplexer.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum SlotMuxError {
    /// The source already has a selection under this programme number;
    /// updating it is [`CiSlotMux::update_service`].
    #[error("source {source_id} already has programme {program_number} selected")]
    #[non_exhaustive]
    AlreadySelected {
        /// The source.
        source_id: SourceId,
        /// The programme number.
        program_number: ProgramNumber,
    },
    /// The service is not selected in the slot.
    #[error("service {service:?} is not selected")]
    #[non_exhaustive]
    UnknownService {
        /// The service looked up.
        service: ServiceKey,
    },
    /// No PMT was ever registered for the source that a packet or CAT came
    /// from; every source must register before its packets are accepted.
    #[error("source {source_id} is not registered")]
    #[non_exhaustive]
    UnknownSource {
        /// The source looked up.
        source_id: SourceId,
    },
    /// The source has no CAT registered, so its EMM PIDs are unknown.
    #[error("source {source_id} has no CAT")]
    #[non_exhaustive]
    UnknownCat {
        /// The source looked up.
        source_id: SourceId,
    },
    /// Every user PID (`0x0020..=0x1FFE`) is in use in the slot.
    #[error("slot PID space exhausted")]
    PidSpaceExhausted,
    /// Every programme number is in use in the slot.
    #[error("slot programme number space exhausted")]
    ProgramNumberSpaceExhausted,
    /// A packet handed to the mux is not a whole 188-byte packet.
    #[error("packet is {len} bytes, not a whole 188-byte TS packet")]
    #[non_exhaustive]
    NotAligned {
        /// The rejected length.
        len: usize,
    },
    /// A packet's sync byte is not `0x47` (ISO/IEC 13818-1 §2.4.3.3).
    #[error("packet sync byte is 0x{sync:02X}, not 0x47")]
    #[non_exhaustive]
    BadSync {
        /// The byte found where the sync byte belongs.
        sync: u8,
    },
    /// The PMT for a service carries no `CA_descriptor` at programme or ES
    /// level (ISO/IEC 13818-1 §2.6.16), nothing to descramble.
    #[error("PMT for programme {program_number} has no CA_descriptor")]
    #[non_exhaustive]
    NoCaDescriptor {
        /// The programme whose PMT carried no CA info.
        program_number: ProgramNumber,
    },
    /// The PMT could not be serialized back to its raw section form.
    #[error("PMT serialization failed")]
    PmtSerialize,
    /// The CAT's descriptor loop carried a truncated `CA_descriptor`.
    #[error(transparent)]
    Cat(#[from] dvb_si::error::Error),
    /// The `ca_pmt` has no valid wire encoding.
    #[error(transparent)]
    Serialize(#[from] dvb_ci::Error),
    /// Building or sending the `ca_pmt` failed.
    #[error(transparent)]
    Ca(#[from] CaError),
    /// Sending a `ca_pmt` to the control-plane device failed.
    #[error(transparent)]
    Io(#[from] io::Error),
}

/// Why a packet was not written to the CAM by [`CiSlotMux::write_packet`].
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum WriteOutcome {
    /// The packet's `(source, PID)` is not in the source's `required_pids`
    /// and was filtered out.
    Filtered,
    /// The packet was written to the slot, its header PID rewritten to this
    /// slot PID.
    #[non_exhaustive]
    Written {
        /// The slot PID on the packet as written.
        slot_pid: Pid,
    },
}

/// The CI-slot multiplexer: services from several sources through one slot.
///
/// Sans-IO: the caller feeds packets ([`write_packet`](Self::write_packet)),
/// passes the `ca_pmt`s to the CAM control plane and feeds the read-back
/// packets ([`read_back`](Self::read_back)). See the module docs.
#[derive(Debug, Default)]
pub struct CiSlotMux {
    pid_map: SlotPidMap,
    program_map: ProgramNumberMap,
    sources: BTreeSet<SourceId>,
    services: BTreeMap<ServiceKey, SelectedService>,
    source_cat_pid: BTreeMap<SourceId, Pid>,
    source_emm_pids: BTreeMap<SourceId, BTreeSet<Pid>>,
    slot_program_numbers: BTreeMap<ServiceKey, u16>,
}

impl CiSlotMux {
    /// An empty multiplexer with no sources selected.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Register a source's CAT (ISO/IEC 13818-1 §2.4.4.7): its PID and the
    /// EMM PIDs of its `CA_descriptor`s. The CAT PID takes a slot PID under
    /// the same `(source, PID)` rule as every other PID.
    ///
    /// # Errors
    /// [`SlotMuxError::PidSpaceExhausted`] on a full PID space;
    /// [`SlotMuxError::Ca`] wrapping the CAT parse error when the descriptor
    /// loop carries a truncated `CA_descriptor`.
    pub fn set_cat(&mut self, source: SourceId, cat: &CatSection<'_>) -> Result<(), SlotMuxError> {
        let entries = cat.ca_descriptors()?;
        let emms: BTreeSet<Pid> = entries.iter().map(|e| e.ca_pid).collect();
        let mut bound = Vec::new();
        for pid in std::iter::once(CAT_PID).chain(emms.iter().copied()) {
            match self.pid_map.bind(source, pid) {
                Ok(_) => bound.push(pid),
                Err(err) => {
                    for pid in bound {
                        self.release_if_unused(source, pid);
                    }
                    return Err(err);
                }
            }
        }
        self.sources.insert(source);
        self.source_cat_pid.insert(source, CAT_PID);
        let old = self.source_emm_pids.insert(source, emms.clone());
        if let Some(old) = old {
            for pid in old.difference(&emms).copied() {
                self.release_if_unused(source, pid);
            }
        }
        Ok(())
    }

    /// Select a service from a source's PMT: allocate its slot programme
    /// number and slot PIDs and produce its `ca_pmt` to send to the CAM.
    ///
    /// `list_management` is chosen per programme: `only` for the first
    /// selected programme, `add` for every later one (EN 50221 §8.4.3.4
    /// Table 25, matching [`Driver::add_service`](crate::driver::Driver::add_service)).
    ///
    /// # Errors
    /// [`SlotMuxError::NoCaDescriptor`] if the PMT has no `CA_descriptor`;
    /// [`SlotMuxError::AlreadySelected`] if the service is already selected
    /// (use [`update_service`](Self::update_service)); a PID or programme
    /// number space exhaustion; the `ca_pmt` serialization error.
    pub fn add_service(
        &mut self,
        source: SourceId,
        pmt: &PmtSection<'_>,
    ) -> Result<Vec<u8>, SlotMuxError> {
        let key = ServiceKey::new(source, ProgramNumber::new(pmt.program_number));
        if self.services.contains_key(&key) {
            return Err(SlotMuxError::AlreadySelected {
                source_id: source,
                program_number: key.program_number,
            });
        }
        if !has_ca_descriptor(pmt) {
            return Err(SlotMuxError::NoCaDescriptor {
                program_number: key.program_number,
            });
        }
        let list_management = if self.services.is_empty() {
            CaPmtListManagement::Only
        } else {
            CaPmtListManagement::Add
        };
        self.select(source, pmt, list_management, CaPmtCmdId::OkDescrambling)
    }

    /// Re-send the `ca_pmt` for an already-selected service
    /// (`ca_pmt_list_management = update`, `ok_descrambling`, EN 50221
    /// §8.4.3.4 Table 25) after its PMT changed.
    ///
    /// # Errors
    /// [`SlotMuxError::UnknownService`] if the service is not selected;
    /// otherwise as [`add_service`](Self::add_service).
    pub fn update_service(
        &mut self,
        source: SourceId,
        pmt: &PmtSection<'_>,
    ) -> Result<Vec<u8>, SlotMuxError> {
        let key = ServiceKey::new(source, ProgramNumber::new(pmt.program_number));
        if !self.services.contains_key(&key) {
            return Err(SlotMuxError::UnknownService { service: key });
        }
        if !has_ca_descriptor(pmt) {
            return Err(SlotMuxError::NoCaDescriptor {
                program_number: key.program_number,
            });
        }
        // Re-bind each PID through `bind` before releasing the old record:
        // `bind` increments the holder count, so every PID the new PMT shares
        // with the old keeps its slot PID, and a changed PID gets a fresh one.
        self.select(
            source,
            pmt,
            CaPmtListManagement::Update,
            CaPmtCmdId::OkDescrambling,
        )
    }

    /// Deselect a service: release its slot PIDs and programme number and
    /// produce the `not_selected` `ca_pmt` (EN 50221 §8.4.3.4 Table 25,
    /// `list_management = update`, `cmd_id = not_selected`) to send to the
    /// CAM. A PID shared with a service that stays selected keeps its slot
    /// PID; the shared mapping is released only when its last holder goes.
    ///
    /// # Errors
    /// [`SlotMuxError::UnknownService`] if the service is not selected.
    pub fn remove_service(&mut self, key: ServiceKey) -> Result<Vec<u8>, SlotMuxError> {
        let Some(service) = self.services.get(&key) else {
            return Err(SlotMuxError::UnknownService { service: key });
        };
        let pmt = PmtSection::parse(&service.pmt_raw).map_err(CaError::PmtParse)?;
        let slot_number = self
            .slot_program_numbers
            .get(&key)
            .copied()
            .unwrap_or(pmt.program_number);
        let mapped = MappedPmt::new(&pmt, key.source, slot_number, &self.pid_map);
        let built = build_ca_pmt(
            &mapped.view(),
            CaPmtListManagement::Update,
            CaPmtCmdId::NotSelected,
        );
        let bytes = built.to_bytes()?;
        let service = self
            .services
            .remove(&key)
            .ok_or(SlotMuxError::UnknownService { service: key })?;
        self.release_service_pids(key.source, &service.es_pids, &service.ca_pids);
        self.slot_program_numbers.remove(&key);
        self.program_map.release(key.source, key.program_number);
        Ok(bytes)
    }

    /// Build and select: bind the PMT's PIDs and programme number, record the
    /// service and return the `ca_pmt` bytes.
    fn select(
        &mut self,
        source: SourceId,
        pmt: &PmtSection<'_>,
        list_management: CaPmtListManagement,
        cmd_id: CaPmtCmdId,
    ) -> Result<Vec<u8>, SlotMuxError> {
        let key = ServiceKey::new(source, ProgramNumber::new(pmt.program_number));
        let mut pmt_raw = vec![0u8; pmt.serialized_len()];
        let n = pmt
            .serialize_into(&mut pmt_raw)
            .map_err(|_| SlotMuxError::PmtSerialize)?;
        pmt_raw.truncate(n);
        let es_pids: Vec<Pid> = pmt.streams.iter().map(|s| s.elementary_pid).collect();
        let ca_pids = ca_pids_in_pmt(pmt);
        let slot_number = self.program_map.bind(source, key.program_number)?;
        let mut bound = Vec::new();
        for pid in es_pids.iter().chain(ca_pids.iter()).copied() {
            match self.pid_map.bind(source, pid) {
                Ok(_) => bound.push(pid),
                Err(err) => return Err(self.abort_select(source, key, &bound, err)),
            }
        }
        let mapped = MappedPmt::new(pmt, source, slot_number, &self.pid_map);
        let built = build_ca_pmt(&mapped.view(), list_management, cmd_id);
        let bytes = match built.to_bytes() {
            Ok(bytes) => bytes,
            Err(err) => {
                let err = SlotMuxError::Ca(CaError::Serialize(err));
                return Err(self.abort_select(source, key, &bound, err));
            }
        };
        let service = SelectedService {
            identity: key,
            pmt_raw,
            es_pids,
            ca_pids,
            pcr_pid: pmt.pcr_pid,
        };
        let previous = self.services.insert(key, service);
        self.slot_program_numbers.insert(key, slot_number);
        if let Some(previous) = previous {
            self.release_service_pids(source, &previous.es_pids, &previous.ca_pids);
        }
        self.sources.insert(source);
        Ok(bytes)
    }

    /// Undo a failed [`select`](Self::select): release the PIDs it bound that
    /// nothing else holds, and the programme number it took unless an existing
    /// selection (a failed update) still owns it.
    fn abort_select(
        &mut self,
        source: SourceId,
        key: ServiceKey,
        bound: &[Pid],
        err: SlotMuxError,
    ) -> SlotMuxError {
        for pid in bound {
            self.release_if_unused(source, *pid);
        }
        if !self.services.contains_key(&key) {
            self.program_map.release(source, key.program_number);
        }
        err
    }

    /// Drop one reference to `(source, pid)` from a service being
    /// deselected/updated or a CAT being replaced: the slot PID is released
    /// only when nothing else in the slot (another selection, the source's
    /// CAT PID or its EMM PIDs) still holds it. The caller must have already
    /// removed the reference it is dropping.
    fn release_if_unused(&mut self, source: SourceId, pid: Pid) {
        let held_elsewhere = self.services.values().any(|s| {
            s.identity.source == source && (s.es_pids.contains(&pid) || s.ca_pids.contains(&pid))
        }) || self.is_cat_or_emm(source, pid);
        if !held_elsewhere {
            self.pid_map.release(source, pid);
        }
    }

    fn is_cat_or_emm(&self, source: SourceId, pid: Pid) -> bool {
        self.source_cat_pid.get(&source) == Some(&pid)
            || self
                .source_emm_pids
                .get(&source)
                .is_some_and(|s| s.contains(&pid))
    }

    /// Release every PID a service being removed or updated held a reference
    /// to, after its record was taken out of `services`.
    fn release_service_pids(&mut self, source: SourceId, es_pids: &[Pid], ca_pids: &[Pid]) {
        for pid in es_pids.iter().chain(ca_pids.iter()).copied() {
            self.release_if_unused(source, pid);
        }
    }

    /// The PIDs a source needs on the slot: its selected services' ES PIDs,
    /// ECM PIDs (programme and ES level combined) and dedicated PCR PIDs
    /// (ISO/IEC 13818-1 §2.4.4.9, excluding `0x1FFF`), its EMM PIDs from its
    /// CAT (ISO/IEC 13818-1 §2.4.4.7) and its CAT PID, sorted. Empty for an
    /// unknown source.
    #[must_use]
    pub fn required_pids(&self, source: SourceId) -> Vec<Pid> {
        self.required_source_pids(source).into_iter().collect()
    }

    fn required_source_pids(&self, source: SourceId) -> BTreeSet<Pid> {
        let mut pids = BTreeSet::new();
        for service in self
            .services
            .values()
            .filter(|s| s.identity.source == source)
        {
            pids.extend(service.es_pids.iter().copied());
            pids.extend(service.ca_pids.iter().copied());
            if service.pcr_pid != NULL_PID {
                pids.insert(service.pcr_pid);
            }
        }
        if let Some(emm) = self.source_emm_pids.get(&source) {
            pids.extend(emm.iter().copied());
        }
        if self.source_cat_pid.contains_key(&source) {
            pids.insert(CAT_PID);
        }
        pids
    }

    /// The slot PID for `(source, pid)`, if bound.
    #[must_use]
    pub fn slot_pid(&self, source: SourceId, pid: Pid) -> Option<Pid> {
        self.pid_map.lookup(source, pid)
    }

    /// The `(source, original pid)` a slot PID was taken from.
    #[must_use]
    pub fn inverse_pid(&self, slot_pid: Pid) -> Option<(SourceId, Pid)> {
        self.pid_map.inverse(slot_pid)
    }

    /// The `ca_pmt` programme number a selected service is sent under.
    #[must_use]
    pub fn slot_program_number(&self, key: ServiceKey) -> Option<u16> {
        self.slot_program_numbers.get(&key).copied()
    }

    /// The selected services, in `ServiceKey` order.
    pub fn services(&self) -> impl Iterator<Item = ServiceKey> + '_ {
        self.services.keys().copied()
    }

    /// Write one packet from `source` for the CAM: the source's PID must be
    /// in its [`required_pids`](Self::required_pids), else the packet is
    /// filtered out; otherwise the header PID is rewritten to the slot PID
    /// (ISO/IEC 13818-1 §2.4.3.2 Table 2-2; §2.4.3.3) and the whole packet is
    /// returned for the caller to write to the slot exactly once.
    ///
    /// # Errors
    /// [`SlotMuxError::NotAligned`], [`SlotMuxError::BadSync`],
    /// [`SlotMuxError::UnknownSource`].
    pub fn write_packet(
        &mut self,
        source: SourceId,
        packet: &[u8],
    ) -> Result<(Vec<u8>, WriteOutcome), SlotMuxError> {
        let packet = check_packet(packet)?;
        let header = TsHeader::parse(&packet[..TsHeader::serialized_len()])
            .map_err(|_| SlotMuxError::BadSync { sync: packet[0] })?;
        if !self.sources.contains(&source) {
            return Err(SlotMuxError::UnknownSource { source_id: source });
        }
        let pid = header.pid;
        if !self.required_source_pids(source).contains(&pid) {
            return Ok((Vec::new(), WriteOutcome::Filtered));
        }
        let slot_pid = self
            .pid_map
            .lookup(source, pid)
            .ok_or(SlotMuxError::UnknownSource { source_id: source })?;
        if slot_pid == pid {
            return Ok((packet.to_vec(), WriteOutcome::Written { slot_pid }));
        }
        Ok((
            rewrite_pid(packet, header, slot_pid),
            WriteOutcome::Written { slot_pid },
        ))
    }

    /// Read back one descrambled packet from the slot: its slot PID is
    /// resolved through the inverse map, the original PID restored in the
    /// header, and one [`ServiceDelivery`] returned for each selected service
    /// of that source that lists the PID (its ES, ECM, dedicated PCR, EMM or
    /// CAT PID). A slot PID no selected service lists yields an empty list.
    ///
    /// # Errors
    /// [`SlotMuxError::NotAligned`], [`SlotMuxError::BadSync`].
    pub fn read_back(&self, packet: &[u8]) -> Result<Vec<ServiceDelivery>, SlotMuxError> {
        let packet = check_packet(packet)?;
        let header = TsHeader::parse(&packet[..TsHeader::serialized_len()])
            .map_err(|_| SlotMuxError::BadSync { sync: packet[0] })?;
        let Some((source, original_pid)) = self.pid_map.inverse(header.pid) else {
            return Ok(Vec::new());
        };
        let restored = if original_pid == header.pid {
            packet.to_vec()
        } else {
            rewrite_pid(packet, header, original_pid)
        };
        let mut out = Vec::new();
        for service in self
            .services
            .values()
            .filter(|s| s.identity.source == source)
        {
            if self.service_lists(service, original_pid) {
                out.push(ServiceDelivery {
                    service: service.identity,
                    pid: original_pid,
                    packet: restored.clone(),
                });
            }
        }
        Ok(out)
    }

    fn service_lists(&self, service: &SelectedService, pid: Pid) -> bool {
        service.es_pids.contains(&pid)
            || service.ca_pids.contains(&pid)
            || (service.pcr_pid != NULL_PID && service.pcr_pid == pid)
            || self.is_cat_or_emm(service.identity.source, pid)
    }
}

/// Copy `packet` with its transport header PID replaced by `pid`.
fn rewrite_pid(packet: &[u8], header: TsHeader, pid: Pid) -> Vec<u8> {
    let mut out = packet.to_vec();
    let mut rewritten = header;
    rewritten.pid = pid;
    out[..TsHeader::serialized_len()].copy_from_slice(&rewritten.to_bytes());
    out
}

fn check_packet(packet: &[u8]) -> Result<&[u8], SlotMuxError> {
    if packet.len() != TS_PACKET_SIZE {
        return Err(SlotMuxError::NotAligned { len: packet.len() });
    }
    if packet[0] != TS_SYNC_BYTE {
        return Err(SlotMuxError::BadSync { sync: packet[0] });
    }
    Ok(packet)
}

/// A PMT whose programme number, ES PIDs, PCR PID and `CA_descriptor`
/// `CA_PID`s (programme and ES level) are rewritten to the slot's numbers, so
/// [`dvb_ci::builder::build_ca_pmt`] projects a `ca_pmt` naming the PIDs the
/// CAM actually receives. Holds the owned rewritten descriptor loops the
/// mapped PMT borrows from.
struct MappedPmt {
    program_ca: Vec<u8>,
    es_ca: Vec<Vec<u8>>,
    program_number: u16,
    version_number: u8,
    current_next_indicator: bool,
    section_number: u8,
    last_section_number: u8,
    pcr_pid: Pid,
    streams: Vec<(u8, Pid)>,
    bits: SectionBits,
    reserved_pcr_pid: ReservedOnes<PMT_RESERVED_PID_BITS>,
    reserved_program_info_length: ReservedOnes<PMT_RESERVED_LENGTH_BITS>,
    reserved_es: Vec<(
        ReservedOnes<PMT_RESERVED_PID_BITS>,
        ReservedOnes<PMT_RESERVED_LENGTH_BITS>,
    )>,
}

impl MappedPmt {
    fn new(
        pmt: &PmtSection<'_>,
        source: SourceId,
        slot_program_number: u16,
        pid_map: &SlotPidMap,
    ) -> Self {
        let map_pid = |pid: Pid| pid_map.lookup(source, pid).unwrap_or(pid);
        let program_ca = rewrite_ca_loop(&pmt.program_info, &map_pid);
        let es_ca: Vec<Vec<u8>> = pmt
            .streams
            .iter()
            .map(|s| rewrite_ca_loop(&s.es_info, &map_pid))
            .collect();
        let streams = pmt
            .streams
            .iter()
            .map(|s| (s.stream_type.to_u8(), map_pid(s.elementary_pid)))
            .collect();
        let reserved_es = pmt
            .streams
            .iter()
            .map(|s| (s.reserved_pid, s.reserved_es_info_length))
            .collect();
        Self {
            program_ca,
            es_ca,
            program_number: slot_program_number,
            version_number: pmt.version_number,
            current_next_indicator: pmt.current_next_indicator,
            section_number: pmt.section_number,
            last_section_number: pmt.last_section_number,
            pcr_pid: if pmt.pcr_pid == NULL_PID {
                NULL_PID
            } else {
                map_pid(pmt.pcr_pid)
            },
            streams,
            bits: pmt.bits,
            reserved_pcr_pid: pmt.reserved_pcr_pid,
            reserved_program_info_length: pmt.reserved_program_info_length,
            reserved_es,
        }
    }

    fn view(&self) -> PmtSection<'_> {
        let program_info = if self.program_ca.is_empty() {
            DescriptorLoop::new(&[])
        } else {
            DescriptorLoop::new(self.program_ca.as_slice())
        };
        let streams = self
            .streams
            .iter()
            .enumerate()
            .map(|(i, (stream_type, elementary_pid))| {
                let es_info = if self.es_ca[i].is_empty() {
                    DescriptorLoop::new(&[])
                } else {
                    DescriptorLoop::new(self.es_ca[i].as_slice())
                };
                let mut out =
                    PmtStream::new(StreamType::from_u8(*stream_type), *elementary_pid, es_info);
                out.reserved_pid = self.reserved_es[i].0;
                out.reserved_es_info_length = self.reserved_es[i].1;
                out
            })
            .collect();
        let mut section = PmtSection::new(
            self.program_number,
            SectionVersion::new(
                self.version_number,
                self.current_next_indicator,
                self.section_number,
                self.last_section_number,
            ),
            self.pcr_pid,
            program_info,
            streams,
        );
        section.bits = self.bits;
        section.reserved_pcr_pid = self.reserved_pcr_pid;
        section.reserved_program_info_length = self.reserved_program_info_length;
        section
    }
}

/// Re-emit a descriptor loop keeping only its `CA_descriptor`s (tag `0x09`,
/// ISO/IEC 13818-1 §2.6.16) with each `CA_PID` mapped through `map_pid`; every
/// other descriptor is dropped (the `ca_pmt` carries only CA descriptors,
/// EN 50221 §8.4.3.4).
fn rewrite_ca_loop(loop_: &DescriptorLoop<'_>, map_pid: &dyn Fn(Pid) -> Pid) -> Vec<u8> {
    let mut out = Vec::new();
    for (tag, body) in loop_.raw_tags() {
        if tag != CA_DESCRIPTOR_TAG {
            continue;
        }
        let Ok(ca) = CaDescriptor::from_body(body) else {
            continue;
        };
        let mut mapped = CaDescriptor::new(ca.ca_system_id, map_pid(ca.ca_pid), ca.private_data);
        mapped.reserved = ca.reserved;
        let mut buf = vec![0u8; mapped.serialized_len()];
        if let Ok(n) = mapped.serialize_into(&mut buf) {
            buf.truncate(n);
            out.extend_from_slice(&buf);
        }
    }
    out
}

fn has_ca_descriptor(pmt: &PmtSection<'_>) -> bool {
    has_ca(&pmt.program_info) || pmt.streams.iter().any(|s| has_ca(&s.es_info))
}

fn has_ca(loop_: &DescriptorLoop<'_>) -> bool {
    loop_.raw_tags().any(|(tag, _)| tag == CA_DESCRIPTOR_TAG)
}

fn ca_pids_in(loop_: &DescriptorLoop<'_>) -> Vec<Pid> {
    loop_
        .raw_tags()
        .filter(|(tag, _)| *tag == CA_DESCRIPTOR_TAG)
        .filter_map(|(_, body)| CaDescriptor::from_body(body).ok())
        .map(|ca| ca.ca_pid)
        .collect()
}

fn ca_pids_in_pmt(pmt: &PmtSection<'_>) -> Vec<Pid> {
    let mut pids = ca_pids_in(&pmt.program_info);
    for s in &pmt.streams {
        pids.extend(ca_pids_in(&s.es_info));
    }
    pids
}

/// A multiplexer bound to one slot's control and data planes: a [`Driver`]
/// (control plane, `caM`) and a [`CiDataDevice`] (data plane, `ciM`), the same
/// pair [`CaDescrambler`](crate::descrambler::CaDescrambler) wraps.
///
/// The control-plane `ca_pmt`s go out on the driver; each packet fed with
/// [`feed_packet`](Self::feed_packet) goes to the data device once and the
/// descrambled packets are read back and delivered per service.
pub struct SlotMuxIo<D: CaDevice, C: CiDataDevice> {
    mux: CiSlotMux,
    driver: Driver<D>,
    ci: C,
    max_stalled_writes: u32,
    undelivered: Vec<u8>,
}

impl<D: CaDevice, C: CiDataDevice> SlotMuxIo<D, C> {
    /// New slot I/O over an already-built control-plane `driver` and
    /// data-plane `ci` device.
    #[must_use]
    pub fn new(driver: Driver<D>, ci: C, max_stalled_writes: u32) -> Self {
        Self {
            mux: CiSlotMux::new(),
            driver,
            ci,
            max_stalled_writes,
            undelivered: Vec::new(),
        }
    }

    /// Borrow the multiplexer.
    #[must_use]
    pub fn mux(&self) -> &CiSlotMux {
        &self.mux
    }

    /// Mutably borrow the multiplexer.
    pub fn mux_mut(&mut self) -> &mut CiSlotMux {
        &mut self.mux
    }

    /// Borrow the control-plane [`Driver`].
    #[must_use]
    pub fn driver(&self) -> &Driver<D> {
        &self.driver
    }

    /// Mutably borrow the control-plane [`Driver`].
    pub fn driver_mut(&mut self) -> &mut Driver<D> {
        &mut self.driver
    }

    /// Borrow the data-plane [`CiDataDevice`].
    #[must_use]
    pub fn ci(&self) -> &C {
        &self.ci
    }

    /// Mutably borrow the data-plane [`CiDataDevice`].
    pub fn ci_mut(&mut self) -> &mut C {
        &mut self.ci
    }

    /// Register a source's CAT with the multiplexer.
    ///
    /// # Errors
    /// See [`CiSlotMux::set_cat`].
    pub fn set_cat(&mut self, source: SourceId, cat: &CatSection<'_>) -> Result<(), SlotMuxError> {
        self.mux.set_cat(source, cat)
    }

    /// Select a service and send its `ca_pmt` to the CAM.
    ///
    /// # Errors
    /// See [`CiSlotMux::add_service`] and [`CaError`].
    pub fn add_service(
        &mut self,
        source: SourceId,
        pmt: &PmtSection<'_>,
    ) -> Result<(), SlotMuxError> {
        let ca_pmt = self.mux.add_service(source, pmt)?;
        self.driver.send_ca_pmt(&ca_pmt)?;
        Ok(())
    }

    /// Update a selected service and send its `ca_pmt` to the CAM.
    ///
    /// # Errors
    /// See [`CiSlotMux::update_service`] and [`CaError`].
    pub fn update_service(
        &mut self,
        source: SourceId,
        pmt: &PmtSection<'_>,
    ) -> Result<(), SlotMuxError> {
        let ca_pmt = self.mux.update_service(source, pmt)?;
        self.driver.send_ca_pmt(&ca_pmt)?;
        Ok(())
    }

    /// Deselect a service and send its `not_selected` `ca_pmt` to the CAM.
    ///
    /// # Errors
    /// See [`CiSlotMux::remove_service`] and [`CaError`].
    pub fn remove_service(&mut self, key: ServiceKey) -> Result<(), SlotMuxError> {
        let ca_pmt = self.mux.remove_service(key)?;
        self.driver.send_ca_pmt(&ca_pmt)?;
        Ok(())
    }

    /// Drain notifications collected from the control plane.
    pub fn take_notifications(&mut self) -> Vec<Notification> {
        self.driver.take_notifications()
    }

    /// Pump the control plane once.
    ///
    /// # Errors
    /// See [`Driver::pump`].
    pub fn pump(&mut self, timeout: Duration) -> io::Result<bool> {
        self.driver.pump(timeout)
    }

    /// Take the descrambled TS an earlier failed
    /// [`feed_packet`](Self::feed_packet) had already drained from the
    /// device before its error.
    pub fn take_undelivered(&mut self) -> Vec<u8> {
        std::mem::take(&mut self.undelivered)
    }

    /// Write one packet from `source` to the CAM data device and return the
    /// descrambled packets read back so far, delivered per service.
    ///
    /// # Errors
    /// See [`CiSlotMux::write_packet`], plus any device I/O error.
    pub fn feed_packet(
        &mut self,
        source: SourceId,
        packet: &[u8],
    ) -> Result<Vec<ServiceDelivery>, SlotMuxError> {
        let (mapped, outcome) = self.mux.write_packet(source, packet)?;
        let mut out = std::mem::take(&mut self.undelivered);
        let WriteOutcome::Written { .. } = outcome else {
            self.undelivered = out;
            return Ok(Vec::new());
        };
        match self.write_and_drain(&mapped, &mut out) {
            Ok(()) => self.deliver_into(out),
            Err(e) => {
                self.undelivered = out;
                Err(SlotMuxError::Io(e))
            }
        }
    }

    /// Deliver every whole packet in `bytes` back to its services; a trailing
    /// partial packet stays in `undelivered`.
    fn deliver_into(&mut self, bytes: Vec<u8>) -> Result<Vec<ServiceDelivery>, SlotMuxError> {
        let whole = bytes.len() - bytes.len() % TS_PACKET_SIZE;
        let mut out = Vec::new();
        let mut pos = 0;
        while pos < whole {
            match self.mux.read_back(&bytes[pos..pos + TS_PACKET_SIZE]) {
                Ok(deliveries) => out.extend(deliveries),
                Err(err) => {
                    self.undelivered = bytes[pos..].to_vec();
                    return Err(err);
                }
            }
            pos += TS_PACKET_SIZE;
        }
        if pos < bytes.len() {
            self.undelivered = bytes[pos..].to_vec();
        }
        Ok(out)
    }

    fn write_and_drain(&mut self, kept: &[u8], out: &mut Vec<u8>) -> io::Result<()> {
        let mut pending: &[u8] = kept;
        let mut stalled = 0;
        while !pending.is_empty() {
            match self.ci.write(pending) {
                Ok(()) => break,
                Err(e) => {
                    let Some(written) = partial_write_progress(&e) else {
                        return Err(e);
                    };
                    let written = written.min(pending.len()) / TS_PACKET_SIZE * TS_PACKET_SIZE;
                    pending = &pending[written..];
                    stalled = if written == 0 { stalled + 1 } else { 0 };
                    if stalled > self.max_stalled_writes {
                        return Err(e);
                    }
                    self.drain_into(out)?;
                }
            }
        }
        self.drain_into(out)
    }

    fn drain_into(&mut self, out: &mut Vec<u8>) -> io::Result<()> {
        let mut buf = [0u8; READ_BATCH_PACKETS * TS_PACKET_SIZE];
        loop {
            let n = self.ci.read(&mut buf)?;
            if n == 0 {
                return Ok(());
            }
            out.extend_from_slice(&buf[..n]);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dataplane::CiDataDevice;
    use crate::device::MockCaDevice;
    use crate::driver::tests::{CA_SESSION, driver_with_sessions, feed, sb};
    use crate::test_support::MAX_STALLED_WRITES;
    use dvb_ci::builder::build_ca_pmt;
    use dvb_ci::objects::ca_pmt::CaPmt;
    use dvb_ci::spdu::SessionNumber;

    fn ca_descriptor(ca_system_id: u16, pid: Pid) -> [u8; 6] {
        [
            0x09,
            0x04,
            (ca_system_id >> 8) as u8,
            ca_system_id as u8,
            0xE0 | ((pid.value() >> 8) as u8 & 0x1F),
            pid.value() as u8,
        ]
    }

    fn pmt(program_number: u16, pcr: Pid, video: Pid, audio: Pid, ecm: Pid) -> Vec<u8> {
        let prog_ca = ca_descriptor(0x183D, ecm);
        let es_ca = ca_descriptor(0x183D, ecm);
        let mut body = vec![0x02, 0, 0];
        body.extend_from_slice(&program_number.to_be_bytes());
        body.push(0xC1);
        body.push(0);
        body.push(0);
        body.push(0xE0 | ((pcr.value() >> 8) as u8 & 0x1F));
        body.push(pcr.value() as u8);
        body.push(0xF0 | ((prog_ca.len() >> 8) as u8 & 0x0F));
        body.push(prog_ca.len() as u8);
        body.extend_from_slice(&prog_ca);
        body.push(0x1B);
        body.push(0xE0 | ((video.value() >> 8) as u8 & 0x1F));
        body.push(video.value() as u8);
        body.push(0xF0 | ((es_ca.len() >> 8) as u8 & 0x0F));
        body.push(es_ca.len() as u8);
        body.extend_from_slice(&es_ca);
        body.push(0x0F);
        body.push(0xE0 | ((audio.value() >> 8) as u8 & 0x1F));
        body.push(audio.value() as u8);
        body.push(0xF0);
        body.push(0x00);
        let section_length = body.len() - 3 + 4;
        body[1] = 0xB0 | ((section_length >> 8) as u8 & 0x0F);
        body[2] = (section_length & 0xFF) as u8;
        let crc = broadcast_common::crc32_mpeg2::compute(&body);
        body.extend_from_slice(&crc.to_be_bytes());
        body
    }

    fn packet(pid: Pid, cc: u8, fill: u8) -> Vec<u8> {
        let mut p = vec![fill; TS_PACKET_SIZE];
        let header = TsHeader::parse(&[
            TS_SYNC_BYTE,
            0x40 | ((pid.value() >> 8) as u8 & 0x1F),
            pid.value() as u8,
            0x10 | (cc & 0x0F),
        ])
        .unwrap();
        p[..4].copy_from_slice(&header.to_bytes());
        p
    }

    fn apdu_sent(d: &Driver<MockCaDevice>, apdu: &[u8]) -> bool {
        let header = SessionNumber {
            length_form: dvb_ci::length::LengthForm::Minimal,
            session_nb: CA_SESSION,
        };
        let mut want = vec![0u8; header.serialized_len()];
        let n = header.serialize_into(&mut want).unwrap();
        want.truncate(n);
        want.extend_from_slice(apdu);
        d.device().ops.iter().any(|op| match op {
            crate::device::DeviceOp::Write(w) => {
                w.windows(want.len()).any(|x| x == want.as_slice())
            }
            _ => false,
        })
    }

    /// A device that reads back exactly what was written (the CAM's
    /// descramble modelled as identity).
    #[derive(Default)]
    struct LoopbackDevice {
        buf: Vec<u8>,
    }

    impl CiDataDevice for LoopbackDevice {
        fn write(&mut self, ts: &[u8]) -> io::Result<()> {
            self.buf.extend_from_slice(ts);
            Ok(())
        }
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            let n = buf.len().min(self.buf.len());
            buf[..n].copy_from_slice(&self.buf[..n]);
            self.buf.drain(..n);
            Ok(n)
        }
        fn poll(&mut self, _timeout: Duration) -> io::Result<bool> {
            Ok(!self.buf.is_empty())
        }
    }

    #[test]
    fn slot_mux_io_sends_ca_pmt_on_driver_and_loops_packets_back() {
        let mut driver = driver_with_sessions();
        driver.take_notifications();
        let mut io = SlotMuxIo::new(driver, LoopbackDevice::default(), MAX_STALLED_WRITES);
        let src = SourceId::new(1);
        let pa = pmt(
            10,
            Pid::from_const(0x0100),
            Pid::from_const(0x0100),
            Pid::from_const(0x0101),
            Pid::from_const(0x0064),
        );
        let section = PmtSection::parse(&pa).unwrap();
        io.add_service(src, &section).unwrap();
        io.driver_mut().device_mut().inbound.push_back(sb());
        io.pump(Duration::from_millis(10)).unwrap();

        let expected = build_ca_pmt(
            &section,
            CaPmtListManagement::Only,
            CaPmtCmdId::OkDescrambling,
        )
        .to_bytes()
        .unwrap();
        assert!(
            apdu_sent(io.driver(), &expected),
            "ca_pmt went out on the CA session"
        );

        // Loopback device: whatever is written is read straight back.
        let pkt = packet(Pid::from_const(0x0100), 0, 0x5A);
        let delivered = io.feed_packet(src, &pkt).unwrap();
        assert_eq!(delivered.len(), 1);
        assert_eq!(delivered[0].packet, pkt);
        assert_eq!(delivered[0].pid, Pid::from_const(0x0100));
        let _ = CaPmt::parse(&expected).unwrap();
        let _ = feed;
    }
}
