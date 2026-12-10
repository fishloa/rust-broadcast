//! Multi-section input PAT must be treated as one table, including version changes.

use broadcast_core::traits::Serialize;
use dvb_si::descriptors::DescriptorLoop;
use dvb_si::tables::SectionVersion;
use dvb_si::tables::pat::{PatEntry, PatSection};
use dvb_si::tables::pmt::PmtSection;
use dvb_si::tables::psi_split::{PAT_ENTRY_BYTES, PAT_SECTION_FIXED_BYTES, split_psi_loop};
use mpeg_ts::mux::SectionPacketiser;
use mpeg_ts::pid::Pid;
use test_fixtures as fx;
use ts_remux::{Event, InputId, PidAllocator, Selection};

use crate::support::{config, input, run_free};

fn pmt_packets(program: u16, pid: Pid) -> Vec<[u8; 188]> {
    let pmt = PmtSection::new(
        program,
        SectionVersion::new(0, true, 0, 0),
        Pid::from_const(0x1FFF),
        DescriptorLoop::new(&[]),
        Vec::new(),
    )
    .try_to_bytes()
    .expect("PMT serializes");
    SectionPacketiser::new(pid)
        .packetise(&[&pmt])
        .into_iter()
        .map(|packet| {
            let mut bytes = [0u8; 188];
            bytes.copy_from_slice(&packet);
            bytes
        })
        .collect()
}

fn pat_packets(version: u8) -> Vec<[u8; 188]> {
    let entries: Vec<PatEntry> = (1000..=1259u16)
        .map(|program| {
            PatEntry::new(program, Pid::from_const(0x1000 + program - 1000))
        })
        .collect();
    let sections: Vec<Vec<u8>> = split_psi_loop(
        &entries,
        PAT_SECTION_FIXED_BYTES,
        |_| PAT_ENTRY_BYTES,
        |slice, number, last| {
            PatSection::new(0x0042, version, true, number, last, slice.to_vec()).try_to_bytes()
        },
    )
    .expect("PAT splits");
    assert_eq!(sections.len(), 2);
    let mut packets = Vec::new();
    for section in sections {
        for packet in SectionPacketiser::new(Pid::from_const(0)).packetise(&[&section]) {
            let mut bytes = [0u8; 188];
            bytes.copy_from_slice(&packet);
            packets.push(bytes);
        }
    }
    packets
}

#[test]
fn a_split_pat_version_change_does_not_remove_or_remap_programmes() {
    let mut stream: Vec<u8> = fx::read("ts/gulli-opengop.ts");
    for packet in pat_packets(0) {
        stream.extend_from_slice(&packet);
    }
    for program in 1000..=1259u16 {
        for packet in pmt_packets(program, Pid::from_const(0x1000 + program - 1000)) {
            stream.extend_from_slice(&packet);
        }
    }
    for packet in pat_packets(1) {
        stream.extend_from_slice(&packet);
    }

    let mut cfg = config(38_000_000);
    cfg.pid_alloc = PidAllocator::new(Pid::from_const(0x0100), Pid::from_const(0x0FFF))
        .expect("allocation range");
    cfg.limits = cfg.limits.with_max_programmes(crate::support::nz(300));
    let run = run_free(
        cfg,
        vec![(InputId::new(0), input(Selection::All), stream)],
    );

    let removed: Vec<&Event> = run
        .events
        .iter()
        .filter(|event| match event {
            Event::ProgrammeRemoved {
                input_programme, ..
            } => (1000..=1259).contains(input_programme),
            _ => false,
        })
        .collect();
    let unmapped: Vec<&Event> = run
        .events
        .iter()
        .filter(|event| match event {
            Event::PidUnmapped { from, .. } => {
                (0x1000..=0x1104).contains(&from.value())
            }
            _ => false,
        })
        .collect();
    let added = run
        .events
        .iter()
        .filter(|event| match event {
            Event::ProgrammeAdded {
                input_programme, ..
            } => (1000..=1259).contains(input_programme),
            _ => false,
        })
        .count();
    assert!(removed.is_empty(), "PAT version change removed programmes: {removed:?}");
    assert_eq!(added, 260, "each new programme is added once");
    assert!(unmapped.is_empty(), "no output PID was released: {unmapped:?}");
}
