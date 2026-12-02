//! The RTCP common header codec and the Generic NACK (RFC 4585 §6.2.1): the
//! common header read from every sub-packet of the real Chrome capture
//! (`fixtures/rtp/chrome-rr-pli-remb.bin`), and a Generic NACK in its RFC
//! layout (no capture of one exists in the workspace, so the vector is the
//! RFC 4585 field layout filled in by hand).

use broadcast_core::{Parse, Serialize};
use rtp_packet::Ssrc;
use rtp_packet::rtcp::{
    CommonHeader, Error, FMT_GENERIC_NACK, GenericNack, NACK_FCI_LEN, NackFci, PT_RTPFB,
    RTCP_HEADER_LEN, RtcpPadding, WORD_LEN,
};

const CHROME: &str = "rtp/chrome-rr-pli-remb.bin";

fn nack_wire() -> Vec<u8> {
    let mut wire = vec![0x81, 0xCD, 0x00, 0x04];
    wire.extend_from_slice(&0x1122_3344u32.to_be_bytes());
    wire.extend_from_slice(&0x5566_7788u32.to_be_bytes());
    wire.extend_from_slice(&100u16.to_be_bytes());
    wire.extend_from_slice(&0xFFFCu16.to_be_bytes());
    wire.extend_from_slice(&117u16.to_be_bytes());
    wire.extend_from_slice(&0x001Fu16.to_be_bytes());
    wire
}

fn nack() -> GenericNack {
    GenericNack {
        sender_ssrc: Ssrc::new(0x1122_3344),
        media_ssrc: Ssrc::new(0x5566_7788),
        entries: vec![
            NackFci {
                pid: 100,
                blp: 0xFFFC,
            },
            NackFci {
                pid: 117,
                blp: 0x001F,
            },
        ],
        padding: None,
    }
}

#[test]
fn the_common_header_walks_every_sub_packet_of_a_real_capture() {
    let bytes = test_fixtures::read(CHROME);
    let mut at = 0;
    let mut types = Vec::new();
    while at < bytes.len() {
        let hdr = CommonHeader::parse(&bytes[at..]).expect("header");
        assert!(hdr.total_len() >= RTCP_HEADER_LEN);
        let mut rewritten = [0u8; RTCP_HEADER_LEN];
        hdr.write(&mut rewritten).expect("write");
        assert_eq!(
            rewritten,
            bytes[at..at + RTCP_HEADER_LEN],
            "header re-writes byte-identically"
        );
        types.push(hdr.packet_type);
        at += hdr.total_len();
    }
    assert_eq!(at, bytes.len());
    assert_eq!(types, [201, 206, 206]);
}

#[test]
fn the_common_header_rejects_short_input_and_a_bad_version() {
    assert!(matches!(
        CommonHeader::parse(&[0x80, 0xC9, 0x00]),
        Err(Error::BufferTooShort(_))
    ));
    match CommonHeader::parse(&[0x40, 0xC9, 0x00, 0x00]) {
        Err(Error::InvalidValue(e)) => assert_eq!((e.field, e.value), ("rtcp_version", 1)),
        other => panic!("expected the version error, got {other:?}"),
    }
}

#[test]
fn the_common_header_states_its_length_in_words_minus_one() {
    let hdr = CommonHeader::new(FMT_GENERIC_NACK, PT_RTPFB, 4);
    assert_eq!(hdr.total_len(), 5 * WORD_LEN);
    let mut out = [0u8; RTCP_HEADER_LEN];
    hdr.write(&mut out).expect("write");
    assert_eq!(out, [0x81, 0xCD, 0x00, 0x04]);
    let wide = CommonHeader::new(0x21, PT_RTPFB, 4);
    assert!(
        wide.write(&mut out).is_err(),
        "a 6-bit count is refused, not masked"
    );
    assert!(!hdr.padding);
}

#[test]
fn a_generic_nack_parses_and_serialises_byte_identically() {
    let wire = nack_wire();
    let parsed = GenericNack::parse(&wire).expect("parse");
    assert_eq!(parsed, nack());
    assert_eq!(parsed.serialized_len(), wire.len());
    let mut out = vec![0u8; wire.len()];
    parsed.serialize_into(&mut out).expect("serialise");
    assert_eq!(out, wire);
}

#[test]
fn an_empty_generic_nack_round_trips() {
    let empty = GenericNack {
        entries: Vec::new(),
        ..nack()
    };
    let mut out = vec![0u8; empty.serialized_len()];
    empty.serialize_into(&mut out).expect("serialise");
    assert_eq!(out.len(), 3 * WORD_LEN);
    assert_eq!(GenericNack::parse(&out).expect("parse"), empty);
}

#[test]
fn a_padded_generic_nack_keeps_its_padding() {
    let padded = GenericNack {
        padding: Some(RtcpPadding::new(4).expect("padding")),
        ..nack()
    };
    let mut out = vec![0u8; padded.serialized_len()];
    padded.serialize_into(&mut out).expect("serialise");
    assert_eq!(out[0], 0xA1, "P bit set");
    assert_eq!(out[out.len() - 1], 4);
    assert_eq!(GenericNack::parse(&out).expect("parse"), padded);
}

#[test]
fn the_wrong_packet_type_fmt_or_fci_length_is_refused() {
    let mut wire = nack_wire();
    wire[1] = 0xCE;
    assert!(matches!(
        GenericNack::parse(&wire),
        Err(Error::InvalidPacketType {
            expected: 205,
            got: 206,
            ..
        })
    ));
    let mut wire = nack_wire();
    wire[0] = 0x82;
    assert!(matches!(
        GenericNack::parse(&wire),
        Err(Error::InvalidFmt {
            expected: 1,
            got: 2,
            ..
        })
    ));
    let mut wire = nack_wire();
    wire[0] |= 0x20;
    let last = wire.len() - 1;
    wire[last] = 2;
    assert!(
        matches!(GenericNack::parse(&wire), Err(Error::InvalidPaddingCount(e)) if e.count == 2)
    );
    assert_eq!(NACK_FCI_LEN, 4);
}

#[test]
fn every_truncation_of_a_generic_nack_is_an_error() {
    let wire = nack_wire();
    for n in 0..wire.len() {
        assert!(GenericNack::parse(&wire[..n]).is_err(), "{n} bytes");
    }
}

#[test]
fn a_nack_inside_a_compound_is_a_typed_transport_feedback() {
    use rtp_packet::rtcp::{RtcpPacket, TransportFeedback};
    let parsed = RtcpPacket::parse(&nack_wire()).expect("parse");
    assert!(matches!(
        parsed,
        RtcpPacket::TransportFeedback(TransportFeedback::GenericNack(_))
    ));
    assert_eq!(parsed.try_to_bytes().unwrap(), nack_wire());
}
