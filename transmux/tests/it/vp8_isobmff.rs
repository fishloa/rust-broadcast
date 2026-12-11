//! VP8 in ISOBMFF: the real `vp8-opus.webm` capture muxed to progressive MP4
//! and CMAF, read back by `Mp4Demux`, and named in a DASH manifest by the
//! `vp08` codec string of the VP Codec ISO Media File Format Binding. Vorbis
//! has no grounded ISOBMFF carriage and stays refused.

use test_harness::collect::Collected as Media;
use test_harness::collect::{CollectMode, media_from_matroska, media_from_mp4};
use transmux::dash::DashPackager;
use transmux::pipeline::CodecConfig;

const VP8_FIXTURE: &str = "mkv/vp8-opus.webm";
const VORBIS_FIXTURE: &str = "mkv/vorbis.webm";
const VP8_TRACK: usize = 0;
const VP08_CODEC_STRING: &str = "vp08.00.00.08";
const VP8_SHOW_FRAME_BIT: u8 = 0x10;

fn webm(path: &str) -> Media {
    let bytes = std::fs::read(test_fixtures::path(path)).expect("read webm fixture");
    media_from_matroska(&bytes, CollectMode::Seekable).expect("demux webm")
}

fn assert_same_track(source: &Media, back: &Media, index: usize, label: &str) {
    let (a, b) = (&source.tracks[index], &back.tracks[index]);
    assert_eq!(a.spec.config, b.spec.config, "{label}: codec configuration");
    assert_eq!(a.spec.timescale, b.spec.timescale, "{label}: timescale");
    assert_eq!(a.samples.len(), b.samples.len(), "{label}: sample count");
    for (i, (x, y)) in a.samples.iter().zip(&b.samples).enumerate() {
        assert_eq!(x.data, y.data, "{label}: sample {i} payload");
        assert_eq!(x.flags.is_sync, y.flags.is_sync, "{label}: sample {i} sync");
        assert_eq!(x.timing, y.timing, "{label}: sample {i} timing");
    }
}

#[test]
fn the_fixture_has_no_hidden_altref_frames() {
    let m = webm(VP8_FIXTURE);
    assert!(
        m.tracks[VP8_TRACK]
            .samples
            .iter()
            .all(|s| s.data[0] & VP8_SHOW_FRAME_BIT != 0),
        "the binding cannot carry VP8 altref frames; the fixture must have none"
    );
}

#[test]
fn webm_vp8_survives_progressive_mp4() {
    let source = webm(VP8_FIXTURE);
    let bytes = crate::progressive_support::package(&source, true);
    let back = media_from_mp4(&bytes, CollectMode::Seekable).expect("read back mp4");
    assert_eq!(back.tracks.len(), source.tracks.len());
    assert_same_track(&source, &back, VP8_TRACK, "progressive video");
    assert!(matches!(
        back.tracks[VP8_TRACK].spec.config,
        CodecConfig::Vp8 {
            width: 320,
            height: 240,
            ..
        }
    ));
}

#[test]
fn webm_vp8_survives_cmaf() {
    let source = webm(VP8_FIXTURE);
    let bytes = crate::cmaf::package(&source).expect("cmaf");
    let back = media_from_mp4(&bytes, CollectMode::Seekable).expect("read back cmaf");
    assert_same_track(&source, &back, VP8_TRACK, "cmaf video");
}

#[test]
fn mp4_vp8_returns_to_matroska() {
    let source = webm(VP8_FIXTURE);
    let mp4 = crate::progressive_support::package(&source, true);
    let from_mp4 = media_from_mp4(&mp4, CollectMode::Seekable).expect("read back mp4");
    let mut stage = crate::mkv_bytes::stage(&from_mp4);
    let mkv = crate::mkv_bytes::mux_pts_ordered(&mut stage, &from_mp4);
    let again = media_from_matroska(&mkv, CollectMode::Seekable).expect("demux remuxed mkv");
    assert_eq!(
        again.tracks[VP8_TRACK].spec.config,
        source.tracks[VP8_TRACK].spec.config
    );
    assert_eq!(
        again.tracks[VP8_TRACK].samples.len(),
        source.tracks[VP8_TRACK].samples.len()
    );
}

#[test]
fn dash_manifest_names_the_vp08_codec() {
    let source = webm(VP8_FIXTURE);
    let mpd = crate::packagers::dash(
        &DashPackager::new(core::time::Duration::from_secs(2)),
        &source,
    )
    .expect("mpd");
    assert!(
        mpd.contains(&format!("codecs=\"{VP08_CODEC_STRING}\"")),
        "{mpd}"
    );
}

#[test]
fn vorbis_stays_refused_with_a_typed_error() {
    let source = webm(VORBIS_FIXTURE);
    assert!(matches!(
        crate::cmaf::package(&source),
        Err(transmux::Error::UnsupportedCodec {
            codec: "Vorbis",
            ..
        })
    ));
    assert!(matches!(
        test_harness::collect::plan_from_media(&source),
        Err(transmux::Error::UnsupportedCodec {
            codec: "Vorbis",
            ..
        })
    ));
}

fn ffprobe_video(path: &std::path::Path, entries: &str) -> Option<String> {
    ffprobe_stream(path, "v:0", entries)
}

fn ffprobe_stream(path: &std::path::Path, select: &str, entries: &str) -> Option<String> {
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
fn ffprobe_reads_the_produced_mp4s_vp8_track() {
    if !test_fixtures::process::require_tool("ffprobe", "-version", "REQUIRE_FFPROBE") {
        eprintln!("SKIPPED: ffprobe not on PATH");
        return;
    }
    let source = webm(VP8_FIXTURE);
    let dir = test_fixtures::process::scratch_dir("vp8-isobmff");
    for (label, bytes) in [
        (
            "progressive",
            crate::progressive_support::package(&source, true),
        ),
        ("cmaf", crate::cmaf::package(&source).expect("cmaf")),
    ] {
        let path = dir.join(format!("vp8-isobmff-{label}.mp4"));
        std::fs::write(&path, &bytes).expect("write mp4");
        let stream = ffprobe_video(&path, "stream=codec_name,width,height").expect("probe stream");
        assert_eq!(stream.trim(), "vp8,320,240", "{label}");
        let packets = ffprobe_video(&path, "packet=size,flags").expect("probe packets");
        let want: Vec<String> = source.tracks[VP8_TRACK]
            .samples
            .iter()
            .map(|s| {
                format!(
                    "{},{}",
                    s.data.len(),
                    if s.flags.is_sync { "K__" } else { "___" }
                )
            })
            .collect();
        let got: Vec<&str> = packets.lines().map(str::trim).collect();
        assert_eq!(got, want, "{label}: ffprobe packet sizes and key flags");
        let audio = ffprobe_stream(&path, "a:0", "stream=codec_name,sample_rate,channels")
            .expect("probe the audio stream");
        assert_eq!(audio.trim(), "opus,48000,1", "{label}: audio track");
    }
}

#[test]
fn carriages_without_a_vp8_mapping_refuse_with_a_typed_error_and_flv_carries_it() {
    let source = webm(VP8_FIXTURE);
    let video_only = Media::new(
        vec![source.tracks[VP8_TRACK].clone()],
        source.movie_timescale,
    );
    assert!(
        crate::ts_mux_stage::try_mux_with(&video_only, None).is_err(),
        "TS has no registered VP8 stream_type"
    );
    let mut flv = transmux::FlvMuxStage::new();
    let flv = crate::mux_bytes::mux_result(&mut flv, &video_only)
        .expect("E-RTMP v2 carries VP8 as the vp08 FourCC");
    let back = test_harness::collect::media_from_flv(&flv).expect("read the FLV back");
    assert!(
        matches!(
            back.tracks[0].spec.config,
            transmux::CodecConfig::Vp8 { .. }
        ),
        "VP8 reads back as VP8"
    );
    assert_eq!(
        back.tracks[0].samples.len(),
        video_only.tracks[0].samples.len()
    );
    let smooth = crate::packagers::smooth(&transmux::SmoothPackager, &video_only);
    assert!(
        matches!(
            smooth,
            Err(transmux::Error::UnsupportedSmoothCodec { codec: "VP8", .. })
        ),
        "{smooth:?}"
    );
}
