//! Hostile Transport Stream inputs against the caller's byte bounds
//! (audit R9-6): the bounds hold what the demuxer actually allocates, not the
//! payload bytes it was told about, and a total spans every PID.
//!
//! `test_alloc::ThreadCapped` makes each bound a hard gate: an allocation that
//! would push this thread's live bytes over [`BUDGET`] returns null and aborts
//! the test, so a bound that counts the wrong thing fails here instead of
//! swapping the machine.
#![cfg(feature = "std")]

use core::num::NonZeroUsize;
use test_alloc::ThreadCapped;
use transmux::{DemuxEvent, StreamingTsDemux, TsDemuxLimits};

const BUDGET: usize = 40 << 20;

#[global_allocator]
static ALLOC: ThreadCapped<BUDGET> = ThreadCapped::new();

const PACKET: usize = 188;
const MIB: usize = 1 << 20;
const PAT_PID: u16 = 0;
const FIRST_PMT_PID: u16 = 0x0100;
const FIRST_ES_PID: u16 = 0x0400;
const ES_PER_PROGRAMME: usize = 100;
const PES_PIDS: usize = 4000;
const ROUNDS: usize = 3;
const MPEG_AUDIO: u8 = 0x04;
const AVC: u8 = 0x1B;
const PES_TOTAL_LIMIT: usize = 8 * MIB;
const BACKLOG_PID_LIMIT: usize = MIB;
const TINY_AUS: usize = 400_000;
const BYTE_CAP_RUNAWAY: usize = 100 * MIB;

fn limits() -> TsDemuxLimits {
    TsDemuxLimits::for_profile(broadcast_core::Profile::Headend)
        .with_max_pes_unit_bytes(NonZeroUsize::new(4 * MIB).expect("non-zero"))
        .with_max_probe_backlog_bytes(BACKLOG_PID_LIMIT)
        .with_max_probe_backlog_total_bytes(4 * MIB)
        .with_max_unattributed_bytes(MIB)
        .with_max_degraded_events(1024)
        .with_max_programs(512)
        .with_max_es_pids(8192)
        .with_max_pes_total_bytes(PES_TOTAL_LIMIT)
        .with_damaged_units(transmux::UnitLossPolicy::Drop)
}

fn packet(pid: u16, pusi: bool, cc: u8, payload: &[u8]) -> [u8; PACKET] {
    let mut p = [0xFFu8; PACKET];
    p[0] = 0x47;
    p[1] = ((pid >> 8) as u8 & 0x1F) | if pusi { 0x40 } else { 0 };
    p[2] = pid as u8;
    let room = PACKET - 4;
    if payload.len() >= room {
        p[3] = 0x10 | (cc & 0x0F);
        p[4..].copy_from_slice(&payload[..room]);
    } else {
        p[3] = 0x30 | (cc & 0x0F);
        let af_len = room - 1 - payload.len();
        p[4] = af_len as u8;
        if af_len > 0 {
            p[5] = 0;
        }
        p[PACKET - payload.len()..].copy_from_slice(payload);
    }
    p
}

fn section_packets(pid: u16, table_id: u8, ext: u16, body: &[u8]) -> Vec<u8> {
    let mut s = vec![table_id];
    let len = (5 + body.len() + 4) as u16;
    s.push(0xB0 | (len >> 8) as u8);
    s.push(len as u8);
    s.extend_from_slice(&ext.to_be_bytes());
    s.extend_from_slice(&[0xC1, 0, 0]);
    s.extend_from_slice(body);
    let crc = broadcast_common::crc32_mpeg2::compute(&s);
    s.extend_from_slice(&crc.to_be_bytes());
    let mut payload = vec![0u8];
    payload.extend_from_slice(&s);
    let mut out = Vec::new();
    for (i, chunk) in payload.chunks(PACKET - 4).enumerate() {
        out.extend_from_slice(&packet(pid, i == 0, i as u8, chunk));
    }
    out
}

fn tables(es_pids: usize, stream_type: u8) -> Vec<u8> {
    let programmes = es_pids.div_ceil(ES_PER_PROGRAMME);
    let mut pat = Vec::new();
    for i in 0..programmes {
        pat.extend_from_slice(&((i + 1) as u16).to_be_bytes());
        pat.extend_from_slice(&(0xE000 | (FIRST_PMT_PID + i as u16)).to_be_bytes());
    }
    let mut out = section_packets(PAT_PID, 0, 1, &pat);
    for i in 0..programmes {
        let first = i * ES_PER_PROGRAMME;
        let last = (first + ES_PER_PROGRAMME).min(es_pids);
        let mut body = Vec::new();
        body.extend_from_slice(&(0xE000 | (FIRST_ES_PID + first as u16)).to_be_bytes());
        body.extend_from_slice(&0xF000u16.to_be_bytes());
        for e in first..last {
            body.push(stream_type);
            body.extend_from_slice(&(0xE000 | (FIRST_ES_PID + e as u16)).to_be_bytes());
            body.extend_from_slice(&0xF000u16.to_be_bytes());
        }
        out.extend(section_packets(
            FIRST_PMT_PID + i as u16,
            2,
            (i + 1) as u16,
            &body,
        ));
    }
    out
}

fn drain(demux: &mut StreamingTsDemux) -> usize {
    let mut limit_reports = 0;
    while let Some(event) = demux.poll_event() {
        if let DemuxEvent::Damage(damage) = event
            && damage.kind() == broadcast_core::damage::DamageKind::LimitReached
        {
            limit_reports += 1;
        }
    }
    limit_reports
}

#[test]
fn thousands_of_pids_each_announcing_a_large_pes_stay_under_the_total() {
    let mut demux = StreamingTsDemux::new(limits());
    demux.feed(&tables(PES_PIDS, MPEG_AUDIO)).expect("tables");
    let mut reports = drain(&mut demux);
    let announcing = [0x00, 0x00, 0x01, 0xC0, 0xFF, 0xF0, 0x80, 0x00, 0x00];
    for round in 0..ROUNDS {
        for pid in 0..PES_PIDS {
            let p = packet(FIRST_ES_PID + pid as u16, true, round as u8, &announcing);
            demux.feed(&p).expect("announce");
        }
        reports += drain(&mut demux);
    }
    assert!(
        reports > 0,
        "units dropped for the total are reported as damage"
    );
}

#[test]
fn a_flood_of_one_byte_access_units_stays_under_the_probe_backlog() {
    let mut demux = StreamingTsDemux::new(limits());
    demux.feed(&tables(1, AVC)).expect("tables");
    drain(&mut demux);
    let mut cc = 0u8;
    for _ in 0..TINY_AUS {
        let pes = [0x00, 0x00, 0x01, 0xE0, 0x00, 0x00, 0x80, 0x00, 0x00, 0xAA];
        let p = packet(FIRST_ES_PID, true, cc, &pes);
        cc = cc.wrapping_add(1);
        demux.feed(&p).expect("access unit");
        if cc == 0 {
            drain(&mut demux);
        }
    }
    drain(&mut demux);
}

#[test]
fn a_pes_that_never_ends_stays_under_the_unit_cap() {
    let mut demux = StreamingTsDemux::new(limits());
    demux.feed(&tables(1, AVC)).expect("tables");
    drain(&mut demux);
    let start = [0x00, 0x00, 0x01, 0xE0, 0x00, 0x00, 0x80, 0x00, 0x00];
    demux
        .feed(&packet(FIRST_ES_PID, true, 0, &start))
        .expect("start");
    let filler = [0xAAu8; PACKET - 4];
    for n in 0..BYTE_CAP_RUNAWAY / filler.len() {
        let p = packet(FIRST_ES_PID, false, (n + 1) as u8, &filler);
        demux.feed(&p).expect("continuation");
        if n % 4096 == 0 {
            drain(&mut demux);
        }
    }
}
