//! AV1 OBU, sequence-header and frame-header facts.
//!
//! Spec: AOMedia AV1 Bitstream & Decoding Process Specification 1.0.0 with
//! Errata 1 (`private/specs/aom_av1_bitstream_decoding_spec_v1.0.0_errata1.pdf`;
//! syntax transcriptions in `private/specs-verified/aomedia/av1/`): §3
//! (symbols), §4.10 (`leb128()`, `uvlc()`, `su()`, `ns()`), §5.2 (low-overhead
//! format), §5.3 (OBU header and extension), §5.5 (sequence header and
//! `color_config()`), §5.9 (the whole `uncompressed_header()`), §5.10 (frame
//! OBU), §5.11.1 and §6.10.1 (`tile_group_obu()`), §6.2 and §6.7.1 (OBU and metadata
//! types), §7.5 (ordering of OBUs, random access), §7.8 (`set_frame_refs`),
//! §7.12.2 (`get_qindex`), §7.20/§7.21 (reference frame update and loading)
//! and Annex B (length-delimited format). The AV1 Codec ISO Media File Format
//! Binding 1.3.0 §4.1 (`private/specs/aom_av1_isobmff_binding.html`) governs
//! the tile-data ranges in [`tile_data_ranges`].
//!
//! This module reads facts, never decodes tiles. [`FrameHeader::parse`] reads
//! every syntax element of the uncompressed header with a caller-threaded
//! [`DecoderState`] holding the reference slots; a fact that needs a slot the
//! caller has not seen is `None`, never guessed. A walker reports a malformed
//! or truncated OBU as a [`ParseFinding`] through [`Findings`]. Every bound is
//! the caller's: [`Av1Limits`] caps OBU counts, payload size, operating points,
//! tiles and temporal units before anything is allocated.

/// Width of `extension_header_reserved_3bits` (§5.3.3).
const EXTENSION_RESERVED_BITS: u32 = 3;
/// `SELECT_SCREEN_CONTENT_TOOLS` and `SELECT_INTEGER_MV` (§3).
const SELECT_TOOLS: u8 = 2;
/// Shift of `obu_extension_flag` in the first header byte (§5.3.2).
const EXTENSION_FLAG_SHIFT: u8 = 2;
/// Shift of `obu_has_size_field` in the first header byte (§5.3.2).
const HAS_SIZE_FIELD_SHIFT: u8 = 1;
/// Shift of `temporal_id` in the extension byte (§5.3.3).
const TEMPORAL_ID_SHIFT: u8 = 5;
/// Shift of `spatial_id` in the extension byte (§5.3.3).
const SPATIAL_ID_SHIFT: u8 = 3;
/// `decoder_buffer_delay` and `encoder_buffer_delay` share one width (§5.5.5).
const OPERATING_PARAM_DELAYS: u8 = 2;
/// `idLen = additional_frame_id_length_minus_1 + delta_frame_id_length_minus_2 + 3` (§5.9.2).
const FRAME_ID_LENGTH_EXTRA: u32 = 3;
/// Width of `additional_frame_id_length_minus_1` and `order_hint_bits_minus_1` (§5.5.1).
const SMALL_LENGTH_BITS: u32 = 3;
/// Width of `delta_frame_id_length_minus_2` (§5.5.1).
const DELTA_FRAME_ID_LENGTH_BITS: u32 = 4;
/// Width of `color_primaries`, `transfer_characteristics`, `matrix_coefficients` (§5.5.2).
const COLOR_CODE_BITS: u32 = 8;
/// `CP_UNSPECIFIED`, `TC_UNSPECIFIED`, `MC_UNSPECIFIED` (§6.4.2).
const UNSPECIFIED_CODE: u8 = 2;
/// `BitDepth` with `twelve_bit` (§5.5.2).
const DEPTH_EXTENDED: u8 = 12;
/// `BitDepth` with `high_bitdepth` alone (§5.5.2).
const DEPTH_HIGH: u8 = 10;
/// `BitDepth` without `high_bitdepth` (§5.5.2).
const DEPTH_STANDARD: u8 = 8;
/// Width of `chroma_sample_position` (§5.5.2).
const CHROMA_POSITION_BITS: u32 = 2;
/// Bytes of an `obu_header()` with its extension (§5.3.2).
const OBU_HEADER_WITH_EXTENSION: usize = 2;
/// `enable_interintra_compound` and `enable_masked_compound`, read together (§5.5.1).
const COMPOUND_TOOL_FLAGS: usize = 2;
/// Bits per byte of the AV1 byte-aligned structures (§4.10.1).
const AV1_BITS_PER_BYTE: usize = 8;

use alloc::vec::Vec;

use broadcast_core::bits::{BitError, BitReader};
use broadcast_core::error::{BufferTooShort, InvalidValue};

use crate::bit_fields::{read_field, read_flag};
use crate::error::{Error, Result};
use crate::facts::{ColourPrimaries, MatrixCoefficients, TransferCharacteristics};
use crate::findings::{Findings, ParseFinding};

/// Most significant bit of the first OBU header byte (§5.3.2).
const FORBIDDEN_BIT_SHIFT: u32 = 7;
/// Width of `obu_type`, `f(4)` (§5.3.2).
const OBU_TYPE_BITS: u32 = 4;
/// Shift of `obu_type` within the first header byte: it ends right after the
/// one-bit `obu_forbidden_bit` (§5.3.2).
const OBU_TYPE_SHIFT: u32 = FORBIDDEN_BIT_SHIFT - OBU_TYPE_BITS;
/// Width of `temporal_id` (§5.3.3).
const TEMPORAL_ID_BITS: u32 = 3;
/// Width of `spatial_id` (§5.3.3).
const SPATIAL_ID_BITS: u32 = 2;

/// `obu_type` (§6.2.2 Table): the type of an OBU payload.
#[non_exhaustive]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ObuType {
    /// 0 and 9..=14: reserved for future use.
    Reserved(u8),
    /// 1: `OBU_SEQUENCE_HEADER`.
    SequenceHeader,
    /// 2: `OBU_TEMPORAL_DELIMITER`.
    TemporalDelimiter,
    /// 3: `OBU_FRAME_HEADER`.
    FrameHeader,
    /// 4: `OBU_TILE_GROUP`.
    TileGroup,
    /// 5: `OBU_METADATA`.
    Metadata,
    /// 6: `OBU_FRAME`.
    Frame,
    /// 7: `OBU_REDUNDANT_FRAME_HEADER`.
    RedundantFrameHeader,
    /// 8: `OBU_TILE_LIST`.
    TileList,
    /// 15: `OBU_PADDING`.
    Padding,
}

impl ObuType {
    /// The spec token for this type (`"reserved"` for reserved rows).
    pub fn name(&self) -> &'static str {
        match self {
            Self::Reserved(_) => "reserved",
            Self::SequenceHeader => "OBU_SEQUENCE_HEADER",
            Self::TemporalDelimiter => "OBU_TEMPORAL_DELIMITER",
            Self::FrameHeader => "OBU_FRAME_HEADER",
            Self::TileGroup => "OBU_TILE_GROUP",
            Self::Metadata => "OBU_METADATA",
            Self::Frame => "OBU_FRAME",
            Self::RedundantFrameHeader => "OBU_REDUNDANT_FRAME_HEADER",
            Self::TileList => "OBU_TILE_LIST",
            Self::Padding => "OBU_PADDING",
        }
    }

    /// The wire `obu_type` value, inverse of [`from_wire`](Self::from_wire).
    pub fn code(&self) -> u8 {
        match self {
            Self::Reserved(code) => *code,
            Self::SequenceHeader => 1,
            Self::TemporalDelimiter => 2,
            Self::FrameHeader => 3,
            Self::TileGroup => 4,
            Self::Metadata => 5,
            Self::Frame => 6,
            Self::RedundantFrameHeader => 7,
            Self::TileList => 8,
            Self::Padding => 15,
        }
    }
}

broadcast_core::impl_spec_display!(ObuType, Reserved);

/// `metadata_type` (§6.7.1 Table): the kind of an `OBU_METADATA` payload.
///
/// The wire table is 0 reserved for AOM, 1 HDR_CLL, 2 HDR_MDCV, 3 SCALABILITY,
/// 4 ITUT_T35, 5 TIMECODE, 6..=31 unregistered user private and 32 and above
/// reserved for AOM.
#[non_exhaustive]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MetadataType {
    /// 0 and 32 and above: reserved for AOM.
    Reserved(u64),
    /// 1: `METADATA_TYPE_HDR_CLL`.
    HdrCll,
    /// 2: `METADATA_TYPE_HDR_MDCV`.
    HdrMdcv,
    /// 3: `METADATA_TYPE_SCALABILITY`.
    Scalability,
    /// 4: `METADATA_TYPE_ITUT_T35`.
    ItutT35,
    /// 5: `METADATA_TYPE_TIMECODE`.
    Timecode,
    /// 6..=31: unregistered user private.
    UserPrivate(u64),
}

impl MetadataType {
    /// The spec token (`"reserved"` for reserved rows).
    pub fn name(&self) -> &'static str {
        match self {
            Self::Reserved(_) => "reserved",
            Self::HdrCll => "METADATA_TYPE_HDR_CLL",
            Self::HdrMdcv => "METADATA_TYPE_HDR_MDCV",
            Self::Scalability => "METADATA_TYPE_SCALABILITY",
            Self::ItutT35 => "METADATA_TYPE_ITUT_T35",
            Self::Timecode => "METADATA_TYPE_TIMECODE",
            Self::UserPrivate(_) => "user private",
        }
    }

    /// The wire `metadata_type` value.
    pub fn code(&self) -> u64 {
        match self {
            Self::Reserved(code) | Self::UserPrivate(code) => *code,
            Self::HdrCll => 1,
            Self::HdrMdcv => 2,
            Self::Scalability => 3,
            Self::ItutT35 => 4,
            Self::Timecode => 5,
        }
    }

    /// Classify a wire `metadata_type` without allocating (§6.7.1).
    pub fn from_wire(code: u64) -> Self {
        match code {
            0 => Self::Reserved(0),
            1 => Self::HdrCll,
            2 => Self::HdrMdcv,
            3 => Self::Scalability,
            4 => Self::ItutT35,
            5 => Self::Timecode,
            6..=31 => Self::UserPrivate(code),
            _ => Self::Reserved(code),
        }
    }
}

broadcast_core::impl_spec_display!(MetadataType, Reserved, UserPrivate);

/// Caller-supplied bounds for an AV1 walk: [`for_profile`](Self::for_profile)
/// gives the preset of a deployment profile and the `with_*` setters replace
/// any cap. There is no `Default`.
#[non_exhaustive]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Av1Limits {
    /// Maximum number of OBUs in one walk.
    max_obus: usize,
    /// Maximum bytes in one OBU payload.
    max_obu_bytes: usize,
    /// Maximum number of operating points in a sequence header (§5.5.1).
    max_operating_points: usize,
    /// Maximum number of tiles in one frame (§5.9.15).
    max_tiles: usize,
    /// Maximum number of temporal units in one walk.
    max_temporal_units: usize,
}

/// Preset bounds for the four deployment profiles (§4.10.5 and §5.9.15 fix
/// the per-structure maxima; only the counts held at once grow).
const AV1_OBUS_EMBEDDED: usize = 256;
const AV1_OBUS_DEVICE: usize = 1024;
const AV1_OBUS_SERVER: usize = 4096;
const AV1_OBUS_HEADEND: usize = 16384;
/// `MaxPicSize` of levels 6.0 to 6.3 (Annex A.3 level table), the largest
/// defined: one OBU limit for every profile, because a media unit a stream may
/// carry does not depend on where it is read (the workspace media-cap rule).
const MAX_PIC_SIZE_TOP_LEVELS: usize = 35_651_584;
/// The largest `PicSizeProfileFactor`, the professional profile's (Annex A.3).
const PIC_SIZE_PROFILE_FACTOR_LARGEST: usize = 36;
/// `MinPicCompressRatio` is at least 0.8 (Annex A.3): its inverse as a fraction.
const MIN_COMPRESS_RATIO_INVERSE: (usize, usize) = (5, 4);

/// The largest conforming compressed frame at a level's `MaxPicSize`:
/// `UnCompressedSize = MaxPicSize * PicSizeProfileFactor >> 3` divided by the
/// smallest `MinPicCompressRatio` (Annex A.3). An OBU of one frame is no larger.
const fn largest_frame_bytes(max_pic_size: usize) -> usize {
    let (numerator, denominator) = MIN_COMPRESS_RATIO_INVERSE;
    (max_pic_size * PIC_SIZE_PROFILE_FACTOR_LARGEST / AV1_BITS_PER_BYTE) * numerator / denominator
}
const AV1_OPERATING_POINTS: usize = 32;
const AV1_TILES: usize = 4096;
const AV1_TEMPORAL_UNITS_EMBEDDED: usize = 64;
const AV1_TEMPORAL_UNITS_DEVICE: usize = 256;
const AV1_TEMPORAL_UNITS_SERVER: usize = 1024;
const AV1_TEMPORAL_UNITS_HEADEND: usize = 4096;

impl Av1Limits {
    /// The caller's deployment profile preset (broadcast_core::Profile).
    #[must_use]
    pub const fn for_profile(profile: broadcast_core::Profile) -> Self {
        Self {
            max_obus: profile.select(
                AV1_OBUS_EMBEDDED,
                AV1_OBUS_DEVICE,
                AV1_OBUS_SERVER,
                AV1_OBUS_HEADEND,
            ),
            max_obu_bytes: largest_frame_bytes(MAX_PIC_SIZE_TOP_LEVELS),
            max_operating_points: AV1_OPERATING_POINTS,
            max_tiles: AV1_TILES,
            max_temporal_units: profile.select(
                AV1_TEMPORAL_UNITS_EMBEDDED,
                AV1_TEMPORAL_UNITS_DEVICE,
                AV1_TEMPORAL_UNITS_SERVER,
                AV1_TEMPORAL_UNITS_HEADEND,
            ),
        }
    }

    /// Replace the maximum OBU count.
    #[must_use]
    pub const fn with_max_obus(mut self, value: usize) -> Self {
        self.max_obus = value;
        self
    }

    /// Replace the maximum OBU payload size in bytes.
    #[must_use]
    pub const fn with_max_obu_bytes(mut self, value: usize) -> Self {
        self.max_obu_bytes = value;
        self
    }

    /// Replace the maximum operating points in one sequence header.
    #[must_use]
    pub const fn with_max_operating_points(mut self, value: usize) -> Self {
        self.max_operating_points = value;
        self
    }

    /// Replace the maximum tile count in one frame.
    #[must_use]
    pub const fn with_max_tiles(mut self, value: usize) -> Self {
        self.max_tiles = value;
        self
    }

    /// Replace the maximum number of temporal units.
    #[must_use]
    pub const fn with_max_temporal_units(mut self, value: usize) -> Self {
        self.max_temporal_units = value;
        self
    }
}

mod accessors;
mod bits;
mod frame_header;
mod frame_reader;
mod frame_types;
mod metadata;
mod obu;
mod sequence;
mod subsample;
mod temporal;
mod tile;

use self::bits::*;
pub use self::frame_header::*;
pub use self::frame_types::*;
pub use self::metadata::*;
pub use self::obu::*;
pub use self::sequence::*;
pub use self::subsample::*;
pub use self::temporal::*;
pub use self::tile::*;
