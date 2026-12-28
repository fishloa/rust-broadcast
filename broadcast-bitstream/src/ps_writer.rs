//! RBSP bit writer shared by the H.264, H.265 and H.266 parameter-set
//! writers.
//!
//! Writes syntax fields MSB-first into a growable buffer, with the Exp-Golomb
//! codes of ITU-T H.264 §9.1 (the same `ue(v)`/`se(v)` mapping H.265 §9.2.1
//! and H.266 §9.2.1 use), `rbsp_trailing_bits()` (H.264 §7.3.2.11, H.265
//! §7.3.2.11, H.266 §7.3.2.16), `more_rbsp_data()` as the writer sees it, and
//! the emulation-prevention escape of the NAL unit wrapping (H.264 §7.3.1,
//! H.265 §7.3.1.2, H.266 §7.3.1.1).

use alloc::vec::Vec;
use broadcast_core::bits::BitBuf;
use broadcast_core::error::InvalidValue;

use crate::error::{Error, Result};
use crate::rbsp::escape;

/// `se(v)` code number factor: `2 * |value|` (H.264 §9.1.1 Table 9-3).
const SE_CODE_FACTOR: u64 = 2;

/// The `more_rbsp_data()` test (H.264 §7.2, H.265 §7.2, H.266 §7.2) over the
/// bits of an unescaped RBSP: more data follows when the bits after the
/// current position are not just the trailing `rbsp_stop_one_bit` and the
/// zero bits that align it.
pub(crate) fn more_rbsp_data(bits: &[u8], bit_pos: usize) -> bool {
    // `rbsp_stop_one_bit` is the last bit equal to 1 of the RBSP (it is
    // followed only by zero bits up to the end): more data follows when a 1
    // bit lies after the current position other than that last one.
    let last_one = bits
        .iter()
        .enumerate()
        .rev()
        .find_map(|(i, &b)| {
            (b != 0).then(|| {
                i * (u8::BITS as usize) + (u8::BITS as usize - 1 - b.trailing_zeros() as usize)
            })
        })
        .unwrap_or(0);
    last_one > bit_pos
}

/// A writer over the bits of one RBSP.
#[derive(Debug, Default)]
pub(crate) struct RbspWriter {
    bits: BitBuf,
}

impl RbspWriter {
    /// An empty writer.
    pub(crate) fn new() -> Self {
        Self {
            bits: BitBuf::new(),
        }
    }

    /// Bits written so far.
    pub(crate) fn bits_written(&self) -> usize {
        self.bits.bits_written()
    }

    fn bit_error(e: broadcast_core::bits::BitError) -> Error {
        match e {
            broadcast_core::bits::BitError::FieldOverflow(f) => Error::FieldOverflow(f),
            other => Error::InvalidInput(match other {
                broadcast_core::bits::BitError::InvalidValue(_) => "RBSP field width out of range",
                broadcast_core::bits::BitError::BufferTooShort(_) => "RBSP writer buffer too short",
                broadcast_core::bits::BitError::OutputBufferTooSmall(_) => {
                    "RBSP writer buffer too small"
                }
                _ => "RBSP write failed",
            }),
        }
    }

    /// `u(n)`: the low `n` bits of `value`, `0 < n <= 64`.
    pub(crate) fn bits(&mut self, value: u64, n: u32, what: &'static str) -> Result<()> {
        self.dynamic_bits(value, n, what)
    }

    /// `u(n)` with `n` from the data (a conditional field width), `0 <= n <= 64`.
    pub(crate) fn dynamic_bits(&mut self, value: u64, n: u32, what: &'static str) -> Result<()> {
        if n == 0 {
            return Err(Error::InvalidValue(InvalidValue::new(
                what,
                value,
                "a zero-width field has no syntax in the bitstream",
            )));
        }
        self.bits.write_field::<Error>(value, n, what)
    }

    /// `f(1)`/`u(1)` flag.
    pub(crate) fn flag(&mut self, value: bool, what: &'static str) -> Result<()> {
        self.bits.write_bool(value, what).map_err(Self::bit_error)
    }

    /// `u(8)` byte.
    pub(crate) fn byte(&mut self, value: u8, what: &'static str) -> Result<()> {
        self.bits
            .write_field::<Error>(u64::from(value), u8::BITS, what)
    }

    /// `ue(v)`.
    pub(crate) fn ue(&mut self, value: u64, what: &'static str) -> Result<()> {
        let Some(code) = value.checked_add(1) else {
            return Err(Error::InvalidValue(InvalidValue::new(
                what,
                value,
                "a ue(v) codeNum of 2^64-1 is outside the Exp-Golomb code (ITU-T H.264 §9.1)",
            )));
        };
        let len = u64::BITS - code.leading_zeros();
        let suffix = len
            .checked_sub(1)
            .ok_or(Error::InvalidInput("ue code length"))?;
        for _ in 0..suffix {
            self.bits.write_bool(false, what).map_err(Self::bit_error)?;
        }
        self.bits.write_field::<Error>(code, len, what)
    }

    /// `se(v)`.
    pub(crate) fn se(&mut self, value: i64, what: &'static str) -> Result<()> {
        let magnitude = value.unsigned_abs();
        let code = if value == 0 {
            0
        } else if value > 0 {
            magnitude
                .checked_mul(SE_CODE_FACTOR)
                .and_then(|v| v.checked_sub(1))
                .ok_or(Error::InvalidInput("se value out of range"))?
        } else {
            magnitude
                .checked_mul(SE_CODE_FACTOR)
                .ok_or(Error::InvalidInput("se value out of range"))?
        };
        self.ue(code, what)
    }

    /// `rbsp_trailing_bits()`: a `1` bit, then zero bits to the next byte.
    pub(crate) fn trailing_bits(&mut self) -> Result<()> {
        self.bits
            .write_bool(true, "rbsp_stop_one_bit")
            .map_err(Self::bit_error)?;
        self.bits.align_to_byte();
        Ok(())
    }

    /// Whole zero bytes after `rbsp_trailing_bits()`, as some encoders pad a
    /// NAL unit with (kept so a rewrite is byte-identical).
    pub(crate) fn trailing_zero_bytes(&mut self, count: u8) -> Result<()> {
        for _ in 0..count {
            self.byte(0, "trailing_zero_byte")?;
        }
        Ok(())
    }

    /// The RBSP bits written so far; the final partial byte is zero-padded.
    pub(crate) fn rbsp_bytes(&self) -> &[u8] {
        self.bits.as_bytes()
    }

    /// The escaped NAL body (emulation prevention applied).
    pub(crate) fn escaped_body(&self) -> Vec<u8> {
        escape(self.rbsp_bytes())
    }

    /// A NAL unit: the given header bytes, then the escaped RBSP.
    pub(crate) fn nal(&self, header: &[u8]) -> Vec<u8> {
        let body = self.escaped_body();
        let mut out = Vec::with_capacity(header.len() + body.len());
        out.extend_from_slice(header);
        out.extend(body);
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ue_codes_match_the_exp_golomb_tables() {
        // H.264 Table 9-1: `value` (codeNum/sum of codeNum), bit string as (word, bit length).
        let cases: [(u64, u16, u32); 7] = [
            (0, 0b1, 1),
            (1, 0b010, 3),
            (2, 0b011, 3),
            (3, 0b00100, 5),
            (4, 0b00101, 5),
            (5, 0b00110, 5),
            (6, 0b00111, 5),
        ];
        for (value, word, len) in cases {
            let mut w = RbspWriter::new();
            w.ue(value, "ue").unwrap();
            assert_eq!(w.bits_written(), len as usize, "value {value}");
            let byte = (word << (8 - len)) as u8;
            assert_eq!(w.rbsp_bytes()[0], byte, "value {value}");
            if len > 8 {
                assert_eq!(w.rbsp_bytes()[1], byte, "value {value}");
            }
        }
    }

    #[test]
    fn se_codes_match_table_9_3() {
        let cases: [(i64, u64); 7] = [(0, 0), (1, 1), (-1, 2), (2, 3), (-2, 4), (3, 5), (-3, 6)];
        for (value, code) in cases {
            let mut w = RbspWriter::new();
            w.se(value, "se").unwrap();
            let mut r = RbspWriter::new();
            r.ue(code, "ue").unwrap();
            assert_eq!(w.bits_written(), r.bits_written());
        }
    }
}
