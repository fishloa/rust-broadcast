//! Opus in ISOBMFF: the real `vp8-opus.webm` / `vp9-opus.mkv` captures muxed to
//! progressive MP4 and CMAF carry a `dOps` of `Version` 0 whose fields are the
//! `OpusHead`'s, and return to Matroska with a byte-identical `OpusHead`. The
//! mapping is Opus-in-ISOBMFF §4.3.2 (`private/specs-verified/mpeg/transmux/codec/opus-isobmff.md`,
//! the document the Opus project publishes; it is not an ISO or IETF standard) and
//! RFC 7845 §5.1 (`private/specs-verified/ietf/specs/rfc7845_ogg_opus.txt`, Standards Track).

use broadcast_core::Parse;
use isobmff::opus::{DOPS_VERSION, OpusSpecificBox};
use test_harness::collect::Collected as Media;
use test_harness::collect::{CollectMode, media_from_matroska, media_from_mp4};
use transmux::pipeline::CodecConfig;

const FIXTURES: [&str; 3] = ["mkv/vp8-opus.webm", "mkv/vp9-opus.webm", "mkv/vp9-opus.mkv"];
const OPUS_HEAD_MAGIC: &[u8] = b"OpusHead";
const MONO_OPUS_HEAD_LEN: usize = 19;
const OPUS_HEAD_VERSION_OFFSET: usize = 8;
const OPUS_HEAD_VERSION: u8 = 1;
const BOX_TYPE_LEN: usize = 4;

fn demux(path: &str) -> (Vec<u8>, Media) {
    let bytes = std::fs::read(test_fixtures::path(path)).expect("read fixture");
    let media = media_from_matroska(&bytes, CollectMode::Seekable).expect("demux fixture");
    (bytes, media)
}

fn opus_track(media: &Media) -> usize {
    media
        .tracks
        .iter()
        .position(|t| matches!(t.spec.config, CodecConfig::Opus { .. }))
        .expect("the fixture carries Opus")
}

fn opus_head_in(bytes: &[u8]) -> Vec<u8> {
    let at = bytes
        .windows(OPUS_HEAD_MAGIC.len())
        .position(|w| w == OPUS_HEAD_MAGIC)
        .expect("the file carries an OpusHead");
    bytes[at..at + MONO_OPUS_HEAD_LEN].to_vec()
}

fn dops_body(mp4: &[u8]) -> &[u8] {
    let at = mp4
        .windows(BOX_TYPE_LEN)
        .position(|w| w == b"dOps")
        .expect("the file carries a dOps");
    let size = u32::from_be_bytes(mp4[at - BOX_TYPE_LEN..at].try_into().expect("size field"));
    let body = at + BOX_TYPE_LEN;
    &mp4[body..at - BOX_TYPE_LEN + size as usize]
}

fn outputs(source: &Media) -> [(&'static str, Vec<u8>); 2] {
    [
        (
            "progressive",
            crate::progressive_support::package(source, true),
        ),
        ("cmaf", crate::cmaf::package(source).expect("cmaf")),
    ]
}

#[test]
fn webm_opus_is_written_with_a_version_0_dops_carrying_the_opus_head_fields() {
    for fixture in FIXTURES {
        let (bytes, source) = demux(fixture);
        let head = opus_head_in(&bytes);
        assert_eq!(head[OPUS_HEAD_VERSION_OFFSET], OPUS_HEAD_VERSION);
        let want = OpusSpecificBox::from_opus_head(&head).expect("the source OpusHead");
        for (label, mp4) in outputs(&source) {
            let body = dops_body(&mp4);
            assert_eq!(body[0], 0, "{fixture} {label}: dOps Version");
            let read = OpusSpecificBox::parse(body).expect("parse the written dOps");
            assert_eq!(read, want, "{fixture} {label}: dOps fields");
            assert_eq!(read.pre_skip, 312);
            assert_eq!(
                body[2..4],
                312u16.to_be_bytes(),
                "{fixture} {label}: PreSkip is big-endian"
            );
        }
    }
}

#[test]
fn webm_opus_survives_mp4_and_returns_to_matroska_byte_identical() {
    for fixture in FIXTURES {
        let (bytes, source) = demux(fixture);
        let index = opus_track(&source);
        for (label, mp4) in outputs(&source) {
            let back = media_from_mp4(&mp4, CollectMode::Seekable).expect("read back");
            let a = &source.tracks[index];
            let b = &back.tracks[opus_track(&back)];
            assert_eq!(a.spec.config, b.spec.config, "{fixture} {label}: config");
            assert_eq!(a.samples.len(), b.samples.len(), "{fixture} {label}");
            for (x, y) in a.samples.iter().zip(&b.samples) {
                assert_eq!(x.data, y.data, "{fixture} {label}: payload");
            }
            let mut stage = crate::mkv_bytes::stage(&back);
            let mkv = crate::mkv_bytes::mux_pts_ordered(&mut stage, &back);
            assert_eq!(
                opus_head_in(&mkv),
                opus_head_in(&bytes),
                "{fixture} {label}: the OpusHead returns byte for byte"
            );
        }
    }
}

#[test]
fn a_dops_with_a_non_zero_version_is_read_reported_and_written_back_as_version_0() {
    let (_, source) = demux(FIXTURES[0]);
    let mut mp4 = crate::progressive_support::package(&source, true);
    let at = mp4
        .windows(BOX_TYPE_LEN)
        .position(|w| w == b"dOps")
        .expect("dOps")
        + BOX_TYPE_LEN;
    mp4[at] = 1;
    let read = media_from_mp4(&mp4, CollectMode::Seekable).expect("a v1 dOps is still read");
    let CodecConfig::Opus { config, .. } = &read.tracks[opus_track(&read)].spec.config else {
        panic!("Opus");
    };
    assert_eq!(config.version, 1, "the version read is kept");
    assert!(
        read.damages.iter().any(|d| d.what() == "opus-dops-version"),
        "{:?}",
        read.damages
    );
    for (label, again) in outputs(&read) {
        assert_eq!(dops_body(&again)[0], DOPS_VERSION, "{label}");
    }
}

fn ffprobe(path: &std::path::Path, select: &str, entries: &str) -> Option<String> {
    use std::process::Command;
    use std::time::Duration;
    let mut cmd = Command::new(test_fixtures::process::tool("ffprobe"));
    cmd.args(["-v", "error", "-select_streams", select])
        .args(["-show_entries", entries, "-of", "csv=p=0"])
        .arg(path);
    let out = test_fixtures::process::output_bounded(&mut cmd, Duration::from_secs(30)).ok()?;
    out.status
        .success()
        .then(|| String::from_utf8_lossy(&out.stdout).into_owned())
}

#[test]
fn ffprobe_reads_the_produced_mp4s_opus_track() {
    if !test_fixtures::process::require_tool("ffprobe", "-version", "REQUIRE_FFPROBE") {
        eprintln!("SKIPPED: ffprobe not on PATH");
        return;
    }
    let dir = test_fixtures::process::scratch_dir("opus-isobmff");
    for fixture in FIXTURES {
        let (_, source) = demux(fixture);
        for (label, bytes) in outputs(&source) {
            let path = dir.join(format!(
                "opus-isobmff-{label}-{}.mp4",
                fixture.replace('/', "-")
            ));
            std::fs::write(&path, &bytes).expect("write mp4");
            let stream = ffprobe(&path, "a:0", "stream=codec_name,channels,sample_rate")
                .unwrap_or_else(|| panic!("{fixture} {label}: ffprobe refused the audio track"));
            assert_eq!(stream.trim(), "opus,48000,1", "{fixture} {label}");
            let all = ffprobe(&path, "v:0", "stream=codec_name")
                .unwrap_or_else(|| panic!("{fixture} {label}: ffprobe refused the video track"));
            assert!(!all.trim().is_empty(), "{fixture} {label}: video track");
        }
    }
}
