//! TSDuck as the independent oracle for the remux output: an implementation that shares no code
//! with this crate reads the output and must find a well-formed multiplex at the stated rate.

use std::collections::BTreeMap;
use std::process::Command;
use std::time::Duration;

use test_fixtures as fx;
use test_fixtures::process::{output_bounded, require_tool, scratch_dir};
use ts_remux::{InputId, Selection};

use crate::support::*;

const CBR: u64 = 38_000_000;
const DEADLINE: Duration = Duration::from_secs(60);

type Fields = BTreeMap<String, String>;

fn analyse(bytes: &[u8]) -> Option<(Fields, Vec<Fields>)> {
    if !require_tool("tsanalyze", "--version", "REQUIRE_TSDUCK") {
        return None;
    }
    let dir = scratch_dir("ts-remux-oracle");
    let path = dir.join("out.ts");
    std::fs::write(&path, bytes).expect("write");
    let out = output_bounded(
        Command::new("tsanalyze").arg("--normalized").arg(&path),
        DEADLINE,
    )
    .expect("tsanalyze runs");
    assert!(out.status.success(), "tsanalyze failed");
    let text = String::from_utf8_lossy(&out.stdout).into_owned();
    let mut ts = BTreeMap::new();
    let mut pid_lines = Vec::new();
    for line in text.lines() {
        let fields: BTreeMap<String, String> = line
            .split(':')
            .skip(1)
            .filter_map(|f| {
                f.split_once('=')
                    .map(|(k, v)| (k.to_string(), v.to_string()))
            })
            .collect();
        if line.starts_with("ts:") {
            ts = fields;
        } else if line.starts_with("pid:") {
            pid_lines.push(fields);
        }
    }
    let _ = std::fs::remove_dir_all(dir);
    Some((ts, pid_lines))
}

fn number(map: &BTreeMap<String, String>, key: &str) -> u64 {
    map.get(key)
        .and_then(|v| v.parse().ok())
        .unwrap_or_else(|| panic!("no {key} in {map:?}"))
}

#[test]
fn tsduck_reads_a_two_input_multiplex_without_errors_at_the_stated_rate() {
    let a = fx::read("ts/gulli-opengop.ts");
    let b = fx::read("ts/h264-aac-40s.ts");
    let run = run_free(
        config(CBR),
        vec![
            (InputId::new(0), input(Selection::All), a),
            (InputId::new(1), input(Selection::All), b),
        ],
    );
    let Some((ts, pids)) = analyse(&run.bytes) else {
        return;
    };
    assert_eq!(number(&ts, "services"), 2);
    assert_eq!(number(&ts, "invalidsyncs"), 0);
    assert_eq!(number(&ts, "transporterrors"), 0);
    assert_eq!(number(&ts, "unreferencedpids"), 0);
    let rate = number(&ts, "bitrate");
    assert!(
        rate.abs_diff(CBR) * 100 < CBR,
        "TSDuck measures {rate} against {CBR}"
    );
    for pid in &pids {
        if pid.get("pid").is_some_and(|p| p != "8191") {
            assert_eq!(
                pid.get("duplicated").map(String::as_str),
                Some("0"),
                "{pid:?}"
            );
        }
    }
}

#[test]
fn tsduck_reads_a_subset_of_an_mpts_with_every_pcr_pid_clean() {
    let bytes = fx::read("ts/france-tnt-pcr.ts");
    let run = run_free(
        config(CBR),
        vec![(
            InputId::new(0),
            input(Selection::Programmes(vec![1537, 1545])),
            bytes,
        )],
    );
    let Some((ts, pids)) = analyse(&run.bytes) else {
        return;
    };
    assert_eq!(number(&ts, "services"), 2);
    assert_eq!(number(&ts, "pcrpids"), 2);
    assert_eq!(number(&ts, "invalidsyncs"), 0);
    for pid in pids {
        assert_eq!(
            pid.get("pcrleap").map(String::as_str).unwrap_or("0"),
            "0",
            "{pid:?}"
        );
        assert_eq!(
            pid.get("discontinuities")
                .map(String::as_str)
                .unwrap_or("0"),
            "0",
            "{pid:?}"
        );
    }
}
