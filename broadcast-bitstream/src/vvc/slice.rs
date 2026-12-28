//! H.266/VVC picture header (`picture_header_structure()`, §7.3.2.8) and
//! slice header (`slice_header()`, §7.3.7), with `pred_weight_table()`
//! (§7.3.8) and `ref_pic_lists()` (§7.3.9), as models that keep every field
//! and as the header-length walk the CENC encryptor uses to leave the clean
//! slice header in the clear.
//!
//! Citations: ITU-T H.266 (01/2026) §7.3.2.7, §7.3.2.8 (PH), §7.3.7 (SH),
//! §7.3.8, §7.3.9, §7.3.2.17 (`byte_alignment()`), §7.4.7.1 (slice header
//! semantics), §7.4.8 (reference picture lists), §7.4.9 (weighted prediction).

use super::pps::VvcPps;
use super::ps::{
    VvcRefPicListStruct, VvcSequenceParameterSet, ceil_log2, invalid_count, split_nal,
};
use crate::bitreader::BitReader;
use crate::error::{Error, Result};
use alloc::vec::Vec;
use broadcast_core::error::{BufferTooShort, InvalidValue};

/// Number of reference picture lists: list 0 and list 1 (§7.3.9).
const NUM_REF_LISTS: usize = 2;
/// Chroma components Cb and Cr (§7.3.8).
const NUM_CHROMA_COMPONENTS: usize = 2;
/// Offset of `log2_max_pic_order_cnt_lsb_minus4` to `MaxPicOrderCntLsb` width (§7.4.3.2.1).
const POC_LSB_MINUS4_OFFSET: u8 = 4;
/// Largest VCL `nal_unit_type` (H.266 Table 5: VCL types are 0..=11).
const LAST_VCL_NAL_TYPE: u8 = 11;
/// A single reference list (P slice) (§7.3.7).
const COUNT_SINGLE: usize = 1;
/// `nuh_layer_id` mask of the first header byte (§7.3.1.2).
const LAYER_ID_MASK: u8 = 0x3F;
/// `nal_unit_type` shift in the second header byte (§7.3.1.2).
const NAL_TYPE_SHIFT: u8 = 3;
/// `nal_unit_type` mask after the shift (§7.3.1.2).
const NAL_TYPE_MASK: u8 = 0x1F;
/// Bits in a byte.
const BITS_PER_BYTE: usize = 8;

// Field widths of the syntax elements, as their descriptors state.
const PH_EXTENSION_DATA_BYTE_BITS: usize = 8;
const PH_LMCS_APS_ID_BITS: usize = 2;
const PH_SCALING_LIST_APS_ID_BITS: usize = 3;
const SH_SLICE_HEADER_EXTENSION_DATA_BYTE_BITS: usize = 8;
const SH_TS_RESIDUAL_CODING_RICE_IDX_MINUS1_BITS: usize = 3;

/// `nal_unit_type` of a picture header NAL unit (H.266 Table 5).
const PH_NAL_TYPE: u8 = 19;
/// `nal_unit_type` of an IDR_W_RADL slice header NAL unit (H.266 Table 5).
const IDR_W_RADL: u8 = 7;
/// `nal_unit_type` of an IDR_N_LP slice header NAL unit.
const IDR_N_LP: u8 = 8;
/// `nal_unit_type` of a CRA_NUT slice header NAL unit.
const CRA_NUT: u8 = 9;
/// `nal_unit_type` of a GDR_NUT slice header NAL unit.
const GDR_NUT: u8 = 10;
/// `sh_slice_type` values (H.266 Table 15).
const SLICE_TYPE_B: u64 = 0;
const SLICE_TYPE_P: u64 = 1;
const SLICE_TYPE_I: u64 = 2;
/// Bit width of `sh_alf_aps_id_luma[i]` and the APS ids.
const ALF_APS_ID_BITS: u32 = 3;
const ALF_APS_ID_BITS_USIZE: usize = ALF_APS_ID_BITS as usize;

/// `picture_header_structure()` (§7.3.2.8), every syntax element kept.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct VvcPictureHeader {
    pub(crate) ph_gdr_or_irap_pic_flag: bool,
    pub(crate) ph_non_ref_pic_flag: bool,
    pub(crate) ph_gdr_pic_flag: bool,
    pub(crate) ph_inter_slice_allowed_flag: bool,
    pub(crate) ph_intra_slice_allowed_flag: bool,
    pub(crate) ph_pic_parameter_set_id: u8,
    pub(crate) ph_pic_order_cnt_lsb: u32,
    pub(crate) ph_recovery_poc_cnt: u32,
    pub(crate) ph_extra_bit: Vec<bool>,
    pub(crate) ph_poc_msb_cycle_present_flag: bool,
    pub(crate) ph_poc_msb_cycle_val: u32,
    pub(crate) ph_alf_enabled_flag: bool,
    pub(crate) ph_num_alf_aps_ids_luma: u8,
    pub(crate) ph_alf_aps_id_luma: Vec<u8>,
    pub(crate) ph_alf_cb_enabled_flag: bool,
    pub(crate) ph_alf_cr_enabled_flag: bool,
    pub(crate) ph_alf_aps_id_chroma: u8,
    pub(crate) ph_alf_cc_cb_enabled_flag: bool,
    pub(crate) ph_alf_cc_cb_aps_id: u8,
    pub(crate) ph_alf_cc_cr_enabled_flag: bool,
    pub(crate) ph_alf_cc_cr_aps_id: u8,
    pub(crate) ph_lmcs_enabled_flag: bool,
    pub(crate) ph_lmcs_aps_id: u8,
    pub(crate) ph_chroma_residual_scale_flag: bool,
    pub(crate) ph_explicit_scaling_list_enabled_flag: bool,
    pub(crate) ph_scaling_list_aps_id: u8,
    pub(crate) ph_virtual_boundaries_present_flag: bool,
    pub(crate) ph_num_ver_virtual_boundaries: u32,
    pub(crate) ph_virtual_boundary_pos_x_minus1: Vec<u32>,
    pub(crate) ph_num_hor_virtual_boundaries: u32,
    pub(crate) ph_virtual_boundary_pos_y_minus1: Vec<u32>,
    pub(crate) ph_pic_output_flag: bool,
    pub(crate) ph_rpl: Option<VvcRefPicLists>,
    pub(crate) ph_partition_constraints_override_flag: bool,
    pub(crate) ph_log2_diff_min_qt_min_cb_intra_slice_luma: u32,
    pub(crate) ph_max_mtt_hierarchy_depth_intra_slice_luma: u32,
    pub(crate) ph_log2_diff_max_bt_min_qt_intra_slice_luma: u32,
    pub(crate) ph_log2_diff_max_tt_min_qt_intra_slice_luma: u32,
    pub(crate) ph_log2_diff_min_qt_min_cb_intra_slice_chroma: u32,
    pub(crate) ph_max_mtt_hierarchy_depth_intra_slice_chroma: u32,
    pub(crate) ph_log2_diff_max_bt_min_qt_intra_slice_chroma: u32,
    pub(crate) ph_log2_diff_max_tt_min_qt_intra_slice_chroma: u32,
    pub(crate) ph_cu_qp_delta_subdiv_intra_slice: u32,
    pub(crate) ph_cu_chroma_qp_offset_subdiv_intra_slice: u32,
    pub(crate) ph_log2_diff_min_qt_min_cb_inter_slice: u32,
    pub(crate) ph_max_mtt_hierarchy_depth_inter_slice: u32,
    pub(crate) ph_log2_diff_max_bt_min_qt_inter_slice: u32,
    pub(crate) ph_log2_diff_max_tt_min_qt_inter_slice: u32,
    pub(crate) ph_cu_qp_delta_subdiv_inter_slice: u32,
    pub(crate) ph_cu_chroma_qp_offset_subdiv_inter_slice: u32,
    pub(crate) ph_temporal_mvp_enabled_flag: bool,
    pub(crate) ph_collocated_from_l0_flag: bool,
    pub(crate) ph_collocated_ref_idx: u32,
    pub(crate) ph_mmvd_fullpel_only_flag: bool,
    pub(crate) ph_mvd_l1_zero_flag: bool,
    pub(crate) ph_bdof_disabled_flag: bool,
    pub(crate) ph_dmvr_disabled_flag: bool,
    pub(crate) ph_prof_disabled_flag: bool,
    pub(crate) ph_pred_weight_table: Option<VvcPredWeightTable>,
    pub(crate) ph_qp_delta: i64,
    pub(crate) ph_joint_cbcr_sign_flag: bool,
    pub(crate) ph_sao_luma_enabled_flag: bool,
    pub(crate) ph_sao_chroma_enabled_flag: bool,
    pub(crate) ph_deblocking_params_present_flag: bool,
    pub(crate) ph_deblocking_filter_disabled_flag: bool,
    pub(crate) ph_luma_beta_offset_div2: i64,
    pub(crate) ph_luma_tc_offset_div2: i64,
    pub(crate) ph_cb_beta_offset_div2: i64,
    pub(crate) ph_cb_tc_offset_div2: i64,
    pub(crate) ph_cr_beta_offset_div2: i64,
    pub(crate) ph_cr_tc_offset_div2: i64,
    pub(crate) ph_extension_length: u32,
    pub(crate) ph_extension_data_byte: Vec<u8>,
}

/// `ref_pic_lists()` (§7.3.9) as it appears in the picture header or a slice
/// header, one entry per list index that carries syntax.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct VvcRefPicLists {
    pub(crate) lists: [VvcRefPicList; NUM_REF_LISTS],
}

/// One list of `ref_pic_lists()`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct VvcRefPicList {
    pub(crate) rpl_sps_flag: bool,
    pub(crate) rpl_idx: u8,
    pub(crate) ref_pic_list_struct: Option<VvcRefPicListStruct>,
    pub(crate) ltrp: Vec<VvcLtrpInHeader>,
    pub(crate) rpls_idx: usize,
}

/// One long-term reference picture entry of `ref_pic_lists()`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct VvcLtrpInHeader {
    pub(crate) poc_lsb_lt: u8,
    pub(crate) delta_poc_msb_cycle_present_flag: bool,
    pub(crate) delta_poc_msb_cycle_lt: u32,
}

/// `pred_weight_table()` (§7.3.8).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct VvcPredWeightTable {
    pub(crate) luma_log2_weight_denom: u32,
    pub(crate) delta_chroma_log2_weight_denom: i64,
    pub(crate) num_l0_weights: u32,
    pub(crate) num_l1_weights: u32,
    pub(crate) l0: Vec<VvcWeightFlags>,
    pub(crate) l1: Vec<VvcWeightFlags>,
}

/// Per-reference weight flags and offsets of one list of `pred_weight_table()`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct VvcWeightFlags {
    pub(crate) luma_weight_flag: bool,
    pub(crate) chroma_weight_flag: bool,
    pub(crate) delta_luma_weight: i64,
    pub(crate) luma_offset: i64,
    pub(crate) delta_chroma_weight: [i64; NUM_CHROMA_COMPONENTS],
    pub(crate) delta_chroma_offset: [i64; NUM_CHROMA_COMPONENTS],
}

impl VvcPictureHeader {
    /// `ph_pic_parameter_set_id`.
    pub fn ph_pic_parameter_set_id(&self) -> u8 {
        self.ph_pic_parameter_set_id
    }

    /// `ph_inter_slice_allowed_flag`.
    pub fn ph_inter_slice_allowed_flag(&self) -> bool {
        self.ph_inter_slice_allowed_flag
    }

    /// `ph_gdr_or_irap_pic_flag`.
    pub fn ph_gdr_or_irap_pic_flag(&self) -> bool {
        self.ph_gdr_or_irap_pic_flag
    }

    /// `ph_pic_order_cnt_lsb`.
    pub fn ph_pic_order_cnt_lsb(&self) -> u32 {
        self.ph_pic_order_cnt_lsb
    }

    /// Parse `picture_header_rbsp()` from a picture header NAL unit (2-byte
    /// header included).
    pub fn parse(nal: &[u8], sps: &VvcSequenceParameterSet, pps: &VvcPps) -> Result<Self> {
        let (body, nal_type) = split_nal(nal, "VVC PH NAL header")?;
        if nal_type != PH_NAL_TYPE {
            return Err(Error::InvalidValue(InvalidValue::new(
                "nal_unit_type",
                u64::from(nal_type),
                "not a PH_NUT (11) (H.266 Table 5)",
            )));
        }
        let mut r = BitReader::with_unescape(body, "VVC PH")?;
        Self::parse_rbsp(&mut r, sps, pps)
    }

    fn parse_rbsp(r: &mut BitReader, sps: &VvcSequenceParameterSet, pps: &VvcPps) -> Result<Self> {
        let ph = Self::parse_structure(r, sps, pps)?;
        r.expect_trailing_bits("ph_rbsp_trailing_bits")?;
        Ok(ph)
    }

    /// `picture_header_structure()` (§7.3.2.8) without the trailing bits, for
    /// the slice header that carries it inline (`sh_picture_header_in_slice_header_flag`).
    ///
    /// The parsing uses a context without a previous PH (the structure does not
    /// refer to one); the returned value is complete.
    fn parse_structure(
        r: &mut BitReader,
        sps: &VvcSequenceParameterSet,
        pps: &VvcPps,
    ) -> Result<Self> {
        let mut ph = Self {
            ph_gdr_or_irap_pic_flag: r.read_flag("ph_gdr_or_irap_pic_flag")?,
            ph_non_ref_pic_flag: r.read_flag("ph_non_ref_pic_flag")?,
            ..Self::default()
        };
        if ph.ph_gdr_or_irap_pic_flag {
            ph.ph_gdr_pic_flag = r.read_flag("ph_gdr_pic_flag")?;
        }
        ph.ph_inter_slice_allowed_flag = r.read_flag("ph_inter_slice_allowed_flag")?;
        ph.ph_intra_slice_allowed_flag = if ph.ph_inter_slice_allowed_flag {
            r.read_flag("ph_intra_slice_allowed_flag")?
        } else {
            true
        };
        let pps_id = r.read_ue("ph_pic_parameter_set_id")?;
        if pps_id != u64::from(pps.pps_pic_parameter_set_id) {
            return Err(Error::InvalidValue(InvalidValue::new(
                "ph_pic_parameter_set_id",
                pps_id,
                "the picture header refers to a different PPS than the one supplied",
            )));
        }
        ph.ph_pic_parameter_set_id = pps_id as u8;
        ph.ph_pic_order_cnt_lsb = r.read_bits(
            usize::from(sps.sps_log2_max_pic_order_cnt_lsb_minus4 + POC_LSB_MINUS4_OFFSET),
            "ph_pic_order_cnt_lsb",
        )? as u32;
        if ph.ph_gdr_pic_flag {
            ph.ph_recovery_poc_cnt = read_ue_u32(r, "ph_recovery_poc_cnt")?;
        }
        for _ in 0..sps.num_extra_ph_bits() {
            ph.ph_extra_bit.push(r.read_flag("ph_extra_bit[i]")?);
        }
        if sps.sps_poc_msb_cycle_flag {
            ph.ph_poc_msb_cycle_present_flag = r.read_flag("ph_poc_msb_cycle_present_flag")?;
            if ph.ph_poc_msb_cycle_present_flag {
                ph.ph_poc_msb_cycle_val = r.read_bits(
                    usize::try_from(sps.sps_poc_msb_cycle_len_minus1 + 1).unwrap_or(0),
                    "ph_poc_msb_cycle_val",
                )? as u32;
            }
        }
        if sps.sps_alf_enabled_flag && pps.pps_alf_info_in_ph_flag {
            ph.ph_alf_enabled_flag = r.read_flag("ph_alf_enabled_flag")?;
            if ph.ph_alf_enabled_flag {
                Self::parse_alf(r, &mut ph, sps)?;
            }
        }
        if sps.sps_lmcs_enabled_flag {
            ph.ph_lmcs_enabled_flag = r.read_flag("ph_lmcs_enabled_flag")?;
            if ph.ph_lmcs_enabled_flag {
                ph.ph_lmcs_aps_id = r.read_bits(PH_LMCS_APS_ID_BITS, "ph_lmcs_aps_id")? as u8;
                if sps.sps_chroma_format_idc != 0 {
                    ph.ph_chroma_residual_scale_flag =
                        r.read_flag("ph_chroma_residual_scale_flag")?;
                }
            }
        }
        if sps.sps_explicit_scaling_list_enabled_flag {
            ph.ph_explicit_scaling_list_enabled_flag =
                r.read_flag("ph_explicit_scaling_list_enabled_flag")?;
            if ph.ph_explicit_scaling_list_enabled_flag {
                ph.ph_scaling_list_aps_id =
                    r.read_bits(PH_SCALING_LIST_APS_ID_BITS, "ph_scaling_list_aps_id")? as u8;
            }
        }
        if sps.sps_virtual_boundaries_enabled_flag && !sps.sps_virtual_boundaries_present_flag {
            ph.ph_virtual_boundaries_present_flag =
                r.read_flag("ph_virtual_boundaries_present_flag")?;
            if ph.ph_virtual_boundaries_present_flag {
                ph.ph_num_ver_virtual_boundaries = read_ue_u32(r, "ph_num_ver_virtual_boundaries")?;
                for _ in 0..ph.ph_num_ver_virtual_boundaries {
                    ph.ph_virtual_boundary_pos_x_minus1
                        .push(read_ue_u32(r, "ph_virtual_boundary_pos_x_minus1")?);
                }
                ph.ph_num_hor_virtual_boundaries = read_ue_u32(r, "ph_num_hor_virtual_boundaries")?;
                for _ in 0..ph.ph_num_hor_virtual_boundaries {
                    ph.ph_virtual_boundary_pos_y_minus1
                        .push(read_ue_u32(r, "ph_virtual_boundary_pos_y_minus1")?);
                }
            }
        }
        if pps.pps_output_flag_present_flag && !ph.ph_non_ref_pic_flag {
            ph.ph_pic_output_flag = r.read_flag("ph_pic_output_flag")?;
        }
        if pps.pps_rpl_info_in_ph_flag {
            let mut lists = VvcRefPicLists::default();
            lists.parse(r, sps, pps)?;
            ph.ph_rpl = Some(lists);
        }
        if sps.sps_partition_constraints_override_enabled_flag {
            ph.ph_partition_constraints_override_flag =
                r.read_flag("ph_partition_constraints_override_flag")?;
        }
        if ph.ph_intra_slice_allowed_flag {
            Self::parse_intra_slice_part(r, &mut ph, sps, pps)?;
        }
        if ph.ph_inter_slice_allowed_flag {
            Self::parse_inter_slice_part(r, &mut ph, sps, pps)?;
        }
        Self::parse_ph_common_tail(r, &mut ph, sps, pps)?;
        if pps.pps_picture_header_extension_present_flag {
            ph.ph_extension_length = read_ue_u32(r, "ph_extension_length")?;
            for _ in 0..ph.ph_extension_length {
                ph.ph_extension_data_byte.push(
                    r.read_bits(PH_EXTENSION_DATA_BYTE_BITS, "ph_extension_data_byte")? as u8,
                );
            }
        }
        Ok(ph)
    }
}

fn read_ue_u32(r: &mut BitReader, what: &'static str) -> Result<u32> {
    let value = r.read_ue(what)?;
    if value > u64::from(u32::MAX) {
        return Err(invalid_count(what, value));
    }
    Ok(value as u32)
}

impl VvcPictureHeader {
    fn parse_alf(r: &mut BitReader, ph: &mut Self, sps: &VvcSequenceParameterSet) -> Result<()> {
        let num = r.read_bits(ALF_APS_ID_BITS_USIZE, "ph_num_alf_aps_ids_luma")? as u8;
        ph.ph_num_alf_aps_ids_luma = num;
        for _ in 0..num {
            ph.ph_alf_aps_id_luma
                .push(r.read_bits(ALF_APS_ID_BITS_USIZE, "ph_alf_aps_id_luma[i]")? as u8);
        }
        if sps.sps_chroma_format_idc != 0 {
            ph.ph_alf_cb_enabled_flag = r.read_flag("ph_alf_cb_enabled_flag")?;
            ph.ph_alf_cr_enabled_flag = r.read_flag("ph_alf_cr_enabled_flag")?;
        }
        if ph.ph_alf_cb_enabled_flag || ph.ph_alf_cr_enabled_flag {
            ph.ph_alf_aps_id_chroma =
                r.read_bits(ALF_APS_ID_BITS_USIZE, "ph_alf_aps_id_chroma")? as u8;
        }
        if sps.sps_ccalf_enabled_flag {
            ph.ph_alf_cc_cb_enabled_flag = r.read_flag("ph_alf_cc_cb_enabled_flag")?;
            if ph.ph_alf_cc_cb_enabled_flag {
                ph.ph_alf_cc_cb_aps_id =
                    r.read_bits(ALF_APS_ID_BITS_USIZE, "ph_alf_cc_cb_aps_id")? as u8;
            }
            ph.ph_alf_cc_cr_enabled_flag = r.read_flag("ph_alf_cc_cr_enabled_flag")?;
            if ph.ph_alf_cc_cr_enabled_flag {
                ph.ph_alf_cc_cr_aps_id =
                    r.read_bits(ALF_APS_ID_BITS_USIZE, "ph_alf_cc_cr_aps_id")? as u8;
            }
        }
        Ok(())
    }

    fn parse_intra_slice_part(
        r: &mut BitReader,
        ph: &mut Self,
        sps: &VvcSequenceParameterSet,
        pps: &VvcPps,
    ) -> Result<()> {
        if ph.ph_partition_constraints_override_flag {
            ph.ph_log2_diff_min_qt_min_cb_intra_slice_luma =
                read_ue_u32(r, "ph_log2_diff_min_qt_min_cb_intra_slice_luma")?;
            ph.ph_max_mtt_hierarchy_depth_intra_slice_luma =
                read_ue_u32(r, "ph_max_mtt_hierarchy_depth_intra_slice_luma")?;
            if ph.ph_max_mtt_hierarchy_depth_intra_slice_luma != 0 {
                ph.ph_log2_diff_max_bt_min_qt_intra_slice_luma =
                    read_ue_u32(r, "ph_log2_diff_max_bt_min_qt_intra_slice_luma")?;
                ph.ph_log2_diff_max_tt_min_qt_intra_slice_luma =
                    read_ue_u32(r, "ph_log2_diff_max_tt_min_qt_intra_slice_luma")?;
            }
            if sps.sps_qtbtt_dual_tree_intra_flag {
                ph.ph_log2_diff_min_qt_min_cb_intra_slice_chroma =
                    read_ue_u32(r, "ph_log2_diff_min_qt_min_cb_intra_slice_chroma")?;
                ph.ph_max_mtt_hierarchy_depth_intra_slice_chroma =
                    read_ue_u32(r, "ph_max_mtt_hierarchy_depth_intra_slice_chroma")?;
                if ph.ph_max_mtt_hierarchy_depth_intra_slice_chroma != 0 {
                    ph.ph_log2_diff_max_bt_min_qt_intra_slice_chroma =
                        read_ue_u32(r, "ph_log2_diff_max_bt_min_qt_intra_slice_chroma")?;
                    ph.ph_log2_diff_max_tt_min_qt_intra_slice_chroma =
                        read_ue_u32(r, "ph_log2_diff_max_tt_min_qt_intra_slice_chroma")?;
                }
            }
        }
        if pps.pps_cu_qp_delta_enabled_flag {
            ph.ph_cu_qp_delta_subdiv_intra_slice =
                read_ue_u32(r, "ph_cu_qp_delta_subdiv_intra_slice")?;
        }
        if pps.pps_cu_chroma_qp_offset_list_enabled_flag {
            ph.ph_cu_chroma_qp_offset_subdiv_intra_slice =
                read_ue_u32(r, "ph_cu_chroma_qp_offset_subdiv_intra_slice")?;
        }
        Ok(())
    }

    fn parse_ph_common_tail(
        r: &mut BitReader,
        ph: &mut Self,
        sps: &VvcSequenceParameterSet,
        pps: &VvcPps,
    ) -> Result<()> {
        if pps.pps_qp_delta_info_in_ph_flag {
            ph.ph_qp_delta = r.read_se("ph_qp_delta")?;
        }
        if sps.sps_joint_cbcr_enabled_flag {
            ph.ph_joint_cbcr_sign_flag = r.read_flag("ph_joint_cbcr_sign_flag")?;
        }
        if sps.sps_sao_enabled_flag && pps.pps_sao_info_in_ph_flag {
            ph.ph_sao_luma_enabled_flag = r.read_flag("ph_sao_luma_enabled_flag")?;
            if sps.sps_chroma_format_idc != 0 {
                ph.ph_sao_chroma_enabled_flag = r.read_flag("ph_sao_chroma_enabled_flag")?;
            }
        }
        if pps.pps_dbf_info_in_ph_flag {
            ph.ph_deblocking_params_present_flag =
                r.read_flag("ph_deblocking_params_present_flag")?;
            if ph.ph_deblocking_params_present_flag {
                ph.ph_deblocking_filter_disabled_flag = if !pps.pps_deblocking_filter_disabled_flag
                {
                    r.read_flag("ph_deblocking_filter_disabled_flag")?
                } else {
                    true
                };
                if !ph.ph_deblocking_filter_disabled_flag {
                    ph.ph_luma_beta_offset_div2 = r.read_se("ph_luma_beta_offset_div2")?;
                    ph.ph_luma_tc_offset_div2 = r.read_se("ph_luma_tc_offset_div2")?;
                    if pps.pps_chroma_tool_offsets_present_flag {
                        ph.ph_cb_beta_offset_div2 = r.read_se("ph_cb_beta_offset_div2")?;
                        ph.ph_cb_tc_offset_div2 = r.read_se("ph_cb_tc_offset_div2")?;
                        ph.ph_cr_beta_offset_div2 = r.read_se("ph_cr_beta_offset_div2")?;
                        ph.ph_cr_tc_offset_div2 = r.read_se("ph_cr_tc_offset_div2")?;
                    }
                }
            }
        }
        Ok(())
    }

    fn parse_inter_slice_part(
        r: &mut BitReader,
        ph: &mut Self,
        sps: &VvcSequenceParameterSet,
        pps: &VvcPps,
    ) -> Result<()> {
        if ph.ph_partition_constraints_override_flag {
            ph.ph_log2_diff_min_qt_min_cb_inter_slice =
                read_ue_u32(r, "ph_log2_diff_min_qt_min_cb_inter_slice")?;
            ph.ph_max_mtt_hierarchy_depth_inter_slice =
                read_ue_u32(r, "ph_max_mtt_hierarchy_depth_inter_slice")?;
            if ph.ph_max_mtt_hierarchy_depth_inter_slice != 0 {
                ph.ph_log2_diff_max_bt_min_qt_inter_slice =
                    read_ue_u32(r, "ph_log2_diff_max_bt_min_qt_inter_slice")?;
                ph.ph_log2_diff_max_tt_min_qt_inter_slice =
                    read_ue_u32(r, "ph_log2_diff_max_tt_min_qt_inter_slice")?;
            }
        }
        if pps.pps_cu_qp_delta_enabled_flag {
            ph.ph_cu_qp_delta_subdiv_inter_slice =
                read_ue_u32(r, "ph_cu_qp_delta_subdiv_inter_slice")?;
        }
        if pps.pps_cu_chroma_qp_offset_list_enabled_flag {
            ph.ph_cu_chroma_qp_offset_subdiv_inter_slice =
                read_ue_u32(r, "ph_cu_chroma_qp_offset_subdiv_inter_slice")?;
        }
        if sps.sps_temporal_mvp_enabled_flag {
            ph.ph_temporal_mvp_enabled_flag = r.read_flag("ph_temporal_mvp_enabled_flag")?;
            if ph.ph_temporal_mvp_enabled_flag && pps.pps_rpl_info_in_ph_flag {
                let l0 = ph
                    .ph_rpl
                    .as_ref()
                    .map_or(0, |lists| lists.num_ref_entries(0, sps));
                let l1 = ph
                    .ph_rpl
                    .as_ref()
                    .map_or(0, |lists| lists.num_ref_entries(1, sps));
                if l1 > 0 {
                    ph.ph_collocated_from_l0_flag = r.read_flag("ph_collocated_from_l0_flag")?;
                } else {
                    ph.ph_collocated_from_l0_flag = true;
                }
                if (ph.ph_collocated_from_l0_flag && l0 > 1)
                    || (!ph.ph_collocated_from_l0_flag && l1 > 1)
                {
                    ph.ph_collocated_ref_idx = read_ue_u32(r, "ph_collocated_ref_idx")?;
                }
            }
        }
        if sps.sps_mmvd_fullpel_only_enabled_flag {
            ph.ph_mmvd_fullpel_only_flag = r.read_flag("ph_mmvd_fullpel_only_flag")?;
        }
        let presence = if !pps.pps_rpl_info_in_ph_flag {
            true
        } else {
            ph.ph_rpl
                .as_ref()
                .is_some_and(|lists| lists.num_ref_entries(1, sps) > 0)
        };
        if presence {
            ph.ph_mvd_l1_zero_flag = r.read_flag("ph_mvd_l1_zero_flag")?;
            if sps.sps_bdof_control_present_in_ph_flag {
                ph.ph_bdof_disabled_flag = r.read_flag("ph_bdof_disabled_flag")?;
            }
            if sps.sps_dmvr_control_present_in_ph_flag {
                ph.ph_dmvr_disabled_flag = r.read_flag("ph_dmvr_disabled_flag")?;
            }
        }
        if sps.sps_prof_control_present_in_ph_flag {
            ph.ph_prof_disabled_flag = r.read_flag("ph_prof_disabled_flag")?;
        }
        if (pps.pps_weighted_pred_flag || pps.pps_weighted_bipred_flag)
            && pps.pps_wp_info_in_ph_flag
        {
            let mut table = VvcPredWeightTable::default();
            table.parse(r, sps, ph.ph_rpl.as_ref(), pps)?;
            ph.ph_pred_weight_table = Some(table);
        }
        Ok(())
    }
}

impl VvcRefPicLists {
    /// `ref_pic_lists()` (§7.3.9). `sps` holds the candidate lists.
    fn parse(
        &mut self,
        r: &mut BitReader,
        sps: &VvcSequenceParameterSet,
        pps: &VvcPps,
    ) -> Result<()> {
        for list_idx in 0..2 {
            let list_sps_count = sps.num_ref_pic_lists(list_idx);
            let idx_present = list_idx == 0 || pps.pps_rpl1_idx_present_flag;
            let mut list = VvcRefPicList::default();
            let mut rpl_sps_flag = false;
            if list_sps_count > 0 && idx_present {
                rpl_sps_flag = r.read_flag("rpl_sps_flag[i]")?;
            } else if list_sps_count == 0 {
                rpl_sps_flag = false;
            } else if list_idx == 1 && !pps.pps_rpl1_idx_present_flag {
                rpl_sps_flag = self.lists[0].rpl_sps_flag;
            }
            list.rpl_sps_flag = rpl_sps_flag;
            let rpls_idx;
            if rpl_sps_flag {
                let mut rpl_idx = 0u8;
                if list_sps_count > 1 && idx_present {
                    let bits = ceil_log2(list_sps_count as u64);
                    rpl_idx = r.read_bits(bits, "rpl_idx[i]")? as u8;
                } else if list_idx == 1 && !pps.pps_rpl1_idx_present_flag && list_sps_count > 1 {
                    rpl_idx = self.lists[0].rpl_idx;
                }
                list.rpl_idx = rpl_idx;
                rpls_idx = usize::from(rpl_idx);
                if rpls_idx >= list_sps_count {
                    return Err(Error::InvalidValue(InvalidValue::new(
                        "rpl_idx",
                        u64::from(rpl_idx),
                        "past the SPS reference picture lists",
                    )));
                }
            } else {
                let struct_list = VvcRefPicListStruct::parse_in_header(r, sps, list_sps_count)?;
                list.ref_pic_list_struct = Some(struct_list);
                rpls_idx = list_sps_count;
            }
            list.rpls_idx = rpls_idx;
            let rpl = if let Some(struct_list) = &list.ref_pic_list_struct {
                Some(struct_list.clone())
            } else {
                sps.ref_pic_list(list_idx, rpls_idx).cloned()
            };
            let rpl = rpl.ok_or(Error::InvalidValue(InvalidValue::new(
                "rpl_idx",
                rpls_idx as u64,
                "no such SPS reference picture list",
            )))?;
            let num_ltrp = rpl
                .entries
                .iter()
                .filter(|e| !e.inter_layer_ref_pic_flag && !e.st_ref_pic_flag)
                .count();
            for _ in 0..num_ltrp {
                let mut ltrp = VvcLtrpInHeader::default();
                if rpl.ltrp_in_header_flag {
                    ltrp.poc_lsb_lt = r.read_bits(
                        usize::from(
                            sps.sps_log2_max_pic_order_cnt_lsb_minus4 + POC_LSB_MINUS4_OFFSET,
                        ),
                        "poc_lsb_lt",
                    )? as u8;
                }
                ltrp.delta_poc_msb_cycle_present_flag =
                    r.read_flag("delta_poc_msb_cycle_present_flag")?;
                if ltrp.delta_poc_msb_cycle_present_flag {
                    ltrp.delta_poc_msb_cycle_lt = read_ue_u32(r, "delta_poc_msb_cycle_lt")?;
                }
                list.ltrp.push(ltrp);
            }
            self.lists[list_idx] = list;
        }
        Ok(())
    }

    /// `num_ref_entries[listIdx][RplsIdx[listIdx]]`.
    fn num_ref_entries(&self, list_idx: usize, sps: &VvcSequenceParameterSet) -> u64 {
        let list = &self.lists[list_idx];
        if let Some(struct_list) = &list.ref_pic_list_struct {
            u64::from(struct_list.num_ref_entries)
        } else {
            sps.ref_pic_list(list_idx, list.rpls_idx)
                .map_or(0, |rpl| u64::from(rpl.num_ref_entries))
        }
    }
}

impl VvcPredWeightTable {
    /// `pred_weight_table()` (§7.3.8). `rpl` gives the reference counts when
    /// the table lives in the picture header (`pps_wp_info_in_ph_flag`), and
    /// `num_ref_idx_active` the active counts when it lives in the slice header.
    fn parse(
        &mut self,
        r: &mut BitReader,
        sps: &VvcSequenceParameterSet,
        rpl: Option<&VvcRefPicLists>,
        pps: &VvcPps,
    ) -> Result<()> {
        let num_ref_idx_active = [0u64, 0u64];
        self.parse_with(r, sps, rpl, pps, &num_ref_idx_active)
    }

    fn parse_with(
        &mut self,
        r: &mut BitReader,
        sps: &VvcSequenceParameterSet,
        rpl: Option<&VvcRefPicLists>,
        pps: &VvcPps,
        num_ref_idx_active: &[u64; NUM_REF_LISTS],
    ) -> Result<()> {
        let chroma = sps.sps_chroma_format_idc != 0;
        self.luma_log2_weight_denom = read_ue_u32(r, "luma_log2_weight_denom")?;
        if chroma {
            self.delta_chroma_log2_weight_denom = r.read_se("delta_chroma_log2_weight_denom")?;
        }
        let num_l0 = if pps.pps_wp_info_in_ph_flag {
            self.num_l0_weights = read_ue_u32(r, "num_l0_weights")?;
            u64::from(self.num_l0_weights)
        } else {
            num_ref_idx_active[0]
        };
        let n0 = num_l0 as usize;
        self.l0 = parse_weights(r, chroma, n0)?;
        let l1_count = if pps.pps_weighted_bipred_flag && pps.pps_wp_info_in_ph_flag {
            rpl.map_or(0, |lists| lists.num_ref_entries(1, sps)) > 0
        } else {
            false
        };
        let num_l1 = if pps.pps_wp_info_in_ph_flag {
            if l1_count {
                self.num_l1_weights = read_ue_u32(r, "num_l1_weights")?;
                u64::from(self.num_l1_weights)
            } else {
                0
            }
        } else if pps.pps_weighted_bipred_flag {
            num_ref_idx_active[1]
        } else {
            0
        };
        self.l1 = parse_weights(r, chroma, num_l1 as usize)?;
        Ok(())
    }
}

fn parse_weights(r: &mut BitReader, chroma: bool, count: usize) -> Result<Vec<VvcWeightFlags>> {
    let mut out = Vec::with_capacity(count);
    for _ in 0..count {
        let luma = r.read_flag("luma_weight_l0_flag[i]")?;
        out.push(VvcWeightFlags {
            luma_weight_flag: luma,
            ..VvcWeightFlags::default()
        });
    }
    if chroma {
        for entry in out.iter_mut() {
            entry.chroma_weight_flag = r.read_flag("chroma_weight_l0_flag[i]")?;
        }
    }
    for entry in out.iter_mut() {
        if entry.luma_weight_flag {
            entry.delta_luma_weight = r.read_se("delta_luma_weight_l0[i]")?;
            entry.luma_offset = r.read_se("luma_offset_l0[i]")?;
        }
        if entry.chroma_weight_flag {
            for j in 0..2 {
                entry.delta_chroma_weight[j] = r.read_se("delta_chroma_weight_l0[i][j]")?;
                entry.delta_chroma_offset[j] = r.read_se("delta_chroma_offset_l0[i][j]")?;
            }
        }
    }
    Ok(out)
}

/// `slice_header()` (§7.3.7), every syntax element kept through
/// `byte_alignment()`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct VvcSliceHeader {
    pub(crate) sh_picture_header_in_slice_header_flag: bool,
    pub(crate) inline_picture_header: Option<VvcPictureHeader>,
    pub(crate) sh_subpic_id: u32,
    pub(crate) sh_slice_address: u32,
    pub(crate) sh_extra_bit: Vec<bool>,
    pub(crate) sh_num_tiles_in_slice_minus1: u32,
    pub(crate) sh_slice_type: u32,
    pub(crate) sh_no_output_of_prior_pics_flag: bool,
    pub(crate) sh_alf_enabled_flag: bool,
    pub(crate) sh_num_alf_aps_ids_luma: u8,
    pub(crate) sh_alf_aps_id_luma: Vec<u8>,
    pub(crate) sh_alf_cb_enabled_flag: bool,
    pub(crate) sh_alf_cr_enabled_flag: bool,
    pub(crate) sh_alf_aps_id_chroma: u8,
    pub(crate) sh_alf_cc_cb_enabled_flag: bool,
    pub(crate) sh_alf_cc_cb_aps_id: u8,
    pub(crate) sh_alf_cc_cr_enabled_flag: bool,
    pub(crate) sh_alf_cc_cr_aps_id: u8,
    pub(crate) sh_lmcs_used_flag: bool,
    pub(crate) sh_explicit_scaling_list_used_flag: bool,
    pub(crate) sh_rpl: Option<VvcRefPicLists>,
    pub(crate) sh_num_ref_idx_active_override_flag: bool,
    pub(crate) sh_num_ref_idx_active_minus1: [u32; NUM_REF_LISTS],
    pub(crate) sh_cabac_init_flag: bool,
    pub(crate) sh_collocated_from_l0_flag: bool,
    pub(crate) sh_collocated_ref_idx: u32,
    pub(crate) sh_pred_weight_table: Option<VvcPredWeightTable>,
    pub(crate) sh_qp_delta: i64,
    pub(crate) sh_cb_qp_offset: i64,
    pub(crate) sh_cr_qp_offset: i64,
    pub(crate) sh_joint_cbcr_qp_offset: i64,
    pub(crate) sh_cu_chroma_qp_offset_enabled_flag: bool,
    pub(crate) sh_sao_luma_used_flag: bool,
    pub(crate) sh_sao_chroma_used_flag: bool,
    pub(crate) sh_deblocking_params_present_flag: bool,
    pub(crate) sh_deblocking_filter_disabled_flag: bool,
    pub(crate) sh_luma_beta_offset_div2: i64,
    pub(crate) sh_luma_tc_offset_div2: i64,
    pub(crate) sh_cb_beta_offset_div2: i64,
    pub(crate) sh_cb_tc_offset_div2: i64,
    pub(crate) sh_cr_beta_offset_div2: i64,
    pub(crate) sh_cr_tc_offset_div2: i64,
    pub(crate) sh_dep_quant_used_flag: bool,
    pub(crate) sh_sign_data_hiding_used_flag: bool,
    pub(crate) sh_ts_residual_coding_disabled_flag: bool,
    pub(crate) sh_ts_residual_coding_rice_idx_minus1: u8,
    pub(crate) sh_reverse_last_sig_coeff_flag: bool,
    pub(crate) sh_slice_header_extension_length: Option<u32>,
    pub(crate) sh_slice_header_extension_data_byte: Vec<u8>,
    pub(crate) sh_entry_offset_len_minus1: Option<u32>,
    pub(crate) sh_entry_point_offset_minus1: Vec<u32>,
}

/// State derived from the picture header and parameter sets that the slice
/// header conditions read.
struct SliceDerived {
    num_tiles_in_pic: u64,
    subpic_id_bits: usize,
}

fn slice_derived(
    sps: &VvcSequenceParameterSet,
    pps: &VvcPps,
    ph: &VvcPictureHeader,
) -> SliceDerived {
    let layout = pps.tile_layout(sps);
    let num_tiles_in_pic = layout.num_tiles_in_pic() as u64;
    let rpls = ph.ph_rpl.as_ref();
    let rpls_idx = [
        rpls.map_or(0, |r| r.lists[0].rpls_idx),
        rpls.map_or(0, |r| r.lists[1].rpls_idx),
    ];
    let rpl0_entries = rpls.map_or(0, |r| r.num_ref_entries(0, sps));
    let rpl1_entries = rpls.map_or(0, |r| r.num_ref_entries(1, sps));
    let _ = (ph, rpls_idx, rpl0_entries, rpl1_entries);
    SliceDerived {
        num_tiles_in_pic,
        subpic_id_bits: sps.sps_subpic_id_len_minus1 as usize + 1,
    }
}

impl VvcSliceHeader {
    /// Parse `slice_layer_rbsp()`'s header (§7.3.7) of a VCL NAL unit against
    /// the parameter sets and the picture header of the picture it belongs
    /// to.
    pub fn parse(
        nal: &[u8],
        sps: &VvcSequenceParameterSet,
        pps: &VvcPps,
        ph: Option<&VvcPictureHeader>,
    ) -> Result<Self> {
        let (body, nal_type) = split_nal(nal, "VVC slice NAL header")?;
        if nal_type > LAST_VCL_NAL_TYPE {
            return Err(Error::InvalidValue(InvalidValue::new(
                "nal_unit_type",
                u64::from(nal_type),
                "not a VCL NAL unit (H.266 Table 5)",
            )));
        }
        let mut r = BitReader::with_unescape(body, "VVC slice header")?;
        let (header, _, _) = Self::parse_reader(&mut r, nal_type, sps, pps, ph)?;
        Ok(header)
    }
}

impl VvcSliceHeader {
    fn parse_reader(
        r: &mut BitReader,
        nal_type: u8,
        sps: &VvcSequenceParameterSet,
        pps: &VvcPps,
        ph: Option<&VvcPictureHeader>,
    ) -> Result<(Self, usize, Vec<u8>)> {
        let start_bits = r.bit_position();
        let mut sh = Self {
            sh_picture_header_in_slice_header_flag: r
                .read_flag("sh_picture_header_in_slice_header_flag")?,
            ..Self::default()
        };
        let inline_ph = if sh.sh_picture_header_in_slice_header_flag {
            let inline = VvcPictureHeader::parse_structure(r, sps, pps)?;
            sh.inline_picture_header = Some(inline.clone());
            Some(inline)
        } else {
            None
        };
        let ph = if let Some(inline) = &inline_ph {
            inline
        } else {
            ph.ok_or(Error::InvalidInput(
                "VVC slice header without sh_picture_header_in_slice_header_flag needs the picture header",
            ))?
        };
        let derived = slice_derived(sps, pps, ph);
        if sps.sps_subpic_info_present_flag {
            sh.sh_subpic_id = r.read_bits(derived.subpic_id_bits, "sh_subpic_id")? as u32;
        }
        let layout = pps.ctb_layout(sps, None);
        let curr_subpic = current_subpic_idx(sps, pps, &sh, &layout)?;
        let num_slices_in_subpic = layout
            .num_slices_in_subpic
            .get(curr_subpic)
            .copied()
            .unwrap_or(1);
        let address_present = (pps.pps_rect_slice_flag && num_slices_in_subpic > 1)
            || (!pps.pps_rect_slice_flag && derived.num_tiles_in_pic > 1);
        let address_bits = if pps.pps_rect_slice_flag {
            ceil_log2(num_slices_in_subpic)
        } else {
            ceil_log2(derived.num_tiles_in_pic)
        };
        if address_present {
            sh.sh_slice_address = r.read_bits(address_bits, "sh_slice_address")? as u32;
        }
        for _ in 0..sps.num_extra_sh_bits() {
            sh.sh_extra_bit.push(r.read_flag("sh_extra_bit[i]")?);
        }
        if !pps.pps_rect_slice_flag && derived.num_tiles_in_pic > u64::from(sh.sh_slice_address) + 1
        {
            sh.sh_num_tiles_in_slice_minus1 = read_ue_u32(r, "sh_num_tiles_in_slice_minus1")?;
        }
        if ph.ph_inter_slice_allowed_flag {
            let slice_type = r.read_ue("sh_slice_type")?;
            if slice_type > SLICE_TYPE_I {
                return Err(Error::InvalidValue(InvalidValue::new(
                    "sh_slice_type",
                    slice_type,
                    "out of range 0..=2 (H.266 Table 15)",
                )));
            }
            sh.sh_slice_type = slice_type as u32;
        } else {
            sh.sh_slice_type = SLICE_TYPE_I as u32;
        }
        let slice_type = u64::from(sh.sh_slice_type);
        if matches!(nal_type, IDR_W_RADL | IDR_N_LP | CRA_NUT | GDR_NUT) {
            sh.sh_no_output_of_prior_pics_flag = r.read_flag("sh_no_output_of_prior_pics_flag")?;
        }
        if sps.sps_alf_enabled_flag && !pps.pps_alf_info_in_ph_flag {
            sh.sh_alf_enabled_flag = r.read_flag("sh_alf_enabled_flag")?;
            if sh.sh_alf_enabled_flag {
                Self::parse_alf(r, &mut sh, sps)?;
            }
        }
        if ph.ph_lmcs_enabled_flag && !sh.sh_picture_header_in_slice_header_flag {
            sh.sh_lmcs_used_flag = r.read_flag("sh_lmcs_used_flag")?;
        }
        if ph.ph_explicit_scaling_list_enabled_flag && !sh.sh_picture_header_in_slice_header_flag {
            sh.sh_explicit_scaling_list_used_flag =
                r.read_flag("sh_explicit_scaling_list_used_flag")?;
        }
        let idr = nal_type == IDR_W_RADL || nal_type == IDR_N_LP;
        let mut lists_holder: Option<VvcRefPicLists> = None;
        if !pps.pps_rpl_info_in_ph_flag && (!idr || sps.sps_idr_rpl_present_flag) {
            let mut lists = VvcRefPicLists::default();
            lists.parse(r, sps, pps)?;
            sh.sh_rpl = Some(lists.clone());
            lists_holder = Some(lists);
        }
        let rpl_source: Option<&VvcRefPicLists> = if let Some(lists) = &lists_holder {
            Some(lists)
        } else {
            ph.ph_rpl.as_ref()
        };
        let rpl0 = rpl_source.map_or(0, |lists| lists.num_ref_entries(0, sps));
        let rpl1 = rpl_source.map_or(0, |lists| lists.num_ref_entries(1, sps));
        let rpls_idx0 = rpl_source.map_or(0, |l| l.lists[0].rpls_idx);
        let rpls_idx1 = rpl_source.map_or(0, |l| l.lists[1].rpls_idx);
        if (slice_type != SLICE_TYPE_I && rpl0 > 1) || (slice_type == SLICE_TYPE_B && rpl1 > 1) {
            sh.sh_num_ref_idx_active_override_flag =
                r.read_flag("sh_num_ref_idx_active_override_flag")?;
            if sh.sh_num_ref_idx_active_override_flag {
                let count = if slice_type == SLICE_TYPE_B {
                    NUM_REF_LISTS
                } else {
                    COUNT_SINGLE
                };
                for i in 0..count {
                    let entries = if i == 0 { rpl0 } else { rpl1 };
                    if entries > 1 {
                        sh.sh_num_ref_idx_active_minus1[i] =
                            read_ue_u32(r, "sh_num_ref_idx_active_minus1")?;
                    }
                }
            }
        }
        let mut num_ref_idx_active = [0u64; NUM_REF_LISTS];
        let rpl_entries = [rpl0, rpl1];
        for (i, active) in num_ref_idx_active.iter_mut().enumerate() {
            if slice_type == SLICE_TYPE_B || (slice_type == SLICE_TYPE_P && i == 0) {
                if sh.sh_num_ref_idx_active_override_flag {
                    *active = u64::from(sh.sh_num_ref_idx_active_minus1[i]) + 1;
                } else {
                    let entries = rpl_entries[i];
                    let default = u64::from(pps.pps_num_ref_idx_default_active_minus1[i]) + 1;
                    *active = if entries >= default { default } else { entries };
                }
            }
        }
        if slice_type != SLICE_TYPE_I {
            if pps.pps_cabac_init_present_flag {
                sh.sh_cabac_init_flag = r.read_flag("sh_cabac_init_flag")?;
            }
            if ph.ph_temporal_mvp_enabled_flag && !pps.pps_rpl_info_in_ph_flag {
                sh.sh_collocated_from_l0_flag = if slice_type == SLICE_TYPE_B {
                    r.read_flag("sh_collocated_from_l0_flag")?
                } else {
                    true
                };
                if (sh.sh_collocated_from_l0_flag && num_ref_idx_active[0] > 1)
                    || (!sh.sh_collocated_from_l0_flag && num_ref_idx_active[1] > 1)
                {
                    sh.sh_collocated_ref_idx = read_ue_u32(r, "sh_collocated_ref_idx")?;
                }
            }
            if !pps.pps_wp_info_in_ph_flag
                && ((pps.pps_weighted_pred_flag && slice_type == SLICE_TYPE_P)
                    || (pps.pps_weighted_bipred_flag && slice_type == SLICE_TYPE_B))
            {
                let mut table = VvcPredWeightTable::default();
                table.parse_with(r, sps, rpl_source, pps, &num_ref_idx_active)?;
                sh.sh_pred_weight_table = Some(table);
            }
        }
        if !pps.pps_qp_delta_info_in_ph_flag {
            sh.sh_qp_delta = r.read_se("sh_qp_delta")?;
        }
        if pps.pps_slice_chroma_qp_offsets_present_flag {
            sh.sh_cb_qp_offset = r.read_se("sh_cb_qp_offset")?;
            sh.sh_cr_qp_offset = r.read_se("sh_cr_qp_offset")?;
            if sps.sps_joint_cbcr_enabled_flag {
                sh.sh_joint_cbcr_qp_offset = r.read_se("sh_joint_cbcr_qp_offset")?;
            }
        }
        if pps.pps_cu_chroma_qp_offset_list_enabled_flag {
            sh.sh_cu_chroma_qp_offset_enabled_flag =
                r.read_flag("sh_cu_chroma_qp_offset_enabled_flag")?;
        }
        if sps.sps_sao_enabled_flag && !pps.pps_sao_info_in_ph_flag {
            sh.sh_sao_luma_used_flag = r.read_flag("sh_sao_luma_used_flag")?;
            if sps.sps_chroma_format_idc != 0 {
                sh.sh_sao_chroma_used_flag = r.read_flag("sh_sao_chroma_used_flag")?;
            }
        }
        if pps.pps_deblocking_filter_override_enabled_flag && !pps.pps_dbf_info_in_ph_flag {
            sh.sh_deblocking_params_present_flag =
                r.read_flag("sh_deblocking_params_present_flag")?;
        }
        if sh.sh_deblocking_params_present_flag {
            sh.sh_deblocking_filter_disabled_flag = if !pps.pps_deblocking_filter_disabled_flag {
                r.read_flag("sh_deblocking_filter_disabled_flag")?
            } else {
                true
            };
            if !sh.sh_deblocking_filter_disabled_flag {
                sh.sh_luma_beta_offset_div2 = r.read_se("sh_luma_beta_offset_div2")?;
                sh.sh_luma_tc_offset_div2 = r.read_se("sh_luma_tc_offset_div2")?;
                if pps.pps_chroma_tool_offsets_present_flag {
                    sh.sh_cb_beta_offset_div2 = r.read_se("sh_cb_beta_offset_div2")?;
                    sh.sh_cb_tc_offset_div2 = r.read_se("sh_cb_tc_offset_div2")?;
                    sh.sh_cr_beta_offset_div2 = r.read_se("sh_cr_beta_offset_div2")?;
                    sh.sh_cr_tc_offset_div2 = r.read_se("sh_cr_tc_offset_div2")?;
                }
            }
        }
        if sps.sps_dep_quant_enabled_flag {
            sh.sh_dep_quant_used_flag = r.read_flag("sh_dep_quant_used_flag")?;
        }
        if sps.sps_sign_data_hiding_enabled_flag && !sh.sh_dep_quant_used_flag {
            sh.sh_sign_data_hiding_used_flag = r.read_flag("sh_sign_data_hiding_used_flag")?;
        }
        if sps.sps_transform_skip_enabled_flag
            && !sh.sh_dep_quant_used_flag
            && !sh.sh_sign_data_hiding_used_flag
        {
            sh.sh_ts_residual_coding_disabled_flag =
                r.read_flag("sh_ts_residual_coding_disabled_flag")?;
        }
        let rice_present = sps
            .sps_range_extension
            .as_ref()
            .is_some_and(|ext| ext.sps_ts_residual_coding_rice_present_in_sh_flag);
        if !sh.sh_ts_residual_coding_disabled_flag && rice_present {
            sh.sh_ts_residual_coding_rice_idx_minus1 = r.read_bits(
                SH_TS_RESIDUAL_CODING_RICE_IDX_MINUS1_BITS,
                "sh_ts_residual_coding_rice_idx_minus1",
            )? as u8;
        }
        let reverse_present = sps
            .sps_range_extension
            .as_ref()
            .is_some_and(|ext| ext.sps_reverse_last_sig_coeff_enabled_flag);
        if reverse_present {
            sh.sh_reverse_last_sig_coeff_flag = r.read_flag("sh_reverse_last_sig_coeff_flag")?;
        }
        if pps.pps_slice_header_extension_present_flag {
            let len = read_ue_u32(r, "sh_slice_header_extension_length")?;
            sh.sh_slice_header_extension_length = Some(len);
            for _ in 0..len {
                sh.sh_slice_header_extension_data_byte.push(r.read_bits(
                    SH_SLICE_HEADER_EXTENSION_DATA_BYTE_BITS,
                    "sh_slice_header_extension_data_byte",
                )? as u8);
            }
        }
        let num_entry_points = entry_point_count(r, sps, pps, ph, &sh, &derived, nal_type)?;
        if num_entry_points > 0 {
            let len_minus1 = read_ue_u32(r, "sh_entry_offset_len_minus1")?;
            sh.sh_entry_offset_len_minus1 = Some(len_minus1);
            for _ in 0..num_entry_points {
                sh.sh_entry_point_offset_minus1.push(
                    r.read_bits(len_minus1 as usize + 1, "sh_entry_point_offset_minus1")? as u32,
                );
            }
        }
        if !r.read_flag("byte_alignment_bit_equal_to_one")? {
            return Err(Error::InvalidValue(InvalidValue::new(
                "byte_alignment",
                0,
                "the first bit of byte_alignment() is 1 (H.266 §7.3.2.17)",
            )));
        }
        r.align_to_byte("byte_alignment_bit_equal_to_zero")?;
        let header_bits = r.bit_position() - start_bits;
        let _ = (&derived, &rpls_idx0, &rpls_idx1);
        Ok((sh, header_bits, Vec::new()))
    }

    fn parse_alf(r: &mut BitReader, sh: &mut Self, sps: &VvcSequenceParameterSet) -> Result<()> {
        let num = r.read_bits(ALF_APS_ID_BITS_USIZE, "sh_num_alf_aps_ids_luma")? as u8;
        sh.sh_num_alf_aps_ids_luma = num;
        for _ in 0..num {
            sh.sh_alf_aps_id_luma
                .push(r.read_bits(ALF_APS_ID_BITS_USIZE, "sh_alf_aps_id_luma[i]")? as u8);
        }
        if sps.sps_chroma_format_idc != 0 {
            sh.sh_alf_cb_enabled_flag = r.read_flag("sh_alf_cb_enabled_flag")?;
            sh.sh_alf_cr_enabled_flag = r.read_flag("sh_alf_cr_enabled_flag")?;
        }
        if sh.sh_alf_cb_enabled_flag || sh.sh_alf_cr_enabled_flag {
            sh.sh_alf_aps_id_chroma =
                r.read_bits(ALF_APS_ID_BITS_USIZE, "sh_alf_aps_id_chroma")? as u8;
        }
        if sps.sps_ccalf_enabled_flag {
            sh.sh_alf_cc_cb_enabled_flag = r.read_flag("sh_alf_cc_cb_enabled_flag")?;
            if sh.sh_alf_cc_cb_enabled_flag {
                sh.sh_alf_cc_cb_aps_id =
                    r.read_bits(ALF_APS_ID_BITS_USIZE, "sh_alf_cc_cb_aps_id")? as u8;
            }
            sh.sh_alf_cc_cr_enabled_flag = r.read_flag("sh_alf_cc_cr_enabled_flag")?;
            if sh.sh_alf_cc_cr_enabled_flag {
                sh.sh_alf_cc_cr_aps_id =
                    r.read_bits(ALF_APS_ID_BITS_USIZE, "sh_alf_cc_cr_aps_id")? as u8;
            }
        }
        Ok(())
    }
}

/// Where a VVC slice header ends, so `slice_data()` starts at `nal_bytes`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct VvcSliceHeaderLen {
    rbsp_bits: usize,
    nal_bytes: usize,
}

impl VvcSliceHeaderLen {
    /// Bits of the slice header in the unescaped RBSP after the two-byte NAL
    /// header, through `byte_alignment()` (a multiple of 8).
    pub fn rbsp_bits(&self) -> usize {
        self.rbsp_bits
    }

    /// Bytes of the NAL unit (the two-byte NAL header first, emulation
    /// prevention bytes counted) that hold the header.
    pub fn nal_bytes(&self) -> usize {
        self.nal_bytes
    }
}

/// The length of the slice header of one VVC VCL NAL unit against its
/// parameter sets and picture header.
///
/// `max_header_bytes` bounds the NAL bytes read after the two-byte NAL
/// header; a header that does not end inside it is
/// [`Error::BufferTooShort`]. Syntax the reader does not cover is
/// [`Error::Unsupported`]: a non-zero `nuh_layer_id`.
pub fn vvc_slice_header_len(
    nal: &[u8],
    sps: &VvcSequenceParameterSet,
    pps: &VvcPps,
    ph: Option<&VvcPictureHeader>,
    max_header_bytes: usize,
    scratch: &mut Vec<u8>,
) -> Result<VvcSliceHeaderLen> {
    if nal.len() < super::ps::VVC_NAL_HEADER_LEN {
        return Err(Error::BufferTooShort(BufferTooShort::new(
            super::ps::VVC_NAL_HEADER_LEN,
            nal.len(),
            "VVC slice NAL header",
        )));
    }
    let layer_id = nal[0] & LAYER_ID_MASK;
    if layer_id != 0 {
        return Err(Error::Unsupported("VVC slice of a non-base layer"));
    }
    let nal_type = (nal[1] >> NAL_TYPE_SHIFT) & NAL_TYPE_MASK;
    if nal_type > LAST_VCL_NAL_TYPE {
        return Err(Error::Unsupported(
            "VVC NAL unit type is not a VCL NAL unit",
        ));
    }
    let start = super::ps::VVC_NAL_HEADER_LEN;
    let end = nal.len().min(start.saturating_add(max_header_bytes));
    let body = &nal[start..end];
    let mut r = BitReader::with_unescape_in(scratch, body, "VVC slice header")?;
    let parsed = VvcSliceHeader::parse_reader(&mut r, nal_type, sps, pps, ph);
    r.release_into(scratch);
    let (_, header_bits, _) = parsed?;
    let escaped =
        crate::rbsp::escaped_len_of_rbsp_prefix(body, header_bits.div_ceil(BITS_PER_BYTE)).ok_or(
            Error::InvalidInput("slice header bytes outside the unescaped window"),
        )?;
    Ok(VvcSliceHeaderLen {
        rbsp_bits: header_bits,
        nal_bytes: start + escaped,
    })
}

/// `NumEntryPoints` (equation 141, §7.4.7.1) for the slice whose header has
/// just been read through `sh_slice_address`: needs the CTU layout of the
/// slice (§6.5.1) and the tile boundaries.
fn entry_point_count(
    r: &mut BitReader,
    sps: &VvcSequenceParameterSet,
    pps: &VvcPps,
    ph: &VvcPictureHeader,
    sh: &VvcSliceHeader,
    derived: &SliceDerived,
    _nal_type: u8,
) -> Result<usize> {
    if !sps.sps_entry_point_offsets_present_flag {
        return Ok(0);
    }
    let _ = (ph, derived);
    let raster = if pps.pps_rect_slice_flag {
        None
    } else {
        Some((
            u64::from(sh.sh_slice_address),
            u64::from(sh.sh_num_tiles_in_slice_minus1),
        ))
    };
    let layout = pps.ctb_layout(sps, raster);
    let ctbs = if pps.pps_rect_slice_flag {
        let subpic = current_subpic_idx(sps, pps, sh, &layout)?;
        let mut pic_level = sh.sh_slice_address as usize;
        for j in 0..subpic {
            pic_level += layout.num_slices_in_subpic[j] as usize;
        }
        layout
            .ctb_in_slice
            .get(pic_level)
            .cloned()
            .unwrap_or_default()
    } else {
        layout.ctb_in_slice.first().cloned().unwrap_or_default()
    };
    let _ = r;
    let pic_width = layout.pic_width_in_ctbs_y.max(1);
    let (cols, rows) = pps.tile_layout(sps).boundaries();
    let tile_col_bd = |x: u64| -> u64 {
        let mut bd = 0;
        for (i, &c) in cols.iter().enumerate().skip(1) {
            if x < c {
                bd = cols[i - 1];
                break;
            }
            bd = c;
        }
        bd
    };
    let tile_row_bd = |y: u64| -> u64 {
        let mut bd = 0;
        for (i, &c) in rows.iter().enumerate().skip(1) {
            if y < c {
                bd = rows[i - 1];
                break;
            }
            bd = c;
        }
        bd
    };
    let mut count = 0usize;
    for i in 1..ctbs.len() {
        let x = ctbs[i] % pic_width;
        let y = ctbs[i] / pic_width;
        let px = ctbs[i - 1] % pic_width;
        let py = ctbs[i - 1] / pic_width;
        if tile_row_bd(y) != tile_row_bd(py)
            || tile_col_bd(x) != tile_col_bd(px)
            || (y != py && sps.sps_entropy_coding_sync_enabled_flag)
        {
            count += 1;
        }
    }
    Ok(count)
}

fn current_subpic_idx(
    sps: &VvcSequenceParameterSet,
    pps: &VvcPps,
    sh: &VvcSliceHeader,
    layout: &super::pps::VvcCtbLayout,
) -> Result<usize> {
    if !sps.sps_subpic_info_present_flag {
        return Ok(0);
    }
    let num = sps.sps_num_subpics_minus1 as usize + 1;
    let subpic_id_val = |i: usize| -> Option<u32> {
        if sps.sps_subpic_id_mapping_explicitly_signalled_flag {
            if pps.pps_subpic_id_mapping_present_flag {
                pps.pps_subpic_id.get(i).copied()
            } else {
                sps.sps_subpic_id.get(i).copied()
            }
        } else {
            Some(i as u32)
        }
    };
    let _ = layout;
    for i in 0..num {
        if subpic_id_val(i) == Some(sh.sh_subpic_id) {
            return Ok(i);
        }
    }
    Ok(0)
}
