//! Bit cursor for the AC-4 table of contents: `variable_bits(n)`
//! (ETSI TS 103 190-1 V1.4.1 §4.2.2, Table 3), the extendable fields and
//! `ac4_toc`'s trailing `byte_align`.
//!
//! `private/specs-md/etsi_ts_103_190_1_v01.04.01_ac4_part1.md` §4.2.2.

use crate::error::{Error, Result};
use broadcast_core::bits::BitReader;
use broadcast_core::error::{FieldOverflow, InvalidValue};

/// Depth cap on one `variable_bits(n)` value. Each group consumes `n + 1`
/// bits (3..=4), so a real field is a few groups; a forged stream of all
/// continuation bits would otherwise shift without bound and overflow.
const VARIABLE_BITS_MAX_GROUPS: u32 = 24;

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
        for _ in 0..VARIABLE_BITS_MAX_GROUPS {
            let chunk = self.bits(n_bits, what)?;
            let headroom = value
                .checked_add(chunk)
                .ok_or_else(|| overflow(what, value))?;
            if !self.flag(what)? {
                return Ok(headroom);
            }
            let shifted = headroom
                .checked_shl(n_bits)
                .and_then(|v| v.checked_add(1u64 << n_bits))
                .ok_or_else(|| overflow(what, value))?;
            value = shifted;
        }
        Err(Error::InvalidValue(InvalidValue::new(
            what,
            u64::from(VARIABLE_BITS_MAX_GROUPS),
            "variable_bits continuation exceeds the depth bound",
        )))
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

fn overflow(what: &'static str, value: u64) -> Error {
    Error::InvalidValue(InvalidValue::new(
        what,
        value,
        "variable_bits value exceeds 64 bits",
    ))
}

/// The shared error kinds `BitReader` reports, as this crate's error.
fn bit_error(e: broadcast_core::bits::BitError) -> Error {
    e.into_error::<Error>()
}
