use super::*;

// ---------------------------------------------------------------------------
// AvcSpsInfo
// ---------------------------------------------------------------------------

/// `fps` field note retained for compatibility; see `decode_avc_vui_timing`.
#[cfg(feature = "h264")]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct AvcVuiTiming {
    pub(crate) num_units_in_tick: u32,
    pub(crate) time_scale: u32,
    pub(crate) fixed_frame_rate: bool,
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
    pub(crate) profile_idc: u8,
    pub(crate) constraint_flags: u8,
    pub(crate) level_idc: u8,
    pub(crate) chroma_format_idc: u8,
    pub(crate) separate_colour_plane: bool,
    pub(crate) bit_depth_luma: u8,
    pub(crate) bit_depth_chroma: u8,
    pub(crate) frame_mbs_only: bool,
    pub(crate) width: u32,
    pub(crate) height: u32,
    pub(crate) num_units_in_tick: Option<u32>,
    pub(crate) time_scale: Option<u32>,
    pub(crate) fps: Option<f32>,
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
pub(super) fn build_avc_sps_info(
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
    pub(crate) sps_id: u8,
    pub(crate) separate_colour_plane: bool,
    pub(crate) log2_max_frame_num: u8,
    pub(crate) pic_order_cnt_type: u8,
    pub(crate) log2_max_poc_lsb: u8,
    pub(crate) delta_pic_order_always_zero: bool,
    pub(crate) frame_mbs_only: bool,
    pub(crate) mb_adaptive_frame_field: bool,
    pub(crate) chroma_array_type: u8,
    pub(crate) pic_size_in_map_units: u64,
    pub(crate) pic_timing: Option<AvcPicTimingLayout>,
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
    pub(crate) delay_bits: Option<(u8, u8)>,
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
    pub(crate) profile_idc: u8,
    pub(crate) constraint_flags: u8,
    pub(crate) max_num_reorder_frames: Option<u32>,
    pub(crate) max_dec_frame_buffering: Option<u32>,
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
pub(super) const PROFILE_BASELINE: u8 = 66;
/// `profile_idc` values whose `constraint_set3_flag` marks an intra-only
/// profile and infers `max_num_reorder_frames` 0 (ITU-T H.264 §E.2.1).
#[cfg(feature = "h264")]
pub(super) const INTRA_PROFILES: [u8; 6] = [44, 86, 100, 110, 122, 244];
/// `constraint_set3_flag` within the constraint-flags byte (MSB-first
/// `constraint_set0_flag`, ITU-T H.264 §7.3.2.1.1).
#[cfg(feature = "h264")]
pub(super) const CONSTRAINT_SET3_MASK: u8 = 0x10;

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
    pub(crate) coded_width: u32,
    pub(crate) coded_height: u32,
    pub(crate) output_rect: PictureRect,
    pub(crate) default_display_rect: Option<PictureRect>,
    pub(crate) aspect_ratio: Option<AspectRatioIdc>,
    pub(crate) overscan_appropriate: Option<bool>,
    pub(crate) video_signal: Option<VideoSignalType>,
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
pub(super) fn decode_avc_sps_inner(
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
pub(super) const AVC_MB_SIZE: u64 = 16;

/// What the H.264 VUI walk yields (§E.1.1).
#[cfg(feature = "h264")]
#[derive(Default)]
pub(super) struct AvcVuiFacts {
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
pub(super) fn parse_avc_vui(r: &mut BitReader) -> AvcVuiFacts {
    let mut facts = AvcVuiFacts::default();
    let _ = parse_avc_vui_inner(r, &mut facts);
    facts
}

/// Bits of `cpb_removal_delay_length_minus1` / `dpb_output_delay_length_minus1`
/// (H.264 §E.1.2, `u(5)`), and of the other `u(5)` HRD fields.
#[cfg(feature = "h264")]
pub(super) const HRD_LENGTH_FIELD_BITS: usize = 5;
/// Largest `cpb_cnt_minus1` (H.264 §E.2.2 and H.265 §7.4.8: 0..=31).
#[cfg(any(feature = "h264", feature = "hevc"))]
pub(super) const HRD_MAX_CPB_CNT_MINUS1: u64 = 31;

/// Walk one H.264 `hrd_parameters()` (§E.1.2); returns
/// `(cpb_removal_delay_length, dpb_output_delay_length)` in bits.
#[cfg(feature = "h264")]
pub(super) fn parse_avc_hrd(r: &mut BitReader) -> Result<(u8, u8)> {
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

#[cfg(feature = "h264")]
pub(super) fn parse_avc_vui_inner(r: &mut BitReader, facts: &mut AvcVuiFacts) -> Result<()> {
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
