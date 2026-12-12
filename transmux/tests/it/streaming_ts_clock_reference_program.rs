//! `DemuxEvent::ClockReference` attribution on multi-program TS (issue #1354).
//!
//! ISO/IEC 13818-1 §2.4.3.5 / §2.4.4.9: a program's PCRs ride the `PCR_PID`
//! its PMT names, and a multiplex has one independent clock per program. Before
//! #1354 `StreamingTsDemux` emitted a `ClockReference` for the PCR on *any*
//! PID and carried no program number — on the real Hot Bird capture that
//! included one stray PCR on PID 985 that no PMT names as a PCR_PID.
//!
//! The PAT and PMTs are parsed with `dvb-si`'s table parsers, so this test
//! reads the program/PCR_PID bindings through the same typed definitions the
//! demuxer uses rather than decoding section bytes a second time.
//!
//! Fixtures are real multi-program captures (France TNT UHF32: 5 programs;
//! Hot Bird MHP: 19), loaded through `test_fixtures` (private submodule; skip
//! only where it is not checked out).

use std::collections::{BTreeMap, BTreeSet};

use broadcast_core::Parse;
use dvb_si::tables::{pat::PatSection, pmt::PmtSection};
use mpeg_ts::ts::{SectionReassembler, TS_PACKET_SIZE, TsPacket};
use transmux::ts_demux::{DemuxEvent, StreamingTsDemux};

const PAT_PID: u16 = 0;
const NO_PCR_PID: u16 = 0x1FFF;

struct ProgramPcrPids {
    /// program_number -> PCR_PID (first PMT version seen).
    pcr_pid: BTreeMap<u16, u16>,
    /// Packet index by which every announced PMT had completed once.
    all_pmts_known_at: u64,
}

fn program_pcr_pids(data: &[u8]) -> ProgramPcrPids {
    let mut pat = SectionReassembler::default();
    let mut pmt_pids: BTreeMap<u16, u16> = BTreeMap::new(); // program -> pmt pid
    let mut pmt_reasm: BTreeMap<u16, SectionReassembler> = BTreeMap::new();
    let mut pcr_pid = BTreeMap::new();
    let mut all_known_at = 0u64;
    for (idx, raw) in data.chunks_exact(TS_PACKET_SIZE).enumerate() {
        let Ok(pkt) = TsPacket::parse(raw) else {
            continue;
        };
        let Some(payload) = pkt.payload else { continue };
        let pid = pkt.header.pid.value();
        if pid == PAT_PID {
            pat.feed(payload, pkt.header.pusi);
            while let Some(s) = pat.pop_section() {
                let Ok(table) = PatSection::parse(s.as_ref()) else {
                    continue;
                };
                for entry in table.programmes() {
                    let pid = entry.pid.value();
                    pmt_pids.insert(entry.program_number, pid);
                    pmt_reasm.entry(pid).or_default();
                }
            }
        } else if let Some(r) = pmt_reasm.get_mut(&pid) {
            r.feed(payload, pkt.header.pusi);
            while let Some(s) = r.pop_section() {
                let Ok(table) = PmtSection::parse(s.as_ref()) else {
                    continue;
                };
                let pcr = table.pcr_pid.value();
                if pcr_pid.insert(table.program_number, pcr).is_none()
                    && pcr_pid.len() == pmt_pids.len()
                {
                    all_known_at = idx as u64;
                }
            }
        }
    }
    assert_eq!(pcr_pid.len(), pmt_pids.len(), "every announced PMT seen");
    ProgramPcrPids {
        pcr_pid,
        all_pmts_known_at: all_known_at,
    }
}

struct Obs {
    pid: u16,
    packet_index: u64,
    program: Option<u16>,
}

fn clock_refs(data: &[u8]) -> Vec<Obs> {
    let mut demux = StreamingTsDemux::new(test_harness::collect::ts_limits());
    let mut out = Vec::new();
    for chunk in data.chunks(TS_PACKET_SIZE * 512 + 7) {
        demux.feed(chunk).expect("valid timing");
        while let Some(ev) = demux.poll_event() {
            if let DemuxEvent::ClockReference { provenance, .. } = ev {
                out.push(Obs {
                    pid: provenance
                        .pid
                        .expect("TS ClockReference carries a pid")
                        .value(),
                    packet_index: provenance.packet_index.expect("packet index"),
                    program: provenance.program_number,
                });
            }
        }
    }
    out
}

fn check(fixture: &str, min_programs: usize) -> Option<ProgramPcrPids> {
    let path = test_fixtures::require(fixture, "streaming_ts_clock_reference_program")?;
    let data = std::fs::read(path).unwrap();
    let o = program_pcr_pids(&data);
    assert!(
        o.pcr_pid.len() >= min_programs,
        "{fixture}: need a real multi-program capture, got {}",
        o.pcr_pid.len()
    );
    let pcr_pids: BTreeSet<u16> = o
        .pcr_pid
        .values()
        .copied()
        .filter(|p| *p != NO_PCR_PID)
        .collect();
    let obs = clock_refs(&data);

    // 1. Every attributed event is on exactly the PCR_PID its PMT names.
    for ob in &obs {
        if let Some(program) = ob.program {
            assert_eq!(
                o.pcr_pid.get(&program),
                Some(&ob.pid),
                "{fixture}: ClockReference attributed to program {program} on pid {} but its PMT PCR_PID is {:?}",
                ob.pid,
                o.pcr_pid.get(&program)
            );
        }
    }
    // 2. Past the point every PMT is known, nothing is unattributed and no
    //    PCR from a non-PCR_PID leaks (Hot Bird PID 985 carries one such PCR).
    for ob in obs
        .iter()
        .filter(|ob| ob.packet_index > o.all_pmts_known_at)
    {
        assert!(
            ob.program.is_some() && pcr_pids.contains(&ob.pid),
            "{fixture}: post-PMT ClockReference on pid {} (packet {}) is not from a program PCR_PID",
            ob.pid,
            ob.packet_index
        );
    }
    // 3. Every program's PCR_PID is observed with its own program number
    //    (one clock per program, no program silently lost).
    let attributed: BTreeSet<(u16, u16)> = obs
        .iter()
        .filter_map(|ob| ob.program.map(|p| (p, ob.pid)))
        .collect();
    for (program, pid) in o.pcr_pid.iter().filter(|(_, p)| **p != NO_PCR_PID) {
        assert!(
            attributed.contains(&(*program, *pid)),
            "{fixture}: program {program} (PCR_PID {pid}) never produced a ClockReference"
        );
    }
    eprintln!(
        "{fixture}: {} programs, {} PCR pids, {} events, {} pre-PMT unattributed",
        o.pcr_pid.len(),
        pcr_pids.len(),
        obs.len(),
        obs.iter().filter(|ob| ob.program.is_none()).count()
    );
    Some(o)
}

#[test]
fn france_tnt_five_programs() {
    check("ts/france-tnt-uhf32-si-audio.ts", 5);
}

#[test]
fn hotbird_many_programs_no_stray_pcr_pid() {
    // The measured defect: PID 985 carries exactly one PCR (packet 68185) and
    // no PMT names it as a PCR_PID; it used to surface as a ClockReference.
    // `check` step 2 rejects it once every PMT is known, which the premise
    // below guarantees for packet 68185.
    let Some(o) = check("ts/hotbird-mhp-si.ts", 10) else {
        return;
    };
    assert!(!o.pcr_pid.values().any(|p| *p == 985));
    assert!(o.all_pmts_known_at < 68185);
}
