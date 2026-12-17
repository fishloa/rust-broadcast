//! Shared media-clock pacing core: anchor, minimum-delay drift correction,
//! peak-referenced offset-settle re-anchor, exact renormalisation.
//!
//! A media clock is a wrapping counter at a fixed tick rate. [`MediaClock`]
//! describes one: its tick rate, its wrap modulus, the signed distance
//! between two readings and the exact renormalisation unit ([`Pcr27`] is the
//! 27 MHz PCR clock of ISO/IEC 13818-1 §2.4.3.5 through
//! [`broadcast_common::clock33`], [`Rtp`] is a 32-bit RTP timestamp through
//! [`broadcast_common::modular`], with the stream's clock rate as a const
//! generic parameter).
//!
//! The target of a clock reading is `anchor_wall + (last - anchor) / tick
//! rate`. The anchor is the wall instant of the first reading, of a flagged
//! discontinuity or of a re-anchor, plus the latency held at that moment.
//! Drift is corrected with a minimum-delay estimate. Over each
//! `drift_rebase_interval` the core records, on readings only, the largest
//! offset `target - now` (the least-delayed arrival) and the smallest. At the
//! first reading after the interval, when the window held at least two
//! samples, the held latency is updated from their spread (up to
//! `latency_budget`). It rises at once and moves the anchor later by exactly
//! the rise; otherwise it approaches the largest need of the last
//! `latency_decay_windows` windows by at most the deadband per window, each
//! decrease slewed onto the anchor linearly over the following window from
//! the latency actually applied, never below the held one. Separately, when
//! the least-delayed reading's offset, less the applied latency, lies further
//! than the `drift_rebase_tolerance` deadband from zero, the clock drift is
//! corrected: a later anchor at once, an earlier one slewed over the next
//! window when a budget is set and at once at budget zero (the live edge,
//! where the least-delayed reading is released at its arrival). The anchor
//! is clamped at `Instant` zero. Late arrivals,
//! such as a stall burst, never raise the largest offset; an early outlier
//! moves the anchor at most once and the next window moves it back.
//!
//! A lag, or a lead beyond the held latency, past `behind_threshold` that
//! every reading keeps for `offset_settle` re-anchors, so an unflagged step below the step limit does
//! not persist. The streak restarts when the size of the offset falls more
//! than the deadband below its peak in the streak, so a lag that grows and
//! then drains does not re-anchor.
//!
//! On readings the anchor is advanced by whole units of `u = 1e9 / gcd(1e9,
//! HZ)` nanoseconds, which is `HZ / gcd(1e9, HZ)` ticks — an exact integer in
//! both wall time and ticks for any clock rate (100 µs = 9 ticks at 90 kHz,
//! 10 ms = 441 ticks at 44.1 kHz, 1 µs = 27 ticks for the PCR clock) — keeping
//! each target exact and the clock distance from the anchor far below half
//! the wrap. All numbers come from [`PacerConfig::for_profile`] and its
//! `with_*` setters; the caller owns the clock and never lets the core read
//! one.

use alloc::collections::VecDeque;
use core::time::Duration;

use broadcast_common::clock33::{
    Clock27, PCR_EXT_MODULUS, PCR_HZ, WRAP_33BIT_HALF, pcr_signed_distance, pcr_ticks_from_duration,
};
use broadcast_common::modular::Modulus;
use broadcast_core::stage::Instant;
use broadcast_core::units::NANOS_PER_SEC;

use crate::error::{ConfigField, Error};

/// Hard cap on the offset of a target from the arrival clock (3 s).
pub const MAX_ANCHOR_OFFSET: Duration = Duration::from_secs(3);
/// Wall time over which the drift correction gathers offsets (60 s).
pub const DRIFT_REBASE_INTERVAL: Duration = Duration::from_secs(60);
/// Drift-correction window of the RTP send pacer's preset (2 s): a lasting
/// rise in arrival delay between one frame interval and the behind threshold
/// is absorbed within one window instead of a minute.
pub const RTP_DRIFT_REBASE_INTERVAL: Duration = Duration::from_secs(2);
/// Deadband of the drift correction and of the offset-settle progress
/// check (20 ms).
pub const DRIFT_REBASE_TOLERANCE: Duration = Duration::from_millis(20);
/// Largest accepted clock-to-clock step either way (1 s, ten times the 100 ms
/// maximum PCR repetition of ISO/IEC 13818-1 §2.7.2,
/// `private/specs-verified/mpeg/mpeg-ts/tables/h222_0/pcr.md`).
pub const PCR_STEP_MAX: Duration = Duration::from_secs(1);
/// Lag past the target before a packet is declared behind (200 ms).
pub const BEHIND_THRESHOLD: Duration = Duration::from_millis(200);
/// How long every reading must sit past `behind_threshold` on the same
/// side of its target before the core re-anchors (2 s).
pub const OFFSET_SETTLE: Duration = Duration::from_secs(2);

/// Latency the PCR preset may add to smooth a bursty arrival: none, so the
/// least-delayed packet of each drift window is released at its arrival
/// (the live edge).
pub const PCR_LATENCY_BUDGET: Duration = Duration::ZERO;
/// Latency the RTP send pacer's preset may add to smooth a bursty arrival
/// (500 ms): a producer that delivers up to this much media at once is paced
/// smoothly instead of at the live edge.
pub const RTP_LATENCY_BUDGET: Duration = Duration::from_millis(500);
/// Drift windows whose largest need the held latency decays toward (15,
/// about 30 s at the RTP preset's 2 s window). Stall spans vary from one
/// stall to the next; decaying on a shorter memory lets a run of smaller
/// stalls lower the held latency, and the next larger stall then arrives
/// late. The 25 fps I-P-B-B soak with jitter and stalls needs 10; 15 keeps a
/// margin. Inert at a zero budget (the PCR preset).
pub const LATENCY_DECAY_WINDOWS: u32 = 15;

/// Fastest the anchor may move earlier, per second of wall time (10 ms, a 1 %
/// speed-up a viewer does not notice): a 480 ms chunk gap then moves it at
/// most 4.8 ms, well under one frame, so a downward slew never bursts a
/// frame. Moving it later is never limited.
pub const MAX_SLEW_RATE: Duration = Duration::from_millis(10);

/// Samples a drift window needs before it may move the anchor: one
/// sample cannot tell an outlier from the timeline.
const MIN_DRIFT_SAMPLES: u32 = 2;

/// The 32-bit RTP timestamp space (RFC 3550 §5.1).
const RTP_TIMESTAMP_SPACE: Modulus = Modulus::new::<32>();

/// The RTP clock rate of MPEG-2 TS over RTP (RFC 2250 §2): the default
/// `Rtp<HZ>` rate.
pub const RTP_DEFAULT_CLOCK_RATE: u32 = 90_000;

/// What the core rejected or could not do.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub enum ClockError {
    /// A reading was built for a clock other than the one the core paces, or
    /// for a clock rate that is not a tick rate.
    #[error("the reading's clock does not match the pacer's clock")]
    ClockMismatch,
}

/// A media clock: a wrapping counter at a fixed tick rate.
pub trait MediaClock: Copy + Ord {
    /// Ticks per second of the counter's clock.
    const HZ: i32;
    /// One wrap of the counter, in ticks.
    const WRAP: i64;

    /// The counter value, in ticks.
    #[must_use]
    fn ticks(self) -> u64;

    /// The value with tick count `ticks`, wrapping at [`Self::WRAP`].
    #[must_use]
    fn from_ticks_wrapping(ticks: u64) -> Self;

    /// Signed modular distance `to - from`, in `(-WRAP/2, WRAP/2]`.
    #[must_use]
    fn signed_distance(from: Self, to: Self) -> i64;

    /// The exact renormalisation unit: whole nanoseconds and ticks that name
    /// the same instant (`u = 1e9 / gcd(1e9, HZ)` ns = `HZ / gcd(1e9, HZ)`
    /// ticks).
    #[must_use]
    fn renormalise_unit() -> (u32, u64);

    /// The re-anchor cause naming a step from `from` to `to` on this clock.
    #[must_use]
    fn step_cause(from: Self, to: Self) -> ReanchorCause;

    /// `span` as a count of this clock's ticks: the 27 MHz PCR clock converts
    /// whole microseconds only ([`pcr_ticks_from_duration`]), any other clock
    /// keeps the nanoseconds.
    #[must_use]
    fn ticks_in(span: Duration) -> u64;
}

/// The 27 MHz PCR clock (ISO/IEC 13818-1 §2.4.3.5), 33-bit base and 9-bit
/// extension, wrapping through [`broadcast_common::clock33`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Pcr27(Clock27);

impl Pcr27 {
    /// A PCR value from 27 MHz ticks, reduced to the 33-bit PCR clock.
    #[must_use]
    pub fn from_ticks(ticks: u64) -> Self {
        Self(Clock27::from_27mhz_wrapping(ticks))
    }

    /// The typed 27 MHz clock value.
    #[must_use]
    pub fn clock27(self) -> Clock27 {
        self.0
    }
}

impl MediaClock for Pcr27 {
    const HZ: i32 = PCR_HZ as i32;
    const WRAP: i64 = (WRAP_33BIT_HALF * PCR_EXT_MODULUS * 2) as i64;

    fn ticks(self) -> u64 {
        self.0.ticks()
    }

    fn from_ticks_wrapping(ticks: u64) -> Self {
        Self(Clock27::from_27mhz_wrapping(ticks))
    }

    fn signed_distance(from: Self, to: Self) -> i64 {
        pcr_signed_distance(from.0.ticks(), to.0.ticks())
    }

    fn renormalise_unit() -> (u32, u64) {
        renormalise_unit(PCR_HZ as u32)
    }

    fn step_cause(from: Self, to: Self) -> ReanchorCause {
        ReanchorCause::PcrStep {
            from: from.0,
            to: to.0,
        }
    }

    fn ticks_in(span: Duration) -> u64 {
        pcr_ticks_from_duration(span)
    }
}

/// A 32-bit RTP timestamp (RFC 3550 §5.1) at a clock rate of `HZ` ticks per
/// second, wrapping at 2^32 ticks through [`broadcast_common::modular`].
/// `HZ` is the stream's clock rate, a number the caller states: `90 000`
/// for MPEG-2 TS over RTP (RFC 2250 §2), `48 000` for Opus, and so on.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Rtp<const HZ: u32 = RTP_DEFAULT_CLOCK_RATE>(u32);

impl<const HZ: u32> Rtp<HZ> {
    /// The timestamp `timestamp` on a clock of `HZ` Hz.
    ///
    /// # Errors
    /// [`Error::InvalidConfig`] naming [`ConfigField::RtpClockRate`] when `HZ`
    /// is zero or too large to be a tick rate.
    pub fn new(timestamp: u32) -> Result<Self, Error> {
        rtp_rate(HZ).map(|_| Self(timestamp))
    }

    /// The 32-bit timestamp.
    #[must_use]
    pub const fn timestamp(self) -> u32 {
        self.0
    }
}

impl<const HZ: u32> MediaClock for Rtp<HZ> {
    const HZ: i32 = HZ as i32;
    const WRAP: i64 = 1i64 << RTP_TIMESTAMP_SPACE.bits();

    fn ticks(self) -> u64 {
        u64::from(self.0)
    }

    fn from_ticks_wrapping(ticks: u64) -> Self {
        Self(RTP_TIMESTAMP_SPACE.reduce(ticks) as u32)
    }

    fn signed_distance(from: Self, to: Self) -> i64 {
        RTP_TIMESTAMP_SPACE.signed(u64::from(from.0), u64::from(to.0))
    }

    fn renormalise_unit() -> (u32, u64) {
        renormalise_unit(HZ)
    }

    fn step_cause(from: Self, to: Self) -> ReanchorCause {
        ReanchorCause::RtpStep {
            from: from.0,
            to: to.0,
            clock_rate: HZ,
        }
    }

    fn ticks_in(span: Duration) -> u64 {
        let nanos = u128::from(u64::try_from(span.as_nanos()).unwrap_or(u64::MAX));
        u64::try_from(nanos * u128::from(HZ) / u128::from(NANOS_PER_SEC)).unwrap_or(u64::MAX)
    }
}

/// The exact renormalisation unit for a clock of `hz` ticks per second:
/// `u = 1e9 / gcd(1e9, hz)` nanoseconds, which is `hz / gcd(1e9, hz)` ticks
/// (27 MHz: 1 µs = 27 ticks; 90 kHz: 100 µs = 9 ticks; 44.1 kHz: 10 ms = 441
/// ticks).
const fn renormalise_unit(hz: u32) -> (u32, u64) {
    let mut a = NANOS_PER_SEC as u128;
    let mut b = hz as u128;
    while b != 0 {
        let next = a % b;
        a = b;
        b = next;
    }
    let divisor = a;
    (
        (NANOS_PER_SEC as u128 / divisor) as u32,
        (hz as u128 / divisor) as u64,
    )
}

fn rtp_rate(hz: u32) -> Result<i32, Error> {
    i32::try_from(hz)
        .map_err(|_| Error::InvalidConfig(ConfigField::RtpClockRate))
        .and_then(|rate| {
            if rate == 0 {
                Err(Error::InvalidConfig(ConfigField::RtpClockRate))
            } else {
                Ok(rate)
            }
        })
}

/// A clock reading at a wall instant: the pacing core's one input. A frame's
/// packets without a reading of their own share the newest reading; that is
/// how a multi-packet frame is paced.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Reading {
    at: Instant,
    clock: Option<ReadingClock>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ReadingClock {
    Pcr(Clock27),
    Rtp { timestamp: u32, rate: u32 },
}

impl Reading {
    /// A release decision with no clock reading: it takes the newest reading's
    /// target and changes nothing else.
    #[must_use]
    pub const fn at(at: Instant) -> Self {
        Self { at, clock: None }
    }

    /// A release decision carrying a PCR reading.
    #[must_use]
    pub const fn pcr(pcr: Clock27, at: Instant) -> Self {
        Self {
            at,
            clock: Some(ReadingClock::Pcr(pcr)),
        }
    }

    /// A release decision carrying an RTP timestamp on a clock of
    /// `clock_rate` Hz. A rate of zero builds a reading that no core accepts
    /// ([`ClockError::ClockMismatch`]).
    #[must_use]
    pub const fn rtp(timestamp: u32, clock_rate: u32, at: Instant) -> Self {
        Self {
            at,
            clock: Some(ReadingClock::Rtp {
                timestamp,
                rate: clock_rate,
            }),
        }
    }

    /// The arrival instant.
    #[must_use]
    pub const fn instant(self) -> Instant {
        self.at
    }

    /// The PCR reading, if this decision carries one.
    #[must_use]
    pub const fn pcr_reading(self) -> Option<Clock27> {
        match self.clock {
            Some(ReadingClock::Pcr(pcr)) => Some(pcr),
            _ => None,
        }
    }

    /// The RTP reading and its clock rate, if this decision carries one.
    #[must_use]
    pub const fn rtp_reading(self) -> Option<(u32, u32)> {
        match self.clock {
            Some(ReadingClock::Rtp { timestamp, rate }) => Some((timestamp, rate)),
            _ => None,
        }
    }

    fn is_reading(self) -> bool {
        self.clock.is_some()
    }

    fn clock<C: MediaClock>(self) -> Result<Option<C>, ClockError> {
        match self.clock {
            None => Ok(None),
            Some(ReadingClock::Pcr(pcr)) if C::HZ == Pcr27::HZ && C::WRAP == Pcr27::WRAP => {
                Ok(Some(C::from_ticks_wrapping(pcr.ticks())))
            }
            Some(ReadingClock::Rtp { timestamp, rate })
                if C::HZ > 0
                    && i64::from(rate) == i64::from(C::HZ)
                    && C::WRAP == Rtp::<90_000>::WRAP =>
            {
                Ok(Some(C::from_ticks_wrapping(u64::from(timestamp))))
            }
            Some(_) => Err(ClockError::ClockMismatch),
        }
    }
}

/// Caller-owned pacing policy for the shared core. No `Default`: start from a
/// profile preset.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[non_exhaustive]
pub struct PacerConfig {
    /// Maximum distance a target may sit from `now` before re-anchoring. A
    /// source that delivers more than this span of clock time at once (a whole
    /// file read without pacing its arrival, say) re-anchors.
    pub max_anchor_offset: Duration,
    /// Wall time over which clock offsets are gathered before a drift
    /// correction, and the clock span after which the anchor is advanced
    /// without moving any target.
    pub drift_rebase_interval: Duration,
    /// Deadband: a drift correction happens only when the largest clock
    /// offset of a window lies further than this from zero; an offset-settle
    /// streak restarts when the offset falls more than this below its peak.
    pub drift_rebase_tolerance: Duration,
    /// Maximum signed clock step accepted without re-anchoring.
    pub pcr_step_max: Duration,
    /// Lag past the target before a `Behind` event.
    pub behind_threshold: Duration,
    /// Wall time every reading must stay more than `behind_threshold`
    /// behind, or ahead of, its target before a re-anchor.
    pub offset_settle: Duration,
    /// Latency the pacer may add to smooth a bursty arrival. Over each drift
    /// window the spread of the reading offsets (largest minus smallest)
    /// up to this budget is held on the least-delayed reading, so a later
    /// reading that stays within the largest spread of the recent windows is
    /// not late. Zero keeps the live edge: the least-delayed reading is
    /// released at its arrival.
    pub latency_budget: Duration,
    /// Drift windows whose largest need the held latency decays toward, by
    /// at most `drift_rebase_tolerance` per window, each decrease slewed onto
    /// the anchor over the following window. A larger need raises it at
    /// once.
    pub latency_decay_windows: u32,
    /// Fastest a downward anchor movement (a held-latency decrease, an
    /// earlier drift correction) may proceed, as the movement allowed per
    /// second of wall time. Each such slew runs over the longer of one drift
    /// window and `total / max_slew_rate` seconds. With a zero latency
    /// budget (the live-edge mode) a drift correction steps at once instead.
    /// After a re-anchor the anchor slews out the re-anchoring reading's
    /// excess (at most one chunk span, at most the budget): until
    /// `latency_budget / max_slew_rate` plus one drift window has elapsed a
    /// frame's latency is at most twice the budget plus one interval plus
    /// `max_hold`, then at most the budget plus one interval plus `max_hold`.
    pub max_slew_rate: Duration,
}

impl PacerConfig {
    /// The [`broadcast_core::Profile`] preset. All profiles share the same
    /// numbers: this is a sender's pacing policy, not a memory budget.
    #[must_use]
    pub fn for_profile(_profile: broadcast_core::Profile) -> Self {
        Self {
            max_anchor_offset: MAX_ANCHOR_OFFSET,
            drift_rebase_interval: DRIFT_REBASE_INTERVAL,
            drift_rebase_tolerance: DRIFT_REBASE_TOLERANCE,
            pcr_step_max: PCR_STEP_MAX,
            behind_threshold: BEHIND_THRESHOLD,
            offset_settle: OFFSET_SETTLE,
            latency_budget: PCR_LATENCY_BUDGET,
            latency_decay_windows: LATENCY_DECAY_WINDOWS,
            max_slew_rate: MAX_SLEW_RATE,
        }
    }

    /// The [`broadcast_core::Profile`] preset of the RTP send pacer: the
    /// [`for_profile`](Self::for_profile) numbers with the drift-correction
    /// window shortened to [`RTP_DRIFT_REBASE_INTERVAL`] and a latency
    /// budget of [`RTP_LATENCY_BUDGET`].
    #[must_use]
    pub fn for_rtp_profile(profile: broadcast_core::Profile) -> Self {
        Self {
            drift_rebase_interval: RTP_DRIFT_REBASE_INTERVAL,
            latency_budget: RTP_LATENCY_BUDGET,
            ..Self::for_profile(profile)
        }
    }

    /// Replace [`Self::max_anchor_offset`] and re-validate.
    ///
    /// # Errors
    /// [`Error::InvalidConfig`] when zero or below the clock step limit.
    pub fn with_max_anchor_offset(mut self, value: Duration) -> Result<Self, Error> {
        self.max_anchor_offset = value;
        self.validate()?;
        Ok(self)
    }

    /// Replace [`Self::drift_rebase_interval`] and re-validate.
    ///
    /// # Errors
    /// [`Error::InvalidConfig`] when zero, not above the tolerance, or when
    /// it and the clock step limit together reach half the PCR wrap.
    pub fn with_drift_rebase_interval(mut self, value: Duration) -> Result<Self, Error> {
        self.drift_rebase_interval = value;
        self.validate()?;
        Ok(self)
    }

    /// Replace [`Self::drift_rebase_tolerance`] and re-validate.
    ///
    /// # Errors
    /// [`Error::InvalidConfig`] when zero, or not below both the interval and
    /// the behind threshold.
    pub fn with_drift_rebase_tolerance(mut self, value: Duration) -> Result<Self, Error> {
        self.drift_rebase_tolerance = value;
        self.validate()?;
        Ok(self)
    }

    /// Replace [`Self::pcr_step_max`] and re-validate.
    ///
    /// # Errors
    /// [`Error::InvalidConfig`] when zero, above the offset cap, or when it
    /// and the drift-rebase interval together reach half the PCR wrap.
    pub fn with_pcr_step_max(mut self, value: Duration) -> Result<Self, Error> {
        self.pcr_step_max = value;
        self.validate()?;
        Ok(self)
    }

    /// Replace [`Self::behind_threshold`] and re-validate.
    ///
    /// # Errors
    /// [`Error::InvalidConfig`] when zero, not below the offset cap, or not
    /// above the drift-rebase tolerance.
    pub fn with_behind_threshold(mut self, value: Duration) -> Result<Self, Error> {
        self.behind_threshold = value;
        self.validate()?;
        Ok(self)
    }

    /// Replace [`Self::offset_settle`] and re-validate.
    ///
    /// # Errors
    /// [`Error::InvalidConfig`] when zero.
    pub fn with_offset_settle(mut self, value: Duration) -> Result<Self, Error> {
        self.offset_settle = value;
        self.validate()?;
        Ok(self)
    }

    /// Replace [`Self::latency_budget`] and re-validate.
    ///
    /// # Errors
    /// [`Error::InvalidConfig`] when not below the offset cap.
    pub fn with_latency_budget(mut self, value: Duration) -> Result<Self, Error> {
        self.latency_budget = value;
        self.validate()?;
        Ok(self)
    }

    /// Replace [`Self::latency_decay_windows`] and re-validate.
    ///
    /// # Errors
    /// [`Error::InvalidConfig`] when zero.
    pub fn with_latency_decay_windows(mut self, value: u32) -> Result<Self, Error> {
        self.latency_decay_windows = value;
        self.validate()?;
        Ok(self)
    }

    /// Replace [`Self::max_slew_rate`] and re-validate.
    ///
    /// # Errors
    /// [`Error::InvalidConfig`] when zero.
    pub fn with_max_slew_rate(mut self, value: Duration) -> Result<Self, Error> {
        self.max_slew_rate = value;
        self.validate()?;
        Ok(self)
    }

    /// Check every field and the combinations that would make the policy
    /// contradict itself, against the PCR clock.
    ///
    /// # Errors
    /// [`Error::InvalidConfig`] naming the failing field.
    pub fn validate(&self) -> Result<(), Error> {
        self.validate_for_clock(Pcr27::HZ as u32, Pcr27::WRAP as u64)
    }

    /// Check every field and the combinations that would make the policy
    /// contradict itself, against the wrap of the clock that will pace with
    /// it (`clock_rate` ticks per second, `wrap` ticks per turn): the
    /// drift-rebase interval plus the step limit must stay below half the
    /// wrap. [`PacerCore::new`] runs this against its own clock.
    ///
    /// # Errors
    /// [`Error::InvalidConfig`] naming the failing field.
    pub fn validate_for_clock(&self, clock_rate: u32, wrap: u64) -> Result<(), Error> {
        let invalid = |field| Err(Error::InvalidConfig(field));
        if self.max_anchor_offset.is_zero() {
            return invalid(ConfigField::PacerMaxAnchorOffset);
        }
        if self.drift_rebase_interval.is_zero() {
            return invalid(ConfigField::PacerDriftInterval);
        }
        if self.drift_rebase_tolerance.is_zero() {
            return invalid(ConfigField::PacerDriftTolerance);
        }
        if self.pcr_step_max.is_zero() {
            return invalid(ConfigField::PacerStep);
        }
        if self.behind_threshold.is_zero() {
            return invalid(ConfigField::PacerBehind);
        }
        if self.offset_settle.is_zero() {
            return invalid(ConfigField::PacerOffsetSettle);
        }
        if self.latency_decay_windows == 0 {
            return invalid(ConfigField::PacerLatencyDecay);
        }
        if self.max_slew_rate.is_zero() {
            return invalid(ConfigField::PacerSlewRate);
        }
        if self.drift_rebase_tolerance >= self.drift_rebase_interval
            || self.drift_rebase_tolerance >= self.behind_threshold
            || ticks_of(self.drift_rebase_interval, clock_rate)
                .saturating_add(ticks_of(self.pcr_step_max, clock_rate))
                >= wrap >> 1
        {
            return invalid(ConfigField::PacerOrdering);
        }
        if self.pcr_step_max > self.max_anchor_offset
            || self.latency_budget >= self.max_anchor_offset
        {
            return invalid(ConfigField::PacerOrdering);
        }
        Ok(())
    }
}

/// Why a pacer moved its anchor.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub enum ReanchorCause {
    /// A PCR step in either direction exceeded the configured step limit
    /// (the 27 MHz PCR clock of [`PcrPacer`](super::PcrPacer)).
    PcrStep {
        /// Last accepted PCR value.
        from: Clock27,
        /// PCR value that triggered the re-anchor.
        to: Clock27,
    },
    /// An RTP clock step in either direction exceeded the configured step
    /// limit (the clock of [`RtpSendPacer`](super::RtpSendPacer)): the clock
    /// moved by more than the limit, or restarted.
    RtpStep {
        /// Last accepted timestamp, in ticks of the pacer's clock.
        from: u32,
        /// Timestamp that triggered the re-anchor, in ticks of the pacer's
        /// clock.
        to: u32,
        /// Ticks per second of the pacer's clock.
        clock_rate: u32,
    },
    /// The target sat too far from `now` in either direction.
    OffsetBeyondCap {
        /// How far behind `now` the target was.
        behind: Duration,
        /// How far ahead of `now` the target was.
        ahead: Duration,
    },
    /// Every reading stayed past the behind threshold on one side of its
    /// target for the configured settle time.
    PersistentOffset {
        /// How far behind `now` the target was.
        behind: Duration,
        /// How far ahead of `now` the target was.
        ahead: Duration,
    },
}

impl ReanchorCause {
    /// Stable label of the cause.
    #[must_use]
    pub fn name(&self) -> &'static str {
        match self {
            Self::PcrStep { .. } => "pcr step",
            Self::RtpStep { .. } => "rtp step",
            Self::OffsetBeyondCap { .. } => "offset beyond cap",
            Self::PersistentOffset { .. } => "persistent offset",
        }
    }
}
broadcast_core::impl_spec_display!(ReanchorCause);

/// A status event produced by the core. A packet carries at most one; when
/// several apply the order is `Reanchored`, `DriftRebased`, `Behind`,
/// `Anchored`. The counters in [`PacerStats`] still record every one that
/// applied.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub enum PacerEvent {
    /// First clock reading seen, or first after
    /// [`PacerCore::on_discontinuity`].
    Anchored,
    /// The anchor moved because the clock or the offset broke its limits.
    Reanchored(ReanchorCause),
    /// The largest clock offset of the last interval lay outside the deadband,
    /// and the anchor moved by it.
    DriftRebased,
    /// `now` was past the target by more than the configured threshold.
    Behind {
        /// How far past the target `now` was.
        lag: Duration,
    },
}

impl PacerEvent {
    /// Stable label of the event.
    #[must_use]
    pub fn name(&self) -> &'static str {
        match self {
            Self::Anchored => "anchored",
            Self::Reanchored(_) => "reanchored",
            Self::DriftRebased => "drift rebased",
            Self::Behind { .. } => "behind",
        }
    }
}
broadcast_core::impl_spec_display!(PacerEvent);

/// One packet's pacing decision. A past or absent `at` means release now.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Release {
    at: Option<Instant>,
    event: Option<PacerEvent>,
}

impl Release {
    /// No release instant and no event: the newest target is not known yet.
    pub(crate) const fn none() -> Self {
        Self {
            at: None,
            event: None,
        }
    }

    /// Wall instant to release at, or `None` before the first clock reading.
    #[must_use]
    pub fn at(self) -> Option<Instant> {
        self.at
    }

    /// Status event raised by this packet, if any.
    #[must_use]
    pub fn event(self) -> Option<PacerEvent> {
        self.event
    }
}

/// Plain counters and the current anchor, exported by the host.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct PacerStats {
    /// Wall instant of the last anchor, re-anchor or drift rebase. The
    /// whole-microsecond advance that keeps the clock distance short does not
    /// move it.
    pub anchor: Instant,
    /// Packets given a release instant and not reported behind.
    pub paced: u64,
    /// Releases with a target ahead of `now`.
    pub ahead: u64,
    /// Packets arriving more than `behind_threshold` past the target.
    pub behind: u64,
    /// Anchors moved by a step, an offset cap or a persistent offset.
    pub reanchors: u64,
    /// Drift corrections of the anchor.
    pub drift_rebases: u64,
    /// Latency held on the least-delayed reading to smooth a bursty arrival,
    /// at most the configured `latency_budget`.
    pub latency: Duration,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Side {
    Behind,
    Ahead,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Streak {
    side: Side,
    since: Instant,
    reference: Duration,
}

/// The shared pacing core: a media clock anchored to the caller's wall clock.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PacerCore<C: MediaClock> {
    config: PacerConfig,
    anchor_wall: Instant,
    anchor_clock: Option<C>,
    last_clock: Option<C>,
    window_start: Instant,
    window: Option<Window>,
    streak: Option<Streak>,
    stats: PacerStats,
    last_behind: Duration,
    needs: VecDeque<Duration>,
    applied_latency: u64,
    latency_slew: Option<Slew>,
    drift_slew: Option<Slew>,
}

/// A downward anchor movement applied linearly over `span` nanoseconds:
/// `total * elapsed / span` nanoseconds have been applied at `elapsed` since
/// `from`, exactly `total` at the end.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Slew {
    from: Instant,
    span: u64,
    total: u64,
    applied: u64,
}

impl Slew {
    fn remaining(self) -> u64 {
        self.total.saturating_sub(self.applied)
    }
}

/// Move `slew` on to `now` and return the nanoseconds to apply now.
/// `applied` never falls, so a `now` earlier than one already seen applies
/// nothing again.
fn advance(slew: &mut Option<Slew>, now: Instant) -> u64 {
    let Some(current) = *slew else {
        return 0;
    };
    let elapsed = nanos(now.saturating_duration_since(current.from)).min(current.span);
    let due = u64::try_from(
        u128::from(current.total) * u128::from(elapsed) / u128::from(current.span.max(1)),
    )
    .unwrap_or(current.total)
    .max(current.applied);
    *slew = (elapsed < current.span).then_some(Slew {
        applied: due,
        ..current
    });
    due - current.applied
}

/// The reading offsets of one drift window, in nanoseconds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Window {
    highest: i128,
    lowest: i128,
    samples: u32,
}

impl PacerCore<Pcr27> {
    /// Decide a reading on the PCR clock: the reading is always this core's
    /// own clock, so the match error cannot occur and `None` never means a
    /// mismatch.
    pub(crate) fn observe_pcr(&mut self, reading: Reading) -> Result<Release, ClockError> {
        self.observe(reading)
    }
}

impl<C: MediaClock> PacerCore<C> {
    /// Build a core, checking the caller's policy against the clock's wrap:
    /// the drift-rebase interval plus the step limit must stay below half the
    /// wrap of the clock actually in use.
    ///
    /// # Errors
    /// [`Error::InvalidConfig`] when a field is zero or inconsistent for
    /// this clock, or the clock rate is outside what a tick rate can be.
    pub fn new(config: PacerConfig) -> Result<Self, Error> {
        let rate =
            u32::try_from(C::HZ).map_err(|_| Error::InvalidConfig(ConfigField::RtpClockRate))?;
        rtp_rate(rate)?;
        config.validate_for_clock(rate, u64::try_from(C::WRAP).unwrap_or(0))?;
        Ok(Self {
            config,
            anchor_wall: Instant::ZERO,
            anchor_clock: None,
            last_clock: None,
            window_start: Instant::ZERO,
            window: None,
            streak: None,
            stats: PacerStats {
                anchor: Instant::ZERO,
                paced: 0,
                ahead: 0,
                behind: 0,
                reanchors: 0,
                drift_rebases: 0,
                latency: Duration::ZERO,
            },
            last_behind: Duration::ZERO,
            needs: VecDeque::new(),
            applied_latency: 0,
            latency_slew: None,
            drift_slew: None,
        })
    }

    /// Report a flagged discontinuity or a clock source change. The next
    /// reading anchors a fresh timeline at the caller's `now`.
    pub fn on_discontinuity(&mut self) {
        self.last_behind = Duration::ZERO;
        self.latency_slew = None;
        self.drift_slew = None;
        self.anchor_clock = None;
        self.last_clock = None;
        self.window = None;
        self.streak = None;
    }

    /// Current counters and anchor.
    #[must_use]
    pub fn stats(&self) -> PacerStats {
        self.stats
    }

    /// How far behind its target the last release decision was (zero when
    /// on time or ahead, and after a re-anchor, whose target is the new
    /// anchor).
    #[must_use]
    pub fn last_behind(&self) -> Duration {
        self.last_behind
    }

    /// The pacing policy the core was built with.
    #[must_use]
    pub fn config(&self) -> PacerConfig {
        self.config
    }

    /// Decide when the packet carrying this clock reading (if any) must be
    /// released.
    ///
    /// # Errors
    /// [`ClockError::ClockMismatch`] when the reading's clock is not this
    /// core's clock (another clock kind, another rate, or a zero rate); the
    /// core is unchanged.
    pub fn observe(&mut self, reading: Reading) -> Result<Release, ClockError> {
        let now = reading.at;
        let carried = reading.clock::<C>()?;
        let mut event = None;
        let mut anchored = false;
        if let Some(next) = carried {
            match self.last_clock {
                None => {
                    self.anchor(next, now);
                    event = Some(PacerEvent::Anchored);
                    anchored = true;
                }
                Some(last) => {
                    let step = C::signed_distance(last, next);
                    if i128::from(step).abs() > i128::from(C::ticks_in(self.config.pcr_step_max)) {
                        event = Some(PacerEvent::Reanchored(C::step_cause(last, next)));
                        self.stats.reanchors += 1;
                        self.anchor(next, now);
                        anchored = true;
                    } else {
                        self.last_clock = Some(next);
                    }
                }
            }
        }

        let (Some(anchor_clock), Some(last)) = (self.anchor_clock, self.last_clock) else {
            self.last_behind = Duration::ZERO;
            return Ok(Release { at: None, event });
        };
        self.advance_slew(now);
        let mut offset = i128::from(self.anchor_wall.as_nanos())
            + elapsed_nanos::<C>(anchor_clock, last)
            - i128::from(now.as_nanos());
        let ahead = span(offset);
        let behind = span(-offset);
        self.last_behind = behind;
        if ahead > self.config.max_anchor_offset || behind > self.config.max_anchor_offset {
            return Ok(self.reanchor(
                now,
                behind,
                ReanchorCause::OffsetBeyondCap { behind, ahead },
            ));
        }

        let carries_reading = reading.is_reading() && !anchored;
        if carries_reading && let Some(cause) = self.track_offset(behind, ahead, now) {
            return Ok(self.reanchor(now, behind, cause));
        }

        let is_behind = behind > self.config.behind_threshold;
        if is_behind {
            event = Some(PacerEvent::Behind { lag: behind });
            self.stats.behind += 1;
        }

        if carries_reading {
            if let Some(shift) = self.correct_drift(now) {
                self.anchor_wall = instant(i128::from(now.as_nanos()) + offset - shift);
                offset = i128::from(self.anchor_wall.as_nanos()) - i128::from(now.as_nanos());
                self.last_behind = span(-offset);
                self.anchor_clock = self.last_clock;
                self.stats.anchor = self.anchor_wall;
                self.stats.drift_rebases += 1;
                event = Some(PacerEvent::DriftRebased);
            }
            self.track_window(
                offset
                    - i128::from(self.applied_latency)
                    - i128::from(self.drift_slew.map_or(0, Slew::remaining)),
            );
        }
        if reading.is_reading() && self.renormalise() {
            offset = i128::from(self.anchor_wall.as_nanos())
                + elapsed_nanos::<C>(
                    self.anchor_clock.unwrap_or(anchor_clock),
                    self.last_clock.unwrap_or(last),
                )
                - i128::from(now.as_nanos());
        }

        let ahead = span(offset);
        let at = if ahead.is_zero() {
            now
        } else {
            later(now, ahead)
        };
        if !is_behind {
            self.stats.paced += 1;
            if at > now {
                self.stats.ahead += 1;
            }
        }
        Ok(Release {
            at: Some(at),
            event,
        })
    }

    /// Close a drift window: hold the latency its spread needs and correct
    /// the clock drift its least-delayed reading shows. Returns the shift to
    /// move the anchor by at once (positive: earlier), if any. A rise of the
    /// held latency moves the anchor later at once by exactly the rise; a
    /// decrease is slewed from the latency actually applied, never below the
    /// held one. A drift correction moves the anchor later at once; with a
    /// latency budget it moves it earlier by a capped slew that runs on
    /// across window closes until done (at budget zero, the live edge, at
    /// once). Only the drift correction has a deadband.
    fn correct_drift(&mut self, now: Instant) -> Option<i128> {
        if now.saturating_duration_since(self.window_start) < self.config.drift_rebase_interval {
            return None;
        }
        self.window_start = now;
        let window = self.window.take()?;
        if window.samples < MIN_DRIFT_SAMPLES {
            return None;
        }
        self.hold_latency(span(window.highest - window.lowest));
        let held = nanos(self.stats.latency);
        let mut shift = 0i128;
        if held >= self.applied_latency {
            shift -= i128::from(held - self.applied_latency);
            self.applied_latency = held;
            self.latency_slew = None;
        } else {
            self.latency_slew = Some(self.slew(now, self.applied_latency - held));
        }
        let deadband = i128::from(nanos(self.config.drift_rebase_tolerance));
        let smoothing = !self.config.latency_budget.is_zero();
        if window.highest < -deadband || (window.highest > deadband && !smoothing) {
            shift += window.highest;
        } else if window.highest > deadband {
            let earlier = u64::try_from(window.highest).unwrap_or(u64::MAX);
            let total = earlier.saturating_add(self.drift_slew.map_or(0, Slew::remaining));
            self.drift_slew = Some(self.slew(now, total));
        }
        (shift != 0).then_some(shift)
    }

    /// Hold the largest need of the last `latency_decay_windows` windows
    /// (each window's offset spread, capped at the budget): a larger need is
    /// held at once, a smaller one is approached by at most the deadband per
    /// window.
    fn hold_latency(&mut self, spread: Duration) {
        self.needs.push_back(spread.min(self.config.latency_budget));
        let keep = usize::try_from(self.config.latency_decay_windows).unwrap_or(usize::MAX);
        while self.needs.len() > keep {
            self.needs.pop_front();
        }
        let target = self.needs.iter().copied().max().unwrap_or_default();
        self.stats.latency = if target >= self.stats.latency {
            target
        } else {
            self.stats
                .latency
                .saturating_sub(self.config.drift_rebase_tolerance)
                .max(target)
        };
    }

    /// A slew of `total` nanoseconds from `now`, over the longer of one
    /// drift window and `total / max_slew_rate` seconds.
    fn slew(&self, now: Instant, total: u64) -> Slew {
        let window = nanos(self.config.drift_rebase_interval);
        let rate = u128::from(nanos(self.config.max_slew_rate).max(1));
        let capped = (u128::from(total) * u128::from(NANOS_PER_SEC)).div_ceil(rate);
        Slew {
            from: now,
            span: u64::try_from(capped).unwrap_or(u64::MAX).max(window),
            total,
            applied: 0,
        }
    }

    fn advance_slew(&mut self, now: Instant) {
        let latency = advance(&mut self.latency_slew, now);
        self.applied_latency = self.applied_latency.saturating_sub(latency);
        let drift = advance(&mut self.drift_slew, now);
        self.anchor_wall = self
            .anchor_wall
            .checked_sub(Duration::from_nanos(latency.saturating_add(drift)))
            .unwrap_or(Instant::ZERO);
    }

    fn track_window(&mut self, offset: i128) {
        self.window = Some(match self.window {
            Some(window) => Window {
                highest: window.highest.max(offset),
                lowest: window.lowest.min(offset),
                samples: window.samples.saturating_add(1),
            },
            None => Window {
                highest: offset,
                lowest: offset,
                samples: 1,
            },
        });
    }

    fn track_offset(
        &mut self,
        behind: Duration,
        ahead: Duration,
        now: Instant,
    ) -> Option<ReanchorCause> {
        let lead = ahead.saturating_sub(Duration::from_nanos(self.applied_latency));
        let (side, magnitude) = if behind > self.config.behind_threshold {
            (Side::Behind, behind)
        } else if lead > self.config.behind_threshold {
            (Side::Ahead, lead)
        } else {
            self.streak = None;
            return None;
        };
        let restart = Streak {
            side,
            since: now,
            reference: magnitude,
        };
        let streak = match self.streak {
            Some(streak)
                if streak.side == side
                    && magnitude.saturating_add(self.config.drift_rebase_tolerance)
                        >= streak.reference =>
            {
                Streak {
                    reference: streak.reference.max(magnitude),
                    ..streak
                }
            }
            _ => restart,
        };
        self.streak = Some(streak);
        (now.saturating_duration_since(streak.since) >= self.config.offset_settle)
            .then_some(ReanchorCause::PersistentOffset { behind, ahead })
    }

    fn reanchor(&mut self, now: Instant, behind: Duration, cause: ReanchorCause) -> Release {
        self.latency_slew = None;
        self.drift_slew = None;
        self.applied_latency = nanos(self.stats.latency);
        self.anchor_wall = later(now, self.stats.latency);
        self.anchor_clock = self.last_clock;
        self.window_start = now;
        self.window = None;
        self.streak = None;
        self.stats.reanchors += 1;
        self.stats.anchor = self.anchor_wall;
        if behind > self.config.behind_threshold {
            self.stats.behind += 1;
        } else {
            self.stats.paced += 1;
        }
        self.last_behind = Duration::ZERO;
        Release {
            at: Some(self.anchor_wall),
            event: Some(PacerEvent::Reanchored(cause)),
        }
    }

    fn renormalise(&mut self) -> bool {
        let (Some(anchor_clock), Some(last)) = (self.anchor_clock, self.last_clock) else {
            return false;
        };
        let Ok(elapsed) = u64::try_from(C::signed_distance(anchor_clock, last)) else {
            return false;
        };
        if elapsed < C::ticks_in(self.config.drift_rebase_interval) {
            return false;
        }
        let (unit_nanos, unit_ticks) = C::renormalise_unit();
        if unit_ticks == 0 || unit_nanos == 0 {
            return false;
        }
        let units = elapsed / unit_ticks;
        if units == 0 {
            return false;
        }
        let Some(wall_span) = units
            .checked_mul(u64::from(unit_nanos))
            .map(Duration::from_nanos)
        else {
            return false;
        };
        let Some(wall) = self.anchor_wall.checked_add(wall_span) else {
            return false;
        };
        let advance = units.saturating_mul(unit_ticks);
        self.anchor_wall = wall;
        self.anchor_clock = Some(C::from_ticks_wrapping(
            anchor_clock.ticks().wrapping_add(advance),
        ));
        true
    }

    fn anchor(&mut self, clock: C, now: Instant) {
        self.latency_slew = None;
        self.drift_slew = None;
        self.applied_latency = nanos(self.stats.latency);
        self.anchor_wall = later(now, self.stats.latency);
        self.anchor_clock = Some(clock);
        self.last_clock = Some(clock);
        self.window_start = now;
        self.window = None;
        self.streak = None;
        self.stats.anchor = self.anchor_wall;
    }
}

fn ticks_of(span: Duration, clock_rate: u32) -> u64 {
    let nanos = u128::from(u64::try_from(span.as_nanos()).unwrap_or(u64::MAX));
    u64::try_from(nanos * u128::from(clock_rate) / u128::from(NANOS_PER_SEC)).unwrap_or(u64::MAX)
}

fn elapsed_nanos<C: MediaClock>(from: C, to: C) -> i128 {
    (i128::from(C::signed_distance(from, to)) * i128::from(NANOS_PER_SEC))
        .div_euclid(i128::from(C::HZ))
}

fn nanos(span: Duration) -> u64 {
    u64::try_from(span.as_nanos()).unwrap_or(u64::MAX)
}

fn span(nanos: i128) -> Duration {
    Duration::from_nanos(u64::try_from(nanos.max(0)).unwrap_or(u64::MAX))
}

fn instant(nanos: i128) -> Instant {
    Instant::from_nanos(u64::try_from(nanos.max(0)).unwrap_or(u64::MAX))
}

fn later(base: Instant, span: Duration) -> Instant {
    base.checked_add(span)
        .unwrap_or(Instant::from_nanos(u64::MAX))
}
