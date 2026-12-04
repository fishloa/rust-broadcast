//! Put RTP packets back in order, ask for the missing one, and give up on it
//! (RFC 3550 §5.1 and Appendix A.1, RFC 4585 §6.2.1).
//!
//! [`SeqValidity`] decides whether each sequence number belongs to the source
//! being followed. [`ReorderBuffer`] holds packets that arrive ahead of a hole
//! and releases them in order once it fills. For the packet still missing the
//! receiver sends a [`GenericNack`]; when the caller's wait is over it skips
//! the hole with [`ReorderBuffer::skip_to`]. How long to wait is the caller's
//! decision.
//!
//! Run with `cargo run -p rtp-packet --example reorder_and_nack`.

use broadcast_core::{Parse, Serialize};
use rtp_packet::rtcp::{GenericNack, NackFci};
use rtp_packet::{ReorderBuffer, SeqValidity, SeqVerdict, Ssrc};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let arrivals: [u16; 6] = [100, 101, 103, 102, 105, 106];
    let mut validity = SeqValidity::default();
    validity.init_seq(arrivals[0]);
    let mut buffer: ReorderBuffer<u16> = ReorderBuffer::new();
    buffer.restart(arrivals[0]);
    let mut delivered = Vec::new();

    for seq in arrivals {
        let verdict = validity.update_seq(seq);
        if !matches!(verdict, SeqVerdict::Valid { .. }) {
            println!("{seq}: {verdict}");
            continue;
        }
        let distance = buffer.distance(seq);
        if distance == 0 {
            delivered.push(seq);
            buffer.advance();
            buffer.drain(|held| delivered.push(held));
        } else {
            println!("{seq}: held, {distance} ahead of {}", buffer.expected());
            buffer.hold(distance, seq);
        }
    }
    println!("delivered {delivered:?}, waiting for {}", buffer.expected());

    let nack = GenericNack {
        sender_ssrc: Ssrc::new(0xAAAA_0001),
        media_ssrc: Ssrc::new(0xBBBB_0002),
        entries: vec![NackFci {
            pid: buffer.expected(),
            blp: 0,
        }],
        padding: None,
    };
    let mut wire = vec![0u8; nack.serialized_len()];
    nack.serialize_into(&mut wire)?;
    println!(
        "Generic NACK for {}: {} bytes",
        buffer.expected(),
        wire.len()
    );
    if GenericNack::parse(&wire)? != nack {
        return Err("the NACK did not round-trip".into());
    }

    let (next, _) = buffer
        .first_held()
        .ok_or("a packet is held past the hole")?;
    let skipped = buffer.skip_to(next);
    buffer.drain(|held| delivered.push(held));
    println!(
        "gave up on {} packet(s); delivered {delivered:?}",
        skipped.lost()
    );
    if delivered != [100, 101, 102, 103, 105, 106] {
        return Err("expected everything but 104, in order".into());
    }
    Ok(())
}
