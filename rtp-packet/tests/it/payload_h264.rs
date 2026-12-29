//! `payload::h264` against a real RTP/H.264 capture
//! (`private/fixtures/rtp/ippp.rtpdump`: 258 packets, 2-byte length-prefixed,
//! single-NAL, STAP-A and FU-A) and the RFC 6184 edge cases.

use broadcast_core::damage::{DamageKind, Severity};
use rtp_packet::Error;
use rtp_packet::payload::boundary::UnitStart;
use rtp_packet::payload::h264::{
    FU_END_MASK, FU_START_MASK, NAL_TYPE_FU_A, NAL_TYPE_IDR, NAL_TYPE_MASK, NAL_TYPE_STAP_A,
    STAP_A_SIZE_LEN, fu_a, reassemble, reassemble_reporting, stap_a, unit_start,
};

const LEN_PREFIX: usize = 2;
const MARKER_BIT: u8 = 0x80;
const CAPTURE_PACKETS: usize = 258;
const CAPTURE_ACCESS_UNITS: usize = 180;

fn rtp(seq: u16, ts: u32, marker: bool, payload: &[u8]) -> Vec<u8> {
    let mut p = vec![0x80u8, if marker { 0x80 | 96 } else { 96 }];
    p.extend_from_slice(&seq.to_be_bytes());
    p.extend_from_slice(&ts.to_be_bytes());
    p.extend_from_slice(&[0, 0, 0, 0]);
    p.extend_from_slice(payload);
    p
}

fn capture() -> Option<Vec<Vec<u8>>> {
    let dump = test_fixtures::require_bytes("rtp/ippp.rtpdump", "payload_h264")?;
    let mut packets = Vec::new();
    let mut at = 0;
    while at < dump.len() {
        let len = usize::from(u16::from_be_bytes([dump[at], dump[at + 1]]));
        packets.push(dump[at + LEN_PREFIX..at + LEN_PREFIX + len].to_vec());
        at += LEN_PREFIX + len;
    }
    Some(packets)
}

#[test]
fn a_real_capture_reassembles_one_access_unit_per_marker() {
    let Some(packets) = capture() else { return };
    assert_eq!(packets.len(), CAPTURE_PACKETS);
    let markers = packets.iter().filter(|p| p[1] & MARKER_BIT != 0).count();
    assert_eq!(markers, CAPTURE_ACCESS_UNITS);
    let aus = reassemble(&packets).expect("reassemble");
    assert_eq!(aus.len(), CAPTURE_ACCESS_UNITS);
    assert!(aus[0].is_sync, "the stream opens on an IDR");
    assert!(
        aus[0]
            .nals
            .iter()
            .any(|n| n[0] & NAL_TYPE_MASK == NAL_TYPE_IDR)
    );
    assert!(aus.iter().all(|au| au.nals.iter().all(|n| !n.is_empty())));
    assert!(
        aus.windows(2).all(|w| w[0].timestamp != w[1].timestamp),
        "each unit has its own timestamp"
    );
}

#[test]
fn a_real_capture_fu_a_run_is_the_concatenation_of_its_fragments() {
    let Some(packets) = capture() else { return };
    let aus = reassemble(&packets).expect("reassemble");
    let largest = aus
        .iter()
        .flat_map(|au| au.nals.iter())
        .max_by_key(|n| n.len())
        .expect("a NAL");
    let fragments = fu_a(largest, 500).expect("fragment");
    let mut rebuilt = vec![largest[0]];
    for f in &fragments {
        rebuilt.extend_from_slice(&largest[f.range.clone()]);
    }
    assert_eq!(&rebuilt, largest);
    assert!(fragments.last().unwrap().last);
}

#[test]
fn stap_a_carries_forbidden_and_max_nri_and_type_24() {
    let out = stap_a(&[[0x27u8, 0xAA], [0x47u8, 0xBB]]).expect("STAP-A");
    assert_eq!(out[0], 0x58, "F=0, NRI=max(1,2)=2, type 24");
    assert_eq!(&out[1..], [0, 2, 0x27, 0xAA, 0, 2, 0x47, 0xBB]);
    let out = stap_a(&[[0x87u8, 0xCC]]).expect("STAP-A");
    assert_eq!(out[0], 0x98, "F=1, NRI=0, type 24");
}

#[test]
fn stap_a_bounds_the_16_bit_nal_size_prefix() {
    let at_max = stap_a(&[vec![0x67u8; 65_535]]).expect("65535 fits the u16 prefix");
    assert_eq!(at_max.len(), 1 + STAP_A_SIZE_LEN + 65_535);
    match stap_a(&[vec![0x67u8; 65_536]]) {
        Err(Error::InvalidValue(e)) => {
            assert_eq!(e.field, "stap_a_nal_size");
            assert_eq!(e.value, 65_536);
        }
        other => panic!("expected a 16-bit overflow, got {other:?}"),
    }
}

#[test]
fn fu_a_splits_to_the_budget_with_start_and_end_bits() {
    let mut nal = vec![0x65u8];
    nal.extend((0..499u16).map(|i| i as u8));
    let fragments = fu_a(&nal, 86).expect("fragment");
    let sizes: Vec<usize> = fragments.iter().map(|f| f.range.len()).collect();
    assert_eq!(sizes, [86, 86, 86, 86, 86, 69]);
    assert_eq!(
        fragments[0].range.start, 1,
        "the NAL header is not repeated"
    );
    assert_eq!(fragments[0].indicator, 0x60 | NAL_TYPE_FU_A);
    assert_eq!(fragments[0].header, FU_START_MASK | NAL_TYPE_IDR);
    assert_eq!(fragments[2].header, NAL_TYPE_IDR);
    assert_eq!(fragments[5].header, FU_END_MASK | NAL_TYPE_IDR);
    assert!(fragments[5].last && !fragments[4].last);

    assert!(matches!(fu_a(&[], 10), Err(Error::InvalidValue(_))));
    assert!(matches!(fu_a(&nal, 0), Err(Error::InvalidValue(_))));
}

#[test]
fn no_fragment_carries_both_the_start_and_the_end_bit() {
    for len in 1..=11 {
        let nal: Vec<u8> = (0..len)
            .map(|i| if i == 0 { 0x65 } else { 0x80 | i })
            .collect();
        let fragments = fu_a(&nal, 10).expect("fragment");
        assert_eq!(fragments.len(), 2, "{len} bytes");
        assert_eq!(fragments[0].header, FU_START_MASK | NAL_TYPE_IDR);
        assert_eq!(fragments[1].header, FU_END_MASK | NAL_TYPE_IDR);
        assert!(!fragments[0].last && fragments[1].last);
        if len == 1 {
            continue;
        }

        let packets: Vec<Vec<u8>> = fragments
            .iter()
            .enumerate()
            .map(|(n, f)| {
                let mut payload = vec![f.indicator, f.header];
                payload.extend_from_slice(&nal[f.range.clone()]);
                rtp(n as u16, 1, f.last, &payload)
            })
            .collect();
        let units = reassemble(&packets).expect("reassemble");
        assert_eq!(units.len(), 1);
        assert_eq!(units[0].nals, [nal]);
    }
}

#[test]
fn a_timestamp_change_closes_the_unit_without_a_marker() {
    let packets = [
        rtp(0, 1, false, &[0x41, 0x91]),
        rtp(1, 2, true, &[0x41, 0xA2]),
    ];
    let aus = reassemble(&packets).expect("reassemble");
    assert_eq!(aus.len(), 2);
    assert_eq!((aus[0].timestamp, aus[1].timestamp), (1, 2));
    assert!(!aus[0].is_sync);
}

/// Packet 1 of a three-packet unit is lost: the unit goes whole and is named,
/// and the next one, whose start is in sequence, comes back.
#[test]
fn a_sequence_gap_drops_the_whole_unit_it_damaged_and_no_other() {
    let packets = [
        rtp(0, 1, false, &[0x41, 0x91]),
        rtp(2, 1, true, &[0x41, 0x22]),
        rtp(3, 2, true, &[0x41, 0xB3]),
    ];
    let reassembly = reassemble_reporting(&packets).expect("reassemble");
    assert_eq!(reassembly.units.len(), 1);
    assert_eq!(reassembly.units[0].nals, [vec![0x41, 0xB3]]);
    assert_eq!(named_timestamps(&reassembly.damage), [Some(1)]);
}

fn named_timestamps(damage: &[broadcast_core::damage::Damage]) -> Vec<Option<i64>> {
    damage
        .iter()
        .map(|d| d.location().media_time().map(|time| time.start()))
        .collect()
}

#[test]
fn a_zero_size_stap_a_entry_is_accepted_and_its_prefix_bounded() {
    let aus = reassemble(&[rtp(0, 1, true, &[NAL_TYPE_STAP_A, 0x00, 0x00])]).expect("accepted");
    assert_eq!(aus.len(), 1);
    assert_eq!(aus[0].nals, [Vec::<u8>::new()]);
    match reassemble(&[rtp(0, 1, true, &[NAL_TYPE_STAP_A, 0x00])]) {
        Err(Error::BufferTooShort(e)) => assert_eq!(e.what, "STAP-A size prefix"),
        other => panic!("expected the truncated prefix, got {other:?}"),
    }
    match reassemble(&[rtp(0, 1, true, &[NAL_TYPE_STAP_A, 0x00, 0x05, 0x41])]) {
        Err(Error::BufferTooShort(e)) => assert_eq!(e.what, "STAP-A NAL"),
        other => panic!("expected the truncated NAL, got {other:?}"),
    }
}

#[test]
fn the_fu_header_is_bounded_and_an_orphan_continuation_costs_its_unit() {
    let aus = reassemble(&[rtp(0, 1, true, &[0x7C, 0xC5])]).expect("start+end, empty body");
    assert_eq!(aus[0].nals, [vec![0x65]]);
    assert!(aus[0].is_sync);
    match reassemble(&[rtp(0, 1, true, &[0x7C])]) {
        Err(Error::BufferTooShort(e)) => assert_eq!(e.what, "FU-A header"),
        other => panic!("expected the missing FU header, got {other:?}"),
    }
    let orphan = reassemble_reporting(&[
        rtp(0, 1, false, &[0x7C, 0x05, 0xAA]),
        rtp(1, 1, true, &[0x41, 0x01]),
    ])
    .expect("orphan continuation");
    assert!(orphan.units.is_empty(), "the unit lacks its first NAL unit");
    assert_eq!(named_timestamps(&orphan.damage), [Some(1)]);
}

#[test]
fn fu_a_fragments_reassemble_into_the_original_nal() {
    let mut nal = vec![0x61u8];
    nal.extend((0..300u16).map(|i| (i * 7) as u8 ^ 0x80));
    let mut packets = Vec::new();
    let fragments = fu_a(&nal, 64).expect("fragment");
    for (n, f) in fragments.iter().enumerate() {
        let mut payload = vec![f.indicator, f.header];
        payload.extend_from_slice(&nal[f.range.clone()]);
        packets.push(rtp(n as u16, 9, f.last, &payload));
    }
    let aus = reassemble(&packets).expect("reassemble");
    assert_eq!(aus.len(), 1);
    assert_eq!(aus[0].nals, [nal]);
}

const FU_A_INDICATOR: u8 = 0x7C;

fn fu_a_packet(seq: u16, ts: u32, flags: u8, body: &[u8]) -> Vec<u8> {
    let mut payload = vec![FU_A_INDICATOR, flags | 1];
    payload.extend_from_slice(body);
    rtp(seq, ts, false, &payload)
}

#[test]
fn an_empty_packet_between_fragments_is_not_a_loss() {
    let packets = [
        fu_a_packet(10, 1, FU_START_MASK, &[0xAA]),
        rtp(11, 1, false, &[]),
        fu_a_packet(12, 1, FU_END_MASK, &[0xBB]),
    ];
    let aus = reassemble(&packets).expect("reassemble");
    assert_eq!(aus.len(), 1);
    assert_eq!(aus[0].nals, [vec![0x61, 0xAA, 0xBB]]);
}

#[test]
fn a_keep_alive_between_access_units_does_not_drop_the_next_unit() {
    let packets = [
        rtp(1, 1, true, &[0x61, 0x81]),
        rtp(2, 1, false, &[]),
        rtp(3, 2, true, &[0x61, 0x82]),
    ];
    assert_eq!(reassemble(&packets).expect("reassemble").len(), 2);
}

#[test]
fn unsupported_packet_types_discard_their_access_unit() {
    for packet_type in [25u8, 26, 27, 29, 30, 31] {
        let packets = [
            rtp(1, 1, true, &[0x61, 0x81]),
            rtp(2, 2, false, &[0x61, 0x82]),
            rtp(3, 2, false, &[packet_type, 0, 0, 0]),
            rtp(4, 2, true, &[0x61, 3]),
            rtp(5, 3, true, &[0x61, 0x84]),
        ];
        let aus = reassemble(&packets).expect("reassemble");
        let timestamps: Vec<u32> = aus.iter().map(|au| au.timestamp).collect();
        assert_eq!(timestamps, [1, 3], "type {packet_type}");
        assert!(
            aus.iter()
                .flat_map(|au| &au.nals)
                .all(|n| n[0] & NAL_TYPE_MASK < 24),
            "type {packet_type} reached a sample"
        );
    }
}

#[test]
fn an_unsupported_packet_type_is_reported_at_the_packet_that_caused_it() {
    for packet_type in [25u8, 26, 27, 29, 30, 31] {
        let packets = [
            rtp(1, 1, true, &[0x61, 0x81]),
            rtp(2, 2, false, &[0x61, 0x82]),
            rtp(3, 2, false, &[packet_type, 0, 0, 0]),
            rtp(4, 2, true, &[0x61, 3]),
            rtp(5, 3, true, &[0x61, 0x84]),
        ];
        let reassembly = reassemble_reporting(&packets).expect("reassemble");
        assert_eq!(reassembly.units.len(), 2, "type {packet_type}");
        assert_eq!(reassembly.damage.len(), 1, "type {packet_type}");
        let report = &reassembly.damage[0];
        assert_eq!(report.kind(), DamageKind::MediaUnitDropped);
        assert_eq!(report.severity(), Severity::Degraded);
        assert_eq!(report.location().ordinal(), Some(2));
    }
}

#[test]
fn a_gap_that_costs_an_access_unit_is_reported_and_a_clean_run_is_not() {
    let clean = [
        rtp(1, 1, true, &[0x61, 0x81]),
        rtp(2, 2, true, &[0x61, 0x82]),
    ];
    assert!(
        reassemble_reporting(&clean)
            .expect("clean")
            .damage
            .is_empty()
    );
    let lossy = [
        rtp(1, 1, false, &[0x61, 0x81]),
        rtp(3, 1, true, &[0x61, 0x82]),
    ];
    let reassembly = reassemble_reporting(&lossy).expect("lossy");
    assert_eq!(reassembly.damage.len(), 1);
    assert_eq!(reassembly.damage[0].location().ordinal(), Some(1));
}

/// Without markers nothing says whether the unit before a gap lost its end, so
/// it goes; the one after it has its first slice and comes back, reported.
#[test]
fn a_gap_in_a_marker_less_stream_costs_the_unit_before_it() {
    let packets = [
        rtp(1, 1, false, &[0x61, 0x81]),
        rtp(2, 2, false, &[0x61, 0x82]),
        rtp(4, 3, false, &[0x61, 0x83]),
        rtp(5, 4, false, &[0x61, 0x84]),
    ];
    let reassembly = reassemble_reporting(&packets).expect("reassemble");
    let timestamps: Vec<u32> = reassembly.units.iter().map(|au| au.timestamp).collect();
    assert_eq!(timestamps, [1, 3, 4]);
    assert_eq!(named_timestamps(&reassembly.damage), [Some(2), Some(3)]);
    let severities: Vec<Severity> = reassembly.damage.iter().map(|d| d.severity()).collect();
    assert_eq!(severities, [Severity::Degraded, Severity::Informational]);
}

/// What a unit after a gap must have to be delivered, and when it is a
/// random-access point.
#[test]
fn a_unit_with_an_unproven_start_is_judged_by_its_slices() {
    const IDR: &[u8] = &[0x65, 0x88];
    const LATER_IDR: &[u8] = &[0x65, 0x48];
    const SPS: &[u8] = &[0x67, 0x64];
    const PPS: &[u8] = &[0x68, 0xEE];
    const SEI: &[u8] = &[0x06, 0x05];
    for (nals, want) in [
        (&[IDR][..], Some(false)),
        (&[IDR, LATER_IDR], Some(false)),
        (&[SPS, PPS, IDR], Some(true)),
        (&[PPS, IDR], Some(false)),
        (&[SPS, IDR], Some(false)),
        (&[SEI, IDR], Some(false)),
        (&[LATER_IDR], None),
        (&[LATER_IDR, IDR], None),
        (&[SEI, LATER_IDR], None),
        (&[&[0x65], LATER_IDR], None),
        (&[&[0x44, 0x80], IDR], None),
        (&[SPS, PPS], Some(false)),
        (&[PPS], Some(false)),
        (&[SEI], Some(false)),
        (&[&[0x0C, 0xFF]], None),
    ] {
        let mut packets = vec![rtp(1, 1, true, &[0x61, 0x81])];
        for (n, nal) in nals.iter().enumerate() {
            packets.push(rtp(3 + n as u16, 2, n + 1 == nals.len(), nal));
        }
        let reassembly = reassemble_reporting(&packets).expect("reassemble");
        let unit = reassembly.units.get(1);
        assert_eq!(unit.map(|au| au.is_sync), want, "{nals:02X?}");
        if let Some(unit) = unit {
            assert_eq!(unit.nals, nals);
        }
        let report = reassembly.damage.last().expect("a report");
        assert_eq!(
            report.location().media_time().map(|time| time.start()),
            Some(2)
        );
        let severity = match want {
            Some(_) => Severity::Informational,
            None => Severity::Degraded,
        };
        assert_eq!(report.severity(), severity, "{nals:02X?}");
    }
}

/// Arbitrary slice order (Baseline): without a loss no unit goes, the first one
/// included; at the start of the input a unit without its picture's first slice
/// does.
#[test]
fn slices_in_any_order_cost_nothing_without_a_loss() {
    let first = [0x65, 0x88];
    let later = [0x65, 0x48];
    let ordered = [
        rtp(1, 1, false, &later),
        rtp(2, 1, true, &first),
        rtp(3, 2, false, &later),
        rtp(4, 2, true, &first),
        rtp(5, 3, false, &first),
        // One packet lost here: the marked end of 3.
        rtp(7, 4, false, &later),
        rtp(8, 4, true, &first),
    ];
    let reassembly = reassemble_reporting(&ordered).expect("reassemble");
    let timestamps: Vec<u32> = reassembly.units.iter().map(|au| au.timestamp).collect();
    assert_eq!(timestamps, [1, 2, 4]);
    assert_eq!(named_timestamps(&reassembly.damage), [Some(3)]);

    let joined = [rtp(1, 1, true, &later), rtp(2, 2, true, &first)];
    let reassembly = reassemble_reporting(&joined).expect("reassemble");
    assert_eq!(reassembly.units.len(), 1);
    assert_eq!(named_timestamps(&reassembly.damage), [Some(1)]);
}

#[test]
fn the_compact_fmtp_spells_the_same_parameters_without_the_spaces() {
    assert_eq!(
        rtp_packet::payload::h264::fmtp_compact(96, "640028", "Z2QAKA==,aO48gA=="),
        "96 packetization-mode=1;profile-level-id=640028;sprop-parameter-sets=Z2QAKA==,aO48gA=="
    );
}

#[test]
fn the_fmtp_value_carries_the_rfc_6184_parameters_in_order() {
    assert_eq!(
        rtp_packet::payload::h264::fmtp(96, "640028", "Z2QAKA==,aO48gA=="),
        "96 packetization-mode=1; profile-level-id=640028; sprop-parameter-sets=Z2QAKA==,aO48gA=="
    );
}

/// A unit that begins inside a NAL unit is discarded and reported, whether a gap
/// took its start or the input begins there.
#[test]
fn a_unit_without_its_first_fragment_is_reported_with_or_without_a_gap() {
    let tail = |seq| fu_a_packet(seq, 200, FU_END_MASK, &[2]);
    for (packets, units, ordinal) in [
        (vec![rtp(1, 100, true, &[0x41, 0x81]), tail(3)], 1, 1),
        (vec![tail(3)], 0, 0),
    ] {
        let reassembly = reassemble_reporting(&packets).expect("reassemble");
        assert_eq!(reassembly.units.len(), units);
        assert_eq!(reassembly.damage.len(), 1);
        assert_eq!(reassembly.damage[0].location().ordinal(), Some(ordinal));
        assert_eq!(named_timestamps(&reassembly.damage), [Some(200)]);
    }
}

#[test]
fn the_payload_says_where_it_sits_in_its_unit() {
    use UnitStart::{Continues, MayOpen, Opens};
    for (payload, want) in [
        (&[0x09u8, 0xF0][..], Opens),
        (&[0x18, 0, 2, 0x09, 0xF0, 0, 2, 0x65, 0x88], Opens),
        (&[0x67, 0x64], MayOpen),
        (&[0x06, 0x05], MayOpen),
        (&[0x65, 0x88], MayOpen),
        (&[0x65, 0x48], MayOpen),
        (&[0x41, 0x9A], MayOpen),
        (&[0x41, 0x7A], MayOpen),
        (&[0x42, 0x7A], MayOpen),
        (&[0x43, 0x80], Continues),
        (&[0x44, 0x80], Continues),
        (&[0x18, 0, 2, 0x67, 0x64], MayOpen),
        (&[0x18, 0, 2, 0x43, 0x48], Continues),
        (&[0x7C, 0x85, 0x88], MayOpen),
        (&[0x7C, 0x85, 0x48], MayOpen),
        (&[0x7C, 0x05, 0x88], Continues),
        (&[0x7C, 0x45, 0x88], Continues),
        (&[0x7C], MayOpen),
        (&[0x18, 0], MayOpen),
        (&[], MayOpen),
    ] {
        assert_eq!(unit_start(payload), want, "{payload:02X?}");
    }
}

/// The whole-buffer reader drops the last unit when the stream marks its ends
/// and that one has none, or when a fragment run never ended.
#[test]
fn a_last_unit_without_its_end_is_dropped_and_named() {
    let unmarked = [
        rtp(1, 1, true, &[0x61, 0x81]),
        rtp(2, 2, false, &[0x61, 0x82]),
    ];
    let unfinished = [fu_a_packet(1, 2, FU_START_MASK, &[0x81])];
    for (packets, units) in [(&unmarked[..], 1), (&unfinished[..], 0)] {
        let reassembly = reassemble_reporting(packets).expect("reassemble");
        assert_eq!(reassembly.units.len(), units);
        assert_eq!(named_timestamps(&reassembly.damage), [Some(2)]);
    }
}

/// A gap that took only whole units, seen because the next one opens with a
/// delimiter, is reported though it names none; an empty packet after the gap
/// does not decide about the unit that follows it.
#[test]
fn a_gap_before_a_delimiter_is_reported_and_costs_nothing() {
    let packets = [
        rtp(1, 1, true, &[0x61, 0x81]),
        rtp(3, 3, false, &[0x09, 0xF0]),
        rtp(4, 3, true, &[0x61, 0x83]),
    ];
    let reassembly = reassemble_reporting(&packets).expect("reassemble");
    assert_eq!(reassembly.units.len(), 2);
    assert_eq!(named_timestamps(&reassembly.damage), [None]);

    let packets = [
        rtp(1, 1, true, &[0x61, 0x81]),
        rtp(3, 1, false, &[]),
        rtp(4, 3, true, &[0x61, 0x83]),
    ];
    let reassembly = reassemble_reporting(&packets).expect("reassemble");
    assert_eq!(reassembly.units.len(), 2);
    assert_eq!(named_timestamps(&reassembly.damage), [None, Some(3)]);
}

/// A sender that breaks a fragment run off without a sequence gap damages the
/// unit all the same.
#[test]
fn a_broken_fragment_run_costs_its_unit_and_is_named() {
    for middle in [
        fu_a_packet(2, 2, FU_START_MASK, &[0x82]),
        rtp(2, 2, false, &[0x61, 0x02]),
    ] {
        let packets = [
            fu_a_packet(1, 2, FU_START_MASK, &[0x81]),
            middle,
            fu_a_packet(3, 2, FU_END_MASK, &[3]),
            rtp(4, 3, true, &[0x61, 0x83]),
        ];
        let reassembly = reassemble_reporting(&packets).expect("reassemble");
        assert_eq!(reassembly.units.len(), 1);
        assert_eq!(reassembly.units[0].timestamp, 3);
        assert_eq!(named_timestamps(&reassembly.damage), [Some(2)]);
    }
}

/// Two fields in one unit, each with a delimiter: the second alone looks whole.
/// This reader cannot tell a field from a frame, so where the input has units of
/// two pictures, every single one behind a gap goes, a frame too.
#[test]
fn a_lone_picture_behind_a_gap_goes_where_units_hold_two() {
    let delimiter = [0x09, 0xF0];
    let first = [0x61, 0x81];
    let unit = |seq: u16, ts: u32| {
        [
            rtp(seq, ts, false, &delimiter),
            rtp(seq + 1, ts, false, &first),
            rtp(seq + 2, ts, false, &delimiter),
            rtp(seq + 3, ts, true, &first),
        ]
    };
    for kept_from in [2, 3] {
        let mut packets = unit(0, 1).to_vec();
        packets.extend_from_slice(&unit(4, 2)[kept_from..]);
        packets.extend(unit(8, 3));
        let reassembly = reassemble_reporting(&packets).expect("reassemble");
        let timestamps: Vec<u32> = reassembly.units.iter().map(|au| au.timestamp).collect();
        assert_eq!(timestamps, [1, 3]);
        assert_eq!(named_timestamps(&reassembly.damage), [None, Some(2)]);

        // A pair seen only after the gap counts as well.
        let reassembly = reassemble_reporting(&packets[2..]).expect("reassemble");
        let timestamps: Vec<u32> = reassembly.units.iter().map(|au| au.timestamp).collect();
        assert_eq!(timestamps, [1, 3]);
    }
    // One picture to a unit throughout.
    let apart = [
        rtp(0, 1, true, &first),
        rtp(2, 2, false, &delimiter),
        rtp(3, 2, true, &first),
    ];
    let reassembly = reassemble_reporting(&apart).expect("reassemble");
    assert_eq!(reassembly.units.len(), 2);
}

/// Losses on both sides of a packet without media are one loss to the unit that
/// follows, and each gap is reported.
#[test]
fn a_padding_packet_between_two_losses_does_not_hide_one() {
    let packets = [
        rtp(0, 1, true, &[0x61, 0x81]),
        rtp(1, 2, false, &[0x61, 0x81]),
        // 2: the last slice of unit 2. 4: the first slice of unit 3.
        rtp(3, 2, false, &[]),
        rtp(5, 3, true, &[0x61, 0x03]),
        rtp(6, 4, true, &[0x61, 0x84]),
    ];
    let reassembly = reassemble_reporting(&packets).expect("reassemble");
    let timestamps: Vec<u32> = reassembly.units.iter().map(|au| au.timestamp).collect();
    assert_eq!(timestamps, [1, 4]);
    // Unit 2, cut; packet 4, lost; unit 3, whose first slice that was.
    assert_eq!(
        named_timestamps(&reassembly.damage),
        [Some(2), None, Some(3)]
    );

    let between_units = [
        rtp(0, 1, true, &[0x61, 0x81]),
        rtp(2, 1, false, &[]),
        rtp(4, 1, false, &[]),
        rtp(5, 4, true, &[0x61, 0x84]),
    ];
    let reassembly = reassemble_reporting(&between_units).expect("reassemble");
    let ordinals: Vec<_> = reassembly
        .damage
        .iter()
        .map(|d| d.location().ordinal())
        .collect();
    assert_eq!(ordinals, [Some(1), Some(2), Some(3)]);
}
