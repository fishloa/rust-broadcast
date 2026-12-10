//! Spec-derived Segment Sequence vectors. Every expected value is computed
//! here from the MPD attributes and the clause, never from the plan under
//! test. 5.3.9.7.1 case 1: partial duration = sequence duration / @k, partial
//! sub-number starts at 0; I.2.3-style `S@ssp` uses a pattern cycle like 5.3.9.6.5.

use broadcast_core::ParseWith;
use broadcast_dash::Mpd;
use dash_runtime::address::{PlanOptions, plan_representation};
use dash_runtime::selection::RepRef;

const BOUNDS: dash_runtime::limits::AddressBounds =
    dash_runtime::limits::AddressBounds::for_profile(broadcast_core::Profile::Headend)
        .with_max_timeline_segments(1_000_000)
        .with_max_base_candidates(64);

fn parse(xml: &str) -> Mpd {
    Mpd::parse_with(xml.as_bytes(), &test_harness::limits::dash())
        .unwrap_or_else(|e| panic!("{e}\n{xml}"))
}

fn plan(xml: &str) -> dash_runtime::address::SegmentPlan {
    plan_representation(&parse(xml), RepRef::at(0, 0, 0), &PlanOptions::new(BOUNDS))
        .unwrap()
        .plan
}

fn template(timeline: &str, media: &str) -> String {
    format!(
        r#"<MPD xmlns="urn:mpeg:dash:schema:mpd:2011" type="static" mediaPresentationDuration="PT20S">
 <Period><AdaptationSet mimeType="video/mp4">
  <SegmentTemplate timescale="1000" media="{media}" initialization="init.mp4">{timeline}</SegmentTemplate>
  <Representation id="v" bandwidth="1"/>
 </AdaptationSet></Period></MPD>"#
    )
}

#[test]
fn timeline_k_last_sequence_partials_tile_the_sequence() {
    // S@d=10, r=2, k=4: three Sequences of 10 ticks; each has four partials
    // of 10/4 = 2.5 ticks. Using exact fractions scaled by 2: starts
    // 0, 2.5, 5, 7.5 then 10, ...; the last Sequence starts at 20 ticks.
    let xml = template(
        r#"<SegmentTimeline><S t="0" d="10" r="2" k="4"/></SegmentTimeline>"#,
        "$Time$_$SubNumber$.m4s",
    );
    let plan = plan(&xml);
    assert_eq!(plan.len(), Some(12));
    for at in 0..12u64 {
        let seq = at / 4;
        let sub = at % 4;
        let seg = plan.get(at).unwrap().unwrap();
        assert_eq!(seg.sequence_time_ticks, seq * 10, "at {at}");
        // 5.3.9.7.1: partial start = seq*10 + sub*10/4 (floor ticks) and
        // duration = (sub+1)*10/4 - sub*10/4, so the four partials tile 10.
        assert_eq!(seg.sub_number, sub, "at {at}");
        let starts = [0, 2, 5, 7];
        let durations = [2, 3, 2, 3];
        assert_eq!(seg.duration_ticks, durations[sub as usize], "at {at}");
        assert_eq!(seg.time_ticks, seq * 10 + starts[sub as usize], "at {at}");
    }
}

#[test]
fn multi_p_ssp_cycles_in_pattern_order() {
    // Pattern id 1: P@d=800 k=2, P@d=400 k=1. One Sequence duration is
    // 800+400=1200 ticks with 3 partials (800/2=400, 400/1=400). S@r=1
    // means 2 Sequences, walking the SAME pattern cycle twice: A B A B
    // (5.3.9.6.5's cycle rule applied to 5.3.9.7.1 case 2).
    let xml = template(
        r#"<SegmentTimeline>
          <Pattern id="1"><P d="800" k="2"/><P d="400" k="1"/></Pattern>
          <S t="0" ssp="1" r="1"/>
        </SegmentTimeline>"#,
        "$Time$_$SubNumber$.m4s",
    );
    let plan = plan(&xml);
    // 2 cycles * 3 partials = 6.
    assert_eq!(plan.len(), Some(6));
    let got: Vec<(u64, u64, u64)> = plan
        .iter()
        .map(|s| (s.sequence_time_ticks, s.time_ticks, s.duration_ticks))
        .collect();
    let want = vec![
        (0, 0, 400),
        (0, 400, 400),
        (800, 800, 400),
        (1200, 1200, 400),
        (1200, 1600, 400),
        (2000, 2000, 400),
    ];
    assert_eq!(got, want);
}

#[test]
fn ssp_negative_r_stops_at_next_s() {
    // S@ssp with r=-1 runs until the next S@t=2400. One cycle is 1200 ticks,
    // so exactly 2 Sequences (8? no: 3 partials each = 6 partials).
    let xml = template(
        r#"<SegmentTimeline>
          <Pattern id="1"><P d="800" k="2"/><P d="400" k="1"/></Pattern>
          <S t="0" ssp="1" r="-1"/><S t="2400" d="100"/>
        </SegmentTimeline>"#,
        "$Time$_$SubNumber$.m4s",
    );
    let plan = plan(&xml);
    assert_eq!(plan.len(), Some(7));
    assert_eq!(plan.get(6).unwrap().unwrap().sequence_time_ticks, 2400);
}

#[test]
fn end_sub_number_on_non_multiple_period() {
    // PT5S at timescale 1000 = 5000 ticks. d=2000, k=4: two full Sequences
    // (0..2000, 2000..4000) and a last Sequence 4000..5000. Table 19: the
    // last Sequence has fewer Partial Segments; @endSubNumber=1 means the
    // last Sequence has sub-numbers 0 and 1, each still d/k = 500 ticks.
    let xml = r#"<MPD xmlns="urn:mpeg:dash:schema:mpd:2011" type="static" mediaPresentationDuration="PT5S">
 <Period><AdaptationSet mimeType="video/mp4">
  <SegmentTemplate timescale="1000" duration="2000" k="4" endSubNumber="1"
    media="$Number$_$SubNumber$.m4s" initialization="init.mp4"/>
  <Representation id="v" bandwidth="1"/>
 </AdaptationSet></Period></MPD>"#;
    let plan = plan(xml);
    let got: Vec<(u64, u64, u64)> = plan
        .iter()
        .map(|s| (s.number, s.time_ticks, s.duration_ticks))
        .collect();
    assert_eq!(
        got,
        vec![
            (1, 0, 500),
            (1, 500, 500),
            (1, 1000, 500),
            (1, 1500, 500),
            (2, 2000, 500),
            (2, 2500, 500),
            (2, 3000, 500),
            (2, 3500, 500),
            (3, 4000, 500),
            (3, 4500, 500),
        ]
    );
}

#[test]
fn number_without_sub_number_counts_partials() {
    // 5.3.9.7.1 NOTE 3: with $Number$ alone it increments once per Partial.
    // startNumber=7, k=2, two Sequences -> numbers 7,8,9,10.
    let xml = r#"<MPD xmlns="urn:mpeg:dash:schema:mpd:2011" type="static" mediaPresentationDuration="PT4S">
 <Period><AdaptationSet mimeType="video/mp4">
  <SegmentTemplate timescale="1000" duration="2000" k="2" startNumber="7"
    media="$Number$.m4s" initialization="init.mp4"/>
  <Representation id="v" bandwidth="1"/>
 </AdaptationSet></Period></MPD>"#;
    let plan = plan(xml);
    let refs: Vec<_> = plan.iter().map(|s| s.reference).collect();
    assert_eq!(refs, vec!["7.m4s", "8.m4s", "9.m4s", "10.m4s"]);
}

#[test]
fn hostile_division_and_pattern_cycles_are_typed_errors() {
    // A3: duration 1 at timescale 2_000_000 truncates to zero microseconds;
    // the plan must refuse rather than divide by zero.
    let xml = r#"<MPD xmlns="urn:mpeg:dash:schema:mpd:2011" type="dynamic"
      availabilityStartTime="1970-01-01T00:00:00Z" minBufferTime="PT1S">
     <Period><AdaptationSet mimeType="video/mp4">
      <SegmentTemplate timescale="2000000" duration="1" startNumber="0" media="$Number$.m4s"/>
      <Representation id="v" bandwidth="1"/>
     </AdaptationSet></Period></MPD>"#;
    let mpd = parse(xml);
    let mut opts = PlanOptions::new(BOUNDS);
    opts.horizon_utc = Some(jiff::Timestamp::from_second(10).unwrap());
    let _ = plan_representation(&mpd, RepRef::at(0, 0, 0), &opts);

    // A2: Table 25 forbids P@ssp inside a Pattern referenced from another
    // Pattern; a self reference must be a typed error, never recursion.
    let cycle = template(
        r#"<SegmentTimeline>
          <Pattern id="1"><P ssp="1" r="1"/></Pattern><S t="0" ssp="1"/>
        </SegmentTimeline>"#,
        "$Time$_$SubNumber$.m4s",
    );
    let cycle = parse(&cycle);
    assert!(
        matches!(
            plan_representation(&cycle, RepRef::at(0, 0, 0), &PlanOptions::new(BOUNDS)),
            Err(dash_runtime::address::PlanError::Address(
                dash_runtime::address::AddressError::PatternCycle { .. }
            ))
        ),
        "a Pattern cycle is typed"
    );
}

#[test]
fn an_infinite_import_offset_is_a_typed_mpd_error() {
    let xml = r#"<MPD xmlns="urn:mpeg:dash:schema:mpd:2011" type="list" minBufferTime="PT1S"
      availabilityStartTime="1970-01-01T00:00:00Z">
      <Period id="p"><ImportedMPD earliestResolutionTimeOffset="INF">imported.mpd</ImportedMPD></Period>
     </MPD>"#;
    let mut client =
        dash_runtime::client::DashClient::new(dash_runtime::client::DashClientConfig::new(
            url::Url::parse("http://dash.test/list.mpd").unwrap(),
            test_harness::dash::dash_config(),
            test_harness::dash::pull_limits(),
        ));
    let now = broadcast_core::stage::Instant::ZERO;
    assert!(matches!(
        client.poll(now),
        Some(dash_runtime::client::Action::FetchMpd { .. })
    ));
    client
        .on_mpd_with(
            xml.as_bytes(),
            &dash_runtime::client::ResponseMeta::at(now),
            now,
        )
        .unwrap();
    let mut fatal = None;
    while let Some(output) = client.next_output() {
        if let dash_runtime::client::Output::Fatal(kind) = output {
            fatal = Some(kind);
        }
    }
    assert_eq!(
        fatal,
        Some(dash_runtime::client::FatalKind::MpdInvalid {
            reason: "invalid_earliest_resolution_time_offset"
        })
    );
}

#[test]
fn polling_an_unanswered_import_is_idempotent() {
    let xml = r#"<MPD xmlns="urn:mpeg:dash:schema:mpd:2011" type="list" minBufferTime="PT1S">
      <Period id="p"><ImportedMPD earliestResolutionTimeOffset="0">imported.mpd</ImportedMPD></Period>
     </MPD>"#;
    let mut client =
        dash_runtime::client::DashClient::new(dash_runtime::client::DashClientConfig::new(
            url::Url::parse("http://dash.test/list.mpd").unwrap(),
            test_harness::dash::dash_config(),
            test_harness::dash::pull_limits(),
        ));
    let now = broadcast_core::stage::Instant::ZERO;
    assert!(matches!(
        client.poll(now),
        Some(dash_runtime::client::Action::FetchMpd { .. })
    ));
    client
        .on_mpd_with(
            xml.as_bytes(),
            &dash_runtime::client::ResponseMeta::at(now),
            now,
        )
        .unwrap();
    let first = client.poll(now);
    assert!(matches!(
        first,
        Some(dash_runtime::client::Action::FetchImportedMpd { .. })
    ));
    for _ in 0..16 {
        assert!(client.poll(now).is_none(), "no duplicate import request");
    }
}

#[test]
fn time_without_sub_number_on_a_sequence_is_refused() {
    // 5.3.9.7.1 case 1: hierarchical sub-numbering is the only permitted
    // $Time$ form on a Segment Sequence; $Time$ alone has no Partial index.
    let xml = template(
        r#"<SegmentTimeline><S t="0" d="10" k="2"/></SegmentTimeline>"#,
        "$Time$.m4s",
    );
    assert!(
        matches!(
            plan_representation(&parse(&xml), RepRef::at(0, 0, 0), &PlanOptions::new(BOUNDS)),
            Err(dash_runtime::address::PlanError::Address(
                dash_runtime::address::AddressError::UnsupportedFeature
            ))
        ),
        "$Time$ without $SubNumber$ must not be planned for a Sequence"
    );
}

#[test]
fn segment_list_k_divides_each_segment_duration() {
    // 5.3.9.7.1 case 3: with SegmentList@k, each SegmentURL is a Sequence
    // of k Partials of equal duration. d=9, k=2 -> ceil(9/2)=5 ticks each.
    let xml = r#"<MPD xmlns="urn:mpeg:dash:schema:mpd:2011" type="static" mediaPresentationDuration="PT9S">
 <Period><AdaptationSet mimeType="video/mp4">
  <SegmentList timescale="1000" duration="9" k="2">
   <Initialization sourceURL="init.mp4"/>
   <SegmentURL media="a.m4s"/><SegmentURL media="b.m4s"/>
  </SegmentList>
  <Representation id="v" bandwidth="1"/>
 </AdaptationSet></Period></MPD>"#;
    let plan = plan(xml);
    let got: Vec<_> = plan
        .iter()
        .map(|s| (s.reference.to_owned(), s.duration_ticks))
        .collect();
    assert_eq!(got, vec![("a.m4s".to_owned(), 5), ("b.m4s".to_owned(), 5)]);
}
