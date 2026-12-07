//! Drive a real RTMP publish through `AsyncRtmpServer`/`RtmpConnection`.
//!
//! Originally the #738 Task 8 harness that captured
//! `fixtures/rtmp/obs-publish.bin` by hand-rolling the socket
//! plumbing; that fixture is now committed (see
//! `fixtures/rtmp/PROVENANCE.md`), so this example instead demonstrates the
//! Task 9 tokio adapter (`rtmp_runtime::io::AsyncRtmpServer`) as its real
//! consumer: bind, accept one publisher, and print each `ServerEvent` as the
//! adapter drives the session over the socket.
//!
//! Run this, then in another terminal drive a real RTMP publisher at it, e.g.:
//! ```text
//! ffmpeg -re -i fixtures/ts/h264-aac.ts -t 2 -c copy -f flv rtmp://127.0.0.1:1935/live/testkey
//! ```
//!
//! `required-features = ["tokio"]` (see `Cargo.toml`) — the sans-IO core
//! itself needs no socket/runtime; only this example does.

use std::time::Duration;

use broadcast_net::timeouts::Timeouts;
use rtmp_runtime::amf0::Amf0Limits;
use rtmp_runtime::chunk::ChunkLimits;
use rtmp_runtime::io::{AsyncRtmpServer, RtmpServerConfig};
use rtmp_runtime::server::{RtmpServerConfig as SessionConfig, ServerEvent, ServerLimits};

const LISTEN_ADDR: &str = "127.0.0.1:1935";

fn session_config() -> SessionConfig {
    SessionConfig::for_profile(broadcast_core::Profile::Headend)
        .with_limits(
            ServerLimits::for_profile(broadcast_core::Profile::Headend)
                .with_chunk(
                    ChunkLimits::for_profile(broadcast_core::Profile::Headend)
                        .with_max_chunk_size(1 << 20)
                        .with_max_message_len(1 << 20)
                        .with_max_csids(64)
                        .with_max_in_progress_bytes(1 << 22),
                )
                .with_amf0(
                    Amf0Limits::for_profile(broadcast_core::Profile::Headend)
                        .with_max_depth(16)
                        .with_max_values(1024),
                )
                .with_max_command_len(16 * 1024)
                .with_max_failed_publish_attempts(3),
        )
        .with_chunk_size(4096)
        .with_window_ack_size(2_500_000)
        .with_peer_bandwidth(2_500_000)
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> std::io::Result<()> {
    let server = AsyncRtmpServer::bind(
        LISTEN_ADDR,
        RtmpServerConfig::new(
            session_config(),
            Timeouts::for_profile(broadcast_core::Profile::Headend)
                .with_connect(Duration::from_secs(10))
                .with_handshake(Duration::from_secs(10))
                .with_read_idle(Duration::from_secs(30))
                .with_write(Duration::from_secs(10)),
        ),
    )
    .await?;
    eprintln!("capture_publish: listening on {LISTEN_ADDR}, waiting for one RTMP publish...");

    let accepted = server.accept().await?;
    eprintln!(
        "capture_publish: accepted connection from {}",
        accepted.peer_addr()
    );
    let mut conn = accepted.into_connection();

    let mut media_count = 0usize;
    while let Some(events) = conn.next_events().await? {
        for event in &events {
            match event {
                ServerEvent::Connected { app } => {
                    eprintln!("capture_publish: Connected {{ app: {app:?} }}");
                }
                ServerEvent::Publish {
                    app,
                    stream_key,
                    stream_id,
                } => {
                    eprintln!(
                        "capture_publish: Publish {{ app: {app:?}, stream_key: {stream_key:?}, stream_id: {stream_id} }}"
                    );
                }
                ServerEvent::Media { flv } => {
                    media_count += 1;
                    eprintln!(
                        "capture_publish: Media #{media_count} ({} bytes)",
                        flv.len()
                    );
                }
                ServerEvent::Eof => {
                    eprintln!("capture_publish: Eof");
                }
                other => {
                    eprintln!("capture_publish: unrecognised event: {other:?}");
                }
            }
        }
    }
    eprintln!("capture_publish: connection closed ({media_count} Media events total)");

    Ok(())
}
