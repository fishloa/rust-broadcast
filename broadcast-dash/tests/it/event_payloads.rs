//! `Event` XML payloads of ISO/IEC 23009-1:2026: `InsertPresentation`
//! (5.16.3), `ReplacePresentation` (5.16.4, 5.16.5 Table 63), `SelectionInfo`
//! (Annex L.3.4) and the `SupVideoInfo` child of a supplementary video
//! descriptor (5.8.5.16), on the ISO Annex G example files, livesim2's
//! ReplacePresentation MPD and Shaka Player's alternate-MPD asset.

use std::time::Duration;

use broadcast_core::ParseWith;
use broadcast_dash::Mpd;
use broadcast_dash::model::*;

fn parse(bytes: &[u8]) -> Mpd {
    Mpd::parse_with(bytes, &crate::support::limits()).expect("parse")
}

fn round_trips(mpd: &Mpd) {
    let xml = mpd.to_xml().expect("write");
    assert_eq!(&parse(xml.as_bytes()), mpd, "{xml}");
}

fn only_event(mpd: &Mpd) -> &StreamEvent {
    &mpd.periods[0].event_streams[0].events[0]
}

fn replace(ev: &StreamEvent) -> &ReplacePresentation {
    match ev.payload.as_ref() {
        Some(EventPayload::ReplacePresentation(r)) => r,
        other => panic!("not a ReplacePresentation: {other:?}"),
    }
}

#[test]
fn iso_g23_preroll_replace_presentation_is_typed_and_round_trips() {
    let Some(bytes) =
        test_fixtures::require_bytes("dash/iso-23009-1-ed6-examples/example_G23.mpd", "iso_g23")
    else {
        return;
    };
    let mpd = parse(&bytes);
    let ev = only_event(&mpd);
    assert_eq!(ev.unsupported, None);
    assert_eq!(ev.id, Some(42));
    let r = replace(ev);
    assert_eq!(r.alternative.uri, "http://cdn1.example.com/preroll.mpd");
    assert_eq!(r.alternative.uri_attribute, UriAttribute::Uri);
    assert_eq!(r.alternative.max_duration, Some(1_350_000));
    assert_eq!(r.alternative.execute_once, Some(true));
    assert_eq!(r.clip, Some(false));
    assert_eq!(r.return_offset, None);
    assert_eq!(r.start_with_offset, None);
    round_trips(&mpd);
}

#[test]
fn iso_g29_1_replace_with_request_param_is_typed_and_round_trips() {
    let Some(bytes) = test_fixtures::require_bytes(
        "dash/iso-23009-1-ed6-examples/example_G29-1.mpd",
        "iso_g29_1",
    ) else {
        return;
    };
    let mpd = parse(&bytes);
    let es = &mpd.periods[0].event_streams[0];
    let r = replace(&es.events[0]);
    assert_eq!(r.alternative.uri, "http://cdn1.example.com/ad1.mpd?dur=15");
    assert_eq!(r.alternative.earliest_resolution_time_offset, Some(378_000));
    assert_eq!(r.alternative.no_jump, Some(2));
    assert_eq!(r.clip, Some(true));
    assert_eq!(
        es.request_params[0].include_in_requests.as_deref(),
        Some("altmpd")
    );
    round_trips(&mpd);
}

#[test]
fn livesim2_replace_presentation_is_typed_and_round_trips() {
    let Some(bytes) = test_fixtures::require_bytes(
        "dash/alt-mpd/livesim2-sgai_30_15-replace.mpd",
        "livesim2_replace",
    ) else {
        return;
    };
    let mpd = parse(&bytes);
    let r = replace(only_event(&mpd));
    assert_eq!(
        r.alternative.uri,
        "https://livesim2.dashif.org/sgai/ads?break=1&dur=15"
    );
    assert_eq!(
        r.alternative.earliest_resolution_time_offset,
        Some(5_400_000)
    );
    round_trips(&mpd);
}

#[test]
fn shaka_url_attribute_is_read_as_uri_and_kept_for_the_writer() {
    let Some(bytes) =
        test_fixtures::require_bytes("dash/alt-mpd/shaka-dash-mpd-alternate.mpd", "shaka_url")
    else {
        return;
    };
    let mpd = parse(&bytes);
    let ev = &mpd.periods[1].event_streams[0].events[0];
    let r = replace(ev);
    assert_eq!(
        r.alternative.uri,
        "/base/test/test/assets/dash-multi-codec/dash.mpd"
    );
    assert_eq!(r.alternative.uri_attribute, UriAttribute::Url);
    let xml = mpd.to_xml().unwrap();
    assert!(xml.contains("<ReplacePresentation url="), "{xml}");
    round_trips(&mpd);
}

#[test]
fn a_replace_presentation_without_uri_or_url_is_kept_invalid_and_refused_on_write() {
    let xml = br#"<MPD xmlns="urn:mpeg:dash:schema:mpd:2011" type="static" minBufferTime="PT1S"><Period id="0"><EventStream schemeIdUri="urn:mpeg:dash:event:alternativeMPD:replace:2025"><Event id="1"><ReplacePresentation clip="true"/></Event></EventStream></Period></MPD>"#;
    let mpd = parse(xml);
    assert_eq!(
        only_event(&mpd).unsupported,
        Some(broadcast_dash::Unsupported::EventPayloadInvalid)
    );
    assert!(mpd.to_xml().is_err());
}

/// Hand-built from 5.16.3 Table 60 and 5.16.5 Table 63: no public MPD
/// carries an `InsertPresentation`.
#[test]
fn hand_built_insert_presentation_with_every_attribute_round_trips() {
    let xml = br#"<MPD xmlns="urn:mpeg:dash:schema:mpd:2011" type="static" minBufferTime="PT1S" mediaPresentationDuration="PT60S"><Period id="0"><EventStream schemeIdUri="urn:mpeg:dash:event:alternativeMPD:insert:2025" timescale="1000"><Event presentationTime="10000" duration="5000" id="7"><InsertPresentation uri="https://ads.example/a.mpd#t=2" earliestResolutionTimeOffset="4000" serviceDescriptionId="3" maxDuration="15000" executeOnce="true" noJump="1" skipAfter="PT5S"><SupplementalProperty schemeIdUri="urn:x" value="y"/></InsertPresentation></Event></EventStream></Period></MPD>"#;
    let mpd = parse(xml);
    let ev = only_event(&mpd);
    let Some(EventPayload::InsertPresentation(a)) = &ev.payload else {
        panic!("{:?}", ev.payload)
    };
    assert_eq!(a.uri, "https://ads.example/a.mpd#t=2");
    assert_eq!(a.earliest_resolution_time_offset, Some(4000));
    assert_eq!(a.service_description_id, Some(3));
    assert_eq!(a.max_duration, Some(15_000));
    assert_eq!(a.execute_once, Some(true));
    assert_eq!(a.no_jump, Some(1));
    assert_eq!(a.skip_after, Some(Duration::from_secs(5)));
    assert_eq!(a.supplemental_properties[0].scheme_id_uri, "urn:x");
    round_trips(&mpd);
}

#[test]
fn hand_built_replace_presentation_return_offset_and_start_with_offset_round_trip() {
    let xml = br#"<MPD xmlns="urn:mpeg:dash:schema:mpd:2011" type="static" minBufferTime="PT1S" mediaPresentationDuration="PT60S"><Period id="0"><EventStream schemeIdUri="urn:mpeg:dash:event:alternativeMPD:replace:2025" timescale="1000"><Event presentationTime="10000" duration="5000" id="7" status="update"><ReplacePresentation uri="a.mpd" maxDuration="8000" returnOffset="9000" clip="true" startWithOffset="true"/></Event></EventStream></Period></MPD>"#;
    let mpd = parse(xml);
    let r = replace(only_event(&mpd));
    assert_eq!(r.return_offset, Some(9000));
    assert_eq!(r.start_with_offset, Some(true));
    assert_eq!(only_event(&mpd).status, Some(EventStatus::Update));
    round_trips(&mpd);
}

#[test]
fn iso_g24_selection_info_is_typed_and_round_trips() {
    let Some(fragment) =
        test_fixtures::require_bytes("dash/iso-23009-1-ed6-examples/example_G24.xml", "iso_g24")
    else {
        return;
    };
    let fragment = String::from_utf8(fragment).unwrap();
    let doc = format!(
        r#"<MPD xmlns="urn:mpeg:dash:schema:mpd:2011" type="static" minBufferTime="PT1S" mediaPresentationDuration="PT600S"><Period id="1" duration="PT600S">{fragment}</Period></MPD>"#
    );
    let mpd = parse(doc.as_bytes());
    let es = &mpd.periods[0].event_streams[0];
    assert_eq!(es.scheme_id_uri, "urn:mpeg:dash:nonlinearplayback:2020");
    let Some(EventPayload::SelectionInfo(s)) = &es.events[0].payload else {
        panic!("{:?}", es.events[0].payload)
    };
    assert_eq!(
        s.selection_info.as_deref(),
        Some("What would you like to happen next?")
    );
    assert_eq!(s.contact_url, "http://cdn.com/content_xyz/");
    let params: Vec<_> = s.selections.iter().map(|x| x.parameter.as_str()).collect();
    assert_eq!(params, ["1", "2", "3"]);
    assert_eq!(s.selections[1].data.as_deref(), Some("Bill kisses Alice"));
    assert_eq!(s.selections[0].data_encoding, None);
    round_trips(&mpd);
}

#[test]
fn a_base64_selection_keeps_its_encoding() {
    let xml = br#"<MPD xmlns="urn:mpeg:dash:schema:mpd:2011" type="static" minBufferTime="PT1S"><Period id="0"><EventStream schemeIdUri="urn:mpeg:dash:nonlinearplayback:2020"><Event><SelectionInfo contactURL="http://c/"><Selection parameter="a" dataEncoding="base64" data="aGk="/></SelectionInfo></Event></EventStream></Period></MPD>"#;
    let mpd = parse(xml);
    let Some(EventPayload::SelectionInfo(s)) = &only_event(&mpd).payload else {
        panic!()
    };
    assert_eq!(s.selections[0].data_encoding, Some(ContentEncoding::Base64));
    round_trips(&mpd);
}

#[test]
fn a_foreign_namespace_payload_is_still_refused_on_write() {
    let xml = br#"<MPD xmlns="urn:mpeg:dash:schema:mpd:2011" xmlns:s="urn:scte:scte35:2013:xml" type="static" minBufferTime="PT1S"><Period id="0"><EventStream schemeIdUri="urn:e"><Event><s:Signal/></Event></EventStream></Period></MPD>"#;
    let mpd = parse(xml);
    assert_eq!(
        only_event(&mpd).unsupported,
        Some(broadcast_dash::Unsupported::EventXmlPayload)
    );
    assert!(mpd.to_xml().is_err());
}

/// Hand-built from 5.8.5.16 (its VVC example, `processingInfo="1 11"`): no
/// public MPD carries a supplementary video descriptor.
#[test]
fn hand_built_supplementary_video_descriptor_round_trips() {
    let xml = br#"<MPD xmlns="urn:mpeg:dash:schema:mpd:2011" type="static" minBufferTime="PT1S" mediaPresentationDuration="PT10S"><Period id="0"><AdaptationSet id="1" mimeType="video/mp4"><Representation id="m" bandwidth="1" codecs="vvc1"/></AdaptationSet><AdaptationSet id="2" mimeType="video/mp4"><Representation id="s" bandwidth="1" codecs="vvc1"/></AdaptationSet><Preselection id="9" preselectionComponents="1 2"><SupplementalProperty schemeIdUri="urn:mpeg:dash:supv:2022"><SupVideoInfo processingInfo="1 11"/></SupplementalProperty></Preselection></Period></MPD>"#;
    let mpd = parse(xml);
    let d = &mpd.periods[0].preselections[0].supplemental_properties[0];
    assert_eq!(
        d.sup_video_info
            .as_ref()
            .and_then(|s| s.processing_info.as_deref()),
        Some("1 11")
    );
    round_trips(&mpd);
}

/// One malformed Event body must not refuse the whole MPD (a live refresh
/// would fail for good): the Event is kept, its payload marked unsupported.
#[test]
fn a_malformed_event_payload_is_kept_as_unsupported_not_refused() {
    for body in [
        "<ReplacePresentation/>",
        "<ReplacePresentation uri=\"a.mpd\" noJump=\"x\"/>",
        "<SelectionInfo contactURL=\"http://c/\"><Selection parameter=\"a\" dataEncoding=\"hex\"/></SelectionInfo>",
        "<SelectionInfo><Selection parameter=\"a\"/></SelectionInfo>",
    ] {
        let xml = format!(
            "<MPD xmlns=\"urn:mpeg:dash:schema:mpd:2011\" type=\"static\" minBufferTime=\"PT1S\"><Period id=\"0\"><EventStream schemeIdUri=\"urn:example:other\"><Event id=\"1\">{body}</Event></EventStream></Period></MPD>"
        );
        let mpd = Mpd::parse_with(xml.as_bytes(), &crate::support::limits())
            .unwrap_or_else(|e| panic!("{body}: {e}"));
        let ev = only_event(&mpd);
        assert_eq!(ev.payload, None, "{body}");
        assert_eq!(
            ev.unsupported,
            Some(broadcast_dash::Unsupported::EventPayloadInvalid),
            "{body}"
        );
    }
}

/// `DescriptorType` children are `##other` only, so a schema-valid MPD
/// carries `SupVideoInfo` in another namespace; it is read by local name.
#[test]
fn sup_video_info_is_read_in_any_namespace() {
    let xml = br#"<MPD xmlns="urn:mpeg:dash:schema:mpd:2011" xmlns:x="urn:example:x" type="static" minBufferTime="PT1S"><Period id="0"><AdaptationSet id="1" mimeType="video/mp4"><Representation id="m" bandwidth="1"/></AdaptationSet><Preselection id="9" preselectionComponents="1"><SupplementalProperty schemeIdUri="urn:mpeg:dash:supv:2022"><x:SupVideoInfo processingInfo="1 3"/></SupplementalProperty></Preselection></Period></MPD>"#;
    let mpd = parse(xml);
    let d = &mpd.periods[0].preselections[0].supplemental_properties[0];
    assert_eq!(
        d.sup_video_info
            .as_ref()
            .and_then(|s| s.processing_info.as_deref()),
        Some("1 3")
    );
}
