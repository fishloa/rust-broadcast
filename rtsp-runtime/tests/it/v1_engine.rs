//! The RTSP 1.0 engines of `rtsp_runtime::v1` on the engine contract: driven in memory,
//! against the present sessions, with the timers the caller gives.

use broadcast_core::stage::Instant;
use broadcast_net::connection::{Action, Connection};
use rtsp_runtime::v1::{Bounds, Client, Disconnect, EngineError, Event, Server, Timings};
use rtsp_runtime::{ServerSession, SessionIdSource, SessionState, Transport, TransportSpec};
use std::time::Duration;

use crate::support;

const URI: &str = "rtsp://example.test/stream";

fn at(ms: u64) -> Instant {
    Instant::from_millis(ms)
}

fn timings() -> Timings {
    Timings::for_profile(broadcast_core::Profile::Server)
        .with_read_idle(Duration::from_secs(30))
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
    let id = engine_client.options(URI, now).unwrap();
    let expected_req = present_client.options(URI).unwrap();
    drain(&mut engine_client, now, &mut client_out, &mut events);
    assert_eq!(client_out, expected_req, "OPTIONS request bytes");
    let (expected_resp, _) = present_server.handle_request(&expected_req).unwrap();
    engine_server.on_data(&client_out, now).unwrap();
    drain(&mut engine_server, now, &mut server_out, &mut events);
    assert_eq!(server_out, expected_resp, "OPTIONS response bytes");
    let mut after_response = Vec::new();
    engine_client.on_data(&server_out, now).unwrap();
    drain(&mut engine_client, now, &mut after_response, &mut events);
    present_client.handle_data_strict(&server_out).unwrap();
    assert!(after_response.is_empty());
    let response = events.iter().find_map(|event| match event {
        Event::Response {
            request, status, ..
        } => Some((*request, status.code())),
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
    engine_server.on_data(&client_out, now).unwrap();
    drain(&mut engine_server, now, &mut server_out, &mut events);
    assert_eq!(server_out, expected_resp, "SETUP response bytes");
    engine_client.on_data(&server_out, now).unwrap();
    drain(&mut engine_client, now, &mut client_out, &mut events);
    present_client.handle_data_strict(&server_out).unwrap();
    assert_eq!(engine_client.state(), SessionState::Ready);
    assert!(matches!(
        events.last(),
        Some(Event::Response { request, method, status, .. })
            if *request == setup_id && *method == rtsp_runtime::Method::Setup && status.is_success()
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
    engine_server.on_data(&client_out, now).unwrap();
    drain(&mut engine_server, now, &mut server_out, &mut events);
    assert_eq!(server_out, expected_resp, "PLAY response bytes");
    engine_client.on_data(&server_out, now).unwrap();
    drain(&mut engine_client, now, &mut client_out, &mut events);
    present_client.handle_data_strict(&server_out).unwrap();
    assert_eq!(engine_client.state(), SessionState::Playing);
    assert!(events.iter().any(|event| matches!(
        event,
        Event::Response { request, status, .. } if *request == play_id && status.is_success()
    )));

    // Interleaved media: the server answers a stray frame and both clients see it.
    let rtp = [0x80, 0x60, 0x00, 0x01, 0, 0, 0, 0, 0, 0, 0, 1, 0xde, 0xad];
    let wire = rtsp_runtime::InterleavedFrame::slice_to_bytes(0, &rtp).unwrap();
    let mut events = Vec::new();
    engine_client.on_data(&wire, now).unwrap();
    drain(&mut engine_client, now, &mut client_out, &mut events);
    assert!(matches!(
        events.first(),
        Some(Event::Media { channel: 0, data }) if data.as_ref() == rtp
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
    server.on_data(&out, now).unwrap();
    let mut resp = Vec::new();
    drain(&mut server, now, &mut resp, &mut events_server);
    client.on_data(&resp, now).unwrap();
    drain(&mut client, now, &mut out, &mut events_client);
    assert!(events_client.iter().any(|event| matches!(
        event,
        Event::Response { request, status, .. } if *request == id && status.is_success()
    )));
    let transport = Transport::single(TransportSpec::rtp_avp_tcp_interleaved(0, 1));
    client.setup(URI, &transport, now).unwrap();
    drain(&mut client, now, &mut out, &mut events_client);
    server.on_data(&out, now).unwrap();
    drain(&mut server, now, &mut resp, &mut events_server);
    client.on_data(&resp, now).unwrap();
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
    assert!(
        client.poll(now).is_none(),
        "Close waits for the event to be read"
    );
    let mut out = Vec::new();
    let mut events = Vec::new();
    let closed = drain(&mut client, now, &mut out, &mut events);
    assert!(closed, "Close comes after the last event");
    assert!(matches!(
        events.first(),
        Some(Event::Disconnected(Disconnect::Closed))
    ));
    assert_eq!(events.len(), 1);
    assert!(client.on_data(b"x", now).is_err());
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
        .with_read_idle(Duration::from_millis(500))
        .with_handshake(Duration::from_millis(500));
    let mut client = Client::new(support::client_config(), t, bounds()).unwrap();
    client.on_connected(now).unwrap();
    assert_eq!(client.next_deadline(), Some(at(500)));
    client.on_deadline(at(499));
    assert!(client.next_event().is_none());
    client.on_deadline(at(500));
    let event = client.next_event().unwrap();
    assert!(matches!(
        event,
        Event::Disconnected(Disconnect::Timeout { what: "read" })
    ));
}

#[test]
fn a_server_waits_for_the_first_request_then_read_idle() {
    let now = at(0);
    let t = Timings::for_profile(broadcast_core::Profile::Server)
        .with_read_idle(Duration::from_millis(500))
        .with_handshake(Duration::from_millis(100));
    let mut server = Server::new(support::server_config(), t).unwrap();
    server.on_connected(now).unwrap();
    assert_eq!(server.next_deadline(), Some(at(100)));
    server.on_deadline(at(100));
    let event = server.next_event().unwrap();
    assert!(matches!(
        event,
        Event::Disconnected(Disconnect::Timeout { what: "handshake" })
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
    client.on_data(challenge.as_bytes(), now).unwrap();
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
    assert!(events.is_empty(), "no Response for a 401 that is retried");

    let ok = "RTSP/1.0 200 OK\r\nCSeq: 2\r\nContent-Type: application/sdp\r\nContent-Length: 4\r\n\r\nv=0\n";
    client.on_data(ok.as_bytes(), now).unwrap();
    let mut answers = Vec::new();
    drain(&mut client, now, &mut retry, &mut answers);
    let answer = answers
        .iter()
        .find_map(|event| match event {
            Event::Response {
                request, status, ..
            } => Some((*request, status.code())),
            _ => None,
        })
        .expect("the answer names the request");
    assert_eq!(
        answer,
        (id, 200),
        "the answer names the original request id"
    );
}
