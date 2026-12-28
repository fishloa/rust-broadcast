//! `v1_engine_loopback` — the RTSP 1.0 engines on the engine contract, driven in memory:
//! a `v1::Client` plays a stream from a `v1::Server` with a made-up clock, and both sides
//! tell what happened.
//!
//! ```text
//! cargo run -p rtsp-runtime --example v1_engine_loopback
//! ```

use broadcast_core::Profile;
use broadcast_core::stage::Instant;
use broadcast_net::connection::{Action, Connection};
use broadcast_net::timeouts::Timeouts;
use rtsp_runtime::v1::{Bounds, Client, ClientEvent, Server, Timings};
use rtsp_runtime::{
    RtspClientConfig, RtspLimits, RtspServerConfig, SessionIdSource, SessionState, Transport,
    TransportSpec,
};

const URL: &str = "rtsp://127.0.0.1/stream";
const TRACK: &str = "rtsp://127.0.0.1/stream/trackID=0";
const NOW: Instant = Instant::from_millis(0);

fn drain_client(client: &mut Client) -> Vec<u8> {
    while let Some(event) = client.next_event() {
        println!("  client event: {}", event.name());
        if let ClientEvent::Response { status, .. } = &event {
            println!("    status {}", status.code());
        }
    }
    let mut out = Vec::new();
    while let Some(action) = client.poll(NOW) {
        match action {
            Action::Send(bytes) => out.extend_from_slice(bytes.as_ref()),
            Action::Close => break,
            _ => {}
        }
    }
    out
}

fn drain_server(server: &mut Server) -> Vec<u8> {
    while let Some(event) = server.next_event() {
        println!("  server event: {}", event.name());
    }
    let mut out = Vec::new();
    while let Some(action) = server.poll(NOW) {
        match action {
            Action::Send(bytes) => out.extend_from_slice(bytes.as_ref()),
            Action::Close => break,
            _ => {}
        }
    }
    out
}

fn main() {
    let limits = RtspLimits::for_profile(Profile::Device);
    let timeouts = Timeouts::for_profile(Profile::Device);
    let timings = Timings::for_profile(Profile::Device);
    let bounds = Bounds::for_profile(Profile::Device);
    let mut client =
        Client::new(RtspClientConfig::new(limits), timings, bounds).expect("valid limits");
    let mut server = Server::new(
        RtspServerConfig::new(limits, timeouts).with_session_ids(SessionIdSource::counter(0xABCD)),
        timings,
        bounds,
    )
    .expect("valid limits");
    client.on_connected(NOW).expect("connected");
    server.on_connected(NOW).expect("connected");

    client.options(URL, NOW).expect("options");
    let request = drain_client(&mut client);
    server.on_data(&request, NOW).expect("server reads");
    let answer = drain_server(&mut server);
    client.on_data(&answer, NOW).expect("client reads");
    let _ = drain_client(&mut client);

    let transport = Transport::single(TransportSpec::rtp_avp_tcp_interleaved(0, 1));
    client.setup(TRACK, &transport, NOW).expect("setup");
    let request = drain_client(&mut client);
    server.on_data(&request, NOW).expect("server reads");
    let answer = drain_server(&mut server);
    client.on_data(&answer, NOW).expect("client reads");
    let _ = drain_client(&mut client);
    assert_eq!(client.state(), SessionState::Ready);

    client.play(URL, NOW).expect("play");
    let request = drain_client(&mut client);
    server.on_data(&request, NOW).expect("server reads");
    let answer = drain_server(&mut server);
    client.on_data(&answer, NOW).expect("client reads");
    let _ = drain_client(&mut client);
    assert_eq!(client.state(), SessionState::Playing);
    println!("playing: true");

    // The server sends a frame (RTP on the interleaved channel) and the client tells it.
    server.send_frame(0, &[0x80, 0x60, 0, 1, 9]).expect("frame");
    let frame = drain_server(&mut server);
    client.on_data(&frame, NOW).expect("client reads");
    let _ = drain_client(&mut client);

    // The host closes the connection: the end is told once and nothing is sent or closed.
    client.on_closed(NOW);
    while let Some(event) = client.next_event() {
        println!("  client event: {}", event.name());
    }
    while let Some(action) = client.poll(NOW) {
        if matches!(action, Action::Close) {
            panic!("the host closed it: no Close to wait for");
        }
    }
    println!("closed");
}
