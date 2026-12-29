//! H.266/VVC parameter-set models: `video_parameter_set_rbsp()` and
//! `seq_parameter_set_rbsp()` with the structures they call, every syntax
//! element kept, and a byte-exact writer.
//!
//! Citations: ITU-T H.266 (01/2026) §7.3.2.3 (VPS), §7.3.2.4 (SPS), §7.3.3.1
//! `profile_tier_level()`, §7.3.3.2 `general_constraints_info()`, §7.3.4
//! `dpb_parameters()`, §7.3.5.1 to §7.3.5.3 timing and HRD parameters,
//! §7.3.10 `ref_pic_list_struct()`, §7.3.2.21 `vui_payload(payloadSize)`
//! (H.274 text not held; the bytes are kept), §7.3.2.22
//! `sps_range_extension()`.

use crate::bitreader::{BitReader, ceil_log2};
use crate::error::{Error, Result};
use crate::ps_writer::RbspWriter;
use alloc::vec::Vec;
use broadcast_core::error::InvalidValue;

/// Bit width of `gci_flags` (the low word of the constraint flag bit set).
const GCI_FLAGS_WORD_BITS: u32 = 64;
/// Offset of `log2_max_pic_order_cnt_lsb_minus4` to `MaxPicOrderCntLsb` width (§7.4.3.2.1).
const POC_LSB_MINUS4_OFFSET: u8 = 4;
/// `vps_ols_mode_idc` 2: explicit output layer sets (§7.3.2.3).
const OLS_MODE_EXPLICIT: u8 = 2;
/// Explicit output layer sets: `vps_num_output_layer_sets_minus2 + 2` (§7.3.2.3).
const OLS_EXPLICIT_EXTRA: usize = 2;
/// Largest `MaxSlicesPerAu` (H.266 Annex A Table A.2, level 6.3); every
/// subpicture is at least one slice (§7.4.3.2.1).
const MAX_SUBPICS: u32 = 1000;
/// `sps_log2_ctu_size_minus5` bias to `CtbLog2SizeY` (§7.4.3.2.1).
const CTB_LOG2_BIAS: u32 = 5;
/// Bits in a byte.
const BITS_PER_BYTE: usize = 8;
/// `CtbSizeY` above 32 activates `sps_max_luma_transform_size_64_flag` (§7.3.2.4).
const LUMA_TRANSFORM_64_CTB_THRESHOLD: u64 = 32;
/// `sps_num_ref_pic_lists` loops: one when `sps_rpl1_same_as_rpl0_flag`, else two.
const RPL_LIST_LOOPS_SHARED: usize = 1;
/// Two `sps_num_ref_pic_lists` loops without `sps_rpl1_same_as_rpl0_flag` (§7.3.2.4).
const RPL_LIST_LOOPS: usize = 2;
/// `MaxNumMergeCand >= 2` gates `sps_gpm_enabled_flag` (§7.3.2.4).
const GPM_MIN_MERGE_CAND: u64 = 2;
/// `MaxNumMergeCand >= 3` gates `sps_max_num_merge_cand_minus_max_num_gpm_cand` (§7.3.2.4).
const GPM_MAX_CAND_GUARD: u64 = 3;
/// `chroma_format_idc` 3 (4:4:4) (Table 7).
const CHROMA_FORMAT_444: u8 = 3;
/// `bit_depth_minus8` offset to the bit depth (§7.4.3.2.1).
const BIT_DEPTH_OFFSET: u8 = 8;

/// QP tables when one table serves all chroma components (§7.3.2.4).
const QP_TABLES_SHARED: usize = 1;
/// QP tables with joint CbCr and separate chroma tables (§7.3.2.4).
const QP_TABLES_WITH_JOINT_CBCR: usize = 3;
/// QP tables for Cb and Cr without joint CbCr (§7.3.2.4).
const QP_TABLES_CHROMA: usize = 2;

// Field widths of the syntax elements, as their descriptors state.
const BIT_RATE_SCALE_BITS: usize = 4;
const CPB_SIZE_DU_SCALE_BITS: usize = 4;
const CPB_SIZE_SCALE_BITS: usize = 4;
const GCI_NUM_ADDITIONAL_BITS_BITS: usize = 8;
const GENERAL_LEVEL_IDC_BITS: usize = 8;
const GENERAL_PROFILE_IDC_BITS: usize = 7;
const GENERAL_SUB_PROFILE_IDC_BITS: usize = 32;
const GENERAL_SUB_PROFILE_IDC_J_BITS: usize = 32;
const NUM_UNITS_IN_TICK_BITS: usize = 32;
const PTL_NUM_SUB_PROFILES_BITS: usize = 8;
const SPS_CHROMA_FORMAT_IDC_BITS: usize = 2;
const SPS_EXTENSION_7BITS_BITS: usize = 7;
const SPS_LOG2_CTU_SIZE_MINUS5_BITS: usize = 2;
const SPS_LOG2_MAX_PIC_ORDER_CNT_LSB_MINUS4_BITS: usize = 4;
const SPS_MAX_SUBLAYERS_MINUS1_BITS: usize = 3;
const SPS_NUM_EXTRA_PH_BYTES_BITS: usize = 2;
const SPS_NUM_EXTRA_SH_BYTES_BITS: usize = 2;
const SPS_NUM_LADF_INTERVALS_MINUS2_BITS: usize = 2;
const SPS_SEQ_PARAMETER_SET_ID_BITS: usize = 4;
const SPS_VIDEO_PARAMETER_SET_ID_BITS: usize = 4;
const SUBLAYER_LEVEL_IDC_BITS: usize = 8;
const SUBLAYER_LEVEL_IDC_I_BITS: usize = 8;
const TICK_DIVISOR_MINUS2_BITS: usize = 8;
const TIME_SCALE_BITS: usize = 32;
const VPS_DPB_MAX_TID_BITS: usize = 3;
const VPS_HRD_MAX_TID_BITS: usize = 3;
const VPS_LAYER_ID_BITS: usize = 6;
const VPS_MAX_LAYERS_MINUS1_BITS: usize = 6;
const VPS_MAX_SUBLAYERS_MINUS1_BITS: usize = 3;
const VPS_MAX_TID_IL_REF_PICS_PLUS1_BITS: usize = 3;
const VPS_NUM_OUTPUT_LAYER_SETS_MINUS2_BITS: usize = 8;
const VPS_NUM_PTLS_MINUS1_BITS: usize = 8;
const VPS_OLS_DPB_CHROMA_FORMAT_BITS: usize = 2;
const VPS_OLS_MODE_IDC_BITS: usize = 2;
const VPS_OLS_PTL_IDX_BITS: usize = 8;
const VPS_PTL_MAX_TID_BITS: usize = 3;
const VPS_VIDEO_PARAMETER_SET_ID_BITS: usize = 4;
const VUI_PAYLOAD_BITS: usize = 8;

/// H.266 A NAL unit header (`nal_unit_header()`, §7.3.1.2): two bytes.
pub const VVC_NAL_HEADER_LEN: usize = 2;
/// `nal_unit_type` shift in the second header byte (§7.3.1.2).
const NAL_TYPE_SHIFT: u8 = 3;
/// `nal_unit_type` mask after the shift (§7.3.1.2).
const NAL_TYPE_MASK: u8 = 0x1F;
/// `nuh_temporal_id_plus1` mask of the second header byte (§7.3.1.2).
const TEMPORAL_ID_MASK: u8 = 0x07;
/// `nuh_layer_id` mask of the first header byte (§7.3.1.2).
const LAYER_ID_MASK: u8 = 0x3F;

/// `profile_tier_level()` record of §7.3.3.1, with `general_constraints_info()`
/// of §7.3.3.2.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct VvcProfileTierLevel {
    pub(crate) general_profile_idc: u8,
    pub(crate) general_tier_flag: bool,
    pub(crate) general_level_idc: u8,
    pub(crate) ptl_frame_only_constraint_flag: bool,
    pub(crate) ptl_multilayer_enabled_flag: bool,
    pub(crate) gci_present_flag: bool,
    pub(crate) gci_flags: u64,
    pub(crate) gci_flags_high: u64,
    pub(crate) gci_num_additional_bits: u8,
    pub(crate) gci_additional_flags: u8,
    pub(crate) gci_reserved_bits: u64,
    pub(crate) gci_reserved_count: u8,
    pub(crate) ptl_sublayer_level_present_flag: Vec<bool>,
    pub(crate) sublayer_level_idc: Vec<u8>,
    pub(crate) general_sub_profile_idc: Vec<u32>,
}

/// `general_constraints_info()` bit layout of §7.3.3.2: 3 + 4 + 2 + 16 + 2 +
/// 43 bits before `gci_num_additional_bits`.
const GCI_HEAD_BITS: usize = 3 + 4 + 2 + 16 + 2 + 43;
/// Count above which the six extra constraint flags follow (§7.3.3.2).
const GCI_EXTRA_FLAG_THRESHOLD: u64 = 5;
/// `gci_num_additional_bits` above the threshold makes six named flags.
const GCI_EXTRA_FLAG_COUNT: usize = 6;

impl VvcProfileTierLevel {
    /// `general_profile_idc` (7 bits).
    pub fn general_profile_idc(&self) -> u8 {
        self.general_profile_idc
    }

    /// `general_tier_flag`.
    pub fn general_tier_flag(&self) -> bool {
        self.general_tier_flag
    }

    /// `general_level_idc` (8 bits).
    pub fn general_level_idc(&self) -> u8 {
        self.general_level_idc
    }

    /// `ptl_frame_only_constraint_flag`.
    pub fn ptl_frame_only_constraint_flag(&self) -> bool {
        self.ptl_frame_only_constraint_flag
    }

    /// `ptl_multilayer_enabled_flag`.
    pub fn ptl_multilayer_enabled_flag(&self) -> bool {
        self.ptl_multilayer_enabled_flag
    }

    /// The 79 constraint flags of `general_constraints_info()` (§7.3.3.2),
    /// bit `i` being the `i`-th flag in syntax order (0 is the first).
    pub fn gci_flags(&self) -> (u64, u64) {
        (self.gci_flags, self.gci_flags_high)
    }

    /// `ptl_sublayer_level_present_flag[i]` in syntax order.
    pub fn ptl_sublayer_level_present_flag(&self) -> &[bool] {
        &self.ptl_sublayer_level_present_flag
    }

    /// `sublayer_level_idc[i]` for each present sub-layer.
    pub fn sublayer_level_idc(&self) -> &[u8] {
        &self.sublayer_level_idc
    }

    /// `general_sub_profile_idc[j]`.
    pub fn general_sub_profile_idc(&self) -> &[u32] {
        &self.general_sub_profile_idc
    }

    fn parse(
        r: &mut BitReader,
        max_sublayers_minus1: u8,
        profile_tier_present: bool,
    ) -> Result<Self> {
        let (general_profile_idc, general_tier_flag) = if profile_tier_present {
            (
                r.read_bits(GENERAL_PROFILE_IDC_BITS, "general_profile_idc")? as u8,
                r.read_flag("general_tier_flag")?,
            )
        } else {
            (0, false)
        };
        let general_level_idc = r.read_bits(GENERAL_LEVEL_IDC_BITS, "general_level_idc")? as u8;
        let ptl_frame_only_constraint_flag = r.read_flag("ptl_frame_only_constraint_flag")?;
        let ptl_multilayer_enabled_flag = r.read_flag("ptl_multilayer_enabled_flag")?;
        let mut out = Self {
            general_profile_idc,
            general_tier_flag,
            general_level_idc,
            ptl_frame_only_constraint_flag,
            ptl_multilayer_enabled_flag,
            ..Self::default()
        };
        if profile_tier_present {
            Self::parse_gci(r, &mut out)?;
        }
        for _ in 0..max_sublayers_minus1 {
            out.ptl_sublayer_level_present_flag
                .push(r.read_flag("ptl_sublayer_level_present_flag[i]")?);
        }
        if max_sublayers_minus1 > 0 {
            r.align_to_byte("ptl_reserved_zero_bit")?;
        }
        for &present in &out.ptl_sublayer_level_present_flag {
            if present {
                out.sublayer_level_idc
                    .push(r.read_bits(SUBLAYER_LEVEL_IDC_I_BITS, "sublayer_level_idc[i]")? as u8);
            }
        }
        if profile_tier_present {
            let count = r.read_bits(PTL_NUM_SUB_PROFILES_BITS, "ptl_num_sub_profiles")? as u8;
            for _ in 0..count {
                out.general_sub_profile_idc.push(
                    r.read_bits(GENERAL_SUB_PROFILE_IDC_J_BITS, "general_sub_profile_idc[j]")?
                        as u32,
                );
            }
        }
        Ok(out)
    }

    /// `general_constraints_info()` of §7.3.3.2.
    fn parse_gci(r: &mut BitReader, out: &mut Self) -> Result<()> {
        out.gci_present_flag = r.read_flag("gci_present_flag")?;
        if !out.gci_present_flag {
            r.align_to_byte("gci_alignment_zero_bit")?;
            return Ok(());
        }
        let mut flags = 0u128;
        for i in 0..GCI_HEAD_BITS {
            if r.read_flag("general_constraints_info flag")? {
                flags |= 1u128 << i;
            }
        }
        out.gci_flags = flags as u64;
        out.gci_flags_high = (flags >> GCI_FLAGS_WORD_BITS) as u64;
        let additional = r.read_bits(GCI_NUM_ADDITIONAL_BITS_BITS, "gci_num_additional_bits")?;
        out.gci_num_additional_bits = additional as u8;
        let extra = if additional > GCI_EXTRA_FLAG_THRESHOLD {
            let mut bits = 0u8;
            for i in 0..GCI_EXTRA_FLAG_COUNT {
                if r.read_flag("gci additional constraint flag")? {
                    bits |= 1 << i;
                }
            }
            out.gci_additional_flags = bits;
            GCI_EXTRA_FLAG_COUNT as u64
        } else {
            0
        };
        let reserved = additional - extra;
        out.gci_reserved_count = reserved as u8;
        let stored = u64::from(u64::BITS);
        for i in 0..reserved {
            let flag = r.read_flag("gci_reserved_bit[i]")?;
            if i < stored && flag {
                out.gci_reserved_bits |= 1 << i;
            }
        }
        r.align_to_byte("gci_alignment_zero_bit")?;
        Ok(())
    }

    fn write(
        &self,
        w: &mut RbspWriter,
        max_sublayers_minus1: u8,
        profile_tier_present: bool,
    ) -> Result<()> {
        if profile_tier_present {
            w.bits(
                u64::from(self.general_profile_idc),
                GENERAL_PROFILE_IDC_BITS as u32,
                "general_profile_idc",
            )?;
            w.flag(self.general_tier_flag, "general_tier_flag")?;
        }
        w.bits(
            u64::from(self.general_level_idc),
            GENERAL_LEVEL_IDC_BITS as u32,
            "general_level_idc",
        )?;
        w.flag(
            self.ptl_frame_only_constraint_flag,
            "ptl_frame_only_constraint_flag",
        )?;
        w.flag(
            self.ptl_multilayer_enabled_flag,
            "ptl_multilayer_enabled_flag",
        )?;
        if profile_tier_present {
            self.write_gci(w)?;
        }
        if self.ptl_sublayer_level_present_flag.len() != usize::from(max_sublayers_minus1) {
            return Err(inconsistent(
                "ptl_sublayer_level_present_flag",
                self.ptl_sublayer_level_present_flag.len() as u64,
                "must hold one flag per sub-layer below the highest",
            ));
        }
        for &present in &self.ptl_sublayer_level_present_flag {
            w.flag(present, "ptl_sublayer_level_present_flag[i]")?;
        }
        if max_sublayers_minus1 > 0 {
            let pad = w.bits_written().next_multiple_of(u8::BITS as usize) - w.bits_written();
            for _ in 0..pad {
                w.flag(false, "ptl_reserved_zero_bit")?;
            }
        }
        let present_count = self
            .ptl_sublayer_level_present_flag
            .iter()
            .filter(|p| **p)
            .count();
        if self.sublayer_level_idc.len() != present_count {
            return Err(inconsistent(
                "sublayer_level_idc",
                self.sublayer_level_idc.len() as u64,
                "one level per present sub-layer",
            ));
        }
        for &level in &self.sublayer_level_idc {
            w.bits(
                u64::from(level),
                SUBLAYER_LEVEL_IDC_BITS as u32,
                "sublayer_level_idc",
            )?;
        }
        if profile_tier_present {
            if self.general_sub_profile_idc.len() > usize::from(u8::MAX) {
                return Err(inconsistent(
                    "ptl_num_sub_profiles",
                    self.general_sub_profile_idc.len() as u64,
                    "at most 255 sub-profiles",
                ));
            }
            w.bits(
                self.general_sub_profile_idc.len() as u64,
                PTL_NUM_SUB_PROFILES_BITS as u32,
                "ptl_num_sub_profiles",
            )?;
            for &idc in &self.general_sub_profile_idc {
                w.bits(
                    u64::from(idc),
                    GENERAL_SUB_PROFILE_IDC_BITS as u32,
                    "general_sub_profile_idc",
                )?;
            }
        }
        Ok(())
    }

    fn write_gci(&self, w: &mut RbspWriter) -> Result<()> {
        w.flag(self.gci_present_flag, "gci_present_flag")?;
        if !self.gci_present_flag {
            self.gci_zero_alignment(w)?;
            return Ok(());
        }
        let flags =
            u128::from(self.gci_flags) | (u128::from(self.gci_flags_high) << GCI_FLAGS_WORD_BITS);
        for i in 0..GCI_HEAD_BITS {
            w.flag((flags >> i) & 1 != 0, "general_constraints_info flag")?;
        }
        w.bits(
            u64::from(self.gci_num_additional_bits),
            GCI_NUM_ADDITIONAL_BITS_BITS as u32,
            "gci_num_additional_bits",
        )?;
        let extra = if self.gci_num_additional_bits > GCI_EXTRA_FLAG_THRESHOLD as u8 {
            for i in 0..GCI_EXTRA_FLAG_COUNT {
                w.flag(
                    self.gci_additional_flags >> i & 1 != 0,
                    "gci additional constraint flag",
                )?;
            }
            GCI_EXTRA_FLAG_COUNT as u8
        } else {
            0
        };
        let reserved = self.gci_num_additional_bits - extra;
        if reserved != self.gci_reserved_count {
            return Err(inconsistent(
                "gci_num_additional_bits",
                u64::from(self.gci_num_additional_bits),
                "the reserved bit count must match",
            ));
        }
        for i in 0..reserved {
            let bit = i < u64::BITS as u8 && self.gci_reserved_bits >> u32::from(i) & 1 != 0;
            w.flag(bit, "gci_reserved_bit[i]")?;
        }
        self.gci_zero_alignment(w)?;
        Ok(())
    }

    fn gci_zero_alignment(&self, w: &mut RbspWriter) -> Result<()> {
        let pad = w.bits_written().next_multiple_of(u8::BITS as usize) - w.bits_written();
        for _ in 0..pad {
            w.flag(false, "gci_alignment_zero_bit")?;
        }
        Ok(())
    }
}

/// A value the syntax cannot carry in the place it is written.
pub(crate) fn inconsistent(what: &'static str, value: u64, why: &'static str) -> Error {
    Error::InvalidValue(InvalidValue::new(what, value, why))
}

/// One `ref_pic_list_struct(listIdx, rplsIdx)` entry (§7.3.10).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VvcRefPicListEntry {
    pub(crate) inter_layer_ref_pic_flag: bool,
    pub(crate) st_ref_pic_flag: bool,
    pub(crate) abs_delta_poc_st: u32,
    pub(crate) strp_entry_sign_flag: bool,
    pub(crate) rpls_poc_lsb_lt: u8,
    pub(crate) ilrp_idx: u32,
}

/// One `ref_pic_list_struct(listIdx, rplsIdx)` (§7.3.10).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct VvcRefPicListStruct {
    pub(crate) num_ref_entries: u16,
    pub(crate) ltrp_in_header_flag: bool,
    pub(crate) entries: Vec<VvcRefPicListEntry>,
    /// `rpls_poc_lsb_lt` bit width: `sps_log2_max_pic_order_cnt_lsb_minus4 + 4`.
    pub(crate) poc_lsb_bits: u8,
}

impl VvcRefPicListStruct {
    /// A `ref_pic_list_struct()` carried in `ref_pic_lists()` (§7.3.9): the
    /// `ltrp_in_header_flag` is not present (`rplsIdx` is
    /// `sps_num_ref_pic_lists[listIdx]`) and is inferred to be 1 (§7.4.8).
    pub(crate) fn parse_in_header(
        r: &mut BitReader,
        sps: &VvcSequenceParameterSet,
        list_idx_count: usize,
    ) -> Result<Self> {
        let mut out = Self::parse(r, sps, list_idx_count, false)?;
        if sps.sps_long_term_ref_pics_flag {
            out.ltrp_in_header_flag = true;
        }
        Ok(out)
    }

    fn parse(
        r: &mut BitReader,
        sps: &VvcSequenceParameterSet,
        rpls_idx: usize,
        in_sps: bool,
    ) -> Result<Self> {
        let num_ref_entries = r.read_ue("num_ref_entries")?;
        if num_ref_entries > u64::from(u16::MAX) {
            return Err(invalid_count("num_ref_entries", num_ref_entries));
        }
        let ltrp_in_header_flag = if sps.sps_long_term_ref_pics_flag
            && rpls_idx < sps.sps_num_ref_pic_lists_in_sps
            && num_ref_entries > 0
        {
            r.read_flag("ltrp_in_header_flag")?
        } else {
            false
        };
        let _ = in_sps;
        let mut entries = Vec::new();
        for _ in 0..num_ref_entries {
            let mut entry = VvcRefPicListEntry {
                inter_layer_ref_pic_flag: false,
                st_ref_pic_flag: false,
                abs_delta_poc_st: 0,
                strp_entry_sign_flag: false,
                rpls_poc_lsb_lt: 0,
                ilrp_idx: 0,
            };
            if sps.sps_inter_layer_prediction_enabled_flag {
                entry.inter_layer_ref_pic_flag = r.read_flag("inter_layer_ref_pic_flag")?;
            }
            if !entry.inter_layer_ref_pic_flag {
                entry.st_ref_pic_flag = if sps.sps_long_term_ref_pics_flag {
                    r.read_flag("st_ref_pic_flag")?
                } else {
                    true
                };
                if entry.st_ref_pic_flag {
                    let abs_delta = r.read_ue("abs_delta_poc_st")?;
                    if abs_delta > u64::from(u32::MAX) {
                        return Err(invalid_count("abs_delta_poc_st", abs_delta));
                    }
                    entry.abs_delta_poc_st = abs_delta as u32;
                    let effective = if (sps.sps_weighted_pred_flag || sps.sps_weighted_bipred_flag)
                        && !entries.is_empty()
                    {
                        abs_delta
                    } else {
                        abs_delta.saturating_add(1)
                    };
                    if effective > 0 {
                        entry.strp_entry_sign_flag = r.read_flag("strp_entry_sign_flag")?;
                    }
                } else if !ltrp_in_header_flag {
                    entry.rpls_poc_lsb_lt = r.read_bits(
                        usize::from(
                            sps.sps_log2_max_pic_order_cnt_lsb_minus4 + POC_LSB_MINUS4_OFFSET,
                        ),
                        "rpls_poc_lsb_lt",
                    )? as u8;
                }
            } else {
                let idx = r.read_ue("ilrp_idx")?;
                if idx > u64::from(u32::MAX) {
                    return Err(invalid_count("ilrp_idx", idx));
                }
                entry.ilrp_idx = idx as u32;
            }
            entries.push(entry);
        }
        Ok(Self {
            num_ref_entries: num_ref_entries as u16,
            ltrp_in_header_flag,
            entries,
            poc_lsb_bits: sps.sps_log2_max_pic_order_cnt_lsb_minus4 + POC_LSB_MINUS4_OFFSET,
        })
    }

    fn write(&self, w: &mut RbspWriter, sps: &VvcSequenceParameterSet) -> Result<()> {
        w.ue(u64::from(self.num_ref_entries), "num_ref_entries")?;
        if self.entries.len() != usize::from(self.num_ref_entries) {
            return Err(inconsistent(
                "num_ref_entries",
                u64::from(self.num_ref_entries),
                "one entry per reference",
            ));
        }
        if sps.sps_long_term_ref_pics_flag && self.num_ref_entries > 0 {
            w.flag(self.ltrp_in_header_flag, "ltrp_in_header_flag")?;
        }
        let mut first = true;
        for entry in &self.entries {
            if sps.sps_inter_layer_prediction_enabled_flag {
                w.flag(entry.inter_layer_ref_pic_flag, "inter_layer_ref_pic_flag")?;
            }
            if !entry.inter_layer_ref_pic_flag {
                if sps.sps_long_term_ref_pics_flag {
                    w.flag(entry.st_ref_pic_flag, "st_ref_pic_flag")?;
                }
                if entry.st_ref_pic_flag {
                    w.ue(u64::from(entry.abs_delta_poc_st), "abs_delta_poc_st")?;
                    let effective =
                        if (sps.sps_weighted_pred_flag || sps.sps_weighted_bipred_flag) && !first {
                            u64::from(entry.abs_delta_poc_st)
                        } else {
                            u64::from(entry.abs_delta_poc_st).saturating_add(1)
                        };
                    if effective > 0 {
                        w.flag(entry.strp_entry_sign_flag, "strp_entry_sign_flag")?;
                    }
                } else if !self.ltrp_in_header_flag {
                    w.dynamic_bits(
                        u64::from(entry.rpls_poc_lsb_lt),
                        u32::from(
                            sps.sps_log2_max_pic_order_cnt_lsb_minus4 + POC_LSB_MINUS4_OFFSET,
                        ),
                        "rpls_poc_lsb_lt",
                    )?;
                }
            } else {
                w.ue(u64::from(entry.ilrp_idx), "ilrp_idx")?;
            }
            first = false;
        }
        Ok(())
    }
}

pub(crate) fn invalid_count(what: &'static str, value: u64) -> Error {
    Error::InvalidValue(InvalidValue::new(
        what,
        value,
        "out of the range the syntax allows",
    ))
}

/// `general_timing_hrd_parameters()` (§7.3.5.1).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct VvcGeneralHrd {
    pub(crate) num_units_in_tick: u32,
    pub(crate) time_scale: u32,
    pub(crate) general_nal_hrd_params_present_flag: bool,
    pub(crate) general_vcl_hrd_params_present_flag: bool,
    pub(crate) general_same_pic_timing_in_all_ols_flag: bool,
    pub(crate) general_du_hrd_params_present_flag: bool,
    pub(crate) tick_divisor_minus2: u8,
    pub(crate) bit_rate_scale: u8,
    pub(crate) cpb_size_scale: u8,
    pub(crate) cpb_size_du_scale: u8,
    pub(crate) hrd_cpb_cnt_minus1: u32,
}

impl VvcGeneralHrd {
    fn parse(r: &mut BitReader) -> Result<Self> {
        let mut out = Self {
            num_units_in_tick: r.read_bits(NUM_UNITS_IN_TICK_BITS, "num_units_in_tick")? as u32,
            time_scale: r.read_bits(TIME_SCALE_BITS, "time_scale")? as u32,
            ..Self::default()
        };
        out.general_nal_hrd_params_present_flag =
            r.read_flag("general_nal_hrd_params_present_flag")?;
        out.general_vcl_hrd_params_present_flag =
            r.read_flag("general_vcl_hrd_params_present_flag")?;
        if out.general_nal_hrd_params_present_flag || out.general_vcl_hrd_params_present_flag {
            out.general_same_pic_timing_in_all_ols_flag =
                r.read_flag("general_same_pic_timing_in_all_ols_flag")?;
            out.general_du_hrd_params_present_flag =
                r.read_flag("general_du_hrd_params_present_flag")?;
            if out.general_du_hrd_params_present_flag {
                out.tick_divisor_minus2 =
                    r.read_bits(TICK_DIVISOR_MINUS2_BITS, "tick_divisor_minus2")? as u8;
            }
            out.bit_rate_scale = r.read_bits(BIT_RATE_SCALE_BITS, "bit_rate_scale")? as u8;
            out.cpb_size_scale = r.read_bits(CPB_SIZE_SCALE_BITS, "cpb_size_scale")? as u8;
            if out.general_du_hrd_params_present_flag {
                out.cpb_size_du_scale =
                    r.read_bits(CPB_SIZE_DU_SCALE_BITS, "cpb_size_du_scale")? as u8;
            }
            out.hrd_cpb_cnt_minus1 = r.read_cpb_cnt_minus1("hrd_cpb_cnt_minus1")?;
        }
        Ok(out)
    }

    fn write(&self, w: &mut RbspWriter) -> Result<()> {
        w.bits(
            u64::from(self.num_units_in_tick),
            NUM_UNITS_IN_TICK_BITS as u32,
            "num_units_in_tick",
        )?;
        w.bits(
            u64::from(self.time_scale),
            TIME_SCALE_BITS as u32,
            "time_scale",
        )?;
        w.flag(
            self.general_nal_hrd_params_present_flag,
            "general_nal_hrd_params_present_flag",
        )?;
        w.flag(
            self.general_vcl_hrd_params_present_flag,
            "general_vcl_hrd_params_present_flag",
        )?;
        if self.general_nal_hrd_params_present_flag || self.general_vcl_hrd_params_present_flag {
            w.flag(
                self.general_same_pic_timing_in_all_ols_flag,
                "general_same_pic_timing_in_all_ols_flag",
            )?;
            w.flag(
                self.general_du_hrd_params_present_flag,
                "general_du_hrd_params_present_flag",
            )?;
            if self.general_du_hrd_params_present_flag {
                w.bits(
                    u64::from(self.tick_divisor_minus2),
                    TICK_DIVISOR_MINUS2_BITS as u32,
                    "tick_divisor_minus2",
                )?;
            }
            w.bits(
                u64::from(self.bit_rate_scale),
                BIT_RATE_SCALE_BITS as u32,
                "bit_rate_scale",
            )?;
            w.bits(
                u64::from(self.cpb_size_scale),
                CPB_SIZE_SCALE_BITS as u32,
                "cpb_size_scale",
            )?;
            if self.general_du_hrd_params_present_flag {
                w.bits(
                    u64::from(self.cpb_size_du_scale),
                    CPB_SIZE_DU_SCALE_BITS as u32,
                    "cpb_size_du_scale",
                )?;
            }
            w.ue(u64::from(self.hrd_cpb_cnt_minus1), "hrd_cpb_cnt_minus1")?;
        }
        Ok(())
    }
}

/// `sublayer_hrd_parameters(subLayerId)` (§7.3.5.3).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct VvcSublayerHrd {
    pub(crate) entries: Vec<VvcCpb>,
}

/// One CPB entry of `sublayer_hrd_parameters()`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct VvcCpb {
    pub(crate) bit_rate_value_minus1: u32,
    pub(crate) cpb_size_value_minus1: u32,
    pub(crate) cpb_size_du_value_minus1: u32,
    pub(crate) bit_rate_du_value_minus1: u32,
    pub(crate) cbr_flag: bool,
}

impl VvcSublayerHrd {
    fn parse(r: &mut BitReader, general: &VvcGeneralHrd) -> Result<Self> {
        let mut entries = Vec::new();
        for _ in 0..=general.hrd_cpb_cnt_minus1 {
            let mut cpb = VvcCpb {
                bit_rate_value_minus1: read_u32(r, "bit_rate_value_minus1")?,
                cpb_size_value_minus1: read_u32(r, "cpb_size_value_minus1")?,
                ..VvcCpb::default()
            };
            if general.general_du_hrd_params_present_flag {
                cpb.cpb_size_du_value_minus1 = read_u32(r, "cpb_size_du_value_minus1")?;
                cpb.bit_rate_du_value_minus1 = read_u32(r, "bit_rate_du_value_minus1")?;
            }
            cpb.cbr_flag = r.read_flag("cbr_flag")?;
            entries.push(cpb);
        }
        Ok(Self { entries })
    }

    fn write(&self, w: &mut RbspWriter, general: &VvcGeneralHrd) -> Result<()> {
        let want = general.hrd_cpb_cnt_minus1 as usize + 1;
        if self.entries.len() != want {
            return Err(inconsistent(
                "sublayer_hrd_parameters",
                self.entries.len() as u64,
                "entry count",
            ));
        }
        for cpb in &self.entries {
            w.ue(
                u64::from(cpb.bit_rate_value_minus1),
                "bit_rate_value_minus1",
            )?;
            w.ue(
                u64::from(cpb.cpb_size_value_minus1),
                "cpb_size_value_minus1",
            )?;
            if general.general_du_hrd_params_present_flag {
                w.ue(
                    u64::from(cpb.cpb_size_du_value_minus1),
                    "cpb_size_du_value_minus1",
                )?;
                w.ue(
                    u64::from(cpb.bit_rate_du_value_minus1),
                    "bit_rate_du_value_minus1",
                )?;
            }
            w.flag(cpb.cbr_flag, "cbr_flag")?;
        }
        Ok(())
    }
}

fn read_u32(r: &mut BitReader, what: &'static str) -> Result<u32> {
    let value = r.read_ue(what)?;
    if value > u64::from(u32::MAX) {
        return Err(invalid_count(what, value));
    }
    Ok(value as u32)
}

/// One sub-layer of `ols_timing_hrd_parameters()` (§7.3.5.2).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct VvcOlsTimingHrd {
    pub(crate) fixed_pic_rate_general_flag: bool,
    pub(crate) fixed_pic_rate_within_cvs_flag: bool,
    pub(crate) elemental_duration_in_tc_minus1: u32,
    pub(crate) low_delay_hrd_flag: bool,
    pub(crate) nal: Option<VvcSublayerHrd>,
    pub(crate) vcl: Option<VvcSublayerHrd>,
    /// Index of the sub-layer (`firstSubLayer` on the syntax).
    pub(crate) sub_layer: u8,
}

impl VvcOlsTimingHrd {
    fn parse(r: &mut BitReader, general: &VvcGeneralHrd, sub_layer: u8) -> Result<Self> {
        let mut out = Self {
            sub_layer,
            ..Self::default()
        };
        out.fixed_pic_rate_general_flag = r.read_flag("fixed_pic_rate_general_flag")?;
        out.fixed_pic_rate_within_cvs_flag = if out.fixed_pic_rate_general_flag {
            true
        } else {
            r.read_flag("fixed_pic_rate_within_cvs_flag")?
        };
        let hrd_present = general.general_nal_hrd_params_present_flag
            || general.general_vcl_hrd_params_present_flag;
        if out.fixed_pic_rate_within_cvs_flag {
            out.elemental_duration_in_tc_minus1 = read_u32(r, "elemental_duration_in_tc_minus1")?;
        } else if hrd_present && general.hrd_cpb_cnt_minus1 == 0 {
            out.low_delay_hrd_flag = r.read_flag("low_delay_hrd_flag")?;
        }
        if general.general_nal_hrd_params_present_flag {
            out.nal = Some(VvcSublayerHrd::parse(r, general)?);
        }
        if general.general_vcl_hrd_params_present_flag {
            out.vcl = Some(VvcSublayerHrd::parse(r, general)?);
        }
        Ok(out)
    }

    fn write(&self, w: &mut RbspWriter, general: &VvcGeneralHrd) -> Result<()> {
        w.flag(
            self.fixed_pic_rate_general_flag,
            "fixed_pic_rate_general_flag",
        )?;
        if !self.fixed_pic_rate_general_flag {
            w.flag(
                self.fixed_pic_rate_within_cvs_flag,
                "fixed_pic_rate_within_cvs_flag",
            )?;
        }
        let hrd_present = general.general_nal_hrd_params_present_flag
            || general.general_vcl_hrd_params_present_flag;
        if self.fixed_pic_rate_within_cvs_flag {
            w.ue(
                u64::from(self.elemental_duration_in_tc_minus1),
                "elemental_duration_in_tc_minus1",
            )?;
        } else if hrd_present && general.hrd_cpb_cnt_minus1 == 0 {
            w.flag(self.low_delay_hrd_flag, "low_delay_hrd_flag")?;
        }
        if general.general_nal_hrd_params_present_flag {
            let nal = self
                .nal
                .as_ref()
                .ok_or_else(|| inconsistent("sublayer_hrd_parameters", 0, "missing NAL HRD"))?;
            nal.write(w, general)?;
        }
        if general.general_vcl_hrd_params_present_flag {
            let vcl = self
                .vcl
                .as_ref()
                .ok_or_else(|| inconsistent("sublayer_hrd_parameters", 0, "missing VCL HRD"))?;
            vcl.write(w, general)?;
        }
        Ok(())
    }
}

/// `dpb_parameters(MaxSubLayersMinus1, subLayerInfoFlag)` (§7.3.4).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct VvcDpbParameters {
    pub(crate) entries: Vec<VvcDpbEntry>,
}

/// One sub-layer of `dpb_parameters()`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct VvcDpbEntry {
    pub(crate) sub_layer: u8,
    pub(crate) dpb_max_dec_pic_buffering_minus1: u32,
    pub(crate) dpb_max_num_reorder_pics: u32,
    pub(crate) dpb_max_latency_increase_plus1: u32,
}

impl VvcDpbParameters {
    fn parse(
        r: &mut BitReader,
        max_sub_layers_minus1: u8,
        sub_layer_info_flag: bool,
    ) -> Result<Self> {
        let first = if sub_layer_info_flag {
            0
        } else {
            max_sub_layers_minus1
        };
        let mut entries = Vec::new();
        for sub_layer in first..=max_sub_layers_minus1 {
            entries.push(VvcDpbEntry {
                sub_layer,
                dpb_max_dec_pic_buffering_minus1: read_u32(r, "dpb_max_dec_pic_buffering_minus1")?,
                dpb_max_num_reorder_pics: read_u32(r, "dpb_max_num_reorder_pics")?,
                dpb_max_latency_increase_plus1: read_u32(r, "dpb_max_latency_increase_plus1")?,
            });
        }
        Ok(Self { entries })
    }

    fn write(
        &self,
        w: &mut RbspWriter,
        max_sub_layers_minus1: u8,
        sub_layer_info_flag: bool,
    ) -> Result<()> {
        let first = if sub_layer_info_flag {
            0
        } else {
            max_sub_layers_minus1
        };
        let want = usize::from(max_sub_layers_minus1 - first) + 1;
        if self.entries.len() != want {
            return Err(inconsistent(
                "dpb_parameters",
                self.entries.len() as u64,
                "one entry per sub-layer",
            ));
        }
        for entry in &self.entries {
            w.ue(
                u64::from(entry.dpb_max_dec_pic_buffering_minus1),
                "dpb_max_dec_pic_buffering_minus1",
            )?;
            w.ue(
                u64::from(entry.dpb_max_num_reorder_pics),
                "dpb_max_num_reorder_pics",
            )?;
            w.ue(
                u64::from(entry.dpb_max_latency_increase_plus1),
                "dpb_max_latency_increase_plus1",
            )?;
        }
        Ok(())
    }
}

/// `video_parameter_set_rbsp()` (§7.3.2.3), every field kept.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct VvcVideoParameterSet {
    pub(crate) vps_video_parameter_set_id: u8,
    pub(crate) vps_max_layers_minus1: u8,
    pub(crate) vps_max_sublayers_minus1: u8,
    pub(crate) vps_default_ptl_dpb_hrd_max_tid_flag: bool,
    pub(crate) vps_all_independent_layers_flag: bool,
    pub(crate) layers: Vec<VvcVpsLayer>,
    pub(crate) vps_each_layer_is_an_ols_flag: bool,
    pub(crate) vps_ols_mode_idc: u8,
    pub(crate) vps_num_output_layer_sets_minus2: u8,
    pub(crate) vps_ols_output_layer_flag: Vec<Vec<bool>>,
    pub(crate) vps_num_ptls_minus1: u8,
    pub(crate) vps_pt_present_flag: Vec<bool>,
    pub(crate) vps_ptl_max_tid: Vec<u8>,
    pub(crate) vps_ptls: Vec<VvcProfileTierLevel>,
    pub(crate) vps_ols_ptl_idx: Vec<u8>,
    pub(crate) vps_num_dpb_params_minus1: u32,
    pub(crate) vps_sublayer_dpb_params_present_flag: bool,
    pub(crate) vps_dpb_params: Vec<(u8, VvcDpbParameters)>,
    pub(crate) vps_ols_dpb_pic_width: Vec<u32>,
    pub(crate) vps_ols_dpb_pic_height: Vec<u32>,
    pub(crate) vps_ols_dpb_chroma_format: Vec<u8>,
    pub(crate) vps_ols_dpb_bitdepth_minus8: Vec<u32>,
    pub(crate) vps_ols_dpb_params_idx: Vec<u32>,
    pub(crate) vps_timing_hrd_params_present_flag: bool,
    pub(crate) vps_general_hrd: Option<VvcGeneralHrd>,
    pub(crate) vps_sublayer_cpb_params_present_flag: bool,
    pub(crate) vps_num_ols_timing_hrd_params_minus1: u32,
    pub(crate) vps_ols_timing_hrd: Vec<(u8, Vec<VvcOlsTimingHrd>)>,
    pub(crate) vps_ols_timing_hrd_idx: Vec<u32>,
    pub(crate) vps_extension_flag: bool,
    pub(crate) vps_extension_data_bits: Vec<bool>,
    pub(crate) trailing_zero_bytes: u8,
}

/// Layer fields of the VPS.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct VvcVpsLayer {
    pub(crate) vps_layer_id: u8,
    pub(crate) vps_independent_layer_flag: bool,
    pub(crate) vps_max_tid_ref_present_flag: bool,
    pub(crate) vps_direct_ref_layer_flag: Vec<bool>,
    pub(crate) vps_max_tid_il_ref_pics_plus1: Vec<u8>,
}

impl VvcVideoParameterSet {
    fn parse_reader(r: &mut BitReader) -> Result<Self> {
        let mut out = Self {
            vps_video_parameter_set_id: r.read_bits(
                VPS_VIDEO_PARAMETER_SET_ID_BITS,
                "vps_video_parameter_set_id",
            )? as u8,
            vps_max_layers_minus1: r
                .read_bits(VPS_MAX_LAYERS_MINUS1_BITS, "vps_max_layers_minus1")?
                as u8,
            vps_max_sublayers_minus1: r
                .read_bits(VPS_MAX_SUBLAYERS_MINUS1_BITS, "vps_max_sublayers_minus1")?
                as u8,
            ..Self::default()
        };
        if out.vps_max_layers_minus1 > 0 && out.vps_max_sublayers_minus1 > 0 {
            out.vps_default_ptl_dpb_hrd_max_tid_flag =
                r.read_flag("vps_default_ptl_dpb_hrd_max_tid_flag")?;
        }
        if out.vps_max_layers_minus1 > 0 {
            out.vps_all_independent_layers_flag = r.read_flag("vps_all_independent_layers_flag")?;
        }
        for i in 0..=out.vps_max_layers_minus1 {
            let mut layer = VvcVpsLayer {
                vps_layer_id: r.read_bits(VPS_LAYER_ID_BITS, "vps_layer_id")? as u8,
                ..VvcVpsLayer::default()
            };
            if i > 0 && !out.vps_all_independent_layers_flag {
                layer.vps_independent_layer_flag = r.read_flag("vps_independent_layer_flag")?;
                if !layer.vps_independent_layer_flag {
                    layer.vps_max_tid_ref_present_flag =
                        r.read_flag("vps_max_tid_ref_present_flag")?;
                    for _ in 0..i {
                        let direct = r.read_flag("vps_direct_ref_layer_flag")?;
                        layer.vps_direct_ref_layer_flag.push(direct);
                        if layer.vps_max_tid_ref_present_flag && direct {
                            layer.vps_max_tid_il_ref_pics_plus1.push(r.read_bits(
                                VPS_MAX_TID_IL_REF_PICS_PLUS1_BITS,
                                "vps_max_tid_il_ref_pics_plus1",
                            )?
                                as u8);
                        }
                    }
                }
            }
            out.layers.push(layer);
        }
        if out.vps_max_layers_minus1 > 0 {
            if out.vps_all_independent_layers_flag {
                out.vps_each_layer_is_an_ols_flag = r.read_flag("vps_each_layer_is_an_ols_flag")?;
            }
            if !out.vps_each_layer_is_an_ols_flag {
                if !out.vps_all_independent_layers_flag {
                    out.vps_ols_mode_idc =
                        r.read_bits(VPS_OLS_MODE_IDC_BITS, "vps_ols_mode_idc")? as u8;
                }
                if out.vps_ols_mode_idc == OLS_MODE_EXPLICIT {
                    out.vps_num_output_layer_sets_minus2 = r.read_bits(
                        VPS_NUM_OUTPUT_LAYER_SETS_MINUS2_BITS,
                        "vps_num_output_layer_sets_minus2",
                    )? as u8;
                    for _ in 1..=u16::from(out.vps_num_output_layer_sets_minus2) + 1 {
                        let mut flags = Vec::new();
                        for _ in 0..=out.vps_max_layers_minus1 {
                            flags.push(r.read_flag("vps_ols_output_layer_flag")?);
                        }
                        out.vps_ols_output_layer_flag.push(flags);
                    }
                }
            }
        }
        out.vps_num_ptls_minus1 =
            r.read_bits(VPS_NUM_PTLS_MINUS1_BITS, "vps_num_ptls_minus1")? as u8;
        for i in 0..=out.vps_num_ptls_minus1 {
            if i > 0 {
                out.vps_pt_present_flag
                    .push(r.read_flag("vps_pt_present_flag")?);
            } else {
                out.vps_pt_present_flag.push(true);
            }
            if !out.vps_default_ptl_dpb_hrd_max_tid_flag {
                out.vps_ptl_max_tid
                    .push(r.read_bits(VPS_PTL_MAX_TID_BITS, "vps_ptl_max_tid")? as u8);
            } else {
                out.vps_ptl_max_tid.push(out.vps_max_sublayers_minus1);
            }
        }
        r.align_to_byte("vps_ptl_alignment_zero_bit")?;
        for i in 0..=out.vps_num_ptls_minus1 {
            out.vps_ptls.push(VvcProfileTierLevel::parse(
                r,
                out.vps_ptl_max_tid[usize::from(i)],
                out.vps_pt_present_flag[usize::from(i)],
            )?);
        }
        let total_olss = vps_total_num_olss(&out);
        if out.vps_num_ptls_minus1 > 0 && usize::from(out.vps_num_ptls_minus1) + 1 != total_olss {
            for _ in 0..total_olss {
                out.vps_ols_ptl_idx
                    .push(r.read_bits(VPS_OLS_PTL_IDX_BITS, "vps_ols_ptl_idx")? as u8);
            }
        }
        if !out.vps_each_layer_is_an_ols_flag {
            out.vps_num_dpb_params_minus1 = read_u32(r, "vps_num_dpb_params_minus1")?;
            if out.vps_max_sublayers_minus1 > 0 {
                out.vps_sublayer_dpb_params_present_flag =
                    r.read_flag("vps_sublayer_dpb_params_present_flag")?;
            }
            let vps_num_dpb_params = out.vps_num_dpb_params_minus1 as usize + 1;
            for _ in 0..vps_num_dpb_params {
                let max_tid = if !out.vps_default_ptl_dpb_hrd_max_tid_flag {
                    r.read_bits(VPS_DPB_MAX_TID_BITS, "vps_dpb_max_tid")? as u8
                } else {
                    out.vps_max_sublayers_minus1
                };
                out.vps_dpb_params.push((
                    max_tid,
                    VvcDpbParameters::parse(r, max_tid, out.vps_sublayer_dpb_params_present_flag)?,
                ));
            }
            let num_multi_layer_olss = vps_num_multi_layer_olss(&out);
            for _ in 0..num_multi_layer_olss {
                out.vps_ols_dpb_pic_width
                    .push(read_u32(r, "vps_ols_dpb_pic_width")?);
                out.vps_ols_dpb_pic_height
                    .push(read_u32(r, "vps_ols_dpb_pic_height")?);
                out.vps_ols_dpb_chroma_format.push(
                    r.read_bits(VPS_OLS_DPB_CHROMA_FORMAT_BITS, "vps_ols_dpb_chroma_format")? as u8,
                );
                out.vps_ols_dpb_bitdepth_minus8
                    .push(read_u32(r, "vps_ols_dpb_bitdepth_minus8")?);
                if vps_num_dpb_params > 1 && vps_num_dpb_params != num_multi_layer_olss {
                    out.vps_ols_dpb_params_idx
                        .push(read_u32(r, "vps_ols_dpb_params_idx")?);
                }
            }
            out.vps_timing_hrd_params_present_flag =
                r.read_flag("vps_timing_hrd_params_present_flag")?;
            if out.vps_timing_hrd_params_present_flag {
                let general = VvcGeneralHrd::parse(r)?;
                if out.vps_max_sublayers_minus1 > 0 {
                    out.vps_sublayer_cpb_params_present_flag =
                        r.read_flag("vps_sublayer_cpb_params_present_flag")?;
                }
                out.vps_num_ols_timing_hrd_params_minus1 =
                    read_u32(r, "vps_num_ols_timing_hrd_params_minus1")?;
                for _ in 0..=out.vps_num_ols_timing_hrd_params_minus1 {
                    let max_tid = if !out.vps_default_ptl_dpb_hrd_max_tid_flag {
                        r.read_bits(VPS_HRD_MAX_TID_BITS, "vps_hrd_max_tid")? as u8
                    } else {
                        out.vps_max_sublayers_minus1
                    };
                    let first = if out.vps_sublayer_cpb_params_present_flag {
                        0
                    } else {
                        max_tid
                    };
                    let mut hrds = Vec::new();
                    for sub_layer in first..=max_tid {
                        hrds.push(VvcOlsTimingHrd::parse(r, &general, sub_layer)?);
                    }
                    out.vps_ols_timing_hrd.push((max_tid, hrds));
                }
                out.vps_general_hrd = Some(general);
                if out.vps_num_ols_timing_hrd_params_minus1 > 0
                    && out.vps_num_ols_timing_hrd_params_minus1 as usize + 1 != num_multi_layer_olss
                {
                    for _ in 0..num_multi_layer_olss {
                        out.vps_ols_timing_hrd_idx
                            .push(read_u32(r, "vps_ols_timing_hrd_idx")?);
                    }
                }
            }
        }
        out.vps_extension_flag = r.read_flag("vps_extension_flag")?;
        if out.vps_extension_flag {
            out.vps_extension_data_bits = read_extension_data_bits(r)?;
        }
        Ok(out)
    }
}

/// The `more_rbsp_data()` loop of an extension flag: a run of single bits.
fn read_extension_data_bits(r: &mut BitReader) -> Result<Vec<bool>> {
    let mut bits = Vec::new();
    while r.more_rbsp_data() {
        bits.push(r.read_flag("extension_data_flag")?);
    }
    Ok(bits)
}

fn vps_total_num_olss(vps: &VvcVideoParameterSet) -> usize {
    if vps.vps_each_layer_is_an_ols_flag {
        usize::from(vps.vps_max_layers_minus1) + 1
    } else if vps.vps_ols_mode_idc == OLS_MODE_EXPLICIT {
        usize::from(vps.vps_num_output_layer_sets_minus2) + OLS_EXPLICIT_EXTRA
    } else {
        1
    }
}

fn vps_num_multi_layer_olss(vps: &VvcVideoParameterSet) -> usize {
    if vps.vps_ols_mode_idc == OLS_MODE_EXPLICIT {
        usize::from(vps.vps_num_output_layer_sets_minus2) + 1
    } else {
        vps_total_num_olss(vps)
    }
}

impl VvcVideoParameterSet {
    fn write(&self, w: &mut RbspWriter) -> Result<()> {
        w.bits(
            u64::from(self.vps_video_parameter_set_id),
            VPS_VIDEO_PARAMETER_SET_ID_BITS as u32,
            "vps_video_parameter_set_id",
        )?;
        w.bits(
            u64::from(self.vps_max_layers_minus1),
            VPS_MAX_LAYERS_MINUS1_BITS as u32,
            "vps_max_layers_minus1",
        )?;
        w.bits(
            u64::from(self.vps_max_sublayers_minus1),
            VPS_MAX_SUBLAYERS_MINUS1_BITS as u32,
            "vps_max_sublayers_minus1",
        )?;
        if self.vps_max_layers_minus1 > 0 && self.vps_max_sublayers_minus1 > 0 {
            w.flag(
                self.vps_default_ptl_dpb_hrd_max_tid_flag,
                "vps_default_ptl_dpb_hrd_max_tid_flag",
            )?;
        }
        if self.vps_max_layers_minus1 > 0 {
            w.flag(
                self.vps_all_independent_layers_flag,
                "vps_all_independent_layers_flag",
            )?;
        }
        if self.layers.len() != usize::from(self.vps_max_layers_minus1) + 1 {
            return Err(inconsistent(
                "vps_layer_id",
                self.layers.len() as u64,
                "one layer per id",
            ));
        }
        for (i, layer) in self.layers.iter().enumerate() {
            w.bits(
                u64::from(layer.vps_layer_id),
                VPS_LAYER_ID_BITS as u32,
                "vps_layer_id",
            )?;
            if i > 0 && !self.vps_all_independent_layers_flag {
                w.flag(
                    layer.vps_independent_layer_flag,
                    "vps_independent_layer_flag",
                )?;
                if !layer.vps_independent_layer_flag {
                    w.flag(
                        layer.vps_max_tid_ref_present_flag,
                        "vps_max_tid_ref_present_flag",
                    )?;
                    if layer.vps_direct_ref_layer_flag.len() != i {
                        return Err(inconsistent(
                            "vps_direct_ref_layer_flag",
                            layer.vps_direct_ref_layer_flag.len() as u64,
                            "one per lower layer",
                        ));
                    }
                    let mut tid_idx = 0usize;
                    for &direct in &layer.vps_direct_ref_layer_flag {
                        w.flag(direct, "vps_direct_ref_layer_flag")?;
                        if layer.vps_max_tid_ref_present_flag && direct {
                            let value = layer
                                .vps_max_tid_il_ref_pics_plus1
                                .get(tid_idx)
                                .copied()
                                .ok_or_else(|| {
                                inconsistent(
                                    "vps_max_tid_il_ref_pics_plus1",
                                    tid_idx as u64,
                                    "missing value",
                                )
                            })?;
                            w.bits(
                                u64::from(value),
                                VPS_MAX_TID_IL_REF_PICS_PLUS1_BITS as u32,
                                "vps_max_tid_il_ref_pics_plus1",
                            )?;
                            tid_idx += 1;
                        }
                    }
                }
            }
        }
        if self.vps_max_layers_minus1 > 0 {
            if self.vps_all_independent_layers_flag {
                w.flag(
                    self.vps_each_layer_is_an_ols_flag,
                    "vps_each_layer_is_an_ols_flag",
                )?;
            }
            if !self.vps_each_layer_is_an_ols_flag {
                if !self.vps_all_independent_layers_flag {
                    w.bits(
                        u64::from(self.vps_ols_mode_idc),
                        VPS_OLS_MODE_IDC_BITS as u32,
                        "vps_ols_mode_idc",
                    )?;
                }
                if self.vps_ols_mode_idc == OLS_MODE_EXPLICIT {
                    w.bits(
                        u64::from(self.vps_num_output_layer_sets_minus2),
                        VPS_NUM_OUTPUT_LAYER_SETS_MINUS2_BITS as u32,
                        "vps_num_output_layer_sets_minus2",
                    )?;
                    let want = usize::from(self.vps_num_output_layer_sets_minus2) + 1;
                    if self.vps_ols_output_layer_flag.len() != want {
                        return Err(inconsistent(
                            "vps_ols_output_layer_flag",
                            self.vps_ols_output_layer_flag.len() as u64,
                            "one row per output layer set",
                        ));
                    }
                    for row in &self.vps_ols_output_layer_flag {
                        if row.len() != usize::from(self.vps_max_layers_minus1) + 1 {
                            return Err(inconsistent(
                                "vps_ols_output_layer_flag",
                                row.len() as u64,
                                "one bit per layer",
                            ));
                        }
                        for &flag in row {
                            w.flag(flag, "vps_ols_output_layer_flag")?;
                        }
                    }
                }
            }
        }
        w.bits(
            u64::from(self.vps_num_ptls_minus1),
            VPS_NUM_PTLS_MINUS1_BITS as u32,
            "vps_num_ptls_minus1",
        )?;
        let ptl_count = usize::from(self.vps_num_ptls_minus1) + 1;
        if self.vps_pt_present_flag.len() != ptl_count || self.vps_ptls.len() != ptl_count {
            return Err(inconsistent(
                "vps_num_ptls_minus1",
                u64::from(self.vps_num_ptls_minus1),
                "one PTL per index",
            ));
        }
        for i in 0..ptl_count {
            if i > 0 {
                w.flag(self.vps_pt_present_flag[i], "vps_pt_present_flag")?;
            }
            if !self.vps_default_ptl_dpb_hrd_max_tid_flag {
                let tid =
                    self.vps_ptl_max_tid.get(i).copied().ok_or_else(|| {
                        inconsistent("vps_ptl_max_tid", i as u64, "missing value")
                    })?;
                w.bits(
                    u64::from(tid),
                    VPS_PTL_MAX_TID_BITS as u32,
                    "vps_ptl_max_tid",
                )?;
            }
        }
        let pad = w.bits_written().next_multiple_of(u8::BITS as usize) - w.bits_written();
        for _ in 0..pad {
            w.flag(false, "vps_ptl_alignment_zero_bit")?;
        }
        for i in 0..ptl_count {
            let tid = self
                .vps_ptl_max_tid
                .get(i)
                .copied()
                .unwrap_or(self.vps_max_sublayers_minus1);
            self.vps_ptls[i].write(w, tid, self.vps_pt_present_flag[i])?;
        }
        let total_olss = vps_total_num_olss(self);
        if self.vps_num_ptls_minus1 > 0 && ptl_count != total_olss {
            if self.vps_ols_ptl_idx.len() != total_olss {
                return Err(inconsistent(
                    "vps_ols_ptl_idx",
                    self.vps_ols_ptl_idx.len() as u64,
                    "one per output layer set",
                ));
            }
            for &idx in &self.vps_ols_ptl_idx {
                w.bits(
                    u64::from(idx),
                    VPS_OLS_PTL_IDX_BITS as u32,
                    "vps_ols_ptl_idx",
                )?;
            }
        }
        if !self.vps_each_layer_is_an_ols_flag {
            w.ue(
                u64::from(self.vps_num_dpb_params_minus1),
                "vps_num_dpb_params_minus1",
            )?;
            if self.vps_max_sublayers_minus1 > 0 {
                w.flag(
                    self.vps_sublayer_dpb_params_present_flag,
                    "vps_sublayer_dpb_params_present_flag",
                )?;
            }
            let vps_num_dpb_params = self.vps_num_dpb_params_minus1 as usize + 1;
            if self.vps_dpb_params.len() != vps_num_dpb_params {
                return Err(inconsistent(
                    "vps_num_dpb_params_minus1",
                    u64::from(self.vps_num_dpb_params_minus1),
                    "one DPB set per index",
                ));
            }
            for (max_tid, dpb) in &self.vps_dpb_params {
                if !self.vps_default_ptl_dpb_hrd_max_tid_flag {
                    w.bits(
                        u64::from(*max_tid),
                        VPS_DPB_MAX_TID_BITS as u32,
                        "vps_dpb_max_tid",
                    )?;
                }
                dpb.write(w, *max_tid, self.vps_sublayer_dpb_params_present_flag)?;
            }
            let num_multi_layer_olss = vps_num_multi_layer_olss(self);
            if self.vps_ols_dpb_pic_width.len() != num_multi_layer_olss {
                return Err(inconsistent(
                    "vps_ols_dpb_pic_width",
                    self.vps_ols_dpb_pic_width.len() as u64,
                    "one per multi-layer OLS",
                ));
            }
            for i in 0..num_multi_layer_olss {
                w.ue(
                    u64::from(self.vps_ols_dpb_pic_width[i]),
                    "vps_ols_dpb_pic_width",
                )?;
                w.ue(
                    u64::from(self.vps_ols_dpb_pic_height[i]),
                    "vps_ols_dpb_pic_height",
                )?;
                w.bits(
                    u64::from(self.vps_ols_dpb_chroma_format[i]),
                    VPS_OLS_DPB_CHROMA_FORMAT_BITS as u32,
                    "vps_ols_dpb_chroma_format",
                )?;
                w.ue(
                    u64::from(self.vps_ols_dpb_bitdepth_minus8[i]),
                    "vps_ols_dpb_bitdepth_minus8",
                )?;
                if vps_num_dpb_params > 1 && vps_num_dpb_params != num_multi_layer_olss {
                    let idx = self.vps_ols_dpb_params_idx.get(i).copied().ok_or_else(|| {
                        inconsistent("vps_ols_dpb_params_idx", i as u64, "missing value")
                    })?;
                    w.ue(u64::from(idx), "vps_ols_dpb_params_idx")?;
                }
            }
            w.flag(
                self.vps_timing_hrd_params_present_flag,
                "vps_timing_hrd_params_present_flag",
            )?;
            if self.vps_timing_hrd_params_present_flag {
                let general = self
                    .vps_general_hrd
                    .as_ref()
                    .ok_or_else(|| inconsistent("general_timing_hrd_parameters", 0, "missing"))?;
                general.write(w)?;
                if self.vps_max_sublayers_minus1 > 0 {
                    w.flag(
                        self.vps_sublayer_cpb_params_present_flag,
                        "vps_sublayer_cpb_params_present_flag",
                    )?;
                }
                w.ue(
                    u64::from(self.vps_num_ols_timing_hrd_params_minus1),
                    "vps_num_ols_timing_hrd_params_minus1",
                )?;
                if self.vps_ols_timing_hrd.len()
                    != self.vps_num_ols_timing_hrd_params_minus1 as usize + 1
                {
                    return Err(inconsistent(
                        "vps_num_ols_timing_hrd_params_minus1",
                        u64::from(self.vps_num_ols_timing_hrd_params_minus1),
                        "one HRD per index",
                    ));
                }
                for (max_tid, hrds) in &self.vps_ols_timing_hrd {
                    if !self.vps_default_ptl_dpb_hrd_max_tid_flag {
                        w.bits(
                            u64::from(*max_tid),
                            VPS_HRD_MAX_TID_BITS as u32,
                            "vps_hrd_max_tid",
                        )?;
                    }
                    for hrd in hrds {
                        hrd.write(w, general)?;
                    }
                }
                if self.vps_num_ols_timing_hrd_params_minus1 > 0
                    && self.vps_num_ols_timing_hrd_params_minus1 as usize + 1
                        != num_multi_layer_olss
                {
                    if self.vps_ols_timing_hrd_idx.len() != num_multi_layer_olss {
                        return Err(inconsistent(
                            "vps_ols_timing_hrd_idx",
                            self.vps_ols_timing_hrd_idx.len() as u64,
                            "one per multi-layer OLS",
                        ));
                    }
                    for &idx in &self.vps_ols_timing_hrd_idx {
                        w.ue(u64::from(idx), "vps_ols_timing_hrd_idx")?;
                    }
                }
            }
        }
        w.flag(self.vps_extension_flag, "vps_extension_flag")?;
        if self.vps_extension_flag {
            write_extension_data_bits(w, &self.vps_extension_data_bits)?;
        }
        w.trailing_bits()?;
        w.trailing_zero_bytes(self.trailing_zero_bytes)
    }
}

/// Write the `more_rbsp_data()` bit loop; the caller appends
/// `rbsp_trailing_bits()`.
fn write_extension_data_bits(w: &mut RbspWriter, bits: &[bool]) -> Result<()> {
    for &bit in bits {
        w.flag(bit, "extension_data_flag")?;
    }
    Ok(())
}

/// `seq_parameter_set_rbsp()` (§7.3.2.4), every syntax element kept.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct VvcSequenceParameterSet {
    pub(crate) sps_seq_parameter_set_id: u8,
    pub(crate) sps_video_parameter_set_id: u8,
    pub(crate) sps_max_sublayers_minus1: u8,
    pub(crate) sps_chroma_format_idc: u8,
    pub(crate) sps_log2_ctu_size_minus5: u8,
    pub(crate) sps_ptl_dpb_hrd_params_present_flag: bool,
    pub(crate) ptl: Option<VvcProfileTierLevel>,
    pub(crate) sps_gdr_enabled_flag: bool,
    pub(crate) sps_ref_pic_resampling_enabled_flag: bool,
    pub(crate) sps_res_change_in_clvs_allowed_flag: bool,
    pub(crate) sps_pic_width_max_in_luma_samples: u32,
    pub(crate) sps_pic_height_max_in_luma_samples: u32,
    pub(crate) sps_conformance_window_flag: bool,
    pub(crate) sps_conf_win_left_offset: u32,
    pub(crate) sps_conf_win_right_offset: u32,
    pub(crate) sps_conf_win_top_offset: u32,
    pub(crate) sps_conf_win_bottom_offset: u32,
    pub(crate) sps_subpic_info_present_flag: bool,
    pub(crate) sps_num_subpics_minus1: u32,
    pub(crate) sps_independent_subpics_flag: bool,
    pub(crate) sps_subpic_same_size_flag: bool,
    pub(crate) sps_subpic_ctu_top_left_x: Vec<u32>,
    pub(crate) sps_subpic_ctu_top_left_y: Vec<u32>,
    pub(crate) sps_subpic_width_minus1: Vec<u32>,
    pub(crate) sps_subpic_height_minus1: Vec<u32>,
    pub(crate) sps_subpic_treated_as_pic_flag: Vec<bool>,
    pub(crate) sps_loop_filter_across_subpic_enabled_flag: Vec<bool>,
    pub(crate) sps_subpic_id_len_minus1: u32,
    pub(crate) sps_subpic_id_mapping_explicitly_signalled_flag: bool,
    pub(crate) sps_subpic_id_mapping_present_flag: bool,
    pub(crate) sps_subpic_id: Vec<u32>,
    pub(crate) sps_bitdepth_minus8: u32,
    pub(crate) sps_entropy_coding_sync_enabled_flag: bool,
    pub(crate) sps_entry_point_offsets_present_flag: bool,
    pub(crate) sps_log2_max_pic_order_cnt_lsb_minus4: u8,
    pub(crate) sps_poc_msb_cycle_flag: bool,
    pub(crate) sps_poc_msb_cycle_len_minus1: u32,
    pub(crate) sps_num_extra_ph_bytes: u8,
    pub(crate) sps_extra_ph_bit_present_flag: Vec<bool>,
    pub(crate) sps_num_extra_sh_bytes: u8,
    pub(crate) sps_extra_sh_bit_present_flag: Vec<bool>,
    pub(crate) sps_sublayer_dpb_params_flag: bool,
    pub(crate) sps_dpb: Option<VvcDpbParameters>,
    pub(crate) sps_log2_min_luma_coding_block_size_minus2: u32,
    pub(crate) sps_partition_constraints_override_enabled_flag: bool,
    pub(crate) sps_log2_diff_min_qt_min_cb_intra_slice_luma: u32,
    pub(crate) sps_max_mtt_hierarchy_depth_intra_slice_luma: u32,
    pub(crate) sps_log2_diff_max_bt_min_qt_intra_slice_luma: u32,
    pub(crate) sps_log2_diff_max_tt_min_qt_intra_slice_luma: u32,
    pub(crate) sps_qtbtt_dual_tree_intra_flag: bool,
    pub(crate) sps_log2_diff_min_qt_min_cb_intra_slice_chroma: u32,
    pub(crate) sps_max_mtt_hierarchy_depth_intra_slice_chroma: u32,
    pub(crate) sps_log2_diff_max_bt_min_qt_intra_slice_chroma: u32,
    pub(crate) sps_log2_diff_max_tt_min_qt_intra_slice_chroma: u32,
    pub(crate) sps_log2_diff_min_qt_min_cb_inter_slice: u32,
    pub(crate) sps_max_mtt_hierarchy_depth_inter_slice: u32,
    pub(crate) sps_log2_diff_max_bt_min_qt_inter_slice: u32,
    pub(crate) sps_log2_diff_max_tt_min_qt_inter_slice: u32,
    pub(crate) sps_max_luma_transform_size_64_flag: bool,
    pub(crate) sps_transform_skip_enabled_flag: bool,
    pub(crate) sps_log2_transform_skip_max_size_minus2: u32,
    pub(crate) sps_bdpcm_enabled_flag: bool,
    pub(crate) sps_mts_enabled_flag: bool,
    pub(crate) sps_explicit_mts_intra_enabled_flag: bool,
    pub(crate) sps_explicit_mts_inter_enabled_flag: bool,
    pub(crate) sps_lfnst_enabled_flag: bool,
    pub(crate) sps_joint_cbcr_enabled_flag: bool,
    pub(crate) sps_same_qp_table_for_chroma_flag: bool,
    pub(crate) sps_qp_tables: Vec<VvcQpTable>,
    pub(crate) sps_sao_enabled_flag: bool,
    pub(crate) sps_alf_enabled_flag: bool,
    pub(crate) sps_ccalf_enabled_flag: bool,
    pub(crate) sps_lmcs_enabled_flag: bool,
    pub(crate) sps_weighted_pred_flag: bool,
    pub(crate) sps_weighted_bipred_flag: bool,
    pub(crate) sps_long_term_ref_pics_flag: bool,
    pub(crate) sps_inter_layer_prediction_enabled_flag: bool,
    pub(crate) sps_idr_rpl_present_flag: bool,
    pub(crate) sps_rpl1_same_as_rpl0_flag: bool,
    pub(crate) sps_num_ref_pic_lists_in_sps: usize,
    pub(crate) sps_rpls: Vec<Vec<VvcRefPicListStruct>>,
    /// `sps_num_ref_pic_lists[listIdx]` per list: one entry when list 1 is
    /// the same as list 0, else two.
    pub(crate) sps_num_ref_pic_lists_all: Vec<usize>,
    pub(crate) sps_ref_wraparound_enabled_flag: bool,
    pub(crate) sps_temporal_mvp_enabled_flag: bool,
    pub(crate) sps_sbtmvp_enabled_flag: bool,
    pub(crate) sps_amvr_enabled_flag: bool,
    pub(crate) sps_bdof_enabled_flag: bool,
    pub(crate) sps_bdof_control_present_in_ph_flag: bool,
    pub(crate) sps_smvd_enabled_flag: bool,
    pub(crate) sps_dmvr_enabled_flag: bool,
    pub(crate) sps_dmvr_control_present_in_ph_flag: bool,
    pub(crate) sps_mmvd_enabled_flag: bool,
    pub(crate) sps_mmvd_fullpel_only_enabled_flag: bool,
    pub(crate) sps_six_minus_max_num_merge_cand: u32,
    pub(crate) sps_sbt_enabled_flag: bool,
    pub(crate) sps_affine_enabled_flag: bool,
    pub(crate) sps_five_minus_max_num_subblock_merge_cand: u32,
    pub(crate) sps_6param_affine_enabled_flag: bool,
    pub(crate) sps_affine_amvr_enabled_flag: bool,
    pub(crate) sps_affine_prof_enabled_flag: bool,
    pub(crate) sps_prof_control_present_in_ph_flag: bool,
    pub(crate) sps_bcw_enabled_flag: bool,
    pub(crate) sps_ciip_enabled_flag: bool,
    pub(crate) sps_gpm_enabled_flag: bool,
    pub(crate) sps_max_num_merge_cand_minus_max_num_gpm_cand: u32,
    pub(crate) sps_log2_parallel_merge_level_minus2: u32,
    pub(crate) sps_isp_enabled_flag: bool,
    pub(crate) sps_mrl_enabled_flag: bool,
    pub(crate) sps_mip_enabled_flag: bool,
    pub(crate) sps_cclm_enabled_flag: bool,
    pub(crate) sps_chroma_horizontal_collocated_flag: bool,
    pub(crate) sps_chroma_vertical_collocated_flag: bool,
    pub(crate) sps_palette_enabled_flag: bool,
    pub(crate) sps_act_enabled_flag: bool,
    pub(crate) sps_min_qp_prime_ts: u32,
    pub(crate) sps_ibc_enabled_flag: bool,
    pub(crate) sps_six_minus_max_num_ibc_merge_cand: u32,
    pub(crate) sps_ladf_enabled_flag: bool,
    pub(crate) sps_num_ladf_intervals_minus2: u8,
    pub(crate) sps_ladf_lowest_interval_qp_offset: i64,
    pub(crate) sps_ladf_qp_offset: Vec<i64>,
    pub(crate) sps_ladf_delta_threshold_minus1: Vec<u32>,
    pub(crate) sps_explicit_scaling_list_enabled_flag: bool,
    pub(crate) sps_scaling_matrix_for_lfnst_disabled_flag: bool,
    pub(crate) sps_scaling_matrix_for_alternative_colour_space_disabled_flag: bool,
    pub(crate) sps_scaling_matrix_designated_colour_space_flag: bool,
    pub(crate) sps_dep_quant_enabled_flag: bool,
    pub(crate) sps_sign_data_hiding_enabled_flag: bool,
    pub(crate) sps_virtual_boundaries_enabled_flag: bool,
    pub(crate) sps_virtual_boundaries_present_flag: bool,
    pub(crate) sps_num_ver_virtual_boundaries: u32,
    pub(crate) sps_virtual_boundary_pos_x_minus1: Vec<u32>,
    pub(crate) sps_num_hor_virtual_boundaries: u32,
    pub(crate) sps_virtual_boundary_pos_y_minus1: Vec<u32>,
    pub(crate) sps_timing_hrd_params_present_flag: bool,
    pub(crate) sps_general_hrd: Option<VvcGeneralHrd>,
    pub(crate) sps_sublayer_cpb_params_present_flag: bool,
    pub(crate) sps_ols_timing_hrd: Vec<VvcOlsTimingHrd>,
    pub(crate) sps_field_seq_flag: bool,
    pub(crate) sps_vui_parameters_present_flag: bool,
    pub(crate) sps_vui_payload_size_minus1: u32,
    pub(crate) sps_vui_payload: Vec<u8>,
    pub(crate) sps_extension_flag: bool,
    pub(crate) sps_range_extension_flag: bool,
    pub(crate) sps_extension_7bits: u8,
    pub(crate) sps_range_extension: Option<VvcSpsRangeExtension>,
    pub(crate) sps_extension_data_bits: Vec<bool>,
    pub(crate) trailing_zero_bytes: u8,
}

/// One `sps_qp_table_start_minus26[i]` block of the SPS (§7.3.2.4).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct VvcQpTable {
    pub(crate) sps_qp_table_start_minus26: i64,
    pub(crate) sps_num_points_in_qp_table_minus1: u32,
    pub(crate) sps_delta_qp_in_val_minus1: Vec<u32>,
    pub(crate) sps_delta_qp_diff_val: Vec<u32>,
}

/// `sps_range_extension()` (§7.3.2.22).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct VvcSpsRangeExtension {
    pub(crate) sps_extended_precision_flag: bool,
    pub(crate) sps_ts_residual_coding_rice_present_in_sh_flag: bool,
    pub(crate) sps_rrc_rice_extension_flag: bool,
    pub(crate) sps_persistent_rice_adaptation_enabled_flag: bool,
    pub(crate) sps_reverse_last_sig_coeff_enabled_flag: bool,
}

impl VvcSpsRangeExtension {
    fn parse(r: &mut BitReader, transform_skip: bool) -> Result<Self> {
        let mut out = Self {
            sps_extended_precision_flag: r.read_flag("sps_extended_precision_flag")?,
            ..Self::default()
        };
        if transform_skip {
            out.sps_ts_residual_coding_rice_present_in_sh_flag =
                r.read_flag("sps_ts_residual_coding_rice_present_in_sh_flag")?;
        }
        out.sps_rrc_rice_extension_flag = r.read_flag("sps_rrc_rice_extension_flag")?;
        out.sps_persistent_rice_adaptation_enabled_flag =
            r.read_flag("sps_persistent_rice_adaptation_enabled_flag")?;
        out.sps_reverse_last_sig_coeff_enabled_flag =
            r.read_flag("sps_reverse_last_sig_coeff_enabled_flag")?;
        Ok(out)
    }

    fn write(&self, w: &mut RbspWriter, transform_skip: bool) -> Result<()> {
        w.flag(
            self.sps_extended_precision_flag,
            "sps_extended_precision_flag",
        )?;
        if transform_skip {
            w.flag(
                self.sps_ts_residual_coding_rice_present_in_sh_flag,
                "sps_ts_residual_coding_rice_present_in_sh_flag",
            )?;
        }
        w.flag(
            self.sps_rrc_rice_extension_flag,
            "sps_rrc_rice_extension_flag",
        )?;
        w.flag(
            self.sps_persistent_rice_adaptation_enabled_flag,
            "sps_persistent_rice_adaptation_enabled_flag",
        )?;
        w.flag(
            self.sps_reverse_last_sig_coeff_enabled_flag,
            "sps_reverse_last_sig_coeff_enabled_flag",
        )?;
        Ok(())
    }
}

/// Derived constants of the SPS kept apart from the fields
/// (`CtbLog2SizeY`, `CtbSizeY`, `PicWidthInCtbsY`, `PicHeightInCtbsY`,
/// `MinCbLog2SizeY`, H.266 §7.4.3.2.1).
impl VvcSequenceParameterSet {
    /// `CtbLog2SizeY = sps_log2_ctu_size_minus5 + 5` (§7.4.3.2.1).
    pub fn ctb_log2_size_y(&self) -> u32 {
        u32::from(self.sps_log2_ctu_size_minus5) + CTB_LOG2_BIAS
    }

    /// `CtbSizeY = 1 << CtbLog2SizeY`.
    pub fn ctb_size_y(&self) -> u64 {
        1u64 << self.ctb_log2_size_y()
    }

    /// `PicWidthInCtbsY = Ceil(sps_pic_width_max_in_luma_samples / CtbSizeY)`.
    pub fn pic_width_in_ctbs_y(&self) -> u64 {
        u64::from(self.sps_pic_width_max_in_luma_samples).div_ceil(self.ctb_size_y())
    }

    /// `PicHeightInCtbsY = Ceil(sps_pic_height_max_in_luma_samples / CtbSizeY)`.
    pub fn pic_height_in_ctbs_y(&self) -> u64 {
        u64::from(self.sps_pic_height_max_in_luma_samples).div_ceil(self.ctb_size_y())
    }

    /// `sps_num_extra_ph_bytes` worth of `sps_extra_ph_bit_present_flag`.
    pub(crate) fn num_extra_ph_bits(&self) -> usize {
        self.sps_extra_ph_bit_present_flag
            .iter()
            .filter(|p| **p)
            .count()
    }

    /// `NumExtraShBits` (equation 42, §7.4.3.2.1).
    pub(crate) fn num_extra_sh_bits(&self) -> usize {
        self.sps_extra_sh_bit_present_flag
            .iter()
            .filter(|p| **p)
            .count()
    }

    /// `MaxNumMergeCand = 6 - sps_six_minus_max_num_merge_cand` (clamped).
    pub(crate) fn max_num_merge_cand(&self) -> u64 {
        6u64.saturating_sub(u64::from(self.sps_six_minus_max_num_merge_cand))
    }

    /// `sps_num_ref_pic_lists[listIdx]`: list 1 repeats list 0 when
    /// `sps_rpl1_same_as_rpl0_flag` is set.
    pub(crate) fn num_ref_pic_lists(&self, list_idx: usize) -> usize {
        if list_idx == 1 && self.sps_rpl1_same_as_rpl0_flag {
            self.sps_num_ref_pic_lists_all.first().copied().unwrap_or(0)
        } else {
            self.sps_num_ref_pic_lists_all
                .get(list_idx)
                .copied()
                .unwrap_or(0)
        }
    }

    /// `sps_rpls[listIdx][rplsIdx]`.
    pub(crate) fn ref_pic_list(
        &self,
        list_idx: usize,
        rpls_idx: usize,
    ) -> Option<&VvcRefPicListStruct> {
        let list = if list_idx == 1 && self.sps_rpl1_same_as_rpl0_flag {
            self.sps_rpls.first()
        } else {
            self.sps_rpls.get(list_idx)
        }?;
        list.get(rpls_idx)
    }
}

impl VvcProfileTierLevel {
    /// `general_constraints_info()` as the RBSP carried it: the leading
    /// `gci_present_flag` bit and, when set, the constraint flags, the
    /// `gci_num_additional_bits` count, the extra flags, the reserved bits and
    /// the alignment zero bits to the next byte (§7.3.3.2); empty when
    /// `gci_present_flag` is 0.
    pub(crate) fn general_constraint_info(&self) -> Vec<u8> {
        if !self.gci_present_flag {
            return Vec::new();
        }
        let mut bits = Vec::new();
        bits.push(true);
        let flags =
            u128::from(self.gci_flags) | (u128::from(self.gci_flags_high) << GCI_FLAGS_WORD_BITS);
        for i in 0..GCI_HEAD_BITS {
            bits.push((flags >> i) & 1 != 0);
        }
        for i in (0..GCI_NUM_ADDITIONAL_BITS_BITS).rev() {
            bits.push((u64::from(self.gci_num_additional_bits) >> i) & 1 != 0);
        }
        let mut extra = 0usize;
        if self.gci_num_additional_bits as u64 > GCI_EXTRA_FLAG_THRESHOLD {
            for i in 0..GCI_EXTRA_FLAG_COUNT {
                bits.push(self.gci_additional_flags >> i & 1 != 0);
            }
            extra = GCI_EXTRA_FLAG_COUNT;
        }
        let reserved = usize::from(self.gci_num_additional_bits) - extra;
        for i in 0..reserved {
            bits.push(i < u64::BITS as usize && self.gci_reserved_bits >> i & 1 != 0);
        }
        while !bits.len().is_multiple_of(BITS_PER_BYTE) {
            bits.push(false);
        }
        bits.chunks(BITS_PER_BYTE)
            .map(|chunk| {
                chunk
                    .iter()
                    .fold(0u8, |acc, &bit| (acc << 1) | u8::from(bit))
            })
            .collect()
    }
}

/// The leading fields of an H.266 SPS that do not depend on subpicture
/// geometry: the header bits through `sps_pic_height_max_in_luma_samples`
/// (ITU-T H.266 §7.3.2.4, through `profile_tier_level()` §7.3.3.1).
///
/// The facts decoder [`crate::sps::decode_vvc_sps`] reads its header through
/// this type; the remainder of the SPS is [`VvcSequenceParameterSet::parse`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VvcSpsHeader {
    pub(crate) sps: VvcSequenceParameterSet,
    complete: bool,
}

impl VvcSpsHeader {
    /// Read the header fields from an RBSP bit reader (the caller has skipped
    /// the 2-byte NAL header and removed emulation prevention bytes),
    /// tolerating a bit stream that stops early: every field that completed
    /// before the end is kept and [`is_complete`](Self::is_complete) says
    /// whether the header was read in full.
    pub(crate) fn parse_reader(r: &mut BitReader) -> Self {
        let mut out = Self {
            sps: VvcSequenceParameterSet::default(),
            complete: false,
        };
        let fixed = (|| -> Result<()> {
            out.sps.sps_seq_parameter_set_id =
                r.read_bits(SPS_SEQ_PARAMETER_SET_ID_BITS, "sps_seq_parameter_set_id")? as u8;
            out.sps.sps_video_parameter_set_id = r.read_bits(
                SPS_VIDEO_PARAMETER_SET_ID_BITS,
                "sps_video_parameter_set_id",
            )? as u8;
            out.sps.sps_max_sublayers_minus1 =
                r.read_bits(SPS_MAX_SUBLAYERS_MINUS1_BITS, "sps_max_sublayers_minus1")? as u8;
            out.sps.sps_chroma_format_idc =
                r.read_bits(SPS_CHROMA_FORMAT_IDC_BITS, "sps_chroma_format_idc")? as u8;
            out.sps.sps_log2_ctu_size_minus5 =
                r.read_bits(SPS_LOG2_CTU_SIZE_MINUS5_BITS, "sps_log2_ctu_size_minus5")? as u8;
            out.sps.sps_ptl_dpb_hrd_params_present_flag =
                r.read_flag("sps_ptl_dpb_hrd_params_present_flag")?;
            Ok(())
        })();
        if fixed.is_err() {
            return out;
        }
        let rest = (|| -> Result<()> {
            if out.sps.sps_ptl_dpb_hrd_params_present_flag {
                out.sps.ptl = Some(VvcProfileTierLevel::parse(
                    r,
                    out.sps.sps_max_sublayers_minus1,
                    true,
                )?);
            }
            out.sps.sps_gdr_enabled_flag = r.read_flag("sps_gdr_enabled_flag")?;
            out.sps.sps_ref_pic_resampling_enabled_flag =
                r.read_flag("sps_ref_pic_resampling_enabled_flag")?;
            if out.sps.sps_ref_pic_resampling_enabled_flag {
                out.sps.sps_res_change_in_clvs_allowed_flag =
                    r.read_flag("sps_res_change_in_clvs_allowed_flag")?;
            }
            out.sps.sps_pic_width_max_in_luma_samples =
                read_u32(r, "sps_pic_width_max_in_luma_samples")?;
            out.sps.sps_pic_height_max_in_luma_samples =
                read_u32(r, "sps_pic_height_max_in_luma_samples")?;
            out.complete = true;
            Ok(())
        })();
        let _ = rest;
        out
    }

    /// Whether every header field was read.
    #[must_use]
    pub fn is_complete(&self) -> bool {
        self.complete
    }

    /// `sps_video_parameter_set_id`.
    #[must_use]
    pub fn sps_video_parameter_set_id(&self) -> u8 {
        self.sps.sps_video_parameter_set_id
    }

    /// `sps_max_sublayers_minus1`.
    #[must_use]
    pub fn sps_max_sublayers_minus1(&self) -> u8 {
        self.sps.sps_max_sublayers_minus1
    }

    /// `sps_chroma_format_idc`.
    #[must_use]
    pub fn sps_chroma_format_idc(&self) -> u8 {
        self.sps.sps_chroma_format_idc
    }

    /// `sps_log2_ctu_size_minus5`.
    #[must_use]
    pub fn sps_log2_ctu_size_minus5(&self) -> u8 {
        self.sps.sps_log2_ctu_size_minus5
    }

    /// `sps_ptl_dpb_hrd_params_present_flag`.
    #[must_use]
    pub fn sps_ptl_dpb_hrd_params_present_flag(&self) -> bool {
        self.sps.sps_ptl_dpb_hrd_params_present_flag
    }

    /// `profile_tier_level()`, when `sps_ptl_dpb_hrd_params_present_flag` is 1.
    #[must_use]
    pub fn profile_tier_level(&self) -> Option<&VvcProfileTierLevel> {
        self.sps.ptl.as_ref()
    }

    /// `sps_pic_width_max_in_luma_samples`.
    #[must_use]
    pub fn sps_pic_width_max_in_luma_samples(&self) -> u32 {
        self.sps.sps_pic_width_max_in_luma_samples
    }

    /// `sps_pic_height_max_in_luma_samples`.
    #[must_use]
    pub fn sps_pic_height_max_in_luma_samples(&self) -> u32 {
        self.sps.sps_pic_height_max_in_luma_samples
    }
}

/// Bytes of a NAL unit header laid over the RBSP.
pub(crate) fn split_nal<'a>(nal: &'a [u8], what: &'static str) -> Result<(&'a [u8], u8)> {
    if nal.len() < VVC_NAL_HEADER_LEN {
        return Err(Error::BufferTooShort(
            broadcast_core::error::BufferTooShort::new(VVC_NAL_HEADER_LEN, nal.len(), what),
        ));
    }
    let nal_type = (nal[1] >> NAL_TYPE_SHIFT) & NAL_TYPE_MASK;
    Ok((&nal[VVC_NAL_HEADER_LEN..], nal_type))
}

/// NAL unit header bytes from `layer_id`, `nal_type` and `temporal_id_plus1`
/// (§7.3.1.2).
pub fn vvc_nal_header(
    layer_id: u8,
    nal_type: u8,
    temporal_id_plus1: u8,
) -> [u8; VVC_NAL_HEADER_LEN] {
    [
        layer_id & LAYER_ID_MASK,
        ((nal_type & NAL_TYPE_MASK) << NAL_TYPE_SHIFT) | (temporal_id_plus1 & TEMPORAL_ID_MASK),
    ]
}

impl VvcSequenceParameterSet {
    /// Parse `seq_parameter_set_rbsp()` from an RBSP (the bytes after the
    /// 2-byte NAL header, emulation prevention removed).
    pub fn parse_rbsp(rbsp: &[u8]) -> Result<Self> {
        let mut r = BitReader::from_rbsp(rbsp, "VVC SPS")?;
        Self::parse_reader(&mut r)
    }

    /// Parse `seq_parameter_set_rbsp()` from a NAL unit (2-byte header
    /// included, emulation prevention bytes in place).
    pub fn parse(nal: &[u8]) -> Result<Self> {
        let (body, nal_type) = split_nal(nal, "VVC SPS NAL header")?;
        if nal_type != SPS_NAL_TYPE {
            return Err(Error::InvalidValue(InvalidValue::new(
                "nal_unit_type",
                u64::from(nal_type),
                "not an SPS_NUT (15) (H.266 Table 5)",
            )));
        }
        let mut r = BitReader::with_unescape(body, "VVC SPS")?;
        Self::parse_reader(&mut r)
    }

    pub(crate) fn parse_reader(r: &mut BitReader) -> Result<Self> {
        let mut out = Self {
            sps_seq_parameter_set_id: r
                .read_bits(SPS_SEQ_PARAMETER_SET_ID_BITS, "sps_seq_parameter_set_id")?
                as u8,
            sps_video_parameter_set_id: r.read_bits(
                SPS_VIDEO_PARAMETER_SET_ID_BITS,
                "sps_video_parameter_set_id",
            )? as u8,
            sps_max_sublayers_minus1: r
                .read_bits(SPS_MAX_SUBLAYERS_MINUS1_BITS, "sps_max_sublayers_minus1")?
                as u8,
            sps_chroma_format_idc: r
                .read_bits(SPS_CHROMA_FORMAT_IDC_BITS, "sps_chroma_format_idc")?
                as u8,
            sps_log2_ctu_size_minus5: r
                .read_bits(SPS_LOG2_CTU_SIZE_MINUS5_BITS, "sps_log2_ctu_size_minus5")?
                as u8,
            sps_ptl_dpb_hrd_params_present_flag: r
                .read_flag("sps_ptl_dpb_hrd_params_present_flag")?,
            ..Self::default()
        };
        if out.sps_ptl_dpb_hrd_params_present_flag {
            out.ptl = Some(VvcProfileTierLevel::parse(
                r,
                out.sps_max_sublayers_minus1,
                true,
            )?);
        }
        out.sps_gdr_enabled_flag = r.read_flag("sps_gdr_enabled_flag")?;
        out.sps_ref_pic_resampling_enabled_flag =
            r.read_flag("sps_ref_pic_resampling_enabled_flag")?;
        if out.sps_ref_pic_resampling_enabled_flag {
            out.sps_res_change_in_clvs_allowed_flag =
                r.read_flag("sps_res_change_in_clvs_allowed_flag")?;
        }
        out.sps_pic_width_max_in_luma_samples = read_u32(r, "sps_pic_width_max_in_luma_samples")?;
        out.sps_pic_height_max_in_luma_samples = read_u32(r, "sps_pic_height_max_in_luma_samples")?;
        out.sps_conformance_window_flag = r.read_flag("sps_conformance_window_flag")?;
        if out.sps_conformance_window_flag {
            out.sps_conf_win_left_offset = read_u32(r, "sps_conf_win_left_offset")?;
            out.sps_conf_win_right_offset = read_u32(r, "sps_conf_win_right_offset")?;
            out.sps_conf_win_top_offset = read_u32(r, "sps_conf_win_top_offset")?;
            out.sps_conf_win_bottom_offset = read_u32(r, "sps_conf_win_bottom_offset")?;
        }
        Self::parse_subpics(r, &mut out)?;
        out.sps_bitdepth_minus8 = read_u32(r, "sps_bitdepth_minus8")?;
        out.sps_entropy_coding_sync_enabled_flag =
            r.read_flag("sps_entropy_coding_sync_enabled_flag")?;
        out.sps_entry_point_offsets_present_flag =
            r.read_flag("sps_entry_point_offsets_present_flag")?;
        out.sps_log2_max_pic_order_cnt_lsb_minus4 = r.read_bits(
            SPS_LOG2_MAX_PIC_ORDER_CNT_LSB_MINUS4_BITS,
            "sps_log2_max_pic_order_cnt_lsb_minus4",
        )? as u8;
        out.sps_poc_msb_cycle_flag = r.read_flag("sps_poc_msb_cycle_flag")?;
        if out.sps_poc_msb_cycle_flag {
            out.sps_poc_msb_cycle_len_minus1 = read_u32(r, "sps_poc_msb_cycle_len_minus1")?;
        }
        out.sps_num_extra_ph_bytes =
            r.read_bits(SPS_NUM_EXTRA_PH_BYTES_BITS, "sps_num_extra_ph_bytes")? as u8;
        for _ in 0..u32::from(out.sps_num_extra_ph_bytes) * BITS_PER_BYTE as u32 {
            out.sps_extra_ph_bit_present_flag
                .push(r.read_flag("sps_extra_ph_bit_present_flag")?);
        }
        out.sps_num_extra_sh_bytes =
            r.read_bits(SPS_NUM_EXTRA_SH_BYTES_BITS, "sps_num_extra_sh_bytes")? as u8;
        for _ in 0..u32::from(out.sps_num_extra_sh_bytes) * BITS_PER_BYTE as u32 {
            out.sps_extra_sh_bit_present_flag
                .push(r.read_flag("sps_extra_sh_bit_present_flag")?);
        }
        if out.sps_ptl_dpb_hrd_params_present_flag {
            if out.sps_max_sublayers_minus1 > 0 {
                out.sps_sublayer_dpb_params_flag = r.read_flag("sps_sublayer_dpb_params_flag")?;
            }
            out.sps_dpb = Some(VvcDpbParameters::parse(
                r,
                out.sps_max_sublayers_minus1,
                out.sps_sublayer_dpb_params_flag,
            )?);
        }
        Self::parse_coding_tools(r, &mut out)?;
        Self::parse_tail(r, &mut out)?;
        Ok(out)
    }

    fn parse_subpics(r: &mut BitReader, out: &mut Self) -> Result<()> {
        out.sps_subpic_info_present_flag = r.read_flag("sps_subpic_info_present_flag")?;
        if !out.sps_subpic_info_present_flag {
            return Ok(());
        }
        out.sps_num_subpics_minus1 = read_u32(r, "sps_num_subpics_minus1")?;
        if out.sps_num_subpics_minus1 > 0 {
            out.sps_independent_subpics_flag = r.read_flag("sps_independent_subpics_flag")?;
            out.sps_subpic_same_size_flag = r.read_flag("sps_subpic_same_size_flag")?;
        }
        // `sps_num_subpics_minus1` is at most MaxSlicesPerAu - 1 (H.266
        // §7.4.3.2.1; Annex A Table A.2, MaxSlicesPerAu up to 1000 at level 6.3).
        if out.sps_num_subpics_minus1 >= MAX_SUBPICS {
            return Err(invalid_count(
                "sps_num_subpics_minus1",
                u64::from(out.sps_num_subpics_minus1),
            ));
        }
        let ctb = out.ctb_size_y();
        let wide = u64::from(out.sps_pic_width_max_in_luma_samples) > ctb;
        let tall = u64::from(out.sps_pic_height_max_in_luma_samples) > ctb;
        let width_bits = ceil_log2(out.pic_width_in_ctbs_y());
        let height_bits = ceil_log2(out.pic_height_in_ctbs_y());
        let mut left: Vec<u32> = Vec::new();
        let mut top: Vec<u32> = Vec::new();
        let mut width: Vec<u32> = Vec::new();
        let mut height: Vec<u32> = Vec::new();
        let mut treated: Vec<bool> = Vec::new();
        let mut across: Vec<bool> = Vec::new();
        for i in 0..=out.sps_num_subpics_minus1 {
            let mut lx = 0u32;
            let mut ty = 0u32;
            let mut w1 = 0u32;
            let mut h1 = 0u32;
            if !out.sps_subpic_same_size_flag || i == 0 {
                if i > 0 && wide {
                    lx = r.read_bits(width_bits, "sps_subpic_ctu_top_left_x")? as u32;
                }
                if i > 0 && tall {
                    ty = r.read_bits(height_bits, "sps_subpic_ctu_top_left_y")? as u32;
                }
                if i < out.sps_num_subpics_minus1 && wide {
                    w1 = r.read_bits(width_bits, "sps_subpic_width_minus1")? as u32;
                }
                if i < out.sps_num_subpics_minus1 && tall {
                    h1 = r.read_bits(height_bits, "sps_subpic_height_minus1")? as u32;
                }
            } else {
                let fw = width[0];
                let fh = height[0];
                let tmp_width = out.pic_width_in_ctbs_y() as u32;
                let cols = (tmp_width / (fw + 1)).max(1);
                lx = (i % cols) * (fw + 1);
                ty = (i / cols) * (fh + 1);
                w1 = fw;
                h1 = fh;
            }
            let _ = (&mut left, &mut top, &mut width, &mut height);
            left.push(lx);
            top.push(ty);
            width.push(w1);
            height.push(h1);
            if !out.sps_independent_subpics_flag {
                treated.push(r.read_flag("sps_subpic_treated_as_pic_flag")?);
                across.push(r.read_flag("sps_loop_filter_across_subpic_enabled_flag")?);
            }
        }
        out.sps_subpic_ctu_top_left_x = left;
        out.sps_subpic_ctu_top_left_y = top;
        out.sps_subpic_width_minus1 = width;
        out.sps_subpic_height_minus1 = height;
        out.sps_subpic_treated_as_pic_flag = treated;
        out.sps_loop_filter_across_subpic_enabled_flag = across;
        out.sps_subpic_id_len_minus1 = read_u32(r, "sps_subpic_id_len_minus1")?;
        out.sps_subpic_id_mapping_explicitly_signalled_flag =
            r.read_flag("sps_subpic_id_mapping_explicitly_signalled_flag")?;
        if out.sps_subpic_id_mapping_explicitly_signalled_flag {
            out.sps_subpic_id_mapping_present_flag =
                r.read_flag("sps_subpic_id_mapping_present_flag")?;
            if out.sps_subpic_id_mapping_present_flag {
                let id_bits = out.sps_subpic_id_len_minus1 + 1;
                for _ in 0..=out.sps_num_subpics_minus1 {
                    out.sps_subpic_id
                        .push(r.read_bits(id_bits as usize, "sps_subpic_id")? as u32);
                }
            }
        }
        Ok(())
    }

    fn parse_coding_tools(r: &mut BitReader, out: &mut Self) -> Result<()> {
        let ctb = out.ctb_size_y();
        out.sps_log2_min_luma_coding_block_size_minus2 =
            read_u32(r, "sps_log2_min_luma_coding_block_size_minus2")?;
        out.sps_partition_constraints_override_enabled_flag =
            r.read_flag("sps_partition_constraints_override_enabled_flag")?;
        out.sps_log2_diff_min_qt_min_cb_intra_slice_luma =
            read_u32(r, "sps_log2_diff_min_qt_min_cb_intra_slice_luma")?;
        out.sps_max_mtt_hierarchy_depth_intra_slice_luma =
            read_u32(r, "sps_max_mtt_hierarchy_depth_intra_slice_luma")?;
        if out.sps_max_mtt_hierarchy_depth_intra_slice_luma != 0 {
            out.sps_log2_diff_max_bt_min_qt_intra_slice_luma =
                read_u32(r, "sps_log2_diff_max_bt_min_qt_intra_slice_luma")?;
            out.sps_log2_diff_max_tt_min_qt_intra_slice_luma =
                read_u32(r, "sps_log2_diff_max_tt_min_qt_intra_slice_luma")?;
        }
        if out.sps_chroma_format_idc != 0 {
            out.sps_qtbtt_dual_tree_intra_flag = r.read_flag("sps_qtbtt_dual_tree_intra_flag")?;
        }
        if out.sps_qtbtt_dual_tree_intra_flag {
            out.sps_log2_diff_min_qt_min_cb_intra_slice_chroma =
                read_u32(r, "sps_log2_diff_min_qt_min_cb_intra_slice_chroma")?;
            out.sps_max_mtt_hierarchy_depth_intra_slice_chroma =
                read_u32(r, "sps_max_mtt_hierarchy_depth_intra_slice_chroma")?;
            if out.sps_max_mtt_hierarchy_depth_intra_slice_chroma != 0 {
                out.sps_log2_diff_max_bt_min_qt_intra_slice_chroma =
                    read_u32(r, "sps_log2_diff_max_bt_min_qt_intra_slice_chroma")?;
                out.sps_log2_diff_max_tt_min_qt_intra_slice_chroma =
                    read_u32(r, "sps_log2_diff_max_tt_min_qt_intra_slice_chroma")?;
            }
        }
        out.sps_log2_diff_min_qt_min_cb_inter_slice =
            read_u32(r, "sps_log2_diff_min_qt_min_cb_inter_slice")?;
        out.sps_max_mtt_hierarchy_depth_inter_slice =
            read_u32(r, "sps_max_mtt_hierarchy_depth_inter_slice")?;
        if out.sps_max_mtt_hierarchy_depth_inter_slice != 0 {
            out.sps_log2_diff_max_bt_min_qt_inter_slice =
                read_u32(r, "sps_log2_diff_max_bt_min_qt_inter_slice")?;
            out.sps_log2_diff_max_tt_min_qt_inter_slice =
                read_u32(r, "sps_log2_diff_max_tt_min_qt_inter_slice")?;
        }
        if ctb > LUMA_TRANSFORM_64_CTB_THRESHOLD {
            out.sps_max_luma_transform_size_64_flag =
                r.read_flag("sps_max_luma_transform_size_64_flag")?;
        }
        out.sps_transform_skip_enabled_flag = r.read_flag("sps_transform_skip_enabled_flag")?;
        if out.sps_transform_skip_enabled_flag {
            out.sps_log2_transform_skip_max_size_minus2 =
                read_u32(r, "sps_log2_transform_skip_max_size_minus2")?;
            out.sps_bdpcm_enabled_flag = r.read_flag("sps_bdpcm_enabled_flag")?;
        }
        out.sps_mts_enabled_flag = r.read_flag("sps_mts_enabled_flag")?;
        if out.sps_mts_enabled_flag {
            out.sps_explicit_mts_intra_enabled_flag =
                r.read_flag("sps_explicit_mts_intra_enabled_flag")?;
            out.sps_explicit_mts_inter_enabled_flag =
                r.read_flag("sps_explicit_mts_inter_enabled_flag")?;
        }
        out.sps_lfnst_enabled_flag = r.read_flag("sps_lfnst_enabled_flag")?;
        if out.sps_chroma_format_idc != 0 {
            out.sps_joint_cbcr_enabled_flag = r.read_flag("sps_joint_cbcr_enabled_flag")?;
            out.sps_same_qp_table_for_chroma_flag =
                r.read_flag("sps_same_qp_table_for_chroma_flag")?;
            let tables = if out.sps_same_qp_table_for_chroma_flag {
                QP_TABLES_SHARED
            } else if out.sps_joint_cbcr_enabled_flag {
                QP_TABLES_WITH_JOINT_CBCR
            } else {
                QP_TABLES_CHROMA
            };
            for _ in 0..tables {
                let mut table = VvcQpTable {
                    sps_qp_table_start_minus26: r.read_se("sps_qp_table_start_minus26")?,
                    sps_num_points_in_qp_table_minus1: read_u32(
                        r,
                        "sps_num_points_in_qp_table_minus1",
                    )?,
                    ..VvcQpTable::default()
                };
                for _ in 0..=table.sps_num_points_in_qp_table_minus1 {
                    table
                        .sps_delta_qp_in_val_minus1
                        .push(read_u32(r, "sps_delta_qp_in_val_minus1")?);
                    table
                        .sps_delta_qp_diff_val
                        .push(read_u32(r, "sps_delta_qp_diff_val")?);
                }
                out.sps_qp_tables.push(table);
            }
        }
        out.sps_sao_enabled_flag = r.read_flag("sps_sao_enabled_flag")?;
        out.sps_alf_enabled_flag = r.read_flag("sps_alf_enabled_flag")?;
        if out.sps_alf_enabled_flag && out.sps_chroma_format_idc != 0 {
            out.sps_ccalf_enabled_flag = r.read_flag("sps_ccalf_enabled_flag")?;
        }
        out.sps_lmcs_enabled_flag = r.read_flag("sps_lmcs_enabled_flag")?;
        out.sps_weighted_pred_flag = r.read_flag("sps_weighted_pred_flag")?;
        out.sps_weighted_bipred_flag = r.read_flag("sps_weighted_bipred_flag")?;
        out.sps_long_term_ref_pics_flag = r.read_flag("sps_long_term_ref_pics_flag")?;
        if out.sps_video_parameter_set_id > 0 {
            out.sps_inter_layer_prediction_enabled_flag =
                r.read_flag("sps_inter_layer_prediction_enabled_flag")?;
        }
        out.sps_idr_rpl_present_flag = r.read_flag("sps_idr_rpl_present_flag")?;
        out.sps_rpl1_same_as_rpl0_flag = r.read_flag("sps_rpl1_same_as_rpl0_flag")?;
        let lists = if out.sps_rpl1_same_as_rpl0_flag {
            RPL_LIST_LOOPS_SHARED
        } else {
            RPL_LIST_LOOPS
        };
        for _ in 0..lists {
            let count = read_u32(r, "sps_num_ref_pic_lists")?;
            out.sps_num_ref_pic_lists_in_sps = count as usize;
            out.sps_num_ref_pic_lists_all.push(count as usize);
            let mut list = Vec::new();
            for j in 0..count as usize {
                list.push(VvcRefPicListStruct::parse(r, out, j, true)?);
            }
            out.sps_rpls.push(list);
        }
        out.sps_ref_wraparound_enabled_flag = r.read_flag("sps_ref_wraparound_enabled_flag")?;
        out.sps_temporal_mvp_enabled_flag = r.read_flag("sps_temporal_mvp_enabled_flag")?;
        if out.sps_temporal_mvp_enabled_flag {
            out.sps_sbtmvp_enabled_flag = r.read_flag("sps_sbtmvp_enabled_flag")?;
        }
        out.sps_amvr_enabled_flag = r.read_flag("sps_amvr_enabled_flag")?;
        out.sps_bdof_enabled_flag = r.read_flag("sps_bdof_enabled_flag")?;
        if out.sps_bdof_enabled_flag {
            out.sps_bdof_control_present_in_ph_flag =
                r.read_flag("sps_bdof_control_present_in_ph_flag")?;
        }
        out.sps_smvd_enabled_flag = r.read_flag("sps_smvd_enabled_flag")?;
        out.sps_dmvr_enabled_flag = r.read_flag("sps_dmvr_enabled_flag")?;
        if out.sps_dmvr_enabled_flag {
            out.sps_dmvr_control_present_in_ph_flag =
                r.read_flag("sps_dmvr_control_present_in_ph_flag")?;
        }
        out.sps_mmvd_enabled_flag = r.read_flag("sps_mmvd_enabled_flag")?;
        if out.sps_mmvd_enabled_flag {
            out.sps_mmvd_fullpel_only_enabled_flag =
                r.read_flag("sps_mmvd_fullpel_only_enabled_flag")?;
        }
        out.sps_six_minus_max_num_merge_cand = read_u32(r, "sps_six_minus_max_num_merge_cand")?;
        out.sps_sbt_enabled_flag = r.read_flag("sps_sbt_enabled_flag")?;
        out.sps_affine_enabled_flag = r.read_flag("sps_affine_enabled_flag")?;
        if out.sps_affine_enabled_flag {
            out.sps_five_minus_max_num_subblock_merge_cand =
                read_u32(r, "sps_five_minus_max_num_subblock_merge_cand")?;
            out.sps_6param_affine_enabled_flag = r.read_flag("sps_6param_affine_enabled_flag")?;
            if out.sps_amvr_enabled_flag {
                out.sps_affine_amvr_enabled_flag = r.read_flag("sps_affine_amvr_enabled_flag")?;
            }
            out.sps_affine_prof_enabled_flag = r.read_flag("sps_affine_prof_enabled_flag")?;
            if out.sps_affine_prof_enabled_flag {
                out.sps_prof_control_present_in_ph_flag =
                    r.read_flag("sps_prof_control_present_in_ph_flag")?;
            }
        }
        out.sps_bcw_enabled_flag = r.read_flag("sps_bcw_enabled_flag")?;
        out.sps_ciip_enabled_flag = r.read_flag("sps_ciip_enabled_flag")?;
        let max_merge = out.max_num_merge_cand();
        if max_merge >= GPM_MIN_MERGE_CAND {
            out.sps_gpm_enabled_flag = r.read_flag("sps_gpm_enabled_flag")?;
            if out.sps_gpm_enabled_flag && max_merge >= GPM_MAX_CAND_GUARD {
                out.sps_max_num_merge_cand_minus_max_num_gpm_cand =
                    read_u32(r, "sps_max_num_merge_cand_minus_max_num_gpm_cand")?;
            }
        }
        out.sps_log2_parallel_merge_level_minus2 =
            read_u32(r, "sps_log2_parallel_merge_level_minus2")?;
        out.sps_isp_enabled_flag = r.read_flag("sps_isp_enabled_flag")?;
        out.sps_mrl_enabled_flag = r.read_flag("sps_mrl_enabled_flag")?;
        out.sps_mip_enabled_flag = r.read_flag("sps_mip_enabled_flag")?;
        if out.sps_chroma_format_idc != 0 {
            out.sps_cclm_enabled_flag = r.read_flag("sps_cclm_enabled_flag")?;
        }
        if out.sps_chroma_format_idc == 1 {
            out.sps_chroma_horizontal_collocated_flag =
                r.read_flag("sps_chroma_horizontal_collocated_flag")?;
            out.sps_chroma_vertical_collocated_flag =
                r.read_flag("sps_chroma_vertical_collocated_flag")?;
        }
        out.sps_palette_enabled_flag = r.read_flag("sps_palette_enabled_flag")?;
        if out.sps_chroma_format_idc == CHROMA_FORMAT_444
            && !out.sps_max_luma_transform_size_64_flag
        {
            out.sps_act_enabled_flag = r.read_flag("sps_act_enabled_flag")?;
        }
        if out.sps_transform_skip_enabled_flag || out.sps_palette_enabled_flag {
            out.sps_min_qp_prime_ts = read_u32(r, "sps_min_qp_prime_ts")?;
        }
        out.sps_ibc_enabled_flag = r.read_flag("sps_ibc_enabled_flag")?;
        if out.sps_ibc_enabled_flag {
            out.sps_six_minus_max_num_ibc_merge_cand =
                read_u32(r, "sps_six_minus_max_num_ibc_merge_cand")?;
        }
        out.sps_ladf_enabled_flag = r.read_flag("sps_ladf_enabled_flag")?;
        if out.sps_ladf_enabled_flag {
            out.sps_num_ladf_intervals_minus2 = r.read_bits(
                SPS_NUM_LADF_INTERVALS_MINUS2_BITS,
                "sps_num_ladf_intervals_minus2",
            )? as u8;
            out.sps_ladf_lowest_interval_qp_offset =
                r.read_se("sps_ladf_lowest_interval_qp_offset")?;
            for _ in 0..=u32::from(out.sps_num_ladf_intervals_minus2) {
                out.sps_ladf_qp_offset
                    .push(r.read_se("sps_ladf_qp_offset")?);
                out.sps_ladf_delta_threshold_minus1
                    .push(read_u32(r, "sps_ladf_delta_threshold_minus1")?);
            }
        }
        out.sps_explicit_scaling_list_enabled_flag =
            r.read_flag("sps_explicit_scaling_list_enabled_flag")?;
        if out.sps_lfnst_enabled_flag && out.sps_explicit_scaling_list_enabled_flag {
            out.sps_scaling_matrix_for_lfnst_disabled_flag =
                r.read_flag("sps_scaling_matrix_for_lfnst_disabled_flag")?;
        }
        if out.sps_act_enabled_flag && out.sps_explicit_scaling_list_enabled_flag {
            out.sps_scaling_matrix_for_alternative_colour_space_disabled_flag =
                r.read_flag("sps_scaling_matrix_for_alternative_colour_space_disabled_flag")?;
        }
        if out.sps_scaling_matrix_for_alternative_colour_space_disabled_flag {
            out.sps_scaling_matrix_designated_colour_space_flag =
                r.read_flag("sps_scaling_matrix_designated_colour_space_flag")?;
        }
        out.sps_dep_quant_enabled_flag = r.read_flag("sps_dep_quant_enabled_flag")?;
        out.sps_sign_data_hiding_enabled_flag = r.read_flag("sps_sign_data_hiding_enabled_flag")?;
        out.sps_virtual_boundaries_enabled_flag =
            r.read_flag("sps_virtual_boundaries_enabled_flag")?;
        if out.sps_virtual_boundaries_enabled_flag {
            out.sps_virtual_boundaries_present_flag =
                r.read_flag("sps_virtual_boundaries_present_flag")?;
            if out.sps_virtual_boundaries_present_flag {
                out.sps_num_ver_virtual_boundaries = read_u32(r, "sps_num_ver_virtual_boundaries")?;
                for _ in 0..out.sps_num_ver_virtual_boundaries {
                    out.sps_virtual_boundary_pos_x_minus1
                        .push(read_u32(r, "sps_virtual_boundary_pos_x_minus1")?);
                }
                out.sps_num_hor_virtual_boundaries = read_u32(r, "sps_num_hor_virtual_boundaries")?;
                for _ in 0..out.sps_num_hor_virtual_boundaries {
                    out.sps_virtual_boundary_pos_y_minus1
                        .push(read_u32(r, "sps_virtual_boundary_pos_y_minus1")?);
                }
            }
        }
        Ok(())
    }

    fn parse_tail(r: &mut BitReader, out: &mut Self) -> Result<()> {
        if out.sps_ptl_dpb_hrd_params_present_flag {
            out.sps_timing_hrd_params_present_flag =
                r.read_flag("sps_timing_hrd_params_present_flag")?;
            if out.sps_timing_hrd_params_present_flag {
                let general = VvcGeneralHrd::parse(r)?;
                if out.sps_max_sublayers_minus1 > 0 {
                    out.sps_sublayer_cpb_params_present_flag =
                        r.read_flag("sps_sublayer_cpb_params_present_flag")?;
                }
                let first = if out.sps_sublayer_cpb_params_present_flag {
                    0
                } else {
                    out.sps_max_sublayers_minus1
                };
                for sub_layer in first..=out.sps_max_sublayers_minus1 {
                    out.sps_ols_timing_hrd
                        .push(VvcOlsTimingHrd::parse(r, &general, sub_layer)?);
                }
                out.sps_general_hrd = Some(general);
            }
        }
        out.sps_field_seq_flag = r.read_flag("sps_field_seq_flag")?;
        out.sps_vui_parameters_present_flag = r.read_flag("sps_vui_parameters_present_flag")?;
        if out.sps_vui_parameters_present_flag {
            out.sps_vui_payload_size_minus1 = read_u32(r, "sps_vui_payload_size_minus1")?;
            r.align_to_byte("sps_vui_alignment_zero_bit")?;
            let bytes = usize::try_from(out.sps_vui_payload_size_minus1)
                .ok()
                .and_then(|n| n.checked_add(1))
                .ok_or(Error::InvalidValue(InvalidValue::new(
                    "sps_vui_payload_size_minus1",
                    u64::from(out.sps_vui_payload_size_minus1),
                    "VUI payload size overflows",
                )))?;
            for _ in 0..bytes {
                out.sps_vui_payload
                    .push(r.read_bits(VUI_PAYLOAD_BITS, "vui_payload")? as u8);
            }
        }
        out.sps_extension_flag = r.read_flag("sps_extension_flag")?;
        if out.sps_extension_flag {
            out.sps_range_extension_flag = r.read_flag("sps_range_extension_flag")?;
            out.sps_extension_7bits =
                r.read_bits(SPS_EXTENSION_7BITS_BITS, "sps_extension_7bits")? as u8;
            if out.sps_range_extension_flag {
                out.sps_range_extension = Some(VvcSpsRangeExtension::parse(
                    r,
                    out.sps_transform_skip_enabled_flag,
                )?);
            }
        }
        if out.sps_extension_7bits != 0 {
            out.sps_extension_data_bits = read_extension_data_bits(r)?;
        }
        out.trailing_zero_bytes = r.expect_trailing_bits("sps_rbsp_trailing_bits")? as u8;
        Ok(())
    }
}

/// `nal_unit_type` of an SPS NAL unit (H.266 Table 5).
const SPS_NAL_TYPE: u8 = 15;

/// `Ceil(Log2(n))` for a positive count; 0 when `n <= 1`.
impl VvcSequenceParameterSet {
    fn write(&self, w: &mut RbspWriter) -> Result<()> {
        w.bits(
            u64::from(self.sps_seq_parameter_set_id),
            SPS_SEQ_PARAMETER_SET_ID_BITS as u32,
            "sps_seq_parameter_set_id",
        )?;
        w.bits(
            u64::from(self.sps_video_parameter_set_id),
            SPS_VIDEO_PARAMETER_SET_ID_BITS as u32,
            "sps_video_parameter_set_id",
        )?;
        w.bits(
            u64::from(self.sps_max_sublayers_minus1),
            SPS_MAX_SUBLAYERS_MINUS1_BITS as u32,
            "sps_max_sublayers_minus1",
        )?;
        w.bits(
            u64::from(self.sps_chroma_format_idc),
            SPS_CHROMA_FORMAT_IDC_BITS as u32,
            "sps_chroma_format_idc",
        )?;
        w.bits(
            u64::from(self.sps_log2_ctu_size_minus5),
            SPS_LOG2_CTU_SIZE_MINUS5_BITS as u32,
            "sps_log2_ctu_size_minus5",
        )?;
        w.flag(
            self.sps_ptl_dpb_hrd_params_present_flag,
            "sps_ptl_dpb_hrd_params_present_flag",
        )?;
        if self.sps_ptl_dpb_hrd_params_present_flag {
            let ptl = self
                .ptl
                .as_ref()
                .ok_or_else(|| inconsistent("profile_tier_level", 0, "missing PTL"))?;
            ptl.write(w, self.sps_max_sublayers_minus1, true)?;
        }
        w.flag(self.sps_gdr_enabled_flag, "sps_gdr_enabled_flag")?;
        w.flag(
            self.sps_ref_pic_resampling_enabled_flag,
            "sps_ref_pic_resampling_enabled_flag",
        )?;
        if self.sps_ref_pic_resampling_enabled_flag {
            w.flag(
                self.sps_res_change_in_clvs_allowed_flag,
                "sps_res_change_in_clvs_allowed_flag",
            )?;
        }
        w.ue(
            u64::from(self.sps_pic_width_max_in_luma_samples),
            "sps_pic_width_max_in_luma_samples",
        )?;
        w.ue(
            u64::from(self.sps_pic_height_max_in_luma_samples),
            "sps_pic_height_max_in_luma_samples",
        )?;
        w.flag(
            self.sps_conformance_window_flag,
            "sps_conformance_window_flag",
        )?;
        if self.sps_conformance_window_flag {
            w.ue(
                u64::from(self.sps_conf_win_left_offset),
                "sps_conf_win_left_offset",
            )?;
            w.ue(
                u64::from(self.sps_conf_win_right_offset),
                "sps_conf_win_right_offset",
            )?;
            w.ue(
                u64::from(self.sps_conf_win_top_offset),
                "sps_conf_win_top_offset",
            )?;
            w.ue(
                u64::from(self.sps_conf_win_bottom_offset),
                "sps_conf_win_bottom_offset",
            )?;
        }
        self.write_subpics(w)?;
        w.ue(u64::from(self.sps_bitdepth_minus8), "sps_bitdepth_minus8")?;
        w.flag(
            self.sps_entropy_coding_sync_enabled_flag,
            "sps_entropy_coding_sync_enabled_flag",
        )?;
        w.flag(
            self.sps_entry_point_offsets_present_flag,
            "sps_entry_point_offsets_present_flag",
        )?;
        w.bits(
            u64::from(self.sps_log2_max_pic_order_cnt_lsb_minus4),
            SPS_LOG2_MAX_PIC_ORDER_CNT_LSB_MINUS4_BITS as u32,
            "sps_log2_max_pic_order_cnt_lsb_minus4",
        )?;
        w.flag(self.sps_poc_msb_cycle_flag, "sps_poc_msb_cycle_flag")?;
        if self.sps_poc_msb_cycle_flag {
            w.ue(
                u64::from(self.sps_poc_msb_cycle_len_minus1),
                "sps_poc_msb_cycle_len_minus1",
            )?;
        }
        w.bits(
            u64::from(self.sps_num_extra_ph_bytes),
            SPS_NUM_EXTRA_PH_BYTES_BITS as u32,
            "sps_num_extra_ph_bytes",
        )?;
        if self.sps_extra_ph_bit_present_flag.len()
            != usize::from(self.sps_num_extra_ph_bytes) * BITS_PER_BYTE
        {
            return Err(inconsistent(
                "sps_extra_ph_bit_present_flag",
                self.sps_extra_ph_bit_present_flag.len() as u64,
                "one flag per extra PH bit",
            ));
        }
        for &flag in &self.sps_extra_ph_bit_present_flag {
            w.flag(flag, "sps_extra_ph_bit_present_flag")?;
        }
        w.bits(
            u64::from(self.sps_num_extra_sh_bytes),
            SPS_NUM_EXTRA_SH_BYTES_BITS as u32,
            "sps_num_extra_sh_bytes",
        )?;
        if self.sps_extra_sh_bit_present_flag.len()
            != usize::from(self.sps_num_extra_sh_bytes) * BITS_PER_BYTE
        {
            return Err(inconsistent(
                "sps_extra_sh_bit_present_flag",
                self.sps_extra_sh_bit_present_flag.len() as u64,
                "one flag per extra SH bit",
            ));
        }
        for &flag in &self.sps_extra_sh_bit_present_flag {
            w.flag(flag, "sps_extra_sh_bit_present_flag")?;
        }
        if self.sps_ptl_dpb_hrd_params_present_flag {
            if self.sps_max_sublayers_minus1 > 0 {
                w.flag(
                    self.sps_sublayer_dpb_params_flag,
                    "sps_sublayer_dpb_params_flag",
                )?;
            }
            let dpb = self
                .sps_dpb
                .as_ref()
                .ok_or_else(|| inconsistent("dpb_parameters", 0, "missing DPB"))?;
            dpb.write(
                w,
                self.sps_max_sublayers_minus1,
                self.sps_sublayer_dpb_params_flag,
            )?;
        }
        self.write_coding_tools(w)?;
        self.write_tail(w)?;
        Ok(())
    }

    fn write_subpics(&self, w: &mut RbspWriter) -> Result<()> {
        w.flag(
            self.sps_subpic_info_present_flag,
            "sps_subpic_info_present_flag",
        )?;
        if !self.sps_subpic_info_present_flag {
            return Ok(());
        }
        w.ue(
            u64::from(self.sps_num_subpics_minus1),
            "sps_num_subpics_minus1",
        )?;
        if self.sps_num_subpics_minus1 > 0 {
            w.flag(
                self.sps_independent_subpics_flag,
                "sps_independent_subpics_flag",
            )?;
            w.flag(self.sps_subpic_same_size_flag, "sps_subpic_same_size_flag")?;
        }
        let count = self.sps_num_subpics_minus1 as usize + 1;
        if self.sps_subpic_ctu_top_left_x.len() != count
            || self.sps_subpic_ctu_top_left_y.len() != count
            || self.sps_subpic_width_minus1.len() != count
            || self.sps_subpic_height_minus1.len() != count
        {
            return Err(inconsistent(
                "sps_subpic",
                count as u64,
                "one entry per subpicture",
            ));
        }
        let ctb = self.ctb_size_y();
        let wide = u64::from(self.sps_pic_width_max_in_luma_samples) > ctb;
        let tall = u64::from(self.sps_pic_height_max_in_luma_samples) > ctb;
        let width_bits = ceil_log2(self.pic_width_in_ctbs_y()) as u32;
        let height_bits = ceil_log2(self.pic_height_in_ctbs_y()) as u32;
        if !self.sps_independent_subpics_flag
            && (self.sps_subpic_treated_as_pic_flag.len() != count
                || self.sps_loop_filter_across_subpic_enabled_flag.len() != count)
        {
            return Err(inconsistent(
                "sps_subpic_treated_as_pic_flag",
                count as u64,
                "one flag per subpicture",
            ));
        }
        for i in 0..count {
            if i == 0 || !self.sps_subpic_same_size_flag {
                if i > 0 && wide {
                    w.dynamic_bits(
                        u64::from(self.sps_subpic_ctu_top_left_x[i]),
                        width_bits,
                        "sps_subpic_ctu_top_left_x",
                    )?;
                }
                if i > 0 && tall {
                    w.dynamic_bits(
                        u64::from(self.sps_subpic_ctu_top_left_y[i]),
                        height_bits,
                        "sps_subpic_ctu_top_left_y",
                    )?;
                }
                if i < self.sps_num_subpics_minus1 as usize && wide {
                    w.dynamic_bits(
                        u64::from(self.sps_subpic_width_minus1[i]),
                        width_bits,
                        "sps_subpic_width_minus1",
                    )?;
                }
                if i < self.sps_num_subpics_minus1 as usize && tall {
                    w.dynamic_bits(
                        u64::from(self.sps_subpic_height_minus1[i]),
                        height_bits,
                        "sps_subpic_height_minus1",
                    )?;
                }
            }
            if !self.sps_independent_subpics_flag {
                w.flag(
                    self.sps_subpic_treated_as_pic_flag[i],
                    "sps_subpic_treated_as_pic_flag",
                )?;
                w.flag(
                    self.sps_loop_filter_across_subpic_enabled_flag[i],
                    "sps_loop_filter_across_subpic_enabled_flag",
                )?;
            }
        }
        w.ue(
            u64::from(self.sps_subpic_id_len_minus1),
            "sps_subpic_id_len_minus1",
        )?;
        w.flag(
            self.sps_subpic_id_mapping_explicitly_signalled_flag,
            "sps_subpic_id_mapping_explicitly_signalled_flag",
        )?;
        if self.sps_subpic_id_mapping_explicitly_signalled_flag {
            w.flag(
                self.sps_subpic_id_mapping_present_flag,
                "sps_subpic_id_mapping_present_flag",
            )?;
            if self.sps_subpic_id_mapping_present_flag {
                if self.sps_subpic_id.len() != count {
                    return Err(inconsistent(
                        "sps_subpic_id",
                        self.sps_subpic_id.len() as u64,
                        "one id per subpicture",
                    ));
                }
                let id_bits = self.sps_subpic_id_len_minus1 + 1;
                for &id in &self.sps_subpic_id {
                    w.dynamic_bits(u64::from(id), id_bits, "sps_subpic_id")?;
                }
            }
        }
        Ok(())
    }

    fn write_coding_tools(&self, w: &mut RbspWriter) -> Result<()> {
        let ctb = self.ctb_size_y();
        w.ue(
            u64::from(self.sps_log2_min_luma_coding_block_size_minus2),
            "sps_log2_min_luma_coding_block_size_minus2",
        )?;
        w.flag(
            self.sps_partition_constraints_override_enabled_flag,
            "sps_partition_constraints_override_enabled_flag",
        )?;
        w.ue(
            u64::from(self.sps_log2_diff_min_qt_min_cb_intra_slice_luma),
            "sps_log2_diff_min_qt_min_cb_intra_slice_luma",
        )?;
        w.ue(
            u64::from(self.sps_max_mtt_hierarchy_depth_intra_slice_luma),
            "sps_max_mtt_hierarchy_depth_intra_slice_luma",
        )?;
        if self.sps_max_mtt_hierarchy_depth_intra_slice_luma != 0 {
            w.ue(
                u64::from(self.sps_log2_diff_max_bt_min_qt_intra_slice_luma),
                "sps_log2_diff_max_bt_min_qt_intra_slice_luma",
            )?;
            w.ue(
                u64::from(self.sps_log2_diff_max_tt_min_qt_intra_slice_luma),
                "sps_log2_diff_max_tt_min_qt_intra_slice_luma",
            )?;
        }
        if self.sps_chroma_format_idc != 0 {
            w.flag(
                self.sps_qtbtt_dual_tree_intra_flag,
                "sps_qtbtt_dual_tree_intra_flag",
            )?;
        }
        if self.sps_qtbtt_dual_tree_intra_flag {
            w.ue(
                u64::from(self.sps_log2_diff_min_qt_min_cb_intra_slice_chroma),
                "sps_log2_diff_min_qt_min_cb_intra_slice_chroma",
            )?;
            w.ue(
                u64::from(self.sps_max_mtt_hierarchy_depth_intra_slice_chroma),
                "sps_max_mtt_hierarchy_depth_intra_slice_chroma",
            )?;
            if self.sps_max_mtt_hierarchy_depth_intra_slice_chroma != 0 {
                w.ue(
                    u64::from(self.sps_log2_diff_max_bt_min_qt_intra_slice_chroma),
                    "sps_log2_diff_max_bt_min_qt_intra_slice_chroma",
                )?;
                w.ue(
                    u64::from(self.sps_log2_diff_max_tt_min_qt_intra_slice_chroma),
                    "sps_log2_diff_max_tt_min_qt_intra_slice_chroma",
                )?;
            }
        }
        w.ue(
            u64::from(self.sps_log2_diff_min_qt_min_cb_inter_slice),
            "sps_log2_diff_min_qt_min_cb_inter_slice",
        )?;
        w.ue(
            u64::from(self.sps_max_mtt_hierarchy_depth_inter_slice),
            "sps_max_mtt_hierarchy_depth_inter_slice",
        )?;
        if self.sps_max_mtt_hierarchy_depth_inter_slice != 0 {
            w.ue(
                u64::from(self.sps_log2_diff_max_bt_min_qt_inter_slice),
                "sps_log2_diff_max_bt_min_qt_inter_slice",
            )?;
            w.ue(
                u64::from(self.sps_log2_diff_max_tt_min_qt_inter_slice),
                "sps_log2_diff_max_tt_min_qt_inter_slice",
            )?;
        }
        if ctb > LUMA_TRANSFORM_64_CTB_THRESHOLD {
            w.flag(
                self.sps_max_luma_transform_size_64_flag,
                "sps_max_luma_transform_size_64_flag",
            )?;
        }
        w.flag(
            self.sps_transform_skip_enabled_flag,
            "sps_transform_skip_enabled_flag",
        )?;
        if self.sps_transform_skip_enabled_flag {
            w.ue(
                u64::from(self.sps_log2_transform_skip_max_size_minus2),
                "sps_log2_transform_skip_max_size_minus2",
            )?;
            w.flag(self.sps_bdpcm_enabled_flag, "sps_bdpcm_enabled_flag")?;
        }
        w.flag(self.sps_mts_enabled_flag, "sps_mts_enabled_flag")?;
        if self.sps_mts_enabled_flag {
            w.flag(
                self.sps_explicit_mts_intra_enabled_flag,
                "sps_explicit_mts_intra_enabled_flag",
            )?;
            w.flag(
                self.sps_explicit_mts_inter_enabled_flag,
                "sps_explicit_mts_inter_enabled_flag",
            )?;
        }
        w.flag(self.sps_lfnst_enabled_flag, "sps_lfnst_enabled_flag")?;
        if self.sps_chroma_format_idc != 0 {
            w.flag(
                self.sps_joint_cbcr_enabled_flag,
                "sps_joint_cbcr_enabled_flag",
            )?;
            w.flag(
                self.sps_same_qp_table_for_chroma_flag,
                "sps_same_qp_table_for_chroma_flag",
            )?;
            let tables = if self.sps_same_qp_table_for_chroma_flag {
                QP_TABLES_SHARED
            } else if self.sps_joint_cbcr_enabled_flag {
                QP_TABLES_WITH_JOINT_CBCR
            } else {
                QP_TABLES_CHROMA
            };
            if self.sps_qp_tables.len() != tables {
                return Err(inconsistent(
                    "sps_qp_tables",
                    self.sps_qp_tables.len() as u64,
                    "one QP table per chroma table",
                ));
            }
            for table in &self.sps_qp_tables {
                w.se(
                    table.sps_qp_table_start_minus26,
                    "sps_qp_table_start_minus26",
                )?;
                w.ue(
                    u64::from(table.sps_num_points_in_qp_table_minus1),
                    "sps_num_points_in_qp_table_minus1",
                )?;
                let entries = table.sps_num_points_in_qp_table_minus1 as usize + 1;
                if table.sps_delta_qp_in_val_minus1.len() != entries
                    || table.sps_delta_qp_diff_val.len() != entries
                {
                    return Err(inconsistent(
                        "sps_delta_qp_in_val_minus1",
                        entries as u64,
                        "one value per point",
                    ));
                }
                for i in 0..entries {
                    w.ue(
                        u64::from(table.sps_delta_qp_in_val_minus1[i]),
                        "sps_delta_qp_in_val_minus1",
                    )?;
                    w.ue(
                        u64::from(table.sps_delta_qp_diff_val[i]),
                        "sps_delta_qp_diff_val",
                    )?;
                }
            }
        }
        w.flag(self.sps_sao_enabled_flag, "sps_sao_enabled_flag")?;
        w.flag(self.sps_alf_enabled_flag, "sps_alf_enabled_flag")?;
        if self.sps_alf_enabled_flag && self.sps_chroma_format_idc != 0 {
            w.flag(self.sps_ccalf_enabled_flag, "sps_ccalf_enabled_flag")?;
        }
        w.flag(self.sps_lmcs_enabled_flag, "sps_lmcs_enabled_flag")?;
        w.flag(self.sps_weighted_pred_flag, "sps_weighted_pred_flag")?;
        w.flag(self.sps_weighted_bipred_flag, "sps_weighted_bipred_flag")?;
        w.flag(
            self.sps_long_term_ref_pics_flag,
            "sps_long_term_ref_pics_flag",
        )?;
        if self.sps_video_parameter_set_id > 0 {
            w.flag(
                self.sps_inter_layer_prediction_enabled_flag,
                "sps_inter_layer_prediction_enabled_flag",
            )?;
        }
        w.flag(self.sps_idr_rpl_present_flag, "sps_idr_rpl_present_flag")?;
        w.flag(
            self.sps_rpl1_same_as_rpl0_flag,
            "sps_rpl1_same_as_rpl0_flag",
        )?;
        let lists = if self.sps_rpl1_same_as_rpl0_flag {
            RPL_LIST_LOOPS_SHARED
        } else {
            RPL_LIST_LOOPS
        };
        if self.sps_rpls.len() != lists {
            return Err(inconsistent(
                "sps_num_ref_pic_lists",
                self.sps_rpls.len() as u64,
                "one list per loop",
            ));
        }
        for list in &self.sps_rpls {
            w.ue(list.len() as u64, "sps_num_ref_pic_lists")?;
            for rpl in list {
                rpl.write(w, self)?;
            }
        }
        w.flag(
            self.sps_ref_wraparound_enabled_flag,
            "sps_ref_wraparound_enabled_flag",
        )?;
        w.flag(
            self.sps_temporal_mvp_enabled_flag,
            "sps_temporal_mvp_enabled_flag",
        )?;
        if self.sps_temporal_mvp_enabled_flag {
            w.flag(self.sps_sbtmvp_enabled_flag, "sps_sbtmvp_enabled_flag")?;
        }
        w.flag(self.sps_amvr_enabled_flag, "sps_amvr_enabled_flag")?;
        w.flag(self.sps_bdof_enabled_flag, "sps_bdof_enabled_flag")?;
        if self.sps_bdof_enabled_flag {
            w.flag(
                self.sps_bdof_control_present_in_ph_flag,
                "sps_bdof_control_present_in_ph_flag",
            )?;
        }
        w.flag(self.sps_smvd_enabled_flag, "sps_smvd_enabled_flag")?;
        w.flag(self.sps_dmvr_enabled_flag, "sps_dmvr_enabled_flag")?;
        if self.sps_dmvr_enabled_flag {
            w.flag(
                self.sps_dmvr_control_present_in_ph_flag,
                "sps_dmvr_control_present_in_ph_flag",
            )?;
        }
        w.flag(self.sps_mmvd_enabled_flag, "sps_mmvd_enabled_flag")?;
        if self.sps_mmvd_enabled_flag {
            w.flag(
                self.sps_mmvd_fullpel_only_enabled_flag,
                "sps_mmvd_fullpel_only_enabled_flag",
            )?;
        }
        w.ue(
            u64::from(self.sps_six_minus_max_num_merge_cand),
            "sps_six_minus_max_num_merge_cand",
        )?;
        w.flag(self.sps_sbt_enabled_flag, "sps_sbt_enabled_flag")?;
        w.flag(self.sps_affine_enabled_flag, "sps_affine_enabled_flag")?;
        if self.sps_affine_enabled_flag {
            w.ue(
                u64::from(self.sps_five_minus_max_num_subblock_merge_cand),
                "sps_five_minus_max_num_subblock_merge_cand",
            )?;
            w.flag(
                self.sps_6param_affine_enabled_flag,
                "sps_6param_affine_enabled_flag",
            )?;
            if self.sps_amvr_enabled_flag {
                w.flag(
                    self.sps_affine_amvr_enabled_flag,
                    "sps_affine_amvr_enabled_flag",
                )?;
            }
            w.flag(
                self.sps_affine_prof_enabled_flag,
                "sps_affine_prof_enabled_flag",
            )?;
            if self.sps_affine_prof_enabled_flag {
                w.flag(
                    self.sps_prof_control_present_in_ph_flag,
                    "sps_prof_control_present_in_ph_flag",
                )?;
            }
        }
        w.flag(self.sps_bcw_enabled_flag, "sps_bcw_enabled_flag")?;
        w.flag(self.sps_ciip_enabled_flag, "sps_ciip_enabled_flag")?;
        let max_merge = self.max_num_merge_cand();
        if max_merge >= GPM_MIN_MERGE_CAND {
            w.flag(self.sps_gpm_enabled_flag, "sps_gpm_enabled_flag")?;
            if self.sps_gpm_enabled_flag && max_merge >= GPM_MAX_CAND_GUARD {
                w.ue(
                    u64::from(self.sps_max_num_merge_cand_minus_max_num_gpm_cand),
                    "sps_max_num_merge_cand_minus_max_num_gpm_cand",
                )?;
            }
        }
        w.ue(
            u64::from(self.sps_log2_parallel_merge_level_minus2),
            "sps_log2_parallel_merge_level_minus2",
        )?;
        w.flag(self.sps_isp_enabled_flag, "sps_isp_enabled_flag")?;
        w.flag(self.sps_mrl_enabled_flag, "sps_mrl_enabled_flag")?;
        w.flag(self.sps_mip_enabled_flag, "sps_mip_enabled_flag")?;
        if self.sps_chroma_format_idc != 0 {
            w.flag(self.sps_cclm_enabled_flag, "sps_cclm_enabled_flag")?;
        }
        if self.sps_chroma_format_idc == 1 {
            w.flag(
                self.sps_chroma_horizontal_collocated_flag,
                "sps_chroma_horizontal_collocated_flag",
            )?;
            w.flag(
                self.sps_chroma_vertical_collocated_flag,
                "sps_chroma_vertical_collocated_flag",
            )?;
        }
        w.flag(self.sps_palette_enabled_flag, "sps_palette_enabled_flag")?;
        if self.sps_chroma_format_idc == CHROMA_FORMAT_444
            && !self.sps_max_luma_transform_size_64_flag
        {
            w.flag(self.sps_act_enabled_flag, "sps_act_enabled_flag")?;
        }
        if self.sps_transform_skip_enabled_flag || self.sps_palette_enabled_flag {
            w.ue(u64::from(self.sps_min_qp_prime_ts), "sps_min_qp_prime_ts")?;
        }
        w.flag(self.sps_ibc_enabled_flag, "sps_ibc_enabled_flag")?;
        if self.sps_ibc_enabled_flag {
            w.ue(
                u64::from(self.sps_six_minus_max_num_ibc_merge_cand),
                "sps_six_minus_max_num_ibc_merge_cand",
            )?;
        }
        w.flag(self.sps_ladf_enabled_flag, "sps_ladf_enabled_flag")?;
        if self.sps_ladf_enabled_flag {
            w.bits(
                u64::from(self.sps_num_ladf_intervals_minus2),
                SPS_NUM_LADF_INTERVALS_MINUS2_BITS as u32,
                "sps_num_ladf_intervals_minus2",
            )?;
            w.se(
                self.sps_ladf_lowest_interval_qp_offset,
                "sps_ladf_lowest_interval_qp_offset",
            )?;
            let n = usize::from(self.sps_num_ladf_intervals_minus2) + 1;
            if self.sps_ladf_qp_offset.len() != n || self.sps_ladf_delta_threshold_minus1.len() != n
            {
                return Err(inconsistent(
                    "sps_ladf_qp_offset",
                    n as u64,
                    "one entry per interval",
                ));
            }
            for i in 0..n {
                w.se(self.sps_ladf_qp_offset[i], "sps_ladf_qp_offset")?;
                w.ue(
                    u64::from(self.sps_ladf_delta_threshold_minus1[i]),
                    "sps_ladf_delta_threshold_minus1",
                )?;
            }
        }
        w.flag(
            self.sps_explicit_scaling_list_enabled_flag,
            "sps_explicit_scaling_list_enabled_flag",
        )?;
        if self.sps_lfnst_enabled_flag && self.sps_explicit_scaling_list_enabled_flag {
            w.flag(
                self.sps_scaling_matrix_for_lfnst_disabled_flag,
                "sps_scaling_matrix_for_lfnst_disabled_flag",
            )?;
        }
        if self.sps_act_enabled_flag && self.sps_explicit_scaling_list_enabled_flag {
            w.flag(
                self.sps_scaling_matrix_for_alternative_colour_space_disabled_flag,
                "sps_scaling_matrix_for_alternative_colour_space_disabled_flag",
            )?;
        }
        if self.sps_scaling_matrix_for_alternative_colour_space_disabled_flag {
            w.flag(
                self.sps_scaling_matrix_designated_colour_space_flag,
                "sps_scaling_matrix_designated_colour_space_flag",
            )?;
        }
        w.flag(
            self.sps_dep_quant_enabled_flag,
            "sps_dep_quant_enabled_flag",
        )?;
        w.flag(
            self.sps_sign_data_hiding_enabled_flag,
            "sps_sign_data_hiding_enabled_flag",
        )?;
        w.flag(
            self.sps_virtual_boundaries_enabled_flag,
            "sps_virtual_boundaries_enabled_flag",
        )?;
        if self.sps_virtual_boundaries_enabled_flag {
            w.flag(
                self.sps_virtual_boundaries_present_flag,
                "sps_virtual_boundaries_present_flag",
            )?;
            if self.sps_virtual_boundaries_present_flag {
                w.ue(
                    u64::from(self.sps_num_ver_virtual_boundaries),
                    "sps_num_ver_virtual_boundaries",
                )?;
                if self.sps_virtual_boundary_pos_x_minus1.len()
                    != self.sps_num_ver_virtual_boundaries as usize
                {
                    return Err(inconsistent(
                        "sps_num_ver_virtual_boundaries",
                        u64::from(self.sps_num_ver_virtual_boundaries),
                        "one x per boundary",
                    ));
                }
                for &x in &self.sps_virtual_boundary_pos_x_minus1 {
                    w.ue(u64::from(x), "sps_virtual_boundary_pos_x_minus1")?;
                }
                w.ue(
                    u64::from(self.sps_num_hor_virtual_boundaries),
                    "sps_num_hor_virtual_boundaries",
                )?;
                if self.sps_virtual_boundary_pos_y_minus1.len()
                    != self.sps_num_hor_virtual_boundaries as usize
                {
                    return Err(inconsistent(
                        "sps_num_hor_virtual_boundaries",
                        u64::from(self.sps_num_hor_virtual_boundaries),
                        "one y per boundary",
                    ));
                }
                for &y in &self.sps_virtual_boundary_pos_y_minus1 {
                    w.ue(u64::from(y), "sps_virtual_boundary_pos_y_minus1")?;
                }
            }
        }
        Ok(())
    }

    fn write_tail(&self, w: &mut RbspWriter) -> Result<()> {
        if self.sps_ptl_dpb_hrd_params_present_flag {
            w.flag(
                self.sps_timing_hrd_params_present_flag,
                "sps_timing_hrd_params_present_flag",
            )?;
            if self.sps_timing_hrd_params_present_flag {
                let general = self
                    .sps_general_hrd
                    .as_ref()
                    .ok_or_else(|| inconsistent("general_timing_hrd_parameters", 0, "missing"))?;
                general.write(w)?;
                if self.sps_max_sublayers_minus1 > 0 {
                    w.flag(
                        self.sps_sublayer_cpb_params_present_flag,
                        "sps_sublayer_cpb_params_present_flag",
                    )?;
                }
                let first = if self.sps_sublayer_cpb_params_present_flag {
                    0
                } else {
                    self.sps_max_sublayers_minus1
                };
                let want = usize::from(self.sps_max_sublayers_minus1 - first) + 1;
                if self.sps_ols_timing_hrd.len() != want {
                    return Err(inconsistent(
                        "ols_timing_hrd_parameters",
                        self.sps_ols_timing_hrd.len() as u64,
                        "one entry per sub-layer",
                    ));
                }
                for hrd in &self.sps_ols_timing_hrd {
                    hrd.write(w, general)?;
                }
            }
        }
        w.flag(self.sps_field_seq_flag, "sps_field_seq_flag")?;
        w.flag(
            self.sps_vui_parameters_present_flag,
            "sps_vui_parameters_present_flag",
        )?;
        if self.sps_vui_parameters_present_flag {
            w.ue(
                u64::from(self.sps_vui_payload_size_minus1),
                "sps_vui_payload_size_minus1",
            )?;
            let pad = w.bits_written().next_multiple_of(u8::BITS as usize) - w.bits_written();
            for _ in 0..pad {
                w.flag(false, "sps_vui_alignment_zero_bit")?;
            }
            if self.sps_vui_payload.len() != self.sps_vui_payload_size_minus1 as usize + 1 {
                return Err(inconsistent(
                    "sps_vui_payload_size_minus1",
                    u64::from(self.sps_vui_payload_size_minus1),
                    "the payload must hold the declared bytes",
                ));
            }
            for &byte in &self.sps_vui_payload {
                w.byte(byte, "vui_payload")?;
            }
        }
        w.flag(self.sps_extension_flag, "sps_extension_flag")?;
        if self.sps_extension_flag {
            w.flag(self.sps_range_extension_flag, "sps_range_extension_flag")?;
            w.bits(
                u64::from(self.sps_extension_7bits),
                SPS_EXTENSION_7BITS_BITS as u32,
                "sps_extension_7bits",
            )?;
            if self.sps_range_extension_flag {
                let ext = self
                    .sps_range_extension
                    .as_ref()
                    .ok_or_else(|| inconsistent("sps_range_extension", 0, "missing"))?;
                ext.write(w, self.sps_transform_skip_enabled_flag)?;
            }
        }
        if self.sps_extension_7bits != 0 {
            write_extension_data_bits(w, &self.sps_extension_data_bits)?;
        }
        w.trailing_bits()?;
        w.trailing_zero_bytes(self.trailing_zero_bytes)
    }

    /// `serialized_len` of the NAL unit: 2 header bytes plus escaped RBSP.
    pub fn serialized_len(&self, layer_id: u8, temporal_id_plus1: u8) -> usize {
        self.to_nal(layer_id, temporal_id_plus1).len()
    }

    /// The NAL unit: the header bytes for `nal_unit_type` 15 then the escaped
    /// RBSP.
    pub fn to_nal(&self, layer_id: u8, temporal_id_plus1: u8) -> Vec<u8> {
        let mut w = RbspWriter::new();
        let _ = self.write(&mut w);
        w.nal(&vvc_nal_header(layer_id, SPS_NAL_TYPE, temporal_id_plus1))
    }
}

impl VvcVideoParameterSet {
    /// Parse `video_parameter_set_rbsp()` from a NAL unit (2-byte header
    /// included).
    pub fn parse(nal: &[u8]) -> Result<Self> {
        let (body, nal_type) = split_nal(nal, "VVC VPS NAL header")?;
        if nal_type != VPS_NAL_TYPE {
            return Err(Error::InvalidValue(InvalidValue::new(
                "nal_unit_type",
                u64::from(nal_type),
                "not a VPS_NUT (14) (H.266 Table 5)",
            )));
        }
        let mut r = BitReader::with_unescape(body, "VVC VPS")?;
        let vps = Self::parse_rbsp_reader(&mut r)?;
        Ok(vps)
    }

    fn parse_rbsp_reader(r: &mut BitReader) -> Result<Self> {
        let mut vps = Self::parse_reader(r)?;
        vps.trailing_zero_bytes = r.expect_trailing_bits("vps_rbsp_trailing_bits")? as u8;
        Ok(vps)
    }

    /// The NAL unit of the VPS (`nal_unit_type` 14).
    pub fn to_nal(&self, layer_id: u8, temporal_id_plus1: u8) -> Result<Vec<u8>> {
        let mut w = RbspWriter::new();
        self.write(&mut w)?;
        Ok(w.nal(&vvc_nal_header(layer_id, VPS_NAL_TYPE, temporal_id_plus1)))
    }
}

/// `nal_unit_type` of a VPS NAL unit (H.266 Table 5).
const VPS_NAL_TYPE: u8 = 14;

impl VvcSequenceParameterSet {
    /// `sps_seq_parameter_set_id`.
    pub fn sps_seq_parameter_set_id(&self) -> u8 {
        self.sps_seq_parameter_set_id
    }

    /// `sps_video_parameter_set_id`.
    pub fn sps_video_parameter_set_id(&self) -> u8 {
        self.sps_video_parameter_set_id
    }

    /// `sps_chroma_format_idc`.
    pub fn sps_chroma_format_idc(&self) -> u8 {
        self.sps_chroma_format_idc
    }

    /// `sps_bitdepth_minus8 + 8`.
    pub fn bit_depth(&self) -> u8 {
        self.sps_bitdepth_minus8 as u8 + BIT_DEPTH_OFFSET
    }

    /// `sps_pic_width_max_in_luma_samples`.
    pub fn sps_pic_width_max_in_luma_samples(&self) -> u32 {
        self.sps_pic_width_max_in_luma_samples
    }

    /// The same SPS with `sps_pic_width_max_in_luma_samples` set.
    #[must_use]
    pub fn with_pic_width_max_in_luma_samples(mut self, width: u32) -> Self {
        self.sps_pic_width_max_in_luma_samples = width;
        self
    }

    /// `sps_pic_height_max_in_luma_samples`.
    pub fn sps_pic_height_max_in_luma_samples(&self) -> u32 {
        self.sps_pic_height_max_in_luma_samples
    }

    /// The same SPS with `sps_pic_height_max_in_luma_samples` set.
    #[must_use]
    pub fn with_pic_height_max_in_luma_samples(mut self, height: u32) -> Self {
        self.sps_pic_height_max_in_luma_samples = height;
        self
    }

    /// The profile, tier and level record, when the SPS carries one.
    pub fn profile_tier_level(&self) -> Option<&VvcProfileTierLevel> {
        self.ptl.as_ref()
    }
}

#[cfg(test)]
mod hrd_cpb_cnt_tests {
    use super::*;

    const LAST_ALLOWED: u32 = 31;
    const FIRST_REFUSED: u32 = 32;

    fn parse_written(hrd_cpb_cnt_minus1: u32) -> Result<VvcGeneralHrd> {
        let hrd = VvcGeneralHrd {
            general_nal_hrd_params_present_flag: true,
            hrd_cpb_cnt_minus1,
            ..VvcGeneralHrd::default()
        };
        let mut w = RbspWriter::new();
        hrd.write(&mut w).expect("write");
        w.trailing_bits().expect("trailing bits");
        let mut r = BitReader::from_rbsp(w.rbsp_bytes(), "hrd").expect("reader");
        VvcGeneralHrd::parse(&mut r)
    }

    #[test]
    fn a_cpb_count_past_the_standard_bound_is_refused() {
        assert!(parse_written(LAST_ALLOWED).is_ok());
        assert!(parse_written(FIRST_REFUSED).is_err());
    }
}
