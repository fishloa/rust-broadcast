//! AV1 OBU, sequence-header and frame-header facts.
//!
//! Spec: AOMedia AV1 Bitstream & Decoding Process Specification 1.0.0 with
//! Errata 1 (`private/specs/aom_av1_bitstream_decoding_spec_v1.0.0_errata1.pdf`):
//! §4.10.5 (`leb128()`), §5.2 (low-overhead bitstream format), §5.3 (OBU
//! header and extension), §5.5 (sequence header and `color_config()`), §5.9
//! (frame header, up to `tile_info()`), §5.9.15/§5.9.16 (tile geometry),
//! §5.11.1 (`tile_group_obu()`), §6.2 (OBU semantics), §6.7.1 (metadata
//! types), §7.4/§7.5 (show_existing_frame and OBU ordering) and Annex B
//! (length-delimited format). Verified transcriptions of the syntax tables are
//! in `private/specs-verified/aomedia/av1/`; the constant values of §3
//! (`REFS_PER_FRAME`, `MAX_TILE_WIDTH`, `MAX_TILE_AREA`, `MAX_TILE_COLS`,
//! `MAX_TILE_ROWS`, `MAX_SEGMENTS`, `SEG_LVL_MAX`, `PRIMARY_REF_NONE`) come
//! from the PDF's symbol table.
//!
//! This module reads facts, never decodes tiles. A walker reports a malformed
//! or truncated OBU as [`ParseFinding`] through [`Findings`] and continues at
//! the next length-delimited unit where possible. Every bound is the
//! caller's: [`Av1Limits`] caps OBU counts, nesting-independent payload size,
//! operating points and tile counts before anything is allocated.

// Named field widths and arithmetic constants (AV1 spec 1.0.0 Errata 1).
const EXTENSION_RESERVED_BITS: u32 = 3;
/// `SELECT_SCREEN_CONTENT_TOOLS` / `SELECT_INTEGER_MV` (AV1 §5.5.1).
const SELECT_TOOLS: u8 = 2;
const SPEC_BYTE_BITS: u32 = 8;
const EXTENSION_FLAG_SHIFT: u8 = 2;
const TEMPORAL_ID_SHIFT: u8 = 5;
const SPATIAL_ID_SHIFT: u8 = 3;
const OPERATING_PARAM_FIELDS: u8 = 2;
const FRAME_ID_EXTRA_BITS: u32 = 3;
const TILE_GROUP_FLAG_BITS: u32 = 2;
const OPERATING_PARAM_BITS: u32 = 3;
const FRAME_ID_DELTA_BITS: u32 = 4;
const COLOR_CODE_BITS: u32 = SPEC_BYTE_BITS;
const UNSPECIFIED_CODE: u8 = 2;
const DEPTH_12: u8 = 12;
const DEPTH_10: u8 = 10;
const DEPTH_8: u8 = 8;
const CHROMA_POSITION_BITS: u32 = 2;

const OBU_HEADER_LENGTH: usize = 2;
const GM_PARAM_INDEX_SECOND: u32 = 3;
const GM_PARAM_INDEX_THIRD: u32 = 4;
const GM_PARAM_INDEX_FOURTH: u32 = 5;
const LOOP_FILTER_LEVEL_COUNT: usize = 2;
const LOOP_FILTER_REF_DELTA_BITS: usize = 7;
const CDEF_STRENGTH_BITS: usize = 6;
const LOOP_RESTORE_PLANE_COUNT: usize = 3;
const LR_TYPE_BITS: usize = 2;
const GRAIN_SEED_BITS: usize = 16;
const GRAIN_REF_INDEX_BITS: usize = 3;
const GRAIN_POINT_COUNT_BITS: u32 = 4;
const GRAIN_POINT_BITS: usize = 16;
const GRAIN_SCALING_BITS: u32 = 2;
const GRAIN_COEFF_BITS: usize = 8;
const CB_PARAM_BITS: usize = 25;
const GRAIN_SHIFT_BITS: usize = 4;
const GRAIN_FLAG_BITS: usize = 2;
const AV1_BITS_PER_BYTE: usize = 8;

const PAIR_COUNT: u32 = 2;
const TRIAD_COUNT: u32 = 3;
const SUBEXP_K: u32 = 3;
const DELTA_FRAME_ID_BITS: u32 = 2;
const DELTA_LF_FIELDS: u32 = 3;
const SHARPNESS_BITS: u32 = 3;
const CDEF_DAMPING_BITS: u32 = 2;
const QM_BITS: u32 = 4;
const GM_INDEX_TRANSITION: u32 = 2;
const GM_INDEX_ROTZOOM: u32 = 2;
const GM_INDEX_ALPHA_START: u32 = 2;
const RENDER_SIZE_BITS: u32 = 32;
const SUPERBLOCK_SHIFT_LARGE: u32 = 5;
const SUPERBLOCK_SHIFT_SMALL: u32 = 4;
const TILE_AREA_SHIFT: u32 = 2;

use alloc::vec::Vec;

use broadcast_core::bits::{BitError, BitReader};
use broadcast_core::error::{BufferTooShort, InvalidValue};

use crate::error::{Error, Result};
use crate::facts::{ColourPrimaries, MatrixCoefficients, TransferCharacteristics};
use crate::findings::{Findings, ParseFinding};

/// Most significant bit of the first OBU header byte (§5.3.2).
const FORBIDDEN_BIT_SHIFT: u32 = 7;
/// Width of `obu_type` (§5.3.2).
/// Width of `obu_type`, `f(4)`, and its shift after `obu_forbidden_bit`.
const OBU_TYPE_BITS: u32 = 4;
/// Shift of `obu_type` within the first header byte (one forbidden bit precedes it).
const OBU_TYPE_SHIFT: u32 = OBU_TYPE_BITS - 1;
/// Width of `temporal_id` (§5.3.3).
const TEMPORAL_ID_BITS: u32 = 3;
/// Width of `spatial_id` (§5.3.3).
const SPATIAL_ID_BITS: u32 = 2;
/// Width of a `leb128()` chunk (§4.10.5).
const LEB128_CHUNK_BITS: u32 = 7;
/// Maximum `leb128()` byte count (§4.10.5).
const LEB128_MAX_BYTES: usize = 8;
/// Maximum `leb128()` value (§4.10.5).
const LEB128_MAX_VALUE: u64 = (1 << 32) - 1;
/// Mask of the low seven bits of a `leb128()` byte (§4.10.5).
const LEB128_CHUNK_MASK: u8 = 0x7F;
/// Continuation bit of a `leb128()` byte (§4.10.5).
const LEB128_MORE: u8 = 0x80;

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

/// Caller-supplied bounds for an AV1 walk. No preset or `Default`: the caller
/// names every cap it is willing to pay for.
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
/// Largest OBU payload accepted (bytes), same across profiles: §5.3.1's
/// `leb128()` field is at most four bytes, the rest is the caller's cap.
const AV1_OBU_BYTES: usize = 1 << 20;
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
            max_obu_bytes: AV1_OBU_BYTES,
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

/// Reference-frame state a frame header needs (§7.20/§7.21). The caller owns
/// it and threads it through consecutive frames; a fact that needs state the
/// caller has not fed is `None`, never guessed.
#[non_exhaustive]
#[derive(Clone, Debug)]
pub struct DecoderState {
    /// Per reference slot: whether the slot is valid and its frame type.
    slots: [Option<FrameType>; NUM_REF_FRAMES],
}

impl DecoderState {
    /// The frame type held by a reference slot, when known.
    #[must_use]
    pub const fn slot_frame_type(&self, index: usize) -> Option<FrameType> {
        self.slots[index]
    }

    /// No reference slots are valid yet.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            slots: [None; NUM_REF_FRAMES],
        }
    }
}

/// Read one `leb128()` (§4.10.5) from bytes at `offset`.
///
/// Returns the value, the number of encoded bytes and the offset after them.
/// A byte count above eight, a value above `2^32-1` or a continuation bit on
/// the eighth byte is a typed error, never a panic.
pub fn read_leb128(bytes: &[u8], offset: usize) -> Result<(u32, usize, usize)> {
    let mut value: u64 = 0;
    let mut count = 0usize;
    let available = bytes.len().saturating_sub(offset);
    for index in 0..LEB128_MAX_BYTES {
        let byte = *bytes.get(offset.saturating_add(index)).ok_or_else(|| {
            BufferTooShort::new(index.saturating_add(1), available, "leb128 byte")
        })?;
        let chunk = u64::from(byte & LEB128_CHUNK_MASK);
        value |= chunk << (index * LEB128_CHUNK_BITS as usize);
        count += 1;
        if byte & LEB128_MORE == 0 {
            if value > LEB128_MAX_VALUE {
                return Err(Error::from(InvalidValue::new(
                    "leb128 value",
                    value,
                    "less than or equal to 0xFFFF_FFFF",
                )));
            }
            return Ok((value as u32, count, offset.saturating_add(count)));
        }
    }
    Err(Error::from(InvalidValue::new(
        "leb128 byte count",
        LEB128_MAX_VALUE,
        "at most 8 bytes",
    )))
}

/// Append the canonical `leb128()` encoding of `value` (§4.10.5).
pub fn write_leb128(out: &mut Vec<u8>, value: u32) {
    let mut rest = value;
    loop {
        let mut byte = (rest & LEB128_CHUNK_MASK as u32) as u8;
        rest >>= LEB128_CHUNK_BITS;
        if rest != 0 {
            byte |= LEB128_MORE;
        }
        out.push(byte);
        if rest == 0 {
            return;
        }
    }
}

/// `obu_extension_header()` (§5.3.3): temporal and spatial layer identity.
#[non_exhaustive]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ObuExtension {
    /// `temporal_id`, `f(3)` (§5.3.3).
    temporal_id: u8,
    /// `spatial_id`, `f(2)` (§5.3.3).
    spatial_id: u8,
    /// `extension_header_reserved_3bits`, `f(3)` (§5.3.3), preserved.
    reserved: u8,
}

/// An `obu_header()` (§5.3.2), byte-exact including its reserved bits.
#[non_exhaustive]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ObuHeader {
    /// `obu_forbidden_bit`, `f(1)` (§5.3.2), preserved for tolerance.
    forbidden_bit: u8,
    /// `obu_type`, `f(4)` (§5.3.2).
    obu_type: ObuType,
    /// `obu_extension_flag`, `f(1)` (§5.3.2).
    extension_flag: bool,
    /// `obu_has_size_field`, `f(1)` (§5.3.2).
    has_size_field: bool,
    /// `obu_reserved_1bit`, `f(1)` (§5.3.2), preserved.
    reserved_bit: u8,
    /// `obu_extension_header()` (§5.3.3), present when `extension_flag`.
    extension: Option<ObuExtension>,
}

impl ObuHeader {
    /// Parse one OBU header from the start of `bytes`.
    ///
    /// The forbidden bit and reserved bits are preserved, not rejected:
    /// §6.2.2 says a decoder ignores `obu_reserved_1bit`, and tolerant parsing
    /// is the crate's rule. `extension_header_reserved_3bits` is preserved too.
    pub fn parse(bytes: &[u8]) -> Result<Self> {
        let mut reader = BitReader::new(bytes);
        let forbidden_bit = reader
            .read_bits(1, "obu_forbidden_bit")
            .map_err(BitError::into_error::<Error>)? as u8;
        let code = reader
            .read_bits(OBU_TYPE_BITS, "obu_type")
            .map_err(BitError::into_error::<Error>)? as u8;
        let extension_flag = reader
            .read_bool("obu_extension_flag")
            .map_err(BitError::into_error::<Error>)?;
        let has_size_field = reader
            .read_bool("obu_has_size_field")
            .map_err(BitError::into_error::<Error>)?;
        let reserved_bit = reader
            .read_bits(1, "obu_reserved_1bit")
            .map_err(BitError::into_error::<Error>)? as u8;
        let extension = if extension_flag {
            let temporal_id = reader
                .read_bits(TEMPORAL_ID_BITS, "temporal_id")
                .map_err(BitError::into_error::<Error>)? as u8;
            let spatial_id = reader
                .read_bits(SPATIAL_ID_BITS, "spatial_id")
                .map_err(BitError::into_error::<Error>)? as u8;
            let reserved = reader
                .read_bits(EXTENSION_RESERVED_BITS, "extension_header_reserved_3bits")
                .map_err(BitError::into_error::<Error>)? as u8;
            Some(ObuExtension {
                temporal_id,
                spatial_id,
                reserved,
            })
        } else {
            None
        };
        Ok(Self {
            forbidden_bit,
            obu_type: ObuType::from_wire(code),
            extension_flag,
            has_size_field,
            reserved_bit,
            extension,
        })
    }

    /// Bytes the header occupies (one, plus one more with an extension).
    pub fn serialized_len(&self) -> usize {
        if self.extension.is_some() {
            OBU_HEADER_LENGTH
        } else {
            1
        }
    }

    /// Serialize the header into `buf`, byte-exact.
    pub fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let need = self.serialized_len();
        if buf.len() < need {
            return Err(Error::from(BufferTooShort::new(
                need,
                buf.len(),
                "obu_header",
            )));
        }
        let mut first = self.forbidden_bit << FORBIDDEN_BIT_SHIFT;
        first |= self.obu_type.code() << OBU_TYPE_SHIFT;
        if self.extension_flag {
            first |= 1 << EXTENSION_FLAG_SHIFT;
        }
        if self.has_size_field {
            first |= 1 << 1;
        }
        first |= self.reserved_bit;
        buf[0] = first;
        if let Some(extension) = &self.extension {
            buf[1] = extension.temporal_id << TEMPORAL_ID_SHIFT;
            buf[1] |= extension.spatial_id << SPATIAL_ID_SHIFT;
            buf[1] |= extension.reserved;
        }
        Ok(need)
    }
}

impl ObuType {
    /// Build an `obu_type` from its wire value (§6.2.2 Table).
    pub fn from_wire(code: u8) -> Self {
        match code {
            1 => Self::SequenceHeader,
            2 => Self::TemporalDelimiter,
            3 => Self::FrameHeader,
            4 => Self::TileGroup,
            5 => Self::Metadata,
            6 => Self::Frame,
            7 => Self::RedundantFrameHeader,
            8 => Self::TileList,
            15 => Self::Padding,
            other => Self::Reserved(other),
        }
    }
}

/// `timing_info()` (§5.5.3).
#[non_exhaustive]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TimingInfo {
    /// `num_units_in_display_tick`, `f(32)`.
    num_units_in_display_tick: u32,
    /// `time_scale`, `f(32)`.
    time_scale: u32,
    /// `equal_picture_interval`, `f(1)`.
    equal_picture_interval: bool,
    /// `num_ticks_per_picture_minus_1`, `uvlc()`.
    num_ticks_per_picture_minus_1: Option<u32>,
}

/// One operating point of §5.5.1.
#[non_exhaustive]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OperatingPoint {
    /// `operating_point_idc[i]`, `f(12)`.
    idc: u16,
    /// `seq_level_idx[i]`, `f(5)`.
    level_idx: u8,
    /// `seq_tier[i]`, `f(1)` when `seq_level_idx > 7`.
    tier: u8,
    /// `initial_display_delay_minus_1[i]`, `f(4)` when present.
    initial_display_delay_minus_1: Option<u8>,
}

/// The `color_config()` of §5.5.2, with the H.273 code points kept typed.
#[non_exhaustive]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ColorConfig {
    /// Coded `BitDepth` (8, 10 or 12).
    bit_depth: u8,
    /// `mono_chrome` (§5.5.2).
    mono_chrome: bool,
    /// `color_primaries`, `f(8)` (§5.5.2).
    color_primaries: ColourPrimaries,
    /// `transfer_characteristics`, `f(8)` (§5.5.2).
    transfer_characteristics: TransferCharacteristics,
    /// `matrix_coefficients`, `f(8)` (§5.5.2).
    matrix_coefficients: MatrixCoefficients,
    /// `color_range`, `f(1)` or inferred (§5.5.2).
    color_range: u8,
    /// `subsampling_x` (§5.5.2).
    subsampling_x: u8,
    /// `subsampling_y` (§5.5.2).
    subsampling_y: u8,
    /// `chroma_sample_position`, `f(2)` when present (§5.5.2).
    chroma_sample_position: Option<u8>,
    /// `separate_uv_delta_q`, `f(1)` (§5.5.2).
    separate_uv_delta_q: bool,
}

/// A `sequence_header_obu()` (§5.5.1) payload.
#[non_exhaustive]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SequenceHeader {
    /// `seq_profile`, `f(3)` (§5.5.1).
    seq_profile: u8,
    /// `still_picture`, `f(1)` (§5.5.1).
    still_picture: bool,
    /// `reduced_still_picture_header`, `f(1)` (§5.5.1).
    reduced_still_picture_header: bool,
    /// `timing_info()` (§5.5.3), present when `timing_info_present_flag`.
    timing_info: Option<TimingInfo>,
    /// `decoder_model_info()` (§5.5.4).
    decoder_model: Option<DecoderModelInfo>,
    /// `operating_points_cnt_minus_1` operating points (§5.5.1).
    operating_points: Vec<OperatingPoint>,
    /// `max_frame_width_minus_1 + 1` (§5.5.1).
    max_frame_width: u32,
    /// `max_frame_height_minus_1 + 1` (§5.5.1).
    max_frame_height: u32,
    /// `color_config()` (§5.5.2).
    color_config: ColorConfig,
    /// `film_grain_params_present`, `f(1)` (§5.5.1).
    film_grain_params_present: bool,
    /// `frame_id_numbers_present_flag` (§5.5.1), needed by frame headers.
    frame_id_numbers_present: bool,
    /// `use_128x128_superblock`, `f(1)` (§5.5.1).
    use_128x128_superblock: bool,
    /// `enable_order_hint` / `OrderHintBits` (§5.5.1).
    order_hint_bits: u32,
    /// `enable_ref_frame_mvs`, needed by frame headers (§5.5.1).
    enable_ref_frame_mvs: bool,
    /// `enable_warped_motion`, needed by frame headers (§5.5.1).
    enable_warped_motion: bool,
    /// `enable_cdef` (§5.5.1).
    enable_cdef: bool,
    /// `enable_restoration` (§5.5.1).
    enable_restoration: bool,
    /// `decoder_model_info_present_flag` (§5.5.1).
    decoder_model_info_present: bool,
    /// `equal_picture_interval` (§5.5.3).
    equal_picture_interval: bool,
    /// `buffer_removal_time_length_minus_1` (§5.5.4).
    buffer_removal_time_length_minus_1: u8,
    /// Number of bits in `current_frame_id` (§5.9.2).
    frame_id_bits: u32,
    /// `enable_intra_edge_filter` (§5.5.1).
    enable_intra_edge_filter: bool,
    /// `enable_superres` (§5.5.1).
    enable_superres: bool,
    /// `seq_force_screen_content_tools` (§5.5.1); 2 selects the per-frame flag.
    force_screen_content_tools: u8,
    /// `seq_force_integer_mv` (§5.5.1); 2 selects the per-frame flag.
    force_integer_mv: u8,
}

/// `decoder_model_info()` (§5.5.4).
#[non_exhaustive]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DecoderModelInfo {
    /// `buffer_delay_length_minus_1`, `f(5)`.
    buffer_delay_length_minus_1: u8,
    /// `num_units_in_decoding_tick`, `f(32)`.
    num_units_in_decoding_tick: u32,
    /// `buffer_removal_time_length_minus_1`, `f(5)`.
    buffer_removal_time_length_minus_1: u8,
    /// `frame_presentation_time_length_minus_1`, `f(5)`.
    frame_presentation_time_length_minus_1: u8,
}

/// Width of `seq_profile` (§5.5.1).
const SEQ_PROFILE_BITS: u32 = 3;
/// Width of `operating_points_cnt_minus_1`, `seq_level_idx`, `seq_tier` and
/// `initial_display_delay_minus_1` (§5.5.1).
const OPERATING_POINT_BITS: u32 = 5;
/// Width of `operating_point_idc` (§5.5.1).
const OPERATING_POINT_IDC_BITS: u32 = 12;
/// Width of `frame_width_bits_minus_1` / `frame_height_bits_minus_1` (§5.5.1).
const FRAME_SIZE_BITS: u32 = 4;
/// First `seq_level_idx` that carries a `seq_tier` bit (§5.5.1).
const TIER_LEVEL_MIN: u8 = 8;
/// `seq_profile` that carries `twelve_bit` (§5.5.2).
const PROFILE_2: u8 = 2;
/// `seq_profile` whose chroma is 4:4:4 (§5.5.2).
const PROFILE_1: u8 = 1;
/// `colour_primaries` value `CP_BT_709` (§5.5.2).
const CP_BT_709: u8 = 1;
/// `transfer_characteristics` value `TC_SRGB` (§5.5.2).
const TC_SRGB: u8 = 13;
/// `matrix_coefficients` value `MC_IDENTITY` (§5.5.2).
const MC_IDENTITY: u8 = 0;
/// `ColorConfig::color_range` full-range value (§5.5.2).
const COLOR_RANGE_FULL: u8 = 1;
/// `uvlc()` escape value `(1 << 32) - 1` (§4.10.3).
const UVLC_ESCAPE: u32 = u32::MAX;

fn read_uvlc(reader: &mut BitReader<'_>) -> Result<u32> {
    let mut leading_zeros = 0u32;
    loop {
        let done = reader
            .read_bool("uvlc done")
            .map_err(BitError::into_error::<Error>)?;
        if done {
            break;
        }
        leading_zeros += 1;
    }
    if leading_zeros >= u32::BITS {
        return Ok(UVLC_ESCAPE);
    }
    let low = reader
        .read_bits(leading_zeros, "uvlc value")
        .map_err(BitError::into_error::<Error>)?;
    let base = (1u64 << leading_zeros) - 1;
    let value = base.saturating_add(low).min(u64::from(UVLC_ESCAPE));
    Ok(value as u32)
}

impl SequenceHeader {
    /// Parse a `sequence_header_obu()` payload (§5.5.1) bounded by `limits`.
    pub fn parse(bytes: &[u8], limits: &Av1Limits) -> Result<Self> {
        let mut reader = BitReader::new(bytes);
        let seq_profile = reader
            .read_bits(SEQ_PROFILE_BITS, "seq_profile")
            .map_err(BitError::into_error::<Error>)? as u8;
        let still_picture = reader
            .read_bool("still_picture")
            .map_err(BitError::into_error::<Error>)?;
        let reduced = reader
            .read_bool("reduced_still_picture_header")
            .map_err(BitError::into_error::<Error>)?;
        let (mut timing_info, mut decoder_model) = (None, None);
        let mut equal_picture_interval = false;
        let mut operating_points = Vec::new();
        if reduced {
            let level = reader
                .read_bits(OPERATING_POINT_BITS, "seq_level_idx")
                .map_err(BitError::into_error::<Error>)? as u8;
            operating_points.push(OperatingPoint {
                idc: 0,
                level_idx: level,
                tier: 0,
                initial_display_delay_minus_1: None,
            });
        } else {
            let timing_present = reader
                .read_bool("timing_info_present_flag")
                .map_err(BitError::into_error::<Error>)?;
            let mut decoder_model_present = false;
            if timing_present {
                let num_units_in_display_tick = reader
                    .read_bits(u32::BITS, "num_units_in_display_tick")
                    .map_err(BitError::into_error::<Error>)?
                    as u32;
                let time_scale = reader
                    .read_bits(u32::BITS, "time_scale")
                    .map_err(BitError::into_error::<Error>)?
                    as u32;
                equal_picture_interval = reader
                    .read_bool("equal_picture_interval")
                    .map_err(BitError::into_error::<Error>)?;
                let num_ticks_per_picture_minus_1 = if equal_picture_interval {
                    Some(read_uvlc(&mut reader)?)
                } else {
                    None
                };
                timing_info = Some(TimingInfo {
                    num_units_in_display_tick,
                    time_scale,
                    equal_picture_interval,
                    num_ticks_per_picture_minus_1,
                });
                decoder_model_present = reader
                    .read_bool("decoder_model_info_present_flag")
                    .map_err(BitError::into_error::<Error>)?;
            }
            if decoder_model_present {
                decoder_model = Some(DecoderModelInfo {
                    buffer_delay_length_minus_1: reader
                        .read_bits(OPERATING_POINT_BITS, "buffer_delay_length_minus_1")
                        .map_err(BitError::into_error::<Error>)?
                        as u8,
                    num_units_in_decoding_tick: reader
                        .read_bits(u32::BITS, "num_units_in_decoding_tick")
                        .map_err(BitError::into_error::<Error>)?
                        as u32,
                    buffer_removal_time_length_minus_1: reader
                        .read_bits(OPERATING_POINT_BITS, "buffer_removal_time_length_minus_1")
                        .map_err(BitError::into_error::<Error>)?
                        as u8,
                    frame_presentation_time_length_minus_1: reader
                        .read_bits(
                            OPERATING_POINT_BITS,
                            "frame_presentation_time_length_minus_1",
                        )
                        .map_err(BitError::into_error::<Error>)?
                        as u8,
                });
            }
            let initial_delay_present = reader
                .read_bool("initial_display_delay_present_flag")
                .map_err(BitError::into_error::<Error>)?;
            let count_minus_1 = reader
                .read_bits(OPERATING_POINT_BITS, "operating_points_cnt_minus_1")
                .map_err(BitError::into_error::<Error>)? as usize;
            if count_minus_1 >= limits.max_operating_points {
                return Err(Error::InvalidInput(
                    "operating_points_cnt_minus_1 exceeds caller limit",
                ));
            }
            for _ in 0..=count_minus_1 {
                let idc = reader
                    .read_bits(OPERATING_POINT_IDC_BITS, "operating_point_idc")
                    .map_err(BitError::into_error::<Error>)? as u16;
                let level_idx = reader
                    .read_bits(OPERATING_POINT_BITS, "seq_level_idx")
                    .map_err(BitError::into_error::<Error>)? as u8;
                let tier = if level_idx > TIER_LEVEL_MIN - 1 {
                    reader
                        .read_bits(1, "seq_tier")
                        .map_err(BitError::into_error::<Error>)? as u8
                } else {
                    0
                };
                if decoder_model.is_some() {
                    let present = reader
                        .read_bool("decoder_model_present_for_this_op")
                        .map_err(BitError::into_error::<Error>)?;
                    if present {
                        let n = decoder_model
                            .ok_or(Error::InvalidInput("missing decoder model"))?
                            .buffer_delay_length_minus_1
                            .saturating_add(1);
                        reader
                            .skip_bits(
                                n.saturating_mul(OPERATING_PARAM_FIELDS).saturating_add(1) as usize,
                                "operating_parameters_info",
                            )
                            .map_err(BitError::into_error::<Error>)?;
                    }
                }
                let initial_display_delay_minus_1 = if initial_delay_present
                    && reader
                        .read_bool("initial_display_delay_present_for_this_op")
                        .map_err(BitError::into_error::<Error>)?
                {
                    Some(
                        reader
                            .read_bits(OPERATING_POINT_BITS - 1, "initial_display_delay_minus_1")
                            .map_err(BitError::into_error::<Error>)? as u8,
                    )
                } else {
                    None
                };
                operating_points.push(OperatingPoint {
                    idc,
                    level_idx,
                    tier,
                    initial_display_delay_minus_1,
                });
            }
        }
        let width_bits = reader
            .read_bits(FRAME_SIZE_BITS, "frame_width_bits_minus_1")
            .map_err(BitError::into_error::<Error>)? as u32
            + 1;
        let height_bits = reader
            .read_bits(FRAME_SIZE_BITS, "frame_height_bits_minus_1")
            .map_err(BitError::into_error::<Error>)? as u32
            + 1;
        let max_frame_width = reader
            .read_bits(width_bits, "max_frame_width_minus_1")
            .map_err(BitError::into_error::<Error>)? as u32
            + 1;
        let max_frame_height = reader
            .read_bits(height_bits, "max_frame_height_minus_1")
            .map_err(BitError::into_error::<Error>)? as u32
            + 1;
        let frame_id_numbers_present = if reduced {
            false
        } else {
            reader
                .read_bool("frame_id_numbers_present_flag")
                .map_err(BitError::into_error::<Error>)?
        };
        let mut id_bits = 0u32;
        if frame_id_numbers_present {
            let delta = reader
                .read_bits(FRAME_ID_DELTA_BITS, "delta_frame_id_length_minus_2")
                .map_err(BitError::into_error::<Error>)? as u32;
            let additional = reader
                .read_bits(OPERATING_PARAM_BITS, "additional_frame_id_length_minus_1")
                .map_err(BitError::into_error::<Error>)? as u32;
            id_bits = delta + additional + FRAME_ID_EXTRA_BITS;
        }
        let use_128x128_superblock = reader
            .read_bool("use_128x128_superblock")
            .map_err(BitError::into_error::<Error>)?;
        reader
            .skip_bits(1, "enable_filter_intra")
            .map_err(BitError::into_error::<Error>)?;
        let enable_intra_edge_filter = reader
            .read_bool("enable_intra_edge_filter")
            .map_err(BitError::into_error::<Error>)?;
        let (mut order_hint_bits, mut enable_ref_frame_mvs, mut enable_warped_motion) =
            (0, false, false);
        let (mut force_tools, mut force_integer_mv) = (0u8, 0u8);
        if !reduced {
            reader
                .skip_bits(
                    TILE_GROUP_FLAG_BITS as usize,
                    "enable_interintra_compound and enable_masked_compound",
                )
                .map_err(BitError::into_error::<Error>)?;
            enable_warped_motion = reader
                .read_bool("enable_warped_motion")
                .map_err(BitError::into_error::<Error>)?;
            reader
                .skip_bits(1, "enable_dual_filter")
                .map_err(BitError::into_error::<Error>)?;
            let order_hint = reader
                .read_bool("enable_order_hint")
                .map_err(BitError::into_error::<Error>)?;
            if order_hint {
                reader
                    .skip_bits(1, "enable_jnt_comp")
                    .map_err(BitError::into_error::<Error>)?;
                enable_ref_frame_mvs = reader
                    .read_bool("enable_ref_frame_mvs")
                    .map_err(BitError::into_error::<Error>)?;
            }
            let choose_tools = reader
                .read_bool("seq_choose_screen_content_tools")
                .map_err(BitError::into_error::<Error>)?;
            force_tools = if choose_tools {
                1
            } else {
                reader
                    .read_bits(1, "seq_force_screen_content_tools")
                    .map_err(BitError::into_error::<Error>)? as u8
            };
            force_integer_mv = SELECT_TOOLS;
            if force_tools > 0 {
                let choose_mv = reader
                    .read_bool("seq_choose_integer_mv")
                    .map_err(BitError::into_error::<Error>)?;
                if !choose_mv {
                    force_integer_mv = reader
                        .read_bits(1, "seq_force_integer_mv")
                        .map_err(BitError::into_error::<Error>)?
                        as u8;
                }
            }
            if order_hint {
                order_hint_bits = reader
                    .read_bits(OPERATING_PARAM_BITS, "order_hint_bits_minus_1")
                    .map_err(BitError::into_error::<Error>)?
                    as u32
                    + 1;
            }
        }
        let enable_superres = reader
            .read_bool("enable_superres")
            .map_err(BitError::into_error::<Error>)?;
        let enable_cdef = reader
            .read_bool("enable_cdef")
            .map_err(BitError::into_error::<Error>)?;
        let enable_restoration = reader
            .read_bool("enable_restoration")
            .map_err(BitError::into_error::<Error>)?;
        let color_config = parse_color_config(&mut reader, seq_profile)?;
        let film_grain_params_present = reader
            .read_bool("film_grain_params_present")
            .map_err(BitError::into_error::<Error>)?;
        Ok(Self {
            seq_profile,
            still_picture,
            reduced_still_picture_header: reduced,
            timing_info,
            decoder_model,
            operating_points,
            max_frame_width,
            max_frame_height,
            color_config,
            film_grain_params_present,
            frame_id_numbers_present,
            use_128x128_superblock,
            order_hint_bits,
            enable_ref_frame_mvs,
            enable_warped_motion,
            enable_cdef,
            enable_restoration,
            decoder_model_info_present: decoder_model.is_some(),
            equal_picture_interval,
            buffer_removal_time_length_minus_1: decoder_model
                .map(|model| model.buffer_removal_time_length_minus_1)
                .unwrap_or(0),
            frame_id_bits: id_bits,
            enable_intra_edge_filter,
            enable_superres,
            force_screen_content_tools: force_tools,
            force_integer_mv,
        })
    }
}

fn parse_color_config(reader: &mut BitReader<'_>, seq_profile: u8) -> Result<ColorConfig> {
    let high_bitdepth = reader
        .read_bool("high_bitdepth")
        .map_err(BitError::into_error::<Error>)?;
    let bit_depth = if seq_profile == PROFILE_2 && high_bitdepth {
        let twelve_bit = reader
            .read_bool("twelve_bit")
            .map_err(BitError::into_error::<Error>)?;
        if twelve_bit { DEPTH_12 } else { DEPTH_10 }
    } else if seq_profile <= PROFILE_2 {
        if high_bitdepth { DEPTH_10 } else { DEPTH_8 }
    } else {
        return Err(Error::Unsupported("seq_profile above 2"));
    };
    let mono_chrome = if seq_profile == PROFILE_1 {
        false
    } else {
        reader
            .read_bool("mono_chrome")
            .map_err(BitError::into_error::<Error>)?
    };
    let description_present = reader
        .read_bool("color_description_present_flag")
        .map_err(BitError::into_error::<Error>)?;
    let (color_primaries, transfer_characteristics, matrix_coefficients) = if description_present {
        let primaries = reader
            .read_bits(COLOR_CODE_BITS, "color_primaries")
            .map_err(BitError::into_error::<Error>)? as u8;
        let transfer = reader
            .read_bits(COLOR_CODE_BITS, "transfer_characteristics")
            .map_err(BitError::into_error::<Error>)? as u8;
        let matrix = reader
            .read_bits(COLOR_CODE_BITS, "matrix_coefficients")
            .map_err(BitError::into_error::<Error>)? as u8;
        (
            ColourPrimaries::from_wire(primaries),
            TransferCharacteristics::from_wire(transfer),
            MatrixCoefficients::from_wire(matrix),
        )
    } else {
        (
            ColourPrimaries::from_wire(UNSPECIFIED_CODE),
            TransferCharacteristics::from_wire(UNSPECIFIED_CODE),
            MatrixCoefficients::from_wire(UNSPECIFIED_CODE),
        )
    };
    if mono_chrome {
        let color_range = reader
            .read_bits(1, "color_range")
            .map_err(BitError::into_error::<Error>)? as u8;
        return Ok(ColorConfig {
            bit_depth,
            mono_chrome,
            color_primaries,
            transfer_characteristics,
            matrix_coefficients,
            color_range,
            subsampling_x: 1,
            subsampling_y: 1,
            chroma_sample_position: None,
            separate_uv_delta_q: false,
        });
    }
    let identity = color_primaries.code() == CP_BT_709
        && transfer_characteristics.code() == TC_SRGB
        && matrix_coefficients.code() == MC_IDENTITY;
    let color_range = if identity {
        COLOR_RANGE_FULL
    } else {
        reader
            .read_bits(1, "color_range")
            .map_err(BitError::into_error::<Error>)? as u8
    };
    let (subsampling_x, subsampling_y) = if identity {
        (0, 0)
    } else if seq_profile == 0 {
        (1, 1)
    } else if seq_profile == PROFILE_1 {
        (0, 0)
    } else if bit_depth == DEPTH_12 {
        let x = reader
            .read_bits(1, "subsampling_x")
            .map_err(BitError::into_error::<Error>)? as u8;
        let y = if x == 1 {
            reader
                .read_bits(1, "subsampling_y")
                .map_err(BitError::into_error::<Error>)? as u8
        } else {
            0
        };
        (x, y)
    } else {
        (1, 0)
    };
    let chroma_sample_position = if subsampling_x == 1 && subsampling_y == 1 && !identity {
        Some(
            reader
                .read_bits(CHROMA_POSITION_BITS, "chroma_sample_position")
                .map_err(BitError::into_error::<Error>)? as u8,
        )
    } else {
        None
    };
    let separate_uv_delta_q = reader.read_bool("separate_uv_delta_q").map_err(|_| {
        Error::from(InvalidValue::new(
            "color_config bit position",
            reader.bits_read() as u64,
            "enough bits for separate_uv_delta_q",
        ))
    })?;
    Ok(ColorConfig {
        bit_depth,
        mono_chrome,
        color_primaries,
        transfer_characteristics,
        matrix_coefficients,
        color_range,
        subsampling_x,
        subsampling_y,
        chroma_sample_position,
        separate_uv_delta_q,
    })
}

/// `frame_type` (§6.8.2, `f(2)`).
#[non_exhaustive]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FrameType {
    /// 0: `KEY_FRAME`.
    Key,
    /// 1: `INTER_FRAME`.
    Inter,
    /// 2: `INTRA_ONLY_FRAME`.
    IntraOnly,
    /// 3: `SWITCH_FRAME`.
    Switch,
}

impl FrameType {
    /// The spec token for this frame type.
    pub fn name(&self) -> &'static str {
        match self {
            Self::Key => "KEY_FRAME",
            Self::Inter => "INTER_FRAME",
            Self::IntraOnly => "INTRA_ONLY_FRAME",
            Self::Switch => "SWITCH_FRAME",
        }
    }

    /// The wire `frame_type` value.
    pub fn code(&self) -> u8 {
        match self {
            Self::Key => 0,
            Self::Inter => 1,
            Self::IntraOnly => 2,
            Self::Switch => 3,
        }
    }
}

broadcast_core::impl_spec_display!(FrameType);

impl FrameType {
    /// Build a frame type from its two-bit wire value.
    pub fn from_wire(code: u8) -> Self {
        match code {
            0 => Self::Key,
            1 => Self::Inter,
            2 => Self::IntraOnly,
            _ => Self::Switch,
        }
    }
}

/// Tile geometry from `tile_info()` (§5.9.15).
#[non_exhaustive]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TileInfo {
    /// `TileCols`, the number of tile columns.
    columns: u32,
    /// `TileRows`, the number of tile rows.
    rows: u32,
    /// `TileColsLog2`, the number of bits of a tile index from columns.
    cols_log2: u32,
    /// `TileRowsLog2`, the number of bits of a tile index from rows.
    rows_log2: u32,
    /// `context_update_tile_id`, `f(TileRowsLog2 + TileColsLog2)`.
    context_update_tile_id: u32,
    /// `TileSizeBytes`, one plus `tile_size_bytes_minus_1`, `f(2)`.
    tile_size_bytes: Option<u32>,
}

impl TileInfo {
    /// `NumTiles = TileCols * TileRows` (§5.11.1).
    pub fn num_tiles(&self) -> u32 {
        self.columns.saturating_mul(self.rows)
    }
}

/// Frame-header facts a muxer needs (§5.9, up to and including `tile_info()`).
#[non_exhaustive]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FrameHeader {
    /// `show_existing_frame`, `f(1)` (§5.9.2).
    show_existing_frame: bool,
    /// `frame_to_show_map_idx`, `f(3)` on a `show_existing_frame`.
    frame_to_show_map_idx: Option<u8>,
    /// `frame_type`, `f(2)`; absent on `show_existing_frame` (inferred from
    /// the reference frame by §5.9.2).
    frame_type: Option<FrameType>,
    /// `show_frame`, `f(1)`; inferred as `1` on `show_existing_frame`.
    show_frame: bool,
    /// `FrameWidth` (§5.9.5).
    frame_width: u32,
    /// `FrameHeight` (§5.9.5).
    frame_height: u32,
    /// `refresh_frame_flags`, `f(8)` (§5.9.2).
    refresh_frame_flags: u8,
    /// `tile_info()` (§5.9.15).
    tile_info: TileInfo,
    /// Bits of the frame header consumed, for a following tile group inside
    /// the same `OBU_FRAME` (§5.10).
    header_bits: usize,
}

/// `ns(n)` (§4.10.7): non-symmetric integer with maximum `n`.
fn read_ns(reader: &mut BitReader<'_>, n: u32) -> Result<u32> {
    if n <= 1 {
        return Ok(0);
    }
    let w = u32::BITS - (n - 1).leading_zeros();
    let m = (1u32 << w) - n;
    let v = reader
        .read_bits(w - 1, "ns value")
        .map_err(BitError::into_error::<Error>)? as u32;
    if v < m {
        return Ok(v);
    }
    let extra = reader
        .read_bits(1, "ns extra bit")
        .map_err(BitError::into_error::<Error>)? as u32;
    Ok((v << 1) - m + extra)
}

/// `tile_log2` (§5.9.16): smallest `k` with `blkSize << k >= target`.
fn tile_log2(mut block_size: u32, target: u32) -> u32 {
    let mut shift = 0u32;
    while block_size < target {
        block_size = block_size.saturating_mul(PAIR_COUNT);
        shift += 1;
        if shift >= u32::BITS {
            return shift;
        }
    }
    shift
}

fn parse_tile_info(
    reader: &mut BitReader<'_>,
    seq: &SequenceHeader,
    width: u32,
    height: u32,
    limits: &Av1Limits,
) -> Result<TileInfo> {
    const MAX_TILE_WIDTH: u32 = 4096;
    const MAX_TILE_AREA: u32 = 4096 * 2304;
    const MAX_TILE_COLS: u32 = 64;
    const MAX_TILE_ROWS: u32 = 64;
    const BLOCK_SHIFT_BASE: u32 = SUPERBLOCK_SHIFT_SMALL;
    const BLOCK_SHIFT_WIDE: u32 = SUPERBLOCK_SHIFT_LARGE;
    const BLOCK_EXTRA: u32 = 2;
    let shift = if seq.use_128x128_superblock {
        BLOCK_SHIFT_WIDE
    } else {
        BLOCK_SHIFT_BASE
    };
    let sb_size = shift + BLOCK_EXTRA;
    let sb_cols = (width.saturating_add((1 << shift) - 1)) >> shift;
    let sb_rows = (height.saturating_add((1 << shift) - 1)) >> shift;
    let max_tile_width_sb = MAX_TILE_WIDTH >> sb_size;
    let max_tile_area_sb = MAX_TILE_AREA >> (sb_size * TILE_AREA_SHIFT);
    let min_log2_tile_cols = tile_log2(max_tile_width_sb, sb_cols);
    let max_log2_tile_cols = tile_log2(1, sb_cols.min(MAX_TILE_COLS));
    let max_log2_tile_rows = tile_log2(1, sb_rows.min(MAX_TILE_ROWS));
    let min_log2_tiles =
        min_log2_tile_cols.max(tile_log2(max_tile_area_sb, sb_rows.saturating_mul(sb_cols)));
    let uniform = reader
        .read_bool("uniform_tile_spacing_flag")
        .map_err(BitError::into_error::<Error>)?;
    let (cols_log2, rows_log2, columns, rows) = if uniform {
        let mut cols_log2 = min_log2_tile_cols;
        while cols_log2 < max_log2_tile_cols {
            if !reader
                .read_bool("increment_tile_cols_log2")
                .map_err(BitError::into_error::<Error>)?
            {
                break;
            }
            cols_log2 += 1;
        }
        let tile_width_sb = (sb_cols + (1 << cols_log2) - 1) >> cols_log2;
        let columns = sb_cols.div_ceil(tile_width_sb);
        let min_rows = min_log2_tiles.saturating_sub(cols_log2);
        let mut rows_log2 = min_rows;
        while rows_log2 < max_log2_tile_rows {
            if !reader
                .read_bool("increment_tile_rows_log2")
                .map_err(BitError::into_error::<Error>)?
            {
                break;
            }
            rows_log2 += 1;
        }
        let tile_height_sb = (sb_rows + (1 << rows_log2) - 1) >> rows_log2;
        (
            cols_log2,
            rows_log2,
            columns,
            sb_rows.div_ceil(tile_height_sb),
        )
    } else {
        let mut widest = 0u32;
        let mut start = 0u32;
        let mut columns = 0u32;
        while start < sb_cols {
            let max_width = (sb_cols - start).min(max_tile_width_sb);
            let width = read_ns(reader, max_width)?.saturating_add(1);
            widest = widest.max(width);
            start = start.saturating_add(width);
            columns += 1;
            if columns as usize > limits.max_tiles {
                return Err(Error::InvalidInput("tile columns exceed caller limit"));
            }
        }
        let cols_log2 = tile_log2(1, columns);
        let area = if min_log2_tiles > 0 {
            (sb_rows * sb_cols) >> (min_log2_tiles + 1)
        } else {
            sb_rows * sb_cols
        };
        let max_height = (area / widest).max(1);
        let mut start = 0u32;
        let mut rows = 0u32;
        while start < sb_rows {
            let max = (sb_rows - start).min(max_height);
            let height = read_ns(reader, max)?.saturating_add(1);
            start = start.saturating_add(height);
            rows += 1;
            if rows as usize > limits.max_tiles {
                return Err(Error::InvalidInput("tile rows exceed caller limit"));
            }
        }
        let rows_log2 = tile_log2(1, rows);
        (cols_log2, rows_log2, columns, rows)
    };
    if columns.saturating_mul(rows) > limits.max_tiles as u32 {
        return Err(Error::InvalidInput("tile count exceeds caller limit"));
    }
    if cols_log2 > 0 || rows_log2 > 0 {
        let bits = rows_log2 + cols_log2;
        let context_update_tile_id = reader
            .read_bits(bits, "context_update_tile_id")
            .map_err(BitError::into_error::<Error>)? as u32;
        let tile_size_bytes = reader
            .read_bits(TILE_GROUP_FLAG_BITS, "tile_size_bytes_minus_1")
            .map_err(BitError::into_error::<Error>)? as u32
            + 1;
        Ok(TileInfo {
            columns,
            rows,
            cols_log2,
            rows_log2,
            context_update_tile_id,
            tile_size_bytes: Some(tile_size_bytes),
        })
    } else {
        Ok(TileInfo {
            columns,
            rows,
            cols_log2,
            rows_log2,
            context_update_tile_id: 0,
            tile_size_bytes: None,
        })
    }
}

/// `decode_subexp()` (§5.9.28), using `ns()` for the final bits.
fn decode_subexp(reader: &mut BitReader<'_>, num_syms: u32) -> Result<u32> {
    let mut index = 0u32;
    let mut mk = 0u32;
    let k = SUBEXP_K;
    loop {
        let b2 = if index != 0 { k + index - 1 } else { k };
        let a = 1u32 << b2;
        if num_syms <= mk.saturating_add(TRIAD_COUNT * a) {
            return read_ns(reader, num_syms.saturating_sub(mk)).map(|v| v.saturating_add(mk));
        }
        if reader
            .read_bool("subexp_more_bits")
            .map_err(BitError::into_error::<Error>)?
        {
            index += 1;
            mk += a;
        } else {
            let bits = reader
                .read_bits(b2, "subexp_bits")
                .map_err(BitError::into_error::<Error>)? as u32;
            return Ok(bits.saturating_add(mk));
        }
    }
}

fn inverse_recenter(reference: u32, value: u32) -> u32 {
    if value > PAIR_COUNT * reference {
        value
    } else if value % PAIR_COUNT == 1 {
        reference.saturating_sub((value + 1) / PAIR_COUNT)
    } else {
        reference.saturating_add(value / PAIR_COUNT)
    }
}

fn decode_unsigned_subexp_with_ref(
    reader: &mut BitReader<'_>,
    maximum: u32,
    reference: u32,
) -> Result<u32> {
    let value = decode_subexp(reader, maximum)?;
    if reference.saturating_mul(PAIR_COUNT) <= maximum {
        Ok(inverse_recenter(reference, value))
    } else {
        let flipped = maximum.saturating_sub(1).saturating_sub(reference);
        Ok(maximum
            .saturating_sub(1)
            .saturating_sub(inverse_recenter(flipped, value)))
    }
}

const GM_ABS_ALPHA_BITS: u32 = 10;
const GM_ALPHA_PREC_BITS: u32 = 8;
const GM_ABS_TRANS_BITS: u32 = 11;
const GM_ABS_TRANS_ONLY_BITS: u32 = 9;
const GM_TRANS_ONLY_PREC_BITS: u32 = 3;
const GM_TRANS_PREC_BITS: u32 = 6;
const WARPEDMODEL_PREC_BITS: u32 = 8;

fn skip_global_param(
    reader: &mut BitReader<'_>,
    index: u32,
    kind: u32,
    allow_high_precision_mv: bool,
) -> Result<()> {
    let (mut abs_bits, mut prec_bits) = (GM_ABS_ALPHA_BITS, GM_ALPHA_PREC_BITS);
    if index < PAIR_COUNT {
        if kind == 1 {
            let extra = u32::from(!allow_high_precision_mv);
            abs_bits = GM_ABS_TRANS_ONLY_BITS - extra;
            prec_bits = GM_TRANS_ONLY_PREC_BITS - extra;
        } else {
            abs_bits = GM_ABS_TRANS_BITS;
            prec_bits = GM_TRANS_PREC_BITS;
        }
    }
    let _ = WARPEDMODEL_PREC_BITS - prec_bits;
    let sub = if index % TRIAD_COUNT == GM_INDEX_TRANSITION {
        1i64 << prec_bits
    } else {
        0
    };
    let reference = (1i64 << abs_bits) - 1 - sub;
    let maximum = 1i64 << abs_bits;
    let low = -maximum;
    let shifted_reference = (reference - low).max(0) as u32;
    let _ = decode_unsigned_subexp_with_ref(reader, (maximum - low) as u32, shifted_reference)?;
    Ok(())
}

const NUM_REF_FRAMES: usize = 8;
const REFS_PER_FRAME: usize = 7;
const TOTAL_REFS_PER_FRAME: usize = 8;
const PRIMARY_REF_NONE: u8 = 7;
const MAX_SEGMENTS: usize = 8;
const SEG_LVL_MAX: usize = 8;
const SEG_LVL_REF_FRAME: usize = 5;
const SEG_LVL_SKIP: usize = 6;
const SEG_LVL_GLOBALMV: usize = 7;
const SUPERRES_DENOM_BITS: u32 = 3;
const FRAME_TYPE_BITS: u32 = 2;
const REF_FRAME_INDEX_BITS: u32 = 3;
const REFRESH_FLAGS_BITS: u32 = 8;
const QINDEX_BITS: u32 = 8;
const DELTA_Q_BITS: u32 = 6;
const LOOP_FILTER_BITS: u32 = 6;

impl FrameHeader {
    /// Parse a `frame_header_obu()` or the header inside `OBU_FRAME` (§5.9),
    /// stopping after `tile_info()`. A `show_existing_frame` header carries no
    /// frame size or tiles; both stay at their inferred values.
    pub fn parse(
        bytes: &[u8],
        seq: &SequenceHeader,
        limits: &Av1Limits,
        _state: &mut DecoderState,
    ) -> Result<Self> {
        let mut reader = BitReader::new(bytes);
        let frame_id_bits = seq.frame_id_bits;
        let mut error_resilient = false;
        let (show_existing_frame, frame_type, show_frame, frame_to_show_map_idx) = if seq
            .reduced_still_picture_header
        {
            (false, Some(FrameType::Key), true, None)
        } else {
            let show_existing = reader
                .read_bool("show_existing_frame")
                .map_err(BitError::into_error::<Error>)?;
            if show_existing {
                let idx = reader
                    .read_bits(REF_FRAME_INDEX_BITS, "frame_to_show_map_idx")
                    .map_err(BitError::into_error::<Error>)? as u8;
                if seq.decoder_model_info_present && !seq.equal_picture_interval {
                    let n = seq.buffer_removal_time_length_minus_1.saturating_add(1);
                    reader
                        .skip_bits(n as usize, "frame_presentation_time")
                        .map_err(BitError::into_error::<Error>)?;
                }
                if frame_id_bits > 0 {
                    reader
                        .skip_bits(frame_id_bits as usize, "display_frame_id")
                        .map_err(BitError::into_error::<Error>)?;
                }
                (true, None, true, Some(idx))
            } else {
                let frame_type = FrameType::from_wire(
                    reader
                        .read_bits(FRAME_TYPE_BITS, "frame_type")
                        .map_err(BitError::into_error::<Error>)? as u8,
                );
                let show_frame = reader
                    .read_bool("show_frame")
                    .map_err(BitError::into_error::<Error>)?;
                if !show_frame {
                    reader
                        .skip_bits(1, "showable_frame")
                        .map_err(BitError::into_error::<Error>)?;
                }
                error_resilient = frame_type == FrameType::Switch
                    || (frame_type == FrameType::Key && show_frame)
                    || reader
                        .read_bool("error_resilient_mode")
                        .map_err(BitError::into_error::<Error>)?;
                (false, Some(frame_type), show_frame, None)
            }
        };
        if show_existing_frame {
            return Ok(Self {
                show_existing_frame,
                frame_to_show_map_idx,
                frame_type,
                show_frame,
                frame_width: seq.max_frame_width,
                frame_height: seq.max_frame_height,
                refresh_frame_flags: 0,
                tile_info: TileInfo {
                    columns: 1,
                    rows: 1,
                    cols_log2: 0,
                    rows_log2: 0,
                    context_update_tile_id: 0,
                    tile_size_bytes: None,
                },
                header_bits: reader.bits_read(),
            });
        }
        let frame_type = frame_type.ok_or(Error::InvalidInput("missing frame_type"))?;
        let intra = frame_type == FrameType::Key || frame_type == FrameType::IntraOnly;
        error_resilient |=
            frame_type == FrameType::Switch || (frame_type == FrameType::Key && show_frame);
        reader
            .skip_bits(1, "disable_cdf_update")
            .map_err(BitError::into_error::<Error>)?;
        let allow_screen_tools = if seq.force_screen_content_tools == SELECT_TOOLS {
            reader
                .read_bool("allow_screen_content_tools")
                .map_err(BitError::into_error::<Error>)?
        } else {
            seq.force_screen_content_tools > 0
        };
        let force_integer_mv = if allow_screen_tools && seq.force_integer_mv == SELECT_TOOLS {
            reader
                .read_bool("force_integer_mv")
                .map_err(BitError::into_error::<Error>)?
        } else {
            seq.force_integer_mv > 0 || intra
        };
        let force_integer_mv = intra || force_integer_mv;
        let _ = force_integer_mv;
        if frame_id_bits > 0 {
            reader
                .skip_bits(frame_id_bits as usize, "current_frame_id")
                .map_err(BitError::into_error::<Error>)?;
        }
        let frame_size_override = if frame_type == FrameType::Switch {
            true
        } else if seq.reduced_still_picture_header {
            false
        } else {
            reader
                .read_bool("frame_size_override_flag")
                .map_err(BitError::into_error::<Error>)?
        };
        reader
            .skip_bits(seq.order_hint_bits as usize, "order_hint")
            .map_err(BitError::into_error::<Error>)?;
        let primary_ref_frame = if intra || error_resilient {
            PRIMARY_REF_NONE
        } else {
            reader
                .read_bits(REF_FRAME_INDEX_BITS, "primary_ref_frame")
                .map_err(BitError::into_error::<Error>)? as u8
        };
        if seq.decoder_model_info_present
            && reader
                .read_bool("buffer_removal_time_present_flag")
                .map_err(BitError::into_error::<Error>)?
        {
            let n = seq.buffer_removal_time_length_minus_1.saturating_add(1);
            reader
                .skip_bits(n as usize, "buffer_removal_time")
                .map_err(BitError::into_error::<Error>)?;
        }
        let refresh_frame_flags =
            if frame_type == FrameType::Switch || (frame_type == FrameType::Key && show_frame) {
                u8::MAX
            } else {
                reader
                    .read_bits(REFRESH_FLAGS_BITS, "refresh_frame_flags")
                    .map_err(BitError::into_error::<Error>)? as u8
            };
        let _ = primary_ref_frame;
        if !intra {
            let short_signaling = if seq.order_hint_bits == 0 {
                false
            } else {
                reader
                    .read_bool("frame_refs_short_signaling")
                    .map_err(BitError::into_error::<Error>)?
            };
            if short_signaling {
                reader
                    .skip_bits(
                        REF_FRAME_INDEX_BITS.saturating_mul(PAIR_COUNT) as usize,
                        "last_frame_idx and gold_frame_idx",
                    )
                    .map_err(BitError::into_error::<Error>)?;
            }
            for _ in 0..REFS_PER_FRAME {
                if !short_signaling {
                    reader
                        .skip_bits(REF_FRAME_INDEX_BITS as usize, "ref_frame_idx")
                        .map_err(BitError::into_error::<Error>)?;
                }
                if frame_id_bits > 0 {
                    let delta = frame_id_bits.saturating_sub(DELTA_FRAME_ID_BITS);
                    reader
                        .skip_bits(delta as usize, "delta_frame_id_minus_1")
                        .map_err(BitError::into_error::<Error>)?;
                }
            }
        }
        let (frame_width, frame_height) = if intra || error_resilient {
            parse_frame_size(&mut reader, seq, frame_size_override)?
        } else if frame_size_override {
            let mut found = false;
            for _ in 0..REFS_PER_FRAME {
                if reader
                    .read_bool("found_ref")
                    .map_err(BitError::into_error::<Error>)?
                {
                    found = true;
                    break;
                }
            }
            if found {
                parse_superres(&mut reader, seq)?;
                (seq.max_frame_width, seq.max_frame_height)
            } else {
                parse_frame_size(&mut reader, seq, true)?
            }
        } else {
            parse_frame_size(&mut reader, seq, false)?
        };
        if intra {
            if allow_screen_tools && frame_width == seq.max_frame_width {
                reader
                    .skip_bits(1, "allow_intrabc")
                    .map_err(BitError::into_error::<Error>)?;
            }
        } else {
            reader
                .skip_bits(1, "allow_high_precision_mv")
                .map_err(BitError::into_error::<Error>)?;
            let switchable = reader
                .read_bool("is_filter_switchable")
                .map_err(BitError::into_error::<Error>)?;
            if !switchable {
                reader
                    .skip_bits(TILE_GROUP_FLAG_BITS as usize, "interpolation_filter")
                    .map_err(BitError::into_error::<Error>)?;
            }
            reader
                .skip_bits(1, "is_motion_mode_switchable")
                .map_err(BitError::into_error::<Error>)?;
            if !error_resilient && seq.enable_ref_frame_mvs {
                reader
                    .skip_bits(1, "use_ref_frame_mvs")
                    .map_err(BitError::into_error::<Error>)?;
            }
        }
        let tile_info = parse_tile_info(&mut reader, seq, frame_width, frame_height, limits)?;
        parse_quantization_and_segments(&mut reader, seq, intra)?;
        if !intra {
            for _ in 0..TOTAL_REFS_PER_FRAME {
                if reader
                    .read_bool("is_global")
                    .map_err(BitError::into_error::<Error>)?
                {
                    let rot_zoom = reader
                        .read_bool("is_rot_zoom")
                        .map_err(BitError::into_error::<Error>)?;
                    let translation = if rot_zoom {
                        false
                    } else {
                        reader
                            .read_bool("is_translation")
                            .map_err(BitError::into_error::<Error>)?
                    };
                    let kind = if rot_zoom {
                        GM_INDEX_ROTZOOM
                    } else if translation {
                        1
                    } else {
                        0
                    };
                    if kind >= 1 {
                        skip_global_param(&mut reader, GM_INDEX_ALPHA_START, kind, false)?;
                        skip_global_param(&mut reader, GM_PARAM_INDEX_SECOND, kind, false)?;
                        if kind == GM_INDEX_ROTZOOM {
                            skip_global_param(&mut reader, GM_PARAM_INDEX_THIRD, kind, false)?;
                            skip_global_param(&mut reader, GM_PARAM_INDEX_FOURTH, kind, false)?;
                        }
                    }
                    if kind >= 1 {
                        skip_global_param(&mut reader, 0, kind, false)?;
                        skip_global_param(&mut reader, 1, kind, false)?;
                    }
                }
            }
        }
        skip_film_grain(&mut reader, seq, frame_type, show_frame)?;
        Ok(Self {
            show_existing_frame,
            frame_to_show_map_idx,
            frame_type: Some(frame_type),
            show_frame,
            frame_width,
            frame_height,
            refresh_frame_flags,
            tile_info,
            header_bits: reader.bits_read(),
        })
    }
}

fn parse_frame_size(
    reader: &mut BitReader<'_>,
    seq: &SequenceHeader,
    override_flag: bool,
) -> Result<(u32, u32)> {
    let (width, height) = if override_flag {
        let width_bits = reader
            .read_bits(FRAME_ID_DELTA_BITS, "frame_width_bits_minus_1")
            .map_err(BitError::into_error::<Error>)? as u32
            + 1;
        let height_bits = reader
            .read_bits(FRAME_ID_DELTA_BITS, "frame_height_bits_minus_1")
            .map_err(BitError::into_error::<Error>)? as u32
            + 1;
        (
            reader
                .read_bits(width_bits, "frame_width_minus_1")
                .map_err(BitError::into_error::<Error>)? as u32
                + 1,
            reader
                .read_bits(height_bits, "frame_height_minus_1")
                .map_err(BitError::into_error::<Error>)? as u32
                + 1,
        )
    } else {
        (seq.max_frame_width, seq.max_frame_height)
    };
    parse_superres(reader, seq)?;
    let render_different = reader
        .read_bool("render_and_frame_size_different")
        .map_err(BitError::into_error::<Error>)?;
    if render_different {
        reader
            .skip_bits(
                RENDER_SIZE_BITS as usize,
                "render_width_minus_1 and render_height_minus_1",
            )
            .map_err(BitError::into_error::<Error>)?;
    }
    Ok((width, height))
}

fn parse_superres(reader: &mut BitReader<'_>, seq: &SequenceHeader) -> Result<()> {
    let use_superres = if seq.enable_superres {
        reader
            .read_bool("use_superres")
            .map_err(BitError::into_error::<Error>)?
    } else {
        false
    };
    if use_superres {
        reader
            .skip_bits(SUPERRES_DENOM_BITS as usize, "coded_denom")
            .map_err(BitError::into_error::<Error>)?;
    }
    Ok(())
}

fn read_delta_q(reader: &mut BitReader<'_>) -> Result<bool> {
    if reader
        .read_bool("delta_coded")
        .map_err(BitError::into_error::<Error>)?
    {
        reader
            .skip_bits((DELTA_Q_BITS + 1) as usize, "delta_q")
            .map_err(BitError::into_error::<Error>)?;
        Ok(true)
    } else {
        Ok(false)
    }
}

fn parse_quantization_and_segments(
    reader: &mut BitReader<'_>,
    seq: &SequenceHeader,
    intra: bool,
) -> Result<()> {
    let base_q_idx = reader
        .read_bits(QINDEX_BITS, "base_q_idx")
        .map_err(BitError::into_error::<Error>)? as u8;
    let mut nonzero_delta = read_delta_q(reader)?;
    if !seq.color_config.mono_chrome {
        if seq.color_config.separate_uv_delta_q {
            reader
                .skip_bits(1, "diff_uv_delta")
                .map_err(BitError::into_error::<Error>)?;
        }
        nonzero_delta |= read_delta_q(reader)?;
        nonzero_delta |= read_delta_q(reader)?;
    }
    let using_qmatrix = reader
        .read_bool("using_qmatrix")
        .map_err(BitError::into_error::<Error>)?;
    if using_qmatrix {
        reader
            .skip_bits(COLOR_CODE_BITS as usize, "qm_y and qm_u")
            .map_err(BitError::into_error::<Error>)?;
        if seq.color_config.separate_uv_delta_q {
            reader
                .skip_bits(QM_BITS as usize, "qm_v")
                .map_err(BitError::into_error::<Error>)?;
        }
    }
    let segmentation_enabled = reader
        .read_bool("segmentation_enabled")
        .map_err(BitError::into_error::<Error>)?;
    if segmentation_enabled {
        let mut update_data = true;
        if reader
            .read_bool("segmentation_update_map")
            .map_err(BitError::into_error::<Error>)?
        {
            reader
                .skip_bits(1, "segmentation_temporal_update")
                .map_err(BitError::into_error::<Error>)?;
            update_data = reader
                .read_bool("segmentation_update_data")
                .map_err(BitError::into_error::<Error>)?;
        }
        if update_data {
            const FEATURE_BITS: [u32; SEG_LVL_MAX] = [8, 6, 6, 6, 6, 3, 0, 0];
            const FEATURE_SIGNED: [bool; SEG_LVL_MAX] =
                [true, true, true, true, true, false, false, false];
            for _ in 0..MAX_SEGMENTS {
                for feature in 0..SEG_LVL_MAX {
                    if reader
                        .read_bool("feature_enabled")
                        .map_err(BitError::into_error::<Error>)?
                        && FEATURE_BITS[feature] > 0
                    {
                        let bits = FEATURE_BITS[feature] + u32::from(FEATURE_SIGNED[feature]);
                        reader
                            .skip_bits(bits as usize, "segmentation feature value")
                            .map_err(BitError::into_error::<Error>)?;
                    }
                }
            }
        }
        let _ = (SEG_LVL_REF_FRAME, SEG_LVL_SKIP, SEG_LVL_GLOBALMV);
    }
    let delta_q_present = base_q_idx > 0
        && reader
            .read_bool("delta_q_present")
            .map_err(BitError::into_error::<Error>)?;
    let delta_q_res = if delta_q_present {
        reader
            .skip_bits(TILE_GROUP_FLAG_BITS as usize, "delta_q_res")
            .map_err(BitError::into_error::<Error>)?;
        true
    } else {
        false
    };
    let _ = (nonzero_delta, delta_q_res, NUM_REF_FRAMES);
    parse_post_quant(reader, seq, base_q_idx, intra, delta_q_present)
}

fn parse_post_quant(
    reader: &mut BitReader<'_>,
    seq: &SequenceHeader,
    base_q_idx: u8,
    intra: bool,
    delta_q_present: bool,
) -> Result<()> {
    let delta_lf_present = delta_q_present
        && reader
            .read_bool("delta_lf_present")
            .map_err(BitError::into_error::<Error>)?;
    if delta_lf_present {
        reader
            .skip_bits(DELTA_LF_FIELDS as usize, "delta_lf_res and delta_lf_multi")
            .map_err(BitError::into_error::<Error>)?;
    }
    let coded_lossless = base_q_idx == 0;
    if !coded_lossless {
        let level0 = reader
            .read_bits(LOOP_FILTER_BITS, "loop_filter_level[0]")
            .map_err(BitError::into_error::<Error>)? as u8;
        let level1 = reader
            .read_bits(LOOP_FILTER_BITS, "loop_filter_level[1]")
            .map_err(BitError::into_error::<Error>)? as u8;
        if !seq.color_config.mono_chrome && (level0 != 0 || level1 != 0) {
            reader
                .skip_bits(
                    LOOP_FILTER_BITS.saturating_mul(LOOP_FILTER_LEVEL_COUNT as u32) as usize,
                    "loop_filter_level[2] and [3]",
                )
                .map_err(BitError::into_error::<Error>)?;
        }
        reader
            .skip_bits(SHARPNESS_BITS as usize, "loop_filter_sharpness")
            .map_err(BitError::into_error::<Error>)?;
        if reader
            .read_bool("loop_filter_delta_enabled")
            .map_err(BitError::into_error::<Error>)?
            && reader
                .read_bool("loop_filter_delta_update")
                .map_err(BitError::into_error::<Error>)?
        {
            for _ in 0..TOTAL_REFS_PER_FRAME {
                if reader
                    .read_bool("update_ref_delta")
                    .map_err(BitError::into_error::<Error>)?
                {
                    reader
                        .skip_bits(LOOP_FILTER_REF_DELTA_BITS, "loop_filter_ref_deltas")
                        .map_err(BitError::into_error::<Error>)?;
                }
            }
            for _ in 0..2 {
                if reader
                    .read_bool("update_mode_delta")
                    .map_err(BitError::into_error::<Error>)?
                {
                    reader
                        .skip_bits(LOOP_FILTER_REF_DELTA_BITS, "loop_filter_mode_deltas")
                        .map_err(BitError::into_error::<Error>)?;
                }
            }
        }
    }
    if coded_lossless || !seq.enable_cdef {
        reader
            .skip_bits(0, "cdef params")
            .map_err(BitError::into_error::<Error>)?;
    } else {
        reader
            .skip_bits(CDEF_DAMPING_BITS as usize, "cdef_damping_minus_3")
            .map_err(BitError::into_error::<Error>)?;
        let cdef_bits = reader
            .read_bits(CDEF_DAMPING_BITS, "cdef_bits")
            .map_err(BitError::into_error::<Error>)? as u32;
        for _ in 0..(1 << cdef_bits) {
            reader
                .skip_bits(CDEF_STRENGTH_BITS, "cdef_y_pri_strength and y_sec")
                .map_err(BitError::into_error::<Error>)?;
            if !seq.color_config.mono_chrome {
                reader
                    .skip_bits(CDEF_STRENGTH_BITS, "cdef_uv_pri_strength and uv_sec")
                    .map_err(BitError::into_error::<Error>)?;
            }
        }
    }
    if !coded_lossless && seq.enable_restoration {
        for _ in 0..if seq.color_config.mono_chrome {
            1
        } else {
            LOOP_RESTORE_PLANE_COUNT
        } {
            reader
                .skip_bits(LR_TYPE_BITS, "lr_type")
                .map_err(BitError::into_error::<Error>)?;
        }
    }
    reader
        .skip_bits(1, "tx_mode_select")
        .map_err(BitError::into_error::<Error>)?;
    if !intra {
        reader
            .skip_bits(1, "reference_select")
            .map_err(BitError::into_error::<Error>)?;
    }
    reader
        .skip_bits(1, "reduced_tx_set")
        .map_err(BitError::into_error::<Error>)?;
    Ok(())
}

fn skip_film_grain(
    reader: &mut BitReader<'_>,
    seq: &SequenceHeader,
    frame_type: FrameType,
    _show_frame: bool,
) -> Result<()> {
    if !seq.film_grain_params_present {
        return Ok(());
    }
    if !reader
        .read_bool("apply_grain")
        .map_err(BitError::into_error::<Error>)?
    {
        return Ok(());
    }
    reader
        .skip_bits(GRAIN_SEED_BITS, "grain_seed")
        .map_err(BitError::into_error::<Error>)?;
    if frame_type == FrameType::Inter
        && !reader
            .read_bool("update_grain")
            .map_err(BitError::into_error::<Error>)?
    {
        reader
            .skip_bits(GRAIN_REF_INDEX_BITS, "film_grain_params_ref_idx")
            .map_err(BitError::into_error::<Error>)?;
        return Ok(());
    }
    let num_y_points = reader
        .read_bits(GRAIN_POINT_COUNT_BITS, "num_y_points")
        .map_err(BitError::into_error::<Error>)? as usize;
    reader
        .skip_bits(
            num_y_points.saturating_mul(GRAIN_POINT_BITS),
            "point_y_value and point_y_scaling",
        )
        .map_err(BitError::into_error::<Error>)?;
    let chroma_from_luma = if seq.color_config.mono_chrome {
        false
    } else {
        reader
            .read_bool("chroma_scaling_from_luma")
            .map_err(BitError::into_error::<Error>)?
    };
    let (num_cb_points, num_cr_points) = if seq.color_config.mono_chrome
        || chroma_from_luma
        || (seq.color_config.subsampling_x == 1
            && seq.color_config.subsampling_y == 1
            && num_y_points == 0)
    {
        (0, 0)
    } else {
        let cb = reader
            .read_bits(GRAIN_POINT_COUNT_BITS, "num_cb_points")
            .map_err(BitError::into_error::<Error>)? as usize;
        reader
            .skip_bits(
                cb.saturating_mul(GRAIN_POINT_BITS),
                "point_cb_value and point_cb_scaling",
            )
            .map_err(BitError::into_error::<Error>)?;
        let cr = reader
            .read_bits(GRAIN_POINT_COUNT_BITS, "num_cr_points")
            .map_err(BitError::into_error::<Error>)? as usize;
        reader
            .skip_bits(
                cr.saturating_mul(GRAIN_POINT_BITS),
                "point_cr_value and point_cr_scaling",
            )
            .map_err(BitError::into_error::<Error>)?;
        (cb, cr)
    };
    reader
        .skip_bits(GRAIN_SCALING_BITS as usize, "grain_scaling_minus_8")
        .map_err(BitError::into_error::<Error>)?;
    let lag = reader
        .read_bits(GRAIN_SCALING_BITS, "ar_coeff_lag")
        .map_err(BitError::into_error::<Error>)? as usize;
    let num_pos_luma = PAIR_COUNT as usize * lag * (lag + 1);
    let num_pos_chroma = num_pos_luma + usize::from(num_y_points > 0);
    reader
        .skip_bits(
            num_pos_luma.saturating_mul(GRAIN_COEFF_BITS),
            "ar_coeffs_y_plus_128",
        )
        .map_err(BitError::into_error::<Error>)?;
    if chroma_from_luma || num_cb_points > 0 {
        reader
            .skip_bits(
                num_pos_chroma.saturating_mul(GRAIN_COEFF_BITS),
                "ar_coeffs_cb_plus_128",
            )
            .map_err(BitError::into_error::<Error>)?;
    }
    if chroma_from_luma || num_cr_points > 0 {
        reader
            .skip_bits(
                num_pos_chroma.saturating_mul(GRAIN_COEFF_BITS),
                "ar_coeffs_cr_plus_128",
            )
            .map_err(BitError::into_error::<Error>)?;
    }
    reader
        .skip_bits(
            GRAIN_SHIFT_BITS,
            "ar_coeff_shift_minus_6 and grain_scale_shift",
        )
        .map_err(BitError::into_error::<Error>)?;
    if num_cb_points > 0 {
        reader
            .skip_bits(CB_PARAM_BITS, "cb_mult, cb_luma_mult, cb_offset")
            .map_err(BitError::into_error::<Error>)?;
    }
    if num_cr_points > 0 {
        reader
            .skip_bits(CB_PARAM_BITS, "cr_mult, cr_luma_mult, cr_offset")
            .map_err(BitError::into_error::<Error>)?;
    }
    reader
        .skip_bits(GRAIN_FLAG_BITS, "overlap_flag and clip_to_restricted_range")
        .map_err(BitError::into_error::<Error>)?;
    Ok(())
}

/// One OBU located in its input, with its typed header and payload.
#[non_exhaustive]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Obu<'a> {
    /// `obu_header()` (§5.3).
    header: ObuHeader,
    /// `obu_size` (§5.3.1): payload bytes including trailing bits.
    obu_size: usize,
    /// The payload bytes (excluding header, extension and size field).
    payload: &'a [u8],
    /// Byte offset of this OBU's first header byte within the walked slice.
    offset: usize,
    /// Temporal unit ordinal; zero in a bare OBU walk.
    temporal_unit: usize,
    /// Frame unit ordinal; zero in a bare OBU walk.
    frame_unit: usize,
}

/// Walk a low-overhead bitstream (§5.2): every OBU carries `obu_has_size_field
/// = 1` and its size as `leb128()`.
pub fn walk_low_overhead<'a>(
    bytes: &'a [u8],
    limits: &Av1Limits,
    findings: &mut Findings,
) -> Vec<Obu<'a>> {
    let mut out = Vec::new();
    let mut at = 0usize;
    let mut unit = 0usize;
    while at < bytes.len() {
        if out.len() >= limits.max_obus || unit >= limits.max_temporal_units {
            if at < bytes.len() {
                findings.push(ParseFinding::obu(at));
            }
            break;
        }
        let start = at;
        let Ok(header) = ObuHeader::parse(&bytes[at..]) else {
            findings.push(ParseFinding::obu(at));
            break;
        };
        at += header.serialized_len();
        let (size, after_size) = if header.has_size_field {
            match read_leb128(bytes, at) {
                Ok((size, _, after)) => (size as usize, after),
                Err(_) => {
                    findings.push(ParseFinding::obu(start));
                    break;
                }
            }
        } else {
            findings.push(ParseFinding::obu(start));
            break;
        };
        if size > limits.max_obu_bytes || after_size.saturating_add(size) > bytes.len() {
            findings.push(ParseFinding::obu(start));
            break;
        }
        if header.obu_type == ObuType::TemporalDelimiter {
            unit += 1;
        }
        out.push(Obu {
            header,
            obu_size: size,
            payload: &bytes[after_size..after_size.saturating_add(size)],
            offset: start,
            temporal_unit: unit,
            frame_unit: 0,
        });
        at = after_size.saturating_add(size);
    }
    out
}

/// Walk an Annex B length-delimited bitstream (§B.2): temporal units, frame
/// units and OBU lengths are `leb128()` values, and OBUs carry
/// `obu_has_size_field = 0` by default.
pub fn walk_annex_b<'a>(
    bytes: &'a [u8],
    limits: &Av1Limits,
    findings: &mut Findings,
) -> Vec<Obu<'a>> {
    let mut out = Vec::new();
    let mut at = 0usize;
    let mut temporal = 0usize;
    while at < bytes.len() {
        if out.len() >= limits.max_obus || temporal >= limits.max_temporal_units {
            findings.push(ParseFinding::obu(at));
            break;
        }
        let Ok((unit_size, _, after_size)) = read_leb128(bytes, at) else {
            findings.push(ParseFinding::obu(at));
            break;
        };
        let unit_start = after_size;
        let unit_end = unit_start.saturating_add(unit_size as usize);
        if unit_end > bytes.len() {
            findings.push(ParseFinding::obu(at));
            break;
        }
        let mut unit_at = unit_start;
        let mut frame_unit = 0usize;
        while unit_at < unit_end {
            let Ok((frame_size, _, after_frame_size)) = read_leb128(bytes, unit_at) else {
                findings.push(ParseFinding::obu(unit_at));
                break;
            };
            let frame_end = after_frame_size.saturating_add(frame_size as usize);
            if frame_end > unit_end {
                findings.push(ParseFinding::obu(unit_at));
                break;
            }
            let mut obu_at = after_frame_size;
            while obu_at < frame_end {
                let Ok((obu_length, _, after_length)) = read_leb128(bytes, obu_at) else {
                    findings.push(ParseFinding::obu(obu_at));
                    break;
                };
                let obu_end = after_length.saturating_add(obu_length as usize);
                if obu_end > frame_end
                    || obu_length > limits.max_obu_bytes as u32
                    || out.len() >= limits.max_obus
                {
                    findings.push(ParseFinding::obu(obu_at));
                    break;
                }
                let Ok(header) = ObuHeader::parse(&bytes[after_length..obu_end]) else {
                    findings.push(ParseFinding::obu(obu_at));
                    break;
                };
                let payload_start = after_length.saturating_add(header.serialized_len());
                let body_start = if header.has_size_field {
                    match read_leb128(&bytes[..obu_end], payload_start) {
                        Ok((_, _, after)) if after <= obu_end => after,
                        _ => {
                            findings.push(ParseFinding::obu(obu_at));
                            break;
                        }
                    }
                } else {
                    payload_start
                };
                out.push(Obu {
                    header,
                    obu_size: obu_end.saturating_sub(body_start),
                    payload: &bytes[body_start..obu_end],
                    offset: obu_at,
                    temporal_unit: temporal,
                    frame_unit,
                });
                obu_at = obu_end;
            }
            unit_at = frame_end;
            frame_unit += 1;
        }
        temporal += 1;
        at = unit_end;
    }
    out
}

/// Byte ranges of the `decode_tile()` structures in a `tile_group_obu()`
/// (§5.11.1), relative to the start of its payload.
#[non_exhaustive]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TileGroupLayout {
    /// Bytes before the first tile's data (including the tile-group header
    /// and the per-tile size fields).
    clear_prefix: usize,
    /// One `(offset, length)` pair per `decode_tile()`, in tile order.
    tiles: Vec<(usize, usize)>,
}

impl TileGroupLayout {
    /// Parse the tile-group header and tile sizes, never the tile data.
    ///
    /// `payload` is an `OBU_TILE_GROUP` payload, or the bytes after the frame
    /// header of an `OBU_FRAME`; `header_bits` is the bit offset of the first
    /// tile-group bit when the two share a payload.
    pub fn parse(
        payload: &[u8],
        tile_info: &TileInfo,
        header_bits: usize,
        limits: &Av1Limits,
    ) -> Result<Self> {
        let mut reader =
            BitReader::starting_at(payload, header_bits).map_err(BitError::into_error::<Error>)?;
        let num_tiles = tile_info.num_tiles() as usize;
        if num_tiles == 0 || num_tiles > limits.max_tiles {
            return Err(Error::InvalidInput("tile count exceeds caller limit"));
        }
        let (tg_start, tg_end) = if num_tiles > 1
            && reader
                .read_bool("tile_start_and_end_present_flag")
                .map_err(BitError::into_error::<Error>)?
        {
            let bits = tile_info.cols_log2 + tile_info.rows_log2;
            let start = reader
                .read_bits(bits, "tg_start")
                .map_err(BitError::into_error::<Error>)? as usize;
            let end = reader
                .read_bits(bits, "tg_end")
                .map_err(BitError::into_error::<Error>)? as usize;
            if end >= num_tiles || start > end {
                return Err(Error::InvalidValue(InvalidValue::new(
                    "tg_end",
                    end as u64,
                    "a valid tile index",
                )));
            }
            (start, end)
        } else {
            (0, num_tiles - 1)
        };
        reader.align_to_byte();
        let mut cursor = reader.bits_read() / AV1_BITS_PER_BYTE;
        let mut tiles = Vec::new();
        for index in tg_start..=tg_end {
            let last = index == tg_end;
            let size = if last {
                payload.len().saturating_sub(cursor)
            } else {
                let width = tile_info
                    .tile_size_bytes
                    .ok_or(Error::InvalidInput("missing TileSizeBytes"))?
                    as usize;
                if cursor.saturating_add(width) > payload.len() {
                    return Err(Error::from(BufferTooShort::new(
                        width,
                        payload.len().saturating_sub(cursor),
                        "tile_size_minus_1",
                    )));
                }
                let mut bytes = 0usize;
                for offset in 0..width {
                    bytes |= usize::from(payload[cursor + offset]) << (offset * AV1_BITS_PER_BYTE);
                }
                cursor += width;
                bytes.saturating_add(1)
            };
            if cursor.saturating_add(size) > payload.len() {
                return Err(Error::from(BufferTooShort::new(
                    size,
                    payload.len().saturating_sub(cursor),
                    "decode_tile",
                )));
            }
            tiles.push((cursor, size));
            cursor += size;
        }
        Ok(Self {
            clear_prefix: reader.bits_read() / AV1_BITS_PER_BYTE,
            tiles,
        })
    }
}

/// What one temporal unit contributes to a random-access decision (§7.4,
/// §7.5).
#[non_exhaustive]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TemporalUnitFacts {
    /// At least one `OBU_TEMPORAL_DELIMITER` was present.
    has_temporal_delimiter: bool,
    /// An `OBU_FRAME_HEADER` or `OBU_FRAME` with `show_existing_frame = 1` was
    /// present.
    show_existing_frame: bool,
    /// A visible key frame was coded in this unit.
    has_shown_key_frame: bool,
    /// A frame header appeared in this unit.
    has_frame: bool,
    /// A key frame was coded in this unit (shown or not).
    has_key_frame: bool,
}

impl TemporalUnitFacts {
    /// §7.4/§7.5: a temporal unit is a random access point when it starts
    /// with a shown key frame or with a `show_existing_frame` that names a
    /// key frame in a refresh slot.
    pub fn is_random_access_point(&self) -> bool {
        self.has_shown_key_frame || (self.show_existing_frame && self.has_key_frame)
    }
}

/// Classify temporal units of a walk, tracking which refresh slots hold key
/// frames as frames are coded (§7.4).
pub fn classify_temporal_units(
    obus: &[Obu<'_>],
    sequence: &SequenceHeader,
    limits: &Av1Limits,
) -> Result<Vec<TemporalUnitFacts>> {
    let mut facts: Vec<TemporalUnitFacts> = Vec::new();
    let mut slot_is_key = [false; NUM_REF_FRAMES];
    let mut seen_unit = None;
    for obu in obus {
        let unit = obu.temporal_unit;
        if seen_unit != Some(unit) {
            if facts.len() >= limits.max_temporal_units {
                return Err(Error::InvalidInput("temporal units exceed caller limit"));
            }
            facts.push(TemporalUnitFacts {
                has_temporal_delimiter: false,
                show_existing_frame: false,
                has_shown_key_frame: false,
                has_frame: false,
                has_key_frame: false,
            });
            seen_unit = Some(unit);
        }
        let current = facts
            .last_mut()
            .ok_or(Error::InvalidInput("empty temporal unit"))?;
        match obu.header.obu_type {
            ObuType::TemporalDelimiter => current.has_temporal_delimiter = true,
            ObuType::FrameHeader | ObuType::RedundantFrameHeader | ObuType::Frame => {
                current.has_frame = true;
                let mut reader = BitReader::new(obu.payload);
                let (show_existing, frame_type, show_frame) = if sequence
                    .reduced_still_picture_header
                {
                    (false, Some(FrameType::Key), true)
                } else if reader
                    .read_bool("show_existing_frame")
                    .map_err(BitError::into_error::<Error>)?
                {
                    (true, None, true)
                } else {
                    let kind = FrameType::from_wire(
                        reader
                            .read_bits(FRAME_TYPE_BITS, "frame_type")
                            .map_err(BitError::into_error::<Error>)? as u8,
                    );
                    let shown = reader
                        .read_bool("show_frame")
                        .map_err(BitError::into_error::<Error>)?;
                    (false, Some(kind), shown)
                };
                if show_existing {
                    current.show_existing_frame = true;
                    current.has_key_frame = slot_is_key.iter().any(|is_key| *is_key);
                } else if frame_type == Some(FrameType::Key) {
                    current.has_key_frame = true;
                    current.has_shown_key_frame |= show_frame;
                    slot_is_key.fill(true);
                } else {
                    slot_is_key.fill(false);
                }
            }
            _ => {}
        }
    }
    Ok(facts)
}

impl ObuExtension {
    /// Accessor for the `temporal_id` field.
    #[must_use]
    pub const fn temporal_id(&self) -> u8 {
        self.temporal_id
    }
    /// Accessor for the `spatial_id` field.
    #[must_use]
    pub const fn spatial_id(&self) -> u8 {
        self.spatial_id
    }
    /// Accessor for the `reserved` field.
    #[must_use]
    pub const fn reserved(&self) -> u8 {
        self.reserved
    }
}

impl ObuHeader {
    /// Accessor for the `forbidden_bit` field.
    #[must_use]
    pub const fn forbidden_bit(&self) -> u8 {
        self.forbidden_bit
    }
    /// Accessor for the `obu_type` field.
    #[must_use]
    pub const fn obu_type(&self) -> ObuType {
        self.obu_type
    }
    /// Accessor for the `extension_flag` field.
    #[must_use]
    pub const fn extension_flag(&self) -> bool {
        self.extension_flag
    }
    /// Accessor for the `has_size_field` field.
    #[must_use]
    pub const fn has_size_field(&self) -> bool {
        self.has_size_field
    }
    /// Accessor for the `reserved_bit` field.
    #[must_use]
    pub const fn reserved_bit(&self) -> u8 {
        self.reserved_bit
    }
    /// Accessor for the `extension` field.
    #[must_use]
    pub const fn extension(&self) -> Option<ObuExtension> {
        self.extension
    }
}

impl TimingInfo {
    /// Accessor for the `num_units_in_display_tick` field.
    #[must_use]
    pub const fn num_units_in_display_tick(&self) -> u32 {
        self.num_units_in_display_tick
    }
    /// Accessor for the `time_scale` field.
    #[must_use]
    pub const fn time_scale(&self) -> u32 {
        self.time_scale
    }
    /// Accessor for the `equal_picture_interval` field.
    #[must_use]
    pub const fn equal_picture_interval(&self) -> bool {
        self.equal_picture_interval
    }
    /// Accessor for the `num_ticks_per_picture_minus_1` field.
    #[must_use]
    pub const fn num_ticks_per_picture_minus_1(&self) -> Option<u32> {
        self.num_ticks_per_picture_minus_1
    }
}

impl OperatingPoint {
    /// Accessor for the `idc` field.
    #[must_use]
    pub const fn idc(&self) -> u16 {
        self.idc
    }
    /// Accessor for the `level_idx` field.
    #[must_use]
    pub const fn level_idx(&self) -> u8 {
        self.level_idx
    }
    /// Accessor for the `tier` field.
    #[must_use]
    pub const fn tier(&self) -> u8 {
        self.tier
    }
    /// Accessor for the `initial_display_delay_minus_1` field.
    #[must_use]
    pub const fn initial_display_delay_minus_1(&self) -> Option<u8> {
        self.initial_display_delay_minus_1
    }
}

impl ColorConfig {
    /// Accessor for the `bit_depth` field.
    #[must_use]
    pub const fn bit_depth(&self) -> u8 {
        self.bit_depth
    }
    /// Accessor for the `mono_chrome` field.
    #[must_use]
    pub const fn mono_chrome(&self) -> bool {
        self.mono_chrome
    }
    /// Accessor for the `color_primaries` field.
    #[must_use]
    pub const fn color_primaries(&self) -> ColourPrimaries {
        self.color_primaries
    }
    /// Accessor for the `transfer_characteristics` field.
    #[must_use]
    pub const fn transfer_characteristics(&self) -> TransferCharacteristics {
        self.transfer_characteristics
    }
    /// Accessor for the `matrix_coefficients` field.
    #[must_use]
    pub const fn matrix_coefficients(&self) -> MatrixCoefficients {
        self.matrix_coefficients
    }
    /// Accessor for the `color_range` field.
    #[must_use]
    pub const fn color_range(&self) -> u8 {
        self.color_range
    }
    /// Accessor for the `subsampling_x` field.
    #[must_use]
    pub const fn subsampling_x(&self) -> u8 {
        self.subsampling_x
    }
    /// Accessor for the `subsampling_y` field.
    #[must_use]
    pub const fn subsampling_y(&self) -> u8 {
        self.subsampling_y
    }
    /// Accessor for the `chroma_sample_position` field.
    #[must_use]
    pub const fn chroma_sample_position(&self) -> Option<u8> {
        self.chroma_sample_position
    }
    /// Accessor for the `separate_uv_delta_q` field.
    #[must_use]
    pub const fn separate_uv_delta_q(&self) -> bool {
        self.separate_uv_delta_q
    }
}

impl SequenceHeader {
    /// Accessor for the `seq_profile` field.
    #[must_use]
    pub const fn seq_profile(&self) -> u8 {
        self.seq_profile
    }
    /// Accessor for the `still_picture` field.
    #[must_use]
    pub const fn still_picture(&self) -> bool {
        self.still_picture
    }
    /// Accessor for the `reduced_still_picture_header` field.
    #[must_use]
    pub const fn reduced_still_picture_header(&self) -> bool {
        self.reduced_still_picture_header
    }
    /// Accessor for the `timing_info` field.
    #[must_use]
    pub const fn timing_info(&self) -> Option<TimingInfo> {
        self.timing_info
    }
    /// Accessor for the `decoder_model` field.
    #[must_use]
    pub const fn decoder_model(&self) -> Option<DecoderModelInfo> {
        self.decoder_model
    }
    /// Accessor for the `operating_points` field.
    #[must_use]
    pub fn operating_points(&self) -> &[OperatingPoint] {
        &self.operating_points
    }
    /// Accessor for the `max_frame_width` field.
    #[must_use]
    pub const fn max_frame_width(&self) -> u32 {
        self.max_frame_width
    }
    /// Accessor for the `max_frame_height` field.
    #[must_use]
    pub const fn max_frame_height(&self) -> u32 {
        self.max_frame_height
    }
    /// Accessor for the `color_config` field.
    #[must_use]
    pub const fn color_config(&self) -> ColorConfig {
        self.color_config
    }
    /// Accessor for the `film_grain_params_present` field.
    #[must_use]
    pub const fn film_grain_params_present(&self) -> bool {
        self.film_grain_params_present
    }
    /// Accessor for the `frame_id_numbers_present` field.
    #[must_use]
    pub const fn frame_id_numbers_present(&self) -> bool {
        self.frame_id_numbers_present
    }
    /// Accessor for the `use_128x128_superblock` field.
    #[must_use]
    pub const fn use_128x128_superblock(&self) -> bool {
        self.use_128x128_superblock
    }
    /// Accessor for the `order_hint_bits` field.
    #[must_use]
    pub const fn order_hint_bits(&self) -> u32 {
        self.order_hint_bits
    }
    /// Accessor for the `enable_ref_frame_mvs` field.
    #[must_use]
    pub const fn enable_ref_frame_mvs(&self) -> bool {
        self.enable_ref_frame_mvs
    }
    /// Accessor for the `enable_warped_motion` field.
    #[must_use]
    pub const fn enable_warped_motion(&self) -> bool {
        self.enable_warped_motion
    }
    /// Accessor for the `enable_cdef` field.
    #[must_use]
    pub const fn enable_cdef(&self) -> bool {
        self.enable_cdef
    }
    /// Accessor for the `enable_restoration` field.
    #[must_use]
    pub const fn enable_restoration(&self) -> bool {
        self.enable_restoration
    }
    /// Accessor for the `decoder_model_info_present` field.
    #[must_use]
    pub const fn decoder_model_info_present(&self) -> bool {
        self.decoder_model_info_present
    }
    /// Accessor for the `equal_picture_interval` field.
    #[must_use]
    pub const fn equal_picture_interval(&self) -> bool {
        self.equal_picture_interval
    }
    /// Accessor for the `buffer_removal_time_length_minus_1` field.
    #[must_use]
    pub const fn buffer_removal_time_length_minus_1(&self) -> u8 {
        self.buffer_removal_time_length_minus_1
    }
    /// Accessor for the `frame_id_bits` field.
    #[must_use]
    pub const fn frame_id_bits(&self) -> u32 {
        self.frame_id_bits
    }
    /// Accessor for the `enable_intra_edge_filter` field.
    #[must_use]
    pub const fn enable_intra_edge_filter(&self) -> bool {
        self.enable_intra_edge_filter
    }
    /// Accessor for the `enable_superres` field.
    #[must_use]
    pub const fn enable_superres(&self) -> bool {
        self.enable_superres
    }
}

impl DecoderModelInfo {
    /// Accessor for the `buffer_delay_length_minus_1` field.
    #[must_use]
    pub const fn buffer_delay_length_minus_1(&self) -> u8 {
        self.buffer_delay_length_minus_1
    }
    /// Accessor for the `num_units_in_decoding_tick` field.
    #[must_use]
    pub const fn num_units_in_decoding_tick(&self) -> u32 {
        self.num_units_in_decoding_tick
    }
    /// Accessor for the `buffer_removal_time_length_minus_1` field.
    #[must_use]
    pub const fn buffer_removal_time_length_minus_1(&self) -> u8 {
        self.buffer_removal_time_length_minus_1
    }
    /// Accessor for the `frame_presentation_time_length_minus_1` field.
    #[must_use]
    pub const fn frame_presentation_time_length_minus_1(&self) -> u8 {
        self.frame_presentation_time_length_minus_1
    }
}

impl FrameHeader {
    /// Accessor for the `show_existing_frame` field.
    #[must_use]
    pub const fn show_existing_frame(&self) -> bool {
        self.show_existing_frame
    }
    /// Accessor for the `frame_to_show_map_idx` field.
    #[must_use]
    pub const fn frame_to_show_map_idx(&self) -> Option<u8> {
        self.frame_to_show_map_idx
    }
    /// Accessor for the `frame_type` field.
    #[must_use]
    pub const fn frame_type(&self) -> Option<FrameType> {
        self.frame_type
    }
    /// Accessor for the `show_frame` field.
    #[must_use]
    pub const fn show_frame(&self) -> bool {
        self.show_frame
    }
    /// Accessor for the `frame_width` field.
    #[must_use]
    pub const fn frame_width(&self) -> u32 {
        self.frame_width
    }
    /// Accessor for the `frame_height` field.
    #[must_use]
    pub const fn frame_height(&self) -> u32 {
        self.frame_height
    }
    /// Accessor for the `refresh_frame_flags` field.
    #[must_use]
    pub const fn refresh_frame_flags(&self) -> u8 {
        self.refresh_frame_flags
    }
    /// Accessor for the `tile_info` field.
    #[must_use]
    pub const fn tile_info(&self) -> TileInfo {
        self.tile_info
    }
    /// Accessor for the `header_bits` field.
    #[must_use]
    pub const fn header_bits(&self) -> usize {
        self.header_bits
    }
}

impl TileInfo {
    /// Accessor for the `columns` field.
    #[must_use]
    pub const fn columns(&self) -> u32 {
        self.columns
    }
    /// Accessor for the `rows` field.
    #[must_use]
    pub const fn rows(&self) -> u32 {
        self.rows
    }
    /// Accessor for the `cols_log2` field.
    #[must_use]
    pub const fn cols_log2(&self) -> u32 {
        self.cols_log2
    }
    /// Accessor for the `rows_log2` field.
    #[must_use]
    pub const fn rows_log2(&self) -> u32 {
        self.rows_log2
    }
    /// Accessor for the `context_update_tile_id` field.
    #[must_use]
    pub const fn context_update_tile_id(&self) -> u32 {
        self.context_update_tile_id
    }
    /// Accessor for the `tile_size_bytes` field.
    #[must_use]
    pub const fn tile_size_bytes(&self) -> Option<u32> {
        self.tile_size_bytes
    }
}

impl<'a> Obu<'a> {
    /// Accessor for the `header` field.
    #[must_use]
    pub const fn header(&self) -> ObuHeader {
        self.header
    }
    /// Accessor for the `obu_size` field.
    #[must_use]
    pub const fn obu_size(&self) -> usize {
        self.obu_size
    }
    /// Accessor for the `payload` field.
    #[must_use]
    pub const fn payload(&self) -> &'a [u8] {
        self.payload
    }
    /// Accessor for the `offset` field.
    #[must_use]
    pub const fn offset(&self) -> usize {
        self.offset
    }
    /// Accessor for the `temporal_unit` field.
    #[must_use]
    pub const fn temporal_unit(&self) -> usize {
        self.temporal_unit
    }
    /// Accessor for the `frame_unit` field.
    #[must_use]
    pub const fn frame_unit(&self) -> usize {
        self.frame_unit
    }
}

impl TileGroupLayout {
    /// Accessor for the `clear_prefix` field.
    #[must_use]
    pub const fn clear_prefix(&self) -> usize {
        self.clear_prefix
    }
    /// Accessor for the `tiles` field.
    #[must_use]
    pub fn tiles(&self) -> &[(usize, usize)] {
        &self.tiles
    }
}

impl TemporalUnitFacts {
    /// Accessor for the `has_temporal_delimiter` field.
    #[must_use]
    pub const fn has_temporal_delimiter(&self) -> bool {
        self.has_temporal_delimiter
    }
    /// Accessor for the `show_existing_frame` field.
    #[must_use]
    pub const fn show_existing_frame(&self) -> bool {
        self.show_existing_frame
    }
    /// Accessor for the `has_shown_key_frame` field.
    #[must_use]
    pub const fn has_shown_key_frame(&self) -> bool {
        self.has_shown_key_frame
    }
    /// Accessor for the `has_frame` field.
    #[must_use]
    pub const fn has_frame(&self) -> bool {
        self.has_frame
    }
    /// Accessor for the `has_key_frame` field.
    #[must_use]
    pub const fn has_key_frame(&self) -> bool {
        self.has_key_frame
    }
}

impl Av1Limits {
    /// Accessor for the `max_obus` field.
    #[must_use]
    pub const fn max_obus(&self) -> usize {
        self.max_obus
    }
    /// Accessor for the `max_obu_bytes` field.
    #[must_use]
    pub const fn max_obu_bytes(&self) -> usize {
        self.max_obu_bytes
    }
    /// Accessor for the `max_operating_points` field.
    #[must_use]
    pub const fn max_operating_points(&self) -> usize {
        self.max_operating_points
    }
    /// Accessor for the `max_tiles` field.
    #[must_use]
    pub const fn max_tiles(&self) -> usize {
        self.max_tiles
    }
    /// Accessor for the `max_temporal_units` field.
    #[must_use]
    pub const fn max_temporal_units(&self) -> usize {
        self.max_temporal_units
    }
}

impl SequenceHeader {
    /// `seq_force_screen_content_tools` (§5.5.1).
    #[must_use]
    pub const fn force_screen_content_tools(&self) -> u8 {
        self.force_screen_content_tools
    }

    /// `seq_force_integer_mv` (§5.5.1).
    #[must_use]
    pub const fn force_integer_mv(&self) -> u8 {
        self.force_integer_mv
    }
}
