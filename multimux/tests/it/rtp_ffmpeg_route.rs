//! The `rtp` input at route level against an outside sender: ffmpeg's RTP muxer
//! packetises the committed H.264 capture (video) and an AAC encode of its audio
//! (RFC 3640 `mpeg4-generic`), writes its own SDP, and the route ingests both
//! over loopback UDP through the shared session host and serves them as TS-HLS.
//! The served segment is read back by ffprobe/ffmpeg, which share no code with
//! this workspace.
//!
//! Skips loudly without ffmpeg/ffprobe; a hard failure under
//! `REQUIRE_EXTERNAL_TOOLS` (set by `tools/run-oracles.sh`).
#![cfg(feature = "test-seams")]

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

use multimux::config::{Config, InputSpec, Route};
use multimux::dvr::DvrConfig;
use multimux::output::OutputKind;
use multimux::registry::SchemeRegistry;
use test_fixtures::process::{KillOnDrop, REQUIRE_EXTERNAL_TOOLS, require_tool};

use crate::support::listener::bind_tcp;
use crate::support::oracle_media::{
    VIDEO_TIMEBASE_HZ, assert_decodes_a_keyframe, assert_paced_at_25fps, codec_of, fetch_segments,
    packets, span, wait_for_segments,
};
use crate::support::shared_it::fixture_path;
use crate::support::udp_origin::bind_udp;

const VIDEO_PAYLOAD_TYPE: &str = "96";
const AUDIO_PAYLOAD_TYPE: &str = "97";
const SDP_WAIT: Duration = Duration::from_secs(20);
const PLAYLIST_WAIT: Duration = Duration::from_secs(30);
const MIN_SEGMENTS: usize = 3;
const MIN_VIDEO_PACKETS: usize = 25;
const MIN_AUDIO_PACKETS: usize = 40;

fn sender_command(
    fixture: &Path,
    map: &str,
    codec: &[&str],
    pt: &str,
    port: u16,
    sdp: &Path,
) -> Command {
    let mut cmd = Command::new(test_fixtures::process::tool("ffmpeg"));
    cmd.args([
        "-hide_banner",
        "-loglevel",
        "error",
        "-re",
        "-stream_loop",
        "-1",
        "-i",
    ])
    .arg(fixture)
    .args(["-map", map])
    .args(codec)
    .args(["-payload_type", pt, "-f", "rtp", "-sdp_file"])
    .arg(sdp)
    .arg(format!("rtp://127.0.0.1:{port}"))
    .stdin(Stdio::null())
    .stdout(Stdio::null())
    .stderr(Stdio::null());
    cmd
}

async fn wait_for(path: &Path) -> String {
    let deadline = tokio::time::Instant::now() + SDP_WAIT;
    loop {
        if let Ok(text) = std::fs::read_to_string(path)
            && text.contains("\nm=")
        {
            return text;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "ffmpeg never wrote {path:?}"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

fn merged_sdp(video: &str, audio: &str) -> String {
    let audio_section = &audio[audio.find("m=").expect("audio m= line")..];
    format!("{video}{audio_section}")
}

fn scratch(tag: &str) -> PathBuf {
    test_fixtures::process::scratch_dir(&format!("rtp-ffmpeg-{tag}"))
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_ffmpeg_rtp_sender_is_served_as_decodable_ts_hls() {
    let have_ffmpeg = require_tool("ffmpeg", "-version", REQUIRE_EXTERNAL_TOOLS);
    let have_ffprobe = require_tool("ffprobe", "-version", REQUIRE_EXTERNAL_TOOLS);
    if !(have_ffmpeg && have_ffprobe) {
        eprintln!("SKIP rtp_ffmpeg_route: ffmpeg/ffprobe not on PATH");
        return;
    }
    let dir = scratch("route");
    let fixture = fixture_path("ts/h264-aac.ts");
    let (udp_addr, udp_socket) = bind_udp().await;
    let port = udp_addr.port();

    let video_sdp = dir.join("video.sdp");
    let audio_sdp = dir.join("audio.sdp");
    let _video = KillOnDrop(
        sender_command(
            &fixture,
            "0:v",
            &["-c:v", "copy"],
            VIDEO_PAYLOAD_TYPE,
            port,
            &video_sdp,
        )
        .spawn()
        .expect("spawn ffmpeg video sender"),
    );
    let _audio = KillOnDrop(
        sender_command(
            &fixture,
            "0:a",
            &["-c:a", "aac"],
            AUDIO_PAYLOAD_TYPE,
            port,
            &audio_sdp,
        )
        .spawn()
        .expect("spawn ffmpeg audio sender"),
    );
    let sdp = merged_sdp(&wait_for(&video_sdp).await, &wait_for(&audio_sdp).await);

    let (bind_addr, bind_listener) = bind_tcp();
    let mut config = Config::default()
        .with_bind(bind_addr.to_string())
        .with_target_duration(Duration::from_millis(500))
        .with_part_target(Duration::from_millis(100))
        .with_window_segments(8)
        .with_routes(vec![Route {
            damage_policy: Default::default(),
            name: "cam".to_string(),
            input: InputSpec::Rtp {
                addr: udp_addr.to_string(),
                sdp,
                multicast_group: None,
                socket: Default::default(),
            },
            outputs: vec![OutputKind::TsHls],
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
    config.prebound.with_udp(udp_addr.to_string(), udp_socket);
    let server = tokio::spawn(
        multimux::Server::new(
            multimux::ServeRequest::new(config)
                .with_registry(SchemeRegistry::new())
                .with_prebound_media(bind_listener),
        )
        .serve(),
    );

    let client = crate::support::http::client();
    let base = format!("http://{bind_addr}/cam");
    let segment_uris = wait_for_segments(
        &client,
        &format!("{base}/media.m3u8"),
        MIN_SEGMENTS,
        PLAYLIST_WAIT,
    )
    .await;
    let joined = fetch_segments(&client, &base, &segment_uris).await;
    server.abort();
    let served = dir.join("served.ts");
    std::fs::write(&served, &joined).expect("write segments");

    assert_eq!(codec_of(&served, "v:0"), "h264", "video codec");
    assert_eq!(codec_of(&served, "a:0"), "aac", "audio codec");

    let video = packets(&served, "v:0");
    assert!(
        video.len() >= MIN_VIDEO_PACKETS,
        "only {} video packets served",
        video.len()
    );
    let audio = packets(&served, "a:0");
    assert!(
        audio.len() >= MIN_AUDIO_PACKETS,
        "only {} audio packets served",
        audio.len()
    );
    assert_paced_at_25fps(&video);
    assert!(
        (span(&video) - span(&audio)).abs() <= VIDEO_TIMEBASE_HZ,
        "audio and video spans disagree: video {} audio {}",
        span(&video),
        span(&audio)
    );
    assert_decodes_a_keyframe(&served);
    let _ = std::fs::remove_dir_all(&dir);
}
