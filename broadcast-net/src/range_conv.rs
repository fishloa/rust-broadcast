//! The DASH [`ByteRangeSpec`](broadcast_dash::ByteRangeSpec) manifest syntax
//! type resolved to a [`ByteRange`](broadcast_core::range::ByteRange), kept
//! here so `broadcast-dash` needs no dependency on this runtime crate. The
//! open-ended form has no resolved meaning without the resource's length, so
//! the conversion is fallible. HLS sub-ranges are resolved by `hls-runtime`,
//! which owns the per-resource continuation an omitted offset needs.

#[cfg(feature = "dash")]
pub use dash::byte_range_from_spec;

#[cfg(feature = "dash")]
mod dash {
    use broadcast_core::range::ByteRange;
    use broadcast_dash::{ByteRangeSpec, Unsupported};

    /// The resolved range a closed DASH `first-last` range names.
    ///
    /// # Errors
    /// [`Unsupported::OpenEndedRange`] for the open-ended `first-` form, or an
    /// inverted one, which name no byte count without the resource's length.
    pub fn byte_range_from_spec(spec: ByteRangeSpec) -> Result<ByteRange, Unsupported> {
        let (offset, len) = spec.offset_len()?;
        Ok(ByteRange::new(offset, len))
    }
}
