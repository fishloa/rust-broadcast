//! WHEP egress against an outside viewer: mediamtx's WebRTC source pulls the route over WHEP
//! (its own ICE, DTLS-SRTP and RTP depacketiser), and an RTSP read of mediamtx is recorded by
//! ffmpeg and read back by ffprobe. A 201 alone is not enough: the route's H.264 must cross ICE
//! and DTLS-SRTP and come out decodable.
//!
//! Skips loudly without mediamtx, ffmpeg or ffprobe; a hard failure under
//! `REQUIRE_EXTERNAL_TOOLS` (set by `tools/run-oracles.sh`).
#![cfg(all(feature = "whep", feature = "test-hooks"))]

use std::process::Command;
use std::time::Duration;

use multimux::config::{Config, InputSpec, PreboundBinds, Route};
use multimux::dvr::DvrConfig;
use multimux::output::OutputKind;
use multimux::registry::SchemeRegistry;
use test_fixtures::process::{REQUIRE_EXTERNAL_TOOLS, output_bounded, require_tool, scratch_dir};

use crate::support::listener::bind_tcp;
use crate::support::mediamtx::Mediamtx;
use crate::support::oracle_media::{
    TOOL_DEADLINE, assert_decodes_a_keyframe, assert_paced_at_25fps, codec_of, packets,
};

const SOURCE_SECONDS: &str = "4";
const RECORD_SECONDS: &str = "5";
const MIN_VIDEO_PACKETS: usize = 50;
const READ_ATTEMPTS: usize = 20;
const READ_RETRY: Duration = Duration::from_millis(500);

fn tools_present() -> bool {
    ["mediamtx", "ffmpeg", "ffprobe"].iter().all(|tool| {
        let arg = if *tool == "mediamtx" {
            "--version"
        } else {
            "-version"
        };
        require_tool(tool, arg, REQUIRE_EXTERNAL_TOOLS)
    })
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn mediamtx_plays_the_route_over_whep() {
    if !tools_present() {
        eprintln!("SKIP whep_mediamtx: mediamtx, ffmpeg and ffprobe are required");
        return;
    }
    let dir = scratch_dir("whep-mediamtx");
    let source = dir.join("baseline.ts");
    let made = output_bounded(
        Command::new(test_fixtures::process::tool("ffmpeg"))
            .args([
                "-v",
                "error",
                "-f",
                "lavfi",
                "-i",
                "testsrc=size=320x240:rate=25",
            ])
            .args([
                "-t",
                SOURCE_SECONDS,
                "-pix_fmt",
                "yuv420p",
                "-c:v",
                "libx264",
            ])
            .args([
                "-profile:v",
                "baseline",
                "-level",
                "3.1",
                "-bf",
                "0",
                "-g",
                "25",
            ])
            .args(["-preset", "ultrafast", "-f", "mpegts", "-y"])
            .arg(&source),
        TOOL_DEADLINE,
    )
    .expect("ffmpeg source");
    assert!(
        made.status.success(),
        "{}",
        String::from_utf8_lossy(&made.stderr)
    );
    let (bind_addr, bind_listener) = bind_tcp();
    let (whep_addr, whep_listener) = bind_tcp();
    let mut prebound = PreboundBinds::default();
    prebound.with_tcp(whep_addr.to_string(), whep_listener);
    let mut config = Config::default()
        .with_bind(bind_addr.to_string())
        .with_target_duration(Duration::from_millis(500))
        .with_part_target(Duration::from_millis(100))
        .with_window_segments(8)
        .with_routes(vec![Route {
            damage_policy: Default::default(),
            name: "cam".to_string(),
            input: InputSpec::File {
                path: source.to_string_lossy().into_owned(),
                loop_file: true,
            },
            outputs: vec![OutputKind::Whep {
                listen: whep_addr.to_string(),
            }],
            dvr: DvrConfig::default(),
            ts_hls_cut: Default::default(),
            ts_hls_idr_fallback: Default::default(),
            declared_bandwidth_bps: None,
            audio_renditions: Vec::new(),
            audio_rendition_sources: Vec::new(),
            closed_caption_overrides: Vec::new(),
            audio_profiles: Vec::new(),
            subtitles: true,
        }]);
    config.prebound = prebound;
    let server = tokio::spawn(
        multimux::Server::new(
            multimux::ServeRequest::new(config)
                .with_registry(SchemeRegistry::new())
                .with_prebound_media(bind_listener),
        )
        .serve(),
    );

    let mediamtx = Mediamtx::start(
        "whep-source",
        false,
        &format!(
            "  p:\n    source: whep://127.0.0.1:{}/whep\n    sourceOnDemand: no\n",
            whep_addr.port()
        ),
    );

    let recorded = dir.join("recorded.ts");
    let mut last_stderr = String::new();
    let mut ok = false;
    for _ in 0..READ_ATTEMPTS {
        let out = output_bounded(
            Command::new(test_fixtures::process::tool("ffmpeg"))
                .args(["-v", "error", "-rtsp_transport", "tcp", "-i"])
                .arg(mediamtx.rtsp_url("p"))
                .args(["-t", RECORD_SECONDS, "-map", "0:v:0", "-c", "copy", "-y"])
                .arg(&recorded),
            TOOL_DEADLINE,
        )
        .expect("ffmpeg record");
        last_stderr = String::from_utf8_lossy(&out.stderr).into_owned();
        if out.status.success() && recorded.exists() {
            ok = true;
            break;
        }
        tokio::time::sleep(READ_RETRY).await;
    }
    server.abort();
    assert!(
        ok,
        "ffmpeg never read the stream mediamtx pulled over WHEP: {last_stderr}\nmediamtx:\n{}",
        mediamtx.log()
    );

    assert_eq!(codec_of(&recorded, "v:0"), "h264", "video codec");
    let video = packets(&recorded, "v:0");
    assert!(
        video.len() >= MIN_VIDEO_PACKETS,
        "only {} video packets crossed ICE and DTLS-SRTP\nmediamtx:\n{}",
        video.len(),
        mediamtx.log()
    );
    assert_paced_at_25fps(&video);
    assert_decodes_a_keyframe(&recorded);
    let _ = std::fs::remove_dir_all(&dir);
}
