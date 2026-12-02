//! Sixth-edition syntax (ISO/IEC 23009-1:2026), read and written back:
//! `private/specs-verified/dash/23009-1-2026/` clauses 5.3.2.2 (`Period@minBufferTime`),
//! 5.3.5.7 (`SegmentSequenceProperties`), 5.3.9.2 (`@k`, `@tolerance`, `@endSubNumber`)
//! and 5.3.9.6 (`Pattern`, `S@p`, `S@pE`, `S@ssp`).

use broadcast_core::ParseWith;
use broadcast_dash::Mpd;
use broadcast_dash::error::Unsupported;
use std::time::Duration;

const NS: &str = "urn:mpeg:dash:schema:mpd:2011";

fn parse(xml: &str) -> Mpd {
    Mpd::parse_with(xml.as_bytes(), &crate::support::limits())
        .unwrap_or_else(|e| panic!("{e}\n{xml}"))
}

fn round_trip(xml: &str) -> (Mpd, Mpd) {
    let mpd = parse(xml);
    let again = parse(&mpd.to_xml().expect("the model writes"));
    (mpd, again)
}

#[test]
fn a_period_min_buffer_time_is_read_and_written_back() {
    let xml =
        format!(r#"<MPD xmlns="{NS}" minBufferTime="PT2S"><Period minBufferTime="PT4S"/></MPD>"#);
    let (mpd, again) = round_trip(&xml);
    assert_eq!(mpd.periods[0].min_buffer_time, Some(Duration::from_secs(4)));
    assert_eq!(again, mpd);
}

#[test]
fn segment_sequence_properties_are_read_with_their_defaults_and_written_back() {
    let xml = format!(
        r#"<MPD xmlns="{NS}"><Period><AdaptationSet mimeType="video/mp4">
        <SegmentSequenceProperties/>
        <SegmentSequenceProperties cadence="16" sapType="1" event="false" alignment="a b"/>
        <Representation id="r" bandwidth="1"><SegmentSequenceProperties cadence="4"/></Representation>
        </AdaptationSet></Period></MPD>"#
    );
    let (mpd, again) = round_trip(&xml);
    let set = &mpd.periods[0].adaptation_sets[0];
    let first = &set.segment_sequence_properties[0];
    assert_eq!((first.cadence, first.sap_type, first.event), (1, 0, true));
    assert!(first.alignment.is_empty());
    let second = &set.segment_sequence_properties[1];
    assert_eq!(
        (second.cadence, second.sap_type, second.event),
        (16, 1, false)
    );
    assert_eq!(second.alignment, ["a", "b"]);
    assert_eq!(
        set.representations[0].segment_sequence_properties[0].cadence,
        4
    );
    assert_eq!(again, mpd);
}

#[test]
fn a_zero_cadence_is_an_invalid_value() {
    let xml = format!(
        r#"<MPD xmlns="{NS}"><Period><AdaptationSet><SegmentSequenceProperties cadence="0"/></AdaptationSet></Period></MPD>"#
    );
    assert!(Mpd::parse_with(xml.as_bytes(), &crate::support::limits()).is_err());
}

#[test]
fn a_preselection_with_segment_sequence_properties_is_no_longer_refused() {
    let xml = format!(
        r#"<MPD xmlns="{NS}"><Period><Preselection id="1" preselectionComponents="a b"><SegmentSequenceProperties sapType="2"/></Preselection></Period></MPD>"#
    );
    let (mpd, again) = round_trip(&xml);
    let p = &mpd.periods[0].preselections[0];
    assert_eq!(p.unsupported, None);
    assert_eq!(p.segment_sequence_properties[0].sap_type, 2);
    assert_eq!(again, mpd);
}

#[test]
fn k_tolerance_and_end_sub_number_are_kept_on_template_and_list() {
    let xml = format!(
        r#"<MPD xmlns="{NS}"><Period><AdaptationSet><Representation id="r" bandwidth="1">
        <SegmentTemplate media="m$Number$" duration="90" k="3" tolerance="25.5" endSubNumber="7" endNumber="9"/>
        </Representation></AdaptationSet></Period></MPD>"#
    );
    let (mpd, again) = round_trip(&xml);
    let t = mpd.periods[0].adaptation_sets[0].representations[0]
        .segment
        .template
        .as_ref()
        .expect("template");
    assert_eq!(t.multi.k, Some(3));
    assert_eq!(t.multi.tolerance, Some(25.5));
    assert_eq!(t.multi.end_sub_number, Some(7));
    assert_eq!(again, mpd);
}

const PATTERN_TIMELINE: &str = r#"<SegmentTemplate media="m$Time$" timescale="90000"><SegmentTimeline>
    <Pattern id="1"><P d="176640"/><P d="180480" r="10"/></Pattern>
    <S t="100" r="164" p="1" pE="3"/></SegmentTimeline></SegmentTemplate>"#;

#[test]
fn a_duration_pattern_and_an_s_without_d_are_read_and_written_back() {
    let xml = format!(
        r#"<MPD xmlns="{NS}"><Period><AdaptationSet><Representation id="r" bandwidth="1">{PATTERN_TIMELINE}</Representation></AdaptationSet></Period></MPD>"#
    );
    let (mpd, again) = round_trip(&xml);
    let tl = mpd.periods[0].adaptation_sets[0].representations[0]
        .segment
        .template
        .as_ref()
        .and_then(|t| t.multi.timeline.as_ref())
        .expect("timeline");
    assert_eq!(tl.patterns.len(), 1);
    assert_eq!((tl.patterns[0].id, tl.patterns[0].runs.len()), (1, 2));
    assert_eq!(tl.patterns[0].runs[1].r, 10);
    let s = &tl.entries[0];
    assert_eq!((s.d, s.p, s.p_e, s.r), (None, Some(1), Some(3), 164));
    assert_eq!(tl.unsupported, None);
    assert_eq!(again, mpd);
}

#[test]
fn an_s_with_neither_d_nor_a_pattern_reference_is_invalid_and_p_with_d_is_ambiguous() {
    for s in [r#"<S t="0"/>"#, r#"<S d="5" p="1"/>"#] {
        let xml = format!(
            r#"<MPD xmlns="{NS}"><Period><AdaptationSet><Representation id="r" bandwidth="1"><SegmentTemplate media="m$Time$"><SegmentTimeline>{s}</SegmentTimeline></SegmentTemplate></Representation></AdaptationSet></Period></MPD>"#
        );
        assert!(
            Mpd::parse_with(xml.as_bytes(), &crate::support::limits()).is_err(),
            "{s}"
        );
    }
}

#[test]
fn segment_sequence_signalling_in_a_timeline_stays_a_typed_refusal() {
    for s in [
        r#"<S d="5" k="4"/>"#,
        r#"<S p="1" ssp="1"/>"#,
        r#"<Pattern id="1"><P d="5" k="4"/></Pattern><S d="5"/>"#,
    ] {
        let xml = format!(
            r#"<MPD xmlns="{NS}"><Period><AdaptationSet><Representation id="r" bandwidth="1"><SegmentTemplate media="m$Time$"><SegmentTimeline>{s}</SegmentTimeline></SegmentTemplate></Representation></AdaptationSet></Period></MPD>"#
        );
        let mpd = parse(&xml);
        let tl = mpd.periods[0].adaptation_sets[0].representations[0]
            .segment
            .template
            .as_ref()
            .and_then(|t| t.multi.timeline.as_ref())
            .expect("timeline");
        assert_eq!(tl.unsupported, Some(Unsupported::SegmentSequence), "{s}");
    }
}

#[test]
fn request_param_is_read_on_every_level_the_schema_allows_and_written_back() {
    let xml = format!(
        r#"<MPD xmlns="{NS}" xmlns:up="urn:mpeg:dash:schema:urlparam:2016">
        <RequestParam queryTemplate="$uuid$" includeInRequests="mpd segment"/>
        <Period><RequestParam queryString="p=1"/>
          <AdaptationSet mimeType="video/mp4"><RequestParam headerParamSource="segment" queryTemplate="$header:x$"/>
            <Representation id="r" bandwidth="1"><RequestParam sameOriginOnly="true" header="X-Token"/></Representation>
          </AdaptationSet></Period></MPD>"#
    );
    let (mpd, again) = round_trip(&xml);
    assert_eq!(mpd.request_params.len(), 1);
    assert_eq!(
        mpd.request_params[0].include_in_requests.as_deref(),
        Some("mpd segment")
    );
    let period = &mpd.periods[0];
    assert_eq!(period.request_params.len(), 1);
    let set = &period.adaptation_sets[0];
    assert_eq!(
        set.request_params[0].header_param_source.as_deref(),
        Some("segment")
    );
    let rep = &set.representations[0];
    assert_eq!(rep.request_params[0].same_origin_only, Some(true));
    assert_eq!(rep.request_params[0].header.as_deref(), Some("X-Token"));
    assert_eq!(again, mpd);
}

#[test]
fn a_location_keeps_its_service_location_label() {
    let xml = format!(
        r#"<MPD xmlns="{NS}"><Location serviceLocation="cdn-a">http://a.example/m.mpd</Location><Location>http://b.example/m.mpd</Location><Period/></MPD>"#
    );
    let (mpd, again) = round_trip(&xml);
    assert_eq!(mpd.locations[0].url, "http://a.example/m.mpd");
    assert_eq!(mpd.locations[0].service_location.as_deref(), Some("cdn-a"));
    assert_eq!(mpd.locations[1].service_location, None);
    assert_eq!(again, mpd);
}

#[test]
fn a_base_url_keeps_byte_range_and_range_access() {
    let xml = format!(
        r#"<MPD xmlns="{NS}"><BaseURL byteRange="bytes=$first$-$last$" rangeAccess="true">http://a.example/</BaseURL><Period/></MPD>"#
    );
    let (mpd, again) = round_trip(&xml);
    assert_eq!(
        mpd.base_urls[0].byte_range.as_deref(),
        Some("bytes=$first$-$last$")
    );
    assert_eq!(mpd.base_urls[0].range_access, Some(true));
    assert_eq!(again, mpd);
}
