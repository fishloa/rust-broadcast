//! A server that refuses with `429`/`503`: the `Retry-After` it names paces the next attempt of
//! every HTTP source, and `Event::ServerRefused` tells the host why.

use core::time::Duration;

use crate::support;
use crate::support::dash_sim;
use url::Url;

use broadcast_client::{Action, Event, Session, Status};

const MAX_SERVER_REFUSED_REASON_BYTES: usize = 256;
use broadcast_core::stage::Instant;
use dash_sim::{Answer, DashSim, Logged};

/// The harness's microsecond clock as the session's `now`.
fn ts(us: u64) -> Instant {
    Instant::from_micros(us)
}
use support::hls_host::{
    BASE_DATE, Host, PLUS_1H, PLUS_30S, Reply, SEC, TS_PLAYLIST_URL, TS_SEG0_URL, TS_SEG1_URL,
    hls_config, ts_playlist, ts_segment,
};

const TS_URL: &str = "http://h/live.ts";
const STEPS: usize = 2_000;
const REASON: &str = "descrambler busy: all 4 CAM slots in use";
const MAX_RETRY_AFTER_SECS: u64 = 60;
const DASH_MANIFEST: &str = "http://dash.test/manifest.mpd";

fn refusal(status: u16, headers: &[(&str, &str)], body: &[u8]) -> Reply {
    crate::support::hls_host::full(status, body.to_vec(), crate::support::headers(headers))
}

fn busy(retry_after: &str) -> Reply {
    refusal(
        503,
        &[
            ("Retry-After", retry_after),
            ("Content-Type", "text/plain; charset=utf-8"),
        ],
        REASON.as_bytes(),
    )
}

fn ts_host(replies: Vec<Reply>) -> Host {
    let mut h = Host::new(TS_URL, test_harness::client::config());
    h.route(TS_URL, replies);
    h
}

fn request_times(h: &mut Host, count: usize) -> Vec<u64> {
    for _ in 0..STEPS {
        h.collect();
        if h.requests_to(TS_URL).len() >= count || !h.step() {
            break;
        }
    }
    h.collect();
    h.requests_to(TS_URL).iter().map(|s| s.at_us).collect()
}

fn gaps_secs(at: &[u64]) -> Vec<u64> {
    at.windows(2).map(|w| (w[1] - w[0]) / SEC).collect()
}

/// Whether `gaps` walks the default backoff schedule (2 s, 4 s, 8 s): the
/// first gap is exactly its step and every later one within a sixth below it.
fn walks_the_default_schedule(gaps: &[u64]) -> bool {
    gaps.len() == 3 && gaps[0] == 2 && (3..=4).contains(&gaps[1]) && (6..=8).contains(&gaps[2])
}

fn refused(events: &[Event]) -> Vec<(http::StatusCode, Option<Duration>, Option<String>)> {
    events
        .iter()
        .filter_map(|e| match e {
            Event::ServerRefused {
                status,
                retry_after,
                reason,
            } => Some((*status, *retry_after, reason.clone())),
            _ => None,
        })
        .collect()
}

fn reason_of(content_type: Option<&str>, body: &[u8]) -> Option<String> {
    let headers: Vec<(&str, &str)> = content_type
        .map(|ct| ("Content-Type", ct))
        .into_iter()
        .collect();
    let mut h = ts_host(vec![refusal(503, &headers, body)]);
    request_times(&mut h, 2);
    let mut all = refused(&h.events);
    assert_eq!(all.len(), 1, "one refused attempt, one notice");
    all.remove(0).2
}

#[test]
fn ts_http_waits_the_retry_after_before_the_next_request() {
    let mut h = ts_host(vec![busy("30")]);
    let at = request_times(&mut h, 2);
    assert_eq!(at.len(), 2, "{at:?}");
    assert_eq!(
        at[1] - at[0],
        30 * SEC,
        "no request before 30 s, one at 30 s"
    );
}

#[test]
fn ts_http_retry_after_as_an_http_date_counts_from_the_response_date() {
    let mut h = ts_host(vec![refusal(
        503,
        &[("Date", BASE_DATE), ("Retry-After", PLUS_30S)],
        b"",
    )]);
    let at = request_times(&mut h, 2);
    assert_eq!(gaps_secs(&at), vec![30]);
}

#[test]
fn ts_http_retry_after_is_capped_at_sixty_seconds() {
    let mut h = ts_host(vec![busy("3600")]);
    let at = request_times(&mut h, 2);
    assert_eq!(gaps_secs(&at), vec![MAX_RETRY_AFTER_SECS]);
    let mut h = ts_host(vec![refusal(
        503,
        &[("Date", BASE_DATE), ("Retry-After", PLUS_1H)],
        b"",
    )]);
    let at = request_times(&mut h, 2);
    assert_eq!(gaps_secs(&at), vec![MAX_RETRY_AFTER_SECS]);
}

#[test]
fn ts_http_without_retry_after_keeps_the_normal_backoff() {
    let mut h = ts_host(vec![refusal(503, &[], b"")]);
    let at = request_times(&mut h, 4);
    let gaps = gaps_secs(&at);
    assert!(
        walks_the_default_schedule(&gaps),
        "2 s, 4 s, 8 s (jittered below each step): {gaps:?}"
    );
}

#[test]
fn ts_http_ignores_retry_after_on_other_statuses() {
    for status in [500, 404, 502] {
        let mut h = ts_host(vec![refusal(status, &[("Retry-After", "30")], b"")]);
        let at = request_times(&mut h, 2);
        assert_eq!(gaps_secs(&at), vec![2], "status {status}");
        assert!(refused(&h.events).is_empty(), "status {status}");
    }
}

#[test]
fn ts_http_retry_after_does_not_outlive_its_response() {
    let mut h = ts_host(vec![busy("30"), refusal(503, &[], b"")]);
    let at = request_times(&mut h, 3);
    let gaps = gaps_secs(&at);
    assert_eq!(gaps[0], 30, "the requested wait");
    assert!(
        (3..=4).contains(&gaps[1]),
        "the next backoff step (4 s, jittered below it): {gaps:?}"
    );
}

#[test]
fn ts_http_a_short_retry_after_never_shortens_the_backoff() {
    let mut h = ts_host(vec![busy("1")]);
    let at = request_times(&mut h, 2);
    assert_eq!(gaps_secs(&at), vec![2]);
}

#[test]
fn ts_http_reports_server_refused_once_per_refused_attempt() {
    let mut h = ts_host(vec![busy("30")]);
    let at = request_times(&mut h, 3);
    assert_eq!(at.len(), 3);
    let notices = refused(&h.events);
    assert_eq!(notices.len(), 2, "two refused attempts completed");
    for (status, retry_after, reason) in notices {
        assert_eq!(status, 503);
        assert_eq!(retry_after, Some(Duration::from_secs(30)));
        assert_eq!(reason.as_deref(), Some(REASON));
    }
    let reconnecting = h
        .events
        .iter()
        .filter(|e| matches!(e, Event::Status(Status::Reconnecting { .. })))
        .count();
    assert!(reconnecting >= 2);
}

#[test]
fn ts_http_server_refused_without_retry_after_carries_none() {
    let mut h = ts_host(vec![refusal(429, &[], b"")]);
    request_times(&mut h, 2);
    assert_eq!(
        refused(&h.events),
        vec![(http::StatusCode::TOO_MANY_REQUESTS, None, None)]
    );
}

#[test]
fn the_reason_is_sanitised_capped_decoded_and_absent_for_other_content_types() {
    let got = reason_of(Some("text/plain"), b"  bu\x00sy\x07\x1b\r\n\t slots \x7f ");
    assert_eq!(got.as_deref(), Some("busy slots"), "control characters");

    let body = "\u{20ac}".repeat(100);
    assert!(body.len() > MAX_SERVER_REFUSED_REASON_BYTES);
    let got = reason_of(Some("text/plain; charset=UTF-8"), body.as_bytes()).unwrap();
    assert_eq!(got.len(), 255);
    assert!(got.chars().all(|c| c == '\u{20ac}'));
    let ascii = "x".repeat(1000);
    let got = reason_of(Some("text/plain"), ascii.as_bytes()).unwrap();
    assert_eq!(
        got.len(),
        MAX_SERVER_REFUSED_REASON_BYTES,
        "char boundary cap"
    );

    let got = reason_of(Some("text/plain"), b"bad \xff byte");
    assert_eq!(got.as_deref(), Some("bad \u{fffd} byte"), "lossy utf8");

    let got = reason_of(Some("text/plain"), b"abc\xe2\x82");
    assert_eq!(
        got.as_deref(),
        Some("abc"),
        "a mid-codepoint cut is trimmed, not replaced with U+FFFD"
    );

    let invalid = vec![0xFFu8; 200];
    let got = reason_of(Some("text/plain"), &invalid).unwrap();
    assert_eq!(got.chars().count(), 85);
    assert_eq!(got.len(), 255);
    assert!(got.len() <= MAX_SERVER_REFUSED_REASON_BYTES);
    assert!(got.chars().all(|c| c == '\u{fffd}'), "{got:?}");

    assert_eq!(reason_of(Some("application/json"), b"{\"e\":1}"), None);
    assert_eq!(reason_of(Some("text/html"), b"<p>busy</p>"), None);
    assert_eq!(
        reason_of(Some("text/plain; charset=latin-1"), b"busy"),
        None
    );
    assert_eq!(reason_of(None, b"busy"), None);
    assert_eq!(reason_of(Some("text/plain"), b" \r\n\x00"), None);
}

#[test]
fn an_auth_rejection_body_never_becomes_a_reason() {
    let mut h = ts_host(vec![refusal(
        401,
        &[
            ("Content-Type", "text/plain"),
            ("WWW-Authenticate", "Basic realm=\"x\""),
        ],
        b"secret hint",
    )]);
    request_times(&mut h, 2);
    assert!(refused(&h.events).is_empty());
    assert!(
        !h.events
            .iter()
            .any(|e| format!("{e:?}").contains("secret hint"))
    );
}

#[test]
fn the_notice_never_carries_header_values() {
    let mut h = ts_host(vec![refusal(
        503,
        &[
            ("Retry-After", "30"),
            ("Content-Type", "text/plain"),
            ("Set-Cookie", "sid=hunter2"),
            ("X-Token", "hunter3"),
        ],
        b"busy",
    )]);
    request_times(&mut h, 2);
    let dump = format!("{:?}", refused(&h.events));
    assert!(!dump.contains("hunter"), "{dump}");
}

#[test]
fn hls_reports_server_refused_and_waits_the_retry_after() {
    let mut h = Host::new(TS_PLAYLIST_URL, hls_config());
    h.ok(TS_PLAYLIST_URL, ts_playlist());
    h.route(TS_SEG0_URL, vec![busy("30"), Reply::Ok(ts_segment(0))]);
    h.ok(TS_SEG1_URL, ts_segment(1));
    h.run_until(|_| false, STEPS);
    let notices = refused(&h.events);
    assert_eq!(
        notices,
        vec![(
            http::StatusCode::SERVICE_UNAVAILABLE,
            Some(Duration::from_secs(30)),
            Some(REASON.to_string()),
        )]
    );
    let at: Vec<u64> = h.requests_to(TS_SEG0_URL).iter().map(|s| s.at_us).collect();
    assert_eq!((at[1] - at[0]) / SEC, 30);
}

#[test]
fn dash_reports_server_refused_and_waits_the_retry_after() {
    let mut sim = DashSim::static_origin(DASH_MANIFEST, test_harness::client::config());
    sim.fault = Some(Box::new(|req: &Logged, _| {
        req.url.ends_with("init-stream0.m4s").then(|| Answer::Full {
            status: http::StatusCode::SERVICE_UNAVAILABLE,
            headers: crate::support::headers(&[
                ("Retry-After", "30"),
                ("Content-Type", "text/plain"),
            ]),
            body: REASON.as_bytes().to_vec(),
        })
    }));
    sim.run_for(100 * dash_sim::SEC);
    let notices = refused(&sim.events);
    assert!(!notices.is_empty());
    for n in &notices {
        assert_eq!(
            n,
            &(
                http::StatusCode::SERVICE_UNAVAILABLE,
                Some(Duration::from_secs(30)),
                Some(REASON.to_string())
            )
        );
    }
    let at: Vec<u64> = sim
        .requests_to("init-stream0")
        .iter()
        .map(|l| l.send_elapsed_us)
        .collect();
    assert!(at.len() >= 2);
    assert_eq!((at[1] - at[0]) / SEC, 30);
}

#[test]
fn ts_http_keeps_the_refused_connection_until_the_retry_when_the_host_never_closes_it() {
    let mut s = Session::open(
        Url::parse(TS_URL).unwrap(),
        test_harness::client::config(),
        ts(0),
    )
    .unwrap();
    let conn = match s.poll(ts(0)) {
        Some(Action::HttpRequest { conn, .. }) => conn,
        other => panic!("expected the first request, got {other:?}"),
    };
    let headers = crate::support::headers(&[("Retry-After", "30"), ("Content-Type", "text/plain")]);
    s.on_response(conn, http::StatusCode::SERVICE_UNAVAILABLE, &headers, ts(0));
    let mut actions = Vec::new();
    while let Some(a) = s.poll(ts(0)) {
        actions.push(a);
    }
    assert!(
        !actions.iter().any(|a| matches!(a, Action::Close { .. })),
        "the body is still wanted: {actions:?}"
    );
    s.on_data(conn, REASON.as_bytes(), ts(SEC / 100));
    assert!(
        refused_events(&mut s).is_empty(),
        "not announced before the connection ends"
    );
    let mut closed = false;
    let mut requested = false;
    while let Some(a) = s.poll(ts(30 * SEC)) {
        closed |= matches!(a, Action::Close { conn: c } if c == conn);
        requested |= matches!(a, Action::HttpRequest { .. });
    }
    assert!(closed && requested);
    assert_eq!(
        refused_events(&mut s),
        vec![(
            http::StatusCode::SERVICE_UNAVAILABLE,
            Some(Duration::from_secs(30)),
            Some(REASON.to_string()),
        )]
    );
}

fn refused_events(s: &mut Session) -> Vec<(http::StatusCode, Option<Duration>, Option<String>)> {
    let mut events = Vec::new();
    while let Some(e) = s.next_event() {
        events.push(e);
    }
    refused(&events)
}
