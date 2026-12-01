//! `RangeNack` and `RttEcho` are views of `rtp_packet`'s APP packet: the view
//! and the standalone codec must agree on every byte.

use broadcast_core::{Parse, Serialize};
use rist_runtime::{Error, PacketRange, RangeNack, RttEcho, RttEchoKind};
use rtp_packet::rtcp::{App, RtcpPadding};

fn range_nack() -> RangeNack {
    RangeNack {
        ssrc_media: 0xD561_5604,
        ranges: vec![
            PacketRange {
                start: 1349,
                additional: 0,
            },
            PacketRange {
                start: 1538,
                additional: 7,
            },
        ],
        padding: vec![0xAB, 0xCD, 0xEF],
    }
}

fn echo() -> RttEcho {
    RttEcho {
        kind: RttEchoKind::Response,
        ssrc_media: 0x0102_0304,
        timestamp: 0x1122_3344_5566_7788,
        processing_delay_us: 99,
        padding: vec![9; 8],
    }
}

#[test]
fn a_range_nack_is_the_app_it_serializes_to() {
    let nack = range_nack();
    let app = nack.to_app().unwrap();
    assert_eq!(app.try_to_bytes().unwrap(), nack.try_to_bytes().unwrap());
    assert_eq!(RangeNack::try_from(&app).unwrap(), nack);
    assert_eq!(
        App::parse(&nack.try_to_bytes().unwrap()).unwrap(),
        app,
        "the rtp-packet APP parse of the wire bytes is the same value"
    );
}

#[test]
fn an_rtt_echo_is_the_app_it_serializes_to() {
    let echo = echo();
    let app = echo.to_app().unwrap();
    assert_eq!(app.try_to_bytes().unwrap(), echo.try_to_bytes().unwrap());
    assert_eq!(RttEcho::try_from(&app).unwrap(), echo);
}

#[test]
fn a_view_refuses_what_the_standalone_codec_refuses() {
    let mut app = range_nack().to_app().unwrap();
    app.name = *b"XRIS";
    assert!(matches!(
        RangeNack::try_from(&app),
        Err(Error::InvalidAppName(_))
    ));
    app = range_nack().to_app().unwrap();
    app.subtype = 5;
    assert_eq!(RangeNack::try_from(&app), Err(Error::InvalidSubtype(5)));

    let mut app = echo().to_app().unwrap();
    app.padding = Some(RtcpPadding::new(4).unwrap());
    assert_eq!(RttEcho::try_from(&app), Err(Error::PaddingBitSet));

    let mut too_many = range_nack();
    too_many.ranges = vec![
        PacketRange {
            start: 0,
            additional: 0
        };
        17
    ];
    assert!(matches!(
        too_many.to_app(),
        Err(Error::TooManyRanges { .. })
    ));
}
