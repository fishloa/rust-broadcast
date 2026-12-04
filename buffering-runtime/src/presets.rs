//! The `broadcast_core::Profile` presets of this crate's controller values.
//! Every number is a documented constant used only by a `for_profile` body;
//! the caller replaces any field through its typed `with_*` setter. Embedded
//! values are provisional until measured on armv7/wasm32 (#4766).

use core::time::Duration;

use crate::config::{ControllerConfig, JitterConfig, PolicyConfig};
use broadcast_core::Profile;

const JITTER_BUCKET: Duration = Duration::from_millis(10);
const JITTER_BUCKETS: u16 = 400;
const JITTER_FORGET_Q15: u16 = 32113;
const JITTER_QUANTILE_PERMILLE: u16 = 990;
const JITTER_HOLD: Duration = Duration::from_secs(60);
const JITTER_DECAY: Duration = Duration::from_secs(60);
const JITTER_DISCONTINUITY: Duration = Duration::from_secs(1);
const POLICY_K1_Q8: u16 = 512;
const POLICY_MARGIN: Duration = Duration::from_millis(100);
const POLICY_K2_Q8: u16 = 307;
const POLICY_AFTER_REBUFFER_Q8: u16 = 320;
const POLICY_MAX_STEP_DOWN: Duration = Duration::from_millis(100);
const POLICY_REPRIME_HOLD: Duration = Duration::from_secs(2);
const JITTER_MIN_WINDOW_EMBEDDED: Duration = Duration::from_secs(2);
const JITTER_MIN_WINDOW_DEVICE: Duration = Duration::from_secs(2);
const JITTER_MIN_WINDOW_SERVER: Duration = Duration::from_secs(2);
const JITTER_MIN_WINDOW_HEADEND: Duration = Duration::from_secs(2);

const JITTER_INTERVAL_EMBEDDED: Duration = Duration::from_millis(500);
const JITTER_INTERVAL_DEVICE: Duration = Duration::from_millis(500);
const JITTER_INTERVAL_SERVER: Duration = Duration::from_millis(500);
const JITTER_INTERVAL_HEADEND: Duration = Duration::from_millis(500);

const JITTER_MAX_SAMPLES_EMBEDDED: u16 = 1024;
const JITTER_MAX_SAMPLES_DEVICE: u16 = 2048;
const JITTER_MAX_SAMPLES_SERVER: u16 = 4096;
const JITTER_MAX_SAMPLES_HEADEND: u16 = 8192;

const POLICY_MIN_EMBEDDED: Duration = Duration::from_millis(300);
const POLICY_MIN_DEVICE: Duration = Duration::from_millis(300);
const POLICY_MIN_SERVER: Duration = Duration::from_millis(300);
const POLICY_MIN_HEADEND: Duration = Duration::from_millis(300);

const POLICY_INITIAL_EMBEDDED: Duration = Duration::from_millis(1_800);
const POLICY_INITIAL_DEVICE: Duration = Duration::from_millis(1_800);
const POLICY_INITIAL_SERVER: Duration = Duration::from_millis(1_800);
const POLICY_INITIAL_HEADEND: Duration = Duration::from_millis(1_800);

const POLICY_MAX_EMBEDDED: Duration = Duration::from_secs(3);
const POLICY_MAX_DEVICE: Duration = Duration::from_secs(3);
const POLICY_MAX_SERVER: Duration = Duration::from_secs(3);
const POLICY_MAX_HEADEND: Duration = Duration::from_secs(3);

const CONTROLLER_STARVE_EMBEDDED: Duration = Duration::from_millis(20);
const CONTROLLER_STARVE_DEVICE: Duration = Duration::from_millis(20);
const CONTROLLER_STARVE_SERVER: Duration = Duration::from_millis(20);
const CONTROLLER_STARVE_HEADEND: Duration = Duration::from_millis(20);

const CONTROLLER_NODATA_EMBEDDED: Duration = Duration::from_millis(200);
const CONTROLLER_NODATA_DEVICE: Duration = Duration::from_millis(200);
const CONTROLLER_NODATA_SERVER: Duration = Duration::from_millis(200);
const CONTROLLER_NODATA_HEADEND: Duration = Duration::from_millis(200);

const CONTROLLER_EVENT_QUEUE_EMBEDDED: usize = 16;
const CONTROLLER_EVENT_QUEUE_DEVICE: usize = 64;
const CONTROLLER_EVENT_QUEUE_SERVER: usize = 256;
const CONTROLLER_EVENT_QUEUE_HEADEND: usize = 1024;

const CONTROLLER_MAX_TRACKS_EMBEDDED: usize = 4;
const CONTROLLER_MAX_TRACKS_DEVICE: usize = 8;
const CONTROLLER_MAX_TRACKS_SERVER: usize = 16;
const CONTROLLER_MAX_TRACKS_HEADEND: usize = 64;

impl JitterConfig {
    /// The [`Profile`] preset; `with_*` setters live on the struct.
    #[must_use]
    pub fn for_profile(profile: Profile) -> Self {
        Self {
            min_window: profile.select(
                JITTER_MIN_WINDOW_EMBEDDED,
                JITTER_MIN_WINDOW_DEVICE,
                JITTER_MIN_WINDOW_SERVER,
                JITTER_MIN_WINDOW_HEADEND,
            ),
            interval: profile.select(
                JITTER_INTERVAL_EMBEDDED,
                JITTER_INTERVAL_DEVICE,
                JITTER_INTERVAL_SERVER,
                JITTER_INTERVAL_HEADEND,
            ),
            outlier: profile.select(
                JITTER_INTERVAL_EMBEDDED,
                JITTER_INTERVAL_DEVICE,
                JITTER_INTERVAL_SERVER,
                JITTER_INTERVAL_HEADEND,
            ),
            bucket: JITTER_BUCKET,
            buckets: JITTER_BUCKETS,
            forget_q15: JITTER_FORGET_Q15,
            quantile_permille: JITTER_QUANTILE_PERMILLE,
            hold: JITTER_HOLD,
            decay: JITTER_DECAY,
            max_samples: profile.select(
                JITTER_MAX_SAMPLES_EMBEDDED,
                JITTER_MAX_SAMPLES_DEVICE,
                JITTER_MAX_SAMPLES_SERVER,
                JITTER_MAX_SAMPLES_HEADEND,
            ),
            discontinuity: JITTER_DISCONTINUITY,
        }
    }
}

impl PolicyConfig {
    /// The [`Profile`] preset; `with_*` setters live on the struct.
    #[must_use]
    pub fn for_profile(profile: Profile) -> Self {
        Self {
            min: profile.select(
                POLICY_MIN_EMBEDDED,
                POLICY_MIN_DEVICE,
                POLICY_MIN_SERVER,
                POLICY_MIN_HEADEND,
            ),
            initial: profile.select(
                POLICY_INITIAL_EMBEDDED,
                POLICY_INITIAL_DEVICE,
                POLICY_INITIAL_SERVER,
                POLICY_INITIAL_HEADEND,
            ),
            max: profile.select(
                POLICY_MAX_EMBEDDED,
                POLICY_MAX_DEVICE,
                POLICY_MAX_SERVER,
                POLICY_MAX_HEADEND,
            ),
            k1_q8: POLICY_K1_Q8,
            margin: POLICY_MARGIN,
            k2_q8: POLICY_K2_Q8,
            after_rebuffer_q8: POLICY_AFTER_REBUFFER_Q8,
            max_step_down_per_s: POLICY_MAX_STEP_DOWN,
            reprime_floor: Duration::ZERO,
            reprime_hold: POLICY_REPRIME_HOLD,
        }
    }
}

impl ControllerConfig {
    /// The [`Profile`] preset, built and validated with every field stated.
    ///
    /// # Panics
    ///
    /// None: every preset is a valid controller configuration.
    #[must_use]
    pub fn for_profile(profile: Profile) -> Self {
        Self::new(
            JitterConfig::for_profile(profile),
            PolicyConfig::for_profile(profile),
            profile.select(
                CONTROLLER_STARVE_EMBEDDED,
                CONTROLLER_STARVE_DEVICE,
                CONTROLLER_STARVE_SERVER,
                CONTROLLER_STARVE_HEADEND,
            ),
            profile.select(
                CONTROLLER_NODATA_EMBEDDED,
                CONTROLLER_NODATA_DEVICE,
                CONTROLLER_NODATA_SERVER,
                CONTROLLER_NODATA_HEADEND,
            ),
            profile.select(
                CONTROLLER_EVENT_QUEUE_EMBEDDED,
                CONTROLLER_EVENT_QUEUE_DEVICE,
                CONTROLLER_EVENT_QUEUE_SERVER,
                CONTROLLER_EVENT_QUEUE_HEADEND,
            ),
            profile.select(
                CONTROLLER_MAX_TRACKS_EMBEDDED,
                CONTROLLER_MAX_TRACKS_DEVICE,
                CONTROLLER_MAX_TRACKS_SERVER,
                CONTROLLER_MAX_TRACKS_HEADEND,
            ),
        )
        .expect("the Profile preset is a valid controller configuration")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn server_and_headend_literals_are_pinned() {
        let jitter = JitterConfig::for_profile(Profile::Server);
        assert_eq!(jitter.min_window, Duration::from_secs(2));
        assert_eq!(jitter.max_samples, 4096);
        assert_eq!(jitter.buckets, 400);
        let policy = PolicyConfig::for_profile(Profile::Server);
        assert_eq!(policy.min, Duration::from_millis(300));
        assert_eq!(policy.initial, Duration::from_millis(1800));
        assert_eq!(policy.max, Duration::from_secs(3));
        let controller = crate::config::ControllerConfig::for_profile(Profile::Server);
        assert_eq!(controller.starve_threshold, Duration::from_millis(20));
        assert_eq!(controller.nodata_after, Duration::from_millis(200));
        assert_eq!(controller.event_queue_cap, 256);
        assert_eq!(controller.max_tracks, 16);
        assert_eq!(
            crate::config::ControllerConfig::for_profile(Profile::Headend).max_tracks,
            64
        );
    }

    #[test]
    fn capacities_grow_with_the_profile() {
        let queues =
            Profile::ALL.map(|p| crate::config::ControllerConfig::for_profile(p).event_queue_cap);
        assert!(queues.windows(2).all(|w| w[0] <= w[1]));
        let tracks =
            Profile::ALL.map(|p| crate::config::ControllerConfig::for_profile(p).max_tracks);
        assert!(tracks.windows(2).all(|w| w[0] <= w[1]));
    }
}
