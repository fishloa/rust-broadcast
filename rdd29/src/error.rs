//! Error type for `rdd29` frame/element parsing and serialization.
//!
//! Field-by-field semantics are documented in the curated spec oracle,
//! `private/specs-verified/smpte/rdd29/rdd29.md` (SMPTE RDD 29:2019).

use broadcast_core::bits::BitError;

/// Result alias for `rdd29` parsing/serialization.
pub type Result<T> = core::result::Result<T, Error>;

/// An RDD 29 element/frame parse or serialize error.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum Error {
    /// Input buffer shorter than
    /// required.
    #[error(transparent)]
    BufferTooShort(#[from] broadcast_core::error::BufferTooShort),

    /// Output buffer smaller than the serialized form requires.
    #[error(transparent)]
    OutputBufferTooSmall(#[from] broadcast_core::error::OutputBufferTooSmall),

    /// A bit-level read/write (via [`broadcast_core::bits`]) failed while
    /// decoding or encoding `what`.
    #[error("bit-level error decoding/encoding {what}: {source}")]
    #[non_exhaustive]
    Bits {
        /// What was being parsed/serialized when the bit operation failed.
        what: &'static str,
        /// The underlying bit-reader/writer error.
        source: BitError,
    },
    /// A `Plex`-coded symbol's top (32-bit) escalation level itself read as
    /// all-ones (`0xFFFFFFFF`) — RDD 29 §3.4 caps encodable values at
    /// `0xFFFFFFFE`, so this value has no valid `Plex` encoding.
    #[error("Plex-coded field {field} read the unrepresentable escape value 0xFFFFFFFF")]
    #[non_exhaustive]
    PlexUnrepresentable {
        /// The field being decoded.
        field: &'static str,
    },
    /// A `Plex`-coded symbol escalated to a wider container than the value
    /// needed: it would have fit in the previous (narrower) escalation
    /// level's direct range, so a minimal encoder would never have produced
    /// this escape sequence (RDD 29 §3.4 "smallest container possible"). A
    /// non-minimal encoding is accepted-and-rewritten-differently by a naive
    /// decoder, breaking the byte-exact round-trip invariant (RD-W2, #1114).
    #[error(
        "Plex-coded field {field} escalated to a {width}-bit container for value {value}, which fits narrower"
    )]
    #[non_exhaustive]
    NonMinimalPlex {
        /// The field being decoded.
        field: &'static str,
        /// The value read at the (too-wide) escalation level.
        value: u64,
        /// The escalation level's width in bits.
        width: u32,
    },
    /// A field value did not fit its wire bit-width, or a derived count
    /// (e.g. `ElementSize` vs. actual body length) was inconsistent.
    #[error(transparent)]
    InvalidValue(#[from] broadcast_core::error::InvalidValue),
    /// A "Reserved (set to `X`)" field (RDD 29 gives an explicit literal
    /// value for every reserved field it defines) did not match its
    /// documented constant.
    #[error(transparent)]
    ReservedBits(#[from] broadcast_core::error::ReservedBits),
    /// The outermost `ReadElement()` header's `ElementID` did not match the
    /// element type expected at this parse site (e.g. [`crate::AtmosFrame`]
    /// requires `ATMOS_FRAME`, Table 1).
    #[error("expected ElementID {expected:#x}, found {found:#x}")]
    #[non_exhaustive]
    UnexpectedElementId {
        /// The `ElementID` this parse site requires.
        expected: u32,
        /// The `ElementID` actually read.
        found: u32,
    },
}

impl Error {
    /// Builds [`Self::PlexUnrepresentable`].
    #[must_use]
    pub fn plex_unrepresentable(field: &'static str) -> Self {
        Self::PlexUnrepresentable { field }
    }
}

/// Attaches a `what`-context to a [`BitError`], turning it into an
/// [`Error::Bits`]. Used at every `BitReader`/`BitWriter` call site instead of
/// a context-free blanket `From` impl, so error messages always name the
/// field that was being decoded/encoded.
pub(crate) trait BitResultExt<T> {
    /// Map a [`BitError`] into [`Error::Bits`], naming `what` was being
    /// parsed/serialized.
    fn ctx(self, what: &'static str) -> Result<T>;
}

impl<T> BitResultExt<T> for core::result::Result<T, BitError> {
    fn ctx(self, what: &'static str) -> Result<T> {
        self.map_err(|source| Error::Bits { what, source })
    }
}
