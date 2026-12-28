//! The new RTSP 1.0 `Client` engine against a real `mediamtx` fed by `ffmpeg` over TCP:
//! DESCRIBE, SETUP, PLAY and interleaved media. Skips loudly when `mediamtx` or `ffmpeg` is
//! not on `PATH` (`REQUIRE_MEDIAMTX_E2E` makes a missing tool a hard failure).

#![cfg(feature = "tokio")]

use std::process::Stdio;
use std::time::Duration;

use broadcast_core::Profile;
use broadcast_core::stage::Instant;
use rtsp_runtime::v1::{Bounds, Client, ClientEvent, Timings};
use rtsp_runtime::{Method, PlayPlan, StatusCode, Transport, TransportSpec};
use test_fixtures::process::{KillOnDrop, free_tcp_port, output_bounded, spawn_group, tool_path};

use crate::v1_engine_driver::{Clock, drive, guarded};

const FIXTURE: &str = "ts/h264-aac.ts";
const STREAM_PATH: &str = "live";
const SOURCE_SECONDS: &str = "30";
const SOURCE_LOOPS: &str = "12";
const TOOL_DEADLINE: Duration = Duration::from_secs(60);
const WARMUP: Duration = Duration::from_secs(4);
const PACKETS: usize = 3;
const TICK: Duration = Duration::from_millis(20);
const HANG_GUARD: Duration = Duration::from_secs(30);

fn timings() -> Timings {
    Timings::for_profile(Profile::Server)
        .with_read_idle(Duration::from_secs(30))
        .with_handshake(Duration::from_secs(10))
}

fn bounds() -> Bounds {
    Bounds::for_profile(Profile::Server)
}

fn tools() -> Option<(std::ffi::OsString, std::ffi::OsString)> {
    let both = tool_path("mediamtx")
        .zip(tool_path("ffmpeg"))
        .map(|(a, b)| (a.into(), b.into()))
        .ok_or_else(|| "mediamtx and ffmpeg must both be on PATH".to_owned());
    match both {
        Ok(both) => Some(both),
        Err(reason) => {
            let _ = test_fixtures::process::require_capability(Err(reason), "REQUIRE_MEDIAMTX_E2E");
            None
        }
    }
}

#[tokio::test]
async fn the_new_client_plays_from_mediamtx() {
    let Some((mediamtx, ffmpeg)) = tools() else {
        return;
    };
    let dir = test_fixtures::process::scratch_dir("v1-engine-mediamtx");
    let port = free_tcp_port();
    let config = dir.join("mediamtx.yml");
    std::fs::write(
        &config,
        format!(
            "logLevel: error\n\
             api: no\nmetrics: no\npprof: no\nplayback: no\nrtmp: no\nhls: no\nwebrtc: no\nsrt: no\nmoq: no\n\
             rtspTransports: [tcp]\nrtspEncryption: \"no\"\n\
             rtspAddress: 127.0.0.1:{port}\n\
             paths:\n  all_others:\n"
        ),
    )
    .unwrap();
    let quiet: &mut dyn FnMut(&mut std::process::Command) =
        &mut |command: &mut std::process::Command| {
            command
                .current_dir(&*dir)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null());
        };
    let mut server = std::process::Command::new(&mediamtx);
    server.arg(&config);
    quiet(&mut server);
    let _server: KillOnDrop = spawn_group(&mut server).unwrap();
    let started = std::time::Instant::now();
    while tokio::net::TcpStream::connect(("127.0.0.1", port))
        .await
        .is_err()
    {
        assert!(started.elapsed() < HANG_GUARD, "mediamtx listens");
        tokio::time::sleep(TICK).await;
    }
    let url = format!("rtsp://127.0.0.1:{port}/{STREAM_PATH}");
    let source = dir.join("source.mkv");
    let mut encode = std::process::Command::new(&ffmpeg);
    encode
        .args(["-v", "error", "-y", "-stream_loop", SOURCE_LOOPS, "-i"])
        .arg(test_fixtures::path(FIXTURE))
        .args([
            "-t",
            SOURCE_SECONDS,
            "-c:v",
            "copy",
            "-c:a",
            "aac",
            "-b:a",
            "128k",
            "-f",
            "matroska",
        ])
        .arg(&source);
    let encoded = output_bounded(&mut encode, TOOL_DEADLINE).unwrap();
    assert!(encoded.status.success(), "ffmpeg builds the source");
    let mut publisher = std::process::Command::new(&ffmpeg);
    publisher
        .args(["-v", "error", "-re", "-i"])
        .arg(&source)
        .args(["-c", "copy", "-f", "rtsp", "-rtsp_transport", "tcp"])
        .arg(&url);
    quiet(&mut publisher);
    let _publisher: KillOnDrop = spawn_group(&mut publisher).unwrap();
    tokio::time::sleep(WARMUP).await;

    let stream = tokio::net::TcpStream::connect(("127.0.0.1", port))
        .await
        .expect("connect");
    let mut io = stream;
    let clock = Clock::new();
    let mut client = Client::new(crate::support::client_config(), timings(), bounds()).unwrap();
    client.on_connected(clock.now()).unwrap();

    let describe = client.describe(&url, clock.now()).unwrap();
    let answer = guarded(until_answer(&mut client, &mut io, &clock, describe)).await;
    let body = answer.body.clone();
    let plan = PlayPlan::from_describe(
        &url::Url::parse(&url).unwrap(),
        None,
        None,
        &String::from_utf8_lossy(&body),
        0,
        8,
    )
    .expect("a plan");
    let mut setups = Vec::new();
    for planned in plan.setups() {
        setups.push(planned.clone());
    }
    assert!(!setups.is_empty(), "the SDP has a track");
    let setup = setups[0].clone();
    let setup_id = client
        .setup(&setup.control, &setup.transport, clock.now())
        .unwrap();
    let answer = guarded(until_answer(&mut client, &mut io, &clock, setup_id)).await;
    assert_eq!(answer.code, 200, "SETUP answer: {answer:?}");
    let _ = Transport::single(TransportSpec::rtp_avp_tcp_interleaved(0, 1));
    let play_id = client.play(&url, clock.now()).unwrap();
    let answer = guarded(until_answer(&mut client, &mut io, &clock, play_id)).await;
    assert_eq!(answer.code, 200, "PLAY answer: {answer:?}");

    let packets = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let packets_seen = std::sync::Arc::clone(&packets);
    let packets_stop = std::sync::Arc::clone(&packets);
    let mut stop = move |event: &ClientEvent| {
        packets_stop.load(std::sync::atomic::Ordering::SeqCst) >= PACKETS
            || matches!(event, ClientEvent::Disconnected(_))
    };
    let _ = guarded(drive(&mut client, &mut io, &clock, &mut stop, |event| {
        if let ClientEvent::Media { .. } = event {
            packets_seen.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        }
    }))
    .await;
    assert!(
        packets.load(std::sync::atomic::Ordering::SeqCst) >= PACKETS,
        "interleaved media packets arrived"
    );
    let _ = (Method::Options, StatusCode::Ok, Instant::from_millis(0));
}

#[derive(Debug)]
struct Answer {
    code: u16,
    body: Vec<u8>,
}

/// Drives the client until the answer to `id` arrives and returns its status and body.
async fn until_answer(
    client: &mut Client,
    io: &mut tokio::net::TcpStream,
    clock: &Clock,
    id: rtsp_runtime::v1::RequestId,
) -> Answer {
    let mut answer = Answer {
        code: 0,
        body: Vec::new(),
    };
    let mut stop =
        |event: &ClientEvent| matches!(event, ClientEvent::Response { request, .. } if *request == id);
    let _ = drive(client, io, clock, &mut stop, |event| {
        if let ClientEvent::Response {
            request,
            status,
            body,
            ..
        } = event
            && request == id
        {
            answer = Answer {
                code: status.code(),
                body,
            };
        }
    })
    .await;
    answer
}
