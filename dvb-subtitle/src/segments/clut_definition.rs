//! CLUT Definition Segment — ETSI EN 300 743 §7.2.4, Table 16 (segment_type 0x12).

use crate::error::{Error, Result};
use crate::segments::object_data::PixelDepth;
use crate::segments::{
    PAGE_ID_LEN, PAGE_ID_OFFSET, SEGMENT_LENGTH_LEN, SEGMENT_LENGTH_OFFSET, SEGMENT_TYPE_OFFSET,
};
use broadcast_core::len::{need_in, need_out};
use broadcast_core::wire::Reader;
use broadcast_core::{Parse, Serialize};

/// The CLUT_definition_segment segment_type.
pub const SEGMENT_TYPE: u8 = 0x12;
/// Header: 6 bytes.
pub const HEADER_LEN: usize = 6;
/// Fixed body: CLUT_id(1) + CLUT_version_number(4b)+reserved(4b) = 2 bytes.
pub const FIXED_LEN: usize = 2;
/// Entry header: CLUT_entry_id(1) + flags(1) = 2 bytes.
pub const ENTRY_HEADER_LEN: usize = 2;
/// Full-range colour: 4 bytes.
pub const ENTRY_FULL_LEN: usize = 4;
/// Reduced-range colour: 2 bytes.
pub const ENTRY_REDUCED_LEN: usize = 2;

/// Bits `[4:1]` of the CLUT-entry flags byte are reserved (Table 16).
const RESERVED_FLAGS_MASK: u8 = 0x1E;
/// Largest reduced-range `Y_value` (6 bits, Table 16).
const REDUCED_Y_MAX: u8 = 0x3F;
/// Largest reduced-range `Cr_value` / `Cb_value` (4 bits, Table 16).
const REDUCED_CR_CB_MAX: u8 = 0x0F;
/// Largest reduced-range `T_value` (2 bits, Table 16).
const REDUCED_T_MAX: u8 = 0x03;

/// Offset of `CLUT_id` within the segment body.
const CLUT_ID_OFFSET: usize = 0;
/// Offset of the CLUT version/reserved byte within the segment body.
const CLUT_VERSION_OFFSET: usize = 1;
/// Shift placing `CLUT_version_number` above the reserved bits.
const CLUT_VERSION_SHIFT: u32 = 4;
/// Mask of the reserved bits in the CLUT version byte.
const CLUT_VERSION_RFU_MASK: u8 = 0x0F;

/// Flags-byte bits of a CLUT entry (Table 16).
const ENTRY_2BIT_FLAG_MASK: u8 = 0x80;
const ENTRY_4BIT_FLAG_MASK: u8 = 0x40;
const ENTRY_8BIT_FLAG_MASK: u8 = 0x20;
const ENTRY_FULL_RANGE_FLAG_MASK: u8 = 0x01;

/// Offsets of the colour components of a full-range entry.
const ENTRY_Y_OFFSET: usize = 2;
const ENTRY_CR_OFFSET: usize = 3;
const ENTRY_CB_OFFSET: usize = 4;
const ENTRY_T_OFFSET: usize = 5;

/// Shift packing/unpacking reduced-range components within their two bytes.
const REDUCED_CR_SHIFT: u32 = 2;
/// Shift placing `Y_value` above the packed `Cr_value` bits.
const REDUCED_Y_SHIFT: u32 = 2;
/// Shift placing `Cr_value` above `Cb_value` and `T_value`.
const REDUCED_CR_PACK_SHIFT: u32 = 6;
/// Shift placing `Cb_value` within the second packed byte.
const REDUCED_CB_SHIFT: u32 = 2;
/// Mask of `Cb_value` within the second packed byte.
const REDUCED_CB_MASK: u8 = 0x0F;
/// Mask of the packed `Cr_value` bits in the first byte.
const REDUCED_CR_MASK: u8 = 0x03;
/// Mask of the packed `T_value` bits in the second byte.
const REDUCED_T_MASK: u8 = 0x03;

/// Reduced-range components hold "only the most significant bits"
/// (16-clut-definition-segment.md: `full_range_flag`), so each is shifted
/// left into its 8-bit position rather than scaled.
const REDUCED_Y_LSB_SHIFT: u32 = u8::BITS - 6;
/// See [`REDUCED_Y_LSB_SHIFT`]; `Cr_value` is 4 bits in reduced range.
const REDUCED_CR_LSB_SHIFT: u32 = u8::BITS - 4;
/// See [`REDUCED_Y_LSB_SHIFT`]; `Cb_value` is 4 bits in reduced range.
const REDUCED_CB_LSB_SHIFT: u32 = u8::BITS - 4;
/// See [`REDUCED_Y_LSB_SHIFT`]; `T_value` is 2 bits in reduced range.
const REDUCED_T_LSB_SHIFT: u32 = u8::BITS - 2;

/// Offset of Y in ITU-R BT.601 studio range: `Y` 16 is black, so `c = Y - 16`.
const BT601_Y_OFFSET: i32 = 16;
/// Offset of Cr/Cb from their neutral (zero-signal) value: "digital codes
/// 128 correspond to zero analog signal" (ITU-R BT.601, 8-bit component
/// coding).
const BT601_CHROMA_OFFSET: i32 = 128;
/// Coefficient of `c = Y - offset` in the BT.601 RGB matrix.
const BT601_LUMA: i32 = 298;
/// Coefficient of `e = Cr - offset` in R.
const BT601_R_FROM_CR: i32 = 409;
/// Coefficient of `d = Cb - offset` in G.
const BT601_G_FROM_CB: i32 = 100;
/// Coefficient of `e = Cr - offset` in G.
const BT601_G_FROM_CR: i32 = 208;
/// Coefficient of `d = Cb - offset` in B.
const BT601_B_FROM_CB: i32 = 516;
/// Added before the `>> 8` to round to nearest.
const BT601_ROUNDING: i32 = 128;
/// The matrix outputs are scaled by 256 (8 fractional bits).
const BT601_FRACTION_BITS: u32 = 8;

/// Channels of an [`Rgba`] pixel: red, green, blue, alpha.
pub const RGBA_CHANNELS: usize = 4;

/// One non-premultiplied RGBA8 pixel.
pub type Rgba = [u8; RGBA_CHANNELS];

/// A fully transparent, black RGBA pixel.
const TRANSPARENT: Rgba = [0; RGBA_CHANNELS];

/// Clamp a BT.601 studio-range component to the 8-bit output range.
fn clamp8(value: i32) -> u8 {
    value.clamp(0, i32::from(u8::MAX)) as u8
}

/// A single CLUT entry.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct ClutEntry {
    /// CLUT entry number.
    pub clut_entry_id: u8,
    /// Whether this loads into the 2-bit/entry CLUT.
    pub flag_2bit: bool,
    /// Whether this loads into the 4-bit/entry CLUT.
    pub flag_4bit: bool,
    /// Whether this loads into the 8-bit/entry CLUT.
    pub flag_8bit: bool,
    /// Reserved bits in the flags byte (bits `[4:1]`, must be preserved for round-trip).
    pub reserved_flags: u8,
    /// Whether full 8-bit resolution colour values follow.
    pub full_range_flag: bool,
    /// Y output value.
    pub y_value: u8,
    /// Cr output value.
    pub cr_value: u8,
    /// Cb output value.
    pub cb_value: u8,
    /// T (transparency) output value.
    pub t_value: u8,
}

impl ClutEntry {
    /// Whether this entry loads into the CLUT of `depth` (the entry's
    /// `2-bit/entry_CLUT_flag`, `4-bit/entry_CLUT_flag` or
    /// `8-bit/entry_CLUT_flag`, Table 16).
    #[must_use]
    pub fn applies_to(&self, depth: PixelDepth) -> bool {
        match depth {
            PixelDepth::Two => self.flag_2bit,
            PixelDepth::Four => self.flag_4bit,
            PixelDepth::Eight => self.flag_8bit,
        }
    }

    /// This entry as non-premultiplied RGBA8: Y/Cr/Cb to RGB by ITU-R BT.601
    /// studio range, reduced-range components taking their bits as the most
    /// significant bits, and `T_value` as the inverse of alpha (the maximum
    /// value plus one is fully transparent). A `Y_value` of 0 means full
    /// transparency whatever the other components are (EN 300 743 §7.2.4,
    /// Table 16).
    #[must_use]
    pub fn rgba(&self) -> Rgba {
        if self.y_value == 0 {
            return TRANSPARENT;
        }
        let (y, cr, cb, t) = if self.full_range_flag {
            (self.y_value, self.cr_value, self.cb_value, self.t_value)
        } else {
            (
                self.y_value << REDUCED_Y_LSB_SHIFT,
                self.cr_value << REDUCED_CR_LSB_SHIFT,
                self.cb_value << REDUCED_CB_LSB_SHIFT,
                self.t_value << REDUCED_T_LSB_SHIFT,
            )
        };
        let c = i32::from(y) - BT601_Y_OFFSET;
        let d = i32::from(cb) - BT601_CHROMA_OFFSET;
        let e = i32::from(cr) - BT601_CHROMA_OFFSET;
        let luma = BT601_LUMA * c + BT601_ROUNDING;
        [
            clamp8((luma + BT601_R_FROM_CR * e) >> BT601_FRACTION_BITS),
            clamp8((luma - BT601_G_FROM_CB * d - BT601_G_FROM_CR * e) >> BT601_FRACTION_BITS),
            clamp8((luma + BT601_B_FROM_CB * d) >> BT601_FRACTION_BITS),
            u8::MAX.saturating_sub(t),
        ]
    }

    fn serialized_len(&self) -> usize {
        ENTRY_HEADER_LEN
            + if self.full_range_flag {
                ENTRY_FULL_LEN
            } else {
                ENTRY_REDUCED_LEN
            }
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<()> {
        // The flags byte's reserved bits are `[4:1]` only; a stray bit there
        // would corrupt a flag (#1108/DS-O2 class).
        if self.reserved_flags & !RESERVED_FLAGS_MASK != 0 {
            return Err(Error::InvalidValue(
                broadcast_core::error::InvalidValue::new(
                    "CLUT_entry.reserved",
                    u64::from(self.reserved_flags),
                    "reserved bits must lie in bits [4:1] of the flags byte",
                ),
            ));
        }
        // Reduced-range entries pack Y(6) Cr(4) Cb(4) T(2) into two bytes
        // (Table 16); a wider value would shift into its neighbour's bits
        // and silently corrupt it (#1108/DS-O2).
        if !self.full_range_flag {
            let components = [
                ("CLUT_entry Y_value", self.y_value, REDUCED_Y_MAX),
                ("CLUT_entry Cr_value", self.cr_value, REDUCED_CR_CB_MAX),
                ("CLUT_entry Cb_value", self.cb_value, REDUCED_CR_CB_MAX),
                ("CLUT_entry T_value", self.t_value, REDUCED_T_MAX),
            ];
            if let Some((field, value, _)) = components.into_iter().find(|&(_, v, max)| v > max) {
                return Err(Error::InvalidValue(
                    broadcast_core::error::InvalidValue::new(
                        field,
                        u64::from(value),
                        "reduced-range entry needs Y<=63, Cr<=15, Cb<=15, T<=3",
                    ),
                ));
            }
        }
        buf[CLUT_ID_OFFSET] = self.clut_entry_id;
        let mut flags: u8 = self.reserved_flags;
        if self.flag_2bit {
            flags |= ENTRY_2BIT_FLAG_MASK;
        }
        if self.flag_4bit {
            flags |= ENTRY_4BIT_FLAG_MASK;
        }
        if self.flag_8bit {
            flags |= ENTRY_8BIT_FLAG_MASK;
        }
        if self.full_range_flag {
            flags |= ENTRY_FULL_RANGE_FLAG_MASK;
        }
        buf[CLUT_VERSION_OFFSET] = flags;
        if self.full_range_flag {
            buf[ENTRY_Y_OFFSET] = self.y_value;
            buf[ENTRY_CR_OFFSET] = self.cr_value;
            buf[ENTRY_CB_OFFSET] = self.cb_value;
            buf[ENTRY_T_OFFSET] = self.t_value;
        } else {
            buf[ENTRY_Y_OFFSET] =
                (self.y_value << REDUCED_Y_SHIFT) | (self.cr_value >> REDUCED_CR_SHIFT);
            buf[ENTRY_CR_OFFSET] = (self.cr_value << REDUCED_CR_PACK_SHIFT)
                | (self.cb_value << REDUCED_CB_SHIFT)
                | self.t_value;
        }
        Ok(())
    }

    fn parse(bytes: &[u8]) -> Result<(Self, usize)> {
        need_in(bytes, ENTRY_HEADER_LEN, "CLUT_entry header")?;
        let clut_entry_id = bytes[CLUT_ID_OFFSET];
        let flag_2bit = (bytes[CLUT_VERSION_OFFSET] & ENTRY_2BIT_FLAG_MASK) != 0;
        let flag_4bit = (bytes[CLUT_VERSION_OFFSET] & ENTRY_4BIT_FLAG_MASK) != 0;
        let flag_8bit = (bytes[CLUT_VERSION_OFFSET] & ENTRY_8BIT_FLAG_MASK) != 0;
        let reserved_flags = bytes[CLUT_VERSION_OFFSET] & RESERVED_FLAGS_MASK;
        let full_range_flag = (bytes[CLUT_VERSION_OFFSET] & ENTRY_FULL_RANGE_FLAG_MASK) != 0;

        let total = ENTRY_HEADER_LEN
            + if full_range_flag {
                ENTRY_FULL_LEN
            } else {
                ENTRY_REDUCED_LEN
            };
        need_in(bytes, total, "CLUT_entry data")?;
        let (y, cr, cb, t) = if full_range_flag {
            (
                bytes[ENTRY_Y_OFFSET],
                bytes[ENTRY_CR_OFFSET],
                bytes[ENTRY_CB_OFFSET],
                bytes[ENTRY_T_OFFSET],
            )
        } else {
            let y = bytes[ENTRY_Y_OFFSET] >> REDUCED_Y_SHIFT;
            let cr = ((bytes[ENTRY_Y_OFFSET] & REDUCED_CR_MASK) << REDUCED_CR_SHIFT)
                | (bytes[ENTRY_CR_OFFSET] >> REDUCED_CR_PACK_SHIFT);
            let cb = (bytes[ENTRY_CR_OFFSET] >> REDUCED_CB_SHIFT) & REDUCED_CB_MASK;
            let t = bytes[ENTRY_CR_OFFSET] & REDUCED_T_MASK;
            (y, cr, cb, t)
        };
        Ok((
            ClutEntry {
                clut_entry_id,
                flag_2bit,
                flag_4bit,
                flag_8bit,
                reserved_flags,
                full_range_flag,
                y_value: y,
                cr_value: cr,
                cb_value: cb,
                t_value: t,
            },
            total,
        ))
    }
}

/// CLUT Definition Segment.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct ClutDefinitionSegment {
    /// The page_id from the segment header.
    pub page_id: u16,
    /// CLUT family identifier.
    pub clut_id: u8,
    /// CLUT version number (modulo 16).
    pub clut_version_number: u8,
    /// Reserved bits in the body byte 1 (bits `[3:0]`).
    pub reserved: u8,
    /// CLUT entries.
    pub entries: alloc::vec::Vec<ClutEntry>,
    /// Trailing bytes after the last successfully-parsed entry (preserved for round-trip).
    #[cfg_attr(feature = "serde", serde(skip))]
    pub(crate) suffix: alloc::vec::Vec<u8>,
}

/// `what` of the rule that each CLUT entry flags one of the 2/4/8-bit entry
/// CLUTs (Table 16 permits only one of the 2/4/8-bit entry CLUT flags to be 1).
const CDS_ENTRY_FLAG_RULE: &str =
    "clut_definition: CLUT entry shall set exactly one of the 2/4/8-bit flags (Table 16)";
/// `what` of the rule that each entry also sets one of the 2/4/8-bit entry
/// CLUTs (Table 16, same rule worded from the "at least one" side).
const CDS_ENTRY_NONE_FLAG_RULE: &str =
    "clut_definition: CLUT entry shall set at least one of the 2/4/8-bit flags (Table 16)";
/// `what` of the rule that a 2-bit entry id lies within the 2-bit code range
/// (Table 16: the 2-bit CLUT has entries 0..=3).
const CDS_2BIT_ID_RANGE_RULE: &str =
    "clut_definition: 2-bit entry id shall be within the 2-bit code range 0..=3 (Table 16)";
/// `what` of the rule that a 4-bit entry id lies within the 4-bit code range
/// (Table 16: the 4-bit CLUT has entries 0..=15).
const CDS_4BIT_ID_RANGE_RULE: &str =
    "clut_definition: 4-bit entry id shall be within the 4-bit code range 0..=15 (Table 16)";
/// `what` of non-empty bytes kept after the last whole entry (Table 16).
const CDS_TRAILING_RULE: &str =
    "clut_definition: trailing bytes after the last whole entry, kept verbatim (Table 16)";
/// Entry count of a CLUT addressed by a narrow (2-bit) pixel code: the
/// code's range is 0..=3 (Table 16).
const NARROW_CLUT_ENTRIES: u16 = 0x04;
/// Entry count of a CLUT addressed by a wide (4-bit) pixel code: the
/// code's range is 0..=15 (Table 16).
const WIDE_CLUT_ENTRIES: u16 = 0x10;

impl ClutDefinitionSegment {
    /// Report EN 300 743 shall rules this segment breaks, as
    /// `broadcast_core::damage::Damage` pushed to `out`: each entry sets
    /// exactly one of the 2/4/8-bit flags; 2-bit and 4-bit entry ids lie in
    /// the code range of that depth; and any trailing bytes.
    pub fn conformance(&self, out: &mut alloc::vec::Vec<broadcast_core::damage::Damage>) {
        use broadcast_core::damage::Severity;
        for entry in &self.entries {
            let flags =
                u8::from(entry.flag_2bit) + u8::from(entry.flag_4bit) + u8::from(entry.flag_8bit);
            if flags > 1 {
                super::report(out, Severity::Informational, CDS_ENTRY_FLAG_RULE);
            }
            if flags == 0 {
                super::report(out, Severity::Informational, CDS_ENTRY_NONE_FLAG_RULE);
            }
            if entry.flag_2bit && u16::from(entry.clut_entry_id) >= NARROW_CLUT_ENTRIES {
                super::report(out, Severity::Informational, CDS_2BIT_ID_RANGE_RULE);
            }
            if entry.flag_4bit && u16::from(entry.clut_entry_id) >= WIDE_CLUT_ENTRIES {
                super::report(out, Severity::Informational, CDS_4BIT_ID_RANGE_RULE);
            }
        }
        super::report_trailing(
            out,
            self.suffix.len(),
            Severity::Informational,
            CDS_TRAILING_RULE,
        );
    }
    /// The RGBA8 colour of pixel code `index` for pixels of `depth`: the first
    /// entry with that `CLUT_entry_id` that loads into the CLUT of that depth.
    /// A code no entry defines keeps its §10 default for that depth (Tables
    /// 36-38; EN 300 743 §10.0: "Entries that have not been redefined shall
    /// retain their default contents"). An `index` beyond the depth's entry
    /// count (4 for 2-bit, 16 for 4-bit, 256 for 8-bit — the tables define
    /// exactly those entries) addresses no CLUT entry and is fully transparent
    /// `[0, 0, 0, 0]`, never a masked or wrapped entry.
    #[must_use]
    pub fn rgba(&self, index: u8, depth: PixelDepth) -> Rgba {
        self.entries
            .iter()
            .find(|e| e.clut_entry_id == index && e.applies_to(depth))
            .map_or_else(
                || crate::segments::default_clut::default_clut_rgba(depth, index),
                ClutEntry::rgba,
            )
    }
}

impl<'a> Parse<'a> for ClutDefinitionSegment {
    type Error = Error;

    fn parse(bytes: &'a [u8]) -> Result<Self> {
        need_in(bytes, HEADER_LEN + FIXED_LEN, "CLUT_definition_segment")?;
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
        need_in(bytes, total, "CLUT_definition_segment data")?;
        let body = &bytes[HEADER_LEN..HEADER_LEN + segment_length];
        need_in(body, FIXED_LEN, "CLUT_definition_segment body")?;
        let clut_id = body[CLUT_ID_OFFSET];
        let clut_version_number = body[CLUT_VERSION_OFFSET] >> CLUT_VERSION_SHIFT;
        let reserved = body[CLUT_VERSION_OFFSET] & CLUT_VERSION_RFU_MASK;

        let rest = &body[FIXED_LEN..];
        let mut entries = alloc::vec::Vec::new();
        let mut pos: usize = 0;
        let mut suffix = alloc::vec::Vec::new();
        while pos < rest.len() {
            match ClutEntry::parse(&rest[pos..]) {
                Ok((entry, entry_len)) => {
                    entries.push(entry);
                    pos += entry_len;
                }
                Err(_) => {
                    // Truncated or malformed entry — preserve remainder as raw
                    suffix.extend_from_slice(&rest[pos..]);
                    break;
                }
            }
        }

        Ok(ClutDefinitionSegment {
            page_id,
            clut_id,
            clut_version_number,
            reserved,
            entries,
            suffix,
        })
    }
}

impl Serialize for ClutDefinitionSegment {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        HEADER_LEN
            + FIXED_LEN
            + self
                .entries
                .iter()
                .map(|e| e.serialized_len())
                .sum::<usize>()
            + self.suffix.len()
    }

    fn serialize_into(&self, buf: &mut [u8]) -> core::result::Result<usize, Self::Error> {
        let len = self.serialized_len();
        need_out(buf, len, "ClutDefinitionSegment")?;
        buf[0] = crate::pes_data_field::SYNC_BYTE;
        buf[SEGMENT_TYPE_OFFSET] = SEGMENT_TYPE;
        buf[PAGE_ID_OFFSET..PAGE_ID_OFFSET + PAGE_ID_LEN]
            .copy_from_slice(&self.page_id.to_be_bytes());
        let seg_len = crate::segments::check_segment_length(len - HEADER_LEN)?;
        buf[SEGMENT_LENGTH_OFFSET..SEGMENT_LENGTH_OFFSET + SEGMENT_LENGTH_LEN]
            .copy_from_slice(&seg_len.to_be_bytes());

        buf[HEADER_LEN + CLUT_ID_OFFSET] = self.clut_id;
        buf[HEADER_LEN + CLUT_VERSION_OFFSET] = (broadcast_core::len::fit_mask(
            self.clut_version_number,
            CLUT_VERSION_RFU_MASK,
            "clut_version_number",
        )? << CLUT_VERSION_SHIFT)
            | broadcast_core::len::fit_mask(self.reserved, CLUT_VERSION_RFU_MASK, "reserved")?;

        let mut off = HEADER_LEN + FIXED_LEN;
        for entry in &self.entries {
            entry.serialize_into(&mut buf[off..])?;
            off += entry.serialized_len();
        }
        buf[off..off + self.suffix.len()].copy_from_slice(&self.suffix);
        Ok(len)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use broadcast_core::{Parse, Serialize};

    /// DS-O2 (#1108): a reduced-range component wider than its 6/4/4/2-bit slot
    /// used to be shifted into its neighbour's bits (silent corruption); it
    /// must be rejected, while the in-range maximum still round-trips.
    #[test]
    fn reduced_range_overwide_components_are_rejected() {
        let entry = |y, cr, cb, t| ClutEntry {
            clut_entry_id: 1,
            flag_2bit: true,
            flag_4bit: false,
            flag_8bit: false,
            reserved_flags: 0,
            full_range_flag: false,
            y_value: y,
            cr_value: cr,
            cb_value: cb,
            t_value: t,
        };
        let seg = |e: ClutEntry| ClutDefinitionSegment {
            page_id: 1,
            clut_id: 0,
            clut_version_number: 0,
            reserved: 0,
            entries: alloc::vec![e],
            suffix: alloc::vec::Vec::new(),
        };
        let max = seg(entry(0x3F, 0x0F, 0x0F, 0x03));
        let bytes = max.try_to_bytes().unwrap();
        assert_eq!(ClutDefinitionSegment::parse(&bytes).unwrap(), max);
        for bad in [
            entry(0x40, 0, 0, 0),
            entry(0, 0x10, 0, 0),
            entry(0, 0, 0x10, 0),
            entry(0, 0, 0, 0x04),
        ] {
            assert!(matches!(
                seg(bad).try_to_bytes(),
                Err(Error::InvalidValue(..))
            ));
        }
        // Full-range entries keep the full 8 bits.
        let mut full = entry(0xFF, 0xFF, 0xFF, 0xFF);
        full.full_range_flag = true;
        assert!(seg(full).try_to_bytes().is_ok());
    }

    #[test]
    fn round_trip_full_range() {
        let bytes = [
            0x0F, 0x12, 0x00, 0x01, 0x00, 0x0E, 0x03, 0x10, 0x00, 0xA1, 0x80, 0x80, 0x80, 0x80,
            0x01, 0x61, 0xFF, 0xFF, 0xFF, 0x00,
        ];
        let seg = ClutDefinitionSegment::parse(&bytes).unwrap();
        assert_eq!(seg.clut_id, 3);
        assert_eq!(seg.entries.len(), 2);
        assert_eq!(seg.entries[0].clut_entry_id, 0);
        assert!(seg.entries[0].flag_8bit);
        assert!(seg.entries[0].full_range_flag);
        assert_eq!(seg.entries[0].y_value, 128);
        assert_eq!(seg.entries[1].clut_entry_id, 1);
        assert!(seg.entries[1].flag_4bit);
        let out = seg.try_to_bytes().unwrap();
        assert_eq!(out, bytes);

        // Biting test
        let mut seg2 = seg.clone();
        seg2.clut_id = 5;
        let out2 = seg2.try_to_bytes().unwrap();
        assert_ne!(out2, bytes);
        let reparse = ClutDefinitionSegment::parse(&out2).unwrap();
        assert_eq!(reparse.clut_id, 5);
    }

    /// DS-W2 (#1108): sync_byte wasn't checked by any typed segment parser.
    #[test]
    fn rejects_bad_sync_byte() {
        let bytes = [
            0x00, 0x12, 0x00, 0x01, 0x00, 0x0E, 0x03, 0x10, 0x00, 0xA1, 0x80, 0x80, 0x80, 0x80,
            0x01, 0x61, 0xFF, 0xFF, 0xFF, 0x00,
        ];
        assert!(matches!(
            ClutDefinitionSegment::parse(&bytes),
            Err(Error::InvalidSync(broadcast_core::error::InvalidSync {
                found: 0x00,
                ..
            }))
        ));
    }

    #[test]
    fn round_trip_reduced_range() {
        let bytes = [
            0x0F, 0x12, 0x00, 0x01, 0x00, 0x0A, 0x03, 0x10, 0x00, 0x80, 0x00, 0x00, 0x01, 0x40,
            0xFD, 0xFC,
        ];
        let seg = ClutDefinitionSegment::parse(&bytes).unwrap();
        assert_eq!(seg.entries.len(), 2);
        assert!(seg.entries[0].flag_2bit);
        assert!(!seg.entries[0].full_range_flag);
        assert_eq!(seg.entries[0].y_value, 0);
        let out = seg.try_to_bytes().unwrap();
        assert_eq!(out, bytes);

        // Biting test
        let mut seg2 = seg.clone();
        seg2.entries[0].flag_2bit = false;
        seg2.entries[0].flag_8bit = true;
        let out2 = seg2.try_to_bytes().unwrap();
        assert_ne!(out2, bytes);
        let reparse = ClutDefinitionSegment::parse(&out2).unwrap();
        assert!(reparse.entries[0].flag_8bit);
    }

    #[test]
    fn tolerates_nonzero_reserved_bits() {
        let bytes = [
            0x0F, 0x12, 0x00, 0x01, 0x00,
            0x06, // seg_len=6 = 2 fixed + 4 entry (2 header + 2 reduced)
            0x03, 0x1A, // CLUT_id=3, version=1, reserved=0xA
            0x00, 0x8A, 0x00,
            0x00, // entry: flag_2bit=1, reserved_flags=0x0A, full=0, Y=Cr=Cb=T=0
        ];
        let seg = ClutDefinitionSegment::parse(&bytes).unwrap();
        assert_eq!(seg.reserved, 0x0A);
        assert_eq!(seg.entries.len(), 1);
        assert_eq!(seg.entries[0].reserved_flags, 0x0A);
        assert!(seg.entries[0].flag_2bit);
        let out = seg.try_to_bytes().unwrap();
        assert_eq!(out, bytes);
        let seg2 = ClutDefinitionSegment::parse(&out).unwrap();
        assert_eq!(seg2.reserved, 0x0A);
        assert_eq!(seg2.entries[0].reserved_flags, 0x0A);
    }
}
