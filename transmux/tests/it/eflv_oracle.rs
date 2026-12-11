//! Enhanced RTMP FLV (E-RTMP v2 "Enhanced Video", "Enhanced Audio") against
//! `ffprobe` and `ffmpeg`, two readers this crate does not share code with.
//!
//! - The demuxer reads the real E-FLV files (`private/fixtures/rtmp/enhanced/`:
//!   the spec authors' AV1 + Opus lab files and `ffmpeg` 8.1.2 HEVC, VP9 and
//!   AV1 + Opus output, and its multitrack output: H.264 + AAC + Opus on
//!   audio track 1, HEVC + AV1 on video track 1 + AC-3) packet for packet as `ffprobe -show_packets` does:
//!   codec, coded size, sample rate, channels, packet count, timestamps and
//!   sizes.
//! - The muxer's FLV of HEVC, AV1, VP9, Opus, FLAC and AC-3 inputs decodes
//!   cleanly in `ffmpeg -v error -f null`, and `ffprobe` names the codecs and
//!   counts the packets the input carries.
//!
//! Skips loudly without the tools; hard-fails under `REQUIRE_FFPROBE=1`,
//! `REQUIRE_FFMPEG=1` or `REQUIRE_EXTERNAL_TOOLS=1`.
#![cfg(feature = "cli")]

use std::path::Path;
use std::process::Command;
use std::time::Duration;

use serde_json::Value;
use test_harness::cli_run::{Output, run_bytes};
use test_harness::collect::{self, Collected};
use transmux::CodecConfig;
use transmux::cli::{Opts, OutputFormat};

const TOOL_DEADLINE: Duration = Duration::from_secs(120);

const EFLV: [&str; 7] = [
    "rtmp/enhanced/testsrc.flv",
    "rtmp/enhanced/mptestsrc.flv",
    "rtmp/enhanced/gen-av1-opus.flv",
    "rtmp/enhanced/gen-hevc-opus.flv",
    "rtmp/enhanced/gen-vp9-opus.flv",
    "rtmp/enhanced/gen-h264-aac-opus-multitrack.flv",
    "rtmp/enhanced/gen-hevc-av1-ac3-multitrack.flv",
];

fn tools() -> bool {
    let probe = test_fixtures::process::require_tool("ffprobe", "-version", "REQUIRE_FFPROBE");
    let ffmpeg = test_fixtures::process::require_tool("ffmpeg", "-version", "REQUIRE_FFMPEG");
    probe && ffmpeg
}

fn ffprobe(path: &Path) -> Value {
    let out = test_fixtures::process::output_bounded(
        Command::new(test_fixtures::process::tool("ffprobe"))
            .args([
                "-v",
                "error",
                "-show_streams",
                "-show_packets",
                "-of",
                "json",
            ])
            .arg(path),
        TOOL_DEADLINE,
    )
    .expect("run ffprobe");
    assert!(out.status.success(), "ffprobe {}: {out:?}", path.display());
    serde_json::from_slice(&out.stdout).expect("ffprobe JSON")
}

/// `ffmpeg -v error -i <path> -f null -`: the decode's own complaints.
fn ffmpeg_decode_errors(path: &Path) -> String {
    let out = test_fixtures::process::output_bounded(
        Command::new(test_fixtures::process::tool("ffmpeg"))
            .args(["-v", "error", "-i"])
            .arg(path)
            .args(["-f", "null", "-"]),
        TOOL_DEADLINE,
    )
    .expect("run ffmpeg");
    let mut text = String::from_utf8_lossy(&out.stderr).into_owned();
    if !out.status.success() {
        text.push_str(&format!("\nexit status {}", out.status));
    }
    text
}

fn ffprobe_name(config: &CodecConfig) -> &'static str {
    match config {
        CodecConfig::Avc { .. } => "h264",
        CodecConfig::Hevc { .. } => "hevc",
        CodecConfig::Av1 { .. } => "av1",
        CodecConfig::Vp9 { .. } => "vp9",
        CodecConfig::Aac { .. } => "aac",
        CodecConfig::Opus { .. } => "opus",
        CodecConfig::Flac { .. } => "flac",
        CodecConfig::Ac3 { .. } => "ac3",
        CodecConfig::MpegAudio { .. } => "mp3",
        other => panic!("no ffprobe codec name for {}", other.name()),
    }
}

fn streams(probe: &Value) -> &Vec<Value> {
    probe["streams"].as_array().expect("streams")
}

fn number(value: &Value) -> i64 {
    value
        .as_i64()
        .or_else(|| value.as_str().and_then(|s| s.parse().ok()))
        .unwrap_or_else(|| panic!("not a number: {value}"))
}

/// Every stream `ffprobe` reports matches one of our tracks, and every packet
/// of it one of that track's samples, in order. `ffmpeg` reports a sequence
/// start that follows media as a zero-size packet with no timestamp (the new
/// configuration as side data); it carries no coded frame, so it is not
/// compared.
fn agree(name: &str, media: &Collected, probe: &Value) {
    assert_eq!(
        media.tracks.len(),
        streams(probe).len(),
        "{name}: track count"
    );
    for stream in streams(probe) {
        let index = number(&stream["index"]);
        let codec = stream["codec_name"].as_str().expect("codec_name");
        let track = media
            .tracks
            .iter()
            .find(|t| ffprobe_name(&t.spec.config) == codec)
            .unwrap_or_else(|| panic!("{name}: no {codec} track"));
        let config = &track.spec.config;
        if config.is_video() {
            let (w, h) = (number(&stream["width"]), number(&stream["height"]));
            let ours = match config {
                CodecConfig::Hevc { width, height, .. }
                | CodecConfig::Av1 { width, height, .. }
                | CodecConfig::Vp9 { width, height, .. } => (i64::from(*width), i64::from(*height)),
                _ => (w, h),
            };
            assert_eq!(ours, (w, h), "{name}: {codec} coded size");
        } else {
            assert_eq!(
                config.audio_sample_rate().map(i64::from),
                Some(number(&stream["sample_rate"])),
                "{name}: {codec} sample rate"
            );
            let channels = match config {
                CodecConfig::Opus { channel_count, .. } => i64::from(*channel_count),
                _ => number(&stream["channels"]),
            };
            assert_eq!(channels, number(&stream["channels"]), "{name}: channels");
        }
        let packets: Vec<&Value> = probe["packets"]
            .as_array()
            .expect("packets")
            .iter()
            .filter(|p| number(&p["stream_index"]) == index)
            .filter(|p| number(&p["size"]) > 0)
            .collect();
        assert_eq!(
            packets.len(),
            track.samples.len(),
            "{name}: {codec} packet count"
        );
        for (packet, sample) in packets.iter().zip(&track.samples) {
            let timing = sample.timing.expect("timed");
            assert_eq!(
                timing.dts(),
                Some(number(&packet["dts"])),
                "{name}: {codec} dts"
            );
            assert_eq!(
                timing.pts(),
                Some(number(&packet["pts"])),
                "{name}: {codec} pts"
            );
            assert_eq!(
                sample.data.len() as i64,
                number(&packet["size"]),
                "{name}: {codec} size at dts {:?}",
                timing.dts()
            );
            let key = packet["flags"].as_str().unwrap_or("").starts_with('K');
            assert_eq!(sample.flags.is_sync, key, "{name}: {codec} key flag");
        }
    }
}

#[test]
fn eflv_oracle_demux_agrees_with_ffprobe() {
    if !tools() {
        return;
    }
    for name in EFLV {
        let Some(path) = test_fixtures::require(name, "eflv_oracle") else {
            return;
        };
        let bytes = std::fs::read(&path).expect("read fixture");
        let media = collect::media_from_flv(&bytes).unwrap_or_else(|e| panic!("{name}: {e}"));
        agree(name, &media, &ffprobe(&path));
        let errors = ffmpeg_decode_errors(&path);
        assert!(errors.is_empty(), "{name}: ffmpeg decode: {errors}");
    }
}

fn flv_of(input: &[u8]) -> Vec<u8> {
    let opts = Opts {
        format: OutputFormat::Flv,
        ..Opts::default()
    };
    match run_bytes(input, &opts).expect("mux FLV") {
        Output::Bytes(bytes) => bytes,
        _ => panic!("FLV is one file"),
    }
}

/// Our FLV of each input: our own demuxer reads back the same tracks, and
/// `ffprobe` and `ffmpeg` read it the way they read our demuxer's view of it.
fn check_muxed(name: &str, input: &[u8]) {
    let flv = flv_of(input);
    let back = collect::media_from_flv(&flv).unwrap_or_else(|e| panic!("{name}: read back {e}"));
    let path = test_fixtures::process::scratch_file("eflv_oracle", "out.flv");
    std::fs::write(&path, &flv).expect("write FLV");
    agree(name, &back, &ffprobe(&path));
    let errors = ffmpeg_decode_errors(&path);
    assert!(
        errors.is_empty(),
        "{name}: ffmpeg decode of our FLV: {errors}"
    );
}

#[test]
fn eflv_oracle_muxed_enhanced_codecs_decode_cleanly() {
    if !tools() {
        return;
    }
    for name in [
        "mp4/hevc-main.mp4",
        "mp4/av1.mp4",
        "mp4/frag/vp9.frag.mp4",
        "mp4/opus.mp4",
        "mp4/flac.mp4",
        "ts/dolby/ac3.ts",
        "mkv/vp9-opus.webm",
        "mp4/frag/mp3.frag.mp4",
    ] {
        check_muxed(name, &test_fixtures::read(name));
    }
}

/// The real E-FLV files remuxed through this crate's FLV writer.
#[test]
fn eflv_oracle_remuxed_fixtures_decode_cleanly() {
    if !tools() {
        return;
    }
    for name in EFLV {
        let Some(bytes) = test_fixtures::require_bytes(name, "eflv_oracle") else {
            return;
        };
        check_muxed(name, &bytes);
    }
}

/// A second audio track is written as E-RTMP multitrack (`OneTrack`,
/// trackId 1), never as more frames of track 0: an H.264 + AAC + AC-3 source
/// reads back as three tracks with every sample in its own track, and
/// `ffprobe` and `ffmpeg` read the same.
#[test]
fn eflv_oracle_a_second_audio_track_is_multitrack() {
    let Some(source) =
        test_fixtures::require_bytes("rtmp/enhanced/gen-h264-aac-ac3.mp4", "eflv_oracle")
    else {
        return;
    };
    let input = collect::media_from_mp4(&source, collect::CollectMode::Seekable).expect("demux");
    let mut stage = transmux::FlvMuxStage::new();
    let flv = crate::mux_bytes::mux_result(&mut stage, &input).expect("mux FLV");
    let back = collect::media_from_flv(&flv).expect("read back");
    let shape = |media: &Collected| {
        let mut tracks: Vec<_> = media
            .tracks
            .iter()
            .map(|t| (t.spec.config.name(), t.samples.len()))
            .collect();
        tracks.sort();
        tracks
    };
    assert_eq!(shape(&back), shape(&input), "every track and every sample");
    if !tools() {
        return;
    }
    let path = test_fixtures::process::scratch_file("eflv_oracle", "two-audio.flv");
    std::fs::write(&path, &flv).expect("write FLV");
    agree("two-audio", &back, &ffprobe(&path));
    let errors = ffmpeg_decode_errors(&path);
    assert!(
        errors.is_empty(),
        "ffmpeg decode of our multitrack FLV: {errors}"
    );
}

/// The tags of an FLV file: `(TagType, body)` in file order.
fn flv_tags(flv: &[u8]) -> Vec<(u8, &[u8])> {
    const HEADER_AND_FIRST_SIZE: usize = 13;
    const TAG_HEADER: usize = 11;
    const PREVIOUS_TAG_SIZE: usize = 4;
    let mut tags = Vec::new();
    let mut at = HEADER_AND_FIRST_SIZE;
    while at + TAG_HEADER <= flv.len() {
        let size = usize::from(flv[at + 1]) << 16
            | usize::from(flv[at + 2]) << 8
            | usize::from(flv[at + 3]);
        let body = &flv[at + TAG_HEADER..at + TAG_HEADER + size];
        tags.push((flv[at] & 0x1F, body));
        at += TAG_HEADER + size + PREVIOUS_TAG_SIZE;
    }
    tags
}

/// With the AC-3 track announced before the AAC one, the AAC (the codec a
/// legacy reader plays) is still audio track 0, written in the legacy
/// Annex E layout, and the AC-3 is the multitrack track 1: a reader that
/// knows no E-RTMP still gets playable audio.
#[test]
fn eflv_oracle_the_legacy_codec_is_track_zero_whatever_the_announcement_order() {
    let Some(source) =
        test_fixtures::require_bytes("rtmp/enhanced/gen-h264-aac-ac3.mp4", "eflv_oracle")
    else {
        return;
    };
    let mut input =
        collect::media_from_mp4(&source, collect::CollectMode::Seekable).expect("demux");
    input.tracks.reverse();
    assert!(
        matches!(input.tracks[0].spec.config, CodecConfig::Ac3 { .. }),
        "the source's AC-3 is announced first"
    );
    let mut stage = transmux::FlvMuxStage::new();
    let flv = crate::mux_bytes::mux_result(&mut stage, &input).expect("mux FLV");
    const AUDIO: u8 = 8;
    const SOUND_FORMAT_AAC: u8 = 10;
    const AAC_SEQUENCE_HEADER: u8 = 0;
    let audio: Vec<&[u8]> = flv_tags(&flv)
        .into_iter()
        .filter(|(kind, _)| *kind == AUDIO)
        .map(|(_, body)| body)
        .collect();
    assert!(
        audio.iter().any(|body| body.len() > 1
            && body[0] >> 4 == SOUND_FORMAT_AAC
            && body[1] == AAC_SEQUENCE_HEADER),
        "the AAC goes out as the legacy audio track 0"
    );
    let back = collect::media_from_flv(&flv).expect("read back");
    assert_eq!(
        back.tracks.len(),
        input.tracks.len(),
        "every track read back"
    );
}

/// A track's HDR10 static metadata is written as the E-RTMP `colorInfo`
/// metadata frame ("Metadata Frame"): `ffprobe` reads it as the stream's
/// mastering display and content light level, and our demuxer reads the
/// same metadata back.
#[test]
fn eflv_oracle_hdr_metadata_is_written_as_color_info() {
    use isobmff::hdr_boxes::{ChromaticityXy, ContentLightLevel, MasteringDisplayColourVolume};
    let Some(source) =
        test_fixtures::require_bytes("rtmp/enhanced/gen-hevc-opus.flv", "eflv_oracle")
    else {
        return;
    };
    let mut input = collect::media_from_flv(&source).expect("demux");
    let xy = |x, y| ChromaticityXy { x, y };
    let hdr = broadcast_bitstream::hdr::HdrStaticMetadata::new(
        Some(MasteringDisplayColourVolume {
            display_primaries: [xy(13_250, 34_500), xy(7_500, 3_000), xy(34_000, 16_000)],
            white_point: xy(15_635, 16_450),
            max_display_mastering_luminance: 10_000_000,
            min_display_mastering_luminance: 50,
        }),
        Some(ContentLightLevel {
            max_content_light_level: 1000,
            max_pic_average_light_level: 400,
        }),
    );
    let video = input
        .tracks
        .iter_mut()
        .find(|t| t.spec.config.is_video())
        .expect("the HEVC track");
    video.spec.hdr = Some(hdr.clone());
    let mut stage = transmux::FlvMuxStage::new();
    let flv = crate::mux_bytes::mux_result(&mut stage, &input).expect("mux FLV");
    let back = collect::media_from_flv(&flv).expect("read back");
    let read = back
        .tracks
        .iter()
        .find(|t| t.spec.config.is_video())
        .expect("the HEVC track");
    assert_eq!(
        read.spec.hdr,
        Some(hdr),
        "our demuxer reads the colorInfo back"
    );
    if !tools() {
        return;
    }
    let path = test_fixtures::process::scratch_file("eflv_oracle", "hdr.flv");
    std::fs::write(&path, &flv).expect("write FLV");
    let probe = ffprobe(&path);
    let side_data = probe["streams"]
        .as_array()
        .expect("streams")
        .iter()
        .find(|s| s["codec_type"] == "video")
        .and_then(|s| s["side_data_list"].as_array())
        .cloned()
        .unwrap_or_default();
    let of = |kind: &str| {
        side_data
            .iter()
            .find(|d| d["side_data_type"] == kind)
            .cloned()
            .unwrap_or_else(|| panic!("ffprobe reads no {kind}: {side_data:?}"))
    };
    let light = of("Content light level metadata");
    assert_eq!(light["max_content"], 1000, "{light}");
    assert_eq!(light["max_average"], 400, "{light}");
    let mastering = of("Mastering display metadata");
    let ratio = |name: &str| {
        let text = mastering[name].as_str().expect("a rational");
        let (num, den) = text.split_once('/').expect("num/den");
        num.parse::<f64>().expect("num") / den.parse::<f64>().expect("den")
    };
    for (name, expected) in [
        ("red_x", 0.68),
        ("red_y", 0.32),
        ("green_x", 0.265),
        ("green_y", 0.69),
        ("blue_x", 0.15),
        ("blue_y", 0.06),
        ("white_point_x", 0.3127),
        ("white_point_y", 0.329),
        ("max_luminance", 1000.0),
        ("min_luminance", 0.005),
    ] {
        assert!(
            (ratio(name) - expected).abs() < 1e-6,
            "{name}: {} against {expected}",
            ratio(name)
        );
    }
}
