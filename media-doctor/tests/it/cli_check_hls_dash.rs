//! End-to-end tests for the `check-hls` and `check-dash` subcommands (audit
//! 23, finding 159).
//!
//! `cli_routing.rs` drives only `check` and `watch` through the binary, so the
//! two playlist/manifest subcommands (and their `--json` flag) had no test at
//! all: they could print nothing, return success on a broken playlist, or lose
//! the JSON rendering unnoticed.

use std::fs;
use std::path::Path;
use std::process::{Command, Output};

/// A scratch input file in its own scratch directory, removed when it drops.
fn scratch(name: &str, bytes: &[u8]) -> test_fixtures::process::ScratchFile {
    let file = test_fixtures::process::scratch_file("media-doctor-cli", name);
    fs::write(&file, bytes).unwrap_or_else(|e| panic!("write {}: {e}", file.display()));
    file
}

fn run(args: &[&str]) -> Output {
    let exe = env!("CARGO_BIN_EXE_media-doctor");
    assert!(Path::new(exe).exists(), "cargo must build the binary");
    Command::new(exe)
        .args(args)
        .output()
        .expect("media-doctor binary must run")
}

fn stdout(out: &Output) -> String {
    String::from_utf8_lossy(&out.stdout).into_owned()
}

fn json_rule_ids(text: &str) -> Vec<String> {
    let value: serde_json::Value = serde_json::from_str(text).expect("stdout must be JSON");
    value["findings"]
        .as_array()
        .expect("findings array")
        .iter()
        .filter_map(|finding| finding["rule_id"].as_str().map(str::to_owned))
        .collect()
}

/// `bad-extinf.m3u8` (EXTINF 15.0 against TARGETDURATION 10) must be reported
/// in the text rendering and in `--json`, with exit 1.
#[test]
fn check_hls_reports_a_bad_extinf_in_text_and_json() {
    let path = test_fixtures::path("hls/bad-extinf.m3u8");
    let input = path.display().to_string();

    let out = run(&["check-hls", "--input", &input]);
    assert_eq!(out.status.code(), Some(1), "{:?}", out);
    let text = stdout(&out);
    assert!(text.contains("Findings: 1 error(s)"), "{text}");
    assert!(text.contains("hls-extinf-exceeds-target"), "{text}");

    let out = run(&["check-hls", "--input", &input, "--json"]);
    assert_eq!(out.status.code(), Some(1), "{:?}", out);
    assert_eq!(
        json_rule_ids(&stdout(&out)),
        ["hls-extinf-exceeds-target"],
        "the JSON findings array must carry the rule id",
    );
}

/// A duplicate Representation `@id` must be reported by `check-dash`, in text
/// and in `--json`.
#[test]
fn check_dash_reports_a_duplicate_representation_id_in_text_and_json() {
    let mpd = "<?xml version=\"1.0\"?>\n\
        <MPD xmlns=\"urn:mpeg:dash:schema:mpd:2011\" type=\"static\" \
        mediaPresentationDuration=\"PT10S\">\n\
        <Period id=\"p0\"><AdaptationSet mimeType=\"video/mp4\" contentType=\"video\">\n\
        <Representation id=\"dup\" bandwidth=\"1000000\" width=\"640\" height=\"360\">\
        <BaseURL>v1.mp4</BaseURL></Representation>\n\
        <Representation id=\"dup\" bandwidth=\"2000000\" width=\"1280\" height=\"720\">\
        <BaseURL>v2.mp4</BaseURL></Representation>\n\
        </AdaptationSet></Period></MPD>\n";
    let path = scratch("duplicate-rep-id.mpd", mpd.as_bytes());
    let input = path.display().to_string();

    let out = run(&["check-dash", "--input", &input]);
    assert_eq!(out.status.code(), Some(1), "{:?}", out);
    assert!(
        stdout(&out).contains("dash-representation-id-duplicate"),
        "{}",
        stdout(&out)
    );

    let out = run(&["check-dash", "--input", &input, "--json"]);
    assert_eq!(out.status.code(), Some(1), "{:?}", out);
    assert_eq!(
        json_rule_ids(&stdout(&out)),
        ["dash-representation-id-duplicate"],
    );
}

/// A nonexistent input is a tool error for both subcommands: exit 1 and an
/// `error:` line on stderr, never a silent success.
#[test]
fn a_missing_input_file_is_an_error_for_both_subcommands() {
    for subcommand in ["check-hls", "check-dash"] {
        let out = run(&[subcommand, "--input", "target/does-not-exist.m3u8"]);
        assert!(!out.status.success(), "{subcommand}: {:?}", out);
        assert!(
            String::from_utf8_lossy(&out.stderr).contains("error:"),
            "{subcommand}: {:?}",
            String::from_utf8_lossy(&out.stderr)
        );
    }
}

const CLEAN_PLAYLIST: &str = "#EXTM3U\n#EXT-X-VERSION:3\n#EXT-X-TARGETDURATION:10\n\
    #EXT-X-MEDIA-SEQUENCE:0\n#EXTINF:10.0,\nseg0.ts\n#EXT-X-ENDLIST\n";

fn findings_json(out: &Output) -> Vec<String> {
    let report: serde_json::Value = serde_json::from_str(&stdout(out)).expect("stdout is JSON");
    report["findings"]
        .as_array()
        .expect("findings")
        .iter()
        .filter_map(|finding| finding["severity"].as_str().map(str::to_ascii_lowercase))
        .collect()
}

/// A playlist with no finding exits 0, with or without `--warnings-as-errors`.
#[test]
fn a_clean_playlist_exits_zero() {
    let path = scratch("clean.m3u8", CLEAN_PLAYLIST.as_bytes());
    let input = path.display().to_string();
    for extra in [&[][..], &["--warnings-as-errors"][..]] {
        let mut args = vec!["check-hls", "--input", input.as_str(), "--json"];
        args.extend_from_slice(extra);
        let out = run(&args);
        assert!(findings_json(&out).is_empty(), "{:?}", stdout(&out));
        assert_eq!(out.status.code(), Some(0), "{extra:?}: {:?}", out);
    }
}

/// A warning alone exits 0 until `--warnings-as-errors` is given; the JSON on
/// stdout stays one valid document either way.
#[test]
fn a_warning_fails_only_under_warnings_as_errors() {
    let text = CLEAN_PLAYLIST.replace(
        "#EXTINF",
        "#EXT-X-PROGRAM-DATE-TIME:not-a-date\n#EXTINF",
    );
    let path = scratch("warning-only.m3u8", text.as_bytes());
    let input = path.display().to_string();
    let plain = run(&["check-hls", "--input", &input, "--json"]);
    assert_eq!(findings_json(&plain), ["warning"], "{}", stdout(&plain));
    assert_eq!(plain.status.code(), Some(0));
    let strict = run(&[
        "check-hls",
        "--input",
        &input,
        "--json",
        "--warnings-as-errors",
    ]);
    assert_eq!(findings_json(&strict), ["warning"]);
    assert_eq!(strict.status.code(), Some(1));
}

/// The report of `check` goes to a reader that closes the pipe: the run ends
/// quietly instead of panicking in `println!`.
#[test]
fn a_closed_output_pipe_ends_quietly() {
    let path = test_fixtures::path("hls/bad-extinf.m3u8");
    let out = test_fixtures::process::output_with_closed_stdout(
        Command::new(env!("CARGO_BIN_EXE_media-doctor"))
            .args(["check-hls", "--input"])
            .arg(&path),
    )
    .expect("media-doctor binary must run");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(!stderr.contains("panicked"), "{stderr}");
    assert!(stderr.is_empty(), "{stderr}");
}
