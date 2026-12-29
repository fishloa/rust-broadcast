//! Exp-Golomb bit reader over an RBSP byte stream.
//!
//! RBSP (Raw Byte Sequence Payload) requires **emulation prevention byte removal**
//! before parsing: every `00 00 03` triplet in the NAL unit byte stream is
//! replaced by `00 00` (the `03` is discarded).  This is done once when
//! constructing the reader via [`BitReader::with_unescape`].
//!
//! Supports `ue(v)` (unsigned) and `se(v)` (signed) Exp-Golomb coding per
//! ITU-T H.264 §9.1 and H.265 §9.2.2. The bit extraction itself is
//! [`broadcast_core::bits::BitReader`]; this type adds the owning RBSP buffer
//! and the typed errors.

use alloc::vec::Vec;
use broadcast_core::bits::bytes_needed;
use broadcast_core::error::{BufferTooShort, InvalidValue};

use crate::error::{Error, Result};

/// Largest `cpb_cnt_minus1` of an HRD (ITU-T H.264 §E.2.2, H.265 §E.3.2, H.266 §7.4.3.16: 0..=31).
#[cfg(any(feature = "h264", feature = "hevc", feature = "vvc"))]
const HRD_CPB_CNT_MINUS1_MAX: u32 = 31;

/// `Ceil( Log2( n ) )`: the width of a fixed-length index over `n` values.
#[cfg(any(feature = "h264", feature = "hevc", feature = "vvc"))]
pub(crate) fn ceil_log2(n: u64) -> usize {
    if n <= 1 {
        return 0;
    }
    (u64::BITS - (n - 1).leading_zeros()) as usize
}

/// Widest field [`read_bits_at`] and [`BitReader::read_bits`] accept.
const MAX_READ_BITS: usize = u64::BITS as usize;

/// Read `n` (<= 64) bits MSB-first from `data` at `*bit_pos`, advancing it.
///
/// `None` when `n > 64` or fewer than `n` bits remain; `*bit_pos` is then left
/// unchanged.
pub fn read_bits_at(data: &[u8], bit_pos: &mut usize, n: usize) -> Option<u64> {
    let n_u32 = u32::try_from(n).ok().filter(|&n| n <= u64::BITS)?;
    let mut br = broadcast_core::bits::BitReader::starting_at(data, *bit_pos).ok()?;
    let val = br.read_bits(n_u32, "val").ok()?;
    *bit_pos += n;
    Some(val)
}

/// [`read_bits_at`] with this crate's typed errors: `n > 64` is
/// [`Error::InvalidValue`], running out of data is [`Error::BufferTooShort`].
pub fn read_bits_checked(
    data: &[u8],
    bit_pos: &mut usize,
    n: usize,
    what: &'static str,
) -> Result<u64> {
    if n > MAX_READ_BITS {
        return Err(Error::InvalidValue(InvalidValue::new(
            what,
            n as u64,
            "bit count > 64",
        )));
    }
    read_bits_at(data, bit_pos, n).ok_or(Error::BufferTooShort(BufferTooShort::new(
        bytes_needed(*bit_pos, n),
        data.len(),
        what,
    )))
}

/// Bytes of an unescaped NAL prefix that fit inline. Every id/slice-type
/// peek reads fewer bits than this.
pub(crate) const PREFIX_INLINE_BYTES: usize = 64;
/// Window of a slice-header peek: three `ue(v)` codes.
pub(crate) const SLICE_PEEK_BYTES: usize = 64;
/// Window of an SPS or HEVC slice-header id peek.
pub(crate) const SPS_PEEK_BYTES: usize = 32;
/// Window of a PPS id peek: one or two `ue(v)` codes.
pub(crate) const PPS_PEEK_BYTES: usize = 16;

const _: () = assert!(SLICE_PEEK_BYTES <= PREFIX_INLINE_BYTES);
const _: () = assert!(SPS_PEEK_BYTES <= PREFIX_INLINE_BYTES);
const _: () = assert!(PPS_PEEK_BYTES <= PREFIX_INLINE_BYTES);

enum RbspBytes {
    Owned(Vec<u8>),
    Inline {
        data: [u8; PREFIX_INLINE_BYTES],
        len: usize,
    },
}

impl RbspBytes {
    fn as_slice(&self) -> &[u8] {
        match self {
            Self::Owned(data) => data,
            Self::Inline { data, len } => &data[..*len],
        }
    }
}

/// Bit-level reader over an RBSP buffer (after emulation-prevention byte removal).
///
/// Reads bits from left to right within each byte (MSB-first, big-endian
/// bit numbering — ITU-T H.264 §7.2).
///
/// The struct owns the RBSP `Vec<u8>` and tracks the current bit position.
#[non_exhaustive]
pub struct BitReader {
    data: RbspBytes,
    bit_pos: usize,
}

impl BitReader {
    /// Create a new reader from already-unescaped RBSP bytes (no lifetime
    /// entanglement — the data is copied into the reader).
    pub fn from_rbsp(data: &[u8], what: &'static str) -> Result<Self> {
        if data.is_empty() {
            return Err(Error::BufferTooShort(BufferTooShort::new(1, 0, what)));
        }
        Ok(Self {
            data: RbspBytes::Owned(data.to_vec()),
            bit_pos: 0,
        })
    }

    /// Create a new reader from a NAL unit body (after the NAL header),
    /// with emulation-prevention byte removal.
    pub fn with_unescape(nal_body: &[u8], what: &'static str) -> Result<Self> {
        let rbsp = crate::rbsp::unescape(nal_body);
        if rbsp.is_empty() {
            return Err(Error::BufferTooShort(BufferTooShort::new(1, 0, what)));
        }
        Ok(Self {
            data: RbspBytes::Owned(rbsp),
            bit_pos: 0,
        })
    }

    /// [`Self::with_unescape`] writing the unescaped bytes into `scratch`, so a
    /// caller that reads many NAL units reuses one buffer: the reader takes it
    /// (an error leaves it in `scratch`) and [`Self::release_into`] gives it
    /// back.
    pub fn with_unescape_in(
        scratch: &mut Vec<u8>,
        nal_body: &[u8],
        what: &'static str,
    ) -> Result<Self> {
        let mut rbsp = core::mem::take(scratch);
        crate::rbsp::unescape_into(&mut rbsp, nal_body);
        if rbsp.is_empty() {
            *scratch = rbsp;
            return Err(Error::BufferTooShort(BufferTooShort::new(1, 0, what)));
        }
        Ok(Self {
            data: RbspBytes::Owned(rbsp),
            bit_pos: 0,
        })
    }

    /// Unescape a bounded NAL prefix into the reader's own array, without
    /// allocating. The reader reads the same fields as every other
    /// [`BitReader`]; only its byte storage differs.
    pub(crate) fn with_unescape_prefix(escaped: &[u8], what: &'static str) -> Result<Self> {
        let mut data = [0u8; PREFIX_INLINE_BYTES];
        let Some(len) = crate::rbsp::unescape_into_slice(&mut data, escaped) else {
            return Err(Error::InvalidValue(InvalidValue::new(
                what,
                escaped.len() as u64,
                "prefix exceeds the inline RBSP buffer",
            )));
        };
        if len == 0 {
            return Err(Error::BufferTooShort(BufferTooShort::new(1, 0, what)));
        }
        Ok(Self {
            data: RbspBytes::Inline { data, len },
            bit_pos: 0,
        })
    }

    /// Give the reader's owned buffer back to `scratch` for the next
    /// [`Self::with_unescape_in`]. An inline reader leaves `scratch` alone.
    pub fn release_into(self, scratch: &mut Vec<u8>) {
        if let RbspBytes::Owned(data) = self.data {
            *scratch = data;
        }
    }

    /// Bits consumed so far.
    #[must_use]
    pub fn bit_position(&self) -> usize {
        self.bit_pos
    }

    /// Rewind to an earlier bit position of this RBSP (a reader that took a
    /// speculative walk and gives the bits back).
    #[cfg(any(feature = "h264", feature = "dts"))]
    pub(crate) fn seek(&mut self, bit_pos: usize) {
        self.bit_pos = bit_pos.min(self.data.as_slice().len() * u8::BITS as usize);
    }

    /// `more_rbsp_data()` (ITU-T H.264 §7.2, H.265 §7.2, H.266 §7.2): more
    /// data follows when a bit equal to 1 lies after the current position
    /// other than the last one of the RBSP (the `rbsp_stop_one_bit`).
    #[must_use]
    pub fn more_rbsp_data(&self) -> bool {
        let bits = self.data.as_slice();
        // `rbsp_stop_one_bit` is the last bit equal to 1 of the RBSP (it is
        // followed only by zero bits up to the end): more data follows when a
        // 1 bit lies after the current position other than that last one.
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
        last_one > self.bit_pos
    }

    /// The RBSP bytes the reader holds (after emulation-prevention removal).
    #[must_use]
    pub fn rbsp(&self) -> &[u8] {
        self.data.as_slice()
    }

    /// The declared `rbsp_trailing_bits()` from the current position: the
    /// remaining bits must be `1` followed only by zero bits up to the end of
    /// the current byte, and only whole zero bytes (trailing zero bytes some
    /// encoders pad a NAL unit with) may follow. Returns the number of those
    /// trailing zero bytes. Returns [`Error::InvalidValue`] when anything
    /// else follows (`rbsp_stop_one_bit` 0, a non-zero alignment bit, or a
    /// non-zero byte after the alignment).
    pub fn expect_trailing_bits(&mut self, what: &'static str) -> Result<usize> {
        let end = self.data.as_slice().len() * u8::BITS as usize;
        if self.bit_pos >= end || !self.read_flag(what)? {
            return Err(Error::InvalidValue(InvalidValue::new(
                what,
                self.bit_pos as u64,
                "rbsp_stop_one_bit must be 1",
            )));
        }
        while !self.bit_pos.is_multiple_of(u8::BITS as usize) {
            if self.bit_pos >= end {
                return Ok(0);
            }
            if self.read_flag(what)? {
                return Err(Error::InvalidValue(InvalidValue::new(
                    what,
                    self.bit_pos as u64,
                    "rbsp_alignment_zero_bit must be 0",
                )));
            }
        }
        let data = self.data.as_slice();
        let mut zeros = 0usize;
        for (index, &byte) in data
            .iter()
            .enumerate()
            .skip(self.bit_pos / u8::BITS as usize)
        {
            if byte != 0 {
                return Err(Error::InvalidValue(InvalidValue::new(
                    what,
                    (index * u8::BITS as usize) as u64,
                    "bits follow the rbsp_trailing_bits()",
                )));
            }
            zeros += 1;
        }
        self.bit_pos = end;
        Ok(zeros)
    }

    fn has_bits(&self, n: usize) -> bool {
        self.bit_pos + n <= self.data.as_slice().len() * u8::BITS as usize
    }

    /// Read `n` bits as an unsigned integer (`u(n)` / `f(n)`).
    ///
    /// An over-wide field (`n > 64`) is [`Error::InvalidValue`], the same
    /// class the crate's `BitError` conversion gives `BitError::TooManyBits`;
    /// only a genuinely short buffer is [`Error::BufferTooShort`].
    pub fn read_bits(&mut self, n: usize, what: &'static str) -> Result<u64> {
        if n > MAX_READ_BITS {
            return Err(Error::InvalidValue(InvalidValue::new(
                what,
                n as u64,
                "field wider than 64 bits",
            )));
        }
        if !self.has_bits(n) {
            return Err(self.short(n, what));
        }
        if n == 0 {
            return Ok(0);
        }
        let data = self.data.as_slice();
        let mut value = 0u64;
        let mut left = n;
        while left > 0 {
            let available = u8::BITS as usize - self.bit_pos % u8::BITS as usize;
            let take = left.min(available);
            let bits = (data[self.bit_pos / u8::BITS as usize] >> (available - take))
                & (u8::MAX >> (u8::BITS as usize - take));
            value = (value << take) | u64::from(bits);
            self.bit_pos += take;
            left -= take;
        }
        Ok(value)
    }

    /// Running out of data with `n` bits wanted from the current position:
    /// `need` is the size of the buffer the read would fit in, `have` the
    /// buffer's own size, both in whole bytes (a partial byte rounds up),
    /// named for `what`.
    fn short(&self, n: usize, what: &'static str) -> Error {
        Error::BufferTooShort(BufferTooShort::new(
            bytes_needed(self.bit_pos, n),
            self.data.as_slice().len(),
            what,
        ))
    }

    /// Read one bit as a `bool`.
    pub fn read_flag(&mut self, what: &'static str) -> Result<bool> {
        Ok(self.read_bits(1, what)? != 0)
    }

    /// Consume padding bits up to the next byte boundary (e.g.
    /// `gci_alignment_zero_bit` / `ptl_reserved_zero_bit`, H.266 §7.3.3).
    pub fn align_to_byte(&mut self, what: &'static str) -> Result<()> {
        while !self.bit_pos.is_multiple_of(u8::BITS as usize) {
            let _ = self.read_bits(1, what)?;
        }
        Ok(())
    }

    /// Bit position just past the terminating 1-bit and the count of leading
    /// zeros, only when a complete valid `ue(v)` is present; every other case
    /// is left to the bit-exact error path of [`Self::read_ue`].
    fn scan_ue_prefix(&self) -> Option<(usize, usize)> {
        let data = self.data.as_slice();
        let total = data.len() * u8::BITS as usize;
        let mut pos = self.bit_pos;
        let mut zeros = 0usize;
        while pos < total && zeros <= u32::BITS as usize {
            let offset = pos % u8::BITS as usize;
            let rest = data[pos / u8::BITS as usize] << offset;
            if rest != 0 {
                let run = rest.leading_zeros() as usize;
                zeros += run;
                pos += run + 1;
                return (zeros <= u32::BITS as usize && pos + zeros <= total)
                    .then_some((pos, zeros));
            }
            let skipped = u8::BITS as usize - offset;
            zeros += skipped;
            pos += skipped;
        }
        None
    }

    /// Parse `ue(v)` — unsigned integer Exp-Golomb-coded syntax element.
    ///
    /// H.264 §9.1: leadingZeroBits (count of zero bits before the first 1-bit),
    /// then read that many bits as the unsigned value `codeNum`.
    pub fn read_ue(&mut self, what: &'static str) -> Result<u64> {
        if let Some((terminator_end, leading_zero_bits)) = self.scan_ue_prefix() {
            self.bit_pos = terminator_end;
            let info = if leading_zero_bits == 0 {
                0
            } else {
                self.read_bits(leading_zero_bits, what)?
            };
            return Ok((1u64 << leading_zero_bits) - 1 + info);
        }
        // H.264 §9.1 / H.265 §9.2.2: a `ue(v)` is a leadingZeroBits run
        // terminated by a 1-bit — with no bits left there is no codeNum to
        // decode, so EOF must be an error. Returning `Ok(0)` here does not
        // consume anything, so every caller that loops on the decoded value
        // never terminates.
        if !self.has_bits(1) {
            return Err(self.short(1, what));
        }
        let mut leading_zero_bits: u32 = 0;
        while self.read_bits(1, what)? == 0 {
            leading_zero_bits += 1;
            // H.264 §9.1 / H.265 §9.2.2 bound codeNum (leadingZeroBits ≤ 32);
            // a longer run is not a valid `ue(v)`.
            if leading_zero_bits > u32::BITS {
                return Err(Error::InvalidValue(InvalidValue::new(
                    what,
                    leading_zero_bits as u64,
                    "ue(v) with more than 32 leading zero bits",
                )));
            }
            if !self.has_bits(1) {
                return Err(self.short(1, what));
            }
        }
        // The loop exits just past the terminating 1-bit; the
        // `leading_zero_bits` info bits must still be present.
        if !self.has_bits(leading_zero_bits as usize) {
            return Err(self.short(leading_zero_bits as usize, what));
        }
        let info = self.read_bits(leading_zero_bits as usize, what)?;
        Ok((1u64 << leading_zero_bits) - 1 + info)
    }

    /// Parse `se(v)` — signed integer Exp-Golomb-coded syntax element.
    ///
    /// H.264 §9.1.1: mapping from `codeNum` to signed value.
    pub fn read_se(&mut self, what: &'static str) -> Result<i64> {
        let code_num = self.read_ue(what)?;
        if code_num & 1 == 0 {
            Ok(-((code_num >> 1) as i64))
        } else {
            Ok(((code_num + 1) >> 1) as i64)
        }
    }
}

#[cfg(any(feature = "h264", feature = "hevc", feature = "vvc"))]
impl BitReader {
    /// [`Self::read_ue`] for a syntax element held in 32 bits.
    pub(crate) fn read_ue_u32(&mut self, what: &'static str) -> Result<u32> {
        let value = self.read_ue(what)?;
        u32::try_from(value).map_err(|_| {
            Error::InvalidValue(InvalidValue::new(what, value, "out of the 32-bit range"))
        })
    }

    /// `cpb_cnt_minus1` of `hrd_parameters()` (H.264 §E.2.2, H.265 §E.3.2) and
    /// `hrd_cpb_cnt_minus1` of `general_timing_hrd_parameters()` (H.266 §7.4.3.16),
    /// each 0..=31.
    pub(crate) fn read_cpb_cnt_minus1(&mut self, what: &'static str) -> Result<u32> {
        let value = self.read_ue_u32(what)?;
        if value > HRD_CPB_CNT_MINUS1_MAX {
            return Err(Error::InvalidValue(InvalidValue::new(
                what,
                u64::from(value),
                "out of range 0..=31",
            )));
        }
        Ok(value)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;
    use broadcast_core::bits::BitError;

    /// Drift pin (#1141): the shared checked reader rejects `n > 64` as
    /// `InvalidValue` (DTS used to report it as a short buffer) and reports a
    /// short buffer as `BufferTooShort`.
    #[test]
    fn read_bits_checked_distinguishes_oversize_from_short_buffer() {
        let data = [0xA5u8, 0x5A];
        let mut pos = 0usize;
        assert!(matches!(
            read_bits_checked(&data, &mut pos, 65, "x"),
            Err(Error::InvalidValue(..))
        ));
        assert_eq!(read_bits_checked(&data, &mut pos, 4, "x").unwrap(), 0xA);
        assert!(matches!(
            read_bits_checked(&data, &mut pos, 16, "x"),
            Err(Error::BufferTooShort(..))
        ));
        assert_eq!(pos, 4, "a failed read leaves the cursor unchanged");
    }

    /// A full 64-bit field is legal and reads the first eight bytes big-endian;
    /// over 64 bits is refused.
    #[test]
    fn a_64_bit_field_reads_and_a_65_bit_request_is_refused() {
        let data = [1u8, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16];
        let expected = u64::from_be_bytes([1, 2, 3, 4, 5, 6, 7, 8]);
        let mut pos = 0usize;
        assert_eq!(
            read_bits_checked(&data, &mut pos, 64, "x").unwrap(),
            expected
        );
        assert_eq!(pos, 64);

        let mut reader = BitReader::from_rbsp(&data, "x").unwrap();
        assert_eq!(reader.read_bits(64, "x").unwrap(), expected);

        let mut reader = BitReader::from_rbsp(&data, "x").unwrap();
        let refused = reader.read_bits(65, "x").unwrap_err();
        let Error::InvalidValue(invalid) = refused else {
            panic!("an over-wide field is InvalidValue, not a short buffer: {refused:?}");
        };
        assert_eq!(invalid.field, "x");
        assert_eq!(invalid.value, 65);
        assert_eq!(invalid.reason, "field wider than 64 bits");
        assert_eq!(reader.bit_pos, 0, "a refused read leaves the cursor alone");
    }

    #[test]
    fn bit_error_converts_into_the_kind_it_carries() {
        let invalid =
            broadcast_core::error::InvalidValue::new("vvcC", 65, "field wider than 64 bits");
        assert!(matches!(
            BitError::InvalidValue(invalid).into_error::<Error>(),
            Error::InvalidValue(got) if got == invalid
        ));
        let overflow = broadcast_core::error::FieldOverflow::new("vvcC", 300, 0xFF);
        assert!(matches!(
            BitError::FieldOverflow(overflow).into_error::<Error>(),
            Error::FieldOverflow(got) if got == overflow
        ));
    }

    /// Every short-buffer path here reports `need`/`have` in whole bytes,
    /// through the workspace's one `BitError` -> `BufferTooShort` conversion.
    #[test]
    fn the_rbsp_reader_reports_bytes() {
        let mut reader = BitReader::from_rbsp(&[0xFF], "RbspBitReader").expect("one byte");
        assert_eq!(reader.read_bits(8, "byte").expect("whole byte"), 0xFF);
        let Error::BufferTooShort(short) = reader.read_bits(12, "twelve_bits").expect_err("eof")
        else {
            panic!("expected a short buffer");
        };
        assert_eq!(
            short.need, 3,
            "the read starts at the end of the one-byte buffer and spans two more"
        );
        assert_eq!(short.have, 1, "one byte is present");
    }

    #[test]
    fn exp_golomb_across_byte_boundaries_and_the_32_zero_bound() {
        // ue: 1 | 010 | 011 | 00100 | 00101 | 00110 | 00111, se: -1 as 011
        let mut r =
            BitReader::from_rbsp(&[0b1010_0110, 0b0100_0010, 0b1001_1000, 0b1110_0000], "t")
                .unwrap();
        for expected in [0, 1, 2, 3, 4, 5, 6] {
            assert_eq!(r.read_ue("t").unwrap(), expected);
        }
        let mut r = BitReader::from_rbsp(&[0b0110_0100, 0b0000_0000], "t").unwrap();
        assert_eq!(r.read_se("t").unwrap(), -1);
        assert_eq!(r.read_se("t").unwrap(), 2);
        let mut r = BitReader::from_rbsp(&[0, 0, 0, 0, 0x80], "t").unwrap();
        assert_eq!(
            r.read_ue("t").unwrap_err(),
            Error::BufferTooShort(BufferTooShort::new(9, 5, "t"))
        );
        let mut r = BitReader::from_rbsp(&[0x00, 0x00, 0x00, 0x00, 0x80, 0, 0, 0, 0], "t").unwrap();
        assert_eq!(r.read_ue("t").unwrap(), u64::from(u32::MAX));
    }

    #[test]
    fn a_read_straddling_the_end_fails_and_keeps_the_cursor() {
        let mut r = BitReader::from_rbsp(&[0xF0, 0x0F], "t").unwrap();
        assert_eq!(r.read_bits(4, "t").unwrap(), 0xF);
        assert!(r.read_bits(13, "t").is_err());
        assert_eq!(r.read_bits(12, "t").unwrap(), 0x00F);
        assert!(r.read_flag("t").is_err());
        r.align_to_byte("t").unwrap();
    }

    #[test]
    fn unescape_removes_emulation_prevention_bytes() {
        let nal = [0x00, 0x00, 0x03, 0x04, 0x00, 0x00];
        let rbsp = crate::rbsp::unescape(&nal);
        assert_eq!(rbsp, &[0x00, 0x00, 0x04, 0x00, 0x00]);
    }

    #[test]
    fn unescape_no_epb_passthrough() {
        let nal = [0x01, 0x02, 0x03, 0x04];
        let rbsp = crate::rbsp::unescape(&nal);
        assert_eq!(rbsp, nal);
    }

    #[test]
    fn ue_simple() {
        let mut r = BitReader::from_rbsp(&[0x80], "test").unwrap();
        assert_eq!(r.read_ue("test").unwrap(), 0);
    }

    #[test]
    fn ue_value_3() {
        let mut r = BitReader::from_rbsp(&[0x20], "test").unwrap();
        assert_eq!(r.read_ue("test").unwrap(), 3);
    }

    #[test]
    fn se_signed() {
        let mut r = BitReader::from_rbsp(&[0x80], "test").unwrap();
        assert_eq!(r.read_se("test").unwrap(), 0);

        let mut r = BitReader::from_rbsp(&[0x40], "test").unwrap();
        assert_eq!(r.read_se("test").unwrap(), 1);

        let mut r = BitReader::from_rbsp(&[0x60], "test").unwrap();
        assert_eq!(r.read_se("test").unwrap(), -1);
    }

    /// H.264 §9.1: `ue(v)` is a leadingZeroBits run terminated by a 1-bit —
    /// with no bits left there is no codeNum to decode, so EOF must be `Err`.
    /// Pre-fix it returned `Ok(0)` **without consuming anything**, and every
    /// caller that loops on a decoded count spun forever.
    #[test]
    fn read_ue_at_eof_is_error() {
        // Eight 1-bits: eight `ue(v) == 0`, then the reader is empty.
        let mut r = BitReader::from_rbsp(&[0xFF], "test").unwrap();
        for _ in 0..8 {
            assert_eq!(r.read_ue("test").unwrap(), 0);
        }
        assert!(matches!(
            r.read_ue("ue at EOF"),
            Err(crate::error::Error::BufferTooShort(..))
        ));
    }

    /// H.264 §9.1 / H.265 §9.2.2 bound `leadingZeroBits` (codeNum < 2^33):
    /// more than 32 leading zeros cannot be a valid `ue(v)`.
    #[test]
    fn read_ue_beyond_32_leading_zeros_is_error() {
        // 40 leading zero bits, then a 1-bit and 40 info bits — enough tail
        // (88 bits) that the pre-fix reader returned `Ok(~2^41)` rather than
        // hitting EOF.
        let mut rbsp = vec![0x00u8; 5];
        rbsp.extend_from_slice(&[0xFFu8; 6]);
        let mut r = BitReader::from_rbsp(&rbsp, "test").unwrap();
        assert!(matches!(
            r.read_ue("huge ue"),
            Err(crate::error::Error::InvalidValue(..))
        ));
    }

    /// The definition, bit by bit (H.264 §7.2 `u(n)`, §9.1 `ue(v)`), with the
    /// error and the cursor each failure leaves.
    struct Spec<'a> {
        data: &'a [u8],
        pos: usize,
    }

    impl Spec<'_> {
        fn bit(&self) -> Option<u64> {
            let byte = *self.data.get(self.pos / 8)?;
            Some(u64::from(byte >> (7 - self.pos % 8)) & 1)
        }

        fn short(&self, n: usize) -> Error {
            Error::BufferTooShort(BufferTooShort::new(
                (self.pos + n).div_ceil(8),
                self.data.len(),
                "w",
            ))
        }

        fn bits(&mut self, n: usize) -> Result<u64> {
            if n > 64 {
                return Err(Error::InvalidValue(InvalidValue::new(
                    "w",
                    n as u64,
                    "field wider than 64 bits",
                )));
            }
            if self.pos + n > self.data.len() * 8 {
                return Err(self.short(n));
            }
            let mut value = 0;
            for _ in 0..n {
                value = (value << 1) | self.bit().unwrap();
                self.pos += 1;
            }
            Ok(value)
        }

        fn ue(&mut self) -> Result<u64> {
            if self.bit().is_none() {
                return Err(self.short(1));
            }
            let mut zeros = 0usize;
            while self.bits(1)? == 0 {
                zeros += 1;
                if zeros > 32 {
                    return Err(Error::InvalidValue(InvalidValue::new(
                        "w",
                        zeros as u64,
                        "ue(v) with more than 32 leading zero bits",
                    )));
                }
                if self.bit().is_none() {
                    return Err(self.short(1));
                }
            }
            if self.pos + zeros > self.data.len() * 8 {
                return Err(self.short(zeros));
            }
            Ok((1u64 << zeros) - 1 + self.bits(zeros)?)
        }
    }

    struct Rng(u64);

    impl Rng {
        fn next(&mut self) -> u64 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            self.0
        }
    }

    fn assert_same_reads(data: &[u8], offset: usize, widths: &[usize]) {
        let mut reader = BitReader::from_rbsp(data, "w").unwrap();
        let mut spec = Spec { data, pos: offset };
        reader.bit_pos = offset;
        let want = spec.ue();
        assert_eq!(reader.read_ue("w"), want, "ue {data:02x?} @{offset}");
        assert_eq!(reader.bit_pos, spec.pos, "ue pos {data:02x?} @{offset}");

        let mut spec = Spec { data, pos: offset };
        reader.bit_pos = offset;
        let want = spec.ue().map(|code| {
            if code & 1 == 0 {
                -((code >> 1) as i64)
            } else {
                ((code + 1) >> 1) as i64
            }
        });
        assert_eq!(reader.read_se("w"), want, "se {data:02x?} @{offset}");
        assert_eq!(reader.bit_pos, spec.pos, "se pos {data:02x?} @{offset}");

        for &width in widths {
            let mut spec = Spec { data, pos: offset };
            reader.bit_pos = offset;
            let want = spec.bits(width);
            assert_eq!(
                reader.read_bits(width, "w"),
                want,
                "u({width}) {data:02x?} @{offset}"
            );
            assert_eq!(
                reader.bit_pos, spec.pos,
                "u({width}) pos {data:02x?} @{offset}"
            );
        }
    }

    #[test]
    fn reads_match_the_definition_over_random_data_offsets_and_widths() {
        let mut rng = Rng(0x9E37_79B9_7F4A_7C15);
        for _ in 0..400 {
            let len = (rng.next() % 24) as usize + 1;
            let mut data: Vec<u8> = (0..len).map(|_| rng.next() as u8).collect();
            if rng.next().is_multiple_of(2) {
                for byte in &mut data {
                    if !rng.next().is_multiple_of(3) {
                        *byte = 0;
                    }
                }
            }
            for offset in 0..=len * 8 {
                assert_same_reads(&data, offset, &[0, 1, 7, 8, 9, 31, 32, 33, 63, 64, 65]);
            }
        }
    }

    #[test]
    fn codes_with_up_to_forty_leading_zeros_match_the_definition_at_every_cut() {
        let mut rng = Rng(0xD1B5_4A32_D192_ED03);
        for zeros in 0..=40usize {
            for _ in 0..8 {
                let info_bits = zeros;
                let mut bits: Vec<bool> = vec![false; zeros];
                bits.push(true);
                for _ in 0..info_bits {
                    bits.push(rng.next() % 2 == 1);
                }
                for lead in 0..9usize {
                    let mut all = vec![rng.next() % 2 == 1; lead];
                    all.extend(&bits);
                    all.extend([true, false, true]);
                    let mut bytes = vec![0u8; all.len().div_ceil(8)];
                    for (i, bit) in all.iter().enumerate() {
                        if *bit {
                            bytes[i / 8] |= 0x80 >> (i % 8);
                        }
                    }
                    for cut in 1..=bytes.len() {
                        for offset in 0..=lead {
                            assert_same_reads(&bytes[..cut], offset, &[0, 1, zeros, 8]);
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn escaped_input_reads_like_the_definition_over_its_unescaped_bytes() {
        let mut rng = Rng(0x2545_F491_4F6C_DD1D);
        for _ in 0..300 {
            let len = (rng.next() % 20) as usize + 1;
            let escaped: Vec<u8> = (0..len)
                .map(|_| match rng.next() % 4 {
                    0 => 0,
                    1 => 3,
                    _ => rng.next() as u8,
                })
                .collect();
            let rbsp = crate::rbsp::unescape(&escaped);
            if rbsp.is_empty() {
                continue;
            }
            let mut reader = BitReader::with_unescape(&escaped, "w").unwrap();
            let mut spec = Spec {
                data: &rbsp,
                pos: 0,
            };
            loop {
                let want = spec.ue();
                assert_eq!(reader.read_ue("w"), want);
                assert_eq!(reader.bit_pos, spec.pos);
                if want.is_err() {
                    break;
                }
            }
        }
    }
}
