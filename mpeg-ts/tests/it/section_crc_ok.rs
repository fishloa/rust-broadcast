//! `section::crc_ok` over the sections of a real multiplex.

use mpeg_ts::TsPacket;
use mpeg_ts::pid::{Pid, well_known::PAT};
use mpeg_ts::section::crc_ok;
use mpeg_ts::ts::{SectionReassembler, TS_PACKET_SIZE};

fn sections_on(pid: Pid) -> Vec<Vec<u8>> {
    let bytes = test_fixtures::read("ts/france-tnt-pcr.ts");
    let mut reassembler = SectionReassembler::default();
    let mut out = Vec::new();
    for chunk in bytes.chunks_exact(TS_PACKET_SIZE) {
        let packet = TsPacket::parse(chunk).expect("aligned fixture packet");
        if packet.header.pid != pid {
            continue;
        }
        if let Some(payload) = packet.payload {
            reassembler.feed(payload, packet.header.pusi);
            while let Some(section) = reassembler.pop_section() {
                out.push(section.to_vec());
            }
        }
    }
    out
}

#[test]
fn every_real_pat_section_is_covered_and_a_flipped_byte_is_not() {
    let sections = sections_on(PAT);
    assert!(!sections.is_empty(), "the capture carries a PAT");
    for section in &sections {
        assert!(crc_ok(section), "a real PAT section carries a valid CRC");
        let mut flipped = section.clone();
        let last = flipped.len() - 1;
        flipped[last] ^= 0xFF;
        assert!(!crc_ok(&flipped));
        assert!(!crc_ok(&section[..section.len() - 1]), "one byte short");
    }
}

#[test]
fn a_section_with_trailing_bytes_is_covered_by_its_declared_length_only() {
    let mut section = sections_on(PAT).remove(0);
    section.extend_from_slice(&[0xFF, 0xFF]);
    assert!(crc_ok(&section));
}

#[test]
fn short_form_and_header_only_input_is_refused() {
    let short_form = [0x70, 0x30, 0x05, 0, 0, 0, 0, 0];
    assert!(!crc_ok(&short_form));
    assert!(!crc_ok(&[]));
    assert!(!crc_ok(&[0x00, 0xB0]));
}
