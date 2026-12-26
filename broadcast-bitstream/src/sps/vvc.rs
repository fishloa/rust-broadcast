use super::*;

// ---------------------------------------------------------------------------
// VvcPtl / VvcColourDescription / VvcSpsInfo — H.266 SPS decode
// ---------------------------------------------------------------------------

/// One `profile_tier_level()` record as carried by an H.266 parameter set —
/// ITU-T H.266 §7.3.3.1 with `general_constraints_info()` per §7.3.3.2.
#[cfg(feature = "vvc")]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VvcPtl {
    general_profile_idc: u8,
    general_tier_flag: bool,
    general_level_idc: u8,
    ptl_frame_only_constraint_flag: bool,
    ptl_multilayer_enabled_flag: bool,
    general_constraint_info: alloc::vec::Vec<u8>,
    ptl_sublayer_level_present_flag: alloc::vec::Vec<bool>,
    sublayer_level_idc: alloc::vec::Vec<u8>,
    general_sub_profile_idc: alloc::vec::Vec<u32>,
}

#[cfg(feature = "vvc")]
impl VvcPtl {
    /// `general_profile_idc` (7 bits).
    pub fn general_profile_idc(&self) -> u8 {
        self.general_profile_idc
    }

    /// `general_tier_flag` (1 bit).
    pub fn general_tier_flag(&self) -> bool {
        self.general_tier_flag
    }

    /// `general_level_idc` (8 bits).
    pub fn general_level_idc(&self) -> u8 {
        self.general_level_idc
    }

    /// `ptl_frame_only_constraint_flag` (1 bit).
    pub fn ptl_frame_only_constraint_flag(&self) -> bool {
        self.ptl_frame_only_constraint_flag
    }

    /// `ptl_multilayer_enabled_flag` (1 bit).
    pub fn ptl_multilayer_enabled_flag(&self) -> bool {
        self.ptl_multilayer_enabled_flag
    }

    /// `general_constraints_info()` as the RBSP carried it: the leading
    /// `gci_present_flag` bit and, when set, the 79 constraint flags, the
    /// 8-bit `gci_num_additional_bits`, the six extra flags (when the count
    /// exceeds 5), the reserved bits and the alignment zero bits to the next
    /// byte (§7.3.3.2). Empty when `gci_present_flag` was 0.
    pub fn general_constraint_info(&self) -> &[u8] {
        &self.general_constraint_info
    }

    /// `ptl_sublayer_level_present_flag[i]` for `i = MaxNumSubLayersMinus1-1 ..
    /// 0`, in syntax read order (highest sub-layer first).
    pub fn ptl_sublayer_level_present_flag(&self) -> &[bool] {
        &self.ptl_sublayer_level_present_flag
    }

    /// `sublayer_level_idc[i]` for each present sub-layer, in the order of
    /// [`ptl_sublayer_level_present_flag`](Self::ptl_sublayer_level_present_flag).
    pub fn sublayer_level_idc(&self) -> &[u8] {
        &self.sublayer_level_idc
    }

    /// `general_sub_profile_idc[j]`, `ptl_num_sub_profiles` of them.
    pub fn general_sub_profile_idc(&self) -> &[u32] {
        &self.general_sub_profile_idc
    }
}

/// The colour description of a VVC SPS VUI payload (H.273 wire codes), from
/// the `vui_colour_description_present_flag == 1` block of H.274's
/// `vui_parameters()`, carried by H.266 §7.3.2.21 `vui_payload()`.
#[cfg(feature = "vvc")]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VvcColourDescription {
    colour_primaries: u8,
    transfer_characteristics: u8,
    matrix_coeffs: u8,
    full_range: bool,
}

#[cfg(feature = "vvc")]
impl VvcColourDescription {
    /// Build from the three H.273 wire values (`colour_primaries`,
    /// `transfer_characteristics`, `matrix_coeffs`), keeping every code point
    /// losslessly.
    pub fn from_wire(
        colour_primaries: u8,
        transfer_characteristics: u8,
        matrix_coeffs: u8,
    ) -> Self {
        Self {
            colour_primaries,
            transfer_characteristics,
            matrix_coeffs,
            full_range: false,
        }
    }

    /// The same description with `vui_full_range_flag` set to `full_range`.
    #[must_use]
    pub fn with_full_range(mut self, full_range: bool) -> Self {
        self.full_range = full_range;
        self
    }

    /// `vui_full_range_flag`: the black level and range of the luma and chroma
    /// signals are those of full range rather than narrow range. Read next to
    /// the colour description; absent that block the flag is inferred 0
    /// (H.266 §7.4.3.2 inference list).
    pub fn full_range(&self) -> bool {
        self.full_range
    }

    /// `vui_colour_primaries` wire value (H.273 Table 2).
    pub fn colour_primaries(&self) -> u8 {
        self.colour_primaries
    }

    /// `vui_transfer_characteristics` wire value (H.273 Table 3).
    pub fn transfer_characteristics(&self) -> u8 {
        self.transfer_characteristics
    }

    /// `vui_matrix_coeffs` wire value (H.273 Table 4).
    pub fn matrix_coeffs(&self) -> u8 {
        self.matrix_coeffs
    }
}

/// `vui_aspect_ratio_idc` and, for the extended value, `vui_sar_width` and
/// `vui_sar_height` of the VUI payload, as signalled. The table that gives the
/// other `idc` values a ratio belongs to H.274, which is not held; the value is
/// kept as the wire code and never interpreted here.
#[cfg(feature = "vvc")]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct VvcAspectRatio {
    idc: u8,
    extended_sar: Option<(u16, u16)>,
}

#[cfg(feature = "vvc")]
impl VvcAspectRatio {
    /// `vui_aspect_ratio_idc`.
    pub fn idc(&self) -> u8 {
        self.idc
    }

    /// `(vui_sar_width, vui_sar_height)`, present when `idc` is 255.
    pub fn extended_sar(&self) -> Option<(u16, u16)> {
        self.extended_sar
    }
}

/// The clock of `general_timing_hrd_parameters()` and the picture interval of
/// the highest sub-layer in `ols_timing_hrd_parameters()` (H.266 §7.3.5.1,
/// §7.3.5.2, semantics §7.4.6.1, §7.4.6.2).
#[cfg(feature = "vvc")]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct VvcTiming {
    num_units_in_tick: u32,
    time_scale: u32,
    elemental_duration_in_tc: Option<u32>,
}

#[cfg(feature = "vvc")]
impl VvcTiming {
    /// `num_units_in_tick`.
    pub fn num_units_in_tick(&self) -> u32 {
        self.num_units_in_tick
    }

    /// `time_scale`: clock frequency in Hz.
    pub fn time_scale(&self) -> u32 {
        self.time_scale
    }

    /// `elemental_duration_in_tc_minus1 + 1` of the highest sub-layer, the
    /// distance in clock ticks between the HRD output times of consecutive
    /// pictures; `None` unless `fixed_pic_rate_within_cvs_flag` is 1 there.
    pub fn elemental_duration_in_tc(&self) -> Option<u32> {
        self.elemental_duration_in_tc
    }

    /// Pictures per second of the highest sub-layer as an exact fraction in
    /// lowest terms: `time_scale / (num_units_in_tick * elemental_duration)`
    /// (the clock tick is `num_units_in_tick / time_scale` seconds, §7.4.6.1).
    /// A picture is a field when `sps_field_seq_flag` is 1. `None` when the
    /// picture interval is not fixed or the fraction does not fit `u32`.
    pub fn picture_rate(&self) -> Option<(u32, u32)> {
        let duration =
            u64::from(self.num_units_in_tick) * u64::from(self.elemental_duration_in_tc?);
        let numerator = u64::from(self.time_scale);
        if numerator == 0 || duration == 0 {
            return None;
        }
        let divisor = gcd(numerator, duration);
        Some((
            u32::try_from(numerator / divisor).ok()?,
            u32::try_from(duration / divisor).ok()?,
        ))
    }
}

#[cfg(feature = "vvc")]
fn gcd(a: u64, b: u64) -> u64 {
    let (mut a, mut b) = (a, b);
    while b != 0 {
        (a, b) = (b, a % b);
    }
    a
}

/// Decoded fields from an H.266/VVC sequence parameter set (subset needed by
/// the transmux pipeline) — ITU-T H.266 §7.3.2.4 + §7.3.3.1.
#[cfg(feature = "vvc")]
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct VvcSpsInfo {
    pub(super) chroma_format_idc: u8,
    pub(super) general_profile_idc: u8,
    pub(super) general_tier_flag: bool,
    pub(super) general_level_idc: u8,
    pub(super) width: u32,
    pub(super) height: u32,
    display_width: u32,
    display_height: u32,
    max_sublayers_minus1: u8,
    pub(super) ptl_frame_only_constraint_flag: bool,
    pub(super) ptl_multilayer_enabled_flag: bool,
    bit_depth_minus8: Option<u8>,
    ptl: Option<VvcPtl>,
    field_seq_flag: Option<bool>,
    colour: Option<VvcColourDescription>,
    timing: Option<VvcTiming>,
    vui_aspect_ratio: Option<VvcAspectRatio>,
    vui_progressive_source_flag: Option<bool>,
    vui_interlaced_source_flag: Option<bool>,
    vui_non_packed_constraint_flag: Option<bool>,
}

#[cfg(feature = "vvc")]
impl VvcSpsInfo {
    /// The HRD clock and picture interval (H.266 §7.3.5.1, §7.3.5.2), present
    /// when `sps_timing_hrd_params_present_flag` is 1 and the HRD walk
    /// succeeded.
    pub fn timing(&self) -> Option<VvcTiming> {
        self.timing
    }

    /// The VUI payload's aspect ratio code, `None` when the SPS has no VUI
    /// payload or `vui_aspect_ratio_info_present_flag` is 0.
    pub fn vui_aspect_ratio(&self) -> Option<VvcAspectRatio> {
        self.vui_aspect_ratio
    }

    /// `sps_max_sublayers_minus1` (3 bits).
    pub fn max_sublayers_minus1(&self) -> u8 {
        self.max_sublayers_minus1
    }

    /// `ptl_frame_only_constraint_flag`; `false` when the SPS carries no PTL.
    pub fn ptl_frame_only_constraint_flag(&self) -> bool {
        self.ptl_frame_only_constraint_flag
    }

    /// `ptl_multilayer_enabled_flag`; `false` when the SPS carries no PTL.
    pub fn ptl_multilayer_enabled_flag(&self) -> bool {
        self.ptl_multilayer_enabled_flag
    }

    /// `sps_bitdepth_minus8`, or `None` when the SPS carries subpicture
    /// information, which is stepped past by no decoder here.
    pub fn bit_depth_minus8(&self) -> Option<u8> {
        self.bit_depth_minus8
    }

    /// `sps_chroma_format_idc` (2 bits).
    pub fn chroma_format_idc(&self) -> u8 {
        self.chroma_format_idc
    }

    /// `general_profile_idc` (7 bits) — present iff the SPS carries a PTL.
    pub fn general_profile_idc(&self) -> u8 {
        self.general_profile_idc
    }

    /// `general_tier_flag` (1 bit).
    pub fn general_tier_flag(&self) -> bool {
        self.general_tier_flag
    }

    /// `general_level_idc` (8 bits).
    pub fn general_level_idc(&self) -> u8 {
        self.general_level_idc
    }

    /// The whole `profile_tier_level(1, sps_max_sublayers_minus1)` record —
    /// §7.3.3.1 — or `None` when `sps_ptl_dpb_hrd_params_present_flag` is 0.
    pub fn ptl(&self) -> Option<&VvcPtl> {
        self.ptl.as_ref()
    }

    /// Coded width (`sps_pic_width_max_in_luma_samples`).
    pub fn width(&self) -> u32 {
        self.width
    }

    /// Coded height (`sps_pic_height_max_in_luma_samples`).
    pub fn height(&self) -> u32 {
        self.height
    }

    /// Output width: the coded width less the SPS conformance window.
    pub fn display_width(&self) -> u32 {
        self.display_width
    }

    /// Output height: the coded height less the SPS conformance window.
    pub fn display_height(&self) -> u32 {
        self.display_height
    }

    /// `sps_field_seq_flag` (§7.3.2.4), `None` when the SPS ends before it.
    pub fn sps_field_seq_flag(&self) -> Option<bool> {
        self.field_seq_flag
    }

    /// The VUI payload's `colour_description_present_flag == 1` triple,
    /// `None` when the SPS has no VUI payload or the flag is 0.
    pub fn colour_description(&self) -> Option<VvcColourDescription> {
        self.colour
    }

    /// `vui_progressive_source_flag` (H.274 `vui_parameters()`, carried by
    /// H.266 §7.3.2.21 `vui_payload()`); `None` when the SPS has no VUI
    /// payload.
    pub fn vui_progressive_source_flag(&self) -> Option<bool> {
        self.vui_progressive_source_flag
    }

    /// `vui_interlaced_source_flag`; `None` when the SPS has no VUI payload.
    pub fn vui_interlaced_source_flag(&self) -> Option<bool> {
        self.vui_interlaced_source_flag
    }

    /// `vui_non_packed_constraint_flag`; `None` when the SPS has no VUI
    /// payload.
    pub fn vui_non_packed_constraint_flag(&self) -> Option<bool> {
        self.vui_non_packed_constraint_flag
    }
}

/// Decode an H.266/VVC SPS RBSP for the config-relevant fields
/// (ITU-T H.266 §7.3.2.4 `seq_parameter_set_rbsp()` + §7.3.3.1
/// `profile_tier_level()`).
///
/// `sps_bytes` is the full NAL unit including the 2-byte VVC NAL header. The
/// fields up to `sps_bitdepth_minus8` are required; beyond them the SPS is
/// walked to the VUI payload (H.266 §7.3.2.21) when it carries no subpicture
/// information, which yields the H.274 `vui_progressive_source_flag` /
/// `vui_interlaced_source_flag` / `vui_non_packed_constraint_flag`, the
/// `vui_colour_description_present_flag` triple and `sps_field_seq_flag`. A
/// short or unusual SPS past `sps_bitdepth_minus8` leaves those `None`.
#[cfg(feature = "vvc")]
pub fn decode_vvc_sps(sps_bytes: &[u8]) -> Result<VvcSpsInfo> {
    need_in(sps_bytes, VVC_NAL_HEADER_LEN, "VVC SPS header")?;

    let mut r = BitReader::with_unescape(&sps_bytes[VVC_NAL_HEADER_LEN..], "VVC SPS")?;

    // sps_seq_parameter_set_id u(4), sps_video_parameter_set_id u(4)
    let _ = r.read_bits(U4_BITS, "sps_seq_parameter_set_id")?;
    let video_parameter_set_id = r.read_bits(U4_BITS, "sps_video_parameter_set_id")? as u8;
    // sps_max_sublayers_minus1 u(3)
    let max_sublayers_minus1 = r.read_bits(U3_BITS, "sps_max_sublayers_minus1")? as u8;
    // sps_chroma_format_idc u(2)
    let chroma_format_idc = r.read_bits(U2_BITS, "sps_chroma_format_idc")? as u8;
    // sps_log2_ctu_size_minus5 u(2)
    let log2_ctu_size_minus5 = r.read_bits(U2_BITS, "sps_log2_ctu_size_minus5")? as u8;
    // sps_ptl_dpb_hrd_params_present_flag u(1)
    let ptl_present = r.read_flag("sps_ptl_dpb_hrd_params_present_flag")?;

    let ptl = if ptl_present {
        Some(decode_vvc_ptl(&mut r, max_sublayers_minus1, true)?)
    } else {
        None
    };
    let general_profile_idc = ptl.as_ref().map_or(0, |p| p.general_profile_idc);
    let general_tier_flag = ptl.as_ref().is_some_and(|p| p.general_tier_flag);
    let general_level_idc = ptl.as_ref().map_or(0, |p| p.general_level_idc);
    let frame_only = ptl
        .as_ref()
        .is_some_and(|p| p.ptl_frame_only_constraint_flag);
    let multilayer = ptl.as_ref().is_some_and(|p| p.ptl_multilayer_enabled_flag);

    let _ = r.read_flag("sps_gdr_enabled_flag")?;
    // sps_ref_pic_resampling_enabled_flag u(1)
    let ref_pic_resampling = r.read_flag("sps_ref_pic_resampling_enabled_flag")?;
    if ref_pic_resampling {
        // sps_res_change_in_clvs_allowed_flag u(1)
        let _ = r.read_flag("sps_res_change_in_clvs_allowed_flag")?;
    }
    // sps_pic_width_max_in_luma_samples ue(v)
    let width = r.read_ue("sps_pic_width_max_in_luma_samples")?;
    // sps_pic_height_max_in_luma_samples ue(v)
    let height = r.read_ue("sps_pic_height_max_in_luma_samples")?;

    let mut subpic_info_present = false;
    let mut conf_win = [0u64; VVC_CONFORMANCE_WINDOW_OFFSETS];
    let bit_depth_minus8 = match vvc_bit_depth(&mut r, &mut subpic_info_present, &mut conf_win) {
        Ok(depth) => depth,
        Err(Error::BufferTooShort(_)) => None,
        Err(other) => return Err(other),
    };

    let tail = if subpic_info_present {
        VvcSpsTail::default()
    } else {
        let ctx = VvcSpsTailContext {
            chroma_format_idc,
            log2_ctu_size_minus5,
            sps_max_sublayers_minus1: max_sublayers_minus1,
            ptl_present,
            video_parameter_set_id,
        };
        let mut tail = VvcSpsTail::default();
        let _ = vvc_sps_tail(&mut r, &ctx, &mut tail);
        tail
    };

    let (display_width, display_height) =
        vvc_display_size(width, height, chroma_format_idc, &conf_win);
    Ok(build_vvc_sps_info(
        chroma_format_idc,
        (general_profile_idc, general_tier_flag, general_level_idc),
        (width as u32, height as u32),
        (display_width as u32, display_height as u32),
        (max_sublayers_minus1, frame_only, multilayer),
        bit_depth_minus8,
        ptl,
        tail,
    ))
}

/// The four `sps_conf_win_*_offset` fields of the conformance window.
#[cfg(feature = "vvc")]
const VVC_CONFORMANCE_WINDOW_OFFSETS: usize = 4;

/// The conformance window, `sps_subpic_info_present_flag`, then
/// `sps_bitdepth_minus8` when no subpicture information sits between them
/// (ITU-T H.266 §7.3.2.4).
#[cfg(feature = "vvc")]
fn vvc_bit_depth(
    r: &mut BitReader,
    subpic_info_present: &mut bool,
    conf_win: &mut [u64; VVC_CONFORMANCE_WINDOW_OFFSETS],
) -> Result<Option<u8>> {
    if r.read_flag("sps_conformance_window_flag")? {
        for slot in conf_win.iter_mut() {
            *slot = r.read_ue("sps_conf_win_offset")?;
        }
    }
    *subpic_info_present = r.read_flag("sps_subpic_info_present_flag")?;
    if *subpic_info_present {
        return Ok(None);
    }
    let depth = r.read_ue("sps_bitdepth_minus8")?;
    Ok(u8::try_from(depth).ok())
}

/// `SubWidthC` for each `sps_chroma_format_idc` (H.266 Table 7): 1 for
/// monochrome and 4:4:4, 2 for 4:2:0 and 4:2:2.
#[cfg(feature = "vvc")]
const VVC_SUB_WIDTH_C: [u64; 4] = [1, 2, 2, 1];
/// `SubHeightC` for each `sps_chroma_format_idc` (H.266 Table 7): 1 for
/// monochrome, 4:2:2 and 4:4:4, 2 for 4:2:0.
#[cfg(feature = "vvc")]
const VVC_SUB_HEIGHT_C: [u64; 4] = [1, 2, 1, 1];

/// The output width and height after the SPS conformance window (H.266
/// §7.4.3.2.1: `sps_pic_width_max_in_luma_samples -
/// SubWidthC * (sps_conf_win_left_offset + sps_conf_win_right_offset)`).
#[cfg(feature = "vvc")]
fn vvc_display_size(
    width: u64,
    height: u64,
    chroma_format_idc: u8,
    conf_win: &[u64; VVC_CONFORMANCE_WINDOW_OFFSETS],
) -> (u64, u64) {
    let idx = usize::from(chroma_format_idc) % VVC_SUB_WIDTH_C.len();
    let sub_w = VVC_SUB_WIDTH_C[idx];
    let sub_h = VVC_SUB_HEIGHT_C[idx];
    let [left, right, top, bottom] = *conf_win;
    let crop_w = sub_w.saturating_mul(left.saturating_add(right));
    let crop_h = sub_h.saturating_mul(top.saturating_add(bottom));
    (width.saturating_sub(crop_w), height.saturating_sub(crop_h))
}

/// What the SPS walk past `sps_bitdepth_minus8` recovered.
#[cfg(feature = "vvc")]
#[derive(Debug, Clone, Default)]
struct VvcSpsTail {
    field_seq_flag: Option<bool>,
    colour: Option<VvcColourDescription>,
    timing: Option<VvcTiming>,
    vui_aspect_ratio: Option<VvcAspectRatio>,
    vui_progressive_source_flag: Option<bool>,
    vui_interlaced_source_flag: Option<bool>,
    vui_non_packed_constraint_flag: Option<bool>,
}

/// The SPS fields the tail walk after `sps_bitdepth_minus8` reads conditions
/// on.
#[cfg(feature = "vvc")]
struct VvcSpsTailContext {
    chroma_format_idc: u8,
    log2_ctu_size_minus5: u8,
    sps_max_sublayers_minus1: u8,
    ptl_present: bool,
    video_parameter_set_id: u8,
}

/// `sps_log2_ctu_size_minus5` bias to the CTB log2 size (H.266 §7.4.3.2.1).
#[cfg(feature = "vvc")]
const VVC_CTB_LOG2_BIAS: u8 = 5;
/// Largest `sps_num_extra_ph_bytes` / `sps_num_extra_sh_bytes` field value
/// (H.266 §7.4.3.2.1: in the range 0 to 2, `u(2)` in §7.3.2.4).
#[cfg(feature = "vvc")]
const VVC_EXTRA_BYTES_MAX: u64 = 2;
/// Largest `sps_num_ref_pic_lists[i]` (H.266 §7.4.3.2.1).
#[cfg(feature = "vvc")]
const VVC_NUM_REF_PIC_LISTS_MAX: u64 = 64;
/// `MaxNumMergeCand` base (`sps_six_minus_max_num_merge_cand`) (H.266 §7.4.3.2.1).
#[cfg(feature = "vvc")]
const VVC_MAX_NUM_MERGE_CAND_BASE: u64 = 6;
/// `MaxNumMergeCand` threshold for the GPM fields (H.266 §7.3.2.4).
#[cfg(feature = "vvc")]
const VVC_GPM_MIN_MERGE_CAND: u64 = 2;
/// `MaxNumMergeCand` threshold for `sps_max_num_merge_cand_minus_max_num_gpm_cand` (H.266 §7.3.2.4).
#[cfg(feature = "vvc")]
const VVC_GPM_MAX_CAND_GUARD: u64 = 3;
/// `ctb_log2 - 2` is `sps_log2_parallel_merge_level_minus2`'s maximum.
#[cfg(feature = "vvc")]
const VVC_LOG2_PARALLEL_MERGE_MINUS2_BIAS: u8 = 2;

/// A refusal inside the optional SPS tail walk (kept short; never fatal to
/// `decode_vvc_sps`).
#[cfg(feature = "vvc")]
fn invalid_tail<T>() -> Result<T> {
    Err(Error::InvalidValue(InvalidValue::new(
        "sps_vui_payload",
        0,
        "SPS tail out of range",
    )))
}

/// Check a `ue(v)` value against a bound read from the syntax.
#[cfg(feature = "vvc")]
fn bounded(value: u64, max: u64) -> Result<u64> {
    if value > max {
        return invalid_tail();
    }
    Ok(value)
}

/// Walk the SPS from after `sps_bitdepth_minus8` to the VUI payload, then
/// decode the payload's source-scan flags and colour description (H.266
/// §7.3.2.4, §7.3.2.21).
#[cfg(feature = "vvc")]
fn vvc_sps_tail(r: &mut BitReader, ctx: &VvcSpsTailContext, tail: &mut VvcSpsTail) -> Result<()> {
    // sps_entropy_coding_sync_enabled_flag, sps_entry_point_offsets_present_flag
    let _ = r.read_flag("sps_entropy_coding_sync_enabled_flag")?;
    let _ = r.read_flag("sps_entry_point_offsets_present_flag")?;
    // sps_log2_max_pic_order_cnt_lsb_minus4 u(4)
    let _ = r.read_bits(U4_BITS, "sps_log2_max_pic_order_cnt_lsb_minus4")?;
    if r.read_flag("sps_poc_msb_cycle_flag")? {
        let _ = r.read_ue("sps_poc_msb_cycle_len_minus1")?;
    }
    // sps_num_extra_ph_bytes u(2) + one flag per bit; then the sh pair.
    for what in [
        "sps_extra_ph_bit_present_flag",
        "sps_extra_sh_bit_present_flag",
    ] {
        let bytes = r.read_bits(U2_BITS, what)?;
        if bytes > VVC_EXTRA_BYTES_MAX {
            return invalid_tail();
        }
        for _ in 0..bytes * u8::BITS as u64 {
            let _ = r.read_flag(what)?;
        }
    }
    if ctx.ptl_present {
        let sublayer_dpb = if ctx.sps_max_sublayers_minus1 > 0 {
            r.read_flag("sps_sublayer_dpb_params_flag")?
        } else {
            false
        };
        // dpb_parameters (H.266 §7.3.4): three ue(v) per sub-layer from
        // (flag ? 0 : max) to max, inclusive.
        let first = if sublayer_dpb {
            0
        } else {
            ctx.sps_max_sublayers_minus1
        };
        for _ in first..=ctx.sps_max_sublayers_minus1 {
            let _ = r.read_ue("dpb_max_dec_pic_buffering_minus1")?;
            let _ = r.read_ue("dpb_max_num_reorder_pics")?;
            let _ = r.read_ue("dpb_max_latency_increase_plus1")?;
        }
    }
    skip_vvc_coding_tools(r, ctx)?;
    let hrd_present = if ctx.ptl_present {
        r.read_flag("sps_timing_hrd_params_present_flag")?
    } else {
        false
    };
    if hrd_present {
        let general = read_general_timing_hrd(r)?;
        let sublayer_cpb = if ctx.sps_max_sublayers_minus1 > 0 {
            r.read_flag("sps_sublayer_cpb_params_present_flag")?
        } else {
            false
        };
        let first = if sublayer_cpb {
            0
        } else {
            ctx.sps_max_sublayers_minus1
        };
        // H.266 §7.3.5.2 `ols_timing_hrd_parameters(firstSubLayer, MaxSubLayersVal)`
        // loops `i = firstSubLayer; i <= MaxSubLayersVal` (§7.3.2.4 supplies
        // `sps_max_sublayers_minus1` as `MaxSubLayersVal` and starts at 0 when
        // the sub-layer CPB data is present).
        let elemental = skip_ols_timing_hrd(r, first, ctx.sps_max_sublayers_minus1, &general)?;
        tail.timing = Some(VvcTiming {
            num_units_in_tick: general.num_units_in_tick,
            time_scale: general.time_scale,
            elemental_duration_in_tc: elemental,
        });
    }
    tail.field_seq_flag = Some(r.read_flag("sps_field_seq_flag")?);
    let vui = r.read_flag("sps_vui_parameters_present_flag")?;
    if !vui {
        return Ok(());
    }
    let payload_size_minus1 = r.read_ue("sps_vui_payload_size_minus1")?;
    r.align_to_byte("sps_vui_alignment_zero_bit")?;
    let payload_bits = usize::try_from(payload_size_minus1)
        .ok()
        .and_then(|n| n.checked_add(1))
        .and_then(|n| n.checked_mul(u8::BITS as usize))
        .ok_or(Error::InvalidValue(InvalidValue::new(
            "sps_vui_payload_size_minus1",
            payload_size_minus1,
            "VUI payload size overflows",
        )))?;
    decode_vvc_vui_payload(r, payload_bits, tail)
}

/// The NAL/VCL HRD flags `general_timing_hrd_parameters()` returns for the OLS
/// walk (H.266 §7.3.5.1).
#[cfg(feature = "vvc")]
#[derive(Debug, Clone, Copy, Default)]
struct VvcHrdCaps {
    num_units_in_tick: u32,
    time_scale: u32,
    nal_hrd: bool,
    vcl_hrd: bool,
    du_hrd: bool,
    cpb_cnt_minus1: u64,
}

#[cfg(feature = "vvc")]
fn read_general_timing_hrd(r: &mut BitReader) -> Result<VvcHrdCaps> {
    let num_units_in_tick = r.read_bits(u32::BITS as usize, "num_units_in_tick")? as u32;
    let time_scale = r.read_bits(u32::BITS as usize, "time_scale")? as u32;
    let nal_hrd = r.read_flag("general_nal_hrd_params_present_flag")?;
    let vcl_hrd = r.read_flag("general_vcl_hrd_params_present_flag")?;
    let mut caps = VvcHrdCaps {
        num_units_in_tick,
        time_scale,
        nal_hrd,
        vcl_hrd,
        ..VvcHrdCaps::default()
    };
    if nal_hrd || vcl_hrd {
        let _ = r.read_flag("general_same_pic_timing_in_all_ols_flag")?;
        caps.du_hrd = r.read_flag("general_du_hrd_params_present_flag")?;
        if caps.du_hrd {
            let _ = r.read_bits(u8::BITS as usize, "tick_divisor_minus2")?;
        }
        let _ = r.read_bits(U4_BITS, "bit_rate_scale")?;
        let _ = r.read_bits(U4_BITS, "cpb_size_scale")?;
        if caps.du_hrd {
            let _ = r.read_bits(U4_BITS, "cpb_size_du_scale")?;
        }
        caps.cpb_cnt_minus1 = bounded(r.read_ue("hrd_cpb_cnt_minus1")?, VVC_HRD_CPB_CNT_MAX)?;
    }
    Ok(caps)
}

/// Largest `hrd_cpb_cnt_minus1` (H.266 §7.4.3.16: up to 31).
#[cfg(feature = "vvc")]
const VVC_HRD_CPB_CNT_MAX: u64 = 31;
/// Largest `num_ref_entries` in a ref_pic_list_struct (H.266 §7.4.8: up to 29).
#[cfg(feature = "vvc")]
const VVC_MAX_REF_ENTRIES: u64 = 29;
/// Largest `sps_num_points_in_qp_table_minus1` (H.266 §7.4.3.2.1: up to 63).
#[cfg(feature = "vvc")]
const VVC_QP_TABLE_POINTS_MINUS1_MAX: u64 = 63;

/// `sublayer_hrd_parameters(sublayerId, hrd)` (H.266 §7.3.5.3).
#[cfg(feature = "vvc")]
fn skip_sublayer_hrd(r: &mut BitReader, caps: &VvcHrdCaps) -> Result<()> {
    // The body is in the bit stream only when the general HRD block that
    // carries the CPB count is present; `caps.nal_hrd` / `caps.vcl_hrd`
    // decide the first two calls, and their bodies are walked here.
    for _ in 0..=caps.cpb_cnt_minus1 {
        let _ = r.read_ue("bit_rate_value_minus1")?;
        let _ = r.read_ue("cpb_size_value_minus1")?;
        if caps.du_hrd {
            let _ = r.read_ue("cpb_size_du_value_minus1")?;
            let _ = r.read_ue("bit_rate_du_value_minus1")?;
        }
        let _ = r.read_flag("cbr_flag")?;
    }
    Ok(())
}

/// `ols_timing_hrd_parameters(firstSubLayer, MaxSubLayersVal)` (H.266
/// §7.3.5.2).
#[cfg(feature = "vvc")]
fn skip_ols_timing_hrd(
    r: &mut BitReader,
    first_sub_layer: u8,
    max_sub_layers_minus1: u8,
    caps: &VvcHrdCaps,
) -> Result<Option<u32>> {
    let mut highest_elemental = None;
    for _ in first_sub_layer..=max_sub_layers_minus1 {
        let fixed_general = r.read_flag("fixed_pic_rate_general_flag")?;
        let fixed_within = if fixed_general {
            true
        } else {
            r.read_flag("fixed_pic_rate_within_cvs_flag")?
        };
        highest_elemental = None;
        if fixed_within {
            let minus1 = r.read_ue("elemental_duration_in_tc_minus1")?;
            highest_elemental = u32::try_from(minus1).ok().and_then(|m| m.checked_add(1));
        } else if (caps.nal_hrd || caps.vcl_hrd) && caps.cpb_cnt_minus1 == 0 {
            let _ = r.read_flag("low_delay_hrd_flag")?;
        }
        if caps.nal_hrd {
            skip_sublayer_hrd(r, caps)?;
        }
        if caps.vcl_hrd {
            skip_sublayer_hrd(r, caps)?;
        }
    }
    Ok(highest_elemental)
}

/// Walk the SPS coding-tool flags from `sps_log2_min_luma_coding_block_size_minus2`
/// to the virtual-boundaries block (H.266 §7.3.2.4). `rpl1_same_as_rpl0_flag`
/// makes the second list loop run once.
#[cfg(feature = "vvc")]
fn skip_vvc_coding_tools(r: &mut BitReader, ctx: &VvcSpsTailContext) -> Result<()> {
    let ctb_log2 = ctx.log2_ctu_size_minus5 + VVC_CTB_LOG2_BIAS;
    let ctb_size = 1u64 << ctb_log2;
    let _ = r.read_ue("sps_log2_min_luma_coding_block_size_minus2")?;
    let _ = r.read_flag("sps_partition_constraints_override_enabled_flag")?;
    let _ = r.read_ue("sps_log2_diff_min_qt_min_cb_intra_slice_luma")?;
    if r.read_ue("sps_max_mtt_hierarchy_depth_intra_slice_luma")? != 0 {
        let _ = r.read_ue("sps_log2_diff_max_bt_min_qt_intra_slice_luma")?;
        let _ = r.read_ue("sps_log2_diff_max_tt_min_qt_intra_slice_luma")?;
    }
    let dual_tree_intra = if ctx.chroma_format_idc != 0 {
        r.read_flag("sps_qtbtt_dual_tree_intra_flag")?
    } else {
        false
    };
    if dual_tree_intra {
        let _ = r.read_ue("sps_log2_diff_min_qt_min_cb_intra_slice_chroma")?;
        if r.read_ue("sps_max_mtt_hierarchy_depth_intra_slice_chroma")? != 0 {
            let _ = r.read_ue("sps_log2_diff_max_bt_min_qt_intra_slice_chroma")?;
            let _ = r.read_ue("sps_log2_diff_max_tt_min_qt_intra_slice_chroma")?;
        }
    }
    let _ = r.read_ue("sps_log2_diff_min_qt_min_cb_inter_slice")?;
    if r.read_ue("sps_max_mtt_hierarchy_depth_inter_slice")? != 0 {
        let _ = r.read_ue("sps_log2_diff_max_bt_min_qt_inter_slice")?;
        let _ = r.read_ue("sps_log2_diff_max_tt_min_qt_inter_slice")?;
    }
    let max_luma_transform_64 = if ctb_size > VVC_CTB_SIZE_64_THRESHOLD {
        r.read_flag("sps_max_luma_transform_size_64_flag")?
    } else {
        false
    };
    let mut transform_skip = false;
    if r.read_flag("sps_transform_skip_enabled_flag")? {
        transform_skip = true;
        let _ = r.read_ue("sps_log2_transform_skip_max_size_minus2")?;
        let _ = r.read_flag("sps_bdpcm_enabled_flag")?;
    }
    if r.read_flag("sps_mts_enabled_flag")? {
        let _ = r.read_flag("sps_explicit_mts_intra_enabled_flag")?;
        let _ = r.read_flag("sps_explicit_mts_inter_enabled_flag")?;
    }
    let lfnst = r.read_flag("sps_lfnst_enabled_flag")?;
    if ctx.chroma_format_idc != 0 {
        let joint_cbcr = r.read_flag("sps_joint_cbcr_enabled_flag")?;
        let same_table = r.read_flag("sps_same_qp_table_for_chroma_flag")?;
        let tables = if same_table {
            1
        } else if joint_cbcr {
            VVC_QP_TABLES_WITH_JOINT_CBCR
        } else {
            VVC_QP_TABLES_CHROMA
        };
        for _ in 0..tables {
            let _ = r.read_ue("sps_qp_table_start_minus26")?;
            let points = bounded(
                r.read_ue("sps_num_points_in_qp_table_minus1")?,
                VVC_QP_TABLE_POINTS_MINUS1_MAX,
            )?;
            for _ in 0..=points {
                let _ = r.read_ue("sps_delta_qp_in_val_minus1")?;
                let _ = r.read_ue("sps_delta_qp_diff_val")?;
            }
        }
    }
    let _ = r.read_flag("sps_sao_enabled_flag")?;
    let alf = r.read_flag("sps_alf_enabled_flag")?;
    if alf && ctx.chroma_format_idc != 0 {
        let _ = r.read_flag("sps_ccalf_enabled_flag")?;
    }
    let _ = r.read_flag("sps_lmcs_enabled_flag")?;
    let weighted_pred = r.read_flag("sps_weighted_pred_flag")?;
    let weighted_bipred = r.read_flag("sps_weighted_bipred_flag")?;
    let long_term_ref = r.read_flag("sps_long_term_ref_pics_flag")?;
    let inter_layer_pred = if ctx.video_parameter_set_id > 0 {
        r.read_flag("sps_inter_layer_prediction_enabled_flag")?
    } else {
        false
    };
    let _ = r.read_flag("sps_idr_rpl_present_flag")?;
    let rpl1_same_as_rpl0 = r.read_flag("sps_rpl1_same_as_rpl0_flag")?;
    let list_loops = if rpl1_same_as_rpl0 {
        1
    } else {
        VVC_RPL_LIST_LOOPS
    };
    for _ in 0..list_loops {
        let count = bounded(
            r.read_ue("sps_num_ref_pic_lists")?,
            VVC_NUM_REF_PIC_LISTS_MAX,
        )?;
        for _ in 0..count {
            skip_ref_pic_list_struct(
                r,
                long_term_ref,
                inter_layer_pred,
                weighted_pred,
                weighted_bipred,
            )?;
        }
    }
    let _ = r.read_flag("sps_ref_wraparound_enabled_flag")?;
    if r.read_flag("sps_temporal_mvp_enabled_flag")? {
        let _ = r.read_flag("sps_sbtmvp_enabled_flag")?;
    }
    let amvr = r.read_flag("sps_amvr_enabled_flag")?;
    if r.read_flag("sps_bdof_enabled_flag")? {
        let _ = r.read_flag("sps_bdof_control_present_in_ph_flag")?;
    }
    let _ = r.read_flag("sps_smvd_enabled_flag")?;
    if r.read_flag("sps_dmvr_enabled_flag")? {
        let _ = r.read_flag("sps_dmvr_control_present_in_ph_flag")?;
    }
    if r.read_flag("sps_mmvd_enabled_flag")? {
        let _ = r.read_flag("sps_mmvd_fullpel_only_enabled_flag")?;
    }
    let max_num_merge_cand =
        VVC_MAX_NUM_MERGE_CAND_BASE.saturating_sub(r.read_ue("sps_six_minus_max_num_merge_cand")?);
    let _ = r.read_flag("sps_sbt_enabled_flag")?;
    if r.read_flag("sps_affine_enabled_flag")? {
        let _ = r.read_ue("sps_five_minus_max_num_subblock_merge_cand")?;
        let _ = r.read_flag("sps_6param_affine_enabled_flag")?;
        if amvr {
            let _ = r.read_flag("sps_affine_amvr_enabled_flag")?;
        }
        if r.read_flag("sps_affine_prof_enabled_flag")? {
            let _ = r.read_flag("sps_prof_control_present_in_ph_flag")?;
        }
    }
    let _ = r.read_flag("sps_bcw_enabled_flag")?;
    let _ = r.read_flag("sps_ciip_enabled_flag")?;
    if max_num_merge_cand >= VVC_GPM_MIN_MERGE_CAND
        && r.read_flag("sps_gpm_enabled_flag")?
        && max_num_merge_cand >= VVC_GPM_MAX_CAND_GUARD
    {
        let _ = r.read_ue("sps_max_num_merge_cand_minus_max_num_gpm_cand")?;
    }
    let _ = bounded(
        r.read_ue("sps_log2_parallel_merge_level_minus2")?,
        u64::from(ctb_log2 - VVC_LOG2_PARALLEL_MERGE_MINUS2_BIAS),
    )?;
    let _ = r.read_flag("sps_isp_enabled_flag")?;
    let _ = r.read_flag("sps_mrl_enabled_flag")?;
    let _ = r.read_flag("sps_mip_enabled_flag")?;
    if ctx.chroma_format_idc != 0 {
        let _ = r.read_flag("sps_cclm_enabled_flag")?;
    }
    if ctx.chroma_format_idc == 1 {
        let _ = r.read_flag("sps_chroma_horizontal_collocated_flag")?;
        let _ = r.read_flag("sps_chroma_vertical_collocated_flag")?;
    }
    let palette = r.read_flag("sps_palette_enabled_flag")?;
    let act = if ctx.chroma_format_idc == VVC_CHROMA_FORMAT_444 && !max_luma_transform_64 {
        r.read_flag("sps_act_enabled_flag")?
    } else {
        false
    };
    if transform_skip || palette {
        let _ = r.read_ue("sps_min_qp_prime_ts")?;
    }
    if r.read_flag("sps_ibc_enabled_flag")? {
        let _ = r.read_ue("sps_six_minus_max_num_ibc_merge_cand")?;
    }
    if r.read_flag("sps_ladf_enabled_flag")? {
        let intervals = r.read_bits(U2_BITS, "sps_num_ladf_intervals_minus2")?;
        let _ = r.read_se("sps_ladf_lowest_interval_qp_offset")?;
        for _ in 0..=intervals {
            let _ = r.read_se("sps_ladf_qp_offset")?;
            let _ = r.read_ue("sps_ladf_delta_threshold_minus1")?;
        }
    }
    let explicit_scaling_list = r.read_flag("sps_explicit_scaling_list_enabled_flag")?;
    if lfnst && explicit_scaling_list {
        let _ = r.read_flag("sps_scaling_matrix_for_lfnst_disabled_flag")?;
    }
    let scaling_matrix_for_alternative_colour_space_disabled = if act && explicit_scaling_list {
        r.read_flag("sps_scaling_matrix_for_alternative_colour_space_disabled_flag")?
    } else {
        false
    };
    if scaling_matrix_for_alternative_colour_space_disabled {
        let _ = r.read_flag("sps_scaling_matrix_designated_colour_space_flag")?;
    }
    let _ = r.read_flag("sps_dep_quant_enabled_flag")?;
    let _ = r.read_flag("sps_sign_data_hiding_enabled_flag")?;
    let vbe = r.read_flag("sps_virtual_boundaries_enabled_flag")?;
    if vbe && r.read_flag("sps_virtual_boundaries_present_flag")? {
        let ver = r.read_ue("sps_num_ver_virtual_boundaries")?;
        let _ = bounded(ver, u64::from(VVC_MAX_VIRTUAL_BOUNDARIES))?;
        for _ in 0..ver {
            let _ = r.read_ue("sps_virtual_boundary_pos_x_minus1")?;
        }
        let hor = r.read_ue("sps_num_hor_virtual_boundaries")?;
        let _ = bounded(hor, u64::from(VVC_MAX_VIRTUAL_BOUNDARIES))?;
        for _ in 0..hor {
            let _ = r.read_ue("sps_virtual_boundary_pos_y_minus1")?;
        }
    }
    Ok(())
}

/// Largest `sps_num_ver_virtual_boundaries` / `sps_num_hor_virtual_boundaries`
/// (H.266 Table A.10: `VVC_MAX_VBS` = 3).
#[cfg(feature = "vvc")]
const VVC_MAX_VIRTUAL_BOUNDARIES: u8 = 3;

/// `CTB 64` threshold above which `sps_max_luma_transform_size_64_flag` is
/// signalled (H.266 §7.3.2.4: `CtbSizeY > 32`, i.e. `log2` 6).
#[cfg(feature = "vvc")]
const VVC_CTB_SIZE_64_THRESHOLD: u64 = 32;

/// `ref_pic_list_struct(listIdx, rplsIdx)` (H.266 §7.3.10) as it appears in an
/// SPS.
#[cfg(feature = "vvc")]
fn skip_ref_pic_list_struct(
    r: &mut BitReader,
    long_term_ref: bool,
    inter_layer_pred: bool,
    weighted_pred: bool,
    weighted_bipred: bool,
) -> Result<()> {
    let num_ref_entries = bounded(r.read_ue("num_ref_entries")?, VVC_MAX_REF_ENTRIES)?;
    let ltrp_in_header = if long_term_ref && num_ref_entries > 0 {
        r.read_flag("ltrp_in_header_flag")?
    } else {
        false
    };
    for i in 0..num_ref_entries {
        let inter_layer = if inter_layer_pred {
            r.read_flag("inter_layer_ref_pic_flag")?
        } else {
            false
        };
        if inter_layer {
            let _ = r.read_ue("ilrp_idx")?;
            continue;
        }
        let short_term = if long_term_ref {
            r.read_flag("st_ref_pic_flag")?
        } else {
            true
        };
        if short_term {
            let abs_delta = r.read_ue("abs_delta_poc_st")?;
            let abs_delta_value = if (weighted_pred || weighted_bipred) && i != 0 {
                abs_delta
            } else {
                abs_delta.saturating_add(1)
            };
            if abs_delta_value > 0 {
                let _ = r.read_flag("strp_entry_sign_flag")?;
            }
        } else if ltrp_in_header {
            // `ltrp_in_header_flag` is never set for an SPS entry (§7.4.8), so
            // this branch is unreachable for conforming input: refuse it.
            return invalid_tail();
        }
    }
    Ok(())
}

/// `vui_payload(payloadSize)` of H.266 §7.3.2.21: H.274 `vui_parameters()`
/// (the source-scan flags and the colour description), then skip the rest of
/// the declared payload bytes.
#[cfg(feature = "vvc")]
fn decode_vvc_vui_payload(
    r: &mut BitReader,
    payload_bits: usize,
    tail: &mut VvcSpsTail,
) -> Result<()> {
    let start = r.bit_position();
    let vui_progressive_source_flag = r.read_flag("vui_progressive_source_flag")?;
    let vui_interlaced_source_flag = r.read_flag("vui_interlaced_source_flag")?;
    let vui_non_packed_constraint_flag = r.read_flag("vui_non_packed_constraint_flag")?;
    let _ = r.read_flag("vui_non_projected_constraint_flag")?;
    let mut aspect_ratio = None;
    if r.read_flag("vui_aspect_ratio_info_present_flag")? {
        let _ = r.read_flag("vui_aspect_ratio_constant_flag")?;
        let idc = r.read_bits(u8::BITS as usize, "vui_aspect_ratio_idc")?;
        let sar = if idc == VVC_ASPECT_RATIO_EXTENDED_IDC {
            let width = r.read_bits(u16::BITS as usize, "vui_sar_width")? as u16;
            let height = r.read_bits(u16::BITS as usize, "vui_sar_height")? as u16;
            Some((width, height))
        } else {
            None
        };
        aspect_ratio = Some(VvcAspectRatio {
            idc: idc as u8,
            extended_sar: sar,
        });
    }
    if r.read_flag("vui_overscan_info_present_flag")? {
        let _ = r.read_flag("vui_overscan_appropriate_flag")?;
    }
    let mut colour = None;
    let mut full_range = false;
    if r.read_flag("vui_colour_description_present_flag")? {
        colour = Some(VvcColourDescription {
            colour_primaries: r.read_bits(u8::BITS as usize, "vui_colour_primaries")? as u8,
            transfer_characteristics: r
                .read_bits(u8::BITS as usize, "vui_transfer_characteristics")?
                as u8,
            matrix_coeffs: r.read_bits(u8::BITS as usize, "vui_matrix_coeffs")? as u8,
            full_range: false,
        });
        full_range = r.read_flag("vui_full_range_flag")?;
    }
    if r.read_flag("vui_chroma_loc_info_present_flag")? {
        if vui_progressive_source_flag && !vui_interlaced_source_flag {
            let _ = r.read_ue("vui_chroma_sample_loc_type_frame")?;
        } else {
            let _ = r.read_ue("vui_chroma_sample_loc_type_top_field")?;
            let _ = r.read_ue("vui_chroma_sample_loc_type_bottom_field")?;
        }
    }
    let consumed = r.bit_position() - start;
    {}
    if consumed > payload_bits {
        return invalid_tail();
    }
    // Skip the remainder of the declared payload (extension / HRD data the
    // record does not read).
    let mut rest = payload_bits - consumed;
    while rest > 0 {
        let step = rest.min(u64::BITS as usize);
        let _ = r.read_bits(step, "vui_payload")?;
        rest -= step;
    }
    tail.colour = colour.map(|c| c.with_full_range(full_range));
    tail.vui_aspect_ratio = aspect_ratio;
    tail.vui_progressive_source_flag = Some(vui_progressive_source_flag);
    tail.vui_interlaced_source_flag = Some(vui_interlaced_source_flag);
    tail.vui_non_packed_constraint_flag = Some(vui_non_packed_constraint_flag);
    Ok(())
}

/// `vui_aspect_ratio_idc` 255 — the SAR width/height follow (H.274 VUI,
/// H.273 `EXTENDED_SAR`).
#[cfg(feature = "vvc")]
const VVC_ASPECT_RATIO_EXTENDED_IDC: u64 = 255;

#[cfg(feature = "vvc")]
fn build_vvc_sps_info(
    chroma_format_idc: u8,
    (general_profile_idc, general_tier_flag, general_level_idc): (u8, bool, u8),
    (width, height): (u32, u32),
    (display_width, display_height): (u32, u32),
    (max_sublayers_minus1, ptl_frame_only_constraint_flag, ptl_multilayer_enabled_flag): (
        u8,
        bool,
        bool,
    ),
    bit_depth_minus8: Option<u8>,
    ptl: Option<VvcPtl>,
    tail: VvcSpsTail,
) -> VvcSpsInfo {
    VvcSpsInfo {
        chroma_format_idc,
        general_profile_idc,
        general_tier_flag,
        general_level_idc,
        width,
        height,
        display_width,
        display_height,
        max_sublayers_minus1,
        ptl_frame_only_constraint_flag,
        ptl_multilayer_enabled_flag,
        bit_depth_minus8,
        ptl,
        field_seq_flag: tail.field_seq_flag,
        colour: tail.colour,
        timing: tail.timing,
        vui_aspect_ratio: tail.vui_aspect_ratio,
        vui_progressive_source_flag: tail.vui_progressive_source_flag,
        vui_interlaced_source_flag: tail.vui_interlaced_source_flag,
        vui_non_packed_constraint_flag: tail.vui_non_packed_constraint_flag,
    }
}

/// `general_constraints_info()` bit-count of the 79 flags in front of
/// `gci_num_additional_bits` (H.266 §7.3.3.2: 3 + 4 + 2 + 16 + 2 + 43 + 6 + 2 + 1).
#[cfg(feature = "vvc")]
const GCI_FLAG_BLOCK_BITS: usize = 3 + 4 + 2 + 16 + 2 + 43;

/// `gci_num_additional_bits` threshold above which six extra flags follow
/// (§7.3.3.2).
#[cfg(feature = "vvc")]
const GCI_ADDITIONAL_THRESHOLD: u64 = 5;
/// The six extra constraint flags when the count exceeds five (§7.3.3.2).
#[cfg(feature = "vvc")]
const GCI_ADDITIONAL_FLAG_BITS: usize = 6;
/// `sps_same_qp_table_for_chroma_flag == 0` and `sps_joint_cbcr_enabled_flag
/// == 0`: two QP tables (H.266 §7.3.2.4).
#[cfg(feature = "vvc")]
const VVC_QP_TABLES_CHROMA: usize = 2;
/// `sps_joint_cbcr_enabled_flag == 1` without a shared table: three QP tables.
#[cfg(feature = "vvc")]
const VVC_QP_TABLES_WITH_JOINT_CBCR: usize = 3;
/// Without `sps_rpl1_same_as_rpl0_flag`, two `sps_num_ref_pic_lists` loops.
#[cfg(feature = "vvc")]
const VVC_RPL_LIST_LOOPS: usize = 2;
/// `sps_chroma_format_idc` 4:4:4 (H.266 Table 7).
#[cfg(feature = "vvc")]
const VVC_CHROMA_FORMAT_444: u8 = 3;
/// Room for the `gci_num_additional_bits` count and a few reserved bits when
/// packing the `general_constraints_info()` bytes.
#[cfg(feature = "vvc")]
const GCI_EXTRA_BITS_CAPACITY: usize = u8::BITS as usize * 2;

/// `general_constraints_info()` (H.266 §7.3.3.2): returns the RBSP bytes from
/// `gci_present_flag` to the byte alignment, or empty when the flag is 0.
#[cfg(feature = "vvc")]
fn read_general_constraints_info(r: &mut BitReader) -> Result<alloc::vec::Vec<u8>> {
    let present = r.read_flag("gci_present_flag")?;
    if !present {
        r.align_to_byte("gci_alignment_zero_bit")?;
        return Ok(alloc::vec::Vec::new());
    }
    let mut bits = alloc::vec::Vec::with_capacity(GCI_FLAG_BLOCK_BITS + GCI_EXTRA_BITS_CAPACITY);
    bits.push(true);
    for _ in 0..GCI_FLAG_BLOCK_BITS {
        bits.push(r.read_flag("general_constraints_info flag")?);
    }
    let additional = r.read_bits(u8::BITS as usize, "gci_num_additional_bits")?;
    for i in (0..u8::BITS).rev() {
        bits.push((additional >> i) & 1 != 0);
    }
    let used = if additional > GCI_ADDITIONAL_THRESHOLD {
        for _ in 0..GCI_ADDITIONAL_FLAG_BITS {
            bits.push(r.read_flag("gci additional constraint flag")?);
        }
        GCI_ADDITIONAL_FLAG_BITS as u64
    } else {
        0
    };
    for _ in 0..(additional - used) {
        bits.push(r.read_flag("gci_reserved_bit[i]")?);
    }
    let bit_pos = r.bit_position();
    let pad = bit_pos.wrapping_neg() % u8::BITS as usize;
    for _ in 0..pad {
        bits.push(r.read_flag("gci_alignment_zero_bit")?);
    }
    Ok(pack_bits(&bits))
}

/// MSB-first bit packer (the slice length is a multiple of 8).
#[cfg(feature = "vvc")]
fn pack_bits(bits: &[bool]) -> alloc::vec::Vec<u8> {
    bits.chunks(u8::BITS as usize)
        .map(|chunk| {
            chunk
                .iter()
                .fold(0u8, |acc, &bit| (acc << 1) | u8::from(bit))
        })
        .collect()
}

/// Decode `profile_tier_level(profileTierPresentFlag, MaxNumSubLayersMinus1)`
/// — ITU-T H.266 §7.3.3.1 with `general_constraints_info()` per §7.3.3.2.
#[cfg(feature = "vvc")]
fn decode_vvc_ptl(
    r: &mut BitReader,
    max_sublayers_minus1: u8,
    profile_tier_present: bool,
) -> Result<VvcPtl> {
    let (general_profile_idc, general_tier_flag) = if profile_tier_present {
        (
            r.read_bits(U7_BITS, "general_profile_idc")? as u8,
            r.read_flag("general_tier_flag")?,
        )
    } else {
        (0, false)
    };
    let general_level_idc = r.read_bits(u8::BITS as usize, "general_level_idc")? as u8;
    let ptl_frame_only_constraint_flag = r.read_flag("ptl_frame_only_constraint_flag")?;
    let ptl_multilayer_enabled_flag = r.read_flag("ptl_multilayer_enabled_flag")?;
    let general_constraint_info = if profile_tier_present {
        read_general_constraints_info(r)?
    } else {
        alloc::vec::Vec::new()
    };
    // ptl_sublayer_level_present_flag[i] for i = MaxNumSubLayersMinus1-1 .. 0.
    let mut ptl_sublayer_level_present_flag =
        alloc::vec::Vec::with_capacity(usize::from(max_sublayers_minus1));
    for _ in 0..max_sublayers_minus1 {
        ptl_sublayer_level_present_flag.push(r.read_flag("ptl_sublayer_level_present_flag[i]")?);
    }
    if max_sublayers_minus1 > 0 {
        r.align_to_byte("ptl_reserved_zero_bit")?;
    }
    let mut sublayer_level_idc = alloc::vec::Vec::new();
    for &present in &ptl_sublayer_level_present_flag {
        if present {
            sublayer_level_idc.push(r.read_bits(u8::BITS as usize, "sublayer_level_idc[i]")? as u8);
        }
    }
    let mut general_sub_profile_idc = alloc::vec::Vec::new();
    if profile_tier_present {
        let num_sub_profiles = r.read_bits(u8::BITS as usize, "ptl_num_sub_profiles")? as usize;
        general_sub_profile_idc.reserve(num_sub_profiles);
        for _ in 0..num_sub_profiles {
            general_sub_profile_idc
                .push(r.read_bits(u32::BITS as usize, "general_sub_profile_idc[j]")? as u32);
        }
    }
    Ok(VvcPtl {
        general_profile_idc,
        general_tier_flag,
        general_level_idc,
        ptl_frame_only_constraint_flag,
        ptl_multilayer_enabled_flag,
        general_constraint_info,
        ptl_sublayer_level_present_flag,
        sublayer_level_idc,
        general_sub_profile_idc,
    })
}
