//! Content-key decryption with the caller-supplied document and MAC keys
//! (§6.1.1–6.1.2, §9.4).
//!
//! Both keys are unwrapped by the caller (normally from the RSA-OAEP-encrypted
//! `DeliveryData/DocumentKey` and `MACMethod/Key` with the recipient's private
//! key); this crate has no RSA dependency. [`DeliveryKeys`] carries those
//! already-unwrapped secrets and deliberately redacts them in `Debug`.
//! HMAC-SHA512 over each encrypted content key's `CipherValue` is verified
//! before AES-256-CBC decryption. Documents with no delivery data and only
//! `PlainValue` keys are returned unchanged.

use aes::cipher::block_padding::Pkcs7;
use aes::cipher::{BlockDecryptMut, KeyIvInit};
use hmac::{Hmac, Mac};
use sha2::Sha512;

use subtle::ConstantTimeEq;

use crate::error::Error;
use crate::model::{CpixDocument, DecryptedKey, KeyBytes, MacMethod};

type Aes256CbcDec = cbc::Decryptor<aes::Aes256>;

const IV_LEN: usize = 16;
pub const DOCUMENT_KEY_LEN: usize = 32;
const AES_BLOCK_LEN: usize = 16;
const AES256_CBC: &str = "http://www.w3.org/2001/04/xmlenc#aes256-cbc";
const RSA_OAEP_MGF1P: &str = "http://www.w3.org/2001/04/xmlenc#rsa-oaep-mgf1p";
const HMAC_SHA512: &str = "http://www.w3.org/2001/04/xmldsig-more#hmac-sha512";

/// Caller-unwrapped key material for one CPIX recipient.
///
/// `document_key` is the 256-bit AES key recovered from `DocumentKey`, and
/// `mac_key` is the HMAC key recovered from `MACMethod/Key` or `MACKey`.
/// Neither value is ever printed by `Debug`.
#[non_exhaustive]
pub struct DeliveryKeys {
    document_key: [u8; DOCUMENT_KEY_LEN],
    mac_key: Vec<u8>,
}

impl DeliveryKeys {
    /// Combine an unwrapped document key and MAC key.
    #[must_use]
    pub fn new(document_key: [u8; DOCUMENT_KEY_LEN], mac_key: Vec<u8>) -> Self {
        Self {
            document_key,
            mac_key,
        }
    }

    /// The unwrapped 256-bit document key.
    #[must_use]
    pub fn document_key(&self) -> &[u8; DOCUMENT_KEY_LEN] {
        &self.document_key
    }

    /// The unwrapped MAC key.
    #[must_use]
    pub fn mac_key(&self) -> &[u8] {
        &self.mac_key
    }
}

impl std::fmt::Debug for DeliveryKeys {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("DeliveryKeys(<redacted>)")
    }
}

fn reject(field: &'static str, algorithm: &str, expected: &str) -> Result<(), Error> {
    if algorithm == expected {
        Ok(())
    } else {
        Err(Error::InvalidField {
            field,
            detail: crate::error::FieldDetail::UnknownToken,
        })
    }
}

fn decrypt_iv_prefixed(key: &[u8; DOCUMENT_KEY_LEN], blob: &[u8]) -> Option<Vec<u8>> {
    if blob.len() <= IV_LEN || !(blob.len() - IV_LEN).is_multiple_of(AES_BLOCK_LEN) {
        return None;
    }
    let (iv, body) = blob.split_at(IV_LEN);
    let iv: &[u8; IV_LEN] = iv.try_into().ok()?;
    let mut buf = body.to_vec();
    let len = Aes256CbcDec::new(key.into(), iv.into())
        .decrypt_padded_mut::<Pkcs7>(&mut buf)
        .ok()?
        .len();
    buf.truncate(len);
    Some(buf)
}

/// Decrypt all content keys available to one recipient.
///
/// `keys` holds the caller-unwrapped document and MAC keys. `MACMethod@Algorithm`
/// must name HMAC-SHA512, and `DocumentKey@Algorithm`, when present, must name
/// RSA-OAEP-MGF1P or be absent (the spec default; see
/// `private/specs-verified/dash/cpix/cpix-2.3-dashif.md` §9.4 and
/// `private/specs-verified/dash/cpix/cpix-2.3-key-data-structure.md`
/// `DeliveryData`). Clear `PlainValue` keys are returned unchanged.
///
/// # Errors
/// [`Error::MissingRecipient`], [`Error::MissingField`], [`Error::MacMismatch`]
/// naming the key whose MAC failed, [`Error::Decryption`], or a typed field
/// error for malformed key material or an unsupported algorithm.
pub fn decrypt_content_key(
    doc: &CpixDocument,
    recipient_index: usize,
    keys: &DeliveryKeys,
) -> Result<Vec<DecryptedKey>, Error> {
    let Some(recipient) = doc.delivery_data().get(recipient_index) else {
        if doc.delivery_data().is_empty()
            && doc
                .content_keys()
                .iter()
                .all(|k| matches!(k.data.secret, Some(crate::model::SecretValue::Plain { .. })))
        {
            return doc
                .content_keys()
                .iter()
                .map(|k| match &k.data.secret {
                    Some(crate::model::SecretValue::Plain { value }) => {
                        Ok(DecryptedKey::new(k.kid, value.clone()))
                    }
                    _ => Err(Error::MissingRecipient {
                        index: recipient_index,
                    }),
                })
                .collect();
        }
        return Err(Error::MissingRecipient {
            index: recipient_index,
        });
    };
    let method = recipient.mac_method.as_ref().ok_or(Error::MissingField {
        index: recipient_index,
        field: "MACMethod",
    })?;
    let algorithm = match method {
        MacMethod::EncryptedKey { algorithm, .. } | MacMethod::KeyReference { algorithm, .. } => {
            algorithm.as_str()
        }
    };
    reject("MACMethod/Algorithm", algorithm, HMAC_SHA512)?;
    // The RSA wrapping algorithm lives in the nested
    // `Data/Secret/EncryptedValue/EncryptionMethod@Algorithm`, not in
    // `DocumentKey@Algorithm` (which names the unwrapped symmetric cipher in
    // the vectors). §9.4's default wrapping is RSA-OAEP-MGF1P; an absent URI
    // means that default. Never silently fall back to AES-CBC here.
    let wrapping = recipient.document_key.algorithm.as_str();
    if !wrapping.is_empty() {
        reject("DocumentKey wrapping algorithm", wrapping, RSA_OAEP_MGF1P)?;
    }

    let mut out = Vec::new();
    for key in doc.content_keys() {
        let secret = key.data.secret.as_ref().ok_or(Error::MissingField {
            index: recipient_index,
            field: "ContentKey/Data/Secret",
        })?;
        match secret {
            crate::model::SecretValue::Plain { value } => {
                out.push(DecryptedKey::new(key.kid, value.clone()));
            }
            crate::model::SecretValue::Encrypted {
                encrypted,
                value_mac,
            } => {
                let mac = value_mac.as_ref().ok_or(Error::MissingField {
                    index: recipient_index,
                    field: "ValueMAC",
                })?;
                let mut hmac = Hmac::<Sha512>::new_from_slice(keys.mac_key()).map_err(|_| {
                    Error::MissingField {
                        index: recipient_index,
                        field: "MAC key length",
                    }
                })?;
                hmac.update(&encrypted.cipher_value);
                if !bool::from(hmac.finalize().into_bytes().ct_eq(mac.as_slice())) {
                    return Err(Error::MacMismatch { kid: key.kid });
                }
                reject("EncryptedValue/Algorithm", &encrypted.algorithm, AES256_CBC)?;
                let plain = decrypt_iv_prefixed(keys.document_key(), &encrypted.cipher_value)
                    .ok_or(Error::Decryption { kid: key.kid })?;
                let value =
                    KeyBytes::new(&plain).map_err(|_| Error::Decryption { kid: key.kid })?;
                out.push(DecryptedKey::new(key.kid, value));
            }
        }
    }
    Ok(out)
}

/// Return the clear and decrypted content keys for one recipient.
///
/// This is an alias of [`decrypt_content_key`] for callers that prefer a name
/// describing the result rather than the operation.
pub fn all_content_keys(
    doc: &CpixDocument,
    recipient_index: usize,
    keys: &DeliveryKeys,
) -> Result<Vec<DecryptedKey>, Error> {
    decrypt_content_key(doc, recipient_index, keys)
}
