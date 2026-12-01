//! Range-checked narrowing for wire length/count fields (see #1129).
//!
//! Serializers historically wrote lengths and counts with `as u8` / `as u16` /
//! bit-masks, which silently wrap: a 65 540-byte body became `section_length`
//! 4. These helpers make the range check impossible to forget and return
//! [`FieldOverflow`] instead, so the caller's serializer maps it into its own
//! error type rather than emitting a corrupt frame.

use crate::error::LimitExceeded;
pub use crate::error::{BufferTooShort, FieldOverflow, OutputBufferTooSmall};

/// `Ok` if `buf` holds at least `need` bytes, else [`BufferTooShort`] carrying
/// `what` (the parse-side pre-check).
#[inline]
pub fn need_in(buf: &[u8], need: usize, what: &'static str) -> Result<(), BufferTooShort> {
    let have = buf.len();
    if have < need {
        Err(BufferTooShort { need, have, what })
    } else {
        Ok(())
    }
}

/// `Ok` if `buf` can hold `need` bytes, else [`OutputBufferTooSmall`] (the
/// serialize-side pre-check).
#[inline]
pub fn need_out(buf: &[u8], need: usize, what: &'static str) -> Result<(), OutputBufferTooSmall> {
    let have = buf.len();
    if have < need {
        Err(OutputBufferTooSmall { need, have, what })
    } else {
        Ok(())
    }
}

/// `value` if it fits in an unsigned field of `bits` bits, else `Err`.
///
/// The comparison happens in `u64` before any narrowing, so a value that an
/// `as` cast would silently truncate is reported instead. A `bits` of 0 (or
/// above 64) is a caller mistake, not a wire condition: a zero-width field
/// holds no value, and a width past `u64` holds every one, so both are
/// answered with [`FieldOverflow`] rather than a panic a caller cannot see in
/// the signature (a width of 64 is the whole `u64` and is accepted).
pub fn fit_bits(value: u64, bits: u32, field: &'static str) -> Result<u64, FieldOverflow> {
    if bits == 0 || bits > u64::BITS {
        return Err(FieldOverflow {
            field,
            value,
            max: 0,
        });
    }
    let max = if bits == u64::BITS {
        u64::MAX
    } else {
        (1u64 << bits) - 1
    };
    if value <= max {
        Ok(value)
    } else {
        Err(FieldOverflow { field, value, max })
    }
}

/// `value` unchanged if every set bit lies inside `mask`, else
/// [`FieldOverflow`] (with `max` = `mask`).
///
/// This is the checked replacement for the `(value & MASK)` idiom in a
/// serializer: `& MASK` silently drops over-range high bits (a 4-bit field
/// given `0x13` is written as `3`), whereas this reports the overflow. For the
/// usual contiguous low-bit mask (`2^n - 1`) it is exactly [`fit_bits`]; the
/// value is returned in its own type so the packing expression around it is
/// unchanged.
pub fn fit_mask<T>(value: T, mask: T, field: &'static str) -> Result<T, FieldOverflow>
where
    T: Copy + Into<u64>,
{
    let v: u64 = value.into();
    let m: u64 = mask.into();
    if v & !m == 0 {
        Ok(value)
    } else {
        Err(FieldOverflow {
            field,
            value: v,
            max: m,
        })
    }
}

/// `value` as a `u8`, or [`FieldOverflow`] with `max` 255.
pub fn fit_u8(value: usize, field: &'static str) -> Result<u8, FieldOverflow> {
    // `usize` is at most 64 bits on every supported target, so the widening
    // cast is lossless; the narrowing one is guarded by `fit_bits`.
    let fitted = fit_bits(value as u64, u8::BITS, field)?;
    Ok(fitted as u8)
}

/// `value` as a `u16`, or [`FieldOverflow`] with `max` 65 535.
pub fn fit_u16(value: usize, field: &'static str) -> Result<u16, FieldOverflow> {
    // `usize` is at most 64 bits on every supported target, so the widening
    // cast is lossless; the narrowing one is guarded by `fit_bits`.
    let fitted = fit_bits(value as u64, u16::BITS, field)?;
    Ok(fitted as u16)
}

/// Bit width of a 24-bit wire field (no native Rust integer is 24-bit).
const U24_BITS: u32 = 24;

/// 24-bit field (e.g. FLV/RTMP UI24), returned in a u32.
pub fn fit_u24(value: usize, field: &'static str) -> Result<u32, FieldOverflow> {
    let fitted = fit_bits(value as u64, U24_BITS, field)?;
    Ok(fitted as u32)
}

/// `value` as a `u32`, or [`FieldOverflow`] with `max` 4 294 967 295.
pub fn fit_u32(value: usize, field: &'static str) -> Result<u32, FieldOverflow> {
    // `usize` is at most 64 bits on every supported target, so the widening
    // cast is lossless; the narrowing one is guarded by `fit_bits`.
    let fitted = fit_bits(value as u64, u32::BITS, field)?;
    Ok(fitted as u32)
}

/// `value` if it is within the caller's `limit`, else [`LimitExceeded`]
/// naming `what`: the read-side twin of [`fit_bits`] for a count or size
/// taken from the input, checked before anything is allocated from it. A
/// value equal to the limit is accepted.
pub const fn check_limit(value: u64, limit: u64, what: &'static str) -> Result<u64, LimitExceeded> {
    if value <= limit {
        Ok(value)
    } else {
        Err(LimitExceeded { what, limit, value })
    }
}

#[cfg(test)]
mod tests {

    #[test]
    fn check_limit_accepts_up_to_the_limit_and_names_the_excess() {
        assert_eq!(check_limit(0, 0, "n"), Ok(0));
        assert_eq!(check_limit(7, 7, "n"), Ok(7));
        assert_eq!(check_limit(u64::MAX, u64::MAX, "n"), Ok(u64::MAX));
        assert_eq!(
            check_limit(8, 7, "samples"),
            Err(LimitExceeded {
                what: "samples",
                limit: 7,
                value: 8
            })
        );
        assert_eq!(
            check_limit(1, 0, "n"),
            Err(LimitExceeded {
                what: "n",
                limit: 0,
                value: 1
            })
        );
    }
    use super::*;
    use alloc::string::ToString;

    #[test]
    fn need_in_boundaries() {
        assert_eq!(need_in(&[0; 4], 4, "x"), Ok(()));
        assert_eq!(need_in(&[0; 5], 4, "x"), Ok(()));
        assert_eq!(need_in(&[], 0, "x"), Ok(()));
        assert_eq!(
            need_in(&[0; 3], 4, "pat"),
            Err(BufferTooShort {
                need: 4,
                have: 3,
                what: "pat"
            })
        );
    }

    #[test]
    fn need_out_boundaries() {
        let b = [0u8; 4];
        assert_eq!(need_out(&b, 4, "t"), Ok(()));
        assert_eq!(need_out(&b, 0, "t"), Ok(()));
        assert_eq!(
            need_out(&b, 5, "t"),
            Err(OutputBufferTooSmall {
                need: 5,
                have: 4,
                what: "t"
            })
        );
    }

    #[test]
    fn displays_match_the_crate_error_texts() {
        assert_eq!(
            BufferTooShort {
                need: 4,
                have: 3,
                what: "pat"
            }
            .to_string(),
            "buffer too short: need 4 bytes, have 3 (while parsing pat)"
        );
        assert_eq!(
            OutputBufferTooSmall {
                need: 5,
                have: 4,
                what: "t"
            }
            .to_string(),
            "output buffer too small: need 5, have 4 (while serializing t)"
        );
    }

    #[test]
    fn fit_mask_accepts_in_range_and_rejects_over_range() {
        assert_eq!(fit_mask(0x0Fu8, 0x0F, "x"), Ok(0x0F));
        assert_eq!(fit_mask(0u8, 0x0F, "x"), Ok(0));
        assert_eq!(
            fit_mask(0x13u8, 0x0F, "x"),
            Err(FieldOverflow {
                field: "x",
                value: 0x13,
                max: 0x0F
            })
        );
        assert_eq!(fit_mask(0x3FFu16, 0x3FF, "lcn"), Ok(0x3FF));
        assert!(matches!(
            fit_mask(0x400u16, 0x3FF, "lcn"),
            Err(FieldOverflow { .. })
        ));
        // Non-contiguous mask: every set bit must lie inside it.
        assert!(matches!(
            fit_mask(0b0100u8, 0b1010, "x"),
            Err(FieldOverflow { .. })
        ));
        assert_eq!(fit_mask(0b1010u8, 0b1010, "x"), Ok(0b1010));
    }

    #[test]
    fn fit_u8_boundaries() {
        assert_eq!(fit_u8(255, "x"), Ok(255));
        assert_eq!(
            fit_u8(256, "x"),
            Err(FieldOverflow {
                field: "x",
                value: 256,
                max: 255
            })
        );
    }

    #[test]
    fn fit_u16_boundaries() {
        assert_eq!(fit_u16(65_535, "x"), Ok(65_535));
        assert_eq!(
            fit_u16(65_536, "x"),
            Err(FieldOverflow {
                field: "x",
                value: 65_536,
                max: 65_535
            })
        );
    }

    #[test]
    fn fit_u24_boundaries() {
        assert_eq!(fit_u24(0xFF_FFFF, "x"), Ok(0xFF_FFFF));
        assert_eq!(
            fit_u24(0x100_0000, "x"),
            Err(FieldOverflow {
                field: "x",
                value: 0x100_0000,
                max: 0xFF_FFFF
            })
        );
    }

    #[test]
    fn fit_u32_boundaries() {
        assert_eq!(fit_u32(u32::MAX as usize, "x"), Ok(u32::MAX));
        assert_eq!(
            fit_u32(u32::MAX as usize + 1, "x"),
            Err(FieldOverflow {
                field: "x",
                value: u64::from(u32::MAX) + 1,
                max: u64::from(u32::MAX)
            })
        );
    }

    /// A width outside `1..=64` is a typed error, never a panic a caller
    /// cannot see in the signature: no unsigned field is zero bits wide, and
    /// nothing is wider than the `u64` the value already is.
    #[test]
    fn fit_bits_out_of_range_width_is_a_typed_error_not_a_panic() {
        assert_eq!(
            fit_bits(0, 0, "x"),
            Err(FieldOverflow {
                field: "x",
                value: 0,
                max: 0
            })
        );
        assert_eq!(
            fit_bits(7, 65, "x"),
            Err(FieldOverflow {
                field: "x",
                value: 7,
                max: 0
            })
        );
        assert_eq!(fit_bits(u64::MAX, 64, "x"), Ok(u64::MAX));
        assert_eq!(fit_bits(1, 1, "x"), Ok(1));
    }

    #[test]
    fn fit_bits_arbitrary_widths() {
        assert_eq!(fit_bits(4095, 12, "x"), Ok(4095));
        assert_eq!(
            fit_bits(4096, 12, "x"),
            Err(FieldOverflow {
                field: "x",
                value: 4096,
                max: 4095
            })
        );
        assert_eq!(fit_bits(63, 6, "x"), Ok(63));
        assert_eq!(
            fit_bits(64, 6, "x"),
            Err(FieldOverflow {
                field: "x",
                value: 64,
                max: 63
            })
        );
        assert_eq!(fit_bits(u64::MAX, 64, "x"), Ok(u64::MAX));
        assert_eq!(fit_bits(1, 1, "x"), Ok(1));
        assert_eq!(
            fit_bits(2, 1, "x"),
            Err(FieldOverflow {
                field: "x",
                value: 2,
                max: 1
            })
        );
    }

    /// The bug class these helpers exist to prevent: `as u16` silently wraps
    /// 65 540 down to 4, emitting a corrupt length. `fit_u16` rejects it.
    #[test]
    fn fit_u16_rejects_65540_that_as_u16_would_wrap_to_4() {
        assert_eq!(65540usize as u16, 4);
        assert_eq!(
            fit_u16(65_540, "x"),
            Err(FieldOverflow {
                field: "x",
                value: 65_540,
                max: 65_535
            })
        );
    }

    #[test]
    fn display_text_is_exact() {
        let err = FieldOverflow {
            field: "section_length",
            value: 4096,
            max: 4095,
        };
        assert_eq!(
            err.to_string(),
            "section_length = 4096 exceeds the field maximum 4095"
        );
    }
}
