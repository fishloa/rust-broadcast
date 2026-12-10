//! Regressions from the adversarial review of #4542 (its probe cases), each
//! failing on the code it was written against.

use core::time::Duration;

use broadcast_core::stage::Instant;
use broadcast_core::{Parse, Serialize};
use rist_runtime::tunnel::endpoint::{
    DiscardReason, PskConfig, Role, Tunnel, TunnelConfig, TunnelEvent, TunnelState, TunnelTimings,
};
use rist_runtime::tunnel::psk::{Passphrase, PskCipher};
use rist_runtime::tunnel::{
    Capabilities, GreHeader, GrePacket, MacAddress, Nonce, ProtocolType, PskKeyLength, RistVersion,
    TunnelPayload, TunnelSeq, VsfPacket,
};

fn at(ms: u64) -> Instant {
    Instant::from_millis(ms)
}

fn psk_cfg(role: Role, nonce: u32) -> TunnelConfig {
    TunnelConfig::new(
        role,
        MacAddress::new([2, 0, 0, 0, 0, 1]),
        TunnelTimings::tr06_2(),
    )
    .with_psk(
        PskConfig::new(
            Passphrase::new(b"shared secret"),
            Nonce::new(nonce),
            PskKeyLength::Aes128,
        )
        .unwrap(),
    )
}

fn drain(t: &mut Tunnel) -> Vec<Vec<u8>> {
    std::iter::from_fn(|| t.poll()).collect()
}

fn events(t: &mut Tunnel) -> Vec<TunnelEvent> {
    std::iter::from_fn(|| t.next_event()).collect()
}

fn seq_and_body(d: &[u8]) -> (u32, Vec<u8>) {
    let p = GrePacket::parse(d).unwrap();
    (p.header.sequence.unwrap().get(), p.body.to_vec())
}

#[test]
fn a_second_session_does_not_reveal_the_firsts_plaintext() {
    let cfg = psk_cfg(Role::Client, 0x1234_5678);
    let mut s1 = Tunnel::new(cfg.clone()).unwrap();
    s1.start(at(0)).unwrap();
    drain(&mut s1);
    s1.send_datagram(1000, 2000, b"SECRET-MEDIA-PAYLOAD")
        .unwrap();
    let (seq1, ct1) = seq_and_body(&drain(&mut s1)[0]);
    let mut s2 = Tunnel::new(cfg).unwrap();
    s2.start(at(0)).unwrap();
    drain(&mut s2);
    s2.on_deadline(at(1000)).unwrap();
    let (seq2, ct2) = seq_and_body(&drain(&mut s2)[0]);
    let known = [0u8, 0, 0x80, 0, 2, 0, 0, 0, 0, 1, 0x00, 0x20];
    let recovered: Vec<u8> = (0..known.len())
        .map(|i| ct1[i] ^ ct2[i] ^ known[i])
        .collect();
    assert!(
        seq1 != seq2 || recovered[8..12] != *b"SECR",
        "keystream reused: recovered {recovered:02x?}"
    );
}

#[test]
fn both_ends_never_share_a_keystream() {
    let mut c = Tunnel::new(psk_cfg(Role::Client, 0x55)).unwrap();
    let mut s = Tunnel::new(psk_cfg(Role::Server, 0x55)).unwrap();
    c.start(at(0)).unwrap();
    let burst = drain(&mut c);
    s.on_datagram(&burst[0], at(1)).unwrap();
    let reply = drain(&mut s);
    assert_ne!(seq_and_body(&burst[0]), seq_and_body(&reply[0]));
}

#[test]
fn rekey_to_the_nonce_in_use_is_refused() {
    let mut t = Tunnel::new(psk_cfg(Role::Client, 0x77)).unwrap();
    t.start(at(0)).unwrap();
    assert!(t.rekey(Nonce::new(0x77)).is_err());
}

#[test]
fn gre_reserved_bits_1_4_5_are_discarded() {
    let mut t = Tunnel::new(TunnelConfig::new(
        Role::Server,
        MacAddress::new([0; 6]),
        TunnelTimings::tr06_2(),
    ))
    .unwrap();
    let mut w = vec![
        0x40, 0x10, 0xCC, 0xE0, 0, 0, 0, 0, 0, 0, 0, 0, 0x03, 0xe8, 0x07, 0xd0, 1,
    ];
    t.on_datagram(&w, at(0)).unwrap();
    w[0] = 0x1C;
    t.on_datagram(&w, at(0)).unwrap();
    assert!(
        !events(&mut t)
            .iter()
            .any(|e| matches!(e, TunnelEvent::Datagram { .. }))
    );
}

#[test]
fn a_future_nonce_with_trailing_bytes_is_not_a_lossy_parse() {
    let bytes = [0u8, 0, 0x80, 1, 0, 0, 0, 5, 0xAA, 0xBB];
    if let Ok(v) = VsfPacket::parse(&bytes) {
        assert_eq!(v.try_to_bytes().unwrap(), bytes);
    }
}

#[test]
fn a_zero_timeout_and_a_short_burst_are_refused_by_name() {
    let zero = TunnelTimings::tr06_2().with_timeout(Duration::ZERO);
    assert!(
        Tunnel::new(TunnelConfig::new(
            Role::Client,
            MacAddress::new([0; 6]),
            zero
        ))
        .is_err()
    );
    let short = TunnelTimings::tr06_2().with_startup_burst(2);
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
fn a_zero_nonce_is_not_decrypted() {
    let mut w = GreHeader::new(ProtocolType::Vsf, RistVersion::Tr2022)
        .with_sequence(TunnelSeq::new(0))
        .with_nonce(Nonce::new(0), PskKeyLength::Aes128)
        .try_to_bytes()
        .unwrap();
    w.extend([0u8; 12]);
    let packet = GrePacket::parse(&w).unwrap();
    let mut c = PskCipher::new(Passphrase::new(b"x"));
    assert!(c.decrypt(&packet, PskKeyLength::Aes128).is_err());
}

#[test]
fn the_insecure_iv_layout_has_its_own_discard_reason() {
    let mut srv = Tunnel::new(psk_cfg(Role::Server, 0x22)).unwrap();
    let mut w = GreHeader::new(ProtocolType::Vsf, RistVersion::Tr2020)
        .with_sequence(TunnelSeq::new(0))
        .with_nonce(Nonce::new(3), PskKeyLength::Aes128)
        .try_to_bytes()
        .unwrap();
    w.extend([0u8; 12]);
    srv.on_datagram(&w, at(0)).unwrap();
    assert!(!events(&mut srv).contains(&TunnelEvent::Discarded {
        protocol_type: ProtocolType::Vsf,
        reason: DiscardReason::Malformed
    }));
}

#[test]
fn a_configured_reconnect_flag_is_not_sent_on_every_keep_alive() {
    let mut caps = Capabilities::default();
    caps.reconnect = true;
    let mut t = Tunnel::new(
        TunnelConfig::new(
            Role::Client,
            MacAddress::new([1; 6]),
            TunnelTimings::tr06_2(),
        )
        .with_capabilities(caps),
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
        TunnelTimings::tr06_2(),
    ))
    .unwrap();
    let mut s = Tunnel::new(TunnelConfig::new(
        Role::Server,
        MacAddress::new([2; 6]),
        TunnelTimings::tr06_2(),
    ))
    .unwrap();
    c.start(at(0)).unwrap();
    for d in drain(&mut c) {
        s.on_datagram(&d, at(1)).unwrap();
    }
    c.disconnect().unwrap();
    drain(&mut c);
    for i in 1..=30u64 {
        s.send_datagram(1, 2, b"x").unwrap();
        for d in drain(&mut s) {
            c.on_datagram(&d, at(i * 1000)).unwrap();
        }
        c.on_deadline(at(i * 1000)).unwrap();
        drain(&mut c);
    }
    assert_eq!(c.state(), TunnelState::Closed);
}

#[test]
fn a_wrapped_psk_tunnel_does_not_spin_on_its_deadline() {
    let mut t = Tunnel::new(
        psk_cfg(Role::Client, 0x11).with_initial_sequence(TunnelSeq::new(u32::MAX - 3)),
    )
    .unwrap();
    t.start(at(0)).unwrap();
    let _ = t.on_deadline(at(1000));
    let _ = t.on_deadline(at(2000));
    drain(&mut t);
    assert!(
        t.next_deadline().unwrap() > at(2000),
        "the keep-alive timer did not advance"
    );
}
