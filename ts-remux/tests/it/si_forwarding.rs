//! EIT actual is forwarded with the identity fields rewritten and the CRC resealed, EIT other is
//! dropped, and TDT/TOT come verbatim from the nominated input. Real DVB-T capture, private tier.

use std::collections::BTreeSet;

use broadcast_core::damage::DamageKind;
use dvb_si::demux::{SiDemux, SiDemuxConfig};
use mpeg_ts::section::crc_ok;
use test_fixtures as fx;
use ts_remux::{InputId, Selection};

use crate::support::*;

const CBR: u64 = 38_000_000;
const CAPTURE: &str = "ts/france-tnt-uhf32-si-audio.ts";
const EIT_PID: u16 = 0x12;
const TIME_PID: u16 = 0x14;
const EIT_ACTUAL_PF: u8 = 0x4E;
const EIT_OTHER_PF: u8 = 0x4F;
const EIT_ACTUAL_SCHEDULE: std::ops::RangeInclusive<u8> = 0x50..=0x5F;
const EIT_OTHER_SCHEDULE: std::ops::RangeInclusive<u8> = 0x60..=0x6F;
const EVENTS_OFFSET: usize = 14;
const CRC_LEN: usize = 4;
const TDT: u8 = 0x70;
const TOT: u8 = 0x73;

fn sections(bytes: &[u8], pid: u16) -> Vec<Vec<u8>> {
    let mut demux = SiDemux::new(
        SiDemuxConfig::for_profile(broadcast_core::Profile::Headend)
            .with_gate_capacity(nz(1 << 16))
            .with_emit_repeats(true),
    );
    let mut out = Vec::new();
    for pkt in packets(bytes) {
        for ev in demux.feed(pkt) {
            if ev.pid().value() == pid {
                out.push(ev.bytes().to_vec());
            }
        }
    }
    out
}

#[test]
fn eit_actual_is_rewritten_other_is_dropped_and_the_time_tables_pass_verbatim() {
    let Some(path) = fx::require(CAPTURE, "ts-remux si forwarding") else {
        return;
    };
    let bytes = std::fs::read(path).expect("capture");
    let mut cfg = config(CBR);
    cfg.limits.max_queued_packets_per_input = nz(60_000);
    cfg.limits.pre_resolve_packets = 60_000;
    cfg.limits.max_si_queue_packets = nz(1 << 20);
    cfg.limits.max_pending_reports = nz(1 << 20);
    cfg.time_source = Some(InputId::new(0));
    cfg.transport_stream_id = 0x0777;
    let run = run_free(
        cfg,
        vec![(InputId::new(0), input(Selection::All), bytes.clone())],
    );

    let input_eit = sections(&bytes, EIT_PID);
    assert!(
        input_eit
            .iter()
            .any(|s| s[0] == EIT_OTHER_PF || EIT_OTHER_SCHEDULE.contains(&s[0])),
        "the capture has EIT other"
    );
    let out_eit = sections(&run.bytes, EIT_PID);
    assert!(!out_eit.is_empty());
    let si = read_si(&run.bytes);
    let services: BTreeSet<u16> = si.pat.iter().map(|(n, _)| *n).collect();
    let input_events: BTreeSet<Vec<u8>> = input_eit
        .iter()
        .map(|s| s[EVENTS_OFFSET..s.len() - CRC_LEN].to_vec())
        .collect();
    for s in &out_eit {
        assert!(
            s[0] == EIT_ACTUAL_PF || EIT_ACTUAL_SCHEDULE.contains(&s[0]),
            "table {:#x}",
            s[0]
        );
        assert!(crc_ok(s), "CRC resealed");
        assert!(services.contains(&u16::from_be_bytes([s[3], s[4]])));
        assert_eq!(
            u16::from_be_bytes([s[8], s[9]]),
            0x0777,
            "transport_stream_id rewritten"
        );
        assert!(
            input_events.contains(&s[EVENTS_OFFSET..s.len() - CRC_LEN]),
            "the events are the input's, untouched"
        );
    }
    assert!(
        run.damage
            .iter()
            .any(|d| d.kind() == DamageKind::MetadataSkipped)
    );

    let input_time: BTreeSet<Vec<u8>> = sections(&bytes, TIME_PID).into_iter().collect();
    let out_time = sections(&run.bytes, TIME_PID);
    assert!(out_time.iter().any(|s| s[0] == TDT || s[0] == TOT));
    for s in &out_time {
        assert!(input_time.contains(s), "TDT/TOT are verbatim");
    }
}

#[test]
fn without_a_time_source_no_time_table_is_forwarded() {
    let Some(path) = fx::require(CAPTURE, "ts-remux si forwarding") else {
        return;
    };
    let bytes = std::fs::read(path).expect("capture");
    let mut cfg = config(CBR);
    cfg.limits.max_queued_packets_per_input = nz(60_000);
    cfg.limits.pre_resolve_packets = 60_000;
    let run = run_free(cfg, vec![(InputId::new(0), input(Selection::All), bytes)]);
    assert!(sections(&run.bytes, TIME_PID).is_empty());
}
