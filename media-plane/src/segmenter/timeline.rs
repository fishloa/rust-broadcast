//! Where the segments of one playlist start on the programme's timeline.

use std::collections::BTreeMap;
use std::time::Duration;

use broadcast_core::stage::Instant;

/// Where the last closed segment of a playlist ends, and the breaks ahead of
/// it. Every rendition has its own: it closes a segment when its own media
/// for it is there.
#[derive(Default)]
pub(crate) struct SegmentTimeline {
    end: Duration,
    /// The segment that each break opens, and the time before it for which
    /// the source had nothing.
    breaks: BTreeMap<u32, Duration>,
}

/// A closed segment on the timeline.
pub(crate) struct Placed {
    pub(crate) starts: Instant,
    /// The time by which it starts later than the one before it ends, when a
    /// break is between them.
    pub(crate) after_break: Option<Duration>,
    pub(crate) break_after: Option<Duration>,
}

impl SegmentTimeline {
    pub(crate) fn start_at(&mut self, start: Duration) {
        self.end = start;
    }

    pub(crate) fn end_ns(&self) -> u64 {
        u64::try_from(self.end.as_nanos()).unwrap_or(u64::MAX)
    }

    pub(crate) fn break_before(&mut self, seq: u32, hole: Duration) {
        *self.breaks.entry(seq).or_default() += hole;
    }

    pub(crate) fn hole_before(&self, seq: u32) -> Option<Duration> {
        self.breaks.get(&seq).copied()
    }

    pub(crate) fn close(&mut self, seq: u32, duration: Duration) -> Placed {
        let next = seq.saturating_add(1);
        let later = self.breaks.split_off(&next);
        let passed = std::mem::replace(&mut self.breaks, later).into_values();
        let after_break = passed.reduce(Duration::saturating_add);
        self.end = self.end.saturating_add(after_break.unwrap_or_default());
        let starts = Instant::from_nanos(self.end_ns());
        self.end = self.end.saturating_add(duration);
        Placed {
            starts,
            after_break,
            break_after: self.hole_before(next),
        }
    }
}
