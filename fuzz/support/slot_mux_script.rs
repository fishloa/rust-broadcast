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
//! 3. **Every slot PID is tracked, read-back included** (#5115): a write of
//!    the synthesised CAT (`0x0001`) or an EMM PID carries a sequence like
//!    an ES write, is read back like one (the CI TS interface is a
//!    loop-through: the module returns every packet written), and a timeout
//!    on one leaves stale credit consumed exactly like any other slot PID.
//!    The CAM's own input still reaches no service.
//! 4. **Read-back verdict** (#5115, #5117, #5122): a read-back is compared
//!    with the model's verdict -- `Stale` (a late packet of a timed-out
//!    previous owner, reported stale, reachable from the model's stale
//!    credit, and delivered to **no** service even when the slot PID now
//!    carries another selection), `Delivered` (the current owner's next
//!    undelivered write, delivered to the selected services that list the PID
//!    unless it is the CAM's own input), `Overcount` (a read-back beyond what
//!    the slot PID issued -- a non-conforming module returning more packets
//!    than it was given, #5117 -- delivered to no service, advancing nothing
//!    and releasing no quarantine), `Identity` (the returned packet's
//!    identity is not the one the stream **wrote** for the sequence it would
//!    deliver, #5122, #5123 -- delivered to no service, advancing nothing and
//!    releasing no quarantine) or `Undelivered` (a slot PID nothing was ever
//!    written to). The identity is the fields a conforming module returns
//!    unchanged: the `continuity_counter`, the
//!    `pusi`/priority/`adaptation_field_control` flags, the `PID`, whether the
//!    packet carries a non-empty adaptation field, and the kept
//!    adaptation-field signal flags (not the payload or
//!    `transport_scrambling_control`, which descrambling changes, and not the
//!    PCR or the other fields a conforming module may alter, #5124). A packet
//!    that aged out of the 16-written-packet window is unknown, not a
//!    mismatch (#5124). `Duplicate`, `Drop` and `Reorder` operations model a
//!    non-conforming module (TS 103 205 §5.2); the returned packet carries
//!    the written fingerprint for a faithful `ReadBack`, a repeated or skipped
//!    counter for `Duplicate`/`Reorder` (so the identity check fires), and
//!    `Write` produces conforming payload, no-payload (`'10'`),
//!    discontinuity-signalled and PCR-bearing (restamped on read-back)
//!    packets so the check is exercised on a conforming stream too (it must
//!    stay quiet). The safety invariant (1) is asserted unchanged throughout.
//!    Counting read-backs alone cannot distinguish a duplicate-and-drop pair
//!    whose counts cancel out from a conforming return: the packet identity
//!    does (#5122, #5123). A multi-packet CAT set (variant 3) exercises the
//!    per-packet emission recording and its ageing (#5123, #5124).
//! 5. **Update detection**: an `Add` on a selected key is `AlreadyHeld` iff
//!    the PMT content is unchanged and `Updated` iff it changed; a selected
//!    service's audio PID is bound.
//! 6. **Latest PMT bytes** (#5110 round 2 F-2): the model holds, per selected
//!    key, the **raw bytes** of the latest PMT the host supplied (accepted
//!    by `Selected`, `Updated`, `AlreadyHeld` or a joining reprogramme). The
//!    `ca_pmt` bytes the mux emits -- `reselect_ca_pmts`, the `not_selected`
//!    of a last-holder removal (`prepare_remove`) and of `force_remove_source`
//!    -- must be built from those bytes, checked against a reference
//!    `ca_pmt` the model builds itself from `(latest bytes, current slot PID
//!    map, slot programme number)`.
//! 7. **Loss runs** (#5110 round 2 F-6): the model keeps the lost counters as
//!    disjoint, non-adjacent runs folded into its drain position exactly as
//!    `settle` folds them; the run boundaries decide the stale credit a
//!    timeout records (`issued - delivered - lost_count`) and which loss
//!    reports are `StrayLoss`.
//! 8. **Exhaustion** (#5110 round 2 F-3): per slot PID the model holds the
//!    highest counter its stream can issue (usually the 48-bit maximum that
//!    `PacketSeq` reads but the seed seam can move). A write beyond it is
//!    `SequenceExhausted`; a stream seeded to the maximum is unwritable until
//!    its quarantine entry is released -- by the timeout, or (seeded drain
//!    position) by the drained watermark -- and then the next owner writes
//!    from counter 1.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::time::Duration;

use broadcast_core::Parse;
use dvb_ci::objects::ca_pmt::{CaPmtCmdId, CaPmtListManagement};
use dvb_ci_runtime::slot_mux::{
    AddOutcome, ChangeOutcome, CiSlotMux, HolderId, PacketSeq, ProgramNumber, QuarantineTimeout,
    ReadBack, RemoveOutcome, ServiceKey, SlotMuxError, SourceId, TargetChange, TimeoutCause,
    Watermark, WriteOutcome,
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
/// The read-back identity window in written packets (`#5122`, `#5123`): the
/// mux keeps the last `IDENTITY_WINDOW` written packets by write order, so a
/// write further behind the write position than this is unchecked.
const IDENTITY_WINDOW: usize = 16;
/// Cap on operations decoded from one fuzz input.
const MAX_OPS: usize = 512;
/// The largest counter of a slot PID's 48-bit write stream (`PacketSeq`).
const COUNTER_MAX: u64 = 0x0000_FFFF_FFFF_FFFF;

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
    /// `set_cat` for `src` with CAT variant `variant` (0: EMM, 1: EMM + 1,
    /// 2: an empty CAT with no `CA_descriptor` -- it releases the source's
    /// CAT entries and, when no other source has one, the slot CAT stream).
    SetCat { src: u8, variant: u8 },
    /// `write_source_cat` for `src` (the synthesised CAT on `0x0001`).
    WriteCat { src: u8 },
    /// Write one EMM packet (a tracked slot PID, #5115).
    WriteEmm { src: u8 },
    /// Advance the clock by `secs` and call `observe_clock`.
    Clock { secs: u16 },
    /// Advance the clock by `secs` and poll `release_expired`.
    Poll { secs: u16 },
    /// Move the stream of the slot PID bound to `(src, FEED_PIDS[pid])` to
    /// the edge of the 48-bit counter space (the `seed_stream_counter` test
    /// seam): `delivered` selects whether the stream's drain position is
    /// also seeded (so its release comes from the drained watermark) or left
    /// (the timeout release).
    Seed { src: u8, pid: u8, drained: bool },
    /// A **non-conforming module** returns a duplicate packet: an extra
    /// read-back on the picked slot PID, beyond what was issued there (TS
    /// 103 205 §5.2 permits an inserting or duplicating CICAM). The mux must
    /// report it as an overcount anomaly, deliver it to no service, and
    /// advance nothing (#5117).
    Duplicate { pick: SlotPick },
    /// A **non-conforming module** drops a packet: the picked slot PID's
    /// oldest outstanding write is never returned (no read-back is issued
    /// for it). The safe direction: the write keeps its quarantine until the
    /// timeout or until its loss is reported (#5117).
    Drop { pick: SlotPick },
    /// A **non-conforming module** reorders within a bounded window: the
    /// picked slot PID's read-backs are issued for a write other than the
    /// next undelivered one (the write after it is returned first). The mux
    /// only sees one read-back per slot PID (write order is not observable
    /// to it), so the outcome is identical to an in-order read-back; the
    /// model asserts the safety invariant all the same (#5117).
    Reorder { pick: SlotPick },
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
        match tag % 16 {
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
                variant: b / HOLDERS % 4,
            }),
            8 => Some(Op::WriteCat { src }),
            9 => Some(Op::WriteEmm { src }),
            10 => Some(Op::Clock {
                secs: self.u16().unwrap_or(0) % 4,
            }),
            11 => Some(Op::Poll {
                secs: self.u16().unwrap_or(0) % 4,
            }),
            12 => Some(Op::Duplicate {
                pick: match (b / HOLDERS) % 6 {
                    0 => SlotPick::Live,
                    1 => SlotPick::LiveNext,
                    2 => SlotPick::Quarantined,
                    3 => SlotPick::Bound,
                    4 => SlotPick::Stale,
                    _ => SlotPick::Unknown,
                },
            }),
            13 => Some(Op::Drop {
                pick: match (b / HOLDERS) % 6 {
                    0 => SlotPick::Live,
                    1 => SlotPick::LiveNext,
                    2 => SlotPick::Quarantined,
                    3 => SlotPick::Bound,
                    4 => SlotPick::Stale,
                    _ => SlotPick::Unknown,
                },
            }),
            14 => Some(Op::Reorder {
                pick: match (b / HOLDERS) % 6 {
                    0 => SlotPick::Live,
                    1 => SlotPick::LiveNext,
                    2 => SlotPick::Quarantined,
                    3 => SlotPick::Bound,
                    4 => SlotPick::Stale,
                    _ => SlotPick::Unknown,
                },
            }),
            _ => Some(Op::Seed {
                src,
                pid,
                drained: variant & 1 != 0,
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

/// The EMM PID a CAT variant carries: 0 -> `EMM`, 1 -> `EMM + 1`, 2 -> none
/// (a CAT with no `CA_descriptor`: the source's CAT entries are empty, which
/// releases the slot's synthesised CAT when no other source has one, #5117).
fn cat_emm_pid(variant: u8) -> Option<Pid> {
    match variant % 3 {
        0 => Some(EMM),
        1 => Some(Pid::from_const(EMM.value() + 1)),
        _ => None,
    }
}

/// A CAT: one EMM descriptor for variants 0 and 1, an empty CAT (no
/// `CA_descriptor`) for variant 2, and a **multi-packet** CAT for variant 3
/// (60 `CA_descriptor` entries: the synthesised CAT set then spans several
/// `0x0001` packets under one write sequence, #5123, #5124).
fn cat_for(variant: u8) -> Vec<u8> {
    let mut body = vec![0x01, 0, 0, 0xFF, 0xFF, 0xC1, 0x00, 0x00];
    if variant % 4 == 3 {
        // 60 `CA_descriptor` entries for the one EMM PID with distinct
        // `ca_system_id`s: each `(ca_system_id, slot_pid)` is a distinct slot
        // CAT entry, so the CAT section is far past one 183-byte payload and
        // the synthesised CAT set spans several `0x0001` packets under one
        // write sequence (#5123, #5124). The EMM PID is the one the variant
        // records.
        for i in 0..60u16 {
            body.extend_from_slice(&ca_descriptor(CA_SYSTEM + i, EMM));
        }
    } else if let Some(emm) = cat_emm_pid(variant) {
        body.extend_from_slice(&ca_descriptor(CA_SYSTEM, emm));
    }
    let section_length = body.len() - 3 + 4;
    body[1] = 0xB0 | ((section_length >> 8) as u8 & 0x0F);
    body[2] = (section_length & 0xFF) as u8;
    let crc = broadcast_common::crc32_mpeg2::compute(&body);
    body.extend_from_slice(&crc.to_be_bytes());
    body
}

/// Rebuild a returned packet from a written packet's captured fingerprint
/// (`#5123`, `#5124`): the header flags, slot PID and kept adaptation-field
/// signals of the write, with the counter the read-back op chooses. The
/// payload and the scrambling control are not part of the identity, so the
/// read-back is a packet with the same recorded fields as the write.
fn echo_fingerprint(fp: &ModelFingerprint, cc: u8, slot: Pid) -> Vec<u8> {
    let mut p = vec![0u8; TS_PACKET_SIZE];
    let b1 = (if fp.pusi { 0x40 } else { 0 })
        | (if fp.priority { 0x20 } else { 0 })
        | ((slot.value() >> 8) as u8 & 0x1F);
    p[1] = b1;
    p[2] = slot.value() as u8;
    p[3] = (fp.afc << 4) | (cc & 0x0F);
    p[0] = TS_SYNC_BYTE;
    if fp.has_adaptation {
        // A non-empty adaptation field: the flags byte carries the kept
        // signals. A write that carried a PCR is echoed with a **restamped**
        // PCR (a different value, #5124): a conforming module may rewrite
        // the clock, and the identity must not cover it.
        if fp.has_pcr {
            p[4] = 7;
            p[5] = fp.af_signals | 0x10;
            p[6..12].copy_from_slice(&[0xAB, 0xCD, 0xEF, 0x12, 0x34, 0x56]);
        } else {
            p[4] = 1;
            p[5] = fp.af_signals;
        }
    }
    p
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

/// A payload packet (`adaptation_field_control` `'11'`) whose adaptation
/// field sets `discontinuity_indicator` (adaptation_field_length 1, flags
/// 0x80): the next counter is unconstrained (ISO/IEC 13818-1 §2.4.3.3,
/// §2.4.3.5).
fn packet_discontinuity(pid: Pid, cc: u8, fill: u8) -> Vec<u8> {
    let mut p = vec![fill; TS_PACKET_SIZE];
    let header = TsHeader::parse(&[
        TS_SYNC_BYTE,
        0x40 | ((pid.value() >> 8) as u8 & 0x1F),
        pid.value() as u8,
        0x30 | (cc & 0x0F),
    ])
    .unwrap();
    p[..4].copy_from_slice(&header.to_bytes());
    p[4] = 1;
    p[5] = 0x80;
    p
}

/// An adaptation-field-only packet (`adaptation_field_control` `'10'`, no
/// payload): it does not increment the continuity counter (§2.4.3.3).
fn packet_no_payload(pid: Pid, cc: u8, fill: u8) -> Vec<u8> {
    let mut p = vec![fill; TS_PACKET_SIZE];
    let header = TsHeader::parse(&[
        TS_SYNC_BYTE,
        0x40 | ((pid.value() >> 8) as u8 & 0x1F),
        pid.value() as u8,
        0x20 | (cc & 0x0F),
    ])
    .unwrap();
    p[..4].copy_from_slice(&header.to_bytes());
    p[4] = 183;
    p[5] = 0x00;
    p
}

/// A payload packet (`adaptation_field_control` `'11'`) whose adaptation
/// field carries a PCR and the kept signal flags the fingerprint records
/// (`random_access_indicator`, `elementary_stream_priority_indicator` and
/// `splicing_point_flag`): `adaptation_field_length` 7, flags byte
/// `0x10 | 0x40 | 0x20 | 0x08` = `0x78`, then the 6-byte PCR. A conforming
/// module may restamp the PCR (§2.4.3.5, #5124); the kept flags must match.
fn packet_with_pcr(pid: Pid, cc: u8, pcr: [u8; 6]) -> Vec<u8> {
    let mut p = vec![0x11u8; TS_PACKET_SIZE];
    let header = TsHeader::parse(&[
        TS_SYNC_BYTE,
        0x40 | ((pid.value() >> 8) as u8 & 0x1F),
        pid.value() as u8,
        0x30 | (cc & 0x0F),
    ])
    .unwrap();
    p[..4].copy_from_slice(&header.to_bytes());
    p[4] = 7;
    p[5] = 0x78;
    p[6..12].copy_from_slice(&pcr);
    p
}

fn seq_for(slot: Pid, counter: u64) -> PacketSeq {
    PacketSeq::from_raw((u64::from(slot.value()) << 48) | counter)
}

/// Per tracked slot PID: the exact packet accounting.
/// The model's copy of the written packet identity the mux records (#5123,
/// #5124): the header flags, PID, continuity counter and the KEPT
/// adaptation-field signals of one written packet, reduced exactly as the
/// mux's own fingerprint is. Kept as the fields the mux compares, so a
/// faithful read-back rebuilds a packet that matches and an anomaly differs
/// in a recorded field.
#[derive(Debug, Clone, Copy)]
struct ModelFingerprint {
    /// `pusi` bit of header byte 1.
    pusi: bool,
    /// `transport_priority` bit of header byte 1.
    priority: bool,
    /// Two-bit `adaptation_field_control`.
    afc: u8,
    /// The 13-bit PID.
    pid: Pid,
    /// The continuity counter.
    cc: u8,
    /// The kept adaptation-field signal flags (`discontinuity_indicator`,
    /// `random_access_indicator`, `elementary_stream_priority_indicator`,
    /// `splicing_point_flag`, `transport_private_data_flag`; the mux's
    /// `FP_AF_SIGNALS_MASK`, #5124).
    af_signals: u8,
    /// Whether the packet carries a non-empty adaptation field
    /// (`adaptation_field_length != 0`).
    has_adaptation: bool,
    /// Whether the packet's adaptation field carries a PCR (the `PCR_flag`
    /// bit and a 6-byte field behind it). This is echo metadata only: the
    /// mux does NOT compare the PCR (#5124), so it is excluded from
    /// `PartialEq` (see the impl below).
    has_pcr: bool,
}

impl PartialEq for ModelFingerprint {
    /// Compares exactly the fields the mux's own fingerprint compares
    /// (`PacketFingerprint`): the header flags, `afc`, PID, continuity
    /// counter, adaptation-field presence and kept signal flags. `has_pcr`
    /// is echo metadata, not an identity field (#5124: a PCR is a clock a
    /// conforming module may restamp, so the identity never covers it).
    fn eq(&self, other: &Self) -> bool {
        self.pusi == other.pusi
            && self.priority == other.priority
            && self.afc == other.afc
            && self.pid == other.pid
            && self.cc == other.cc
            && self.af_signals == other.af_signals
            && self.has_adaptation == other.has_adaptation
    }
}

impl Eq for ModelFingerprint {}

impl ModelFingerprint {
    fn of(packet: &[u8]) -> Self {
        let b1 = packet[1];
        let b2 = packet[2];
        let b3 = packet[3];
        let afc = (b3 >> 4) & 0x03;
        let pid = Pid::from_const(((u16::from(b1 & 0x1F)) << 8) | u16::from(b2));
        let has_adaptation = b3 & 0x30 != 0 && packet[4] != 0;
        let af_signals = if has_adaptation { packet[5] & 0xEA } else { 0 };
        let has_pcr = has_adaptation && packet[5] & 0x10 != 0 && packet[4] >= 7;
        Self {
            pusi: b1 & 0x40 != 0,
            priority: b1 & 0x20 != 0,
            afc,
            pid,
            cc: b3 & 0x0F,
            af_signals,
            has_adaptation,
            has_pcr,
        }
    }
}

#[derive(Default)]
struct SlotModel {
    /// The highest counter the stream issued (never decreases before a
    /// reset; at `COUNTER_MAX` the mux refuses further writes).
    issued: u64,
    in_flight: BTreeSet<u64>,
    /// Counters the non-conforming module **dropped** (item 5): the write
    /// is still owed by the mux (it stays in `in_flight`, the quarantine
    /// still holds it until the timeout or a loss report), but the module
    /// will never return a packet for it. The test steers its returned
    /// packets past these counters, so the mux sees a skipped counter
    /// (`Identity`) on the next read-back. Cleared when a release resets
    /// the stream, as the mux's stream state goes with it.
    dropped: BTreeSet<u64>,
    /// Delivered counters a read-back returned (a prefix of `1..=issued`, or
    /// `0..=seed` after the seeded drain position).
    delivered: BTreeSet<u64>,
    /// Lost counters reported outstanding, as the mux holds them: disjoint,
    /// non-adjacent runs ahead of the drain position, folded as `settle`
    /// folds them (invariant 6).
    lost: Vec<(u64, u64)>,
    /// The model's drain position: every counter `<= drained_through` was
    /// delivered or lost (it jumps over a lost run at the position, as
    /// `deliver_one`/`settle` do).
    drained_through: u64,
    /// Stale read-backs a timeout of a previous owner left on the slot PID
    /// (`finish`).
    stale_credit: u64,
    /// Stale units already consumed by read-backs.
    stale_used: u64,
    /// The `(src, pid)` whose quarantine timeout left the stale credit, while
    /// the slot PID still binds that owner (or is bound to none): cleared
    /// when another `(src, pid)` binds the slot PID (#5115). Mirrors
    /// `StreamState::stale_origin`; the model derives it from the public
    /// bindings, never from the mux.
    stale_owner: Option<(u8, Pid)>,
    /// The stream is at its counter maximum (`COUNTER_MAX`) and no write is
    /// possible until a quarantine release resets it (invariant 7).
    exhausted: bool,
    /// A `Seed` set this slot's stream to its counter maximum (the next
    /// write is refused until a quarantine release).
    seeded_drained: bool,
    /// The seeded stream's drain position is short of its maximum: its
    /// release comes from the timeout (the F-3 reset), not the drained
    /// watermark.
    timeout_on_release: bool,
    /// The stream was seeded at least once (a slot PID carries one stream
    /// for its whole run: a second seed would overwrite the accounting).
    seeded_ever: bool,
    /// The `(src, pid)` the slot PID was bound to when seeded. The seed
    /// describes the mux's stream for that slot PID only while the binding
    /// is still that key: the mux may reset the stream (a release) or hand
    /// the slot PID to another owner when the binding changes.
    seeded_owner: Option<(u8, Pid)>,
    /// Every counter `<= expired_through` belonged to an earlier stream
    /// this slot PID carried (a timeout's `finish` retired it): no longer
    /// issued by the current stream, so a loss of it is `StrayLoss`.
    expired_through: u64,
    /// The last quarantine release reset this stream (an exhausted stream
    /// is fresh again: the next write starts at 1; even a drained one).
    reset_on_release: bool,
    /// Caller-clock time at which the quarantine timeout falls due, while
    /// the slot PID is quarantined.
    quarantine_deadline: Option<Duration>,
    /// The watermark the mux stamped when it quarantined the slot PID: the
    /// stream's `issued` at that moment. Kept because a `Seed` after the
    /// quarantine moves the stream to the counter maximum while the
    /// quarantine's watermark stays the old `issued`; the drained test must
    /// use the stamped value, not the (seeded) `issued`.
    quarantine_watermark: Option<u64>,
    /// The `(src, pid)` whose selection quarantined the slot PID: the owner
    /// whose timeout leaves stale credit.
    quarantine_origin: Option<(u8, Pid)>,
    /// Per `(write counter, packet index)`: the packet fingerprint written
    /// for that packet (`#5123`, `#5124`), the model's own copy of the mux's
    /// record. A multi-packet emission (the synthesised CAT set) has one entry
    /// per packet, indexed in write order within the sequence. The read-back
    /// identity check compares the returned packet's fingerprint with it.
    written_fp: BTreeMap<(u64, u8), ModelFingerprint>,
    /// Per write counter: how many packets the emission had (`#5123`), so a
    /// multi-packet sequence's remaining packets are consumed one per
    /// read-back. Kept for the window like `written_fp` (the mux's
    /// `written_packet` reads the count from any surviving ring entry).
    written_count: BTreeMap<u64, u8>,
    /// The last `IDENTITY_WINDOW` written packets in write order (the mux's
    /// `recent` ring), so an aged-out packet's identity is unknown (#5124).
    written_ring: VecDeque<(u64, u8)>,
    /// How many packets of the next deliverable write sequence have been
    /// consumed by read-back so far (`#5123`, `#5124`).
    consumed_packets: u8,
    /// The packet count of the write sequence currently being consumed, once
    /// learnt from the ring: `0` when unknown (`#5124`).
    sequence_count: u8,
    /// The returned stream has seen a write through the mux (the identity
    /// check is constrained; a seeded stream never wrote).
    identity_started: bool,
}

/// What the model expects a read-back on a slot PID to be.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ReadBackExpect {
    /// A late packet of the slot PID's timed-out owner: the mux must report
    /// it stale and deliver it to no service (#5115).
    Stale,
    /// The next undelivered write of the slot PID's current owner, with the
    /// continuity counter the model returns for it.
    Current {
        /// The continuity counter the returned packet carries.
        cc: u8,
    },
    /// The returned continuity counter is not the written one: the mux
    /// reports an identity anomaly, advances nothing, delivers nothing
    /// (#5122).
    Identity {
        /// Expected counter.
        expected: u8,
        /// Returned counter.
        got: u8,
    },
    /// Nothing outstanding, but the stream issued writes: a read-back beyond
    /// what was issued, the module returning more packets than it was given
    /// (#5117). The mux must report it as an overcount, deliver it to no
    /// service, and not advance its drain (a quarantine stays held).
    Overcount,
    /// Nothing outstanding and nothing was ever issued on the slot PID.
    Undelivered,
}

/// One slot PID's snapshot taken before a read-back on the synthesised CAT
/// slot PID (`0x0001`): the CAT oracle asserts a CAT read-back changes none
/// of another slot PID's accounting, in the model or visible in the mux
/// (#5117).
struct CatOracleEntry {
    slot: Pid,
    drained_through: u64,
    stale_credit: u64,
    stale_used: u64,
    in_flight: usize,
    delivered: usize,
    quarantine_deadline: Option<Duration>,
    mux_quarantined: bool,
    mux_watermark: Option<Watermark>,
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
    /// Per selected key: the **raw bytes** of the latest PMT the host
    /// supplied and the mux accepted (invariant 5).
    pmt_raw: BTreeMap<(u8, u16), Vec<u8>>,
    /// The slot PID each `(src, pid)` is bound to, mirrored from the mux (a
    /// mapping fact): the write-route expectation and the `Seed` source.
    bound_slots: BTreeMap<(u8, Pid), Pid>,
    /// The EMM PID of each source's registered CAT, from the CAT the model
    /// itself supplied through `Op::SetCat` (`None`: an empty CAT, #5117).
    /// The model derives "this slot PID is a CAM-input (EMM) slot PID" from
    /// this and the mux's own slot PID map, never from comparing a slot PID
    /// to the EMM constant (the slot PID is allocated and can differ).
    cat_emms: BTreeMap<u8, Option<Pid>>,
    /// Every EMM PID the model has supplied in a CAT (from its own CAT
    /// variants): the "is this an EMM PID" test for a stale read-back whose
    /// timed-out owner's CAT has since changed (#5117).
    ever_emm_pids: BTreeSet<Pid>,
    /// Slot PIDs quarantined during the current step (a control call sweeps
    /// before its own mutations, so a freshly quarantined entry is not
    /// expected to be drained until a later sweep).
    fresh_quarantine: BTreeSet<Pid>,
    /// Timeouts that happened while a lost run was still pending.
    timeouts_with_lost: usize,
    /// The next continuity counter a source `(src, pid)` packet carries
    /// (`#5122`): the model generates it, the mux never invents one.
    source_cc: BTreeMap<(u8, Pid), u8>,
    /// The write number of each `(src, pid)` stream, for the packet kind.
    write_no: BTreeMap<(u8, Pid), usize>,
    /// The slot programme number the model holds per selected key (its own
    /// mirror of the mux's `slot_program_number`, a mapping fact observed at
    /// the selection's first commit and asserted to stay put). Used by the
    /// independent `ca_pmt` reference.
    slot_program: BTreeMap<(u8, u16), u16>,
    /// The model's own mirror of the slot PID map: `(source, source_pid) ->
    /// slot_pid` for the PIDs the model has seen bound (ES/ECM and EMM PIDs).
    /// The independent `ca_pmt` reference maps PIDs through this, not through
    /// `mux.slot_pid`, so a fault in the production mapping cannot be hidden
    /// by the oracle reading it back.
    slot_map: BTreeMap<(SourceId, Pid), Pid>,
    /// The module CAID filter the script configured (the model's own record):
    /// empty = unfiltered. Set once at the start of a run, asserted unchanged
    /// after every step.
    module_caids: Vec<u16>,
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
                    && (!s.in_flight.is_empty() || s.stale_credit > s.stale_used)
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

    /// Slot PIDs with stale credit outstanding.
    #[must_use]
    pub fn quarantined_with_stale(&self) -> Vec<Pid> {
        self.slots
            .iter()
            .filter(|(_, s)| s.stale_credit > s.stale_used)
            .map(|(&slot, _)| slot)
            .collect()
    }

    /// Quarantined slot PIDs whose quarantine the model considers drained
    /// (every counter up to the stamped watermark delivered or lost, so a
    /// sweep must release it). The guided generator polls one now and then
    /// so the drained release is exercised before its timeout elapses.
    #[must_use]
    pub fn drained_quarantines(&self) -> Vec<Pid> {
        self.slots
            .iter()
            .filter_map(|(&slot, s)| {
                (s.quarantine_deadline.is_some() && quarantine_should_release(self, slot, None).0)
                    .then_some(slot)
            })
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

    /// Quarantined slot PIDs with an exhausted stream whose release resets
    /// it (the F-3 recovery path): the state a `Seed` with `drained: false`
    /// leaves.
    #[must_use]
    pub fn quarantined_exhausted(&self) -> Vec<Pid> {
        self.slots
            .iter()
            .filter(|(_, s)| s.quarantine_deadline.is_some() && s.exhausted && !s.seeded_drained)
            .map(|(&slot, _)| slot)
            .collect()
    }

    /// Slot PIDs whose stream is bound (not quarantined) and still at its
    /// seeded counter maximum: a write there is refused (invariant 7).
    #[must_use]
    pub fn bound_exhausted(&self) -> Vec<Pid> {
        self.slots
            .iter()
            .filter(|(_, s)| s.quarantine_deadline.is_none() && s.exhausted)
            .map(|(&slot, _)| slot)
            .collect()
    }

    /// The `(src, pid)` bound to `slot`, if any.
    #[must_use]
    pub fn origin_of(&self, slot: Pid) -> Option<(u8, Pid)> {
        self.bound_slots
            .iter()
            .find(|&(_, &s)| s == slot)
            .map(|(&(src, pid), _)| (src, pid))
    }

    /// The slot PID `(src, pid)` is bound to, if the model knows one.
    #[must_use]
    pub fn slot_bound_to(&self, src: u8, pid: Pid) -> Option<Pid> {
        self.bound_slots.get(&(src, pid)).copied()
    }

    /// The selected keys with their latest PMT bytes.
    #[must_use]
    pub fn selected_keys(&self) -> Vec<(u8, u16)> {
        self.pmt_raw.keys().copied().collect()
    }

    /// Slot PIDs whose stream is bound (no quarantine) and has never been
    /// seeded: the generator seeds a bounded slice of these (a seed is
    /// permanent for the stream until one write and one release).
    #[must_use]
    pub fn plain_bound_slots(&self) -> Vec<Pid> {
        self.slots
            .iter()
            .filter(|(_, s)| s.quarantine_deadline.is_none() && !s.reset_on_release && !s.exhausted)
            .map(|(&slot, _)| slot)
            .collect()
    }
}

impl SlotModel {
    /// The mux's stream was reset to a fresh one (`reset_if_exhausted`): its
    /// identity record goes with it (`#5122`, `#5124`).
    fn clear_identity(&mut self) {
        self.identity_started = false;
        self.written_fp.clear();
        self.written_count.clear();
        self.written_ring.clear();
        self.consumed_packets = 0;
        self.sequence_count = 0;
    }

    /// The mux reset an exhausted stream to a fresh one (`reset_if_exhausted`
    /// on a quarantine release or a reclaim): the model's stream accounting
    /// starts over now (issued 0, nothing in flight, no loss runs), and the
    /// next write starts at counter 1 (`reset_on_release` also tells the
    /// end-of-step check the mux's `issued` reads 0).
    fn reset_exhausted_stream(&mut self) {
        self.reset_on_release = true;
        self.exhausted = false;
        self.seeded_drained = false;
        self.timeout_on_release = false;
        self.issued = 0;
        self.drained_through = 0;
        self.delivered.clear();
        self.lost.clear();
        self.in_flight.clear();
        self.dropped.clear();
        self.quarantine_watermark = None;
        self.clear_identity();
    }

    /// The number of counters in `lost`.
    fn lost_count(&self) -> u64 {
        self.lost
            .iter()
            .map(|&(a, b)| b.saturating_sub(a).saturating_add(1))
            .fold(0u64, u64::saturating_add)
    }

    /// Whether `counter` is in a stored loss run.
    fn is_lost(&self, counter: u64) -> bool {
        self.lost.iter().any(|&(a, b)| a <= counter && counter <= b)
    }
}

impl Model {
    fn slot(&mut self, slot: Pid) -> &mut SlotModel {
        self.slots.entry(slot).or_default()
    }

    /// The source's EMM PID as the model registered it (its CAT, #5117).
    fn source_emm(&self, src: u8) -> Option<Pid> {
        self.cat_emms.get(&src).copied().flatten()
    }

    /// Whether `pid` is a source's EMM PID (from the model's own record of
    /// the CAT it supplied).
    fn is_emm_pid(&self, pid: Pid) -> bool {
        self.cat_emms.iter().any(|(_, emm)| *emm == Some(pid))
    }

    /// Whether slot PID `slot` currently carries a CAM-input PID (an EMM PID
    /// of the source bound to it, or the synthesised CAT `0x0001`): derived
    /// from the mux's slot PID map (a mapping fact) and the model's own CAT
    /// records, not from comparing `slot` to the EMM constant (#5117).
    fn is_cam_input_slot(&self, mux: &CiSlotMux, slot: Pid) -> bool {
        slot == mpeg_ts::pid::well_known::CAT
            || mux.inverse_pid(slot).is_some_and(|(source, pid)| {
                (0..SOURCES).any(|src| src_of(src) == source && self.source_emm(src) == Some(pid))
            })
    }

    fn in_flight(&self, slot: Pid) -> usize {
        self.slots.get(&slot).map_or(0, |s| s.in_flight.len())
    }

    /// The continuity counter the next packet written on source stream
    /// `(src, pid)` carries, and advance the model's source counter
    /// (`#5122`): a conforming source increments per payload packet modulo
    /// 16. The packet the mux writes has this counter; the identity check
    /// compares each read-back with it.
    fn stream_cc(&mut self, src: u8, pid: Pid) -> u8 {
        let cc = self.source_cc.entry((src, pid)).or_insert(0u8);
        let current = *cc;
        *cc = (*cc + 1) & 0x0F;
        current
    }

    /// The continuity counter the next written packet of `(src, pid)`
    /// carries, for a write of `kind`: a normal payload packet increments;
    /// a no-payload packet (`'10'`) reuses the counter and does not
    /// increment; a packet with `discontinuity_indicator` carries the
    /// current counter and leaves the next unconstrained (the model picks an
    /// arbitrary one).
    /// The running write number of `(src, pid)` (a counter of writes to that
    /// source PID), used to pick a conforming packet kind (`#5122`).
    fn next_write_no(&mut self, src: u8, pid: Pid) -> usize {
        let n = self.write_no.entry((src, pid)).or_insert(0);
        *n += 1;
        *n
    }

    fn stream_cc_kind(&mut self, src: u8, pid: Pid, kind: u8) -> u8 {
        let cc = self.source_cc.entry((src, pid)).or_insert(0u8);
        let current = *cc;
        match kind {
            0 => {}                                    // no payload: counter does not increment
            1 => *cc = current.wrapping_add(5) & 0x0F, // discontinuity: next unconstrained
            _ => *cc = (*cc + 1) & 0x0F,
        }
        current
    }

    /// Record a write the mux performed: `seq` on `(src, pid)`.
    fn write(&mut self, seq: PacketSeq, src: u8, pid: Pid, packet: &[u8]) {
        let slot = seq.slot_pid();
        let c = seq.counter();
        let s = self.slot(slot);
        // A quarantine release that reset the stream (drained or timed out)
        // leaves a fresh one: the counter restarts at 1. An exhausted stream
        // whose release was the drained watermark never reached that point
        // (a write was refused while bound), so the reset is taken on the
        // first write the stream serves.
        let expected = if s.reset_on_release {
            s.reset_on_release = false;
            // The mux reset the stream to a fresh one on the release: its
            // state (issued, drain position, delivery set) starts over. The
            // stale credit belongs to the slot PID and is kept.
            s.issued = 0;
            s.drained_through = 0;
            s.delivered.clear();
            s.lost.clear();
            s.in_flight.clear();
            s.dropped.clear();
            1
        } else {
            s.issued.saturating_add(1)
        };
        assert_eq!(
            c, expected,
            "model: the counter for slot PID {slot} must advance by one (expected {expected}, \
             got {c})"
        );
        s.issued = c;
        s.in_flight.insert(c);
        // The read-back identity expectation of every packet this write
        // emitted (#5123, #5124): its fingerprint (header flags, PID,
        // continuity counter, adaptation-field presence and kept signals).
        // A single-packet write has one; a multi-packet emission (the
        // synthesised CAT set) has one entry per packet, indexed in write
        // order within the sequence. The ring holds the last
        // `IDENTITY_WINDOW` written packets (not sequences): a packet aged
        // out of it has an unknown identity, not a mismatched one (#5124).
        let packets = packet.len() / TS_PACKET_SIZE;
        let count = u8::try_from(packets).unwrap_or(u8::MAX).max(1);
        s.written_count.insert(c, count);

        for (index, pkt) in packet.chunks_exact(TS_PACKET_SIZE).enumerate() {
            let index = u8::try_from(index).unwrap_or(u8::MAX);
            s.written_fp.insert((c, index), ModelFingerprint::of(pkt));
            s.written_ring.push_back((c, index));
            if s.written_ring.len() > IDENTITY_WINDOW
                && let Some(aged) = s.written_ring.pop_front()
            {
                s.written_fp.remove(&aged);
            }
        }
        // A sequence with no surviving ring entry at all loses its count too.
        s.written_count
            .retain(|&seq, _| s.written_ring.iter().any(|&(c, _)| c == seq));
        s.identity_started = true;
        self.pending.entry((src, pid)).or_default().push_back(seq);
    }

    /// A read-back on `slot`: a stale read-back (credit left by a timeout)
    /// is consumed first, then the drain position advances by one counter,
    /// stepping over a lost run at the position, never beyond `issued`: the
    /// counters `drained_through+1..` not in a run are the non-lost
    /// outstanding ones.
    /// What a read-back on `slot` was in the model: stale (the slot PID's
    /// timed-out owner is still owed read-backs), current (it answered the
    /// next undelivered write of the slot PID's current owner) or undelivered
    /// (nothing outstanding).
    /// The next sequence a current-owner read-back on `slot` would deliver
    /// (stepping over a lost run at the drain position), without advancing
    /// anything: the sequence whose written counter the identity check
    /// compares a returned packet against (#5122).
    fn next_deliverable(&self, slot: Pid) -> Option<u64> {
        let s = self.slots.get(&slot)?;
        if s.drained_through >= s.issued {
            return None;
        }
        let mut next = s.drained_through.saturating_add(1);
        if let Some(&(a, b)) = s.lost.first()
            && a <= next
        {
            next = b.saturating_add(1);
        }
        Some(next.min(s.issued))
    }

    /// The sequence the **module** returns next on `slot`: [`next_deliverable`]
    /// stepping past any counter the non-conforming module dropped (item 5).
    /// The mux's own next deliverable is unchanged (it still expects the
    /// dropped counter), so a read-back carrying this packet is a skipped
    /// counter the mux must report as an identity anomaly.
    fn next_returnable(&self, slot: Pid) -> Option<u64> {
        let s = self.slots.get(&slot)?;
        let mut seq = self.next_deliverable(slot)?;
        while s.dropped.contains(&seq) && seq < s.issued {
            seq += 1;
        }
        Some(seq)
    }

    /// The fingerprint written for the packet at `index` of sequence `seq`
    /// on `slot`, from the model's own write record (`#5123`, `#5124`).
    /// `None` when the stream never wrote through the mux (seeded) or the
    /// packet fell out of the window. Mirrors the mux's `written_packet`.
    fn written_packet(
        &self,
        slot: Pid,
        seq: u64,
        index: u8,
    ) -> Option<(u8, Option<ModelFingerprint>)> {
        let s = self.slots.get(&slot)?;
        let count = s.written_count.get(&seq).copied()?;
        Some((count, s.written_fp.get(&(seq, index)).copied()))
    }

    /// The model's verdict for a read-back on `slot` whose returned packet
    /// carried continuity counter `got` (#5115, #5117, #5122): stale credit
    /// is consumed first; then the next deliverable
    /// write of the stream is checked against the model's own written
    /// counters (the identity check), and only a faithful return advances
    /// the drain.
    fn read_back(
        &mut self,
        slot: Pid,
        got: ModelFingerprint,
    ) -> (ReadBackExpect, Option<(u8, Pid)>) {
        let Some(s) = self.slots.get_mut(&slot) else {
            return (ReadBackExpect::Undelivered, None);
        };
        if s.stale_credit > s.stale_used {
            let origin = s.stale_owner;
            s.stale_used += 1;
            if s.stale_used == s.stale_credit {
                s.stale_owner = None;
            }
            return (ReadBackExpect::Stale, origin);
        }
        // Nothing deliverable (`drained_through >= issued`): the slot PID's
        // stream has issued writes -> a read-back beyond them is the module
        // returning more packets than it was given (`Overcount`); a stream
        // that issued nothing (fresh, or reset to a fresh one on a release,
        // whose model `issued` is already 0) -> `Undelivered`. Derived from
        // the model's own `issued`, not from the implementation's
        // `reset_on_release` marker (item 5).
        if s.drained_through >= s.issued {
            let expect = if s.issued > 0 {
                ReadBackExpect::Overcount
            } else {
                ReadBackExpect::Undelivered
            };
            return (expect, None);
        }
        // The next deliverable sequence: step over a loss run only when the
        // read-back is faithful -- an anomaly advances nothing, so the run
        // stays pending until a faithful return lands on it.
        let mut next = s.drained_through.saturating_add(1);
        let mut fold_lost = false;
        if let Some(&(a, b)) = s.lost.first()
            && a <= next
        {
            assert_eq!(
                a, next,
                "model: loss run {a}..={b} not folded at position {next}"
            );
            next = b.saturating_add(1);
            fold_lost = true;
        }
        let target = next.min(s.issued);

        // A stream the mux never saw written (seeded, or reset to a fresh
        // stream) has no identity: the mux accepts any returned packet as
        // faithful, and so does the model.
        if !s.identity_started {
            if fold_lost {
                s.lost.remove(0);
            }
            s.drained_through = target;
            s.in_flight.remove(&target);
            s.delivered.insert(target);
            return (ReadBackExpect::Current { cc: got.cc }, None);
        }
        // The packet of the sequence this read-back answers (#5123, #5124):
        // a single-packet write has index 0; a multi-packet emission is
        // consumed one packet per read-back, in order. The count is the
        // sequence's, remembered once learnt from the ring (entries of one
        // sequence age out one at a time); an unknown count is 1.
        let index = s.consumed_packets;
        let known_count = s.written_count.get(&target).copied();
        if index == 0 || s.sequence_count == 0 {
            s.sequence_count = known_count.unwrap_or(0);
        }
        let count = if s.sequence_count != 0 {
            s.sequence_count
        } else {
            1
        };
        // The written fingerprint for the packet the read-back would deliver:
        // the model's own write record, or none when the packet fell out of
        // the identity window (unknown, like the mux -- not a mismatch).
        let expected = s.written_fp.get(&(target, index)).copied();
        let faithful = match expected {
            Some(expected) => got == expected,
            None => true,
        };
        if !faithful {
            return (
                ReadBackExpect::Identity {
                    expected: expected.map_or(0, |e| e.cc),
                    got: got.cc,
                },
                None,
            );
        }
        if index.saturating_add(1) >= count {
            if fold_lost {
                s.lost.remove(0);
            }
            s.consumed_packets = 0;
            s.sequence_count = 0;
            s.drained_through = target;
            s.in_flight.remove(&target);
            s.delivered.insert(target);
        } else {
            s.consumed_packets = index.saturating_add(1);
        }
        (ReadBackExpect::Current { cc: got.cc }, None)
    }

    /// A loss reported for `seq`. `Ok(true)` when recorded, `Err` when the
    /// mux must refuse it (`StrayLoss`), `Ok(false)` for a late report of an
    /// already-delivered counter (a no-op).
    fn lose(&mut self, seq: PacketSeq, src: u8, pid: Pid) -> Result<bool, String> {
        let slot = seq.slot_pid();
        let c = seq.counter();
        let Some(s) = self.slots.get_mut(&slot) else {
            return Err(format!("loss of {seq:?}: no stream on slot PID {slot}"));
        };
        if c == 0 || c > s.issued {
            return Err(format!(
                "loss of counter {c} on slot PID {slot}: not issued (issued {})",
                s.issued
            ));
        }
        if s.is_lost(c) {
            return Err(format!(
                "loss of counter {c} on slot PID {slot}: already a pending loss"
            ));
        }
        if c <= s.drained_through || s.delivered.contains(&c) {
            // A late report of a delivered counter: accepted, a no-op.
            return Ok(false);
        }
        // Outstanding: it moves from in_flight into a lost run.
        s.in_flight.remove(&c);
        // The mux clamps the run to `delivered + 1` (the folded drain
        // position); a counter at or below the drain position is settled.
        let mut start = s.drained_through.saturating_add(1);
        if start > c {
            return Ok(true);
        }
        if start < c {
            start = c;
        }
        let mut end = c;
        // A counter reported lost while a earlier run is adjacent is merged.
        let s = self.slots.get_mut(&slot).unwrap_or_else(|| unreachable!());
        let _ = &mut end;
        let mut merged = (start, end);
        s.lost.push(merged);
        s.lost.sort_unstable();
        let mut out: Vec<(u64, u64)> = Vec::with_capacity(s.lost.len());
        for &(a, b) in &s.lost {
            if let Some(last) = out.last_mut()
                && a <= last.1.saturating_add(1)
            {
                last.1 = last.1.max(b);
                continue;
            }
            out.push((a, b));
        }
        s.lost = out;
        let _ = &mut merged;
        // `settle`: fold the head run when it starts right at the drain
        // position.
        while let Some(&(a, b)) = s.lost.first() {
            if a <= s.drained_through.saturating_add(1) {
                s.lost.remove(0);
                s.drained_through = s.drained_through.max(b);
                s.consumed_packets = 0;
                s.sequence_count = 0;
            } else {
                break;
            }
        }
        self.pending_entry_remove(src, pid, seq);
        Ok(true)
    }

    fn pending_entry_remove(&mut self, src: u8, pid: Pid, seq: PacketSeq) {
        if let Some(list) = self.pending.get_mut(&(src, pid))
            && let Some(pos) = list.iter().position(|s| *s == seq)
        {
            list.remove(pos);
        }
    }

    fn quarantine(&mut self, slot: Pid, origin: (u8, Pid), deadline: Duration) {
        let s = self.slot(slot);
        s.quarantine_deadline = Some(deadline);
        s.quarantine_watermark = Some(s.issued);
        s.quarantine_origin = Some(origin);
        self.fresh_quarantine.insert(slot);
    }

    /// A quarantine release of `slot` at `now`: either the drained
    /// watermark or the timeout. It reconciles the drain position, moves the
    /// outstanding counters to stale credit on a timeout, resets an
    /// exhausted stream, and drops a release that only set the reset.
    fn release(&mut self, slot: Pid, timed_out: bool) -> Result<(), String> {
        let Some(s) = self.slots.get_mut(&slot) else {
            return Ok(());
        };
        s.quarantine_deadline = None;
        let watermark = s.quarantine_watermark.unwrap_or(s.issued);
        // A seeded exhausted stream is released by the path its stamped
        // watermark leaves deterministic: the drained watermark releases it
        // when the drain position reaches the watermark (the max seed set
        // the position at the maximum; a seed over an already-quarantined
        // slot PID keeps the quarantine's old watermark, so the drained
        // position of the max seed reaches it while the drained seed's 0 does
        // not), otherwise the timeout.
        let expected_drained = {
            if watermark == 0 || s.drained_through >= watermark {
                true
            } else {
                let mut covered = s.drained_through;
                let mut ok = false;
                for &(a, b) in &s.lost {
                    if a > covered.saturating_add(1) {
                        break;
                    }
                    covered = covered.max(b);
                    if covered >= watermark {
                        ok = true;
                        break;
                    }
                }
                ok
            }
        };
        if s.exhausted && expected_drained == timed_out {
            return Err(format!(
                "slot PID {slot}: release came from {} but the seeded exhausted stream's \
                 drain position {} its watermark (seeded issued {}, watermark {watermark}, \
                 drained {})",
                if timed_out {
                    "the timeout"
                } else {
                    "the drained watermark"
                },
                if expected_drained {
                    "reaches"
                } else {
                    "is short of"
                },
                s.issued,
                s.drained_through
            ));
        }
        s.quarantine_watermark = None;
        if timed_out || !s.exhausted {
            s.seeded_drained = false;
            s.timeout_on_release = false;
        }
        if timed_out {
            // `finish`: the counters still outstanding become stale credit.
            // An exhausted stream's drain position is virtual (a jump over
            // the 48-bit space): `finish` adds the whole counter range to
            // `stale`, so the model counts the whole range as stale credit
            // too (the stale credit belongs to the slot PID and survives the
            // reset that follows).
            let outstanding = if s.exhausted {
                s.issued
            } else {
                s.issued
                    .saturating_sub(s.drained_through)
                    .saturating_sub(s.lost_count())
            };
            s.expired_through = s.expired_through.max(s.issued);
            if outstanding > 0 && s.stale_owner.is_none() {
                s.stale_owner = s.quarantine_origin;
            }
            s.stale_credit = s.stale_credit.saturating_add(outstanding);
            s.drained_through = s.issued;
            s.lost.clear();
            // The timed-out owner will never deliver these counters: they
            // are no longer in flight (the stale units below account for
            // the packets that may still arrive from it).
            s.in_flight.clear();
            // `reset_if_exhausted` on the timeout branch: the exhausted
            // stream is reset to a fresh one (issued 0 in the mux; the
            // model's next write starts at counter 1).
            if s.exhausted {
                // `reset_if_exhausted` replaces the whole `StreamState`
                // (`*self = Self::default()`): the stale credit just added
                // is cleared with it.
                s.reset_exhausted_stream();
                s.stale_credit = 0;
                s.stale_used = 0;
            }
        } else if s.exhausted {
            // `reset_if_exhausted` on the drained branch: the exhausted
            // stream is reset to a fresh one likewise.
            s.reset_exhausted_stream();
            s.stale_credit = 0;
            s.stale_used = 0;
        }
        Ok(())
    }

    /// A slot PID is no longer quarantined in the mux (drained, timed out or
    /// reclaimed).
    fn quarantine_gone(&mut self, slot: Pid) -> Result<(), String> {
        let Some(s) = self.slots.get_mut(&slot) else {
            return Ok(());
        };
        s.quarantine_deadline = None;
        s.quarantine_watermark = None;
        // A reclaim takes the quarantine entry out (its watermark, the
        // counter maximum of an exhausted stream, did not drain) and resets
        // an exhausted stream with it (`SharedDrain::reclaim_pid`), so the
        // next write on the slot PID starts a fresh stream at counter 1 --
        // the same reset a release performs.
        if s.exhausted {
            s.reset_exhausted_stream();
            s.stale_credit = s.stale_credit.max(s.stale_used);
        }
        Ok(())
    }

    fn quarantined(&self, slot: Pid) -> bool {
        self.slots
            .get(&slot)
            .is_some_and(|s| s.quarantine_deadline.is_some())
    }

    fn live_slots(&self) -> Vec<Pid> {
        self.slots
            .iter()
            .filter(|(_, s)| !s.in_flight.is_empty() || s.stale_credit > s.stale_used)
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
    /// Writes of the CAM's own input (the synthesised CAT, EMM PIDs):
    /// tracked like any other slot PID and read back, never delivered.
    pub cam_input_writes: usize,
    pub read_backs: usize,
    pub read_backs_live: usize,
    pub read_backs_quarantined: usize,
    pub stale_read_backs: usize,
    /// Read-backs on the CAM-input slot PIDs (the synthesised CAT `0x0001`
    /// and EMM slot PIDs): the model read them back like any other (#5115).
    pub cam_input_read_backs: usize,
    /// Stale read-backs (late packets of a timed-out owner) on an EMM slot PID.
    pub emm_stale_read_backs: usize,
    /// Read-backs on the synthesised CAT slot PID (`0x0001`, #5117): each one
    /// is held to the oracle "never delivered, never counted".
    pub cat_read_backs: usize,
    /// Stale read-backs that arrived while the slot PID's current owner held
    /// a quarantine (#5117): the stale packet left that quarantine alone.
    pub stale_quarantined_read_backs: usize,
    pub seeds: usize,
    /// A `Seed` issued on a slot PID that had packets in flight (item 4).
    pub seeds_in_flight: usize,
    /// A `Seed` issued on a slot PID that was quarantined (item 4).
    pub seeds_quarantined: usize,
    /// A `Seed` issued on a slot PID the model had already seeded (item 4).
    pub seeds_again: usize,
    /// A `Seed` issued on a slot PID whose issued counter was past its drain
    /// position (`issued > drained`) (item 4).
    pub seeds_issued_gt_drained: usize,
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
    pub exhausted_writes: usize,
    pub exhaustion_recoveries: usize,
    /// Non-conforming module returns (#5117): a duplicate (or inserted)
    /// read-back beyond what the slot PID was issued.
    pub duplicates: usize,
    /// A dropped packet: an outstanding write the module never returned.
    pub drops: usize,
    /// Conforming no-payload writes (`adaptation_field_control` `'10'`,
    /// the counter does not increment, #5122).
    pub no_payload_writes: usize,
    /// Conforming writes that signal `discontinuity_indicator` (the next
    /// counter is unconstrained, #5122).
    pub discontinuity_writes: usize,
    /// Conforming writes whose adaptation field carries a PCR (a conforming
    /// module may restamp the clock, #5124).
    pub pcr_writes: usize,
    /// An identity anomaly read-back: the returned continuity counter was
    /// not the written one (#5122) -- a duplicate or a drop.
    pub identity_anomalies: usize,
}

fn src_of(s: u8) -> SourceId {
    SourceId::new(u16::from(s) + 1)
}
fn source_of(s: u8) -> SourceId {
    src_of(s)
}
fn holder_of(h: u8) -> HolderId {
    HolderId::new(u64::from(h))
}

/// The slot PID a `(src, pid)` is bound to right now, from the mux's own map
/// (a mapping fact, not a drain fact).
fn slot_of(mux: &CiSlotMux, src: u8, pid: Pid) -> Option<Pid> {
    mux.slot_pid(src_of(src), pid)
}

/// Resolve a `SlotPick` (for a read-back or a non-conforming module return,
/// #5117) to a slot PID the model tracks.
fn pick_slot(model: &Model, pick: SlotPick, step: usize) -> Pid {
    let live = model.live_slots();
    let quarantined = model.quarantined_slots();
    let mut bound: Vec<Pid> = model.bound_slots.values().copied().collect();
    bound.sort_unstable();
    bound.dedup();
    let stale = model.quarantined_with_stale();
    match pick {
        SlotPick::Live => live.first().copied(),
        SlotPick::LiveNext => live.get(1).or_else(|| live.first()).copied(),
        SlotPick::Quarantined => quarantined.first().copied(),
        SlotPick::Bound => bound.first().copied(),
        SlotPick::Stale => stale.first().copied(),
        SlotPick::Unknown => None,
    }
    .unwrap_or_else(|| Pid::from_const(0x1F00 + u16::from(step as u8 % 0x0E)))
}

/// The selection PIDs a service of `(src, variant)` owns.
fn service_pids(variant: u8) -> [Pid; 3] {
    [VIDEO, audio_of(variant), ECM]
}

/// Every PID any service of `src` may be bound to before a step: the ES /
/// ECM PIDs of its services plus the EMM PID of the CAT the model supplied
/// for that source (from the model's own record, not from the EMM constant).
fn bound_before(mux: &CiSlotMux, model: &Model, src: u8) -> Vec<(Pid, Pid)> {
    let mut out: Vec<(Pid, Pid)> = ANY_PIDS
        .into_iter()
        .filter_map(|p| slot_of(mux, src, p).map(|s| (p, s)))
        .collect();
    if let Some(p) = model.source_emm(src)
        && let Some(s) = slot_of(mux, src, p)
    {
        out.push((p, s));
    }
    out
}

/// Mirror the mux's bound slot PIDs into the model (a mapping fact).
fn refresh_bound(mux: &CiSlotMux, model: &mut Model) {
    model.bound_slots.clear();
    model.slot_map.clear();
    for src in 0..SOURCES {
        let emm_pids: Vec<Pid> = model.source_emm(src).into_iter().collect();
        for p in ANY_PIDS.into_iter().chain(emm_pids) {
            if let Some(slot) = slot_of(mux, src, p) {
                model.bound_slots.insert((src, p), slot);
                model.slot_map.insert((src_of(src), p), slot);
            }
        }
    }
    // The slot programme number of each selected key is a mapping fact the
    // model observes once the selection exists and then asserts is unchanged
    // (a key's slot programme number never moves while selected). A key that
    // leaves the selection takes its record with it.
    model
        .slot_program
        .retain(|key, _| model.pmt_raw.contains_key(key));
    for &(src, prog) in model.pmt_raw.keys() {
        if let Some(n) = slot_program_of(mux, src, prog) {
            let prev = model.slot_program.insert((src, prog), n);
            assert!(
                prev.is_none_or(|p| p == n),
                "slot programme number for ({src}, {prog}) moved while selected \
                 ({prev:?} -> {n})"
            );
        }
    }
    // A slot PID bound to a different `(src, pid)` than the owner whose
    // timeout left its stale credit: the late packets now belong to no
    // current owner (`ReadBack::Stale { origin: None }`, #5115).
    for (&(src, p), &slot) in &model.bound_slots {
        if let Some(s) = model.slots.get_mut(&slot)
            && s.stale_owner.is_some_and(|owner| owner != (src, p))
        {
            s.stale_owner = None;
        }
    }
    // A seeded stream is tracked through a rebind, not dropped (#5117): a
    // release that resets an exhausted stream leaves the model's record with
    // `reset_on_release` set (its `stream_issued` expectation is 0, which the
    // mux's fresh stream matches, and the next write on the slot PID --
    // whoever it is bound to -- must start at counter 1, as
    // `Model::write` asserts). The model keeps the record and keeps checking
    // it, so a mux that did not reset the stream is caught even when the
    // binding moved to another owner.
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
            // ES, ECM, EMM: every slot PID is tracked and quarantined the
            // same way (#5115: the CI interface is a loop-through). The EMM
            // PIDs are the ones the model supplied through its CATs.
            assert!(
                ANY_PIDS.contains(&p) || model.is_emm_pid(p),
                "unexpected PID {p:?} in the binding set"
            );
            model.quarantine(slot, (src, p), now + Duration::from_secs(TIMEOUT_SECS));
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

/// The slot programme number of `(src, prog)`, if selected (a mapping fact the
/// model compares its own `slot_program` record against).
fn slot_program_of(mux: &CiSlotMux, src: u8, prog: u16) -> Option<u16> {
    let key = ServiceKey::new(src_of(src), ProgramNumber::new(prog));
    mux.slot_program_number(key).map(|n| n.value())
}

/// The `ca_pmt` APDU tag, ETSI EN 50221 §8.4.3.4 (24-bit `ca_pmt_tag`).
const CA_PMT_TAG: [u8; 3] = [0x9F, 0x80, 0x32];
/// `CA_descriptor` tag, ISO/IEC 13818-1 §2.6.16.
const CA_DESCRIPTOR_TAG: u8 = 0x09;
/// The `reserved(3)` fill ahead of `CA_PID` in a `CA_descriptor` (all ones).
const CA_PID_RESERVED_FILL: u8 = 0xE0;
/// The `reserved(2)` fill above `version_number` in a `ca_pmt` (all ones).
const CA_PMT_VERSION_RESERVED_FILL: u8 = 0xC0;
/// The `reserved(4)` fill ahead of `program_info_length` (all ones).
const CA_PMT_LENGTH_RESERVED_FILL: u8 = 0xF0;
/// The `reserved(3)` fill ahead of a CA descriptor's `CA_PID` (all ones).
const CA_DESC_PID_RESERVED_FILL: u8 = 0xE0;

/// Encode one `CA_descriptor()` (ISO/IEC 13818-1 §2.6.16): tag `0x09`,
/// length, 16-bit `CA_system_id`, 3-bit reserved (ones) + 13-bit `CA_PID`.
/// Body-independent of the production `CaDescriptor` serializer: the test's
/// own writer of the wire shape.
fn encode_ca_descriptor(ca_system_id: u16, ca_pid: Pid) -> Vec<u8> {
    let mut out = Vec::with_capacity(6);
    out.push(CA_DESCRIPTOR_TAG);
    out.push(4);
    out.extend_from_slice(&ca_system_id.to_be_bytes());
    out.push(CA_DESC_PID_RESERVED_FILL | (((ca_pid.value() >> 8) as u8) & 0x1F));
    out.push((ca_pid.value() & 0xFF) as u8);
    out
}

/// A `ca_pmt` descriptor loop built from the PMT's own descriptor loop: keep
/// only the `CA_descriptor()` entries (tag `0x09`), each with its `CA_PID`
/// remapped through `map_pid`. Every other descriptor is dropped (EN 50221
/// §8.4.3.4: only CA_descriptors survive the projection). The `CA_system_id`
/// filter applies to the `module_caids` set the model's mux was configured
/// with (the model's own record, empty = unfiltered), NOT read back from the
/// mux.
fn project_ca_loop(loop_raw: &[u8], module_caids: &[u16], map_pid: &dyn Fn(Pid) -> Pid) -> Vec<u8> {
    let mut out = Vec::new();
    let mut i = 0usize;
    while i + 2 <= loop_raw.len() {
        let tag = loop_raw[i];
        let len = usize::from(loop_raw[i + 1]);
        let body_start = i + 2;
        let body_end = body_start + len;
        if body_end > loop_raw.len() {
            break;
        }
        i = body_end;
        if tag != CA_DESCRIPTOR_TAG || len < 4 {
            continue;
        }
        let body = &loop_raw[body_start..body_end];
        let ca_system_id = u16::from_be_bytes([body[0], body[1]]);
        if !module_caids.is_empty() && !module_caids.contains(&ca_system_id) {
            continue;
        }
        let pid = Pid::from_const((u16::from(body[2] & 0x1F) << 8) | u16::from(body[3]));
        let mapped = map_pid(pid);
        let mut desc = encode_ca_descriptor(ca_system_id, mapped);
        // Preserve any private data after the 4-byte CA_descriptor body.
        if len > 4 {
            desc[1] = u8::try_from(4 + (len - 4)).unwrap_or(u8::MAX);
            desc.extend_from_slice(&body[4..]);
        }
        out.extend_from_slice(&desc);
    }
    out
}

/// Write an EN 50221 `ca_pmt` APDU (Table 25) by hand from its fields, with
/// the descriptor loops already projected: `list_management(1)`,
/// `program_number(2)`, reserved(2)/version(5)/current_next(1),
/// reserved(4)/program_info_length(12), and when `program_info_length != 0`
/// the `ca_pmt_cmd_id` byte followed by the programme CA loop, then per stream
/// `stream_type(1)`, reserved(3)/elementary_PID(13),
/// reserved(4)/ES_info_length(12), and when `ES_info_length != 0` the
/// `ca_pmt_cmd_id` byte followed by the ES CA loop. `length_field` uses the
/// minimal one-byte form for a body shorter than 128 bytes, else the
/// two-byte `0x81` form; a `ca_pmt` this model builds is far below 256 bytes
/// (a 6-byte programme CA + two 6-byte ES CA + two 8-byte ES prefixes).
fn encode_ca_pmt(
    list_management: CaPmtListManagement,
    program_number: u16,
    version_number: u8,
    current_next_indicator: bool,
    cmd_id: CaPmtCmdId,
    program_ca: &[u8],
    streams: &[(u8, Pid, Vec<u8>)],
) -> Vec<u8> {
    let mut body = Vec::new();
    body.push(list_management.to_u8());
    body.extend_from_slice(&program_number.to_be_bytes());
    body.push(
        CA_PMT_VERSION_RESERVED_FILL
            | ((version_number & 0x1F) << 1)
            | u8::from(current_next_indicator),
    );
    let program_info_len = if program_ca.is_empty() {
        0
    } else {
        1 + program_ca.len()
    };
    body.push(CA_PMT_LENGTH_RESERVED_FILL | ((program_info_len >> 8) as u8 & 0x0F));
    body.push((program_info_len & 0xFF) as u8);
    if program_info_len != 0 {
        body.push(cmd_id.to_u8());
        body.extend_from_slice(program_ca);
    }
    for (stream_type, elementary_pid, es_ca) in streams {
        body.push(*stream_type);
        body.push(CA_PID_RESERVED_FILL | (((elementary_pid.value() >> 8) as u8) & 0x1F));
        body.push((elementary_pid.value() & 0xFF) as u8);
        let es_info_len = if es_ca.is_empty() { 0 } else { 1 + es_ca.len() };
        body.push(CA_PMT_LENGTH_RESERVED_FILL | ((es_info_len >> 8) as u8 & 0x0F));
        body.push((es_info_len & 0xFF) as u8);
        if es_info_len != 0 {
            body.push(cmd_id.to_u8());
            body.extend_from_slice(es_ca);
        }
    }
    let mut out = Vec::new();
    out.extend_from_slice(&CA_PMT_TAG);
    // `length_field()` (EN 50221 §7 Table 1, minimal form): a single byte when
    // the body fits below 0x80, else `0x81 <len>` for 0x80..=0xFF, else
    // `0x82 <hi> <lo>`.
    if body.len() < 0x80 {
        out.push(body.len() as u8);
    } else if body.len() <= 0xFF {
        out.push(0x81);
        out.push(body.len() as u8);
    } else {
        out.push(0x82);
        out.push((body.len() >> 8) as u8);
        out.push((body.len() & 0xFF) as u8);
    }
    out.extend_from_slice(&body);
    out
}

/// The reference `ca_pmt` for `key` built **independently** from the model's
/// own state: the model's latest PMT bytes for the key, the slot programme
/// number the model tracks, the model's own slot PID map, and the model's own
/// record of the module's CAID filter (`Model::module_caids`, the set the
/// script configured). Nothing here calls the production
/// `build_ca_pmt`/`build_ca_pmt_for_caids`/`rewrite_ca_loop`/`MappedPmt` — a
/// fault in the production `ca_pmt` projection is invisible to the production
/// code and shows up only here, in the model's separate expectation.
fn reference_ca_pmt(
    model: &Model,
    key: (u8, u16),
    pmt_raw: &[u8],
    list_management: CaPmtListManagement,
    cmd_id: CaPmtCmdId,
) -> Option<Vec<u8>> {
    let slot_number = model.slot_program.get(&key).copied()?;
    let pmt = PmtSection::parse(pmt_raw).ok()?;
    let source = src_of(key.0);
    let map_pid = |pid: Pid| model.slot_map.get(&(source, pid)).copied().unwrap_or(pid);
    let program_ca = project_ca_loop(pmt.program_info.raw(), &model.module_caids, &map_pid);
    let streams: Vec<(u8, Pid, Vec<u8>)> = pmt
        .streams
        .iter()
        .map(|s| {
            (
                s.stream_type.to_u8(),
                map_pid(s.elementary_pid),
                project_ca_loop(s.es_info.raw(), &model.module_caids, &map_pid),
            )
        })
        .collect();
    Some(encode_ca_pmt(
        list_management,
        slot_number,
        pmt.version_number,
        pmt.current_next_indicator,
        cmd_id,
        &program_ca,
        &streams,
    ))
}

/// The module CAID filter the script configured on its mux (the model's own
/// record, not read from the mux): the script sets it from the model before
/// any ca_pmt comparison, and none of the scripted operations change it.
const MODULE_CAIDS: [u16; 0] = [];

/// Invariant 5: after any step, every selected key's `reselect_ca_pmts` and
/// `not_selected_ca_pmt_for` bytes equal the reference built **independently**
/// by the model from its own latest PMT bytes, its own slot programme number
/// and its own slot PID map (item 1: no production `ca_pmt` builder is called
/// here). The `reselect_ca_pmts` list is in the mux's `ServiceKey` order,
/// first `only` and the rest `add`.
fn assert_pmt_bytes(mux: &CiSlotMux, model: &mut Model, step: usize, op: Op) {
    let keys: Vec<ServiceKey> = mux.services().collect();
    let model_keys: Vec<ServiceKey> = model
        .pmt_raw
        .keys()
        .map(|&(src, prog)| ServiceKey::new(src_of(src), ProgramNumber::new(prog)))
        .collect();
    assert!(
        keys == model_keys,
        "step {step} ({op:?}): the mux's selection {keys:?} differs from the model's {model_keys:?}"
    );
    // The module CAID filter is fixed by the script at the start and never
    // changed; the model's own record must agree with it.
    assert_eq!(
        mux.module_caids(),
        model.module_caids,
        "step {step} ({op:?}): the mux's module CAID filter changed"
    );
    // The slot programme number and the slot PID map are mapping facts: the
    // model holds its own copy (the independent builder maps PIDs through it)
    // and asserts it matches the mux's public view here, after the mux has
    // answered.
    for key in &keys {
        let src = u8::try_from(key.source.value() - 1).unwrap_or(0);
        let prog = key.program_number.value();
        let got_prog = slot_program_of(mux, src, prog).unwrap_or_else(|| {
            panic!("step {step} ({op:?}): no slot programme number for {key:?}")
        });
        let model_prog = model
            .slot_program
            .get(&(src, prog))
            .copied()
            .unwrap_or_else(|| {
                panic!("step {step} ({op:?}): the model holds no slot programme number for {key:?}")
            });
        assert_eq!(
            got_prog, model_prog,
            "step {step} ({op:?}): slot programme number for {key:?} differs from the model's"
        );
    }
    for (&(source, orig), &slot) in &model.slot_map {
        assert_eq!(
            mux.slot_pid(source, orig),
            Some(slot),
            "step {step} ({op:?}): slot PID for ({source:?}, {orig:?}) differs from the model's map"
        );
        assert_eq!(
            mux.inverse_pid(slot),
            Some((source, orig)),
            "step {step} ({op:?}): inverse of slot PID {slot} differs from the model's map"
        );
    }
    let reselect = mux
        .reselect_ca_pmts()
        .unwrap_or_else(|e| panic!("step {step} ({op:?}): reselect_ca_pmts refused: {e:?}"));
    assert_eq!(
        reselect.len(),
        keys.len(),
        "step {step} ({op:?}): reselect_ca_pmts returned {} for {} keys",
        reselect.len(),
        keys.len()
    );
    for (i, key) in keys.iter().enumerate() {
        let src = u8::try_from(key.source.value() - 1).unwrap_or(0);
        let prog = key.program_number.value();
        let pmt_raw = &model.pmt_raw[&model_key(model, key)];
        let list_management = if i == 0 {
            CaPmtListManagement::Only
        } else {
            CaPmtListManagement::Add
        };
        let expected = reference_ca_pmt(
            model,
            (src, prog),
            pmt_raw,
            list_management,
            CaPmtCmdId::OkDescrambling,
        )
        .unwrap_or_else(|| panic!("step {step} ({op:?}): no model ca_pmt reference for {key:?}"));
        assert_eq!(
            reselect[i],
            expected,
            "step {step} ({op:?}): reselect_ca_pmts[{i}] for {key:?} is not the model's \
             independent ca_pmt ({} raw PMT bytes)",
            pmt_raw.len()
        );
        assert_eq!(
            mux.reselect_ca_pmt_for(*key).as_deref(),
            Some(expected.as_slice()),
            "step {step} ({op:?}): reselect_ca_pmt_for({key:?}) differs from the model's reference"
        );
        let expected_ns = reference_ca_pmt(
            model,
            (src, prog),
            pmt_raw,
            CaPmtListManagement::Update,
            CaPmtCmdId::NotSelected,
        )
        .unwrap_or_else(|| {
            panic!("step {step} ({op:?}): no model not_selected ca_pmt reference for {key:?}")
        });
        let got_ns = mux
            .not_selected_ca_pmt_for(*key)
            .unwrap_or_else(|| panic!("step {step} ({op:?}): no not_selected ca_pmt for {key:?}"));
        assert_eq!(
            got_ns, expected_ns,
            "step {step} ({op:?}): not_selected_ca_pmt_for({key:?}) is not the model's \
             independent ca_pmt"
        );
    }
}

/// Whether the model's selection `(src, prog)` lists `pid` (its video,
/// audio or ECM PID).
fn model_key_lists(model: &Model, key: (u8, u16), pid: Pid) -> bool {
    model
        .variant
        .get(&key)
        .is_some_and(|v| service_pids(*v).contains(&pid))
}

fn model_key(model: &Model, key: &ServiceKey) -> (u8, u16) {
    let src = u8::try_from(key.source.value() - 1).unwrap_or(0);
    let prog = key.program_number.value();
    let mut found = None;
    for &k in model.pmt_raw.keys() {
        if k.0 == src && k.1 == prog {
            found = Some(k);
        }
    }
    found.unwrap_or((src, prog))
}

/// One step's context for [`reconcile`]: the time the step swept the
/// quarantine at (if it did), the slot PID a read-back swept, the index and
/// the operation (for failure messages).
struct StepCtx {
    sweep_at: Option<Duration>,
    swept_slot: Option<Pid>,
    /// The read-back on `swept_slot` was stale (consumed stale credit, a
    /// timed-out owner's late packet) or an overcount anomaly (#5117):
    /// neither drains anything (#5115), so the quarantine is not expected to
    /// release on it.
    swept_stale: bool,
    step: usize,
    op: Op,
}

/// Whether the model expects the quarantine of `slot` to still be held:
/// a quarantine is released once its drain position reaches its watermark
/// (every counter up to the watermark delivered or lost) or its deadline has
/// elapsed. An exhausted stream at the maximum cannot drain (its watermark
/// is the maximum and the model's drain position is short of it), so only
/// the timeout releases it; a seeded drain position reaches it.
fn quarantine_should_release(model: &Model, slot: Pid, sweep_at: Option<Duration>) -> (bool, bool) {
    let Some(s) = model.slots.get(&slot) else {
        return (false, false);
    };
    let Some(deadline) = s.quarantine_deadline else {
        return (false, false);
    };
    let timed_out = sweep_at.is_some_and(|t| deadline <= t);
    // `is_drained_to(issued)`: every counter up to the stream's issued
    // watermark is delivered or lost -- the drain position reaches it, or
    // contiguous loss runs do. A control sweep (`sweep_at`) releases a
    // drained entry whatever stale credit remains (`take_drained` tests the
    // drain position alone); a read-back releases it only when the read-back
    // delivered the watermark -- while the slot PID owes a timed-out owner
    // stale read-backs every read-back is stale and delivers nothing
    // (#5115), so the caller applies that gate separately
    // (`ReadBackExpect::Stale`).
    let watermark = s.quarantine_watermark.unwrap_or(s.issued);
    let drained = if watermark == 0 || s.drained_through >= watermark {
        true
    } else {
        let mut covered = s.drained_through;
        let mut ok = false;
        for &(a, b) in &s.lost {
            if a > covered.saturating_add(1) {
                break;
            }
            covered = covered.max(b);
            if covered >= watermark {
                ok = true;
                break;
            }
        }
        ok
    };
    (drained, timed_out)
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
        swept_stale,
        step,
        op,
    } = *ctx;
    let slots: Vec<Pid> = model.slots.keys().copied().collect();
    for slot in slots {
        let mux_q = mux.is_pid_quarantined(slot);
        let model_q = model.quarantined(slot);
        let deadline = model.slots[&slot].quarantine_deadline;
        let (drained, due) = quarantine_should_release(model, slot, sweep_at);
        if model_q && !mux_q {
            if reclaimed(mux, slot) {
                model.quarantine_gone(slot)?;
            } else if swept_slot == Some(slot) && swept_stale {
                // The step's read-back was stale or an overcount anomaly
                // (#5115, #5117): it drains nothing, so it must not have
                // released the slot PID's quarantine. Catching it here is the
                // mutation "the anomaly releases a quarantine".
                return Err(format!(
                    "step {step} ({op:?}): slot PID {slot} released by a stale/overcount \
                     read-back that drains nothing (model drain {} of issued {})",
                    model.slots[&slot].drained_through, model.slots[&slot].issued
                ));
            } else if due && !drained {
                // The deadline elapsed at the sweep: the timeout releases
                // (and resets an exhausted stream, #5110 rev F-3), when the
                // drain position does not drain it first (the mux tests the
                // drain before the timeout: `ready_pids` flags a drain).
                let was_exhausted = model.slots[&slot].exhausted;
                let had_lost = !model.slots[&slot].lost.is_empty();
                model.release(slot, true)?;
                out.timeouts_with_lost += usize::from(had_lost);
                out.exhaustion_recoveries += usize::from(was_exhausted);
                out.timeouts += 1;
            } else if drained {
                let was_exhausted = model.slots[&slot].exhausted;
                model.release(slot, false)?;
                if was_exhausted {
                    out.exhaustion_recoveries += 1;
                }
                out.drains += 1;
            } else if model.slots[&slot].seeded_drained {
                // The seeded drain position was reset short of the maximum
                // (no packet in flight, so `quarantine_should_release` says
                // drained while the release is the timeout's).
                let had_lost = !model.slots[&slot].lost.is_empty();
                model.release(slot, true)?;
                out.timeouts_with_lost += usize::from(had_lost);
                out.exhaustion_recoveries += 1;
                out.timeouts += 1;
            } else {
                let sm = &model.slots[&slot];
                return Err(format!(
                    "step {step} ({op:?}): slot PID {slot} released while the model says \
                     quarantined: {} in flight {:?} issued {} lost {:?} drained {} delivered \
                     {:?} stale {}/{} deadline {deadline:?} sweep {sweep_at:?}; inverse={:?} \
                     mux_wm={:?} exhausted {}",
                    model.in_flight(slot),
                    sm.in_flight,
                    sm.issued,
                    sm.lost,
                    sm.drained_through,
                    sm.delivered,
                    sm.stale_used,
                    sm.stale_credit,
                    mux.inverse_pid(slot),
                    mux.pid_watermark(slot),
                    sm.exhausted,
                ));
            }
        } else if model_q && mux_q {
            let swept_this = sweep_at.is_some() || swept_slot == Some(slot);
            let fresh = model.fresh_quarantine.contains(&slot);
            let issued = model.slots[&slot].issued;
            // A read-back only drains a stream that was written (a slot PID
            // never written has no stream in the mux and waits for its
            // timeout); a poll/clock sweep drains an empty-watermark entry.
            // A stale read-back drains nothing (#5115).
            let readable =
                sweep_at.is_some() || (issued > 0 && !(swept_slot == Some(slot) && swept_stale));
            if swept_this && readable {
                if drained && !fresh {
                    let s = &model.slots[&slot];
                    return Err(format!(
                        "step {step} ({op:?}): slot PID {slot} drained (no packet in flight) \
                         but still quarantined after a sweep; model: issued {} lost {:?} \
                         drained {} delivered {:?} stale {}/{} deadline {deadline:?}; mux wm {:?}",
                        s.issued,
                        s.lost,
                        s.drained_through,
                        s.delivered,
                        s.stale_used,
                        s.stale_credit,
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
        } else if !model_q && mux_q {
            let m = model.slots.get(&slot);
            return Err(format!(
                "step {step} ({op:?}): slot PID {slot} quarantined in the mux but the model \
                 holds no quarantine for it (in flight {:?}); model issued {:?} drained {:?} \
                 delivered {:?} lost {:?} stale {}/{} deadline {:?} seeded {} exh {} reset {} \
                 wm {:?}",
                m.map(|s| &s.in_flight),
                m.map(|s| s.issued),
                m.map(|s| s.drained_through),
                m.map(|s| &s.delivered),
                m.map(|s| &s.lost),
                m.map_or(0, |s| s.stale_used),
                m.map_or(0, |s| s.stale_credit),
                m.and_then(|s| s.quarantine_deadline),
                m.is_some_and(|s| s.seeded_ever),
                m.is_some_and(|s| s.exhausted),
                m.is_some_and(|s| s.reset_on_release),
                mux.pid_watermark(slot),
            ));
        }
    }
    model.fresh_quarantine.clear();
    Ok(())
}

/// Safety: a slot PID with packets in flight is bound or quarantined, and a
/// slot PID neither bound nor quarantined has nothing in flight. The one
/// exception is the synthesised CAT slot PID (`0x0001`), which is the slot's
/// own stream: it is never bound to a source PID and never quarantined
/// (#5118), so it is not "free with packets in flight" -- that is checked,
/// not assumed (item 3): the model asserts `0x0001` is in neither the
/// inverse map nor the quarantine while it carries the CAT stream's
/// in-flight packets.
fn assert_safety(mux: &CiSlotMux, model: &Model, step: usize, op: Op) -> Result<(), String> {
    for (&slot, s) in &model.slots {
        if s.in_flight.is_empty() {
            continue;
        }
        let bound = mux.inverse_pid(slot).is_some();
        let quarantined = mux.is_pid_quarantined(slot);
        if slot == mpeg_ts::pid::well_known::CAT {
            if bound || quarantined {
                return Err(format!(
                    "step {step} ({op:?}): the synthesised CAT slot PID {slot} is {} while \
                     carrying {} CAT packet(s) in flight; it is the slot's own stream and must \
                     never be bound or quarantined (inverse {:?})",
                    if bound { "bound" } else { "quarantined" },
                    s.in_flight.len(),
                    mux.inverse_pid(slot)
                ));
            }
            continue;
        }
        if !(bound || quarantined) {
            return Err(format!(
                "step {step} ({op:?}): slot PID {slot} is free (not bound, not quarantined) \
                 with {} packet(s) in flight: {:?}; mux inverse {:?}",
                s.in_flight.len(),
                s.in_flight,
                mux.inverse_pid(slot)
            ));
        }
    }
    Ok(())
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
    mux.set_module_caids(&MODULE_CAIDS);
    let mut model = Model {
        module_caids: MODULE_CAIDS.to_vec(),
        ..Model::default()
    };
    // `now` is the mux's own clock (the last `observe_clock` value: what a
    // removal stamps its quarantine deadline from); `clock` is the test's
    // monotonic clock, which also advances on a poll (`release_expired`).
    let mut now = Duration::ZERO;
    let mut clock = Duration::ZERO;
    let mut out = Outcome::default();
    let mut buf = [0u8; TS_PACKET_SIZE];
    let cc = 0u8;
    let mut recent: Vec<String> = Vec::new();

    'step: for step in 0..steps {
        let op = next(step, &model, clock);
        out.steps += 1;
        recent.push(format!("{step}:{op:?}"));
        if recent.len() > 40 {
            recent.remove(0);
        }
        let mut swept: Option<Pid> = None;
        let mut swept_stale = false;
        let mut sweep_at: Option<Duration> = None;
        'op: {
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
                    let before = bound_before(&mux, &model, src);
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
                            model.pmt_raw.insert(key, pmt_bytes);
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
                            model.pmt_raw.insert(key, pmt_bytes);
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
                            // Every accepted PMT is the latest the host
                            // supplied, whatever the outcome: the bytes a
                            // `reselect_ca_pmts`/`not_selected` emits come from
                            // here (invariant 5).
                            model.pmt_raw.insert(key, pmt_bytes);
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
                    let before = bound_before(&mux, &model, src);
                    // The not_selected bytes the removal would carry are built
                    // independently by the model from its latest PMT bytes
                    // (invariant 5, item 1).
                    let expected_ns = model.pmt_raw.get(&key).map(|pmt_raw| {
                        reference_ca_pmt(
                            &model,
                            key,
                            pmt_raw,
                            CaPmtListManagement::Update,
                            CaPmtCmdId::NotSelected,
                        )
                        .expect("model not_selected ca_pmt")
                    });
                    match mux.prepare_remove(h, service_key) {
                        Ok(RemoveOutcome::Released { prepared, ca_pmt }) => {
                            assert!(
                                holds,
                                "step {step}: Released a removal the model did not hold"
                            );
                            if let Some(expected) = expected_ns {
                                assert_eq!(
                                    ca_pmt, expected,
                                    "step {step} ({op:?}): the removal's not_selected ca_pmt is not \
                                 built from the latest PMT bytes"
                                );
                            }
                            mux.commit(prepared).unwrap();
                            out.remove_released += 1;
                            if let Some(set) = model.holders.get_mut(&key) {
                                set.remove(&holder);
                            }
                            if model.holders.get(&key).is_none_or(BTreeSet::is_empty) {
                                model.holders.remove(&key);
                                model.variant.remove(&key);
                                model.pmt_raw.remove(&key);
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
                        continue 'step;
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
                        // `prepare_reprogram` is a control call: it sweeps the
                        // mux's quarantine (`take_drained`), so the model must
                        // reconcile after it rather than skip the step. `break
                        // 'op` falls through to the end-of-step reconcile.
                        Ok(_) => break 'op,
                        Err(_) => break 'op,
                    };
                    let (prepared, target_change) = prepared;
                    let old_before = bound_before(&mux, &model, src);
                    let old_stays = model.holders[&old_key].len() > 1;
                    let old_variant = model.variant.get(&old_key).copied();
                    mux.commit(prepared).unwrap();
                    out.reprogram += 1;
                    if let Some(set) = model.holders.get_mut(&old_key) {
                        set.remove(&holder);
                    }
                    if !old_stays {
                        model.holders.remove(&old_key);
                        model.variant.remove(&old_key);
                        model.pmt_raw.remove(&old_key);
                    }
                    quarantine_dropped(&mux, &mut model, src, &old_before, now);
                    // A reprogramme that drops the old key releases the old
                    // service's slot PIDs to quarantine (each PID no other
                    // selected key of the source lists) and the new key may
                    // re-take the same slot PID in the same commit (the
                    // `reclaim_pid` path: the quarantine entry is taken out
                    // and an exhausted stream reset with it). The model
                    // cannot see the intermediate quarantine, but it knows
                    // which PIDs the release touched (the old service's, when
                    // no other selected key lists them and they are not the
                    // source's EMM PIDs) and that a slot PID bound to the
                    // same `(src, p)` afterwards was reclaimed; it applies the
                    // reclaim transition to those.
                    if !old_stays {
                        for &(p, slot) in &old_before {
                            let old_lists =
                                old_variant.is_some_and(|v| service_pids(v).contains(&p));
                            let held_elsewhere = model.holders.keys().any(|&(s, prog)| {
                                s == src
                                    && model
                                        .variant
                                        .get(&(s, prog))
                                        .is_some_and(|v| service_pids(*v).contains(&p))
                            }) || model.is_emm_pid(p);
                            if old_lists
                                && !held_elsewhere
                                && slot_of(&mux, src, p) == Some(slot)
                                && !model.quarantined(slot)
                            {
                                model
                                    .quarantine_gone(slot)
                                    .unwrap_or_else(|e| panic!("{e}"));
                            }
                        }
                    }
                    model.holders.entry(new_key).or_default().insert(holder);
                    // The target takes the incoming PMT bytes (a new record, an
                    // `Updated` join, or an `Unchanged` join refreshing the
                    // bytes: invariant 5).
                    model.pmt_raw.insert(new_key, pmt_bytes);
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
                }
                Op::Write { src, pid } => {
                    let source = src_of(src);
                    let p = FEED_PIDS[usize::from(pid) % FEED_PIDS.len()];
                    // The write's packet kind (#5122, #5124): a payload
                    // packet, sometimes a no-payload packet (`'10'`, counter
                    // does not increment), a packet with
                    // `discontinuity_indicator` (next counter unconstrained)
                    // or a packet with an adaptation field carrying a PCR (a
                    // conforming module may restamp the clock) -- a conforming
                    // source stream, so the identity check must stay quiet
                    // for it. The continuity counter is the one the model
                    // believes the (src, pid) stream is on, kept across slot
                    // PID reuse.
                    let n = model.next_write_no(src, p);
                    let kind = if n % 7 == 3 {
                        0
                    } else if n % 11 == 5 {
                        1
                    } else if n % 7 == 6 {
                        3
                    } else {
                        2
                    };
                    let write_cc = model.stream_cc_kind(src, p, kind);
                    let pkt = match kind {
                        0 => packet_no_payload(p, write_cc, 0x11),
                        1 => packet_discontinuity(p, write_cc, 0x11),
                        3 => packet_with_pcr(p, write_cc, [0x12, 0x34, 0x56, 0x78, 0x9A, 0xBC]),
                        _ => packet(p, write_cc, 0x11),
                    };
                    // A PMT update can drop a PID the selection listed: the
                    // write is then filtered, nothing is issued on a slot PID
                    // the model does not track as bound.
                    if !mux.required_pids(source).is_empty() && !mux.source_wants(source, p) {
                        assert!(matches!(
                            mux.write_packet_into(source, &pkt, &mut buf),
                            Ok(None)
                        ));
                        continue 'step;
                    }
                    if mux.required_pids(source).is_empty() && slot_of(&mux, src, p).is_none() {
                        // A source with no selection and no CAT is unknown to
                        // the mux (or filtered): nothing is bound for it, nothing
                        // can be issued.
                        match mux.write_packet_into(source, &pkt, &mut buf) {
                            Err(SlotMuxError::UnknownSource { source_id, .. }) => {
                                assert_eq!(source_id, source)
                            }
                            Ok(None) => {}
                            other => panic!(
                                "step {step} ({op:?}): write on an unbound PID of an unselected \
                             source returned {other:?}"
                            ),
                        }
                        continue 'step;
                    }
                    if !mux.source_wants(source, p) {
                        // A selection no longer lists the PID (a PMT update
                        // dropped it): the write is filtered, nothing is issued
                        // on a slot PID the model does not track as bound.
                        assert!(matches!(
                            mux.write_packet_into(source, &pkt, &mut buf),
                            Ok(None)
                        ));
                        continue 'step;
                    }
                    // Invariant 7: the write route is fixed by the mapping, and
                    // a stream at its counter maximum refuses (`SequenceExhausted`)
                    // until a quarantine release resets it.
                    let bound = slot_of(&mux, src, p);
                    let expected = bound.map(|slot| mux.inverse_pid(slot) == Some((source, p)));
                    let exhausted = bound
                        .and_then(|slot| model.slots.get(&slot))
                        .is_some_and(|s| s.exhausted);

                    let reset_expected = bound
                        .and_then(|slot| model.slots.get(&slot))
                        .is_some_and(|s| s.reset_on_release);
                    let result = mux.write_packet_into(source, &pkt, &mut buf);
                    match result {
                        Ok(Some(seq)) => {
                            assert!(
                                !exhausted || reset_expected,
                                "step {step} ({op:?}): write on slot PID {:?} succeeded but the \
                             model's stream is exhausted (issued {})",
                                bound,
                                bound.map_or(0, |s| model.slots[&s].issued)
                            );
                            assert_eq!(
                                expected,
                                Some(true),
                                "step {step} ({op:?}): write_packet_into issued {seq:?} for \
                             ({source:?}, {p:?}) whose inverse route is not itself"
                            );
                            assert_eq!(
                                seq.slot_pid(),
                                bound.unwrap_or_else(|| {
                                    panic!("step {step}: sequence for an unbound route")
                                })
                            );
                            model.write(seq, src, p, &buf);
                            if kind == 0 {
                                out.no_payload_writes += 1;
                            } else if kind == 1 {
                                out.discontinuity_writes += 1;
                            } else if kind == 3 {
                                out.pcr_writes += 1;
                            }
                            out.writes += 1;
                        }
                        Ok(None) => {
                            assert!(
                                bound.is_none(),
                                "step {step} ({op:?}): write_packet_into filtered a bound PID \
                             ({source:?}, {p:?}) bound to {bound:?}"
                            );
                        }
                        Err(SlotMuxError::SequenceExhausted { slot_pid, .. }) => {
                            assert!(
                                exhausted,
                                "step {step} ({op:?}): SequenceExhausted for slot PID {slot_pid} \
                             but the model's stream is not exhausted (issued {})",
                                model.slots.get(&slot_pid).map_or(0, |s| s.issued)
                            );
                            assert_eq!(
                                bound,
                                Some(slot_pid),
                                "step {step} ({op:?}): SequenceExhausted names a different slot PID"
                            );
                            out.exhausted_writes += 1;
                        }
                        Err(e) => panic!("step {step} ({op:?}): write_packet_into refused: {e:?}"),
                    }
                }
                Op::ReadBack { pick }
                | Op::Duplicate { pick }
                | Op::Drop { pick }
                | Op::Reorder { pick } => {
                    // The four read-back operations (#5117, #5122):
                    // - `ReadBack` returns the next written packet faithfully:
                    //   its continuity counter is the written counter of the
                    //   next deliverable sequence (or the legal repeat).
                    // - `Duplicate` returns a packet whose counter is a
                    //   *repeat* of an earlier delivered one: the module
                    //   duplicated a packet, so its counter is not the written
                    //   counter of the next deliverable sequence, unless the
                    //   sequence is the legal repeat; the mux must report
                    //   `Identity` (or `Overcount` past issued) and neither
                    //   deliver nor advance.
                    // - `Drop` skips the next deliverable write: no read-back
                    //   is issued (the write stays owed; the quarantine times
                    //   out).
                    // - `Reorder` returns the packet written *after* the next
                    //   deliverable one (out of order): its counter is the
                    //   later write's, so the mux must see a skipped counter
                    //   and report `Identity`.
                    let is_duplicate = matches!(op, Op::Duplicate { .. });
                    let is_reorder = matches!(op, Op::Reorder { .. });
                    if matches!(op, Op::Drop { .. }) {
                        // The module drops the picked slot PID's oldest
                        // outstanding write: no read-back is issued for it.
                        // The write stays in flight (the mux still owes it;
                        // the quarantine times out or a loss report settles
                        // it), and the model records the counter in its own
                        // `dropped` set so the next read-back on the slot
                        // PID returns the packet AFTER it -- the module's
                        // skip, which the mux must report as an identity
                        // anomaly (item 5: Drop now changes model state).
                        let slot = pick_slot(&model, pick, step);
                        if let Some(s) = model.slots.get_mut(&slot)
                            && let Some(&c) = s.in_flight.iter().next()
                        {
                            s.dropped.insert(c);
                            out.drops += 1;
                        }
                        continue 'step;
                    }
                    let slot = pick_slot(&model, pick, step);
                    if is_duplicate
                        && model
                            .slots
                            .get(&slot)
                            .is_some_and(|s| s.drained_through >= s.issued && s.issued > 0)
                    {
                        out.duplicates += 1;
                    }
                    let was_live = model.in_flight(slot) > 0
                        || model
                            .slots
                            .get(&slot)
                            .is_some_and(|s| s.stale_credit > s.stale_used);
                    let was_stale = model
                        .slots
                        .get(&slot)
                        .is_some_and(|s| s.stale_credit > s.stale_used);
                    let was_quarantined = model.quarantined(slot);
                    // Snapshot of the quarantine the slot PID's current owner
                    // holds, to assert a stale read-back leaves it untouched
                    // (#5117): its presence, its watermark, the model's drain
                    // position and its outstanding counters.
                    let wm_before = mux.pid_watermark(slot);
                    let drained_before = model.slots.get(&slot).map(|s| s.drained_through);
                    let in_flight_before = model.slots.get(&slot).map(|s| s.in_flight.clone());
                    let head_run = model.slots.get(&slot).and_then(|s| s.lost.first().copied());
                    // The continuity counter the returned packet carries
                    // (#5122): the written counter of the next deliverable
                    // sequence for a faithful `ReadBack`; a duplicate returns
                    // the counter of an earlier write (the previous one); a
                    // reorder returns the counter of the write after the next
                    // deliverable one. The slot was never written through the
                    // mux (seeded): any counter is accepted.
                    let next_seq = model.next_returnable(slot);
                    let index = model.slots.get(&slot).map_or(0, |s| s.consumed_packets);
                    let written_fp = next_seq
                        .and_then(|seq| model.written_packet(slot, seq, index))
                        .and_then(|(_, fp)| fp);
                    // `Duplicate` is the module returning a packet again: a
                    // counter that differs from the written one for the
                    // sequence it would deliver (the previous counter), so
                    // the mux reports an identity anomaly. A duplicate the
                    // *writer* legal (two consecutive identical packets, same
                    // counter) is a faithful pair of writes and is covered by
                    // `ReadBack`/`Write`, not by `Duplicate`.
                    let returned_cc = match (written_fp, is_duplicate, is_reorder) {
                        (Some(w), false, false) => w.cc,
                        (Some(w), true, false) => w.cc.wrapping_sub(1) & 0x0F,
                        (Some(w), false, true) => w.cc.wrapping_add(1) & 0x0F,
                        (None, _, _) => cc,
                        (Some(w), true, true) => w.cc.wrapping_sub(1) & 0x0F,
                    };
                    // The returned packet rebuilds the written packet's
                    // header flags, PID and adaptation field (#5123) so a
                    // faithful `ReadBack` matches the fingerprint the mux
                    // recorded; `Duplicate`/`Reorder` carry a different
                    // counter. A seeded stream has no written fingerprint:
                    // any packet passes its unconstrained identity check.
                    //
                    // On alternate steps a `Duplicate`/`Reorder` keeps the
                    // written counter and perturbs a **non-counter** recorded
                    // field instead (the `pusi` bit): the identity check must
                    // compare the whole fingerprint, not the counter alone
                    // (#5123), so the mux must still report `Identity`.
                    let perturb_flag = (is_duplicate || is_reorder) && step % 2 == 1;
                    let pkt = match written_fp {
                        Some(fp) if perturb_flag => {
                            let mut other = fp;
                            other.pusi = !fp.pusi;
                            echo_fingerprint(&other, fp.cc, slot)
                        }
                        Some(fp) => echo_fingerprint(&fp, returned_cc, slot),
                        None => packet(slot, returned_cc, 0x00),
                    };
                    // The model's verdict for this read-back comes first: it
                    // consumes the slot PID's stale credit (a timed-out owner's
                    // late packet) before answering the current owner's write
                    // (#5115). A stale read-back is reported stale, its origin
                    // the owner whose timeout left the credit while that owner
                    // still binds the slot PID (a same-owner reclaim), and it is
                    // delivered to no service even when the slot PID now carries
                    // another selection.
                    // #5117: the synthesised CAT slot PID (`0x0001`) is in the
                    // in-flight multiset (it is tracked by write sequence like any
                    // other slot PID) with the oracle "never delivered, never
                    // counted": a read-back on it reaches no holder as a service
                    // packet, and it never counts toward any OTHER slot PID's
                    // drain position, stale credit or quarantine. Snapshot every
                    // other slot's accounting (model and the mux-visible
                    // quarantine / watermark) to assert that after the read-back.
                    let cat_oracle_snapshot: Vec<CatOracleEntry> =
                        if slot == mpeg_ts::pid::well_known::CAT {
                            model
                                .slots
                                .iter()
                                .filter(|(s, _)| **s != mpeg_ts::pid::well_known::CAT)
                                .map(|(&s, m)| CatOracleEntry {
                                    slot: s,
                                    drained_through: m.drained_through,
                                    stale_credit: m.stale_credit,
                                    stale_used: m.stale_used,
                                    in_flight: m.in_flight.len(),
                                    delivered: m.delivered.len(),
                                    quarantine_deadline: m.quarantine_deadline,
                                    mux_quarantined: mux.is_pid_quarantined(s),
                                    mux_watermark: mux.pid_watermark(s),
                                })
                                .collect()
                        } else {
                            Vec::new()
                        };
                    let returned_fp = ModelFingerprint::of(&pkt);
                    let (expect, expected_origin) = model.read_back(slot, returned_fp);
                    let mut delivered_vec = Vec::new();
                    let verdict = mux
                        .read_back_into(&pkt, |d| delivered_vec.push(d))
                        .unwrap_or_else(|e| panic!("step {step}: read_back refused: {e:?}"));
                    let delivered: Vec<ServiceKey> =
                        delivered_vec.into_iter().map(|d| d.service).collect();
                    match expect {
                        ReadBackExpect::Stale => {
                            let ReadBack::Stale { slot_pid, origin } = verdict else {
                                panic!(
                                    "step {step} ({op:?}): slot PID {slot}: the model expects a \
                                 stale read-back (stale credit left by a timeout) but the mux \
                                 returned {verdict:?}"
                                );
                            };
                            // #5117: a stale packet (a late packet of a timed-out
                            // owner) must not advance, release or otherwise
                            // disturb the quarantine the slot PID's current
                            // owner holds.
                            if was_quarantined {
                                assert!(
                                    mux.is_pid_quarantined(slot),
                                    "step {step} ({op:?}): slot PID {slot}: a stale read-back \
                                 released the current owner's quarantine"
                                );
                                assert_eq!(
                                    mux.pid_watermark(slot),
                                    wm_before,
                                    "step {step} ({op:?}): slot PID {slot}: a stale read-back \
                                 changed the current owner's quarantine watermark"
                                );
                                assert_eq!(
                                    model.slots.get(&slot).map(|s| s.drained_through),
                                    drained_before,
                                    "step {step} ({op:?}): slot PID {slot}: a stale read-back \
                                 moved the model's drain position"
                                );
                                assert_eq!(
                                    model.slots.get(&slot).map(|s| s.in_flight.clone()),
                                    in_flight_before,
                                    "step {step} ({op:?}): slot PID {slot}: a stale read-back \
                                 changed the current owner's in-flight set"
                                );
                                out.stale_quarantined_read_backs += 1;
                            }
                            assert_eq!(slot_pid, slot);
                            // The origin is the owner whose timeout left the
                            // credit: Some while the slot PID is still bound to
                            // that owner (or to none), None once another
                            // `(source, pid)` binds the slot PID (#5115). The
                            // model holds that owner itself (`stale_owner`).
                            assert_eq!(
                                origin,
                                expected_origin.map(|(src, p)| (src_of(src), p)),
                                "step {step} ({op:?}): slot PID {slot}: the stale origin differs \
                             from the timed-out owner the model holds"
                            );
                            assert!(
                                delivered.is_empty(),
                                "step {step} ({op:?}): slot PID {slot}: a stale read-back was \
                             delivered to {delivered:?}"
                            );
                        }
                        ReadBackExpect::Current { .. } => {
                            assert_eq!(
                                verdict,
                                ReadBack::Delivered,
                                "step {step} ({op:?}): slot PID {slot}: the model expects the \
                             current owner's write but the mux returned {verdict:?}"
                            );
                            // CAM input (the synthesised CAT, a source's EMM
                            // PID) is never delivered to a service. Derived from
                            // the model's own CAT records and the mux's slot PID
                            // map, not from comparing the slot PID to the EMM
                            // constant (#5117).
                            let cam_input = model.is_cam_input_slot(&mux, slot);
                            let expected: Vec<ServiceKey> = if cam_input {
                                // The CAM's own input never reaches a service.
                                Vec::new()
                            } else {
                                match mux.inverse_pid(slot) {
                                    Some((source, original_pid)) => model
                                        .holders
                                        .keys()
                                        .filter(|&&(src, prog)| {
                                            src_of(src) == source
                                                && model_key_lists(
                                                    &model,
                                                    (src, prog),
                                                    original_pid,
                                                )
                                        })
                                        .map(|&(src, prog)| {
                                            ServiceKey::new(src_of(src), ProgramNumber::new(prog))
                                        })
                                        .collect(),
                                    None => Vec::new(),
                                }
                            };
                            let mut delivered_sorted = delivered.clone();
                            delivered_sorted
                                .sort_by_key(|k| (k.source.value(), k.program_number.value()));
                            let mut expected_sorted = expected.clone();
                            expected_sorted
                                .sort_by_key(|k| (k.source.value(), k.program_number.value()));
                            assert_eq!(
                                delivered_sorted, expected_sorted,
                                "step {step} ({op:?}): read_back on slot PID {slot} delivered \
                             {delivered:?} but the model's selection expects {expected:?}"
                            );
                        }
                        ReadBackExpect::Identity { expected, got } => {
                            out.identity_anomalies += 1;

                            assert_eq!(
                                verdict,
                                ReadBack::Identity {
                                    slot_pid: slot,
                                    expected: mpeg_ts::ts::ContinuityCounter::try_new(expected)
                                        .expect("4-bit counter"),
                                    got: mpeg_ts::ts::ContinuityCounter::try_new(got)
                                        .expect("4-bit counter"),
                                },
                                "step {step} ({op:?}): slot PID {slot}: the model expects an \
                             identity anomaly (#5122) but the mux returned {verdict:?}"
                            );
                            assert!(
                                delivered.is_empty(),
                                "step {step} ({op:?}): slot PID {slot}: an identity anomaly \
                             read-back was delivered to {delivered:?}"
                            );
                            // The anomaly must not advance the drain or release a
                            // quarantine: the model's drain position and the mux's
                            // quarantine are unchanged by it.
                            assert_eq!(
                                model.slots.get(&slot).map(|s| s.drained_through),
                                drained_before,
                                "step {step} ({op:?}): slot PID {slot}: an identity anomaly \
                             read-back moved the model's drain position"
                            );
                            if was_quarantined {
                                assert!(
                                    mux.is_pid_quarantined(slot),
                                    "step {step} ({op:?}): slot PID {slot}: an identity \
                                 anomaly read-back released the quarantine"
                                );
                            }
                        }
                        ReadBackExpect::Overcount => {
                            assert_eq!(
                                verdict,
                                ReadBack::Overcount { slot_pid: slot },
                                "step {step} ({op:?}): slot PID {slot}: the model expects an \
                             overcount anomaly (#5117) but the mux returned {verdict:?}"
                            );
                            assert!(
                                delivered.is_empty(),
                                "step {step} ({op:?}): slot PID {slot}: an overcount read-back \
                             was delivered to {delivered:?}"
                            );
                            // The anomaly must not advance the drain: the
                            // model's drain position and the mux's quarantine
                            // are unchanged by it.
                            assert_eq!(
                                model.slots.get(&slot).map(|s| s.drained_through),
                                drained_before,
                                "step {step} ({op:?}): slot PID {slot}: an overcount read-back \
                             moved the model's drain position"
                            );
                        }
                        ReadBackExpect::Undelivered => {
                            assert_eq!(
                                verdict,
                                ReadBack::Undelivered,
                                "step {step} ({op:?}): slot PID {slot}: the model expects nothing \
                             outstanding but the mux returned {verdict:?}"
                            );
                            assert!(
                                delivered.is_empty(),
                                "step {step} ({op:?}): slot PID {slot}: an undelivered read-back \
                             was delivered to {delivered:?}"
                            );
                        }
                    }
                    if let Some((a, b)) = head_run {
                        let s = &model.slots[&slot];
                        assert!(
                            a > s.drained_through || a <= s.drained_through.saturating_add(1),
                            "step {step} ({op:?}): slot PID {slot} lost run {a}..={b} is not \
                         contiguous with the drain position {} after a read-back",
                            s.drained_through
                        );
                    }
                    // #5117 CAT oracle: a read-back on `0x0001` is never delivered
                    // to any holder and never counted toward another slot PID's
                    // drain or stale credit.
                    if slot == mpeg_ts::pid::well_known::CAT {
                        assert!(
                            delivered.is_empty(),
                            "step {step} ({op:?}): a read-back on the synthesised CAT slot PID \
                         was delivered to a holder: {delivered:?}"
                        );
                        for before in &cat_oracle_snapshot {
                            let s = before.slot;
                            let m = &model.slots[&s];
                            assert_eq!(
                                (m.drained_through, m.stale_credit, m.stale_used),
                                (
                                    before.drained_through,
                                    before.stale_credit,
                                    before.stale_used
                                ),
                                "step {step} ({op:?}): a CAT read-back changed slot PID {s}'s \
                             drain or stale credit"
                            );
                            assert_eq!(
                                (m.in_flight.len(), m.delivered.len(), m.quarantine_deadline),
                                (
                                    before.in_flight,
                                    before.delivered,
                                    before.quarantine_deadline
                                ),
                                "step {step} ({op:?}): a CAT read-back changed slot PID {s}'s \
                             in-flight set or quarantine"
                            );
                            assert_eq!(
                                (mux.is_pid_quarantined(s), mux.pid_watermark(s)),
                                (before.mux_quarantined, before.mux_watermark),
                                "step {step} ({op:?}): a CAT read-back changed the mux's \
                             quarantine of slot PID {s}"
                            );
                        }
                        out.cat_read_backs += 1;
                    }
                    swept = Some(slot);
                    swept_stale = matches!(
                        expect,
                        ReadBackExpect::Stale
                            | ReadBackExpect::Overcount
                            | ReadBackExpect::Identity { .. }
                    );
                    if model.is_cam_input_slot(&mux, slot) {
                        out.cam_input_read_backs += 1;
                    }
                    if swept_stale
                        && expected_origin
                            .is_some_and(|(_, pid)| model.ever_emm_pids.contains(&pid))
                    {
                        // A stale read-back whose timed-out owner's PID is an
                        // EMM PID the model supplied in a CAT (#5117), from the
                        // model's own record, not from comparing the slot PID to
                        // the EMM constant.
                        out.emm_stale_read_backs += 1;
                    }
                    out.read_backs += 1;
                    if was_live {
                        out.read_backs_live += 1;
                    }
                    if was_stale {
                        out.stale_read_backs += 1;
                    }
                    if was_quarantined {
                        out.read_backs_quarantined += 1;
                    }
                }
                Op::Loss { src, pid } => {
                    let p = FEED_PIDS[usize::from(pid) % FEED_PIDS.len()];
                    // Report an outstanding in-flight packet: the lowest (adjacent
                    // to the drain position: `settle` folds it), the highest (a
                    // gap ahead of it), or the middle (a lost run strictly inside
                    // the outstanding window), cycling by step and source.
                    if let Some(slot) = slot_of(&mux, src, p)
                        && let Some(sm) = model.slots.get(&slot)
                    {
                        // A loss names a sequence the slot PID's current stream
                        // issued: counters that belonged to an earlier stream on
                        // the same slot PID (a timeout's `finish` retired them)
                        // are no longer issued, and a pending reset means the
                        // seeded stream is not the one the model's counters
                        // name.
                        if sm.reset_on_release {
                            continue 'step;
                        }
                        let expired_through = sm.expired_through;
                        let inflight: Vec<u64> = sm
                            .in_flight
                            .iter()
                            .copied()
                            .filter(|c| *c > expired_through)
                            .collect();
                        let counter = match (step.wrapping_add(usize::from(src))) % 3 {
                            0 => inflight.first().copied(),
                            1 => inflight.last().copied(),
                            _ => {
                                let n = inflight.len();
                                inflight.get(n >> 1).copied()
                            }
                        };
                        if let Some(c) = counter {
                            let seq = seq_for(slot, c);
                            // Invariant 6: a loss report that folds a run into
                            // the drain position (`settle`) is accepted once; a
                            // repeat of the same report is a `StrayLoss` in the
                            // mux only if the run is still stored. The mux's
                            // stored runs are the model's `lost` list: a report
                            // for a counter the model folded is accepted as a
                            // late loss (the mux's settled run is no longer
                            // `is_lost`) -- `settle` folds the head run so a
                            // contiguous loss drains without waiting for a
                            // read-back.
                            if model.slots[&slot].is_lost(c)
                                || c <= model.slots[&slot].drained_through
                                || model.slots[&slot].delivered.contains(&c)
                            {
                                // Accepted as a late no-op: the mux must accept
                                // it too (`Ok(())`).
                                assert!(
                                    mux.packet_lost(seq).is_ok(),
                                    "step {step} ({op:?}): packet_lost refused a counter the \
                                 model holds as already lost or delivered ({c}, slot {slot})"
                                );
                            }
                            let was_drained_before = model.slots[&slot].drained_through;
                            let expect = model.lose(seq, src, p);
                            let got = mux.packet_lost(seq);
                            // Invariant 6: the model's drain position after the
                            // report is the mux's (the fold `settle` performs: a
                            // loss run starting at the drain position + 1 moves
                            // it over the run at once). A repeat report of a
                            // counter the fold covered is accepted as a no-op by
                            // the mux (the counter is no longer a stored loss);
                            // a repeat of a stored (unfolded) run is `StrayLoss`.
                            if expect.is_ok() {
                                let s = &model.slots[&slot];
                                let folded = s.drained_through > was_drained_before;
                                if folded && c <= s.drained_through {
                                    assert!(
                                        mux.packet_lost(seq).is_ok(),
                                        "step {step} ({op:?}): the loss of counter {c} on slot \
                                     PID {slot} folded the drain position to {} (settle), \
                                     but a repeat report is refused",
                                        s.drained_through
                                    );
                                }
                            }
                            match (expect, got) {
                                (Ok(true), Ok(())) => out.losses += 1,
                                (Ok(false), Ok(())) => out.late_losses += 1,
                                (Err(why), Err(SlotMuxError::StrayLoss { .. })) => {
                                    panic!("step {step} ({op:?}): packet_lost refused ({why})")
                                }
                                (Err(why), Ok(())) => {
                                    panic!(
                                        "step {step} ({op:?}): packet_lost accepted a loss the \
                                 model refuses: {why}"
                                    )
                                }
                                (Ok(_), Err(e)) => {
                                    panic!(
                                        "step {step} ({op:?}): packet_lost refused a valid loss \
                                 ({e:?})"
                                    )
                                }
                                (Err(why), Err(e)) => {
                                    panic!(
                                        "step {step} ({op:?}): packet_lost refused: {e:?} ({why})"
                                    )
                                }
                            }
                        }
                    }
                }
                Op::LateLoss { src: _, pid: _ } => {
                    // Report a loss for an already-delivered counter: half the
                    // time the lowest delivered counter, half the time the
                    // highest.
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
                    let before = bound_before(&mux, &model, src);
                    let bytes = cat_for(variant);
                    if let Ok(cat) = CatSection::parse(&bytes) {
                        let _ = mux.set_cat(src_of(src), &cat);
                    }
                    // The EMM PID the model's own CAT for this source carries
                    // (none for an empty CAT): the model's record, from which
                    // "is this slot PID CAM input" is derived (#5117).
                    model.cat_emms.insert(src, cat_emm_pid(variant));
                    if let Some(emm) = cat_emm_pid(variant) {
                        model.ever_emm_pids.insert(emm);
                    }
                    for (p, slot) in before {
                        if !ANY_PIDS.contains(&p) && slot_of(&mux, src, p).is_none() {
                            model.quarantine(
                                slot,
                                (src, p),
                                now + Duration::from_secs(TIMEOUT_SECS),
                            );
                        }
                    }
                }
                Op::WriteCat { src } => {
                    let pkt = packet(mpeg_ts::pid::well_known::CAT, 0, 0x01);
                    let mut o = Vec::new();
                    if let Ok((WriteOutcome::Written { .. }, seq)) =
                        mux.write_source_cat(src_of(src), &pkt, &mut o)
                    {
                        let seq = seq.expect("step {step}: the synthesised CAT carries a sequence");
                        assert_eq!(seq.slot_pid(), mpeg_ts::pid::well_known::CAT);
                        // The synthesised CAT stream carries its own generated
                        // continuity counter: the model takes every packet of
                        // the emission (one write sequence, several 0x0001
                        // packets for a multi-packet CAT set, #5123, #5124).
                        assert_eq!(o.len() % TS_PACKET_SIZE, 0);
                        model.write(seq, src, mpeg_ts::pid::well_known::CAT, &o);
                        out.writes += 1;
                        out.cam_input_writes += 1;
                    }
                }
                Op::WriteEmm { src } => {
                    // Write on the EMM PID of the CAT the model supplied for this
                    // source (`EMM` when it has none registered).
                    let emm = model.source_emm(src).unwrap_or(EMM);
                    let emm_cc = model.stream_cc(src, emm);
                    let pkt = packet(emm, emm_cc, 0x77);
                    if let Ok((written, WriteOutcome::Written { .. }, seq)) =
                        mux.write_packet(src_of(src), &pkt)
                    {
                        let seq = seq.expect("step {step}: an EMM PID carries a sequence");
                        // The mux records the identity of the packet it wrote
                        // (slot PID rewritten, #5123): record the same bytes.
                        assert_eq!(written.len(), TS_PACKET_SIZE);
                        model.write(seq, src, emm, &written);
                        out.writes += 1;
                        out.cam_input_writes += 1;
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
                Op::Seed { src, pid, drained } => {
                    // Item 4: the seed is reachable in every state the mux
                    // allows it: a bound or quarantined slot PID, one already
                    // seeded, one with packets in flight or `issued >
                    // drained`. Seed only a slot PID the model tracks a
                    // binding for (its own `slot_map`), and let the seed move
                    // the stream to the maximum (the mux seam `seed_counter`
                    // / `seed_drain` do exactly that: `issued = max`,
                    // `delivered = max` (or 0), `lost` cleared, any earlier
                    // counters retired). The model mirrors that: every
                    // counter below the maximum becomes delivered/retired,
                    // in-flight and lost sets cleared, the stream exhausted.
                    let p = FEED_PIDS[usize::from(pid) % FEED_PIDS.len()];
                    // A bound slot PID for `(src, p)` (from the model's own
                    // `slot_map`), or -- item 4, a quarantined one whose
                    // quarantine the model holds for that same `(src, p)` (a
                    // released binding is no longer in `slot_map`). Both are
                    // slot PIDs the model tracks a stream for.
                    let bound = model.slot_map.get(&(source_of(src), p)).copied();
                    let quarantined = model
                        .slots
                        .iter()
                        .find(|(slot, s)| {
                            s.quarantine_deadline.is_some()
                                && s.quarantine_origin == Some((src, p))
                                && mux.is_pid_quarantined(**slot)
                        })
                        .map(|(&slot, _)| slot);
                    let Some(slot) = bound.or(quarantined) else {
                        continue 'step;
                    };
                    if bound.is_some() && mux.inverse_pid(slot) != Some((source_of(src), p)) {
                        continue 'step;
                    }
                    // The mux must hold a stream for the slot PID (or create
                    // one on seed): the model records the stream state below.
                    // Item 4 coverage: which states the (widened) Seed reached.
                    {
                        let was = model.slots.get(&slot);
                        let in_flight = was.is_some_and(|s| !s.in_flight.is_empty());
                        let quarantined = was.is_some_and(|s| s.quarantine_deadline.is_some());
                        let seeded = was.is_some_and(|s| s.seeded_ever);
                        let issued_gt_drained = was.is_some_and(|s| s.issued > s.drained_through);
                        out.seeds_in_flight += usize::from(in_flight);
                        out.seeds_quarantined += usize::from(quarantined);
                        out.seeds_again += usize::from(seeded);
                        out.seeds_issued_gt_drained += usize::from(issued_gt_drained);
                    }
                    mux.seed_stream_counter(slot, COUNTER_MAX);
                    if drained {
                        mux.seed_stream_delivered(slot, 0);
                    }
                    let s = model.slot(slot);
                    // The seed retires every earlier counter: `issued` is the
                    // maximum, the drain position is the maximum (or 0 for
                    // the drained seed), the lost runs are cleared, and the
                    // counters that were in flight are no longer outstanding
                    // (the seed replaces the stream's accounting).
                    s.issued = COUNTER_MAX;
                    s.exhausted = true;
                    s.seeded_ever = true;
                    s.seeded_owner = Some((src, p));
                    s.seeded_drained = true;
                    s.timeout_on_release = drained;
                    s.reset_on_release = false;
                    // A seed does not touch the mux's quarantine entry (the
                    // seed seams move the write sequence only): the model's
                    // quarantine deadline/origin stay exactly as they were,
                    // so the release is still reconciled and, for an
                    // exhausted stream, the reset observed.
                    s.drained_through = if drained { 0 } else { COUNTER_MAX };
                    s.in_flight.clear();
                    s.lost.clear();
                    s.delivered.clear();
                    s.dropped.clear();
                    // The identity record is NOT reset by the seed seams: the
                    // mux's `seed_counter`/`seed_drain` touch the write
                    // sequence (`issued`/`delivered`/`lost`) only, the
                    // recent-packet ring and `identity.started` survive. A
                    // read-back after the seed is an overcount (issued > 0 and
                    // drained >= issued) or an undelivered (fresh stream) and
                    // never reaches the identity check, so the model keeps its
                    // ring record (it agrees because nothing compares it).
                    out.seeds += 1;
                }
            }
        }
        refresh_bound(&mux, &mut model);
        // After any step: the emitted ca_pmt bytes come from the latest PMT
        // bytes the host supplied (invariant 5), compared against the model's
        // own independent ca_pmt builder (item 1).
        assert_pmt_bytes(&mux, &mut model, step, op);
        let ctx = StepCtx {
            sweep_at,
            swept_slot: swept,
            swept_stale,
            step,
            op,
        };
        if let Err(e) = reconcile(&mux, &mut model, &ctx, &mut out)
            .and_then(|()| assert_safety(&mux, &model, step, op))
        {
            eprintln!("RECENT OPS:\n{}", recent.join("\n"));
            panic!("{e}");
        }
        // The stream's issue counter: the model's accounting is the mux's
        // (a seeded stream at the maximum, a reset one at its first
        // counter, a fresh one at whatever the model wrote).
        //
        // Item 2: there is no "adopt" path. The model tracks the release
        // direction itself (`reset_on_release` is set by the release the
        // model's own reconcile observed -- the drained watermark, the
        // timeout, or a reclaim); the assertion below is what a mux that
        // reset a seeded stream without that observed release fails: it
        // leaves `actual == 0` against the model's `exhausted` maximum, and
        // a mux that did not reset on an observed release leaves `actual`
        // at the maximum against the model's 0. A seeded stream whose
        // release the model did not see cannot silently become a fresh one.
        for (&slot, s) in &model.slots {
            if s.seeded_ever || s.reset_on_release || s.exhausted {
                let actual = mux.stream_issued(slot);
                let expected = if s.reset_on_release { 0 } else { s.issued };
                assert_eq!(
                    actual,
                    expected,
                    "step {step} ({op:?}): slot PID {slot} stream issued {actual} in the mux \
                     but the model says {expected} (seeded {} exhausted {} reset {} drained {} \
                     timeout_on_release {})",
                    s.seeded_ever,
                    s.exhausted,
                    s.reset_on_release,
                    s.drained_through,
                    s.timeout_on_release,
                );
            }
        }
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
    match (r >> 40) % 30 {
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
            variant: ((r >> 48) as u8) % 4,
        },
        21 => Op::WriteCat { src },
        22 => Op::WriteEmm { src },
        23 => {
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
        24 => Op::Duplicate {
            pick: match (r >> 48) % 6 {
                0 | 1 => SlotPick::Live,
                2 => SlotPick::LiveNext,
                3 => SlotPick::Quarantined,
                4 => SlotPick::Stale,
                _ => SlotPick::Bound,
            },
        },
        25 => Op::Drop {
            pick: match (r >> 48) % 6 {
                0 | 1 => SlotPick::Live,
                2 => SlotPick::LiveNext,
                3 => SlotPick::Quarantined,
                4 => SlotPick::Stale,
                _ => SlotPick::Bound,
            },
        },
        26 => Op::Reorder {
            pick: match (r >> 48) % 6 {
                0 | 1 => SlotPick::Live,
                2 => SlotPick::LiveNext,
                3 => SlotPick::Quarantined,
                4 => SlotPick::Stale,
                _ => SlotPick::Bound,
            },
        },
        _ => Op::Seed {
            src,
            pid,
            drained: (r >> 48) & 1 != 0,
        },
    }
}

/// The clock advance that crosses `deadline` from `clock`.
fn to_deadline(deadline: Duration, clock: Duration) -> u16 {
    (deadline.saturating_sub(clock).as_secs() + 1).min(12) as u16
}

/// A state-aware generator: the alphabet steered by the model's own view.
/// It drives the timeout, stale-credit, loss-run and exhaustions paths
/// deliberately: when a quarantine with packets in flight exists it advances
/// the clock to the timeout; once stale credit exists it reads it back; a
/// quarantine with a pending loss run has its loss reported or its timeout
/// driven; after a timeout with a pending loss run it drives a fresh
/// selection on the slot PID; when a stream is bound and still at its seeded
/// counter maximum it writes (refused) or removes (quarantining it); when a
/// quarantine holds an exhausted stream it drives the timeout; a few bound
/// streams are seeded to the counter maximum. The rest of the time it runs
/// the plain PRNG alphabet.
pub fn next_guided(rng: &mut Rng, model: &Model, clock: Duration) -> Op {
    // A bound stream at its seeded maximum: the write is refused; take it,
    // or remove a holder so the slot PID quarantines and can be released
    // (invariant 7).
    if let Some(&slot) = model.bound_exhausted().first() {
        let roll = rng.next() % 3;
        if roll == 0
            && let Some((src, p)) = model.origin_of(slot)
            && let Some(pid) = FEED_PIDS.iter().position(|f| *f == p)
        {
            return Op::Write {
                src,
                pid: pid as u8,
            };
        }
        // Remove a holder of the key that actually owns the exhausted slot
        // PID, so the slot PID quarantines and its release resets the
        // stream (invariant 7). Removing an unrelated key never releases it.
        if let Some((src, p)) = model.origin_of(slot)
            && let Some(&(s, prog)) = model
                .holders
                .iter()
                .find(|&(&(s, prog), set)| {
                    s == src
                        && !set.is_empty()
                        && model
                            .variant
                            .get(&(s, prog))
                            .is_some_and(|v| service_pids(*v).contains(&p))
                })
                .map(|(k, _)| k)
        {
            let holder = model.holders[&(s, prog)]
                .iter()
                .next()
                .copied()
                .unwrap_or(1);
            return Op::Remove {
                src: s,
                prog,
                holder,
            };
        }
        if let Some((src, _prog)) = model
            .selected_keys()
            .into_iter()
            .find(|&(src, _)| model.slot_bound_to(src, FEED_PIDS[0]).is_some())
        {
            return Op::Remove {
                src,
                prog: 1 + ((rng.next() % PROGRAMS as u64) as u16),
                holder: 1 + ((rng.next() % HOLDERS as u64) as u8),
            };
        }
        return if roll == 0 {
            Op::Write { src: 0, pid: 0 }
        } else {
            Op::Clock { secs: 12 }
        };
    }
    // A non-conforming module (#5117): a slot PID that has drained to its
    // issued position is a duplicate/insertion target (the next read-back on
    // it is an overcount), and a bound slot PID with a write in flight can
    // have it dropped. Steer to both now and then.
    if rng.next().is_multiple_of(4) {
        let drained: Vec<Pid> = model
            .live_slots()
            .into_iter()
            .filter(|&slot| {
                model
                    .slots
                    .get(&slot)
                    .is_some_and(|s| s.issued > 0 && s.drained_through >= s.issued)
            })
            .collect();
        if !drained.is_empty() {
            return Op::Duplicate {
                pick: SlotPick::Live,
            };
        }
        let live = model.live_slots();
        if !live.is_empty() && rng.next().is_multiple_of(2) {
            return Op::Drop {
                pick: SlotPick::Live,
            };
        }
    }
    // A bound slot PID with packets in flight and no pending loss run is the
    // state a loss report starts from; steer to it now and then so the
    // timeout-with-lost path stays covered even after a seed consumes the
    // alphabet's random share (invariant 7).
    if rng.next().is_multiple_of(5) {
        let bound_pending: Vec<Pid> = model
            .live_slots()
            .into_iter()
            .filter(|slot| {
                model.slots.get(slot).is_some_and(|s| {
                    s.quarantine_deadline.is_none() && !s.in_flight.is_empty() && s.lost.is_empty()
                })
            })
            .collect();
        if let Some(&slot) = bound_pending.first()
            && let Some((src, p)) = model.origin_of(slot)
            && let Some(pid) = FEED_PIDS.iter().position(|f| *f == p)
        {
            return Op::Loss {
                src,
                pid: pid as u8,
            };
        }
    }
    // A quarantine the model considers drained (delivered or lost up to the
    // stamped watermark) must release on the next sweep; poll now and then so
    // the drained release is exercised before its timeout elapses.
    if rng.next().is_multiple_of(2) && !model.drained_quarantines().is_empty() {
        return Op::Poll { secs: 0 };
    }
    if let Some(deadline) = model.next_deadline() {
        let due = model.due_quarantines(clock);
        if !model.quarantined_exhausted().is_empty() && !due.is_empty() {
            let secs = to_deadline(deadline, clock);
            return if rng.next().is_multiple_of(2) {
                Op::Poll { secs }
            } else {
                Op::Clock { secs }
            };
        }
        let pending = model.quarantined_with_pending();
        if !pending.is_empty() && !due.is_empty() {
            let secs = to_deadline(deadline, clock);
            return if rng.next().is_multiple_of(2) {
                Op::Poll { secs }
            } else {
                Op::Clock { secs }
            };
        }
        if !pending.is_empty() && rng.next().is_multiple_of(3) {
            let secs = to_deadline(deadline, clock);
            return Op::Clock { secs };
        }
        if !model.quarantined_with_lost().is_empty() {
            // Report the pending loss run (an in-flight counter adjacent to
            // it merges, one beyond it makes a new run), else let the
            // timeout drop it.
            if rng.next().is_multiple_of(2) {
                return next_op(rng);
            }
            let secs = to_deadline(deadline, clock);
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
                variant: (rng.next() % 4) as u8,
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
    // Seed a bound stream that was never seeded to its counter maximum: the
    // next write is refused and a removal + release resets it (invariant 7).
    let plain = model.plain_bound_slots();
    if !plain.is_empty() && rng.next().is_multiple_of(20) {
        let slot = plain[(rng.next() as usize) % plain.len()];
        if let Some((src, p)) = model.origin_of(slot)
            && let Some(pid) = FEED_PIDS.iter().position(|f| *f == p)
        {
            return Op::Seed {
                src,
                pid: pid as u8,
                drained: rng.next() & 1 == 0,
            };
        }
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
