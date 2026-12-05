//! Guard: no media byte cap may differ by deployment profile (#4809).
//!
//! The scan walks every non-test source file and groups all four-profile
//! constants whose base name mentions bytes. A differing group is a profile
//! choosing a different hostile-input ceiling or a different unit allocation,
//! which is forbidden. Aggregate holds, read chunks, scan budgets and rewrite
//! switches are not per-unit caps; each has a named entry below with the
//! reason it may still differ.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

type Caps = BTreeMap<(String, String), BTreeMap<String, String>>;

const ALLOWED_DIFFERENCES: &[(&str, &str)] = &[
    (
        "PS_DEMUX_MAX_PROBE_BYTES",
        "probe backlog, not one media unit",
    ),
    (
        "PS_DEMUX_MAX_HELD_BYTES",
        "aggregate PES hold before announcement",
    ),
    (
        "PS_DEMUX_MAX_TOTAL_HELD_BYTES",
        "aggregate hold across streams",
    ),
    ("REASSEMBLER_BYTES", "aggregate carousel hold"),
    ("SESSION_MAX_QUEUED_BYTES", "session-wide sample queue"),
    (
        "SESSION_TRACKS_HOLD_MAX_INPUT_BYTES",
        "track announcement hold",
    ),
    ("SESSION_TRACKS_HOLD_QUIET_INPUT_BYTES", "quiet-track hold"),
    ("UDP_REORDER_BYTES", "RTP reorder window"),
    ("HLS_MAX_PENDING_KEYED_BYTES", "keyed segment backlog"),
    ("HLS_MAX_PENDING_DEMUX_BYTES", "demux backlog"),
    ("HLS_DEMUX_FEED_BYTES", "one feed chunk, not a unit cap"),
    ("SMOOTH_MAX_HELD_BYTES", "chunk-plan hold"),
    (
        "TS_HTTP_MAX_REFUSED_REASON_BYTES",
        "non-media refusal reason",
    ),
    (
        "CHUNK_MAX_IN_PROGRESS_BYTES",
        "aggregate in-flight RTMP messages",
    ),
    ("FILE_STREAM_MAX_QUEUED_BYTES", "aggregate file-read queue"),
    ("INGEST_BUFFERED_BUDGET_BYTES", "aggregate ingest budget"),
    ("INGEST_MAX_READ_BYTES", "one read chunk, not a unit cap"),
    ("PRESET_MAX_CARRIED_BOX_BYTES", "rewrite behaviour switch"),
    (
        "PRESET_MAX_RESYNC_SCAN_BYTES",
        "hostile-box resync scan budget",
    ),
    ("RETENTION_BYTES", "DVR retention, not a per-unit cap"),
    ("CLIENT_DEMUX_FEED_BYTES", "one feed chunk, not a unit cap"),
];

fn walk(dir: &Path, out: &mut Vec<PathBuf>) {
    for entry in fs::read_dir(dir).expect("workspace directory") {
        let path = entry.expect("directory entry").path();
        if path.is_dir() {
            if path.file_name().is_some_and(|name| name == "target") {
                continue;
            }
            walk(&path, out);
        } else if path.extension().is_some_and(|ext| ext == "rs")
            && !path.to_string_lossy().contains("/tests/")
        {
            out.push(path);
        }
    }
}

fn scan(caps: &mut Caps, file: &Path, source: &str) {
    for line in source.lines() {
        let Some(rest) = line.strip_prefix("const ") else {
            continue;
        };
        let Some((name, rest)) = rest.split_once(':') else {
            continue;
        };
        if !name.contains("BYTES") {
            continue;
        }
        let Some((base, profile)) = ["EMBEDDED", "DEVICE", "SERVER", "HEADEND"]
            .into_iter()
            .find_map(|suffix| {
                name.strip_suffix(suffix)
                    .map(|base| (base.trim_end_matches('_'), suffix))
            })
        else {
            continue;
        };
        let Some((_, value)) = rest.split_once('=') else {
            continue;
        };
        caps.entry((file.display().to_string(), base.to_string()))
            .or_default()
            .insert(
                profile.to_string(),
                value.trim().trim_end_matches(';').to_string(),
            );
    }
}

fn collect() -> Caps {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("workspace");
    let mut files = Vec::new();
    walk(root, &mut files);
    let mut caps = Caps::new();
    for file in files {
        if let Ok(source) = fs::read_to_string(&file) {
            scan(&mut caps, &file, &source);
        }
    }
    caps
}

#[test]
fn every_media_byte_cap_is_equal_across_profiles() {
    let caps = collect();
    for ((file, name), values) in &caps {
        if ALLOWED_DIFFERENCES
            .iter()
            .any(|(allowed, _)| allowed == name)
        {
            continue;
        }
        let values: Vec<_> = values.values().collect();
        assert!(
            values.windows(2).all(|pair| pair[0] == pair[1]),
            "{name} in {file} differs by profile: {values:?}"
        );
    }
}

#[test]
fn the_allowlist_only_names_real_differences() {
    let caps = collect();
    let bases: Vec<_> = caps.keys().map(|(_, base)| base.as_str()).collect();
    for (name, reason) in ALLOWED_DIFFERENCES {
        let groups: Vec<_> = caps
            .iter()
            .filter(|((_, base), _)| base == name)
            .map(|(_, values)| values)
            .collect();
        assert!(!groups.is_empty(), "stale allowlist entry {name}: {reason}");
        assert!(
            groups.iter().all(|values| {
                let values: Vec<_> = values.values().collect();
                values.windows(2).any(|pair| pair[0] != pair[1])
            }),
            "allowlisted {name} no longer differs: {reason}"
        );
    }
    assert!(!bases.is_empty());
}

#[test]
fn the_scanner_bites_on_a_profile_differing_media_cap() {
    let mut caps = Caps::new();
    scan(
        &mut caps,
        Path::new("self-test.rs"),
        "const RTP_STREAM_MAX_AU_BYTES_EMBEDDED: usize = 1 << 20;\nconst RTP_STREAM_MAX_AU_BYTES_DEVICE: usize = 4 << 20;\n",
    );
    let values = caps
        .get(&(
            "self-test.rs".to_string(),
            "RTP_STREAM_MAX_AU_BYTES".to_string(),
        ))
        .expect("scanned cap");
    assert_ne!(values["EMBEDDED"], values["DEVICE"]);
}

#[test]
fn the_shared_ceiling_is_64_mib() {
    assert_eq!(broadcast_core::units::UNIT_BYTES_4K, 64 << 20);
}
