//! H.266/VVC picture parameter set: `pic_parameter_set_rbsp()` (§7.3.2.5)
//! with every syntax element kept, the tile and slice derivations of §6.5.1
//! (equations 14-21), and a byte-exact writer.

use super::ps::{VvcSequenceParameterSet, inconsistent, invalid_count};
use crate::bitreader::BitReader;
use crate::error::{Error, Result};
use crate::ps_writer::RbspWriter;
use alloc::vec::Vec;
use broadcast_core::error::InvalidValue;

/// Number of reference picture lists (list 0 and list 1) (§7.3.2.5).
const NUM_REF_LISTS: usize = 2;

// Field widths of the syntax elements, as their descriptors state.
const PPS_LOG2_CTU_SIZE_MINUS5_BITS: usize = 2;
const PPS_PIC_PARAMETER_SET_ID_BITS: usize = 6;
const PPS_SEQ_PARAMETER_SET_ID_BITS: usize = 4;

/// `nal_unit_type` of a PPS NAL unit (H.266 Table 5).
const PPS_NAL_TYPE: u8 = 16;

/// `pic_parameter_set_rbsp()` (§7.3.2.5), every syntax element kept. Counts
/// the syntax leaves out are kept as the value they take when the elements
/// around them are written.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct VvcPps {
    pub(crate) pps_pic_parameter_set_id: u8,
    pub(crate) pps_seq_parameter_set_id: u8,
    pub(crate) pps_mixed_nalu_types_in_pic_flag: bool,
    pub(crate) pps_pic_width_in_luma_samples: u32,
    pub(crate) pps_pic_height_in_luma_samples: u32,
    pub(crate) pps_conformance_window_flag: bool,
    pub(crate) pps_conf_win_left_offset: u32,
    pub(crate) pps_conf_win_right_offset: u32,
    pub(crate) pps_conf_win_top_offset: u32,
    pub(crate) pps_conf_win_bottom_offset: u32,
    pub(crate) pps_scaling_window_explicit_signalling_flag: bool,
    pub(crate) pps_scaling_win_left_offset: i64,
    pub(crate) pps_scaling_win_right_offset: i64,
    pub(crate) pps_scaling_win_top_offset: i64,
    pub(crate) pps_scaling_win_bottom_offset: i64,
    pub(crate) pps_output_flag_present_flag: bool,
    pub(crate) pps_no_pic_partition_flag: bool,
    pub(crate) pps_subpic_id_mapping_present_flag: bool,
    pub(crate) pps_num_subpics_minus1: u32,
    pub(crate) pps_subpic_id_len_minus1: u32,
    pub(crate) pps_subpic_id: Vec<u32>,
    pub(crate) pps_log2_ctu_size_minus5: u8,
    pub(crate) pps_num_exp_tile_columns_minus1: u32,
    pub(crate) pps_num_exp_tile_rows_minus1: u32,
    pub(crate) pps_tile_column_width_minus1: Vec<u32>,
    pub(crate) pps_tile_row_height_minus1: Vec<u32>,
    pub(crate) pps_loop_filter_across_tiles_enabled_flag: bool,
    pub(crate) pps_rect_slice_flag: bool,
    pub(crate) pps_single_slice_per_subpic_flag: bool,
    pub(crate) pps_num_slices_in_pic_minus1: u32,
    pub(crate) pps_tile_idx_delta_present_flag: bool,
    pub(crate) pps_slices: Vec<VvcSliceLayout>,
    pub(crate) pps_loop_filter_across_slices_enabled_flag: bool,
    pub(crate) pps_cabac_init_present_flag: bool,
    pub(crate) pps_num_ref_idx_default_active_minus1: [u32; NUM_REF_LISTS],
    pub(crate) pps_rpl1_idx_present_flag: bool,
    pub(crate) pps_weighted_pred_flag: bool,
    pub(crate) pps_weighted_bipred_flag: bool,
    pub(crate) pps_ref_wraparound_enabled_flag: bool,
    pub(crate) pps_pic_width_minus_wraparound_offset: u32,
    pub(crate) pps_init_qp_minus26: i64,
    pub(crate) pps_cu_qp_delta_enabled_flag: bool,
    pub(crate) pps_chroma_tool_offsets_present_flag: bool,
    pub(crate) pps_cb_qp_offset: i64,
    pub(crate) pps_cr_qp_offset: i64,
    pub(crate) pps_joint_cbcr_qp_offset_present_flag: bool,
    pub(crate) pps_joint_cbcr_qp_offset_value: i64,
    pub(crate) pps_slice_chroma_qp_offsets_present_flag: bool,
    pub(crate) pps_cu_chroma_qp_offset_list_enabled_flag: bool,
    pub(crate) pps_chroma_qp_offset_list_len_minus1: u32,
    pub(crate) pps_cb_qp_offset_list: Vec<i64>,
    pub(crate) pps_cr_qp_offset_list: Vec<i64>,
    pub(crate) pps_joint_cbcr_qp_offset_list: Vec<i64>,
    pub(crate) pps_deblocking_filter_control_present_flag: bool,
    pub(crate) pps_deblocking_filter_override_enabled_flag: bool,
    pub(crate) pps_deblocking_filter_disabled_flag: bool,
    pub(crate) pps_dbf_info_in_ph_flag: bool,
    pub(crate) pps_luma_beta_offset_div2: i64,
    pub(crate) pps_luma_tc_offset_div2: i64,
    pub(crate) pps_cb_beta_offset_div2: i64,
    pub(crate) pps_cb_tc_offset_div2: i64,
    pub(crate) pps_cr_beta_offset_div2: i64,
    pub(crate) pps_cr_tc_offset_div2: i64,
    pub(crate) pps_rpl_info_in_ph_flag: bool,
    pub(crate) pps_sao_info_in_ph_flag: bool,
    pub(crate) pps_alf_info_in_ph_flag: bool,
    pub(crate) pps_wp_info_in_ph_flag: bool,
    pub(crate) pps_qp_delta_info_in_ph_flag: bool,
    pub(crate) pps_picture_header_extension_present_flag: bool,
    pub(crate) pps_slice_header_extension_present_flag: bool,
    pub(crate) pps_extension_flag: bool,
    pub(crate) pps_extension_data_bits: Vec<bool>,
    pub(crate) trailing_zero_bytes: u8,
}

/// The per-slice syntax of `pic_parameter_set_rbsp()` (§7.3.2.5).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct VvcSliceLayout {
    pub(crate) pps_slice_width_in_tiles_minus1: u32,
    pub(crate) pps_slice_height_in_tiles_minus1: u32,
    pub(crate) pps_num_exp_slices_in_tile: u32,
    pub(crate) pps_exp_slice_height_in_ctus_minus1: Vec<u32>,
    pub(crate) pps_tile_idx_delta_val: i64,
}

/// Tile geometry derived from the PPS and SPS (§6.5.1, equations 14-15).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct VvcTileLayout {
    pub(crate) col_width: Vec<u64>,
    pub(crate) row_height: Vec<u64>,
}

impl VvcTileLayout {
    /// `NumTileColumns`.
    pub fn num_columns(&self) -> usize {
        self.col_width.len()
    }

    /// `NumTileRows`.
    pub fn num_rows(&self) -> usize {
        self.row_height.len()
    }

    /// `NumTilesInPic = NumTileColumns * NumTileRows`.
    pub fn num_tiles_in_pic(&self) -> usize {
        self.num_columns() * self.num_rows()
    }
}

impl VvcPps {
    /// Parse `pic_parameter_set_rbsp()` from a NAL unit (2-byte header
    /// included).
    pub fn parse(nal: &[u8], sps: &VvcSequenceParameterSet) -> Result<Self> {
        let (body, nal_type) = super::ps::split_nal(nal, "VVC PPS NAL header")?;
        if nal_type != PPS_NAL_TYPE {
            return Err(Error::InvalidValue(InvalidValue::new(
                "nal_unit_type",
                u64::from(nal_type),
                "not a PPS_NUT (16) (H.266 Table 5)",
            )));
        }
        let mut r = BitReader::with_unescape(body, "VVC PPS")?;
        Self::parse_reader(&mut r, sps)
    }

    /// The `pic_parameter_set_rbsp()` NAL unit (`nal_unit_type` 16) for the
    /// SPS it refers to.
    pub fn to_nal(
        &self,
        sps: &VvcSequenceParameterSet,
        layer_id: u8,
        temporal_id_plus1: u8,
    ) -> Result<Vec<u8>> {
        let mut w = RbspWriter::new();
        self.write(&mut w, sps)?;
        Ok(w.nal(&super::ps::vvc_nal_header(
            layer_id,
            PPS_NAL_TYPE,
            temporal_id_plus1,
        )))
    }

    /// `pps_pic_parameter_set_id`.
    pub fn pps_pic_parameter_set_id(&self) -> u8 {
        self.pps_pic_parameter_set_id
    }

    /// `pps_seq_parameter_set_id`.
    pub fn pps_seq_parameter_set_id(&self) -> u8 {
        self.pps_seq_parameter_set_id
    }

    /// `pps_rect_slice_flag`.
    pub fn pps_rect_slice_flag(&self) -> bool {
        self.pps_rect_slice_flag
    }

    /// `pps_single_slice_per_subpic_flag`.
    pub fn pps_single_slice_per_subpic_flag(&self) -> bool {
        self.pps_single_slice_per_subpic_flag
    }

    /// `pps_rpl_info_in_ph_flag`.
    pub fn pps_rpl_info_in_ph_flag(&self) -> bool {
        self.pps_rpl_info_in_ph_flag
    }

    /// `pps_deblocking_filter_control_present_flag`.
    pub fn pps_deblocking_filter_control_present_flag(&self) -> bool {
        self.pps_deblocking_filter_control_present_flag
    }

    /// `pps_deblocking_filter_disabled_flag`.
    pub fn pps_deblocking_filter_disabled_flag(&self) -> bool {
        self.pps_deblocking_filter_disabled_flag
    }

    /// `pps_chroma_tool_offsets_present_flag`.
    pub fn pps_chroma_tool_offsets_present_flag(&self) -> bool {
        self.pps_chroma_tool_offsets_present_flag
    }

    /// `pps_num_exp_tile_columns_minus1`.
    pub fn pps_num_exp_tile_columns_minus1(&self) -> u32 {
        self.pps_num_exp_tile_columns_minus1
    }

    /// `pps_num_exp_tile_rows_minus1`.
    pub fn pps_num_exp_tile_rows_minus1(&self) -> u32 {
        self.pps_num_exp_tile_rows_minus1
    }

    /// `pps_num_slices_in_pic_minus1`.
    pub fn pps_num_slices_in_pic_minus1(&self) -> u32 {
        self.pps_num_slices_in_pic_minus1
    }

    /// `NumTilesInPic` (H.266 §6.5.1): tiles of the picture this PPS and
    /// `sps` describe.
    pub fn tile_layout(&self, sps: &VvcSequenceParameterSet) -> VvcTileLayout {
        if self.pps_no_pic_partition_flag {
            return VvcTileLayout {
                col_width: alloc::vec![sps.pic_width_in_ctbs_y()],
                row_height: alloc::vec![sps.pic_height_in_ctbs_y()],
            };
        }
        let width_ctbs = u64::from(self.pps_pic_width_in_luma_samples).div_ceil(sps.ctb_size_y());
        let height_ctbs = u64::from(self.pps_pic_height_in_luma_samples).div_ceil(sps.ctb_size_y());
        let mut col_width = Vec::new();
        let mut remaining = width_ctbs;
        let explicit_cols = self.pps_tile_column_width_minus1.len();
        for &w in &self.pps_tile_column_width_minus1 {
            let w = u64::from(w) + 1;
            col_width.push(w);
            remaining = remaining.saturating_sub(w);
        }
        if remaining > 0 || col_width.is_empty() {
            let uniform = self
                .pps_tile_column_width_minus1
                .last()
                .map_or(1, |w| u64::from(*w) + 1);
            if uniform > 0 {
                while remaining >= uniform {
                    col_width.push(uniform);
                    remaining -= uniform;
                }
            }
            if remaining > 0 {
                col_width.push(remaining);
            }
        }
        let _ = explicit_cols;
        let mut row_height = Vec::new();
        let mut remaining = height_ctbs;
        for &h in &self.pps_tile_row_height_minus1 {
            let h = u64::from(h) + 1;
            row_height.push(h);
            remaining = remaining.saturating_sub(h);
        }
        if remaining > 0 || row_height.is_empty() {
            let uniform = self
                .pps_tile_row_height_minus1
                .last()
                .map_or(1, |h| u64::from(*h) + 1);
            if uniform > 0 {
                while remaining >= uniform {
                    row_height.push(uniform);
                    remaining -= uniform;
                }
            }
            if remaining > 0 {
                row_height.push(remaining);
            }
        }
        VvcTileLayout {
            col_width,
            row_height,
        }
    }
}

impl VvcPps {
    fn parse_reader(r: &mut BitReader, sps: &VvcSequenceParameterSet) -> Result<Self> {
        let mut out = Self {
            pps_pic_parameter_set_id: r
                .read_bits(PPS_PIC_PARAMETER_SET_ID_BITS, "pps_pic_parameter_set_id")?
                as u8,
            pps_seq_parameter_set_id: r
                .read_bits(PPS_SEQ_PARAMETER_SET_ID_BITS, "pps_seq_parameter_set_id")?
                as u8,
            pps_mixed_nalu_types_in_pic_flag: r.read_flag("pps_mixed_nalu_types_in_pic_flag")?,
            pps_pic_width_in_luma_samples: read_ue_u32(r, "pps_pic_width_in_luma_samples")?,
            pps_pic_height_in_luma_samples: read_ue_u32(r, "pps_pic_height_in_luma_samples")?,
            ..Self::default()
        };
        out.pps_conformance_window_flag = r.read_flag("pps_conformance_window_flag")?;
        if out.pps_conformance_window_flag {
            out.pps_conf_win_left_offset = read_ue_u32(r, "pps_conf_win_left_offset")?;
            out.pps_conf_win_right_offset = read_ue_u32(r, "pps_conf_win_right_offset")?;
            out.pps_conf_win_top_offset = read_ue_u32(r, "pps_conf_win_top_offset")?;
            out.pps_conf_win_bottom_offset = read_ue_u32(r, "pps_conf_win_bottom_offset")?;
        }
        out.pps_scaling_window_explicit_signalling_flag =
            r.read_flag("pps_scaling_window_explicit_signalling_flag")?;
        if out.pps_scaling_window_explicit_signalling_flag {
            out.pps_scaling_win_left_offset = r.read_se("pps_scaling_win_left_offset")?;
            out.pps_scaling_win_right_offset = r.read_se("pps_scaling_win_right_offset")?;
            out.pps_scaling_win_top_offset = r.read_se("pps_scaling_win_top_offset")?;
            out.pps_scaling_win_bottom_offset = r.read_se("pps_scaling_win_bottom_offset")?;
        }
        out.pps_output_flag_present_flag = r.read_flag("pps_output_flag_present_flag")?;
        out.pps_no_pic_partition_flag = r.read_flag("pps_no_pic_partition_flag")?;
        out.pps_subpic_id_mapping_present_flag =
            r.read_flag("pps_subpic_id_mapping_present_flag")?;
        if out.pps_subpic_id_mapping_present_flag {
            if !out.pps_no_pic_partition_flag {
                out.pps_num_subpics_minus1 = read_ue_u32(r, "pps_num_subpics_minus1")?;
            }
            out.pps_subpic_id_len_minus1 = read_ue_u32(r, "pps_subpic_id_len_minus1")?;
            let id_bits = out.pps_subpic_id_len_minus1 + 1;
            for _ in 0..=out.pps_num_subpics_minus1 {
                out.pps_subpic_id
                    .push(r.read_bits(id_bits as usize, "pps_subpic_id")? as u32);
            }
        }
        let mut rect_slice = true;
        let mut single_slice_per_subpic = false;
        let mut num_slices_in_pic_minus1 = 0u32;
        if !out.pps_no_pic_partition_flag {
            out.pps_log2_ctu_size_minus5 =
                r.read_bits(PPS_LOG2_CTU_SIZE_MINUS5_BITS, "pps_log2_ctu_size_minus5")? as u8;
            out.pps_num_exp_tile_columns_minus1 =
                read_ue_u32(r, "pps_num_exp_tile_columns_minus1")?;
            out.pps_num_exp_tile_rows_minus1 = read_ue_u32(r, "pps_num_exp_tile_rows_minus1")?;
            for _ in 0..=out.pps_num_exp_tile_columns_minus1 {
                out.pps_tile_column_width_minus1
                    .push(read_ue_u32(r, "pps_tile_column_width_minus1")?);
            }
            for _ in 0..=out.pps_num_exp_tile_rows_minus1 {
                out.pps_tile_row_height_minus1
                    .push(read_ue_u32(r, "pps_tile_row_height_minus1")?);
            }
            let layout = out.tile_layout(sps);
            let num_tiles = layout.num_tiles_in_pic();
            if num_tiles > 1 {
                out.pps_loop_filter_across_tiles_enabled_flag =
                    r.read_flag("pps_loop_filter_across_tiles_enabled_flag")?;
                rect_slice = r.read_flag("pps_rect_slice_flag")?;
            }
            if rect_slice {
                single_slice_per_subpic = r.read_flag("pps_single_slice_per_subpic_flag")?;
            }
            if rect_slice && !single_slice_per_subpic {
                num_slices_in_pic_minus1 = read_ue_u32(r, "pps_num_slices_in_pic_minus1")?;
                if num_slices_in_pic_minus1 > 1 {
                    out.pps_tile_idx_delta_present_flag =
                        r.read_flag("pps_tile_idx_delta_present_flag")?;
                }
                Self::parse_slices(
                    r,
                    &mut out,
                    &layout,
                    num_slices_in_pic_minus1,
                    single_slice_per_subpic,
                )?;
            }
            if !rect_slice || single_slice_per_subpic || num_slices_in_pic_minus1 > 0 {
                out.pps_loop_filter_across_slices_enabled_flag =
                    r.read_flag("pps_loop_filter_across_slices_enabled_flag")?;
            }
        }
        out.pps_rect_slice_flag = rect_slice;
        out.pps_single_slice_per_subpic_flag = single_slice_per_subpic;
        out.pps_num_slices_in_pic_minus1 = num_slices_in_pic_minus1;
        out.pps_cabac_init_present_flag = r.read_flag("pps_cabac_init_present_flag")?;
        for i in 0..2 {
            out.pps_num_ref_idx_default_active_minus1[i] =
                read_ue_u32(r, "pps_num_ref_idx_default_active_minus1")?;
        }
        out.pps_rpl1_idx_present_flag = r.read_flag("pps_rpl1_idx_present_flag")?;
        out.pps_weighted_pred_flag = r.read_flag("pps_weighted_pred_flag")?;
        out.pps_weighted_bipred_flag = r.read_flag("pps_weighted_bipred_flag")?;
        out.pps_ref_wraparound_enabled_flag = r.read_flag("pps_ref_wraparound_enabled_flag")?;
        if out.pps_ref_wraparound_enabled_flag {
            out.pps_pic_width_minus_wraparound_offset =
                read_ue_u32(r, "pps_pic_width_minus_wraparound_offset")?;
        }
        out.pps_init_qp_minus26 = r.read_se("pps_init_qp_minus26")?;
        out.pps_cu_qp_delta_enabled_flag = r.read_flag("pps_cu_qp_delta_enabled_flag")?;
        out.pps_chroma_tool_offsets_present_flag =
            r.read_flag("pps_chroma_tool_offsets_present_flag")?;
        if out.pps_chroma_tool_offsets_present_flag {
            out.pps_cb_qp_offset = r.read_se("pps_cb_qp_offset")?;
            out.pps_cr_qp_offset = r.read_se("pps_cr_qp_offset")?;
            out.pps_joint_cbcr_qp_offset_present_flag =
                r.read_flag("pps_joint_cbcr_qp_offset_present_flag")?;
            if out.pps_joint_cbcr_qp_offset_present_flag {
                out.pps_joint_cbcr_qp_offset_value = r.read_se("pps_joint_cbcr_qp_offset_value")?;
            }
            out.pps_slice_chroma_qp_offsets_present_flag =
                r.read_flag("pps_slice_chroma_qp_offsets_present_flag")?;
            out.pps_cu_chroma_qp_offset_list_enabled_flag =
                r.read_flag("pps_cu_chroma_qp_offset_list_enabled_flag")?;
            if out.pps_cu_chroma_qp_offset_list_enabled_flag {
                out.pps_chroma_qp_offset_list_len_minus1 =
                    read_ue_u32(r, "pps_chroma_qp_offset_list_len_minus1")?;
                for _ in 0..=out.pps_chroma_qp_offset_list_len_minus1 {
                    out.pps_cb_qp_offset_list
                        .push(r.read_se("pps_cb_qp_offset_list")?);
                    out.pps_cr_qp_offset_list
                        .push(r.read_se("pps_cr_qp_offset_list")?);
                    if out.pps_joint_cbcr_qp_offset_present_flag {
                        out.pps_joint_cbcr_qp_offset_list
                            .push(r.read_se("pps_joint_cbcr_qp_offset_list")?);
                    }
                }
            }
        }
        out.pps_deblocking_filter_control_present_flag =
            r.read_flag("pps_deblocking_filter_control_present_flag")?;
        if out.pps_deblocking_filter_control_present_flag {
            out.pps_deblocking_filter_override_enabled_flag =
                r.read_flag("pps_deblocking_filter_override_enabled_flag")?;
            out.pps_deblocking_filter_disabled_flag =
                r.read_flag("pps_deblocking_filter_disabled_flag")?;
            if !out.pps_no_pic_partition_flag && out.pps_deblocking_filter_override_enabled_flag {
                out.pps_dbf_info_in_ph_flag = r.read_flag("pps_dbf_info_in_ph_flag")?;
            }
            if !out.pps_deblocking_filter_disabled_flag {
                out.pps_luma_beta_offset_div2 = r.read_se("pps_luma_beta_offset_div2")?;
                out.pps_luma_tc_offset_div2 = r.read_se("pps_luma_tc_offset_div2")?;
                if out.pps_chroma_tool_offsets_present_flag {
                    out.pps_cb_beta_offset_div2 = r.read_se("pps_cb_beta_offset_div2")?;
                    out.pps_cb_tc_offset_div2 = r.read_se("pps_cb_tc_offset_div2")?;
                    out.pps_cr_beta_offset_div2 = r.read_se("pps_cr_beta_offset_div2")?;
                    out.pps_cr_tc_offset_div2 = r.read_se("pps_cr_tc_offset_div2")?;
                }
            }
        }
        if !out.pps_no_pic_partition_flag {
            out.pps_rpl_info_in_ph_flag = r.read_flag("pps_rpl_info_in_ph_flag")?;
            out.pps_sao_info_in_ph_flag = r.read_flag("pps_sao_info_in_ph_flag")?;
            out.pps_alf_info_in_ph_flag = r.read_flag("pps_alf_info_in_ph_flag")?;
            if (out.pps_weighted_pred_flag || out.pps_weighted_bipred_flag)
                && out.pps_rpl_info_in_ph_flag
            {
                out.pps_wp_info_in_ph_flag = r.read_flag("pps_wp_info_in_ph_flag")?;
            }
            out.pps_qp_delta_info_in_ph_flag = r.read_flag("pps_qp_delta_info_in_ph_flag")?;
        }
        out.pps_picture_header_extension_present_flag =
            r.read_flag("pps_picture_header_extension_present_flag")?;
        out.pps_slice_header_extension_present_flag =
            r.read_flag("pps_slice_header_extension_present_flag")?;
        out.pps_extension_flag = r.read_flag("pps_extension_flag")?;
        if out.pps_extension_flag {
            while r.more_rbsp_data() {
                out.pps_extension_data_bits
                    .push(r.read_flag("pps_extension_data_flag")?);
            }
        }
        out.trailing_zero_bytes = r.expect_trailing_bits("pps_rbsp_trailing_bits")? as u8;
        Ok(out)
    }

    fn parse_slices(
        r: &mut BitReader,
        out: &mut Self,
        layout: &VvcTileLayout,
        num_slices_in_pic_minus1: u32,
        single_slice_per_subpic: bool,
    ) -> Result<()> {
        let num_tile_columns = layout.num_columns() as u64;
        let num_tile_rows = layout.num_rows() as u64;
        if num_tile_columns == 0 || num_tile_rows == 0 {
            return Err(Error::InvalidValue(InvalidValue::new(
                "pps_pic_width_in_luma_samples",
                u64::from(out.pps_pic_width_in_luma_samples),
                "a picture with slices needs at least one tile column and row (H.266 §6.5.1)",
            )));
        }
        let mut tile_idx: i64 = 0;
        let mut i: u32 = 0;
        while i < num_slices_in_pic_minus1 {
            let top_left = tile_idx;
            let tile_x = top_left.rem_euclid(num_tile_columns as i64) as u64;
            let tile_y_raw = top_left / num_tile_columns as i64;
            if tile_y_raw < 0 || tile_y_raw >= num_tile_rows as i64 {
                return Err(Error::InvalidValue(InvalidValue::new(
                    "pps_tile_idx_delta_val",
                    top_left as u64,
                    "tile index outside the picture's tiles (H.266 §7.4.3.5)",
                )));
            }
            let tile_y = tile_y_raw as u64;
            let mut slice = VvcSliceLayout::default();
            if tile_x != num_tile_columns - 1 {
                slice.pps_slice_width_in_tiles_minus1 =
                    read_ue_u32(r, "pps_slice_width_in_tiles_minus1")?;
            }
            if tile_y != num_tile_rows - 1 && (out.pps_tile_idx_delta_present_flag || tile_x == 0) {
                slice.pps_slice_height_in_tiles_minus1 =
                    read_ue_u32(r, "pps_slice_height_in_tiles_minus1")?;
            }
            let slice_width = u64::from(slice.pps_slice_width_in_tiles_minus1) + 1;
            let slice_height = u64::from(slice.pps_slice_height_in_tiles_minus1) + 1;
            let row_height = layout.row_height[tile_y as usize];
            let mut num_slices_in_tile: u64 = 1;
            if slice.pps_slice_width_in_tiles_minus1 == 0
                && slice.pps_slice_height_in_tiles_minus1 == 0
                && row_height > 1
            {
                slice.pps_num_exp_slices_in_tile = read_ue_u32(r, "pps_num_exp_slices_in_tile")?;
                for _ in 0..slice.pps_num_exp_slices_in_tile {
                    slice
                        .pps_exp_slice_height_in_ctus_minus1
                        .push(read_ue_u32(r, "pps_exp_slice_height_in_ctus_minus1")?);
                }
                num_slices_in_tile =
                    count_slices_in_tile(row_height, &slice.pps_exp_slice_height_in_ctus_minus1);
                i = i.saturating_add((num_slices_in_tile - 1) as u32);
            }
            let _ = num_slices_in_tile;
            out.pps_slices.push(slice);
            i += 1;
            if out.pps_tile_idx_delta_present_flag && i < num_slices_in_pic_minus1 {
                let delta = r.read_se("pps_tile_idx_delta_val")?;
                if let Some(last) = out.pps_slices.last_mut() {
                    last.pps_tile_idx_delta_val = delta;
                }
                tile_idx += delta;
            } else if i < num_slices_in_pic_minus1 {
                tile_idx += slice_width as i64;
                if tile_idx.rem_euclid(num_tile_columns as i64) == 0 {
                    tile_idx += (slice_height as i64 - 1) * num_tile_columns as i64;
                }
            }
        }
        let _ = single_slice_per_subpic;
        Ok(())
    }
}

/// `NumSlicesInTile[i]` from equation (21) of §6.5.1: the explicitly given
/// slice heights, then uniform slices of the last explicit height, then one
/// remainder slice.
fn count_slices_in_tile(row_height: u64, explicit: &[u32]) -> u64 {
    if explicit.is_empty() {
        return 1;
    }
    let mut remaining = row_height;
    for &h in explicit {
        remaining = remaining.saturating_sub(u64::from(h) + 1);
    }
    let uniform = explicit.last().map_or(0, |h| u64::from(*h) + 1);
    let mut count = explicit.len() as u64;
    if uniform > 0 {
        while remaining >= uniform {
            remaining -= uniform;
            count += 1;
        }
    }
    if remaining > 0 {
        count += 1;
    }
    count
}

fn read_ue_u32(r: &mut BitReader, what: &'static str) -> Result<u32> {
    let value = r.read_ue(what)?;
    if value > u64::from(u32::MAX) {
        return Err(invalid_count(what, value));
    }
    Ok(value as u32)
}

impl VvcPps {
    fn write(&self, w: &mut RbspWriter, sps: &VvcSequenceParameterSet) -> Result<()> {
        w.bits(
            u64::from(self.pps_pic_parameter_set_id),
            PPS_PIC_PARAMETER_SET_ID_BITS as u32,
            "pps_pic_parameter_set_id",
        )?;
        w.bits(
            u64::from(self.pps_seq_parameter_set_id),
            PPS_SEQ_PARAMETER_SET_ID_BITS as u32,
            "pps_seq_parameter_set_id",
        )?;
        w.flag(
            self.pps_mixed_nalu_types_in_pic_flag,
            "pps_mixed_nalu_types_in_pic_flag",
        )?;
        w.ue(
            u64::from(self.pps_pic_width_in_luma_samples),
            "pps_pic_width_in_luma_samples",
        )?;
        w.ue(
            u64::from(self.pps_pic_height_in_luma_samples),
            "pps_pic_height_in_luma_samples",
        )?;
        w.flag(
            self.pps_conformance_window_flag,
            "pps_conformance_window_flag",
        )?;
        if self.pps_conformance_window_flag {
            w.ue(
                u64::from(self.pps_conf_win_left_offset),
                "pps_conf_win_left_offset",
            )?;
            w.ue(
                u64::from(self.pps_conf_win_right_offset),
                "pps_conf_win_right_offset",
            )?;
            w.ue(
                u64::from(self.pps_conf_win_top_offset),
                "pps_conf_win_top_offset",
            )?;
            w.ue(
                u64::from(self.pps_conf_win_bottom_offset),
                "pps_conf_win_bottom_offset",
            )?;
        }
        w.flag(
            self.pps_scaling_window_explicit_signalling_flag,
            "pps_scaling_window_explicit_signalling_flag",
        )?;
        if self.pps_scaling_window_explicit_signalling_flag {
            w.se(
                self.pps_scaling_win_left_offset,
                "pps_scaling_win_left_offset",
            )?;
            w.se(
                self.pps_scaling_win_right_offset,
                "pps_scaling_win_right_offset",
            )?;
            w.se(
                self.pps_scaling_win_top_offset,
                "pps_scaling_win_top_offset",
            )?;
            w.se(
                self.pps_scaling_win_bottom_offset,
                "pps_scaling_win_bottom_offset",
            )?;
        }
        w.flag(
            self.pps_output_flag_present_flag,
            "pps_output_flag_present_flag",
        )?;
        w.flag(self.pps_no_pic_partition_flag, "pps_no_pic_partition_flag")?;
        w.flag(
            self.pps_subpic_id_mapping_present_flag,
            "pps_subpic_id_mapping_present_flag",
        )?;
        if self.pps_subpic_id_mapping_present_flag {
            if !self.pps_no_pic_partition_flag {
                w.ue(
                    u64::from(self.pps_num_subpics_minus1),
                    "pps_num_subpics_minus1",
                )?;
            }
            w.ue(
                u64::from(self.pps_subpic_id_len_minus1),
                "pps_subpic_id_len_minus1",
            )?;
            if self.pps_subpic_id.len() != self.pps_num_subpics_minus1 as usize + 1 {
                return Err(inconsistent(
                    "pps_subpic_id",
                    self.pps_subpic_id.len() as u64,
                    "one id per subpicture",
                ));
            }
            let id_bits = self.pps_subpic_id_len_minus1 + 1;
            for &id in &self.pps_subpic_id {
                w.dynamic_bits(u64::from(id), id_bits, "pps_subpic_id")?;
            }
        }
        if !self.pps_no_pic_partition_flag {
            w.bits(
                u64::from(self.pps_log2_ctu_size_minus5),
                PPS_LOG2_CTU_SIZE_MINUS5_BITS as u32,
                "pps_log2_ctu_size_minus5",
            )?;
            w.ue(
                u64::from(self.pps_num_exp_tile_columns_minus1),
                "pps_num_exp_tile_columns_minus1",
            )?;
            w.ue(
                u64::from(self.pps_num_exp_tile_rows_minus1),
                "pps_num_exp_tile_rows_minus1",
            )?;
            if self.pps_tile_column_width_minus1.len()
                != self.pps_num_exp_tile_columns_minus1 as usize + 1
                || self.pps_tile_row_height_minus1.len()
                    != self.pps_num_exp_tile_rows_minus1 as usize + 1
            {
                return Err(inconsistent(
                    "pps_tile_column_width_minus1",
                    self.pps_tile_column_width_minus1.len() as u64,
                    "one entry per explicit tile column and row",
                ));
            }
            for &width in &self.pps_tile_column_width_minus1 {
                w.ue(u64::from(width), "pps_tile_column_width_minus1")?;
            }
            for &height in &self.pps_tile_row_height_minus1 {
                w.ue(u64::from(height), "pps_tile_row_height_minus1")?;
            }
            let layout = self.tile_layout(sps);
            if layout.num_tiles_in_pic() > 1 {
                w.flag(
                    self.pps_loop_filter_across_tiles_enabled_flag,
                    "pps_loop_filter_across_tiles_enabled_flag",
                )?;
                w.flag(self.pps_rect_slice_flag, "pps_rect_slice_flag")?;
            } else if !self.pps_rect_slice_flag {
                return Err(inconsistent(
                    "pps_rect_slice_flag",
                    0,
                    "inferred to be 1 when NumTilesInPic is 1",
                ));
            }
            if self.pps_rect_slice_flag {
                w.flag(
                    self.pps_single_slice_per_subpic_flag,
                    "pps_single_slice_per_subpic_flag",
                )?;
            } else if self.pps_single_slice_per_subpic_flag {
                return Err(inconsistent(
                    "pps_single_slice_per_subpic_flag",
                    1,
                    "absent when pps_rect_slice_flag is 0",
                ));
            }
            let mut num_slices_in_pic_minus1 = self.pps_num_slices_in_pic_minus1;
            if self.pps_single_slice_per_subpic_flag && !self.pps_rect_slice_flag {
                num_slices_in_pic_minus1 = sps.sps_num_subpics_minus1;
            }
            if self.pps_rect_slice_flag && !self.pps_single_slice_per_subpic_flag {
                w.ue(
                    u64::from(num_slices_in_pic_minus1),
                    "pps_num_slices_in_pic_minus1",
                )?;
                if num_slices_in_pic_minus1 > 1 {
                    w.flag(
                        self.pps_tile_idx_delta_present_flag,
                        "pps_tile_idx_delta_present_flag",
                    )?;
                } else if self.pps_tile_idx_delta_present_flag {
                    return Err(inconsistent(
                        "pps_tile_idx_delta_present_flag",
                        1,
                        "absent when pps_num_slices_in_pic_minus1 is 1",
                    ));
                }
                self.write_slices(w, &layout, num_slices_in_pic_minus1)?;
            } else if !self.pps_slices.is_empty() {
                return Err(inconsistent(
                    "pps_slices",
                    self.pps_slices.len() as u64,
                    "no slice layout in this PPS",
                ));
            }
            let loop_filter_across_slices_present = !self.pps_rect_slice_flag
                || self.pps_single_slice_per_subpic_flag
                || num_slices_in_pic_minus1 > 0;
            if loop_filter_across_slices_present {
                w.flag(
                    self.pps_loop_filter_across_slices_enabled_flag,
                    "pps_loop_filter_across_slices_enabled_flag",
                )?;
            } else if self.pps_loop_filter_across_slices_enabled_flag {
                return Err(inconsistent(
                    "pps_loop_filter_across_slices_enabled_flag",
                    1,
                    "absent for a single slice per picture",
                ));
            }
        }
        w.flag(
            self.pps_cabac_init_present_flag,
            "pps_cabac_init_present_flag",
        )?;
        for i in 0..2 {
            w.ue(
                u64::from(self.pps_num_ref_idx_default_active_minus1[i]),
                "pps_num_ref_idx_default_active_minus1",
            )?;
        }
        w.flag(self.pps_rpl1_idx_present_flag, "pps_rpl1_idx_present_flag")?;
        w.flag(self.pps_weighted_pred_flag, "pps_weighted_pred_flag")?;
        w.flag(self.pps_weighted_bipred_flag, "pps_weighted_bipred_flag")?;
        w.flag(
            self.pps_ref_wraparound_enabled_flag,
            "pps_ref_wraparound_enabled_flag",
        )?;
        if self.pps_ref_wraparound_enabled_flag {
            w.ue(
                u64::from(self.pps_pic_width_minus_wraparound_offset),
                "pps_pic_width_minus_wraparound_offset",
            )?;
        }
        w.se(self.pps_init_qp_minus26, "pps_init_qp_minus26")?;
        w.flag(
            self.pps_cu_qp_delta_enabled_flag,
            "pps_cu_qp_delta_enabled_flag",
        )?;
        w.flag(
            self.pps_chroma_tool_offsets_present_flag,
            "pps_chroma_tool_offsets_present_flag",
        )?;
        if self.pps_chroma_tool_offsets_present_flag {
            w.se(self.pps_cb_qp_offset, "pps_cb_qp_offset")?;
            w.se(self.pps_cr_qp_offset, "pps_cr_qp_offset")?;
            w.flag(
                self.pps_joint_cbcr_qp_offset_present_flag,
                "pps_joint_cbcr_qp_offset_present_flag",
            )?;
            if self.pps_joint_cbcr_qp_offset_present_flag {
                w.se(
                    self.pps_joint_cbcr_qp_offset_value,
                    "pps_joint_cbcr_qp_offset_value",
                )?;
            }
            w.flag(
                self.pps_slice_chroma_qp_offsets_present_flag,
                "pps_slice_chroma_qp_offsets_present_flag",
            )?;
            w.flag(
                self.pps_cu_chroma_qp_offset_list_enabled_flag,
                "pps_cu_chroma_qp_offset_list_enabled_flag",
            )?;
            if self.pps_cu_chroma_qp_offset_list_enabled_flag {
                w.ue(
                    u64::from(self.pps_chroma_qp_offset_list_len_minus1),
                    "pps_chroma_qp_offset_list_len_minus1",
                )?;
                let n = self.pps_chroma_qp_offset_list_len_minus1 as usize + 1;
                if self.pps_cb_qp_offset_list.len() != n || self.pps_cr_qp_offset_list.len() != n {
                    return Err(inconsistent(
                        "pps_cb_qp_offset_list",
                        n as u64,
                        "one entry per list index",
                    ));
                }
                if self.pps_joint_cbcr_qp_offset_present_flag
                    && self.pps_joint_cbcr_qp_offset_list.len() != n
                {
                    return Err(inconsistent(
                        "pps_joint_cbcr_qp_offset_list",
                        n as u64,
                        "one entry per list index",
                    ));
                }
                for i in 0..n {
                    w.se(self.pps_cb_qp_offset_list[i], "pps_cb_qp_offset_list")?;
                    w.se(self.pps_cr_qp_offset_list[i], "pps_cr_qp_offset_list")?;
                    if self.pps_joint_cbcr_qp_offset_present_flag {
                        w.se(
                            self.pps_joint_cbcr_qp_offset_list[i],
                            "pps_joint_cbcr_qp_offset_list",
                        )?;
                    }
                }
            }
        }
        w.flag(
            self.pps_deblocking_filter_control_present_flag,
            "pps_deblocking_filter_control_present_flag",
        )?;
        if self.pps_deblocking_filter_control_present_flag {
            w.flag(
                self.pps_deblocking_filter_override_enabled_flag,
                "pps_deblocking_filter_override_enabled_flag",
            )?;
            w.flag(
                self.pps_deblocking_filter_disabled_flag,
                "pps_deblocking_filter_disabled_flag",
            )?;
            if !self.pps_no_pic_partition_flag && self.pps_deblocking_filter_override_enabled_flag {
                w.flag(self.pps_dbf_info_in_ph_flag, "pps_dbf_info_in_ph_flag")?;
            }
            if !self.pps_deblocking_filter_disabled_flag {
                w.se(self.pps_luma_beta_offset_div2, "pps_luma_beta_offset_div2")?;
                w.se(self.pps_luma_tc_offset_div2, "pps_luma_tc_offset_div2")?;
                if self.pps_chroma_tool_offsets_present_flag {
                    w.se(self.pps_cb_beta_offset_div2, "pps_cb_beta_offset_div2")?;
                    w.se(self.pps_cb_tc_offset_div2, "pps_cb_tc_offset_div2")?;
                    w.se(self.pps_cr_beta_offset_div2, "pps_cr_beta_offset_div2")?;
                    w.se(self.pps_cr_tc_offset_div2, "pps_cr_tc_offset_div2")?;
                }
            }
        }
        if !self.pps_no_pic_partition_flag {
            w.flag(self.pps_rpl_info_in_ph_flag, "pps_rpl_info_in_ph_flag")?;
            w.flag(self.pps_sao_info_in_ph_flag, "pps_sao_info_in_ph_flag")?;
            w.flag(self.pps_alf_info_in_ph_flag, "pps_alf_info_in_ph_flag")?;
            if (self.pps_weighted_pred_flag || self.pps_weighted_bipred_flag)
                && self.pps_rpl_info_in_ph_flag
            {
                w.flag(self.pps_wp_info_in_ph_flag, "pps_wp_info_in_ph_flag")?;
            }
            w.flag(
                self.pps_qp_delta_info_in_ph_flag,
                "pps_qp_delta_info_in_ph_flag",
            )?;
        }
        w.flag(
            self.pps_picture_header_extension_present_flag,
            "pps_picture_header_extension_present_flag",
        )?;
        w.flag(
            self.pps_slice_header_extension_present_flag,
            "pps_slice_header_extension_present_flag",
        )?;
        w.flag(self.pps_extension_flag, "pps_extension_flag")?;
        if self.pps_extension_flag {
            for &bit in &self.pps_extension_data_bits {
                w.flag(bit, "pps_extension_data_flag")?;
            }
        }
        w.trailing_bits()?;
        w.trailing_zero_bytes(self.trailing_zero_bytes)
    }

    fn write_slices(
        &self,
        w: &mut RbspWriter,
        layout: &VvcTileLayout,
        num_slices_in_pic_minus1: u32,
    ) -> Result<()> {
        let num_tile_columns = layout.num_columns() as u64;
        let num_tile_rows = layout.num_rows() as u64;
        let mut tile_idx: i64 = 0;
        let mut i: u32 = 0;
        let mut written = 0usize;
        while i < num_slices_in_pic_minus1 {
            let slice = self.pps_slices.get(written).ok_or_else(|| {
                inconsistent("pps_slices", written as u64, "missing slice layout")
            })?;
            written += 1;
            let top_left = tile_idx;
            let tile_x = top_left.rem_euclid(num_tile_columns as i64) as u64;
            let tile_y = (top_left / num_tile_columns as i64) as u64;
            if tile_x != num_tile_columns - 1 {
                w.ue(
                    u64::from(slice.pps_slice_width_in_tiles_minus1),
                    "pps_slice_width_in_tiles_minus1",
                )?;
            } else if slice.pps_slice_width_in_tiles_minus1 != 0 {
                return Err(inconsistent(
                    "pps_slice_width_in_tiles_minus1",
                    u64::from(slice.pps_slice_width_in_tiles_minus1),
                    "absent at the last tile column",
                ));
            }
            if tile_y != num_tile_rows - 1 && (self.pps_tile_idx_delta_present_flag || tile_x == 0)
            {
                w.ue(
                    u64::from(slice.pps_slice_height_in_tiles_minus1),
                    "pps_slice_height_in_tiles_minus1",
                )?;
            } else if slice.pps_slice_height_in_tiles_minus1 != 0 {
                return Err(inconsistent(
                    "pps_slice_height_in_tiles_minus1",
                    u64::from(slice.pps_slice_height_in_tiles_minus1),
                    "absent at the last tile row",
                ));
            }
            let slice_width = u64::from(slice.pps_slice_width_in_tiles_minus1) + 1;
            let slice_height = u64::from(slice.pps_slice_height_in_tiles_minus1) + 1;
            let row_height = layout.row_height[tile_y as usize];
            let mut num_slices_in_tile = 1u64;
            if slice.pps_slice_width_in_tiles_minus1 == 0
                && slice.pps_slice_height_in_tiles_minus1 == 0
                && row_height > 1
            {
                w.ue(
                    u64::from(slice.pps_num_exp_slices_in_tile),
                    "pps_num_exp_slices_in_tile",
                )?;
                if slice.pps_exp_slice_height_in_ctus_minus1.len()
                    != slice.pps_num_exp_slices_in_tile as usize
                {
                    return Err(inconsistent(
                        "pps_exp_slice_height_in_ctus_minus1",
                        slice.pps_exp_slice_height_in_ctus_minus1.len() as u64,
                        "one entry per explicit slice in tile",
                    ));
                }
                for &h in &slice.pps_exp_slice_height_in_ctus_minus1 {
                    w.ue(u64::from(h), "pps_exp_slice_height_in_ctus_minus1")?;
                }
                num_slices_in_tile =
                    count_slices_in_tile(row_height, &slice.pps_exp_slice_height_in_ctus_minus1);
                i = i.saturating_add((num_slices_in_tile - 1) as u32);
            } else if slice.pps_num_exp_slices_in_tile != 0
                || !slice.pps_exp_slice_height_in_ctus_minus1.is_empty()
            {
                return Err(inconsistent(
                    "pps_num_exp_slices_in_tile",
                    u64::from(slice.pps_num_exp_slices_in_tile),
                    "absent unless the slice is one plain tile",
                ));
            }
            i += 1;
            let _ = num_slices_in_tile;
            if self.pps_tile_idx_delta_present_flag && i < num_slices_in_pic_minus1 {
                w.se(slice.pps_tile_idx_delta_val, "pps_tile_idx_delta_val")?;
                tile_idx += slice.pps_tile_idx_delta_val;
            } else if i < num_slices_in_pic_minus1 {
                tile_idx += slice_width as i64;
                if tile_idx.rem_euclid(num_tile_columns as i64) == 0 {
                    tile_idx += (slice_height as i64 - 1) * num_tile_columns as i64;
                }
            }
        }
        Ok(())
    }
}

/// The CTU layout of a picture under a PPS and SPS (§6.5.1, equations 14-23):
/// tile boundaries, per-slice CTU lists in raster order, and which slices
/// belong to which subpicture.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct VvcCtbLayout {
    /// `TileColBdVal[i]`, `NumTileColumns + 1` entries.
    pub(crate) tile_col_bd: Vec<u64>,
    /// `TileRowBdVal[j]`, `NumTileRows + 1` entries.
    pub(crate) tile_row_bd: Vec<u64>,
    /// `PicWidthInCtbsY`.
    pub(crate) pic_width_in_ctbs_y: u64,
    /// `CtbAddrInSlice[i]` in raster order, one list per slice.
    pub(crate) ctb_in_slice: Vec<Vec<u64>>,
    /// `SliceTopLeftTileIdx[i]`.
    pub(crate) slice_top_left_tile_idx: Vec<usize>,
    /// `NumSlicesInSubpic[subpic]`.
    pub(crate) num_slices_in_subpic: Vec<u64>,
    /// `SubpicIdxForSlice[slice]`.
    pub(crate) subpic_idx_for_slice: Vec<usize>,
}

impl VvcTileLayout {
    /// `TileColBdVal[i]` and `TileRowBdVal[j]` (equations 16, 17).
    pub(crate) fn boundaries(&self) -> (Vec<u64>, Vec<u64>) {
        let mut cols = alloc::vec![0u64];
        for w in &self.col_width {
            let last = cols.last().copied().unwrap_or(0);
            cols.push(last + w);
        }
        let mut rows = alloc::vec![0u64];
        for h in &self.row_height {
            let last = rows.last().copied().unwrap_or(0);
            rows.push(last + h);
        }
        (cols, rows)
    }
}

impl VvcPps {
    /// The CTU layout of the picture (§6.5.1) for `sh_slice_address` and
    /// `sh_num_tiles_in_slice_minus1` of a raster-scan slice (the rectangular
    /// slice layout is derived from the PPS alone).
    ///
    /// A raster-scan slice (`pps_rect_slice_flag == 0`) is built from its
    /// `sh_slice_address` (a tile index) and `sh_num_tiles_in_slice_minus1`.
    pub fn ctb_layout(
        &self,
        sps: &VvcSequenceParameterSet,
        raster_slice: Option<(u64, u64)>,
    ) -> VvcCtbLayout {
        let layout = self.tile_layout(sps);
        let pic_width_in_ctbs_y =
            u64::from(self.pps_pic_width_in_luma_samples).div_ceil(sps.ctb_size_y());
        let (tile_col_bd, tile_row_bd) = layout.boundaries();
        let num_tile_columns = layout.num_columns() as u64;
        let mut out = VvcCtbLayout {
            tile_col_bd,
            tile_row_bd,
            pic_width_in_ctbs_y,
            ..VvcCtbLayout::default()
        };
        let mut top_left_tiles: Vec<usize> = Vec::new();
        if self.pps_rect_slice_flag {
            if self.pps_single_slice_per_subpic_flag {
                if !sps.sps_subpic_info_present_flag {
                    out.ctb_in_slice.push(all_ctbs(
                        pic_width_in_ctbs_y,
                        &out.tile_col_bd,
                        &out.tile_row_bd,
                    ));
                    top_left_tiles.push(0);
                } else {
                    for i in 0..=sps.sps_num_subpics_minus1 {
                        let left = u64::from(sps.sps_subpic_ctu_top_left_x[i as usize]);
                        let top = u64::from(sps.sps_subpic_ctu_top_left_y[i as usize]);
                        let right = left + u64::from(sps.sps_subpic_width_minus1[i as usize]) + 1;
                        let bottom = top + u64::from(sps.sps_subpic_height_minus1[i as usize]) + 1;
                        out.ctb_in_slice.push(add_ctbs(
                            pic_width_in_ctbs_y,
                            left,
                            right,
                            top,
                            bottom,
                        ));
                        top_left_tiles.push(0);
                    }
                }
            } else {
                let num_slices = self.pps_num_slices_in_pic_minus1 as usize + 1;
                let mut tile_idx: i64 = 0;
                let mut slices: Vec<Vec<u64>> = Vec::new();
                let mut slice_top_left: Vec<usize> = Vec::new();
                let mut slice_width_tiles: Vec<u64> = Vec::new();
                let mut slice_height_tiles: Vec<u64> = Vec::new();
                let mut i = 0usize;
                while i < num_slices {
                    let top_left = tile_idx;
                    let tile_x = top_left.rem_euclid(num_tile_columns as i64) as u64;
                    let tile_y = (top_left / num_tile_columns as i64) as u64;
                    let slice = self.pps_slices.get(i);
                    let (width_tiles, height_tiles) = if i + 1 < num_slices {
                        (
                            slice.map_or(0, |s| u64::from(s.pps_slice_width_in_tiles_minus1)) + 1,
                            slice.map_or(0, |s| u64::from(s.pps_slice_height_in_tiles_minus1)) + 1,
                        )
                    } else {
                        (num_tile_columns - tile_x, layout.num_rows() as u64 - tile_y)
                    };
                    slice_top_left.push(top_left as usize);
                    let mut slice_height_in_ctus: Vec<u64> = Vec::new();
                    if width_tiles == 1 && height_tiles == 1 {
                        let row_height = layout.row_height[tile_y as usize];
                        let explicit =
                            slice.map_or(&[][..], |s| &s.pps_exp_slice_height_in_ctus_minus1);
                        if explicit.is_empty() {
                            slice_height_in_ctus.push(row_height);
                        } else {
                            let mut remaining = row_height;
                            for &h in explicit {
                                let h = u64::from(h) + 1;
                                slice_height_in_ctus.push(h);
                                remaining = remaining.saturating_sub(h);
                            }
                            let uniform = explicit.last().map_or(0, |h| u64::from(*h) + 1);
                            if uniform > 0 {
                                while remaining >= uniform {
                                    slice_height_in_ctus.push(uniform);
                                    remaining -= uniform;
                                }
                            }
                            if remaining > 0 {
                                slice_height_in_ctus.push(remaining);
                            }
                        }
                    }
                    let num_slices_in_tile = if width_tiles == 1 && height_tiles == 1 {
                        slice_height_in_ctus.len().max(1) as u64
                    } else {
                        1
                    };
                    if width_tiles == 1 && height_tiles == 1 {
                        let ctb_x0 = out.tile_col_bd[tile_x as usize];
                        let ctb_x1 = out.tile_col_bd[tile_x as usize + 1];
                        let mut ctb_y = out.tile_row_bd[tile_y as usize];
                        for j in 0..num_slices_in_tile as usize {
                            let height_ctus = slice_height_in_ctus.get(j).copied().unwrap_or(0);
                            let list = add_ctbs(
                                pic_width_in_ctbs_y,
                                ctb_x0,
                                ctb_x1,
                                ctb_y,
                                ctb_y + height_ctus,
                            );
                            ctb_y += height_ctus;
                            slices.push(list);
                            slice_width_tiles.push(1);
                            slice_height_tiles.push(1);
                        }
                        i += num_slices_in_tile as usize - 1;
                    } else {
                        let mut list = Vec::new();
                        for j in 0..height_tiles {
                            for k in 0..width_tiles {
                                let x0 = out.tile_col_bd[(tile_x + k) as usize];
                                let x1 = out.tile_col_bd[(tile_x + k) as usize + 1];
                                let y0 = out.tile_row_bd[(tile_y + j) as usize];
                                let y1 = out.tile_row_bd[(tile_y + j) as usize + 1];
                                list.extend(add_ctbs(pic_width_in_ctbs_y, x0, x1, y0, y1));
                            }
                        }
                        slices.push(list);
                        slice_width_tiles.push(width_tiles);
                        slice_height_tiles.push(height_tiles);
                    }
                    if i < num_slices - 1 {
                        if self.pps_tile_idx_delta_present_flag {
                            let delta = slice.map_or(0, |s| s.pps_tile_idx_delta_val);
                            tile_idx += delta;
                        } else {
                            tile_idx += slice_width_tiles[i] as i64;
                            if tile_idx.rem_euclid(num_tile_columns as i64) == 0 {
                                tile_idx +=
                                    (slice_height_tiles[i] as i64 - 1) * num_tile_columns as i64;
                            }
                        }
                    }
                    i += 1;
                }
                out.ctb_in_slice = slices;
                top_left_tiles = slice_top_left;
            }
        } else {
            // Raster-scan slices: built per slice header from its address and
            // tile count.
            if let Some((slice_address, num_tiles_in_slice_minus1)) = raster_slice {
                let start = slice_address as usize;
                let count = num_tiles_in_slice_minus1 as usize + 1;
                let mut list = Vec::new();
                for tile in start..start + count {
                    if tile >= layout.num_tiles_in_pic() {
                        break;
                    }
                    let tile_x = (tile as u64) % num_tile_columns;
                    let tile_y = (tile as u64) / num_tile_columns;
                    let x0 = out.tile_col_bd[tile_x as usize];
                    let x1 = out.tile_col_bd[tile_x as usize + 1];
                    let y0 = out.tile_row_bd[tile_y as usize];
                    let y1 = out.tile_row_bd[tile_y as usize + 1];
                    list.extend(add_ctbs(pic_width_in_ctbs_y, x0, x1, y0, y1));
                }
                out.ctb_in_slice.push(list);
                top_left_tiles.push(start);
            }
        }
        out.slice_top_left_tile_idx = top_left_tiles;
        // NumSlicesInSubpic and SubpicIdxForSlice (equation 23).
        let num_subpics = if sps.sps_subpic_info_present_flag {
            sps.sps_num_subpics_minus1 as usize + 1
        } else {
            1
        };
        out.num_slices_in_subpic = alloc::vec![0; num_subpics];
        out.subpic_idx_for_slice = alloc::vec![0; out.ctb_in_slice.len()];
        for (s_idx, list) in out.ctb_in_slice.iter().enumerate() {
            let Some(&ctb) = list.first() else {
                continue;
            };
            let pos_x = ctb % out.pic_width_in_ctbs_y.max(1);
            let pos_y = ctb / out.pic_width_in_ctbs_y.max(1);
            for i in 0..num_subpics {
                let (lx, w1, ty, h1) = if sps.sps_subpic_info_present_flag {
                    (
                        u64::from(sps.sps_subpic_ctu_top_left_x[i]),
                        u64::from(sps.sps_subpic_width_minus1[i]),
                        u64::from(sps.sps_subpic_ctu_top_left_y[i]),
                        u64::from(sps.sps_subpic_height_minus1[i]),
                    )
                } else {
                    (
                        0,
                        out.pic_width_in_ctbs_y - 1,
                        0,
                        sps.pic_height_in_ctbs_y() - 1,
                    )
                };
                if pos_x >= lx && pos_x < lx + w1 + 1 && pos_y >= ty && pos_y < ty + h1 + 1 {
                    out.subpic_idx_for_slice[s_idx] = i;
                    out.num_slices_in_subpic[i] += 1;
                }
            }
        }
        out
    }
}

fn add_ctbs(
    pic_width_in_ctbs_y: u64,
    start_x: u64,
    stop_x: u64,
    start_y: u64,
    stop_y: u64,
) -> Vec<u64> {
    let mut out = Vec::new();
    for y in start_y..stop_y {
        for x in start_x..stop_x {
            out.push(y * pic_width_in_ctbs_y + x);
        }
    }
    out
}

fn all_ctbs(pic_width_in_ctbs_y: u64, cols: &[u64], rows: &[u64]) -> Vec<u64> {
    let mut out = Vec::new();
    for j in 0..rows.len().saturating_sub(1) {
        for i in 0..cols.len().saturating_sub(1) {
            out.extend(add_ctbs(
                pic_width_in_ctbs_y,
                cols[i],
                cols[i + 1],
                rows[j],
                rows[j + 1],
            ));
        }
    }
    out
}

impl VvcPps {
    /// `pps_pic_width_in_luma_samples`.
    pub fn pps_pic_width_in_luma_samples(&self) -> u32 {
        self.pps_pic_width_in_luma_samples
    }

    /// The same PPS with `pps_pic_width_in_luma_samples` set.
    #[must_use]
    pub fn with_pps_pic_width_in_luma_samples(mut self, width: u32) -> Self {
        self.pps_pic_width_in_luma_samples = width;
        self
    }

    /// `pps_pic_height_in_luma_samples`.
    pub fn pps_pic_height_in_luma_samples(&self) -> u32 {
        self.pps_pic_height_in_luma_samples
    }

    /// The same PPS with `pps_pic_height_in_luma_samples` set.
    #[must_use]
    pub fn with_pps_pic_height_in_luma_samples(mut self, height: u32) -> Self {
        self.pps_pic_height_in_luma_samples = height;
        self
    }

    /// `pps_init_qp_minus26`.
    pub fn pps_init_qp_minus26(&self) -> i64 {
        self.pps_init_qp_minus26
    }

    /// The same PPS with `pps_init_qp_minus26` set.
    #[must_use]
    pub fn with_pps_init_qp_minus26(mut self, qp: i64) -> Self {
        self.pps_init_qp_minus26 = qp;
        self
    }
}
