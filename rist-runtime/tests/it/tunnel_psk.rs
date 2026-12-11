//! The PSK tunnel endpoint (TR-06-2:2024 §7): both directions, separate
//! send and receive keys, the derivation budget, the §7.6 announce-then-use
//! order and the §7.4 passphrase change.

use broadcast_core::stage::Instant;
use broadcast_core::{Parse, Profile, Serialize};
use rist_runtime::tunnel::endpoint::{
    DiscardReason, NonceSource, PskConfig, PskLimits, Role, Tunnel, TunnelConfig, TunnelEvent,
    TunnelState, TunnelTimings,
};
use rist_runtime::tunnel::psk::Passphrase;
use rist_runtime::tunnel::{
    FutureNonce, GreHeader, GrePacket, MacAddress, Nonce, PassphraseSlot, ProtocolType,
    PskKeyLength, RistVersion, TunnelSeq, VsfPacket,
};

use crate::support_nonces::Counter;

fn at(ms: u64) -> Instant {
    Instant::from_millis(ms)
}

fn drain(t: &mut Tunnel) -> Vec<Vec<u8>> {
    std::iter::from_fn(|| t.poll()).collect()
}

fn events(t: &mut Tunnel) -> Vec<TunnelEvent> {
    std::iter::from_fn(|| t.next_event()).collect()
}

fn psk(length: PskKeyLength, limits: PskLimits) -> PskConfig {
    PskConfig::new(Passphrase::new(b"shared"), length, limits)
}

fn tunnel(role: Role, length: PskKeyLength, source: impl NonceSource + Send + 'static) -> Tunnel {
    let config = TunnelConfig::new(
        role,
        MacAddress::new([2, 0, 0, 0, 0, 1]),
        TunnelTimings::for_profile(Profile::Server),
    );
    Tunnel::with_psk(
        config,
        psk(length, PskLimits::for_profile(Profile::Server)),
        Box::new(source),
    )
    .unwrap()
}

fn deliver(from: &mut Tunnel, to: &mut Tunnel, now: Instant) {
    for d in drain(from) {
        to.on_datagram(&d, now).unwrap();
    }
}

fn pair() -> (Tunnel, Tunnel) {
    let mut c = tunnel(Role::Client, PskKeyLength::Aes256, Counter(0x100));
    let mut s = tunnel(Role::Server, PskKeyLength::Aes128, Counter(0x200));
    c.start(at(0)).unwrap();
    deliver(&mut c, &mut s, at(1));
    deliver(&mut s, &mut c, at(2));
    events(&mut c);
    events(&mut s);
    (c, s)
}

#[test]
fn both_directions_carry_traffic_at_their_own_key_length() {
    let (mut c, mut s) = pair();
    assert_eq!(c.state(), TunnelState::Up);
    assert_eq!(s.state(), TunnelState::Up);
    c.send_datagram(1, 1968, b"rtp").unwrap();
    let wire = drain(&mut c);
    let h = GrePacket::parse(&wire[0]).unwrap().header;
    assert_eq!(h.key_length, PskKeyLength::Aes256);
    assert_eq!(h.nonce, c.psk_nonce());
    s.on_datagram(&wire[0], at(3)).unwrap();
    s.send_datagram(1969, 1, b"rtcp").unwrap();
    deliver(&mut s, &mut c, at(4));
    assert!(
        events(&mut s)
            .iter()
            .any(|e| matches!(e, TunnelEvent::Datagram { payload, .. } if payload == b"rtp"))
    );
    assert!(
        events(&mut c)
            .iter()
            .any(|e| matches!(e, TunnelEvent::Datagram { payload, .. } if payload == b"rtcp"))
    );
}

/// The review's P3: one key cache for both directions re-derived on every
/// switch. Alternating 500 times costs one receive derivation in all.
#[test]
fn alternating_send_and_receive_derives_once() {
    let (mut c, mut s) = pair();
    s.send_datagram(1, 2, &[0; 1316]).unwrap();
    let from_server = drain(&mut s).pop().unwrap();
    let before = c.receive_derivations();
    for _ in 0..500 {
        c.send_datagram(1, 2, &[0; 1316]).unwrap();
        c.on_datagram(&from_server, at(5)).unwrap();
    }
    assert_eq!(before, 1);
    assert_eq!(c.receive_derivations(), 1);
}

fn spoofed_announcement(nonce: u32) -> Vec<u8> {
    let mut w = GreHeader::new(ProtocolType::Vsf, RistVersion::Tr2022)
        .try_to_bytes()
        .unwrap();
    w.extend(
        VsfPacket::FutureNonce(FutureNonce {
            nonce: Nonce::new(nonce),
        })
        .try_to_bytes()
        .unwrap(),
    );
    w
}

fn spoofed_encrypted(nonce: u32) -> Vec<u8> {
    let mut w = GreHeader::new(ProtocolType::Vsf, RistVersion::Tr2022)
        .with_sequence(TunnelSeq::new(0))
        .with_nonce(Nonce::new(nonce), PskKeyLength::Aes256)
        .try_to_bytes()
        .unwrap();
    w.extend([0u8; 8]);
    w
}

fn reasons(t: &mut Tunnel) -> Vec<DiscardReason> {
    events(t)
        .into_iter()
        .filter_map(|e| match e {
            TunnelEvent::Discarded { reason, .. } => Some(reason),
            _ => None,
        })
        .collect()
}

/// The review's P4/P4b: unauthenticated packets forced a derivation each
/// and brought an idle server up.
#[test]
fn a_flood_of_new_nonces_stays_within_the_budget() {
    let limits = PskLimits::for_profile(Profile::Server).with_max_derivations(3);
    let config = TunnelConfig::new(
        Role::Server,
        MacAddress::new([1; 6]),
        TunnelTimings::for_profile(Profile::Server),
    );
    let mut s = Tunnel::with_psk(
        config,
        psk(PskKeyLength::Aes128, limits),
        Box::new(Counter(1)),
    )
    .unwrap();
    for i in 0..500 {
        s.on_datagram(&spoofed_announcement(0x1000 + i), at(1))
            .unwrap();
        s.on_datagram(&spoofed_encrypted(0x9000 + i), at(1))
            .unwrap();
    }
    assert_eq!(s.receive_derivations(), 3, "the window's budget");
    assert_eq!(
        s.state(),
        TunnelState::Idle,
        "garbage never brings a server up"
    );
    let r = reasons(&mut s);
    assert_eq!(
        r.iter()
            .filter(|r| **r == DiscardReason::DerivationBudget)
            .count(),
        497
    );
    assert_eq!(
        r.iter()
            .filter(|r| **r == DiscardReason::AnnouncementIgnored)
            .count(),
        500
    );
    s.on_datagram(&spoofed_encrypted(0xA000), at(1001)).unwrap();
    assert_eq!(s.receive_derivations(), 4, "a new window");
}

#[test]
fn an_announcement_is_used_and_survives_a_spoof() {
    let (mut c, mut s) = pair();
    let announced = c.announce_nonce(at(10)).unwrap();
    assert_eq!(
        c.announce_nonce(at(20)).unwrap(),
        announced,
        "repeats the same value"
    );
    let wire = drain(&mut c);
    let h = GrePacket::parse(&wire[0]).unwrap().header;
    assert!(
        h.nonce.is_none() && h.sequence.is_none(),
        "Figure 13 is in the clear"
    );
    assert_eq!(
        h.key_length,
        PskKeyLength::Aes256,
        "the H bit names the coming key's length"
    );
    s.on_datagram(&wire[0], at(21)).unwrap();
    assert_eq!(
        events(&mut s),
        [TunnelEvent::FutureNonceUnverified(announced)]
    );
    s.on_datagram(&spoofed_announcement(0x7777), at(22))
        .unwrap();
    assert_eq!(
        events(&mut s),
        [TunnelEvent::FutureNonceUnverified(Nonce::new(0x7777))],
        "held beside the first, which it does not displace"
    );
    let derived = s.receive_derivations();
    assert!(
        c.rekey(at(500)).is_err(),
        "less than a second after the announcement (§7.6)"
    );
    c.rekey(at(1010)).unwrap();
    assert_eq!(c.psk_nonce(), Some(announced));
    c.send_datagram(1, 2, b"after").unwrap();
    deliver(&mut c, &mut s, at(1011));
    assert!(
        events(&mut s)
            .iter()
            .any(|e| matches!(e, TunnelEvent::Datagram { .. }))
    );
    assert_eq!(
        s.receive_derivations(),
        derived,
        "the prepared key was used"
    );
    c.rekey(at(1012)).unwrap();
    assert_ne!(c.psk_nonce(), Some(announced), "a later rekey draws afresh");
}

#[test]
fn an_announcement_before_any_verified_traffic_is_ignored() {
    let mut s = tunnel(Role::Server, PskKeyLength::Aes128, Counter(5));
    s.on_datagram(&spoofed_announcement(0x42), at(0)).unwrap();
    assert_eq!(reasons(&mut s), [DiscardReason::AnnouncementIgnored]);
    assert_eq!(s.receive_derivations(), 0);
    assert_eq!(s.state(), TunnelState::Idle);
}

#[test]
fn a_passphrase_change_carries_on_between_two_endpoints() {
    let (mut c, mut s) = pair();
    let new = Passphrase::new(b"rotated");
    assert!(
        c.set_passphrase(PassphraseSlot::Even, new.clone()).is_err(),
        "the slot in use"
    );
    c.set_passphrase(PassphraseSlot::Odd, new.clone()).unwrap();
    s.set_passphrase(PassphraseSlot::Odd, new).unwrap();
    c.switch_passphrase().unwrap();
    let nonce = c.psk_nonce().unwrap();
    assert_eq!(nonce.passphrase(), PassphraseSlot::Odd);
    c.rekey(at(5)).unwrap();
    assert_eq!(
        c.psk_nonce().unwrap().passphrase(),
        PassphraseSlot::Odd,
        "B kept (§7.4)"
    );
    c.send_datagram(1, 2, b"odd").unwrap();
    let wire = drain(&mut c);
    s.on_datagram(&wire[0], at(6)).unwrap();
    assert!(
        events(&mut s)
            .iter()
            .any(|e| matches!(e, TunnelEvent::Datagram { payload, .. } if payload == b"odd"))
    );
    let mut stale = tunnel(Role::Server, PskKeyLength::Aes128, Counter(0x900));
    stale.on_datagram(&wire[0], at(6)).unwrap();
    assert!(
        !events(&mut stale)
            .iter()
            .any(|e| matches!(e, TunnelEvent::Datagram { .. }))
    );
}

#[test]
fn restart_needs_an_ended_tunnel_and_draws_a_new_nonce() {
    let (mut c, _) = pair();
    assert!(c.restart().is_err());
    let first = c.psk_nonce();
    c.on_deadline(at(70_000)).unwrap();
    assert_eq!(c.state(), TunnelState::TimedOut);
    c.restart().unwrap();
    assert_eq!(c.state(), TunnelState::Idle);
    assert_ne!(c.psk_nonce(), first);
}

#[test]
fn psk_operations_on_a_clear_tunnel_are_refused() {
    let mut t = Tunnel::new(TunnelConfig::new(
        Role::Client,
        MacAddress::new([0; 6]),
        TunnelTimings::for_profile(Profile::Server),
    ))
    .unwrap();
    assert!(t.rekey(at(0)).is_err());
    assert!(t.switch_passphrase().is_err());
    assert!(
        t.set_passphrase(PassphraseSlot::Odd, Passphrase::new(b"x"))
            .is_err()
    );
    assert!(t.announce_nonce(at(0)).is_err(), "not sending yet");
    t.start(at(0)).unwrap();
    assert!(t.announce_nonce(at(0)).is_err(), "no PSK");
    assert_eq!(t.psk_nonce(), None);
    assert_eq!(t.receive_derivations(), 0);
    let presets: Vec<u32> = Profile::ALL
        .iter()
        .map(|p| PskLimits::for_profile(*p).max_derivations)
        .collect();
    assert!(presets.windows(2).all(|w| w[0] <= w[1]));
    let l = PskLimits::for_profile(Profile::Device).with_window(core::time::Duration::from_secs(2));
    assert_eq!(l.window, core::time::Duration::from_secs(2));
    assert!(format!("{:?}", psk(PskKeyLength::Aes128, l)).contains("PskConfig"));
}
