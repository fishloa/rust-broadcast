//! DASH-IF Live Media Ingest Interface-2, both ends in one process: a
//! [`Sender`] uploads an initialization segment and three segments, and each
//! request it asks for is answered by a [`Receiver`] instead of a network.
//!
//! ```text
//! cargo run -p dash-runtime --example interface2_loopback
//! ```

use std::time::Duration;

use broadcast_core::Profile;
use broadcast_core::stage::Instant;
use bytes::Bytes;
use dash_runtime::ingest::interface2::receiver::{
    Admission, Receiver, ReceiverConfig, ReceiverLimits, RequestHead, StoreFull,
};
use dash_runtime::ingest::interface2::sender::{
    DeletePolicy, OutgoingSegment, ResponseHead, Sender, SenderConfig, SenderLimits, SenderTimings,
};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let publishing_point = url::Url::parse("http://receiver.example/live")?;
    let started = jiff::Timestamp::from_second(1_765_000_000)?;
    let session = SenderConfig::session_url_at(&publishing_point, started)?;
    let mut sender = Sender::new(SenderConfig::new(
        session,
        "media",
        "interface2-loopback/1",
        SenderTimings::for_profile(Profile::Device).with_connect_timeout(Duration::from_secs(4)),
        SenderLimits::for_profile(Profile::Device).with_window_segments(6),
        DeletePolicy::After(Duration::from_secs(30)),
    )?);
    let mut receiver = Receiver::new(ReceiverConfig::new(
        "/live",
        ReceiverLimits::for_profile(Profile::Device).with_max_objects(512),
        StoreFull::Refuse,
    )?);

    let now = Instant::from_millis(0);
    sender.on_init(Bytes::from_static(b"ftyp+moov"), now);
    for n in 0..3u8 {
        let segment = OutgoingSegment::new(Bytes::from(vec![n; 16]), Duration::from_secs(2));
        sender.on_segment(segment, now);
    }
    sender.on_end(now);

    while let Some(request) = sender.poll(now) {
        let path = request.url.path().to_owned();
        let mut head = RequestHead::new(&request.method, &path);
        if let Some(content_type) = request.content_type {
            head = head.with_content_type(content_type);
        }
        let status = match receiver.admit(&head) {
            Ok(Admission::Store(ticket)) => match receiver.store(ticket, request.body.clone()) {
                Ok(stored) => stored.status(),
                Err(refusal) => refusal.status(),
            },
            Ok(Admission::Delete { path }) => receiver.delete(&path).status(),
            Ok(_) => http::StatusCode::METHOD_NOT_ALLOWED,
            Err(refusal) => refusal.status(),
        };
        println!("{} {path} -> {status}", request.method);
        sender.on_response(request.id, &ResponseHead::new(status), now);
    }

    let playlist = receiver.fetch("/live/1765000000/media.m3u8")?;
    println!("{}", String::from_utf8_lossy(playlist.bytes()));
    Ok(())
}
