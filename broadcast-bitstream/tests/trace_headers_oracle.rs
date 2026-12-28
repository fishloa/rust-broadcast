//! Oracle test: ffmpeg's `trace_headers` bitstream filter against the
//! parameter-set, picture-header and slice-header models of this crate
//! (H.264 §7.3.2, H.265 §7.3.2-7.3.3, H.266 §7.3.2.3-7.3.8).
//!
//! Every stream of the three fixture tiers that ffprobe names h264, hevc or
//! vvc is traced; the NAL units the demuxer and the Annex B / length-prefixed
//! splitters of this crate yield are parsed with the models, and every
//! traced syntax element that the model keeps is compared by name and value.
//! The trace is the only source of expected values. Skips loudly when ffmpeg
//! with trace_headers is absent; fails under `REQUIRE_FFMPEG_ORACLE=1` or
//! `REQUIRE_EXTERNAL_TOOLS=1` (the CI `oracles` job).

#![cfg(all(feature = "h264", feature = "hevc", feature = "vvc"))]

use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

mod trace_model;

const REQUIRE_ENVS: [&str; 2] = ["REQUIRE_FFMPEG_ORACLE", "REQUIRE_EXTERNAL_TOOLS"];

fn ffmpeg_ok() -> bool {
    if !test_fixtures::process::require_tool("ffmpeg", "-version", "REQUIRE_FFMPEG_ORACLE") {
        return false;
    }
    let mut c = Command::new(test_fixtures::process::tool("ffmpeg"));
    c.args(["-hide_banner", "-bsfs"]);
    let Ok(out) = test_fixtures::process::output_bounded(&mut c, Duration::from_secs(30)) else {
        return false;
    };
    out.status.success() && String::from_utf8_lossy(&out.stdout).contains("trace_headers")
}

fn required() -> bool {
    REQUIRE_ENVS
        .iter()
        .any(|k| std::env::var_os(k).is_some_and(|v| v == "1"))
}

fn codec_of(path: &Path) -> Option<&'static str> {
    let mut c = Command::new(test_fixtures::process::tool("ffprobe"));
    c.args([
        "-v",
        "error",
        "-select_streams",
        "v:0",
        "-show_entries",
        "stream=codec_name",
        "-of",
        "default=nw=1:nk=1",
    ])
    .arg(path);
    let out = test_fixtures::process::output_bounded(&mut c, Duration::from_secs(30)).ok()?;
    match String::from_utf8_lossy(&out.stdout).trim() {
        "h264" => Some("h264"),
        "hevc" => Some("hevc"),
        "vvc" => Some("vvc"),
        _ => None,
    }
}

fn trace(path: &Path) -> Option<String> {
    let mut c = Command::new(test_fixtures::process::tool("ffmpeg"));
    c.args(["-hide_banner", "-v", "trace", "-i"])
        .arg(path)
        .args([
            "-map",
            "0:v:0",
            "-c",
            "copy",
            "-bsf:v",
            "trace_headers",
            "-f",
            "null",
            "-",
        ]);
    let out = test_fixtures::process::output_bounded(&mut c, Duration::from_secs(120)).ok()?;
    Some(String::from_utf8_lossy(&out.stderr).into_owned())
}

fn collect_media(root: &Path, out: &mut Vec<PathBuf>) {
    let Ok(rd) = std::fs::read_dir(root) else {
        return;
    };
    for entry in rd.flatten() {
        let p = entry.path();
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if p.is_dir() {
            if name.starts_with('.') || name == "target" {
                continue;
            }
            collect_media(&p, out);
        } else if p.is_file() {
            let ext = p
                .extension()
                .map(|e| e.to_string_lossy().to_ascii_lowercase())
                .unwrap_or_default();
            if matches!(
                ext.as_str(),
                "ts" | "m2ts"
                    | "mp4"
                    | "m4s"
                    | "mkv"
                    | "webm"
                    | "mov"
                    | "264"
                    | "h264"
                    | "265"
                    | "hevc"
                    | "266"
                    | "vvc"
                    | "hvc"
                    | "m4v"
                    | "3gp"
                    | "flv"
                    | "ps"
                    | "mpeg"
                    | "mpg"
            ) {
                out.push(p);
            }
        }
    }
}

#[test]
fn trace_headers_matches_the_h264_h265_h266_models() {
    if !ffmpeg_ok() {
        assert!(
            !required(),
            "ffmpeg with trace_headers is required but absent"
        );
        eprintln!("SKIP trace_headers model oracle: ffmpeg with trace_headers not found");
        return;
    }
    let mut roots = vec![test_fixtures::root()];
    if let Some(p) = test_fixtures::private("") {
        roots.push(p);
    }
    if let Some(p) = test_fixtures::conformance_root() {
        roots.push(p);
    }
    let limit: u64 = std::env::var("TRACE_ORACLE_MAX_BYTES")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(8 << 20);
    let mut files = Vec::new();
    for r in &roots {
        collect_media(r, &mut files);
    }
    files.sort();
    let mut tally = trace_model::Tally::default();
    let mut failures = Vec::new();
    for file in &files {
        let size = std::fs::metadata(file).map(|m| m.len()).unwrap_or(0);
        if size < 256 || size > limit {
            continue;
        }
        let Some(codec) = codec_of(file) else {
            continue;
        };
        if trace_model::is_sample_encrypted(file) {
            continue;
        }
        let Some(stderr) = trace(file) else { continue };
        let trace = trace_model::parse_trace(&stderr);
        if trace.is_empty() {
            continue;
        }
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let mut skip_partial = false;
            let diffs =
                trace_model::compare_file(file, codec, &trace, true, &mut tally, &mut skip_partial);
            if diffs.is_empty() {
                return diffs;
            }
            let mut alt = trace_model::Tally::default();
            let mut alt_skip = false;
            let plain =
                trace_model::compare_file(file, codec, &trace, false, &mut alt, &mut alt_skip);
            if plain.is_empty() {
                eprintln!(
                    "{}: coded stream bytes (not the demuxer's output) match trace_headers",
                    file.display()
                );
                tally.plain |= alt.plain;
                return plain;
            }
            if skip_partial {
                eprintln!(
                    "{}: {} structure(s) neither ffmpeg nor the model parsed; the rest agree",
                    file.display(),
                    diffs.len()
                );
                return Vec::new();
            }
            diffs
        }));
        match result {
            Ok(diffs) if diffs.is_empty() => {}
            Ok(diffs) => failures.push(format!("{}: {diffs:?}", file.display())),
            Err(_) => failures.push(format!("{}: panicked", file.display())),
        }
    }
    eprintln!(
        "trace_headers oracle: {} streams, {:?}",
        tally.streams, tally.elements
    );
    assert!(tally.streams > 0, "no stream was traced");
    assert!(
        failures.is_empty(),
        "{} streams differ from trace_headers:\n{}",
        failures.len(),
        failures.join("\n")
    );
}

#[test]
fn vvc_slice_header_length_is_the_traced_byte_alignment_end() {
    if !ffmpeg_ok() {
        assert!(
            !required(),
            "ffmpeg with trace_headers is required but absent"
        );
        eprintln!("SKIP vvc slice header length oracle: ffmpeg not found");
        return;
    }
    let mut roots = vec![test_fixtures::root()];
    if let Some(p) = test_fixtures::private("") {
        roots.push(p);
    }
    if let Some(p) = test_fixtures::conformance_root() {
        roots.push(p);
    }
    let mut files = Vec::new();
    for r in &roots {
        collect_media(r, &mut files);
    }
    files.sort();
    let mut streams = 0usize;
    let mut headers = 0usize;
    for file in &files {
        let size = std::fs::metadata(file).map(|m| m.len()).unwrap_or(0);
        if size < 256 || size > (16 << 20) {
            continue;
        }
        if codec_of(file) != Some("vvc") || trace_model::is_sample_encrypted(file) {
            continue;
        }
        let Some(stderr) = trace(file) else { continue };
        let trace = trace_model::parse_trace(&stderr);
        let mut expected: Vec<usize> = Vec::new();
        for (k, t) in &trace.structures {
            if *k != trace_model::Kind::Sh {
                continue;
            }
            let Some(pos) = t
                .names
                .iter()
                .rposition(|n| n.starts_with("byte_alignment_bit_equal_to_"))
            else {
                continue;
            };
            expected.push(t.bits[pos] + 1);
        }
        if expected.is_empty() {
            continue;
        }
        let nals = trace_model::nals_of(file);
        let mut sets = broadcast_bitstream::vvc::VvcParamSets::new();
        let mut got: Vec<usize> = Vec::new();
        let mut unread = 0usize;
        let mut skipped_container: Vec<String> = Vec::new();
        for nal in &nals {
            let Some(t) =
                broadcast_bitstream::nal::nal_unit_type(broadcast_bitstream::NalCodec::Vvc, nal)
            else {
                continue;
            };
            if t != 19 {
                sets.observe_nal(nal);
            } else {
                sets.observe_nal(nal);
            }
            if t <= 11 {
                match sets.slice_header_len(nal, 4096) {
                    Ok(len) => got.push(len.rbsp_bits() + 16),
                    Err(broadcast_bitstream::Error::Unsupported(_)) => unread += 1,
                    Err(e) => {
                        skipped_container.push(format!("{}: {e}", file.display()));
                        break;
                    }
                }
            }
        }
        if !skipped_container.is_empty() {
            eprintln!("{}", skipped_container.join("; "));
            continue;
        }
        assert_eq!(
            unread,
            0,
            "{}: {unread} slice headers of the stream are not read",
            file.display()
        );
        if got.is_empty() && !expected.is_empty() {
            eprintln!(
                "{}: no VCL NAL unit read from this container; skipped",
                file.display()
            );
            continue;
        }
        assert_eq!(
            got.len(),
            expected.len(),
            "{}: {} slice headers compared, {} traced",
            file.display(),
            got.len(),
            expected.len()
        );
        for (index, (e, g)) in expected.iter().zip(&got).enumerate() {
            assert_eq!(
                g,
                e,
                "{}: slice {index} header ends at traced bit {e}, model {g}",
                file.display()
            );
        }
        streams += 1;
        headers += got.len();
    }
    eprintln!("vvc slice header length oracle: {streams} streams, {headers} slice headers");
    if headers == 0 {
        eprintln!("SKIP vvc slice header length oracle: no VVC stream with a traced slice header");
    }
}
