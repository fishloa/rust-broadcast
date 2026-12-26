//! The encryption settings of an SRT endpoint.

use broadcast_client::srt::{SrtEncryption, SrtKeyLength};
use serde::Deserialize;
use srt_runtime::HandshakeConfig;
use srt_runtime::handshake_sm::{CryptoConfig, KeySeed};
use srt_runtime::packet::EncryptionField;

/// The passphrase lengths libsrt takes (`SRTO_PASSPHRASE`), in bytes.
const PASSPHRASE_BYTES: std::ops::RangeInclusive<usize> = 10..=79;

const HIDDEN: &str = "***";

/// `pbkeylen` of AES-128, which is also what libsrt uses when none is set.
const AES_128_KEY_BYTES: u8 = 16;
/// `pbkeylen` of AES-192.
const AES_192_KEY_BYTES: u8 = 24;
/// `pbkeylen` of AES-256.
const AES_256_KEY_BYTES: u8 = 32;

/// The encryption of an SRT endpoint (`draft-sharabayko-srt-01` §6), flattened
/// into [`InputSpec::Srt`](super::InputSpec::Srt) and
/// [`OutputKind::SrtPush`](crate::output::OutputKind::SrtPush). With a
/// passphrase the endpoint takes no peer that does not encrypt with the same
/// one; without a passphrase it takes no peer that encrypts.
#[derive(Clone, Default, Deserialize, serde::Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
#[non_exhaustive]
pub struct SrtEncryptionSpec {
    /// The secret both ends are configured with, 10 to 79 bytes. `null` is
    /// refused rather than read as "no encryption". Serialized as `***`, which
    /// is too short to be taken for a passphrase again: the admin API answers
    /// with a route's outputs.
    #[serde(
        default,
        deserialize_with = "present",
        serialize_with = "hidden",
        skip_serializing_if = "Option::is_none"
    )]
    pub passphrase: Option<String>,
    /// The AES key length in bytes: 16 (the default), 24 or 32. The caller of
    /// a connection chooses its key; a listener proposes this length to it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pbkeylen: Option<u8>,
}

fn present<'de, D: serde::Deserializer<'de>>(json: D) -> Result<Option<String>, D::Error> {
    Option::<String>::deserialize(json)?
        .map(Some)
        .ok_or_else(|| {
            serde::de::Error::custom(
                "`passphrase` is null: write the passphrase, or leave the key out for an \
                 unencrypted link",
            )
        })
}

fn hidden<S: serde::Serializer>(_: &Option<String>, json: S) -> Result<S::Ok, S::Error> {
    json.serialize_str(HIDDEN)
}

/// Never shows the passphrase.
impl std::fmt::Debug for SrtEncryptionSpec {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SrtEncryptionSpec")
            .field("passphrase", &self.passphrase.as_ref().map(|_| HIDDEN))
            .field("pbkeylen", &self.pbkeylen)
            .finish()
    }
}

/// Which key of an [`SrtEncryptionSpec`] an error is about.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SrtEncryptionKey {
    Passphrase,
    Pbkeylen,
}

impl SrtEncryptionSpec {
    /// Encrypt with `passphrase` (10 to 79 bytes) and AES-128.
    #[must_use]
    pub fn with_passphrase(mut self, passphrase: impl Into<String>) -> Self {
        self.passphrase = Some(passphrase.into());
        self
    }

    /// Set the AES key length in bytes: 16, 24 or 32.
    #[must_use]
    pub fn with_pbkeylen(mut self, pbkeylen: u8) -> Self {
        self.pbkeylen = Some(pbkeylen);
        self
    }

    pub(crate) fn is_on(&self) -> bool {
        self.passphrase.is_some()
    }

    /// The passphrase and key length, `None` for a clear endpoint, or the key
    /// that cannot be used and why.
    pub(crate) fn resolve(
        &self,
    ) -> Result<Option<(&str, SrtKeyLength)>, (SrtEncryptionKey, &'static str)> {
        let length = match self.pbkeylen {
            None | Some(AES_128_KEY_BYTES) => SrtKeyLength::Aes128,
            Some(AES_192_KEY_BYTES) => SrtKeyLength::Aes192,
            Some(AES_256_KEY_BYTES) => SrtKeyLength::Aes256,
            Some(_) => return Err((SrtEncryptionKey::Pbkeylen, "must be 16, 24 or 32")),
        };
        match &self.passphrase {
            Some(passphrase) if PASSPHRASE_BYTES.contains(&passphrase.len()) => {
                Ok(Some((passphrase, length)))
            }
            Some(_) => Err((
                SrtEncryptionKey::Passphrase,
                "must be 10 to 79 bytes long, as SRT requires",
            )),
            None if self.pbkeylen.is_some() => Err((
                SrtEncryptionKey::Pbkeylen,
                "encrypts nothing without a passphrase",
            )),
            None => Ok(None),
        }
    }

    /// `handshake` with this encryption, its keys from fresh randomness.
    pub(crate) fn apply(&self, handshake: HandshakeConfig) -> srt_runtime::Result<HandshakeConfig> {
        let resolved = self.resolve().map_err(|(key, rule)| match key {
            SrtEncryptionKey::Passphrase => srt_runtime::Error::invalid_config("passphrase", rule),
            SrtEncryptionKey::Pbkeylen => srt_runtime::Error::invalid_config("pbkeylen", rule),
        })?;
        let Some((passphrase, length)) = resolved else {
            return Ok(handshake);
        };
        let field = match length {
            SrtKeyLength::Aes192 => EncryptionField::Aes192,
            SrtKeyLength::Aes256 => EncryptionField::Aes256,
            _ => EncryptionField::Aes128,
        };
        let seed = KeySeed::new(crate::secure_random::entropy_seed().to_vec())?;
        let crypto = CryptoConfig::new(passphrase.as_bytes().to_vec(), seed)?;
        Ok(handshake
            .with_encryption_field(field)
            .with_crypto(Some(crypto)))
    }

    /// This encryption for a client session.
    pub(crate) fn client(&self) -> Result<Option<SrtEncryption>, (SrtEncryptionKey, &'static str)> {
        Ok(self
            .resolve()?
            .map(|(passphrase, length)| SrtEncryption::new(passphrase, length)))
    }
}
