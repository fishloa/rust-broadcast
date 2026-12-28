//! The same input cut into pieces of any size gives the same events and the same sent bytes:
//! for the RTSP 1.0 [`Client`] and [`Server`] engines of the contract.

#![allow(clippy::items_after_statements)]

use broadcast_core::Profile;
use broadcast_core::stage::Instant;
use broadcast_net::connection::{Action, Connection};
use rtsp_runtime::v1::{Bounds, Client, Event, Server, Timings};
use rtsp_runtime::{ClientSession, ServerSession, SessionIdSource, Transport, TransportSpec};

const URI: &str = "rtsp://example.test/stream";

fn timings() -> Timings {
    Timings::for_profile(Profile::Server)
        .with_read_idle(std::time::Duration::from_secs(30))
        .with_handshake(std::time::Duration::from_secs(10))
}

fn bounds() -> Bounds {
    Bounds::for_profile(Profile::Server)
}

fn at(ms: u64) -> Instant {
    Instant::from_millis(ms)
}

fn transport() -> Transport {
    Transport::single(TransportSpec::rtp_avp_tcp_interleaved(0, 1))
}

/// Server-side bytes of a full OPTIONS, SETUP, PLAY transcript from the present sessions, one
/// segment per answer.
fn scripted_server_bytes() -> Vec<Vec<u8>> {
    let mut client = ClientSession::new(crate::support::client_config()).expect("client");
    let mut server = ServerSession::new(
        crate::support::server_config().with_session_ids(SessionIdSource::counter(0xABCD)),
    )
    .expect("server");
    let mut out = Vec::new();
    let req = client.options(URI).unwrap();
    let (resp, _) = server.handle_request(&req).unwrap();
    out.push(resp.clone());
    let _ = client.handle_data_strict(&resp).unwrap();
    let req = client.setup(URI, &transport()).unwrap();
    let (resp, _) = server.handle_request(&req).unwrap();
    out.push(resp.clone());
    let _ = client.handle_data_strict(&resp).unwrap();
    let req = client.play(URI).unwrap();
    let (resp, _) = server.handle_request(&req).unwrap();
    out.push(resp);
    out
}

fn client_run(input: &[Vec<u8>], chunk: usize) -> (Vec<String>, Vec<u8>) {
    let clock = at(0);
    let mut client = Client::new(crate::support::client_config(), timings(), bounds()).unwrap();
    client.on_connected(clock).unwrap();
    let mut sent = Vec::new();
    let mut events = Vec::new();
    let drain = |client: &mut Client, sent: &mut Vec<u8>, events: &mut Vec<String>| {
        while let Some(event) = client.next_event() {
            events.push(event.name().to_string());
        }
        while let Some(action) = client.poll(clock) {
            match action {
                Action::Send(bytes) => sent.extend_from_slice(bytes.as_ref()),
                Action::Close => {
                    events.push("close".to_string());
                    break;
                }
                _ => {}
            }
        }
    };
    let _ = client.options(URI, clock).unwrap();
    drain(&mut client, &mut sent, &mut events);
    for byte in input[0].chunks(chunk.max(1)) {
        client.on_data(byte, clock).unwrap();
        drain(&mut client, &mut sent, &mut events);
    }
    let _ = client.setup(URI, &transport(), clock).unwrap();
    drain(&mut client, &mut sent, &mut events);
    for byte in input[1].chunks(chunk.max(1)) {
        client.on_data(byte, clock).unwrap();
        drain(&mut client, &mut sent, &mut events);
    }
    let _ = client.play(URI, clock).unwrap();
    drain(&mut client, &mut sent, &mut events);
    for byte in input[2].chunks(chunk.max(1)) {
        client.on_data(byte, clock).unwrap();
        drain(&mut client, &mut sent, &mut events);
    }
    assert_eq!(client.state(), rtsp_runtime::SessionState::Playing);
    (events, sent)
}

#[test]
fn the_client_events_and_sent_bytes_do_not_depend_on_the_cut() {
    let input = scripted_server_bytes();
    let total: usize = input.iter().map(Vec::len).sum();
    assert!(total > 100, "server script: {total}");
    let whole = client_run(&input, total);
    assert!(!whole.0.is_empty());
    for chunk in [1usize, 2, 3, 5, 7, 13, 64, 129, 1024] {
        let piece = client_run(&input, chunk);
        assert_eq!(piece.0, whole.0, "events with chunk {chunk}");
        assert_eq!(piece.1, whole.1, "sent bytes with chunk {chunk}");
    }
}

/// Client-side bytes of a SETUP from the present sessions.
fn scripted_client_bytes() -> Vec<u8> {
    let mut client = ClientSession::new(crate::support::client_config()).expect("client");
    let mut out = Vec::new();
    out.extend_from_slice(&client.options(URI).unwrap());
    out.extend_from_slice(&client.setup(URI, &transport()).unwrap());
    out
}

fn server_run(input: &[u8], chunk: usize) -> (Vec<String>, Vec<u8>) {
    let now = at(0);
    let mut server = Server::new(
        crate::support::server_config().with_session_ids(SessionIdSource::counter(0xABCD)),
        timings(),
    )
    .unwrap();
    server.on_connected(now).unwrap();
    let mut sent = Vec::new();
    let mut events = Vec::new();
    for piece in input.chunks(chunk.max(1)) {
        server.on_data(piece, now).unwrap();
        while let Some(event) = server.next_event() {
            events.push(event.name().to_string());
        }
        while let Some(action) = server.poll(now) {
            match action {
                Action::Send(bytes) => sent.extend_from_slice(bytes.as_ref()),
                Action::Close => {
                    events.push("close".to_string());
                    break;
                }
                _ => {}
            }
        }
    }
    (events, sent)
}

#[test]
fn the_server_events_and_sent_bytes_do_not_depend_on_the_cut() {
    let input = scripted_client_bytes();
    assert!(input.len() > 100, "client script: {}", input.len());
    let whole = server_run(&input, input.len());
    assert!(whole.0.iter().any(|name| name == "server"), "{:?}", whole.0);
    for chunk in [1usize, 2, 3, 5, 7, 13, 64, 129, 1024] {
        let piece = server_run(&input, chunk);
        assert_eq!(piece.0, whole.0, "events with chunk {chunk}");
        assert_eq!(piece.1, whole.1, "sent bytes with chunk {chunk}");
    }
}

const _: () = {
    fn uses(_: Option<Event>) {}
    let _ = uses;
};
