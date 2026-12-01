//! The L-HEVC operating points information: the `OperatingPointsRecord` of
//! ISO/IEC 14496-15:2017 9.6.2.2, carried as the `oinf` sample group entry
//! (9.6.2) and as the `oinf` item property (ISO/IEC 23008-12:2025 6.5.20,
//! `OperatingPointsInformationProperty`, an `ItemFullProperty`).
//!
//! Sources: `private/specs/iso_iec_14496-15_nal_file_format_2017.pdf` 9.6.2.2
//! (syntax checked against the rendered page) and
//! `private/specs-verified/mpeg/heif/iso-iec-23008-12-2025.md` (the property).
//! The record's `dimension_identifier` list sits inside the per-layer loop, one
//! byte per set bit of `scalability_mask`, so its length follows the mask.
//!
//! Every reserved bit is carried as read and any bytes after the record are
//! kept, so a rewritten box is byte-identical.

use alloc::vec::Vec;

use broadcast_core::len::{fit_u8, fit_u16, need_out};
use broadcast_core::wire::Reader;
use broadcast_core::{Parse, Serialize};

use crate::box_support::{check_entry_count, full_box_body, put};
use crate::box_types::{
    BOX_HEADER_MIN_SIZE, BOX_TYPE_SIZE, FULLBOX_EXTRA_SIZE, box_len, write_full_box_header,
};
use crate::error::{Error, Result};
use crate::nalu_scalable::{narrow8, read_fields, write_fields};

/// `oinf`.
pub const OINF: [u8; BOX_TYPE_SIZE] = *b"oinf";

const U8_LEN: usize = 1;
const U16_LEN: usize = core::mem::size_of::<u16>();
const U32_LEN: usize = core::mem::size_of::<u32>();
const CONSTRAINT_FLAGS_LEN: usize = 6;
const PTL_LEN: usize = U8_LEN + U32_LEN + CONSTRAINT_FLAGS_LEN + U8_LEN;
const LAYER_LEN: usize = U8_LEN + U8_LEN;
const FRAME_RATE_LEN: usize = U16_LEN + U8_LEN;
const BIT_RATE_LEN: usize = U32_LEN * 2;
const POINT_FIXED_LEN: usize = U16_LEN + U8_LEN + U8_LEN;
/// The four picture size fields of an operating point.
const PICTURE_FIELDS: usize = 4;
const POINT_PICTURE_LEN: usize = U16_LEN * 4 + U8_LEN;

const PROFILE_SPACE_BITS: u32 = 2;
const FLAG_BITS: u32 = 1;
const PROFILE_IDC_BITS: u32 = 5;
const RESERVED_COUNT_BITS: u32 = 2;
const PTL_COUNT_BITS: u32 = 6;
const LAYER_ID_BITS: u32 = 6;
const CHROMA_BITS: u32 = 2;
const BIT_DEPTH_BITS: u32 = 3;
const FRAME_RATE_RESERVED_BITS: u32 = 6;
const CONSTANT_FRAME_RATE_BITS: u32 = 2;

/// One profile, tier and level combination of a record.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct OperatingPointProfileTierLevel {
    /// `general_profile_space`.
    pub general_profile_space: u8,
    /// `general_tier_flag`.
    pub general_tier_flag: bool,
    /// `general_profile_idc`.
    pub general_profile_idc: u8,
    /// `general_profile_compatibility_flags`.
    pub general_profile_compatibility_flags: u32,
    /// `general_constraint_indicator_flags`, 48 bits.
    pub general_constraint_indicator_flags: u64,
    /// `general_level_idc`.
    pub general_level_idc: u8,
}

impl OperatingPointProfileTierLevel {
    /// Build a combination.
    #[must_use]
    pub const fn new(
        general_profile_space: u8,
        general_tier_flag: bool,
        general_profile_idc: u8,
        general_profile_compatibility_flags: u32,
        general_constraint_indicator_flags: u64,
        general_level_idc: u8,
    ) -> Self {
        Self {
            general_profile_space,
            general_tier_flag,
            general_profile_idc,
            general_profile_compatibility_flags,
            general_constraint_indicator_flags,
            general_level_idc,
        }
    }
}

/// One layer of an operating point.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct OperatingPointLayer {
    /// `ptl_idx`, one-based into the record's combinations; 0 states none.
    pub ptl_idx: u8,
    /// `layer_id`.
    pub layer_id: u8,
    /// `is_outputlayer`.
    pub is_output_layer: bool,
    /// `is_alternate_outputlayer`.
    pub is_alternate_output_layer: bool,
}

impl OperatingPointLayer {
    /// Build a layer.
    #[must_use]
    pub const fn new(ptl_idx: u8, layer_id: u8, is_output_layer: bool, is_alternate: bool) -> Self {
        Self {
            ptl_idx,
            layer_id,
            is_output_layer,
            is_alternate_output_layer: is_alternate,
        }
    }
}

/// The frame rate fields of an operating point.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct OperatingPointFrameRate {
    /// `avgFrameRate`, in frames per 256 seconds.
    pub avg_frame_rate: u16,
    /// The six reserved bits, as read.
    pub reserved: u8,
    /// `constantFrameRate`.
    pub constant_frame_rate: u8,
}

impl OperatingPointFrameRate {
    /// Build the fields with zero reserved bits.
    #[must_use]
    pub const fn new(avg_frame_rate: u16, constant_frame_rate: u8) -> Self {
        Self {
            avg_frame_rate,
            reserved: 0,
            constant_frame_rate,
        }
    }
}

/// The bit rate fields of an operating point.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct OperatingPointBitRate {
    /// `maxBitRate`, in bits per second.
    pub max_bit_rate: u32,
    /// `avgBitRate`, in bits per second.
    pub avg_bit_rate: u32,
}

impl OperatingPointBitRate {
    /// Build the fields.
    #[must_use]
    pub const fn new(max_bit_rate: u32, avg_bit_rate: u32) -> Self {
        Self {
            max_bit_rate,
            avg_bit_rate,
        }
    }
}

/// One operating point of a record.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct OperatingPoint {
    /// `output_layer_set_idx`.
    pub output_layer_set_idx: u16,
    /// `max_temporal_id`.
    pub max_temporal_id: u8,
    /// The layers of the point.
    pub layers: Vec<OperatingPointLayer>,
    /// `minPicWidth`.
    pub min_pic_width: u16,
    /// `minPicHeight`.
    pub min_pic_height: u16,
    /// `maxPicWidth`.
    pub max_pic_width: u16,
    /// `maxPicHeight`.
    pub max_pic_height: u16,
    /// `maxChromaFormat`.
    pub max_chroma_format: u8,
    /// `maxBitDepthMinus8`.
    pub max_bit_depth_minus8: u8,
    /// The reserved bit after `maxBitDepthMinus8`, as read.
    pub reserved: u8,
    /// The frame rate fields, when `frame_rate_info_flag` is set.
    pub frame_rate: Option<OperatingPointFrameRate>,
    /// The bit rate fields, when `bit_rate_info_flag` is set.
    pub bit_rate: Option<OperatingPointBitRate>,
}

impl OperatingPoint {
    /// A point without rate fields and with a zero reserved bit; `picture` is
    /// the minimum width and height then the maximum width and height.
    #[must_use]
    pub fn new(
        output_layer_set_idx: u16,
        max_temporal_id: u8,
        layers: Vec<OperatingPointLayer>,
        picture: [u16; PICTURE_FIELDS],
        max_chroma_format: u8,
        max_bit_depth_minus8: u8,
    ) -> Self {
        let [min_pic_width, min_pic_height, max_pic_width, max_pic_height] = picture;
        Self {
            output_layer_set_idx,
            max_temporal_id,
            layers,
            min_pic_width,
            min_pic_height,
            max_pic_width,
            max_pic_height,
            max_chroma_format,
            max_bit_depth_minus8,
            reserved: 0,
            frame_rate: None,
            bit_rate: None,
        }
    }
}

/// One layer's direct references and dimension identifiers.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct LayerDependency {
    /// `layerID`.
    pub layer_id: u8,
    /// `direct_ref_layerID` values.
    pub direct_ref_layer_ids: Vec<u8>,
    /// `dimension_identifier`, one per set bit of `scalability_mask`, lowest
    /// bit first.
    pub dimension_identifiers: Vec<u8>,
}

impl LayerDependency {
    /// Build a layer's dependency information.
    #[must_use]
    pub fn new(
        layer_id: u8,
        direct_ref_layer_ids: Vec<u8>,
        dimension_identifiers: Vec<u8>,
    ) -> Self {
        Self {
            layer_id,
            direct_ref_layer_ids,
            dimension_identifiers,
        }
    }
}

/// `OperatingPointsRecord` (ISO/IEC 14496-15:2017 9.6.2.2).
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct OperatingPointsRecord {
    scalability_mask: u16,
    reserved: u8,
    profile_tier_levels: Vec<OperatingPointProfileTierLevel>,
    operating_points: Vec<OperatingPoint>,
    layers: Vec<LayerDependency>,
}

impl OperatingPointsRecord {
    /// Build a record with zero reserved bits.
    #[must_use]
    pub fn new(
        scalability_mask: u16,
        profile_tier_levels: Vec<OperatingPointProfileTierLevel>,
        operating_points: Vec<OperatingPoint>,
        layers: Vec<LayerDependency>,
    ) -> Self {
        Self {
            scalability_mask,
            reserved: 0,
            profile_tier_levels,
            operating_points,
            layers,
        }
    }

    /// `scalability_mask`.
    #[must_use]
    pub const fn scalability_mask(&self) -> u16 {
        self.scalability_mask
    }

    /// The two reserved bits before `num_profile_tier_level`, as read.
    #[must_use]
    pub const fn reserved(&self) -> u8 {
        self.reserved
    }

    /// The profile, tier and level combinations.
    #[must_use]
    pub fn profile_tier_levels(&self) -> &[OperatingPointProfileTierLevel] {
        &self.profile_tier_levels
    }

    /// The operating points.
    #[must_use]
    pub fn operating_points(&self) -> &[OperatingPoint] {
        &self.operating_points
    }

    /// The per-layer dependency information.
    #[must_use]
    pub fn layers(&self) -> &[LayerDependency] {
        &self.layers
    }

    fn dimension_count(&self) -> usize {
        self.scalability_mask.count_ones() as usize
    }

    /// Read one record from the front of `c`.
    pub(crate) fn read(c: &mut Reader<'_>) -> Result<Self> {
        let what = "OperatingPointsRecord";
        let scalability_mask = c.u16(what)?;
        let [reserved, ptl_count] = read_fields(
            c.bytes(U8_LEN, what)?,
            [RESERVED_COUNT_BITS, PTL_COUNT_BITS],
            what,
        )?;
        let ptl_count = usize::try_from(ptl_count).map_err(|_| Error::InvalidInput(what))?;
        check_entry_count(c.remaining(), PTL_LEN, ptl_count, what)?;
        let mut profile_tier_levels = Vec::with_capacity(ptl_count);
        for _ in 0..ptl_count {
            let [space, tier, idc] = read_fields(
                c.bytes(U8_LEN, what)?,
                [PROFILE_SPACE_BITS, FLAG_BITS, PROFILE_IDC_BITS],
                what,
            )?;
            let compatibility = c.u32(what)?;
            let constraint = c.u48(what)?;
            profile_tier_levels.push(OperatingPointProfileTierLevel {
                general_profile_space: narrow8(space)?,
                general_tier_flag: tier != 0,
                general_profile_idc: narrow8(idc)?,
                general_profile_compatibility_flags: compatibility,
                general_constraint_indicator_flags: constraint,
                general_level_idc: c.u8(what)?,
            });
        }
        let point_count = usize::from(c.u16(what)?);
        check_entry_count(c.remaining(), POINT_FIXED_LEN, point_count, what)?;
        let mut operating_points = Vec::with_capacity(point_count);
        for _ in 0..point_count {
            operating_points.push(read_point(c)?);
        }
        let layer_count = usize::from(c.u8(what)?);
        check_entry_count(c.remaining(), LAYER_LEN, layer_count, what)?;
        let dimensions = usize::try_from(scalability_mask.count_ones())
            .map_err(|_| Error::InvalidInput(what))?;
        let mut layers = Vec::with_capacity(layer_count);
        for _ in 0..layer_count {
            let layer_id = c.u8(what)?;
            let ref_count = usize::from(c.u8(what)?);
            let direct_ref_layer_ids = c.bytes(ref_count, what)?.to_vec();
            let dimension_identifiers = c.bytes(dimensions, what)?.to_vec();
            layers.push(LayerDependency {
                layer_id,
                direct_ref_layer_ids,
                dimension_identifiers,
            });
        }
        Ok(Self {
            scalability_mask,
            reserved: narrow8(reserved)?,
            profile_tier_levels,
            operating_points,
            layers,
        })
    }

    pub(crate) fn len(&self) -> usize {
        U16_LEN
            + U8_LEN
            + self.profile_tier_levels.len() * PTL_LEN
            + U16_LEN
            + self.operating_points.iter().map(point_len).sum::<usize>()
            + U8_LEN
            + self
                .layers
                .iter()
                .map(|l| {
                    U8_LEN + U8_LEN + l.direct_ref_layer_ids.len() + l.dimension_identifiers.len()
                })
                .sum::<usize>()
    }

    pub(crate) fn write(&self, buf: &mut [u8], cursor: &mut usize) -> Result<()> {
        let what = "OperatingPointsRecord";
        put(buf, cursor, &self.scalability_mask.to_be_bytes());
        let mut head = [0u8; U8_LEN];
        write_fields(
            &mut head,
            &[
                (u64::from(self.reserved), RESERVED_COUNT_BITS),
                (
                    u64::try_from(self.profile_tier_levels.len())
                        .map_err(|_| Error::InvalidInput(what))?,
                    PTL_COUNT_BITS,
                ),
            ],
            what,
        )?;
        put(buf, cursor, &head);
        for p in &self.profile_tier_levels {
            let mut first = [0u8; U8_LEN];
            write_fields(
                &mut first,
                &[
                    (u64::from(p.general_profile_space), PROFILE_SPACE_BITS),
                    (u64::from(p.general_tier_flag), FLAG_BITS),
                    (u64::from(p.general_profile_idc), PROFILE_IDC_BITS),
                ],
                what,
            )?;
            put(buf, cursor, &first);
            put(
                buf,
                cursor,
                &p.general_profile_compatibility_flags.to_be_bytes(),
            );
            let constraint = broadcast_core::len::fit_bits(
                p.general_constraint_indicator_flags,
                u64::BITS - u16::BITS,
                "general_constraint_indicator_flags",
            )?;
            put(buf, cursor, &constraint.to_be_bytes()[U16_LEN..]);
            put(buf, cursor, &[p.general_level_idc]);
        }
        put(
            buf,
            cursor,
            &fit_u16(self.operating_points.len(), "num_operating_points")?.to_be_bytes(),
        );
        for point in &self.operating_points {
            write_point(buf, cursor, point)?;
        }
        put(
            buf,
            cursor,
            &[fit_u8(self.layers.len(), "max_layer_count")?],
        );
        for l in &self.layers {
            if l.dimension_identifiers.len() != self.dimension_count() {
                return Err(Error::InvalidInput("dimension_identifier count"));
            }
            put(buf, cursor, &[l.layer_id]);
            put(
                buf,
                cursor,
                &[fit_u8(
                    l.direct_ref_layer_ids.len(),
                    "num_direct_ref_layers",
                )?],
            );
            put(buf, cursor, &l.direct_ref_layer_ids);
            put(buf, cursor, &l.dimension_identifiers);
        }
        Ok(())
    }
}

fn point_len(p: &OperatingPoint) -> usize {
    POINT_FIXED_LEN
        + p.layers.len() * LAYER_LEN
        + POINT_PICTURE_LEN
        + p.frame_rate.map_or(0, |_| FRAME_RATE_LEN)
        + p.bit_rate.map_or(0, |_| BIT_RATE_LEN)
}

fn read_point(c: &mut Reader<'_>) -> Result<OperatingPoint> {
    let what = "operating point";
    let output_layer_set_idx = c.u16(what)?;
    let max_temporal_id = c.u8(what)?;
    let layer_count = usize::from(c.u8(what)?);
    check_entry_count(c.remaining(), LAYER_LEN, layer_count, what)?;
    let mut layers = Vec::with_capacity(layer_count);
    for _ in 0..layer_count {
        let ptl_idx = c.u8(what)?;
        let [layer_id, output, alternate] = read_fields(
            c.bytes(U8_LEN, what)?,
            [LAYER_ID_BITS, FLAG_BITS, FLAG_BITS],
            what,
        )?;
        layers.push(OperatingPointLayer {
            ptl_idx,
            layer_id: narrow8(layer_id)?,
            is_output_layer: output != 0,
            is_alternate_output_layer: alternate != 0,
        });
    }
    let min_pic_width = c.u16(what)?;
    let min_pic_height = c.u16(what)?;
    let max_pic_width = c.u16(what)?;
    let max_pic_height = c.u16(what)?;
    let [chroma, depth, reserved, frame_rate_flag, bit_rate_flag] = read_fields(
        c.bytes(U8_LEN, what)?,
        [CHROMA_BITS, BIT_DEPTH_BITS, FLAG_BITS, FLAG_BITS, FLAG_BITS],
        what,
    )?;
    let frame_rate = if frame_rate_flag != 0 {
        let avg_frame_rate = c.u16(what)?;
        let [reserved, constant] = read_fields(
            c.bytes(U8_LEN, what)?,
            [FRAME_RATE_RESERVED_BITS, CONSTANT_FRAME_RATE_BITS],
            what,
        )?;
        Some(OperatingPointFrameRate {
            avg_frame_rate,
            reserved: narrow8(reserved)?,
            constant_frame_rate: narrow8(constant)?,
        })
    } else {
        None
    };
    let bit_rate = if bit_rate_flag != 0 {
        Some(OperatingPointBitRate {
            max_bit_rate: c.u32(what)?,
            avg_bit_rate: c.u32(what)?,
        })
    } else {
        None
    };
    Ok(OperatingPoint {
        output_layer_set_idx,
        max_temporal_id,
        layers,
        min_pic_width,
        min_pic_height,
        max_pic_width,
        max_pic_height,
        max_chroma_format: narrow8(chroma)?,
        max_bit_depth_minus8: narrow8(depth)?,
        reserved: narrow8(reserved)?,
        frame_rate,
        bit_rate,
    })
}

fn write_point(buf: &mut [u8], cursor: &mut usize, p: &OperatingPoint) -> Result<()> {
    let what = "operating point";
    put(buf, cursor, &p.output_layer_set_idx.to_be_bytes());
    put(buf, cursor, &[p.max_temporal_id]);
    put(buf, cursor, &[fit_u8(p.layers.len(), "layer_count")?]);
    for l in &p.layers {
        put(buf, cursor, &[l.ptl_idx]);
        let mut byte = [0u8; U8_LEN];
        write_fields(
            &mut byte,
            &[
                (u64::from(l.layer_id), LAYER_ID_BITS),
                (u64::from(l.is_output_layer), FLAG_BITS),
                (u64::from(l.is_alternate_output_layer), FLAG_BITS),
            ],
            what,
        )?;
        put(buf, cursor, &byte);
    }
    for v in [
        p.min_pic_width,
        p.min_pic_height,
        p.max_pic_width,
        p.max_pic_height,
    ] {
        put(buf, cursor, &v.to_be_bytes());
    }
    let mut flags = [0u8; U8_LEN];
    write_fields(
        &mut flags,
        &[
            (u64::from(p.max_chroma_format), CHROMA_BITS),
            (u64::from(p.max_bit_depth_minus8), BIT_DEPTH_BITS),
            (u64::from(p.reserved), FLAG_BITS),
            (u64::from(p.frame_rate.is_some()), FLAG_BITS),
            (u64::from(p.bit_rate.is_some()), FLAG_BITS),
        ],
        what,
    )?;
    put(buf, cursor, &flags);
    if let Some(f) = &p.frame_rate {
        put(buf, cursor, &f.avg_frame_rate.to_be_bytes());
        let mut byte = [0u8; U8_LEN];
        write_fields(
            &mut byte,
            &[
                (u64::from(f.reserved), FRAME_RATE_RESERVED_BITS),
                (u64::from(f.constant_frame_rate), CONSTANT_FRAME_RATE_BITS),
            ],
            what,
        )?;
        put(buf, cursor, &byte);
    }
    if let Some(b) = &p.bit_rate {
        put(buf, cursor, &b.max_bit_rate.to_be_bytes());
        put(buf, cursor, &b.avg_bit_rate.to_be_bytes());
    }
    Ok(())
}

impl<'a> Parse<'a> for OperatingPointsRecord {
    type Error = Error;

    fn parse(bytes: &'a [u8]) -> Result<Self> {
        let mut c = Reader::new(bytes);
        let record = Self::read(&mut c)?;
        if c.remaining() != 0 {
            return Err(Error::InvalidInput("OperatingPointsRecord trailing bytes"));
        }
        Ok(record)
    }
}

impl Serialize for OperatingPointsRecord {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        self.len()
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        need_out(buf, self.len(), "OperatingPointsRecord")?;
        let mut cursor = 0;
        self.write(buf, &mut cursor)?;
        Ok(cursor)
    }
}

/// `oinf`, the operating points information item property (ISO/IEC
/// 23008-12:2025 6.5.20): a full box holding one record.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct OperatingPointsInformationProperty {
    version: u8,
    flags: u32,
    record: OperatingPointsRecord,
    trailing: Vec<u8>,
}

impl OperatingPointsInformationProperty {
    /// Build a version-0 property.
    #[must_use]
    pub fn new(record: OperatingPointsRecord) -> Self {
        Self {
            version: 0,
            flags: 0,
            record,
            trailing: Vec::new(),
        }
    }

    /// `op_info`.
    #[must_use]
    pub const fn record(&self) -> &OperatingPointsRecord {
        &self.record
    }

    /// Bytes after the record, as read.
    #[must_use]
    pub fn trailing(&self) -> &[u8] {
        &self.trailing
    }
}

impl<'a> Parse<'a> for OperatingPointsInformationProperty {
    type Error = Error;

    fn parse(bytes: &'a [u8]) -> Result<Self> {
        let (version, flags, body) = full_box_body(bytes, &OINF, "oinf")?;
        let mut c = Reader::new(body);
        let record = OperatingPointsRecord::read(&mut c)?;
        Ok(Self {
            version,
            flags,
            record,
            trailing: c.rest().to_vec(),
        })
    }
}

impl Serialize for OperatingPointsInformationProperty {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        box_len(BOX_HEADER_MIN_SIZE + FULLBOX_EXTRA_SIZE + self.record.len() + self.trailing.len())
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let need = self.serialized_len();
        need_out(buf, need, "OperatingPointsInformationProperty")?;
        let mut cursor = write_full_box_header(buf, &OINF, need, self.version, self.flags, false)?;
        self.record.write(buf, &mut cursor)?;
        put(buf, &mut cursor, &self.trailing);
        Ok(cursor)
    }
}
