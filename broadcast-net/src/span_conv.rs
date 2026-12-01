//! Conversions between [`ByteSpan`](crate::range::ByteSpan) and the HLS and
//! DASH manifest `ByteRange` model types, kept here so the manifest syntax
//! crates need no dependency on this runtime crate.

#[cfg(feature = "dash")]
mod dash {
    use broadcast_dash::{ByteRange, Unsupported};

    use crate::range::ByteSpan;

    impl From<ByteSpan> for ByteRange {
        fn from(span: ByteSpan) -> Self {
            ByteRange::new(span.offset, span.last())
        }
    }

    impl TryFrom<ByteRange> for ByteSpan {
        type Error = Unsupported;

        fn try_from(range: ByteRange) -> Result<ByteSpan, Self::Error> {
            let (offset, len) = range.offset_len()?;
            let len = core::num::NonZeroU64::new(len).ok_or(Unsupported::OpenEndedRange)?;
            Ok(ByteSpan::new(offset, len))
        }
    }
}

#[cfg(feature = "hls")]
mod hls {
    use broadcast_hls::ByteRange;

    use crate::range::ByteSpan;

    /// An HLS [`ByteRange`] with a zero length cannot name a [`ByteSpan`],
    /// whose length is always at least one byte.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    #[non_exhaustive]
    pub struct ZeroLengthRange;

    impl From<ByteSpan> for ByteRange {
        fn from(span: ByteSpan) -> Self {
            ByteRange {
                length: span.len.get(),
                offset: Some(span.offset),
            }
        }
    }

    impl TryFrom<ByteRange> for ByteSpan {
        type Error = ZeroLengthRange;

        fn try_from(range: ByteRange) -> core::result::Result<Self, Self::Error> {
            let len = core::num::NonZeroU64::new(range.length).ok_or(ZeroLengthRange)?;
            Ok(ByteSpan::new(range.offset.unwrap_or(0), len))
        }
    }
}

#[cfg(feature = "hls")]
pub use hls::ZeroLengthRange;
