//! Source-agnostic fetch bookkeeping shared by the segment-pull adapters: small passive state
//! machines with no knowledge of what is being fetched. Each adapter keeps its own failure routing.

pub(crate) mod body;
pub(crate) mod conn;
pub(crate) mod deadlines;
pub(crate) mod inactivity;
pub(crate) mod inflight;
pub(crate) mod requests;
pub(crate) mod resume;
pub(crate) mod retry;

use core::time::Duration;

use broadcast_core::stage::Instant;
use broadcast_core::units::NANOS_PER_MICRO;

/// `now + span` as the deadline a timer arms, or `None` when that instant does not fit
/// in the clock — a deadline that can never be reached, which is a timer that never
/// fires (`docs/API-CONVENTIONS.md`, Time). Never `saturating_add` a deadline: one that
/// saturates to the last instant reads as "due now" on every poll.
///
/// The sources keep their timers in whole microseconds, so `span` is rounded up to the
/// next whole microsecond: a timer stored that way never fires before `now + span`.
/// A span cut down to whole microseconds, the resolution the sources keep their timers in. A
/// timeout given finer than that waits that many whole microseconds, as it always has.
pub(crate) fn whole_micros(span: Duration) -> Duration {
    Duration::from_micros(u64::try_from(span.as_micros()).unwrap_or(u64::MAX))
}

pub(crate) fn deadline(now: Instant, span: Duration) -> Option<Instant> {
    let micros = span.as_nanos().div_ceil(u128::from(NANOS_PER_MICRO));
    now.checked_add(Duration::from_micros(u64::try_from(micros).ok()?))
}

/// The largest body each kind of fetch may carry: a manifest, a media segment and a key.
#[derive(Debug, Clone, Copy)]
pub(crate) struct BodyLimits {
    pub(crate) manifest: usize,
    pub(crate) segment: usize,
    pub(crate) key: usize,
}

impl BodyLimits {
    pub(crate) fn from_config(config: &crate::events::Config) -> Self {
        Self {
            manifest: config.max_manifest_bytes,
            segment: config.max_segment_bytes,
            key: config.max_key_bytes,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_deadline_lands_on_the_first_whole_microsecond_after_the_span() {
        let now = Instant::from_micros(7);
        assert_eq!(
            deadline(now, Duration::from_nanos(3_333_333_333)),
            Some(Instant::from_micros(3_333_341))
        );
        assert_eq!(
            deadline(now, Duration::from_micros(5)),
            Some(Instant::from_micros(12))
        );
        assert_eq!(deadline(now, Duration::MAX), None);
    }
}
