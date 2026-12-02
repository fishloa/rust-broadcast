//! WHIP ingest against an outside publisher: ffmpeg's `whip` muxer (its own
//! ICE, DTLS-SRTP and RTP packetiser) publishes an x264 test pattern (its
//! muxer refuses B-frames, so the committed capture cannot be used) into the route over loopback, and the served TS-HLS is read back by
//! ffprobe/ffmpeg. A 201 alone is not enough: media must cross ICE and
//! DTLS-SRTP and come out decodable.
//!
//! Skips loudly without ffmpeg and ffprobe, a hard failure under
//! `REQUIRE_EXTERNAL_TOOLS`; an ffmpeg older than 7.1 has no `whip` muxer, which is a
//! hard failure only under `REQUIRE_FFMPEG_WHIP` (set by `tools/run-oracles.sh local`).
#![cfg(all(feature = "whip", feature = "test-hooks"))]

use std::process::{Command, Stdio};
use std::time::Duration;

use multimux::config::{Config, InputSpec, PreboundBinds, Route};
use multimux::dvr::DvrConfig;
use multimux::output::OutputKind;
use multimux::registry::SchemeRegistry;
use test_fixtures::process::{
    KillOnDrop, REQUIRE_EXTERNAL_TOOLS, output_bounded, require_tool, scratch_dir,
};

use crate::support::listener::bind_tcp;
use crate::support::oracle_media::{
    assert_decodes_a_keyframe, assert_paced_at_25fps, codec_of, fetch_segments, packets,
    wait_for_segments,
};

const MIN_SEGMENTS: usize = 3;
const MIN_VIDEO_PACKETS: usize = 25;
const SEGMENT_WAIT: Duration = Duration::from_secs(40);
const PROBE_DEADLINE: Duration = Duration::from_secs(10);

const REQUIRE_FFMPEG_WHIP: &str = "REQUIRE_FFMPEG_WHIP";

fn ffmpeg_has_whip() -> bool {
    let present = output_bounded(
        Command::new("ffmpeg").args(["-hide_banner", "-muxers"]),
        PROBE_DEADLINE,
    )
    .is_ok_and(|o| String::from_utf8_lossy(&o.stdout).contains("whip"));
    if !present {
        assert!(
            std::env::var_os(REQUIRE_FFMPEG_WHIP).is_none(),
            "this ffmpeg has no whip muxer and {REQUIRE_FFMPEG_WHIP} is set"
        );
        eprintln!(
            "SKIP whip_ffmpeg: this ffmpeg has no whip muxer (added in FFmpeg 7.1; the Ubuntu 24.04 \
             package is 6.1)"
        );
    }
    present
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_ffmpeg_whip_publisher_is_served_as_decodable_ts_hls() {
    if !require_tool("ffmpeg", "-version", REQUIRE_EXTERNAL_TOOLS)
        || !require_tool("ffprobe", "-version", REQUIRE_EXTERNAL_TOOLS)
        || !ffmpeg_has_whip()
    {
        return;
    }
    let dir = scratch_dir("whip-ffmpeg");
    let (bind_addr, bind_listener) = bind_tcp();
    let (whip_addr, whip_listener) = bind_tcp();
    let mut prebound = PreboundBinds::default();
    prebound.with_tcp(whip_addr.to_string(), whip_listener);
    let mut config = Config::default()
        .with_bind(bind_addr.to_string())
        .with_target_duration(Duration::from_millis(500))
        .with_part_target(Duration::from_millis(100))
        .with_window_segments(8)
        .with_routes(vec![Route {
            damage_policy: Default::default(),
            name: "cam".to_string(),
            input: InputSpec::Whip {
                listen: whip_addr.to_string(),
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
    config.prebound = prebound;
    let server = tokio::spawn(
        multimux::Server::new(
            multimux::ServeRequest::new(config)
                .with_registry(SchemeRegistry::new())
                .with_prebound_media(bind_listener),
        )
        .serve(),
    );

    let log = dir.join("ffmpeg.log");
    let log_file = std::fs::File::create(&log).expect("ffmpeg log");
    let _publisher = KillOnDrop(
        Command::new("ffmpeg")
            .args([
                "-hide_banner",
                "-loglevel",
                "info",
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
                "-bf",
                "0",
                "-g",
                "25",
            ])
            .args(["-preset", "ultrafast", "-tune", "zerolatency", "-f", "whip"])
            .arg(format!("http://{whip_addr}/whip"))
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::from(log_file))
            .spawn()
            .expect("spawn ffmpeg whip publisher"),
    );

    let client = crate::support::http::client();
    let base = format!("http://{bind_addr}/cam");
    let uris = tokio::time::timeout(
        SEGMENT_WAIT,
        wait_for_segments(
            &client,
            &format!("{base}/media.m3u8"),
            MIN_SEGMENTS,
            SEGMENT_WAIT,
        ),
    )
    .await
    .unwrap_or_else(|_| {
        panic!(
            "no segments from the ffmpeg WHIP publisher; ffmpeg said:\n{}",
            std::fs::read_to_string(&log).unwrap_or_default()
        )
    });
    let joined = fetch_segments(&client, &base, &uris).await;
    server.abort();
    let served = dir.join("served.ts");
    std::fs::write(&served, &joined).expect("write segments");

    assert_eq!(codec_of(&served, "v:0"), "h264", "video codec");
    let video = packets(&served, "v:0");
    assert!(
        video.len() >= MIN_VIDEO_PACKETS,
        "only {} video packets crossed ICE and DTLS-SRTP",
        video.len()
    );
    assert_paced_at_25fps(&video);
    assert_decodes_a_keyframe(&served);
    let _ = std::fs::remove_dir_all(&dir);
}
