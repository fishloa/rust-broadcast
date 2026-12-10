//! TSDuck compiles the same large PAT from XML; its sections are the oracle.
//!
//! The XML is generated here from the program-number / PID list. TSDuck's
//! `tstabcomp` decides how many sections are needed and writes the exact wire
//! bytes. Our `split_psi_loop` output must match those bytes, not merely
//! reassemble to the same program list.

use std::process::Command;
use std::time::Duration;

use broadcast_core::{Parse, Serialize};
use dvb_si::descriptors::DescriptorLoop;
use dvb_si::tables::cat::{CatSection, TABLE_ID as CAT_TABLE_ID};
use dvb_si::tables::pat::{PatEntry, PatSection, TABLE_ID as PAT_TABLE_ID};
use dvb_si::tables::psi_split::{
    CAT_SECTION_FIXED_BYTES, PAT_ENTRY_BYTES, PAT_SECTION_FIXED_BYTES, split_psi_loop,
};
use test_fixtures::process::{output_bounded, require_tool, scratch_dir};

const DEADLINE: Duration = Duration::from_secs(60);

fn sections(binary: &[u8]) -> Vec<Vec<u8>> {
    let mut out = Vec::new();
    let mut pos = 0;
    while pos + 3 <= binary.len() {
        let total = 3 + ((usize::from(binary[pos + 1] & 0x0F) << 8) | usize::from(binary[pos + 2]));
        assert!(pos + total <= binary.len(), "truncated TSDuck section");
        out.push(binary[pos..pos + total].to_vec());
        pos += total;
    }
    assert_eq!(pos, binary.len(), "TSDuck binary has trailing bytes");
    out
}

fn compile(xml: &str, name: &str) -> Vec<Vec<u8>> {
    let dir = scratch_dir(name);
    let source = dir.join("table.xml");
    let binary = dir.join("table.bin");
    std::fs::write(&source, xml).expect("write XML");
    let mut command = Command::new("tstabcomp");
    command.arg("-o").arg(&binary).arg(&source);
    let result = output_bounded(&mut command, DEADLINE).expect("tstabcomp runs");
    assert!(
        result.status.success(),
        "tstabcomp failed: {}",
        String::from_utf8_lossy(&result.stderr)
    );
    sections(&std::fs::read(&binary).expect("read binary table"))
}

fn pat_xml(count: usize) -> String {
    let mut xml = String::from(
        "<tsduck>\n  <PAT version=\"0\" current=\"true\" transport_stream_id=\"0x0001\">\n",
    );
    for program in 1..=count {
        let pid = 0x1000 + program;
        xml.push_str(&format!(
            "    <service service_id=\"0x{program:04X}\" program_map_PID=\"0x{pid:04X}\"/>\n"
        ));
    }
    xml.push_str("  </PAT>\n</tsduck>\n");
    xml
}

fn our_pat(count: usize) -> Vec<Vec<u8>> {
    let entries: Vec<PatEntry> = (1..=count)
        .map(|program| {
            PatEntry::new(
                program as u16,
                mpeg_ts::pid::Pid::from_const(0x1000 + program as u16),
            )
        })
        .collect();
    split_psi_loop(
        &entries,
        PAT_SECTION_FIXED_BYTES,
        |_| PAT_ENTRY_BYTES,
        |slice, number, last| {
            PatSection::new(1, 0, true, number, last, slice.to_vec()).try_to_bytes()
        },
    )
    .expect("our split")
}

fn cat_xml(count: usize) -> String {
    let mut xml = String::from("<tsduck>\n  <CAT version=\"0\" current=\"true\">\n");
    for program in 1..=count {
        let pid = 0x1000 + program;
        xml.push_str(&format!(
            "    <CA_descriptor CA_system_ID=\"0x0B00\" CA_PID=\"0x{pid:04X}\"/>\n"
        ));
    }
    xml.push_str("  </CAT>\n</tsduck>\n");
    xml
}

fn our_cat(count: usize) -> Vec<Vec<u8>> {
    let descriptors: Vec<Vec<u8>> = (1..=count)
        .map(|program| {
            dvb_si::descriptors::ca::CaDescriptor::new(
                0x0B00,
                mpeg_ts::pid::Pid::from_const(0x1000 + program as u16),
                &[],
            )
            .try_to_bytes()
            .expect("CA descriptor")
        })
        .collect();
    let views: Vec<&[u8]> = descriptors.iter().map(Vec::as_slice).collect();
    split_psi_loop(
        &views,
        CAT_SECTION_FIXED_BYTES,
        |descriptor| descriptor.len(),
        |slice, number, last| {
            let mut loop_bytes = Vec::new();
            for descriptor in slice {
                loop_bytes.extend_from_slice(descriptor);
            }
            CatSection::new(0, true, number, last, DescriptorLoop::new(&loop_bytes)).try_to_bytes()
        },
    )
    .expect("our split")
}

#[test]
fn pat_split_matches_tsduck_at_every_boundary() {
    if !require_tool("tstabcomp", "--version", "REQUIRE_TSDUCK") {
        return;
    }
    for count in [253, 254, 260, 600] {
        let oracle = compile(&pat_xml(count), &format!("pat-{count}"));
        let ours = our_pat(count);
        assert_eq!(
            ours, oracle,
            "{count} programs: our PAT sections differ from TSDuck's bytes"
        );
        let parsed: Vec<PatSection> = oracle
            .iter()
            .map(|bytes| PatSection::parse(bytes).expect("TSDuck PAT parses"))
            .collect();
        assert!(
            parsed
                .iter()
                .all(|s| s.version_number == parsed[0].version_number),
            "one version across TSDuck sections"
        );
        assert!(
            parsed
                .iter()
                .all(|s| s.last_section_number == parsed[0].last_section_number)
        );
        assert_eq!(oracle[0][0], PAT_TABLE_ID);
    }
}

#[test]
fn cat_split_matches_tsduck() {
    if !require_tool("tstabcomp", "--version", "REQUIRE_TSDUCK") {
        return;
    }
    let count = 260;
    let oracle = compile(&cat_xml(count), "cat-260");
    let ours = our_cat(count);
    assert_eq!(ours, oracle, "our CAT sections differ from TSDuck's bytes");
    let parsed: Vec<CatSection> = oracle
        .iter()
        .map(|bytes| CatSection::parse(bytes).expect("TSDuck CAT parses"))
        .collect();
    assert!(
        parsed
            .iter()
            .all(|s| s.version_number == parsed[0].version_number),
        "one version across TSDuck sections"
    );
    assert!(
        parsed
            .iter()
            .all(|s| s.last_section_number == parsed[0].last_section_number)
    );
    assert_eq!(oracle[0][0], CAT_TABLE_ID);
}
