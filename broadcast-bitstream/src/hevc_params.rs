//! H.265/HEVC parameter-set models: `video_parameter_set_rbsp()` (§7.3.2.1),
//! `seq_parameter_set_rbsp()` (§7.3.2.2.1) with `st_ref_pic_set()` (§7.3.7),
//! `scaling_list_data()` (§7.3.4) and `vui_parameters()` (Annex E.2.1),
//! `pic_parameter_set_rbsp()` (§7.3.2.3.1) with its range extension
//! (§7.3.2.3.2), `profile_tier_level()` (§7.3.3), every syntax element kept,
//! with byte-exact writers.
//!
//! ITU-T H.265 (V11) (01/2026), held at `private/specs/itu_t_h265_hevc.pdf`.

use crate::bitreader::BitReader;
use crate::error::{Error, Result};
use crate::ps_writer::RbspWriter;
use alloc::vec::Vec;
use broadcast_core::error::{BufferTooShort, InvalidValue};

/// High `nuh_layer_id` bit position in the first header byte (§7.3.1.2).
const LAYER_ID_HIGH_SHIFT: u8 = 5;
/// The top `nuh_layer_id` bit in the first header byte (§7.3.1.2).
const LAYER_ID_TOP_BIT: u8 = 0x01;
/// Low `nuh_layer_id` bits in the second header byte (§7.3.1.2).
const LAYER_ID_LOW_MASK: u8 = 0x1F;
/// Shift of the low `nuh_layer_id` bits (§7.3.1.2).
const LAYER_ID_LOW_SHIFT: u8 = 3;
/// `nuh_temporal_id_plus1` mask (§7.3.1.2).
const TEMPORAL_ID_PLUS1_MASK: u8 = 0x07;
/// `sizeId` 3 is the large (32x32) transform scaling size (§7.3.4).
const SCALING_SIZE_ID_LARGE: u8 = 3;
/// The sizeId 3 loop steps by 3 matrix ids (§7.3.4).
const SCALING_MATRIX_STEP_LARGE: u8 = 3;
/// `matrixId < 6` (§7.3.4).
const SCALING_MATRIX_COUNT: u8 = 6;
/// `coefNum = Min(64, 1 << (4 + (sizeId << 1)))` (§7.3.4).
const SCALING_COEF_BITS_BASE: u32 = 4;
/// The `sizeId << 1` step of the coefficient count (§7.3.4).
const SCALING_COEF_SIZE_STEP_SHIFT: u32 = 1;
/// The cap of `coefNum` (§7.3.4).
const SCALING_COEF_MAX: u32 = 64;
/// `aspect_ratio_idc` value of EXTENDED_SAR (§E.2.1).
const EXTENDED_SAR_IDC: u8 = 255;
/// `chroma_format_idc` 3 (4:4:4) (§7.4.3.2.1).
const HEVC_CHROMA_FORMAT_IDC_MAX: u8 = 3;
/// `num_long_term_ref_pics_sps` up to 32 (§7.4.3.2.1).
const NUM_LONG_TERM_REFS_SPS_MAX: u32 = 32;
/// Offset of `log2_max_pic_order_cnt_lsb_minus4` to the POC LSB width (§7.4.3.2.1).
const POC_LSB_MINUS4_OFFSET: u32 = 4;
/// `bit_depth_luma_minus8` / `bit_depth_chroma_minus8` offset to the bit depth.
const BIT_DEPTH_OFFSET: u8 = 8;

// Field widths of the syntax elements, as their descriptors state.
const ASPECT_RATIO_IDC_BITS: usize = 8;
const AU_CPB_REMOVAL_DELAY_LENGTH_MINUS1_BITS: usize = 5;
const BIT_RATE_SCALE_BITS: usize = 4;
const COLOUR_PRIMARIES_BITS: usize = 8;
const CPB_SIZE_DU_SCALE_BITS: usize = 4;
const CPB_SIZE_SCALE_BITS: usize = 4;
const DPB_OUTPUT_DELAY_DU_LENGTH_MINUS1_BITS: usize = 5;
const DPB_OUTPUT_DELAY_LENGTH_MINUS1_BITS: usize = 5;
const DU_CPB_REMOVAL_DELAY_INCREMENT_LENGTH_MINUS1_BITS: usize = 5;
const GENERAL_CONSTRAINT_INDICATOR_FLAGS_BITS: usize = 48;
const GENERAL_LEVEL_IDC_BITS: usize = 8;
const GENERAL_PROFILE_COMPATIBILITY_FLAGS_BITS: usize = 32;
const GENERAL_PROFILE_IDC_BITS: usize = 5;
const GENERAL_PROFILE_SPACE_BITS: usize = 2;
const INITIAL_CPB_REMOVAL_DELAY_LENGTH_MINUS1_BITS: usize = 5;
const MATRIX_COEFFS_BITS: usize = 8;
const NUM_EXTRA_SLICE_HEADER_BITS_BITS: usize = 3;
const PCM_SAMPLE_BIT_DEPTH_CHROMA_MINUS1_BITS: usize = 4;
const PCM_SAMPLE_BIT_DEPTH_LUMA_MINUS1_BITS: usize = 4;
const PPS_EXTENSION_4BITS_BITS: usize = 4;
const RESERVED_SUBLAYER_BITS: usize = 2;
const SAR_HEIGHT_BITS: usize = 16;
const SAR_WIDTH_BITS: usize = 16;
const SPS_EXTENSION_4BITS_BITS: usize = 4;
const SPS_MAX_SUB_LAYERS_MINUS1_BITS: usize = 3;
const SPS_VIDEO_PARAMETER_SET_ID_BITS: usize = 4;
const SUB_LAYER_CONSTRAINT_INDICATOR_FLAGS_BITS: usize = 48;
const SUB_LAYER_LEVEL_IDC_BITS: usize = 8;
const SUB_LAYER_PROFILE_COMPATIBILITY_FLAGS_BITS: usize = 32;
const SUB_LAYER_PROFILE_IDC_BITS: usize = 5;
const SUB_LAYER_PROFILE_SPACE_BITS: usize = 2;
const TICK_DIVISOR_MINUS2_BITS: usize = 8;
const TRANSFER_CHARACTERISTICS_BITS: usize = 8;
const VIDEO_FORMAT_BITS: usize = 3;
const VPS_MAX_LAYERS_MINUS1_BITS: usize = 6;
const VPS_MAX_LAYER_ID_BITS: usize = 6;
const VPS_MAX_SUB_LAYERS_MINUS1_BITS: usize = 3;
const VPS_NUM_UNITS_IN_TICK_BITS: usize = 32;
const VPS_RESERVED_0XFFFF_16BITS_BITS: usize = 16;
const VPS_TIME_SCALE_BITS: usize = 32;
const VPS_VIDEO_PARAMETER_SET_ID_BITS: usize = 4;
const VUI_NUM_UNITS_IN_TICK_BITS: usize = 32;
const VUI_TIME_SCALE_BITS: usize = 32;

/// Byte width of an H.265 NAL header (§7.3.1.2).
const NAL_HEADER_LEN: usize = 2;
/// `nal_unit_type` shift in the first header byte (§7.3.1.2).
const NAL_TYPE_SHIFT: u8 = 1;
/// `nal_unit_type` mask after the shift (§7.3.1.2).
const NAL_TYPE_MASK: u8 = 0x3F;
/// `VPS_NUT` (Table 7-1).
const VPS_NUT: u8 = 32;
/// `SPS_NUT` (Table 7-1).
const SPS_NUT: u8 = 33;
/// `PPS_NUT` (Table 7-1).
const PPS_NUT: u8 = 34;

fn check_nal(nal: &[u8], want: u8, what: &'static str) -> Result<()> {
    if nal.len() < NAL_HEADER_LEN {
        return Err(Error::BufferTooShort(BufferTooShort::new(
            NAL_HEADER_LEN,
            nal.len(),
            what,
        )));
    }
    let t = (nal[0] >> NAL_TYPE_SHIFT) & NAL_TYPE_MASK;
    if t != want {
        return Err(Error::InvalidValue(InvalidValue::new(
            "nal_unit_type",
            u64::from(t),
            "unexpected NAL unit type (H.265 Table 7-1)",
        )));
    }
    Ok(())
}

/// The two-byte NAL unit header (§7.3.1.2): `forbidden_zero_bit` 0,
/// `nal_unit_type` (6 bits), `nuh_layer_id` (6 bits), `nuh_temporal_id_plus1`
/// (3 bits).
fn nal_header(nal_type: u8, layer_id: u8, temporal_id_plus1: u8) -> [u8; NAL_HEADER_LEN] {
    [
        ((nal_type & NAL_TYPE_MASK) << NAL_TYPE_SHIFT)
            | ((layer_id >> LAYER_ID_HIGH_SHIFT) & LAYER_ID_TOP_BIT),
        ((layer_id & LAYER_ID_LOW_MASK) << LAYER_ID_LOW_SHIFT)
            | (temporal_id_plus1 & TEMPORAL_ID_PLUS1_MASK),
    ]
}

/// `profile_tier_level( profilePresentFlag, maxNumSubLayersMinus1 )` (§7.3.3):
/// the general profile fields, the 48-bit `general_constraints_indicator_flags`
/// (the conditional constraint blocks are always the same length, 48 bits), the
/// general level, the per-sub-layer presence flags and the sub-layer fields.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct HevcProfileTierLevel {
    pub(crate) general_profile_space: u8,
    pub(crate) general_tier_flag: bool,
    pub(crate) general_profile_idc: u8,
    pub(crate) general_profile_compatibility_flags: u32,
    pub(crate) general_constraint_indicator_flags: u64,
    pub(crate) general_level_idc: u8,
    pub(crate) sub_layer_profile_present_flag: Vec<bool>,
    pub(crate) sub_layer_level_present_flag: Vec<bool>,
    pub(crate) sub_layer_profile_space: Vec<u8>,
    pub(crate) sub_layer_tier_flag: Vec<bool>,
    pub(crate) sub_layer_profile_idc: Vec<u8>,
    pub(crate) sub_layer_profile_compatibility_flags: Vec<u32>,
    pub(crate) sub_layer_constraint_indicator_flags: Vec<u64>,
    pub(crate) sub_layer_level_idc: Vec<Option<u8>>,
}

impl HevcProfileTierLevel {
    pub(crate) fn parse_reader(
        r: &mut BitReader,
        profile_present_flag: bool,
        max_sub_layers_minus1: u8,
    ) -> Result<Self> {
        let mut out = Self::default();
        if profile_present_flag {
            out.general_profile_space =
                r.read_bits(GENERAL_PROFILE_SPACE_BITS, "general_profile_space")? as u8;
            out.general_tier_flag = r.read_flag("general_tier_flag")?;
            out.general_profile_idc =
                r.read_bits(GENERAL_PROFILE_IDC_BITS, "general_profile_idc")? as u8;
        }
        out.general_profile_compatibility_flags = r.read_bits(
            GENERAL_PROFILE_COMPATIBILITY_FLAGS_BITS,
            "general_profile_compatibility_flags",
        )? as u32;
        out.general_constraint_indicator_flags = r.read_bits(
            GENERAL_CONSTRAINT_INDICATOR_FLAGS_BITS,
            "general_constraint_indicator_flags",
        )?;
        out.general_level_idc = r.read_bits(GENERAL_LEVEL_IDC_BITS, "general_level_idc")? as u8;
        for _ in 0..max_sub_layers_minus1 {
            out.sub_layer_profile_present_flag
                .push(r.read_flag("sub_layer_profile_present_flag")?);
            out.sub_layer_level_present_flag
                .push(r.read_flag("sub_layer_level_present_flag")?);
        }
        if max_sub_layers_minus1 > 0 {
            for _ in max_sub_layers_minus1..8 {
                let _ = r.read_bits(RESERVED_SUBLAYER_BITS, "reserved_zero_2bits")?;
            }
        }
        for i in 0..usize::from(max_sub_layers_minus1) {
            if out.sub_layer_profile_present_flag[i] {
                out.sub_layer_profile_space.push(
                    r.read_bits(SUB_LAYER_PROFILE_SPACE_BITS, "sub_layer_profile_space")? as u8,
                );
                out.sub_layer_tier_flag
                    .push(r.read_flag("sub_layer_tier_flag")?);
                out.sub_layer_profile_idc
                    .push(r.read_bits(SUB_LAYER_PROFILE_IDC_BITS, "sub_layer_profile_idc")? as u8);
                out.sub_layer_profile_compatibility_flags.push(r.read_bits(
                    SUB_LAYER_PROFILE_COMPATIBILITY_FLAGS_BITS,
                    "sub_layer_profile_compatibility_flags",
                )? as u32);
                out.sub_layer_constraint_indicator_flags.push(r.read_bits(
                    SUB_LAYER_CONSTRAINT_INDICATOR_FLAGS_BITS,
                    "sub_layer_constraint_indicator_flags",
                )?);
            }
            if out.sub_layer_level_present_flag[i] {
                out.sub_layer_level_idc.push(Some(
                    r.read_bits(SUB_LAYER_LEVEL_IDC_BITS, "sub_layer_level_idc")? as u8,
                ));
            } else {
                out.sub_layer_level_idc.push(None);
            }
        }
        Ok(out)
    }

    pub(crate) fn write(
        &self,
        w: &mut RbspWriter,
        profile_present_flag: bool,
        max_sub_layers_minus1: u8,
    ) -> Result<()> {
        if profile_present_flag {
            w.bits(
                u64::from(self.general_profile_space),
                GENERAL_PROFILE_SPACE_BITS as u32,
                "general_profile_space",
            )?;
            w.flag(self.general_tier_flag, "general_tier_flag")?;
            w.bits(
                u64::from(self.general_profile_idc),
                GENERAL_PROFILE_IDC_BITS as u32,
                "general_profile_idc",
            )?;
        }
        w.bits(
            u64::from(self.general_profile_compatibility_flags),
            GENERAL_PROFILE_COMPATIBILITY_FLAGS_BITS as u32,
            "general_profile_compatibility_flags",
        )?;
        w.bits(
            self.general_constraint_indicator_flags,
            GENERAL_CONSTRAINT_INDICATOR_FLAGS_BITS as u32,
            "general_constraint_indicator_flags",
        )?;
        w.bits(
            u64::from(self.general_level_idc),
            GENERAL_LEVEL_IDC_BITS as u32,
            "general_level_idc",
        )?;
        if self.sub_layer_profile_present_flag.len() != usize::from(max_sub_layers_minus1)
            || self.sub_layer_level_present_flag.len() != usize::from(max_sub_layers_minus1)
        {
            return Err(Error::InvalidValue(InvalidValue::new(
                "sub_layer_profile_present_flag",
                self.sub_layer_profile_present_flag.len() as u64,
                "one flag per sub-layer below the highest",
            )));
        }
        for i in 0..usize::from(max_sub_layers_minus1) {
            w.flag(
                self.sub_layer_profile_present_flag[i],
                "sub_layer_profile_present_flag",
            )?;
            w.flag(
                self.sub_layer_level_present_flag[i],
                "sub_layer_level_present_flag",
            )?;
        }
        if max_sub_layers_minus1 > 0 {
            for _ in max_sub_layers_minus1..8 {
                w.bits(0, RESERVED_SUBLAYER_BITS as u32, "reserved_zero_2bits")?;
            }
        }
        let mut prof = 0usize;
        for i in 0..usize::from(max_sub_layers_minus1) {
            if self.sub_layer_profile_present_flag[i] {
                w.bits(
                    u64::from(self.sub_layer_profile_space[prof]),
                    SUB_LAYER_PROFILE_SPACE_BITS as u32,
                    "sub_layer_profile_space",
                )?;
                w.flag(self.sub_layer_tier_flag[prof], "sub_layer_tier_flag")?;
                w.bits(
                    u64::from(self.sub_layer_profile_idc[prof]),
                    SUB_LAYER_PROFILE_IDC_BITS as u32,
                    "sub_layer_profile_idc",
                )?;
                w.bits(
                    u64::from(self.sub_layer_profile_compatibility_flags[prof]),
                    SUB_LAYER_PROFILE_COMPATIBILITY_FLAGS_BITS as u32,
                    "sub_layer_profile_compatibility_flags",
                )?;
                w.bits(
                    self.sub_layer_constraint_indicator_flags[prof],
                    SUB_LAYER_CONSTRAINT_INDICATOR_FLAGS_BITS as u32,
                    "sub_layer_constraint_indicator_flags",
                )?;
                prof += 1;
            }
            if let Some(level) = self.sub_layer_level_idc.get(i).copied().flatten() {
                w.bits(
                    u64::from(level),
                    SUB_LAYER_LEVEL_IDC_BITS as u32,
                    "sub_layer_level_idc",
                )?;
            } else if self.sub_layer_level_present_flag[i] {
                return Err(Error::InvalidValue(InvalidValue::new(
                    "sub_layer_level_idc",
                    i as u64,
                    "a present sub-layer level needs its value",
                )));
            }
        }
        Ok(())
    }
}

/// One `st_ref_pic_set( stRpsIdx )` (§7.3.7) as written in the SPS.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct HevcStRps {
    pub(crate) inter_ref_pic_set_prediction_flag: bool,
    pub(crate) delta_idx_minus1: u32,
    pub(crate) delta_rps_sign: bool,
    pub(crate) abs_delta_rps_minus1: u32,
    pub(crate) used_by_curr_pic_flag: Vec<bool>,
    pub(crate) use_delta_flag: Vec<bool>,
    pub(crate) num_negative_pics: u32,
    pub(crate) num_positive_pics: u32,
    pub(crate) delta_poc_s0_minus1: Vec<u32>,
    pub(crate) used_by_curr_pic_s0_flag: Vec<bool>,
    pub(crate) delta_poc_s1_minus1: Vec<u32>,
    pub(crate) used_by_curr_pic_s1_flag: Vec<bool>,
}

/// One matrix of `scaling_list_data()` (§7.3.4).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct HevcScalingList {
    /// Set for a `sizeId` and `matrixId` pair that exists (the sizeId 3 loop
    /// steps by 3: matrixId 0 and 3 only).
    pub(crate) pred_mode_flag: bool,
    pub(crate) pred_matrix_id_delta: u32,
    pub(crate) dc_coef_minus8: Option<i64>,
    pub(crate) delta_coef: Vec<i64>,
}

/// `scaling_list_data()` is fixed in shape: 4 sizes x 6 matrices (the sizeId 3
/// loop takes matrixId 0 and 3 only). The model keeps all 24 matrix slots in
/// syntax order.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct HevcScalingListData {
    pub(crate) lists: Vec<HevcScalingList>,
}

/// The `(sizeId, matrixId)` pairs of `scaling_list_data()` in syntax order.
fn scaling_list_order() -> Vec<(u8, u8)> {
    let mut order = Vec::new();
    for size_id in 0..4u8 {
        let step = if size_id == SCALING_SIZE_ID_LARGE {
            SCALING_MATRIX_STEP_LARGE
        } else {
            1
        };
        let mut matrix_id = 0u8;
        while matrix_id < SCALING_MATRIX_COUNT {
            order.push((size_id, matrix_id));
            matrix_id += step;
        }
    }
    order
}

fn scaling_list_coef_num(size_id: u8) -> usize {
    let n = 1u32 << (SCALING_COEF_BITS_BASE + (u32::from(size_id) << SCALING_COEF_SIZE_STEP_SHIFT));
    n.min(SCALING_COEF_MAX) as usize
}

impl HevcScalingListData {
    pub(crate) fn parse_reader(r: &mut BitReader) -> Result<Self> {
        let mut lists = Vec::new();
        for (size_id, _) in scaling_list_order() {
            let mut list = HevcScalingList {
                pred_mode_flag: r.read_flag("scaling_list_pred_mode_flag")?,
                ..HevcScalingList::default()
            };
            if !list.pred_mode_flag {
                list.pred_matrix_id_delta = read_ue_u32(r, "scaling_list_pred_matrix_id_delta")?;
            } else {
                if size_id > 1 {
                    list.dc_coef_minus8 = Some(r.read_se("scaling_list_dc_coef_minus8")?);
                }
                for _ in 0..scaling_list_coef_num(size_id) {
                    list.delta_coef.push(r.read_se("scaling_list_delta_coef")?);
                }
            }
            lists.push(list);
        }
        Ok(Self { lists })
    }

    pub(crate) fn write(&self, w: &mut RbspWriter) -> Result<()> {
        let order = scaling_list_order();
        if self.lists.len() != order.len() {
            return Err(Error::InvalidValue(InvalidValue::new(
                "scaling_list_data",
                self.lists.len() as u64,
                "one list per (sizeId, matrixId) pair",
            )));
        }
        for (&(size_id, _), list) in order.iter().zip(&self.lists) {
            w.flag(list.pred_mode_flag, "scaling_list_pred_mode_flag")?;
            if !list.pred_mode_flag {
                w.ue(
                    u64::from(list.pred_matrix_id_delta),
                    "scaling_list_pred_matrix_id_delta",
                )?;
            } else {
                if size_id > 1 {
                    let dc = list
                        .dc_coef_minus8
                        .ok_or(Error::InvalidValue(InvalidValue::new(
                            "scaling_list_dc_coef_minus8",
                            0,
                            "a sizeId > 1 matrix carries a DC coefficient",
                        )))?;
                    w.se(dc, "scaling_list_dc_coef_minus8")?;
                }
                let count = scaling_list_coef_num(size_id);
                if list.delta_coef.len() != count {
                    return Err(Error::InvalidValue(InvalidValue::new(
                        "scaling_list_delta_coef",
                        list.delta_coef.len() as u64,
                        "one coefficient per matrix entry",
                    )));
                }
                for &d in &list.delta_coef {
                    w.se(d, "scaling_list_delta_coef")?;
                }
            }
        }
        Ok(())
    }
}

impl HevcStRps {
    /// [`parse_reader`](Self::parse_reader) with the inter flag already read.
    fn parse_body(
        r: &mut BitReader,
        inter_prediction: bool,
        delta_idx_minus1: u32,
        reference_num_delta_pocs: usize,
    ) -> Result<Self> {
        let mut out = Self {
            inter_ref_pic_set_prediction_flag: inter_prediction,
            delta_idx_minus1,
            ..Self::default()
        };
        if inter_prediction {
            out.delta_rps_sign = r.read_flag("delta_rps_sign")?;
            out.abs_delta_rps_minus1 = read_ue_u32(r, "abs_delta_rps_minus1")?;
            for _ in 0..=reference_num_delta_pocs {
                let used = r.read_flag("used_by_curr_pic_flag")?;
                out.used_by_curr_pic_flag.push(used);
                if !used {
                    out.use_delta_flag.push(r.read_flag("use_delta_flag")?);
                } else {
                    out.use_delta_flag.push(true);
                }
            }
        } else {
            out.num_negative_pics = read_ue_u32(r, "num_negative_pics")?;
            out.num_positive_pics = read_ue_u32(r, "num_positive_pics")?;
            for _ in 0..out.num_negative_pics {
                out.delta_poc_s0_minus1
                    .push(read_ue_u32(r, "delta_poc_s0_minus1")?);
                out.used_by_curr_pic_s0_flag
                    .push(r.read_flag("used_by_curr_pic_s0_flag")?);
            }
            for _ in 0..out.num_positive_pics {
                out.delta_poc_s1_minus1
                    .push(read_ue_u32(r, "delta_poc_s1_minus1")?);
                out.used_by_curr_pic_s1_flag
                    .push(r.read_flag("used_by_curr_pic_s1_flag")?);
            }
        }
        Ok(out)
    }

    /// Parse `st_ref_pic_set( st_rps_idx )` with the derived
    /// `NumDeltaPocs[RefRpsIdx]` of the reference set the caller found.
    pub(crate) fn parse_reader(
        r: &mut BitReader,
        st_rps_idx: usize,
        num_sets: usize,
        reference_num_delta_pocs: usize,
    ) -> Result<Self> {
        let inter = if st_rps_idx != 0 {
            r.read_flag("inter_ref_pic_set_prediction_flag")?
        } else {
            false
        };
        let delta_idx = if inter && st_rps_idx == num_sets {
            read_ue_u32(r, "delta_idx_minus1")?
        } else {
            0
        };
        let _ = (st_rps_idx, num_sets);
        Self::parse_body(r, inter, delta_idx, reference_num_delta_pocs)
    }

    pub(crate) fn write(
        &self,
        w: &mut RbspWriter,
        st_rps_idx: usize,
        num_sets: usize,
    ) -> Result<()> {
        if st_rps_idx != 0 {
            w.flag(
                self.inter_ref_pic_set_prediction_flag,
                "inter_ref_pic_set_prediction_flag",
            )?;
        }
        if self.inter_ref_pic_set_prediction_flag {
            if st_rps_idx == num_sets {
                w.ue(u64::from(self.delta_idx_minus1), "delta_idx_minus1")?;
            }
            w.flag(self.delta_rps_sign, "delta_rps_sign")?;
            w.ue(u64::from(self.abs_delta_rps_minus1), "abs_delta_rps_minus1")?;
            for (i, &used) in self.used_by_curr_pic_flag.iter().enumerate() {
                w.flag(used, "used_by_curr_pic_flag")?;
                if !used {
                    let delta = self.use_delta_flag.get(i).copied().unwrap_or(true);
                    w.flag(delta, "use_delta_flag")?;
                }
            }
        } else {
            w.ue(u64::from(self.num_negative_pics), "num_negative_pics")?;
            w.ue(u64::from(self.num_positive_pics), "num_positive_pics")?;
            if self.delta_poc_s0_minus1.len() != self.num_negative_pics as usize
                || self.used_by_curr_pic_s0_flag.len() != self.num_negative_pics as usize
                || self.delta_poc_s1_minus1.len() != self.num_positive_pics as usize
                || self.used_by_curr_pic_s1_flag.len() != self.num_positive_pics as usize
            {
                return Err(Error::InvalidValue(InvalidValue::new(
                    "st_ref_pic_set",
                    u64::from(self.num_negative_pics),
                    "one entry per negative and positive picture",
                )));
            }
            for i in 0..self.num_negative_pics as usize {
                w.ue(
                    u64::from(self.delta_poc_s0_minus1[i]),
                    "delta_poc_s0_minus1",
                )?;
                w.flag(self.used_by_curr_pic_s0_flag[i], "used_by_curr_pic_s0_flag")?;
            }
            for i in 0..self.num_positive_pics as usize {
                w.ue(
                    u64::from(self.delta_poc_s1_minus1[i]),
                    "delta_poc_s1_minus1",
                )?;
                w.flag(self.used_by_curr_pic_s1_flag[i], "used_by_curr_pic_s1_flag")?;
            }
        }
        Ok(())
    }
}

/// `vui_parameters()` (Annex E.2.1) of an H.265 SPS, every field, with the
/// SPS `sps_max_sub_layers_minus1` needed for `hrd_parameters()`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct HevcVui {
    pub(crate) aspect_ratio_info_present_flag: bool,
    pub(crate) aspect_ratio_idc: u8,
    pub(crate) sar_width: u16,
    pub(crate) sar_height: u16,
    pub(crate) overscan_info_present_flag: bool,
    pub(crate) overscan_appropriate_flag: bool,
    pub(crate) video_signal_type_present_flag: bool,
    pub(crate) video_format: u8,
    pub(crate) video_full_range_flag: bool,
    pub(crate) colour_description_present_flag: bool,
    pub(crate) colour_primaries: u8,
    pub(crate) transfer_characteristics: u8,
    pub(crate) matrix_coeffs: u8,
    pub(crate) chroma_loc_info_present_flag: bool,
    pub(crate) chroma_sample_loc_type_top_field: u32,
    pub(crate) chroma_sample_loc_type_bottom_field: u32,
    pub(crate) neutral_chroma_indication_flag: bool,
    pub(crate) field_seq_flag: bool,
    pub(crate) frame_field_info_present_flag: bool,
    pub(crate) default_display_window_flag: bool,
    pub(crate) def_disp_win_left_offset: u32,
    pub(crate) def_disp_win_right_offset: u32,
    pub(crate) def_disp_win_top_offset: u32,
    pub(crate) def_disp_win_bottom_offset: u32,
    pub(crate) vui_timing_info_present_flag: bool,
    pub(crate) vui_num_units_in_tick: u32,
    pub(crate) vui_time_scale: u32,
    pub(crate) vui_poc_proportional_to_timing_flag: bool,
    pub(crate) vui_num_ticks_poc_diff_one_minus1: u32,
    pub(crate) vui_hrd_parameters: Option<HevcHrd>,
    pub(crate) bitstream_restriction_flag: bool,
    pub(crate) tiles_fixed_structure_flag: bool,
    pub(crate) motion_vectors_over_pic_boundaries_flag: bool,
    pub(crate) restricted_ref_pic_lists_flag: bool,
    pub(crate) min_spatial_segmentation_idc: u32,
    pub(crate) max_bytes_per_pic_denom: u32,
    pub(crate) max_bits_per_min_cu_denom: u32,
    pub(crate) log2_max_mv_length_horizontal: u32,
    pub(crate) log2_max_mv_length_vertical: u32,
}

/// `hrd_parameters( commonInfPresentFlag, maxNumSubLayersMinus1 )` (Annex E.2.2).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct HevcHrd {
    pub(crate) common_inf_present_flag: bool,
    pub(crate) nal_hrd_parameters_present_flag: bool,
    pub(crate) vcl_hrd_parameters_present_flag: bool,
    pub(crate) sub_pic_hrd_params_present_flag: bool,
    pub(crate) tick_divisor_minus2: u8,
    pub(crate) du_cpb_removal_delay_increment_length_minus1: u8,
    pub(crate) sub_pic_cpb_params_in_pic_timing_sei_flag: bool,
    pub(crate) dpb_output_delay_du_length_minus1: u8,
    pub(crate) bit_rate_scale: u8,
    pub(crate) cpb_size_scale: u8,
    pub(crate) cpb_size_du_scale: u8,
    pub(crate) initial_cpb_removal_delay_length_minus1: u8,
    pub(crate) au_cpb_removal_delay_length_minus1: u8,
    pub(crate) dpb_output_delay_length_minus1: u8,
    pub(crate) sub_layers: Vec<HevcHrdSubLayer>,
}

/// One `i` of the `hrd_parameters()` sub-layer loop with its
/// `sub_layer_hrd_parameters( i )` lists.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct HevcHrdSubLayer {
    pub(crate) fixed_pic_rate_general_flag: bool,
    pub(crate) fixed_pic_rate_within_cvs_flag: bool,
    pub(crate) elemental_duration_in_tc_minus1: u32,
    pub(crate) low_delay_hrd_flag: bool,
    pub(crate) cpb_cnt_minus1: u32,
    pub(crate) nal: Vec<HevcHrdCpb>,
    pub(crate) vcl: Vec<HevcHrdCpb>,
}

/// One `i` of `sub_layer_hrd_parameters( subLayerId )` (E.2.3).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct HevcHrdCpb {
    pub(crate) bit_rate_value_minus1: u32,
    pub(crate) cpb_size_value_minus1: u32,
    pub(crate) cpb_size_du_value_minus1: u32,
    pub(crate) bit_rate_du_value_minus1: u32,
    pub(crate) cbr_flag: bool,
}

fn read_ue_u32(r: &mut BitReader, what: &'static str) -> Result<u32> {
    let value = r.read_ue(what)?;
    u32::try_from(value)
        .map_err(|_| Error::InvalidValue(InvalidValue::new(what, value, "out of the 32-bit range")))
}

impl HevcVui {
    pub(crate) fn parse_reader(r: &mut BitReader, max_sub_layers_minus1: u8) -> Result<Self> {
        let mut out = Self {
            aspect_ratio_info_present_flag: r.read_flag("aspect_ratio_info_present_flag")?,
            ..Self::default()
        };
        if out.aspect_ratio_info_present_flag {
            out.aspect_ratio_idc = r.read_bits(ASPECT_RATIO_IDC_BITS, "aspect_ratio_idc")? as u8;
            if out.aspect_ratio_idc == EXTENDED_SAR_IDC {
                out.sar_width = r.read_bits(SAR_WIDTH_BITS, "sar_width")? as u16;
                out.sar_height = r.read_bits(SAR_HEIGHT_BITS, "sar_height")? as u16;
            }
        }
        out.overscan_info_present_flag = r.read_flag("overscan_info_present_flag")?;
        if out.overscan_info_present_flag {
            out.overscan_appropriate_flag = r.read_flag("overscan_appropriate_flag")?;
        }
        out.video_signal_type_present_flag = r.read_flag("video_signal_type_present_flag")?;
        if out.video_signal_type_present_flag {
            out.video_format = r.read_bits(VIDEO_FORMAT_BITS, "video_format")? as u8;
            out.video_full_range_flag = r.read_flag("video_full_range_flag")?;
            out.colour_description_present_flag = r.read_flag("colour_description_present_flag")?;
            if out.colour_description_present_flag {
                out.colour_primaries =
                    r.read_bits(COLOUR_PRIMARIES_BITS, "colour_primaries")? as u8;
                out.transfer_characteristics =
                    r.read_bits(TRANSFER_CHARACTERISTICS_BITS, "transfer_characteristics")? as u8;
                out.matrix_coeffs = r.read_bits(MATRIX_COEFFS_BITS, "matrix_coeffs")? as u8;
            }
        }
        out.chroma_loc_info_present_flag = r.read_flag("chroma_loc_info_present_flag")?;
        if out.chroma_loc_info_present_flag {
            out.chroma_sample_loc_type_top_field =
                read_ue_u32(r, "chroma_sample_loc_type_top_field")?;
            out.chroma_sample_loc_type_bottom_field =
                read_ue_u32(r, "chroma_sample_loc_type_bottom_field")?;
        }
        out.neutral_chroma_indication_flag = r.read_flag("neutral_chroma_indication_flag")?;
        out.field_seq_flag = r.read_flag("field_seq_flag")?;
        out.frame_field_info_present_flag = r.read_flag("frame_field_info_present_flag")?;
        out.default_display_window_flag = r.read_flag("default_display_window_flag")?;
        if out.default_display_window_flag {
            out.def_disp_win_left_offset = read_ue_u32(r, "def_disp_win_left_offset")?;
            out.def_disp_win_right_offset = read_ue_u32(r, "def_disp_win_right_offset")?;
            out.def_disp_win_top_offset = read_ue_u32(r, "def_disp_win_top_offset")?;
            out.def_disp_win_bottom_offset = read_ue_u32(r, "def_disp_win_bottom_offset")?;
        }
        out.vui_timing_info_present_flag = r.read_flag("vui_timing_info_present_flag")?;
        if out.vui_timing_info_present_flag {
            out.vui_num_units_in_tick =
                r.read_bits(VUI_NUM_UNITS_IN_TICK_BITS, "vui_num_units_in_tick")? as u32;
            out.vui_time_scale = r.read_bits(VUI_TIME_SCALE_BITS, "vui_time_scale")? as u32;
            out.vui_poc_proportional_to_timing_flag =
                r.read_flag("vui_poc_proportional_to_timing_flag")?;
            if out.vui_poc_proportional_to_timing_flag {
                out.vui_num_ticks_poc_diff_one_minus1 =
                    read_ue_u32(r, "vui_num_ticks_poc_diff_one_minus1")?;
            }
            if r.read_flag("vui_hrd_parameters_present_flag")? {
                out.vui_hrd_parameters =
                    Some(HevcHrd::parse_reader(&mut *r, max_sub_layers_minus1)?);
            }
        }
        out.bitstream_restriction_flag = r.read_flag("bitstream_restriction_flag")?;
        if out.bitstream_restriction_flag {
            out.tiles_fixed_structure_flag = r.read_flag("tiles_fixed_structure_flag")?;
            out.motion_vectors_over_pic_boundaries_flag =
                r.read_flag("motion_vectors_over_pic_boundaries_flag")?;
            out.restricted_ref_pic_lists_flag = r.read_flag("restricted_ref_pic_lists_flag")?;
            out.min_spatial_segmentation_idc = read_ue_u32(r, "min_spatial_segmentation_idc")?;
            out.max_bytes_per_pic_denom = read_ue_u32(r, "max_bytes_per_pic_denom")?;
            out.max_bits_per_min_cu_denom = read_ue_u32(r, "max_bits_per_min_cu_denom")?;
            out.log2_max_mv_length_horizontal = read_ue_u32(r, "log2_max_mv_length_horizontal")?;
            out.log2_max_mv_length_vertical = read_ue_u32(r, "log2_max_mv_length_vertical")?;
        }
        Ok(out)
    }

    pub(crate) fn write(&self, w: &mut RbspWriter, max_sub_layers_minus1: u8) -> Result<()> {
        w.flag(
            self.aspect_ratio_info_present_flag,
            "aspect_ratio_info_present_flag",
        )?;
        if self.aspect_ratio_info_present_flag {
            w.byte(self.aspect_ratio_idc, "aspect_ratio_idc")?;
            if self.aspect_ratio_idc == EXTENDED_SAR_IDC {
                w.bits(
                    u64::from(self.sar_width),
                    SAR_WIDTH_BITS as u32,
                    "sar_width",
                )?;
                w.bits(
                    u64::from(self.sar_height),
                    SAR_HEIGHT_BITS as u32,
                    "sar_height",
                )?;
            }
        }
        w.flag(
            self.overscan_info_present_flag,
            "overscan_info_present_flag",
        )?;
        if self.overscan_info_present_flag {
            w.flag(self.overscan_appropriate_flag, "overscan_appropriate_flag")?;
        }
        w.flag(
            self.video_signal_type_present_flag,
            "video_signal_type_present_flag",
        )?;
        if self.video_signal_type_present_flag {
            w.bits(
                u64::from(self.video_format),
                VIDEO_FORMAT_BITS as u32,
                "video_format",
            )?;
            w.flag(self.video_full_range_flag, "video_full_range_flag")?;
            w.flag(
                self.colour_description_present_flag,
                "colour_description_present_flag",
            )?;
            if self.colour_description_present_flag {
                w.byte(self.colour_primaries, "colour_primaries")?;
                w.byte(self.transfer_characteristics, "transfer_characteristics")?;
                w.byte(self.matrix_coeffs, "matrix_coeffs")?;
            }
        }
        w.flag(
            self.chroma_loc_info_present_flag,
            "chroma_loc_info_present_flag",
        )?;
        if self.chroma_loc_info_present_flag {
            w.ue(
                u64::from(self.chroma_sample_loc_type_top_field),
                "chroma_sample_loc_type_top_field",
            )?;
            w.ue(
                u64::from(self.chroma_sample_loc_type_bottom_field),
                "chroma_sample_loc_type_bottom_field",
            )?;
        }
        w.flag(
            self.neutral_chroma_indication_flag,
            "neutral_chroma_indication_flag",
        )?;
        w.flag(self.field_seq_flag, "field_seq_flag")?;
        w.flag(
            self.frame_field_info_present_flag,
            "frame_field_info_present_flag",
        )?;
        w.flag(
            self.default_display_window_flag,
            "default_display_window_flag",
        )?;
        if self.default_display_window_flag {
            w.ue(
                u64::from(self.def_disp_win_left_offset),
                "def_disp_win_left_offset",
            )?;
            w.ue(
                u64::from(self.def_disp_win_right_offset),
                "def_disp_win_right_offset",
            )?;
            w.ue(
                u64::from(self.def_disp_win_top_offset),
                "def_disp_win_top_offset",
            )?;
            w.ue(
                u64::from(self.def_disp_win_bottom_offset),
                "def_disp_win_bottom_offset",
            )?;
        }
        w.flag(
            self.vui_timing_info_present_flag,
            "vui_timing_info_present_flag",
        )?;
        if self.vui_timing_info_present_flag {
            w.bits(
                u64::from(self.vui_num_units_in_tick),
                VUI_NUM_UNITS_IN_TICK_BITS as u32,
                "vui_num_units_in_tick",
            )?;
            w.bits(
                u64::from(self.vui_time_scale),
                VUI_TIME_SCALE_BITS as u32,
                "vui_time_scale",
            )?;
            w.flag(
                self.vui_poc_proportional_to_timing_flag,
                "vui_poc_proportional_to_timing_flag",
            )?;
            if self.vui_poc_proportional_to_timing_flag {
                w.ue(
                    u64::from(self.vui_num_ticks_poc_diff_one_minus1),
                    "vui_num_ticks_poc_diff_one_minus1",
                )?;
            }
            w.flag(
                self.vui_hrd_parameters.is_some(),
                "vui_hrd_parameters_present_flag",
            )?;
            if let Some(hrd) = &self.vui_hrd_parameters {
                hrd.write(w, max_sub_layers_minus1)?;
            }
        }
        w.flag(
            self.bitstream_restriction_flag,
            "bitstream_restriction_flag",
        )?;
        if self.bitstream_restriction_flag {
            w.flag(
                self.tiles_fixed_structure_flag,
                "tiles_fixed_structure_flag",
            )?;
            w.flag(
                self.motion_vectors_over_pic_boundaries_flag,
                "motion_vectors_over_pic_boundaries_flag",
            )?;
            w.flag(
                self.restricted_ref_pic_lists_flag,
                "restricted_ref_pic_lists_flag",
            )?;
            w.ue(
                u64::from(self.min_spatial_segmentation_idc),
                "min_spatial_segmentation_idc",
            )?;
            w.ue(
                u64::from(self.max_bytes_per_pic_denom),
                "max_bytes_per_pic_denom",
            )?;
            w.ue(
                u64::from(self.max_bits_per_min_cu_denom),
                "max_bits_per_min_cu_denom",
            )?;
            w.ue(
                u64::from(self.log2_max_mv_length_horizontal),
                "log2_max_mv_length_horizontal",
            )?;
            w.ue(
                u64::from(self.log2_max_mv_length_vertical),
                "log2_max_mv_length_vertical",
            )?;
        }
        Ok(())
    }
}

impl HevcHrd {
    pub(crate) fn parse_reader(r: &mut BitReader, max_sub_layers_minus1: u8) -> Result<Self> {
        // `vui_hrd_parameters_present_flag` calls hrd_parameters(1, ...): the
        // common fields are present.
        let mut out = Self {
            common_inf_present_flag: true,
            ..Self::default()
        };
        out.nal_hrd_parameters_present_flag = r.read_flag("nal_hrd_parameters_present_flag")?;
        out.vcl_hrd_parameters_present_flag = r.read_flag("vcl_hrd_parameters_present_flag")?;
        if out.nal_hrd_parameters_present_flag || out.vcl_hrd_parameters_present_flag {
            out.sub_pic_hrd_params_present_flag = r.read_flag("sub_pic_hrd_params_present_flag")?;
            if out.sub_pic_hrd_params_present_flag {
                out.tick_divisor_minus2 =
                    r.read_bits(TICK_DIVISOR_MINUS2_BITS, "tick_divisor_minus2")? as u8;
                out.du_cpb_removal_delay_increment_length_minus1 = r.read_bits(
                    DU_CPB_REMOVAL_DELAY_INCREMENT_LENGTH_MINUS1_BITS,
                    "du_cpb_removal_delay_increment_length_minus1",
                )? as u8;
                out.sub_pic_cpb_params_in_pic_timing_sei_flag =
                    r.read_flag("sub_pic_cpb_params_in_pic_timing_sei_flag")?;
                out.dpb_output_delay_du_length_minus1 = r.read_bits(
                    DPB_OUTPUT_DELAY_DU_LENGTH_MINUS1_BITS,
                    "dpb_output_delay_du_length_minus1",
                )? as u8;
            }
            out.bit_rate_scale = r.read_bits(BIT_RATE_SCALE_BITS, "bit_rate_scale")? as u8;
            out.cpb_size_scale = r.read_bits(CPB_SIZE_SCALE_BITS, "cpb_size_scale")? as u8;
            if out.sub_pic_hrd_params_present_flag {
                out.cpb_size_du_scale =
                    r.read_bits(CPB_SIZE_DU_SCALE_BITS, "cpb_size_du_scale")? as u8;
            }
            out.initial_cpb_removal_delay_length_minus1 = r.read_bits(
                INITIAL_CPB_REMOVAL_DELAY_LENGTH_MINUS1_BITS,
                "initial_cpb_removal_delay_length_minus1",
            )? as u8;
            out.au_cpb_removal_delay_length_minus1 = r.read_bits(
                AU_CPB_REMOVAL_DELAY_LENGTH_MINUS1_BITS,
                "au_cpb_removal_delay_length_minus1",
            )? as u8;
            out.dpb_output_delay_length_minus1 = r.read_bits(
                DPB_OUTPUT_DELAY_LENGTH_MINUS1_BITS,
                "dpb_output_delay_length_minus1",
            )? as u8;
        }
        for _ in 0..=max_sub_layers_minus1 {
            let mut layer = HevcHrdSubLayer {
                fixed_pic_rate_general_flag: r.read_flag("fixed_pic_rate_general_flag")?,
                ..HevcHrdSubLayer::default()
            };
            layer.fixed_pic_rate_within_cvs_flag = if layer.fixed_pic_rate_general_flag {
                true
            } else {
                r.read_flag("fixed_pic_rate_within_cvs_flag")?
            };
            if layer.fixed_pic_rate_within_cvs_flag {
                layer.elemental_duration_in_tc_minus1 =
                    read_ue_u32(r, "elemental_duration_in_tc_minus1")?;
            } else {
                layer.low_delay_hrd_flag = r.read_flag("low_delay_hrd_flag")?;
            }
            if !layer.low_delay_hrd_flag {
                layer.cpb_cnt_minus1 = read_ue_u32(r, "cpb_cnt_minus1")?;
            }
            if out.nal_hrd_parameters_present_flag {
                layer.nal = parse_sub_layer_hrd(
                    r,
                    layer.cpb_cnt_minus1,
                    out.sub_pic_hrd_params_present_flag,
                )?;
            }
            if out.vcl_hrd_parameters_present_flag {
                layer.vcl = parse_sub_layer_hrd(
                    r,
                    layer.cpb_cnt_minus1,
                    out.sub_pic_hrd_params_present_flag,
                )?;
            }
            out.sub_layers.push(layer);
        }
        Ok(out)
    }

    pub(crate) fn write(&self, w: &mut RbspWriter, max_sub_layers_minus1: u8) -> Result<()> {
        if self.common_inf_present_flag {
            w.flag(
                self.nal_hrd_parameters_present_flag,
                "nal_hrd_parameters_present_flag",
            )?;
            w.flag(
                self.vcl_hrd_parameters_present_flag,
                "vcl_hrd_parameters_present_flag",
            )?;
            if self.nal_hrd_parameters_present_flag || self.vcl_hrd_parameters_present_flag {
                w.flag(
                    self.sub_pic_hrd_params_present_flag,
                    "sub_pic_hrd_params_present_flag",
                )?;
                if self.sub_pic_hrd_params_present_flag {
                    w.byte(self.tick_divisor_minus2, "tick_divisor_minus2")?;
                    w.bits(
                        u64::from(self.du_cpb_removal_delay_increment_length_minus1),
                        DU_CPB_REMOVAL_DELAY_INCREMENT_LENGTH_MINUS1_BITS as u32,
                        "du_cpb_removal_delay_increment_length_minus1",
                    )?;
                    w.flag(
                        self.sub_pic_cpb_params_in_pic_timing_sei_flag,
                        "sub_pic_cpb_params_in_pic_timing_sei_flag",
                    )?;
                    w.bits(
                        u64::from(self.dpb_output_delay_du_length_minus1),
                        DPB_OUTPUT_DELAY_DU_LENGTH_MINUS1_BITS as u32,
                        "dpb_output_delay_du_length_minus1",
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
                if self.sub_pic_hrd_params_present_flag {
                    w.bits(
                        u64::from(self.cpb_size_du_scale),
                        CPB_SIZE_DU_SCALE_BITS as u32,
                        "cpb_size_du_scale",
                    )?;
                }
                w.bits(
                    u64::from(self.initial_cpb_removal_delay_length_minus1),
                    INITIAL_CPB_REMOVAL_DELAY_LENGTH_MINUS1_BITS as u32,
                    "initial_cpb_removal_delay_length_minus1",
                )?;
                w.bits(
                    u64::from(self.au_cpb_removal_delay_length_minus1),
                    AU_CPB_REMOVAL_DELAY_LENGTH_MINUS1_BITS as u32,
                    "au_cpb_removal_delay_length_minus1",
                )?;
                w.bits(
                    u64::from(self.dpb_output_delay_length_minus1),
                    DPB_OUTPUT_DELAY_LENGTH_MINUS1_BITS as u32,
                    "dpb_output_delay_length_minus1",
                )?;
            }
        }
        if self.sub_layers.len() != usize::from(max_sub_layers_minus1) + 1 {
            return Err(Error::InvalidValue(InvalidValue::new(
                "hrd_parameters",
                self.sub_layers.len() as u64,
                "one entry per sub-layer",
            )));
        }
        for layer in &self.sub_layers {
            w.flag(
                layer.fixed_pic_rate_general_flag,
                "fixed_pic_rate_general_flag",
            )?;
            if !layer.fixed_pic_rate_general_flag {
                w.flag(
                    layer.fixed_pic_rate_within_cvs_flag,
                    "fixed_pic_rate_within_cvs_flag",
                )?;
            }
            if layer.fixed_pic_rate_within_cvs_flag {
                w.ue(
                    u64::from(layer.elemental_duration_in_tc_minus1),
                    "elemental_duration_in_tc_minus1",
                )?;
            } else {
                w.flag(layer.low_delay_hrd_flag, "low_delay_hrd_flag")?;
            }
            if !layer.low_delay_hrd_flag {
                w.ue(u64::from(layer.cpb_cnt_minus1), "cpb_cnt_minus1")?;
            }
            if self.nal_hrd_parameters_present_flag {
                write_sub_layer_hrd(
                    w,
                    &layer.nal,
                    layer.cpb_cnt_minus1,
                    self.sub_pic_hrd_params_present_flag,
                )?;
            }
            if self.vcl_hrd_parameters_present_flag {
                write_sub_layer_hrd(
                    w,
                    &layer.vcl,
                    layer.cpb_cnt_minus1,
                    self.sub_pic_hrd_params_present_flag,
                )?;
            }
        }
        Ok(())
    }
}

fn parse_sub_layer_hrd(
    r: &mut BitReader,
    cpb_cnt_minus1: u32,
    sub_pic: bool,
) -> Result<Vec<HevcHrdCpb>> {
    let mut out = Vec::new();
    for _ in 0..=cpb_cnt_minus1 {
        let mut cpb = HevcHrdCpb {
            bit_rate_value_minus1: read_ue_u32(r, "bit_rate_value_minus1")?,
            cpb_size_value_minus1: read_ue_u32(r, "cpb_size_value_minus1")?,
            ..HevcHrdCpb::default()
        };
        if sub_pic {
            cpb.cpb_size_du_value_minus1 = read_ue_u32(r, "cpb_size_du_value_minus1")?;
            cpb.bit_rate_du_value_minus1 = read_ue_u32(r, "bit_rate_du_value_minus1")?;
        }
        cpb.cbr_flag = r.read_flag("cbr_flag")?;
        out.push(cpb);
    }
    Ok(out)
}

fn write_sub_layer_hrd(
    w: &mut RbspWriter,
    cpbs: &[HevcHrdCpb],
    cpb_cnt_minus1: u32,
    sub_pic: bool,
) -> Result<()> {
    if cpbs.len() != cpb_cnt_minus1 as usize + 1 {
        return Err(Error::InvalidValue(InvalidValue::new(
            "sub_layer_hrd_parameters",
            cpbs.len() as u64,
            "one entry per CPB",
        )));
    }
    for cpb in cpbs {
        w.ue(
            u64::from(cpb.bit_rate_value_minus1),
            "bit_rate_value_minus1",
        )?;
        w.ue(
            u64::from(cpb.cpb_size_value_minus1),
            "cpb_size_value_minus1",
        )?;
        if sub_pic {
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

/// `video_parameter_set_rbsp()` (§7.3.2.1), every field.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct HevcVideoParameterSet {
    pub(crate) vps_video_parameter_set_id: u8,
    pub(crate) vps_base_layer_internal_flag: bool,
    pub(crate) vps_base_layer_available_flag: bool,
    pub(crate) vps_max_layers_minus1: u8,
    pub(crate) vps_max_sub_layers_minus1: u8,
    pub(crate) vps_temporal_id_nesting_flag: bool,
    pub(crate) vps_reserved_0xffff_16bits: u16,
    pub(crate) profile_tier_level: HevcProfileTierLevel,
    pub(crate) vps_sub_layer_ordering_present_flag: bool,
    pub(crate) vps_max_dec_pic_buffering_minus1: Vec<u32>,
    pub(crate) vps_max_num_reorder_pics: Vec<u32>,
    pub(crate) vps_max_latency_increase_plus1: Vec<u32>,
    pub(crate) vps_max_layer_id: u8,
    pub(crate) vps_num_layer_sets_minus1: u32,
    pub(crate) layer_id_included_flag: Vec<Vec<bool>>,
    pub(crate) vps_timing_info_present_flag: bool,
    pub(crate) vps_num_units_in_tick: u32,
    pub(crate) vps_time_scale: u32,
    pub(crate) vps_poc_proportional_to_timing_flag: bool,
    pub(crate) vps_num_ticks_poc_diff_one_minus1: u32,
    pub(crate) vps_num_hrd_parameters: u32,
    pub(crate) hrd_layer_set_idx: Vec<u32>,
    pub(crate) cprms_present_flag: Vec<bool>,
    pub(crate) vps_hrd: Vec<HevcHrd>,
    pub(crate) vps_extension_flag: bool,
    pub(crate) vps_extension_data_flag: Vec<bool>,
}

impl HevcVideoParameterSet {
    /// Parse `video_parameter_set_rbsp()` from a NAL unit (2-byte header included).
    pub fn parse(nal: &[u8]) -> Result<Self> {
        check_nal(nal, VPS_NUT, "H.265 VPS header")?;
        let mut r = BitReader::with_unescape(&nal[NAL_HEADER_LEN..], "H.265 VPS")?;
        let vps = Self::parse_reader(&mut r)?;
        Ok(vps)
    }

    pub(crate) fn parse_reader(r: &mut BitReader) -> Result<Self> {
        let mut out = Self {
            vps_video_parameter_set_id: r.read_bits(
                VPS_VIDEO_PARAMETER_SET_ID_BITS,
                "vps_video_parameter_set_id",
            )? as u8,
            vps_base_layer_internal_flag: r.read_flag("vps_base_layer_internal_flag")?,
            vps_base_layer_available_flag: r.read_flag("vps_base_layer_available_flag")?,
            vps_max_layers_minus1: r
                .read_bits(VPS_MAX_LAYERS_MINUS1_BITS, "vps_max_layers_minus1")?
                as u8,
            vps_max_sub_layers_minus1: r
                .read_bits(VPS_MAX_SUB_LAYERS_MINUS1_BITS, "vps_max_sub_layers_minus1")?
                as u8,
            vps_temporal_id_nesting_flag: r.read_flag("vps_temporal_id_nesting_flag")?,
            vps_reserved_0xffff_16bits: r.read_bits(
                VPS_RESERVED_0XFFFF_16BITS_BITS,
                "vps_reserved_0xffff_16bits",
            )? as u16,
            ..Self::default()
        };
        out.profile_tier_level =
            HevcProfileTierLevel::parse_reader(r, true, out.vps_max_sub_layers_minus1)?;
        out.vps_sub_layer_ordering_present_flag =
            r.read_flag("vps_sub_layer_ordering_info_present_flag")?;
        let first = if out.vps_sub_layer_ordering_present_flag {
            0
        } else {
            out.vps_max_sub_layers_minus1
        };
        for _ in first..=out.vps_max_sub_layers_minus1 {
            out.vps_max_dec_pic_buffering_minus1
                .push(read_ue_u32(r, "vps_max_dec_pic_buffering_minus1")?);
            out.vps_max_num_reorder_pics
                .push(read_ue_u32(r, "vps_max_num_reorder_pics")?);
            out.vps_max_latency_increase_plus1
                .push(read_ue_u32(r, "vps_max_latency_increase_plus1")?);
        }
        out.vps_max_layer_id = r.read_bits(VPS_MAX_LAYER_ID_BITS, "vps_max_layer_id")? as u8;
        out.vps_num_layer_sets_minus1 = read_ue_u32(r, "vps_num_layer_sets_minus1")?;
        if out.vps_num_layer_sets_minus1 > u32::from(u16::MAX) {
            return Err(Error::InvalidValue(InvalidValue::new(
                "vps_num_layer_sets_minus1",
                u64::from(out.vps_num_layer_sets_minus1),
                "layer sets out of range",
            )));
        }
        for _ in 1..=out.vps_num_layer_sets_minus1 {
            let mut row = Vec::with_capacity(usize::from(out.vps_max_layer_id) + 1);
            for _ in 0..=out.vps_max_layer_id {
                row.push(r.read_flag("layer_id_included_flag")?);
            }
            out.layer_id_included_flag.push(row);
        }
        out.vps_timing_info_present_flag = r.read_flag("vps_timing_info_present_flag")?;
        if out.vps_timing_info_present_flag {
            out.vps_num_units_in_tick =
                r.read_bits(VPS_NUM_UNITS_IN_TICK_BITS, "vps_num_units_in_tick")? as u32;
            out.vps_time_scale = r.read_bits(VPS_TIME_SCALE_BITS, "vps_time_scale")? as u32;
            out.vps_poc_proportional_to_timing_flag =
                r.read_flag("vps_poc_proportional_to_timing_flag")?;
            if out.vps_poc_proportional_to_timing_flag {
                out.vps_num_ticks_poc_diff_one_minus1 =
                    read_ue_u32(r, "vps_num_ticks_poc_diff_one_minus1")?;
            }
            out.vps_num_hrd_parameters = read_ue_u32(r, "vps_num_hrd_parameters")?;
            for i in 0..out.vps_num_hrd_parameters {
                out.hrd_layer_set_idx
                    .push(read_ue_u32(r, "hrd_layer_set_idx")?);
                let cprms = if i > 0 {
                    r.read_flag("cprms_present_flag")?
                } else {
                    true
                };
                out.cprms_present_flag.push(cprms);
                out.vps_hrd.push(HevcHrd::parse_vps_reader(
                    r,
                    cprms,
                    out.vps_max_sub_layers_minus1,
                )?);
            }
        }
        out.vps_extension_flag = r.read_flag("vps_extension_flag")?;
        if out.vps_extension_flag {
            while r.more_rbsp_data() {
                out.vps_extension_data_flag
                    .push(r.read_flag("vps_extension_data_flag")?);
            }
        }
        r.expect_trailing_bits("vps_rbsp_trailing_bits")?;
        Ok(out)
    }

    /// The NAL unit of the VPS (type 32).
    pub fn to_nal(&self, layer_id: u8, temporal_id_plus1: u8) -> Result<Vec<u8>> {
        let mut w = RbspWriter::new();
        self.write(&mut w)?;
        Ok(w.nal(&nal_header(VPS_NUT, layer_id, temporal_id_plus1)))
    }

    fn write(&self, w: &mut RbspWriter) -> Result<()> {
        w.bits(
            u64::from(self.vps_video_parameter_set_id),
            VPS_VIDEO_PARAMETER_SET_ID_BITS as u32,
            "vps_video_parameter_set_id",
        )?;
        w.flag(
            self.vps_base_layer_internal_flag,
            "vps_base_layer_internal_flag",
        )?;
        w.flag(
            self.vps_base_layer_available_flag,
            "vps_base_layer_available_flag",
        )?;
        w.bits(
            u64::from(self.vps_max_layers_minus1),
            VPS_MAX_LAYERS_MINUS1_BITS as u32,
            "vps_max_layers_minus1",
        )?;
        w.bits(
            u64::from(self.vps_max_sub_layers_minus1),
            VPS_MAX_SUB_LAYERS_MINUS1_BITS as u32,
            "vps_max_sub_layers_minus1",
        )?;
        w.flag(
            self.vps_temporal_id_nesting_flag,
            "vps_temporal_id_nesting_flag",
        )?;
        w.bits(
            u64::from(self.vps_reserved_0xffff_16bits),
            VPS_RESERVED_0XFFFF_16BITS_BITS as u32,
            "vps_reserved_0xffff_16bits",
        )?;
        self.profile_tier_level
            .write(w, true, self.vps_max_sub_layers_minus1)?;
        w.flag(
            self.vps_sub_layer_ordering_present_flag,
            "vps_sub_layer_ordering_info_present_flag",
        )?;
        let first = if self.vps_sub_layer_ordering_present_flag {
            0
        } else {
            self.vps_max_sub_layers_minus1
        };
        let count = usize::from(self.vps_max_sub_layers_minus1 - first) + 1;
        if self.vps_max_dec_pic_buffering_minus1.len() != count
            || self.vps_max_num_reorder_pics.len() != count
            || self.vps_max_latency_increase_plus1.len() != count
        {
            return Err(Error::InvalidValue(InvalidValue::new(
                "vps_max_dec_pic_buffering_minus1",
                count as u64,
                "one ordering entry per sub-layer",
            )));
        }
        for i in 0..count {
            w.ue(
                u64::from(self.vps_max_dec_pic_buffering_minus1[i]),
                "vps_max_dec_pic_buffering_minus1",
            )?;
            w.ue(
                u64::from(self.vps_max_num_reorder_pics[i]),
                "vps_max_num_reorder_pics",
            )?;
            w.ue(
                u64::from(self.vps_max_latency_increase_plus1[i]),
                "vps_max_latency_increase_plus1",
            )?;
        }
        w.bits(
            u64::from(self.vps_max_layer_id),
            VPS_MAX_LAYER_ID_BITS as u32,
            "vps_max_layer_id",
        )?;
        w.ue(
            u64::from(self.vps_num_layer_sets_minus1),
            "vps_num_layer_sets_minus1",
        )?;
        if self.layer_id_included_flag.len() != self.vps_num_layer_sets_minus1 as usize {
            return Err(Error::InvalidValue(InvalidValue::new(
                "layer_id_included_flag",
                self.layer_id_included_flag.len() as u64,
                "one row per layer set",
            )));
        }
        for row in &self.layer_id_included_flag {
            if row.len() != usize::from(self.vps_max_layer_id) + 1 {
                return Err(Error::InvalidValue(InvalidValue::new(
                    "layer_id_included_flag",
                    row.len() as u64,
                    "one flag per layer id",
                )));
            }
            for &flag in row {
                w.flag(flag, "layer_id_included_flag")?;
            }
        }
        w.flag(
            self.vps_timing_info_present_flag,
            "vps_timing_info_present_flag",
        )?;
        if self.vps_timing_info_present_flag {
            w.bits(
                u64::from(self.vps_num_units_in_tick),
                VPS_NUM_UNITS_IN_TICK_BITS as u32,
                "vps_num_units_in_tick",
            )?;
            w.bits(
                u64::from(self.vps_time_scale),
                VPS_TIME_SCALE_BITS as u32,
                "vps_time_scale",
            )?;
            w.flag(
                self.vps_poc_proportional_to_timing_flag,
                "vps_poc_proportional_to_timing_flag",
            )?;
            if self.vps_poc_proportional_to_timing_flag {
                w.ue(
                    u64::from(self.vps_num_ticks_poc_diff_one_minus1),
                    "vps_num_ticks_poc_diff_one_minus1",
                )?;
            }
            w.ue(
                u64::from(self.vps_num_hrd_parameters),
                "vps_num_hrd_parameters",
            )?;
            for i in 0..self.vps_num_hrd_parameters as usize {
                let idx = self
                    .hrd_layer_set_idx
                    .get(i)
                    .copied()
                    .ok_or(Error::InvalidValue(InvalidValue::new(
                        "hrd_layer_set_idx",
                        i as u64,
                        "one index per HRD",
                    )))?;
                w.ue(u64::from(idx), "hrd_layer_set_idx")?;
                let cprms = self.cprms_present_flag.get(i).copied().unwrap_or(true);
                if i > 0 {
                    w.flag(cprms, "cprms_present_flag")?;
                }
                let hrd = self
                    .vps_hrd
                    .get(i)
                    .ok_or(Error::InvalidValue(InvalidValue::new(
                        "vps_hrd_parameters",
                        i as u64,
                        "one HRD per index",
                    )))?;
                hrd.write_vps(w, cprms, self.vps_max_sub_layers_minus1)?;
            }
        }
        w.flag(self.vps_extension_flag, "vps_extension_flag")?;
        if self.vps_extension_flag {
            for &bit in &self.vps_extension_data_flag {
                w.flag(bit, "vps_extension_data_flag")?;
            }
        }
        w.trailing_bits()
    }
}

impl HevcHrd {
    /// `hrd_parameters( commonInfPresentFlag, maxNumSubLayersMinus1 )` with
    /// the VPS's `cprms_present_flag[i]` as `common_inf_present_flag`.
    pub(crate) fn parse_vps_reader(
        r: &mut BitReader,
        common_inf_present_flag: bool,
        max_sub_layers_minus1: u8,
    ) -> Result<Self> {
        let mut out = Self {
            common_inf_present_flag,
            ..Self::default()
        };
        if common_inf_present_flag {
            out.nal_hrd_parameters_present_flag = r.read_flag("nal_hrd_parameters_present_flag")?;
            out.vcl_hrd_parameters_present_flag = r.read_flag("vcl_hrd_parameters_present_flag")?;
            if out.nal_hrd_parameters_present_flag || out.vcl_hrd_parameters_present_flag {
                out.sub_pic_hrd_params_present_flag =
                    r.read_flag("sub_pic_hrd_params_present_flag")?;
                if out.sub_pic_hrd_params_present_flag {
                    out.tick_divisor_minus2 =
                        r.read_bits(TICK_DIVISOR_MINUS2_BITS, "tick_divisor_minus2")? as u8;
                    out.du_cpb_removal_delay_increment_length_minus1 = r.read_bits(
                        DU_CPB_REMOVAL_DELAY_INCREMENT_LENGTH_MINUS1_BITS,
                        "du_cpb_removal_delay_increment_length_minus1",
                    )? as u8;
                    out.sub_pic_cpb_params_in_pic_timing_sei_flag =
                        r.read_flag("sub_pic_cpb_params_in_pic_timing_sei_flag")?;
                    out.dpb_output_delay_du_length_minus1 = r.read_bits(
                        DPB_OUTPUT_DELAY_DU_LENGTH_MINUS1_BITS,
                        "dpb_output_delay_du_length_minus1",
                    )? as u8;
                }
                out.bit_rate_scale = r.read_bits(BIT_RATE_SCALE_BITS, "bit_rate_scale")? as u8;
                out.cpb_size_scale = r.read_bits(CPB_SIZE_SCALE_BITS, "cpb_size_scale")? as u8;
                if out.sub_pic_hrd_params_present_flag {
                    out.cpb_size_du_scale =
                        r.read_bits(CPB_SIZE_DU_SCALE_BITS, "cpb_size_du_scale")? as u8;
                }
                out.initial_cpb_removal_delay_length_minus1 = r.read_bits(
                    INITIAL_CPB_REMOVAL_DELAY_LENGTH_MINUS1_BITS,
                    "initial_cpb_removal_delay_length_minus1",
                )? as u8;
                out.au_cpb_removal_delay_length_minus1 = r.read_bits(
                    AU_CPB_REMOVAL_DELAY_LENGTH_MINUS1_BITS,
                    "au_cpb_removal_delay_length_minus1",
                )? as u8;
                out.dpb_output_delay_length_minus1 = r.read_bits(
                    DPB_OUTPUT_DELAY_LENGTH_MINUS1_BITS,
                    "dpb_output_delay_length_minus1",
                )? as u8;
            }
        }
        for _ in 0..=max_sub_layers_minus1 {
            let mut layer = HevcHrdSubLayer {
                fixed_pic_rate_general_flag: r.read_flag("fixed_pic_rate_general_flag")?,
                ..HevcHrdSubLayer::default()
            };
            layer.fixed_pic_rate_within_cvs_flag = if layer.fixed_pic_rate_general_flag {
                true
            } else {
                r.read_flag("fixed_pic_rate_within_cvs_flag")?
            };
            if layer.fixed_pic_rate_within_cvs_flag {
                layer.elemental_duration_in_tc_minus1 =
                    read_ue_u32(r, "elemental_duration_in_tc_minus1")?;
            } else {
                layer.low_delay_hrd_flag = r.read_flag("low_delay_hrd_flag")?;
            }
            if !layer.low_delay_hrd_flag {
                layer.cpb_cnt_minus1 = read_ue_u32(r, "cpb_cnt_minus1")?;
            }
            if out.nal_hrd_parameters_present_flag {
                layer.nal = parse_sub_layer_hrd(
                    r,
                    layer.cpb_cnt_minus1,
                    out.sub_pic_hrd_params_present_flag,
                )?;
            }
            if out.vcl_hrd_parameters_present_flag {
                layer.vcl = parse_sub_layer_hrd(
                    r,
                    layer.cpb_cnt_minus1,
                    out.sub_pic_hrd_params_present_flag,
                )?;
            }
            out.sub_layers.push(layer);
        }
        Ok(out)
    }

    fn write_vps(
        &self,
        w: &mut RbspWriter,
        common_inf_present_flag: bool,
        max_sub_layers_minus1: u8,
    ) -> Result<()> {
        if self.common_inf_present_flag != common_inf_present_flag {
            return Err(Error::InvalidValue(InvalidValue::new(
                "cprms_present_flag",
                u64::from(self.common_inf_present_flag),
                "the HRD's common fields do not match its VPS cprms_present_flag",
            )));
        }
        self.write(w, max_sub_layers_minus1)
    }
}

/// `sps_range_extension()` (§7.3.2.2.2).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct HevcSpsRangeExtension {
    pub(crate) transform_skip_rotation_enabled_flag: bool,
    pub(crate) transform_skip_context_enabled_flag: bool,
    pub(crate) implicit_rdpcm_enabled_flag: bool,
    pub(crate) explicit_rdpcm_enabled_flag: bool,
    pub(crate) extended_precision_processing_flag: bool,
    pub(crate) intra_smoothing_disabled_flag: bool,
    pub(crate) high_precision_offsets_enabled_flag: bool,
    pub(crate) persistent_rice_adaptation_enabled_flag: bool,
    pub(crate) cabac_bypass_alignment_enabled_flag: bool,
}

/// `seq_parameter_set_rbsp()` (§7.3.2.2.1), every field.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct HevcSequenceParameterSet {
    pub(crate) sps_video_parameter_set_id: u8,
    pub(crate) sps_max_sub_layers_minus1: u8,
    pub(crate) sps_temporal_id_nesting_flag: bool,
    pub(crate) profile_tier_level: HevcProfileTierLevel,
    pub(crate) sps_seq_parameter_set_id: u32,
    pub(crate) chroma_format_idc: u32,
    pub(crate) separate_colour_plane_flag: bool,
    pub(crate) pic_width_in_luma_samples: u32,
    pub(crate) pic_height_in_luma_samples: u32,
    pub(crate) conformance_window_flag: bool,
    pub(crate) conf_win_left_offset: u32,
    pub(crate) conf_win_right_offset: u32,
    pub(crate) conf_win_top_offset: u32,
    pub(crate) conf_win_bottom_offset: u32,
    pub(crate) bit_depth_luma_minus8: u32,
    pub(crate) bit_depth_chroma_minus8: u32,
    pub(crate) log2_max_pic_order_cnt_lsb_minus4: u32,
    pub(crate) sps_sub_layer_ordering_info_present_flag: bool,
    pub(crate) sps_max_dec_pic_buffering_minus1: Vec<u32>,
    pub(crate) sps_max_num_reorder_pics: Vec<u32>,
    pub(crate) sps_max_latency_increase_plus1: Vec<u32>,
    pub(crate) log2_min_luma_coding_block_size_minus3: u32,
    pub(crate) log2_diff_max_min_luma_coding_block_size: u32,
    pub(crate) log2_min_luma_transform_block_size_minus2: u32,
    pub(crate) log2_diff_max_min_luma_transform_block_size: u32,
    pub(crate) max_transform_hierarchy_depth_inter: u32,
    pub(crate) max_transform_hierarchy_depth_intra: u32,
    pub(crate) scaling_list_enabled_flag: bool,
    pub(crate) sps_scaling_list_data_present_flag: bool,
    pub(crate) scaling_list_data: Option<HevcScalingListData>,
    pub(crate) amp_enabled_flag: bool,
    pub(crate) sample_adaptive_offset_enabled_flag: bool,
    pub(crate) pcm_enabled_flag: bool,
    pub(crate) pcm_sample_bit_depth_luma_minus1: u8,
    pub(crate) pcm_sample_bit_depth_chroma_minus1: u8,
    pub(crate) log2_min_pcm_luma_coding_block_size_minus3: u32,
    pub(crate) log2_diff_max_min_pcm_luma_coding_block_size: u32,
    pub(crate) pcm_loop_filter_disabled_flag: bool,
    pub(crate) num_short_term_ref_pic_sets: u32,
    pub(crate) st_ref_pic_sets: Vec<HevcStRps>,
    pub(crate) long_term_ref_pics_present_flag: bool,
    pub(crate) num_long_term_ref_pics_sps: u32,
    pub(crate) lt_ref_pic_poc_lsb_sps: Vec<u32>,
    pub(crate) used_by_curr_pic_lt_sps_flag: Vec<bool>,
    pub(crate) sps_temporal_mvp_enabled_flag: bool,
    pub(crate) strong_intra_smoothing_enabled_flag: bool,
    pub(crate) vui: Option<HevcVui>,
    pub(crate) sps_extension_present_flag: bool,
    pub(crate) sps_range_extension_flag: bool,
    pub(crate) sps_multilayer_extension_flag: bool,
    pub(crate) sps_3d_extension_flag: bool,
    pub(crate) sps_scc_extension_flag: bool,
    pub(crate) sps_extension_4bits: u8,
    pub(crate) sps_range_extension: Option<HevcSpsRangeExtension>,
    pub(crate) sps_extension_data_flag: Vec<bool>,
    pub(crate) trailing_zero_bytes: u8,
}

impl HevcSpsRangeExtension {
    fn parse_reader(r: &mut BitReader) -> Result<Self> {
        Ok(Self {
            transform_skip_rotation_enabled_flag: r
                .read_flag("transform_skip_rotation_enabled_flag")?,
            transform_skip_context_enabled_flag: r
                .read_flag("transform_skip_context_enabled_flag")?,
            implicit_rdpcm_enabled_flag: r.read_flag("implicit_rdpcm_enabled_flag")?,
            explicit_rdpcm_enabled_flag: r.read_flag("explicit_rdpcm_enabled_flag")?,
            extended_precision_processing_flag: r
                .read_flag("extended_precision_processing_flag")?,
            intra_smoothing_disabled_flag: r.read_flag("intra_smoothing_disabled_flag")?,
            high_precision_offsets_enabled_flag: r
                .read_flag("high_precision_offsets_enabled_flag")?,
            persistent_rice_adaptation_enabled_flag: r
                .read_flag("persistent_rice_adaptation_enabled_flag")?,
            cabac_bypass_alignment_enabled_flag: r
                .read_flag("cabac_bypass_alignment_enabled_flag")?,
        })
    }

    fn write(&self, w: &mut RbspWriter) -> Result<()> {
        w.flag(
            self.transform_skip_rotation_enabled_flag,
            "transform_skip_rotation_enabled_flag",
        )?;
        w.flag(
            self.transform_skip_context_enabled_flag,
            "transform_skip_context_enabled_flag",
        )?;
        w.flag(
            self.implicit_rdpcm_enabled_flag,
            "implicit_rdpcm_enabled_flag",
        )?;
        w.flag(
            self.explicit_rdpcm_enabled_flag,
            "explicit_rdpcm_enabled_flag",
        )?;
        w.flag(
            self.extended_precision_processing_flag,
            "extended_precision_processing_flag",
        )?;
        w.flag(
            self.intra_smoothing_disabled_flag,
            "intra_smoothing_disabled_flag",
        )?;
        w.flag(
            self.high_precision_offsets_enabled_flag,
            "high_precision_offsets_enabled_flag",
        )?;
        w.flag(
            self.persistent_rice_adaptation_enabled_flag,
            "persistent_rice_adaptation_enabled_flag",
        )?;
        w.flag(
            self.cabac_bypass_alignment_enabled_flag,
            "cabac_bypass_alignment_enabled_flag",
        )?;
        Ok(())
    }
}

impl HevcStRps {
    /// The derived arrays `DeltaPocS0[stRpsIdx]` and `DeltaPocS1[stRpsIdx]`
    /// (§7.4.8, equations 7-59 to 7-71) of the candidate sets parsed so far;
    /// `sets[st_rps_idx]` is this set, `delta_idx_minus1` refers back into
    /// `sets` for an inter-predicted set.
    fn derived_delta(&self, sets: &[HevcStRps], st_rps_idx: usize) -> (Vec<i64>, Vec<i64>) {
        if !self.inter_ref_pic_set_prediction_flag {
            let mut s0 = Vec::new();
            let mut prev = 0i64;
            for i in 0..self.num_negative_pics as usize {
                prev = if i == 0 {
                    -(i64::from(self.delta_poc_s0_minus1[i]) + 1)
                } else {
                    prev - (i64::from(self.delta_poc_s0_minus1[i]) + 1)
                };
                s0.push(prev);
            }
            let mut s1 = Vec::new();
            let mut prev = 0i64;
            for i in 0..self.num_positive_pics as usize {
                prev = if i == 0 {
                    i64::from(self.delta_poc_s1_minus1[i]) + 1
                } else {
                    prev + i64::from(self.delta_poc_s1_minus1[i]) + 1
                };
                s1.push(prev);
            }
            return (s0, s1);
        }
        let ref_idx = st_rps_idx.saturating_sub(self.delta_idx_minus1 as usize + 1);
        let Some(reference) = sets.get(ref_idx) else {
            return (Vec::new(), Vec::new());
        };
        let (ref_s0, ref_s1) = reference.derived_delta(sets, ref_idx);
        let delta_rps = if self.delta_rps_sign {
            -(i64::from(self.abs_delta_rps_minus1) + 1)
        } else {
            i64::from(self.abs_delta_rps_minus1) + 1
        };
        let n_neg = ref_s0.len();
        let n_pos = ref_s1.len();
        let num_delta = n_neg + n_pos;
        let used = |j: usize| self.use_delta_flag.get(j).copied().unwrap_or(true);
        let mut s0 = Vec::new();
        for j in (0..n_pos).rev() {
            let d = ref_s1[j] + delta_rps;
            if d < 0 && used(n_neg + j) {
                s0.push(d);
            }
        }
        if delta_rps < 0 && used(num_delta) {
            s0.push(delta_rps);
        }
        for (j, &v) in ref_s0.iter().enumerate() {
            let d = v + delta_rps;
            if d < 0 && used(j) {
                s0.push(d);
            }
        }
        let mut s1 = Vec::new();
        for j in (0..n_neg).rev() {
            let d = ref_s0[j] + delta_rps;
            if d > 0 && used(j) {
                s1.push(d);
            }
        }
        if delta_rps > 0 && used(num_delta) {
            s1.push(delta_rps);
        }
        for (j, &v) in ref_s1.iter().enumerate() {
            let d = v + delta_rps;
            if d > 0 && used(n_neg + j) {
                s1.push(d);
            }
        }
        (s0, s1)
    }
}

impl HevcSequenceParameterSet {
    /// Parse `seq_parameter_set_rbsp()` from a NAL unit (2-byte header included).
    pub fn parse(nal: &[u8]) -> Result<Self> {
        check_nal(nal, SPS_NUT, "H.265 SPS header")?;
        let mut r = BitReader::with_unescape(&nal[NAL_HEADER_LEN..], "H.265 SPS")?;
        Self::parse_reader(&mut r)
    }

    pub(crate) fn parse_reader(r: &mut BitReader) -> Result<Self> {
        let mut out = Self {
            sps_video_parameter_set_id: r.read_bits(
                SPS_VIDEO_PARAMETER_SET_ID_BITS,
                "sps_video_parameter_set_id",
            )? as u8,
            sps_max_sub_layers_minus1: r
                .read_bits(SPS_MAX_SUB_LAYERS_MINUS1_BITS, "sps_max_sub_layers_minus1")?
                as u8,
            sps_temporal_id_nesting_flag: r.read_flag("sps_temporal_id_nesting_flag")?,
            ..Self::default()
        };
        out.profile_tier_level =
            HevcProfileTierLevel::parse_reader(r, true, out.sps_max_sub_layers_minus1)?;
        out.sps_seq_parameter_set_id = read_ue_u32(r, "sps_seq_parameter_set_id")?;
        out.chroma_format_idc = read_ue_u32(r, "chroma_format_idc")?;
        if out.chroma_format_idc == u32::from(HEVC_CHROMA_FORMAT_IDC_MAX) {
            out.separate_colour_plane_flag = r.read_flag("separate_colour_plane_flag")?;
        }
        out.pic_width_in_luma_samples = read_ue_u32(r, "pic_width_in_luma_samples")?;
        out.pic_height_in_luma_samples = read_ue_u32(r, "pic_height_in_luma_samples")?;
        out.conformance_window_flag = r.read_flag("conformance_window_flag")?;
        if out.conformance_window_flag {
            out.conf_win_left_offset = read_ue_u32(r, "conf_win_left_offset")?;
            out.conf_win_right_offset = read_ue_u32(r, "conf_win_right_offset")?;
            out.conf_win_top_offset = read_ue_u32(r, "conf_win_top_offset")?;
            out.conf_win_bottom_offset = read_ue_u32(r, "conf_win_bottom_offset")?;
        }
        out.bit_depth_luma_minus8 = read_ue_u32(r, "bit_depth_luma_minus8")?;
        out.bit_depth_chroma_minus8 = read_ue_u32(r, "bit_depth_chroma_minus8")?;
        out.log2_max_pic_order_cnt_lsb_minus4 =
            read_ue_u32(r, "log2_max_pic_order_cnt_lsb_minus4")?;
        out.sps_sub_layer_ordering_info_present_flag =
            r.read_flag("sps_sub_layer_ordering_info_present_flag")?;
        let first = if out.sps_sub_layer_ordering_info_present_flag {
            0
        } else {
            out.sps_max_sub_layers_minus1
        };
        for _ in first..=out.sps_max_sub_layers_minus1 {
            out.sps_max_dec_pic_buffering_minus1
                .push(read_ue_u32(r, "sps_max_dec_pic_buffering_minus1")?);
            out.sps_max_num_reorder_pics
                .push(read_ue_u32(r, "sps_max_num_reorder_pics")?);
            out.sps_max_latency_increase_plus1
                .push(read_ue_u32(r, "sps_max_latency_increase_plus1")?);
        }
        out.log2_min_luma_coding_block_size_minus3 =
            read_ue_u32(r, "log2_min_luma_coding_block_size_minus3")?;
        out.log2_diff_max_min_luma_coding_block_size =
            read_ue_u32(r, "log2_diff_max_min_luma_coding_block_size")?;
        out.log2_min_luma_transform_block_size_minus2 =
            read_ue_u32(r, "log2_min_luma_transform_block_size_minus2")?;
        out.log2_diff_max_min_luma_transform_block_size =
            read_ue_u32(r, "log2_diff_max_min_luma_transform_block_size")?;
        out.max_transform_hierarchy_depth_inter =
            read_ue_u32(r, "max_transform_hierarchy_depth_inter")?;
        out.max_transform_hierarchy_depth_intra =
            read_ue_u32(r, "max_transform_hierarchy_depth_intra")?;
        out.scaling_list_enabled_flag = r.read_flag("scaling_list_enabled_flag")?;
        if out.scaling_list_enabled_flag {
            out.sps_scaling_list_data_present_flag =
                r.read_flag("sps_scaling_list_data_present_flag")?;
            if out.sps_scaling_list_data_present_flag {
                out.scaling_list_data = Some(HevcScalingListData::parse_reader(r)?);
            }
        }
        out.amp_enabled_flag = r.read_flag("amp_enabled_flag")?;
        out.sample_adaptive_offset_enabled_flag =
            r.read_flag("sample_adaptive_offset_enabled_flag")?;
        out.pcm_enabled_flag = r.read_flag("pcm_enabled_flag")?;
        if out.pcm_enabled_flag {
            out.pcm_sample_bit_depth_luma_minus1 = r.read_bits(
                PCM_SAMPLE_BIT_DEPTH_LUMA_MINUS1_BITS,
                "pcm_sample_bit_depth_luma_minus1",
            )? as u8;
            out.pcm_sample_bit_depth_chroma_minus1 = r.read_bits(
                PCM_SAMPLE_BIT_DEPTH_CHROMA_MINUS1_BITS,
                "pcm_sample_bit_depth_chroma_minus1",
            )? as u8;
            out.log2_min_pcm_luma_coding_block_size_minus3 =
                read_ue_u32(r, "log2_min_pcm_luma_coding_block_size_minus3")?;
            out.log2_diff_max_min_pcm_luma_coding_block_size =
                read_ue_u32(r, "log2_diff_max_min_pcm_luma_coding_block_size")?;
            out.pcm_loop_filter_disabled_flag = r.read_flag("pcm_loop_filter_disabled_flag")?;
        }
        out.num_short_term_ref_pic_sets = read_ue_u32(r, "num_short_term_ref_pic_sets")?;
        if out.num_short_term_ref_pic_sets > u32::from(u16::MAX) {
            return Err(Error::InvalidValue(InvalidValue::new(
                "num_short_term_ref_pic_sets",
                u64::from(out.num_short_term_ref_pic_sets),
                "out of range",
            )));
        }
        let num_sets = out.num_short_term_ref_pic_sets as usize;
        for i in 0..num_sets {
            // Parse with a provisional reference count, then recompute the
            // inter-predicted count from the derived sets when one is needed:
            // the count itself is part of the syntax (`used_by_curr_pic_flag`
            // presence), so the reference set's derived count is taken first.
            // `stRpsIdx < num_short_term_ref_pic_sets`: `delta_idx_minus1`
            // is absent, RefRpsIdx = i - 1 (equation 7-59).
            let reference = if i == 0 {
                0
            } else {
                let (s0, s1) =
                    out.st_ref_pic_sets[i - 1].derived_delta(&out.st_ref_pic_sets, i - 1);
                s0.len() + s1.len()
            };
            let set = HevcStRps::parse_reader(r, i, num_sets, reference)?;
            out.st_ref_pic_sets.push(set);
        }
        out.long_term_ref_pics_present_flag = r.read_flag("long_term_ref_pics_present_flag")?;
        if out.long_term_ref_pics_present_flag {
            out.num_long_term_ref_pics_sps = read_ue_u32(r, "num_long_term_ref_pics_sps")?;
            if out.num_long_term_ref_pics_sps > NUM_LONG_TERM_REFS_SPS_MAX {
                return Err(Error::InvalidValue(InvalidValue::new(
                    "num_long_term_ref_pics_sps",
                    u64::from(out.num_long_term_ref_pics_sps),
                    "out of range 0..=32 (H.265 §7.4.3.2.1)",
                )));
            }
            let lsb_bits =
                usize::try_from(out.log2_max_pic_order_cnt_lsb_minus4 + POC_LSB_MINUS4_OFFSET)
                    .unwrap_or(0);
            for _ in 0..out.num_long_term_ref_pics_sps {
                out.lt_ref_pic_poc_lsb_sps
                    .push(r.read_bits(lsb_bits, "lt_ref_pic_poc_lsb_sps")? as u32);
                out.used_by_curr_pic_lt_sps_flag
                    .push(r.read_flag("used_by_curr_pic_lt_sps_flag")?);
            }
        }
        out.sps_temporal_mvp_enabled_flag = r.read_flag("sps_temporal_mvp_enabled_flag")?;
        out.strong_intra_smoothing_enabled_flag =
            r.read_flag("strong_intra_smoothing_enabled_flag")?;
        if r.read_flag("vui_parameters_present_flag")? {
            out.vui = Some(HevcVui::parse_reader(r, out.sps_max_sub_layers_minus1)?);
        }
        out.sps_extension_present_flag = r.read_flag("sps_extension_present_flag")?;
        if out.sps_extension_present_flag {
            out.sps_range_extension_flag = r.read_flag("sps_range_extension_flag")?;
            out.sps_multilayer_extension_flag = r.read_flag("sps_multilayer_extension_flag")?;
            out.sps_3d_extension_flag = r.read_flag("sps_3d_extension_flag")?;
            out.sps_scc_extension_flag = r.read_flag("sps_scc_extension_flag")?;
            out.sps_extension_4bits =
                r.read_bits(SPS_EXTENSION_4BITS_BITS, "sps_extension_4bits")? as u8;
        }
        if out.sps_range_extension_flag {
            out.sps_range_extension = Some(HevcSpsRangeExtension::parse_reader(r)?);
        }
        if out.sps_multilayer_extension_flag
            || out.sps_3d_extension_flag
            || out.sps_scc_extension_flag
        {
            return Err(Error::Unsupported(
                "H.265 SPS multilayer, 3D or screen-content extension",
            ));
        }
        if out.sps_extension_4bits != 0 {
            while r.more_rbsp_data() {
                out.sps_extension_data_flag
                    .push(r.read_flag("sps_extension_data_flag")?);
            }
        }
        out.trailing_zero_bytes = r.expect_trailing_bits("sps_rbsp_trailing_bits")? as u8;
        Ok(out)
    }

    /// The NAL unit of the SPS (type 33).
    pub fn to_nal(&self, layer_id: u8, temporal_id_plus1: u8) -> Result<Vec<u8>> {
        let mut w = RbspWriter::new();
        self.write(&mut w)?;
        Ok(w.nal(&nal_header(SPS_NUT, layer_id, temporal_id_plus1)))
    }

    fn write(&self, w: &mut RbspWriter) -> Result<()> {
        w.bits(
            u64::from(self.sps_video_parameter_set_id),
            SPS_VIDEO_PARAMETER_SET_ID_BITS as u32,
            "sps_video_parameter_set_id",
        )?;
        w.bits(
            u64::from(self.sps_max_sub_layers_minus1),
            SPS_MAX_SUB_LAYERS_MINUS1_BITS as u32,
            "sps_max_sub_layers_minus1",
        )?;
        w.flag(
            self.sps_temporal_id_nesting_flag,
            "sps_temporal_id_nesting_flag",
        )?;
        self.profile_tier_level
            .write(w, true, self.sps_max_sub_layers_minus1)?;
        w.ue(
            u64::from(self.sps_seq_parameter_set_id),
            "sps_seq_parameter_set_id",
        )?;
        w.ue(u64::from(self.chroma_format_idc), "chroma_format_idc")?;
        if self.chroma_format_idc == u32::from(HEVC_CHROMA_FORMAT_IDC_MAX) {
            w.flag(
                self.separate_colour_plane_flag,
                "separate_colour_plane_flag",
            )?;
        }
        w.ue(
            u64::from(self.pic_width_in_luma_samples),
            "pic_width_in_luma_samples",
        )?;
        w.ue(
            u64::from(self.pic_height_in_luma_samples),
            "pic_height_in_luma_samples",
        )?;
        w.flag(self.conformance_window_flag, "conformance_window_flag")?;
        if self.conformance_window_flag {
            w.ue(u64::from(self.conf_win_left_offset), "conf_win_left_offset")?;
            w.ue(
                u64::from(self.conf_win_right_offset),
                "conf_win_right_offset",
            )?;
            w.ue(u64::from(self.conf_win_top_offset), "conf_win_top_offset")?;
            w.ue(
                u64::from(self.conf_win_bottom_offset),
                "conf_win_bottom_offset",
            )?;
        }
        w.ue(
            u64::from(self.bit_depth_luma_minus8),
            "bit_depth_luma_minus8",
        )?;
        w.ue(
            u64::from(self.bit_depth_chroma_minus8),
            "bit_depth_chroma_minus8",
        )?;
        w.ue(
            u64::from(self.log2_max_pic_order_cnt_lsb_minus4),
            "log2_max_pic_order_cnt_lsb_minus4",
        )?;
        w.flag(
            self.sps_sub_layer_ordering_info_present_flag,
            "sps_sub_layer_ordering_info_present_flag",
        )?;
        let first = if self.sps_sub_layer_ordering_info_present_flag {
            0
        } else {
            self.sps_max_sub_layers_minus1
        };
        let count = usize::from(self.sps_max_sub_layers_minus1 - first) + 1;
        if self.sps_max_dec_pic_buffering_minus1.len() != count
            || self.sps_max_num_reorder_pics.len() != count
            || self.sps_max_latency_increase_plus1.len() != count
        {
            return Err(Error::InvalidValue(InvalidValue::new(
                "sps_max_dec_pic_buffering_minus1",
                count as u64,
                "one ordering entry per sub-layer",
            )));
        }
        for i in 0..count {
            w.ue(
                u64::from(self.sps_max_dec_pic_buffering_minus1[i]),
                "sps_max_dec_pic_buffering_minus1",
            )?;
            w.ue(
                u64::from(self.sps_max_num_reorder_pics[i]),
                "sps_max_num_reorder_pics",
            )?;
            w.ue(
                u64::from(self.sps_max_latency_increase_plus1[i]),
                "sps_max_latency_increase_plus1",
            )?;
        }
        w.ue(
            u64::from(self.log2_min_luma_coding_block_size_minus3),
            "log2_min_luma_coding_block_size_minus3",
        )?;
        w.ue(
            u64::from(self.log2_diff_max_min_luma_coding_block_size),
            "log2_diff_max_min_luma_coding_block_size",
        )?;
        w.ue(
            u64::from(self.log2_min_luma_transform_block_size_minus2),
            "log2_min_luma_transform_block_size_minus2",
        )?;
        w.ue(
            u64::from(self.log2_diff_max_min_luma_transform_block_size),
            "log2_diff_max_min_luma_transform_block_size",
        )?;
        w.ue(
            u64::from(self.max_transform_hierarchy_depth_inter),
            "max_transform_hierarchy_depth_inter",
        )?;
        w.ue(
            u64::from(self.max_transform_hierarchy_depth_intra),
            "max_transform_hierarchy_depth_intra",
        )?;
        w.flag(self.scaling_list_enabled_flag, "scaling_list_enabled_flag")?;
        if self.scaling_list_enabled_flag {
            w.flag(
                self.sps_scaling_list_data_present_flag,
                "sps_scaling_list_data_present_flag",
            )?;
            if self.sps_scaling_list_data_present_flag {
                let data = self.scaling_list_data.as_ref().ok_or(Error::InvalidValue(
                    InvalidValue::new(
                        "scaling_list_data",
                        0,
                        "a present scaling list has its data",
                    ),
                ))?;
                data.write(w)?;
            }
        }
        w.flag(self.amp_enabled_flag, "amp_enabled_flag")?;
        w.flag(
            self.sample_adaptive_offset_enabled_flag,
            "sample_adaptive_offset_enabled_flag",
        )?;
        w.flag(self.pcm_enabled_flag, "pcm_enabled_flag")?;
        if self.pcm_enabled_flag {
            w.bits(
                u64::from(self.pcm_sample_bit_depth_luma_minus1),
                PCM_SAMPLE_BIT_DEPTH_LUMA_MINUS1_BITS as u32,
                "pcm_sample_bit_depth_luma_minus1",
            )?;
            w.bits(
                u64::from(self.pcm_sample_bit_depth_chroma_minus1),
                PCM_SAMPLE_BIT_DEPTH_CHROMA_MINUS1_BITS as u32,
                "pcm_sample_bit_depth_chroma_minus1",
            )?;
            w.ue(
                u64::from(self.log2_min_pcm_luma_coding_block_size_minus3),
                "log2_min_pcm_luma_coding_block_size_minus3",
            )?;
            w.ue(
                u64::from(self.log2_diff_max_min_pcm_luma_coding_block_size),
                "log2_diff_max_min_pcm_luma_coding_block_size",
            )?;
            w.flag(
                self.pcm_loop_filter_disabled_flag,
                "pcm_loop_filter_disabled_flag",
            )?;
        }
        w.ue(
            u64::from(self.num_short_term_ref_pic_sets),
            "num_short_term_ref_pic_sets",
        )?;
        if self.st_ref_pic_sets.len() != self.num_short_term_ref_pic_sets as usize {
            return Err(Error::InvalidValue(InvalidValue::new(
                "num_short_term_ref_pic_sets",
                u64::from(self.num_short_term_ref_pic_sets),
                "one set per index",
            )));
        }
        for (i, set) in self.st_ref_pic_sets.iter().enumerate() {
            set.write(w, i, self.num_short_term_ref_pic_sets as usize)?;
        }
        w.flag(
            self.long_term_ref_pics_present_flag,
            "long_term_ref_pics_present_flag",
        )?;
        if self.long_term_ref_pics_present_flag {
            w.ue(
                u64::from(self.num_long_term_ref_pics_sps),
                "num_long_term_ref_pics_sps",
            )?;
            let lsb_bits =
                usize::try_from(self.log2_max_pic_order_cnt_lsb_minus4 + POC_LSB_MINUS4_OFFSET)
                    .unwrap_or(0);
            if self.lt_ref_pic_poc_lsb_sps.len() != self.num_long_term_ref_pics_sps as usize
                || self.used_by_curr_pic_lt_sps_flag.len()
                    != self.num_long_term_ref_pics_sps as usize
            {
                return Err(Error::InvalidValue(InvalidValue::new(
                    "lt_ref_pic_poc_lsb_sps",
                    u64::from(self.num_long_term_ref_pics_sps),
                    "one entry per long-term candidate",
                )));
            }
            for i in 0..self.num_long_term_ref_pics_sps as usize {
                w.bits(
                    u64::from(self.lt_ref_pic_poc_lsb_sps[i]),
                    lsb_bits as u32,
                    "lt_ref_pic_poc_lsb_sps",
                )?;
                w.flag(
                    self.used_by_curr_pic_lt_sps_flag[i],
                    "used_by_curr_pic_lt_sps_flag",
                )?;
            }
        }
        w.flag(
            self.sps_temporal_mvp_enabled_flag,
            "sps_temporal_mvp_enabled_flag",
        )?;
        w.flag(
            self.strong_intra_smoothing_enabled_flag,
            "strong_intra_smoothing_enabled_flag",
        )?;
        w.flag(self.vui.is_some(), "vui_parameters_present_flag")?;
        if let Some(vui) = &self.vui {
            vui.write(w, self.sps_max_sub_layers_minus1)?;
        }
        w.flag(
            self.sps_extension_present_flag,
            "sps_extension_present_flag",
        )?;
        if self.sps_extension_present_flag {
            w.flag(self.sps_range_extension_flag, "sps_range_extension_flag")?;
            w.flag(
                self.sps_multilayer_extension_flag,
                "sps_multilayer_extension_flag",
            )?;
            w.flag(self.sps_3d_extension_flag, "sps_3d_extension_flag")?;
            w.flag(self.sps_scc_extension_flag, "sps_scc_extension_flag")?;
            w.bits(
                u64::from(self.sps_extension_4bits),
                SPS_EXTENSION_4BITS_BITS as u32,
                "sps_extension_4bits",
            )?;
        }
        if self.sps_range_extension_flag {
            let ext = self
                .sps_range_extension
                .as_ref()
                .ok_or(Error::InvalidValue(InvalidValue::new(
                    "sps_range_extension",
                    0,
                    "a present range extension has its flags",
                )))?;
            ext.write(w)?;
        }
        if self.sps_extension_4bits != 0 {
            for &bit in &self.sps_extension_data_flag {
                w.flag(bit, "sps_extension_data_flag")?;
            }
        }
        w.trailing_bits()?;
        w.trailing_zero_bytes(self.trailing_zero_bytes)
    }
}

/// `pps_range_extension()` (§7.3.2.3.2).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct HevcPpsRangeExtension {
    pub(crate) log2_max_transform_skip_block_size_minus2: Option<u32>,
    pub(crate) cross_component_prediction_enabled_flag: bool,
    pub(crate) chroma_qp_offset_list_enabled_flag: bool,
    pub(crate) diff_cu_chroma_qp_offset_depth: u32,
    pub(crate) chroma_qp_offset_list_len_minus1: u32,
    pub(crate) cb_qp_offset_list: Vec<i64>,
    pub(crate) cr_qp_offset_list: Vec<i64>,
    pub(crate) log2_sao_offset_scale_luma: u32,
    pub(crate) log2_sao_offset_scale_chroma: u32,
}

/// `pic_parameter_set_rbsp()` (§7.3.2.3.1), every field.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct HevcPictureParameterSet {
    pub(crate) pps_pic_parameter_set_id: u32,
    pub(crate) pps_seq_parameter_set_id: u32,
    pub(crate) dependent_slice_segments_enabled_flag: bool,
    pub(crate) output_flag_present_flag: bool,
    pub(crate) num_extra_slice_header_bits: u8,
    pub(crate) sign_data_hiding_enabled_flag: bool,
    pub(crate) cabac_init_present_flag: bool,
    pub(crate) num_ref_idx_l0_default_active_minus1: u32,
    pub(crate) num_ref_idx_l1_default_active_minus1: u32,
    pub(crate) init_qp_minus26: i64,
    pub(crate) constrained_intra_pred_flag: bool,
    pub(crate) transform_skip_enabled_flag: bool,
    pub(crate) cu_qp_delta_enabled_flag: bool,
    pub(crate) diff_cu_qp_delta_depth: u32,
    pub(crate) pps_cb_qp_offset: i64,
    pub(crate) pps_cr_qp_offset: i64,
    pub(crate) pps_slice_chroma_qp_offsets_present_flag: bool,
    pub(crate) weighted_pred_flag: bool,
    pub(crate) weighted_bipred_flag: bool,
    pub(crate) transquant_bypass_enabled_flag: bool,
    pub(crate) tiles_enabled_flag: bool,
    pub(crate) entropy_coding_sync_enabled_flag: bool,
    pub(crate) num_tile_columns_minus1: u32,
    pub(crate) num_tile_rows_minus1: u32,
    pub(crate) uniform_spacing_flag: bool,
    pub(crate) column_width_minus1: Vec<u32>,
    pub(crate) row_height_minus1: Vec<u32>,
    pub(crate) loop_filter_across_tiles_enabled_flag: bool,
    pub(crate) pps_loop_filter_across_slices_enabled_flag: bool,
    pub(crate) deblocking_filter_control_present_flag: bool,
    pub(crate) deblocking_filter_override_enabled_flag: bool,
    pub(crate) pps_deblocking_filter_disabled_flag: bool,
    pub(crate) pps_beta_offset_div2: i64,
    pub(crate) pps_tc_offset_div2: i64,
    pub(crate) pps_scaling_list_data_present_flag: bool,
    pub(crate) scaling_list_data: Option<HevcScalingListData>,
    pub(crate) lists_modification_present_flag: bool,
    pub(crate) log2_parallel_merge_level_minus2: u32,
    pub(crate) slice_segment_header_extension_present_flag: bool,
    pub(crate) pps_extension_present_flag: bool,
    pub(crate) pps_range_extension_flag: bool,
    pub(crate) pps_multilayer_extension_flag: bool,
    pub(crate) pps_3d_extension_flag: bool,
    pub(crate) pps_scc_extension_flag: bool,
    pub(crate) pps_extension_4bits: u8,
    pub(crate) pps_range_extension: Option<HevcPpsRangeExtension>,
    pub(crate) pps_extension_data_flag: Vec<bool>,
    pub(crate) trailing_zero_bytes: u8,
}

impl HevcPpsRangeExtension {
    fn parse_reader(r: &mut BitReader, transform_skip_enabled: bool) -> Result<Self> {
        let mut out = Self::default();
        if transform_skip_enabled {
            out.log2_max_transform_skip_block_size_minus2 =
                Some(read_ue_u32(r, "log2_max_transform_skip_block_size_minus2")?);
        }
        out.cross_component_prediction_enabled_flag =
            r.read_flag("cross_component_prediction_enabled_flag")?;
        out.chroma_qp_offset_list_enabled_flag =
            r.read_flag("chroma_qp_offset_list_enabled_flag")?;
        if out.chroma_qp_offset_list_enabled_flag {
            out.diff_cu_chroma_qp_offset_depth = read_ue_u32(r, "diff_cu_chroma_qp_offset_depth")?;
            out.chroma_qp_offset_list_len_minus1 =
                read_ue_u32(r, "chroma_qp_offset_list_len_minus1")?;
            for _ in 0..=out.chroma_qp_offset_list_len_minus1 {
                out.cb_qp_offset_list.push(r.read_se("cb_qp_offset_list")?);
                out.cr_qp_offset_list.push(r.read_se("cr_qp_offset_list")?);
            }
        }
        out.log2_sao_offset_scale_luma = read_ue_u32(r, "log2_sao_offset_scale_luma")?;
        out.log2_sao_offset_scale_chroma = read_ue_u32(r, "log2_sao_offset_scale_chroma")?;
        Ok(out)
    }

    fn write(&self, w: &mut RbspWriter, transform_skip_enabled: bool) -> Result<()> {
        if transform_skip_enabled {
            let v = self
                .log2_max_transform_skip_block_size_minus2
                .ok_or(Error::InvalidValue(InvalidValue::new(
                    "log2_max_transform_skip_block_size_minus2",
                    0,
                    "transform skip enabled needs its block size",
                )))?;
            w.ue(u64::from(v), "log2_max_transform_skip_block_size_minus2")?;
        }
        w.flag(
            self.cross_component_prediction_enabled_flag,
            "cross_component_prediction_enabled_flag",
        )?;
        w.flag(
            self.chroma_qp_offset_list_enabled_flag,
            "chroma_qp_offset_list_enabled_flag",
        )?;
        if self.chroma_qp_offset_list_enabled_flag {
            w.ue(
                u64::from(self.diff_cu_chroma_qp_offset_depth),
                "diff_cu_chroma_qp_offset_depth",
            )?;
            w.ue(
                u64::from(self.chroma_qp_offset_list_len_minus1),
                "chroma_qp_offset_list_len_minus1",
            )?;
            let n = self.chroma_qp_offset_list_len_minus1 as usize + 1;
            if self.cb_qp_offset_list.len() != n || self.cr_qp_offset_list.len() != n {
                return Err(Error::InvalidValue(InvalidValue::new(
                    "cb_qp_offset_list",
                    n as u64,
                    "one entry per chroma QP offset list index",
                )));
            }
            for i in 0..n {
                w.se(self.cb_qp_offset_list[i], "cb_qp_offset_list")?;
                w.se(self.cr_qp_offset_list[i], "cr_qp_offset_list")?;
            }
        }
        w.ue(
            u64::from(self.log2_sao_offset_scale_luma),
            "log2_sao_offset_scale_luma",
        )?;
        w.ue(
            u64::from(self.log2_sao_offset_scale_chroma),
            "log2_sao_offset_scale_chroma",
        )?;
        Ok(())
    }
}

impl HevcPictureParameterSet {
    /// Parse `pic_parameter_set_rbsp()` from a NAL unit (2-byte header included).
    pub fn parse(nal: &[u8]) -> Result<Self> {
        check_nal(nal, PPS_NUT, "H.265 PPS header")?;
        let mut r = BitReader::with_unescape(&nal[NAL_HEADER_LEN..], "H.265 PPS")?;
        Self::parse_reader(&mut r)
    }

    pub(crate) fn parse_reader(r: &mut BitReader) -> Result<Self> {
        let mut out = Self {
            pps_pic_parameter_set_id: read_ue_u32(r, "pps_pic_parameter_set_id")?,
            pps_seq_parameter_set_id: read_ue_u32(r, "pps_seq_parameter_set_id")?,
            dependent_slice_segments_enabled_flag: r
                .read_flag("dependent_slice_segments_enabled_flag")?,
            output_flag_present_flag: r.read_flag("output_flag_present_flag")?,
            num_extra_slice_header_bits: r.read_bits(
                NUM_EXTRA_SLICE_HEADER_BITS_BITS,
                "num_extra_slice_header_bits",
            )? as u8,
            sign_data_hiding_enabled_flag: r.read_flag("sign_data_hiding_enabled_flag")?,
            cabac_init_present_flag: r.read_flag("cabac_init_present_flag")?,
            num_ref_idx_l0_default_active_minus1: read_ue_u32(
                r,
                "num_ref_idx_l0_default_active_minus1",
            )?,
            num_ref_idx_l1_default_active_minus1: read_ue_u32(
                r,
                "num_ref_idx_l1_default_active_minus1",
            )?,
            init_qp_minus26: r.read_se("init_qp_minus26")?,
            constrained_intra_pred_flag: r.read_flag("constrained_intra_pred_flag")?,
            transform_skip_enabled_flag: r.read_flag("transform_skip_enabled_flag")?,
            cu_qp_delta_enabled_flag: r.read_flag("cu_qp_delta_enabled_flag")?,
            ..Self::default()
        };
        if out.cu_qp_delta_enabled_flag {
            out.diff_cu_qp_delta_depth = read_ue_u32(r, "diff_cu_qp_delta_depth")?;
        }
        out.pps_cb_qp_offset = r.read_se("pps_cb_qp_offset")?;
        out.pps_cr_qp_offset = r.read_se("pps_cr_qp_offset")?;
        out.pps_slice_chroma_qp_offsets_present_flag =
            r.read_flag("pps_slice_chroma_qp_offsets_present_flag")?;
        out.weighted_pred_flag = r.read_flag("weighted_pred_flag")?;
        out.weighted_bipred_flag = r.read_flag("weighted_bipred_flag")?;
        out.transquant_bypass_enabled_flag = r.read_flag("transquant_bypass_enabled_flag")?;
        out.tiles_enabled_flag = r.read_flag("tiles_enabled_flag")?;
        out.entropy_coding_sync_enabled_flag = r.read_flag("entropy_coding_sync_enabled_flag")?;
        if out.tiles_enabled_flag {
            out.num_tile_columns_minus1 = read_ue_u32(r, "num_tile_columns_minus1")?;
            out.num_tile_rows_minus1 = read_ue_u32(r, "num_tile_rows_minus1")?;
            out.uniform_spacing_flag = r.read_flag("uniform_spacing_flag")?;
            if !out.uniform_spacing_flag {
                for _ in 0..out.num_tile_columns_minus1 {
                    out.column_width_minus1
                        .push(read_ue_u32(r, "column_width_minus1")?);
                }
                for _ in 0..out.num_tile_rows_minus1 {
                    out.row_height_minus1
                        .push(read_ue_u32(r, "row_height_minus1")?);
                }
            }
            out.loop_filter_across_tiles_enabled_flag =
                r.read_flag("loop_filter_across_tiles_enabled_flag")?;
        }
        out.pps_loop_filter_across_slices_enabled_flag =
            r.read_flag("pps_loop_filter_across_slices_enabled_flag")?;
        out.deblocking_filter_control_present_flag =
            r.read_flag("deblocking_filter_control_present_flag")?;
        if out.deblocking_filter_control_present_flag {
            out.deblocking_filter_override_enabled_flag =
                r.read_flag("deblocking_filter_override_enabled_flag")?;
            out.pps_deblocking_filter_disabled_flag =
                r.read_flag("pps_deblocking_filter_disabled_flag")?;
            if !out.pps_deblocking_filter_disabled_flag {
                out.pps_beta_offset_div2 = r.read_se("pps_beta_offset_div2")?;
                out.pps_tc_offset_div2 = r.read_se("pps_tc_offset_div2")?;
            }
        }
        out.pps_scaling_list_data_present_flag =
            r.read_flag("pps_scaling_list_data_present_flag")?;
        if out.pps_scaling_list_data_present_flag {
            out.scaling_list_data = Some(HevcScalingListData::parse_reader(r)?);
        }
        out.lists_modification_present_flag = r.read_flag("lists_modification_present_flag")?;
        out.log2_parallel_merge_level_minus2 = read_ue_u32(r, "log2_parallel_merge_level_minus2")?;
        out.slice_segment_header_extension_present_flag =
            r.read_flag("slice_segment_header_extension_present_flag")?;
        out.pps_extension_present_flag = r.read_flag("pps_extension_present_flag")?;
        if out.pps_extension_present_flag {
            out.pps_range_extension_flag = r.read_flag("pps_range_extension_flag")?;
            out.pps_multilayer_extension_flag = r.read_flag("pps_multilayer_extension_flag")?;
            out.pps_3d_extension_flag = r.read_flag("pps_3d_extension_flag")?;
            out.pps_scc_extension_flag = r.read_flag("pps_scc_extension_flag")?;
            out.pps_extension_4bits =
                r.read_bits(PPS_EXTENSION_4BITS_BITS, "pps_extension_4bits")? as u8;
        }
        if out.pps_range_extension_flag {
            out.pps_range_extension = Some(HevcPpsRangeExtension::parse_reader(
                r,
                out.transform_skip_enabled_flag,
            )?);
        }
        if out.pps_multilayer_extension_flag
            || out.pps_3d_extension_flag
            || out.pps_scc_extension_flag
        {
            return Err(Error::Unsupported(
                "H.265 PPS multilayer, 3D or screen-content extension",
            ));
        }
        if out.pps_extension_4bits != 0 {
            while r.more_rbsp_data() {
                out.pps_extension_data_flag
                    .push(r.read_flag("pps_extension_data_flag")?);
            }
        }
        out.trailing_zero_bytes = r.expect_trailing_bits("pps_rbsp_trailing_bits")? as u8;
        Ok(out)
    }

    /// The NAL unit of the PPS (type 34).
    pub fn to_nal(&self, layer_id: u8, temporal_id_plus1: u8) -> Result<Vec<u8>> {
        let mut w = RbspWriter::new();
        self.write(&mut w)?;
        Ok(w.nal(&nal_header(PPS_NUT, layer_id, temporal_id_plus1)))
    }

    fn write(&self, w: &mut RbspWriter) -> Result<()> {
        w.ue(
            u64::from(self.pps_pic_parameter_set_id),
            "pps_pic_parameter_set_id",
        )?;
        w.ue(
            u64::from(self.pps_seq_parameter_set_id),
            "pps_seq_parameter_set_id",
        )?;
        w.flag(
            self.dependent_slice_segments_enabled_flag,
            "dependent_slice_segments_enabled_flag",
        )?;
        w.flag(self.output_flag_present_flag, "output_flag_present_flag")?;
        w.bits(
            u64::from(self.num_extra_slice_header_bits),
            NUM_EXTRA_SLICE_HEADER_BITS_BITS as u32,
            "num_extra_slice_header_bits",
        )?;
        w.flag(
            self.sign_data_hiding_enabled_flag,
            "sign_data_hiding_enabled_flag",
        )?;
        w.flag(self.cabac_init_present_flag, "cabac_init_present_flag")?;
        w.ue(
            u64::from(self.num_ref_idx_l0_default_active_minus1),
            "num_ref_idx_l0_default_active_minus1",
        )?;
        w.ue(
            u64::from(self.num_ref_idx_l1_default_active_minus1),
            "num_ref_idx_l1_default_active_minus1",
        )?;
        w.se(self.init_qp_minus26, "init_qp_minus26")?;
        w.flag(
            self.constrained_intra_pred_flag,
            "constrained_intra_pred_flag",
        )?;
        w.flag(
            self.transform_skip_enabled_flag,
            "transform_skip_enabled_flag",
        )?;
        w.flag(self.cu_qp_delta_enabled_flag, "cu_qp_delta_enabled_flag")?;
        if self.cu_qp_delta_enabled_flag {
            w.ue(
                u64::from(self.diff_cu_qp_delta_depth),
                "diff_cu_qp_delta_depth",
            )?;
        }
        w.se(self.pps_cb_qp_offset, "pps_cb_qp_offset")?;
        w.se(self.pps_cr_qp_offset, "pps_cr_qp_offset")?;
        w.flag(
            self.pps_slice_chroma_qp_offsets_present_flag,
            "pps_slice_chroma_qp_offsets_present_flag",
        )?;
        w.flag(self.weighted_pred_flag, "weighted_pred_flag")?;
        w.flag(self.weighted_bipred_flag, "weighted_bipred_flag")?;
        w.flag(
            self.transquant_bypass_enabled_flag,
            "transquant_bypass_enabled_flag",
        )?;
        w.flag(self.tiles_enabled_flag, "tiles_enabled_flag")?;
        w.flag(
            self.entropy_coding_sync_enabled_flag,
            "entropy_coding_sync_enabled_flag",
        )?;
        if self.tiles_enabled_flag {
            w.ue(
                u64::from(self.num_tile_columns_minus1),
                "num_tile_columns_minus1",
            )?;
            w.ue(u64::from(self.num_tile_rows_minus1), "num_tile_rows_minus1")?;
            w.flag(self.uniform_spacing_flag, "uniform_spacing_flag")?;
            if !self.uniform_spacing_flag {
                if self.column_width_minus1.len() != self.num_tile_columns_minus1 as usize
                    || self.row_height_minus1.len() != self.num_tile_rows_minus1 as usize
                {
                    return Err(Error::InvalidValue(InvalidValue::new(
                        "column_width_minus1",
                        self.num_tile_columns_minus1 as u64,
                        "one width and height per tile column and row",
                    )));
                }
                for &v in &self.column_width_minus1 {
                    w.ue(u64::from(v), "column_width_minus1")?;
                }
                for &v in &self.row_height_minus1 {
                    w.ue(u64::from(v), "row_height_minus1")?;
                }
            }
            w.flag(
                self.loop_filter_across_tiles_enabled_flag,
                "loop_filter_across_tiles_enabled_flag",
            )?;
        }
        w.flag(
            self.pps_loop_filter_across_slices_enabled_flag,
            "pps_loop_filter_across_slices_enabled_flag",
        )?;
        w.flag(
            self.deblocking_filter_control_present_flag,
            "deblocking_filter_control_present_flag",
        )?;
        if self.deblocking_filter_control_present_flag {
            w.flag(
                self.deblocking_filter_override_enabled_flag,
                "deblocking_filter_override_enabled_flag",
            )?;
            w.flag(
                self.pps_deblocking_filter_disabled_flag,
                "pps_deblocking_filter_disabled_flag",
            )?;
            if !self.pps_deblocking_filter_disabled_flag {
                w.se(self.pps_beta_offset_div2, "pps_beta_offset_div2")?;
                w.se(self.pps_tc_offset_div2, "pps_tc_offset_div2")?;
            }
        }
        w.flag(
            self.pps_scaling_list_data_present_flag,
            "pps_scaling_list_data_present_flag",
        )?;
        if self.pps_scaling_list_data_present_flag {
            let data =
                self.scaling_list_data
                    .as_ref()
                    .ok_or(Error::InvalidValue(InvalidValue::new(
                        "scaling_list_data",
                        0,
                        "a present scaling list has its data",
                    )))?;
            data.write(w)?;
        }
        w.flag(
            self.lists_modification_present_flag,
            "lists_modification_present_flag",
        )?;
        w.ue(
            u64::from(self.log2_parallel_merge_level_minus2),
            "log2_parallel_merge_level_minus2",
        )?;
        w.flag(
            self.slice_segment_header_extension_present_flag,
            "slice_segment_header_extension_present_flag",
        )?;
        w.flag(
            self.pps_extension_present_flag,
            "pps_extension_present_flag",
        )?;
        if self.pps_extension_present_flag {
            w.flag(self.pps_range_extension_flag, "pps_range_extension_flag")?;
            w.flag(
                self.pps_multilayer_extension_flag,
                "pps_multilayer_extension_flag",
            )?;
            w.flag(self.pps_3d_extension_flag, "pps_3d_extension_flag")?;
            w.flag(self.pps_scc_extension_flag, "pps_scc_extension_flag")?;
            w.bits(
                u64::from(self.pps_extension_4bits),
                PPS_EXTENSION_4BITS_BITS as u32,
                "pps_extension_4bits",
            )?;
        }
        if self.pps_range_extension_flag {
            let ext = self
                .pps_range_extension
                .as_ref()
                .ok_or(Error::InvalidValue(InvalidValue::new(
                    "pps_range_extension",
                    0,
                    "a present range extension has its fields",
                )))?;
            ext.write(w, self.transform_skip_enabled_flag)?;
        }
        if self.pps_extension_4bits != 0 {
            for &bit in &self.pps_extension_data_flag {
                w.flag(bit, "pps_extension_data_flag")?;
            }
        }
        w.trailing_bits()?;
        w.trailing_zero_bytes(self.trailing_zero_bytes)
    }
}

impl HevcSequenceParameterSet {
    /// `sps_seq_parameter_set_id`.
    pub fn sps_seq_parameter_set_id(&self) -> u32 {
        self.sps_seq_parameter_set_id
    }

    /// `sps_video_parameter_set_id`.
    pub fn sps_video_parameter_set_id(&self) -> u8 {
        self.sps_video_parameter_set_id
    }

    /// The general profile, tier and level fields.
    pub fn profile_tier_level(&self) -> &HevcProfileTierLevel {
        &self.profile_tier_level
    }

    /// The general profile, tier and level fields, for editing.
    pub fn profile_tier_level_mut(&mut self) -> &mut HevcProfileTierLevel {
        &mut self.profile_tier_level
    }

    /// `pic_width_in_luma_samples`.
    pub fn pic_width_in_luma_samples(&self) -> u32 {
        self.pic_width_in_luma_samples
    }

    /// The same SPS with `pic_width_in_luma_samples` set.
    #[must_use]
    pub fn with_pic_width_in_luma_samples(mut self, width: u32) -> Self {
        self.pic_width_in_luma_samples = width;
        self
    }

    /// `pic_height_in_luma_samples`.
    pub fn pic_height_in_luma_samples(&self) -> u32 {
        self.pic_height_in_luma_samples
    }

    /// The same SPS with `pic_height_in_luma_samples` set.
    #[must_use]
    pub fn with_pic_height_in_luma_samples(mut self, height: u32) -> Self {
        self.pic_height_in_luma_samples = height;
        self
    }

    /// `chroma_format_idc`.
    pub fn chroma_format_idc(&self) -> u32 {
        self.chroma_format_idc
    }

    /// `bit_depth_luma_minus8 + 8`.
    pub fn bit_depth_luma(&self) -> u8 {
        self.bit_depth_luma_minus8 as u8 + BIT_DEPTH_OFFSET
    }

    /// `bit_depth_chroma_minus8 + 8`.
    pub fn bit_depth_chroma(&self) -> u8 {
        self.bit_depth_chroma_minus8 as u8 + BIT_DEPTH_OFFSET
    }
}

impl HevcProfileTierLevel {
    /// `general_profile_space`.
    pub fn general_profile_space(&self) -> u8 {
        self.general_profile_space
    }

    /// `general_tier_flag`.
    pub fn general_tier_flag(&self) -> bool {
        self.general_tier_flag
    }

    /// `general_profile_idc`.
    pub fn general_profile_idc(&self) -> u8 {
        self.general_profile_idc
    }

    /// `general_profile_compatibility_flags`.
    pub fn general_profile_compatibility_flags(&self) -> u32 {
        self.general_profile_compatibility_flags
    }

    /// `general_constraint_indicator_flags` (48 bits).
    pub fn general_constraint_indicator_flags(&self) -> u64 {
        self.general_constraint_indicator_flags
    }

    /// `general_level_idc`.
    pub fn general_level_idc(&self) -> u8 {
        self.general_level_idc
    }

    /// The same record with `general_level_idc` set.
    #[must_use]
    pub fn with_general_level_idc(mut self, level_idc: u8) -> Self {
        self.general_level_idc = level_idc;
        self
    }
}

impl HevcPictureParameterSet {
    /// `pps_pic_parameter_set_id`.
    pub fn pps_pic_parameter_set_id(&self) -> u32 {
        self.pps_pic_parameter_set_id
    }

    /// `pps_seq_parameter_set_id`.
    pub fn pps_seq_parameter_set_id(&self) -> u32 {
        self.pps_seq_parameter_set_id
    }

    /// `init_qp_minus26`.
    pub fn init_qp_minus26(&self) -> i64 {
        self.init_qp_minus26
    }

    /// The same PPS with `init_qp_minus26` set.
    #[must_use]
    pub fn with_init_qp_minus26(mut self, qp: i64) -> Self {
        self.init_qp_minus26 = qp;
        self
    }
}

impl HevcVideoParameterSet {
    /// `vps_video_parameter_set_id`.
    pub fn vps_video_parameter_set_id(&self) -> u8 {
        self.vps_video_parameter_set_id
    }

    /// `vps_max_layers_minus1`.
    pub fn vps_max_layers_minus1(&self) -> u8 {
        self.vps_max_layers_minus1
    }

    /// `vps_max_sub_layers_minus1`.
    pub fn vps_max_sub_layers_minus1(&self) -> u8 {
        self.vps_max_sub_layers_minus1
    }
}
