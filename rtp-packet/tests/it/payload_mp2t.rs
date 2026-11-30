//! `payload::mp2t` (RFC 2250 §2) against the librist Simple Profile capture
//! (`private/fixtures/rist/rist-simple-profile-librist.bin`: 1 200 datagrams,
//! payload type 33, seven TS packets each) and the packetiser's edge cases.

use broadcast_core::Parse;
use rtp_packet::payload::mp2t::{
    CLOCK_RATE, MAX_PAYLOAD, PAYLOAD_TYPE, Packetiser, SyncCheck, TS_PACKETS_PER_PACKET,
    is_aligned_ts, rtpmap, ts_payload,
};
use rtp_packet::{Error, RtpPacket};

const FIXTURE: &str = "rist/rist-simple-profile-librist.bin";
const LEN_PREFIX: usize = 4;
const TS_PACKET: usize = 188;

fn ts_packets(n: usize) -> Vec<u8> {
    let mut out = vec![0u8; n * TS_PACKET];
    for (i, packet) in out.chunks_mut(TS_PACKET).enumerate() {
        packet[0] = 0x47;
        packet[1] = u8::try_from(i).unwrap_or(0);
    }
    out
}

#[test]
fn every_librist_datagram_carries_an_aligned_ts_payload() {
    let Some(path) = test_fixtures::require(FIXTURE, "payload_mp2t") else {
        return;
    };
    let file = std::fs::read(path).expect("read");
    let (mut at, mut count) = (0usize, 0usize);
    while at < file.len() {
        let len = u32::from_be_bytes(file[at..at + LEN_PREFIX].try_into().unwrap()) as usize;
        let datagram = &file[at + LEN_PREFIX..at + LEN_PREFIX + len];
        at += LEN_PREFIX + len;
        count += 1;
        let packet = RtpPacket::parse(datagram).expect("RTP");
        assert_eq!(packet.payload_type, PAYLOAD_TYPE);
        for check in [SyncCheck::First, SyncCheck::Every] {
            let (offset, payload_len) = ts_payload(datagram, check).expect("aligned TS");
            assert_eq!(&datagram[offset..offset + payload_len], packet.payload);
        }
        assert_eq!(packet.payload.len(), MAX_PAYLOAD);
    }
    assert_eq!(count, 1_200);
}

#[test]
fn a_real_payload_survives_the_packetiser_unchanged() {
    let Some(path) = test_fixtures::require(FIXTURE, "payload_mp2t") else {
        return;
    };
    let file = std::fs::read(path).expect("read");
    let len = u32::from_be_bytes(file[..LEN_PREFIX].try_into().unwrap()) as usize;
    let original = RtpPacket::parse(&file[LEN_PREFIX..LEN_PREFIX + len]).expect("RTP");
    let mut packetiser = Packetiser::new(original.ssrc.get(), original.sequence_number.get());
    let out = packetiser
        .packetise(original.payload, original.timestamp)
        .expect("packetise");
    assert_eq!(out.len(), 1);
    assert_eq!(out[0], file[LEN_PREFIX..LEN_PREFIX + len]);
}

#[test]
fn alignment_checks_first_or_every_sync_byte() {
    let mut payload = ts_packets(2);
    assert!(is_aligned_ts(&payload, SyncCheck::Every));
    payload[TS_PACKET] = 0;
    assert!(is_aligned_ts(&payload, SyncCheck::First));
    assert!(!is_aligned_ts(&payload, SyncCheck::Every));
    assert!(!is_aligned_ts(&[], SyncCheck::First));
    assert!(!is_aligned_ts(&payload[..TS_PACKET - 1], SyncCheck::First));
    let mut bad_first = ts_packets(1);
    bad_first[0] = 0;
    assert!(!is_aligned_ts(&bad_first, SyncCheck::First));
}

#[test]
fn a_bare_ts_datagram_is_not_an_rtp_ts_payload() {
    assert_eq!(ts_payload(&ts_packets(7), SyncCheck::First), None);
}

#[test]
fn rows_share_one_timestamp_and_date_a_short_row_separately() {
    let mut packetiser = Packetiser::new(1, 0);
    let mut short_reads = 0u32;
    let whole = ts_packets(TS_PACKETS_PER_PACKET * 2);
    let packets = packetiser
        .rows(&whole, 777, || {
            short_reads += 1;
            0
        })
        .expect("rows");
    assert_eq!(packets.len(), 2);
    assert_eq!(short_reads, 0);
    for packet in &packets {
        assert_eq!(RtpPacket::parse(packet).expect("parse").timestamp, 777);
    }

    let mut packetiser = Packetiser::new(1, 0);
    let mut data = ts_packets(TS_PACKETS_PER_PACKET);
    data.extend_from_slice(&ts_packets(1));
    let packets = packetiser.rows(&data, 777, || 900).expect("rows");
    assert_eq!(RtpPacket::parse(&packets[0]).expect("parse").timestamp, 777);
    assert_eq!(RtpPacket::parse(&packets[1]).expect("parse").timestamp, 900);
}

#[test]
fn seven_ts_packets_make_one_unmarked_packet_and_eight_make_two() {
    let mut packetiser = Packetiser::new(0xDEAD_BEEF, 0x1234);
    let ts = ts_packets(TS_PACKETS_PER_PACKET);
    let packets = packetiser.packetise(&ts, 0x0100_0000).expect("packetise");
    assert_eq!(packets.len(), 1);
    let packet = RtpPacket::parse(&packets[0]).expect("parse");
    assert_eq!(packet.payload_type, PAYLOAD_TYPE);
    assert!(!packet.marker);
    assert_eq!(packet.sequence_number.get(), 0x1234);
    assert_eq!(packet.timestamp, 0x0100_0000);
    assert_eq!(packet.ssrc.get(), 0xDEAD_BEEF);
    assert_eq!(packet.payload, &ts[..]);
    assert_eq!(packetiser.next_seq(), 0x1235);

    let mut packetiser = Packetiser::new(1, 0);
    let ts = ts_packets(TS_PACKETS_PER_PACKET + 1);
    let packets = packetiser.packetise(&ts, 9000).expect("packetise");
    let first = RtpPacket::parse(&packets[0]).expect("parse");
    let second = RtpPacket::parse(&packets[1]).expect("parse");
    assert_eq!(
        (first.payload.len(), second.payload.len()),
        (MAX_PAYLOAD, TS_PACKET)
    );
    assert_eq!(
        (first.sequence_number.get(), second.sequence_number.get()),
        (0, 1)
    );
    assert_eq!(first.timestamp, second.timestamp);
}

#[test]
fn a_partial_ts_packet_is_refused_and_consumes_nothing() {
    let mut packetiser = Packetiser::new(1, 0);
    let err = packetiser
        .packetise(&ts_packets(1)[..100], 0)
        .expect_err("partial TS packet");
    assert!(matches!(err, Error::InvalidValue(_)), "{err:?}");
    assert_eq!(packetiser.next_seq(), 0);
}

#[test]
fn the_sequence_number_wraps_at_sixteen_bits() {
    let mut packetiser = Packetiser::new(1, u16::MAX);
    let packets = packetiser
        .packetise(&ts_packets(TS_PACKETS_PER_PACKET + 1), 0)
        .expect("packetise");
    let first = RtpPacket::parse(&packets[0]).expect("parse");
    let second = RtpPacket::parse(&packets[1]).expect("parse");
    assert_eq!(
        (first.sequence_number.get(), second.sequence_number.get()),
        (u16::MAX, 0)
    );
    assert_eq!(packetiser.next_seq(), 1);
}

#[test]
fn the_rtpmap_is_the_static_type_on_its_ninety_kilohertz_clock() {
    assert_eq!(rtpmap(), "33 MP2T/90000");
    assert_eq!(PAYLOAD_TYPE, 33);
    assert_eq!(CLOCK_RATE, 90_000);
}
