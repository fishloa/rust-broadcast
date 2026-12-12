//! Per-indicator rule trackers — ETSI TR 101 290 v1.4.1 Tables 5.0a and 5.0b.
//!
//! Each tracker owns one indicator's clause and nothing else: the sync byte
//! (1.2), the continuity counter (1.4), the PCR discontinuity (2.3b) and the
//! PTS repetition interval (2.5). A caller that already has the structured
//! field — a parsed packet, a parsed PES header, a PCR pair — gets a verdict
//! back and decides for itself how to report it, so the same clause is
//! evaluated by one function everywhere (the monitor below, and a file
//! analyser that reads PCR *values* rather than arrival times).
//!
//! Arrival-clock indicators (1.1 sync loss, 1.3.a/1.5.a/1.6 presence,
//! 2.3a PCR repetition, 2.5's repetition dimension) stay in
//! [`ConformanceMonitor`](crate::ConformanceMonitor), which is the owner of a
//! caller-supplied clock.

use core::time::Duration;

use broadcast_common::clock33::{PCR_HZ, WRAP_33BIT, pcr_signed_distance};
use broadcast_core::units::NANOS_PER_SEC;

/// The `sync_byte` every TS packet starts with (ISO/IEC 13818-1 §2.4.3.3).
pub const SYNC_BYTE: u8 = 0x47;

/// The loop of a PTS around the 33-bit clock (ISO/IEC 13818-1 §2.4.3.7).
pub const PTS_WRAP: u64 = WRAP_33BIT;

/// TR 101 290 v1.4.1 Table 5.0b indicator 2.3b — the PCR difference between
/// two packets that did not signal `discontinuity_indicator` must stay inside
/// `0..100 ms`.
pub const PCR_DISCONTINUITY_LIMIT: Duration = Duration::from_millis(100);

/// TR 101 290 v1.4.1 Table 5.0b indicator 2.5 / note 3 — PTS maximum
/// repetition interval (700 ms; not applied to still pictures).
pub const PTS_REPETITION_LIMIT: Duration = Duration::from_millis(700);

/// 27 MHz ticks in one millisecond.
const PCR_TICKS_PER_MILLISECOND: u64 = PCR_HZ / 1000;

/// Indicator 1.2 — a packet's first byte is not [`SYNC_BYTE`].
///
/// ISO/IEC 13818-1 §2.4.3.3: "The sync_byte is a fixed 8-bit field whose value
/// is '0100 0111' (0x47)". Decidable from the packet's own first byte; the
/// sync-loss hysteresis around it (1.1) is the caller's.
#[must_use]
pub fn sync_byte_error(packet: &[u8]) -> bool {
    packet.first().copied() != Some(SYNC_BYTE)
}

/// The previous decode-timestamp baseline a [`PtsRepetitionTracker`] compares
/// against (33-bit ticks).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct PtsBaseline(Option<u64>);

impl PtsBaseline {
    /// A tracker that has not yet seen a timestamp.
    #[must_use]
    pub const fn new() -> Self {
        Self(None)
    }

    /// The last accepted decode timestamp, if any.
    #[must_use]
    pub const fn last(self) -> Option<u64> {
        self.0
    }
}

/// Indicator 2.5 — PTS must be repeated at least every
/// [`PTS_REPETITION_LIMIT`].
///
/// The caller supplies the decode timestamp (DTS when the header carries one,
/// otherwise PTS: decode order is the monotonic clock, while presentation
/// order legitimately reorders with B-frames) and the interval since the
/// previous access unit on that PID. A PES header with no timestamp carries
/// nothing this indicator measures.
pub struct PtsRepetitionTracker {
    baseline: PtsBaseline,
    last_access_unit: Option<Duration>,
}

impl PtsRepetitionTracker {
    /// A tracker that has seen no access unit yet.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            baseline: PtsBaseline::new(),
            last_access_unit: None,
        }
    }

    /// The decode-timestamp baseline the previous verdict left.
    #[must_use]
    pub const fn baseline(&self) -> PtsBaseline {
        self.baseline
    }

    /// Record one access unit at `at` and report whether indicator 2.5 was
    /// violated: no decode timestamp in it, or a gap past
    /// [`PTS_REPETITION_LIMIT`] since the previous one.
    ///
    /// `decode_timestamp` is the raw 33-bit value (`dts` when present, else
    /// `pts`). A PTS that steps forward past [`PTS_WRAP`], or not at all, is
    /// not a violation: this indicator measures repetition, not order.
    pub fn observe(&mut self, decode_timestamp: Option<u64>, at: Duration) -> bool {
        let gap = self.last_access_unit.map(|last| at.saturating_sub(last));
        self.last_access_unit = Some(at);
        let Some(timestamp) = decode_timestamp else {
            return true;
        };
        self.baseline = PtsBaseline(Some(timestamp));
        gap.is_some_and(|gap| gap > PTS_REPETITION_LIMIT)
    }
}

impl Default for PtsRepetitionTracker {
    fn default() -> Self {
        Self::new()
    }
}

/// Which timestamp indicator 2.5 measured on one access unit.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum DecodeStamp {
    /// `PTS_DTS_flags == '11'`: the DTS is the decode order.
    Dts,
    /// `PTS_DTS_flags == '10'`: PTS alone, and with no reordering signalled
    /// it is also the decode order.
    Pts,
}

impl DecodeStamp {
    /// The spec label of the field measured.
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            Self::Dts => "DTS",
            Self::Pts => "PTS",
        }
    }
}
broadcast_core::impl_spec_display!(DecodeStamp);

/// One packet's continuity-counter observation, as the caller read it from
/// the wire.
///
/// The §2.4.3.3 duplicate rules need the packet's own bytes and the verdict
/// already reached for its predecessor, because a duplicate is decided by
/// byte identity with the PCR field excepted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CcObservation<'a> {
    /// The 4-bit `continuity_counter`.
    pub cc: u8,
    /// `adaptation_field_control` carries a payload (§2.4.3.3 increments only
    /// then).
    pub has_payload: bool,
    /// `discontinuity_indicator` was set on this packet (§2.4.3.5), so any
    /// counter value is legal and the run resets.
    pub discontinuity: bool,
    /// The packet's bytes, for [`mpeg_ts::ts_dup::check_duplicate`].
    pub raw: &'a [u8],
}

impl<'a> CcObservation<'a> {
    /// One packet's observation, as the caller read it from the wire.
    #[must_use]
    pub const fn new(cc: u8, has_payload: bool, discontinuity: bool, raw: &'a [u8]) -> Self {
        Self {
            cc,
            has_payload,
            discontinuity,
            raw,
        }
    }
}

/// What indicator 1.4 found on one packet.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum CcVerdict {
    /// Nothing was raised: the counter advanced, or this is the first packet
    /// on the PID, or a signalled discontinuity legalised it.
    CountAdvanced,
    /// Two packets repeat the counter byte-identically (PCR excepted), as
    /// §2.4.3.3 permits.
    CountDuplicate,
    /// A third (or later) consecutive byte-identical repeat: §2.4.3.3
    /// permits "two, and only two".
    IllegalThirdRepeat {
        /// The repeated counter value.
        cc: u8,
    },
    /// The counter is neither the expected next value nor a legal duplicate.
    CountMismatch {
        /// The counter the clause requires.
        expected: u8,
        /// The counter the packet carries.
        found: u8,
    },
    /// An adaptation-only packet changed the counter, which §2.4.3.3 forbids.
    AdaptationOnlyIncremented {
        /// The counter the clause requires (the PID's last value).
        expected: u8,
        /// The counter the packet carries.
        found: u8,
    },
}

impl CcVerdict {
    /// Whether this verdict is an error worth reporting.
    #[must_use]
    pub fn is_error(self) -> bool {
        !matches!(self, Self::CountAdvanced | Self::CountDuplicate)
    }
}

impl core::fmt::Display for CcVerdict {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::CountAdvanced => f.write_str("continuity counter advanced"),
            Self::CountDuplicate => f.write_str("legal duplicate of the previous packet"),
            Self::IllegalThirdRepeat { cc } => {
                write!(f, "third consecutive repeat of CC={cc}")
            }
            Self::CountMismatch { expected, found } => {
                write!(f, "expected CC={expected}, got CC={found}")
            }
            Self::AdaptationOnlyIncremented { expected, found } => write!(
                f,
                "adaptation-only packet carries CC={found}, expected the unincremented CC={expected}"
            ),
        }
    }
}

impl CcVerdict {
    /// The verdict as TR 101 290 states it.
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            Self::CountAdvanced => "continuity counter advanced",
            Self::CountDuplicate => "legal duplicate of the previous packet",
            Self::IllegalThirdRepeat { .. } => "third consecutive repeat",
            Self::CountMismatch { .. } => "continuity counter mismatch",
            Self::AdaptationOnlyIncremented { .. } => "adaptation-only packet changed the counter",
        }
    }
}

/// Per-PID run state for [`ContinuityCounterTracker`].
#[derive(Debug, Clone)]
struct CcRun {
    last_cc: u8,
    dup_used: bool,
    last_packet: alloc::vec::Vec<u8>,
}

/// Indicator 1.4 — `Continuity_count_error`.
///
/// ISO/IEC 13818-1 §2.4.3.3: the 4-bit `continuity_counter` increments by one
/// (modulo 16) on every packet of a PID that carries a payload, is unchanged
/// on an adaptation-only packet, and that only the duplicate rules relax: two
/// consecutive packets may repeat the counter when byte-identical (PCR
/// excepted), and a signalled discontinuity (§2.4.3.5) legalises any value.
/// The byte-identity rule itself is [`mpeg_ts::ts_dup`]'s.
#[derive(Debug, Clone, Default)]
pub struct ContinuityCounterTracker {
    runs: alloc::collections::BTreeMap<mpeg_ts::pid::Pid, CcRun>,
}

impl ContinuityCounterTracker {
    /// A tracker that has seen no packet.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            runs: alloc::collections::BTreeMap::new(),
        }
    }

    /// Judge one packet on `pid` and advance that PID's run.
    ///
    /// A packet on a PID never seen before opens its run and is always
    /// [`CcVerdict::CountAdvanced`].
    pub fn observe(&mut self, pid: mpeg_ts::pid::Pid, observation: CcObservation<'_>) -> CcVerdict {
        use mpeg_ts::ts_dup::{DuplicateVerdict, check_duplicate};

        let Some(run) = self.runs.get_mut(&pid) else {
            self.runs.insert(
                pid,
                CcRun {
                    last_cc: observation.cc,
                    dup_used: false,
                    last_packet: observation.raw.to_vec(),
                },
            );
            return CcVerdict::CountAdvanced;
        };

        if observation.discontinuity {
            run.last_cc = observation.cc;
            run.dup_used = false;
            run.last_packet.clear();
            run.last_packet.extend_from_slice(observation.raw);
            return CcVerdict::CountAdvanced;
        }

        if !observation.has_payload {
            if observation.cc == run.last_cc {
                return CcVerdict::CountAdvanced;
            }
            return CcVerdict::AdaptationOnlyIncremented {
                expected: run.last_cc,
                found: observation.cc,
            };
        }

        let expected = (run.last_cc + 1) & CC_MASK;
        let verdict = match check_duplicate(&run.last_packet, observation.raw, run.dup_used) {
            DuplicateVerdict::Legal => {
                run.dup_used = true;
                return CcVerdict::CountDuplicate;
            }
            DuplicateVerdict::IllegalThirdRepeat => {
                run.dup_used = true;
                return CcVerdict::IllegalThirdRepeat { cc: observation.cc };
            }
            DuplicateVerdict::NotDuplicate => CcVerdict::CountAdvanced,
            _ => return CcVerdict::CountAdvanced,
        };

        run.dup_used = false;
        run.last_cc = observation.cc;
        run.last_packet.clear();
        run.last_packet.extend_from_slice(observation.raw);
        if observation.cc == expected {
            verdict
        } else {
            CcVerdict::CountMismatch {
                expected,
                found: observation.cc,
            }
        }
    }
}

/// Mask of the 4-bit `continuity_counter` (ISO/IEC 13818-1 §2.4.3.3).
const CC_MASK: u8 = 0x0F;

/// Indicator 2.3b — `PCR_discontinuity_indicator_error`.
///
/// TR 101 290 v1.4.1 Table 5.0b: the difference between two consecutive PCR
/// values must lie inside `0..100 ms` unless `discontinuity_indicator` is set.
/// A backward step is outside that range too, which is why the value is judged
/// on the signed difference rather than a forward one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum PcrDiscontinuity {
    /// Two PCR values within the range, or a discontinuity was signalled.
    WithinRange,
    /// The PCR stepped forward past the limit without signalling a
    /// discontinuity.
    Forward {
        /// The step, in 27 MHz ticks.
        ticks: u64,
    },
    /// The PCR stepped backwards without signalling a discontinuity.
    Backward {
        /// The step, in 27 MHz ticks.
        ticks: u64,
    },
}

impl PcrDiscontinuity {
    /// The step in 27 MHz ticks, whichever direction it took.
    #[must_use]
    pub const fn step_ticks(self) -> Option<u64> {
        match self {
            Self::WithinRange => None,
            Self::Forward { ticks } | Self::Backward { ticks } => Some(ticks),
        }
    }

    /// The step in whole milliseconds, whichever direction it took.
    #[must_use]
    pub const fn step_milliseconds(self) -> Option<u64> {
        match self.step_ticks() {
            Some(ticks) => Some(ticks / PCR_TICKS_PER_MILLISECOND),
            None => None,
        }
    }

    /// Whether this step violates the indicator.
    #[must_use]
    pub const fn is_error(self) -> bool {
        !matches!(self, Self::WithinRange)
    }
}

impl PcrDiscontinuity {
    /// The step as TR 101 290's own measurement.
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            Self::WithinRange => "within 0..100 ms",
            Self::Forward { .. } => "forward step past 100 ms",
            Self::Backward { .. } => "backward step",
        }
    }
}
broadcast_core::impl_spec_display!(PcrDiscontinuity);

/// Judge one PCR against the previous one on the same PID.
///
/// `previous` and `current` are 27 MHz tick counts (ISO/IEC 13818-1 §2.4.3.5,
/// 33-bit base × 300 + 9-bit extension), so the modular distance covers the
/// PCR wrap. `discontinuity` is the packet's own `discontinuity_indicator`.
#[must_use]
pub fn pcr_discontinuity(previous: u64, current: u64, discontinuity: bool) -> PcrDiscontinuity {
    pcr_discontinuity_with_limit(previous, current, discontinuity, PCR_DISCONTINUITY_LIMIT)
}

/// The same 2.3b judgement with a caller-supplied limit.
///
/// A live monitor may let the operator widen the 100 ms window; the clause
/// and its wrap-safe arithmetic still live only here.
#[must_use]
pub fn pcr_discontinuity_with_limit(
    previous: u64,
    current: u64,
    discontinuity: bool,
    limit: Duration,
) -> PcrDiscontinuity {
    if discontinuity {
        return PcrDiscontinuity::WithinRange;
    }
    let signed = pcr_signed_distance(previous, current);
    let exact = limit
        .as_nanos()
        .saturating_mul(u128::from(PCR_HZ))
        .checked_div(u128::from(NANOS_PER_SEC))
        .unwrap_or_default();
    let ticks = u64::try_from(exact).unwrap_or(u64::MAX);
    let magnitude = signed.unsigned_abs();
    if magnitude <= ticks {
        return PcrDiscontinuity::WithinRange;
    }
    if signed < 0 {
        PcrDiscontinuity::Backward { ticks: magnitude }
    } else {
        PcrDiscontinuity::Forward { ticks: magnitude }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;
    use alloc::vec::Vec;
    use broadcast_common::clock33;

    #[test]
    fn sync_byte_error_reads_only_the_first_byte() {
        assert!(!sync_byte_error(&[SYNC_BYTE]));
        assert!(!sync_byte_error(&[SYNC_BYTE, 0x00, 0x00, 0x00]));
        assert!(sync_byte_error(&[0x46]));
        assert!(sync_byte_error(&[]));
    }

    #[test]
    fn pcr_discontinuity_with_limit_keeps_sub_millisecond_precision_and_never_wraps() {
        let half_ms = PCR_TICKS_PER_MILLISECOND / 2;
        let limit = Duration::from_micros(100_500);
        assert_eq!(
            pcr_discontinuity_with_limit(
                0,
                100 * PCR_TICKS_PER_MILLISECOND + half_ms,
                false,
                limit
            ),
            PcrDiscontinuity::WithinRange,
            "100.5 ms includes the half-millisecond step"
        );
        assert_eq!(
            pcr_discontinuity_with_limit(
                0,
                100 * PCR_TICKS_PER_MILLISECOND + half_ms + 1,
                false,
                limit,
            ),
            PcrDiscontinuity::Forward {
                ticks: 100 * PCR_TICKS_PER_MILLISECOND + half_ms + 1
            }
        );
        assert_eq!(
            pcr_discontinuity_with_limit(0, PCR_TICKS_PER_MILLISECOND, false, Duration::MAX),
            PcrDiscontinuity::WithinRange,
            "a huge limit saturates instead of overflowing"
        );
    }

    #[test]
    fn pcr_discontinuity_judges_both_directions_and_the_limit() {
        let ticks = |ms: u64| PCR_HZ * ms / 1000;
        assert_eq!(
            pcr_discontinuity(0, ticks(100), false),
            PcrDiscontinuity::WithinRange,
            "exactly 100 ms is inside 0..100 ms"
        );
        assert_eq!(
            pcr_discontinuity(0, ticks(100) + 1, false),
            PcrDiscontinuity::Forward {
                ticks: ticks(100) + 1
            }
        );
        let backward = ticks(200);
        assert_eq!(
            pcr_discontinuity(ticks(210), ticks(10), false),
            PcrDiscontinuity::Backward { ticks: backward }
        );
        assert_eq!(
            pcr_discontinuity(ticks(210), 0, true),
            PcrDiscontinuity::WithinRange,
            "a signalled discontinuity legalises any step"
        );
        assert_eq!(
            PcrDiscontinuity::Forward { ticks: ticks(150) }.step_milliseconds(),
            Some(150)
        );
        assert_eq!(PcrDiscontinuity::WithinRange.step_ticks(), None);
    }

    #[test]
    fn a_backward_step_inside_100_ms_is_still_backward() {
        let fifty = PCR_TICKS_PER_MILLISECOND * 50;
        assert_eq!(
            pcr_discontinuity(fifty, 0, false),
            PcrDiscontinuity::Backward { ticks: fifty }
        );
        assert_eq!(
            pcr_discontinuity(fifty, 0, true),
            PcrDiscontinuity::WithinRange
        );
    }

    #[test]
    fn pcr_wrap_is_a_forward_step_of_the_wrapped_distance() {
        let near_top = clock33::PCR_WRAP_27MHZ - 3;
        assert_eq!(
            pcr_discontinuity(near_top, 2, false),
            PcrDiscontinuity::WithinRange,
            "5 ticks across the wrap is a forward step inside the range"
        );
        assert_eq!(
            pcr_discontinuity(near_top, 2 + PCR_TICKS_PER_MILLISECOND * 200, false),
            PcrDiscontinuity::Forward {
                ticks: 5 + PCR_TICKS_PER_MILLISECOND * 200
            }
        );
    }

    #[test]
    fn pcr_half_range_is_forward_and_one_tick_past_is_backward() {
        let half = clock33::PCR_WRAP_27MHZ / 2;
        assert_eq!(
            pcr_discontinuity(0, half, false),
            PcrDiscontinuity::Forward { ticks: half }
        );
        assert!(matches!(
            pcr_discontinuity(0, half + 1, false),
            PcrDiscontinuity::Backward { .. }
        ));
    }

    fn packet(cc: u8, payload: &[u8]) -> Vec<u8> {
        let mut pkt = vec![SYNC_BYTE; 188];
        pkt[3] = 0x10 | (cc & CC_MASK);
        let room = 188 - 4;
        let len = payload.len().min(room);
        pkt[4..4 + len].copy_from_slice(&payload[..len]);
        pkt
    }

    #[test]
    fn continuity_tracker_accepts_an_advancing_counter() {
        let mut tracker = ContinuityCounterTracker::new();
        let pid = mpeg_ts::pid::Pid::from_const(0x0100);
        let first = packet(0, &[0x01]);
        assert_eq!(
            tracker.observe(pid, CcObservation::new(0, true, false, &first)),
            CcVerdict::CountAdvanced
        );
        let second = packet(1, &[0x02]);
        assert_eq!(
            tracker.observe(pid, CcObservation::new(1, true, false, &second)),
            CcVerdict::CountAdvanced
        );
        let third = packet(3, &[0x03]);
        assert_eq!(
            tracker.observe(pid, CcObservation::new(3, true, false, &third)),
            CcVerdict::CountMismatch {
                expected: 2,
                found: 3
            }
        );
    }

    #[test]
    fn continuity_tracker_permits_two_identical_packets_and_flags_a_third() {
        let mut tracker = ContinuityCounterTracker::new();
        let pid = mpeg_ts::pid::Pid::from_const(0x0100);
        let pkt = packet(5, &[0xAA, 0xBB]);
        let observation = CcObservation::new(5, true, false, &pkt);
        assert_eq!(tracker.observe(pid, observation), CcVerdict::CountAdvanced);
        assert_eq!(tracker.observe(pid, observation), CcVerdict::CountDuplicate);
        assert_eq!(
            tracker.observe(pid, observation),
            CcVerdict::IllegalThirdRepeat { cc: 5 }
        );
        assert!(!CcVerdict::CountDuplicate.is_error());
        assert!(CcVerdict::IllegalThirdRepeat { cc: 5 }.is_error());
    }

    #[test]
    fn continuity_tracker_holds_an_adaptation_only_packet_to_the_last_counter() {
        let mut tracker = ContinuityCounterTracker::new();
        let pid = mpeg_ts::pid::Pid::from_const(0x0100);
        let with_payload = packet(4, &[0x01]);
        tracker.observe(pid, CcObservation::new(4, true, false, &with_payload));
        let adaptation_only = packet(4, &[]);
        assert_eq!(
            tracker.observe(pid, CcObservation::new(4, false, false, &adaptation_only)),
            CcVerdict::CountAdvanced
        );
        assert_eq!(
            tracker.observe(pid, CcObservation::new(5, false, false, &adaptation_only)),
            CcVerdict::AdaptationOnlyIncremented {
                expected: 4,
                found: 5
            }
        );
    }

    #[test]
    fn pts_tracker_flags_a_missing_timestamp_and_a_long_gap() {
        let mut tracker = PtsRepetitionTracker::new();
        let at = |ms: u64| Duration::from_millis(ms);
        assert!(
            !tracker.observe(Some(90_000), at(0)),
            "the first access unit cannot violate a repetition interval"
        );
        assert_eq!(tracker.baseline().last(), Some(90_000));
        assert!(
            !tracker.observe(Some(93_000), at(PTS_REPETITION_LIMIT.as_millis() as u64)),
            "a gap of exactly the limit is legal"
        );
        assert!(
            tracker.observe(None, at(2_000)),
            "an access unit with no timestamp carries no PTS"
        );
        assert!(
            tracker.observe(
                Some(96_000),
                at(2_000 + PTS_REPETITION_LIMIT.as_millis() as u64 + 1)
            ),
            "one millisecond past the limit is a violation"
        );
        assert_eq!(DecodeStamp::Dts.name(), "DTS");
        assert_eq!(DecodeStamp::Pts.name(), "PTS");
        assert_eq!(PtsBaseline::new().last(), None);
    }

    #[test]
    fn clock33_re_exports_match_the_shared_owners() {
        assert_eq!(PTS_WRAP, clock33::WRAP_33BIT);
    }
}
