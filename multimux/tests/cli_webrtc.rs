//! The installed program with WebRTC: a route with a `whip` input and a
//! `whep` output starts, an outside WHIP publisher is accepted, and both
//! listeners answer.

#![cfg(all(feature = "cli", feature = "whip", feature = "whep"))]

mod cli_common;

use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use cli_common::{loopback, run_config, stderr_of};
use test_fixtures::process::{
    REQUIRE_FFMPEG_WHIP, ffmpeg_whip, require_capability, scratch_dir, spawn_tied_to_parent,
};

const RUN_DEADLINE: Duration = Duration::from_secs(20);
const HTTP_DEADLINE: Duration = Duration::from_secs(3);
const POLL: Duration = Duration::from_millis(250);
const OK: u16 = 200;
const BAD_REQUEST: u16 = 400;

fn config(
    bind: std::net::SocketAddr,
    whip: std::net::SocketAddr,
    whep: std::net::SocketAddr,
) -> String {
    format!(
        r#"{{"bind":"{bind}","routes":[{{"name":"rtc","input":{{"type":"whip","listen":"{whip}"}},"outputs":["llhls",{{"whep":{{"listen":"{whep}"}}}}]}}]}}"#
    )
}

fn http(addr: SocketAddr, method: &str, path: &str, body: &str) -> Option<u16> {
    let mut stream = TcpStream::connect_timeout(&addr, HTTP_DEADLINE).ok()?;
    stream.set_read_timeout(Some(HTTP_DEADLINE)).ok()?;
    let request = format!(
        "{method} {path} HTTP/1.1\r\nHost: {addr}\r\nContent-Type: application/sdp\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    stream.write_all(request.as_bytes()).ok()?;
    let mut reply = String::new();
    stream.read_to_string(&mut reply).ok()?;
    reply.split_whitespace().nth(1)?.parse().ok()
}

fn wait_for(what: &str, mut done: impl FnMut() -> bool) {
    let start = Instant::now();
    while !done() {
        assert!(
            start.elapsed() < RUN_DEADLINE,
            "timed out waiting for {what}"
        );
        std::thread::sleep(POLL);
    }
}

#[test]
fn the_program_publishes_over_whip_and_serves_whep_and_hls() {
    let Some(ffmpeg) = require_capability(ffmpeg_whip(), REQUIRE_FFMPEG_WHIP) else {
        return;
    };
    let (bind, whip, whep) = (loopback(), loopback(), loopback());
    let dir = scratch_dir("cli-webrtc");
    let path = dir.join("routes.json");
    std::fs::write(&path, config(bind, whip, whep)).expect("write the configuration");

    let mut server = Command::new(env!("CARGO_BIN_EXE_multimux"));
    server.arg("--config").arg(&path);
    let _server = spawn_tied_to_parent(&server, Stdio::null(), Stdio::null()).expect("start");

    wait_for("the WHIP listener", || {
        http(whip, "POST", "/whip", "not an offer").is_some()
    });

    let mut publisher = Command::new(&ffmpeg);
    publisher
        .args([
            "-hide_banner",
            "-loglevel",
            "error",
            "-re",
            "-f",
            "lavfi",
            "-i",
        ])
        .arg("testsrc=size=320x240:rate=25")
        .args([
            "-c:v",
            "libx264",
            "-pix_fmt",
            "yuv420p",
            "-profile:v",
            "baseline",
        ])
        .args(["-bf", "0", "-g", "25", "-preset", "ultrafast", "-f", "whip"])
        .arg(format!("http://{whip}/whip"));
    let _publisher =
        spawn_tied_to_parent(&publisher, Stdio::null(), Stdio::null()).expect("start ffmpeg");

    wait_for("the HLS master playlist", || {
        http(bind, "GET", "/rtc/master.m3u8", "") == Some(OK)
    });
    wait_for("the WHEP listener", || {
        http(whep, "POST", "/whep", "not an offer") == Some(BAD_REQUEST)
    });
}

#[test]
fn an_open_whip_listener_is_refused_by_name() {
    let dir = scratch_dir("cli-webrtc-open");
    let path = dir.join("routes.json");
    let bind = loopback();
    std::fs::write(
        &path,
        format!(
            r#"{{"bind":"{bind}","routes":[{{"name":"rtc","input":{{"type":"whip","listen":"0.0.0.0:0"}}}}]}}"#
        ),
    )
    .expect("write the configuration");
    let output = run_config(&path);
    assert!(!output.status.success());
    let stderr = stderr_of(&output);
    assert!(stderr.contains("allow_open_ingest"), "{stderr}");
}
