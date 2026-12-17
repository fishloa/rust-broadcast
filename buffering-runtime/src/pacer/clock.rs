//! Shared media-clock pacing core: anchor, minimum-delay drift correction,
//! peak-referenced offset-settle re-anchor, exact renormalisation.
//!
//! A media clock is a wrapping counter at a fixed tick rate. [`MediaClock`]
//! describes one: its tick rate, its wrap modulus and the signed distance
//! between two readings ([`Pcr27`] is the 27 MHz PCR clock of
//! ISO/IEC 13818-1 §2.4.3.5 through [`broadcast_common::clock33`], [`Rtp`] is
//! a 32-bit RTP timestamp through [`broadcast_common::modular`], with the
//! stream's clock rate as a const generic parameter).
//!
//! The target of a clock reading is `anchor_wall + (last - anchor) / tick
//! rate`. The anchor is the wall instant of the first reading, of a flagged
//! discontinuity or of a re-anchor. Drift is corrected with a minimum-delay
//! estimate. Over each `drift_rebase_interval` the core records, on readings
//! only, the largest offset `target - now`, which belongs to the least-delayed
//! arrival. At the first reading after the interval, when the window held at
//! least two samples and that offset lies outside the `drift_rebase_tolerance`
//! deadband, the anchor moves by it (clamped at `Instant` zero), so the
//! least-delayed reading of the window would have been released at its
//! arrival. Late arrivals, such as a stall burst, never raise that offset; an
//! early outlier moves the anchor at most once and the next window moves it
//! back.
//!
//! A lag or lead past `behind_threshold` that every reading keeps for
//! `offset_settle` re-anchors, so an unflagged step below the step limit does
//! not persist. The streak restarts when the size of the offset falls more
//! than the deadband below its peak in the streak, so a lag that grows and
//! then drains does not re-anchor.
//!
//! On readings the anchor is advanced by whole microseconds of clock time,
//! keeping each target exact and the clock distance from the anchor far below
//! half the wrap. All numbers come from [`PacerConfig::for_profile`] and its
//! `with_*` setters; the caller owns the clock and never lets the core read
//! one.

use core::time::Duration;

use broadcast_common::clock33::{
    Clock27, PCR_EXT_MODULUS, PCR_HZ, WRAP_33BIT_HALF, pcr_signed_distance,
    pcr_ticks_from_duration,
};
use broadcast_common::modular::Modulus;
use broadcast_core::stage::Instant;
use broadcast_core::units::NANOS_PER_SEC;

use crate::error::{ConfigField, Error};

/// Hard cap on the offset of a target from the arrival clock (3 s).
pub const MAX_ANCHOR_OFFSET: Duration = Duration::from_secs(3);
/// Wall time over which the drift correction gathers offsets (60 s).
pub const DRIFT_REBASE_INTERVAL: Duration = Duration::from_secs(60);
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

/// Samples a drift window needs before it may move the anchor: one
/// sample cannot tell an outlier from the timeline.
const MIN_DRIFT_SAMPLES: u32 = 2;

/// The 32-bit RTP timestamp space (RFC 3550 §5.1).
const RTP_TIMESTAMP_SPACE: Modulus = Modulus::new::<32>();

/// The RTP clock rate of MPEG-2 TS over RTP (RFC 2250 §2): the default
/// `Rtp<HZ>` rate.
pub const RTP_DEFAULT_CLOCK_RATE: u32 = 90_000;

/// A media clock: a wrapping counter.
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
    Rtp(u32),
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

    /// A release decision carrying an RTP timestamp.
    #[must_use]
    pub const fn rtp(timestamp: u32, at: Instant) -> Self {
        Self {
            at,
            clock: Some(ReadingClock::Rtp(timestamp)),
        }
    }

    /// The PCR reading, if this decision carries one.
    #[must_use]
    pub const fn pcr_reading(self) -> Option<Clock27> {
        match self.clock {
            Some(ReadingClock::Pcr(pcr)) => Some(pcr),
            _ => None,
        }
    }

    /// The RTP reading, if this decision carries one.
    #[must_use]
    pub const fn rtp_reading(self) -> Option<u32> {
        match self.clock {
            Some(ReadingClock::Rtp(timestamp)) => Some(timestamp),
            _ => None,
        }
    }

    fn is_reading(self) -> bool {
        self.clock.is_some()
    }

    fn clock<C: MediaClock>(self) -> Option<C> {
        match self.clock {
            Some(ReadingClock::Pcr(pcr)) if C::HZ == Pcr27::HZ && C::WRAP == Pcr27::WRAP => {
                Some(C::from_ticks_wrapping(pcr.ticks()))
            }
            Some(ReadingClock::Rtp(timestamp)) if C::WRAP == Rtp::<90_000>::WRAP => {
                Some(C::from_ticks_wrapping(u64::from(timestamp)))
            }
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
    /// it and the clock step limit together reach half the clock wrap.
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
    /// and the drift-rebase interval together reach half the clock wrap.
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

    /// Check every field and the combinations that would make the policy
    /// contradict itself.
    ///
    /// # Errors
    /// [`Error::InvalidConfig`] naming the failing field.
    pub fn validate(&self) -> Result<(), Error> {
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
        if self.drift_rebase_tolerance >= self.drift_rebase_interval
            || self.drift_rebase_tolerance >= self.behind_threshold
            || pcr_ticks_from_duration(self.drift_rebase_interval)
                .saturating_add(pcr_ticks_from_duration(self.pcr_step_max))
                >= WRAP_33BIT_HALF * PCR_EXT_MODULUS
        {
            return invalid(ConfigField::PacerOrdering);
        }
        if self.pcr_step_max > self.max_anchor_offset {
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
    /// A clock step in either direction exceeded the configured limit.
    PcrStep {
        /// Last accepted clock value.
        from: Clock27,
        /// Clock value that triggered the re-anchor.
        to: Clock27,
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
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PacerCore<C: MediaClock> {
    config: PacerConfig,
    anchor_wall: Instant,
    anchor_clock: Option<C>,
    last_clock: Option<C>,
    window_start: Instant,
    window: Option<(i128, u32)>,
    streak: Option<Streak>,
    stats: PacerStats,
    last_behind: Duration,
}

impl<C: MediaClock> PacerCore<C> {
    /// Build a core, checking the caller's policy.
    ///
    /// # Errors
    /// [`Error::InvalidConfig`] when a field is zero or inconsistent, or the
    /// clock rate is outside what a tick rate can be.
    pub fn new(config: PacerConfig) -> Result<Self, Error> {
        config.validate()?;
        rtp_rate(u32::try_from(C::HZ).map_err(|_| Error::InvalidConfig(ConfigField::RtpClockRate))?)?;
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
            },
            last_behind: Duration::ZERO,
        })
    }

    /// Report a flagged discontinuity or a clock source change. The next
    /// reading anchors a fresh timeline at the caller's `now`.
    pub fn on_discontinuity(&mut self) {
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
    /// on time or ahead).
    #[must_use]
    pub fn last_behind(&self) -> Duration {
        self.last_behind
    }

    /// Decide when the packet carrying this clock reading (if any) must be
    /// released.
    pub fn observe(&mut self, reading: Reading) -> Release {
        let now = reading.at;
        let carried = reading.clock::<C>();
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
                    if i128::from(step).abs()
                        > i128::from(ticks_of::<C>(self.config.pcr_step_max))
                    {
                        event = Some(PacerEvent::Reanchored(ReanchorCause::PcrStep {
                            from: clock27_of(last),
                            to: clock27_of(next),
                        }));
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
            return Release { at: None, event };
        };
        let mut offset = i128::from(self.anchor_wall.as_nanos())
            + elapsed_nanos::<C>(anchor_clock, last)
            - i128::from(now.as_nanos());
        let ahead = span(offset);
        let behind = span(-offset);
        self.last_behind = behind;
        if ahead > self.config.max_anchor_offset || behind > self.config.max_anchor_offset {
            return self.reanchor(
                now,
                behind,
                ReanchorCause::OffsetBeyondCap { behind, ahead },
            );
        }

        let carries_reading = reading.is_reading() && !anchored;
        if carries_reading && let Some(cause) = self.track_offset(behind, ahead, now) {
            return self.reanchor(now, behind, cause);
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
                self.anchor_clock = self.last_clock;
                self.stats.anchor = self.anchor_wall;
                self.stats.drift_rebases += 1;
                event = Some(PacerEvent::DriftRebased);
            }
            self.track_window(offset);
        }
        if reading.is_reading() {
            self.renormalise();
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
        Release {
            at: Some(at),
            event,
        }
    }

    fn correct_drift(&mut self, now: Instant) -> Option<i128> {
        if now.saturating_duration_since(self.window_start) < self.config.drift_rebase_interval {
            return None;
        }
        self.window_start = now;
        let (hi, samples) = self.window.take()?;
        let deadband = i128::from(nanos(self.config.drift_rebase_tolerance));
        (samples >= MIN_DRIFT_SAMPLES && hi.abs() > deadband).then_some(hi)
    }

    fn track_window(&mut self, offset: i128) {
        self.window = Some(match self.window {
            Some((hi, samples)) => (hi.max(offset), samples.saturating_add(1)),
            None => (offset, 1),
        });
    }

    fn track_offset(
        &mut self,
        behind: Duration,
        ahead: Duration,
        now: Instant,
    ) -> Option<ReanchorCause> {
        let (side, magnitude) = if behind > self.config.behind_threshold {
            (Side::Behind, behind)
        } else if ahead > self.config.behind_threshold {
            (Side::Ahead, ahead)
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
        self.anchor_wall = now;
        self.anchor_clock = self.last_clock;
        self.window_start = now;
        self.window = None;
        self.streak = None;
        self.stats.reanchors += 1;
        self.stats.anchor = now;
        if behind > self.config.behind_threshold {
            self.stats.behind += 1;
        } else {
            self.stats.paced += 1;
        }
        Release {
            at: Some(now),
            event: Some(PacerEvent::Reanchored(cause)),
        }
    }

    fn renormalise(&mut self) {
        let (Some(anchor_clock), Some(last)) = (self.anchor_clock, self.last_clock) else {
            return;
        };
        let Ok(elapsed) = u64::try_from(C::signed_distance(anchor_clock, last)) else {
            return;
        };
        if elapsed < ticks_of::<C>(self.config.drift_rebase_interval) {
            return;
        }
        let hz = u64::try_from(C::HZ).unwrap_or(0);
        if hz == 0 {
            return;
        }
        let micros = u128::from(elapsed) * u128::from(broadcast_core::units::MICROS_PER_SEC)
            / u128::from(hz);
        let Ok(micros) = u64::try_from(micros) else {
            return;
        };
        let Some(wall) = self.anchor_wall.checked_add(Duration::from_micros(micros)) else {
            return;
        };
        let advance =
            (u128::from(micros) * u128::from(hz) / u128::from(broadcast_core::units::MICROS_PER_SEC))
                as u64;
        if advance == 0 {
            return;
        }
        self.anchor_wall = wall;
        self.anchor_clock = Some(C::from_ticks_wrapping(anchor_clock.ticks() + advance));
    }

    fn anchor(&mut self, clock: C, now: Instant) {
        self.anchor_wall = now;
        self.anchor_clock = Some(clock);
        self.last_clock = Some(clock);
        self.window_start = now;
        self.window = None;
        self.streak = None;
        self.stats.anchor = now;
    }
}

fn ticks_of<C: MediaClock>(span: Duration) -> u64 {
    let nanos = u128::from(u64::try_from(span.as_nanos()).unwrap_or(u64::MAX));
    let hz = u128::from(u64::try_from(C::HZ).unwrap_or(0));
    u64::try_from(nanos * hz / u128::from(NANOS_PER_SEC)).unwrap_or(u64::MAX)
}

fn clock27_of<C: MediaClock>(clock: C) -> Clock27 {
    Clock27::from_27mhz_wrapping(clock.ticks())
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
