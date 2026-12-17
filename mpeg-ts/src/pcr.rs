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

use broadcast_common::clock33::{self, Clock27, PCR_HZ};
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

/// The nominal transport rate the timeline uses when no interval between two
/// PCRs of the current time base is known: one 27 MHz tick per byte, so the
/// timeline keeps advancing instead of freezing (ISO/IEC 13818-1 §2.4.2.2,
/// the 27 MHz system clock).
const NOMINAL_TICKS_PER_BYTE: i128 = 1;

/// A PCR anchor: the stream byte index of the byte whose last bit is the last
/// bit of `program_clock_reference_base`, its time on the timeline (unwrapped
/// 27 MHz ticks) and the 42-bit PCR value the wire carried.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Anchor {
    pos: u64,
    time: i128,
    pcr: u64,
}

/// How the timeline advances past its last PCR anchor.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Slope {
    /// Only one PCR of the first time base has been seen: bytes after it take
    /// that PCR's time (ISO/IEC 13818-1 §2.7.2: two PCRs are needed to
    /// extrapolate byte delivery times).
    Flat,
    /// No interval is known in the time base the timeline is in (a
    /// discontinuity before two PCRs of that base): the nominal rate applies
    /// until two post-discontinuity PCRs exist.
    Nominal,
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
/// The timeline is bounded: it never waits for a PCR that has not arrived yet.
/// - Before the first PCR has been ingested, [`PcrTimeline::time`] is `None`.
/// - A byte before the first PCR takes the first PCR's time, in whichever
///   payload it is asked for.
/// - A byte after the latest PCR is extrapolated at the last measured rate;
///   with only one PCR of the time base seen, it takes the first PCR's time.
/// - A PCR that arrives earlier than an extrapolation already given out does
///   not move the answer back: later answers hold at the last one until the
///   timeline catches up, so every query sequence is non-decreasing.
///
/// A PCR packet whose `discontinuity_indicator` is set, or whose PCR steps
/// back, starts a new time base (§2.4.3.5): the timeline re-anchors so it
/// continues from where it stood at that byte, using the rate measured
/// between the last two PCRs of the old time base (§2.4.2.3), or the nominal
/// rate when there was no such interval.
///
/// Both the PCR value (a 42-bit clock) and the rate across the wrap go through
/// [`broadcast_common::clock33`], so a PCR wrap is an ordinary forward step.
/// Only PCRs on the PID named at construction are read; any other PID's PCRs
/// are ignored.
#[derive(Debug, Clone)]
pub struct PcrTimeline {
    pcr_pid: Pid,
    /// Bytes ingested so far: the stream position of the next byte pushed.
    ingested: u64,
    /// The first PCR ever ingested and its time.
    first: Option<Anchor>,
    /// The PCR anchors available for interpolation, in stream order: the last
    /// anchor of the previous [`push`](Self::push) (when there was one)
    /// followed by every anchor ingested by the current push.
    anchors: Vec<Anchor>,
    /// How the timeline advances past the last anchor.
    slope: Slope,
    /// The last time returned by [`time`](Self::time): later answers never go
    /// before it.
    last_answer: Option<i128>,
}

impl PcrTimeline {
    /// A timeline for the programme whose PCRs are carried on `pcr_pid`
    /// (ISO/IEC 13818-1 §2.4.4.9 `PCR_PID`).
    #[must_use]
    pub fn new(pcr_pid: Pid) -> Self {
        Self {
            pcr_pid,
            ingested: 0,
            first: None,
            anchors: Vec::new(),
            slope: Slope::Flat,
            last_answer: None,
        }
    }

    /// The PID this timeline reads PCRs from.
    #[must_use]
    pub fn pcr_pid(&self) -> Pid {
        self.pcr_pid
    }

    /// The number of stream bytes ingested so far.
    #[must_use]
    pub fn ingested(&self) -> u64 {
        self.ingested
    }

    /// Ingest `data`, a whole number of 188-byte TS packets starting at the
    /// current stream position; any trailing bytes that do not make a whole
    /// packet are ignored.
    ///
    /// A packet on the PCR PID whose adaptation field carries a valid PCR
    /// (an extension below 300) is an anchor at byte index 10 of the packet
    /// ([`PCR_BASE_LAST_BYTE`]). Anchors are kept until the next `push`.
    pub fn push(&mut self, data: &[u8]) {
        if let Some(last) = self.anchors.last().copied() {
            self.anchors.clear();
            self.anchors.push(last);
        }
        let packets = data.len() / TS_PACKET_SIZE;
        for (index, raw) in data.chunks_exact(TS_PACKET_SIZE).enumerate() {
            let Ok(packet) = TsPacket::parse(raw) else {
                continue;
            };
            if packet.header.pid != self.pcr_pid {
                continue;
            }
            let Some(Ok(field)) = packet.adaptation_field() else {
                continue;
            };
            let Some(pcr) = field.pcr else {
                continue;
            };
            let Ok(clock) = pcr.to_clock27() else {
                continue;
            };
            let pos = self.ingested + (index as u64) * (TS_PACKET_SIZE as u64) + PCR_BASE_LAST_BYTE;
            self.add_anchor(pos, clock.ticks(), field.discontinuity_indicator);
        }
        self.ingested += (packets * TS_PACKET_SIZE) as u64;
    }

    /// The arrival time of stream byte `pos`, on the unwrapped 27 MHz clock
    /// (ISO/IEC 13818-1 §2.4.2.3), or `None` before any PCR has been
    /// ingested (or when `pos` is past the bytes ingested).
    ///
    /// The answer never goes below the previous answer of this timeline: a
    /// late PCR earlier than the extrapolation that preceded it holds the
    /// timeline until it catches up.
    pub fn time(&mut self, pos: u64) -> Option<i128> {
        if pos > self.ingested {
            return None;
        }
        let first = self.first?;
        let raw = if pos <= first.pos {
            first.time
        } else {
            self.raw_time(pos)
        };
        let held = match self.last_answer {
            Some(previous) => raw.max(previous),
            None => raw,
        };
        self.last_answer = Some(held);
        Some(held)
    }

    /// The timeline at `pos` from the anchors and the slope, before the
    /// monotonic hold.
    fn raw_time(&self, pos: u64) -> i128 {
        let Some(first) = self.first else {
            return 0;
        };
        let upper = self.anchors.partition_point(|anchor| anchor.pos <= pos);
        if upper == 0 {
            return first.time;
        }
        let lower = upper - 1;
        let lo = self.anchors[lower];
        if upper < self.anchors.len() {
            let hi = self.anchors[upper];
            if hi.pos <= lo.pos || hi.time <= lo.time {
                return lo.time;
            }
            return lo.time
                + (hi.time - lo.time) * i128::from(pos - lo.pos) / i128::from(hi.pos - lo.pos);
        }
        self.extrapolate(lo, pos)
    }

    /// The time at `pos` after the last anchor `from`, by the current slope.
    fn extrapolate(&self, from: Anchor, pos: u64) -> i128 {
        let ahead = i128::from(pos.saturating_sub(from.pos));
        match self.slope {
            Slope::Flat => from.time,
            Slope::Nominal => from.time + NOMINAL_TICKS_PER_BYTE * ahead,
            Slope::Measured { ticks, bytes } if bytes > 0 => {
                from.time + ticks * ahead / i128::from(bytes)
            }
            Slope::Measured { .. } => from.time,
        }
    }

    /// Record a PCR anchor at stream byte index `pos` with the 42-bit `pcr`
    /// value as carried on the wire, flagged or not by `discontinuity`.
    fn add_anchor(&mut self, pos: u64, pcr: u64, discontinuity: bool) {
        let anchor = match self.anchors.last().copied() {
            None => Anchor {
                pos,
                time: i128::from(pcr),
                pcr,
            },
            Some(prev) => {
                let delta = clock33::pcr_signed_distance(prev.pcr, pcr);
                if discontinuity || delta < 0 {
                    let time = self.extrapolate(prev, pos);
                    if matches!(self.slope, Slope::Flat) {
                        self.slope = Slope::Nominal;
                    }
                    Anchor { pos, time, pcr }
                } else {
                    let time = prev.time + i128::from(delta);
                    if pos > prev.pos {
                        self.slope = Slope::Measured {
                            ticks: time - prev.time,
                            bytes: pos - prev.pos,
                        };
                    }
                    Anchor { pos, time, pcr }
                }
            }
        };
        if self.first.is_none() {
            self.first = Some(anchor);
        }
        self.anchors.push(anchor);
    }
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
        let mut timeline = PcrTimeline::new(PROGRAMME);
        timeline.push(&data);
        assert_eq!(timeline.time(0), Some(1_000 * 300));
        assert_eq!(timeline.time(anchor_pos(1)), Some(1_000 * 300));
        assert_eq!(timeline.time(anchor_pos(5)), Some(1_040 * 300));
        // Byte 1316 lies between anchor 5 (pos 950) and anchor 9 (pos 1702):
        // 1040*300 + 40*300 * (1316 - 950) / (1702 - 950) = 317740.4.
        assert_eq!(
            timeline.time(1316),
            Some(1_040 * 300 + 40 * 300 * (1316 - anchor_pos(5)) as i128 / 752)
        );
        // Past the latest PCR the time extrapolates at the measured rate
        // (40 ticks per 752 bytes): 1080*300 + 12000 * (3000 - 1702) / 752.
        assert_eq!(
            timeline.time(3000),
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

        let mut a = PcrTimeline::new(PROGRAMME);
        a.push(&data);
        let a_start = a.time(anchor_pos(0)).expect("a first PCR");
        let a_end = a.time(anchor_pos(2)).expect("A's second PCR");
        assert_eq!(a_end - a_start, i128::from(FRAME_40MS));

        let mut b = PcrTimeline::new(OTHER);
        b.push(&data);
        let b_start = b.time(anchor_pos(1)).expect("B's first PCR");
        let b_end = b.time(anchor_pos(3)).expect("B's second PCR");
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
        let mut timeline = PcrTimeline::new(PROGRAMME);
        timeline.push(&data);
        let t1 = timeline.time(anchor_pos(5)).expect("time");
        let t_jump = timeline.time(anchor_pos(9)).expect("time");
        let t_next = timeline.time(anchor_pos(13)).expect("time");
        // The flagged PCR continues the old time base's rate (40 90 kHz ticks
        // = 12 000 27 MHz ticks over 752 bytes): 4 packets on = 12 000 ticks.
        assert_eq!(t_jump - t1, 12_000);
        // Following PCRs advance from the new base: 40 90 kHz ticks on.
        assert_eq!(t_next - t_jump, 12_000);
    }

    #[test]
    fn a_discontinuity_at_the_second_pcr_keeps_the_timeline_advancing() {
        // The second PCR is flagged: no interval of the old time base exists,
        // so the nominal rate (one 27 MHz tick per byte) carries the timeline
        // until two post-discontinuity PCRs exist.
        let data = stream(
            16,
            &[
                (1, 1_000 * 300, false),
                (5, 0, true),
                (9, 40 * 300, false),
                (13, 80 * 300, false),
            ],
        );
        let mut timeline = PcrTimeline::new(PROGRAMME);
        // Up to and including the flagged PCR (packets 0..=7): the new time
        // base has only its first PCR so far.
        timeline.push(&data[..8 * TS_PACKET_SIZE]);
        let t1 = timeline.time(anchor_pos(1)).expect("time");
        let t_disc = timeline.time(anchor_pos(5)).expect("time");
        assert_eq!(
            t_disc, t1,
            "a re-anchor continues from where the timeline stood"
        );
        // Until a second PCR of the new base exists the time advances one
        // 27 MHz tick per byte instead of freezing.
        let mid = timeline.time(anchor_pos(5) + 100).expect("time");
        assert_eq!(mid - t_disc, 100);
        // The second PCR of the new base lands at its own PCR delta.
        timeline.push(&data[8 * TS_PACKET_SIZE..]);
        let t9 = timeline.time(anchor_pos(9)).expect("time");
        assert_eq!(t9 - t_disc, 40 * 300, "the next PCR advances by its delta");
    }

    #[test]
    fn an_extrapolation_that_overshot_holds_until_the_timeline_catches_up() {
        // Anchors at packets 1 and 5: 1000 and 1040 90 kHz ticks, 12 000
        // 27 MHz ticks over 752 bytes.
        let first = stream(12, &[(1, 1_000 * 300, false), (5, 1_040 * 300, false)]);
        let mut timeline = PcrTimeline::new(PROGRAMME);
        timeline.push(&first);
        let extrapolated = timeline.time(2000).expect("time");
        assert_eq!(
            extrapolated,
            1_040 * 300 + 12_000 * (2000 - anchor_pos(5)) as i128 / 752
        );

        // A later push carries a PCR at packet index 9 of the push (overall
        // packet 21) only 6000 27 MHz ticks after the second anchor: earlier
        // than the extrapolation (40 ticks per packet) had put it.
        let tail = stream(80, &[(9, 1_040 * 300 + 20 * 300, false)]);
        let new_anchor = 12 * (TS_PACKET_SIZE as u64) + anchor_pos(9);
        timeline.push(&tail);
        // The new PCR lands at 1040*300 + 6000: the answer holds at the last
        // one instead of moving back.
        assert_eq!(timeline.time(2000), Some(extrapolated));
        // Once the timeline (now 6000 ticks per 3008 bytes) passes the held
        // value, the answer advances again.
        let caught_up = timeline.time(10_000).expect("time");
        let raw = 1_040 * 300 + 6_000 + 6_000 * (10_000 - new_anchor) as i128 / 3008;
        assert!(raw > extrapolated, "{raw} vs {extrapolated}");
        assert_eq!(caught_up, raw);
    }

    #[test]
    fn a_pcr_wrap_is_a_forward_step_and_the_time_does_not_go_back() {
        let start = PCR_WRAP_27MHZ - 10 * 300;
        let data = stream(10, &[(1, start, false), (5, 10 * 300, false)]);
        let mut timeline = PcrTimeline::new(PROGRAMME);
        timeline.push(&data);
        let t1 = timeline.time(anchor_pos(1)).expect("time");
        let t2 = timeline.time(anchor_pos(5)).expect("time");
        assert_eq!(t2 - t1, 20 * 300);
    }

    #[test]
    fn nothing_is_known_before_the_first_pcr() {
        let mut timeline = PcrTimeline::new(PROGRAMME);
        assert_eq!(timeline.time(0), None);
        let data = stream(4, &[(2, 1_000 * 300, false)]);
        timeline.push(&data[..2 * TS_PACKET_SIZE]);
        assert_eq!(timeline.time(0), None, "no PCR ingested yet");
        timeline.push(&data[2 * TS_PACKET_SIZE..]);
        assert_eq!(
            timeline.time(0),
            Some(1_000 * 300),
            "bytes before the first PCR take its time"
        );
        assert_eq!(timeline.time(4), Some(1_000 * 300));
    }
}
