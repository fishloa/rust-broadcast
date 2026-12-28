//! The same input cut into pieces of any size gives the same events and the same sent bytes:
//! for the RTMP [`Client`] and [`Server`] engines of the contract.

use broadcast_core::stage::Instant;
use broadcast_net::connection::{Action, Connection};
use rtmp_runtime::client::ClientSession;
use rtmp_runtime::engine::{Bounds, Client, Event, Server, Timings};
use rtmp_runtime::server::ServerSession;

fn timings() -> Timings {
    Timings::for_profile(broadcast_core::Profile::Server)
}

fn bounds() -> Bounds {
    Bounds::for_profile(broadcast_core::Profile::Server)
}

fn at(ms: u64) -> Instant {
    Instant::from_millis(ms)
}

fn rtmp_client() -> Client {
    let mut cfg = crate::support::client_config();
    cfg.app = "live".into();
    cfg.stream_key = "key".into();
    cfg.tc_url = Some("rtmp://localhost/live".into());
    Client::new(cfg, timings(), bounds())
}

/// The server-side bytes of a complete publish handshake and a little media, scripted with
/// the present sessions.
fn scripted_server_bytes() -> Vec<u8> {
    let mut cfg = crate::support::client_config();
    cfg.app = "live".into();
    cfg.stream_key = "key".into();
    cfg.tc_url = Some("rtmp://localhost/live".into());
    let mut client = ClientSession::new(cfg);
    let mut server = ServerSession::new(crate::support::server_config());
    let mut out = Vec::new();
    let mut to_server = client.start();
    for _ in 0..8 {
        let (reply, _) = server.handle_data(&to_server).expect("server");
        out.extend_from_slice(&reply);
        let (next, _) = client.handle_data(&reply).expect("client");
        to_server = next;
        if client.is_publishing() {
            break;
        }
    }
    // The client is publishing now; feed it the server's bytes up to here.
    out
}

fn rtmp_client_events_and_bytes(
    input: &[u8],
    chunk: usize,
    now: Instant,
) -> (Vec<String>, Vec<u8>) {
    let mut client = rtmp_client();
    client.on_connected(now).unwrap();
    let mut sent = Vec::new();
    let mut events = Vec::new();
    let drain = |client: &mut Client, sent: &mut Vec<u8>, events: &mut Vec<String>| {
        while let Some(event) = client.next_event() {
            events.push(event.name().to_string());
        }
        while let Some(action) = client.poll(now) {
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
    drain(&mut client, &mut sent, &mut events);
    for piece in input.chunks(chunk.max(1)) {
        client.on_data(piece, now).unwrap();
        drain(&mut client, &mut sent, &mut events);
    }
    (events, sent)
}

#[test]
fn the_client_events_and_sent_bytes_do_not_depend_on_the_cut() {
    let input = scripted_server_bytes();
    assert!(
        input.len() > 200,
        "the script has server bytes: {}",
        input.len()
    );
    let whole = rtmp_client_events_and_bytes(&input, input.len(), at(0));
    assert!(
        whole.0.iter().any(|name| name == "connected"),
        "{:?}",
        whole.0
    );
    for chunk in [1usize, 2, 3, 5, 7, 13, 64, 129, 1024] {
        let piece = rtmp_client_events_and_bytes(&input, chunk, at(0));
        assert_eq!(piece.0, whole.0, "events with chunk {chunk}");
        assert_eq!(piece.1, whole.1, "sent bytes with chunk {chunk}");
    }
}

/// The same for the server engine: the client's bytes from a scripted session cut any way.
fn scripted_client_bytes() -> Vec<u8> {
    let mut cfg = crate::support::client_config();
    cfg.app = "live".into();
    cfg.stream_key = "key".into();
    cfg.tc_url = Some("rtmp://localhost/live".into());
    let mut client = ClientSession::new(cfg);
    let mut server = ServerSession::new(crate::support::server_config());
    let mut script = Vec::new();
    let mut to_server = client.start();
    for _ in 0..16 {
        script.extend_from_slice(&to_server);
        let (reply, _) = server.handle_data(&to_server).expect("server");
        let (next, _) = client.handle_data(&reply).expect("client");
        to_server = next;
        if client.is_publishing() && to_server.is_empty() {
            break;
        }
        if client.is_publishing() && !to_server.is_empty() {
            script.extend_from_slice(&to_server);
            let (_reply, _) = server.handle_data(&to_server).expect("server");
            break;
        }
    }
    assert!(client.is_publishing(), "the script publishes");
    // One more audio message, so the server sees media after publish.
    let audio = client
        .send_audio(
            rtmp_runtime::ids::Timestamp::from_millis(40),
            &[0xAF, 0x01, 0x11, 0x22],
        )
        .unwrap();
    script.extend_from_slice(&audio);
    script
}

fn rtmp_server_events_and_bytes(
    input: &[u8],
    chunk: usize,
    now: Instant,
) -> (Vec<String>, Vec<u8>) {
    let mut server = Server::new(crate::support::server_config(), timings(), bounds());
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
    assert!(
        input.len() > 1000,
        "the script has client bytes: {}",
        input.len()
    );
    let whole = rtmp_server_events_and_bytes(&input, input.len(), at(0));
    assert!(
        whole.0.iter().any(|name| name == "publish"),
        "{:?}",
        whole.0
    );
    for chunk in [1usize, 2, 3, 5, 7, 13, 64, 129, 1024] {
        let piece = rtmp_server_events_and_bytes(&input, chunk, at(0));
        assert_eq!(piece.0, whole.0, "events with chunk {chunk}");
        assert_eq!(piece.1, whole.1, "sent bytes with chunk {chunk}");
    }
}

const _: () = {
    fn uses(_: Option<Event>) {}
    let _ = uses;
};
