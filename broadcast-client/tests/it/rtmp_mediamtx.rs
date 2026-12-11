//! RTMP pull from a real `mediamtx` (MIT, an independent RTMP server) fed by
//! `ffmpeg` with the H.264 + AAC + multitrack Opus E-RTMP file. mediamtx
//! serves an Enhanced RTMP codec only to a reader whose `connect` offered
//! it ("Enhancing NetConnection connect Command"), so all three tracks
//! reach the demuxer only when the play client states its capabilities.
//!
//! Skips loudly without `mediamtx` or `ffmpeg`; hard-fails under
//! `REQUIRE_EXTERNAL_TOOLS=1`. The publisher must be an `ffmpeg` of 7.1 or
//! later (`RUST_BROADCAST_FFMPEG`), which writes multitrack FLV.

use std::process::{Command, Stdio};
use std::time::Duration;

use broadcast_client::Event;
use test_fixtures::process::{
    KillOnDrop, REQUIRE_EXTERNAL_TOOLS, free_tcp_port, require_tool, scratch_dir,
    spawn_tied_to_parent,
};

use crate::support::rtmp_host::rtmp_config;
use crate::support::rtmp_wire::WireHost;

const SOURCE: &str = "rtmp/enhanced/gen-h264-aac-opus-multitrack.flv";
const READY: Duration = Duration::from_secs(30);
const PULL: Duration = Duration::from_secs(30);
const POLL: Duration = Duration::from_millis(50);

#[test]
fn an_rtmp_pull_from_mediamtx_gets_every_enhanced_track() {
    let mediamtx = require_tool("mediamtx", "--version", REQUIRE_EXTERNAL_TOOLS);
    let ffmpeg = require_tool("ffmpeg", "-version", REQUIRE_EXTERNAL_TOOLS);
    if !(mediamtx && ffmpeg) {
        return;
    }
    let Some(source) = test_fixtures::require(SOURCE, "rtmp_mediamtx") else {
        return;
    };
    let port = free_tcp_port();
    let dir = scratch_dir("rtmp-mediamtx");
    let config = dir.join("mediamtx.yml");
    std::fs::write(
        &config,
        format!(
            "logLevel: info\nlogDestinations: [stdout]\napi: no\nmetrics: no\npprof: no\n\
             playback: no\nrtsp: no\nhls: no\nwebrtc: no\nsrt: no\nmoq: no\n\
             rtmp: yes\nrtmpAddress: 127.0.0.1:{port}\nrtmpEncryption: \"no\"\n\
             paths:\n  all_others:\n"
        ),
    )
    .expect("write the mediamtx config");
    let log_path = dir.join("mediamtx.log");
    let log = std::fs::File::create(&log_path).expect("mediamtx log");
    let mut command = Command::new(test_fixtures::process::tool("mediamtx"));
    command.arg(&config).current_dir(&dir);
    let _server = spawn_tied_to_parent(
        &command,
        Stdio::from(log.try_clone().expect("log handle")),
        Stdio::from(log),
    )
    .expect("spawn mediamtx");
    let mediamtx_log = || std::fs::read_to_string(&log_path).unwrap_or_default();
    let deadline = std::time::Instant::now() + READY;
    while std::net::TcpStream::connect(("127.0.0.1", port)).is_err() {
        assert!(
            std::time::Instant::now() < deadline,
            "mediamtx never listened\n{}",
            mediamtx_log()
        );
        std::thread::sleep(POLL);
    }
    let url = format!("rtmp://127.0.0.1:{port}/live/mt");
    let _publisher = KillOnDrop(
        Command::new(test_fixtures::process::tool("ffmpeg"))
            .args(["-loglevel", "error", "-re", "-stream_loop", "-1", "-i"])
            .arg(&source)
            .args(["-map", "0", "-c", "copy", "-f", "flv"])
            .arg(&url)
            .stdout(Stdio::null())
            .stderr(Stdio::from(
                std::fs::File::create(dir.join("ffmpeg.log")).expect("ffmpeg log"),
            ))
            .spawn()
            .expect("spawn the ffmpeg publisher"),
    );
    let deadline = std::time::Instant::now() + READY;
    while !mediamtx_log().contains("3 tracks (H264, MPEG-4 Audio, Opus)") {
        assert!(
            std::time::Instant::now() < deadline,
            "mediamtx never had the three tracks\n{}\nffmpeg: {}",
            mediamtx_log(),
            std::fs::read_to_string(dir.join("ffmpeg.log")).unwrap_or_default()
        );
        std::thread::sleep(POLL);
    }

    let mut host = WireHost::open(&url, rtmp_config(), port, None);
    let tracks = |host: &WireHost| {
        host.events
            .iter()
            .filter_map(|e| match e {
                Event::Tracks(tracks) => Some(tracks.clone()),
                _ => None,
            })
            .next_back()
            .unwrap_or_default()
    };
    host.run_until(PULL, |h| {
        let tracks = tracks(h);
        let samples = h.samples();
        tracks.len() == 3
            && tracks
                .iter()
                .all(|t| samples.iter().any(|(id, _)| *id == t.track_id.value()))
    });
    let mut names: Vec<_> = tracks(&host).iter().map(|t| t.config.name()).collect();
    names.sort_unstable();
    let samples = host.samples();
    assert_eq!(
        names.len(),
        3,
        "every track of the source: {names:?}\n{}",
        mediamtx_log()
    );
    for track in tracks(&host) {
        assert!(
            samples.iter().any(|(id, _)| *id == track.track_id.value()),
            "{} carries samples",
            track.config.name()
        );
    }
    assert!(
        names.iter().any(|n| n.contains("Opus")),
        "the multitrack Opus reaches the demuxer: {names:?}"
    );
}
