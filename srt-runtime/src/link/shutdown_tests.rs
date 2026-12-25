use alloc::vec::Vec;
use core::time::Duration;

use super::*;
use crate::handshake_sm::NegotiatedParams;
use crate::packet::HandshakeExtensionMessageFlags;
use crate::packet::handshake::HS_MSG_FLAG_TLPKTDROP;
use crate::test_support::at;

const LATENCY_US: u64 = 120_000;
const SPACING_US: u64 = 10_000;
const SHUTDOWN_US: u64 = 50_000;

fn link(own: u32, peer: u32, flags: u32) -> Link {
    let params = NegotiatedParams {
        version: 5,
        flags: HandshakeExtensionMessageFlags::new(flags),
        latency: Duration::from_micros(LATENCY_US),
        own_socket_id: own,
        peer_socket_id: peer,
        mtu: 1500,
        max_flow_window_size: 8192,
        stream_id: None,
        group: None,
        sek: None,
        salt: None,
        passphrase: None,
    };
    let caller = CallerParams::new(
        HandshakeConfig::for_profile(broadcast_core::Profile::Server),
        own,
        0,
        TEST_TIMERS,
        crate::test_support::ARQ_BOUNDS,
        alloc::vec![7; KEY_LEN],
        TEST_DRIFT_WINDOW,
    );
    Link::new(Instant::ZERO, &LinkSetup::new(params, 0, 0), &caller)
}

/// A receiver that has been sent packets 0..5, one each 10 ms, without the
/// `lost` ones, and then the sender's SHUTDOWN.
fn after_shutdown(flags: u32, lost: &[u8]) -> (Link, Delivered) {
    let mut sender = link(2, 1, flags);
    let mut receiver = link(1, 2, flags);
    for i in 0..5u8 {
        let now = at(u64::from(i) * SPACING_US);
        sender.send(&[i], now);
        let mut sent = Vec::new();
        sender.flush(now, &mut sent);
        for datagram in sent {
            if !lost.contains(&i) {
                assert!(receiver.on_datagram(&datagram, now).is_empty());
            }
        }
    }
    let now = at(SHUTDOWN_US);
    let shutdown = sender.shutdown_datagram(now).expect("a live sender");
    let delivered = receiver.on_datagram(&shutdown, now);
    (receiver, delivered)
}

/// What the link delivers until it ends, driven by its own deadlines.
fn run_out(link: &mut Link) -> Vec<(u64, DeliveredItem)> {
    let mut now = at(SHUTDOWN_US);
    let mut items = Vec::new();
    while let Some(next) = link.next_deadline(now) {
        now = next;
        let mut sent = Vec::new();
        let delivered = link.poll_io(now, &mut sent);
        assert!(sent.is_empty(), "nothing is sent to a peer that has left");
        items.extend(
            delivered
                .into_items()
                .into_iter()
                .map(|i| (now.as_micros(), i)),
        );
    }
    assert!(link.is_ended());
    items
}

fn payloads(items: &[(u64, DeliveredItem)]) -> Vec<(u64, u8)> {
    items
        .iter()
        .filter_map(|(t, item)| match item {
            DeliveredItem::Payload(p) => Some((*t, p.as_slice()[0])),
            _ => None,
        })
        .collect()
}

#[test]
fn packets_held_at_shutdown_are_delivered_at_their_play_time() {
    let (mut receiver, delivered) = after_shutdown(HS_MSG_FLAG_TLPKTDROP, &[]);
    assert!(delivered.is_empty());
    assert!(!receiver.is_ended());
    assert!(!receiver.send_window_open());
    assert!(receiver.shutdown_datagram(at(SHUTDOWN_US)).is_none());

    let items = run_out(&mut receiver);
    let due = |i: u8| (LATENCY_US + u64::from(i) * SPACING_US, i);
    assert_eq!(payloads(&items), (0..5).map(due).collect::<Vec<_>>());
    assert_eq!(items.len(), 6);
    assert_eq!(
        items[5],
        (due(4).0, DeliveredItem::Ended(LinkEnd::PeerShutdown))
    );
}

#[test]
fn a_shutdown_with_nothing_held_ends_the_link_at_once() {
    let (receiver, delivered) = after_shutdown(HS_MSG_FLAG_TLPKTDROP, &[0, 1, 2, 3, 4]);
    assert_eq!(
        delivered.items(),
        [DeliveredItem::Ended(LinkEnd::PeerShutdown)]
    );
    assert!(receiver.is_ended());
}

#[test]
fn a_gap_no_one_can_fill_is_reported_with_and_without_too_late_drop() {
    for (flags, last_at) in [
        (HS_MSG_FLAG_TLPKTDROP, LATENCY_US + 4 * SPACING_US),
        (0, SHUTDOWN_US + LATENCY_US),
    ] {
        let (mut receiver, _) = after_shutdown(flags, &[2]);
        let items = run_out(&mut receiver);
        let played = payloads(&items);
        assert_eq!(
            played.iter().map(|p| p.1).collect::<Vec<_>>(),
            [0, 1, 3, 4],
            "flags {flags:#x}"
        );
        assert_eq!(played[3].0, last_at, "flags {flags:#x}");
        let damage: Vec<_> = items
            .iter()
            .filter_map(|(_, item)| match item {
                DeliveredItem::Damage(damage) => damage.location().ordinal(),
                _ => None,
            })
            .collect();
        assert_eq!(damage, [2], "flags {flags:#x}");
        assert_eq!(receiver.counts().lost, 1);
    }
}

#[test]
fn a_play_time_past_the_latency_does_not_hold_the_link_open() {
    let (mut receiver, _) = after_shutdown(HS_MSG_FLAG_TLPKTDROP, &[]);
    let mut late = link(2, 1, HS_MSG_FLAG_TLPKTDROP);
    late.next_send_seq = 5;
    late.send(&[5], at(60_000_000));
    let mut sent = Vec::new();
    late.flush(at(60_000_000), &mut sent);
    assert!(receiver.on_datagram(&sent[0], at(SHUTDOWN_US)).is_empty());

    let items = run_out(&mut receiver);
    assert_eq!(
        payloads(&items).last(),
        Some(&(SHUTDOWN_US + LATENCY_US, 5))
    );
}
