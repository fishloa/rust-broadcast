//! `payload::klv` (RFC 6597): fragmentation ranges and marker-driven reassembly.

use broadcast_core::damage::DamageKind;
use rtp_packet::payload::klv::{ENCODING_NAME, fragments, reassemble, reassemble_reporting};

fn rtp(seq: u16, ts: u32, marker: bool, payload: &[u8]) -> Vec<u8> {
    let mut p = vec![0x80u8, if marker { 0x80 | 98 } else { 98 }];
    p.extend_from_slice(&seq.to_be_bytes());
    p.extend_from_slice(&ts.to_be_bytes());
    p.extend_from_slice(&[0, 0, 0, 0]);
    p.extend_from_slice(payload);
    p
}

#[test]
fn the_encoding_name_is_the_rfc_6597_one() {
    assert_eq!(ENCODING_NAME, "smpte336m");
}

#[test]
fn fragments_split_in_byte_order_and_reject_empty_inputs() {
    assert_eq!(fragments(6, 4).expect("split"), [0..4, 4..6]);
    assert_eq!(fragments(6, 1).expect("one byte").len(), 6);
    assert!(fragments(0, 4).is_err());
    assert!(fragments(6, 0).is_err());
}

#[test]
fn fragments_reassemble_into_the_unit_at_the_marker() {
    let unit: Vec<u8> = (0u8..=20).collect();
    let ranges = fragments(unit.len(), 8).expect("split");
    let last = ranges.len() - 1;
    let packets: Vec<Vec<u8>> = ranges
        .iter()
        .enumerate()
        .map(|(n, r)| rtp(n as u16, 5, n == last, &unit[r.clone()]))
        .collect();
    assert_eq!(reassemble(&packets).expect("reassemble"), [unit]);
}

#[test]
fn a_timestamp_change_ends_a_unit_whose_marker_packet_was_lost() {
    let packets = [
        rtp(0, 1, false, &[1, 2]),
        rtp(1, 2, true, &[3]),
        rtp(2, 3, false, &[4]),
    ];
    assert_eq!(
        reassemble(&packets).expect("reassemble"),
        [vec![1, 2], vec![3], vec![4]]
    );
}

#[test]
fn a_lost_middle_fragment_discards_the_unit() {
    let packets = [
        rtp(5, 9, false, &[1, 2]),
        rtp(7, 9, true, &[5, 6]),
        rtp(8, 10, true, &[7]),
    ];
    assert_eq!(reassemble(&packets).expect("reassemble"), [vec![7]]);
}

#[test]
fn a_lost_first_fragment_discards_the_unit_after_a_marker() {
    let packets = [
        rtp(0, 1, true, &[1]),
        rtp(2, 2, false, &[3]),
        rtp(3, 2, true, &[4]),
        rtp(4, 3, true, &[5]),
    ];
    assert_eq!(
        reassemble(&packets).expect("reassemble"),
        [vec![1], vec![5]]
    );
}

#[test]
fn a_lost_middle_fragment_is_reported_as_a_dropped_unit() {
    let packets = [
        rtp(5, 9, false, &[1, 2]),
        rtp(7, 9, true, &[5, 6]),
        rtp(8, 10, true, &[7]),
    ];
    let reassembly = reassemble_reporting(&packets).expect("reassemble");
    assert_eq!(reassembly.units, [vec![7]]);
    assert_eq!(reassembly.damage.len(), 1);
    assert_eq!(reassembly.damage[0].kind(), DamageKind::MediaUnitDropped);
    assert_eq!(reassembly.damage[0].location().ordinal(), Some(1));
}

#[test]
fn an_unbroken_run_reports_no_damage() {
    let packets = [rtp(5, 9, false, &[1, 2]), rtp(6, 9, true, &[5, 6])];
    assert!(
        reassemble_reporting(&packets)
            .expect("run")
            .damage
            .is_empty()
    );
}
