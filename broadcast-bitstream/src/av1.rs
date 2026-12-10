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
//! and Annex B (length-delimited format).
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
/// Width of a `leb128()` chunk (§4.10.5).
const LEB128_CHUNK_BITS: u32 = 7;
/// Maximum `leb128()` byte count (§4.10.5).
const LEB128_MAX_BYTES: usize = 8;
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
/// `MaxPicSize` of levels 4.0 and 4.1 (Annex A.3 level table), the Embedded preset.
const MAX_PIC_SIZE_HD_LEVELS: usize = 2_359_296;
/// `MaxPicSize` of levels 5.0 to 5.3 (Annex A.3 level table), the Device preset.
const MAX_PIC_SIZE_UHD_LEVELS: usize = 8_912_896;
/// `MaxPicSize` of levels 6.0 to 6.3 (Annex A.3 level table), the largest
/// defined, for the Server and Headend presets.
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
            max_obu_bytes: profile.select(
                largest_frame_bytes(MAX_PIC_SIZE_HD_LEVELS),
                largest_frame_bytes(MAX_PIC_SIZE_UHD_LEVELS),
                largest_frame_bytes(MAX_PIC_SIZE_TOP_LEVELS),
                largest_frame_bytes(MAX_PIC_SIZE_TOP_LEVELS),
            ),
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

/// Read one `leb128()` (§4.10.5) from bytes at `offset`.
///
/// Returns the value, the number of encoded bytes and the offset after them.
/// Reading stops after eight bytes whatever the eighth byte's continuation
/// bit (§4.10.5); a value above `2^32-1` is a typed error, never a panic.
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
            break;
        }
    }
    let value = u32::try_from(value).map_err(|_| {
        Error::from(InvalidValue::new(
            "leb128 value",
            value,
            "less than or equal to 0xFFFF_FFFF",
        ))
    })?;
    Ok((value, count, offset.saturating_add(count)))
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
            OBU_HEADER_WITH_EXTENSION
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
            first |= 1 << HAS_SIZE_FIELD_SHIFT;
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
    /// `decoder_model_present_for_this_op[i]`, `f(1)`.
    decoder_model_present: bool,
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
    /// Number of bits in `current_frame_id`, `idLen` (§5.9.2).
    frame_id_bits: u32,
    /// `delta_frame_id_length_minus_2` (§5.5.1).
    delta_frame_id_length_minus_2: u8,
    /// `frame_width_bits_minus_1 + 1` (§5.5.1).
    frame_width_bits: u32,
    /// `frame_height_bits_minus_1 + 1` (§5.5.1).
    frame_height_bits: u32,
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
const PROFILE_PROFESSIONAL: u8 = 2;
/// `seq_profile` whose chroma is 4:4:4 (§5.5.2).
const PROFILE_HIGH: u8 = 1;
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
                decoder_model_present: false,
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
                let mut decoder_model_present = false;
                if decoder_model.is_some() {
                    let present = reader
                        .read_bool("decoder_model_present_for_this_op")
                        .map_err(BitError::into_error::<Error>)?;
                    decoder_model_present = present;
                    if present {
                        let n = decoder_model
                            .ok_or(Error::InvalidInput("missing decoder model"))?
                            .buffer_delay_length_minus_1
                            .saturating_add(1);
                        reader
                            .skip_bits(
                                n.saturating_mul(OPERATING_PARAM_DELAYS).saturating_add(1) as usize,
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
                    decoder_model_present,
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
        let (mut id_bits, mut delta_frame_id_length_minus_2) = (0u32, 0u8);
        if frame_id_numbers_present {
            let delta = read_field(
                &mut reader,
                DELTA_FRAME_ID_LENGTH_BITS,
                "delta_frame_id_length_minus_2",
            )?;
            let additional = read_field(
                &mut reader,
                SMALL_LENGTH_BITS,
                "additional_frame_id_length_minus_1",
            )?;
            delta_frame_id_length_minus_2 = delta as u8;
            id_bits = delta + additional + FRAME_ID_LENGTH_EXTRA;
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
        let (mut force_tools, mut force_integer_mv) = (SELECT_TOOLS, SELECT_TOOLS);
        if !reduced {
            reader
                .skip_bits(
                    COMPOUND_TOOL_FLAGS,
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
                SELECT_TOOLS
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
                    .read_bits(SMALL_LENGTH_BITS, "order_hint_bits_minus_1")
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
            delta_frame_id_length_minus_2,
            frame_width_bits: width_bits,
            frame_height_bits: height_bits,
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
    let bit_depth = if seq_profile == PROFILE_PROFESSIONAL && high_bitdepth {
        let twelve_bit = reader
            .read_bool("twelve_bit")
            .map_err(BitError::into_error::<Error>)?;
        if twelve_bit {
            DEPTH_EXTENDED
        } else {
            DEPTH_HIGH
        }
    } else if seq_profile <= PROFILE_PROFESSIONAL {
        if high_bitdepth {
            DEPTH_HIGH
        } else {
            DEPTH_STANDARD
        }
    } else {
        return Err(Error::Unsupported("seq_profile above 2"));
    };
    let mono_chrome = if seq_profile == PROFILE_HIGH {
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
    } else if seq_profile == PROFILE_HIGH {
        (0, 0)
    } else if bit_depth == DEPTH_EXTENDED {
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

    /// Build a frame type from its two-bit wire value.
    pub fn from_wire(code: u8) -> Self {
        match code {
            0 => Self::Key,
            1 => Self::Inter,
            2 => Self::IntraOnly,
            _ => Self::Switch,
        }
    }

    fn is_intra(self) -> bool {
        matches!(self, Self::Key | Self::IntraOnly)
    }
}

broadcast_core::impl_spec_display!(FrameType);

/// `NUM_REF_FRAMES` (§3).
const NUM_REF_FRAMES: usize = 8;
/// `REFS_PER_FRAME` (§3).
const REFS_PER_FRAME: usize = 7;
/// `TOTAL_REFS_PER_FRAME` (§3).
const TOTAL_REFS_PER_FRAME: usize = 8;
/// `PRIMARY_REF_NONE` (§3).
const PRIMARY_REF_NONE: u8 = 7;
/// `allFrames = (1 << NUM_REF_FRAMES) - 1` (§5.9.2).
const ALL_FRAMES: u8 = u8::MAX;
/// `MAX_SEGMENTS` (§3).
const MAX_SEGMENTS: usize = 8;
/// `SEG_LVL_MAX` (§3).
const SEG_LVL_MAX: usize = 8;
/// `SEG_LVL_ALT_Q` (§3).
const SEG_LVL_ALT_Q: usize = 0;
/// `MAX_LOOP_FILTER` (§3).
const MAX_LOOP_FILTER: i32 = 63;
/// Largest quantizer index, the upper bound of `get_qindex` (§7.12.2).
const QINDEX_RANGE_TOP: i32 = 255;
/// `Segmentation_Feature_Bits` (§5.9.14).
const SEGMENTATION_FEATURE_BITS: [u32; SEG_LVL_MAX] = [8, 6, 6, 6, 6, 3, 0, 0];
/// `Segmentation_Feature_Signed` (§5.9.14).
const SEGMENTATION_FEATURE_SIGNED: [bool; SEG_LVL_MAX] =
    [true, true, true, true, true, false, false, false];
/// `Segmentation_Feature_Max` (§5.9.14).
const SEGMENTATION_FEATURE_MAX: [i32; SEG_LVL_MAX] = [
    QINDEX_RANGE_TOP,
    MAX_LOOP_FILTER,
    MAX_LOOP_FILTER,
    MAX_LOOP_FILTER,
    MAX_LOOP_FILTER,
    7,
    0,
    0,
];
/// `MAX_TILE_WIDTH` (§3).
const MAX_TILE_WIDTH: u32 = 4096;
/// `MAX_TILE_AREA` (§3).
const MAX_TILE_AREA: u32 = 4096 * 2304;
/// `MAX_TILE_COLS` (§3).
const MAX_TILE_COLS: u32 = 64;
/// `MAX_TILE_ROWS` (§3).
const MAX_TILE_ROWS: u32 = 64;
/// `SUPERRES_NUM` (§3).
const SUPERRES_NUM: u32 = 8;
/// `SUPERRES_DENOM_MIN` (§3).
const SUPERRES_DENOM_MIN: u32 = 9;
/// `SUPERRES_DENOM_BITS` (§3).
const SUPERRES_DENOM_BITS: u32 = 3;
/// `WARPEDMODEL_PREC_BITS` (§3).
const WARPEDMODEL_PREC_BITS: u32 = 16;
/// `GM_ABS_ALPHA_BITS` (§3).
const GM_ABS_ALPHA_BITS: u32 = 12;
/// `GM_ALPHA_PREC_BITS` (§3).
const GM_ALPHA_PREC_BITS: u32 = 15;
/// `GM_ABS_TRANS_ONLY_BITS` (§3).
const GM_ABS_TRANS_ONLY_BITS: u32 = 9;
/// `GM_TRANS_ONLY_PREC_BITS` (§3).
const GM_TRANS_ONLY_PREC_BITS: u32 = 3;
/// `GM_ABS_TRANS_BITS` (§3).
const GM_ABS_TRANS_BITS: u32 = 12;
/// `GM_TRANS_PREC_BITS` (§3).
const GM_TRANS_PREC_BITS: u32 = 6;
/// Entries of one `gm_params[ref]` row (§5.9.24).
const GM_PARAM_COUNT: usize = 6;
/// `gm_params` entries per matrix row; `idx % 3 == 2` is a diagonal entry (§5.9.25).
const GM_ROW_LENGTH: usize = 3;
/// Column of the diagonal entry within a `gm_params` row (§5.9.25).
const GM_DIAGONAL_COLUMN: usize = 2;
/// The translation entries are `gm_params[ref][0..2]` (§5.9.25).
const GM_TRANSLATION_ENTRIES: usize = 2;
/// `gm_params` index pairs read for `ROTZOOM` and above, then `AFFINE` (§5.9.24).
const GM_ROTZOOM_ENTRIES: [usize; 2] = [2, 3];
/// `gm_params` indices read only for `AFFINE` (§5.9.24).
const GM_AFFINE_ENTRIES: [usize; 2] = [4, 5];
/// `GmType` `TRANSLATION` (§3).
const GM_TRANSLATION: u8 = 1;
/// `GmType` `ROTZOOM` (§3).
const GM_ROTZOOM: u8 = 2;
/// `GmType` `AFFINE` (§3).
const GM_AFFINE: u8 = 3;
/// `k` of `decode_subexp` (§5.9.28).
const SUBEXP_K: u32 = 3;
/// `numSyms <= mk + 3 * a` ends a `decode_subexp` (§5.9.28).
const SUBEXP_FINAL_SPAN: u32 = 3;
/// `loop_filter_ref_deltas` after `setup_past_independence` (§6.8.2) and the
/// lossless/intrabc branch of `loop_filter_params` (§5.9.11), in
/// `INTRA_FRAME..ALTREF_FRAME` order.
const LOOP_FILTER_DEFAULT_REF_DELTAS: [i8; TOTAL_REFS_PER_FRAME] = [1, 0, 0, 0, -1, 0, -1, -1];
/// Entries of `loop_filter_mode_deltas` (§5.9.11).
const LOOP_FILTER_MODE_DELTAS: usize = 2;
/// Width of `frame_type` (§5.9.2).
const FRAME_TYPE_BITS: u32 = 2;
/// Width of `frame_to_show_map_idx`, `primary_ref_frame`, `ref_frame_idx`,
/// `last_frame_idx`, `gold_frame_idx` and `film_grain_params_ref_idx` (§5.9.2).
const REF_INDEX_BITS: u32 = 3;
/// Width of `refresh_frame_flags` (§5.9.2).
const REFRESH_FLAGS_BITS: u32 = 8;
/// Width of `render_width_minus_1` / `render_height_minus_1` (§5.9.6).
const RENDER_SIZE_BITS: u32 = 16;
/// Width of `interpolation_filter` (§5.9.10).
const INTERPOLATION_FILTER_BITS: u32 = 2;
/// Width of `base_q_idx` (§5.9.12).
const BASE_Q_IDX_BITS: u32 = 8;
/// Width of `qm_y`, `qm_u`, `qm_v` (§5.9.12).
const QM_LEVEL_BITS: u32 = 4;
/// Width of `delta_q` and of the loop filter deltas, `su(1+6)` (§5.9.11, §5.9.13).
const SIGNED_DELTA_BITS: u32 = 7;
/// Width of `delta_q_res` and `delta_lf_res` (§5.9.17, §5.9.18).
const DELTA_RES_BITS: u32 = 2;
/// Width of `loop_filter_level[i]` (§5.9.11).
const LOOP_FILTER_LEVEL_BITS: u32 = 6;
/// Width of `loop_filter_sharpness` (§5.9.11).
const LOOP_FILTER_SHARPNESS_BITS: u32 = 3;
/// Width of `cdef_damping_minus_3` and `cdef_bits` (§5.9.19).
const CDEF_PARAM_BITS: u32 = 2;
/// Width of `cdef_*_pri_strength` (§5.9.19).
const CDEF_PRI_STRENGTH_BITS: u32 = 4;
/// Width of `cdef_*_sec_strength` (§5.9.19).
const CDEF_SEC_STRENGTH_BITS: u32 = 2;
/// Width of `lr_type` (§5.9.20).
const LR_TYPE_BITS: u32 = 2;
/// Width of `tile_size_bytes_minus_1` (§5.9.15).
const TILE_SIZE_BYTES_BITS: u32 = 2;
/// `MiCols = 2 * ((FrameWidth + 7) >> 3)` (§5.9.9): frames align to 8 samples.
const MI_ALIGN_LOG2: u32 = 3;
/// `sbShift` with 128x128 superblocks (§5.9.15).
const SB128_MI_SHIFT: u32 = 5;
/// `sbShift` with 64x64 superblocks (§5.9.15).
const SB64_MI_SHIFT: u32 = 4;
/// `sbSize = sbShift + 2`: an MI unit is 4 samples (§5.9.15).
const MI_SIZE_LOG2: u32 = 2;
/// Shift of `operating_point_idc` spatial bits: `spatial_id + 8` (§5.9.2).
const OPERATING_POINT_SPATIAL_SHIFT: u32 = 8;
/// Width of `grain_seed` (§5.9.30).
const GRAIN_SEED_BITS: u32 = 16;
/// Width of `num_y_points`, `num_cb_points`, `num_cr_points` (§5.9.30).
const GRAIN_POINT_COUNT_BITS: u32 = 4;
/// Width of one `point_*_value` plus `point_*_scaling` pair (§5.9.30).
const GRAIN_POINT_BITS: usize = 16;
/// Width of `grain_scaling_minus_8`, `ar_coeff_lag`, `ar_coeff_shift_minus_6`
/// and `grain_scale_shift` (§5.9.30).
const GRAIN_PARAM_BITS: u32 = 2;
/// Width of one `ar_coeffs_*_plus_128` (§5.9.30).
const GRAIN_COEFF_BITS: usize = 8;
/// Width of `cb_mult` + `cb_luma_mult` + `cb_offset` (and the `cr_` trio) (§5.9.30).
const GRAIN_CHROMA_MULT_BITS: usize = 25;

fn read_flag(reader: &mut BitReader<'_>, what: &'static str) -> Result<bool> {
    reader
        .read_bool(what)
        .map_err(BitError::into_error::<Error>)
}

fn read_field(reader: &mut BitReader<'_>, width: u32, what: &'static str) -> Result<u32> {
    let value = reader
        .read_bits(width, what)
        .map_err(BitError::into_error::<Error>)?;
    u32::try_from(value).map_err(|_| Error::from(InvalidValue::new(what, value, "a 32-bit field")))
}

fn skip_field(reader: &mut BitReader<'_>, width: usize, what: &'static str) -> Result<()> {
    reader
        .skip_bits(width, what)
        .map_err(BitError::into_error::<Error>)
}

/// `su(n)` (§4.10.6).
fn read_su(reader: &mut BitReader<'_>, width: u32, what: &'static str) -> Result<i32> {
    let value = i64::from(read_field(reader, width, what)?);
    let sign = 1i64 << width.saturating_sub(1);
    let signed = if value & sign != 0 {
        value - (sign << 1)
    } else {
        value
    };
    Ok(signed as i32)
}

/// Why a frame-header read stopped before its end.
enum Halt {
    /// The bitstream is malformed or truncated.
    Failed(Error),
    /// The next syntax element depends on reference state the caller's
    /// [`DecoderState`] does not hold.
    Unknown,
}

impl From<Error> for Halt {
    fn from(error: Error) -> Self {
        Self::Failed(error)
    }
}

type Step<T> = core::result::Result<T, Halt>;

fn known<T>(value: Option<T>) -> Step<T> {
    value.ok_or(Halt::Unknown)
}

/// The frame size facts of §5.9.5 to §5.9.8.
#[non_exhaustive]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FrameSize {
    /// `FrameWidth`, after superres downscaling (§5.9.8).
    frame_width: u32,
    /// `FrameHeight` (§5.9.5).
    frame_height: u32,
    /// `UpscaledWidth` (§5.9.8).
    upscaled_width: u32,
    /// `RenderWidth` (§5.9.6).
    render_width: u32,
    /// `RenderHeight` (§5.9.6).
    render_height: u32,
}

impl FrameSize {
    /// `FrameWidth`, after superres downscaling (§5.9.8).
    #[must_use]
    pub const fn frame_width(&self) -> u32 {
        self.frame_width
    }
    /// `FrameHeight` (§5.9.5).
    #[must_use]
    pub const fn frame_height(&self) -> u32 {
        self.frame_height
    }
    /// `UpscaledWidth` (§5.9.8).
    #[must_use]
    pub const fn upscaled_width(&self) -> u32 {
        self.upscaled_width
    }
    /// `RenderWidth` (§5.9.6).
    #[must_use]
    pub const fn render_width(&self) -> u32 {
        self.render_width
    }
    /// `RenderHeight` (§5.9.6).
    #[must_use]
    pub const fn render_height(&self) -> u32 {
        self.render_height
    }
    /// `MiCols` (§5.9.9).
    #[must_use]
    pub const fn mi_cols(&self) -> u32 {
        mi_units(self.frame_width)
    }
    /// `MiRows` (§5.9.9).
    #[must_use]
    pub const fn mi_rows(&self) -> u32 {
        mi_units(self.frame_height)
    }
}

const fn mi_units(samples: u32) -> u32 {
    (samples.saturating_add((1 << MI_ALIGN_LOG2) - 1) >> MI_ALIGN_LOG2) << 1
}

/// The loop filter deltas a reference slot saves (§7.20
/// `save_loop_filter_params`); an entry is `None` when the frame that wrote it
/// inherited a value the caller's state did not hold.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct LoopFilterDeltas {
    ref_deltas: [Option<i8>; TOTAL_REFS_PER_FRAME],
    mode_deltas: [Option<i8>; LOOP_FILTER_MODE_DELTAS],
}

impl LoopFilterDeltas {
    const UNKNOWN: Self = Self {
        ref_deltas: [None; TOTAL_REFS_PER_FRAME],
        mode_deltas: [None; LOOP_FILTER_MODE_DELTAS],
    };

    fn defaults() -> Self {
        Self {
            ref_deltas: LOOP_FILTER_DEFAULT_REF_DELTAS.map(Some),
            mode_deltas: [Some(0); LOOP_FILTER_MODE_DELTAS],
        }
    }
}

/// `FeatureEnabled` / `FeatureData` (§5.9.14), saved per slot by §7.20.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct SegmentationFeatures {
    enabled: [[bool; SEG_LVL_MAX]; MAX_SEGMENTS],
    data: [[i32; SEG_LVL_MAX]; MAX_SEGMENTS],
}

impl SegmentationFeatures {
    const CLEARED: Self = Self {
        enabled: [[false; SEG_LVL_MAX]; MAX_SEGMENTS],
        data: [[0; SEG_LVL_MAX]; MAX_SEGMENTS],
    };
}

type GmParams = [i32; GM_PARAM_COUNT];

fn default_gm_params() -> GmParams {
    let mut params = [0; GM_PARAM_COUNT];
    for (index, value) in params.iter_mut().enumerate() {
        if index % GM_ROW_LENGTH == GM_DIAGONAL_COLUMN {
            *value = 1 << WARPEDMODEL_PREC_BITS;
        }
    }
    params
}

/// One reference slot as the §7.20 reference frame update process saves it.
#[non_exhaustive]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RefSlot {
    /// `RefValid[i]` (§6.8.3).
    valid: bool,
    /// `RefFrameId[i]`.
    frame_id: u32,
    /// `RefFrameType[i]`.
    frame_type: FrameType,
    /// `RefOrderHint[i]`.
    order_hint: u32,
    /// `RefUpscaledWidth`, `RefFrameWidth`, `RefFrameHeight`,
    /// `RefRenderWidth`, `RefRenderHeight`.
    size: Option<FrameSize>,
    /// `SavedOrderHints[i][LAST_FRAME..]`.
    saved_order_hints: [Option<u32>; REFS_PER_FRAME],
    /// `SavedGmParams[i][LAST_FRAME..]`.
    gm_params: [Option<GmParams>; REFS_PER_FRAME],
    /// `save_loop_filter_params(i)`.
    loop_filter: LoopFilterDeltas,
    /// `save_segmentation_params(i)`.
    segmentation: Option<SegmentationFeatures>,
}

impl RefSlot {
    /// `RefValid[i]` (§6.8.3).
    #[must_use]
    pub const fn valid(&self) -> bool {
        self.valid
    }
    /// `RefFrameId[i]` (0 without frame id numbers).
    #[must_use]
    pub const fn frame_id(&self) -> u32 {
        self.frame_id
    }
    /// `RefFrameType[i]`.
    #[must_use]
    pub const fn frame_type(&self) -> FrameType {
        self.frame_type
    }
    /// `RefOrderHint[i]`.
    #[must_use]
    pub const fn order_hint(&self) -> u32 {
        self.order_hint
    }
    /// The saved frame, upscaled and render sizes, when known.
    #[must_use]
    pub const fn size(&self) -> Option<FrameSize> {
        self.size
    }
    /// `SavedOrderHints[i][LAST_FRAME + j]` for `j = 0..REFS_PER_FRAME`.
    #[must_use]
    pub const fn saved_order_hints(&self) -> [Option<u32>; REFS_PER_FRAME] {
        self.saved_order_hints
    }
    /// `SavedGmParams[i][LAST_FRAME + j]` for `j = 0..REFS_PER_FRAME`.
    #[must_use]
    pub const fn gm_params(&self) -> [Option<[i32; GM_PARAM_COUNT]>; REFS_PER_FRAME] {
        self.gm_params
    }
}

/// Reference-frame state a frame header needs (§7.20, §7.21). The caller owns
/// it and threads it through consecutive frame headers of one coded video
/// sequence; a slot the caller has not seen written is `None`, and a fact that
/// needs it is reported as `None`, never guessed.
#[non_exhaustive]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DecoderState {
    /// The eight reference slots.
    slots: [Option<RefSlot>; NUM_REF_FRAMES],
    /// `OrderHints[LAST_FRAME..]` of the last frame (§5.9.2), saved into the
    /// slots it refreshes.
    order_hints: [Option<u32>; REFS_PER_FRAME],
}

impl Default for DecoderState {
    fn default() -> Self {
        Self::new()
    }
}

impl DecoderState {
    /// No reference slot is known yet.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            slots: [None; NUM_REF_FRAMES],
            order_hints: [None; REFS_PER_FRAME],
        }
    }

    /// The reference slot `index` (`0..8`), when its writer was seen.
    #[must_use]
    pub fn slot(&self, index: usize) -> Option<RefSlot> {
        self.slots.get(index).copied().flatten()
    }

    fn forget(&mut self) {
        *self = Self::new();
    }
}

/// Tile geometry from `tile_info()` (§5.9.15).
#[non_exhaustive]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TileInfo {
    /// `uniform_tile_spacing_flag`, `f(1)`.
    uniform_tile_spacing: bool,
    /// `TileCols`, the number of tile columns.
    columns: u32,
    /// `TileRows`, the number of tile rows.
    rows: u32,
    /// `TileColsLog2`.
    cols_log2: u32,
    /// `TileRowsLog2`.
    rows_log2: u32,
    /// `context_update_tile_id`, `f(TileRowsLog2 + TileColsLog2)`.
    context_update_tile_id: u32,
    /// `TileSizeBytes`, one plus `tile_size_bytes_minus_1`, `f(2)`, when coded.
    tile_size_bytes: Option<u32>,
}

impl TileInfo {
    /// `NumTiles = TileCols * TileRows` (§5.11.1).
    #[must_use]
    pub fn num_tiles(&self) -> u32 {
        self.columns.saturating_mul(self.rows)
    }
    /// `uniform_tile_spacing_flag`.
    #[must_use]
    pub const fn uniform_tile_spacing(&self) -> bool {
        self.uniform_tile_spacing
    }
    /// `TileCols`.
    #[must_use]
    pub const fn columns(&self) -> u32 {
        self.columns
    }
    /// `TileRows`.
    #[must_use]
    pub const fn rows(&self) -> u32 {
        self.rows
    }
    /// `TileColsLog2`.
    #[must_use]
    pub const fn cols_log2(&self) -> u32 {
        self.cols_log2
    }
    /// `TileRowsLog2`.
    #[must_use]
    pub const fn rows_log2(&self) -> u32 {
        self.rows_log2
    }
    /// `context_update_tile_id`.
    #[must_use]
    pub const fn context_update_tile_id(&self) -> u32 {
        self.context_update_tile_id
    }
    /// `TileSizeBytes`, present when the frame has more than one tile.
    #[must_use]
    pub const fn tile_size_bytes(&self) -> Option<u32> {
        self.tile_size_bytes
    }
}

/// `ns(n)` (§4.10.7): non-symmetric integer with maximum `n`.
fn read_ns(reader: &mut BitReader<'_>, n: u32) -> Result<u32> {
    if n <= 1 {
        return Ok(0);
    }
    let w = u32::BITS - (n - 1).leading_zeros();
    let m = (1u64 << w) - u64::from(n);
    let v = u64::from(read_field(reader, w - 1, "ns value")?);
    if v < m {
        return u32::try_from(v).map_err(|_| ns_overflow(v));
    }
    let extra = u64::from(read_field(reader, 1, "ns extra bit")?);
    let value = (v << 1) - m + extra;
    u32::try_from(value).map_err(|_| ns_overflow(value))
}

fn ns_overflow(value: u64) -> Error {
    Error::from(InvalidValue::new("ns value", value, "a 32-bit value"))
}

/// `tile_log2` (§5.9.16): smallest `k` with `blkSize << k >= target`.
fn tile_log2(block_size: u32, target: u32) -> u32 {
    let mut shift = 0u32;
    while shift < u32::BITS && u64::from(block_size) << shift < u64::from(target) {
        shift += 1;
    }
    shift
}

fn parse_tile_info(
    reader: &mut BitReader<'_>,
    seq: &SequenceHeader,
    size: &FrameSize,
    limits: &Av1Limits,
) -> Result<TileInfo> {
    let sb_shift = if seq.use_128x128_superblock {
        SB128_MI_SHIFT
    } else {
        SB64_MI_SHIFT
    };
    let sb_round = (1u32 << sb_shift) - 1;
    let sb_cols = size.mi_cols().saturating_add(sb_round) >> sb_shift;
    let sb_rows = size.mi_rows().saturating_add(sb_round) >> sb_shift;
    let sb_size = sb_shift + MI_SIZE_LOG2;
    let max_tile_width_sb = MAX_TILE_WIDTH >> sb_size;
    let max_tile_area_sb = MAX_TILE_AREA >> (sb_size << 1);
    let min_log2_tile_cols = tile_log2(max_tile_width_sb, sb_cols);
    let max_log2_tile_cols = tile_log2(1, sb_cols.min(MAX_TILE_COLS));
    let max_log2_tile_rows = tile_log2(1, sb_rows.min(MAX_TILE_ROWS));
    let sb_count = sb_rows.saturating_mul(sb_cols);
    let min_log2_tiles = min_log2_tile_cols.max(tile_log2(max_tile_area_sb, sb_count));
    let uniform = read_flag(reader, "uniform_tile_spacing_flag")?;
    let (cols_log2, rows_log2, columns, rows) = if uniform {
        let mut cols_log2 = min_log2_tile_cols;
        while cols_log2 < max_log2_tile_cols && read_flag(reader, "increment_tile_cols_log2")? {
            cols_log2 += 1;
        }
        let tile_width_sb = sb_cols.saturating_add((1 << cols_log2) - 1) >> cols_log2;
        let columns = sb_cols.div_ceil(tile_width_sb.max(1));
        let mut rows_log2 = min_log2_tiles.saturating_sub(cols_log2);
        while rows_log2 < max_log2_tile_rows && read_flag(reader, "increment_tile_rows_log2")? {
            rows_log2 += 1;
        }
        let tile_height_sb = sb_rows.saturating_add((1 << rows_log2) - 1) >> rows_log2;
        let rows = sb_rows.div_ceil(tile_height_sb.max(1));
        (cols_log2, rows_log2, columns, rows)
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
        let area = if min_log2_tiles > 0 {
            sb_count >> (min_log2_tiles + 1)
        } else {
            sb_count
        };
        let max_tile_height_sb = (area / widest.max(1)).max(1);
        let mut start = 0u32;
        let mut rows = 0u32;
        while start < sb_rows {
            let max_height = (sb_rows - start).min(max_tile_height_sb);
            let height = read_ns(reader, max_height)?.saturating_add(1);
            start = start.saturating_add(height);
            rows += 1;
            if rows as usize > limits.max_tiles {
                return Err(Error::InvalidInput("tile rows exceed caller limit"));
            }
        }
        (tile_log2(1, columns), tile_log2(1, rows), columns, rows)
    };
    if columns.saturating_mul(rows) as usize > limits.max_tiles {
        return Err(Error::InvalidInput("tile count exceeds caller limit"));
    }
    let (context_update_tile_id, tile_size_bytes) = if cols_log2 > 0 || rows_log2 > 0 {
        let id = read_field(reader, rows_log2 + cols_log2, "context_update_tile_id")?;
        let bytes = read_field(reader, TILE_SIZE_BYTES_BITS, "tile_size_bytes_minus_1")? + 1;
        (id, Some(bytes))
    } else {
        (0, None)
    };
    Ok(TileInfo {
        uniform_tile_spacing: uniform,
        columns,
        rows,
        cols_log2,
        rows_log2,
        context_update_tile_id,
        tile_size_bytes,
    })
}

/// `decode_subexp( numSyms )` (§5.9.28).
fn decode_subexp(reader: &mut BitReader<'_>, num_syms: u32) -> Result<u32> {
    let mut index = 0u32;
    let mut mk = 0u32;
    loop {
        let b2 = if index != 0 {
            SUBEXP_K + index - 1
        } else {
            SUBEXP_K
        };
        if b2 >= u32::BITS {
            return Err(Error::from(InvalidValue::new(
                "subexp_more_bits",
                u64::from(b2),
                "a code within numSyms",
            )));
        }
        let a = 1u32 << b2;
        if u64::from(num_syms) <= u64::from(mk) + u64::from(SUBEXP_FINAL_SPAN) * u64::from(a) {
            let bits = read_ns(reader, num_syms.saturating_sub(mk))?;
            return Ok(bits.saturating_add(mk));
        }
        if read_flag(reader, "subexp_more_bits")? {
            index += 1;
            mk = mk.saturating_add(a);
        } else {
            let bits = read_field(reader, b2, "subexp_bits")?;
            return Ok(bits.saturating_add(mk));
        }
    }
}

/// `inverse_recenter( r, v )` (§5.9.29).
fn inverse_recenter(r: i64, v: i64) -> i64 {
    if v > (r << 1) {
        v
    } else if v & 1 != 0 {
        r - ((v + 1) >> 1)
    } else {
        r + (v >> 1)
    }
}

/// `decode_signed_subexp_with_ref( low, high, r )` (§5.9.26, §5.9.27). The
/// bits read depend only on `high - low`; the value needs `r`, which is
/// `None` when the previous parameters are unknown.
fn decode_signed_subexp_with_ref(
    reader: &mut BitReader<'_>,
    low: i64,
    high: i64,
    r: Option<i64>,
) -> Result<Option<i64>> {
    let mx = high - low;
    let num_syms = u32::try_from(mx).map_err(|_| {
        Error::from(InvalidValue::new(
            "subexp range",
            mx as u64,
            "a 32-bit range",
        ))
    })?;
    let v = i64::from(decode_subexp(reader, num_syms)?);
    Ok(r.map(|r| {
        let r = r - low;
        let x = if (r << 1) <= mx {
            inverse_recenter(r, v)
        } else {
            mx - 1 - inverse_recenter(mx - 1 - r, v)
        };
        x + low
    }))
}

/// `read_global_param( type, ref, idx )` (§5.9.25).
fn read_global_param(
    reader: &mut BitReader<'_>,
    gm_type: u8,
    idx: usize,
    previous: Option<i32>,
    allow_high_precision_mv: bool,
) -> Result<Option<i32>> {
    let (abs_bits, prec_bits) = if idx < GM_TRANSLATION_ENTRIES {
        if gm_type == GM_TRANSLATION {
            let coarse = u32::from(!allow_high_precision_mv);
            (
                GM_ABS_TRANS_ONLY_BITS - coarse,
                GM_TRANS_ONLY_PREC_BITS - coarse,
            )
        } else {
            (GM_ABS_TRANS_BITS, GM_TRANS_PREC_BITS)
        }
    } else {
        (GM_ABS_ALPHA_BITS, GM_ALPHA_PREC_BITS)
    };
    let prec_diff = WARPEDMODEL_PREC_BITS - prec_bits;
    let diagonal = idx % GM_ROW_LENGTH == GM_DIAGONAL_COLUMN;
    let round = if diagonal {
        1i64 << WARPEDMODEL_PREC_BITS
    } else {
        0
    };
    let sub = if diagonal { 1i64 << prec_bits } else { 0 };
    let mx = 1i64 << abs_bits;
    let r = previous.map(|value| (i64::from(value) >> prec_diff) - sub);
    let value = decode_signed_subexp_with_ref(reader, -mx, mx + 1, r)?;
    Ok(value.and_then(|value| i32::try_from((value << prec_diff) + round).ok()))
}

/// What a coded frame header read (§5.9.2), every field `None` once the read
/// stopped for want of reference state.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct CodedFields {
    disable_cdf_update: Option<bool>,
    allow_screen_content_tools: Option<bool>,
    force_integer_mv: Option<bool>,
    current_frame_id: Option<u32>,
    frame_size_override_flag: Option<bool>,
    primary_ref_frame: Option<u8>,
    ref_frame_idx: Option<[u8; REFS_PER_FRAME]>,
    allow_intrabc: Option<bool>,
    allow_high_precision_mv: Option<bool>,
    use_ref_frame_mvs: Option<bool>,
    disable_frame_end_update_cdf: Option<bool>,
    tile_info: Option<TileInfo>,
    base_q_idx: Option<u8>,
    segmentation_enabled: Option<bool>,
    delta_q_present: Option<bool>,
    delta_lf_present: Option<bool>,
    coded_lossless: Option<bool>,
    uses_lr: Option<bool>,
    reference_select: Option<bool>,
    skip_mode_present: Option<bool>,
    allow_warped_motion: Option<bool>,
    reduced_tx_set: Option<bool>,
    apply_grain: Option<bool>,
}

/// The state a coded frame will save into the slots it refreshes (§7.20).
struct Saved {
    loop_filter: LoopFilterDeltas,
    segmentation: Option<SegmentationFeatures>,
    gm_params: [Option<GmParams>; REFS_PER_FRAME],
}

/// The uncompressed frame header facts (§5.9.2), read with the reference
/// state of a caller-threaded [`DecoderState`].
#[non_exhaustive]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FrameHeader {
    /// `show_existing_frame`, `f(1)`.
    show_existing_frame: bool,
    /// `frame_to_show_map_idx`, `f(3)` on a `show_existing_frame`.
    frame_to_show_map_idx: Option<u8>,
    /// `frame_type`; on `show_existing_frame` it is `RefFrameType` of the
    /// shown slot, `None` when that slot is unknown.
    frame_type: Option<FrameType>,
    /// `show_frame`; 1 on `show_existing_frame`.
    show_frame: bool,
    /// `showable_frame`; `None` on `show_existing_frame`.
    showable_frame: Option<bool>,
    /// `error_resilient_mode`; `None` on `show_existing_frame`.
    error_resilient_mode: Option<bool>,
    /// `refresh_frame_flags`, read or inferred (§5.9.2).
    refresh_frame_flags: Option<u8>,
    /// `order_hint` (or `RefOrderHint` of the shown slot).
    order_hint: Option<u32>,
    /// The frame size facts (or the shown slot's).
    frame_size: Option<FrameSize>,
    /// The rest of a coded frame header.
    coded: CodedFields,
    /// `gm_params[LAST_FRAME..]` (§5.9.24); an entry is `None` when its
    /// `PrevGmParams` came from a slot the state does not hold.
    gm_params: [Option<GmParams>; REFS_PER_FRAME],
    /// Bits of the uncompressed header, before `byte_alignment()`; `None`
    /// when reference state the caller does not hold was needed to find it.
    header_bits: Option<usize>,
}

struct FrameReader<'r, 'a> {
    reader: &'r mut BitReader<'a>,
    seq: &'r SequenceHeader,
    limits: &'r Av1Limits,
    state: &'r DecoderState,
    temporal_id: u8,
    spatial_id: u8,
    header: FrameHeader,
    saved: Saved,
    order_hints: [Option<u32>; REFS_PER_FRAME],
    ref_valid: [Option<bool>; NUM_REF_FRAMES],
    /// `OrderHints` hold this frame's values (§5.9.2).
    order_hints_final: bool,
    /// The loop filter deltas hold this frame's values (§5.9.11).
    loop_filter_final: bool,
}

impl FrameHeader {
    /// Read the `uncompressed_header()` (§5.9.2) of an `OBU_FRAME_HEADER` or
    /// `OBU_FRAME`, then apply the reference frame update process (§7.20, and
    /// §7.21 for a shown existing key frame) to `state`.
    ///
    /// Call it once per frame, never for an `OBU_REDUNDANT_FRAME_HEADER` or a
    /// repeated `OBU_FRAME_HEADER` of the same frame (§5.9.1
    /// `frame_header_copy`). A field whose value needs a reference slot the
    /// state does not hold is `None`, and so is every field after it. A
    /// malformed header is an error and leaves every slot unknown.
    pub fn parse(
        obu: &Obu<'_>,
        seq: &SequenceHeader,
        limits: &Av1Limits,
        state: &mut DecoderState,
    ) -> Result<Self> {
        let mut reader = BitReader::new(obu.payload);
        let (temporal_id, spatial_id) = obu.header.extension.map_or((0, 0), |extension| {
            (extension.temporal_id, extension.spatial_id)
        });
        let mut frame = FrameReader {
            reader: &mut reader,
            seq,
            limits,
            state,
            temporal_id,
            spatial_id,
            header: FrameHeader {
                show_existing_frame: false,
                frame_to_show_map_idx: None,
                frame_type: None,
                show_frame: false,
                showable_frame: None,
                error_resilient_mode: None,
                refresh_frame_flags: None,
                order_hint: None,
                frame_size: None,
                coded: CodedFields::default(),
                gm_params: [None; REFS_PER_FRAME],
                header_bits: None,
            },
            saved: Saved {
                loop_filter: LoopFilterDeltas::UNKNOWN,
                segmentation: None,
                gm_params: [None; REFS_PER_FRAME],
            },
            order_hints: state.order_hints,
            ref_valid: state.slots.map(|slot| slot.map(|slot| slot.valid)),
            order_hints_final: false,
            loop_filter_final: false,
        };
        let outcome = frame.uncompressed_header();
        let FrameReader {
            header,
            mut saved,
            mut order_hints,
            ref_valid,
            order_hints_final,
            loop_filter_final,
            ..
        } = frame;
        if !order_hints_final {
            order_hints = [None; REFS_PER_FRAME];
        }
        if !loop_filter_final {
            saved.loop_filter = LoopFilterDeltas::UNKNOWN;
        }
        match outcome {
            Err(Halt::Failed(error)) => {
                state.forget();
                Err(error)
            }
            outcome => {
                let mut header = header;
                if outcome.is_ok() {
                    header.header_bits = Some(reader.bits_read());
                    if !header.show_existing_frame {
                        header.gm_params = saved.gm_params;
                    }
                }
                header.update_references(state, saved, order_hints, ref_valid);
                Ok(header)
            }
        }
    }

    /// §7.20 (and §7.21 for a shown existing key frame).
    fn update_references(
        &self,
        state: &mut DecoderState,
        saved: Saved,
        order_hints: [Option<u32>; REFS_PER_FRAME],
        ref_valid: [Option<bool>; NUM_REF_FRAMES],
    ) {
        for (slot, valid) in state.slots.iter_mut().zip(ref_valid) {
            if let (Some(slot), Some(valid)) = (slot.as_mut(), valid) {
                slot.valid = valid;
            }
        }
        if self.show_existing_frame {
            let shown = self
                .frame_to_show_map_idx
                .and_then(|index| state.slot(usize::from(index)));
            match (shown, self.frame_type) {
                (Some(slot), Some(FrameType::Key)) => {
                    let slot = RefSlot {
                        valid: true,
                        ..slot
                    };
                    state.slots = [Some(slot); NUM_REF_FRAMES];
                    state.order_hints = slot.saved_order_hints;
                }
                (Some(_), Some(_)) => {}
                _ => state.forget(),
            }
            return;
        }
        let (Some(refresh), Some(frame_type), Some(order_hint)) =
            (self.refresh_frame_flags, self.frame_type, self.order_hint)
        else {
            state.forget();
            return;
        };
        state.order_hints = order_hints;
        let written = RefSlot {
            valid: true,
            frame_id: self.coded.current_frame_id.unwrap_or(0),
            frame_type,
            order_hint,
            size: self.frame_size,
            saved_order_hints: order_hints,
            gm_params: saved.gm_params,
            loop_filter: saved.loop_filter,
            segmentation: saved.segmentation,
        };
        for (index, slot) in state.slots.iter_mut().enumerate() {
            if (refresh >> index) & 1 == 1 {
                *slot = Some(written);
            }
        }
    }
}

impl FrameReader<'_, '_> {
    fn flag(&mut self, what: &'static str) -> Result<bool> {
        read_flag(self.reader, what)
    }

    fn field(&mut self, width: u32, what: &'static str) -> Result<u32> {
        read_field(self.reader, width, what)
    }

    fn slot(&self, index: u8) -> Option<RefSlot> {
        self.state.slot(usize::from(index))
    }

    fn id_len(&self) -> u32 {
        self.seq.frame_id_bits
    }

    /// `get_relative_dist( a, b )` (§5.9.3).
    fn relative_dist(&self, a: u32, b: u32) -> i64 {
        let bits = self.seq.order_hint_bits;
        if bits == 0 {
            return 0;
        }
        let diff = i64::from(a) - i64::from(b);
        let m = 1i64 << (bits - 1);
        (diff & (m - 1)) - (diff & m)
    }

    fn uncompressed_header(&mut self) -> Step<()> {
        let seq = self.seq;
        let (frame_type, show_frame) = if seq.reduced_still_picture_header {
            self.header.showable_frame = Some(false);
            self.header.error_resilient_mode = Some(true);
            (FrameType::Key, true)
        } else {
            if self.flag("show_existing_frame")? {
                return self.show_existing_frame();
            }
            let frame_type = FrameType::from_wire(self.field(FRAME_TYPE_BITS, "frame_type")? as u8);
            let show_frame = self.flag("show_frame")?;
            if show_frame && seq.decoder_model_info_present && !seq.equal_picture_interval {
                self.temporal_point_info()?;
            }
            let showable = if show_frame {
                frame_type != FrameType::Key
            } else {
                self.flag("showable_frame")?
            };
            self.header.showable_frame = Some(showable);
            let error_resilient = frame_type == FrameType::Switch
                || (frame_type == FrameType::Key && show_frame)
                || self.flag("error_resilient_mode")?;
            self.header.error_resilient_mode = Some(error_resilient);
            (frame_type, show_frame)
        };
        self.header.frame_type = Some(frame_type);
        self.header.show_frame = show_frame;
        let intra = frame_type.is_intra();
        let error_resilient = self.header.error_resilient_mode == Some(true);
        if frame_type == FrameType::Key && show_frame {
            self.ref_valid = [Some(false); NUM_REF_FRAMES];
            self.order_hints = [Some(0); REFS_PER_FRAME];
        }
        self.header.coded.disable_cdf_update = Some(self.flag("disable_cdf_update")?);
        let allow_screen_content_tools = if seq.force_screen_content_tools == SELECT_TOOLS {
            self.flag("allow_screen_content_tools")?
        } else {
            seq.force_screen_content_tools != 0
        };
        self.header.coded.allow_screen_content_tools = Some(allow_screen_content_tools);
        let mut force_integer_mv = if allow_screen_content_tools {
            if seq.force_integer_mv == SELECT_TOOLS {
                self.flag("force_integer_mv")?
            } else {
                seq.force_integer_mv != 0
            }
        } else {
            false
        };
        if intra {
            force_integer_mv = true;
        }
        self.header.coded.force_integer_mv = Some(force_integer_mv);
        let current_frame_id = if seq.frame_id_numbers_present {
            let id = self.field(self.id_len(), "current_frame_id")?;
            self.mark_ref_frames(id);
            id
        } else {
            0
        };
        self.header.coded.current_frame_id = Some(current_frame_id);
        let frame_size_override = if frame_type == FrameType::Switch {
            true
        } else if seq.reduced_still_picture_header {
            false
        } else {
            self.flag("frame_size_override_flag")?
        };
        self.header.coded.frame_size_override_flag = Some(frame_size_override);
        let order_hint = self.field(seq.order_hint_bits, "order_hint")?;
        self.header.order_hint = Some(order_hint);
        let primary_ref_frame = if intra || error_resilient {
            PRIMARY_REF_NONE
        } else {
            self.field(REF_INDEX_BITS, "primary_ref_frame")? as u8
        };
        self.header.coded.primary_ref_frame = Some(primary_ref_frame);
        if seq.decoder_model_info_present {
            self.buffer_removal_times()?;
        }
        let refresh =
            if frame_type == FrameType::Switch || (frame_type == FrameType::Key && show_frame) {
                ALL_FRAMES
            } else {
                self.field(REFRESH_FLAGS_BITS, "refresh_frame_flags")? as u8
            };
        self.header.refresh_frame_flags = Some(refresh);
        if (!intra || refresh != ALL_FRAMES) && error_resilient && seq.order_hint_bits > 0 {
            for index in 0..NUM_REF_FRAMES {
                let hint = self.field(seq.order_hint_bits, "ref_order_hint")?;
                if let Some(slot) = self.state.slots[index]
                    && slot.order_hint != hint
                {
                    self.ref_valid[index] = Some(false);
                }
            }
        }
        let mut allow_intrabc = false;
        let mut ref_frame_idx = [0u8; REFS_PER_FRAME];
        let size = if intra {
            let size = self.frame_size(frame_size_override)?;
            let size = self.render_size(size)?;
            if allow_screen_content_tools && size.upscaled_width == size.frame_width {
                allow_intrabc = self.flag("allow_intrabc")?;
            }
            size
        } else {
            let short_signaling =
                seq.order_hint_bits > 0 && self.flag("frame_refs_short_signaling")?;
            if short_signaling {
                let last = self.field(REF_INDEX_BITS, "last_frame_idx")? as u8;
                let gold = self.field(REF_INDEX_BITS, "gold_frame_idx")? as u8;
                ref_frame_idx = self.set_frame_refs(last, gold, order_hint)?;
            }
            for entry in &mut ref_frame_idx {
                if !short_signaling {
                    *entry = self.field(REF_INDEX_BITS, "ref_frame_idx")? as u8;
                }
                if seq.frame_id_numbers_present {
                    let width = u32::from(seq.delta_frame_id_length_minus_2) + DELTA_FRAME_ID_EXTRA;
                    self.field(width, "delta_frame_id_minus_1")?;
                }
            }
            self.header.coded.ref_frame_idx = Some(ref_frame_idx);
            let size = if frame_size_override && !error_resilient {
                self.frame_size_with_refs(ref_frame_idx)?
            } else {
                let size = self.frame_size(frame_size_override)?;
                self.render_size(size)?
            };
            let high_precision = !force_integer_mv && self.flag("allow_high_precision_mv")?;
            self.header.coded.allow_high_precision_mv = Some(high_precision);
            if !self.flag("is_filter_switchable")? {
                self.field(INTERPOLATION_FILTER_BITS, "interpolation_filter")?;
            }
            self.flag("is_motion_mode_switchable")?;
            let use_ref_frame_mvs =
                !error_resilient && seq.enable_ref_frame_mvs && self.flag("use_ref_frame_mvs")?;
            self.header.coded.use_ref_frame_mvs = Some(use_ref_frame_mvs);
            for (hint, index) in self.order_hints.iter_mut().zip(ref_frame_idx) {
                *hint = self
                    .state
                    .slot(usize::from(index))
                    .map(|slot| slot.order_hint);
            }
            size
        };
        self.order_hints_final = true;
        self.header.coded.allow_intrabc = Some(allow_intrabc);
        self.header.frame_size = Some(size);
        let disable_frame_end_update_cdf = seq.reduced_still_picture_header
            || self.header.coded.disable_cdf_update == Some(true)
            || self.flag("disable_frame_end_update_cdf")?;
        self.header.coded.disable_frame_end_update_cdf = Some(disable_frame_end_update_cdf);
        let (previous_gm, previous_segmentation) = if primary_ref_frame == PRIMARY_REF_NONE {
            self.saved.loop_filter = LoopFilterDeltas::defaults();
            (
                [Some(default_gm_params()); REFS_PER_FRAME],
                Some(SegmentationFeatures::CLEARED),
            )
        } else {
            let previous = ref_frame_idx
                .get(usize::from(primary_ref_frame))
                .and_then(|index| self.slot(*index));
            match previous {
                Some(slot) => {
                    self.saved.loop_filter = slot.loop_filter;
                    (slot.gm_params, slot.segmentation)
                }
                None => ([None; REFS_PER_FRAME], None),
            }
        };
        let tile_info = parse_tile_info(self.reader, seq, &size, self.limits)?;
        self.header.coded.tile_info = Some(tile_info);
        let quantizer = self.quantization_params()?;
        self.segmentation_params(primary_ref_frame, previous_segmentation)?;
        self.delta_params(quantizer.base_q_idx, allow_intrabc)?;
        let coded_lossless = self.coded_lossless(&quantizer)?;
        self.header.coded.coded_lossless = Some(coded_lossless);
        let all_lossless = coded_lossless && size.frame_width == size.upscaled_width;
        self.loop_filter_params(coded_lossless || allow_intrabc)?;
        self.loop_filter_final = true;
        self.cdef_params(coded_lossless || allow_intrabc)?;
        self.lr_params(all_lossless || allow_intrabc)?;
        if !coded_lossless {
            self.flag("tx_mode_select")?;
        }
        let reference_select = !intra && self.flag("reference_select")?;
        self.header.coded.reference_select = Some(reference_select);
        self.skip_mode_params(intra, reference_select, ref_frame_idx, order_hint)?;
        let allow_warped_motion = !intra
            && !error_resilient
            && seq.enable_warped_motion
            && self.flag("allow_warped_motion")?;
        self.header.coded.allow_warped_motion = Some(allow_warped_motion);
        self.header.coded.reduced_tx_set = Some(self.flag("reduced_tx_set")?);
        self.global_motion_params(intra, previous_gm)?;
        self.film_grain_params(frame_type, show_frame)?;
        Ok(())
    }

    fn show_existing_frame(&mut self) -> Step<()> {
        let seq = self.seq;
        self.header.show_existing_frame = true;
        self.header.show_frame = true;
        let index = self.field(REF_INDEX_BITS, "frame_to_show_map_idx")? as u8;
        self.header.frame_to_show_map_idx = Some(index);
        if seq.decoder_model_info_present && !seq.equal_picture_interval {
            self.temporal_point_info()?;
        }
        if seq.frame_id_numbers_present {
            self.field(self.id_len(), "display_frame_id")?;
        }
        let shown = self.slot(index);
        self.header.frame_type = shown.map(|slot| slot.frame_type);
        self.header.order_hint = shown.map(|slot| slot.order_hint);
        self.header.frame_size = shown.and_then(|slot| slot.size);
        if let Some(slot) = shown {
            self.header.gm_params = slot.gm_params;
        }
        self.header.refresh_frame_flags = shown.map(|slot| {
            if slot.frame_type == FrameType::Key {
                ALL_FRAMES
            } else {
                0
            }
        });
        Ok(())
    }

    /// `temporal_point_info()` (§5.9.31).
    fn temporal_point_info(&mut self) -> Result<()> {
        let width = self.seq.decoder_model.map_or(0, |model| {
            u32::from(model.frame_presentation_time_length_minus_1) + 1
        });
        self.field(width, "frame_presentation_time").map(drop)
    }

    /// The `buffer_removal_time` loop of §5.9.2.
    fn buffer_removal_times(&mut self) -> Result<()> {
        if !self.flag("buffer_removal_time_present_flag")? {
            return Ok(());
        }
        let width = u32::from(self.seq.buffer_removal_time_length_minus_1) + 1;
        let temporal = u32::from(self.temporal_id);
        let spatial = u32::from(self.spatial_id) + OPERATING_POINT_SPATIAL_SHIFT;
        for point in &self.seq.operating_points {
            if !point.decoder_model_present {
                continue;
            }
            let idc = u32::from(point.idc);
            let in_temporal = (idc >> temporal) & 1 == 1;
            let in_spatial = (idc >> spatial) & 1 == 1;
            if idc == 0 || (in_temporal && in_spatial) {
                read_field(self.reader, width, "buffer_removal_time")?;
            }
        }
        Ok(())
    }

    /// `mark_ref_frames( idLen )` (§5.9.4).
    fn mark_ref_frames(&mut self, current: u32) {
        let id_len = self.id_len();
        let diff_len = u32::from(self.seq.delta_frame_id_length_minus_2) + DELTA_FRAME_ID_EXTRA;
        let window = 1u64 << diff_len;
        let current = u64::from(current);
        for (valid, slot) in self.ref_valid.iter_mut().zip(self.state.slots) {
            let Some(slot) = slot else {
                continue;
            };
            let id = u64::from(slot.frame_id);
            let stale = if current > window {
                id > current || id < current - window
            } else {
                id > current && id < (1u64 << id_len) + current - window
            };
            if stale {
                *valid = Some(false);
            }
        }
    }

    /// `set_frame_refs()` (§7.8).
    fn set_frame_refs(&self, last: u8, gold: u8, order_hint: u32) -> Step<[u8; REFS_PER_FRAME]> {
        const UNSET: i64 = -1;
        let mut shifted = [0i64; NUM_REF_FRAMES];
        let current = 1i64 << self.seq.order_hint_bits.saturating_sub(1);
        for (index, hint) in shifted.iter_mut().enumerate() {
            let slot = known(self.state.slots[index])?;
            *hint = current + self.relative_dist(slot.order_hint, order_hint);
        }
        let mut refs = [UNSET; REFS_PER_FRAME];
        let mut used = [false; NUM_REF_FRAMES];
        refs[LAST_FRAME_SLOT] = i64::from(last);
        refs[GOLDEN_FRAME_SLOT] = i64::from(gold);
        used[usize::from(last)] = true;
        used[usize::from(gold)] = true;
        let pick = |used: &[bool; NUM_REF_FRAMES], backward: bool, latest: bool| -> Option<usize> {
            let mut best: Option<(usize, i64)> = None;
            for (index, hint) in shifted.iter().enumerate() {
                if used[index] || (*hint >= current) != backward {
                    continue;
                }
                let better = match best {
                    None => true,
                    Some((_, best_hint)) => {
                        if latest {
                            *hint >= best_hint
                        } else {
                            *hint < best_hint
                        }
                    }
                };
                if better {
                    best = Some((index, *hint));
                }
            }
            best.map(|(index, _)| index)
        };
        for (slot, latest) in [
            (ALTREF_FRAME_SLOT, true),
            (BWDREF_FRAME_SLOT, false),
            (ALTREF2_FRAME_SLOT, false),
        ] {
            if let Some(found) = pick(&used, true, latest) {
                refs[slot] = found as i64;
                used[found] = true;
            }
        }
        for slot in FORWARD_REF_ORDER {
            if refs[slot] < 0
                && let Some(found) = pick(&used, false, true)
            {
                refs[slot] = found as i64;
                used[found] = true;
            }
        }
        let mut earliest: Option<(usize, i64)> = None;
        for (index, hint) in shifted.iter().enumerate() {
            if earliest.is_none_or(|(_, best)| *hint < best) {
                earliest = Some((index, *hint));
            }
        }
        let fallback = earliest.map_or(0, |(index, _)| index as i64);
        let mut out = [0u8; REFS_PER_FRAME];
        for (entry, value) in out.iter_mut().zip(refs) {
            let value = if value < 0 { fallback } else { value };
            *entry = u8::try_from(value).map_err(|_| Halt::Unknown)?;
        }
        Ok(out)
    }

    /// `frame_size()` and `superres_params()` (§5.9.5, §5.9.8).
    fn frame_size(&mut self, override_flag: bool) -> Result<FrameSize> {
        let (width, height) = if override_flag {
            (
                self.field(self.seq.frame_width_bits, "frame_width_minus_1")? + 1,
                self.field(self.seq.frame_height_bits, "frame_height_minus_1")? + 1,
            )
        } else {
            (self.seq.max_frame_width, self.seq.max_frame_height)
        };
        self.superres_params(width, height)
    }

    /// `superres_params()` (§5.9.8) over `UpscaledWidth` and `FrameHeight`.
    fn superres_params(&mut self, upscaled_width: u32, height: u32) -> Result<FrameSize> {
        let use_superres = self.seq.enable_superres && self.flag("use_superres")?;
        let denom = if use_superres {
            self.field(SUPERRES_DENOM_BITS, "coded_denom")? + SUPERRES_DENOM_MIN
        } else {
            SUPERRES_NUM
        };
        let scaled = (u64::from(upscaled_width) * u64::from(SUPERRES_NUM) + u64::from(denom >> 1))
            / u64::from(denom);
        Ok(FrameSize {
            frame_width: u32::try_from(scaled).unwrap_or(upscaled_width),
            frame_height: height,
            upscaled_width,
            render_width: upscaled_width,
            render_height: height,
        })
    }

    /// `render_size()` (§5.9.6).
    fn render_size(&mut self, size: FrameSize) -> Result<FrameSize> {
        if !self.flag("render_and_frame_size_different")? {
            return Ok(size);
        }
        let render_width = self.field(RENDER_SIZE_BITS, "render_width_minus_1")? + 1;
        let render_height = self.field(RENDER_SIZE_BITS, "render_height_minus_1")? + 1;
        Ok(FrameSize {
            render_width,
            render_height,
            ..size
        })
    }

    /// `frame_size_with_refs()` (§5.9.7).
    fn frame_size_with_refs(&mut self, ref_frame_idx: [u8; REFS_PER_FRAME]) -> Step<FrameSize> {
        for index in ref_frame_idx {
            if self.flag("found_ref")? {
                let reference = known(self.slot(index).and_then(|slot| slot.size))?;
                let size =
                    self.superres_params(reference.upscaled_width, reference.frame_height)?;
                return Ok(FrameSize {
                    render_width: reference.render_width,
                    render_height: reference.render_height,
                    ..size
                });
            }
        }
        let size = self.frame_size(true)?;
        Ok(self.render_size(size)?)
    }

    /// `quantization_params()` (§5.9.12).
    fn quantization_params(&mut self) -> Result<Quantizer> {
        let base_q_idx = self.field(BASE_Q_IDX_BITS, "base_q_idx")? as u8;
        self.header.coded.base_q_idx = Some(base_q_idx);
        let mut deltas_zero = self.read_delta_q()? == 0;
        if !self.seq.color_config.mono_chrome {
            let diff_uv_delta =
                self.seq.color_config.separate_uv_delta_q && self.flag("diff_uv_delta")?;
            deltas_zero &= self.read_delta_q()? == 0;
            deltas_zero &= self.read_delta_q()? == 0;
            if diff_uv_delta {
                deltas_zero &= self.read_delta_q()? == 0;
                deltas_zero &= self.read_delta_q()? == 0;
            }
        }
        if self.flag("using_qmatrix")? {
            self.field(QM_LEVEL_BITS, "qm_y")?;
            self.field(QM_LEVEL_BITS, "qm_u")?;
            if self.seq.color_config.separate_uv_delta_q {
                self.field(QM_LEVEL_BITS, "qm_v")?;
            }
        }
        Ok(Quantizer {
            base_q_idx,
            deltas_zero,
        })
    }

    /// `read_delta_q()` (§5.9.13).
    fn read_delta_q(&mut self) -> Result<i32> {
        if self.flag("delta_coded")? {
            read_su(self.reader, SIGNED_DELTA_BITS, "delta_q")
        } else {
            Ok(0)
        }
    }

    /// `segmentation_params()` (§5.9.14).
    fn segmentation_params(
        &mut self,
        primary_ref_frame: u8,
        previous: Option<SegmentationFeatures>,
    ) -> Result<()> {
        let enabled = self.flag("segmentation_enabled")?;
        self.header.coded.segmentation_enabled = Some(enabled);
        if !enabled {
            self.saved.segmentation = Some(SegmentationFeatures::CLEARED);
            return Ok(());
        }
        let update_data = if primary_ref_frame == PRIMARY_REF_NONE {
            true
        } else {
            if self.flag("segmentation_update_map")? {
                self.flag("segmentation_temporal_update")?;
            }
            self.flag("segmentation_update_data")?
        };
        if !update_data {
            self.saved.segmentation = previous;
            return Ok(());
        }
        let mut features = SegmentationFeatures::CLEARED;
        for segment in 0..MAX_SEGMENTS {
            for feature in 0..SEG_LVL_MAX {
                let feature_enabled = self.flag("feature_enabled")?;
                features.enabled[segment][feature] = feature_enabled;
                if !feature_enabled {
                    continue;
                }
                let bits = SEGMENTATION_FEATURE_BITS[feature];
                let limit = SEGMENTATION_FEATURE_MAX[feature];
                features.data[segment][feature] = if SEGMENTATION_FEATURE_SIGNED[feature] {
                    read_su(self.reader, bits + 1, "feature_value")?.clamp(-limit, limit)
                } else {
                    (self.field(bits, "feature_value")? as i32).clamp(0, limit)
                };
            }
        }
        self.saved.segmentation = Some(features);
        Ok(())
    }

    /// `delta_q_params()` and `delta_lf_params()` (§5.9.17, §5.9.18).
    fn delta_params(&mut self, base_q_idx: u8, allow_intrabc: bool) -> Result<()> {
        let delta_q_present = base_q_idx > 0 && self.flag("delta_q_present")?;
        self.header.coded.delta_q_present = Some(delta_q_present);
        if delta_q_present {
            self.field(DELTA_RES_BITS, "delta_q_res")?;
        }
        let delta_lf_present =
            delta_q_present && !allow_intrabc && self.flag("delta_lf_present")?;
        self.header.coded.delta_lf_present = Some(delta_lf_present);
        if delta_lf_present {
            self.field(DELTA_RES_BITS, "delta_lf_res")?;
            self.flag("delta_lf_multi")?;
        }
        Ok(())
    }

    /// `CodedLossless` (§5.9.2) over `get_qindex( 1, segmentId )` (§7.12.2).
    fn coded_lossless(&self, quantizer: &Quantizer) -> Step<bool> {
        if !quantizer.deltas_zero {
            return Ok(false);
        }
        let base = i32::from(quantizer.base_q_idx);
        if self.header.coded.segmentation_enabled != Some(true) {
            return Ok(base == 0);
        }
        let features = known(self.saved.segmentation)?;
        Ok((0..MAX_SEGMENTS).all(|segment| {
            let qindex = if features.enabled[segment][SEG_LVL_ALT_Q] {
                (base + features.data[segment][SEG_LVL_ALT_Q]).clamp(0, QINDEX_RANGE_TOP)
            } else {
                base
            };
            qindex == 0
        }))
    }

    /// `loop_filter_params()` (§5.9.11).
    fn loop_filter_params(&mut self, skipped: bool) -> Result<()> {
        if skipped {
            self.saved.loop_filter = LoopFilterDeltas::defaults();
            return Ok(());
        }
        let level_0 = self.field(LOOP_FILTER_LEVEL_BITS, "loop_filter_level[0]")?;
        let level_1 = self.field(LOOP_FILTER_LEVEL_BITS, "loop_filter_level[1]")?;
        if !self.seq.color_config.mono_chrome && (level_0 != 0 || level_1 != 0) {
            self.field(LOOP_FILTER_LEVEL_BITS, "loop_filter_level[2]")?;
            self.field(LOOP_FILTER_LEVEL_BITS, "loop_filter_level[3]")?;
        }
        self.field(LOOP_FILTER_SHARPNESS_BITS, "loop_filter_sharpness")?;
        if self.flag("loop_filter_delta_enabled")? && self.flag("loop_filter_delta_update")? {
            for index in 0..TOTAL_REFS_PER_FRAME {
                if self.flag("update_ref_delta")? {
                    let delta = read_su(self.reader, SIGNED_DELTA_BITS, "loop_filter_ref_deltas")?;
                    self.saved.loop_filter.ref_deltas[index] = i8::try_from(delta).ok();
                }
            }
            for index in 0..LOOP_FILTER_MODE_DELTAS {
                if self.flag("update_mode_delta")? {
                    let delta = read_su(self.reader, SIGNED_DELTA_BITS, "loop_filter_mode_deltas")?;
                    self.saved.loop_filter.mode_deltas[index] = i8::try_from(delta).ok();
                }
            }
        }
        Ok(())
    }

    /// `cdef_params()` (§5.9.19).
    fn cdef_params(&mut self, skipped: bool) -> Result<()> {
        if skipped || !self.seq.enable_cdef {
            return Ok(());
        }
        self.field(CDEF_PARAM_BITS, "cdef_damping_minus_3")?;
        let cdef_bits = self.field(CDEF_PARAM_BITS, "cdef_bits")?;
        for _ in 0..(1u32 << cdef_bits) {
            self.field(CDEF_PRI_STRENGTH_BITS, "cdef_y_pri_strength")?;
            self.field(CDEF_SEC_STRENGTH_BITS, "cdef_y_sec_strength")?;
            if !self.seq.color_config.mono_chrome {
                self.field(CDEF_PRI_STRENGTH_BITS, "cdef_uv_pri_strength")?;
                self.field(CDEF_SEC_STRENGTH_BITS, "cdef_uv_sec_strength")?;
            }
        }
        Ok(())
    }

    /// `lr_params()` (§5.9.20); `lr_type` 0 is `RESTORE_NONE` through
    /// `Remap_Lr_Type`.
    fn lr_params(&mut self, skipped: bool) -> Result<()> {
        if skipped || !self.seq.enable_restoration {
            self.header.coded.uses_lr = Some(false);
            return Ok(());
        }
        let planes = if self.seq.color_config.mono_chrome {
            1
        } else {
            COLOR_PLANES
        };
        let mut uses_lr = false;
        let mut uses_chroma_lr = false;
        for plane in 0..planes {
            if self.field(LR_TYPE_BITS, "lr_type")? != 0 {
                uses_lr = true;
                uses_chroma_lr |= plane > 0;
            }
        }
        self.header.coded.uses_lr = Some(uses_lr);
        if !uses_lr {
            return Ok(());
        }
        if self.seq.use_128x128_superblock {
            self.flag("lr_unit_shift")?;
        } else if self.flag("lr_unit_shift")? {
            self.flag("lr_unit_extra_shift")?;
        }
        let colour = &self.seq.color_config;
        if colour.subsampling_x == 1 && colour.subsampling_y == 1 && uses_chroma_lr {
            self.flag("lr_uv_shift")?;
        }
        Ok(())
    }

    /// `skip_mode_params()` (§5.9.22).
    fn skip_mode_params(
        &mut self,
        intra: bool,
        reference_select: bool,
        ref_frame_idx: [u8; REFS_PER_FRAME],
        order_hint: u32,
    ) -> Step<()> {
        if intra || !reference_select || self.seq.order_hint_bits == 0 {
            self.header.coded.skip_mode_present = Some(false);
            return Ok(());
        }
        let mut hints = [0u32; REFS_PER_FRAME];
        for (hint, index) in hints.iter_mut().zip(ref_frame_idx) {
            *hint = known(self.slot(index))?.order_hint;
        }
        let mut forward: Option<u32> = None;
        let mut backward: Option<u32> = None;
        for hint in hints {
            if self.relative_dist(hint, order_hint) < 0 {
                if forward.is_none_or(|best| self.relative_dist(hint, best) > 0) {
                    forward = Some(hint);
                }
            } else if self.relative_dist(hint, order_hint) > 0
                && backward.is_none_or(|best| self.relative_dist(hint, best) < 0)
            {
                backward = Some(hint);
            }
        }
        let allowed = match (forward, backward) {
            (None, _) => false,
            (Some(_), Some(_)) => true,
            (Some(forward), None) => hints
                .iter()
                .any(|hint| self.relative_dist(*hint, forward) < 0),
        };
        let present = allowed && self.flag("skip_mode_present")?;
        self.header.coded.skip_mode_present = Some(present);
        Ok(())
    }

    /// `global_motion_params()` (§5.9.24).
    fn global_motion_params(
        &mut self,
        intra: bool,
        previous: [Option<GmParams>; REFS_PER_FRAME],
    ) -> Result<()> {
        if intra {
            self.saved.gm_params = [Some(default_gm_params()); REFS_PER_FRAME];
            return Ok(());
        }
        let high_precision = self.header.coded.allow_high_precision_mv == Some(true);
        for (reference, prior) in previous.iter().enumerate() {
            let gm_type = if !self.flag("is_global")? {
                0
            } else if self.flag("is_rot_zoom")? {
                GM_ROTZOOM
            } else if self.flag("is_translation")? {
                GM_TRANSLATION
            } else {
                GM_AFFINE
            };
            let mut params: [Option<i32>; GM_PARAM_COUNT] = default_gm_params().map(Some);
            let read = |reader: &mut BitReader<'_>, idx: usize| -> Result<Option<i32>> {
                let before = prior.map(|values| values[idx]);
                read_global_param(reader, gm_type, idx, before, high_precision)
            };
            if gm_type >= GM_ROTZOOM {
                for idx in GM_ROTZOOM_ENTRIES {
                    params[idx] = read(self.reader, idx)?;
                }
                if gm_type == GM_AFFINE {
                    for idx in GM_AFFINE_ENTRIES {
                        params[idx] = read(self.reader, idx)?;
                    }
                } else {
                    let [alpha, beta] = GM_ROTZOOM_ENTRIES;
                    let [gamma, delta] = GM_AFFINE_ENTRIES;
                    params[gamma] = params[beta].and_then(i32::checked_neg);
                    params[delta] = params[alpha];
                }
            }
            if gm_type >= GM_TRANSLATION {
                for (idx, param) in params.iter_mut().enumerate().take(GM_TRANSLATION_ENTRIES) {
                    *param = read(self.reader, idx)?;
                }
            }
            let mut complete = [0i32; GM_PARAM_COUNT];
            let mut all_known = true;
            for (slot, value) in complete.iter_mut().zip(params) {
                match value {
                    Some(value) => *slot = value,
                    None => all_known = false,
                }
            }
            self.saved.gm_params[reference] = all_known.then_some(complete);
        }
        Ok(())
    }

    /// `film_grain_params()` (§5.9.30).
    fn film_grain_params(&mut self, frame_type: FrameType, show_frame: bool) -> Result<()> {
        let showable = self.header.showable_frame == Some(true);
        if !self.seq.film_grain_params_present || (!show_frame && !showable) {
            self.header.coded.apply_grain = Some(false);
            return Ok(());
        }
        let apply = self.flag("apply_grain")?;
        self.header.coded.apply_grain = Some(apply);
        if !apply {
            return Ok(());
        }
        self.field(GRAIN_SEED_BITS, "grain_seed")?;
        let update = frame_type != FrameType::Inter || self.flag("update_grain")?;
        if !update {
            self.field(REF_INDEX_BITS, "film_grain_params_ref_idx")?;
            return Ok(());
        }
        let colour = self.seq.color_config;
        let num_y_points = self.field(GRAIN_POINT_COUNT_BITS, "num_y_points")? as usize;
        skip_field(
            self.reader,
            num_y_points.saturating_mul(GRAIN_POINT_BITS),
            "point_y_value and point_y_scaling",
        )?;
        let chroma_from_luma = !colour.mono_chrome && self.flag("chroma_scaling_from_luma")?;
        let (num_cb_points, num_cr_points) = if colour.mono_chrome
            || chroma_from_luma
            || (colour.subsampling_x == 1 && colour.subsampling_y == 1 && num_y_points == 0)
        {
            (0, 0)
        } else {
            let cb = self.field(GRAIN_POINT_COUNT_BITS, "num_cb_points")? as usize;
            skip_field(
                self.reader,
                cb.saturating_mul(GRAIN_POINT_BITS),
                "point_cb_value and point_cb_scaling",
            )?;
            let cr = self.field(GRAIN_POINT_COUNT_BITS, "num_cr_points")? as usize;
            skip_field(
                self.reader,
                cr.saturating_mul(GRAIN_POINT_BITS),
                "point_cr_value and point_cr_scaling",
            )?;
            (cb, cr)
        };
        self.field(GRAIN_PARAM_BITS, "grain_scaling_minus_8")?;
        let lag = self.field(GRAIN_PARAM_BITS, "ar_coeff_lag")? as usize;
        let num_pos_luma = (lag * (lag + 1)) << 1;
        let num_pos_chroma = if num_y_points > 0 {
            skip_field(
                self.reader,
                num_pos_luma * GRAIN_COEFF_BITS,
                "ar_coeffs_y_plus_128",
            )?;
            num_pos_luma + 1
        } else {
            num_pos_luma
        };
        if chroma_from_luma || num_cb_points > 0 {
            skip_field(
                self.reader,
                num_pos_chroma * GRAIN_COEFF_BITS,
                "ar_coeffs_cb_plus_128",
            )?;
        }
        if chroma_from_luma || num_cr_points > 0 {
            skip_field(
                self.reader,
                num_pos_chroma * GRAIN_COEFF_BITS,
                "ar_coeffs_cr_plus_128",
            )?;
        }
        self.field(GRAIN_PARAM_BITS, "ar_coeff_shift_minus_6")?;
        self.field(GRAIN_PARAM_BITS, "grain_scale_shift")?;
        if num_cb_points > 0 {
            skip_field(
                self.reader,
                GRAIN_CHROMA_MULT_BITS,
                "cb_mult, cb_luma_mult, cb_offset",
            )?;
        }
        if num_cr_points > 0 {
            skip_field(
                self.reader,
                GRAIN_CHROMA_MULT_BITS,
                "cr_mult, cr_luma_mult, cr_offset",
            )?;
        }
        self.flag("overlap_flag")?;
        self.flag("clip_to_restricted_range")?;
        Ok(())
    }
}

/// `base_q_idx` and whether every `DeltaQ*` is zero (§5.9.12).
struct Quantizer {
    base_q_idx: u8,
    deltas_zero: bool,
}

/// `delta_frame_id_minus_1` is `delta_frame_id_length_minus_2 + 2` bits (§5.9.2).
const DELTA_FRAME_ID_EXTRA: u32 = 2;
/// Colour planes when not monochrome (`NumPlanes`, §5.5.2).
const COLOR_PLANES: usize = 3;
/// `LAST_FRAME - LAST_FRAME` (§3 reference frame names, §7.8).
const LAST_FRAME_SLOT: usize = 0;
/// `GOLDEN_FRAME - LAST_FRAME` (§7.8).
const GOLDEN_FRAME_SLOT: usize = 3;
/// `BWDREF_FRAME - LAST_FRAME` (§7.8).
const BWDREF_FRAME_SLOT: usize = 4;
/// `ALTREF2_FRAME - LAST_FRAME` (§7.8).
const ALTREF2_FRAME_SLOT: usize = 5;
/// `ALTREF_FRAME - LAST_FRAME` (§7.8).
const ALTREF_FRAME_SLOT: usize = 6;
/// `Ref_Frame_List` (§7.8), as `refFrame - LAST_FRAME`.
const FORWARD_REF_ORDER: [usize; REFS_PER_FRAME - 2] = [1, 2, 4, 5, 6];

impl FrameHeader {
    /// `show_existing_frame`.
    #[must_use]
    pub const fn show_existing_frame(&self) -> bool {
        self.show_existing_frame
    }
    /// `frame_to_show_map_idx`, on a `show_existing_frame`.
    #[must_use]
    pub const fn frame_to_show_map_idx(&self) -> Option<u8> {
        self.frame_to_show_map_idx
    }
    /// `frame_type`; on a `show_existing_frame` the shown slot's
    /// `RefFrameType`, `None` when that slot is unknown.
    #[must_use]
    pub const fn frame_type(&self) -> Option<FrameType> {
        self.frame_type
    }
    /// `show_frame`.
    #[must_use]
    pub const fn show_frame(&self) -> bool {
        self.show_frame
    }
    /// `showable_frame` of a coded frame.
    #[must_use]
    pub const fn showable_frame(&self) -> Option<bool> {
        self.showable_frame
    }
    /// `error_resilient_mode` of a coded frame.
    #[must_use]
    pub const fn error_resilient_mode(&self) -> Option<bool> {
        self.error_resilient_mode
    }
    /// `refresh_frame_flags`, read or inferred (`allFrames` for a shown key
    /// frame, a switch frame and a shown existing key frame).
    #[must_use]
    pub const fn refresh_frame_flags(&self) -> Option<u8> {
        self.refresh_frame_flags
    }
    /// `order_hint` (`RefOrderHint` of the shown slot on `show_existing_frame`).
    #[must_use]
    pub const fn order_hint(&self) -> Option<u32> {
        self.order_hint
    }
    /// The frame, upscaled and render sizes.
    #[must_use]
    pub const fn frame_size(&self) -> Option<FrameSize> {
        self.frame_size
    }
    /// `disable_cdf_update`.
    #[must_use]
    pub const fn disable_cdf_update(&self) -> Option<bool> {
        self.coded.disable_cdf_update
    }
    /// `allow_screen_content_tools`, read or inferred.
    #[must_use]
    pub const fn allow_screen_content_tools(&self) -> Option<bool> {
        self.coded.allow_screen_content_tools
    }
    /// `force_integer_mv`, read or inferred (1 on intra frames).
    #[must_use]
    pub const fn force_integer_mv(&self) -> Option<bool> {
        self.coded.force_integer_mv
    }
    /// `current_frame_id` (0 without frame id numbers).
    #[must_use]
    pub const fn current_frame_id(&self) -> Option<u32> {
        self.coded.current_frame_id
    }
    /// `frame_size_override_flag`.
    #[must_use]
    pub const fn frame_size_override_flag(&self) -> Option<bool> {
        self.coded.frame_size_override_flag
    }
    /// `primary_ref_frame` (`PRIMARY_REF_NONE` is 7).
    #[must_use]
    pub const fn primary_ref_frame(&self) -> Option<u8> {
        self.coded.primary_ref_frame
    }
    /// `ref_frame_idx[0..7]` of an inter frame, read or set by §7.8.
    #[must_use]
    pub const fn ref_frame_idx(&self) -> Option<[u8; REFS_PER_FRAME]> {
        self.coded.ref_frame_idx
    }
    /// `allow_intrabc`.
    #[must_use]
    pub const fn allow_intrabc(&self) -> Option<bool> {
        self.coded.allow_intrabc
    }
    /// `allow_high_precision_mv` of an inter frame.
    #[must_use]
    pub const fn allow_high_precision_mv(&self) -> Option<bool> {
        self.coded.allow_high_precision_mv
    }
    /// `use_ref_frame_mvs` of an inter frame.
    #[must_use]
    pub const fn use_ref_frame_mvs(&self) -> Option<bool> {
        self.coded.use_ref_frame_mvs
    }
    /// `disable_frame_end_update_cdf`.
    #[must_use]
    pub const fn disable_frame_end_update_cdf(&self) -> Option<bool> {
        self.coded.disable_frame_end_update_cdf
    }
    /// `tile_info()` (§5.9.15).
    #[must_use]
    pub const fn tile_info(&self) -> Option<TileInfo> {
        self.coded.tile_info
    }
    /// `base_q_idx`.
    #[must_use]
    pub const fn base_q_idx(&self) -> Option<u8> {
        self.coded.base_q_idx
    }
    /// `segmentation_enabled`.
    #[must_use]
    pub const fn segmentation_enabled(&self) -> Option<bool> {
        self.coded.segmentation_enabled
    }
    /// `delta_q_present`.
    #[must_use]
    pub const fn delta_q_present(&self) -> Option<bool> {
        self.coded.delta_q_present
    }
    /// `delta_lf_present`.
    #[must_use]
    pub const fn delta_lf_present(&self) -> Option<bool> {
        self.coded.delta_lf_present
    }
    /// `CodedLossless`.
    #[must_use]
    pub const fn coded_lossless(&self) -> Option<bool> {
        self.coded.coded_lossless
    }
    /// `UsesLr` (§5.9.20).
    #[must_use]
    pub const fn uses_lr(&self) -> Option<bool> {
        self.coded.uses_lr
    }
    /// `reference_select`.
    #[must_use]
    pub const fn reference_select(&self) -> Option<bool> {
        self.coded.reference_select
    }
    /// `skip_mode_present`.
    #[must_use]
    pub const fn skip_mode_present(&self) -> Option<bool> {
        self.coded.skip_mode_present
    }
    /// `allow_warped_motion`.
    #[must_use]
    pub const fn allow_warped_motion(&self) -> Option<bool> {
        self.coded.allow_warped_motion
    }
    /// `reduced_tx_set`.
    #[must_use]
    pub const fn reduced_tx_set(&self) -> Option<bool> {
        self.coded.reduced_tx_set
    }
    /// `apply_grain` (0 when no film grain is read).
    #[must_use]
    pub const fn apply_grain(&self) -> Option<bool> {
        self.coded.apply_grain
    }
    /// `gm_params[LAST_FRAME + j][0..6]` for `j = 0..REFS_PER_FRAME` (§5.9.24;
    /// the shown slot's saved values on `show_existing_frame`, §7.21), `None`
    /// where unknown.
    #[must_use]
    pub const fn gm_params(&self) -> [Option<[i32; GM_PARAM_COUNT]>; REFS_PER_FRAME] {
        self.gm_params
    }
    /// Bits of `uncompressed_header()`, before `byte_alignment()`.
    #[must_use]
    pub const fn header_bits(&self) -> Option<usize> {
        self.header_bits
    }
    /// Bytes of the frame header inside an `OBU_FRAME`, after
    /// `byte_alignment()` (§5.10): where its tile group starts.
    #[must_use]
    pub fn header_bytes(&self) -> Option<usize> {
        self.header_bits
            .map(|bits| bits.div_ceil(AV1_BITS_PER_BYTE))
    }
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
    /// Byte offset of the payload's first byte within the walked slice.
    payload_offset: usize,
    /// Temporal unit ordinal, from zero (OBUs before the first temporal
    /// delimiter of a low-overhead walk share unit zero with it).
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
    let mut units_started = 0usize;
    while at < bytes.len() {
        if out.len() >= limits.max_obus {
            findings.push(ParseFinding::obu(at));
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
        let end = after_size.saturating_add(size);
        if end > bytes.len() {
            findings.push(ParseFinding::obu(start));
            break;
        }
        if size > limits.max_obu_bytes {
            findings.push(ParseFinding::obu(start));
            at = end;
            continue;
        }
        if header.obu_type == ObuType::TemporalDelimiter {
            if units_started >= limits.max_temporal_units {
                findings.push(ParseFinding::obu(start));
                break;
            }
            units_started += 1;
        }
        out.push(Obu {
            header,
            obu_size: size,
            payload: &bytes[after_size..end],
            offset: start,
            payload_offset: after_size,
            temporal_unit: units_started.saturating_sub(1),
            frame_unit: 0,
        });
        at = end;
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
                if obu_end > frame_end || out.len() >= limits.max_obus {
                    findings.push(ParseFinding::obu(obu_at));
                    break;
                }
                if obu_length as usize > limits.max_obu_bytes {
                    findings.push(ParseFinding::obu(obu_at));
                    obu_at = obu_end;
                    continue;
                }
                let Ok(header) = ObuHeader::parse(&bytes[after_length..obu_end]) else {
                    findings.push(ParseFinding::obu(obu_at));
                    break;
                };
                let payload_start = after_length.saturating_add(header.serialized_len());
                let (body_start, body_end) = if header.has_size_field {
                    match read_leb128(&bytes[..obu_end], payload_start) {
                        Ok((size, _, after)) if after <= obu_end => {
                            let declared = after.saturating_add(size as usize);
                            if declared != obu_end {
                                findings.push(ParseFinding::obu(obu_at));
                            }
                            (after, declared.min(obu_end))
                        }
                        _ => {
                            findings.push(ParseFinding::obu(obu_at));
                            break;
                        }
                    }
                } else {
                    (payload_start, obu_end)
                };
                out.push(Obu {
                    header,
                    obu_size: body_end.saturating_sub(body_start),
                    payload: &bytes[body_start..body_end],
                    offset: after_length,
                    payload_offset: body_start,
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

/// One `decode_tile()` of a tile group (§5.11.1), as byte offsets into the
/// payload the layout was parsed from.
#[non_exhaustive]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TileSpan {
    /// Offset of `tile_size_minus_1`, `le(TileSizeBytes)`; `None` for the
    /// last tile of the group, whose size is the rest of the payload.
    size_field_offset: Option<usize>,
    /// Offset of the tile data.
    offset: usize,
    /// Tile data bytes.
    len: usize,
}

impl TileSpan {
    /// Offset of the `tile_size_minus_1` field, absent for the group's last tile.
    #[must_use]
    pub const fn size_field_offset(&self) -> Option<usize> {
        self.size_field_offset
    }
    /// Offset of the tile data.
    #[must_use]
    pub const fn offset(&self) -> usize {
        self.offset
    }
    /// Tile data bytes.
    #[must_use]
    pub const fn len(&self) -> usize {
        self.len
    }
    /// Whether the tile carries no data bytes.
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.len == 0
    }
}

/// The byte layout of one `tile_group_obu()` (§5.11.1): its header fields and
/// where every tile's size field and data lie. Tile data is never read.
#[non_exhaustive]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TileGroupLayout {
    /// `tile_start_and_end_present_flag`, `f(1)` when `NumTiles > 1`.
    tile_start_and_end_present: bool,
    /// `tg_start`.
    tg_start: u32,
    /// `tg_end`.
    tg_end: u32,
    /// `NumTiles` of the frame.
    num_tiles: u32,
    /// Offset of the first byte after the tile-group header and its
    /// `byte_alignment()`.
    header_end: usize,
    /// One span per `decode_tile()`, in tile order.
    tiles: Vec<TileSpan>,
}

impl TileGroupLayout {
    /// Lay out an `OBU_TILE_GROUP` payload under its frame's `tile_info()`.
    pub fn parse(payload: &[u8], tile_info: &TileInfo, limits: &Av1Limits) -> Result<Self> {
        Self::parse_from(payload, 0, tile_info, limits)
    }

    /// Lay out the tile group inside an `OBU_FRAME` payload (§5.10): it starts
    /// after the frame header's `byte_alignment()`. Offsets are relative to
    /// the whole `OBU_FRAME` payload. A header whose length or tile geometry
    /// is unknown is an error.
    pub fn parse_frame(payload: &[u8], header: &FrameHeader, limits: &Av1Limits) -> Result<Self> {
        let start = header
            .header_bytes()
            .ok_or(Error::InvalidInput("frame header length unknown"))?;
        let tile_info = header
            .tile_info()
            .ok_or(Error::InvalidInput("frame tile_info unknown"))?;
        Self::parse_from(payload, start, &tile_info, limits)
    }

    fn parse_from(
        payload: &[u8],
        start: usize,
        tile_info: &TileInfo,
        limits: &Av1Limits,
    ) -> Result<Self> {
        let num_tiles = tile_info.num_tiles();
        if num_tiles == 0 || num_tiles as usize > limits.max_tiles {
            return Err(Error::InvalidInput("tile count exceeds caller limit"));
        }
        let mut reader = BitReader::starting_at(payload, start.saturating_mul(AV1_BITS_PER_BYTE))
            .map_err(BitError::into_error::<Error>)?;
        let present = num_tiles > 1 && read_flag(&mut reader, "tile_start_and_end_present_flag")?;
        let (tg_start, tg_end) = if present {
            let bits = tile_info.cols_log2 + tile_info.rows_log2;
            let first = read_field(&mut reader, bits, "tg_start")?;
            let last = read_field(&mut reader, bits, "tg_end")?;
            if last >= num_tiles || first > last {
                return Err(Error::from(InvalidValue::new(
                    "tg_end",
                    u64::from(last),
                    "tg_start <= tg_end < NumTiles",
                )));
            }
            (first, last)
        } else {
            (0, num_tiles - 1)
        };
        reader.align_to_byte();
        let header_end = reader.bits_read() / AV1_BITS_PER_BYTE;
        let mut cursor = header_end;
        let mut tiles = Vec::new();
        for tile in tg_start..=tg_end {
            let (size_field_offset, len) = if tile == tg_end {
                (None, payload.len().saturating_sub(cursor))
            } else {
                let width = tile_info
                    .tile_size_bytes
                    .ok_or(Error::InvalidInput("missing TileSizeBytes"))?
                    as usize;
                let field = payload
                    .get(cursor..cursor.saturating_add(width))
                    .ok_or_else(|| {
                        BufferTooShort::new(
                            width,
                            payload.len().saturating_sub(cursor),
                            "tile_size_minus_1",
                        )
                    })?;
                let size = field.iter().rev().fold(0usize, |value, byte| {
                    (value << AV1_BITS_PER_BYTE) | usize::from(*byte)
                });
                let offset = cursor;
                cursor += width;
                (Some(offset), size.saturating_add(1))
            };
            if cursor.saturating_add(len) > payload.len() {
                return Err(Error::from(BufferTooShort::new(
                    len,
                    payload.len().saturating_sub(cursor),
                    "decode_tile",
                )));
            }
            tiles.push(TileSpan {
                size_field_offset,
                offset: cursor,
                len,
            });
            cursor += len;
        }
        Ok(Self {
            tile_start_and_end_present: present,
            tg_start,
            tg_end,
            num_tiles,
            header_end,
            tiles,
        })
    }

    /// `tile_start_and_end_present_flag`.
    #[must_use]
    pub const fn tile_start_and_end_present(&self) -> bool {
        self.tile_start_and_end_present
    }
    /// `tg_start`.
    #[must_use]
    pub const fn tg_start(&self) -> u32 {
        self.tg_start
    }
    /// `tg_end`.
    #[must_use]
    pub const fn tg_end(&self) -> u32 {
        self.tg_end
    }
    /// Whether this group holds the frame's last tile (`tg_end == NumTiles - 1`),
    /// which ends the frame (§5.11.1).
    #[must_use]
    pub const fn ends_frame(&self) -> bool {
        self.tg_end + 1 == self.num_tiles
    }
    /// Offset of the first byte after the tile-group header and its alignment.
    #[must_use]
    pub const fn header_end(&self) -> usize {
        self.header_end
    }
    /// Bytes before the first tile's data: the frame header (in an
    /// `OBU_FRAME`), the tile-group header and the first tile's size field.
    #[must_use]
    pub fn clear_prefix(&self) -> usize {
        self.tiles
            .first()
            .map_or(self.header_end, |tile| tile.offset)
    }
    /// One span per `decode_tile()`, in tile order.
    #[must_use]
    pub fn tiles(&self) -> &[TileSpan] {
        &self.tiles
    }
}

/// What one temporal unit contributes to a random-access decision (§7.5).
#[non_exhaustive]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TemporalUnitFacts {
    /// An `OBU_TEMPORAL_DELIMITER` was present.
    has_temporal_delimiter: bool,
    /// A sequence header OBU appeared before the unit's first frame header.
    sequence_header_first: bool,
    /// `frame_type` of the first frame header (`None` when absent or unknown).
    first_frame_type: Option<FrameType>,
    /// `show_frame` of the first frame header.
    first_show_frame: bool,
    /// `show_existing_frame` of the first frame header.
    first_show_existing_frame: bool,
    /// `temporal_id` of the first frame header's OBU (0 without extension).
    first_temporal_id: u8,
    /// A frame header appeared in this unit.
    has_frame: bool,
    /// A key frame was coded in this unit (shown or not).
    has_key_frame: bool,
    /// A `show_existing_frame` header appeared in this unit.
    show_existing_frame: bool,
    /// `RefFrameType` of the slot the unit's last `show_existing_frame`
    /// showed, `None` when absent or unknown (§7.21).
    shown_existing_frame_type: Option<FrameType>,
}

impl TemporalUnitFacts {
    const EMPTY: Self = Self {
        has_temporal_delimiter: false,
        sequence_header_first: false,
        first_frame_type: None,
        first_show_frame: false,
        first_show_existing_frame: false,
        first_temporal_id: 0,
        has_frame: false,
        has_key_frame: false,
        show_existing_frame: false,
        shown_existing_frame_type: None,
    };

    /// §7.5: the unit starts a new coded video sequence, so it is a random
    /// access point: a sequence header OBU precedes the first frame header,
    /// and that header has `frame_type == KEY_FRAME`, `show_frame == 1`,
    /// `show_existing_frame == 0` and `temporal_id == 0`.
    #[must_use]
    pub fn is_random_access_point(&self) -> bool {
        self.sequence_header_first
            && self.first_frame_type == Some(FrameType::Key)
            && self.first_show_frame
            && !self.first_show_existing_frame
            && self.first_temporal_id == 0
    }

    /// The unit shows an earlier hidden key frame through
    /// `show_existing_frame` (§7.21): decoding can start at the key frame's
    /// own temporal unit and present from this one.
    #[must_use]
    pub fn shows_existing_key_frame(&self) -> bool {
        self.shown_existing_frame_type == Some(FrameType::Key)
    }

    /// An `OBU_TEMPORAL_DELIMITER` was present.
    #[must_use]
    pub const fn has_temporal_delimiter(&self) -> bool {
        self.has_temporal_delimiter
    }
    /// A sequence header OBU appeared before the unit's first frame header.
    #[must_use]
    pub const fn sequence_header_first(&self) -> bool {
        self.sequence_header_first
    }
    /// `frame_type` of the first frame header.
    #[must_use]
    pub const fn first_frame_type(&self) -> Option<FrameType> {
        self.first_frame_type
    }
    /// `show_frame` of the first frame header.
    #[must_use]
    pub const fn first_show_frame(&self) -> bool {
        self.first_show_frame
    }
    /// `show_existing_frame` of the first frame header.
    #[must_use]
    pub const fn first_show_existing_frame(&self) -> bool {
        self.first_show_existing_frame
    }
    /// `temporal_id` of the first frame header's OBU.
    #[must_use]
    pub const fn first_temporal_id(&self) -> u8 {
        self.first_temporal_id
    }
    /// A frame header appeared in this unit.
    #[must_use]
    pub const fn has_frame(&self) -> bool {
        self.has_frame
    }
    /// A key frame was coded in this unit.
    #[must_use]
    pub const fn has_key_frame(&self) -> bool {
        self.has_key_frame
    }
    /// A `show_existing_frame` header appeared in this unit.
    #[must_use]
    pub const fn show_existing_frame(&self) -> bool {
        self.show_existing_frame
    }
    /// `RefFrameType` of the slot the unit's last `show_existing_frame` showed.
    #[must_use]
    pub const fn shown_existing_frame_type(&self) -> Option<FrameType> {
        self.shown_existing_frame_type
    }
}

/// Follows the OBUs of a walk in order and reads each frame header once: the
/// latest sequence header applies, and every `OBU_FRAME_HEADER` or
/// `OBU_FRAME` goes through [`FrameHeader::parse`] with one [`DecoderState`].
/// A second frame header while `SeenFrameHeader` is 1 is non-conforming
/// (§5.9.1, §7.5), so each one starts a new frame; an
/// `OBU_REDUNDANT_FRAME_HEADER` is a copy and is never read.
#[non_exhaustive]
#[derive(Clone, Debug, Default)]
pub struct FrameTracker {
    sequence: Option<SequenceHeader>,
    state: DecoderState,
    current: Option<FrameHeader>,
    seen_frame_header: bool,
    /// `TileNum` the next tile group of the current frame must start at
    /// (§6.10.1), while the frame is open and its tile count known.
    next_tile: Option<u32>,
}

/// §6.10.1: the last tile group of each frame ends at the last tile.
const FRAME_ENDS_AT_LAST_TILE: &str =
    "tg_end of the last tile group of a frame equals NumTiles - 1";
/// §6.10.1: tile groups arrive in order.
const TILE_GROUP_IN_ORDER: &str = "tg_start equals TileNum when the tile group starts";
/// §6.10.1: an `OBU_FRAME` carries the whole frame's tiles.
const FRAME_OBU_WHOLE: &str = "tile_start_and_end_present_flag is 0 in an OBU_FRAME";
/// §6.8.14: the CDF update tile exists.
const CONTEXT_TILE_EXISTS: &str = "context_update_tile_id is less than TileCols * TileRows";

impl FrameTracker {
    /// Nothing seen yet: no sequence header and no known reference slot.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// The sequence header in force.
    #[must_use]
    pub fn sequence(&self) -> Option<&SequenceHeader> {
        self.sequence.as_ref()
    }

    /// The reference state after the OBUs pushed so far.
    #[must_use]
    pub fn state(&self) -> &DecoderState {
        &self.state
    }

    /// Take one OBU. Returns the frame header when this OBU started a new
    /// frame (a frame header before any sequence header is not read).
    ///
    /// A malformed sequence or frame header is a [`ParseFinding`]: the
    /// sequence header (for the former) and every reference slot are
    /// forgotten, and the walk goes on. So is an `OBU_REDUNDANT_FRAME_HEADER`
    /// outside a frame (§6.8.1). A broken tile-group conformance requirement
    /// (§6.10.1: tile groups in order, the frame's last ending at its last
    /// tile, none signalled inside an `OBU_FRAME`; `context_update_tile_id`
    /// within the frame) is a [`ParseFinding::Av1Conformance`].
    pub fn push(
        &mut self,
        obu: &Obu<'_>,
        limits: &Av1Limits,
        findings: &mut Findings,
    ) -> Option<&FrameHeader> {
        match obu.header.obu_type {
            ObuType::TemporalDelimiter => {
                self.close_frame(obu.offset, findings);
                self.seen_frame_header = false;
            }
            ObuType::SequenceHeader => match SequenceHeader::parse(obu.payload, limits) {
                Ok(seq) => self.sequence = Some(seq),
                Err(error) => {
                    findings.push(ParseFinding::parameter_set("AV1 sequence header", &error));
                    self.sequence = None;
                    self.forget();
                }
            },
            ObuType::RedundantFrameHeader if !self.seen_frame_header => {
                findings.push(ParseFinding::obu(obu.offset));
            }
            ObuType::FrameHeader | ObuType::Frame => {
                self.close_frame(obu.offset, findings);
                let seq = self.sequence.as_ref()?;
                let header = match FrameHeader::parse(obu, seq, limits, &mut self.state) {
                    Ok(header) => header,
                    Err(error) => {
                        findings.push(ParseFinding::parameter_set("AV1 frame header", &error));
                        self.forget();
                        return None;
                    }
                };
                self.seen_frame_header = !header.show_existing_frame;
                self.next_tile = None;
                if let Some(tile_info) = header.tile_info()
                    && !header.show_existing_frame
                {
                    if tile_info.context_update_tile_id >= tile_info.num_tiles() {
                        findings.push(ParseFinding::av1_conformance(
                            obu.offset,
                            CONTEXT_TILE_EXISTS,
                        ));
                    }
                    self.next_tile = Some(0);
                }
                if obu.header.obu_type == ObuType::Frame {
                    let layout = TileGroupLayout::parse_frame(obu.payload, &header, limits);
                    self.tile_group(layout.ok(), obu.offset, true, findings);
                }
                self.current = Some(header);
                return self.current.as_ref();
            }
            ObuType::TileGroup => {
                let tile_info = self.current.as_ref().and_then(FrameHeader::tile_info);
                let layout = tile_info.and_then(|tile_info| {
                    TileGroupLayout::parse(obu.payload, &tile_info, limits).ok()
                });
                self.tile_group(layout, obu.offset, false, findings);
            }
            _ => {}
        }
        None
    }

    fn forget(&mut self) {
        self.state.forget();
        self.current = None;
        self.seen_frame_header = false;
        self.next_tile = None;
    }

    /// A frame still waiting for tiles when the next frame or temporal unit
    /// starts never reached its last tile (§6.10.1).
    fn close_frame(&mut self, offset: usize, findings: &mut Findings) {
        if self.next_tile.take().is_some() {
            findings.push(ParseFinding::av1_conformance(
                offset,
                FRAME_ENDS_AT_LAST_TILE,
            ));
        }
    }

    fn tile_group(
        &mut self,
        layout: Option<TileGroupLayout>,
        offset: usize,
        in_frame_obu: bool,
        findings: &mut Findings,
    ) {
        let Some(layout) = layout else {
            self.next_tile = None;
            return;
        };
        if in_frame_obu && layout.tile_start_and_end_present {
            findings.push(ParseFinding::av1_conformance(offset, FRAME_OBU_WHOLE));
        }
        if let Some(expected) = self.next_tile
            && layout.tg_start != expected
        {
            findings.push(ParseFinding::av1_conformance(offset, TILE_GROUP_IN_ORDER));
        }
        if layout.ends_frame() {
            self.next_tile = None;
            self.seen_frame_header = false;
        } else {
            self.next_tile = Some(layout.tg_end.saturating_add(1));
        }
    }
}

/// Classify the temporal units of a walk from its start (§7.5), reading the
/// frame headers through one [`FrameTracker`]; a malformed header is a
/// finding, not a failed walk. Only the caller's temporal-unit limit fails it.
pub fn classify_temporal_units(
    obus: &[Obu<'_>],
    limits: &Av1Limits,
    findings: &mut Findings,
) -> Result<Vec<TemporalUnitFacts>> {
    let mut facts: Vec<TemporalUnitFacts> = Vec::new();
    let mut tracker = FrameTracker::new();
    let mut unit = None;
    for obu in obus {
        if unit != Some(obu.temporal_unit) {
            if facts.len() >= limits.max_temporal_units {
                return Err(Error::InvalidInput("temporal units exceed caller limit"));
            }
            facts.push(TemporalUnitFacts::EMPTY);
            unit = Some(obu.temporal_unit);
        }
        let Some(entry) = facts.last_mut() else {
            continue;
        };
        match obu.header.obu_type {
            ObuType::TemporalDelimiter => entry.has_temporal_delimiter = true,
            ObuType::SequenceHeader if !entry.has_frame => entry.sequence_header_first = true,
            _ => {}
        }
        let is_frame = matches!(
            obu.header.obu_type,
            ObuType::FrameHeader | ObuType::RedundantFrameHeader | ObuType::Frame
        );
        let first = is_frame && !entry.has_frame;
        entry.has_frame |= is_frame;
        let Some(header) = tracker.push(obu, limits, findings) else {
            continue;
        };
        if first {
            entry.first_frame_type = header.frame_type;
            entry.first_show_frame = header.show_frame;
            entry.first_show_existing_frame = header.show_existing_frame;
            entry.first_temporal_id = obu
                .header
                .extension
                .map_or(0, |extension| extension.temporal_id);
        }
        if header.show_existing_frame {
            entry.show_existing_frame = true;
            entry.shown_existing_frame_type = header.frame_type;
        } else {
            entry.has_key_frame |= header.frame_type == Some(FrameType::Key);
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
    /// `decoder_model_present_for_this_op[i]`.
    #[must_use]
    pub const fn decoder_model_present(&self) -> bool {
        self.decoder_model_present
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
    /// Byte offset of this OBU's first header byte within the walked slice.
    #[must_use]
    pub const fn offset(&self) -> usize {
        self.offset
    }
    /// Byte offset of the payload's first byte within the walked slice:
    /// add it to a payload-relative offset such as [`TileSpan::offset`] to
    /// address the walked bytes.
    #[must_use]
    pub const fn payload_offset(&self) -> usize {
        self.payload_offset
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

    /// `delta_frame_id_length_minus_2` (§5.5.1).
    #[must_use]
    pub const fn delta_frame_id_length_minus_2(&self) -> u8 {
        self.delta_frame_id_length_minus_2
    }

    /// `frame_width_bits_minus_1 + 1` (§5.5.1).
    #[must_use]
    pub const fn frame_width_bits(&self) -> u32 {
        self.frame_width_bits
    }

    /// `frame_height_bits_minus_1 + 1` (§5.5.1).
    #[must_use]
    pub const fn frame_height_bits(&self) -> u32 {
        self.frame_height_bits
    }

    /// `seq_force_integer_mv` (§5.5.1).
    #[must_use]
    pub const fn force_integer_mv(&self) -> u8 {
        self.force_integer_mv
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn read_ns_handles_the_largest_range() {
        let bytes = [0xFF; 8];
        for n in [u32::MAX, u32::MAX - 1, (1 << 31) + 1] {
            let mut reader = BitReader::new(&bytes);
            let value = read_ns(&mut reader, n).expect("ns over the whole u32 range");
            assert!(value < n, "{value} < {n}");
        }
    }
}
