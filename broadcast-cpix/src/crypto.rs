//! Content-key decryption with the caller-supplied document key (§6.1.1–6.1.2).
//!
//! The document key is obtained by the caller (normally by unwrapping the
//! RSA-OAEP-encrypted `DeliveryData/DocumentKey` with the recipient's private
//! key). This crate has no RSA dependency. The MAC key is likewise wrapped to
//! the recipient in the published DASH-IF vectors, so the caller supplies it
//! already unwrapped; documents that carry an AES-256-CBC MAC key under the
//! document key are read directly. HMAC-SHA512 over the encrypted content
//! key's `CipherValue` is verified before AES-256-CBC decryption is attempted.

use aes::cipher::block_padding::Pkcs7;
use aes::cipher::{BlockDecryptMut, KeyIvInit};
use hmac::{Hmac, Mac};
use sha2::Sha512;

use subtle::ConstantTimeEq;

use crate::error::Error;
use crate::model::{CpixDocument, DecryptedKey, KeyBytes, MacMethod};

type Aes256CbcDec = cbc::Decryptor<aes::Aes256>;

const IV_LEN: usize = 16;
const DOCUMENT_KEY_LEN: usize = 32;
const AES_BLOCK_LEN: usize = 16;
const AES256_CBC: &str = "http://www.w3.org/2001/04/xmlenc#aes256-cbc";
const HMAC_SHA512: &str = "http://www.w3.org/2001/04/xmldsig-more#hmac-sha512";

fn reject_unknown_cipher(field: &'static str, algorithm: &str) -> Result<(), Error> {
    if algorithm == AES256_CBC {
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
/// `mac_key` is the recipient's MAC key already unwrapped from its RSA-OAEP
/// `MACMethod/Key` (the caller owns the private key and the RSA step). Pass
/// `None` only for documents whose MAC key is AES-256-CBC encrypted under
/// `document_key`. Clear `PlainValue` keys are returned unchanged. Encrypted
/// keys are MAC-verified first, then decrypted with `document_key`.
///
/// # Errors
/// [`Error::MissingRecipient`], [`Error::MissingField`], [`Error::MacMismatch`]
/// naming the key whose MAC failed, [`Error::Decryption`], or a typed field
/// error for malformed key material.
pub fn decrypt_content_key(
    doc: &CpixDocument,
    recipient_index: usize,
    document_key: &[u8; DOCUMENT_KEY_LEN],
    mac_key: Option<&[u8]>,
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
    let resolved_mac_key = match mac_key {
        Some(key) => key.to_vec(),
        None => {
            let method = recipient.mac_method.as_ref().ok_or(Error::MissingField {
                index: recipient_index,
                field: "MACMethod",
            })?;
            let (algorithm, blob) = match method {
                MacMethod::EncryptedKey {
                    algorithm,
                    encrypted_key,
                    ..
                } => (algorithm.as_str(), encrypted_key.cipher_value.as_slice()),
                MacMethod::KeyReference { algorithm, .. } => (algorithm.as_str(), &[][..]),
            };
            if algorithm != HMAC_SHA512 {
                return Err(Error::InvalidField {
                    field: "MACMethod/Algorithm",
                    detail: crate::error::FieldDetail::UnknownToken,
                });
            }
            if blob.is_empty() {
                return Err(Error::MissingField {
                    index: recipient_index,
                    field: "encrypted MAC key",
                });
            }
            decrypt_iv_prefixed(document_key, blob).ok_or(Error::MissingField {
                index: recipient_index,
                field: "unwrapped MAC key (caller supplies RSA-wrapped keys)",
            })?
        }
    };

    reject_unknown_cipher(
        "DocumentKey/Algorithm",
        &recipient
            .document_key_data
            .algorithm
            .clone()
            .unwrap_or_else(|| recipient.document_key.algorithm.clone()),
    )?;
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
                let mut hmac = Hmac::<Sha512>::new_from_slice(&resolved_mac_key).map_err(|_| {
                    Error::MissingField {
                        index: recipient_index,
                        field: "MAC key length",
                    }
                })?;
                hmac.update(&encrypted.cipher_value);
                if !bool::from(hmac.finalize().into_bytes().ct_eq(mac.as_slice())) {
                    return Err(Error::MacMismatch { kid: key.kid });
                }
                reject_unknown_cipher("EncryptedValue/Algorithm", &encrypted.algorithm)?;
                let plain = decrypt_iv_prefixed(document_key, &encrypted.cipher_value)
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
    document_key: &[u8; DOCUMENT_KEY_LEN],
    mac_key: Option<&[u8]>,
) -> Result<Vec<DecryptedKey>, Error> {
    decrypt_content_key(doc, recipient_index, document_key, mac_key)
}
