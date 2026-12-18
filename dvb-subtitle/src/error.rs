//! Error type for DVB subtitle parsing.

/// Result alias for DVB subtitle parsing.
pub type Result<T> = core::result::Result<T, Error>;

/// A DVB subtitle parse or serialize error.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum Error {
    /// Input shorter than required.
    #[error(transparent)]
    BufferTooShort(#[from] broadcast_core::error::BufferTooShort),

    /// Output buffer smaller than the serialized form requires.
    #[error(transparent)]
    OutputBufferTooSmall(#[from] broadcast_core::error::OutputBufferTooSmall),

    /// The `data_identifier` was not the required `0x20` (Table 3). A
    /// different value means another payload format (EN 300 743 §6.2), not a
    /// damaged subtitle field, so the bytes are not a subtitle data field to
    /// keep and report.
    #[error("bad data_identifier: {0:#04X} (expected 0x20)")]
    BadDataIdentifier(u8),
    /// A fixed marker did not match (`sync_byte`, expected `0x0F`).
    #[error(transparent)]
    InvalidSync(#[from] broadcast_core::error::InvalidSync),
    /// An unrecognised or invalid segment_type was encountered.
    #[error("unknown segment_type: {0:#04X}")]
    UnknownSegmentType(u8),
    /// Stuffing byte was not 0x00.
    #[error("non-zero stuffing byte: {0:#04X} (expected 0x00)")]
    BadStuffingByte(u8),
    /// Segment length too large for parsed data.
    #[error("segment too large to serialize: segment_length oversized")]
    SegmentTooLarge,
    /// A field value did not fit its wire width (#1129/#1044): compared
    /// before narrowing, so an over-range value is rejected instead of
    /// silently masked/wrapped.
    #[error(transparent)]
    FieldOverflow(#[from] broadcast_core::error::FieldOverflow),
    /// A `DisparityRegion` had 0 or more than 4 subregions — the wire
    /// `number_of_subregions_minus_1` field (Table 29) is 2 bits, so only
    /// 1..=4 subregions are representable.
    #[error("invalid subregion count: {0} (must be 1..=4)")]
    InvalidSubregionCount(usize),
    /// A field's presence does not match the field that gates it (e.g. a
    /// `Subregion`'s position fields against the region's subregion count,
    /// Table 29; or a region object's character pixel codes against its
    /// `object_type`, Table 11).
    #[error("{what}: presence does not match the field that gates it")]
    #[non_exhaustive]
    PresenceMismatch {
        /// Which gated field was inconsistent.
        what: &'static str,
    },
    /// A field value does not fit the bits the wire format gives it (e.g. a
    /// reduced-range CLUT colour component wider than its 6/4/2-bit slot).
    #[error(transparent)]
    InvalidValue(#[from] broadcast_core::error::InvalidValue),
    /// A pixel-data sub-block's data length does not match what its
    /// `data_type` defines (Table 20): a map table is 2, 4 or 16 bytes, an
    /// end-of-line code carries none, a code string runs exactly to its
    /// end-of-string signal (Tables 22-26), and a reserved type's length is
    /// unknown (Table 21).
    #[error("pixel-data sub-block: {data_type} data must be {expected} bytes, got {actual}")]
    #[non_exhaustive]
    SubBlockLength {
        /// The sub-block's `data_type` (Table 21).
        data_type: crate::segments::object_data::DataType,
        /// The length that `data_type` defines, in bytes.
        expected: usize,
        /// The length of the data supplied or present.
        actual: usize,
    },
}

impl Error {
    /// A pixel-data sub-block's data length does not match its `data_type`
    /// (Table 20).
    #[must_use]
    pub const fn sub_block_length(
        data_type: crate::segments::object_data::DataType,
        expected: usize,
        actual: usize,
    ) -> Self {
        Self::SubBlockLength {
            data_type,
            expected,
            actual,
        }
    }

    /// A gated field's presence does not match the field that gates it:
    /// `what` names the field (e.g. `"subregion position"`,
    /// `"character_pixel_codes"`).
    #[must_use]
    pub const fn presence_mismatch(what: &'static str) -> Self {
        Self::PresenceMismatch { what }
    }
}
