use super::*;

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
    pub(crate) general_profile_space: u8,
    pub(crate) general_tier_flag: bool,
    pub(crate) general_profile_idc: u8,
    pub(crate) general_profile_compatibility_flags: u32,
    pub(crate) general_constraint_indicator_flags: u64,
    pub(crate) general_level_idc: u8,
    pub(crate) chroma_format_idc: u8,
    pub(crate) bit_depth_luma: u8,
    pub(crate) bit_depth_chroma: u8,
    pub(crate) width: u32,
    pub(crate) height: u32,
    pub(crate) num_units_in_tick: Option<u32>,
    pub(crate) time_scale: Option<u32>,
    pub(crate) fps: Option<f32>,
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
pub(super) fn build_hevc_sps_info(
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
    pub(crate) num_units_in_tick: u32,
    pub(crate) time_scale: u32,
    pub(crate) field_seq: bool,
    pub(crate) frame_field_info_present: bool,
    pub(crate) hrd_fixed_pic_rate: Option<u32>,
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
    pub(crate) field_seq: bool,
    pub(crate) frame_field_info_present: bool,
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
    pub(crate) num_units_in_tick: u32,
    pub(crate) time_scale: u32,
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
    pub(crate) sub_layers: u8,
    pub(crate) max_num_reorder_pics: [u32; HEVC_MAX_SUB_LAYERS],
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
pub(super) fn read_hevc_sub_layer_ordering(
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
pub(super) const HEVC_MIN_CB_LOG2_OFFSET: u64 = 3;
/// Largest `num_long_term_ref_pics_sps` (H.265 §7.4.3.2).
#[cfg(feature = "hevc")]
pub(super) const NUM_LONG_TERM_REF_PICS_SPS_MAX: u64 = 32;
/// Largest `CtbLog2SizeY` this reader accepts (H.265 §7.4.3.2: `CtbLog2SizeY` is
/// 4..=6 for every profile).
#[cfg(feature = "hevc")]
pub(super) const HEVC_CTB_LOG2_SIZE_MAX: u64 = 6;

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
pub(super) struct HevcSliceFacts {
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
    pub(crate) sps_id: u64,
    pub(crate) chroma_array_type: u8,
    pub(crate) separate_colour_plane: bool,
    pub(crate) pic_size_in_ctbs: u64,
    pub(crate) log2_max_poc_lsb: u8,
    pub(crate) sample_adaptive_offset: bool,
    pub(crate) st_sets: Vec<HevcStRps>,
    pub(crate) long_term_present: bool,
    pub(crate) long_term_used: Vec<bool>,
    pub(crate) temporal_mvp: bool,
    pub(crate) unsupported: Option<&'static str>,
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
pub(super) const PTL_PROGRESSIVE_SOURCE_BIT: u64 = 1 << 47;
/// `general_interlaced_source_flag` — bit 46 (H.265 §7.3.3).
#[cfg(feature = "hevc")]
pub(super) const PTL_INTERLACED_SOURCE_BIT: u64 = 1 << 46;

#[cfg(feature = "hevc")]
pub(super) type HevcSpsParts = (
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
pub(super) type HevcPtl = (u8, bool, u8, u32, u64, u8);

/// `sps_video_parameter_set_id` through `sps_seq_parameter_set_id` of an H.265
/// SPS: the profile/tier/level and the id.
#[cfg(feature = "hevc")]
pub(super) fn read_hevc_sps_head(r: &mut BitReader) -> Result<(HevcPtl, u64, u8)> {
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
pub(super) fn decode_hevc_sps_inner(sps_bytes: &[u8]) -> Result<HevcSpsParts> {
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
pub(super) fn parse_hevc_hrd(r: &mut BitReader, max_sub_layers_minus1: u8) -> Result<Option<u32>> {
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
pub(super) fn parse_hevc_sub_layer_hrd(
    r: &mut BitReader,
    cpb_cnt: u64,
    sub_pic: bool,
) -> Result<()> {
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
pub(super) fn parse_hevc_sps_to_vui_timing(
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
pub(super) struct HevcVuiColour {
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
pub(super) struct HevcWalkTiming {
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
pub(super) const HEVC_MAX_RPS_PICS: u64 = 16;

#[cfg(feature = "hevc")]
pub(super) fn parse_hevc_sps_to_vui_timing_inner(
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
pub(super) fn read_hevc_vui(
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
pub(super) fn read_hevc_vui_restriction(r: &mut BitReader) -> Result<()> {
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
pub(super) fn read_hevc_sps_extension_flags(r: &mut BitReader, slice: &mut HevcSliceFacts) {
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
