use mpeg_ts::ts::{TS_PACKET_SIZE, TsHeader, TsPacket};

const SYNC: u8 = 0x47;
const PRIORITY_BIT: u8 = 0x20;
const PAYLOAD_ONLY: u8 = 0x10;

fn packet(byte1: u8) -> [u8; TS_PACKET_SIZE] {
    let mut raw = [0xFF; TS_PACKET_SIZE];
    raw[..4].copy_from_slice(&[SYNC, byte1, 0x42, PAYLOAD_ONLY]);
    raw
}

#[test]
fn the_priority_bit_is_read_beside_the_header_and_written_back() {
    let raw = packet(PRIORITY_BIT | 0x01);
    let header = TsHeader::parse(&raw[..4]).unwrap();
    assert!(TsHeader::transport_priority(&raw[..4]).unwrap());
    assert!(TsPacket::parse(&raw).unwrap().transport_priority());
    assert_eq!(header.to_bytes_with_priority(true), raw[..4]);
    assert_ne!(header.to_bytes(), raw[..4]);
    let clear = packet(0x01);
    assert!(!TsPacket::parse(&clear).unwrap().transport_priority());
    assert_eq!(header.to_bytes_with_priority(false), clear[..4]);
}
