//! `media-doctor check` prints the track facts a stream states, in the text
//! report and in `--json`, on real captures.
//!
//! Expected values come from the tools named in `track_facts.rs`: `ffprobe`
//! (HDR10 side data, profile/level, field order, colour transfer), `ffmpeg`'s
//! `trace_headers` (H.264 picture timing clock timestamp, HRD) and `mediainfo`
//! (AC-3 dialogue level). The JSON report carries the same facts as typed
//! fields under `facts`.

use std::path::Path;
use std::process::Command;

fn run(args: &[&str]) -> (Option<i32>, String, String) {
    let exe = env!("CARGO_BIN_EXE_media-doctor");
    assert!(Path::new(exe).exists(), "cargo must build the binary");
    let out = Command::new(exe)
        .args(args)
        .output()
        .expect("media-doctor binary must run");
    (
        out.status.code(),
        String::from_utf8_lossy(&out.stdout).into_owned(),
        String::from_utf8_lossy(&out.stderr).into_owned(),
    )
}

fn fixture(rel: &str) -> Option<String> {
    let path = test_fixtures::require(rel, "cli_track_facts")?;
    Some(path.display().to_string())
}

#[test]
fn the_text_report_prints_the_track_facts_of_a_capture() {
    let Some(input) = fixture("video/hdr10plus/tos-256x144-hdr10plus.ts") else {
        return;
    };
    let (_, text, stderr) = run(&["check", "--input", &input]);
    assert!(stderr.is_empty(), "{stderr}");
    assert!(
        text.contains(
            "[info] [hdr10-static-metadata] packet=0 pid=0x0100 HDR10: mastered for 0.0001 to 1000 cd/m², primaries BT.2020, white point 0.3127, 0.3290; brightest pixel 1000, brightest frame average 400 cd/m²"
        ),
        "{text}"
    );
    assert!(
        text.contains("[info] [hdr10-plus] packet=0 pid=0x0100 HDR10+"),
        "{text}"
    );
    assert!(
        text.contains(
            "[info] [video-profile-level] packet=0 pid=0x0100 H.265 Main 10 profile, High tier, level 5.1"
        ),
        "{text}"
    );
    assert!(
        text.contains(
            "[info] [video-hrd] packet=0 pid=0x0100 stated bit rate 160.0 Mbit/s, buffer 20.0 MB (NAL HRD)"
        ),
        "{text}"
    );
}

#[test]
fn the_json_report_carries_the_track_facts() {
    let Some(input) = fixture("ts/tf1-data-pid-pts0-head-2-mb-zenith-tv.ts") else {
        return;
    };
    let (_, text, _) = run(&["check", "--input", &input, "--json"]);
    let value: serde_json::Value = serde_json::from_str(&text).expect("stdout must be JSON");
    let findings = value["findings"].as_array().expect("findings array");
    let has = |rule: &str, needle: &str| {
        findings
            .iter()
            .any(|f| f["rule_id"] == rule && f["severity"] == "Info" && f["message"] == needle)
    };
    assert!(has("time-code", "time code 12:23:29:10"), "{text}");
    assert!(has("ac3-dialogue-level", "dialogue level -24 dB"), "{text}");
    assert!(
        has("video-profile-level", "H.264 High profile, level 4.0"),
        "{text}"
    );
    assert!(
        has("video-field-order", "interlaced, top field first"),
        "{text}"
    );
    let facts = value["facts"].as_array().expect("facts array");
    let fact = |rule: &str, kind: &str| -> Option<&serde_json::Value> {
        facts.iter().find(|f| {
            f["rule_id"] == rule && f["value"]["kind"] == kind && f["location"]["pid"] == 0x0078
        })
    };
    let tc = fact("time-code", "time_code").expect("typed time code");
    assert_eq!(tc["value"]["hours"], serde_json::json!(12));
    assert_eq!(tc["value"]["minutes"], serde_json::json!(23));
    assert_eq!(tc["value"]["seconds"], serde_json::json!(29));
    assert_eq!(tc["value"]["frames"], serde_json::json!(10));
    assert_eq!(tc["value"]["drop_frame"], serde_json::json!(false));
    let level = fact("video-profile-level", "profile_level").expect("typed profile level");
    assert_eq!(level["value"]["codec"], "H.264");
    assert_eq!(level["value"]["profile"], "High");
    assert_eq!(level["value"]["profile_idc"], serde_json::json!(100));
    assert_eq!(level["value"]["level"], "4.0");
    assert_eq!(level["value"]["level_idc"], serde_json::json!(40));
    let order = fact("video-field-order", "field_order").expect("typed field order");
    assert_eq!(order["value"]["scan"], "interlaced");
    assert_eq!(order["value"]["field_order"], "top field first");
    let dialogue = facts
        .iter()
        .find(|f| {
            f["rule_id"] == "ac3-dialogue-level"
                && f["location"]["pid"] == 0x0082
                && f["value"]["kind"] == "dialogue_level"
        })
        .expect("typed dialogue level");
    assert_eq!(dialogue["value"]["codec"], "E-AC-3");
    assert_eq!(
        dialogue["value"]["dialogue_level_db"],
        serde_json::json!(-24)
    );
}

#[test]
fn the_json_report_carries_hdr_and_hrd_as_typed_fields() {
    let Some(input) = fixture("video/hdr10plus/tos-256x144-hdr10plus.ts") else {
        return;
    };
    let (_, text, _) = run(&["check", "--input", &input, "--json"]);
    let value: serde_json::Value = serde_json::from_str(&text).expect("stdout must be JSON");
    let facts = value["facts"].as_array().expect("facts array");
    let hdr = facts
        .iter()
        .find(|f| f["value"]["kind"] == "hdr10")
        .expect("typed HDR10");
    let m = &hdr["value"]["mastering_display"];
    assert_eq!(m["gamut"], "BT.2020");
    assert_eq!(m["red_x"], serde_json::json!(0.708));
    assert_eq!(m["green_y"], serde_json::json!(0.797));
    assert_eq!(m["white_point_x"], serde_json::json!(0.3127));
    assert_eq!(m["min_luminance_cd_m2"], serde_json::json!(0.0001));
    assert_eq!(m["max_luminance_cd_m2"], serde_json::json!(1000.0));
    let c = &hdr["value"]["content_light_level"];
    assert_eq!(c["max_content_light_level_cd_m2"], serde_json::json!(1000));
    assert_eq!(
        c["max_pic_average_light_level_cd_m2"],
        serde_json::json!(400)
    );
    assert!(facts.iter().any(|f| f["value"]["kind"] == "hdr10_plus"));
    let hrd = facts
        .iter()
        .find(|f| f["value"]["kind"] == "hrd")
        .expect("typed HRD");
    assert_eq!(hrd["value"]["hrd"], "NAL");
    assert_eq!(
        hrd["value"]["bit_rate_bps"],
        serde_json::json!(160_000_000u64)
    );
    assert_eq!(
        hrd["value"]["cpb_size_bits"],
        serde_json::json!(160_000_000u64)
    );
    assert_eq!(hrd["value"]["cbr"], serde_json::json!(false));
}

#[test]
fn the_mp4_check_prints_the_track_facts_too() {
    let Some(input) = fixture("mp4/colr-hdr.mp4") else {
        return;
    };
    let (code, text, _) = run(&["check", "--input", &input, "--json"]);
    assert_eq!(code, Some(0));
    let value: serde_json::Value = serde_json::from_str(&text).expect("stdout must be JSON");
    let findings = value["findings"].as_array().expect("findings array");
    assert!(
        findings.iter().any(|f| {
            f["rule_id"] == "video-profile-level"
                && f["severity"] == "Info"
                && f["message"] == "H.264 High profile, level 1.3"
        }),
        "{text}"
    );
    let facts = value["facts"].as_array().expect("facts array");
    assert!(facts.iter().any(|f| {
        f["value"]["kind"] == "profile_level"
            && f["value"]["profile"] == "High"
            && f["value"]["level_idc"] == serde_json::json!(13)
    }));
}

#[test]
fn a_track_that_states_none_of_the_facts_prints_no_fact_lines() {
    let Some(input) = fixture("mp4/av1.mp4") else {
        return;
    };
    let (_, text, _) = run(&["check", "--input", &input]);
    for rule in [
        "hdr-hlg",
        "hdr10-static-metadata",
        "hdr10-plus",
        "video-profile-level",
        "video-field-order",
        "time-code",
        "ac3-dialogue-level",
        "video-hrd",
    ] {
        assert!(!text.contains(rule), "{rule} in: {text}");
    }
    assert!(text.contains("No issues found."), "{text}");
}
