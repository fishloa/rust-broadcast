//! The `Range: bytes=<first>-<last>` request header a pull client sends for
//! one resolved byte range (RFC 9110 §14.2).
//!
//! The range itself is [`broadcast_core::range::ByteRange`]: HLS, DASH and
//! Smooth describe the same thing in the same shape
//! (`docs/API-CONVENTIONS.md`, "Byte ranges"). An HTTP request cannot name an
//! empty range, so rendering one is a typed [`InclusiveRangeError`], never a
//! zero-length request and never a silent widening to the whole resource.

use alloc::string::String;

use broadcast_core::range::ByteRange;

/// Why a [`ByteRange`] has no inclusive `first-last` form (the `Range` header, a DASH range).
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum InclusiveRangeError {
    /// The range covers no bytes, which `Range: bytes=` cannot name.
    #[error("an empty byte range at offset {offset} cannot be requested")]
    Empty {
        /// Where the empty range sits.
        offset: u64,
    },
    /// The last byte position does not fit a `u64`.
    #[error("byte range at offset {offset} for {len} bytes ends past the largest position")]
    EndOverflow {
        /// Offset of the first byte.
        offset: u64,
        /// Number of bytes.
        len: u64,
    },
}

/// The `Range: bytes=<first>-<last>` field value for `range`, first and last
/// inclusive.
///
/// # Errors
/// [`InclusiveRangeError::Empty`] for a range covering no bytes;
/// [`InclusiveRangeError::EndOverflow`] when its last position does not fit a
/// `u64`.
pub fn range_header(range: ByteRange) -> Result<String, InclusiveRangeError> {
    let last = last_position(range)?;
    Ok(alloc::format!("bytes={}-{last}", range.offset()))
}

/// The inclusive last byte position of `range`.
///
/// # Errors
/// [`InclusiveRangeError`] for an empty range or one whose last position does
/// not fit a `u64`.
pub(crate) fn last_position(range: ByteRange) -> Result<u64, InclusiveRangeError> {
    if range.is_empty() {
        return Err(InclusiveRangeError::Empty {
            offset: range.offset(),
        });
    }
    range.last().ok_or(InclusiveRangeError::EndOverflow {
        offset: range.offset(),
        len: range.len(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_range_header_is_first_last_inclusive() {
        assert_eq!(
            range_header(ByteRange::new(0, 10)).as_deref(),
            Ok("bytes=0-9")
        );
        assert_eq!(
            range_header(ByteRange::new(500, 100)).as_deref(),
            Ok("bytes=500-599")
        );
        assert_eq!(
            range_header(ByteRange::new(7, 1)).as_deref(),
            Ok("bytes=7-7")
        );
    }

    #[test]
    fn an_empty_range_has_no_header() {
        assert_eq!(
            range_header(ByteRange::new(42, 0)),
            Err(InclusiveRangeError::Empty { offset: 42 })
        );
    }

    #[test]
    fn a_range_ending_past_u64_has_no_header() {
        assert_eq!(
            range_header(ByteRange::new(u64::MAX, 2)),
            Err(InclusiveRangeError::EndOverflow {
                offset: u64::MAX,
                len: 2
            })
        );
        assert_eq!(
            range_header(ByteRange::new(u64::MAX, 1)).as_deref(),
            Ok("bytes=18446744073709551615-18446744073709551615")
        );
    }
}
