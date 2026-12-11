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
//! The checked forms return the shared error kinds, so a caller converts
//! them into its own error type through the `#[from]` wrapper every wire
//! crate declares.

use crate::error::{BufferTooShort, FieldOverflow, OutputBufferTooSmall};

/// Byte width of the 24-bit fields (ISO/IEC 14496-12:2026 `size` prefixes,
/// `esds` lengths).
pub const U24_LEN: usize = 3;
/// Byte width of the 48-bit `hvcC` `general_constraint_indicator_flags`.
const U48_LEN: usize = 6;

/// Value bits contributed by each LEB128 byte.
const LEB128_CHUNK_BITS: u32 = 7;
/// Mask of the value bits of a LEB128 byte.
const LEB128_CHUNK_MASK: u8 = 0x7F;
/// Continuation bit of a LEB128 byte.
const LEB128_MORE: u8 = 0x80;
/// Longest LEB128 encoding read or written here.
const LEB128_MAX_LEN: usize = 8;

/// Read one unsigned LEB128 integer at `offset`.
///
/// Returns the value, its encoded width, the offset just past it and whether
/// the last byte read still had its continuation bit set. Reading stops after
/// [`LEB128_MAX_LEN`] bytes whatever that bit says; a caller that requires a
/// terminated encoding checks the last flag.
///
/// # Errors
/// [`BufferTooShort`] naming `what` when the encoding is cut short.
pub fn read_leb128(
    bytes: &[u8],
    offset: usize,
    what: &'static str,
) -> Result<(u64, usize, usize, bool), BufferTooShort> {
    let available = bytes.len().saturating_sub(offset);
    let mut value = 0u64;
    let mut continued = false;
    let mut width = 0usize;
    for index in 0..LEB128_MAX_LEN {
        let byte = *bytes
            .get(offset.saturating_add(index))
            .ok_or_else(|| BufferTooShort::new(index.saturating_add(1), available, what))?;
        let shift = index.saturating_mul(LEB128_CHUNK_BITS as usize);
        value |= u64::from(byte & LEB128_CHUNK_MASK)
            .checked_shl(u32::try_from(shift).unwrap_or(u32::MAX))
            .unwrap_or(0);
        width = index.saturating_add(1);
        continued = byte & LEB128_MORE != 0;
        if !continued {
            break;
        }
    }
    Ok((value, width, offset.saturating_add(width), continued))
}

/// Shortest encoded width of `value` (`1` for zero).
#[must_use]
pub fn leb128_width(value: u64) -> usize {
    let bits = u64::BITS - value.leading_zeros();
    usize::try_from(bits.div_ceil(LEB128_CHUNK_BITS).max(1)).unwrap_or(LEB128_MAX_LEN)
}

/// Encode `value` as LEB128 bytes. A zero `width` selects the shortest form;
/// any other width must be between one and [`LEB128_MAX_LEN`] and large enough
/// to hold the value.
///
/// Returns the bytes and their count; unused bytes of the array are zero.
///
/// # Errors
/// [`FieldOverflow`] naming `what` for a width outside those bounds.
pub fn write_leb128(
    value: u64,
    width: usize,
    what: &'static str,
) -> Result<([u8; LEB128_MAX_LEN], usize), FieldOverflow> {
    let shortest = leb128_width(value);
    let width = if width == 0 { shortest } else { width };
    if width > LEB128_MAX_LEN || width < shortest {
        let bits = u32::try_from(width).unwrap_or(u32::MAX) * LEB128_CHUNK_BITS;
        let max = if bits >= u64::BITS {
            u64::MAX
        } else {
            (1u64 << bits) - 1
        };
        return Err(FieldOverflow::new(what, value, max));
    }
    let mut bytes = [0u8; LEB128_MAX_LEN];
    let mut rest = value;
    for (index, byte) in bytes.iter_mut().take(width).enumerate() {
        *byte = u8::try_from(rest & u64::from(LEB128_CHUNK_MASK)).unwrap_or(LEB128_CHUNK_MASK);
        rest >>= LEB128_CHUNK_BITS;
        if index + 1 < width {
            *byte |= LEB128_MORE;
        }
    }
    Ok((bytes, width))
}

/// Take the next `n` bytes at `*cursor`, advancing it. `BufferTooShort` (with the
/// byte count needed) if fewer remain.
fn take<'a>(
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

/// Byte width of a four-character code (an ISOBMFF box type, a CENC
/// `schm.scheme_type`).
pub const FOURCC_LEN: usize = core::mem::size_of::<u32>();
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
    pub fn fourcc(&mut self, what: &'static str) -> Result<[u8; FOURCC_LEN], BufferTooShort> {
        self.array::<FOURCC_LEN>(what).copied()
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
    pub const fn new(buf: &'a mut [u8]) -> Self {
        Self { buf, pos: 0 }
    }

    /// A cursor at absolute offset `pos` of `buf`. A `pos` past the end is
    /// allowed: the first write reports it.
    #[must_use]
    pub const fn at(buf: &'a mut [u8], pos: usize) -> Self {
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

    /// Copy `bytes` at the cursor; `what` names the field in the error.
    ///
    /// # Errors
    /// [`OutputBufferTooSmall`] when fewer than `bytes.len()` bytes remain.
    pub fn bytes(&mut self, bytes: &[u8], what: &'static str) -> Result<(), OutputBufferTooSmall> {
        let end = self.pos.saturating_add(bytes.len());
        let have = self.buf.len();
        let slot = self
            .buf
            .get_mut(self.pos..end)
            .ok_or(OutputBufferTooSmall {
                need: end,
                have,
                what,
            })?;
        slot.copy_from_slice(bytes);
        self.pos = end;
        Ok(())
    }

    /// `n` zero bytes, the explicit form of a run of reserved or padding
    /// bytes the specification fixes at zero.
    ///
    /// # Errors
    /// [`OutputBufferTooSmall`] when fewer than `n` bytes remain.
    pub fn zeros(&mut self, n: usize, what: &'static str) -> Result<(), OutputBufferTooSmall> {
        let end = self.pos.saturating_add(n);
        let have = self.buf.len();
        let slot = self
            .buf
            .get_mut(self.pos..end)
            .ok_or(OutputBufferTooSmall::new(end, have, what))?;
        slot.fill(0);
        self.pos = end;
        Ok(())
    }

    /// A four-character code (the raw four bytes).
    ///
    /// # Errors
    /// [`OutputBufferTooSmall`] when fewer than four bytes remain.
    pub fn fourcc(
        &mut self,
        code: [u8; FOURCC_LEN],
        what: &'static str,
    ) -> Result<(), OutputBufferTooSmall> {
        self.bytes(&code, what)
    }

    /// An unsigned byte.
    ///
    /// # Errors
    /// [`OutputBufferTooSmall`] at the end of the buffer.
    pub fn u8(&mut self, value: u8, what: &'static str) -> Result<(), OutputBufferTooSmall> {
        self.bytes(&[value], what)
    }

    /// A signed byte.
    ///
    /// # Errors
    /// [`OutputBufferTooSmall`] at the end of the buffer.
    pub fn i8(&mut self, value: i8, what: &'static str) -> Result<(), OutputBufferTooSmall> {
        self.bytes(&value.to_be_bytes(), what)
    }

    /// A big-endian `u16`.
    ///
    /// # Errors
    /// [`OutputBufferTooSmall`] when fewer than two bytes remain.
    pub fn u16(&mut self, value: u16, what: &'static str) -> Result<(), OutputBufferTooSmall> {
        self.bytes(&value.to_be_bytes(), what)
    }

    /// A big-endian 24-bit unsigned field; `field` also names it in an
    /// [`OutputBufferTooSmall`].
    ///
    /// # Errors
    /// [`FieldOverflow`] naming `field` when `value` needs more than 24 bits;
    /// [`OutputBufferTooSmall`] when fewer than three bytes remain.
    pub fn u24<E>(&mut self, value: u32, field: &'static str) -> Result<(), E>
    where
        E: From<FieldOverflow> + From<OutputBufferTooSmall>,
    {
        let bytes = u24_bytes(value, field)?;
        Ok(self.bytes(&bytes, field)?)
    }

    /// A big-endian `u32`.
    ///
    /// # Errors
    /// [`OutputBufferTooSmall`] when fewer than four bytes remain.
    pub fn u32(&mut self, value: u32, what: &'static str) -> Result<(), OutputBufferTooSmall> {
        self.bytes(&value.to_be_bytes(), what)
    }

    /// A big-endian 48-bit unsigned field; `field` also names it in an
    /// [`OutputBufferTooSmall`].
    ///
    /// # Errors
    /// [`FieldOverflow`] naming `field` when `value` needs more than 48 bits;
    /// [`OutputBufferTooSmall`] when fewer than six bytes remain.
    pub fn u48<E>(&mut self, value: u64, field: &'static str) -> Result<(), E>
    where
        E: From<FieldOverflow> + From<OutputBufferTooSmall>,
    {
        let fitted = crate::len::fit_bits(value, U48_LEN as u32 * u8::BITS, field)?;
        let wide = fitted.to_be_bytes();
        Ok(self.bytes(&wide[wide.len() - U48_LEN..], field)?)
    }

    /// A big-endian `u64`.
    ///
    /// # Errors
    /// [`OutputBufferTooSmall`] when fewer than eight bytes remain.
    pub fn u64(&mut self, value: u64, what: &'static str) -> Result<(), OutputBufferTooSmall> {
        self.bytes(&value.to_be_bytes(), what)
    }

    /// A big-endian `i16`.
    ///
    /// # Errors
    /// [`OutputBufferTooSmall`] when fewer than two bytes remain.
    pub fn i16(&mut self, value: i16, what: &'static str) -> Result<(), OutputBufferTooSmall> {
        self.bytes(&value.to_be_bytes(), what)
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
        Ok(self.bytes(&bytes, field)?)
    }

    /// A big-endian `i32`.
    ///
    /// # Errors
    /// [`OutputBufferTooSmall`] when fewer than four bytes remain.
    pub fn i32(&mut self, value: i32, what: &'static str) -> Result<(), OutputBufferTooSmall> {
        self.bytes(&value.to_be_bytes(), what)
    }

    /// A big-endian `i64`.
    ///
    /// # Errors
    /// [`OutputBufferTooSmall`] when fewer than eight bytes remain.
    pub fn i64(&mut self, value: i64, what: &'static str) -> Result<(), OutputBufferTooSmall> {
        self.bytes(&value.to_be_bytes(), what)
    }

    /// A little-endian `u16`.
    ///
    /// # Errors
    /// [`OutputBufferTooSmall`] when fewer than two bytes remain.
    pub fn u16_le(&mut self, value: u16, what: &'static str) -> Result<(), OutputBufferTooSmall> {
        self.bytes(&value.to_le_bytes(), what)
    }

    /// A little-endian 24-bit unsigned field.
    ///
    /// # Errors
    /// [`FieldOverflow`] naming `field` when `value` needs more than 24 bits;
    /// [`OutputBufferTooSmall`] when fewer than three bytes remain.
    pub fn u24_le<E>(&mut self, value: u32, field: &'static str) -> Result<(), E>
    where
        E: From<FieldOverflow> + From<OutputBufferTooSmall>,
    {
        let mut bytes = u24_bytes(value, field)?;
        bytes.reverse();
        Ok(self.bytes(&bytes, field)?)
    }

    /// A little-endian two's-complement 24-bit field.
    ///
    /// # Errors
    /// [`FieldOverflow`] naming `field` when `value` is outside
    /// `-2^23 ..= 2^23 - 1`; [`OutputBufferTooSmall`] when fewer than three
    /// bytes remain.
    pub fn i24_le<E>(&mut self, value: i32, field: &'static str) -> Result<(), E>
    where
        E: From<FieldOverflow> + From<OutputBufferTooSmall>,
    {
        let mut bytes = i24_bytes(value, field)?;
        bytes.reverse();
        Ok(self.bytes(&bytes, field)?)
    }

    /// A little-endian `u32`.
    ///
    /// # Errors
    /// [`OutputBufferTooSmall`] when fewer than four bytes remain.
    pub fn u32_le(&mut self, value: u32, what: &'static str) -> Result<(), OutputBufferTooSmall> {
        self.bytes(&value.to_le_bytes(), what)
    }

    /// A little-endian `u64`.
    ///
    /// # Errors
    /// [`OutputBufferTooSmall`] when fewer than eight bytes remain.
    pub fn u64_le(&mut self, value: u64, what: &'static str) -> Result<(), OutputBufferTooSmall> {
        self.bytes(&value.to_le_bytes(), what)
    }

    /// A little-endian `i16`.
    ///
    /// # Errors
    /// [`OutputBufferTooSmall`] when fewer than two bytes remain.
    pub fn i16_le(&mut self, value: i16, what: &'static str) -> Result<(), OutputBufferTooSmall> {
        self.bytes(&value.to_le_bytes(), what)
    }

    /// A little-endian `i32`.
    ///
    /// # Errors
    /// [`OutputBufferTooSmall`] when fewer than four bytes remain.
    pub fn i32_le(&mut self, value: i32, what: &'static str) -> Result<(), OutputBufferTooSmall> {
        self.bytes(&value.to_le_bytes(), what)
    }

    /// A little-endian `i64`.
    ///
    /// # Errors
    /// [`OutputBufferTooSmall`] when fewer than eight bytes remain.
    pub fn i64_le(&mut self, value: i64, what: &'static str) -> Result<(), OutputBufferTooSmall> {
        self.bytes(&value.to_le_bytes(), what)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn leb128_read_write_share_one_encoding() {
        for (bytes, value, width) in [
            (&[0x00][..], 0, 1),
            (&[0x7F], 127, 1),
            (&[0x80, 0x01], 128, 2),
            (&[0xE5, 0x8E, 0x26], 624_485, 3),
            (&[0xFF, 0xFF, 0xFF, 0xFF, 0x0F], u64::from(u32::MAX), 5),
            (&[0x80, 0x00], 0, 2),
            (
                &[0x80, 0x80, 0x80, 0x80, 0x80, 0x80, 0x80, 0x00],
                0,
                LEB128_MAX_LEN,
            ),
        ] {
            let (read, read_width, end, continued) =
                read_leb128(bytes, 0, "leb128").expect("encoding fits");
            assert_eq!(
                (read, read_width, end, continued),
                (
                    value,
                    width,
                    bytes.len(),
                    bytes.last().is_some_and(|b| b & LEB128_MORE != 0)
                )
            );
            let (written, count) = write_leb128(
                value,
                if bytes.len() == width && width > leb128_width(value) {
                    width
                } else {
                    0
                },
                "leb128",
            )
            .expect("write");
            assert_eq!(&written[..count], bytes);
        }
        assert_eq!(
            read_leb128(&[0x80; LEB128_MAX_LEN], 0, "leb128"),
            Ok((0, LEB128_MAX_LEN, LEB128_MAX_LEN, true))
        );
        assert!(read_leb128(&[0x80], 0, "leb128").is_err());
        assert_eq!(leb128_width(128), 2);
        assert!(write_leb128(128, 1, "leb128").is_err());
        assert!(write_leb128(0, LEB128_MAX_LEN + 1, "leb128").is_err());
    }

    #[test]
    fn exact_ok_short_err() {
        let b = [0u8, 0, 1, 2, 3, 4, 5, 6, 7, 8];
        assert_eq!(Reader::at(&b, 2).u64("t").unwrap(), 0x0102_0304_0506_0708);
        assert!(matches!(
            Reader::at(&b, 3).u64("t"),
            Err(BufferTooShort {
                need: 11,
                have: 10,
                what: "t"
            })
        ));
        assert!(matches!(
            Reader::at(&b, usize::MAX).u64("t"),
            Err(BufferTooShort {
                need: usize::MAX,
                ..
            })
        ));
    }

    #[test]
    fn readers_read_at_their_offsets() {
        let b = [0x12, 0x34, 0x56, 0x78];
        assert_eq!(Reader::at(&b, 0).u16("t").unwrap(), 0x1234);
        assert_eq!(Reader::at(&b, 0).u32("t").unwrap(), 0x1234_5678);
        assert_eq!(Reader::at(&b, 2).u16("t").unwrap(), 0x5678);
        assert_eq!(Reader::at(&b, 1).u24("t").unwrap(), 0x0034_5678);
        assert_eq!(Reader::at(&b, 0).u32("t").unwrap(), 0x1234_5678);
        assert_eq!(
            Reader::at(&b, 0).fourcc("t").unwrap(),
            [0x12, 0x34, 0x56, 0x78]
        );
    }

    #[test]
    fn short_slice_reports_need_and_have() {
        assert!(matches!(
            Reader::at(&[0u8; 3], 0).u32("t"),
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
        w.u8(0xAB, "t").unwrap();
        w.i8(-2, "t").unwrap();
        w.u16(0x1234, "t").unwrap();
        w.i16(-3, "t").unwrap();
        w.u24::<WriteErr>(0xFF_FFFF, "u24").unwrap();
        w.i24::<WriteErr>(-0x80_0000, "i24").unwrap();
        w.u32(0xDEAD_BEEF, "t").unwrap();
        w.i32(-4, "t").unwrap();
        w.u64(u64::MAX, "t").unwrap();
        w.i64(i64::MIN, "t").unwrap();
        w.u16_le(0x1234, "t").unwrap();
        w.i16_le(-5, "t").unwrap();
        w.u32_le(0x0102_0304, "t").unwrap();
        w.i32_le(-6, "t").unwrap();
        w.u64_le(7, "t").unwrap();
        w.i64_le(-8, "t").unwrap();
        w.fourcc(*b"moov", "t").unwrap();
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
        assert_eq!(w.u16(0x0102, "a"), Ok(()));
        assert_eq!(
            w.u16(0x0304, "b"),
            Err(OutputBufferTooSmall {
                need: 4,
                have: 3,
                what: "b"
            })
        );
        assert_eq!(w.position(), 2);
        assert_eq!(w.remaining(), 1);
        assert_eq!(w.u8(5, "c"), Ok(()));
        assert_eq!(
            w.u8(6, "d"),
            Err(OutputBufferTooSmall {
                need: 4,
                have: 3,
                what: "d"
            })
        );
        assert_eq!(buf, [1, 2, 5]);
        let mut empty = [0u8; 0];
        assert_eq!(
            Writer::new(&mut empty).u8(1, "e"),
            Err(OutputBufferTooSmall {
                need: 1,
                have: 0,
                what: "e"
            })
        );
        assert_eq!(
            Writer::at(&mut buf, usize::MAX).u8(1, "m"),
            Err(OutputBufferTooSmall {
                need: usize::MAX,
                have: 3,
                what: "m"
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
            Err(WriteErr::Small(OutputBufferTooSmall {
                need: 3,
                have: 2,
                what: "len"
            }))
        );
    }

    #[test]
    fn writer_widths_mirror_the_reader() {
        let mut buf = [0xAAu8; 15];
        let mut w = Writer::new(&mut buf);
        assert_eq!(w.u48::<WriteErr>(0x0102_0304_0506, "u48"), Ok(()));
        assert_eq!(w.u24_le::<WriteErr>(0x07_0809, "u24le"), Ok(()));
        assert_eq!(w.i24_le::<WriteErr>(-2, "i24le"), Ok(()));
        assert_eq!(w.zeros(3, "pad"), Ok(()));
        assert_eq!(w.remaining(), 0);
        let mut r = Reader::new(&buf);
        assert_eq!(r.u48("u48"), Ok(0x0102_0304_0506));
        assert_eq!(r.u24_le("u24le"), Ok(0x07_0809));
        assert_eq!(r.i24_le("i24le"), Ok(-2));
        assert_eq!(r.rest(), [0, 0, 0]);
        let mut six = [0u8; 6];
        assert_eq!(
            Writer::new(&mut six).u48::<WriteErr>(1 << 48, "u48"),
            Err(WriteErr::Wide(FieldOverflow::new(
                "u48",
                1 << 48,
                (1 << 48) - 1
            )))
        );
        let mut two = [0u8; 2];
        assert_eq!(
            Writer::new(&mut two).zeros(3, "pad"),
            Err(OutputBufferTooSmall::new(3, 2, "pad"))
        );
        assert_eq!(two, [0, 0]);
    }
}
