#![cfg(feature = "serde")]

use core::marker::PhantomData;

use super::TsHttpClient;
use crate::tshttp::TsHttpConfig as Config;
use crate::tshttp::{Event, StarveKind};
use broadcast_common::stage::Timestamp;
use serde::de::DeserializeOwned;
use transmux::StreamingTsDemux;

/// `ms` on the tshttp policy's millisecond clock, as the session's `now`.
fn ts(ms: u64) -> Timestamp {
    Timestamp::from_millis(ms)
}

struct Probe<T>(PhantomData<T>);

trait Fallback {
    const DESERIALIZES: bool = false;
}
impl<T> Fallback for Probe<T> {}

impl<T: DeserializeOwned> Probe<T> {
    const DESERIALIZES: bool = true;
}

#[test]
fn event_is_serialize_only() {
    let flags = [
        Probe::<Event>::DESERIALIZES,
        Probe::<StarveKind>::DESERIALIZES,
        Probe::<Config>::DESERIALIZES,
    ];
    assert_eq!(flags, [false, true, true]);
}

#[test]
fn demux_event_serializes_as_its_bare_tag() {
    let mut d = StreamingTsDemux::new(test_harness::collect::ts_limits());
    let _ = d.feed(&test_fixtures::read("ts/h264-aac.ts"));
    let ev = std::iter::from_fn(|| d.poll_event())
        .next()
        .expect("demuxer emits an event");
    assert_eq!(
        serde_json::to_string(&Event::Demux(Box::new(ev))).expect("serialize"),
        "\"Demux\""
    );
}

#[test]
fn plain_events_serialize_with_their_fields() {
    let mut c = TsHttpClient::with_seed(
        "u",
        crate::test_support::ts_http_config(),
        ts(0),
        ts(0).as_millis(),
    );
    let _ = c.poll();
    c.on_response(404, &[], ts(0));
    let e = c.poll_event().expect("event");
    assert_eq!(
        serde_json::to_string(&e).expect("serialize"),
        "\"NotFound\""
    );
}
