//! The `broadcast_core::Profile` presets of this crate's retry and timeout
//! values. Every number is a documented constant used only by a `for_profile`
//! body; the caller replaces any field through its typed `with_*` setter.

use core::time::Duration;

use crate::backoff::{ReconnectPolicy, RetryLimit, RetrySchedule};
use crate::timeouts::Timeouts;
use broadcast_core::Profile;

/// Embedded: a 500 ms first retry spares a small device's radio and CPU. Measured over the Embedded paths against the 256 MiB budget (#4834).
const RETRY_MIN_EMBEDDED: Duration = Duration::from_millis(500);
/// Device: a 250 ms first retry recovers a player quickly from a dropped request.
const RETRY_MIN_DEVICE: Duration = Duration::from_millis(250);
/// Server: a 100 ms first retry keeps a live origin's gap shorter than one frame burst.
const RETRY_MIN_SERVER: Duration = Duration::from_millis(100);
/// Headend: a 100 ms first retry keeps a multiplex's gap shorter than one frame burst.
const RETRY_MIN_HEADEND: Duration = Duration::from_millis(100);
/// Embedded: a 10 s cap bounds the wait before a small device tries again. Measured over the Embedded paths against the 256 MiB budget (#4834).
const RETRY_MAX_EMBEDDED: Duration = Duration::from_secs(10);
/// Device: a 20 s cap keeps a player retrying while a viewer still waits.
const RETRY_MAX_DEVICE: Duration = Duration::from_secs(20);
/// Server: a 30 s cap stops a fleet of origins hammering a failed upstream.
const RETRY_MAX_SERVER: Duration = Duration::from_secs(30);
/// Headend: a 30 s cap stops a headend hammering a failed contribution feed.
const RETRY_MAX_HEADEND: Duration = Duration::from_secs(30);
/// Every profile doubles the delay per attempt, the usual exponential backoff.
const RETRY_FACTOR: f64 = 2.0;
/// Every profile seeds the jitter with zero; [`RetrySchedule::with_seed`] sets the host's entropy.
const RETRY_SEED: u64 = 0;
/// Every profile reconnects for as long as the source runs; [`ReconnectPolicy::with_limit`] bounds it.
const RECONNECT_LIMIT: RetryLimit = RetryLimit::Forever;

/// Embedded: 5 s to connect, a LAN or nearby CDN answering a small device. Measured over the Embedded paths against the 256 MiB budget (#4834).
const CONNECT_EMBEDDED: Duration = Duration::from_secs(5);
/// Device: 10 s to connect, enough for a mobile network's slow first hop.
const CONNECT_DEVICE: Duration = Duration::from_secs(10);
/// Server: 10 s to connect to a contribution or origin upstream.
const CONNECT_SERVER: Duration = Duration::from_secs(10);
/// Headend: 10 s to connect to a contribution upstream.
const CONNECT_HEADEND: Duration = Duration::from_secs(10);
/// Embedded: 2 s for a handshake on a nearby peer. Measured over the Embedded paths against the 256 MiB budget (#4834).
const HANDSHAKE_EMBEDDED: Duration = Duration::from_secs(2);
/// Device: 3 s for a handshake, libsrt's connect timeout.
const HANDSHAKE_DEVICE: Duration = Duration::from_secs(3);
/// Server: 5 s for a handshake across a long-haul contribution link.
const HANDSHAKE_SERVER: Duration = Duration::from_secs(5);
/// Headend: 5 s for a handshake across a long-haul contribution link.
const HANDSHAKE_HEADEND: Duration = Duration::from_secs(5);
/// Embedded: 5 s without a frame ends a dead connection on a small device. Measured over the Embedded paths against the 256 MiB budget (#4834).
const READ_IDLE_EMBEDDED: Duration = Duration::from_secs(5);
/// Device: 5 s without a frame, libsrt's peer idle timeout.
const READ_IDLE_DEVICE: Duration = Duration::from_secs(5);
/// Server: 10 s without a frame tolerates a sparse data or SI-only feed.
const READ_IDLE_SERVER: Duration = Duration::from_secs(10);
/// Headend: 10 s without a frame tolerates a sparse data or SI-only feed.
const READ_IDLE_HEADEND: Duration = Duration::from_secs(10);
/// Embedded: 5 s for the transport to accept a write. Measured over the Embedded paths against the 256 MiB budget (#4834).
const WRITE_EMBEDDED: Duration = Duration::from_secs(5);
/// Device: 5 s for the transport to accept a write.
const WRITE_DEVICE: Duration = Duration::from_secs(5);
/// Server: 10 s for a congested egress to accept a write.
const WRITE_SERVER: Duration = Duration::from_secs(10);
/// Headend: 10 s for a congested egress to accept a write.
const WRITE_HEADEND: Duration = Duration::from_secs(10);

impl RetrySchedule {
    /// The [`Profile`] preset: a deterministic doubling schedule.
    /// [`Self::with_seed`] gives it the host's entropy and [`Self::with_max`]
    /// another cap.
    #[must_use]
    pub fn for_profile(profile: Profile) -> Self {
        Self::exponential_valid(
            profile.select(
                RETRY_MIN_EMBEDDED,
                RETRY_MIN_DEVICE,
                RETRY_MIN_SERVER,
                RETRY_MIN_HEADEND,
            ),
            profile.select(
                RETRY_MAX_EMBEDDED,
                RETRY_MAX_DEVICE,
                RETRY_MAX_SERVER,
                RETRY_MAX_HEADEND,
            ),
            RETRY_FACTOR,
            RETRY_SEED,
        )
    }
}

impl Timeouts {
    /// The [`Profile`] preset, replaceable through its `with_*` setters.
    #[must_use]
    pub fn for_profile(profile: Profile) -> Self {
        Self::new(
            profile.select(
                CONNECT_EMBEDDED,
                CONNECT_DEVICE,
                CONNECT_SERVER,
                CONNECT_HEADEND,
            ),
            profile.select(
                HANDSHAKE_EMBEDDED,
                HANDSHAKE_DEVICE,
                HANDSHAKE_SERVER,
                HANDSHAKE_HEADEND,
            ),
            profile.select(
                READ_IDLE_EMBEDDED,
                READ_IDLE_DEVICE,
                READ_IDLE_SERVER,
                READ_IDLE_HEADEND,
            ),
            profile.select(WRITE_EMBEDDED, WRITE_DEVICE, WRITE_SERVER, WRITE_HEADEND),
        )
    }
}

impl ReconnectPolicy {
    /// The [`Profile`] preset: a doubling schedule from the profile's first
    /// delay to its cap, retried without end. [`Self::with_backoff`] and
    /// [`Self::with_limit`] replace either half.
    #[must_use]
    pub fn for_profile(profile: Profile) -> Self {
        Self::doubling(
            profile.select(
                RETRY_MIN_EMBEDDED,
                RETRY_MIN_DEVICE,
                RETRY_MIN_SERVER,
                RETRY_MIN_HEADEND,
            ),
            profile.select(
                RETRY_MAX_EMBEDDED,
                RETRY_MAX_DEVICE,
                RETRY_MAX_SERVER,
                RETRY_MAX_HEADEND,
            ),
            RECONNECT_LIMIT,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn server_and_headend_literals_are_pinned() {
        let timeouts = Timeouts::for_profile(Profile::Server);
        assert_eq!(timeouts.connect, Duration::from_secs(10));
        assert_eq!(timeouts.handshake, Duration::from_secs(5));
        assert_eq!(timeouts.read_idle, Duration::from_secs(10));
        assert_eq!(timeouts.write, Duration::from_secs(10));
        assert_eq!(Timeouts::for_profile(Profile::Headend), timeouts);
        let policy = ReconnectPolicy::for_profile(Profile::Server);
        assert_eq!(policy.backoff.cap, Duration::from_secs(30));
        assert_eq!(
            policy.backoff.steps.first(),
            Some(&Duration::from_millis(100))
        );
        assert_eq!(
            policy.backoff.steps.last(),
            Some(&Duration::from_millis(25_600))
        );
        assert_eq!(policy.limit, RetryLimit::Forever);
        assert_eq!(ReconnectPolicy::for_profile(Profile::Headend), policy);
        let schedule = RetrySchedule::for_profile(Profile::Server);
        assert_eq!(schedule.min(), Duration::from_millis(100));
        assert_eq!(schedule.max(), Duration::from_secs(30));
        assert_eq!(
            schedule.raw_delay_for_attempt(1),
            Duration::from_millis(200)
        );
    }

    #[test]
    fn every_schedule_preset_is_what_the_checked_constructor_builds() {
        for profile in Profile::ALL {
            let preset = RetrySchedule::for_profile(profile);
            let checked =
                RetrySchedule::new(preset.min(), preset.max(), RETRY_FACTOR, RETRY_SEED).unwrap();
            for attempt in 0..8 {
                assert_eq!(
                    preset.raw_delay_for_attempt(attempt),
                    checked.raw_delay_for_attempt(attempt)
                );
            }
        }
    }

    #[test]
    fn schedule_setters_validate() {
        let schedule = RetrySchedule::for_profile(Profile::Device).with_seed(7);
        assert_eq!(schedule.min(), Duration::from_millis(250));
        assert!(schedule.clone().with_max(Duration::from_millis(1)).is_err());
        let raised = schedule.with_max(Duration::from_secs(40)).unwrap();
        assert_eq!(raised.max(), Duration::from_secs(40));
    }

    #[test]
    fn waits_grow_with_the_profile() {
        let connects = Profile::ALL.map(|p| Timeouts::for_profile(p).connect);
        assert!(connects.windows(2).all(|w| w[0] <= w[1]));
        let caps = Profile::ALL.map(|p| ReconnectPolicy::for_profile(p).backoff.cap);
        assert!(caps.windows(2).all(|w| w[0] <= w[1]));
    }
}
