use broadcast_auth::Credentials;
use broadcast_auth::Scheme as AuthScheme;
use broadcast_client::{Action, ConnId, Event, Session, Status};
use broadcast_core::stage::Instant;
use url::Url;

/// How many actions one poll-at-a-stale-instant may yield before it counts as never draining.
const POLL_BOUND: usize = 32;

/// The harness's microsecond clock as the session's `now`.
fn ts(us: u64) -> Instant {
    Instant::from_micros(us)
}

fn www_authenticate(line: &str) -> http::HeaderMap {
    crate::support::headers(&[("WWW-Authenticate", line)])
}

fn proxy_authenticate(line: &str) -> http::HeaderMap {
    crate::support::headers(&[("Proxy-Authenticate", line)])
}

#[test]
fn bearer_preemptive() {
    let mut session = Session::open(
        Url::parse("http://example/live.ts").unwrap(),
        test_harness::client::config(),
        ts(0),
    )
    .unwrap();
    session
        .set_credentials(Credentials::bearer("secret-token"), ts(0))
        .unwrap();
    match session.poll(ts(0)).unwrap() {
        Action::HttpRequest { headers, .. } => {
            assert!(
                headers
                    .iter()
                    .any(|(k, v)| k.as_str().eq_ignore_ascii_case("authorization")
                        && v.to_str().unwrap_or("") == "Bearer secret-token")
            );
        }
        _ => panic!(),
    }
}

#[test]
fn explicit_basic_is_sent_on_the_first_request_only_when_preemptive_basic_is_on() {
    for (preemptive, expected) in [(false, false), (true, true)] {
        let mut config = test_harness::client::config();
        config.preemptive_basic = preemptive;
        let mut session = Session::open(
            Url::parse("http://example/live.m3u8").unwrap(),
            config,
            ts(0),
        )
        .unwrap();
        session
            .set_credentials(
                Credentials::Basic {
                    username: "user".to_string(),
                    password: "pass".to_string(),
                },
                ts(0),
            )
            .unwrap();
        let Some(Action::HttpRequest { headers, .. }) = session.poll(ts(0)) else {
            panic!("a first request");
        };
        let sent = headers.iter().any(|(k, v)| {
            k.as_str().eq_ignore_ascii_case("authorization")
                && v.to_str().unwrap_or("").starts_with("Basic ")
        });
        assert_eq!(sent, expected, "preemptive_basic = {preemptive}");
    }
}

/// RFC 3986 §3.2.1 / RFC 7617 §2: `:pw@` is an empty user with a password,
/// answered to a Basic challenge as `":pw"` (base64 `OnB3`), and never left in
/// the request URL.
#[test]
fn an_empty_username_in_the_url_userinfo_is_credentials() {
    let mut session = Session::open(
        Url::parse("http://:pw@example/live.ts").unwrap(),
        test_harness::client::config(),
        ts(0),
    )
    .unwrap();
    let Some(Action::HttpRequest { conn, url, .. }) = session.poll(ts(0)) else {
        panic!("a first request");
    };
    assert!(!url.as_str().contains("pw"), "{url}");
    session.on_response(
        conn,
        crate::support::status(401),
        &www_authenticate("Basic realm=\"test\""),
        ts(0),
    );
    let replay = std::iter::from_fn(|| session.poll(ts(0))).find_map(|a| match a {
        Action::HttpRequest { headers, .. } => Some(headers),
        _ => None,
    });
    let headers = replay.expect("the replayed request");
    assert!(
        headers
            .iter()
            .any(|(k, v)| k.as_str().eq_ignore_ascii_case("authorization")
                && v.to_str().unwrap_or("") == "Basic OnB3"),
        "{headers:?}"
    );
}

#[test]
fn error_kinds_report_their_refusal_status_and_permanence() {
    use broadcast_client::ErrorKind;
    assert_eq!(
        ErrorKind::KeyFetchFailed {
            status: Some(crate::support::status(403))
        }
        .refusal_status(),
        Some(crate::support::status(403))
    );
    assert_eq!(ErrorKind::DecryptFailed.refusal_status(), None);
    assert!(ErrorKind::DecryptFailed.is_permanent());
    assert!(ErrorKind::InitDecodeFailed.is_permanent());
    assert!(!ErrorKind::BadKey.is_permanent());
    assert!(
        !ErrorKind::SegmentFetchFailed {
            status: Some(crate::support::status(404))
        }
        .is_permanent()
    );
}

#[test]
fn basic_401_replay_then_200() {
    let mut session = Session::open(
        Url::parse("http://example/live.ts").unwrap(),
        test_harness::client::config(),
        ts(0),
    )
    .unwrap();
    session
        .set_credentials(Credentials::new("user", "pass"), ts(0))
        .unwrap();
    let conn1 = match session.poll(ts(0)).unwrap() {
        Action::HttpRequest { conn, headers, .. } => {
            assert!(
                !headers
                    .iter()
                    .any(|(k, _)| k.as_str().eq_ignore_ascii_case("authorization"))
            );
            conn
        }
        _ => panic!(),
    };
    let challenge = "Basic realm=\"test\"";
    session.on_response(
        conn1,
        crate::support::status(401),
        &www_authenticate(challenge),
        ts(0),
    );
    let mut conn2 = None;
    let mut saw_close = false;
    while let Some(a) = session.poll(ts(0)) {
        match a {
            Action::Close { conn } if conn == conn1 => saw_close = true,
            Action::HttpRequest { conn, headers, .. } => {
                assert!(
                    headers
                        .iter()
                        .any(|(k, v)| k.as_str().eq_ignore_ascii_case("authorization")
                            && v.to_str().unwrap_or("").starts_with("Basic "))
                );
                conn2 = Some(conn);
            }
            Action::WakeAt(_) => {}
            _ => {}
        }
    }
    assert!(saw_close);
    let c2 = conn2.unwrap();
    session.on_response(
        c2,
        crate::support::status(200),
        &crate::support::headers(&[]),
        ts(0),
    );
}

#[test]
fn digest_401_replay_then_200() {
    let mut session = Session::open(
        Url::parse("http://example/live.ts").unwrap(),
        test_harness::client::config(),
        ts(0),
    )
    .unwrap();
    session
        .set_credentials(Credentials::new("user", "pass"), ts(0))
        .unwrap();
    let conn1 = match session.poll(ts(0)).unwrap() {
        Action::HttpRequest { conn, .. } => conn,
        _ => panic!(),
    };
    let challenge = "Digest realm=\"test\", nonce=\"abc123\", qop=\"auth\"";
    session.on_response(
        conn1,
        crate::support::status(401),
        &www_authenticate(challenge),
        ts(0),
    );
    let mut conn2 = None;
    while let Some(a) = session.poll(ts(0)) {
        if let Action::HttpRequest { conn, headers, .. } = a {
            assert!(
                headers
                    .iter()
                    .any(|(k, v)| k.as_str().eq_ignore_ascii_case("authorization")
                        && v.to_str().unwrap_or("").starts_with("Digest "))
            );
            conn2 = Some(conn);
        }
    }
    let c2 = conn2.unwrap();
    session.on_response(
        c2,
        crate::support::status(200),
        &crate::support::headers(&[]),
        ts(0),
    );
}

#[test]
fn basic_digest_preemptive_after_replay() {
    let mut session = Session::open(
        Url::parse("http://example/live.ts").unwrap(),
        test_harness::client::config(),
        ts(0),
    )
    .unwrap();
    session
        .set_credentials(Credentials::new("user", "pass"), ts(0))
        .unwrap();
    let conn1 = match session.poll(ts(0)).unwrap() {
        Action::HttpRequest { conn, .. } => conn,
        _ => panic!(),
    };
    let challenge = "Basic realm=\"test\"";
    session.on_response(
        conn1,
        crate::support::status(401),
        &www_authenticate(challenge),
        ts(0),
    );
    // consume replay
    let mut conn2 = None;
    while let Some(a) = session.poll(ts(0)) {
        if let Action::HttpRequest { conn, .. } = a {
            conn2 = Some(conn);
        }
    }
    let c2 = conn2.unwrap();
    session.on_response(
        c2,
        crate::support::status(200),
        &crate::support::headers(&[]),
        ts(0),
    );
    // trigger reconnect -> new request should be preemptive
    session.reconnect(ts(1_000));
    let mut saw_auth = false;
    while let Some(a) = session.poll(ts(1_000)) {
        if let Action::HttpRequest { headers, .. } = a
            && headers.iter().any(|(k, v)| {
                k.as_str().eq_ignore_ascii_case("authorization")
                    && v.to_str().unwrap_or("").starts_with("Basic ")
            })
        {
            saw_auth = true;
        }
    }
    assert!(saw_auth);
}

#[test]
fn digest_stale_rechallenge_replays() {
    let mut session = Session::open(
        Url::parse("http://example/live.ts").unwrap(),
        test_harness::client::config(),
        ts(0),
    )
    .unwrap();
    session
        .set_credentials(Credentials::new("user", "pass"), ts(0))
        .unwrap();
    let conn1 = match session.poll(ts(0)).unwrap() {
        Action::HttpRequest { conn, .. } => conn,
        _ => panic!(),
    };
    let challenge = "Digest realm=\"test\", nonce=\"abc\", qop=\"auth\"";
    session.on_response(
        conn1,
        crate::support::status(401),
        &www_authenticate(challenge),
        ts(0),
    );
    let mut conn2 = None;
    while let Some(a) = session.poll(ts(0)) {
        if let Action::HttpRequest { conn, .. } = a {
            conn2 = Some(conn);
        }
    }
    let c2 = conn2.unwrap();
    let stale_challenge = "Digest realm=\"test\", nonce=\"def\", qop=\"auth\", stale=true";
    session.on_response(
        c2,
        crate::support::status(401),
        &www_authenticate(stale_challenge),
        ts(0),
    );
    let mut conn3 = None;
    let mut saw_close = false;
    while let Some(a) = session.poll(ts(0)) {
        match a {
            Action::Close { conn } if conn == c2 => saw_close = true,
            Action::HttpRequest { conn, headers, .. } => {
                assert!(
                    headers
                        .iter()
                        .any(|(k, v)| k.as_str().eq_ignore_ascii_case("authorization")
                            && v.to_str().unwrap_or("").starts_with("Digest "))
                );
                conn3 = Some(conn);
            }
            _ => {}
        }
    }
    assert!(saw_close);
    assert!(conn3.is_some());
}

#[test]
fn no_credentials_401_waits_no_timers() {
    let mut session = Session::open(
        Url::parse("http://example/live.ts").unwrap(),
        test_harness::client::config(),
        ts(0),
    )
    .unwrap();
    let conn = match session.poll(ts(0)).unwrap() {
        Action::HttpRequest { conn, .. } => conn,
        _ => panic!(),
    };
    let challenge = "Bearer realm=\"example\", resource_metadata=\"https://resource.example.com/.well-known/oauth-protected-resource\"";
    session.on_response(
        conn,
        crate::support::status(401),
        &www_authenticate(challenge),
        ts(0),
    );
    let mut events = Vec::new();
    while let Some(e) = session.next_event() {
        events.push(e);
    }
    assert!(events.iter().any(|e| matches!(
        e,
        Event::AuthRequired {
            scheme: AuthScheme::Bearer,
            realm: Some(_),
            resource_metadata: Some(_),
            ..
        }
    )));
    assert!(
        events
            .iter()
            .any(|e| matches!(e, Event::Status(Status::WaitingForCredentials)))
    );
    // close action, and the one wake that keeps a host polling only on wakes reachable while the
    // wait has no timer of its own (issue #2691)
    let mut saw_close = false;
    let mut wakes = 0;
    while let Some(a) = session.poll(ts(0)) {
        match a {
            Action::Close { .. } => saw_close = true,
            Action::WakeAt(_) => wakes += 1,
            Action::HttpRequest { .. } => panic!("a request while the credentials wait"),
            _ => {}
        }
    }
    assert!(saw_close);
    assert!(wakes <= 1, "{wakes} wakes while the credentials wait");
    for _ in 0..50 {
        assert!(session.poll(ts(1_000_000)).is_none());
    }
}

#[test]
fn no_credentials_407_waits() {
    let mut session = Session::open(
        Url::parse("http://example/live.ts").unwrap(),
        test_harness::client::config(),
        ts(0),
    )
    .unwrap();
    let conn = match session.poll(ts(0)).unwrap() {
        Action::HttpRequest { conn, .. } => conn,
        _ => panic!(),
    };
    let challenge = "Basic realm=\"proxy\"";
    session.on_response(
        conn,
        crate::support::status(407),
        &proxy_authenticate(challenge),
        ts(0),
    );
    let mut events = Vec::new();
    while let Some(e) = session.next_event() {
        events.push(e);
    }
    assert!(
        events
            .iter()
            .any(|e| matches!(e, Event::AuthRequired { .. }))
    );
    assert!(
        events
            .iter()
            .any(|e| matches!(e, Event::Status(Status::WaitingForCredentials)))
    );
}

#[test]
fn auth_rejected_after_bad_credentials() {
    let mut session = Session::open(
        Url::parse("http://example/live.ts").unwrap(),
        test_harness::client::config(),
        ts(0),
    )
    .unwrap();
    session
        .set_credentials(Credentials::new("user", "pass"), ts(0))
        .unwrap();
    let conn1 = match session.poll(ts(0)).unwrap() {
        Action::HttpRequest { conn, .. } => conn,
        _ => panic!(),
    };
    let challenge = "Basic realm=\"test\"";
    session.on_response(
        conn1,
        crate::support::status(401),
        &www_authenticate(challenge),
        ts(0),
    );
    let mut conn2 = None;
    while let Some(a) = session.poll(ts(0)) {
        if let Action::HttpRequest { conn, .. } = a {
            conn2 = Some(conn);
        }
    }
    let c2 = conn2.unwrap();
    session.on_response(
        c2,
        crate::support::status(401),
        &www_authenticate(challenge),
        ts(0),
    );
    let mut events = Vec::new();
    while let Some(e) = session.next_event() {
        events.push(e);
    }
    assert!(
        events
            .iter()
            .any(|e| matches!(e, Event::AuthRejected { status } if status.as_u16() == 401))
    );
    assert!(
        events
            .iter()
            .any(|e| matches!(e, Event::Status(Status::WaitingForCredentials)))
    );
}

#[test]
fn set_credentials_while_waiting_reopens() {
    let mut session = Session::open(
        Url::parse("http://example/live.ts").unwrap(),
        test_harness::client::config(),
        ts(0),
    )
    .unwrap();
    let conn = match session.poll(ts(0)).unwrap() {
        Action::HttpRequest { conn, .. } => conn,
        _ => panic!(),
    };
    let challenge = "Bearer realm=\"example\"";
    session.on_response(
        conn,
        crate::support::status(401),
        &www_authenticate(challenge),
        ts(0),
    );
    // consume close
    while session.poll(ts(0)).is_some() {}
    session
        .set_credentials(Credentials::bearer("t"), ts(0))
        .unwrap();
    let mut saw_http = false;
    while let Some(a) = session.poll(ts(0)) {
        if matches!(a, Action::HttpRequest { .. }) {
            saw_http = true;
        }
    }
    assert!(saw_http);
}

#[test]
fn set_credentials_while_streaming_stored_not_interrupt() {
    let mut config = test_harness::client::config();
    config.ts_http.min_reconnect_interval = std::time::Duration::ZERO;
    let mut session =
        Session::open(Url::parse("http://example/live.ts").unwrap(), config, ts(0)).unwrap();
    let conn = match session.poll(ts(0)).unwrap() {
        Action::HttpRequest { conn, headers, .. } => {
            assert!(
                !headers
                    .iter()
                    .any(|(k, _)| k.as_str().eq_ignore_ascii_case("authorization"))
            );
            conn
        }
        _ => panic!(),
    };
    session.on_response(
        conn,
        crate::support::status(200),
        &crate::support::headers(&[]),
        ts(0),
    );
    session
        .set_credentials(Credentials::bearer("new-token"), ts(0))
        .unwrap();
    let mut saw_close = false;
    let mut saw_request = false;
    for now_us in [0, 1_000_000, 2_000_000, 5_000_000, 10_000_000] {
        while let Some(a) = session.poll(ts(now_us)) {
            match a {
                Action::Close { .. } => saw_close = true,
                Action::HttpRequest { .. } => saw_request = true,
                _ => {}
            }
        }
    }
    assert!(!saw_close);
    assert!(!saw_request);

    session.on_closed(conn, None, ts(11_000_000));
    let mut next_auth = None;
    for now_us in [11_000_000, 12_000_000, 20_000_000, 40_000_000] {
        while let Some(a) = session.poll(ts(now_us)) {
            if let Action::HttpRequest { headers, .. } = a {
                next_auth = headers
                    .iter()
                    .find(|(k, _)| k.as_str().eq_ignore_ascii_case("authorization"))
                    .map(|(_, v)| v.to_str().unwrap_or("").to_string());
            }
        }
        if next_auth.is_some() {
            break;
        }
    }
    assert_eq!(
        next_auth.as_deref(),
        Some("Bearer new-token"),
        "the stored credentials are used for the next request"
    );
}

#[test]
fn forbidden_then_retry_policy() {
    let mut session = Session::open(
        Url::parse("http://example/live.ts").unwrap(),
        test_harness::client::config(),
        ts(0),
    )
    .unwrap();
    let conn = match session.poll(ts(0)).unwrap() {
        Action::HttpRequest { conn, .. } => conn,
        _ => panic!(),
    };
    session.on_response(
        conn,
        crate::support::status(403),
        &crate::support::headers(&[]),
        ts(0),
    );
    let mut events = Vec::new();
    while let Some(e) = session.next_event() {
        events.push(e);
    }
    assert!(
        events
            .iter()
            .any(|e| matches!(e, Event::Forbidden { status } if status.as_u16() == 403))
    );
    // retry policy produces a timer (WakeAt) via source.on_error
    let mut saw_timer = false;
    let mut closed = Vec::new();
    while let Some(a) = session.poll(ts(0)) {
        match a {
            Action::WakeAt(_) => saw_timer = true,
            Action::Close { conn } => closed.push(conn),
            _ => {}
        }
    }
    assert!(saw_timer);
    assert_eq!(closed, vec![conn]);
}

#[test]
fn debug_does_not_contain_secret() {
    let mut session = Session::open(
        Url::parse("http://example/live.ts").unwrap(),
        test_harness::client::config(),
        ts(0),
    )
    .unwrap();
    session
        .set_credentials(Credentials::bearer("supersecret-token"), ts(0))
        .unwrap();
    let dbg = format!("{:?}", session);
    assert!(!dbg.contains("supersecret-token"));
}

fn first_request_headers(session: &mut Session, now: u64) -> (ConnId, Vec<(String, String)>) {
    while let Some(a) = session.poll(ts(now)) {
        if let Action::HttpRequest { conn, headers, .. } = a {
            return (
                conn,
                headers
                    .iter()
                    .map(|(n, v)| (n.as_str().to_string(), v.to_str().unwrap_or("").to_string()))
                    .collect(),
            );
        }
    }
    panic!("no HttpRequest was issued");
}

fn authorization(headers: &[(String, String)]) -> Option<&str> {
    headers
        .iter()
        .find(|(k, _)| k.as_str().eq_ignore_ascii_case("authorization"))
        .map(|(_, v)| v.as_str())
}

fn challenged_session(challenge: &str) -> Session {
    let mut session = Session::open(
        Url::parse("http://example/live.ts").unwrap(),
        test_harness::client::config(),
        ts(0),
    )
    .unwrap();
    let (conn, headers) = first_request_headers(&mut session, 0);
    assert!(authorization(&headers).is_none());
    session.on_response(
        conn,
        crate::support::status(401),
        &www_authenticate(challenge),
        ts(0),
    );
    while session.poll(ts(0)).is_some() {}
    let mut saw_required = false;
    while let Some(e) = session.next_event() {
        if matches!(e, Event::AuthRequired { .. }) {
            saw_required = true;
        }
    }
    assert!(saw_required);
    session
}

#[test]
fn basic_first_request_after_set_credentials_is_already_authorized() {
    let mut session = challenged_session("Basic realm=\"tv\"");
    session
        .set_credentials(Credentials::new("user", "pass"), ts(0))
        .unwrap();
    let (_, headers) = first_request_headers(&mut session, 1);
    assert_eq!(authorization(&headers), Some("Basic dXNlcjpwYXNz"));
}

#[test]
fn digest_first_request_after_set_credentials_is_already_authorized() {
    let mut session = challenged_session("Digest realm=\"tv\", nonce=\"abc123\", qop=\"auth\"");
    session
        .set_credentials(Credentials::new("user", "pass"), ts(0))
        .unwrap();
    let (_, headers) = first_request_headers(&mut session, 1);
    let auth = authorization(&headers).expect("Authorization on the first request");
    assert!(auth.starts_with("Digest "), "{auth}");
    assert!(auth.contains("username=\"user\""), "{auth}");
    assert!(auth.contains("realm=\"tv\""), "{auth}");
    assert!(auth.contains("nonce=\"abc123\""), "{auth}");
}

#[test]
fn reconnect_after_credentials_arrive_stays_preemptive() {
    let mut session = challenged_session("Basic realm=\"tv\"");
    session
        .set_credentials(Credentials::new("user", "pass"), ts(0))
        .unwrap();
    let (conn, headers) = first_request_headers(&mut session, 1);
    assert!(authorization(&headers).is_some());
    session.on_response(
        conn,
        crate::support::status(200),
        &crate::support::headers(&[]),
        ts(0),
    );
    session.reconnect(ts(2));
    let (_, again) = first_request_headers(&mut session, 2);
    assert_eq!(authorization(&again), Some("Basic dXNlcjpwYXNz"));
}

#[test]
fn bearer_credentials_after_challenge_still_preemptive() {
    let mut session = challenged_session("Bearer realm=\"tv\"");
    session
        .set_credentials(Credentials::bearer("tok"), ts(0))
        .unwrap();
    let (_, headers) = first_request_headers(&mut session, 1);
    assert_eq!(authorization(&headers), Some("Bearer tok"));
}

#[test]
fn rejected_credentials_then_new_ones_use_the_new_challenge_state() {
    let mut session = challenged_session("Basic realm=\"tv\"");
    session
        .set_credentials(Credentials::new("user", "wrong"), ts(0))
        .unwrap();
    let (conn, headers) = first_request_headers(&mut session, 1);
    assert!(authorization(&headers).is_some());
    session.on_response(
        conn,
        crate::support::status(401),
        &www_authenticate("Basic realm=\"tv\""),
        ts(0),
    );
    while session.poll(ts(1)).is_some() {}
    let mut rejected = false;
    while let Some(e) = session.next_event() {
        if matches!(e, Event::AuthRejected { .. }) {
            rejected = true;
        }
    }
    assert!(rejected);
    session
        .set_credentials(Credentials::new("user", "right"), ts(0))
        .unwrap();
    let (_, again) = first_request_headers(&mut session, 2);
    assert_eq!(authorization(&again), Some("Basic dXNlcjpyaWdodA=="));
}

#[test]
fn set_credentials_after_a_dropped_connection_resumes_from_the_instant_the_call_is_given() {
    let late = 10_000_000u64;
    let mut session = Session::open(
        Url::parse("http://example/live.ts").unwrap(),
        test_harness::client::config(),
        ts(0),
    )
    .unwrap();
    let conn = match session.poll(ts(0)).unwrap() {
        Action::HttpRequest { conn, .. } => conn,
        other => panic!("{other:?}"),
    };
    session.on_response(
        conn,
        crate::support::status(401),
        &crate::support::headers(&[("WWW-Authenticate", "Bearer realm=\"tv\"")]),
        ts(0),
    );
    while session.poll(ts(0)).is_some() {}
    while session.next_event().is_some() {}
    // The auth wait freezes the source; the resume below reconnects from `late`, not from the
    // instant the wait froze at.
    session
        .set_credentials(Credentials::bearer("secret-token"), ts(late))
        .unwrap();
    let resumed = drain_at(&mut session, late);
    assert!(
        resumed
            .iter()
            .any(|a| matches!(a, Action::HttpRequest { .. })),
        "the request set_credentials starts is stamped from the instant it is given: {resumed:?}"
    );
    assert!(
        resumed
            .iter()
            .any(|a| matches!(a, Action::WakeAt(at) if *at == ts(late + 1_000_000))),
        "the resume's wake is a tick after the instant it was given, not after the last one the session saw: {resumed:?}"
    );
}
/// Every action a poll at `now` yields, failing instead of spinning when the session never drains.
fn drain_at(session: &mut Session, now: u64) -> Vec<Action> {
    let drained: Vec<Action> = std::iter::from_fn(|| session.poll(ts(now)))
        .take(POLL_BOUND)
        .collect();
    assert!(
        drained.len() < POLL_BOUND,
        "poll never drained at {now}: {} actions",
        drained.len()
    );
    drained
}

#[test]
fn hls_replays_a_401_with_basic_credentials_at_once() {
    use crate::support::hls_host::{
        Host, Reply, TS_PLAYLIST_URL, TS_SEG0_URL, TS_SEG1_URL, hls_config, ts_playlist, ts_segment,
    };
    let challenge = crate::support::headers(&[("WWW-Authenticate", "Basic realm=\"tv\"")]);
    let mut h = Host::new(TS_PLAYLIST_URL, hls_config());
    h.session
        .set_credentials(Credentials::new("user", "pass"), ts(0))
        .unwrap();
    h.route(
        TS_PLAYLIST_URL,
        vec![
            Reply::StatusHeaders(crate::support::status(401), challenge),
            Reply::Ok(ts_playlist()),
        ],
    );
    h.ok(TS_SEG0_URL, ts_segment(0));
    h.ok(TS_SEG1_URL, ts_segment(1));
    for _ in 0..8 {
        if !h.step() {
            break;
        }
    }
    h.collect();
    let sent = h.requests_to(TS_PLAYLIST_URL);
    assert_eq!(sent.len(), 2, "{sent:?}");
    assert_eq!(
        sent[1].at_us, sent[0].at_us,
        "the replay is sent at once, not after a backoff wait"
    );
    assert!(
        sent[1]
            .authorization()
            .is_some_and(|v| v.starts_with("Basic ")),
        "{:?}",
        sent[1].headers
    );
    assert!(
        h.events.iter().all(|e| !matches!(e, Event::Error { .. })),
        "{:?}",
        h.events
    );
}

#[test]
fn set_credentials_refuses_a_bearer_token_with_control_characters() {
    for token in ["a\tb", "a\u{85}b"] {
        let mut session = Session::open(
            Url::parse("http://example/live.ts").unwrap(),
            test_harness::client::config(),
            ts(0),
        )
        .unwrap();
        let error = session
            .set_credentials(
                Credentials::Bearer {
                    token: token.into(),
                },
                ts(0),
            )
            .unwrap_err();
        assert!(
            matches!(error, broadcast_client::Error::InvalidCredentials),
            "{token:?}: {error:?}"
        );
    }
    let mut session = Session::open(
        Url::parse("http://example/live.ts").unwrap(),
        test_harness::client::config(),
        ts(0),
    )
    .unwrap();
    session
        .set_credentials(Credentials::bearer("plain-token"), ts(0))
        .unwrap();
}

fn assert_one_event_one_request_no_loop(url: &str) {
    let mut session = Session::open(
        Url::parse(url).unwrap(),
        test_harness::client::config(),
        ts(0),
    )
    .unwrap();
    session
        .set_credentials(Credentials::new("user", "pass"), ts(0))
        .unwrap();
    let mut requests = 0;
    let mut events = Vec::new();
    let mut answered = false;
    for round in 0..8 {
        let now = ts(round * 1_000_000);
        while let Some(action) = session.poll(now) {
            if let Action::HttpRequest { conn, .. } = action {
                requests += 1;
                session.on_response(
                    conn,
                    crate::support::status(401),
                    &www_authenticate("Digest realm=\"r\", nonce=\"n\", algorithm=UNKNOWN"),
                    now,
                );
                answered = true;
            }
        }
        while let Some(e) = session.next_event() {
            events.push(e);
        }
    }
    assert!(answered);
    assert_eq!(requests, 1, "{url}");
    let rejected = events
        .iter()
        .filter(|e| matches!(e, Event::AuthRejected { .. }))
        .count();
    assert_eq!(rejected, 1, "{url}: {events:?}");
    session
        .set_credentials(Credentials::new("user", "pass"), ts(9_000_000))
        .unwrap();
    assert!(
        std::iter::from_fn(|| session.poll(ts(9_000_000)))
            .take(POLL_BOUND)
            .any(|a| matches!(a, Action::HttpRequest { .. })),
        "{url}: no request after set_credentials"
    );
}

#[test]
fn a_challenge_the_credentials_cannot_answer_is_one_event_and_one_request_for_every_http_source() {
    for url in [
        "http://example/live.ts",
        "http://example/live.m3u8",
        "http://example/live.mpd",
    ] {
        assert_one_event_one_request_no_loop(url);
    }
}
