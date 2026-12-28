//! H.264 parameter-set models: `seq_parameter_set_rbsp()` (ITU-T H.264 §7.3.2.1.1,
//! scaling lists §7.3.2.1.1.1, VUI Annex E.1.1, HRD E.1.2) and
//! `pic_parameter_set_rbsp()` (§7.3.2.2), every syntax element kept, with a
//! byte-exact writer.
//!
//! The facts decoder [`crate::sps::decode_avc_sps`] and the PPS slice-header
//! decoder [`crate::slice_header::decode_avc_slice_pps`] read the same model,
//! so there is one reader of the syntax.

use crate::bitreader::BitReader;
use crate::error::{Error, Result};
use crate::ps_writer::RbspWriter;
use alloc::vec::Vec;
use broadcast_core::error::{BufferTooShort, InvalidValue};

/// NAL unit header bits (§7.3.1): `forbidden_zero_bit` (bit 7), `nal_ref_idc`
/// (bits `[6:5]`), `nal_unit_type` (bits `[4:0]`).
const AVC_NAL_FORBIDDEN_SHIFT: u8 = 7;
/// Mask of `forbidden_zero_bit` in the header byte (§7.3.1).
const AVC_NAL_FORBIDDEN_MASK: u8 = 0x80;
/// Shift of `nal_ref_idc` in the header byte (§7.3.1).
const AVC_NAL_REF_IDC_SHIFT: u8 = 5;
/// Mask of `nal_ref_idc` (§7.3.1).
const AVC_NAL_REF_IDC_MASK: u8 = 0x03;
/// `nal_ref_idc` a parameter-set NAL unit carries (§7.4.1): 3, the highest.
const AVC_NAL_REF_IDC_DEFAULT: u8 = 3;
/// Largest `chroma_format_idc` (§7.4.2.1.1: 0..=3).
const CHROMA_FORMAT_IDC_MAX: u8 = 3;
/// Largest `bit_depth_luma_minus8` / `bit_depth_chroma_minus8` (§7.4.2.1.1).
const H264_BIT_DEPTH_MINUS8_MAX: u32 = 6;
/// Scaling lists of a 4:2:0 or 4:2:2 SPS (§7.3.2.1.1).
const SCALING_LISTS_420: usize = 8;
/// Scaling lists of a 4:4:4 SPS (§7.3.2.1.1).
const SCALING_LISTS_444: usize = 12;
/// The lists with 4x4 coefficients (§7.3.2.1.1).
const SCALING_LIST_SMALL_COUNT: usize = 6;
/// Extra lists of a 4:2:0 PPS with `transform_8x8_mode_flag` (§7.3.2.2).
const SCALING_LIST_EXTRA_420: usize = 2;
/// Extra lists of a 4:4:4 PPS with `transform_8x8_mode_flag` (§7.3.2.2).
const SCALING_LIST_EXTRA_444: usize = 6;
/// Coefficients of a 4x4 scaling list (§7.3.2.1.1.1).
const SCALING_LIST_SMALL_LEN: usize = 16;
/// Coefficients of an 8x8 scaling list (§7.3.2.1.1.1).
const SCALING_LIST_LEN: usize = 64;
/// Initial `lastScale`/`nextScale` of a scaling list (§7.3.2.1.1.1).
const SCALING_START_VALUE: i64 = 8;
/// Modulus of the scaling-list recurrence (§7.3.2.1.1.1).
const SCALING_MODULUS: i64 = 256;
/// `aspect_ratio_idc` value of Extended_SAR (§E.1.1).
const EXTENDED_SAR_IDC: u8 = 255;
/// Largest `num_ref_frames_in_pic_order_cnt_cycle` (§7.4.2.1).
const POC_CYCLE_MAX: u32 = 255;

// Field widths of the syntax elements, as their descriptors state.
const ASPECT_RATIO_IDC_BITS: usize = 8;
const BIT_RATE_SCALE_BITS: usize = 4;
const COLOUR_PRIMARIES_BITS: usize = 8;
const CONSTRAINT_SET_FLAGS_BITS: usize = 8;
const CPB_REMOVAL_DELAY_LENGTH_MINUS1_BITS: usize = 5;
const CPB_SIZE_SCALE_BITS: usize = 4;
/// Largest `cpb_cnt_minus1` of `hrd_parameters()` (ITU-T H.264 §E.2.2: 0..=31).
const HRD_CPB_CNT_MINUS1_MAX: u32 = 31;
const DPB_OUTPUT_DELAY_LENGTH_MINUS1_BITS: usize = 5;
const INITIAL_CPB_REMOVAL_DELAY_LENGTH_MINUS1_BITS: usize = 5;
const LEVEL_IDC_BITS: usize = 8;
const MATRIX_COEFFICIENTS_BITS: usize = 8;
const NUM_UNITS_IN_TICK_BITS: usize = 32;
const PROFILE_IDC_BITS: usize = 8;
const SAR_HEIGHT_BITS: usize = 16;
const SAR_WIDTH_BITS: usize = 16;
const TIME_OFFSET_LENGTH_BITS: usize = 5;
const TIME_SCALE_BITS: usize = 32;
const TRANSFER_CHARACTERISTICS_BITS: usize = 8;
const VIDEO_FORMAT_BITS: usize = 3;
const WEIGHTED_BIPRED_IDC_BITS: usize = 2;

/// NAL unit type of an SPS (H.264 Table 7-1).
const SPS_NAL_TYPE: u8 = 7;
/// NAL unit type of a PPS (H.264 Table 7-1).
const PPS_NAL_TYPE: u8 = 8;
/// `nal_unit_type` mask of the NAL header byte (H.264 §7.3.1).
const NAL_TYPE_MASK: u8 = 0x1F;
/// Byte width of an H.264 NAL header (§7.3.1).
const NAL_HEADER_LEN: usize = 1;
/// `profile_idc` values whose SPS carries `chroma_format_idc` and friends
/// (§7.3.2.1.1).
const HIGH_PROFILES: [u8; 13] = [100, 110, 122, 244, 44, 83, 86, 118, 128, 138, 139, 134, 135];

/// One `scaling_list( scalingList, sizeOfScalingList, useDefaultScalingMatrixFlag )`
/// (§7.3.2.1.1.1): the `delta_scale` codes as written, and whether the list
/// is the default matrix (first `nextScale` 0).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct AvcScalingList {
    pub(crate) delta_scale: Vec<i64>,
    pub(crate) use_default: bool,
}

/// `hrd_parameters()` (Annex E.1.2).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct AvcHrd {
    pub(crate) cpb_cnt_minus1: u32,
    pub(crate) bit_rate_scale: u8,
    pub(crate) cpb_size_scale: u8,
    pub(crate) entries: Vec<AvcHrdEntry>,
    pub(crate) initial_cpb_removal_delay_length_minus1: u8,
    pub(crate) cpb_removal_delay_length_minus1: u8,
    pub(crate) dpb_output_delay_length_minus1: u8,
    pub(crate) time_offset_length: u8,
}

/// One `SchedSelIdx` entry of `hrd_parameters()`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct AvcHrdEntry {
    pub(crate) bit_rate_value_minus1: u32,
    pub(crate) cpb_size_value_minus1: u32,
    pub(crate) cbr_flag: bool,
}

/// `vui_parameters()` (Annex E.1.1), every field.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct AvcVui {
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
    pub(crate) matrix_coefficients: u8,
    pub(crate) chroma_loc_info_present_flag: bool,
    pub(crate) chroma_sample_loc_type_top_field: u32,
    pub(crate) chroma_sample_loc_type_bottom_field: u32,
    pub(crate) timing_info_present_flag: bool,
    pub(crate) num_units_in_tick: u32,
    pub(crate) time_scale: u32,
    pub(crate) fixed_frame_rate_flag: bool,
    pub(crate) nal_hrd_parameters: Option<AvcHrd>,
    pub(crate) vcl_hrd_parameters: Option<AvcHrd>,
    pub(crate) low_delay_hrd_flag: bool,
    pub(crate) pic_struct_present_flag: bool,
    pub(crate) bitstream_restriction_flag: bool,
    pub(crate) motion_vectors_over_pic_boundaries_flag: bool,
    pub(crate) max_bytes_per_pic_denom: u32,
    pub(crate) max_bits_per_mb_denom: u32,
    pub(crate) log2_max_mv_length_horizontal: u32,
    pub(crate) log2_max_mv_length_vertical: u32,
    pub(crate) max_num_reorder_frames: u32,
    pub(crate) max_dec_frame_buffering: u32,
}

/// `seq_parameter_set_rbsp()` (§7.3.2.1.1), every field.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct AvcSequenceParameterSet {
    pub(crate) forbidden_zero_bit: bool,
    pub(crate) nal_ref_idc: u8,
    pub(crate) profile_idc: u8,
    pub(crate) constraint_flags: u8,
    pub(crate) level_idc: u8,
    pub(crate) seq_parameter_set_id: u32,
    pub(crate) high_profile: bool,
    pub(crate) chroma_format_idc: u32,
    pub(crate) separate_colour_plane_flag: bool,
    pub(crate) bit_depth_luma_minus8: u32,
    pub(crate) bit_depth_chroma_minus8: u32,
    pub(crate) qpprime_y_zero_transform_bypass_flag: bool,
    pub(crate) seq_scaling_matrix_present_flag: bool,
    pub(crate) seq_scaling_list_present_flag: Vec<bool>,
    pub(crate) seq_scaling_lists: Vec<AvcScalingList>,
    pub(crate) log2_max_frame_num_minus4: u32,
    pub(crate) pic_order_cnt_type: u32,
    pub(crate) log2_max_pic_order_cnt_lsb_minus4: u32,
    pub(crate) delta_pic_order_always_zero_flag: bool,
    pub(crate) offset_for_non_ref_pic: i64,
    pub(crate) offset_for_top_to_bottom_field: i64,
    pub(crate) num_ref_frames_in_pic_order_cnt_cycle: u32,
    pub(crate) offset_for_ref_frame: Vec<i64>,
    pub(crate) max_num_ref_frames: u32,
    pub(crate) gaps_in_frame_num_value_allowed_flag: bool,
    pub(crate) pic_width_in_mbs_minus1: u32,
    pub(crate) pic_height_in_map_units_minus1: u32,
    pub(crate) frame_mbs_only_flag: bool,
    pub(crate) mb_adaptive_frame_field_flag: bool,
    pub(crate) direct_8x8_inference_flag: bool,
    pub(crate) frame_cropping_flag: bool,
    pub(crate) frame_crop_left_offset: u32,
    pub(crate) frame_crop_right_offset: u32,
    pub(crate) frame_crop_top_offset: u32,
    pub(crate) frame_crop_bottom_offset: u32,
    pub(crate) vui: Option<AvcVui>,
    pub(crate) trailing_zero_bytes: u8,
    pub(crate) geometry_read: bool,
    pub(crate) vui_complete: bool,
}

impl AvcSequenceParameterSet {
    /// Parse `seq_parameter_set_rbsp()` from a NAL unit (1-byte header included).
    pub fn parse(nal: &[u8]) -> Result<Self> {
        if nal.len() < NAL_HEADER_LEN {
            return Err(Error::BufferTooShort(BufferTooShort::new(
                NAL_HEADER_LEN,
                nal.len(),
                "H.264 SPS header",
            )));
        }
        let nal_type = nal[0] & NAL_TYPE_MASK;
        if nal_type != SPS_NAL_TYPE {
            return Err(Error::InvalidValue(InvalidValue::new(
                "nal_unit_type",
                u64::from(nal_type),
                "not an SPS (7) (H.264 Table 7-1)",
            )));
        }
        let mut r = BitReader::with_unescape(&nal[NAL_HEADER_LEN..], "H.264 SPS")?;
        let mut sps = Self::parse_reader(&mut r)?;
        sps.forbidden_zero_bit = nal[0] & AVC_NAL_FORBIDDEN_MASK != 0;
        sps.nal_ref_idc = (nal[0] >> AVC_NAL_REF_IDC_SHIFT) & AVC_NAL_REF_IDC_MASK;
        Ok(sps)
    }

    /// [`parse`](Self::parse) for the facts decoder, which tolerates a bit
    /// stream that stops early: every field that completed is kept, the missing
    /// ones stay at their default, a partial VUI is kept and the trailing bits
    /// are not required. The NAL header checks are the same as `parse`.
    pub(crate) fn parse_tolerant(nal: &[u8]) -> Result<Self> {
        if nal.len() < NAL_HEADER_LEN {
            return Err(Error::BufferTooShort(BufferTooShort::new(
                NAL_HEADER_LEN,
                nal.len(),
                "H.264 SPS header",
            )));
        }
        let nal_type = nal[0] & NAL_TYPE_MASK;
        if nal_type != SPS_NAL_TYPE {
            return Err(Error::InvalidValue(InvalidValue::new(
                "nal_unit_type",
                u64::from(nal_type),
                "not an SPS (7) (H.264 Table 7-1)",
            )));
        }
        let mut r = BitReader::with_unescape(&nal[NAL_HEADER_LEN..], "H.264 SPS")?;
        let mut sps = Self::parse_reader_tolerant(&mut r)?;
        sps.forbidden_zero_bit = nal[0] & AVC_NAL_FORBIDDEN_MASK != 0;
        sps.nal_ref_idc = (nal[0] >> AVC_NAL_REF_IDC_SHIFT) & AVC_NAL_REF_IDC_MASK;
        Ok(sps)
    }

    fn parse_reader_tolerant(r: &mut BitReader) -> Result<Self> {
        let mut out = Self {
            nal_ref_idc: AVC_NAL_REF_IDC_DEFAULT,
            ..Self::default()
        };
        let complete = Self::parse_reader_into(r, &mut out, true);
        if let Err(error) = complete {
            if !matches!(error, Error::BufferTooShort(_)) {
                return Err(error);
            }
            if !out.geometry_read || out.vui_complete {
                return Err(error);
            }
        }
        Ok(out)
    }

    pub(crate) fn parse_reader(r: &mut BitReader) -> Result<Self> {
        let mut out = Self {
            nal_ref_idc: AVC_NAL_REF_IDC_DEFAULT,
            ..Self::default()
        };
        Self::parse_reader_into(r, &mut out, false)?;
        Ok(out)
    }

    fn parse_reader_into(r: &mut BitReader, out: &mut Self, tolerant: bool) -> Result<()> {
        out.profile_idc = r.read_bits(PROFILE_IDC_BITS, "profile_idc")? as u8;
        out.constraint_flags =
            r.read_bits(CONSTRAINT_SET_FLAGS_BITS, "constraint_set_flags")? as u8;
        out.level_idc = r.read_bits(LEVEL_IDC_BITS, "level_idc")? as u8;
        out.seq_parameter_set_id = read_ue_u32(r, "seq_parameter_set_id")?;
        out.high_profile = HIGH_PROFILES.contains(&out.profile_idc);
        if out.high_profile {
            out.chroma_format_idc = read_ue_u32(r, "chroma_format_idc")?;
            if out.chroma_format_idc > u32::from(CHROMA_FORMAT_IDC_MAX) {
                return Err(Error::InvalidValue(InvalidValue::new(
                    "chroma_format_idc",
                    u64::from(out.chroma_format_idc),
                    "out of range 0..=3 (H.264 §7.4.2.1.1)",
                )));
            }
            if out.chroma_format_idc == u32::from(CHROMA_FORMAT_IDC_MAX) {
                out.separate_colour_plane_flag = r.read_flag("separate_colour_plane_flag")?;
            }
            out.bit_depth_luma_minus8 = read_ue_u32(r, "bit_depth_luma_minus8")?;
            if out.bit_depth_luma_minus8 > H264_BIT_DEPTH_MINUS8_MAX {
                return Err(Error::InvalidValue(InvalidValue::new(
                    "bit_depth_luma_minus8",
                    u64::from(out.bit_depth_luma_minus8),
                    "out of range 0..=6 (H.264 §7.4.2.1.1)",
                )));
            }
            out.bit_depth_chroma_minus8 = read_ue_u32(r, "bit_depth_chroma_minus8")?;
            if out.bit_depth_chroma_minus8 > H264_BIT_DEPTH_MINUS8_MAX {
                return Err(Error::InvalidValue(InvalidValue::new(
                    "bit_depth_chroma_minus8",
                    u64::from(out.bit_depth_chroma_minus8),
                    "out of range 0..=6 (H.264 §7.4.2.1.1)",
                )));
            }
            out.qpprime_y_zero_transform_bypass_flag =
                r.read_flag("qpprime_y_zero_transform_bypass_flag")?;
            out.seq_scaling_matrix_present_flag = r.read_flag("seq_scaling_matrix_present_flag")?;
            if out.seq_scaling_matrix_present_flag {
                let count = if out.chroma_format_idc != u32::from(CHROMA_FORMAT_IDC_MAX) {
                    SCALING_LISTS_420
                } else {
                    SCALING_LISTS_444
                };
                for i in 0..count {
                    let present = r.read_flag("seq_scaling_list_present_flag[i]")?;
                    out.seq_scaling_list_present_flag.push(present);
                    if present {
                        let size = if i < SCALING_LIST_SMALL_COUNT {
                            SCALING_LIST_SMALL_LEN
                        } else {
                            SCALING_LIST_LEN
                        };
                        out.seq_scaling_lists.push(read_scaling_list(r, size)?);
                    }
                }
            }
        } else {
            out.chroma_format_idc = 1;
        }
        out.log2_max_frame_num_minus4 = read_ue_u32(r, "log2_max_frame_num_minus4")?;
        out.pic_order_cnt_type = read_ue_u32(r, "pic_order_cnt_type")?;
        if out.pic_order_cnt_type == 0 {
            out.log2_max_pic_order_cnt_lsb_minus4 =
                read_ue_u32(r, "log2_max_pic_order_cnt_lsb_minus4")?;
        } else if out.pic_order_cnt_type == 1 {
            out.delta_pic_order_always_zero_flag =
                r.read_flag("delta_pic_order_always_zero_flag")?;
            out.offset_for_non_ref_pic = r.read_se("offset_for_non_ref_pic")?;
            out.offset_for_top_to_bottom_field = r.read_se("offset_for_top_to_bottom_field")?;
            out.num_ref_frames_in_pic_order_cnt_cycle =
                read_ue_u32(r, "num_ref_frames_in_pic_order_cnt_cycle")?;
            if out.num_ref_frames_in_pic_order_cnt_cycle > POC_CYCLE_MAX {
                return Err(Error::InvalidValue(InvalidValue::new(
                    "num_ref_frames_in_pic_order_cnt_cycle",
                    u64::from(out.num_ref_frames_in_pic_order_cnt_cycle),
                    "out of range 0..=255 (H.264 §7.4.2.1)",
                )));
            }
            for _ in 0..out.num_ref_frames_in_pic_order_cnt_cycle {
                out.offset_for_ref_frame
                    .push(r.read_se("offset_for_ref_frame")?);
            }
        }
        out.max_num_ref_frames = read_ue_u32(r, "max_num_ref_frames")?;
        out.gaps_in_frame_num_value_allowed_flag =
            r.read_flag("gaps_in_frame_num_value_allowed_flag")?;
        out.pic_width_in_mbs_minus1 = read_ue_u32(r, "pic_width_in_mbs_minus1")?;
        out.pic_height_in_map_units_minus1 = read_ue_u32(r, "pic_height_in_map_units_minus1")?;
        out.frame_mbs_only_flag = r.read_flag("frame_mbs_only_flag")?;
        if !out.frame_mbs_only_flag {
            out.mb_adaptive_frame_field_flag = r.read_flag("mb_adaptive_frame_field_flag")?;
        }
        out.direct_8x8_inference_flag = r.read_flag("direct_8x8_inference_flag")?;
        out.geometry_read = true;
        out.frame_cropping_flag = r.read_flag("frame_cropping_flag")?;
        if out.frame_cropping_flag {
            out.frame_crop_left_offset = read_ue_u32(r, "frame_crop_left_offset")?;
            out.frame_crop_right_offset = read_ue_u32(r, "frame_crop_right_offset")?;
            out.frame_crop_top_offset = read_ue_u32(r, "frame_crop_top_offset")?;
            out.frame_crop_bottom_offset = read_ue_u32(r, "frame_crop_bottom_offset")?;
        }
        if r.read_flag("vui_parameters_present_flag")? {
            if tolerant {
                let start = r.bit_position();
                match AvcVui::parse_reader(r) {
                    Ok(vui) => {
                        out.vui = Some(vui);
                        out.vui_complete = true;
                    }
                    Err(_) => {
                        r.seek(start);
                        out.vui = Some(AvcVui::parse_reader_tolerant(r));
                    }
                }
            } else {
                out.vui = Some(AvcVui::parse_reader(r)?);
                out.vui_complete = true;
            }
        }
        match r.expect_trailing_bits("sps_rbsp_trailing_bits") {
            Ok(zeros) => out.trailing_zero_bytes = zeros as u8,
            Err(error) if tolerant => {
                let _ = error;
            }
            Err(error) => return Err(error),
        }
        Ok(())
    }

    /// The NAL unit of the SPS (the header byte's `nal_ref_idc`, type 7).
    pub fn to_nal(&self) -> Vec<u8> {
        let mut w = RbspWriter::new();
        let _ = self.write(&mut w);
        let header = u8::from(self.forbidden_zero_bit) << AVC_NAL_FORBIDDEN_SHIFT
            | (self.nal_ref_idc & AVC_NAL_REF_IDC_MASK) << AVC_NAL_REF_IDC_SHIFT
            | SPS_NAL_TYPE;
        w.nal(&[header])
    }

    fn write(&self, w: &mut RbspWriter) -> Result<()> {
        w.byte(self.profile_idc, "profile_idc")?;
        w.byte(self.constraint_flags, "constraint_set_flags")?;
        w.byte(self.level_idc, "level_idc")?;
        w.ue(u64::from(self.seq_parameter_set_id), "seq_parameter_set_id")?;
        if self.high_profile {
            w.ue(u64::from(self.chroma_format_idc), "chroma_format_idc")?;
            if self.chroma_format_idc == u32::from(CHROMA_FORMAT_IDC_MAX) {
                w.flag(
                    self.separate_colour_plane_flag,
                    "separate_colour_plane_flag",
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
            w.flag(
                self.qpprime_y_zero_transform_bypass_flag,
                "qpprime_y_zero_transform_bypass_flag",
            )?;
            w.flag(
                self.seq_scaling_matrix_present_flag,
                "seq_scaling_matrix_present_flag",
            )?;
            if self.seq_scaling_matrix_present_flag {
                let count = if self.chroma_format_idc != u32::from(CHROMA_FORMAT_IDC_MAX) {
                    SCALING_LISTS_420
                } else {
                    SCALING_LISTS_444
                };
                if self.seq_scaling_list_present_flag.len() != count {
                    return Err(Error::InvalidValue(InvalidValue::new(
                        "seq_scaling_list_present_flag",
                        self.seq_scaling_list_present_flag.len() as u64,
                        "one flag per scaling list",
                    )));
                }
                let mut list_idx = 0usize;
                for i in 0..count {
                    let present = self.seq_scaling_list_present_flag[i];
                    w.flag(present, "seq_scaling_list_present_flag[i]")?;
                    if present {
                        let list =
                            self.seq_scaling_lists
                                .get(list_idx)
                                .ok_or(Error::InvalidValue(InvalidValue::new(
                                    "seq_scaling_list_present_flag",
                                    list_idx as u64,
                                    "a present list needs its delta codes",
                                )))?;
                        write_scaling_list(
                            w,
                            list,
                            if i < SCALING_LIST_SMALL_COUNT {
                                SCALING_LIST_SMALL_LEN
                            } else {
                                SCALING_LIST_LEN
                            },
                        )?;
                        list_idx += 1;
                    }
                }
            }
        }
        w.ue(
            u64::from(self.log2_max_frame_num_minus4),
            "log2_max_frame_num_minus4",
        )?;
        w.ue(u64::from(self.pic_order_cnt_type), "pic_order_cnt_type")?;
        if self.pic_order_cnt_type == 0 {
            w.ue(
                u64::from(self.log2_max_pic_order_cnt_lsb_minus4),
                "log2_max_pic_order_cnt_lsb_minus4",
            )?;
        } else if self.pic_order_cnt_type == 1 {
            w.flag(
                self.delta_pic_order_always_zero_flag,
                "delta_pic_order_always_zero_flag",
            )?;
            w.se(self.offset_for_non_ref_pic, "offset_for_non_ref_pic")?;
            w.se(
                self.offset_for_top_to_bottom_field,
                "offset_for_top_to_bottom_field",
            )?;
            w.ue(
                u64::from(self.num_ref_frames_in_pic_order_cnt_cycle),
                "num_ref_frames_in_pic_order_cnt_cycle",
            )?;
            if self.offset_for_ref_frame.len()
                != self.num_ref_frames_in_pic_order_cnt_cycle as usize
            {
                return Err(Error::InvalidValue(InvalidValue::new(
                    "offset_for_ref_frame",
                    self.offset_for_ref_frame.len() as u64,
                    "one offset per cycle entry",
                )));
            }
            for &offset in &self.offset_for_ref_frame {
                w.se(offset, "offset_for_ref_frame")?;
            }
        }
        w.ue(u64::from(self.max_num_ref_frames), "max_num_ref_frames")?;
        w.flag(
            self.gaps_in_frame_num_value_allowed_flag,
            "gaps_in_frame_num_value_allowed_flag",
        )?;
        w.ue(
            u64::from(self.pic_width_in_mbs_minus1),
            "pic_width_in_mbs_minus1",
        )?;
        w.ue(
            u64::from(self.pic_height_in_map_units_minus1),
            "pic_height_in_map_units_minus1",
        )?;
        w.flag(self.frame_mbs_only_flag, "frame_mbs_only_flag")?;
        if !self.frame_mbs_only_flag {
            w.flag(
                self.mb_adaptive_frame_field_flag,
                "mb_adaptive_frame_field_flag",
            )?;
        }
        w.flag(self.direct_8x8_inference_flag, "direct_8x8_inference_flag")?;
        w.flag(self.frame_cropping_flag, "frame_cropping_flag")?;
        if self.frame_cropping_flag {
            w.ue(
                u64::from(self.frame_crop_left_offset),
                "frame_crop_left_offset",
            )?;
            w.ue(
                u64::from(self.frame_crop_right_offset),
                "frame_crop_right_offset",
            )?;
            w.ue(
                u64::from(self.frame_crop_top_offset),
                "frame_crop_top_offset",
            )?;
            w.ue(
                u64::from(self.frame_crop_bottom_offset),
                "frame_crop_bottom_offset",
            )?;
        }
        w.flag(self.vui.is_some(), "vui_parameters_present_flag")?;
        if let Some(vui) = &self.vui {
            vui.write(w)?;
        }
        w.trailing_bits()?;
        w.trailing_zero_bytes(self.trailing_zero_bytes)
    }
}

fn read_scaling_list(r: &mut BitReader, size: usize) -> Result<AvcScalingList> {
    let mut list = AvcScalingList::default();
    let mut last_scale: i64 = SCALING_START_VALUE;
    let mut next_scale: i64 = SCALING_START_VALUE;
    for _ in 0..size {
        if next_scale != 0 {
            let delta_scale = r.read_se("delta_scale")?;
            list.delta_scale.push(delta_scale);
            next_scale = (last_scale + delta_scale + SCALING_MODULUS) % SCALING_MODULUS;
            if list.delta_scale.len() == 1 && next_scale == 0 {
                list.use_default = true;
            }
        }
        last_scale = if next_scale == 0 {
            last_scale
        } else {
            next_scale
        };
    }
    Ok(list)
}

fn write_scaling_list(w: &mut RbspWriter, list: &AvcScalingList, size: usize) -> Result<()> {
    let mut last_scale: i64 = SCALING_START_VALUE;
    let mut next_scale: i64 = SCALING_START_VALUE;
    let mut used = 0usize;
    for _ in 0..size {
        if next_scale != 0 {
            let delta_scale =
                *list
                    .delta_scale
                    .get(used)
                    .ok_or(Error::InvalidValue(InvalidValue::new(
                        "delta_scale",
                        used as u64,
                        "a present list needs its delta codes",
                    )))?;
            used += 1;
            w.se(delta_scale, "delta_scale")?;
            next_scale = (last_scale + delta_scale + SCALING_MODULUS) % SCALING_MODULUS;
        }
        last_scale = if next_scale == 0 {
            last_scale
        } else {
            next_scale
        };
    }
    if used != list.delta_scale.len() {
        return Err(Error::InvalidValue(InvalidValue::new(
            "delta_scale",
            list.delta_scale.len() as u64,
            "more delta codes than the scaling list holds",
        )));
    }
    Ok(())
}

impl AvcHrd {
    fn parse_reader(r: &mut BitReader) -> Result<Self> {
        let cpb_cnt_minus1 = read_ue_u32(r, "cpb_cnt_minus1")?;
        if cpb_cnt_minus1 > HRD_CPB_CNT_MINUS1_MAX {
            return Err(Error::InvalidValue(InvalidValue::new(
                "cpb_cnt_minus1",
                u64::from(cpb_cnt_minus1),
                "out of range 0..=31 (H.264 §E.2.2)",
            )));
        }
        let mut out = Self {
            cpb_cnt_minus1,
            bit_rate_scale: r.read_bits(BIT_RATE_SCALE_BITS, "bit_rate_scale")? as u8,
            cpb_size_scale: r.read_bits(CPB_SIZE_SCALE_BITS, "cpb_size_scale")? as u8,
            ..Self::default()
        };
        for _ in 0..=out.cpb_cnt_minus1 {
            out.entries.push(AvcHrdEntry {
                bit_rate_value_minus1: read_ue_u32(r, "bit_rate_value_minus1")?,
                cpb_size_value_minus1: read_ue_u32(r, "cpb_size_value_minus1")?,
                cbr_flag: r.read_flag("cbr_flag")?,
            });
        }
        out.initial_cpb_removal_delay_length_minus1 = r.read_bits(
            INITIAL_CPB_REMOVAL_DELAY_LENGTH_MINUS1_BITS,
            "initial_cpb_removal_delay_length_minus1",
        )? as u8;
        out.cpb_removal_delay_length_minus1 = r.read_bits(
            CPB_REMOVAL_DELAY_LENGTH_MINUS1_BITS,
            "cpb_removal_delay_length_minus1",
        )? as u8;
        out.dpb_output_delay_length_minus1 = r.read_bits(
            DPB_OUTPUT_DELAY_LENGTH_MINUS1_BITS,
            "dpb_output_delay_length_minus1",
        )? as u8;
        out.time_offset_length = r.read_bits(TIME_OFFSET_LENGTH_BITS, "time_offset_length")? as u8;
        Ok(out)
    }

    fn write(&self, w: &mut RbspWriter) -> Result<()> {
        w.ue(u64::from(self.cpb_cnt_minus1), "cpb_cnt_minus1")?;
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
        if self.entries.len() != self.cpb_cnt_minus1 as usize + 1 {
            return Err(Error::InvalidValue(InvalidValue::new(
                "cpb_cnt_minus1",
                u64::from(self.cpb_cnt_minus1),
                "one entry per SchedSelIdx",
            )));
        }
        for entry in &self.entries {
            w.ue(
                u64::from(entry.bit_rate_value_minus1),
                "bit_rate_value_minus1",
            )?;
            w.ue(
                u64::from(entry.cpb_size_value_minus1),
                "cpb_size_value_minus1",
            )?;
            w.flag(entry.cbr_flag, "cbr_flag")?;
        }
        w.bits(
            u64::from(self.initial_cpb_removal_delay_length_minus1),
            INITIAL_CPB_REMOVAL_DELAY_LENGTH_MINUS1_BITS as u32,
            "initial_cpb_removal_delay_length_minus1",
        )?;
        w.bits(
            u64::from(self.cpb_removal_delay_length_minus1),
            CPB_REMOVAL_DELAY_LENGTH_MINUS1_BITS as u32,
            "cpb_removal_delay_length_minus1",
        )?;
        w.bits(
            u64::from(self.dpb_output_delay_length_minus1),
            DPB_OUTPUT_DELAY_LENGTH_MINUS1_BITS as u32,
            "dpb_output_delay_length_minus1",
        )?;
        w.bits(
            u64::from(self.time_offset_length),
            TIME_OFFSET_LENGTH_BITS as u32,
            "time_offset_length",
        )?;
        Ok(())
    }
}

impl AvcVui {
    /// Read `vui_parameters()` tolerating a bit stream that stops early: every
    /// field that completed is kept, the rest stay at their defaults (zero).
    /// The walk stops at the `rbsp_stop_one_bit` of a valid ending.
    pub(crate) fn parse_reader_tolerant(r: &mut BitReader) -> Self {
        let mut out = Self::default();
        let _ = Self::parse_reader_walk(r, &mut out, true);
        out
    }

    pub(crate) fn parse_reader(r: &mut BitReader) -> Result<Self> {
        let mut out = Self::default();
        Self::parse_reader_walk(r, &mut out, false)?;
        Ok(out)
    }

    fn parse_reader_walk(r: &mut BitReader, out: &mut Self, tolerant: bool) -> Result<()> {
        let next = |r: &mut BitReader| -> Result<()> {
            if tolerant && !r.more_rbsp_data() {
                return Err(Error::InvalidInput("VUI ended"));
            }
            Ok(())
        };
        let aspect = (|| -> Result<bool> {
            next(r)?;
            let flag = r.read_flag("aspect_ratio_info_present_flag")?;
            let mut idc = 0u8;
            let mut width = 0u16;
            let mut height = 0u16;
            if flag {
                idc = r.read_bits(ASPECT_RATIO_IDC_BITS, "aspect_ratio_idc")? as u8;
                if idc == EXTENDED_SAR_IDC {
                    width = r.read_bits(SAR_WIDTH_BITS, "sar_width")? as u16;
                    height = r.read_bits(SAR_HEIGHT_BITS, "sar_height")? as u16;
                }
            }
            out.aspect_ratio_info_present_flag = flag;
            out.aspect_ratio_idc = idc;
            out.sar_width = width;
            out.sar_height = height;
            Ok(true)
        })();
        if aspect.is_err() && tolerant {
            return Ok(());
        }
        aspect?;
        let overscan = (|| -> Result<()> {
            next(r)?;
            let flag = r.read_flag("overscan_info_present_flag")?;
            let value = if flag {
                r.read_flag("overscan_appropriate_flag")?
            } else {
                false
            };
            out.overscan_info_present_flag = flag;
            out.overscan_appropriate_flag = value;
            Ok(())
        })();
        if overscan.is_err() && tolerant {
            return Ok(());
        }
        overscan?;
        let video_signal = (|| -> Result<()> {
            next(r)?;
            let flag = r.read_flag("video_signal_type_present_flag")?;
            let mut video_format = 0u8;
            let mut full_range = false;
            let mut colour_flag = false;
            let mut primaries = 0u8;
            let mut transfer = 0u8;
            let mut matrix = 0u8;
            if flag {
                video_format = r.read_bits(VIDEO_FORMAT_BITS, "video_format")? as u8;
                full_range = r.read_flag("video_full_range_flag")?;
                colour_flag = r.read_flag("colour_description_present_flag")?;
                if colour_flag {
                    primaries = r.read_bits(COLOUR_PRIMARIES_BITS, "colour_primaries")? as u8;
                    transfer = r
                        .read_bits(TRANSFER_CHARACTERISTICS_BITS, "transfer_characteristics")?
                        as u8;
                    matrix = r.read_bits(MATRIX_COEFFICIENTS_BITS, "matrix_coefficients")? as u8;
                }
            }
            out.video_signal_type_present_flag = flag;
            out.video_format = video_format;
            out.video_full_range_flag = full_range;
            out.colour_description_present_flag = colour_flag;
            out.colour_primaries = primaries;
            out.transfer_characteristics = transfer;
            out.matrix_coefficients = matrix;
            Ok(())
        })();
        if video_signal.is_err() && tolerant {
            return Ok(());
        }
        video_signal?;
        let chroma_loc = (|| -> Result<()> {
            next(r)?;
            let flag = r.read_flag("chroma_loc_info_present_flag")?;
            let mut top = 0u32;
            let mut bottom = 0u32;
            if flag {
                top = read_ue_u32(r, "chroma_sample_loc_type_top_field")?;
                bottom = read_ue_u32(r, "chroma_sample_loc_type_bottom_field")?;
            }
            out.chroma_loc_info_present_flag = flag;
            out.chroma_sample_loc_type_top_field = top;
            out.chroma_sample_loc_type_bottom_field = bottom;
            Ok(())
        })();
        if chroma_loc.is_err() && tolerant {
            return Ok(());
        }
        chroma_loc?;
        let timing = (|| -> Result<()> {
            next(r)?;
            let flag = r.read_flag("timing_info_present_flag")?;
            let mut num_units = 0u32;
            let mut time_scale = 0u32;
            let mut fixed = false;
            if flag {
                num_units = r.read_bits(NUM_UNITS_IN_TICK_BITS, "num_units_in_tick")? as u32;
                time_scale = r.read_bits(TIME_SCALE_BITS, "time_scale")? as u32;
                fixed = r.read_flag("fixed_frame_rate_flag")?;
            }
            out.timing_info_present_flag = flag;
            out.num_units_in_tick = num_units;
            out.time_scale = time_scale;
            out.fixed_frame_rate_flag = fixed;
            Ok(())
        })();
        if timing.is_err() && tolerant {
            return Ok(());
        }
        timing?;
        let hrd = (|| -> Result<()> {
            next(r)?;
            let nal = if r.read_flag("nal_hrd_parameters_present_flag")? {
                Some(AvcHrd::parse_reader(r)?)
            } else {
                None
            };
            next(r)?;
            let vcl = if r.read_flag("vcl_hrd_parameters_present_flag")? {
                Some(AvcHrd::parse_reader(r)?)
            } else {
                None
            };
            let low_delay = if nal.is_some() || vcl.is_some() {
                next(r)?;
                r.read_flag("low_delay_hrd_flag")?
            } else {
                false
            };
            out.nal_hrd_parameters = nal;
            out.vcl_hrd_parameters = vcl;
            out.low_delay_hrd_flag = low_delay;
            Ok(())
        })();
        if hrd.is_err() && tolerant {
            return Ok(());
        }
        hrd?;
        let pic_struct = (|| -> Result<()> {
            next(r)?;
            out.pic_struct_present_flag = r.read_flag("pic_struct_present_flag")?;
            Ok(())
        })();
        if pic_struct.is_err() && tolerant {
            return Ok(());
        }
        pic_struct?;
        let restriction = (|| -> Result<()> {
            next(r)?;
            let flag = r.read_flag("bitstream_restriction_flag")?;
            let mut mv_over = false;
            let mut max_bytes = 0u32;
            let mut max_bits = 0u32;
            let mut mv_h = 0u32;
            let mut mv_v = 0u32;
            let mut reorder = 0u32;
            let mut buffering = 0u32;
            if flag {
                mv_over = r.read_flag("motion_vectors_over_pic_boundaries_flag")?;
                max_bytes = read_ue_u32(r, "max_bytes_per_pic_denom")?;
                max_bits = read_ue_u32(r, "max_bits_per_mb_denom")?;
                mv_h = read_ue_u32(r, "log2_max_mv_length_horizontal")?;
                mv_v = read_ue_u32(r, "log2_max_mv_length_vertical")?;
                reorder = read_ue_u32(r, "max_num_reorder_frames")?;
                buffering = read_ue_u32(r, "max_dec_frame_buffering")?;
            }
            out.bitstream_restriction_flag = flag;
            out.motion_vectors_over_pic_boundaries_flag = mv_over;
            out.max_bytes_per_pic_denom = max_bytes;
            out.max_bits_per_mb_denom = max_bits;
            out.log2_max_mv_length_horizontal = mv_h;
            out.log2_max_mv_length_vertical = mv_v;
            out.max_num_reorder_frames = reorder;
            out.max_dec_frame_buffering = buffering;
            Ok(())
        })();
        if restriction.is_err() && tolerant {
            return Ok(());
        }
        restriction?;
        Ok(())
    }

    fn write(&self, w: &mut RbspWriter) -> Result<()> {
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
                w.byte(self.matrix_coefficients, "matrix_coefficients")?;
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
        w.flag(self.timing_info_present_flag, "timing_info_present_flag")?;
        if self.timing_info_present_flag {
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
            w.flag(self.fixed_frame_rate_flag, "fixed_frame_rate_flag")?;
        }
        w.flag(
            self.nal_hrd_parameters.is_some(),
            "nal_hrd_parameters_present_flag",
        )?;
        if let Some(hrd) = &self.nal_hrd_parameters {
            hrd.write(w)?;
        }
        w.flag(
            self.vcl_hrd_parameters.is_some(),
            "vcl_hrd_parameters_present_flag",
        )?;
        if let Some(hrd) = &self.vcl_hrd_parameters {
            hrd.write(w)?;
        }
        if self.nal_hrd_parameters.is_some() || self.vcl_hrd_parameters.is_some() {
            w.flag(self.low_delay_hrd_flag, "low_delay_hrd_flag")?;
        }
        w.flag(self.pic_struct_present_flag, "pic_struct_present_flag")?;
        w.flag(
            self.bitstream_restriction_flag,
            "bitstream_restriction_flag",
        )?;
        if self.bitstream_restriction_flag {
            w.flag(
                self.motion_vectors_over_pic_boundaries_flag,
                "motion_vectors_over_pic_boundaries_flag",
            )?;
            w.ue(
                u64::from(self.max_bytes_per_pic_denom),
                "max_bytes_per_pic_denom",
            )?;
            w.ue(
                u64::from(self.max_bits_per_mb_denom),
                "max_bits_per_mb_denom",
            )?;
            w.ue(
                u64::from(self.log2_max_mv_length_horizontal),
                "log2_max_mv_length_horizontal",
            )?;
            w.ue(
                u64::from(self.log2_max_mv_length_vertical),
                "log2_max_mv_length_vertical",
            )?;
            w.ue(
                u64::from(self.max_num_reorder_frames),
                "max_num_reorder_frames",
            )?;
            w.ue(
                u64::from(self.max_dec_frame_buffering),
                "max_dec_frame_buffering",
            )?;
        }
        Ok(())
    }
}

/// `pic_parameter_set_rbsp()` (§7.3.2.2), every field.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct AvcPictureParameterSet {
    pub(crate) forbidden_zero_bit: bool,
    pub(crate) nal_ref_idc: u8,
    pub(crate) pic_parameter_set_id: u32,
    pub(crate) seq_parameter_set_id: u32,
    pub(crate) entropy_coding_mode_flag: bool,
    pub(crate) bottom_field_pic_order_in_frame_present_flag: bool,
    pub(crate) num_slice_groups_minus1: u32,
    pub(crate) slice_group_map_type: Option<u32>,
    pub(crate) run_length_minus1: Vec<u32>,
    pub(crate) top_left: Vec<u32>,
    pub(crate) bottom_right: Vec<u32>,
    pub(crate) slice_group_change_direction_flag: bool,
    pub(crate) slice_group_change_rate_minus1: u32,
    pub(crate) pic_size_in_map_units_minus1: u32,
    pub(crate) slice_group_id: Vec<u32>,
    pub(crate) num_ref_idx_l0_default_active_minus1: u32,
    pub(crate) num_ref_idx_l1_default_active_minus1: u32,
    pub(crate) weighted_pred_flag: bool,
    pub(crate) weighted_bipred_idc: u8,
    pub(crate) pic_init_qp_minus26: i64,
    pub(crate) pic_init_qs_minus26: i64,
    pub(crate) chroma_qp_index_offset: i64,
    pub(crate) deblocking_filter_control_present_flag: bool,
    pub(crate) constrained_intra_pred_flag: bool,
    pub(crate) redundant_pic_cnt_present_flag: bool,
    pub(crate) transform_8x8_mode_flag: bool,
    pub(crate) pic_scaling_matrix_present_flag: bool,
    pub(crate) pic_scaling_list_present_flag: Vec<bool>,
    pub(crate) pic_scaling_lists: Vec<AvcScalingList>,
    pub(crate) second_chroma_qp_index_offset: i64,
    /// Whether the `more_rbsp_data()` extension block (8x8 transform and
    /// scaling lists) is present.
    pub(crate) has_extension: bool,
    /// `slice_group_id` width in bits, from the SPS `chroma_format_idc` and
    /// `num_slice_groups_minus1` (§7.4.2.2).
    pub(crate) slice_group_id_bits: u8,
    pub(crate) trailing_zero_bytes: u8,
}

impl AvcPictureParameterSet {
    /// Parse `pic_parameter_set_rbsp()` from a NAL unit (1-byte header
    /// included). `chroma_format_idc` comes from the SPS the PPS refers to
    /// (1 when the SPS has no high-profile fields).
    pub fn parse(nal: &[u8], chroma_format_idc: u8) -> Result<Self> {
        if nal.len() < NAL_HEADER_LEN {
            return Err(Error::BufferTooShort(BufferTooShort::new(
                NAL_HEADER_LEN,
                nal.len(),
                "H.264 PPS header",
            )));
        }
        let nal_type = nal[0] & NAL_TYPE_MASK;
        if nal_type != PPS_NAL_TYPE {
            return Err(Error::InvalidValue(InvalidValue::new(
                "nal_unit_type",
                u64::from(nal_type),
                "not a PPS (8) (H.264 Table 7-1)",
            )));
        }
        let mut r = BitReader::with_unescape(&nal[NAL_HEADER_LEN..], "H.264 PPS")?;
        let mut pps = Self::parse_reader(&mut r, chroma_format_idc)?;
        pps.forbidden_zero_bit = nal[0] & AVC_NAL_FORBIDDEN_MASK != 0;
        pps.nal_ref_idc = (nal[0] >> AVC_NAL_REF_IDC_SHIFT) & AVC_NAL_REF_IDC_MASK;
        Ok(pps)
    }

    /// [`parse`](Self::parse) when the SPS is not at hand: the extension
    /// list count depends on `chroma_format_idc` only for 4:4:4, so a PPS
    /// with a scaling matrix is tried as 4:2:0 and then as 4:4:4.
    pub fn parse_without_sps(nal: &[u8]) -> Result<Self> {
        match Self::parse(nal, 1) {
            Ok(pps) => Ok(pps),
            Err(first) => match Self::parse(nal, CHROMA_FORMAT_IDC_MAX) {
                Ok(pps) => Ok(pps),
                Err(_) => Err(first),
            },
        }
    }

    pub(crate) fn parse_reader(r: &mut BitReader, chroma_format_idc: u8) -> Result<Self> {
        let mut out = Self {
            nal_ref_idc: AVC_NAL_REF_IDC_DEFAULT,
            pic_parameter_set_id: read_ue_u32(r, "pic_parameter_set_id")?,
            seq_parameter_set_id: read_ue_u32(r, "seq_parameter_set_id")?,
            ..Self::default()
        };
        out.entropy_coding_mode_flag = r.read_flag("entropy_coding_mode_flag")?;
        out.bottom_field_pic_order_in_frame_present_flag =
            r.read_flag("bottom_field_pic_order_in_frame_present_flag")?;
        out.num_slice_groups_minus1 = read_ue_u32(r, "num_slice_groups_minus1")?;
        if out.num_slice_groups_minus1 > 0 {
            let map_type = read_ue_u32(r, "slice_group_map_type")?;
            out.slice_group_map_type = Some(map_type);
            match map_type {
                0 => {
                    for _ in 0..=out.num_slice_groups_minus1 {
                        out.run_length_minus1
                            .push(read_ue_u32(r, "run_length_minus1[iGroup]")?);
                    }
                }
                2 => {
                    for _ in 0..out.num_slice_groups_minus1 {
                        out.top_left.push(read_ue_u32(r, "top_left[iGroup]")?);
                        out.bottom_right
                            .push(read_ue_u32(r, "bottom_right[iGroup]")?);
                    }
                }
                3..=5 => {
                    out.slice_group_change_direction_flag =
                        r.read_flag("slice_group_change_direction_flag")?;
                    out.slice_group_change_rate_minus1 =
                        read_ue_u32(r, "slice_group_change_rate_minus1")?;
                }
                6 => {
                    out.pic_size_in_map_units_minus1 =
                        read_ue_u32(r, "pic_size_in_map_units_minus1")?;
                    let bits = ceil_log2(u64::from(out.num_slice_groups_minus1) + 1);
                    out.slice_group_id_bits = bits;
                    for _ in 0..=out.pic_size_in_map_units_minus1 {
                        out.slice_group_id
                            .push(r.read_bits(usize::from(bits), "slice_group_id")? as u32);
                    }
                }
                _ => {}
            }
        }
        out.num_ref_idx_l0_default_active_minus1 =
            read_ue_u32(r, "num_ref_idx_l0_default_active_minus1")?;
        out.num_ref_idx_l1_default_active_minus1 =
            read_ue_u32(r, "num_ref_idx_l1_default_active_minus1")?;
        out.weighted_pred_flag = r.read_flag("weighted_pred_flag")?;
        out.weighted_bipred_idc =
            r.read_bits(WEIGHTED_BIPRED_IDC_BITS, "weighted_bipred_idc")? as u8;
        out.pic_init_qp_minus26 = r.read_se("pic_init_qp_minus26")?;
        out.pic_init_qs_minus26 = r.read_se("pic_init_qs_minus26")?;
        out.chroma_qp_index_offset = r.read_se("chroma_qp_index_offset")?;
        out.deblocking_filter_control_present_flag =
            r.read_flag("deblocking_filter_control_present_flag")?;
        out.constrained_intra_pred_flag = r.read_flag("constrained_intra_pred_flag")?;
        out.redundant_pic_cnt_present_flag = r.read_flag("redundant_pic_cnt_present_flag")?;
        if r.more_rbsp_data() {
            out.has_extension = true;
            out.transform_8x8_mode_flag = r.read_flag("transform_8x8_mode_flag")?;
            out.pic_scaling_matrix_present_flag = r.read_flag("pic_scaling_matrix_present_flag")?;
            if out.pic_scaling_matrix_present_flag {
                let extra = if chroma_format_idc != CHROMA_FORMAT_IDC_MAX {
                    SCALING_LIST_EXTRA_420
                } else {
                    SCALING_LIST_EXTRA_444
                };
                let count =
                    SCALING_LIST_SMALL_COUNT + extra * usize::from(out.transform_8x8_mode_flag);
                for i in 0..count {
                    let present = r.read_flag("pic_scaling_list_present_flag[i]")?;
                    out.pic_scaling_list_present_flag.push(present);
                    if present {
                        let size = if i < SCALING_LIST_SMALL_COUNT {
                            SCALING_LIST_SMALL_LEN
                        } else {
                            SCALING_LIST_LEN
                        };
                        out.pic_scaling_lists.push(read_scaling_list(r, size)?);
                    }
                }
            }
            out.second_chroma_qp_index_offset = r.read_se("second_chroma_qp_index_offset")?;
        }
        out.trailing_zero_bytes = r.expect_trailing_bits("pps_rbsp_trailing_bits")? as u8;
        Ok(out)
    }

    /// The NAL unit of the PPS (the header byte's `nal_ref_idc`, type 8).
    pub fn to_nal(&self, chroma_format_idc: u8) -> Result<Vec<u8>> {
        let mut w = RbspWriter::new();
        self.write(&mut w, chroma_format_idc)?;
        let header = u8::from(self.forbidden_zero_bit) << AVC_NAL_FORBIDDEN_SHIFT
            | (self.nal_ref_idc & AVC_NAL_REF_IDC_MASK) << AVC_NAL_REF_IDC_SHIFT
            | PPS_NAL_TYPE;
        Ok(w.nal(&[header]))
    }

    fn write(&self, w: &mut RbspWriter, chroma_format_idc: u8) -> Result<()> {
        w.ue(u64::from(self.pic_parameter_set_id), "pic_parameter_set_id")?;
        w.ue(u64::from(self.seq_parameter_set_id), "seq_parameter_set_id")?;
        w.flag(self.entropy_coding_mode_flag, "entropy_coding_mode_flag")?;
        w.flag(
            self.bottom_field_pic_order_in_frame_present_flag,
            "bottom_field_pic_order_in_frame_present_flag",
        )?;
        w.ue(
            u64::from(self.num_slice_groups_minus1),
            "num_slice_groups_minus1",
        )?;
        if self.num_slice_groups_minus1 > 0 {
            let map_type =
                self.slice_group_map_type
                    .ok_or(Error::InvalidValue(InvalidValue::new(
                        "slice_group_map_type",
                        0,
                        "a slice group needs its map type",
                    )))?;
            w.ue(u64::from(map_type), "slice_group_map_type")?;
            match map_type {
                0 => {
                    if self.run_length_minus1.len() != self.num_slice_groups_minus1 as usize + 1 {
                        return Err(Error::InvalidValue(InvalidValue::new(
                            "run_length_minus1",
                            self.run_length_minus1.len() as u64,
                            "one run length per slice group",
                        )));
                    }
                    for &v in &self.run_length_minus1 {
                        w.ue(u64::from(v), "run_length_minus1[iGroup]")?;
                    }
                }
                2 => {
                    let n = self.num_slice_groups_minus1 as usize;
                    if self.top_left.len() != n || self.bottom_right.len() != n {
                        return Err(Error::InvalidValue(InvalidValue::new(
                            "top_left",
                            n as u64,
                            "one rectangle per slice group but the first",
                        )));
                    }
                    for i in 0..n {
                        w.ue(u64::from(self.top_left[i]), "top_left[iGroup]")?;
                        w.ue(u64::from(self.bottom_right[i]), "bottom_right[iGroup]")?;
                    }
                }
                3..=5 => {
                    w.flag(
                        self.slice_group_change_direction_flag,
                        "slice_group_change_direction_flag",
                    )?;
                    w.ue(
                        u64::from(self.slice_group_change_rate_minus1),
                        "slice_group_change_rate_minus1",
                    )?;
                }
                6 => {
                    w.ue(
                        u64::from(self.pic_size_in_map_units_minus1),
                        "pic_size_in_map_units_minus1",
                    )?;
                    let bits = self.slice_group_id_bits;
                    if self.slice_group_id.len() != self.pic_size_in_map_units_minus1 as usize + 1 {
                        return Err(Error::InvalidValue(InvalidValue::new(
                            "slice_group_id",
                            self.slice_group_id.len() as u64,
                            "one id per map unit",
                        )));
                    }
                    for &id in &self.slice_group_id {
                        w.dynamic_bits(u64::from(id), u32::from(bits), "slice_group_id")?;
                    }
                }
                _ => {}
            }
        }
        w.ue(
            u64::from(self.num_ref_idx_l0_default_active_minus1),
            "num_ref_idx_l0_default_active_minus1",
        )?;
        w.ue(
            u64::from(self.num_ref_idx_l1_default_active_minus1),
            "num_ref_idx_l1_default_active_minus1",
        )?;
        w.flag(self.weighted_pred_flag, "weighted_pred_flag")?;
        w.bits(
            u64::from(self.weighted_bipred_idc),
            WEIGHTED_BIPRED_IDC_BITS as u32,
            "weighted_bipred_idc",
        )?;
        w.se(self.pic_init_qp_minus26, "pic_init_qp_minus26")?;
        w.se(self.pic_init_qs_minus26, "pic_init_qs_minus26")?;
        w.se(self.chroma_qp_index_offset, "chroma_qp_index_offset")?;
        w.flag(
            self.deblocking_filter_control_present_flag,
            "deblocking_filter_control_present_flag",
        )?;
        w.flag(
            self.constrained_intra_pred_flag,
            "constrained_intra_pred_flag",
        )?;
        w.flag(
            self.redundant_pic_cnt_present_flag,
            "redundant_pic_cnt_present_flag",
        )?;
        if self.has_extension {
            w.flag(self.transform_8x8_mode_flag, "transform_8x8_mode_flag")?;
            w.flag(
                self.pic_scaling_matrix_present_flag,
                "pic_scaling_matrix_present_flag",
            )?;
            if self.pic_scaling_matrix_present_flag {
                let extra = if chroma_format_idc != CHROMA_FORMAT_IDC_MAX {
                    SCALING_LIST_EXTRA_420
                } else {
                    SCALING_LIST_EXTRA_444
                };
                let count =
                    SCALING_LIST_SMALL_COUNT + extra * usize::from(self.transform_8x8_mode_flag);
                if self.pic_scaling_list_present_flag.len() != count {
                    return Err(Error::InvalidValue(InvalidValue::new(
                        "pic_scaling_list_present_flag",
                        self.pic_scaling_list_present_flag.len() as u64,
                        "one flag per scaling list",
                    )));
                }
                let mut list_idx = 0usize;
                for i in 0..count {
                    let present = self.pic_scaling_list_present_flag[i];
                    w.flag(present, "pic_scaling_list_present_flag[i]")?;
                    if present {
                        let list =
                            self.pic_scaling_lists
                                .get(list_idx)
                                .ok_or(Error::InvalidValue(InvalidValue::new(
                                    "pic_scaling_list_present_flag",
                                    list_idx as u64,
                                    "a present list needs its delta codes",
                                )))?;
                        write_scaling_list(
                            w,
                            list,
                            if i < SCALING_LIST_SMALL_COUNT {
                                SCALING_LIST_SMALL_LEN
                            } else {
                                SCALING_LIST_LEN
                            },
                        )?;
                        list_idx += 1;
                    }
                }
            }
            w.se(
                self.second_chroma_qp_index_offset,
                "second_chroma_qp_index_offset",
            )?;
        }
        w.trailing_bits()?;
        w.trailing_zero_bytes(self.trailing_zero_bytes)
    }
}

/// `Ceil(Log2(n))` for `n >= 1`: the bit width of `slice_group_id[i]`
/// (§7.4.2.2).
fn ceil_log2(n: u64) -> u8 {
    if n <= 1 {
        return 0;
    }
    let bits = u64::BITS - (n - 1).leading_zeros();
    bits as u8
}

fn read_ue_u32(r: &mut BitReader, what: &'static str) -> Result<u32> {
    let value = r.read_ue(what)?;
    u32::try_from(value)
        .map_err(|_| Error::InvalidValue(InvalidValue::new(what, value, "out of the 32-bit range")))
}

impl AvcSequenceParameterSet {
    /// `profile_idc`.
    pub fn profile_idc(&self) -> u8 {
        self.profile_idc
    }

    /// The constraint-flags byte (`constraint_set0..5_flag`, `reserved_zero_2bits`).
    pub fn constraint_flags(&self) -> u8 {
        self.constraint_flags
    }

    /// `level_idc`.
    pub fn level_idc(&self) -> u8 {
        self.level_idc
    }

    /// The same SPS with `level_idc` set to `level_idc`.
    #[must_use]
    pub fn with_level_idc(mut self, level_idc: u8) -> Self {
        self.level_idc = level_idc;
        self
    }

    /// `seq_parameter_set_id`.
    pub fn seq_parameter_set_id(&self) -> u32 {
        self.seq_parameter_set_id
    }

    /// `pic_width_in_mbs_minus1`.
    pub fn pic_width_in_mbs_minus1(&self) -> u32 {
        self.pic_width_in_mbs_minus1
    }

    /// The same SPS with `pic_width_in_mbs_minus1` set.
    #[must_use]
    pub fn with_pic_width_in_mbs_minus1(mut self, width_minus1: u32) -> Self {
        self.pic_width_in_mbs_minus1 = width_minus1;
        self
    }

    /// `pic_height_in_map_units_minus1`.
    pub fn pic_height_in_map_units_minus1(&self) -> u32 {
        self.pic_height_in_map_units_minus1
    }

    /// The same SPS with `pic_height_in_map_units_minus1` set.
    #[must_use]
    pub fn with_pic_height_in_map_units_minus1(mut self, height_minus1: u32) -> Self {
        self.pic_height_in_map_units_minus1 = height_minus1;
        self
    }

    /// `chroma_format_idc` (1 when the high-profile branch is absent).
    pub fn chroma_format_idc(&self) -> u32 {
        self.chroma_format_idc
    }
}

impl AvcPictureParameterSet {
    /// `pic_parameter_set_id`.
    pub fn pic_parameter_set_id(&self) -> u32 {
        self.pic_parameter_set_id
    }

    /// `seq_parameter_set_id`.
    pub fn seq_parameter_set_id(&self) -> u32 {
        self.seq_parameter_set_id
    }

    /// `entropy_coding_mode_flag`.
    pub fn entropy_coding_mode_flag(&self) -> bool {
        self.entropy_coding_mode_flag
    }

    /// The same PPS with `entropy_coding_mode_flag` set.
    #[must_use]
    pub fn with_entropy_coding_mode_flag(mut self, flag: bool) -> Self {
        self.entropy_coding_mode_flag = flag;
        self
    }

    /// `pic_init_qp_minus26`.
    pub fn pic_init_qp_minus26(&self) -> i64 {
        self.pic_init_qp_minus26
    }

    /// The same PPS with `pic_init_qp_minus26` set.
    #[must_use]
    pub fn with_pic_init_qp_minus26(mut self, qp: i64) -> Self {
        self.pic_init_qp_minus26 = qp;
        self
    }
}
