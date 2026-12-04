//! HEVC decoder configuration record (`hvcC`) — ISO/IEC 14496-15:2017 §8.3.3.
//!
//! The `HEVCDecoderConfigurationRecord` carries the VPS/SPS/PPS/SEI NAL unit arrays
//! for H.265/HEVC video.
//!
//! # Wire layout (§8.3.3 p70–72)
//!
//! ```text
//! aligned(8) class HEVCDecoderConfigurationRecord {
//!   unsigned int(8)  configurationVersion = 1;
//!   unsigned int(2)  general_profile_space;
//!   unsigned int(1)  general_tier_flag;
//!   unsigned int(5)  general_profile_idc;
//!   unsigned int(32) general_profile_compatibility_flags;
//!   unsigned int(48) general_constraint_indicator_flags;
//!   unsigned int(8)  general_level_idc;
//!   bit(4) reserved; unsigned int(12) min_spatial_segmentation_idc;
//!   bit(6) reserved; unsigned int(2)  parallelismType;
//!   bit(6) reserved; unsigned int(2)  chroma_format_idc;
//!   bit(5) reserved; unsigned int(3)  bit_depth_luma_minus8;
//!   bit(5) reserved; unsigned int(3)  bit_depth_chroma_minus8;
//!   unsigned int(16) avgFrameRate;
//!   unsigned int(2)  constantFrameRate;
//!   unsigned int(3)  numTemporalLayers;
//!   unsigned int(1)  temporalIdNested;
//!   unsigned int(2)  lengthSizeMinusOne;
//!   unsigned int(8)  numOfArrays;
//!   for (j=0; j<numOfArrays; j++) {
//!     unsigned int(1)  array_completeness;
//!     bit(1) reserved=0;
//!     unsigned int(6)  NAL_unit_type;
//!     unsigned int(16) numNalus;
//!     for (i=0; i<numNalus; i++) { unsigned int(16) nalUnitLength; bit(8*len) nalUnit; }
//!   }
//! }
//! ```

use crate::box_support::bounded_entry_count;
use crate::error::{Error, Result};
use crate::nalu_types::{HevcNalArray, HevcNalUnit, VALID_LENGTH_SIZES};
use alloc::boxed::Box;
use alloc::vec::Vec;
use broadcast_core::error::InvalidValue;
use broadcast_core::len::{fit_mask, need_out};
use broadcast_core::reserved::ReservedOnes;
use broadcast_core::wire::Reader;
use broadcast_core::{Parse, Serialize};
use core::fmt;

// ---------------------------------------------------------------------------
// HEVCDecoderConfigurationRecord
// ---------------------------------------------------------------------------

/// `HEVCDecoderConfigurationRecord` — H.265/HEVC decoder config (ISO/IEC 14496-15:2017 §8.3.3).
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct HEVCDecoderConfigurationRecord {
    /// `configurationVersion` — shall be 1.
    pub configuration_version: u8,
    /// `general_profile_space` (2 bits).
    pub general_profile_space: u8,
    /// `general_tier_flag` (1 bit).
    pub general_tier_flag: bool,
    /// `general_profile_idc` (5 bits).
    pub general_profile_idc: u8,
    /// `general_profile_compatibility_flags` (32 bits).
    pub general_profile_compatibility_flags: u32,
    /// `general_constraint_indicator_flags` (48 bits).
    pub general_constraint_indicator_flags: u64,
    /// `general_level_idc` (8 bits).
    pub general_level_idc: u8,
    /// `min_spatial_segmentation_idc` (12 bits).
    pub min_spatial_segmentation_idc: u16,
    /// `parallelismType` (2 bits): 0=mixed/unknown, 1=slice, 2=tile, 3=entropy-sync.
    pub parallelism_type: u8,
    /// `chroma_format_idc` (2 bits).
    pub chroma_format_idc: u8,
    /// `bit_depth_luma_minus8` (3 bits).
    pub bit_depth_luma_minus8: u8,
    /// `bit_depth_chroma_minus8` (3 bits).
    pub bit_depth_chroma_minus8: u8,
    /// `avgFrameRate` (16 bits), frames per 256 seconds, 0=unspecified.
    pub avg_frame_rate: u16,
    /// `constantFrameRate` (2 bits): 0=not constant, 1=constant.
    pub constant_frame_rate: u8,
    /// `numTemporalLayers` (3 bits).
    pub num_temporal_layers: u8,
    /// `temporalIdNested` (1 bit).
    pub temporal_id_nested: bool,
    /// `lengthSizeMinusOne` ∈ {0,1,3}.
    pub length_size_minus_one: u8,
    /// `numOfArrays` — NAL unit arrays (VPS, SPS, PPS, SEI).
    pub arrays: Vec<HevcNalArray>,
    /// The five reserved runs as read, or the clause's all-ones value for a record built from fields.
    #[doc(hidden)]
    pub reserved: HvcCReserved,
}

impl HEVCDecoderConfigurationRecord {
    /// Arrays whose `NAL_unit_type` is not VPS, SPS, PPS, prefix SEI or suffix
    /// SEI. ISO/IEC 14496-15:2017 §8.3.3.1.1 restricts the arrays to those types
    /// and tells readers to ignore the others, so [`Parse`] keeps them (the
    /// record round-trips byte for byte) and this is how a caller, or a
    /// conformance checker, finds them.
    pub fn unpermitted_arrays(&self) -> impl Iterator<Item = &HevcNalArray> {
        self.arrays
            .iter()
            .filter(|a| !a.has_permitted_nal_unit_type())
    }

    /// The five reserved runs as read.
    #[must_use]
    pub const fn reserved(&self) -> &HvcCReserved {
        &self.reserved
    }
}

/// Smallest encoded NAL array: `array_completeness`/`NAL_unit_type` byte plus
/// the 16-bit `numNalus` (ISO/IEC 14496-15:2017 §8.3.3.1.2).
const ARRAY_MIN_LEN: usize = 3;
/// Smallest encoded NAL unit entry: its 16-bit `nalUnitLength`.
const NALU_MIN_LEN: usize = 2;

/// The fixed record fields before `numOfArrays` (ISO/IEC 14496-15:2017 §8.3.3.1.1).
const RECORD_FIXED_HEADER_LEN: usize = 23;
/// `general_constraint_indicator_flags` is a 48-bit field.
const CONSTRAINT_FLAGS_LEN: usize = 6;

/// Bit layout of the `general_profile_space`/tier/`profile_idc` byte.
const PROFILE_SPACE_SHIFT: u32 = 6;
const PROFILE_SPACE_MASK: u8 = 0x03;
const TIER_FLAG_SHIFT: u32 = 5;
const TIER_FLAG_MASK: u8 = 0x01;
const TIER_FLAG_BIT: u8 = 0x20;
const PROFILE_IDC_MASK: u8 = 0x1F;
/// Bit layout of the `min_spatial_segmentation_idc` word.
const MIN_SPATIAL_SEGMENTATION_SHIFT: u32 = 12;
const MIN_SPATIAL_SEGMENTATION_RESERVED_MASK: u16 = 0x0F;
const MIN_SPATIAL_SEGMENTATION_MASK: u16 = 0x0FFF;
/// Bit layout of the `parallelismType` byte.
const PARALLELISM_SHIFT: u32 = 2;
const PARALLELISM_RESERVED_MASK: u8 = 0x3F;
const PARALLELISM_MASK: u8 = 0x03;
/// Bit layout of the `chroma_format_idc` byte.
const CHROMA_FORMAT_SHIFT: u32 = 2;
const CHROMA_FORMAT_RESERVED_MASK: u8 = 0x3F;
const CHROMA_FORMAT_MASK: u8 = 0x03;
/// Bit layout of the `bit_depth_*_minus8` bytes.
const BIT_DEPTH_SHIFT: u32 = 3;
const BIT_DEPTH_RESERVED_MASK: u8 = 0x1F;
const BIT_DEPTH_MASK: u8 = 0x07;
/// Bit layout of the `constantFrameRate`/temporal/length-size byte.
const CONSTANT_FRAME_RATE_SHIFT: u32 = 6;
const CONSTANT_FRAME_RATE_MASK: u8 = 0x03;
const NUM_TEMPORAL_LAYERS_SHIFT: u32 = 3;
const NUM_TEMPORAL_LAYERS_MASK: u8 = 0x07;
const TEMPORAL_ID_NESTED_SHIFT: u32 = 2;
const TEMPORAL_ID_NESTED_MASK: u8 = 0x01;
const TEMPORAL_ID_NESTED_BIT: u8 = 0x04;
const LENGTH_SIZE_MASK: u8 = 0x03;
/// Bit layout of a NAL array header byte.
const ARRAY_COMPLETENESS_SHIFT: u32 = 7;
const ARRAY_COMPLETENESS_BIT: u8 = 0x80;
/// The spec-reserved bit after `array_completeness`; libheif sets it.
const ARRAY_RESERVED_BIT: u8 = 0x40;
const ARRAY_RESERVED_SHIFT: u32 = 6;
const ARRAY_RESERVED_MASK: u8 = 0x01;
const NAL_UNIT_TYPE_MASK: u8 = 0x3F;

/// Read `count` NAL unit arrays (`array_completeness`, reserved, `NAL_unit_type`,
/// `numNalus`, then each `nalUnitLength`-prefixed unit) — the loop the HEVC
/// (§8.3.3.1.2) and L-HEVC (§9.4.3) records share.
pub(crate) fn parse_nal_arrays(cursor: &mut Reader<'_>, count: usize) -> Result<Vec<HevcNalArray>> {
    // The counts are untrusted wire data: pre-allocate no more than the
    // remaining body could hold (audit r04-O4).
    let mut arrays = Vec::with_capacity(bounded_entry_count(
        cursor.remaining(),
        ARRAY_MIN_LEN,
        count,
    ));
    for _ in 0..count {
        let b_arr = cursor.u8("NAL array header")?;
        let array_completeness = (b_arr >> ARRAY_COMPLETENESS_SHIFT) != 0;
        let reserved = (b_arr >> ARRAY_RESERVED_SHIFT) & ARRAY_RESERVED_MASK != 0;
        let nal_unit_type = b_arr & NAL_UNIT_TYPE_MASK;
        let num_nalus = cursor.u16("numNalus")? as usize;
        let mut nalus = Vec::with_capacity(bounded_entry_count(
            cursor.remaining(),
            NALU_MIN_LEN,
            num_nalus,
        ));
        for _ in 0..num_nalus {
            let nal_unit_len = cursor.u16("nalUnitLength")? as usize;
            nalus.push(HevcNalUnit::new(
                cursor.bytes(nal_unit_len, "HEVC nalUnit")?.to_vec(),
            ));
        }
        arrays.push(HevcNalArray {
            array_completeness,
            reserved,
            nal_unit_type,
            nalus,
        });
    }
    Ok(arrays)
}

/// Encoded size of `arrays` as [`parse_nal_arrays`] reads them.
pub(crate) fn nal_arrays_len(arrays: &[HevcNalArray]) -> usize {
    arrays
        .iter()
        .map(|a| {
            ARRAY_MIN_LEN
                + a.nalus
                    .iter()
                    .map(|n| NALU_MIN_LEN + n.get().len())
                    .sum::<usize>()
        })
        .sum::<usize>()
}

/// Write `arrays` at `cursor`, the inverse of [`parse_nal_arrays`]. The caller
/// has checked the buffer against [`nal_arrays_len`].
pub(crate) fn write_nal_arrays(
    buf: &mut [u8],
    cursor: &mut usize,
    arrays: &[HevcNalArray],
) -> Result<()> {
    need_out(buf, *cursor + nal_arrays_len(arrays), "write_nal_arrays")?;
    for arr in arrays {
        buf[*cursor] = (if arr.array_completeness {
            ARRAY_COMPLETENESS_BIT
        } else {
            0
        }) | (if arr.reserved { ARRAY_RESERVED_BIT } else { 0 })
            | fit_mask(arr.nal_unit_type, NAL_UNIT_TYPE_MASK, "NAL_unit_type")?;
        *cursor += 1;
        let num = broadcast_core::len::fit_u16(arr.nalus.len(), "numNalus")?;
        buf[*cursor..*cursor + core::mem::size_of::<u16>()].copy_from_slice(&num.to_be_bytes());
        *cursor += core::mem::size_of::<u16>();
        for nalu in &arr.nalus {
            let len = broadcast_core::len::fit_u16(nalu.get().len(), "nalUnitLength")?;
            buf[*cursor..*cursor + core::mem::size_of::<u16>()].copy_from_slice(&len.to_be_bytes());
            *cursor += core::mem::size_of::<u16>();
            buf[*cursor..*cursor + nalu.get().len()].copy_from_slice(nalu.get());
            *cursor += nalu.get().len();
        }
    }
    Ok(())
}

fn check_length_size(length_size_minus_one: u8) -> Result<()> {
    if VALID_LENGTH_SIZES.contains(&length_size_minus_one) {
        Ok(())
    } else {
        Err(Error::InvalidValue(InvalidValue::new(
            "lengthSizeMinusOne",
            u64::from(length_size_minus_one),
            "must be 0, 1, or 3 (value 2 is invalid per ISO/IEC 14496-15:2017 §8.3.3.1.3)",
        )))
    }
}

impl<'a> Parse<'a> for HEVCDecoderConfigurationRecord {
    type Error = Error;

    fn parse(bytes: &'a [u8]) -> Result<Self> {
        Ok(Self::parse_prefix(bytes)?.0)
    }
}

impl HEVCDecoderConfigurationRecord {
    pub(crate) fn parse_prefix(bytes: &[u8]) -> Result<(Self, usize)> {
        let mut cursor = Reader::new(bytes);

        // configurationVersion (8)
        let configuration_version = cursor.u8("HEVC configurationVersion")?;

        // general_profile_space(2) + general_tier_flag(1) + general_profile_idc(5)
        let b1 = cursor.u8("general_profile_space/tier/idc")?;
        let general_profile_space = (b1 >> PROFILE_SPACE_SHIFT) & PROFILE_SPACE_MASK;
        let general_tier_flag = ((b1 >> TIER_FLAG_SHIFT) & TIER_FLAG_MASK) != 0;
        let general_profile_idc = b1 & PROFILE_IDC_MASK;

        // general_profile_compatibility_flags (32)
        let general_profile_compatibility_flags =
            cursor.u32("general_profile_compatibility_flags")?;

        // general_constraint_indicator_flags (48)
        let general_constraint_indicator_flags =
            cursor.u48("general_constraint_indicator_flags")?;

        // general_level_idc (8)
        let general_level_idc = cursor.u8("general_level_idc")?;

        // reserved(4) + min_spatial_segmentation_idc(12)
        let msid_bytes = cursor.u16("min_spatial_segmentation_idc")?;
        let reserved_msid =
            (msid_bytes >> MIN_SPATIAL_SEGMENTATION_SHIFT) & MIN_SPATIAL_SEGMENTATION_RESERVED_MASK;
        let min_spatial_segmentation_idc = msid_bytes & MIN_SPATIAL_SEGMENTATION_MASK;

        // reserved(6) + parallelismType(2)
        let b_pt = cursor.u8("parallelismType")?;
        let reserved_pt = (b_pt >> PARALLELISM_SHIFT) & PARALLELISM_RESERVED_MASK;
        let parallelism_type = b_pt & PARALLELISM_MASK;

        // reserved(6) + chroma_format_idc(2)
        let b_cf = cursor.u8("chroma_format_idc")?;
        let reserved_cf = (b_cf >> CHROMA_FORMAT_SHIFT) & CHROMA_FORMAT_RESERVED_MASK;
        let chroma_format_idc = b_cf & CHROMA_FORMAT_MASK;

        // reserved(5) + bit_depth_luma_minus8(3)
        let b_bdl = cursor.u8("bit_depth_luma_minus8")?;
        let reserved_bdl = (b_bdl >> BIT_DEPTH_SHIFT) & BIT_DEPTH_RESERVED_MASK;
        let bit_depth_luma_minus8 = b_bdl & BIT_DEPTH_MASK;

        // reserved(5) + bit_depth_chroma_minus8(3)
        let b_bdc = cursor.u8("bit_depth_chroma_minus8")?;
        let reserved_bdc = (b_bdc >> BIT_DEPTH_SHIFT) & BIT_DEPTH_RESERVED_MASK;
        let bit_depth_chroma_minus8 = b_bdc & BIT_DEPTH_MASK;

        // avgFrameRate (16)
        let avg_frame_rate = cursor.u16("avgFrameRate")?;

        // constantFrameRate(2) + numTemporalLayers(3) + temporalIdNested(1) + lengthSizeMinusOne(2)
        let b_cfr = cursor.u8("constantFrameRate/temporal")?;
        let constant_frame_rate = (b_cfr >> CONSTANT_FRAME_RATE_SHIFT) & CONSTANT_FRAME_RATE_MASK;
        let num_temporal_layers = (b_cfr >> NUM_TEMPORAL_LAYERS_SHIFT) & NUM_TEMPORAL_LAYERS_MASK;
        let temporal_id_nested =
            ((b_cfr >> TEMPORAL_ID_NESTED_SHIFT) & TEMPORAL_ID_NESTED_MASK) != 0;
        let length_size_minus_one = b_cfr & LENGTH_SIZE_MASK;
        check_length_size(length_size_minus_one)?;

        // numOfArrays (8)
        let num_arrays = cursor.u8("numOfArrays")? as usize;

        let arrays = parse_nal_arrays(&mut cursor, num_arrays)?;

        let reserved = HvcCReserved::new(
            ReservedOnes::from_bits(u64::from(reserved_msid)),
            ReservedOnes::from_bits(u64::from(reserved_pt)),
            ReservedOnes::from_bits(u64::from(reserved_cf)),
            ReservedOnes::from_bits(u64::from(reserved_bdl)),
            ReservedOnes::from_bits(u64::from(reserved_bdc)),
        );
        let record = Self {
            configuration_version,
            general_profile_space,
            general_tier_flag,
            general_profile_idc,
            general_profile_compatibility_flags,
            general_constraint_indicator_flags,
            general_level_idc,
            min_spatial_segmentation_idc,
            parallelism_type,
            chroma_format_idc,
            bit_depth_luma_minus8,
            bit_depth_chroma_minus8,
            avg_frame_rate,
            constant_frame_rate,
            num_temporal_layers,
            temporal_id_nested,
            length_size_minus_one,
            arrays,
            reserved,
        };
        Ok((record, cursor.position()))
    }

    pub(crate) fn serialize_body(&self, buf: &mut [u8]) -> Result<usize> {
        let need = self.serialized_len();
        need_out(buf, need, "HEVCDecoderConfigurationRecord")?;

        check_length_size(self.length_size_minus_one)?;
        let mut cursor = 0usize;

        // configurationVersion
        buf[cursor] = self.configuration_version;
        cursor += 1;

        // general_profile_space(2) + general_tier_flag(1) + general_profile_idc(5)
        buf[cursor] = (fit_mask(
            self.general_profile_space,
            PROFILE_SPACE_MASK,
            "general_profile_space",
        )? << PROFILE_SPACE_SHIFT)
            | (if self.general_tier_flag {
                TIER_FLAG_BIT
            } else {
                0
            })
            | fit_mask(
                self.general_profile_idc,
                PROFILE_IDC_MASK,
                "general_profile_idc",
            )?;
        cursor += 1;

        // general_profile_compatibility_flags (32)
        buf[cursor..cursor + core::mem::size_of::<u32>()]
            .copy_from_slice(&self.general_profile_compatibility_flags.to_be_bytes());
        cursor += core::mem::size_of::<u32>();

        // general_constraint_indicator_flags (48) — u64 stored as 6 bytes big-endian
        let ciflags = self.general_constraint_indicator_flags.to_be_bytes();
        buf[cursor..cursor + CONSTRAINT_FLAGS_LEN]
            .copy_from_slice(&ciflags[core::mem::size_of::<u64>() - CONSTRAINT_FLAGS_LEN..]);
        cursor += CONSTRAINT_FLAGS_LEN;

        // general_level_idc
        buf[cursor] = self.general_level_idc;
        cursor += 1;

        // reserved(4)=1s + min_spatial_segmentation_idc(12)
        let msid = ((self.reserved.min_spatial_segmentation().get() as u16)
            << MIN_SPATIAL_SEGMENTATION_SHIFT)
            | fit_mask(
                self.min_spatial_segmentation_idc,
                MIN_SPATIAL_SEGMENTATION_MASK,
                "min_spatial_segmentation_idc",
            )?;
        buf[cursor..cursor + core::mem::size_of::<u16>()].copy_from_slice(&msid.to_be_bytes());
        cursor += core::mem::size_of::<u16>();

        // reserved(6)=1s + parallelismType(2)
        buf[cursor] = ((self.reserved.parallelism().get() as u8) << PARALLELISM_SHIFT)
            | fit_mask(self.parallelism_type, PARALLELISM_MASK, "parallelismType")?;
        cursor += 1;

        // reserved(6)=1s + chroma_format_idc(2)
        buf[cursor] = ((self.reserved.chroma_format().get() as u8) << CHROMA_FORMAT_SHIFT)
            | fit_mask(
                self.chroma_format_idc,
                CHROMA_FORMAT_MASK,
                "chroma_format_idc",
            )?;
        cursor += 1;

        // reserved(5)=1s + bit_depth_luma_minus8(3)
        buf[cursor] = ((self.reserved.bit_depth_luma().get() as u8) << BIT_DEPTH_SHIFT)
            | fit_mask(
                self.bit_depth_luma_minus8,
                BIT_DEPTH_MASK,
                "bit_depth_luma_minus8",
            )?;
        cursor += 1;

        // reserved(5)=1s + bit_depth_chroma_minus8(3)
        buf[cursor] = ((self.reserved.bit_depth_chroma().get() as u8) << BIT_DEPTH_SHIFT)
            | fit_mask(
                self.bit_depth_chroma_minus8,
                BIT_DEPTH_MASK,
                "bit_depth_chroma_minus8",
            )?;
        cursor += 1;

        // avgFrameRate (16)
        buf[cursor..cursor + core::mem::size_of::<u16>()]
            .copy_from_slice(&self.avg_frame_rate.to_be_bytes());
        cursor += core::mem::size_of::<u16>();

        // constantFrameRate(2) + numTemporalLayers(3) + temporalIdNested(1) + lengthSizeMinusOne(2)
        buf[cursor] = (fit_mask(
            self.constant_frame_rate,
            CONSTANT_FRAME_RATE_MASK,
            "constantFrameRate",
        )? << CONSTANT_FRAME_RATE_SHIFT)
            | (fit_mask(
                self.num_temporal_layers,
                NUM_TEMPORAL_LAYERS_MASK,
                "numTemporalLayers",
            )? << NUM_TEMPORAL_LAYERS_SHIFT)
            | (if self.temporal_id_nested {
                TEMPORAL_ID_NESTED_BIT
            } else {
                0
            })
            | fit_mask(
                self.length_size_minus_one,
                LENGTH_SIZE_MASK,
                "lengthSizeMinusOne",
            )?;
        cursor += 1;

        // numOfArrays
        buf[cursor] = broadcast_core::len::fit_u8(self.arrays.len(), "numOfArrays")?;
        cursor += 1;

        write_nal_arrays(buf, &mut cursor, &self.arrays)?;

        Ok(cursor)
    }
}

impl Serialize for HEVCDecoderConfigurationRecord {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        RECORD_FIXED_HEADER_LEN + nal_arrays_len(&self.arrays)
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        self.serialize_body(buf)
    }
}

impl fmt::Display for HEVCDecoderConfigurationRecord {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "HEVC(tier={}, profile_idc={}, level={}, lenSize={}, arrays={})",
            if self.general_tier_flag {
                "high"
            } else {
                "main"
            },
            self.general_profile_idc,
            self.general_level_idc,
            self.length_size_minus_one + 1,
            self.arrays.len(),
        )
    }
}

// ---------------------------------------------------------------------------
// HEVCConfigurationBox — wraps the record inside a Box('hvcC')
// ---------------------------------------------------------------------------

/// Configuration box for HEVC — wraps `HEVCDecoderConfigurationRecord` in a `Box('hvcC')`.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct HEVCConfigurationBox {
    /// The decoder configuration record.
    pub config: HEVCDecoderConfigurationRecord,
    #[cfg_attr(feature = "serde", serde(skip))]
    trailing: Box<[u8]>,
}

/// The five `reserved` runs of an `hvcC` record (ISO/IEC 14496-15:2017
/// §8.3.3.1.2), carried as read so a record whose writer left them zero is
/// written back unchanged. A built record uses the specification's value, all
/// ones.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct HvcCReserved {
    min_spatial_segmentation: u8,
    parallelism: u8,
    chroma_format: u8,
    bit_depth_luma: u8,
    bit_depth_chroma: u8,
}

impl Default for HvcCReserved {
    fn default() -> Self {
        Self::new(
            ReservedOnes::FILL,
            ReservedOnes::FILL,
            ReservedOnes::FILL,
            ReservedOnes::FILL,
            ReservedOnes::FILL,
        )
    }
}

impl HvcCReserved {
    /// Build from the five runs, in the order the record states them.
    #[must_use]
    pub const fn new(
        min_spatial_segmentation: ReservedOnes<4>,
        parallelism: ReservedOnes<6>,
        chroma_format: ReservedOnes<6>,
        bit_depth_luma: ReservedOnes<5>,
        bit_depth_chroma: ReservedOnes<5>,
    ) -> Self {
        Self {
            min_spatial_segmentation: min_spatial_segmentation.get() as u8,
            parallelism: parallelism.get() as u8,
            chroma_format: chroma_format.get() as u8,
            bit_depth_luma: bit_depth_luma.get() as u8,
            bit_depth_chroma: bit_depth_chroma.get() as u8,
        }
    }

    /// The 4 reserved bits above `min_spatial_segmentation_idc`.
    #[must_use]
    pub const fn min_spatial_segmentation(&self) -> ReservedOnes<4> {
        ReservedOnes::from_bits(self.min_spatial_segmentation as u64)
    }

    /// The 6 reserved bits above `parallelismType`.
    #[must_use]
    pub const fn parallelism(&self) -> ReservedOnes<6> {
        ReservedOnes::from_bits(self.parallelism as u64)
    }

    /// The 6 reserved bits above `chroma_format_idc`.
    #[must_use]
    pub const fn chroma_format(&self) -> ReservedOnes<6> {
        ReservedOnes::from_bits(self.chroma_format as u64)
    }

    /// The 5 reserved bits above `bit_depth_luma_minus8`.
    #[must_use]
    pub const fn bit_depth_luma(&self) -> ReservedOnes<5> {
        ReservedOnes::from_bits(self.bit_depth_luma as u64)
    }

    /// The 5 reserved bits above `bit_depth_chroma_minus8`.
    #[must_use]
    pub const fn bit_depth_chroma(&self) -> ReservedOnes<5> {
        ReservedOnes::from_bits(self.bit_depth_chroma as u64)
    }

    /// Whether every run holds the all-ones value the clause fixes.
    #[must_use]
    pub fn is_conformant(&self) -> bool {
        *self == Self::default()
    }
}

impl HEVCConfigurationBox {
    /// Parse an hvcC box from its body bytes (after the box header).
    pub fn parse_body(body: &[u8]) -> Result<Self> {
        let (config, consumed) = HEVCDecoderConfigurationRecord::parse_prefix(body)?;
        Ok(Self {
            config,
            trailing: body[consumed..].into(),
        })
    }

    /// The reserved bits of the wrapped record as read.
    #[must_use]
    pub const fn reserved(&self) -> &HvcCReserved {
        self.config.reserved()
    }

    /// Create from a pre-parsed record, with the reserved bits the clause fixes.
    pub fn new(config: HEVCDecoderConfigurationRecord) -> Self {
        Self {
            config,
            trailing: Box::default(),
        }
    }

    /// The bytes after the last NAL unit array, kept so a record a writer padded
    /// is written back unchanged.
    #[must_use]
    pub fn trailing(&self) -> &[u8] {
        &self.trailing
    }
}

impl Serialize for HEVCConfigurationBox {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        crate::box_types::box_len(
            crate::box_types::BOX_HEADER_MIN_SIZE
                + self.config.serialized_len()
                + self.trailing.len(),
        )
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let need = self.serialized_len();
        need_out(buf, need, "HEVCConfigurationBox")?;
        let mut cursor = 0usize;
        cursor += crate::box_types::write_box_header(buf, b"hvcC", need)?;
        cursor += self.config.serialize_body(&mut buf[cursor..])?;
        buf[cursor..cursor + self.trailing.len()].copy_from_slice(&self.trailing);
        cursor += self.trailing.len();
        Ok(cursor)
    }
}

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use broadcast_core::error::InvalidValue;

    use super::*;
    use alloc::vec;
    use broadcast_core::{Parse, Serialize};

    fn make_minimal_hvcc_body() -> Vec<u8> {
        let mut body = Vec::new();

        // configurationVersion = 1
        body.push(0x01);
        // profile_space=0, tier_flag=0(main), profile_idc=1(main)
        body.push(0x01);
        // profile_compatibility_flags = 0
        body.extend_from_slice(&[0u8; 4]);
        // constraint_indicator_flags = 0 (48 bits)
        body.extend_from_slice(&[0u8; 6]);
        // level_idc = 93 (3.1 equivalent)
        body.push(93);
        // reserved(4)=1s + min_spatial_segmentation_idc=0
        body.extend_from_slice(&[0xF0, 0x00]);
        // reserved(6)=1s + parallelism=0
        body.push(0xFC);
        // reserved(6)=1s + chroma_format=1 (420)
        body.push(0xFD);
        // reserved(5)=1s + bit_depth_luma=0 (8 bit)
        body.push(0xF8);
        // reserved(5)=1s + bit_depth_chroma=0 (8 bit)
        body.push(0xF8);
        // avgFrameRate = 0 (unspecified)
        body.extend_from_slice(&[0u8; 2]);
        // constFrate=0 + numTempLayers=1 + temporalIdNested=0 + lenSize=3
        body.push(0x03);
        // numOfArrays = 1
        body.push(0x01);
        // Array: array_completeness=1, reserved=0, type=32(VPS)
        body.push(0x80 | 32);
        // numNalus = 1
        body.extend_from_slice(&[0x00, 0x01]);
        // NAL unit: length=5, data
        let vps = b"\x40\x01\x0C\x01\xFF";
        body.extend_from_slice(&(vps.len() as u16).to_be_bytes());
        body.extend_from_slice(vps);

        body
    }

    fn serialize_record(record: &HEVCDecoderConfigurationRecord) -> Result<Vec<u8>> {
        let mut out = vec![0u8; record.serialized_len()];
        record.serialize_into(&mut out)?;
        Ok(out)
    }

    #[test]
    fn serialize_refuses_a_field_wider_than_its_bits() {
        let base = HEVCDecoderConfigurationRecord::parse(&make_minimal_hvcc_body()).unwrap();
        type Mutate = fn(&mut HEVCDecoderConfigurationRecord);
        let cases: [(&str, Mutate); 9] = [
            ("general_profile_space", |r| r.general_profile_space = 4),
            ("general_profile_idc", |r| r.general_profile_idc = 32),
            ("min_spatial_segmentation_idc", |r| {
                r.min_spatial_segmentation_idc = 0x1000
            }),
            ("parallelismType", |r| r.parallelism_type = 4),
            ("chroma_format_idc", |r| r.chroma_format_idc = 5),
            ("bit_depth_luma_minus8", |r| r.bit_depth_luma_minus8 = 8),
            ("bit_depth_chroma_minus8", |r| r.bit_depth_chroma_minus8 = 8),
            ("numTemporalLayers", |r| r.num_temporal_layers = 9),
            ("constantFrameRate", |r| r.constant_frame_rate = 4),
        ];
        for (name, mutate) in cases {
            let mut record = base.clone();
            mutate(&mut record);
            match serialize_record(&record) {
                Err(Error::FieldOverflow(e)) => assert_eq!(e.field, name),
                other => panic!("{name}: {other:?}"),
            }
        }
        let mut record = base.clone();
        record.arrays[0].nal_unit_type = 0x40;
        assert!(matches!(
            serialize_record(&record),
            Err(Error::FieldOverflow(_))
        ));
    }

    #[test]
    fn serialize_refuses_a_length_size_parse_refuses() {
        let base = HEVCDecoderConfigurationRecord::parse(&make_minimal_hvcc_body()).unwrap();
        for bad in [2u8, 4, 7] {
            let mut record = base.clone();
            record.length_size_minus_one = bad;
            assert!(serialize_record(&record).is_err(), "{bad}");
        }
        for good in [0u8, 1, 3] {
            let mut record = base.clone();
            record.length_size_minus_one = good;
            let bytes = serialize_record(&record).unwrap();
            assert_eq!(
                HEVCDecoderConfigurationRecord::parse(&bytes).unwrap(),
                record
            );
        }
    }

    #[test]
    fn box_keeps_the_bytes_after_the_last_array() {
        let mut body = make_minimal_hvcc_body();
        body.extend_from_slice(&[0xDE, 0xAD]);
        let parsed = HEVCConfigurationBox::parse_body(&body).unwrap();
        assert_eq!(parsed.trailing(), &[0xDE, 0xAD]);
        let mut out = vec![0u8; parsed.serialized_len()];
        let n = parsed.serialize_into(&mut out).unwrap();
        assert_eq!(&out[crate::box_types::BOX_HEADER_MIN_SIZE..n], &body[..]);
    }

    #[test]
    fn record_keeps_reserved_bits_when_written_zero() {
        let mut body = make_minimal_hvcc_body();
        for at in [13, 15, 16, 17, 18] {
            body[at] &= 0x0F;
        }
        let record = HEVCDecoderConfigurationRecord::parse(&body).unwrap();
        assert!(!record.reserved().is_conformant());
        assert_eq!(serialize_record(&record).unwrap(), body);
    }

    #[test]
    fn test_hevc_config_minimal() {
        let body = make_minimal_hvcc_body();
        let record = HEVCDecoderConfigurationRecord::parse(&body).unwrap();

        assert_eq!(record.configuration_version, 1);
        assert_eq!(record.general_profile_space, 0);
        assert!(!record.general_tier_flag);
        assert_eq!(record.general_profile_idc, 1);
        assert_eq!(record.general_level_idc, 93);
        assert_eq!(record.min_spatial_segmentation_idc, 0);
        assert_eq!(record.parallelism_type, 0);
        assert_eq!(record.chroma_format_idc, 1);
        assert_eq!(record.bit_depth_luma_minus8, 0);
        assert_eq!(record.bit_depth_chroma_minus8, 0);
        assert_eq!(record.avg_frame_rate, 0);
        assert_eq!(record.constant_frame_rate, 0);
        assert_eq!(record.num_temporal_layers, 0);
        assert!(!record.temporal_id_nested);
        assert_eq!(record.length_size_minus_one, 3);
        assert_eq!(record.arrays.len(), 1);
        assert!(record.arrays[0].array_completeness);
        assert_eq!(record.arrays[0].nal_unit_type, 32);
        assert_eq!(record.arrays[0].nalus.len(), 1);
        assert_eq!(record.arrays[0].nalus[0].get(), b"\x40\x01\x0C\x01\xFF");
    }

    #[test]
    fn test_hevc_config_round_trip_minimal() {
        let body = make_minimal_hvcc_body();
        let record = HEVCDecoderConfigurationRecord::parse(&body).unwrap();
        let serialized = record.try_to_bytes().unwrap();
        assert_eq!(serialized, body, "hvcC round-trip must be byte-identical");
    }

    #[test]
    fn test_hevc_config_invalid_length_size() {
        let mut body = make_minimal_hvcc_body();
        // The lengthSizeMinusOne is in byte at offset 21 (0-indexed: header 23 bytes before arrays)
        // Actually: 1+1+4+6+1+2+1+1+1+1+2 = 21 then the CFR byte
        body[21] = 0x02 | 0x04; // set lenSize=2 while preserving temporal bits
        let err = HEVCDecoderConfigurationRecord::parse(&body).unwrap_err();
        assert!(matches!(
            err,
            Error::InvalidValue(InvalidValue {
                field: "lengthSizeMinusOne",
                ..
            })
        ));
    }

    #[test]
    fn test_hevc_config_field_mutation() {
        let body = make_minimal_hvcc_body();
        let mut record = HEVCDecoderConfigurationRecord::parse(&body).unwrap();
        record.general_level_idc = 120;
        let serialized = record.try_to_bytes().unwrap();
        // level_idc is at offset 12 (1+1+4+6=12)
        assert_eq!(serialized[12], 120);
    }

    #[test]
    fn test_hevc_config_multiple_arrays() {
        let mut body = make_minimal_hvcc_body();
        // We need to rebuild the body with 3 arrays (VPS, SPS, PPS)
        body.clear();
        body.push(0x01); // configVersion
        body.push(0x01); // profile_space=0, tier=0, profile_idc=1
        body.extend_from_slice(&[0u8; 4]); // compat flags
        body.extend_from_slice(&[0u8; 6]); // constraint flags
        body.push(93); // level
        body.extend_from_slice(&[0xF0, 0x00]); // reserved+spatial
        body.push(0xFC); // reserved+parallelism
        body.push(0xFC); // reserved+chroma
        body.push(0xF8); // reserved+luma depth
        body.push(0xF8); // reserved+chroma depth
        body.extend_from_slice(&[0u8; 2]); // avgFrameRate
        body.push(0x0B); // CFR=0, temporal=1, nested=0, lenSize=3
        body.push(0x03); // numOfArrays = 3

        // VPS array (type=32): 1 NAL
        body.push(0x80 | 32);
        body.extend_from_slice(&[0x00, 0x01]);
        let vps = vec![0x40; 4];
        body.extend_from_slice(&(vps.len() as u16).to_be_bytes());
        body.extend_from_slice(&vps);

        // SPS array (type=33): 2 NALs
        body.push(0x80 | 33);
        body.extend_from_slice(&[0x00, 0x02]);
        let sps1 = vec![0x42; 5];
        body.extend_from_slice(&(sps1.len() as u16).to_be_bytes());
        body.extend_from_slice(&sps1);
        let sps2 = vec![0x44; 3];
        body.extend_from_slice(&(sps2.len() as u16).to_be_bytes());
        body.extend_from_slice(&sps2);

        // PPS array (type=34): 0 NALs
        body.push(34);
        body.extend_from_slice(&[0x00, 0x00]);

        let record = HEVCDecoderConfigurationRecord::parse(&body).unwrap();
        assert_eq!(record.arrays.len(), 3);
        assert_eq!(record.arrays[0].nal_unit_type, 32);
        assert_eq!(record.arrays[0].nalus.len(), 1);
        assert_eq!(record.arrays[1].nal_unit_type, 33);
        assert_eq!(record.arrays[1].nalus.len(), 2);
        assert_eq!(record.arrays[2].nal_unit_type, 34);
        assert_eq!(record.arrays[2].nalus.len(), 0);

        let serialized = record.try_to_bytes().unwrap();
        assert_eq!(serialized, body);
    }

    #[test]
    fn test_hevc_config_nested_metadata() {
        let body = make_minimal_hvcc_body();
        let mut record = HEVCDecoderConfigurationRecord::parse(&body).unwrap();
        // Tweak various sub-byte fields
        record.temporal_id_nested = true;
        record.num_temporal_layers = 3;
        record.constant_frame_rate = 1;
        record.parallelism_type = 2;
        record.chroma_format_idc = 2;

        let serialized = record.try_to_bytes().unwrap();
        let re = HEVCDecoderConfigurationRecord::parse(&serialized).unwrap();
        assert!(re.temporal_id_nested);
        assert_eq!(re.num_temporal_layers, 3);
        assert_eq!(re.constant_frame_rate, 1);
        assert_eq!(re.parallelism_type, 2);
        assert_eq!(re.chroma_format_idc, 2);
    }

    fn record_with_arrays(arrays: Vec<HevcNalArray>) -> HEVCDecoderConfigurationRecord {
        let body = make_minimal_hvcc_body();
        let mut record = HEVCDecoderConfigurationRecord::parse(&body).unwrap();
        record.arrays = arrays;
        record
    }

    /// A NAL unit of 65 536 bytes cannot fit the 16-bit `nalUnitLength`
    /// field (#1129): unfixed, `(len as u16)` wraps 65536 to 0, and the
    /// full-length payload is still copied — a misframed record with `Ok`.
    #[test]
    fn oversized_nalu_length_errors() {
        let record = record_with_arrays(vec![HevcNalArray {
            array_completeness: true,
            reserved: false,
            nal_unit_type: 32,
            nalus: vec![HevcNalUnit::new(vec![0xAAu8; 65536])],
        }]);
        let err = record.try_to_bytes().unwrap_err();
        assert!(
            matches!(
                err,
                Error::FieldOverflow(broadcast_core::error::FieldOverflow {
                    field: "nalUnitLength",
                    ..
                })
            ),
            "expected FieldOverflow for nalUnitLength, got {err:?}"
        );
    }

    /// The boundary: exactly 65 535 bytes (u16::MAX) still round-trips.
    #[test]
    fn max_nalu_length_round_trips() {
        let record = record_with_arrays(vec![HevcNalArray {
            array_completeness: true,
            reserved: false,
            nal_unit_type: 32,
            nalus: vec![HevcNalUnit::new(vec![0xAAu8; 65535])],
        }]);
        let bytes = record.try_to_bytes().unwrap();
        let re = HEVCDecoderConfigurationRecord::parse(&bytes).unwrap();
        assert_eq!(re.arrays[0].nalus[0].get().len(), 65535);
    }

    /// 256 arrays cannot fit the 8-bit `numOfArrays` field (#1129): unfixed,
    /// `.len() as u8` wraps 256 to 0 while all 256 arrays are still written.
    #[test]
    fn too_many_arrays_errors() {
        let arrays: Vec<HevcNalArray> = (0..256)
            .map(|_| HevcNalArray {
                array_completeness: false,
                reserved: false,
                nal_unit_type: 33,
                nalus: vec![HevcNalUnit::new(vec![0x42])],
            })
            .collect();
        let record = record_with_arrays(arrays);
        let err = record.try_to_bytes().unwrap_err();
        assert!(
            matches!(
                err,
                Error::FieldOverflow(broadcast_core::error::FieldOverflow {
                    field: "numOfArrays",
                    ..
                })
            ),
            "expected FieldOverflow for numOfArrays, got {err:?}"
        );
    }

    /// The boundary: exactly 255 arrays (max for an 8-bit field) round-trips.
    #[test]
    fn max_arrays_round_trips() {
        let arrays: Vec<HevcNalArray> = (0..255)
            .map(|_| HevcNalArray {
                array_completeness: false,
                reserved: false,
                nal_unit_type: 33,
                nalus: vec![HevcNalUnit::new(vec![0x42])],
            })
            .collect();
        let record = record_with_arrays(arrays);
        let bytes = record.try_to_bytes().unwrap();
        let re = HEVCDecoderConfigurationRecord::parse(&bytes).unwrap();
        assert_eq!(re.arrays.len(), 255);
    }
}
