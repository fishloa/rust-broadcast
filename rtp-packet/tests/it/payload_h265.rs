//! `payload::h265` against the two real RFC 7798 captures in
//! `fixtures/rtp/hevc` (ffmpeg through MediaMTX and GPAC; PROVENANCE there)
//! and the RFC 7798 edge cases.

use broadcast_core::damage::{DamageKind, Severity};
use rtp_packet::Error;
use rtp_packet::payload::h265::{
    AccessUnit, AggregationUnit, FU_END_MASK, FU_START_MASK, FU_TYPE_MASK, NAL_LAYER_ID_MASK,
    NAL_TID_MASK, NAL_TYPE_AP, NAL_TYPE_FU, NAL_TYPE_IDR_N_LP, NAL_TYPE_IDR_W_RADL, NAL_TYPE_MASK,
    Payload, SpropParameterSets, ap, fmtp, fu, fu_payload, payload_header, reassemble,
    reassemble_reporting, reassemble_with_don, single,
};

const LEN_PREFIX: usize = 2;
const CAPTURE_PACKETS: usize = 189;
const CAPTURE_ACCESS_UNITS: usize = 75;
const SOURCE_ACCESS_UNITS: usize = 75;
const START_CODE: [u8; 3] = [0, 0, 1];

fn rtp(seq: u16, ts: u32, marker: bool, payload: &[u8]) -> Vec<u8> {
    let mut p = vec![0x80u8, if marker { 0x80 | 96 } else { 96 }];
    p.extend_from_slice(&seq.to_be_bytes());
    p.extend_from_slice(&ts.to_be_bytes());
    p.extend_from_slice(&[0, 0, 0, 0]);
    p.extend_from_slice(payload);
    p
}

fn rtpdump(name: &str) -> Option<Vec<Vec<u8>>> {
    let dump = test_fixtures::require_bytes(name, "payload_h265")?;
    let mut packets = Vec::new();
    let mut at = 0;
    while at < dump.len() {
        let len = usize::from(u16::from_be_bytes([dump[at], dump[at + 1]]));
        packets.push(dump[at + LEN_PREFIX..at + LEN_PREFIX + len].to_vec());
        at += LEN_PREFIX + len;
    }
    Some(packets)
}

/// The Annex B access units of `source.hevc`: NAL units grouped where a new
/// access unit starts (an AUD, or a VCL NAL unit after a VCL NAL unit, per
/// ITU-T H.265 §7.4.2.4.4).
fn source_access_units() -> Vec<Vec<Vec<u8>>> {
    let Some(bytes) = test_fixtures::require_bytes("rtp/hevc/source.hevc", "payload_h265") else {
        return Vec::new();
    };
    let mut nals: Vec<Vec<u8>> = Vec::new();
    let mut starts: Vec<usize> = Vec::new();
    let mut at = 0;
    while at + START_CODE.len() <= bytes.len() {
        if bytes[at..at + START_CODE.len()] == START_CODE {
            starts.push(at + START_CODE.len());
            at += START_CODE.len();
        } else {
            at += 1;
        }
    }
    for (n, &start) in starts.iter().enumerate() {
        let mut end = starts
            .get(n + 1)
            .map_or(bytes.len(), |&next| next - START_CODE.len());
        while end > start && bytes[end - 1] == 0 {
            end -= 1;
        }
        if end > start {
            nals.push(bytes[start..end].to_vec());
        }
    }
    let classify = |nal: &Vec<u8>| (nal[0] >> 1) & 0x3f;
    let mut units: Vec<Vec<Vec<u8>>> = Vec::new();
    let mut current: Vec<Vec<u8>> = Vec::new();
    for nal in nals {
        let unit_type = classify(&nal);
        if unit_type < 32 && current.iter().any(|prev| classify(prev) < 32) {
            units.push(core::mem::take(&mut current));
        }
        current.push(nal);
    }
    if !current.is_empty() {
        units.push(current);
    }
    units
}

const AUD_NUT: u8 = 35;

fn is_vcl(unit_type: u8) -> bool {
    unit_type < 32
}

#[test]
fn both_real_captures_reassemble_to_the_source_access_units() {
    let source = source_access_units();
    assert_eq!(source.len(), SOURCE_ACCESS_UNITS, "source.hevc units");
    for name in [
        "rtp/hevc/ffmpeg-hevc-bframes.rtpdump",
        "rtp/hevc/gpac-hevc-bframes.rtpdump",
    ] {
        let Some(packets) = rtpdump(name) else { return };
        assert_eq!(packets.len(), CAPTURE_PACKETS, "{name}");
        let reassembly = reassemble_reporting(&packets).expect("reassemble");
        assert!(reassembly.damage.is_empty(), "{name}: no damage");
        assert_eq!(reassembly.units.len(), CAPTURE_ACCESS_UNITS, "{name}");
        assert!(reassembly.units[0].is_sync, "{name}: opens on an IRAP");
        let rotations: Vec<usize> = (0..source.len())
            .filter(|&shift| {
                reassembly.units.iter().enumerate().all(|(i, au)| {
                    let want: Vec<&Vec<u8>> = source[(i + shift) % source.len()]
                        .iter()
                        .filter(|n| is_vcl((n[0] >> 1) & 0x3f))
                        .collect();
                    let got: Vec<&Vec<u8>> = au
                        .nals
                        .iter()
                        .filter(|n| is_vcl((n[0] >> 1) & 0x3f))
                        .collect();
                    got == want
                })
            })
            .collect();
        assert_eq!(rotations.len(), 1, "{name}: exactly one rotation matches");
    }
}

#[test]
fn an_ap_joins_three_units_and_unwraps_back() {
    let a = vec![0x40, 0x01, 0xAA];
    let b = vec![0x42, 0x01, 0xBB];
    let c = vec![0x44, 0x03, 0xCC];
    let units = [
        AggregationUnit::new(a.clone()),
        AggregationUnit::new(b.clone()),
        AggregationUnit::new(c.clone()),
    ];
    let payload = ap(&units, None).expect("AP");
    assert_eq!(payload[0] >> 1, NAL_TYPE_AP);
    assert_eq!(payload[1], 0x01, "TID 1, LayerId 0");
    let packets = [rtp(1, 100, true, &payload)];
    let aus = reassemble(&packets).expect("reassemble");
    assert_eq!(aus.len(), 1);
    assert_eq!(aus[0].nals, [a, b, c]);
}

#[test]
fn an_ap_header_takes_the_lowest_layer_and_tid() {
    let u1 = vec![0x40, 0x05, 0xAA];
    let u2 = vec![0x42, 0x11, 0xBB];
    let payload = ap(&[AggregationUnit::new(u1), AggregationUnit::new(u2)], None).expect("AP");
    let header = payload_header([payload[0], payload[1]]);
    assert_eq!(header.layer_id, 0);
    assert_eq!(header.tid, 1);
}

#[test]
fn an_ap_of_fewer_than_two_units_is_refused() {
    assert!(matches!(ap(&[], None), Err(Error::InvalidValue(_))));
    assert!(matches!(
        ap(&[AggregationUnit::new(vec![0x40, 0x01, 1])], None),
        Err(Error::InvalidValue(_))
    ));
}

#[test]
fn an_ap_length_past_the_end_is_damage_for_its_unit_only() {
    let good = vec![0x40, 0x01, 0xAA];
    let mut bad = ap(
        &[
            AggregationUnit::new(vec![0x40, 0x01, 0x11]),
            AggregationUnit::new(vec![0x40, 0x01, 0x22]),
        ],
        None,
    )
    .expect("AP");
    let last = bad.len();
    bad[last - 4..last - 2].copy_from_slice(&500u16.to_be_bytes());
    let packets = [
        rtp(1, 100, true, &good),
        rtp(2, 200, true, &bad),
        rtp(3, 300, true, &good),
    ];
    let reassembly = reassemble_reporting(&packets).expect("reassemble");
    let timestamps: Vec<u32> = reassembly.units.iter().map(|au| au.timestamp).collect();
    assert_eq!(timestamps, [100, 300], "neighbours intact");
    assert_eq!(reassembly.damage.len(), 1);
    assert_eq!(reassembly.damage[0].kind(), DamageKind::MediaUnitDropped);
    assert_eq!(reassembly.damage[0].severity(), Severity::Degraded);
    assert_eq!(reassembly.damage[0].location().ordinal(), Some(1));
}

type Named = (u32, bool, Vec<Vec<u8>>);

fn units_of(reassembly: &rtp_packet::payload::Reassembly<AccessUnit>) -> Vec<Named> {
    reassembly
        .units
        .iter()
        .map(|au| (au.timestamp, au.is_sync, au.nals.clone()))
        .collect()
}

/// One FU-fragmented IDR NAL (40 body bytes in 4 fragments of 10) at
/// timestamp 200, between two single-NAL units at timestamps 100 and 300.
fn fu_run() -> (Vec<u8>, Vec<Vec<u8>>) {
    let idr = {
        let mut nal = vec![0x26u8, 0x01];
        nal.extend((0..40u8).map(|i| i + 1));
        nal
    };
    let fragments = fu(&idr, 10).expect("fragments");
    assert_eq!(fragments.len(), 4);
    let packets: Vec<Vec<u8>> = fragments
        .iter()
        .map(|f| fu_payload(&idr, f, None).expect("payload"))
        .collect();
    (idr, packets)
}

#[test]
fn an_fu_with_its_start_lost_damages_its_unit_and_keeps_the_neighbours() {
    let (_, fu_packets) = fu_run();
    let (before, after) = (vec![0x40, 0x01, 0xAA], vec![0x40, 0x01, 0xBB]);
    let mut packets = vec![rtp(1, 100, true, &before)];
    for (n, payload) in fu_packets.iter().enumerate().skip(1) {
        let marker = n + 1 == fu_packets.len();
        packets.push(rtp(
            u16::try_from(n + 2).expect("seq"),
            200,
            marker,
            payload,
        ));
    }
    packets.push(rtp(10, 300, true, &after));
    let reassembly = reassemble_reporting(&packets).expect("reassemble");

    assert_eq!(
        units_of(&reassembly),
        [(100, false, vec![before]), (300, false, vec![after])],
        "the lost start costs the unit at 200 and nothing else"
    );
    // The gap (seq 1 lost) discards the unit under construction; the
    // continuation fragments at seq 3.. (timestamp 200) are orphans and add
    // no NAL, so the only damage is the gap.
    assert_eq!(reassembly.damage.len(), 1);
    assert_eq!(reassembly.damage[0].kind(), DamageKind::MediaUnitDropped);
    assert_eq!(reassembly.damage[0].location().ordinal(), Some(4));
}

#[test]
fn an_fu_with_its_middle_lost_damages_its_unit_and_keeps_the_neighbours() {
    let (idr, fu_packets) = fu_run();
    let (before, after) = (vec![0x40, 0x01, 0xAA], vec![0x40, 0x01, 0xBB]);
    let mut packets = vec![rtp(1, 100, true, &before)];
    let mut seq = 2u16;
    for (n, payload) in fu_packets.iter().enumerate() {
        if n == 2 {
            seq += 1;
            continue;
        }
        let marker = n + 1 == fu_packets.len();
        packets.push(rtp(seq, 200, marker, payload));
        seq += 1;
    }
    packets.push(rtp(seq, 300, true, &after));
    let reassembly = reassemble_reporting(&packets).expect("reassemble");
    let expected = [(100, false, vec![before]), (300, false, vec![after])];
    assert_eq!(units_of(&reassembly), expected);
    // Gap at n=2 discards the open FU run (damage at seq 4), and the
    // continuation at seq 4 is then an orphan (damage at seq 5).
    assert_eq!(reassembly.damage.len(), 2);
    let ordinals: Vec<Option<u64>> = reassembly
        .damage
        .iter()
        .map(|d| d.location().ordinal())
        .collect();
    assert_eq!(ordinals, [Some(3), Some(4)]);
    let _ = idr;
}

#[test]
fn an_fu_with_its_end_lost_damages_its_unit_and_keeps_the_neighbours() {
    let (_, fu_packets) = fu_run();
    let (before, after) = (vec![0x40, 0x01, 0xAA], vec![0x40, 0x01, 0xBB]);
    let mut packets = vec![rtp(1, 100, true, &before)];
    for (n, payload) in fu_packets.iter().enumerate().take(3) {
        packets.push(rtp(u16::try_from(n + 2).expect("seq"), 200, false, payload));
    }
    packets.push(rtp(6, 300, true, &after));
    let reassembly = reassemble_reporting(&packets).expect("reassemble");
    assert_eq!(
        units_of(&reassembly),
        [(100, false, vec![before]), (300, false, vec![after])]
    );
    assert_eq!(reassembly.damage.len(), 1);
    assert_eq!(reassembly.damage[0].kind(), DamageKind::MediaUnitDropped);
}

#[test]
fn an_fu_with_start_and_end_both_set_is_malformed() {
    let good = vec![0x40, 0x01, 0xAA];
    let bad = vec![
        (NAL_TYPE_FU << 1),
        0x01,
        FU_START_MASK | FU_END_MASK | 19,
        0xAA,
    ];
    let packets = [
        rtp(1, 100, true, &good),
        rtp(2, 200, true, &bad),
        rtp(3, 300, true, &good),
    ];
    let reassembly = reassemble_reporting(&packets).expect("reassemble");
    assert_eq!(
        units_of(&reassembly),
        [(100, false, vec![good.clone()]), (300, false, vec![good])]
    );
    assert_eq!(reassembly.damage.len(), 1);
    assert_eq!(reassembly.damage[0].location().ordinal(), Some(1));
}

#[test]
fn an_fu_preserves_layer_id_and_tid_through_its_fragments() {
    let mut nal = vec![(19 << 1) & NAL_TYPE_MASK, (5 << 3) | 3];
    nal.extend((0..30u8).map(|i| i + 1));
    let fragments = fu(&nal, 7).expect("fragments");
    assert!(fragments.len() > 1);
    for fragment in &fragments {
        let header = payload_header(fragment.header());
        assert_eq!(header.unit_type, NAL_TYPE_FU);
        assert_eq!(header.layer_id, 5);
        assert_eq!(header.tid, 3);
        assert_eq!(fragment.fu_header() & FU_TYPE_MASK, 19);
        assert_eq!(fragment.header()[1] & NAL_LAYER_ID_MASK, 5 << 3);
        assert_eq!(fragment.header()[1] & NAL_TID_MASK, 3);
    }
    let mut packets = Vec::new();
    let count = fragments.len();
    for (n, fragment) in fragments.iter().enumerate() {
        let payload = fu_payload(&nal, fragment, None).expect("payload");
        packets.push(rtp(
            u16::try_from(n + 1).expect("seq"),
            7,
            n + 1 == count,
            &payload,
        ));
    }
    let aus = reassemble(&packets).expect("reassemble");
    assert_eq!(aus.len(), 1);
    assert_eq!(aus[0].nals, [nal]);
    assert!(aus[0].is_sync, "IDR_W_RADL is an IRAP picture");
}

#[test]
fn a_single_nal_unit_packet_round_trips_and_flags_irap() {
    let idr = vec![(NAL_TYPE_IDR_W_RADL << 1), 0x01, 0xAB, 0xCD];
    let payload = single(&idr, None).expect("single");
    assert_eq!(payload, idr, "the payload is the NAL unit itself");
    let trailing = vec![(1 << 1), 0x01, 0x11, 0x22];
    let packets = [
        rtp(1, 90, true, &payload),
        rtp(2, 180, true, &single(&trailing, None).expect("single")),
    ];
    let aus = reassemble(&packets).expect("reassemble");
    assert_eq!(aus.len(), 2);
    assert!(aus[0].is_sync, "IDR_W_RADL");
    assert!(!aus[1].is_sync, "TRAIL_R");
    let idr_n_lp = vec![(NAL_TYPE_IDR_N_LP << 1), 0x01, 0x01];
    assert!(reassemble(&[rtp(1, 1, true, &idr_n_lp)]).expect("reassemble")[0].is_sync);
}

#[test]
fn don_reordering_restores_decoding_order() {
    let nals: Vec<Vec<u8>> = (0..4u8).map(|n| vec![0x02, 0x01, n]).collect();
    let don = |n: u16| single(&nals[usize::from(n)], Some(100 + n)).expect("single");
    let packets = [
        rtp(1, 1, false, &don(0)),
        rtp(2, 1, false, &don(2)),
        rtp(3, 1, false, &don(1)),
        rtp(4, 1, true, &don(3)),
    ];
    let reassembly = reassemble_with_don(&packets, 4, 8).expect("reassemble");
    assert!(reassembly.damage.is_empty());
    assert_eq!(reassembly.units.len(), 1, "damage={:?}", reassembly.damage);
    assert_eq!(reassembly.units[0].nals, nals);
}

#[test]
fn every_capture_payload_reparses_to_the_same_bytes_and_a_changed_field_changes_them() {
    let mut kinds = [0usize; 64];
    for name in [
        "rtp/hevc/ffmpeg-hevc-bframes.rtpdump",
        "rtp/hevc/gpac-hevc-bframes.rtpdump",
    ] {
        let Some(packets) = rtpdump(name) else { return };
        for packet in &packets {
            let header = <rtp_packet::RtpPacket as broadcast_core::Parse>::parse(packet)
                .expect("rtp header");
            let payload = header.payload;
            let parsed = Payload::parse(payload, false).expect("parse payload");
            assert_eq!(parsed.to_bytes().expect("serialize"), payload, "{name}");
            kinds[usize::from((payload[0] >> 1) & 0x3f)] += 1;
            let mut changed = parsed.clone();
            match &mut changed {
                Payload::Fragment { fu_header, .. } => *fu_header ^= FU_TYPE_MASK & 1,
                Payload::Aggregation { units, .. } => {
                    let first = units[0].nal().to_vec();
                    let mut flipped = first.clone();
                    flipped[1] ^= 1;
                    units[0] = AggregationUnit::new(flipped);
                }
                Payload::Single { body, .. } => body.push(0xEE),
                other => panic!("unexpected capture payload {other:?}"),
            }
            assert_ne!(
                changed.to_bytes().expect("serialize"),
                payload,
                "{name}: a changed field changes the bytes"
            );
        }
    }
    assert!(kinds[49] > 0 && kinds[48] > 0, "FU and AP both seen");
}

#[test]
fn the_fmtp_value_carries_the_rfc_7798_parameters() {
    let vps = [0x40u8, 0x01, 0x0C];
    let sps = [0x42u8, 0x01, 0x01];
    let pps = [0x44u8, 0x01, 0xC1];
    let (vs, ss, ps) = ([&vps[..]], [&sps[..]], [&pps[..]]);
    let sets = SpropParameterSets::new(&vs, &ss, &ps);
    let value = fmtp(96, &sets);
    assert!(value.starts_with("96; sprop-vps="), "{value}");
    assert!(value.contains("; sprop-sps="), "{value}");
    assert!(value.contains("; sprop-pps="), "{value}");
    let none = SpropParameterSets::none();
    assert_eq!(fmtp(96, &none), "96");
}
