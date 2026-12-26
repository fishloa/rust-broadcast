//! `payload::aac` (RFC 3640 `AAC-hbr`) against the real packet in
//! `fixtures/rtp/rtp-simple.bin` and the §3.2.3 fragmentation edge cases.

use broadcast_core::Parse;
use rtp_packet::payload::aac::{
    INDEX_LENGTH, SINGLE_AU_SECTION_LEN, au_headers_section, fragments, reassemble,
};
use rtp_packet::{Error, RtpPacket};

fn rtp(seq: u16, ts: u32, marker: bool, payload: &[u8]) -> Vec<u8> {
    let mut p = vec![0x80u8, if marker { 0x80 | 96 } else { 96 }];
    p.extend_from_slice(&seq.to_be_bytes());
    p.extend_from_slice(&ts.to_be_bytes());
    p.extend_from_slice(&[0, 0, 0, 0]);
    p.extend_from_slice(payload);
    p
}

fn audio_payload(headers_bits: u16, headers: &[u16], body: &[u8]) -> Vec<u8> {
    let mut p = headers_bits.to_be_bytes().to_vec();
    for h in headers {
        p.extend_from_slice(&h.to_be_bytes());
    }
    p.extend_from_slice(body);
    p
}

#[test]
fn a_real_aac_hbr_packet_reassembles_to_the_au_its_header_declares() {
    let wire = test_fixtures::read("rtp/rtp-simple.bin");
    let packet = RtpPacket::parse(&wire).expect("parse");
    let aus = reassemble(std::slice::from_ref(&wire)).expect("reassemble");
    assert_eq!(aus.len(), 1);
    assert_eq!(aus[0].timestamp, packet.timestamp);
    let declared =
        usize::from(u16::from_be_bytes([packet.payload[2], packet.payload[3]]) >> INDEX_LENGTH);
    assert_eq!(aus[0].data.len(), declared);
    assert_eq!(aus[0].data, packet.payload[SINGLE_AU_SECTION_LEN..]);
    assert_eq!(
        au_headers_section(declared).expect("section"),
        packet.payload[..SINGLE_AU_SECTION_LEN],
        "the writer reproduces the real packet's AU-headers section"
    );
}

#[test]
fn the_au_headers_section_states_the_whole_au_size_in_13_bits() {
    assert_eq!(
        au_headers_section(0x1FFF).expect("max"),
        [0x00, 0x10, 0xFF, 0xF8]
    );
    match au_headers_section(1 << 13) {
        Err(Error::InvalidValue(e)) => assert_eq!(e.field, "aac_au_size"),
        other => panic!("expected the 13-bit overflow, got {other:?}"),
    }
}

#[test]
fn fragments_split_to_the_budget_and_reject_a_zero_budget() {
    assert_eq!(fragments(10, 4).expect("split"), [0..4, 4..8, 8..10]);
    let empty = fragments(0, 4).expect("empty");
    assert!(empty.len() == 1 && empty[0].is_empty());
    assert!(fragments(10, 0).is_err());
}

#[test]
fn every_au_header_is_read() {
    let payload = audio_payload(
        48,
        &[(2u16) << INDEX_LENGTH; 3],
        &[0x00, 0x10, 0x21, 0x22, 0x31, 0x32, 0x41, 0x42],
    );
    let aus = reassemble(&[rtp(0, 1, true, &payload)]).expect("three AUs");
    assert_eq!(aus.len(), 3, "48 header bits declare exactly three AUs");
    assert_eq!(aus[0].data, [0x00, 0x10]);
    assert_eq!(aus[1].data, [0x21, 0x22]);
    assert_eq!(aus[2].data, [0x31, 0x32]);
}

#[test]
fn the_headers_length_field_is_bounded() {
    assert!(
        reassemble(&[rtp(0, 1, true, &[0, 0])])
            .expect("no AU")
            .is_empty()
    );
    match reassemble(&[rtp(0, 1, true, &[0])]) {
        Err(Error::BufferTooShort(e)) => assert_eq!(e.what, "AAC AU-headers-length"),
        other => panic!("expected the short length, got {other:?}"),
    }
    match reassemble(&[rtp(0, 1, true, &[0, 32, 0, 0])]) {
        Err(Error::BufferTooShort(e)) => assert_eq!(e.what, "AAC AU headers"),
        other => panic!("expected the short headers, got {other:?}"),
    }
    let payload = audio_payload(16, &[(2u16) << INDEX_LENGTH], &[]);
    assert!(
        reassemble(&[rtp(0, 1, true, &payload)])
            .expect("exact fit")
            .is_empty()
    );
}

#[test]
fn a_contiguous_fragment_run_is_one_au() {
    let first = audio_payload(16, &[(6u16) << INDEX_LENGTH], &[1, 2, 3]);
    let second = audio_payload(16, &[(6u16) << INDEX_LENGTH], &[4, 5, 6]);
    let aus = reassemble(&[rtp(7, 9, false, &first), rtp(8, 9, true, &second)]).expect("run");
    assert_eq!(aus.len(), 1);
    assert_eq!(aus[0].data, [1, 2, 3, 4, 5, 6]);
}

#[test]
fn a_hole_in_a_fragment_run_discards_the_au() {
    let first = audio_payload(16, &[(6u16) << INDEX_LENGTH], &[1, 2, 3]);
    let second = audio_payload(16, &[(6u16) << INDEX_LENGTH], &[4, 5, 6]);
    let aus = reassemble(&[rtp(7, 9, false, &first), rtp(9, 9, true, &second)]).expect("hole");
    assert!(aus.is_empty());
}

#[test]
fn a_size_mismatch_restarts_and_a_timestamp_change_drops_a_partial_au() {
    let first = audio_payload(16, &[(100u16) << INDEX_LENGTH], &[0xAA; 60]);
    let second = audio_payload(16, &[(80u16) << INDEX_LENGTH], &[0xBB; 80]);
    let aus = reassemble(&[rtp(0, 1, false, &first), rtp(1, 1, true, &second)]).expect("restart");
    assert_eq!(aus.len(), 1);
    assert_eq!(aus[0].data, [0xBB; 80]);

    let partial = audio_payload(16, &[(4u16) << INDEX_LENGTH], &[0xAA; 2]);
    let complete = audio_payload(16, &[(4u16) << INDEX_LENGTH], &[0xBB; 4]);
    let aus = reassemble(&[rtp(0, 1, false, &partial), rtp(1, 2, true, &complete)]).expect("drop");
    assert_eq!(aus.len(), 1);
    assert_eq!(
        (aus[0].timestamp, aus[0].data.as_slice()),
        (2, &[0xBB; 4][..])
    );
}

#[test]
fn the_fmtp_value_carries_the_rfc_3640_aac_hbr_parameters() {
    assert_eq!(
        rtp_packet::payload::aac::fmtp(97, "1210"),
        "97 streamtype=5; profile-level-id=41; mode=AAC-hbr; config=1210; sizeLength=13; indexLength=3; indexDeltaLength=3"
    );
}

#[test]
fn the_profile_level_id_is_the_one_of_the_stream() {
    for (config, value) in [
        ("1310", 40),
        ("1190", 41),
        ("11B0", 42),
        ("1010", 43),
        ("2B118800", 44),
        ("29908800", 45),
        ("EB098800", 48),
        ("1200", 254),
        ("0A10", 254),
        ("", 254),
        ("zz", 254),
    ] {
        let fmtp = rtp_packet::payload::aac::fmtp(97, config);
        assert!(
            fmtp.contains(&format!("; profile-level-id={value};")),
            "{config}: {fmtp}"
        );
    }
}

#[test]
fn a_packet_of_whole_access_units_stands_alone_and_a_fragment_does_not() {
    use rtp_packet::payload::aac::unit_start;
    use rtp_packet::payload::boundary::UnitStart;
    let size = |n: u16| (n << 3).to_be_bytes();
    let two = [&[0, 32][..], &size(2), &size(1), &[1, 2, 3]].concat();
    assert_eq!(unit_start(&two), UnitStart::Opens);
    assert_eq!(unit_start(&two[..two.len() - 1]), UnitStart::MayOpen);
    assert_eq!(unit_start(&[0]), UnitStart::MayOpen);
}
