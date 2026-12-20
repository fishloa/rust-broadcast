//! CI-slot multiplexer (#5080, #5106): services from several transport streams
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
//! - **Control path** (the `prepare_*` / `commit` family, #5106): one `ca_pmt`
//!   per selected programme, built with [`dvb_ci::builder`] (EN 50221
//!   §8.4.3.4 Table 25) from a PMT whose programme number, elementary stream
//!   PIDs and `CA_descriptor` `CA_PID`s (ISO/IEC 13818-1 §2.6.16) are
//!   rewritten to the slot's numbers, sent as `only`/`add`/`update` +
//!   `ok_descrambling` and, on deselect, `update` + `not_selected`. Every
//!   change is two-phase: [`prepare_add`](CiSlotMux::prepare_add),
//!   [`prepare_update`](CiSlotMux::prepare_update),
//!   [`prepare_remove`](CiSlotMux::prepare_remove) and
//!   [`prepare_reprogram`](CiSlotMux::prepare_reprogram) return the `ca_pmt`
//!   plus a [`PreparedCaPmt`] token and mutate nothing; [`commit`](CiSlotMux::commit) applies the
//!   change once the host has sent the `ca_pmt`; dropping the token aborts it.
//!   [`SlotMuxIo`] drives the same sequence over a [`Driver`].
//!   With [`CiSlotMux::set_module_caids`] non-empty, every `ca_pmt` keeps only
//!   the programme- and ES-level `CA_descriptor`s of those `CA_system_id`s
//!   (#5090); the synthesised slot CAT is never filtered (it is the sources'
//!   union). [`CiSlotMux::reselect_ca_pmts`] re-sends the current selection
//!   as `only` + `add` after a CA session reopen, leaving every map and
//!   quarantine entry untouched.
//! - **Selections are reference-counted** (#5106) by an opaque
//!   [`HolderId`]. The first holder of a `(source, programme)` key receives
//!   the `ca_pmt`; a later holder of the same key is [`AddOutcome::AlreadyHeld`]
//!   (or [`AddOutcome::Updated`] when its PMT differs). Only the last holder's
//!   removal produces the `not_selected` `ca_pmt` and releases the slot PIDs
//!   and programme number; an earlier one is [`RemoveOutcome::StillHeld`].
//!   The mux never fans read-back out to holders: there is one consumer per
//!   key (the host's data plane), and read-back delivers per selected key.
//! - **Read path** ([`CiSlotMux::read_back_with`], or the collecting
//!   [`CiSlotMux::read_back`]): every descrambled packet is
//!   restored to its original PID through the inverse map and delivered once
//!   to each selected service of its source that lists that PID. It also
//!   records the delivery position of the slot PID, which is how the mux
//!   follows quarantine drain (#5106, see below).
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
//!   and are not delivered to services on read-back. A source's CAT survives
//!   its last service leaving (#5106): the EMM PIDs stay bound and the
//!   synthesised CAT keeps its entries until the source is dropped
//!   ([`CiSlotMux::remove_source`], closing or forced).
//! - **Filtering**: [`CiSlotMux::source_wants`] is the cheap packet-hot-path
//!   query "does the source want this PID in the slot" (its selected
//!   services' ES PIDs, ECM PIDs, dedicated PCR PIDs, its EMM PIDs and its
//!   own CAT PID); [`CiSlotMux::required_pids`] lists the same set.
//!
//! # Two-phase select / deselect
//!
//! A host sends a `ca_pmt` over a bounded command channel that can be full or
//! closed. The mux therefore never mutates on a prepare: a
//! [`PreparedCaPmt`] carries the token of one planned transition; the host
//! sends the returned `ca_pmt`, then calls [`commit`](CiSlotMux::commit) with
//! the token; dropping the token aborts and leaves every map, selection and
//! quarantine exactly as it was. If the send fails the host drops the token.
//! Only one prepared transition may be outstanding at a time (a later prepare
//! or any other control call discards an uncommitted one, and committing the
//! discarded token is [`SlotMuxError::StaleToken`]); a host that serialises
//! its control plane never meets that.
//!
//! A programme-number change on a selected key (only described, never produced
//! by this mux, whose keys carry the source's own programme number) uses
//! [`prepare_reprogram`](CiSlotMux::prepare_reprogram): one prepared
//! transition carrying the `not_selected` of the old programme and the
//! `add` of the new, atomic on commit and leaving the old selection intact on
//! abort. It can be prepared while the old key is still held by another
//! holder, in which case the old programme stays held and no `not_selected`
//! is produced ([`ChangeOutcome::OldStaysHeld`]).
//!
//! # Sequence tracking and quarantine drain
//!
//! Every forwarded packet ([`write_packet_into`](CiSlotMux::write_packet_into)
//! -> `Ok(Some(seq))`, [`write_source_cat`](CiSlotMux::write_source_cat) for
//! the synthesised CAT) takes a monotonic write sequence in that slot PID's
//! stream, also returned as a [`PacketSeq`]. The host reports **only losses**:
//! [`packet_lost(seq)`](CiSlotMux::packet_lost) for one packet refused before
//! reaching the module (writer-queue overflow) and
//! [`packets_lost(range)`](CiSlotMux::packets_lost) for a failed write of a
//! contiguous run; it never reports deliveries. Delivery is inferred from
//! read-back, which is in write order per slot PID, so the mux keeps a per
//! slot-PID watermark of the last sequence delivered.
//!
//! A slot PID or programme number released by a committed removal goes to a
//! quarantine set rather than being reused at once, because packets still in
//! flight on the slot under the old identity must not reach a new service.
//! Every removal path stamps its watermark ([`Watermark`], the highest
//! sequence issued before the release), including the PID drops of
//! [`set_cat`](CiSlotMux::set_cat) and a PMT update. The quarantine entry is
//! released inside the mux once every sequence up to its watermark is
//! delivered, lost, or older than the [`QuarantineTimeout`] the caller passed
//! to [`new_with`](CiSlotMux::new_with) (a module can swallow packets with no
//! signal). A removal's own packets therefore keep the entry quarantined until
//! they are drained, and a loss reported after a removal can only release that
//! removal early through the timeout. A same `(source, x)` may re-take its own
//! entry at any time; the host never calls a drain method (there is none).
//!
//! Quarantine entries whose timeout has elapsed are released on the control
//! calls and on [`write_packet_into`](CiSlotMux::write_packet_into) /
//! [`write_source_cat`](CiSlotMux::write_source_cat) (
//! `&self`, interior mutability); a host polls
//! [`release_expired`](CiSlotMux::release_expired) to release them on a timer.
//!
//! # Source lifetime
//!
//! [`CiSlotMux::remove_source`] marks a source as closing: it stops taking
//! writes and stops answering its CAT PID, and the mux drops it (with its CAT,
//! EMM PIDs and programme numbers) when its last selection leaves.
//! [`CiSlotMux::force_remove_source`] drops it at once and returns the
//! `not_selected` `ca_pmt`s for its remaining selections without applying
//! them: for a module pull, a host that does not send them. A source's CAT
//! survives its last service leaving, so the next service on that source
//! regains its EMM PIDs without waiting for a CAT version change.
//!
//! # Errors: retryable or not
//!
//! After a PMT or CAT change the caller chooses between retry and repair:
//!
//! - **Retryable** (a later call may succeed once the host state changes):
//!   [`SlotMuxError::NoCaDescriptor`] (the PMT has no CA yet, or is not the
//!   active section; retry on the next PMT change),
//!   [`SlotMuxError::UnknownService`] (the key is not selected; retry after
//!   selecting it), [`SlotMuxError::NotAClosingSource`] (retry the forced
//!   removal later), [`SlotMuxError::UnknownSource`] (retry after registering
//!   the source's CAT), [`SlotMuxError::StaleToken`] (redo the prepare),
//!   [`SlotMuxError::Ca`] and [`SlotMuxError::Io`] (a failed send, `CaError::NotSent`
//!   included; the token was dropped, so nothing changed: retry the prepare
//!   once the channel is open).
//! - **Capacity** (the slot is full of bound or quarantined identities):
//!   [`SlotMuxError::PidSpaceExhausted`] and
//!   [`SlotMuxError::ProgramNumberSpaceExhausted`]. Retrying after a drain
//!   (or the quarantine timeout) may succeed; retrying immediately will not.
//! - **Configuration or caller error** (needs a different argument, not a
//!   retry): [`SlotMuxError::DuplicateHolder`] (a holder id the mux already
//!   holds), [`SlotMuxError::BadProgramNumber`],
//!   [`SlotMuxError::SameProgramNumber`], [`SlotMuxError::PmtSerialize`],
//!   [`SlotMuxError::Cat`], [`SlotMuxError::CatSerialize`],
//!   [`SlotMuxError::Serialize`], [`SlotMuxError::InvalidCaPmt`],
//!   [`SlotMuxError::StrayPacket`], [`SlotMuxError::StrayLoss`],
//!   [`SlotMuxError::NotAligned`] and [`SlotMuxError::BadSync`].
//! - **Internal invariant breaks**, reported rather than panicking (never a
//!   caller error): [`SlotMuxError::UnboundPid`] and
//!   [`SlotMuxError::AlreadySelected`].
//!
//! # Typed identifiers
//!
//! [`SourceId`], [`ProgramNumber`], [`ServiceKey`], [`HolderId`],
//! [`PacketSeq`] and [`Watermark`] are the module's own newtypes: none of the
//! workspace crates this crate already depends on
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
//! # Threading
//!
//! `CiSlotMux` is `Send` and `Sync`, so it can be shared through a lock:
//! [`write_packet_into`](CiSlotMux::write_packet_into),
//! [`write_source_cat`](CiSlotMux::write_source_cat),
//! [`read_back_with`](CiSlotMux::read_back_with),
//! [`packet_lost`](CiSlotMux::packet_lost),
//! [`packets_lost`](CiSlotMux::packets_lost),
//! [`source_wants`](CiSlotMux::source_wants) and
//! [`release_expired`](CiSlotMux::release_expired) (with their allocating
//! [`write_packet`](CiSlotMux::write_packet) / [`read_back`](CiSlotMux::read_back)
//! wrappers) take `&self` (the CAT continuity counter, the write sequences and
//! the quarantine drain state are behind short-held locks) while the control
//! calls (`prepare_*`, `commit`, `set_cat`, `remove_source` and friends) take
//! `&mut self`, so a host can hold an `RwLock` for a read lock on the packet
//! path and a write lock for a bind/unbind. `SlotMuxIo<D, C>` is `Send` when
//! `D` and `C` are. Binding or unbinding one service never re-sends another
//! selected service's `ca_pmt`.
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
//! a source CAT packet) to its own data device, reports losses with
//! [`CiSlotMux::packet_lost`] / [`CiSlotMux::packets_lost`], and feeds the
//! slot's read-back to [`CiSlotMux::read_back_with`].
//!
use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::sync::{Arc, Mutex, MutexGuard};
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
/// The first write counter a slot PID's stream carries: counter `0` means
/// "no packet written yet", so a packet's sequence is always non-zero and
/// `Watermark(0)` is the empty watermark.
const SEQ_FIRST_U32: u32 = 1;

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

/// Opaque identity of one holder of a selection (#5106).
///
/// A host mints one per binding (a tuner session, a probe, a direct viewer)
/// and holds the same id across `add`, `update` and `remove` of that
/// selection. Two holders naming the same `(source, programme)` share one
/// selection: only the last holder's removal releases the slot PIDs and
/// programme number and produces the `not_selected` `ca_pmt`. The mux never
/// interprets the value beyond equality.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct HolderId(u64);

impl HolderId {
    /// Construct a holder id from its 64-bit value.
    #[must_use]
    pub const fn new(value: u64) -> Self {
        Self(value)
    }

    /// The raw value.
    #[must_use]
    pub const fn value(self) -> u64 {
        self.0
    }
}

impl std::fmt::Display for HolderId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.0)
    }
}

/// The write sequence of one forwarded packet in its slot PID's stream
/// (#5106).
///
/// Returned by [`write_packet_into`](CiSlotMux::write_packet_into) (wrapped in
/// `Some` for a forwarded packet) and [`write_source_cat`](CiSlotMux::write_source_cat)
/// for the synthesised CAT. Sequences within one slot PID strictly increase
/// in write order; 0 never names a packet.
///
/// The value packs the stream's slot PID and its per-stream write counter:
/// the slot PID is in the top 16 bits and the counter in the low 32 bits
/// (the middle 16 bits are zero), so a sequence names its stream without a
/// reverse map and the write path stays allocation-free. The counter is
/// 32 bits wide, so a stream's sequence space is `2^32 - 1` packets; past
/// that the counter would wrap and collide with an earlier sequence, which
/// is why the stream refuses further writes with
/// [`SlotMuxError::SequenceExhausted`] rather than wrapping.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct PacketSeq(u64);

impl PacketSeq {
    /// The raw sequence value.
    #[must_use]
    pub const fn value(self) -> u64 {
        self.0
    }

    /// The slot PID of the stream this sequence belongs to: the top 16 bits
    /// of the packed value.
    #[must_use]
    pub const fn slot_pid(self) -> Pid {
        Pid::from_const((self.0 >> SEQ_COUNTER_BITS) as u16)
    }

    /// The per-stream write counter: the low 32 bits of the packed value,
    /// always `>= 1` for a real sequence.
    #[must_use]
    pub const fn counter(self) -> u32 {
        (self.0 & SEQ_COUNTER_MASK) as u32
    }

    /// Rebuild a sequence from its raw packed value (a value the host kept
    /// from an earlier call). [`packet_lost`](CiSlotMux::packet_lost) and
    /// [`packets_lost`](CiSlotMux::packets_lost) validate it against what the
    /// mux issued and refuse a stray value with [`SlotMuxError::StrayLoss`].
    #[must_use]
    pub const fn from_raw(value: u64) -> Self {
        Self(value)
    }
}

impl std::fmt::Display for PacketSeq {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.0)
    }
}

/// A quarantine watermark: every sequence issued to a slot PID up to (and
/// including) this value was written before the release that stamped it.
///
/// `Watermark(0)` is the empty watermark (nothing was ever written), so the
/// entry is drained at once. Read back from [`CiSlotMux::pid_watermark`] and

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Watermark(u64);

impl Watermark {
    /// The empty watermark: no sequence precedes the release.
    pub const EMPTY: Self = Self(0);

    /// Whether every sequence up to this watermark is drained or lost.
    #[must_use]
    pub const fn is_drained(self) -> bool {
        self.0 == 0
    }

    /// The raw sequence value.
    #[must_use]
    pub const fn value(self) -> u64 {
        self.0
    }
}

impl std::fmt::Display for Watermark {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.0)
    }
}

/// The caller-chosen timeout for releasing a quarantined slot identity whose
/// packets never come back (#5106).
///
/// A module can swallow a packet with no signal (no read-back and no reported
/// loss); the timeout is the fallback that eventually releases the quarantine
/// entry at `released_at + timeout`, where `released_at` is the caller's
/// monotonic clock value at the removal. There is no default: the caller
/// passes one to [`CiSlotMux::new_with`] (or sets it with
/// [`CiSlotMux::set_quarantine_timeout`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct QuarantineTimeout {
    /// How long a quarantined identity may wait for its last packet.
    pub timeout: Duration,
}

impl QuarantineTimeout {
    /// A quarantine timeout of `timeout` (measured on the caller's monotonic
    /// clock supplied to [`CiSlotMux::release_expired`]).
    #[must_use]
    pub const fn new(timeout: Duration) -> Self {
        Self { timeout }
    }

    /// No timeout fallback: a quarantined slot identity is released only when
    /// its write-sequence watermark drains (read back or reported lost), never
    /// on time. A host that wants the timeout fallback must pass a finite
    /// duration; choosing "no fallback" is this explicit value, never a
    /// library default.
    #[must_use]
    pub const fn never() -> Self {
        Self {
            timeout: Duration::MAX,
        }
    }

    /// The duration.
    #[must_use]
    pub const fn duration(&self) -> Duration {
        self.timeout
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

/// One selected service; its slot programme number and bound slot PIDs are
/// already in [`SlotPidMap`] and [`ProgramNumberMap`].
#[derive(Debug, Clone)]
struct SelectedService {
    identity: ServiceKey,
    pmt_raw: Vec<u8>,
    es_pids: Vec<Pid>,
    ca_pids: Vec<Pid>,
    pcr_pid: Pid,
    /// The holders currently holding this selection (`HolderId` -> the PMT
    /// this holder added or last updated). Never empty.
    holders: BTreeMap<HolderId, Vec<u8>>,
    /// The PMT version the service was last built from (see
    /// [`pmt_pmt_version`]); a holder's prepare with a different key is an
    /// update, not an `AlreadyHeld`.
    pmt_version: (u8, bool, u8, u8),
}

/// The `(version_number, current_next_indicator, section_number,
/// last_section_number)` tuple that tells two PMTs of one programme apart
/// for [`AddOutcome::AlreadyHeld`] vs [`AddOutcome::Updated`].
fn pmt_pmt_version(pmt: &PmtSection<'_>) -> (u8, bool, u8, u8) {
    (
        pmt.version_number,
        pmt.current_next_indicator,
        pmt.section_number,
        pmt.last_section_number,
    )
}

/// The injective `(source, PID) -> slot PID` map.
///
/// A slot PID is a source's own PID while that PID is free in the slot;
/// otherwise, and whenever another source already holds that PID, it comes
/// from the user PID range. The map is strictly per `(source, PID)`: no two
/// `(source, PID)` pairs share a slot PID, so a colliding PID of another
/// source is always remapped.
///
/// While `SlotPidMap` tracks bound mappings only, the [`CiSlotMux`] keeps its
/// released (quarantined) slot PIDs in its own drain state until they drain
/// or time out; the same `(source, PID)` may re-take its own quarantined slot
/// PID at any time.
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
    /// one (the slot PID never moves under a sent `ca_pmt`), else the source
    /// PID itself when that PID is free in the slot, else a fresh slot PID
    /// from the user range that is not bound.
    ///
    /// This map holds bound mappings only and knows nothing of quarantine.
    /// A caller driving a [`SlotPidMap`] on its own therefore sees only its
    /// own bindings; [`CiSlotMux`] binds through `bind_free`, which also
    /// excludes its quarantine set so a released slot PID is never handed
    /// out while its packets are still in flight.
    ///
    /// # Errors
    /// [`SlotMuxError::PidSpaceExhausted`] when every user PID is bound.
    pub fn bind(&mut self, source: SourceId, pid: Pid) -> Result<Pid, SlotMuxError> {
        self.bind_free(source, pid, &|_| false)
    }

    /// As [`bind`](Self::bind) but never hands out a slot PID `busy` refuses
    /// (the mux's quarantine), nor the identity `pid` when `busy` refuses it.
    fn bind_free(
        &mut self,
        source: SourceId,
        pid: Pid,
        busy: &dyn Fn(Pid) -> bool,
    ) -> Result<Pid, SlotMuxError> {
        let key = (source, pid);
        if let Some(&slot) = self.forward.get(&key) {
            return Ok(slot);
        }
        let slot = if (USER_PID_FIRST..=USER_PID_LAST).contains(&pid.value())
            && !self.reverse.contains_key(&pid)
            && !busy(pid)
        {
            self.advance_past(pid.value());
            pid
        } else {
            self.allocate_pid_free(busy)?
        };
        self.forward.insert(key, slot);
        self.reverse.insert(slot, key);
        Ok(slot)
    }

    /// Bind `(source, pid)` to exactly `slot`: the re-take of its own
    /// quarantined slot PID ([`CiSlotMux`]'s quarantine drain calls this).
    fn bind_known(&mut self, source: SourceId, pid: Pid, slot: Pid) {
        let key = (source, pid);
        self.forward.insert(key, slot);
        self.reverse.insert(slot, key);
    }

    /// Release the mapping for `(source, pid)` if it is bound. Returns the
    /// slot PID that was released.
    ///
    /// [`CiSlotMux`] moves the released slot PID to its quarantine drain;
    /// this map just forgets it.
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

    /// Allocate the first free user PID from the rotating cursor; the cursor
    /// is what keeps successive allocations O(1). A bound slot PID is never
    /// handed out, nor one `busy` refuses.
    fn allocate_pid_free(&mut self, busy: &dyn Fn(Pid) -> bool) -> Result<Pid, SlotMuxError> {
        let span = usize::from(USER_PID_LAST - USER_PID_FIRST) + 1;
        for _ in 0..span {
            let candidate = self.next_pid;
            self.next_pid = if self.next_pid == USER_PID_LAST {
                USER_PID_FIRST
            } else {
                self.next_pid + 1
            };
            let candidate = Pid::from_const(candidate);
            if !self.reverse.contains_key(&candidate) && !busy(candidate) {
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
/// `1..=0xFFFE`.
///
/// Like [`SlotPidMap`], the map tracks bound numbers only; the [`CiSlotMux`]
/// keeps a released number in its own quarantine drain. The same
/// `(source, program_number)` may re-take its own quarantined number at any
/// time.
#[derive(Debug, Clone, Default)]
struct ProgramNumberMap {
    forward: BTreeMap<(SourceId, ProgramNumber), u16>,
    reverse: BTreeMap<u16, (SourceId, ProgramNumber)>,
    next_number: u16,
}

impl ProgramNumberMap {
    fn bind_known(&mut self, source: SourceId, program_number: ProgramNumber, slot: u16) {
        self.forward.insert((source, program_number), slot);
        self.reverse.insert(slot, (source, program_number));
    }

    fn release(&mut self, source: SourceId, program_number: ProgramNumber) -> Option<u16> {
        let key = (source, program_number);
        let slot = self.forward.remove(&key)?;
        self.reverse.remove(&slot);
        Some(slot)
    }

    /// The slot programme number bound for `(source, program_number)`.
    fn lookup(&self, source: SourceId, program_number: ProgramNumber) -> Option<u16> {
        self.forward.get(&(source, program_number)).copied()
    }

    /// The `(source, program_number)` a bound slot programme number names.
    fn key_for_slot(&self, slot: u16) -> Option<(SourceId, ProgramNumber)> {
        self.reverse.get(&slot).copied()
    }
}

/// Errors from the CI-slot multiplexer.
///
/// For which arms are retryable after a PMT or CAT change and which are
/// capacity or configuration errors, see the module docs ("Errors: retryable
/// or not").
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum SlotMuxError {
    /// Internal invariant break: the source already has a selection under
    /// this programme number but no service record holds it. Reported, never
    /// a caller error.
    #[error("source {source_id} already has programme {program_number} selected")]
    #[non_exhaustive]
    AlreadySelected {
        /// The source.
        source_id: SourceId,
        /// The programme number.
        program_number: ProgramNumber,
    },
    /// The service is not selected in the slot (or the holder does not hold
    /// it). Retryable: select the service first.
    #[error("service {service:?} is not selected")]
    #[non_exhaustive]
    UnknownService {
        /// The service looked up.
        service: ServiceKey,
    },
    /// No PMT or CAT was ever registered for the source. Retryable: register
    /// the source's CAT first.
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
    /// [`CiSlotMux::force_remove_source`] was called for a source that is not
    /// closing (still has a selected service and was not marked by
    /// [`CiSlotMux::remove_source`]). Retryable: call `remove_source` first,
    /// then the forced removal.
    #[error("source {source_id} is not closing")]
    #[non_exhaustive]
    NotAClosingSource {
        /// The source that was not closing.
        source_id: SourceId,
    },
    /// Every user PID (`0x0020..=0x1FFE`) is in use or quarantined in the
    /// slot. Capacity error: retry after a quarantine drain or timeout.
    #[error("slot PID space exhausted")]
    PidSpaceExhausted,
    /// Every programme number is in use or quarantined in the slot. Capacity
    /// error: retry after a quarantine drain or timeout.
    #[error("slot programme number space exhausted")]
    ProgramNumberSpaceExhausted,
    /// A slot PID's 32-bit write-sequence counter is exhausted (`2^32 - 1`
    /// packets written to that stream). Capacity error: the counter cannot
    /// wrap (a wrapped sequence would collide with an earlier one), so the
    /// stream refuses further writes; the slot PID must be released and
    /// re-bound (a fresh stream) before it carries packets again.
    #[error("write sequence space of slot PID {slot_pid} is exhausted")]
    #[non_exhaustive]
    SequenceExhausted {
        /// The slot PID whose stream is exhausted.
        slot_pid: Pid,
    },
    /// A packet handed to the mux is not a whole 188-byte packet.
    /// Configuration error.
    #[error("packet is {len} bytes, not a whole 188-byte TS packet")]
    #[non_exhaustive]
    NotAligned {
        /// The rejected length.
        len: usize,
    },
    /// A packet's sync byte is not `0x47` (ISO/IEC 13818-1 §2.4.3.3).
    /// Configuration error.
    #[error("packet sync byte is 0x{sync:02X}, not 0x47")]
    #[non_exhaustive]
    BadSync {
        /// The byte found where the sync byte belongs.
        sync: u8,
    },
    /// The PMT for a service carries no `CA_descriptor` at programme or ES
    /// level (ISO/IEC 13818-1 §2.6.16), nothing to descramble. Retryable on a
    /// later PMT.
    #[error("PMT for programme {program_number} has no CA_descriptor")]
    #[non_exhaustive]
    NoCaDescriptor {
        /// The programme whose PMT carried no CA info.
        program_number: ProgramNumber,
    },
    /// The PMT could not be serialized back to its raw section form.
    /// Configuration error.
    #[error("PMT serialization failed")]
    PmtSerialize,
    /// The CAT's descriptor loop carried a truncated `CA_descriptor`.
    /// Configuration error.
    #[error(transparent)]
    Cat(#[from] dvb_si::error::Error),
    /// The synthesised CAT section could not be serialized, or its
    /// descriptor union does not fit the section-number space.
    /// Capacity/config error.
    #[error("CAT serialization failed: {0}")]
    CatSerialize(#[source] dvb_si::error::Error),
    /// The `ca_pmt` has no valid wire encoding. Configuration error.
    #[error(transparent)]
    Serialize(#[from] dvb_ci::Error),
    /// Building or sending the `ca_pmt` failed. Retryable after a failed send.
    #[error(transparent)]
    Ca(#[from] CaError),
    /// Sending a `ca_pmt` to the control-plane device failed. Retryable.
    #[error(transparent)]
    Io(#[from] io::Error),
    /// A holder id is already held on a selection it is not adding. A
    /// holder id is single-use per selection: remove it before re-adding.
    /// Configuration error.
    #[error("holder {holder} is already held on {service:?}")]
    #[non_exhaustive]
    DuplicateHolder {
        /// The holder id already in use.
        holder: HolderId,
        /// The selection holding it.
        service: ServiceKey,
    },
    /// [`CiSlotMux::prepare_reprogram`] was given a new programme number that
    /// is `0` (the NIT's) or the same as the old one. Configuration error.
    #[error("programme number {program_number} cannot be assigned to a ca_pmt")]
    #[non_exhaustive]
    BadProgramNumber {
        /// The rejected programme number.
        program_number: ProgramNumber,
    },
    /// [`CiSlotMux::prepare_reprogram`] named the new programme equal to the
    /// old one. Configuration error.
    #[error("new programme number {program_number} is the same as the old one")]
    #[non_exhaustive]
    SameProgramNumber {
        /// The programme number.
        program_number: ProgramNumber,
    },
    /// The token was superseded (a later prepare or control call discarded
    /// it, or it belongs to a different mux). Retryable: redo the prepare.
    #[error("the prepared change was superseded")]
    StaleToken,
    /// The `ca_pmt` bytes given to a loss-range conversion are not a
    /// `ca_pmt` this mux can name. Configuration error.
    #[error("not a ca_pmt: {detail}")]
    #[non_exhaustive]
    InvalidCaPmt {
        /// Why it could not be read.
        detail: &'static str,
    },
    /// A packet was submitted for a source that is closing (removed by
    /// [`CiSlotMux::remove_source`]) or unknown. Configuration error for a
    /// wrong source; the closing case is the caller submitting after
    /// removal.
    #[error("source {source_id} is closing")]
    #[non_exhaustive]
    StrayPacket {
        /// The source the packet named.
        source_id: SourceId,
    },
    /// A sequence was reported lost that this mux never issued (or that was
    /// already reported lost). Configuration error.
    #[error("sequence {seq} was not issued")]
    #[non_exhaustive]
    StrayLoss {
        /// The sequence named.
        seq: PacketSeq,
    },
}

/// What a prepare does: the operation a [`PreparedCaPmt`] token commits.
#[derive(Debug, Clone)]
enum PreparedOp {
    Add {
        service: ServiceKey,
        holder: HolderId,
        pmt_raw: Vec<u8>,
        es_pids: Vec<Pid>,
        ca_pids: Vec<Pid>,
        pcr_pid: Pid,
        pmt_version: (u8, bool, u8, u8),
        /// For a brand-new key: the planned slot programme number and the
        /// planned slot PID for every PIDs the selection binds, installed on
        /// commit with `bind_known`. Empty for a holder joining an existing
        /// key.
        new_program: Option<u16>,
        new_pids: Vec<(Pid, Pid)>,
    },
    Remove {
        service: ServiceKey,
        holder: HolderId,
        /// The last holder leaving: release PIDs and programme number.
        last: bool,
        es_pids: Vec<Pid>,
        ca_pids: Vec<Pid>,
        pcr_pid: Pid,
    },
    Reprogram {
        old_service: ServiceKey,
        holder: HolderId,
        new_program_number: ProgramNumber,
        pmt_raw: Vec<u8>,
        es_pids: Vec<Pid>,
        ca_pids: Vec<Pid>,
        pcr_pid: Pid,
        pmt_version: (u8, bool, u8, u8),
        /// Old key had other holders: old selection stays.
        old_stays_held: bool,
        /// Plan for the new selection: slot programme number and PIDs.
        new_program: u16,
        new_pids: Vec<(Pid, Pid)>,
    },
}

impl PreparedOp {
    fn outcome(&self) -> PreparedOutcome {
        match self {
            PreparedOp::Add { .. } => PreparedOutcome::Added,
            PreparedOp::Remove { last, .. } => {
                if *last {
                    PreparedOutcome::Released
                } else {
                    PreparedOutcome::StillHeld
                }
            }
            PreparedOp::Reprogram { old_stays_held, .. } => {
                if *old_stays_held {
                    PreparedOutcome::OldStaysHeld
                } else {
                    PreparedOutcome::Reprogrammed
                }
            }
        }
    }
}
/// A prepared control change (#5106): the `ca_pmt` bytes to send and the
/// token that commits the planned mux mutation.
///
/// Produced by [`CiSlotMux::prepare_add`], [`CiSlotMux::prepare_update`],
/// [`CiSlotMux::prepare_remove`] or [`CiSlotMux::prepare_reprogram`]. Send
/// [`ca_pmt`](Self::ca_pmt) to the module, then pass the token to
/// [`CiSlotMux::commit`]; drop it to abort with no change. The token also
/// carries [`outcome`](Self::outcome), the answer describing the planned
/// outcome.
///
/// The token is deliberately not `Clone` (nor `Copy`): dropping it is the
/// abort, so there must be no second copy that could commit after the first
/// was dropped. A token is committed at most once; a superseded token is
/// refused with [`SlotMuxError::StaleToken`].
///
/// ```compile_fail
/// # use dvb_ci_runtime::slot_mux::PreparedCaPmt;
/// # fn f(token: PreparedCaPmt) {
/// let second = token.clone();
/// drop(token);
/// # let _ = second;
/// # }
/// ```
#[derive(Debug)]
#[must_use = "a prepared change mutates nothing until it is committed"]
pub struct PreparedCaPmt {
    /// The `ca_pmt` bytes to send to the module before committing.
    pub ca_pmt: Vec<u8>,
    /// The answer describing the planned outcome.
    pub outcome: PreparedOutcome,
    /// The mux generation when this token was prepared; a later prepare or
    /// control call bumps it.
    generation: u64,
    op: Box<PreparedOp>,
    /// The planned outcome for `commit` to return.
    commit: CommitOutcome,
}

impl PreparedCaPmt {
    /// The token id the caller may inspect for logging; it is not stable
    /// across mux instances.
    #[must_use]
    pub fn generation(&self) -> u64 {
        self.generation
    }
}

/// The outcome of a prepared add or update: what the change will produce
/// once committed.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum PreparedOutcome {
    /// A new holder was added; [`PreparedCaPmt::ca_pmt`] goes to the module.
    Added,
    /// This holder is new on an existing selection but the PMT is unchanged:
    /// the selection is already in the module, so `ca_pmt` is empty and
    /// nothing will be sent; committing only records the holder.
    AlreadyHeld,
    /// The PMT changed; `ca_pmt` is an `update` to send and commit applies it.
    Updated,
    /// A holder was removed but other holders remain: `ca_pmt` is empty and
    /// nothing will be sent; committing only drops the holder.
    StillHeld,
    /// The last holder was removed: `ca_pmt` is the `not_selected` to send.
    Released,
    /// A programme-number change where the old key has other holders: the
    /// old programme stays held, no `not_selected` is produced, and
    /// `ca_pmt` is the `add` for the new number. If the old key has no other
    /// holders this is [`PreparedOutcome::Reprogrammed`] instead: `ca_pmt`
    /// carries the old `not_selected` followed by the new `add` (concatenated
    /// `ca_pmt` APDUs, each with its own header).
    OldStaysHeld,
    /// A programme-number change where the old key is released: `ca_pmt`
    /// carries `not_selected` for the old number followed by `add` for the
    /// new one, applied atomically on commit.
    Reprogrammed,
}

/// The answer to [`CiSlotMux::prepare_add`] and [`CiSlotMux::prepare_update`].
#[derive(Debug)]
#[non_exhaustive]
pub enum AddOutcome {
    /// The first holder of this key: the `ca_pmt` (`add` or `only`) to send.
    Selected {
        /// The `ca_pmt` bytes.
        ca_pmt: Vec<u8>,
        /// The token to commit after sending.
        prepared: PreparedCaPmt,
    },
    /// This holder is new on an already-selected key whose PMT is unchanged;
    /// no `ca_pmt` is needed, only the holder is recorded on commit.
    AlreadyHeld {
        /// The token to commit (no `ca_pmt` to send).
        prepared: PreparedCaPmt,
    },
    /// The key is already selected and this holder's PMT changed: an `update`
    /// `ca_pmt` to send.
    Updated {
        /// The `ca_pmt` bytes (`update`).
        ca_pmt: Vec<u8>,
        /// The token to commit after sending.
        prepared: PreparedCaPmt,
    },
}

/// The answer to [`CiSlotMux::prepare_remove`].
#[derive(Debug)]
#[non_exhaustive]
pub enum RemoveOutcome {
    /// Other holders remain on the key: no `ca_pmt`; committing only drops
    /// this holder.
    StillHeld {
        /// The token to commit (no `ca_pmt` to send).
        prepared: PreparedCaPmt,
    },
    /// The last holder: the `not_selected` `ca_pmt` to send; commit releases
    /// the slot PIDs and programme number to quarantine.
    Released {
        /// The `ca_pmt` bytes (`update` + `not_selected`).
        ca_pmt: Vec<u8>,
        /// The token to commit after sending.
        prepared: PreparedCaPmt,
    },
}

/// The answer to [`CiSlotMux::prepare_reprogram`].
#[derive(Debug)]
#[non_exhaustive]
pub enum ChangeOutcome {
    /// The old key had no other holders: `ca_pmt` carries the `not_selected`
    /// for the old programme followed by the `add` for the new one; commit
    /// applies both atomically.
    Reprogrammed {
        /// The two `ca_pmt`s to send, old `not_selected` first.
        ca_pmts: Vec<Vec<u8>>,
        /// The token to commit after sending.
        prepared: PreparedCaPmt,
    },
    /// The old key is still held by other holders: the old selection stays,
    /// no `not_selected` is produced; `ca_pmt` is the `add` for the new
    /// programme only.
    OldStaysHeld {
        /// The `ca_pmt` to send (`add` for the new programme).
        ca_pmt: Vec<u8>,
        /// The token to commit after sending.
        prepared: PreparedCaPmt,
    },
}

/// The outcome of a committed change: the token is consumed and returns it
/// (for symmetry with [`PreparedOutcome`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum CommitOutcome {
    /// The addition or update was applied.
    Added,
    /// The selection was already held; the holder was recorded.
    AlreadyHeld,
    /// The update was applied.
    Updated,
    /// The holder was dropped; other holders remain.
    StillHeld,
    /// The last holder was dropped; the slot identity is quarantined.
    Released,
    /// The programme-number change was applied (old released and new added,
    /// or old held and new added).
    Reprogrammed,
}

/// Bits of a [`PacketSeq`] carrying the per-slot-PID stream counter.
const SEQ_COUNTER_BITS: u32 = 32;
/// Mask of the stream counter in a [`PacketSeq`]'s low half.
const SEQ_COUNTER_MASK: u64 = (1u64 << SEQ_COUNTER_BITS) - 1;
/// The largest stream counter a [`PacketSeq`] can carry (the low 32 bits).
const SEQ_COUNTER_MAX: u32 = SEQ_COUNTER_MASK as u32;

/// Pack `(slot_pid, counter)` into the sequence value: the slot PID in the
/// high bits, the per-slot-PID write counter in the low bits, so a sequence
/// names its stream without a reverse map (keeping the write path
/// allocation-free).
fn pack_seq(slot_pid: Pid, counter: u32) -> u64 {
    (u64::from(slot_pid.value()) << SEQ_COUNTER_BITS) | u64::from(counter)
}

/// The `(slot_pid, counter)` a sequence value encodes.
fn unpack_seq(value: u64) -> (Pid, u32) {
    (
        Pid::from_const((value >> SEQ_COUNTER_BITS) as u16),
        (value & SEQ_COUNTER_MASK) as u32,
    )
}

/// Per-slot-PID write sequence state (#5106).
///
/// Sequences are packed `(slot_pid, counter)`: within one slot PID's stream
/// the counter strictly increases in write order (seq `0` never names a
/// packet) and is 32 bits wide. `delivered` is the highest counter read back
/// in that slot PID's stream (an inferred lower bound, since read-back is in
/// write order per slot PID); `lost` is the set of counters the host reported
/// refused before reaching the module.
#[derive(Debug, Default)]
struct SeqStreams {
    /// Per slot PID: `(issued_counter, delivered_counter)`.
    streams: BTreeMap<Pid, (u32, u32)>,
    lost: BTreeSet<(Pid, u32)>,
}

impl SeqStreams {
    /// Issue the next sequence for `slot_pid` (counter always >= 1).
    ///
    /// Returns `None` when the stream's 32-bit counter is exhausted: the
    /// counter would wrap onto an earlier sequence and make a loss or a
    /// watermark collide with a later packet, so the write is refused
    /// instead.
    fn next(&mut self, slot_pid: Pid) -> Option<PacketSeq> {
        let entry = self.streams.entry(slot_pid).or_insert((0, 0));
        if entry.0 == SEQ_COUNTER_MAX {
            return None;
        }
        entry.0 += 1;
        Some(PacketSeq(pack_seq(slot_pid, entry.0)))
    }

    /// The slot PID whose stream issued sequence `value`.
    fn slot_of(&self, value: u64) -> Pid {
        unpack_seq(value).0
    }

    /// Record a read-back on `slot_pid`: everything up to the slot PID's
    /// current issue has now been delivered in order.
    fn delivered(&mut self, slot_pid: Pid) {
        if let Some((issued, delivered)) = self.streams.get_mut(&slot_pid)
            && *delivered < *issued
        {
            *delivered = *issued;
        }
    }

    /// Whether `seq` is a sequence this mux issued for `slot_pid` (it is) and
    /// has not already been reported lost.
    fn known(&self, slot_pid: Pid, seq: PacketSeq) -> bool {
        let counter = unpack_seq(seq.0).1;
        let issued = self.streams.get(&slot_pid).map_or(0, |(i, _)| *i);
        counter >= SEQ_FIRST_U32 && counter <= issued && !self.lost.contains(&(slot_pid, counter))
    }

    /// Report one sequence lost.
    fn lose(&mut self, slot_pid: Pid, seq: PacketSeq) {
        self.lost.insert((slot_pid, unpack_seq(seq.0).1));
    }

    /// The last issued counter for `slot_pid` (0 when the stream has issued
    /// nothing).
    fn issued_for(&self, slot_pid: Pid) -> u32 {
        self.streams.get(&slot_pid).map_or(0, |(issued, _)| *issued)
    }

    /// Whether the counter is already recorded lost.
    fn is_lost(&self, slot_pid: Pid, counter: u32) -> bool {
        self.lost.contains(&(slot_pid, counter))
    }

    /// Whether every sequence for `slot_pid` up to `watermark` (a counter
    /// value) was delivered or lost.
    fn is_drained(&self, slot_pid: Pid, watermark: Watermark) -> bool {
        let w = watermark.0;
        if w == 0 {
            return true;
        }
        let Some(&(_, delivered)) = self.streams.get(&slot_pid) else {
            return true;
        };
        if u64::from(delivered) >= w {
            return true;
        }
        (u64::from(delivered) + 1..=w)
            .all(|s| u32::try_from(s).is_ok_and(|c| self.lost.contains(&(slot_pid, c))))
    }
}

/// One quarantined slot PID: the `(source, pid)` it came from, the slot PID,
/// the watermark stamped at its release, and the caller-clock deadline after
/// which the timeout releases it regardless.
#[derive(Debug, Clone, Copy)]
struct QuarantineEntry {
    origin: (SourceId, Pid),
    watermark: Watermark,
    deadline: Duration,
}

/// One quarantined slot programme number: the `(source, program_number)` it
/// came from, the slot number, and the caller-clock deadline after which the
/// timeout releases it. A programme number carries no data-path sequence
/// stream, so it is released on the timeout only (its `ca_pmt` send is
/// synchronous on the control plane).
#[derive(Debug, Clone, Copy)]
struct ProgramQuarantineEntry {
    origin: (SourceId, ProgramNumber),
    deadline: Duration,
}

/// The state guarded by the mux's one internal lock: write sequences per slot
/// PID, the quarantine drain, and the CAT continuity counter (#5106).
///
/// Every `&self` data path takes this lock for a map lookup and a few integer
/// comparisons, never across a callback.
/// The keys whose quarantine drained in a sweep: slot PIDs and slot
/// programme numbers.
type DrainedKeys = (Vec<(SourceId, Pid)>, Vec<(SourceId, ProgramNumber)>);

#[derive(Debug, Default)]
struct SharedDrain {
    seqs: SeqStreams,
    /// Quarantined slot PIDs, keyed by slot PID.
    pid_quarantine: BTreeMap<Pid, QuarantineEntry>,
    /// Quarantined slot programme numbers, keyed by slot number.
    program_quarantine: BTreeMap<u16, ProgramQuarantineEntry>,
    /// Reverse index of `pid_quarantine` by `(source, pid)`, for the same key
    /// re-taking its quarantined slot PID.
    pid_backref: BTreeMap<(SourceId, Pid), Pid>,
    /// Reverse index of `program_quarantine` by `(source, program_number)`.
    program_backref: BTreeMap<(SourceId, ProgramNumber), u16>,
    /// The slot's `0x0001` continuity counter.
    cat_cc: u8,
}

impl SharedDrain {
    fn is_empty(&self) -> bool {
        self.pid_quarantine.is_empty() && self.program_quarantine.is_empty()
    }

    /// Whether a slot PID is quarantined (in use by a released mapping).
    fn is_pid_quarantined(&self, slot_pid: Pid) -> bool {
        self.pid_quarantine.contains_key(&slot_pid)
    }

    /// Release every quarantine entry whose watermark drained or whose timeout
    /// deadline has passed at `now`, returning the `(source, pid)` keys and
    /// `(source, program_number)` keys whose slots are now free. The caller
    /// (`&mut` control path) applies them to its allocator cursors.
    fn take_drained(&mut self, now: Duration) -> DrainedKeys {
        let mut pids = Vec::new();
        let ready_pids: Vec<Pid> = self
            .pid_quarantine
            .iter()
            .filter(|(slot, e)| e.deadline <= now || self.seqs.is_drained(**slot, e.watermark))
            .map(|(slot, _)| *slot)
            .collect();
        for slot in ready_pids {
            if let Some(e) = self.pid_quarantine.remove(&slot) {
                self.pid_backref.remove(&e.origin);
                pids.push(e.origin);
            }
        }
        let mut programs = Vec::new();
        let ready_progs: Vec<u16> = self
            .program_quarantine
            .iter()
            .filter(|(_, e)| e.deadline <= now)
            .map(|(slot, _)| *slot)
            .collect();
        for slot in ready_progs {
            if let Some(e) = self.program_quarantine.remove(&slot) {
                self.program_backref.remove(&e.origin);
                programs.push(e.origin);
            }
        }
        (pids, programs)
    }

    /// Quarantine a released slot PID.
    fn quarantine_pid(
        &mut self,
        key: (SourceId, Pid),
        slot_pid: Pid,
        watermark: Watermark,
        deadline: Duration,
    ) {
        self.pid_backref.insert(key, slot_pid);
        self.pid_quarantine.insert(
            slot_pid,
            QuarantineEntry {
                origin: key,
                watermark,
                deadline,
            },
        );
    }

    /// Quarantine a released slot programme number.
    fn quarantine_program(
        &mut self,
        key: (SourceId, ProgramNumber),
        slot: u16,
        deadline: Duration,
    ) {
        self.program_backref.insert(key, slot);
        self.program_quarantine.insert(
            slot,
            ProgramQuarantineEntry {
                origin: key,
                deadline,
            },
        );
    }

    /// Take the quarantined slot PID `(source, pid)` would re-take, if any.
    fn reclaim_pid(&mut self, source: SourceId, pid: Pid) -> Option<Pid> {
        let slot = self.pid_backref.remove(&(source, pid))?;
        self.pid_quarantine.remove(&slot)?;
        Some(slot)
    }

    /// Take the quarantined slot programme number `(source, program_number)`
    /// would re-take, if any.
    fn reclaim_program(&mut self, source: SourceId, program_number: ProgramNumber) -> Option<u16> {
        let slot = self.program_backref.remove(&(source, program_number))?;
        self.program_quarantine.remove(&slot)?;
        Some(slot)
    }

    /// The quarantine watermark of a slot PID, if it is quarantined.
    fn pid_watermark(&self, slot_pid: Pid) -> Option<Watermark> {
        self.pid_quarantine.get(&slot_pid).map(|e| e.watermark)
    }

    /// The last issued sequence for `slot_pid` (the value a removal stamps as
    /// its watermark).
    fn current_watermark(&self, slot_pid: Pid) -> Watermark {
        Watermark(
            self.seqs
                .streams
                .get(&slot_pid)
                .map_or(0, |(issued, _)| u64::from(*issued)),
        )
    }
}

/// Per-source state: whether it is closing, and the atomically-readable
/// "wanted PID" bitmap for the packet hot path.
#[derive(Debug)]
struct SourceState {
    closing: bool,
    wanted: Arc<SourceWanted>,
}

/// The per-source "wanted PID" bitmap behind [`CiSlotMux::source_wants`]: one
/// bit per 13-bit PID value, atomically read on the packet hot path.
#[derive(Debug)]
struct SourceWanted {
    bits: [std::sync::atomic::AtomicU64; WANTED_WORDS],
}

/// 13-bit PID space (ISO/IEC 13818-1 §2.4.3.3) over 64-bit words.
const WANTED_WORDS: usize = (1usize << 13) / 64;
/// Bits per word.
const WANTED_BITS: usize = 64;

impl Default for SourceWanted {
    fn default() -> Self {
        Self {
            bits: std::array::from_fn(|_| std::sync::atomic::AtomicU64::new(0)),
        }
    }
}

impl SourceWanted {
    /// Replace the whole set with `pids`.
    fn reset(&self, pids: &BTreeSet<Pid>) {
        for word in &self.bits {
            word.store(0, std::sync::atomic::Ordering::Release);
        }
        for &pid in pids {
            self.set(pid, true);
        }
    }

    fn set(&self, pid: Pid, on: bool) {
        let v = usize::from(pid.value());
        let word = v / WANTED_BITS;
        let bit = 1u64 << (v % WANTED_BITS);
        let slot = &self.bits[word];
        let old = slot.load(std::sync::atomic::Ordering::Relaxed);
        let new = if on { old | bit } else { old & !bit };
        slot.store(new, std::sync::atomic::Ordering::Release);
    }

    fn wants(&self, pid: Pid) -> bool {
        let v = usize::from(pid.value());
        let word = v / WANTED_BITS;
        let bit = 1u64 << (v % WANTED_BITS);
        self.bits[word].load(std::sync::atomic::Ordering::Acquire) & bit != 0
    }
}

/// The CI-slot multiplexer: services from several sources through one slot.
///
/// Sans-IO: the caller feeds packets into a buffer it owns
/// ([`write_packet_into`](Self::write_packet_into), a source CAT packet
/// through [`write_source_cat`](Self::write_source_cat); the allocating
/// [`write_packet`](Self::write_packet) wraps both), sends the `ca_pmt`s of
/// the `prepare_*` calls to the CAM control plane and commits the returned
/// [`PreparedCaPmt`] token, reports losses (`packet_lost`/`packets_lost`) and
/// feeds the read-back packets to a callback
/// ([`read_back_with`](Self::read_back_with); [`read_back`](Self::read_back)
/// collects them). The data paths and [`release_expired`](Self::release_expired)
/// take `&self` (the CAT continuity counter, the write sequences and the
/// drain state are behind one short-held lock); the control calls take
/// `&mut self`. Neither data path allocates per packet except the one shared
/// `Arc<[u8]>` each read-back delivers. See the module docs.
pub struct CiSlotMux {
    pid_map: SlotPidMap,
    program_map: ProgramNumberMap,
    /// Every source registered by `set_cat` or a select, with its state.
    sources: BTreeMap<SourceId, SourceState>,
    services: BTreeMap<ServiceKey, SelectedService>,
    source_emms: BTreeMap<SourceId, Vec<CatCaEntry>>,
    required_cache: BTreeMap<SourceId, BTreeSet<Pid>>,
    slot_cat_loop: Vec<u8>,
    slot_cat_version: Option<u8>,
    slot_cat_sections: Vec<Vec<u8>>,
    module_caids: BTreeSet<u16>,
    /// The one outstanding prepared transition's generation (#5106): `None`
    /// after a commit or abort.
    prepared: Option<u64>,
    /// Bumped by every prepare and every control call; a superseded token's
    /// generation no longer matches and `commit` refuses it.
    generation: u64,
    /// The caller's quarantine timeout (#5106).
    quarantine_timeout: QuarantineTimeout,
    /// The caller's last observed monotonic clock value; a removal stamps its
    /// quarantine deadlines from this.
    now: Duration,
    /// Data-path state shared with the `&self` paths (#5106).
    shared: Arc<Mutex<SharedDrain>>,
}

/// Lock a [`SharedDrain`], ignoring poisoning (the critical sections are
/// plain map operations that cannot leave it inconsistent).
fn lock_shared(mutex: &Mutex<SharedDrain>) -> MutexGuard<'_, SharedDrain> {
    mutex.lock().unwrap_or_else(|e| e.into_inner())
}

impl CiSlotMux {
    /// An empty multiplexer with the caller's quarantine timeout (#5106).
    ///
    /// This is the only constructor: the quarantine timeout is the caller's
    /// policy, with no library default. `timeout` is the fallback that
    /// releases a quarantined slot PID whose packets never come back (a
    /// module that swallows a packet); pass [`QuarantineTimeout::never`] to
    /// say explicitly that there is no timeout fallback. It is measured on
    /// the caller's monotonic clock value, supplied to
    /// [`observe_clock`](Self::observe_clock) and
    /// [`release_expired`](Self::release_expired).
    #[must_use]
    pub fn new_with(timeout: QuarantineTimeout) -> Self {
        Self {
            pid_map: SlotPidMap::new(),
            program_map: ProgramNumberMap::default(),
            sources: BTreeMap::new(),
            services: BTreeMap::new(),
            source_emms: BTreeMap::new(),
            required_cache: BTreeMap::new(),
            slot_cat_loop: Vec::new(),
            slot_cat_version: None,
            slot_cat_sections: Vec::new(),
            module_caids: BTreeSet::new(),
            prepared: None,
            generation: 0,
            quarantine_timeout: timeout,
            now: Duration::ZERO,
            shared: Arc::new(Mutex::new(SharedDrain::default())),
        }
    }

    /// Set the quarantine timeout (#5106). Applies to removals committed or
    /// applied after this call. There is no default.
    pub fn set_quarantine_timeout(&mut self, timeout: QuarantineTimeout) {
        self.quarantine_timeout = timeout;
    }

    /// The quarantine timeout currently in effect.
    #[must_use]
    pub fn quarantine_timeout(&self) -> QuarantineTimeout {
        self.quarantine_timeout
    }

    /// The caller's monotonic clock value the mux stamps quarantine deadlines
    /// from.
    pub fn observe_clock(&mut self, now: Duration) {
        self.now = now;
        self.apply_drained_locked(now);
    }

    /// Release every quarantined slot PID whose write-sequence watermark has
    /// drained (read back or reported lost) or whose timeout elapsed at
    /// `now` (#5106), and return the number of slot PIDs released.
    ///
    /// Takes `&self`: a host polls this on a timer with its own monotonic
    /// clock. The same drain runs inside every control call and every write,
    /// so a host that never polls still releases drained entries on its next
    /// packet; only the timeout fallback needs a call with the caller's clock.
    pub fn release_expired(&self, now: Duration) -> usize {
        let mut shared = lock_shared(&self.shared);
        let (pids, _programs) = shared.take_drained(now);
        pids.len()
    }

    /// Apply any drained quarantine entries to the bindable maps. The `&mut`
    /// control path; takes `now` (the caller's clock).
    fn apply_drained_locked(&mut self, now: Duration) {
        let (pids, programs) = {
            let mut shared = lock_shared(&self.shared);
            shared.take_drained(now)
        };
        // For a slot PID whose quarantine drained, any `(source, pid)` waiting
        // to re-take it still has its entry removed in `reclaim_pid` when it
        // allocates; here the slot is simply free for new allocations.
        let _ = (pids, programs);
    }

    /// Advance the generation, superseding any prepared token.
    fn supersede(&mut self) {
        self.generation = self.generation.wrapping_add(1);
        self.prepared = None;
    }

    /// Record the prepared token's generation as the one outstanding token and
    /// mint the token for the caller.
    fn mint(&mut self, op: PreparedOp, ca_pmt: Vec<u8>, commit: CommitOutcome) -> PreparedCaPmt {
        let generation = self.generation;
        self.prepared = Some(generation);
        let outcome = op.outcome();
        PreparedCaPmt {
            ca_pmt,
            outcome,
            generation,
            op: Box::new(op),
            commit,
        }
    }
}

impl CiSlotMux {
    /// Bind the slot PID for `(source, pid)`, re-taking its own quarantined
    /// slot PID if it has one, or allocating a fresh non-quarantined one.
    fn bind_pid(&mut self, source: SourceId, pid: Pid) -> Result<Pid, SlotMuxError> {
        let reclaim = {
            let mut shared = lock_shared(&self.shared);
            shared.reclaim_pid(source, pid)
        };
        if let Some(slot) = reclaim {
            self.pid_map.bind_known(source, pid, slot);
            return Ok(slot);
        }
        let shared = Arc::clone(&self.shared);
        {
            // Hold the lock over allocation so a `&self` sweep cannot race
            // a slot PID into quarantine between choosing and binding it.
            let guard = lock_shared(&shared);
            self.pid_map
                .bind_free(source, pid, &|p| guard.is_pid_quarantined(p))
        }
    }

    /// Quarantine a released slot PID with the watermark stamped now.
    fn quarantine_pid(&self, key: (SourceId, Pid), slot_pid: Pid) {
        let mut shared = lock_shared(&self.shared);
        let watermark = shared.current_watermark(slot_pid);
        let deadline = self.now.saturating_add(self.quarantine_timeout.duration());
        shared.quarantine_pid(key, slot_pid, watermark, deadline);
    }

    /// Quarantine a released slot programme number with the watermark stamped
    /// now (and the caller's deadline).
    fn quarantine_program(&self, key: (SourceId, ProgramNumber), slot: u16) {
        let mut shared = lock_shared(&self.shared);
        let deadline = self.now.saturating_add(self.quarantine_timeout.duration());
        shared.quarantine_program(key, slot, deadline);
    }

    /// Whether `source` is registered (active or closing).
    fn is_known_source(&self, source: SourceId) -> bool {
        self.sources.contains_key(&source)
    }

    /// Whether `source` is active (known and not closing): writes accepted.
    fn is_active_source(&self, source: SourceId) -> bool {
        self.sources.get(&source).is_some_and(|s| !s.closing)
    }

    /// Whether `source` is closing (marked by `remove_source`).
    fn is_closing_source(&self, source: SourceId) -> bool {
        self.sources.get(&source).is_some_and(|s| s.closing)
    }

    /// Whether `source` has any selection.
    fn source_has_selection(&self, source: SourceId) -> bool {
        self.services.values().any(|s| s.identity.source == source)
    }

    /// Drop a closing source once it has no selection, with its CAT, EMM
    /// PIDs, required set and CAT contribution.
    fn drop_closing_source_if_empty(&mut self, source: SourceId) -> Result<(), SlotMuxError> {
        if !self.is_closing_source(source) || self.source_has_selection(source) {
            return Ok(());
        }
        self.drop_source(source)
    }

    /// Drop a source unconditionally: its CAT, EMM PIDs and PIDs it held, its
    /// committed slot CAT entry and its wanted bitmap.
    fn drop_source(&mut self, source: SourceId) -> Result<(), SlotMuxError> {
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
        self.rebuild_wanted(source);
        self.rebuild_slot_cat()?;
        Ok(())
    }
}

impl CiSlotMux {
    /// Set the `CA_system_id`s the module supports, e.g. the ones its
    /// `ca_info` advertised (`Driver::cam_caids`). Every `ca_pmt` the mux
    /// builds from now on (selection, update, deselect) keeps only the
    /// programme-level and ES-level `CA_descriptor`s (ISO/IEC 13818-1 §2.6.16)
    /// whose `CA_system_id` is in the set, because a CICAM rejects a `ca_pmt`
    /// carrying a `CA_system_id` it does not support (#1067). An empty set
    /// (`&[]`) means unfiltered, every descriptor is carried.
    ///
    /// The synthesised slot CAT ([`slot_cat_packets`](Self::slot_cat_packets))
    /// is not filtered: it is the sources' union by definition. An
    /// already-sent `ca_pmt` is not re-sent by this call:
    /// [`reselect_ca_pmts`](Self::reselect_ca_pmts) rebuilds the current
    /// selection under a changed set.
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
    /// the slot's synthesised CAT on PID 0x0001. The CAT PID itself is never
    /// mapped: source CAT packets are replaced by that synthesised CAT
    /// ([`Self::slot_cat_packets`]).
    ///
    /// A source's CAT survives its last service leaving (#5106): the EMM
    /// PIDs stay bound and the synthesised CAT keeps its entries until the
    /// source is dropped, so the next service on that source regains its EMM
    /// PIDs without waiting for a CAT version change. A source marked closing
    /// by [`remove_source`](Self::remove_source) is not re-registered by
    /// `set_cat` (the closing drop stands); a CAT that shrinks releases the
    /// dropped EMM PIDs through quarantine.
    ///
    /// # Errors
    /// [`SlotMuxError::PidSpaceExhausted`] on a full PID space;
    /// [`SlotMuxError::Cat`] when the descriptor loop carries a truncated
    /// `CA_descriptor`; [`SlotMuxError::CatSerialize`] when the union does
    /// not fit the section-number space.
    pub fn set_cat(&mut self, source: SourceId, cat: &CatSection<'_>) -> Result<(), SlotMuxError> {
        self.supersede();
        self.apply_drained_locked(self.now);
        if self.is_closing_source(source) {
            return Ok(());
        }
        let entries = cat.ca_descriptors()?;
        let emms: BTreeSet<Pid> = entries.iter().map(|e| e.ca_pid).collect();
        let old_emms: BTreeSet<Pid> = self
            .source_emms
            .get(&source)
            .map(|old| old.iter().map(|e| e.ca_pid).collect())
            .unwrap_or_default();
        let mut bound = Vec::new();
        for pid in emms.difference(&old_emms).copied() {
            match self.bind_pid(source, pid) {
                Ok(_) => bound.push(pid),
                Err(err) => {
                    for pid in bound {
                        self.release_if_unused(source, pid);
                    }
                    return Err(err);
                }
            }
        }
        self.sources.entry(source).or_insert_with(|| SourceState {
            closing: false,
            wanted: Arc::new(SourceWanted::default()),
        });
        self.source_emms.insert(source, entries);
        for pid in old_emms.difference(&emms).copied() {
            self.release_if_unused(source, pid);
        }
        self.rebuild_required();
        self.rebuild_slot_cat()?;
        Ok(())
    }

    /// Mark a source as closing (#5106): it stops taking writes and stops
    /// answering its CAT PID, and the mux drops it (its CAT, EMM PIDs and
    /// committed slot CAT entries) when its last selection leaves. While it
    /// still has a selection it stays registered, so the host can still
    /// deselect its services by the same source id.
    ///
    /// # Errors
    /// [`SlotMuxError::UnknownSource`] if `source` is not registered.
    pub fn remove_source(&mut self, source: SourceId) -> Result<(), SlotMuxError> {
        self.supersede();
        self.apply_drained_locked(self.now);
        let Some(state) = self.sources.get_mut(&source) else {
            return Err(SlotMuxError::UnknownSource { source_id: source });
        };
        state.closing = true;
        self.drop_closing_source_if_empty(source)
    }

    /// A forced removal for a module pull (#5106): every selection of
    /// `source` is released at once with no CA_PMTs applied, the source and
    /// its CAT are dropped, and the selections' `not_selected` `ca_pmt`s are
    /// returned for the host to send if it will (a module pull sends none).
    /// The source must already be closing by
    /// [`remove_source`](Self::remove_source); otherwise
    /// [`SlotMuxError::NotAClosingSource`].
    ///
    /// Every selection's slot PIDs and programme number go to quarantine as
    /// an ordinary last-holder removal would, so a later re-add does not
    /// collide with the pulled selection's in-flight slot packets.
    ///
    /// # Errors
    /// [`SlotMuxError::UnknownSource`] if `source` is not registered;
    /// [`SlotMuxError::NotAClosingSource`] if it is not closing.
    pub fn force_remove_source(&mut self, source: SourceId) -> Result<Vec<Vec<u8>>, SlotMuxError> {
        self.supersede();
        self.apply_drained_locked(self.now);
        if !self.is_known_source(source) {
            return Err(SlotMuxError::UnknownSource { source_id: source });
        }
        if !self.is_closing_source(source) {
            return Err(SlotMuxError::NotAClosingSource { source_id: source });
        }
        let keys: Vec<ServiceKey> = self
            .services
            .keys()
            .filter(|k| k.source == source)
            .copied()
            .collect();
        // Build every `not_selected` `ca_pmt` first: building can fail
        // (a stored PMT no longer parses), and nothing may be mutated until
        // it has succeeded.
        let mut out = Vec::with_capacity(keys.len());
        for key in &keys {
            let Some(service) = self.services.get(key) else {
                continue;
            };
            out.push(self.not_selected_ca_pmt(service, *key)?);
        }
        for key in keys {
            if let Some(service) = self.services.remove(&key) {
                self.release_selection(key, &service);
            }
        }
        self.rebuild_required();
        self.drop_source(source)?;
        Ok(out)
    }

    /// Build the `not_selected` `ca_pmt` for a service record.
    fn not_selected_ca_pmt(
        &self,
        service: &SelectedService,
        key: ServiceKey,
    ) -> Result<Vec<u8>, SlotMuxError> {
        let pmt = PmtSection::parse(&service.pmt_raw).map_err(CaError::PmtParse)?;
        let slot_number = self
            .program_map
            .lookup(key.source, key.program_number)
            .map_or(ProgramNumber::new(pmt.program_number), ProgramNumber::new);
        let mapped = MappedPmt::new(&pmt, key.source, slot_number.value(), &self.pid_map);
        let bytes = self
            .build_slot_ca_pmt(
                &mapped.view(),
                CaPmtListManagement::Update,
                CaPmtCmdId::NotSelected,
            )
            .to_bytes()?;
        Ok(bytes)
    }

    /// Release a selection's slot PIDs and programme number to quarantine.
    fn release_selection(&mut self, key: ServiceKey, service: &SelectedService) {
        self.release_service_pids(
            key.source,
            &service.es_pids,
            &service.ca_pids,
            service.pcr_pid,
        );
        if let Some(slot) = self.program_map.release(key.source, key.program_number) {
            self.quarantine_program((key.source, key.program_number), slot);
        }
    }
}

impl SlotPidMap {
    /// Plan (without binding) the slot PID `(source, pid)` would get, taking
    /// `busy` into account and treating every already-planned `(key, slot)` in
    /// `taken` as bound. Returns the slot PID.
    fn plan_pid(
        &self,
        source: SourceId,
        pid: Pid,
        busy: &dyn Fn(Pid) -> bool,
        taken: &[(Pid, (SourceId, Pid))],
    ) -> Result<Pid, SlotMuxError> {
        if let Some(&slot) = self.forward.get(&(source, pid)) {
            return Ok(slot);
        }
        let is_taken = |p: Pid| self.reverse.contains_key(&p) || taken.iter().any(|(s, _)| *s == p);
        if (USER_PID_FIRST..=USER_PID_LAST).contains(&pid.value()) && !is_taken(pid) && !busy(pid) {
            return Ok(pid);
        }
        let span = usize::from(USER_PID_LAST - USER_PID_FIRST) + 1;
        let mut cursor = self.next_pid;
        for _ in 0..span {
            let c = cursor;
            cursor = if cursor == USER_PID_LAST {
                USER_PID_FIRST
            } else {
                cursor + 1
            };
            let c = Pid::from_const(c);
            if !is_taken(c) && !busy(c) {
                return Ok(c);
            }
        }
        Err(SlotMuxError::PidSpaceExhausted)
    }
}

impl ProgramNumberMap {
    fn plan_program(
        &self,
        source: SourceId,
        program_number: ProgramNumber,
        busy: &dyn Fn(u16) -> bool,
        taken: &[(u16, (SourceId, ProgramNumber))],
    ) -> Result<u16, SlotMuxError> {
        if let Some(&slot) = self.forward.get(&(source, program_number)) {
            return Ok(slot);
        }
        let is_taken = |n: u16| self.reverse.contains_key(&n) || taken.iter().any(|(s, _)| *s == n);
        let value = program_number.value();
        if (PROGRAM_NUMBER_FIRST..=PROGRAM_NUMBER_LAST).contains(&value)
            && !is_taken(value)
            && !busy(value)
        {
            return Ok(value);
        }
        let span = usize::from(PROGRAM_NUMBER_LAST - PROGRAM_NUMBER_FIRST) + 1;
        let mut cursor = if self.next_number < PROGRAM_NUMBER_FIRST {
            PROGRAM_NUMBER_FIRST
        } else {
            self.next_number
        };
        for _ in 0..span {
            let c = cursor;
            cursor = if cursor == PROGRAM_NUMBER_LAST {
                PROGRAM_NUMBER_FIRST
            } else {
                cursor + 1
            };
            if !is_taken(c) && !busy(c) {
                return Ok(c);
            }
        }
        Err(SlotMuxError::ProgramNumberSpaceExhausted)
    }
}

/// Snapshot of the quarantine busy sets, taken under the shared lock so the
/// planning closure does not hold it.
struct QuarantineSnap {
    pids: BTreeSet<Pid>,
    programs: BTreeSet<u16>,
    /// `(source, pid) -> slot_pid` for quarantined slot PIDs still held by
    /// their own key.
    pid_reclaim: BTreeMap<(SourceId, Pid), Pid>,
    /// `(source, program_number) -> slot` for quarantined programme numbers.
    program_reclaim: BTreeMap<(SourceId, ProgramNumber), u16>,
}

impl CiSlotMux {
    fn quarantine_snap(&self) -> QuarantineSnap {
        let shared = lock_shared(&self.shared);
        QuarantineSnap {
            pids: shared.pid_quarantine.keys().copied().collect(),
            programs: shared.program_quarantine.keys().copied().collect(),
            pid_reclaim: shared.pid_backref.clone(),
            program_reclaim: shared.program_backref.clone(),
        }
    }

    /// Extract the owned PMT facts (raw bytes and PIDs) from a PMT section.
    fn pmt_facts(&self, pmt: &PmtSection<'_>) -> Result<PmtFacts, SlotMuxError> {
        pmt_facts(pmt)
    }

    /// Plan the slot programme number and slot PIDs for a brand-new selection
    /// of `key`/`pmt` without mutating the maps.
    fn plan_new_selection(
        &self,
        source: SourceId,
        pmt: &PmtSection<'_>,
    ) -> Result<(u16, Vec<(Pid, Pid)>), SlotMuxError> {
        let snap = self.quarantine_snap();
        let program_number = ProgramNumber::new(pmt.program_number);
        let slot_program = match snap.program_reclaim.get(&(source, program_number)) {
            Some(&slot) => slot,
            None => self.program_map.plan_program(
                source,
                program_number,
                &|n| snap.programs.contains(&n),
                &[],
            )?,
        };
        let es_pids: Vec<Pid> = pmt.streams.iter().map(|s| s.elementary_pid).collect();
        let ca_pids = ca_pids_in_pmt(pmt);
        let pids = service_slot_pids(&es_pids, &ca_pids, pmt.pcr_pid);
        let mut taken: Vec<(Pid, (SourceId, Pid))> = Vec::new();
        let mut planned = Vec::with_capacity(pids.len());
        for orig in pids {
            if let Some(&slot) = snap.pid_reclaim.get(&(source, orig)) {
                taken.push((slot, (source, orig)));
                planned.push((orig, slot));
                continue;
            }
            let slot = self
                .pid_map
                .plan_pid(source, orig, &|p| snap.pids.contains(&p), &taken)?;
            taken.push((slot, (source, orig)));
            planned.push((orig, slot));
        }
        Ok((slot_program, planned))
    }

    /// Build the `ca_pmt` for a selection whose mappings are given by a
    /// closure `lookup(source, pid) -> Option<slot_pid>`.
    fn build_ca_pmt_with_lookup(
        &self,
        source: SourceId,
        pmt: &PmtSection<'_>,
        slot_program_number: u16,
        list_management: CaPmtListManagement,
        cmd_id: CaPmtCmdId,
        lookup: &dyn Fn(SourceId, Pid) -> Option<Pid>,
    ) -> Result<Vec<u8>, SlotMuxError> {
        let mapped = MappedPmt::new_with(pmt, source, slot_program_number, lookup);
        let bytes = self
            .build_slot_ca_pmt(&mapped.view(), list_management, cmd_id)
            .to_bytes()?;
        Ok(bytes)
    }

    /// The `list_management` for a selection added now: `only` for the first
    /// selected programme, `add` for every later one.
    fn add_list_management(&self) -> CaPmtListManagement {
        if self.services.is_empty() {
            CaPmtListManagement::Only
        } else {
            CaPmtListManagement::Add
        }
    }

    /// Prepare selecting `holder`'s `(source, pmt.program_number)` selection
    /// (#5106), mutating nothing.
    ///
    /// - A key not yet selected returns [`AddOutcome::Selected`] with an
    ///   `only`/`add` `ca_pmt`; its slot PIDs and programme number are bound
    ///   on commit.
    /// - A key already selected and `holder` not yet on it returns
    ///   [`AddOutcome::AlreadyHeld`] (same PMT, no `ca_pmt`) or
    ///   [`AddOutcome::Updated`] (changed PMT, an `update` `ca_pmt`).
    ///
    /// Send `ca_pmt` then call [`commit`](Self::commit) with the token, or
    /// drop the token to abort with no mux change.
    ///
    /// # Errors
    /// [`SlotMuxError::NoCaDescriptor`]; [`SlotMuxError::PidSpaceExhausted`] /
    /// [`SlotMuxError::ProgramNumberSpaceExhausted`]; [`SlotMuxError::DuplicateHolder`];
    /// [`SlotMuxError::PmtSerialize`]; [`SlotMuxError::Ca`]. None mutates the
    /// mux.
    pub fn prepare_add(
        &mut self,
        holder: HolderId,
        source: SourceId,
        pmt: &PmtSection<'_>,
    ) -> Result<AddOutcome, SlotMuxError> {
        self.supersede();
        self.apply_drained_locked(self.now);
        let key = ServiceKey::new(source, ProgramNumber::new(pmt.program_number));
        if !has_ca_descriptor(pmt) {
            return Err(SlotMuxError::NoCaDescriptor {
                program_number: key.program_number,
            });
        }
        let pmt_version = pmt_pmt_version(pmt);
        if self.services.contains_key(&key) {
            return self.prepare_add_to_selected(holder, source, pmt, &key, pmt_version);
        }
        let PmtFacts {
            pmt_raw,
            es_pids,
            ca_pids,
            pcr_pid,
        } = self.pmt_facts(pmt)?;
        let (slot_program, planned) = self.plan_new_selection(source, pmt)?;
        let lookup = |s: SourceId, p: Pid| -> Option<Pid> {
            self.pid_map.lookup(s, p).or_else(|| {
                if s == source {
                    planned.iter().find(|(o, _)| *o == p).map(|(_, slot)| *slot)
                } else {
                    None
                }
            })
        };
        let lm = self.add_list_management();
        let ca_pmt = self.build_ca_pmt_with_lookup(
            source,
            pmt,
            slot_program,
            lm,
            CaPmtCmdId::OkDescrambling,
            &lookup,
        )?;
        let op = PreparedOp::Add {
            service: key,
            holder,
            pmt_raw,
            es_pids,
            ca_pids,
            pcr_pid,
            pmt_version,
            new_program: Some(slot_program),
            new_pids: planned,
        };
        let token = self.mint(op, ca_pmt.clone(), CommitOutcome::Added);
        Ok(AddOutcome::Selected {
            ca_pmt,
            prepared: token,
        })
    }

    /// Prepare adding `holder` to an already-selected key.
    fn prepare_add_to_selected(
        &mut self,
        holder: HolderId,
        source: SourceId,
        pmt: &PmtSection<'_>,
        key: &ServiceKey,
        pmt_version: (u8, bool, u8, u8),
    ) -> Result<AddOutcome, SlotMuxError> {
        let Some(service) = self.services.get(key) else {
            return Err(SlotMuxError::UnknownService { service: *key });
        };
        if service.holders.contains_key(&holder) {
            return Err(SlotMuxError::DuplicateHolder {
                holder,
                service: *key,
            });
        }
        if service.pmt_version == pmt_version {
            let op = PreparedOp::Add {
                service: *key,
                holder,
                pmt_raw: service.pmt_raw.clone(),
                es_pids: service.es_pids.clone(),
                ca_pids: service.ca_pids.clone(),
                pcr_pid: service.pcr_pid,
                pmt_version,
                new_program: None,
                new_pids: Vec::new(),
            };
            let token = self.mint(op, Vec::new(), CommitOutcome::AlreadyHeld);
            return Ok(AddOutcome::AlreadyHeld { prepared: token });
        }
        let PmtFacts {
            pmt_raw,
            es_pids,
            ca_pids,
            pcr_pid,
        } = self.pmt_facts(pmt)?;
        let slot_number = self
            .program_map
            .lookup(key.source, key.program_number)
            .map_or(ProgramNumber::new(pmt.program_number), ProgramNumber::new);
        // Plan any new PIDs (the update will bind them on commit).
        let planned = self.plan_update_pids(source, pmt)?;
        let lookup = |s: SourceId, p: Pid| -> Option<Pid> {
            self.pid_map.lookup(s, p).or_else(|| {
                if s == source {
                    planned.iter().find(|(o, _)| *o == p).map(|(_, slot)| *slot)
                } else {
                    None
                }
            })
        };
        let ca_pmt = self.build_ca_pmt_with_lookup(
            source,
            pmt,
            slot_number.value(),
            CaPmtListManagement::Update,
            CaPmtCmdId::OkDescrambling,
            &lookup,
        )?;
        let op = PreparedOp::Add {
            service: *key,
            holder,
            pmt_raw,
            es_pids,
            ca_pids,
            pcr_pid,
            pmt_version,
            new_program: None,
            new_pids: planned,
        };
        let token = self.mint(op, ca_pmt.clone(), CommitOutcome::Updated);
        Ok(AddOutcome::Updated {
            ca_pmt,
            prepared: token,
        })
    }

    /// Prepare an `update` for `key`: `holder` may or may not already hold
    /// it; the PMT is treated as changed. Always returns an `update` `ca_pmt`
    /// and a token that replaces the service record and this holder's PMT.
    fn prepare_update_selected(
        &mut self,
        holder: HolderId,
        source: SourceId,
        pmt: &PmtSection<'_>,
        key: &ServiceKey,
        pmt_version: (u8, bool, u8, u8),
    ) -> Result<AddOutcome, SlotMuxError> {
        let PmtFacts {
            pmt_raw,
            es_pids,
            ca_pids,
            pcr_pid,
        } = self.pmt_facts(pmt)?;
        let slot_number = self
            .program_map
            .lookup(key.source, key.program_number)
            .map_or(ProgramNumber::new(pmt.program_number), ProgramNumber::new);
        let planned = self.plan_update_pids(source, pmt)?;
        let lookup = |s: SourceId, p: Pid| -> Option<Pid> {
            self.pid_map.lookup(s, p).or_else(|| {
                if s == source {
                    planned.iter().find(|(o, _)| *o == p).map(|(_, slot)| *slot)
                } else {
                    None
                }
            })
        };
        let ca_pmt = self.build_ca_pmt_with_lookup(
            source,
            pmt,
            slot_number.value(),
            CaPmtListManagement::Update,
            CaPmtCmdId::OkDescrambling,
            &lookup,
        )?;
        let op = PreparedOp::Add {
            service: *key,
            holder,
            pmt_raw,
            es_pids,
            ca_pids,
            pcr_pid,
            pmt_version,
            new_program: None,
            new_pids: planned,
        };
        let token = self.mint(op, ca_pmt.clone(), CommitOutcome::Updated);
        Ok(AddOutcome::Updated {
            ca_pmt,
            prepared: token,
        })
    }

    /// Plan the slot PIDs needed for an update of a selected key's PMT that
    /// are not yet bound.
    fn plan_update_pids(
        &self,
        source: SourceId,
        pmt: &PmtSection<'_>,
    ) -> Result<Vec<(Pid, Pid)>, SlotMuxError> {
        let snap = self.quarantine_snap();
        let es_pids: Vec<Pid> = pmt.streams.iter().map(|s| s.elementary_pid).collect();
        let ca_pids = ca_pids_in_pmt(pmt);
        let pids = service_slot_pids(&es_pids, &ca_pids, pmt.pcr_pid);
        let mut taken: Vec<(Pid, (SourceId, Pid))> = Vec::new();
        let mut planned = Vec::new();
        for orig in pids {
            if self.pid_map.lookup(source, orig).is_some() {
                continue;
            }
            if let Some(&slot) = snap.pid_reclaim.get(&(source, orig)) {
                taken.push((slot, (source, orig)));
                planned.push((orig, slot));
                continue;
            }
            let slot = self
                .pid_map
                .plan_pid(source, orig, &|p| snap.pids.contains(&p), &taken)?;
            taken.push((slot, (source, orig)));
            planned.push((orig, slot));
        }
        Ok(planned)
    }

    /// Prepare updating `holder`'s (or the sole holder's) selected key with a
    /// changed PMT (#5106), mutating nothing. Returns the `update` `ca_pmt`
    /// and token; commit applies it. Equivalent to [`CiSlotMux::prepare_add`] for a
    /// holder already on the key.
    ///
    /// # Errors
    /// [`SlotMuxError::UnknownService`] if the key is not selected;
    /// otherwise as [`prepare_add`](Self::prepare_add).
    pub fn prepare_update(
        &mut self,
        holder: HolderId,
        source: SourceId,
        pmt: &PmtSection<'_>,
    ) -> Result<AddOutcome, SlotMuxError> {
        self.supersede();
        self.apply_drained_locked(self.now);
        let key = ServiceKey::new(source, ProgramNumber::new(pmt.program_number));
        if !self.services.contains_key(&key) {
            return Err(SlotMuxError::UnknownService { service: key });
        }
        if !has_ca_descriptor(pmt) {
            return Err(SlotMuxError::NoCaDescriptor {
                program_number: key.program_number,
            });
        }
        let pmt_version = pmt_pmt_version(pmt);
        self.prepare_update_selected(holder, source, pmt, &key, pmt_version)
    }

    /// Prepare removing `holder` from `key` (#5106), mutating nothing.
    ///
    /// - Other holders remain: [`RemoveOutcome::StillHeld`] (no `ca_pmt`,
    ///   commit only drops the holder).
    /// - The last holder: [`RemoveOutcome::Released`] with the `not_selected`
    ///   `ca_pmt`; commit releases the slot PIDs and programme number to
    ///   quarantine. A closing source's last selection leaving also drops the
    ///   source.
    ///
    /// # Errors
    /// [`SlotMuxError::UnknownService`] if `key` is not selected or `holder`
    /// does not hold it; [`SlotMuxError::Ca`] / [`SlotMuxError::PmtSerialize`].
    pub fn prepare_remove(
        &mut self,
        holder: HolderId,
        key: ServiceKey,
    ) -> Result<RemoveOutcome, SlotMuxError> {
        self.supersede();
        self.apply_drained_locked(self.now);
        let Some(service) = self.services.get(&key) else {
            return Err(SlotMuxError::UnknownService { service: key });
        };
        if !service.holders.contains_key(&holder) {
            return Err(SlotMuxError::UnknownService { service: key });
        }
        let last = service.holders.len() == 1;
        let op = PreparedOp::Remove {
            service: key,
            holder,
            last,
            es_pids: service.es_pids.clone(),
            ca_pids: service.ca_pids.clone(),
            pcr_pid: service.pcr_pid,
        };
        if last {
            let bytes = self.not_selected_ca_pmt(service, key)?;
            let token = self.mint(op, bytes.clone(), CommitOutcome::Released);
            return Ok(RemoveOutcome::Released {
                ca_pmt: bytes,
                prepared: token,
            });
        }
        let token = self.mint(op, Vec::new(), CommitOutcome::StillHeld);
        Ok(RemoveOutcome::StillHeld { prepared: token })
    }
}

/// The owned PMT facts: raw bytes, ES PIDs, CA PIDs, PCR PID.
#[derive(Debug, Clone)]
struct PmtFacts {
    pmt_raw: Vec<u8>,
    es_pids: Vec<Pid>,
    ca_pids: Vec<Pid>,
    pcr_pid: Pid,
}

fn pmt_facts(pmt: &PmtSection<'_>) -> Result<PmtFacts, SlotMuxError> {
    let mut pmt_raw = vec![0u8; pmt.serialized_len()];
    let n = pmt
        .serialize_into(&mut pmt_raw)
        .map_err(|_| SlotMuxError::PmtSerialize)?;
    pmt_raw.truncate(n);
    let es_pids: Vec<Pid> = pmt.streams.iter().map(|s| s.elementary_pid).collect();
    let ca_pids = ca_pids_in_pmt(pmt);
    Ok(PmtFacts {
        pmt_raw,
        es_pids,
        ca_pids,
        pcr_pid: pmt.pcr_pid,
    })
}

impl CiSlotMux {
    /// Prepare a programme-number change (#5106): move `holder`'s selection
    /// of `key` to `new_program_number` with the new PMT `pmt`, as one
    /// prepared transition that mutates nothing.
    ///
    /// - If the old key has no other holders, [`ChangeOutcome::Reprogrammed`]
    ///   carries two `ca_pmt`s: the `not_selected` for the old programme and
    ///   the `add` for the new one. Commit applies both atomically; an abort
    ///   leaves the old selection, PIDs and number intact.
    /// - If the old key is still held by another holder, the old programme
    ///   stays held, no `not_selected` is produced, and
    ///   [`ChangeOutcome::OldStaysHeld`] carries only the `add` for the new
    ///   number; commit adds the new selection and leaves the old one shared.
    ///   This is preparable while the old key is shared.
    ///
    /// `new_program_number` must be a valid `ca_pmt` programme number other
    /// than the old one.
    ///
    /// # Errors
    /// [`SlotMuxError::UnknownService`] if `key` is not selected or `holder`
    /// does not hold it; [`SlotMuxError::NoCaDescriptor`];
    /// [`SlotMuxError::BadProgramNumber`] / [`SlotMuxError::SameProgramNumber`];
    /// a space exhaustion; the serialization error.
    pub fn prepare_reprogram(
        &mut self,
        holder: HolderId,
        key: ServiceKey,
        new_program_number: ProgramNumber,
        pmt: &PmtSection<'_>,
    ) -> Result<ChangeOutcome, SlotMuxError> {
        self.supersede();
        self.apply_drained_locked(self.now);
        if new_program_number.value() == key.program_number.value() {
            return Err(SlotMuxError::SameProgramNumber {
                program_number: new_program_number,
            });
        }
        if !(PROGRAM_NUMBER_FIRST..=PROGRAM_NUMBER_LAST).contains(&new_program_number.value()) {
            return Err(SlotMuxError::BadProgramNumber {
                program_number: new_program_number,
            });
        }
        let Some(service) = self.services.get(&key) else {
            return Err(SlotMuxError::UnknownService { service: key });
        };
        if !service.holders.contains_key(&holder) {
            return Err(SlotMuxError::UnknownService { service: key });
        }
        if pmt.program_number != key.program_number.value()
            && pmt.program_number != new_program_number.value()
        {
            return Err(SlotMuxError::UnknownService { service: key });
        }
        if !has_ca_descriptor(pmt) {
            return Err(SlotMuxError::NoCaDescriptor {
                program_number: key.program_number,
            });
        }
        let old_stays_held = service.holders.len() > 1;
        let PmtFacts {
            pmt_raw,
            es_pids,
            ca_pids,
            pcr_pid,
        } = self.pmt_facts(pmt)?;
        let pmt_version = pmt_pmt_version(pmt);
        // Plan the new selection's programme number and PIDs (the new key is
        // (source, new_program_number)); the old key stays bound until commit
        // releases it, so the plan sees the old key's PIDs as bound (a
        // collision will simply allocate fresh ones).
        let new_key = ServiceKey::new(key.source, new_program_number);
        let snap = self.quarantine_snap();
        let slot_program_new = match snap
            .program_reclaim
            .get(&(new_key.source, new_key.program_number))
        {
            Some(&slot) => slot,
            None => self.program_map.plan_program(
                new_key.source,
                new_key.program_number,
                &|n| snap.programs.contains(&n),
                &[],
            )?,
        };
        let mut taken: Vec<(Pid, (SourceId, Pid))> = Vec::new();
        let mut planned = Vec::new();
        for orig in service_slot_pids(&es_pids, &ca_pids, pcr_pid) {
            if let Some(&slot) = snap.pid_reclaim.get(&(new_key.source, orig)) {
                taken.push((slot, (new_key.source, orig)));
                planned.push((orig, slot));
                continue;
            }
            let slot =
                self.pid_map
                    .plan_pid(new_key.source, orig, &|p| snap.pids.contains(&p), &taken)?;
            taken.push((slot, (new_key.source, orig)));
            planned.push((orig, slot));
        }
        let lookup = |s: SourceId, p: Pid| -> Option<Pid> {
            self.pid_map.lookup(s, p).or_else(|| {
                if s == new_key.source {
                    planned.iter().find(|(o, _)| *o == p).map(|(_, slot)| *slot)
                } else {
                    None
                }
            })
        };
        let new_ca = self.build_ca_pmt_with_lookup(
            key.source,
            pmt,
            slot_program_new,
            self.add_list_management(),
            CaPmtCmdId::OkDescrambling,
            &lookup,
        )?;
        if old_stays_held {
            let op = PreparedOp::Reprogram {
                old_service: key,
                holder,
                new_program_number,
                pmt_raw,
                es_pids,
                ca_pids,
                pcr_pid,
                pmt_version,
                old_stays_held: true,
                new_program: slot_program_new,
                new_pids: planned,
            };
            let token = self.mint(op, new_ca.clone(), CommitOutcome::Reprogrammed);
            return Ok(ChangeOutcome::OldStaysHeld {
                ca_pmt: new_ca,
                prepared: token,
            });
        }
        let old_ca = self.not_selected_ca_pmt(service, key)?;
        let op = PreparedOp::Reprogram {
            old_service: key,
            holder,
            new_program_number,
            pmt_raw,
            es_pids,
            ca_pids,
            pcr_pid,
            pmt_version,
            old_stays_held: false,
            new_program: slot_program_new,
            new_pids: planned,
        };
        let token = self.mint(op, new_ca.clone(), CommitOutcome::Reprogrammed);
        Ok(ChangeOutcome::Reprogrammed {
            ca_pmts: vec![old_ca, new_ca],
            prepared: token,
        })
    }

    /// Commit a prepared change (#5106): apply its mux mutation.
    ///
    /// Call after the host has sent the `ca_pmt` the prepare returned. A token
    /// whose prepare was superseded by a later prepare or control call is
    /// refused with [`SlotMuxError::StaleToken`] and applies nothing.
    ///
    /// # Errors
    /// [`SlotMuxError::StaleToken`]; an internal [`SlotMuxError::Ca`] /
    /// [`SlotMuxError::CatSerialize`] rebuilding the synthesised CAT (the
    /// selection state is consistent before that happens).
    pub fn commit(&mut self, token: PreparedCaPmt) -> Result<CommitOutcome, SlotMuxError> {
        if self.prepared != Some(token.generation) || token.generation != self.generation {
            return Err(SlotMuxError::StaleToken);
        }
        self.prepared = None;
        match *token.op {
            PreparedOp::Add {
                service: key,
                holder,
                pmt_raw,
                es_pids,
                ca_pids,
                pcr_pid,
                pmt_version,
                new_program,
                new_pids,
            } => {
                self.commit_add(
                    key,
                    holder,
                    PmtFacts {
                        pmt_raw,
                        es_pids,
                        ca_pids,
                        pcr_pid,
                    },
                    pmt_version,
                    new_program,
                    new_pids,
                )?;
                Ok(token.commit)
            }
            PreparedOp::Remove {
                service: key,
                holder,
                last,
                es_pids,
                ca_pids,
                pcr_pid,
            } => {
                self.commit_remove(key, holder, last, &es_pids, &ca_pids, pcr_pid)?;
                Ok(token.commit)
            }
            PreparedOp::Reprogram {
                old_service,
                holder,
                new_program_number,
                pmt_raw,
                es_pids,
                ca_pids,
                pcr_pid,
                pmt_version,
                old_stays_held,
                new_program,
                new_pids,
            } => {
                self.commit_reprogram(
                    old_service,
                    holder,
                    new_program_number,
                    PmtFacts {
                        pmt_raw,
                        es_pids,
                        ca_pids,
                        pcr_pid,
                    },
                    pmt_version,
                    old_stays_held,
                    new_program,
                    new_pids,
                )?;
                Ok(token.commit)
            }
        }
    }
}

impl CiSlotMux {
    /// Install planned bindings for a brand-new key (programme + PIDs).
    fn install_new_key(
        &mut self,
        source: SourceId,
        program_number: ProgramNumber,
        new_program: u16,
        new_pids: &[(Pid, Pid)],
    ) {
        {
            let mut shared = lock_shared(&self.shared);
            if shared.program_backref.get(&(source, program_number)) == Some(&new_program) {
                shared.reclaim_program(source, program_number);
            }
            for &(orig, slot) in new_pids {
                if shared.pid_backref.get(&(source, orig)) == Some(&slot) {
                    shared.reclaim_pid(source, orig);
                }
            }
        }
        self.program_map
            .bind_known(source, program_number, new_program);
        for &(orig, slot) in new_pids {
            self.pid_map.bind_known(source, orig, slot);
        }
    }

    fn commit_add(
        &mut self,
        key: ServiceKey,
        holder: HolderId,
        facts: PmtFacts,
        pmt_version: (u8, bool, u8, u8),
        new_program: Option<u16>,
        new_pids: Vec<(Pid, Pid)>,
    ) -> Result<(), SlotMuxError> {
        let PmtFacts {
            pmt_raw,
            es_pids,
            ca_pids,
            pcr_pid,
        } = facts;
        // Make sure the source is registered and active (a selection implies
        // a live source).
        self.sources
            .entry(key.source)
            .or_insert_with(|| SourceState {
                closing: false,
                wanted: Arc::new(SourceWanted::default()),
            });
        if self.services.contains_key(&key) {
            let mut released: Option<(Vec<Pid>, Vec<Pid>, Pid)> = None;
            if let Some(service) = self.services.get_mut(&key) {
                // Already selected: record this holder; if its PMT changed,
                // replace the service record and install any newly planned
                // PIDs.
                let changed = service.pmt_version != pmt_version;
                service.holders.insert(holder, pmt_raw.clone());
                if changed {
                    let old_es = std::mem::replace(&mut service.es_pids, es_pids);
                    let old_ca = std::mem::replace(&mut service.ca_pids, ca_pids);
                    let old_pcr = std::mem::replace(&mut service.pcr_pid, pcr_pid);
                    service.pmt_raw = pmt_raw;
                    service.pmt_version = pmt_version;
                    released = Some((old_es, old_ca, old_pcr));
                }
            }
            if let Some((old_es, old_ca, old_pcr)) = released {
                for &(orig, slot) in &new_pids {
                    self.pid_map.bind_known(key.source, orig, slot);
                }
                self.release_service_pids(key.source, &old_es, &old_ca, old_pcr);
            }
            self.rebuild_required();
            return Ok(());
        }
        // Brand-new selection: install the planned bindings.
        let Some(slot_program) = new_program else {
            return Err(SlotMuxError::UnknownService { service: key });
        };
        self.install_new_key(key.source, key.program_number, slot_program, &new_pids);
        let mut holders = BTreeMap::new();
        holders.insert(holder, pmt_raw.clone());
        let service = SelectedService {
            identity: key,
            pmt_raw,
            es_pids,
            ca_pids,
            pcr_pid,
            holders,
            pmt_version,
        };
        self.services.insert(key, service);
        self.rebuild_required();
        Ok(())
    }

    fn commit_remove(
        &mut self,
        key: ServiceKey,
        holder: HolderId,
        last: bool,
        es_pids: &[Pid],
        ca_pids: &[Pid],
        pcr_pid: Pid,
    ) -> Result<(), SlotMuxError> {
        if let Some(service) = self.services.get_mut(&key) {
            service.holders.remove(&holder);
        }
        if last {
            if let Some(service) = self.services.remove(&key) {
                let _ = (es_pids, ca_pids, pcr_pid);
                self.release_selection(key, &service);
            }
            self.rebuild_required();
            self.drop_closing_source_if_empty(key.source)?;
        }
        Ok(())
    }

    fn commit_reprogram(
        &mut self,
        old_service: ServiceKey,
        holder: HolderId,
        new_program_number: ProgramNumber,
        facts: PmtFacts,
        pmt_version: (u8, bool, u8, u8),
        old_stays_held: bool,
        new_program: u16,
        new_pids: Vec<(Pid, Pid)>,
    ) -> Result<(), SlotMuxError> {
        let PmtFacts {
            pmt_raw,
            es_pids,
            ca_pids,
            pcr_pid,
        } = facts;
        let new_key = ServiceKey::new(old_service.source, new_program_number);
        if !old_stays_held {
            if let Some(service) = self.services.remove(&old_service) {
                self.release_selection(old_service, &service);
            }
        } else if let Some(service) = self.services.get_mut(&old_service) {
            service.holders.remove(&holder);
        }
        self.sources
            .entry(new_key.source)
            .or_insert_with(|| SourceState {
                closing: false,
                wanted: Arc::new(SourceWanted::default()),
            });
        self.install_new_key(
            new_key.source,
            new_key.program_number,
            new_program,
            &new_pids,
        );
        let mut holders = BTreeMap::new();
        holders.insert(holder, pmt_raw.clone());
        let service = SelectedService {
            identity: new_key,
            pmt_raw,
            es_pids,
            ca_pids,
            pcr_pid,
            holders,
            pmt_version,
        };
        self.services.insert(new_key, service);
        self.rebuild_required();
        Ok(())
    }
}

impl CiSlotMux {
    /// The `ca_pmt`s for the current selection, for a CA session reopened
    /// with the module's programme list empty: the first selected service as
    /// `list_management = only` and every later one as `add`, each with
    /// `ok_descrambling` (EN 50221 §8.4.3.4 Table 25), while every PID,
    /// programme-number and quarantine mapping is left exactly as it is. In
    /// `ServiceKey` order; an empty selection gives an empty list.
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
                .program_map
                .lookup(key.source, key.program_number)
                .map_or(ProgramNumber::new(pmt.program_number), ProgramNumber::new);
            let lookup = |s: SourceId, p: Pid| self.pid_map.lookup(s, p);
            let bytes = self.build_ca_pmt_with_lookup(
                key.source,
                &pmt,
                slot_number.value(),
                list_management,
                CaPmtCmdId::OkDescrambling,
                &lookup,
            )?;
            out.push(bytes);
        }
        Ok(out)
    }

    /// The slot's synthesised CAT as whole 188-byte TS packets on PID 0x0001
    /// (ISO/IEC 13818-1 §2.4.4.6, §2.4.4.7) as they would be emitted next,
    /// with the next continuity counter on 0x0001. Empty when no source has a
    /// CAT.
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
        let cc = lock_shared(&self.shared).cat_cc;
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
        let mut shared = lock_shared(&self.shared);
        let mut packetiser = SectionPacketiser::with_continuity(
            CAT_PID,
            mpeg_ts::ts::ContinuityCounter::from_wire_masked(shared.cat_cc),
        );
        self.extend_cat(&mut packetiser, out);
        shared.cat_cc = packetiser.continuity_counter().value();
        true
    }

    /// Release `(source, pid)` when nothing in the slot still holds it: no
    /// selected service of the source lists it (ES, ECM or dedicated PCR) and
    /// it is not one of the source's EMM PIDs. The released slot PID is
    /// quarantined with the current watermark (#5106).
    fn release_if_unused(&mut self, source: SourceId, pid: Pid) {
        let held_elsewhere = self.services.values().any(|s| {
            s.identity.source == source
                && (s.es_pids.contains(&pid)
                    || s.ca_pids.contains(&pid)
                    || (s.pcr_pid != NULL_PID && s.pcr_pid == pid))
        }) || self.is_emm(source, pid);
        if !held_elsewhere && let Some(slot) = self.pid_map.release(source, pid) {
            self.quarantine_pid((source, pid), slot);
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

    /// Recompute the per-source `required_pids` cache and the wanted-PID
    /// bitmaps after a control change.
    fn rebuild_required(&mut self) {
        let sources: Vec<SourceId> = self.sources.keys().copied().collect();
        for source in sources {
            let pids = self.compute_required(source);
            if pids.is_empty() {
                self.required_cache.remove(&source);
            } else {
                self.required_cache.insert(source, pids.clone());
            }
            self.rebuild_wanted(source);
        }
        self.required_cache
            .retain(|s, _| self.sources.contains_key(s));
    }

    /// Rebuild `source`'s wanted bitmap from its `required_pids`.
    fn rebuild_wanted(&mut self, source: SourceId) {
        let pids = self.compute_required(source);
        if let Some(state) = self.sources.get(&source) {
            state.wanted.reset(&pids);
        }
    }

    /// `ES ∪ ECM ∪ dedicated PCR ∪ EMM ∪ CAT` for one source (CAT only for an
    /// active source that has something to carry).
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
        if self.is_known_source(source) {
            pids.insert(CAT_PID);
        }
        pids
    }

    /// Whether a source's CAT packets are answered with the slot's
    /// synthesised CAT: an active source with a registered CAT.
    fn slot_cat_required(&self, source: SourceId) -> bool {
        self.is_active_source(source) && self.source_emms.contains_key(&source)
    }

    /// Rebuild the slot's synthesised CAT section when its content changed;
    /// its `version_number` increments on each change.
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
    /// CAT (ISO/IEC 13818-1 §2.4.4.7) and its CAT PID (`0x0001`), sorted.
    /// Empty for an unknown source.
    #[must_use]
    pub fn required_pids(&self, source: SourceId) -> Vec<Pid> {
        self.required_cache
            .get(&source)
            .map(|pids| pids.iter().copied().collect())
            .unwrap_or_default()
    }

    /// The cheap packet-hot-path query: does `source` want `pid` in the slot
    /// (#5106)? `true` when `pid` is in the source's [`required_pids`](Self::required_pids)
    /// (its selected services' ES/ECM/dedicated PCR PIDs, its EMM PIDs, its
    /// own CAT PID). Lock-free: reads the per-source atomically swapped
    /// bitmap, so a host can filter source packets before
    /// [`write_packet_into`](Self::write_packet_into) without copying the
    /// required-PID set. `false` for an unknown source.
    #[must_use]
    pub fn source_wants(&self, source: SourceId, pid: Pid) -> bool {
        self.sources
            .get(&source)
            .is_some_and(|state| state.wanted.wants(pid))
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

    /// Whether a slot PID is in quarantine (released, waiting for its packets
    /// to drain or its timeout).
    #[must_use]
    pub fn is_pid_quarantined(&self, slot_pid: Pid) -> bool {
        lock_shared(&self.shared).is_pid_quarantined(slot_pid)
    }

    /// The quarantine watermark of a released slot PID, if it is quarantined:
    /// every sequence issued under that slot PID up to this value must be
    /// read back or reported lost before the entry is released. `None` if
    /// not quarantined.
    #[must_use]
    pub fn pid_watermark(&self, slot_pid: Pid) -> Option<Watermark> {
        lock_shared(&self.shared).pid_watermark(slot_pid)
    }

    /// Whether a slot programme number is in quarantine.
    #[must_use]
    pub fn is_program_quarantined(&self, slot_program_number: u16) -> bool {
        lock_shared(&self.shared)
            .program_quarantine
            .contains_key(&slot_program_number)
    }

    /// The `ca_pmt` programme number a selected service is sent under.
    #[must_use]
    pub fn slot_program_number(&self, key: ServiceKey) -> Option<ProgramNumber> {
        self.program_map
            .lookup(key.source, key.program_number)
            .map(ProgramNumber::new)
    }

    /// The selected service a slot programme number names: the reverse of
    /// [`slot_program_number`](Self::slot_program_number), for a
    /// `ca_pmt_reply` (EN 50221 §8.4.3.5). `None` for a number no selected
    /// service holds, including one quarantined after a deselect.
    #[must_use]
    pub fn service_for_slot_program(&self, slot_program_number: u16) -> Option<ServiceKey> {
        let (source, program_number) = self.program_map.key_for_slot(slot_program_number)?;
        let key = ServiceKey::new(source, program_number);
        self.services.contains_key(&key).then_some(key)
    }

    /// The selected services, in `ServiceKey` order.
    pub fn services(&self) -> impl Iterator<Item = ServiceKey> + '_ {
        self.services.keys().copied()
    }

    /// The holders currently holding `key`, in `HolderId` order.
    pub fn holders(&self, key: ServiceKey) -> Vec<HolderId> {
        self.services
            .get(&key)
            .map(|s| s.holders.keys().copied().collect())
            .unwrap_or_default()
    }
}

impl CiSlotMux {
    /// Issue the next sequence for `slot_pid` under the shared lock.
    fn issue_seq(&self, slot_pid: Pid) -> Option<PacketSeq> {
        lock_shared(&self.shared).seqs.next(slot_pid)
    }

    /// Run the drained-quarantine sweep on a `&self` path at the last known
    /// clock value; cheap no-op when nothing is quarantined.
    fn sweep_shared(&self) -> usize {
        let mut shared = lock_shared(&self.shared);
        if shared.is_empty() {
            return 0;
        }
        let now = self.now;
        let (pids, _programs) = shared.take_drained(now);
        pids.len()
    }

    /// Write one packet from `source` for the CAM without allocating: the
    /// source's PID must be in its [`required_pids`](Self::required_pids),
    /// else the packet is filtered out (`WriteOutcome::Filtered`, `out`
    /// untouched, `Ok(None)`); otherwise `out` receives the whole 188-byte
    /// packet with its header PID rewritten to the slot PID (ISO/IEC 13818-1
    /// §2.4.3.2 Table 2-2; §2.4.3.3) and the result is `Ok(Some(seq))`: the
    /// monotonic write sequence in that slot PID's stream (#5106).
    ///
    /// The host writes the packet to the slot itself (exactly once, see the
    /// module docs) and reports **only losses** with
    /// [`packet_lost`](Self::packet_lost) / [`packets_lost`](Self::packets_lost);
    /// deliveries are inferred from [`read_back_with`](Self::read_back_with).
    ///
    /// A source marked closing by [`remove_source`](Self::remove_source)
    /// refuses packets with [`SlotMuxError::StrayPacket`]. A source CAT packet
    /// (PID 0x0001) is filtered here: use [`write_source_cat`](Self::write_source_cat).
    ///
    /// # Errors
    /// [`SlotMuxError::NotAligned`], [`SlotMuxError::BadSync`],
    /// [`SlotMuxError::UnknownSource`], [`SlotMuxError::StrayPacket`],
    /// [`SlotMuxError::UnboundPid`].
    pub fn write_packet_into(
        &self,
        source: SourceId,
        packet: &[u8],
        out: &mut [u8; TS_PACKET_SIZE],
    ) -> Result<Option<PacketSeq>, SlotMuxError> {
        let packet = check_packet(packet)?;
        let header = self.check_source(source, packet)?;
        let pid = header.pid;
        if pid == CAT_PID || !self.pid_required(source, pid) {
            return Ok(None);
        }
        let slot_pid = self.slot_pid_for(source, pid)?;
        rewrite_pid_into(packet, header, slot_pid, out);
        self.sweep_shared();
        let Some(seq) = self.issue_seq(slot_pid) else {
            return Err(SlotMuxError::SequenceExhausted { slot_pid });
        };
        Ok(Some(seq))
    }

    /// Write one packet from `source` for the CAM: the allocating convenience
    /// over [`write_packet_into`](Self::write_packet_into) and
    /// [`write_source_cat`](Self::write_source_cat). Returns the packet bytes
    /// to write to the slot (empty when filtered) with the write sequence
    /// (`Some(seq)`) of a forwarded packet.
    ///
    /// # Errors
    /// As [`write_packet_into`](Self::write_packet_into) and
    /// [`write_source_cat`](Self::write_source_cat).
    pub fn write_packet(
        &self,
        source: SourceId,
        packet: &[u8],
    ) -> Result<(Vec<u8>, WriteOutcome, Option<PacketSeq>), SlotMuxError> {
        let packet = check_packet(packet)?;
        let header = self.check_source(source, packet)?;
        if header.pid == CAT_PID {
            let mut out = Vec::new();
            let (outcome, seq) = self.emit_source_cat_with_seq(source, header, &mut out)?;
            return Ok((out, outcome, seq));
        }
        let mut out = [0u8; TS_PACKET_SIZE];
        match self.write_packet_into(source, packet, &mut out)? {
            Some(seq) => {
                let slot_pid = TsHeader::parse(&out[..TsHeader::serialized_len()])
                    .map_err(|_| SlotMuxError::BadSync { sync: out[0] })?
                    .pid;
                Ok((out.to_vec(), WriteOutcome::Written { slot_pid }, Some(seq)))
            }
            None => Ok((Vec::new(), WriteOutcome::Filtered, None)),
        }
    }

    /// The slot's synthesised CAT in place of a source CAT packet (PID
    /// 0x0001) from `source`, extending `out` with every 188-byte TS packet
    /// of the current CAT set on PID 0x0001 and returning
    /// `WriteOutcome::Written { slot_pid: 0x0001 }` with the write sequence
    /// (#5106). A source with no CAT, a closing source, or a source CAT packet
    /// without `payload_unit_start_indicator` is `WriteOutcome::Filtered` and
    /// `out` is untouched.
    ///
    /// The sequence is in the `0x0001` stream; report its loss with
    /// [`packet_lost`](Self::packet_lost) if the write fails.
    ///
    /// # Errors
    /// [`SlotMuxError::NotAligned`], [`SlotMuxError::BadSync`],
    /// [`SlotMuxError::UnknownSource`], [`SlotMuxError::StrayPacket`].
    pub fn write_source_cat(
        &self,
        source: SourceId,
        packet: &[u8],
        out: &mut Vec<u8>,
    ) -> Result<(WriteOutcome, Option<PacketSeq>), SlotMuxError> {
        let packet = check_packet(packet)?;
        let header = self.check_source(source, packet)?;
        self.emit_source_cat_with_seq(source, header, out)
    }

    /// The slot's synthesised CAT set emitted in place of a source CAT packet.
    fn emit_source_cat_with_seq(
        &self,
        source: SourceId,
        header: TsHeader,
        out: &mut Vec<u8>,
    ) -> Result<(WriteOutcome, Option<PacketSeq>), SlotMuxError> {
        if !self.slot_cat_required(source) || !header.pusi {
            return Ok((WriteOutcome::Filtered, None));
        }
        if self.emit_slot_cat_into(out) {
            let Some(seq) = self.issue_seq(CAT_PID) else {
                return Err(SlotMuxError::SequenceExhausted { slot_pid: CAT_PID });
            };
            Ok((WriteOutcome::Written { slot_pid: CAT_PID }, Some(seq)))
        } else {
            Ok((WriteOutcome::Filtered, None))
        }
    }

    /// Report that the packet with write sequence `seq` never reached the
    /// module (a writer-queue overflow: the packet was refused at submit)
    /// (#5106).
    ///
    /// The mux infers delivery from read-back, so the host reports **only
    /// losses**; never report a delivery. The slot PID stream `seq` belongs to
    /// is the one whose quarantine watermark this may satisfy.
    ///
    /// # Errors
    /// [`SlotMuxError::StrayLoss`] if `seq` was never issued by this mux or
    /// was already reported lost (configuration error: the host passed a
    /// wrong sequence).
    pub fn packet_lost(&self, seq: PacketSeq) -> Result<(), SlotMuxError> {
        let mut shared = lock_shared(&self.shared);
        let slot_pid = shared.seqs.slot_of(seq.value());
        if !shared.seqs.known(slot_pid, seq) {
            return Err(SlotMuxError::StrayLoss { seq });
        }
        shared.seqs.lose(slot_pid, seq);
        Ok(())
    }

    /// Report that a contiguous run of write sequences `range` (inclusive,
    /// start <= end) never reached the module (a failed batched write to
    /// ci0) (#5106). Every sequence in the range must belong to the same slot
    /// PID stream; one out of range or already lost is
    /// [`SlotMuxError::StrayLoss`].
    ///
    /// # Errors
    /// [`SlotMuxError::StrayLoss`] naming the first offending sequence.
    pub fn packets_lost(
        &self,
        range: std::ops::RangeInclusive<PacketSeq>,
    ) -> Result<(), SlotMuxError> {
        let mut shared = lock_shared(&self.shared);
        let start = range.start().value();
        let end = range.end().value();
        // Validate the whole range before allocating anything for it: a
        // caller-supplied range can span up to 2^33 values, so neither the
        // allocation nor the loop may start from unvalidated input.
        let start_pid = shared.seqs.slot_of(start);
        if start > end || start_pid != shared.seqs.slot_of(end) {
            return Err(SlotMuxError::StrayLoss {
                seq: *range.start(),
            });
        }
        let start_counter = u32::try_from(start & SEQ_COUNTER_MASK).unwrap_or(0);
        let end_counter = u32::try_from(end & SEQ_COUNTER_MASK).unwrap_or(0);
        let issued = shared.seqs.issued_for(start_pid);
        if start_counter == 0
            || end_counter < start_counter
            || u64::from(end_counter) > u64::from(issued)
            || u64::from(end_counter - start_counter) + 1 > u64::from(issued)
        {
            return Err(SlotMuxError::StrayLoss {
                seq: *range.start(),
            });
        }
        // Every sequence in the range must be known (issued and not already
        // lost) before any is recorded.
        for counter in start_counter..=end_counter {
            if shared.seqs.is_lost(start_pid, counter) {
                return Err(SlotMuxError::StrayLoss {
                    seq: PacketSeq(pack_seq(start_pid, counter)),
                });
            }
        }
        let count = usize::try_from(end_counter - start_counter + 1).unwrap_or(0);
        let mut seqs = Vec::with_capacity(count);
        for counter in start_counter..=end_counter {
            seqs.push((start_pid, PacketSeq(pack_seq(start_pid, counter))));
        }
        for (slot_pid, seq) in seqs {
            shared.seqs.lose(slot_pid, seq);
        }
        Ok(())
    }

    /// Read back one descrambled packet from the slot without allocating a
    /// per-packet services list: its slot PID is resolved through the inverse
    /// map, the original PID restored in the header, and `on_delivery` is
    /// called once for each selected service of that source that lists the
    /// PID (its ES, ECM or dedicated PCR PID), in `ServiceKey` order.
    ///
    /// It also records delivery of every sequence up to the slot PID's
    /// current issue (read-back is in write order per slot PID), which is
    /// how quarantine drain is followed (#5106).
    ///
    /// The CAT and a source's EMM PIDs are the CAM's own input and are never
    /// delivered to a service. A slot PID no selected service lists (or a
    /// quarantined one) produces no call.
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
        lock_shared(&self.shared).seqs.delivered(header.pid);
        self.sweep_shared();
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

    /// Read back one descrambled packet from the slot, collecting its
    /// [`ServiceDelivery`] values. Wraps [`read_back_with`](Self::read_back_with).
    ///
    /// # Errors
    /// [`SlotMuxError::NotAligned`], [`SlotMuxError::BadSync`].
    pub fn read_back(&self, packet: &[u8]) -> Result<Vec<ServiceDelivery>, SlotMuxError> {
        let mut out = Vec::new();
        self.read_back_with(packet, |d| out.push(d))?;
        Ok(out)
    }

    /// Check the packet length, sync byte and that `source` is registered and
    /// not closing; returns the parsed transport header.
    fn check_source(&self, source: SourceId, packet: &[u8]) -> Result<TsHeader, SlotMuxError> {
        let header = TsHeader::parse(&packet[..TsHeader::serialized_len()])
            .map_err(|_| SlotMuxError::BadSync { sync: packet[0] })?;
        match self.sources.get(&source) {
            None => Err(SlotMuxError::UnknownSource { source_id: source }),
            Some(state) if state.closing => Err(SlotMuxError::StrayPacket { source_id: source }),
            Some(_) => Ok(header),
        }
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
        let lookup = |s: SourceId, p: Pid| pid_map.lookup(s, p);
        Self::new_with(pmt, source, slot_program_number, &lookup)
    }

    fn new_with(
        pmt: &PmtSection<'_>,
        source: SourceId,
        slot_program_number: u16,
        lookup: &dyn Fn(SourceId, Pid) -> Option<Pid>,
    ) -> Self {
        let map_pid = |pid: Pid| lookup(source, pid).unwrap_or(pid);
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
/// The control-plane `ca_pmt`s go out on the driver: each control call runs
/// the mux's two-phase sequence ([`CiSlotMux::prepare_add`],
/// [`CiSlotMux::prepare_remove`] and friends, then [`CiSlotMux::commit`] after
/// the send succeeds) so a failed send changes nothing (#5106). Each packet
/// fed with [`feed_packet`](Self::feed_packet) goes to the data device once
/// and the descrambled packets are read back and delivered per service; a
/// failed write is reported to the mux as a lost sequence.
pub struct SlotMuxIo<D: CaDevice, C: CiDataDevice> {
    mux: CiSlotMux,
    driver: Driver<D>,
    ci: C,
    max_stalled_writes: u32,
    undelivered: Vec<u8>,
}

impl<D: CaDevice, C: CiDataDevice> SlotMuxIo<D, C> {
    /// New slot I/O over an already-built control-plane `driver` and
    /// data-plane `ci` device, with the caller's quarantine timeout (no
    /// library default; pass [`QuarantineTimeout::never`] for no timeout
    /// fallback).
    #[must_use]
    pub fn new(
        driver: Driver<D>,
        ci: C,
        max_stalled_writes: u32,
        timeout: QuarantineTimeout,
    ) -> Self {
        Self::with_mux(driver, ci, max_stalled_writes, CiSlotMux::new_with(timeout))
    }

    /// New slot I/O over an already-built `mux`, `driver` and data-plane `ci`
    /// device.
    #[must_use]
    pub fn with_mux(driver: Driver<D>, ci: C, max_stalled_writes: u32, mux: CiSlotMux) -> Self {
        Self {
            mux,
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

    /// Mark a source as closing.
    ///
    /// # Errors
    /// See [`CiSlotMux::remove_source`].
    pub fn remove_source(&mut self, source: SourceId) -> Result<(), SlotMuxError> {
        self.mux.remove_source(source)
    }

    /// Select `holder`'s service and send its `ca_pmt` to the CAM. The mux
    /// mutates only after the send succeeds: a failed send leaves it unchanged
    /// (#5106).
    ///
    /// # Errors
    /// See [`CiSlotMux::prepare_add`] and [`CaError`].
    pub fn add_service(
        &mut self,
        holder: HolderId,
        source: SourceId,
        pmt: &PmtSection<'_>,
    ) -> Result<PreparedOutcome, SlotMuxError> {
        self.mux.set_module_caids(&self.driver.cam_caids());
        let outcome = self.mux.prepare_add(holder, source, pmt)?;
        self.send_and_commit_add(outcome)
    }

    /// Send the `ca_pmt` an add/update prepared (if any) and commit its
    /// token, returning the token-free outcome. A send failure drops the
    /// token, so the mux is unchanged.
    fn send_and_commit_add(
        &mut self,
        outcome: AddOutcome,
    ) -> Result<PreparedOutcome, SlotMuxError> {
        match outcome {
            AddOutcome::Selected { ca_pmt, prepared } => {
                self.driver.send_ca_pmt_checked(&ca_pmt)?;
                self.mux.commit(prepared)?;
                Ok(PreparedOutcome::Added)
            }
            AddOutcome::AlreadyHeld { prepared } => {
                self.mux.commit(prepared)?;
                Ok(PreparedOutcome::AlreadyHeld)
            }
            AddOutcome::Updated { ca_pmt, prepared } => {
                self.driver.send_ca_pmt_checked(&ca_pmt)?;
                self.mux.commit(prepared)?;
                Ok(PreparedOutcome::Updated)
            }
        }
    }

    /// Update `holder`'s selected service and send its `ca_pmt` to the CAM.
    ///
    /// # Errors
    /// See [`CiSlotMux::prepare_update`] and [`CaError`].
    pub fn update_service(
        &mut self,
        holder: HolderId,
        source: SourceId,
        pmt: &PmtSection<'_>,
    ) -> Result<PreparedOutcome, SlotMuxError> {
        self.mux.set_module_caids(&self.driver.cam_caids());
        let outcome = self.mux.prepare_update(holder, source, pmt)?;
        self.send_and_commit_add(outcome)
    }

    /// Deselect `holder`'s service and send its `not_selected` `ca_pmt` to
    /// the CAM when the last holder leaves.
    ///
    /// # Errors
    /// See [`CiSlotMux::prepare_remove`] and [`CaError`].
    pub fn remove_service(
        &mut self,
        holder: HolderId,
        key: ServiceKey,
    ) -> Result<PreparedOutcome, SlotMuxError> {
        self.mux.set_module_caids(&self.driver.cam_caids());
        match self.mux.prepare_remove(holder, key)? {
            RemoveOutcome::StillHeld { prepared } => {
                self.mux.commit(prepared)?;
                Ok(PreparedOutcome::StillHeld)
            }
            RemoveOutcome::Released { ca_pmt, prepared } => {
                self.driver.send_ca_pmt_checked(&ca_pmt)?;
                self.mux.commit(prepared)?;
                Ok(PreparedOutcome::Released)
            }
        }
    }

    /// Re-send a `ca_pmt` for every currently selected service after a CA
    /// session reopen, when the module's programme list is empty and `update`
    /// would be invalid (EN 50221 §8.4.3.4): builds
    /// [`CiSlotMux::reselect_ca_pmts`] with the driver's current `ca_info`
    /// CAIDs applied and sends each through [`Driver::send_ca_pmt_checked`],
    /// leaving every map and quarantine entry untouched.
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

    /// Take the descrambled TS an earlier failed [`feed_packet`](Self::feed_packet)
    /// had already drained from the device before its error.
    pub fn take_undelivered(&mut self) -> Vec<u8> {
        std::mem::take(&mut self.undelivered)
    }

    /// Write one packet from `source` to the CAM data device and return the
    /// descrambled packets read back so far, delivered per service. A failed
    /// device write reports its sequence lost to the mux.
    ///
    /// # Errors
    /// See [`CiSlotMux::write_packet_into`], [`CiSlotMux::write_source_cat`],
    /// plus any device I/O error.
    pub fn feed_packet(
        &mut self,
        source: SourceId,
        packet: &[u8],
    ) -> Result<Vec<ServiceDelivery>, SlotMuxError> {
        let mut out = std::mem::take(&mut self.undelivered);
        let mut single = [0u8; TS_PACKET_SIZE];
        let mut cat = Vec::new();
        let (mapped, seq): (&[u8], Option<PacketSeq>) =
            match self.mux.write_packet_into(source, packet, &mut single)? {
                Some(seq) => (&single, Some(seq)),
                None => match self.mux.write_source_cat(source, packet, &mut cat)? {
                    (WriteOutcome::Written { .. }, seq) => (&cat, seq),
                    _ => return self.deliver_into(out),
                },
            };
        match write_and_drain(&mut self.ci, mapped, &mut out, self.max_stalled_writes) {
            Ok(()) => self.deliver_into(out),
            Err(e) => {
                if let Some(seq) = seq {
                    let _ = self.mux.packet_lost(seq);
                }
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
