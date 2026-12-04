//! PCR interval-error ("drift") and jitter tracking, per PID.
//!
//! ETSI TR 101 290 §5.2 Table 5.0b indicator 2.4 (`PCR_accuracy_error`) —
//! whether the *value* a PCR carries is within ±500 ns of the actual 27 MHz
//! System Clock (ISO/IEC 13818-1 §2.4.2.2) — needs a hardware reference clock
//! this sans-IO probe does not have; `dvb-conformance` documents this and
//! never emits that indicator (see its README, "Not implemented"). What
//! *is* honestly computable from a caller-supplied
//! [`core::time::Duration`] arrival clock is a coarser, different question:
//! "does the *rate* at which this PID's PCR advances match the rate at which
//! packets are actually arriving" — a real signal for encoder/multiplexer
//! clock-rate mismatches and network-induced delivery-rate variation, just
//! not a spec-conformant 2.4. This module computes exactly that, and names
//! its metrics accordingly (`compliance_probe_pcr_drift_ppm`, not
//! `pcr_accuracy_error`) so a dashboard never implies the stricter check ran.

use alloc::collections::BTreeMap;
use broadcast_common::clock33::{PCR_HZ, pcr_forward_distance};
use core::time::Duration;
use mpeg_ts::pid::Pid;

/// The two numbers PCR drift measurement needs, both chosen by the caller.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PcrLimits {
    /// A discontinuity guard, not a spec value: an inter-PCR gap this large (wall-clock or
    /// PCR-derived) is treated as a legitimate discontinuity (stream cut, encoder restart, or a
    /// caller-clock jump) rather than measured as drift: the alternative is an implausible
    /// multi-million-ppm spike across a gap that was never a rate error.
    pub discontinuity_guard: Duration,
    /// Exponential-moving-average smoothing factor for the drift signal, in `(0, 1]`: the weight
    /// a new interval carries against history. An engineering choice, not a spec constant.
    pub ewma_alpha: f64,
}

impl PcrLimits {
    /// Limits with the given guard and smoothing factor.
    #[must_use]
    pub const fn new(discontinuity_guard: Duration, ewma_alpha: f64) -> Self {
        Self {
            discontinuity_guard,
            ewma_alpha,
        }
    }

    /// The [`broadcast_core::Profile`] preset; replace a field with its
    /// `with_*` setter. The smoothing factor is the same engineering choice
    /// in every profile; only the discontinuity guard is sized.
    #[must_use]
    pub fn for_profile(profile: broadcast_core::Profile) -> Self {
        Self::new(
            profile.select(
                PCR_GUARD_EMBEDDED,
                PCR_GUARD_DEVICE,
                PCR_GUARD_SERVER,
                PCR_GUARD_HEADEND,
            ),
            PCR_ALPHA,
        )
    }

    /// Replace the discontinuity guard.
    #[must_use]
    pub fn with_discontinuity_guard(mut self, value: Duration) -> Self {
        self.discontinuity_guard = value;
        self
    }

    /// Replace the smoothing factor.
    #[must_use]
    pub fn with_ewma_alpha(mut self, value: f64) -> Self {
        self.ewma_alpha = value;
        self
    }
}

/// Embedded: 1 s before a PCR gap is called a discontinuity. Provisional until measured on armv7/wasm32 (#4766).
const PCR_GUARD_EMBEDDED: Duration = Duration::from_secs(1);
/// Device: 5 s, long enough for a player's seek.
const PCR_GUARD_DEVICE: Duration = Duration::from_secs(5);
/// Server: 10 s, the live probe's production guard.
const PCR_GUARD_SERVER: Duration = Duration::from_secs(10);
/// Headend: 10 s, the production guard.
const PCR_GUARD_HEADEND: Duration = Duration::from_secs(10);
/// All profiles: weight 0.1 on a new PCR interval against history.
const PCR_ALPHA: f64 = 0.1;

/// One PID's running PCR/arrival state.
struct PidState {
    last_pcr_27mhz: u64,
    last_arrival: Duration,
    drift_ewma_ppm: f64,
    have_drift: bool,
}

/// The result of observing one new PCR value on a PID, once at least a
/// second PCR has been seen (the first is a baseline with nothing to compare
/// against).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PcrSample {
    /// The PID this sample concerns.
    pub pid: Pid,
    /// Smoothed (EWMA) interval-error, parts-per-million: positive means the
    /// PCR is advancing faster than wall-clock arrival time, negative slower.
    pub drift_ppm: f64,
    /// `|latest interval-error - drift_ppm|` — how far this specific interval
    /// deviated from the smoothed baseline.
    pub jitter_ppm: f64,
}

/// Per-PID PCR interval-error tracker. See the module docs for what this
/// does and does not measure.
pub(crate) struct PcrTracker {
    pids: BTreeMap<Pid, PidState>,
    limits: PcrLimits,
}

impl PcrTracker {
    pub(crate) fn new(limits: PcrLimits) -> Self {
        Self {
            pids: BTreeMap::new(),
            limits,
        }
    }

    /// Drop `pid`'s baseline so the next [`Self::observe`] starts fresh
    /// instead of measuring drift across a signalled discontinuity. Called
    /// when the adaptation field's `discontinuity_indicator` is set (ISO/IEC
    /// 13818-1 §2.4.3.4) — a broadcaster sets it precisely to say "the PCR
    /// series is not continuous here" (ad-insertion splice, channel switch),
    /// and without this a forward jump under [`PcrLimits::discontinuity_guard`] is
    /// measured as tens of millions of ppm of "drift" (W-CP-2).
    pub(crate) fn reset(&mut self, pid: Pid) {
        self.pids.remove(&pid);
    }

    /// Observe one PCR value (`pcr_27mhz`, already `Pcr::as_27mhz()`) on
    /// `pid`, arriving at wall-clock `t`. Returns `None` on the first PCR
    /// seen for this PID (nothing to compare against yet), or when the
    /// interval since the last PCR looks like a discontinuity rather than a
    /// measurable rate — see [`PcrLimits::discontinuity_guard`].
    pub(crate) fn observe(&mut self, pid: Pid, pcr_27mhz: u64, t: Duration) -> Option<PcrSample> {
        let state = self.pids.entry(pid).or_insert(PidState {
            last_pcr_27mhz: pcr_27mhz,
            last_arrival: t,
            drift_ewma_ppm: 0.0,
            have_drift: false,
        });

        if !state.have_drift && state.last_pcr_27mhz == pcr_27mhz && state.last_arrival == t {
            return None;
        }

        // Modular forward distance on the 2^33*300 PCR circle. NOT
        // `wrapping_sub(..) % M`: M is not a power of two, so that form is
        // wrong whenever the PCR wraps or steps backward.
        let pcr_delta_ticks = pcr_forward_distance(state.last_pcr_27mhz, pcr_27mhz);
        let pcr_delta = Duration::from_secs_f64(pcr_delta_ticks as f64 / PCR_HZ as f64);
        let wall_delta = t.saturating_sub(state.last_arrival);

        state.last_pcr_27mhz = pcr_27mhz;
        state.last_arrival = t;

        if wall_delta.is_zero()
            || wall_delta > self.limits.discontinuity_guard
            || pcr_delta > self.limits.discontinuity_guard
        {
            // Non-monotonic/zero caller clock, or a gap wide enough to be a
            // real discontinuity rather than a rate to measure — do not
            // fabricate a drift number across it.
            state.have_drift = false;
            return None;
        }

        let alpha = self.limits.ewma_alpha;
        let error_ppm = (pcr_delta.as_secs_f64() - wall_delta.as_secs_f64())
            / wall_delta.as_secs_f64()
            * 1_000_000.0;

        let jitter_ppm = if state.have_drift {
            (error_ppm - state.drift_ewma_ppm).abs()
        } else {
            0.0
        };
        state.drift_ewma_ppm = if state.have_drift {
            alpha * error_ppm + (1.0 - alpha) * state.drift_ewma_ppm
        } else {
            error_ppm
        };
        state.have_drift = true;

        Some(PcrSample {
            pid,
            drift_ppm: state.drift_ewma_ppm,
            jitter_ppm,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec::Vec;
    use broadcast_common::clock33::PCR_WRAP_27MHZ;

    const TEST_LIMITS: PcrLimits = PcrLimits::new(Duration::from_secs(10), 0.1);

    /// A perfectly steady 27 MHz PCR advancing in lock-step with wall-clock
    /// arrival must settle to ~0 ppm drift and ~0 jitter.
    #[test]
    fn steady_pcr_settles_near_zero_drift() {
        let mut tracker = PcrTracker::new(TEST_LIMITS);
        let pid = 0x0100;
        let mut pcr = 0u64;
        let mut t = Duration::ZERO;
        let mut last = None;
        for _ in 0..20 {
            pcr += PCR_HZ / 10; // exactly 100ms worth of 27MHz ticks
            t += Duration::from_millis(100);
            last = tracker.observe(Pid::from_wire_masked(pid), pcr, t);
        }
        let sample = last.expect("must have a sample after >1 observation");
        assert!(
            sample.drift_ppm.abs() < 1.0,
            "expected ~0 ppm drift, got {}",
            sample.drift_ppm
        );
        assert!(
            sample.jitter_ppm.abs() < 1.0,
            "expected ~0 ppm jitter, got {}",
            sample.jitter_ppm
        );
    }

    /// ISO/IEC 13818-1 §2.4.2.2: the PCR is `base(33) * 300 + ext(9)`, so it
    /// wraps at `2^33 * 300` ticks (~26.5 h). A steady PCR that crosses that
    /// wrap must keep measuring ~0 ppm drift: the delta across the wrap is the
    /// true 100 ms, not a modulo-of-a-u64-wrap artefact. (No committed or
    /// archived capture is >26 h long, so this is a spec-derived vector.)
    #[test]
    fn steady_pcr_across_the_wrap_keeps_zero_drift() {
        let mut tracker = PcrTracker::new(TEST_LIMITS);
        let pid = Pid::from_const(0x0100);
        let step = PCR_HZ / 10;
        // Start 5 steps before the wrap so the series crosses it.
        let mut pcr = PCR_WRAP_27MHZ - 5 * step;
        let mut t = Duration::ZERO;
        let mut samples = Vec::new();
        for _ in 0..12 {
            pcr = (pcr + step) % PCR_WRAP_27MHZ;
            t += Duration::from_millis(100);
            samples.push(tracker.observe(pid, pcr, t));
        }
        let last = samples.last().unwrap().expect("sample");
        assert!(last.drift_ppm.abs() < 1.0, "drift {}", last.drift_ppm);
        // Every post-baseline observation, including the wrapping one, is a
        // measurable ~100 ms interval (not discarded as a discontinuity).
        assert!(samples[1..].iter().all(|s| s.is_some()));
    }

    /// A PCR running measurably fast relative to wall-clock arrival (encoder
    /// clock running hot) must show up as positive drift of the right
    /// magnitude — this is the bite: mutating the tracker to compare the
    /// wrong two durations, or to drop the `* 1_000_000.0` scale, changes
    /// this number.
    #[test]
    fn fast_pcr_reports_positive_drift_of_expected_magnitude() {
        let mut tracker = PcrTracker::new(TEST_LIMITS);
        let pid = 0x0100;
        // 27,002,700 Hz signalled against a 27,000,000 Hz wall-clock
        // reference: exactly +100 ppm high.
        let signalled_hz = PCR_HZ + 2_700;
        let mut pcr = 0u64;
        let mut t = Duration::ZERO;
        let mut last = None;
        for _ in 0..30 {
            pcr += signalled_hz / 10;
            t += Duration::from_millis(100);
            last = tracker.observe(Pid::from_wire_masked(pid), pcr, t);
        }
        let sample = last.unwrap();
        assert!(
            (sample.drift_ppm - 100.0).abs() < 1.0,
            "expected ~100 ppm drift, got {}",
            sample.drift_ppm
        );
    }

    /// A first observation on a PID has nothing to compare against and must
    /// not fabricate a sample.
    #[test]
    fn first_observation_yields_no_sample() {
        let mut tracker = PcrTracker::new(TEST_LIMITS);
        assert_eq!(
            tracker.observe(Pid::from_const(0x0100), 12_345, Duration::from_millis(1)),
            None
        );
    }

    /// A multi-second gap (stream cut / restart) must be treated as a
    /// discontinuity, not measured as an implausible drift spike.
    #[test]
    fn large_gap_is_treated_as_discontinuity_not_drift() {
        let mut tracker = PcrTracker::new(TEST_LIMITS);
        let pid = 0x0100;
        assert_eq!(
            tracker.observe(Pid::from_wire_masked(pid), 0, Duration::ZERO),
            None
        );
        // 20 real seconds elapse with only a small PCR advance recorded —
        // this must not be reported as a multi-million-ppm drift.
        let sample = tracker.observe(
            Pid::from_wire_masked(pid),
            PCR_HZ / 10,
            Duration::from_secs(20),
        );
        assert!(
            sample.is_none(),
            "expected a suppressed discontinuity, got {sample:?}"
        );
    }

    /// W-CP-2: a signalled discontinuity (the broadcaster explicitly
    /// declaring the PCR series is not continuous, e.g. an ad-insertion
    /// splice) followed by a forward jump *under* [`PcrLimits::discontinuity_guard`]
    /// must not be measured as drift once `reset` has been called for it —
    /// without the reset, a 2s jump over a 40ms interval reports roughly
    /// 5×10^7 ppm.
    #[test]
    fn reset_suppresses_drift_across_a_signalled_discontinuity() {
        let mut tracker = PcrTracker::new(TEST_LIMITS);
        let pid = 0x0100;
        let mut pcr = 0u64;
        let mut t = Duration::ZERO;
        // Establish a steady baseline first.
        for _ in 0..5 {
            pcr += PCR_HZ / 10;
            t += Duration::from_millis(100);
            tracker.observe(Pid::from_wire_masked(pid), pcr, t);
        }

        // A 2-second forward PCR jump over a 40ms wall-clock interval — the
        // shape of a real splice discontinuity — but the caller has just
        // told us (via `reset`) that this PID's PCR series discontinued.
        tracker.reset(Pid::from_wire_masked(pid));
        pcr += PCR_HZ * 2;
        t += Duration::from_millis(40);
        let sample = tracker.observe(Pid::from_wire_masked(pid), pcr, t);
        assert_eq!(
            sample, None,
            "a reset PID's next observation must be treated as a fresh \
             baseline (no sample), not measured as drift: got {sample:?}"
        );

        // The PID resumes normal tracking afterwards.
        pcr += PCR_HZ / 10;
        t += Duration::from_millis(100);
        let sample = tracker
            .observe(Pid::from_wire_masked(pid), pcr, t)
            .expect("tracking resumes");
        assert!(
            sample.drift_ppm.abs() < 1.0,
            "expected ~0 ppm drift after the reset settles, got {}",
            sample.drift_ppm
        );
    }

    /// PIDs are tracked independently: a fast PID and a steady PID must not
    /// influence each other's drift.
    #[test]
    fn pids_are_tracked_independently() {
        let mut tracker = PcrTracker::new(TEST_LIMITS);
        let steady_pid = 0x0100;
        let fast_pid = 0x0200;
        let mut steady_pcr = 0u64;
        let mut fast_pcr = 0u64;
        let mut t = Duration::ZERO;
        let mut steady_sample = None;
        let mut fast_sample = None;
        for _ in 0..20 {
            steady_pcr += PCR_HZ / 10;
            fast_pcr += (PCR_HZ + 27_000) / 10; // +1000 ppm
            t += Duration::from_millis(100);
            steady_sample = tracker.observe(
                Pid::try_new(steady_pid).expect("pid fits the 13-bit field"),
                steady_pcr,
                t,
            );
            fast_sample = tracker.observe(
                Pid::try_new(fast_pid).expect("pid fits the 13-bit field"),
                fast_pcr,
                t,
            );
        }
        assert!(steady_sample.unwrap().drift_ppm.abs() < 1.0);
        assert!((fast_sample.unwrap().drift_ppm - 1000.0).abs() < 5.0);
    }

    /// A stuck PCR source repeating the same value at a later arrival time is
    /// a measurable rate: the value advanced by zero while wall-clock moved
    /// 100 ms on, so the interval error is exactly -10^6 ppm. Treating the
    /// repeat as "nothing to compare yet" leaves a stalled encoder clock
    /// invisible.
    #[test]
    fn repeated_pcr_at_a_later_arrival_reports_full_negative_drift() {
        let mut tracker = PcrTracker::new(TEST_LIMITS);
        let pid = Pid::from_const(0x0100);
        assert_eq!(tracker.observe(pid, 1_000, Duration::from_millis(1)), None);
        let sample = tracker
            .observe(pid, 1_000, Duration::from_millis(101))
            .expect("a repeated PCR over a 100 ms wall step is a measurable interval");
        assert!(
            (sample.drift_ppm + 1_000_000.0).abs() < 1.0,
            "expected -1000000 ppm drift, got {}",
            sample.drift_ppm
        );
    }

    /// A new PCR value arriving at the same wall-clock instant as the previous
    /// observation is a zero-length interval: it must not be measured, but it
    /// must still become the new baseline with the drift EWMA restarted, so
    /// the next real interval is measured from it (audit a23cp #3425).
    #[test]
    fn same_arrival_time_with_new_pcr_rebaselines_without_a_sample() {
        let mut tracker = PcrTracker::new(TEST_LIMITS);
        let pid = Pid::from_const(0x0100);
        let mut pcr = 0u64;
        let mut t = Duration::ZERO;
        for _ in 0..5 {
            pcr += PCR_HZ / 10;
            t += Duration::from_millis(100);
            tracker.observe(pid, pcr, t);
        }

        pcr += PCR_HZ / 10;
        assert_eq!(
            tracker.observe(pid, pcr, t),
            None,
            "a zero-length wall interval must not be measured"
        );

        pcr += (PCR_HZ + 2_700) / 10;
        t += Duration::from_millis(100);
        let sample = tracker.observe(pid, pcr, t).expect("sample");
        assert!(
            (sample.drift_ppm - 100.0).abs() < 1.0,
            "the skipped interval's PCR must be the new baseline: expected \
             ~100 ppm drift, got {}",
            sample.drift_ppm
        );
        assert!(
            sample.jitter_ppm.abs() < 1.0,
            "the EWMA must restart after the skipped interval, got {} ppm",
            sample.jitter_ppm
        );
    }

    /// An exact duplicate observation (same PCR, same arrival time) with drift
    /// already established must also restart the EWMA rather than being
    /// absorbed as a normal interval (audit a23cp #3425).
    #[test]
    fn exact_duplicate_observation_restarts_the_drift_ewma() {
        let mut tracker = PcrTracker::new(TEST_LIMITS);
        let pid = Pid::from_const(0x0100);
        let mut pcr = 0u64;
        let mut t = Duration::ZERO;
        for _ in 0..5 {
            pcr += PCR_HZ / 10;
            t += Duration::from_millis(100);
            tracker.observe(pid, pcr, t);
        }

        assert_eq!(tracker.observe(pid, pcr, t), None, "duplicate observation");

        pcr += (PCR_HZ + 2_700) / 10;
        t += Duration::from_millis(100);
        let sample = tracker.observe(pid, pcr, t).expect("sample");
        assert!(
            sample.jitter_ppm.abs() < 1.0,
            "the duplicate must restart the EWMA (jitter 0), got {} ppm",
            sample.jitter_ppm
        );
        assert!(
            (sample.drift_ppm - 100.0).abs() < 1.0,
            "expected ~100 ppm drift from the restarted EWMA, got {}",
            sample.drift_ppm
        );
    }

    /// A DIFFERENT PCR at the same arrival instant on a PID with no drift yet
    /// established must still update the baseline, so the next interval is
    /// measured from it (audit a23cp #3425).
    #[test]
    fn different_pcr_at_the_same_arrival_time_becomes_the_new_baseline() {
        let mut tracker = PcrTracker::new(TEST_LIMITS);
        let pid = Pid::from_const(0x0100);
        assert_eq!(tracker.observe(pid, 0, Duration::ZERO), None);
        assert_eq!(
            tracker.observe(pid, PCR_HZ / 10, Duration::ZERO),
            None,
            "zero wall interval: no sample"
        );
        let sample = tracker
            .observe(pid, PCR_HZ / 5, Duration::from_millis(100))
            .expect("sample");
        assert!(
            sample.drift_ppm.abs() < 1.0,
            "the same-instant observation must be the new baseline: expected \
             ~0 ppm drift, got {}",
            sample.drift_ppm
        );
    }

    /// A forward PCR jump of 20 s over normal 100 ms wall spacing is a
    /// discontinuity by the PCR-side clause of the guard: reporting it would
    /// be ~2x10^8 ppm of "drift" (audit a23cp #3426).
    #[test]
    fn forward_pcr_jump_beyond_the_guard_is_a_discontinuity() {
        let mut tracker = PcrTracker::new(TEST_LIMITS);
        let pid = Pid::from_const(0x0100);
        assert_eq!(tracker.observe(pid, 0, Duration::ZERO), None);
        assert_eq!(
            tracker.observe(pid, 20 * PCR_HZ, Duration::from_millis(100)),
            None,
            "a 20 s PCR jump over a 100 ms wall step is a discontinuity, not drift"
        );
    }

    /// An advance of exactly [`PcrLimits::discontinuity_guard`] is still measurable: the
    /// guard is exclusive, and a PCR and wall delta that both sit exactly on
    /// 10 s must produce a real ~0 ppm sample (audit a23cp #3426).
    #[test]
    fn pcr_advance_of_exactly_the_guard_is_still_measured() {
        let mut tracker = PcrTracker::new(TEST_LIMITS);
        let pid = Pid::from_const(0x0100);
        assert_eq!(tracker.observe(pid, 0, Duration::from_secs(1)), None);
        let sample = tracker.observe(pid, 10 * PCR_HZ, Duration::from_secs(11));
        let sample = sample.expect("a 10 s PCR delta over 10 s of wall time is a rate, not a gap");
        assert!(
            sample.drift_ppm.abs() < 1.0,
            "expected ~0 ppm drift at the exact guard boundary, got {}",
            sample.drift_ppm
        );
    }

    /// One tick past the guard on the PCR side is a discontinuity: the guard
    /// is `>`, not `==` (audit a23cp #3426).
    #[test]
    fn pcr_advance_one_tick_beyond_the_guard_is_a_discontinuity() {
        let mut tracker = PcrTracker::new(TEST_LIMITS);
        let pid = Pid::from_const(0x0100);
        assert_eq!(tracker.observe(pid, 0, Duration::from_secs(1)), None);
        assert_eq!(
            tracker.observe(pid, 10 * PCR_HZ + 1, Duration::from_secs(11)),
            None,
            "a PCR delta above the guard must not be measured as drift"
        );
    }

    /// The jitter signal is `|this interval - the smoothed drift|`, so a
    /// perfectly steady but offset clock has ~0 jitter, and one outlying
    /// interval shows its true distance from the baseline — not the sum
    /// (audit a23cp #3427).
    #[test]
    fn steady_offset_clock_has_near_zero_jitter_and_an_outlier_shows_its_distance() {
        let mut tracker = PcrTracker::new(TEST_LIMITS);
        let pid = Pid::from_const(0x0100);
        let signalled_hz = PCR_HZ + 2_700; // +100 ppm
        let mut pcr = 0u64;
        let mut t = Duration::ZERO;
        let mut last = None;
        for _ in 0..100 {
            pcr += signalled_hz / 10;
            t += Duration::from_millis(100);
            last = tracker.observe(pid, pcr, t);
        }
        let sample = last.unwrap();
        assert!(
            (sample.drift_ppm - 100.0).abs() < 1.0,
            "expected ~100 ppm drift, got {}",
            sample.drift_ppm
        );
        assert!(
            sample.jitter_ppm.abs() < 1.0,
            "a steady +100 ppm clock has near-zero interval-to-baseline \
             deviation, got {} ppm",
            sample.jitter_ppm
        );

        pcr += (PCR_HZ + 8_100) / 10; // +300 ppm for this one interval
        t += Duration::from_millis(100);
        let outlier = tracker.observe(pid, pcr, t).expect("sample");
        assert!(
            (outlier.jitter_ppm - 200.0).abs() < 1.0,
            "jitter is |300 - 100| = 200 ppm, got {}",
            outlier.jitter_ppm
        );
    }

    #[test]
    fn the_discontinuity_guard_is_the_callers() {
        let pid = Pid::from_const(0x0100);
        for (guard, measured) in [
            (Duration::from_secs(1), false),
            (Duration::from_secs(5), true),
        ] {
            let mut tracker = PcrTracker::new(PcrLimits::new(guard, 0.1));
            tracker.observe(pid, 0, Duration::ZERO);
            tracker.observe(pid, PCR_HZ / 10, Duration::from_millis(100));
            let sample =
                tracker.observe(pid, PCR_HZ / 10 + 2 * PCR_HZ, Duration::from_millis(2_100));
            assert_eq!(sample.is_some(), measured, "guard {guard:?}");
        }
    }

    #[test]
    fn the_smoothing_factor_is_the_callers() {
        let pid = Pid::from_const(0x0100);
        let run = |alpha: f64| {
            let mut tracker = PcrTracker::new(PcrLimits::new(Duration::from_secs(10), alpha));
            tracker.observe(pid, 0, Duration::ZERO);
            tracker.observe(pid, PCR_HZ / 10, Duration::from_millis(100));
            let drifting = PCR_HZ / 10 + PCR_HZ / 10 + PCR_HZ / 1000;
            tracker
                .observe(pid, drifting, Duration::from_millis(200))
                .expect("measured")
                .drift_ppm
        };
        assert!((run(1.0) - 10_000.0).abs() < 1.0, "{}", run(1.0));
        assert!((run(0.5) - 5_000.0).abs() < 1.0, "{}", run(0.5));
    }

    #[test]
    fn profile_presets_are_pinned() {
        let server = PcrLimits::for_profile(broadcast_core::Profile::Server);
        assert_eq!(server.discontinuity_guard, Duration::from_secs(10));
        assert_eq!(server.ewma_alpha, 0.1);
        let headend = PcrLimits::for_profile(broadcast_core::Profile::Headend);
        assert_eq!(headend.discontinuity_guard, Duration::from_secs(10));
        assert_eq!(headend.ewma_alpha, 0.1);
        let embedded = PcrLimits::for_profile(broadcast_core::Profile::Embedded);
        let device = PcrLimits::for_profile(broadcast_core::Profile::Device);
        assert!(embedded.discontinuity_guard <= device.discontinuity_guard);
        assert!(device.discontinuity_guard <= server.discontinuity_guard);
        assert!(server.discontinuity_guard <= headend.discontinuity_guard);
        assert_eq!(
            headend
                .with_discontinuity_guard(Duration::from_secs(1))
                .discontinuity_guard,
            Duration::from_secs(1)
        );
        assert_eq!(headend.with_ewma_alpha(0.5).ewma_alpha, 0.5);
    }
}

#[cfg(test)]
mod doc_tests {
    #[test]
    fn choosing_limits_names_pcr_limits() {
        let source = include_str!("lib.rs");
        assert!(
            source.contains("`PcrLimits` here has no `Default`"),
            "the Choosing limits section must name the type it describes"
        );
    }
}
