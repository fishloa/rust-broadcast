//! The PSK send invariant, checked from outside (TR-06-2:2024 §7.2: "the
//! same IV + Key combination is never reused"): every datagram an endpoint
//! emits is recorded, and no nonce and sequence number may appear twice,
//! whatever the caller does and however the nonce generator fails.
//!
//! The key stream of a packet is a function of the passphrase, the nonce
//! and the sequence number, so a nonce and sequence number never repeated
//! is a key and counter block never repeated. (The unit test beside
//! `SendKeys` records the key streams themselves.)

use std::collections::{BTreeSet, VecDeque};

use broadcast_core::Parse;
use rist_runtime::Error;
use rist_runtime::tunnel::endpoint::{NonceSource, Role, Tunnel, TunnelState};
use rist_runtime::tunnel::psk::Passphrase;
use rist_runtime::tunnel::{GrePacket, PassphraseSlot, ProtocolType, TunnelSeq};

use crate::psk_review2::{Script, Xs, at, cfg, drain, limits, psk, spoof, tunnel};

/// A generator that fails much of the time: zero, the `B` bit alone, an
/// earlier value, a small range that soon repeats, and now and then an
/// outage of zeros.
struct Flaky(Xs, Vec<u32>, u32);

impl NonceSource for Flaky {
    fn random_u32(&mut self) -> u32 {
        if self.2 == 0 && self.0.next().is_multiple_of(24) {
            self.2 = 30;
        }
        if self.2 > 0 {
            self.2 -= 1;
            return 0;
        }
        let value = match self.0.next() % 8 {
            0 => 0,
            1 => 0x8000_0000,
            2 | 3 if !self.1.is_empty() => self.1[self.0.next() as usize % self.1.len()],
            4 => self.0.next() % 16,
            _ => self.0.next(),
        };
        self.1.push(value);
        value
    }
}

/// Every (nonce, sequence number) an endpoint has sent.
#[derive(Default)]
struct Ledger(BTreeSet<(u32, u32)>);

impl Ledger {
    /// Record what `t` has queued and hand the datagrams on.
    fn record(&mut self, t: &mut Tunnel) -> Vec<Vec<u8>> {
        let out = drain(t);
        for d in &out {
            let header = GrePacket::parse(d).unwrap().header;
            let Some(nonce) = header.nonce else {
                assert!(header.sequence.is_none(), "only an announcement is clear");
                continue;
            };
            assert_ne!(nonce.get(), 0, "§7.2: a non-zero nonce");
            let pair = (nonce.get(), header.sequence.unwrap().get());
            assert!(
                self.0.insert(pair),
                "(nonce {:#x}, seq {}) sent twice",
                pair.0,
                pair.1
            );
        }
        out
    }
}

fn exercise(seed: u64) -> (usize, usize, usize) {
    let mut rng = Xs(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1);
    let role = if seed.is_multiple_of(2) {
        Role::Client
    } else {
        Role::Server
    };
    let mut config = cfg(role);
    if !seed.is_multiple_of(3) {
        config = config.with_initial_sequence(TunnelSeq::new(u32::MAX - rng.next() % 40));
    }
    let source = Flaky(Xs(seed ^ 0xF1A2), Vec::new(), 0);
    let draws = limits().with_nonce_draws(1 + (seed % 3) as u32);
    let Ok(mut a) = Tunnel::with_psk(config, psk(draws), Box::new(source)) else {
        return (0, 0, 0);
    };
    let other = if role == Role::Client {
        Role::Server
    } else {
        Role::Client
    };
    let mut b = tunnel(other, Xs(seed ^ 0xB0B));
    let mut ledger = Ledger::default();
    let (mut refused, mut wraps) = (0, 0);
    let mut last_seq = None;
    let mut now = 0u64;
    let _ = a.start(at(0));
    let _ = b.start(at(0));
    for _ in 0..400 {
        now += u64::from(rng.next() % 1500);
        let result = match rng.next() % 40 {
            0 => a.start(at(now)),
            1 => a.restart(),
            2 => a.disconnect(),
            3 => a.rekey(at(now)),
            4 => a.announce_nonce(at(now)).map(|_| ()),
            5 => a.switch_passphrase(),
            6 => {
                let slot = if rng.next().is_multiple_of(2) {
                    PassphraseSlot::Even
                } else {
                    PassphraseSlot::Odd
                };
                a.set_passphrase(slot, Passphrase::new(&rng.next().to_be_bytes()))
            }
            7 | 8 => a.on_deadline(at(now)),
            9 => {
                let _ = b.start(at(now));
                let _ = b.on_deadline(at(now));
                Ok(())
            }
            10 => {
                if b.state() == TunnelState::Closed || b.state() == TunnelState::TimedOut {
                    let _ = b.restart();
                } else if rng.next().is_multiple_of(4) {
                    let _ = b.disconnect();
                }
                Ok(())
            }
            11 => {
                let junk = spoof(ProtocolType::Vsf, rng.next() | 1, rng.next(), &[0; 12]);
                a.on_datagram(&junk, at(now))
            }
            _ => a.send_datagram(1, 2, b"payload"),
        };
        refused += usize::from(result == Err(Error::RekeyRequired));
        let sent = ledger.record(&mut a);
        for d in &sent {
            if let Some(seq) = GrePacket::parse(d).unwrap().header.sequence {
                wraps += usize::from(last_seq.is_some_and(|last| seq.get() < last));
                last_seq = Some(seq.get());
            }
            if !rng.next().is_multiple_of(8) {
                let _ = b.on_datagram(d, at(now));
            }
            if rng.next().is_multiple_of(16) {
                let _ = a.on_datagram(d, at(now));
            }
        }
        for d in drain(&mut b) {
            let result = a.on_datagram(&d, at(now));
            refused += usize::from(result == Err(Error::RekeyRequired));
        }
        ledger.record(&mut a);
    }
    (ledger.0.len(), wraps, refused)
}

#[test]
fn no_nonce_and_sequence_number_is_sent_twice_under_random_calls() {
    let (mut sent, mut wraps, mut refused) = (0, 0, 0);
    for seed in 1..=48 {
        let (s, w, r) = exercise(seed);
        sent += s;
        wraps += w;
        refused += r;
    }
    println!("{sent} sent, {wraps} wraps, {refused} refused");
    assert!(sent > 2000, "{sent} encrypted datagrams");
    assert!(wraps > 8, "{wraps} sequence wraps");
    assert!(refused > 8, "{refused} sends refused for a rekey");
}

/// The wrap with a generator that only repeats, reached by sending from
/// just below it: the fast form of the soak below.
#[test]
fn a_wrap_with_a_stuck_generator_never_reuses_the_first_sequence_numbers() {
    let mut c = Tunnel::with_psk(
        cfg(Role::Client).with_initial_sequence(TunnelSeq::new(u32::MAX - 999)),
        psk(limits()),
        Box::new(Script(VecDeque::from([0x1111_1111]), 0x1111_1111)),
    )
    .unwrap();
    let mut ledger = Ledger::default();
    c.start(at(0)).unwrap();
    let mut refused = 0;
    for k in 0..2000u64 {
        refused += usize::from(c.send_datagram(1, 2, b"") == Err(Error::RekeyRequired));
        if k % 100 == 0 {
            let _ = c.on_deadline(at(k * 10));
        }
        ledger.record(&mut c);
    }
    assert_eq!(ledger.0.len(), 1000, "up to the wrap and no further");
    assert!(
        ledger
            .0
            .iter()
            .all(|(n, s)| *n == 0x1111_1111 && *s >= u32::MAX - 999)
    );
    assert!(refused >= 1000);
}

/// The second review's full probe: 2^32 packets from sequence 0 under a
/// generator that only repeats. A secret is sent early; after the wrap the
/// endpoint's own keep-alives used to go out at the same sequence numbers
/// under the same nonce, and the secret came back by XOR with a known
/// keep-alive. About ten minutes in a release build:
/// `cargo test -p rist-runtime --all-features --release --test it -- --ignored full_wrap`.
#[test]
#[ignore = "sends 2^32 packets: run with --release -- --ignored"]
fn full_wrap_with_a_stuck_generator_reveals_nothing() {
    let n0 = 0x1111_1111u32;
    let mut c = Tunnel::with_psk(
        cfg(Role::Client).with_initial_sequence(TunnelSeq::new(0)),
        psk(limits()),
        Box::new(Script(VecDeque::from([n0]), n0)),
    )
    .unwrap();
    c.start(at(0)).unwrap();
    drain(&mut c);
    c.send_datagram(1000, 2000, b"SECRET-MEDIA-PAYLOAD")
        .unwrap();
    let secret = drain(&mut c).remove(0);
    let secret = GrePacket::parse(&secret).unwrap();
    let secret_seq = secret.header.sequence.unwrap().get();
    assert_eq!(secret.header.nonce.unwrap().get(), n0);
    let mut sends: u64 = 0;
    let mut highest = secret_seq;
    while c.send_datagram(1, 2, b"").is_ok() {
        sends += 1;
        let d = c.poll().unwrap();
        let seq = GrePacket::parse(&d).unwrap().header.sequence.unwrap().get();
        assert!(seq > highest, "sequence {seq} after {highest}");
        highest = seq;
    }
    assert_eq!(highest, u32::MAX, "the last packet under the nonce");
    assert_eq!(sends, u64::from(u32::MAX - secret_seq));
    assert_eq!(c.send_datagram(1, 2, b""), Err(Error::RekeyRequired));
    for k in 1..=8u64 {
        assert_eq!(c.on_deadline(at(1000 * k)), Err(Error::RekeyRequired));
        assert!(c.rekey(at(1000 * k)).is_err());
    }
    assert_eq!(
        drain(&mut c),
        Vec::<Vec<u8>>::new(),
        "nothing after the wrap"
    );
}
