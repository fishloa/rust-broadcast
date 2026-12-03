//! Conversions between [`ByteRange`](broadcast_core::range::ByteRange) and the
//! HLS [`SubRange`](broadcast_hls::SubRange) and DASH
//! [`ByteRangeSpec`](broadcast_dash::ByteRangeSpec) manifest syntax types,
//! kept here so the manifest syntax crates need no dependency on this runtime
//! crate. A manifest form with an optional half has no resolved meaning
//! without context, so the conversion into a resolved range is fallible.

#[cfg(feature = "dash")]
pub use dash::{byte_range_from_spec, spec_from_byte_range};
#[cfg(feature = "hls")]
pub use hls::{MissingOffset, byte_range_from_sub_range, sub_range_from_byte_range};

#[cfg(feature = "dash")]
mod dash {
    use broadcast_core::range::ByteRange;
    use broadcast_dash::{ByteRangeSpec, Unsupported};

    use crate::range::InclusiveRangeError;

    /// The resolved range a closed DASH `first-last` range names.
    ///
    /// # Errors
    /// [`Unsupported::OpenEndedRange`] for the open-ended `first-` form, or an
    /// inverted one, which name no byte count without the resource's length.
    pub fn byte_range_from_spec(spec: ByteRangeSpec) -> Result<ByteRange, Unsupported> {
        let (offset, len) = spec.offset_len()?;
        Ok(ByteRange::new(offset, len))
    }

    /// The closed DASH `first-last` range of `range`.
    ///
    /// # Errors
    /// [`InclusiveRangeError`] for an empty range or one whose last position
    /// does not fit a `u64`.
    pub fn spec_from_byte_range(range: ByteRange) -> Result<ByteRangeSpec, InclusiveRangeError> {
        crate::range::last_position(range).map(|last| ByteRangeSpec::new(range.offset(), last))
    }
}

#[cfg(feature = "hls")]
mod hls {
    use broadcast_core::range::ByteRange;
    use broadcast_hls::SubRange;

    /// An HLS [`SubRange`] without an offset continues the previous sub-range
    /// of the same resource, so it names no absolute range on its own.
    #[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
    #[non_exhaustive]
    #[error("an HLS sub-range without an offset has no absolute position")]
    pub struct MissingOffset;

    /// The resolved range of an HLS `<length>@<offset>` sub-range. A zero
    /// length is an empty range.
    ///
    /// # Errors
    /// [`MissingOffset`] when the sub-range omits its offset.
    pub fn byte_range_from_sub_range(range: SubRange) -> Result<ByteRange, MissingOffset> {
        range
            .offset
            .map(|offset| ByteRange::new(offset, range.length))
            .ok_or(MissingOffset)
    }

    /// The HLS sub-range naming `range` with its offset spelled out.
    #[must_use]
    pub fn sub_range_from_byte_range(range: ByteRange) -> SubRange {
        SubRange {
            length: range.len(),
            offset: Some(range.offset()),
        }
    }
}
