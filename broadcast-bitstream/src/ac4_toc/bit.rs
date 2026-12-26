//! Bit cursor for the AC-4 table of contents: `variable_bits(n)`
//! (ETSI TS 103 190-1 V1.4.1 §4.2.2, Table 3), the extendable fields and
//! `ac4_toc`'s trailing `byte_align`.
//!
//! `private/specs-md/etsi_ts_103_190_1_v01.04.01_ac4_part1.md` §4.2.2.

use crate::error::{Error, Result};
use alloc::vec::Vec;
use broadcast_core::bits::{BitBuf, BitReader};
use broadcast_core::error::{BufferTooShort, FieldOverflow, InvalidValue};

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

    /// `byte_align` (Table 4): read the bits up to the next byte boundary,
    /// counted from the start of the cursor, and return their value.
    pub(super) fn byte_align(&mut self, what: &'static str) -> Result<u8> {
        self.u8(bits_to_boundary(self.bits_read()), what)
    }

    /// Read `n` whole bytes from any bit position.
    pub(super) fn bytes(&mut self, n: u64, what: &'static str) -> Result<Vec<u8>> {
        let have = self.reader.bits_remaining() / BYTE_BITS;
        let n = usize::try_from(n)
            .ok()
            .filter(|n| *n <= have)
            .ok_or_else(|| {
                Error::BufferTooShort(BufferTooShort::new(
                    usize::try_from(n).unwrap_or(usize::MAX),
                    have,
                    what,
                ))
            })?;
        (0..n).map(|_| self.u8(u8::BITS, what)).collect()
    }

    /// Everything left: the bits up to the next byte boundary, then the whole
    /// bytes after it.
    pub(super) fn tail(&mut self, what: &'static str) -> Result<(u8, Vec<u8>)> {
        let lead = self.byte_align(what)?;
        let rest = self.reader.bits_remaining() / BYTE_BITS;
        Ok((lead, self.bytes(rest as u64, what)?))
    }

    /// Whether every bit has been read.
    pub(super) fn is_empty(&self) -> bool {
        self.reader.bits_remaining() == 0
    }

    /// A code whose all-ones value adds `variable_bits(ext)`.
    pub(super) fn extended(&mut self, code: Extended, what: &'static str) -> Result<u32> {
        let value = self.bits(code.bits, what)?;
        if value == code.marker() {
            small(value + self.variable_bits(code.extension, what)?, what)
        } else {
            small(value, what)
        }
    }

    /// A 2-bit count that is `variable_bits(2) + 4` when the bits are zero
    /// (`n_add_emdf_substreams`, `n_substreams`).
    pub(super) fn count_or_more(&mut self, what: &'static str) -> Result<u32> {
        let n = self.bits(COUNT_BITS, what)?;
        if n == 0 {
            small(self.variable_bits(COUNT_BITS, what)? + COUNT_BASE, what)
        } else {
            small(n, what)
        }
    }
}

/// Bits of a byte.
const BYTE_BITS: usize = u8::BITS as usize;
/// The 2-bit count of [`Cursor::count_or_more`] and the value its extension
/// starts at.
const COUNT_BITS: u32 = 2;
const COUNT_BASE: u64 = 4;

/// A fixed-width code whose all-ones value is extended by `variable_bits()`.
#[derive(Debug, Clone, Copy)]
pub(super) struct Extended {
    bits: u32,
    extension: u32,
}

impl Extended {
    pub(super) const fn new(bits: u32, extension: u32) -> Self {
        Self { bits, extension }
    }

    const fn marker(self) -> u64 {
        (1 << self.bits) - 1
    }
}

fn small(value: u64, what: &'static str) -> Result<u32> {
    u32::try_from(value)
        .map_err(|_| Error::FieldOverflow(FieldOverflow::new(what, value, u64::from(u32::MAX))))
}

/// Bits from `position` to the next byte boundary (0..=7).
fn bits_to_boundary(position: usize) -> u32 {
    (position.next_multiple_of(BYTE_BITS) - position) as u32
}

/// A value the syntax cannot carry in the place it is written to.
pub(super) fn inconsistent(what: &'static str, value: u64, why: &'static str) -> Error {
    Error::InvalidValue(InvalidValue::new(what, value, why))
}

/// Fail with [`inconsistent`] unless `ok`.
pub(super) fn ensure(ok: bool, what: &'static str, why: &'static str) -> Result<()> {
    if ok {
        Ok(())
    } else {
        Err(inconsistent(what, 0, why))
    }
}

/// The writing half of [`Cursor`]: every method is the inverse of the reader
/// of the same name.
#[derive(Debug, Default)]
pub(super) struct Sink {
    buf: BitBuf,
}

impl Sink {
    pub(super) fn bits(&mut self, value: u64, n: u32, what: &'static str) -> Result<()> {
        if (value, n) == (0, 0) {
            return Ok(());
        }
        self.buf.write_field(value, n, what)
    }

    pub(super) fn flag(&mut self, value: bool, what: &'static str) -> Result<()> {
        self.bits(u64::from(value), 1, what)
    }

    pub(super) fn variable_bits(
        &mut self,
        value: u64,
        n_bits: u32,
        what: &'static str,
    ) -> Result<()> {
        if value > VARIABLE_BITS_MAX_VALUE {
            return Err(inconsistent(
                what,
                value,
                "variable_bits value exceeds 31 bits",
            ));
        }
        let mut groups = 1;
        let mut base = 0u64;
        while value - base >= 1 << (groups * n_bits) {
            base += 1 << (groups * n_bits);
            groups += 1;
        }
        let digits = value - base;
        for left in (0..groups).rev() {
            let group = (digits >> (left * n_bits)) % (1 << n_bits);
            self.bits(group, n_bits, what)?;
            self.flag(left != 0, what)?;
        }
        Ok(())
    }

    pub(super) fn extended(
        &mut self,
        value: u32,
        code: Extended,
        what: &'static str,
    ) -> Result<()> {
        let value = u64::from(value);
        match value.checked_sub(code.marker()) {
            Some(rest) => {
                self.bits(code.marker(), code.bits, what)?;
                self.variable_bits(rest, code.extension, what)
            }
            None => self.bits(value, code.bits, what),
        }
    }

    pub(super) fn count_or_more(&mut self, count: usize, what: &'static str) -> Result<()> {
        let count = count as u64;
        match count.checked_sub(COUNT_BASE) {
            Some(rest) => {
                self.bits(0, COUNT_BITS, what)?;
                self.variable_bits(rest, COUNT_BITS, what)
            }
            None if count == 0 => Err(inconsistent(what, count, "the count cannot be zero")),
            None => self.bits(count, COUNT_BITS, what),
        }
    }

    pub(super) fn byte_align(&mut self, padding: u8, what: &'static str) -> Result<()> {
        let n = bits_to_boundary(self.buf.bits_written());
        self.bits(u64::from(padding), n, what)
    }

    pub(super) fn bytes(&mut self, bytes: &[u8], what: &'static str) -> Result<()> {
        if self.buf.is_byte_aligned() {
            return self.buf.write_bytes(bytes, what).map_err(bit_error);
        }
        for byte in bytes {
            self.bits(u64::from(*byte), u8::BITS, what)?;
        }
        Ok(())
    }

    pub(super) fn bits_written(&self) -> usize {
        self.buf.bits_written()
    }

    pub(super) fn into_vec(self) -> Vec<u8> {
        self.buf.into_vec()
    }
}

/// Up to `N` bytes held inline, so the element that carries them stays `Copy`.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct InlineBytes<const N: usize> {
    bytes: [u8; N],
    len: u8,
}

impl<const N: usize> InlineBytes<N> {
    pub(super) fn read(c: &mut Cursor<'_>, len: u8, what: &'static str) -> Result<Self> {
        let mut bytes = [0; N];
        let slots = bytes.get_mut(..usize::from(len)).ok_or_else(|| {
            Error::FieldOverflow(FieldOverflow::new(what, u64::from(len), N as u64))
        })?;
        for slot in slots {
            *slot = c.u8(u8::BITS, what)?;
        }
        Ok(Self { bytes, len })
    }

    pub(super) fn as_slice(&self) -> &[u8] {
        self.bytes.get(..usize::from(self.len)).unwrap_or(&[])
    }
}

impl<const N: usize> core::fmt::Debug for InlineBytes<N> {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        self.as_slice().fmt(f)
    }
}

#[cfg(feature = "serde")]
impl<const N: usize> serde::Serialize for InlineBytes<N> {
    fn serialize<S: serde::Serializer>(&self, s: S) -> core::result::Result<S::Ok, S::Error> {
        serde::Serialize::serialize(self.as_slice(), s)
    }
}

/// The shared error kinds `BitReader` reports, as this crate's error.
fn bit_error(e: broadcast_core::bits::BitError) -> Error {
    e.into_error::<Error>()
}

#[cfg(test)]
mod tests {
    use super::*;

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

    #[test]
    fn the_writer_agrees_with_the_independent_encoder_at_every_boundary() {
        for n_bits in WIDTHS {
            let mut edges = alloc::vec![VARIABLE_BITS_MAX_VALUE];
            let mut first = 0u64;
            for group in 1..=(30 / n_bits) {
                first += 1 << (group * n_bits);
                edges.extend([first - 1, first, first + 1]);
            }
            for value in (0..1000).chain(edges) {
                if value > VARIABLE_BITS_MAX_VALUE {
                    continue;
                }
                let mut sink = Sink::default();
                sink.variable_bits(value, n_bits, "v").expect("in range");
                assert_eq!(
                    sink.into_vec(),
                    encode(value, n_bits),
                    "{value} in groups of {n_bits}"
                );
            }
            assert!(
                Sink::default()
                    .variable_bits(VARIABLE_BITS_MAX_VALUE + 1, n_bits, "v")
                    .is_err()
            );
        }
    }

    #[test]
    fn a_byte_run_longer_than_the_data_is_refused_before_it_is_read() {
        let mut c = Cursor::new(&[0; 4]);
        c.flag("one bit").expect("a bit");
        assert!(c.bytes(4, "run").is_err());
        assert!(c.bytes(u64::MAX, "run").is_err());
        assert_eq!(c.bytes(3, "run").expect("three bytes"), [0; 3]);
    }
}
