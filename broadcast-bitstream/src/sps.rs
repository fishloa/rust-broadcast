//! H.264 / H.265 / H.266 sequence parameter set (SPS) decode.
//!
//! Decodes the fields a consumer needs — profile / level / dimensions / chroma /
//! bit-depth / frame rate — from a raw SPS NAL unit (the 1- or 2-byte NAL
//! header included), as it arrives from `annexb::iter_annexb_nals` or out of a
//! container's decoder configuration record.
//!
//! H.264 is under the `h264` feature, H.265 under `hevc` and H.266 under `vvc`;
//! `rfc6381_mp4a` has no feature (it describes an audio configuration), and the
//! per-codec RFC 6381 helpers follow their codec.
//!
//! # Spec citations
//!
//! - **H.264 SPS**: ITU-T H.264 §7.3.2.1.1 (sequence parameter set data).
//! - **H.264 VUI**: ITU-T H.264 §E.1.1 (vui_parameters), §E.2.1 (timing_info
//!   `time_scale / (2 × num_units_in_tick)`. Tier rules (normative vs.
//!   convention) and the HEVC HRD fixed-pic-rate / ClockTick derivation are
//!   transcribed in `private/specs-verified/mpeg/transmux/codec/vui-timing-frame-rate.md`.
//! - **H.265 SPS + PTL**: ITU-T H.265 §7.3.2.2 (SPS) + §7.3.3 (profile_tier_level).
//! - **H.265 VPS timing**: ITU-T H.265 §7.3.2.1 (VPS) — `vps_timing_info_present_flag`,
//!   `vps_num_units_in_tick`, `vps_time_scale`; inheritance into the SPS VUI per
//!   `private/specs-verified/mpeg/transmux/codec/hevc-vps-timing.md` (§3-§4).
//! - **Coded dimensions**: see `fixtures/ts/PROVENANCE.md`.
//! - **Emulation prevention**: H.264 §7.3 bullet 1 (leading zero_byte),
//!   §7.4.1 NAL semantics (emulation_prevention_three_byte); H.265 §7.4.2.1.

#[cfg(any(feature = "h264", feature = "hevc", feature = "vvc"))]
use crate::Error;
#[cfg(any(feature = "h264", feature = "hevc", feature = "vvc"))]
use crate::Result;
#[cfg(any(feature = "h264", feature = "hevc", feature = "vvc"))]
use crate::bitreader::BitReader;
#[cfg(any(feature = "h264", feature = "hevc"))]
use crate::facts::{
    AspectRatioIdc, ColourDescription, EXTENDED_SAR_IDC, PictureRect, VideoFormat, VideoSignalType,
};
#[cfg(feature = "hevc")]
use crate::nal::HEVC_NAL_HEADER_LEN;
#[cfg(feature = "hevc")]
use alloc::vec::Vec;
#[cfg(any(feature = "h264", feature = "hevc"))]
use broadcast_core::error::InvalidValue;
#[cfg(any(feature = "h264", feature = "hevc", feature = "vvc"))]
use broadcast_core::len::need_in;

#[cfg(feature = "vvc")]
mod vvc;
#[cfg(feature = "vvc")]
pub use vvc::*;

// ---------------------------------------------------------------------------
// Shared bit widths and field limits
// ---------------------------------------------------------------------------

/// Bit widths of the fixed-width `u(n)` fields read below.
#[cfg(any(feature = "hevc", feature = "vvc"))]
const U2_BITS: usize = 2;
#[cfg(any(feature = "hevc", feature = "vvc"))]
const U3_BITS: usize = 3;
#[cfg(any(feature = "h264", feature = "hevc", feature = "vvc"))]
const U4_BITS: usize = 4;
#[cfg(feature = "hevc")]
const U5_BITS: usize = 5;
#[cfg(feature = "hevc")]
const U6_BITS: usize = 6;
#[cfg(feature = "vvc")]
const U7_BITS: usize = 7;
#[cfg(feature = "hevc")]
const U16_BITS: usize = u16::BITS as usize;
#[cfg(feature = "hevc")]
const U48_BITS: usize = 48;

/// Byte width of an H.264 SPS header: NAL header + `profile_idc` +
/// `constraint_set_flags` + `level_idc` (ITU-T H.264 §7.3.2.1.1).
#[cfg(feature = "h264")]
const AVC_SPS_HEADER_LEN: usize = 4;
/// Offset of `constraint_set_flags` in an H.264 SPS NAL unit.
#[cfg(feature = "h264")]
const AVC_SPS_CONSTRAINT_FLAGS_OFFSET: usize = 2;
/// Offset of `level_idc` in an H.264 SPS NAL unit.
#[cfg(feature = "h264")]
const AVC_SPS_LEVEL_IDC_OFFSET: usize = 3;
/// Byte width of a VVC NAL header (ITU-T H.266 §7.3.1.2).
#[cfg(feature = "vvc")]
const VVC_NAL_HEADER_LEN: usize = 2;

/// `bit_depth_*_minus8` is offset by this to give the bit depth.
#[cfg(any(feature = "h264", feature = "hevc"))]
const BIT_DEPTH_MINUS8_OFFSET: u8 = 8;
/// Largest `chroma_format_idc` (ITU-T H.264 §7.4.2.1 / H.265 Table 6-1).
#[cfg(any(feature = "h264", feature = "hevc"))]
const CHROMA_FORMAT_IDC_MAX: u8 = 3;
/// Largest `bit_depth_luma/chroma_minus8` in an H.264 SPS (§7.4.2.1).
#[cfg(feature = "h264")]
const H264_BIT_DEPTH_MINUS8_MAX: u64 = 6;
/// Largest `bit_depth_luma/chroma_minus8` in an H.265 SPS (§7.4.3.2).
#[cfg(feature = "hevc")]
const HEVC_BIT_DEPTH_MINUS8_MAX: u64 = 8;
/// Default `chroma_format_idc` when the high-profile branch is absent.
#[cfg(feature = "h264")]
const DEFAULT_CHROMA_FORMAT_IDC: u8 = 1;
/// Default luma/chroma bit depth when the high-profile branch is absent.
#[cfg(feature = "h264")]
const DEFAULT_BIT_DEPTH: u8 = 8;

/// Scaling lists in a 4:2:0/4:2:2 SPS (ITU-T H.264 §7.3.2.1.1).
#[cfg(feature = "h264")]
const SCALING_LIST_COUNT: usize = 8;
/// Scaling lists in a separate-colour-plane (4:4:4) SPS.
#[cfg(feature = "h264")]
const SCALING_LIST_COUNT_SEPARATE_COLOUR_PLANE: usize = 12;
/// First scaling-list index whose table has 64 coefficients.
#[cfg(feature = "h264")]
const SCALING_LIST_LARGE_START_INDEX: usize = 6;
/// Coefficients in the first six H.264 scaling lists.
#[cfg(feature = "h264")]
const SCALING_LIST_SMALL_LEN: usize = 16;
/// Coefficients in the remaining H.264 scaling lists.
#[cfg(feature = "h264")]
const SCALING_LIST_LEN: usize = 64;
/// Initial `last_scale`/`next_scale` (ITU-T H.264 §7.3.2.1.1).
#[cfg(feature = "h264")]
const DEFAULT_SCALING_VALUE: i64 = 8;
/// Modulus of the scaling-list delta recurrence.
#[cfg(feature = "h264")]
const SCALING_MODULUS: i64 = 256;

/// Largest `log2_max_frame_num_minus4` (§7.4.2.1.1).
#[cfg(feature = "h264")]
const LOG2_MAX_FRAME_NUM_MINUS4_MAX: u64 = 12;
/// Offset from `log2_max_frame_num_minus4` to `log2_max_frame_num`.
#[cfg(feature = "h264")]
const LOG2_MAX_FRAME_NUM_MINUS4_OFFSET: u8 = 4;
/// Largest `log2_max_pic_order_cnt_lsb_minus4` (H.264 §7.4.2.1.1, H.265 §7.4.3.2.1).
#[cfg(any(feature = "h264", feature = "hevc"))]
const LOG2_MAX_POC_LSB_MINUS4_MAX: u64 = 12;
/// Offset from `log2_max_pic_order_cnt_lsb_minus4` to
/// `log2_max_pic_order_cnt_lsb`.
#[cfg(any(feature = "h264", feature = "hevc"))]
const LOG2_MAX_POC_LSB_MINUS4_OFFSET: u64 = 4;

/// `frame_mbs_only_flag` converts map units to frame MB units as
/// `2 - frame_mbs_only_flag` (§7.4.2.1.1).
#[cfg(feature = "h264")]
const FRAME_MBS_ONLY_FACTOR: u64 = 2;
/// Divisor converting `time_scale` to a frame rate (H.264 §E.2.1:
/// `time_scale / (2 * num_units_in_tick)`).
#[cfg(feature = "h264")]
const AVC_TICKS_PER_FRAME: f32 = 2.0;

/// Largest `vps_num_layer_sets_minus1` accepted by the VPS timing walk.
#[cfg(feature = "hevc")]
const VPS_NUM_LAYER_SETS_MINUS1_MAX: u64 = 1023;
/// Size-id count in HEVC `scaling_list_data()` (ITU-T H.265 §7.3.4).
#[cfg(feature = "hevc")]
const SCALING_LIST_SIZE_ID_COUNT: u32 = 4;
/// Largest `size_id` in HEVC `scaling_list_data()`.
#[cfg(feature = "hevc")]
const SCALING_LIST_MAX_SIZE_ID: u32 = 3;
/// Matrix count for `size_id` 0..=2 (H.265 §7.3.4).
#[cfg(feature = "hevc")]
const SCALING_LIST_MATRIX_COUNT: u32 = 6;
/// Matrix count for `size_id` 3 (H.265 §7.3.4).
#[cfg(feature = "hevc")]
const SCALING_LIST_MATRIX_COUNT_4X4: u32 = 2;
/// Maximum coefficient count of an HEVC scaling list.
#[cfg(feature = "hevc")]
const SCALING_COEF_NUM_MAX: u32 = 64;
/// Base log2 coefficient count in an HEVC scaling list.
#[cfg(feature = "hevc")]
const SCALING_COEF_BITS_BASE: u32 = 4;
/// Largest `num_short_term_ref_pic_sets` (H.265 §7.4.3.2).
#[cfg(feature = "hevc")]
const NUM_SHORT_TERM_REF_PIC_SETS_MAX: u64 = 64;
/// Exclusive limit of `abs_delta_rps_minus1` (H.265 §7.4.8: ≤ 2^15-1).
#[cfg(feature = "hevc")]
const ABS_DELTA_RPS_MINUS1_LIMIT: u64 = 1 << 15;

/// Maximum number of HEVC sub-layers (`MaxNumSubLayersMinus1` + 1).
#[cfg(feature = "hevc")]
const HEVC_MAX_SUB_LAYERS: usize = 8;
/// Maximum number of VVC sub-layers (`MaxNumSubLayersMinus1` + 1).
#[cfg(feature = "vvc")]
const VVC_MAX_SUB_LAYERS: usize = 8;

// ---------------------------------------------------------------------------
// H.264 helpers
// ---------------------------------------------------------------------------

/// Profiles that require the high-profile SPS branch (§7.3.2.1.1):
/// chroma_format_idc, bit_depth_*_minus8, and optionally scaling lists.
#[cfg(feature = "h264")]
const H264_HIGH_PROFILES: &[u8] = &[100, 110, 122, 244, 44, 83, 86, 118, 128, 138, 139, 134, 135];

/// Whether `profile_idc` selects the high-profile SPS branch (§7.3.2.1.1):
/// `chroma_format_idc`, `bit_depth_*_minus8` and optionally scaling lists.
#[cfg(feature = "h264")]
pub fn is_high_profile(profile_idc: u8) -> bool {
    H264_HIGH_PROFILES.contains(&profile_idc)
}

/// Narrow a `read_ue` result to `u8` only after checking it against the
/// field's spec-bounded maximum. A raw `as u8` silently truncates hostile
/// wire values, which then feed dimension/loop arithmetic.
#[cfg(any(feature = "h264", feature = "hevc"))]
fn ue_to_u8(v: u64, spec_max: u64, field: &'static str) -> Result<u8> {
    if v > spec_max {
        return Err(Error::InvalidValue(InvalidValue::new(
            field,
            v,
            "out of spec range",
        )));
    }
    u8::try_from(v)
        .map_err(|_| Error::InvalidValue(InvalidValue::new(field, v, "does not fit in u8")))
}

/// `bit_depth_*_minus8` → bit depth, checked end to end (never a raw
/// `read_ue(..)? as u8 + 8`, which overflowed for hostile values).
#[cfg(any(feature = "h264", feature = "hevc"))]
fn ue_bit_depth(minus8: u64, spec_max: u64, field: &'static str) -> Result<u8> {
    let minus8 = ue_to_u8(minus8, spec_max, field)?;
    minus8
        .checked_add(BIT_DEPTH_MINUS8_OFFSET)
        .ok_or(Error::InvalidValue(InvalidValue::new(
            field,
            minus8 as u64,
            "bit depth overflow",
        )))
}

/// Computed SubWidthC / SubHeightC from `chroma_format_idc`
/// (ITU-T H.264 Table 6-1).
#[cfg(feature = "h264")]
fn sub_width_c(chroma_format_idc: u8) -> u32 {
    match chroma_format_idc {
        0 => 1,
        1 => 2,
        2 => 2,
        _ => 1,
    }
}

#[cfg(feature = "h264")]
fn sub_height_c(chroma_format_idc: u8) -> u32 {
    match chroma_format_idc {
        0 => 1,
        1 => 2,
        2 => 1,
        _ => 1,
    }
}

// ---------------------------------------------------------------------------
// AvcSpsInfo
// ---------------------------------------------------------------------------

/// `fps` field note retained for compatibility; see `decode_avc_vui_timing`.
#[cfg(feature = "h264")]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct AvcVuiTiming {
    num_units_in_tick: u32,
    time_scale: u32,
    fixed_frame_rate: bool,
}

#[cfg(feature = "h264")]
impl AvcVuiTiming {
    /// `num_units_in_tick` from VUI `timing_info` (ITU-T H.264 §E.1.1).
    pub fn num_units_in_tick(&self) -> u32 {
        self.num_units_in_tick
    }

    /// `time_scale` from VUI `timing_info` (ITU-T H.264 §E.1.1).
    pub fn time_scale(&self) -> u32 {
        self.time_scale
    }

    /// `fixed_frame_rate_flag` from VUI `timing_info` (ITU-T H.264 §E.1.1).
    ///
    /// `true` (normative tier): the output interval between consecutive
    /// pictures is constrained to `2 * num_units_in_tick / time_scale`.
    /// `false` (or absent, inferred 0): no such constraint; the same value is
    /// only an implementation-defined convention.
    pub fn fixed_frame_rate(&self) -> bool {
        self.fixed_frame_rate
    }
}

/// Decoded fields from an H.264/AVC sequence parameter set.
///
/// The decoder is the only producer, so a newly decoded field is an additive
/// change for a consumer.
#[cfg(feature = "h264")]
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct AvcSpsInfo {
    profile_idc: u8,
    constraint_flags: u8,
    level_idc: u8,
    chroma_format_idc: u8,
    separate_colour_plane: bool,
    bit_depth_luma: u8,
    bit_depth_chroma: u8,
    frame_mbs_only: bool,
    width: u32,
    height: u32,
    num_units_in_tick: Option<u32>,
    time_scale: Option<u32>,
    fps: Option<f32>,
}

#[cfg(feature = "h264")]
impl AvcSpsInfo {
    /// `profile_idc` — SPS byte index 1.
    pub fn profile_idc(&self) -> u8 {
        self.profile_idc
    }

    /// The constraint-flags byte (SPS byte index 2 verbatim):
    /// constraint_set0..5 `[7:2]` + reserved_zero_2bits `[1:0]`.
    pub fn constraint_flags(&self) -> u8 {
        self.constraint_flags
    }

    /// `level_idc` — SPS byte index 3.
    pub fn level_idc(&self) -> u8 {
        self.level_idc
    }

    /// `chroma_format_idc` (defaults to 1 for non-high profiles).
    pub fn chroma_format_idc(&self) -> u8 {
        self.chroma_format_idc
    }

    /// `separate_colour_plane_flag`
    pub fn separate_colour_plane(&self) -> bool {
        self.separate_colour_plane
    }

    /// `bit_depth_luma` (= `bit_depth_luma_minus8 + 8`, default 8).
    pub fn bit_depth_luma(&self) -> u8 {
        self.bit_depth_luma
    }

    /// `bit_depth_chroma` (= `bit_depth_chroma_minus8 + 8`, default 8).
    pub fn bit_depth_chroma(&self) -> u8 {
        self.bit_depth_chroma
    }

    /// `frame_mbs_only_flag`
    pub fn frame_mbs_only(&self) -> bool {
        self.frame_mbs_only
    }

    /// Coded width in luma samples (after frame cropping).
    pub fn width(&self) -> u32 {
        self.width
    }

    /// Coded height in luma samples (after frame cropping).
    pub fn height(&self) -> u32 {
        self.height
    }

    /// `num_units_in_tick` from VUI `timing_info` (ITU-T H.264 §E.1.1).
    ///
    /// Present only when `vui_parameters_present_flag` and
    /// `timing_info_present_flag` are both 1 in the SPS.
    pub fn num_units_in_tick(&self) -> Option<u32> {
        self.num_units_in_tick
    }

    /// `time_scale` from VUI `timing_info` (ITU-T H.264 §E.1.1).
    ///
    /// Present only when `vui_parameters_present_flag` and
    /// `timing_info_present_flag` are both 1 in the SPS.
    pub fn time_scale(&self) -> Option<u32> {
        self.time_scale
    }

    /// Frame rate derived from VUI `timing_info` (ITU-T H.264 §E.2.1):
    /// `time_scale / (2 × num_units_in_tick)`.
    ///
    /// `None` when `vui_parameters_present_flag` or `timing_info_present_flag`
    /// is 0, or when `num_units_in_tick` is 0.
    pub fn fps(&self) -> Option<f32> {
        self.fps
    }
}

/// Decode an H.264 SPS RBSP.
///
/// `sps_bytes` is the raw NAL unit including the 1-byte NAL header
/// (as returned by [`iter_annexb_nals`](crate::iter_annexb_nals)).
/// The NAL header byte is skipped; decoding starts at the next byte.
#[cfg(feature = "h264")]
pub fn decode_avc_sps(sps_bytes: &[u8]) -> Result<AvcSpsInfo> {
    decode_avc_sps_inner(sps_bytes).map(|(info, _, _, _, _)| info)
}

#[cfg(feature = "h264")]
fn build_avc_sps_info(
    profile_idc: u8,
    constraint_flags: u8,
    level_idc: u8,
    chroma_format_idc: u8,
    separate_colour_plane: bool,
    bit_depth_luma: u8,
    bit_depth_chroma: u8,
    frame_mbs_only: bool,
    width: u32,
    height: u32,
    timing: (Option<u32>, Option<u32>, Option<f32>),
) -> AvcSpsInfo {
    AvcSpsInfo {
        profile_idc,
        constraint_flags,
        level_idc,
        chroma_format_idc,
        separate_colour_plane,
        bit_depth_luma,
        bit_depth_chroma,
        frame_mbs_only,
        width,
        height,
        num_units_in_tick: timing.0,
        time_scale: timing.1,
        fps: timing.2,
    }
}

/// The SPS fields a slice-header parser needs (ITU-T H.264 §7.3.3 reads
/// `frame_num`, `field_pic_flag`, `pic_order_cnt_lsb`, … with widths and
/// presence conditions taken from the SPS).
#[cfg(feature = "h264")]
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AvcSliceSps {
    sps_id: u8,
    separate_colour_plane: bool,
    log2_max_frame_num: u8,
    pic_order_cnt_type: u8,
    log2_max_poc_lsb: u8,
    delta_pic_order_always_zero: bool,
    frame_mbs_only: bool,
    mb_adaptive_frame_field: bool,
    chroma_array_type: u8,
    pic_size_in_map_units: u64,
    pic_timing: Option<AvcPicTimingLayout>,
}

#[cfg(feature = "h264")]
impl AvcSliceSps {
    /// `seq_parameter_set_id`.
    pub fn sps_id(&self) -> u8 {
        self.sps_id
    }

    /// `separate_colour_plane_flag` (gates `colour_plane_id`).
    pub fn separate_colour_plane(&self) -> bool {
        self.separate_colour_plane
    }

    /// `log2_max_frame_num_minus4 + 4` — the bit width of `frame_num`.
    pub fn log2_max_frame_num(&self) -> u8 {
        self.log2_max_frame_num
    }

    /// `pic_order_cnt_type`.
    pub fn pic_order_cnt_type(&self) -> u8 {
        self.pic_order_cnt_type
    }

    /// `log2_max_pic_order_cnt_lsb_minus4 + 4` (POC type 0 only, else 0).
    pub fn log2_max_poc_lsb(&self) -> u8 {
        self.log2_max_poc_lsb
    }

    /// `delta_pic_order_always_zero_flag` (POC type 1 only, else `false`).
    pub fn delta_pic_order_always_zero(&self) -> bool {
        self.delta_pic_order_always_zero
    }

    /// `frame_mbs_only_flag` (gates `field_pic_flag`).
    pub fn frame_mbs_only(&self) -> bool {
        self.frame_mbs_only
    }

    /// `mb_adaptive_frame_field_flag` (`false` when absent, i.e. when
    /// `frame_mbs_only_flag` is 1 — H.264 §7.3.2.1.1).
    pub fn mb_adaptive_frame_field(&self) -> bool {
        self.mb_adaptive_frame_field
    }

    /// `ChromaArrayType`: `chroma_format_idc`, or 0 when
    /// `separate_colour_plane_flag` is 1 (H.264 §7.4.2.1.1).
    pub fn chroma_array_type(&self) -> u8 {
        self.chroma_array_type
    }

    /// `PicSizeInMapUnits` (`PicWidthInMbs * PicHeightInMapUnits`, H.264
    /// (7-17)), saturating.
    pub fn pic_size_in_map_units(&self) -> u64 {
        self.pic_size_in_map_units
    }

    /// How to read `pic_struct` out of a picture timing SEI for this SPS, or
    /// `None` when `pic_struct_present_flag` is 0, there is no VUI, the VUI was
    /// truncated, or the NAL and VCL HRD delay lengths disagree (see
    /// `private/specs-verified/mpeg/transmux/codec/h264-vui-pic-timing.md`).
    pub fn pic_timing(&self) -> Option<AvcPicTimingLayout> {
        self.pic_timing
    }
}

/// The part of the H.264 `pic_timing` SEI layout (§D.1.3) that depends on the
/// SPS VUI, for an SPS whose `pic_struct_present_flag` is 1.
#[cfg(feature = "h264")]
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AvcPicTimingLayout {
    delay_bits: Option<(u8, u8)>,
}

#[cfg(feature = "h264")]
impl AvcPicTimingLayout {
    /// Build from the `(cpb, dpb)` delay widths the SPS HRD states, or `None`
    /// when `CpbDpbDelaysPresentFlag` is 0.
    pub fn new(delay_bits: Option<(u8, u8)>) -> Self {
        Self { delay_bits }
    }

    /// `(cpb_removal_delay bits, dpb_output_delay bits)` that precede
    /// `pic_struct` when `CpbDpbDelaysPresentFlag` is 1 (a NAL or VCL
    /// `hrd_parameters()` is present), else `None`.
    pub fn delay_bits(&self) -> Option<(u8, u8)> {
        self.delay_bits
    }
}

/// The reorder facts of an H.264 SPS: `max_num_reorder_frames` and
/// `max_dec_frame_buffering` from the VUI `bitstream_restriction` (ITU-T H.264
/// §E.1.1 / §E.2.1), plus the profile fields §E.2.1 and §A.2.1 condition the
/// inference on. See [`AvcReorderDepth::depth`].
#[cfg(feature = "h264")]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct AvcReorderDepth {
    profile_idc: u8,
    constraint_flags: u8,
    max_num_reorder_frames: Option<u32>,
    max_dec_frame_buffering: Option<u32>,
}

#[cfg(feature = "h264")]
impl AvcReorderDepth {
    /// `profile_idc`.
    pub fn profile_idc(&self) -> u8 {
        self.profile_idc
    }

    /// The SPS constraint-flags byte (`constraint_set0..5` in `[7:2]`).
    pub fn constraint_flags(&self) -> u8 {
        self.constraint_flags
    }

    /// `max_num_reorder_frames`, `None` unless `bitstream_restriction_flag` is 1.
    pub fn max_num_reorder_frames(&self) -> Option<u32> {
        self.max_num_reorder_frames
    }

    /// `max_dec_frame_buffering`, `None` unless `bitstream_restriction_flag` is 1.
    pub fn max_dec_frame_buffering(&self) -> Option<u32> {
        self.max_dec_frame_buffering
    }
}

/// `profile_idc` of the Baseline profile, which carries only I and P slices
/// (ITU-T H.264 §A.2.1).
#[cfg(feature = "h264")]
const PROFILE_BASELINE: u8 = 66;
/// `profile_idc` values whose `constraint_set3_flag` marks an intra-only
/// profile and infers `max_num_reorder_frames` 0 (ITU-T H.264 §E.2.1).
#[cfg(feature = "h264")]
const INTRA_PROFILES: [u8; 6] = [44, 86, 100, 110, 122, 244];
/// `constraint_set3_flag` within the constraint-flags byte (MSB-first
/// `constraint_set0_flag`, ITU-T H.264 §7.3.2.1.1).
#[cfg(feature = "h264")]
const CONSTRAINT_SET3_MASK: u8 = 0x10;

#[cfg(feature = "h264")]
impl AvcReorderDepth {
    /// The reorder depth the SPS itself fixes, in frames: the declared
    /// `max_num_reorder_frames`, else 0 where the standard infers or forces it
    /// (§E.2.1 for the intra profiles with `constraint_set3_flag`, §A.2.1 for
    /// Baseline, which has no B slices). `None` means nothing bounds it short of
    /// `MaxDpbFrames`, so the caller must observe the stream.
    pub fn depth(&self) -> Option<u32> {
        if let Some(n) = self.max_num_reorder_frames {
            return Some(n);
        }
        let intra = INTRA_PROFILES.contains(&self.profile_idc)
            && self.constraint_flags & CONSTRAINT_SET3_MASK != 0;
        (intra || self.profile_idc == PROFILE_BASELINE).then_some(0)
    }
}

/// Decode the [`AvcReorderDepth`] of an H.264 SPS NAL unit (1-byte NAL header
/// included).
#[cfg(feature = "h264")]
pub fn decode_avc_reorder_depth(sps_bytes: &[u8]) -> Result<AvcReorderDepth> {
    decode_avc_sps_inner(sps_bytes).map(|(_, _, _, _, r)| r)
}

/// Decode only the VUI timing facts ([`AvcVuiTiming`]) from an H.264 SPS NAL
/// unit (1-byte NAL header included).
#[cfg(feature = "h264")]
pub fn decode_avc_vui_timing(sps_bytes: &[u8]) -> Result<Option<AvcVuiTiming>> {
    decode_avc_sps_inner(sps_bytes).map(|(_, _, _, t, _)| t)
}
/// H.264 SPS NAL unit (1-byte NAL header included).
#[cfg(feature = "h264")]
pub fn decode_avc_slice_sps(sps_bytes: &[u8]) -> Result<AvcSliceSps> {
    decode_avc_sps_inner(sps_bytes).map(|(_, s, _, _, _)| s)
}

/// The display-relevant facts of an SPS that [`AvcSpsInfo`]/[`HevcSpsInfo`]
/// carry only in part: the coded size before cropping, the output rectangle,
/// the H.265 default display window and the VUI aspect ratio, overscan and
/// video signal type. A consumer builds its presentation type from these.
#[cfg(any(feature = "h264", feature = "hevc"))]
#[non_exhaustive]
pub struct SpsDisplayFacts {
    coded_width: u32,
    coded_height: u32,
    output_rect: PictureRect,
    default_display_rect: Option<PictureRect>,
    aspect_ratio: Option<AspectRatioIdc>,
    overscan_appropriate: Option<bool>,
    video_signal: Option<VideoSignalType>,
}

#[cfg(any(feature = "h264", feature = "hevc"))]
impl SpsDisplayFacts {
    /// Decoded picture width before cropping, luma samples (H.264
    /// `PicWidthInSamplesL`; H.265 `pic_width_in_luma_samples`).
    pub fn coded_width(&self) -> u32 {
        self.coded_width
    }

    /// Decoded picture height before cropping, luma samples (H.264
    /// `16 * FrameHeightInMbs`; H.265 `pic_height_in_luma_samples`).
    pub fn coded_height(&self) -> u32 {
        self.coded_height
    }

    /// Output (cropped) rectangle.
    pub fn output_rect(&self) -> PictureRect {
        self.output_rect
    }

    /// H.265 default display window, if signalled. Always `None` for H.264.
    pub fn default_display_rect(&self) -> Option<PictureRect> {
        self.default_display_rect
    }

    /// VUI `aspect_ratio_idc` (+ `sar_width`/`sar_height`), `None` when the VUI
    /// or `aspect_ratio_info_present_flag` is absent or the VUI was truncated
    /// before the field was complete.
    pub fn aspect_ratio(&self) -> Option<AspectRatioIdc> {
        self.aspect_ratio
    }

    /// `overscan_appropriate_flag`, `None` when
    /// `overscan_info_present_flag` is 0 or the VUI was truncated.
    pub fn overscan_appropriate(&self) -> Option<bool> {
        self.overscan_appropriate
    }

    /// `video_signal_type()`, `None` when `video_signal_type_present_flag` is
    /// 0 or the VUI was truncated.
    pub fn video_signal(&self) -> Option<VideoSignalType> {
        self.video_signal
    }
}

/// Decode the [`SpsDisplayFacts`] of an H.264 SPS NAL unit (1-byte NAL header
/// included).
#[cfg(feature = "h264")]
pub fn decode_avc_display_facts(sps_bytes: &[u8]) -> Result<SpsDisplayFacts> {
    decode_avc_sps_inner(sps_bytes).map(|(_, _, d, _, _)| d)
}

/// Decode the [`SpsDisplayFacts`] of an H.265 SPS NAL unit (2-byte NAL header
/// included).
#[cfg(feature = "hevc")]
pub fn decode_hevc_display_facts(sps_bytes: &[u8]) -> Result<SpsDisplayFacts> {
    decode_hevc_sps_inner(sps_bytes).map(|(_, _, d, _, _, _)| d)
}

#[cfg(feature = "h264")]
fn decode_avc_sps_inner(
    sps_bytes: &[u8],
) -> Result<(
    AvcSpsInfo,
    AvcSliceSps,
    SpsDisplayFacts,
    Option<AvcVuiTiming>,
    AvcReorderDepth,
)> {
    need_in(sps_bytes, AVC_SPS_HEADER_LEN, "H.264 SPS header")?;

    // Byte 0 is the NAL header (nal_ref_idc + nal_unit_type).
    // Byte 1 is profile_idc.
    let profile_idc = sps_bytes[1];
    let constraint_flags = sps_bytes[AVC_SPS_CONSTRAINT_FLAGS_OFFSET];
    let level_idc = sps_bytes[AVC_SPS_LEVEL_IDC_OFFSET];

    // Unescape the RBSP: starts after level_idc (byte index 3, i.e. sps_bytes[4]).
    let mut r = BitReader::with_unescape(&sps_bytes[AVC_SPS_HEADER_LEN..], "H.264 SPS")?;

    // seq_parameter_set_id — ue(v)
    // Saturating (not validated): `decode_avc_sps` never rejected these.
    let sps_id = r.read_ue("seq_parameter_set_id")?.min(u8::MAX as u64) as u8;

    // High-profile branch
    let (chroma_format_idc, separate_colour_plane, bit_depth_luma, bit_depth_chroma) =
        if is_high_profile(profile_idc) {
            // H.264 §7.4.2.1: chroma_format_idc shall be 0..=3.
            let chroma_format_idc = ue_to_u8(
                r.read_ue("chroma_format_idc")?,
                u64::from(CHROMA_FORMAT_IDC_MAX),
                "chroma_format_idc",
            )?;
            let separate_colour_plane = if chroma_format_idc == CHROMA_FORMAT_IDC_MAX {
                r.read_flag("separate_colour_plane_flag")?
            } else {
                false
            };
            // H.264 §7.4.2.1: bit_depth_luma_minus8 / bit_depth_chroma_minus8
            // shall be 0..=6 (max bit depth 14).
            let bit_depth_luma = ue_bit_depth(
                r.read_ue("bit_depth_luma_minus8")?,
                H264_BIT_DEPTH_MINUS8_MAX,
                "bit_depth_luma_minus8",
            )?;
            let bit_depth_chroma = ue_bit_depth(
                r.read_ue("bit_depth_chroma_minus8")?,
                H264_BIT_DEPTH_MINUS8_MAX,
                "bit_depth_chroma_minus8",
            )?;
            let _ = r.read_flag("qpprime_y_zero_transform_bypass_flag")?;
            let scaling_matrix_present = r.read_flag("seq_scaling_matrix_present_flag")?;
            if scaling_matrix_present {
                let list_count = if chroma_format_idc != CHROMA_FORMAT_IDC_MAX {
                    SCALING_LIST_COUNT
                } else {
                    SCALING_LIST_COUNT_SEPARATE_COLOUR_PLANE
                };
                for _i in 0..list_count {
                    let list_present = r.read_flag("seq_scaling_list_present_flag[i]")?;
                    if list_present {
                        let size: usize = if _i < SCALING_LIST_LARGE_START_INDEX {
                            SCALING_LIST_SMALL_LEN
                        } else {
                            SCALING_LIST_LEN
                        };
                        let mut last_scale: i64 = DEFAULT_SCALING_VALUE;
                        let mut next_scale: i64 = DEFAULT_SCALING_VALUE;
                        for _j in 0..size {
                            if next_scale != 0 {
                                let delta_scale = r.read_se("delta_scale")?;
                                next_scale =
                                    (last_scale + delta_scale + SCALING_MODULUS) % SCALING_MODULUS;
                            }
                            if next_scale == 0 {
                                // use default; don't change last_scale
                            } else {
                                last_scale = next_scale;
                            }
                        }
                    }
                }
            }
            (
                chroma_format_idc,
                separate_colour_plane,
                bit_depth_luma,
                bit_depth_chroma,
            )
        } else {
            (
                DEFAULT_CHROMA_FORMAT_IDC,
                false,
                DEFAULT_BIT_DEPTH,
                DEFAULT_BIT_DEPTH,
            )
        };

    // log2_max_frame_num_minus4 — ue(v)
    // §7.4.2.1.1: log2_max_frame_num_minus4 is 0..=12 (clamped, not rejected).
    let log2_max_frame_num = r
        .read_ue("log2_max_frame_num_minus4")?
        .min(LOG2_MAX_FRAME_NUM_MINUS4_MAX) as u8
        + LOG2_MAX_FRAME_NUM_MINUS4_OFFSET;
    // pic_order_cnt_type — ue(v)
    let pic_order_cnt_type = r.read_ue("pic_order_cnt_type")?;
    let mut log2_max_poc_lsb = 0u8;
    let mut delta_pic_order_always_zero = false;
    if pic_order_cnt_type == 0 {
        // §7.4.2.1.1: log2_max_pic_order_cnt_lsb_minus4 is 0..=12 (clamped).
        log2_max_poc_lsb = r
            .read_ue("log2_max_pic_order_cnt_lsb_minus4")?
            .min(LOG2_MAX_POC_LSB_MINUS4_MAX) as u8
            + LOG2_MAX_POC_LSB_MINUS4_OFFSET as u8;
    } else if pic_order_cnt_type == 1 {
        delta_pic_order_always_zero = r.read_flag("delta_pic_order_always_zero_flag")?;
        let _ = r.read_se("offset_for_non_ref_pic")?;
        let _ = r.read_se("offset_for_top_to_bottom_field")?;
        let num_ref_frames = r.read_ue("num_ref_frames_in_pic_order_cnt_cycle")?;
        // H.264 §7.4.2.1: num_ref_frames_in_pic_order_cnt_cycle shall be
        // 0..=255. Unbounded, this loop is the ~20-byte-SPS demux hang: a
        // hostile count spins on `read_se` (which used to return Ok(0) at
        // EOF without consuming) for billions of iterations.
        if num_ref_frames > u64::from(u8::MAX) {
            return Err(Error::InvalidValue(InvalidValue::new(
                "num_ref_frames_in_pic_order_cnt_cycle",
                num_ref_frames,
                "out of range 0..=255 (H.264 §7.4.2.1)",
            )));
        }
        for _ in 0..num_ref_frames {
            let _ = r.read_se("offset_for_ref_frame[i]")?;
        }
    }
    // max_num_ref_frames — ue(v)
    let _ = r.read_ue("max_num_ref_frames")?;
    // gaps_in_frame_num_value_allowed_flag — 1 bit
    let _ = r.read_flag("gaps_in_frame_num_value_allowed_flag")?;
    // pic_width_in_mbs_minus1 — ue(v)
    let pic_width_in_mbs_minus1 = r.read_ue("pic_width_in_mbs_minus1")?;
    // pic_height_in_map_units_minus1 — ue(v)
    let pic_height_in_map_units_minus1 = r.read_ue("pic_height_in_map_units_minus1")?;
    // frame_mbs_only_flag — 1 bit
    let frame_mbs_only = r.read_flag("frame_mbs_only_flag")?;

    let mut mb_adaptive_frame_field = false;
    if !frame_mbs_only {
        mb_adaptive_frame_field = r.read_flag("mb_adaptive_frame_field_flag")?;
    }

    // direct_8x8_inference_flag — 1 bit
    let _ = r.read_flag("direct_8x8_inference_flag")?;
    // frame_cropping_flag — 1 bit
    let frame_cropping = r.read_flag("frame_cropping_flag")?;

    let (crop_left, crop_right, crop_top, crop_bottom) = if frame_cropping {
        let cl = r.read_ue("frame_crop_left_offset")?;
        let cr = r.read_ue("frame_crop_right_offset")?;
        let ct = r.read_ue("frame_crop_top_offset")?;
        let cb = r.read_ue("frame_crop_bottom_offset")?;
        (cl, cr, ct, cb)
    } else {
        (0, 0, 0, 0)
    };

    let pic_width_in_mbs = pic_width_in_mbs_minus1 + 1;
    let pic_height_in_map_units = pic_height_in_map_units_minus1 + 1;
    let frame_height_in_mbs =
        (FRAME_MBS_ONLY_FACTOR - frame_mbs_only as u64) * pic_height_in_map_units;

    let chroma_array_type = if separate_colour_plane {
        0u8
    } else {
        chroma_format_idc
    };
    let (crop_unit_x, crop_unit_y) = if chroma_array_type == 0 {
        (1u64, FRAME_MBS_ONLY_FACTOR - frame_mbs_only as u64)
    } else {
        let sw = sub_width_c(chroma_format_idc) as u64;
        let sh = sub_height_c(chroma_format_idc) as u64;
        (sw, sh * (FRAME_MBS_ONLY_FACTOR - frame_mbs_only as u64))
    };

    let coded_width = pic_width_in_mbs * AVC_MB_SIZE;
    let coded_height = frame_height_in_mbs * AVC_MB_SIZE;

    let total_h = crop_unit_x.saturating_mul(crop_left.saturating_add(crop_right));
    let total_v = crop_unit_y.saturating_mul(crop_top.saturating_add(crop_bottom));

    let width = coded_width.saturating_sub(total_h);
    let height = coded_height.saturating_sub(total_v);

    let output_rect = if total_h > coded_width || total_v > coded_height {
        PictureRect::new(
            0,
            0,
            u32::try_from(coded_width).unwrap_or(u32::MAX),
            u32::try_from(coded_height).unwrap_or(u32::MAX),
        )
    } else {
        PictureRect::new(
            u32::try_from(crop_unit_x * crop_left).unwrap_or(0),
            u32::try_from(crop_unit_y * crop_top).unwrap_or(0),
            u32::try_from(coded_width - total_h).unwrap_or(0),
            u32::try_from(coded_height - total_v).unwrap_or(0),
        )
    };

    // vui_parameters — ITU-T H.264 §E.1.1.  Walk in syntax order to reach
    // timing_info; stop reading after timing_info_present_flag.
    let vui = parse_avc_vui(&mut r);
    let (num_units_in_tick, time_scale, fps) = vui.timing;
    let avc_vui_timing = match (vui.timing.0, vui.timing.1) {
        (Some(n), Some(ts)) => Some(AvcVuiTiming {
            num_units_in_tick: n,
            time_scale: ts,
            fixed_frame_rate: vui.fixed_frame_rate,
        }),
        _ => None,
    };

    let clamp_u32 = |v: u64| u32::try_from(v).unwrap_or(u32::MAX);
    let display = SpsDisplayFacts {
        coded_width: clamp_u32(coded_width),
        coded_height: clamp_u32(coded_height),
        output_rect,
        default_display_rect: None,
        aspect_ratio: vui.aspect_ratio,
        overscan_appropriate: vui.overscan_appropriate,
        video_signal: vui.video_signal,
    };

    Ok((
        build_avc_sps_info(
            profile_idc,
            constraint_flags,
            level_idc,
            chroma_format_idc,
            separate_colour_plane,
            bit_depth_luma,
            bit_depth_chroma,
            frame_mbs_only,
            width as u32,
            height as u32,
            (num_units_in_tick, time_scale, fps),
        ),
        AvcSliceSps {
            sps_id,
            separate_colour_plane,
            log2_max_frame_num,
            pic_order_cnt_type: pic_order_cnt_type.min(u8::MAX as u64) as u8,
            log2_max_poc_lsb,
            delta_pic_order_always_zero,
            frame_mbs_only,
            mb_adaptive_frame_field,
            chroma_array_type,
            pic_size_in_map_units: pic_width_in_mbs.saturating_mul(pic_height_in_map_units),
            pic_timing: vui.pic_timing,
        },
        display,
        avc_vui_timing,
        AvcReorderDepth {
            profile_idc,
            constraint_flags,
            max_num_reorder_frames: vui.restriction.map(|(reorder, _)| reorder),
            max_dec_frame_buffering: vui.restriction.map(|(_, buffering)| buffering),
        },
    ))
}

/// Luma samples per macroblock side (H.264 §7.4.2.1.1: `PicWidthInMbs * 16`).
#[cfg(feature = "h264")]
const AVC_MB_SIZE: u64 = 16;

/// What the H.264 VUI walk yields (§E.1.1).
#[cfg(feature = "h264")]
#[derive(Default)]
struct AvcVuiFacts {
    /// `aspect_ratio_idc` (+ `sar_*` when Extended_SAR), §E.2.1 Table E-1.
    aspect_ratio: Option<AspectRatioIdc>,
    /// `overscan_appropriate_flag`, `None` when its flag is 0.
    overscan_appropriate: Option<bool>,
    /// `video_signal_type()`, `None` when its flag is 0.
    video_signal: Option<VideoSignalType>,
    /// `(num_units_in_tick, time_scale, fps)`.
    timing: (Option<u32>, Option<u32>, Option<f32>),
    /// `fixed_frame_rate_flag` from VUI timing_info (inferred 0 when absent).
    fixed_frame_rate: bool,
    pic_timing: Option<AvcPicTimingLayout>,
    restriction: Option<(u32, u32)>,
}

/// Walk the H.264 VUI syntax (ITU-T H.264 §E.1.1) in order through
/// `pic_struct_present_flag`, collecting the timing info and the `pic_timing`
/// SEI layout.
///
/// Each result stays at its default when VUI is absent or the bit-reader runs
/// out of data before reaching it (e.g. truncated SPS); a fact read before the
/// truncation is kept. Errors are swallowed because VUI is optional and its
/// absence must not prevent the caller from using the already-decoded
/// mandatory fields.
#[cfg(feature = "h264")]
fn parse_avc_vui(r: &mut BitReader) -> AvcVuiFacts {
    let mut facts = AvcVuiFacts::default();
    let _ = parse_avc_vui_inner(r, &mut facts);
    facts
}

/// Bits of `cpb_removal_delay_length_minus1` / `dpb_output_delay_length_minus1`
/// (H.264 §E.1.2, `u(5)`), and of the other `u(5)` HRD fields.
#[cfg(feature = "h264")]
const HRD_LENGTH_FIELD_BITS: usize = 5;
/// Largest `cpb_cnt_minus1` (H.264 §E.2.2 and H.265 §7.4.8: 0..=31).
#[cfg(any(feature = "h264", feature = "hevc"))]
const HRD_MAX_CPB_CNT_MINUS1: u64 = 31;

/// Walk one H.264 `hrd_parameters()` (§E.1.2); returns
/// `(cpb_removal_delay_length, dpb_output_delay_length)` in bits.
#[cfg(feature = "h264")]
fn parse_avc_hrd(r: &mut BitReader) -> Result<(u8, u8)> {
    let cpb_cnt_minus1 = r.read_ue("cpb_cnt_minus1")?;
    if cpb_cnt_minus1 > HRD_MAX_CPB_CNT_MINUS1 {
        return Err(Error::InvalidValue(InvalidValue::new(
            "cpb_cnt_minus1",
            cpb_cnt_minus1,
            "out of range 0..=31 (H.264 §E.2.2)",
        )));
    }
    let _ = r.read_bits(U4_BITS, "bit_rate_scale")?;
    let _ = r.read_bits(U4_BITS, "cpb_size_scale")?;
    for _ in 0..=cpb_cnt_minus1 {
        let _ = r.read_ue("bit_rate_value_minus1")?;
        let _ = r.read_ue("cpb_size_value_minus1")?;
        let _ = r.read_flag("cbr_flag")?;
    }
    let _ = r.read_bits(
        HRD_LENGTH_FIELD_BITS,
        "initial_cpb_removal_delay_length_minus1",
    )?;
    let cpb = r.read_bits(HRD_LENGTH_FIELD_BITS, "cpb_removal_delay_length_minus1")? as u8 + 1;
    let dpb = r.read_bits(HRD_LENGTH_FIELD_BITS, "dpb_output_delay_length_minus1")? as u8 + 1;
    let _ = r.read_bits(HRD_LENGTH_FIELD_BITS, "time_offset_length")?;
    Ok((cpb, dpb))
}

/// Read `aspect_ratio_idc` and, for Extended_SAR, `sar_width`/`sar_height`
/// (H.264 §E.1.1 / H.265 §E.2.1; identical syntax in both). Truncation
/// mid-field is an `Err`, so the caller never records a half-read value.
#[cfg(any(feature = "h264", feature = "hevc"))]
fn read_aspect_ratio(r: &mut BitReader) -> Result<AspectRatioIdc> {
    let idc = r.read_bits(ASPECT_RATIO_IDC_BITS, "aspect_ratio_idc")? as u8;
    let extended = if idc == EXTENDED_SAR_IDC {
        let w = r.read_bits(SAR_DIMENSION_BITS, "sar_width")? as u16;
        let h = r.read_bits(SAR_DIMENSION_BITS, "sar_height")? as u16;
        Some((w, h))
    } else {
        None
    };
    Ok(AspectRatioIdc::from_wire(idc, extended))
}

/// Width of `aspect_ratio_idc`, `u(8)` (H.264 §E.1.1, H.265 §E.2.1).
#[cfg(any(feature = "h264", feature = "hevc"))]
const ASPECT_RATIO_IDC_BITS: usize = 8;
/// Width of `sar_width` / `sar_height`, `u(16)`.
#[cfg(any(feature = "h264", feature = "hevc"))]
const SAR_DIMENSION_BITS: usize = 16;
/// Width of `video_format`, `u(3)` (H.264 §E.1.1, H.265 §E.2.1).
#[cfg(any(feature = "h264", feature = "hevc"))]
const VIDEO_FORMAT_BITS: usize = 3;
/// Width of `colour_primaries` / `transfer_characteristics` /
/// `matrix_coefficients`, `u(8)` (H.264 §E.1.1, H.265 §E.2.1).
#[cfg(any(feature = "h264", feature = "hevc"))]
const COLOUR_CODE_BITS: usize = 8;

/// Read `video_signal_type()` (H.264 §E.1.1 / H.265 §E.2.1; identical syntax
/// in both, Tables E-2 / E-3..E-5 and E.2 / E.3..E.5): `video_format` `u(3)`,
/// `video_full_range_flag` `u(1)`, `colour_description_present_flag` `u(1)`
/// and, when set, `colour_primaries`, `transfer_characteristics` and
/// `matrix_coefficients` (H.265: `matrix_coeffs`) `u(8)` each.
///
/// Truncation mid-field is an `Err`, so the caller records nothing half-read.
/// A `video_format` the `u(3)` field cannot produce is a decode error rather
/// than a silent clamp.
#[cfg(any(feature = "h264", feature = "hevc"))]
fn read_video_signal_type(r: &mut BitReader) -> Result<VideoSignalType> {
    let code = r.read_bits(VIDEO_FORMAT_BITS, "video_format")? as u8;
    let video_format =
        VideoFormat::from_wire(code).ok_or(Error::InvalidValue(InvalidValue::new(
            "video_format",
            u64::from(code),
            "not a u(3) value (H.264 Table E-2 / H.265 Table E.2)",
        )))?;
    let full_range = r.read_flag("video_full_range_flag")?;
    let colour = if r.read_flag("colour_description_present_flag")? {
        let primaries = r.read_bits(COLOUR_CODE_BITS, "colour_primaries")? as u8;
        let transfer = r.read_bits(COLOUR_CODE_BITS, "transfer_characteristics")? as u8;
        let matrix = r.read_bits(COLOUR_CODE_BITS, "matrix_coefficients")? as u8;
        Some(ColourDescription::from_wire(primaries, transfer, matrix))
    } else {
        None
    };
    Ok(VideoSignalType::new(video_format, full_range, colour))
}

#[cfg(feature = "h264")]
fn parse_avc_vui_inner(r: &mut BitReader, facts: &mut AvcVuiFacts) -> Result<()> {
    // vui_parameters_present_flag  u(1)
    let vui_present = r.read_flag("vui_parameters_present_flag")?;
    if !vui_present {
        return Ok(());
    }

    // aspect_ratio_info_present_flag  u(1) — §E.1.1
    let ari_present = r.read_flag("aspect_ratio_info_present_flag")?;
    if ari_present {
        facts.aspect_ratio = Some(read_aspect_ratio(r)?);
    }

    // overscan_info_present_flag / overscan_appropriate_flag  u(1), u(1)
    // (H.264 §E.1.1: overscan precedes video_signal_type).
    if r.read_flag("overscan_info_present_flag")? {
        facts.overscan_appropriate = Some(r.read_flag("overscan_appropriate_flag")?);
    }

    // video_signal_type_present_flag  u(1) — video_format, full range and the
    // colour description (H.264 §E.1.1, Tables E-2..E-5).
    if r.read_flag("video_signal_type_present_flag")? {
        facts.video_signal = Some(read_video_signal_type(r)?);
    }

    // chroma_loc_info_present_flag  u(1)
    let cli_present = r.read_flag("chroma_loc_info_present_flag")?;
    if cli_present {
        let _ = r.read_ue("chroma_sample_loc_type_top_field")?;
        let _ = r.read_ue("chroma_sample_loc_type_bottom_field")?;
    }

    // timing_info_present_flag  u(1)
    let timing_present = r.read_flag("timing_info_present_flag")?;
    if timing_present {
        let num_units = r.read_bits(u32::BITS as usize, "num_units_in_tick")? as u32;
        let ts = r.read_bits(u32::BITS as usize, "time_scale")? as u32;
        let fixed = r.read_flag("fixed_frame_rate_flag")?;
        let fps = if num_units > 0 {
            Some(ts as f32 / (AVC_TICKS_PER_FRAME * num_units as f32))
        } else {
            None
        };
        facts.timing = (Some(num_units), Some(ts), fps);
        facts.fixed_frame_rate = fixed;
    }

    // nal_hrd_parameters_present_flag / vcl_hrd_parameters_present_flag
    let nal_hrd = if r.read_flag("nal_hrd_parameters_present_flag")? {
        Some(parse_avc_hrd(r)?)
    } else {
        None
    };
    let vcl_hrd = if r.read_flag("vcl_hrd_parameters_present_flag")? {
        Some(parse_avc_hrd(r)?)
    } else {
        None
    };
    if nal_hrd.is_some() || vcl_hrd.is_some() {
        let _ = r.read_flag("low_delay_hrd_flag")?;
    }
    let pic_struct_present = r.read_flag("pic_struct_present_flag")?;
    if pic_struct_present {
        // CpbDpbDelaysPresentFlag (§E.2.1) is 1 when either HRD is present.
        // When both are, the spec does not say which one sizes the SEI fields;
        // read pic_struct only if they agree.
        facts.pic_timing = match (nal_hrd, vcl_hrd) {
            (Some(a), Some(b)) if a != b => None,
            (Some(a), _) | (None, Some(a)) => Some(AvcPicTimingLayout {
                delay_bits: Some(a),
            }),
            (None, None) => Some(AvcPicTimingLayout { delay_bits: None }),
        };
    }
    if r.read_flag("bitstream_restriction_flag")? {
        let _ = r.read_flag("motion_vectors_over_pic_boundaries_flag")?;
        let _ = r.read_ue("max_bytes_per_pic_denom")?;
        let _ = r.read_ue("max_bits_per_mb_denom")?;
        let _ = r.read_ue("log2_max_mv_length_horizontal")?;
        let _ = r.read_ue("log2_max_mv_length_vertical")?;
        let reorder = r.read_ue("max_num_reorder_frames")?;
        let buffering = r.read_ue("max_dec_frame_buffering")?;
        let clamp = |v: u64| u32::try_from(v).unwrap_or(u32::MAX);
        facts.restriction = Some((clamp(reorder), clamp(buffering)));
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// HevcSpsInfo
// ---------------------------------------------------------------------------

/// Decoded fields from an H.265/HEVC sequence parameter set.
///
/// The `Eq` bound is intentionally absent because `fps` is an `Option<f32>`.
///
/// The decoder is the only producer, so a newly decoded field is an additive
/// change for a consumer.
#[cfg(feature = "hevc")]
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct HevcSpsInfo {
    general_profile_space: u8,
    general_tier_flag: bool,
    general_profile_idc: u8,
    general_profile_compatibility_flags: u32,
    general_constraint_indicator_flags: u64,
    general_level_idc: u8,
    chroma_format_idc: u8,
    bit_depth_luma: u8,
    bit_depth_chroma: u8,
    width: u32,
    height: u32,
    num_units_in_tick: Option<u32>,
    time_scale: Option<u32>,
    fps: Option<f32>,
}

#[cfg(feature = "hevc")]
impl HevcSpsInfo {
    /// `general_profile_space` (2 bits).
    pub fn general_profile_space(&self) -> u8 {
        self.general_profile_space
    }

    /// `general_tier_flag` (1 bit).
    pub fn general_tier_flag(&self) -> bool {
        self.general_tier_flag
    }

    /// `general_profile_idc` (5 bits).
    pub fn general_profile_idc(&self) -> u8 {
        self.general_profile_idc
    }

    /// `general_profile_compatibility_flags` (32 bits).
    pub fn general_profile_compatibility_flags(&self) -> u32 {
        self.general_profile_compatibility_flags
    }

    /// `general_constraint_indicator_flags` (48 bits, i.e. 6 bytes).
    pub fn general_constraint_indicator_flags(&self) -> u64 {
        self.general_constraint_indicator_flags
    }

    /// `general_level_idc` (8 bits).
    pub fn general_level_idc(&self) -> u8 {
        self.general_level_idc
    }

    /// `chroma_format_idc` — ue(v)
    pub fn chroma_format_idc(&self) -> u8 {
        self.chroma_format_idc
    }

    /// `bit_depth_luma` (= `bit_depth_luma_minus8 + 8`).
    pub fn bit_depth_luma(&self) -> u8 {
        self.bit_depth_luma
    }

    /// `bit_depth_chroma` (= `bit_depth_chroma_minus8 + 8`).
    pub fn bit_depth_chroma(&self) -> u8 {
        self.bit_depth_chroma
    }

    /// Coded width in luma samples (conformance-window cropped).
    pub fn width(&self) -> u32 {
        self.width
    }

    /// Coded height in luma samples (conformance-window cropped).
    pub fn height(&self) -> u32 {
        self.height
    }

    /// `vui_num_units_in_tick` from VUI `vui_timing_info` (ITU-T H.265 §E.2.1).
    ///
    /// Present only when `vui_parameters_present_flag` and
    /// `vui_timing_info_present_flag` are both 1 in the SPS.
    pub fn num_units_in_tick(&self) -> Option<u32> {
        self.num_units_in_tick
    }

    /// `vui_time_scale` from VUI `vui_timing_info` (ITU-T H.265 §E.2.1).
    ///
    /// Present only when `vui_parameters_present_flag` and
    /// `vui_timing_info_present_flag` are both 1 in the SPS.
    pub fn time_scale(&self) -> Option<u32> {
        self.time_scale
    }

    /// Legacy f32 estimate kept for compatibility; only the convention tier
    /// (`vui_time_scale / vui_num_units_in_tick`) applies and only when the
    /// normative HRD path does not. See
    /// `private/specs-verified/mpeg/transmux/codec/vui-timing-frame-rate.md` §2.7.
    pub fn fps(&self) -> Option<f32> {
        self.fps
    }
}

/// Decode an H.265/HEVC SPS RBSP and return the config-relevant fields.
///
/// `sps_bytes` is the full NAL unit including the 2-byte NAL header
/// (`nal_unit_header()` — ITU-T H.265 §7.3.1.2). Decoding starts at byte
/// index 2 (the first byte of `seq_parameter_set_rbsp()`).
///
/// # Spec citations
///
/// - **Syntax**: ITU-T H.265 §7.3.2.2.1 `seq_parameter_set_rbsp()`.
/// - **Semantics**: ITU-T H.265 §7.4.3.2.1 — definitions of
///   `pic_width_in_luma_samples`, `pic_height_in_luma_samples`,
///   `conformance_window_flag` / `conf_win_{left,right,top,bottom}_offset`,
///   and the SubWidthC / SubHeightC multipliers (Table 6-1) used to convert
///   the chroma-sample offsets to luma-sample crop amounts.
/// - **profile_tier_level**: ITU-T H.265 §7.3.3 + §7.4.4.
///
/// # Conformance-window crop
///
/// The returned `width` and `height` are the *display* dimensions after
/// subtracting the conformance-window offsets (§7.4.3.2.1):
///
/// ```text
/// SubWidthC  = 2 for chroma_format_idc 1 (4:2:0) or 2 (4:2:2), 1 otherwise
/// SubHeightC = 2 for chroma_format_idc 1 (4:2:0),               1 otherwise
/// width  = pic_width_in_luma_samples
///            - SubWidthC  * (conf_win_left_offset + conf_win_right_offset)
/// height = pic_height_in_luma_samples
///            - SubHeightC * (conf_win_top_offset  + conf_win_bottom_offset)
/// ```
#[cfg(feature = "hevc")]
pub fn decode_hevc_sps(sps_bytes: &[u8]) -> Result<HevcSpsInfo> {
    decode_hevc_sps_inner(sps_bytes).map(|(info, _, _, _, _, _)| info)
}

#[cfg(feature = "hevc")]
fn build_hevc_sps_info(
    general_profile_space: u8,
    general_tier_flag: bool,
    general_profile_idc: u8,
    general_profile_compatibility_flags: u32,
    general_constraint_indicator_flags: u64,
    general_level_idc: u8,
    chroma_format_idc: u8,
    bit_depth_luma: u8,
    bit_depth_chroma: u8,
    width: u32,
    height: u32,
    timing: (Option<u32>, Option<u32>, Option<f32>),
) -> HevcSpsInfo {
    HevcSpsInfo {
        general_profile_space,
        general_tier_flag,
        general_profile_idc,
        general_profile_compatibility_flags,
        general_constraint_indicator_flags,
        general_level_idc,
        chroma_format_idc,
        bit_depth_luma,
        bit_depth_chroma,
        width,
        height,
        num_units_in_tick: timing.0,
        time_scale: timing.1,
        fps: timing.2,
    }
}

#[cfg(feature = "hevc")]
#[cfg(feature = "hevc")]
impl HevcSpsInfo {
    /// Build the profile / tier / level facts an `hvcC` record carries
    /// (ISO/IEC 14496-15:2017 Annex E.3), which is all the RFC 6381 codec
    /// string reads. The record states no coded size and no timing, so those
    /// stay unknown here rather than invented.
    pub fn from_record(
        general_profile_space: u8,
        general_tier_flag: bool,
        general_profile_idc: u8,
        general_profile_compatibility_flags: u32,
        general_constraint_indicator_flags: u64,
        general_level_idc: u8,
        chroma_format_idc: u8,
        bit_depth_luma: u8,
        bit_depth_chroma: u8,
    ) -> Self {
        Self {
            general_profile_space,
            general_tier_flag,
            general_profile_idc,
            general_profile_compatibility_flags,
            general_constraint_indicator_flags,
            general_level_idc,
            chroma_format_idc,
            bit_depth_luma,
            bit_depth_chroma,
            width: 0,
            height: 0,
            num_units_in_tick: None,
            time_scale: None,
            fps: None,
        }
    }
}

/// VUI timing facts for an H.265 SPS (ITU-T H.265 §E.2.1 + hrd_parameters),
/// carrying the fields needed by `transmux::nominal_frame_rate` without adding
/// fields to the (literal-constructible, non-`#[non_exhaustive]`)
/// [`HevcSpsInfo`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct HevcVuiTiming {
    num_units_in_tick: u32,
    time_scale: u32,
    field_seq: bool,
    frame_field_info_present: bool,
    hrd_fixed_pic_rate: Option<u32>,
}

#[cfg(feature = "hevc")]
impl HevcVuiTiming {
    /// Build from the five VUI timing facts.
    pub fn new(
        num_units_in_tick: u32,
        time_scale: u32,
        field_seq: bool,
        frame_field_info_present: bool,
        hrd_fixed_pic_rate: Option<u32>,
    ) -> Self {
        Self {
            num_units_in_tick,
            time_scale,
            field_seq,
            frame_field_info_present,
            hrd_fixed_pic_rate,
        }
    }

    /// `vui_num_units_in_tick` from VUI `vui_timing_info`.
    pub fn num_units_in_tick(&self) -> u32 {
        self.num_units_in_tick
    }

    /// `vui_time_scale` from VUI `vui_timing_info`.
    pub fn time_scale(&self) -> u32 {
        self.time_scale
    }

    /// `field_seq_flag` from the VUI (inferred `false` when absent).
    pub fn field_seq(&self) -> bool {
        self.field_seq
    }

    /// `frame_field_info_present_flag` from the VUI (inferred per §E.3.1 when
    /// absent).
    pub fn frame_field_info_present(&self) -> bool {
        self.frame_field_info_present
    }

    /// When the HRD fixed-rate path applies for `HighestTid`, the value
    /// `elemental_duration_in_tc_minus1[HighestTid] + 1`; `None` otherwise
    /// (no HRD, or `fixed_pic_rate_within_cvs_flag[HighestTid] == 0`).
    pub fn hrd_fixed_pic_rate(&self) -> Option<u32> {
        self.hrd_fixed_pic_rate
    }
}

/// The interlace-relevant facts of an H.265 SPS (ITU-T H.265 §E.3.1; see
/// `private/specs-verified/mpeg/transmux/codec/h265-vui-pic-timing.md`).
#[cfg(feature = "hevc")]
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct HevcInterlaceSps {
    field_seq: bool,
    frame_field_info_present: bool,
}

#[cfg(feature = "hevc")]
impl HevcInterlaceSps {
    /// Build from the two VUI flags.
    pub fn new(field_seq: bool, frame_field_info_present: bool) -> Self {
        Self {
            field_seq,
            frame_field_info_present,
        }
    }

    /// `field_seq_flag`: the CVS conveys pictures that represent fields
    /// (inferred `false` when the VUI is absent or truncated before it).
    pub fn field_seq(&self) -> bool {
        self.field_seq
    }

    /// `frame_field_info_present_flag`: picture timing SEIs carry
    /// `pic_struct`. Read from the VUI, else inferred from
    /// `general_progressive_source_flag && general_interlaced_source_flag`.
    pub fn frame_field_info_present(&self) -> bool {
        self.frame_field_info_present
    }
}

/// VPS timing facts for an H.265 VPS (ITU-T H.265 §7.3.2.1), carrying
/// `vps_num_units_in_tick` / `vps_time_scale` when `vps_timing_info_present_flag`
/// is 1. Per `private/specs-verified/mpeg/transmux/codec/hevc-vps-timing.md` §3-§4, these are
/// inherited by an SPS VUI that lacks its own timing (or by an SPS with no VUI
/// at all — an inference of this derivation, see doc §4). The VPS contributes
/// only these two values; VPS HRD is not used.
#[cfg(feature = "hevc")]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct HevcVpsTiming {
    num_units_in_tick: u32,
    time_scale: u32,
}

#[cfg(feature = "hevc")]
impl HevcVpsTiming {
    /// Build from the two VPS timing values.
    pub fn new(num_units_in_tick: u32, time_scale: u32) -> Self {
        Self {
            num_units_in_tick,
            time_scale,
        }
    }

    /// `vps_num_units_in_tick` from VPS `vps_timing_info`.
    pub fn num_units_in_tick(&self) -> u32 {
        self.num_units_in_tick
    }

    /// `vps_time_scale` from VPS `vps_timing_info`.
    pub fn time_scale(&self) -> u32 {
        self.time_scale
    }
}

/// Decode only the VUI timing facts ([`HevcVuiTiming`]) from an H.265 SPS NAL
/// unit (2-byte NAL header included).
#[cfg(feature = "hevc")]
pub fn decode_hevc_vui_timing(sps_bytes: &[u8]) -> Result<Option<HevcVuiTiming>> {
    let (info, interlace, _, hrd_fixed, _, _) = decode_hevc_sps_inner(sps_bytes)?;
    match (info.num_units_in_tick, info.time_scale) {
        (Some(n), Some(ts)) => Ok(Some(HevcVuiTiming {
            num_units_in_tick: n,
            time_scale: ts,
            field_seq: interlace.field_seq,
            frame_field_info_present: interlace.frame_field_info_present,
            hrd_fixed_pic_rate: hrd_fixed,
        })),
        _ => Ok(None),
    }
}

/// Decode only the VPS timing facts ([`HevcVpsTiming`]) from an H.265 VPS NAL
/// unit (2-byte NAL header included). Returns `Ok(None)` when
/// `vps_timing_info_present_flag` is 0 or either value is 0. Returns `Err` on
/// truncated / hostile input (never panics).
#[cfg(feature = "hevc")]
pub fn decode_hevc_vps_timing(vps_nal: &[u8]) -> Result<Option<HevcVpsTiming>> {
    need_in(vps_nal, HEVC_NAL_HEADER_LEN, "HEVC VPS header")?;
    let mut r = BitReader::with_unescape(&vps_nal[HEVC_NAL_HEADER_LEN..], "HEVC VPS")?;

    // vps_video_parameter_set_id u(4)
    let _ = r.read_bits(U4_BITS, "vps_video_parameter_set_id")?;
    // vps_base_layer_internal_flag u(1)
    let _ = r.read_flag("vps_base_layer_internal_flag")?;
    // vps_base_layer_available_flag u(1)
    let _ = r.read_flag("vps_base_layer_available_flag")?;
    // vps_max_layers_minus1 u(6)
    let _ = r.read_bits(U6_BITS, "vps_max_layers_minus1")?;
    // vps_max_sub_layers_minus1 u(3)
    let vps_max_sub_layers_minus1 = r.read_bits(U3_BITS, "vps_max_sub_layers_minus1")? as u8;
    // vps_temporal_id_nesting_flag u(1)
    let _ = r.read_flag("vps_temporal_id_nesting_flag")?;
    // vps_reserved_0xffff_16bits u(16)
    let _ = r.read_bits(U16_BITS, "vps_reserved_0xffff_16bits")?;

    // profile_tier_level(1, vps_max_sub_layers_minus1)
    let _ = decode_ptl(&mut r, true, vps_max_sub_layers_minus1)?;

    // vps_sub_layer_ordering_info_present_flag u(1)
    let ordering_present = r.read_flag("vps_sub_layer_ordering_info_present_flag")?;
    let start = if ordering_present {
        0u8
    } else {
        vps_max_sub_layers_minus1
    };
    for _ in start..=vps_max_sub_layers_minus1 {
        let _ = r.read_ue("vps_max_dec_pic_buffering_minus1")?;
        let _ = r.read_ue("vps_max_num_reorder_pics")?;
        let _ = r.read_ue("vps_max_latency_increase_plus1")?;
    }

    // vps_max_layer_id u(6)
    let vps_max_layer_id = r.read_bits(U6_BITS, "vps_max_layer_id")? as u8;
    // vps_num_layer_sets_minus1 ue(v)
    let vps_num_layer_sets_minus1 = r.read_ue("vps_num_layer_sets_minus1")?;
    if vps_num_layer_sets_minus1 > VPS_NUM_LAYER_SETS_MINUS1_MAX {
        return Err(Error::InvalidValue(InvalidValue::new(
            "vps_num_layer_sets_minus1",
            vps_num_layer_sets_minus1,
            "out of range (HEVC VPS)",
        )));
    }
    for _i in 1..=vps_num_layer_sets_minus1 {
        for _j in 0..=vps_max_layer_id {
            let _ = r.read_flag("layer_id_included_flag")?;
        }
    }

    // vps_timing_info_present_flag u(1)
    let timing_present = r.read_flag("vps_timing_info_present_flag")?;
    if !timing_present {
        return Ok(None);
    }
    let num_units = r.read_bits(u32::BITS as usize, "vps_num_units_in_tick")? as u32;
    let ts = r.read_bits(u32::BITS as usize, "vps_time_scale")? as u32;
    if num_units == 0 || ts == 0 {
        return Ok(None);
    }
    Ok(Some(HevcVpsTiming {
        num_units_in_tick: num_units,
        time_scale: ts,
    }))
}
/// NAL unit (2-byte NAL header included).
#[cfg(feature = "hevc")]
pub fn decode_hevc_interlace_sps(sps_bytes: &[u8]) -> Result<HevcInterlaceSps> {
    decode_hevc_sps_inner(sps_bytes).map(|(_, i, _, _, _, _)| i)
}

/// The per-sub-layer reorder facts of an H.265 SPS: `sps_max_num_reorder_pics`
/// (ITU-T H.265 §7.3.2.2.1, §7.4.3.2.1), the number of pictures that may
/// precede any picture in decoding order and follow it in output order. Unlike
/// H.264's [`AvcReorderDepth`] the value is mandatory in every SPS, so
/// [`HevcReorderDepth::depth`] is never absent.
#[cfg(feature = "hevc")]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct HevcReorderDepth {
    sub_layers: u8,
    max_num_reorder_pics: [u32; HEVC_MAX_SUB_LAYERS],
}

#[cfg(feature = "hevc")]
impl HevcReorderDepth {
    /// `sps_max_sub_layers_minus1 + 1`.
    pub fn sub_layers(&self) -> u8 {
        self.sub_layers
    }

    /// `sps_max_num_reorder_pics[sub_layer]`, `None` past the last sub-layer.
    /// When `sps_sub_layer_ordering_info_present_flag` is 0 every lower
    /// sub-layer takes the value of the highest (§7.4.3.2.1).
    pub fn max_num_reorder_pics(&self, sub_layer: u8) -> Option<u32> {
        (sub_layer < self.sub_layers).then(|| self.max_num_reorder_pics[usize::from(sub_layer)])
    }

    /// The reorder depth for `HighestTid`, the highest sub-layer, in pictures.
    pub fn depth(&self) -> u32 {
        self.max_num_reorder_pics[usize::from(self.sub_layers) - 1]
    }
}

/// Decode the [`HevcReorderDepth`] of an H.265 SPS NAL unit (2-byte NAL header
/// included).
#[cfg(feature = "hevc")]
pub fn decode_hevc_reorder_depth(sps_bytes: &[u8]) -> Result<HevcReorderDepth> {
    decode_hevc_sps_inner(sps_bytes)?.4
}

#[cfg(feature = "hevc")]
fn read_hevc_sub_layer_ordering(
    r: &mut BitReader,
    sps_max_sub_layers_minus1: u8,
) -> Result<HevcReorderDepth> {
    let mut reorder = HevcReorderDepth {
        sub_layers: sps_max_sub_layers_minus1 + 1,
        max_num_reorder_pics: [0; HEVC_MAX_SUB_LAYERS],
    };
    // sps_sub_layer_ordering_info_present_flag  u(1)
    let sub_layer_ordering = r.read_flag("sps_sub_layer_ordering_info_present_flag")?;
    let start_layer = if sub_layer_ordering {
        0
    } else {
        sps_max_sub_layers_minus1
    };
    for i in start_layer..=sps_max_sub_layers_minus1 {
        let _ = r.read_ue("sps_max_dec_pic_buffering_minus1")?;
        let num_reorder = r.read_ue("sps_max_num_reorder_pics")?;
        let _ = r.read_ue("sps_max_latency_increase_plus1")?;
        reorder.max_num_reorder_pics[usize::from(i)] =
            u32::try_from(num_reorder).unwrap_or(u32::MAX);
    }
    if !sub_layer_ordering {
        let highest = reorder.max_num_reorder_pics[usize::from(sps_max_sub_layers_minus1)];
        reorder.max_num_reorder_pics[..usize::from(sps_max_sub_layers_minus1)].fill(highest);
    }
    Ok(reorder)
}

/// Smallest `MinCbLog2SizeY` (`log2_min_luma_coding_block_size_minus3 + 3`,
/// H.265 (7-10)).
#[cfg(feature = "hevc")]
const HEVC_MIN_CB_LOG2_OFFSET: u64 = 3;
/// Largest `num_long_term_ref_pics_sps` (H.265 §7.4.3.2).
#[cfg(feature = "hevc")]
const NUM_LONG_TERM_REF_PICS_SPS_MAX: u64 = 32;
/// Largest `CtbLog2SizeY` this reader accepts (H.265 §7.4.3.2: `CtbLog2SizeY` is
/// 4..=6 for every profile).
#[cfg(feature = "hevc")]
const HEVC_CTB_LOG2_SIZE_MAX: u64 = 6;

/// One candidate short-term reference picture set (H.265 §7.3.7, §7.4.8) as the
/// slice header needs it: `DeltaPocS0/S1` and their `UsedByCurrPicS0/S1` flags.
#[cfg(feature = "hevc")]
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(crate) struct HevcStRps {
    pub(crate) delta_s0: Vec<i64>,
    pub(crate) used_s0: Vec<bool>,
    pub(crate) delta_s1: Vec<i64>,
    pub(crate) used_s1: Vec<bool>,
}

#[cfg(feature = "hevc")]
impl HevcStRps {
    fn num_delta_pocs(&self) -> usize {
        self.delta_s0.len() + self.delta_s1.len()
    }

    /// The pictures of this set the current picture uses for reference
    /// (the first two loops of `NumPicTotalCurr`, H.265 (7-57)).
    pub(crate) fn used_by_curr(&self) -> usize {
        self.used_s0
            .iter()
            .chain(&self.used_s1)
            .filter(|used| **used)
            .count()
    }
}

/// `st_ref_pic_set( st_rps_idx )` (H.265 §7.3.7) with the inter-RPS derivation
/// (7-61, 7-62). `num_sets` is `num_short_term_ref_pic_sets`; `st_rps_idx ==
/// num_sets` is the slice-header form (`delta_idx_minus1` present), and
/// `sets` the candidate sets of the SPS.
#[cfg(feature = "hevc")]
pub(crate) fn read_hevc_st_ref_pic_set(
    r: &mut BitReader,
    st_rps_idx: usize,
    num_sets: usize,
    sets: &[HevcStRps],
) -> Result<HevcStRps> {
    let inter_ref = if st_rps_idx != 0 {
        r.read_flag("inter_ref_pic_set_prediction_flag")?
    } else {
        false
    };
    let set = if inter_ref {
        let delta_idx_minus1 = if st_rps_idx == num_sets {
            r.read_ue("delta_idx_minus1")?
        } else {
            0
        };
        let ref_idx = u64::try_from(st_rps_idx)
            .ok()
            .and_then(|idx| idx.checked_sub(delta_idx_minus1.saturating_add(1)))
            .and_then(|idx| usize::try_from(idx).ok())
            .filter(|idx| *idx < sets.len())
            .ok_or(Error::InvalidValue(InvalidValue::new(
                "delta_idx_minus1",
                delta_idx_minus1,
                "RefRpsIdx outside the candidate sets (H.265 (7-59))",
            )))?;
        let reference = &sets[ref_idx];
        let delta_rps_sign = r.read_flag("delta_rps_sign")?;
        let abs_delta_rps_minus1 = r.read_ue("abs_delta_rps_minus1")?;
        if abs_delta_rps_minus1 >= ABS_DELTA_RPS_MINUS1_LIMIT {
            return Err(Error::InvalidValue(InvalidValue::new(
                "abs_delta_rps_minus1",
                abs_delta_rps_minus1,
                "out of range 0..=2^15-1 (H.265 §7.4.8)",
            )));
        }
        let magnitude = abs_delta_rps_minus1 as i64 + 1;
        let delta_rps = if delta_rps_sign {
            -magnitude
        } else {
            magnitude
        };
        let num_delta_pocs = reference.num_delta_pocs();
        let mut used_by_curr = Vec::with_capacity(num_delta_pocs + 1);
        let mut use_delta = Vec::with_capacity(num_delta_pocs + 1);
        for _j in 0..=num_delta_pocs {
            let used = r.read_flag("used_by_curr_pic_flag")?;
            used_by_curr.push(used);
            use_delta.push(used || r.read_flag("use_delta_flag")?);
        }
        let n0 = reference.delta_s0.len();
        let n1 = reference.delta_s1.len();
        let mut out = HevcStRps::default();
        for j in (0..n1).rev() {
            let d = reference.delta_s1[j] + delta_rps;
            if d < 0 && use_delta[n0 + j] {
                out.delta_s0.push(d);
                out.used_s0.push(used_by_curr[n0 + j]);
            }
        }
        if delta_rps < 0 && use_delta[num_delta_pocs] {
            out.delta_s0.push(delta_rps);
            out.used_s0.push(used_by_curr[num_delta_pocs]);
        }
        for j in 0..n0 {
            let d = reference.delta_s0[j] + delta_rps;
            if d < 0 && use_delta[j] {
                out.delta_s0.push(d);
                out.used_s0.push(used_by_curr[j]);
            }
        }
        for j in (0..n0).rev() {
            let d = reference.delta_s0[j] + delta_rps;
            if d > 0 && use_delta[j] {
                out.delta_s1.push(d);
                out.used_s1.push(used_by_curr[j]);
            }
        }
        if delta_rps > 0 && use_delta[num_delta_pocs] {
            out.delta_s1.push(delta_rps);
            out.used_s1.push(used_by_curr[num_delta_pocs]);
        }
        for j in 0..n1 {
            let d = reference.delta_s1[j] + delta_rps;
            if d > 0 && use_delta[n0 + j] {
                out.delta_s1.push(d);
                out.used_s1.push(used_by_curr[n0 + j]);
            }
        }
        out
    } else {
        let num_negative = r.read_ue("num_negative_pics")?;
        let num_positive = r.read_ue("num_positive_pics")?;
        if num_negative > HEVC_MAX_RPS_PICS || num_positive > HEVC_MAX_RPS_PICS {
            return Err(Error::InvalidValue(InvalidValue::new(
                "num_negative_pics/num_positive_pics",
                num_negative.max(num_positive),
                "out of range 0..=16 (H.265 §7.4.8)",
            )));
        }
        let mut out = HevcStRps::default();
        let mut acc = 0i64;
        for _j in 0..num_negative {
            acc -= r.read_ue("delta_poc_s0_minus1")? as i64 + 1;
            out.delta_s0.push(acc);
            out.used_s0.push(r.read_flag("used_by_curr_pic_s0_flag")?);
        }
        let mut acc = 0i64;
        for _j in 0..num_positive {
            acc += r.read_ue("delta_poc_s1_minus1")? as i64 + 1;
            out.delta_s1.push(acc);
            out.used_s1.push(r.read_flag("used_by_curr_pic_s1_flag")?);
        }
        out
    };
    if set.delta_s0.len() > HEVC_MAX_RPS_PICS as usize
        || set.delta_s1.len() > HEVC_MAX_RPS_PICS as usize
    {
        return Err(Error::InvalidValue(InvalidValue::new(
            "NumNegativePics/NumPositivePics",
            set.delta_s0.len().max(set.delta_s1.len()) as u64,
            "derived RPS larger than 16 entries (H.265 §7.4.8)",
        )));
    }
    Ok(set)
}

/// `scaling_list_data()` (H.265 §7.3.4), walked to its end.
#[cfg(feature = "hevc")]
pub(crate) fn read_hevc_scaling_list_data(r: &mut BitReader) -> Result<()> {
    for size_id in 0u32..SCALING_LIST_SIZE_ID_COUNT {
        let matrix_count = if size_id == SCALING_LIST_MAX_SIZE_ID {
            SCALING_LIST_MATRIX_COUNT_4X4
        } else {
            SCALING_LIST_MATRIX_COUNT
        };
        for _matrix_id in 0..matrix_count {
            let pred_mode = r.read_flag("scaling_list_pred_mode_flag")?;
            if !pred_mode {
                let _ = r.read_ue("scaling_list_pred_matrix_id_delta")?;
            } else {
                let coef_num = core::cmp::min(
                    SCALING_COEF_NUM_MAX,
                    1 << (SCALING_COEF_BITS_BASE + (size_id << 1)),
                );
                if size_id > 1 {
                    let _ = r.read_ue("scaling_list_dc_coef_minus8")?;
                }
                for _i in 0..coef_num {
                    let _ = r.read_ue("scaling_list_delta_coef")?;
                }
            }
        }
    }
    Ok(())
}

/// What the SPS walk collects for the slice header, before it is validated into a
/// [`HevcSliceSps`].
#[cfg(feature = "hevc")]
#[derive(Default)]
struct HevcSliceFacts {
    ctb_log2_size: u64,
    sample_adaptive_offset: bool,
    st_sets: Vec<HevcStRps>,
    long_term_present: bool,
    long_term_used: Vec<bool>,
    temporal_mvp: bool,
    walk_complete: bool,
    unsupported_extension: bool,
}

/// The SPS fields an H.265 slice segment header is read against
/// (§7.3.6.1; syntax in
/// `private/specs-verified/mpeg/transmux/codec/h265-slice-segment-header.md`).
///
/// `None` accessors never occur: an SPS whose slice-header facts cannot be
/// established (truncated before its extension flags, a multilayer, 3D or
/// screen-content extension) yields no `HevcSliceSps`; see
/// [`decode_hevc_slice_sps`].
#[cfg(feature = "hevc")]
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct HevcSliceSps {
    sps_id: u64,
    chroma_array_type: u8,
    separate_colour_plane: bool,
    pic_size_in_ctbs: u64,
    log2_max_poc_lsb: u8,
    sample_adaptive_offset: bool,
    st_sets: Vec<HevcStRps>,
    long_term_present: bool,
    long_term_used: Vec<bool>,
    temporal_mvp: bool,
    unsupported: Option<&'static str>,
}

#[cfg(feature = "hevc")]
impl HevcSliceSps {
    fn new(
        sps_id: u64,
        chroma_format_idc: u8,
        separate_colour_plane: bool,
        width: u64,
        height: u64,
        log2_max_poc_lsb_minus4: Option<u64>,
        facts: HevcSliceFacts,
    ) -> Self {
        let unsupported = if !facts.walk_complete {
            Some("H.265 SPS not walked to its extension flags")
        } else if facts.unsupported_extension {
            Some("H.265 SPS multilayer, 3D or screen-content extension")
        } else if facts.ctb_log2_size > HEVC_CTB_LOG2_SIZE_MAX {
            Some("H.265 CtbLog2SizeY out of range")
        } else {
            None
        };
        let ctb = 1u64 << facts.ctb_log2_size.min(HEVC_CTB_LOG2_SIZE_MAX);
        let pic_size_in_ctbs = width.div_ceil(ctb).saturating_mul(height.div_ceil(ctb));
        Self {
            sps_id,
            chroma_array_type: if separate_colour_plane {
                0
            } else {
                chroma_format_idc
            },
            separate_colour_plane,
            pic_size_in_ctbs,
            log2_max_poc_lsb: log2_max_poc_lsb_minus4.map_or(0, |v| {
                (v.min(LOG2_MAX_POC_LSB_MINUS4_MAX) + LOG2_MAX_POC_LSB_MINUS4_OFFSET) as u8
            }),
            sample_adaptive_offset: facts.sample_adaptive_offset,
            st_sets: facts.st_sets,
            long_term_present: facts.long_term_present,
            long_term_used: facts.long_term_used,
            temporal_mvp: facts.temporal_mvp,
            unsupported,
        }
    }

    /// `sps_seq_parameter_set_id`.
    pub fn sps_id(&self) -> u64 {
        self.sps_id
    }

    /// `ChromaArrayType`: `chroma_format_idc`, or 0 when
    /// `separate_colour_plane_flag` is 1 (H.265 §7.4.3.2.1).
    pub fn chroma_array_type(&self) -> u8 {
        self.chroma_array_type
    }

    /// `separate_colour_plane_flag`.
    pub fn separate_colour_plane(&self) -> bool {
        self.separate_colour_plane
    }

    /// `PicSizeInCtbsY` (H.265 (7-19)), saturating.
    pub fn pic_size_in_ctbs(&self) -> u64 {
        self.pic_size_in_ctbs
    }

    /// `log2_max_pic_order_cnt_lsb_minus4 + 4`, the width of
    /// `slice_pic_order_cnt_lsb`.
    pub fn log2_max_poc_lsb(&self) -> u8 {
        self.log2_max_poc_lsb
    }

    /// `sample_adaptive_offset_enabled_flag`.
    pub fn sample_adaptive_offset(&self) -> bool {
        self.sample_adaptive_offset
    }

    pub(crate) fn st_sets(&self) -> &[HevcStRps] {
        &self.st_sets
    }

    /// `num_short_term_ref_pic_sets`.
    pub fn num_short_term_ref_pic_sets(&self) -> usize {
        self.st_sets.len()
    }

    /// `long_term_ref_pics_present_flag`.
    pub fn long_term_ref_pics_present(&self) -> bool {
        self.long_term_present
    }

    /// `num_long_term_ref_pics_sps`.
    pub fn num_long_term_ref_pics_sps(&self) -> usize {
        self.long_term_used.len()
    }

    /// `used_by_curr_pic_lt_sps_flag[ index ]`.
    pub fn used_by_curr_pic_lt_sps(&self, index: usize) -> Option<bool> {
        self.long_term_used.get(index).copied()
    }

    /// `sps_temporal_mvp_enabled_flag`.
    pub fn temporal_mvp(&self) -> bool {
        self.temporal_mvp
    }

    /// Why the slice header of a stream with this SPS is not read, when it is
    /// not (an extension whose syntax is not transcribed).
    pub fn unsupported(&self) -> Option<&'static str> {
        self.unsupported
    }
}

/// The [`HevcSliceSps`] of an H.265 SPS NAL unit (2-byte NAL header included).
/// A truncated SPS, or one that sets the multilayer, 3D or screen-content
/// extension flag, still decodes: [`HevcSliceSps::unsupported`] names the reason.
#[cfg(feature = "hevc")]
pub fn decode_hevc_slice_sps(sps_bytes: &[u8]) -> Result<HevcSliceSps> {
    decode_hevc_sps_inner(sps_bytes).map(|(_, _, _, _, _, slice)| slice)
}

/// `general_progressive_source_flag` — bit 47 of the 48-bit
/// `general_constraint_indicator_flags` as read MSB-first (H.265 §7.3.3).
#[cfg(feature = "hevc")]
const PTL_PROGRESSIVE_SOURCE_BIT: u64 = 1 << 47;
/// `general_interlaced_source_flag` — bit 46 (H.265 §7.3.3).
#[cfg(feature = "hevc")]
const PTL_INTERLACED_SOURCE_BIT: u64 = 1 << 46;

#[cfg(feature = "hevc")]
type HevcSpsParts = (
    HevcSpsInfo,
    HevcInterlaceSps,
    SpsDisplayFacts,
    Option<u32>,
    Result<HevcReorderDepth>,
    HevcSliceSps,
);

/// What [`decode_ptl`] returns: `(general_profile_space, general_tier_flag,
/// general_profile_idc, general_profile_compatibility_flags,
/// general_constraint_indicator_flags, general_level_idc)`.
#[cfg(feature = "hevc")]
type HevcPtl = (u8, bool, u8, u32, u64, u8);

/// `sps_video_parameter_set_id` through `sps_seq_parameter_set_id` of an H.265
/// SPS: the profile/tier/level and the id.
#[cfg(feature = "hevc")]
fn read_hevc_sps_head(r: &mut BitReader) -> Result<(HevcPtl, u64, u8)> {
    // sps_video_parameter_set_id — u(4)
    let _ = r.read_bits(U4_BITS, "sps_video_parameter_set_id")?;
    // sps_max_sub_layers_minus1 — u(3)
    let sps_max_sub_layers_minus1 = r.read_bits(U3_BITS, "sps_max_sub_layers_minus1")? as u8;
    // sps_temporal_id_nesting_flag — u(1)
    let _ = r.read_flag("sps_temporal_id_nesting_flag")?;
    // profile_tier_level(1, sps_max_sub_layers_minus1)
    let ptl = decode_ptl(r, true, sps_max_sub_layers_minus1)?;
    // sps_seq_parameter_set_id — ue(v)
    let sps_id = r.read_ue("sps_seq_parameter_set_id")?;
    Ok((ptl, sps_id, sps_max_sub_layers_minus1))
}

/// The `sps_seq_parameter_set_id` of an H.265 SPS NAL unit (2-byte NAL header
/// included), `None` when the NAL unit ends or breaks before it.
#[cfg(feature = "hevc")]
pub(crate) fn peek_hevc_sps_id(sps_bytes: &[u8]) -> Option<u8> {
    let mut r = BitReader::with_unescape(sps_bytes.get(HEVC_NAL_HEADER_LEN..)?, "HEVC SPS").ok()?;
    u8::try_from(read_hevc_sps_head(&mut r).ok()?.1).ok()
}

/// The `seq_parameter_set_id` of an H.264 SPS NAL unit (1-byte NAL header
/// included), `None` when the NAL unit ends before it.
#[cfg(feature = "h264")]
pub(crate) fn peek_avc_sps_id(sps_bytes: &[u8]) -> Option<u8> {
    let mut r = BitReader::with_unescape(sps_bytes.get(AVC_SPS_HEADER_LEN..)?, "H.264 SPS").ok()?;
    u8::try_from(r.read_ue("seq_parameter_set_id").ok()?).ok()
}

#[cfg(feature = "hevc")]
fn decode_hevc_sps_inner(sps_bytes: &[u8]) -> Result<HevcSpsParts> {
    need_in(sps_bytes, HEVC_NAL_HEADER_LEN, "HEVC SPS header")?;

    let mut r = BitReader::with_unescape(&sps_bytes[HEVC_NAL_HEADER_LEN..], "HEVC SPS")?;
    let (
        (
            general_profile_space,
            general_tier_flag,
            general_profile_idc,
            general_profile_compatibility_flags,
            general_constraint_indicator_flags,
            general_level_idc,
        ),
        sps_id,
        sps_max_sub_layers_minus1,
    ) = read_hevc_sps_head(&mut r)?;
    // chroma_format_idc — ue(v)
    // H.265 §7.4.3.2 / Table 6-1: chroma_format_idc shall be 0..=3.
    let chroma_format_idc = ue_to_u8(
        r.read_ue("chroma_format_idc")?,
        u64::from(CHROMA_FORMAT_IDC_MAX),
        "chroma_format_idc",
    )?;
    let separate_colour_plane =
        chroma_format_idc == CHROMA_FORMAT_IDC_MAX && r.read_flag("separate_colour_plane_flag")?;
    // pic_width_in_luma_samples — ue(v)
    let pic_width_in_luma_samples = r.read_ue("pic_width_in_luma_samples")?;
    // pic_height_in_luma_samples — ue(v)
    let pic_height_in_luma_samples = r.read_ue("pic_height_in_luma_samples")?;
    // conformance_window_flag — u(1)
    let conformance_window = r.read_flag("conformance_window_flag")?;
    let (conf_win_left, conf_win_right, conf_win_top, conf_win_bottom) = if conformance_window {
        let left = r.read_ue("conf_win_left_offset")?;
        let right = r.read_ue("conf_win_right_offset")?;
        let top = r.read_ue("conf_win_top_offset")?;
        let bottom = r.read_ue("conf_win_bottom_offset")?;
        (left, right, top, bottom)
    } else {
        (0, 0, 0, 0)
    };

    // bit_depth_luma_minus8 — ue(v)
    // H.265 §7.4.3.2: bit_depth_luma/chroma_minus8 shall be 0..=8 (bit depth
    // up to 16 for Main16); checked conversion, never a raw `as u8 + 8`.
    let bit_depth_luma = ue_bit_depth(
        r.read_ue("bit_depth_luma_minus8")?,
        HEVC_BIT_DEPTH_MINUS8_MAX,
        "bit_depth_luma_minus8",
    )?;
    // bit_depth_chroma_minus8 — ue(v)
    let bit_depth_chroma = ue_bit_depth(
        r.read_ue("bit_depth_chroma_minus8")?,
        HEVC_BIT_DEPTH_MINUS8_MAX,
        "bit_depth_chroma_minus8",
    )?;

    let sub_width_c = match chroma_format_idc {
        1 | 2 => 2u64,
        3 => 1u64,
        _ => 1u64,
    };
    let sub_height_c = match chroma_format_idc {
        1 => 2u64,
        2 | 3 => 1u64,
        _ => 1u64,
    };

    let coded_width = pic_width_in_luma_samples;
    let coded_height = pic_height_in_luma_samples;

    let total_h = sub_width_c.saturating_mul(conf_win_left.saturating_add(conf_win_right));
    let total_v = sub_height_c.saturating_mul(conf_win_top.saturating_add(conf_win_bottom));

    let width = coded_width.saturating_sub(total_h);
    let height = coded_height.saturating_sub(total_v);

    let output_rect = if total_h > coded_width || total_v > coded_height {
        PictureRect::new(
            0,
            0,
            u32::try_from(coded_width).unwrap_or(u32::MAX),
            u32::try_from(coded_height).unwrap_or(u32::MAX),
        )
    } else {
        PictureRect::new(
            u32::try_from(sub_width_c * conf_win_left).unwrap_or(0),
            u32::try_from(sub_height_c * conf_win_top).unwrap_or(0),
            u32::try_from(coded_width - total_h).unwrap_or(0),
            u32::try_from(coded_height - total_v).unwrap_or(0),
        )
    };

    // log2_max_pic_order_cnt_lsb_minus4  ue(v), then the sub-layer ordering
    // info. A truncated tail leaves the mandatory fields above usable.
    let ordering = r
        .read_ue("log2_max_pic_order_cnt_lsb_minus4")
        .and_then(|log2_max_poc_lsb| {
            read_hevc_sub_layer_ordering(&mut r, sps_max_sub_layers_minus1)
                .map(|reorder| (log2_max_poc_lsb, reorder))
        });

    // Walk the remaining HEVC SPS syntax (§7.3.2.2.1) up to and including
    // vui_parameters() in order to reach vui_timing_info.
    // frame_field_info_present_flag defaults to its §E.3.1 inference; the VUI
    // overwrites it when present.
    let mut interlace = HevcInterlaceSps {
        field_seq: false,
        frame_field_info_present: general_constraint_indicator_flags & PTL_PROGRESSIVE_SOURCE_BIT
            != 0
            && general_constraint_indicator_flags & PTL_INTERLACED_SOURCE_BIT != 0,
    };
    let mut vui_colour = HevcVuiColour::default();
    let mut slice_facts = HevcSliceFacts::default();
    let HevcWalkTiming {
        num_units_in_tick,
        time_scale,
        fps,
        hrd_fixed_pic_rate,
    } = match &ordering {
        Ok((log2_max_poc_lsb, _)) => parse_hevc_sps_to_vui_timing(
            &mut r,
            *log2_max_poc_lsb,
            sps_max_sub_layers_minus1,
            &mut interlace,
            &mut vui_colour,
            &mut slice_facts,
        ),
        Err(_) => HevcWalkTiming::default(),
    };
    let log2_max_poc_lsb = ordering
        .as_ref()
        .ok()
        .map(|(log2_max_poc_lsb_minus4, _)| *log2_max_poc_lsb_minus4);
    let reorder = ordering.map(|(_, reorder)| reorder);
    let slice_sps = HevcSliceSps::new(
        sps_id,
        chroma_format_idc,
        separate_colour_plane,
        pic_width_in_luma_samples,
        pic_height_in_luma_samples,
        log2_max_poc_lsb,
        slice_facts,
    );
    let clamp_u32 = |v: u64| u32::try_from(v).unwrap_or(u32::MAX);

    // default display window: conformance offsets PLUS def_disp offsets (E-78..E-81)
    let default_display_rect = match vui_colour.default_display_offsets {
        Some((dl, dr, dt, db)) => {
            let left_off = conf_win_left.saturating_add(dl);
            let right_off = conf_win_right.saturating_add(dr);
            let top_off = conf_win_top.saturating_add(dt);
            let bottom_off = conf_win_bottom.saturating_add(db);
            let total_h = sub_width_c.saturating_mul(left_off.saturating_add(right_off));
            let total_v = sub_height_c.saturating_mul(top_off.saturating_add(bottom_off));
            if total_h > coded_width || total_v > coded_height {
                None
            } else {
                Some(PictureRect::new(
                    u32::try_from(sub_width_c * left_off).unwrap_or(0),
                    u32::try_from(sub_height_c * top_off).unwrap_or(0),
                    u32::try_from(coded_width - total_h).unwrap_or(0),
                    u32::try_from(coded_height - total_v).unwrap_or(0),
                ))
            }
        }
        None => None,
    };

    let display = SpsDisplayFacts {
        coded_width: clamp_u32(coded_width),
        coded_height: clamp_u32(coded_height),
        output_rect,
        default_display_rect,
        aspect_ratio: vui_colour.aspect_ratio,
        overscan_appropriate: vui_colour.overscan_appropriate,
        video_signal: vui_colour.video_signal,
    };

    Ok((
        build_hevc_sps_info(
            general_profile_space,
            general_tier_flag,
            general_profile_idc,
            general_profile_compatibility_flags,
            general_constraint_indicator_flags,
            general_level_idc,
            chroma_format_idc,
            bit_depth_luma,
            bit_depth_chroma,
            width as u32,
            height as u32,
            (num_units_in_tick, time_scale, fps),
        ),
        interlace,
        display,
        hrd_fixed_pic_rate,
        reorder,
        slice_sps,
    ))
}

/// Parse `hrd_parameters(1, max_sub_layers_minus1)` (ITU-T H.265 §E.2.1) and
/// return the fixed-rate value for `HighestTid` (index `max_sub_layers_minus1`):
/// `Some(elemental_duration_in_tc_minus1[HighestTid] + 1)` when
/// `fixed_pic_rate_within_cvs_flag[HighestTid]` is 1 (inferred from
/// `fixed_pic_rate_general_flag`), else `None`.
#[cfg(feature = "hevc")]
fn parse_hevc_hrd(r: &mut BitReader, max_sub_layers_minus1: u8) -> Result<Option<u32>> {
    // commonInfPresentFlag == 1
    let nal_hrd = r.read_flag("nal_hrd_parameters_present_flag")?;
    let vcl_hrd = r.read_flag("vcl_hrd_parameters_present_flag")?;
    let mut sub_pic = false;
    if nal_hrd || vcl_hrd {
        sub_pic = r.read_flag("sub_pic_hrd_params_present_flag")?;
        if sub_pic {
            let _ = r.read_bits(u8::BITS as usize, "tick_divisor_minus2")?;
            let _ = r.read_bits(U5_BITS, "du_cpb_removal_delay_increment_length_minus1")?;
            let _ = r.read_flag("sub_pic_cpb_params_in_pic_timing_sei_flag")?;
            let _ = r.read_bits(U5_BITS, "dpb_output_delay_du_length_minus1")?;
        }
        let _ = r.read_bits(U4_BITS, "bit_rate_scale")?;
        let _ = r.read_bits(U4_BITS, "cpb_size_scale")?;
        if sub_pic {
            let _ = r.read_bits(U4_BITS, "cpb_size_du_scale")?;
        }
        let _ = r.read_bits(U5_BITS, "initial_cpb_removal_delay_length_minus1")?;
        let _ = r.read_bits(U5_BITS, "au_cpb_removal_delay_length_minus1")?;
        let _ = r.read_bits(U5_BITS, "dpb_output_delay_length_minus1")?;
    }

    let max_idx = max_sub_layers_minus1 as usize;
    let mut result: Option<u32> = None;
    for i in 0..=max_idx {
        let general = r.read_flag("fixed_pic_rate_general_flag")?;
        let within = if general {
            true
        } else {
            r.read_flag("fixed_pic_rate_within_cvs_flag")?
        };
        let low_delay = if within {
            false
        } else {
            r.read_flag("low_delay_hrd_flag")?
        };
        let mut cpb_cnt: u64 = 1;
        if within {
            let ed = r.read_ue("elemental_duration_in_tc_minus1")?;
            if i == max_idx {
                // ed range 0..=2047 per spec; +1 fits u32.
                result = Some((ed as u32).saturating_add(1));
            }
        } else {
            // low_delay already read above
        }
        if !low_delay {
            let cpb_cnt_minus1 = r.read_ue("cpb_cnt_minus1")?;
            if cpb_cnt_minus1 > HRD_MAX_CPB_CNT_MINUS1 {
                return Err(Error::InvalidValue(InvalidValue::new(
                    "cpb_cnt_minus1",
                    cpb_cnt_minus1,
                    "out of range 0..=31 (H.265 §7.4.8)",
                )));
            }
            cpb_cnt = cpb_cnt_minus1 + 1;
        }
        if nal_hrd {
            parse_hevc_sub_layer_hrd(r, cpb_cnt, sub_pic)?;
        }
        if vcl_hrd {
            parse_hevc_sub_layer_hrd(r, cpb_cnt, sub_pic)?;
        }
    }
    Ok(result)
}

#[cfg(feature = "hevc")]
fn parse_hevc_sub_layer_hrd(r: &mut BitReader, cpb_cnt: u64, sub_pic: bool) -> Result<()> {
    for _ in 0..cpb_cnt {
        let _ = r.read_ue("bit_rate_value_minus1")?;
        let _ = r.read_ue("cpb_size_value_minus1")?;
        if sub_pic {
            let _ = r.read_ue("cpb_size_du_value_minus1")?;
            let _ = r.read_ue("bit_rate_du_value_minus1")?;
        }
        let _ = r.read_flag("cbr_flag")?;
    }
    Ok(())
}

/// Walk the H.265 SPS syntax (ITU-T H.265 §7.3.2.2.1) from
/// `log2_max_pic_order_cnt_lsb_minus4` through `vui_parameters()` (§E.2.1) to
/// extract `vui_num_units_in_tick` and `vui_time_scale`.
///
/// Returns `(num_units_in_tick, time_scale, fps)`.  All three are `None` when
/// VUI is absent, `vui_timing_info_present_flag` is 0, or the bit-reader runs
/// out of data before reaching the timing fields.  Errors are silently swallowed
/// because VUI is optional and its absence must not prevent the caller from using
/// the already-decoded mandatory fields.
#[cfg(feature = "hevc")]
fn parse_hevc_sps_to_vui_timing(
    r: &mut BitReader,
    log2_max_poc_lsb: u64,
    sps_max_sub_layers_minus1: u8,
    interlace: &mut HevcInterlaceSps,
    colour: &mut HevcVuiColour,
    slice: &mut HevcSliceFacts,
) -> HevcWalkTiming {
    parse_hevc_sps_to_vui_timing_inner(
        r,
        log2_max_poc_lsb,
        sps_max_sub_layers_minus1,
        interlace,
        colour,
        slice,
    )
    .unwrap_or_default()
}

/// The VUI display facts the H.265 walk collects (each stays at its default
/// when the VUI or the governing `_present_flag` is absent).
#[cfg(feature = "hevc")]
#[derive(Default)]
struct HevcVuiColour {
    /// `aspect_ratio_idc` (+ `sar_*` when `EXTENDED_SAR`).
    aspect_ratio: Option<AspectRatioIdc>,
    /// `overscan_appropriate_flag`, `None` when its flag is 0.
    overscan_appropriate: Option<bool>,
    /// `video_signal_type()`, `None` when its flag is 0.
    video_signal: Option<VideoSignalType>,
    /// Default display window offsets (left,right,top,bottom) when signalled.
    default_display_offsets: Option<(u64, u64, u64, u64)>,
}

/// The VUI timing facts the H.265 walk returns: `vui_num_units_in_tick`,
/// `vui_time_scale`, the convention-tier frame rate they imply (f32, the
/// legacy field) and the normative tier's `fixed_pic_rate` HRD flag.
#[cfg(feature = "hevc")]
#[derive(Default, Clone, Copy, Debug, PartialEq)]
struct HevcWalkTiming {
    /// `vui_num_units_in_tick` (§E.2.1).
    num_units_in_tick: Option<u32>,
    /// `vui_time_scale` (§E.2.1).
    time_scale: Option<u32>,
    /// `time_scale / num_units_in_tick` as the convention-tier frame rate.
    fps: Option<f32>,
    /// The HRD `fixed_pic_rate_*_flag` of the normative tier, when present.
    hrd_fixed_pic_rate: Option<u32>,
}

/// Largest `num_negative_pics`/`num_positive_pics` (H.265 §7.4.8: at most
/// `sps_max_dec_pic_buffering_minus1`, itself at most `MaxDpbSize - 1` = 15;
/// 16 is a generous bound that still caps hostile input).
#[cfg(feature = "hevc")]
const HEVC_MAX_RPS_PICS: u64 = 16;

#[cfg(feature = "hevc")]
fn parse_hevc_sps_to_vui_timing_inner(
    r: &mut BitReader,
    log2_max_poc_lsb: u64,
    sps_max_sub_layers_minus1: u8,
    interlace: &mut HevcInterlaceSps,
    colour: &mut HevcVuiColour,
    slice: &mut HevcSliceFacts,
) -> Result<HevcWalkTiming> {
    let log2_min_cb_minus3 = r.read_ue("log2_min_luma_coding_block_size_minus3")?;
    let log2_diff_max_min_cb = r.read_ue("log2_diff_max_min_luma_coding_block_size")?;
    slice.ctb_log2_size = log2_min_cb_minus3
        .saturating_add(HEVC_MIN_CB_LOG2_OFFSET)
        .saturating_add(log2_diff_max_min_cb);
    // log2_min_luma_transform_block_size_minus2  ue(v)
    let _ = r.read_ue("log2_min_luma_transform_block_size_minus2")?;
    // log2_diff_max_min_luma_transform_block_size  ue(v)
    let _ = r.read_ue("log2_diff_max_min_luma_transform_block_size")?;
    // max_transform_hierarchy_depth_inter  ue(v)
    let _ = r.read_ue("max_transform_hierarchy_depth_inter")?;
    // max_transform_hierarchy_depth_intra  ue(v)
    let _ = r.read_ue("max_transform_hierarchy_depth_intra")?;

    if r.read_flag("scaling_list_enabled_flag")?
        && r.read_flag("sps_scaling_list_data_present_flag")?
    {
        read_hevc_scaling_list_data(r)?;
    }

    // amp_enabled_flag  u(1)
    let _ = r.read_flag("amp_enabled_flag")?;
    // sample_adaptive_offset_enabled_flag  u(1)
    slice.sample_adaptive_offset = r.read_flag("sample_adaptive_offset_enabled_flag")?;

    // pcm_enabled_flag  u(1)
    let pcm_enabled = r.read_flag("pcm_enabled_flag")?;
    if pcm_enabled {
        let _ = r.read_bits(U4_BITS, "pcm_sample_bit_depth_luma_minus1")?;
        let _ = r.read_bits(U4_BITS, "pcm_sample_bit_depth_chroma_minus1")?;
        let _ = r.read_ue("log2_min_pcm_luma_coding_block_size_minus3")?;
        let _ = r.read_ue("log2_diff_max_min_pcm_luma_coding_block_size")?;
        let _ = r.read_flag("pcm_loop_filter_disabled_flag")?;
    }

    // num_short_term_ref_pic_sets  ue(v)
    let num_short_term = r.read_ue("num_short_term_ref_pic_sets")?;
    // H.265 §7.4.3.2: num_short_term_ref_pic_sets shall be 0..=64; an
    // unbounded value here is the same CPU-hang class as the AVC POC-cycle
    // loop (the VUI walk swallows this Err, so the SPS decode still returns,
    // just without timing).
    if num_short_term > NUM_SHORT_TERM_REF_PIC_SETS_MAX {
        return Err(Error::InvalidValue(InvalidValue::new(
            "num_short_term_ref_pic_sets",
            num_short_term,
            "out of range 0..=64 (H.265 §7.4.3.2)",
        )));
    }
    let mut rps_sets: Vec<HevcStRps> = Vec::new();
    for i in 0..num_short_term {
        let set = read_hevc_st_ref_pic_set(r, i as usize, num_short_term as usize, &rps_sets)?;
        rps_sets.push(set);
    }
    slice.st_sets = rps_sets;

    // long_term_ref_pics_present_flag  u(1)
    let ltrp_present = r.read_flag("long_term_ref_pics_present_flag")?;
    slice.long_term_present = ltrp_present;
    if ltrp_present {
        let num_lt = r.read_ue("num_long_term_ref_pics_sps")?;
        if num_lt > NUM_LONG_TERM_REF_PICS_SPS_MAX {
            return Err(Error::InvalidValue(InvalidValue::new(
                "num_long_term_ref_pics_sps",
                num_lt,
                "out of range 0..=32 (H.265 §7.4.3.2)",
            )));
        }
        // Each entry: lt_ref_pic_poc_lsb_sps u(log2_max_poc_lsb+4)
        //            + used_by_curr_pic_lt_sps_flag u(1)
        let poc_bits = log2_max_poc_lsb + LOG2_MAX_POC_LSB_MINUS4_OFFSET;
        for _i in 0..num_lt {
            let _ = r.read_bits(poc_bits as usize, "lt_ref_pic_poc_lsb_sps")?;
            slice
                .long_term_used
                .push(r.read_flag("used_by_curr_pic_lt_sps_flag")?);
        }
    }

    // sps_temporal_mvp_enabled_flag  u(1)
    slice.temporal_mvp = r.read_flag("sps_temporal_mvp_enabled_flag")?;
    // strong_intra_smoothing_enabled_flag  u(1)
    let _ = r.read_flag("strong_intra_smoothing_enabled_flag")?;

    let vui_present = r.read_flag("vui_parameters_present_flag")?;
    let (timing, vui_complete) = if vui_present {
        read_hevc_vui(r, sps_max_sub_layers_minus1, interlace, colour)?
    } else {
        (HevcWalkTiming::default(), true)
    };
    if vui_complete {
        read_hevc_sps_extension_flags(r, slice);
    }
    Ok(timing)
}

/// `vui_parameters()` (ITU-T H.265 §E.2.1) through `bitstream_restriction`: the timing
/// facts, and whether the walk reached the end of the VUI (a truncated
/// `bitstream_restriction` leaves the timing usable).
#[cfg(feature = "hevc")]
fn read_hevc_vui(
    r: &mut BitReader,
    sps_max_sub_layers_minus1: u8,
    interlace: &mut HevcInterlaceSps,
    colour: &mut HevcVuiColour,
) -> Result<(HevcWalkTiming, bool)> {
    // vui_parameters() — ITU-T H.265 §E.2.1.  Walk in syntax order to reach
    // vui_timing_info_present_flag; stop after reading vui_time_scale.

    // aspect_ratio_info_present_flag  u(1)
    let ari_present = r.read_flag("aspect_ratio_info_present_flag")?;
    if ari_present {
        colour.aspect_ratio = Some(read_aspect_ratio(r)?);
    }

    // overscan_info_present_flag / overscan_appropriate_flag  u(1), u(1)
    // (H.265 §E.2.1: overscan precedes video_signal_type).
    if r.read_flag("overscan_info_present_flag")? {
        colour.overscan_appropriate = Some(r.read_flag("overscan_appropriate_flag")?);
    }

    // video_signal_type_present_flag  u(1) — see read_video_signal_type.
    if r.read_flag("video_signal_type_present_flag")? {
        colour.video_signal = Some(read_video_signal_type(r)?);
    }

    // chroma_loc_info_present_flag  u(1)
    let cli_present = r.read_flag("chroma_loc_info_present_flag")?;
    if cli_present {
        let _ = r.read_ue("chroma_sample_loc_type_top_field")?;
        let _ = r.read_ue("chroma_sample_loc_type_bottom_field")?;
    }

    // neutral_chroma_indication_flag  u(1)
    let _ = r.read_flag("neutral_chroma_indication_flag")?;
    // field_seq_flag  u(1)
    interlace.field_seq = r.read_flag("field_seq_flag")?;
    // frame_field_info_present_flag  u(1)
    interlace.frame_field_info_present = r.read_flag("frame_field_info_present_flag")?;

    // default_display_window_flag  u(1)
    let ddw_present = r.read_flag("default_display_window_flag")?;
    if ddw_present {
        let l = r.read_ue("def_disp_win_left_offset")?;
        let rr = r.read_ue("def_disp_win_right_offset")?;
        let t = r.read_ue("def_disp_win_top_offset")?;
        let b = r.read_ue("def_disp_win_bottom_offset")?;
        colour.default_display_offsets = Some((l, rr, t, b));
    } else {
        colour.default_display_offsets = None;
    }

    // vui_timing_info_present_flag  u(1)
    let timing_present = r.read_flag("vui_timing_info_present_flag")?;
    let mut timing = HevcWalkTiming::default();
    if timing_present {
        let num_units = r.read_bits(u32::BITS as usize, "vui_num_units_in_tick")? as u32;
        let ts = r.read_bits(u32::BITS as usize, "vui_time_scale")? as u32;

        // vui_poc_proportional_to_timing_flag  u(1) — parsed past, not used for
        // frame rate (private/specs-verified/mpeg/transmux/codec/vui-timing-frame-rate.md §2.7).
        let poc_prop = r.read_flag("vui_poc_proportional_to_timing_flag")?;
        if poc_prop {
            let _ = r.read_ue("vui_num_ticks_poc_diff_one_minus1")?;
        }

        // vui_hrd_parameters_present_flag  u(1)
        let hrd_present = r.read_flag("vui_hrd_parameters_present_flag")?;
        let hrd_fixed = if hrd_present {
            parse_hevc_hrd(r, sps_max_sub_layers_minus1)?
        } else {
            None
        };

        // HEVC: the clock tick rate is the convention-tier frame rate only; the
        // normative tier comes from the HRD fixed_pic_rate path. Keep the legacy
        // f32 as the convention value.
        let fps = if num_units > 0 {
            Some(ts as f32 / num_units as f32)
        } else {
            None
        };

        timing = HevcWalkTiming {
            num_units_in_tick: Some(num_units),
            time_scale: Some(ts),
            fps,
            hrd_fixed_pic_rate: hrd_fixed,
        };
    }
    Ok((timing, read_hevc_vui_restriction(r).is_ok()))
}

/// `bitstream_restriction_flag` and its fields (ITU-T H.265 §E.2.1), read only
/// to reach what follows the VUI.
#[cfg(feature = "hevc")]
fn read_hevc_vui_restriction(r: &mut BitReader) -> Result<()> {
    if r.read_flag("bitstream_restriction_flag")? {
        r.read_flag("tiles_fixed_structure_flag")?;
        r.read_flag("motion_vectors_over_pic_boundaries_flag")?;
        r.read_flag("restricted_ref_pic_lists_flag")?;
        r.read_ue("min_spatial_segmentation_idc")?;
        r.read_ue("max_bytes_per_pic_denom")?;
        r.read_ue("max_bits_per_min_cu_denom")?;
        r.read_ue("log2_max_mv_length_horizontal")?;
        r.read_ue("log2_max_mv_length_vertical")?;
    }
    Ok(())
}

/// `sps_extension_present_flag` and the four extension flags (ITU-T H.265
/// §7.3.2.2.1): records whether a multilayer, 3D or screen-content extension
/// follows, which change the slice header, and that the walk got here.
#[cfg(feature = "hevc")]
fn read_hevc_sps_extension_flags(r: &mut BitReader, slice: &mut HevcSliceFacts) {
    let Ok(present) = r.read_flag("sps_extension_present_flag") else {
        return;
    };
    if present {
        let (Ok(_range), Ok(multilayer), Ok(three_d), Ok(scc)) = (
            r.read_flag("sps_range_extension_flag"),
            r.read_flag("sps_multilayer_extension_flag"),
            r.read_flag("sps_3d_extension_flag"),
            r.read_flag("sps_scc_extension_flag"),
        ) else {
            return;
        };
        slice.unsupported_extension = multilayer || three_d || scc;
    }
    slice.walk_complete = true;
}

// ---------------------------------------------------------------------------
// profile_tier_level decode (H.265 §7.3.3)
// ---------------------------------------------------------------------------

/// Walk `profile_tier_level()` (ITU-T H.265 §7.3.3) and return
/// `(general_profile_space, general_tier_flag, general_profile_idc,
/// general_profile_compatibility_flags, general_constraint_indicator_flags,
/// general_level_idc)`.
#[cfg(feature = "hevc")]
pub fn decode_ptl(
    r: &mut BitReader,
    profile_present_flag: bool,
    max_sub_layers_minus1: u8,
) -> Result<(u8, bool, u8, u32, u64, u8)> {
    let (general_profile_space, general_tier_flag, general_profile_idc) = if profile_present_flag {
        (
            r.read_bits(U2_BITS, "general_profile_space")? as u8,
            r.read_flag("general_tier_flag")?,
            r.read_bits(U5_BITS, "general_profile_idc")? as u8,
        )
    } else {
        (0, false, 0)
    };

    let general_profile_compatibility_flags =
        r.read_bits(u32::BITS as usize, "general_profile_compatibility_flags")? as u32;

    let general_constraint_indicator_flags =
        r.read_bits(U48_BITS, "general_constraint_indicator_flags")?;

    let general_level_idc = r.read_bits(u8::BITS as usize, "general_level_idc")? as u8;

    let mut sub_layer_profile_present_flag = [false; HEVC_MAX_SUB_LAYERS - 1];
    let mut sub_layer_level_present_flag = [false; HEVC_MAX_SUB_LAYERS - 1];
    for i in 0..max_sub_layers_minus1 {
        sub_layer_profile_present_flag[i as usize] =
            r.read_flag("sub_layer_profile_present_flag[i]")?;
        sub_layer_level_present_flag[i as usize] =
            r.read_flag("sub_layer_level_present_flag[i]")?;
    }

    if max_sub_layers_minus1 > 0 {
        for _i in max_sub_layers_minus1..HEVC_MAX_SUB_LAYERS as u8 {
            let _ = r.read_bits(U2_BITS, "reserved_zero_2bits")?;
        }
    }

    for i in 0..max_sub_layers_minus1 {
        if sub_layer_profile_present_flag[i as usize] {
            let _ = r.read_bits(U2_BITS, "sub_layer_profile_space")?;
            let _ = r.read_flag("sub_layer_tier_flag")?;
            let _ = r.read_bits(U5_BITS, "sub_layer_profile_idc")?;
            let _ = r.read_bits(u32::BITS as usize, "sub_layer_profile_compatibility_flags")?;
            let _ = r.read_bits(U48_BITS, "sub_layer_constraint_indicator_flags")?;
        }
        if sub_layer_level_present_flag[i as usize] {
            let _ = r.read_bits(u8::BITS as usize, "sub_layer_level_idc")?;
        }
    }

    Ok((
        general_profile_space,
        general_tier_flag,
        general_profile_idc,
        general_profile_compatibility_flags,
        general_constraint_indicator_flags,
        general_level_idc,
    ))
}

#[cfg(test)]
mod tests;
