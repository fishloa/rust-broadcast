//! Pre-Shared Key payload encryption: VSF TR-06-2:2024 §7.2 (the nonce and
//! the IV), §7.3 (the key: PBKDF2 per RFC 8018 §5.2 with HMAC-SHA-256, 1 024
//! iterations, the GRE Key as salt; AES-CTR per RFC 3686 §2.1), §7.4
//! (odd/even passphrases), §7.6 (the Future Nonce Announcement) and Annex B
//! (the key-derivation example the tests check).
//!
//! The whole GRE payload is encrypted; the header stays in the clear. The
//! counter block is the 32-bit GRE Sequence Number followed by twelve zero
//! bytes (Figure 10), so the key stream of a packet is a function of the
//! passphrase, the nonce and the sequence number alone. The TR-06-2:2020
//! arrangement (`RV = 000`, the sequence number as the low word) is insecure
//! and refused.
//!
//! # What PSK protects, and what it cannot
//!
//! §7 is encryption without authentication. The note closing §7.3 says so:
//! the algorithm "does not provide origin authentication" and "is
//! susceptible to replay and data injection attacks". AES-CTR is also
//! malleable: flipping a ciphertext bit flips the same plaintext bit. So
//! every decrypted packet is input an attacker may have chosen, and nothing
//! in this crate can change that:
//!
//! - whoever sits on the path can drop, delay, reorder, corrupt or repeat
//!   packets;
//! - whoever can read the traffic and send to the receiver can replay
//!   recorded packets and alter known plaintext, so can inject data, forge a
//!   Disconnect (the `D` bit of a recorded keep-alive, §5.6.5) or keep a
//!   dead tunnel looking alive, all without the passphrase;
//! - a replay of traffic recorded under an earlier nonce is, to the
//!   receiver, a sender holding the passphrase: it can bring an idle server
//!   up, have its recorded keep-alives reported once three of its packets
//!   arrive with none of the peer's between them (a Disconnect is honoured
//!   only under the adopted key, so only one recorded under the nonce the
//!   peer is using now closes the tunnel), and while it lasts it competes
//!   with the peer's next nonce for the one key on trial, which delays that nonce's
//!   adoption and, when the derivation budget is also spent, the
//!   decryption of its packets;
//! - a flood of packets or announcements under fresh nonces, which needs
//!   neither the passphrase nor sight of the traffic, spends the derivation
//!   budget: the first packets under a nonce the peer has not used before
//!   (at first contact, or after a rotation) are refused until one of them
//!   finds the budget open, sooner the higher the peer's packet rate is
//!   beside the flood's. The nonce in use is never affected;
//! - the same blind flood is also a guess at a verified payload: under 3 in
//!   2^32 for each unit of the budget, so on the Server preset (8 a
//!   second) about one forged packet in six years of flooding. One such
//!   packet injects a datagram of noise, and on an endpoint with no key
//!   adopted it adopts the attacker's key: the tunnel comes up, and
//!   unverified payloads under that key are then processed;
//! - announcements are sent in the clear (§7.6, Figure 13), so anyone can
//!   send one: two spoofed announcements displace the key prepared for the
//!   peer's, whose rotation then costs a derivation like an unannounced
//!   one, and an announcement reported by the endpoint may not be the
//!   peer's;
//! - a spoofed legacy keep-alive under a fresh nonce (accepted one time in
//!   eight) can displace a legacy-encapsulation peer's not-yet-verified
//!   key, delaying its start; blocking it would let a planted key lock the
//!   peer out;
//! - two endpoints, or two runs of one endpoint, that share a passphrase and
//!   draw the same 31 random nonce bits share a key (§7.2 gives the nonce 32
//!   bits; §7.4 takes one). A random first sequence number shortens the
//!   overlap; nothing removes it.
//!
//! What the two halves of this module do guarantee:
//!
//! - **Sending** (`SendKeys`, behind
//!   [`Tunnel`](super::endpoint::Tunnel)): one endpoint never encrypts two
//!   packets under the same key and counter block (§7.2: "the same IV + Key
//!   combination is never reused"). The key and the sequence counter are one
//!   value: the key is dropped in the step that wraps the counter, and only
//!   a nonce the endpoint has never drawn before puts a key back. Without
//!   one the endpoint refuses every send, keep-alives included
//!   ([`Error::RekeyRequired`]).
//! - **Receiving** ([`PskDecryptor`]): a party without the passphrase cannot
//!   change which keys are held, bring a tunnel up or down, or keep it
//!   alive, except by a wrong key decrypting to a recognised message. Every
//!   attempt at that costs a unit of the derivation budget, so there are at
//!   most `max_derivations + 1` attempts a window, each passing with
//!   probability under 3 in 2^32. And the key the peer is using is never
//!   evicted while the peer uses it. See [`PskDecryptor`] for the rules.
//!
//! Key schedules, passphrases and the SHA-256 states of the key derivation
//! are wiped when dropped and never printed. The `hmac` and `pbkdf2` crates
//! do not wipe their own short-lived working blocks.

mod receive;
mod send;

use alloc::vec::Vec;
use core::time::Duration;

use aes::cipher::{InnerIvInit, KeyInit, StreamCipher};
use aes::{Aes128, Aes256};
use broadcast_core::Profile;
use broadcast_core::error::InvalidField;
use ctr::{Ctr128BE, CtrCore};
use sha2::Sha256;
use zeroize::Zeroizing;

use super::gre::{
    AES_128_KEY_BYTES, AES_256_KEY_BYTES, GreHeader, Nonce, PassphraseSlot, PskKeyLength,
    RistVersion, TunnelSeq,
};
use crate::error::{Error, Result};

pub use receive::{KeyStanding, Opened, PROVEN_PACKETS, PskDecryptor, PskRefusal};
pub(crate) use send::SendKeys;

/// Shortest time between a Future Nonce Announcement and the nonce's use
/// (§7.6: "no less than one second").
pub const ANNOUNCE_LEAD: Duration = Duration::from_secs(1);

/// Embedded: 2 key derivations per window for each kind of nonce change,
/// enough for one rotation. A derivation costs about 0.2 ms of CPU.
const MAX_DERIVATIONS_EMBEDDED: u32 = 2;
/// Device: 4 key derivations per window.
const MAX_DERIVATIONS_DEVICE: u32 = 4;
/// Server: 8 key derivations per window.
const MAX_DERIVATIONS_SERVER: u32 = 8;
/// Headend: 16 key derivations per window.
const MAX_DERIVATIONS_HEADEND: u32 = 16;
/// The derivation window on every profile: §7.6's one second between an
/// announcement and its use, the fastest legitimate rotation pace.
const DERIVATION_WINDOW: Duration = ANNOUNCE_LEAD;
/// Values drawn for one new nonce on every profile before the draw fails.
/// A working generator gives a zero or an already used 31-bit value about
/// once in 2^31 draws for each nonce in use, so a second draw all but
/// always succeeds; eight failures in a row mean a broken generator. A
/// count, not a memory size.
const NONCE_DRAWS: u32 = 8;

/// How much key-derivation work received packets may cause (§7.3's note:
/// a receiver may limit how often it processes a nonce change), and how
/// often a new nonce is drawn again.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct PskLimits {
    /// Derivations allowed per window for packets under a nonce not held,
    /// and as many again, counted apart, for Future Nonce Announcements;
    /// over it the packet or announcement is discarded. At least 1.
    pub max_derivations: u32,
    /// The window; not zero.
    pub window: Duration,
    /// Values drawn from the `NonceSource` for one new nonce before the draw
    /// fails (a zero, a value used before or the peer's is drawn again). At
    /// least 1.
    pub nonce_draws: u32,
}

impl PskLimits {
    /// The preset of `profile`.
    #[must_use]
    pub const fn for_profile(profile: Profile) -> Self {
        Self {
            max_derivations: profile.select(
                MAX_DERIVATIONS_EMBEDDED,
                MAX_DERIVATIONS_DEVICE,
                MAX_DERIVATIONS_SERVER,
                MAX_DERIVATIONS_HEADEND,
            ),
            window: DERIVATION_WINDOW,
            nonce_draws: NONCE_DRAWS,
        }
    }

    /// These limits with another derivation count.
    #[must_use]
    pub const fn with_max_derivations(mut self, max: u32) -> Self {
        self.max_derivations = max;
        self
    }

    /// These limits with another window.
    #[must_use]
    pub const fn with_window(mut self, window: Duration) -> Self {
        self.window = window;
        self
    }

    /// These limits with another number of draws.
    #[must_use]
    pub const fn with_nonce_draws(mut self, draws: u32) -> Self {
        self.nonce_draws = draws;
        self
    }

    pub(crate) fn check(&self) -> Result<()> {
        let refuse = |field, reason| Err(InvalidField::new(field, reason).into());
        if self.max_derivations == 0 {
            return refuse("max_derivations", "must be at least 1");
        }
        if self.window.is_zero() {
            return refuse("window", "must not be zero");
        }
        if self.nonce_draws == 0 {
            return refuse("nonce_draws", "must be at least 1");
        }
        Ok(())
    }
}

/// Where a PSK endpoint draws its nonces, and its first sequence number: a
/// cryptographically secure random generator of the caller's (§7.2: "a
/// random, non-zero nonce").
pub trait NonceSource {
    /// A fresh random 32-bit value.
    fn random_u32(&mut self) -> u32;
}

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

#[cfg(test)]
mod tests {
    use super::*;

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
}
