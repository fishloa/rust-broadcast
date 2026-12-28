//! The accept router: what a first line is, from RFC 7826 §4.1, §17.5.6 and Appendix H.

use core::time::Duration;

use broadcast_core::Profile;
use broadcast_core::stage::Instant;
use rtsp_runtime::v2::{
    Abandon, AcceptVersions, Router, RouterAction, RouterConfig, RouterError, RouterEvent,
    RtspVersion,
};
use rtsp_runtime::{RtspLimits, RtspServerConfig, ServerSession};

const SILENCE: Duration = Duration::from_secs(5);
const MAX_REFUSALS: u32 = 8;
const OPTIONS: &str = "OPTIONS rtsp://h/s";

fn limits() -> RtspLimits {
    RtspLimits::for_profile(Profile::Device)
}

fn start() -> Instant {
    Instant::from_millis(1000)
}

fn router(accept: AcceptVersions, limits: RtspLimits) -> Router {
    Router::new(
        RouterConfig::new(accept, limits),
        SILENCE,
        MAX_REFUSALS,
        start(),
    )
}

/// What a router did with a stream, with the pieces of the input merged where the split shows.
#[derive(Debug, Default, PartialEq, Eq)]
struct Transcript {
    events: Vec<String>,
    writes: Vec<Vec<u8>>,
    closed: bool,
    forwarded: Vec<u8>,
}

fn drain(router: &mut Router, transcript: &mut Transcript) {
    let now = start();
    while let Some(event) = router.next_event() {
        match event {
            RouterEvent::Rtsp2Bytes(bytes) => transcript.forwarded.extend_from_slice(&bytes),
            RouterEvent::Rtsp1Request(bytes) => transcript
                .events
                .push(format!("request {:?}", String::from_utf8_lossy(&bytes))),
            other => transcript.events.push(format!("{other:?}")),
        }
    }
    while let Some(action) = router.poll(now) {
        match action {
            RouterAction::Send(bytes) => transcript.writes.push(bytes.into_bytes()),
            RouterAction::Close => transcript.closed = true,
            _ => panic!("{action:?}"),
        }
    }
}

fn feed(accept: AcceptVersions, limits: RtspLimits, pieces: &[&[u8]]) -> Transcript {
    let mut router = router(accept, limits);
    let mut transcript = Transcript::default();
    for piece in pieces {
        if router.on_data(piece, start()).is_err() {
            break;
        }
        drain(&mut router, &mut transcript);
    }
    transcript
}

fn whole(accept: AcceptVersions, input: &[u8]) -> Transcript {
    feed(accept, limits(), &[input])
}

fn request(line: &str) -> Vec<u8> {
    format!("{line}\r\nCSeq: 7\r\n\r\n").into_bytes()
}

struct Reply {
    version: rtsp_types::Version,
    status: u16,
    cseq: Option<String>,
    body: String,
}

fn reply(bytes: &[u8]) -> Reply {
    let (message, used) = rtsp_types::Message::<Vec<u8>>::parse(bytes).expect("a response");
    assert_eq!(used, bytes.len());
    let rtsp_types::Message::Response(response) = message else {
        panic!("not a response");
    };
    Reply {
        version: response.version(),
        status: u16::from(response.status()),
        cseq: response
            .header(&rtsp_types::headers::CSEQ)
            .map(|v| v.as_str().to_owned()),
        body: String::from_utf8(response.into_body()).unwrap(),
    }
}

const BOTH: AcceptVersions = AcceptVersions::both();

fn only(version: RtspVersion) -> AcceptVersions {
    AcceptVersions::only(version)
}

/// What the first request line becomes.
#[derive(Debug, PartialEq, Eq)]
enum Fate {
    Chosen(RtspVersion),
    Refused(rtsp_types::Version),
    BadRequest(rtsp_types::Version),
}

fn fate(accept: AcceptVersions, line: &str) -> Fate {
    let got = whole(accept, &request(line));
    if let Some(write) = got.writes.first() {
        let reply = reply(write);
        return match reply.status {
            505 => {
                assert_eq!(reply.cseq.as_deref(), Some("7"), "{line}");
                assert!(!got.closed, "{line}: a refusal keeps the connection");
                Fate::Refused(reply.version)
            }
            400 => {
                assert!(got.closed, "{line}");
                Fate::BadRequest(reply.version)
            }
            other => panic!("{line}: {other}"),
        };
    }
    assert!(!got.closed);
    if got.events.first().map(String::as_str) == Some("Chosen(V1)") {
        return Fate::Chosen(RtspVersion::V1);
    }
    assert_eq!(got.events.first().map(String::as_str), Some("Chosen(V2)"));
    Fate::Chosen(RtspVersion::V2)
}

#[test]
fn the_version_of_a_request_line_is_two_integers_with_leading_zeros_ignored() {
    use rtsp_types::Version::V2_0;
    // §4.1: major and minor are separate integers, leading zeros are ignored.
    let table: [(&str, Fate); 14] = [
        ("RTSP/1.0", Fate::Chosen(RtspVersion::V1)),
        ("RTSP/1.1", Fate::Chosen(RtspVersion::V1)),
        ("RTSP/01.00", Fate::Chosen(RtspVersion::V1)),
        ("RTSP/2.0", Fate::Chosen(RtspVersion::V2)),
        ("RTSP/2.13", Fate::Chosen(RtspVersion::V2)),
        ("RTSP/02.0", Fate::Chosen(RtspVersion::V2)),
        ("RTSP/2.4", Fate::Chosen(RtspVersion::V2)),
        ("rtsp/2.0", Fate::Chosen(RtspVersion::V2)),
        ("RTSP/3.0", Fate::Refused(V2_0)),
        ("RTSP/12.3", Fate::Refused(V2_0)),
        ("RTSP/0.9", Fate::Refused(V2_0)),
        ("RTSP/99999999999999999999999.0", Fate::Refused(V2_0)),
        ("RTSP/2", Fate::BadRequest(V2_0)),
        ("RTSP/2.0x", Fate::BadRequest(V2_0)),
    ];
    for (version, expected) in table {
        let line = format!("{OPTIONS} {version}");
        assert_eq!(fate(BOTH, &line), expected, "{line}");
    }
}

#[test]
fn text_that_is_no_request_line_is_answered_in_the_version_it_shows() {
    use rtsp_types::Version::{V1_0, V2_0};
    let v1 = only(RtspVersion::V1);
    let v2 = only(RtspVersion::V2);
    // Appendix H: a server must never answer an RTSP 1.0 request in version 2.0, so
    // what shows no version is answered in 1.0, and another major in the highest version served.
    for (line, version) in [
        ("garbage", V1_0),
        ("GET / HTTP/1.1", V1_0),
        ("OPTIONS rtsp://h/s", V1_0),
        ("OPTIONS RTSP/1.0", V1_0),
        ("OPTIONS RTSP/2.0", V2_0),
        ("OPTIONS rtsp://h/s RTSP/1", V1_0),
        ("OPTIONS rtsp://h/s RTSP/1.0x", V1_0),
        ("OPTIONS rtsp://h/s rtsp/01.", V1_0),
        ("OPTIONS rtsp://h/s RTSP/2.0 x", V2_0),
        ("RTSP/2.0 200 OK", V2_0),
        ("RTSP/1.0 200 OK", V1_0),
        ("\u{1}\u{2}\u{3}", V1_0),
    ] {
        for accept in [BOTH, v1, v2] {
            assert_eq!(fate(accept, line), Fate::BadRequest(version), "{line}");
        }
    }
    assert_eq!(fate(v1, "OPTIONS RTSP/3.0"), Fate::BadRequest(V1_0));
    assert_eq!(fate(v2, "OPTIONS RTSP/3.0"), Fate::BadRequest(V2_0));
}

#[test]
fn a_line_over_the_cap_is_answered_in_the_version_it_shows_within_the_cap() {
    use rtsp_types::Version::{V1_0, V2_0};
    let cap = 64;
    let small = limits().with_max_head_bytes(cap);
    let long = "a".repeat(cap);
    for (line, version) in [
        (format!("OPTIONS rtsp://h/{long} RTSP/1.0"), V1_0),
        (format!("OPTIONS rtsp://h/{long} RTSP/2.0"), V1_0),
        (format!("OPTIONS * RTSP/2.0{long}"), V2_0),
        (format!("OPTIONS * RTSP/1.0 {long}"), V1_0),
        (format!("OPTIONS * RTSP/3.0 {long}"), V2_0),
        (format!("{long}a"), V1_0),
    ] {
        let wire = request(&line);
        every_split(BOTH, small, &wire);
        let got = feed(BOTH, small, &[&wire]);
        assert_eq!(got.events, ["Abandoned(HeadTooLong)"], "{line}");
        let reply = reply(&got.writes[0]);
        assert_eq!((reply.version, reply.status), (version, 400), "{line}");
    }
    let mut frame = b"$\x00\x00\x50 RTSP/2.0 ".to_vec();
    frame.resize(cap + 40, b'x');
    every_split(BOTH, small, &frame);
    let got = feed(BOTH, small, &[&frame]);
    assert_eq!(reply(&got.writes[0]).version, V1_0, "a frame says nothing");
}

#[test]
fn a_version_that_is_not_served_is_refused_in_the_version_of_the_request() {
    use rtsp_types::Version::{V1_0, V2_0};
    let v1 = only(RtspVersion::V1);
    let v2 = only(RtspVersion::V2);
    // Appendix H: a 1.0 request never gets a 2.0 response.
    assert_eq!(
        fate(v2, &format!("{OPTIONS} RTSP/1.0")),
        Fate::Refused(V1_0)
    );
    assert_eq!(
        fate(v2, &format!("{OPTIONS} RTSP/1.1")),
        Fate::Refused(V1_0)
    );
    assert_eq!(
        fate(v1, &format!("{OPTIONS} RTSP/2.0")),
        Fate::Refused(V2_0)
    );
    assert_eq!(
        fate(v1, &format!("{OPTIONS} RTSP/2.13")),
        Fate::Refused(V2_0)
    );
    assert_eq!(
        fate(v1, &format!("{OPTIONS} RTSP/02.0")),
        Fate::Refused(V2_0)
    );
    // Any other major gets the highest version served.
    assert_eq!(
        fate(v1, &format!("{OPTIONS} RTSP/3.0")),
        Fate::Refused(V1_0)
    );
    assert_eq!(
        fate(v2, &format!("{OPTIONS} RTSP/3.0")),
        Fate::Refused(V2_0)
    );
    assert_eq!(
        fate(v2, &format!("{OPTIONS} RTSP/12.3")),
        Fate::Refused(V2_0)
    );
}

#[test]
fn a_refusal_names_the_versions_served() {
    let one = |accept, line: &str| {
        let got = whole(accept, &request(line));
        reply(&got.writes[0]).body
    };
    let v1 = format!("{OPTIONS} RTSP/1.0");
    let v2 = format!("{OPTIONS} RTSP/2.0");
    assert_eq!(
        one(only(RtspVersion::V2), &v1),
        "This server speaks RTSP/2.0.\r\n"
    );
    assert_eq!(
        one(only(RtspVersion::V1), &v2),
        "This server speaks RTSP/1.0.\r\n"
    );
    assert_eq!(
        one(BOTH, &format!("{OPTIONS} RTSP/3.0")),
        "This server speaks RTSP/1.0 and RTSP/2.0.\r\n"
    );
}

#[test]
fn a_probing_client_goes_on_with_the_other_version_on_the_same_connection() {
    let mut wire = request(&format!("{OPTIONS} RTSP/2.0"));
    let first = wire.len();
    wire.extend(request(&format!("{OPTIONS} RTSP/1.0")));
    let two = &[&wire[..first], &wire[first..]];
    let got = feed(only(RtspVersion::V1), limits(), two);
    assert_eq!(got.writes.len(), 1);
    assert_eq!(reply(&got.writes[0]).version, rtsp_types::Version::V2_0);
    assert_eq!(
        got.events,
        [
            "Refused { major: 2, minor: 0 }".to_owned(),
            "Chosen(V1)".to_owned(),
            "request \"OPTIONS rtsp://h/s RTSP/1.0\\r\\nCSeq: 7\\r\\n\\r\\n\"".to_owned(),
        ]
    );
    assert!(!got.closed);
}

#[test]
fn the_first_request_that_is_served_fixes_the_version_and_the_other_gets_505() {
    let v1 = request(&format!("{OPTIONS} RTSP/1.0"));
    let v2 = request(&format!("{OPTIONS} RTSP/2.0"));
    let v3 = request(&format!("{OPTIONS} RTSP/3.0"));
    let mut wire = v1.clone();
    wire.extend(&v2);
    wire.extend(&v1);
    wire.extend(&v3);
    wire.extend(&v1);
    let got = whole(BOTH, &wire);
    let request = format!("request {:?}", String::from_utf8_lossy(&v1));
    assert_eq!(
        got.events,
        [
            "Chosen(V1)".to_owned(),
            request.clone(),
            "Refused { major: 2, minor: 0 }".to_owned(),
            request.clone(),
            "Refused { major: 3, minor: 0 }".to_owned(),
            request,
        ]
    );
    let versions: Vec<_> = got.writes.iter().map(|w| reply(w).version).collect();
    use rtsp_types::Version::V2_0;
    assert_eq!(
        versions,
        [V2_0, V2_0],
        "an unknown major gets the highest served"
    );
    assert!(got.writes.iter().all(|w| reply(w).status == 505));
    assert!(
        reply(&got.writes[1])
            .body
            .contains("This connection speaks RTSP/1.0.")
    );
}

#[test]
fn a_chosen_rtsp2_connection_forwards_everything_to_the_engine() {
    let v2 = request(&format!("{OPTIONS} RTSP/2.0"));
    let v1 = request(&format!("{OPTIONS} RTSP/1.0"));
    let wire = [v2.clone(), v1.clone(), v2.clone()].concat();
    let got = whole(BOTH, &wire);
    assert_eq!(got.events, ["Chosen(V2)"]);
    assert_eq!(
        got.forwarded, wire,
        "the later 1.0 request is the engine's to answer"
    );
    assert!(got.writes.is_empty());
}

#[test]
fn blank_lines_and_frames_before_the_first_request_reach_the_engine() {
    let v2 = request(&format!("{OPTIONS} RTSP/2.0"));
    let v1 = request(&format!("{OPTIONS} RTSP/1.0"));
    let frame = [b'$', 3, 0, 2, 0xAA, 0xBB];
    let prefix = [&b"\r\n\r\n"[..], &frame, b"\r\n"].concat();

    let wire = [prefix.clone(), v2].concat();
    let got = whole(BOTH, &wire);
    assert_eq!(got.events, ["Chosen(V2)"]);
    assert_eq!(got.forwarded, wire, "not one byte lost or moved");

    let wire = [prefix, v1.clone()].concat();
    let got = whole(BOTH, &wire);
    assert_eq!(
        got.events,
        [
            "Chosen(V1)".to_owned(),
            "Rtsp1Frame(channel 3, 2 bytes)".to_owned(),
            format!("request {:?}", String::from_utf8_lossy(&v1)),
        ]
    );
}

#[test]
fn a_body_is_read_past_whether_the_request_is_refused_or_served() {
    let body = b"hello world";
    let with_body = |version: &str| {
        let mut wire = format!(
            "SET_PARAMETER rtsp://h/s {version}\r\nCSeq: 7\r\nContent-Length: {}\r\n\r\n",
            body.len()
        )
        .into_bytes();
        wire.extend_from_slice(body);
        wire
    };
    let next = request(&format!("{OPTIONS} RTSP/2.0"));

    let mut wire = with_body("RTSP/1.0");
    wire.extend(&next);
    let got = whole(only(RtspVersion::V2), &wire);
    assert_eq!(got.events, ["Refused { major: 1, minor: 0 }", "Chosen(V2)"]);
    assert_eq!(
        got.forwarded, next,
        "the body of the refused request is not the engine's"
    );

    let mut wire = with_body("RTSP/1.0");
    wire.extend(&next);
    let got = whole(BOTH, &wire);
    assert_eq!(got.events[0], "Chosen(V1)");
    assert!(got.events[1].contains("hello world"));
    assert_eq!(got.events[2], "Refused { major: 2, minor: 0 }");
}

#[test]
fn a_refused_request_whose_length_cannot_be_told_ends_the_connection() {
    for head in [
        "Content-Length: 1\r\nContent-Length: 1",
        "Content-Length: x",
        "Content-Length: -1",
        "Content-Length: 5\r\n 0",
        "Content-Length: 5\r\n\t",
        "Content-Length: 5\r\nno header",
    ] {
        let wire = format!("{OPTIONS} RTSP/1.0\r\nCSeq: 7\r\n{head}\r\n\r\n");
        let got = whole(only(RtspVersion::V2), wire.as_bytes());
        assert_eq!(got.writes.len(), 1, "{head}");
        assert_eq!(reply(&got.writes[0]).status, 505);
        assert!(got.closed, "{head}");
        assert!(got.events.contains(&"Abandoned(UnknownLength)".to_owned()));
    }
}

#[test]
fn a_huge_body_of_a_refused_request_is_skipped_not_kept() {
    let mut router = router(only(RtspVersion::V2), limits());
    let head = format!("{OPTIONS} RTSP/1.0\r\nCSeq: 7\r\nContent-Length: 4000000000000\r\n\r\n");
    router.on_data(head.as_bytes(), start()).unwrap();
    let chunk = [0u8; 4096];
    for _ in 0..1000 {
        router.on_data(&chunk, start()).unwrap();
        assert_eq!(router.buffered(), 0);
    }
    assert!(!router.is_closed());
}

/// All of the splits of every wire in this file give one transcript.
fn every_split(accept: AcceptVersions, limits: RtspLimits, wire: &[u8]) {
    let expected = feed(accept, limits, &[wire]);
    for at in 0..=wire.len() {
        let got = feed(accept, limits, &[&wire[..at], &wire[at..]]);
        assert_eq!(got, expected, "split at {at}");
    }
    let bytes: Vec<&[u8]> = wire.chunks(1).collect();
    assert_eq!(feed(accept, limits, &bytes), expected, "one byte at a time");
    for size in [2, 3, 7] {
        let pieces: Vec<&[u8]> = wire.chunks(size).collect();
        assert_eq!(feed(accept, limits, &pieces), expected, "pieces of {size}");
    }
}

#[test]
fn every_split_of_the_input_gives_the_same_result() {
    let v1 = request(&format!("{OPTIONS} RTSP/1.1"));
    let v2 = request(&format!("{OPTIONS} RTSP/2.13"));
    let v3 = request(&format!("{OPTIONS} RTSP/3.0"));
    let frame = [b'$', 0, 0, 3, 1, 2, 3];
    let body = b"SET_PARAMETER rtsp://h/s RTSP/2.0\r\nCSeq: 9\r\nContent-Length: 4\r\n\r\nabcd";
    let bare_lf = b"OPTIONS rtsp://h/s RTSP/1.0\nCSeq: 3\n\n";
    let wires: Vec<Vec<u8>> = vec![
        [&b"\r\n"[..], &frame, &v1, &frame, &v2, &v3, &v1].concat(),
        [&frame[..], &v2, &v1].concat(),
        [&v3[..], &v3, &v2, &v1].concat(),
        [&v3[..], body, &v3].concat(),
        [&b"\n\n\n"[..], bare_lf, &v3, bare_lf].concat(),
        b"garbage\r\nmore".to_vec(),
    ];
    for accept in [BOTH, only(RtspVersion::V1), only(RtspVersion::V2)] {
        for wire in &wires {
            every_split(accept, limits(), wire);
        }
    }
}

#[test]
fn a_request_in_rtsp_1_1_reaches_the_1_0_session_as_rtsp_1_0() {
    let got = whole(BOTH, b"OPTIONS rtsp://h/s RTSP/1.1\r\nCSeq: 7\r\n\r\n");
    assert_eq!(
        got.events,
        [
            "Chosen(V1)".to_owned(),
            "request \"OPTIONS rtsp://h/s RTSP/1.0\\r\\nCSeq: 7\\r\\n\\r\\n\"".to_owned(),
        ]
    );
    let got = whole(BOTH, b"OPTIONS rtsp://h/s rtsp/01.0\r\nCSeq: 7\r\n\r\n");
    assert_eq!(
        got.events[1],
        "request \"OPTIONS rtsp://h/s RTSP/1.0\\r\\nCSeq: 7\\r\\n\\r\\n\""
    );
}

#[test]
fn a_rtsp_1_session_answers_what_the_router_cut() {
    let mut router = router(BOTH, limits());
    let mut session = ServerSession::new(RtspServerConfig::new(
        limits(),
        broadcast_net::timeouts::Timeouts::for_profile(Profile::Device)
            .with_connect(SILENCE)
            .with_handshake(SILENCE)
            .with_read_idle(SILENCE)
            .with_write(SILENCE),
    ))
    .unwrap();
    router
        .on_data(b"OPTIONS rtsp://h/s RTSP/1.1\r\nCSeq: 7\r\n\r\n", start())
        .unwrap();
    let mut answered = false;
    while let Some(event) = router.next_event() {
        if let RouterEvent::Rtsp1Request(bytes) = event {
            let (answer, _) = session.handle_request(&bytes).unwrap();
            let answer = reply(&answer);
            assert_eq!((answer.status, answer.cseq.as_deref()), (200, Some("7")));
            answered = true;
        }
    }
    assert!(answered);
}

#[test]
fn the_head_cap_bounds_what_is_held_without_a_start_line() {
    let cap = 64;
    let small = limits().with_max_head_bytes(cap);
    let mut router = router(BOTH, small);
    let mut transcript = Transcript::default();
    let mut peak = 0;
    for _ in 0..1000 {
        if router.on_data(b"x", start()).is_err() {
            break;
        }
        peak = peak.max(router.buffered());
        drain(&mut router, &mut transcript);
    }
    assert!(peak <= cap + 1, "{peak} bytes held for a cap of {cap}");
    assert!(transcript.closed);
    assert_eq!(reply(&transcript.writes[0]).status, 400);
    assert_eq!(transcript.events, ["Abandoned(HeadTooLong)"]);
}

#[test]
fn a_start_line_over_the_cap_is_abandoned_and_nothing_is_held() {
    let cap = 64;
    let small = limits().with_max_head_bytes(cap);
    let line = format!("{OPTIONS}{} RTSP/2.0", "a".repeat(cap));
    let got = feed(BOTH, small, &[line.as_bytes()]);
    assert!(got.closed);
    assert_eq!(
        got.events,
        [format!(
            "{:?}",
            RouterEvent::Abandoned(Abandon::HeadTooLong)
        )]
    );
    let mut router = router(BOTH, small);
    router.on_data(line.as_bytes(), start()).unwrap();
    assert_eq!(router.buffered(), 0);
    assert_eq!(router.on_data(b"x", start()), Err(RouterError::Closed));
}

#[test]
fn a_refused_head_over_the_cap_is_answered_and_ends_the_connection() {
    let cap = 128;
    let small = limits().with_max_head_bytes(cap);
    let wire = format!("{OPTIONS} RTSP/1.0\r\nCSeq: 7\r\nX: {}", "a".repeat(cap));
    let got = feed(only(RtspVersion::V2), small, &[wire.as_bytes()]);
    assert!(got.closed);
    assert_eq!(reply(&got.writes[0]).status, 505);
    assert_eq!(got.events, ["Abandoned(HeadTooLong)"]);
}

#[test]
fn silence_ends_the_connection_at_the_callers_timeout_and_a_trickle_buys_nothing() {
    let mut router = router(BOTH, limits());
    let due = start().checked_add(SILENCE).unwrap();
    assert_eq!(router.next_deadline(), Some(due));
    let line = format!("{OPTIONS} RTSP/2.0");
    for (at, byte) in line.bytes().enumerate() {
        let now = start()
            .checked_add(Duration::from_millis(at as u64 * 100))
            .unwrap();
        router.on_data(&[byte], now).unwrap();
        assert_eq!(
            router.next_deadline(),
            Some(due),
            "a byte moves no deadline"
        );
    }
    router.on_deadline(due.checked_sub(Duration::from_nanos(1)).unwrap());
    assert!(!router.is_closed(), "before the deadline nothing happens");
    router.on_deadline(due);
    assert!(router.is_closed());
    assert_eq!(
        router.next_deadline(),
        None,
        "a deadline that passed is not asked again"
    );
    let mut transcript = Transcript::default();
    drain(&mut router, &mut transcript);
    assert_eq!(transcript.events, ["Abandoned(TimedOut)"]);
    assert!(transcript.closed && transcript.writes.is_empty());
    router.on_deadline(due);
    assert!(router.poll(Instant::ZERO).is_none() && router.next_event().is_none());
}

#[test]
fn a_refusal_gives_a_new_silence_and_an_accepted_request_none() {
    let mut router = router(BOTH, limits());
    let later = start().checked_add(Duration::from_secs(3)).unwrap();
    router
        .on_data(&request(&format!("{OPTIONS} RTSP/3.0")), later)
        .unwrap();
    assert_eq!(router.next_deadline(), later.checked_add(SILENCE));
    router
        .on_data(&request(&format!("{OPTIONS} RTSP/2.0")), later)
        .unwrap();
    assert_eq!(router.next_deadline(), None);
    assert_eq!(router.version(), Some(RtspVersion::V2));
    router.on_deadline(Instant::from_millis(u64::MAX / 4));
    assert!(
        !router.is_closed(),
        "a connection that is accepted has no router deadline"
    );
}

#[test]
fn a_peer_that_closes_ends_the_router() {
    let mut router = router(BOTH, limits());
    router.on_data(b"OPT", start()).unwrap();
    router.on_closed(start());
    assert!(router.is_closed());
    assert_eq!(router.buffered(), 0);
    assert_eq!(router.next_deadline(), None);
    assert_eq!(router.on_data(b"x", start()), Err(RouterError::Closed));
}

#[test]
fn a_frame_before_the_request_does_not_hide_the_cap() {
    let cap = 32;
    let small = limits().with_max_head_bytes(cap);
    let mut wire = vec![b'$', 0, 0, 200];
    wire.extend([0u8; 200]);
    wire.extend(request(&format!("{OPTIONS} RTSP/2.0")));
    let bytes: Vec<&[u8]> = wire.chunks(1).collect();
    let got = feed(BOTH, small, &bytes);
    assert!(
        got.closed,
        "a frame bigger than the cap waits for more than the cap"
    );
}

/// Found by `cargo fuzz` (`rtsp2_router`): the rewrite of `RTSP/1.13` shortened a line that the
/// scan had already measured, so a cut right after it saw a longer line.
#[test]
fn a_rewritten_start_line_is_the_same_line_however_the_input_is_cut() {
    let mut wire = request(&format!("{OPTIONS} RTSP/1.0"));
    wire.extend_from_slice(b"OPTIONS rtsp://h/m RTSP/1.13\r\nCSeq\r\n\r\n");
    every_split(BOTH, limits(), &wire);
    let one: Vec<&[u8]> = wire.chunks(1).collect();
    let got = feed(BOTH, limits(), &one);
    assert_eq!(
        got.events.last().map(String::as_str),
        Some("Abandoned(Unframeable)")
    );
}

/// Found by `cargo fuzz` (`rtsp2_router`): a long first line is too long whether or not its end came
/// in the same piece as its last bytes.
#[test]
fn a_first_line_over_the_cap_is_too_long_whether_or_not_its_end_arrived() {
    let cap = 64;
    let small = limits().with_max_head_bytes(cap);
    let mut wire = vec![b'x'; cap + 1];
    wire.push(b'\n');
    every_split(BOTH, small, &wire);
    let got = feed(BOTH, small, &[&wire]);
    assert_eq!(got.events, ["Abandoned(HeadTooLong)"]);
    let mut at_cap = vec![b'x'; cap];
    at_cap.push(b'\n');
    assert_eq!(
        feed(BOTH, small, &[&at_cap]).events,
        ["Abandoned(NotARequest)"]
    );
}

#[test]
fn a_first_line_of_exactly_the_cap_is_held_until_its_end_arrives() {
    let cap = 64;
    let small = limits().with_max_head_bytes(cap);
    let mut router = router(BOTH, small);
    router.on_data(&vec![b'x'; cap], start()).unwrap();
    assert!(!router.is_closed(), "a line of the cap is not over it");
    assert_eq!(router.buffered(), cap);
    router.on_data(b"x", start()).unwrap();
    assert!(router.is_closed());
}

#[test]
fn the_cap_counts_what_was_passed_over_before_the_first_line() {
    let cap = 64;
    let small = limits().with_max_head_bytes(cap);
    let mut wire = b"\r\n".repeat(20);
    wire.extend(format!("{OPTIONS} RTSP/2.0\r\n").bytes());
    assert!(wire.len() - 2 > cap && wire.len() - 2 - 40 <= cap);
    every_split(BOTH, small, &wire);
    let got = feed(BOTH, small, &[&wire]);
    assert_eq!(got.events, ["Abandoned(HeadTooLong)"]);
}

#[test]
fn what_precedes_a_refused_first_request_is_not_part_of_its_head() {
    let mut wire = b"\r\n$\x00\x00\x02ab\r\n".to_vec();
    wire.extend(request(&format!("{OPTIONS} RTSP/1.0")));
    wire.extend(request(&format!("{OPTIONS} RTSP/2.0")));
    let accept = only(RtspVersion::V2);
    every_split(accept, limits(), &wire);
    let got = feed(accept, limits(), &[&wire]);
    assert_eq!(got.events, ["Refused { major: 1, minor: 0 }", "Chosen(V2)"]);
    assert_eq!(reply(&got.writes[0]).cseq.as_deref(), Some("7"));
    assert_eq!(got.forwarded, request(&format!("{OPTIONS} RTSP/2.0")));
}

#[test]
fn a_request_that_cannot_be_framed_is_answered_in_the_version_of_the_connection() {
    let mut wire = request(&format!("{OPTIONS} RTSP/1.0"));
    wire.extend_from_slice(b"OPTIONS rtsp://h/s RTSP/1.0\r\nno colon here\r\n\r\n");
    let got = whole(BOTH, &wire);
    assert_eq!(
        got.events.last().map(String::as_str),
        Some("Abandoned(Unframeable)")
    );
    let answer = reply(&got.writes[0]);
    assert_eq!(
        (answer.version, answer.status),
        (rtsp_types::Version::V1_0, 400)
    );
    assert!(got.closed);
}

#[test]
fn a_frame_before_a_refused_request_does_not_lend_it_a_cseq() {
    let mut wire = vec![b'$', 0, 0, 10];
    wire.extend_from_slice(b"CSeq: 99\r\n");
    wire.extend_from_slice(b"OPTIONS rtsp://h/s RTSP/1.0\r\n\r\n");
    let got = whole(only(RtspVersion::V2), &wire);
    assert_eq!(got.writes.len(), 1);
    assert_eq!(reply(&got.writes[0]).cseq, None);
    every_split(only(RtspVersion::V2), limits(), &wire);
}

#[test]
fn a_length_on_a_continuation_line_and_a_space_before_the_colon_are_read_as_the_engine_reads_them()
{
    let engine = |head: &str| {
        let mut router = router(BOTH, limits());
        let first = format!("{OPTIONS} RTSP/3.0\r\n{head}\r\n\r\nab\r\nc");
        router.on_data(first.as_bytes(), start()).unwrap();
        router
            .on_data(&request(&format!("{OPTIONS} RTSP/1.0")), start())
            .unwrap();
        router.version()
    };
    for head in [
        "Content-Length:\r\n 5",
        "Content-Length : 5",
        "content-length\t:5",
        "X: a\r\n Content-Length: 9\r\nContent-Length: 5",
        "X: a\nContent-Length: 5",
    ] {
        assert_eq!(engine(head), Some(RtspVersion::V1), "{head:?}");
    }
}

#[test]
fn a_line_without_an_end_is_refused_at_the_cap_on_a_chosen_connection_too() {
    let cap = 256;
    let small = limits().with_max_head_bytes(cap);
    for first in ["RTSP/1.0", "RTSP/1.1"] {
        let mut router = router(BOTH, small);
        router
            .on_data(&request(&format!("{OPTIONS} {first}")), start())
            .unwrap();
        assert_eq!(router.version(), Some(RtspVersion::V1));
        assert!(!router.is_in_a_request());
        router.on_data(&vec![b'a'; cap], start()).unwrap();
        assert!(!router.is_closed(), "the cap is within the cap");
        assert!(router.is_in_a_request());
        router.on_data(b"a", start()).unwrap();
        assert!(router.is_closed());
        assert_eq!(router.buffered(), 0);
        let mut transcript = Transcript::default();
        drain(&mut router, &mut transcript);
        assert_eq!(
            transcript.events.last().map(String::as_str),
            Some("Abandoned(HeadTooLong)")
        );
        assert_eq!(
            reply(&transcript.writes[0]).version,
            rtsp_types::Version::V1_0
        );
    }
    let mut wire = request(&format!("{OPTIONS} RTSP/1.0"));
    wire.extend(vec![b'a'; cap + 1]);
    wire.extend_from_slice(b" * RTSP/1.0\r\n\r\n");
    every_split(BOTH, small, &wire);
}

#[test]
fn a_request_over_the_message_cap_is_refused_however_it_is_cut() {
    const CAP: usize = 200;
    let small = limits().with_max_message_bytes(CAP);
    let head = |body| format!("{OPTIONS} RTSP/1.0\r\nContent-Length: {body}\r\n\r\n");
    let fits = CAP - head(100).len();
    assert_eq!(head(fits).len() + fits, CAP);
    for (body, last) in [(fits, "request"), (fits + 1, "Abandoned(Unframeable)")] {
        let mut wire = head(body).into_bytes();
        wire.resize(wire.len() + body, b'x');
        every_split(BOTH, small, &wire);
        let got = feed(BOTH, small, &[&wire]);
        assert!(got.events[1].starts_with(last), "{:?}", got.events);
    }
}

#[test]
fn a_router_says_whether_a_request_has_begun() {
    let mut router = router(BOTH, limits());
    router.on_data(b"\r\n$\x00\x00\x01x", start()).unwrap();
    assert!(!router.is_in_a_request(), "frames and blank lines are none");
    router.on_data(b"O", start()).unwrap();
    assert!(router.is_in_a_request());
    router
        .on_data(b"PTIONS * RTSP/3.0\r\nContent-Length: 2\r\n\r\na", start())
        .unwrap();
    assert_eq!(router.buffered(), 0);
    assert!(router.is_in_a_request(), "a body that is skipped");
    router.on_data(b"b", start()).unwrap();
    assert!(!router.is_in_a_request());
}

#[test]
fn a_connection_survives_as_many_refusals_as_the_caller_allows() {
    for (allowed, accept) in [(0, BOTH), (1, BOTH), (3, only(RtspVersion::V1))] {
        let mut router = Router::new(
            RouterConfig::new(accept, limits()),
            SILENCE,
            allowed,
            start(),
        );
        if allowed == 3 {
            router
                .on_data(&request(&format!("{OPTIONS} RTSP/1.0")), start())
                .unwrap();
        }
        let refused = request(&format!("{OPTIONS} RTSP/3.0"));
        let mut transcript = Transcript::default();
        for _ in 0..allowed {
            router.on_data(&refused, start()).unwrap();
            assert!(!router.is_closed());
        }
        router.on_data(&refused, start()).unwrap();
        assert!(router.is_closed(), "{allowed}");
        assert_eq!(router.next_deadline(), None);
        drain(&mut router, &mut transcript);
        assert_eq!(transcript.writes.len(), allowed as usize + 1);
        assert!(transcript.writes.iter().all(|w| reply(w).status == 505));
        assert_eq!(
            transcript.events.last().map(String::as_str),
            Some("Abandoned(TooManyRefusals)")
        );
    }
}

#[test]
fn a_refusal_on_a_chosen_connection_sets_no_deadline() {
    let mut router = router(BOTH, limits());
    router
        .on_data(&request(&format!("{OPTIONS} RTSP/1.0")), start())
        .unwrap();
    router
        .on_data(&request(&format!("{OPTIONS} RTSP/2.0")), start())
        .unwrap();
    assert_eq!(router.next_deadline(), None);
}

#[test]
fn every_request_of_a_connection_is_written_as_rtsp_1_0() {
    let mut wire = Vec::new();
    for version in ["RTSP/1.1", "RTSP/1.0", "RTSP/1.25", "RTSP/01.0"] {
        wire.extend(request(&format!("{OPTIONS} {version}")));
    }
    every_split(BOTH, limits(), &wire);
    let want = format!(
        "request {:?}",
        String::from_utf8(request(&format!("{OPTIONS} RTSP/1.0"))).unwrap()
    );
    let got = whole(BOTH, &wire).events;
    assert_eq!(got[0], "Chosen(V1)");
    assert_eq!(got[1..], [want.clone(), want.clone(), want.clone(), want]);
}
