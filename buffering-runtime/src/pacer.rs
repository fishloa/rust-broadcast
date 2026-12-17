//! Sans-IO PCR pacer: release live TS packets on the stream's own clock.
//!
//! The target of a packet is `anchor_wall + (last_pcr - anchor_pcr) / 27 MHz`,
//! with the 33-bit wrap taken by [`broadcast_common::clock33`]. The anchor is
//! the wall instant of the first PCR, of a flagged discontinuity, or of a
//! re-anchor; non-PCR packets take the newest PCR's target. All numbers come
//! from [`PacerConfig::for_profile`] and its `with_*` setters; the caller owns
//! the clock and never lets the pacer read one.

use core::time::Duration;

use broadcast_common::clock33::{Clock27, PCR_HZ, pcr_signed_distance, pcr_ticks_from_duration};
use broadcast_core::stage::Instant;
use broadcast_core::units::NANOS_PER_SEC;

use crate::error::{ConfigField, Error};

/// Hard cap on the offset of a target from the arrival clock (3 s).
pub const MAX_ANCHOR_OFFSET: Duration = Duration::from_secs(3);
/// How often an aligned anchor moves forward to the arrival clock (60 s).
pub const DRIFT_REBASE_INTERVAL: Duration = Duration::from_secs(60);
/// How close to the target a packet must be before a drift rebase (20 ms).
pub const DRIFT_REBASE_TOLERANCE: Duration = Duration::from_millis(20);
/// Largest accepted PCR-to-PCR step either way (1 s, ten times the 100 ms
/// maximum PCR repetition of ISO/IEC 13818-1 §2.7.2,
/// `private/specs-verified/mpeg/mpeg-ts/tables/h222_0/pcr.md`).
pub const PCR_STEP_MAX: Duration = Duration::from_secs(1);
/// Lag past the target before a packet is declared behind (200 ms).
pub const BEHIND_THRESHOLD: Duration = Duration::from_millis(200);

/// Caller-owned pacing policy. No `Default`: start from a profile preset.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[non_exhaustive]
pub struct PacerConfig {
    /// Maximum distance a target may sit from `now` before re-anchoring.
    pub max_anchor_offset: Duration,
    /// Minimum wall time between drift rebases.
    pub drift_rebase_interval: Duration,
    /// Maximum distance from the target at which a drift rebase may happen.
    pub drift_rebase_tolerance: Duration,
    /// Maximum signed PCR step accepted without re-anchoring.
    pub pcr_step_max: Duration,
    /// Lag past the target before a `Behind` event.
    pub behind_threshold: Duration,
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
    /// [`Error::InvalidConfig`] when zero or below the tolerance.
    pub fn with_drift_rebase_interval(mut self, value: Duration) -> Result<Self, Error> {
        self.drift_rebase_interval = value;
        self.validate()?;
        Ok(self)
    }

    /// Replace [`Self::drift_rebase_tolerance`] and re-validate.
    ///
    /// # Errors
    /// [`Error::InvalidConfig`] when zero, or not below the interval.
    pub fn with_drift_rebase_tolerance(mut self, value: Duration) -> Result<Self, Error> {
        self.drift_rebase_tolerance = value;
        self.validate()?;
        Ok(self)
    }

    /// Replace [`Self::pcr_step_max`] and re-validate.
    ///
    /// # Errors
    /// [`Error::InvalidConfig`] when zero or above the offset cap.
    pub fn with_pcr_step_max(mut self, value: Duration) -> Result<Self, Error> {
        self.pcr_step_max = value;
        self.validate()?;
        Ok(self)
    }

    /// Replace [`Self::behind_threshold`] and re-validate.
    ///
    /// # Errors
    /// [`Error::InvalidConfig`] when zero or above the offset cap.
    pub fn with_behind_threshold(mut self, value: Duration) -> Result<Self, Error> {
        self.behind_threshold = value;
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
        if self.drift_rebase_tolerance >= self.drift_rebase_interval {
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
}

impl ReanchorCause {
    /// Stable label of the cause.
    #[must_use]
    pub fn name(&self) -> &'static str {
        match self {
            Self::PcrStep { .. } => "pcr step",
            Self::OffsetBeyondCap { .. } => "offset beyond cap",
        }
    }
}
broadcast_core::impl_spec_display!(ReanchorCause);

/// A status event produced by [`PcrPacer::observe`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub enum PacerEvent {
    /// First PCR seen, or first after [`PcrPacer::on_discontinuity`].
    Anchored,
    /// The anchor moved because the PCR or the offset broke its limits.
    Reanchored(ReanchorCause),
    /// The anchor moved forward on an aligned packet, without a backlog.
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
    /// Current anchor wall instant.
    pub anchor: Instant,
    /// Packets released without a re-anchor or a behind report.
    pub paced: u64,
    /// Releases with a target ahead of `now`.
    pub ahead: u64,
    /// Packets arriving past the target.
    pub behind: u64,
    /// Anchors moved by a step or an offset cap.
    pub reanchors: u64,
    /// Anchors moved forward on an aligned packet.
    pub drift_rebases: u64,
}

/// Sans-IO sender pacer driven by one packet at a time.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PcrPacer {
    config: PacerConfig,
    anchor_wall: Instant,
    anchor_pcr: Option<Clock27>,
    last_pcr: Option<Clock27>,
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
        if let Some(next) = pcr {
            match self.last_pcr {
                None => {
                    self.anchor(next, now);
                    event = Some(PacerEvent::Anchored);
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
                    } else {
                        self.last_pcr = Some(next);
                    }
                }
            }
        }

        let target = match self.anchor_pcr {
            None => return Release { at: None, event },
            Some(anchor_pcr) => {
                let last = self.last_pcr.expect("an anchor has a last PCR");
                shift(self.anchor_wall, elapsed_nanos(anchor_pcr, last))
            }
        };

        let ahead = target.checked_duration_since(now).unwrap_or(Duration::ZERO);
        let behind = now.checked_duration_since(target).unwrap_or(Duration::ZERO);
        if ahead > self.config.max_anchor_offset || behind > self.config.max_anchor_offset {
            self.anchor_wall = now;
            self.anchor_pcr = self.last_pcr;
            self.stats.reanchors += 1;
            event = Some(PacerEvent::Reanchored(ReanchorCause::OffsetBeyondCap {
                behind,
                ahead,
            }));
            self.stats.anchor = now;
            self.stats.paced += 1;
            return Release {
                at: Some(now),
                event,
            };
        }

        let is_behind = behind > self.config.behind_threshold;
        if is_behind {
            event = Some(PacerEvent::Behind { lag: behind });
            self.stats.behind += 1;
        }

        let interval_elapsed = now
            .checked_duration_since(self.anchor_wall)
            .is_some_and(|span| span >= self.config.drift_rebase_interval);
        let near_target = ahead <= self.config.drift_rebase_tolerance
            && behind <= self.config.drift_rebase_tolerance;
        if interval_elapsed && near_target && !is_behind {
            self.anchor_wall = now;
            self.anchor_pcr = self.last_pcr;
            self.stats.drift_rebases += 1;
            self.stats.anchor = now;
            event = Some(PacerEvent::DriftRebased);
        }

        let at = if target > now { target } else { now };
        if !is_behind {
            self.stats.paced += 1;
            if target > now {
                self.stats.ahead += 1;
            }
        }
        Release {
            at: Some(at),
            event,
        }
    }

    fn anchor(&mut self, pcr: Clock27, now: Instant) {
        self.anchor_wall = now;
        self.anchor_pcr = Some(pcr);
        self.last_pcr = Some(pcr);
        self.stats.anchor = now;
    }
}

fn elapsed_nanos(from: Clock27, to: Clock27) -> i128 {
    i128::from(pcr_signed_distance(from.ticks(), to.ticks())) * i128::from(NANOS_PER_SEC)
        / i128::from(PCR_HZ)
}

fn shift(base: Instant, nanos: i128) -> Instant {
    if nanos >= 0 {
        let span = Duration::from_nanos(u64::try_from(nanos).unwrap_or(u64::MAX));
        base.checked_add(span)
            .unwrap_or(Instant::from_nanos(u64::MAX))
    } else {
        let span = Duration::from_nanos(u64::try_from(-nanos).unwrap_or(u64::MAX));
        base.checked_sub(span).unwrap_or(Instant::ZERO)
    }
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
