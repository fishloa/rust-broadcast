//! What a PSK endpoint lets a received packet do (TR-06-2:2024 §7 has no
//! authentication): the standing of the key that decrypted it decides, and
//! a wrap without a fresh nonce stops every send.

use std::collections::VecDeque;

use broadcast_core::Parse;
use rist_runtime::Error;
use rist_runtime::tunnel::endpoint::{DiscardReason, Role, Tunnel, TunnelEvent, TunnelState};
use rist_runtime::tunnel::{GrePacket, ProtocolType, TunnelSeq};

use crate::psk_review2::{
    Script, Xs, at, cfg, datagrams, drain, events, limits, psk, spoof, tunnel, up_pair, words,
};

fn deliver(from: &mut Tunnel, to: &mut Tunnel, ms: u64) {
    for d in drain(from) {
        to.on_datagram(&d, at(ms)).unwrap();
    }
}

#[test]
fn an_idle_server_comes_up_on_the_third_verified_packet_and_answers_with_three() {
    let mut c = tunnel(Role::Client, Xs(1));
    let mut s = tunnel(Role::Server, Xs(2));
    c.start(at(0)).unwrap();
    let burst = drain(&mut c);
    assert_eq!(burst.len(), 3);
    for d in &burst[..2] {
        s.on_datagram(d, at(1)).unwrap();
        assert_eq!(s.state(), TunnelState::Idle);
        assert_eq!(events(&mut s), [], "a key on trial reports nothing");
        assert_eq!(s.peer_nonce(), None);
    }
    s.on_datagram(&burst[2], at(1)).unwrap();
    assert_eq!(s.state(), TunnelState::Up);
    assert_eq!(s.peer_nonce(), c.psk_nonce());
    let ev = events(&mut s);
    assert_eq!(ev[0], TunnelEvent::Up);
    assert!(matches!(ev[1], TunnelEvent::KeepAlive { .. }));
    assert_eq!(s.receive_derivations(), 1);
    let answer = drain(&mut s);
    assert_eq!(answer.len(), 3, "enough for the client to adopt the key");
    for d in &answer {
        c.on_datagram(d, at(2)).unwrap();
    }
    assert_eq!(c.state(), TunnelState::Up);
    assert_eq!(c.peer_nonce(), s.psk_nonce());
}

/// A second sender holding the passphrase (to the receiver, the same as a
/// replay of recorded traffic) cannot disconnect a tunnel whose peer is
/// still there, nor take its place.
#[test]
fn a_disconnect_under_a_key_on_trial_is_not_honoured() {
    let (mut c, mut s) = up_pair(31);
    let mut other = tunnel(Role::Client, Xs(77));
    other.start(at(100)).unwrap();
    other.send_datagram(5, 6, b"injected").unwrap();
    other.disconnect().unwrap();
    for round in 0..30u64 {
        let ms = 200 + round * 1000;
        c.send_datagram(1, 2, b"legit").unwrap();
        deliver(&mut c, &mut s, ms);
        for d in drain(&mut other) {
            s.on_datagram(&d, at(ms + 1)).unwrap();
        }
        other.on_deadline(at(ms)).unwrap();
        s.on_deadline(at(ms)).unwrap();
    }
    assert_eq!(s.state(), TunnelState::Up);
    assert_eq!(s.peer_nonce(), c.psk_nonce());
    let ev = events(&mut s);
    assert!(!ev.contains(&TunnelEvent::Disconnected));
    assert!(
        ev.iter()
            .any(|e| matches!(e, TunnelEvent::Datagram { payload, .. } if payload == b"injected")),
        "§7.3: data injection by a holder of the passphrase is not prevented"
    );
}

#[test]
fn a_rotation_carries_data_at_once_and_is_adopted_once_the_old_nonce_is_quiet() {
    let (mut c, mut s) = up_pair(33);
    let old = c.psk_nonce();
    c.rekey(at(100)).unwrap();
    for k in 0..12u64 {
        c.send_datagram(1, 2, b"rotated").unwrap();
        deliver(&mut c, &mut s, 200 + k * 1000);
    }
    assert_eq!(datagrams(&mut s).len(), 12);
    assert_eq!(s.peer_nonce(), c.psk_nonce(), "old nonce quiet for 10 s");
    assert_ne!(s.peer_nonce(), old);
    assert_eq!(s.receive_derivations(), 2);
    c.disconnect().unwrap();
    deliver(&mut c, &mut s, 13_000);
    assert_eq!(s.state(), TunnelState::Closed);
}

/// Whoever can read the traffic knows the nonce in use. Junk under it
/// decrypts to noise, which as a legacy keep-alive carries `D = 1` half
/// the time; it is honoured only with the peer's MAC address.
#[test]
fn junk_under_the_peers_own_nonce_does_not_close_the_tunnel() {
    let (c, mut s) = up_pair(35);
    let nonce = c.psk_nonce().unwrap().get();
    let mut rng = Xs(0x5eed_0006);
    for k in 0..200u32 {
        let body: Vec<u8> = (0..8).map(|_| rng.next() as u8).collect();
        let w = spoof(ProtocolType::LegacyKeepAlive, nonce, 1000 + k, &body);
        s.on_datagram(&w, at(10)).unwrap();
        let w = spoof(ProtocolType::Vsf, nonce, 5000 + k, &body);
        s.on_datagram(&w, at(10)).unwrap();
    }
    assert_eq!(s.state(), TunnelState::Up);
    for e in events(&mut s) {
        assert!(
            matches!(
                e,
                TunnelEvent::Discarded {
                    reason: DiscardReason::Unverified | DiscardReason::Unsupported,
                    ..
                }
            ),
            "{e:?}"
        );
    }
    assert_eq!(s.receive_derivations(), 1);
}

#[test]
fn a_wrap_without_a_fresh_nonce_is_reported_once_and_refuses_keep_alives() {
    let mut c = Tunnel::with_psk(
        cfg(Role::Client).with_initial_sequence(TunnelSeq::new(u32::MAX - 2)),
        psk(limits()),
        Box::new(Script(VecDeque::from([0x1111_1111]), 0)),
    )
    .unwrap();
    c.start(at(0)).unwrap();
    assert_eq!(drain(&mut c).len(), 3);
    assert_eq!(events(&mut c), [TunnelEvent::RekeyRequired]);
    for k in 1..=3 {
        assert_eq!(c.on_deadline(at(1000 * k)), Err(Error::RekeyRequired));
        assert_eq!(c.send_datagram(1, 2, b"x"), Err(Error::RekeyRequired));
    }
    assert_eq!(events(&mut c), [], "reported once");
    assert_eq!(drain(&mut c), Vec::<Vec<u8>>::new());
    assert!(c.next_deadline().unwrap() > at(3000), "the timer moved on");
    assert_eq!(c.state(), TunnelState::Connecting);
}

#[test]
fn a_peer_returning_after_a_restart_is_verified_again() {
    let (mut c, mut s) = up_pair(37);
    c.disconnect().unwrap();
    deliver(&mut c, &mut s, 10);
    assert_eq!(s.state(), TunnelState::Closed);
    deliver(&mut s, &mut c, 11);
    assert_eq!(c.state(), TunnelState::Closed);
    s.restart().unwrap();
    assert_eq!(s.peer_nonce(), None);
    let before = s.receive_derivations();
    c.restart().unwrap();
    c.start(at(20)).unwrap();
    let burst = drain(&mut c);
    s.on_datagram(&burst[0], at(21)).unwrap();
    assert_eq!(s.state(), TunnelState::Idle);
    for d in &burst[1..] {
        s.on_datagram(d, at(21)).unwrap();
    }
    assert_eq!(s.state(), TunnelState::Up);
    assert_eq!(
        s.receive_derivations(),
        before + 1,
        "the client's new nonce"
    );
}

#[test]
fn the_first_sequence_number_is_drawn_unless_given() {
    let mut drawn = Tunnel::with_psk(
        cfg(Role::Client),
        psk(limits()),
        Box::new(Script(VecDeque::from([0x10, 0xDEAD_0000]), 0x99)),
    )
    .unwrap();
    drawn.start(at(0)).unwrap();
    assert_eq!(words(&drain(&mut drawn)[0]), (0x10, 0xDEAD_0000));
    let mut given = Tunnel::with_psk(
        cfg(Role::Client).with_initial_sequence(TunnelSeq::new(7)),
        psk(limits()),
        Box::new(Script(VecDeque::from([0x10]), 0x99)),
    )
    .unwrap();
    given.start(at(0)).unwrap();
    assert_eq!(words(&drain(&mut given)[0]), (0x10, 7));
    let mut clear = Tunnel::new(cfg(Role::Client)).unwrap();
    clear.start(at(0)).unwrap();
    let first = drain(&mut clear).remove(0);
    assert_eq!(
        GrePacket::parse(&first).unwrap().header.sequence,
        Some(TunnelSeq::new(0))
    );
}
