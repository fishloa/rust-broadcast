//! The sending side of PSK (VSF TR-06-2:2024 §7.2, §7.4, §7.6): the one
//! place a payload is encrypted, built so that a key and counter block are
//! never used twice.

use alloc::boxed::Box;
use alloc::collections::BTreeSet;

use broadcast_core::error::InvalidField;
use broadcast_core::stage::Instant;

use super::{ANNOUNCE_LEAD, NonceSource, Passphrase, Passphrases, PskDecryptor, PskKey};
use crate::error::{Error, Result};
use crate::tunnel::gre::{Nonce, PassphraseSlot, PskKeyLength, TunnelSeq};

/// A nonce this endpoint has never drawn before. Only [`SendKeys::draw`]
/// makes one, and it cannot be copied, so each is installed at most once.
#[derive(Debug)]
struct FreshNonce(Nonce);

/// The keys an endpoint encrypts under.
///
/// The invariant (§7.2: "the same IV + Key combination is never reused"):
/// no two payloads are encrypted under the same nonce and sequence number.
/// It holds by construction:
///
/// - [`seal`](Self::seal) is the only code that encrypts, and it takes the
///   key and the counter from one field, `epoch` and `next`, together.
/// - Under one key the counter only increases: the step that wraps it to
///   zero empties `epoch` in the same statement.
/// - `epoch` is filled only by `install`, which consumes a [`FreshNonce`];
///   `draw`, the only maker of one, records the value in `used` before
///   returning it and refuses a value already there. So no nonce is
///   installed twice, whatever the generator returns, and a nonce drawn for
///   an announcement and then dropped is never drawn again either.
///
/// When the counter wraps and no fresh nonce can be drawn, `epoch` stays
/// empty: every send is refused with [`Error::RekeyRequired`] until a draw
/// succeeds.
pub(crate) struct SendKeys {
    passphrases: Passphrases,
    key_length: PskKeyLength,
    slot: PassphraseSlot,
    source: Box<dyn NonceSource + Send>,
    draws: u32,
    used: BTreeSet<u32>,
    next: TunnelSeq,
    epoch: Option<PskKey>,
    nonce: Nonce,
    announced: Option<(FreshNonce, Instant)>,
}

impl core::fmt::Debug for SendKeys {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("SendKeys")
            .field("key_length", &self.key_length)
            .field("slot", &self.slot)
            .field("nonce", &self.nonce)
            .field("next", &self.next)
            .field("must_rekey", &self.epoch.is_none())
            .finish_non_exhaustive()
    }
}

fn draw_failed() -> Error {
    InvalidField::new(
        "psk_nonce",
        "the nonce source gave only zero or values already used (§7.2)",
    )
    .into()
}

fn ripe(announced: Instant, clock: Option<Instant>) -> bool {
    announced
        .checked_add(ANNOUNCE_LEAD)
        .zip(clock)
        .is_some_and(|(ready, now)| now >= ready)
}

impl SendKeys {
    /// Keys under a first nonce drawn from `source`, numbering packets from
    /// `first`, or from a drawn value when `None`.
    pub(crate) fn new(
        passphrase: Passphrase,
        key_length: PskKeyLength,
        draws: u32,
        mut source: Box<dyn NonceSource + Send>,
        first: Option<TunnelSeq>,
        peer: &PskDecryptor,
    ) -> Result<Self> {
        let mut used = BTreeSet::new();
        let slot = PassphraseSlot::Even;
        let fresh = draw(source.as_mut(), draws, slot, &mut used, peer)?;
        let next = first.unwrap_or_else(|| TunnelSeq::new(source.random_u32()));
        let mut keys = Self {
            passphrases: Passphrases::new(passphrase),
            key_length,
            slot,
            source,
            draws,
            used,
            next,
            epoch: None,
            nonce: fresh.0,
            announced: None,
        };
        keys.install(fresh);
        Ok(keys)
    }

    fn draw(&mut self, slot: PassphraseSlot, peer: &PskDecryptor) -> Result<FreshNonce> {
        draw(self.source.as_mut(), self.draws, slot, &mut self.used, peer)
    }

    fn install(&mut self, fresh: FreshNonce) {
        let FreshNonce(nonce) = fresh;
        self.epoch = Some(PskKey::derive(
            self.passphrases.get(nonce.passphrase()),
            nonce,
            self.key_length,
        ));
        self.nonce = nonce;
        self.announced = None;
    }

    /// Encrypt `payload` in place; the nonce and sequence number it was
    /// encrypted under, for its header. `clock` is the latest time the
    /// endpoint has been told, `peer` the receiving side whose nonces a
    /// draw must avoid.
    pub(crate) fn seal(
        &mut self,
        payload: &mut [u8],
        clock: Option<Instant>,
        peer: &PskDecryptor,
    ) -> Result<(Nonce, TunnelSeq)> {
        if self.epoch.is_none() && self.rotate(clock, peer).is_err() {
            return Err(Error::RekeyRequired);
        }
        let Some(key) = &self.epoch else {
            return Err(Error::RekeyRequired);
        };
        let sealed = (self.nonce, self.next);
        key.apply_keystream(self.next, payload);
        match self.next.get().checked_add(1) {
            Some(next) => self.next = TunnelSeq::new(next),
            None => {
                (self.next, self.epoch) = (TunnelSeq::new(0), None);
                self.rotate(clock, peer).ok();
            }
        }
        Ok(sealed)
    }

    /// Whether the counter wrapped and no fresh nonce has been installed
    /// since.
    pub(crate) fn must_rekey(&self) -> bool {
        self.epoch.is_none()
    }

    /// Move to a new nonce: the announced one if its second has passed
    /// (§7.6), else a fresh draw, which drops an announcement too young to
    /// use.
    fn rotate(&mut self, clock: Option<Instant>, peer: &PskDecryptor) -> Result<()> {
        let fresh = match self.announced.take() {
            Some((fresh, at)) if ripe(at, clock) => fresh,
            young => match self.draw(self.slot, peer) {
                Ok(fresh) => fresh,
                Err(e) => {
                    self.announced = young;
                    return Err(e);
                }
            },
        };
        self.install(fresh);
        Ok(())
    }

    /// Rotate at the caller's request, at `now`.
    pub(crate) fn rekey(&mut self, now: Instant, peer: &PskDecryptor) -> Result<()> {
        if self
            .announced
            .as_ref()
            .is_some_and(|(_, at)| !ripe(*at, Some(now)))
        {
            return Err(InvalidField::new(
                "rekey",
                "an announced nonce comes into use one second after its announcement (§7.6)",
            )
            .into());
        }
        self.rotate(Some(now), peer)
    }

    /// A fresh nonce for a new session.
    pub(crate) fn renew(&mut self, peer: &PskDecryptor) -> Result<()> {
        let fresh = self.draw(self.slot, peer)?;
        self.install(fresh);
        Ok(())
    }

    /// The nonce to announce (§7.6): the one already announced and not yet
    /// in use, else a fresh draw noted at `now`.
    pub(crate) fn announce(&mut self, now: Instant, peer: &PskDecryptor) -> Result<Nonce> {
        if let Some((fresh, _)) = &self.announced {
            return Ok(fresh.0);
        }
        let fresh = self.draw(self.slot, peer)?;
        let nonce = fresh.0;
        self.announced = Some((fresh, now));
        Ok(nonce)
    }

    /// Load `passphrase` into the slot not in use for sending (§7.4).
    pub(crate) fn set_passphrase(
        &mut self,
        slot: PassphraseSlot,
        passphrase: Passphrase,
    ) -> Result<()> {
        if slot == self.slot {
            return Err(
                InvalidField::new("passphrase_slot", "load the slot not in use (§7.4)").into(),
            );
        }
        self.passphrases.set(slot, passphrase);
        Ok(())
    }

    /// Send under the other passphrase (§7.4): a fresh nonce with the
    /// inverted `B` bit. Nothing changes unless the draw succeeds.
    pub(crate) fn switch_slot(&mut self, peer: &PskDecryptor) -> Result<()> {
        let other = match self.slot {
            PassphraseSlot::Even => PassphraseSlot::Odd,
            PassphraseSlot::Odd => PassphraseSlot::Even,
        };
        let fresh = self.draw(other, peer)?;
        self.slot = other;
        self.install(fresh);
        Ok(())
    }

    /// The nonce last installed.
    pub(crate) fn nonce(&self) -> Nonce {
        self.nonce
    }

    /// The length of the keys.
    pub(crate) fn key_length(&self) -> PskKeyLength {
        self.key_length
    }

    /// Whether this endpoint has ever drawn `nonce`.
    pub(crate) fn has_drawn(&self, nonce: Nonce) -> bool {
        self.used.contains(&nonce.get())
    }

    #[cfg(test)]
    fn set_next(&mut self, next: u32) {
        assert!(next >= self.next.get(), "the counter only moves forward");
        self.next = TunnelSeq::new(next);
    }
}

/// A nonce for `slot` that is not zero, was never drawn here and is not one
/// the peer sends under (two directions under one nonce would share a key),
/// from at most `draws` values of `source`; recorded in `used`.
fn draw(
    source: &mut dyn NonceSource,
    draws: u32,
    slot: PassphraseSlot,
    used: &mut BTreeSet<u32>,
    peer: &PskDecryptor,
) -> Result<FreshNonce> {
    let slot_bit = match slot {
        PassphraseSlot::Even => 0,
        PassphraseSlot::Odd => Nonce::PASSPHRASE_BIT,
    };
    for _ in 0..draws {
        let value = (source.random_u32() & !Nonce::PASSPHRASE_BIT) | slot_bit;
        if value != 0 && !peer.holds(Nonce::new(value)) && used.insert(value) {
            return Ok(FreshNonce(Nonce::new(value)));
        }
    }
    Err(draw_failed())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tunnel::psk::PskLimits;
    use alloc::collections::BTreeMap;
    use alloc::vec::Vec;
    use broadcast_core::Profile;

    /// xorshift64, the values a test draws its choices from.
    struct Rng(u64);

    impl Rng {
        fn next(&mut self) -> u32 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            (self.0 >> 16) as u32
        }
    }

    /// A generator that is often broken: zero, the `B` bit alone, a value
    /// it gave before, or a small range that soon repeats.
    struct Flaky(Rng, Vec<u32>);

    impl NonceSource for Flaky {
        fn random_u32(&mut self) -> u32 {
            let value = match self.0.next() % 8 {
                0 => 0,
                1 => Nonce::PASSPHRASE_BIT,
                2 | 3 if !self.1.is_empty() => self.1[self.0.next() as usize % self.1.len()],
                4 => self.0.next() % 16,
                _ => self.0.next(),
            };
            self.1.push(value);
            value
        }
    }

    fn peer() -> PskDecryptor {
        PskDecryptor::new(
            Passphrase::new(b"p"),
            PskLimits::for_profile(Profile::Server),
        )
        .unwrap()
    }

    fn at(ms: u64) -> Instant {
        Instant::from_millis(ms)
    }

    /// Every (nonce, sequence number) sealed, with the key stream it was
    /// sealed under; a repeat of either the pair or its key stream fails.
    #[derive(Default)]
    struct Ledger {
        pairs: BTreeMap<(u32, u32), [u8; 16]>,
        streams: BTreeSet<[u8; 16]>,
    }

    impl Ledger {
        fn seal(&mut self, keys: &mut SendKeys, clock: Option<Instant>, peer: &PskDecryptor) {
            let mut stream = [0u8; 16];
            let Ok((nonce, seq)) = keys.seal(&mut stream, clock, peer) else {
                assert!(keys.must_rekey(), "a refusal other than must-rekey");
                return;
            };
            assert_ne!(nonce.get(), 0);
            assert!(
                self.pairs
                    .insert((nonce.get(), seq.get()), stream)
                    .is_none(),
                "(nonce {:#x}, seq {}) sealed twice",
                nonce.get(),
                seq.get()
            );
            assert!(self.streams.insert(stream), "a key stream repeated");
        }
    }

    /// The send invariant under random calls and a generator that fails
    /// most of the time: many wraps per run, every rotation path, and never
    /// the same (nonce, sequence number) or key stream twice.
    #[test]
    fn no_key_and_counter_is_ever_used_twice() {
        let mut wraps = 0;
        let mut refusals = 0;
        for seed in 1..=40u64 {
            let mut rng = Rng(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15));
            let peer = peer();
            let source = Flaky(Rng(seed ^ 0xABCD), Vec::new());
            let Ok(mut keys) = SendKeys::new(
                Passphrase::new(b"p"),
                PskKeyLength::Aes128,
                1 + rng.next() % 4,
                Box::new(source),
                seed.is_multiple_of(2)
                    .then(|| TunnelSeq::new(u32::MAX - rng.next() % 8)),
                &peer,
            ) else {
                continue;
            };
            let mut ledger = Ledger::default();
            let mut now = 0u64;
            for _ in 0..600 {
                now += u64::from(rng.next() % 700);
                let clock = (!rng.next().is_multiple_of(5)).then(|| at(now));
                match rng.next() % 16 {
                    0 => _ = keys.rekey(at(now), &peer),
                    1 => _ = keys.announce(at(now), &peer),
                    2 => _ = keys.renew(&peer),
                    3 => {
                        let slot = if rng.next().is_multiple_of(2) {
                            PassphraseSlot::Even
                        } else {
                            PassphraseSlot::Odd
                        };
                        _ = keys.set_passphrase(slot, Passphrase::new(&rng.next().to_be_bytes()));
                    }
                    4 => _ = keys.switch_slot(&peer),
                    5 | 6 => {
                        let near = u32::MAX - rng.next() % 4;
                        if near >= keys.next.get() {
                            keys.set_next(near);
                        }
                    }
                    _ => {
                        let before = keys.next.get();
                        ledger.seal(&mut keys, clock, &peer);
                        wraps += usize::from(keys.next.get() < before);
                        refusals += usize::from(keys.must_rekey());
                    }
                }
                assert_eq!(
                    keys.nonce().passphrase(),
                    keys.slot,
                    "§7.4: B follows the slot"
                );
            }
        }
        assert!(wraps > 100, "{wraps} wraps");
        assert!(refusals > 20, "{refusals} sends refused for a rekey");
    }

    struct Fixed(Vec<u32>);

    impl NonceSource for Fixed {
        fn random_u32(&mut self) -> u32 {
            if self.0.len() > 1 {
                self.0.remove(0)
            } else {
                self.0[0]
            }
        }
    }

    fn keys(values: &[u32], first: u32) -> SendKeys {
        SendKeys::new(
            Passphrase::new(b"p"),
            PskKeyLength::Aes128,
            2,
            Box::new(Fixed(values.to_vec())),
            Some(TunnelSeq::new(first)),
            &peer(),
        )
        .unwrap()
    }

    #[test]
    fn a_wrap_without_a_fresh_nonce_refuses_until_one_is_drawn() {
        let peer = peer();
        let mut keys = keys(&[7, 7, 7, 7, 7, 7, 7, 9], u32::MAX);
        let mut b = [0u8; 4];
        assert_eq!(
            keys.seal(&mut b, None, &peer).unwrap(),
            (Nonce::new(7), TunnelSeq::new(u32::MAX))
        );
        assert!(keys.must_rekey());
        assert!(matches!(
            keys.seal(&mut b, None, &peer),
            Err(Error::RekeyRequired)
        ));
        assert!(keys.rekey(at(0), &peer).is_err());
        assert!(keys.must_rekey());
        assert_eq!(
            keys.seal(&mut b, None, &peer).unwrap(),
            (Nonce::new(9), TunnelSeq::new(0)),
            "the generator recovered: a send draws again"
        );
        assert!(!keys.must_rekey());
        assert!(alloc::format!("{keys:?}").contains("must_rekey: false"));
    }

    #[test]
    fn the_first_sequence_number_is_drawn_when_not_given() {
        let keys = SendKeys::new(
            Passphrase::new(b"p"),
            PskKeyLength::Aes256,
            1,
            Box::new(Fixed([0x55, 0x1234_5678].to_vec())),
            None,
            &peer(),
        )
        .unwrap();
        assert_eq!(keys.nonce(), Nonce::new(0x55));
        assert_eq!(keys.next, TunnelSeq::new(0x1234_5678));
        assert_eq!(keys.key_length(), PskKeyLength::Aes256);
        assert!(keys.has_drawn(Nonce::new(0x55)) && !keys.has_drawn(Nonce::new(0x56)));
    }

    #[test]
    fn an_announcement_is_used_only_once_its_second_has_passed() {
        let peer = peer();
        let mut keys = keys(&[1, 2, 3, 4, 5], 0);
        let announced = keys.announce(at(1000), &peer).unwrap();
        assert_eq!(keys.announce(at(1500), &peer).unwrap(), announced);
        assert!(keys.rekey(at(1999), &peer).is_err());
        assert_eq!(keys.nonce(), Nonce::new(1));
        keys.set_next(u32::MAX);
        keys.seal(&mut [0u8; 4], Some(at(1999)), &peer).unwrap();
        assert_eq!(
            keys.nonce(),
            Nonce::new(3),
            "too young at the wrap: a fresh draw"
        );
        let announced = keys.announce(at(3000), &peer).unwrap();
        keys.set_next(u32::MAX);
        keys.seal(&mut [0u8; 4], Some(at(4000)), &peer).unwrap();
        assert_eq!(keys.nonce(), announced, "a second old at the wrap");
        let announced = keys.announce(at(5000), &peer).unwrap();
        keys.set_next(u32::MAX);
        keys.seal(&mut [0u8; 4], None, &peer).unwrap();
        assert_ne!(
            keys.nonce(),
            announced,
            "no clock: not known to be old enough"
        );
    }
}
