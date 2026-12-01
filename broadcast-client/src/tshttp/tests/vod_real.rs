use super::TsHttpClient;
use crate::tshttp::TsHttpConfig as Config;
use crate::tshttp::{Action, Event};
use broadcast_common::stage::Timestamp;

/// `ms` on the tshttp policy's millisecond clock, as the session's `now`.
fn ts(ms: u64) -> Timestamp {
    Timestamp::from_millis(ms)
}

fn cfg() -> Config {
    crate::test_support::ts_http_config()
}

#[test]
fn real_finite_capture() {
    let bytes = test_fixtures::read("ts/h264-aac.ts");
    let mut oracle = transmux::StreamingTsDemux::new(test_harness::collect::ts_limits());
    let _ = oracle.feed(&bytes);
    let _ = oracle.finish();
    let mut oracle_samples = 0usize;
    while let Some(e) = oracle.poll_event() {
        if matches!(e, transmux::DemuxEvent::Sample { .. }) {
            oracle_samples += 1;
        }
    }

    let mut c = TsHttpClient::with_seed("u", cfg(), ts(0), ts(0).as_millis());
    let _ = c.poll();
    c.on_response(
        200,
        &[("Content-Length".to_string(), bytes.len().to_string())],
        ts(0),
    );
    let _ = c.poll_event();
    let _ = c.poll_event();
    for chunk in bytes.chunks(1316) {
        c.feed(chunk, ts(0));
    }
    c.on_eof(ts(1));

    let mut samples = 0usize;
    let mut ended = false;
    let mut reconnects = 0usize;
    while let Some(e) = c.poll_event() {
        if let Event::Demux(ref ev) = e
            && matches!(ev.as_ref(), transmux::DemuxEvent::Sample { .. })
        {
            samples += 1;
        }
        if matches!(e, Event::Ended) {
            ended = true;
        }
    }
    while let Some(a) = c.poll() {
        if matches!(a, Action::Reconnect { .. }) {
            reconnects += 1;
        }
    }
    assert_eq!(samples, oracle_samples);
    assert!(ended);
    assert_eq!(reconnects, 0);
}

#[test]
fn real_live_capture() {
    let bytes = test_fixtures::read("ts/h264-aac.ts");
    let mut c = TsHttpClient::with_seed("u", cfg(), ts(0), ts(0).as_millis());
    let _ = c.poll();
    c.on_response(200, &[], ts(0));
    let _ = c.poll_event();
    for chunk in bytes.chunks(1316) {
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
