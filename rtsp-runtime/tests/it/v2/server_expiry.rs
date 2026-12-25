//! How long a session of [`Server`] lasts without its client (RFC 7826 §10.5, §18.49, App. B.4,
//! App. C.1.6.2).

use core::time::Duration;

use broadcast_core::stage::Instant;
use rtsp_runtime::v2::{
    ConnectionEnd, DeltaSeconds, DescribeAnswer, Rtsp2ServerTimings, ServerConfig, ServerEvent,
    SessionEnd, SessionHandle, SessionState,
};

use super::bench::{
    Bench, MOVIE, complete, conn, counted, limits, npt, paused, setup, stored, ticket, track,
};
use super::server_asks::ended;

const TIMEOUT: Duration = Duration::from_secs(40);
const GRACE: Duration = Duration::from_secs(5);
const MOMENT: Duration = Duration::from_nanos(1);
const UDP: &str = "RTP/AVP;unicast;dest_addr=\":4000\"/\":4001\"";

fn bench_with(limits: rtsp_runtime::v2::Rtsp2ServerLimits, grace: Duration) -> Bench {
    let timings = Rtsp2ServerTimings::rfc7826().with_session_grace(grace);
    let config = ServerConfig::new(limits, timings).unwrap();
    let timeout = DeltaSeconds::new(TIMEOUT.as_secs()).unwrap();
    let mut bench = Bench::new(counted(config.with_session_timeout(timeout).unwrap()));
    bench.accept(1);
    bench
}

fn bench() -> Bench {
    bench_with(limits(), GRACE)
}

fn request(method: &str, uri: &str, id: &str) -> String {
    format!("{method} {uri} RTSP/2.0\nCSeq: 5\nSession: {id}\n")
}

fn has_expired(bench: &mut Bench) -> Vec<SessionHandle> {
    let of = |event: ServerEvent| match event {
        ServerEvent::SessionEnded {
            session, reason, ..
        } => {
            assert_eq!(reason, SessionEnd::TimedOut);
            Some(session)
        }
        _ => None,
    };
    bench.events().into_iter().filter_map(of).collect()
}

/// The session ends when `time` has passed from now, and not a nanosecond earlier.
fn assert_ends_after(bench: &mut Bench, session: SessionHandle, time: Duration) {
    let due = bench.now.checked_add(time).unwrap();
    assert!(bench.server.next_deadline().is_some_and(|at| at <= due));
    bench.wait(time - MOMENT);
    assert_eq!(has_expired(bench), []);
    assert!(bench.server.state(session).is_some());
    assert_eq!(bench.server.next_deadline(), Some(due));
    bench.wait(MOMENT);
    assert_eq!(has_expired(bench), [session]);
    assert_eq!(bench.server.state(session), None);
}

#[test]
fn a_silent_session_ends_at_its_timeout_and_the_grace() {
    for grace in [Duration::ZERO, GRACE] {
        let mut bench = bench_with(limits(), grace);
        let (session, id) = bench.ready(1, 2);
        let time = TIMEOUT + grace;
        assert_ends_after(&mut bench, session, time);
        // Nobody tells the client: it finds out (§17.4.18).
        assert_eq!(bench.responses(1), []);
        assert_eq!(bench.ask(1, &request("PLAY", MOVIE, &id)).status, 454);
        // The connection is idle from then on.
        bench.wait(Duration::from_secs(10));
        let events = bench.events();
        assert!(matches!(
            events[..],
            [ServerEvent::Disconnected {
                reason: ConnectionEnd::Idle,
                ..
            }]
        ));
        assert_eq!(bench.server.next_deadline(), None);
    }
}

/// §18.49: 60 seconds when the SETUP answer says nothing. The preset has no grace.
#[test]
fn a_session_lasts_sixty_seconds_unless_it_was_told() {
    let mut bench = Bench::connected();
    let (session, _) = bench.ready(1, 1);
    assert_eq!(Rtsp2ServerTimings::rfc7826().session_grace, Duration::ZERO);
    assert_ends_after(&mut bench, session, Duration::from_secs(60));
}

/// §13.3 and §10.5 have any request with the `Session` header count, whatever is answered to it.
#[test]
fn every_request_that_names_the_session_is_a_sign_of_life() {
    let requests = [
        ("OPTIONS", MOVIE.to_owned(), 200),
        ("SET_PARAMETER", MOVIE.to_owned(), 200),
        ("GET_PARAMETER", MOVIE.to_owned(), 200),
        ("PAUSE", MOVIE.to_owned(), 200),
        ("PLAY", track(0), 460),
        ("PAUSE", track(7), 404),
        ("RECORD", MOVIE.to_owned(), 501),
    ];
    for (method, uri, status) in requests {
        let mut bench = bench();
        let (session, id) = bench.ready(1, 2);
        for _ in 0..3 {
            bench.wait(TIMEOUT + GRACE - MOMENT);
            let got = bench.ask(1, &request(method, &uri, &id));
            assert_eq!(got.status, status, "{method}");
            assert_eq!(bench.server.last_heard(session), Some(bench.now));
        }
        bench.seen.clear();
        assert_ends_after(&mut bench, session, TIMEOUT + GRACE);
    }
}

/// What is not from the client of this session keeps nothing alive.
#[test]
fn nothing_else_is_a_sign_of_life() {
    let mut bench = bench();
    let (session, id) = bench.ready(1, 1);
    let (other, other_id) = bench.ready(1, 1);
    let heard = bench.server.last_heard(session);
    bench.wait(Duration::from_secs(30));
    for text in [
        "OPTIONS * RTSP/2.0\nCSeq: 1".to_owned(),
        format!("DESCRIBE {MOVIE} RTSP/2.0\nCSeq: 1\nSession: {id}\n"),
        request("SET_PARAMETER", MOVIE, &other_id),
        request("SET_PARAMETER", MOVIE, "nobody"),
        // One that cannot be answered is no request (§18.20).
        format!("SET_PARAMETER {MOVIE} RTSP/2.0\nSession: {id}\n"),
        format!("SET_PARAMETER {MOVIE} RTSP/1.0\nCSeq: 1\nSession: {id}\n"),
        // §10.5 names requests and RTCP, not answers.
        format!("RTSP/2.0 200 OK\nCSeq: 1\nSession: {id}\n"),
    ] {
        bench.send(1, &text);
        bench.serve();
        assert_eq!(bench.server.last_heard(session), heard, "{text}");
    }
    let stream = bench.server.streams(session)[0].0;
    bench.server.send_rtcp(stream, b"report").unwrap();
    bench.wait(TIMEOUT + GRACE - Duration::from_secs(30));
    assert_eq!(has_expired(&mut bench), [session]);
    assert!(bench.server.state(other).is_some());
}

/// The boundary of the design: RTCP on the RTCP channel counts, RTP on the RTP channel does not.
#[test]
fn rtcp_keeps_a_session_and_rtp_does_not() {
    let frame = |channel: u8| [&[b'$', channel, 0, 4][..], b"data"].concat();
    for (channel, is_life) in [(0, false), (1, true), (2, false), (9, false)] {
        let mut bench = bench();
        let (session, _) = bench.ready(1, 1);
        bench.wait(Duration::from_secs(30));
        bench.feed(1, &frame(channel));
        bench.events();
        let left = if is_life {
            TIMEOUT + GRACE
        } else {
            TIMEOUT + GRACE - Duration::from_secs(30)
        };
        assert_ends_after(&mut bench, session, left);
    }
}

/// App. C.1.6.2 for UDP, where the host sees it.
#[test]
fn the_host_can_say_that_the_client_is_there() {
    let mut bench = bench();
    bench.ask(1, &setup(0, UDP));
    let session = bench.server.sessions().next().unwrap();
    bench.seen.clear();
    bench.wait(Duration::from_secs(44));
    bench.server.mark_alive(session, bench.now).unwrap();
    assert_ends_after(&mut bench, session, TIMEOUT + GRACE);
    assert!(bench.server.mark_alive(session, bench.now).is_err());
}

/// The design: a session whose media goes over a connection that is there does not end while it plays.
/// Over UDP it does, and so it does in Ready. After a PAUSE the time starts.
#[test]
fn a_session_that_plays_over_its_connection_does_not_end() {
    let long = Duration::from_secs(100_000);
    let mut bench = bench();
    let (session, id) = bench.playing(1, 1);
    assert_eq!(bench.server.next_deadline(), None);
    let stream = bench.server.streams(session)[0].0;
    bench.server.send_rtp(stream, b"media").unwrap();
    bench.received(1);
    bench.wait(long);
    assert_eq!(bench.server.state(session), Some(SessionState::Play));
    assert_eq!(bench.ask(1, &request("PAUSE", MOVIE, &id)).status, 200);
    bench.seen.clear();
    assert_ends_after(&mut bench, session, TIMEOUT + GRACE);

    let got = bench.ask(1, &setup(0, UDP));
    let id = got.session().unwrap().to_owned();
    let session = bench.server.sessions().next().unwrap();
    assert_eq!(bench.ask(1, &request("PLAY", MOVIE, &id)).status, 200);
    bench.seen.clear();
    // App. B.4, Table 12: "Timeout: Stop Media playout".
    assert_ends_after(&mut bench, session, TIMEOUT + GRACE);
}

/// The connection was the sign of life, so the time starts when it ends, and with a new one it is that
/// of the requests.
#[test]
fn the_time_starts_when_the_connection_of_the_media_ends() {
    for is_host in [false, true] {
        let mut bench = bench();
        let (session, id) = bench.playing(1, 1);
        bench.wait(Duration::from_secs(1_000));
        if is_host {
            bench.server.disconnect(conn(1), bench.now).unwrap();
        } else {
            bench.server.on_closed(conn(1), bench.now).unwrap();
        }
        bench.events();
        bench.wait(TIMEOUT);
        bench.accept(2);
        bench.ask(2, &request("SET_PARAMETER", MOVIE, &id));
        // Still Play, but its media has no way to go.
        assert_eq!(bench.server.state(session), Some(SessionState::Play));
        bench.seen.clear();
        assert_ends_after(&mut bench, session, TIMEOUT + GRACE);
    }
}

/// The session is controlled over another connection than its media uses: the latter counts.
#[test]
fn the_connection_of_the_media_counts_not_that_of_the_control() {
    let mut bench = bench();
    let (session, id) = bench.playing(1, 1);
    bench.accept(2);
    bench.ask(2, &request("SET_PARAMETER", MOVIE, &id));
    bench.server.on_closed(conn(2), bench.now).unwrap();
    // The first connection has no session of its own any more, but media.
    bench.wait(Duration::from_secs(9));
    assert_eq!(bench.server.state(session), Some(SessionState::Play));
    bench.server.on_closed(conn(1), bench.now).unwrap();
    bench.events();
    assert_ends_after(&mut bench, session, TIMEOUT + GRACE);
}

/// Once the end was told there is no media to say by itself that the client has gone. As long as some
/// still goes out the session stays.
#[test]
fn after_the_end_of_the_stream_the_time_counts() {
    let mut bench = bench();
    let (session, id) = bench.playing(1, 1);
    let stream = bench.server.streams(session)[0].0;
    bench.server.send_rtp(stream, b"before").unwrap();
    bench.wait(Duration::from_secs(1_000));
    let notify = |bench: &mut Bench| {
        let now = bench.now;
        bench.server.notify(session, &ended(&[0]), now).unwrap();
        bench.drop_written();
        bench.send(1, "RTSP/2.0 200 OK\nCSeq: 0");
        bench.events();
    };
    notify(&mut bench);
    // It was told ahead of time, and the last packet goes out later.
    bench.wait(Duration::from_secs(20));
    bench.server.send_rtp(stream, b"last").unwrap();
    bench.received(1);
    bench.wait(TIMEOUT + GRACE - Duration::from_secs(20));
    assert_eq!(has_expired(&mut bench), []);
    assert_ends_after(&mut bench, session, TIMEOUT + GRACE);

    // A new PLAY plays again.
    let (session, id2) = bench.playing(1, 1);
    assert_ne!(id, id2);
    let now = bench.now;
    bench.server.notify(session, &ended(&[0]), now).unwrap();
    bench.asked(1);
    assert!(bench.server.next_deadline().is_some());
    bench.ask(1, &request("PLAY", MOVIE, &id2));
    bench.send(1, "RTSP/2.0 200 OK\nCSeq: 1");
    assert_eq!(bench.server.next_deadline(), None);
}

/// What was sent before the end was told is no reason to stay, and the only stream of a session may be
/// named by its own URI.
#[test]
fn a_stream_that_has_ended_keeps_nothing() {
    for by_stream in [false, true] {
        let mut bench = bench();
        let (session, _) = bench.playing(1, 1);
        let stream = bench.server.streams(session)[0].0;
        bench.server.send_rtp(stream, b"last").unwrap();
        bench.received(1);
        let mut notice = ended(&[0]);
        if by_stream {
            notice = notice.for_stream(stream);
        }
        bench.server.notify(session, &notice, bench.now).unwrap();
        bench.asked(1);
        bench.send(1, "RTSP/2.0 200 OK\nCSeq: 0");
        bench.events();
        assert_ends_after(&mut bench, session, TIMEOUT + GRACE);
    }
}

/// The end of one stream of several is not the end.
#[test]
fn one_stream_that_ends_starts_no_time() {
    let mut bench = bench();
    let (session, _) = bench.playing(1, 2);
    let streams = bench.server.streams(session);
    let now = bench.now;
    let one = ended(&[1]).for_stream(streams[1].0);
    bench.server.notify(session, &one, now).unwrap();
    bench.asked(1);
    bench.send(1, "RTSP/2.0 200 OK\nCSeq: 0");
    bench.wait(Duration::from_secs(1_000));
    assert_eq!(bench.server.state(session), Some(SessionState::Play));
    let both = ended(&[0, 1]);
    bench.server.notify(session, &both, bench.now).unwrap();
    bench.asked(1);
    bench.wait(TIMEOUT + GRACE);
    assert_eq!(has_expired(&mut bench), [session]);
}

/// A client that waits for the host is not silent. Its time starts with the answer.
#[test]
fn a_session_does_not_end_while_the_host_owes_an_answer() {
    let mut bench = bench();
    let (session, id) = bench.ready(1, 1);
    bench.send(1, &request("PAUSE", MOVIE, &id));
    let question = ticket(&bench.events()[0]).unwrap();
    bench.wait(Duration::from_secs(1_000));
    assert_eq!(bench.server.state(session), Some(SessionState::Ready));
    bench.server.respond(question, paused(), bench.now).unwrap();
    bench.drop_written();
    bench.events();
    assert_ends_after(&mut bench, session, TIMEOUT + GRACE);
    // When the connection ends the question does too.
    let (session, id) = bench.ready(1, 1);
    bench.send(1, &request("PAUSE", MOVIE, &id));
    bench.wait(Duration::from_secs(1_000));
    bench.server.on_closed(conn(1), bench.now).unwrap();
    bench.events();
    assert_ends_after(&mut bench, session, TIMEOUT + GRACE);
}

/// A request counts from the time it arrives, although it waits behind another one, also over a
/// connection the session has not been on.
#[test]
fn a_request_that_waits_has_been_heard() {
    let mut bench = bench();
    let (session, id) = bench.ready(1, 1);
    bench.accept(2);
    let describe = format!("DESCRIBE {MOVIE} RTSP/2.0\nCSeq: 1");
    bench.send(2, &describe);
    bench.events();
    bench.wait(Duration::from_secs(44));
    bench.send(2, &request("SET_PARAMETER", MOVIE, &id));
    assert_eq!(bench.server.last_heard(session), Some(bench.now));
    assert_ends_after(&mut bench, session, TIMEOUT + GRACE);
}

/// What the server has not looked at, because too much waits before it, may be a sign of life. So the
/// session stays until it was looked at.
#[test]
fn a_session_does_not_end_over_what_the_server_did_not_read() {
    let mut bench = bench_with(limits().with_max_queued_requests(1), GRACE);
    let (session, _) = bench.ready(1, 1);
    let describe = format!("DESCRIBE {MOVIE} RTSP/2.0\nCSeq: 1");
    let answer = || DescribeAnswer::new("text/plain", "x").unwrap();
    bench.send(1, &describe);
    let question = ticket(&bench.events()[0]).unwrap();
    bench.wait(Duration::from_secs(20));
    bench.feed(1, b"$\x01\x00\x01x");
    bench.wait(Duration::from_secs(500));
    bench.responses(1);
    assert_eq!(has_expired(&mut bench), []);
    bench.server.respond(question, answer(), bench.now).unwrap();
    bench.drop_written();
    bench.events();
    assert_ends_after(&mut bench, session, TIMEOUT + GRACE);

    // Nothing in it was a sign of life: the time counts all the same from when it was read.
    let (session, id) = bench.ready(1, 1);
    let (other, other_id) = bench.ready(1, 1);
    bench.send(1, &describe);
    let question = ticket(&bench.events()[0]).unwrap();
    bench.send(1, &request("SET_PARAMETER", MOVIE, &other_id));
    bench.wait(Duration::from_secs(500));
    bench.server.respond(question, answer(), bench.now).unwrap();
    bench.drop_written();
    assert!(bench.server.state(session).is_some() && bench.server.state(other).is_some());
    bench.wait(TIMEOUT + GRACE - MOMENT);
    assert_eq!(has_expired(&mut bench), []);
    bench.wait(MOMENT);
    assert_eq!(has_expired(&mut bench), [session, other]);

    // Nor when the connection ends first.
    assert_eq!(bench.ask(1, &request("PLAY", MOVIE, &id)).status, 454);
    let (session, _) = bench.ready(1, 1);
    bench.send(1, &describe);
    bench.send(1, &describe);
    bench.wait(Duration::from_secs(500));
    bench.server.on_closed(conn(1), bench.now).unwrap();
    bench.events();
    assert_ends_after(&mut bench, session, TIMEOUT + GRACE);
}

/// Many sessions, each with its own time, whatever order they were made in.
#[test]
fn each_session_has_its_own_time() {
    let mut bench = bench();
    let mut sessions = Vec::new();
    for _ in 0..4 {
        sessions.push(bench.ready(1, 1));
        bench.wait(Duration::from_secs(10));
    }
    bench.ask(1, &request("SET_PARAMETER", MOVIE, &sessions[0].1));
    bench.seen.clear();
    // Heard 0, 30, 20 and 10 seconds ago.
    let mut order = Vec::new();
    for _ in 0..45 {
        bench.wait(Duration::from_secs(1));
        order.extend(has_expired(&mut bench).into_iter().map(|s| (s, bench.now)));
    }
    let at = |seconds: u64| Instant::from_millis(1_000 + seconds * 1_000);
    let wanted = [
        (sessions[1].0, at(10 + 45)),
        (sessions[2].0, at(20 + 45)),
        (sessions[3].0, at(30 + 45)),
        (sessions[0].0, at(40 + 45)),
    ];
    assert_eq!(order, wanted);
}

/// A clock that jumps ends everything that is due, once, and leaves no deadline behind.
#[test]
fn a_clock_that_jumps() {
    let mut bench = bench();
    let sessions: Vec<_> = (0..3).map(|_| bench.ready(1, 1).0).collect();
    bench.wait(Duration::from_secs(1_000_000));
    assert_eq!(has_expired(&mut bench), sessions);
    assert_eq!(bench.server.sessions().count(), 0);
}

/// A session at the end of time does not end, and nothing overflows.
#[test]
fn a_deadline_the_clock_cannot_hold_is_none() {
    let mut bench = Bench::connected();
    bench.now = Instant::from_nanos(u64::MAX - 1_000_000_000);
    bench.accept(2);
    let (session, _) = bench.ready(2, 1);
    let end = Instant::from_nanos(u64::MAX);
    bench.server.on_deadline(end);
    assert!(bench.server.state(session).is_some());
    assert_eq!(bench.server.next_deadline(), None);
}

/// Another SETUP of the stream takes the media off the connection, and the time starts.
#[test]
fn a_transport_that_changes_changes_the_rule() {
    let mut bench = bench();
    let (session, id) = bench.playing(1, 1);
    bench.send(1, &(setup(0, UDP) + &format!("Session: {id}\n")));
    let events = bench.events();
    let ServerEvent::Setup { offers, .. } = &events[0] else {
        panic!("{events:?}")
    };
    let answer = rtsp_runtime::v2::SetupAnswer::new(
        complete(&offers[0]),
        npt(),
        stored(),
        rtsp_runtime::v2::MediaExtent::Unchanged,
    );
    let answer = answer
        .unwrap()
        .with_change_point(super::bench::from_npt(3), super::bench::rtp_info(&track(0)))
        .unwrap();
    bench
        .server
        .respond(ticket(&events[0]).unwrap(), answer, bench.now)
        .unwrap();
    bench.responses(1);
    assert_eq!(bench.server.state(session), Some(SessionState::Play));
    assert_ends_after(&mut bench, session, TIMEOUT + GRACE);
}
