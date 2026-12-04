//! Crate-internal unit and rounding constants shared by the modules that convert
//! between a stated rate/quotient and the integer the wire carries.

/// Bits in one kilobit, converting a stated kbit/s rate to bits per second.
pub(crate) const BITS_PER_KILOBIT: u32 = 1000;

/// Divisor that halves a denominator so `(num + den / ROUNDING_DIVISOR) / den`
/// rounds a quotient to nearest.
pub(crate) const ROUNDING_DIVISOR: u64 = 2;

/// Bytes in one mebibyte, for the preset byte bounds.
pub(crate) const BYTES_PER_MIB: usize = 1 << 20;

/// `n` as a [`core::num::NonZeroUsize`], or the smallest one for `0`, so a
/// preset constant can be written as a plain count.
pub(crate) const fn non_zero(n: usize) -> core::num::NonZeroUsize {
    match core::num::NonZeroUsize::new(n) {
        Some(n) => n,
        None => core::num::NonZeroUsize::MIN,
    }
}
