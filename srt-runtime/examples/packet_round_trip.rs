//! `packet_round_trip` — parse a real libsrt control packet and write it back
//! byte for byte (`draft-sharabayko-srt-01` §3).
//!
//! The KEEPALIVE and ACKACK were captured from `srt-live-transmit` 1.5.5.
//! [`SrtPacket::parse`] decides between a data and a control packet from the
//! first bit, and `serialize_into` rebuilds the reserved and fixed-value fields.
//!
//! ```text
//! cargo run -p srt-runtime --example packet_round_trip
//! ```

use srt_runtime::SrtPacket;
use srt_runtime::packet::ControlPacket;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    for name in ["srt/libsrt-keepalive.bin", "srt/libsrt-ackack.bin"] {
        let bytes = test_fixtures::read(name);
        let packet = SrtPacket::parse(&bytes)?;
        let kind = match &packet {
            SrtPacket::Control(ControlPacket::KeepAlive(_)) => "KEEPALIVE",
            SrtPacket::Control(ControlPacket::AckAck(_)) => "ACKACK",
            SrtPacket::Control(_) => "another control packet",
            SrtPacket::Data(_) => "a data packet",
            _ => "another packet",
        };
        let mut out = vec![0u8; packet.serialized_len()];
        packet.serialize_into(&mut out)?;
        println!(
            "{name}: {kind}, {} bytes, round trip exact: {}",
            bytes.len(),
            out == bytes
        );
        if out != bytes {
            return Err(format!("{name} did not round-trip").into());
        }
    }
    Ok(())
}
