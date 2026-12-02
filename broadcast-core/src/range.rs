//! A byte range of the input.

use core::fmt;

/// An absolute byte range of the input: `len` bytes from `offset`, as far as
/// the reader knows it. It may be empty: a zero-length range marks a point,
/// such as a loss whose bytes are not in the input at all (packets dropped
/// upstream), at which `offset` is where the loss begins.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct ByteRange {
    offset: u64,
    len: u64,
}

impl ByteRange {
    /// The `len` bytes starting at absolute offset `offset`.
    #[must_use]
    pub const fn new(offset: u64, len: u64) -> Self {
        Self { offset, len }
    }

    /// Offset of the first byte, from the start of the input.
    #[must_use]
    pub const fn offset(self) -> u64 {
        self.offset
    }

    /// Number of bytes covered.
    #[must_use]
    pub const fn len(self) -> u64 {
        self.len
    }

    /// Whether the range covers no bytes.
    #[must_use]
    pub const fn is_empty(self) -> bool {
        self.len == 0
    }

    /// Offset one past the last byte covered, or `None` when that offset does
    /// not fit a `u64` (an end past the clock is never a saturated end).
    #[must_use]
    pub const fn end(self) -> Option<u64> {
        self.offset.checked_add(self.len)
    }
}

impl fmt::Display for ByteRange {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.end() {
            Some(end) => write!(f, "bytes {}..{end}", self.offset),
            None => write!(f, "bytes {}+{}", self.offset, self.len),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::string::ToString;

    #[test]
    fn end_is_checked_and_display_names_the_span() {
        let range = ByteRange::new(10, 5);
        assert_eq!(
            (range.offset(), range.len(), range.end()),
            (10, 5, Some(15))
        );
        assert!(!range.is_empty());
        assert!(ByteRange::new(10, 0).is_empty());
        assert_eq!(ByteRange::new(u64::MAX, 1).end(), None);
        assert_eq!(range.to_string(), "bytes 10..15");
        assert_eq!(
            ByteRange::new(u64::MAX, 2).to_string(),
            "bytes 18446744073709551615+2"
        );
    }
}
