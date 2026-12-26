//! Where a Media Segment stands on the presentation timeline: the one identity
//! of a segment that holds from one MPD to the next.
//!
//! **Spec:** ISO/IEC 23009-1:2026 5.3.9.6.1 Table 21 (`S@t`), 5.3.9.5.3
//! (`@startNumber`). Design: `docs/dash-runtime/DESIGN.md` section 5.2.

use broadcast_core::timescale::Timescale;
use broadcast_core::units::MICROS_PER_SEC;
use jiff::SignedDuration;

use crate::address::SegmentPlan;
use crate::address::plan::{SegmentRef, micros_to_signed};
use crate::timing::availability::ticks_to_micros;

/// A segment that starts no further away than the last one's duration divided
/// by this is the same segment written differently.
const SAME_SEGMENT_SHARE: i128 = 2;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Place {
    media_time: u64,
    partial_number: u64,
    start_ticks: i128,
    period_start_us: i128,
    timeline_offset: Option<u64>,
    duration_ticks: u64,
    timescale: Timescale,
}

/// Two timescales, and exact lengths of time in units of
/// `1 / (a * b * 1 000 000)` seconds.
#[derive(Debug, Clone, Copy)]
struct Clocks {
    a: i128,
    b: i128,
}

impl Clocks {
    fn new(a: Timescale, b: Timescale) -> Self {
        Self {
            a: i128::from(a.get()),
            b: i128::from(b.get()),
        }
    }

    fn of_a(self, ticks: i128) -> i128 {
        ticks
            .saturating_mul(self.b)
            .saturating_mul(i128::from(MICROS_PER_SEC))
    }

    fn of_b(self, ticks: i128) -> i128 {
        ticks
            .saturating_mul(self.a)
            .saturating_mul(i128::from(MICROS_PER_SEC))
    }

    fn of_micros(self, us: i128) -> i128 {
        us.saturating_mul(self.a).saturating_mul(self.b)
    }

    /// Two clocks write one instant less than a tick of the coarser one apart.
    fn coarser_tick(self) -> i128 {
        self.of_a(1).max(self.of_b(1))
    }
}

impl Place {
    pub(super) fn of(segment: &SegmentRef) -> Self {
        Self {
            media_time: segment.time_ticks,
            partial_number: segment.partial_number,
            start_ticks: segment.start_ticks,
            period_start_us: segment.period_start_us,
            timeline_offset: segment.timeline_offset,
            duration_ticks: segment.duration_ticks,
            timescale: segment.timescale,
        }
    }

    pub(super) fn end_of(segment: &SegmentRef) -> Self {
        Self {
            media_time: segment.time_ticks.saturating_add(segment.duration_ticks),
            start_ticks: segment
                .start_ticks
                .saturating_add(i128::from(segment.duration_ticks)),
            ..Self::of(segment)
        }
    }

    /// Whether `segment` starts where this one ends on the same timeline, to
    /// within the share of a segment that times may be inexact by.
    pub(super) fn leads_to(&self, segment: &SegmentRef) -> bool {
        let clocks = self.clocks(segment);
        let length = clocks.of_a(i128::from(self.duration_ticks));
        self.period_start_us == segment.period_start_us
            && self.timeline_offset == segment.timeline_offset
            && self.until(segment).saturating_sub(length).saturating_abs()
                <= length / SAME_SEGMENT_SHARE
    }

    /// Whether the media of this segment ends at `end`, to within a tick.
    pub(super) fn ends_at(&self, end: u64, timescale: Timescale) -> bool {
        self.timescale == timescale
            && self
                .media_time
                .saturating_add(self.duration_ticks)
                .abs_diff(end)
                <= 1
    }

    /// From the presentation start, in microseconds.
    pub(super) fn presented_us(&self) -> i128 {
        self.period_start_us
            .saturating_add(self.start().as_micros())
    }

    /// From the Period start.
    pub(super) fn start(&self) -> SignedDuration {
        micros_to_signed(ticks_to_micros(self.start_ticks, self.timescale))
    }

    fn clocks(&self, segment: &SegmentRef) -> Clocks {
        Clocks::new(self.timescale, segment.timescale)
    }

    /// How much later than this place `segment` starts.
    fn until(&self, segment: &SegmentRef) -> i128 {
        let clocks = self.clocks(segment);
        clocks
            .of_b(segment.start_ticks)
            .saturating_sub(clocks.of_a(self.start_ticks))
            .saturating_add(
                clocks.of_micros(segment.period_start_us.saturating_sub(self.period_start_us)),
            )
    }

    /// The segment of `plan` that starts nearest, and how far away.
    fn nearest_in(&self, plan: &SegmentPlan) -> Option<(u64, SegmentRef)> {
        let later = self.first_later_in(plan);
        [later.checked_sub(1), Some(later)]
            .into_iter()
            .flatten()
            .filter_map(|i| Some((i, plan.get(i).ok().flatten()?)))
            .min_by_key(|(_, s)| self.until(s).saturating_abs())
    }

    fn first_later_in(&self, plan: &SegmentPlan) -> u64 {
        plan.leading_true(plan.search_bound(), |s| self.until(s) <= 0)
            .unwrap_or(0)
    }

    /// The index in `plan` of the segment standing here: the one a
    /// `SegmentTimeline` with the same offset gives this media time, wherever
    /// the Period starts by now; else the one at this presentation time; else
    /// the one with this media time under another offset; else, for a
    /// packager whose times are not exact, the nearest one.
    pub(super) fn same_in(&self, plan: &SegmentPlan) -> Option<u64> {
        let nearest = self.nearest_in(plan);
        let within = |bound: fn(&Self, Clocks) -> i128| {
            nearest
                .as_ref()
                .filter(|(_, s)| self.until(s).saturating_abs() <= bound(self, self.clocks(s)))
                .map(|(i, _)| *i)
        };
        let same_time = self.same_media_time_in(plan);
        same_time
            .as_ref()
            .filter(|(_, s)| {
                self.timeline_offset.is_some() && s.timeline_offset == self.timeline_offset
            })
            .map(|(i, _)| *i)
            .or_else(|| within(|_, clocks| clocks.coarser_tick()))
            .or_else(|| same_time.as_ref().map(|(i, _)| *i))
            .or_else(|| {
                within(|place, clocks| {
                    clocks.of_a(i128::from(place.duration_ticks)) / SAME_SEGMENT_SHARE
                })
            })
    }

    fn same_media_time_in(&self, plan: &SegmentPlan) -> Option<(u64, SegmentRef)> {
        if plan.timescale() != self.timescale {
            return None;
        }
        let at = plan
            .leading_true(plan.search_bound(), |s| s.time_ticks <= self.media_time)
            .ok()?
            .checked_sub(1)?;
        let found = plan.get(at).ok().flatten()?;
        (found.time_ticks == self.media_time).then_some((at, found))
    }

    /// The index in `plan` of the segment that has the number this one had in
    /// its own MPD.
    pub(super) fn same_number_in(&self, plan: &SegmentPlan) -> u64 {
        plan.leading_true(plan.search_bound(), |s| {
            s.partial_number < self.partial_number
        })
        .unwrap_or(0)
    }

    /// The index in `plan` of the first segment after the one standing here.
    pub(super) fn next_in(&self, plan: &SegmentPlan) -> u64 {
        match self.same_in(plan) {
            Some(at) => at.saturating_add(1),
            None => self.first_later_in(plan),
        }
    }

    /// The index in `plan` of the first segment that has not ended at this
    /// instant; the length of `plan` when all have.
    pub(super) fn index_in(&self, plan: &SegmentPlan) -> u64 {
        plan.leading_true(plan.search_bound(), |s| {
            let clocks = self.clocks(s);
            let left = self
                .until(s)
                .saturating_add(clocks.of_b(i128::from(s.duration_ticks)));
            left < clocks.coarser_tick()
        })
        .unwrap_or(0)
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
        plan_of(&xml)
    }

    fn plan_of(xml: &str) -> SegmentPlan {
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
        assert_eq!(end.start(), place(&seconds, 2).start());
    }

    /// One Period of `S` entries, `(t, d)` in milliseconds.
    fn period(start_ms: u64, pto: u64, entries: &[(u64, u64)]) -> SegmentPlan {
        let entries: String = entries
            .iter()
            .map(|(t, d)| format!(r#"<S t="{t}" d="{d}"/>"#))
            .collect();
        let start = start_ms as f64 / 1e3;
        let xml = format!(
            r#"<?xml version="1.0"?><MPD xmlns="urn:mpeg:dash:schema:mpd:2011" type="static" mediaPresentationDuration="PT1H"><Period start="PT{start}S"><AdaptationSet mimeType="video/mp4"><SegmentTemplate timescale="1000" presentationTimeOffset="{pto}" media="$Time$.m4s"><SegmentTimeline>{entries}</SegmentTimeline></SegmentTemplate><Representation id="v" bandwidth="1"/></AdaptationSet></Period></MPD>"#
        );
        plan_of(&xml)
    }

    fn grid(from: u64) -> Vec<(u64, u64)> {
        (0..6).map(|n| (from + n * 2_000, 2_000)).collect()
    }

    #[test]
    fn a_start_that_moves_by_less_than_half_a_segment_is_the_same_segment() {
        let old = period(0, 0, &grid(10_000));
        for (moved, next) in [(0, 3), (1, 3), (900, 3), (999, 3), (1_000, 2)] {
            let new = period(0, 0, &grid(10_000 + moved));
            assert_eq!(place(&old, 2).next_in(&new), next, "later by {moved}");
        }
        for moved in [1, 900, 999] {
            let new = period(0, 0, &grid(10_000 - moved));
            assert_eq!(place(&old, 2).next_in(&new), 3, "earlier by {moved}");
        }
    }

    #[test]
    fn segments_of_very_unequal_length_are_told_apart() {
        let old = period(0, 0, &[(0, 10_000), (10_000, 40), (10_040, 10_000)]);
        for moved in [0, 1, 15] {
            let new = period(
                0,
                0,
                &[
                    (moved, 10_000),
                    (10_000 + moved, 40),
                    (10_040 + moved, 10_000),
                ],
            );
            for index in 0..3 {
                assert_eq!(place(&old, index).next_in(&new), index + 1, "{moved}");
            }
        }
    }

    #[test]
    fn a_last_segment_that_turns_out_shorter_does_not_hide_the_next() {
        let old = period(0, 0, &[(0, 10_000)]);
        for moved in [0, 1] {
            let new = period(0, 0, &[(moved, 4_000), (4_000 + moved, 10_000)]);
            assert_eq!(place(&old, 0).next_in(&new), 1, "{moved}");
        }
    }

    #[test]
    fn media_times_that_move_with_their_offset_name_the_same_presentation_time() {
        let old = period(0, 0, &grid(10_000));
        let new = period(0, 6_000, &grid(16_000));
        assert_eq!(place(&old, 4).next_in(&new), 5);
        let inexact = period(0, 5_999, &grid(16_000));
        assert_eq!(place(&old, 4).next_in(&inexact), 5);
    }

    #[test]
    fn a_period_that_moves_keeps_its_segments() {
        let old = period(0, 0, &grid(10_000));
        let with_offset = period(6_000, 6_000, &grid(10_000));
        assert_eq!(place(&old, 4).next_in(&with_offset), 5);
        for (start_ms, pto) in [(4_700, 0), (0, 4_700)] {
            let media_only = period(start_ms, pto, &grid(10_000));
            assert_eq!(place(&old, 4).next_in(&media_only), 5, "{start_ms} {pto}");
        }
    }

    #[test]
    fn a_period_that_starts_elsewhere_does_not_rename_a_timeline() {
        let old = period(8_000, 500, &grid(10_000));
        for start_ms in [2_000, 6_000, 10_000, 14_000] {
            let new = period(start_ms, 500, &grid(12_000));
            assert_eq!(place(&old, 4).next_in(&new), 4, "{start_ms}");
        }
    }

    #[test]
    fn a_period_that_moves_with_its_times_keeps_its_segments() {
        let old = period(0, 0, &grid(10_000));
        let new = period(6_000, 0, &grid(4_000));
        assert_eq!(place(&old, 4).next_in(&new), 5);
    }

    #[test]
    fn a_duration_template_is_counted_from_the_period_start() {
        let numbered = |start: u64| {
            plan_of(&format!(
                r#"<?xml version="1.0"?><MPD xmlns="urn:mpeg:dash:schema:mpd:2011" type="static" mediaPresentationDuration="PT1H"><Period start="PT{start}S"><AdaptationSet mimeType="video/mp4"><SegmentTemplate duration="2" media="$Number$.m4s"/><Representation id="v" bandwidth="1"/></AdaptationSet></Period></MPD>"#
            ))
        };
        assert_eq!(place(&numbered(0), 4).next_in(&numbered(2)), 4);
    }

    #[test]
    fn equal_ticks_of_another_timescale_are_another_time() {
        let entries = |timescale: u64| {
            plan_of(&format!(
                r#"<?xml version="1.0"?><MPD xmlns="urn:mpeg:dash:schema:mpd:2011" type="static" mediaPresentationDuration="PT1H"><Period><AdaptationSet mimeType="video/mp4"><SegmentTemplate timescale="{timescale}" media="$Time$.m4s"><SegmentTimeline><S t="0" d="{}" r="19"/></SegmentTimeline></SegmentTemplate><Representation id="v" bandwidth="1"/></AdaptationSet></Period></MPD>"#,
                2 * timescale
            ))
        };
        assert_eq!(place(&entries(1_000), 4).next_in(&entries(2_000)), 5);
    }

    #[test]
    fn beyond_rounding_equal_media_times_outweigh_a_changed_offset() {
        let old = period(0, 10_000, &grid(20_000));
        let rounded = period(0, 5_999, &grid(20_000));
        assert_eq!(place(&old, 2).next_in(&rounded), 1, "one tick: rounding");
        let corrected = period(0, 5_998, &grid(20_000));
        assert_eq!(place(&old, 2).next_in(&corrected), 3, "two: a new offset");
    }

    #[test]
    fn a_switch_goes_on_with_the_segment_that_has_not_ended() {
        let old = period(0, 0, &grid(0));
        let last = old.get(5).unwrap().unwrap();
        assert_eq!(Place::end_of(&last).index_in(&old), 6, "nothing left");
        assert_eq!(place(&old, 3).index_in(&old), 3);
        let longer = period(0, 0, &[(0, 6_001), (6_001, 2_000)]);
        assert_eq!(place(&old, 3).index_in(&longer), 0, "1 ms is left to play");
    }
}
