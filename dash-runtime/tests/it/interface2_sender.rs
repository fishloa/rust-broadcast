//! One test per Interface-2 ingest-source rule (DASH-IF Live Media Ingest
//! v1.3 §5.1, §5.2 item 8, §5.3 items 1 and 6, §7.1.1, §7.1.2, §7.1.3,
//! §7.3.4), and the oracle: the sender driven into this crate's own
//! receiver with FFmpeg's real HLS segments, compared with the request shape
//! FFmpeg itself used (`private/fixtures/dash/ingest-interface2/cap-hls`).

use std::time::Duration;

use broadcast_core::stage::Instant;
use bytes::Bytes;
use dash_runtime::ingest::interface2::receiver::{
    Admission, Receiver, ReceiverConfig, ReceiverLimits, RequestHead, StoreFull,
};
use dash_runtime::ingest::interface2::sender::{
    DeletePolicy, GiveUpCause, ObjectKind, OutboundRequest, OutgoingSegment, ResponseHead, Sender,
    SenderConfig, SenderConfigError, SenderEvent, SenderLimits, SenderTimings, TransportFailure,
};
use http::{Method, StatusCode};
use url::Url;

const SESSION: &str = "http://ingest.test/live/1765000000/";
const UA: &str = "rust-broadcast-test/1";
const SEG: Duration = Duration::from_secs(2);

fn limits() -> SenderLimits {
    SenderLimits::for_profile(broadcast_core::Profile::Server)
}

fn timings() -> SenderTimings {
    SenderTimings::for_profile(broadcast_core::Profile::Server)
}

fn sender_with(limits: SenderLimits, delete: DeletePolicy) -> Sender {
    Sender::new(
        SenderConfig::new(
            Url::parse(SESSION).unwrap(),
            "live",
            UA,
            timings(),
            limits,
            delete,
        )
        .unwrap(),
    )
}

fn sender() -> Sender {
    sender_with(limits(), DeletePolicy::Never)
}

fn at(secs: u64) -> Instant {
    Instant::from_millis(secs * 1000)
}

fn seg(byte: u8) -> OutgoingSegment {
    OutgoingSegment::new(Bytes::from(vec![byte; 4]), SEG)
}

fn name(request: &OutboundRequest) -> String {
    request
        .url
        .as_str()
        .strip_prefix(SESSION)
        .unwrap_or(request.url.as_str())
        .to_owned()
}

/// Answer every due request with 200 until none is due at `now`; the names
/// in order.
fn drain_ok(sender: &mut Sender, now: Instant) -> Vec<String> {
    let mut names = Vec::new();
    while let Some(request) = sender.poll(now) {
        names.push(name(&request));
        sender.on_response(request.id, &ResponseHead::new(StatusCode::OK), now);
    }
    names
}

fn events(sender: &mut Sender) -> Vec<SenderEvent> {
    std::iter::from_fn(|| sender.next_event()).collect()
}

fn playlist(sender: &Sender) -> String {
    sender.render_playlist()
}

#[test]
fn objects_go_up_in_the_7_3_4_order_one_at_a_time() {
    let mut s = sender();
    s.on_init(Bytes::from_static(b"init"), at(0));
    s.on_segment(seg(1), at(0));
    s.on_segment(seg(2), at(0));
    let first = s.poll(at(0)).unwrap();
    assert!(s.poll(at(0)).is_none(), "one request in flight at a time");
    s.on_response(first.id, &ResponseHead::new(StatusCode::OK), at(0));
    assert_eq!(
        drain_ok(&mut s, at(0)),
        ["segment-1.m4s", "live.m3u8", "segment-2.m4s", "live.m3u8"]
    );
    assert_eq!(name(&first), "init-0.init");
}

#[test]
fn every_request_has_its_table6_type_the_user_agent_and_a_deadline() {
    let mut s = sender();
    s.on_init(Bytes::from_static(b"init"), at(0));
    s.on_segment(seg(1), at(0));
    let mut seen = Vec::new();
    while let Some(request) = s.poll(at(3)) {
        assert_eq!(request.method, Method::PUT);
        assert_eq!(request.user_agent, UA);
        assert_eq!(request.connect_timeout, timings().connect_timeout);
        assert_eq!(request.deadline, at(3).checked_add(SEG));
        seen.push((name(&request), request.content_type));
        s.on_response(request.id, &ResponseHead::new(StatusCode::CREATED), at(3));
    }
    assert_eq!(
        seen,
        [
            ("init-0.init".to_owned(), Some("video/mp4")),
            ("segment-1.m4s".to_owned(), Some("video/iso.segment")),
            ("live.m3u8".to_owned(), Some("application/x-mpegURL")),
        ]
    );
}

#[test]
fn object_names_are_unique_and_end_in_an_increasing_number() {
    let mut s = sender();
    s.on_init(Bytes::from_static(b"a"), at(0));
    s.on_segment(seg(1), at(0));
    s.on_init(Bytes::from_static(b"b"), at(0));
    s.on_segment(seg(2), at(0));
    let names: Vec<String> = drain_ok(&mut s, at(0))
        .into_iter()
        .filter(|n| n != "live.m3u8")
        .collect();
    assert_eq!(
        names,
        [
            "init-0.init",
            "segment-1.m4s",
            "init-2.init",
            "segment-3.m4s"
        ]
    );
    let text = playlist(&s);
    assert!(text.contains("#EXT-X-MAP:URI=\"init-0.init\"\n#EXTINF:2"));
    assert!(text.contains("#EXT-X-MAP:URI=\"init-2.init\"\n#EXTINF:2"));
}

#[test]
fn the_playlist_lists_the_uploaded_window() {
    let mut s = sender();
    s.on_init(Bytes::from_static(b"i"), at(0));
    s.on_segment(
        OutgoingSegment::new(Bytes::from_static(b"x"), Duration::from_millis(2_100)),
        at(0),
    );
    drain_ok(&mut s, at(0));
    let text = playlist(&s);
    assert!(text.starts_with("#EXTM3U\n"));
    assert!(text.contains("#EXT-X-TARGETDURATION:3\n"));
    assert!(!text.contains("#EXT-X-MEDIA-SEQUENCE:1"));
    assert!(text.contains("#EXTINF:2.1"));
    assert!(text.contains("segment-1.m4s"));
    assert!(!text.contains("#EXT-X-ENDLIST"));
    s.on_end(at(1));
    assert_eq!(drain_ok(&mut s, at(1)), ["live.m3u8"]);
    assert!(playlist(&s).contains("#EXT-X-ENDLIST"));
}

#[test]
fn a_failed_segment_is_retried_until_its_duration_passes_then_left_as_a_discontinuity() {
    let mut s = sender();
    s.on_segment(seg(1), at(0));
    s.on_segment(seg(2), at(0));
    let request = s.poll(at(0)).unwrap();
    s.on_response(
        request.id,
        &ResponseHead::new(StatusCode::SERVICE_UNAVAILABLE),
        at(0),
    );
    assert!(s.poll(at(0)).is_none(), "the retry waits its interval");
    assert_eq!(s.next_deadline(), Some(at(1)));
    let retry = s.poll(at(1)).unwrap();
    assert_eq!(name(&retry), "segment-0.m4s");
    s.on_failure(retry.id, TransportFailure::Aborted, at(2));
    assert_eq!(
        events(&mut s),
        [SenderEvent::GaveUp {
            kind: ObjectKind::Segment,
            url: Url::parse(SESSION).unwrap().join("segment-0.m4s").unwrap(),
            cause: GiveUpCause::Expired,
        }]
    );
    assert_eq!(
        drain_ok(&mut s, at(2)),
        ["segment-1.m4s", "live.m3u8", "segment-0.m4s"]
    );
    let text = playlist(&s);
    assert!(
        !text.contains("segment-0.m4s"),
        "a given-up segment is not listed"
    );
    assert!(text.contains("#EXT-X-DISCONTINUITY\n#EXTINF:2"));
    assert!(events(&mut s).contains(&SenderEvent::LateUploaded {
        url: Url::parse(SESSION).unwrap().join("segment-0.m4s").unwrap(),
    }));
}

#[test]
fn a_failed_playlist_is_retried_and_superseded_by_the_next_segment() {
    let mut s = sender();
    s.on_segment(seg(1), at(0));
    let request = s.poll(at(0)).unwrap();
    s.on_response(request.id, &ResponseHead::new(StatusCode::OK), at(0));
    let list = s.poll(at(0)).unwrap();
    assert_eq!(name(&list), "live.m3u8");
    s.on_failure(list.id, TransportFailure::Timeout, at(0));
    let again = s.poll(at(1)).unwrap();
    assert_eq!(
        name(&again),
        "live.m3u8",
        "a manifest is retried (§7.1.3 1a)"
    );
    s.on_segment(seg(2), at(1));
    s.on_response(again.id, &ResponseHead::new(StatusCode::BAD_GATEWAY), at(1));
    assert!(events(&mut s).iter().any(|e| matches!(
        e,
        SenderEvent::GaveUp {
            kind: ObjectKind::Playlist,
            cause: GiveUpCause::Superseded,
            ..
        }
    )));
    assert_eq!(drain_ok(&mut s, at(1)), ["segment-1.m4s", "live.m3u8"]);
}

#[test]
fn a_403_stops_the_session_once_its_retries_are_spent() {
    let mut s = sender_with(limits().with_client_error_retries(1), DeletePolicy::Never);
    s.on_segment(seg(1), at(0));
    let request = s.poll(at(0)).unwrap();
    s.on_response(request.id, &ResponseHead::new(StatusCode::FORBIDDEN), at(0));
    let retry = s.poll(at(1)).expect("one retry");
    s.on_response(retry.id, &ResponseHead::new(StatusCode::FORBIDDEN), at(1));
    assert!(s.is_stopped());
    assert_eq!(
        events(&mut s),
        [SenderEvent::Stopped {
            status: StatusCode::FORBIDDEN
        }]
    );
    s.on_segment(seg(2), at(2));
    assert!(s.poll(at(9)).is_none());
    assert_eq!(s.next_deadline(), None);
}

#[test]
fn a_403_with_no_retries_stops_at_once() {
    let mut s = sender();
    s.on_segment(seg(1), at(0));
    let request = s.poll(at(0)).unwrap();
    s.on_response(request.id, &ResponseHead::new(StatusCode::FORBIDDEN), at(0));
    assert!(s.is_stopped());
}

#[test]
fn a_400_gives_the_object_up_and_the_stream_goes_on() {
    let mut s = sender();
    s.on_segment(seg(1), at(0));
    s.on_segment(seg(2), at(0));
    let request = s.poll(at(0)).unwrap();
    s.on_response(
        request.id,
        &ResponseHead::new(StatusCode::BAD_REQUEST),
        at(0),
    );
    assert!(!s.is_stopped());
    assert!(events(&mut s).iter().any(|e| matches!(
        e,
        SenderEvent::GaveUp {
            cause: GiveUpCause::Refused(StatusCode::BAD_REQUEST),
            ..
        }
    )));
    let names = drain_ok(&mut s, at(0));
    assert_eq!(
        names[..2],
        ["segment-1.m4s".to_owned(), "live.m3u8".to_owned()]
    );
    assert!(playlist(&s).contains("#EXT-X-DISCONTINUITY"));
}

#[test]
fn a_redirect_is_followed_to_its_location_within_the_bound() {
    let mut s = sender_with(limits().with_max_redirects(1), DeletePolicy::Never);
    s.on_segment(seg(1), at(0));
    let request = s.poll(at(0)).unwrap();
    s.on_response(
        request.id,
        &ResponseHead::new(StatusCode::TEMPORARY_REDIRECT).with_location("/in/segment-0.m4s"),
        at(0),
    );
    let moved = s.poll(at(0)).unwrap();
    assert_eq!(moved.url.as_str(), "http://ingest.test/in/segment-0.m4s");
    assert_eq!(moved.body, request.body);
    s.on_response(
        moved.id,
        &ResponseHead::new(StatusCode::PERMANENT_REDIRECT).with_location("x.m4s"),
        at(0),
    );
    assert!(events(&mut s).iter().any(|e| matches!(
        e,
        SenderEvent::GaveUp {
            cause: GiveUpCause::TooManyRedirects,
            ..
        }
    )));
}

#[test]
fn a_redirect_without_a_location_is_given_up() {
    let mut s = sender();
    s.on_segment(seg(1), at(0));
    let request = s.poll(at(0)).unwrap();
    s.on_response(request.id, &ResponseHead::new(StatusCode::FOUND), at(0));
    assert!(events(&mut s).iter().any(|e| matches!(
        e,
        SenderEvent::GaveUp {
            cause: GiveUpCause::NoLocation,
            ..
        }
    )));
}

#[test]
fn segments_leaving_the_window_are_deleted_after_the_policy_wait() {
    let mut s = sender_with(
        limits().with_window_segments(2),
        DeletePolicy::After(Duration::from_secs(5)),
    );
    for n in 0..3 {
        s.on_segment(seg(n), at(0));
    }
    drain_ok(&mut s, at(0));
    let text = playlist(&s);
    assert!(text.contains("#EXT-X-MEDIA-SEQUENCE:1"));
    assert!(!text.contains("segment-0.m4s"));
    assert_eq!(s.next_deadline(), Some(at(5)));
    assert!(s.poll(at(4)).is_none());
    let delete = s.poll(at(5)).unwrap();
    assert_eq!(delete.method, Method::DELETE);
    assert_eq!(name(&delete), "segment-0.m4s");
    assert!(delete.body.is_empty());
    s.on_response(delete.id, &ResponseHead::new(StatusCode::OK), at(5));
    assert!(events(&mut s).contains(&SenderEvent::Deleted { url: delete.url }));
}

#[test]
fn with_delete_never_nothing_is_deleted() {
    let mut s = sender_with(limits().with_window_segments(1), DeletePolicy::Never);
    for n in 0..3 {
        s.on_segment(seg(n), at(0));
    }
    drain_ok(&mut s, at(0));
    assert!(s.poll(at(1_000)).is_none());
}

#[test]
fn a_failed_delete_is_reported_and_not_retried() {
    let mut s = sender_with(
        limits().with_window_segments(1),
        DeletePolicy::After(Duration::ZERO),
    );
    s.on_segment(seg(0), at(0));
    s.on_segment(seg(1), at(0));
    for _ in 0..4 {
        let r = s.poll(at(0)).unwrap();
        s.on_response(r.id, &ResponseHead::new(StatusCode::OK), at(0));
    }
    let delete = s.poll(at(0)).unwrap();
    assert_eq!(delete.method, Method::DELETE);
    s.on_response(delete.id, &ResponseHead::new(StatusCode::NOT_FOUND), at(0));
    assert!(events(&mut s).contains(&SenderEvent::DeleteFailed { url: delete.url }));
    assert!(s.poll(at(10)).is_none());
}

#[test]
fn a_discontinuity_leaving_the_window_counts_in_the_discontinuity_sequence() {
    let mut s = sender_with(limits().with_window_segments(1), DeletePolicy::Never);
    s.on_segment(seg(0).with_discontinuous(true), at(0));
    s.on_segment(seg(1), at(0));
    drain_ok(&mut s, at(0));
    assert!(playlist(&s).contains("#EXT-X-DISCONTINUITY-SEQUENCE:1"));
}

#[test]
fn an_overfull_queue_gives_up_the_oldest_waiting_segment() {
    let mut s = sender_with(limits().with_max_queued(2), DeletePolicy::Never);
    s.on_init(Bytes::from_static(b"i"), at(0));
    s.on_segment(seg(1), at(0));
    s.on_segment(seg(2), at(0));
    assert!(events(&mut s).iter().any(|e| matches!(
        e,
        SenderEvent::GaveUp {
            kind: ObjectKind::Segment,
            cause: GiveUpCause::QueueFull,
            ..
        }
    )));
    let names = drain_ok(&mut s, at(0));
    assert_eq!(
        names[..3],
        [
            "init-0.init".to_owned(),
            "segment-2.m4s".to_owned(),
            "live.m3u8".to_owned()
        ]
    );
}

#[test]
fn the_backlog_drops_its_oldest_past_its_bound() {
    let mut s = sender_with(limits().with_max_backlog(1), DeletePolicy::Never);
    s.on_segment(seg(1), at(0));
    s.on_segment(seg(2), at(0));
    for _ in 0..2 {
        let r = s.poll(at(0)).unwrap();
        s.on_response(r.id, &ResponseHead::new(StatusCode::BAD_REQUEST), at(0));
    }
    assert!(
        events(&mut s)
            .iter()
            .any(|e| matches!(e, SenderEvent::BacklogDropped { .. }))
    );
}

#[test]
fn a_stale_response_is_ignored() {
    let mut s = sender();
    s.on_segment(seg(1), at(0));
    let r = s.poll(at(0)).unwrap();
    s.on_response(r.id, &ResponseHead::new(StatusCode::OK), at(0));
    s.on_response(r.id, &ResponseHead::new(StatusCode::FORBIDDEN), at(0));
    assert!(!s.is_stopped());
}

#[test]
fn an_invalid_configuration_is_refused() {
    let new = |url: &str, name: &str, limits: SenderLimits| {
        SenderConfig::new(
            Url::parse(url).unwrap(),
            name,
            UA,
            timings(),
            limits,
            DeletePolicy::Never,
        )
    };
    assert_eq!(
        new("http://h/live", "p", limits()).unwrap_err(),
        SenderConfigError::InvalidSessionUrl
    );
    assert_eq!(
        new("ftp://h/live/", "p", limits()).unwrap_err(),
        SenderConfigError::InvalidSessionUrl
    );
    assert_eq!(
        new(SESSION, "a/b", limits()).unwrap_err(),
        SenderConfigError::InvalidPlaylistName
    );
    assert_eq!(
        new(SESSION, "", limits()).unwrap_err(),
        SenderConfigError::InvalidPlaylistName
    );
    assert_eq!(
        new(SESSION, "p", limits().with_window_segments(0)).unwrap_err(),
        SenderConfigError::EmptyWindow
    );
}

/// The oracle: FFmpeg's own HLS Interface-2 segments go through the sender
/// into this crate's receiver. Every request is admitted, no playlist names
/// an object before it arrived (§7.3.4), the receiver holds FFmpeg's bytes
/// exactly, and the sequence of object kinds is FFmpeg's own: init, then
/// each segment followed by the playlist.
#[test]
fn sender_into_receiver_follows_ffmpegs_request_shape_with_ffmpegs_segments() {
    let who = "sender_into_receiver_follows_ffmpegs_request_shape_with_ffmpegs_segments";
    let dir = "dash/ingest-interface2/cap-hls";
    let Some(log) = test_fixtures::require(&format!("{dir}/requests.jsonl"), who) else {
        return;
    };
    let base = log.parent().unwrap().to_path_buf();
    let read = |name: &str| Bytes::from(std::fs::read(base.join(name)).expect(name));
    let ffmpeg_kinds: Vec<&'static str> = std::fs::read_to_string(&log)
        .unwrap()
        .lines()
        .map(|line| {
            let v: serde_json::Value = serde_json::from_str(line).unwrap();
            assert_eq!(v["method"], "PUT");
            kind_of(v["path"].as_str().unwrap())
        })
        .collect();

    let limits = ReceiverLimits::for_profile(broadcast_core::Profile::Server);
    let mut rx =
        Receiver::new(ReceiverConfig::new("/live/1765000000", limits, StoreFull::Refuse).unwrap());
    let mut s = sender();
    s.on_init(read("body-live__init.mp4"), at(0));
    let segments: Vec<Bytes> = (0..4)
        .map(|n| read(&format!("body-live__index{n}.m4s")))
        .collect();
    for segment in &segments {
        s.on_segment(OutgoingSegment::new(segment.clone(), SEG), at(0));
    }
    let mut ours = Vec::new();
    while let Some(request) = s.poll(at(0)) {
        let path = request.url.path().to_owned();
        ours.push(kind_of(&path));
        let mut head = RequestHead::new(&request.method, &path);
        if let Some(content_type) = request.content_type {
            head = head.with_content_type(content_type);
        }
        let Ok(Admission::Store(ticket)) = rx.admit(&head) else {
            panic!("{path} refused");
        };
        let stored = rx.store(ticket, request.body.clone()).unwrap();
        assert!(stored.missing_references.is_empty(), "{path}");
        s.on_response(request.id, &ResponseHead::new(stored.status()), at(0));
    }
    assert_eq!(ours, ffmpeg_kinds);
    for (n, segment) in segments.iter().enumerate() {
        let held = rx
            .fetch(&format!("/live/1765000000/segment-{}.m4s", n + 1))
            .unwrap();
        assert_eq!(held.bytes(), segment);
    }
    assert_eq!(
        rx.fetch("/live/1765000000/init-0.init").unwrap().bytes(),
        &read("body-live__init.mp4")
    );
}

fn kind_of(path: &str) -> &'static str {
    if path.ends_with(".m3u8") {
        "playlist"
    } else if path.ends_with(".init") || path.ends_with("init.mp4") {
        "init"
    } else {
        "segment"
    }
}

#[test]
fn the_session_url_adds_the_start_time_as_a_directory() {
    let started = jiff::Timestamp::from_second(1_765_000_000).unwrap();
    for point in ["http://h/live", "http://h/live/"] {
        let url = SenderConfig::session_url_at(&Url::parse(point).unwrap(), started).unwrap();
        assert_eq!(url.as_str(), "http://h/live/1765000000/");
    }
    assert_eq!(
        SenderConfig::session_url_at(&Url::parse("rtmp://h/live").unwrap(), started).unwrap_err(),
        SenderConfigError::InvalidSessionUrl
    );
}

#[test]
fn the_end_of_the_stream_is_written_only_after_the_last_segment() {
    let mut s = sender();
    s.on_segment(seg(1), at(0));
    s.on_segment(seg(2), at(0));
    s.on_end(at(0));
    let mut bodies = Vec::new();
    while let Some(request) = s.poll(at(0)) {
        if name(&request) == "live.m3u8" {
            bodies.push(String::from_utf8(request.body.to_vec()).unwrap());
        }
        s.on_response(request.id, &ResponseHead::new(StatusCode::OK), at(0));
    }
    let (last, earlier) = bodies.split_last().unwrap();
    assert!(last.contains("#EXT-X-ENDLIST"));
    assert!(
        earlier.iter().all(|b| !b.contains("#EXT-X-ENDLIST")),
        "{earlier:?}"
    );
}

#[test]
fn the_receiver_lists_the_paths_it_holds() {
    let limits = ReceiverLimits::for_profile(broadcast_core::Profile::Server);
    let mut rx = Receiver::new(ReceiverConfig::new("/live", limits, StoreFull::Refuse).unwrap());
    for path in ["/live/a.m4s", "/live/b.m4s"] {
        let Ok(Admission::Store(ticket)) = rx.admit(&RequestHead::new(&Method::PUT, path)) else {
            panic!()
        };
        rx.store(ticket, Bytes::from_static(b"x")).unwrap();
    }
    let mut paths: Vec<&str> = rx.paths().collect();
    paths.sort_unstable();
    assert_eq!(paths, ["/live/a.m4s", "/live/b.m4s"]);
}

#[test]
fn a_restart_after_a_refusal_sends_the_init_and_current_media_first_under_new_names() {
    let mut s = sender();
    s.on_init(Bytes::from_static(b"init"), at(0));
    s.on_segment(seg(1), at(0));
    let request = s.poll(at(0)).unwrap();
    s.on_response(request.id, &ResponseHead::new(StatusCode::FORBIDDEN), at(0));
    assert!(s.is_stopped());
    s.on_segment(seg(2), at(1));
    s.restart();
    assert!(!s.is_stopped());
    assert!(s.poll(at(2)).is_none(), "what waited before is forgotten");
    s.on_init(Bytes::from_static(b"init"), at(3));
    s.on_segment(seg(3), at(3));
    let names = drain_ok(&mut s, at(3));
    assert_eq!(names, ["init-2.init", "segment-3.m4s", "live.m3u8"]);
    let playlist = s.render_playlist();
    assert!(playlist.contains("init-2.init"), "{playlist}");
    assert!(playlist.contains("#EXT-X-DISCONTINUITY"), "{playlist}");
    assert!(!playlist.contains("segment-1.m4s"), "{playlist}");
}

#[test]
fn a_restart_of_a_running_session_changes_nothing() {
    let mut s = sender();
    s.on_segment(seg(1), at(0));
    s.restart();
    assert_eq!(drain_ok(&mut s, at(0)), ["segment-0.m4s", "live.m3u8"]);
}

#[test]
fn an_init_the_receiver_refused_is_sent_again_with_the_next_segment() {
    let mut s = sender();
    s.on_init(Bytes::from_static(b"init"), at(0));
    let request = s.poll(at(0)).unwrap();
    s.on_response(request.id, &ResponseHead::new(StatusCode::NOT_FOUND), at(0));
    assert!(!s.is_stopped());
    s.on_init(Bytes::from_static(b"init"), at(1));
    let again = s.poll(at(1)).expect("the init goes up again");
    assert!(name(&again).ends_with(".init"), "{}", name(&again));
}
