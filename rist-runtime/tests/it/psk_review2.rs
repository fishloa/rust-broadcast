//! Regressions from the second adversarial review of the PSK path (#4542),
//! its probe cases ported: a failed rotation at the sequence wrap, spoofed
//! control packets, a flood under fresh nonces, replay across a rotation,
//! spoofed announcements, the atomicity of a passphrase switch, the limits'
//! validation and the nonces a draw must exclude.

use std::collections::VecDeque;

use broadcast_core::stage::Instant;
use broadcast_core::{Parse, Profile, Serialize};
use rist_runtime::tunnel::endpoint::{
    NonceSource, PskConfig, PskLimits, Role, Tunnel, TunnelConfig, TunnelEvent, TunnelState,
    TunnelTimings,
};
use rist_runtime::tunnel::psk::Passphrase;
use rist_runtime::tunnel::{
    FutureNonce, GreHeader, GrePacket, MacAddress, Nonce, PassphraseSlot, ProtocolType,
    PskKeyLength, RistVersion, TunnelSeq, VsfPacket,
};

/// Scripted values, then one value for ever.
pub(crate) struct Script(pub(crate) VecDeque<u32>, pub(crate) u32);

impl NonceSource for Script {
    fn random_u32(&mut self) -> u32 {
        self.0.pop_front().unwrap_or(self.1)
    }
}

/// A deterministic generator standing in for a working one.
pub(crate) struct Xs(pub(crate) u64);

impl Xs {
    pub(crate) fn next(&mut self) -> u32 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 16) as u32
    }
}

impl NonceSource for Xs {
    fn random_u32(&mut self) -> u32 {
        self.next()
    }
}

const MAC: [u8; 6] = [2, 0, 0, 0, 0, 1];
const PASS: &[u8] = b"shared secret passphrase";

pub(crate) fn at(ms: u64) -> Instant {
    Instant::from_millis(ms)
}

pub(crate) fn cfg(role: Role) -> TunnelConfig {
    TunnelConfig::new(
        role,
        MacAddress::new(MAC),
        TunnelTimings::for_profile(Profile::Server),
    )
}

pub(crate) fn limits() -> PskLimits {
    PskLimits::for_profile(Profile::Server)
}

pub(crate) fn psk(limits: PskLimits) -> PskConfig {
    PskConfig::new(Passphrase::new(PASS), PskKeyLength::Aes128, limits)
}

pub(crate) fn tunnel(role: Role, source: impl NonceSource + Send + 'static) -> Tunnel {
    Tunnel::with_psk(cfg(role), psk(limits()), Box::new(source)).unwrap()
}

pub(crate) fn drain(t: &mut Tunnel) -> Vec<Vec<u8>> {
    std::iter::from_fn(|| t.poll()).collect()
}

pub(crate) fn events(t: &mut Tunnel) -> Vec<TunnelEvent> {
    std::iter::from_fn(|| t.next_event()).collect()
}

/// (nonce, sequence number) of an encrypted datagram.
pub(crate) fn words(d: &[u8]) -> (u32, u32) {
    let p = GrePacket::parse(d).unwrap();
    (
        p.header.nonce.unwrap().get(),
        p.header.sequence.unwrap().get(),
    )
}

pub(crate) fn up_pair(seed: u64) -> (Tunnel, Tunnel) {
    let mut c = tunnel(Role::Client, Xs(seed));
    let mut s = tunnel(Role::Server, Xs(seed ^ 0xdead_beef_1234));
    c.start(at(0)).unwrap();
    for d in drain(&mut c) {
        s.on_datagram(&d, at(1)).unwrap();
    }
    for d in drain(&mut s) {
        c.on_datagram(&d, at(2)).unwrap();
    }
    events(&mut c);
    events(&mut s);
    assert_eq!(c.state(), TunnelState::Up);
    assert_eq!(s.state(), TunnelState::Up);
    (c, s)
}

pub(crate) fn spoof(protocol: ProtocolType, nonce: u32, seq: u32, body: &[u8]) -> Vec<u8> {
    let mut w = GreHeader::new(protocol, RistVersion::CURRENT)
        .with_sequence(TunnelSeq::new(seq))
        .with_nonce(Nonce::new(nonce), PskKeyLength::Aes128)
        .try_to_bytes()
        .unwrap();
    w.extend_from_slice(body);
    w
}

fn clear_announcement(nonce: u32) -> Vec<u8> {
    let mut w = GreHeader::new(ProtocolType::Vsf, RistVersion::CURRENT)
        .with_key_length(PskKeyLength::Aes128)
        .try_to_bytes()
        .unwrap();
    w.extend_from_slice(
        &VsfPacket::FutureNonce(FutureNonce {
            nonce: Nonce::new(nonce),
        })
        .try_to_bytes()
        .unwrap(),
    );
    w
}

pub(crate) fn datagrams(t: &mut Tunnel) -> Vec<Vec<u8>> {
    events(t)
        .into_iter()
        .filter_map(|e| match e {
            TunnelEvent::Datagram { payload, .. } => Some(payload),
            _ => None,
        })
        .collect()
}

/// Finding 1 [A]: the rotation at the wrap fails (a generator that repeats
/// or gives zero), and the endpoint went on at sequence 0, 1, 2 under the
/// nonce that had already covered them.
#[test]
fn a_failed_rotation_at_the_wrap_sends_nothing_under_the_old_nonce() {
    for fallback in [0x1111_1111u32, 0x8000_0000, 0] {
        let mut c = Tunnel::with_psk(
            cfg(Role::Client).with_initial_sequence(TunnelSeq::new(u32::MAX)),
            psk(limits()),
            Box::new(Script(VecDeque::from([0x1111_1111]), fallback)),
        )
        .unwrap();
        let _ = c.start(at(0));
        let first: Vec<(u32, u32)> = drain(&mut c).iter().map(|d| words(d)).collect();
        assert_eq!(first, [(0x1111_1111, u32::MAX)], "fallback {fallback:#x}");
        for k in 1..=5 {
            let _ = c.on_deadline(at(1000 * k));
            let _ = c.send_datagram(1, 2, b"x");
        }
        assert!(
            c.on_deadline(at(7000)).is_err() || c.send_datagram(1, 2, b"x").is_err(),
            "sending is refused until a rekey succeeds"
        );
        let after: Vec<(u32, u32)> = drain(&mut c).iter().map(|d| words(d)).collect();
        assert_eq!(after, [], "fallback {fallback:#x}: sent after the wrap");
        assert!(c.rekey(at(8000)).is_err(), "the source is still broken");
    }
}

/// Finding 1: once the generator works again a rekey resumes sending, from
/// sequence 0 under a new nonce.
#[test]
fn a_rekey_after_a_failed_wrap_resumes_under_a_new_nonce() {
    let mut script = VecDeque::from([0x1111_1111u32]);
    script.extend([0x1111_1111u32; 64]);
    script.push_back(0x2222_2222);
    let mut c = Tunnel::with_psk(
        cfg(Role::Client).with_initial_sequence(TunnelSeq::new(u32::MAX)),
        psk(limits()),
        Box::new(Script(script, 0x3333_3333)),
    )
    .unwrap();
    let _ = c.start(at(0));
    drain(&mut c);
    for k in 1..=3 {
        let _ = c.on_deadline(at(1000 * k));
    }
    assert_eq!(drain(&mut c).len(), 0);
    let mut pairs = vec![(0x1111_1111u32, u32::MAX)];
    for k in 4..40 {
        let _ = c.rekey(at(1000 * k));
        let _ = c.on_deadline(at(1000 * k));
        pairs.extend(drain(&mut c).iter().map(|d| words(d)));
    }
    assert!(pairs.len() > 10, "sending resumed: {pairs:x?}");
    assert_eq!(pairs[1].1, 0, "from sequence 0");
    assert_ne!(pairs[1].0, 0x1111_1111, "under a new nonce");
    let unique: std::collections::BTreeSet<_> = pairs.iter().collect();
    assert_eq!(unique.len(), pairs.len(), "{pairs:x?}");
}

/// Finding 2 [B]: random bytes under a fresh nonce always parse as a legacy
/// keep-alive, and half of them carry `D = 1`.
#[test]
fn spoofed_legacy_keep_alives_do_not_close_an_up_tunnel() {
    let mut rng = Xs(0x5eed_0001);
    let (_c, mut s) = up_pair(7);
    for k in 0..200u64 {
        let body: Vec<u8> = (0..8).map(|_| rng.next() as u8).collect();
        let w = spoof(
            ProtocolType::LegacyKeepAlive,
            rng.next() | 1,
            rng.next(),
            &body,
        );
        s.on_datagram(&w, at(10 + 200 * k)).unwrap();
    }
    assert_eq!(s.state(), TunnelState::Up);
    assert!(!events(&mut s).contains(&TunnelEvent::Disconnected));
}

/// Finding 2 [B2]: the same packets brought an idle server up and set it
/// sending.
#[test]
fn spoofed_legacy_keep_alives_do_not_raise_an_idle_server() {
    let mut rng = Xs(0x5eed_0003);
    let mut idle = tunnel(Role::Server, Xs(99));
    for k in 0..50u64 {
        let body: Vec<u8> = (0..8).map(|_| rng.next() as u8).collect();
        let w = spoof(ProtocolType::LegacyKeepAlive, rng.next() | 1, 5, &body);
        idle.on_datagram(&w, at(100 * k)).unwrap();
    }
    assert_eq!(idle.state(), TunnelState::Idle);
    assert!(drain(&mut idle).is_empty(), "an idle server sends nothing");
    assert!(
        !events(&mut idle)
            .iter()
            .any(|e| matches!(e, TunnelEvent::KeepAlive { .. })),
        "no keep-alive is reported from an unverified key"
    );
}

/// Finding 3 [C]: twice the budget of junk a second under fresh nonces
/// left no derivation for the peer, whose key each junk packet had evicted.
#[test]
fn a_flood_under_fresh_nonces_leaves_the_peers_traffic_flowing() {
    let (mut c, mut s) = up_pair(11);
    let mut rng = Xs(0x5eed_0002);
    let budget = limits().max_derivations;
    let mut delivered = 0;
    for w in 0..10u64 {
        let t0 = 1000 + w * 1000;
        for k in 0..2 * budget {
            let junk = spoof(ProtocolType::Vsf, rng.next() | 1, rng.next(), &[0u8; 16]);
            s.on_datagram(&junk, at(t0 + u64::from(k))).unwrap();
        }
        for k in 0..50u64 {
            c.send_datagram(1, 2, b"legit").unwrap();
            for d in drain(&mut c) {
                s.on_datagram(&d, at(t0 + 20 + k * 19)).unwrap();
            }
        }
        delivered += datagrams(&mut s).len();
    }
    assert_eq!(delivered, 500);
    assert_eq!(s.state(), TunnelState::Up);
}

/// Finding 3: discarded packets counted as tunnel traffic, so a tunnel
/// whose peer had gone never timed out while junk arrived.
#[test]
fn junk_does_not_keep_a_dead_tunnel_alive() {
    let (_c, mut s) = up_pair(12);
    let mut rng = Xs(0x5eed_0004);
    for k in 1..=70u64 {
        let junk = spoof(ProtocolType::Vsf, rng.next() | 1, rng.next(), &[0u8; 16]);
        s.on_datagram(&junk, at(1000 * k)).unwrap();
        s.on_deadline(at(1000 * k)).unwrap();
    }
    assert_eq!(s.state(), TunnelState::TimedOut);
}

/// Finding 3 [D]: one captured packet from before a rotation, replayed
/// before every new packet, forced the current key to be derived again each
/// time.
#[test]
fn a_replay_across_a_rotation_costs_no_derivation() {
    let (mut c, mut s) = up_pair(13);
    c.send_datagram(1, 2, b"old").unwrap();
    let old = drain(&mut c).pop().unwrap();
    s.on_datagram(&old, at(10)).unwrap();
    c.rekey(at(20)).unwrap();
    for k in 0..200u64 {
        let t = 100 + k * 50;
        s.on_datagram(&old, at(t)).unwrap();
        c.send_datagram(1, 2, b"new").unwrap();
        for d in drain(&mut c) {
            s.on_datagram(&d, at(t + 1)).unwrap();
        }
    }
    let new = datagrams(&mut s)
        .iter()
        .filter(|p| p.as_slice() == b"new")
        .count();
    assert_eq!(new, 200);
    assert_eq!(s.receive_derivations(), 2, "one per nonce of the peer");
}

/// Finding 4 [E]: one spoofed clear announcement filled the only slot and
/// every genuine one after it was ignored.
#[test]
fn a_spoofed_announcement_does_not_block_the_peers() {
    let (mut c, mut s) = up_pair(17);
    s.on_datagram(&clear_announcement(0x0bad_0bad), at(100))
        .unwrap();
    events(&mut s);
    let announced = c.announce_nonce(at(1000)).unwrap();
    for d in drain(&mut c) {
        s.on_datagram(&d, at(1001)).unwrap();
    }
    assert_eq!(
        events(&mut s),
        [TunnelEvent::FutureNonceUnverified(announced)]
    );
    let derived = s.receive_derivations();
    c.rekey(at(2100)).unwrap();
    assert_eq!(c.psk_nonce(), Some(announced));
    c.send_datagram(1, 2, b"after").unwrap();
    for d in drain(&mut c) {
        s.on_datagram(&d, at(2101)).unwrap();
    }
    assert_eq!(datagrams(&mut s), [b"after".to_vec()]);
    assert_eq!(s.receive_derivations(), derived, "the prepared key");
}

/// Finding 5 [F2]: a failed switch left the slot flipped while still
/// sending under the old one.
#[test]
fn a_failed_passphrase_switch_changes_nothing() {
    let mut c = Tunnel::with_psk(
        cfg(Role::Client).with_initial_sequence(TunnelSeq::new(0)),
        psk(limits()),
        Box::new(Script(VecDeque::from([0x10, 0x10]), 0x10)),
    )
    .unwrap();
    c.set_passphrase(PassphraseSlot::Odd, Passphrase::new(b"new"))
        .unwrap();
    c.switch_passphrase().unwrap();
    let nonce = c.psk_nonce().unwrap();
    assert_eq!(nonce.passphrase(), PassphraseSlot::Odd);
    assert!(c.switch_passphrase().is_err(), "the source repeats");
    assert_eq!(c.psk_nonce(), Some(nonce));
    assert!(
        c.set_passphrase(PassphraseSlot::Odd, Passphrase::new(b"other"))
            .is_err(),
        "the slot still in use for sending"
    );
    c.set_passphrase(PassphraseSlot::Even, Passphrase::new(b"other"))
        .unwrap();
}

/// Finding 6 [G]: a zero window made the budget unlimited and a zero count
/// made every rotation of the peer undecryptable.
#[test]
fn zero_limits_are_refused() {
    let zero_window = limits().with_window(core::time::Duration::ZERO);
    assert!(Tunnel::with_psk(cfg(Role::Server), psk(zero_window), Box::new(Xs(3))).is_err());
    let zero_count = limits().with_max_derivations(0);
    assert!(Tunnel::with_psk(cfg(Role::Server), psk(zero_count), Box::new(Xs(3))).is_err());
}

/// Finding 7 [I]: a draw equal to the nonce the peer sends under was taken,
/// so both directions shared one key.
#[test]
fn a_draw_skips_the_peers_nonce() {
    let mut c = tunnel(Role::Client, Xs(21));
    let peer = c.psk_nonce().unwrap().get();
    let mut s = Tunnel::with_psk(
        cfg(Role::Server).with_initial_sequence(TunnelSeq::new(0)),
        psk(limits()),
        Box::new(Script(VecDeque::from([0x77, peer, 0x99]), 0x99)),
    )
    .unwrap();
    c.start(at(0)).unwrap();
    for d in drain(&mut c) {
        s.on_datagram(&d, at(1)).unwrap();
    }
    assert_eq!(s.state(), TunnelState::Up);
    s.rekey(at(5)).unwrap();
    assert_eq!(s.psk_nonce(), Some(Nonce::new(0x99)));
}

/// Findings 1 and 7: a draw that gives zero or a used value is drawn again
/// (a correct generator repeats a 31-bit value sooner or later).
#[test]
fn a_draw_is_retried_a_bounded_number_of_times() {
    let mut c = Tunnel::with_psk(
        cfg(Role::Client).with_initial_sequence(TunnelSeq::new(0)),
        psk(limits()),
        Box::new(Script(VecDeque::from([0, 0x55, 0x55, 0, 0x66]), 0x66)),
    )
    .unwrap();
    assert_eq!(c.psk_nonce(), Some(Nonce::new(0x55)));
    c.rekey(at(1)).unwrap();
    assert_eq!(c.psk_nonce(), Some(Nonce::new(0x66)));
    assert!(c.rekey(at(2)).is_err(), "every draw repeats");
    assert_eq!(c.psk_nonce(), Some(Nonce::new(0x66)));
}

/// Finding 8: the rotation at the wrap took an announced nonce whatever its
/// age; §7.6 has it come into use no sooner than a second after.
#[test]
fn the_wrap_does_not_use_an_announcement_younger_than_a_second() {
    let mut c = Tunnel::with_psk(
        cfg(Role::Client).with_initial_sequence(TunnelSeq::new(u32::MAX - 5)),
        psk(limits()),
        Box::new(Xs(31)),
    )
    .unwrap();
    c.start(at(0)).unwrap();
    let announced = c.announce_nonce(at(100)).unwrap();
    for _ in 0..6 {
        c.send_datagram(1, 2, b"x").unwrap();
    }
    let sent: Vec<(u32, u32)> = drain(&mut c)
        .iter()
        .filter(|d| GrePacket::parse(d).unwrap().header.nonce.is_some())
        .map(|d| words(d))
        .collect();
    let (after_wrap, seq) = *sent.last().unwrap();
    assert!(seq < 6, "wrapped: {sent:x?}");
    assert_ne!(after_wrap, sent[0].0, "a new nonce at the wrap");
    assert_ne!(after_wrap, announced.get(), "announced 0 ms before its use");
}

/// The discard reasons a spoofer can cause never include a state change.
#[test]
fn junk_reports_only_discards() {
    let (_c, mut s) = up_pair(19);
    let mut rng = Xs(0x5eed_0005);
    for k in 0..100u64 {
        let body: Vec<u8> = (0..24).map(|_| rng.next() as u8).collect();
        for protocol in [
            ProtocolType::Vsf,
            ProtocolType::LegacyKeepAlive,
            ProtocolType::LegacyReducedOverhead,
            ProtocolType::Ipv4,
        ] {
            let w = spoof(protocol, rng.next() | 1, rng.next(), &body);
            s.on_datagram(&w, at(10 + 300 * k)).unwrap();
        }
    }
    for e in events(&mut s) {
        assert!(matches!(e, TunnelEvent::Discarded { .. }), "{e:?}");
    }
    assert_eq!(s.state(), TunnelState::Up);
}
