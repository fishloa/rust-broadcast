//! Annex I parameter processing (ISO/IEC 23009-1 Annex I.2-I.4).

use crate::common;
use broadcast_core::ParseWith;
use broadcast_dash::Mpd;
use dash_runtime::client::{Action, DashClient, ResponseMeta};

const LIMITS: fn() -> broadcast_dash::limits::Limits = test_harness::limits::dash;

fn parse(xml: &str) -> Mpd {
    Mpd::parse_with(xml.as_bytes(), &LIMITS()).unwrap_or_else(|e| panic!("{e}\n{xml}"))
}

fn query(mpd: &Mpd, url_query: Option<&str>) -> dash_runtime::mpd::urls::RequestParams {
    let period = &mpd.periods[0];
    let set = &period.adaptation_sets[0];
    let rep = &set.representations[0];
    dash_runtime::mpd::urls::request_params(mpd, period, set, rep, url_query).unwrap()
}

#[test]
fn livesim2_urlqueryinfo_copies_the_mpd_query_into_segment_requests() {
    let rel = "dash/url-params/urlparam-2014-urlqueryinfo/Manifest.mpd";
    let loaded = common::load_any(rel).expect("private fixture");
    let mpd_bytes = std::fs::read(
        test_fixtures::require(rel, "dash url params").expect("private fixture path"),
    )
    .expect("MPD bytes");
    let doc = url::Url::parse(
        "http://dash.test/dash/url-params/urlparam-2014-urlqueryinfo/Manifest.mpd?foo=bar&tok=1",
    )
    .unwrap();
    let mut client = DashClient::new(dash_runtime::client::DashClientConfig::new(
        doc,
        test_harness::dash::dash_config(),
        test_harness::dash::pull_limits(),
    ));
    let first = broadcast_core::stage::Instant::from_micros(5_000_000);
    client.set_wall_clock(jiff::Timestamp::from_second(1_796_906_824).unwrap(), first);
    let mut requested = Vec::new();
    for round in 0..8 {
        let now = broadcast_core::stage::Instant::from_micros(5_000_000 + round * 1_000_000);
        while let Some(action) = client.poll(now) {
            match action {
                Action::FetchMpd { .. } => {
                    client
                        .on_mpd_with(&mpd_bytes, &ResponseMeta::at(now), now)
                        .unwrap();
                }
                Action::FetchUtcTiming { id, .. } => client
                    .on_utc_failure(id, broadcast_net::failures::Failure::Status(404), now)
                    .unwrap(),
                Action::FetchInit { id, url, .. } | Action::FetchSegment { id, url, .. } => {
                    if matches!(id, dash_runtime::client::ResourceId::Segment { .. }) {
                        requested.push(url.as_str().to_owned());
                    }
                    let root = loaded.url.to_file_path().unwrap();
                    let tail = url
                        .path()
                        .rsplit_once("/url-params/urlparam-2014-urlqueryinfo/")
                        .unwrap()
                        .1;
                    let bytes =
                        std::fs::read(root.parent().unwrap().join(tail)).unwrap_or_default();
                    match id {
                        dash_runtime::client::ResourceId::Init { .. } => {
                            if let Err(error) = client.on_init(id, &bytes, now) {
                                let _ = client.on_failure(
                                    id,
                                    broadcast_net::failures::Failure::Status(404),
                                    now,
                                );
                                let _ = error;
                            }
                        }
                        dash_runtime::client::ResourceId::Segment { .. } => {
                            if let Err(error) = client.on_segment(id, &bytes, now) {
                                let _ = client.on_failure(
                                    id,
                                    broadcast_net::failures::Failure::Status(404),
                                    now,
                                );
                                let _ = error;
                            }
                        }
                        _ => {}
                    }
                }
                _ => {}
            }
        }
        while let Some(_output) = client.next_output() {}
        if requested.len() >= 2 {
            // A4: the removed build-time number heuristic no longer invents
            // wall-clock numbers. Only the Annex I query is asserted here;
            // a host needing livesim2's $Number$ values supplies its own base
            // through PlanOptions::with_number_base.
            assert!(
                requested
                    .iter()
                    .filter(|u| u.contains("/V300/"))
                    .all(|u| u.ends_with("?foo=bar&tok=1")),
                "{requested:?}"
            );
            return;
        }
    }
    panic!("no matching segment requests: {requested:?}");
}

const EXTENDED: &str = r#"<MPD xmlns="urn:mpeg:dash:schema:mpd:2011" xmlns:up="urn:mpeg:dash:schema:urlparam:2016"
 type="static" mediaPresentationDuration="PT4S">
 <EssentialProperty schemeIdUri="urn:mpeg:dash:urlparam:2025"/>
 <Period><AdaptationSet mimeType="video/mp4">
  <EssentialProperty schemeIdUri="urn:mpeg:dash:urlparam:2016" includeInRequests="segment init">
   <up:ExtUrlQueryInfo queryTemplate="tok=$query:token$&amp;v=1" useMPDUrlQuery="true" sameOriginOnly="true"/>
   <up:ExtHttpHeaderInfo queryString="h=secret" queryTemplate="$querypart$" header="MPEG-DASH-Param"/>
  </EssentialProperty>
  <SegmentTemplate timescale="1000" duration="2000" media="$Number$.m4s" initialization="init.mp4"/>
  <Representation id="v" bandwidth="1"/>
 </AdaptationSet></Period></MPD>"#;

#[test]
fn extended_query_template_selects_parameters_and_writes_headers() {
    let params = query(&parse(EXTENDED), Some("token=abc&other=x"));
    assert_eq!(params.query(), Some("tok=abc&v=1".to_owned()));
    assert_eq!(
        params.headers(),
        vec![("MPEG-DASH-Param".to_owned(), "h=secret".to_owned())]
    );
    assert!(params.includes("segment"));
    assert!(!params.includes("mpd"));
}

#[test]
fn same_origin_only_drops_parameters_sent_to_another_origin() {
    let params = query(&parse(EXTENDED), Some("token=abc"));
    let mpd = url::Url::parse("https://origin.test/a/manifest.mpd").unwrap();
    let same = url::Url::parse("https://origin.test/a/seg.m4s").unwrap();
    let other = url::Url::parse("https://cdn.test/a/seg.m4s").unwrap();
    assert_eq!(params.for_origin(&same, &mpd), params);
    let filtered = params.for_origin(&other, &mpd);
    assert_eq!(filtered.query(), None);
    assert_eq!(
        filtered.headers(),
        vec![("MPEG-DASH-Param".to_owned(), "h=secret".to_owned())]
    );
}

#[test]
fn urlparam_2025_without_the_essential_property_drops_the_representation() {
    let xml = EXTENDED
        .replace(
            r#"<EssentialProperty schemeIdUri="urn:mpeg:dash:urlparam:2025"/>"#,
            "",
        )
        .replace(
            "<Representation",
            r#"<RequestParam queryString="x=1"/><Representation"#,
        );
    let mpd = parse(&xml);
    let selection =
        dash_runtime::selection::select(&mpd, 0, &broadcast_net::abr::Policy::default(), None);
    assert!(
        selection.variants.is_empty(),
        "the 2025 scheme must be announced as essential"
    );
    assert!(
        selection
            .dropped
            .iter()
            .any(|d| { d.reason == dash_runtime::selection::DropReason::InvalidSegmentInfo })
    );

    let announced = parse(&EXTENDED.replace(
        "<Representation",
        r#"<RequestParam queryString="x=1"/><Representation"#,
    ));
    let selection = dash_runtime::selection::select(
        &announced,
        0,
        &broadcast_net::abr::Policy::default(),
        None,
    );
    assert_eq!(selection.variants.len(), 1);
}

#[test]
fn segment_actions_carry_annex_i_header_parameters() {
    let mut client = DashClient::new(dash_runtime::client::DashClientConfig::new(
        url::Url::parse("http://dash.test/manifest.mpd?token=abc").unwrap(),
        test_harness::dash::dash_config(),
        test_harness::dash::pull_limits(),
    ));
    let now = broadcast_core::stage::Instant::ZERO;
    assert!(matches!(client.poll(now), Some(Action::FetchMpd { .. })));
    client
        .on_mpd_with(EXTENDED.as_bytes(), &ResponseMeta::at(now), now)
        .unwrap();
    let mut seen = false;
    for _ in 0..16 {
        while let Some(action) = client.poll(now) {
            if matches!(action, Action::FetchSegment { .. }) {
                assert_eq!(
                    action.headers(),
                    &[("MPEG-DASH-Param".to_owned(), "h=secret".to_owned())]
                );
                seen = true;
            }
        }
        while client.next_output().is_some() {}
        if seen {
            return;
        }
    }
    assert!(seen, "no segment action emitted");
}

const MULTI_PARAM: &str = r#"<MPD xmlns="urn:mpeg:dash:schema:mpd:2011" xmlns:up="urn:mpeg:dash:schema:urlparam:2016"
 type="static" mediaPresentationDuration="PT4S">
 <EssentialProperty schemeIdUri="urn:mpeg:dash:urlparam:2025"/>
 <RequestParam queryString="m=1" includeInRequests="segment"/>
 <Period><AdaptationSet mimeType="video/mp4">
  <RequestParam queryString="s=abc" queryTemplate="$querypart$" includeInRequests="segment"/>
  <RequestParam queryString="i=2" includeInRequests="init"/>
  <SegmentTemplate timescale="1000" duration="2000" media="$Number$.m4s" initialization="init.mp4"/>
  <Representation id="v" bandwidth="1"/>
 </AdaptationSet></Period></MPD>"#;

#[test]
fn annex_i_parameters_are_scoped_per_element() {
    // I.3.4.3: MPD-level first, then Period, AdaptationSet, Representation.
    // I.3.2: @includeInRequests is per element, `segment` default, `*` all.
    let mpd = parse(MULTI_PARAM);
    let params = query(&mpd, Some("token=abc"));
    let target = url::Url::parse("http://origin.test/a/seg.m4s").unwrap();
    let document = url::Url::parse("http://origin.test/a/manifest.mpd").unwrap();
    let segment = params.for_request("segment", &target, &document);
    assert_eq!(
        segment.query(),
        Some("m=1&s=abc".to_owned()),
        "MPD first; $query:token$ is filled from the MPD URL query"
    );
    let init = query(
        &parse(&MULTI_PARAM.replace(
            r#"includeInRequests="segment"/>"#,
            r#"includeInRequests="init"/>"#,
        )),
        Some("token=abc"),
    );
    assert_eq!(init.query(), Some("m=1&s=abc&i=2".to_owned()));
}

#[test]
fn star_includes_all_request_types() {
    let xml = MULTI_PARAM.replace(
        r#"includeInRequests="segment"/>"#,
        r#"includeInRequests="*"/>"#,
    );
    let params = query(&parse(&xml), Some("token=abc"));
    assert!(params.includes("segment"));
    assert!(params.includes("init"));
    assert!(params.includes("mpd"));
}

#[test]
fn query_string_without_use_mpd_url_query_is_literal() {
    // I.2.3.2: the MPD query is only an initial string when
    // @useMPDUrlQuery=true. A scheme identifier in @queryString is replaced
    // with "<null>" (I.2.3.3) only when the client knows no such scheme.
    let xml = r#"<MPD xmlns="urn:mpeg:dash:schema:mpd:2011">
 <Period><AdaptationSet mimeType="video/mp4">
  <EssentialProperty schemeIdUri="urn:mpeg:dash:urlparam:2014">
   <UrlQueryInfo xmlns="urn:mpeg:dash:schema:urlparam:2014" queryString="a=$query:x$&amp;b=$urn:unknown$"/>
  </EssentialProperty>
  <SegmentTemplate timescale="1000" duration="2000" media="$Number$.m4s"/>
  <Representation id="v" bandwidth="1"/>
 </AdaptationSet></Period></MPD>"#;
    let params = query(&parse(xml), Some("x=mpd"));
    assert_eq!(params.query(), Some("a=&b=<null>".to_owned()));
}

#[test]
fn same_origin_only_is_per_element() {
    let xml = MULTI_PARAM.replace(
        r#"<RequestParam queryString="i=2" includeInRequests="init"/>"#,
        r#"<RequestParam queryString="i=2" includeInRequests="init" sameOriginOnly="true"/>"#,
    );
    let params = query(&parse(&xml), Some("token=abc"));
    let mpd = url::Url::parse("https://origin.test/a/manifest.mpd").unwrap();
    let other = url::Url::parse("https://cdn.test/a/seg.m4s").unwrap();
    let filtered = params.for_origin(&other, &mpd);
    assert_eq!(
        filtered.query(),
        Some("m=1&s=abc".to_owned()),
        "only the init parameter is same-origin"
    );
}
