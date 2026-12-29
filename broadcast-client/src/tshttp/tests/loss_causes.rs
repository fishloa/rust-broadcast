use super::TsHttpClient;
use crate::LossCause;
use crate::tshttp::Event;
use crate::tshttp::TsHttpConfig as Config;
use broadcast_core::stage::Instant;

fn ts(ms: u64) -> Instant {
    Instant::from_millis(ms)
}

static D: std::sync::LazyLock<Vec<u8>> =
    std::sync::LazyLock::new(|| test_fixtures::read("ts/h264-aac.ts"));

fn cfg() -> Config {
    crate::test_support::ts_http_config()
}

fn playing(headers: &[(String, String)]) -> TsHttpClient {
    let mut c = TsHttpClient::with_seed("u", cfg(), ts(0), ts(0).as_millis());
    let _ = c.poll();
    c.on_response(200, headers, ts(0));
    c.feed(&D.as_slice()[..1000], ts(0));
    c.feed(&D.as_slice()[1000..], ts(0));
    while c.next_event().is_some() {}
    c
}

fn causes(c: &mut TsHttpClient) -> Vec<LossCause> {
    let mut causes = Vec::new();
    while let Some(event) = c.next_event() {
        if let Event::ConnectionLost { cause } = event {
            causes.push(cause);
        }
    }
    causes
}

#[test]
fn a_stall_that_reconnects_is_lost_as_stalled() {
    let mut c = playing(&[]);
    c.on_deadline(ts(30_000));
    assert_eq!(causes(&mut c), [LossCause::Stalled]);
}

#[test]
fn a_live_body_that_ends_after_media_is_lost_as_ended() {
    let mut c = playing(&[]);
    c.on_eof(ts(60_000));
    assert_eq!(causes(&mut c), [LossCause::Ended]);
}

#[test]
fn a_read_error_after_media_is_lost_as_transport() {
    let mut c = playing(&[]);
    c.on_failure(ts(60_000));
    assert_eq!(causes(&mut c), [LossCause::Transport]);
}

#[test]
fn a_finite_body_that_ends_short_is_lost_as_truncated() {
    let promised = D.as_slice().len() + 1000;
    let mut c = playing(&[("Content-Length".to_string(), promised.to_string())]);
    c.on_eof(ts(1));
    assert_eq!(causes(&mut c), [LossCause::Truncated]);
}

#[test]
fn a_finite_body_cut_by_a_read_error_is_lost_as_transport() {
    let promised = D.as_slice().len() + 1000;
    let mut c = playing(&[("Content-Length".to_string(), promised.to_string())]);
    c.on_failure(ts(1));
    assert_eq!(causes(&mut c), [LossCause::Transport]);
}

#[test]
fn a_connection_that_never_answered_is_lost_as_no_media_once() {
    let mut c = TsHttpClient::with_seed("u", cfg(), ts(0), ts(0).as_millis());
    let _ = c.poll();
    c.on_eof(ts(1));
    assert_eq!(causes(&mut c), [LossCause::NoMedia]);
}
