use core::time::Duration;

use super::*;
use crate::handshake_sm::NegotiatedParams;
use crate::km_refresh::KmRefreshThresholds;
use crate::packet::{HandshakeExtensionMessageFlags, SrtPacket};
use crate::test_support::at;

const REFRESH: u64 = 20;
const PRE_ANNOUNCE: u64 = 5;
const KEY_LIMIT: u64 = 30;

fn link(limit: u64) -> Link {
    let params = NegotiatedParams {
        version: 5,
        flags: HandshakeExtensionMessageFlags::new(0),
        latency: Duration::from_millis(120),
        own_socket_id: 2,
        peer_socket_id: 1,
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
        0,
        0,
        TEST_TIMERS,
        crate::test_support::ARQ_BOUNDS,
        alloc::vec![7; KEY_LEN],
        crate::link::TEST_DRIFT_WINDOW,
    )
    .with_km_refresh_thresholds(KmRefreshThresholds::new(REFRESH, PRE_ANNOUNCE).unwrap());
    let mut link = Link::new(Instant::ZERO, &LinkSetup::new(params, 0, 0), &caller);
    link.install_active_parity(KeyParity::Even);
    link.set_passphrase(b"passphrase".to_vec());
    link.tx_key_limit = limit;
    link
}

fn data_datagrams(link: &mut Link) -> usize {
    link.take_sent()
        .iter()
        .filter(|d| matches!(SrtPacket::parse(d), Ok(SrtPacket::Data(_))))
        .count()
}

#[test]
fn an_unconfirmed_refresh_is_reported_and_the_key_is_never_used_past_its_limit() {
    let mut link = link(KEY_LIMIT);
    let mut ended = None;
    for i in 0..=KEY_LIMIT {
        link.send(b"payload", at(i));
        for item in link.poll(at(i)).into_items() {
            match item {
                DeliveredItem::Ended(end) => ended = Some(end),
                DeliveredItem::Damage(_) => {}
                other => panic!("unexpected {other:?}"),
            }
        }
    }
    assert_eq!(link.counts().key_refresh_unconfirmed, 1);
    assert_eq!(
        link.tx_parity_name(),
        "even",
        "the unconfirmed key is not switched to"
    );
    assert_eq!(ended, Some(LinkEnd::KeyExhausted));
    assert_eq!(
        data_datagrams(&mut link),
        usize::try_from(KEY_LIMIT).unwrap()
    );
    link.send(b"payload", at(KEY_LIMIT + 1));
    assert_eq!(
        data_datagrams(&mut link),
        0,
        "nothing is sent after the stop"
    );
}

#[test]
fn a_confirmed_refresh_gives_the_next_key_its_own_budget() {
    let mut link = link(KEY_LIMIT);
    let total = KEY_LIMIT + REFRESH;
    for i in 0..total {
        link.send(b"payload", at(i));
        if link.km_pending.is_some() {
            link.km_pending = None;
        }
        let delivered = link.poll(at(i));
        assert!(
            !delivered
                .items()
                .iter()
                .any(|item| matches!(item, DeliveredItem::Ended(_))),
            "ended at packet {i}"
        );
    }
    assert_eq!(link.counts().key_refresh_unconfirmed, 0);
    assert_eq!(data_datagrams(&mut link), usize::try_from(total).unwrap());
}

#[test]
fn a_key_refresh_seed_below_the_minimum_entropy_is_refused() {
    let mut link = link(KEY_LIMIT);
    link.key_refresh_seed = Zeroizing::new(alloc::vec![7; MIN_SEED_LEN - 1]);
    let parity = link.announce_key_for_test();
    assert_eq!(link.counts().key_refresh_failed, 1);
    assert!(!link.tx_key_installed(parity));
    link.key_refresh_seed = Zeroizing::new(alloc::vec![7; MIN_SEED_LEN]);
    link.announce_key_for_test();
    assert!(link.tx_key_installed(parity));
}

/// A refresh for the parity whose previous key is still installed fails: the link keeps its
/// current key and its budget, and never switches to the stale key, which already encrypted
/// packets in an earlier epoch (#5000).
#[test]
fn a_failed_refresh_never_revives_the_stale_key_of_its_parity() {
    const SENT: u64 = REFRESH;
    let mut link = link(KEY_LIMIT);
    link.install_key(KeyParity::Odd, alloc::vec![2u8; DEFAULT_SEK_LEN]);
    link.tx_key_sent = SENT;
    link.crypto_passphrase = None;
    link.announce_key_for_test();
    assert_eq!(link.counts().key_refresh_failed, 1);
    link.advance_key_refresh(0);
    assert_eq!(link.counts().key_refresh_failed, 2, "the retry failed too");
    assert_eq!(
        link.tx_parity_name(),
        "even",
        "the stale key was switched to"
    );
    assert_eq!(link.tx_key_sent, SENT, "the current key's budget was reset");

    link.set_passphrase(b"passphrase".to_vec());
    link.advance_key_refresh(1);
    assert!(link.refresh_pending(), "the retry announced a fresh key");
    link.km_pending = None;
    link.advance_key_refresh(2);
    assert_eq!(
        link.tx_parity_name(),
        "odd",
        "the fresh, confirmed key is used"
    );
    assert_eq!(link.tx_key_sent, 0);
}

/// A refresh the peer confirms only after the next refresh falls due never replaces the key the
/// link is sending with: the peer would decrypt the packets that follow with the key it holds
/// under that parity, and one parity would carry two keys over overlapping packets (#5008).
#[test]
fn a_late_confirmation_never_replaces_the_send_key() {
    const CONFIRMED_FROM: u64 = 2 * REFRESH - PRE_ANNOUNCE;
    const PACKETS: u64 = 8 * REFRESH;
    let mut link = link(KEYSTREAM_PACKETS);
    let mut switches = 0;
    for i in 0..PACKETS {
        let parity = link.tx_parity;
        let key = link
            .tx_keys
            .get(parity)
            .map(|(sek, salt)| (sek.to_vec(), salt));
        link.send(b"payload", at(i));
        let _ = link.poll(at(i));
        if i >= CONFIRMED_FROM {
            link.km_pending = None;
        }
        if link.tx_parity == parity {
            let now = link
                .tx_keys
                .get(parity)
                .map(|(sek, salt)| (sek.to_vec(), salt));
            assert_eq!(
                now, key,
                "packet {i} replaced the {parity} send key in place"
            );
        } else {
            switches += 1;
        }
    }
    assert!(switches >= 2, "only {switches} switches");
}
