//! The whole RIST recovery path in memory (VSF TR-06-1:2020 §5.3): a sender
//! buffers four packets, the receiver misses two, asks for them with a Range
//! NACK once the reorder section has passed, and the sender resends exactly
//! those two.
//!
//! [`Receiver`] tracks sequence numbers on the caller's clock and reports the
//! losses that are due; [`RangeNack`] carries them on the wire; [`Sender`]
//! answers from its buffer of recently sent packets.
//!
//! Usage: cargo run -p rist-runtime --example arq_recovery

use broadcast_core::{Parse, Serialize};
use core::time::Duration;
use rist_runtime::RangeNack;
use rist_runtime::arq::{ArqConfig, Receiver, Sender};

const SENDER_BUFFER_PACKETS: usize = 64;
const TICK_MS: u64 = 10;
const GIVE_UP_MS: u64 = 2_000;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let ms = Duration::from_millis;

    let mut tx = Sender::new(SENDER_BUFFER_PACKETS, ms(20));
    for seq in 100u16..=103 {
        tx.on_sent(seq, u32::from(seq) * 90, &[seq as u8; 4]);
    }

    let mut rx = Receiver::new(ArqConfig::appendix_b_defaults());
    rx.feed(100, ms(0));
    rx.feed(103, ms(1));

    let mut now = 0;
    let due = loop {
        let due = rx.tick(ms(now)).due;
        if !due.is_empty() {
            break due;
        }
        if now >= GIVE_UP_MS {
            return Err("the receiver never asked for the missing packets".into());
        }
        now += TICK_MS;
    };
    println!("at {now} ms the receiver asks for {due:?}");

    let nack = RangeNack {
        ssrc_media: 0x1234_5678,
        ranges: due,
        padding: vec![],
    };
    let wire = nack.try_to_bytes()?;
    let received = RangeNack::parse(&wire)?;
    let resent: Vec<u16> = tx
        .on_range_nack(&received, ms(now))
        .iter()
        .map(|packet| packet.seq)
        .collect();
    println!(
        "{}-byte Range NACK; the sender resends {resent:?}",
        wire.len()
    );
    if resent != [101, 102] {
        return Err("expected exactly the two lost packets".into());
    }
    Ok(())
}
