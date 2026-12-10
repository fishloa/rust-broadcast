//! Pre-Shared Key payload encryption: VSF TR-06-2:2024 §7.2 (the IV), §7.3
//! (the key: PBKDF2 per RFC 8018 §5.2 with HMAC-SHA-256, 1 024 iterations,
//! the GRE Key as salt; AES-CTR per RFC 3686 §2.1), §7.4 (odd/even
//! passphrases) and Annex B (the key-derivation example the tests check).
//!
//! The whole GRE payload is encrypted; the header stays in the clear. The
//! counter block is the 32-bit GRE Sequence Number followed by twelve zero
//! bytes (Figure 10). The TR-06-2:2020 arrangement (`RV = 000`, the sequence
//! number as the low word) is insecure and is refused with a typed error.
//!
//! Keys and passphrases are wiped when dropped and never printed.

use alloc::vec::Vec;

use aes::cipher::{KeyIvInit, StreamCipher};
use aes::{Aes128, Aes256};
use broadcast_core::error::InvalidField;
use ctr::Ctr128BE;
use hmac::Hmac;
use sha2::Sha256;
use zeroize::Zeroizing;

use super::gre::{
    AES_256_KEY_BYTES, GreHeader, GrePacket, Nonce, PassphraseSlot, PskKeyLength, RistVersion,
    TunnelSeq,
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

/// An AES key derived from a passphrase and a nonce.
#[derive(Clone)]
pub struct PskKey {
    bytes: Zeroizing<[u8; AES_256_KEY_BYTES]>,
    length: PskKeyLength,
}

impl core::fmt::Debug for PskKey {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        write!(f, "PskKey({}, ..)", self.length)
    }
}

impl PskKey {
    /// The key §7.3 derives: PBKDF2-HMAC-SHA-256 of `passphrase` salted with
    /// the nonce's four bytes, [`PBKDF2_ITERATIONS`] rounds.
    #[must_use]
    pub fn derive(passphrase: &Passphrase, nonce: Nonce, length: PskKeyLength) -> Self {
        let mut bytes = Zeroizing::new([0u8; AES_256_KEY_BYTES]);
        let out = &mut bytes[..length.key_bytes()];
        let (Ok(()) | Err(_)) =
            pbkdf2::pbkdf2::<Hmac<Sha256>>(&passphrase.0, &nonce.salt(), PBKDF2_ITERATIONS, out);
        Self { bytes, length }
    }

    /// The key length.
    #[must_use]
    pub const fn length(&self) -> PskKeyLength {
        self.length
    }

    /// Whether this key's bytes equal `expected` (for known-answer checks).
    #[must_use]
    pub fn matches(&self, expected: &[u8]) -> bool {
        use subtle::ConstantTimeEq;
        let key = &self.bytes[..self.length.key_bytes()];
        key.len() == expected.len() && bool::from(key.ct_eq(expected))
    }

    /// XOR `buf` with the key stream of the packet numbered `seq`: encrypts a
    /// clear payload and decrypts an encrypted one (AES-CTR is its own
    /// inverse).
    pub fn apply_keystream(&self, seq: TunnelSeq, buf: &mut [u8]) {
        let mut iv = [0u8; IV_LEN];
        iv[..seq.get().to_be_bytes().len()].copy_from_slice(&seq.get().to_be_bytes());
        let key = &self.bytes[..self.length.key_bytes()];
        match self.length {
            PskKeyLength::Aes128 => {
                if let Ok(mut c) = Ctr128BE::<Aes128>::new_from_slices(key, &iv) {
                    c.apply_keystream(buf);
                }
            }
            PskKeyLength::Aes256 => {
                if let Ok(mut c) = Ctr128BE::<Aes256>::new_from_slices(key, &iv) {
                    c.apply_keystream(buf);
                }
            }
        }
    }
}

/// The PSK state of one tunnel endpoint: the even and odd passphrases of
/// §7.4 (both the same unless a change is under way) and the key of the
/// nonce last seen, re-derived only when the nonce changes (§7.2), plus one
/// key derived ahead for an announced nonce (§7.6).
#[derive(Debug, Clone)]
pub struct PskCipher {
    even: Passphrase,
    odd: Passphrase,
    current: Option<(Nonce, PskKey)>,
    next: Option<(Nonce, PskKey)>,
}

impl PskCipher {
    /// A cipher with both passphrases set to `passphrase` (§7.4).
    #[must_use]
    pub fn new(passphrase: Passphrase) -> Self {
        Self {
            even: passphrase.clone(),
            odd: passphrase,
            current: None,
            next: None,
        }
    }

    /// Replace one passphrase (§7.4: load the new one into the slot not in
    /// use, before the sender switches to it). Cached keys of that slot are
    /// forgotten.
    pub fn set_passphrase(&mut self, slot: PassphraseSlot, passphrase: Passphrase) {
        match slot {
            PassphraseSlot::Even => self.even = passphrase,
            PassphraseSlot::Odd => self.odd = passphrase,
        }
        for cached in [&mut self.current, &mut self.next] {
            if cached.as_ref().is_some_and(|(n, _)| n.passphrase() == slot) {
                *cached = None;
            }
        }
    }

    fn passphrase(&self, nonce: Nonce) -> &Passphrase {
        match nonce.passphrase() {
            PassphraseSlot::Even => &self.even,
            PassphraseSlot::Odd => &self.odd,
        }
    }

    /// Derive, ahead of its use, the key of a nonce a Future Nonce
    /// Announcement named (§7.6).
    pub fn prepare(&mut self, nonce: Nonce, length: PskKeyLength) {
        let key = PskKey::derive(self.passphrase(nonce), nonce, length);
        self.next = Some((nonce, key));
    }

    fn key(&mut self, nonce: Nonce, length: PskKeyLength) -> &PskKey {
        let wanted = |n: Nonce, k: &PskKey| n == nonce && k.length() == length;
        let key = match self.current.take() {
            Some((n, k)) if wanted(n, &k) => k,
            _ => match self.next.take() {
                Some((n, k)) if wanted(n, &k) => k,
                other => {
                    self.next = other;
                    PskKey::derive(self.passphrase(nonce), nonce, length)
                }
            },
        };
        &self.current.insert((nonce, key)).1
    }

    /// The clear payload of an encrypted packet.
    ///
    /// # Errors
    /// [`Error::InvalidField`] when the header has no nonce or no sequence
    /// number, or uses the insecure TR-06-2:2020 IV (`RV = 000`).
    pub fn decrypt(&mut self, packet: &GrePacket<'_>, length: PskKeyLength) -> Result<Vec<u8>> {
        let (nonce, seq) = psk_words(&packet.header)?;
        let length = effective_length(&packet.header, length);
        let mut clear = packet.body.to_vec();
        self.key(nonce, length).apply_keystream(seq, &mut clear);
        Ok(clear)
    }

    /// Encrypt `payload` in place for the packet `header` describes.
    ///
    /// # Errors
    /// As [`decrypt`](Self::decrypt).
    pub fn encrypt(&mut self, header: &GreHeader, payload: &mut [u8]) -> Result<()> {
        let (nonce, seq) = psk_words(header)?;
        self.key(nonce, header.key_length)
            .apply_keystream(seq, payload);
        Ok(())
    }
}

fn psk_words(header: &GreHeader) -> Result<(Nonce, TunnelSeq)> {
    if header.rist_version == RistVersion::Tr2020 {
        return Err(Error::InvalidField(InvalidField::new(
            "gre_rist_version",
            "TR-06-2:2020 PSK IV layout is insecure and not supported (§7.2)",
        )));
    }
    let nonce = header.nonce.ok_or(InvalidField::new(
        "gre_key",
        "a PSK packet carries the Key/Nonce (§7.2)",
    ))?;
    let seq = header.sequence.ok_or(InvalidField::new(
        "gre_sequence",
        "a PSK packet carries the Sequence Number (§7.2)",
    ))?;
    Ok((nonce, seq))
}

/// The key length of a packet: its `H` bit from `RV = 001` on (§7.2), else
/// the length configured out of band.
fn effective_length(header: &GreHeader, configured: PskKeyLength) -> PskKeyLength {
    if header.rist_version.signals_key_length() {
        header.key_length
    } else {
        configured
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
        let k128 = PskKey::derive(&p, Nonce::new(ANNEX_B_NONCE), PskKeyLength::Aes128);
        assert!(k128.matches(&hex("1c2b0cfc90ae2638fea78c7fb2977047")));
        let k256 = PskKey::derive(&p, Nonce::new(ANNEX_B_NONCE), PskKeyLength::Aes256);
        assert!(k256.matches(&hex(
            "1c2b0cfc90ae2638fea78c7fb297704718bff7f4052743001a9b7ebb51cc9f1c"
        )));
        assert!(!k128.matches(&hex("1c2b0cfc90ae2638fea78c7fb2977048")));
        assert!(!k128.matches(&[0; 3]));
        assert_eq!(alloc::format!("{k128:?}"), "PskKey(AES-128, ..)");
        assert_eq!(alloc::format!("{p:?}"), "Passphrase(..)");
    }

    #[test]
    fn the_counter_block_is_the_sequence_number_then_zeros() {
        use aes::cipher::{BlockCipherEncrypt, KeyInit};
        let p = Passphrase::new(ANNEX_B_PASSPHRASE);
        let key = PskKey::derive(&p, Nonce::new(ANNEX_B_NONCE), PskKeyLength::Aes128);
        let mut stream = [0u8; IV_LEN];
        key.apply_keystream(TunnelSeq::new(0x0102_0304), &mut stream);
        let aes = Aes128::new_from_slice(&hex("1c2b0cfc90ae2638fea78c7fb2977047")).unwrap();
        let counter: [u8; IV_LEN] = [1, 2, 3, 4, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0];
        let mut block = counter.into();
        aes.encrypt_block(&mut block);
        assert_eq!(stream, <[u8; IV_LEN]>::from(block));
    }

    fn header(rv: RistVersion, length: PskKeyLength) -> GreHeader {
        GreHeader::new(ProtocolType::Vsf, rv)
            .with_sequence(TunnelSeq::new(9))
            .with_nonce(Nonce::new(0x0000_1234), length)
    }

    #[test]
    fn encrypt_then_decrypt_restores_the_payload() {
        for length in [PskKeyLength::Aes128, PskKeyLength::Aes256] {
            let mut tx = PskCipher::new(Passphrase::new(b"secret"));
            let mut rx = PskCipher::new(Passphrase::new(b"secret"));
            let h = header(RistVersion::Tr2022, length);
            let clear = [7u8; 40];
            let mut body = clear;
            tx.encrypt(&h, &mut body).unwrap();
            assert_ne!(body, clear);
            let mut wire = h.try_to_bytes().unwrap();
            wire.extend_from_slice(&body);
            let packet = GrePacket::parse(&wire).unwrap();
            assert_eq!(rx.decrypt(&packet, PskKeyLength::Aes128).unwrap(), clear);
        }
    }

    #[test]
    fn rv_2021_without_h_uses_its_h_bit_and_rv_2020_is_refused() {
        let mut c = PskCipher::new(Passphrase::new(b"k"));
        let h = header(RistVersion::Tr2021, PskKeyLength::Aes256);
        let mut body = [1u8; 8];
        c.encrypt(&h, &mut body).unwrap();
        let mut wire = h.try_to_bytes().unwrap();
        wire.extend_from_slice(&body);
        let p = GrePacket::parse(&wire).unwrap();
        assert_eq!(c.decrypt(&p, PskKeyLength::Aes128).unwrap(), [1u8; 8]);
        let insecure = header(RistVersion::Tr2020, PskKeyLength::Aes128);
        assert!(matches!(
            c.encrypt(&insecure, &mut body),
            Err(Error::InvalidField(_))
        ));
        let clear_header = GreHeader::new(ProtocolType::Vsf, RistVersion::Tr2022);
        assert!(matches!(
            c.encrypt(&clear_header, &mut body),
            Err(Error::InvalidField(_))
        ));
        let no_seq = GreHeader::new(ProtocolType::Vsf, RistVersion::Tr2022)
            .with_nonce(Nonce::new(1), PskKeyLength::Aes128);
        assert!(matches!(
            c.encrypt(&no_seq, &mut body),
            Err(Error::InvalidField(_))
        ));
        assert_eq!(
            effective_length(
                &header(RistVersion::Tr2020, PskKeyLength::Aes256),
                PskKeyLength::Aes128
            ),
            PskKeyLength::Aes128
        );
    }

    #[test]
    fn the_b_bit_selects_the_odd_passphrase() {
        let mut tx = PskCipher::new(Passphrase::new(b"old"));
        tx.set_passphrase(PassphraseSlot::Odd, Passphrase::new(b"new"));
        let odd = GreHeader::new(ProtocolType::Vsf, RistVersion::Tr2022)
            .with_sequence(TunnelSeq::new(1))
            .with_nonce(Nonce::new(0x8000_0001), PskKeyLength::Aes128);
        let mut body = [3u8; 16];
        tx.encrypt(&odd, &mut body).unwrap();
        let expected = {
            let mut b = [3u8; 16];
            PskKey::derive(
                &Passphrase::new(b"new"),
                Nonce::new(0x8000_0001),
                PskKeyLength::Aes128,
            )
            .apply_keystream(TunnelSeq::new(1), &mut b);
            b
        };
        assert_eq!(body, expected);
        tx.set_passphrase(PassphraseSlot::Odd, Passphrase::new(b"newer"));
        let mut again = [3u8; 16];
        tx.encrypt(&odd, &mut again).unwrap();
        assert_ne!(again, body);
    }

    #[test]
    fn a_prepared_key_is_used_when_its_nonce_arrives() {
        let mut c = PskCipher::new(Passphrase::new(b"p"));
        c.prepare(Nonce::new(42), PskKeyLength::Aes128);
        assert!(c.next.is_some());
        let h = GreHeader::new(ProtocolType::Vsf, RistVersion::Tr2022)
            .with_sequence(TunnelSeq::new(0))
            .with_nonce(Nonce::new(42), PskKeyLength::Aes128);
        let mut body = [0u8; 4];
        c.encrypt(&h, &mut body).unwrap();
        assert!(c.next.is_none());
        assert_eq!(c.current.as_ref().unwrap().0, Nonce::new(42));
    }
}
