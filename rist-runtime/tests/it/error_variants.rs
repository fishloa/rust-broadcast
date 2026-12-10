use broadcast_core::error::BufferTooShort;
use broadcast_core::{Parse, Serialize};
use rist_runtime::{Error, ReportPart, RistSenderCompound, RttEcho, RttEchoKind};
use rtp_packet::Ssrc;
use rtp_packet::rtcp::GenericNack;
use rtp_packet::rtcp::SenderReport;

fn echo() -> RttEcho {
    RttEcho {
        kind: RttEchoKind::Request,
        ssrc_media: 0x1122_3344,
        timestamp: 12345,
        processing_delay_us: 0,
        padding: vec![],
    }
}

fn compound(rtt_echo: Option<RttEcho>, cname: &str) -> RistSenderCompound {
    let compound = RistSenderCompound::new(
        ReportPart::Sr(SenderReport::new(
            Ssrc::new(0x1122_3344),
            0xE0E1_E2E3,
            0x1020_3040,
            0x0009_0000,
            100,
            50_000,
            vec![],
        )),
        cname,
    );
    match rtt_echo {
        Some(echo) => compound.with_rtt_echo(&echo).unwrap(),
        None => compound,
    }
}

#[test]
fn a_two_byte_nack_is_a_missing_common_header() {
    assert_eq!(
        GenericNack::parse(&[0x81, 0xCD]).unwrap_err(),
        rtp_packet::rtcp::Error::BufferTooShort(BufferTooShort::new(4, 2, "RTCP common header"))
    );
}

#[test]
fn a_nack_with_a_receiver_report_packet_type_is_an_invalid_packet_type() {
    assert_eq!(
        GenericNack::parse(&[0x81, 0xC9, 0x00, 0x03]).unwrap_err(),
        rtp_packet::rtcp::Error::invalid_packet_type(205, 0xC9)
    );
}

#[test]
fn a_compound_opening_with_an_app_packet_is_an_unexpected_packet_type() {
    let mut bytes = compound(None, "s@e.com").try_to_bytes().unwrap();
    bytes[1] = 204;
    assert_eq!(
        RistSenderCompound::parse(&bytes).unwrap_err(),
        Error::UnexpectedPacketType(204)
    );
}

#[test]
fn a_compound_whose_sdes_has_no_cname_item_is_missing_the_cname() {
    let mut bytes = compound(None, "s@e.com").try_to_bytes().unwrap();
    let sr_len = 28;
    let first_item_type = sr_len + 4 + 4;
    assert_eq!(bytes[first_item_type], 1, "CNAME item type");
    bytes[first_item_type] = 2;
    assert_eq!(
        RistSenderCompound::parse(&bytes).unwrap_err(),
        Error::MissingCname
    );
}

#[test]
fn a_second_rtt_echo_is_a_duplicate() {
    let mut bytes = compound(Some(echo()), "s@e.com").try_to_bytes().unwrap();
    bytes.extend_from_slice(&echo().try_to_bytes().unwrap());
    assert_eq!(
        RistSenderCompound::parse(&bytes).unwrap_err(),
        Error::DuplicateRttEcho
    );
}

#[test]
fn an_oversized_cname_surfaces_the_rtcp_serializer_error() {
    let c = compound(None, &"x".repeat(300));
    let mut out = vec![0u8; c.serialized_len()];
    match c.serialize_into(&mut out).unwrap_err() {
        Error::Rtcp(e) => assert_eq!(
            e,
            rtp_packet::rtcp::Error::InvalidValue(broadcast_core::error::InvalidValue::new(
                "sdes_item_len",
                300,
                "exceeds 8-bit SDES item length"
            ))
        ),
        other => panic!("expected Error::Rtcp, got {other:?}"),
    }
}

#[test]
fn rtcp_errors_map_onto_the_crate_kinds() {
    use broadcast_core::error::{InvalidValue, OutputBufferTooSmall, UnsupportedVersion};
    use rtp_packet::rtcp::{Error as Rtcp, PaddingCountError};

    assert_eq!(
        Error::from(Rtcp::InvalidValue(InvalidValue::new(
            "rtcp_version",
            1,
            "not 2"
        ))),
        Error::UnsupportedVersion(UnsupportedVersion::new("RTCP", 1))
    );
    let small = OutputBufferTooSmall::new(8, 4, "rtcp");
    assert_eq!(
        Error::from(Rtcp::OutputBufferTooSmall(small)),
        Error::OutputBufferTooSmall(small)
    );
    assert_eq!(
        Error::from(Rtcp::InvalidPaddingCount(PaddingCountError {
            count: 9,
            body: 4
        })),
        Error::invalid_padding_count(9, 4)
    );
    assert_eq!(
        Error::from(Rtcp::InvalidValue(InvalidValue::new(
            "rtcp_compound",
            205,
            "x"
        ))),
        Error::UnexpectedPacketType(205)
    );
    assert!(matches!(
        Error::from(Rtcp::invalid_packet_type(204, 200)),
        Error::InvalidPacketType {
            expected: 204,
            got: 200,
            ..
        }
    ));
    let wrong_fmt =
        GenericNack::parse(&[0x82, 0xCD, 0x00, 0x02, 0, 0, 0, 1, 0, 0, 0, 2]).unwrap_err();
    assert!(matches!(
        Error::from(wrong_fmt),
        Error::InvalidFmt {
            expected: 1,
            got: 2,
            ..
        }
    ));
    assert!(matches!(
        Error::from(Rtcp::InvalidInput("empty")),
        Error::Rtcp(Rtcp::InvalidInput("empty"))
    ));
}
