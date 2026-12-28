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
    pub(crate) time_offset_length: u8,
}

/// `time_offset_length` when no HRD `hrd_parameters()` states it (H.264
/// §E.2.2: inferred to be 24).
#[cfg(feature = "h264")]
pub(crate) const AVC_INFERRED_TIME_OFFSET_LENGTH: u8 = 24;

#[cfg(feature = "h264")]
impl AvcPicTimingLayout {
    /// Build from the `(cpb, dpb)` delay widths the SPS HRD states, or `None`
    /// when `CpbDpbDelaysPresentFlag` is 0, with `time_offset_length` at its
    /// inferred 24 bits (§E.2.2).
    pub fn new(delay_bits: Option<(u8, u8)>) -> Self {
        Self {
            delay_bits,
            time_offset_length: AVC_INFERRED_TIME_OFFSET_LENGTH,
        }
    }

    /// `(cpb_removal_delay bits, dpb_output_delay bits)` that precede
    /// `pic_struct` when `CpbDpbDelaysPresentFlag` is 1 (a NAL or VCL
    /// `hrd_parameters()` is present), else `None`.
    pub fn delay_bits(&self) -> Option<(u8, u8)> {
        self.delay_bits
    }

    /// `time_offset_length` in bits: the SPS HRD's own value, else the
    /// inferred 24 (§E.2.2). `0` states that `time_offset` is not present.
    pub fn time_offset_length(&self) -> u8 {
        self.time_offset_length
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

/// Decode the [`SpsDisplayFacts`] of an H.264 SPS NAL unit (1-byte NAL header
/// included).
#[cfg(feature = "h264")]
pub fn decode_avc_display_facts(sps_bytes: &[u8]) -> Result<SpsDisplayFacts> {
    decode_avc_sps_inner(sps_bytes).map(|(_, _, d, _, _)| d)
}

/// The `seq_parameter_set_id` of an H.264 SPS NAL unit (1-byte NAL header
/// included), `None` when the NAL unit ends before it.
#[cfg(feature = "h264")]
pub(crate) fn peek_avc_sps_id(sps_bytes: &[u8]) -> Option<u8> {
    let mut r = BitReader::with_unescape(sps_bytes.get(AVC_SPS_HEADER_LEN..)?, "H.264 SPS").ok()?;
    u8::try_from(r.read_ue("seq_parameter_set_id").ok()?).ok()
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
    // The SPS is read by [`crate::avc_params::AvcSequenceParameterSet`], the
    // same model the writer serializes; the facts below are derived from it.
    let model = crate::avc_params::AvcSequenceParameterSet::parse_tolerant(sps_bytes)?;
    let profile_idc = model.profile_idc;
    let constraint_flags = model.constraint_flags;
    let level_idc = model.level_idc;

    // §7.4.2.1: the facts decoder keeps its bounds on the fields it exposes.
    let chroma_format_idc = ue_to_u8(
        u64::from(model.chroma_format_idc),
        u64::from(CHROMA_FORMAT_IDC_MAX),
        "chroma_format_idc",
    )?;
    let bit_depth_luma = ue_bit_depth(
        u64::from(model.bit_depth_luma_minus8),
        H264_BIT_DEPTH_MINUS8_MAX,
        "bit_depth_luma_minus8",
    )?;
    let bit_depth_chroma = ue_bit_depth(
        u64::from(model.bit_depth_chroma_minus8),
        H264_BIT_DEPTH_MINUS8_MAX,
        "bit_depth_chroma_minus8",
    )?;
    if model.num_ref_frames_in_pic_order_cnt_cycle > u64::from(u8::MAX) as u32 {
        return Err(Error::InvalidValue(InvalidValue::new(
            "num_ref_frames_in_pic_order_cnt_cycle",
            u64::from(model.num_ref_frames_in_pic_order_cnt_cycle),
            "out of range 0..=255 (H.264 §7.4.2.1)",
        )));
    }
    let separate_colour_plane = model.separate_colour_plane_flag;

    // log2_max_frame_num_minus4 is 0..=12 (clamped, not rejected).
    let log2_max_frame_num_minus4 =
        u64::from(model.log2_max_frame_num_minus4).min(LOG2_MAX_FRAME_NUM_MINUS4_MAX) as u8;
    let log2_max_frame_num = log2_max_frame_num_minus4 + LOG2_MAX_FRAME_NUM_MINUS4_OFFSET;
    let pic_order_cnt_type = model.pic_order_cnt_type as u64;
    let log2_max_poc_lsb = if pic_order_cnt_type == 0 {
        u64::from(model.log2_max_pic_order_cnt_lsb_minus4).min(LOG2_MAX_POC_LSB_MINUS4_MAX) as u8
            + LOG2_MAX_POC_LSB_MINUS4_OFFSET as u8
    } else {
        0
    };
    let delta_pic_order_always_zero = model.delta_pic_order_always_zero_flag;
    let frame_mbs_only = model.frame_mbs_only_flag;
    let pic_width_in_mbs = u64::from(model.pic_width_in_mbs_minus1) + 1;
    let pic_height_in_map_units = u64::from(model.pic_height_in_map_units_minus1) + 1;
    let frame_height_in_mbs =
        (FRAME_MBS_ONLY_FACTOR - u64::from(frame_mbs_only)) * pic_height_in_map_units;
    let chroma_array_type = if separate_colour_plane {
        0
    } else {
        chroma_format_idc
    };
    let (crop_unit_x, crop_unit_y) = if chroma_array_type == 0 {
        (1u64, FRAME_MBS_ONLY_FACTOR - u64::from(frame_mbs_only))
    } else {
        (
            u64::from(sub_width_c(chroma_format_idc)),
            u64::from(sub_height_c(chroma_format_idc))
                * (FRAME_MBS_ONLY_FACTOR - u64::from(frame_mbs_only)),
        )
    };
    let coded_width = pic_width_in_mbs * AVC_MB_SIZE;
    let coded_height = frame_height_in_mbs * AVC_MB_SIZE;
    let (crop_left, crop_right, crop_top, crop_bottom) = if model.frame_cropping_flag {
        (
            u64::from(model.frame_crop_left_offset),
            u64::from(model.frame_crop_right_offset),
            u64::from(model.frame_crop_top_offset),
            u64::from(model.frame_crop_bottom_offset),
        )
    } else {
        (0, 0, 0, 0)
    };
    let total_h = crop_unit_x.saturating_mul(crop_left.saturating_add(crop_right));
    let total_v = crop_unit_y.saturating_mul(crop_top.saturating_add(crop_bottom));
    let output_rect = crop_rect(
        (coded_width, coded_height),
        (crop_unit_x, crop_unit_y),
        (crop_left, crop_right, crop_top, crop_bottom),
    )
    .unwrap_or_else(|| {
        PictureRect::new(
            0,
            0,
            u32::try_from(coded_width).unwrap_or(u32::MAX),
            u32::try_from(coded_height).unwrap_or(u32::MAX),
        )
    });

    let vui = model.vui.as_ref().map(avc_vui_facts);
    let (num_units_in_tick, time_scale, fps) =
        vui.as_ref().map_or((None, None, None), |v| v.timing);
    let avc_vui_timing = match (num_units_in_tick, time_scale) {
        (Some(n), Some(ts)) => Some(AvcVuiTiming {
            num_units_in_tick: n,
            time_scale: ts,
            fixed_frame_rate: vui.as_ref().is_some_and(|v| v.fixed_frame_rate),
        }),
        _ => None,
    };
    let aspect_ratio = vui.as_ref().and_then(|v| v.aspect_ratio);
    let overscan_appropriate = vui.as_ref().and_then(|v| v.overscan_appropriate);
    let video_signal = vui.as_ref().and_then(|v| v.video_signal);
    let hrd = vui.as_ref().and_then(|v| v.hrd.clone());
    let pic_timing = vui.as_ref().and_then(|v| v.pic_timing);
    let restriction = vui.as_ref().and_then(|v| v.restriction);

    let clamp_u32 = |v: u64| u32::try_from(v).unwrap_or(u32::MAX);
    let display = SpsDisplayFacts {
        coded_width: clamp_u32(coded_width),
        coded_height: clamp_u32(coded_height),
        output_rect,
        default_display_rect: None,
        aspect_ratio,
        overscan_appropriate,
        video_signal,
        hrd,
    };
    let width = coded_width.saturating_sub(total_h) as u32;
    let height = coded_height.saturating_sub(total_v) as u32;
    let sps_id = model.seq_parameter_set_id.min(u32::from(u8::MAX)) as u8;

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
            width,
            height,
            (num_units_in_tick, time_scale, fps),
        ),
        AvcSliceSps {
            sps_id,
            separate_colour_plane,
            log2_max_frame_num,
            pic_order_cnt_type: pic_order_cnt_type.min(u64::from(u8::MAX)) as u8,
            log2_max_poc_lsb,
            delta_pic_order_always_zero,
            frame_mbs_only,
            mb_adaptive_frame_field: model.mb_adaptive_frame_field_flag,
            chroma_array_type,
            pic_size_in_map_units: pic_width_in_mbs.saturating_mul(pic_height_in_map_units),
            pic_timing,
        },
        display,
        avc_vui_timing,
        AvcReorderDepth {
            profile_idc,
            constraint_flags,
            max_num_reorder_frames: restriction.map(|(reorder, _)| reorder),
            max_dec_frame_buffering: restriction.map(|(_, buffering)| buffering),
        },
    ))
}

/// The facts of the model's VUI (ITU-T H.264 §E.1.1).
#[cfg(feature = "h264")]
fn avc_vui_facts(vui: &crate::avc_params::AvcVui) -> AvcVuiFacts {
    let aspect_ratio = vui.aspect_ratio_info_present_flag.then(|| {
        let extended =
            (vui.aspect_ratio_idc == EXTENDED_SAR_IDC).then_some((vui.sar_width, vui.sar_height));
        AspectRatioIdc::from_wire(vui.aspect_ratio_idc, extended)
    });
    let overscan_appropriate = vui
        .overscan_info_present_flag
        .then_some(vui.overscan_appropriate_flag);
    let video_signal = vui.video_signal_type_present_flag.then(|| {
        let video_format =
            VideoFormat::from_wire(vui.video_format).unwrap_or(VideoFormat::Unspecified);
        let colour = vui.colour_description_present_flag.then(|| {
            ColourDescription::from_wire(
                vui.colour_primaries,
                vui.transfer_characteristics,
                vui.matrix_coefficients,
            )
        });
        VideoSignalType::new(video_format, vui.video_full_range_flag, colour)
    });
    let timing = if vui.timing_info_present_flag {
        let fps = if vui.num_units_in_tick > 0 {
            Some(vui.time_scale as f32 / (AVC_TICKS_PER_FRAME * vui.num_units_in_tick as f32))
        } else {
            None
        };
        (Some(vui.num_units_in_tick), Some(vui.time_scale), fps)
    } else {
        (None, None, None)
    };
    let timing_fixed = vui.timing_info_present_flag && vui.fixed_frame_rate_flag;
    let hrd_full = |hrd: &crate::avc_params::AvcHrd| -> ((u8, u8, u8), Vec<CpbSpec>) {
        let cpbs = hrd
            .entries
            .iter()
            .filter_map(|e| {
                CpbSpec::from_syntax(
                    u64::from(e.bit_rate_value_minus1),
                    u64::from(hrd.bit_rate_scale),
                    u64::from(e.cpb_size_value_minus1),
                    u64::from(hrd.cpb_size_scale),
                    e.cbr_flag,
                )
            })
            .collect();
        (
            (
                hrd.cpb_removal_delay_length_minus1 + 1,
                hrd.dpb_output_delay_length_minus1 + 1,
                hrd.time_offset_length,
            ),
            cpbs,
        )
    };
    let nal_full = vui.nal_hrd_parameters.as_ref().map(hrd_full);
    let vcl_full = vui.vcl_hrd_parameters.as_ref().map(hrd_full);
    let nal_delays = nal_full.as_ref().map(|(d, _)| *d);
    let vcl_delays = vcl_full.as_ref().map(|(d, _)| *d);
    let hrd = if nal_full.is_some() || vcl_full.is_some() {
        Some(crate::hrd::HrdParameters {
            nal: nal_full.map(|(_, c)| c),
            vcl: vcl_full.map(|(_, c)| c),
        })
    } else {
        None
    };
    let pic_timing = if vui.pic_struct_present_flag {
        match (nal_delays, vcl_delays) {
            (Some(a), Some(b)) if a != b => None,
            (Some(a), _) | (None, Some(a)) => Some(AvcPicTimingLayout {
                delay_bits: Some((a.0, a.1)),
                time_offset_length: a.2,
            }),
            (None, None) => Some(AvcPicTimingLayout {
                delay_bits: None,
                time_offset_length: AVC_INFERRED_TIME_OFFSET_LENGTH,
            }),
        }
    } else {
        None
    };
    let restriction = vui
        .bitstream_restriction_flag
        .then_some((vui.max_num_reorder_frames, vui.max_dec_frame_buffering));
    AvcVuiFacts {
        aspect_ratio,
        overscan_appropriate,
        video_signal,
        timing,
        fixed_frame_rate: timing_fixed,
        pic_timing,
        restriction,
        hrd,
    }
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
    hrd: Option<crate::hrd::HrdParameters>,
}
