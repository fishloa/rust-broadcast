//! A retransmission carries the timestamp its packet was first sent with
//! (`private/specs-verified/rules/srt-tsbpd.md` rules 4-5, `draft-sharabayko-srt-01` §4.5).

use broadcast_core::stage::Instant;
use core::time::Duration;
use srt_runtime::arq::Sender;
use srt_runtime::packet::{DataPacket, LossListEntry, NakPacket, SeqNo};

use crate::ARQ_BOUNDS;

fn nak_for(seq: u32) -> NakPacket {
    NakPacket {
        timestamp: srt_runtime::packet::SrtTimestamp::ZERO,
        dest_socket_id: srt_runtime::packet::SocketId::from_wire(7),
        entries: vec![LossListEntry::Single(SeqNo::try_new(seq).unwrap())],
    }
}

#[test]
fn retransmission_keeps_the_first_transmission_timestamp() {
    let mut sender = Sender::new(7, ARQ_BOUNDS.sender);
    let first_at = Instant::from_micros(1_000_000);
    let original = sender.on_data(5, 5, b"payload", first_at).unwrap();
    let original = DataPacket::parse(&original).unwrap();

    sender.on_nak(&nak_for(5));
    let resent_at = first_at.saturating_add(Duration::from_millis(250));
    let out = sender.tick(resent_at);
    assert_eq!(out.len(), 1);
    let resent = DataPacket::parse(&out[0].1).unwrap();

    assert!(resent.retransmitted);
    assert_eq!(resent.timestamp, original.timestamp);
    assert_eq!(resent.seq_number, original.seq_number);
    assert_eq!(resent.data, original.data);
}
