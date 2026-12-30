//! Shared media-clock pacing core: anchor, minimum-delay drift correction,
//! peak-referenced offset-settle re-anchor.
//!
//! A reading's counter wraps; the core unwraps it once, where it is read, onto
//! an unbounded line of ticks through [`broadcast_common::modular::Unwrapper`]
//! ([`PacerClock::PCR`] is the 27 MHz PCR clock of ISO/IEC 13818-1 §2.4.3.5:
//! the 33-bit base unwrapped and scaled to ticks, plus the extension;
//! [`PacerClock::rtp`] is a 32-bit RTP timestamp, RFC 3550 §5.1). Everything
//! after that is plain numbers: a distance is `last - anchor`.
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
//! All numbers come from [`PacerConfig::for_profile`] and its `with_*`
//! setters; the caller owns the clock and never lets the core read one.

use alloc::collections::VecDeque;
use core::time::Duration;

use broadcast_common::clock33::{Clock27, PCR_EXT_MODULUS, PCR_TIMESCALE, pcr_split};
use broadcast_common::modular::{Modulus, Unwrapper};
use broadcast_core::stage::Instant;
use broadcast_core::timescale::Timescale;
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

/// The RTP clock rate of MPEG-2 TS over RTP (RFC 2250 §2).
pub const RTP_DEFAULT_CLOCK_RATE: Timescale = broadcast_core::timescale!(90_000);

/// What the core rejected or could not do.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub enum ClockError {
    /// A reading was built for a clock other than the one the core paces.
    #[error("the reading's clock does not match the pacer's clock")]
    ClockMismatch,
}

/// The counter a core paces: its tick rate and how its raw value wraps. A
/// raw reading is `count * ticks_per_count + fine`, with `count` wrapping in
/// `counter`; the core unwraps `count` once and keeps ticks.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PacerClock {
    rate: Timescale,
    counter: Modulus,
    ticks_per_count: u64,
}

impl PacerClock {
    /// The 27 MHz PCR clock (ISO/IEC 13818-1 §2.4.3.5): the 33-bit base
    /// counts, the 9-bit extension is the fine part.
    pub const PCR: Self = Self {
        rate: PCR_TIMESCALE,
        counter: Modulus::new::<33>(),
        ticks_per_count: PCR_EXT_MODULUS,
    };

    /// A 32-bit RTP timestamp (RFC 3550 §5.1) at `rate` ticks per second:
    /// 90 000 for MPEG-2 TS over RTP (RFC 2250 §2), 48 000 for Opus, and so on.
    #[must_use]
    pub const fn rtp(rate: Timescale) -> Self {
        Self {
            rate,
            counter: Modulus::new::<32>(),
            ticks_per_count: 1,
        }
    }

    /// Ticks per second.
    #[must_use]
    pub const fn rate(self) -> Timescale {
        self.rate
    }

    /// One wrap of the raw value, in ticks.
    #[must_use]
    pub const fn wrap(self) -> u64 {
        self.counter.modulus() * self.ticks_per_count
    }

    fn position(self, unwrapper: &mut Unwrapper, count: u64, fine: u64) -> i128 {
        unwrapper.unwrap(count) * i128::from(self.ticks_per_count) + i128::from(fine)
    }

    fn raw(self, position: i128) -> u64 {
        u64::try_from(position.rem_euclid(i128::from(self.wrap()))).unwrap_or_default()
    }

    fn nanos(self, ticks: i128) -> i128 {
        (ticks * i128::from(NANOS_PER_SEC)).div_euclid(i128::from(self.rate.get()))
    }
}

/// A clock reading at a wall instant: the pacing core's one input. A frame's
/// packets without a reading of their own share the newest reading; that is
/// how a multi-packet frame is paced.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Reading {
    at: Instant,
    stamp: Option<Stamp>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Stamp {
    Pcr(Clock27),
    Rtp { timestamp: u32, rate: Timescale },
}

impl Stamp {
    fn clock(self) -> PacerClock {
        match self {
            Self::Pcr(_) => PacerClock::PCR,
            Self::Rtp { rate, .. } => PacerClock::rtp(rate),
        }
    }

    fn parts(self) -> (u64, u64) {
        match self {
            Self::Pcr(pcr) => {
                let (base, ext) = pcr_split(pcr.ticks());
                (base, u64::from(ext))
            }
            Self::Rtp { timestamp, .. } => (u64::from(timestamp), 0),
        }
    }

    fn step_cause(self, from: i128, to: i128) -> ReanchorCause {
        let clock = self.clock();
        let (from, to) = (clock.raw(from), clock.raw(to));
        match self {
            Self::Pcr(_) => ReanchorCause::PcrStep {
                from: Clock27::from_27mhz_wrapping(from),
                to: Clock27::from_27mhz_wrapping(to),
            },
            Self::Rtp { rate, .. } => ReanchorCause::RtpStep {
                from: u32::try_from(from).unwrap_or_default(),
                to: u32::try_from(to).unwrap_or_default(),
                clock_rate: rate.get(),
            },
        }
    }
}

impl Reading {
    /// A release decision with no clock reading: it takes the newest reading's
    /// target and changes nothing else.
    #[must_use]
    pub const fn at(at: Instant) -> Self {
        Self { at, stamp: None }
    }

    /// A release decision carrying a PCR reading.
    #[must_use]
    pub const fn pcr(pcr: Clock27, at: Instant) -> Self {
        Self {
            at,
            stamp: Some(Stamp::Pcr(pcr)),
        }
    }

    /// A release decision carrying an RTP timestamp on a clock of `rate` Hz.
    #[must_use]
    pub const fn rtp(timestamp: u32, rate: Timescale, at: Instant) -> Self {
        Self {
            at,
            stamp: Some(Stamp::Rtp { timestamp, rate }),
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
        match self.stamp {
            Some(Stamp::Pcr(pcr)) => Some(pcr),
            _ => None,
        }
    }

    /// The RTP reading and its clock rate, if this decision carries one.
    #[must_use]
    pub const fn rtp_reading(self) -> Option<(u32, Timescale)> {
        match self.stamp {
            Some(Stamp::Rtp { timestamp, rate }) => Some((timestamp, rate)),
            _ => None,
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
        self.validate_for_clock(PacerClock::PCR)
    }

    /// Check every field and the combinations that would make the policy
    /// contradict itself, against the wrap of the clock that will pace with
    /// it (`clock_rate` ticks per second, `wrap` ticks per turn): the
    /// drift-rebase interval plus the step limit must stay below half the
    /// wrap. [`PacerCore::new`] runs this against its own clock.
    ///
    /// # Errors
    /// [`Error::InvalidConfig`] naming the failing field.
    pub fn validate_for_clock(&self, clock: PacerClock) -> Result<(), Error> {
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
            || ticks_of(self.drift_rebase_interval, clock.rate)
                .saturating_add(ticks_of(self.pcr_step_max, clock.rate))
                >= clock.wrap() >> 1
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
pub struct PacerCore {
    config: PacerConfig,
    clock: PacerClock,
    unwrapper: Unwrapper,
    step_limit: u64,
    anchor_wall: i128,
    line: Option<Line>,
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

/// The anchor and the newest reading on the unbounded line, in ticks.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Line {
    anchor: i128,
    last: i128,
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

impl PacerCore {
    /// Build a core, checking the caller's policy against the clock's wrap:
    /// the drift-rebase interval plus the step limit must stay below half the
    /// wrap of the clock actually in use.
    ///
    /// # Errors
    /// [`Error::InvalidConfig`] when a field is zero or inconsistent for
    /// this clock.
    pub fn new(config: PacerConfig, clock: PacerClock) -> Result<Self, Error> {
        config.validate_for_clock(clock)?;
        Ok(Self {
            config,
            clock,
            unwrapper: Unwrapper::new(clock.counter),
            step_limit: ticks_of(config.pcr_step_max, clock.rate),
            anchor_wall: 0,
            line: None,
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
        self.line = None;
        self.unwrapper = Unwrapper::new(self.clock.counter);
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
        let located = self.locate(reading)?;
        let mut event = None;
        let mut anchored = false;
        if let Some((stamp, next, unwrapper)) = located {
            self.unwrapper = unwrapper;
            match self.line {
                None => {
                    self.anchor(next, now);
                    event = Some(PacerEvent::Anchored);
                    anchored = true;
                }
                Some(line) => {
                    if (next - line.last).unsigned_abs() > u128::from(self.step_limit) {
                        event = Some(PacerEvent::Reanchored(stamp.step_cause(line.last, next)));
                        self.stats.reanchors += 1;
                        self.anchor(next, now);
                        anchored = true;
                    } else {
                        self.line = Some(Line { last: next, ..line });
                    }
                }
            }
        }

        let Some(line) = self.line else {
            self.last_behind = Duration::ZERO;
            return Ok(Release { at: None, event });
        };
        self.advance_slew(now);
        let mut offset = self.offset(line, now);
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

        let carries_reading = reading.stamp.is_some() && !anchored;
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
                self.anchor_wall =
                    i128::from(instant(i128::from(now.as_nanos()) + offset - shift).as_nanos());
                offset = self.anchor_wall - i128::from(now.as_nanos());
                self.last_behind = span(-offset);
                self.line = Some(Line {
                    anchor: line.last,
                    ..line
                });
                self.stats.anchor = instant(self.anchor_wall);
                self.stats.drift_rebases += 1;
                event = Some(PacerEvent::DriftRebased);
            }
            self.track_window(
                offset
                    - i128::from(self.applied_latency)
                    - i128::from(self.drift_slew.map_or(0, Slew::remaining)),
            );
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

    fn locate(&self, reading: Reading) -> Result<Option<(Stamp, i128, Unwrapper)>, ClockError> {
        let Some(stamp) = reading.stamp else {
            return Ok(None);
        };
        if stamp.clock() != self.clock {
            return Err(ClockError::ClockMismatch);
        }
        let (count, fine) = stamp.parts();
        let mut unwrapper = self.unwrapper;
        let position = self.clock.position(&mut unwrapper, count, fine);
        Ok(Some((stamp, position, unwrapper)))
    }

    /// The signed distance in ticks from the newest reading to this one, or
    /// `None` when the core has no reading yet or this carries none. The
    /// core is unchanged.
    ///
    /// # Errors
    /// [`ClockError::ClockMismatch`] when the reading's clock is not this
    /// core's clock.
    pub fn step(&self, reading: Reading) -> Result<Option<i128>, ClockError> {
        Ok(self
            .locate(reading)?
            .zip(self.line)
            .map(|((_, position, _), line)| position - line.last))
    }

    /// The step limit of [`PacerConfig::pcr_step_max`], in ticks of this
    /// core's clock.
    #[must_use]
    pub fn step_limit(&self) -> u64 {
        self.step_limit
    }

    fn offset(&self, line: Line, now: Instant) -> i128 {
        self.anchor_wall + self.clock.nanos(line.last - line.anchor) - i128::from(now.as_nanos())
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
        self.anchor_wall -= i128::from(latency) + i128::from(drift);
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
        self.anchor_wall = i128::from(now.as_nanos()) + i128::from(nanos(self.stats.latency));
        self.line = self.line.map(|line| Line {
            anchor: line.last,
            ..line
        });
        self.window_start = now;
        self.window = None;
        self.streak = None;
        self.stats.reanchors += 1;
        self.stats.anchor = instant(self.anchor_wall);
        if behind > self.config.behind_threshold {
            self.stats.behind += 1;
        } else {
            self.stats.paced += 1;
        }
        self.last_behind = Duration::ZERO;
        Release {
            at: Some(instant(self.anchor_wall)),
            event: Some(PacerEvent::Reanchored(cause)),
        }
    }

    fn anchor(&mut self, position: i128, now: Instant) {
        self.latency_slew = None;
        self.drift_slew = None;
        self.applied_latency = nanos(self.stats.latency);
        self.anchor_wall = i128::from(now.as_nanos()) + i128::from(nanos(self.stats.latency));
        self.line = Some(Line {
            anchor: position,
            last: position,
        });
        self.window_start = now;
        self.window = None;
        self.streak = None;
        self.stats.anchor = instant(self.anchor_wall);
    }
}

fn ticks_of(span: Duration, rate: Timescale) -> u64 {
    let nanos = u128::from(nanos(span));
    u64::try_from(nanos * u128::from(rate.get()) / u128::from(NANOS_PER_SEC)).unwrap_or(u64::MAX)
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
