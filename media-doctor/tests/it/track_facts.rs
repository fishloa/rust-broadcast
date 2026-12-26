//! `TrackFactsCheck`: the header facts a track states, as `Info` findings,
//! on real captures.
//!
//! Every expected value comes from an independent tool:
//!
//! - HDR10 static metadata: `ffprobe -v error -show_frames -select_streams v
//!   -show_entries frame=side_data_list -of default=nw=1
//!   private/fixtures/video/hdr10/meridian-hdr10-60f.ts` reads the mastering
//!   display as red (34000, 16000), green (13250, 34500), blue (7500, 3000),
//!   white point (15635, 16450), min_luminance 1 and max_luminance 10000000
//!   (in the `mdcv` units) and Content light level metadata maxCLL 1000 and
//!   maxFALL 400.
//! - HDR10+ presence: `ffprobe ... -show_frames private/fixtures/video/
//!   hdr10plus/tos-256x144-hdr10plus.ts` reads the
//!   `HDR Dynamic Metadata SMPTE2094-40 (HDR10+)` side data on the frames.
//! - HLG: `ffprobe -v error -select_streams v -show_entries
//!   stream=color_transfer -of csv=p=0 private/fixtures/video/hlg/
//!   sollevante-hlg-derived-1080p24-10s.ts` reports `arib-std-b67`
//!   (transfer_characteristics 18).
//! - Profile and level: `ffprobe -v error -select_streams v:0 -show_entries
//!   stream=profile,level -of csv=p=0` reads `Main,13` on
//!   `fixtures/ts/h264-aac.ts` and `Main 10,153` on
//!   `private/fixtures/video/hdr10/meridian-hdr10-60f.ts`.
//! - Field order: `ffprobe ... -show_entries stream=field_order -of csv=p=0
//!   private/fixtures/ts/melodie-anamorphic-sar-64-45-zenith-tv.ts` reads `tt`
//!   (top field first), and the H.264 picture timing SEI of that stream reads
//!   `pic_struct` 1 (`ffmpeg -i ... -c copy -bsf:v trace_headers -f null -`).
//! - Time code: `ffmpeg -i private/fixtures/ts/tf1-data-pid-pts0-head-2-mb-
//!   zenith-tv.ts -c copy -bsf:v trace_headers -f null -` reads the first
//!   picture timing clock timestamp as `ct_type` 1, `n_frames` 10,
//!   `seconds_value` 29, `minutes_value` 23, `hours_value` 12 and
//!   `time_offset` 0.
//! - AC-3 dialogue level: `mediainfo private/fixtures/ts/tf1-data-pid-pts0-
//!   head-2-mb-zenith-tv.ts` reads `Dialog Normalization : -24 dB` on its
//!   E-AC-3 streams.
//! - HRD bit rate and buffer size: `ffmpeg ... -bsf:v trace_headers` on
//!   `private/fixtures/ts/melodie-anamorphic-sar-64-45-zenith-tv.ts` reads
//!   `bit_rate_value_minus1` 24999 with `bit_rate_scale` 0 and
//!   `cpb_size_value_minus1` 49999 with `cpb_size_scale` 0 and `cbr_flag` 1
//!   (H.264 E-81/E-82: 1 600 000 bit/s and 800 000 bits), and on
//!   `private/fixtures/video/hdr10plus/tos-256x144-hdr10plus.ts` reads both
//!   `78124` with scales 5 and 7 (H.265 E-87/E-88: 160 000 000 bit/s and
//!   160 000 000 bits, cbr 0).

use media_doctor::{Diagnostic, Report, Severity, TrackFactsCheck};

fn facts(rel: &str) -> Option<Vec<(String, String)>> {
    let bytes = test_fixtures::require_bytes(rel, "track_facts")?;
    let mut report = Report::with_cap(1_000);
    TrackFactsCheck::new(test_harness::collect::ts_limits()).run(&bytes, &mut report);
    Some(
        report
            .findings()
            .iter()
            .filter(|f| f.severity == Severity::Info)
            .map(|f| (f.rule_id.clone(), f.message.clone()))
            .collect(),
    )
}

fn has(found: &[(String, String)], rule: &str, needle: &str) -> bool {
    found.iter().any(|(r, m)| r == rule && m.contains(needle))
}

#[test]
fn hdr10_static_metadata_is_reported_from_the_capture() {
    let Some(found) = facts("video/hdr10/meridian-hdr10-60f.ts") else {
        return;
    };
    assert!(
        has(
            &found,
            "hdr10-static-metadata",
            "HDR10: mastered for 0.0001 to 1000 cd/m², primaries P3-D65, white point 0.3127, 0.3290; brightest pixel 1000, brightest frame average 400 cd/m²"
        ),
        "{found:?}"
    );
}

#[test]
fn hdr10plus_presence_is_reported_from_the_capture() {
    let Some(found) = facts("video/hdr10plus/tos-256x144-hdr10plus.ts") else {
        return;
    };
    assert!(has(&found, "hdr10-plus", "HDR10+"), "{found:?}");
    let Some(clean) = facts("video/hdr10/meridian-hdr10-60f.ts") else {
        return;
    };
    assert!(
        !clean.iter().any(|(r, _)| r == "hdr10-plus"),
        "an HDR10-only stream states no HDR10+: {clean:?}"
    );
}

#[test]
fn hlg_is_reported_from_the_capture() {
    let Some(found) = facts("video/hlg/sollevante-hlg-derived-1080p24-10s.ts") else {
        return;
    };
    assert!(has(&found, "hdr-hlg", "HLG"), "{found:?}");
}

#[test]
fn profile_and_level_are_reported_from_the_captures() {
    let Some(h264) = facts("ts/h264-aac.ts") else {
        return;
    };
    assert!(
        has(
            &h264,
            "video-profile-level",
            "H.264 Main profile, level 1.3"
        ),
        "{h264:?}"
    );
    let Some(hevc) = facts("video/hdr10/meridian-hdr10-60f.ts") else {
        return;
    };
    assert!(
        has(
            &hevc,
            "video-profile-level",
            "H.265 Main 10 profile, Main tier, level 5.1"
        ),
        "{hevc:?}"
    );
}

#[test]
fn field_order_is_reported_from_the_capture() {
    let Some(found) = facts("ts/melodie-anamorphic-sar-64-45-zenith-tv.ts") else {
        return;
    };
    assert!(
        has(&found, "video-field-order", "interlaced, top field first"),
        "{found:?}"
    );
    let Some(progressive) = facts("ts/h264-aac.ts") else {
        return;
    };
    assert!(
        !progressive.iter().any(|(r, _)| r == "video-field-order"),
        "a progressive stream with no picture timing states no field order: {progressive:?}"
    );
}

#[test]
fn the_h264_time_code_is_reported_from_the_capture() {
    let Some(found) = facts("ts/tf1-data-pid-pts0-head-2-mb-zenith-tv.ts") else {
        return;
    };
    assert!(
        has(&found, "time-code", "time code 12:23:29:10"),
        "{found:?}"
    );
}

#[test]
fn ac3_dialogue_level_is_reported_from_the_capture() {
    let Some(found) = facts("ts/tf1-data-pid-pts0-head-2-mb-zenith-tv.ts") else {
        return;
    };
    assert!(
        has(&found, "ac3-dialogue-level", "dialogue level -24 dB"),
        "{found:?}"
    );
    let Some(clean) = facts("ts/h264-aac.ts") else {
        return;
    };
    assert!(
        !clean.iter().any(|(r, _)| r == "ac3-dialogue-level"),
        "an AAC-only stream states no dialogue level: {clean:?}"
    );
}

#[test]
fn the_hrd_bit_rate_and_buffer_size_are_reported_from_the_captures() {
    let Some(h264) = facts("ts/melodie-anamorphic-sar-64-45-zenith-tv.ts") else {
        return;
    };
    assert!(
        has(
            &h264,
            "video-hrd",
            "stated bit rate 1.6 Mbit/s, buffer 0.1 MB (NAL HRD)"
        ),
        "{h264:?}"
    );
    let Some(hevc) = facts("video/hdr10plus/tos-256x144-hdr10plus.ts") else {
        return;
    };
    assert!(
        has(
            &hevc,
            "video-hrd",
            "stated bit rate 160.0 Mbit/s, buffer 20.0 MB (NAL HRD)"
        ),
        "{hevc:?}"
    );
}

#[test]
fn a_stream_that_states_none_of_these_reports_none() {
    let Some(found) = facts("ts/h264-aac.ts") else {
        return;
    };
    let rules: Vec<&str> = found.iter().map(|(r, _)| r.as_str()).collect();
    assert_eq!(rules, ["video-profile-level"], "{found:?}");
}

/// An AV1 MP4 (SVT-AV1; `ffprobe -show_frames -show_entries
/// frame=side_data_list fixtures/video/av1-hdr10/svtav1-hdr10-64x64.mp4`
/// reads red 44564/65536, green 17367/65536, blue 9830/65536, white point
/// 20493/65536, max luminance 256000/256, min 2/16384, max_content 1000 and
/// max_average 400, i.e. in `mdcv` units G(13250,34500) B(7500,3000)
/// R(34000,16000) WP(15635,16450) L(10000000,1) and 1000/400) states the
/// same HDR10 metadata through the MP4 check.
#[test]
fn an_av1_mp4_states_the_ffprobe_hdr10_metadata() {
    let Some(path) =
        test_fixtures::require("video/av1-hdr10/svtav1-hdr10-64x64.mp4", "track_facts")
    else {
        return;
    };
    let mut file = std::fs::File::open(&path).expect("open fixture");
    let len = file.metadata().expect("metadata").len();
    let mut report = Report::with_cap(1_000);
    media_doctor::check_mp4_file(
        &mut file,
        len,
        &mut report,
        test_harness::isobmff_limits(),
        &test_harness::limits::vp9(),
    )
    .expect("check");
    assert!(
        report.findings().iter().any(|f| {
            f.severity == Severity::Info
                && f.rule_id == "hdr10-static-metadata"
                && f.message
                    == "HDR10: mastered for 0.0001 to 1000 cd/m², primaries P3-D65, white point 0.3127, 0.3290; brightest pixel 1000, brightest frame average 400 cd/m²"
        }),
        "{:?}",
        report.findings()
    );
}

/// The typed fields travel with the finding: the mastering display is the
/// P3-D65 gamut with its numbers in `mdcv` units converted (`ffprobe` reads
/// green 13250/50000, 34500/50000, blue 7500/50000, 3000/50000, red
/// 34000/50000, 16000/50000, white point 15635/50000, 16450/50000, min
/// luminance 1/10000 and max luminance 10000000/10000 on the capture).
#[test]
fn the_hdr10_fact_carries_the_typed_fields() {
    use media_doctor::TrackFactValue;
    let Some(bytes) =
        test_fixtures::require_bytes("video/hdr10/meridian-hdr10-60f.ts", "track_facts")
    else {
        return;
    };
    let mut report = Report::with_cap(1_000);
    TrackFactsCheck::new(test_harness::collect::ts_limits()).run(&bytes, &mut report);
    let fact = report
        .track_facts()
        .iter()
        .find(|f| f.rule_id == "hdr10-static-metadata")
        .expect("a typed HDR10 fact");
    let TrackFactValue::Hdr10(hdr) = &fact.value else {
        panic!("an hdr10 fact: {:?}", fact.value);
    };
    let m = hdr.mastering_display.as_ref().expect("mastering display");
    assert_eq!(m.gamut.as_deref(), Some("P3-D65"));
    assert_eq!((m.red_x, m.red_y), (0.68, 0.32));
    assert_eq!((m.green_x, m.green_y), (0.265, 0.69));
    assert_eq!((m.blue_x, m.blue_y), (0.15, 0.06));
    assert_eq!((m.white_point_x, m.white_point_y), (0.3127, 0.329));
    assert_eq!(m.min_luminance_cd_m2, 0.0001);
    assert_eq!(m.max_luminance_cd_m2, 1000.0);
    let c = hdr
        .content_light_level
        .as_ref()
        .expect("content light level");
    assert_eq!(c.max_content_light_level_cd_m2, 1000);
    assert_eq!(c.max_pic_average_light_level_cd_m2, 400);
    #[cfg(feature = "serde")]
    {
        // The report serializes with the facts and reads back the same.
        let json = serde_json::to_string(&report).expect("serialize");
        let back: Report = serde_json::from_str(&json).expect("deserialize");
        assert_eq!(back, report);
        // A report without facts keeps its old JSON shape.
        let plain = Report::with_cap(10);
        let json = serde_json::to_string(&plain).expect("serialize");
        assert!(!json.contains("facts"), "{json}");
    }
}
