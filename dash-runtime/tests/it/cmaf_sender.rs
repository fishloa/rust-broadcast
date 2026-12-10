//! #4882: the Interface-1 (CMAF ingest) source, driven with FFmpeg's real
//! per-track CMAF (`private/fixtures/dash/ingest-interface2/cap-dash`) into
//! this crate's Interface-1 receiving core, and checked against the request
//! shape §6.2 sets.

use std::time::Duration;

use broadcast_core::stage::{Instant, Stage};
use bytes::Bytes;
use dash_runtime::ingest::cmaf_sender::{
    CmafMedia, CmafNaming, CmafSender, CmafSenderConfig, CmafSenderEvent, CmafTrack,
};
use dash_runtime::ingest::interface2::sender::{ResponseHead, SenderLimits, SenderTimings};
use dash_runtime::ingest::{
    DashifIngestSession, IngestMethod, IngestObject, ObjectKind, RequestMeta, classify,
};
use http::StatusCode;
use media_plane::ingress::SessionEvent;

const POINT: &str = "http://ingest.test/pp/";
const SEG: Duration = Duration::from_secs(2);

fn at(ms: u64) -> Instant {
    Instant::from_millis(ms)
}

fn config(naming: CmafNaming) -> CmafSenderConfig {
    CmafSenderConfig::new(
        url::Url::parse(POINT).unwrap(),
        naming,
        "ua",
        SenderTimings::for_profile(broadcast_core::Profile::Server),
        SenderLimits::for_profile(broadcast_core::Profile::Server),
    )
    .unwrap()
}

fn tracks() -> Vec<CmafTrack> {
    vec![
        CmafTrack::new("v", CmafMedia::Video, 12_800, SEG, 775_078).with_codecs("avc1.42c00d"),
        CmafTrack::new("a", CmafMedia::Audio, 48_000, SEG, 69_000).with_codecs("mp4a.40.2"),
    ]
}

/// The oracle: every request the sender makes is accepted by the
/// Interface-1 receiving core, which publishes both tracks' samples; the
/// requests follow §6.2: the empty probe, the manifest, each track's header
/// before its segments, one segment per body numbered from one up.
#[test]
fn cmaf_push_into_our_interface1_receiver_with_ffmpegs_tracks() {
    let who = "cmaf_push_into_our_interface1_receiver_with_ffmpegs_tracks";
    let dir = "dash/ingest-interface2/cap-dash";
    let Some(log) = test_fixtures::require(&format!("{dir}/requests.jsonl"), who) else {
        return;
    };
    let base = log.parent().unwrap().to_path_buf();
    let read = |name: &str| Bytes::from(std::fs::read(base.join(name)).expect(name));
    let mut s = CmafSender::new(config(CmafNaming::Manifest), tracks(), at(0));
    s.on_header("v", read("body-live__init-stream0.m4s"), at(0));
    s.on_header("a", read("body-live__init-stream1.m4s"), at(0));
    for n in 1..=3 {
        s.on_segment(
            "v",
            read(&format!("body-live__chunk-stream0-{n:05}.m4s")),
            SEG,
            at(0),
        );
        s.on_segment(
            "a",
            read(&format!("body-live__chunk-stream1-{n:05}.m4s")),
            SEG,
            at(0),
        );
    }
    let mut session = DashifIngestSession::new(crate::common::ingest_config());
    let mut sequence = Vec::new();
    while let Some(request) = s.poll(at(0)) {
        let rest = request.url.path().strip_prefix("/pp/").unwrap();
        let path = if rest.is_empty() {
            "/".to_owned()
        } else {
            rest.to_owned()
        };
        let empty = request.body.is_empty();
        let meta = RequestMeta::new(IngestMethod::Put, &path).with_body_empty(empty);
        let kind = classify(&meta, session.grouping().as_ref()).expect("classified");
        sequence.push((kind.clone(), path.clone()));
        session
            .feed(
                IngestObject {
                    kind,
                    bytes: &request.body,
                },
                at(0),
            )
            .unwrap_or_else(|e| panic!("{path}: {e}"));
        s.on_response(request.id, &ResponseHead::new(StatusCode::OK), at(0));
    }
    assert!(matches!(sequence[0].0, ObjectKind::Probe));
    assert!(matches!(sequence[1].0, ObjectKind::Manifest(_)));
    assert_eq!(sequence[1].1, "manifest.mpd");
    for rep in ["v", "a"] {
        let mine: Vec<_> = sequence
            .iter()
            .filter(|(k, _)| match k {
                ObjectKind::Header { representation_id }
                | ObjectKind::Segment {
                    representation_id, ..
                } => representation_id == rep,
                _ => false,
            })
            .collect();
        assert!(matches!(mine[0].0, ObjectKind::Header { .. }), "{rep}");
        let numbers: Vec<u64> = mine[1..]
            .iter()
            .map(|(k, _)| match k {
                ObjectKind::Segment { number, .. } => number.unwrap(),
                _ => panic!("{rep}: a second header"),
            })
            .collect();
        assert_eq!(numbers, [1, 2, 3], "{rep}");
    }
    let mut samples = std::collections::HashMap::new();
    while let Some(event) = session.poll() {
        if let SessionEvent::Sample { track_id, .. } = event {
            *samples.entry(track_id).or_insert(0usize) += 1;
        }
    }
    assert_eq!(samples.len(), 2, "both tracks published: {samples:?}");
}

/// §6.2 item 6: after an error on a track its CMAF header goes up again
/// before the next segment.
#[test]
fn an_error_on_a_track_resends_its_header() {
    let mut s = CmafSender::new(config(CmafNaming::Manifest), tracks()[..1].to_vec(), at(0));
    s.on_header("v", Bytes::from_static(b"head"), at(0));
    s.on_segment("v", Bytes::from_static(b"s1"), SEG, at(0));
    s.on_segment("v", Bytes::from_static(b"s2"), SEG, at(0));
    let mut paths = Vec::new();
    let mut failed = false;
    for step in 0..20 {
        let now = at(step * 1000);
        while let Some(request) = s.poll(now) {
            let path = request.url.path().to_owned();
            let status = if path.ends_with("/1.m4s") && !failed {
                failed = true;
                StatusCode::INTERNAL_SERVER_ERROR
            } else {
                StatusCode::OK
            };
            paths.push(path);
            s.on_response(request.id, &ResponseHead::new(status), now);
        }
    }
    assert_eq!(
        paths,
        [
            "/pp/",
            "/pp/manifest.mpd",
            "/pp/v/init.mp4",
            "/pp/v/1.m4s",
            "/pp/v/init.mp4",
            "/pp/v/1.m4s",
            "/pp/v/2.m4s",
        ]
    );
}

/// §5.3 item 2: a failing segment is resent for three segment durations,
/// then left behind.
#[test]
fn a_failing_segment_is_left_behind_after_three_durations() {
    let mut s = CmafSender::new(config(CmafNaming::Manifest), tracks()[..1].to_vec(), at(0));
    s.on_header("v", Bytes::from_static(b"head"), at(0));
    s.on_segment("v", Bytes::from_static(b"s1"), SEG, at(0));
    let mut attempts = 0;
    for step in 0..20 {
        let now = at(step * 1000);
        while let Some(request) = s.poll(now) {
            let status = if request.url.path().ends_with(".m4s") {
                attempts += 1;
                StatusCode::SERVICE_UNAVAILABLE
            } else {
                StatusCode::OK
            };
            s.on_response(request.id, &ResponseHead::new(status), now);
        }
    }
    assert!((2..=6).contains(&attempts), "{attempts}");
    let events: Vec<_> = std::iter::from_fn(|| s.next_event()).collect();
    assert!(
        events
            .iter()
            .any(|e| matches!(e, CmafSenderEvent::GaveUp { .. }))
    );
}

/// Without a manifest every object of a track goes to `Streams(<id>.<ext>)`
/// (§6.2 items 2 and 9).
#[test]
fn extension_naming_sends_no_manifest() {
    let mut s = CmafSender::new(config(CmafNaming::Streams), tracks(), at(0));
    s.on_header("v", Bytes::from_static(b"hv"), at(0));
    s.on_header("a", Bytes::from_static(b"ha"), at(0));
    s.on_segment("v", Bytes::from_static(b"s"), SEG, at(0));
    s.on_segment("a", Bytes::from_static(b"s"), SEG, at(0));
    let mut paths = Vec::new();
    while let Some(request) = s.poll(at(0)) {
        paths.push(request.url.path().to_owned());
        s.on_response(request.id, &ResponseHead::new(StatusCode::OK), at(0));
    }
    paths.sort();
    assert_eq!(
        paths,
        [
            "/pp/",
            "/pp/Streams(a.cmfa)",
            "/pp/Streams(a.cmfa)",
            "/pp/Streams(v.cmfv)",
            "/pp/Streams(v.cmfv)"
        ]
    );
}

/// The tracks go up in parallel: one request in flight per track.
#[test]
fn tracks_upload_in_parallel() {
    let mut s = CmafSender::new(config(CmafNaming::Streams), tracks(), at(0));
    s.on_header("v", Bytes::from_static(b"hv"), at(0));
    s.on_header("a", Bytes::from_static(b"ha"), at(0));
    s.on_segment("v", Bytes::from_static(b"s"), SEG, at(0));
    s.on_segment("a", Bytes::from_static(b"s"), SEG, at(0));
    let probe = s.poll(at(0)).unwrap();
    assert!(s.poll(at(0)).is_none(), "the probe goes first, alone");
    s.on_response(probe.id, &ResponseHead::new(StatusCode::OK), at(0));
    for _ in 0..2 {
        let header = s.poll(at(0)).unwrap();
        assert!(header.body.starts_with(b"h"), "{}", header.url);
        s.on_response(header.id, &ResponseHead::new(StatusCode::OK), at(0));
    }
    let first = s.poll(at(0)).unwrap();
    let second = s.poll(at(0)).unwrap();
    assert_ne!(first.url.path(), second.url.path());
    assert!(s.poll(at(0)).is_none(), "one in flight per track");
}

/// A 403 stops the session; an unanswerable 401 too.
#[test]
fn an_authentication_failure_stops_the_session() {
    for status in [StatusCode::FORBIDDEN, StatusCode::UNAUTHORIZED] {
        let mut s = CmafSender::new(config(CmafNaming::Streams), tracks(), at(0));
        let probe = s.poll(at(0)).unwrap();
        s.on_response(probe.id, &ResponseHead::new(status), at(0));
        assert!(s.is_stopped(), "{status}");
        assert!(s.poll(at(1)).is_none());
    }
}
