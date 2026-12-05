//! The `broadcast_core::Profile` presets of this crate's controller values.
//! Every number is a documented constant used only by a `for_profile` body;
//! the caller replaces any field through its typed `with_*` setter. The
//! reasons cite `docs/buffering-runtime/DESIGN.md` section 4, where each value
//! carries its evidence tag.

use core::time::Duration;

use crate::config::{ControllerConfig, JitterConfig, PolicyConfig};
use broadcast_core::Profile;

/// Every profile: a 2 s sliding-minimum window, tuned on the delivery traces (DESIGN section 4).
const JITTER_MIN_WINDOW: Duration = Duration::from_secs(2);
/// Every profile: a 500 ms per-interval maximum period, tuned on the delivery traces (DESIGN section 4).
const JITTER_INTERVAL: Duration = Duration::from_millis(500);
/// Every profile: interval maxima above 500 ms feed only the stall memory (DESIGN section 4).
const JITTER_OUTLIER: Duration = Duration::from_millis(500);
/// Every profile: 10 ms histogram buckets resolve the measured PDV quantiles (DESIGN section 4).
const JITTER_BUCKET: Duration = Duration::from_millis(10);
/// Every profile: 400 buckets cover 0 to 4 s, above the 3 s target ceiling (DESIGN section 4).
const JITTER_BUCKETS: u16 = 400;
/// Every profile: a 0.98 per-interval forgetting factor in Q15 (DESIGN section 4).
const JITTER_FORGET_Q15: u16 = 32113;
/// Every profile: the 99th-percentile baseline quantile in permille (DESIGN section 4).
const JITTER_QUANTILE_PERMILLE: u16 = 990;
/// Every profile: a 60 s stall-memory hold before decay (DESIGN section 4).
const JITTER_HOLD: Duration = Duration::from_secs(60);
/// Every profile: a 60 s linear stall-memory decay after the hold (DESIGN section 4).
const JITTER_DECAY: Duration = Duration::from_secs(60);
/// Every profile: a PCR jump over 1 s is a discontinuity, not jitter (DESIGN section 4).
const JITTER_DISCONTINUITY: Duration = Duration::from_secs(1);
/// Embedded: 1024 minimum-window samples hold 2 s of a low-rate PCR stream. Provisional until measured (#4834): a buffering playout session would exercise it.
const JITTER_MAX_SAMPLES_EMBEDDED: u16 = 1024;
/// Device: 2048 minimum-window samples hold 2 s of one service's PCR chunks.
const JITTER_MAX_SAMPLES_DEVICE: u16 = 2048;
/// Server: 4096 minimum-window samples, the cap the controller always used.
const JITTER_MAX_SAMPLES_SERVER: u16 = 4096;
/// Headend: 8192 minimum-window samples hold 2 s of a dense multiplex's chunks.
const JITTER_MAX_SAMPLES_HEADEND: u16 = 8192;

/// Every profile: a 300 ms target floor (DESIGN section 4).
const POLICY_MIN: Duration = Duration::from_millis(300);
/// Every profile: a 1.8 s cold-start target, owner-approved 2026-10-17 (DESIGN section 4).
const POLICY_INITIAL: Duration = Duration::from_millis(1_800);
/// Every profile: a 3 s hard ceiling on every target and threshold (DESIGN section 4).
const POLICY_MAX: Duration = Duration::from_secs(3);
/// Every profile: a baseline multiplier of 2.0 in Q8 (DESIGN section 4).
const POLICY_K1_Q8: u16 = 512;
/// Every profile: a 100 ms additive margin (DESIGN section 4).
const POLICY_MARGIN: Duration = Duration::from_millis(100);
/// Every profile: a stall-peak multiplier of 1.2 in Q8 (DESIGN section 4).
const POLICY_K2_Q8: u16 = 307;
/// Every profile: a resume target of 1.25 times the stall peak in Q8 (DESIGN section 4).
const POLICY_AFTER_REBUFFER_Q8: u16 = 320;
/// Every profile: the target falls by at most 100 ms per second of clock (DESIGN section 4).
const POLICY_MAX_STEP_DOWN: Duration = Duration::from_millis(100);
/// Every profile: voluntary re-priming is off; a player opts in with its own floor.
const POLICY_REPRIME_FLOOR: Duration = Duration::ZERO;
/// Every profile: 2 s below the re-prime floor before re-priming (DESIGN section 4).
const POLICY_REPRIME_HOLD: Duration = Duration::from_secs(2);

/// Every profile: a lead at or below 20 ms while the clock runs is starvation (DESIGN section 4).
const CONTROLLER_STARVE: Duration = Duration::from_millis(20);
/// Every profile: 200 ms without a chunk pauses for `NoData` (DESIGN section 4).
const CONTROLLER_NODATA: Duration = Duration::from_millis(200);
/// Every profile: a track silent for 3 s leaves the effective media end (DESIGN section 0).
const CONTROLLER_TRACK_SILENCE: Duration = Duration::from_secs(3);
/// Every profile: the per-track delivery-granularity floor is on (DESIGN section 0.7).
const CONTROLLER_TRACK_GRANULARITY: bool = true;
/// Every profile: a track's largest delivery step is held for 30 s (DESIGN section 0.7).
const CONTROLLER_GRANULARITY_HOLD: Duration = Duration::from_secs(30);
/// Every profile: a held delivery step decays to zero over 30 s (DESIGN section 0.7).
const CONTROLLER_GRANULARITY_DECAY: Duration = Duration::from_secs(30);
/// Embedded: 16 undrained events, a host that drains every tick. No run-time cost: a timing or retry count.
const CONTROLLER_EVENT_QUEUE_EMBEDDED: usize = 16;
/// Device: 16 undrained events, a player that drains every tick.
const CONTROLLER_EVENT_QUEUE_DEVICE: usize = 16;
/// Server: 16 undrained events, the cap multimux's sessions always ran with.
const CONTROLLER_EVENT_QUEUE_SERVER: usize = 16;
/// Headend: 64 undrained events across a multiplex's many tracks.
const CONTROLLER_EVENT_QUEUE_HEADEND: usize = 64;
/// Embedded: 4 tracks, video plus a few audio and subtitle tracks. Provisional until measured (#4834): a buffering playout session would exercise it.
const CONTROLLER_MAX_TRACKS_EMBEDDED: usize = 4;
/// Device: 8 tracks, one service's video, audio languages and subtitles.
const CONTROLLER_MAX_TRACKS_DEVICE: usize = 8;
/// Server: 16 tracks, the cap multimux's sessions always ran with.
const CONTROLLER_MAX_TRACKS_SERVER: usize = 16;
/// Headend: 64 tracks across a whole multiplex.
const CONTROLLER_MAX_TRACKS_HEADEND: usize = 64;

impl JitterConfig {
    /// The [`Profile`] preset, replaceable through its `with_*` setters.
    #[must_use]
    pub fn for_profile(profile: Profile) -> Self {
        Self {
            min_window: JITTER_MIN_WINDOW,
            interval: JITTER_INTERVAL,
            outlier: JITTER_OUTLIER,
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

    /// Replace [`Self::min_window`].
    #[must_use]
    pub fn with_min_window(mut self, min_window: Duration) -> Self {
        self.min_window = min_window;
        self
    }

    /// Replace [`Self::interval`].
    #[must_use]
    pub fn with_interval(mut self, interval: Duration) -> Self {
        self.interval = interval;
        self
    }

    /// Replace [`Self::outlier`].
    #[must_use]
    pub fn with_outlier(mut self, outlier: Duration) -> Self {
        self.outlier = outlier;
        self
    }

    /// Replace [`Self::bucket`].
    #[must_use]
    pub fn with_bucket(mut self, bucket: Duration) -> Self {
        self.bucket = bucket;
        self
    }

    /// Replace [`Self::buckets`].
    #[must_use]
    pub fn with_buckets(mut self, buckets: u16) -> Self {
        self.buckets = buckets;
        self
    }

    /// Replace [`Self::forget_q15`].
    #[must_use]
    pub fn with_forget_q15(mut self, forget_q15: u16) -> Self {
        self.forget_q15 = forget_q15;
        self
    }

    /// Replace [`Self::quantile_permille`].
    #[must_use]
    pub fn with_quantile_permille(mut self, quantile_permille: u16) -> Self {
        self.quantile_permille = quantile_permille;
        self
    }

    /// Replace [`Self::hold`].
    #[must_use]
    pub fn with_hold(mut self, hold: Duration) -> Self {
        self.hold = hold;
        self
    }

    /// Replace [`Self::decay`].
    #[must_use]
    pub fn with_decay(mut self, decay: Duration) -> Self {
        self.decay = decay;
        self
    }

    /// Replace [`Self::max_samples`].
    #[must_use]
    pub fn with_max_samples(mut self, max_samples: u16) -> Self {
        self.max_samples = max_samples;
        self
    }

    /// Replace [`Self::discontinuity`].
    #[must_use]
    pub fn with_discontinuity(mut self, discontinuity: Duration) -> Self {
        self.discontinuity = discontinuity;
        self
    }
}

impl PolicyConfig {
    /// The [`Profile`] preset, replaceable through its `with_*` setters. The
    /// policy is the same on every profile: it sizes playout lead, not memory.
    #[must_use]
    pub fn for_profile(_profile: Profile) -> Self {
        Self {
            min: POLICY_MIN,
            initial: POLICY_INITIAL,
            max: POLICY_MAX,
            k1_q8: POLICY_K1_Q8,
            margin: POLICY_MARGIN,
            k2_q8: POLICY_K2_Q8,
            after_rebuffer_q8: POLICY_AFTER_REBUFFER_Q8,
            max_step_down_per_s: POLICY_MAX_STEP_DOWN,
            reprime_floor: POLICY_REPRIME_FLOOR,
            reprime_hold: POLICY_REPRIME_HOLD,
        }
    }

    /// Replace [`Self::min`].
    #[must_use]
    pub fn with_min(mut self, min: Duration) -> Self {
        self.min = min;
        self
    }

    /// Replace [`Self::initial`].
    #[must_use]
    pub fn with_initial(mut self, initial: Duration) -> Self {
        self.initial = initial;
        self
    }

    /// Replace [`Self::max`].
    #[must_use]
    pub fn with_max(mut self, max: Duration) -> Self {
        self.max = max;
        self
    }

    /// Replace [`Self::k1_q8`].
    #[must_use]
    pub fn with_k1_q8(mut self, k1_q8: u16) -> Self {
        self.k1_q8 = k1_q8;
        self
    }

    /// Replace [`Self::margin`].
    #[must_use]
    pub fn with_margin(mut self, margin: Duration) -> Self {
        self.margin = margin;
        self
    }

    /// Replace [`Self::k2_q8`].
    #[must_use]
    pub fn with_k2_q8(mut self, k2_q8: u16) -> Self {
        self.k2_q8 = k2_q8;
        self
    }

    /// Replace [`Self::after_rebuffer_q8`].
    #[must_use]
    pub fn with_after_rebuffer_q8(mut self, after_rebuffer_q8: u16) -> Self {
        self.after_rebuffer_q8 = after_rebuffer_q8;
        self
    }

    /// Replace [`Self::max_step_down_per_s`].
    #[must_use]
    pub fn with_max_step_down_per_s(mut self, max_step_down_per_s: Duration) -> Self {
        self.max_step_down_per_s = max_step_down_per_s;
        self
    }

    /// Replace [`Self::reprime_floor`].
    #[must_use]
    pub fn with_reprime_floor(mut self, reprime_floor: Duration) -> Self {
        self.reprime_floor = reprime_floor;
        self
    }

    /// Replace [`Self::reprime_hold`].
    #[must_use]
    pub fn with_reprime_hold(mut self, reprime_hold: Duration) -> Self {
        self.reprime_hold = reprime_hold;
        self
    }
}

impl ControllerConfig {
    /// The [`Profile`] preset with every field stated. Every preset passes
    /// [`Self::validate`] (pinned by a test); a caller that replaces a field
    /// through a plain setter validates again.
    #[must_use]
    pub fn for_profile(profile: Profile) -> Self {
        Self {
            jitter: JitterConfig::for_profile(profile),
            policy: PolicyConfig::for_profile(profile),
            starve_threshold: CONTROLLER_STARVE,
            nodata_after: CONTROLLER_NODATA,
            track_silence_timeout: CONTROLLER_TRACK_SILENCE,
            track_granularity: CONTROLLER_TRACK_GRANULARITY,
            granularity_hold: CONTROLLER_GRANULARITY_HOLD,
            granularity_decay: CONTROLLER_GRANULARITY_DECAY,
            event_queue_cap: profile.select(
                CONTROLLER_EVENT_QUEUE_EMBEDDED,
                CONTROLLER_EVENT_QUEUE_DEVICE,
                CONTROLLER_EVENT_QUEUE_SERVER,
                CONTROLLER_EVENT_QUEUE_HEADEND,
            ),
            max_tracks: profile.select(
                CONTROLLER_MAX_TRACKS_EMBEDDED,
                CONTROLLER_MAX_TRACKS_DEVICE,
                CONTROLLER_MAX_TRACKS_SERVER,
                CONTROLLER_MAX_TRACKS_HEADEND,
            ),
        }
    }

    /// Replace [`Self::jitter`]; call [`Self::validate`] after the last change.
    #[must_use]
    pub fn with_jitter(mut self, jitter: JitterConfig) -> Self {
        self.jitter = jitter;
        self
    }

    /// Replace [`Self::policy`]; call [`Self::validate`] after the last change.
    #[must_use]
    pub fn with_policy(mut self, policy: PolicyConfig) -> Self {
        self.policy = policy;
        self
    }

    /// Replace [`Self::starve_threshold`]; call [`Self::validate`] after the last change.
    #[must_use]
    pub fn with_starve_threshold(mut self, starve_threshold: Duration) -> Self {
        self.starve_threshold = starve_threshold;
        self
    }

    /// Replace [`Self::nodata_after`]; call [`Self::validate`] after the last change.
    #[must_use]
    pub fn with_nodata_after(mut self, nodata_after: Duration) -> Self {
        self.nodata_after = nodata_after;
        self
    }

    /// Replace [`Self::event_queue_cap`]; call [`Self::validate`] after the last change.
    #[must_use]
    pub fn with_event_queue_cap(mut self, event_queue_cap: usize) -> Self {
        self.event_queue_cap = event_queue_cap;
        self
    }

    /// Replace [`Self::max_tracks`]; call [`Self::validate`] after the last change.
    #[must_use]
    pub fn with_max_tracks(mut self, max_tracks: usize) -> Self {
        self.max_tracks = max_tracks;
        self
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
        let controller = ControllerConfig::for_profile(Profile::Server);
        assert_eq!(controller.starve_threshold, Duration::from_millis(20));
        assert_eq!(controller.nodata_after, Duration::from_millis(200));
        assert_eq!(controller.track_silence_timeout, Duration::from_secs(3));
        assert_eq!(controller.event_queue_cap, 16);
        assert_eq!(controller.max_tracks, 16);
        let headend = ControllerConfig::for_profile(Profile::Headend);
        assert_eq!(headend.event_queue_cap, 64);
        assert_eq!(headend.max_tracks, 64);
        assert_eq!(headend.jitter.max_samples, 8192);
    }

    #[test]
    fn every_preset_validates() {
        for profile in Profile::ALL {
            ControllerConfig::for_profile(profile)
                .validate()
                .unwrap_or_else(|e| panic!("{profile:?}: {e}"));
        }
    }

    #[test]
    fn capacities_grow_with_the_profile() {
        let queues = Profile::ALL.map(|p| ControllerConfig::for_profile(p).event_queue_cap);
        assert!(queues.windows(2).all(|w| w[0] <= w[1]));
        let tracks = Profile::ALL.map(|p| ControllerConfig::for_profile(p).max_tracks);
        assert!(tracks.windows(2).all(|w| w[0] <= w[1]));
        let samples = Profile::ALL.map(|p| JitterConfig::for_profile(p).max_samples);
        assert!(samples.windows(2).all(|w| w[0] <= w[1]));
    }
}
