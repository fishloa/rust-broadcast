//! Build a Generic NACK (RFC 4585 §6.2.1) for a list of missing sequence
//! numbers, serialize it, parse it back, and print it. [`seqs_to_fci`] packs
//! the sorted list into PID and bitmask entries: 100 alone, then 200 with 201
//! and 202 in the bitmask.
//!
//! Usage: cargo run -p rist-runtime --example build_generic_nack

use broadcast_core::{Parse, Serialize};
use rist_runtime::arq::seqs_to_fci;
use rtp_packet::Ssrc;
use rtp_packet::rtcp::GenericNack;

fn main() {
    let nack = GenericNack {
        sender_ssrc: Ssrc::new(0x1111_2222),
        media_ssrc: Ssrc::new(0x3333_4444),
        entries: seqs_to_fci(&[100, 200, 201, 202]),
        padding: None,
    };

    let bytes = nack.try_to_bytes().unwrap();
    println!("Serialized {} bytes", bytes.len());
    println!("Wire: {bytes:02X?}");

    let parsed = GenericNack::parse(&bytes).expect("round-trip parse");
    assert_eq!(parsed.entries.len(), 2, "two FCI entries");
    assert_eq!(
        (parsed.entries[1].pid, parsed.entries[1].blp),
        (200, 0x0003)
    );
    assert_eq!(parsed, nack, "round-trip mismatch");

    println!("\nGeneric NACK:");
    println!("  SSRC sender: 0x{:08X}", parsed.sender_ssrc.get());
    println!("  SSRC media:  0x{:08X}", parsed.media_ssrc.get());
    for (i, fci) in parsed.entries.iter().enumerate() {
        println!("  NACK[{i}]: PID={}, BLP=0x{:04X}", fci.pid, fci.blp);
    }
}
