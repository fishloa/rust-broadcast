//! Regressions from the third adversarial review of the PSK path (#4542):
//! a key planted on trial was probed without limit, a peer's control
//! messages were lost after its rotation, and the tunnel came up late
//! against a peer answering with one keep-alive.

use broadcast_core::Serialize;
use rist_runtime::tunnel::endpoint::{Role, Tunnel, TunnelEvent, TunnelState};
use rist_runtime::tunnel::{GreHeader, Nonce, ProtocolType, PskKeyLength, RistVersion, TunnelSeq};

use crate::psk_review2::{Xs, at, datagrams, drain, events, limits, spoof, tunnel, up_pair};

fn legacy(nonce: u32, seq: u32, body: &[u8]) -> Vec<u8> {
    let mut w = GreHeader::new(ProtocolType::LegacyKeepAlive, RistVersion::Tr2021)
        .with_sequence(TunnelSeq::new(seq))
        .with_nonce(Nonce::new(nonce), PskKeyLength::Aes128)
        .try_to_bytes()
        .unwrap();
    w.extend_from_slice(body);
    w
}

/// Plant a key on trial without the passphrase: a random legacy keep-alive
/// under a fresh nonce keeps its key one time in eight. The nonce, if one
/// stuck (a later packet under it cost no derivation).
fn plant(s: &mut Tunnel, ms: u64) -> Option<u32> {
    let mut rng = Xs(0xbeef);
    for k in 0..200u64 {
        let nonce = rng.next() | 1;
        let body: Vec<u8> = (0..8).map(|_| rng.next() as u8).collect();
        let now = ms + 1000 * k;
        s.on_datagram(&legacy(nonce, 0, &body), at(now)).unwrap();
        let before = s.receive_derivations();
        s.on_datagram(&legacy(nonce, 1, &body), at(now)).unwrap();
        if s.receive_derivations() == before {
            return Some(nonce);
        }
    }
    None
}

/// Finding 1 [A], [A2]: every packet under a planted trial key was a free
/// chance in 2^32/3 of a verified decryption: 2 000 000 packets cost no
/// derivation. Each attempt now costs budget, so a window allows no more
/// attempts than derivations (and one).
#[test]
fn attempts_under_a_planted_trial_key_are_bounded_by_the_budget() {
    for idle in [false, true] {
        let mut s = if idle {
            tunnel(Role::Server, Xs(77))
        } else {
            up_pair(41).1
        };
        let nonce = plant(&mut s, 10_000).expect("no key planted");
        events(&mut s);
        let budget = u64::from(limits().max_derivations);
        let before = s.receive_derivations();
        let mut tried = 0u64;
        for seq in 2..20_002u32 {
            let ms = 400_000 + u64::from(seq) / 20;
            s.on_datagram(
                &spoof(ProtocolType::Vsf, nonce, seq, &seq.to_be_bytes()),
                at(ms),
            )
            .unwrap();
            tried += events(&mut s)
                .iter()
                .filter(|e| {
                    matches!(
                        e,
                        TunnelEvent::Discarded {
                            reason: rist_runtime::tunnel::endpoint::DiscardReason::Unverified,
                            ..
                        }
                    )
                })
                .count() as u64;
        }
        let windows = 20_000 / 20 / 1000 + 2;
        assert!(
            tried <= windows * (budget + 1),
            "idle {idle}: {tried} decryption attempts in {windows} windows of {budget}"
        );
        assert!(
            s.receive_derivations() > before,
            "the planted key was dropped and derived again"
        );
    }
}

/// Finding 2 [C]: the peer rotates and disconnects within ten seconds; its
/// Disconnect was dropped without an event and the tunnel timed out a
/// minute later.
#[test]
fn a_rotated_peers_keep_alives_count_and_its_disconnect_once_adopted() {
    let (mut c, mut s) = up_pair(43);
    c.rekey(at(1000)).unwrap();
    for _ in 0..3 {
        c.send_datagram(1, 2, b"after rotation").unwrap();
    }
    for d in drain(&mut c) {
        s.on_datagram(&d, at(1000)).unwrap();
    }
    assert_eq!(datagrams(&mut s).len(), 3);
    c.on_deadline(at(1100)).unwrap();
    c.on_deadline(at(2100)).unwrap();
    for d in drain(&mut c) {
        s.on_datagram(&d, at(2100)).unwrap();
    }
    assert!(
        events(&mut s)
            .iter()
            .any(|e| matches!(e, TunnelEvent::KeepAlive { .. })),
        "the rotated peer's keep-alive is reported"
    );
    c.disconnect().unwrap();
    for d in drain(&mut c) {
        s.on_datagram(&d, at(2200)).unwrap();
    }
    assert_eq!(
        s.state(),
        TunnelState::Up,
        "R3b-2: not under a key that is not adopted (§5.6.5)"
    );
    assert!(matches!(
        events(&mut s)[..],
        [TunnelEvent::Discarded { .. }]
    ));
    c.on_deadline(at(12_000)).unwrap();
    for d in drain(&mut c) {
        s.on_datagram(&d, at(12_000)).unwrap();
    }
    assert_eq!(
        s.peer_nonce(),
        c.psk_nonce(),
        "adopted: old nonce quiet 10 s"
    );
    assert_eq!(s.state(), TunnelState::Closed);
    assert!(events(&mut s).contains(&TunnelEvent::Disconnected));
}

/// Finding 2: what a key on trial does not act on is reported, not
/// dropped in silence.
#[test]
fn a_keep_alive_under_a_new_trial_key_is_reported_as_discarded() {
    let (mut c, mut s) = up_pair(45);
    c.rekey(at(1000)).unwrap();
    c.on_deadline(at(1100)).unwrap();
    for d in drain(&mut c) {
        s.on_datagram(&d, at(1100)).unwrap();
    }
    assert!(
        matches!(events(&mut s)[..], [TunnelEvent::Discarded { .. }]),
        "one keep-alive under a key with one verified packet"
    );
}

/// Finding 5: §5.6.2 has a server answer "as soon as it receives the first
/// message", with one message; the client came up only two keep-alive
/// intervals later, and a server whose client lost one of its three burst
/// packets stayed idle.
#[test]
fn the_first_verified_packet_brings_the_tunnel_up() {
    let mut c = tunnel(Role::Client, Xs(1));
    let mut s = tunnel(Role::Server, Xs(2));
    c.start(at(0)).unwrap();
    let burst = drain(&mut c);
    s.on_datagram(&burst[1], at(1)).unwrap();
    assert_eq!(s.state(), TunnelState::Up, "two of the burst were lost");
    let answer = drain(&mut s);
    assert_eq!(answer.len(), 1, "one message (§5.6.2)");
    c.on_datagram(&answer[0], at(2)).unwrap();
    assert_eq!(c.state(), TunnelState::Up);
    assert_eq!(c.peer_nonce(), s.psk_nonce());
}

/// One packet of a TR-06-2:2021 sender: the legacy encapsulations (§10),
/// encrypted under `nonce`.
fn legacy_packet(protocol: ProtocolType, nonce: u32, seq: u32, clear: &[u8]) -> Vec<u8> {
    use rist_runtime::tunnel::psk::{Passphrase, PskKey};
    let mut body = clear.to_vec();
    PskKey::derive(
        &Passphrase::new(b"shared secret passphrase"),
        Nonce::new(nonce),
        PskKeyLength::Aes128,
    )
    .apply_keystream(TunnelSeq::new(seq), &mut body);
    let mut w = GreHeader::new(protocol, RistVersion::Tr2021)
        .with_sequence(TunnelSeq::new(seq))
        .with_nonce(Nonce::new(nonce), PskKeyLength::Aes128)
        .try_to_bytes()
        .unwrap();
    w.extend_from_slice(&body);
    w
}

/// R3b-1: a sender using only the legacy encapsulations sends data that
/// carries no redundancy; charging it against the budget dropped its key
/// before its second keep-alive, and it never came up.
#[test]
fn a_legacy_mode_peer_at_100_packets_a_second_comes_up_and_delivers() {
    let mut s = tunnel(Role::Server, Xs(91));
    let keep_alive = [2, 0, 0, 0, 0, 7, 0x00, 0x20];
    let data = [0x80, 0x01, 0x07, 0xd0, b'm', b'e', b'd', b'i', b'a'];
    let mut seq = 0;
    for ms in (0..5000u64).step_by(10) {
        if ms % 1000 == 500 {
            seq += 1;
            let w = legacy_packet(ProtocolType::LegacyKeepAlive, 0x5151, seq, &keep_alive);
            s.on_datagram(&w, at(ms)).unwrap();
        }
        seq += 1;
        let w = legacy_packet(ProtocolType::LegacyReducedOverhead, 0x5151, seq, &data);
        s.on_datagram(&w, at(ms)).unwrap();
    }
    assert_eq!(s.state(), TunnelState::Up);
    assert_eq!(s.peer_nonce(), Some(Nonce::new(0x5151)));
    let delivered = datagrams(&mut s);
    assert_eq!(
        delivered.len(),
        350,
        "everything from the second keep-alive"
    );
    assert!(delivered.iter().all(|p| p == b"media"));
    assert_eq!(s.receive_derivations(), 1);
}

/// R3b-2: one Disconnect recorded from an earlier session, sent three
/// times back to back, proved its key and closed a live, busy tunnel.
/// §5.6.5 lets a receiver not act on a Disconnect: one under a key that is
/// not adopted is not honoured.
#[test]
fn a_recorded_disconnect_sent_three_times_does_not_close_a_live_tunnel() {
    let mut old = tunnel(Role::Client, Xs(93));
    old.start(at(0)).unwrap();
    drain(&mut old);
    old.disconnect().unwrap();
    let recorded = drain(&mut old).remove(0);

    let (mut c, mut s) = up_pair(47);
    for round in 0..5u64 {
        c.send_datagram(1, 2, b"live").unwrap();
        for d in drain(&mut c) {
            s.on_datagram(&d, at(100 + round)).unwrap();
        }
        for _ in 0..3 {
            s.on_datagram(&recorded, at(100 + round)).unwrap();
        }
    }
    assert_eq!(s.state(), TunnelState::Up);
    assert!(!events(&mut s).contains(&TunnelEvent::Disconnected));
}

/// R3b-2, related: a Disconnect recorded under the nonce the peer used
/// before its last rotation was honoured at once; that key is kept for
/// overtaken data only.
#[test]
fn a_disconnect_under_the_peers_previous_nonce_is_not_honoured() {
    let (mut c, mut s) = up_pair(49);
    let mut twin = up_pair(49).0;
    twin.disconnect().unwrap();
    let recorded = drain(&mut twin).remove(0);
    c.rekey(at(1000)).unwrap();
    for k in 0..12u64 {
        c.send_datagram(1, 2, b"rotated").unwrap();
        for d in drain(&mut c) {
            s.on_datagram(&d, at(1000 + k * 1000)).unwrap();
        }
    }
    assert_eq!(s.peer_nonce(), c.psk_nonce(), "the rotation is adopted");
    s.on_datagram(&recorded, at(13_000)).unwrap();
    assert_eq!(s.state(), TunnelState::Up);
}

/// Round 3c m1: a spoofed packet with nothing to check, under a fresh
/// nonce, displaced a legacy peer's key between its two keep-alives, and a
/// flood that had spent the budget dropped that key at its first.
#[test]
fn a_legacy_peer_between_its_keep_alives_survives_a_spoof_and_a_spent_budget() {
    let mut s = tunnel(Role::Server, Xs(95));
    let mut rng = Xs(0x5eed_0007);
    let keep_alive = [2, 0, 0, 0, 0, 7, 0x00, 0x20];
    let data = [0x80, 0x01, 0x07, 0xd0, b'm'];
    let junk = |s: &mut Tunnel, rng: &mut Xs, ms| {
        for _ in 0..2 * limits().max_derivations {
            let w = spoof(ProtocolType::Vsf, rng.next() | 1, rng.next(), &[0; 12]);
            s.on_datagram(&w, at(ms)).unwrap();
        }
    };
    let w = legacy_packet(ProtocolType::LegacyReducedOverhead, 0x6161, 1, &data);
    s.on_datagram(&w, at(0)).unwrap();
    junk(&mut s, &mut rng, 100);
    let w = legacy_packet(ProtocolType::LegacyKeepAlive, 0x6161, 2, &keep_alive);
    s.on_datagram(&w, at(500)).unwrap();
    let before = s.receive_derivations();
    for k in 0..4u32 {
        let w = spoof(
            ProtocolType::LegacyReducedOverhead,
            rng.next() | 1,
            k,
            &[0; 12],
        );
        s.on_datagram(&w, at(1200)).unwrap();
    }
    junk(&mut s, &mut rng, 1300);
    let w = legacy_packet(ProtocolType::LegacyKeepAlive, 0x6161, 3, &keep_alive);
    s.on_datagram(&w, at(1500)).unwrap();
    assert_eq!(s.state(), TunnelState::Up);
    assert_eq!(s.peer_nonce(), Some(Nonce::new(0x6161)));
    assert!(s.receive_derivations() > before, "the spoofs were tried");
}
