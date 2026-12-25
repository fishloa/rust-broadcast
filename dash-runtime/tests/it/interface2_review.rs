//! Interface-2 engine findings of the adversarial review of #4538, each
//! pinned by the reviewer's probe (`.delegate/scratch/rev-td/probe`).

use std::time::Duration;

use broadcast_core::stage::Instant;
use bytes::Bytes;
use dash_runtime::ingest::interface2::receiver::{
    Admission, Receiver, ReceiverConfig, ReceiverLimits, Refusal, RequestHead, StoreFull, Stored,
};
use dash_runtime::ingest::interface2::sender::{
    DeletePolicy, OutgoingSegment, ResponseHead, Sender, SenderConfig, SenderEvent, SenderLimits,
    SenderTimings,
};
use http::{Method, StatusCode};

fn rx(limits: ReceiverLimits, on_full: StoreFull) -> Receiver {
    Receiver::new(ReceiverConfig::new("/live", limits, on_full).unwrap())
}

fn put(rx: &mut Receiver, path: &str, ct: Option<&str>, body: &[u8]) -> Result<Stored, Refusal> {
    let mut head = RequestHead::new(&Method::PUT, path);
    if let Some(ct) = ct {
        head = head.with_content_type(ct);
    }
    match rx.admit(&head)? {
        Admission::Store(t) => rx.store(t, Bytes::copy_from_slice(body)),
        other => panic!("{other:?}"),
    }
}

fn base() -> ReceiverLimits {
    ReceiverLimits::for_profile(broadcast_core::Profile::Server)
}

fn pl(names: &[&str]) -> String {
    let mut s = String::from(
        "#EXTM3U\n#EXT-X-VERSION:7\n#EXT-X-TARGETDURATION:2\n#EXT-X-MEDIA-SEQUENCE:0\n",
    );
    for n in names {
        s.push_str(&format!("#EXTINF:2.0,\n{n}\n"));
    }
    s
}

fn at(ms: u64) -> Instant {
    Instant::from_millis(ms)
}

fn sender_at(url: &str, limits: SenderLimits, delete: DeletePolicy) -> Sender {
    Sender::new(
        SenderConfig::new(
            url::Url::parse(url).unwrap(),
            "p",
            "ua",
            SenderTimings::for_profile(broadcast_core::Profile::Server),
            limits,
            delete,
        )
        .unwrap(),
    )
}

fn sender(url: &str) -> Sender {
    sender_at(
        url,
        SenderLimits::for_profile(broadcast_core::Profile::Server),
        DeletePolicy::Never,
    )
}

fn seg_of(secs: u64) -> OutgoingSegment {
    OutgoingSegment::new(Bytes::from_static(b"s"), Duration::from_secs(secs))
}

fn events(s: &mut Sender) -> Vec<SenderEvent> {
    std::iter::from_fn(|| s.next_event()).collect()
}

/// M1 (probe P1): a playlist never causes the eviction of an object it
/// names; when it cannot fit without one, nothing is evicted.
#[test]
fn m1_a_playlist_never_evicts_what_it_names() {
    let p1 = pl(&["s1.m4s"]);
    let p2 = pl(&["s1.m4s", "s2.m4s"]);
    let cap = (p2.len() + 4 + 3) as u64;
    let mut r = rx(
        base().with_max_stored_bytes(cap),
        StoreFull::EvictOldestMedia,
    );
    put(&mut r, "/live/s1.m4s", None, b"AAAA").unwrap();
    put(&mut r, "/live/p.m3u8", None, p1.as_bytes()).unwrap();
    put(&mut r, "/live/s2.m4s", None, b"BBBB").unwrap();
    let _ = put(&mut r, "/live/p.m3u8", None, p2.as_bytes());
    assert!(r.fetch("/live/s2.m4s").is_ok());
    assert!(r.fetch("/live/s1.m4s").is_ok());
}

/// M1 (probe P11): stale sessions' manifests do not pin media for ever; a
/// receiver whose sources restart keeps accepting, newest data kept.
#[test]
fn m1_restarting_sessions_never_lock_the_store() {
    let mut r = rx(base().with_max_objects(4), StoreFull::EvictOldestMedia);
    for session in 0..10 {
        let a = format!("/live/{session}/a.m4s");
        let b = format!("/live/{session}/b.m4s");
        put(&mut r, &a, None, b"x").unwrap();
        put(&mut r, &b, None, b"x").unwrap();
        assert!(
            r.fetch(&a).is_ok(),
            "session {session}'s first segment kept"
        );
        let list = format!("/live/{session}/p.m3u8");
        put(&mut r, &list, None, pl(&["a.m4s", "b.m4s"]).as_bytes()).unwrap();
        assert!(r.fetch(&a).is_ok() && r.fetch(&b).is_ok());
    }
}

/// M2 (probe P2): a DASH init named through `BaseURL` is protected.
#[test]
fn m2_dash_init_through_base_url_is_protected() {
    let mpd = r#"<?xml version="1.0"?><MPD xmlns="urn:mpeg:dash:schema:mpd:2011" type="dynamic" profiles="urn:mpeg:dash:profile:isoff-live:2011" minBufferTime="PT2S" availabilityStartTime="2026-01-01T00:00:00Z"><Period id="0" start="PT0S"><BaseURL>v/</BaseURL><AdaptationSet mimeType="video/mp4"><SegmentTemplate initialization="init-$RepresentationID$.m4s" media="seg-$Number$.m4s" timescale="1000" duration="2000"/><Representation id="0" bandwidth="1000" codecs="avc1.64001f"/></AdaptationSet></Period></MPD>"#;
    let mut r = rx(base().with_max_objects(3), StoreFull::EvictOldestMedia);
    put(&mut r, "/live/v/init-0.m4s", None, b"I").unwrap();
    put(&mut r, "/live/m.mpd", None, mpd.as_bytes()).unwrap();
    put(&mut r, "/live/v/seg-1.m4s", None, b"S").unwrap();
    put(&mut r, "/live/v/seg-2.m4s", None, b"S").unwrap();
    assert!(r.fetch("/live/v/init-0.m4s").is_ok());
}

/// M2: `SegmentBase` `Initialization@sourceURL` is protected too.
#[test]
fn m2_dash_segment_base_initialization_is_protected() {
    let mpd = r#"<MPD xmlns="urn:mpeg:dash:schema:mpd:2011" type="static"><Period><AdaptationSet><Representation id="a" bandwidth="1"><BaseURL>a/</BaseURL><SegmentBase><Initialization sourceURL="head.mp4"/></SegmentBase></Representation></AdaptationSet></Period></MPD>"#;
    let mut r = rx(base().with_max_objects(3), StoreFull::EvictOldestMedia);
    put(&mut r, "/live/a/head.mp4", None, b"I").unwrap();
    put(&mut r, "/live/m.mpd", None, mpd.as_bytes()).unwrap();
    put(&mut r, "/live/x1.m4s", None, b"S").unwrap();
    put(&mut r, "/live/x2.m4s", None, b"S").unwrap();
    assert!(r.fetch("/live/a/head.mp4").is_ok());
}

/// M3 (probe P5): an object the store cannot hold is refused before
/// anything is evicted.
#[test]
fn m3_an_object_that_cannot_fit_evicts_nothing() {
    let mut r = rx(
        base().with_max_stored_bytes(10),
        StoreFull::EvictOldestMedia,
    );
    put(&mut r, "/live/a.m4s", None, b"1234").unwrap();
    put(&mut r, "/live/b.m4s", None, b"1234").unwrap();
    let res = put(&mut r, "/live/c.m4s", None, b"123456789012");
    assert_eq!(res.unwrap_err(), Refusal::StoreFull);
    assert_eq!(r.len(), 2);
}

/// M4 (probe P3): `.ts` takes only `video/mp2t` and is served with it.
#[test]
fn m4_ts_takes_and_serves_only_video_mp2t() {
    let mut r = rx(base(), StoreFull::Refuse);
    assert_eq!(
        put(&mut r, "/live/x.ts", Some("text/html"), b"<script>").unwrap_err(),
        Refusal::ContentTypeMismatch
    );
    put(&mut r, "/live/y.ts", None, b"G").unwrap();
    assert_eq!(r.fetch("/live/y.ts").unwrap().content_type(), "video/mp2t");
}

/// n3: a playlist sent as `vnd.apple.mpegURL` is served with the RFC 8216
/// media type, never the client's spelling.
#[test]
fn n3_playlists_are_served_with_the_rfc8216_type() {
    let mut r = rx(base(), StoreFull::Refuse);
    put(
        &mut r,
        "/live/p.m3u8",
        Some("vnd.apple.mpegURL"),
        b"#EXTM3U\n",
    )
    .unwrap();
    put(&mut r, "/live/q.m3u8", None, b"#EXTM3U\n").unwrap();
    for p in ["/live/p.m3u8", "/live/q.m3u8"] {
        assert_eq!(
            r.fetch(p).unwrap().content_type(),
            "application/vnd.apple.mpegurl"
        );
    }
}

/// m1 (probe P4b/P4c): one canonical form for stored paths and references;
/// a backslash or control character is outside the publishing path.
#[test]
fn m1_paths_and_references_share_one_canonical_form() {
    let mut r = rx(base().with_max_objects(2), StoreFull::EvictOldestMedia);
    put(&mut r, "/live/seg%2D1.m4s", None, b"x").unwrap();
    let st = put(&mut r, "/live/p.m3u8", None, pl(&["seg-1.m4s"]).as_bytes()).unwrap();
    assert!(
        st.missing_references.is_empty(),
        "{:?}",
        st.missing_references
    );
    assert!(r.fetch("/live/seg-1.m4s").is_ok());
    assert!(r.fetch("/live/seg%2d1.m4s").is_ok());
    for p in ["/live/..\\..\\a.m4s", "/live/a\\b.m4s", "/live/a\u{1}.m4s"] {
        assert_eq!(
            r.admit(&RequestHead::new(&Method::PUT, p)).unwrap_err(),
            Refusal::OutsidePublishingPath,
            "{p:?}"
        );
    }
}

/// M8 (probe P10): storing a manifest does not re-read every other
/// manifest.
#[test]
fn m8_manifest_stores_do_not_reparse_every_held_manifest() {
    const SEGMENTS: usize = 1000;
    test_harness::growth::assert_linear(
        "storing n manifests of 1000 segments each",
        8,
        |manifests| {
            let names: Vec<String> = (0..SEGMENTS).map(|i| format!("s{i}.m4s")).collect();
            let refs: Vec<&str> = names.iter().map(String::as_str).collect();
            let body = pl(&refs);
            let r = rx(base().with_max_objects(100_000), StoreFull::Refuse);
            (r, body, manifests)
        },
        |(mut r, body, manifests)| {
            for i in 0..manifests {
                put(&mut r, &format!("/live/p{i}.m3u8"), None, body.as_bytes()).unwrap();
            }
        },
    );
}

/// M5 (probe P8): a redirect to another origin or to plain http is not
/// followed.
#[test]
fn m5_redirects_stay_on_the_origin_and_never_downgrade() {
    for target in [
        "http://169.254.169.254/latest/meta-data/x",
        "http://h/live/1/segment-0.m4s",
        "https://other/live/1/segment-0.m4s",
    ] {
        let mut s = sender("https://h/live/1/");
        s.on_segment(seg_of(2), at(0));
        let req = s.poll(at(0)).unwrap();
        s.on_response(
            req.id,
            &ResponseHead::new(StatusCode::TEMPORARY_REDIRECT).with_location(target),
            at(0),
        );
        if let Some(next) = s.poll(at(0)) {
            assert_ne!(next.url.as_str(), target, "followed {target}");
        }
    }
    let mut s = sender("http://h/live/1/");
    s.on_segment(seg_of(2), at(0));
    let req = s.poll(at(0)).unwrap();
    s.on_response(
        req.id,
        &ResponseHead::new(StatusCode::TEMPORARY_REDIRECT)
            .with_location("https://h/live/1/segment-0.m4s"),
        at(0),
    );
    assert_eq!(
        s.poll(at(0)).unwrap().url.as_str(),
        "https://h/live/1/segment-0.m4s",
        "an upgrade to https on the same host is followed"
    );
}

/// M5 (probe P7): the playlist names a redirected segment by its own
/// relative name.
#[test]
fn m5_a_redirected_segment_keeps_its_name_in_the_playlist() {
    let mut s = sender("http://h/live/1/");
    s.on_segment(seg_of(2), at(0));
    let req = s.poll(at(0)).unwrap();
    s.on_response(
        req.id,
        &ResponseHead::new(StatusCode::TEMPORARY_REDIRECT).with_location("/elsewhere/x.m4s"),
        at(0),
    );
    let moved = s.poll(at(0)).unwrap();
    s.on_response(moved.id, &ResponseHead::new(StatusCode::OK), at(0));
    let text = s.render_playlist();
    assert!(text.contains("\nsegment-0.m4s\n"), "{text}");
    assert!(!text.contains("elsewhere"), "{text}");
}

/// M6 (probe P9): no credential reaches a `Debug` rendering.
#[test]
fn m6_userinfo_never_reaches_debug_output() {
    let mut s = sender("https://user:secret@h/live/1/");
    s.on_init(Bytes::from_static(b"i"), at(0));
    let req = s.poll(at(0)).unwrap();
    assert!(!format!("{req:?}").contains("secret"));
    assert!(!format!("{:?}", s.config()).contains("secret"));
    s.on_response(req.id, &ResponseHead::new(StatusCode::BAD_REQUEST), at(0));
    for e in events(&mut s) {
        assert!(!format!("{e:?}").contains("secret"), "{e:?}");
    }
}

/// M7: a 401 the sender cannot answer stops the session like a 403.
#[test]
fn m7_an_unanswerable_401_stops_the_session() {
    let mut s = sender("http://h/live/1/");
    s.on_segment(seg_of(2), at(0));
    let req = s.poll(at(0)).unwrap();
    s.on_response(req.id, &ResponseHead::new(StatusCode::UNAUTHORIZED), at(0));
    assert!(s.is_stopped());
}

/// M11: a segment's upload may take as long as the segment lasts (§7.1.3
/// item 1b), not the connect timeout.
#[test]
fn m11_a_segment_upload_deadline_follows_its_duration() {
    let mut s = sender("http://h/live/1/");
    s.on_segment(seg_of(10), at(0));
    let req = s.poll(at(0)).unwrap();
    assert_eq!(req.deadline, at(0).checked_add(Duration::from_secs(10)));
}

/// m2 (probe P7): an init the receiver refused is not named by `EXT-X-MAP`.
#[test]
fn m2_a_refused_init_is_not_named_by_the_playlist() {
    let mut s = sender("http://h/live/1/");
    s.on_init(Bytes::from_static(b"i"), at(0));
    s.on_segment(seg_of(2), at(0));
    let req = s.poll(at(0)).unwrap();
    s.on_response(req.id, &ResponseHead::new(StatusCode::BAD_REQUEST), at(0));
    while let Some(req) = s.poll(at(0)) {
        s.on_response(req.id, &ResponseHead::new(StatusCode::OK), at(0));
    }
    assert!(!s.render_playlist().contains("init-0.init"));
}

/// m3 (probe P6): the end of the stream is written even when the last
/// segment is given up.
#[test]
fn m3_endlist_survives_a_given_up_last_segment() {
    let mut s = sender("http://h/live/1/");
    s.on_segment(seg_of(2), at(0));
    s.on_segment(seg_of(2), at(0));
    s.on_end(at(0));
    let mut last = String::new();
    for step in 0..50 {
        let now = at(step * 1000);
        if let Some(req) = s.poll(now) {
            let status = if req.url.path().ends_with("segment-1.m4s") {
                StatusCode::SERVICE_UNAVAILABLE
            } else {
                StatusCode::OK
            };
            if req.url.path().ends_with(".m3u8") {
                last = String::from_utf8(req.body.to_vec()).unwrap();
            }
            s.on_response(req.id, &ResponseHead::new(status), now);
        }
    }
    assert!(last.contains("#EXT-X-ENDLIST"), "{last}");
}

/// m4: a segment uploaded late is deleted like any other once the delete
/// wait has passed.
#[test]
fn m4_a_late_segment_is_deleted_too() {
    let mut s = sender_at(
        "http://h/live/1/",
        SenderLimits::for_profile(broadcast_core::Profile::Server),
        DeletePolicy::After(Duration::from_secs(1)),
    );
    s.on_segment(seg_of(2), at(0));
    let req = s.poll(at(0)).unwrap();
    s.on_response(req.id, &ResponseHead::new(StatusCode::BAD_REQUEST), at(0));
    let late = s.poll(at(0)).unwrap();
    assert!(late.url.path().ends_with("segment-0.m4s"));
    s.on_response(late.id, &ResponseHead::new(StatusCode::OK), at(0));
    let delete = s.poll(at(5_000)).expect("the late segment is deleted");
    assert_eq!(delete.method, Method::DELETE);
    assert!(delete.url.path().ends_with("segment-0.m4s"));
}

/// m5: an init that keeps failing is given up once the segment behind it
/// has lasted (§7.1.3 item 1b), so it does not block the stream.
#[test]
fn m5_a_failing_init_expires() {
    let mut s = sender("http://h/live/1/");
    s.on_init(Bytes::from_static(b"i"), at(0));
    s.on_segment(seg_of(2), at(0));
    let mut now = 0;
    let mut segment_sent = false;
    for _ in 0..20 {
        if let Some(req) = s.poll(at(now)) {
            if req.url.path().ends_with(".init") {
                s.on_response(
                    req.id,
                    &ResponseHead::new(StatusCode::SERVICE_UNAVAILABLE),
                    at(now),
                );
            } else {
                segment_sent |= req.url.path().ends_with(".m4s");
                s.on_response(req.id, &ResponseHead::new(StatusCode::OK), at(now));
            }
        }
        now += 500;
    }
    assert!(segment_sent);
}

/// n2: a 3xx without `Location` is its own cause.
#[test]
fn n2_a_redirect_without_location_is_named_so() {
    let mut s = sender("http://h/live/1/");
    s.on_segment(seg_of(2), at(0));
    let req = s.poll(at(0)).unwrap();
    s.on_response(req.id, &ResponseHead::new(StatusCode::FOUND), at(0));
    assert!(
        events(&mut s)
            .iter()
            .any(|e| format!("{e:?}").contains("NoLocation"))
    );
}

/// n4: a delete wait the clock cannot represent is refused at
/// configuration, not silently never applied.
#[test]
fn n4_an_unrepresentable_delete_wait_is_refused() {
    let config = SenderConfig::new(
        url::Url::parse("http://h/live/1/").unwrap(),
        "p",
        "ua",
        SenderTimings::for_profile(broadcast_core::Profile::Server),
        SenderLimits::for_profile(broadcast_core::Profile::Server),
        DeletePolicy::After(Duration::MAX),
    );
    assert!(config.is_err());
}

/// n5: the same init bytes twice are one upload.
#[test]
fn n5_an_unchanged_init_is_not_sent_again() {
    let mut s = sender("http://h/live/1/");
    s.on_init(Bytes::from_static(b"i"), at(0));
    s.on_init(Bytes::from_static(b"i"), at(0));
    let mut inits = 0;
    while let Some(req) = s.poll(at(0)) {
        inits += usize::from(req.url.path().ends_with(".init"));
        s.on_response(req.id, &ResponseHead::new(StatusCode::OK), at(0));
    }
    assert_eq!(inits, 1);
}

/// M7: a challenge is answered once with the caller's credentials; a second
/// 401 stops the session.
#[test]
fn m7_a_digest_challenge_is_answered_once() {
    let config = SenderConfig::new(
        url::Url::parse("http://h/live/1/").unwrap(),
        "p",
        "ua",
        SenderTimings::for_profile(broadcast_core::Profile::Server),
        SenderLimits::for_profile(broadcast_core::Profile::Server),
        DeletePolicy::Never,
    )
    .unwrap()
    .with_credentials(broadcast_auth::Credentials::new("enc", "pw"));
    let mut s = Sender::new(config);
    s.on_segment(seg_of(2), at(0));
    let first = s.poll(at(0)).unwrap();
    assert!(first.authorization.is_none());
    let challenge = r#"Digest realm="ingest", nonce="abc", qop="auth", algorithm=SHA-256"#;
    s.on_response(
        first.id,
        &ResponseHead::new(StatusCode::UNAUTHORIZED).with_www_authenticate(challenge),
        at(0),
    );
    let answered = s.poll(at(0)).unwrap();
    let authorization = answered.authorization.clone().expect("answered");
    assert!(authorization.starts_with("Digest "), "{authorization}");
    assert!(!format!("{answered:?}").contains("Digest "));
    s.on_response(
        answered.id,
        &ResponseHead::new(StatusCode::UNAUTHORIZED).with_www_authenticate(challenge),
        at(0),
    );
    assert!(s.is_stopped());
}

/// M7: URL userinfo becomes credentials, never part of a request URL.
#[test]
fn m7_userinfo_is_moved_out_of_every_url() {
    let mut s = sender("http://enc:pw@h/live/1/");
    s.on_segment(seg_of(2), at(0));
    let first = s.poll(at(0)).unwrap();
    assert_eq!(first.url.as_str(), "http://h/live/1/segment-0.m4s");
    s.on_response(
        first.id,
        &ResponseHead::new(StatusCode::UNAUTHORIZED).with_www_authenticate(r#"Basic realm="x""#),
        at(0),
    );
    let answered = s.poll(at(0)).unwrap();
    assert_eq!(answered.authorization.as_deref(), Some("Basic ZW5jOnB3"));
}

/// M7: a Bearer token needs no challenge (RFC 6750).
#[test]
fn m7_a_bearer_token_is_sent_from_the_first_request() {
    let config = SenderConfig::new(
        url::Url::parse("http://h/live/1/").unwrap(),
        "p",
        "ua",
        SenderTimings::for_profile(broadcast_core::Profile::Server),
        SenderLimits::for_profile(broadcast_core::Profile::Server),
        DeletePolicy::Never,
    )
    .unwrap()
    .with_credentials(broadcast_auth::Credentials::bearer("tok"));
    let mut s = Sender::new(config);
    s.on_segment(seg_of(2), at(0));
    assert_eq!(
        s.poll(at(0)).unwrap().authorization.as_deref(),
        Some("Bearer tok")
    );
}

/// M5: a permanent redirect of an object moves the whole session.
#[test]
fn m5_a_permanent_redirect_moves_the_session() {
    let mut s = sender("http://h/live/1/");
    s.on_segment(seg_of(2), at(0));
    s.on_segment(seg_of(2), at(0));
    let first = s.poll(at(0)).unwrap();
    s.on_response(
        first.id,
        &ResponseHead::new(StatusCode::PERMANENT_REDIRECT).with_location("/moved/segment-0.m4s"),
        at(0),
    );
    assert!(
        events(&mut s)
            .iter()
            .any(|e| matches!(e, SenderEvent::SessionMoved { .. }))
    );
    let mut urls = Vec::new();
    while let Some(req) = s.poll(at(0)) {
        urls.push(req.url.to_string());
        s.on_response(req.id, &ResponseHead::new(StatusCode::OK), at(0));
    }
    assert!(
        urls.iter().all(|u| u.starts_with("http://h/moved/")),
        "{urls:?}"
    );
}

/// M5: a redirect the session may not follow is its own cause.
#[test]
fn m5_a_refused_redirect_is_named_so() {
    let mut s = sender("https://h/live/1/");
    s.on_segment(seg_of(2), at(0));
    let req = s.poll(at(0)).unwrap();
    s.on_response(
        req.id,
        &ResponseHead::new(StatusCode::FOUND).with_location("http://h/live/1/x.m4s"),
        at(0),
    );
    assert!(
        events(&mut s)
            .iter()
            .any(|e| format!("{e:?}").contains("RedirectRefused"))
    );
}

/// n5: segments lost before the sender mark the next one discontinuous.
#[test]
fn n5_lost_segments_mark_a_discontinuity() {
    let mut s = sender("http://h/live/1/");
    s.on_segment(seg_of(2), at(0));
    s.on_lost();
    s.on_segment(seg_of(2), at(0));
    while let Some(req) = s.poll(at(0)) {
        s.on_response(req.id, &ResponseHead::new(StatusCode::OK), at(0));
    }
    let text = s.render_playlist();
    assert_eq!(text.matches("#EXT-X-DISCONTINUITY\n").count(), 1, "{text}");
}

/// M11: the connect bound is handed on with every request.
#[test]
fn m11_the_connect_timeout_travels_with_each_request() {
    let timings = SenderTimings::for_profile(broadcast_core::Profile::Server)
        .with_connect_timeout(Duration::from_millis(1500));
    let mut s = Sender::new(
        SenderConfig::new(
            url::Url::parse("http://h/live/1/").unwrap(),
            "p",
            "ua",
            timings,
            SenderLimits::for_profile(broadcast_core::Profile::Server),
            DeletePolicy::Never,
        )
        .unwrap(),
    );
    s.on_segment(seg_of(4), at(0));
    let req = s.poll(at(0)).unwrap();
    assert_eq!(req.connect_timeout, Duration::from_millis(1500));
    assert_eq!(req.deadline, at(0).checked_add(Duration::from_secs(4)));
}
