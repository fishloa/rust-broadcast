//! PCR step classification, and the programme's PCR timeline: the per-PID
//! PCR memory and the step predicate behind ETSI TR 101 290 v1.4.1 Table 5.0b
//! indicator 2.3b (`PCR_discontinuity_indicator_error`), and
//! [`PcrTimeline`], the byte-time model of one programme built from its PCRs.
//!
//! The 2.3b clause is a comparison of two successive PCR values on one PID,
//! so it needs no arrival clock: [`pcr_step_exceeds`] is that comparison and
//! [`PcrDiscDetector`] keeps the previous value per PID. `dvb-conformance`
//! (the monitor), `ts-fix` and `ts-remux` all call this one implementation.
//! The threshold is the caller's: TR 101 290 states 100 ms, and the
//! applications that follow the table pass that value.
//!
//! # Spec
//!
//! ETSI TR 101 290 v1.4.1 section 5.2.2 Table 5.0b indicator 2.3b
//! (`private/specs-verified/dvb/dvb-conformance/tr_101_290.md`); ITU-T H.222.0
//! (ISO/IEC 13818-1) clause 2.4.2.2 (system clock), clause 2.4.2.3 (PCR timing
//! model: the byte time between successive PCRs), clause 2.4.3.5
//! `discontinuity_indicator` and the PCR fields, clause 2.4.4.9 `PCR_PID`:
//! `private/specs-verified/mpeg/mpeg-ts/tables/h222_0/pcr.md`.

use alloc::collections::BTreeMap;
use alloc::vec::Vec;
use core::time::Duration;

use broadcast_common::clock33::{Clock27, PCR_HZ, PCR_WRAP_27MHZ};
use broadcast_core::units::MICROS_PER_SEC;

use crate::pid::Pid;
use crate::ts::{TS_PACKET_SIZE, TsPacket};

/// Whether the step from `previous` to `current` PCR lies outside `0..=limit`
/// (ETSI TR 101 290 v1.4.1 Table 5.0b indicator 2.3b,
/// `private/specs-verified/dvb/dvb-conformance/tr_101_290.md`): the difference
/// is signed and read across the PCR wrap, so a backward step of any size
/// exceeds, and a forward step across the wrap does not. The caller decides
/// what a signalled `discontinuity_indicator` excuses.
#[must_use]
pub fn pcr_step_exceeds(previous: Clock27, current: Clock27, limit: Duration) -> bool {
    let limit_ticks = (limit.as_micros() as u64).saturating_mul(PCR_HZ) / MICROS_PER_SEC;
    let step = previous.signed_distance_to(current);
    u64::try_from(step).map_or(true, |forward| forward > limit_ticks)
}

/// Incremental indicator 2.3b classifier: one previous PCR per PID.
#[derive(Debug, Clone)]
pub struct PcrDiscDetector {
    last_pcr: BTreeMap<Pid, Clock27>,
    limit: Duration,
}

impl PcrDiscDetector {
    /// A detector that flags a step outside `0..=limit` (TR 101 290 states
    /// 100 ms for indicator 2.3b), so any backward step too.
    #[must_use]
    pub fn new(limit: Duration) -> Self {
        Self {
            last_pcr: BTreeMap::new(),
            limit,
        }
    }

    /// Feed one original, unmodified 188-byte TS packet.
    ///
    /// Returns `Some(pid)` when the packet carries a PCR on `pid` that differs
    /// from the previous PCR on that PID by a backward step or a forward one past
    /// the limit, with
    /// `discontinuity_indicator == 0` (a genuine, unflagged break; a flagged
    /// one never qualifies). Returns `None` otherwise.
    ///
    /// Call it on every packet in stream order, including those the caller
    /// treats specially, so the per-PID memory follows the true timeline.
    pub fn feed(&mut self, packet: &[u8]) -> Option<Pid> {
        let ts = TsPacket::parse(packet).ok()?;
        let Some(Ok(af)) = ts.adaptation_field() else {
            return None;
        };
        let clock = af.pcr?.to_clock27().ok()?;
        let pid = ts.header.pid;
        let previous = self.last_pcr.insert(pid, clock)?;
        (!af.discontinuity_indicator && pcr_step_exceeds(previous, clock, self.limit))
            .then_some(pid)
    }

    /// Forget the memory of `pid` (an input restart: the next PCR is a first).
    pub fn forget(&mut self, pid: Pid) {
        self.last_pcr.remove(&pid);
    }
}

/// The byte offset, within a 188-byte TS packet, of the byte whose last bit
/// is the last bit of `program_clock_reference_base` (ISO/IEC 13818-1
/// §2.4.2.3, §2.4.3.5; `private/specs-verified/mpeg/mpeg-ts/tables/h222_0/pcr.md`):
/// the 4-byte TS header, `adaptation_field_length`, the adaptation field's
/// flags byte and the 5 bytes of the `program_clock_reference_base` field.
pub const PCR_BASE_LAST_BYTE: u64 = 10;

/// What [`PcrTimeline::push`] reports while it ingests: each new time base it
/// starts, and each PCR on its PID it could not read. `packet` is the stream
/// byte index of the first byte of the packet concerned.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum PcrEvent {
    /// A PCR packet with `discontinuity_indicator` set started a new time
    /// base (ISO/IEC 13818-1 §2.4.3.5).
    Discontinuity {
        /// Stream byte index of the packet's first byte.
        packet: u64,
    },
    /// A PCR without `discontinuity_indicator` stepped outside
    /// `0..=max_step` from the previous one ([`pcr_step_exceeds`]) and
    /// started a new time base.
    Jump {
        /// Stream byte index of the packet's first byte.
        packet: u64,
    },
    /// The first PCR on the PID named by [`PcrTimeline::set_pid`] started a
    /// new time base.
    PidChange {
        /// Stream byte index of the packet's first byte.
        packet: u64,
    },
    /// A packet on the PCR PID whose PCR extension is outside 0..=299
    /// (ISO/IEC 13818-1 §2.4.3.5); the PCR is ignored.
    InvalidPcr {
        /// Stream byte index of the packet's first byte.
        packet: u64,
    },
    /// A packet on the PCR PID whose adaptation field does not parse
    /// (ISO/IEC 13818-1 §2.4.3.4); the packet is ignored.
    MalformedAdaptationField {
        /// Stream byte index of the packet's first byte.
        packet: u64,
    },
}

impl PcrEvent {
    /// The event's label.
    #[must_use]
    pub fn name(&self) -> &'static str {
        match self {
            Self::Discontinuity { .. } => "discontinuity",
            Self::Jump { .. } => "jump",
            Self::PidChange { .. } => "pid_change",
            Self::InvalidPcr { .. } => "invalid_pcr",
            Self::MalformedAdaptationField { .. } => "malformed_adaptation_field",
        }
    }

    /// Stream byte index of the first byte of the packet concerned.
    #[must_use]
    pub fn packet(&self) -> u64 {
        match *self {
            Self::Discontinuity { packet }
            | Self::Jump { packet }
            | Self::PidChange { packet }
            | Self::InvalidPcr { packet }
            | Self::MalformedAdaptationField { packet } => packet,
        }
    }
}

broadcast_core::impl_spec_display!(PcrEvent);

/// A PCR anchor: the stream byte index of the byte whose last bit is the last
/// bit of `program_clock_reference_base`, its time on the timeline (unwrapped
/// 27 MHz ticks) and the PCR the wire carried.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Anchor {
    pos: u64,
    time: i128,
    pcr: Clock27,
}

/// What a [`PcrTimeline::place`] did with the PCR it was given.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Placement {
    /// The first PCR: it anchors the timeline at its own time.
    Anchored {
        /// The time the timeline anchored at: the PCR's unwrapped 27 MHz
        /// time.
        time: i128,
        /// The stream byte position of the packet.
        pos: u64,
    },
    /// A PCR that continues the current time base: it advances the timeline
    /// by its own delta from the anchor it follows.
    Followed {
        /// The timeline's time at this PCR: the anchor it followed plus their
        /// 27 MHz distance.
        time: i128,
        /// The stream byte position of the packet.
        pos: u64,
        /// The timeline's time at the anchor it followed.
        previous_time: i128,
        /// The anchor's stream byte position.
        previous_pos: u64,
    },
    /// A flagged PCR or one outside `max_step` (or the first on a new
    /// `PCR_PID`): it starts a new time base at the time the timeline stood at
    /// at its byte position, the last measured rate carried on from the
    /// previous anchor. `event` is the [`PcrEvent`] reported for it.
    Reanchored {
        /// The timeline's time at this PCR, where the new time base starts;
        /// the next PCR advances from here by its own delta.
        time: i128,
        /// The stream byte position of the packet.
        pos: u64,
        /// The timeline's time at the previous anchor.
        previous_time: i128,
        /// The previous anchor's stream byte position.
        previous_pos: u64,
        /// The report: [`PcrEvent::Discontinuity`], [`PcrEvent::PidChange`]
        /// or [`PcrEvent::Jump`].
        event: PcrEvent,
    },
    /// An unflagged PCR that stepped outside `max_step` in a confirming
    /// timeline ([`PcrTimeline::new_confirming`]) and was not adopted: the
    /// timeline stays at the anchor before it, and the next PCR decides. A
    /// next PCR carrying on from this value by a forward step within
    /// `max_step` confirms it: the timeline re-anchors on that PCR and reports
    /// [`PcrEvent::Jump`] at this packet's position. A next PCR back within
    /// `max_step` of the old anchor is an ordinary forward step of the old
    /// time base, and this PCR was a lone outlier.
    Unconfirmed {
        /// The stream byte position of the packet.
        pos: u64,
    },
}

/// How the timeline advances past its last PCR anchor.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Slope {
    /// No interval between two PCRs of one time base has been measured yet:
    /// bytes after the last PCR take its time until the next PCR arrives
    /// (ISO/IEC 13818-1 §2.7.2: two PCRs are needed to extrapolate byte
    /// delivery times, and they are at most 100 ms apart).
    Flat,
    /// The measured transport rate between two PCRs of the time base:
    /// `ticks` 27 MHz ticks per `bytes` bytes.
    Measured { ticks: i128, bytes: u64 },
}

/// The PCR timeline of one programme: the arrival time of every byte of its
/// transport stream, as defined by the PCRs on its `PCR_PID` (ISO/IEC
/// 13818-1 §2.4.2.3, §2.4.3.5, §2.4.4.9;
/// `private/specs-verified/mpeg/mpeg-ts/tables/h222_0/pcr.md`).
///
/// The byte whose last bit is the last bit of `program_clock_reference_base`
/// is at that PCR's time. Between two successive PCRs `i''` and `i'` of the
/// programme the time is linear by byte position at the transport rate
/// `(i' - i'') / (PCR(i') - PCR(i''))` (§2.4.2.3).
///
/// The timeline is bounded: it never waits for a PCR that has not arrived
/// yet, and it keeps only the anchors of the last [`push`](Self::push) plus
/// the one before them. [`time_at`](Self::time_at) is a pure query:
/// - it is `None` before the first PCR, for a byte older than the retained
///   anchors, and past the bytes ingested;
/// - a byte after the latest PCR is extrapolated at the last measured rate;
///   with only one PCR of the time base seen, it takes that PCR's time.
///
/// A later PCR may land earlier than an extrapolation already given out, so
/// successive answers can step back; a caller that needs a non-decreasing
/// clock holds its own last answer.
///
/// A PCR packet whose `discontinuity_indicator` is set, or whose PCR steps
/// back or forward by more than the caller's `max_step` from the previous one
/// (judged by [`pcr_step_exceeds`]), starts a new time base (§2.4.3.5): the
/// timeline re-anchors so it
/// continues from where it stood at that byte, using the rate measured
/// between the last two PCRs of the old time base (§2.4.2.3); when no such
/// interval was ever measured, the time holds at the anchor until the next
/// PCR, then is interpolated as usual. Each re-anchor, and each PCR that
/// cannot be read, is reported as a [`PcrEvent`].
///
/// Both the PCR value (a 42-bit clock) and the rate across the wrap go through
/// [`broadcast_common::clock33`], so a PCR wrap is an ordinary forward step.
/// Only PCRs on the PID named at construction (or by
/// [`set_pid`](Self::set_pid)) are read; any other PID's PCRs are ignored.
#[derive(Debug, Clone)]
pub struct PcrTimeline {
    pcr_pid: Pid,
    /// The largest unflagged forward PCR step followed as one time base.
    max_step: Duration,
    /// Bytes ingested so far: the stream position of the next byte pushed.
    ingested: u64,
    /// The PCR anchors available for interpolation, in stream order: the last
    /// anchor of the previous [`push`](Self::push) (when there was one)
    /// followed by every anchor ingested by the current push. Its capacity
    /// is released at the start of each push, so memory does not follow the
    /// largest push ever given.
    anchors: Vec<Anchor>,
    /// How the timeline advances past the last anchor.
    slope: Slope,
    /// The PCR PID changed since the last anchor: the next PCR re-anchors.
    pid_changed: bool,
    /// The event of the last [`next_anchor`](Self::next_anchor), when it
    /// started a new time base.
    last_event: Option<PcrEvent>,
    /// Whether an unflagged step outside `max_step` waits for the next PCR to
    /// confirm it before it re-anchors (see [`Self::new_confirming`]).
    confirm_jumps: bool,
    /// An unflagged PCR that stepped outside `max_step`, waiting for the next
    /// PCR to confirm it: its packet position and value.
    candidate: Option<(u64, Clock27)>,
    /// The position of the held-back candidate the last
    /// [`next_anchor`](Self::next_anchor) was given, when it adopted nothing.
    last_unconfirmed: Option<u64>,
    /// The time of the first PCR ingested.
    first_time: Option<i128>,
    /// The leading bytes of a TS packet the last push ended inside of.
    partial: [u8; TS_PACKET_SIZE],
    /// How many bytes of `partial` hold data.
    partial_len: usize,
}

impl PcrTimeline {
    /// A timeline for the programme whose PCRs are carried on `pcr_pid`
    /// (ISO/IEC 13818-1 §2.4.4.9 `PCR_PID`). An unflagged PCR step outside
    /// `0..=max_step` re-anchors like a flagged discontinuity (TR 101 290
    /// indicator 2.3b states 100 ms).
    #[must_use]
    pub fn new(pcr_pid: Pid, max_step: Duration) -> Self {
        Self {
            pcr_pid,
            max_step,
            ingested: 0,
            anchors: Vec::new(),
            slope: Slope::Flat,
            pid_changed: false,
            last_event: None,
            confirm_jumps: false,
            candidate: None,
            last_unconfirmed: None,
            first_time: None,
            partial: [0; TS_PACKET_SIZE],
            partial_len: 0,
        }
    }

    /// A timeline like [`PcrTimeline::new`] (`max_step` as there), except
    /// that an unflagged PCR step outside `0..=max_step` is not adopted on its
    /// own: the PCR is held back and the timeline stays at the anchor before
    /// it ([`Placement::Unconfirmed`]). The next PCR on the PID decides:
    ///
    /// - a forward step within `max_step` from the held-back value confirms
    ///   the jump: the timeline re-anchors on that next PCR and reports
    ///   [`PcrEvent::Jump`] at the held-back packet's position;
    /// - a value within `max_step` of the old anchor is an ordinary forward
    ///   step of the old time base: the held-back PCR was a lone outlier.
    ///
    /// A PCR with `discontinuity_indicator` set, or the first on a new
    /// `PCR_PID`, re-anchors at once, as in [`new`](Self::new).
    #[must_use]
    pub fn new_confirming(pcr_pid: Pid, max_step: Duration) -> Self {
        Self {
            confirm_jumps: true,
            ..Self::new(pcr_pid, max_step)
        }
    }

    /// The time of the first PCR ingested (its 27 MHz value), or `None`
    /// before any PCR.
    #[must_use]
    pub fn first_time(&self) -> Option<i128> {
        self.first_time
    }

    /// Read PCRs from `pcr_pid` from now on: the programme's `PCR_PID`
    /// changed (ISO/IEC 13818-1 §2.4.4.9). The first PCR on the new PID
    /// re-anchors the timeline so it continues from where it stood, reported
    /// as [`PcrEvent::PidChange`]; naming the current PID changes nothing.
    pub fn set_pid(&mut self, pcr_pid: Pid) {
        if pcr_pid != self.pcr_pid {
            self.pcr_pid = pcr_pid;
            self.pid_changed = !self.anchors.is_empty();
        }
    }

    /// The PID this timeline reads PCRs from.
    #[must_use]
    pub fn pcr_pid(&self) -> Pid {
        self.pcr_pid
    }

    /// The number of stream bytes ingested so far, in whole TS packets (the
    /// bytes of a packet still waiting for its end are not counted).
    #[must_use]
    pub fn ingested(&self) -> u64 {
        self.ingested
    }

    /// Ingest `data`, the next bytes of the transport stream, in pieces of
    /// any size: a TS packet split across pushes is completed by the next
    /// one, so stream byte positions stay exact. Every [`PcrEvent`] is handed
    /// to `on_event` in stream order.
    ///
    /// A packet on the PCR PID whose adaptation field carries a valid PCR
    /// (an extension below 300) is an anchor at byte index 10 of the packet
    /// ([`PCR_BASE_LAST_BYTE`]). Anchors are kept until the next `push`.
    pub fn push(&mut self, data: &[u8], mut on_event: impl FnMut(PcrEvent)) {
        let last = self.anchors.last().copied();
        self.anchors.clear();
        self.anchors.extend(last);
        self.anchors.shrink_to_fit();
        let mut rest = data;
        if self.partial_len > 0 {
            let take = (TS_PACKET_SIZE - self.partial_len).min(rest.len());
            self.partial[self.partial_len..self.partial_len + take].copy_from_slice(&rest[..take]);
            self.partial_len += take;
            rest = &rest[take..];
            if self.partial_len < TS_PACKET_SIZE {
                return;
            }
            self.partial_len = 0;
            let packet = self.partial;
            self.ingest_packet(&packet, &mut on_event);
        }
        let packets = rest.chunks_exact(TS_PACKET_SIZE);
        let tail = packets.remainder();
        for raw in packets {
            self.ingest_packet(raw, &mut on_event);
        }
        self.partial[..tail.len()].copy_from_slice(tail);
        self.partial_len = tail.len();
    }

    /// Ingest one whole 188-byte TS packet at the current stream position.
    fn ingest_packet(&mut self, raw: &[u8], on_event: &mut impl FnMut(PcrEvent)) {
        let start = self.ingested;
        self.ingested += TS_PACKET_SIZE as u64;
        let Ok(packet) = TsPacket::parse(raw) else {
            return;
        };
        if packet.header.pid != self.pcr_pid {
            return;
        }
        let field = match packet.adaptation_field() {
            None => return,
            Some(Err(_)) => {
                on_event(PcrEvent::MalformedAdaptationField { packet: start });
                return;
            }
            Some(Ok(field)) => field,
        };
        let Some(pcr) = field.pcr else {
            return;
        };
        let Ok(clock) = pcr.to_clock27() else {
            on_event(PcrEvent::InvalidPcr { packet: start });
            return;
        };
        if let Some(anchor) =
            self.next_anchor(start, clock, field.discontinuity_indicator, on_event)
        {
            self.first_time.get_or_insert(anchor.time);
            self.anchors.push(anchor);
        }
    }

    /// Place one PCR the caller has already read, without pushing the stream
    /// again: the PCR is read from the packet starting at stream byte index
    /// `packet` (the packet's first byte), its 27 MHz time is `clock` and its
    /// `discontinuity_indicator` is `discontinuity`. A caller that parses
    /// every packet itself knows which PID is its `PCR_PID` and places each
    /// PCR packet on that PID this way instead of handing the whole stream to
    /// [`push`](Self::push) a second time.
    ///
    /// The placement is the one `push` would make for that packet at that
    /// byte index: the first PCR anchors, a flagged PCR or a step outside
    /// `0..=max_step` re-anchors and a step within `max_step` is followed
    /// ([`Placement`]), and `ingested` advances to the packet's end. Every
    /// [`PcrEvent`] a [`push`](Self::push) of that packet would report is
    /// handed to `on_event`. One call is one [`push`](Self::push) of one
    /// packet for the anchor window too: the anchor of the call before is
    /// kept, older anchors are dropped, so [`time_at`](Self::time_at) answers
    /// between it and this PCR. As in `push`, after a re-anchor the anchor
    /// replaced is still the one a later [`time_at`](Self::time_at) query
    /// interpolates from until the next PCR.
    ///
    /// `None` is a PCR not placed and not reported: a `clock` outside the 27
    /// MHz clock (an extension of 300 or more, a value at or past
    /// [`broadcast_common::clock33::PCR_WRAP_27MHZ`]), as a wire PCR with an
    /// extension of 300 or more is ignored by `push`.
    pub fn place(
        &mut self,
        packet: u64,
        clock: Clock27,
        discontinuity: bool,
        on_event: &mut impl FnMut(PcrEvent),
    ) -> Option<Placement> {
        let last = self.anchors.last().copied();
        self.anchors.clear();
        self.anchors.extend(last);
        self.anchors.shrink_to_fit();
        self.ingested = self
            .ingested
            .max(packet.saturating_add(TS_PACKET_SIZE as u64));
        if clock.ticks() >= PCR_WRAP_27MHZ || !clock.is_valid() {
            return None;
        }
        let pos = packet.saturating_add(PCR_BASE_LAST_BYTE);
        let Some(anchor) = self.next_anchor(packet, clock, discontinuity, on_event) else {
            return Some(Placement::Unconfirmed { pos });
        };
        self.first_time.get_or_insert(anchor.time);
        self.anchors.push(anchor);
        let Some(previous) = last else {
            return Some(Placement::Anchored {
                time: anchor.time,
                pos: anchor.pos,
            });
        };
        match self.last_event {
            Some(event) => Some(Placement::Reanchored {
                time: anchor.time,
                pos,
                previous_time: previous.time,
                previous_pos: previous.pos,
                event,
            }),
            None => Some(Placement::Followed {
                time: anchor.time,
                pos,
                previous_time: previous.time,
                previous_pos: previous.pos,
            }),
        }
    }

    /// The anchor the timeline is at: its stream byte position and its time on
    /// the unwrapped 27 MHz clock, or `None` before the first PCR. After a
    /// re-anchor this is the anchor the new time base starts at: its time is
    /// the time the old time base reached at its byte position.
    #[must_use]
    pub fn anchor(&self) -> Option<(u64, i128)> {
        self.anchors.last().map(|anchor| (anchor.pos, anchor.time))
    }

    /// The arrival time of stream byte `pos`, on the unwrapped 27 MHz clock
    /// (ISO/IEC 13818-1 §2.4.2.3): `None` before the first PCR, for a byte
    /// older than the anchors this timeline retains, and past the bytes
    /// ingested.
    #[must_use]
    pub fn time_at(&self, pos: u64) -> Option<i128> {
        if pos > self.ingested {
            return None;
        }
        let upper = self.anchors.partition_point(|anchor| anchor.pos <= pos);
        let lo = *self.anchors.get(upper.checked_sub(1)?)?;
        Some(match self.anchors.get(upper) {
            Some(hi) if hi.pos > lo.pos && hi.time > lo.time => {
                lo.time
                    + (hi.time - lo.time) * i128::from(pos - lo.pos) / i128::from(hi.pos - lo.pos)
            }
            Some(_) => lo.time,
            None => self.extrapolate(lo, pos),
        })
    }

    /// The time at `pos` after the last anchor `from`, by the current slope.
    fn extrapolate(&self, from: Anchor, pos: u64) -> i128 {
        let ahead = i128::from(pos.saturating_sub(from.pos));
        match self.slope {
            Slope::Flat => from.time,
            Slope::Measured { ticks, bytes } if bytes > 0 => {
                from.time + ticks * ahead / i128::from(bytes)
            }
            Slope::Measured { .. } => from.time,
        }
    }

    /// The anchor for the PCR `pcr` read from the packet starting at stream
    /// byte `packet`, flagged or not by `discontinuity`. Returns `None` when
    /// the PCR is a held-back candidate ([`Self::new_confirming`]); the
    /// previous anchor is then the one the timeline stays at.
    fn next_anchor(
        &mut self,
        packet: u64,
        pcr: Clock27,
        discontinuity: bool,
        on_event: &mut impl FnMut(PcrEvent),
    ) -> Option<Anchor> {
        let pos = packet + PCR_BASE_LAST_BYTE;
        self.last_event = None;
        self.last_unconfirmed = None;
        let Some(prev) = self.anchors.last().copied() else {
            self.candidate = None;
            return Some(Anchor {
                pos,
                time: i128::from(pcr.ticks()),
                pcr,
            });
        };
        let event = if core::mem::take(&mut self.pid_changed) {
            Some(PcrEvent::PidChange { packet })
        } else if discontinuity {
            Some(PcrEvent::Discontinuity { packet })
        } else {
            self.confirmed_jump(packet, prev, pcr)
        };
        if let Some(event) = event {
            self.candidate = None;
            on_event(event);
            self.last_event = Some(event);
            let time = self.extrapolate(prev, pos);
            return Some(Anchor { pos, time, pcr });
        }
        if self.confirm_jumps && pcr_step_exceeds(prev.pcr, pcr, self.max_step) {
            self.candidate = Some((packet, pcr));
            self.last_unconfirmed = Some(packet);
            return None;
        }
        let time = prev.time + i128::from(prev.pcr.signed_distance_to(pcr));
        if pos > prev.pos {
            self.slope = Slope::Measured {
                ticks: time - prev.time,
                bytes: pos - prev.pos,
            };
        }
        Some(Anchor { pos, time, pcr })
    }

    /// The [`PcrEvent::Jump`] a PCR `pcr` from the packet at stream byte
    /// `packet` confirms, after `prev`, or `None`.
    ///
    /// In confirming mode a held-back candidate is confirmed when `pcr` carries
    /// on from it: a forward step within `max_step`, whose event names the
    /// held-back packet. Otherwise an unflagged step outside `max_step` is a
    /// jump in non-confirming mode and is held back in confirming mode.
    fn confirmed_jump(&mut self, packet: u64, prev: Anchor, pcr: Clock27) -> Option<PcrEvent> {
        if self.confirm_jumps {
            if let Some((held, held_pcr)) = self.candidate {
                let onward = held_pcr.signed_distance_to(pcr);
                if onward > 0
                    && u64::try_from(onward).is_ok_and(|step| step <= step_ticks(self.max_step))
                {
                    return Some(PcrEvent::Jump { packet: held });
                }
            }
            None
        } else if pcr_step_exceeds(prev.pcr, pcr, self.max_step) {
            Some(PcrEvent::Jump { packet })
        } else {
            None
        }
    }
}

/// `duration` in 27 MHz ticks, the bound [`pcr_step_exceeds`] compares against.
fn step_ticks(duration: Duration) -> u64 {
    (duration.as_micros() as u64).saturating_mul(PCR_HZ) / MICROS_PER_SEC
}

#[cfg(test)]
mod tests {
    use super::*;
    use broadcast_common::clock33::PCR_WRAP_27MHZ;

    const TICKS_PER_MS: u64 = PCR_HZ / 1_000;
    const LIMIT: Duration = Duration::from_millis(100);

    fn at(ms: u64) -> Clock27 {
        Clock27::from_27mhz(ms * TICKS_PER_MS).expect("in range")
    }

    #[test]
    fn step_is_signed_wrap_safe_and_strict() {
        assert!(!pcr_step_exceeds(at(0), at(100), LIMIT));
        assert!(pcr_step_exceeds(at(0), at(101), LIMIT));
        assert!(pcr_step_exceeds(at(100), at(0), LIMIT));
        assert!(pcr_step_exceeds(at(101), at(0), LIMIT));
        let before_wrap =
            Clock27::from_27mhz(PCR_WRAP_27MHZ - 10 * TICKS_PER_MS).expect("in range");
        assert!(!pcr_step_exceeds(before_wrap, at(50), LIMIT));
        assert!(pcr_step_exceeds(before_wrap, at(200), LIMIT));
        assert!(pcr_step_exceeds(
            at(0),
            at(1_000),
            Duration::from_millis(500)
        ));
        assert!(!pcr_step_exceeds(at(0), at(1_000), Duration::from_secs(1)));
    }

    #[test]
    fn a_backward_step_of_any_size_exceeds_and_a_forward_step_across_the_wrap_does_not() {
        assert!(pcr_step_exceeds(at(50), at(0), LIMIT));
        assert!(pcr_step_exceeds(at(1), at(0), LIMIT));
        let before_wrap = Clock27::from_27mhz(PCR_WRAP_27MHZ - 20 * TICKS_PER_MS).expect("range");
        assert!(!pcr_step_exceeds(before_wrap, at(30), LIMIT));
        assert!(pcr_step_exceeds(at(30), before_wrap, LIMIT));
        assert!(!pcr_step_exceeds(at(7), at(7), LIMIT));
    }

    const PROGRAMME: Pid = Pid::from_const(0x0100);
    /// The largest unflagged PCR step the timeline follows: TR 101 290's
    /// 100 ms.
    const MAX_STEP: Duration = LIMIT;
    const OTHER: Pid = Pid::from_const(0x0200);
    /// 40 ms on the 27 MHz clock.
    const FRAME_40MS: u64 = 40 * TICKS_PER_MS;
    /// One hour on the 27 MHz clock.
    const ONE_HOUR: u64 = 3_600 * PCR_HZ;

    /// A TS packet on `pid` carrying `pcr` (27 MHz ticks), adaptation-field
    /// only, optionally with `discontinuity_indicator` set.
    fn pcr_packet(pid: Pid, pcr_27mhz: u64, discontinuity: bool) -> [u8; TS_PACKET_SIZE] {
        let mut pkt = [0xFFu8; TS_PACKET_SIZE];
        pkt[0] = 0x47;
        pkt[1] = 0x40 | u8::try_from(pid.value() >> 8).unwrap_or(0);
        pkt[2] = u8::try_from(pid.value() & 0xFF).unwrap_or(0);
        pkt[3] = 0x20;
        pkt[4] = 183;
        pkt[5] = if discontinuity { 0x90 } else { 0x10 };
        let pcr = crate::ts::Pcr::from_27mhz(pcr_27mhz).expect("a valid PCR");
        pkt[6..12].copy_from_slice(&pcr.to_field_bytes());
        pkt
    }

    /// A payload TS packet on `pid` with no PCR.
    fn plain_packet(pid: Pid) -> [u8; TS_PACKET_SIZE] {
        let mut pkt = [0xFFu8; TS_PACKET_SIZE];
        pkt[0] = 0x47;
        pkt[1] = u8::try_from(pid.value() >> 8).unwrap_or(0);
        pkt[2] = u8::try_from(pid.value() & 0xFF).unwrap_or(0);
        pkt[3] = 0x10;
        pkt
    }

    /// A stream of `count` TS packets on `PROGRAMME` with a PCR anchor at the
    /// given `(packet index, 27 MHz value, discontinuity)` positions.
    fn stream(count: usize, anchors: &[(usize, u64, bool)]) -> Vec<u8> {
        let mut out = Vec::with_capacity(count * TS_PACKET_SIZE);
        for index in 0..count {
            match anchors.iter().find(|(at, _, _)| *at == index) {
                Some((_, pcr, disc)) => out.extend_from_slice(&pcr_packet(PROGRAMME, *pcr, *disc)),
                None => out.extend_from_slice(&plain_packet(PROGRAMME)),
            }
        }
        out
    }

    /// Byte index of the last bit of the PCR base of packet `index`.
    fn anchor_pos(index: usize) -> u64 {
        (index as u64) * (TS_PACKET_SIZE as u64) + PCR_BASE_LAST_BYTE
    }

    #[test]
    fn the_time_of_a_pcr_byte_is_its_pcr_and_between_two_pcrs_it_is_linear_by_byte() {
        // Anchors at packets 1, 5 and 9: 90 kHz PCR values 1000, 1040 and
        // 1080, on the 27 MHz clock (base * 300).
        let data = stream(
            20,
            &[
                (1, 1_000 * 300, false),
                (5, 1_040 * 300, false),
                (9, 1_080 * 300, false),
            ],
        );
        let mut timeline = PcrTimeline::new(PROGRAMME, MAX_STEP);
        timeline.push(&data, ignore);
        assert_eq!(timeline.time_at(0), None, "a byte before the first PCR");
        assert_eq!(timeline.time_at(anchor_pos(1)), Some(1_000 * 300));
        assert_eq!(timeline.time_at(anchor_pos(5)), Some(1_040 * 300));
        // Byte 1316 lies between anchor 5 (pos 950) and anchor 9 (pos 1702):
        // 1040*300 + 40*300 * (1316 - 950) / (1702 - 950) = 317740.4.
        assert_eq!(
            timeline.time_at(1316),
            Some(1_040 * 300 + 40 * 300 * (1316 - anchor_pos(5)) as i128 / 752)
        );
        // Past the latest PCR the time extrapolates at the measured rate
        // (40 ticks per 752 bytes): 1080*300 + 12000 * (3000 - 1702) / 752.
        assert_eq!(
            timeline.time_at(3000),
            Some(1_080 * 300 + 12000 * (3000 - anchor_pos(9)) as i128 / 752)
        );
    }

    #[test]
    fn only_pcrs_on_the_named_pid_are_read() {
        // Two programmes 40 ms apart: A's PCR base starts at 0, B's at 10 h.
        // Interleaved in one transport stream, each timeline sees only its
        // own PCRs.
        let hour_10 = 10 * ONE_HOUR;
        let mut data = Vec::new();
        data.extend_from_slice(&pcr_packet(PROGRAMME, 0, false));
        data.extend_from_slice(&pcr_packet(OTHER, hour_10, false));
        data.extend_from_slice(&pcr_packet(PROGRAMME, FRAME_40MS, false));
        data.extend_from_slice(&pcr_packet(OTHER, hour_10 + FRAME_40MS, false));

        let mut a = PcrTimeline::new(PROGRAMME, MAX_STEP);
        a.push(&data, ignore);
        let a_start = a.time_at(anchor_pos(0)).expect("a first PCR");
        let a_end = a.time_at(anchor_pos(2)).expect("A's second PCR");
        assert_eq!(a_end - a_start, i128::from(FRAME_40MS));

        let mut b = PcrTimeline::new(OTHER, MAX_STEP);
        b.push(&data, ignore);
        let b_start = b.time_at(anchor_pos(1)).expect("B's first PCR");
        let b_end = b.time_at(anchor_pos(3)).expect("B's second PCR");
        assert_eq!(b_end - b_start, i128::from(FRAME_40MS));
        assert_eq!(b_start - a_start, i128::from(hour_10));
    }

    #[test]
    fn a_flagged_forward_jump_reanchors_without_a_jump_in_the_timeline() {
        // 1000 -> 1040 ticks (40 ticks over 4 packets = 752 bytes), then a
        // flagged PCR one hour ahead of the old time base, then 40 ticks on
        // from the new base.
        let data = stream(
            16,
            &[
                (1, 1_000 * 300, false),
                (5, 1_040 * 300, false),
                (9, 1_040 * 300 + ONE_HOUR, true),
                (13, 1_040 * 300 + ONE_HOUR + 40 * 300, false),
            ],
        );
        let mut timeline = PcrTimeline::new(PROGRAMME, MAX_STEP);
        timeline.push(&data, ignore);
        let t1 = timeline.time_at(anchor_pos(5)).expect("time");
        let t_jump = timeline.time_at(anchor_pos(9)).expect("time");
        let t_next = timeline.time_at(anchor_pos(13)).expect("time");
        // The flagged PCR continues the old time base's rate (40 90 kHz ticks
        // = 12 000 27 MHz ticks over 752 bytes): 4 packets on = 12 000 ticks.
        assert_eq!(t_jump - t1, 12_000);
        // Following PCRs advance from the new base: 40 90 kHz ticks on.
        assert_eq!(t_next - t_jump, 12_000);
    }

    /// The timeline of `data` at anchors 1, 5, 9 and 13, and the events it
    /// reported.
    fn four_anchor_times(data: &[u8]) -> ([i128; 4], Vec<PcrEvent>) {
        let mut timeline = PcrTimeline::new(PROGRAMME, MAX_STEP);
        let mut events = Vec::new();
        timeline.push(data, |event| events.push(event));
        let times = [1, 5, 9, 13].map(|index| timeline.time_at(anchor_pos(index)).expect("time"));
        (times, events)
    }

    #[test]
    fn an_unflagged_forward_jump_past_max_step_reanchors_without_a_jump() {
        let data = stream(
            16,
            &[
                (1, 1_000 * 300, false),
                (5, 1_040 * 300, false),
                (9, 1_040 * 300 + ONE_HOUR, false),
                (13, 1_040 * 300 + ONE_HOUR + 40 * 300, false),
            ],
        );
        let ([_, t5, t9, t13], events) = four_anchor_times(&data);
        assert_eq!(
            events,
            [PcrEvent::Jump {
                packet: 9 * TS_PACKET_SIZE as u64
            }]
        );
        assert_eq!(t9 - t5, 12_000, "the old rate carries across the jump");
        assert_eq!(t13 - t9, 12_000, "the new base advances by its own deltas");
    }

    #[test]
    fn an_unflagged_step_back_reanchors_and_the_time_continues() {
        let data = stream(
            16,
            &[
                (1, 1_000 * 300, false),
                (5, 1_040 * 300, false),
                (9, 500 * 300, false),
                (13, 540 * 300, false),
            ],
        );
        let ([_, t5, t9, t13], events) = four_anchor_times(&data);
        assert_eq!(
            events,
            [PcrEvent::Jump {
                packet: 9 * TS_PACKET_SIZE as u64
            }]
        );
        assert_eq!(t9 - t5, 12_000, "the old rate carries across the step back");
        assert_eq!(t13 - t9, 12_000, "the new base advances by its own deltas");
    }

    #[test]
    fn a_forward_step_within_max_step_is_followed() {
        let data = stream(
            16,
            &[
                (1, 1_000 * 300, false),
                (5, 1_040 * 300, false),
                (9, 1_040 * 300 + 2 * FRAME_40MS, false),
                (13, 1_040 * 300 + 2 * FRAME_40MS + 40 * 300, false),
            ],
        );
        let ([_, t5, t9, _], events) = four_anchor_times(&data);
        assert_eq!(events, []);
        assert_eq!(t9 - t5, i128::from(2 * FRAME_40MS));
    }

    /// The post-anchor rate, in 27 MHz ticks per byte, of a 5 Mbit/s stream
    /// (PCR every 20 packets) whose PCR at packet `reanchor` is flagged, read
    /// over 3000 bytes after the re-anchor before the next PCR arrives.
    fn post_anchor_rate_at_5_mbit(reanchor: usize) -> f64 {
        const TICKS_PER_20_PACKETS: u64 = 162_432;
        let anchors: Vec<(usize, u64, bool)> = (0..=reanchor / 20)
            .map(|k| {
                let index = k * 20;
                let flagged = index == reanchor;
                let base = if flagged { 7 * ONE_HOUR } else { 0 };
                (index, base + k as u64 * TICKS_PER_20_PACKETS, flagged)
            })
            .collect();
        let data = stream(reanchor + 19, &anchors);
        let mut timeline = PcrTimeline::new(PROGRAMME, MAX_STEP);
        timeline.push(&data, ignore);
        let from = anchor_pos(reanchor);
        let at = |pos| timeline.time_at(pos).expect("time");
        (at(from + 3000) - at(from)) as f64 / 3000.0
    }

    #[test]
    fn a_5_mbit_stream_reanchored_after_a_measured_interval_keeps_its_rate() {
        const TRUE_TICKS_PER_BYTE: f64 = 27_000_000.0 * 8.0 / 5_000_000.0;
        let rate = post_anchor_rate_at_5_mbit(40);
        assert!(
            (rate - TRUE_TICKS_PER_BYTE).abs() / TRUE_TICKS_PER_BYTE < 0.01,
            "{rate} ticks per byte vs {TRUE_TICKS_PER_BYTE}"
        );
    }

    #[test]
    fn set_pid_reanchors_on_the_new_pid_continuing_from_the_last_time() {
        let mut data = stream(16, &[(1, 1_000 * 300, false), (5, 1_040 * 300, false)]);
        data[9 * TS_PACKET_SIZE..10 * TS_PACKET_SIZE].copy_from_slice(&pcr_packet(
            OTHER,
            10 * ONE_HOUR,
            false,
        ));
        data[13 * TS_PACKET_SIZE..14 * TS_PACKET_SIZE].copy_from_slice(&pcr_packet(
            OTHER,
            10 * ONE_HOUR + 40 * 300,
            false,
        ));
        let mut timeline = PcrTimeline::new(PROGRAMME, MAX_STEP);
        let mut events = Vec::new();
        timeline.push(&data[..8 * TS_PACKET_SIZE], |event| events.push(event));
        timeline.set_pid(OTHER);
        assert_eq!(timeline.pcr_pid(), OTHER);
        timeline.push(&data[8 * TS_PACKET_SIZE..], |event| events.push(event));
        assert_eq!(
            events,
            [PcrEvent::PidChange {
                packet: 9 * TS_PACKET_SIZE as u64
            }]
        );
        let at = |index| timeline.time_at(anchor_pos(index)).expect("time");
        assert_eq!(at(9) - at(5), 12_000, "the old rate carries to the new PID");
        assert_eq!(at(13) - at(9), 12_000, "then the new PID's own deltas");
        timeline.set_pid(OTHER);
        let mut later = Vec::new();
        timeline.push(
            &pcr_packet(OTHER, 10 * ONE_HOUR + 80 * 300, false),
            |event| {
                later.push(event);
            },
        );
        assert_eq!(later, [], "setting the same PID again changes nothing");
    }

    #[test]
    fn a_discontinuity_at_the_second_pcr_holds_until_the_next_pcr() {
        // The second PCR is flagged and no interval has been measured: the
        // timeline holds at the anchor until the next PCR arrives.
        let data = stream(
            16,
            &[
                (1, 1_000 * 300, false),
                (5, 0, true),
                (9, 40 * 300, false),
                (13, 80 * 300, false),
            ],
        );
        let mut timeline = PcrTimeline::new(PROGRAMME, MAX_STEP);
        // Up to and including the flagged PCR (packets 0..=7): the new time
        // base has only its first PCR so far.
        timeline.push(&data[..8 * TS_PACKET_SIZE], ignore);
        let t1 = timeline.time_at(anchor_pos(1)).expect("time");
        let t_disc = timeline.time_at(anchor_pos(5)).expect("time");
        assert_eq!(
            t_disc, t1,
            "a re-anchor continues from where the timeline stood"
        );
        let mid = timeline.time_at(anchor_pos(5) + 100).expect("time");
        assert_eq!(mid, t_disc, "no rate is invented before the next PCR");
        // The second PCR of the new base lands at its own PCR delta.
        timeline.push(&data[8 * TS_PACKET_SIZE..], ignore);
        let t9 = timeline.time_at(anchor_pos(9)).expect("time");
        assert_eq!(t9 - t_disc, 40 * 300, "the next PCR advances by its delta");
    }

    #[test]
    fn a_late_pcr_moves_an_overshot_extrapolation_back_and_time_at_is_pure() {
        // Anchors at packets 1 and 5: 1000 and 1040 90 kHz ticks, 12 000
        // 27 MHz ticks over 752 bytes.
        let first = stream(12, &[(1, 1_000 * 300, false), (5, 1_040 * 300, false)]);
        let mut timeline = PcrTimeline::new(PROGRAMME, MAX_STEP);
        timeline.push(&first, ignore);
        let extrapolated = timeline.time_at(2000).expect("time");
        assert_eq!(
            extrapolated,
            1_040 * 300 + 12_000 * (2000 - anchor_pos(5)) as i128 / 752
        );

        // A later push carries a PCR at packet index 9 of the push (overall
        // packet 21) only 6000 27 MHz ticks after the second anchor: earlier
        // than the extrapolation (40 ticks per packet) had put it.
        let tail = stream(80, &[(9, 1_040 * 300 + 20 * 300, false)]);
        let new_anchor = 12 * (TS_PACKET_SIZE as u64) + anchor_pos(9);
        timeline.push(&tail, ignore);
        // The new PCR lands at 1040*300 + 6000: byte 2000 is now interpolated
        // between the second anchor and it, earlier than the extrapolation,
        // and asking again gives the same answer.
        let interpolated = 1_040 * 300 + 6_000 * (2000 - anchor_pos(5)) as i128 / 3008;
        assert!(interpolated < extrapolated);
        assert_eq!(timeline.time_at(2000), Some(interpolated));
        assert_eq!(timeline.time_at(2000), Some(interpolated));
        // Further on, the timeline (now 6000 ticks per 3008 bytes) passes the
        // overshot value.
        let caught_up = timeline.time_at(10_000).expect("time");
        let raw = 1_040 * 300 + 6_000 + 6_000 * (10_000 - new_anchor) as i128 / 3008;
        assert!(raw > extrapolated, "{raw} vs {extrapolated}");
        assert_eq!(caught_up, raw);
    }

    #[test]
    fn a_pcr_wrap_is_a_forward_step_and_the_time_does_not_go_back() {
        let start = PCR_WRAP_27MHZ - 10 * 300;
        let data = stream(10, &[(1, start, false), (5, 10 * 300, false)]);
        let mut timeline = PcrTimeline::new(PROGRAMME, MAX_STEP);
        timeline.push(&data, ignore);
        let t1 = timeline.time_at(anchor_pos(1)).expect("time");
        let t2 = timeline.time_at(anchor_pos(5)).expect("time");
        assert_eq!(t2 - t1, 20 * 300);
    }

    fn ignore(_: PcrEvent) {}

    /// A PCR packet whose `program_clock_reference_extension` is 511, outside
    /// the 0..=299 the 27 MHz clock allows (ISO/IEC 13818-1 §2.4.3.5).
    fn invalid_pcr_packet(pid: Pid) -> [u8; TS_PACKET_SIZE] {
        let mut pkt = pcr_packet(pid, 0, false);
        pkt[10] |= 0x01;
        pkt[11] = 0xFF;
        pkt
    }

    /// A packet on `pid` whose adaptation field sets `PCR_flag` but is too
    /// short to hold the PCR.
    fn malformed_af_packet(pid: Pid) -> [u8; TS_PACKET_SIZE] {
        let mut pkt = pcr_packet(pid, 0, false);
        pkt[4] = 1;
        pkt
    }

    #[test]
    fn time_at_is_none_before_the_first_pcr_past_the_ingested_bytes_and_older_than_the_window() {
        let mut timeline = PcrTimeline::new(PROGRAMME, MAX_STEP);
        assert_eq!(timeline.time_at(0), None, "no PCR ingested");
        let data = stream(
            12,
            &[
                (2, 1_000 * 300, false),
                (6, 1_040 * 300, false),
                (10, 1_080 * 300, false),
            ],
        );
        timeline.push(&data[..8 * TS_PACKET_SIZE], ignore);
        assert_eq!(timeline.time_at(0), None, "before the first PCR");
        assert_eq!(timeline.time_at(anchor_pos(2)), Some(1_000 * 300));
        assert_eq!(
            timeline.time_at(timeline.ingested() + 1),
            None,
            "past the ingested bytes"
        );
        timeline.push(&data[8 * TS_PACKET_SIZE..], ignore);
        assert_eq!(
            timeline.time_at(anchor_pos(2)),
            None,
            "older than the retained window"
        );
        assert_eq!(timeline.time_at(anchor_pos(6)), Some(1_040 * 300));
        assert_eq!(timeline.time_at(anchor_pos(10)), Some(1_080 * 300));
    }

    #[test]
    fn reanchors_and_unreadable_pcrs_are_reported_as_events() {
        let mut data = stream(
            10,
            &[
                (1, 1_000 * 300, false),
                (3, 1_040 * 300, false),
                (5, 1_080 * 300, true),
            ],
        );
        data[7 * TS_PACKET_SIZE..8 * TS_PACKET_SIZE]
            .copy_from_slice(&invalid_pcr_packet(PROGRAMME));
        data[8 * TS_PACKET_SIZE..9 * TS_PACKET_SIZE]
            .copy_from_slice(&malformed_af_packet(PROGRAMME));
        let mut timeline = PcrTimeline::new(PROGRAMME, MAX_STEP);
        let mut events = Vec::new();
        timeline.push(&data, |event| events.push(event));
        let packet = |index: u64| index * TS_PACKET_SIZE as u64;
        assert_eq!(
            events,
            [
                PcrEvent::Discontinuity { packet: packet(5) },
                PcrEvent::InvalidPcr { packet: packet(7) },
                PcrEvent::MalformedAdaptationField { packet: packet(8) },
            ]
        );
        assert_eq!(alloc::format!("{}", events[0]), "discontinuity");
        assert_eq!(events[1].name(), "invalid_pcr");
        assert_eq!(events[2].packet(), packet(8));
    }

    #[test]
    fn a_push_split_mid_packet_carries_the_partial_packet() {
        let data = stream(
            20,
            &[
                (1, 1_000 * 300, false),
                (5, 1_040 * 300, false),
                (9, 1_080 * 300, false),
                (13, 1_120 * 300, false),
            ],
        );
        let mut whole = PcrTimeline::new(PROGRAMME, MAX_STEP);
        whole.push(&data, ignore);
        for split in [100, 950, 1_317, 2_000] {
            let mut parts = PcrTimeline::new(PROGRAMME, MAX_STEP);
            parts.push(&data[..split], ignore);
            parts.push(&data[split..], ignore);
            assert_eq!(parts.ingested(), whole.ingested(), "split at {split}");
            for pos in (split as u64..whole.ingested()).step_by(97) {
                assert_eq!(
                    parts.time_at(pos),
                    whole.time_at(pos),
                    "split at {split}, byte {pos}"
                );
            }
        }
    }

    #[test]
    fn a_large_push_does_not_keep_its_anchor_capacity() {
        let many: Vec<(usize, u64, bool)> = (0..1_000)
            .map(|index| (index, index as u64 * 300, false))
            .collect();
        let mut timeline = PcrTimeline::new(PROGRAMME, MAX_STEP);
        timeline.push(&stream(1_000, &many), ignore);
        assert!(timeline.anchors.capacity() >= 1_000);
        timeline.push(&plain_packet(PROGRAMME), ignore);
        assert!(
            timeline.anchors.capacity() <= 1,
            "capacity {} after a small push",
            timeline.anchors.capacity()
        );
    }

    #[test]
    fn placing_each_pcr_packet_gives_the_same_times_as_pushing_the_stream() {
        let data = stream(
            20,
            &[
                (1, 1_000 * 300, false),
                (5, 1_040 * 300, false),
                (9, 1_080 * 300, false),
                (13, 1_120 * 300, false),
            ],
        );
        let mut pushed = PcrTimeline::new(PROGRAMME, MAX_STEP);
        pushed.push(&data, ignore);
        let mut placed = PcrTimeline::new(PROGRAMME, MAX_STEP);
        let clock = |ticks: u64| Clock27::from_27mhz(ticks).expect("in range");
        for (index, ticks) in [
            (1, 1_000 * 300),
            (5, 1_040 * 300),
            (9, 1_080 * 300),
            (13, 1_120 * 300),
        ] {
            let packet = index as u64 * TS_PACKET_SIZE as u64;
            let placement = placed
                .place(packet, clock(ticks), false, &mut ignore)
                .unwrap_or_else(|| panic!("packet {index} is placed"));
            let expected = if index == 1 {
                Placement::Anchored {
                    time: 1_000 * 300,
                    pos: anchor_pos(1),
                }
            } else {
                Placement::Followed {
                    time: i128::from(ticks),
                    pos: anchor_pos(index),
                    previous_time: i128::from(ticks - 40 * 300),
                    previous_pos: anchor_pos(index - 4),
                }
            };
            assert_eq!(placement, expected, "packet {index}");
        }
        assert_eq!(
            placed.ingested(),
            (13 + 1) * TS_PACKET_SIZE as u64,
            "place advances ingested past the packet"
        );
        for pos in [anchor_pos(9), anchor_pos(9) + 1, anchor_pos(13)] {
            assert_eq!(
                placed.time_at(pos),
                pushed.time_at(pos),
                "byte {pos}, from the anchor before the last, is the same as a push"
            );
        }
        assert_eq!(
            placed.time_at(3000),
            None,
            "a byte past the packet placed is past the ingested bytes"
        );
        for pos in [0, anchor_pos(1), anchor_pos(5), anchor_pos(9) - 1, 1316] {
            assert_eq!(
                placed.time_at(pos),
                None,
                "byte {pos} is older than the window"
            );
        }
    }

    #[test]
    fn a_placed_reanchor_reports_its_event_and_continues_from_the_old_time() {
        let mut timeline = PcrTimeline::new(PROGRAMME, MAX_STEP);
        let packet = |index: u64| index * TS_PACKET_SIZE as u64;
        let clock = |ticks: u64| Clock27::from_27mhz(ticks).expect("in range");
        timeline.place(packet(1), clock(1_000 * 300), false, &mut ignore);
        timeline.place(packet(5), clock(1_040 * 300), false, &mut ignore);
        let mut events = Vec::new();
        let jumped = timeline.place(packet(9), clock(1_040 * 300 + ONE_HOUR), false, &mut |e| {
            events.push(e)
        });
        assert_eq!(
            jumped,
            Some(Placement::Reanchored {
                time: 1_040 * 300 + 12_000,
                pos: anchor_pos(9),
                previous_time: 1_040 * 300,
                previous_pos: anchor_pos(5),
                event: PcrEvent::Jump { packet: packet(9) },
            }),
            "the anchor holds the time the old base stood at, one interval of its rate on"
        );
        assert_eq!(events, [PcrEvent::Jump { packet: packet(9) }]);
        events.clear();
        let flagged = timeline.place(packet(13), clock(0), true, &mut |e| events.push(e));
        assert_eq!(
            flagged,
            Some(Placement::Reanchored {
                time: 1_040 * 300 + 2 * 12_000,
                pos: anchor_pos(13),
                previous_time: 1_040 * 300 + 12_000,
                previous_pos: anchor_pos(9),
                event: PcrEvent::Discontinuity { packet: packet(13) },
            }),
            "the flagged PCR continues from the jump anchor at the measured rate"
        );
        assert_eq!(events, [PcrEvent::Discontinuity { packet: packet(13) }]);
        assert_eq!(
            timeline.place(packet(17), clock(40 * 300), false, &mut ignore),
            Some(Placement::Followed {
                time: 40 * 300 + 1_040 * 300 + 2 * 12_000,
                pos: anchor_pos(17),
                previous_time: 1_040 * 300 + 2 * 12_000,
                previous_pos: anchor_pos(13),
            }),
            "the next PCR advances from the re-anchor by its own 40 tick delta"
        );
    }

    #[test]
    fn place_after_set_pid_reports_the_pid_change() {
        let mut timeline = PcrTimeline::new(PROGRAMME, MAX_STEP);
        let packet = |index: u64| index * TS_PACKET_SIZE as u64;
        let clock = |ticks: u64| Clock27::from_27mhz(ticks).expect("in range");
        timeline.place(packet(1), clock(1_000 * 300), false, &mut ignore);
        timeline.place(packet(5), clock(1_040 * 300), false, &mut ignore);
        timeline.set_pid(OTHER);
        let mut events = Vec::new();
        assert_eq!(
            timeline.place(packet(9), clock(10 * ONE_HOUR), false, &mut |e| events
                .push(e)),
            Some(Placement::Reanchored {
                time: 1_040 * 300 + 12_000,
                pos: anchor_pos(9),
                previous_time: 1_040 * 300,
                previous_pos: anchor_pos(5),
                event: PcrEvent::PidChange { packet: packet(9) },
            }),
            "the new PID's first PCR re-anchors"
        );
        assert_eq!(events, [PcrEvent::PidChange { packet: packet(9) }]);
    }

    #[test]
    fn a_placed_clock_off_the_27_mhz_clock_is_not_placed() {
        let mut timeline = PcrTimeline::new(PROGRAMME, MAX_STEP);
        let packet = |index: u64| index * TS_PACKET_SIZE as u64;
        let clock = |ticks: u64| Clock27::from_27mhz(ticks).expect("in range");
        timeline.place(packet(1), clock(1_000 * 300), false, &mut ignore);
        let mut events = Vec::new();
        let off_clock = Clock27::from_wire_parts(1_040, 300);
        assert_eq!(
            timeline.place(packet(5), off_clock, false, &mut |e| events.push(e)),
            None,
            "a clock with an extension of 300 is not on the 27 MHz clock"
        );
        assert_eq!(events, []);
        assert_eq!(
            timeline.time_at(anchor_pos(1)),
            Some(1_000 * 300),
            "the timeline is unchanged"
        );
    }

    #[test]
    fn a_confirming_timeline_holds_an_unflagged_jump_until_the_next_pcr() {
        let packet = |index: u64| index * TS_PACKET_SIZE as u64;
        let clock = |ticks: u64| Clock27::from_27mhz(ticks).expect("in range");
        let fresh = || {
            let mut timeline = PcrTimeline::new_confirming(PROGRAMME, MAX_STEP);
            timeline.place(packet(0), clock(0), false, &mut ignore);
            timeline.place(packet(1), clock(100_000), false, &mut ignore);
            timeline
        };
        let jumped = 100_000
            + u64::try_from(MAX_STEP.as_micros()).expect("fits") * PCR_HZ / MICROS_PER_SEC
            + 1;

        let mut back = fresh();
        let mut events = Vec::new();
        assert_eq!(
            back.place(packet(2), clock(jumped), false, &mut |e| events.push(e)),
            Some(Placement::Unconfirmed { pos: anchor_pos(2) }),
            "the outlier is held back"
        );
        assert_eq!(events, [], "nothing is reported for a lone outlier");
        assert_eq!(back.anchor(), Some((anchor_pos(1), 100_000)));
        assert_eq!(
            back.place(packet(3), clock(200_000), false, &mut |e| events.push(e)),
            Some(Placement::Followed {
                time: 200_000,
                pos: anchor_pos(3),
                previous_time: 100_000,
                previous_pos: anchor_pos(1),
            }),
            "the next PCR on the old timeline is an ordinary forward step"
        );
        assert_eq!(events, []);

        let mut confirm = fresh();
        assert_eq!(
            confirm.place(packet(2), clock(jumped), false, &mut ignore),
            Some(Placement::Unconfirmed { pos: anchor_pos(2) })
        );
        match confirm.place(packet(3), clock(jumped + 2_000), false, &mut ignore) {
            Some(Placement::Reanchored {
                event: PcrEvent::Jump { packet: at },
                ..
            }) => assert_eq!(
                at,
                packet(2),
                "the jump is reported at the held-back packet"
            ),
            other => panic!("the confirming PCR re-anchors: {other:?}"),
        }
        assert_eq!(
            confirm.anchor().map(|(pos, _)| pos),
            Some(anchor_pos(3)),
            "the confirming PCR anchors the new time base"
        );

        let mut flagged = fresh();
        assert!(matches!(
            flagged.place(packet(2), clock(50_000_000), true, &mut ignore),
            Some(Placement::Reanchored {
                event: PcrEvent::Discontinuity { packet: at },
                ..
            }) if at == packet(2)
        ));
    }

    #[test]
    fn a_push_on_a_confirming_timeline_holds_the_jump_until_the_next_pcr() {
        let data = stream(
            8,
            &[
                (1, 1_000 * 300, false),
                (5, 1_040 * 300 + ONE_HOUR, false),
                (7, 1_040 * 300 + ONE_HOUR + 2_000, false),
            ],
        );
        let mut timeline = PcrTimeline::new_confirming(PROGRAMME, MAX_STEP);
        let mut events = Vec::new();
        timeline.push(&data, |event| events.push(event));
        assert_eq!(
            events,
            [PcrEvent::Jump {
                packet: 5 * TS_PACKET_SIZE as u64
            }],
            "the jump is reported at the held-back packet, on its confirmation"
        );
        assert_eq!(timeline.first_time(), Some(1_000 * 300));
        assert_eq!(timeline.anchor().map(|(pos, _)| pos), Some(anchor_pos(7)));
    }

    #[test]
    fn nothing_is_known_before_the_first_pcr() {
        let mut timeline = PcrTimeline::new(PROGRAMME, MAX_STEP);
        assert_eq!(timeline.time_at(0), None);
        let data = stream(4, &[(2, 1_000 * 300, false)]);
        timeline.push(&data[..2 * TS_PACKET_SIZE], ignore);
        assert_eq!(timeline.time_at(0), None, "no PCR ingested yet");
        assert_eq!(timeline.first_time(), None);
        timeline.push(&data[2 * TS_PACKET_SIZE..], ignore);
        assert_eq!(timeline.first_time(), Some(1_000 * 300));
        assert_eq!(timeline.time_at(0), None, "a byte before the first PCR");
        assert_eq!(timeline.time_at(anchor_pos(2) - 1), None);
        assert_eq!(timeline.time_at(anchor_pos(2)), Some(1_000 * 300));
    }
}
