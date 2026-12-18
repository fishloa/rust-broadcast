//! Map tables and depth reductions — ETSI EN 300 743 §10.4-§10.6 (Tables
//! 39-41) and §9.1-§9.3 (`private/specs-verified/dvb/dvb-subtitle/tables/en_300_743/`
//! `39-2-to-4-bit-map-table-default-contents.md`,
//! `40-2-to-8-bit-map-table-default-contents.md`,
//! `41-4-to-8-bit-map-table-default-contents.md` and
//! `09-0-depth-reduction-9-1-to-9-3.md`).
//!
//! A map table lists the CLUT entry each pixel code of a lower-depth pixel
//! code string addresses in the CLUT the region reads (Table 20,
//! `2_to_4-bit_map-table`, `2_to_8-bit_map-table`, `4_to_8-bit_map-table`:
//! entry number 0 first, the last entry number last; each number's first bit
//! is received first). Before an object data segment redefines one, the
//! tables hold the §10.4-§10.6 defaults: a 2-bit code spreads into a repeated
//! bit pattern (`00` -> `0000` / `0000 0000`, `01` -> `0111` / `0111 0111`,
//! `10` -> `1000` / `1000 1000`, `11` -> `1111` / `1111 1111`), and a 4-bit
//! code becomes an 8-bit code that repeats the 4 bits (`0001` -> `0001 0001`).
//!
//! Where a map table does not apply, a code of too high a depth is reduced:
//!
//! - §9.1 4- to 2-bit: `bo1 = bi1`, `bo2 = bi2 | bi3 | bi4`;
//! - §9.2 8- to 2-bit: `bo1 = bi1`, `bo2 = bi2 | bi3 | bi4`;
//! - §9.3 8- to 4-bit: `bo1..bo4 = bi1..bi4` (the top four bits).
//!
//! `b1` is the first-received bit, the most significant bit of the field.

use crate::error::{Error, Result};
use crate::segments::object_data::{DataType, PixelDataSubBlock};
use broadcast_core::len::{need_in, need_out};
use broadcast_core::{Parse, Serialize};

/// Number of entries of a 2-to-4 bit map table (4 input codes, Table 39).
pub const MAP_TABLE_2_TO_4_ENTRIES: usize = 4;
/// Number of entries of a 2-to-8 bit map table (4 input codes, Table 40).
pub const MAP_TABLE_2_TO_8_ENTRIES: usize = 4;
/// Number of entries of a 4-to-8 bit map table (16 input codes, Table 41).
pub const MAP_TABLE_4_TO_8_ENTRIES: usize = 16;
/// Bytes of one 2-to-4 bit map table (Table 20).
pub const MAP_TABLE_2_TO_4_BYTES: usize = 2;
/// Bytes of one 2-to-8 bit map table (Table 20).
pub const MAP_TABLE_2_TO_8_BYTES: usize = 4;
/// Bytes of one 4-to-8 bit map table (Table 20).
pub const MAP_TABLE_4_TO_8_BYTES: usize = 16;

/// Mask of a 4-bit entry number inside a byte.
const NIBBLE_MASK: u8 = 0x0F;
/// Shift placing the first of the two entry numbers in a byte.
const HIGH_NIBBLE_SHIFT: u32 = 4;
/// Default 2-to-4 bit map table (Table 39): `00` maps to `0000`, `01` to
/// `0111`, `10` to `1000` and `11` to `1111`.
const DEFAULT_2_TO_4: [u8; MAP_TABLE_2_TO_4_ENTRIES] = [0b0000, 0b0111, 0b1000, 0b1111];
/// Default 2-to-8 bit map table (Table 40): the 4-bit default entry repeated
/// in both halves of the byte, `bbbb` -> `bbbb bbbb`.
const DEFAULT_2_TO_8: [u8; MAP_TABLE_2_TO_8_ENTRIES] =
    [0b0000_0000, 0b0111_0111, 0b1000_1000, 0b1111_1111];
/// Default 4-to-8 bit map table (Table 41): an 8-bit code that repeats its
/// 4-bit input value.
const fn default_4_to_8() -> [u8; MAP_TABLE_4_TO_8_ENTRIES] {
    let mut table = [0u8; MAP_TABLE_4_TO_8_ENTRIES];
    let mut i = 0;
    while i < MAP_TABLE_4_TO_8_ENTRIES {
        table[i] = (i as u8) << HIGH_NIBBLE_SHIFT | i as u8;
        i += 1;
    }
    table
}

/// A 2_to_4-bit map table (Table 20, `data_type` 0x20): the 4-bit CLUT entry
/// number each 2-bit pixel code addresses, entry 0 first (Table 39).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct MapTable2To4 {
    /// The 4 CLUT entry numbers, in pixel-code order.
    entries: [u8; MAP_TABLE_2_TO_4_ENTRIES],
}

impl MapTable2To4 {
    /// The §10.4 default map table (Table 39): `00` -> `0000`, `01` -> `0111`,
    /// `10` -> `1000`, `11` -> `1111`.
    #[must_use]
    pub const fn default_table() -> Self {
        Self {
            entries: DEFAULT_2_TO_4,
        }
    }

    /// The table from its 4 entry numbers in pixel-code order, each 4 bits.
    #[must_use]
    pub const fn from_entries(entries: [u8; MAP_TABLE_2_TO_4_ENTRIES]) -> Self {
        Self { entries }
    }

    /// The CLUT entry number that 2-bit pixel code `code` addresses.
    #[must_use]
    pub fn map(&self, code: u8) -> Option<u8> {
        self.entries.get(usize::from(code)).copied()
    }

    /// The 4 entry numbers, in pixel-code order.
    #[must_use]
    pub const fn entries(&self) -> [u8; MAP_TABLE_2_TO_4_ENTRIES] {
        self.entries
    }

    /// The wire payload: 4 entry numbers of 4 bits each, entry 0 first.
    #[must_use]
    pub const fn to_bytes(&self) -> [u8; MAP_TABLE_2_TO_4_BYTES] {
        [
            self.entries[0] << HIGH_NIBBLE_SHIFT | self.entries[1],
            self.entries[2] << HIGH_NIBBLE_SHIFT | self.entries[3],
        ]
    }
}

/// A 2_to_8-bit map table (Table 20, `data_type` 0x21): the 8-bit CLUT entry
/// number each 2-bit pixel code addresses, entry 0 first (Table 40).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct MapTable2To8 {
    /// The 4 CLUT entry numbers, in pixel-code order.
    entries: [u8; MAP_TABLE_2_TO_8_ENTRIES],
}

impl MapTable2To8 {
    /// The §10.5 default map table (Table 40): `00` -> `0000 0000`,
    /// `01` -> `0111 0111`, `10` -> `1000 1000`, `11` -> `1111 1111`.
    #[must_use]
    pub const fn default_table() -> Self {
        Self {
            entries: DEFAULT_2_TO_8,
        }
    }

    /// The table from its 4 entry numbers in pixel-code order.
    #[must_use]
    pub const fn from_entries(entries: [u8; MAP_TABLE_2_TO_8_ENTRIES]) -> Self {
        Self { entries }
    }

    /// The CLUT entry number that 2-bit pixel code `code` addresses.
    #[must_use]
    pub fn map(&self, code: u8) -> Option<u8> {
        self.entries.get(usize::from(code)).copied()
    }

    /// The 4 entry numbers, in pixel-code order.
    #[must_use]
    pub const fn entries(&self) -> [u8; MAP_TABLE_2_TO_8_ENTRIES] {
        self.entries
    }

    /// The wire payload: 4 entry numbers of 8 bits each, entry 0 first.
    #[must_use]
    pub const fn to_bytes(&self) -> [u8; MAP_TABLE_2_TO_8_BYTES] {
        self.entries
    }
}

/// A 4_to_8-bit map table (Table 20, `data_type` 0x22): the 8-bit CLUT entry
/// number each 4-bit pixel code addresses, entry 0 first (Table 41).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct MapTable4To8 {
    /// The 16 CLUT entry numbers, in pixel-code order.
    entries: [u8; MAP_TABLE_4_TO_8_ENTRIES],
}

impl MapTable4To8 {
    /// The §10.6 default map table (Table 41): every 4-bit input value `vvvv`
    /// maps to the 8-bit value `vvvv vvvv`.
    #[must_use]
    pub const fn default_table() -> Self {
        Self {
            entries: default_4_to_8(),
        }
    }

    /// The table from its 16 entry numbers in pixel-code order.
    #[must_use]
    pub const fn from_entries(entries: [u8; MAP_TABLE_4_TO_8_ENTRIES]) -> Self {
        Self { entries }
    }

    /// The CLUT entry number that 4-bit pixel code `code` addresses.
    #[must_use]
    pub fn map(&self, code: u8) -> Option<u8> {
        self.entries.get(usize::from(code)).copied()
    }

    /// The 16 entry numbers, in pixel-code order.
    #[must_use]
    pub const fn entries(&self) -> [u8; MAP_TABLE_4_TO_8_ENTRIES] {
        self.entries
    }

    /// The wire payload: 16 entry numbers of 8 bits each, entry 0 first.
    #[must_use]
    pub const fn to_bytes(&self) -> [u8; MAP_TABLE_4_TO_8_BYTES] {
        self.entries
    }
}

/// §9.1 4- to 2-bit reduction of a 4-bit pixel code (`bi1`..`bi4`, `bi1`
/// first received): `bo1 = bi1`, `bo2 = bi2 | bi3 | bi4`.
#[must_use]
pub const fn reduce_4_to_2(code: u8) -> u8 {
    code >> 3 << 1 | (code >> 2 & 1) | (code >> 1 & 1) | (code & 1)
}

/// §9.2 8- to 2-bit reduction of an 8-bit pixel code (`bi1`..`bi8`, `bi1`
/// first received): `bo1 = bi1`, `bo2 = bi2 | bi3 | bi4`.
#[must_use]
pub const fn reduce_8_to_2(code: u8) -> u8 {
    code >> 7 << 1 | (code >> 6 & 1) | (code >> 5 & 1) | (code >> 4 & 1)
}

/// §9.3 8- to 4-bit reduction of an 8-bit pixel code (`bi1`..`bi8`, `bi1`
/// first received): `bo1..bo4 = bi1..bi4`.
#[must_use]
pub const fn reduce_8_to_4(code: u8) -> u8 {
    code >> HIGH_NIBBLE_SHIFT
}

/// Parse a 2-to-4 bit map table from its 2 payload bytes (Table 20).
///
/// # Errors
/// [`Error::BufferTooShort`] when fewer than 2 bytes are given.
pub fn parse_2_to_4(bytes: &[u8]) -> Result<MapTable2To4> {
    need_in(bytes, MAP_TABLE_2_TO_4_BYTES, "2_to_4-bit_map-table")?;
    let entries = [
        bytes[0] >> HIGH_NIBBLE_SHIFT,
        bytes[0] & NIBBLE_MASK,
        bytes[1] >> HIGH_NIBBLE_SHIFT,
        bytes[1] & NIBBLE_MASK,
    ];
    Ok(MapTable2To4::from_entries(entries))
}

/// Parse a 2-to-8 bit map table from its 4 payload bytes (Table 20).
///
/// # Errors
/// [`Error::BufferTooShort`] when fewer than 4 bytes are given.
pub fn parse_2_to_8(bytes: &[u8]) -> Result<MapTable2To8> {
    need_in(bytes, MAP_TABLE_2_TO_8_BYTES, "2_to_8-bit_map-table")?;
    let mut entries = [0u8; MAP_TABLE_2_TO_8_ENTRIES];
    entries.copy_from_slice(&bytes[..MAP_TABLE_2_TO_8_BYTES]);
    Ok(MapTable2To8::from_entries(entries))
}

/// Parse a 4-to-8 bit map table from its 16 payload bytes (Table 20).
///
/// # Errors
/// [`Error::BufferTooShort`] when fewer than 16 bytes are given.
pub fn parse_4_to_8(bytes: &[u8]) -> Result<MapTable4To8> {
    need_in(bytes, MAP_TABLE_4_TO_8_BYTES, "4_to_8-bit_map-table")?;
    let mut entries = [0u8; MAP_TABLE_4_TO_8_ENTRIES];
    entries.copy_from_slice(&bytes[..MAP_TABLE_4_TO_8_BYTES]);
    Ok(MapTable4To8::from_entries(entries))
}

/// One typed map table of an object data segment's pixel-data sub-blocks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub enum MapTable {
    /// 2_to_4-bit map table (`data_type` 0x20).
    TwoToFour(MapTable2To4),
    /// 2_to_8-bit map table (`data_type` 0x21).
    TwoToEight(MapTable2To8),
    /// 4_to_8-bit map table (`data_type` 0x22).
    FourToEight(MapTable4To8),
}

impl MapTable {
    /// The typed map table of a pixel-data sub-block, or `None` when the
    /// sub-block is a code string or an end-of-line code rather than a map
    /// table (`DataType::MapTable*`).
    #[must_use]
    pub fn from_sub_block(block: &PixelDataSubBlock<'_>) -> Option<Self> {
        match block.data_type() {
            DataType::MapTable2To4 => parse_2_to_4(block.data()).ok().map(Self::TwoToFour),
            DataType::MapTable2To8 => parse_2_to_8(block.data()).ok().map(Self::TwoToEight),
            DataType::MapTable4To8 => parse_4_to_8(block.data()).ok().map(Self::FourToEight),
            _ => None,
        }
    }

    /// Human-readable name of this table's kind.
    #[must_use]
    pub const fn name(&self) -> &'static str {
        match self {
            Self::TwoToFour(_) => "2_to_4_map_table",
            Self::TwoToEight(_) => "2_to_8_map_table",
            Self::FourToEight(_) => "4_to_8_map_table",
        }
    }

    /// The `data_type` this table is carried under (Table 21).
    #[must_use]
    pub const fn data_type(&self) -> DataType {
        match self {
            Self::TwoToFour(_) => DataType::MapTable2To4,
            Self::TwoToEight(_) => DataType::MapTable2To8,
            Self::FourToEight(_) => DataType::MapTable4To8,
        }
    }

    /// The table's payload bytes (Table 20): 2, 4 or 16 bytes in the order
    /// the `2_to_4-bit_map-table` / `2_to_8-bit_map-table` /
    /// `4_to_8-bit_map-table` rows define.
    #[must_use]
    pub fn to_bytes(&self) -> alloc::vec::Vec<u8> {
        match self {
            Self::TwoToFour(t) => t.to_bytes().to_vec(),
            Self::TwoToEight(t) => t.to_bytes().to_vec(),
            Self::FourToEight(t) => t.to_bytes().to_vec(),
        }
    }
}

impl Serialize for MapTable2To4 {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        MAP_TABLE_2_TO_4_BYTES
    }

    fn serialize_into(&self, buf: &mut [u8]) -> core::result::Result<usize, Self::Error> {
        let bytes = self.to_bytes();
        need_out(buf, bytes.len(), "2_to_4-bit_map-table")?;
        buf[..bytes.len()].copy_from_slice(&bytes);
        Ok(bytes.len())
    }
}

impl Serialize for MapTable2To8 {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        MAP_TABLE_2_TO_8_BYTES
    }

    fn serialize_into(&self, buf: &mut [u8]) -> core::result::Result<usize, Self::Error> {
        let bytes = self.to_bytes();
        need_out(buf, bytes.len(), "2_to_8-bit_map-table")?;
        buf[..bytes.len()].copy_from_slice(&bytes);
        Ok(bytes.len())
    }
}

impl Serialize for MapTable4To8 {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        MAP_TABLE_4_TO_8_BYTES
    }

    fn serialize_into(&self, buf: &mut [u8]) -> core::result::Result<usize, Self::Error> {
        let bytes = self.to_bytes();
        need_out(buf, bytes.len(), "4_to_8-bit_map-table")?;
        buf[..bytes.len()].copy_from_slice(&bytes);
        Ok(bytes.len())
    }
}

impl From<MapTable2To4> for MapTable {
    fn from(value: MapTable2To4) -> Self {
        Self::TwoToFour(value)
    }
}

impl From<MapTable2To8> for MapTable {
    fn from(value: MapTable2To8) -> Self {
        Self::TwoToEight(value)
    }
}

impl From<MapTable4To8> for MapTable {
    fn from(value: MapTable4To8) -> Self {
        Self::FourToEight(value)
    }
}

broadcast_core::impl_spec_display!(MapTable);

impl Serialize for MapTable {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        self.to_bytes().len()
    }

    fn serialize_into(&self, buf: &mut [u8]) -> core::result::Result<usize, Self::Error> {
        let payload = self.to_bytes();
        need_out(buf, payload.len(), "map-table")?;
        buf[..payload.len()].copy_from_slice(&payload);
        Ok(payload.len())
    }
}

impl Parse<'_> for MapTable2To4 {
    type Error = Error;

    fn parse(bytes: &[u8]) -> Result<Self> {
        parse_2_to_4(bytes)
    }
}
impl Parse<'_> for MapTable2To8 {
    type Error = Error;

    fn parse(bytes: &[u8]) -> Result<Self> {
        parse_2_to_8(bytes)
    }
}
impl Parse<'_> for MapTable4To8 {
    type Error = Error;

    fn parse(bytes: &[u8]) -> Result<Self> {
        parse_4_to_8(bytes)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_rows_table_39() {
        let t = MapTable2To4::default_table();
        assert_eq!(t.map(0b00), Some(0b0000));
        assert_eq!(t.map(0b01), Some(0b0111));
        assert_eq!(t.map(0b10), Some(0b1000));
        assert_eq!(t.map(0b11), Some(0b1111));
        assert_eq!(t.to_bytes(), [0x07, 0x8F]);
    }

    #[test]
    fn default_rows_table_40() {
        let t = MapTable2To8::default_table();
        assert_eq!(t.map(0b00), Some(0b0000_0000));
        assert_eq!(t.map(0b01), Some(0b0111_0111));
        assert_eq!(t.map(0b10), Some(0b1000_1000));
        assert_eq!(t.map(0b11), Some(0b1111_1111));
        assert_eq!(t.to_bytes(), [0x00, 0x77, 0x88, 0xFF]);
    }

    #[test]
    fn default_rows_table_41() {
        let t = MapTable4To8::default_table();
        for i in 0..16u8 {
            assert_eq!(t.map(i), Some(i << 4 | i));
        }
    }

    #[test]
    fn reductions_exhaustive() {
        for code in 0..16u8 {
            let (bi1, bi2, bi3, bi4) = (code >> 3 & 1, code >> 2 & 1, code >> 1 & 1, code & 1);
            let expected = bi1 << 1 | (bi2 | bi3 | bi4);
            assert_eq!(reduce_4_to_2(code), expected);
        }
        for code in 0..=u8::MAX {
            let (bi1, bi2, bi3, bi4) = (code >> 7 & 1, code >> 6 & 1, code >> 5 & 1, code >> 4 & 1);
            assert_eq!(reduce_8_to_2(code), bi1 << 1 | (bi2 | bi3 | bi4));
            assert_eq!(reduce_8_to_4(code), bi1 << 3 | bi2 << 2 | bi3 << 1 | bi4);
        }
    }
}
