//! Typed failures of the CPIX reader, writer and content-key decryptor.

use broadcast_common::xml::XmlError;
use broadcast_core::error::LimitExceeded;

use crate::model::KeyId;

impl std::fmt::Display for FieldDetail {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&format!("{self:?}"))
    }
}

impl std::fmt::Display for Base64Kind {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&format!("{self:?}"))
    }
}

impl std::fmt::Display for WriteKind {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&format!("{self:?}"))
    }
}

impl From<XmlError> for Error {
    fn from(e: XmlError) -> Self {
        Self::Xml(e)
    }
}

/// Why a CPIX operation failed.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum Error {
    /// The input claimed UTF-16 but contained an unpaired surrogate.
    #[error("invalid UTF-16 at word offset {offset}")]
    #[non_exhaustive]
    InvalidUtf16 {
        /// Offset in 16-bit words where decoding stopped.
        offset: usize,
    },
    /// The XML reader rejected the document.
    #[error("CPIX XML: {0:?}")]
    Xml(XmlError),
    /// A caller-supplied hostile-input bound was exceeded.
    #[error("CPIX limit: {0}")]
    Limit(#[from] LimitExceeded),
    /// A required field was absent or an attribute held an invalid value.
    #[error("invalid CPIX field {field}: {detail}")]
    #[non_exhaustive]
    InvalidField {
        /// Field or attribute name.
        field: &'static str,
        /// What was wrong with it.
        detail: FieldDetail,
    },
    /// Base64 decoding failed.
    #[error("invalid base64 in {field}: {kind}")]
    #[non_exhaustive]
    Base64 {
        /// Field holding the base64 text.
        field: &'static str,
        /// Failure kind, without the source error type.
        kind: Base64Kind,
    },
    /// The HMAC over an encrypted content key did not match.
    #[error("MAC mismatch for content key {kid}")]
    #[non_exhaustive]
    MacMismatch {
        /// The content key whose MAC failed.
        kid: KeyId,
    },
    /// AES-CBC unpadding or decryption failed.
    #[error("decryption failed for content key {kid}")]
    #[non_exhaustive]
    Decryption {
        /// The content key that could not be decrypted.
        kid: KeyId,
    },
    /// The document declared encrypted delivery but carried a clear key.
    #[error("PlainValue content key with DeliveryData for {kid}")]
    #[non_exhaustive]
    PlainValueWithDeliveryData {
        /// The clear key that could not be trusted.
        kid: KeyId,
    },
    /// An unsigned document was handled as if its transport authenticated it.
    #[error("unsigned CPIX document needs an explicitly trusted transport")]
    UntrustedTransport,
    /// The recipient index did not name a `DeliveryData` element.
    #[error("no DeliveryData at recipient index {index}")]
    #[non_exhaustive]
    MissingRecipient {
        /// Index the caller supplied.
        index: usize,
    },
    /// The document lacked the delivery data needed for decryption.
    #[error("recipient {index} lacks {field}")]
    #[non_exhaustive]
    MissingField {
        /// Index of the recipient.
        index: usize,
        /// The missing data.
        field: &'static str,
    },
    /// The in-memory XML writer failed, or a value could not be rendered.
    #[error("CPIX writer: {what}: {kind}")]
    #[non_exhaustive]
    Write {
        /// What was being written.
        what: &'static str,
        /// Failure kind.
        kind: WriteKind,
    },
    /// An `xs:dateTime` value could not be parsed or rendered.
    #[error("invalid xs:dateTime in {field}: {detail}")]
    #[non_exhaustive]
    DateTime {
        /// Attribute holding the value.
        field: &'static str,
        /// The rejected text.
        detail: String,
    },
}

/// Detail of an invalid field, without a third-party error payload.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum FieldDetail {
    /// The value was missing.
    Missing,
    /// The value had the wrong byte length.
    WrongLength {
        /// Length observed.
        found: usize,
        /// Length required.
        expected: usize,
    },
    /// The value was outside the range the field allows.
    OutOfRange,
    /// The attribute's text did not match its lexical space.
    Malformed,
    /// Two mutually exclusive attributes were both present.
    MutuallyExclusive {
        /// The other attribute.
        other: &'static str,
    },
    /// The value was not one of the enumeration's tokens.
    UnknownToken,
    /// The value held a character the XML writer cannot emit.
    IllegalXmlCharacter,
}

/// Failure kind reported by the base64 codec.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Base64Kind {
    /// A character outside the alphabet.
    InvalidByte,
    /// An impossible length or padding arrangement.
    InvalidLength,
    /// Trailing bits were not zero.
    InvalidLastSymbol,
}

/// Failure kind of the in-memory writer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum WriteKind {
    /// `quick-xml` refused an event.
    Io,
    /// A numeric attribute could not be rendered.
    Format,
}

impl From<broadcast_common::base64::Base64DecodeError> for Error {
    fn from(e: broadcast_common::base64::Base64DecodeError) -> Self {
        use broadcast_common::base64::Base64DecodeError;
        let kind = match e {
            Base64DecodeError::InvalidByte { .. } => Base64Kind::InvalidByte,
            Base64DecodeError::InvalidLength { .. } => Base64Kind::InvalidLength,
            Base64DecodeError::InvalidLastSymbol { .. } => Base64Kind::InvalidLastSymbol,
            _ => Base64Kind::InvalidByte,
        };
        Self::Base64 {
            field: "value",
            kind,
        }
    }
}
