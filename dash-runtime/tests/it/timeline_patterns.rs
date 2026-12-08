//! `SegmentTimeline` duration patterns (ISO/IEC 23009-1:2026 5.3.9.6.5,
//! `private/specs-verified/dash/23009-1-2026/05-3-9-6-segment-timeline.md`) and
//! the refusal of Segment Sequences (5.3.9.7).

use broadcast_dash::model::{Pattern, PatternRun, SegmentTimeline, TimelineEntry};
use dash_runtime::address::AddressError;
use dash_runtime::address::timeline::TimelineIndex;

fn run(d: u64, r: u64) -> PatternRun {
    let mut p = PatternRun::default();
    p.d = Some(d);
    p.r = r;
    p
}

fn timeline(patterns: Vec<Pattern>, entries: Vec<TimelineEntry>) -> SegmentTimeline {
    let mut tl = SegmentTimeline::default();
    tl.patterns = patterns;
    tl.entries = entries;
    tl
}

fn pattern(id: u64, runs: Vec<PatternRun>) -> Pattern {
    let mut p = Pattern::default();
    p.id = id;
    p.runs = runs;
    p
}

fn entry(t: Option<u64>, p: u64, p_e: Option<u64>, r: i64) -> TimelineEntry {
    let mut e = TimelineEntry::new(1);
    e.d = None;
    e.t = t;
    e.p = Some(p);
    e.p_e = p_e;
    e.r = r;
    e
}

fn durations(ix: &TimelineIndex) -> Vec<u64> {
    ix.iter().map(|s| s.duration).collect()
}

#[test]
fn a_pattern_cycles_from_its_entry_point_for_r_plus_one_segments() {
    let tl = timeline(
        vec![pattern(7, vec![run(10, 1), run(30, 0)])],
        vec![entry(Some(100), 7, Some(1), 6)],
    );
    let ix = TimelineIndex::build(&tl, 1, None, 1000).unwrap();
    assert_eq!(durations(&ix), vec![10, 30, 10, 10, 30, 10, 10]);
    let last = ix.segment(6).unwrap();
    assert_eq!(
        (last.number, last.time),
        (7, 100 + 10 + 30 + 10 + 10 + 30 + 10)
    );
}

#[test]
fn a_negative_r_runs_a_pattern_to_the_period_end() {
    let tl = timeline(
        vec![pattern(1, vec![run(10, 0), run(20, 0)])],
        vec![entry(Some(0), 1, None, -1)],
    );
    let ix = TimelineIndex::build(&tl, 1, Some(70), 1000).unwrap();
    assert_eq!(durations(&ix), vec![10, 20, 10, 20, 10]);
}

#[test]
fn a_negative_r_stops_a_pattern_at_the_next_forward_t() {
    let tl = timeline(
        vec![pattern(1, vec![run(10, 0), run(20, 0)])],
        vec![entry(Some(0), 1, None, -1), {
            let mut e = TimelineEntry::new(5);
            e.t = Some(55);
            e
        }],
    );
    let ix = TimelineIndex::build(&tl, 1, None, 1000).unwrap();
    assert_eq!(durations(&ix), vec![10, 20, 10, 15, 5]);
}

#[test]
fn a_pattern_the_timeline_lacks_or_an_entry_past_its_end_is_typed() {
    let missing = timeline(vec![], vec![entry(Some(0), 9, None, 0)]);
    assert!(matches!(
        TimelineIndex::build(&missing, 1, None, 10),
        Err(AddressError::UnknownPattern { id: 9, .. })
    ));
    let past = timeline(
        vec![pattern(1, vec![run(10, 1)])],
        vec![entry(Some(0), 1, Some(2), 0)],
    );
    assert!(matches!(
        TimelineIndex::build(&past, 1, None, 10),
        Err(AddressError::PatternEntryOutOfRange {
            entry: 2,
            len: 2,
            ..
        })
    ));
}

#[test]
fn a_pattern_longer_than_the_caller_bound_is_refused_not_truncated() {
    let tl = timeline(
        vec![pattern(1, vec![run(10, 0)])],
        vec![entry(Some(0), 1, None, 99)],
    );
    assert!(matches!(
        TimelineIndex::build(&tl, 1, None, 50),
        Err(AddressError::TimelineTooLong { .. })
    ));
}

mod sequences {
    use broadcast_core::ParseWith;
    use broadcast_dash::Mpd;
    use broadcast_dash::error::Unsupported;
    use dash_runtime::address::{AddressError, PlanError, PlanOptions, plan_representation};
    use dash_runtime::limits::AddressBounds;
    use dash_runtime::selection::RepRef;

    const BOUNDS: AddressBounds = AddressBounds::for_profile(broadcast_core::Profile::Headend)
        .with_max_timeline_segments(1_000_000)
        .with_max_base_candidates(64);

    fn planned(template: &str) -> Result<usize, PlanError> {
        let xml = format!(
            r#"<MPD xmlns="urn:mpeg:dash:schema:mpd:2011" type="static" mediaPresentationDuration="PT8S" minBufferTime="PT1S"><Period><AdaptationSet mimeType="video/mp4">{template}<Representation id="v" bandwidth="1"/></AdaptationSet></Period></MPD>"#
        );
        let mpd = Mpd::parse_with(xml.as_bytes(), &test_harness::limits::dash()).expect("parse");
        plan_representation(&mpd, RepRef::at(0, 0, 0), &PlanOptions::new(BOUNDS))
            .map(|p| p.plan.iter().count())
    }

    #[test]
    fn a_duration_with_k_above_one_is_a_segment_sequence_and_is_refused() {
        let template = |k: &str| {
            format!(
                r#"<SegmentTemplate media="m$Number$.m4s" timescale="1000" duration="2000" {k}/>"#
            )
        };
        assert_eq!(planned(&template("")).unwrap(), 4);
        assert_eq!(planned(&template(r#"k="1""#)).unwrap(), 4);
        assert!(matches!(
            planned(&template(r#"k="4""#)),
            Err(PlanError::Address(AddressError::Unsupported(
                Unsupported::SegmentSequence
            )))
        ));
    }
}

#[test]
fn a_start_number_near_the_top_is_a_typed_overflow_not_a_repeated_number() {
    let plain = timeline(
        vec![pattern(0, vec![run(1, 0), run(2, 0)])],
        vec![entry(Some(0), 0, None, 9)],
    );
    assert!(matches!(
        TimelineIndex::build(&plain, u64::MAX - 5, None, 100),
        Err(AddressError::Overflow)
    ));
    let ix = TimelineIndex::build(&plain, u64::MAX - 20, None, 100).expect("fits");
    let numbers: Vec<_> = ix.iter().map(|s| s.number).collect();
    assert_eq!(numbers.len(), 10);
    assert!(numbers.windows(2).all(|w| w[0] + 1 == w[1]));
}

#[test]
fn a_run_of_plain_segments_with_a_start_number_near_the_top_is_a_typed_overflow() {
    let mut e = TimelineEntry::new(5);
    e.r = 9;
    let mut tl = SegmentTimeline::default();
    tl.entries = vec![e];
    assert!(matches!(
        TimelineIndex::build(&tl, u64::MAX - 5, None, 100),
        Err(AddressError::Overflow)
    ));
}
