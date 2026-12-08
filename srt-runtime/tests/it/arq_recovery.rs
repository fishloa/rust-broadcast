//! ARQ recovery integration test — wires a [`Sender`] and [`Receiver`] in
//! memory (no sockets, no threads) and drives them through data loss,
//! NAK-triggered retransmission, and the ACK/ACKACK exchange, per
//! `private/specs-verified/rules/srt-arq.md` (`draft-sharabayko-srt-01` §4.8/§4.8.1/§4.8.2/
//! §4.10).

use broadcast_core::stage::Instant;
use core::time::Duration;

use srt_runtime::arq::{FULL_ACK_PERIOD, Receiver, Sender};
use srt_runtime::packet::{
    AckAckPacket, AckCif, AckNumber, AckPacket, ControlPacket, DataPacket, NakPacket, SeqNo,
};
use srt_runtime::packet::{SocketId, SrtTimestamp};

const RECEIVER_BOUNDS: srt_runtime::arq::ReceiverBounds =
    srt_runtime::arq::ReceiverBounds::for_profile(broadcast_core::Profile::Headend)
        .with_max_tracked_window(1 << 18)
        .with_max_pending_skips(1024)
        .with_max_outstanding_acks(1024);
const SENDER_BOUNDS: srt_runtime::arq::SenderBounds =
    srt_runtime::arq::SenderBounds::for_profile(broadcast_core::Profile::Headend)
        .with_max_nak_seqs_per_packet(1 << 16)
        .with_min_retransmit_interval(core::time::Duration::from_millis(20))
        .with_pacing_burst_packets(16);
const MTU: u32 = 1500;

const SENDER_ID: u32 = 0x1111_1111;
const RECEIVER_ID: u32 = 0x2222_2222;
/// Matches `crate::handshake_config().max_flow_window_size` — this test
/// wires `Receiver` directly (no handshake), so it supplies the same value
/// by hand.
const MAX_FLOW_WINDOW: u32 = 8192;

fn as_ack(bytes: &[u8]) -> Option<AckPacket> {
    match ControlPacket::parse(bytes).unwrap() {
        ControlPacket::Ack(a) => Some(a),
        _ => None,
    }
}

fn as_ackack(bytes: &[u8]) -> Option<AckAckPacket> {
    match ControlPacket::parse(bytes).unwrap() {
        ControlPacket::AckAck(a) => Some(a),
        _ => None,
    }
}

fn as_nak(bytes: &[u8]) -> Option<NakPacket> {
    match ControlPacket::parse(bytes).unwrap() {
        ControlPacket::Nak(n) => Some(n),
        _ => None,
    }
}

/// Positive case: RTT converges, a NAK triggers retransmission of dropped
/// packets, every packet is ultimately delivered in order, and the ACK/
/// ACKACK exchange advances the sender's acknowledged sequence.
#[test]
fn nak_retransmit_recovers_all_packets_in_order_and_rtt_converges() {
    let mut sender = Sender::new(RECEIVER_ID, SENDER_BOUNDS);
    let mut receiver = Receiver::new(SENDER_ID, 0, MAX_FLOW_WINDOW, MTU, RECEIVER_BOUNDS);

    let mut now = Instant::ZERO;
    const TARGET_RTT: Duration = Duration::from_millis(30);

    // --- Phase 1: drive 40 ACK/ACKACK round trips at a fixed simulated
    // network delay, and check RTT converges toward it on both sides
    // (srt-arq.md rules 26-31, 33).
    for _ in 0..40 {
        now = now.saturating_add(Duration::from_millis(50));
        let outputs = receiver.tick(now);
        let ack = outputs
            .iter()
            .find_map(|b| as_ack(b))
            .expect("Full ACK due every 10ms of elapsed time");
        let ackack_bytes = sender
            .on_ack(&ack, now)
            .expect("a Full ACK must trigger an ACKACK (rules 3, 9)");
        let ackack = as_ackack(&ackack_bytes).expect("ACKACK control type");
        // The ACKACK "arrives back" at the receiver one injected RTT later.
        receiver.on_ackack(&ackack, now.saturating_add(TARGET_RTT));
    }

    let receiver_rtt_ms = receiver.rtt().as_millis() as i64;
    assert!(
        (receiver_rtt_ms - 30).abs() <= 5,
        "receiver RTT should converge near the injected 30ms, got {receiver_rtt_ms}ms"
    );
    let sender_rtt_ms = sender.rtt().as_millis() as i64;
    assert!(
        (sender_rtt_ms - 30).abs() <= 15,
        "sender RTT (derived from each ACK's carried value, rule 33) should \
         also converge toward 30ms, got {sender_rtt_ms}ms"
    );

    now = now.saturating_add(Duration::from_millis(50));

    // --- Phase 2: send 10 data packets, drop #3 and #7 "in transit".
    const TOTAL: u32 = 10;
    const DROPPED: [u32; 2] = [3, 7];
    let mut in_flight: Vec<Vec<u8>> = Vec::new();
    for seq in 0..TOTAL {
        let payload = alloc_payload(seq);
        let bytes = sender
            .on_data(seq, seq, &payload, now)
            .expect("in-range numbers");
        if !DROPPED.contains(&seq) {
            in_flight.push(bytes);
        }
        now = now.saturating_add(Duration::from_millis(1));
    }
    assert_eq!(sender.buffered_count(), TOTAL as usize);

    let mut delivered_order: Vec<u32> = Vec::new();
    let mut naks: Vec<Vec<u8>> = Vec::new();
    for bytes in &in_flight {
        let dp = DataPacket::parse(bytes).unwrap();
        let outcome = receiver.feed_data(dp.seq_number, now);
        delivered_order.extend(outcome.delivered);
        if let Some(nak) = outcome.nak {
            naks.push(nak);
        }
        now = now.saturating_add(Duration::from_millis(1));
    }
    assert_eq!(
        naks.len(),
        2,
        "each dropped packet opens exactly one new gap (rules 4, 14)"
    );
    assert_eq!(receiver.loss_list_len(), 2);
    assert!(
        delivered_order.len() < TOTAL as usize,
        "in-order delivery must stall at the first gap"
    );

    // Feed the NAKs to the sender; it must prioritize retransmitting
    // exactly the two dropped packets (rules 5, 15, 16, 18).
    for nak in &naks {
        let n = as_nak(nak).expect("NAK control type");
        sender.on_nak(&n);
    }
    let retransmits = sender.tick(now);
    assert_eq!(
        retransmits.len(),
        2,
        "the receiver's NAK must trigger sender retransmission of exactly \
         the dropped packets"
    );
    for (_, bytes) in &retransmits {
        let dp = DataPacket::parse(bytes).unwrap();
        assert!(
            dp.retransmitted,
            "a retransmitted data packet must set the R flag"
        );
        assert!(DROPPED.contains(&dp.seq_number));
        let outcome = receiver.feed_data(dp.seq_number, now);
        delivered_order.extend(outcome.delivered);
        assert!(
            outcome.nak.is_none(),
            "filling an already-known gap must not open a new one"
        );
        now = now.saturating_add(Duration::from_millis(1));
    }

    assert_eq!(
        delivered_order,
        (0..TOTAL).collect::<Vec<u32>>(),
        "every packet must ultimately be delivered, in order"
    );
    assert_eq!(receiver.ack_point(), TOTAL);
    assert_eq!(receiver.loss_list_len(), 0);

    // --- Phase 3: the next Full ACK/ACKACK exchange advances the sender's
    // acknowledged sequence and frees its send buffer (rules 1, 7, 8).
    now = now.saturating_add(FULL_ACK_PERIOD + Duration::from_millis(1));
    let outputs = receiver.tick(now);
    let ack = outputs
        .iter()
        .find_map(|b| as_ack(b))
        .expect("Full ACK due");
    match ack.cif {
        AckCif::Full { last_ack_seq, .. } => {
            assert_eq!(last_ack_seq, SeqNo::try_new(TOTAL).expect("fits 31 bits"));
        }
        other => panic!("expected a Full ACK CIF, got {other:?}"),
    }
    let ackack_bytes = sender
        .on_ack(&ack, now)
        .expect("Full ACK triggers an ACKACK");
    assert_eq!(
        sender.buffered_count(),
        0,
        "the ACK must free every acknowledged packet from the send buffer"
    );
    let ackack = as_ackack(&ackack_bytes).unwrap();
    receiver.on_ackack(&ackack, now.saturating_add(Duration::from_millis(5)));
}

/// Negative case: a loss-free run must never emit a NAK, either from the
/// immediate gap-detection path or the periodic-NAK timer.
#[test]
fn zero_loss_run_emits_no_spurious_naks() {
    let mut sender = Sender::new(RECEIVER_ID, SENDER_BOUNDS);
    let mut receiver = Receiver::new(SENDER_ID, 0, MAX_FLOW_WINDOW, MTU, RECEIVER_BOUNDS);
    let mut now = Instant::ZERO;

    for seq in 0..50u32 {
        let payload = alloc_payload(seq);
        let bytes = sender
            .on_data(seq, seq, &payload, now)
            .expect("in-range numbers");
        let dp = DataPacket::parse(&bytes).unwrap();
        let outcome = receiver.feed_data(dp.seq_number, now);
        assert!(
            outcome.nak.is_none(),
            "no loss occurred; feed_data must not emit a NAK for seq {seq}"
        );
        now = now.saturating_add(Duration::from_millis(1));
    }

    // Drive well past several NAKInterval/Full-ACK periods; still nothing,
    // because the loss list stays empty (srt-arq.md rules 21-22).
    for _ in 0..20 {
        now = now.saturating_add(Duration::from_millis(50));
        let outputs = receiver.tick(now);
        for bytes in &outputs {
            assert!(
                as_nak(bytes).is_none(),
                "a zero-loss run must never emit a NAK"
            );
        }
    }

    assert_eq!(receiver.ack_point(), 50);
    assert_eq!(receiver.loss_list_len(), 0);
}

fn alloc_payload(seq: u32) -> Vec<u8> {
    format!("payload-{seq}").into_bytes()
}

#[test]
fn receiver_ack_point_crosses_a_dropreq_range_announced_ahead_of_it() {
    let mut r = Receiver::new(RECEIVER_ID, 0, MAX_FLOW_WINDOW, MTU, RECEIVER_BOUNDS);
    let t = Instant::ZERO;
    r.feed_data(0, t);
    r.feed_data(5, t);
    r.skip_range(3, 4);
    r.feed_data(1, t);
    r.feed_data(2, t);
    assert_eq!(
        r.ack_point(),
        6,
        "0,1,2 delivered, 3..=4 dropped by the sender, 5 held: ack point must reach 6"
    );
}

#[test]
fn receiver_ignores_a_dropreq_range_wider_than_the_flow_window() {
    let mut r = Receiver::new(RECEIVER_ID, 0, MAX_FLOW_WINDOW, MTU, RECEIVER_BOUNDS);
    r.feed_data(0, Instant::ZERO);
    r.skip_range(1, 0x3FFF_FFFF);
    let out = r.feed_data(1, Instant::ZERO);
    assert_eq!(
        out.delivered,
        vec![1],
        "ack point jumped to {:#x}; seq 1 was discarded as a duplicate",
        r.ack_point()
    );
}

#[test]
fn sender_ignores_an_ack_beyond_the_highest_sent_sequence() {
    let mut s = Sender::new(RECEIVER_ID, SENDER_BOUNDS);
    for seq in 0..5u32 {
        s.on_data(seq, seq, b"x", Instant::ZERO).unwrap();
    }
    let ack = AckPacket {
        ack_number: AckNumber::ZERO,
        timestamp: SrtTimestamp::ZERO,
        dest_socket_id: SocketId::from_wire(RECEIVER_ID),
        cif: AckCif::Light {
            last_ack_seq: SeqNo::try_new(1000).expect("fits 31 bits"),
        },
    };
    s.on_ack(&ack, Instant::ZERO);
    assert_eq!(
        s.buffered_count(),
        5,
        "seqs 0..=4 were sent; an ACK for 1000 acknowledges unsent data"
    );
}
