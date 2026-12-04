//! The `broadcast_core::Profile` presets of this crate's retry and timeout
//! values. Every number is a documented constant used only by a `for_profile`
//! body; the caller replaces any field through its typed `with_*` setter.
//! Embedded values are provisional until measured on armv7/wasm32 (#4766).

use core::time::Duration;

use crate::backoff::{ReconnectPolicy, RetrySchedule};
use crate::timeouts::Timeouts;
use broadcast_core::Profile;

impl RetrySchedule {
    /// The [`Profile`] preset: a deterministic doubling schedule. Call
    /// [`Self::seeded`] with the host's entropy when jitter must differ.
    #[must_use]
    pub fn for_profile(profile: Profile) -> Self {
        const MIN_EMBEDDED: Duration = Duration::from_millis(500);
        const MIN_DEVICE: Duration = Duration::from_millis(250);
        const MIN_SERVER: Duration = Duration::from_millis(100);
        const MIN_HEADEND: Duration = Duration::from_millis(100);
        const MAX_EMBEDDED: Duration = Duration::from_secs(10);
        const MAX_DEVICE: Duration = Duration::from_secs(20);
        const MAX_SERVER: Duration = Duration::from_secs(30);
        const MAX_HEADEND: Duration = Duration::from_secs(30);
        Self::new(
            profile.select(MIN_EMBEDDED, MIN_DEVICE, MIN_SERVER, MIN_HEADEND),
            profile.select(MAX_EMBEDDED, MAX_DEVICE, MAX_SERVER, MAX_HEADEND),
            DOUBLING_FACTOR,
            0,
        )
        .expect("the Profile preset bounds are a valid retry schedule")
    }
}

impl Timeouts {
    /// The [`Profile`] preset, replaceable through its `with_*` setters.
    #[must_use]
    pub fn for_profile(profile: Profile) -> Self {
        const CONNECT_EMBEDDED: Duration = Duration::from_secs(5);
        const CONNECT_DEVICE: Duration = Duration::from_secs(10);
        const CONNECT_SERVER: Duration = Duration::from_secs(10);
        const CONNECT_HEADEND: Duration = Duration::from_secs(10);
        const HANDSHAKE_EMBEDDED: Duration = Duration::from_secs(2);
        const HANDSHAKE_DEVICE: Duration = Duration::from_secs(3);
        const HANDSHAKE_SERVER: Duration = Duration::from_secs(5);
        const HANDSHAKE_HEADEND: Duration = Duration::from_secs(5);
        const READ_IDLE_EMBEDDED: Duration = Duration::from_secs(5);
        const READ_IDLE_DEVICE: Duration = Duration::from_secs(5);
        const READ_IDLE_SERVER: Duration = Duration::from_secs(10);
        const READ_IDLE_HEADEND: Duration = Duration::from_secs(10);
        const WRITE_EMBEDDED: Duration = Duration::from_secs(5);
        const WRITE_DEVICE: Duration = Duration::from_secs(5);
        const WRITE_SERVER: Duration = Duration::from_secs(10);
        const WRITE_HEADEND: Duration = Duration::from_secs(10);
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
    /// The [`Profile`] preset: a doubling schedule with an explicit unlimited
    /// retry choice; [`Self::with_limit`] sets a finite attempt count.
    #[must_use]
    pub fn for_profile(profile: Profile) -> Self {
        const MIN_EMBEDDED: Duration = Duration::from_millis(500);
        const MIN_DEVICE: Duration = Duration::from_millis(250);
        const MIN_SERVER: Duration = Duration::from_millis(100);
        const MIN_HEADEND: Duration = Duration::from_millis(100);
        const MAX_EMBEDDED: Duration = Duration::from_secs(10);
        const MAX_DEVICE: Duration = Duration::from_secs(20);
        const MAX_SERVER: Duration = Duration::from_secs(30);
        const MAX_HEADEND: Duration = Duration::from_secs(30);
        Self::new(
            crate::backoff::BackoffSteps {
                steps: alloc::vec![profile.select(
                    MIN_EMBEDDED,
                    MIN_DEVICE,
                    MIN_SERVER,
                    MIN_HEADEND
                )],
                cap: profile.select(MAX_EMBEDDED, MAX_DEVICE, MAX_SERVER, MAX_HEADEND),
            },
            crate::backoff::RetryLimit::Forever,
        )
    }
}

/// The growth factor of a preset's exponential schedule: each step is twice
/// the last, capped by the profile's maximum.
const DOUBLING_FACTOR: f64 = 2.0;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn server_and_headend_literals_are_pinned() {
        let timeouts = crate::timeouts::Timeouts::for_profile(Profile::Server);
        assert_eq!(timeouts.connect, Duration::from_secs(10));
        assert_eq!(timeouts.handshake, Duration::from_secs(5));
        assert_eq!(timeouts.read_idle, Duration::from_secs(10));
        assert_eq!(timeouts.write, Duration::from_secs(10));
        assert_eq!(
            crate::timeouts::Timeouts::for_profile(Profile::Headend),
            timeouts
        );
        let policy = crate::backoff::ReconnectPolicy::for_profile(Profile::Server);
        assert_eq!(policy.backoff.cap, Duration::from_secs(30));
        assert_eq!(policy.backoff.steps, [Duration::from_millis(100)]);
        assert_eq!(policy.limit, crate::backoff::RetryLimit::Forever);
        assert_eq!(
            crate::backoff::ReconnectPolicy::for_profile(Profile::Headend),
            policy
        );
    }

    #[test]
    fn timeouts_grow_with_the_profile() {
        let connects = Profile::ALL.map(|p| crate::timeouts::Timeouts::for_profile(p).connect);
        assert!(connects.windows(2).all(|w| w[0] <= w[1]));
    }
}
