//! The new RTMP `Server` engine against a real `ffmpeg` publisher over TCP: the engine
//! accepts the connection, drives the publish, and sees audio and video. Skips loudly when
//! `ffmpeg` is not on `PATH` (`REQUIRE_EXTERNAL_TOOLS` makes it a hard failure).

#![cfg(feature = "tokio")]

use std::process::Stdio;
use std::time::Duration;

use broadcast_core::Profile;
use rtmp_runtime::engine::{Bounds, Disconnect, Server, ServerEvent, Timings};
use rtmp_runtime::server::ServerEvent as SessionServerEvent;
use test_fixtures::process::spawn_group;

use crate::engine_driver::{Clock, drive, guarded};

const TAG_AUDIO: u8 = 8;
const TAG_VIDEO: u8 = 9;
const FLV_FILE_HEADER_LEN: usize = 13;

fn timings() -> Timings {
    Timings::for_profile(Profile::Server)
        .with_handshake(Duration::from_secs(10))
        .with_read_idle(Duration::from_secs(30))
}

fn bounds() -> Bounds {
    Bounds::for_profile(Profile::Server)
}

#[tokio::test]
async fn ffmpeg_publishes_to_the_new_server_engine() {
    if !test_fixtures::process::require_tool(
        "ffmpeg",
        "-version",
        test_fixtures::process::REQUIRE_EXTERNAL_TOOLS,
    ) {
        return;
    }
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind");
    let port = listener.local_addr().expect("addr").port();

    let mut ffmpeg_cmd = std::process::Command::new(test_fixtures::process::tool("ffmpeg"));
    ffmpeg_cmd
        .args([
            "-loglevel",
            "error",
            "-re",
            "-f",
            "lavfi",
            "-i",
            "testsrc2=duration=3:size=320x240:rate=25",
            "-f",
            "lavfi",
            "-i",
            "sine=duration=3",
            "-c:v",
            "libx264",
            "-c:a",
            "aac",
            "-f",
            "flv",
        ])
        .arg(format!("rtmp://127.0.0.1:{port}/app/key"))
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    let mut ffmpeg = spawn_group(&mut ffmpeg_cmd).expect("spawn ffmpeg");

    let (stream, _peer) = guarded(listener.accept()).await.expect("accept");
    let mut io = stream;
    let clock = Clock::new();
    let mut server = Server::new(crate::support::server_config(), timings(), bounds());
    server.on_connected(clock.now()).unwrap();
    let audio = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let video = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let published = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let a = std::sync::Arc::clone(&audio);
    let v = std::sync::Arc::clone(&video);
    let p = std::sync::Arc::clone(&published);
    let _ = guarded(drive(
        &mut server,
        &mut io,
        &clock,
        |event: &ServerEvent| matches!(event, ServerEvent::Disconnected(_)),
        |event| match event {
            ServerEvent::Session(SessionServerEvent::Publish { .. }) => {
                p.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            }
            ServerEvent::Session(SessionServerEvent::Media { flv }) => {
                let skip = if flv.starts_with(b"FLV") {
                    FLV_FILE_HEADER_LEN
                } else {
                    0
                };
                match flv.get(skip) {
                    Some(&TAG_AUDIO) => {
                        a.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                    }
                    Some(&TAG_VIDEO) => {
                        v.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                    }
                    _ => {}
                }
            }
            _ => {}
        },
    ))
    .await;
    if ffmpeg.0.try_wait().ok().flatten().is_none() {
        ffmpeg.kill_group();
    }
    assert!(
        published.load(std::sync::atomic::Ordering::SeqCst) > 0,
        "publish seen"
    );
    assert!(
        audio.load(std::sync::atomic::Ordering::SeqCst) > 0,
        "audio seen"
    );
    assert!(
        video.load(std::sync::atomic::Ordering::SeqCst) > 0,
        "video seen"
    );
    let _ = Disconnect::Closed;
    let _ = ffmpeg.0.wait();
}
