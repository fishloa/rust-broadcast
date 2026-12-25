//! How long a segment-pull session has gone without the media it could expect.

use broadcast_core::stage::Instant;
use core::time::Duration;

#[derive(Debug, Default)]
pub(crate) struct MediaIdle {
    counted_us: u64,
    since: Option<u64>,
    media_seen: bool,
}

impl MediaIdle {
    pub(crate) fn on_media(&mut self) {
        self.media_seen = true;
        self.counted_us = 0;
        self.since = None;
    }

    pub(crate) fn media_seen(&self) -> bool {
        self.media_seen
    }

    /// Whether media is to be expected from `now` on.
    pub(crate) fn set_expected(&mut self, expected: bool, now_us: u64) {
        self.counted_us = self.at(now_us);
        self.since = expected.then_some(now_us);
    }

    fn at(&self, now_us: u64) -> u64 {
        let running = self.since.map_or(0, |at| now_us.saturating_sub(at));
        self.counted_us.saturating_add(running)
    }

    /// The time counted at `now`, less the `gap` one segment may leave to the next.
    pub(crate) fn idle(&self, now: Instant, gap: Duration) -> Duration {
        Duration::from_micros(self.at(now.as_micros())).saturating_sub(gap)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(secs: u64) -> Instant {
        Instant::from_micros(secs * 1_000_000)
    }

    #[test]
    fn only_the_time_media_was_expected_counts() {
        let mut idle = MediaIdle::default();
        assert_eq!(idle.idle(at(5), Duration::ZERO), Duration::ZERO);
        idle.set_expected(true, at(5).as_micros());
        assert_eq!(idle.idle(at(8), Duration::ZERO), Duration::from_secs(3));
        idle.set_expected(false, at(8).as_micros());
        assert_eq!(idle.idle(at(20), Duration::ZERO), Duration::from_secs(3));
        idle.set_expected(true, at(20).as_micros());
        assert_eq!(
            idle.idle(at(21), Duration::from_secs(1)),
            Duration::from_secs(3)
        );
        assert_eq!(idle.idle(at(21), Duration::from_secs(9)), Duration::ZERO);
        idle.on_media();
        assert_eq!(idle.idle(at(30), Duration::ZERO), Duration::ZERO);
    }
}
