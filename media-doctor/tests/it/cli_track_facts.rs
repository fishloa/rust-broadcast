//! `media-doctor check` prints the track facts a stream states, in the text
//! report and in `--json`, on real captures.
//!
//! Expected values come from the tools named in `track_facts.rs`: `ffprobe`
//! (HDR10 side data, profile/level, field order, colour transfer), `ffmpeg`'s
//! `trace_headers` (H.264 picture timing clock timestamp, HRD) and `mediainfo`
//! (AC-3 dialogue level).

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
        text.contains("[info] [hdr10-static-metadata]")
            && text.contains("mastering display G(8500,39850) B(6550,2300) R(35400,14600) WP(15635,16450) L(10000000,1)")
            && text.contains("content light level maxCLL 1000 maxFALL 400"),
        "{text}"
    );
    assert!(text.contains("[info] [hdr10-plus]"), "{text}");
    assert!(
        text.contains(
            "[info] [video-profile-level] packet=0 pid=0x0100 H.265 general_profile_idc 2 (Main 10) general_tier_flag 1 general_level_idc 153"
        ),
        "{text}"
    );
    assert!(
        text.contains("[info] [video-hrd] packet=0 pid=0x0100 NAL HRD BitRate 160000000 bit/s CpbSize 160000000 bits cbr 0"),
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
        findings.iter().any(|f| {
            f["rule_id"] == rule
                && f["severity"] == "Info"
                && f["message"].as_str().is_some_and(|m| m.contains(needle))
        })
    };
    assert!(
        has(
            "time-code",
            "H.264 picture timing clock timestamp (ct_type interlaced): n_frames 10 seconds 29 minutes 23 hours 12 time_offset 0"
        ),
        "{text}"
    );
    assert!(
        has("ac3-dialogue-level", "E-AC-3 dialnorm -24 dB"),
        "{text}"
    );
    assert!(
        has(
            "video-profile-level",
            "H.264 profile_idc 100 (High) level_idc 40"
        ),
        "{text}"
    );
    assert!(
        has(
            "video-field-order",
            "pic_struct top field (1), field-coded picture, top field first"
        ),
        "{text}"
    );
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
                && f["message"] == "H.264 profile_idc 100 (High) level_idc 13"
        }),
        "{text}"
    );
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
