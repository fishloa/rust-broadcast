//! Findings of the second adversarial review of #4538, #4880, #4881 and
//! #4882, each pinned by the reviewer's probe
//! (`.delegate/scratch/rev-td2/probe`).

use std::time::Duration;

use broadcast_core::ParseWith;
use broadcast_core::stage::Instant;
use broadcast_dash::Mpd;
use bytes::Bytes;
use dash_runtime::ingest::cmaf_sender::{
    CmafMedia, CmafNaming, CmafSender, CmafSenderConfig, CmafSenderEvent, CmafTrack,
};
use dash_runtime::ingest::interface2::receiver::{
    Admission, Receiver, ReceiverConfig, ReceiverLimits, RequestHead, StoreFull, StoreTicket,
};
use dash_runtime::ingest::interface2::sender::{
    DashManifest, DeletePolicy, OutgoingSegment, ResponseHead, Sender, SenderConfig, SenderLimits,
    SenderTimings,
};
use http::{Method, StatusCode};

const SEG: Duration = Duration::from_secs(2);

fn at(ms: u64) -> Instant {
    Instant::from_millis(ms)
}

fn timings() -> SenderTimings {
    SenderTimings::for_profile(broadcast_core::Profile::Server)
}

fn limits() -> SenderLimits {
    SenderLimits::for_profile(broadcast_core::Profile::Server)
}

fn cmaf(naming: CmafNaming, tracks: Vec<CmafTrack>) -> CmafSender {
    let config = CmafSenderConfig::new(
        url::Url::parse("https://h/pp/").unwrap(),
        naming,
        "ua",
        timings(),
        limits(),
    )
    .unwrap();
    CmafSender::new(config, tracks, at(0))
}

fn video() -> CmafTrack {
    CmafTrack::new("v", CmafMedia::Video, 12_800, SEG, 1_000_000)
}

/// Answer the session's first request (§6.2 item 1) and then everything
/// else 200 until the track's own request for its CMAF header, which is
/// returned unanswered.
fn until_header(
    s: &mut CmafSender,
    now: Instant,
) -> dash_runtime::ingest::interface2::sender::OutboundRequest {
    let first = s.poll(now).expect("the session's first request");
    s.on_response(first.id, &ResponseHead::new(StatusCode::OK), now);
    for _ in 0..10 {
        let request = s.poll(now).expect("a request is due");
        if request.url.path().contains("init") {
            return request;
        }
        s.on_response(request.id, &ResponseHead::new(StatusCode::OK), now);
    }
    panic!("no header was requested");
}

fn started(naming: CmafNaming) -> CmafSender {
    let mut s = cmaf(naming, vec![video()]);
    s.on_header("v", Bytes::from_static(b"H"), at(0));
    s.on_segment("v", Bytes::from_static(b"S"), SEG, at(0));
    s
}

/// B1 (C1): a header answered 503 is retried after the retry interval, not
/// at once.
#[test]
fn b1_a_5xx_header_waits_the_retry_interval() {
    let mut s = started(CmafNaming::Manifest);
    let header = until_header(&mut s, at(0));
    s.on_response(
        header.id,
        &ResponseHead::new(StatusCode::SERVICE_UNAVAILABLE),
        at(0),
    );
    assert!(s.poll(at(0)).is_none(), "no immediate resend");
    let again = s.poll(at(1_000)).expect("resent after the interval");
    assert!(again.url.path().contains("init"));
}

/// B1 (C2): a header refused with 400 is given up, with the segments it
/// would have opened, and not resent until a new header is given.
#[test]
fn b1_a_refused_header_is_given_up() {
    let mut s = started(CmafNaming::Manifest);
    let header = until_header(&mut s, at(0));
    s.on_response(
        header.id,
        &ResponseHead::new(StatusCode::BAD_REQUEST),
        at(0),
    );
    let events: Vec<_> = std::iter::from_fn(|| s.next_event()).collect();
    assert!(
        events
            .iter()
            .any(|e| matches!(e, CmafSenderEvent::GaveUp { .. })),
        "{events:?}"
    );
    assert!(
        events.iter().any(|e| matches!(
            e,
            CmafSenderEvent::TrackFailed { track, status }
                if track == "v" && *status == Some(StatusCode::BAD_REQUEST)
        )),
        "{events:?}"
    );
    for ms in [0, 1_000, 5_000] {
        assert!(
            s.poll(at(ms)).is_none(),
            "nothing more for the refused track at {ms}"
        );
    }
    s.on_header("v", Bytes::from_static(b"H2"), at(6_000));
    s.on_segment("v", Bytes::from_static(b"S2"), SEG, at(6_000));
    assert!(s.poll(at(6_000)).unwrap().url.path().contains("init"));
}

/// B1 (C3): a header redirected same-origin goes to the `Location`.
#[test]
fn b1_a_redirected_header_follows_its_location() {
    let mut s = started(CmafNaming::Manifest);
    let header = until_header(&mut s, at(0));
    s.on_response(
        header.id,
        &ResponseHead::new(StatusCode::TEMPORARY_REDIRECT)
            .with_location("/pp/elsewhere/v/init.mp4"),
        at(0),
    );
    let moved = s.poll(at(0)).expect("the redirect is followed");
    assert_eq!(moved.url.path(), "/pp/elsewhere/v/init.mp4");
    assert_eq!(moved.body, header.body);
}

/// B1 (C4): a header challenge answered once with wrong credentials stops
/// the session.
#[test]
fn b1_a_header_401_with_wrong_credentials_stops() {
    let config = CmafSenderConfig::new(
        url::Url::parse("https://h/pp/").unwrap(),
        CmafNaming::Manifest,
        "ua",
        timings(),
        limits(),
    )
    .unwrap()
    .with_credentials(broadcast_auth::Credentials::new("u", "wrong"));
    let mut s = CmafSender::new(config, vec![video()], at(0));
    s.on_header("v", Bytes::from_static(b"H"), at(0));
    s.on_segment("v", Bytes::from_static(b"S"), SEG, at(0));
    let mut answered = 0;
    let mut header = until_header(&mut s, at(0));
    loop {
        s.on_response(
            header.id,
            &ResponseHead::new(StatusCode::UNAUTHORIZED)
                .with_www_authenticate(r#"Basic realm="x""#),
            at(0),
        );
        answered += 1;
        match s.poll(at(0)) {
            Some(next) if answered < 5 => header = next,
            _ => break,
        }
    }
    assert!(s.is_stopped(), "after {answered} answers");
    assert_eq!(answered, 2);
}

/// m5: a probe that keeps failing is given up after a bound, and the tracks
/// go on.
#[test]
fn m5_a_failing_probe_does_not_block_the_tracks_forever() {
    let mut s = started(CmafNaming::Streams);
    let mut segment_sent = false;
    for step in 0..30 {
        let now = at(step * 500);
        while let Some(request) = s.poll(now) {
            let status = if request.body.is_empty() {
                StatusCode::SERVICE_UNAVAILABLE
            } else {
                segment_sent |= request.body.as_ref() == b"S";
                StatusCode::OK
            };
            s.on_response(request.id, &ResponseHead::new(status), now);
        }
    }
    assert!(segment_sent);
}

/// m3: without a manifest, a track's objects go to `Streams(<id>.<ext>)`
/// (§6.2 items 2 and 9).
#[test]
fn m3_without_a_manifest_objects_use_the_streams_keyword() {
    let mut s = started(CmafNaming::Streams);
    let mut paths = Vec::new();
    while let Some(request) = s.poll(at(0)) {
        paths.push(request.url.path().to_owned());
        s.on_response(request.id, &ResponseHead::new(StatusCode::OK), at(0));
    }
    assert_eq!(paths, ["/pp/Streams(v.cmfv)", "/pp/Streams(v.cmfv)"]);
}

/// n3: a track id never leaves the publishing point.
#[test]
fn n3_a_track_id_cannot_leave_the_publishing_point() {
    let mut s = cmaf(
        CmafNaming::Manifest,
        vec![CmafTrack::new("../../escape", CmafMedia::Video, 1, SEG, 1)],
    );
    s.on_header("../../escape", Bytes::from_static(b"H"), at(0));
    s.on_segment("../../escape", Bytes::from_static(b"S"), SEG, at(0));
    while let Some(request) = s.poll(at(0)) {
        assert!(request.url.path().starts_with("/pp/"), "{}", request.url);
        s.on_response(request.id, &ResponseHead::new(StatusCode::OK), at(0));
    }
}

/// m4: the item-16 MPD is sent once every track's first segment is known;
/// that segment is numbered from its decode time, so `$Number$` from
/// `startNumber` 1 against the epoch agrees with the media, and
/// `@bandwidth` is measured.
#[test]
fn m4_the_interface1_mpd_follows_the_media() {
    let who = "m4_the_interface1_mpd_follows_the_media";
    let Some(log) = test_fixtures::require("dash/ingest-interface2/cap-dash/requests.jsonl", who)
    else {
        return;
    };
    let base = log.parent().unwrap().to_path_buf();
    let read = |name: &str| Bytes::from(std::fs::read(base.join(name)).expect(name));
    let track = CmafTrack::new("v", CmafMedia::Video, 12_800, SEG, 1);
    let mut s = cmaf(CmafNaming::Manifest, vec![track]);
    s.on_header("v", read("body-live__init-stream0.m4s"), at(0));
    let second = read("body-live__chunk-stream0-00002.m4s");
    s.on_segment("v", second.clone(), SEG, at(0));
    let mut mpd = None;
    let mut segment_path = None;
    while let Some(request) = s.poll(at(0)) {
        if request.url.path().ends_with(".mpd") {
            mpd = Some(request.body.clone());
        }
        if request.body == second {
            segment_path = Some(request.url.path().to_owned());
        }
        s.on_response(request.id, &ResponseHead::new(StatusCode::OK), at(0));
    }
    let mpd = Mpd::parse_with(&mpd.expect("an MPD"), &mpd_limits()).unwrap();
    let rep = &mpd.periods[0].adaptation_sets[0].representations[0];
    let template = rep.segment.template.as_ref().unwrap();
    assert_eq!(template.multi.start_number, Some(1));
    let ticks = template.multi.duration.unwrap();
    let expected = crate::common::tfdt(&second) / ticks + 1;
    assert!(expected > 1, "the second segment is not numbered 1");
    assert_eq!(segment_path, Some(format!("/pp/v/{expected}.m4s")));
    assert_eq!(rep.bandwidth, second.len() as u64 * 8 / 2);
}

fn mpd_limits() -> broadcast_dash::limits::Limits {
    broadcast_dash::limits::Limits::for_profile(broadcast_core::Profile::Server)
}

fn receiver(limits: ReceiverLimits, on_full: StoreFull) -> Receiver {
    Receiver::new(ReceiverConfig::new("/live", limits, on_full).unwrap())
}

fn rx_limits() -> ReceiverLimits {
    ReceiverLimits::for_profile(broadcast_core::Profile::Server)
}

fn ticket(rx: &Receiver, path: &str) -> StoreTicket {
    let Ok(Admission::Store(ticket)) = rx.admit(&RequestHead::new(&Method::PUT, path)) else {
        panic!("{path} not admitted");
    };
    ticket
}

fn put(rx: &mut Receiver, path: &str, body: &[u8]) {
    let t = ticket(rx, path);
    rx.store(t, Bytes::copy_from_slice(body)).unwrap();
}

/// M2 (N2): two readers of a growing upload share its storage.
#[test]
fn m2_readers_of_a_growing_upload_share_its_bytes() {
    let mut rx = receiver(rx_limits(), StoreFull::Refuse);
    let id = rx.begin(ticket(&rx, "/live/g.m4s")).unwrap();
    rx.append(id, Bytes::from(vec![7u8; 1 << 20])).unwrap();
    let x = rx.read_at("/live/g.m4s", 0).unwrap();
    let y = rx.read_at("/live/g.m4s", 0).unwrap();
    assert_eq!(x.bytes.as_ptr(), y.bytes.as_ptr());
}

/// m2 (N3): a DELETE during an upload of the same path wins.
#[test]
fn m2_a_delete_during_an_upload_wins() {
    let mut rx = receiver(rx_limits(), StoreFull::Refuse);
    put(&mut rx, "/live/d.m4s", b"old");
    let id = rx.begin(ticket(&rx, "/live/d.m4s")).unwrap();
    rx.append(id, Bytes::from_static(b"new")).unwrap();
    let deleted = rx.delete("/live/d.m4s");
    assert!(deleted.existed);
    if let Ok((t, body)) = rx.finish(id) {
        let prepared = rx.config().prepare(t, body).unwrap();
        let _ = rx.commit(prepared);
    }
    assert!(rx.fetch("/live/d.m4s").is_err());
}

/// m1 (P2): the newest manifest of a directory is not evicted ahead of
/// newer media under it.
#[test]
fn m1_the_newest_manifest_outlives_older_unnamed_media() {
    let mpd = r#"<MPD xmlns="urn:mpeg:dash:schema:mpd:2011" type="dynamic"><Period><AdaptationSet><SegmentTemplate initialization="v/init-$RepresentationID$.m4s" media="v/seg-$Number$.m4s"/><Representation id="0" bandwidth="1"/></AdaptationSet></Period></MPD>"#;
    let mut rx = receiver(rx_limits().with_max_objects(3), StoreFull::EvictOldestMedia);
    put(&mut rx, "/live/v/init-0.m4s", b"I");
    put(&mut rx, "/live/m.mpd", mpd.as_bytes());
    put(&mut rx, "/live/v/seg-1.m4s", b"S");
    put(&mut rx, "/live/v/seg-2.m4s", b"S");
    assert!(rx.fetch("/live/m.mpd").is_ok());
    assert!(rx.fetch("/live/v/seg-1.m4s").is_err());
}

fn sender(url: &str) -> Sender {
    Sender::new(
        SenderConfig::new(
            url::Url::parse(url).unwrap(),
            "p",
            "ua",
            timings(),
            limits(),
            DeletePolicy::Never,
        )
        .unwrap()
        .with_credentials(broadcast_auth::Credentials::bearer("TOKEN")),
    )
}

/// m7 (N5): an `https` redirect to another port is another origin.
#[test]
fn m7_a_redirect_to_another_port_is_not_followed() {
    let mut s = sender("https://h/live/1/");
    s.on_segment(OutgoingSegment::new(Bytes::from_static(b"s"), SEG), at(0));
    let req = s.poll(at(0)).unwrap();
    s.on_response(
        req.id,
        &ResponseHead::new(StatusCode::TEMPORARY_REDIRECT).with_location("https://h:9999/x"),
        at(0),
    );
    if let Some(next) = s.poll(at(0)) {
        assert_ne!(next.url.as_str(), "https://h:9999/x");
    }
}

/// n1 (N6): userinfo in a redirect target is not kept.
#[test]
fn n1_userinfo_in_a_redirect_target_is_dropped() {
    let mut s = sender("https://h/live/1/");
    s.on_segment(OutgoingSegment::new(Bytes::from_static(b"s"), SEG), at(0));
    let req = s.poll(at(0)).unwrap();
    s.on_response(
        req.id,
        &ResponseHead::new(StatusCode::TEMPORARY_REDIRECT).with_location("https://evil:pw@h/x"),
        at(0),
    );
    if let Some(next) = s.poll(at(0)) {
        assert!(
            next.url.username().is_empty() && next.url.password().is_none(),
            "{}",
            next.url
        );
    }
}

/// M3: each Period of the pushed MPD names the initialization segment its
/// segments were produced with.
#[test]
fn m3_each_segment_keeps_its_initialization_in_the_mpd() {
    let start = jiff::Timestamp::from_second(1_765_000_000).unwrap();
    let mut s = Sender::new(
        SenderConfig::new(
            url::Url::parse("http://h/live/1/").unwrap(),
            "live",
            "ua",
            timings(),
            limits(),
            DeletePolicy::Never,
        )
        .unwrap()
        .with_dash(DashManifest::new(start)),
    );
    s.on_init(Bytes::from_static(b"first"), at(0));
    s.on_segment(OutgoingSegment::new(Bytes::from_static(b"a"), SEG), at(0));
    s.on_init(Bytes::from_static(b"second"), at(0));
    s.on_segment(OutgoingSegment::new(Bytes::from_static(b"b"), SEG), at(0));
    let mut last = Bytes::new();
    while let Some(request) = s.poll(at(0)) {
        if request.url.path().ends_with(".mpd") {
            last = request.body.clone();
        }
        s.on_response(request.id, &ResponseHead::new(StatusCode::OK), at(0));
    }
    let mpd = Mpd::parse_with(&last, &mpd_limits()).unwrap();
    let pairs: Vec<(String, Vec<String>)> = mpd
        .periods
        .iter()
        .map(|p| {
            let list = p.adaptation_sets[0].representations[0]
                .segment
                .list
                .clone()
                .unwrap();
            let init = list.multi.base.initialization.unwrap().source_url.unwrap();
            let media = list.urls.iter().map(|u| u.media.clone().unwrap()).collect();
            (init, media)
        })
        .collect();
    assert_eq!(
        pairs,
        [
            ("init-0.init".to_owned(), vec!["segment-1.m4s".to_owned()]),
            ("init-2.init".to_owned(), vec!["segment-3.m4s".to_owned()]),
        ]
    );
}

/// M1 (N1): a reader following upload A ends when B replaces A on the path.
#[test]
fn m1_a_follower_of_a_replaced_upload_is_told_it_is_gone() {
    use dash_runtime::ingest::interface2::receiver::{FollowCursor, Followed};
    let mut rx = receiver(rx_limits(), StoreFull::Refuse);
    let a = rx.begin(ticket(&rx, "/live/s.m4s")).unwrap();
    rx.append(a, Bytes::from_static(b"AAAAAAAA")).unwrap();
    let mut cursor = FollowCursor::new(a, 0);
    assert_eq!(
        rx.follow("/live/s.m4s", &mut cursor),
        Followed::Bytes(Bytes::from_static(b"AAAAAAAA"))
    );
    let b = rx.begin(ticket(&rx, "/live/s.m4s")).unwrap();
    rx.append(b, Bytes::from_static(b"BBBBBBBBBBBBBBBB"))
        .unwrap();
    assert_eq!(rx.follow("/live/s.m4s", &mut cursor), Followed::Gone);
}

/// M1 (N1b): an older upload committed after a newer one began is never
/// served to the newer one's reader, and the newer one's reader ends with
/// its own bytes.
#[test]
fn m1_a_follower_never_reads_another_uploads_object() {
    use dash_runtime::ingest::interface2::receiver::{FollowCursor, Followed};
    let mut rx = receiver(rx_limits(), StoreFull::Refuse);
    let a = rx.begin(ticket(&rx, "/live/s.m4s")).unwrap();
    rx.append(a, Bytes::from_static(b"AAAA")).unwrap();
    let (ta, ba) = rx.finish(a).unwrap();
    let b = rx.begin(ticket(&rx, "/live/s.m4s")).unwrap();
    rx.append(b, Bytes::from_static(b"BB")).unwrap();
    let mut cursor = FollowCursor::new(b, 0);
    assert_eq!(
        rx.follow("/live/s.m4s", &mut cursor),
        Followed::Bytes(Bytes::from_static(b"BB"))
    );
    let prepared = rx.config().prepare(ta, ba).unwrap();
    rx.commit(prepared).unwrap();
    assert_eq!(rx.follow("/live/s.m4s", &mut cursor), Followed::Waiting);
    rx.append(b, Bytes::from_static(b"CC")).unwrap();
    assert_eq!(
        rx.follow("/live/s.m4s", &mut cursor),
        Followed::Bytes(Bytes::from_static(b"CC"))
    );
    let (tb, bb) = rx.finish(b).unwrap();
    let prepared = rx.config().prepare(tb, bb).unwrap();
    rx.commit(prepared).unwrap();
    assert_eq!(rx.follow("/live/s.m4s", &mut cursor), Followed::Done);
    assert_eq!(rx.fetch("/live/s.m4s").unwrap().bytes().as_ref(), b"BBCC");
}

/// M4: every Representation of a pushed DASH MPD carries `@codecs`, read
/// from the initialization segment it uses (ffmpeg's capture).
#[test]
fn m4_the_pushed_mpd_names_the_codecs_of_each_initialization() {
    let who = "m4_the_pushed_mpd_names_the_codecs_of_each_initialization";
    let Some(log) = test_fixtures::require("dash/ingest-interface2/cap-dash/requests.jsonl", who)
    else {
        return;
    };
    let base = log.parent().unwrap().to_path_buf();
    let read = |name: &str| Bytes::from(std::fs::read(base.join(name)).expect(name));
    let start = jiff::Timestamp::from_second(1_765_000_000).unwrap();
    let mut s = Sender::new(
        SenderConfig::new(
            url::Url::parse("http://h/live/1/").unwrap(),
            "live",
            "ua",
            timings(),
            limits(),
            DeletePolicy::Never,
        )
        .unwrap()
        .with_dash(DashManifest::new(start)),
    );
    s.on_init(read("body-live__init-stream0.m4s"), at(0));
    s.on_segment(
        OutgoingSegment::new(read("body-live__chunk-stream0-00001.m4s"), SEG),
        at(0),
    );
    s.on_init(read("body-live__init-stream1.m4s"), at(0));
    s.on_segment(
        OutgoingSegment::new(read("body-live__chunk-stream1-00001.m4s"), SEG),
        at(0),
    );
    let mut last = Bytes::new();
    while let Some(request) = s.poll(at(0)) {
        if request.url.path().ends_with(".mpd") {
            last = request.body.clone();
        }
        s.on_response(request.id, &ResponseHead::new(StatusCode::OK), at(0));
    }
    let mpd = Mpd::parse_with(&last, &mpd_limits()).unwrap();
    let codecs: Vec<Option<String>> = mpd
        .periods
        .iter()
        .flat_map(|p| &p.adaptation_sets)
        .flat_map(|a| &a.representations)
        .map(|r| r.common.codecs.clone())
        .collect();
    assert_eq!(
        codecs,
        [Some("avc1.42C00D".to_owned()), Some("mp4a.40.2".to_owned())]
    );
}

/// M4: an Interface-1 track declared without codecs takes them from its
/// CMAF header.
#[test]
fn m4_the_interface1_mpd_names_codecs_from_the_header() {
    let who = "m4_the_interface1_mpd_names_codecs_from_the_header";
    let Some(log) = test_fixtures::require("dash/ingest-interface2/cap-dash/requests.jsonl", who)
    else {
        return;
    };
    let base = log.parent().unwrap().to_path_buf();
    let read = |name: &str| Bytes::from(std::fs::read(base.join(name)).expect(name));
    let mut s = cmaf(CmafNaming::Manifest, vec![video()]);
    s.on_header("v", read("body-live__init-stream0.m4s"), at(0));
    s.on_segment("v", read("body-live__chunk-stream0-00001.m4s"), SEG, at(0));
    let mut mpd = None;
    while let Some(request) = s.poll(at(0)) {
        if request.url.path().ends_with(".mpd") {
            mpd = Some(request.body.clone());
        }
        s.on_response(request.id, &ResponseHead::new(StatusCode::OK), at(0));
    }
    let mpd = Mpd::parse_with(&mpd.expect("an MPD"), &mpd_limits()).unwrap();
    let rep = &mpd.periods[0].adaptation_sets[0].representations[0];
    assert_eq!(rep.common.codecs.as_deref(), Some("avc1.42C00D"));
}

/// Answer 200 until the first segment request (not the probe, manifest or a
/// header), which is returned unanswered.
fn until_segment(
    s: &mut CmafSender,
    now: Instant,
) -> dash_runtime::ingest::interface2::sender::OutboundRequest {
    for _ in 0..10 {
        let request = s.poll(now).expect("a request is due");
        if request.body.as_ref() == b"S" {
            return request;
        }
        s.on_response(request.id, &ResponseHead::new(StatusCode::OK), now);
    }
    panic!("no segment was requested");
}

fn gave_up(s: &mut CmafSender) -> Vec<Option<StatusCode>> {
    std::iter::from_fn(|| s.next_event())
        .filter_map(|e| match e {
            CmafSenderEvent::GaveUp { status, .. } => Some(status),
            _ => None,
        })
        .collect()
}

/// m8: a segment redirected same-origin is resent to the `Location`, after
/// its header (the redirect is an error response, §6.2 item 6).
#[test]
fn m8_a_redirected_segment_follows_its_location() {
    let mut s = started(CmafNaming::Manifest);
    let segment = until_segment(&mut s, at(0));
    s.on_response(
        segment.id,
        &ResponseHead::new(StatusCode::TEMPORARY_REDIRECT).with_location("/pp/moved/1.m4s"),
        at(0),
    );
    let header = s.poll(at(0)).unwrap();
    assert!(header.url.path().ends_with("init.mp4"), "{}", header.url);
    s.on_response(header.id, &ResponseHead::new(StatusCode::OK), at(0));
    let moved = s.poll(at(0)).unwrap();
    assert_eq!(moved.url.path(), "/pp/moved/1.m4s");
}

/// m8: a redirect off `https`, one without `Location`, and one past the
/// redirect limit are each given up.
#[test]
fn m8_refused_redirects_give_the_segment_up() {
    let location = |l: Option<&'static str>| {
        let head = ResponseHead::new(StatusCode::TEMPORARY_REDIRECT);
        match l {
            Some(l) => head.with_location(l),
            None => head,
        }
    };
    for (label, answer) in [
        ("downgrade", location(Some("http://h/pp/v/1.m4s"))),
        ("no location", location(None)),
    ] {
        let mut s = started(CmafNaming::Manifest);
        let segment = until_segment(&mut s, at(0));
        s.on_response(segment.id, &answer, at(0));
        assert_eq!(
            gave_up(&mut s),
            [Some(StatusCode::TEMPORARY_REDIRECT)],
            "{label}"
        );
    }
    let mut s = started(CmafNaming::Manifest);
    let mut request = until_segment(&mut s, at(0));
    let mut redirects = 0;
    loop {
        s.on_response(request.id, &location(Some("/pp/loop/1.m4s")), at(0));
        redirects += 1;
        let next = loop {
            match s.poll(at(0)) {
                Some(r) if r.body.as_ref() == b"S" => break Some(r),
                Some(r) => s.on_response(r.id, &ResponseHead::new(StatusCode::OK), at(0)),
                None => break None,
            }
        };
        match next {
            Some(next) => request = next,
            None => break,
        }
    }
    assert_eq!(redirects, limits().max_redirects + 1);
    assert_eq!(gave_up(&mut s), [Some(StatusCode::TEMPORARY_REDIRECT)]);
}

/// m8: a segment's challenge is answered once; a second 401 stops.
#[test]
fn m8_a_segment_401_is_answered_once() {
    let config = CmafSenderConfig::new(
        url::Url::parse("https://h/pp/").unwrap(),
        CmafNaming::Manifest,
        "ua",
        timings(),
        limits(),
    )
    .unwrap()
    .with_credentials(broadcast_auth::Credentials::new("u", "p"));
    let mut s = CmafSender::new(config, vec![video()], at(0));
    s.on_header("v", Bytes::from_static(b"H"), at(0));
    s.on_segment("v", Bytes::from_static(b"S"), SEG, at(0));
    let challenge =
        ResponseHead::new(StatusCode::UNAUTHORIZED).with_www_authenticate(r#"Basic realm="x""#);
    let segment = until_segment(&mut s, at(0));
    s.on_response(segment.id, &challenge, at(0));
    let again = until_segment(&mut s, at(0));
    assert!(again.authorization.is_some(), "the challenge is answered");
    s.on_response(again.id, &challenge, at(0));
    assert!(s.is_stopped());
}

/// m8: after a transport failure the header goes up again, after the retry
/// interval, before the segment (§6.2 items 5-6).
#[test]
fn m8_a_transport_failure_resends_the_header_after_the_interval() {
    use dash_runtime::ingest::interface2::sender::TransportFailure;
    for failure in [TransportFailure::Timeout, TransportFailure::Aborted] {
        let mut s = started(CmafNaming::Manifest);
        let segment = until_segment(&mut s, at(0));
        s.on_failure(segment.id, failure, at(0));
        assert!(s.poll(at(0)).is_none(), "{failure:?}: not at once");
        assert_eq!(s.next_deadline(), Some(at(1_000)), "{failure:?}");
        let header = s.poll(at(1_000)).unwrap();
        assert_eq!(header.body.as_ref(), b"H", "{failure:?}");
        s.on_response(header.id, &ResponseHead::new(StatusCode::OK), at(1_000));
        assert_eq!(s.poll(at(1_000)).unwrap().body.as_ref(), b"S");
    }
}

/// m8: past `max_queued` waiting segments the oldest is given up.
#[test]
fn m8_queue_overflow_gives_the_oldest_up() {
    let config = CmafSenderConfig::new(
        url::Url::parse("https://h/pp/").unwrap(),
        CmafNaming::Streams,
        "ua",
        timings(),
        limits().with_max_queued(2),
    )
    .unwrap();
    let mut s = CmafSender::new(config, vec![video()], at(0));
    for body in [&b"1"[..], b"2", b"3"] {
        s.on_segment("v", Bytes::from(body.to_vec()), SEG, at(0));
    }
    assert_eq!(gave_up(&mut s), [None]);
}

/// m8: no deadline while the tracks wait behind the probe or the only
/// track's request is in flight, and a header's retry once it failed: a
/// waiting segment never makes the deadline `now` while it cannot go.
#[test]
fn m8_next_deadline_follows_what_waits() {
    let mut s = started(CmafNaming::Streams);
    let probe = s.poll(at(0)).unwrap();
    assert_eq!(s.next_deadline(), None, "the tracks wait behind the probe");
    s.on_response(probe.id, &ResponseHead::new(StatusCode::OK), at(0));
    let header = s.poll(at(0)).unwrap();
    assert_eq!(s.next_deadline(), None, "only the header, in flight");
    s.on_response(
        header.id,
        &ResponseHead::new(StatusCode::SERVICE_UNAVAILABLE),
        at(0),
    );
    assert_eq!(s.next_deadline(), Some(at(1_000)), "the header's retry");
}

/// m8: every CMAF track type takes its own extension under `Streams()`.
#[test]
fn m8_streams_names_carry_each_cmaf_extension() {
    let tracks = vec![
        CmafTrack::new("a", CmafMedia::Audio, 48_000, SEG, 1),
        CmafTrack::new("t", CmafMedia::Text, 1_000, SEG, 1),
        CmafTrack::new("m", CmafMedia::Metadata, 1_000, SEG, 1),
    ];
    let mut s = cmaf(CmafNaming::Streams, tracks);
    for id in ["a", "t", "m"] {
        s.on_header(id, Bytes::from_static(b"H"), at(0));
    }
    let mut paths = Vec::new();
    while let Some(request) = s.poll(at(0)) {
        paths.push(request.url.path().to_owned());
        s.on_response(request.id, &ResponseHead::new(StatusCode::OK), at(0));
    }
    assert_eq!(
        paths,
        [
            "/pp/Streams(a.cmfa)",
            "/pp/Streams(t.cmft)",
            "/pp/Streams(m.cmfm)"
        ]
    );
}

/// m8: a track added twice is refused; what was given for a removed track
/// still goes up (review 3 m9), then the track is gone.
#[test]
fn m8_the_track_set_changes() {
    let mut s = started(CmafNaming::Streams);
    s.add_track(video(), at(0));
    assert!(matches!(
        s.next_event(),
        Some(CmafSenderEvent::TrackRefused { .. })
    ));
    let header = s.poll(at(0)).unwrap();
    s.remove_track("v", at(0));
    assert_eq!(gave_up(&mut s), []);
    s.on_response(header.id, &ResponseHead::new(StatusCode::OK), at(0));
    let segment = s.poll(at(0)).expect("the waiting segment still goes up");
    s.on_response(segment.id, &ResponseHead::new(StatusCode::OK), at(0));
    s.on_segment("v", Bytes::from_static(b"late"), SEG, at(0));
    assert!(s.poll(at(0)).is_none());
}

/// `segment` with `delta` added to its `tfdt`.
fn shifted(segment: &[u8], delta: u64) -> Bytes {
    let at = segment.windows(4).position(|w| w == b"tfdt").unwrap();
    let mut out = segment.to_vec();
    let value = at + 8;
    if out[at + 4] == 1 {
        let old = u64::from_be_bytes(out[value..value + 8].try_into().unwrap());
        out[value..value + 8].copy_from_slice(&(old + delta).to_be_bytes());
    } else {
        let old = u32::from_be_bytes(out[value..value + 4].try_into().unwrap());
        let new = u32::try_from(u64::from(old) + delta).unwrap();
        out[value..value + 4].copy_from_slice(&new.to_be_bytes());
    }
    Bytes::from(out)
}

fn dash_sender() -> Sender {
    let start = jiff::Timestamp::from_second(1_765_000_000).unwrap();
    Sender::new(
        SenderConfig::new(
            url::Url::parse("http://h/live/1/").unwrap(),
            "live",
            "ua",
            timings(),
            limits(),
            DeletePolicy::Never,
        )
        .unwrap()
        .with_dash(DashManifest::new(start)),
    )
}

fn last_mpd(s: &mut Sender) -> Mpd {
    let mut last = Bytes::new();
    while let Some(request) = s.poll(at(0)) {
        if request.url.path().ends_with(".mpd") {
            last = request.body.clone();
        }
        s.on_response(request.id, &ResponseHead::new(StatusCode::OK), at(0));
    }
    Mpd::parse_with(&last, &mpd_limits()).unwrap()
}

/// Review 3 m1: `@codecs` starts with the sample entry type the
/// initialization really has (`avc3`, not the `avc1` of the same
/// configuration record), and `@mimeType` follows the track's handler: an
/// audio-only initialization is `audio/mp4`.
#[test]
fn m1_codecs_keep_the_sample_entry_and_the_mime_type_follows_the_media() {
    let who = "m1_codecs_keep_the_sample_entry_and_the_mime_type_follows_the_media";
    let Some(log) = test_fixtures::require("dash/ingest-interface2/cap-dash/requests.jsonl", who)
    else {
        return;
    };
    let base = log.parent().unwrap().to_path_buf();
    let read = |name: &str| std::fs::read(base.join(name)).expect(name);
    let mut avc3 = read("body-live__init-stream0.m4s");
    let stsd = avc3.windows(4).position(|w| w == b"stsd").unwrap();
    let entry = stsd + avc3[stsd..].windows(4).position(|w| w == b"avc1").unwrap();
    avc3[entry..entry + 4].copy_from_slice(b"avc3");
    let mut s = dash_sender();
    s.on_init(Bytes::from(avc3), at(0));
    s.on_segment(
        OutgoingSegment::new(Bytes::from(read("body-live__chunk-stream0-00001.m4s")), SEG),
        at(0),
    );
    s.on_init(Bytes::from(read("body-live__init-stream1.m4s")), at(0));
    s.on_segment(
        OutgoingSegment::new(Bytes::from(read("body-live__chunk-stream1-00001.m4s")), SEG),
        at(0),
    );
    let mpd = last_mpd(&mut s);
    let sets: Vec<(Option<String>, Option<String>)> = mpd
        .periods
        .iter()
        .flat_map(|p| &p.adaptation_sets)
        .map(|a| {
            (
                a.common.mime_type.clone(),
                a.representations[0].common.codecs.clone(),
            )
        })
        .collect();
    assert_eq!(
        sets,
        [
            (Some("video/mp4".to_owned()), Some("avc3.42C00D".to_owned())),
            (Some("audio/mp4".to_owned()), Some("mp4a.40.2".to_owned())),
        ]
    );
}

/// Review 3 n3: the pushed MPD's `SegmentTimeline@t` and
/// `@presentationTimeOffset` are the media's own decode times (`tfdt`),
/// not a count of the durations sent, so media that does not start at zero
/// (a source's own DTS) is placed where the Period says.
#[test]
fn n3_the_pushed_timeline_carries_the_medias_decode_times() {
    let who = "n3_the_pushed_timeline_carries_the_medias_decode_times";
    let Some(log) = test_fixtures::require("dash/ingest-interface2/cap-dash/requests.jsonl", who)
    else {
        return;
    };
    let base = log.parent().unwrap().to_path_buf();
    let read = |name: &str| std::fs::read(base.join(name)).expect(name);
    const TIMESCALE: u64 = 12_800;
    let offset = 3_600 * TIMESCALE;
    let mut s = dash_sender();
    s.on_init(Bytes::from(read("body-live__init-stream0.m4s")), at(0));
    for n in 1..=3 {
        let segment = shifted(
            &read(&format!("body-live__chunk-stream0-{n:05}.m4s")),
            offset,
        );
        s.on_segment(OutgoingSegment::new(segment, SEG), at(0));
    }
    let mpd = last_mpd(&mut s);
    let period = &mpd.periods[0];
    assert_eq!(period.start, Some(Duration::ZERO), "session time");
    let list = period.adaptation_sets[0].representations[0]
        .segment
        .list
        .clone()
        .unwrap();
    assert_eq!(list.multi.base.timescale.map(|t| t.get()), Some(1000));
    assert_eq!(list.multi.base.presentation_time_offset, Some(3_600_000));
    let timeline = list.multi.timeline.unwrap();
    assert_eq!(timeline.entries[0].t, Some(3_600_000));
}

const IRREGULAR_PIECES: [&[u8]; 7] = [b"a", b"bcd", b"", b"efghijk", b"l", b"mnopqrstuvw", b"xy"];

fn growing_upload() -> (
    Receiver,
    dash_runtime::ingest::interface2::receiver::UploadId,
    Vec<u8>,
) {
    let mut rx = receiver(rx_limits(), StoreFull::Refuse);
    let id = rx.begin(ticket(&rx, "/live/s.m4s")).unwrap();
    for piece in IRREGULAR_PIECES {
        rx.append(id, Bytes::copy_from_slice(piece)).unwrap();
    }
    (rx, id, IRREGULAR_PIECES.concat())
}

/// A reader that starts at any offset, behind the end, on a boundary or past
/// the end, is given the rest of the piece holding that byte.
#[test]
fn a_read_at_any_offset_gets_the_rest_of_its_piece() {
    let (rx, _, body) = growing_upload();
    let mut starts = vec![0usize];
    for piece in IRREGULAR_PIECES.iter().filter(|p| !p.is_empty()) {
        starts.push(starts.last().unwrap() + piece.len());
    }
    for offset in 0..=body.len() + 3 {
        let got = rx.read_at("/live/s.m4s", offset).unwrap().bytes;
        let end = starts.iter().copied().find(|&e| e > offset);
        let want: &[u8] = match end {
            Some(end) => &body[offset..end],
            None => &[],
        };
        assert_eq!(&got[..], want, "offset {offset}");
    }
}

/// A reader from the start, one behind the writer, takes the pieces in order,
/// one per step, then waits.
#[test]
fn a_follower_from_the_start_takes_one_piece_per_step() {
    use dash_runtime::ingest::interface2::receiver::{FollowCursor, Followed};
    let (rx, id, _) = growing_upload();
    let mut cursor = FollowCursor::new(id, 0);
    for piece in IRREGULAR_PIECES.iter().filter(|p| !p.is_empty()) {
        assert_eq!(
            rx.follow("/live/s.m4s", &mut cursor),
            Followed::Bytes(Bytes::copy_from_slice(piece))
        );
    }
    assert_eq!(rx.follow("/live/s.m4s", &mut cursor), Followed::Waiting);
}

/// A reader ahead of every byte received waits; one that starts late is given
/// the rest of the piece it lands in.
#[test]
fn a_follower_ahead_waits_and_one_starting_late_gets_the_rest() {
    use dash_runtime::ingest::interface2::receiver::{FollowCursor, Followed};
    let (rx, id, body) = growing_upload();
    let mut ahead = FollowCursor::new(id, body.len() + 5);
    assert_eq!(rx.follow("/live/s.m4s", &mut ahead), Followed::Waiting);
    let mut late = FollowCursor::new(id, 6);
    assert_eq!(
        rx.follow("/live/s.m4s", &mut late),
        Followed::Bytes(Bytes::from_static(b"ghijk"))
    );
    assert_eq!(
        rx.follow("/live/s.m4s", &mut late),
        Followed::Bytes(Bytes::from_static(b"l"))
    );
}

/// A reader that fell behind while the upload finished is given what is
/// left of the whole body.
#[test]
fn a_follower_behind_a_finished_upload_gets_the_rest_of_the_body() {
    use dash_runtime::ingest::interface2::receiver::{FollowCursor, Followed};
    let (mut rx, id, body) = growing_upload();
    let mut cursor = FollowCursor::new(id, 0);
    assert_eq!(
        rx.follow("/live/s.m4s", &mut cursor),
        Followed::Bytes(Bytes::from_static(b"a"))
    );
    rx.finish(id).unwrap();
    assert_eq!(
        rx.follow("/live/s.m4s", &mut cursor),
        Followed::Bytes(Bytes::copy_from_slice(&body[1..]))
    );
    assert_eq!(rx.follow("/live/s.m4s", &mut cursor), Followed::Waiting);
}
