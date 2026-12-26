//! AV1 HDR10 static metadata through the container layer: the SVT-AV1 stream
//! `fixtures/video/av1-hdr10/svtav1-hdr10-64x64` (see its PROVENANCE.md)
//! carries the mastering display and content light level metadata OBUs, and an
//! MP4 written from an AV1 track that has them keeps the `mdcv`/`clli` boxes.
//!
//! The fixture was made by the SVT-AV1 encoder through ffmpeg, and
//! `ffprobe -v error -show_frames -select_streams v -show_entries
//! frame=side_data_list fixtures/video/av1-hdr10/svtav1-hdr10-64x64.mp4`
//! reports the AV1 cell (0.16 fixed point) red 44564/20972, green
//! 17367/45220, blue 9830/3932, white point 20493/21561 (all /65536),
//! min_luminance 2/16384, max_luminance 256000/256, max_content 1000 and
//! max_average 400. In `mdcv` units (0.00002 chromaticity, 0.0001 cd/m2; H.265
//! D.3.28) those are green (13250, 34500), blue (7500, 3000), red (34000,
//! 16000), white point (15635, 16450), max 10 000 000, min 1, and `clli`
//! 1000/400.
#![cfg(feature = "std")]

use broadcast_core::Parse;
use isobmff::ChromaticityXy;
use test_harness::collect::CollectMode;
use transmux::build_init_segment;
use transmux::ir::{CodecConfig, TrackSpec};

use test_harness::values::timescale;

const TOOL_DEADLINE: core::time::Duration = core::time::Duration::from_secs(60);

const IVF: &str = "video/av1-hdr10/svtav1-hdr10-64x64.ivf";
const MP4: &str = "video/av1-hdr10/svtav1-hdr10-64x64.mp4";

const MDCV: [u8; 4] = *b"mdcv";
const CLLI: [u8; 4] = *b"clli";

fn av1_track_from_mp4(bytes: &[u8]) -> TrackSpec {
    let media = test_harness::collect::media_from_mp4(bytes, CollectMode::Seekable).expect("demux");
    media
        .tracks
        .iter()
        .find(|t| matches!(t.spec.config, CodecConfig::Av1 { .. }))
        .expect("an AV1 track")
        .spec
        .clone()
}

fn assert_ffprobe_hdr10(hdr: &broadcast_bitstream::HdrStaticMetadata) {
    let m = hdr.mastering_display().expect("mastering display");
    let xy = |x, y| ChromaticityXy { x, y };
    assert_eq!(
        m.display_primaries,
        [xy(13250, 34500), xy(7500, 3000), xy(34000, 16000)],
        "green, blue, red"
    );
    assert_eq!(m.white_point, xy(15635, 16450));
    assert_eq!(m.max_display_mastering_luminance, 10_000_000);
    assert_eq!(m.min_display_mastering_luminance, 1);
    let c = hdr.content_light_level().expect("content light level");
    assert_eq!(c.max_content_light_level, 1000);
    assert_eq!(c.max_pic_average_light_level, 400);
}

#[test]
fn the_svt_av1_mp4_track_states_the_ffprobe_hdr10_metadata() {
    let Some(bytes) = test_fixtures::require_bytes(MP4, "av1_hdr10") else {
        return;
    };
    let spec = av1_track_from_mp4(&bytes);
    let hdr = spec
        .hdr
        .expect("HDR10 static metadata from the metadata OBUs");
    assert_ffprobe_hdr10(&hdr);
    assert!(!spec.hdr10plus, "no HDR10+ in this stream");
}

#[test]
fn the_init_segment_carries_the_mdcv_and_clli_boxes() {
    let Some(bytes) = test_fixtures::require_bytes(MP4, "av1_hdr10") else {
        return;
    };
    let spec = av1_track_from_mp4(&bytes);
    let init = build_init_segment(&[spec], timescale(1000)).expect("init");
    let mdcv = init
        .windows(4)
        .position(|w| w == MDCV)
        .expect("mdcv box in the init segment");
    let clli = init
        .windows(4)
        .position(|w| w == CLLI)
        .expect("clli box in the init segment");
    assert!(mdcv < clli, "mdcv then clli");
    let m = isobmff::hdr_boxes::MasteringDisplayColourVolume::parse(&init[mdcv + 4..mdcv + 4 + 24])
        .expect("mdcv body");
    assert_eq!(
        m.display_primaries,
        [
            ChromaticityXy { x: 13250, y: 34500 },
            ChromaticityXy { x: 7500, y: 3000 },
            ChromaticityXy { x: 34000, y: 16000 },
        ]
    );
    let c = isobmff::hdr_boxes::ContentLightLevel::parse(&init[clli + 4..clli + 4 + 4])
        .expect("clli body");
    assert_eq!(c.max_content_light_level, 1000);
    assert_eq!(c.max_pic_average_light_level, 400);
}

#[test]
fn the_ivf_source_states_the_same_metadata() {
    let Some(ivf) = test_fixtures::require_bytes(IVF, "av1_hdr10") else {
        return;
    };
    let len = u32::from_le_bytes(ivf[32..36].try_into().unwrap()) as usize;
    let frame = &ivf[44..44 + len];
    let mut hdr = broadcast_bitstream::HdrStaticMetadata::default();
    hdr.absorb_av1_obus(frame, &mut broadcast_bitstream::Findings::new());
    assert_ffprobe_hdr10(&hdr);
}

#[test]
fn a_muxed_cmaf_keeps_the_hdr_boxes_and_the_track_metadata() {
    let Some(bytes) = test_fixtures::require_bytes(MP4, "av1_hdr10") else {
        return;
    };
    let media =
        test_harness::collect::media_from_mp4(&bytes, CollectMode::Seekable).expect("demux");
    let out = crate::cmaf::package(&media).expect("cmaf");
    let back = test_harness::collect::media_from_mp4(&out, CollectMode::Seekable).expect("back");
    let spec = back
        .tracks
        .iter()
        .find(|t| matches!(t.spec.config, CodecConfig::Av1 { .. }))
        .expect("AV1 track")
        .spec
        .clone();
    assert_ffprobe_hdr10(
        &spec
            .hdr
            .expect("HDR10 static metadata after the round trip"),
    );
}

/// `ffprobe` reads the `mdcv` / `clli` boxes of the MP4 the muxer wrote from
/// the AV1 HDR10 source: the same mastering display and content light level
/// the `ffprobe` command in the module doc reports on the source file.
#[test]
fn ffprobe_reads_the_mdcv_and_clli_of_the_mp4_the_muxer_writes() {
    let Some(bytes) = test_fixtures::require_bytes(MP4, "av1_hdr10") else {
        return;
    };
    let media =
        test_harness::collect::media_from_mp4(&bytes, CollectMode::Seekable).expect("demux");
    let out = crate::cmaf::package(&media).expect("cmaf");
    let dir = test_fixtures::process::scratch_dir("av1-hdr10-mp4");
    let file = dir.join("out.mp4");
    std::fs::write(&file, out).unwrap();
    let mut cmd = std::process::Command::new(test_fixtures::process::tool("ffprobe"));
    cmd.args([
        "-v",
        "error",
        "-show_frames",
        "-select_streams",
        "v",
        "-show_entries",
        "frame=side_data_list",
    ])
    .arg(&file);
    let Ok(out) = test_fixtures::process::output_bounded(&mut cmd, TOOL_DEADLINE) else {
        eprintln!("SKIP ffprobe_reads_the_mdcv_and_clli: ffprobe not usable");
        return;
    };
    assert!(out.status.success(), "ffprobe failed: {:?}", out);
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(
        text.contains("side_data_type=Mastering display metadata"),
        "{text}"
    );
    assert!(
        text.contains("side_data_type=Content light level metadata"),
        "{text}"
    );
    assert!(text.contains("red_x=44564/65536"), "{text}");
    assert!(text.contains("green_x=17367/65536"), "{text}");
    assert!(text.contains("blue_x=9830/65536"), "{text}");
    assert!(text.contains("white_point_x=20493/65536"), "{text}");
    assert!(text.contains("max_luminance=256000/256"), "{text}");
    assert!(text.contains("min_luminance=2/16384"), "{text}");
    assert!(text.contains("max_content=1000"), "{text}");
    assert!(text.contains("max_average=400"), "{text}");
    let _ = TOOL_DEADLINE;
}

/// The AV1 sequence header's colour description reaches the track's display
/// geometry: `ffprobe -v error -show_entries
/// stream=color_primaries,color_transfer,color_space
/// fixtures/video/av1-hdr10/svtav1-hdr10-64x64.mp4` reports `bt2020`,
/// `smpte2084`, `bt2020nc` (ITU-T H.273 codes 9, 16, 9).
#[test]
fn the_sequence_header_colour_reaches_the_display_geometry() {
    let Some(bytes) = test_fixtures::require_bytes(MP4, "av1_hdr10") else {
        return;
    };
    let spec = av1_track_from_mp4(&bytes);
    let colour = spec
        .display
        .expect("display geometry")
        .video_signal
        .expect("video signal")
        .colour()
        .expect("colour description");
    assert_eq!(colour.primaries().code(), 9, "BT.2020");
    assert_eq!(colour.transfer().code(), 16, "PQ");
    assert_eq!(colour.matrix().code(), 9, "BT.2020 non-constant");
}

/// The DASH-IF `SupplementalProperty` for HDR10+ rides on an AV1 track the
/// same way as on an H.265 track: when the track's `hdr10plus` is set (no
/// AV1 stream with HDR10+ is held, so the flag is set on the fixture's track
/// spec here) the MPD carries the `SMPTE2094-40` descriptor and without it
/// carries none.
#[test]
fn the_dash_mpd_announces_av1_hdr10plus_like_h265() {
    let Some(bytes) = test_fixtures::require_bytes(MP4, "av1_hdr10") else {
        return;
    };
    let mut media =
        test_harness::collect::media_from_mp4(&bytes, CollectMode::Seekable).expect("demux");
    let mut packager = transmux::DashPackager::new(core::time::Duration::from_secs(2));
    let plain = crate::packagers::dash(&packager, &media).expect("dash");
    assert!(!plain.contains("SMPTE2094-40"), "{plain}");
    for track in &mut media.tracks {
        if matches!(track.spec.config, CodecConfig::Av1 { .. }) {
            track.spec.hdr10plus = true;
        }
    }
    packager.profiles =
        "urn:mpeg:dash:profile:isoff-live:2011,urn:dvb:dash:profile:dvb-dash:2014".into();
    let text = crate::packagers::dash(&packager, &media).expect("dash");
    assert!(
        text.contains("http://dashif.org/metadata/hdr"),
        "DASH-IF HDR metadata property: {text}"
    );
    assert!(text.contains("SMPTE2094-40"), "{text}");
}
