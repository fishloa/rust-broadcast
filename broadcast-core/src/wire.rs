//! Wire field I/O shared by every parser and serializer (audit r04-O5): one
//! bounds check, so the per-width readers cannot drift apart. Every addition
//! is checked (no wrap on a hostile cursor).
//!
//! # Convention
//!
//! Every read and write is **checked** and returns a typed error; none
//! panics on short input:
//!
//! - [`Reader`] is a cursor over a borrowed byte slice: big-endian
//!   (`u16`, `u24`, `i32`, …, the wire default), little-endian (`u16_le`,
//!   `i24_le`, …), signed and 24/48-bit forms, sub-slices, fixed arrays and
//!   four-character codes, each a [`BufferTooShort`] naming the field when
//!   the input ends;
//! - [`Writer`] is the matching cursor over a caller-sized output buffer,
//!   each write an [`OutputBufferTooSmall`] when it does not fit, and a
//!   24-bit write a [`FieldOverflow`] for a value wider than the field;
//! - [`field`] borrows a fixed-size array at an absolute offset, so a header
//!   read once and then picked apart with constant indices is bounds-checked
//!   by its type.
//!
//! The free functions [`take`], `read_*` and `be_*` are the same checked
//! reads in cursor-as-`&mut usize` form. The `*_at` functions at the end of
//! this module index without a check and panic on short input; they are
//! being retired crate by crate and new code does not use them.
//!
//! The checked forms return the shared error kinds, so a caller converts
//! them into its own error type through the `#[from]` wrapper every wire
//! crate declares.

use crate::error::{BufferTooShort, FieldOverflow, OutputBufferTooSmall};

/// Byte width of the 24-bit fields (ISO/IEC 14496-12:2026 `size` prefixes,
/// `esds` lengths).
pub const U24_LEN: usize = 3;
/// Byte width of the 48-bit `hvcC` `general_constraint_indicator_flags`.
const U48_LEN: usize = 6;

/// Take the next `n` bytes at `*cursor`, advancing it. `BufferTooShort` (with the
/// byte count needed) if fewer remain.
pub fn take<'a>(
    bytes: &'a [u8],
    cursor: &mut usize,
    n: usize,
    what: &'static str,
) -> Result<&'a [u8], BufferTooShort> {
    let end = cursor.saturating_add(n);
    let slice = bytes.get(*cursor..end).ok_or(BufferTooShort {
        need: end,
        have: bytes.len(),
        what,
    })?;
    *cursor = end;
    Ok(slice)
}

/// Read one byte at `*cursor`, advancing it.
pub fn read_u8(bytes: &[u8], cursor: &mut usize, what: &'static str) -> Result<u8, BufferTooShort> {
    Ok(take(bytes, cursor, 1, what)?[0])
}

/// Read a big-endian `u16` at `*cursor`, advancing it.
pub fn read_u16(
    bytes: &[u8],
    cursor: &mut usize,
    what: &'static str,
) -> Result<u16, BufferTooShort> {
    let b = take(bytes, cursor, core::mem::size_of::<u16>(), what)?;
    let mut arr = [0u8; core::mem::size_of::<u16>()];
    arr.copy_from_slice(b);
    Ok(u16::from_be_bytes(arr))
}

/// Read a big-endian `u32` at `*cursor`, advancing it.
pub fn read_u32(
    bytes: &[u8],
    cursor: &mut usize,
    what: &'static str,
) -> Result<u32, BufferTooShort> {
    let b = take(bytes, cursor, core::mem::size_of::<u32>(), what)?;
    let mut arr = [0u8; core::mem::size_of::<u32>()];
    arr.copy_from_slice(b);
    Ok(u32::from_be_bytes(arr))
}

/// Read a 48-bit big-endian value at `*cursor`, advancing it (the `hvcC`
/// `general_constraint_indicator_flags`).
pub fn read_u48(
    bytes: &[u8],
    cursor: &mut usize,
    what: &'static str,
) -> Result<u64, BufferTooShort> {
    let b = take(bytes, cursor, U48_LEN, what)?;
    Ok(b.iter()
        .fold(0u64, |acc, &x| (acc << u8::BITS) | u64::from(x)))
}

/// A big-endian `u16` at absolute offset `off`.
pub fn be_u16(bytes: &[u8], off: usize, what: &'static str) -> Result<u16, BufferTooShort> {
    let mut cursor = off;
    read_u16(bytes, &mut cursor, what)
}

/// A big-endian `u32` at absolute offset `off`.
pub fn be_u32(bytes: &[u8], off: usize, what: &'static str) -> Result<u32, BufferTooShort> {
    let mut cursor = off;
    read_u32(bytes, &mut cursor, what)
}

/// A big-endian `u64` at absolute offset `off` (the ISOBMFF version-1 64-bit
/// `creation_time`/`modification_time`/`duration` fields). `BufferTooShort`
/// instead of a panic when fewer than 8 bytes remain at `off`.
pub fn be_u64(bytes: &[u8], off: usize, what: &'static str) -> Result<u64, BufferTooShort> {
    let mut cursor = off;
    let b = take(bytes, &mut cursor, core::mem::size_of::<u64>(), what)?;
    Ok(b.iter()
        .fold(0u64, |acc, &x| (acc << u8::BITS) | u64::from(x)))
}

/// Byte width of a four-character code.
const FOURCC_BYTES: usize = core::mem::size_of::<u32>();
/// Bits a 24-bit field is shifted up by to put its sign bit at bit 31.
const I24_SIGN_SHIFT: u32 = u32::BITS - (U24_LEN as u32 * u8::BITS);

/// The `N` bytes at absolute offset `off` of `bytes`, as a fixed-size array.
///
/// # Errors
/// [`BufferTooShort`] naming `what` when fewer than `N` bytes remain at
/// `off` (`need` is `off + N`, saturating).
pub fn field<'a, const N: usize>(
    bytes: &'a [u8],
    off: usize,
    what: &'static str,
) -> Result<&'a [u8; N], BufferTooShort> {
    Reader::at(bytes, off).array::<N>(what)
}

/// A checked cursor over a borrowed byte slice.
///
/// Every read advances the cursor on success and leaves it unchanged on
/// failure; a read past the end is a [`BufferTooShort`] whose `need` is the
/// absolute end of the field (saturating) and whose `have` is the slice
/// length.
#[derive(Debug, Clone)]
pub struct Reader<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> Reader<'a> {
    /// A cursor at the first byte of `bytes`.
    #[must_use]
    pub const fn new(bytes: &'a [u8]) -> Self {
        Self { bytes, pos: 0 }
    }

    /// A cursor at absolute offset `pos` of `bytes`. A `pos` past the end is
    /// allowed: the first read reports it.
    #[must_use]
    pub const fn at(bytes: &'a [u8], pos: usize) -> Self {
        Self { bytes, pos }
    }

    /// The absolute offset of the next byte read.
    #[must_use]
    pub const fn position(&self) -> usize {
        self.pos
    }

    /// Bytes left after the cursor (zero once it is at or past the end).
    #[must_use]
    pub const fn remaining(&self) -> usize {
        self.bytes.len().saturating_sub(self.pos)
    }

    /// The next `n` bytes.
    ///
    /// # Errors
    /// [`BufferTooShort`] naming `what` when fewer than `n` remain.
    pub fn bytes(&mut self, n: usize, what: &'static str) -> Result<&'a [u8], BufferTooShort> {
        take(self.bytes, &mut self.pos, n, what)
    }

    /// The next `N` bytes as a fixed-size array.
    ///
    /// # Errors
    /// [`BufferTooShort`] naming `what` when fewer than `N` remain.
    pub fn array<const N: usize>(
        &mut self,
        what: &'static str,
    ) -> Result<&'a [u8; N], BufferTooShort> {
        let slice = self.bytes(N, what)?;
        slice.first_chunk::<N>().ok_or(BufferTooShort {
            need: self.pos,
            have: self.bytes.len(),
            what,
        })
    }

    /// Advance past `n` bytes.
    ///
    /// # Errors
    /// [`BufferTooShort`] naming `what` when fewer than `n` remain.
    pub fn skip(&mut self, n: usize, what: &'static str) -> Result<(), BufferTooShort> {
        self.bytes(n, what).map(|_| ())
    }

    /// Every byte after the cursor (empty at or past the end); the cursor
    /// moves to the end.
    pub fn rest(&mut self) -> &'a [u8] {
        let rest = self.bytes.get(self.pos..).unwrap_or_default();
        self.pos = self.pos.max(self.bytes.len());
        rest
    }

    /// A four-character code (the raw four bytes, not a number).
    ///
    /// # Errors
    /// [`BufferTooShort`] naming `what` when fewer than four bytes remain.
    pub fn fourcc(&mut self, what: &'static str) -> Result<[u8; FOURCC_BYTES], BufferTooShort> {
        self.array::<FOURCC_BYTES>(what).copied()
    }

    /// An unsigned byte.
    ///
    /// # Errors
    /// [`BufferTooShort`] naming `what` at the end of the input.
    pub fn u8(&mut self, what: &'static str) -> Result<u8, BufferTooShort> {
        self.array::<1>(what).map(|&[b]| b)
    }

    /// A signed byte.
    ///
    /// # Errors
    /// [`BufferTooShort`] naming `what` at the end of the input.
    pub fn i8(&mut self, what: &'static str) -> Result<i8, BufferTooShort> {
        self.array::<1>(what).map(|b| i8::from_be_bytes(*b))
    }

    /// A big-endian `u16`.
    ///
    /// # Errors
    /// [`BufferTooShort`] naming `what` when fewer than two bytes remain.
    pub fn u16(&mut self, what: &'static str) -> Result<u16, BufferTooShort> {
        self.array(what).map(|b| u16::from_be_bytes(*b))
    }

    /// A big-endian 24-bit unsigned value, widened to `u32`.
    ///
    /// # Errors
    /// [`BufferTooShort`] naming `what` when fewer than three bytes remain.
    pub fn u24(&mut self, what: &'static str) -> Result<u32, BufferTooShort> {
        self.array::<U24_LEN>(what)
            .map(|&[b0, b1, b2]| u32::from_be_bytes([0, b0, b1, b2]))
    }

    /// A big-endian `u32`.
    ///
    /// # Errors
    /// [`BufferTooShort`] naming `what` when fewer than four bytes remain.
    pub fn u32(&mut self, what: &'static str) -> Result<u32, BufferTooShort> {
        self.array(what).map(|b| u32::from_be_bytes(*b))
    }

    /// A big-endian 48-bit unsigned value, widened to `u64`.
    ///
    /// # Errors
    /// [`BufferTooShort`] naming `what` when fewer than six bytes remain.
    pub fn u48(&mut self, what: &'static str) -> Result<u64, BufferTooShort> {
        self.array::<U48_LEN>(what).map(|b| {
            b.iter()
                .fold(0u64, |acc, &x| (acc << u8::BITS) | u64::from(x))
        })
    }

    /// A big-endian `u64`.
    ///
    /// # Errors
    /// [`BufferTooShort`] naming `what` when fewer than eight bytes remain.
    pub fn u64(&mut self, what: &'static str) -> Result<u64, BufferTooShort> {
        self.array(what).map(|b| u64::from_be_bytes(*b))
    }

    /// A big-endian `i16`.
    ///
    /// # Errors
    /// [`BufferTooShort`] naming `what` when fewer than two bytes remain.
    pub fn i16(&mut self, what: &'static str) -> Result<i16, BufferTooShort> {
        self.array(what).map(|b| i16::from_be_bytes(*b))
    }

    /// A big-endian two's-complement 24-bit value, sign-extended to `i32`.
    ///
    /// # Errors
    /// [`BufferTooShort`] naming `what` when fewer than three bytes remain.
    pub fn i24(&mut self, what: &'static str) -> Result<i32, BufferTooShort> {
        self.u24(what).map(sign_extend_24)
    }

    /// A big-endian `i32`.
    ///
    /// # Errors
    /// [`BufferTooShort`] naming `what` when fewer than four bytes remain.
    pub fn i32(&mut self, what: &'static str) -> Result<i32, BufferTooShort> {
        self.array(what).map(|b| i32::from_be_bytes(*b))
    }

    /// A big-endian `i64`.
    ///
    /// # Errors
    /// [`BufferTooShort`] naming `what` when fewer than eight bytes remain.
    pub fn i64(&mut self, what: &'static str) -> Result<i64, BufferTooShort> {
        self.array(what).map(|b| i64::from_be_bytes(*b))
    }

    /// A little-endian `u16`.
    ///
    /// # Errors
    /// [`BufferTooShort`] naming `what` when fewer than two bytes remain.
    pub fn u16_le(&mut self, what: &'static str) -> Result<u16, BufferTooShort> {
        self.array(what).map(|b| u16::from_le_bytes(*b))
    }

    /// A little-endian 24-bit unsigned value, widened to `u32`.
    ///
    /// # Errors
    /// [`BufferTooShort`] naming `what` when fewer than three bytes remain.
    pub fn u24_le(&mut self, what: &'static str) -> Result<u32, BufferTooShort> {
        self.array::<U24_LEN>(what)
            .map(|&[b0, b1, b2]| u32::from_le_bytes([b0, b1, b2, 0]))
    }

    /// A little-endian `u32`.
    ///
    /// # Errors
    /// [`BufferTooShort`] naming `what` when fewer than four bytes remain.
    pub fn u32_le(&mut self, what: &'static str) -> Result<u32, BufferTooShort> {
        self.array(what).map(|b| u32::from_le_bytes(*b))
    }

    /// A little-endian `u64`.
    ///
    /// # Errors
    /// [`BufferTooShort`] naming `what` when fewer than eight bytes remain.
    pub fn u64_le(&mut self, what: &'static str) -> Result<u64, BufferTooShort> {
        self.array(what).map(|b| u64::from_le_bytes(*b))
    }

    /// A little-endian `i16`.
    ///
    /// # Errors
    /// [`BufferTooShort`] naming `what` when fewer than two bytes remain.
    pub fn i16_le(&mut self, what: &'static str) -> Result<i16, BufferTooShort> {
        self.array(what).map(|b| i16::from_le_bytes(*b))
    }

    /// A little-endian two's-complement 24-bit value, sign-extended to `i32`.
    ///
    /// # Errors
    /// [`BufferTooShort`] naming `what` when fewer than three bytes remain.
    pub fn i24_le(&mut self, what: &'static str) -> Result<i32, BufferTooShort> {
        self.u24_le(what).map(sign_extend_24)
    }

    /// A little-endian `i32`.
    ///
    /// # Errors
    /// [`BufferTooShort`] naming `what` when fewer than four bytes remain.
    pub fn i32_le(&mut self, what: &'static str) -> Result<i32, BufferTooShort> {
        self.array(what).map(|b| i32::from_le_bytes(*b))
    }

    /// A little-endian `i64`.
    ///
    /// # Errors
    /// [`BufferTooShort`] naming `what` when fewer than eight bytes remain.
    pub fn i64_le(&mut self, what: &'static str) -> Result<i64, BufferTooShort> {
        self.array(what).map(|b| i64::from_le_bytes(*b))
    }
}

/// The low 24 bits of `raw` as a two's-complement value.
const fn sign_extend_24(raw: u32) -> i32 {
    (raw << I24_SIGN_SHIFT).cast_signed() >> I24_SIGN_SHIFT
}

/// The three low bytes of `value`, after checking it fits an unsigned 24-bit
/// field.
fn u24_bytes(value: u32, field: &'static str) -> Result<[u8; U24_LEN], FieldOverflow> {
    let fitted = crate::len::fit_bits(u64::from(value), U24_LEN as u32 * u8::BITS, field)?;
    let [.., b0, b1, b2] = fitted.to_be_bytes();
    Ok([b0, b1, b2])
}

/// The three low bytes of `value`, after checking it fits a signed 24-bit
/// field (`-2^23 ..= 2^23 - 1`); an out-of-range value is a [`FieldOverflow`]
/// carrying its magnitude and the field's positive maximum.
fn i24_bytes(value: i32, field: &'static str) -> Result<[u8; U24_LEN], FieldOverflow> {
    if sign_extend_24(value.cast_unsigned()) != value {
        return Err(FieldOverflow {
            field,
            value: u64::from(value.unsigned_abs()),
            max: u64::from(I24_MAX),
        });
    }
    let [_, b0, b1, b2] = value.to_be_bytes();
    Ok([b0, b1, b2])
}

/// The largest value of a signed 24-bit field.
const I24_MAX: u32 = u32::MAX >> (I24_SIGN_SHIFT + 1);

/// A checked cursor over a caller-sized output buffer.
///
/// Every write advances the cursor on success and leaves the buffer and the
/// cursor unchanged on failure; a write past the end is an
/// [`OutputBufferTooSmall`] whose `need` is the absolute end of the field
/// (saturating) and whose `have` is the buffer length.
#[derive(Debug)]
pub struct Writer<'a> {
    buf: &'a mut [u8],
    pos: usize,
}

impl<'a> Writer<'a> {
    /// A cursor at the first byte of `buf`.
    #[must_use]
    pub fn new(buf: &'a mut [u8]) -> Self {
        Self { buf, pos: 0 }
    }

    /// A cursor at absolute offset `pos` of `buf`. A `pos` past the end is
    /// allowed: the first write reports it.
    #[must_use]
    pub fn at(buf: &'a mut [u8], pos: usize) -> Self {
        Self { buf, pos }
    }

    /// The absolute offset of the next byte written.
    #[must_use]
    pub const fn position(&self) -> usize {
        self.pos
    }

    /// Bytes left after the cursor (zero once it is at or past the end).
    #[must_use]
    pub const fn remaining(&self) -> usize {
        self.buf.len().saturating_sub(self.pos)
    }

    /// Copy `bytes` at the cursor.
    ///
    /// # Errors
    /// [`OutputBufferTooSmall`] when fewer than `bytes.len()` bytes remain.
    pub fn bytes(&mut self, bytes: &[u8]) -> Result<(), OutputBufferTooSmall> {
        let end = self.pos.saturating_add(bytes.len());
        let have = self.buf.len();
        let slot = self
            .buf
            .get_mut(self.pos..end)
            .ok_or(OutputBufferTooSmall { need: end, have })?;
        slot.copy_from_slice(bytes);
        self.pos = end;
        Ok(())
    }

    /// A four-character code (the raw four bytes).
    ///
    /// # Errors
    /// [`OutputBufferTooSmall`] when fewer than four bytes remain.
    pub fn fourcc(&mut self, code: [u8; FOURCC_BYTES]) -> Result<(), OutputBufferTooSmall> {
        self.bytes(&code)
    }

    /// An unsigned byte.
    ///
    /// # Errors
    /// [`OutputBufferTooSmall`] at the end of the buffer.
    pub fn u8(&mut self, value: u8) -> Result<(), OutputBufferTooSmall> {
        self.bytes(&[value])
    }

    /// A signed byte.
    ///
    /// # Errors
    /// [`OutputBufferTooSmall`] at the end of the buffer.
    pub fn i8(&mut self, value: i8) -> Result<(), OutputBufferTooSmall> {
        self.bytes(&value.to_be_bytes())
    }

    /// A big-endian `u16`.
    ///
    /// # Errors
    /// [`OutputBufferTooSmall`] when fewer than two bytes remain.
    pub fn u16(&mut self, value: u16) -> Result<(), OutputBufferTooSmall> {
        self.bytes(&value.to_be_bytes())
    }

    /// A big-endian 24-bit unsigned field.
    ///
    /// # Errors
    /// [`FieldOverflow`] naming `field` when `value` needs more than 24 bits;
    /// [`OutputBufferTooSmall`] when fewer than three bytes remain.
    pub fn u24<E>(&mut self, value: u32, field: &'static str) -> Result<(), E>
    where
        E: From<FieldOverflow> + From<OutputBufferTooSmall>,
    {
        let bytes = u24_bytes(value, field)?;
        Ok(self.bytes(&bytes)?)
    }

    /// A big-endian `u32`.
    ///
    /// # Errors
    /// [`OutputBufferTooSmall`] when fewer than four bytes remain.
    pub fn u32(&mut self, value: u32) -> Result<(), OutputBufferTooSmall> {
        self.bytes(&value.to_be_bytes())
    }

    /// A big-endian `u64`.
    ///
    /// # Errors
    /// [`OutputBufferTooSmall`] when fewer than eight bytes remain.
    pub fn u64(&mut self, value: u64) -> Result<(), OutputBufferTooSmall> {
        self.bytes(&value.to_be_bytes())
    }

    /// A big-endian `i16`.
    ///
    /// # Errors
    /// [`OutputBufferTooSmall`] when fewer than two bytes remain.
    pub fn i16(&mut self, value: i16) -> Result<(), OutputBufferTooSmall> {
        self.bytes(&value.to_be_bytes())
    }

    /// A big-endian two's-complement 24-bit field.
    ///
    /// # Errors
    /// [`FieldOverflow`] naming `field` when `value` is outside
    /// `-2^23 ..= 2^23 - 1`; [`OutputBufferTooSmall`] when fewer than three
    /// bytes remain.
    pub fn i24<E>(&mut self, value: i32, field: &'static str) -> Result<(), E>
    where
        E: From<FieldOverflow> + From<OutputBufferTooSmall>,
    {
        let bytes = i24_bytes(value, field)?;
        Ok(self.bytes(&bytes)?)
    }

    /// A big-endian `i32`.
    ///
    /// # Errors
    /// [`OutputBufferTooSmall`] when fewer than four bytes remain.
    pub fn i32(&mut self, value: i32) -> Result<(), OutputBufferTooSmall> {
        self.bytes(&value.to_be_bytes())
    }

    /// A big-endian `i64`.
    ///
    /// # Errors
    /// [`OutputBufferTooSmall`] when fewer than eight bytes remain.
    pub fn i64(&mut self, value: i64) -> Result<(), OutputBufferTooSmall> {
        self.bytes(&value.to_be_bytes())
    }

    /// A little-endian `u16`.
    ///
    /// # Errors
    /// [`OutputBufferTooSmall`] when fewer than two bytes remain.
    pub fn u16_le(&mut self, value: u16) -> Result<(), OutputBufferTooSmall> {
        self.bytes(&value.to_le_bytes())
    }

    /// A little-endian `u32`.
    ///
    /// # Errors
    /// [`OutputBufferTooSmall`] when fewer than four bytes remain.
    pub fn u32_le(&mut self, value: u32) -> Result<(), OutputBufferTooSmall> {
        self.bytes(&value.to_le_bytes())
    }

    /// A little-endian `u64`.
    ///
    /// # Errors
    /// [`OutputBufferTooSmall`] when fewer than eight bytes remain.
    pub fn u64_le(&mut self, value: u64) -> Result<(), OutputBufferTooSmall> {
        self.bytes(&value.to_le_bytes())
    }

    /// A little-endian `i16`.
    ///
    /// # Errors
    /// [`OutputBufferTooSmall`] when fewer than two bytes remain.
    pub fn i16_le(&mut self, value: i16) -> Result<(), OutputBufferTooSmall> {
        self.bytes(&value.to_le_bytes())
    }

    /// A little-endian `i32`.
    ///
    /// # Errors
    /// [`OutputBufferTooSmall`] when fewer than four bytes remain.
    pub fn i32_le(&mut self, value: i32) -> Result<(), OutputBufferTooSmall> {
        self.bytes(&value.to_le_bytes())
    }

    /// A little-endian `i64`.
    ///
    /// # Errors
    /// [`OutputBufferTooSmall`] when fewer than eight bytes remain.
    pub fn i64_le(&mut self, value: i64) -> Result<(), OutputBufferTooSmall> {
        self.bytes(&value.to_le_bytes())
    }
}

// ---------------------------------------------------------------------------
// Unchecked field readers (the caller's guard covers the offset)
// ---------------------------------------------------------------------------

/// A big-endian `u16` at `off`, the caller having already proved 2 bytes are
/// there.
pub fn u16_at(bytes: &[u8], off: usize) -> u16 {
    let mut field = [0u8; core::mem::size_of::<u16>()];
    field.copy_from_slice(&bytes[off..off + core::mem::size_of::<u16>()]);
    u16::from_be_bytes(field)
}

/// A big-endian `i16` at `off`, the caller having already proved 2 bytes are
/// there.
pub fn i16_at(bytes: &[u8], off: usize) -> i16 {
    let mut field = [0u8; core::mem::size_of::<i16>()];
    field.copy_from_slice(&bytes[off..off + core::mem::size_of::<i16>()]);
    i16::from_be_bytes(field)
}

/// A big-endian 24-bit value at `off`, widened to `u32`, the caller having
/// already proved 3 bytes are there.
pub fn u24_at(bytes: &[u8], off: usize) -> u32 {
    let mut field = [0u8; core::mem::size_of::<u32>()];
    field[core::mem::size_of::<u32>() - U24_LEN..].copy_from_slice(&bytes[off..off + U24_LEN]);
    u32::from_be_bytes(field)
}

/// A big-endian `u32` at `off`, the caller having already proved 4 bytes are
/// there.
pub fn u32_at(bytes: &[u8], off: usize) -> u32 {
    let mut field = [0u8; core::mem::size_of::<u32>()];
    field.copy_from_slice(&bytes[off..off + core::mem::size_of::<u32>()]);
    u32::from_be_bytes(field)
}

/// A big-endian `i32` at `off` (a transformation-matrix coefficient), the
/// caller having already proved 4 bytes are there.
pub fn i32_at(bytes: &[u8], off: usize) -> i32 {
    let mut field = [0u8; core::mem::size_of::<i32>()];
    field.copy_from_slice(&bytes[off..off + core::mem::size_of::<i32>()]);
    i32::from_be_bytes(field)
}

/// A big-endian `u64` at `off`, the caller having already proved 8 bytes are
/// there.
pub fn u64_at(bytes: &[u8], off: usize) -> u64 {
    let mut field = [0u8; core::mem::size_of::<u64>()];
    field.copy_from_slice(&bytes[off..off + core::mem::size_of::<u64>()]);
    u64::from_be_bytes(field)
}

/// A four-character code at `off` (the raw 4 bytes, not a number), the caller
/// having already proved 4 bytes are there.
pub fn fourcc_at(bytes: &[u8], off: usize) -> [u8; core::mem::size_of::<u32>()] {
    let mut field = [0u8; core::mem::size_of::<u32>()];
    field.copy_from_slice(&bytes[off..off + core::mem::size_of::<u32>()]);
    field
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exact_ok_short_err() {
        let b = [0u8, 0, 1, 2, 3, 4, 5, 6, 7, 8];
        assert_eq!(be_u64(&b, 2, "t").unwrap(), 0x0102_0304_0506_0708);
        assert!(matches!(
            be_u64(&b, 3, "t"),
            Err(BufferTooShort {
                need: 11,
                have: 10,
                what: "t"
            })
        ));
        assert!(matches!(
            be_u64(&b, usize::MAX, "t"),
            Err(BufferTooShort {
                need: usize::MAX,
                ..
            })
        ));
    }

    #[test]
    fn readers_read_at_their_offsets() {
        let b = [0x12, 0x34, 0x56, 0x78];
        assert_eq!(be_u16(&b, 0, "t").unwrap(), 0x1234);
        assert_eq!(be_u32(&b, 0, "t").unwrap(), 0x1234_5678);
        assert_eq!(u16_at(&b, 2), 0x5678);
        assert_eq!(u24_at(&b, 1), 0x0034_5678);
        assert_eq!(u32_at(&b, 0), 0x1234_5678);
        assert_eq!(fourcc_at(&b, 0), [0x12, 0x34, 0x56, 0x78]);
    }

    #[test]
    fn short_slice_reports_need_and_have() {
        assert!(matches!(
            be_u32(&[0u8; 3], 0, "t"),
            Err(BufferTooShort {
                need: 4,
                have: 3,
                what: "t"
            })
        ));
    }

    fn short(need: usize, have: usize, what: &'static str) -> BufferTooShort {
        BufferTooShort { need, have, what }
    }

    #[test]
    fn reader_reads_every_width_and_endianness() {
        let b = [0x80, 0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07];
        assert_eq!(Reader::new(&b).u8("t"), Ok(0x80));
        assert_eq!(Reader::new(&b).i8("t"), Ok(-128));
        assert_eq!(Reader::new(&b).u16("t"), Ok(0x8001));
        assert_eq!(Reader::new(&b).i16("t"), Ok(-32767));
        assert_eq!(Reader::new(&b).u24("t"), Ok(0x80_0102));
        assert_eq!(Reader::new(&b).i24("t"), Ok(-0x7F_FEFE));
        assert_eq!(Reader::new(&b).u32("t"), Ok(0x8001_0203));
        assert_eq!(Reader::new(&b).i32("t"), Ok(0x8001_0203_u32.cast_signed()));
        assert_eq!(Reader::new(&b).u48("t"), Ok(0x8001_0203_0405));
        assert_eq!(Reader::new(&b).u64("t"), Ok(0x8001_0203_0405_0607));
        assert_eq!(
            Reader::new(&b).i64("t"),
            Ok(0x8001_0203_0405_0607_u64.cast_signed())
        );
        assert_eq!(Reader::new(&b).u16_le("t"), Ok(0x0180));
        assert_eq!(Reader::new(&b).i16_le("t"), Ok(0x0180));
        assert_eq!(Reader::new(&b).u24_le("t"), Ok(0x02_0180));
        assert_eq!(Reader::new(&b).i24_le("t"), Ok(0x02_0180));
        assert_eq!(Reader::new(&b).u32_le("t"), Ok(0x0302_0180));
        assert_eq!(Reader::new(&b).i32_le("t"), Ok(0x0302_0180));
        assert_eq!(Reader::new(&b).u64_le("t"), Ok(0x0706_0504_0302_0180));
        assert_eq!(Reader::new(&b).i64_le("t"), Ok(0x0706_0504_0302_0180));
        assert_eq!(Reader::new(&b).fourcc("t"), Ok([0x80, 0x01, 0x02, 0x03]));
    }

    #[test]
    fn signed_24_bit_reads_cover_the_sign_boundary() {
        assert_eq!(Reader::new(&[0x7F, 0xFF, 0xFF]).i24("t"), Ok(0x7F_FFFF));
        assert_eq!(Reader::new(&[0x80, 0x00, 0x00]).i24("t"), Ok(-0x80_0000));
        assert_eq!(Reader::new(&[0xFF, 0xFF, 0xFF]).i24("t"), Ok(-1));
        assert_eq!(Reader::new(&[0, 0, 0]).i24("t"), Ok(0));
        assert_eq!(Reader::new(&[0xFF, 0xFF, 0xFF]).u24("t"), Ok(0xFF_FFFF));
        assert_eq!(Reader::new(&[0x00, 0x00, 0x80]).i24_le("t"), Ok(-0x80_0000));
    }

    #[test]
    fn reader_advances_and_reports_the_field_one_byte_short() {
        let b = [1, 2, 3, 4, 5];
        let mut r = Reader::new(&b);
        assert_eq!(r.u16("a"), Ok(0x0102));
        assert_eq!(r.position(), 2);
        assert_eq!(r.remaining(), 3);
        assert_eq!(r.u32("b"), Err(short(6, 5, "b")));
        assert_eq!(r.position(), 2, "a failed read leaves the cursor alone");
        assert_eq!(r.u24("c"), Ok(0x03_0405));
        assert_eq!(r.remaining(), 0);
        assert_eq!(r.u8("d"), Err(short(6, 5, "d")));
        assert_eq!(r.rest(), &[] as &[u8]);
    }

    #[test]
    fn reader_on_empty_input_and_past_the_end() {
        assert_eq!(Reader::new(&[]).u8("e"), Err(short(1, 0, "e")));
        assert_eq!(Reader::new(&[]).bytes(0, "e"), Ok(&[] as &[u8]));
        let mut far = Reader::at(&[1, 2], 9);
        assert_eq!(far.remaining(), 0);
        assert_eq!(far.rest(), &[] as &[u8]);
        assert_eq!(far.position(), 9);
        assert_eq!(
            Reader::at(&[1, 2], usize::MAX).u16("m"),
            Err(short(usize::MAX, 2, "m"))
        );
    }

    #[test]
    fn reader_slices_skips_and_takes_the_rest() {
        let b = [9, 8, 7, 6];
        let mut r = Reader::new(&b);
        assert_eq!(r.bytes(1, "x"), Ok(&[9][..]));
        assert_eq!(r.skip(1, "x"), Ok(()));
        assert_eq!(r.array::<1>("x"), Ok(&[7]));
        assert_eq!(r.skip(2, "x"), Err(short(5, 4, "x")));
        assert_eq!(r.rest(), &[6]);
        assert_eq!(r.remaining(), 0);
    }

    #[test]
    fn field_borrows_a_fixed_array_or_names_the_shortfall() {
        let b = [1, 2, 3, 4];
        assert_eq!(field::<2>(&b, 2, "f"), Ok(&[3, 4]));
        assert_eq!(field::<0>(&b, 4, "f"), Ok(&[]));
        assert_eq!(field::<2>(&b, 3, "f"), Err(short(5, 4, "f")));
        assert_eq!(
            field::<1>(&b, usize::MAX, "f"),
            Err(short(usize::MAX, 4, "f"))
        );
    }

    #[derive(Debug, PartialEq, Eq)]
    enum WriteErr {
        Small(OutputBufferTooSmall),
        Wide(FieldOverflow),
    }
    impl From<OutputBufferTooSmall> for WriteErr {
        fn from(e: OutputBufferTooSmall) -> Self {
            WriteErr::Small(e)
        }
    }
    impl From<FieldOverflow> for WriteErr {
        fn from(e: FieldOverflow) -> Self {
            WriteErr::Wide(e)
        }
    }

    #[test]
    fn writer_round_trips_through_the_reader() {
        let mut buf = [0u8; 80];
        let mut w = Writer::new(&mut buf);
        w.u8(0xAB).unwrap();
        w.i8(-2).unwrap();
        w.u16(0x1234).unwrap();
        w.i16(-3).unwrap();
        w.u24::<WriteErr>(0xFF_FFFF, "u24").unwrap();
        w.i24::<WriteErr>(-0x80_0000, "i24").unwrap();
        w.u32(0xDEAD_BEEF).unwrap();
        w.i32(-4).unwrap();
        w.u64(u64::MAX).unwrap();
        w.i64(i64::MIN).unwrap();
        w.u16_le(0x1234).unwrap();
        w.i16_le(-5).unwrap();
        w.u32_le(0x0102_0304).unwrap();
        w.i32_le(-6).unwrap();
        w.u64_le(7).unwrap();
        w.i64_le(-8).unwrap();
        w.fourcc(*b"moov").unwrap();
        let end = w.position();
        let mut r = Reader::new(&buf[..end]);
        assert_eq!(r.u8("t"), Ok(0xAB));
        assert_eq!(r.i8("t"), Ok(-2));
        assert_eq!(r.u16("t"), Ok(0x1234));
        assert_eq!(r.i16("t"), Ok(-3));
        assert_eq!(r.u24("t"), Ok(0xFF_FFFF));
        assert_eq!(r.i24("t"), Ok(-0x80_0000));
        assert_eq!(r.u32("t"), Ok(0xDEAD_BEEF));
        assert_eq!(r.i32("t"), Ok(-4));
        assert_eq!(r.u64("t"), Ok(u64::MAX));
        assert_eq!(r.i64("t"), Ok(i64::MIN));
        assert_eq!(r.u16_le("t"), Ok(0x1234));
        assert_eq!(r.i16_le("t"), Ok(-5));
        assert_eq!(r.u32_le("t"), Ok(0x0102_0304));
        assert_eq!(r.i32_le("t"), Ok(-6));
        assert_eq!(r.u64_le("t"), Ok(7));
        assert_eq!(r.i64_le("t"), Ok(-8));
        assert_eq!(r.fourcc("t"), Ok(*b"moov"));
        assert_eq!(r.remaining(), 0);
    }

    #[test]
    fn writer_refuses_a_field_one_byte_too_long_and_keeps_its_cursor() {
        let mut buf = [0xEEu8; 3];
        let mut w = Writer::new(&mut buf);
        assert_eq!(w.u16(0x0102), Ok(()));
        assert_eq!(
            w.u16(0x0304),
            Err(OutputBufferTooSmall { need: 4, have: 3 })
        );
        assert_eq!(w.position(), 2);
        assert_eq!(w.remaining(), 1);
        assert_eq!(w.u8(5), Ok(()));
        assert_eq!(w.u8(6), Err(OutputBufferTooSmall { need: 4, have: 3 }));
        assert_eq!(buf, [1, 2, 5]);
        let mut empty = [0u8; 0];
        assert_eq!(
            Writer::new(&mut empty).u8(1),
            Err(OutputBufferTooSmall { need: 1, have: 0 })
        );
        assert_eq!(
            Writer::at(&mut buf, usize::MAX).u8(1),
            Err(OutputBufferTooSmall {
                need: usize::MAX,
                have: 3
            })
        );
    }

    #[test]
    fn writer_24_bit_fields_refuse_values_outside_the_field() {
        let mut buf = [0u8; 3];
        let mut w = Writer::new(&mut buf);
        assert_eq!(
            w.u24::<WriteErr>(0x100_0000, "len"),
            Err(WriteErr::Wide(FieldOverflow {
                field: "len",
                value: 0x100_0000,
                max: 0xFF_FFFF
            }))
        );
        assert_eq!(
            w.i24::<WriteErr>(0x80_0000, "cts"),
            Err(WriteErr::Wide(FieldOverflow {
                field: "cts",
                value: 0x80_0000,
                max: 0x7F_FFFF
            }))
        );
        assert_eq!(
            w.i24::<WriteErr>(-0x80_0001, "cts"),
            Err(WriteErr::Wide(FieldOverflow {
                field: "cts",
                value: 0x80_0001,
                max: 0x7F_FFFF
            }))
        );
        assert_eq!(w.i24::<WriteErr>(0x7F_FFFF, "cts"), Ok(()));
        assert_eq!(buf, [0x7F, 0xFF, 0xFF]);
        let mut two = [0u8; 2];
        assert_eq!(
            Writer::new(&mut two).u24::<WriteErr>(0, "len"),
            Err(WriteErr::Small(OutputBufferTooSmall { need: 3, have: 2 }))
        );
    }
}
