//! The receiving side of PSK (VSF TR-06-2:2024 §7.2, §7.3, §7.4, §7.6): the
//! keys a receiver holds and the rules by which a received packet may
//! change them.

use alloc::vec::Vec;

use broadcast_core::error::InvalidField;
use broadcast_core::stage::Instant;

use super::{Passphrase, Passphrases, PskHeaderError, PskKey, PskLimits, psk_words};
use crate::error::{Error, Result};
use crate::tunnel::endpoint::KEEP_ALIVE_INTERVAL_MAX;
use crate::tunnel::gre::{GrePacket, Nonce, PassphraseSlot, ProtocolType, PskKeyLength};
use crate::tunnel::keep_alive::MacAddress;
use crate::tunnel::payload::{TunnelPayload, VsfPacket};

/// Verified packets in a row, with none verified by the adopted key in
/// between, that prove a key on trial: the fewest keep-alives a client
/// sends back to back at startup (§5.6.2: "a minimum of 3"). A proven
/// key's control messages are honoured, and it is adopted in place of the
/// adopted key once that one has been quiet long enough.
pub const PROVEN_PACKETS: u32 = 3;
/// Verified packets that adopt a key when none is adopted: §5.6.2 has a
/// server send "as soon as it receives the first message" and answer with
/// one, so the first verified packet is the peer.
const FIRST_PACKETS: u32 = 1;
/// Keys held ahead for announced nonces: one for the peer's announcement
/// and one more, so that a single spoofed announcement, before or after it,
/// does not displace it.
const ANNOUNCED_KEYS: usize = 2;

/// How a key that decrypted a packet stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum KeyStanding {
    /// The key of a nonce the peer is taken to be using.
    Adopted,
    /// A key that has shown a holder of the passphrase behind it but is
    /// not the peer's current one: a key on trial that has verified
    /// [`PROVEN_PACKETS`] packets in a row with none verified by the
    /// adopted key in between, or the key adopted before the current one.
    Proven,
    /// A key on trial that has not.
    Trial,
}

impl KeyStanding {
    /// Label.
    #[must_use]
    pub fn name(&self) -> &'static str {
        match self {
            Self::Adopted => "adopted",
            Self::Proven => "proven",
            Self::Trial => "trial",
        }
    }
}

broadcast_core::impl_spec_display!(KeyStanding);

/// Why [`PskDecryptor`] gave no clear payload, or prepared no key.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum PskRefusal {
    /// The GRE header cannot carry a PSK packet (§7.1, §7.2).
    Header(PskHeaderError),
    /// A nonce not held, over the [`PskLimits`] derivation budget.
    DerivationBudget,
    /// The payload decrypted to nothing that shows the sender holds the
    /// passphrase, under a key not adopted.
    Unverified,
    /// A Future Nonce Announcement before any key is adopted.
    NoAdoptedKey,
}

impl PskRefusal {
    /// Label.
    #[must_use]
    pub fn name(&self) -> &'static str {
        match self {
            Self::Header(e) => e.name(),
            Self::DerivationBudget => "derivation budget",
            Self::Unverified => "unverified",
            Self::NoAdoptedKey => "no adopted key",
        }
    }
}

broadcast_core::impl_spec_display!(PskRefusal);

impl From<PskRefusal> for Error {
    fn from(e: PskRefusal) -> Self {
        Error::InvalidField(InvalidField::new("psk_packet", e.name()))
    }
}

/// A decrypted payload and what the receiver makes of it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Opened {
    clear: Vec<u8>,
    standing: KeyStanding,
    verified: bool,
}

impl Opened {
    /// The clear payload.
    #[must_use]
    pub fn clear(&self) -> &[u8] {
        &self.clear
    }

    /// The clear payload, owned.
    #[must_use]
    pub fn into_clear(self) -> Vec<u8> {
        self.clear
    }

    /// How the key that decrypted it stands.
    #[must_use]
    pub const fn standing(&self) -> KeyStanding {
        self.standing
    }

    /// Whether the payload itself shows the sender holds the passphrase
    /// (see [`PskDecryptor`]). Always true under a key on trial; under an
    /// adopted key, or the one adopted before it, a payload with no such
    /// redundancy is returned with `false`.
    #[must_use]
    pub const fn verified(&self) -> bool {
        self.verified
    }
}

/// What a decrypted payload shows.
enum Reading {
    /// A message on the VSF EtherType whose VSF Packet Header names a type
    /// and subtype this edition defines; a keep-alive's MAC address.
    Recognised(Option<MacAddress>),
    /// A keep-alive in the legacy encapsulation with zero reserved bits.
    LegacyKeepAlive(MacAddress),
    /// A payload that would have been recognised under the right key and
    /// was not: anything else on the VSF EtherType, or a legacy keep-alive
    /// that does not parse or has reserved bits set.
    Failed,
    /// A payload with no redundancy to check under any key: a legacy
    /// Reduced Overhead packet, a full datagram, another EtherType.
    Unverifiable,
}

fn read(protocol: ProtocolType, clear: &[u8]) -> Reading {
    let payload = TunnelPayload::parse_for(protocol, clear);
    match (protocol, payload) {
        (_, Ok(TunnelPayload::Vsf(VsfPacket::KeepAlive(k)))) => Reading::Recognised(Some(k.mac)),
        (_, Ok(TunnelPayload::Vsf(VsfPacket::ReducedOverhead(_) | VsfPacket::FutureNonce(_)))) => {
            Reading::Recognised(None)
        }
        (_, Ok(TunnelPayload::LegacyKeepAlive(k))) if k.capabilities.reserved.get() == 0 => {
            Reading::LegacyKeepAlive(k.mac)
        }
        (ProtocolType::Vsf | ProtocolType::LegacyKeepAlive, _) => Reading::Failed,
        _ => Reading::Unverifiable,
    }
}

/// What weighing a payload under a key came to.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Weight {
    /// It shows the sender holds the passphrase.
    Verified,
    /// It could have and did not: an attempt, which costs budget on trial.
    Failed,
    /// It could not have.
    Nothing,
}

/// A nonce and the key derived from it.
#[derive(Clone)]
struct Derived {
    nonce: Nonce,
    key: PskKey,
}

impl core::fmt::Debug for Derived {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        write!(f, "{:?} ({})", self.nonce, self.key.length())
    }
}

impl Derived {
    fn is(&self, nonce: Nonce, length: PskKeyLength) -> bool {
        self.nonce == nonce && self.key.length() == length
    }
}

#[derive(Debug, Clone)]
struct Held {
    derived: Derived,
    mac: Option<MacAddress>,
    last_verified: Instant,
}

impl Held {
    fn weigh(&mut self, reading: Reading, now: Instant) -> bool {
        let verified = match reading {
            Reading::Recognised(mac) => {
                self.mac = mac.or(self.mac);
                true
            }
            Reading::LegacyKeepAlive(mac) => self.mac == Some(mac),
            Reading::Failed | Reading::Unverifiable => false,
        };
        if verified {
            self.last_verified = now;
        }
        verified
    }
}

#[derive(Debug, Clone)]
struct Trial {
    derived: Derived,
    mac: Option<MacAddress>,
    /// Verified packets so far.
    verified: u32,
    /// Verified packets since the adopted key last verified one.
    in_a_row: u32,
}

impl Trial {
    fn weigh(&mut self, reading: Reading) -> Weight {
        let weight = match reading {
            Reading::Recognised(mac) => {
                self.mac = mac.or(self.mac);
                Weight::Verified
            }
            Reading::LegacyKeepAlive(mac) if self.mac == Some(mac) => Weight::Verified,
            Reading::LegacyKeepAlive(mac) if self.mac.is_none() => {
                self.mac = Some(mac);
                Weight::Nothing
            }
            Reading::LegacyKeepAlive(mac) => {
                if self.verified == 0 {
                    self.mac = Some(mac);
                }
                Weight::Failed
            }
            Reading::Failed => Weight::Failed,
            Reading::Unverifiable => Weight::Nothing,
        };
        if weight == Weight::Verified {
            self.verified = self.verified.saturating_add(1);
            self.in_a_row = self.in_a_row.saturating_add(1);
        }
        weight
    }
}

#[derive(Debug, Clone)]
struct Ahead {
    derived: Derived,
    announced: Instant,
}

/// Derivations spent in the current window of one kind of nonce change.
#[derive(Debug, Clone, Copy)]
struct Spending {
    start: Option<Instant>,
    used: u32,
}

impl Spending {
    const fn none() -> Self {
        Self {
            start: None,
            used: 0,
        }
    }

    fn spend(&mut self, now: Instant, limits: &PskLimits) -> bool {
        let fresh = self
            .start
            .and_then(|s| s.checked_add(limits.window))
            .is_none_or(|end| now >= end);
        if fresh {
            self.start = Some(now);
            self.used = 0;
        }
        if self.used >= limits.max_derivations {
            return false;
        }
        self.used += 1;
        true
    }
}

/// The receiving side's keys and the rules that change them.
///
/// §7.3 gives a receiver no way to tell who sent a packet, so every rule
/// here rests on one test, applied after decrypting: a payload is
/// *verified* when it has redundancy a wrong key would not reproduce.
///
/// - On the VSF EtherType (§5.2, Figure 3) the VSF Packet Header must name
///   VSF Protocol Type `0x0000` and a subtype this edition defines
///   (`0x0000`, `0x8000`, `0x8001`), and the message must parse. A wrong key
///   decrypts to uniform bytes, which pass with probability under 3 in 2^32.
/// - A keep-alive in the legacy encapsulation (§5.6.3, Figure 7) has no
///   such header. It is verified when its reserved bits are zero and its
///   48-bit MAC address equals the one the same key last decrypted from a
///   keep-alive: two keep-alives agreeing by chance is one in 2^48.
/// - Nothing else is verified: a legacy Reduced Overhead packet, a full
///   datagram and an unknown EtherType have no redundancy the tunnel layer
///   can check.
///
/// The keys held are the *adopted* key (and the one before it, for packets
/// overtaken by a rotation), one key on *trial* and up to two keys derived
/// ahead from announcements (§7.6):
///
/// - A packet under a nonce not held costs one derivation from the budget
///   for unknown nonces. Its key is kept, on trial, if the packet is
///   verified; or, while no trial has a verified packet, if it is a legacy
///   keep-alive or a payload with nothing to check (a sender using only
///   the legacy encapsulations of §10 is verified by its second
///   keep-alive, and its data must not cost a derivation each until
///   then). A payload with nothing to check does not take the place of a
///   trial key that has learned a MAC address from a keep-alive. Otherwise
///   the key is dropped. Either way an unverified packet is refused. A
///   verified packet under another nonce takes the trial over.
/// - Until a trial key has verified [`PROVEN_PACKETS`] packets, every
///   packet under it that could have been verified and was not (a payload
///   on the VSF EtherType, a legacy keep-alive whose MAC address differs
///   from the one learned) costs one unit of the same budget, and when the
///   budget is spent the key is dropped. The first legacy keep-alive under
///   a key only teaches its MAC address and costs nothing. A payload
///   with nothing to check costs nothing and gains nothing: under a trial
///   key it is refused. So each attempt to pass off a payload costs
///   budget: a party without the passphrase gets at most
///   `max_derivations + 1` attempts a window, each passing with
///   probability under 3 in 2^32 (the VSF header; a legacy keep-alive's
///   MAC match is rarer), whatever it sends.
/// - With no key adopted, the first verified packet adopts its key (§5.6.2:
///   a server sends "as soon as it receives the first message").
/// - With a key adopted, a sender uses one nonce at a time (§7.2), so a
///   peer that has rotated has stopped using the adopted key. A trial key
///   is *proven* by [`PROVEN_PACKETS`] verified packets in a row with none
///   verified by the adopted key in between: its keep-alives then count,
///   but not its Disconnect (§5.6.5 lets a receiver not act on one), since
///   three copies of one recorded packet are enough to prove a key. It is
///   adopted when proven and the adopted key has verified nothing for the
///   longest keep-alive interval §5.6.2 allows (10 s; a peer still on that
///   key would have sent one). The key adopted before the current one is
///   kept for packets a rotation overtook, with the standing of a proven
///   key.
///   So a replay of an older nonce cannot displace the key of a peer that
///   is still there, and is not proven while that peer's packets keep
///   arriving between its own. The trial key decrypts throughout, so the
///   peer's data flows from the first packet after a rotation.
/// - Adopted keys never cost a derivation again and are evicted only by a
///   later adoption (the older of the two) or a passphrase change of their
///   slot (§7.4).
/// - An announcement is in the clear (Figure 13) and anyone can send one.
///   It only derives a key ahead, from its own budget, into one of two
///   places, replacing the one announced longest ago (so two spoofed
///   announcements displace the peer's, whose rotation then costs a
///   derivation like any other); it never changes which key decrypts, and
///   the key it prepared goes on trial like any other when its nonce first
///   appears.
#[derive(Debug, Clone)]
pub struct PskDecryptor {
    passphrases: Passphrases,
    limits: PskLimits,
    current: Option<Held>,
    previous: Option<Held>,
    trial: Option<Trial>,
    announced: [Option<Ahead>; ANNOUNCED_KEYS],
    unknown_spent: Spending,
    announced_spent: Spending,
    derivations: u64,
}

impl PskDecryptor {
    /// A decryptor with both passphrases set to `passphrase` (§7.4),
    /// deriving keys within `limits`.
    ///
    /// # Errors
    /// [`Error::InvalidField`] for a zero derivation count, window or draw
    /// count.
    pub fn new(passphrase: Passphrase, limits: PskLimits) -> Result<Self> {
        limits.check()?;
        Ok(Self {
            passphrases: Passphrases::new(passphrase),
            limits,
            current: None,
            previous: None,
            trial: None,
            announced: [None, None],
            unknown_spent: Spending::none(),
            announced_spent: Spending::none(),
            derivations: 0,
        })
    }

    /// Replace one passphrase (§7.4). Every key of that slot is dropped.
    pub fn set_passphrase(&mut self, slot: PassphraseSlot, passphrase: Passphrase) {
        self.passphrases.set(slot, passphrase);
        let of_slot = |d: &Derived| d.nonce.passphrase() == slot;
        for held in [&mut self.current, &mut self.previous] {
            if held.as_ref().is_some_and(|h| of_slot(&h.derived)) {
                *held = None;
            }
        }
        if self.trial.as_ref().is_some_and(|t| of_slot(&t.derived)) {
            self.trial = None;
        }
        for ahead in &mut self.announced {
            if ahead.as_ref().is_some_and(|a| of_slot(&a.derived)) {
                *ahead = None;
            }
        }
    }

    /// Key derivations run so far.
    #[must_use]
    pub const fn derivations(&self) -> u64 {
        self.derivations
    }

    /// The nonce of the adopted key.
    #[must_use]
    pub fn adopted(&self) -> Option<Nonce> {
        self.current.as_ref().map(|h| h.derived.nonce)
    }

    /// Whether a packet under `nonce` and `length` decrypts without a new
    /// derivation.
    #[must_use]
    pub fn has_key(&self, nonce: Nonce, length: PskKeyLength) -> bool {
        self.keys().any(|d| d.is(nonce, length))
    }

    /// Whether any key is held for `nonce`, at either length.
    pub(crate) fn holds(&self, nonce: Nonce) -> bool {
        self.keys().any(|d| d.nonce == nonce)
    }

    fn keys(&self) -> impl Iterator<Item = &Derived> {
        let adopted = [&self.current, &self.previous]
            .into_iter()
            .flatten()
            .map(|h| &h.derived);
        let trial = self.trial.iter().map(|t| &t.derived);
        let ahead = self.announced.iter().flatten().map(|a| &a.derived);
        adopted.chain(trial).chain(ahead)
    }

    /// End the session: nothing stays adopted. The adopted key goes back on
    /// trial, so the same peer returning under the same nonce costs no
    /// derivation but must be verified again.
    pub fn end_session(&mut self) {
        self.previous = None;
        self.announced = [None, None];
        self.trial = self.current.take().map(|h| Trial {
            derived: h.derived,
            mac: h.mac,
            verified: 0,
            in_a_row: 0,
        });
    }

    fn derive(&mut self, nonce: Nonce, length: PskKeyLength) -> Derived {
        self.derivations = self.derivations.saturating_add(1);
        let key = PskKey::derive(self.passphrases.get(nonce.passphrase()), nonce, length);
        Derived { nonce, key }
    }

    /// Derive ahead the key of an announced nonce (§7.6), at `now`. A
    /// nonce already held costs nothing.
    ///
    /// # Errors
    /// [`PskRefusal::NoAdoptedKey`] before any key is adopted, a zero
    /// nonce, or the announcement budget is spent.
    pub fn prepare(
        &mut self,
        nonce: Nonce,
        length: PskKeyLength,
        now: Instant,
    ) -> core::result::Result<(), PskRefusal> {
        if nonce.get() == 0 {
            return Err(PskRefusal::Header(PskHeaderError::ZeroNonce));
        }
        if self.current.is_none() {
            return Err(PskRefusal::NoAdoptedKey);
        }
        if let Some(ahead) = self
            .announced
            .iter_mut()
            .flatten()
            .find(|a| a.derived.is(nonce, length))
        {
            ahead.announced = now;
            return Ok(());
        }
        if self.has_key(nonce, length) {
            return Ok(());
        }
        if !self.announced_spent.spend(now, &self.limits) {
            return Err(PskRefusal::DerivationBudget);
        }
        let ahead = Ahead {
            derived: self.derive(nonce, length),
            announced: now,
        };
        let oldest = self
            .announced
            .iter_mut()
            .min_by_key(|a| a.as_ref().map(|a| a.announced));
        if let Some(place) = oldest {
            *place = Some(ahead);
        }
        Ok(())
    }

    /// Decrypt a packet received at `now`, its key length taken from its
    /// `H` bit (§7.2; only the refused `RV = 000` lacks one), and apply the
    /// rules above.
    ///
    /// # Errors
    /// A header that cannot carry a PSK packet, a nonce not held and over
    /// the budget, or a payload not verified under a key not adopted.
    pub fn open(
        &mut self,
        packet: &GrePacket<'_>,
        now: Instant,
    ) -> core::result::Result<Opened, PskRefusal> {
        let (nonce, seq) = psk_words(&packet.header).map_err(PskRefusal::Header)?;
        let length = packet.header.key_length;
        let protocol = packet.header.protocol_type;
        let mut clear = packet.body.to_vec();
        if let Some(held) = &mut self.current
            && held.derived.is(nonce, length)
        {
            held.derived.key.apply_keystream(seq, &mut clear);
            let verified = held.weigh(read(protocol, &clear), now);
            if verified && let Some(trial) = &mut self.trial {
                trial.in_a_row = 0;
            }
            return Ok(Opened {
                clear,
                standing: KeyStanding::Adopted,
                verified,
            });
        }
        if let Some(held) = &mut self.previous
            && held.derived.is(nonce, length)
        {
            held.derived.key.apply_keystream(seq, &mut clear);
            let verified = held.weigh(read(protocol, &clear), now);
            return Ok(Opened {
                clear,
                standing: KeyStanding::Proven,
                verified,
            });
        }
        if let Some(trial) = &mut self.trial
            && trial.derived.is(nonce, length)
        {
            trial.derived.key.apply_keystream(seq, &mut clear);
            let weight = trial.weigh(read(protocol, &clear));
            if weight == Weight::Failed
                && trial.verified < PROVEN_PACKETS
                && !self.unknown_spent.spend(now, &self.limits)
            {
                self.trial = None;
            }
            if weight != Weight::Verified {
                return Err(PskRefusal::Unverified);
            }
            return Ok(self.settle(clear, now));
        }
        let prepared = self
            .announced
            .iter()
            .position(|a| a.as_ref().is_some_and(|a| a.derived.is(nonce, length)));
        let ahead = prepared
            .and_then(|i| self.announced.get_mut(i))
            .and_then(Option::take);
        let (derived, announced) = match ahead {
            Some(ahead) => (ahead.derived, Some(ahead.announced)),
            None => {
                if !self.unknown_spent.spend(now, &self.limits) {
                    return Err(PskRefusal::DerivationBudget);
                }
                (self.derive(nonce, length), None)
            }
        };
        derived.key.apply_keystream(seq, &mut clear);
        let mut fresh = Trial {
            derived,
            mac: None,
            verified: 0,
            in_a_row: 0,
        };
        let weight = fresh.weigh(read(protocol, &clear));
        let verified = weight == Weight::Verified;
        let unproven = self.trial.as_ref().is_none_or(|t| t.verified == 0);
        let unlearned = self.trial.as_ref().is_none_or(|t| t.mac.is_none());
        let promising = unproven && weight == Weight::Nothing && (fresh.mac.is_some() || unlearned);
        if verified || promising {
            self.trial = Some(fresh);
        } else if let Some(announced) = announced
            && let Some(place) = prepared.and_then(|i| self.announced.get_mut(i))
        {
            *place = Some(Ahead {
                derived: fresh.derived,
                announced,
            });
        }
        if !verified {
            return Err(PskRefusal::Unverified);
        }
        Ok(self.settle(clear, now))
    }

    /// Adopt the trial key if it has earned it; report the standing of the
    /// packet it just verified.
    fn settle(&mut self, clear: Vec<u8>, now: Instant) -> Opened {
        let verified = self.trial.as_ref().map_or(0, |t| t.in_a_row);
        let needed = if self.current.is_some() {
            PROVEN_PACKETS
        } else {
            FIRST_PACKETS
        };
        let quiet = self.current.as_ref().is_none_or(|c| {
            now.saturating_duration_since(c.last_verified) >= KEEP_ALIVE_INTERVAL_MAX
        });
        let standing = match self.trial.take() {
            Some(trial) if verified >= needed && quiet => {
                self.previous = self.current.take();
                self.current = Some(Held {
                    derived: trial.derived,
                    mac: trial.mac,
                    last_verified: now,
                });
                KeyStanding::Adopted
            }
            other => {
                self.trial = other;
                if verified >= PROVEN_PACKETS {
                    KeyStanding::Proven
                } else {
                    KeyStanding::Trial
                }
            }
        };
        Opened {
            clear,
            standing,
            verified: true,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tunnel::gre::{GreHeader, RistVersion, TunnelSeq};
    use crate::tunnel::keep_alive::{Capabilities, KeepAlive};
    use crate::tunnel::payload::{FutureNonce, ReducedOverhead};
    use broadcast_core::{Parse, Profile, Serialize};
    use core::time::Duration;

    const PASS: &[u8] = b"p";

    fn at(ms: u64) -> Instant {
        Instant::from_millis(ms)
    }

    fn limits() -> PskLimits {
        PskLimits::for_profile(Profile::Server)
    }

    fn rx() -> PskDecryptor {
        PskDecryptor::new(Passphrase::new(PASS), limits()).unwrap()
    }

    fn wire(
        rv: RistVersion,
        protocol: ProtocolType,
        pass: &[u8],
        nonce: u32,
        seq: u32,
        length: PskKeyLength,
        clear: &[u8],
    ) -> Vec<u8> {
        let mut body = clear.to_vec();
        if nonce != 0 {
            PskKey::derive(&Passphrase::new(pass), Nonce::new(nonce), length)
                .apply_keystream(TunnelSeq::new(seq), &mut body);
        }
        let mut w = GreHeader::new(protocol, rv)
            .with_sequence(TunnelSeq::new(seq))
            .with_nonce(Nonce::new(nonce), length)
            .try_to_bytes()
            .unwrap();
        w.extend_from_slice(&body);
        w
    }

    fn data(pass: &[u8], nonce: u32, seq: u32, payload: &[u8]) -> Vec<u8> {
        let clear = VsfPacket::ReducedOverhead(ReducedOverhead {
            source_port: 1,
            destination_port: 2,
            payload,
        })
        .try_to_bytes()
        .unwrap();
        wire(
            RistVersion::Tr2022,
            ProtocolType::Vsf,
            pass,
            nonce,
            seq,
            PskKeyLength::Aes128,
            &clear,
        )
    }

    fn legacy_keep_alive(nonce: u32, seq: u32, mac: [u8; 6]) -> Vec<u8> {
        let clear = KeepAlive {
            mac: MacAddress::new(mac),
            capabilities: Capabilities::default(),
            json: "",
        }
        .try_to_bytes()
        .unwrap();
        wire(
            RistVersion::Tr2021,
            ProtocolType::LegacyKeepAlive,
            PASS,
            nonce,
            seq,
            PskKeyLength::Aes128,
            &clear,
        )
    }

    fn open(rx: &mut PskDecryptor, w: &[u8], ms: u64) -> core::result::Result<Opened, PskRefusal> {
        rx.open(&GrePacket::parse(w).unwrap(), at(ms))
    }

    /// Adopt `nonce` as the first key of an empty decryptor.
    fn adopt(rx: &mut PskDecryptor, nonce: u32, ms: u64) {
        let o = open(rx, &data(PASS, nonce, 0, b"x"), ms).unwrap();
        assert_eq!(o.standing(), KeyStanding::Adopted);
        assert_eq!(rx.adopted(), Some(Nonce::new(nonce)));
    }

    #[test]
    fn decrypt_inverts_the_key_stream_at_either_length() {
        for length in [PskKeyLength::Aes128, PskKeyLength::Aes256] {
            let clear = VsfPacket::ReducedOverhead(ReducedOverhead {
                source_port: 7,
                destination_port: 8,
                payload: &[7u8; 40],
            })
            .try_to_bytes()
            .unwrap();
            let w = wire(
                RistVersion::Tr2021,
                ProtocolType::Vsf,
                PASS,
                0x1234,
                9,
                length,
                &clear,
            );
            assert_ne!(&w[w.len() - 40..], [7u8; 40]);
            let opened = open(&mut rx(), &w, 0).unwrap();
            assert_eq!(opened.clear(), clear);
            assert_eq!(opened.standing(), KeyStanding::Adopted);
            assert!(opened.verified());
            assert_eq!(opened.into_clear(), clear);
        }
    }

    #[test]
    fn unusable_headers_are_refused_by_kind_without_a_derivation() {
        let mut rx = rx();
        let v2020 = wire(
            RistVersion::Tr2020,
            ProtocolType::Vsf,
            PASS,
            3,
            9,
            PskKeyLength::Aes128,
            &[0; 4],
        );
        assert_eq!(
            open(&mut rx, &v2020, 0),
            Err(PskRefusal::Header(PskHeaderError::InsecureIvLayout))
        );
        let zero = wire(
            RistVersion::Tr2022,
            ProtocolType::Vsf,
            PASS,
            0,
            9,
            PskKeyLength::Aes128,
            &[0; 4],
        );
        let refusal = open(&mut rx, &zero, 0).unwrap_err();
        assert_eq!(refusal, PskRefusal::Header(PskHeaderError::ZeroNonce));
        assert_eq!(refusal.name(), "zero nonce");
        assert!(matches!(Error::from(refusal), Error::InvalidField(_)));
        assert_eq!(rx.derivations(), 0);
        assert_eq!(alloc::format!("{}", PskRefusal::Unverified), "unverified");
        assert_eq!(PskRefusal::DerivationBudget.name(), "derivation budget");
        assert_eq!(PskRefusal::NoAdoptedKey.name(), "no adopted key");
        assert_eq!(alloc::format!("{}", KeyStanding::Adopted), "adopted");
        assert_eq!(KeyStanding::Proven.name(), "proven");
        assert_eq!(KeyStanding::Trial.name(), "trial");
    }

    #[test]
    fn zero_limits_are_refused() {
        let p = || Passphrase::new(PASS);
        assert!(PskDecryptor::new(p(), limits().with_max_derivations(0)).is_err());
        assert!(PskDecryptor::new(p(), limits().with_window(Duration::ZERO)).is_err());
        assert!(PskDecryptor::new(p(), limits().with_nonce_draws(0)).is_err());
    }

    #[test]
    fn the_first_verified_packet_adopts_when_no_key_is_adopted() {
        let mut rx = rx();
        assert_eq!(
            open(&mut rx, &data(b"wrong", 0x10, 0, b"x"), 0),
            Err(PskRefusal::Unverified)
        );
        assert_eq!(rx.adopted(), None);
        let o = open(&mut rx, &data(PASS, 0x10, 1, b"x"), 0).unwrap();
        assert_eq!(o.standing(), KeyStanding::Adopted);
        assert_eq!(rx.derivations(), 2);
        assert!(rx.has_key(Nonce::new(0x10), PskKeyLength::Aes128));
        assert!(!rx.has_key(Nonce::new(0x10), PskKeyLength::Aes256));
    }

    #[test]
    fn unverified_packets_under_a_trial_key_cost_budget_until_it_is_dropped() {
        let mut rx =
            PskDecryptor::new(Passphrase::new(PASS), limits().with_max_derivations(4)).unwrap();
        adopt(&mut rx, 0x10, 0);
        open(&mut rx, &data(PASS, 0x20, 0, b"x"), 5000).unwrap();
        let junk = |seq| {
            wire(
                RistVersion::Tr2022,
                ProtocolType::Vsf,
                b"wrong",
                0x20,
                seq,
                PskKeyLength::Aes128,
                &[0; 8],
            )
        };
        for seq in 1..=3 {
            assert_eq!(open(&mut rx, &junk(seq), 5000), Err(PskRefusal::Unverified));
            assert!(rx.holds(Nonce::new(0x20)), "paid for: {seq}");
        }
        assert_eq!(open(&mut rx, &junk(4), 5000), Err(PskRefusal::Unverified));
        assert!(!rx.holds(Nonce::new(0x20)), "the budget is spent");
        assert_eq!(
            open(&mut rx, &junk(5), 5000),
            Err(PskRefusal::DerivationBudget),
            "no further attempt this window"
        );
        assert_eq!(rx.derivations(), 2);
        for seq in 0..PROVEN_PACKETS {
            open(&mut rx, &data(PASS, 0x30, seq, b"x"), 7000).unwrap();
        }
        for seq in 10..100 {
            assert_eq!(
                open(
                    &mut rx,
                    &wire(
                        RistVersion::Tr2022,
                        ProtocolType::Vsf,
                        b"wrong",
                        0x30,
                        seq,
                        PskKeyLength::Aes128,
                        &[0; 8]
                    ),
                    7000
                ),
                Err(PskRefusal::Unverified)
            );
        }
        assert!(rx.holds(Nonce::new(0x30)), "a proven key is not charged");
    }

    #[test]
    fn a_wrong_key_changes_nothing_and_its_key_is_dropped() {
        let mut rx = rx();
        adopt(&mut rx, 0x10, 0);
        for i in 0..4u32 {
            assert_eq!(
                open(&mut rx, &data(b"wrong", 0x500 + i, i, b"x"), 20_000),
                Err(PskRefusal::Unverified)
            );
            assert!(!rx.holds(Nonce::new(0x500 + i)));
        }
        assert_eq!(rx.adopted(), Some(Nonce::new(0x10)));
        assert_eq!(rx.derivations(), 5);
    }

    #[test]
    fn the_unknown_budget_is_per_window_and_spares_held_keys() {
        let mut rx =
            PskDecryptor::new(Passphrase::new(PASS), limits().with_max_derivations(2)).unwrap();
        adopt(&mut rx, 0x10, 0);
        assert_eq!(
            open(&mut rx, &data(b"wrong", 0x20, 0, b"x"), 0),
            Err(PskRefusal::Unverified)
        );
        assert_eq!(
            open(&mut rx, &data(b"wrong", 0x21, 0, b"x"), 999),
            Err(PskRefusal::DerivationBudget)
        );
        assert!(open(&mut rx, &data(PASS, 0x10, 9, b"x"), 999).is_ok());
        assert_eq!(
            open(&mut rx, &data(b"wrong", 0x21, 0, b"x"), 1000),
            Err(PskRefusal::Unverified),
            "a new window"
        );
        assert_eq!(rx.derivations(), 3);
    }

    #[test]
    fn a_rotation_decrypts_at_once_and_is_adopted_when_the_old_key_is_quiet() {
        let mut rx = rx();
        adopt(&mut rx, 0x10, 0);
        for seq in 0..10 {
            let o = open(&mut rx, &data(PASS, 0x20, seq, b"new"), 100).unwrap();
            let expected = if seq + 1 < PROVEN_PACKETS {
                KeyStanding::Trial
            } else {
                KeyStanding::Proven
            };
            assert_eq!(o.standing(), expected, "the old key spoke at 0");
        }
        let o = open(&mut rx, &data(PASS, 0x10, 50, b"late"), 200).unwrap();
        assert_eq!(o.standing(), KeyStanding::Adopted);
        for seq in 20..22 {
            let o = open(&mut rx, &data(PASS, 0x20, seq, b"new"), 5000).unwrap();
            assert_eq!(o.standing(), KeyStanding::Trial, "the old key spoke again");
        }
        let o = open(&mut rx, &data(PASS, 0x20, 11, b"new"), 10_100).unwrap();
        assert_eq!(o.standing(), KeyStanding::Proven, "9.9 s after the old key");
        let o = open(&mut rx, &data(PASS, 0x20, 12, b"new"), 10_200).unwrap();
        assert_eq!(o.standing(), KeyStanding::Adopted);
        assert_eq!(rx.adopted(), Some(Nonce::new(0x20)));
        let o = open(&mut rx, &data(PASS, 0x10, 51, b"straggler"), 10_300).unwrap();
        assert_eq!(o.standing(), KeyStanding::Proven, "the key before");
        assert_eq!(rx.derivations(), 2);
    }

    #[test]
    fn a_replayed_older_nonce_never_displaces_a_key_still_in_use() {
        let mut rx = rx();
        adopt(&mut rx, 0x10, 0);
        for round in 0..100u64 {
            let ms = 1000 * (round + 1);
            for seq in 0..5 {
                let o = open(&mut rx, &data(PASS, 0x666, seq, b"replay"), ms).unwrap();
                assert_ne!(o.standing(), KeyStanding::Adopted);
            }
            open(&mut rx, &data(PASS, 0x777, 0, b"replay"), ms + 1).unwrap();
            let o = open(&mut rx, &data(PASS, 0x10, round as u32 + 9, b"x"), ms + 500).unwrap();
            assert_eq!(o.standing(), KeyStanding::Adopted);
        }
        assert_eq!(rx.adopted(), Some(Nonce::new(0x10)));
    }

    #[test]
    fn a_verified_packet_under_another_nonce_takes_over_the_trial() {
        let mut rx = rx();
        adopt(&mut rx, 0x10, 0);
        open(&mut rx, &data(PASS, 0x30, 0, b"x"), 0).unwrap();
        open(&mut rx, &data(PASS, 0x31, 0, b"x"), 0).unwrap();
        assert!(!rx.holds(Nonce::new(0x30)));
        assert!(rx.holds(Nonce::new(0x31)));
    }

    #[test]
    fn legacy_keep_alives_are_verified_by_their_mac_address() {
        let mut rx = rx();
        let mac = [2, 0, 0, 0, 0, 9];
        assert_eq!(
            open(&mut rx, &legacy_keep_alive(0x40, 0, mac), 0),
            Err(PskRefusal::Unverified),
            "the first only records its address"
        );
        assert!(rx.holds(Nonce::new(0x40)));
        let o = open(&mut rx, &legacy_keep_alive(0x40, 1, mac), 0).unwrap();
        assert_eq!(o.standing(), KeyStanding::Adopted, "the second agrees");
        assert_eq!(
            open(&mut rx, &legacy_keep_alive(0x40, 4, [9; 6]), 0).map(|o| o.verified()),
            Ok(false),
            "another address under the adopted key"
        );
        assert_eq!(rx.derivations(), 1);
    }

    #[test]
    fn an_unverified_first_legacy_keep_alive_does_not_displace_a_verified_trial() {
        let mut rx = rx();
        adopt(&mut rx, 0x10, 0);
        open(&mut rx, &data(PASS, 0x50, 0, b"x"), 0).unwrap();
        let _ = open(&mut rx, &legacy_keep_alive(0x51, 0, [1; 6]), 0);
        assert!(rx.holds(Nonce::new(0x50)));
        assert!(!rx.holds(Nonce::new(0x51)));
    }

    #[test]
    fn a_payload_with_nothing_to_check_costs_nothing_and_is_refused_on_trial() {
        let mut rx =
            PskDecryptor::new(Passphrase::new(PASS), limits().with_max_derivations(2)).unwrap();
        let legacy_data = |seq| {
            wire(
                RistVersion::Tr2021,
                ProtocolType::LegacyReducedOverhead,
                PASS,
                0x90,
                seq,
                PskKeyLength::Aes128,
                &[0, 1, 0, 2, 9, 9],
            )
        };
        for seq in 0..500 {
            assert_eq!(
                open(&mut rx, &legacy_data(seq), 0),
                Err(PskRefusal::Unverified)
            );
        }
        assert_eq!(rx.derivations(), 1, "the key waits for a keep-alive");
        let mac = [2, 0, 0, 0, 0, 9];
        let _ = open(&mut rx, &legacy_keep_alive(0x90, 500, mac), 0);
        let o = open(&mut rx, &legacy_keep_alive(0x90, 501, mac), 0).unwrap();
        assert_eq!(o.standing(), KeyStanding::Adopted);
        let o = open(&mut rx, &legacy_data(502), 0).unwrap();
        assert!(!o.verified(), "delivered on the adopted key's standing");
        assert_eq!(rx.derivations(), 1);
    }

    #[test]
    fn the_b_bit_selects_the_odd_passphrase() {
        let mut rx = rx();
        rx.set_passphrase(PassphraseSlot::Odd, Passphrase::new(b"new"));
        let w = data(b"new", 0x8000_0001, 9, b"odd");
        assert!(open(&mut rx, &w, 0).is_ok());
        rx.set_passphrase(PassphraseSlot::Odd, Passphrase::new(b"newer"));
        assert!(!rx.has_key(Nonce::new(0x8000_0001), PskKeyLength::Aes128));
        assert_eq!(open(&mut rx, &w, 0), Err(PskRefusal::Unverified));
    }

    #[test]
    fn a_passphrase_change_drops_every_key_of_its_slot() {
        let mut rx = rx();
        adopt(&mut rx, 0x10, 0);
        rx.prepare(Nonce::new(0x11), PskKeyLength::Aes128, at(0))
            .unwrap();
        open(&mut rx, &data(PASS, 0x12, 0, b"x"), 0).unwrap();
        rx.set_passphrase(PassphraseSlot::Odd, Passphrase::new(b"other"));
        assert!(rx.holds(Nonce::new(0x10)) && rx.holds(Nonce::new(0x11)));
        rx.set_passphrase(PassphraseSlot::Even, Passphrase::new(b"other"));
        for n in [0x10, 0x11, 0x12] {
            assert!(!rx.holds(Nonce::new(n)));
        }
        assert_eq!(rx.adopted(), None);
    }

    #[test]
    fn announcements_prepare_keys_from_their_own_budget() {
        let mut rx =
            PskDecryptor::new(Passphrase::new(PASS), limits().with_max_derivations(2)).unwrap();
        let aes = PskKeyLength::Aes128;
        assert_eq!(
            rx.prepare(Nonce::new(0x60), aes, at(0)),
            Err(PskRefusal::NoAdoptedKey)
        );
        adopt(&mut rx, 0x10, 0);
        assert_eq!(
            rx.prepare(Nonce::new(0), aes, at(0)),
            Err(PskRefusal::Header(PskHeaderError::ZeroNonce))
        );
        rx.prepare(Nonce::new(0x10), aes, at(0)).unwrap();
        assert_eq!(rx.derivations(), 1, "a nonce already held costs nothing");
        rx.prepare(Nonce::new(0x60), aes, at(10)).unwrap();
        rx.prepare(Nonce::new(0x61), aes, at(20)).unwrap();
        rx.prepare(Nonce::new(0x60), aes, at(30)).unwrap();
        assert_eq!(rx.derivations(), 3, "announced again: no derivation");
        assert_eq!(
            rx.prepare(Nonce::new(0x62), aes, at(40)),
            Err(PskRefusal::DerivationBudget)
        );
        assert_eq!(
            open(&mut rx, &data(b"wrong", 0x70, 0, b"x"), 40),
            Err(PskRefusal::Unverified),
            "the budget for unknown nonces is its own"
        );
        rx.prepare(Nonce::new(0x62), aes, at(1010)).unwrap();
        assert!(!rx.holds(Nonce::new(0x61)), "the one announced longest ago");
        assert!(rx.holds(Nonce::new(0x60)) && rx.holds(Nonce::new(0x62)));
        let before = rx.derivations();
        let o = open(&mut rx, &data(PASS, 0x60, 0, b"x"), 2000).unwrap();
        assert_eq!(o.standing(), KeyStanding::Trial, "prepared, not trusted");
        assert_eq!(rx.derivations(), before, "the prepared key was used");
        let fake = wire(
            RistVersion::Tr2022,
            ProtocolType::Vsf,
            b"wrong",
            0x62,
            0,
            aes,
            &[0; 8],
        );
        assert_eq!(open(&mut rx, &fake, 2000), Err(PskRefusal::Unverified));
        assert!(rx.holds(Nonce::new(0x62)), "a prepared key survives junk");
        assert_eq!(rx.derivations(), before);
    }

    #[test]
    fn ending_the_session_puts_the_adopted_key_back_on_trial() {
        let mut rx = rx();
        adopt(&mut rx, 0x10, 0);
        rx.prepare(Nonce::new(0x60), PskKeyLength::Aes128, at(0))
            .unwrap();
        rx.end_session();
        assert_eq!(rx.adopted(), None);
        assert!(!rx.holds(Nonce::new(0x60)));
        assert!(rx.holds(Nonce::new(0x10)), "kept, on trial");
        adopt(&mut rx, 0x10, 0);
        assert_eq!(rx.derivations(), 2, "verified again at no derivation");
    }

    #[test]
    fn an_encrypted_future_nonce_is_a_recognised_message() {
        let clear = VsfPacket::FutureNonce(FutureNonce {
            nonce: Nonce::new(5),
        })
        .try_to_bytes()
        .unwrap();
        let w = wire(
            RistVersion::Tr2022,
            ProtocolType::Vsf,
            PASS,
            0x80,
            1,
            PskKeyLength::Aes128,
            &clear,
        );
        assert!(open(&mut rx(), &w, 0).unwrap().verified());
    }
}
