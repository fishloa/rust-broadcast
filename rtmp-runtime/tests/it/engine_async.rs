//! The RTMP engines against the present async adapter and a real fixture: the new `Client`
//! against `AsyncRtmpServer`, the present `AsyncRtmpClient` against the new `Server`, and
//! media of `fixtures/flv/av.flv` compared byte for byte.

#![cfg(feature = "tokio")]

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::Duration;

use broadcast_core::Profile;
use broadcast_core::stage::Instant;
use broadcast_net::connection::{Action, Connection};
use broadcast_net::timeouts::Timeouts;
use rtmp_runtime::client::ClientEvent as SessionClientEvent;
use rtmp_runtime::engine::{Bounds, Client, ClientEvent, Server, ServerEvent, Timings};
use rtmp_runtime::ids::Timestamp;
use rtmp_runtime::io::{
    AsyncRtmpClient, AsyncRtmpServer, RtmpClientConfig, RtmpConnection, RtmpServerConfig,
};
use rtmp_runtime::server::ServerEvent as SessionServerEvent;
use rtmp_runtime::target::RtmpTarget;

use crate::engine_driver::{Clock, drive, guarded};

fn timings() -> Timings {
    Timings::for_profile(Profile::Server)
        .with_handshake(Duration::from_secs(10))
        .with_read_idle(Duration::from_secs(20))
}

fn bounds() -> Bounds {
    Bounds::for_profile(Profile::Server)
}

fn timeouts() -> Timeouts {
    Timeouts::for_profile(Profile::Server)
        .with_connect(Duration::from_secs(10))
        .with_handshake(Duration::from_secs(10))
        .with_read_idle(Duration::from_secs(20))
        .with_write(Duration::from_secs(10))
}

fn engine_client(app: &str, key: &str) -> Client {
    let mut cfg = crate::support::client_config();
    cfg.app = app.into();
    cfg.stream_key = key.into();
    cfg.tc_url = Some(format!("rtmp://localhost/{app}"));
    Client::new(cfg, timings(), bounds())
}

fn engine_server() -> Server {
    Server::new(crate::support::server_config(), timings(), bounds())
}

/// The new `Client` publishes media to the present `AsyncRtmpServer` adapter.
#[tokio::test]
async fn the_new_client_publishes_to_the_present_async_server() {
    let (client_io, server_io) = tokio::io::duplex(256 * 1024);
    let mut conn = RtmpConnection::from_stream(
        server_io,
        RtmpServerConfig::new(crate::support::server_config(), timeouts()),
    );
    let seen = Arc::new(AtomicUsize::new(0));
    let published = Arc::new(AtomicBool::new(false));
    let seen_task = Arc::clone(&seen);
    let published_task = Arc::clone(&published);
    let server_task = tokio::spawn(async move {
        while let Ok(Some(batch)) = conn.next_events().await {
            for event in batch {
                match event {
                    SessionServerEvent::Publish { .. } => {
                        published_task.store(true, Ordering::SeqCst)
                    }
                    SessionServerEvent::Media { .. } => {
                        seen_task.fetch_add(1, Ordering::SeqCst);
                    }
                    _ => {}
                }
            }
            if published_task.load(Ordering::SeqCst) && seen_task.load(Ordering::SeqCst) >= 2 {
                break;
            }
        }
    });

    let mut io = client_io;
    let clock = Clock::new();
    let mut client = engine_client("live", "key");
    client.on_connected(clock.now()).unwrap();
    let mut stop_when_publishing =
        |event: &ClientEvent| matches!(event, ClientEvent::Session(SessionClientEvent::Publishing));
    guarded(drive(
        &mut client,
        &mut io,
        &clock,
        &mut stop_when_publishing,
        |_| {},
    ))
    .await;
    assert!(client.is_publishing(), "the new client reached Publishing");

    client
        .send_audio(
            Timestamp::from_millis(40),
            &[0xAF, 0x01, 0x11, 0x22],
            clock.now(),
        )
        .unwrap();
    client
        .send_video(
            Timestamp::from_millis(40),
            &[0x17, 0x01, 0, 0, 0, 0x33, 0x44],
            clock.now(),
        )
        .unwrap();
    let mut stop_on_end = |event: &ClientEvent| matches!(event, ClientEvent::Disconnected(_));
    // The server task stops at two media events; the client driver would wait for the close,
    // so stop when the server saw them instead.
    let client_driver = drive(&mut client, &mut io, &clock, &mut stop_on_end, |_| {});
    let wait_server = async {
        while seen.load(Ordering::SeqCst) < 2 {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    };
    guarded(async {
        tokio::select! {
            _ = client_driver => {}
            () = wait_server => {}
        }
    })
    .await;
    guarded(server_task).await.unwrap();
    assert!(
        published.load(Ordering::SeqCst),
        "the async server saw publish"
    );
    assert!(
        seen.load(Ordering::SeqCst) >= 2,
        "the async server saw the media: {}",
        seen.load(Ordering::SeqCst)
    );
}

/// The present `AsyncRtmpClient` publishes media to the new `Server` engine.
#[tokio::test]
async fn the_present_async_client_publishes_to_the_new_server() {
    let (client_io, server_io) = tokio::io::duplex(256 * 1024);
    let clock = Clock::new();
    let mut server = engine_server();
    server.on_connected(clock.now()).unwrap();
    let published = Arc::new(AtomicBool::new(false));
    let media = Arc::new(AtomicUsize::new(0));
    let published_task = Arc::clone(&published);
    let media_task = Arc::clone(&media);
    let server_clock = clock.clone();
    let server_task = tokio::spawn(async move {
        let mut io = server_io;
        let _ = drive(
            &mut server,
            &mut io,
            &server_clock,
            |_event: &ServerEvent| false,
            |event| match event {
                ServerEvent::Session(SessionServerEvent::Publish { .. }) => {
                    published_task.store(true, Ordering::SeqCst);
                }
                ServerEvent::Session(SessionServerEvent::Media { .. }) => {
                    media_task.fetch_add(1, Ordering::SeqCst);
                }
                _ => {}
            },
        )
        .await;
    });
    let target = RtmpTarget::parse("rtmp://127.0.0.1:1935/live/key").unwrap();
    let mut config = RtmpClientConfig::new(target, crate::support::client_config(), timeouts());
    config.session.app = "live".into();
    config.session.stream_key = "key".into();
    let mut client = AsyncRtmpClient::from_stream(client_io, config);
    guarded(client.publish())
        .await
        .expect("the present client publishes");
    guarded(client.send_audio(Timestamp::from_millis(40), &[0xAF, 0x01, 0x11, 0x22]))
        .await
        .expect("audio");
    guarded(client.send_video(
        Timestamp::from_millis(40),
        &[0x17, 0x01, 0, 0, 0, 0x33, 0x44],
    ))
    .await
    .expect("video");
    // The present client is idle in `publish` state; let the server read the media, then stop
    // it by closing the client stream.
    let wait = async {
        while media.load(Ordering::SeqCst) < 2 {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    };
    guarded(wait).await;
    assert!(published.load(Ordering::SeqCst));
    drop(client);
    server_task.abort();
}

/// The FLV tags the `Client` sends for `fixtures/flv/av.flv` are the fixture's tags, byte for
/// byte, in the `Server`'s media events.
#[test]
fn played_media_of_the_engine_is_the_fixture_byte_for_byte() {
    let flv = test_fixtures::read("flv/av.flv");
    let tags = flv_tags(&flv);
    assert!(tags.len() > 4, "the fixture has tags");
    let mut client = engine_client("live", "key");
    let mut server = engine_server();
    let now = Instant::from_millis(0);
    client.on_connected(now).unwrap();
    server.on_connected(now).unwrap();
    let mut server_events = Vec::new();
    for _ in 0..16 {
        let mut out = Vec::new();
        drain(&mut client, now, &mut out, &mut Vec::new());
        if !out.is_empty() {
            server.on_data(&out, now);
        }
        let mut back = Vec::new();
        drain(&mut server, now, &mut back, &mut server_events);
        if !back.is_empty() {
            client.on_data(&back, now);
        }
        if client.is_publishing() {
            break;
        }
    }
    assert!(client.is_publishing());
    let mut sent_media = Vec::new();
    let mut expected = Vec::new();
    for tag in &tags {
        if tag.kind != 8 && tag.kind != 9 {
            continue;
        }
        match tag.kind {
            8 => client
                .send_audio(Timestamp::from_millis(tag.timestamp), &tag.payload, now)
                .unwrap(),
            _ => client
                .send_video(Timestamp::from_millis(tag.timestamp), &tag.payload, now)
                .unwrap(),
        }
        let mut out = Vec::new();
        drain(&mut client, now, &mut out, &mut Vec::new());
        server.on_data(&out, now);
        let mut back = Vec::new();
        let mut events = Vec::new();
        drain(&mut server, now, &mut back, &mut events);
        for event in events {
            if let ServerEvent::Session(SessionServerEvent::Media { flv }) = event {
                sent_media.extend_from_slice(&flv);
            }
        }
        expected.extend_from_slice(&tag.raw);
    }
    // The first media event carries the FLV file header (9 bytes) and PreviousTagSize0 (4).
    assert_eq!(sent_media.len(), 13 + expected.len(), "media length");
    assert_eq!(&sent_media[..13], &flv[..13], "FLV file header");
    assert_eq!(
        &sent_media[13..],
        &expected[..],
        "FLV tags are the fixture's"
    );
}

struct FlvTag {
    kind: u8,
    timestamp: u32,
    payload: Vec<u8>,
    raw: Vec<u8>,
}

fn flv_tags(flv: &[u8]) -> Vec<FlvTag> {
    let mut tags = Vec::new();
    let mut at = 9 + 4;
    while at + 11 <= flv.len() {
        let kind = flv[at];
        let size = usize::from(flv[at + 1]) << 16
            | usize::from(flv[at + 2]) << 8
            | usize::from(flv[at + 3]);
        let timestamp = u32::from_be_bytes([flv[at + 7], flv[at + 4], flv[at + 5], flv[at + 6]]);
        let body = flv[at + 11..at + 11 + size].to_vec();
        let raw = flv[at..at + 11 + size + 4].to_vec();
        tags.push(FlvTag {
            kind,
            timestamp,
            payload: body,
            raw,
        });
        at += 11 + size + 4;
    }
    tags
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
    closed
}

/// On real loopback TCP: a publisher sends a run of large frames and ends with
/// `close_publish`, whose graceful end reads the server's answers (its acknowledgements) until
/// the server closes. Every frame arrives and the server ends with a clean end: a client that
/// only shut its socket left the answers unread, the kernel reset the connection and media in
/// flight was lost.
#[tokio::test]
async fn close_publish_ends_the_connection_gracefully_and_the_server_gets_every_frame() {
    const FRAMES: usize = 40;
    const FRAME: usize = 240 * 1024;
    let server = AsyncRtmpServer::bind(
        "127.0.0.1:0",
        RtmpServerConfig::new(crate::support::server_config(), timeouts()),
    )
    .await
    .unwrap();
    let addr = server.local_addr().unwrap();
    let client_run = tokio::spawn(async move {
        let target = RtmpTarget::parse(&format!("rtmp://{addr}/live/key")).unwrap();
        let mut config = RtmpClientConfig::new(target, crate::support::client_config(), timeouts());
        config.session.app = "live".into();
        config.session.stream_key = "key".into();
        let mut client = AsyncRtmpClient::connect(config).await.unwrap();
        client.publish().await.unwrap();
        let data = vec![0x17u8; FRAME];
        for index in 0..FRAMES {
            client
                .send_video(
                    Timestamp::from_millis(u32::try_from(index).unwrap() * 40),
                    &data,
                )
                .await
                .unwrap();
        }
        client.close_publish().await.unwrap();
    });
    let mut conn = server.accept().await.unwrap().into_connection();
    let mut media = 0;
    let end = loop {
        match conn.next_events().await {
            Ok(Some(events)) => {
                media += events
                    .iter()
                    .filter(|event| matches!(event, SessionServerEvent::Media { .. }))
                    .count();
                if media < FRAMES {
                    continue;
                }
                break conn.next_events().await;
            }
            other => break other,
        }
    };
    drop(conn);
    tokio::time::timeout(Duration::from_secs(10), client_run)
        .await
        .expect("the client ends")
        .unwrap();
    assert_eq!(media, FRAMES, "every frame arrived");
    match end {
        Ok(None) => {}
        other => panic!("the server ends cleanly, got {other:?}"),
    }
}
