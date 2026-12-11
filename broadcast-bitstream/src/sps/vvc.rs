use super::*;

// ---------------------------------------------------------------------------
// VvcSpsInfo — H.266 SPS decode (dimensions + PTL)
// ---------------------------------------------------------------------------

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
    max_sublayers_minus1: u8,
    pub(super) ptl_frame_only_constraint_flag: bool,
    pub(super) ptl_multilayer_enabled_flag: bool,
    bit_depth_minus8: Option<u8>,
}

#[cfg(feature = "vvc")]
impl VvcSpsInfo {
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

    /// Coded width (`sps_pic_width_max_in_luma_samples`).
    pub fn width(&self) -> u32 {
        self.width
    }

    /// Coded height (`sps_pic_height_max_in_luma_samples`).
    pub fn height(&self) -> u32 {
        self.height
    }
}

/// Decode an H.266/VVC SPS RBSP for the config-relevant fields
/// (ITU-T H.266 §7.3.2.4 `seq_parameter_set_rbsp()` + §7.3.3.1
/// `profile_tier_level()`).
///
/// `sps_bytes` is the full NAL unit including the 2-byte VVC NAL header. Only
/// the fields up to `sps_bitdepth_minus8` are decoded; the
/// `general_constraint_info()` block is stepped past per §7.3.3.2 (its fields
/// are not needed for the dimensions, but the block is longer than one byte so
/// it must be skipped exactly, not merely aligned).
#[cfg(feature = "vvc")]
pub fn decode_vvc_sps(sps_bytes: &[u8]) -> Result<VvcSpsInfo> {
    need_in(sps_bytes, VVC_NAL_HEADER_LEN, "VVC SPS header")?;

    let mut r = BitReader::with_unescape(&sps_bytes[VVC_NAL_HEADER_LEN..], "VVC SPS")?;

    // sps_seq_parameter_set_id u(4), sps_video_parameter_set_id u(4)
    let _ = r.read_bits(U4_BITS, "sps_seq_parameter_set_id")?;
    let _ = r.read_bits(U4_BITS, "sps_video_parameter_set_id")?;
    // sps_max_sublayers_minus1 u(3)
    let sps_max_sublayers_minus1 = r.read_bits(U3_BITS, "sps_max_sublayers_minus1")? as u8;
    // sps_chroma_format_idc u(2)
    let chroma_format_idc = r.read_bits(U2_BITS, "sps_chroma_format_idc")? as u8;
    // sps_log2_ctu_size_minus5 u(2)
    let _ = r.read_bits(U2_BITS, "sps_log2_ctu_size_minus5")?;
    // sps_ptl_dpb_hrd_params_present_flag u(1)
    let ptl_present = r.read_flag("sps_ptl_dpb_hrd_params_present_flag")?;

    let (general_profile_idc, general_tier_flag, general_level_idc, frame_only, multilayer) =
        if ptl_present {
            decode_vvc_ptl(&mut r, sps_max_sublayers_minus1)?
        } else {
            (0, false, 0, false, false)
        };

    // sps_gdr_enabled_flag u(1)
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

    let bit_depth_minus8 = match vvc_bit_depth(&mut r) {
        Ok(depth) => depth,
        Err(Error::BufferTooShort(_)) => None,
        Err(other) => return Err(other),
    };

    Ok(build_vvc_sps_info(
        chroma_format_idc,
        (general_profile_idc, general_tier_flag, general_level_idc),
        (width as u32, height as u32),
        (sps_max_sublayers_minus1, frame_only, multilayer),
        bit_depth_minus8,
    ))
}

/// The four `sps_conf_win_*_offset` fields of the conformance window.
#[cfg(feature = "vvc")]
const VVC_CONFORMANCE_WINDOW_OFFSETS: usize = 4;

/// The conformance window, `sps_subpic_info_present_flag`, then
/// `sps_bitdepth_minus8` when no subpicture information sits between them
/// (ITU-T H.266 §7.3.2.4).
#[cfg(feature = "vvc")]
fn vvc_bit_depth(r: &mut BitReader) -> Result<Option<u8>> {
    if r.read_flag("sps_conformance_window_flag")? {
        for _ in 0..VVC_CONFORMANCE_WINDOW_OFFSETS {
            let _ = r.read_ue("sps_conf_win_offset")?;
        }
    }
    if r.read_flag("sps_subpic_info_present_flag")? {
        return Ok(None);
    }
    let depth = r.read_ue("sps_bitdepth_minus8")?;
    Ok(u8::try_from(depth).ok())
}

#[cfg(feature = "vvc")]
fn build_vvc_sps_info(
    chroma_format_idc: u8,
    (general_profile_idc, general_tier_flag, general_level_idc): (u8, bool, u8),
    (width, height): (u32, u32),
    (max_sublayers_minus1, ptl_frame_only_constraint_flag, ptl_multilayer_enabled_flag): (
        u8,
        bool,
        bool,
    ),
    bit_depth_minus8: Option<u8>,
) -> VvcSpsInfo {
    VvcSpsInfo {
        chroma_format_idc,
        general_profile_idc,
        general_tier_flag,
        general_level_idc,
        width,
        height,
        max_sublayers_minus1,
        ptl_frame_only_constraint_flag,
        ptl_multilayer_enabled_flag,
        bit_depth_minus8,
    }
}

/// Decode `profile_tier_level(profileTierPresentFlag=1, MaxNumSubLayersMinus1)`
/// far enough to skip past it and return profile/tier/level — ITU-T H.266
/// §7.3.3.1 (+ §7.3.3.2 `general_constraints_info()`).
#[cfg(feature = "vvc")]
fn decode_vvc_ptl(
    r: &mut BitReader,
    max_sublayers_minus1: u8,
) -> Result<(u8, bool, u8, bool, bool)> {
    // general_profile_idc u(7), general_tier_flag u(1), general_level_idc u(8)
    let general_profile_idc = r.read_bits(U7_BITS, "general_profile_idc")? as u8;
    let general_tier_flag = r.read_flag("general_tier_flag")?;
    let general_level_idc = r.read_bits(u8::BITS as usize, "general_level_idc")? as u8;
    // ptl_frame_only_constraint_flag u(1), ptl_multilayer_enabled_flag u(1)
    let frame_only = r.read_flag("ptl_frame_only_constraint_flag")?;
    let multilayer = r.read_flag("ptl_multilayer_enabled_flag")?;

    // general_constraints_info() — §7.3.3.2. `gci_present_flag u(1)` then,
    // when set, the constraint-flag block: 3 + 4 + 2 + 16 + 2 + 43 bits, then
    // `gci_num_additional_bits u(8)` and, when it exceeds 5, six more flags
    // plus `gci_num_additional_bits - 6` reserved bits. Finally
    // `gci_alignment_zero_bit` pads to a byte boundary. A
    // `gci_present_flag == 1` SPS is ordinary in the field; none of the block
    // is needed for the dimensions, but it must be skipped exactly (aligning
    // straight after the flag under-skips, since the block is not one byte).
    skip_general_constraints_info(r)?;

    // ptl_sublayer_level_present_flag[i] for i = MaxNumSubLayersMinus1-1 .. 0.
    let mut sublayer_present = [false; VVC_MAX_SUB_LAYERS];
    for i in (0..max_sublayers_minus1).rev() {
        sublayer_present[i as usize] = r.read_flag("ptl_sublayer_level_present_flag[i]")?;
    }
    if max_sublayers_minus1 > 0 {
        // ptl_reserved_zero_bit padding to a byte boundary.
        r.align_to_byte("ptl_reserved_zero_bit")?;
    }
    for i in (0..max_sublayers_minus1).rev() {
        if sublayer_present[i as usize] {
            let _ = r.read_bits(u8::BITS as usize, "sublayer_level_idc[i]")?;
        }
    }
    // ptl_num_sub_profiles u(8)
    let num_sub_profiles = r.read_bits(u8::BITS as usize, "ptl_num_sub_profiles")?;
    for _ in 0..num_sub_profiles {
        let _ = r.read_bits(u32::BITS as usize, "general_sub_profile_idc[j]")?;
    }

    Ok((
        general_profile_idc,
        general_tier_flag,
        general_level_idc,
        frame_only,
        multilayer,
    ))
}

/// `general_constraints_info()` flag-block bit widths, in order, before
/// `gci_num_additional_bits` — ITU-T H.266 §7.3.3.2: 3 general flags, then a
/// 4-bit and a 2-bit constraint idc (picture format), then 16 NAL-unit,
/// tile/slice, and CTU/block-partition flags, another 2-bit idc, and 43
/// intra/inter/transform/loop-filter flags. Used only to step past the block.
#[cfg(feature = "vvc")]
const GCI_FLAG_BLOCK_BITS: [usize; 6] = [3, 4, 2, 16, 2, 43];

/// `gci_num_additional_bits` is followed by this many extra flags when it
/// exceeds five (§7.3.3.2: `numAdditionalBitsUsed = 6`).
#[cfg(feature = "vvc")]
const GCI_ADDITIONAL_FLAG_BITS: usize = 6;

/// The `gci_num_additional_bits` threshold above which the six additional
/// flags are present (§7.3.3.2 `if (gci_num_additional_bits > 5)`).
#[cfg(feature = "vvc")]
const GCI_ADDITIONAL_THRESHOLD: u64 = 5;

/// Skip `general_constraints_info()` (ITU-T H.266 §7.3.3.2), whose fields are
/// not needed to reach the SPS dimensions — but which must be stepped past
/// exactly, since the block is longer than the byte its leading flag sits in.
#[cfg(feature = "vvc")]
fn skip_general_constraints_info(r: &mut BitReader) -> Result<()> {
    let present = r.read_flag("gci_present_flag")?;
    if present {
        for bits in GCI_FLAG_BLOCK_BITS {
            let _ = r.read_bits(bits, "general_constraints_info flag")?;
        }
        let additional = r.read_bits(u8::BITS as usize, "gci_num_additional_bits")?;
        // §7.3.3.2: `numAdditionalBitsUsed = 6` when the count exceeds five
        // (the six extra constraint flags), else 0; then
        // `gci_num_additional_bits - numAdditionalBitsUsed` `gci_reserved_bit`s.
        // For a count of 1..=5 that is that many reserved bits — *not* none —
        // so skipping straight to the alignment would over-read.
        let used = if additional > GCI_ADDITIONAL_THRESHOLD {
            let _ = r.read_bits(GCI_ADDITIONAL_FLAG_BITS, "gci additional constraint flag")?;
            GCI_ADDITIONAL_FLAG_BITS as u64
        } else {
            0
        };
        for _ in 0..(additional - used) {
            let _ = r.read_bits(1, "gci_reserved_bit[i]")?;
        }
    }
    // gci_alignment_zero_bit until byte-aligned (§7.3.3.2).
    r.align_to_byte("gci_alignment_zero_bit")?;
    Ok(())
}
