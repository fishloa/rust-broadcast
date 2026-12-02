//! Error type for EN 50221 Common Interface parsing/serialization.

/// Result alias for `dvb-ci`.
pub type Result<T> = core::result::Result<T, Error>;

/// A Common Interface parse or serialize error.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum Error {
    /// Input shorter than required.
    #[error(transparent)]
    BufferTooShort(#[from] broadcast_core::error::BufferTooShort),
    /// Output buffer smaller than `serialized_len()`.
    #[error(transparent)]
    OutputBufferTooSmall(#[from] broadcast_core::error::OutputBufferTooSmall),
    /// An object's 3-byte `apdu_tag` did not match the expected value.
    #[error("unexpected apdu_tag: got {got:#08X}, expected {expected:#08X} ({what})")]
    #[non_exhaustive]
    UnexpectedApduTag {
        /// The tag read from the wire (24-bit, in the low 3 bytes).
        got: u32,
        /// The tag the parser expected.
        expected: u32,
        /// The object being parsed.
        what: &'static str,
    },
    /// A 1-byte `spdu_tag` did not match the expected value.
    #[error("unexpected spdu_tag: got {got:#04X}, expected {expected:#04X} ({what})")]
    #[non_exhaustive]
    UnexpectedSpduTag {
        /// The tag read from the wire.
        got: u8,
        /// The tag the parser expected.
        expected: u8,
        /// The object being parsed.
        what: &'static str,
    },
    /// A 1-byte `tpdu_tag` did not match the expected value.
    #[error("unexpected tpdu_tag: got {got:#04X}, expected {expected:#04X} ({what})")]
    #[non_exhaustive]
    UnexpectedTpduTag {
        /// The tag read from the wire.
        got: u8,
        /// The tag the parser expected.
        expected: u8,
        /// The object being parsed.
        what: &'static str,
    },
    /// The ASN.1-style `length_field` was malformed (truncated, or a
    /// declared length running past the buffer).
    #[error("invalid length_field: {0}")]
    InvalidLength(&'static str),
    /// A `length_field` encoded a value too large to represent (the spec caps
    /// any length at 65535, i.e. at most 3 length bytes).
    #[error("length_field value too large to encode: {0}")]
    LengthTooLarge(usize),
    /// A declared `length_field` did not match the actual body length, or the
    /// body did not fit the fixed shape the object requires.
    #[error(transparent)]
    LengthMismatch(#[from] broadcast_core::error::LengthMismatch),
    /// A fixed-shape object had a body length the spec does not allow.
    #[error("invalid object body for {what}: {reason}")]
    #[non_exhaustive]
    InvalidObject {
        /// The object being parsed.
        what: &'static str,
        /// Why it is invalid.
        reason: &'static str,
    },
    /// A `resource_identifier()` did not map to any CI-extension resource that
    /// [`crate::ci_ext::CiExtApdu`] can dispatch.
    #[error("unknown CI-extension resource: {resource_id:#010X}")]
    #[non_exhaustive]
    UnknownResource {
        /// The 32-bit `resource_identifier()`.
        resource_id: u32,
    },
}

impl Error {
    /// Builds [`Self::UnexpectedTpduTag`].
    #[must_use]
    pub fn unexpected_tpdu_tag(got: u8, expected: u8, what: &'static str) -> Self {
        Self::UnexpectedTpduTag {
            got,
            expected,
            what,
        }
    }
}
