//! Enhanced RTMP (E-RTMP v2) over a live connection, both directions, with
//! independent peers:
//!
//! - `ffmpeg` publishes HEVC + Opus to this crate's server, and every media
//!   message is an `ExVideoTagHeader` / `ExAudioTagHeader` body this crate
//!   reads ("Enhanced Video", "Enhanced Audio").
//! - This crate's client publishes the HEVC + Opus messages of a real E-FLV
//!   file to `mediamtx`, stating its E-RTMP capabilities in `connect`
//!   ("Enhancing NetConnection connect Command"), and `ffprobe` reads the
//!   stream back from `mediamtx` as HEVC and Opus. `mediamtx` hands an
//!   E-RTMP codec only to a reader whose own `connect` lists it, so the probe
//!   states `hvc1` and `Opus` too.
//!
//! Each skips loudly without its tools and hard-fails under
//! `REQUIRE_EXTERNAL_TOOLS=1`.
#![cfg(feature = "tokio")]

use std::process::{Command, Stdio};
use std::time::Duration;

use broadcast_core::Parse;
use broadcast_net::timeouts::Timeouts;
use rtmp_runtime::ertmp::{CapsEx, CodecKey, EnhancedCaps};
use rtmp_runtime::flv::{
    AudioFourCc, AudioPacketType, AudioTag, FlvHeader, TagType, VideoFourCc, VideoPacketType,
    VideoTag,
};
use rtmp_runtime::ids::Timestamp;
use rtmp_runtime::io::{AsyncRtmpClient, AsyncRtmpServer, RtmpClientConfig, RtmpServerConfig};
use rtmp_runtime::server::ServerEvent;
use rtmp_runtime::target::RtmpTarget;
use test_fixtures::process::{REQUIRE_EXTERNAL_TOOLS, free_tcp_port, output_bounded};

const TOOL_DEADLINE: Duration = Duration::from_secs(60);
/// How many times the file's media is published back to back at most, while
/// `ffprobe` reads.
const PUBLISH_LAPS: u32 = 8;
/// Media time published before `ffprobe` connects: `mediamtx` offers a path
/// to readers only after it has analysed the publisher's tracks, which took
/// about two seconds of media for `mediamtx` 1.21.1.
const PROBE_AFTER_MS: u32 = 4000;

fn timeouts() -> Timeouts {
    Timeouts::for_profile(broadcast_core::Profile::Headend)
        .with_connect(Duration::from_secs(10))
        .with_handshake(Duration::from_secs(10))
        .with_read_idle(Duration::from_secs(30))
        .with_write(Duration::from_secs(10))
}

/// Whether `ffmpeg` runs and has every encoder in `encoders`.
fn ffmpeg_with(encoders: &[&str]) -> bool {
    let listed = output_bounded(
        Command::new(test_fixtures::process::tool("ffmpeg")).args(["-hide_banner", "-encoders"]),
        TOOL_DEADLINE,
    )
    .ok()
    .filter(|out| out.status.success())
    .map(|out| String::from_utf8_lossy(&out.stdout).into_owned())
    .unwrap_or_default();
    let present = encoders
        .iter()
        .all(|e| listed.split_whitespace().any(|w| w == *e));
    test_fixtures::process::require_tool_probed(
        present,
        "ffmpeg (with libx265 and libopus)",
        REQUIRE_EXTERNAL_TOOLS,
    );
    present
}

#[tokio::test(flavor = "multi_thread")]
async fn ffmpeg_publishes_ertmp_hevc_and_opus_this_server_reads() {
    if !ffmpeg_with(&["libx265", "libopus"]) {
        return;
    }
    let server = AsyncRtmpServer::bind(
        "127.0.0.1:0",
        RtmpServerConfig::new(crate::support::server_config(), timeouts()),
    )
    .await
    .expect("bind");
    let port = server.local_addr().expect("local_addr").port();
    let mut ffmpeg = Command::new(test_fixtures::process::tool("ffmpeg"))
        .args([
            "-loglevel",
            "error",
            "-re",
            "-f",
            "lavfi",
            "-i",
            "testsrc2=duration=2:size=320x240:rate=25",
            "-f",
            "lavfi",
            "-i",
            "sine=duration=2",
            "-c:v",
            "libx265",
            "-x265-params",
            "log-level=error",
            "-c:a",
            "libopus",
            "-f",
            "flv",
        ])
        .arg(format!("rtmp://127.0.0.1:{port}/app/key"))
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn ffmpeg");

    let mut conn = server.accept().await.expect("accept").into_connection();
    let mut flv = Vec::new();
    let drive = async {
        while let Some(batch) = conn.next_events().await.expect("next_events") {
            for event in batch {
                if let ServerEvent::Media { flv: bytes } = event {
                    flv.extend_from_slice(&bytes);
                }
            }
        }
    };
    let outcome = tokio::time::timeout(Duration::from_secs(40), drive).await;
    if outcome.is_err() {
        let _ = ffmpeg.kill();
    }
    let _ = ffmpeg.wait();
    assert!(outcome.is_ok(), "publish wedged: no end-of-stream in 40 s");

    let header = FlvHeader::parse(&flv).expect("the session's FLV header");
    let (mut video_start, mut video_frames, mut audio_start, mut audio_frames) = (0, 0, 0, 0);
    for tag in rtmp_runtime::flv::tags(&flv, &header) {
        let tag = tag.expect("a whole tag");
        match tag.tag_type {
            TagType::Video => {
                let VideoTag::Enhanced(ex) = VideoTag::parse(tag.body).expect("video body") else {
                    panic!("ffmpeg sends HEVC as E-RTMP");
                };
                for track in ex.tracks() {
                    assert_eq!(track.fourcc, VideoFourCc::Hevc);
                }
                match ex.packet_type {
                    VideoPacketType::SequenceStart => video_start += 1,
                    VideoPacketType::CodedFrames | VideoPacketType::CodedFramesX => {
                        video_frames += 1;
                    }
                    _ => {}
                }
            }
            TagType::Audio => {
                let AudioTag::Enhanced(ex) = AudioTag::parse(tag.body).expect("audio body") else {
                    panic!("ffmpeg sends Opus as E-RTMP");
                };
                for track in ex.tracks.iter() {
                    assert_eq!(track.fourcc, AudioFourCc::Opus);
                }
                match ex.packet_type {
                    AudioPacketType::SequenceStart => audio_start += 1,
                    AudioPacketType::CodedFrames => audio_frames += 1,
                    _ => {}
                }
            }
            _ => {}
        }
    }
    assert!(video_start > 0 && audio_start > 0, "both sequence starts");
    assert!(
        video_frames > 0 && audio_frames > 0,
        "coded frames of both: {video_frames} video, {audio_frames} audio"
    );
}

/// A `mediamtx` serving RTMP only, on an ephemeral port.
struct MediaMtx {
    _server: test_fixtures::process::ParentTied,
    port: u16,
    _dir: test_fixtures::process::Scratch,
}

impl MediaMtx {
    fn start() -> Self {
        let port = free_tcp_port();
        let dir = test_fixtures::process::scratch_dir("ertmp_live_mediamtx");
        let config = dir.join("mediamtx.yml");
        std::fs::write(
            &config,
            format!(
                "logLevel: error\n\
                 rtsp: no\n\
                 rtmp: yes\n\
                 rtmpAddress: 127.0.0.1:{port}\n\
                 hls: no\n\
                 webrtc: no\n\
                 srt: no\n\
                 api: no\n\
                 paths:\n\
                 \x20\x20all_others:\n"
            ),
        )
        .expect("write the mediamtx config");
        let mut command = Command::new(test_fixtures::process::tool("mediamtx"));
        command.arg(&config).current_dir(&dir);
        let server =
            test_fixtures::process::spawn_tied_to_parent(&command, Stdio::null(), Stdio::null())
                .expect("spawn mediamtx");
        let deadline = std::time::Instant::now() + TOOL_DEADLINE;
        while std::net::TcpStream::connect(("127.0.0.1", port)).is_err() {
            assert!(
                std::time::Instant::now() < deadline,
                "mediamtx never opened its RTMP port {port}"
            );
            std::thread::sleep(Duration::from_millis(50));
        }
        Self {
            _server: server,
            port,
            _dir: dir,
        }
    }
}

/// One media tag of the source file: its type, timestamp and body.
fn media_tags(flv: &[u8]) -> Vec<(TagType, u32, Vec<u8>)> {
    let header = FlvHeader::parse(flv).expect("FLV header");
    rtmp_runtime::flv::tags(flv, &header)
        .map(|tag| tag.expect("a whole tag"))
        .filter(|tag| matches!(tag.tag_type, TagType::Video | TagType::Audio))
        .map(|tag| (tag.tag_type, tag.timestamp, tag.body.to_vec()))
        .collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn this_client_publishes_ertmp_that_ffprobe_reads_through_mediamtx() {
    let mediamtx =
        test_fixtures::process::require_tool("mediamtx", "--version", REQUIRE_EXTERNAL_TOOLS);
    let ffprobe =
        test_fixtures::process::require_tool("ffprobe", "-version", REQUIRE_EXTERNAL_TOOLS);
    if !(mediamtx && ffprobe) {
        return;
    }
    let Some(file) = test_fixtures::require_bytes("rtmp/enhanced/gen-hevc-opus.flv", "ertmp_live")
    else {
        return;
    };
    let tags = media_tags(&file);
    let crate_dir_before = crate_dir_listing();
    let server = MediaMtx::start();
    let url = format!("rtmp://127.0.0.1:{}/live/ertmp", server.port);
    let caps = EnhancedCaps::new()
        .with_fourcc_list(vec![CodecKey::FourCc(*b"hvc1"), CodecKey::FourCc(*b"Opus")])
        .with_caps_ex(CapsEx::RECONNECT);
    let session = crate::support::client_config().with_enhanced(Some(caps));
    let mut client = AsyncRtmpClient::connect(RtmpClientConfig::new(
        RtmpTarget::parse(&url).expect("target"),
        session,
        timeouts(),
    ))
    .await
    .expect("connect to mediamtx");
    client
        .publish()
        .await
        .expect("mediamtx accepts the publish");

    let metadata = script_properties(&file);
    client
        .send_metadata(&metadata)
        .await
        .expect("send onMetaData");

    let started = tokio::time::Instant::now();
    let span = tags.last().map_or(0, |(_, ts, _)| *ts) + 1;
    let mut probe = None;
    for lap in 0..PUBLISH_LAPS {
        for (tag_type, timestamp, body) in &tags {
            if lap > 0 && is_sequence_start(*tag_type, body) {
                continue;
            }
            let at = lap * span + timestamp;
            tokio::time::sleep_until(started + Duration::from_millis(u64::from(at))).await;
            let ts = Timestamp::from_millis(at);
            match tag_type {
                TagType::Video => client.send_video(ts, body).await.expect("send video"),
                _ => client.send_audio(ts, body).await.expect("send audio"),
            }
            if probe.is_none() && at >= PROBE_AFTER_MS {
                let probe_url = url.clone();
                probe = Some(tokio::task::spawn_blocking(move || {
                    output_bounded(
                        Command::new(test_fixtures::process::tool("ffprobe"))
                            .args(["-v", "error", "-rtmp_enhanced_codecs", "hvc1,Opus"])
                            .args(["-show_streams", "-of", "json"])
                            .arg(&probe_url),
                        TOOL_DEADLINE,
                    )
                }));
            }
            if probe.as_ref().is_some_and(|p| p.is_finished()) {
                break;
            }
        }
        if probe.as_ref().is_some_and(|p| p.is_finished()) {
            break;
        }
    }
    let probe = probe.expect("the publish reached the probe point");
    let out = probe
        .await
        .expect("the ffprobe task")
        .expect("ffprobe ran within its deadline");
    assert!(out.status.success(), "ffprobe: {out:?}");
    let json: serde_json::Value = serde_json::from_slice(&out.stdout).expect("ffprobe JSON");
    let mut codecs: Vec<String> = json["streams"]
        .as_array()
        .expect("streams")
        .iter()
        .filter_map(|s| s["codec_name"].as_str().map(str::to_owned))
        .collect();
    codecs.sort();
    assert_eq!(codecs, ["hevc", "opus"], "ffprobe read through mediamtx");
    drop(client);
    drop(server);
    assert_eq!(
        crate_dir_listing(),
        crate_dir_before,
        "mediamtx wrote nothing into the crate directory"
    );
}

/// The names in the crate directory, where cargo runs the tests: a server
/// started from there would write its files (`mediamtx` writes `auto.crt`
/// and `auto.key`) beside the sources.
fn crate_dir_listing() -> Vec<std::ffi::OsString> {
    let mut names: Vec<_> = std::fs::read_dir(env!("CARGO_MANIFEST_DIR"))
        .expect("read the crate directory")
        .map(|entry| entry.expect("a directory entry").file_name())
        .collect();
    names.sort();
    names
}

/// The `onMetaData` properties of the file's script tag.
fn script_properties(flv: &[u8]) -> Vec<(String, rtmp_runtime::amf0::Amf0Value)> {
    let header = FlvHeader::parse(flv).expect("FLV header");
    let script = rtmp_runtime::flv::tags(flv, &header)
        .map(|tag| tag.expect("a whole tag"))
        .find(|tag| tag.tag_type == TagType::Script)
        .expect("an onMetaData tag");
    rtmp_runtime::flv::OnMetadata::parse(script.body, crate::support::AMF0_LIMITS)
        .expect("onMetaData")
        .properties()
        .to_vec()
}

/// Whether a media body is a sequence start, which a repeated lap does not
/// send again.
fn is_sequence_start(tag_type: TagType, body: &[u8]) -> bool {
    match tag_type {
        TagType::Video => matches!(
            VideoTag::parse(body),
            Ok(VideoTag::Enhanced(ex)) if ex.packet_type == VideoPacketType::SequenceStart
        ),
        _ => matches!(
            AudioTag::parse(body),
            Ok(AudioTag::Enhanced(ex)) if ex.packet_type != AudioPacketType::CodedFrames
        ),
    }
}
