//! `InbandEventStream` carries `EventStreamType` (ISO/IEC 23009-1:2026 5.10.3,
//! Annex B): its `@timescale` and `@presentationTimeOffset` are fields, read
//! and written.

use broadcast_core::ParseWith;
use broadcast_dash::Mpd;

fn parse(xml: &str) -> Mpd {
    Mpd::parse_with(xml.as_bytes(), &crate::support::limits()).expect("the MPD parses")
}

const WITH_ATTRIBUTES: &str = r#"<MPD xmlns="urn:mpeg:dash:schema:mpd:2011" type="static" minBufferTime="PT1S"><Period id="0"><AdaptationSet mimeType="video/mp4"><InbandEventStream schemeIdUri="urn:x" value="v" timescale="1000" presentationTimeOffset="50"/><Representation id="r" bandwidth="1"><InbandEventStream schemeIdUri="urn:y" timescale="90000"/></Representation></AdaptationSet><Preselection id="p" preselectionComponents="1"><InbandEventStream schemeIdUri="urn:z" presentationTimeOffset="7"/></Preselection></Period></MPD>"#;

#[test]
fn inband_event_stream_timescale_and_presentation_time_offset_are_fields() {
    let mpd = parse(WITH_ATTRIBUTES);
    let set = &mpd.periods[0].adaptation_sets[0];
    let stream = &set.inband_event_streams[0];
    assert_eq!(stream.scheme_id_uri, "urn:x");
    assert_eq!(stream.timescale.map(|t| t.get()), Some(1000));
    assert_eq!(stream.presentation_time_offset, Some(50));
    let rep_stream = &set.representations[0].inband_event_streams[0];
    assert_eq!(rep_stream.timescale.map(|t| t.get()), Some(90000));
    assert_eq!(rep_stream.presentation_time_offset, None);
    let pre_stream = &mpd.periods[0].preselections[0].inband_event_streams[0];
    assert_eq!(pre_stream.timescale, None);
    assert_eq!(pre_stream.presentation_time_offset, Some(7));
}

#[test]
fn inband_event_stream_attributes_survive_read_and_write() {
    let mpd = parse(WITH_ATTRIBUTES);
    let xml = mpd.to_xml().expect("the model writes");
    for needle in [
        r#"timescale="1000""#,
        r#"presentationTimeOffset="50""#,
        r#"timescale="90000""#,
        r#"presentationTimeOffset="7""#,
    ] {
        assert!(xml.contains(needle), "missing {needle} in:\n{xml}");
    }
    let again = parse(&xml);
    assert_eq!(again, mpd);
    let set = &again.periods[0].adaptation_sets[0];
    assert_eq!(
        set.inband_event_streams[0].timescale.map(|t| t.get()),
        Some(1000)
    );
    assert_eq!(
        set.inband_event_streams[0].presentation_time_offset,
        Some(50)
    );
}

#[test]
fn an_inband_event_stream_without_timescale_writes_neither_attribute() {
    let xml = r#"<MPD xmlns="urn:mpeg:dash:schema:mpd:2011" type="static" minBufferTime="PT1S"><Period id="0"><AdaptationSet mimeType="video/mp4"><InbandEventStream schemeIdUri="urn:x"/></AdaptationSet></Period></MPD>"#;
    let mpd = parse(xml);
    let out = mpd.to_xml().expect("writes");
    assert!(
        out.contains("<InbandEventStream schemeIdUri=\"urn:x\"/>"),
        "{out}"
    );
    assert!(!out.contains("timescale"), "{out}");
    assert!(!out.contains("presentationTimeOffset"), "{out}");
    assert_eq!(parse(&out), mpd);
}

#[test]
fn a_viewpoint_and_an_unmodelled_attribute_are_reported_as_dropped() {
    let xml = r#"<MPD xmlns="urn:mpeg:dash:schema:mpd:2011" type="static" minBufferTime="PT1S"><Period id="0"><AdaptationSet mimeType="video/mp4" scanType="progressive"><Viewpoint schemeIdUri="urn:view" value="v"/></AdaptationSet></Period></MPD>"#;
    let (mpd, dropped) =
        Mpd::parse_with_dropped(xml.as_bytes(), &crate::support::limits()).expect("parses");
    let names: Vec<(String, Option<String>)> = dropped
        .iter()
        .map(|d| (d.element.clone(), d.attribute.clone()))
        .collect();
    assert!(
        names.contains(&("Viewpoint".to_string(), None)),
        "Viewpoint dropped: {names:?}"
    );
    assert!(
        names.contains(&("AdaptationSet".to_string(), Some("scanType".to_string()))),
        "scanType dropped: {names:?}"
    );
    assert!(mpd.periods[0].adaptation_sets.len() == 1);
}
