//! CI-slot multiplexer (#5080): services from several transport streams
//! through one CI slot.
//!
//! [`CaDescrambler`](crate::descrambler::CaDescrambler) is one slot = one
//! input TS. A host with more tuners (or more muxes) than CI slots merges
//! services from several sources into one slot with [`CiSlotMux`], which
//! owns the PID and programme-number translation on both sides of the CAM:
//!
//! - **Write path** ([`CiSlotMux::write_packet_into`], or the allocating
//!   [`CiSlotMux::write_packet`]): each `(source, PID)`
//!   packet is written to the CAM exactly once, whatever the number of
//!   selected services of that source listing the PID, its transport header
//!   PID rewritten to the slot PID ([`SlotPidMap`], ISO/IEC 13818-1 §2.4.3.2
//!   Table 2-2 header; §2.4.3.3). The write path does **not** deduplicate:
//!   write each source packet exactly once (one call per `(source, packet)`
//!   per slot). Writing the same source packet twice forwards it to the CAM
//!   twice, and writing the same source CAT packet twice emits the
//!   synthesised slot CAT set twice (and advances its `0x0001` continuity
//!   counter twice); a host fanning packets out to several consumers must
//!   call the write methods only for the slot's own copy.
//! - **Control path** ([`CiSlotMux::add_service`] and friends): one `ca_pmt`
//!   per selected programme, built with [`dvb_ci::builder`] (EN 50221
//!   §8.4.3.4 Table 25) from a PMT whose programme number, elementary stream
//!   PIDs and `CA_descriptor` `CA_PID`s (ISO/IEC 13818-1 §2.6.16) are
//!   rewritten to the slot's numbers, sent as `only`/`add`/`update` +
//!   `ok_descrambling` and, on deselect, `update` + `not_selected`. With
//!   [`CiSlotMux::set_module_caids`] non-empty, every `ca_pmt` keeps only the
//!   programme- and ES-level `CA_descriptor`s of those `CA_system_id`s (#5090);
//!   the synthesised slot CAT is never filtered (it is the sources' union).
//!   [`SlotMuxIo`] applies [`Driver::cam_caids`] before each build and sends
//!   through [`Driver::send_ca_pmt_checked`], so the module's `ca_info` filter
//!   and the refusal detection of the managed path apply.
//!   [`CiSlotMux::reselect_ca_pmts`] / [`SlotMuxIo::reselect`] re-send the
//!   current selection as `only` + `add` after a CA session reopen, leaving
//!   every map and quarantine entry untouched.
//! - **Read path** ([`CiSlotMux::read_back_with`], or the collecting
//!   [`CiSlotMux::read_back`]): every descrambled packet is
//!   restored to its original PID through the inverse map and delivered once
//!   to each selected service of its source that lists that PID.
//! - **CAT/EMM**: the slot carries one synthesised CAT on PID 0x0001
//!   (ISO/IEC 13818-1 §2.4.4.6, §2.4.4.7), the union of every source's
//!   `CA_descriptor`s with the `CA_PID`s rewritten to slot PIDs. When the
//!   union's descriptor loop exceeds one CAT section it is split across as
//!   many sections as needed (`section_number` 0..=`last_section_number`, one
//!   `version_number` for the set), packetised back to back on 0x0001 with
//!   one continuous continuity counter. The version increments on each
//!   content change. The set repeats at the sources' own cadence:
//!   [`CiSlotMux::write_packet`] on a source's CAT PID returns the current
//!   synthesised CAT packet(s) in place of that source packet, with a
//!   continuity counter of its own on 0x0001 that runs continuously across
//!   version bumps, sources and sections. Source CAT content is never passed
//!   through. EMM PIDs flow under the `(source, PID)` rule, so two networks'
//!   EMM PIDs do not merge. The CAT and EMM packets are the CAM's own input
//!   and are not delivered to services on read-back.
//! - **Filtering**: `required_pids` per source — the source's selected
//!   services' ES PIDs, ECM PIDs, EMM PIDs and dedicated PCR PIDs, plus the
//!   source's CAT PID — mirroring
//!   [`CaDescrambler::required_pids`](crate::descrambler::CaDescrambler::required_pids).
//!
//! # Typed identifiers
//!
//! [`SourceId`], [`ProgramNumber`] and [`ServiceKey`] are the module's own
//! newtypes: none of the workspace crates this crate already depends on
//! (`dvb-si`, `dvb-ci`, `mpeg-ts`, `broadcast-core`) defines a programme-number
//! or source-id type (`PmtSection::program_number` and `CaPmt::program_number`
//! are bare `u16`); `Pid` is `mpeg_ts::pid::Pid`.
//!
//! # Identity when free
//!
//! A slot PID is the source's own PID while that PID is free in the slot; a
//! programme keeps its own number while that number is free. A single-source
//! caller therefore gets the same ES/ECM/EMM packets and `ca_pmt`s as the
//! [`CaDescrambler`](crate::descrambler::CaDescrambler) path; the CAT section
//! is regenerated ([`CiSlotMux::slot_cat_packets`]) and carries the same
//! `CA_descriptor`s as the source's own (its packet bytes are not copied from
//! the source). A collision allocates from the user PID range
//! (`0x0020..=0x1FFE`, ETSI EN 300 468 §5.1.3: `0x0000..=0x001F` are the
//! signalling PIDs; ISO/IEC 13818-1 §2.4.3.3 Table 2-3) or the
//! programme-number range (`1..=0xFFFE`, `0x0000` is the NIT), avoiding every
//! PID the slot already uses.
//!
//! The map is strictly per `(source, PID)`: two sources never share a slot
//! PID; a colliding `(source, PID)` is remapped. A source's PID that is
//! already bound is shared by every selected service of *that source* listing
//! it: the CAM receives it once and the read path demultiplexes it to each
//! such service, in order, with its continuity counter untouched — one copy
//! on the slot, so the counter stays continuous as long as the source's own
//! stream is.
//!
//! A single source whose PIDs and programme numbers are all free in the slot
//! is carried unchanged: its ES, ECM, EMM and dedicated PCR packets and its
//! `ca_pmt` are byte-identical to the one-source path. Its CAT is not: the
//! slot CAT is always a synthesised section (its own `version_number`,
//! re-encoded `CA_descriptor`s). A slot whose union of `CA_descriptor`s is
//! large carries the synthesised CAT as a multi-section table, one version
//! across its sections.
//!
//! An allocation is stable for the life of a selection: it never changes
//! while a service that holds it is selected, so a `ca_pmt` already sent
//! keeps naming the PIDs the CAM is receiving.
//!
//! # Quarantine after deselect
//!
//! A slot PID or slot programme number released by [`CiSlotMux::remove_service`]
//! goes to a quarantine set rather than being reused at once, because packets
//! still in flight on the slot under the old identity must not reach a new
//! service. The same `(source, x)` may re-take its own quarantined entry
//! immediately; a different `(source, x)` gets a fresh slot PID / programme
//! number until the host calls [`CiSlotMux::release_drained`], once it has
//! read back everything written before the removal. [`SlotMuxIo`] calls it on
//! its own once a drain cycle leaves nothing outstanding.
//!
//! # Threading
//!
//! `CiSlotMux` is `Send` and `Sync`, so it can be shared through a lock:
//! [`write_packet_into`](CiSlotMux::write_packet_into),
//! [`write_source_cat`](CiSlotMux::write_source_cat) and
//! [`read_back_with`](CiSlotMux::read_back_with) (with their allocating
//! [`write_packet`](CiSlotMux::write_packet) / [`read_back`](CiSlotMux::read_back)
//! wrappers) take `&self` (no mutation on the data paths) while the control
//! calls (`add_service` and friends) take `&mut self`,
//! so a host can hold an `RwLock` for a read lock on the packet path and a
//! write lock for a bind/unbind. `SlotMuxIo<D, C>` is `Send` when `D` and `C`
//! are. Binding or unbinding one service never re-sends another selected
//! service's `ca_pmt`.
//! # Usage
//!
//! Drive a slot: select one programme from each of two sources, write their
//! packets to the CAM, read the descrambled slot stream back to the
//! services:
//!
//! ```rust
//! use dvb_ci_runtime::slot_mux::{SlotPidMap, SourceId};
//! use mpeg_ts::pid::Pid;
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
//! ```
//!
//! # Driving a real slot
//!
//! [`SlotMuxIo`] wraps one [`CiSlotMux`] with a [`Driver`] and a
//! [`CiDataDevice`], the way [`CaDescrambler`](crate::descrambler::CaDescrambler)
//! wraps a single TS: select services with [`SlotMuxIo::add_service`] (the
//! `ca_pmt` goes out on the driver), feed packets with
//! [`SlotMuxIo::feed_packet`], which returns the descrambled packets
//! delivered per service as [`ServiceDelivery`] values. A source CAT packet
//! fed to `feed_packet` writes the slot's synthesised CAT to the data device.
//!
//! A host that only drives the control plane with its own [`Driver`] uses
//! [`CiSlotMux`] directly, writes the packets returned by
//! [`CiSlotMux::write_packet`] (which include the synthesised CAT in place of
//! a source CAT packet) to its own data device, and calls
//! [`CiSlotMux::release_drained`] once it has read back every packet written
//! to the slot before a removal.

use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::sync::Arc;
use std::time::Duration;

use broadcast_core::reserved::ReservedOnes;
use broadcast_core::{Parse, Serialize};
use dvb_ci::builder::{build_ca_pmt, build_ca_pmt_for_caids};
use dvb_ci::objects::ca_pmt::{CaPmtCmdId, CaPmtListManagement};
use dvb_si::descriptors::DescriptorLoop;
use dvb_si::descriptors::ca::{CaDescriptor, TAG as CA_DESCRIPTOR_TAG};
use dvb_si::tables::cat::{CatCaEntry, CatSection};
use dvb_si::tables::pmt::{
    PMT_RESERVED_LENGTH_BITS, PMT_RESERVED_PID_BITS, PmtSection, PmtStream, StreamType,
};
use dvb_si::tables::{SectionBits, SectionVersion};
use mpeg_ts::mux::SectionPacketiser;
use mpeg_ts::pid::Pid;
use mpeg_ts::pid::well_known::{CAT as CAT_PID, NULL as NULL_PID};
use mpeg_ts::ts::{TS_PACKET_SIZE, TS_SYNC_BYTE, TsHeader};

use crate::dataplane::{CiDataDevice, write_and_drain};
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
/// The first `version_number` a synthesised slot CAT carries (the 5-bit field
/// of ISO/IEC 13818-1 §2.4.4.6's section header).
const CAT_VERSION_FIRST: u8 = 0;
/// The 5-bit `version_number` field mask of the CAT section header
/// (ISO/IEC 13818-1 §2.4.4.6).
const CAT_VERSION_MASK: u8 = 0x1F;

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
///
/// The restored packet is shared: a PID listed by several services of one
/// source is one allocation, cloned as an `Arc` to each service.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct ServiceDelivery {
    /// The service the packet belongs to.
    pub service: ServiceKey,
    /// The source's original PID, restored in the packet header.
    pub pid: Pid,
    /// The whole 188-byte packet with its header PID restored, shared by
    /// every service of the source that lists the PID.
    pub packet: Arc<[u8]>,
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

/// The injective `(source, PID) -> slot PID` map.
///
/// A slot PID is a source's own PID while that PID is free in the slot;
/// otherwise, and whenever another source already holds that PID, it comes
/// from the user PID range. The map is strictly per `(source, PID)`: no two
/// `(source, PID)` pairs share a slot PID, so a colliding PID of another
/// source is always remapped.
///
/// A mapping stays in place while any selected service, EMM list or CAT of
/// the source holds it. When the last holder lets it go it moves to a
/// quarantine set: it is not handed to a *different* `(source, PID)` until
/// the host calls [`release_drained`](Self::release_drained), because packets
/// still in flight on the slot under the old identity must not reach a new
/// service. The same `(source, PID)` may re-take its own quarantined slot
/// PID at any time.
#[derive(Debug, Clone)]
pub struct SlotPidMap {
    forward: BTreeMap<(SourceId, Pid), Pid>,
    reverse: BTreeMap<Pid, (SourceId, Pid)>,
    quarantined: BTreeMap<(SourceId, Pid), Pid>,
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
            quarantined: BTreeMap::new(),
            next_pid: USER_PID_FIRST,
        }
    }

    /// The slot PID for `(source, pid)`: the existing mapping when there is
    /// one (the slot PID never moves under a sent `ca_pmt`), else its own
    /// quarantined slot PID when it is re-taking one, else the source PID
    /// itself when that PID is free in the slot (bound and not quarantined),
    /// else a fresh slot PID from the user range (not bound and not
    /// quarantined).
    ///
    /// # Errors
    /// [`SlotMuxError::PidSpaceExhausted`] when every user PID is in use or
    /// quarantined.
    pub fn bind(&mut self, source: SourceId, pid: Pid) -> Result<Pid, SlotMuxError> {
        let key = (source, pid);
        if let Some(&slot) = self.forward.get(&key) {
            return Ok(slot);
        }
        if let Some(slot) = self.quarantined.remove(&key) {
            self.forward.insert(key, slot);
            self.reverse.insert(slot, key);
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

    /// Release the mapping for `(source, pid)` if it is bound: the slot PID
    /// moves to the quarantine set and both PIDs are not reused by a
    /// different `(source, x)` until [`Self::release_drained`]. Returns the
    /// slot PID that was released.
    pub fn release(&mut self, source: SourceId, pid: Pid) -> Option<Pid> {
        let key = (source, pid);
        let slot = self.forward.remove(&key)?;
        self.reverse.remove(&slot);
        self.quarantined.insert(key, slot);
        Some(slot)
    }

    /// Free every quarantined mapping: a slot PID or source PID released
    /// earlier may now be allocated to another `(source, PID)`. Called by
    /// the host once it has read back everything written before the removal
    /// ([`CiSlotMux::release_drained`]).
    pub fn release_drained(&mut self) {
        self.quarantined.clear();
    }

    /// The slot PID for `(source, pid)`, if bound (a quarantined mapping is
    /// not bound).
    #[must_use]
    pub fn lookup(&self, source: SourceId, pid: Pid) -> Option<Pid> {
        self.forward.get(&(source, pid)).copied()
    }

    /// The `(source, pid)` a bound slot PID was taken from.
    #[must_use]
    pub fn inverse(&self, slot_pid: Pid) -> Option<(SourceId, Pid)> {
        self.reverse.get(&slot_pid).copied()
    }

    /// The source whose packets carry this bound slot PID.
    #[must_use]
    pub fn source_of(&self, slot_pid: Pid) -> Option<SourceId> {
        self.inverse(slot_pid).map(|(source, _)| source)
    }

    /// The source's original PID a bound slot PID was taken from.
    #[must_use]
    pub fn original_pid(&self, slot_pid: Pid) -> Option<Pid> {
        self.inverse(slot_pid).map(|(_, pid)| pid)
    }

    /// Whether `slot_pid` is held in quarantine (released, awaiting
    /// [`Self::release_drained`]).
    #[must_use]
    pub fn is_quarantined(&self, slot_pid: Pid) -> bool {
        self.quarantined.values().any(|&slot| slot == slot_pid)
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
    /// PID that no bound pair holds and no quarantined mapping holds.
    /// `0x0000..=0x001F` (signalling, CAT, null) is excluded.
    fn reserve_identity(&mut self, pid: Pid) -> bool {
        let free_user_pid = (USER_PID_FIRST..=USER_PID_LAST).contains(&pid.value());
        if !free_user_pid {
            return false;
        }
        if self.reverse.contains_key(&pid) || self.is_quarantined(pid) {
            return false;
        }
        self.advance_past(pid.value());
        true
    }

    /// Allocate the first free user PID from the rotating cursor; the cursor
    /// is what keeps successive allocations O(1). A bound or quarantined
    /// slot PID is never handed out.
    fn allocate_pid(&mut self) -> Result<Pid, SlotMuxError> {
        let span = usize::from(USER_PID_LAST - USER_PID_FIRST) + 1;
        for _ in 0..span {
            let candidate = self.next_pid;
            self.next_pid = if self.next_pid == USER_PID_LAST {
                USER_PID_FIRST
            } else {
                self.next_pid + 1
            };
            let candidate = Pid::from_const(candidate);
            if !self.reverse.contains_key(&candidate) && !self.is_quarantined(candidate) {
                return Ok(candidate);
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

/// The injective `(source, program_number) -> ca_pmt program_number` map:
/// identity when the number is free in the slot, otherwise allocated from
/// `1..=0xFFFE`. A released number is quarantined until
/// [`release_drained`](Self::release_drained), like [`SlotPidMap`]; the same
/// `(source, program_number)` may re-take its own quarantined number.
#[derive(Debug, Clone)]
struct ProgramNumberMap {
    forward: BTreeMap<(SourceId, ProgramNumber), u16>,
    reverse: BTreeMap<u16, (SourceId, ProgramNumber)>,
    quarantined: BTreeMap<(SourceId, ProgramNumber), u16>,
    next_number: u16,
}

impl Default for ProgramNumberMap {
    fn default() -> Self {
        Self {
            forward: BTreeMap::new(),
            reverse: BTreeMap::new(),
            quarantined: BTreeMap::new(),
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
        if let Some(slot) = self.quarantined.remove(&key) {
            self.forward.insert(key, slot);
            self.reverse.insert(slot, key);
            return Ok(slot);
        }
        let value = program_number.value();
        let identity_allowed = (PROGRAM_NUMBER_FIRST..=PROGRAM_NUMBER_LAST).contains(&value);
        let free = |map: &Self, n: u16| {
            !map.reverse.contains_key(&n) && !map.quarantined.values().any(|&q| q == n)
        };
        let slot = if identity_allowed && free(self, value) {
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
        self.quarantined.insert(key, slot);
        Some(slot)
    }

    fn release_drained(&mut self) {
        self.quarantined.clear();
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
            if !self.reverse.contains_key(&candidate)
                && !self.quarantined.values().any(|&q| q == candidate)
            {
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
    /// No PMT was ever registered for the source that a packet came from;
    /// every source must register before its packets are accepted.
    #[error("source {source_id} is not registered")]
    #[non_exhaustive]
    UnknownSource {
        /// The source looked up.
        source_id: SourceId,
    },
    /// The source is a known one and the PID is in its `required_pids`, but
    /// the `(source, PID)` pair has no slot PID bound — an internal
    /// invariant break (every required PID is bound when a service is
    /// selected or a CAT registered), never a caller error.
    #[error("source {source_id} owns PID {pid} but has no slot PID bound for it")]
    #[non_exhaustive]
    UnboundPid {
        /// The source the packet (or read-back) belongs to.
        source_id: SourceId,
        /// The source PID in the source's `required_pids` without a mapping.
        pid: Pid,
    },
    /// [`CiSlotMux::remove_source`] was called for a source that still has
    /// a selected service; deselect its services first.
    #[error("source {source_id} still has a selected service")]
    #[non_exhaustive]
    SourceStillSelected {
        /// The source that still has a selection.
        source_id: SourceId,
    },
    /// Every user PID (`0x0020..=0x1FFE`) is in use or quarantined in the slot.
    #[error("slot PID space exhausted")]
    PidSpaceExhausted,
    /// Every programme number is in use or quarantined in the slot.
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
    /// The synthesised CAT section could not be serialized, or its
    /// descriptor union does not fit the section-number space.
    #[error("CAT serialization failed: {0}")]
    CatSerialize(#[source] dvb_si::error::Error),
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

/// Why a packet was not written to the CAM by
/// [`CiSlotMux::write_packet_into`], [`CiSlotMux::write_source_cat`] or
/// [`CiSlotMux::write_packet`].
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum WriteOutcome {
    /// The packet's `(source, PID)` is not in the source's `required_pids`
    /// (or the source has no CAT to emit the synthesised CAT for) and was
    /// filtered out.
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
/// Sans-IO: the caller feeds packets into a buffer it owns
/// ([`write_packet_into`](Self::write_packet_into), a source CAT packet
/// through [`write_source_cat`](Self::write_source_cat); the allocating
/// [`write_packet`](Self::write_packet) wraps both), passes the `ca_pmt`s to
/// the CAM control plane and feeds the read-back packets to a callback
/// ([`read_back_with`](Self::read_back_with); [`read_back`](Self::read_back)
/// collects them). All of them take `&self` (the CAT continuity counter is
/// interior-mutable); the control calls take `&mut self`. Neither data path
/// allocates per packet except the one shared `Arc<[u8]>` each read-back
/// delivers. See the module docs.
#[derive(Debug, Default)]
pub struct CiSlotMux {
    pid_map: SlotPidMap,
    program_map: ProgramNumberMap,
    sources: BTreeSet<SourceId>,
    services: BTreeMap<ServiceKey, SelectedService>,
    source_emms: BTreeMap<SourceId, Vec<CatCaEntry>>,
    required_cache: BTreeMap<SourceId, BTreeSet<Pid>>,
    slot_cat_loop: Vec<u8>,
    slot_cat_version: Option<u8>,
    slot_cat_sections: Vec<Vec<u8>>,
    cat_cc: std::sync::Mutex<u8>,
    slot_program_numbers: BTreeMap<ServiceKey, ProgramNumber>,
    module_caids: BTreeSet<u16>,
}

impl CiSlotMux {
    /// An empty multiplexer with no sources selected.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Set the `CA_system_id`s the module supports, e.g. the ones its
    /// `ca_info` advertised (`Driver::cam_caids`). Every `ca_pmt` the mux
    /// builds from now on (selection, update, deselect) and
    /// [`reselect_ca_pmts`](Self::reselect_ca_pmts) keeps only the
    /// programme-level and ES-level `CA_descriptor`s
    /// (ISO/IEC 13818-1 §2.6.16) whose `CA_system_id` is in the set, because a
    /// CICAM rejects a `ca_pmt` carrying a `CA_system_id` it does not support
    /// (#1067). An empty set (`&[]`) means unfiltered, every descriptor is
    /// carried, matching the driver before any `ca_info`.
    ///
    /// The synthesised slot CAT ([`slot_cat_packets`](Self::slot_cat_packets))
    /// is not filtered: it is the sources' union by definition, not a
    /// `ca_pmt`. An already-sent `ca_pmt` is not re-sent by this call; a host
    /// that changes the set after selection calls
    /// [`reselect_ca_pmts`](Self::reselect_ca_pmts), [`SlotMuxIo`] included:
    /// it applies the driver's CAIDs at its next control call but never
    /// reselects on its own.
    ///
    /// A set naming none of a source's `CA_system_id`s drops every
    /// `CA_descriptor` of its services, so the module is sent a programme
    /// with no CA at all; this is what `Driver` does under the same filter.
    /// Nothing else is pruned to match: that source's ECM PIDs stay in
    /// [`required_pids`](Self::required_pids) and are still written to the
    /// slot, and the synthesised CAT still advertises its EMM PIDs, so the
    /// host writes EMMs for a system the module does not implement. Both are
    /// wasted slot bandwidth, not an error -- the module ignores a PID no
    /// `ca_pmt` and no CAT entry of its own names.
    pub fn set_module_caids(&mut self, caids: &[u16]) {
        self.module_caids = caids.iter().copied().collect();
    }

    /// The `CA_system_id`s [`set_module_caids`](Self::set_module_caids) set,
    /// sorted; empty when `ca_pmt` building is unfiltered.
    #[must_use]
    pub fn module_caids(&self) -> Vec<u16> {
        self.module_caids.iter().copied().collect()
    }

    /// Build the `ca_pmt` projection of the mapped slot PMT, CAID-filtered to
    /// [`module_caids`](Self::module_caids) when that set is non-empty.
    fn build_slot_ca_pmt(
        &self,
        view: &PmtSection<'_>,
        list_management: CaPmtListManagement,
        cmd_id: CaPmtCmdId,
    ) -> dvb_ci::builder::CaPmtBuilt {
        if self.module_caids.is_empty() {
            build_ca_pmt(view, list_management, cmd_id)
        } else {
            let allowed: Vec<u16> = self.module_caids.iter().copied().collect();
            build_ca_pmt_for_caids(view, &allowed, list_management, cmd_id)
        }
    }

    /// Register a source's CAT (ISO/IEC 13818-1 §2.4.4.7): its EMM PIDs take
    /// slot PIDs under the `(source, PID)` rule and its `CA_descriptor`s join
    /// the slot's synthesised CAT on PID 0x0001. The CAT PID itself is
    /// never mapped: source CAT packets are replaced by that synthesised CAT
    /// ([`Self::slot_cat_packets`]).
    ///
    /// # Errors
    /// [`SlotMuxError::PidSpaceExhausted`] on a full PID space;
    /// [`SlotMuxError::Cat`] when the descriptor loop carries a truncated
    /// `CA_descriptor`.
    pub fn set_cat(&mut self, source: SourceId, cat: &CatSection<'_>) -> Result<(), SlotMuxError> {
        let entries = cat.ca_descriptors()?;
        let emms: BTreeSet<Pid> = entries.iter().map(|e| e.ca_pid).collect();
        let old_emms: BTreeSet<Pid> = self
            .source_emms
            .get(&source)
            .map(|old| old.iter().map(|e| e.ca_pid).collect())
            .unwrap_or_default();
        let mut bound = Vec::new();
        for pid in emms.difference(&old_emms).copied() {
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
        self.source_emms.insert(source, entries);
        for pid in old_emms.difference(&emms).copied() {
            self.release_if_unused(source, pid);
        }
        self.rebuild_required();
        self.rebuild_slot_cat()?;
        Ok(())
    }

    /// Drop a source and its CAT: the source's EMM PIDs and the entries it
    /// contributed to the slot CAT are released, and the synthesised CAT is
    /// re-emitted without them. A source that still has a selected service
    /// must have it deselected first.
    ///
    /// # Errors
    /// [`SlotMuxError::SourceStillSelected`] if a service of `source` is
    /// still selected; [`SlotMuxError::UnknownSource`] if `source` is not
    /// registered.
    pub fn remove_source(&mut self, source: SourceId) -> Result<(), SlotMuxError> {
        if self.services.values().any(|s| s.identity.source == source) {
            return Err(SlotMuxError::SourceStillSelected { source_id: source });
        }
        if !self.sources.contains(&source) {
            return Err(SlotMuxError::UnknownSource { source_id: source });
        }
        self.sources.remove(&source);
        let old_emms: BTreeSet<Pid> = self
            .source_emms
            .remove(&source)
            .map(|old| old.iter().map(|e| e.ca_pid).collect())
            .unwrap_or_default();
        for pid in old_emms {
            self.release_if_unused(source, pid);
        }
        self.required_cache.remove(&source);
        self.rebuild_slot_cat()?;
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
        self.select(
            source,
            pmt,
            CaPmtListManagement::Update,
            CaPmtCmdId::OkDescrambling,
        )
    }

    /// Deselect a service: release its slot PIDs and programme number
    /// (quarantined until [`release_drained`](Self::release_drained)) and
    /// produce the `not_selected` `ca_pmt` (EN 50221 §8.4.3.4 Table 25,
    /// `list_management = update`, `cmd_id = not_selected`) to send to the
    /// CAM. A PID still listed by another selected service of the source
    /// keeps its slot PID.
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
            .unwrap_or(ProgramNumber::new(pmt.program_number));
        let mapped = MappedPmt::new(&pmt, key.source, slot_number.value(), &self.pid_map);
        let bytes = self
            .build_slot_ca_pmt(
                &mapped.view(),
                CaPmtListManagement::Update,
                CaPmtCmdId::NotSelected,
            )
            .to_bytes()?;
        let service = self
            .services
            .remove(&key)
            .ok_or(SlotMuxError::UnknownService { service: key })?;
        self.release_service_pids(
            key.source,
            &service.es_pids,
            &service.ca_pids,
            service.pcr_pid,
        );
        self.slot_program_numbers.remove(&key);
        self.program_map.release(key.source, key.program_number);
        self.rebuild_required();
        Ok(bytes)
    }

    /// The `ca_pmt`s for the current selection, for a CA session reopened
    /// with the module's programme list empty: the first selected service
    /// as `list_management = only` and every later one as `add`, each with
    /// `ok_descrambling` (EN 50221 §8.4.3.4 Table 25), while every PID,
    /// programme-number and quarantine mapping is left exactly as it is
    /// (`update` applies only to a programme already in the module's list,
    /// §8.4.3.4, so it is invalid after a reopen and remove + re-add would
    /// churn the maps). In `ServiceKey` order; an empty selection gives an
    /// empty list. Each `ca_pmt` goes through the same
    /// [`set_module_caids`](Self::set_module_caids) filter as a selection.
    ///
    /// # Errors
    /// [`SlotMuxError::Ca`] wrapping [`CaError::PmtParse`] or
    /// [`CaError::Serialize`] if a selected service's stored PMT no longer
    /// builds.
    pub fn reselect_ca_pmts(&self) -> Result<Vec<Vec<u8>>, SlotMuxError> {
        let mut out = Vec::with_capacity(self.services.len());
        for (i, (key, service)) in self.services.iter().enumerate() {
            let list_management = if i == 0 {
                CaPmtListManagement::Only
            } else {
                CaPmtListManagement::Add
            };
            let pmt = PmtSection::parse(&service.pmt_raw).map_err(CaError::PmtParse)?;
            let slot_number = self
                .slot_program_numbers
                .get(key)
                .copied()
                .unwrap_or(ProgramNumber::new(pmt.program_number));
            let mapped = MappedPmt::new(&pmt, key.source, slot_number.value(), &self.pid_map);
            let bytes = self
                .build_slot_ca_pmt(&mapped.view(), list_management, CaPmtCmdId::OkDescrambling)
                .to_bytes()?;
            out.push(bytes);
        }
        Ok(out)
    }

    /// The host's confirmation that the slot has drained: quarantined slot
    /// PIDs and slot programme numbers become available again to a different
    /// `(source, PID)` / `(source, programme number)`.
    ///
    /// "Drained" means every packet the host wrote to the slot *before* the
    /// removal that released the entry has been read back through
    /// [`read_back`](Self::read_back) (or otherwise consumed). A host that
    /// drives its own [`Driver`] and slot-data threads without [`SlotMuxIo`]
    /// calls it only after the last read-back of the pre-removal slot output
    /// has completed; calling it earlier lets a packet still in flight under
    /// the old slot PID be read back under the new holder's mapping.
    /// [`SlotMuxIo`] calls it itself once a `feed_packet` has drained the
    /// device with nothing outstanding.
    ///
    /// Quarantined entries stay out of the allocator until this call, so a
    /// host that never makes it eventually sees
    /// [`SlotMuxError::PidSpaceExhausted`] on `add_service` even with few
    /// services selected: that error then means "call `release_drained`",
    /// not "too many services".
    pub fn release_drained(&mut self) {
        self.pid_map.release_drained();
        self.program_map.release_drained();
    }

    /// The slot's synthesised CAT as whole 188-byte TS packets on PID 0x0001
    /// (ISO/IEC 13818-1 §2.4.4.6, §2.4.4.7) as they would be emitted next,
    /// with the next continuity counter on 0x0001: the union of every
    /// registered source's `CA_descriptor`s with their `CA_PID`s rewritten to
    /// slot PIDs, deduplicated by `(CA_system_id, slot CA_PID)`. When the
    /// union exceeds one CAT section the set spans several sections
    /// (`section_number` 0..=`last_section_number`, one `version_number`),
    /// packetised back to back. Empty when no source has a CAT. Its
    /// `version_number` increments on each content change; a single source
    /// whose CAT needs no remap gets the same `CA_descriptor`s as its own
    /// (the sections are regenerated, not copied).
    ///
    /// This is an inspection/build helper: the emission path is
    /// [`write_packet`](Self::write_packet) on a source's CAT PID, which
    /// returns the CAT packet(s) in place of that source packet and advances
    /// the counter.
    #[must_use]
    pub fn slot_cat_packets(&self) -> Vec<u8> {
        let Some(mut packetiser) = self.cat_packetiser() else {
            return Vec::new();
        };
        let mut bytes = Vec::new();
        self.extend_cat(&mut packetiser, &mut bytes);
        bytes
    }

    /// A packetiser on 0x0001 carrying the current continuity counter, or
    /// `None` when no source has a CAT.
    fn cat_packetiser(&self) -> Option<SectionPacketiser> {
        if self.slot_cat_sections.is_empty() {
            return None;
        }
        let cc = *self.cat_cc.lock().unwrap_or_else(|e| e.into_inner());
        Some(SectionPacketiser::with_continuity(
            CAT_PID,
            mpeg_ts::ts::ContinuityCounter::from_wire_masked(cc),
        ))
    }

    /// Append the whole slot CAT set (every section, back to back) to `out`.
    fn extend_cat(&self, packetiser: &mut SectionPacketiser, out: &mut Vec<u8>) {
        let sections: Vec<&[u8]> = self.slot_cat_sections.iter().map(Vec::as_slice).collect();
        let mut packets = Vec::new();
        packetiser.packetise_into(&sections, &mut packets);
        for packet in &packets {
            out.extend_from_slice(packet);
        }
    }

    /// Packetise the current slot CAT set into `out` and advance the 0x0001
    /// continuity counter past the emitted packets, under one lock so
    /// concurrent writers never emit the same counter twice. `false` (and
    /// `out` untouched) when no source has a CAT.
    fn emit_slot_cat_into(&self, out: &mut Vec<u8>) -> bool {
        if self.slot_cat_sections.is_empty() {
            return false;
        }
        let mut cc = self.cat_cc.lock().unwrap_or_else(|e| e.into_inner());
        let mut packetiser = SectionPacketiser::with_continuity(
            CAT_PID,
            mpeg_ts::ts::ContinuityCounter::from_wire_masked(*cc),
        );
        self.extend_cat(&mut packetiser, out);
        *cc = packetiser.continuity_counter().value();
        true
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
        let pids = service_slot_pids(&es_pids, &ca_pids, pmt.pcr_pid);
        for pid in &pids {
            match self.pid_map.bind(source, *pid) {
                Ok(_) => bound.push(*pid),
                Err(err) => return Err(self.abort_select(source, key, &bound, err)),
            }
        }
        let mapped = MappedPmt::new(pmt, source, slot_number, &self.pid_map);
        let built = self.build_slot_ca_pmt(&mapped.view(), list_management, cmd_id);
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
        self.slot_program_numbers
            .insert(key, ProgramNumber::new(slot_number));
        if let Some(previous) = previous {
            self.release_service_pids(
                source,
                &previous.es_pids,
                &previous.ca_pids,
                previous.pcr_pid,
            );
        }
        self.sources.insert(source);
        self.rebuild_required();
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

    /// Release `(source, pid)` when nothing in the slot still holds it: no
    /// selected service of the source lists it (ES, ECM or dedicated PCR)
    /// and it is not one of the source's EMM PIDs.
    fn release_if_unused(&mut self, source: SourceId, pid: Pid) {
        let held_elsewhere = self.services.values().any(|s| {
            s.identity.source == source
                && (s.es_pids.contains(&pid)
                    || s.ca_pids.contains(&pid)
                    || (s.pcr_pid != NULL_PID && s.pcr_pid == pid))
        }) || self.is_emm(source, pid);
        if !held_elsewhere {
            self.pid_map.release(source, pid);
        }
    }

    fn is_emm(&self, source: SourceId, pid: Pid) -> bool {
        self.source_emms
            .get(&source)
            .is_some_and(|entries| entries.iter().any(|e| e.ca_pid == pid))
    }

    /// Release every PID a service being removed or updated held a reference
    /// to, after its record was taken out of `services`.
    fn release_service_pids(
        &mut self,
        source: SourceId,
        es_pids: &[Pid],
        ca_pids: &[Pid],
        pcr_pid: Pid,
    ) {
        for pid in service_slot_pids(es_pids, ca_pids, pcr_pid) {
            self.release_if_unused(source, pid);
        }
    }

    /// Recompute the per-source `required_pids` cache after a control change.
    fn rebuild_required(&mut self) {
        for &source in &self.sources {
            let pids = self.compute_required(source);
            if pids.is_empty() {
                self.required_cache.remove(&source);
            } else {
                self.required_cache.insert(source, pids);
            }
        }
        self.required_cache.retain(|s, _| self.sources.contains(s));
    }

    /// `ES ∪ ECM ∪ dedicated PCR ∪ EMM ∪ CAT` for one source.
    fn compute_required(&self, source: SourceId) -> BTreeSet<Pid> {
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
        if let Some(emm) = self.source_emms.get(&source) {
            pids.extend(emm.iter().map(|e| e.ca_pid));
        }
        if self.sources.contains(&source) {
            pids.insert(CAT_PID);
        }
        pids
    }

    /// Whether a source's CAT packets are answered with the slot's
    /// synthesised CAT: the source is registered and has at least one
    /// service, EMM entry or CAT (its synthesised CAT) on the slot.
    fn slot_cat_required(&self, source: SourceId) -> bool {
        self.services.values().any(|s| s.identity.source == source)
            || self.source_emms.contains_key(&source)
    }

    /// Rebuild the slot's synthesised CAT section when its content changed;
    /// its `version_number` increments on each change. The 0x0001 continuity
    /// counter is untouched: it runs continuously across version changes.
    fn rebuild_slot_cat(&mut self) -> Result<(), SlotMuxError> {
        let mut seen: BTreeSet<(u16, Pid)> = BTreeSet::new();
        let mut loop_bytes: Vec<u8> = Vec::new();
        for (source, entries) in &self.source_emms {
            for entry in entries {
                let Some(slot_pid) = self.pid_map.lookup(*source, entry.ca_pid) else {
                    continue;
                };
                if !seen.insert((entry.ca_system_id, slot_pid)) {
                    continue;
                }
                let ca = CaDescriptor::new(entry.ca_system_id, slot_pid, &entry.private_data);
                loop_bytes
                    .extend_from_slice(&ca.try_to_bytes().map_err(SlotMuxError::CatSerialize)?);
            }
        }
        if loop_bytes == self.slot_cat_loop {
            return Ok(());
        }
        let next_version = match self.slot_cat_version {
            None => CAT_VERSION_FIRST,
            Some(v) => (v + 1) & CAT_VERSION_MASK,
        };
        let sections = build_cat_sections(&loop_bytes, next_version)?;
        self.slot_cat_loop = loop_bytes;
        self.slot_cat_version = Some(next_version);
        self.slot_cat_sections = sections;
        Ok(())
    }

    /// The PIDs a source needs on the slot: its selected services' ES PIDs,
    /// ECM PIDs (programme and ES level combined) and dedicated PCR PIDs
    /// (ISO/IEC 13818-1 §2.4.4.9, excluding `0x1FFF`), its EMM PIDs from its
    /// CAT (ISO/IEC 13818-1 §2.4.4.7) and its CAT PID (`0x0001`) for every
    /// registered source (so a source CAT packet is always answered with the
    /// slot's synthesised CAT), sorted. Empty for an unknown source.
    #[must_use]
    pub fn required_pids(&self, source: SourceId) -> Vec<Pid> {
        self.required_cache
            .get(&source)
            .map(|pids| pids.iter().copied().collect())
            .unwrap_or_default()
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

    /// Whether a slot PID is released and waiting for
    /// [`release_drained`](Self::release_drained).
    #[must_use]
    pub fn is_pid_quarantined(&self, slot_pid: Pid) -> bool {
        self.pid_map.is_quarantined(slot_pid)
    }

    /// The `ca_pmt` programme number a selected service is sent under.
    #[must_use]
    pub fn slot_program_number(&self, key: ServiceKey) -> Option<ProgramNumber> {
        self.slot_program_numbers.get(&key).copied()
    }

    /// The selected service a slot programme number names: the reverse of
    /// [`slot_program_number`](Self::slot_program_number), for a
    /// `ca_pmt_reply` (EN 50221 §8.4.3.5), which carries the slot programme
    /// number and nothing else. `None` for a number no selected service
    /// holds, including one quarantined after a deselect.
    #[must_use]
    pub fn service_for_slot_program(&self, slot_program_number: u16) -> Option<ServiceKey> {
        self.slot_program_numbers
            .iter()
            .find(|(_, n)| n.value() == slot_program_number)
            .map(|(key, _)| *key)
    }

    /// The selected services, in `ServiceKey` order.
    pub fn services(&self) -> impl Iterator<Item = ServiceKey> + '_ {
        self.services.keys().copied()
    }

    /// Write one packet from `source` for the CAM without allocating: the
    /// source's PID must be in its [`required_pids`](Self::required_pids),
    /// else the packet is filtered out (`WriteOutcome::Filtered`, `out`
    /// untouched); otherwise `out` receives the whole 188-byte packet with its
    /// header PID rewritten to the slot PID (ISO/IEC 13818-1 §2.4.3.2
    /// Table 2-2; §2.4.3.3) and the result is `WriteOutcome::Written
    /// { slot_pid }`. Byte-identical to what [`write_packet`](Self::write_packet)
    /// returns.
    ///
    /// A source CAT packet (PID 0x0001) is not handled here: the synthesised
    /// slot CAT can span several TS packets, so use
    /// [`write_source_cat`](Self::write_source_cat) or
    /// [`write_packet`](Self::write_packet) for it.
    ///
    /// Exactly once per source packet: there is no deduplication. Call it
    /// once per `(source, packet)`; writing the same packet twice returns
    /// [`WriteOutcome::Written`] twice and the caller forwards two copies to
    /// the CAM. A host that fans one source stream out to several consumers
    /// must call this only for the slot's own copy.
    ///
    /// Takes `&self`: the write path never mutates the multiplexer.
    ///
    /// # Errors
    /// [`SlotMuxError::NotAligned`], [`SlotMuxError::BadSync`],
    /// [`SlotMuxError::UnknownSource`], [`SlotMuxError::UnboundPid`].
    pub fn write_packet_into(
        &self,
        source: SourceId,
        packet: &[u8],
        out: &mut [u8; TS_PACKET_SIZE],
    ) -> Result<WriteOutcome, SlotMuxError> {
        let packet = check_packet(packet)?;
        let header = self.check_source(source, packet)?;
        let pid = header.pid;
        if pid == CAT_PID || !self.pid_required(source, pid) {
            return Ok(WriteOutcome::Filtered);
        }
        let slot_pid = self.slot_pid_for(source, pid)?;
        rewrite_pid_into(packet, header, slot_pid, out);
        Ok(WriteOutcome::Written { slot_pid })
    }

    /// Write one packet from `source` for the CAM: the source's PID must be
    /// in its [`required_pids`](Self::required_pids), else the packet is
    /// filtered out; the header PID is rewritten to the slot PID
    /// (ISO/IEC 13818-1 §2.4.3.2 Table 2-2; §2.4.3.3) and the whole packet is
    /// returned for the caller to write to the slot exactly once.
    ///
    /// A source CAT packet (PID 0x0001) of a source with a registered CAT is
    /// replaced by the slot's current synthesised CAT packet(s) on PID
    /// 0x0001 (`WriteOutcome::Written { slot_pid: 0x0001 }`), so the CAT
    /// repeats at the sources' own cadence. The synthesised CAT keeps its own
    /// `continuity_counter` on 0x0001, continuous across version bumps and
    /// across sources; that counter is behind interior mutability so this
    /// takes `&self`.
    ///
    /// Exactly once per source packet: there is no deduplication. Call it
    /// once per `(source, packet)`; writing the same source packet twice
    /// forwards two copies to the CAM, and writing the same source CAT packet
    /// twice returns the synthesised slot CAT set twice (each call advances
    /// its `0x0001` continuity counter). A host that fans one source stream
    /// out to several consumers must call this only for the slot's own copy.
    ///
    /// This is the allocating convenience over
    /// [`write_packet_into`](Self::write_packet_into) and
    /// [`write_source_cat`](Self::write_source_cat); a caller with a per-packet
    /// buffer uses those instead.
    ///
    /// Takes `&self`: apart from the CAT continuity counter the data path
    /// never mutates the multiplexer.
    ///
    /// # Errors
    /// [`SlotMuxError::NotAligned`], [`SlotMuxError::BadSync`],
    /// [`SlotMuxError::UnknownSource`], [`SlotMuxError::UnboundPid`].
    pub fn write_packet(
        &self,
        source: SourceId,
        packet: &[u8],
    ) -> Result<(Vec<u8>, WriteOutcome), SlotMuxError> {
        let packet = check_packet(packet)?;
        let header = self.check_source(source, packet)?;
        if header.pid == CAT_PID {
            let mut out = Vec::new();
            let outcome = self.emit_source_cat(source, header, &mut out);
            return Ok((out, outcome));
        }
        let mut out = [0u8; TS_PACKET_SIZE];
        let outcome = self.write_packet_into(source, packet, &mut out)?;
        if matches!(outcome, WriteOutcome::Written { .. }) {
            Ok((out.to_vec(), outcome))
        } else {
            Ok((Vec::new(), outcome))
        }
    }

    /// The slot's synthesised CAT in place of a source CAT packet (PID
    /// 0x0001) from `source`, extending `out` with every 188-byte TS packet
    /// of the current CAT set on PID 0x0001 and returning
    /// `WriteOutcome::Written { slot_pid: 0x0001 }`; a source with no CAT, or
    /// a source CAT packet without `payload_unit_start_indicator`, is
    /// `WriteOutcome::Filtered` and `out` is untouched.
    ///
    /// The set may span several packets (one section each or packed), so
    /// `out` is a `Vec` the caller reuses across calls; its
    /// `continuity_counter` on 0x0001 is continuous across version bumps,
    /// sources and sections (behind interior mutability, so this takes
    /// `&self`).
    ///
    /// Exactly once per source CAT packet: there is no deduplication. Each
    /// call extends `out` with the whole current synthesised CAT set and
    /// advances the `0x0001` continuity counter by the number of packets
    /// emitted, so writing the same source CAT packet twice emits the CAT set
    /// twice (with two counter sequences) rather than once. A host that fans
    /// one source stream out to several consumers must call this only for
    /// the slot's own copy.
    ///
    /// # Errors
    /// [`SlotMuxError::NotAligned`], [`SlotMuxError::BadSync`],
    /// [`SlotMuxError::UnknownSource`].
    pub fn write_source_cat(
        &self,
        source: SourceId,
        packet: &[u8],
        out: &mut Vec<u8>,
    ) -> Result<WriteOutcome, SlotMuxError> {
        let packet = check_packet(packet)?;
        let header = self.check_source(source, packet)?;
        Ok(self.emit_source_cat(source, header, out))
    }

    /// Read back one descrambled packet from the slot without allocating a
    /// per-packet services list: its slot PID is resolved through the inverse
    /// map, the original PID restored in the header, and `on_delivery` is
    /// called once for each selected service of that source that lists the
    /// PID (its ES, ECM or dedicated PCR PID), in `ServiceKey` order.
    ///
    /// The CAT and a source's EMM PIDs are the CAM's own input and are never
    /// delivered to a service: a read-back packet on either produces no call.
    /// A slot PID no selected service lists (or a quarantined one) produces
    /// no call. The restored packet is one shared `Arc<[u8]>` (allocated only
    /// when at least one service takes the packet) and cloned for each
    /// delivery: one `Arc` reference-count bump per call, no allocation.
    /// The [`read_back`](Self::read_back) method wraps this into a `Vec`.
    ///
    /// Takes `&self`: the read path never mutates the multiplexer.
    ///
    /// # Errors
    /// [`SlotMuxError::NotAligned`], [`SlotMuxError::BadSync`].
    pub fn read_back_with(
        &self,
        packet: &[u8],
        mut on_delivery: impl FnMut(ServiceDelivery),
    ) -> Result<(), SlotMuxError> {
        let packet = check_packet(packet)?;
        let header = TsHeader::parse(&packet[..TsHeader::serialized_len()])
            .map_err(|_| SlotMuxError::BadSync { sync: packet[0] })?;
        let Some((source, original_pid)) = self.pid_map.inverse(header.pid) else {
            return Ok(());
        };
        if original_pid == CAT_PID || self.is_emm(source, original_pid) {
            return Ok(());
        }
        if !self
            .services
            .values()
            .any(|s| s.identity.source == source && service_lists(s, original_pid))
        {
            return Ok(());
        }
        let restored: Arc<[u8]> = if original_pid == header.pid {
            Arc::from(packet)
        } else {
            Arc::from(rewrite_pid_owned(packet, header, original_pid))
        };
        for service in self
            .services
            .values()
            .filter(|s| s.identity.source == source && service_lists(s, original_pid))
        {
            on_delivery(ServiceDelivery {
                service: service.identity,
                pid: original_pid,
                packet: Arc::clone(&restored),
            });
        }
        Ok(())
    }

    /// Read back one descrambled packet from the slot: its slot PID is
    /// resolved through the inverse map, the original PID restored in the
    /// header, and one [`ServiceDelivery`] returned for each selected service
    /// of that source that lists the PID (its ES, ECM or dedicated PCR PID).
    ///
    /// The CAT and a source's EMM PIDs are the CAM's own input and are never
    /// delivered to a service: a read-back packet on either produces no
    /// delivery. A slot PID no selected service lists (or a quarantined one)
    /// yields an empty list. The restored packet is one shared allocation.
    ///
    /// This collects [`read_back_with`](Self::read_back_with); a caller that
    /// dispatches each delivery itself uses that instead.
    ///
    /// Takes `&self`: the read path never mutates the multiplexer.
    ///
    /// # Errors
    /// [`SlotMuxError::NotAligned`], [`SlotMuxError::BadSync`].
    pub fn read_back(&self, packet: &[u8]) -> Result<Vec<ServiceDelivery>, SlotMuxError> {
        let mut out = Vec::new();
        self.read_back_with(packet, |d| out.push(d))?;
        Ok(out)
    }

    /// Check the packet length, sync byte and that `source` is registered;
    /// returns the parsed transport header.
    fn check_source(&self, source: SourceId, packet: &[u8]) -> Result<TsHeader, SlotMuxError> {
        let header = TsHeader::parse(&packet[..TsHeader::serialized_len()])
            .map_err(|_| SlotMuxError::BadSync { sync: packet[0] })?;
        if !self.sources.contains(&source) {
            return Err(SlotMuxError::UnknownSource { source_id: source });
        }
        Ok(header)
    }

    /// Whether a source PID is in the source's cached `required_pids`.
    fn pid_required(&self, source: SourceId, pid: Pid) -> bool {
        self.required_cache
            .get(&source)
            .is_some_and(|pids| pids.contains(&pid))
    }

    /// The slot PID bound for `(source, pid)`.
    fn slot_pid_for(&self, source: SourceId, pid: Pid) -> Result<Pid, SlotMuxError> {
        self.pid_map
            .lookup(source, pid)
            .ok_or(SlotMuxError::UnboundPid {
                source_id: source,
                pid,
            })
    }

    /// Extend `out` with the synthesised CAT set when `source`'s CAT packet
    /// is a PUSI packet from a registered source; `Filtered` otherwise.
    fn emit_source_cat(
        &self,
        source: SourceId,
        header: TsHeader,
        out: &mut Vec<u8>,
    ) -> WriteOutcome {
        if !self.slot_cat_required(source) || !header.pusi {
            return WriteOutcome::Filtered;
        }
        match self.emit_slot_cat_into(out) {
            true => WriteOutcome::Written { slot_pid: CAT_PID },
            false => WriteOutcome::Filtered,
        }
    }
}

/// Whether a service's own PID list (ES, ECM or dedicated PCR) contains
/// `pid`.
fn service_lists(service: &SelectedService, pid: Pid) -> bool {
    service.es_pids.contains(&pid)
        || service.ca_pids.contains(&pid)
        || (service.pcr_pid != NULL_PID && service.pcr_pid == pid)
}

/// The `(source, PID)` pairs a service holds a slot mapping for: its ES and
/// ECM PIDs plus its dedicated PCR PID (when not `0x1FFF`), deduplicated and
/// in a stable order.
fn service_slot_pids(es_pids: &[Pid], ca_pids: &[Pid], pcr_pid: Pid) -> Vec<Pid> {
    let mut seen = BTreeSet::new();
    let mut out = Vec::new();
    for pid in es_pids.iter().chain(ca_pids.iter()).copied() {
        if seen.insert(pid) {
            out.push(pid);
        }
    }
    if pcr_pid != NULL_PID && seen.insert(pcr_pid) {
        out.push(pcr_pid);
    }
    out
}
/// Maximum descriptor-loop bytes in one CAT section: `section_length` is
/// capped at 1021 (ISO/IEC 13818-1 §2.4.4.6), less the 5-byte extension
/// header (`table_id_extension` .. `last_section_number`) and 4-byte CRC
/// (`private/specs-verified/mpeg/mpeg-ts/tables/h222_0/psi_section.md`), as
/// [`dvb_si::tables::descriptor_section`] enforces on serialize.
const CAT_SECTION_LOOP_MAX: usize = 1012;
/// `last_section_number` is an 8-bit field (ISO/IEC 13818-1 §2.4.4.6), so a
/// table has at most 256 sections, numbered `0..=255`.
const CAT_SECTION_COUNT_MAX: usize = 256;

/// Split the slot CAT descriptor union into whole CAT sections of one
/// `version_number` (ISO/IEC 13818-1 §2.4.4.6, §2.4.4.7): each section takes
/// whole `CA_descriptor`s in union order up to `CAT_SECTION_LOOP_MAX` bytes,
/// `section_number` runs 0..=`last_section_number`. Empty loop, empty set.
///
/// # Errors
/// [`SlotMuxError::CatSerialize`] from the CAT serializer, or with
/// [`broadcast_core::error::LimitExceeded`] when the union needs more than
/// `CAT_SECTION_COUNT_MAX` sections, or a single re-encoded `CA_descriptor`
/// longer than one section.
fn build_cat_sections(loop_bytes: &[u8], version: u8) -> Result<Vec<Vec<u8>>, SlotMuxError> {
    if loop_bytes.is_empty() {
        return Ok(Vec::new());
    }
    let too_short = |need: usize, have: usize, what: &'static str| {
        SlotMuxError::CatSerialize(dvb_si::error::Error::BufferTooShort(
            broadcast_core::error::BufferTooShort::new(need, have, what),
        ))
    };
    let mut ranges: Vec<(usize, usize)> = Vec::new();
    let mut start = 0;
    let mut pos = 0;
    while pos < loop_bytes.len() {
        let header_end = pos + CA_DESCRIPTOR_HEADER_LEN;
        if header_end > loop_bytes.len() {
            return Err(too_short(
                CA_DESCRIPTOR_HEADER_LEN,
                loop_bytes.len() - pos,
                "slot CAT CA_descriptor header",
            ));
        }
        let end = header_end + usize::from(loop_bytes[pos + 1]);
        if end > loop_bytes.len() {
            return Err(too_short(
                end - pos,
                loop_bytes.len() - pos,
                "slot CAT CA_descriptor",
            ));
        }
        if end - start > CAT_SECTION_LOOP_MAX {
            if pos == start {
                return Err(SlotMuxError::CatSerialize(
                    dvb_si::error::Error::LimitExceeded(broadcast_core::error::LimitExceeded::new(
                        "CAT section descriptor loop",
                        CAT_SECTION_LOOP_MAX as u64,
                        (end - start) as u64,
                    )),
                ));
            }
            ranges.push((start, pos));
            start = pos;
            continue;
        }
        pos = end;
    }
    ranges.push((start, loop_bytes.len()));
    let Ok(last_section_number) = u8::try_from(ranges.len() - 1) else {
        return Err(SlotMuxError::CatSerialize(
            dvb_si::error::Error::LimitExceeded(broadcast_core::error::LimitExceeded::new(
                "CAT last_section_number",
                (CAT_SECTION_COUNT_MAX - 1) as u64,
                (ranges.len() - 1) as u64,
            )),
        ));
    };
    let mut sections = Vec::with_capacity(ranges.len());
    for (section_number, (start, end)) in (0u8..).zip(ranges) {
        let section = CatSection::new(
            version,
            true,
            section_number,
            last_section_number,
            DescriptorLoop::new(&loop_bytes[start..end]),
        );
        sections.push(section.try_to_bytes().map_err(SlotMuxError::CatSerialize)?);
    }
    Ok(sections)
}

/// Descriptor header bytes (tag + length) in a descriptor loop.
const CA_DESCRIPTOR_HEADER_LEN: usize = 2;

/// Copy `packet` with its transport header PID replaced by `pid`.
fn rewrite_pid_owned(packet: &[u8], header: TsHeader, pid: Pid) -> Vec<u8> {
    let mut out = packet.to_vec();
    let mut rewritten = header;
    rewritten.pid = pid;
    out[..TsHeader::serialized_len()].copy_from_slice(&rewritten.to_bytes());
    out
}

/// Copy `packet` into `out` with its transport header PID replaced by `pid`.
fn rewrite_pid_into(packet: &[u8], header: TsHeader, pid: Pid, out: &mut [u8; TS_PACKET_SIZE]) {
    out.copy_from_slice(packet);
    let mut rewritten = header;
    rewritten.pid = pid;
    out[..TsHeader::serialized_len()].copy_from_slice(&rewritten.to_bytes());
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
/// [`feed_packet`](Self::feed_packet) goes to the data device once (a source
/// CAT packet is replaced by the slot's synthesised CAT packets, see
/// [`CiSlotMux::write_source_cat`]) and the descrambled packets are read back and
/// delivered per service. A successful `feed_packet` leaves nothing
/// outstanding, so it also calls [`CiSlotMux::release_drained`].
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

    /// Register a source's CAT with the multiplexer. The synthesised slot
    /// CAT goes to the data device each time a source CAT packet is fed
    /// ([`feed_packet`](Self::feed_packet) returns it, never the source CAT).
    ///
    /// # Errors
    /// See [`CiSlotMux::set_cat`].
    pub fn set_cat(&mut self, source: SourceId, cat: &CatSection<'_>) -> Result<(), SlotMuxError> {
        self.mux.set_cat(source, cat)
    }

    /// Drop a source and its CAT.
    ///
    /// # Errors
    /// See [`CiSlotMux::remove_source`].
    pub fn remove_source(&mut self, source: SourceId) -> Result<(), SlotMuxError> {
        self.mux.remove_source(source)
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
        self.mux.set_module_caids(&self.driver.cam_caids());
        let ca_pmt = self.mux.add_service(source, pmt)?;
        self.driver.send_ca_pmt_checked(&ca_pmt)?;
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
        self.mux.set_module_caids(&self.driver.cam_caids());
        let ca_pmt = self.mux.update_service(source, pmt)?;
        self.driver.send_ca_pmt_checked(&ca_pmt)?;
        Ok(())
    }

    /// Deselect a service and send its `not_selected` `ca_pmt` to the CAM.
    ///
    /// # Errors
    /// See [`CiSlotMux::remove_service`] and [`CaError`].
    pub fn remove_service(&mut self, key: ServiceKey) -> Result<(), SlotMuxError> {
        self.mux.set_module_caids(&self.driver.cam_caids());
        let ca_pmt = self.mux.remove_service(key)?;
        self.driver.send_ca_pmt_checked(&ca_pmt)?;
        Ok(())
    }

    /// Re-send a `ca_pmt` for every currently selected service after a CA
    /// session reopen, when the module's programme list is empty and
    /// `update` would be invalid (EN 50221 §8.4.3.4): builds
    /// [`CiSlotMux::reselect_ca_pmts`] with the driver's current `ca_info`
    /// CAIDs applied and sends each through [`Driver::send_ca_pmt_checked`],
    /// leaving the mux's PID and programme-number maps and quarantine
    /// untouched. An empty selection sends nothing.
    ///
    /// # Errors
    /// See [`CiSlotMux::reselect_ca_pmts`] and [`CaError`].
    pub fn reselect(&mut self) -> Result<(), SlotMuxError> {
        self.mux.set_module_caids(&self.driver.cam_caids());
        for ca_pmt in self.mux.reselect_ca_pmts()? {
            self.driver.send_ca_pmt_checked(&ca_pmt)?;
        }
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
    /// A successful call has drained everything, so it also calls
    /// [`CiSlotMux::release_drained`].
    ///
    /// # Errors
    /// See [`CiSlotMux::write_packet_into`] and
    /// [`CiSlotMux::write_source_cat`], plus any device I/O error.
    pub fn feed_packet(
        &mut self,
        source: SourceId,
        packet: &[u8],
    ) -> Result<Vec<ServiceDelivery>, SlotMuxError> {
        let mut out = std::mem::take(&mut self.undelivered);
        let mut single = [0u8; TS_PACKET_SIZE];
        let mut cat = Vec::new();
        let mapped: &[u8] = match self.mux.write_packet_into(source, packet, &mut single)? {
            WriteOutcome::Written { .. } => &single,
            WriteOutcome::Filtered => match self.mux.write_source_cat(source, packet, &mut cat)? {
                WriteOutcome::Written { .. } => &cat,
                WriteOutcome::Filtered => return self.deliver_into(out),
            },
        };
        match write_and_drain(&mut self.ci, mapped, &mut out, self.max_stalled_writes) {
            Ok(()) => {
                let delivered = self.deliver_into(out)?;
                self.mux.release_drained();
                Ok(delivered)
            }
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
            let result = self
                .mux
                .read_back_with(&bytes[pos..pos + TS_PACKET_SIZE], |delivery| {
                    out.push(delivery);
                });
            if let Err(err) = result {
                self.undelivered = bytes[pos..].to_vec();
                return Err(err);
            }
            pos += TS_PACKET_SIZE;
        }
        if pos < bytes.len() {
            self.undelivered = bytes[pos..].to_vec();
        }
        Ok(out)
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::dataplane::CiDataDevice;
    use crate::device::MockCaDevice;
    use crate::driver::tests::{CA_SESSION, driver_with_sessions, feed, r_apdu, sb};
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
        written: Vec<u8>,
    }

    impl CiDataDevice for LoopbackDevice {
        fn write(&mut self, ts: &[u8]) -> io::Result<()> {
            self.buf.extend_from_slice(ts);
            self.written.extend_from_slice(ts);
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
        assert_eq!(delivered[0].packet.as_ref(), pkt.as_slice());
        assert_eq!(delivered[0].pid, Pid::from_const(0x0100));
        let _ = CaPmt::parse(&expected).unwrap();
        let _ = feed;

        // Registering the CAT alone writes nothing; feeding a source CAT
        // packet writes the synthesised slot CAT to the data device in place
        // of the source packet, and its read-back delivers nothing.
        let cat_bytes = super::tests::build_cat(&[(0x183D, Pid::from_const(0x0A28))]);
        let cat = CatSection::parse(&cat_bytes).unwrap();
        let before = io.ci().written.len();
        io.set_cat(src, &cat).unwrap();
        assert_eq!(io.ci().written.len(), before, "set_cat writes no TS packet");
        let source_cat = packet(CAT_PID, 0, 0x01);
        let delivered = io.feed_packet(src, &source_cat).unwrap();
        assert!(
            delivered.is_empty(),
            "a CAT read-back delivers no service packet"
        );
        let after = &io.ci().written[before..];
        assert!(
            after.len() >= TS_PACKET_SIZE && after.len() % TS_PACKET_SIZE == 0,
            "a whole number of CAT packets went to the data device"
        );
        assert!(
            after
                .chunks_exact(TS_PACKET_SIZE)
                .all(|p| TsHeader::parse(&p[..4]).unwrap().pid == CAT_PID),
            "the synthesised slot CAT went to the data device on 0x0001"
        );
    }

    fn pmt_with_system(program_number: u16, video: Pid, ecm: Pid, ca_system_id: u16) -> Vec<u8> {
        let prog_ca = ca_descriptor(ca_system_id, ecm);
        let es_ca = ca_descriptor(ca_system_id, ecm);
        let mut body = vec![0x02, 0, 0];
        body.extend_from_slice(&program_number.to_be_bytes());
        body.push(0xC1);
        body.push(0);
        body.push(0);
        body.push(0xE0 | ((video.value() >> 8) as u8 & 0x1F));
        body.push(video.value() as u8);
        body.push(0xF0 | ((prog_ca.len() >> 8) as u8 & 0x0F));
        body.push(prog_ca.len() as u8);
        body.extend_from_slice(&prog_ca);
        body.push(0x1B);
        body.push(0xE0 | ((video.value() >> 8) as u8 & 0x1F));
        body.push(video.value() as u8);
        body.push(0xF0 | ((es_ca.len() >> 8) as u8 & 0x0F));
        body.push(es_ca.len() as u8);
        body.extend_from_slice(&es_ca);
        let section_length = body.len() - 3 + 4;
        body[1] = 0xB0 | ((section_length >> 8) as u8 & 0x0F);
        body[2] = (section_length & 0xFF) as u8;
        let crc = broadcast_common::crc32_mpeg2::compute(&body);
        body.extend_from_slice(&crc.to_be_bytes());
        body
    }

    const MODULE_SYSTEM: u16 = 0x0500;
    const OTHER_SYSTEM: u16 = 0x0501;

    #[test]
    fn slot_mux_io_applies_ca_info_that_arrives_after_a_selection() {
        use dvb_ci::objects::ca_info::CaInfo;
        let mut driver = driver_with_sessions();
        driver.take_notifications();
        let mut io = SlotMuxIo::new(driver, LoopbackDevice::default(), MAX_STALLED_WRITES);
        let src = SourceId::new(1);
        let pa = pmt_with_system(
            10,
            Pid::from_const(0x0100),
            Pid::from_const(0x0064),
            MODULE_SYSTEM,
        );
        let section = PmtSection::parse(&pa).unwrap();
        let unfiltered = build_ca_pmt(
            &section,
            CaPmtListManagement::Only,
            CaPmtCmdId::OkDescrambling,
        )
        .to_bytes()
        .unwrap();
        io.add_service(src, &section).unwrap();
        assert!(
            apdu_sent(io.driver(), &unfiltered),
            "before any ca_info the selection is unfiltered"
        );

        let ca_info = CaInfo {
            length_form: dvb_ci::length::LengthForm::Minimal,
            ca_system_ids: vec![MODULE_SYSTEM],
        };
        let mut body = vec![0u8; ca_info.serialized_len()];
        let n = ca_info.serialize_into(&mut body).unwrap();
        body.truncate(n);
        feed(io.driver_mut(), r_apdu(CA_SESSION, &body));
        io.take_notifications();

        let pb = pmt_with_system(
            20,
            Pid::from_const(0x0200),
            Pid::from_const(0x0164),
            OTHER_SYSTEM,
        );
        let other = PmtSection::parse(&pb).unwrap();
        io.add_service(SourceId::new(2), &other).unwrap();
        let expected = dvb_ci::builder::build_ca_pmt_for_caids(
            &other,
            &[MODULE_SYSTEM],
            CaPmtListManagement::Add,
            CaPmtCmdId::OkDescrambling,
        )
        .to_bytes()
        .unwrap();
        let unfiltered_add =
            build_ca_pmt(&other, CaPmtListManagement::Add, CaPmtCmdId::OkDescrambling)
                .to_bytes()
                .unwrap();
        assert_ne!(expected, unfiltered_add);
        assert!(
            apdu_sent(io.driver(), &expected),
            "the next build after ca_info is filtered to the module's CAIDs"
        );
        assert!(
            !apdu_sent(io.driver(), &unfiltered_add),
            "the un-filtered ca_pmt of the unsupported system is not sent"
        );
    }

    #[test]
    fn slot_mux_io_surfaces_a_refused_ca_pmt_as_the_typed_error() {
        use crate::driver::{Driver, DriverBounds};
        use crate::stack::StackBounds;
        let bounds =
            DriverBounds::en50221_host().with_stack(StackBounds::en50221_host().with_transport(
                crate::transport::TransportBounds::en50221_host().with_max_outbound_queue(0),
            ));
        let driver = Driver::new(MockCaDevice::new([]), bounds, Arc::new(|| None));
        let mut io = SlotMuxIo::new(driver, LoopbackDevice::default(), MAX_STALLED_WRITES);
        let pa = pmt_with_system(
            10,
            Pid::from_const(0x0100),
            Pid::from_const(0x0064),
            MODULE_SYSTEM,
        );
        let section = PmtSection::parse(&pa).unwrap();
        let err = io
            .add_service(SourceId::new(1), &section)
            .expect_err("a refused ca_pmt must surface, not be ignored");
        assert!(
            matches!(err, SlotMuxError::Ca(CaError::NotSent { .. })),
            "expected CaError::NotSent, got {err:?}"
        );
        assert!(io.driver().managed_ca().services().is_empty());
    }

    #[test]
    fn slot_mux_io_keeps_entitlement_notifications_and_leaves_the_managed_set_empty() {
        use crate::driver::tests::ca_pmt_reply_for;
        use dvb_ci::objects::ca_pmt_reply::CaEnable;
        let mut driver = driver_with_sessions();
        driver.take_notifications();
        let mut io = SlotMuxIo::new(driver, LoopbackDevice::default(), MAX_STALLED_WRITES);
        let mux_pmt = pmt_with_system(
            20,
            Pid::from_const(0x0100),
            Pid::from_const(0x0064),
            MODULE_SYSTEM,
        );
        io.add_service(SourceId::new(1), &PmtSection::parse(&mux_pmt).unwrap())
            .unwrap();
        assert!(
            io.driver().managed_ca().services().is_empty(),
            "the mux owns its selection; the driver's managed set stays empty"
        );

        let driver_pmt = pmt_with_system(
            10,
            Pid::from_const(0x0200),
            Pid::from_const(0x0164),
            MODULE_SYSTEM,
        );
        io.driver_mut()
            .add_service(&PmtSection::parse(&driver_pmt).unwrap())
            .unwrap();
        assert_eq!(io.driver().managed_ca().services().len(), 1);
        assert!(!io.driver().managed_ca().services().contains_key(&20));

        for ca_enable in [CaEnable::NotPossibleNoEntitlement, CaEnable::Possible] {
            let reply = ca_pmt_reply_for(10, Some(ca_enable));
            let mut body = vec![0u8; reply.serialized_len()];
            let n = reply.serialize_into(&mut body).unwrap();
            body.truncate(n);
            feed(io.driver_mut(), r_apdu(CA_SESSION, &body));
        }
        let notes = io.take_notifications();
        assert!(
            notes.iter().any(|n| matches!(
                n,
                Notification::Entitlement {
                    program_number: 10,
                    ca_enable: CaEnable::Possible,
                    descrambling_ok: true,
                }
            )),
            "the reply edge surfaces on the mux's driver: {notes:?}"
        );
    }

    #[test]
    fn slot_mux_io_reselect_sends_only_then_add_and_keeps_maps() {
        let mut driver = driver_with_sessions();
        driver.take_notifications();
        let mut io = SlotMuxIo::new(driver, LoopbackDevice::default(), MAX_STALLED_WRITES);
        let pa = pmt_with_system(
            10,
            Pid::from_const(0x0100),
            Pid::from_const(0x0064),
            MODULE_SYSTEM,
        );
        let pb = pmt_with_system(
            20,
            Pid::from_const(0x0200),
            Pid::from_const(0x0164),
            MODULE_SYSTEM,
        );
        io.add_service(SourceId::new(1), &PmtSection::parse(&pa).unwrap())
            .unwrap();
        io.add_service(SourceId::new(2), &PmtSection::parse(&pb).unwrap())
            .unwrap();
        let expected = io.mux().reselect_ca_pmts().unwrap();
        assert_eq!(expected.len(), 2);
        assert_eq!(expected[0][4], 0x03, "only");
        assert_eq!(expected[1][4], 0x04, "add");

        io.reselect().unwrap();
        io.driver_mut().device_mut().inbound.push_back(sb());
        io.driver_mut().device_mut().inbound.push_back(sb());
        io.pump(Duration::from_millis(10)).unwrap();
        for ca_pmt in &expected {
            assert!(apdu_sent(io.driver(), ca_pmt), "reselect sent every ca_pmt");
        }
        assert_eq!(io.mux().reselect_ca_pmts().unwrap(), expected);
    }

    /// A CAT section carrying the given (CAID, EMM PID) descriptors.
    pub(super) fn build_cat(entries: &[(u16, Pid)]) -> Vec<u8> {
        let mut descs = Vec::new();
        for (caid, pid) in entries {
            descs.extend_from_slice(&ca_descriptor(*caid, *pid));
        }
        let mut body = vec![0x01, 0, 0, 0xFF, 0xFF, 0xC1, 0x00, 0x00];
        body.extend_from_slice(&descs);
        let section_length = body.len() - 3 + 4;
        body[1] = 0xB0 | ((section_length >> 8) as u8 & 0x0F);
        body[2] = (section_length & 0xFF) as u8;
        let crc = broadcast_common::crc32_mpeg2::compute(&body);
        body.extend_from_slice(&crc.to_be_bytes());
        body
    }
}
