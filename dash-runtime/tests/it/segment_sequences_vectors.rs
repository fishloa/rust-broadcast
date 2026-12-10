//! Segment Sequence vectors derived by hand from ISO/IEC 23009-1:2026
//! 5.3.9.7 (`private/specs-verified/dash/23009-1-2026/05-3-9-7-segment-sequences.md`)
//! and 5.3.9.6 (`.../05-3-9-6-segment-timeline.md`). Each expected value is
//! worked out in the comment beside it from the MPD attributes, never read
//! back from the plan under test.
//!
//! Readings this file pins (recorded in `docs/dash-runtime/DESIGN.md`):
//! * Case 1: the MPD duration of a Partial Segment is the sequence duration
//!   divided by `@k`; in integer ticks Partial `s` of a Sequence of duration
//!   `D` starts at `floor(s * D / k)` and ends at `floor((s + 1) * D / k)`.
//! * A Sequence the Period (or the next `S@t`) cuts short keeps those nominal
//!   starts and holds only the Partials that start before the cut.
//! * `S@ssp` (cases 2 and 3): each `P` entry of the referenced Pattern is one
//!   Segment Sequence of duration `P@d` with `P@k` Partials, a `P@ssp` entry
//!   expands to the referenced Pattern's Sequences in order, and `S@r`
//!   counts Sequences, cycling through the Pattern (5.3.9.6.5: "the number
//!   of contiguous Segments or Segment Sequences, and not the number of
//!   repeated patterns").

use broadcast_core::ParseWith;
use broadcast_dash::Mpd;
use dash_runtime::address::timeline::TimelineIndex;
use dash_runtime::address::{
    AddressError, PlanError, PlanOptions, SegmentPlan, plan_representation,
};
use dash_runtime::selection::RepRef;

const BOUNDS: dash_runtime::limits::AddressBounds =
    dash_runtime::limits::AddressBounds::for_profile(broadcast_core::Profile::Headend)
        .with_max_timeline_segments(1_000_000)
        .with_max_base_candidates(64);

fn parse(xml: &str) -> Mpd {
    Mpd::parse_with(xml.as_bytes(), &test_harness::limits::dash())
        .unwrap_or_else(|e| panic!("{e}\n{xml}"))
}

fn try_plan(xml: &str) -> Result<SegmentPlan, PlanError> {
    plan_representation(&parse(xml), RepRef::at(0, 0, 0), &PlanOptions::new(BOUNDS)).map(|p| p.plan)
}

fn planned(xml: &str) -> SegmentPlan {
    try_plan(xml).unwrap_or_else(|e| panic!("{e}\n{xml}"))
}

fn mpd(duration: &str, segment: &str) -> String {
    format!(
        r#"<MPD xmlns="urn:mpeg:dash:schema:mpd:2011" type="static" mediaPresentationDuration="{duration}">
 <Period><AdaptationSet mimeType="video/mp4">{segment}<Representation id="v" bandwidth="1"/></AdaptationSet></Period></MPD>"#
    )
}

fn timeline(duration: &str, media: &str, body: &str) -> String {
    mpd(
        duration,
        &format!(
            r#"<SegmentTemplate timescale="1000" media="{media}" initialization="init.mp4"><SegmentTimeline>{body}</SegmentTimeline></SegmentTemplate>"#
        ),
    )
}

/// `(reference, $Time$ of the Partial, duration)` of every planned segment.
fn rows(plan: &SegmentPlan) -> Vec<(String, u64, u64)> {
    plan.iter()
        .map(|s| (s.reference, s.time_ticks, s.duration_ticks))
        .collect()
}

fn row(reference: &str, time: u64, duration: u64) -> (String, u64, u64) {
    (reference.to_owned(), time, duration)
}

#[test]
fn end_number_equal_to_start_number_with_end_sub_number() {
    // startNumber=1, endNumber=1: one Sequence (Number 1). k=4 and
    // endSubNumber=1: its last sub-number is 1, so it holds sub-numbers 0
    // and 1. d=2000 -> Partials start at floor(0*2000/4)=0 and
    // floor(1*2000/4)=500, each 500 ticks.
    let xml = mpd(
        "PT4S",
        r#"<SegmentTemplate timescale="1000" duration="2000" k="4" startNumber="1" endNumber="1" endSubNumber="1" media="$Number$_$SubNumber$.m4s"/>"#,
    );
    let plan = planned(&xml);
    assert_eq!(plan.len(), Some(2));
    assert_eq!(
        rows(&plan),
        vec![row("1_0.m4s", 0, 500), row("1_1.m4s", 500, 500)]
    );
}

#[test]
fn a_short_last_sequence_keeps_the_nominal_partial_duration() {
    // PT5S at timescale 1000 = 5000 ticks; d=2000, k=4: Partials of
    // 2000/4 = 500 ticks. Sequences start at 0, 2000, 4000; the last runs
    // 4000..5000, so only the Partials starting before 5000 exist:
    // 4000 and 4500 (sub 0 and 1). 2*4 + 2 = 10 Partials.
    let xml = mpd(
        "PT5S",
        r#"<SegmentTemplate timescale="1000" duration="2000" k="4" media="$Number$_$SubNumber$.m4s"/>"#,
    );
    let plan = planned(&xml);
    let mut want = Vec::new();
    for seq in 0..2u64 {
        for sub in 0..4u64 {
            want.push(row(
                &format!("{}_{sub}.m4s", seq + 1),
                seq * 2000 + sub * 500,
                500,
            ));
        }
    }
    want.push(row("3_0.m4s", 4000, 500));
    want.push(row("3_1.m4s", 4500, 500));
    assert_eq!(rows(&plan), want);
}

#[test]
fn end_sub_number_beyond_the_period_is_cut_at_the_period_end() {
    // As above (last Sequence 4000..5000 holds Partials 4000 and 4500), with
    // endSubNumber=3: a Partial starting at 4000 + floor(2*2000/4) = 5000 is
    // at the Period end, so the cap is the Period, not endSubNumber: 10.
    let xml = mpd(
        "PT5S",
        r#"<SegmentTemplate timescale="1000" duration="2000" k="4" endSubNumber="3" media="$Number$_$SubNumber$.m4s"/>"#,
    );
    assert_eq!(planned(&xml).len(), Some(10));
    // endSubNumber=0: the last Sequence holds only sub 0: 8 + 1 = 9.
    let xml = xml.replace(r#"endSubNumber="3""#, r#"endSubNumber="0""#);
    let plan = planned(&xml);
    assert_eq!(plan.len(), Some(9));
    assert_eq!(rows(&plan).last().unwrap(), &row("3_0.m4s", 4000, 500));
}

#[test]
fn duration_partials_tile_the_sequence() {
    // timescale 10, PT2S = 20 ticks, d=10, k=3: two Sequences. Partial s
    // starts at floor(s*10/3): 0, 3, 6 and ends at floor((s+1)*10/3): 3, 6,
    // 10, so the durations are 3, 3, 4 and the three tile the Sequence.
    let xml = mpd(
        "PT2S",
        r#"<SegmentTemplate timescale="10" duration="10" k="3" media="$Number$_$SubNumber$.m4s"/>"#,
    );
    assert_eq!(
        rows(&planned(&xml)),
        vec![
            row("1_0.m4s", 0, 3),
            row("1_1.m4s", 3, 3),
            row("1_2.m4s", 6, 4),
            row("2_0.m4s", 10, 3),
            row("2_1.m4s", 13, 3),
            row("2_2.m4s", 16, 4),
        ]
    );
}

#[test]
fn ssp_counts_sequences_through_a_multi_p_pattern() {
    // Pattern 1: A = P d=800 k=2, B = P d=400 k=1. S@ssp=1 r=1: two
    // Sequences, A then B. A at 0: Partials 0 and 400 (800/2 = 400 each);
    // B at 800: one Partial of 400. $Time$ is the Sequence start.
    let xml = timeline(
        "PT20S",
        "$Time$_$SubNumber$.m4s",
        r#"<Pattern id="1"><P d="800" k="2"/><P d="400" k="1"/></Pattern><S t="0" ssp="1" r="1"/>"#,
    );
    assert_eq!(
        rows(&planned(&xml)),
        vec![
            row("0_0.m4s", 0, 400),
            row("0_1.m4s", 400, 400),
            row("800_0.m4s", 800, 400),
        ]
    );
}

#[test]
fn nested_pattern_sequences_keep_the_inner_pattern_order() {
    // Pattern 2 = P@ssp=1 r=1: the Sequences of Pattern 1 (A, B) twice:
    // A B A B. S@ssp=2 r=3: four Sequences. A(800, k=2) at 0, B(400) at
    // 800, A at 1200, B at 2000.
    let xml = timeline(
        "PT20S",
        "$Time$_$SubNumber$.m4s",
        r#"<Pattern id="1"><P d="800" k="2"/><P d="400" k="1"/></Pattern><Pattern id="2"><P ssp="1" r="1"/></Pattern><S t="0" ssp="2" r="3"/>"#,
    );
    assert_eq!(
        rows(&planned(&xml)),
        vec![
            row("0_0.m4s", 0, 400),
            row("0_1.m4s", 400, 400),
            row("800_0.m4s", 800, 400),
            row("1200_0.m4s", 1200, 400),
            row("1200_1.m4s", 1600, 400),
            row("2000_0.m4s", 2000, 400),
        ]
    );
}

#[test]
fn ssp_with_a_late_t_is_followed_by_the_next_s() {
    // S t=1000 ssp=1 r=1: A at 1000 (Partials 1000, 1400), B at 1800
    // (Partial 1800); the run ends at 1800 + 400 = 2200. The next S has no
    // @t, so it starts at 2200 (Table 24: previous @t plus the run's
    // durations): A at 2200 (Partials 2200, 2600).
    let xml = timeline(
        "PT20S",
        "$Time$_$SubNumber$.m4s",
        r#"<Pattern id="1"><P d="800" k="2"/><P d="400" k="1"/></Pattern><S t="1000" ssp="1" r="1"/><S ssp="1"/>"#,
    );
    let want = vec![
        row("1000_0.m4s", 1000, 400),
        row("1000_1.m4s", 1400, 400),
        row("1800_0.m4s", 1800, 400),
        row("2200_0.m4s", 2200, 400),
        row("2200_1.m4s", 2600, 400),
    ];
    assert_eq!(rows(&planned(&xml)), want);
    // The same next S with its @t=2200 spelled out is equal to the computed
    // start, so it is accepted and gives the same plan.
    let explicit = xml.replace(r#"<S ssp="1"/>"#, r#"<S t="2200" ssp="1"/>"#);
    assert_eq!(rows(&planned(&explicit)), want);
}

#[test]
fn ssp_negative_r_counts_the_sequences_that_start_before_the_next_t() {
    // A(800,k=2), B(400,k=1) from t=0: Sequences start at 0, 800, 1200,
    // 2000, 2400. r=-1 up to the next S@t=2400: the Sequences starting
    // before 2400 are 0, 800, 1200, 2000 (2+1+2+1 = 6 Partials); the next
    // S (d=100) is Partial 7.
    let xml = timeline(
        "PT20S",
        "$Time$_$SubNumber$.m4s",
        r#"<Pattern id="1"><P d="800" k="2"/><P d="400" k="1"/></Pattern><S t="0" ssp="1" r="-1"/><S t="2400" ssp="1"/>"#,
    );
    let got = rows(&planned(&xml));
    assert_eq!(got.len(), 8);
    assert_eq!(got[5], row("2000_0.m4s", 2000, 400));
    assert_eq!(got[6], row("2400_0.m4s", 2400, 400));
}

#[test]
fn huge_repeat_counts_are_bounded_before_any_work() {
    // P@r = 2^64 - 2: 2^64 - 1 Sequences of one tick in the Pattern, a span
    // of 2^64 - 1 ticks that still fits. S@r=0: only the first Sequence
    // (d=1, k=1) is addressed, 1 Partial.
    let xml = timeline(
        "PT20S",
        "$Time$_$SubNumber$.m4s",
        r#"<Pattern id="1"><P d="1" k="1" r="18446744073709551614"/></Pattern><S t="0" ssp="1"/>"#,
    );
    let plan = planned(&xml);
    assert_eq!(plan.len(), Some(1));
    // A second P of 2 ticks takes the span to 2^64 + 1 ticks, which no
    // `@timescale` tick count can hold: a typed overflow, not a wrap.
    let xml = timeline(
        "PT20S",
        "$Time$_$SubNumber$.m4s",
        r#"<Pattern id="1"><P d="1" k="1" r="18446744073709551614"/><P d="2" k="1"/></Pattern><S t="0" ssp="1"/>"#,
    );
    assert!(matches!(
        try_plan(&xml),
        Err(PlanError::Address(AddressError::Overflow))
    ));
    // S@r = 2^63 - 2: far past the caller's 1 000 000 bound.
    let xml = timeline(
        "PT20S",
        "$Time$_$SubNumber$.m4s",
        r#"<Pattern id="1"><P d="1" k="1"/></Pattern><S t="0" ssp="1" r="9223372036854775806"/>"#,
    );
    assert!(matches!(
        try_plan(&xml),
        Err(PlanError::Address(AddressError::TimelineTooLong { .. }))
    ));
    // A negative @r over an 11-day Period at 90 kHz with d=1: about 8.5e10
    // Sequences, again past the bound.
    let xml = mpd(
        "PT264H",
        r#"<SegmentTemplate timescale="90000" media="$Time$_$SubNumber$.m4s"><SegmentTimeline><Pattern id="1"><P d="1" k="1"/></Pattern><S t="0" ssp="1" r="-1"/></SegmentTimeline></SegmentTemplate>"#,
    );
    assert!(matches!(
        try_plan(&xml),
        Err(PlanError::Address(AddressError::TimelineTooLong { .. }))
    ));
    // A nested pattern: Pattern 2 repeats Pattern 1 (1 + 2 ticks) 10^12
    // times, which is never materialised.
    let xml = timeline(
        "PT20S",
        "$Time$_$SubNumber$.m4s",
        r#"<Pattern id="1"><P d="1" k="1"/><P d="2" k="1"/></Pattern><Pattern id="2"><P ssp="1" r="999999999999"/></Pattern><S t="0" ssp="2" r="3"/>"#,
    );
    // Sequences 1, 2, 1, 2 ticks: $Time$ 0, 1, 3, 4.
    let got: Vec<_> = planned(&xml).iter().map(|s| s.time_ticks).collect();
    assert_eq!(got, vec![0, 1, 3, 4]);
}

#[test]
fn partial_lookups_are_not_linear_in_the_sequence_ordinal() {
    // Pattern of 100 000 Sequences of d=2, k=2 (Partials of 1 tick); S@r
    // 199 999: 200 000 Sequences, 400 000 Partials. Partial i starts at
    // tick i: Sequence i/2 starts at 2*(i/2) and its Partial i%2 at
    // floor((i%2)*2/2) = i%2 after it.
    let xml = timeline(
        "PT400S",
        "$Time$_$SubNumber$.m4s",
        r#"<Pattern id="1"><P d="2" k="2" r="99999"/></Pattern><S t="0" ssp="1" r="199999"/>"#,
    );
    let plan = planned(&xml);
    assert_eq!(plan.len(), Some(400_000));
    for i in (0..400_000u64).step_by(997).chain([399_999]) {
        let s = plan.get(i).unwrap().unwrap();
        assert_eq!(s.time_ticks, i, "at {i}");
        assert_eq!(s.sequence_time_ticks, i / 2 * 2, "at {i}");
        assert_eq!(s.sub_number, i % 2, "at {i}");
    }
}

#[test]
fn index_at_or_before_on_a_sequence_pattern() {
    // A(800,k=2) at 0: Partials 0 (index 0) and 400 (index 1); B(400) at 800
    // (index 2). Time 900 is inside index 2; 799 inside index 1; 0 index 0.
    let xml = timeline(
        "PT20S",
        "$Time$_$SubNumber$.m4s",
        r#"<Pattern id="1"><P d="800" k="2"/><P d="400" k="1"/></Pattern><S t="0" ssp="1" r="1"/>"#,
    );
    let m = parse(&xml);
    let tl = m.periods[0].adaptation_sets[0]
        .segment
        .template
        .as_ref()
        .unwrap()
        .multi
        .timeline
        .clone()
        .unwrap();
    let idx = TimelineIndex::build(&tl, 1, None, 1_000).unwrap();
    assert_eq!(idx.index_at_or_before(0), Some(0));
    assert_eq!(idx.index_at_or_before(399), Some(0));
    assert_eq!(idx.index_at_or_before(400), Some(1));
    assert_eq!(idx.index_at_or_before(799), Some(1));
    assert_eq!(idx.index_at_or_before(900), Some(2));
    assert_eq!(idx.index_at_or_before(5000), Some(2));
}

#[test]
fn segment_list_k_signals_one_partial_per_segment_url() {
    // 5.3.9.7.1: "Segment list, where each Partial Segment is explicitly
    // signalled in the MPD by a SegmentURL element". @duration=9 is the
    // Sequence duration, k=2: SegmentURL i is Partial i%2 of Sequence i/2,
    // starting at 9*(i/2) + floor((i%2)*9/2): a 0 (4 ticks), b 4 (5), c 9
    // (4), d 13 (5). Each SegmentURL is its own Segment: numbers 1..4.
    let xml = mpd(
        "PT20S",
        r#"<SegmentList timescale="1000" duration="9" k="2"><Initialization sourceURL="init.mp4"/><SegmentURL media="a.m4s"/><SegmentURL media="b.m4s"/><SegmentURL media="c.m4s"/><SegmentURL media="d.m4s"/></SegmentList>"#,
    );
    let plan = planned(&xml);
    let got: Vec<_> = plan
        .iter()
        .map(|s| (s.reference, s.number, s.time_ticks, s.duration_ticks))
        .collect();
    assert_eq!(
        got,
        vec![
            ("a.m4s".to_owned(), 1, 0, 4),
            ("b.m4s".to_owned(), 2, 4, 5),
            ("c.m4s".to_owned(), 3, 9, 4),
            ("d.m4s".to_owned(), 4, 13, 5),
        ]
    );
}

#[test]
fn end_sub_number_does_not_apply_to_a_timeline() {
    // 5.3.9.7.2: @endSubNumber may be used "if the SegmentTemplate element
    // does not contain the SegmentTimeline". S d=2000 r=1 k=4: 2*4 = 8.
    let xml = mpd(
        "PT20S",
        r#"<SegmentTemplate timescale="1000" endSubNumber="1" media="$Time$_$SubNumber$.m4s"><SegmentTimeline><S t="0" d="2000" r="1" k="4"/></SegmentTimeline></SegmentTemplate>"#,
    );
    assert_eq!(planned(&xml).len(), Some(8));
}

#[test]
fn s_n_renumbers_the_partials_of_a_number_only_template() {
    // 5.3.9.7.1 NOTE 3: $Number$ alone counts Partials. First S: one
    // Sequence of k=2 -> Numbers 1, 2. Second S@n=10: its first Segment is
    // number 10 (Table 24 @n) -> 10, 11.
    let xml = timeline(
        "PT20S",
        "$Number$.m4s",
        r#"<S t="0" d="10" k="2"/><S n="10" d="10" k="2"/>"#,
    );
    let got: Vec<_> = planned(&xml).iter().map(|s| s.reference).collect();
    assert_eq!(got, vec!["1.m4s", "2.m4s", "10.m4s", "11.m4s"]);
}

#[test]
fn p_k_in_a_duration_pattern_makes_sequences() {
    // Table 25 P@k: a P entry with k=2 is a Segment Sequence of 2 Partials.
    // S@p=1 r=1: entries A(10, k=2) at 0 and B(6) at 10. A: Partials 0 and
    // 5 (5 ticks each); B: one Partial at 10 of 6 ticks.
    let xml = timeline(
        "PT20S",
        "$Time$_$SubNumber$.m4s",
        r#"<Pattern id="1"><P d="10" k="2"/><P d="6"/></Pattern><S t="0" p="1" r="1"/>"#,
    );
    assert_eq!(
        rows(&planned(&xml)),
        vec![
            row("0_0.m4s", 0, 5),
            row("0_1.m4s", 5, 5),
            row("10_0.m4s", 10, 6)
        ]
    );
}

#[test]
fn a_negative_r_cut_keeps_nominal_partials() {
    // S t=0 d=1000 k=4 r=-1 up to S@t=2600: Sequences at 0, 1000, 2000;
    // the last is cut at 2600. Its Partials keep the nominal starts
    // 2000 + floor(s*1000/4) = 2000, 2250, 2500, 2750; those before 2600
    // remain: 2000, 2250 (250 each) and 2500 (cut to 2600 - 2500 = 100).
    let xml = timeline(
        "PT20S",
        "$Time$_$SubNumber$.m4s",
        r#"<S t="0" d="1000" k="4" r="-1"/><S t="2600" d="1000" k="4"/>"#,
    );
    let got = rows(&planned(&xml));
    assert_eq!(got.len(), 4 + 4 + 3 + 4);
    assert_eq!(got[8], row("2000_0.m4s", 2000, 250));
    assert_eq!(got[9], row("2000_1.m4s", 2250, 250));
    assert_eq!(got[10], row("2000_2.m4s", 2500, 100));
    assert_eq!(got[11], row("2600_0.m4s", 2600, 250));
}

#[test]
fn a_partial_shorter_than_one_tick_is_refused() {
    // d=2 ticks, k=4: floor(s*2/4) gives starts 0, 0, 1, 1, so two Partials
    // would have no duration. The Representation is refused, never planned
    // with zero-length segments, and nothing divides by zero.
    let xml = mpd(
        "PT2S",
        r#"<SegmentTemplate timescale="1" duration="2" k="4" media="$Number$_$SubNumber$.m4s"/>"#,
    );
    assert!(matches!(
        try_plan(&xml),
        Err(PlanError::Address(AddressError::ZeroSegmentDuration))
    ));
}

/// Pattern 1 is `P d=1`; Pattern `j > 1` is `P ssp=j-1`; one `S p=j` per
/// Pattern in order, so each Pattern is built (and cached) before the next
/// one references it.
fn pattern_chain(len: u64) -> broadcast_dash::SegmentTimeline {
    let mut tl = broadcast_dash::SegmentTimeline::default();
    for id in 1..=len {
        let mut run = broadcast_dash::PatternRun::default();
        if id == 1 {
            run.d = Some(1);
        } else {
            run.ssp = Some(id - 1);
        }
        let mut pattern = broadcast_dash::Pattern::default();
        pattern.id = id;
        pattern.runs = vec![run];
        tl.patterns.push(pattern);
        let mut s = broadcast_dash::TimelineEntry::new(1);
        s.d = None;
        s.p = Some(id);
        tl.entries.push(s);
    }
    tl
}

#[test]
fn a_chain_of_pattern_references_is_refused_at_the_second_level() {
    // Table 25: P@ssp "shall not be present if the Pattern element is
    // referenced from another Pattern element". Pattern 2 references 1 (one
    // level, allowed); Pattern 3 references 2, which itself references 1:
    // two levels, refused with a typed error naming Pattern 3, however the
    // chain was reached (here through Pattern 2 already built for S p=2).
    assert!(TimelineIndex::build(&pattern_chain(2), 1, None, 1_000).is_ok());
    assert!(matches!(
        TimelineIndex::build(&pattern_chain(3), 1, None, 1_000),
        Err(AddressError::PatternCycle { id: 3, .. })
    ));
    // A chain long enough to exhaust the stack if it were nested is refused
    // the same way, at the same Pattern.
    assert!(matches!(
        TimelineIndex::build(&pattern_chain(50_000), 1, None, 1_000_000),
        Err(AddressError::PatternCycle { id: 3, .. })
    ));
}
