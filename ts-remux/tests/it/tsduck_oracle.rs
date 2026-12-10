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

const SPLIT_DEADLINE: Duration = Duration::from_secs(60);

fn split_binary_sections(binary: &[u8]) -> Vec<Vec<u8>> {
    let mut out = Vec::new();
    let mut pos = 0;
    while pos + 3 <= binary.len() {
        let total = 3 + ((usize::from(binary[pos + 1] & 0x0F) << 8) | usize::from(binary[pos + 2]));
        assert!(pos + total <= binary.len(), "truncated TSDuck section");
        out.push(binary[pos..pos + total].to_vec());
        pos += total;
    }
    assert_eq!(pos, binary.len(), "trailing TSDuck bytes");
    out
}

fn tsduck_cat() -> Vec<Vec<u8>> {
    let dir = scratch_dir("ts-remux-oracle-cat");
    let source = dir.join("cat.xml");
    let binary = dir.join("cat.bin");
    let mut xml = String::from("<tsduck>\n  <CAT version=\"0\" current=\"true\">\n");
    for program in 1..=260usize {
        let pid = 0x1000 + program;
        xml.push_str(&format!(
            "    <CA_descriptor CA_system_ID=\"0x0B00\" CA_PID=\"0x{pid:04X}\"/>\n"
        ));
    }
    xml.push_str("  </CAT>\n</tsduck>\n");
    std::fs::write(&source, xml).expect("write CAT XML");
    let mut command = Command::new("tstabcomp");
    command.arg("-o").arg(&binary).arg(&source);
    let result = output_bounded(&mut command, SPLIT_DEADLINE).expect("tstabcomp runs");
    assert!(result.status.success(), "tstabcomp failed");
    split_binary_sections(&std::fs::read(&binary).expect("read CAT binary"))
}

fn tstables_cat(bytes: &[u8]) -> Vec<Vec<u8>> {
    let dir = scratch_dir("ts-remux-oracle-cat-out");
    let ts = dir.join("out.ts");
    let binary = dir.join("sections.bin");
    std::fs::write(&ts, bytes).expect("write TS");
    let mut command = Command::new("tstables");
    command
        .arg("--pid")
        .arg("1")
        .arg("--all-sections")
        .arg("--binary-output")
        .arg(&binary)
        .arg(&ts);
    let result = output_bounded(&mut command, SPLIT_DEADLINE).expect("tstables runs");
    assert!(result.status.success(), "tstables failed");
    split_binary_sections(&std::fs::read(&binary).expect("read sections"))
}

#[test]
fn tsduck_sees_a_multi_section_input_cat_round_trip_with_one_version() {
    if !require_tool("tstabcomp", "--version", "REQUIRE_TSDUCK")
        || !require_tool("tstables", "--version", "REQUIRE_TSDUCK")
    {
        return;
    }
    let expected = tsduck_cat();
    assert!(expected.len() > 1, "TSDuck must split a 260-descriptor CAT");
    let mut stream = fx::read("ts/gulli-opengop.ts");
    let views: Vec<&[u8]> = expected.iter().map(Vec::as_slice).collect();
    for _ in 0..2 {
        for packet in mpeg_ts::mux::SectionPacketiser::new(mpeg_ts::pid::Pid::from_const(1))
            .packetise(&views)
        {
            stream.extend_from_slice(&packet);
        }
    }
    let run = run_free(
        config(CBR),
        vec![(InputId::new(0), input(Selection::All), stream)],
    );
    let versions: Vec<u8> = run
        .events
        .iter()
        .filter_map(|event| match event {
            ts_remux::Event::TableVersion {
                table: ts_remux::TableKind::Cat,
                version,
            } => Some(*version),
            _ => None,
        })
        .collect();
    assert!(!versions.is_empty(), "the CAT must be regenerated");
    assert!(
        versions.iter().all(|v| *v == versions[0]),
        "repeated CAT cycles must not bump the output version: {versions:?}"
    );
    let seen = tstables_cat(&run.bytes);
    assert_eq!(
        seen, expected,
        "TSDuck must see the same CAT section set TSDuck compiled"
    );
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
