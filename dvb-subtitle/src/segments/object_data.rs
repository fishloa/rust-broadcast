//! Object Data Segment — ETSI EN 300 743 §7.2.5, Table 17 (segment_type 0x13).
//!
//! Contains object data: either interlaced/bitmap pixel-data sub-blocks,
//! a character string, or a progressive (zlib-compressed) pixel block.

use crate::error::{Error, Result};
use crate::segments::{
    PAGE_ID_LEN, PAGE_ID_OFFSET, SEGMENT_LENGTH_LEN, SEGMENT_LENGTH_OFFSET, SEGMENT_TYPE_OFFSET,
};
use broadcast_core::len::{need_in, need_out};
use broadcast_core::wire::Reader;
use broadcast_core::{Parse, Serialize};

/// The object_data_segment segment_type.
pub const SEGMENT_TYPE: u8 = 0x13;
/// Header: 6 bytes.
pub const HEADER_LEN: usize = 6;
/// Fixed after header: object_id(2) + version/coding/flags(1) = 3 bytes.
pub const FIXED_LEN: usize = 3;
/// Length fields for interlaced coding: top_field_data_block_length(2) + bottom_field_data_block_length(2).
pub const INTERLACE_LEN_LEN: usize = 4;
/// Progressive pixel block header: bitmap_width(2) + bitmap_height(2) + compressed_len(2).
pub const PROGRESSIVE_HEADER_LEN: usize = 6;
/// 7-bit `run_length` field mask in the 8-bit pixel-data run codes
/// (EN 300 743 §7.2.5.2.3, Table 26).
const RUN_LENGTH_7BIT_MASK: u8 = 0x7F;

/// Bit width of the 2-bit depth's pixel code.
const NARROW_CODE_BITS: usize = 2;
/// Bit width of a 3-bit run count.
const RUN_COUNT_NARROW_BITS: usize = 3;
/// Bit width of a 4-bit run count or 4-bit pixel code.
const WIDE_CODE_BITS: usize = 4;
/// Bit width of an 8-bit run count or pixel code.
const BYTE_CODE_BITS: usize = 8;
/// Bit width of a single switch bit.
const SWITCH_BITS: usize = 1;
/// Shift selecting the 8-bit code string's switch bit.
const SWITCH_SHIFT: u32 = 7;
/// Bytes of the 8-bit code string's two-byte run header.
const RUN_HEADER_BYTES: usize = 2;
/// Bytes of the 8-bit code string's three-byte coloured-run header.
const COLOURED_RUN_BYTES: usize = 3;

/// Run-length bias of a two-pixel zero-colour run (Tables 22-25).
const RUN_LENGTH_PIXEL_PAIR: u32 = 2;
/// Run-length biases of the 2-bit-depth codes (Tables 22-23).
const RUN_LENGTH_2BIT_COLOURED: u32 = 3;
const RUN_LENGTH_2BIT_MEDIUM: u32 = 12;
const RUN_LENGTH_2BIT_LONG: u32 = 29;
/// Run-length biases of the 4-bit-depth codes (Tables 24-25).
const RUN_LENGTH_4BIT_SHORT: u32 = 2;
const RUN_LENGTH_4BIT_NARROW: u32 = 4;
const RUN_LENGTH_4BIT_MEDIUM: u32 = 9;
const RUN_LENGTH_4BIT_LONG: u32 = 25;

/// Offset of `object_id` within the segment body.
const OBJECT_ID_OFFSET: usize = 0;
/// Offset of the version/coding-method/flags byte within the segment body.
const OBJECT_FLAGS_OFFSET: usize = 2;
/// Shift placing `object_version_number` at the top of its byte.
const OBJECT_VERSION_SHIFT: u32 = 4;
/// Mask of `object_version_number`.
const OBJECT_VERSION_MASK: u8 = 0x0F;
/// Shift placing `object_coding_method` below the version nibble.
const CODING_METHOD_SHIFT: u32 = 2;
/// Mask of `object_coding_method`.
const CODING_METHOD_MASK: u8 = 0x03;
/// Mask of `non_modifying_colour_flag`.
const NON_MODIFYING_COLOUR_FLAG_MASK: u8 = 0x02;
/// Shift placing `non_modifying_colour_flag`.
const NON_MODIFYING_COLOUR_FLAG_SHIFT: u32 = 1;
/// Mask of the object_data reserved bit.
const OBJECT_RFU_MASK: u8 = 0x01;
/// Offset of the top field length within an interlaced payload.
const TOP_FIELD_LEN_OFFSET: usize = 0;
/// Offset of the bottom field length within an interlaced payload.
const BOTTOM_FIELD_LEN_OFFSET: usize = 2;
/// Bytes of the `number_of_codes` field.
const CHARACTER_CODE_COUNT_LEN: usize = 1;
/// Bytes of one `character_code`.
const CHARACTER_CODE_LEN: usize = 2;

/// Offset of `bitmap_width` within a progressive pixel block.
const BITMAP_WIDTH_OFFSET: usize = 0;
/// Offset of `bitmap_height` within a progressive pixel block.
const BITMAP_HEIGHT_OFFSET: usize = 2;
/// Offset of `compressed_data_length` within a progressive pixel block.
const COMPRESSED_LEN_OFFSET: usize = 4;

/// Object coding method as defined in Table 18.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[repr(u8)]
#[non_exhaustive]
pub enum ObjectCodingMethod {
    /// Coding of pixels (interlaced).
    Pixels = 0x00,
    /// Coded as a string of characters.
    Characters = 0x01,
    /// Progressive coding of pixels.
    ProgressivePixels = 0x02,
    /// Reserved.
    Reserved(u8),
}

impl ObjectCodingMethod {
    /// Human-readable name for this coding method.
    #[must_use]
    pub fn name(&self) -> &'static str {
        match self {
            Self::Pixels => "pixels",
            Self::Characters => "characters",
            Self::ProgressivePixels => "progressive_pixels",
            Self::Reserved(_) => "reserved",
        }
    }

    fn to_bits(self) -> u8 {
        match self {
            Self::Pixels => 0x00,
            Self::Characters => 0x01,
            Self::ProgressivePixels => 0x02,
            Self::Reserved(v) => v,
        }
    }
}

broadcast_core::impl_spec_display!(ObjectCodingMethod, Reserved);

/// Data type for pixel-data sub-blocks as defined in Table 21.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[repr(u8)]
#[non_exhaustive]
pub enum DataType {
    /// 2-bit/pixel code string.
    CodeString2Bit = 0x10,
    /// 4-bit/pixel code string.
    CodeString4Bit = 0x11,
    /// 8-bit/pixel code string.
    CodeString8Bit = 0x12,
    /// 2-to-4-bit map table (2 bytes).
    MapTable2To4 = 0x20,
    /// 2-to-8-bit map table (4 bytes).
    MapTable2To8 = 0x21,
    /// 4-to-8-bit map table (16 bytes).
    MapTable4To8 = 0x22,
    /// End of object line code (0 bytes of data).
    EndOfLine = 0xF0,
    /// Reserved.
    Reserved(u8),
}

impl DataType {
    /// Human-readable name for this data type.
    #[must_use]
    pub fn name(&self) -> &'static str {
        match self {
            Self::CodeString2Bit => "2-bit_code_string",
            Self::CodeString4Bit => "4-bit_code_string",
            Self::CodeString8Bit => "8-bit_code_string",
            Self::MapTable2To4 => "2_to_4_map_table",
            Self::MapTable2To8 => "2_to_8_map_table",
            Self::MapTable4To8 => "4_to_8_map_table",
            Self::EndOfLine => "end_of_line",
            Self::Reserved(_) => "reserved",
        }
    }
}

impl DataType {
    /// The typed data type for a `data_type` byte (Table 21).
    #[must_use]
    pub const fn from_u8(code: u8) -> Self {
        match code {
            0x10 => Self::CodeString2Bit,
            0x11 => Self::CodeString4Bit,
            0x12 => Self::CodeString8Bit,
            0x20 => Self::MapTable2To4,
            0x21 => Self::MapTable2To8,
            0x22 => Self::MapTable4To8,
            0xF0 => Self::EndOfLine,
            v => Self::Reserved(v),
        }
    }

    /// The `data_type` byte of this type (Table 21).
    #[must_use]
    pub const fn to_u8(self) -> u8 {
        match self {
            Self::CodeString2Bit => 0x10,
            Self::CodeString4Bit => 0x11,
            Self::CodeString8Bit => 0x12,
            Self::MapTable2To4 => 0x20,
            Self::MapTable2To8 => 0x21,
            Self::MapTable4To8 => 0x22,
            Self::EndOfLine => 0xF0,
            Self::Reserved(v) => v,
        }
    }
}

broadcast_core::impl_spec_display!(DataType, Reserved);

/// Size of a 2-to-4 bit map table in bytes.
const MAP_TABLE_2TO4_BYTES: usize = 2;
/// Size of a 2-to-8 bit map table in bytes.
const MAP_TABLE_2TO8_BYTES: usize = 4;
/// Size of a 4-to-8 bit map table in bytes.
const MAP_TABLE_4TO8_BYTES: usize = 16;

/// Length of a `data_type`'s data, or `None` where it is not fixed by the
/// type alone (code strings, reserved types).
fn fixed_data_len(data_type: DataType) -> Option<usize> {
    match data_type {
        DataType::MapTable2To4 => Some(MAP_TABLE_2TO4_BYTES),
        DataType::MapTable2To8 => Some(MAP_TABLE_2TO8_BYTES),
        DataType::MapTable4To8 => Some(MAP_TABLE_4TO8_BYTES),
        DataType::EndOfLine => Some(0),
        _ => None,
    }
}

/// The length the `data_type` defines for `data` (Table 20): a map table's or
/// end-of-line code's fixed size, or a code string's scanned length up to and
/// including its end-of-string signal (Tables 22-26). `None` for a reserved
/// type, whose length is unknown.
fn expected_data_len(data_type: DataType, data: &[u8]) -> Option<usize> {
    if let Some(len) = fixed_data_len(data_type) {
        return Some(len);
    }
    match data_type {
        DataType::CodeString2Bit if !data.is_empty() => Some(scan_2bit_code_string(data).0),
        DataType::CodeString4Bit if !data.is_empty() => Some(scan_4bit_code_string(data).0),
        DataType::CodeString8Bit if !data.is_empty() => Some(scan_8bit_code_string(data).0),
        DataType::CodeString2Bit | DataType::CodeString4Bit | DataType::CodeString8Bit => Some(0),
        _ => None,
    }
}

/// A pixel-data sub-block (Table 20).
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct PixelDataSubBlock<'a> {
    /// The data_type.
    data_type: DataType,
    /// The payload data following the data_type byte.
    /// For code strings this is the entire RLE token stream including
    /// the end-of-string marker and byte-alignment stuffing.
    /// For map tables this is the fixed-size table data.
    #[cfg_attr(feature = "serde", serde(skip))]
    data: &'a [u8],
    /// Whether a code string ran to the end of its field without its
    /// `end_of_string_signal` (Table 22/24/26); the decoder can still use its
    /// runs, and conformance() reports it. Always false for non-code-string
    /// sub-blocks and for sub-blocks built with `new`.
    #[cfg_attr(feature = "serde", serde(skip))]
    unterminated: bool,
}

impl<'a> PixelDataSubBlock<'a> {
    /// A sub-block of `data_type` carrying `data`, checked against the length
    /// Table 20 gives that type: a map table is 2, 4 or 16 bytes, an
    /// end-of-line code carries no data, a code string runs to its
    /// end-of-string signal, and a reserved type is refused because its
    /// length is unknown.
    ///
    /// # Errors
    /// [`Error::SubBlockLength`] when `data` is not the length `data_type`
    /// defines.
    pub fn new(data_type: DataType, data: &'a [u8]) -> Result<Self> {
        let Some(expected) = expected_data_len(data_type, data) else {
            return Err(Error::SubBlockLength {
                data_type,
                expected: 0,
                actual: data.len(),
            });
        };
        if data.len() != expected {
            return Err(Error::SubBlockLength {
                data_type,
                expected,
                actual: data.len(),
            });
        }
        Ok(Self {
            data_type,
            data,
            unterminated: false,
        })
    }

    /// Whether this code-string sub-block reached the end of its field
    /// without an `end_of_string_signal` (Tables 22, 24, 26): the scan
    /// clamped to the field length, and `conformance()` reports it as a
    /// shall-rule breach. False for a sub-block built by [`Self::new`] and
    /// for non-code-string sub-blocks.
    #[must_use]
    pub fn is_unterminated(&self) -> bool {
        self.unterminated
    }

    fn with_unterminated(mut self, unterminated: bool) -> Self {
        self.unterminated = unterminated;
        self
    }

    /// The `data_type` (Table 21).
    #[must_use]
    pub fn data_type(&self) -> DataType {
        self.data_type
    }

    /// The payload bytes following the `data_type` byte.
    #[must_use]
    pub fn data(&self) -> &'a [u8] {
        self.data
    }

    /// Decode this sub-block's pixel runs (Tables 22-26), if it is a
    /// 2/4/8-bit pixel-data code string — `None` for a map-table or
    /// end-of-line sub-block, neither of which is an RLE token stream.
    ///
    /// Yields typed [`PixelRun`]s instead of exposing `data` as raw RLE
    /// bytes for the caller to decode itself (#1108/DS-W5). `data` (the
    /// undecoded token stream, including any trailing byte-alignment
    /// stuffing) is kept as-is alongside this, since round-tripping the
    /// segment byte-exact depends on preserving it verbatim.
    #[must_use]
    pub fn runs(&self) -> Option<PixelRunIter<'a>> {
        let depth = self.depth()?;
        Some(PixelRunIter {
            data: self.data,
            bitpos: 0,
            depth,
            done: false,
            reserved_runs: 0,
        })
    }

    /// The pixel depth of this sub-block, if it is a 2/4/8-bit code string.
    #[must_use]
    pub fn depth(&self) -> Option<PixelDepth> {
        match self.data_type {
            DataType::CodeString2Bit => Some(PixelDepth::Two),
            DataType::CodeString4Bit => Some(PixelDepth::Four),
            DataType::CodeString8Bit => Some(PixelDepth::Eight),
            _ => None,
        }
    }

    fn serialized_len(&self) -> usize {
        1 + self.data.len()
    }

    fn serialize_into(&self, buf: &mut [u8]) {
        buf[0] = self.data_type.to_u8();
        buf[1..1 + self.data.len()].copy_from_slice(self.data);
    }
}

/// The Table 19 `8_stuff_bits` after an interlaced-pixels object's field
/// data blocks (EN 300 743 §7.2.5.1, Table 18/19): absent (`stuffing_length`
/// 0), the recommended one byte `0000 0000`, or anything else a legacy encoder
/// wrote, kept verbatim for a byte-exact round trip.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub enum Stuffing {
    /// No stuffing byte (`stuffing_length` 0, Table 19: odd block-length sum).
    Absent,
    /// The recommended one `8_stuff_bits` byte, `0000 0000` (Table 19:
    /// `stuffing_length` 1, even block-length sum).
    Recommended,
    /// Bytes that are neither absent nor the recommended single zero byte:
    /// a non-zero `8_stuff_bits`, or more than one byte (Table 18: legacy
    /// encoders may operate differently); kept verbatim.
    Other(alloc::vec::Vec<u8>),
}

impl Stuffing {
    /// Human-readable name for the stuffing form.
    #[must_use]
    pub fn name(&self) -> &'static str {
        match self {
            Self::Absent => "absent",
            Self::Recommended => "recommended",
            Self::Other(_) => "other",
        }
    }
}

broadcast_core::impl_spec_display!(Stuffing);

impl Stuffing {
    /// The stuffing the recommended encoder writes for field data blocks
    /// whose lengths sum to `field_bytes` (Table 19): `Recommended` (one
    /// `0x00` byte) when the sum is even, `Absent` when odd, so the segment's
    /// `segment_length` stays even.
    #[must_use]
    pub const fn recommended(field_bytes: usize) -> Self {
        if field_bytes.is_multiple_of(2) {
            Self::Recommended
        } else {
            Self::Absent
        }
    }

    /// The stuffing bytes this variant writes after the field data blocks.
    #[must_use]
    pub fn bytes(&self) -> &[u8] {
        match self {
            Self::Absent => &[],
            Self::Recommended => &[0],
            Self::Other(bytes) => bytes,
        }
    }
}

/// An interlaced-pixels object data payload (coding method 0x00).
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct InterlacedPixelsData<'a> {
    /// Top-field pixel-data sub-blocks.
    #[cfg_attr(feature = "serde", serde(borrow))]
    pub top_sub_blocks: alloc::vec::Vec<PixelDataSubBlock<'a>>,
    /// Bottom-field pixel-data sub-blocks.
    #[cfg_attr(feature = "serde", serde(borrow))]
    pub bottom_sub_blocks: alloc::vec::Vec<PixelDataSubBlock<'a>>,
    /// The Table 19 `8_stuff_bits` after the field data blocks.
    #[cfg_attr(feature = "serde", serde(skip))]
    pub stuffing: Stuffing,
}

impl<'a> InterlacedPixelsData<'a> {
    /// Whether the bottom field repeats the top field: true when
    /// `bottom_field_data_block_length` is 0, in which case the top field's
    /// data is also the bottom field's (EN 300 743 §7.2.5.1, Table 18:
    /// `bottom_field_data_block_length` "0x0000").
    #[must_use]
    pub fn bottom_repeats_top(&self) -> bool {
        self.bottom_sub_blocks.is_empty()
    }

    /// The sub-blocks to use for the bottom field: the bottom field's own
    /// when `bottom_field_data_block_length` is non-zero, else the top
    /// field's (EN 300 743 §7.2.5.1: a bottom length of 0 means the top
    /// field's data applies to the bottom field too).
    #[must_use]
    pub fn bottom_field_sub_blocks(&self) -> &[PixelDataSubBlock<'a>] {
        if self.bottom_repeats_top() {
            &self.top_sub_blocks
        } else {
            &self.bottom_sub_blocks
        }
    }

    /// A payload built from its sub-blocks, with the Table 19 stuffing the
    /// recommended encoder writes for their byte lengths (one `0x00` byte
    /// when the two block lengths sum to an even number, none when odd).
    #[must_use]
    pub fn new(
        top_sub_blocks: alloc::vec::Vec<PixelDataSubBlock<'a>>,
        bottom_sub_blocks: alloc::vec::Vec<PixelDataSubBlock<'a>>,
    ) -> Self {
        let field_bytes: usize = top_sub_blocks
            .iter()
            .chain(bottom_sub_blocks.iter())
            .map(|s| s.serialized_len())
            .sum();
        Self {
            top_sub_blocks,
            bottom_sub_blocks,
            stuffing: Stuffing::recommended(field_bytes),
        }
    }
}

/// A progressive pixel block (Table 27, coding method 0x02).
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct ProgressivePixelBlock<'a> {
    /// Bitmap width in pixels.
    pub bitmap_width: u16,
    /// Bitmap height in pixels.
    pub bitmap_height: u16,
    /// Compressed data (zlib/DEFLATE) — opaque.
    #[cfg_attr(feature = "serde", serde(skip))]
    pub compressed_data: &'a [u8],
    /// Bytes `segment_length` counts after `compressed_data`, kept so the
    /// segment serializes back at its own length.
    #[cfg_attr(feature = "serde", serde(skip))]
    pub trailing: &'a [u8],
}

/// Object data payload variants.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub enum ObjectDataPayload<'a> {
    /// Interlaced/bitmap pixel data.
    #[cfg_attr(feature = "serde", serde(borrow))]
    InterlacedPixels(InterlacedPixelsData<'a>),
    /// Character string. `number_of_codes` (Table 17) is derived from
    /// `character_codes.len()` on serialize, rather than stored — a stored
    /// count could diverge from the data it's supposed to describe (#1108/
    /// DS-W3).
    Characters {
        /// Character codes (16-bit each).
        character_codes: alloc::vec::Vec<u16>,
        /// Bytes `segment_length` counts after the character codes, kept so
        /// the segment serializes back at its own length.
        #[cfg_attr(feature = "serde", serde(skip))]
        trailing: &'a [u8],
    },
    /// Progressive pixel block (zlib-compressed).
    #[cfg_attr(feature = "serde", serde(borrow))]
    ProgressivePixels(ProgressivePixelBlock<'a>),
    /// Reserved coding method — raw data preserved.
    Reserved {
        /// The coding method value (0x03 or unknown).
        coding_method: u8,
        /// Raw payload bytes.
        #[cfg_attr(feature = "serde", serde(skip))]
        data: &'a [u8],
    },
}

/// Object Data Segment.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct ObjectDataSegment<'a> {
    /// The page_id from the segment header.
    pub page_id: u16,
    /// Object identifier.
    pub object_id: u16,
    /// Object version number (modulo 16).
    pub object_version_number: u8,
    /// Object coding method.
    pub object_coding_method: ObjectCodingMethod,
    /// Non-modifying colour flag.
    pub non_modifying_colour_flag: bool,
    /// The reserved bit after `non_modifying_colour_flag` (bit `[0]` of the
    /// flags byte), written back as received.
    pub reserved: u8,
    /// The payload data.
    #[cfg_attr(feature = "serde", serde(borrow))]
    pub payload: ObjectDataPayload<'a>,
}

/// One decoded run from a 2/4/8-bit pixel-data code string (Tables 22-26):
/// `run_length` (>= 1) consecutive pixels painted with CLUT entry `pixel_code`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PixelRun {
    /// The CLUT entry index for this run.
    pub pixel_code: u8,
    /// How many consecutive pixels carry `pixel_code`.
    pub run_length: u32,
}

/// Bit depth of a pixel-data code string (Tables 22, 24, 26), and so which of
/// a CLUT entry's `2-bit/entry`, `4-bit/entry` and `8-bit/entry` flags applies
/// to its pixels (Table 16).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub enum PixelDepth {
    /// 2 bits per pixel.
    Two,
    /// 4 bits per pixel.
    Four,
    /// 8 bits per pixel.
    Eight,
}

impl PixelDepth {
    /// Human-readable name for this depth.
    #[must_use]
    pub fn name(&self) -> &'static str {
        match self {
            Self::Two => "2-bit",
            Self::Four => "4-bit",
            Self::Eight => "8-bit",
        }
    }
}

broadcast_core::impl_spec_display!(PixelDepth);

/// A lazy decoder over one 2/4/8-bit pixel-data code string's RLE pixel runs
/// (Tables 22-26), returned by [`PixelDataSubBlock::runs`]. Stops at the
/// string's `end_of_string_signal`, or at the data boundary if that comes
/// first (never reads past the sub-block's own `data`).
#[derive(Debug, Clone)]
pub struct PixelRunIter<'a> {
    data: &'a [u8],
    bitpos: usize,
    depth: PixelDepth,
    done: bool,
    reserved_runs: u32,
}

/// Fewest pixels an 8-bit code string's coloured run may carry (Table 26:
/// `run_length_3-127`, "shall not have a value of less than three").
const RUN_LENGTH_8BIT_COLOURED_MIN: u32 = 3;

impl PixelRunIter<'_> {
    /// How many runs the iterator has decoded that the spec forbids: an
    /// 8-bit code string coloured run (`switch_1 = 1`) whose `run_length` is
    /// below 3 (Table 26). A run of 1 or 2 is still painted (best effort);
    /// a run of 0 paints nothing and stops the string.
    #[must_use]
    pub fn reserved_runs(&self) -> u32 {
        self.reserved_runs
    }

    /// Read `n` (<= 8) bits starting at bit offset `bp`, big-endian,
    /// zero-padded past the end of `data` (never panics/reads out of bounds).
    fn bits(&self, bp: usize, n: usize) -> u8 {
        let byte_idx = bp / u8::BITS as usize;
        let bit_idx = bp % u8::BITS as usize;
        if byte_idx >= self.data.len() {
            return 0;
        }
        if bit_idx + n <= u8::BITS as usize {
            (self.data[byte_idx] >> (u8::BITS as usize - bit_idx - n)) & ((1u16 << n) - 1) as u8
        } else {
            let first_bits = u8::BITS as usize - bit_idx;
            let v1 = ((self.data[byte_idx] & ((1u8 << first_bits) - 1)) as u16) << (n - first_bits);
            let v2 = if byte_idx + 1 < self.data.len() {
                (self.data[byte_idx + 1] >> (u8::BITS as usize - (n - first_bits))) as u16
            } else {
                0
            };
            (v1 | v2) as u8
        }
    }

    /// Table 22/23.
    fn next_2bit(&mut self) -> Option<PixelRun> {
        let b2 = self.bits(self.bitpos, NARROW_CODE_BITS);
        self.bitpos += NARROW_CODE_BITS;
        if b2 != 0 {
            return Some(PixelRun {
                pixel_code: b2,
                run_length: 1,
            });
        }
        let s1 = self.bits(self.bitpos, SWITCH_BITS);
        self.bitpos += SWITCH_BITS;
        if s1 == 1 {
            let n = self.bits(self.bitpos, RUN_COUNT_NARROW_BITS);
            self.bitpos += RUN_COUNT_NARROW_BITS;
            let code = self.bits(self.bitpos, NARROW_CODE_BITS);
            self.bitpos += NARROW_CODE_BITS;
            return Some(PixelRun {
                pixel_code: code,
                run_length: u32::from(n) + RUN_LENGTH_2BIT_COLOURED,
            });
        }
        let s2 = self.bits(self.bitpos, SWITCH_BITS);
        self.bitpos += SWITCH_BITS;
        if s2 == 1 {
            return Some(PixelRun {
                pixel_code: 0,
                run_length: 1,
            });
        }
        let s3 = self.bits(self.bitpos, NARROW_CODE_BITS);
        self.bitpos += NARROW_CODE_BITS;
        match s3 {
            0b01 => Some(PixelRun {
                pixel_code: 0,
                run_length: RUN_LENGTH_PIXEL_PAIR,
            }),
            0b10 => {
                let n = self.bits(self.bitpos, WIDE_CODE_BITS);
                self.bitpos += WIDE_CODE_BITS;
                let code = self.bits(self.bitpos, NARROW_CODE_BITS);
                self.bitpos += NARROW_CODE_BITS;
                Some(PixelRun {
                    pixel_code: code,
                    run_length: u32::from(n) + RUN_LENGTH_2BIT_MEDIUM,
                })
            }
            0b11 => {
                let n = self.bits(self.bitpos, BYTE_CODE_BITS);
                self.bitpos += BYTE_CODE_BITS;
                let code = self.bits(self.bitpos, NARROW_CODE_BITS);
                self.bitpos += NARROW_CODE_BITS;
                Some(PixelRun {
                    pixel_code: code,
                    run_length: u32::from(n) + RUN_LENGTH_2BIT_LONG,
                })
            }
            _ => {
                // 0b00: end_of_string.
                self.done = true;
                None
            }
        }
    }

    /// Table 24/25.
    fn next_4bit(&mut self) -> Option<PixelRun> {
        let b4 = self.bits(self.bitpos, WIDE_CODE_BITS);
        self.bitpos += WIDE_CODE_BITS;
        if b4 != 0 {
            return Some(PixelRun {
                pixel_code: b4,
                run_length: 1,
            });
        }
        let s1 = self.bits(self.bitpos, SWITCH_BITS);
        self.bitpos += SWITCH_BITS;
        if s1 == 0 {
            // Table 24: `if (next_bits(3) != '000') run_length_3-9 else
            // end_of_string_signal`. The 3-bit field is read first; 000 ends
            // the string (not a run of 2), 001..111 is the length minus 2.
            let n3 = self.bits(self.bitpos, RUN_COUNT_NARROW_BITS);
            self.bitpos += RUN_COUNT_NARROW_BITS;
            if n3 == 0 {
                self.done = true;
                return None;
            }
            return Some(PixelRun {
                pixel_code: 0,
                run_length: u32::from(n3) + RUN_LENGTH_4BIT_SHORT,
            });
        }
        let s2 = self.bits(self.bitpos, SWITCH_BITS);
        self.bitpos += SWITCH_BITS;
        if s2 == 0 {
            // run_length_4-7 (2 bits, value + 4) + 4-bit pixel code.
            let n2 = self.bits(self.bitpos, NARROW_CODE_BITS);
            self.bitpos += NARROW_CODE_BITS;
            let code = self.bits(self.bitpos, WIDE_CODE_BITS);
            self.bitpos += WIDE_CODE_BITS;
            return Some(PixelRun {
                pixel_code: code,
                run_length: u32::from(n2) + RUN_LENGTH_4BIT_NARROW,
            });
        }
        let s3 = self.bits(self.bitpos, NARROW_CODE_BITS);
        self.bitpos += NARROW_CODE_BITS;
        match s3 {
            0b00 => Some(PixelRun {
                pixel_code: 0,
                run_length: 1,
            }),
            0b01 => Some(PixelRun {
                pixel_code: 0,
                run_length: RUN_LENGTH_PIXEL_PAIR,
            }),
            0b10 => {
                let n = self.bits(self.bitpos, WIDE_CODE_BITS);
                self.bitpos += WIDE_CODE_BITS;
                let code = self.bits(self.bitpos, WIDE_CODE_BITS);
                self.bitpos += WIDE_CODE_BITS;
                Some(PixelRun {
                    pixel_code: code,
                    run_length: u32::from(n) + RUN_LENGTH_4BIT_MEDIUM,
                })
            }
            _ => {
                let n = self.bits(self.bitpos, BYTE_CODE_BITS);
                self.bitpos += BYTE_CODE_BITS;
                let code = self.bits(self.bitpos, WIDE_CODE_BITS);
                self.bitpos += WIDE_CODE_BITS;
                Some(PixelRun {
                    pixel_code: code,
                    run_length: u32::from(n) + RUN_LENGTH_4BIT_LONG,
                })
            }
        }
    }

    /// Table 26. Always byte-aligned, so this indexes `data` directly rather
    /// than going through the bit reader.
    fn next_8bit(&mut self) -> Option<PixelRun> {
        let pos = self.bitpos / u8::BITS as usize;
        if pos >= self.data.len() {
            self.done = true;
            return None;
        }
        let b0 = self.data[pos];
        if b0 != 0 {
            self.bitpos += BYTE_CODE_BITS;
            return Some(PixelRun {
                pixel_code: b0,
                run_length: 1,
            });
        }
        if pos + 1 >= self.data.len() {
            self.done = true;
            return None;
        }
        let b1 = self.data[pos + 1];
        if (b1 >> SWITCH_SHIFT) & 1 == 0 {
            let rl = b1 & RUN_LENGTH_7BIT_MASK;
            self.bitpos += RUN_HEADER_BYTES * u8::BITS as usize;
            if rl == 0 {
                self.done = true;
                return None;
            }
            return Some(PixelRun {
                pixel_code: 0,
                run_length: u32::from(rl),
            });
        }
        // switch_1 == 1: run_length_3-127 + 8-bit pixel-code.
        if pos + RUN_HEADER_BYTES >= self.data.len() {
            self.done = true;
            return None;
        }
        let rl = u32::from(b1 & RUN_LENGTH_7BIT_MASK);
        let code = self.data[pos + RUN_HEADER_BYTES];
        self.bitpos += COLOURED_RUN_BYTES * u8::BITS as usize;
        if rl < RUN_LENGTH_8BIT_COLOURED_MIN {
            self.reserved_runs += 1;
            if rl == 0 {
                return None;
            }
        }
        Some(PixelRun {
            pixel_code: code,
            run_length: rl,
        })
    }
}

impl Iterator for PixelRunIter<'_> {
    type Item = PixelRun;

    fn next(&mut self) -> Option<PixelRun> {
        if self.done {
            return None;
        }
        match self.depth {
            PixelDepth::Two => self.next_2bit(),
            PixelDepth::Four => self.next_4bit(),
            PixelDepth::Eight => self.next_8bit(),
        }
    }
}

/// Scan a 2-bit/pixel_code_string to find its end marker and total byte
/// length. Returns the number of bytes consumed INCLUDING any trailing 2-bit
/// stuffing, and whether the `end_of_string_signal` (`switch_3` = 00) was
/// seen before the data ended. Table 22, 23.
fn scan_2bit_code_string(data: &[u8]) -> (usize, bool) {
    let mut bitpos: usize = 0;
    let bits = |bp: usize, n: usize| -> u8 {
        let byte_idx = bp / u8::BITS as usize;
        let bit_idx = bp % u8::BITS as usize;
        if byte_idx >= data.len() {
            return 0;
        }
        if bit_idx + n <= u8::BITS as usize {
            (data[byte_idx] >> (u8::BITS as usize - bit_idx - n)) & ((1u16 << n) - 1) as u8
        } else {
            let first_bits = u8::BITS as usize - bit_idx;
            let v1 = ((data[byte_idx] & ((1u8 << first_bits) - 1)) as u16) << (n - first_bits);
            let v2 = if byte_idx + 1 < data.len() {
                (data[byte_idx + 1] >> (u8::BITS as usize - (n - first_bits))) as u16
            } else {
                0
            };
            (v1 | v2) as u8
        }
    };
    let mut terminated = false;
    loop {
        let b2 = bits(bitpos, NARROW_CODE_BITS);
        bitpos += NARROW_CODE_BITS;
        if bitpos > data.len() * u8::BITS as usize {
            break;
        }
        if b2 != 0 {
            continue;
        }
        // 2-bit_zero, check switch_1
        let s1 = bits(bitpos, SWITCH_BITS);
        bitpos += SWITCH_BITS;
        if bitpos > data.len() * u8::BITS as usize {
            break;
        }
        if s1 == 1 {
            // run_length_3-10 (3 bits) + 2-bitpixel-code (2 bits)
            bitpos += RUN_COUNT_NARROW_BITS + NARROW_CODE_BITS;
            if bitpos > data.len() * u8::BITS as usize {
                break;
            }
            continue;
        }
        let s2 = bits(bitpos, SWITCH_BITS);
        bitpos += SWITCH_BITS;
        if bitpos > data.len() * u8::BITS as usize {
            break;
        }
        if s2 == 1 {
            // 1 pixel in colour 0
            continue;
        }
        let s3 = bits(bitpos, NARROW_CODE_BITS);
        bitpos += NARROW_CODE_BITS;
        if bitpos > data.len() * u8::BITS as usize {
            break;
        }
        match s3 {
            0b00 => {
                terminated = true;
                break;
            }
            0b01 => continue, // 2 pixels in colour 0
            0b10 => {
                bitpos += WIDE_CODE_BITS + NARROW_CODE_BITS; // run_length_12-27 + pixel-code
            }
            0b11 => {
                bitpos += BYTE_CODE_BITS + NARROW_CODE_BITS; // run_length_29-284 + pixel-code
            }
            _ => {}
        }
    }
    // Byte-align: the sub-block includes 2_stuff_bits if not byte-aligned
    let byte_len = bitpos.div_ceil(u8::BITS as usize);
    (byte_len.min(data.len()), terminated)
}

/// Scan a 4-bit/pixel_code_string: total byte length including any trailing
/// 4-bit stuffing, and whether the end_of_string_signal was seen. Table 24,
/// 25.
fn scan_4bit_code_string(data: &[u8]) -> (usize, bool) {
    let mut bitpos: usize = 0;
    let bits = |bp: usize, n: usize| -> u8 {
        let byte_idx = bp / u8::BITS as usize;
        let bit_idx = bp % u8::BITS as usize;
        if byte_idx >= data.len() {
            return 0;
        }
        if bit_idx + n <= u8::BITS as usize {
            (data[byte_idx] >> (u8::BITS as usize - bit_idx - n)) & ((1u16 << n) - 1) as u8
        } else {
            let first_bits = u8::BITS as usize - bit_idx;
            let v1 = ((data[byte_idx] & ((1u8 << first_bits) - 1)) as u16) << (n - first_bits);
            let v2 = if byte_idx + 1 < data.len() {
                (data[byte_idx + 1] >> (u8::BITS as usize - (n - first_bits))) as u16
            } else {
                0
            };
            (v1 | v2) as u8
        }
    };
    let total_bits = data.len() * u8::BITS as usize;
    let mut terminated = false;
    loop {
        let b4 = bits(bitpos, WIDE_CODE_BITS);
        bitpos += WIDE_CODE_BITS;
        if bitpos > total_bits {
            break;
        }
        if b4 != 0 {
            continue;
        }
        // 4-bit_zero
        let s1 = bits(bitpos, SWITCH_BITS);
        bitpos += SWITCH_BITS;
        if bitpos > total_bits {
            break;
        }
        if s1 == 0 {
            let n3 = bits(bitpos, RUN_COUNT_NARROW_BITS);
            bitpos += RUN_COUNT_NARROW_BITS;
            if bitpos > total_bits {
                break;
            }
            if n3 == 0 {
                // end_of_string_signal
                terminated = true;
                break;
            }
            // run_length_3-9 in colour 0
            continue;
        }
        let s2 = bits(bitpos, SWITCH_BITS);
        bitpos += SWITCH_BITS;
        if bitpos > total_bits {
            break;
        }
        if s2 == 0 {
            // run_length_4-7 (2 bits) + 4-bit_pixel-code
            bitpos += NARROW_CODE_BITS + WIDE_CODE_BITS;
            if bitpos > total_bits {
                break;
            }
            continue;
        }
        let s3 = bits(bitpos, NARROW_CODE_BITS);
        bitpos += NARROW_CODE_BITS;
        if bitpos > total_bits {
            break;
        }
        match s3 {
            0b00 | 0b01 => continue, // 1 or 2 pixels in colour 0
            0b10 => {
                bitpos += WIDE_CODE_BITS + WIDE_CODE_BITS; // run_length_9-24 + pixel-code
                if bitpos > total_bits {
                    break;
                }
            }
            0b11 => {
                bitpos += BYTE_CODE_BITS + WIDE_CODE_BITS; // run_length_25-280 + pixel-code
                if bitpos > total_bits {
                    break;
                }
            }
            _ => {}
        }
    }
    // Byte-align: if not byte-aligned, 4_stuff_bits are implied
    let byte_len = bitpos.div_ceil(u8::BITS as usize);
    (byte_len.min(data.len()), terminated)
}

/// Scan an 8-bit/pixel_code_string: total byte length and whether the
/// end_of_string_signal was seen before the data ended. Table 26.
fn scan_8bit_code_string(data: &[u8]) -> (usize, bool) {
    let mut pos: usize = 0;
    let mut terminated = false;
    loop {
        if pos >= data.len() {
            break;
        }
        if data[pos] != 0 {
            pos += 1;
            continue;
        }
        if pos + 1 >= data.len() {
            pos += 1;
            break;
        }
        let b = data[pos + 1];
        let s1 = (b >> SWITCH_SHIFT) & 1;
        if s1 == 0 {
            let rl = b & RUN_LENGTH_7BIT_MASK;
            if rl == 0 {
                // end_of_string_signal
                pos += RUN_HEADER_BYTES;
                terminated = true;
                break;
            }
            // run_length_1-127 in colour 0
            pos += RUN_HEADER_BYTES;
        } else {
            // run_length_3-127 + 8-bitpixel-code
            pos += COLOURED_RUN_BYTES;
        }
    }
    (pos.min(data.len()), terminated)
}

/// Parse pixel-data sub-blocks from raw bytes, bounded by the given field length.
///
/// Walks data_type-delimited sub-blocks: code strings are scanned to their
/// terminator, map tables have fixed sizes, 0xF0 (end-of-line) has no data.
/// Every sub-block is checked by [`PixelDataSubBlock::new`].
fn parse_pixel_sub_blocks<'a>(
    bytes: &'a [u8],
    field_len: usize,
) -> Result<alloc::vec::Vec<PixelDataSubBlock<'a>>> {
    let end = field_len.min(bytes.len());
    let field = &bytes[..end];
    let mut blocks = alloc::vec::Vec::new();
    let mut pos: usize = 0;
    while pos < field.len() {
        let data_type = DataType::from_u8(field[pos]);
        pos += 1; // consume data_type byte

        let (data_len, terminated) = match data_type {
            DataType::CodeString2Bit => {
                let (len, done) = scan_2bit_code_string(&field[pos..]);
                (len, done)
            }
            DataType::CodeString4Bit => {
                let (len, done) = scan_4bit_code_string(&field[pos..]);
                (len, done)
            }
            DataType::CodeString8Bit => {
                let (len, done) = scan_8bit_code_string(&field[pos..]);
                (len, done)
            }
            DataType::MapTable2To4 | DataType::MapTable2To8 | DataType::MapTable4To8 => {
                (fixed_data_len(data_type).unwrap_or_default(), true)
            }
            DataType::EndOfLine => (0, true),
            DataType::Reserved(_) => {
                return Err(Error::SubBlockLength {
                    data_type,
                    expected: 0,
                    actual: field.len() - pos,
                });
            }
        };

        let block_end = pos + data_len;
        if block_end > field.len() {
            return Err(Error::SubBlockLength {
                data_type,
                expected: data_len,
                actual: field.len() - pos,
            });
        }
        let block_data = &field[pos..block_end];
        blocks.push(PixelDataSubBlock::new(data_type, block_data)?.with_unterminated(!terminated));
        pos = block_end;
    }
    Ok(blocks)
}

/// `what` of a reserved `object_coding_method` (Table 18).
const ODS_CODING_METHOD_RULE: &str =
    "object_data: reserved object_coding_method, raw payload kept (Table 18)";
/// `what` of an 8-bit coloured run shorter than 3 (Table 26).
const ODS_RESERVED_RUN_RULE: &str =
    "object_data: 8-bit coloured run_length shall not be less than three (Table 26)";
/// `what` of bytes after a progressive pixel block's compressed data
/// (Table 27: `compressed_data_block_length` should reach the segment's end).
const ODS_PROGRESSIVE_TRAILING_RULE: &str =
    "object_data: trailing bytes after the progressive pixel block, kept verbatim (Table 27)";
/// `what` of a code-string sub-block whose `end_of_string_signal` is missing
/// before the end of its field (Tables 22, 24, 26).
const ODS_UNTERMINATED_RULE: &str = "object_data: code string has no end_of_string_signal before the end of its field (Tables 22, 24, 26)";
/// `what` of stuffing that is neither absent nor the recommended single
/// `0000 0000` byte (Tables 18, 19).
const ODS_STUFFING_RULE: &str =
    "object_data: stuffing_length should be zero or one, extra bytes kept verbatim (Table 18)";

impl ObjectDataSegment<'_> {
    /// Report EN 300 743 shall rules this segment breaks, as
    /// `broadcast_core::damage::Damage` pushed to `out`: a reserved
    /// `object_coding_method`, 8-bit coloured runs below 3, and extra
    /// stuffing bytes.
    pub fn conformance(&self, out: &mut alloc::vec::Vec<broadcast_core::damage::Damage>) {
        use broadcast_core::damage::Severity;
        if matches!(self.object_coding_method, ObjectCodingMethod::Reserved(_)) {
            super::report(out, Severity::Degraded, ODS_CODING_METHOD_RULE);
        }
        if let ObjectDataPayload::InterlacedPixels(ip) = &self.payload {
            let mut reserved: u32 = 0;
            for sub in ip.top_sub_blocks.iter().chain(ip.bottom_sub_blocks.iter()) {
                if let Some(mut runs) = sub.runs() {
                    while runs.next().is_some() {}
                    reserved += runs.reserved_runs();
                }
            }
            if reserved != 0 {
                super::report(out, Severity::Degraded, ODS_RESERVED_RUN_RULE);
            }
            let mut unterminated = false;
            for sub in ip.top_sub_blocks.iter().chain(ip.bottom_sub_blocks.iter()) {
                if sub.is_unterminated() {
                    unterminated = true;
                }
            }
            if unterminated {
                super::report(out, Severity::Degraded, ODS_UNTERMINATED_RULE);
            }
            if matches!(ip.stuffing, Stuffing::Other(_)) {
                super::report(out, Severity::Informational, ODS_STUFFING_RULE);
            }
        }
        if let ObjectDataPayload::ProgressivePixels(pp) = &self.payload
            && !pp.trailing.is_empty()
        {
            super::report(out, Severity::Informational, ODS_PROGRESSIVE_TRAILING_RULE);
        }
    }
}

impl<'a> Parse<'a> for ObjectDataSegment<'a> {
    type Error = Error;

    fn parse(bytes: &'a [u8]) -> Result<Self> {
        need_in(bytes, HEADER_LEN + FIXED_LEN, "object_data_segment")?;
        if bytes[0] != crate::pes_data_field::SYNC_BYTE {
            return Err(Error::InvalidSync(broadcast_core::error::InvalidSync::new(
                "sync_byte",
                u32::from(crate::pes_data_field::SYNC_BYTE),
                u32::from(bytes[0]),
            )));
        }
        if bytes[SEGMENT_TYPE_OFFSET] != SEGMENT_TYPE {
            return Err(Error::UnknownSegmentType(bytes[SEGMENT_TYPE_OFFSET]));
        }
        let page_id = Reader::at(bytes, PAGE_ID_OFFSET).u16("PAGE_ID")?;
        let segment_length =
            Reader::at(bytes, SEGMENT_LENGTH_OFFSET).u16("SEGMENT_LENGTH")? as usize;
        let total = HEADER_LEN + segment_length;
        need_in(bytes, total, "object_data_segment data")?;
        let body = &bytes[HEADER_LEN..HEADER_LEN + segment_length];
        need_in(body, FIXED_LEN, "object_data_segment body")?;
        let object_id = Reader::at(body, OBJECT_ID_OFFSET).u16("OBJECT_ID")?;
        let object_version_number = body[OBJECT_FLAGS_OFFSET] >> OBJECT_VERSION_SHIFT;
        let coding_method_bits =
            (body[OBJECT_FLAGS_OFFSET] >> CODING_METHOD_SHIFT) & CODING_METHOD_MASK;
        let non_modifying_colour_flag =
            (body[OBJECT_FLAGS_OFFSET] & NON_MODIFYING_COLOUR_FLAG_MASK) != 0;
        let reserved = body[OBJECT_FLAGS_OFFSET] & OBJECT_RFU_MASK;

        let object_coding_method = match coding_method_bits {
            0x00 => ObjectCodingMethod::Pixels,
            0x01 => ObjectCodingMethod::Characters,
            0x02 => ObjectCodingMethod::ProgressivePixels,
            v => ObjectCodingMethod::Reserved(v),
        };

        let payload_data = &body[FIXED_LEN..];

        let payload = match coding_method_bits {
            0x00 => {
                need_in(
                    payload_data,
                    INTERLACE_LEN_LEN,
                    "object_data interlace lengths",
                )?;
                let top_len =
                    Reader::at(payload_data, TOP_FIELD_LEN_OFFSET).u16("TOP_FIELD_LEN")? as usize;
                let bottom_len = Reader::at(payload_data, BOTTOM_FIELD_LEN_OFFSET)
                    .u16("BOTTOM_FIELD_LEN")? as usize;

                let top_start = INTERLACE_LEN_LEN;
                let top_end = top_start + top_len;
                let bottom_start = top_end;
                let bottom_end = bottom_start + bottom_len;

                need_in(payload_data, bottom_end, "object_data pixel sub-blocks")?;

                // stuffing_length (Table 18) = segment_length - 7 - top_len -
                // bottom_len (7 = FIXED_LEN + INTERLACE_LEN_LEN); this is
                // exactly `payload_data.len() - bottom_end`, since
                // `payload_data` was already sliced to `segment_length -
                // FIXED_LEN`. Table 19 recommends one `0000 0000` byte when
                // the block lengths sum to an even number and none when odd;
                // legacy encoders may write otherwise (Table 18), so a
                // non-zero or multi-byte stuffing is kept verbatim and
                // reported by conformance().
                let stuffing_bytes = &payload_data[bottom_end..];
                let stuffing = match stuffing_bytes {
                    [] => Stuffing::Absent,
                    [0] => Stuffing::Recommended,
                    other => Stuffing::Other(other.to_vec()),
                };

                let top_sub_blocks =
                    parse_pixel_sub_blocks(&payload_data[top_start..top_end], top_len)?;
                let bottom_sub_blocks = if bottom_len > 0 {
                    parse_pixel_sub_blocks(&payload_data[bottom_start..bottom_end], bottom_len)?
                } else {
                    alloc::vec::Vec::new()
                };

                ObjectDataPayload::InterlacedPixels(InterlacedPixelsData {
                    top_sub_blocks,
                    bottom_sub_blocks,
                    stuffing,
                })
            }
            0x01 => {
                need_in(payload_data, CHARACTER_CODE_COUNT_LEN, "character count")?;
                let number_of_codes = payload_data[0] as usize;
                let codes_len = CHARACTER_CODE_COUNT_LEN + number_of_codes * CHARACTER_CODE_LEN;
                need_in(payload_data, codes_len, "character codes")?;
                let mut codes = alloc::vec::Vec::with_capacity(number_of_codes);
                for i in 0..number_of_codes {
                    let ci = CHARACTER_CODE_COUNT_LEN + i * CHARACTER_CODE_LEN;
                    codes.push(Reader::at(payload_data, ci).u16("ci")?);
                }
                ObjectDataPayload::Characters {
                    character_codes: codes,
                    trailing: &payload_data[codes_len..],
                }
            }
            0x02 => {
                need_in(
                    payload_data,
                    PROGRESSIVE_HEADER_LEN,
                    "progressive pixel block",
                )?;
                let bitmap_width =
                    Reader::at(payload_data, BITMAP_WIDTH_OFFSET).u16("BITMAP_WIDTH")?;
                let bitmap_height =
                    Reader::at(payload_data, BITMAP_HEIGHT_OFFSET).u16("BITMAP_HEIGHT")?;
                let compressed_len =
                    Reader::at(payload_data, COMPRESSED_LEN_OFFSET).u16("COMPRESSED_LEN")? as usize;
                // Table 27: compressed_data_block_length counts the bytes
                // following it; a length past the segment's end is refused
                // because the block cannot be read. Bytes after the block
                // are kept verbatim and reported by conformance().
                need_in(
                    payload_data,
                    PROGRESSIVE_HEADER_LEN + compressed_len,
                    "compressed bitmap data",
                )?;
                ObjectDataPayload::ProgressivePixels(ProgressivePixelBlock {
                    bitmap_width,
                    bitmap_height,
                    compressed_data: &payload_data
                        [PROGRESSIVE_HEADER_LEN..PROGRESSIVE_HEADER_LEN + compressed_len],
                    trailing: &payload_data[PROGRESSIVE_HEADER_LEN + compressed_len..],
                })
            }
            _ => ObjectDataPayload::Reserved {
                coding_method: coding_method_bits,
                data: payload_data,
            },
        };

        Ok(ObjectDataSegment {
            page_id,
            object_id,
            object_version_number,
            object_coding_method,
            non_modifying_colour_flag,
            reserved,
            payload,
        })
    }
}

impl Serialize for ObjectDataSegment<'_> {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        let body_len = FIXED_LEN
            + match &self.payload {
                ObjectDataPayload::InterlacedPixels(ip) => {
                    let top_len: usize = ip.top_sub_blocks.iter().map(|s| s.serialized_len()).sum();
                    let bottom_len: usize = ip
                        .bottom_sub_blocks
                        .iter()
                        .map(|s| s.serialized_len())
                        .sum();
                    INTERLACE_LEN_LEN + top_len + bottom_len + ip.stuffing.bytes().len()
                }
                ObjectDataPayload::Characters {
                    character_codes,
                    trailing,
                } => {
                    CHARACTER_CODE_COUNT_LEN
                        + character_codes.len() * CHARACTER_CODE_LEN
                        + trailing.len()
                }
                ObjectDataPayload::ProgressivePixels(pp) => {
                    PROGRESSIVE_HEADER_LEN + pp.compressed_data.len() + pp.trailing.len()
                }
                ObjectDataPayload::Reserved { data, .. } => data.len(),
            };
        HEADER_LEN + body_len
    }

    fn serialize_into(&self, buf: &mut [u8]) -> core::result::Result<usize, Self::Error> {
        let len = self.serialized_len();
        need_out(buf, len, "ObjectDataSegment")?;
        buf[0] = crate::pes_data_field::SYNC_BYTE;
        buf[SEGMENT_TYPE_OFFSET] = SEGMENT_TYPE;
        buf[PAGE_ID_OFFSET..PAGE_ID_OFFSET + PAGE_ID_LEN]
            .copy_from_slice(&self.page_id.to_be_bytes());
        let seg_len = crate::segments::check_segment_length(len - HEADER_LEN)?;
        buf[SEGMENT_LENGTH_OFFSET..SEGMENT_LENGTH_OFFSET + SEGMENT_LENGTH_LEN]
            .copy_from_slice(&seg_len.to_be_bytes());

        buf[HEADER_LEN + OBJECT_ID_OFFSET..HEADER_LEN + OBJECT_FLAGS_OFFSET]
            .copy_from_slice(&self.object_id.to_be_bytes());
        buf[HEADER_LEN + OBJECT_FLAGS_OFFSET] = (broadcast_core::len::fit_mask(
            self.object_version_number,
            OBJECT_VERSION_MASK,
            "object_version_number",
        )? << OBJECT_VERSION_SHIFT)
            | (broadcast_core::len::fit_mask(
                self.object_coding_method.to_bits(),
                CODING_METHOD_MASK,
                "object_coding_method",
            )? << CODING_METHOD_SHIFT)
            | (u8::from(self.non_modifying_colour_flag) << NON_MODIFYING_COLOUR_FLAG_SHIFT)
            | broadcast_core::len::fit_mask(self.reserved, OBJECT_RFU_MASK, "reserved")?;

        let mut off = HEADER_LEN + FIXED_LEN;
        match &self.payload {
            ObjectDataPayload::InterlacedPixels(ip) => {
                let top_len: usize = ip.top_sub_blocks.iter().map(|s| s.serialized_len()).sum();
                let bottom_len: usize = ip
                    .bottom_sub_blocks
                    .iter()
                    .map(|s| s.serialized_len())
                    .sum();
                let top_len = broadcast_core::len::fit_u16(top_len, "top_field_data_length")?;
                let bottom_len =
                    broadcast_core::len::fit_u16(bottom_len, "bottom_field_data_length")?;
                buf[off + TOP_FIELD_LEN_OFFSET..off + BOTTOM_FIELD_LEN_OFFSET]
                    .copy_from_slice(&top_len.to_be_bytes());
                buf[off + BOTTOM_FIELD_LEN_OFFSET..off + INTERLACE_LEN_LEN]
                    .copy_from_slice(&bottom_len.to_be_bytes());
                off += INTERLACE_LEN_LEN;
                for sub in &ip.top_sub_blocks {
                    sub.serialize_into(&mut buf[off..]);
                    off += sub.serialized_len();
                }
                for sub in &ip.bottom_sub_blocks {
                    sub.serialize_into(&mut buf[off..]);
                    off += sub.serialized_len();
                }
                let stuffing = ip.stuffing.bytes();
                buf[off..off + stuffing.len()].copy_from_slice(stuffing);
                off += stuffing.len();
            }
            ObjectDataPayload::Characters {
                character_codes,
                trailing,
            } => {
                buf[off] = broadcast_core::len::fit_u8(character_codes.len(), "number_of_codes")?;
                off += CHARACTER_CODE_COUNT_LEN;
                for code in character_codes {
                    buf[off..off + CHARACTER_CODE_LEN].copy_from_slice(&code.to_be_bytes());
                    off += CHARACTER_CODE_LEN;
                }
                buf[off..off + trailing.len()].copy_from_slice(trailing);
                off += trailing.len();
            }
            ObjectDataPayload::ProgressivePixels(pp) => {
                buf[off + BITMAP_WIDTH_OFFSET..off + BITMAP_HEIGHT_OFFSET]
                    .copy_from_slice(&pp.bitmap_width.to_be_bytes());
                buf[off + BITMAP_HEIGHT_OFFSET..off + COMPRESSED_LEN_OFFSET]
                    .copy_from_slice(&pp.bitmap_height.to_be_bytes());
                let clen = broadcast_core::len::fit_u16(
                    pp.compressed_data.len(),
                    "compressed_data_length",
                )?;
                buf[off + COMPRESSED_LEN_OFFSET..off + PROGRESSIVE_HEADER_LEN]
                    .copy_from_slice(&clen.to_be_bytes());
                off += PROGRESSIVE_HEADER_LEN;
                buf[off..off + pp.compressed_data.len()].copy_from_slice(pp.compressed_data);
                off += pp.compressed_data.len();
                buf[off..off + pp.trailing.len()].copy_from_slice(pp.trailing);
                off += pp.trailing.len();
            }
            ObjectDataPayload::Reserved { data, .. } => {
                buf[off..off + data.len()].copy_from_slice(data);
                off += data.len();
            }
        }
        debug_assert_eq!(off, len);
        Ok(len)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use broadcast_core::{Parse, Serialize};

    #[test]
    fn round_trip_pixels_no_stuffing() {
        let bytes = [
            0x0F, 0x13, 0x00, 0x01, 0x00, 0x0A, 0x00, 0x0A, 0x00, 0x00, 0x03, 0x00, 0x00, 0xF0,
            0x10, 0x0A,
        ];
        let seg = ObjectDataSegment::parse(&bytes).unwrap();
        assert_eq!(seg.object_id, 10);
        assert_eq!(seg.object_coding_method, ObjectCodingMethod::Pixels);
        match &seg.payload {
            ObjectDataPayload::InterlacedPixels(ip) => {
                assert_eq!(ip.top_sub_blocks.len(), 2);
                assert_eq!(ip.top_sub_blocks[0].data_type(), DataType::EndOfLine);
                assert_eq!(ip.top_sub_blocks[1].data_type(), DataType::CodeString2Bit);
            }
            _ => panic!("expected InterlacedPixels"),
        }
        let out = seg.try_to_bytes().unwrap();
        assert_eq!(out, bytes);

        // Biting test
        let mut seg2 = seg.clone();
        seg2.object_id = 20;
        let out2 = seg2.try_to_bytes().unwrap();
        assert_ne!(out2, bytes);
        let reparse = ObjectDataSegment::parse(&out2).unwrap();
        assert_eq!(reparse.object_id, 20);
    }

    /// DS-W6 (#1108): stuffing_length (Table 18) is "either zero or one" per
    /// spec, but the spec itself notes legacy encoders may not follow that.
    /// Pre-fix, only exactly 1 trailing byte was captured (as
    /// `stuffing_byte: Option<u8>`); 2+ were silently dropped, so a segment
    /// with 2 trailing stuffing bytes didn't round-trip byte-exact.
    #[test]
    fn preserves_multi_byte_stuffing() {
        let bytes = [
            0x0F, 0x13, 0x00, 0x01, 0x00, 0x09, // header, segment_length=9
            0x00, 0x0A, 0x00, // object_id=10, version/method/flags=0 (Pixels)
            0x00, 0x00, 0x00, 0x00, // top_len=0, bottom_len=0
            0x00, 0x00, // 2 trailing stuffing bytes
        ];
        let seg = ObjectDataSegment::parse(&bytes).unwrap();
        match &seg.payload {
            ObjectDataPayload::InterlacedPixels(ip) => {
                assert_eq!(ip.stuffing, Stuffing::Other(alloc::vec![0x00, 0x00]));
            }
            _ => panic!("expected InterlacedPixels"),
        }
        let out = seg.try_to_bytes().unwrap();
        assert_eq!(out, bytes, "2 trailing stuffing bytes must round-trip");
    }

    #[test]
    fn nonzero_stuffing_byte_is_kept_verbatim() {
        let bytes = [
            0x0F, 0x13, 0x00, 0x01, 0x00, 0x08, // header, segment_length=8
            0x00, 0x0A, 0x00, // object_id=10, version/method/flags=0 (Pixels)
            0x00, 0x00, 0x00, 0x00, // top_len=0, bottom_len=0
            0x5A, // stuffing byte, not 0000 0000
        ];
        let seg = ObjectDataSegment::parse(&bytes).unwrap();
        let ObjectDataPayload::InterlacedPixels(ip) = &seg.payload else {
            panic!("expected InterlacedPixels");
        };
        assert_eq!(ip.stuffing, Stuffing::Other(alloc::vec![0x5A]));
        assert_eq!(seg.try_to_bytes().unwrap(), bytes);
        let mut out = alloc::vec::Vec::new();
        seg.conformance(&mut out);
        assert!(out.iter().any(|d| d.what() == ODS_STUFFING_RULE));
    }

    /// DS-W2 (#1108): sync_byte wasn't checked by any typed segment parser.
    #[test]
    fn rejects_bad_sync_byte() {
        let bytes = [
            0x00, 0x13, 0x00, 0x01, 0x00, 0x0A, 0x00, 0x0A, 0x00, 0x00, 0x03, 0x00, 0x00, 0xF0,
            0x10, 0x0A,
        ];
        assert!(matches!(
            ObjectDataSegment::parse(&bytes),
            Err(Error::InvalidSync(broadcast_core::error::InvalidSync {
                found: 0x00,
                ..
            }))
        ));
    }

    #[test]
    fn round_trip_multiple_sub_blocks() {
        // Top field: map-table(0x20) + end-of-line(0xF0) + 4-bit code string
        let map_table: [u8; 2] = [0x00, 0x00];
        // 4-bit code string: 5 pixels of colour 1, then end-of-string
        // 0001 0001 0001 0001 0001 0000 000 → 5 ones, zero, then switch_1=0, next 3 bits=000 → end
        let four_bit_data = [0x11, 0x11, 0x11, 0x00]; // 4 bytes
        let body: alloc::vec::Vec<u8> = [
            &[0x00u8, 0x0B, 0x00][..],
            &[0x00u8, 0x09, 0x00, 0x00][..], // top_len=9 (1+2+1+1+4)
            &[0x20u8][..],
            &map_table[..],
            &[0xF0u8][..],
            &[0x11u8][..],
            &four_bit_data[..],
        ]
        .concat();

        let mut bytes = alloc::vec![0x0F, 0x13, 0x00, 0x01]; // header up to segment_length
        let body_len = body.len() as u16;
        bytes.extend_from_slice(&body_len.to_be_bytes());
        bytes.extend_from_slice(&body);

        let seg = ObjectDataSegment::parse(&bytes).unwrap();
        match &seg.payload {
            ObjectDataPayload::InterlacedPixels(ip) => {
                assert_eq!(ip.top_sub_blocks.len(), 3, "expected 3 sub-blocks");
                assert_eq!(ip.top_sub_blocks[0].data_type(), DataType::MapTable2To4);
                assert_eq!(ip.top_sub_blocks[0].data().len(), 2);
                assert_eq!(ip.top_sub_blocks[1].data_type(), DataType::EndOfLine);
                assert_eq!(ip.top_sub_blocks[2].data_type(), DataType::CodeString4Bit);
                assert_eq!(ip.top_sub_blocks[2].data().len(), 4);
                // DS-W5 (#1108): the pixel data is also available as typed
                // runs, not just the raw RLE bytes. Cross-check that the
                // decoder consumes exactly as many bits as the (separately
                // tested, framing-critical) scanner does, on the same real
                // fixture bytes: the two must never disagree about where the
                // code string ends.
                let sub = &ip.top_sub_blocks[2];
                let (scanned_len, _) = scan_4bit_code_string(sub.data());
                let mut it = sub.runs().expect("code string sub-block has runs()");
                let mut iterations = 0;
                while it.next().is_some() {
                    iterations += 1;
                    assert!(iterations < 1_000, "runaway iterator");
                }
                assert_eq!(it.bitpos.div_ceil(8), scanned_len);
            }
            _ => panic!("expected InterlacedPixels"),
        }
        let out = seg.try_to_bytes().unwrap();
        assert_eq!(out, bytes);
    }

    /// DS-W5 (#1108): map-table and end-of-line sub-blocks aren't RLE token
    /// streams, so `runs()` must say so rather than misdecoding fixed-size
    /// table bytes as a code string.
    #[test]
    fn runs_is_none_for_non_code_string_data_types() {
        let map = PixelDataSubBlock::new(DataType::MapTable2To4, &[0x00, 0x00]).unwrap();
        assert!(map.runs().is_none());
        let eol = PixelDataSubBlock::new(DataType::EndOfLine, &[]).unwrap();
        assert!(eol.runs().is_none());
    }

    /// DS-W5 (#1108): exact decode of a hand-computed 2-bit/pixel_code_string
    /// (Table 22/23) covering the non-zero direct code and the
    /// run_length_3-10 + switch_3 branches, per §7.2.5.2.1.
    #[test]
    fn pixel_run_iter_2bit_exact() {
        // "10" (direct code 2, run 1) then "00 0 0 00" (2-bit_zero, s1=0,
        // s2=0, s3=00 -> end_of_string): 0b1000_0000 = 0x80.
        let direct = PixelDataSubBlock::new(DataType::CodeString2Bit, &[0x80]).unwrap();
        let mut it = direct.runs().unwrap();
        assert_eq!(
            it.next(),
            Some(PixelRun {
                pixel_code: 2,
                run_length: 1
            })
        );
        assert_eq!(it.next(), None);

        // "00" (2-bit_zero) "1" (s1=1) "101" (run_length field = 5 -> 5+3=8)
        // "11" (pixel_code=3): 0b0011_0111 = 0x37.
        let run = PixelDataSubBlock::new(DataType::CodeString2Bit, &[0x37]).unwrap();
        let mut it = run.runs().unwrap();
        assert_eq!(
            it.next(),
            Some(PixelRun {
                pixel_code: 3,
                run_length: 8
            })
        );
    }

    /// DS-W5 (#1108): exact decode of a hand-computed 8-bit/pixel_code_string
    /// (Table 26): a direct code, a colour-0 run, another direct code, then
    /// the end_of_string_signal.
    #[test]
    fn pixel_run_iter_8bit_exact() {
        let data = [0x05, 0x00, 0x03, 0x2A, 0x00, 0x00];
        let sub = PixelDataSubBlock::new(DataType::CodeString8Bit, &data).unwrap();
        let mut it = sub.runs().unwrap();
        assert_eq!(
            it.next(),
            Some(PixelRun {
                pixel_code: 5,
                run_length: 1
            })
        );
        assert_eq!(
            it.next(),
            Some(PixelRun {
                pixel_code: 0,
                run_length: 3
            })
        );
        assert_eq!(
            it.next(),
            Some(PixelRun {
                pixel_code: 0x2A,
                run_length: 1
            })
        );
        assert_eq!(it.next(), None);
        // scan_8bit_code_string must agree on the consumed length.
        assert_eq!(scan_8bit_code_string(&data).0, it.bitpos.div_ceil(8));
    }

    #[test]
    fn round_trip_characters() {
        let bytes = [
            0x0F, 0x13, 0x00, 0x01, 0x00, 0x08, 0x00, 0x0B, 0x04, 0x02, 0x00, 0x41, 0x00, 0x42,
        ];
        let seg = ObjectDataSegment::parse(&bytes).unwrap();
        assert_eq!(seg.object_coding_method, ObjectCodingMethod::Characters);
        match &seg.payload {
            ObjectDataPayload::Characters {
                character_codes, ..
            } => {
                assert_eq!(character_codes.len(), 2);
                assert_eq!(character_codes[0], 0x0041);
                assert_eq!(character_codes[1], 0x0042);
            }
            _ => panic!("expected Characters"),
        }
        let out = seg.try_to_bytes().unwrap();
        assert_eq!(out, bytes);

        // Biting test: `number_of_codes` (Table 20) is derived from
        // `character_codes.len()`, not stored (#1108/DS-W3), so appending a
        // code must grow the on-wire count byte, and the result must
        // re-parse to the same, now-3-code, list.
        let mut seg2 = seg.clone();
        if let ObjectDataPayload::Characters {
            character_codes, ..
        } = &mut seg2.payload
        {
            character_codes.push(0x0043);
        }
        let out2 = seg2.try_to_bytes().unwrap();
        assert_ne!(out2, bytes);
        assert_eq!(
            out2[HEADER_LEN + FIXED_LEN],
            3,
            "wire number_of_codes must track the new length"
        );
        let reparse = ObjectDataSegment::parse(&out2).unwrap();
        match &reparse.payload {
            ObjectDataPayload::Characters {
                character_codes, ..
            } => {
                assert_eq!(character_codes.as_slice(), &[0x0041, 0x0042, 0x0043]);
            }
            _ => panic!("expected Characters"),
        }
    }

    #[test]
    fn round_trip_progressive() {
        let bytes = [
            0x0F, 0x13, 0x00, 0x01, 0x00, 0x0F, 0x00, 0x0C, 0x08, 0x00, 0x64, 0x00, 0x32, 0x00,
            0x06, 0x78, 0xDA, 0x63, 0x60, 0x60, 0x60,
        ];
        let seg = ObjectDataSegment::parse(&bytes).unwrap();
        assert_eq!(
            seg.object_coding_method,
            ObjectCodingMethod::ProgressivePixels
        );
        match &seg.payload {
            ObjectDataPayload::ProgressivePixels(pp) => {
                assert_eq!(pp.bitmap_width, 100);
                assert_eq!(pp.bitmap_height, 50);
                assert_eq!(pp.compressed_data.len(), 6);
            }
            _ => panic!("expected ProgressivePixels"),
        }
        let out = seg.try_to_bytes().unwrap();
        assert_eq!(out, bytes);

        // Biting test
        let mut seg2 = seg.clone();
        if let ObjectDataPayload::ProgressivePixels(pp) = &mut seg2.payload {
            pp.bitmap_width = 200;
        }
        let out2 = seg2.try_to_bytes().unwrap();
        assert_ne!(out2, bytes);
        let reparse = ObjectDataSegment::parse(&out2).unwrap();
        match &reparse.payload {
            ObjectDataPayload::ProgressivePixels(pp) => {
                assert_eq!(pp.bitmap_width, 200);
            }
            _ => panic!(),
        }
    }

    #[test]
    fn oversized_segment_is_rejected_not_wrapped() {
        // Before the fix, a 64 KiB+ body silently wrapped segment_length and
        // returned Ok.
        let big = alloc::vec![0u8; 65_536];
        let seg = ObjectDataSegment {
            page_id: 1,
            object_id: 1,
            object_version_number: 0,
            object_coding_method: ObjectCodingMethod::ProgressivePixels,
            non_modifying_colour_flag: false,
            reserved: 0,
            payload: ObjectDataPayload::ProgressivePixels(ProgressivePixelBlock {
                bitmap_width: 1,
                bitmap_height: 1,
                compressed_data: &big,
                trailing: &[],
            }),
        };
        let mut buf = alloc::vec![0u8; 65_600];
        assert_eq!(seg.serialize_into(&mut buf), Err(Error::SegmentTooLarge));
    }

    /// R12-10: the reserved bit of the flags byte is written back as read.
    #[test]
    fn reserved_flag_bit_round_trips() {
        let bytes = [
            0x0F, 0x13, 0x00, 0x01, 0x00, 0x08, 0x00, 0x0A, 0x05, 0x00, 0x00, 0x00, 0x00, 0x00,
        ];
        let seg = ObjectDataSegment::parse(&bytes).unwrap();
        assert_eq!(seg.reserved, 1);
        assert_eq!(seg.try_to_bytes().unwrap(), bytes);
    }

    /// R12-12: bytes the segment length counts after the character codes or
    /// the compressed data are kept, so `segment_length` survives a round trip.
    #[test]
    fn bytes_after_the_payload_round_trip() {
        let characters = [
            0x0F, 0x13, 0x00, 0x01, 0x00, 0x08, 0x00, 0x0A, 0x04, 0x01, 0x00, 0x41, 0xEE, 0xEE,
        ];
        let seg = ObjectDataSegment::parse(&characters).unwrap();
        assert_eq!(seg.try_to_bytes().unwrap(), characters);

        let progressive = [
            0x0F, 0x13, 0x00, 0x01, 0x00, 0x0D, 0x00, 0x0A, 0x08, 0x00, 0x01, 0x00, 0x01, 0x00,
            0x02, 0xAB, 0xCD, 0xEE, 0xEE,
        ];
        let seg = ObjectDataSegment::parse(&progressive).unwrap();
        assert_eq!(seg.try_to_bytes().unwrap(), progressive);
    }
}
