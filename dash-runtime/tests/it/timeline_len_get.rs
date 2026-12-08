//! The minimised `dash_address` crash: a timeline run whose segment starts
//! overflow `@timescale` ticks must not be counted in `len()` when `get()`
//! cannot address it.

use broadcast_core::ParseWith;
use broadcast_dash::Mpd;
use broadcast_dash::model::{Pattern, PatternRun, SegmentTimeline, TimelineEntry};
use dash_runtime::address::timeline::TimelineIndex;
use dash_runtime::address::{AddressError, PlanError, PlanOptions, plan_representation};
use dash_runtime::selection::RepRef;

const NS: &str = "urn:mpeg:dash:schema:mpd:2011";
const BOUNDS: dash_runtime::limits::AddressBounds =
    dash_runtime::limits::AddressBounds::for_profile(broadcast_core::Profile::Headend)
        .with_max_timeline_segments(1_000_000)
        .with_max_base_candidates(64);

fn assert_dense(ix: &TimelineIndex) {
    let n = ix.len();
    let mut number = None;
    for i in 0..n {
        let segment = ix.segment(i);
        assert!(segment.is_some(), "index {i} below len() {n} exists");
        if let Some(expected) = number {
            assert_eq!(segment.unwrap().number, expected + 1, "index {i}");
        }
        number = Some(segment.unwrap().number);
    }
    assert!(ix.segment(n).is_none(), "index {n} is past the end");
}

fn minimised_timeline() -> SegmentTimeline {
    let mut first = TimelineEntry::new(1_099_511_627_776);
    first.r = 0;
    let mut second = TimelineEntry::new(1);
    second.t = Some(u64::MAX);
    second.r = 833;
    let mut timeline = SegmentTimeline::default();
    timeline.entries = vec![first, second];
    timeline
}

#[test]
fn dash_address_crash_timeline_is_refused_instead_of_counting_unrepresentable_segments() {
    match TimelineIndex::build(
        &minimised_timeline(),
        15_677,
        None,
        BOUNDS.max_timeline_segments,
    ) {
        Ok(ix) => assert_dense(&ix),
        Err(AddressError::Overflow) => {}
        Err(other) => panic!("{other}"),
    }

    let xml = format!(
        r#"<MPD xmlns="{NS}" type="static" mediaPresentationDuration="PT8644144S" availabilityStartTime="2022-01-01T00:00:00Z"><Period start="PT251425S" duration="PT4379453S"><AdaptationSet><Representation id="r" bandwidth="1"><SegmentTemplate timescale="197758" startNumber="15677" endNumber="2199023255551" presentationTimeOffset="7053166851712475617" media="$Number$.m4s"><SegmentTimeline><S d="1099511627776" r="0"/><S t="18446744073709551615" d="1" r="833"/></SegmentTimeline></SegmentTemplate></Representation></AdaptationSet></Period></MPD>"#
    );
    let mpd = Mpd::parse_with(xml.as_bytes(), &test_harness::limits::dash()).expect("parse");
    match plan_representation(&mpd, RepRef::at(0, 0, 0), &PlanOptions::new(BOUNDS)) {
        Ok(planned) => {
            let plan = planned.plan;
            let n = plan.len().unwrap();
            for i in 0..n {
                assert!(
                    plan.get(i).expect("get").is_some(),
                    "index {i} below len() {n} exists"
                );
            }
        }
        Err(PlanError::Address(AddressError::Overflow)) => {}
        Err(other) => panic!("{other}"),
    }
}

#[test]
fn accepted_random_timelines_have_dense_indices_past_every_gap_and_repeat() {
    use super::common::Rng;

    let mut rng = Rng(0x5A17_1E70);
    for case in 0..512u64 {
        let mut timeline = SegmentTimeline::default();
        let mut pattern = Pattern::default();
        pattern.id = 0;
        for _ in 0..2 {
            let mut step = PatternRun::default();
            step.d = Some(1 + rng.below(3));
            step.r = rng.below(2);
            pattern.runs.push(step);
        }
        timeline.patterns.push(pattern);
        let mut t = rng.below(16);
        let mut number = rng.below(64);
        for i in 0..(1 + rng.below(5)) {
            let mut entry = TimelineEntry::new(1 + rng.below(8));
            if i > 0 && rng.below(2) == 0 {
                t = t.saturating_add(rng.below(64));
                entry.t = Some(if rng.below(16) == 0 { u64::MAX } else { t });
            }
            if rng.below(2) == 0 {
                number = number.saturating_add(rng.below(64));
                entry.n = Some(number);
            }
            entry.r = match rng.below(4) {
                0 => -1,
                1 => 0,
                _ => rng.below(4) as i64,
            };
            if i > 0 && rng.below(8) == 0 {
                entry.d = None;
                entry.p = Some(0);
                entry.p_e = Some(rng.below(4));
            }
            timeline.entries.push(entry);
        }
        let end = (rng.below(2) == 0).then(|| t.saturating_add(rng.below(128)));
        let Ok(ix) = TimelineIndex::build(&timeline, number, end, 64) else {
            continue;
        };
        let n = ix.len();
        let mut previous = None;
        for index in 0..n {
            let segment = ix.segment(index);
            assert!(
                segment.is_some(),
                "case {case}: index {index} below len() {n}"
            );
            let segment = segment.unwrap();
            if let Some(last) = previous {
                assert!(segment.number >= last, "case {case}: numbers increase");
            }
            previous = Some(segment.number);
        }
        assert!(
            ix.segment(n).is_none(),
            "case {case}: index {n} is past the end"
        );
    }
}
