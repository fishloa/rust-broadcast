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
fn a_disconnect_after_the_peers_rotation_is_honoured() {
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
