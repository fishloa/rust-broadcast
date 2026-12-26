//! `nal_units` counts what reassembly takes from a payload, and the cost a reader charges
//! for the units of a real access unit (`NAL_UNIT_OVERHEAD` each) is a small part of the
//! limit it is charged against (#5206).

use broadcast_core::Parse;
use rtp_packet::RtpPacket;
use rtp_packet::payload::NAL_UNIT_OVERHEAD;
use rtp_packet::payload::{h264, h265};

const LEN_PREFIX: usize = 2;
const MAX_AU_BYTES: usize = 64 << 20;
const STAP_A_UNITS: usize = 40;

fn rtpdump(name: &str, who: &str) -> Option<Vec<Vec<u8>>> {
    let dump = test_fixtures::require_bytes(name, who)?;
    let mut packets = Vec::new();
    let mut at = 0;
    while at < dump.len() {
        let len = usize::from(u16::from_be_bytes([dump[at], dump[at + 1]]));
        packets.push(dump[at + LEN_PREFIX..at + LEN_PREFIX + len].to_vec());
        at += LEN_PREFIX + len;
    }
    Some(packets)
}

struct Seen {
    units: usize,
    cost: usize,
}

fn check(
    packets: &[Vec<u8>],
    counted: fn(&[u8]) -> usize,
    units_of_reassembly: Vec<usize>,
) -> Seen {
    let mut per_au = Vec::new();
    let (mut units, mut bytes) = (0usize, 0usize);
    for packet in packets {
        let hdr = RtpPacket::parse(packet).expect("rtp");
        units += counted(hdr.payload);
        bytes += packet.len();
        if hdr.marker {
            per_au.push((units, bytes));
            (units, bytes) = (0, 0);
        }
    }
    assert_eq!(
        per_au.iter().map(|(u, _)| *u).collect::<Vec<_>>(),
        units_of_reassembly,
        "nal_units of each unit's packets is the number of NAL units reassembled"
    );
    Seen {
        units: per_au.iter().map(|(u, _)| *u).max().unwrap_or(0),
        cost: per_au
            .iter()
            .map(|(u, b)| b + u * NAL_UNIT_OVERHEAD)
            .max()
            .unwrap_or(0),
    }
}

fn report(name: &str, seen: &Seen) {
    println!(
        "{name}: most NAL units in an access unit {}, largest charge {} bytes, {} per mille of {MAX_AU_BYTES}",
        seen.units,
        seen.cost,
        seen.cost * 1000 / MAX_AU_BYTES
    );
    assert!(seen.cost < MAX_AU_BYTES / 100, "{name}: {}", seen.cost);
}

#[test]
fn real_h264_captures_stay_far_below_the_limit() {
    for name in [
        "rtp/ippp.rtpdump",
        "rtp/ibbbp-pyramid.rtpdump",
        "rtp/ibbbp-nopyramid.rtpdump",
    ] {
        let Some(packets) = rtpdump(name, "nal_units") else {
            continue;
        };
        let aus = h264::reassemble(&packets).expect("reassemble");
        let seen = check(
            &packets,
            h264::nal_units,
            aus.iter().map(|au| au.nals.len()).collect(),
        );
        report(name, &seen);
    }
}

#[test]
fn real_h265_captures_stay_far_below_the_limit() {
    for name in [
        "rtp/hevc/ffmpeg-hevc-bframes.rtpdump",
        "rtp/hevc/gpac-hevc-bframes.rtpdump",
    ] {
        let Some(packets) = rtpdump(name, "nal_units") else {
            continue;
        };
        let aus = h265::reassemble(&packets).expect("reassemble");
        let seen = check(
            &packets,
            h265::nal_units,
            aus.iter().map(|au| au.nals.len()).collect(),
        );
        report(name, &seen);
    }
}

#[test]
fn an_aggregate_counts_its_units_and_a_fragment_run_one() {
    let nals: Vec<Vec<u8>> = (0..STAP_A_UNITS).map(|_| vec![0x41, 0x9A]).collect();
    let stap = h264::stap_a(&nals).expect("stap");
    assert_eq!(h264::nal_units(&stap), STAP_A_UNITS);
    let frags = h264::fu_a(&[0x65, 1, 2, 3, 4, 5, 6, 7, 8], 4).expect("fu");
    let total: usize = frags
        .iter()
        .map(|f| h264::nal_units(&[f.indicator, f.header]))
        .sum();
    assert_eq!(total, 1);
    assert_eq!(h264::nal_units(&[]), 0);
}
