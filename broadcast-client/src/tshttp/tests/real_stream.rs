use super::TsHttpClient;
use crate::tshttp::{Action, Event};
use broadcast_common::stage::Timestamp;

/// `ms` on the tshttp policy's millisecond clock, as the session's `now`.
fn ts(ms: u64) -> Timestamp {
    Timestamp::from_millis(ms)
}

fn samples_for(chunk_size: usize) -> Option<(usize, usize, usize)> {
    let bytes = test_fixtures::require_bytes("http/live-channels/tf1-live.ts", "real_stream")?;
    let mut c = TsHttpClient::with_seed(
        "u",
        crate::test_support::ts_http_config(),
        ts(0),
        ts(0).as_millis(),
    );
    let _ = c.poll();
    c.on_response(200, &[], ts(0));
    let _ = c.poll_event();
    let mut total_samples = 0;
    let mut tracks = std::collections::BTreeSet::new();
    for chunk in bytes.chunks(chunk_size) {
        c.feed(chunk, ts(0));
        while let Some(e) = c.poll_event() {
            if let Event::Demux(ref ev) = e
                && matches!(ev.as_ref(), transmux::DemuxEvent::Sample { .. })
            {
                total_samples += 1;
            }
            if let Event::Demux(ref ev) = e
                && let transmux::DemuxEvent::TrackAdded(spec) = ev.as_ref()
            {
                tracks.insert(spec.track_id.value());
            }
        }
    }
    Some((total_samples, tracks.len(), 0))
}

#[test]
fn chunking_identical() {
    let (Some(a), Some(b), Some(c)) = (samples_for(1316), samples_for(65536), samples_for(1))
    else {
        return;
    };
    assert_eq!(a.0, b.0);
    assert_eq!(a.0, c.0);
    assert!(a.1 >= 1);
}

#[test]
fn bare_demuxer_oracle() {
    let Some(bytes) = test_fixtures::require_bytes("http/live-channels/tf1-live.ts", "real_stream")
    else {
        return;
    };
    let mut d = transmux::StreamingTsDemux::new(test_harness::collect::ts_limits());
    let _ = d.feed(&bytes);
    let mut total = 0;
    let mut tracks = std::collections::BTreeSet::new();
    while let Some(e) = d.poll_event() {
        if matches!(e, transmux::DemuxEvent::Sample { .. }) {
            total += 1;
        }
        if let transmux::DemuxEvent::TrackAdded(s) = e {
            tracks.insert(s.track_id.value());
        }
    }
    // compare to client 1316
    let (cs, ct, _) = samples_for(1316).expect("fixture present: required above");
    assert_eq!(cs, total);
    assert_eq!(ct, tracks.len());
    assert!(tracks.len() >= 2); // >=1 video + >=1 audio
}

#[test]
fn first_sample_moves_to_playing() {
    let Some(bytes) = test_fixtures::require_bytes("http/live-channels/tf1-live.ts", "real_stream")
    else {
        return;
    };
    let mut c = TsHttpClient::with_seed(
        "u",
        crate::test_support::ts_http_config(),
        ts(0),
        ts(0).as_millis(),
    );
    let _ = c.poll();
    c.on_response(200, &[], ts(0));
    let _ = c.poll_event();
    let mut sampled = false;
    for chunk in bytes.chunks(1316) {
        c.feed(chunk, ts(0));
        while let Some(e) = c.poll_event() {
            sampled |= matches!(&e, Event::Demux(ev) if matches!(ev.as_ref(), transmux::DemuxEvent::Sample { .. }));
        }
        if sampled {
            break;
        }
    }
    assert!(sampled, "no Sample in the whole fixture");
    c.on_eof(ts(5_000));
    assert_eq!(
        c.poll(),
        Some(Action::Reconnect {
            after: std::time::Duration::from_millis(0),
        })
    );
    assert_eq!(c.poll(), None);
}

#[test]
fn eof_before_any_sample_backs_off() {
    let mut c = TsHttpClient::with_seed(
        "u",
        crate::test_support::ts_http_config(),
        ts(0),
        ts(0).as_millis(),
    );
    let _ = c.poll();
    c.on_response(200, &[], ts(0));
    let _ = c.poll_event();
    c.on_eof(ts(5_000));
    assert_eq!(
        c.poll(),
        Some(Action::Reconnect {
            after: std::time::Duration::from_millis(2000),
        })
    );
}

#[test]
fn missing_headers_404() {
    let Some(path) =
        test_fixtures::require("http/live-channels/missing.headers.txt", "real_stream")
    else {
        return;
    };
    let hdr = std::fs::read_to_string(path).unwrap();
    let status: u16 = hdr
        .lines()
        .next()
        .unwrap()
        .split_whitespace()
        .nth(1)
        .unwrap()
        .parse()
        .unwrap();
    assert_eq!(status, 404);
    let mut c = TsHttpClient::with_seed(
        "u",
        crate::test_support::ts_http_config(),
        ts(0),
        ts(0).as_millis(),
    );
    let _ = c.poll();
    c.on_response(status, &[], ts(0));
    assert!(matches!(c.poll_event(), Some(Event::NotFound)));
}

#[test]
fn tf1_headers_200_connected() {
    let Some(path) = test_fixtures::require("http/live-channels/tf1.headers.txt", "real_stream")
    else {
        return;
    };
    let hdr = std::fs::read_to_string(path).unwrap();
    let status: u16 = hdr
        .lines()
        .next()
        .unwrap()
        .split_whitespace()
        .nth(1)
        .unwrap()
        .parse()
        .unwrap();
    assert_eq!(status, 200);
    let mut c = TsHttpClient::with_seed(
        "u",
        crate::test_support::ts_http_config(),
        ts(0),
        ts(0).as_millis(),
    );
    let _ = c.poll();
    c.on_response(status, &[], ts(0));
    assert!(matches!(c.poll_event(), Some(Event::Connected)));
}
