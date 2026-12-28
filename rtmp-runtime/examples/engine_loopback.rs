//! `engine_loopback` — the RTMP engines on the engine contract, driven in memory: an
//! `engine::Client` publishes through an `engine::Server` with a made-up clock, and both
//! sides tell what happened.
//!
//! ```text
//! cargo run -p rtmp-runtime --example engine_loopback
//! ```

use broadcast_core::Profile;
use broadcast_core::stage::Instant;
use broadcast_net::connection::{Action, Connection};
use rtmp_runtime::engine::{Bounds, Client, ClientEvent, Server, Timings};
use rtmp_runtime::ids::Timestamp;

const NOW: Instant = Instant::from_millis(0);

fn drain_client(client: &mut Client, out: &mut Vec<u8>) -> bool {
    while let Some(event) = client.next_event() {
        println!("  client event: {}", event.name());
        if let ClientEvent::Disconnected(reason) = event {
            println!("  disconnected: {}", reason.name());
        }
    }
    let mut closed = false;
    while let Some(action) = client.poll(NOW) {
        match action {
            Action::Send(bytes) => out.extend_from_slice(bytes.as_ref()),
            Action::Close => {
                closed = true;
                break;
            }
            _ => {}
        }
    }
    closed
}

fn drain_server(server: &mut Server, out: &mut Vec<u8>) -> bool {
    while let Some(event) = server.next_event() {
        println!("  server event: {}", event.name());
    }
    let mut closed = false;
    while let Some(action) = server.poll(NOW) {
        match action {
            Action::Send(bytes) => out.extend_from_slice(bytes.as_ref()),
            Action::Close => {
                closed = true;
                break;
            }
            _ => {}
        }
    }
    closed
}

fn main() {
    let mut config = rtmp_runtime::client::RtmpClientConfig::for_profile(Profile::Server);
    config.app = "live".into();
    config.stream_key = "demo".into();
    config.tc_url = Some("rtmp://127.0.0.1/live".into());
    let timings = Timings::for_profile(Profile::Server);
    let bounds = Bounds::for_profile(Profile::Server);
    let mut client = Client::new(config, timings, bounds);
    let mut server = Server::new(
        rtmp_runtime::server::RtmpServerConfig::for_profile(Profile::Server),
        timings,
        bounds,
    );
    client.on_connected(NOW).expect("connected");
    server.on_connected(NOW).expect("connected");

    // The driver loop of the contract: events first, then what to write, then the wait.
    for _ in 0..16 {
        let mut from_client = Vec::new();
        let mut to_client = Vec::new();
        drain_client(&mut client, &mut from_client);
        if !from_client.is_empty() {
            server.on_data(&from_client, NOW).expect("server reads");
        }
        drain_server(&mut server, &mut to_client);
        if !to_client.is_empty() {
            client.on_data(&to_client, NOW).expect("client reads");
        }
        if client.is_publishing() && from_client.is_empty() && to_client.is_empty() {
            break;
        }
    }
    assert!(
        client.is_publishing(),
        "the client publishes through the server"
    );
    println!("publishing: {}", client.is_publishing());

    client
        .send_audio(Timestamp::from_millis(40), &[0xAF, 0x01, 0x11, 0x22], NOW)
        .expect("audio");
    client
        .send_video(
            Timestamp::from_millis(40),
            &[0x17, 0x01, 0, 0, 0, 0x33, 0x44],
            NOW,
        )
        .expect("video");
    let mut from_client = Vec::new();
    drain_client(&mut client, &mut from_client);
    server.on_data(&from_client, NOW).expect("server reads");
    let mut to_client = Vec::new();
    drain_server(&mut server, &mut to_client);

    // The host closes the connection: the end is told once and nothing is sent or closed.
    client.on_closed(NOW);
    let mut out = Vec::new();
    let closed = drain_client(&mut client, &mut out);
    assert!(!closed, "the host closed it: no Close to wait for");
    println!("closed");
}
