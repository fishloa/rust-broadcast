//! #4881: an Interface-2 object is served while its chunked upload is still
//! arriving, through the bounded in-progress upload of the receiver.

use bytes::Bytes;
use dash_runtime::ingest::interface2::receiver::{
    Admission, ReadSource, Receiver, ReceiverConfig, ReceiverLimits, Refusal, RequestHead,
    StoreFull, StoreTicket,
};
use http::Method;

fn receiver(limits: ReceiverLimits) -> Receiver {
    Receiver::new(ReceiverConfig::new("/live", limits, StoreFull::Refuse).unwrap())
}

fn limits() -> ReceiverLimits {
    ReceiverLimits::for_profile(broadcast_core::Profile::Server)
}

fn ticket(rx: &Receiver, path: &str) -> StoreTicket {
    let Ok(Admission::Store(ticket)) = rx.admit(&RequestHead::new(&Method::PUT, path)) else {
        panic!("{path} not admitted");
    };
    ticket
}

fn finish_and_commit(rx: &mut Receiver, id: dash_runtime::ingest::interface2::receiver::UploadId) {
    let (ticket, body) = rx.finish(id).unwrap();
    let prepared = rx.config().prepare(ticket, body).unwrap();
    rx.commit(prepared).unwrap();
}

#[test]
fn a_growing_object_is_served_as_it_arrives() {
    let mut rx = receiver(limits());
    let t = ticket(&rx, "/live/s.m4s");
    let id = rx.begin(t).unwrap();
    rx.append(id, Bytes::from_static(b"ab")).unwrap();
    let first = rx.read_at("/live/s.m4s", 0).unwrap();
    assert_eq!(first.bytes.as_ref(), b"ab");
    assert_eq!(first.source, ReadSource::Growing(id));
    assert_eq!(first.content_type, "video/iso.segment");
    rx.append(id, Bytes::from_static(b"cd")).unwrap();
    assert_eq!(rx.read_at("/live/s.m4s", 2).unwrap().bytes.as_ref(), b"cd");
    let (ticket, body) = rx.finish(id).unwrap();
    assert_eq!(
        rx.read_at("/live/s.m4s", 0).unwrap().bytes.as_ref(),
        b"abcd"
    );
    let prepared = rx.config().prepare(ticket, body).unwrap();
    rx.commit(prepared).unwrap();
    let done = rx.read_at("/live/s.m4s", 1).unwrap();
    assert_eq!(done.bytes.as_ref(), b"bcd");
    assert_eq!(done.source, ReadSource::Complete);
}

#[test]
fn a_complete_object_is_served_while_its_replacement_uploads() {
    let mut rx = receiver(limits());
    let t = ticket(&rx, "/live/p.m3u8");
    rx.store(t, Bytes::from_static(b"#EXTM3U\n")).unwrap();
    let t = ticket(&rx, "/live/p.m3u8");
    let id = rx.begin(t).unwrap();
    rx.append(id, Bytes::from_static(b"#EXT")).unwrap();
    let read = rx.read_at("/live/p.m3u8", 0).unwrap();
    assert_eq!(read.bytes.as_ref(), b"#EXTM3U\n");
    assert_eq!(read.source, ReadSource::Complete);
}

#[test]
fn an_aborted_upload_is_gone() {
    let mut rx = receiver(limits());
    let t = ticket(&rx, "/live/s.m4s");
    let id = rx.begin(t).unwrap();
    rx.append(id, Bytes::from_static(b"ab")).unwrap();
    rx.abort(id);
    assert_eq!(rx.read_at("/live/s.m4s", 0).unwrap_err(), Refusal::NotFound);
    assert_eq!(
        rx.append(id, Bytes::from_static(b"x")).unwrap_err(),
        Refusal::NotFound
    );
    assert!(rx.is_empty());
}

#[test]
fn uploads_in_progress_are_bounded_in_number_and_size() {
    let mut rx = receiver(limits().with_max_uploads(1).with_max_object_bytes(4));
    let a = rx.begin(ticket(&rx, "/live/a.m4s")).unwrap();
    let refused = rx.begin(ticket(&rx, "/live/b.m4s")).unwrap_err();
    assert_eq!(refused, Refusal::TooManyUploads);
    assert_eq!(refused.status(), http::StatusCode::SERVICE_UNAVAILABLE);
    rx.append(a, Bytes::from_static(b"1234")).unwrap();
    assert!(matches!(
        rx.append(a, Bytes::from_static(b"5")),
        Err(Refusal::ObjectTooLarge(_))
    ));
    assert_eq!(rx.read_at("/live/a.m4s", 0).unwrap_err(), Refusal::NotFound);
    assert!(
        rx.begin(ticket(&rx, "/live/b.m4s")).is_ok(),
        "the dropped upload freed its place"
    );
}

/// FFmpeg's recorded low-latency DASH session (chunked PUTs), replayed in
/// 4 KiB pieces with a reader following each object: every reader sees
/// bytes before the upload finishes and ends with exactly FFmpeg's bytes.
#[test]
fn ffmpeg_low_latency_dash_session_is_served_while_it_uploads() {
    let who = "ffmpeg_low_latency_dash_session_is_served_while_it_uploads";
    let dir = "dash/ingest-interface2/cap-dash";
    let Some(log) = test_fixtures::require(&format!("{dir}/requests.jsonl"), who) else {
        return;
    };
    let base = log.parent().unwrap().to_path_buf();
    let mut rx = receiver(limits());
    let mut early_reads = 0;
    for line in std::fs::read_to_string(&log).unwrap().lines() {
        let v: serde_json::Value = serde_json::from_str(line).unwrap();
        let path = v["path"].as_str().unwrap();
        if path.ends_with(".mpd") {
            continue;
        }
        let file = base.join(format!(
            "body-{}",
            path.trim_start_matches('/').replace('/', "__")
        ));
        let body = std::fs::read(&file).unwrap();
        let id = rx.begin(ticket(&rx, path)).unwrap();
        let mut seen = Vec::new();
        for piece in body.chunks(4096) {
            rx.append(id, Bytes::copy_from_slice(piece)).unwrap();
            let read = rx.read_at(path, seen.len()).unwrap();
            assert_eq!(read.source, ReadSource::Growing(id));
            early_reads += usize::from(!read.bytes.is_empty());
            seen.extend_from_slice(&read.bytes);
        }
        finish_and_commit(&mut rx, id);
        seen.extend_from_slice(&rx.read_at(path, seen.len()).unwrap().bytes);
        assert_eq!(seen, body, "{path}");
    }
    assert!(early_reads > 10, "{early_reads}");
}
