//! H.265 reassembly from hand-written RFC 7798 payloads: every expected value
//! is worked out from the RFC's figures, none from this crate's builders.

use broadcast_core::damage::{DamageKind, Severity};
use rtp_packet::payload::Reassembly;
use rtp_packet::payload::h265::{AccessUnit, reassemble_reporting};

const BEFORE: [u8; 3] = [0x02, 0x01, 0xAA];
const AFTER: [u8; 3] = [0x02, 0x01, 0xBB];

fn rtp(seq: u16, ts: u32, marker: bool, payload: &[u8]) -> Vec<u8> {
    let mut p = vec![0x80u8, if marker { 0xE0 } else { 0x60 }];
    p.extend_from_slice(&seq.to_be_bytes());
    p.extend_from_slice(&ts.to_be_bytes());
    p.extend_from_slice(&[0, 0, 0, 0]);
    p.extend_from_slice(payload);
    p
}

fn run(packets: &[Vec<u8>]) -> Reassembly<AccessUnit> {
    reassemble_reporting(packets).expect("reassemble")
}

fn units(reassembly: &Reassembly<AccessUnit>) -> Vec<(u32, bool, Vec<Vec<u8>>)> {
    reassembly
        .units
        .iter()
        .map(|au| (au.timestamp, au.is_sync, au.nals.clone()))
        .collect()
}

fn ordinals(reassembly: &Reassembly<AccessUnit>) -> Vec<Option<u64>> {
    for report in &reassembly.damage {
        assert_eq!(report.kind(), DamageKind::MediaUnitDropped);
        assert_eq!(report.severity(), Severity::Degraded);
    }
    reassembly
        .damage
        .iter()
        .map(|d| d.location().ordinal())
        .collect()
}

fn neighbours() -> Vec<(u32, bool, Vec<Vec<u8>>)> {
    vec![
        (100, false, vec![BEFORE.to_vec()]),
        (300, false, vec![AFTER.to_vec()]),
    ]
}

/// The one NAL unit list `payload` yields as a whole access unit.
fn nals_of(payload: &[u8]) -> Vec<Vec<u8>> {
    let reassembly = run(&[rtp(1, 100, true, payload)]);
    assert!(reassembly.damage.is_empty(), "{:?}", reassembly.damage);
    assert_eq!(reassembly.units.len(), 1);
    reassembly.units[0].nals.clone()
}

/// RFC 7798 §4.4.4 Figure 11, a 3-octet PHES with a TSCI: payload header `0
/// 110010 000000 001`, then `A` 0, `cType` 19, `PHSsize` 3, `F0..2` 100, `Y` 0:
/// `0 010011 00011 100 0`.
#[test]
fn a_paci_carrying_a_single_nal_unit_is_unwrapped() {
    let payload = [0x64, 0x01, 0x26, 0x38, 0xA1, 0xA2, 0xC0, 0xDE, 0xAD, 0xBE];
    assert_eq!(nals_of(&payload), [[0x26, 0x01, 0xDE, 0xAD, 0xBE]]);
}

/// `LayerId` 33 and `TID` 3 come from the PACI's header, `F` from `A`:
/// `0 110010 100001 011`, `1 000001 00000 000 0`; the NAL unit header is
/// `1 000001 100001 011`.
#[test]
fn a_paci_restores_f_layer_id_and_tid() {
    assert_eq!(
        nals_of(&[0x65, 0x0B, 0x82, 0x00, 0xF7]),
        [[0x83, 0x0B, 0xF7]]
    );
}

/// `cType` 48: `0 110000 00000 000 0`.
#[test]
fn a_paci_carrying_an_ap_is_unwrapped() {
    let payload = [
        0x64, 0x01, 0x60, 0x00, 0x00, 0x03, 0x40, 0x01, 0xAA, 0x00, 0x04, 0x42, 0x01, 0xBB, 0xCC,
    ];
    assert_eq!(
        nals_of(&payload),
        [vec![0x40, 0x01, 0xAA], vec![0x42, 0x01, 0xBB, 0xCC]]
    );
}

/// `cType` 49 with `PHSsize` 1 (`0 110001 00001 000 0`), then the FU header.
#[test]
fn a_paci_carrying_an_fu_is_unwrapped() {
    let packets = [
        rtp(
            1,
            100,
            false,
            &[0x64, 0x01, 0x62, 0x10, 0xFF, 0x93, 0x81, 2],
        ),
        rtp(2, 100, true, &[0x64, 0x01, 0x62, 0x10, 0xFF, 0x53, 3]),
    ];
    let reassembly = run(&packets);
    assert_eq!(
        units(&reassembly),
        [(100, true, vec![vec![0x26, 0x01, 0x81, 2, 3]])]
    );
}

/// RFC 7798 §4.4.4: a PACI must not be aggregated or carry another PACI.
/// `0x64` repeated is a PACI in a PACI at every offset, so a reader that
/// recurses runs out of stack.
#[test]
fn a_nested_paci_is_refused_without_recursion() {
    let mut payload = vec![0x64, 0x01];
    payload.resize(usize::from(u16::MAX), 0x64);
    for payload in [&payload[..], &[0x64, 0x01, 0x64, 0x00, 0x26, 0x00, 1]] {
        let reassembly = run(&[rtp(1, 100, true, payload)]);
        assert!(reassembly.units.is_empty());
        assert_eq!(ordinals(&reassembly), [Some(0)]);
    }
}

/// `LayerId` is six bits, its top one in the first octet (RFC 7798 §1.1.4):
/// `0 000001 100001 001` is `03 09`; the FU header has Type 49: `63 09`.
#[test]
fn a_fragmented_nal_unit_keeps_a_layer_id_above_31() {
    let packets = [
        rtp(1, 100, false, &[0x63, 0x09, 0x81, 0x81, 2]),
        rtp(2, 100, true, &[0x63, 0x09, 0x41, 3]),
    ];
    assert_eq!(
        units(&run(&packets)),
        [(100, false, vec![vec![0x03, 0x09, 0x81, 2, 3]])]
    );
}

/// Every malformed payload costs its whole access unit, the slices around it
/// included, and nothing of its neighbours.
#[test]
fn a_malformed_payload_discards_its_whole_access_unit() {
    let cases: [(&str, &[u8]); 9] = [
        ("one octet", &[0x26]),
        ("FU without a header", &[0x62, 0x01]),
        ("FU without a body", &[0x62, 0x01, 0x93]),
        ("FU with S and E", &[0x62, 0x01, 0xD3, 1]),
        ("FU of an FU", &[0x62, 0x01, 0xB1, 1, 2]),
        ("AP without units", &[0x60, 0x01]),
        ("PACI without fields", &[0x64, 0x01, 0x26]),
        (
            "PACI shorter than its PHES",
            &[0x64, 0x01, 0x26, 0x30, 1, 2],
        ),
        ("type 51", &[0x66, 0x01, 1]),
    ];
    for (name, bad) in cases {
        let packets = [
            rtp(1, 100, true, &BEFORE),
            rtp(2, 200, false, &[0x26, 0x01, 0x11]),
            rtp(3, 200, false, bad),
            rtp(4, 200, true, &[0x26, 0x01, 0x33]),
            rtp(5, 300, true, &AFTER),
        ];
        let reassembly = run(&packets);
        assert_eq!(units(&reassembly), neighbours(), "{name}");
        assert_eq!(ordinals(&reassembly), [Some(2)], "{name}");
    }
}

/// RFC 7798 §4.4.2 makes an AP of fewer than two units the sender's error; the receiver keeps
/// the units that read, with the slices around them, and reports the packet.
#[test]
fn an_aggregation_packet_that_breaks_the_rules_keeps_the_units_that_parsed() {
    type Case<'a> = (&'a str, &'a [u8], &'a [&'a [u8]]);
    let cases: [Case<'_>; 6] = [
        (
            "one unit",
            &[0x60, 0x01, 0, 3, 0x02, 0x01, 1],
            &[&[2, 1, 1]],
        ),
        (
            "one trailing zero",
            &[0x60, 1, 0, 2, 2, 1, 0, 2, 3, 1, 0],
            &[&[2, 1], &[3, 1]],
        ),
        (
            "half a size",
            &[0x60, 0x01, 0, 2, 0x02, 0x01, 0],
            &[&[2, 1]],
        ),
        (
            "past the end",
            &[0x60, 1, 0, 2, 2, 1, 0, 9, 2, 1],
            &[&[2, 1]],
        ),
        (
            "a one-octet unit",
            &[0x60, 1, 0, 2, 2, 1, 0, 1, 2],
            &[&[2, 1]],
        ),
        (
            "an AP in an AP",
            &[0x60, 1, 0, 2, 2, 1, 0, 3, 0x60, 1, 0],
            &[&[2, 1]],
        ),
    ];
    for (name, bad, kept) in cases {
        let packets = [
            rtp(1, 100, true, &BEFORE),
            rtp(2, 200, false, &[0x26, 0x01, 0x11]),
            rtp(3, 200, false, bad),
            rtp(4, 200, true, &[0x26, 0x01, 0x33]),
            rtp(5, 300, true, &AFTER),
        ];
        let reassembly = run(&packets);
        let mut want_nals = vec![vec![0x26, 0x01, 0x11]];
        want_nals.extend(kept.iter().map(|unit| unit.to_vec()));
        want_nals.push(vec![0x26, 0x01, 0x33]);
        let mut want = neighbours();
        want.insert(1, (200, true, want_nals));
        assert_eq!(units(&reassembly), want, "{name}");
        assert_eq!(reassembly.damage.len(), 1, "{name}");
        let report = &reassembly.damage[0];
        assert_eq!(report.kind(), DamageKind::MediaUnitDamaged, "{name}");
        assert_eq!(report.severity(), Severity::Degraded, "{name}");
        assert_eq!(report.location().ordinal(), Some(2), "{name}");
    }
}

/// An IDR in four FU packets at timestamp 200 between two whole units, with
/// the fragments in `lost` missing.
fn with_lost_fragments(lost: &[usize]) -> Reassembly<AccessUnit> {
    let fragments: [&[u8]; 4] = [
        &[0x62, 0x01, 0x93, 1],
        &[0x62, 0x01, 0x13, 2],
        &[0x62, 0x01, 0x13, 3],
        &[0x62, 0x01, 0x53, 4],
    ];
    let mut packets = vec![rtp(1, 100, true, &BEFORE)];
    packets.extend(
        fragments
            .iter()
            .enumerate()
            .filter(|(n, _)| !lost.contains(n))
            .map(|(n, payload)| rtp(2 + n as u16, 200, n == 3, payload)),
    );
    packets.push(rtp(6, 300, true, &AFTER));
    run(&packets)
}

/// Each loss is reported once, at the packet that follows the gap, and never
/// at a later packet of a good unit.
#[test]
fn a_lost_fragment_costs_its_unit_and_is_reported_once_where_the_gap_shows() {
    let whole = with_lost_fragments(&[]);
    assert_eq!(whole.units.len(), 3);
    assert_eq!(
        units(&whole)[1],
        (200, true, vec![vec![0x26, 0x01, 1, 2, 3, 4]])
    );
    assert!(whole.damage.is_empty());
    for (lost, at) in [
        (&[0][..], 1),
        (&[1], 2),
        (&[2], 3),
        (&[3], 4),
        (&[0, 1], 1),
        (&[1, 2], 2),
    ] {
        let reassembly = with_lost_fragments(lost);
        assert_eq!(units(&reassembly), neighbours(), "lost {lost:?}");
        assert_eq!(ordinals(&reassembly), [Some(at)], "lost {lost:?}");
    }
}

/// Joining in the middle of a fragmented NAL unit is not a loss: no packet is
/// missing from what was received.
#[test]
fn a_run_that_opens_inside_a_nal_unit_costs_its_unit_and_ends_at_the_marker() {
    let packets = [
        rtp(1, 100, false, &[0x62, 0x01, 0x13, 1]),
        rtp(2, 100, true, &[0x62, 0x01, 0x53, 2]),
        rtp(3, 200, false, &BEFORE),
        rtp(4, 200, true, &AFTER),
    ];
    let reassembly = run(&packets);
    assert_eq!(
        units(&reassembly),
        [(200, false, vec![BEFORE.to_vec(), AFTER.to_vec()])]
    );
    assert_eq!(ordinals(&reassembly), [Some(0)]);
}

/// IRAP pictures are types 16 to 23 (ITU-T H.265 Table 7-1), BLA and CRA
/// included.
#[test]
fn exactly_the_irap_types_are_sync_units() {
    for unit_type in 0..48u8 {
        let nal = [unit_type << 1, 0x01, 0x80];
        let reassembly = run(&[rtp(1, 100, true, &nal)]);
        assert_eq!(
            units(&reassembly),
            [(100, (16..=23).contains(&unit_type), vec![nal.to_vec()])],
            "type {unit_type}"
        );
    }
}

/// A finished FU run leaves no run open: a gap after it, before the next timestamp, costs
/// nothing, so the run's unit comes back whole and nothing is reported.
#[test]
fn a_gap_after_a_finished_fragment_run_costs_the_unit_whose_marker_it_took() {
    let packets = [
        rtp(0, 100, true, &BEFORE),
        rtp(1, 200, false, &[0x62, 0x01, 0x93, 0x81]),
        rtp(2, 200, false, &[0x62, 0x01, 0x53, 2]),
        rtp(4, 300, true, &AFTER),
    ];
    let reassembly = run(&packets);
    assert_eq!(units(&reassembly), neighbours());
    assert_eq!(ordinals(&reassembly), [Some(3)]);
    assert_eq!(
        reassembly.damage[0]
            .location()
            .media_time()
            .map(|t| t.start()),
        Some(200)
    );
}

/// A payload that cannot be read closes the FU run it interrupted: a later gap, with no run
/// and no unit open, is not charged to it.
#[test]
fn a_gap_after_a_discarded_fragment_run_costs_no_unit_and_is_reported() {
    let packets = [
        rtp(1, 200, false, &[0x62, 0x01, 0x93, 0x81]),
        rtp(2, 200, false, &[0x26]),
        rtp(3, 300, true, &AFTER),
        rtp(5, 400, true, &BEFORE),
    ];
    let reassembly = run(&packets);
    assert_eq!(
        units(&reassembly),
        [
            (300, false, vec![AFTER.to_vec()]),
            (400, false, vec![BEFORE.to_vec()])
        ]
    );
    let reports: Vec<_> = reassembly
        .damage
        .iter()
        .map(|d| (d.kind(), d.severity(), d.location().ordinal()))
        .collect();
    assert_eq!(
        reports,
        [
            (DamageKind::MediaUnitDropped, Severity::Degraded, Some(1)),
            (DamageKind::MediaUnitDropped, Severity::Degraded, Some(3)),
            (
                DamageKind::MediaUnitDamaged,
                Severity::Informational,
                Some(3)
            ),
        ],
        "the discarded unit, the lost packet, and the unit it may have been part of"
    );
}

/// As for H.264; a unit that brings its VPS, SPS and PPS is a random-access
/// point whatever went before.
#[test]
fn a_unit_with_an_unproven_start_is_judged_by_its_slices() {
    const IDR: &[u8] = &[0x26, 0x01, 0x80];
    const LATER_IDR: &[u8] = &[0x26, 0x01, 0x40];
    const VPS: &[u8] = &[0x40, 0x01, 0x0C];
    const SPS: &[u8] = &[0x42, 0x01, 0x01];
    const PPS: &[u8] = &[0x44, 0x01, 0xC1];
    for (nals, want) in [
        (&[IDR][..], Some(false)),
        (&[IDR, LATER_IDR], Some(false)),
        (&[VPS, SPS, PPS, IDR], Some(true)),
        (&[SPS, PPS, IDR], Some(false)),
        (&[VPS, PPS, IDR], Some(false)),
        (&[VPS, SPS, IDR], Some(false)),
        (&[LATER_IDR], None),
        (&[PPS, LATER_IDR], None),
        (&[&[0x26, 0x01], LATER_IDR], None),
        (&[VPS, SPS, PPS], Some(false)),
        (&[&[0x4E, 0x01, 0x05]], Some(false)),
        (&[&[0x50, 0x01, 0x05]], None),
    ] {
        let mut packets = vec![rtp(1, 100, true, &BEFORE)];
        for (n, nal) in nals.iter().enumerate() {
            packets.push(rtp(3 + n as u16, 200, n + 1 == nals.len(), nal));
        }
        let reassembly = run(&packets);
        let unit = reassembly.units.get(1);
        assert_eq!(unit.map(|au| au.is_sync), want, "{nals:02X?}");
    }
}

#[test]
fn the_payload_says_where_it_sits_in_its_unit() {
    use rtp_packet::payload::boundary::UnitStart::{Continues, MayOpen, Opens};
    use rtp_packet::payload::h265::unit_start;
    for (payload, want) in [
        (&[0x46u8, 0x01, 0x50][..], Opens),
        (
            &[0x60, 0x01, 0, 3, 0x46, 0x01, 0x50, 0, 3, 0x02, 0x01, 0x80],
            Opens,
        ),
        (&[0x40, 0x01, 0x0C], MayOpen),
        (&[0x02, 0x01, 0x80], MayOpen),
        (&[0x02, 0x01, 0x40], Continues),
        (&[0x26, 0x01, 0x40], Continues),
        (&[0x4E, 0x01, 0x05], MayOpen),
        (
            &[0x60, 0x01, 0, 3, 0x02, 0x01, 0x40, 0, 3, 0x02, 0x01, 0x40],
            Continues,
        ),
        (&[0x62, 0x01, 0x93, 0x80], MayOpen),
        (&[0x62, 0x01, 0x93, 0x40], Continues),
        (&[0x62, 0x01, 0x13, 0x80], Continues),
        (&[0x64, 0x01, 0x46, 0x00, 0x50], Opens),
        (&[0x02], MayOpen),
    ] {
        assert_eq!(unit_start(payload), want, "{payload:02X?}");
    }
}
