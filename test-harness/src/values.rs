//! Small value constructors the test suites share instead of each defining its own.

use core::num::{NonZeroU32, NonZeroUsize};

use broadcast_core::timescale::Timescale;

/// A [`Timescale`] from a literal; panics on zero, which a test never means.
pub fn timescale(value: u32) -> Timescale {
    Timescale::try_new(value).expect("a non-zero timescale")
}

/// A [`NonZeroUsize`] from a literal; panics on zero, which a test never means.
pub fn nz(n: usize) -> NonZeroUsize {
    NonZeroUsize::new(n).expect("a non-zero count")
}

/// A [`NonZeroU32`] from a literal; panics on zero, which a test never means.
pub fn nz32(value: u32) -> NonZeroU32 {
    NonZeroU32::new(value).expect("a non-zero count")
}
