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
#[cfg(any(feature = "h264", feature = "hevc"))]
use alloc::vec::Vec;
#[cfg(any(feature = "h264", feature = "hevc", feature = "vvc"))]
use broadcast_core::error::InvalidValue;
#[cfg(any(feature = "h264", feature = "hevc", feature = "vvc"))]
use broadcast_core::len::need_in;

#[cfg(feature = "vvc")]
mod vvc;
#[cfg(feature = "vvc")]
pub use vvc::*;

#[cfg(feature = "h264")]
mod avc;
#[cfg(feature = "hevc")]
mod hevc;

#[cfg(feature = "h264")]
pub use avc::*;
#[cfg(feature = "hevc")]
pub use hevc::*;

#[cfg(any(feature = "h264", feature = "hevc"))]
use crate::hrd::{CpbSpec, HrdParameters};

/// The display-relevant facts of an SPS that [`AvcSpsInfo`]/[`HevcSpsInfo`]
/// carry only in part: the coded size before cropping, the output rectangle,
/// the H.265 default display window and the VUI aspect ratio, overscan and
/// video signal type. A consumer builds its presentation type from these.
#[cfg(any(feature = "h264", feature = "hevc"))]
#[non_exhaustive]
pub struct SpsDisplayFacts {
    pub(crate) coded_width: u32,
    pub(crate) coded_height: u32,
    pub(crate) output_rect: PictureRect,
    pub(crate) default_display_rect: Option<PictureRect>,
    pub(crate) aspect_ratio: Option<AspectRatioIdc>,
    pub(crate) overscan_appropriate: Option<bool>,
    pub(crate) video_signal: Option<VideoSignalType>,
    pub(crate) hrd: Option<HrdParameters>,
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

    /// The CPB bit rate and size the VUI `hrd_parameters()` states (H.264
    /// §E.2.2, H.265 §E.3.2), `None` when the VUI carries no HRD or ends
    /// before it is complete.
    pub fn hrd(&self) -> Option<&HrdParameters> {
        self.hrd.as_ref()
    }
}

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

/// Largest `cpb_cnt_minus1` (H.264 §E.2.2 and H.265 §7.4.8: 0..=31).
#[cfg(any(feature = "h264", feature = "hevc"))]
const HRD_MAX_CPB_CNT_MINUS1: u64 = 31;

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

#[cfg(any(feature = "h264", feature = "hevc"))]
fn crop_rect(
    coded: (u64, u64),
    units: (u64, u64),
    offsets: (u64, u64, u64, u64),
) -> Option<PictureRect> {
    let (coded_width, coded_height) = coded;
    let (unit_x, unit_y) = units;
    let (left, right, top, bottom) = offsets;
    let total_h = unit_x.saturating_mul(left.saturating_add(right));
    let total_v = unit_y.saturating_mul(top.saturating_add(bottom));
    (total_h <= coded_width && total_v <= coded_height).then(|| {
        PictureRect::new(
            u32::try_from(unit_x * left).unwrap_or(0),
            u32::try_from(unit_y * top).unwrap_or(0),
            u32::try_from(coded_width - total_h).unwrap_or(0),
            u32::try_from(coded_height - total_v).unwrap_or(0),
        )
    })
}

/// Read the aspect-ratio, overscan and video-signal prefix of `vui_parameters()`
/// (H.264 §E.1.1 / H.265 §E.2.1); each fact is stored as soon as it is read.
#[cfg(any(feature = "h264", feature = "hevc"))]
pub(super) fn read_vui_picture(
    r: &mut BitReader,
    aspect_ratio: &mut Option<AspectRatioIdc>,
    overscan: &mut Option<bool>,
    video_signal: &mut Option<VideoSignalType>,
) -> Result<()> {
    if r.read_flag("aspect_ratio_info_present_flag")? {
        *aspect_ratio = Some(read_aspect_ratio(r)?);
    }
    if r.read_flag("overscan_info_present_flag")? {
        *overscan = Some(r.read_flag("overscan_appropriate_flag")?);
    }
    if r.read_flag("video_signal_type_present_flag")? {
        *video_signal = Some(read_video_signal_type(r)?);
    }
    let cli_present = r.read_flag("chroma_loc_info_present_flag")?;
    if cli_present {
        let _ = r.read_ue("chroma_sample_loc_type_top_field")?;
        let _ = r.read_ue("chroma_sample_loc_type_bottom_field")?;
    }
    Ok(())
}

/// Read `aspect_ratio_idc` and, for Extended_SAR, `sar_width`/`sar_height`
/// (H.264 §E.1.1 / H.265 §E.2.1; identical syntax in both). Truncation
/// mid-field is an `Err`, so the caller never records a half-read value.
#[cfg(any(feature = "h264", feature = "hevc"))]
pub(super) fn read_aspect_ratio(r: &mut BitReader) -> Result<AspectRatioIdc> {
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
pub(super) const ASPECT_RATIO_IDC_BITS: usize = 8;
/// Width of `sar_width` / `sar_height`, `u(16)`.
#[cfg(any(feature = "h264", feature = "hevc"))]
pub(super) const SAR_DIMENSION_BITS: usize = 16;
/// Width of `video_format`, `u(3)` (H.264 §E.1.1, H.265 §E.2.1).
#[cfg(any(feature = "h264", feature = "hevc"))]
pub(super) const VIDEO_FORMAT_BITS: usize = 3;
/// Width of `colour_primaries` / `transfer_characteristics` /
/// `matrix_coefficients`, `u(8)` (H.264 §E.1.1, H.265 §E.2.1).
#[cfg(any(feature = "h264", feature = "hevc"))]
pub(super) const COLOUR_CODE_BITS: usize = 8;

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
pub(super) fn read_video_signal_type(r: &mut BitReader) -> Result<VideoSignalType> {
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

/// Computed SubWidthC / SubHeightC from `chroma_format_idc`
/// (ITU-T H.264 Table 6-1).
#[cfg(any(feature = "h264", feature = "hevc"))]
fn sub_width_c(chroma_format_idc: u8) -> u32 {
    match chroma_format_idc {
        0 => 1,
        1 => 2,
        2 => 2,
        _ => 1,
    }
}

#[cfg(any(feature = "h264", feature = "hevc"))]
fn sub_height_c(chroma_format_idc: u8) -> u32 {
    match chroma_format_idc {
        0 => 1,
        1 => 2,
        2 => 1,
        _ => 1,
    }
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
