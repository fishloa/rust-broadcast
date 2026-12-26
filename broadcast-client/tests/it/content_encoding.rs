//! A pull asks for `Accept-Encoding: identity` and refuses an answer whose body really is in
//! another `Content-Encoding`, with an error that names it (#5228): retried like a server fault,
//! once per run of such answers, never read as media, and the session plays on when the server
//! stops compressing. A host that decoded the body and left the header on it plays as before.

use crate::support::hls_host::{self, Host, Reply, full, hls_config};
use broadcast_client::{Config, ErrorKind, Event, SourceKind};
use http::{HeaderMap, HeaderValue, header};

const TS_URL: &str = "http://origin.test/live.ts";
const FLOW_STEPS: usize = 4_000;

fn encoded(coding: &str) -> HeaderMap {
    let mut headers = HeaderMap::new();
    headers.insert(
        header::CONTENT_ENCODING,
        HeaderValue::from_str(coding).expect("a coding"),
    );
    headers
}

const CODINGS: [&str; 4] = ["gzip", "zstd", "br", "deflate"];

fn coded(coding: &str, body: &[u8]) -> Vec<u8> {
    let head: &[u8] = match coding {
        "gzip" => &[0x1F, 0x8B, 0x08, 0x00],
        "zstd" => &[0x28, 0xB5, 0x2F, 0xFD],
        "deflate" => &[0x78, 0x9C],
        _ => &[],
    };
    head.iter()
        .copied()
        .chain(body.iter().map(|b| b ^ 0xA5))
        .collect()
}

fn coded_reply(coding: &str, body: Vec<u8>, status: u16) -> Reply {
    full(status, coded(coding, &body), encoded(coding))
}

/// What a decoding host hands over: the plain bytes with the coding still named.
fn decoded_by_host(coding: &str, body: Vec<u8>) -> Reply {
    full(200, body, encoded(coding))
}

fn named(events: &[Event]) -> Vec<&str> {
    events
        .iter()
        .filter_map(|e| match e {
            Event::Error {
                kind: ErrorKind::ContentEncoding { encoding },
                fatal: false,
            } => Some(encoding.as_str()),
            _ => None,
        })
        .collect()
}

fn fatal(events: &[Event]) -> bool {
    events
        .iter()
        .any(|e| matches!(e, Event::Error { fatal: true, .. }))
}

fn played(events: &[Event]) -> bool {
    events.iter().any(|e| matches!(e, Event::Sample { .. }))
}

fn every_request_asks_for_identity(host: &Host) {
    assert!(!host.seen.is_empty());
    for seen in &host.seen {
        let value = seen
            .headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case("accept-encoding"))
            .map(|(_, v)| v.as_str());
        assert_eq!(value, Some("identity"), "{}", seen.url);
    }
}

fn smooth_config() -> Config {
    let mut c = test_harness::client::config();
    c.kind = SourceKind::Smooth;
    c
}

#[test]
fn ts_over_http_names_the_encoding_retries_and_plays_once_identity() {
    for coding in CODINGS {
        let mut host = Host::new(TS_URL, test_harness::client::config());
        let segment = hls_host::ts_segment(0);
        host.route(
            TS_URL,
            vec![
                coded_reply(coding, segment.clone(), 200),
                coded_reply(coding, segment.clone(), 200),
                coded_reply(coding, segment.clone(), 206),
                Reply::Ok(segment),
            ],
        );
        host.run_until(played, FLOW_STEPS);
        assert_eq!(named(&host.events), vec![coding], "once per run");
        assert!(played(&host.events));
        assert!(!fatal(&host.events));
        assert!(host.hits(TS_URL) >= 4);
        every_request_asks_for_identity(&host);
        let first_sample = host
            .events
            .iter()
            .position(|e| matches!(e, Event::Sample { .. }))
            .expect("a sample");
        assert_eq!(
            named(&host.events[first_sample..]).len(),
            0,
            "nothing refused after the server stopped compressing"
        );
    }
}

#[test]
fn the_refused_body_is_never_read_as_media() {
    for coding in CODINGS {
        let mut host = Host::new(TS_URL, test_harness::client::config());
        host.route(
            TS_URL,
            vec![coded_reply(coding, hls_host::ts_segment(0), 200)],
        );
        host.run_until(|_| false, 200);
        assert!(!played(&host.events));
        assert!(
            !host
                .events
                .iter()
                .any(|e| matches!(e, Event::Tracks(_) | Event::Sample { .. }))
        );
        assert!(host.hits(TS_URL) > 1, "retries go on");
        assert!(!fatal(&host.events), "{:?}", host.events);
        assert_eq!(named(&host.events), vec![coding]);
    }
}

#[test]
fn every_list_spelling_of_a_coding_is_named_when_the_body_is_encoded() {
    for (header, named_as) in [
        ("gzip, identity", "gzip"),
        ("GZIP", "gzip"),
        ("x-gzip", "gzip"),
        ("br", "br"),
        ("zstd", "zstd"),
    ] {
        let mut host = Host::new(TS_URL, test_harness::client::config());
        host.route(
            TS_URL,
            vec![full(
                200,
                coded(named_as, &hls_host::ts_segment(0)),
                encoded(header),
            )],
        );
        host.run_until(played, 400);
        assert_eq!(
            named(&host.events).first().copied(),
            Some(named_as),
            "{header}"
        );
        assert!(!played(&host.events), "{header}");
    }
    for header in ["identity", "Identity", ""] {
        let mut host = Host::new(TS_URL, test_harness::client::config());
        host.route(
            TS_URL,
            vec![full(200, hls_host::ts_segment(0), encoded(header))],
        );
        host.run_until(played, 400);
        assert!(named(&host.events).is_empty(), "{header}");
        assert!(played(&host.events), "{header}");
    }
}

#[test]
fn a_host_that_decoded_the_body_plays_with_the_header_still_set() {
    for coding in CODINGS {
        let mut host = Host::new(TS_URL, test_harness::client::config());
        host.route(
            TS_URL,
            vec![decoded_by_host(coding, hls_host::ts_segment(0))],
        );
        host.run_until(played, 400);
        assert!(played(&host.events), "{coding}");
        assert!(named(&host.events).is_empty(), "{coding}");

        let playlist_url = hls_host::TS_PLAYLIST_URL;
        let mut hls = Host::new(playlist_url, hls_config());
        hls.route(
            playlist_url,
            vec![decoded_by_host(coding, hls_host::ts_playlist())],
        );
        hls.route(
            hls_host::TS_SEG0_URL,
            vec![decoded_by_host(coding, hls_host::ts_segment(0))],
        );
        hls.route(
            hls_host::TS_SEG1_URL,
            vec![decoded_by_host(coding, hls_host::ts_segment(1))],
        );
        hls.run_until(played, FLOW_STEPS);
        assert!(played(&hls.events), "{coding}: {:?}", hls.events);
        assert!(named(&hls.events).is_empty(), "{coding}");
    }
}

#[test]
fn the_decision_does_not_depend_on_how_the_body_is_split() {
    for coding in CODINGS {
        for chunk in [1usize, 2, 7] {
            let mut encoded_host = Host::new(TS_URL, test_harness::client::config());
            encoded_host.chunk = chunk;
            encoded_host.route(
                TS_URL,
                vec![coded_reply(coding, hls_host::ts_segment(0), 200)],
            );
            encoded_host.run_until(played, 60);
            assert_eq!(
                named(&encoded_host.events).first().copied(),
                Some(coding),
                "{coding}/{chunk}"
            );
            assert!(!played(&encoded_host.events), "{coding}/{chunk}");

            let mut decoded = Host::new(TS_URL, test_harness::client::config());
            decoded.chunk = chunk;
            decoded.route(
                TS_URL,
                vec![decoded_by_host(coding, hls_host::ts_segment(0))],
            );
            decoded.run_until(played, 400);
            assert!(played(&decoded.events), "{coding}/{chunk}");
            assert!(named(&decoded.events).is_empty(), "{coding}/{chunk}");
        }
    }
}

#[test]
fn a_wrong_guess_falls_through_to_the_parse_failure_that_names_the_coding() {
    let mpd = "http://origin.test/ondemand.mpd";
    let mut lookalike = b"<".to_vec();
    lookalike.extend(coded(
        "br",
        &test_fixtures::read("dash/ondemand-sidx/ondemand.mpd"),
    ));
    let mut config = test_harness::client::config();
    config.kind = SourceKind::Dash;
    let mut host = Host::new(mpd, config);
    host.route(mpd, vec![full(200, lookalike, encoded("br"))]);
    host.run_until(|_| false, 60);
    let at = host
        .events
        .iter()
        .position(|e| {
            matches!(
                e,
                Event::Error {
                    kind: ErrorKind::MpdParse { .. },
                    ..
                }
            )
        })
        .expect("the parse failure");
    assert_eq!(named(&host.events[..at]), vec!["br"], "{:?}", host.events);
}

#[test]
fn several_content_encoding_fields_are_one_list() {
    let mut headers = HeaderMap::new();
    headers.append(
        header::CONTENT_ENCODING,
        HeaderValue::from_static("identity"),
    );
    headers.append(
        header::CONTENT_ENCODING,
        HeaderValue::from_static("deflate"),
    );
    let mut host = Host::new(TS_URL, test_harness::client::config());
    host.route(
        TS_URL,
        vec![full(
            200,
            coded("deflate", &hls_host::ts_segment(0)),
            headers,
        )],
    );
    host.run_until(|_| false, 100);
    assert_eq!(named(&host.events), vec!["deflate"]);
}

#[test]
fn a_caller_chosen_accept_encoding_is_kept_and_a_decoded_answer_passes() {
    let mut config = test_harness::client::config();
    config.extra_headers = vec![("Accept-Encoding".into(), "gzip".into())];
    let mut host = Host::new(TS_URL, config);
    host.route(TS_URL, vec![Reply::Ok(hls_host::ts_segment(0))]);
    host.run_until(played, 400);
    assert!(played(&host.events));
    assert!(named(&host.events).is_empty());
    for seen in &host.seen {
        let values: Vec<_> = seen
            .headers
            .iter()
            .filter(|(k, _)| k.eq_ignore_ascii_case("accept-encoding"))
            .map(|(_, v)| v.as_str())
            .collect();
        assert_eq!(values, vec!["gzip"]);
    }
}

#[test]
fn hls_playlist_and_segment_in_gzip_are_refused_then_play() {
    for coding in CODINGS {
        let playlist_url = hls_host::TS_PLAYLIST_URL;
        let mut host = Host::new(playlist_url, hls_config());
        host.route(
            playlist_url,
            vec![
                coded_reply(coding, hls_host::ts_playlist(), 200),
                coded_reply(coding, hls_host::ts_playlist(), 200),
                Reply::Ok(hls_host::ts_playlist()),
            ],
        );
        host.route(
            hls_host::TS_SEG0_URL,
            vec![
                coded_reply(coding, hls_host::ts_segment(0), 200),
                coded_reply(coding, hls_host::ts_segment(0), 206),
                Reply::Ok(hls_host::ts_segment(0)),
            ],
        );
        host.route(
            hls_host::TS_SEG1_URL,
            vec![Reply::Ok(hls_host::ts_segment(1))],
        );
        host.run_until(played, FLOW_STEPS);
        assert!(played(&host.events), "{:?}", host.events);
        assert_eq!(named(&host.events), vec![coding], "once per run");
        assert!(!fatal(&host.events));
        assert!(host.hits(playlist_url) >= 3);
        assert!(host.hits(hls_host::TS_SEG0_URL) >= 3);
        every_request_asks_for_identity(&host);
    }
}

#[test]
fn smooth_manifest_and_fragment_in_gzip_are_refused_then_play() {
    for coding in CODINGS {
        let manifest = "http://origin.test/Manifest";
        let fragment = "http://origin.test/QualityLevels(64528)/Fragments(video=0)";
        let body = |rel: &str| test_fixtures::read(rel);
        let mut host = Host::new(manifest, smooth_config());
        host.route(
            manifest,
            vec![
                coded_reply(coding, body("smooth/av/Manifest"), 200),
                Reply::Ok(body("smooth/av/Manifest")),
            ],
        );
        host.route(
            fragment,
            vec![
                coded_reply(
                    coding,
                    body("smooth/av/QualityLevels(64528)/Fragments(video=0)"),
                    200,
                ),
                Reply::Ok(body("smooth/av/QualityLevels(64528)/Fragments(video=0)")),
            ],
        );
        for (url, rel) in [
            (
                "http://origin.test/QualityLevels(64528)/Fragments(video=10000000)",
                "smooth/av/QualityLevels(64528)/Fragments(video=10000000)",
            ),
            (
                "http://origin.test/QualityLevels(98429)/Fragments(audio=0)",
                "smooth/av/QualityLevels(98429)/Fragments(audio=0)",
            ),
        ] {
            host.route(url, vec![Reply::Ok(body(rel))]);
        }
        host.run_until(played, FLOW_STEPS);
        assert!(played(&host.events), "{:?}", host.events);
        assert_eq!(named(&host.events), vec![coding]);
        assert!(!fatal(&host.events));
        assert!(host.hits(manifest) >= 2);
        every_request_asks_for_identity(&host);
    }
}

#[test]
fn dash_manifest_in_gzip_is_refused_and_the_next_one_is_read() {
    for coding in CODINGS {
        let mpd = "http://origin.test/ondemand.mpd";
        let text = test_fixtures::read("dash/ondemand-sidx/ondemand.mpd");
        let mut config = test_harness::client::config();
        config.kind = SourceKind::Dash;
        let mut host = Host::new(mpd, config);
        host.route(
            mpd,
            vec![
                coded_reply(coding, text.clone(), 200),
                coded_reply(coding, text.clone(), 200),
                Reply::Ok(text),
            ],
        );
        host.run_until(|_| false, 300);
        assert_eq!(named(&host.events), vec![coding], "{:?}", host.events);
        assert!(host.hits(mpd) >= 3);
        assert!(
            host.seen.iter().any(|s| s.url != mpd),
            "the third MPD was read: its media is requested"
        );
        let establishing = host
            .events
            .iter()
            .position(|e| matches!(e, Event::Status(broadcast_client::Status::Establishing)))
            .expect("the session established once the server stopped compressing");
        assert!(
            !host.events[..establishing]
                .iter()
                .any(|e| matches!(e, Event::Error { fatal: true, .. }))
        );
        every_request_asks_for_identity(&host);
    }
}

#[test]
fn a_session_that_played_survives_a_run_of_compressed_answers() {
    for coding in CODINGS {
        let playlist_url = hls_host::TS_PLAYLIST_URL;
        let mut host = Host::new(playlist_url, hls_config());
        host.route(playlist_url, vec![Reply::Ok(hls_host::ts_playlist())]);
        host.route(
            hls_host::TS_SEG0_URL,
            vec![Reply::Ok(hls_host::ts_segment(0))],
        );
        host.route(
            hls_host::TS_SEG1_URL,
            vec![
                coded_reply(coding, hls_host::ts_segment(1), 200),
                coded_reply(coding, hls_host::ts_segment(1), 200),
                Reply::Ok(hls_host::ts_segment(1)),
            ],
        );
        host.run_to_end();
        assert!(played(&host.events));
        assert_eq!(named(&host.events), vec![coding]);
        assert!(!fatal(&host.events), "{:?}", host.events);
    }
}
