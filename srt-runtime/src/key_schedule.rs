//! Key derivation: the one function every seed-derived value of this crate comes from.
//!
//! `draft-sharabayko-srt-01` §6.2.1 asks for a fresh `Salt = PRNG(128)` and `SEK = PRNG(KLen)` per
//! connection (`private/specs-verified/rules/srt-crypto.md`), and reusing a pair repeats the AES-CTR
//! keystream (§6.2.2). This crate's sans-IO core reads no randomness, so it never takes a Salt or
//! an SEK from the caller either. A reusable [`crate::handshake_sm::CryptoConfig`] carries a
//! secret [`KeySeed`]; each connection's Salt and SEK are [`derive`]d from that seed and a
//! [`ConnectionNonce`] the connection consumes, inside the handshake engine that puts them on the
//! wire. The same function derives a link's refreshed keys (§6.1.6, from its refresh seed, the
//! link's own initial Salt and SEK, and a draw counter) and a [`crate::CallerLink`]'s Socket ID,
//! ISN, refresh seed and nonce.
//!
//! A refresh seed is a plain value too, and a host may build several links from the same one;
//! each link's draw counter starts at zero. The link's initial Salt and SEK, which the initiating
//! side derived from the connection's own [`ConnectionNonce`] (or the initiating peer drew), are
//! mixed into every refreshed key, so two links of one refresh seed never draw the same key.
//!
//! # Why a random nonce, not a counter
//!
//! A configuration is a plain value: it is cloned into every connection, and a host that keeps its
//! seed in a file rebuilds it on every start. A counter kept in the configuration would restart in
//! each clone and on each start, so two connections would derive the same keys. A 128-bit nonce
//! drawn from the OS for each connection (as the `tokio` adapter does) needs no shared state:
//! two connections collide with probability `2^-128`, about `n^2 / 2^129` over `n` connections
//! of one seed. A sans-IO host either draws its nonce the same way or, like [`crate::CallerLink`],
//! derives it from its own seed and a connection number it never reuses.

use alloc::vec::Vec;
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;
use zeroize::{Zeroize, Zeroizing};

use crate::crypto::SALT_LEN;
use crate::error::{Error, Result};
use crate::handshake_sm::ConnectionNonce;
use crate::packet::EncryptionField;

/// Width of one derived value: a SHA-256 digest.
pub const DERIVED_LEN: usize = 32;

/// Fewest bytes of secret entropy a seed may hold: a shorter seed would let the publicly
/// derived values be enumerated.
pub const MIN_SEED_LEN: usize = 16;

/// SEK length of AES-128 (FIPS 197).
const AES_128_SEK_LEN: usize = 16;
/// SEK length of AES-192 (FIPS 197).
const AES_192_SEK_LEN: usize = 24;
/// SEK length of AES-256 (FIPS 197).
const AES_256_SEK_LEN: usize = 32;

const LABEL_CONNECTION_SALT: &[u8] = b"srt-salt";
const LABEL_CONNECTION_SEK: &[u8] = b"srt-sek";
#[cfg(feature = "link")]
const LABEL_REFRESH_SALT: &[u8] = b"srt-refresh-salt";
#[cfg(feature = "link")]
const LABEL_REFRESH_SEK: &[u8] = b"srt-refresh-sek";
#[cfg(feature = "link")]
const LABEL_REFRESH_LINK: &[u8] = b"srt-refresh-link";

/// What one link mixes into every refreshed key: derived from its initial Salt and SEK, the
/// per-connection secret the handshake settled. Wiped when dropped.
#[cfg(feature = "link")]
pub(crate) type LinkRefreshId = Zeroizing<[u8; DERIVED_LEN]>;

/// The [`LinkRefreshId`] of a link whose handshake settled `initial_salt` and `initial_sek`.
#[cfg(feature = "link")]
pub(crate) fn link_refresh_id(
    initial_salt: Option<&[u8; SALT_LEN]>,
    initial_sek: Option<&[u8]>,
) -> LinkRefreshId {
    Zeroizing::new(derive(
        initial_sek.unwrap_or_default(),
        LABEL_REFRESH_LINK,
        initial_salt.map_or(&[][..], |salt| &salt[..]),
    ))
}

/// The refreshed Salt and `key_len`-byte SEK a link draws for its `draw`th refresh, from the
/// refresh `seed` and the link's own `link` id.
#[cfg(feature = "link")]
pub(crate) fn refresh_keys(
    seed: &[u8],
    link: &LinkRefreshId,
    draw: u64,
    key_len: usize,
) -> StreamKeys {
    let mut input = Zeroizing::new([0u8; DERIVED_LEN + core::mem::size_of::<u64>()]);
    input[..DERIVED_LEN].copy_from_slice(&link[..]);
    input[DERIVED_LEN..].copy_from_slice(&draw.to_be_bytes());
    stream_keys(seed, KeyPurpose::Refresh, &input[..], key_len)
}

/// The value `seed` derives under `label` for `input`: `SHA-256(seed || label || input)`.
/// Nothing it returns is a secret by itself; the seed is.
pub(crate) fn derive(seed: &[u8], label: &[u8], input: &[u8]) -> [u8; DERIVED_LEN] {
    let mut hash = Sha256::new();
    hash.update(seed);
    hash.update(label);
    hash.update(input);
    hash.finalize().into()
}

/// The SEK length an advertised cipher takes, or `None` for no cipher.
pub(crate) fn sek_len(field: EncryptionField) -> Option<usize> {
    match field {
        EncryptionField::Aes128 => Some(AES_128_SEK_LEN),
        EncryptionField::Aes192 => Some(AES_192_SEK_LEN),
        EncryptionField::Aes256 => Some(AES_256_SEK_LEN),
        EncryptionField::NoEncryption | EncryptionField::Reserved(_) => None,
    }
}

/// What a Salt/SEK pair is derived for; each purpose has its own labels, so the two never meet.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum KeyPurpose {
    /// The initial key a handshake sends (§6.1.5).
    Connection,
    /// A refreshed key a link announces (§6.1.6).
    #[cfg(feature = "link")]
    Refresh,
}

/// A derived Salt and plaintext SEK. Built only by [`stream_keys`]; wiped when dropped.
pub(crate) struct StreamKeys {
    pub(crate) salt: [u8; SALT_LEN],
    pub(crate) sek: Zeroizing<Vec<u8>>,
}

impl Drop for StreamKeys {
    fn drop(&mut self) {
        self.salt.zeroize();
    }
}

impl core::fmt::Debug for StreamKeys {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("StreamKeys")
            .field("salt", &format_args!("<redacted, {} bytes>", SALT_LEN))
            .field("sek", &format_args!("<redacted, {} bytes>", self.sek.len()))
            .finish()
    }
}

/// The Salt and `key_len`-byte SEK `seed` derives for `purpose` and `input`. `key_len` is at
/// most [`DERIVED_LEN`]; a longer request is cut to it.
pub(crate) fn stream_keys(
    seed: &[u8],
    purpose: KeyPurpose,
    input: &[u8],
    key_len: usize,
) -> StreamKeys {
    let (salt_label, sek_label) = match purpose {
        KeyPurpose::Connection => (LABEL_CONNECTION_SALT, LABEL_CONNECTION_SEK),
        #[cfg(feature = "link")]
        KeyPurpose::Refresh => (LABEL_REFRESH_SALT, LABEL_REFRESH_SEK),
    };
    let mut salt_digest = Zeroizing::new(derive(seed, salt_label, input));
    let mut salt = [0u8; SALT_LEN];
    salt.copy_from_slice(&salt_digest[..SALT_LEN]);
    salt_digest.zeroize();
    let sek_digest = Zeroizing::new(derive(seed, sek_label, input));
    let sek = Zeroizing::new(sek_digest[..key_len.min(DERIVED_LEN)].to_vec());
    StreamKeys { salt, sek }
}

/// The keys one connection sends, derived from the configuration's seed and the connection's
/// nonce for the advertised cipher; `None` without a cipher.
pub(crate) fn connection_keys(
    seed: &KeySeed,
    field: EncryptionField,
    nonce: &ConnectionNonce,
) -> Option<StreamKeys> {
    let key_len = sek_len(field)?;
    Some(stream_keys(
        &seed.0,
        KeyPurpose::Connection,
        nonce.as_bytes(),
        key_len,
    ))
}

/// Secret entropy every connection's Salt and SEK are derived from. It is not key material:
/// reusing one seed across any number of connections is its purpose, because each connection
/// mixes in its own [`ConnectionNonce`].
///
/// [`core::fmt::Debug`] prints only the length, [`PartialEq`] is constant-time, and the bytes
/// are wiped when dropped.
#[derive(Clone)]
pub struct KeySeed(Zeroizing<Vec<u8>>);

impl KeySeed {
    /// A seed of the caller's secret `bytes`, drawn from a CSPRNG or kept secret like a key.
    ///
    /// # Errors
    /// [`Error::SeedTooShort`] when `bytes` holds fewer than [`MIN_SEED_LEN`] bytes.
    pub fn new(bytes: Vec<u8>) -> Result<Self> {
        let bytes = Zeroizing::new(bytes);
        if bytes.len() < MIN_SEED_LEN {
            return Err(Error::SeedTooShort {
                len: bytes.len(),
                min: MIN_SEED_LEN,
            });
        }
        Ok(Self(bytes))
    }
}

impl core::fmt::Debug for KeySeed {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        write!(f, "KeySeed(<redacted, {} bytes>)", self.0.len())
    }
}

impl PartialEq for KeySeed {
    /// Constant-time in the contents (the length is not secret).
    fn eq(&self, other: &Self) -> bool {
        bool::from(self.0.as_slice().ct_eq(other.0.as_slice()))
    }
}

impl Eq for KeySeed {}

impl zeroize::ZeroizeOnDrop for KeySeed {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_short_seed_is_refused_with_its_length() {
        let error = KeySeed::new(alloc::vec![7; MIN_SEED_LEN - 1]).unwrap_err();
        assert!(matches!(
            error,
            Error::SeedTooShort { len, min } if len == MIN_SEED_LEN - 1 && min == MIN_SEED_LEN
        ));
        assert!(KeySeed::new(alloc::vec![7; MIN_SEED_LEN]).is_ok());
    }

    #[test]
    fn every_nonce_derives_its_own_salt_and_sek() {
        let seed = KeySeed::new(alloc::vec![9; DERIVED_LEN]).unwrap();
        let a = connection_keys(
            &seed,
            EncryptionField::Aes256,
            &ConnectionNonce::new([1; 16]),
        )
        .unwrap();
        let b = connection_keys(
            &seed,
            EncryptionField::Aes256,
            &ConnectionNonce::new([2; 16]),
        )
        .unwrap();
        assert_ne!(a.salt, b.salt);
        assert_ne!(a.sek.as_slice(), b.sek.as_slice());
        assert_eq!(a.sek.len(), AES_256_SEK_LEN);
    }

    #[test]
    #[cfg(feature = "link")]
    fn connection_and_refresh_keys_never_meet() {
        let connection = stream_keys(b"0123456789abcdef", KeyPurpose::Connection, b"x", 16);
        let refresh = stream_keys(b"0123456789abcdef", KeyPurpose::Refresh, b"x", 16);
        assert_ne!(connection.salt, refresh.salt);
        assert_ne!(connection.sek.as_slice(), refresh.sek.as_slice());
    }

    #[test]
    fn no_cipher_derives_no_keys() {
        let seed = KeySeed::new(alloc::vec![9; DERIVED_LEN]).unwrap();
        let nonce = ConnectionNonce::new([1; 16]);
        assert!(connection_keys(&seed, EncryptionField::NoEncryption, &nonce).is_none());
    }
}
