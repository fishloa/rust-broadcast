//! Reassemble an SNDU from whole TS packets, discarding a legal duplicate.
//!
//! A 500-byte PDU spans three TS packets. The second packet is sent twice with the same
//! continuity counter; `push_with_continuity` reports the repeat as a duplicate instead of
//! appending it again.
//!
//! ```sh
//! cargo run -p ule --example receive_ts_packets
//! ```

use mpeg_ts::ts::TsPacket;
use ule::{ETHERTYPE_IPV4, PADDING_BYTE, Sndu, TS_PAYLOAD_LEN, TypeField, UleReceiver};

const TS_PACKET_LEN: usize = 188;
const TS_SYNC: u8 = 0x47;
const PUSI_BIT: u8 = 0x40;
const ULE_PID_HIGH: u8 = 0x01;
const ULE_PID_LOW: u8 = 0x00;
const PAYLOAD_ONLY: u8 = 0x10;
const PAYLOAD_POINTER_LEN: usize = 1;
const PDU_LEN: usize = 500;

fn ts_packet(pusi: bool, counter: u8, payload: &[u8]) -> [u8; TS_PACKET_LEN] {
    let mut packet = [PADDING_BYTE; TS_PACKET_LEN];
    packet[0] = TS_SYNC;
    packet[1] = ULE_PID_HIGH | if pusi { PUSI_BIT } else { 0 };
    packet[2] = ULE_PID_LOW;
    packet[3] = PAYLOAD_ONLY | counter;
    packet[4..4 + payload.len()].copy_from_slice(payload);
    packet
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let pdu: Vec<u8> = (0..=u8::MAX).cycle().take(PDU_LEN).collect();
    let sndu = Sndu::new(TypeField::EtherType(ETHERTYPE_IPV4), None, &pdu);
    let mut wire = vec![0u8; sndu.serialized_len()];
    sndu.serialize_into(&mut wire)?;

    let first_len = TS_PAYLOAD_LEN - PAYLOAD_POINTER_LEN;
    let mut first_payload = vec![0u8];
    first_payload.extend_from_slice(&wire[..first_len]);
    let first = ts_packet(true, 0, &first_payload);
    let second_end = first_len + TS_PAYLOAD_LEN;
    let second = ts_packet(false, 1, &wire[first_len..second_end]);
    let third = ts_packet(false, 2, &wire[second_end..]);

    let mut receiver = UleReceiver::new();
    let mut completed = Vec::new();
    for raw in [&first, &second, &second, &third] {
        let packet = TsPacket::parse(raw)?;
        let payload = packet.payload.ok_or("packet carries no payload")?;
        let (fed, done) = receiver.push_with_continuity(
            payload,
            packet.header.pusi,
            packet.header.continuity_counter,
            false,
        );
        println!(
            "counter {}: {fed:?}, {} SNDU(s) complete",
            packet.header.continuity_counter.value(),
            done.len()
        );
        completed.extend(done);
    }

    assert_eq!(completed.len(), 1);
    assert_eq!(Sndu::parse(&completed[0])?, sndu);
    println!("reassembled one SNDU of {} bytes", completed[0].len());
    Ok(())
}
