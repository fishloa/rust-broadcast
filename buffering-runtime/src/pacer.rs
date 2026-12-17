//! Sans-IO PCR pacer: release live TS packets on the stream's own clock.
//!
//! The target of a packet is `anchor_wall + (last_pcr - anchor_pcr) / 27 MHz`,
//! with the 33-bit wrap taken by [`broadcast_common::clock33`]. The anchor is
//! the wall instant of the first PCR, of a flagged discontinuity or of a
//! re-anchor; non-PCR packets take the newest PCR's target.
//!
//! Drift is corrected with a minimum-delay estimate. Over each
//! `drift_rebase_interval` the pacer records, on PCR packets only, the largest
//! offset `target - now`, which belongs to the least-delayed arrival. At the
//! first PCR packet after the interval, when the window held at least two PCR
//! samples and that offset lies outside the `drift_rebase_tolerance`
//! deadband, the anchor moves by it (clamped at `Instant` zero), so the
//! least-delayed PCR of the window would have been released at its arrival.
//! Late arrivals, such as a stall burst, never raise that offset; an early
//! outlier moves the anchor at most once and the next window moves it back.
//!
//! A lag or lead past `behind_threshold` that every PCR packet keeps for
//! `offset_settle` re-anchors, so an unflagged PCR step below `pcr_step_max`
//! does not persist. The streak restarts when the size of the offset falls
//! more than the deadband below its peak in the streak, so a lag that grows
//! and then drains does not re-anchor.
//!
//! On PCR packets the anchor is advanced by whole microseconds of PCR time,
//! keeping each target exact and the PCR distance from the anchor far below
//! half the wrap. All numbers come
//! from [`PacerConfig::for_profile`] and its `with_*` setters; the caller owns
//! the clock and never lets the pacer read one.

use core::time::Duration;

use broadcast_common::clock33::{
    Clock27, PCR_EXT_MODULUS, PCR_HZ, PCR_TICKS_PER_MICRO, WRAP_33BIT_HALF, pcr_signed_distance,
    pcr_ticks_from_duration,
};
use broadcast_core::stage::Instant;
use broadcast_core::units::NANOS_PER_SEC;

use crate::error::{ConfigField, Error};

/// Hard cap on the offset of a target from the arrival clock (3 s).
pub const MAX_ANCHOR_OFFSET: Duration = Duration::from_secs(3);
/// Wall time over which the drift correction gathers PCR offsets (60 s).
pub const DRIFT_REBASE_INTERVAL: Duration = Duration::from_secs(60);
/// Deadband of the drift correction and of the offset-settle progress
/// check (20 ms).
pub const DRIFT_REBASE_TOLERANCE: Duration = Duration::from_millis(20);
/// Largest accepted PCR-to-PCR step either way (1 s, ten times the 100 ms
/// maximum PCR repetition of ISO/IEC 13818-1 §2.7.2,
/// `private/specs-verified/mpeg/mpeg-ts/tables/h222_0/pcr.md`).
pub const PCR_STEP_MAX: Duration = Duration::from_secs(1);
/// Lag past the target before a packet is declared behind (200 ms).
pub const BEHIND_THRESHOLD: Duration = Duration::from_millis(200);
/// How long every PCR packet must sit past `behind_threshold` on the same
/// side of its target before the pacer re-anchors (2 s).
pub const OFFSET_SETTLE: Duration = Duration::from_secs(2);

/// PCR samples a drift window needs before it may move the anchor: one
/// sample cannot tell an outlier from the timeline.
const MIN_DRIFT_SAMPLES: u32 = 2;

/// Caller-owned pacing policy. No `Default`: start from a profile preset.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[non_exhaustive]
pub struct PacerConfig {
    /// Maximum distance a target may sit from `now` before re-anchoring. A
    /// source that delivers more than this span of PCR time at once (a whole
    /// file read without pacing its arrival, say) re-anchors.
    pub max_anchor_offset: Duration,
    /// Wall time over which PCR offsets are gathered before a drift
    /// correction, and the PCR span after which the anchor is advanced
    /// without moving any target.
    pub drift_rebase_interval: Duration,
    /// Deadband: a drift correction happens only when the largest PCR
    /// offset of a window lies further than this from zero; an offset-settle
    /// streak restarts when the offset falls more than this below its peak.
    pub drift_rebase_tolerance: Duration,
    /// Maximum signed PCR step accepted without re-anchoring.
    pub pcr_step_max: Duration,
    /// Lag past the target before a `Behind` event.
    pub behind_threshold: Duration,
    /// Wall time every PCR packet must stay more than `behind_threshold`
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
    /// [`Error::InvalidConfig`] when zero or below the PCR step limit.
    pub fn with_max_anchor_offset(mut self, value: Duration) -> Result<Self, Error> {
        self.max_anchor_offset = value;
        self.validate()?;
        Ok(self)
    }

    /// Replace [`Self::drift_rebase_interval`] and re-validate.
    ///
    /// # Errors
    /// [`Error::InvalidConfig`] when zero, not above the tolerance, or when
    /// it and the PCR step limit together reach half the PCR wrap.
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
        if self.pcr_step_max > self.max_anchor_offset
            || self.behind_threshold >= self.max_anchor_offset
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
    /// A PCR step in either direction exceeded the configured limit.
    PcrStep {
        /// Last accepted PCR.
        from: Clock27,
        /// PCR that triggered the re-anchor.
        to: Clock27,
    },
    /// The target sat too far from `now` in either direction.
    OffsetBeyondCap {
        /// How far behind `now` the target was.
        behind: Duration,
        /// How far ahead of `now` the target was.
        ahead: Duration,
    },
    /// Every PCR packet stayed past the behind threshold on one side of its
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

/// A status event produced by [`PcrPacer::observe`]. A packet carries at most
/// one; when several apply the order is `Reanchored`, `DriftRebased`,
/// `Behind`, `Anchored`. The counters in [`PacerStats`] still record every
/// one that applied.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub enum PacerEvent {
    /// First PCR seen, or first after [`PcrPacer::on_discontinuity`].
    Anchored,
    /// The anchor moved because the PCR or the offset broke its limits.
    Reanchored(ReanchorCause),
    /// The largest PCR offset of the last interval lay outside the deadband,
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
    /// Wall instant to release at, or `None` before the first PCR.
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
    /// whole-microsecond advance that keeps the PCR distance short does not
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

/// Sans-IO sender pacer driven by one packet at a time.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PcrPacer {
    config: PacerConfig,
    anchor_wall: Instant,
    anchor_pcr: Option<Clock27>,
    last_pcr: Option<Clock27>,
    window_start: Instant,
    window: Option<(i128, u32)>,
    streak: Option<Streak>,
    stats: PacerStats,
}

impl PcrPacer {
    /// Build a pacer, checking the caller's policy.
    ///
    /// # Errors
    /// [`Error::InvalidConfig`] when a field is zero or inconsistent.
    pub fn new(config: PacerConfig) -> Result<Self, Error> {
        config.validate()?;
        Ok(Self {
            config,
            anchor_wall: Instant::ZERO,
            anchor_pcr: None,
            last_pcr: None,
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
        })
    }

    /// Report a flagged discontinuity or a PCR PID change. The next PCR
    /// anchors a fresh timeline at the caller's `now`.
    pub fn on_discontinuity(&mut self) {
        self.anchor_pcr = None;
        self.last_pcr = None;
        self.window = None;
        self.streak = None;
    }

    /// Current counters and anchor.
    #[must_use]
    pub fn stats(&self) -> PacerStats {
        self.stats
    }

    /// Decide when the packet carrying `pcr` (if any) must be released.
    #[must_use]
    pub fn observe(&mut self, pcr: Option<Clock27>, now: Instant) -> Release {
        let mut event = None;
        let mut anchored = false;
        if let Some(next) = pcr {
            match self.last_pcr {
                None => {
                    self.anchor(next, now);
                    event = Some(PacerEvent::Anchored);
                    anchored = true;
                }
                Some(last) => {
                    let step = pcr_signed_distance(last.ticks(), next.ticks());
                    if i128::from(step).abs()
                        > i128::from(pcr_ticks_from_duration(self.config.pcr_step_max))
                    {
                        event = Some(PacerEvent::Reanchored(ReanchorCause::PcrStep {
                            from: last,
                            to: next,
                        }));
                        self.stats.reanchors += 1;
                        self.anchor(next, now);
                        anchored = true;
                    } else {
                        self.last_pcr = Some(next);
                    }
                }
            }
        }

        let (Some(anchor_pcr), Some(last)) = (self.anchor_pcr, self.last_pcr) else {
            return Release { at: None, event };
        };
        let mut offset = i128::from(self.anchor_wall.as_nanos()) + elapsed_nanos(anchor_pcr, last)
            - i128::from(now.as_nanos());
        let ahead = span(offset);
        let behind = span(-offset);
        if ahead > self.config.max_anchor_offset || behind > self.config.max_anchor_offset {
            return self.reanchor(
                now,
                behind,
                ReanchorCause::OffsetBeyondCap { behind, ahead },
            );
        }

        let carries_pcr = pcr.is_some() && !anchored;
        if carries_pcr && let Some(cause) = self.track_offset(behind, ahead, now) {
            return self.reanchor(now, behind, cause);
        }

        let is_behind = behind > self.config.behind_threshold;
        if is_behind {
            event = Some(PacerEvent::Behind { lag: behind });
            self.stats.behind += 1;
        }

        if carries_pcr {
            if let Some(shift) = self.correct_drift(now) {
                self.anchor_wall = instant(i128::from(now.as_nanos()) + offset - shift);
                offset = i128::from(self.anchor_wall.as_nanos()) - i128::from(now.as_nanos());
                self.anchor_pcr = self.last_pcr;
                self.stats.anchor = self.anchor_wall;
                self.stats.drift_rebases += 1;
                event = Some(PacerEvent::DriftRebased);
            }
            self.track_window(offset);
        }
        if pcr.is_some() {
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
        self.anchor_pcr = self.last_pcr;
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
        let (Some(anchor_pcr), Some(last)) = (self.anchor_pcr, self.last_pcr) else {
            return;
        };
        let Ok(elapsed) = u64::try_from(pcr_signed_distance(anchor_pcr.ticks(), last.ticks()))
        else {
            return;
        };
        if elapsed < pcr_ticks_from_duration(self.config.drift_rebase_interval) {
            return;
        }
        let micros = elapsed / PCR_TICKS_PER_MICRO;
        let Some(wall) = self.anchor_wall.checked_add(Duration::from_micros(micros)) else {
            return;
        };
        self.anchor_wall = wall;
        self.anchor_pcr = Some(Clock27::from_27mhz_wrapping(
            anchor_pcr.ticks() + micros * PCR_TICKS_PER_MICRO,
        ));
    }

    fn anchor(&mut self, pcr: Clock27, now: Instant) {
        self.anchor_wall = now;
        self.anchor_pcr = Some(pcr);
        self.last_pcr = Some(pcr);
        self.window_start = now;
        self.window = None;
        self.streak = None;
        self.stats.anchor = now;
    }
}

fn elapsed_nanos(from: Clock27, to: Clock27) -> i128 {
    (i128::from(pcr_signed_distance(from.ticks(), to.ticks())) * i128::from(NANOS_PER_SEC))
        .div_euclid(i128::from(PCR_HZ))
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

#[cfg(test)]
mod tests {
    use super::{PacerConfig, PcrPacer};
    use broadcast_core::stage::Instant;

    #[test]
    fn every_profile_has_the_same_preset() {
        for profile in broadcast_core::Profile::ALL {
            let config = PacerConfig::for_profile(profile);
            config.validate().unwrap();
            assert_eq!(
                config,
                PacerConfig::for_profile(broadcast_core::Profile::Server)
            );
        }
    }

    #[test]
    fn construction_rejects_a_bad_config() {
        assert!(
            PacerConfig::for_profile(broadcast_core::Profile::Server)
                .with_behind_threshold(core::time::Duration::ZERO)
                .is_err()
        );
    }

    #[test]
    fn no_pcr_never_produces_a_target() {
        let mut pacer =
            PcrPacer::new(PacerConfig::for_profile(broadcast_core::Profile::Server)).unwrap();
        assert_eq!(pacer.observe(None, Instant::from_millis(10)).at(), None);
    }
}
