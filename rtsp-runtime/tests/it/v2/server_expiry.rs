//! How long a session of [`Server`] lasts without its client (RFC 7826 §10.5, §18.49, App. B.4,
//! App. C.1.6.2).

use core::time::Duration;

use broadcast_core::stage::Instant;
use rtsp_runtime::v2::{
    ConnectionEnd, DeltaSeconds, DescribeAnswer, Rtsp2ServerTimings, ServerConfig, ServerEvent,
    SessionEnd, SessionHandle, SessionState, StreamHandle,
};

use super::bench::{
    Bench, MOVIE, complete, conn, counted, limits, npt, paused, setup, stored, ticket, track,
};
use super::server_asks::ended;

const TIMEOUT: Duration = Duration::from_secs(40);
const GRACE: Duration = Duration::from_secs(5);
const MOMENT: Duration = Duration::from_nanos(1);
const TCP: &str = "RTP/AVP/TCP;unicast;interleaved=0-1";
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

const PACKET: Duration = Duration::from_secs(20);

impl Bench {
    /// Time passes, and a packet of `stream` goes out every 20 seconds.
    fn stream_for(&mut self, stream: StreamHandle, packets: usize) {
        for _ in 0..packets {
            self.server.send_rtp(stream, b"media").unwrap();
            self.drop_written();
            self.wait(PACKET);
        }
    }

    fn first_stream(&self, session: SessionHandle) -> StreamHandle {
        self.server.streams(session)[0].0
    }

    /// Two streams in Play, each over the transport given for it.
    fn playing_over(&mut self, transports: [&str; 2]) -> SessionHandle {
        let id = self.ask(1, &setup(0, transports[0]));
        let id = id.session().unwrap().to_owned();
        let more = setup(1, transports[1]) + &format!("Session: {id}\n");
        assert_eq!(self.ask(1, &more).status, 200);
        assert_eq!(self.ask(1, &request("PLAY", MOVIE, &id)).status, 200);
        self.seen.clear();
        self.server.sessions().last().unwrap()
    }
}

/// The design: while media goes out inside the connection the session stays. After a PAUSE it has the
/// time from the PAUSE, whatever was sent before.
#[test]
fn media_inside_the_connection_keeps_a_session() {
    let mut bench = bench();
    let (session, id) = bench.playing(1, 2);
    let stream = bench.first_stream(session);
    bench.stream_for(stream, 1_000);
    assert_eq!(bench.server.state(session), Some(SessionState::Play));
    assert_eq!(bench.ask(1, &request("PAUSE", MOVIE, &id)).status, 200);
    bench.seen.clear();
    assert_ends_after(&mut bench, session, TIMEOUT + GRACE);
}

/// A host that sends nothing has no TCP to tell it that the client has gone.
#[test]
fn a_session_that_plays_without_media_ends() {
    let mut bench = bench();
    let (session, _) = bench.playing(1, 1);
    assert_ends_after(&mut bench, session, TIMEOUT + GRACE);

    // Media that stops: one more lifetime after the one in which there was some.
    let (session, _) = bench.playing(1, 1);
    let stream = bench.first_stream(session);
    bench.server.send_rtp(stream, b"last").unwrap();
    bench.drop_written();
    bench.wait(TIMEOUT + GRACE);
    assert_eq!(has_expired(&mut bench), []);
    assert_ends_after(&mut bench, session, TIMEOUT + GRACE);
}

/// App. B.4, Table 12: "Timeout: Stop Media playout". A stream inside the connection says nothing of one
/// that goes to an address, where nobody may be any more.
#[test]
fn one_stream_over_udp_needs_a_sign_of_life() {
    for transports in [[UDP, UDP], [UDP, TCP], [TCP, UDP]] {
        let mut bench = bench();
        let session = bench.playing_over(transports);
        let streams = bench.server.streams(session);
        for (stream, _) in streams {
            // Over UDP the host sends it.
            let _ = bench.server.send_rtp(stream, b"media");
        }
        bench.drop_written();
        assert_ends_after(&mut bench, session, TIMEOUT + GRACE);
    }
}

/// While a session can end there is a time to look at it.
#[test]
fn a_session_always_has_a_deadline() {
    let mut bench = bench();
    let (session, id) = bench.playing(1, 1);
    let stream = bench.first_stream(session);
    let is_due = |bench: &Bench| {
        let latest = bench.now.checked_add(TIMEOUT + GRACE).unwrap();
        assert!(
            bench
                .server
                .next_deadline()
                .is_some_and(|due| due <= latest)
        );
    };
    is_due(&bench);
    bench.stream_for(stream, 10);
    is_due(&bench);
    bench
        .server
        .notify(session, &ended(&[0]), bench.now)
        .unwrap();
    bench.drop_written();
    is_due(&bench);
    bench.send(1, "RTSP/2.0 200 OK\nCSeq: 0");
    bench.events();
    is_due(&bench);
    bench.ask(1, &request("PAUSE", MOVIE, &id));
    is_due(&bench);
    bench.server.on_closed(conn(1), bench.now).unwrap();
    is_due(&bench);
}

/// A connection that ends while media goes over it was a sign of life until then.
#[test]
fn the_time_starts_when_the_connection_of_the_media_ends() {
    for is_host in [false, true] {
        let mut bench = bench();
        let (session, id) = bench.playing(1, 1);
        let stream = bench.first_stream(session);
        bench.stream_for(stream, 50);
        bench.server.send_rtp(stream, b"media").unwrap();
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
    let stream = bench.first_stream(session);
    bench.accept(2);
    bench.ask(2, &request("SET_PARAMETER", MOVIE, &id));
    bench.server.on_closed(conn(2), bench.now).unwrap();
    // The first connection has no session of its own any more, but media.
    bench.server.send_rtp(stream, b"media").unwrap();
    bench.drop_written();
    bench.wait(Duration::from_secs(9));
    assert_eq!(bench.server.state(session), Some(SessionState::Play));
    bench.server.on_closed(conn(1), bench.now).unwrap();
    bench.events();
    assert_ends_after(&mut bench, session, TIMEOUT + GRACE);
}

/// Once the end was told the client has a whole lifetime to say what it wants next, whatever URI the
/// only stream is named by. A packet that goes out later still counts.
#[test]
fn after_the_end_of_the_stream_the_client_has_its_time() {
    for by_stream in [false, true] {
        let mut bench = bench();
        let (session, _) = bench.playing(1, 1);
        let stream = bench.first_stream(session);
        bench.stream_for(stream, 50);
        bench.server.send_rtp(stream, b"last").unwrap();
        bench.drop_written();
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
    let mut bench = bench();
    let (session, _) = bench.playing(1, 1);
    let stream = bench.first_stream(session);
    bench
        .server
        .notify(session, &ended(&[0]), bench.now)
        .unwrap();
    bench.asked(1);
    bench.send(1, "RTSP/2.0 200 OK\nCSeq: 0");
    bench.stream_for(stream, 1);
    bench.wait(TIMEOUT + GRACE - PACKET);
    assert_eq!(has_expired(&mut bench), []);
    assert_ends_after(&mut bench, session, TIMEOUT + GRACE);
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

/// Another SETUP of the stream takes the media off the connection, and what went out before is no excuse.
#[test]
fn a_transport_that_changes_changes_the_rule() {
    let mut bench = bench();
    let (session, id) = bench.playing(1, 1);
    let stream = bench.first_stream(session);
    bench.server.send_rtp(stream, b"media").unwrap();
    bench.drop_written();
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
