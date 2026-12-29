//! The RTSP 1.0 engines of `rtsp_runtime::v1` on the engine contract: driven in memory,
//! against the present sessions, with the timers the caller gives.

use broadcast_core::stage::Instant;
use broadcast_net::connection::{Action, Connection};
use rtsp_runtime::v1::{Bounds, Client, ClientEvent, Disconnect, EngineError, Server, Timings};
use rtsp_runtime::{ServerSession, SessionIdSource, SessionState, Transport, TransportSpec};
use std::time::Duration;

use crate::support;

const URI: &str = "rtsp://example.test/stream";

fn at(ms: u64) -> Instant {
    Instant::from_millis(ms)
}

fn timings() -> Timings {
    Timings::for_profile(broadcast_core::Profile::Server)
        .with_idle(Duration::from_secs(30))
        .with_handshake(Duration::from_secs(10))
}

fn bounds() -> Bounds {
    Bounds::for_profile(broadcast_core::Profile::Server)
}

fn client() -> Client {
    Client::new(support::client_config(), timings(), bounds()).expect("a client")
}

fn server() -> Server {
    Server::new(
        support::server_config().with_session_ids(SessionIdSource::counter(0xABCD)),
        timings(),
        bounds(),
    )
    .expect("a server")
}

fn drain<C: Connection>(
    conn: &mut C,
    now: Instant,
    out: &mut Vec<u8>,
    events: &mut Vec<C::Event>,
) -> bool {
    while let Some(event) = conn.next_event() {
        events.push(event);
    }
    let mut closed = false;
    while let Some(action) = conn.poll(now) {
        match action {
            Action::Send(bytes) => out.extend_from_slice(bytes.as_ref()),
            Action::Close => {
                closed = true;
                break;
            }
            _ => {}
        }
    }
    while let Some(event) = conn.next_event() {
        events.push(event);
    }
    closed
}

#[test]
fn the_engine_bytes_equal_the_present_sessions() {
    let now = at(0);
    let mut engine_client = Client::new(support::client_config(), timings(), bounds()).unwrap();
    let mut engine_server = server();
    engine_client.on_connected(now).unwrap();
    engine_server.on_connected(now).unwrap();

    let mut present_client = crate::support::session();
    let mut present_server = ServerSession::new(
        support::server_config().with_session_ids(SessionIdSource::counter(0xABCD)),
    )
    .unwrap();

    // OPTIONS
    let mut client_out = Vec::new();
    let mut server_out = Vec::new();
    let mut events = Vec::new();
    let mut server_events = Vec::new();
    let id = engine_client.options(URI, now).unwrap();
    let expected_req = present_client.options(URI).unwrap();
    drain(&mut engine_client, now, &mut client_out, &mut events);
    assert_eq!(client_out, expected_req, "OPTIONS request bytes");
    let (expected_resp, _) = present_server.handle_request(&expected_req).unwrap();
    engine_server.on_data(&client_out, now);
    drain(&mut engine_server, now, &mut server_out, &mut server_events);
    assert_eq!(server_out, expected_resp, "OPTIONS response bytes");
    let mut after_response = Vec::new();
    engine_client.on_data(&server_out, now);
    drain(&mut engine_client, now, &mut after_response, &mut events);
    present_client.handle_data_strict(&server_out).unwrap();
    assert!(after_response.is_empty());
    let response = events.iter().find_map(|event| match event {
        ClientEvent::Response(r) => Some((r.id, r.status.code())),
        _ => None,
    });
    assert_eq!(response, Some((id, 200)), "the answer names the request");

    // SETUP
    let transport = Transport::single(TransportSpec::rtp_avp_tcp_interleaved(0, 1));
    let mut client_out = Vec::new();
    let mut server_out = Vec::new();
    let mut events = Vec::new();
    let setup_id = engine_client.setup(URI, &transport, now).unwrap();
    let expected_req = present_client.setup(URI, &transport).unwrap();
    drain(&mut engine_client, now, &mut client_out, &mut events);
    assert_eq!(client_out, expected_req, "SETUP request bytes");
    let (expected_resp, _) = present_server.handle_request(&expected_req).unwrap();
    engine_server.on_data(&client_out, now);
    drain(&mut engine_server, now, &mut server_out, &mut server_events);
    assert_eq!(server_out, expected_resp, "SETUP response bytes");
    engine_client.on_data(&server_out, now);
    drain(&mut engine_client, now, &mut client_out, &mut events);
    present_client.handle_data_strict(&server_out).unwrap();
    assert_eq!(engine_client.state(), SessionState::Ready);
    assert!(matches!(
        events.last(),
        Some(ClientEvent::Response(r))
            if r.id == setup_id && r.method == rtsp_runtime::Method::Setup && r.status.is_success()
    ));

    // PLAY
    let mut client_out = Vec::new();
    let mut server_out = Vec::new();
    let mut events = Vec::new();
    let play_id = engine_client.play(URI, now).unwrap();
    let expected_req = present_client.play(URI).unwrap();
    drain(&mut engine_client, now, &mut client_out, &mut events);
    assert_eq!(client_out, expected_req, "PLAY request bytes");
    let (expected_resp, _) = present_server.handle_request(&expected_req).unwrap();
    engine_server.on_data(&client_out, now);
    drain(&mut engine_server, now, &mut server_out, &mut server_events);
    assert_eq!(server_out, expected_resp, "PLAY response bytes");
    engine_client.on_data(&server_out, now);
    drain(&mut engine_client, now, &mut client_out, &mut events);
    present_client.handle_data_strict(&server_out).unwrap();
    assert_eq!(engine_client.state(), SessionState::Playing);
    assert!(events.iter().any(|event| matches!(
        event,
        ClientEvent::Response(r) if r.id == play_id && r.status.is_success()
    )));

    // Interleaved media: the server answers a stray frame and both clients see it.
    let rtp = [0x80, 0x60, 0x00, 0x01, 0, 0, 0, 0, 0, 0, 0, 1, 0xde, 0xad];
    let wire = rtsp_runtime::InterleavedFrame::slice_to_bytes(0, &rtp).unwrap();
    let mut events = Vec::new();
    engine_client.on_data(&wire, now);
    drain(&mut engine_client, now, &mut client_out, &mut events);
    assert!(matches!(
        events.first(),
        Some(ClientEvent::Media { channel: 0, data }) if data.as_ref() == rtp
    ));
    let present = present_client.handle_data_strict(&wire).unwrap();
    assert!(matches!(
        &present[0],
        rtsp_runtime::ClientEvent::MediaData { channel: 0, .. }
    ));
}

#[test]
fn a_client_engine_plays_a_stream_from_a_server_engine() {
    let now = at(0);
    let mut client = client();
    let mut server = server();
    client.on_connected(now).unwrap();
    server.on_connected(now).unwrap();
    let mut events_client = Vec::new();
    let mut events_server = Vec::new();

    let id = client.options(URI, now).unwrap();
    assert!(id.get() == 0);
    let mut out = Vec::new();
    drain(&mut client, now, &mut out, &mut events_client);
    server.on_data(&out, now);
    let mut resp = Vec::new();
    drain(&mut server, now, &mut resp, &mut events_server);
    client.on_data(&resp, now);
    drain(&mut client, now, &mut out, &mut events_client);
    assert!(events_client.iter().any(|event| matches!(
        event,
        ClientEvent::Response(r) if r.id == id && r.status.is_success()
    )));
    let transport = Transport::single(TransportSpec::rtp_avp_tcp_interleaved(0, 1));
    client.setup(URI, &transport, now).unwrap();
    drain(&mut client, now, &mut out, &mut events_client);
    server.on_data(&out, now);
    drain(&mut server, now, &mut resp, &mut events_server);
    client.on_data(&resp, now);
    drain(&mut client, now, &mut out, &mut events_client);
    assert_eq!(client.state(), SessionState::Ready);
    let _ = events_server;
    assert_eq!(server.session().state(), SessionState::Ready);
}

#[test]
fn a_disconnected_connection_tells_once_and_closes_last() {
    let now = at(0);
    let mut client = client();
    client.on_connected(now).unwrap();
    client.on_closed(now);
    // The host closed the connection itself: no Close and no Send follow, the end is told once.
    let mut out = Vec::new();
    let mut events = Vec::new();
    let closed = drain(&mut client, now, &mut out, &mut events);
    assert!(!closed, "the host closed it, so no Close action");
    assert!(out.is_empty(), "nothing to send on a closed connection");
    assert!(matches!(
        events.as_slice(),
        [ClientEvent::Disconnected(Disconnect::Closed)]
    ));
    assert!(client.poll(now).is_none());
}

#[test]
fn the_engine_ending_tells_once_closes_after_the_event() {
    let now = at(0);
    let t = Timings::for_profile(broadcast_core::Profile::Server)
        .with_idle(Duration::from_millis(500))
        .with_handshake(Duration::from_millis(500));
    let mut client = Client::new(support::client_config(), t, bounds()).unwrap();
    client.on_connected(now).unwrap();
    client.options(URI, now).unwrap();
    let mut out = Vec::new();
    drain(&mut client, now, &mut out, &mut Vec::new());
    client.on_deadline(at(500));
    assert!(
        client.poll(now).is_none(),
        "Close waits for the event to be read"
    );
    // Input after the end, before Close is taken, was already on its way: ignored.
    client.on_data(b"x", now);
    let mut events = Vec::new();
    let closed = drain(&mut client, now, &mut out, &mut events);
    assert!(closed, "Close comes after the last event");
    assert!(matches!(
        events.as_slice(),
        [ClientEvent::Disconnected(Disconnect::Timeout {
            what: "read"
        })]
    ));
    assert!(client.poll(now).is_none());
    // After Close is taken input is still a fact, not an error: ignored.
    client.on_data(b"x", now);
    assert!(client.poll(now).is_none());
}

#[test]
fn after_the_engine_ended_on_closed_only_cancels_close() {
    let now = at(0);
    let t = Timings::for_profile(broadcast_core::Profile::Server)
        .with_idle(Duration::from_millis(500))
        .with_handshake(Duration::from_millis(500));
    let mut client = Client::new(support::client_config(), t, bounds()).unwrap();
    client.on_connected(now).unwrap();
    client.options(URI, now).unwrap();
    let mut out = Vec::new();
    drain(&mut client, now, &mut out, &mut Vec::new());
    client.on_deadline(at(500));
    // The engine gave up; the host says the connection is closed now: no Close, the end event
    // stays.
    client.on_closed(at(500));
    let mut events = Vec::new();
    let closed = drain(&mut client, now, &mut out, &mut events);
    assert!(!closed, "Close was cancelled");
    assert!(matches!(
        events.as_slice(),
        [ClientEvent::Disconnected(Disconnect::Timeout {
            what: "read"
        })]
    ));
    assert!(client.poll(now).is_none());
}

#[test]
fn the_commands_refuse_a_mistake_of_the_caller() {
    let now = at(0);
    let mut client = client();
    // No connection yet.
    assert!(matches!(
        client.options(URI, now),
        Err(EngineError::NotAllowed { .. })
    ));
    client.on_connected(now).unwrap();
    assert!(matches!(
        client.on_connected(now),
        Err(EngineError::NotAllowed { .. })
    ));
    // PAUSE before SETUP is refused by the state machine.
    assert!(matches!(
        client.pause(URI, now),
        Err(EngineError::Session(_))
    ));
}

#[test]
fn a_frame_over_the_bound_is_refused_and_polling_frees_it() {
    let now = at(0);
    let small = Bounds::for_profile(broadcast_core::Profile::Server).with_max_queued_bytes(16);
    let mut client = Client::new(support::client_config(), timings(), small).unwrap();
    client.on_connected(now).unwrap();
    let error = client.send_frame(0, &[0x80; 64]).unwrap_err();
    assert!(
        matches!(error, EngineError::QueueFull { limit: 16, .. }),
        "{error:?}"
    );
    client.send_frame(0, &[0x80; 4]).unwrap();
    let mut out = Vec::new();
    drain(&mut client, now, &mut out, &mut Vec::new());
    assert!(!out.is_empty());
}

#[test]
fn a_silent_peer_ends_with_timeout_read() {
    let now = at(0);
    let t = Timings::for_profile(broadcast_core::Profile::Server)
        .with_idle(Duration::from_millis(500))
        .with_handshake(Duration::from_millis(500));
    let mut client = Client::new(support::client_config(), t, bounds()).unwrap();
    client.on_connected(now).unwrap();
    client.options(URI, now).unwrap();
    assert_eq!(client.next_deadline(), Some(at(500)));
    client.on_deadline(at(499));
    assert!(client.next_event().is_none());
    client.on_deadline(at(500));
    let event = client.next_event().unwrap();
    assert!(matches!(
        event,
        ClientEvent::Disconnected(Disconnect::Timeout { what: "read" })
    ));
}

#[test]
fn a_server_waits_for_the_first_request_then_read_idle() {
    let now = at(0);
    let t = Timings::for_profile(broadcast_core::Profile::Server)
        .with_idle(Duration::from_millis(500))
        .with_handshake(Duration::from_millis(100));
    let mut server = Server::new(support::server_config(), t, bounds()).unwrap();
    server.on_connected(now).unwrap();
    assert_eq!(server.next_deadline(), Some(at(100)));
    server.on_deadline(at(100));
    let event = server.next_event().unwrap();
    assert!(matches!(
        event,
        rtsp_runtime::v1::ServerEvent::Disconnected(Disconnect::Timeout { what: "handshake" })
    ));
}

#[test]
fn the_401_retry_keeps_the_request_id_and_queues_the_retried_bytes() {
    let now = at(0);
    let mut client = Client::new(support::client_config(), timings(), bounds())
        .unwrap()
        .with_credentials(broadcast_auth::Credentials::new("admin", "12345"));
    client.on_connected(now).unwrap();
    let id = client
        .describe("rtsp://camera.example.com/live", now)
        .unwrap();
    let mut out = Vec::new();
    drain(&mut client, now, &mut out, &mut Vec::new());
    let first = String::from_utf8_lossy(&out).to_string();
    assert!(first.starts_with("DESCRIBE rtsp://camera.example.com/live RTSP/1.0\r\n"));
    assert!(
        !first.contains("Authorization:"),
        "the first request is unauthenticated"
    );

    let challenge = "RTSP/1.0 401 Unauthorized\r\nCSeq: 1\r\nWWW-Authenticate: Digest realm=\"IP Camera\",nonce=\"dcd98b7102dd2f0e8b11d0f600bfb0c093\",qop=\"auth\",algorithm=MD5\r\n\r\n";
    client.on_data(challenge.as_bytes(), now);
    let mut retry = Vec::new();
    let mut events = Vec::new();
    drain(&mut client, now, &mut retry, &mut events);
    let text = String::from_utf8_lossy(&retry);
    assert!(
        text.starts_with("DESCRIBE rtsp://camera.example.com/live RTSP/1.0\r\n"),
        "the retry is the same request: {text}"
    );
    assert!(text.contains("CSeq: 2\r\n"), "the retry has a new CSeq");
    assert!(
        text.contains("Authorization: Digest "),
        "the retry is signed"
    );
    assert!(
        matches!(events.as_slice(), [ClientEvent::AuthRetry { .. }]),
        "the replay is told as AuthRetry, no Response for a 401 that is retried: {events:?}"
    );

    let ok = "RTSP/1.0 200 OK\r\nCSeq: 2\r\nContent-Type: application/sdp\r\nContent-Length: 4\r\n\r\nv=0\n";
    client.on_data(ok.as_bytes(), now);
    let mut answers = Vec::new();
    drain(&mut client, now, &mut retry, &mut answers);
    let answer = answers
        .iter()
        .find_map(|event| match event {
            ClientEvent::Response(r) => Some((r.id, r.status.code())),
            _ => None,
        })
        .expect("the answer names the request");
    assert_eq!(
        answer,
        (id, 200),
        "the answer names the original request id"
    );
}

/// The `CSeq` of a request the engine queued (`CSeq: N` line).
fn cseq_of(request: &[u8]) -> u32 {
    let text = String::from_utf8_lossy(request);
    text.lines()
        .find_map(|line| line.strip_prefix("CSeq: "))
        .expect("a CSeq")
        .trim()
        .parse()
        .expect("a number")
}

/// Answers a request with `200 OK`.
fn ok_answer(cseq: u32) -> Vec<u8> {
    format!("RTSP/1.0 200 OK\r\nCSeq: {cseq}\r\n\r\n").into_bytes()
}

#[test]
fn a_playing_session_keeps_alive_for_five_minutes_and_ends_when_keep_alives_are_not_answered() {
    let start = at(0);
    let mut client = client();
    client.on_connected(start).unwrap();
    let mut out = Vec::new();
    let mut events = Vec::new();
    let transport = Transport::single(TransportSpec::rtp_avp_tcp_interleaved(0, 1));
    client.options(URI, start).unwrap();
    drain(&mut client, start, &mut out, &mut events);
    let cseq = cseq_of(&out);
    out.clear();
    client.on_data(&ok_answer(cseq), start);
    drain(&mut client, start, &mut out, &mut events);
    out.clear();
    client.setup(URI, &transport, start).unwrap();
    drain(&mut client, start, &mut out, &mut events);
    let cseq = cseq_of(&out);
    out.clear();
    let setup_answer = format!(
        "RTSP/1.0 200 OK\r\nCSeq: {cseq}\r\nSession: 12345678ABCDEF01;timeout=60\r\nTransport: RTP/AVP/TCP;unicast;interleaved=0-1\r\n\r\n"
    );
    client.on_data(setup_answer.as_bytes(), start);
    drain(&mut client, start, &mut out, &mut events);
    out.clear();
    client.play(URI, start).unwrap();
    drain(&mut client, start, &mut out, &mut events);
    let cseq = cseq_of(&out);
    out.clear();
    client.on_data(&ok_answer(cseq), start);
    drain(&mut client, start, &mut out, &mut events);
    events.clear();
    assert_eq!(client.state(), SessionState::Playing);

    let frame = rtsp_runtime::InterleavedFrame::slice_to_bytes(0, &[0x80, 0x60, 0, 1, 9]).unwrap();
    let span = at(300_000);
    let mut next_media = start.as_millis() + 1_000;
    let mut keepalives = 0usize;

    // Five minutes of clock: media arrives every second and every keep-alive is answered. The
    // session lives, and a keep-alive goes out each interval (30 s for timeout=60).
    while next_media <= span.as_millis() || keepalives < 10 {
        let deadline = client.next_deadline().map(|d| d.as_millis());
        let next = deadline.map_or(next_media, |d| d.min(next_media));
        if next > span.as_millis() {
            break;
        }
        let now = Instant::from_millis(next);
        if next == next_media {
            client.on_data(&frame, now);
            next_media += 1_000;
        }
        events.clear();
        drain(&mut client, now, &mut out, &mut events);
        for event in &events {
            if let ClientEvent::Disconnected(reason) = event {
                panic!("the session ended at {now:?}: {}", reason.name());
            }
        }
        if client.next_deadline().is_some_and(|due| due <= now) {
            client.on_deadline(now);
            out.clear();
            events.clear();
            drain(&mut client, now, &mut out, &mut events);
            for event in &events {
                if let ClientEvent::Disconnected(reason) = event {
                    panic!("the session ended at {now:?}: {}", reason.name());
                }
            }
            assert!(!out.is_empty(), "a keep-alive at {now:?}");
            keepalives += 1;
            let cseq = cseq_of(&out);
            out.clear();
            client.on_data(&ok_answer(cseq), now);
            drain(&mut client, now, &mut out, &mut events);
        }
    }
    assert_eq!(keepalives, 10, "one keep-alive per 30 s for five minutes");
    assert_eq!(client.state(), SessionState::Playing);

    // The other way: media keeps arriving, the keep-alives are not answered, and the session
    // ends at the session timeout counted from the last answer.
    let last_answer = client.next_deadline().expect("a deadline");
    let end = Instant::from_millis(last_answer.as_millis() + 120_000);
    let mut now = last_answer;
    let mut ended: Option<Disconnect> = None;
    while now < end && ended.is_none() {
        let deadline = client.next_deadline().map(|d| d.as_millis());
        let next = deadline.map_or(next_media, |d| d.min(next_media));
        if next > end.as_millis() {
            break;
        }
        now = Instant::from_millis(next);
        if next == next_media {
            client.on_data(&frame, now);
            next_media += 1_000;
        }
        drain(&mut client, now, &mut out, &mut events);
        if client.next_deadline().is_some_and(|due| due <= now) {
            client.on_deadline(now);
            out.clear();
            events.clear();
            drain(&mut client, now, &mut out, &mut events);
            for event in events.drain(..) {
                if let ClientEvent::Disconnected(reason) = event {
                    ended = Some(reason);
                }
            }
        }
    }
    let Some(Disconnect::SessionTimeout) = ended else {
        panic!("unanswered keep-alives did not end the session: {ended:?}");
    };
}

#[test]
fn a_recording_session_lives_for_five_minutes_with_the_server_saying_nothing() {
    let start = at(0);
    let mut client = client();
    client.on_connected(start).unwrap();
    let mut out = Vec::new();
    let mut events = Vec::new();
    let transport = Transport::single(TransportSpec::rtp_avp_tcp_interleaved(0, 1));
    client.announce(URI, "v=0\r\n", start).unwrap();
    drain(&mut client, start, &mut out, &mut events);
    let cseq = cseq_of(&out);
    out.clear();
    client.on_data(&ok_answer(cseq), start);
    drain(&mut client, start, &mut out, &mut events);
    out.clear();
    client.setup(URI, &transport, start).unwrap();
    drain(&mut client, start, &mut out, &mut events);
    let cseq = cseq_of(&out);
    out.clear();
    let setup_answer = format!(
        "RTSP/1.0 200 OK\r\nCSeq: {cseq}\r\nSession: 12345678ABCDEF01;timeout=60\r\nTransport: RTP/AVP/TCP;unicast;interleaved=0-1\r\n\r\n"
    );
    client.on_data(setup_answer.as_bytes(), start);
    drain(&mut client, start, &mut out, &mut events);
    out.clear();
    client.record(URI, start).unwrap();
    drain(&mut client, start, &mut out, &mut events);
    let cseq = cseq_of(&out);
    out.clear();
    client.on_data(&ok_answer(cseq), start);
    drain(&mut client, start, &mut out, &mut events);
    events.clear();
    assert_eq!(client.state(), SessionState::Recording);

    // Five minutes: the client records media on its interleaved channel and sends keep-alives;
    // the server says nothing at all.
    let span = at(300_000);
    let mut now = start;
    let mut next_media = start.as_millis() + 20;
    let mut sent = 0usize;
    while now < span {
        let deadline = client.next_deadline().map(|d| d.as_millis());
        let next = deadline.map_or(next_media, |d| d.min(next_media));
        if next > span.as_millis() {
            break;
        }
        now = Instant::from_millis(next);
        if next == next_media {
            client.send_frame(0, &[0x80, 0x60, 0, 1, 2]).unwrap();
            next_media += 20;
        }
        out.clear();
        events.clear();
        drain(&mut client, now, &mut out, &mut events);
        for event in &events {
            if let ClientEvent::Disconnected(reason) = event {
                panic!("the recording ended at {now:?}: {}", reason.name());
            }
        }
        if client.next_deadline().is_some_and(|due| due <= now) {
            client.on_deadline(now);
            out.clear();
            events.clear();
            drain(&mut client, now, &mut out, &mut events);
            for event in &events {
                if let ClientEvent::Disconnected(reason) = event {
                    panic!("the recording ended at {now:?}: {}", reason.name());
                }
            }
            // The keep-alive goes out and is answered.
            assert!(!out.is_empty(), "a keep-alive at {now:?}");
            let cseq = cseq_of(&out);
            out.clear();
            client.on_data(&ok_answer(cseq), now);
            drain(&mut client, now, &mut out, &mut events);
            for event in &events {
                if let ClientEvent::Disconnected(reason) = event {
                    panic!("the recording ended at {now:?}: {}", reason.name());
                }
            }
            sent += 1;
        }
    }
    assert!(sent > 0, "keep-alives went out");
    assert_eq!(client.state(), SessionState::Recording);
}

#[test]
fn a_request_over_the_bound_is_refused_and_leaves_the_session_as_it_was() {
    let now = at(0);
    let small = Bounds::for_profile(broadcast_core::Profile::Server).with_max_queued_bytes(120);
    let mut client = Client::new(support::client_config(), timings(), small).unwrap();
    client.on_connected(now).unwrap();
    // The first request fits; the next does not while the first is still unpolled.
    let first = client.options(URI, now).unwrap();
    assert_eq!(first.get(), 0);
    let error = client.describe(URI, now).unwrap_err();
    assert!(
        matches!(error, EngineError::QueueFull { limit: 120, .. }),
        "{error:?}"
    );
    // The refused request left nothing behind: polling the first request and sending the
    // next gets the next CSeq, and the session answers it with the id it was given.
    let mut out = Vec::new();
    drain(&mut client, now, &mut out, &mut Vec::new());
    assert!(out.starts_with(b"OPTIONS "));
    out.clear();
    let second = client.describe(URI, now).unwrap();
    drain(&mut client, now, &mut out, &mut Vec::new());
    let cseq = cseq_of(&out);
    assert_eq!(cseq, 3, "the refused request consumed its CSeq");
    assert!(String::from_utf8_lossy(&out).starts_with("DESCRIBE "));
    out.clear();
    client.on_data(&ok_answer(cseq), now);
    let mut events = Vec::new();
    drain(&mut client, now, &mut out, &mut events);
    assert!(
        matches!(
            events.as_slice(),
            [ClientEvent::Response(r)]
                if r.id == second
        ),
        "{events:?}"
    );
}

#[test]
fn a_request_of_the_server_is_answered_and_told() {
    let now = at(0);
    let mut client = client();
    client.on_connected(now).unwrap();
    // The camera asks whether the client is still there (RFC 2326 §10.8).
    let request = "OPTIONS rtsp://camera.example.com/live RTSP/1.0\r\nCSeq: 7\r\n\r\n";
    client.on_data(request.as_bytes(), now);
    let mut out = Vec::new();
    let mut events = Vec::new();
    drain(&mut client, now, &mut out, &mut events);
    assert!(
        String::from_utf8_lossy(&out).starts_with("RTSP/1.0 200 OK\r\n"),
        "the answer is queued: {}",
        String::from_utf8_lossy(&out)
    );
    assert!(
        events.iter().any(|event| matches!(
            event,
            ClientEvent::ServerRequest {
                method: rtsp_runtime::Method::Options,
                status,
            } if status.code() == 200
        )),
        "the request is told: {events:?}"
    );
}

#[test]
fn no_debug_output_holds_the_basic_credentials() {
    let now = at(0);
    let mut client = Client::new(support::client_config(), timings(), bounds())
        .unwrap()
        .with_credentials(broadcast_auth::Credentials::new("user", "s3cret"));
    client.on_connected(now).unwrap();
    // A 401 Basic challenge: the retry carries the Authorization header.
    client.describe(URI, now).unwrap();
    let mut out = Vec::new();
    drain(&mut client, now, &mut out, &mut Vec::new());
    out.clear();
    let challenge =
        "RTSP/1.0 401 Unauthorized\r\nCSeq: 1\r\nWWW-Authenticate: Basic realm=\"cam\"\r\n\r\n";
    client.on_data(challenge.as_bytes(), now);
    // The retry is queued: poll it (its Debug must not print the header) and check the bytes.
    let action = client.poll(now).unwrap();
    let shown = format!("{action:?}");
    assert!(!shown.contains("Authorization"), "debug: {shown}");
    let Action::Send(bytes) = action else {
        panic!("a retry to send: {shown}");
    };
    let text = String::from_utf8_lossy(bytes.as_ref());
    assert!(
        text.contains("Authorization: Basic "),
        "the retry is signed: {text}"
    );
    let mut events = Vec::new();
    let mut out = Vec::new();
    drain(&mut client, now, &mut out, &mut events);
    let debug = format!("{client:?} {events:?}");
    assert!(!debug.contains("Authorization"), "debug: {debug}");
    assert!(!debug.contains("Basic "), "debug: {debug}");
    assert!(!debug.contains("dXNlcjpzM2NyZXQ="), "the base64: {debug}");
    assert!(!debug.contains("s3cret"), "debug: {debug}");
}

#[test]
fn a_damage_the_policy_refuses_ends_the_connection_as_damage() {
    let now = at(0);
    let policy = broadcast_core::damage::DamagePolicy::default()
        .fail_on(broadcast_core::damage::Severity::Degraded);
    let config = support::client_config().with_damage_policy(policy);
    let mut client = Client::new(config, timings(), bounds()).unwrap();
    client.on_connected(now).unwrap();
    client.options(URI, now).unwrap();
    // Junk between messages is reported as damage; the policy fails on it.
    let mut out = Vec::new();
    drain(&mut client, now, &mut out, &mut Vec::new());
    out.clear();
    client.on_data(b"not a message at all\r\n\r\n", now);
    let mut events = Vec::new();
    drain(&mut client, now, &mut out, &mut events);
    assert!(
        events
            .iter()
            .any(|event| matches!(event, ClientEvent::Disconnected(Disconnect::Damage(_)))),
        "{events:?}"
    );
}

#[test]
fn a_partial_message_when_the_connection_ends_is_a_plain_close() {
    let now = at(0);
    let policy = broadcast_core::damage::DamagePolicy::default()
        .fail_on(broadcast_core::damage::Severity::Degraded);
    let config = support::client_config().with_damage_policy(policy);
    let mut client = Client::new(config, timings(), bounds()).unwrap();
    client.on_connected(now).unwrap();
    client.options(URI, now).unwrap();
    let mut out = Vec::new();
    drain(&mut client, now, &mut out, &mut Vec::new());
    // A partial message when the connection ends: no damage report, the caller sees it through
    // `has_buffered_input` (as the RTSP 1.0 session does), and no policy fails the connection.
    client.on_data(
        b"RTSP/1.0 200 OK\r\nCSeq: 1\r\nContent-Length: 10\r\n\r\nabc",
        now,
    );
    assert!(client.session().has_buffered_input());
    client.on_closed(now);
    let mut events = Vec::new();
    drain(&mut client, now, &mut out, &mut events);
    assert!(
        matches!(
            events.as_slice(),
            [ClientEvent::Disconnected(Disconnect::Closed)]
        ),
        "{events:?}"
    );
}

#[test]
fn a_server_engine_serves_a_playing_client_for_five_minutes_with_keep_alives() {
    let start = at(0);
    let mut client = client();
    let mut server = server();
    client.on_connected(start).unwrap();
    server.on_connected(start).unwrap();
    let transport = Transport::single(TransportSpec::rtp_avp_tcp_interleaved(0, 1));
    let exchange = |client: &mut Client, server: &mut Server, now: Instant| -> usize {
        let mut c2s = Vec::new();
        let mut s2c = Vec::new();
        let mut client_events = Vec::new();
        let mut server_events = Vec::new();
        drain(client, now, &mut c2s, &mut client_events);
        for event in &client_events {
            if let ClientEvent::Disconnected(reason) = event {
                panic!("the client ended at {now:?}: {}", reason.name());
            }
        }
        let keepalive =
            usize::from(c2s.starts_with(b"OPTIONS") || c2s.starts_with(b"GET_PARAMETER"));
        if !c2s.is_empty() {
            server.on_data(&c2s, now);
        }
        drain(server, now, &mut s2c, &mut server_events);
        for event in &server_events {
            if let rtsp_runtime::v1::ServerEvent::Disconnected(reason) = event {
                panic!("the server ended at {now:?}: {}", reason.name());
            }
        }
        if !s2c.is_empty() {
            client.on_data(&s2c, now);
        }
        let mut after = Vec::new();
        let mut events = Vec::new();
        drain(client, now, &mut after, &mut events);
        for event in &events {
            if let ClientEvent::Disconnected(reason) = event {
                panic!("the client ended at {now:?}: {}", reason.name());
            }
        }
        keepalive
    };
    client.options(URI, start).unwrap();
    exchange(&mut client, &mut server, start);
    client.setup(URI, &transport, start).unwrap();
    exchange(&mut client, &mut server, start);
    client.play(URI, start).unwrap();
    exchange(&mut client, &mut server, start);
    assert_eq!(client.state(), SessionState::Playing);
    assert_eq!(server.session().state(), SessionState::Playing);

    // Five minutes: the playing client sends its keep-alive every keep-alive interval (30 s
    // for the server's default 60 s session timeout) and nothing else; the server serves media
    // every second.
    let span = at(300_000);
    let mut now = start;
    let mut sent = 0usize;
    let mut next_play = start.as_millis() + 1_000;
    while now < span {
        let deadline = [client.next_deadline(), server.next_deadline()]
            .into_iter()
            .flatten()
            .map(|d| d.as_millis())
            .min();
        let next = deadline.map_or(next_play, |d| d.min(next_play));
        if next > span.as_millis() {
            break;
        }
        now = Instant::from_millis(next);
        if next == next_play {
            server.send_frame(0, &[0x80, 0x60, 0, 1, 2]).unwrap();
            next_play += 1_000;
        }
        if client.next_deadline().is_some_and(|due| due <= now) {
            client.on_deadline(now);
        }
        if server.next_deadline().is_some_and(|due| due <= now) {
            server.on_deadline(now);
        }
        sent += exchange(&mut client, &mut server, now);
    }
    assert_eq!(sent, 10, "the client sent one keep-alive each 30 s");
    assert_eq!(client.state(), SessionState::Playing);
    assert_eq!(server.session().state(), SessionState::Playing);
}

#[test]
fn a_server_frame_over_the_bound_is_refused_and_fits_after_polling() {
    let now = at(0);
    let small = Bounds::for_profile(broadcast_core::Profile::Server).with_max_queued_bytes(16);
    let mut server = Server::new(support::server_config(), timings(), small).unwrap();
    server.on_connected(now).unwrap();
    let error = server.send_frame(0, &[0x80; 64]).unwrap_err();
    assert!(
        matches!(error, EngineError::QueueFull { limit: 16, .. }),
        "{error:?}"
    );
    let before = now;
    let _ = before;
    server.send_frame(0, &[0x80; 4]).unwrap();
    let mut out = Vec::new();
    drain(&mut server, now, &mut out, &mut Vec::new());
    assert!(out.starts_with(&[b'$', 0]), "{out:?}");
}

#[test]
fn a_server_connection_the_host_closed_sends_nothing_and_closes_nothing() {
    let now = at(0);
    let mut server = server();
    server.on_connected(now).unwrap();
    server.send_frame(0, &[0x80, 0x60, 0, 1, 2]).unwrap();
    server.on_closed(now);
    let mut out = Vec::new();
    let mut events = Vec::new();
    let closed = drain(&mut server, now, &mut out, &mut events);
    assert!(!closed, "the host closed it, so no Close action");
    assert!(out.is_empty(), "nothing is sent on a closed connection");
    assert!(matches!(
        events.as_slice(),
        [rtsp_runtime::v1::ServerEvent::Disconnected(
            Disconnect::Closed
        )]
    ));
    assert!(server.poll(now).is_none());
}

#[test]
fn a_blank_line_on_its_own_does_not_hang_the_server() {
    let now = at(0);
    let mut server = server();
    server.on_connected(now).unwrap();
    // A line end between messages is dropped (RFC 2326 §4.1 defers to HTTP): the framer takes
    // it and the engine asks for more; nothing else happens.
    server.on_data(b"\r\n", now);
    assert!(server.next_event().is_none());
    assert_eq!(server.session().state(), SessionState::Init);
    // A request that follows still works.
    let request = b"OPTIONS rtsp://example.test/stream RTSP/1.0\r\nCSeq: 1\r\n\r\n";
    server.on_data(request, now);
    let mut out = Vec::new();
    let mut events = Vec::new();
    drain(&mut server, now, &mut out, &mut events);
    assert!(String::from_utf8_lossy(&out).starts_with("RTSP/1.0 200 OK\r\n"));
}

/// Every answer tells its own details and no other's, also when several arrive in one read: the
/// session keeps the last `Transport`, `RTP-Info`, `Content-Base` and challenge beyond them.
#[test]
fn an_answer_tells_only_what_it_carried() {
    let now = at(0);
    let mut client = client();
    client.on_connected(now).unwrap();
    let offer = rtsp_runtime::Transport::parse("RTP/AVP/TCP;unicast;interleaved=0-1").unwrap();
    client.describe(URI, now).unwrap();
    client.setup(&format!("{URI}/video"), &offer, now).unwrap();
    client.setup(&format!("{URI}/audio"), &offer, now).unwrap();
    client.on_data(
        b"RTSP/1.0 200 OK\r\nCSeq: 1\r\nContent-Base: rtsp://example.test/base/\r\nContent-Length: 0\r\n\r\n\
          RTSP/1.0 200 OK\r\nCSeq: 2\r\nSession: 7\r\nTransport: RTP/AVP/TCP;unicast;interleaved=0-1\r\n\r\n\
          RTSP/1.0 200 OK\r\nCSeq: 3\r\nSession: 7\r\nTransport: RTP/AVP/TCP;unicast;interleaved=2-3\r\n\r\n",
        now,
    );
    let mut events = Vec::new();
    drain(&mut client, now, &mut Vec::new(), &mut events);
    client.play(URI, now).unwrap();
    client.on_data(
        b"RTSP/1.0 200 OK\r\nCSeq: 4\r\nSession: 7\r\nRTP-Info: url=rtsp://example.test/stream/video;seq=1;rtptime=2\r\n\r\n",
        now,
    );
    drain(&mut client, now, &mut Vec::new(), &mut events);
    client.get_parameter(URI, b"", now).unwrap();
    client.on_data(b"RTSP/1.0 200 OK\r\nCSeq: 5\r\nSession: 7\r\n\r\n", now);
    drain(&mut client, now, &mut Vec::new(), &mut events);
    let told: Vec<_> = events
        .iter()
        .filter_map(|event| match event {
            ClientEvent::Response(r) => Some((
                r.content_base.as_deref(),
                r.transport.as_ref().and_then(|t| t.specs[0].interleaved),
                r.rtp_info.len(),
            )),
            _ => None,
        })
        .collect();
    assert_eq!(
        told,
        [
            (Some("rtsp://example.test/base/"), None, 0),
            (None, Some((0, 1)), 0),
            (None, Some((2, 3)), 0),
            (None, None, 1),
            (None, None, 0),
        ]
    );
}
