//! Uncompressed video and images — ISO/IEC 23001-17, draft: Draft
//! International Standard w22011 (2022-12-05) and its improvement text
//! WG03 N00802 (2023-01-20).
//!
//! The component definition `cmpd` (5.1), the uncompressed frame
//! configuration `uncC` (5.2), the component palette `cpal` (6.1.2), the
//! component pattern `cpat` (6.1.3), the sensor bad pixels map `sbpm`
//! (6.1.7), the chroma location `cloc` (6.1.8), the frame packing information
//! `fpac` (6.1.9) and the `uncv` sample entry (4.2).
//!
//! Sources: `private/specs/mp4-registered/uncv/Draft text of ISOIEC DIS 23001-17.txt`
//! and `private/specs/mp4-registered/uncv/Potential Improvement to Text of ISOIEC 23001-17 DIS.txt`.
//! Every structure here was cross-checked against files GPAC 26.07's `uncvg`
//! filter writes (`fixtures/mp4/uncv/`). The DIS gives `component_count` in
//! `cmpd`, `uncC` and `sbpm`, `pixel_size` in `uncC` and `component_index` in
//! `cpal` and `cpat` as 16 or 8 bits; the improvement text's editor's notes
//! say 32, and the files agree with the notes, so those fields are 32 bits.
//! `uncC`'s `component_index`, which a note also flags, stays 16 bits in the
//! files and is read as the DIS gives it. `uncC` of a version other than 0
//! keeps everything after `profile` as read. The boxes no file cross-checks
//! (`clev`, `splz`, `snuc`, `disi`, `ilcp`) are not typed.
//!
//! Every reserved bit and trailing byte is carried as read, so a rewritten
//! box is byte-identical.

use alloc::vec::Vec;

use broadcast_core::len::{fit_u16, fit_u32, need_out};
use broadcast_core::wire::{Reader, take};
use broadcast_core::{Parse, Serialize};

use crate::box_support::{full_box_body, put, take_c_string_terminated};
use crate::box_types::{
    BOX_HEADER_MIN_SIZE, BOX_TYPE_SIZE, FULLBOX_EXTRA_SIZE, box_len, parse_box, write_box_header,
    write_full_box_header,
};
use crate::error::{Error, Result};

/// `cmpd`, the component definition box (5.1).
pub const CMPD: [u8; BOX_TYPE_SIZE] = *b"cmpd";
/// `uncC`, the uncompressed frame configuration box (5.2).
pub const UNCC: [u8; BOX_TYPE_SIZE] = *b"uncC";
/// `cpal`, the component palette box (6.1.2).
pub const CPAL: [u8; BOX_TYPE_SIZE] = *b"cpal";
/// `cpat`, the component pattern definition box (6.1.3).
pub const CPAT: [u8; BOX_TYPE_SIZE] = *b"cpat";
/// `sbpm`, the sensor bad pixels map box (6.1.7).
pub const SBPM: [u8; BOX_TYPE_SIZE] = *b"sbpm";
/// `cloc`, the chroma location box (6.1.8).
pub const CLOC: [u8; BOX_TYPE_SIZE] = *b"cloc";
/// `fpac`, the frame packing information box (6.1.9).
pub const FPAC: [u8; BOX_TYPE_SIZE] = *b"fpac";
/// `uncv`, the uncompressed video sample entry (4.2).
pub const UNCV: [u8; BOX_TYPE_SIZE] = *b"uncv";

const U8_LEN: usize = 1;
const U16_LEN: usize = core::mem::size_of::<u16>();
const U32_LEN: usize = core::mem::size_of::<u32>();
/// The first user-defined `component_type`, which a URI follows (table 1).
pub const USER_DEFINED_COMPONENT_TYPE: u16 = 0x8000;
/// One `uncC` component: index, depth minus one, format, alignment.
const UNCC_COMPONENT_LEN: usize = U16_LEN + U8_LEN + U8_LEN + U8_LEN;
/// `uncC` after its components: sampling, interleave, block size, the flag
/// byte, then `pixel_size` and the four `u32` fields.
const UNCC_TAIL_BYTES_LEN: usize = U8_LEN * 4;
const UNCC_TAIL_LEN: usize = UNCC_TAIL_BYTES_LEN + U32_LEN * 5;
/// A bad pixel is a row and a column.
const BAD_PIXEL_COORDS: usize = 2;
/// `sbpm`'s three list counts.
const SBPM_COUNTS: usize = 3;
/// One `cpal` component: index, depth minus one, format.
const CPAL_COMPONENT_LEN: usize = U32_LEN + U8_LEN + U8_LEN;
/// One `cpat` cell: index and gain.
const CPAT_CELL_LEN: usize = U32_LEN + U32_LEN;
const BITS_PER_BYTE: usize = 8;
/// The widest palette value this model holds: eight bytes.
const PALETTE_VALUE_MAX_LEN: usize = core::mem::size_of::<u64>();
/// `sbpm`'s `correction_applied` is the top bit of its flag byte.
const TOP_BIT: u8 = 0x80;
/// The seven reserved bits below a one-bit flag.
const FLAG_BYTE_RESERVED_MASK: u8 = 0x7F;
/// `fpac`: the two four-bit fields share a byte.
const NIBBLE_SHIFT: u32 = 4;
const NIBBLE_MASK: u8 = 0x0F;
/// `uncC`'s flag byte: five flags over three reserved bits.
const FLAG_COMPONENTS_LITTLE_ENDIAN: u8 = 0x80;
const FLAG_BLOCK_PAD_LSB: u8 = 0x40;
const FLAG_BLOCK_LITTLE_ENDIAN: u8 = 0x20;
const FLAG_BLOCK_REVERSED: u8 = 0x10;
const FLAG_PAD_UNKNOWN: u8 = 0x08;
const FLAG_RESERVED_MASK: u8 = 0x07;

fn body_of<'a>(
    bytes: &'a [u8],
    fourcc: &[u8; BOX_TYPE_SIZE],
    what: &'static str,
) -> Result<&'a [u8]> {
    let item = parse_box(bytes)?.0;
    if item.four_cc() != *fourcc || item.to_end() {
        return Err(Error::InvalidInput(what));
    }
    Ok(item.body)
}

fn count_u32(
    body: &[u8],
    cursor: &mut usize,
    entry_len: usize,
    what: &'static str,
) -> Result<usize> {
    let count = Reader::at(body, *cursor).u32(what)? as usize;
    *cursor += U32_LEN;
    crate::box_support::check_entry_count(
        body.len().saturating_sub(*cursor),
        entry_len,
        count,
        what,
    )?;
    Ok(count)
}

// ---------------------------------------------------------------------------
// cmpd — 5.1
// ---------------------------------------------------------------------------

/// One component of a `cmpd` box.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct ComponentDefinition {
    component_type: u16,
    uri: Option<(Vec<u8>, bool)>,
}

impl ComponentDefinition {
    /// A component of a type table 1 enumerates (below `0x8000`).
    #[must_use]
    pub fn new(component_type: u16) -> Self {
        Self {
            component_type,
            uri: None,
        }
    }

    /// A user-defined component type and the URI describing it.
    #[must_use]
    pub fn user_defined(component_type: u16, uri: &[u8]) -> Self {
        Self {
            component_type: component_type | USER_DEFINED_COMPONENT_TYPE,
            uri: Some((uri.to_vec(), true)),
        }
    }

    /// `component_type` (table 1).
    #[must_use]
    pub const fn component_type(&self) -> u16 {
        self.component_type
    }

    /// `component_type_uri`, for a user-defined type.
    #[must_use]
    pub fn uri(&self) -> Option<&[u8]> {
        self.uri.as_ref().map(|(u, _)| u.as_slice())
    }

    fn len(&self) -> usize {
        U16_LEN
            + self
                .uri
                .as_ref()
                .map_or(0, |(u, terminated)| u.len() + usize::from(*terminated))
    }
}

/// `cmpd`, the component definition box (5.1).
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct ComponentDefinitionBox {
    components: Vec<ComponentDefinition>,
    trailing: Vec<u8>,
}

impl ComponentDefinitionBox {
    /// Build one.
    #[must_use]
    pub fn new(components: Vec<ComponentDefinition>) -> Self {
        Self {
            components,
            trailing: Vec::new(),
        }
    }

    /// The components, in index order.
    #[must_use]
    pub fn components(&self) -> &[ComponentDefinition] {
        &self.components
    }

    /// Bytes past the components, as read.
    #[must_use]
    pub fn trailing(&self) -> &[u8] {
        &self.trailing
    }
}

impl<'a> Parse<'a> for ComponentDefinitionBox {
    type Error = Error;

    fn parse(bytes: &'a [u8]) -> Result<Self> {
        let what = "cmpd";
        let body = body_of(bytes, &CMPD, what)?;
        let mut cursor = 0usize;
        let count = count_u32(body, &mut cursor, U16_LEN, what)?;
        let mut components = Vec::with_capacity(count);
        for _ in 0..count {
            let component_type = Reader::at(body, cursor).u16(what)?;
            cursor += U16_LEN;
            let uri = if component_type >= USER_DEFINED_COMPONENT_TYPE {
                Some(take_c_string_terminated(body, &mut cursor, what)?)
            } else {
                None
            };
            components.push(ComponentDefinition {
                component_type,
                uri,
            });
        }
        Ok(Self {
            components,
            trailing: body[cursor..].to_vec(),
        })
    }
}

impl Serialize for ComponentDefinitionBox {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        box_len(
            BOX_HEADER_MIN_SIZE
                + U32_LEN
                + self
                    .components
                    .iter()
                    .map(ComponentDefinition::len)
                    .sum::<usize>()
                + self.trailing.len(),
        )
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let need = self.serialized_len();
        need_out(buf, need, "ComponentDefinitionBox")?;
        let mut cursor = write_box_header(buf, &CMPD, need)?;
        put(
            buf,
            &mut cursor,
            &fit_u32(self.components.len(), "component_count")?.to_be_bytes(),
        );
        for c in &self.components {
            if (c.component_type >= USER_DEFINED_COMPONENT_TYPE) != c.uri.is_some() {
                return Err(Error::InvalidInput(
                    "a user-defined component type carries its URI",
                ));
            }
            put(buf, &mut cursor, &c.component_type.to_be_bytes());
            if let Some((uri, terminated)) = &c.uri {
                put(buf, &mut cursor, uri);
                if *terminated {
                    put(buf, &mut cursor, &[0]);
                }
            }
        }
        put(buf, &mut cursor, &self.trailing);
        Ok(cursor)
    }
}

// ---------------------------------------------------------------------------
// uncC — 5.2
// ---------------------------------------------------------------------------

/// One component of a version-0 `uncC` box.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct FrameComponent {
    /// `component_index` into the `cmpd` box.
    pub component_index: u16,
    /// `component_bit_depth_minus_one`.
    pub bit_depth_minus_one: u8,
    /// `component_format` (table 2).
    pub format: u8,
    /// `component_align_size`.
    pub align_size: u8,
}

impl FrameComponent {
    /// Build one.
    #[must_use]
    pub const fn new(
        component_index: u16,
        bit_depth_minus_one: u8,
        format: u8,
        align_size: u8,
    ) -> Self {
        Self {
            component_index,
            bit_depth_minus_one,
            format,
            align_size,
        }
    }
}

/// The layout fields of a version-0 `uncC` box.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct FrameLayout {
    /// The components, in storage order.
    pub components: Vec<FrameComponent>,
    /// `sampling_type` (table 3).
    pub sampling_type: u8,
    /// `interleave_type` (table 4).
    pub interleave_type: u8,
    /// `block_size`, in bytes.
    pub block_size: u8,
    /// The flag byte: `components_little_endian`, `block_pad_lsb`,
    /// `block_little_endian`, `block_reversed`, `pad_unknown` and three
    /// reserved bits, as read.
    pub flags: u8,
    /// `pixel_size`, in bytes.
    pub pixel_size: u32,
    /// `row_align_size`.
    pub row_align_size: u32,
    /// `tile_align_size`.
    pub tile_align_size: u32,
    /// `num_tile_cols_minus_one`.
    pub num_tile_cols_minus_one: u32,
    /// `num_tile_rows_minus_one`.
    pub num_tile_rows_minus_one: u32,
}

impl FrameLayout {
    /// A packed, single-tile layout of the given components.
    #[must_use]
    pub fn new(components: Vec<FrameComponent>, sampling_type: u8, interleave_type: u8) -> Self {
        Self {
            components,
            sampling_type,
            interleave_type,
            block_size: 0,
            flags: 0,
            pixel_size: 0,
            row_align_size: 0,
            tile_align_size: 0,
            num_tile_cols_minus_one: 0,
            num_tile_rows_minus_one: 0,
        }
    }

    /// `components_little_endian`.
    #[must_use]
    pub const fn components_little_endian(&self) -> bool {
        self.flags & FLAG_COMPONENTS_LITTLE_ENDIAN != 0
    }

    /// `block_pad_lsb`.
    #[must_use]
    pub const fn block_pad_lsb(&self) -> bool {
        self.flags & FLAG_BLOCK_PAD_LSB != 0
    }

    /// `block_little_endian`.
    #[must_use]
    pub const fn block_little_endian(&self) -> bool {
        self.flags & FLAG_BLOCK_LITTLE_ENDIAN != 0
    }

    /// `block_reversed`.
    #[must_use]
    pub const fn block_reversed(&self) -> bool {
        self.flags & FLAG_BLOCK_REVERSED != 0
    }

    /// `pad_unknown`.
    #[must_use]
    pub const fn pad_unknown(&self) -> bool {
        self.flags & FLAG_PAD_UNKNOWN != 0
    }

    /// The three reserved bits, as read.
    #[must_use]
    pub const fn reserved(&self) -> u8 {
        self.flags & FLAG_RESERVED_MASK
    }

    fn len(&self) -> usize {
        U32_LEN + self.components.len() * UNCC_COMPONENT_LEN + UNCC_TAIL_LEN
    }
}

/// `uncC`, the uncompressed frame configuration box (5.2).
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct UncompressedFrameConfigBox {
    version: u8,
    flags: u32,
    profile: [u8; BOX_TYPE_SIZE],
    layout: Option<FrameLayout>,
    trailing: Vec<u8>,
}

impl UncompressedFrameConfigBox {
    /// Build a version-0 box.
    #[must_use]
    pub fn new(profile: [u8; BOX_TYPE_SIZE], layout: FrameLayout) -> Self {
        Self {
            version: 0,
            flags: 0,
            profile,
            layout: Some(layout),
            trailing: Vec::new(),
        }
    }

    /// The FullBox version.
    #[must_use]
    pub const fn version(&self) -> u8 {
        self.version
    }

    /// The FullBox flags.
    #[must_use]
    pub const fn flags(&self) -> u32 {
        self.flags
    }

    /// `profile`: a predefined configuration's four-CC, or zero.
    #[must_use]
    pub const fn profile(&self) -> [u8; BOX_TYPE_SIZE] {
        self.profile
    }

    /// The version-0 layout fields.
    #[must_use]
    pub const fn layout(&self) -> Option<&FrameLayout> {
        self.layout.as_ref()
    }

    /// Bytes past the declared fields (all of them after `profile` for a
    /// version other than 0), as read.
    #[must_use]
    pub fn trailing(&self) -> &[u8] {
        &self.trailing
    }
}

impl<'a> Parse<'a> for UncompressedFrameConfigBox {
    type Error = Error;

    fn parse(bytes: &'a [u8]) -> Result<Self> {
        let what = "uncC";
        let (version, flags, body) = full_box_body(bytes, &UNCC, what)?;
        let mut cursor = 0usize;
        let mut profile = [0u8; BOX_TYPE_SIZE];
        profile.copy_from_slice(take(body, &mut cursor, BOX_TYPE_SIZE, what)?);
        if version != 0 {
            return Ok(Self {
                version,
                flags,
                profile,
                layout: None,
                trailing: body[cursor..].to_vec(),
            });
        }
        let count = count_u32(body, &mut cursor, UNCC_COMPONENT_LEN, what)?;
        let components = take(body, &mut cursor, count * UNCC_COMPONENT_LEN, what)?
            .chunks_exact(UNCC_COMPONENT_LEN)
            .map(|c| {
                Ok(FrameComponent {
                    component_index: Reader::new(c).u16(what)?,
                    bit_depth_minus_one: c[U16_LEN],
                    format: c[U16_LEN + 1],
                    align_size: c[UNCC_COMPONENT_LEN - 1],
                })
            })
            .collect::<Result<_>>()?;
        let tail = take(body, &mut cursor, UNCC_TAIL_LEN, what)?;
        let mut fields = Reader::at(tail, UNCC_TAIL_BYTES_LEN);
        let (pixel_size, row_align_size, tile_align_size, cols, rows) = (
            fields.u32(what)?,
            fields.u32(what)?,
            fields.u32(what)?,
            fields.u32(what)?,
            fields.u32(what)?,
        );
        Ok(Self {
            version,
            flags,
            profile,
            layout: Some(FrameLayout {
                components,
                sampling_type: tail[0],
                interleave_type: tail[1],
                block_size: tail[U16_LEN],
                flags: tail[U16_LEN + 1],
                pixel_size,
                row_align_size,
                tile_align_size,
                num_tile_cols_minus_one: cols,
                num_tile_rows_minus_one: rows,
            }),
            trailing: body[cursor..].to_vec(),
        })
    }
}

impl Serialize for UncompressedFrameConfigBox {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        box_len(
            BOX_HEADER_MIN_SIZE
                + FULLBOX_EXTRA_SIZE
                + BOX_TYPE_SIZE
                + self.layout.as_ref().map_or(0, FrameLayout::len)
                + self.trailing.len(),
        )
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let need = self.serialized_len();
        need_out(buf, need, "UncompressedFrameConfigBox")?;
        if (self.version == 0) != self.layout.is_some() {
            return Err(Error::InvalidInput("uncC layout is the version-0 form"));
        }
        let mut cursor = write_full_box_header(buf, &UNCC, need, self.version, self.flags, false)?;
        put(buf, &mut cursor, &self.profile);
        if let Some(l) = &self.layout {
            put(
                buf,
                &mut cursor,
                &fit_u32(l.components.len(), "component_count")?.to_be_bytes(),
            );
            for c in &l.components {
                put(buf, &mut cursor, &c.component_index.to_be_bytes());
                put(
                    buf,
                    &mut cursor,
                    &[c.bit_depth_minus_one, c.format, c.align_size],
                );
            }
            put(
                buf,
                &mut cursor,
                &[l.sampling_type, l.interleave_type, l.block_size, l.flags],
            );
            for v in [
                l.pixel_size,
                l.row_align_size,
                l.tile_align_size,
                l.num_tile_cols_minus_one,
                l.num_tile_rows_minus_one,
            ] {
                put(buf, &mut cursor, &v.to_be_bytes());
            }
        }
        put(buf, &mut cursor, &self.trailing);
        Ok(cursor)
    }
}

// ---------------------------------------------------------------------------
// cpal — 6.1.2
// ---------------------------------------------------------------------------

/// One palette component of a `cpal` box.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct PaletteComponent {
    /// `component_index` into the `cmpd` box.
    pub component_index: u32,
    /// `component_bit_depth_minus_one`.
    pub bit_depth_minus_one: u8,
    /// `component_format` (table 2).
    pub format: u8,
}

impl PaletteComponent {
    /// Build one.
    #[must_use]
    pub const fn new(component_index: u32, bit_depth_minus_one: u8, format: u8) -> Self {
        Self {
            component_index,
            bit_depth_minus_one,
            format,
        }
    }

    fn value_len(self) -> usize {
        (usize::from(self.bit_depth_minus_one) + 1).div_ceil(BITS_PER_BYTE)
    }
}

/// `cpal`, the component palette box (6.1.2).
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct ComponentPaletteBox {
    version: u8,
    flags: u32,
    components: Vec<PaletteComponent>,
    values: Vec<Vec<u64>>,
    trailing: Vec<u8>,
}

impl ComponentPaletteBox {
    /// Build a version-0 box: one row of component values per palette entry.
    #[must_use]
    pub fn new(components: Vec<PaletteComponent>, values: Vec<Vec<u64>>) -> Self {
        Self {
            version: 0,
            flags: 0,
            components,
            values,
            trailing: Vec::new(),
        }
    }

    /// The palette components.
    #[must_use]
    pub fn components(&self) -> &[PaletteComponent] {
        &self.components
    }

    /// The palette entries, each one value per component.
    #[must_use]
    pub fn values(&self) -> &[Vec<u64>] {
        &self.values
    }

    /// Bytes past the table, as read.
    #[must_use]
    pub fn trailing(&self) -> &[u8] {
        &self.trailing
    }

    fn row_len(&self) -> usize {
        self.components.iter().map(|c| c.value_len()).sum()
    }
}

impl<'a> Parse<'a> for ComponentPaletteBox {
    type Error = Error;

    fn parse(bytes: &'a [u8]) -> Result<Self> {
        let what = "cpal";
        let (version, flags, body) = full_box_body(bytes, &CPAL, what)?;
        let count = usize::from(Reader::at(body, 0).u16(what)?);
        let mut cursor = U16_LEN;
        let components: Vec<PaletteComponent> =
            take(body, &mut cursor, count * CPAL_COMPONENT_LEN, what)?
                .chunks_exact(CPAL_COMPONENT_LEN)
                .map(|c| {
                    Ok(PaletteComponent {
                        component_index: Reader::new(c).u32(what)?,
                        bit_depth_minus_one: c[U32_LEN],
                        format: c[U32_LEN + 1],
                    })
                })
                .collect::<Result<_>>()?;
        if components
            .iter()
            .any(|c| c.value_len() > PALETTE_VALUE_MAX_LEN)
        {
            return Err(Error::InvalidInput("cpal value wider than 64 bits"));
        }
        let row_len: usize = components.iter().map(|c| c.value_len()).sum();
        let values_count = Reader::at(body, cursor).u32(what)? as usize;
        cursor += U32_LEN;
        if row_len == 0 && values_count != 0 {
            return Err(Error::InvalidInput("cpal values with no palette component"));
        }
        crate::box_support::check_entry_count(body.len() - cursor, row_len, values_count, what)?;
        let table = take(
            body,
            &mut cursor,
            values_count.saturating_mul(row_len),
            what,
        )?;
        let mut at = 0usize;
        let values = (0..values_count)
            .map(|_| {
                components
                    .iter()
                    .map(|c| {
                        let n = c.value_len();
                        let v = table[at..at + n]
                            .iter()
                            .fold(0u64, |acc, b| (acc << u8::BITS) | u64::from(*b));
                        at += n;
                        v
                    })
                    .collect()
            })
            .collect();
        Ok(Self {
            version,
            flags,
            components,
            values,
            trailing: body[cursor..].to_vec(),
        })
    }
}

impl Serialize for ComponentPaletteBox {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        box_len(
            BOX_HEADER_MIN_SIZE
                + FULLBOX_EXTRA_SIZE
                + U16_LEN
                + self.components.len() * CPAL_COMPONENT_LEN
                + U32_LEN
                + self.values.len() * self.row_len()
                + self.trailing.len(),
        )
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let need = self.serialized_len();
        need_out(buf, need, "ComponentPaletteBox")?;
        let mut cursor = write_full_box_header(buf, &CPAL, need, self.version, self.flags, false)?;
        put(
            buf,
            &mut cursor,
            &fit_u16(self.components.len(), "palette_components_count")?.to_be_bytes(),
        );
        for c in &self.components {
            put(buf, &mut cursor, &c.component_index.to_be_bytes());
            put(buf, &mut cursor, &[c.bit_depth_minus_one, c.format]);
        }
        put(
            buf,
            &mut cursor,
            &fit_u32(self.values.len(), "values_count")?.to_be_bytes(),
        );
        for row in &self.values {
            if row.len() != self.components.len() {
                return Err(Error::InvalidInput(
                    "cpal row is not one value per component",
                ));
            }
            for (value, c) in row.iter().zip(&self.components) {
                let n = c.value_len();
                let bits =
                    u32::try_from(n * BITS_PER_BYTE).map_err(|_| Error::InvalidInput("cpal"))?;
                if n < PALETTE_VALUE_MAX_LEN {
                    broadcast_core::len::fit_bits(*value, bits, "component_value")?;
                }
                put(
                    buf,
                    &mut cursor,
                    &value.to_be_bytes()[PALETTE_VALUE_MAX_LEN - n..],
                );
            }
        }
        put(buf, &mut cursor, &self.trailing);
        Ok(cursor)
    }
}

// ---------------------------------------------------------------------------
// cpat — 6.1.3
// ---------------------------------------------------------------------------

/// One cell of a `cpat` pattern.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct PatternCell {
    /// `component_index` into the `cmpd` box.
    pub component_index: u32,
    /// `component_gain`, an IEEE 754 binary32 value kept as its bits.
    pub gain_bits: u32,
}

impl PatternCell {
    /// Build one from a gain.
    #[must_use]
    pub fn new(component_index: u32, gain: f32) -> Self {
        Self {
            component_index,
            gain_bits: gain.to_bits(),
        }
    }

    /// `component_gain`.
    #[must_use]
    pub fn gain(&self) -> f32 {
        f32::from_bits(self.gain_bits)
    }
}

/// `cpat`, the component pattern definition box (6.1.3).
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct ComponentPatternBox {
    version: u8,
    flags: u32,
    width: u16,
    height: u16,
    cells: Vec<PatternCell>,
    trailing: Vec<u8>,
}

impl ComponentPatternBox {
    /// Build a version-0 box; `cells` is `height` rows of `width` cells.
    #[must_use]
    pub fn new(width: u16, height: u16, cells: Vec<PatternCell>) -> Self {
        Self {
            version: 0,
            flags: 0,
            width,
            height,
            cells,
            trailing: Vec::new(),
        }
    }

    /// `pattern_width`.
    #[must_use]
    pub const fn width(&self) -> u16 {
        self.width
    }

    /// `pattern_height`.
    #[must_use]
    pub const fn height(&self) -> u16 {
        self.height
    }

    /// The cells, row by row.
    #[must_use]
    pub fn cells(&self) -> &[PatternCell] {
        &self.cells
    }

    /// Bytes past the pattern, as read.
    #[must_use]
    pub fn trailing(&self) -> &[u8] {
        &self.trailing
    }
}

impl<'a> Parse<'a> for ComponentPatternBox {
    type Error = Error;

    fn parse(bytes: &'a [u8]) -> Result<Self> {
        let what = "cpat";
        let (version, flags, body) = full_box_body(bytes, &CPAT, what)?;
        let width = Reader::at(body, 0).u16(what)?;
        let height = Reader::at(body, U16_LEN).u16(what)?;
        let mut cursor = U16_LEN + U16_LEN;
        let cells = usize::from(width) * usize::from(height);
        let table = take(body, &mut cursor, cells * CPAT_CELL_LEN, what)?;
        Ok(Self {
            version,
            flags,
            width,
            height,
            cells: table
                .chunks_exact(CPAT_CELL_LEN)
                .map(|c| {
                    let mut fields = Reader::new(c);
                    Ok(PatternCell {
                        component_index: fields.u32(what)?,
                        gain_bits: fields.u32(what)?,
                    })
                })
                .collect::<Result<_>>()?,
            trailing: body[cursor..].to_vec(),
        })
    }
}

impl Serialize for ComponentPatternBox {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        box_len(
            BOX_HEADER_MIN_SIZE
                + FULLBOX_EXTRA_SIZE
                + U16_LEN
                + U16_LEN
                + self.cells.len() * CPAT_CELL_LEN
                + self.trailing.len(),
        )
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let need = self.serialized_len();
        need_out(buf, need, "ComponentPatternBox")?;
        if self.cells.len() != usize::from(self.width) * usize::from(self.height) {
            return Err(Error::InvalidInput("cpat cells are not width x height"));
        }
        let mut cursor = write_full_box_header(buf, &CPAT, need, self.version, self.flags, false)?;
        put(buf, &mut cursor, &self.width.to_be_bytes());
        put(buf, &mut cursor, &self.height.to_be_bytes());
        for c in &self.cells {
            put(buf, &mut cursor, &c.component_index.to_be_bytes());
            put(buf, &mut cursor, &c.gain_bits.to_be_bytes());
        }
        put(buf, &mut cursor, &self.trailing);
        Ok(cursor)
    }
}

// ---------------------------------------------------------------------------
// sbpm — 6.1.7
// ---------------------------------------------------------------------------

/// `sbpm`, the sensor bad pixels map box (6.1.7).
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct SensorBadPixelsMapBox {
    version: u8,
    flags: u32,
    component_indices: Vec<u32>,
    flag_byte: u8,
    bad_rows: Vec<u32>,
    bad_columns: Vec<u32>,
    bad_pixels: Vec<(u32, u32)>,
    trailing: Vec<u8>,
}

impl SensorBadPixelsMapBox {
    /// Build a version-0 box; `bad_pixels` are `(row, column)` pairs.
    #[must_use]
    pub fn new(
        component_indices: Vec<u32>,
        correction_applied: bool,
        bad_rows: Vec<u32>,
        bad_columns: Vec<u32>,
        bad_pixels: Vec<(u32, u32)>,
    ) -> Self {
        Self {
            version: 0,
            flags: 0,
            component_indices,
            flag_byte: if correction_applied { TOP_BIT } else { 0 },
            bad_rows,
            bad_columns,
            bad_pixels,
            trailing: Vec::new(),
        }
    }

    /// The `component_index` list; empty means every component.
    #[must_use]
    pub fn component_indices(&self) -> &[u32] {
        &self.component_indices
    }

    /// `correction_applied`.
    #[must_use]
    pub const fn correction_applied(&self) -> bool {
        self.flag_byte & TOP_BIT != 0
    }

    /// The seven reserved bits, as read.
    #[must_use]
    pub const fn reserved(&self) -> u8 {
        self.flag_byte & FLAG_BYTE_RESERVED_MASK
    }

    /// `bad_row` values.
    #[must_use]
    pub fn bad_rows(&self) -> &[u32] {
        &self.bad_rows
    }

    /// `bad_column` values.
    #[must_use]
    pub fn bad_columns(&self) -> &[u32] {
        &self.bad_columns
    }

    /// `(bad_pixel_row, bad_pixel_column)` pairs.
    #[must_use]
    pub fn bad_pixels(&self) -> &[(u32, u32)] {
        &self.bad_pixels
    }

    /// Bytes past the lists, as read.
    #[must_use]
    pub fn trailing(&self) -> &[u8] {
        &self.trailing
    }
}

impl<'a> Parse<'a> for SensorBadPixelsMapBox {
    type Error = Error;

    fn parse(bytes: &'a [u8]) -> Result<Self> {
        let what = "sbpm";
        let (version, flags, body) = full_box_body(bytes, &SBPM, what)?;
        let mut cursor = 0usize;
        let count = count_u32(body, &mut cursor, U32_LEN, what)?;
        let words = |b: &[u8]| -> Result<Vec<u32>> {
            b.chunks_exact(U32_LEN)
                .map(|c| Ok(Reader::new(c).u32(what)?))
                .collect()
        };
        let component_indices = words(take(body, &mut cursor, count * U32_LEN, what)?)?;
        let flag_byte = take(body, &mut cursor, U8_LEN, what)?[0];
        let read_count = |cursor: &mut usize| -> Result<usize> {
            let v = Reader::at(body, *cursor).u32(what)? as usize;
            *cursor += U32_LEN;
            Ok(v)
        };
        let rows = read_count(&mut cursor)?;
        let cols = read_count(&mut cursor)?;
        let pixels = read_count(&mut cursor)?;
        let total = rows
            .saturating_add(cols)
            .saturating_add(pixels.saturating_mul(BAD_PIXEL_COORDS));
        crate::box_support::check_entry_count(body.len() - cursor, U32_LEN, total, what)?;
        let bad_rows = words(take(body, &mut cursor, rows * U32_LEN, what)?)?;
        let bad_columns = words(take(body, &mut cursor, cols * U32_LEN, what)?)?;
        let flat = words(take(
            body,
            &mut cursor,
            pixels * U32_LEN * BAD_PIXEL_COORDS,
            what,
        )?)?;
        let bad_pixels = flat
            .chunks_exact(BAD_PIXEL_COORDS)
            .map(|p| (p[0], p[1]))
            .collect();
        Ok(Self {
            version,
            flags,
            component_indices,
            flag_byte,
            bad_rows,
            bad_columns,
            bad_pixels,
            trailing: body[cursor..].to_vec(),
        })
    }
}

impl Serialize for SensorBadPixelsMapBox {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        box_len(
            BOX_HEADER_MIN_SIZE
                + FULLBOX_EXTRA_SIZE
                + U32_LEN
                + self.component_indices.len() * U32_LEN
                + U8_LEN
                + U32_LEN * SBPM_COUNTS
                + (self.bad_rows.len()
                    + self.bad_columns.len()
                    + self.bad_pixels.len() * BAD_PIXEL_COORDS)
                    * U32_LEN
                + self.trailing.len(),
        )
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let need = self.serialized_len();
        need_out(buf, need, "SensorBadPixelsMapBox")?;
        let mut cursor = write_full_box_header(buf, &SBPM, need, self.version, self.flags, false)?;
        put(
            buf,
            &mut cursor,
            &fit_u32(self.component_indices.len(), "component_count")?.to_be_bytes(),
        );
        for i in &self.component_indices {
            put(buf, &mut cursor, &i.to_be_bytes());
        }
        put(buf, &mut cursor, &[self.flag_byte]);
        for n in [
            self.bad_rows.len(),
            self.bad_columns.len(),
            self.bad_pixels.len(),
        ] {
            put(buf, &mut cursor, &fit_u32(n, "sbpm count")?.to_be_bytes());
        }
        for v in self.bad_rows.iter().chain(&self.bad_columns) {
            put(buf, &mut cursor, &v.to_be_bytes());
        }
        for (r, c) in &self.bad_pixels {
            put(buf, &mut cursor, &r.to_be_bytes());
            put(buf, &mut cursor, &c.to_be_bytes());
        }
        put(buf, &mut cursor, &self.trailing);
        Ok(cursor)
    }
}

// ---------------------------------------------------------------------------
// cloc / fpac — 6.1.8, 6.1.9
// ---------------------------------------------------------------------------

/// `cloc`, the chroma location box (6.1.8).
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct ChromaLocationBox {
    version: u8,
    flags: u32,
    chroma_location: u8,
    trailing: Vec<u8>,
}

impl ChromaLocationBox {
    /// Build a version-0 box.
    #[must_use]
    pub fn new(chroma_location: u8) -> Self {
        Self {
            version: 0,
            flags: 0,
            chroma_location,
            trailing: Vec::new(),
        }
    }

    /// `chroma_location`.
    #[must_use]
    pub const fn chroma_location(&self) -> u8 {
        self.chroma_location
    }

    /// Bytes past the field, as read.
    #[must_use]
    pub fn trailing(&self) -> &[u8] {
        &self.trailing
    }
}

impl<'a> Parse<'a> for ChromaLocationBox {
    type Error = Error;

    fn parse(bytes: &'a [u8]) -> Result<Self> {
        let (version, flags, body) = full_box_body(bytes, &CLOC, "cloc")?;
        let mut cursor = 0usize;
        let chroma_location = take(body, &mut cursor, U8_LEN, "cloc")?[0];
        Ok(Self {
            version,
            flags,
            chroma_location,
            trailing: body[cursor..].to_vec(),
        })
    }
}

impl Serialize for ChromaLocationBox {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        box_len(BOX_HEADER_MIN_SIZE + FULLBOX_EXTRA_SIZE + U8_LEN + self.trailing.len())
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let need = self.serialized_len();
        need_out(buf, need, "ChromaLocationBox")?;
        let mut cursor = write_full_box_header(buf, &CLOC, need, self.version, self.flags, false)?;
        put(buf, &mut cursor, &[self.chroma_location]);
        put(buf, &mut cursor, &self.trailing);
        Ok(cursor)
    }
}

/// `fpac`, the frame packing information box (6.1.9).
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct FramePackingInfoBox {
    version: u8,
    flags: u32,
    packing: u8,
    quincunx: u8,
    trailing: Vec<u8>,
}

impl FramePackingInfoBox {
    /// Build a version-0 box.
    #[must_use]
    pub fn new(
        video_frame_packing: u8,
        packed_content_interpretation_type: u8,
        quincunx_sampling: bool,
    ) -> Self {
        Self {
            version: 0,
            flags: 0,
            packing: ((video_frame_packing & NIBBLE_MASK) << NIBBLE_SHIFT)
                | (packed_content_interpretation_type & NIBBLE_MASK),
            quincunx: if quincunx_sampling { TOP_BIT } else { 0 },
            trailing: Vec::new(),
        }
    }

    /// `video_frame_packing`.
    #[must_use]
    pub const fn video_frame_packing(&self) -> u8 {
        self.packing >> NIBBLE_SHIFT
    }

    /// `PackedContentInterpretationType`.
    #[must_use]
    pub const fn packed_content_interpretation_type(&self) -> u8 {
        self.packing & NIBBLE_MASK
    }

    /// `QuincunxSamplingFlag`.
    #[must_use]
    pub const fn quincunx_sampling(&self) -> bool {
        self.quincunx & TOP_BIT != 0
    }

    /// The seven reserved bits, as read.
    #[must_use]
    pub const fn reserved(&self) -> u8 {
        self.quincunx & FLAG_BYTE_RESERVED_MASK
    }

    /// Bytes past the fields, as read.
    #[must_use]
    pub fn trailing(&self) -> &[u8] {
        &self.trailing
    }
}

impl<'a> Parse<'a> for FramePackingInfoBox {
    type Error = Error;

    fn parse(bytes: &'a [u8]) -> Result<Self> {
        let (version, flags, body) = full_box_body(bytes, &FPAC, "fpac")?;
        let mut cursor = 0usize;
        let fields = take(body, &mut cursor, U16_LEN, "fpac")?;
        Ok(Self {
            version,
            flags,
            packing: fields[0],
            quincunx: fields[1],
            trailing: body[cursor..].to_vec(),
        })
    }
}

impl Serialize for FramePackingInfoBox {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        box_len(BOX_HEADER_MIN_SIZE + FULLBOX_EXTRA_SIZE + U16_LEN + self.trailing.len())
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let need = self.serialized_len();
        need_out(buf, need, "FramePackingInfoBox")?;
        let mut cursor = write_full_box_header(buf, &FPAC, need, self.version, self.flags, false)?;
        put(buf, &mut cursor, &[self.packing, self.quincunx]);
        put(buf, &mut cursor, &self.trailing);
        Ok(cursor)
    }
}

// ---------------------------------------------------------------------------
// The property set and the sample entry
// ---------------------------------------------------------------------------

/// One of the uncompressed-video boxes, as an item property or a sample
/// entry child.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub enum UncvProperty {
    /// `cmpd`.
    ComponentDefinition(ComponentDefinitionBox),
    /// `uncC`.
    FrameConfig(UncompressedFrameConfigBox),
    /// `cpal`.
    Palette(ComponentPaletteBox),
    /// `cpat`.
    Pattern(ComponentPatternBox),
    /// `sbpm`.
    BadPixels(SensorBadPixelsMapBox),
    /// `cloc`.
    ChromaLocation(ChromaLocationBox),
    /// `fpac`.
    FramePacking(FramePackingInfoBox),
}

impl UncvProperty {
    /// The box type as text.
    #[must_use]
    pub const fn name(&self) -> &'static str {
        match self {
            Self::ComponentDefinition(_) => "cmpd",
            Self::FrameConfig(_) => "uncC",
            Self::Palette(_) => "cpal",
            Self::Pattern(_) => "cpat",
            Self::BadPixels(_) => "sbpm",
            Self::ChromaLocation(_) => "cloc",
            Self::FramePacking(_) => "fpac",
        }
    }

    /// The box's four-CC.
    #[must_use]
    pub const fn fourcc(&self) -> [u8; BOX_TYPE_SIZE] {
        match self {
            Self::ComponentDefinition(_) => CMPD,
            Self::FrameConfig(_) => UNCC,
            Self::Palette(_) => CPAL,
            Self::Pattern(_) => CPAT,
            Self::BadPixels(_) => SBPM,
            Self::ChromaLocation(_) => CLOC,
            Self::FramePacking(_) => FPAC,
        }
    }

    /// Whether a four-CC is one of these boxes.
    #[must_use]
    pub fn is_uncv_box(fourcc: &[u8; BOX_TYPE_SIZE]) -> bool {
        matches!(
            fourcc,
            b"cmpd" | b"uncC" | b"cpal" | b"cpat" | b"sbpm" | b"cloc" | b"fpac"
        )
    }
}

broadcast_core::impl_spec_display!(UncvProperty);

impl<'a> Parse<'a> for UncvProperty {
    type Error = Error;

    fn parse(bytes: &'a [u8]) -> Result<Self> {
        let item = parse_box(bytes)?.0;
        Ok(match &item.four_cc() {
            b"cmpd" => Self::ComponentDefinition(ComponentDefinitionBox::parse(bytes)?),
            b"uncC" => Self::FrameConfig(UncompressedFrameConfigBox::parse(bytes)?),
            b"cpal" => Self::Palette(ComponentPaletteBox::parse(bytes)?),
            b"cpat" => Self::Pattern(ComponentPatternBox::parse(bytes)?),
            b"sbpm" => Self::BadPixels(SensorBadPixelsMapBox::parse(bytes)?),
            b"cloc" => Self::ChromaLocation(ChromaLocationBox::parse(bytes)?),
            b"fpac" => Self::FramePacking(FramePackingInfoBox::parse(bytes)?),
            _ => return Err(Error::InvalidInput("not an uncompressed-video box")),
        })
    }
}

impl Serialize for UncvProperty {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        match self {
            Self::ComponentDefinition(b) => b.serialized_len(),
            Self::FrameConfig(b) => b.serialized_len(),
            Self::Palette(b) => b.serialized_len(),
            Self::Pattern(b) => b.serialized_len(),
            Self::BadPixels(b) => b.serialized_len(),
            Self::ChromaLocation(b) => b.serialized_len(),
            Self::FramePacking(b) => b.serialized_len(),
        }
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        match self {
            Self::ComponentDefinition(b) => b.serialize_into(buf),
            Self::FrameConfig(b) => b.serialize_into(buf),
            Self::Palette(b) => b.serialize_into(buf),
            Self::Pattern(b) => b.serialize_into(buf),
            Self::BadPixels(b) => b.serialize_into(buf),
            Self::ChromaLocation(b) => b.serialize_into(buf),
            Self::FramePacking(b) => b.serialize_into(buf),
        }
    }
}

/// One child of an `uncv` sample entry.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub enum UncvEntryChild {
    /// An uncompressed-video box.
    Uncv(UncvProperty),
    /// Any other child (`btrt`, `pasp`, `colr`, ...), kept as read.
    Other(crate::box_support::OpaqueBox),
}

impl UncvEntryChild {
    /// The child's kind.
    #[must_use]
    pub const fn name(&self) -> &'static str {
        match self {
            Self::Uncv(p) => p.name(),
            Self::Other(_) => "other",
        }
    }
}

broadcast_core::impl_spec_display!(UncvEntryChild);

impl Serialize for UncvEntryChild {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        match self {
            Self::Uncv(b) => b.serialized_len(),
            Self::Other(b) => b.serialized_len(),
        }
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        match self {
            Self::Uncv(b) => b.serialize_into(buf),
            Self::Other(b) => b.serialize_into(buf),
        }
    }
}

/// `uncv`, the uncompressed video sample entry (4.2): a visual sample entry
/// whose `cmpd` and `uncC` describe the frames.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct UncompressedVideoSampleEntry {
    visual: crate::sample_entries::VisualSampleEntryFields,
    children: Vec<UncvEntryChild>,
}

impl UncompressedVideoSampleEntry {
    /// Build one from its fixed fields and children.
    #[must_use]
    pub fn new(
        visual: crate::sample_entries::VisualSampleEntryFields,
        children: Vec<UncvEntryChild>,
    ) -> Self {
        Self { visual, children }
    }

    /// The visual sample entry's fixed fields.
    #[must_use]
    pub const fn visual(&self) -> &crate::sample_entries::VisualSampleEntryFields {
        &self.visual
    }

    /// The children, in wire order.
    #[must_use]
    pub fn children(&self) -> &[UncvEntryChild] {
        &self.children
    }

    /// The frame configuration.
    #[must_use]
    pub fn frame_config(&self) -> Option<&UncompressedFrameConfigBox> {
        self.children.iter().find_map(|c| match c {
            UncvEntryChild::Uncv(UncvProperty::FrameConfig(f)) => Some(f),
            _ => None,
        })
    }

    /// The component definition.
    #[must_use]
    pub fn component_definition(&self) -> Option<&ComponentDefinitionBox> {
        self.children.iter().find_map(|c| match c {
            UncvEntryChild::Uncv(UncvProperty::ComponentDefinition(d)) => Some(d),
            _ => None,
        })
    }

    /// Parse the whole entry, box header included.
    pub fn parse_box(bytes: &[u8]) -> Result<Self> {
        let item = parse_box(bytes)?.0;
        if item.four_cc() != UNCV {
            return Err(Error::UnexpectedBox { expected: "uncv" });
        }
        let mut visual = crate::sample_entries::VisualSampleEntryFields::parse_body(bytes, "uncv")?;
        let region =
            crate::sample_entries::VisualSampleEntryFields::children_region(bytes, "uncv")?;
        let (boxes, trailing) = crate::box_support::capture_children(region).into_parts();
        visual.trailing = trailing.into_boxed_slice();
        let children = boxes
            .into_iter()
            .map(|child| {
                if UncvProperty::is_uncv_box(&child.box_type)
                    && let Some(p) = crate::box_support::typed_child::<UncvProperty>(&child)
                {
                    return UncvEntryChild::Uncv(p);
                }
                UncvEntryChild::Other(child)
            })
            .collect();
        Ok(Self { visual, children })
    }
}

impl<'a> Parse<'a> for UncompressedVideoSampleEntry {
    type Error = Error;

    fn parse(bytes: &'a [u8]) -> Result<Self> {
        Self::parse_box(bytes)
    }
}

impl Serialize for UncompressedVideoSampleEntry {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        box_len(
            BOX_HEADER_MIN_SIZE
                + crate::sample_entries::VisualSampleEntryFields::serialized_len()
                + self
                    .children
                    .iter()
                    .map(Serialize::serialized_len)
                    .sum::<usize>()
                + self.visual.trailing.len(),
        )
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let need = self.serialized_len();
        need_out(buf, need, "UncompressedVideoSampleEntry")?;
        let mut cursor = write_box_header(buf, &UNCV, need)?;
        cursor += self.visual.serialize_body_into(&mut buf[cursor..])?;
        for child in &self.children {
            cursor += child.serialize_into(&mut buf[cursor..])?;
        }
        put(buf, &mut cursor, &self.visual.trailing);
        Ok(cursor)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bytes_of<T: Serialize<Error = Error>>(value: &T) -> Vec<u8> {
        let mut out = alloc::vec![0u8; value.serialized_len()];
        let n = value.serialize_into(&mut out).unwrap();
        out.truncate(n);
        out
    }

    #[test]
    fn a_user_defined_component_carries_its_uri() {
        let value = ComponentDefinitionBox::new(alloc::vec![
            ComponentDefinition::new(4),
            ComponentDefinition::user_defined(1, b"urn:x"),
        ]);
        let bytes = bytes_of(&value);
        assert_eq!(&bytes[8..12], &[0, 0, 0, 2]);
        assert_eq!(ComponentDefinitionBox::parse(&bytes).unwrap(), value);
    }

    #[test]
    fn uncc_version_1_keeps_what_follows_the_profile() {
        let mut bytes = bytes_of(&UncompressedFrameConfigBox::new(
            *b"rgb3",
            FrameLayout::new(alloc::vec![FrameComponent::new(0, 7, 0, 0)], 0, 1),
        ));
        bytes[8] = 1;
        let parsed = UncompressedFrameConfigBox::parse(&bytes).unwrap();
        assert!(parsed.layout().is_none());
        assert_eq!(parsed.profile(), *b"rgb3");
        assert_eq!(bytes_of(&parsed), bytes);
    }

    #[test]
    fn palette_values_take_their_padded_width() {
        let value = ComponentPaletteBox::new(
            alloc::vec![
                PaletteComponent::new(1, 9, 0),
                PaletteComponent::new(2, 7, 0)
            ],
            alloc::vec![alloc::vec![0x3FF, 0xAA]],
        );
        let bytes = bytes_of(&value);
        assert_eq!(&bytes[bytes.len() - 3..], &[0x03, 0xFF, 0xAA]);
        assert_eq!(ComponentPaletteBox::parse(&bytes).unwrap(), value);
    }

    #[test]
    fn a_palette_with_no_components_cannot_claim_values() {
        let bytes = [
            0, 0, 0, 18, b'c', b'p', b'a', b'l', 0, 0, 0, 0, 0, 0, 0xFF, 0xFF, 0xFF, 0xFF,
        ];
        assert!(ComponentPaletteBox::parse(&bytes).is_err());
    }

    #[test]
    fn fpac_and_sbpm_keep_reserved_bits() {
        let mut fpac = bytes_of(&FramePackingInfoBox::new(3, 1, true));
        fpac[13] |= 0x05;
        let parsed = FramePackingInfoBox::parse(&fpac).unwrap();
        assert_eq!(parsed.reserved(), 5);
        assert_eq!(bytes_of(&parsed), fpac);
        let sbpm = SensorBadPixelsMapBox::new(
            alloc::vec![0],
            true,
            alloc::vec![1],
            alloc::vec![],
            alloc::vec![(2, 3)],
        );
        assert_eq!(
            SensorBadPixelsMapBox::parse(&bytes_of(&sbpm)).unwrap(),
            sbpm
        );
    }
}
