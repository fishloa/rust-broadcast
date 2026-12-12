//! #4880: the Interface-2 sender uploading a DASH presentation, driven into
//! this crate's receiver with FFmpeg's own DASH segments
//! (`private/fixtures/dash/ingest-interface2/cap-dash`) and compared with the
//! request shape FFmpeg used.

use std::time::Duration;

use broadcast_core::ParseWith;
use broadcast_core::stage::Instant;
use broadcast_dash::{Mpd, PresentationType};
use bytes::Bytes;
use dash_runtime::ingest::interface2::receiver::{
    Admission, Receiver, ReceiverConfig, ReceiverLimits, RequestHead, StoreFull,
};
use dash_runtime::ingest::interface2::sender::{
    DashManifest, DeletePolicy, OutgoingSegment, ResponseHead, Sender, SenderConfig, SenderLimits,
    SenderTimings,
};
use http::StatusCode;

const SESSION: &str = "http://ingest.test/live/1765000000/";
const SEG: Duration = Duration::from_secs(2);

fn at(ms: u64) -> Instant {
    Instant::from_millis(ms)
}

fn dash_sender() -> Sender {
    let start = jiff::Timestamp::from_second(1_765_000_000).unwrap();
    Sender::new(
        SenderConfig::new(
            url::Url::parse(SESSION).unwrap(),
            "live",
            "ua",
            SenderTimings::for_profile(broadcast_core::Profile::Server),
            SenderLimits::for_profile(broadcast_core::Profile::Server),
            DeletePolicy::Never,
        )
        .unwrap()
        .with_dash(DashManifest::new(start).with_codecs("avc1.42c00d")),
    )
}

fn mpd_limits() -> broadcast_dash::limits::Limits {
    broadcast_dash::limits::Limits::for_profile(broadcast_core::Profile::Server)
}

fn kind_of(path: &str) -> &'static str {
    if path.ends_with(".mpd") {
        "manifest"
    } else if path.ends_with(".init") || path.contains("init-") {
        "init"
    } else {
        "segment"
    }
}

/// The oracle: FFmpeg's DASH video init and chunks go up through the sender
/// into the receiver; every request is admitted, the receiver holds FFmpeg's
/// bytes, every MPD parses, names only objects already held, and protects
/// its initialization segment; the request kinds are FFmpeg's, the manifest
/// re-sent after each segment as FFmpeg re-sends it.
#[test]
fn dash_push_into_our_receiver_with_ffmpegs_segments() {
    let who = "dash_push_into_our_receiver_with_ffmpegs_segments";
    let dir = "dash/ingest-interface2/cap-dash";
    let Some(log) = test_fixtures::require(&format!("{dir}/requests.jsonl"), who) else {
        return;
    };
    let base = log.parent().unwrap().to_path_buf();
    let read = |name: &str| Bytes::from(std::fs::read(base.join(name)).expect(name));
    let mut ffmpeg_kinds: Vec<&'static str> = std::fs::read_to_string(&log)
        .unwrap()
        .lines()
        .map(|line| {
            let v: serde_json::Value = serde_json::from_str(line).unwrap();
            assert_eq!(v["method"], "PUT");
            kind_of(v["path"].as_str().unwrap())
        })
        .collect();
    ffmpeg_kinds.sort_unstable();
    ffmpeg_kinds.dedup();

    let limits = ReceiverLimits::for_profile(broadcast_core::Profile::Server);
    let mut rx =
        Receiver::new(ReceiverConfig::new("/live/1765000000", limits, StoreFull::Refuse).unwrap());
    let mut s = dash_sender();
    s.on_init(read("body-live__init-stream0.m4s"), at(0));
    let chunks: Vec<Bytes> = (1..=4)
        .map(|n| read(&format!("body-live__chunk-stream0-{n:05}.m4s")))
        .collect();
    for chunk in &chunks {
        s.on_segment(OutgoingSegment::new(chunk.clone(), SEG), at(0));
    }
    let mut kinds = Vec::new();
    let mut manifests = 0;
    while let Some(request) = s.poll(at(0)) {
        let path = request.url.path().to_owned();
        kinds.push(kind_of(&path));
        let mut head = RequestHead::new(&request.method, &path);
        if let Some(content_type) = request.content_type {
            head = head.with_content_type(content_type);
        }
        let Ok(Admission::Store(ticket)) = rx.admit(&head) else {
            panic!("{path} refused");
        };
        let stored = rx.store(ticket, request.body.clone()).unwrap();
        if path.ends_with(".mpd") {
            manifests += 1;
            assert!(!stored.manifest_unreadable, "{path}");
            let mpd = Mpd::parse_with(&request.body, &mpd_limits()).expect("MPD parses");
            assert_eq!(mpd.kind, PresentationType::Dynamic);
            let rep = &mpd.periods[0].adaptation_sets[0].representations[0];
            let list = rep.segment.list.as_ref().expect("SegmentList");
            for url in &list.urls {
                let name = url.media.as_deref().unwrap();
                assert!(
                    rx.fetch(&format!("/live/1765000000/{name}")).is_ok(),
                    "{name}"
                );
            }
            let init = list.multi.base.initialization.as_ref().unwrap();
            let init = init.source_url.as_deref().unwrap();
            assert!(rx.fetch(&format!("/live/1765000000/{init}")).is_ok());
            assert!(rep.bandwidth > 0);
            assert_eq!(
                rep.common.codecs.as_deref(),
                Some("avc1.42C00D"),
                "read from the init"
            );
        }
        s.on_response(request.id, &ResponseHead::new(stored.status()), at(0));
    }
    assert_eq!(manifests, chunks.len(), "the MPD follows each segment");
    let mut ours = kinds.clone();
    ours.sort_unstable();
    ours.dedup();
    assert_eq!(ours, ffmpeg_kinds);
    for (n, chunk) in chunks.iter().enumerate() {
        let held = rx
            .fetch(&format!("/live/1765000000/segment-{}.m4s", n + 1))
            .unwrap();
        assert_eq!(held.bytes(), chunk);
        assert_eq!(held.content_type(), "video/iso.segment");
    }
    assert_eq!(
        rx.fetch("/live/1765000000/live.mpd")
            .unwrap()
            .content_type(),
        "application/dash+xml"
    );
}

/// A segment given up leaves a gap: the next `S` carries its own `@t`.
#[test]
fn a_given_up_segment_leaves_a_timeline_gap() {
    let mut s = dash_sender();
    for _ in 0..3 {
        s.on_segment(OutgoingSegment::new(Bytes::from_static(b"seg"), SEG), at(0));
    }
    let mut first_segment = true;
    let mut last = Bytes::new();
    while let Some(request) = s.poll(at(0)) {
        let status = if request.url.path().ends_with("segment-1.m4s") && first_segment {
            first_segment = false;
            StatusCode::BAD_REQUEST
        } else {
            StatusCode::OK
        };
        if request.url.path().ends_with(".mpd") {
            last = request.body.clone();
        }
        s.on_response(request.id, &ResponseHead::new(status), at(0));
    }
    let mpd = Mpd::parse_with(&last, &mpd_limits()).unwrap();
    let list = mpd.periods[0].adaptation_sets[0].representations[0]
        .segment
        .list
        .clone()
        .unwrap();
    let entries = list.multi.timeline.unwrap().entries;
    let names: Vec<_> = list.urls.iter().map(|u| u.media.clone().unwrap()).collect();
    assert_eq!(names, ["segment-0.m4s", "segment-2.m4s"]);
    assert_eq!(entries[0].t, Some(0));
    assert_eq!(
        entries[1].t,
        Some(4000),
        "segment-1's two seconds are missing"
    );
}

/// The end of the stream turns the MPD static with its duration.
#[test]
fn the_end_of_the_stream_makes_the_mpd_static() {
    let mut s = dash_sender();
    s.on_segment(OutgoingSegment::new(Bytes::from_static(b"seg"), SEG), at(0));
    s.on_end(at(0));
    let mut last = Bytes::new();
    while let Some(request) = s.poll(at(0)) {
        if request.url.path().ends_with(".mpd") {
            last = request.body.clone();
        }
        s.on_response(request.id, &ResponseHead::new(StatusCode::OK), at(0));
    }
    let mpd = Mpd::parse_with(&last, &mpd_limits()).unwrap();
    assert_eq!(mpd.kind, PresentationType::Static);
    assert_eq!(mpd.media_presentation_duration, Some(SEG));
}
