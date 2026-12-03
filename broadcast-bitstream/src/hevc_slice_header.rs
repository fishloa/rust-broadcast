//! H.265 slice segment header length: the PPS fields the header reads and the
//! walk of `slice_segment_header()` (ITU-T H.265 (V11) (01/2026) §7.3.6.1-7.3.6.3,
//! §7.3.2.3.1) through `byte_alignment()`, so a caller learns where
//! `slice_segment_data()` starts. The syntax is transcribed in
//! `private/specs-verified/mpeg/transmux/codec/h265-slice-segment-header.md`; the SPS
//! side is [`crate::sps::HevcSliceSps`], and `st_ref_pic_set()` and
//! `scaling_list_data()` are the readers of [`crate::sps`], shared with the SPS walk.
//!
//! Covered: one layer, no screen-content coding. A PPS or SPS that sets the
//! multilayer, 3D or screen-content extension flag, a NAL unit with a non-zero
//! `nuh_layer_id`, and a NAL unit type that is not a slice segment (0..=9,
//! 16..=21) are [`Error::Unsupported`]: their header syntax is not read.

use crate::bitreader::BitReader;
use crate::error::{Error, Result};
use crate::nal::{HEVC_NAL_HEADER_LEN, HEVC_NAL_TYPE_MASK, HEVC_PPS_NUT, HEVC_SPS_NUT};
use crate::sps::{
    HevcSliceSps, HevcStRps, decode_hevc_slice_sps, read_hevc_scaling_list_data,
    read_hevc_st_ref_pic_set,
};
use alloc::collections::BTreeMap;
use alloc::vec::Vec;
use broadcast_core::error::{BufferTooShort, InvalidValue};

const NAL_TYPE_SHIFT: u8 = 1;
const LAYER_ID_HIGH_MASK: u8 = 0x01;
const LAYER_ID_HIGH_SHIFT: u8 = 5;
const LAYER_ID_LOW_SHIFT: u8 = 3;
const FIRST_IRAP_TYPE: u8 = 16;
const LAST_IRAP_TYPE: u8 = 23;
const LAST_VCL_SLICE_TYPE: u8 = 9;
const LAST_SLICE_TYPE: u8 = 21;
const IDR_W_RADL: u8 = 19;
const IDR_N_LP: u8 = 20;
const SLICE_B: u64 = 0;
const SLICE_P: u64 = 1;
const SLICE_TYPE_MAX: u64 = 2;
const PPS_ID_MAX: u64 = 63;
const SPS_ID_MAX: u64 = 15;
const NUM_EXTRA_SLICE_HEADER_BITS: usize = 3;
const COLOUR_PLANE_ID_BITS: usize = 2;
const NUM_REF_IDX_MINUS1_MAX: u64 = 14;
const MAX_LONG_TERM_ENTRIES: u64 = 32;
const OFFSET_LEN_MAX: u64 = 32;
const CHROMA_COMPONENTS: usize = 2;
const BYTE_BITS: usize = u8::BITS as usize;

/// The PPS fields a slice segment header reads (§7.3.2.3.1).
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct HevcSlicePps {
    pps_id: u8,
    sps_id: u8,
    dependent_slice_segments_enabled: bool,
    output_flag_present: bool,
    num_extra_slice_header_bits: u8,
    cabac_init_present: bool,
    num_ref_idx_l0_default_active_minus1: u64,
    num_ref_idx_l1_default_active_minus1: u64,
    slice_chroma_qp_offsets_present: bool,
    weighted_pred: bool,
    weighted_bipred: bool,
    tiles_enabled: bool,
    entropy_coding_sync_enabled: bool,
    loop_filter_across_slices_enabled: bool,
    deblocking_filter_override_enabled: bool,
    pps_deblocking_filter_disabled: bool,
    lists_modification_present: bool,
    slice_segment_header_extension_present: bool,
    chroma_qp_offset_list_enabled: bool,
    unsupported: Option<&'static str>,
}

macro_rules! accessors {
    ($($name:ident: $ty:ty, $doc:literal;)*) => {
        impl HevcSlicePps {
            $(
                #[doc = $doc]
                #[must_use]
                pub fn $name(&self) -> $ty {
                    self.$name
                }
            )*
        }
    };
}

accessors! {
    pps_id: u8, "`pps_pic_parameter_set_id`.";
    sps_id: u8, "`pps_seq_parameter_set_id`.";
    dependent_slice_segments_enabled: bool, "`dependent_slice_segments_enabled_flag`.";
    output_flag_present: bool, "`output_flag_present_flag`.";
    num_extra_slice_header_bits: u8, "`num_extra_slice_header_bits`.";
    cabac_init_present: bool, "`cabac_init_present_flag`.";
    num_ref_idx_l0_default_active_minus1: u64, "`num_ref_idx_l0_default_active_minus1`.";
    num_ref_idx_l1_default_active_minus1: u64, "`num_ref_idx_l1_default_active_minus1`.";
    slice_chroma_qp_offsets_present: bool, "`pps_slice_chroma_qp_offsets_present_flag`.";
    weighted_pred: bool, "`weighted_pred_flag`.";
    weighted_bipred: bool, "`weighted_bipred_flag`.";
    tiles_enabled: bool, "`tiles_enabled_flag`.";
    entropy_coding_sync_enabled: bool, "`entropy_coding_sync_enabled_flag`.";
    loop_filter_across_slices_enabled: bool, "`pps_loop_filter_across_slices_enabled_flag`.";
    deblocking_filter_override_enabled: bool, "`deblocking_filter_override_enabled_flag`.";
    pps_deblocking_filter_disabled: bool, "`pps_deblocking_filter_disabled_flag`.";
    lists_modification_present: bool, "`lists_modification_present_flag`.";
    slice_segment_header_extension_present: bool, "`slice_segment_header_extension_present_flag`.";
    chroma_qp_offset_list_enabled: bool, "`chroma_qp_offset_list_enabled_flag` (PPS range extension).";
    unsupported: Option<&'static str>, "Why the slice headers of streams with this PPS are not read, when they are not.";
}

/// Decode the slice-header-relevant fields of an H.265 PPS NAL unit (2-byte NAL
/// header included).
pub fn decode_hevc_slice_pps(pps_nal: &[u8]) -> Result<HevcSlicePps> {
    let body = pps_nal.get(HEVC_NAL_HEADER_LEN..).unwrap_or(&[]);
    let mut r = BitReader::with_unescape(body, "H.265 PPS")?;
    let pps_id = r.read_ue("pps_pic_parameter_set_id")?;
    let sps_id = r.read_ue("pps_seq_parameter_set_id")?;
    if pps_id > PPS_ID_MAX || sps_id > SPS_ID_MAX {
        return Err(Error::InvalidValue(InvalidValue::new(
            "pps_pic_parameter_set_id/pps_seq_parameter_set_id",
            pps_id.max(sps_id),
            "out of range (H.265 §7.4.3.3: 0..=63 / 0..=15)",
        )));
    }
    let dependent_slice_segments_enabled = r.read_flag("dependent_slice_segments_enabled_flag")?;
    let output_flag_present = r.read_flag("output_flag_present_flag")?;
    let num_extra_slice_header_bits =
        r.read_bits(NUM_EXTRA_SLICE_HEADER_BITS, "num_extra_slice_header_bits")? as u8;
    r.read_flag("sign_data_hiding_enabled_flag")?;
    let cabac_init_present = r.read_flag("cabac_init_present_flag")?;
    let l0 = r.read_ue("num_ref_idx_l0_default_active_minus1")?;
    let l1 = r.read_ue("num_ref_idx_l1_default_active_minus1")?;
    r.read_se("init_qp_minus26")?;
    r.read_flag("constrained_intra_pred_flag")?;
    let transform_skip_enabled = r.read_flag("transform_skip_enabled_flag")?;
    if r.read_flag("cu_qp_delta_enabled_flag")? {
        r.read_ue("diff_cu_qp_delta_depth")?;
    }
    r.read_se("pps_cb_qp_offset")?;
    r.read_se("pps_cr_qp_offset")?;
    let slice_chroma_qp_offsets_present =
        r.read_flag("pps_slice_chroma_qp_offsets_present_flag")?;
    let weighted_pred = r.read_flag("weighted_pred_flag")?;
    let weighted_bipred = r.read_flag("weighted_bipred_flag")?;
    r.read_flag("transquant_bypass_enabled_flag")?;
    let tiles_enabled = r.read_flag("tiles_enabled_flag")?;
    let entropy_coding_sync_enabled = r.read_flag("entropy_coding_sync_enabled_flag")?;
    if tiles_enabled {
        let columns = r.read_ue("num_tile_columns_minus1")?;
        let rows = r.read_ue("num_tile_rows_minus1")?;
        if !r.read_flag("uniform_spacing_flag")? {
            for _ in 0..columns {
                r.read_ue("column_width_minus1")?;
            }
            for _ in 0..rows {
                r.read_ue("row_height_minus1")?;
            }
        }
        r.read_flag("loop_filter_across_tiles_enabled_flag")?;
    }
    let loop_filter_across_slices_enabled =
        r.read_flag("pps_loop_filter_across_slices_enabled_flag")?;
    let mut deblocking_filter_override_enabled = false;
    let mut pps_deblocking_filter_disabled = false;
    if r.read_flag("deblocking_filter_control_present_flag")? {
        deblocking_filter_override_enabled =
            r.read_flag("deblocking_filter_override_enabled_flag")?;
        pps_deblocking_filter_disabled = r.read_flag("pps_deblocking_filter_disabled_flag")?;
        if !pps_deblocking_filter_disabled {
            r.read_se("pps_beta_offset_div2")?;
            r.read_se("pps_tc_offset_div2")?;
        }
    }
    if r.read_flag("pps_scaling_list_data_present_flag")? {
        read_hevc_scaling_list_data(&mut r)?;
    }
    let lists_modification_present = r.read_flag("lists_modification_present_flag")?;
    r.read_ue("log2_parallel_merge_level_minus2")?;
    let slice_segment_header_extension_present =
        r.read_flag("slice_segment_header_extension_present_flag")?;
    let mut chroma_qp_offset_list_enabled = false;
    let mut unsupported = None;
    if r.read_flag("pps_extension_present_flag")? {
        let range = r.read_flag("pps_range_extension_flag")?;
        let multilayer = r.read_flag("pps_multilayer_extension_flag")?;
        let three_d = r.read_flag("pps_3d_extension_flag")?;
        let scc = r.read_flag("pps_scc_extension_flag")?;
        r.read_bits(U4_BITS, "pps_extension_4bits")?;
        if multilayer || three_d || scc {
            unsupported = Some("H.265 PPS multilayer, 3D or screen-content extension");
        } else if range {
            if transform_skip_enabled {
                r.read_ue("log2_max_transform_skip_block_size_minus2")?;
            }
            r.read_flag("cross_component_prediction_enabled_flag")?;
            chroma_qp_offset_list_enabled = r.read_flag("chroma_qp_offset_list_enabled_flag")?;
        }
    }
    Ok(HevcSlicePps {
        pps_id: pps_id as u8,
        sps_id: sps_id as u8,
        dependent_slice_segments_enabled,
        output_flag_present,
        num_extra_slice_header_bits,
        cabac_init_present,
        num_ref_idx_l0_default_active_minus1: l0,
        num_ref_idx_l1_default_active_minus1: l1,
        slice_chroma_qp_offsets_present,
        weighted_pred,
        weighted_bipred,
        tiles_enabled,
        entropy_coding_sync_enabled,
        loop_filter_across_slices_enabled,
        deblocking_filter_override_enabled,
        pps_deblocking_filter_disabled,
        lists_modification_present,
        slice_segment_header_extension_present,
        chroma_qp_offset_list_enabled,
        unsupported,
    })
}

const U4_BITS: usize = 4;

/// Where the slice segment header of one slice segment NAL ends (through
/// `byte_alignment()`), so `slice_segment_data()` starts at the next byte.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct HevcSliceHeaderLen {
    rbsp_bits: usize,
    nal_bytes: usize,
}

impl HevcSliceHeaderLen {
    /// Bits of the slice segment header in the unescaped RBSP after the
    /// two-byte NAL header, `byte_alignment()` included (a multiple of 8).
    #[must_use]
    pub fn rbsp_bits(&self) -> usize {
        self.rbsp_bits
    }

    /// Bytes of the NAL unit as they stand in the stream (the two-byte NAL
    /// header first, emulation-prevention bytes inside the run counted) that
    /// hold the header; `slice_segment_data()` starts at this offset.
    #[must_use]
    pub fn nal_bytes(&self) -> usize {
        self.nal_bytes
    }
}

fn ceil_log2(n: u64) -> usize {
    let mut bits = 0usize;
    while bits < u64::BITS as usize && (1u64 << bits) < n {
        bits += 1;
    }
    bits
}

/// The length of the slice segment header of one slice segment NAL (2-byte NAL
/// header included) against its SPS and PPS. `max_header_bytes` bounds the NAL
/// bytes read after the NAL header; a header that does not end inside it is
/// [`Error::BufferTooShort`]. Unsupported syntax is [`Error::Unsupported`].
pub fn hevc_slice_header_len(
    nal: &[u8],
    sps: &HevcSliceSps,
    pps: &HevcSlicePps,
    max_header_bytes: usize,
) -> Result<HevcSliceHeaderLen> {
    if nal.len() < HEVC_NAL_HEADER_LEN {
        return Err(Error::BufferTooShort(BufferTooShort::new(
            HEVC_NAL_HEADER_LEN,
            nal.len(),
            "H.265 slice NAL header",
        )));
    }
    let nal_type = (nal[0] >> NAL_TYPE_SHIFT) & HEVC_NAL_TYPE_MASK;
    let layer_id =
        ((nal[0] & LAYER_ID_HIGH_MASK) << LAYER_ID_HIGH_SHIFT) | (nal[1] >> LAYER_ID_LOW_SHIFT);
    if layer_id != 0 {
        return Err(Error::Unsupported(
            "H.265 slice segment of a non-base layer",
        ));
    }
    if nal_type > LAST_SLICE_TYPE || (LAST_VCL_SLICE_TYPE < nal_type && nal_type < FIRST_IRAP_TYPE)
    {
        return Err(Error::Unsupported(
            "H.265 NAL unit type is not a slice segment",
        ));
    }
    if let Some(reason) = sps.unsupported().or(pps.unsupported()) {
        return Err(Error::Unsupported(reason));
    }
    let end = nal
        .len()
        .min(HEVC_NAL_HEADER_LEN.saturating_add(max_header_bytes));
    let mut r =
        BitReader::with_unescape(&nal[HEVC_NAL_HEADER_LEN..end], "H.265 slice segment header")?;
    walk(&mut r, nal_type, sps, pps)?;
    let rbsp_bits = r.bit_position();
    let escaped = crate::rbsp::escaped_len_of_rbsp_prefix(
        &nal[HEVC_NAL_HEADER_LEN..end],
        rbsp_bits / BYTE_BITS,
    )
    .ok_or(Error::InvalidInput(
        "slice header bytes outside the unescaped window",
    ))?;
    Ok(HevcSliceHeaderLen {
        rbsp_bits,
        nal_bytes: HEVC_NAL_HEADER_LEN + escaped,
    })
}

fn walk(r: &mut BitReader, nal_type: u8, sps: &HevcSliceSps, pps: &HevcSlicePps) -> Result<()> {
    let first_slice_segment_in_pic = r.read_flag("first_slice_segment_in_pic_flag")?;
    if (FIRST_IRAP_TYPE..=LAST_IRAP_TYPE).contains(&nal_type) {
        r.read_flag("no_output_of_prior_pics_flag")?;
    }
    let pps_id = r.read_ue("slice_pic_parameter_set_id")?;
    if pps_id != u64::from(pps.pps_id) {
        return Err(Error::InvalidValue(InvalidValue::new(
            "slice_pic_parameter_set_id",
            pps_id,
            "slice refers to a different PPS than the one supplied",
        )));
    }
    let mut dependent = false;
    if !first_slice_segment_in_pic {
        if pps.dependent_slice_segments_enabled {
            dependent = r.read_flag("dependent_slice_segment_flag")?;
        }
        r.read_bits(ceil_log2(sps.pic_size_in_ctbs()), "slice_segment_address")?;
    }
    if !dependent {
        independent_part(r, nal_type, sps, pps)?;
    }
    if pps.tiles_enabled || pps.entropy_coding_sync_enabled {
        let entry_points = r.read_ue("num_entry_point_offsets")?;
        if entry_points > 0 {
            let offset_len = r.read_ue("offset_len_minus1")? + 1;
            if offset_len > OFFSET_LEN_MAX {
                return Err(Error::InvalidValue(InvalidValue::new(
                    "offset_len_minus1",
                    offset_len - 1,
                    "out of range 0..=31 (H.265 §7.4.7.1)",
                )));
            }
            for _ in 0..entry_points {
                r.read_bits(offset_len as usize, "entry_point_offset_minus1")?;
            }
        }
    }
    if pps.slice_segment_header_extension_present {
        let length = r.read_ue("slice_segment_header_extension_length")?;
        for _ in 0..length {
            r.read_bits(BYTE_BITS, "slice_segment_header_extension_data_byte")?;
        }
    }
    if !r.read_flag("byte_alignment_bit_equal_to_one")? {
        return Err(Error::InvalidValue(InvalidValue::new(
            "byte_alignment",
            0,
            "the first bit of byte_alignment() is 1 (H.265 §7.3.2.3)",
        )));
    }
    r.align_to_byte("alignment_bit_equal_to_zero")
}

fn independent_part(
    r: &mut BitReader,
    nal_type: u8,
    sps: &HevcSliceSps,
    pps: &HevcSlicePps,
) -> Result<()> {
    for _ in 0..pps.num_extra_slice_header_bits {
        r.read_flag("slice_reserved_flag")?;
    }
    let slice_type = r.read_ue("slice_type")?;
    if slice_type > SLICE_TYPE_MAX {
        return Err(Error::InvalidValue(InvalidValue::new(
            "slice_type",
            slice_type,
            "out of range 0..=2 (H.265 Table 7-7)",
        )));
    }
    if pps.output_flag_present {
        r.read_flag("pic_output_flag")?;
    }
    if sps.separate_colour_plane() {
        r.read_bits(COLOUR_PLANE_ID_BITS, "colour_plane_id")?;
    }
    let mut pic_total_curr = 0usize;
    let mut temporal_mvp = false;
    if nal_type != IDR_W_RADL && nal_type != IDR_N_LP {
        r.read_bits(
            usize::from(sps.log2_max_poc_lsb()),
            "slice_pic_order_cnt_lsb",
        )?;
        let sets = sps.st_sets();
        let num_sets = sets.len();
        let current: HevcStRps = if !r.read_flag("short_term_ref_pic_set_sps_flag")? {
            read_hevc_st_ref_pic_set(r, num_sets, num_sets, sets)?
        } else {
            let index = if num_sets > 1 {
                r.read_bits(ceil_log2(num_sets as u64), "short_term_ref_pic_set_idx")? as usize
            } else {
                0
            };
            sets.get(index)
                .cloned()
                .ok_or(Error::InvalidValue(InvalidValue::new(
                    "short_term_ref_pic_set_idx",
                    index as u64,
                    "no such candidate short-term RPS (H.265 §7.4.7.1)",
                )))?
        };
        pic_total_curr = current.used_by_curr();
        if sps.long_term_ref_pics_present() {
            pic_total_curr += long_term(r, sps)?;
        }
        if sps.temporal_mvp() {
            temporal_mvp = r.read_flag("slice_temporal_mvp_enabled_flag")?;
        }
    }
    let mut sao_luma = false;
    let mut sao_chroma = false;
    if sps.sample_adaptive_offset() {
        sao_luma = r.read_flag("slice_sao_luma_flag")?;
        if sps.chroma_array_type() != 0 {
            sao_chroma = r.read_flag("slice_sao_chroma_flag")?;
        }
    }
    if slice_type == SLICE_P || slice_type == SLICE_B {
        inter_part(r, slice_type, sps, pps, pic_total_curr, temporal_mvp)?;
    }
    r.read_se("slice_qp_delta")?;
    if pps.slice_chroma_qp_offsets_present {
        r.read_se("slice_cb_qp_offset")?;
        r.read_se("slice_cr_qp_offset")?;
    }
    if pps.chroma_qp_offset_list_enabled {
        r.read_flag("cu_chroma_qp_offset_enabled_flag")?;
    }
    let mut override_flag = false;
    if pps.deblocking_filter_override_enabled {
        override_flag = r.read_flag("deblocking_filter_override_flag")?;
    }
    let mut deblocking_disabled = pps.pps_deblocking_filter_disabled;
    if override_flag {
        deblocking_disabled = r.read_flag("slice_deblocking_filter_disabled_flag")?;
        if !deblocking_disabled {
            r.read_se("slice_beta_offset_div2")?;
            r.read_se("slice_tc_offset_div2")?;
        }
    }
    if pps.loop_filter_across_slices_enabled && (sao_luma || sao_chroma || !deblocking_disabled) {
        r.read_flag("slice_loop_filter_across_slices_enabled_flag")?;
    }
    Ok(())
}

fn long_term(r: &mut BitReader, sps: &HevcSliceSps) -> Result<usize> {
    let num_lt_sps = sps.num_long_term_ref_pics_sps();
    let num_long_term_sps = if num_lt_sps > 0 {
        r.read_ue("num_long_term_sps")?
    } else {
        0
    };
    let num_long_term_pics = r.read_ue("num_long_term_pics")?;
    if num_long_term_sps > num_lt_sps as u64 || num_long_term_pics > MAX_LONG_TERM_ENTRIES {
        return Err(Error::InvalidValue(InvalidValue::new(
            "num_long_term_sps/num_long_term_pics",
            num_long_term_sps.max(num_long_term_pics),
            "out of range (H.265 §7.4.7.1)",
        )));
    }
    let mut used = 0usize;
    for i in 0..num_long_term_sps + num_long_term_pics {
        let used_by_curr = if i < num_long_term_sps {
            let index = if num_lt_sps > 1 {
                r.read_bits(ceil_log2(num_lt_sps as u64), "lt_idx_sps")? as usize
            } else {
                0
            };
            sps.used_by_curr_pic_lt_sps(index)
                .ok_or(Error::InvalidValue(InvalidValue::new(
                    "lt_idx_sps",
                    index as u64,
                    "no such long-term candidate (H.265 §7.4.7.1)",
                )))?
        } else {
            r.read_bits(usize::from(sps.log2_max_poc_lsb()), "poc_lsb_lt")?;
            r.read_flag("used_by_curr_pic_lt_flag")?
        };
        if r.read_flag("delta_poc_msb_present_flag")? {
            r.read_ue("delta_poc_msb_cycle_lt")?;
        }
        used += usize::from(used_by_curr);
    }
    Ok(used)
}

fn inter_part(
    r: &mut BitReader,
    slice_type: u64,
    sps: &HevcSliceSps,
    pps: &HevcSlicePps,
    pic_total_curr: usize,
    temporal_mvp: bool,
) -> Result<()> {
    let is_b = slice_type == SLICE_B;
    let mut l0 = pps.num_ref_idx_l0_default_active_minus1;
    let mut l1 = pps.num_ref_idx_l1_default_active_minus1;
    if r.read_flag("num_ref_idx_active_override_flag")? {
        l0 = r.read_ue("num_ref_idx_l0_active_minus1")?;
        if is_b {
            l1 = r.read_ue("num_ref_idx_l1_active_minus1")?;
        }
    }
    if l0 > NUM_REF_IDX_MINUS1_MAX || (is_b && l1 > NUM_REF_IDX_MINUS1_MAX) {
        return Err(Error::InvalidValue(InvalidValue::new(
            "num_ref_idx_active_minus1",
            l0.max(l1),
            "out of range 0..=14 (H.265 §7.4.7.1)",
        )));
    }
    if pps.lists_modification_present && pic_total_curr > 1 {
        let entry_bits = ceil_log2(pic_total_curr as u64);
        if r.read_flag("ref_pic_list_modification_flag_l0")? {
            for _ in 0..=l0 {
                r.read_bits(entry_bits, "list_entry_l0")?;
            }
        }
        if is_b && r.read_flag("ref_pic_list_modification_flag_l1")? {
            for _ in 0..=l1 {
                r.read_bits(entry_bits, "list_entry_l1")?;
            }
        }
    }
    if is_b {
        r.read_flag("mvd_l1_zero_flag")?;
    }
    if pps.cabac_init_present {
        r.read_flag("cabac_init_flag")?;
    }
    if temporal_mvp {
        let collocated_from_l0 = if is_b {
            r.read_flag("collocated_from_l0_flag")?
        } else {
            true
        };
        if (collocated_from_l0 && l0 > 0) || (!collocated_from_l0 && l1 > 0) {
            r.read_ue("collocated_ref_idx")?;
        }
    }
    if (pps.weighted_pred && !is_b) || (pps.weighted_bipred && is_b) {
        r.read_ue("luma_log2_weight_denom")?;
        let chroma = sps.chroma_array_type() != 0;
        if chroma {
            r.read_se("delta_chroma_log2_weight_denom")?;
        }
        weights(r, chroma, l0)?;
        if is_b {
            weights(r, chroma, l1)?;
        }
    }
    r.read_ue("five_minus_max_num_merge_cand")?;
    Ok(())
}

fn weights(r: &mut BitReader, chroma: bool, num_ref_idx_minus1: u64) -> Result<()> {
    let mut luma = Vec::new();
    for _ in 0..=num_ref_idx_minus1 {
        luma.push(r.read_flag("luma_weight_flag")?);
    }
    let mut chroma_flags = Vec::new();
    if chroma {
        for _ in 0..=num_ref_idx_minus1 {
            chroma_flags.push(r.read_flag("chroma_weight_flag")?);
        }
    }
    for (index, luma_flag) in luma.iter().enumerate() {
        if *luma_flag {
            r.read_se("delta_luma_weight")?;
            r.read_se("luma_offset")?;
        }
        if chroma_flags.get(index).copied().unwrap_or(false) {
            for _ in 0..CHROMA_COMPONENTS {
                r.read_se("delta_chroma_weight")?;
                r.read_se("delta_chroma_offset")?;
            }
        }
    }
    Ok(())
}

/// SPS/PPS cache for locating slice segment headers, fed from the stream's
/// parameter sets.
#[derive(Debug, Clone, Default)]
pub struct HevcParamSets {
    sps: BTreeMap<u8, HevcSliceSps>,
    pps: BTreeMap<u8, HevcSlicePps>,
}

impl HevcParamSets {
    /// An empty cache.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Record an SPS or PPS NAL unit (any other NAL type, or a malformed one, is
    /// ignored; the previous entry for that id is kept on a parse failure).
    pub fn observe_nal(&mut self, nal: &[u8]) {
        let Some(first) = nal.first() else {
            return;
        };
        match (first >> NAL_TYPE_SHIFT) & HEVC_NAL_TYPE_MASK {
            HEVC_SPS_NUT => {
                if let Ok(sps) = decode_hevc_slice_sps(nal) {
                    self.sps.insert(sps.sps_id(), sps);
                }
            }
            HEVC_PPS_NUT => {
                if let Ok(pps) = decode_hevc_slice_pps(nal) {
                    self.pps.insert(pps.pps_id(), pps);
                }
            }
            _ => {}
        }
    }

    /// [`hevc_slice_header_len`] against the cached parameter sets; a slice
    /// whose PPS or SPS has not been observed is [`Error::InvalidInput`].
    pub fn slice_header_len(
        &self,
        nal: &[u8],
        max_header_bytes: usize,
    ) -> Result<HevcSliceHeaderLen> {
        let pps_id = peek_pps_id(nal).ok_or(Error::InvalidInput("slice header has no PPS id"))?;
        let pps = self
            .pps
            .get(&pps_id)
            .ok_or(Error::InvalidInput("slice refers to an unseen PPS"))?;
        let sps = self
            .sps
            .get(&pps.sps_id)
            .ok_or(Error::InvalidInput("slice refers to an unseen SPS"))?;
        hevc_slice_header_len(nal, sps, pps, max_header_bytes)
    }
}

fn peek_pps_id(nal: &[u8]) -> Option<u8> {
    let nal_type = (nal.first()? >> NAL_TYPE_SHIFT) & HEVC_NAL_TYPE_MASK;
    let mut r = BitReader::with_unescape(
        nal.get(HEVC_NAL_HEADER_LEN..)?
            .get(..PEEK_BYTES.min(nal.len() - HEVC_NAL_HEADER_LEN))?,
        "H.265 slice segment header",
    )
    .ok()?;
    r.read_flag("first_slice_segment_in_pic_flag").ok()?;
    if (FIRST_IRAP_TYPE..=LAST_IRAP_TYPE).contains(&nal_type) {
        r.read_flag("no_output_of_prior_pics_flag").ok()?;
    }
    u8::try_from(r.read_ue("slice_pic_parameter_set_id").ok()?).ok()
}

const PEEK_BYTES: usize = 8;
