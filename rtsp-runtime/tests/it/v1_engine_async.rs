//! The RTSP 1.0 engines against the present async adapter: the new `Client` against
//! `AsyncRtspServer`, the present `AsyncRtspClient` against the new `Server`.

#![cfg(feature = "tokio")]

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use broadcast_core::Profile;
use rtsp_runtime::v1::{
    Bounds, Client, ClientEvent as V1Event, Server, ServerEvent as V1ServerEvent, Timings,
};
use rtsp_runtime::{
    AsyncRtspClient, AsyncRtspServer, ClientEvent, Method, ServerEvent, SessionIdSource,
    SessionState, Transport, TransportSpec,
};

use crate::v1_engine_driver::{Clock, drive, guarded};

const URI: &str = "rtsp://example.test/stream";

fn timings() -> Timings {
    Timings::for_profile(Profile::Server)
        .with_read_idle(Duration::from_secs(30))
        .with_handshake(Duration::from_secs(10))
}

fn bounds() -> Bounds {
    Bounds::for_profile(Profile::Server)
}

fn transport() -> Transport {
    Transport::single(TransportSpec::rtp_avp_tcp_interleaved(0, 1))
}

/// The new `Client` runs OPTIONS, SETUP, PLAY over the present `AsyncRtspServer`.
#[tokio::test]
async fn the_new_client_plays_from_the_present_async_server() {
    let (client_io, server_io) = tokio::io::duplex(64 * 1024);
    let mut srv = AsyncRtspServer::from_stream(
        server_io,
        crate::support::server_config().with_session_ids(SessionIdSource::counter(0xABCD)),
    )
    .expect("a server over the stream");
    let server_task = tokio::spawn(async move {
        let mut accepted = Vec::new();
        for _ in 0..3 {
            let events = srv
                .next_request()
                .await
                .expect("next_request")
                .expect("a request");
            for event in events {
                if let ServerEvent::RequestAccepted { method, .. } = event {
                    accepted.push(method);
                }
            }
        }
        (accepted, srv.state())
    });

    let mut io = client_io;
    let clock = Clock::new();
    let mut client = Client::new(crate::support::client_config(), timings(), bounds()).unwrap();
    client.on_connected(clock.now()).unwrap();

    // OPTIONS
    let id = client.options(URI, clock.now()).unwrap();
    let answers = guarded(wait_response(&mut client, &mut io, &clock, id)).await;
    assert!(
        answers.contains(&(id, 200)),
        "OPTIONS answered: {answers:?}"
    );
    // SETUP
    let id = client.setup(URI, &transport(), clock.now()).unwrap();
    let answers = guarded(wait_response(&mut client, &mut io, &clock, id)).await;
    assert!(answers.contains(&(id, 200)), "SETUP answered: {answers:?}");
    assert_eq!(client.state(), SessionState::Ready);
    // PLAY
    let id = client.play(URI, clock.now()).unwrap();
    let answers = guarded(wait_response(&mut client, &mut io, &clock, id)).await;
    assert!(answers.contains(&(id, 200)), "PLAY answered: {answers:?}");
    assert_eq!(client.state(), SessionState::Playing);

    let (accepted, state) = guarded(server_task).await.unwrap();
    assert_eq!(accepted, vec![Method::Options, Method::Setup, Method::Play]);
    assert_eq!(state, SessionState::Playing);
}

/// Runs the driver until the answer to `id` came back; returns the answers seen.
async fn wait_response(
    client: &mut Client,
    io: &mut tokio::io::DuplexStream,
    clock: &Clock,
    id: rtsp_runtime::v1::RequestId,
) -> Vec<(rtsp_runtime::v1::RequestId, u16)> {
    let mut answers = Vec::new();
    let mut stop =
        |event: &V1Event| matches!(event, V1Event::Response { request, .. } if *request == id);
    let _ = guarded(drive(client, io, clock, &mut stop, |event| {
        if let V1Event::Response {
            request, status, ..
        } = event
        {
            answers.push((request, status.code()));
        }
    }))
    .await;
    answers
}

/// The present `AsyncRtspClient` plays from the new `Server` engine.
#[tokio::test]
async fn the_present_async_client_plays_from_the_new_server() {
    let (client_io, server_io) = tokio::io::duplex(64 * 1024);
    let clock = Clock::new();
    let mut server = Server::new(
        crate::support::server_config().with_session_ids(SessionIdSource::counter(0xABCD)),
        timings(),
        bounds(),
    )
    .unwrap();
    server.on_connected(clock.now()).unwrap();
    let accepted = Arc::new(AtomicBool::new(false));
    let accepted_task = Arc::clone(&accepted);
    let server_clock = clock.clone();
    let server_task = tokio::spawn(async move {
        let mut io = server_io;
        let _ = drive(
            &mut server,
            &mut io,
            &server_clock,
            |_event: &V1ServerEvent| false,
            move |event| {
                if matches!(event, V1ServerEvent::Session(_)) {
                    accepted_task.store(true, Ordering::SeqCst);
                }
            },
        )
        .await;
    });

    let mut client = AsyncRtspClient::from_stream(
        client_io,
        crate::support::io_config().with_timeouts(crate::support::timeouts()),
    );
    let ev = guarded(client.options(URI)).await.unwrap();
    assert!(matches!(ev, ClientEvent::Response { status, .. } if status.code() == 200));
    let ev = guarded(client.setup(URI, &transport())).await.unwrap();
    assert!(matches!(ev, ClientEvent::Response { status, .. } if status.code() == 200));
    assert_eq!(client.state(), SessionState::Ready);
    let ev = guarded(client.play(URI)).await.unwrap();
    assert!(matches!(ev, ClientEvent::Response { status, .. } if status.code() == 200));
    assert_eq!(client.state(), SessionState::Playing);
    assert!(
        accepted.load(Ordering::SeqCst),
        "the new server accepted requests"
    );
    drop(client);
    server_task.abort();
}
