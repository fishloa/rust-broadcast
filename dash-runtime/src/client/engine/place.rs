//! Where a Media Segment stands on its Period's timeline: the one identity of
//! a segment that holds from one MPD to the next.
//!
//! **Spec:** ISO/IEC 23009-1:2026 5.3.9.6.1 Table 21 (`S@t` minus
//! `@presentationTimeOffset` is the MPD start time, relative to the Period)
//! and 5.3.9.5.3 (`$Number$` is counted from `@startNumber`, 1 when absent,
//! which numbers the first segment *listed*). In an MPD whose window has moved
//! and that carries no `@startNumber` every segment has another number than
//! before, so a number says which segment is meant only within one MPD.
//! `docs/dash-runtime/DESIGN.md` section 5.2.

use broadcast_core::timescale::Timescale;
use jiff::SignedDuration;

use crate::address::SegmentPlan;
use crate::address::plan::{SegmentRef, micros_to_signed};
use crate::timing::availability::ticks_to_micros;

/// Standby bound used when the segment count is unknown.
const UNBOUNDED_COUNT: u64 = u64::MAX / 2;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Place {
    media_time: u64,
    start_ticks: i128,
    timescale: Timescale,
}

impl Place {
    pub(super) fn of(segment: &SegmentRef) -> Self {
        Self {
            media_time: segment.time_ticks,
            start_ticks: segment.start_ticks,
            timescale: segment.timescale,
        }
    }

    pub(super) fn end_of(segment: &SegmentRef) -> Self {
        Self {
            media_time: segment.time_ticks.saturating_add(segment.duration_ticks),
            start_ticks: segment
                .start_ticks
                .saturating_add(i128::from(segment.duration_ticks)),
            timescale: segment.timescale,
        }
    }

    /// From the Period start.
    pub(super) fn start(&self) -> SignedDuration {
        micros_to_signed(ticks_to_micros(self.start_ticks, self.timescale))
    }

    /// Whether `segment` starts later. Two timescales write one instant up to
    /// a tick of the coarser one apart, so less than that is the same start.
    fn precedes(&self, segment: &SegmentRef) -> bool {
        let (own, other) = (
            i128::from(self.timescale.get()),
            i128::from(segment.timescale.get()),
        );
        let later = segment
            .start_ticks
            .saturating_mul(own)
            .saturating_sub(self.start_ticks.saturating_mul(other));
        later >= own.max(other)
    }

    /// The index in `plan` of the first segment after the one standing here.
    pub(super) fn next_in(&self, plan: &SegmentPlan) -> u64 {
        let bound = plan.len().unwrap_or(UNBOUNDED_COUNT);
        if plan.timescale() == self.timescale {
            let next = plan
                .leading_true(bound, |s| s.time_ticks <= self.media_time)
                .unwrap_or(0);
            let same = next
                .checked_sub(1)
                .and_then(|i| plan.get(i).ok().flatten())
                .is_some_and(|s| s.time_ticks == self.media_time);
            if same {
                return next;
            }
        }
        plan.leading_true(bound, |s| !self.precedes(s)).unwrap_or(0)
    }

    /// The index in `plan` of the segment playing at this instant, the first
    /// one when it starts later.
    pub(super) fn index_in(&self, plan: &SegmentPlan) -> u64 {
        let bound = plan.len().unwrap_or(UNBOUNDED_COUNT);
        plan.leading_true(bound, |s| !self.precedes(s))
            .unwrap_or(0)
            .saturating_sub(1)
    }
}
