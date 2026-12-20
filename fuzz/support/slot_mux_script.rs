//! An operation script and an **exact** reference model for
//! `dvb_ci_runtime::slot_mux::CiSlotMux` (#5110, second round).
//!
//! Shared by the crate's model-based test (`tests/slot_mux_5110_model.rs`) and
//! the `ci_slot_mux` fuzz target. The model is the specification the
//! implementation is checked against: it holds the exact set of in-flight
//! packet counters per slot PID and derives nothing it can track.
//!
//! # What the model knows
//!
//! A read-back on slot PID P returns packets in write order per P, and a
//! packet reported lost never comes back. Per slot PID P the model keeps:
//!
//! - `issued`: the highest counter ever written on P;
//! - `in_flight`: counters written on P that were neither lost nor delivered;
//! - `lost`: counters reported lost on P;
//! - `delivered`: counters a read-back returned on P;
//! - `stale_pending`: counters outstanding at a quarantine **timeout** of a
//!   previous owner of P -- they may still arrive as read-backs without
//!   advancing the delivery of the new owner;
//! - `quarantine_deadline`: while P is quarantined (a last-holder removal
//!   released it), the caller-clock time its timeout falls due.
//!
//! The model is built from the public outcomes only (a write's
//! [`PacketSeq`], an add's `AddOutcome`, a remove's `RemoveOutcome`, the
//! `release_expired` report), never from the mux's internal drain state.
//!
//! # The invariants asserted after every step
//!
//! 1. **Safety**: a slot PID neither bound to an owner nor quarantined has no
//!    packet in its in-flight set; a slot PID with packets in flight is bound
//!    or quarantined. (Every cross-delivery miss violated this.)
//! 2. **Exact drain**: after a sweep (a poll, a clock advance, a control
//!    call), the mux's quarantine state for every tracked slot PID equals the
//!    model's: still quarantined iff an in-flight packet remains and the
//!    deadline has not elapsed. A drained quarantine is released; a timed-out
//!    one is released and its in-flight packets become stale credit. This
//!    catches over- and under-counted stale credit and an early or late
//!    release.
//! 3. **Write-only**: a write to the CAT or an EMM PID carries no sequence.
//! 4. **Update detection**: an `Add` on a selected key is `AlreadyHeld` iff
//!    the PMT content is unchanged and `Updated` iff it changed; a selected
//!    service's audio PID is bound.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::time::Duration;

use broadcast_core::Parse;
use dvb_ci_runtime::slot_mux::{
    AddOutcome, ChangeOutcome, CiSlotMux, HolderId, PacketSeq, ProgramNumber, QuarantineTimeout,
    RemoveOutcome, ServiceKey, SlotMuxError, SourceId, TargetChange, TimeoutCause, WriteOutcome,
};
use dvb_si::tables::cat::CatSection;
use dvb_si::tables::pmt::PmtSection;
use mpeg_ts::pid::Pid;
use mpeg_ts::ts::{TS_PACKET_SIZE, TS_SYNC_BYTE, TsHeader};

const CA_SYSTEM: u16 = 0x183D;
/// Tracked PIDs a service carries: two ES PIDs and one ECM.
const VIDEO: Pid = Pid::from_const(0x0100);
const AUDIO: Pid = Pid::from_const(0x0101);
/// Alternate audio PID for a content-changing PMT variant.
const AUDIO_ALT: Pid = Pid::from_const(0x0102);
const ECM: Pid = Pid::from_const(0x0064);
/// The EMM PID a source's CAT carries.
const EMM: Pid = Pid::from_const(0x0A28);
/// All PIDs any service of a source may bind (both audio variants).
const ANY_PIDS: [Pid; 4] = [VIDEO, AUDIO, AUDIO_ALT, ECM];
/// Packet-feedable (source, pid) pairs that are tracked (carry sequences).
pub const FEED_PIDS: [Pid; 3] = [VIDEO, AUDIO, ECM];
/// Sources the script may use: `SourceId::new(1..=SOURCES)`.
pub const SOURCES: u8 = 3;
/// Programmes the script may select: `1..=PROGRAMS`.
pub const PROGRAMS: u16 = 3;
/// Holders per key the script may use: `HolderId::new(1..=HOLDERS)`.
pub const HOLDERS: u8 = 3;
/// Quarantine timeout the script's mux runs with (seconds).
const TIMEOUT_SECS: u64 = 10;
/// Cap on operations decoded from one fuzz input.
const MAX_OPS: usize = 512;

/// How `ReadBack` picks its slot PID: biased to the slot PIDs that matter.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SlotPick {
    /// A slot PID with packets in flight (or stale credit).
    Live,
    /// Another live slot PID, if there is a second one.
    LiveNext,
    /// A slot PID currently quarantined.
    Quarantined,
    /// A slot PID currently bound to a selection.
    Bound,
    /// A slot PID with stale read-back credit outstanding.
    Stale,
    /// A slot PID nothing track knows (a no-op read-back).
    Unknown,
}

/// One operation of the alphabet.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Op {
    /// `prepare_add` + `commit` for `holder` on `(src, prog)` with PMT
    /// variant `variant`: bit 0 = re-encode at version 3 (same content),
    /// bit 1 = audio = AUDIO_ALT (content change at the same version).
    Add {
        src: u8,
        prog: u16,
        holder: u8,
        variant: u8,
    },
    /// `prepare_remove` + `commit` `holder` from `(src, prog)`.
    Remove { src: u8, prog: u16, holder: u8 },
    /// `prepare_reprogram` + `commit` `holder`'s `(src, prog)` to `new_prog`.
    Reprogram {
        src: u8,
        prog: u16,
        new_prog: u16,
        holder: u8,
        variant: u8,
    },
    /// Write one packet on `(src, FEED_PIDS[pid])`.
    Write { src: u8, pid: u8 },
    /// Read back one slot packet, picked by `SlotPick`.
    ReadBack { pick: SlotPick },
    /// Report the oldest outstanding sequence of `(src, pid)` lost.
    Loss { src: u8, pid: u8 },
    /// Report an already-delivered sequence lost (a late report, a no-op).
    LateLoss { src: u8, pid: u8 },
    /// `set_cat` for `src` with CAT variant `variant` (0: EMM, 1: EMM + 1).
    SetCat { src: u8, variant: u8 },
    /// `write_source_cat` for `src` (the write-only synthesised CAT).
    WriteCat { src: u8 },
    /// Write one EMM packet (write-only).
    WriteEmm { src: u8 },
    /// Advance the clock by `secs` and call `observe_clock`.
    Clock { secs: u16 },
    /// Advance the clock by `secs` and poll `release_expired`.
    Poll { secs: u16 },
}

/// A byte cursor over the fuzz input.
pub struct Cursor<'a>(&'a [u8]);

impl<'a> Cursor<'a> {
    pub fn new(bytes: &'a [u8]) -> Self {
        Self(bytes)
    }

    pub fn byte(&mut self) -> Option<u8> {
        let (&b, rest) = self.0.split_first()?;
        self.0 = rest;
        Some(b)
    }

    fn u16(&mut self) -> Option<u16> {
        Some(u16::from(self.byte()?) | (u16::from(self.byte()?) << 8))
    }

    /// Decode one operation from the stream, or `None` when the input is
    /// exhausted.
    pub fn op(&mut self) -> Option<Op> {
        let tag = self.byte()?;
        let a = self.byte().unwrap_or(0);
        let b = self.byte().unwrap_or(0);
        let src = a % SOURCES;
        let prog = 1 + u16::from(a / SOURCES % u8::try_from(PROGRAMS).unwrap_or(1));
        let holder = (b % HOLDERS) + 1;
        let pid = (b / HOLDERS) % 3;
        let variant = (b / (HOLDERS * 3)) % 4;
        match tag % 12 {
            0 => Some(Op::Add {
                src,
                prog,
                holder,
                variant,
            }),
            1 => Some(Op::Remove { src, prog, holder }),
            2 => Some(Op::Reprogram {
                src,
                prog,
                new_prog: 1 + u16::from(a / SOURCES / 4 % 4) % PROGRAMS,
                holder,
                variant,
            }),
            3 => Some(Op::Write { src, pid }),
            4 => Some(Op::ReadBack {
                pick: match (b / HOLDERS) % 6 {
                    0 => SlotPick::Live,
                    1 => SlotPick::LiveNext,
                    2 => SlotPick::Quarantined,
                    3 => SlotPick::Bound,
                    4 => SlotPick::Stale,
                    _ => SlotPick::Unknown,
                },
            }),
            5 => Some(Op::Loss { src, pid }),
            6 => Some(Op::LateLoss { src, pid }),
            7 => Some(Op::SetCat {
                src,
                variant: b / HOLDERS % 2,
            }),
            8 => Some(Op::WriteCat { src }),
            9 => Some(Op::WriteEmm { src }),
            10 => Some(Op::Clock {
                secs: self.u16().unwrap_or(0) % 4,
            }),
            _ => Some(Op::Poll {
                secs: self.u16().unwrap_or(0) % 4,
            }),
        }
    }
}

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

fn audio_of(variant: u8) -> Pid {
    if variant & 2 != 0 { AUDIO_ALT } else { AUDIO }
}

/// A PMT for programme `prog`, variant `variant`.
fn pmt_for(prog: u16, variant: u8) -> Vec<u8> {
    let audio = audio_of(variant);
    let version = if variant & 1 != 0 { 3 } else { 0 };
    let prog_ca = ca_descriptor(CA_SYSTEM, ECM);
    let es_ca = ca_descriptor(CA_SYSTEM, ECM);
    let mut body = vec![0x02, 0, 0];
    body.extend_from_slice(&prog.to_be_bytes());
    body.push(0xC0 | ((version & 0x1F) << 1) | 0x01);
    body.push(0x00);
    body.push(0x00);
    body.push(0xE0 | ((VIDEO.value() >> 8) as u8 & 0x1F));
    body.push(VIDEO.value() as u8);
    body.push(0xF0);
    body.push(prog_ca.len() as u8);
    body.extend_from_slice(&prog_ca);
    body.push(0x1B); // H.264
    body.push(0xE0 | ((VIDEO.value() >> 8) as u8 & 0x1F));
    body.push(VIDEO.value() as u8);
    body.push(0xF0);
    body.push(es_ca.len() as u8);
    body.extend_from_slice(&es_ca);
    body.push(0x0F); // AAC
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

/// A CAT with one EMM descriptor (variant 0: EMM, 1: EMM + 1).
fn cat_for(variant: u8) -> Vec<u8> {
    let emm = if variant & 1 != 0 {
        Pid::from_const(EMM.value() + 1)
    } else {
        EMM
    };
    let mut body = vec![0x01, 0, 0, 0xFF, 0xFF, 0xC1, 0x00, 0x00];
    body.extend_from_slice(&ca_descriptor(CA_SYSTEM, emm));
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

fn seq_for(slot: Pid, counter: u64) -> PacketSeq {
    PacketSeq::from_raw((u64::from(slot.value()) << 48) | counter)
}

/// Per tracked slot PID: the exact packet accounting.
#[derive(Default)]
struct SlotModel {
    issued: u64,
    in_flight: BTreeSet<u64>,
    lost: BTreeSet<u64>,
    delivered: BTreeSet<u64>,
    stale_pending: BTreeSet<u64>,
    /// Caller-clock time at which the quarantine timeout falls due, while
    /// the slot PID is quarantined.
    quarantine_deadline: Option<Duration>,
}

/// The reference model.
#[derive(Default)]
pub struct Model {
    slots: BTreeMap<Pid, SlotModel>,
    /// Per `(src, pid)`: the outstanding sequences in write order (oldest
    /// first).
    pending: BTreeMap<(u8, Pid), VecDeque<PacketSeq>>,
    /// Holders per key and the PMT variant of the key's latest committed
    /// record.
    holders: BTreeMap<(u8, u16), BTreeSet<u8>>,
    variant: BTreeMap<(u8, u16), u8>,
    /// Slot PIDs quarantined during the current step (a control call sweeps
    /// before its own mutations, so a freshly quarantined entry is not
    /// expected to be drained until a later sweep).
    fresh_quarantine: BTreeSet<Pid>,
    /// Slot PIDs bound to a write-only PID (EMM) at some point: the model
    /// does not track their drain, so their quarantine is not asserted.
    write_only_slots: BTreeSet<Pid>,
    /// Timeouts that happened while a lost run was still pending.
    timeouts_with_lost: usize,
}

/// A read-only summary of the model for a state-aware generator.
impl Model {
    /// Slot PIDs that are quarantined with packets in flight or stale credit
    /// (the timeout path candidates).
    #[must_use]
    pub fn quarantined_with_pending(&self) -> Vec<Pid> {
        self.slots
            .iter()
            .filter(|(_, s)| {
                s.quarantine_deadline.is_some()
                    && (!s.in_flight.is_empty() || !s.stale_pending.is_empty())
            })
            .map(|(&slot, _)| slot)
            .collect()
    }

    /// Quarantined slot PIDs that have a pending loss run (a loss not yet
    /// folded into the drain position: the stale-credit over-count state).
    #[must_use]
    pub fn quarantined_with_lost(&self) -> Vec<Pid> {
        self.slots
            .iter()
            .filter(|(_, s)| s.quarantine_deadline.is_some() && !s.lost.is_empty())
            .map(|(&slot, _)| slot)
            .collect()
    }

    /// Quarantined slot PIDs with stale credit outstanding.
    #[must_use]
    pub fn quarantined_with_stale(&self) -> Vec<Pid> {
        self.slots
            .iter()
            .filter(|(_, s)| !s.stale_pending.is_empty())
            .map(|(&slot, _)| slot)
            .collect()
    }

    /// How many timeouts have happened with a pending loss run.
    #[must_use]
    pub fn timeouts_with_lost(&self) -> usize {
        self.timeouts_with_lost
    }

    /// The earliest quarantine deadline, if any.
    #[must_use]
    pub fn next_deadline(&self) -> Option<Duration> {
        self.slots
            .values()
            .filter_map(|s| s.quarantine_deadline)
            .min()
    }

    /// Quarantined slot PIDs whose timeout is due at `clock`.
    #[must_use]
    pub fn due_quarantines(&self, clock: Duration) -> Vec<Pid> {
        self.slots
            .iter()
            .filter(|(_, s)| s.quarantine_deadline.is_some_and(|d| d <= clock))
            .map(|(&slot, _)| slot)
            .collect()
    }
}

impl Model {
    fn slot(&mut self, slot: Pid) -> &mut SlotModel {
        self.slots.entry(slot).or_default()
    }

    fn in_flight(&self, slot: Pid) -> usize {
        self.slots.get(&slot).map_or(0, |s| s.in_flight.len())
    }

    fn write(&mut self, seq: PacketSeq, src: u8, pid: Pid) {
        let slot = seq.slot_pid();
        let c = seq.counter();
        let s = self.slot(slot);
        s.issued = c;
        s.in_flight.insert(c);
        self.pending.entry((src, pid)).or_default().push_back(seq);
    }

    /// One read-back on `slot`: a stale packet from a timed-out owner is
    /// consumed first (it does not deliver for the new owner), otherwise the
    /// lowest in-flight counter is delivered.
    fn read_back(&mut self, slot: Pid) {
        let Some(s) = self.slots.get_mut(&slot) else {
            return;
        };
        if let Some(&c) = s.stale_pending.iter().next() {
            s.in_flight.remove(&c);
            s.stale_pending.remove(&c);
            return;
        }
        if let Some(&c) = s.in_flight.iter().next() {
            s.in_flight.remove(&c);
            s.delivered.insert(c);
        }
    }

    /// A loss reported for `seq`. If `seq` is outstanding it is recorded; if
    /// it was already delivered the report is a no-op.
    fn lose(&mut self, seq: PacketSeq, src: u8, pid: Pid) {
        if let Some(list) = self.pending.get_mut(&(src, pid))
            && let Some(pos) = list.iter().position(|s| *s == seq)
        {
            list.remove(pos);
        }
        let slot = seq.slot_pid();
        let c = seq.counter();
        if let Some(s) = self.slots.get_mut(&slot)
            && s.in_flight.remove(&c)
        {
            s.lost.insert(c);
        }
    }

    fn quarantine(&mut self, slot: Pid, deadline: Duration) {
        self.slot(slot).quarantine_deadline = Some(deadline);
        self.fresh_quarantine.insert(slot);
    }

    /// A quarantine timeout elapsed at `now` for `slot`: every in-flight
    /// counter becomes `stale_pending` (it may still arrive).
    fn timeout(&mut self, slot: Pid) {
        let s = self.slot(slot);
        s.quarantine_deadline = None;
        let flight: BTreeSet<u64> = std::mem::take(&mut s.in_flight);
        s.stale_pending.extend(flight);
        if !s.lost.is_empty() {
            self.timeouts_with_lost += 1;
        }
    }

    /// A quarantine is no longer held by the mux (drained, timed out or
    /// reclaimed).
    fn released(&mut self, slot: Pid) {
        self.slot(slot).quarantine_deadline = None;
    }

    fn quarantined(&self, slot: Pid) -> bool {
        self.slots
            .get(&slot)
            .is_some_and(|s| s.quarantine_deadline.is_some())
    }

    fn live_slots(&self) -> Vec<Pid> {
        self.slots
            .iter()
            .filter(|(_, s)| !s.in_flight.is_empty() || !s.stale_pending.is_empty())
            .map(|(&slot, _)| slot)
            .collect()
    }

    fn quarantined_slots(&self) -> Vec<Pid> {
        self.slots
            .iter()
            .filter(|(_, s)| s.quarantine_deadline.is_some())
            .map(|(&slot, _)| slot)
            .collect()
    }
}

/// What one run reached: the coverage the model test asserts on.
#[derive(Debug, Default, Clone, Copy)]
pub struct Outcome {
    pub steps: usize,
    pub writes: usize,
    pub write_only_writes: usize,
    pub read_backs: usize,
    pub read_backs_live: usize,
    pub read_backs_quarantined: usize,
    pub losses: usize,
    pub late_losses: usize,
    pub add_selected: usize,
    pub add_updated: usize,
    pub add_already_held: usize,
    pub remove_released: usize,
    pub remove_still_held: usize,
    pub reprogram: usize,
    pub timeouts: usize,
    pub timeouts_with_lost: usize,
    pub drains: usize,
}

fn src_of(s: u8) -> SourceId {
    SourceId::new(u16::from(s) + 1)
}
fn holder_of(h: u8) -> HolderId {
    HolderId::new(u64::from(h))
}

/// The slot PID a `(src, pid)` is bound to right now, from the mux's own map
/// (a mapping fact, not a drain fact).
fn slot_of(mux: &CiSlotMux, src: u8, pid: Pid) -> Option<Pid> {
    mux.slot_pid(src_of(src), pid)
}

/// The selection PIDs a service of `(src, variant)` owns.
fn service_pids(variant: u8) -> [Pid; 3] {
    [VIDEO, audio_of(variant), ECM]
}

/// Every PID any service of `src` may be bound to before a step.
fn bound_before(mux: &CiSlotMux, src: u8) -> Vec<(Pid, Pid)> {
    let mut out: Vec<(Pid, Pid)> = ANY_PIDS
        .into_iter()
        .filter_map(|p| slot_of(mux, src, p).map(|s| (p, s)))
        .collect();
    for p in [EMM, Pid::from_const(EMM.value() + 1)] {
        if let Some(s) = slot_of(mux, src, p) {
            out.push((p, s));
        }
    }
    out
}

/// Mark as quarantined (deadline `now + TIMEOUT_SECS`) every slot PID that
/// was bound to `src` before the step and is no longer bound: a PID dropped
/// by a PMT update, a removal or a reprogramme.
fn quarantine_dropped(
    mux: &CiSlotMux,
    model: &mut Model,
    src: u8,
    before: &[(Pid, Pid)],
    now: Duration,
) {
    for &(p, slot) in before {
        if slot_of(mux, src, p).is_none() {
            if ANY_PIDS.contains(&p) {
                model.quarantine(slot, now + Duration::from_secs(TIMEOUT_SECS));
            } else {
                // Write-only (EMM): untracked, timeout-only.
                model.write_only_slots.insert(slot);
            }
        }
    }
}

/// Whether the slot PID is bound to some pid again (a reclaimed quarantine).
fn reclaimed(mux: &CiSlotMux, slot: Pid) -> bool {
    mux.inverse_pid(slot).is_some()
}

fn audio_bound(mux: &CiSlotMux, src: u8, pid: Pid) -> bool {
    mux.slot_pid(src_of(src), pid).is_some()
}

/// One step's context for [`reconcile`]: the time the step swept the
/// quarantine at (if it did), the slot PID a read-back swept, the index and
/// the operation (for failure messages).
struct StepCtx {
    sweep_at: Option<Duration>,
    swept_slot: Option<Pid>,
    step: usize,
    op: Op,
}

/// Reconcile the model's per-slot quarantine state with the mux after a
/// step, and assert the exactness properties when the step swept at
/// `sweep_at` (a poll, a clock advance or a control call): a slot PID whose
/// quarantine has no in-flight packet, or whose timeout elapsed at the sweep
/// time, must be released; a slot PID with in-flight packets and a live
/// deadline must still be quarantined.
fn reconcile(
    mux: &CiSlotMux,
    model: &mut Model,
    ctx: &StepCtx,
    out: &mut Outcome,
) -> Result<(), String> {
    let StepCtx {
        sweep_at,
        swept_slot,
        step,
        op,
    } = *ctx;
    let slots: Vec<Pid> = model.slots.keys().copied().collect();
    for slot in slots {
        let mux_q = mux.is_pid_quarantined(slot);
        let model_q = model.quarantined(slot);
        let flight_empty = model.in_flight(slot) == 0;
        let deadline = model.slots[&slot].quarantine_deadline;
        let due = sweep_at.is_some_and(|t| deadline.is_some_and(|d| d <= t));
        if model_q && !mux_q {
            if reclaimed(mux, slot) {
                model.released(slot);
            } else if flight_empty {
                model.released(slot);
                out.drains += 1;
            } else if due {
                if !model.slots[&slot].lost.is_empty() {
                    out.timeouts_with_lost += 1;
                }
                model.timeout(slot);
                out.timeouts += 1;
            } else {
                let sm = &model.slots[&slot];
                return Err(format!(
                    "step {step} ({op:?}): slot PID {slot} released while the model says \
                     quarantined: {} in flight {:?} issued {} lost {:?} delivered {:?} \
                     stale {:?} deadline {deadline:?} sweep {sweep_at:?}; inverse={:?} \
                     mux_wm={:?}",
                    model.in_flight(slot),
                    sm.in_flight,
                    sm.issued,
                    sm.lost,
                    sm.delivered,
                    sm.stale_pending,
                    mux.inverse_pid(slot),
                    mux.pid_watermark(slot),
                ));
            }
        } else if model_q && mux_q {
            let swept_this = sweep_at.is_some() || swept_slot == Some(slot);
            let fresh = model.fresh_quarantine.contains(&slot);
            let issued = model.slots[&slot].issued;
            // A read-back only drains a stream that was written (a slot PID
            // never written has no stream in the mux and waits for its
            // timeout); a poll/clock sweep drains an empty-watermark entry.
            let readable = sweep_at.is_some() || issued > 0;
            if swept_this && readable {
                if flight_empty && !fresh {
                    let s = &model.slots[&slot];
                    return Err(format!(
                        "step {step} ({op:?}): slot PID {slot} drained (no packet in flight) \
                         but still quarantined after a sweep; model: issued {} lost {:?} \
                         delivered {:?} stale {:?} deadline {deadline:?}; mux wm {:?}",
                        s.issued,
                        s.lost,
                        s.delivered,
                        s.stale_pending,
                        mux.pid_watermark(slot)
                    ));
                }
                if due && !fresh {
                    return Err(format!(
                        "step {step} ({op:?}): slot PID {slot} timeout elapsed (deadline \
                         {deadline:?}, sweep {sweep_at:?}) but still quarantined after a sweep"
                    ));
                }
            }
        } else if !model_q && !model.write_only_slots.contains(&slot) && mux_q {
            return Err(format!(
                "step {step} ({op:?}): slot PID {slot} quarantined in the mux but the model \
                 holds no quarantine for it (in flight {:?})",
                model.slots.get(&slot).map(|s| &s.in_flight)
            ));
        }
    }
    model.fresh_quarantine.clear();
    Ok(())
}

/// Safety: a slot PID with packets in flight is bound or quarantined, and a
/// slot PID neither bound nor quarantined has nothing in flight.
fn assert_safety(mux: &CiSlotMux, model: &Model, step: usize, op: Op) {
    for (&slot, s) in &model.slots {
        if s.in_flight.is_empty() {
            continue;
        }
        let bound = mux.inverse_pid(slot).is_some();
        let quarantined = mux.is_pid_quarantined(slot);
        assert!(
            bound || quarantined,
            "step {step} ({op:?}): slot PID {slot} is free (not bound, not quarantined) \
             with {} packet(s) in flight: {:?}",
            s.in_flight.len(),
            s.in_flight
        );
    }
}

/// Drive one script against a fresh mux, asserting the invariants after every
/// step.
pub fn run_ops(ops: &[Op]) -> Outcome {
    run_with(ops.len(), &mut |step, _model, _clock| ops[step])
}

/// Run `steps` operations, asking `next(step, &model, clock)` for each one:
/// a state-aware generator (the model test uses the model's own view to
/// steer the alphabet at the timeout and stale-credit paths).
pub fn run_with(steps: usize, next: &mut dyn FnMut(usize, &Model, Duration) -> Op) -> Outcome {
    let mut mux = CiSlotMux::new_with(QuarantineTimeout::new(Duration::from_secs(TIMEOUT_SECS)));
    let mut model = Model::default();
    // `now` is the mux's own clock (the last `observe_clock` value: what a
    // removal stamps its quarantine deadline from); `clock` is the test's
    // monotonic clock, which also advances on a poll (`release_expired`).
    let mut now = Duration::ZERO;
    let mut clock = Duration::ZERO;
    let mut out = Outcome::default();
    let mut buf = [0u8; TS_PACKET_SIZE];
    let mut cc = 0u8;
    let mut bound_known: Vec<Pid> = Vec::new();
    let mut recent: Vec<String> = Vec::new();

    for step in 0..steps {
        let op = next(step, &model, clock);
        out.steps += 1;
        recent.push(format!("{step}:{op:?}"));
        if recent.len() > 40 {
            recent.remove(0);
        }
        let mut swept: Option<Pid> = None;
        let mut sweep_at: Option<Duration> = None;
        match op {
            Op::Add {
                src,
                prog,
                holder,
                variant,
            } => {
                sweep_at = Some(now);
                let source = src_of(src);
                let key = (src, prog);
                let pmt_bytes = pmt_for(prog, variant);
                let pmt = PmtSection::parse(&pmt_bytes).unwrap();
                let h = holder_of(holder);
                let already_holder = model
                    .holders
                    .get(&key)
                    .is_some_and(|set| set.contains(&holder));
                let before = bound_before(&mux, src);
                let outcome = mux.prepare_add(h, source, &pmt);
                match outcome {
                    Err(SlotMuxError::DuplicateHolder { .. }) => assert!(
                        already_holder,
                        "step {step}: DuplicateHolder for a holder the model did not have"
                    ),
                    Err(e) => panic!("step {step}: prepare_add refused: {e:?}"),
                    Ok(AddOutcome::Selected { prepared, .. }) => {
                        assert!(
                            !already_holder,
                            "step {step}: Selected for a holder the model already has"
                        );
                        mux.commit(prepared).unwrap();
                        out.add_selected += 1;
                        model.holders.entry(key).or_default().insert(holder);
                        model.variant.insert(key, variant);
                        quarantine_dropped(&mux, &mut model, src, &before, now);
                    }
                    Ok(AddOutcome::Updated { prepared, .. }) => {
                        let same_content = model
                            .variant
                            .get(&key)
                            .is_some_and(|v| audio_of(*v) == audio_of(variant));
                        assert!(
                            !same_content,
                            "step {step}: Updated for an unchanged PMT content"
                        );
                        mux.commit(prepared).unwrap();
                        out.add_updated += 1;
                        model.holders.entry(key).or_default().insert(holder);
                        model.variant.insert(key, variant);
                        quarantine_dropped(&mux, &mut model, src, &before, now);
                    }
                    Ok(AddOutcome::AlreadyHeld { prepared }) => {
                        let same_content = model
                            .variant
                            .get(&key)
                            .is_some_and(|v| audio_of(*v) == audio_of(variant));
                        assert!(
                            same_content,
                            "step {step}: AlreadyHeld for a changed PMT content (have {:?}, \
                             incoming {:?})",
                            model.variant.get(&key),
                            variant
                        );
                        mux.commit(prepared).unwrap();
                        out.add_already_held += 1;
                        model.holders.entry(key).or_default().insert(holder);
                    }
                    Ok(_) => {}
                }
                if model.holders.contains_key(&key) {
                    let v = model.variant[&key];
                    let mut slots = Vec::new();
                    for s in 0..SOURCES {
                        for p in ANY_PIDS {
                            if let Some(sl) = slot_of(&mux, s, p) {
                                slots.push((s, p, sl));
                            }
                        }
                    }
                    assert!(
                        audio_bound(&mux, src, service_pids(v)[1]),
                        "step {step} ({op:?}): the selected audio PID {:?} is not bound; \
                         model variant {v}, holders {:?}; mux slots {:?}",
                        service_pids(v)[1],
                        model.holders.get(&key),
                        slots
                    );
                }
                for p in service_pids(variant) {
                    if let Some(slot) = slot_of(&mux, src, p)
                        && !bound_known.contains(&slot)
                    {
                        bound_known.push(slot);
                    }
                }
            }
            Op::Remove { src, prog, holder } => {
                sweep_at = Some(now);
                let source = src_of(src);
                let key = (src, prog);
                let service_key = ServiceKey::new(source, ProgramNumber::new(prog));
                let h = holder_of(holder);
                let holds = model
                    .holders
                    .get(&key)
                    .is_some_and(|set| set.contains(&holder));
                let before = bound_before(&mux, src);
                match mux.prepare_remove(h, service_key) {
                    Ok(RemoveOutcome::Released { prepared, .. }) => {
                        assert!(
                            holds,
                            "step {step}: Released a removal the model did not hold"
                        );
                        mux.commit(prepared).unwrap();
                        out.remove_released += 1;
                        if let Some(set) = model.holders.get_mut(&key) {
                            set.remove(&holder);
                        }
                        if model.holders.get(&key).is_none_or(BTreeSet::is_empty) {
                            model.holders.remove(&key);
                            model.variant.remove(&key);
                            quarantine_dropped(&mux, &mut model, src, &before, now);
                        }
                    }
                    Ok(RemoveOutcome::StillHeld { prepared }) => {
                        assert!(holds, "step {step}: StillHeld for a holder the model lacks");
                        mux.commit(prepared).unwrap();
                        out.remove_still_held += 1;
                        if let Some(set) = model.holders.get_mut(&key) {
                            set.remove(&holder);
                        }
                    }
                    Ok(_) => {}
                    Err(e) => {
                        assert!(
                            !holds,
                            "step {step}: prepare_remove refused a held key: {e:?}"
                        );
                    }
                }
            }
            Op::Reprogram {
                src,
                prog,
                new_prog,
                holder,
                variant,
            } => {
                sweep_at = Some(now);
                let source = src_of(src);
                let old_key = (src, prog);
                let new_key = (src, new_prog);
                let holds = model
                    .holders
                    .get(&old_key)
                    .is_some_and(|set| set.contains(&holder));
                if !holds || prog == new_prog {
                    continue;
                }
                let pmt_bytes = pmt_for(new_prog, variant);
                let pmt = PmtSection::parse(&pmt_bytes).unwrap();
                let prepared = match mux.prepare_reprogram(
                    holder_of(holder),
                    ServiceKey::new(source, ProgramNumber::new(prog)),
                    ProgramNumber::new(new_prog),
                    &pmt,
                ) {
                    Ok(ChangeOutcome::Reprogrammed {
                        prepared, target, ..
                    })
                    | Ok(ChangeOutcome::OldStaysHeld {
                        prepared, target, ..
                    }) => (prepared, target),
                    Ok(_) => continue,
                    Err(_) => continue,
                };
                let (prepared, target_change) = prepared;
                let old_before = bound_before(&mux, src);
                let old_stays = model.holders[&old_key].len() > 1;
                mux.commit(prepared).unwrap();
                out.reprogram += 1;
                if let Some(set) = model.holders.get_mut(&old_key) {
                    set.remove(&holder);
                }
                if !old_stays {
                    model.holders.remove(&old_key);
                    model.variant.remove(&old_key);
                }
                quarantine_dropped(&mux, &mut model, src, &old_before, now);
                model.holders.entry(new_key).or_default().insert(holder);
                match target_change {
                    TargetChange::Added | TargetChange::Updated => {
                        model.variant.insert(new_key, variant);
                    }
                    TargetChange::Unchanged => {
                        let v = *model.variant.get(&new_key).unwrap_or(&variant);
                        assert_eq!(
                            audio_of(v),
                            audio_of(variant),
                            "step {step}: TargetChange::Unchanged for a changed content"
                        );
                    }
                    _ => {}
                }
                for p in service_pids(variant) {
                    if let Some(slot) = slot_of(&mux, src, p)
                        && !bound_known.contains(&slot)
                    {
                        bound_known.push(slot);
                    }
                }
            }
            Op::Write { src, pid } => {
                let source = src_of(src);
                let p = FEED_PIDS[usize::from(pid) % FEED_PIDS.len()];
                cc = cc.wrapping_add(1);
                let pkt = packet(p, cc, 0x11);
                if let Ok(Some(seq)) = mux.write_packet_into(source, &pkt, &mut buf) {
                    model.write(seq, src, p);
                    out.writes += 1;
                }
            }
            Op::ReadBack { pick } => {
                let live = model.live_slots();
                let quarantined = model.quarantined_slots();
                let mut bound: Vec<Pid> = bound_known
                    .iter()
                    .copied()
                    .filter(|s| mux.inverse_pid(*s).is_some())
                    .collect();
                bound.sort_unstable();
                let stale = model.quarantined_with_stale();
                let slot = match pick {
                    SlotPick::Live => live.first().copied(),
                    SlotPick::LiveNext => live.get(1).or_else(|| live.first()).copied(),
                    SlotPick::Quarantined => quarantined.first().copied(),
                    SlotPick::Bound => bound.first().copied(),
                    SlotPick::Stale => stale.first().copied(),
                    SlotPick::Unknown => None,
                }
                .unwrap_or_else(|| Pid::from_const(0x1F00 + u16::from(step as u8 % 0x0E)));
                let was_live = model.in_flight(slot) > 0
                    || model
                        .slots
                        .get(&slot)
                        .is_some_and(|s| !s.stale_pending.is_empty());
                let was_quarantined = model.quarantined(slot);
                let pkt = packet(slot, cc, 0x00);
                let _ = mux.read_back(&pkt);
                model.read_back(slot);
                swept = Some(slot);
                out.read_backs += 1;
                if was_live {
                    out.read_backs_live += 1;
                }
                if was_quarantined {
                    out.read_backs_quarantined += 1;
                }
            }
            Op::Loss { src, pid } => {
                let p = FEED_PIDS[usize::from(pid) % FEED_PIDS.len()];
                // Report an outstanding in-flight packet half the time the
                // lowest one (adjacent to the drain position: `settle` folds
                // it) and half the time the highest one (a gap ahead of it:
                // only the read-back lost-skip and the loss-run drain can
                // account for that).
                if let Some(slot) = slot_of(&mux, src, p)
                    && let Some(sm) = model.slots.get(&slot)
                {
                    let counter = match (step.wrapping_add(usize::from(src))) % 3 {
                        0 => sm.in_flight.iter().next().copied(),
                        1 => sm.in_flight.iter().next_back().copied(),
                        // The middle in-flight counter: a lost run strictly
                        // inside the outstanding window (not adjacent to the
                        // drain position, not ending at the issue).
                        _ => {
                            let n = sm.in_flight.len();
                            sm.in_flight.iter().nth(n / 2).copied()
                        }
                    };
                    if let Some(c) = counter {
                        // A later packet on the slot PID must not be read
                        // back before the loss is reported (the host ordering
                        // contract); the model consumes strictly in order.
                        let seq = seq_for(slot, c);
                        match mux.packet_lost(seq) {
                            Ok(()) => {
                                model.lose(seq, src, p);
                                out.losses += 1;
                            }
                            Err(e) => panic!("step {step}: packet_lost refused: {e:?}"),
                        }
                    }
                }
            }
            Op::LateLoss { src: _, pid: _ } => {
                // Report a loss for an already-delivered counter: half the
                // time the lowest delivered counter, half the time the
                // highest (the drain position itself when the delivered
                // counters are a prefix).
                let high = step % 2 == 0;
                let candidate = model.slots.iter().find_map(|(&slot, s)| {
                    let c = if high {
                        s.delivered.iter().next_back()
                    } else {
                        s.delivered.iter().next()
                    };
                    c.map(|&c| (slot, seq_for(slot, c)))
                });
                if let Some((_slot, seq)) = candidate
                    && mux.packet_lost(seq).is_ok()
                {
                    out.late_losses += 1;
                }
            }
            Op::SetCat { src, variant } => {
                sweep_at = Some(now);
                let before = bound_before(&mux, src);
                let bytes = cat_for(variant);
                if let Ok(cat) = CatSection::parse(&bytes) {
                    let _ = mux.set_cat(src_of(src), &cat);
                }
                for (p, slot) in before {
                    if !ANY_PIDS.contains(&p) && slot_of(&mux, src, p).is_none() {
                        model.write_only_slots.insert(slot);
                    }
                }
                for p in [EMM, Pid::from_const(EMM.value() + 1)] {
                    if let Some(slot) = slot_of(&mux, src, p) {
                        model.write_only_slots.insert(slot);
                    }
                }
            }
            Op::WriteCat { src } => {
                let pkt = packet(mpeg_ts::pid::well_known::CAT, cc, 0x01);
                let mut o = Vec::new();
                cc = cc.wrapping_add(1);
                if let Ok((WriteOutcome::Written { .. }, seq)) =
                    mux.write_source_cat(src_of(src), &pkt, &mut o)
                {
                    assert!(
                        seq.is_none(),
                        "step {step}: the write-only CAT must carry no sequence"
                    );
                    out.write_only_writes += 1;
                }
            }
            Op::WriteEmm { src } => {
                let pkt = packet(EMM, cc, 0x77);
                cc = cc.wrapping_add(1);
                if let Ok((_, WriteOutcome::Written { .. }, seq)) =
                    mux.write_packet(src_of(src), &pkt)
                {
                    assert!(
                        seq.is_none(),
                        "step {step}: a write-only EMM PID must carry no sequence"
                    );
                    out.write_only_writes += 1;
                }
            }
            Op::Clock { secs } => {
                clock += Duration::from_secs(u64::from(secs) % 13);
                now = clock;
                mux.observe_clock(now);
                sweep_at = Some(now);
            }
            Op::Poll { secs } => {
                clock += Duration::from_secs(u64::from(secs) % 13);
                let d = mux.release_expired(clock);
                sweep_at = Some(clock);
                for gap in d.loss_gaps() {
                    assert_eq!(gap.cause, TimeoutCause::NotDrained);
                }
            }
        }
        let ctx = StepCtx {
            sweep_at,
            swept_slot: swept,
            step,
            op,
        };
        if let Err(e) = reconcile(&mux, &mut model, &ctx, &mut out) {
            eprintln!("RECENT OPS:\n{}", recent.join("\n"));
            panic!("{e}");
        }
        assert_safety(&mux, &model, step, op);
    }
    out
}

/// A tiny deterministic PRNG (splitmix64): reproducible operation scripts.
pub struct Rng(u64);

impl Rng {
    pub fn new(seed: u64) -> Self {
        Self(seed)
    }

    pub fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }
}

/// Generate one operation from the biased alphabet: multiple holders per
/// key, PMT variants that change content with and without a version bump,
/// reprogrammes onto selected keys, and read-backs on live / stale /
/// quarantined / bound slot PIDs.
pub fn next_op(rng: &mut Rng) -> Op {
    let r = rng.next();
    let src = ((r & 0xFF) as u8) % SOURCES;
    let prog = 1 + u16::from(((r >> 8) as u8) % u8::try_from(PROGRAMS).unwrap_or(1));
    let holder = 1 + ((r >> 16) as u8) % HOLDERS;
    let variant = ((r >> 24) as u8) % 4;
    let pid = ((r >> 32) as u8) % 3;
    match (r >> 40) % 24 {
        0..=4 => Op::Add {
            src,
            prog,
            holder,
            variant,
        },
        5..=6 => Op::Remove { src, prog, holder },
        7 => Op::Reprogram {
            src,
            prog,
            new_prog: 1 + ((r >> 48) as u16 % PROGRAMS),
            holder,
            variant,
        },
        8..=13 => Op::Write { src, pid },
        14..=17 => Op::ReadBack {
            pick: match (r >> 48) % 6 {
                0 | 1 => SlotPick::Live,
                2 => SlotPick::LiveNext,
                3 => SlotPick::Quarantined,
                4 => SlotPick::Stale,
                _ => SlotPick::Bound,
            },
        },
        18 => Op::Loss { src, pid },
        19 => Op::LateLoss { src, pid },
        20 => Op::SetCat {
            src,
            variant: ((r >> 48) as u8) % 2,
        },
        21 => Op::WriteCat { src },
        22 => Op::WriteEmm { src },
        _ => {
            if r & 0x8000_0000_0000_0000 != 0 {
                Op::Poll {
                    secs: ((r >> 48) as u16) % 13,
                }
            } else {
                Op::Clock {
                    secs: ((r >> 48) as u16) % 13,
                }
            }
        }
    }
}

/// A state-aware generator: the alphabet steered by the model's own view.
/// It drives the timeout and stale-credit paths deliberately: when a
/// quarantine with packets in flight exists it advances the clock to the
/// timeout; once stale credit exists it reads it back; after a timeout with
/// a pending loss run it drives a fresh selection on the slot PID. The rest
/// of the time it runs the plain PRNG alphabet.
pub fn next_guided(rng: &mut Rng, model: &Model, clock: Duration) -> Op {
    if let Some(deadline) = model.next_deadline() {
        let due = model.due_quarantines(clock);
        let pending = model.quarantined_with_pending();
        if !pending.is_empty() && !due.is_empty() {
            let secs = (deadline.saturating_sub(clock).as_secs() + 1).min(12) as u16;
            return if rng.next().is_multiple_of(2) {
                Op::Poll { secs }
            } else {
                Op::Clock { secs }
            };
        }
        if !pending.is_empty() && rng.next().is_multiple_of(3) {
            let secs = (deadline.saturating_sub(clock).as_secs() + 1).min(12) as u16;
            return Op::Clock { secs };
        }
        if !model.quarantined_with_lost().is_empty() && rng.next().is_multiple_of(4) {
            let secs = (deadline.saturating_sub(clock).as_secs() + 1).min(12) as u16;
            return Op::Clock { secs };
        }
    }
    if !model.quarantined_with_stale().is_empty() {
        return Op::ReadBack {
            pick: SlotPick::Stale,
        };
    }
    if model.timeouts_with_lost() > 0 && rng.next().is_multiple_of(2) {
        let pick = rng.next() % 6;
        return match pick {
            0 | 1 => Op::Add {
                src: 0,
                prog: 1 + ((rng.next() % PROGRAMS as u64) as u16),
                holder: 1 + ((rng.next() % HOLDERS as u64) as u8),
                variant: 0,
            },
            2 | 3 => Op::Write { src: 0, pid: 0 },
            4 => Op::ReadBack {
                pick: SlotPick::Live,
            },
            _ => Op::Remove {
                src: 0,
                prog: 1 + ((rng.next() % PROGRAMS as u64) as u16),
                holder: 1 + ((rng.next() % HOLDERS as u64) as u8),
            },
        };
    }
    next_op(rng)
}

/// Decode a fuzz input and run it: the first byte selects the decoder --
/// even: the plain byte-cursor alphabet; odd: the state-guided generator
/// seeded from the rest of the input.
pub fn drive_data(data: &[u8]) -> Outcome {
    let Some((&mode, rest)) = data.split_first() else {
        return Outcome::default();
    };
    if mode & 1 == 0 {
        drive(rest)
    } else {
        let mut seed = 0u64;
        for &b in rest {
            seed = seed.rotate_left(8) ^ u64::from(b);
        }
        let mut rng = Rng::new(seed);
        run_with(MAX_OPS.min(32 + rest.len()), &mut |_step, model, clock| {
            next_guided(&mut rng, model, clock)
        })
    }
}

/// Decode a fuzz input into operations and run it.
pub fn drive(data: &[u8]) -> Outcome {
    let mut cursor = Cursor::new(data);
    let mut ops = Vec::new();
    while let Some(op) = cursor.op() {
        ops.push(op);
        if ops.len() >= MAX_OPS {
            break;
        }
    }
    run_ops(&ops)
}
