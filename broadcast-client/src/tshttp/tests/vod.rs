use super::TsHttpClient;
use crate::tshttp::TsHttpConfig as Config;
use crate::tshttp::{Action, Event};
use broadcast_common::stage::Timestamp;

/// `ms` on the tshttp policy's millisecond clock, as the session's `now`.
fn ts(ms: u64) -> Timestamp {
    Timestamp::from_millis(ms)
}

static D: std::sync::LazyLock<Vec<u8>> =
    std::sync::LazyLock::new(|| test_fixtures::read("ts/h264-aac.ts"));

fn cfg() -> Config {
    crate::test_support::ts_http_config()
}

#[test]
fn finite_content_length_eof_is_ended_not_reconnect() {
    let mut c = TsHttpClient::with_seed("u", cfg(), ts(0), ts(0).as_millis());
    let _ = c.poll();
    c.on_response(
        200,
        &[("Content-Length".to_string(), D.as_slice().len().to_string())],
        ts(0),
    );
    assert!(matches!(c.poll_event(), Some(Event::Connected)));
    assert!(matches!(
        c.poll_event(),
        Some(Event::Finite { expected_bytes }) if expected_bytes == D.as_slice().len() as u64
    ));
    for chunk in D.as_slice().chunks(1316) {
        c.feed(chunk, ts(0));
    }
    c.on_eof(ts(1));
    let mut ended = false;
    let mut reconnect = false;
    while let Some(e) = c.poll_event() {
        if matches!(e, Event::Ended) {
            ended = true;
        }
    }
    while let Some(a) = c.poll() {
        if matches!(a, Action::Reconnect { .. }) {
            reconnect = true;
        }
    }
    assert!(ended);
    assert!(!reconnect);
}

#[test]
fn chunked_without_length_stays_live() {
    let mut c = TsHttpClient::with_seed("u", cfg(), ts(0), ts(0).as_millis());
    let _ = c.poll();
    c.on_response(
        200,
        &[("Transfer-Encoding".to_string(), "chunked".to_string())],
        ts(0),
    );
    for chunk in D.as_slice().chunks(1316) {
        c.feed(chunk, ts(0));
    }
    c.on_eof(ts(60_000));
    let mut reconnect0 = false;
    let mut ended = false;
    while let Some(a) = c.poll() {
        if a == (Action::Reconnect {
            after: std::time::Duration::from_millis(0),
        }) {
            reconnect0 = true;
        }
    }
    while let Some(e) = c.poll_event() {
        if matches!(e, Event::Ended) {
            ended = true;
        }
    }
    assert!(reconnect0);
    assert!(!ended);
}

#[test]
fn no_content_length_http2_style_stays_live() {
    let mut c = TsHttpClient::with_seed("u", cfg(), ts(0), ts(0).as_millis());
    let _ = c.poll();
    c.on_response(200, &[], ts(0));
    for chunk in D.as_slice().chunks(1316) {
        c.feed(chunk, ts(0));
    }
    c.on_eof(ts(60_000));
    let mut reconnect0 = false;
    while let Some(a) = c.poll() {
        if a == (Action::Reconnect {
            after: std::time::Duration::from_millis(0),
        }) {
            reconnect0 = true;
        }
    }
    assert!(reconnect0);
}

#[test]
fn status_206_with_content_range_is_finite() {
    let mut c = TsHttpClient::with_seed("u", cfg(), ts(0), ts(0).as_millis());
    let _ = c.poll();
    c.on_response(
        206,
        &[("Content-Range".to_string(), "bytes 0-9/10".to_string())],
        ts(0),
    );
    assert!(matches!(c.poll_event(), Some(Event::Connected)));
    assert!(matches!(
        c.poll_event(),
        Some(Event::Finite { expected_bytes: 10 })
    ));
}

#[test]
fn bad_or_negative_content_length_is_live() {
    for val in ["-1", "abc", "1.5"] {
        let mut c = TsHttpClient::with_seed("u", cfg(), ts(0), ts(0).as_millis());
        let _ = c.poll();
        c.on_response(
            200,
            &[("Content-Length".to_string(), val.to_string())],
            ts(0),
        );
        let mut finite = false;
        while let Some(e) = c.poll_event() {
            if matches!(e, Event::Finite { .. }) {
                finite = true;
            }
        }
        assert!(!finite, "val={val}");
    }
}

#[test]
fn content_length_header_case_insensitive() {
    let mut c = TsHttpClient::with_seed("u", cfg(), ts(0), ts(0).as_millis());
    let _ = c.poll();
    c.on_response(
        200,
        &[("content-length".to_string(), "5".to_string())],
        ts(0),
    );
    let mut finite = false;
    while let Some(e) = c.poll_event() {
        if matches!(e, Event::Finite { expected_bytes: 5 }) {
            finite = true;
        }
    }
    assert!(finite);
}

#[test]
fn finite_eof_before_all_bytes_is_failure_backoff() {
    let mut c = TsHttpClient::with_seed("u", cfg(), ts(0), ts(0).as_millis());
    let _ = c.poll();
    c.on_response(
        200,
        &[("Content-Length".to_string(), D.as_slice().len().to_string())],
        ts(0),
    );
    let _ = c.poll_event();
    let _ = c.poll_event();
    c.feed(&D.as_slice()[..1000], ts(0));
    c.on_eof(ts(1));
    let mut reconnecting = false;
    while let Some(e) = c.poll_event() {
        if matches!(e, Event::Reconnecting { attempt: 1 }) {
            reconnecting = true;
        }
    }
    assert!(reconnecting);
    assert_eq!(
        c.poll(),
        Some(Action::Reconnect {
            after: std::time::Duration::from_millis(2000),
        })
    );
}

#[test]
fn timers_stop_after_all_bytes_received() {
    let mut c = TsHttpClient::with_seed("u", cfg(), ts(0), ts(0).as_millis());
    let _ = c.poll();
    c.on_response(
        200,
        &[("Content-Length".to_string(), D.as_slice().len().to_string())],
        ts(0),
    );
    let _ = c.poll_event();
    let _ = c.poll_event();
    for chunk in D.as_slice().chunks(1316) {
        c.feed(chunk, ts(0));
    }
    while c.poll_event().is_some() {}
    c.poll_timeout(ts(60_000));
    // no StallNotice/Starved/Abort
    let mut bad = false;
    while let Some(e) = c.poll_event() {
        if matches!(
            e,
            Event::StallNotice { .. } | Event::Starved(_) | Event::Reconnecting { .. }
        ) {
            bad = true;
        }
    }
    while let Some(a) = c.poll() {
        if matches!(a, Action::Abort) {
            bad = true;
        }
    }
    assert!(!bad);
}

#[test]
fn ended_is_terminal_no_actions_forever() {
    let mut c = TsHttpClient::with_seed("u", cfg(), ts(0), ts(0).as_millis());
    let _ = c.poll();
    c.on_response(
        200,
        &[("Content-Length".to_string(), D.as_slice().len().to_string())],
        ts(0),
    );
    let _ = c.poll_event();
    let _ = c.poll_event();
    for chunk in D.as_slice().chunks(1316) {
        c.feed(chunk, ts(0));
    }
    c.on_eof(ts(1));
    while c.poll_event().is_some() {}
    while c.poll().is_some() {}
    c.poll_timeout(ts(10 * 60 * 1000));
    assert!(c.poll_event().is_none());
    assert!(c.poll().is_none());
    c.feed(&[1, 2, 3], ts(2));
    c.on_eof(ts(3));
    assert!(c.poll_event().is_none());
    assert!(c.poll().is_none());
}

#[test]
fn caller_reconnect_from_ended_reopens_and_resets_attempts() {
    let mut c = TsHttpClient::with_seed("u", cfg(), ts(0), ts(0).as_millis());
    let _ = c.poll();
    c.on_response(
        200,
        &[("Content-Length".to_string(), D.as_slice().len().to_string())],
        ts(0),
    );
    let _ = c.poll_event();
    let _ = c.poll_event();
    for chunk in D.as_slice().chunks(1316) {
        c.feed(chunk, ts(0));
    }
    c.on_eof(ts(1));
    while c.poll_event().is_some() {}
    while c.poll().is_some() {}
    c.reconnect(ts(5));
    assert_eq!(c.poll(), Some(Action::Abort));
    assert_eq!(
        c.poll(),
        Some(Action::Reconnect {
            after: std::time::Duration::from_millis(0),
        })
    );
    c.poll_timeout(ts(5));
    assert_eq!(
        c.poll(),
        Some(Action::Open {
            url: "u".to_string()
        })
    );
}

#[test]
fn finite_flushes_demux_before_ended() {
    let mut c = TsHttpClient::with_seed("u", cfg(), ts(0), ts(0).as_millis());
    let _ = c.poll();
    c.on_response(
        200,
        &[("Content-Length".to_string(), D.as_slice().len().to_string())],
        ts(0),
    );
    let _ = c.poll_event();
    let _ = c.poll_event();
    for chunk in D.as_slice().chunks(1316) {
        c.feed(chunk, ts(0));
    }
    c.on_eof(ts(1));
    let mut evs = Vec::new();
    while let Some(e) = c.poll_event() {
        evs.push(e);
    }
    let last = evs.last().unwrap();
    assert!(matches!(last, Event::Ended));
    assert!(evs.iter().any(|e| matches!(e, Event::Demux(_))));
}

#[test]
fn finite_event_follows_connected() {
    let mut c = TsHttpClient::with_seed("u", cfg(), ts(0), ts(0).as_millis());
    let _ = c.poll();
    c.on_response(
        200,
        &[("Content-Length".to_string(), "5".to_string())],
        ts(0),
    );
    assert!(matches!(c.poll_event(), Some(Event::Connected)));
    assert!(matches!(
        c.poll_event(),
        Some(Event::Finite { expected_bytes: 5 })
    ));
}
