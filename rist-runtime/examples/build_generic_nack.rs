//! Build a Generic NACK (RFC 4585), serialize, parse back, and print.
//!
//! Usage: cargo run -p rist-runtime --example build_generic_nack

use broadcast_core::{Parse, Serialize};
use rtp_packet::Ssrc;
use rtp_packet::rtcp::{GenericNack, NackFci};

fn main() {
    let nack = GenericNack {
        sender_ssrc: Ssrc::new(0x1111_2222),
        media_ssrc: Ssrc::new(0x3333_4444),
        entries: vec![
            NackFci {
                pid: 100,
                blp: 0x0000,
            },
            NackFci {
                pid: 200,
                blp: 0x0003,
            },
        ],
        padding: None,
    };

    let bytes = nack.try_to_bytes().unwrap();
    println!("Serialized {} bytes", bytes.len());
    println!("Wire: {bytes:02X?}");

    let parsed = GenericNack::parse(&bytes).expect("round-trip parse");
    assert_eq!(parsed, nack, "round-trip mismatch");

    println!("\nGeneric NACK:");
    println!("  SSRC sender: 0x{:08X}", parsed.sender_ssrc.get());
    println!("  SSRC media:  0x{:08X}", parsed.media_ssrc.get());
    for (i, fci) in parsed.entries.iter().enumerate() {
        println!("  NACK[{i}]: PID={}, BLP=0x{:04X}", fci.pid, fci.blp);
    }
}
