//! Pre-Shared Key payload encryption: VSF TR-06-2:2024 §7.2 (the nonce and
//! the IV), §7.3 (the key: PBKDF2 per RFC 8018 §5.2 with HMAC-SHA-256, 1 024
//! iterations, the GRE Key as salt; AES-CTR per RFC 3686 §2.1), §7.4
//! (odd/even passphrases) and Annex B (the key-derivation example the tests
//! check).
//!
//! The whole GRE payload is encrypted; the header stays in the clear. The
//! counter block is the 32-bit GRE Sequence Number followed by twelve zero
//! bytes (Figure 10), so the key stream of a packet is a function of the
//! passphrase, the nonce and the sequence number alone: §7.2 requires the
//! nonce to be random and non-zero and renewed so that "the same IV + Key
//! combination is never reused". The sending side that enforces this is
//! [`super::endpoint::Tunnel`]; this module holds the key and the receiving
//! side's key cache. The TR-06-2:2020 arrangement (`RV = 000`, the sequence
//! number as the low word) is insecure and refused.
//!
//! Key schedules and passphrases are wiped when dropped and never printed.

use alloc::vec::Vec;

use aes::cipher::{InnerIvInit, KeyInit, StreamCipher};
use aes::{Aes128, Aes256};
use broadcast_core::error::InvalidField;
use ctr::{Ctr128BE, CtrCore};
use sha2::Sha256;
use zeroize::Zeroizing;

use super::gre::{
    AES_128_KEY_BYTES, AES_256_KEY_BYTES, GreHeader, GrePacket, Nonce, PassphraseSlot,
    PskKeyLength, RistVersion, TunnelSeq,
};
use crate::error::{Error, Result};

/// PBKDF2 iteration count (§7.3: "shall default to … 1,024 iterations").
pub const PBKDF2_ITERATIONS: u32 = 1024;

const IV_LEN: usize = 16;

/// A passphrase: an octet string of any length (§7.3, RFC 8018 §5.2).
#[derive(Clone)]
pub struct Passphrase(Zeroizing<Vec<u8>>);

impl Passphrase {
    /// The passphrase with these octets.
    #[must_use]
    pub fn new(octets: &[u8]) -> Self {
        Self(Zeroizing::new(octets.to_vec()))
    }
}

impl core::fmt::Debug for Passphrase {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str("Passphrase(..)")
    }
}

/// The even and odd passphrases of §7.4; both the same unless a change is
/// under way.
#[derive(Clone, Debug)]
pub struct Passphrases {
    even: Passphrase,
    odd: Passphrase,
}

impl Passphrases {
    /// Both slots set to `passphrase` (§7.4: "initialize both passphrases to
    /// the same value").
    #[must_use]
    pub fn new(passphrase: Passphrase) -> Self {
        Self {
            even: passphrase.clone(),
            odd: passphrase,
        }
    }

    /// The passphrase of `slot`.
    #[must_use]
    pub fn get(&self, slot: PassphraseSlot) -> &Passphrase {
        match slot {
            PassphraseSlot::Even => &self.even,
            PassphraseSlot::Odd => &self.odd,
        }
    }

    /// Replace the passphrase of `slot`.
    pub fn set(&mut self, slot: PassphraseSlot, passphrase: Passphrase) {
        match slot {
            PassphraseSlot::Even => self.even = passphrase,
            PassphraseSlot::Odd => self.odd = passphrase,
        }
    }
}

fn derive_bytes(
    passphrase: &Passphrase,
    nonce: Nonce,
    length: PskKeyLength,
) -> Zeroizing<[u8; AES_256_KEY_BYTES]> {
    let mut bytes = Zeroizing::new([0u8; AES_256_KEY_BYTES]);
    pbkdf2::pbkdf2_hmac::<Sha256>(
        &passphrase.0,
        &nonce.salt(),
        PBKDF2_ITERATIONS,
        &mut bytes[..length.key_bytes()],
    );
    bytes
}

#[derive(Clone)]
enum Schedule {
    Aes128(Aes128),
    Aes256(Aes256),
}

/// An expanded AES key derived from a passphrase and a nonce.
#[derive(Clone)]
pub struct PskKey(Schedule);

impl core::fmt::Debug for PskKey {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        write!(f, "PskKey({}, ..)", self.length())
    }
}

impl PskKey {
    /// The key §7.3 derives: PBKDF2-HMAC-SHA-256 of `passphrase` salted with
    /// the nonce's four bytes, [`PBKDF2_ITERATIONS`] rounds.
    #[must_use]
    pub fn derive(passphrase: &Passphrase, nonce: Nonce, length: PskKeyLength) -> Self {
        let bytes = derive_bytes(passphrase, nonce, length);
        Self(match length {
            PskKeyLength::Aes128 => {
                let mut key = Zeroizing::new([0u8; AES_128_KEY_BYTES]);
                key.copy_from_slice(&bytes[..AES_128_KEY_BYTES]);
                Schedule::Aes128(Aes128::new(&(*key).into()))
            }
            PskKeyLength::Aes256 => Schedule::Aes256(Aes256::new(&(*bytes).into())),
        })
    }

    /// The key length.
    #[must_use]
    pub const fn length(&self) -> PskKeyLength {
        match self.0 {
            Schedule::Aes128(_) => PskKeyLength::Aes128,
            Schedule::Aes256(_) => PskKeyLength::Aes256,
        }
    }

    /// XOR `buf` with the key stream of the packet numbered `seq`: encrypts a
    /// clear payload and decrypts an encrypted one (AES-CTR is its own
    /// inverse).
    pub fn apply_keystream(&self, seq: TunnelSeq, buf: &mut [u8]) {
        let mut iv = [0u8; IV_LEN];
        let seq = seq.get().to_be_bytes();
        iv[..seq.len()].copy_from_slice(&seq);
        match &self.0 {
            Schedule::Aes128(aes) => {
                Ctr128BE::<Aes128>::from_core(CtrCore::inner_iv_init(aes.clone(), &iv.into()))
                    .apply_keystream(buf);
            }
            Schedule::Aes256(aes) => {
                Ctr128BE::<Aes256>::from_core(CtrCore::inner_iv_init(aes.clone(), &iv.into()))
                    .apply_keystream(buf);
            }
        }
    }
}

/// Why a GRE header cannot carry a PSK packet (§7.1, §7.2).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum PskHeaderError {
    /// `RV = 000`: the insecure TR-06-2:2020 IV layout (§7.2 asks a receiver
    /// that refuses it to notify the operator).
    InsecureIvLayout,
    /// No Key/Nonce word (`K = 0`).
    MissingNonce,
    /// A zero Key: §7.2 enables PSK only on a non-zero one.
    ZeroNonce,
    /// No Sequence Number word (`S = 0`).
    MissingSequence,
}

impl PskHeaderError {
    /// Label.
    #[must_use]
    pub fn name(&self) -> &'static str {
        match self {
            Self::InsecureIvLayout => "insecure TR-06-2:2020 IV layout",
            Self::MissingNonce => "no nonce",
            Self::ZeroNonce => "zero nonce",
            Self::MissingSequence => "no sequence number",
        }
    }
}

broadcast_core::impl_spec_display!(PskHeaderError);

impl From<PskHeaderError> for Error {
    fn from(e: PskHeaderError) -> Self {
        Error::InvalidField(InvalidField::new("psk_header", e.name()))
    }
}

/// The nonce and sequence number of a PSK packet's header.
///
/// # Errors
/// What makes the header unusable for PSK.
pub fn psk_words(header: &GreHeader) -> core::result::Result<(Nonce, TunnelSeq), PskHeaderError> {
    if header.rist_version == RistVersion::Tr2020 {
        return Err(PskHeaderError::InsecureIvLayout);
    }
    let nonce = header.nonce.ok_or(PskHeaderError::MissingNonce)?;
    if nonce.get() == 0 {
        return Err(PskHeaderError::ZeroNonce);
    }
    let seq = header.sequence.ok_or(PskHeaderError::MissingSequence)?;
    Ok((nonce, seq))
}

/// The receiving side's keys: the key of the nonce in use and one key
/// derived ahead for an announced nonce (§7.6), each re-derived only when
/// the nonce changes (§7.2). Sending keys are not kept here, so receiving
/// never evicts a sending key or the other way round.
#[derive(Debug, Clone)]
pub struct PskDecryptor {
    passphrases: Passphrases,
    current: Option<(Nonce, PskKey)>,
    next: Option<(Nonce, PskKey)>,
    derivations: u64,
}

impl PskDecryptor {
    /// A decryptor with both passphrases set to `passphrase` (§7.4).
    #[must_use]
    pub fn new(passphrase: Passphrase) -> Self {
        Self {
            passphrases: Passphrases::new(passphrase),
            current: None,
            next: None,
            derivations: 0,
        }
    }

    /// Replace one passphrase (§7.4). Cached keys of that slot are dropped.
    pub fn set_passphrase(&mut self, slot: PassphraseSlot, passphrase: Passphrase) {
        self.passphrases.set(slot, passphrase);
        for cached in [&mut self.current, &mut self.next] {
            if cached.as_ref().is_some_and(|(n, _)| n.passphrase() == slot) {
                *cached = None;
            }
        }
    }

    /// Key derivations run so far.
    #[must_use]
    pub const fn derivations(&self) -> u64 {
        self.derivations
    }

    /// Whether a packet under `nonce` and `length` decrypts without a new
    /// derivation.
    #[must_use]
    pub fn has_key(&self, nonce: Nonce, length: PskKeyLength) -> bool {
        [&self.current, &self.next]
            .into_iter()
            .flatten()
            .any(|(n, k)| *n == nonce && k.length() == length)
    }

    /// Whether a prepared key is waiting for its nonce to come into use.
    #[must_use]
    pub const fn has_pending(&self) -> bool {
        self.next.is_some()
    }

    fn derive(&mut self, nonce: Nonce, length: PskKeyLength) -> PskKey {
        self.derivations = self.derivations.saturating_add(1);
        PskKey::derive(self.passphrases.get(nonce.passphrase()), nonce, length)
    }

    /// Derive ahead the key of an announced nonce (§7.6). A key already
    /// prepared and not yet used is kept: §7.6 has a sender announce no new
    /// value until the announced one is in use, so a second, different
    /// announcement is refused (`false`) rather than allowed to evict it.
    pub fn prepare(&mut self, nonce: Nonce, length: PskKeyLength) -> bool {
        if self.next.is_some() || self.has_key(nonce, length) {
            return false;
        }
        let key = self.derive(nonce, length);
        self.next = Some((nonce, key));
        true
    }

    /// The clear payload of an encrypted packet, its key length taken from
    /// its `H` bit (§7.2; only the refused `RV = 000` lacks one).
    ///
    /// # Errors
    /// A header that cannot carry a PSK packet ([`psk_words`]).
    pub fn decrypt(&mut self, packet: &GrePacket<'_>) -> Result<Vec<u8>> {
        let (nonce, seq) = psk_words(&packet.header)?;
        let length = packet.header.key_length;
        let wanted = |n: Nonce, k: &PskKey| n == nonce && k.length() == length;
        let key = match self.current.take() {
            Some((n, k)) if wanted(n, &k) => k,
            _ => match self.next.take() {
                Some((n, k)) if wanted(n, &k) => k,
                other => {
                    self.next = other;
                    self.derive(nonce, length)
                }
            },
        };
        let mut clear = packet.body.to_vec();
        self.current
            .insert((nonce, key))
            .1
            .apply_keystream(seq, &mut clear);
        Ok(clear)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tunnel::gre::ProtocolType;
    use broadcast_core::{Parse, Serialize};

    const ANNEX_B_PASSPHRASE: &[u8] = b"Reliable Internet Stream Transport";
    const ANNEX_B_NONCE: u32 = 0x5249_5354;

    fn hex(s: &str) -> Vec<u8> {
        (0..s.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap())
            .collect()
    }

    #[test]
    fn annex_b_keys() {
        let p = Passphrase::new(ANNEX_B_PASSPHRASE);
        let n = Nonce::new(ANNEX_B_NONCE);
        let k128 = derive_bytes(&p, n, PskKeyLength::Aes128);
        assert_eq!(&k128[..16], hex("1c2b0cfc90ae2638fea78c7fb2977047"));
        let k256 = derive_bytes(&p, n, PskKeyLength::Aes256);
        assert_eq!(
            &k256[..],
            hex("1c2b0cfc90ae2638fea78c7fb297704718bff7f4052743001a9b7ebb51cc9f1c")
        );
        let key = PskKey::derive(&p, n, PskKeyLength::Aes128);
        assert_eq!(alloc::format!("{key:?}"), "PskKey(AES-128, ..)");
        assert_eq!(alloc::format!("{p:?}"), "Passphrase(..)");
    }

    #[test]
    fn the_counter_block_is_the_sequence_number_then_zeros() {
        use aes::cipher::BlockCipherEncrypt;
        let p = Passphrase::new(ANNEX_B_PASSPHRASE);
        for (length, hex_key) in [
            (PskKeyLength::Aes128, "1c2b0cfc90ae2638fea78c7fb2977047"),
            (
                PskKeyLength::Aes256,
                "1c2b0cfc90ae2638fea78c7fb297704718bff7f4052743001a9b7ebb51cc9f1c",
            ),
        ] {
            let key = PskKey::derive(&p, Nonce::new(ANNEX_B_NONCE), length);
            let mut stream = [0u8; IV_LEN];
            key.apply_keystream(TunnelSeq::new(0x0102_0304), &mut stream);
            let counter: [u8; IV_LEN] = [1, 2, 3, 4, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0];
            let mut block = counter.into();
            match length {
                PskKeyLength::Aes128 => Aes128::new_from_slice(&hex(hex_key))
                    .unwrap()
                    .encrypt_block(&mut block),
                PskKeyLength::Aes256 => Aes256::new_from_slice(&hex(hex_key))
                    .unwrap()
                    .encrypt_block(&mut block),
            }
            assert_eq!(stream, <[u8; IV_LEN]>::from(block), "{length}");
        }
    }

    fn packet(rv: RistVersion, nonce: u32, length: PskKeyLength, body: &[u8]) -> Vec<u8> {
        let mut w = GreHeader::new(ProtocolType::Vsf, rv)
            .with_sequence(TunnelSeq::new(9))
            .with_nonce(Nonce::new(nonce), length)
            .try_to_bytes()
            .unwrap();
        w.extend_from_slice(body);
        w
    }

    #[test]
    fn decrypt_inverts_the_key_stream_at_either_length() {
        let pass = Passphrase::new(b"secret");
        for length in [PskKeyLength::Aes128, PskKeyLength::Aes256] {
            let mut body = [7u8; 40];
            PskKey::derive(&pass, Nonce::new(0x1234), length)
                .apply_keystream(TunnelSeq::new(9), &mut body);
            assert_ne!(body, [7u8; 40]);
            let wire = packet(RistVersion::Tr2021, 0x1234, length, &body);
            let mut rx = PskDecryptor::new(pass.clone());
            assert_eq!(
                rx.decrypt(&GrePacket::parse(&wire).unwrap()).unwrap(),
                [7u8; 40]
            );
        }
    }

    #[test]
    fn unusable_headers_are_refused_by_kind() {
        let mut rx = PskDecryptor::new(Passphrase::new(b"k"));
        let cases = [
            (
                packet(RistVersion::Tr2020, 3, PskKeyLength::Aes128, &[0; 4]),
                PskHeaderError::InsecureIvLayout,
            ),
            (
                packet(RistVersion::Tr2022, 0, PskKeyLength::Aes128, &[0; 4]),
                PskHeaderError::ZeroNonce,
            ),
        ];
        for (wire, kind) in cases {
            let p = GrePacket::parse(&wire).unwrap();
            assert_eq!(psk_words(&p.header), Err(kind));
            assert!(matches!(rx.decrypt(&p), Err(Error::InvalidField(_))));
        }
        let clear = GreHeader::new(ProtocolType::Vsf, RistVersion::Tr2022);
        assert_eq!(psk_words(&clear), Err(PskHeaderError::MissingNonce));
        let no_seq = clear.with_nonce(Nonce::new(1), PskKeyLength::Aes128);
        assert_eq!(psk_words(&no_seq), Err(PskHeaderError::MissingSequence));
        assert_eq!(rx.derivations(), 0);
        assert_eq!(
            alloc::format!("{}", PskHeaderError::ZeroNonce),
            "zero nonce"
        );
        assert_eq!(PskHeaderError::MissingNonce.name(), "no nonce");
        assert_eq!(PskHeaderError::MissingSequence.name(), "no sequence number");
    }

    #[test]
    fn the_b_bit_selects_the_odd_passphrase() {
        let mut rx = PskDecryptor::new(Passphrase::new(b"old"));
        rx.set_passphrase(PassphraseSlot::Odd, Passphrase::new(b"new"));
        let mut body = [3u8; 16];
        PskKey::derive(
            &Passphrase::new(b"new"),
            Nonce::new(0x8000_0001),
            PskKeyLength::Aes128,
        )
        .apply_keystream(TunnelSeq::new(9), &mut body);
        let wire = packet(
            RistVersion::Tr2022,
            0x8000_0001,
            PskKeyLength::Aes128,
            &body,
        );
        assert_eq!(
            rx.decrypt(&GrePacket::parse(&wire).unwrap()).unwrap(),
            [3u8; 16]
        );
        rx.set_passphrase(PassphraseSlot::Odd, Passphrase::new(b"newer"));
        assert!(!rx.has_key(Nonce::new(0x8000_0001), PskKeyLength::Aes128));
        assert_ne!(
            rx.decrypt(&GrePacket::parse(&wire).unwrap()).unwrap(),
            [3u8; 16]
        );
    }

    #[test]
    fn a_prepared_key_is_kept_until_used_and_not_evicted() {
        let mut rx = PskDecryptor::new(Passphrase::new(b"p"));
        assert!(rx.prepare(Nonce::new(42), PskKeyLength::Aes128));
        assert!(
            !rx.prepare(Nonce::new(43), PskKeyLength::Aes128),
            "a pending key is not evicted"
        );
        assert!(rx.has_pending());
        assert_eq!(rx.derivations(), 1);
        let wire = packet(RistVersion::Tr2022, 42, PskKeyLength::Aes128, &[0; 4]);
        rx.decrypt(&GrePacket::parse(&wire).unwrap()).unwrap();
        assert_eq!(rx.derivations(), 1, "the prepared key was used");
        assert!(!rx.has_pending());
        assert!(
            !rx.prepare(Nonce::new(42), PskKeyLength::Aes128),
            "already in use"
        );
        assert!(rx.prepare(Nonce::new(43), PskKeyLength::Aes128));
    }
}
