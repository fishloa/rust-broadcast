//! Regressions from the adversarial review of #4542 (its probe cases), each
//! committed failing against the code it was written for, then rewritten
//! to the API that fixed it.

use core::time::Duration;

use broadcast_core::stage::Instant;
use broadcast_core::{Parse, Profile};
use rist_runtime::tunnel::endpoint::{
    DiscardReason, Role, Tunnel, TunnelConfig, TunnelEvent, TunnelState, TunnelTimings,
};
use rist_runtime::tunnel::{
    Capabilities, GrePacket, MacAddress, ProtocolType, TunnelPayload, VsfPacket,
};

fn at(ms: u64) -> Instant {
    Instant::from_millis(ms)
}

fn timings() -> TunnelTimings {
    TunnelTimings::for_profile(Profile::Server)
}

fn drain(t: &mut Tunnel) -> Vec<Vec<u8>> {
    std::iter::from_fn(|| t.poll()).collect()
}

fn events(t: &mut Tunnel) -> Vec<TunnelEvent> {
    std::iter::from_fn(|| t.next_event()).collect()
}

#[test]
fn gre_reserved_bits_1_4_5_are_discarded() {
    let mut t = Tunnel::new(TunnelConfig::new(
        Role::Server,
        MacAddress::new([0; 6]),
        timings(),
    ))
    .unwrap();
    let mut w = vec![
        0x40, 0x10, 0xCC, 0xE0, 0, 0, 0, 0, 0, 0, 0, 0, 0x03, 0xe8, 0x07, 0xd0, 1,
    ];
    t.on_datagram(&w, at(0)).unwrap();
    w[0] = 0x1C;
    t.on_datagram(&w, at(0)).unwrap();
    let discarded = TunnelEvent::Discarded {
        protocol_type: ProtocolType::Vsf,
        reason: DiscardReason::ReservedBits,
    };
    assert_eq!(events(&mut t), [discarded.clone(), discarded]);
    assert_eq!(
        t.state(),
        TunnelState::Idle,
        "a discarded packet does not bring a server up"
    );
}

#[test]
fn a_future_nonce_with_trailing_bytes_is_not_a_lossy_parse() {
    let bytes = [0u8, 0, 0x80, 1, 0, 0, 0, 5, 0xAA, 0xBB];
    assert!(VsfPacket::parse(&bytes).is_err());
    assert!(TunnelPayload::parse_for(ProtocolType::Vsf, &bytes).is_err());
}

#[test]
fn a_zero_timeout_and_a_short_burst_are_refused_by_name() {
    let zero = timings().with_timeout(Duration::ZERO);
    assert!(
        Tunnel::new(TunnelConfig::new(
            Role::Client,
            MacAddress::new([0; 6]),
            zero
        ))
        .is_err()
    );
    let short = timings().with_startup_burst(2);
    let err = Tunnel::new(TunnelConfig::new(
        Role::Client,
        MacAddress::new([0; 6]),
        short,
    ))
    .unwrap_err();
    assert!(
        matches!(err, rist_runtime::Error::InvalidField(_)),
        "{err:?}"
    );
}

#[test]
fn a_configured_reconnect_flag_is_not_sent_on_every_keep_alive() {
    let mut caps = Capabilities::default();
    caps.reconnect = true;
    let mut t = Tunnel::new(
        TunnelConfig::new(Role::Client, MacAddress::new([1; 6]), timings()).with_capabilities(caps),
    )
    .unwrap();
    t.start(at(0)).unwrap();
    let d = drain(&mut t).remove(0);
    let p = GrePacket::parse(&d).unwrap();
    let payload = TunnelPayload::parse_for(p.header.protocol_type, p.body).unwrap();
    assert!(!payload.keep_alive().unwrap().capabilities.reconnect);
}

#[test]
fn an_ignored_disconnect_ends_after_a_bounded_number_of_messages() {
    let mut c = Tunnel::new(TunnelConfig::new(
        Role::Client,
        MacAddress::new([1; 6]),
        timings(),
    ))
    .unwrap();
    let mut s = Tunnel::new(TunnelConfig::new(
        Role::Server,
        MacAddress::new([2; 6]),
        timings(),
    ))
    .unwrap();
    c.start(at(0)).unwrap();
    for d in drain(&mut c) {
        s.on_datagram(&d, at(1)).unwrap();
    }
    c.disconnect().unwrap();
    assert!(
        c.send_datagram(1, 2, b"x").is_err(),
        "no traffic while disconnecting"
    );
    let mut disconnects = drain(&mut c).len();
    for i in 1..=30u64 {
        s.send_datagram(1, 2, b"x").unwrap();
        for d in drain(&mut s) {
            c.on_datagram(&d, at(i * 1000)).unwrap();
        }
        c.on_deadline(at(i * 1000)).unwrap();
        disconnects += drain(&mut c).len();
    }
    assert_eq!(c.state(), TunnelState::Closed);
    assert_eq!(
        disconnects, 3,
        "the configured number of Disconnect messages"
    );
    assert!(events(&mut c).contains(&TunnelEvent::Disconnected));
}

#[cfg(feature = "psk")]
mod psk {
    use super::*;
    use crate::support_nonces::{Counter, OsRandom, Stuck};
    use broadcast_core::Serialize;
    use rist_runtime::tunnel::endpoint::{PskConfig, PskLimits};
    use rist_runtime::tunnel::psk::{Passphrase, PskDecryptor};
    use rist_runtime::tunnel::{GreHeader, Nonce, PskKeyLength, RistVersion, TunnelSeq};
    use std::collections::BTreeSet;

    fn psk() -> PskConfig {
        PskConfig::new(
            Passphrase::new(b"shared secret"),
            PskKeyLength::Aes128,
            PskLimits::for_profile(Profile::Server),
        )
    }

    fn cfg(role: Role) -> TunnelConfig {
        TunnelConfig::new(role, MacAddress::new([2, 0, 0, 0, 0, 1]), timings())
    }

    fn nonce_seq_body(d: &[u8]) -> (u32, u32, Vec<u8>) {
        let p = GrePacket::parse(d).unwrap();
        (
            p.header.nonce.unwrap().get(),
            p.header.sequence.unwrap().get(),
            p.body.to_vec(),
        )
    }

    /// The review's plaintext recovery (P1): a session and its reconnect,
    /// each sending at the same sequence number under the same nonce, gave
    /// away the first session's plaintext against a known keep-alive.
    #[test]
    fn a_reconnect_does_not_reveal_the_first_sessions_plaintext() {
        let mut s = Tunnel::with_psk(cfg(Role::Client), psk(), Box::new(OsRandom)).unwrap();
        s.start(at(0)).unwrap();
        drain(&mut s);
        s.send_datagram(1000, 2000, b"SECRET-MEDIA-PAYLOAD")
            .unwrap();
        let (n1, seq1, ct1) = nonce_seq_body(&drain(&mut s)[0]);
        s.disconnect().unwrap();
        for ms in [1000, 2000, 3000] {
            s.on_deadline(at(ms)).unwrap();
        }
        assert_eq!(s.state(), TunnelState::Closed);
        drain(&mut s);
        assert!(s.start(at(3500)).is_ok() && s.state() == TunnelState::Closed);
        s.restart().unwrap();
        s.start(at(4000)).unwrap();
        let (n2, seq2, ct2) = nonce_seq_body(&drain(&mut s)[0]);
        assert_ne!(n1, n2, "a new session has a new nonce");
        assert!(seq2 > seq1, "the sequence continues");
        let known = [0u8, 0, 0x80, 0, 2, 0, 0, 0, 0, 1, 0x00, 0x20];
        let recovered: Vec<u8> = (0..known.len())
            .map(|i| ct1[i] ^ ct2[i] ^ known[i])
            .collect();
        assert_ne!(&recovered[8..12], b"SECR");
    }

    /// Two sessions built the same way, from one configuration, never share
    /// a (key, IV) pair: each draws its nonce from the caller's generator.
    #[test]
    fn two_sessions_built_alike_never_share_a_key_and_iv() {
        let mut pairs = BTreeSet::new();
        for _ in 0..2 {
            let mut t = Tunnel::with_psk(cfg(Role::Client), psk(), Box::new(OsRandom)).unwrap();
            t.start(at(0)).unwrap();
            for _ in 0..20 {
                t.send_datagram(1, 2, b"x").unwrap();
            }
            for d in drain(&mut t) {
                let (n, seq, _) = nonce_seq_body(&d);
                assert!(pairs.insert((n, seq)), "(nonce {n:#x}, seq {seq}) reused");
            }
        }
        assert_eq!(pairs.len(), 46);
    }

    /// The review's P2: two ends drawing the same nonce shared one
    /// keystream. A packet under the receiver's own nonce is discarded.
    #[test]
    fn a_packet_under_our_own_nonce_is_discarded() {
        let mut c = Tunnel::with_psk(cfg(Role::Client), psk(), Box::new(Stuck(0x55))).unwrap();
        let mut s = Tunnel::with_psk(cfg(Role::Server), psk(), Box::new(Stuck(0x55))).unwrap();
        c.start(at(0)).unwrap();
        s.on_datagram(&drain(&mut c)[0], at(1)).unwrap();
        assert_eq!(
            events(&mut s),
            [TunnelEvent::Discarded {
                protocol_type: ProtocolType::Vsf,
                reason: DiscardReason::OwnNonce
            }]
        );
        assert!(drain(&mut s).is_empty());
    }

    #[test]
    fn a_repeating_or_zero_source_is_refused() {
        let mut t = Tunnel::with_psk(cfg(Role::Client), psk(), Box::new(Stuck(0x77))).unwrap();
        t.start(at(0)).unwrap();
        assert!(t.rekey(at(1)).is_err(), "the current nonce again");
        assert!(Tunnel::with_psk(cfg(Role::Client), psk(), Box::new(Stuck(0))).is_err());
        assert!(
            Tunnel::with_psk(cfg(Role::Client), psk(), Box::new(Stuck(0x8000_0000))).is_err(),
            "zero once the B bit is the even slot's"
        );
    }

    #[test]
    fn a_zero_nonce_is_not_decrypted() {
        let mut w = GreHeader::new(ProtocolType::Vsf, RistVersion::Tr2022)
            .with_sequence(TunnelSeq::new(0))
            .with_nonce(Nonce::new(0), PskKeyLength::Aes128)
            .try_to_bytes()
            .unwrap();
        w.extend([0u8; 12]);
        let packet = GrePacket::parse(&w).unwrap();
        let mut c = PskDecryptor::new(
            Passphrase::new(b"x"),
            PskLimits::for_profile(Profile::Server),
        )
        .unwrap();
        assert!(c.open(&packet, at(0)).is_err());
        assert_eq!(c.derivations(), 0);
        let mut srv = Tunnel::with_psk(cfg(Role::Server), psk(), Box::new(Counter(9))).unwrap();
        srv.on_datagram(&w, at(0)).unwrap();
        assert_eq!(
            events(&mut srv),
            [TunnelEvent::Discarded {
                protocol_type: ProtocolType::Vsf,
                reason: DiscardReason::ZeroNonce
            }]
        );
    }

    #[test]
    fn the_insecure_iv_layout_has_its_own_discard_reason() {
        let mut srv = Tunnel::with_psk(cfg(Role::Server), psk(), Box::new(Counter(9))).unwrap();
        let mut w = GreHeader::new(ProtocolType::Vsf, RistVersion::Tr2020)
            .with_sequence(TunnelSeq::new(0))
            .with_nonce(Nonce::new(3), PskKeyLength::Aes128)
            .try_to_bytes()
            .unwrap();
        w.extend([0u8; 12]);
        srv.on_datagram(&w, at(0)).unwrap();
        assert_eq!(
            events(&mut srv),
            [TunnelEvent::Discarded {
                protocol_type: ProtocolType::Vsf,
                reason: DiscardReason::InsecureIvLayout
            }]
        );
    }

    /// The review's wrap spin (finding 17): the wrap rotates the nonce by
    /// itself, and the timer advances.
    #[test]
    fn a_wrapped_psk_tunnel_rotates_and_does_not_spin() {
        let mut t = Tunnel::with_psk(
            cfg(Role::Client).with_initial_sequence(TunnelSeq::new(u32::MAX - 3)),
            psk(),
            Box::new(Counter(100)),
        )
        .unwrap();
        t.start(at(0)).unwrap();
        t.on_deadline(at(1000)).unwrap();
        t.on_deadline(at(2000)).unwrap();
        let sent: Vec<(u32, u32, Vec<u8>)> =
            drain(&mut t).iter().map(|d| nonce_seq_body(d)).collect();
        let seqs: Vec<u32> = sent.iter().map(|(_, s, _)| *s).collect();
        assert_eq!(
            seqs,
            [u32::MAX - 3, u32::MAX - 2, u32::MAX - 1, u32::MAX, 0]
        );
        assert_eq!(sent[3].0, 101);
        assert_eq!(sent[4].0, 102, "a new nonce after the wrap (§7.2)");
        assert!(t.next_deadline().unwrap() > at(2000));
    }
}
