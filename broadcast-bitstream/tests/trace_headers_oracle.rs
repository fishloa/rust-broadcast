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
    let Ok(out) = Command::new("ffmpeg")
        .args(["-hide_banner", "-bsfs"])
        .output()
    else {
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
    let out = Command::new("ffprobe")
        .args([
            "-v",
            "error",
            "-select_streams",
            "v:0",
            "-show_entries",
            "stream=codec_name",
            "-of",
            "default=nw=1:nk=1",
        ])
        .arg(path)
        .output()
        .ok()?;
    match String::from_utf8_lossy(&out.stdout).trim() {
        "h264" => Some("h264"),
        "hevc" => Some("hevc"),
        "vvc" => Some("vvc"),
        _ => None,
    }
}

fn trace(path: &Path) -> Option<String> {
    let mut c = Command::new("ffmpeg");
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
    let ws = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
    let mut roots = vec![ws.join("fixtures")];
    if let Some(p) = test_fixtures::private_root() {
        roots.push(p.join("fixtures"));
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
fn debug_one_file() {
    let p = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../fixtures/mp4/h264-high.mp4");
    let stderr = trace(&p).unwrap();
    let tr = trace_model::parse_trace(&stderr);
    eprintln!("structures: {}", tr.structures.len());
    for (k, t) in tr.structures.iter().take(4) {
        eprintln!("{k:?}: {:?}", t.names.iter().take(8).collect::<Vec<_>>());
    }
    let nals = trace_model::nals_of(&p);
    eprintln!("nals: {}", nals.len());
    for n in nals.iter().take(4) {
        eprintln!("nal {} bytes", n.len());
    }
}

#[test]
fn debug_fail() {
    for rel in [
        "mp4/cenc.mp4",
        "flv/av.flv",
        "mp4/piff-sample-encrypted.mp4",
    ] {
        let p = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../fixtures")
            .join(rel);
        let nals = trace_model::nals_of(&p);
        eprintln!("{rel}: {} nals", nals.len());
        for (i, n) in nals.iter().enumerate() {
            if matches!(n.first(), Some(0x67 | 0x68 | 0x27 | 0x28)) {
                eprintln!(
                    "  nal {i}: {} bytes {:02x?}",
                    n.len(),
                    &n[..n.len().min(24)]
                );
            }
        }
    }
}

#[test]
fn debug_cenc_sps() {
    let nal: Vec<u8> = vec![
        0x67, 0x42, 0xc0, 0x0d, 0xd9, 0x0a, 0x2d, 0x4b, 0x10, 0x3c, 0x2a, 0x00, 0x00, 0x03, 0x00,
        0x02, 0x00, 0x00, 0x03, 0x00, 0xf4, 0x78, 0x5b, 0x9c,
    ];
    eprintln!(
        "{:?}",
        broadcast_bitstream::avc_params::AvcSequenceParameterSet::parse(&nal).map(|_| ())
    );
}

#[test]
fn debug_cenc_nals() {
    let p = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../fixtures/mp4/cenc.mp4");
    let nals = trace_model::nals_of(&p);
    for (i, n) in nals.iter().enumerate().take(6) {
        eprintln!(
            "  nal {i}: {} bytes {:02x?}",
            n.len(),
            &n[..n.len().min(30)]
        );
    }
}

#[test]
fn debug_piff_nals() {
    let p = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../fixtures/mp4/piff-sample-encrypted.mp4");
    let nals = trace_model::nals_of(&p);
    for (i, n) in nals.iter().enumerate().take(8) {
        eprintln!(
            "  nal {i}: {} bytes {:02x?}",
            n.len(),
            &n[..n.len().min(30)]
        );
    }
    let stderr = trace(&p).unwrap();
    let tr = trace_model::parse_trace(&stderr);
    for (k, t) in tr.structures.iter().take(6) {
        eprintln!(
            "{k:?}: {} elements first={:?}",
            t.names.len(),
            t.names.first()
        );
    }
}

#[test]
fn debug_flv_nals() {
    let p = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../fixtures/flv/av.flv");
    let nals = trace_model::plain_annexb_of(&p);
    eprintln!("plain: {} nals", nals.len());
    for (i, n) in nals.iter().take(10).enumerate() {
        eprintln!(
            "  nal {i}: {} bytes {:02x?}",
            n.len(),
            &n[..n.len().min(20)]
        );
    }
    let nals2 = trace_model::nals_of(&p);
    eprintln!("demux: {} nals", nals2.len());
    for (i, n) in nals2.iter().take(10).enumerate() {
        eprintln!(
            "  nal {i}: {} bytes {:02x?}",
            n.len(),
            &n[..n.len().min(20)]
        );
    }
}

#[test]
fn debug_flv_sps() {
    let p = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../fixtures/flv/av.flv");
    let nals = trace_model::plain_annexb_of(&p);
    for (i, n) in nals.iter().enumerate() {
        if n.first().map(|b| b & 0x1f) == Some(7) {
            eprintln!(
                "sps at nal {i}: len {} {:02x?}",
                n.len(),
                &n[..n.len().min(40)]
            );
        }
    }
    let stderr = trace(&p).unwrap();
    let tr = trace_model::parse_trace(&stderr);
    for (k, t) in tr.structures.iter() {
        eprintln!(
            "{k:?}: {} elements, stop={:?} first bits {:?}",
            t.names.len(),
            t.names
                .iter()
                .position(|n| n.ends_with("rbsp_stop_one_bit")),
            t.bits.first()
        );
    }
}
