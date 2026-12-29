//! Sans-IO sender pacers on one shared media-clock core.
//!
//! [`clock`] holds the core: anchor, minimum-delay drift correction, a
//! peak-referenced offset-settle re-anchor, exact renormalisation and the
//! policy validation, generic over a [`clock::MediaClock`] description of the
//! counter ([`clock::Pcr27`], [`clock::Rtp`]).
//!
//! [`PcrPacer`] is the core driven one TS packet at a time on the PCR clock
//! (ISO/IEC 13818-1 §2.7.2). [`RtpSendPacer`] is the core plus per-frame
//! spreading on an RTP clock (RFC 3550 §5.1). Both take the caller's monotonic
//! clock: they never read one and choose no number.
//!
//! Every policy value comes from [`PacerConfig::for_profile`] (for the RTP
//! pacer [`PacerConfig::for_rtp_profile`] and [`RtpSpreadConfig::for_profile`])
//! and their `with_*` setters.

use broadcast_common::clock33::Clock27;
use broadcast_core::stage::Instant;

pub mod clock;
mod rtp;
#[cfg(feature = "std")]
pub mod ts_rtp;

pub use clock::{
    BEHIND_THRESHOLD, ClockError, DRIFT_REBASE_INTERVAL, DRIFT_REBASE_TOLERANCE,
    LATENCY_DECAY_WINDOWS, MAX_ANCHOR_OFFSET, MAX_SLEW_RATE, OFFSET_SETTLE, PCR_LATENCY_BUDGET,
    PCR_STEP_MAX, PacerConfig, PacerCore, PacerEvent, PacerStats, Pcr27, RTP_DEFAULT_CLOCK_RATE,
    RTP_DRIFT_REBASE_INTERVAL, RTP_LATENCY_BUDGET, Reading, ReanchorCause, Release, Rtp,
};
pub use rtp::{
    INITIAL_INTERVAL, LATE_THRESHOLD, MAX_BURST_PACKETS, MAX_HOLD, RtpPacingEvent, RtpSendError,
    RtpSendPacer, RtpSpreadConfig, SPREAD_FRACTION,
};
#[cfg(feature = "std")]
pub use ts_rtp::{NotTsAligned, TsRtpPacket, TsRtpSender, TsRtpSenderConfig};

/// Sans-IO sender pacer driven by one TS packet at a time on the PCR clock.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PcrPacer {
    core: PacerCore<Pcr27>,
}

impl PcrPacer {
    /// Build a pacer, checking the caller's policy.
    ///
    /// # Errors
    /// [`crate::Error::InvalidConfig`] when a field is zero or inconsistent.
    pub fn new(config: PacerConfig) -> Result<Self, crate::Error> {
        Ok(Self {
            core: PacerCore::new(config)?,
        })
    }

    /// Report a flagged discontinuity or a PCR PID change. The next PCR
    /// anchors a fresh timeline at the caller's `now`.
    pub fn on_discontinuity(&mut self) {
        self.core.on_discontinuity();
    }

    /// Current counters and anchor.
    #[must_use]
    pub fn stats(&self) -> PacerStats {
        self.core.stats()
    }

    /// Decide when the packet carrying `pcr` (if any) must be released.
    #[must_use]
    pub fn observe(&mut self, pcr: Option<Clock27>, now: Instant) -> Release {
        let reading = match pcr {
            Some(pcr) => Reading::pcr(pcr, now),
            None => Reading::at(now),
        };
        self.core
            .observe_pcr(reading)
            .unwrap_or_else(|_| Release::none())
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
