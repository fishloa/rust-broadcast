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

const URLPARAM_2014: &str = "dash/url-params/urlparam-2014-urlqueryinfo/Manifest.mpd";
const URLPARAM_DOC: &str =
    "http://dash.test/dash/url-params/urlparam-2014-urlqueryinfo/Manifest.mpd?foo=bar&tok=1";
const URLPARAM_PATH: &str = "/dash/url-params/urlparam-2014-urlqueryinfo/";

/// What the live client asked for while playing the 2014 snapshot.
struct Played {
    mpd_urls: Vec<(String, Vec<(String, String)>)>,
    video: Vec<String>,
    samples: usize,
}

/// Play `mpd_bytes` as the livesim2 2014 snapshot at wall clock 1 796 906
/// 832.5 s against a test origin that serves the committed files (V300 init
/// and Numbers 898 453 413 and 898 453 414) and answers 404 for any other
/// path; every committed body must be accepted. The snapshot's audio
/// AdaptationSet has no committed segment, so it is cut from the MPD text.
fn play_urlparam(
    mpd_bytes: &[u8],
    rounds: u64,
    final_url: impl Fn(&url::Url) -> Option<String>,
) -> Option<Played> {
    let text = String::from_utf8(mpd_bytes.to_vec()).unwrap();
    let audio = text.find(r#"<AdaptationSet id="2""#).unwrap();
    let audio_end =
        audio + text[audio..].find("</AdaptationSet>").unwrap() + "</AdaptationSet>".len();
    let video_only = format!("{}{}", &text[..audio], &text[audio_end..]);
    let mpd_bytes = video_only.as_bytes();
    let loaded = common::load_any(URLPARAM_2014)?;
    let root = loaded.url.to_file_path().unwrap();
    let root = root.parent().unwrap().to_owned();
    let mut client = DashClient::new(dash_runtime::client::DashClientConfig::new(
        url::Url::parse(URLPARAM_DOC).unwrap(),
        test_harness::dash::dash_config(),
        test_harness::dash::pull_limits(),
    ));
    let first = broadcast_core::stage::Instant::from_micros(5_000_000);
    client.set_wall_clock(
        jiff::Timestamp::from_millisecond(1_796_906_832_500).unwrap(),
        first,
    );
    let mut played = Played {
        mpd_urls: Vec::new(),
        video: Vec::new(),
        samples: 0,
    };
    for round in 0..rounds {
        let now = broadcast_core::stage::Instant::from_micros(5_000_000 + round * 500_000);
        while let Some(action) = client.poll(now) {
            match action {
                Action::FetchMpd { url, headers, .. } => {
                    played.mpd_urls.push((url.as_str().to_owned(), headers));
                    let answered = final_url(&url);
                    let mut meta = ResponseMeta::at(now);
                    if let Some(f) = answered.as_deref() {
                        meta = meta.with_final_url(f);
                    }
                    client.on_mpd_with(mpd_bytes, &meta, now).unwrap();
                }
                Action::FetchUtcTiming { id, .. } => client
                    .on_utc_failure(id, broadcast_net::failures::Failure::Status(404), now)
                    .unwrap(),
                Action::FetchInit { id, url, .. } | Action::FetchSegment { id, url, .. } => {
                    let tail = url
                        .path()
                        .strip_prefix(URLPARAM_PATH)
                        .unwrap_or_else(|| panic!("unexpected request {url}"))
                        .to_owned();
                    if tail.starts_with("V300/") {
                        played.video.push(url.as_str().to_owned());
                    }
                    let path = root.join(&tail);
                    if !path.is_file() {
                        // The test origin holds only the committed files.
                        let _ = client.on_failure(
                            id,
                            broadcast_net::failures::Failure::Status(404),
                            now,
                        );
                        continue;
                    }
                    let bytes = std::fs::read(&path).unwrap_or_else(|e| panic!("{url}: {e}"));
                    match id {
                        dash_runtime::client::ResourceId::Init { .. } => {
                            client.on_init(id, &bytes, now).unwrap()
                        }
                        dash_runtime::client::ResourceId::Segment { .. } => {
                            client.on_segment(id, &bytes, now).unwrap()
                        }
                        other => panic!("no {other:?} in this MPD"),
                    }
                }
                other => panic!("unexpected action {other:?}"),
            }
        }
        while let Some(output) = client.next_output() {
            if let dash_runtime::client::Output::Samples { samples, .. } = output {
                played.samples += samples.len();
            }
        }
    }
    Some(played)
}

#[test]
fn livesim2_urlqueryinfo_copies_the_mpd_query_into_segment_requests() {
    // I.2.3.2: useMPDUrlQuery="true" makes initialQueryString the MPD URL's
    // query, "foo=bar&tok=1"; I.2.3.3: queryTemplate="$querypart$" copies it
    // whole; I.2.3.4: appended to each media Segment URL with "?". The
    // Initialization Segment is not a media Segment and keeps no query.
    // Join (DASH-IF IOP 4.3.3.2.2): delay max(4 s, 3 * 2.006 s) = 6.018 s,
    // T_join = 832.5 - 6.018 = 826.482 s, inside Number 413 (826..828 s
    // with @duration=2, startNumber=0, 5.3.9.5.3).
    let Some(path) = test_fixtures::require(URLPARAM_2014, "dash url params") else {
        return;
    };
    let mpd_bytes = std::fs::read(path).expect("MPD bytes");
    let Some(played) = play_urlparam(&mpd_bytes, 16, |_| None) else {
        return;
    };
    let base = "http://dash.test/dash/url-params/urlparam-2014-urlqueryinfo/V300/";
    assert_eq!(
        played.video[..3],
        [
            format!("{base}init.mp4"),
            format!("{base}898453413.m4s?foo=bar&tok=1"),
            format!("{base}898453414.m4s?foo=bar&tok=1"),
        ],
        "{:?}",
        played.video
    );
    assert!(played.samples > 0, "the committed segments play");
}

fn with_mpd_params() -> Option<String> {
    let path = test_fixtures::require(URLPARAM_2014, "dash url params")?;
    let mpd_bytes = std::fs::read(path).expect("MPD bytes");
    Some(
        String::from_utf8(mpd_bytes)
            .unwrap()
            .replacen(
        "<Period ",
        r#"<RequestParam queryString="a=1" includeInRequests="mpd"/><RequestParam queryString="h=2&amp;i=3" header="X-Param" includeInRequests="mpd"/><Period "#,
            1,
        ),
    )
}

#[test]
fn mpd_request_parameters_reach_every_mpd_fetch_without_growing() {
    // Table I.4 "mpd": an MPD-level RequestParam with includeInRequests="mpd"
    // and queryString="a=1" (I.3.4.2 case 3) is appended to the MPD request
    // URL (I.3.5.2, "&" because the URL has a query); a second one with
    // header="X-Param" and queryString="h=2&i=3" becomes the header value
    // "h=2, i=3" (I.3.5.3). Every response reports the URL it was fetched
    // from (the URL sent, parameters included); the refresh after
    // minimumUpdatePeriod (2 s) still carries the parameters once.
    let Some(mpd) = with_mpd_params() else { return };
    let Some(played) = play_urlparam(mpd.as_bytes(), 16, |url| Some(url.to_string())) else {
        return;
    };
    assert!(played.mpd_urls.len() >= 3, "{:?}", played.mpd_urls);
    assert_eq!(
        played.mpd_urls[0].0, URLPARAM_DOC,
        "the first fetch has no MPD yet"
    );
    for (url, headers) in &played.mpd_urls[1..] {
        assert_eq!(url, &format!("{URLPARAM_DOC}&a=1"));
        assert_eq!(
            headers,
            &vec![("X-Param".to_owned(), "h=2, i=3".to_owned())]
        );
    }
}

#[test]
fn a_redirect_keeping_the_query_does_not_absorb_the_mpd_parameters() {
    // The first refresh (sent with "&a=1") is redirected to moved/Manifest.mpd
    // keeping the whole query. The client follows the redirect (A.11) but
    // the URL it holds is the target without the "a=1" it added itself, so
    // later refreshes carry "a=1" once and the MPD query that Segment URLs
    // copy (useMPDUrlQuery) stays "foo=bar&tok=1" (I.2.3.2).
    let moved = URLPARAM_DOC.replace("/Manifest.mpd?", "/moved/Manifest.mpd?");
    let Some(mpd) = with_mpd_params() else { return };
    let Some(played) = play_urlparam(mpd.as_bytes(), 16, |url| {
        let text = url.to_string();
        (text.contains("a=1") && !text.contains("/moved/"))
            .then(|| text.replace("/Manifest.mpd?", "/moved/Manifest.mpd?"))
    }) else {
        return;
    };
    assert!(played.mpd_urls.len() >= 4, "{:?}", played.mpd_urls);
    assert_eq!(played.mpd_urls[1].0, format!("{URLPARAM_DOC}&a=1"));
    for (url, _) in &played.mpd_urls[2..] {
        assert_eq!(url, &format!("{moved}&a=1"));
    }
    for url in played.video.iter().filter(|u| u.contains(".m4s")) {
        assert!(url.ends_with(".m4s?foo=bar&tok=1"), "{url}");
    }
}

#[test]
fn urlparam_2014_descriptors_concatenate_representation_first() {
    // I.2.3.3: "a concatenation of Representation-level query string with
    // AdaptationSet-level string, Period-level query string and, lastly,
    // MPD-level query string (in this order)".
    let level = |q: &str| {
        format!(
            r#"<SupplementalProperty schemeIdUri="urn:mpeg:dash:urlparam:2014"><up:UrlQueryInfo queryString="{q}" queryTemplate="$querypart$"/></SupplementalProperty>"#
        )
    };
    let xml = format!(
        r#"<MPD xmlns="urn:mpeg:dash:schema:mpd:2011" xmlns:up="urn:mpeg:dash:schema:urlparam:2014" type="static" mediaPresentationDuration="PT4S">{}<Period>{}<AdaptationSet mimeType="video/mp4">{}<SegmentTemplate timescale="1000" duration="2000" media="$Number$.m4s"/><Representation id="v" bandwidth="1">{}</Representation></AdaptationSet></Period></MPD>"#,
        level("m=1"),
        level("p=1"),
        level("a=1"),
        level("r=1"),
    );
    assert_eq!(
        query(&parse(&xml), None).query(),
        Some("r=1&a=1&p=1&m=1".to_owned())
    );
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

/// Review 3 m3: with `UrlQueryInfo@useMPDUrlQuery` and `ExtHttpHeaderInfo`
/// the MPD request's query (where CDN tokens live) is copied into a request
/// header, so an action's `Debug` names its headers and never prints their
/// values.
#[test]
fn an_actions_debug_never_prints_a_header_value() {
    let url = url::Url::parse("https://cdn.test/live/seg-1.m4s").unwrap();
    let headers = vec![(
        "X-Mpd-Query".to_owned(),
        "hdnts=exp=1765000000~hmac=5ecre7".to_owned(),
    )];
    let actions = [
        Action::FetchMpd {
            url: url.clone(),
            validators: Default::default(),
            headers: headers.clone(),
        },
        Action::FetchImportedMpd {
            id: 1,
            url: url.clone(),
            headers: headers.clone(),
        },
    ];
    for action in actions {
        let text = format!("{action:?} {action:#?}");
        assert!(!text.contains("5ecre7"), "{text}");
        assert!(!text.contains("hdnts"), "{text}");
        assert!(text.contains("X-Mpd-Query"), "the header is named: {text}");
        assert!(text.contains("seg-1.m4s"), "the URL stays: {text}");
    }
}

const OPEN_DOLLAR: &str = r#"<MPD xmlns="urn:mpeg:dash:schema:mpd:2011" xmlns:up="urn:mpeg:dash:schema:urlparam:2014"
 type="static" mediaPresentationDuration="PT4S">
 <Period><AdaptationSet mimeType="video/mp4">
  <EssentialProperty schemeIdUri="urn:mpeg:dash:urlparam:2014"><up:UrlQueryInfo queryString="token=abc" queryTemplate="tok=$query:token"/></EssentialProperty>
  <SegmentTemplate timescale="1000" duration="2000" media="$Number$.m4s" initialization="init.mp4"/>
  <Representation id="v" bandwidth="1"/>
 </AdaptationSet></Period></MPD>"#;

#[test]
fn a_query_template_with_an_open_dollar_is_not_understood() {
    let mpd = parse(OPEN_DOLLAR);
    let period = &mpd.periods[0];
    let set = &period.adaptation_sets[0];
    let rep = &set.representations[0];
    assert!(
        dash_runtime::mpd::urls::request_params(&mpd, period, set, rep, None).is_err(),
        "ISO/IEC 23009-1 I.2.2.2: an opening $ with no closing $ is undefined"
    );

    let mut client = DashClient::new(dash_runtime::client::DashClientConfig::new(
        url::Url::parse("http://dash.test/manifest.mpd").unwrap(),
        test_harness::dash::dash_config(),
        test_harness::dash::pull_limits(),
    ));
    let now = broadcast_core::stage::Instant::ZERO;
    assert!(matches!(client.poll(now), Some(Action::FetchMpd { .. })));
    client
        .on_mpd_with(OPEN_DOLLAR.as_bytes(), &ResponseMeta::at(now), now)
        .unwrap();
    let mut dropped = false;
    for _ in 0..16 {
        while let Some(action) = client.poll(now) {
            assert!(
                !matches!(action, Action::FetchSegment { .. }),
                "the representation is not requested: {action:?}"
            );
        }
        while let Some(output) = client.next_output() {
            if let dash_runtime::client::Output::TrackDropped { cause, .. } = &output {
                dropped = cause.name() == "unusable_url";
            }
        }
    }
    assert!(dropped, "the dropped representation is reported");
}

#[test]
fn a_query_template_with_escaped_dollars_stays_understood() {
    let xml = OPEN_DOLLAR.replace(
        r#"queryTemplate="tok=$query:token""#,
        r#"queryTemplate="tok=$$$query:token$""#,
    );
    let mpd = parse(&xml);
    let period = &mpd.periods[0];
    let set = &period.adaptation_sets[0];
    let rep = &set.representations[0];
    assert!(dash_runtime::mpd::urls::request_params(&mpd, period, set, rep, None).is_ok());
}
