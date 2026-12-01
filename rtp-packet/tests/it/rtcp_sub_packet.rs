//! `CompoundPacket::sub_packets` and `write_sub_packet`: framing a compound
//! packet by its common headers alone, with the padding region kept verbatim.

use rtp_packet::rtcp::{
    CompoundPacket, Error, PT_APP, PT_SENDER_REPORT, RTCP_HEADER_LEN, write_sub_packet,
};

const SSRC: [u8; 4] = [0, 0, 0, 7];
const APP_NAME: [u8; 4] = *b"TEST";
const APP_SUBTYPE: u8 = 5;
const FILL: [u8; 3] = [0, 0, 0];

fn app_body() -> Vec<u8> {
    [SSRC, APP_NAME].concat()
}

fn padded_app() -> Vec<u8> {
    let mut bytes = vec![0; RTCP_HEADER_LEN + app_body().len() + FILL.len() + 1];
    write_sub_packet(&mut bytes, APP_SUBTYPE, PT_APP, &app_body(), &FILL).expect("write");
    bytes
}

#[test]
fn a_written_sub_packet_frames_back_into_its_parts() {
    let bytes = padded_app();
    let subs: Vec<_> = CompoundPacket::sub_packets(&bytes)
        .collect::<Result<_, _>>()
        .expect("frame");
    assert_eq!(subs.len(), 1);
    let sub = subs[0];
    assert!(sub.header().padding);
    assert_eq!(sub.header().count, APP_SUBTYPE);
    assert_eq!(sub.header().packet_type, PT_APP);
    assert_eq!(sub.body().expect("body"), app_body());
    assert_eq!(sub.padding_fill().expect("fill"), FILL);
    assert_eq!(sub.padding_len().expect("count"), FILL.len() + 1);
    assert_eq!(sub.bytes(), bytes);
}

#[test]
fn an_unpadded_sub_packet_has_no_fill() {
    let mut bytes = vec![0; RTCP_HEADER_LEN + app_body().len()];
    write_sub_packet(&mut bytes, APP_SUBTYPE, PT_APP, &app_body(), &[]).expect("write");
    let sub = CompoundPacket::sub_packets(&bytes)
        .next()
        .expect("one")
        .expect("frame");
    assert!(!sub.header().padding);
    assert_eq!(sub.padding_len(), Ok(0));
    assert!(sub.padding_fill().expect("fill").is_empty());
}

#[test]
fn sub_packets_come_out_in_wire_order() {
    let mut bytes = padded_app();
    let mut second = vec![0; RTCP_HEADER_LEN + app_body().len()];
    write_sub_packet(&mut second, 0, PT_SENDER_REPORT, &app_body(), &[]).expect("write");
    bytes.extend_from_slice(&second);
    let types: Vec<u8> = CompoundPacket::sub_packets(&bytes)
        .map(|sub| sub.expect("frame").header().packet_type)
        .collect();
    assert_eq!(types, [PT_APP, PT_SENDER_REPORT]);
}

#[test]
fn a_sub_packet_cut_short_is_one_error_and_ends_the_walk() {
    let bytes = padded_app();
    let mut subs = CompoundPacket::sub_packets(&bytes[..bytes.len() - 1]);
    assert!(matches!(subs.next(), Some(Err(Error::BufferTooShort(_)))));
    assert!(subs.next().is_none());
}

#[test]
fn a_zero_padding_count_is_refused_when_read() {
    let mut bytes = padded_app();
    let last = bytes.len() - 1;
    bytes[last] = 0;
    let sub = CompoundPacket::sub_packets(&bytes)
        .next()
        .expect("one")
        .expect("frame");
    assert!(matches!(
        sub.padding_len(),
        Err(Error::InvalidPaddingCount(_))
    ));
}

#[test]
fn writing_refuses_what_cannot_be_framed() {
    let mut buf = [0u8; 64];
    assert!(matches!(
        write_sub_packet(&mut buf, 32, PT_APP, &app_body(), &[]),
        Err(Error::InvalidValue(_))
    ));
    assert!(matches!(
        write_sub_packet(&mut buf, 0, PT_APP, &[1, 2, 3], &[]),
        Err(Error::InvalidValue(_))
    ));
    let oversized_fill = [0u8; 256];
    let mut big = vec![0u8; 512];
    assert!(matches!(
        write_sub_packet(&mut big, 0, PT_APP, &[], &oversized_fill),
        Err(Error::InvalidValue(_))
    ));
    let mut short = [0u8; 8];
    assert!(matches!(
        write_sub_packet(&mut short, 0, PT_APP, &app_body(), &[]),
        Err(Error::OutputBufferTooSmall(_))
    ));
}
