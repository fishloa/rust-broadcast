//! `PES_packet_length` form round trip (issue #4234, ISO/IEC 13818-1 §2.4.3.7,
//! Table 2-21).
//!
//! `PES_packet_length = 0` is the unbounded form a broadcast encoder writes for
//! video; anything else is the exact length of the bytes after the field. Both
//! are whole packets, and a parsed packet must re-serialize to the form it
//! arrived in — otherwise a video PES muxed with the unbounded form cannot be
//! reproduced by this crate.
//!
//! ## Fixture
//! `fixtures/ts/h264-aac.ts`: a TSDuck-built transport stream whose video PID
//! carries the unbounded form and whose audio PID carries the exact form.

use mpeg_pes::{PesPacket, StreamId};
use std::collections::BTreeMap;

const TS: usize = 188;
const PES_FIXED: usize = 6;

fn pes_packets(ts: &[u8]) -> Vec<Vec<u8>> {
    let mut asms: BTreeMap<u16, mpeg_pes::PesAssembler> = BTreeMap::new();
    let mut out = Vec::new();
    for p in ts.chunks_exact(TS) {
        if p[0] != 0x47 {
            continue;
        }
        let pid = (u16::from(p[1] & 0x1F) << 8) | u16::from(p[2]);
        let pusi = p[1] & 0x40 != 0;
        let start = match (p[3] >> 4) & 3 {
            1 => 4,
            3 => 5 + usize::from(p[4]),
            _ => continue,
        };
        if start >= TS {
            continue;
        }
        if let Some(v) = asms
            .entry(pid)
            .or_insert_with(|| mpeg_pes::PesAssembler::new(1 << 24))
            .feed(pusi, &p[start..])
        {
            out.push(v);
        }
    }
    for (_, mut a) in asms {
        if let Some(v) = a.flush() {
            out.push(v);
        }
    }
    out
}

fn wire_length(raw: &[u8]) -> u16 {
    u16::from_be_bytes([raw[4], raw[5]])
}

/// The packet's bytes as the wire declared them: a bounded length ends the
/// packet, the unbounded form runs to the end of the reassembled unit.
fn declared(raw: &[u8]) -> &[u8] {
    match wire_length(raw) {
        0 => raw,
        l => &raw[..(PES_FIXED + usize::from(l)).min(raw.len())],
    }
}

fn reparse(raw: &[u8]) -> (PesPacket<'_>, Vec<u8>) {
    let packet = PesPacket::parse(declared(raw)).expect("fixture PES packet parses");
    let mut out = vec![0u8; packet.serialized_len()];
    let n = packet
        .serialize_into(&mut out)
        .expect("fixture PES packet serializes");
    out.truncate(n);
    (packet, out)
}

#[test]
fn a_real_unbounded_video_pes_round_trips_byte_identically() {
    let ts = test_fixtures::read("ts/h264-aac.ts");
    let packets = pes_packets(&ts);
    let unbounded: Vec<&[u8]> = packets
        .iter()
        .map(|raw| declared(raw))
        .filter(|raw| wire_length(raw) == 0 && StreamId::new(raw[3]).is_video())
        .collect();
    assert!(
        !unbounded.is_empty(),
        "fixture must carry an unbounded video PES"
    );
    for raw in unbounded {
        assert_eq!(reparse(raw).1, raw, "unbounded video PES round trip");
    }
}

#[test]
fn a_real_exact_audio_pes_round_trips_byte_identically() {
    let ts = test_fixtures::read("ts/h264-aac.ts");
    let packets = pes_packets(&ts);
    let exact: Vec<&[u8]> = packets
        .iter()
        .map(|raw| declared(raw))
        .filter(|raw| wire_length(raw) != 0 && StreamId::new(raw[3]).is_audio())
        .collect();
    assert!(!exact.is_empty(), "fixture must carry an exact audio PES");
    for raw in exact {
        assert_eq!(reparse(raw).1, raw, "exact audio PES round trip");
    }
}
