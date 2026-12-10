//! The archive's segment sequence number, independent of the trunk that fed it.
//!
//! With the `fs` feature the archive uses the trunk's own newtype, so a
//! recorder needs no conversion at its boundary. Without it the archive keeps
//! the same API with a local newtype and no dependency on the trunk at all.

#[cfg(feature = "fs")]
pub use media_plane::ids::SegmentSeq;

#[cfg(not(feature = "fs"))]
mod local {
    use core::fmt;

    /// A segment sequence number in the archive's own numbering.
    #[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
    pub struct SegmentSeq(u32);

    impl SegmentSeq {
        /// Wrap a raw segment number.
        #[must_use]
        pub const fn new(value: u32) -> Self {
            Self(value)
        }

        /// The raw segment number.
        #[must_use]
        pub const fn value(self) -> u32 {
            self.0
        }

        /// The next number, or `None` at the end of the `u32` range.
        #[must_use]
        pub const fn checked_next(self) -> Option<Self> {
            match self.0.checked_add(1) {
                Some(value) => Some(Self(value)),
                None => None,
            }
        }

        /// The next number, saturating at the end of the `u32` range.
        #[must_use]
        pub const fn saturating_next(self) -> Self {
            Self(self.0.saturating_add(1))
        }

        /// `self + n`, or `None` on overflow.
        #[must_use]
        pub const fn checked_add(self, n: u32) -> Option<Self> {
            match self.0.checked_add(n) {
                Some(value) => Some(Self(value)),
                None => None,
            }
        }

        /// `self - n`, or `None` on underflow.
        #[must_use]
        pub const fn checked_sub(self, n: u32) -> Option<Self> {
            match self.0.checked_sub(n) {
                Some(value) => Some(Self(value)),
                None => None,
            }
        }
    }

    impl fmt::Debug for SegmentSeq {
        fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
            fmt::Debug::fmt(&self.0, formatter)
        }
    }

    impl fmt::Display for SegmentSeq {
        fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
            fmt::Display::fmt(&self.0, formatter)
        }
    }
}

#[cfg(not(feature = "fs"))]
pub use local::SegmentSeq;

#[cfg(test)]
mod tests {
    use super::SegmentSeq;

    #[test]
    fn next_saturates_at_the_end_of_the_u32_range() {
        assert_eq!(SegmentSeq::new(4).saturating_next(), SegmentSeq::new(5));
        assert_eq!(
            SegmentSeq::new(u32::MAX).saturating_next(),
            SegmentSeq::new(u32::MAX)
        );
        assert_eq!(SegmentSeq::new(u32::MAX).checked_next(), None);
    }
}
