//! Bit cursor for the AC-4 table of contents: `variable_bits(n)`
//! (ETSI TS 103 190-1 V1.4.1 §4.2.2, Table 3), the extendable fields and
//! `ac4_toc`'s trailing `byte_align`.
//!
//! `private/specs-md/etsi_ts_103_190_1_v01.04.01_ac4_part1.md` §4.2.2.

use crate::error::{Error, Result};
use broadcast_core::bits::BitReader;
use broadcast_core::error::{FieldOverflow, InvalidValue};

/// Largest `variable_bits(n)` value accepted. The fields it extends are counts,
/// indices and sizes of at most 16 bits or so; the bound keeps every sum and
/// shift a caller makes with the value inside its integer type, and ends a
/// forged run of continuation bits, since each one makes the value larger.
const VARIABLE_BITS_MAX_VALUE: u64 = (1 << 31) - 1;

/// A cursor over `ac4_toc()` bits (big-endian, MSB-first).
#[derive(Debug, Clone)]
pub(super) struct Cursor<'a> {
    reader: BitReader<'a>,
}

impl<'a> Cursor<'a> {
    /// Start at the first bit of `data`.
    pub(super) fn new(data: &'a [u8]) -> Self {
        Self {
            reader: BitReader::new(data),
        }
    }

    /// Bits consumed so far, counted from the start of `ac4_toc()`.
    pub(super) fn bits_read(&self) -> usize {
        self.reader.bits_read()
    }

    /// Read `n` bits (0..=64) as a `u64`.
    pub(super) fn bits(&mut self, n: u32, what: &'static str) -> Result<u64> {
        self.reader.read_bits(n, what).map_err(bit_error)
    }

    /// Read one bit as a `bool`.
    pub(super) fn flag(&mut self, what: &'static str) -> Result<bool> {
        self.reader.read_bool(what).map_err(bit_error)
    }

    /// Read `n` bits as a `u8` (the field must be at most 8 bits wide).
    pub(super) fn u8(&mut self, n: u32, what: &'static str) -> Result<u8> {
        let v = self.bits(n, what)?;
        u8::try_from(v)
            .map_err(|_| Error::FieldOverflow(FieldOverflow::new(what, v, u64::from(u8::MAX))))
    }

    /// Read `n` bits as a `u16` (the field must be at most 16 bits wide).
    pub(super) fn u16(&mut self, n: u32, what: &'static str) -> Result<u16> {
        let v = self.bits(n, what)?;
        u16::try_from(v)
            .map_err(|_| Error::FieldOverflow(FieldOverflow::new(what, v, u64::from(u16::MAX))))
    }

    /// `variable_bits(n_bits)` — Table 3 of ETSI TS 103 190-1 §4.2.2.
    ///
    /// ```text
    /// value = 0
    /// do {
    ///   value += read(n_bits)
    ///   if (b_read_more) { value <<= n_bits; value += (1 << n_bits); }
    /// } while (b_read_more)
    /// ```
    pub(super) fn variable_bits(&mut self, n_bits: u32, what: &'static str) -> Result<u64> {
        let mut value: u64 = 0;
        loop {
            value += self.bits(n_bits, what)?;
            if value > VARIABLE_BITS_MAX_VALUE {
                return Err(Error::InvalidValue(InvalidValue::new(
                    what,
                    value,
                    "variable_bits value exceeds 31 bits",
                )));
            }
            if !self.flag(what)? {
                return Ok(value);
            }
            value = (value << n_bits) + (1 << n_bits);
        }
    }

    /// Skip `n` bits (`reserved` fields and skipped byte runs).
    pub(super) fn skip(&mut self, n: usize, what: &'static str) -> Result<()> {
        self.reader.skip_bits(n, what).map_err(bit_error)
    }

    /// `byte_align`: advance to the next byte boundary, checking that the
    /// pad bits exist (Table 4).
    pub(super) fn byte_align(&mut self, what: &'static str) -> Result<()> {
        let byte_bits = u8::BITS as usize;
        let rem = self.bits_read() % byte_bits;
        if rem != 0 {
            let pad = byte_bits - rem;
            let have = self.reader.bits_remaining();
            if pad > have {
                return Err(Error::BufferTooShort(
                    broadcast_core::error::BufferTooShort::new(
                        (self.bits_read() + pad) / byte_bits,
                        self.bits_read() / byte_bits,
                        what,
                    ),
                ));
            }
            self.reader.align_to_byte();
        }
        Ok(())
    }

    /// Skip `n` whole bytes (`n * 8` bits), checked for overflow and length.
    pub(super) fn skip_bytes(&mut self, n: u64, what: &'static str) -> Result<()> {
        let bits = n.checked_mul(u64::from(u8::BITS)).ok_or_else(|| {
            Error::InvalidValue(InvalidValue::new(what, n, "byte count exceeds 64 bits"))
        })?;
        let bits = usize::try_from(bits).map_err(|_| {
            Error::InvalidValue(InvalidValue::new(what, n, "byte count exceeds usize"))
        })?;
        self.skip(bits, what)
    }
}

/// The shared error kinds `BitReader` reports, as this crate's error.
fn bit_error(e: broadcast_core::bits::BitError) -> Error {
    e.into_error::<Error>()
}

#[cfg(test)]
mod tests {
    use super::*;
    use broadcast_core::bits::BitBuf;

    const WIDTHS: [u32; 2] = [2, 3];

    fn encode(value: u64, n_bits: u32) -> alloc::vec::Vec<u8> {
        let mut groups = alloc::vec::Vec::new();
        let mut rest = value;
        loop {
            groups.push(rest & ((1 << n_bits) - 1));
            rest >>= n_bits;
            if rest == 0 {
                break;
            }
            rest -= 1;
        }
        let mut out = BitBuf::new();
        for (i, group) in groups.iter().enumerate().rev() {
            out.write_bits(*group, n_bits, "group").expect("group");
            out.write_bool(i != 0, "more").expect("more");
        }
        out.into_vec()
    }

    #[test]
    fn variable_bits_reads_every_value_up_to_its_bound_and_no_further() {
        for n_bits in WIDTHS {
            for value in (0..1000).chain([1 << 16, 1 << 30, VARIABLE_BITS_MAX_VALUE]) {
                let bytes = encode(value, n_bits);
                let read = Cursor::new(&bytes).variable_bits(n_bits, "v");
                assert_eq!(read.expect("within the bound"), value, "width {n_bits}");
            }
            for value in [VARIABLE_BITS_MAX_VALUE + 1, u64::from(u32::MAX), 1 << 40] {
                let bytes = encode(value, n_bits);
                assert!(
                    Cursor::new(&bytes).variable_bits(n_bits, "v").is_err(),
                    "{value} in groups of {n_bits}"
                );
            }
        }
    }

    #[test]
    fn a_stream_of_continuation_bits_ends_in_an_error() {
        for n_bits in WIDTHS {
            assert!(Cursor::new(&[0xFF; 64]).variable_bits(n_bits, "v").is_err());
        }
    }
}
