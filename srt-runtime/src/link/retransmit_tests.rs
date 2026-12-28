use alloc::vec::Vec;
use core::time::Duration;

use super::*;
use crate::handshake_sm::NegotiatedParams;
use crate::packet::{HandshakeExtensionMessageFlags, SrtPacket, SrtTimestamp};
use crate::test_support::at;

pub(super) const LATENCY: Duration = Duration::from_millis(120);
pub(super) const SENDER_ID: u32 = 2;
pub(super) const RECEIVER_ID: u32 = 1;
pub(super) const TLPKTDROP: u32 = crate::packet::handshake::HS_MSG_FLAG_TLPKTDROP;
pub(super) const WINDOW: u32 = 8192;
const LOST_SEQ: u32 = 1;

pub(super) fn link(own: u32, peer: u32) -> Link {
    link_with(own, peer, TLPKTDROP, LATENCY, WINDOW)
}

pub(super) fn link_with(own: u32, peer: u32, flags: u32, latency: Duration, window: u32) -> Link {
    let params = NegotiatedParams {
        version: 5,
        flags: HandshakeExtensionMessageFlags::new(flags),
        latency,
        own_socket_id: own,
        peer_socket_id: peer,
        mtu: 1500,
        max_flow_window_size: window,
        stream_id: None,
        group: None,
        #[cfg(feature = "crypto")]
        sek: None,
        #[cfg(feature = "crypto")]
        salt: None,
        #[cfg(feature = "crypto")]
        passphrase: None,
    };
    let caller = CallerParams::new(
        HandshakeConfig::for_profile(broadcast_core::Profile::Server),
        own,
        0,
        TEST_TIMERS,
        crate::test_support::ARQ_BOUNDS,
        alloc::vec![7; KEY_LEN],
        crate::link::TEST_DRIFT_WINDOW,
    );
    Link::new(Instant::ZERO, &LinkSetup::new(params, 0, 0), &caller)
}

pub(super) fn flushed(link: &mut Link, now: Instant) -> Vec<Vec<u8>> {
    let mut out = Vec::new();
    link.flush(now, &mut out);
    out
}

#[test]
fn a_repaired_packet_is_released_at_its_origin_time_plus_latency() {
    let mut sender = link(SENDER_ID, RECEIVER_ID);
    let mut receiver = link(RECEIVER_ID, SENDER_ID);

    let mut first_stamps = Vec::new();
    for seq in 0..3u32 {
        let t = at(u64::from(seq) * 1_000);
        sender.send(&[seq as u8], t);
        for datagram in flushed(&mut sender, t) {
            let Ok(SrtPacket::Data(dp)) = SrtPacket::parse(&datagram) else {
                continue;
            };
            first_stamps.push(dp.timestamp);
            if dp.seq_number != LOST_SEQ {
                let _ = receiver.on_datagram(&datagram, t);
            }
        }
    }
    assert_eq!(first_stamps.len(), 3);

    const NAK_DELAY_US: u64 = 60_000;
    const REPAIR_FLIGHT_US: u64 = 6_000;
    let mut delivered: Vec<Vec<u8>> = Vec::new();
    let detected_at = at(4_000);
    delivered.extend(receiver.poll(detected_at).payloads().map(<[u8]>::to_vec));
    let naks = flushed(&mut receiver, detected_at);
    assert!(!naks.is_empty());

    let nak_arrives = at(4_000 + NAK_DELAY_US);
    for nak in &naks {
        let _ = sender.on_datagram(nak, nak_arrives);
    }
    let _ = sender.poll(nak_arrives);
    let repairs: Vec<(Vec<u8>, SrtTimestamp)> = flushed(&mut sender, nak_arrives)
        .into_iter()
        .filter_map(|datagram| match SrtPacket::parse(&datagram) {
            Ok(SrtPacket::Data(dp)) => {
                assert!(dp.retransmitted);
                Some((datagram.clone(), dp.timestamp))
            }
            _ => None,
        })
        .collect();
    assert_eq!(repairs.len(), 1, "exactly the lost packet is repaired");
    assert_eq!(repairs[0].1, first_stamps[LOST_SEQ as usize]);

    let arrival_us = 4_000 + NAK_DELAY_US + REPAIR_FLIGHT_US;
    let _ = receiver.on_datagram(&repairs[0].0, at(arrival_us));
    let origin_release_us = 1_000 + micros(LATENCY);
    assert!(arrival_us + micros(LATENCY) > origin_release_us + 10_000);
    delivered.extend(
        receiver
            .poll(at(origin_release_us + 5_000))
            .payloads()
            .map(<[u8]>::to_vec),
    );
    assert_eq!(delivered, [[0u8], [1], [2]]);
}

#[test]
fn a_lost_tail_no_later_packet_reveals_is_retransmitted_and_delivered() {
    const SENT: u32 = 6;
    const REACHED: u32 = 3;
    const STEP_US: u64 = 1_000;
    let mut sender = link(SENDER_ID, RECEIVER_ID);
    let mut receiver = link(RECEIVER_ID, SENDER_ID);

    for seq in 0..SENT {
        let t = at(u64::from(seq) * STEP_US);
        sender.send(&[seq as u8], t);
        for datagram in flushed(&mut sender, t) {
            if let Ok(SrtPacket::Data(dp)) = SrtPacket::parse(&datagram)
                && dp.seq_number < REACHED
            {
                let _ = receiver.on_datagram(&datagram, t);
            }
        }
    }

    let mut delivered: Vec<Vec<u8>> = Vec::new();
    let mut t_us = u64::from(SENT) * STEP_US;
    let horizon_us = 10 * micros(LATENCY);
    while t_us < horizon_us {
        let now = at(t_us);
        delivered.extend(receiver.poll(now).payloads().map(<[u8]>::to_vec));
        for datagram in flushed(&mut receiver, now) {
            let _ = sender.on_datagram(&datagram, now);
        }
        let _ = sender.poll(now);
        for datagram in flushed(&mut sender, now) {
            delivered.extend(
                receiver
                    .on_datagram(&datagram, now)
                    .payloads()
                    .map(<[u8]>::to_vec),
            );
        }
        t_us += STEP_US;
    }
    let expected: Vec<Vec<u8>> = (0..SENT).map(|seq| alloc::vec![seq as u8]).collect();
    assert_eq!(
        delivered, expected,
        "the packets after the last one the receiver saw must be recovered"
    );
    assert_eq!(sender.buffered_count(), 0);
}

fn data_packets(datagrams: &[Vec<u8>]) -> Vec<(u32, bool)> {
    datagrams
        .iter()
        .filter_map(|datagram| match SrtPacket::parse(datagram) {
            Ok(SrtPacket::Data(dp)) => Some((dp.seq_number, dp.retransmitted)),
            _ => None,
        })
        .collect()
}

fn nak(seq: u32) -> Vec<u8> {
    let pkt = ControlPacket::Nak(crate::packet::NakPacket {
        timestamp: SrtTimestamp::ZERO,
        dest_socket_id: SocketId::from_wire(SENDER_ID),
        entries: alloc::vec![crate::packet::LossListEntry::Single(
            crate::packet::SeqNo::from_wire_masked(seq)
        )],
    });
    let mut out = alloc::vec![0u8; pkt.serialized_len()];
    pkt.serialize_into(&mut out).unwrap();
    out
}

#[test]
fn a_retransmission_goes_out_before_queued_new_data() {
    let mut sender = link(SENDER_ID, RECEIVER_ID);
    sender.send(&[0], at(0));
    assert_eq!(data_packets(&flushed(&mut sender, at(0))), [(0, false)]);
    sender.send(&[1], at(1_000));
    sender.send(&[2], at(1_000));
    let _ = sender.on_datagram(&nak(0), at(1_000));
    let _ = sender.poll(at(1_000));
    assert_eq!(
        data_packets(&sender.take_sent()),
        [(0, true), (1, false), (2, false)]
    );
}

#[test]
fn a_sent_packet_is_dropped_once_a_newer_one_comes_after_its_threshold() {
    const THRESHOLD_US: u64 = 1_000_000;
    let mut sender = link(SENDER_ID, RECEIVER_ID);
    sender.send(&[0], at(0));
    let _ = flushed(&mut sender, at(0));
    let _ = sender.poll(at(3 * THRESHOLD_US));
    assert_eq!(sender.buffered_count(), 1, "the last packet stays");

    sender.send(&[1], at(THRESHOLD_US));
    assert_eq!(sender.buffered_count(), 2, "not older than the threshold");
    sender.send(&[2], at(THRESHOLD_US + 1));
    assert_eq!(sender.buffered_count(), 2);
    assert_eq!(sender.counts().send_dropped, 1);
    let sent = data_packets(&sender.take_sent());
    assert_eq!(sent, [(1, false), (2, false)], "nor retransmitted");
}

#[test]
fn a_sender_without_too_late_packet_drop_keeps_every_packet() {
    let mut sender = link_with(SENDER_ID, RECEIVER_ID, 0, LATENCY, WINDOW);
    sender.send(&[0], at(0));
    let _ = flushed(&mut sender, at(0));
    sender.send(&[1], at(60_000_000));
    assert_eq!(sender.buffered_count(), 2);
    assert_eq!(sender.counts().send_dropped, 0);
}

/// 1.25 times this latency is over the second a sender keeps a packet at least.
const LONG_LATENCY: Duration = Duration::from_millis(4_000);
/// Past the first timeout: 330 ms with the initial round-trip estimate.
const TIMED_OUT_US: u64 = 400_000;

#[test]
fn what_only_the_timeout_suggests_waits_for_new_data() {
    let mut sender = link_with(SENDER_ID, RECEIVER_ID, TLPKTDROP, LONG_LATENCY, WINDOW);
    sender.send(&[0], at(0));
    let _ = flushed(&mut sender, at(0));
    let _ = sender.poll(at(0));
    let _ = sender.poll(at(TIMED_OUT_US));
    sender.send(&[1], at(TIMED_OUT_US));
    assert_eq!(data_packets(&sender.take_sent()), [(1, false), (0, true)]);
}

#[test]
fn a_nak_moves_a_timed_out_packet_before_new_data() {
    let mut sender = link_with(SENDER_ID, RECEIVER_ID, TLPKTDROP, LONG_LATENCY, WINDOW);
    sender.send(&[0], at(0));
    let _ = flushed(&mut sender, at(0));
    let _ = sender.poll(at(0));
    let _ = sender.poll(at(TIMED_OUT_US));
    sender.send(&[1], at(TIMED_OUT_US));
    let _ = sender.on_datagram(&nak(0), at(TIMED_OUT_US));
    let _ = sender.poll(at(TIMED_OUT_US));
    assert_eq!(
        data_packets(&sender.take_sent()),
        [(0, true), (1, false)],
        "once, and first"
    );
}

/// The receiver has played on past a packet older than 1.25 times the latency, if it has a
/// newer one.
#[test]
fn the_timeout_resends_what_can_still_be_played_or_a_tail() {
    for (newer, resent) in [(true, 1), (false, 0)] {
        let mut sender = link(SENDER_ID, RECEIVER_ID);
        sender.send(&[0], at(0));
        let _ = flushed(&mut sender, at(0));
        let _ = sender.poll(at(0));
        if newer {
            sender.send(&[1], at(TIMED_OUT_US - 1_000));
            let _ = flushed(&mut sender, at(TIMED_OUT_US - 1_000));
        }
        let _ = sender.poll(at(TIMED_OUT_US));
        assert_eq!(data_packets(&sender.take_sent()), [(resent, true)]);
    }
}

#[test]
fn a_packet_never_sent_is_never_dropped() {
    const QUEUED: usize = 5;
    let mut sender = link(SENDER_ID, RECEIVER_ID);
    for n in 0..QUEUED {
        sender.send(&[n as u8], at(n as u64 * 2_000_000));
    }
    assert_eq!(sender.buffered_count(), QUEUED);
    assert_eq!(sender.counts().send_dropped, 0);
    assert_eq!(data_packets(&sender.take_sent()).len(), QUEUED);
}

#[test]
fn a_full_window_makes_room_without_new_data() {
    const SMALL_WINDOW: u32 = 4;
    let mut sender = link_with(SENDER_ID, RECEIVER_ID, TLPKTDROP, LATENCY, SMALL_WINDOW);
    for n in 0..SMALL_WINDOW {
        sender.send(&[n as u8], at(0));
    }
    let _ = sender.take_sent();
    let _ = sender.poll(at(1_000_000));
    assert!(!sender.send_window_open(), "nothing is too late yet");
    let _ = sender.poll(at(1_000_001));
    assert!(sender.send_window_open());
    assert_eq!(sender.counts().send_dropped, u64::from(SMALL_WINDOW));
}

#[test]
fn a_dropped_packet_leaves_the_resend_queue() {
    let mut sender = link(SENDER_ID, RECEIVER_ID);
    sender.send(&[0], at(0));
    let _ = flushed(&mut sender, at(0));
    let _ = sender.poll(at(0));
    let _ = sender.poll(at(TIMED_OUT_US));
    assert_eq!(sender.data_queued(), 1, "to be resent");
    sender.send(&[1], at(1_000_001));
    assert_eq!(sender.data_queued(), 1, "only the new packet");
}

/// A peer that says what it misses has the rest: the timeout does not resend the whole window
/// while it waits for one repair.
#[test]
fn a_nak_starts_the_timeout_over() {
    let mut sender = link_with(SENDER_ID, RECEIVER_ID, TLPKTDROP, LONG_LATENCY, WINDOW);
    for n in 0..3u8 {
        sender.send(&[n], at(0));
    }
    let _ = sender.take_sent();
    let _ = sender.poll(at(0));
    let asked_at = TIMED_OUT_US / 2;
    let _ = sender.on_datagram(&nak(0), at(asked_at));
    let _ = sender.poll(at(asked_at));
    assert_eq!(data_packets(&sender.take_sent()), [(0, true)]);
    let _ = sender.poll(at(TIMED_OUT_US));
    assert_eq!(data_packets(&sender.take_sent()), []);
    let _ = sender.poll(at(asked_at + TIMED_OUT_US));
    assert_eq!(
        data_packets(&sender.take_sent()),
        [(0, true), (1, true), (2, true)],
        "silence since then"
    );
}
