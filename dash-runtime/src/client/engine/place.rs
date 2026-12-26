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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::address::{PlanOptions, plan_representation};
    use crate::selection::RepRef;
    use broadcast_core::ParseWith;
    use broadcast_dash::Mpd;

    /// `count` segments of 1.001 s from the `first`th, on a `timescale` clock
    /// that starts at `origin`.
    fn plan(timescale: u64, origin: u64, first: u64, count: u64) -> SegmentPlan {
        let ticks = |n: u64| (origin * 1_000 + n * 1_001) * timescale;
        let entries: String = (first..first + count)
            .map(|n| {
                let (from, to) = (ticks(n).div_ceil(1_000), ticks(n + 1).div_ceil(1_000));
                format!(r#"<S t="{from}" d="{}"/>"#, to - from)
            })
            .collect();
        let pto = origin * timescale;
        let xml = format!(
            r#"<?xml version="1.0"?><MPD xmlns="urn:mpeg:dash:schema:mpd:2011" type="static" mediaPresentationDuration="PT1H"><Period><AdaptationSet mimeType="video/mp4"><SegmentTemplate timescale="{timescale}" presentationTimeOffset="{pto}" media="$Time$.m4s"><SegmentTimeline>{entries}</SegmentTimeline></SegmentTemplate><Representation id="v" bandwidth="1"/></AdaptationSet></Period></MPD>"#
        );
        let mpd = Mpd::parse_with(xml.as_bytes(), &test_harness::limits::dash()).unwrap();
        let bounds = crate::limits::AddressBounds {
            max_timeline_segments: 1_000,
            max_base_candidates: 64,
        };
        plan_representation(&mpd, RepRef::at(0, 0, 0), &PlanOptions::new(bounds))
            .unwrap()
            .plan
    }

    fn place(plan: &SegmentPlan, index: u64) -> Place {
        Place::of(&plan.get(index).unwrap().unwrap())
    }

    #[test]
    fn a_segment_is_found_in_a_window_that_moved_on_any_clock_and_origin() {
        let clocks = [(90_000, 0), (90_000, 7), (48_000, 0), (1_000, 0), (50, 3)];
        for from in clocks {
            let old = plan(from.0, from.1, 0, 20);
            for to in clocks {
                for moved in 0..10 {
                    let new = plan(to.0, to.1, moved, 20);
                    for index in moved..20 {
                        let at = place(&old, index);
                        let what = format!("{from:?} to {to:?} moved {moved} index {index}");
                        assert_eq!(at.next_in(&new), index - moved + 1, "next, {what}");
                        assert_eq!(at.index_in(&new), index - moved, "same, {what}");
                    }
                }
            }
        }
    }

    #[test]
    fn a_window_that_left_the_segment_behind_is_entered_at_its_first() {
        let old = plan(90_000, 0, 0, 20);
        let new = plan(90_000, 0, 30, 20);
        assert_eq!(place(&old, 3).next_in(&new), 0);
        assert_eq!(place(&old, 3).index_in(&new), 0);
    }

    #[test]
    fn the_end_of_a_segment_is_the_place_of_the_next() {
        let seconds = plan(1_000, 0, 0, 5);
        let end = Place::end_of(&seconds.get(1).unwrap().unwrap());
        assert_eq!(end, place(&seconds, 2));
    }
}
