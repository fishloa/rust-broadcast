//! H.264 slice-header prefix, PPS prefix and field-pair (PAFF) detection —
//! ITU-T H.264 (V15) (08/2024) §7.3.3 (slice header), §7.3.2.2 (PPS), §7.4.1.2.4
//! (first VCL NAL unit of a primary coded picture), §3.35-3.37 (complementary
//! field pairs). The full header walk reads §7.3.3 through the elements before
//! `slice_data()`. Transcription:
//! `private/specs-verified/mpeg/transmux/codec/h264-slice-header-full.md`.
//!
//! Field-coded (PAFF) H.264 is broadcast as one coded picture per *field*, one
//! PES per field. ISO/IEC 14496-15:2017 samples are whole access units, i.e. both
//! fields of a frame ([`AvcFieldInfo::pairs_with`]); the demuxer uses
//! [`AvcParamSets::classify_au`] to find them. Only the entropy-agnostic prefix
//! of the slice header (through `redundant_pic_cnt`) is parsed. MBAFF pictures
//! are *frames* (`field_pic_flag == 0`) and classify as [`AvcPicture::Frame`].

use crate::annexb::iter_annexb_nals;
use crate::bitreader::{BitReader, PPS_PEEK_BYTES, SLICE_PEEK_BYTES};
use crate::error::{Error, Result};
use crate::id_table::IdTable;
use crate::nal::{AVC_NAL_IDR, AVC_NAL_PPS, AVC_NAL_SLICE, AVC_NAL_SPS, NAL_TYPE_MASK};
use crate::sps::{AvcSliceSps, decode_avc_slice_sps, peek_avc_sps_id};
use alloc::vec::Vec;
use broadcast_core::error::{BufferTooShort, InvalidValue};

/// `nal_ref_idc` bits of the NAL header byte.
const NAL_REF_IDC_MASK: u8 = 0x60;
/// Shift of `nal_ref_idc` in the NAL header byte.
const NAL_REF_IDC_SHIFT: u8 = 5;
/// How many NAL bytes (after the header) a slice-header prefix is read from.
/// The prefix is a handful of Exp-Golomb codes; this bounds the unescape copy
/// so a multi-megabyte I slice is not duplicated per access unit.
const SLICE_PREFIX_BYTES: usize = SLICE_PEEK_BYTES;
/// Bits of `colour_plane_id` (§7.3.3).
const COLOUR_PLANE_ID_BITS: usize = 2;
/// Largest `pic_parameter_set_id` (§7.4.2.2).
const PPS_ID_MAX: u64 = 255;
/// Largest `seq_parameter_set_id` (§7.4.2.2).
const SPS_ID_MAX: u64 = 31;
/// Largest `num_slice_groups_minus1` (§7.4.2.2).
const NUM_SLICE_GROUPS_MINUS1_MAX: u64 = 7;
/// Bits of `weighted_bipred_idc` (§7.3.2.2).
const WEIGHTED_BIPRED_IDC_BITS: usize = 2;
/// Entries of `delta_pic_order_cnt[]` (§7.4.1.2.4).
const DELTA_PIC_ORDER_CNT_LEN: usize = 2;
/// Largest `slice_type` (Table 7-6).
const SLICE_TYPE_MAX: u64 = 9;

/// `slice_type % 5` classes (Table 7-6).
const SLICE_TYPE_CLASSES: u64 = 5;
const SLICE_P: u8 = 0;
const SLICE_B: u8 = 1;
const SLICE_I: u8 = 2;
const SLICE_SP: u8 = 3;
const SLICE_SI: u8 = 4;
/// Largest `num_ref_idx_lX_active_minus1` of a frame and of a field (§7.4.3).
const NUM_REF_IDX_MINUS1_MAX_FRAME: u64 = 15;
const NUM_REF_IDX_MINUS1_MAX_FIELD: u64 = 31;
/// `weighted_bipred_idc` value selecting explicit weights (§7.4.2.2).
const WEIGHTED_BIPRED_EXPLICIT: u8 = 1;
/// `disable_deblocking_filter_idc` value that omits the offsets (§7.4.3).
const DEBLOCKING_FILTER_DISABLED: u64 = 1;
/// `slice_group_map_type` values 3..=5 carry `slice_group_change_cycle`.
const SLICE_GROUP_MAP_TYPE_CHANGING: u64 = 3;
const SLICE_GROUP_MAP_TYPE_CHANGING_LAST: u64 = 5;
/// Chroma components with explicit weights (`Cb`, `Cr`).
const CHROMA_COMPONENTS: usize = 2;
/// `modification_of_pic_nums_idc` values (Table 7-7).
const MODIFICATION_SHORT_TERM_SUB: u64 = 0;
const MODIFICATION_SHORT_TERM_ADD: u64 = 1;
const MODIFICATION_LONG_TERM: u64 = 2;
const MODIFICATION_END: u64 = 3;
/// `memory_management_control_operation` values (Table 7-9).
const MMCO_END: u64 = 0;
const MMCO_UNMARK_SHORT_TERM: u64 = 1;
const MMCO_UNMARK_LONG_TERM: u64 = 2;
const MMCO_SHORT_TO_LONG: u64 = 3;
const MMCO_MAX_LONG_TERM_IDX: u64 = 4;
const MMCO_CLEAR_ALL: u64 = 5;
const MMCO_CURRENT_TO_LONG: u64 = 6;
/// `nal_unit_type` values with their own slice header syntax.
const AVC_NAL_PARTITION_A: u8 = 2;
const AVC_NAL_PARTITION_C: u8 = 4;
const AVC_NAL_SLICE_EXT: u8 = 20;
const AVC_NAL_SLICE_EXT_3D: u8 = 21;

/// The PPS fields a slice-header parser needs (§7.3.2.2).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct AvcSlicePps {
    pps_id: u8,
    sps_id: u8,
    entropy_coding_mode: bool,
    bottom_field_pic_order_in_frame_present: bool,
    redundant_pic_cnt_present: bool,
    num_slice_groups_minus1: u8,
    slice_group_map_type: u64,
    slice_group_change_rate: u64,
    num_ref_idx_l0_default_active_minus1: u64,
    num_ref_idx_l1_default_active_minus1: u64,
    weighted_pred: bool,
    weighted_bipred_idc: u8,
    deblocking_filter_control_present: bool,
}

impl AvcSlicePps {
    /// `pic_parameter_set_id`.
    #[must_use]
    pub fn pps_id(&self) -> u8 {
        self.pps_id
    }

    /// `seq_parameter_set_id`.
    #[must_use]
    pub fn sps_id(&self) -> u8 {
        self.sps_id
    }

    /// `entropy_coding_mode_flag`.
    #[must_use]
    pub fn entropy_coding_mode(&self) -> bool {
        self.entropy_coding_mode
    }

    /// `bottom_field_pic_order_in_frame_present_flag`.
    #[must_use]
    pub fn bottom_field_pic_order_in_frame_present(&self) -> bool {
        self.bottom_field_pic_order_in_frame_present
    }

    /// `redundant_pic_cnt_present_flag`.
    #[must_use]
    pub fn redundant_pic_cnt_present(&self) -> bool {
        self.redundant_pic_cnt_present
    }

    /// `num_slice_groups_minus1`.
    #[must_use]
    pub fn num_slice_groups_minus1(&self) -> u8 {
        self.num_slice_groups_minus1
    }

    /// `slice_group_map_type` (0 when there is one slice group).
    #[must_use]
    pub fn slice_group_map_type(&self) -> u64 {
        self.slice_group_map_type
    }

    /// `SliceGroupChangeRate` (`slice_group_change_rate_minus1 + 1`; 1 when the map type does not carry it).
    #[must_use]
    pub fn slice_group_change_rate(&self) -> u64 {
        self.slice_group_change_rate
    }

    /// `num_ref_idx_l0_default_active_minus1`.
    #[must_use]
    pub fn num_ref_idx_l0_default_active_minus1(&self) -> u64 {
        self.num_ref_idx_l0_default_active_minus1
    }

    /// `num_ref_idx_l1_default_active_minus1`.
    #[must_use]
    pub fn num_ref_idx_l1_default_active_minus1(&self) -> u64 {
        self.num_ref_idx_l1_default_active_minus1
    }

    /// `weighted_pred_flag`.
    #[must_use]
    pub fn weighted_pred(&self) -> bool {
        self.weighted_pred
    }

    /// `weighted_bipred_idc`.
    #[must_use]
    pub fn weighted_bipred_idc(&self) -> u8 {
        self.weighted_bipred_idc
    }

    /// `deblocking_filter_control_present_flag`.
    #[must_use]
    pub fn deblocking_filter_control_present(&self) -> bool {
        self.deblocking_filter_control_present
    }
}

/// Decode the slice-header-relevant prefix of a PPS NAL unit (1-byte NAL
/// header included), walking the slice-group syntax to reach
/// `redundant_pic_cnt_present_flag` (§7.3.2.2).
pub fn decode_avc_slice_pps(pps_nal: &[u8]) -> Result<AvcSlicePps> {
    let body = pps_nal.get(1..).unwrap_or(&[]);
    let mut r = BitReader::with_unescape(body, "H.264 PPS")?;
    let pps_id = r.read_ue("pic_parameter_set_id")?;
    let sps_id = r.read_ue("seq_parameter_set_id")?;
    if pps_id > PPS_ID_MAX || sps_id > SPS_ID_MAX {
        return Err(Error::InvalidValue(InvalidValue::new(
            "pic_parameter_set_id/seq_parameter_set_id",
            pps_id.max(sps_id),
            "out of range (H.264 §7.4.2.2: 0..=255 / 0..=31)",
        )));
    }
    let entropy_coding_mode = r.read_flag("entropy_coding_mode_flag")?;
    let bottom_field_pic_order_in_frame_present =
        r.read_flag("bottom_field_pic_order_in_frame_present_flag")?;
    let num_slice_groups_minus1 = r.read_ue("num_slice_groups_minus1")?;
    if num_slice_groups_minus1 > NUM_SLICE_GROUPS_MINUS1_MAX {
        return Err(Error::InvalidValue(InvalidValue::new(
            "num_slice_groups_minus1",
            num_slice_groups_minus1,
            "out of range 0..=7 (H.264 §7.4.2.2)",
        )));
    }
    let mut slice_group_map_type = 0u64;
    let mut slice_group_change_rate = 1u64;
    if num_slice_groups_minus1 > 0 {
        let map_type = r.read_ue("slice_group_map_type")?;
        slice_group_map_type = map_type;
        match map_type {
            0 => {
                for _ in 0..=num_slice_groups_minus1 {
                    r.read_ue("run_length_minus1")?;
                }
            }
            2 => {
                for _ in 0..num_slice_groups_minus1 {
                    r.read_ue("top_left")?;
                    r.read_ue("bottom_right")?;
                }
            }
            3..=5 => {
                r.read_flag("slice_group_change_direction_flag")?;
                slice_group_change_rate = r
                    .read_ue("slice_group_change_rate_minus1")?
                    .saturating_add(1);
            }
            6 => {
                let n = r.read_ue("pic_size_in_map_units_minus1")?;
                // Ceil(Log2(num_slice_groups_minus1 + 1)) bits per id (§7.4.2.2).
                let bits = (num_slice_groups_minus1 + 1)
                    .next_power_of_two()
                    .trailing_zeros();
                for _ in 0..=n {
                    r.read_bits(bits as usize, "slice_group_id")?;
                }
            }
            _ => {}
        }
    }
    let num_ref_idx_l0_default_active_minus1 = r.read_ue("num_ref_idx_l0_default_active_minus1")?;
    let num_ref_idx_l1_default_active_minus1 = r.read_ue("num_ref_idx_l1_default_active_minus1")?;
    let weighted_pred = r.read_flag("weighted_pred_flag")?;
    let weighted_bipred_idc = r.read_bits(WEIGHTED_BIPRED_IDC_BITS, "weighted_bipred_idc")? as u8;
    r.read_se("pic_init_qp_minus26")?;
    r.read_se("pic_init_qs_minus26")?;
    r.read_se("chroma_qp_index_offset")?;
    let deblocking_filter_control_present =
        r.read_flag("deblocking_filter_control_present_flag")?;
    r.read_flag("constrained_intra_pred_flag")?;
    let redundant_pic_cnt_present = r.read_flag("redundant_pic_cnt_present_flag")?;
    Ok(AvcSlicePps {
        pps_id: pps_id as u8,
        sps_id: sps_id as u8,
        entropy_coding_mode,
        bottom_field_pic_order_in_frame_present,
        redundant_pic_cnt_present,
        num_slice_groups_minus1: num_slice_groups_minus1 as u8,
        slice_group_map_type,
        slice_group_change_rate,
        num_ref_idx_l0_default_active_minus1,
        num_ref_idx_l1_default_active_minus1,
        weighted_pred,
        weighted_bipred_idc,
        deblocking_filter_control_present,
    })
}

/// The slice-header prefix of one coded slice NAL (§7.3.3 through
/// `redundant_pic_cnt`), plus the NAL-header facts the §7.4.1.2.4 test uses.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct AvcSliceHeader {
    nal_ref_idc: u8,
    idr: bool,
    first_mb_in_slice: u32,
    slice_type: u8,
    pps_id: u8,
    colour_plane_id: Option<u8>,
    frame_num: u32,
    field_pic_flag: bool,
    bottom_field_flag: bool,
    idr_pic_id: Option<u32>,
    pic_order_cnt_lsb: Option<u32>,
    delta_pic_order_cnt_bottom: i32,
    delta_pic_order_cnt: [i32; DELTA_PIC_ORDER_CNT_LEN],
    redundant_pic_cnt: u32,
}

impl AvcSliceHeader {
    /// `nal_ref_idc` (0 = non-reference).
    #[must_use]
    pub fn nal_ref_idc(&self) -> u8 {
        self.nal_ref_idc
    }

    /// `IdrPicFlag` (`nal_unit_type == 5`).
    #[must_use]
    pub fn idr(&self) -> bool {
        self.idr
    }

    /// `first_mb_in_slice`.
    #[must_use]
    pub fn first_mb_in_slice(&self) -> u32 {
        self.first_mb_in_slice
    }

    /// `slice_type` as coded (0..=9, Table 7-6).
    #[must_use]
    pub fn slice_type(&self) -> u8 {
        self.slice_type
    }

    /// `pic_parameter_set_id`.
    #[must_use]
    pub fn pps_id(&self) -> u8 {
        self.pps_id
    }

    /// `colour_plane_id` (only when `separate_colour_plane_flag`).
    #[must_use]
    pub fn colour_plane_id(&self) -> Option<u8> {
        self.colour_plane_id
    }

    /// `frame_num`.
    #[must_use]
    pub fn frame_num(&self) -> u32 {
        self.frame_num
    }

    /// `field_pic_flag` (inferred `false` when absent).
    #[must_use]
    pub fn field_pic_flag(&self) -> bool {
        self.field_pic_flag
    }

    /// `bottom_field_flag` (inferred `false` when absent).
    #[must_use]
    pub fn bottom_field_flag(&self) -> bool {
        self.bottom_field_flag
    }

    /// `idr_pic_id` (IDR slices only).
    #[must_use]
    pub fn idr_pic_id(&self) -> Option<u32> {
        self.idr_pic_id
    }

    /// `pic_order_cnt_lsb` (POC type 0 only).
    #[must_use]
    pub fn pic_order_cnt_lsb(&self) -> Option<u32> {
        self.pic_order_cnt_lsb
    }

    /// `delta_pic_order_cnt_bottom` (inferred 0).
    #[must_use]
    pub fn delta_pic_order_cnt_bottom(&self) -> i32 {
        self.delta_pic_order_cnt_bottom
    }

    /// `delta_pic_order_cnt[0..=1]` (inferred 0).
    #[must_use]
    pub fn delta_pic_order_cnt(&self) -> [i32; DELTA_PIC_ORDER_CNT_LEN] {
        self.delta_pic_order_cnt
    }

    /// `redundant_pic_cnt` (inferred 0).
    #[must_use]
    pub fn redundant_pic_cnt(&self) -> u32 {
        self.redundant_pic_cnt
    }
}

fn to_u32(v: u64, field: &'static str) -> Result<u32> {
    u32::try_from(v)
        .map_err(|_| Error::InvalidValue(InvalidValue::new(field, v, "does not fit in u32")))
}

fn to_i32(v: i64, field: &'static str) -> Result<i32> {
    i32::try_from(v)
        .map_err(|_| Error::InvalidValue(InvalidValue::new(field, v as u64, "does not fit in i32")))
}

/// Parse the §7.3.3 prefix of one slice NAL (`nal_unit_type` 1 or 5; 1-byte NAL
/// header included) against its SPS and PPS.
pub fn parse_avc_slice_header(
    nal: &[u8],
    sps: &AvcSliceSps,
    pps: &AvcSlicePps,
) -> Result<AvcSliceHeader> {
    slice_nal_header(nal, false)?;
    let end = nal.len().min(1usize.saturating_add(SLICE_PREFIX_BYTES));
    let mut reader = BitReader::with_unescape_prefix(&nal[1..end], "H.264 slice header")?;
    walk_slice_header(nal, sps, pps, end, false, &mut reader).map(|(header, _)| header)
}

/// Where the slice header of one slice NAL ends (§7.3.3 through the last
/// syntax element before `slice_data()`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct AvcSliceHeaderLen {
    rbsp_bits: usize,
    nal_bytes: usize,
}

impl AvcSliceHeaderLen {
    /// Bits of the slice header in the unescaped RBSP, after the NAL header
    /// byte.
    #[must_use]
    pub fn rbsp_bits(&self) -> usize {
        self.rbsp_bits
    }

    /// Bytes of the NAL unit, as they stand in the stream (the NAL header
    /// byte first, emulation-prevention bytes inside the run counted), that
    /// hold the slice header: the last of them is the byte holding the last
    /// header bit, so under CAVLC it can also hold the first bits of
    /// `slice_data()`, and under CABAC it ends where `slice_data()` begins
    /// after its `cabac_alignment_one_bit` run.
    #[must_use]
    pub fn nal_bytes(&self) -> usize {
        self.nal_bytes
    }
}

/// The length of the slice header of one slice NAL (`nal_unit_type` 1 or 5;
/// 1-byte NAL header included) against its SPS and PPS: every syntax element
/// of §7.3.3 is read, `ref_pic_list_modification()`, `pred_weight_table()` and
/// `dec_ref_pic_marking()` included. `max_header_bytes` bounds the NAL bytes
/// read after the header byte; a header that does not end inside it is
/// [`Error::BufferTooShort`]. Slice NAL units of the extensions (`nal_unit_type`
/// 20, 21) and of data partitions (2..=4) are [`Error::Unsupported`].
/// Transcription: `private/specs-verified/mpeg/transmux/codec/h264-slice-header-full.md`.
pub fn avc_slice_header_len(
    nal: &[u8],
    sps: &AvcSliceSps,
    pps: &AvcSlicePps,
    max_header_bytes: usize,
    scratch: &mut Vec<u8>,
) -> Result<AvcSliceHeaderLen> {
    slice_nal_header(nal, true)?;
    let end = nal.len().min(1usize.saturating_add(max_header_bytes));
    let mut reader = BitReader::with_unescape_in(scratch, &nal[1..end], "H.264 slice header")?;
    let result = walk_slice_header(nal, sps, pps, end, true, &mut reader);
    reader.release_into(scratch);
    result.and_then(|(_, len)| len.ok_or(Error::InvalidInput("slice header length not computed")))
}

fn slice_nal_header(nal: &[u8], full: bool) -> Result<u8> {
    let header = *nal
        .first()
        .ok_or(Error::BufferTooShort(BufferTooShort::new(
            1,
            0,
            "H.264 slice NAL header",
        )))?;
    let nal_type = header & NAL_TYPE_MASK;
    if full && matches!(nal_type, AVC_NAL_SLICE_EXT | AVC_NAL_SLICE_EXT_3D) {
        return Err(Error::Unsupported(
            "H.264 slice extension NAL unit (Annex F/G/J slice header)",
        ));
    }
    if full && (AVC_NAL_PARTITION_A..=AVC_NAL_PARTITION_C).contains(&nal_type) {
        return Err(Error::Unsupported("H.264 slice data partition"));
    }
    if nal_type != AVC_NAL_SLICE && nal_type != AVC_NAL_IDR {
        return Err(Error::InvalidValue(InvalidValue::new(
            "nal_unit_type",
            nal_type as u64,
            "not a non-partitioned coded slice (1 or 5)",
        )));
    }
    Ok(header)
}

fn walk_slice_header(
    nal: &[u8],
    sps: &AvcSliceSps,
    pps: &AvcSlicePps,
    end: usize,
    full: bool,
    r: &mut BitReader,
) -> Result<(AvcSliceHeader, Option<AvcSliceHeaderLen>)> {
    let header = slice_nal_header(nal, full)?;
    let nal_type = header & NAL_TYPE_MASK;
    let idr = nal_type == AVC_NAL_IDR;
    let nal_ref_idc = (header & NAL_REF_IDC_MASK) >> NAL_REF_IDC_SHIFT;
    read_slice_header(r, nal, end, (nal_ref_idc, idr), sps, pps, full)
}

fn read_slice_header(
    r: &mut BitReader,
    nal: &[u8],
    end: usize,
    (nal_ref_idc, idr): (u8, bool),
    sps: &AvcSliceSps,
    pps: &AvcSlicePps,
    full: bool,
) -> Result<(AvcSliceHeader, Option<AvcSliceHeaderLen>)> {
    let first_mb_in_slice = to_u32(r.read_ue("first_mb_in_slice")?, "first_mb_in_slice")?;
    let slice_type = r.read_ue("slice_type")?;
    if slice_type > SLICE_TYPE_MAX {
        return Err(Error::InvalidValue(InvalidValue::new(
            "slice_type",
            slice_type,
            "out of range 0..=9 (H.264 Table 7-6)",
        )));
    }
    let pps_id = r.read_ue("pic_parameter_set_id")?;
    if pps_id != pps.pps_id as u64 {
        return Err(Error::InvalidValue(InvalidValue::new(
            "pic_parameter_set_id",
            pps_id,
            "slice refers to a different PPS than the one supplied",
        )));
    }
    let colour_plane_id = if sps.separate_colour_plane() {
        Some(r.read_bits(COLOUR_PLANE_ID_BITS, "colour_plane_id")? as u8)
    } else {
        None
    };
    let frame_num = r.read_bits(sps.log2_max_frame_num() as usize, "frame_num")? as u32;
    let (mut field_pic_flag, mut bottom_field_flag) = (false, false);
    if !sps.frame_mbs_only() {
        field_pic_flag = r.read_flag("field_pic_flag")?;
        if field_pic_flag {
            bottom_field_flag = r.read_flag("bottom_field_flag")?;
        }
    }
    let idr_pic_id = if idr {
        Some(to_u32(r.read_ue("idr_pic_id")?, "idr_pic_id")?)
    } else {
        None
    };
    let bottom_poc_present = pps.bottom_field_pic_order_in_frame_present && !field_pic_flag;
    let mut pic_order_cnt_lsb = None;
    let mut delta_pic_order_cnt_bottom = 0;
    let mut delta_pic_order_cnt = [0i32; DELTA_PIC_ORDER_CNT_LEN];
    if sps.pic_order_cnt_type() == 0 {
        pic_order_cnt_lsb =
            Some(r.read_bits(sps.log2_max_poc_lsb() as usize, "pic_order_cnt_lsb")? as u32);
        if bottom_poc_present {
            delta_pic_order_cnt_bottom = to_i32(
                r.read_se("delta_pic_order_cnt_bottom")?,
                "delta_pic_order_cnt_bottom",
            )?;
        }
    }
    if sps.pic_order_cnt_type() == 1 && !sps.delta_pic_order_always_zero() {
        delta_pic_order_cnt[0] = to_i32(
            r.read_se("delta_pic_order_cnt[0]")?,
            "delta_pic_order_cnt[0]",
        )?;
        if bottom_poc_present {
            delta_pic_order_cnt[1] = to_i32(
                r.read_se("delta_pic_order_cnt[1]")?,
                "delta_pic_order_cnt[1]",
            )?;
        }
    }
    let redundant_pic_cnt = if pps.redundant_pic_cnt_present {
        to_u32(r.read_ue("redundant_pic_cnt")?, "redundant_pic_cnt")?
    } else {
        0
    };
    let parsed = AvcSliceHeader {
        nal_ref_idc,
        idr,
        first_mb_in_slice,
        slice_type: slice_type as u8,
        pps_id: pps_id as u8,
        colour_plane_id,
        frame_num,
        field_pic_flag,
        bottom_field_flag,
        idr_pic_id,
        pic_order_cnt_lsb,
        delta_pic_order_cnt_bottom,
        delta_pic_order_cnt,
        redundant_pic_cnt,
    };
    if !full {
        return Ok((parsed, None));
    }
    read_after_redundant_pic_cnt(
        r,
        (slice_type % SLICE_TYPE_CLASSES) as u8,
        nal_ref_idc,
        idr,
        field_pic_flag,
        sps,
        pps,
    )?;
    let rbsp_bits = r.bit_position();
    let rbsp_bytes = rbsp_bits.div_ceil(u8::BITS as usize);
    let escaped = crate::rbsp::escaped_len_of_rbsp_prefix(&nal[1..end], rbsp_bytes).ok_or(
        Error::InvalidInput("slice header bytes outside the unescaped window"),
    )?;
    let len = AvcSliceHeaderLen {
        rbsp_bits,
        nal_bytes: 1 + escaped,
    };
    Ok((parsed, Some(len)))
}

fn read_after_redundant_pic_cnt(
    r: &mut BitReader,
    slice_type: u8,
    nal_ref_idc: u8,
    idr: bool,
    field_pic_flag: bool,
    sps: &AvcSliceSps,
    pps: &AvcSlicePps,
) -> Result<()> {
    let is_p = slice_type == SLICE_P;
    let is_b = slice_type == SLICE_B;
    let is_sp = slice_type == SLICE_SP;
    let is_intra = slice_type == SLICE_I || slice_type == SLICE_SI;
    if is_b {
        r.read_flag("direct_spatial_mv_pred_flag")?;
    }
    let mut num_ref_idx_l0_minus1 = pps.num_ref_idx_l0_default_active_minus1;
    let mut num_ref_idx_l1_minus1 = pps.num_ref_idx_l1_default_active_minus1;
    if (is_p || is_sp || is_b) && r.read_flag("num_ref_idx_active_override_flag")? {
        num_ref_idx_l0_minus1 = r.read_ue("num_ref_idx_l0_active_minus1")?;
        if is_b {
            num_ref_idx_l1_minus1 = r.read_ue("num_ref_idx_l1_active_minus1")?;
        }
    }
    let ref_idx_max = if field_pic_flag {
        NUM_REF_IDX_MINUS1_MAX_FIELD
    } else {
        NUM_REF_IDX_MINUS1_MAX_FRAME
    };
    if num_ref_idx_l0_minus1 > ref_idx_max || (is_b && num_ref_idx_l1_minus1 > ref_idx_max) {
        return Err(Error::InvalidValue(InvalidValue::new(
            "num_ref_idx_active_minus1",
            num_ref_idx_l0_minus1.max(num_ref_idx_l1_minus1),
            "out of range (H.264 §7.4.3: 0..=15 frame, 0..=31 field)",
        )));
    }
    if !is_intra {
        read_pic_nums_modification(r, "ref_pic_list_modification_flag_l0")?;
    }
    if is_b {
        read_pic_nums_modification(r, "ref_pic_list_modification_flag_l1")?;
    }
    if (pps.weighted_pred && (is_p || is_sp))
        || (pps.weighted_bipred_idc == WEIGHTED_BIPRED_EXPLICIT && is_b)
    {
        read_pred_weight_table(
            r,
            sps.chroma_array_type() != 0,
            num_ref_idx_l0_minus1,
            is_b.then_some(num_ref_idx_l1_minus1),
        )?;
    }
    if nal_ref_idc != 0 {
        read_dec_ref_pic_marking(r, idr)?;
    }
    if pps.entropy_coding_mode && !is_intra {
        r.read_ue("cabac_init_idc")?;
    }
    r.read_se("slice_qp_delta")?;
    if is_sp || slice_type == SLICE_SI {
        if is_sp {
            r.read_flag("sp_for_switch_flag")?;
        }
        r.read_se("slice_qs_delta")?;
    }
    if pps.deblocking_filter_control_present
        && r.read_ue("disable_deblocking_filter_idc")? != DEBLOCKING_FILTER_DISABLED
    {
        r.read_se("slice_alpha_c0_offset_div2")?;
        r.read_se("slice_beta_offset_div2")?;
    }
    if pps.num_slice_groups_minus1 > 0
        && (SLICE_GROUP_MAP_TYPE_CHANGING..=SLICE_GROUP_MAP_TYPE_CHANGING_LAST)
            .contains(&pps.slice_group_map_type)
    {
        let bits =
            slice_group_change_cycle_bits(sps.pic_size_in_map_units(), pps.slice_group_change_rate);
        r.read_bits(bits, "slice_group_change_cycle")?;
    }
    Ok(())
}

fn slice_group_change_cycle_bits(pic_size_in_map_units: u64, change_rate: u64) -> usize {
    let target = u128::from(pic_size_in_map_units) + u128::from(change_rate);
    let rate = u128::from(change_rate.max(1));
    let mut bits = 0usize;
    while (rate << bits) < target && bits < u64::BITS as usize {
        bits += 1;
    }
    bits
}

fn read_pic_nums_modification(r: &mut BitReader, flag: &'static str) -> Result<()> {
    if !r.read_flag(flag)? {
        return Ok(());
    }
    loop {
        let idc = r.read_ue("modification_of_pic_nums_idc")?;
        match idc {
            MODIFICATION_END => return Ok(()),
            MODIFICATION_SHORT_TERM_SUB | MODIFICATION_SHORT_TERM_ADD => {
                r.read_ue("abs_diff_pic_num_minus1")?;
            }
            MODIFICATION_LONG_TERM => {
                r.read_ue("long_term_pic_num")?;
            }
            other => {
                return Err(Error::InvalidValue(InvalidValue::new(
                    "modification_of_pic_nums_idc",
                    other,
                    "out of range 0..=3 (H.264 Table 7-7)",
                )));
            }
        }
    }
}

fn read_pred_weight_table(
    r: &mut BitReader,
    has_chroma: bool,
    num_ref_idx_l0_minus1: u64,
    num_ref_idx_l1_minus1: Option<u64>,
) -> Result<()> {
    r.read_ue("luma_log2_weight_denom")?;
    if has_chroma {
        r.read_ue("chroma_log2_weight_denom")?;
    }
    read_weight_list(r, has_chroma, num_ref_idx_l0_minus1)?;
    if let Some(l1) = num_ref_idx_l1_minus1 {
        read_weight_list(r, has_chroma, l1)?;
    }
    Ok(())
}

fn read_weight_list(r: &mut BitReader, has_chroma: bool, num_ref_idx_minus1: u64) -> Result<()> {
    for _ in 0..=num_ref_idx_minus1 {
        if r.read_flag("luma_weight_flag")? {
            r.read_se("luma_weight")?;
            r.read_se("luma_offset")?;
        }
        if has_chroma && r.read_flag("chroma_weight_flag")? {
            for _ in 0..CHROMA_COMPONENTS {
                r.read_se("chroma_weight")?;
                r.read_se("chroma_offset")?;
            }
        }
    }
    Ok(())
}

fn read_dec_ref_pic_marking(r: &mut BitReader, idr: bool) -> Result<()> {
    if idr {
        r.read_flag("no_output_of_prior_pics_flag")?;
        r.read_flag("long_term_reference_flag")?;
        return Ok(());
    }
    if !r.read_flag("adaptive_ref_pic_marking_mode_flag")? {
        return Ok(());
    }
    loop {
        let mmco = r.read_ue("memory_management_control_operation")?;
        match mmco {
            MMCO_END => return Ok(()),
            MMCO_UNMARK_SHORT_TERM => {
                r.read_ue("difference_of_pic_nums_minus1")?;
            }
            MMCO_UNMARK_LONG_TERM => {
                r.read_ue("long_term_pic_num")?;
            }
            MMCO_SHORT_TO_LONG => {
                r.read_ue("difference_of_pic_nums_minus1")?;
                r.read_ue("long_term_frame_idx")?;
            }
            MMCO_MAX_LONG_TERM_IDX => {
                r.read_ue("max_long_term_frame_idx_plus1")?;
            }
            MMCO_CLEAR_ALL => {}
            MMCO_CURRENT_TO_LONG => {
                r.read_ue("long_term_frame_idx")?;
            }
            other => {
                return Err(Error::InvalidValue(InvalidValue::new(
                    "memory_management_control_operation",
                    other,
                    "out of range 0..=6 (H.264 Table 7-9)",
                )));
            }
        }
    }
}

/// What an access unit's coded picture is, for field-pairing purposes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum AvcPicture {
    /// A coded frame (progressive, or interlaced with `field_pic_flag == 0`,
    /// including MBAFF), or an AU holding more than one picture/parity — never
    /// merged with a neighbour.
    Frame,
    /// A single coded field.
    Field(AvcFieldInfo),
    /// The access unit carries no parseable slice (missing SPS/PPS, malformed
    /// header, non-VCL only): treated like [`AvcPicture::Frame`] by the demuxer.
    Unknown,
}

/// The identity of a coded field picture (the facts §3.36/§3.37 pair on).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct AvcFieldInfo {
    bottom: bool,
    frame_num: u32,
    is_reference: bool,
    idr: bool,
}

impl AvcFieldInfo {
    /// The facts of one coded field picture.
    #[must_use]
    pub fn new(bottom: bool, frame_num: u32, is_reference: bool, idr: bool) -> Self {
        Self {
            bottom,
            frame_num,
            is_reference,
            idr,
        }
    }

    /// `bottom_field_flag`.
    #[must_use]
    pub fn bottom(&self) -> bool {
        self.bottom
    }

    /// `frame_num`.
    #[must_use]
    pub fn frame_num(&self) -> u32 {
        self.frame_num
    }

    /// `nal_ref_idc != 0`.
    #[must_use]
    pub fn is_reference(&self) -> bool {
        self.is_reference
    }

    /// The field is an IDR picture.
    #[must_use]
    pub fn idr(&self) -> bool {
        self.idr
    }

    /// Whether `second` (the next access unit in decoding order) completes
    /// `self` as a complementary field pair (§3.35-3.37): opposite parity, the
    /// same `frame_num`, both reference or both non-reference, and the second
    /// field not an IDR picture. (The mmco-5 exclusion of §3.37 is not
    /// checked — see the module docs. "First field not already paired" is the
    /// caller's state.)
    pub fn pairs_with(&self, second: &AvcFieldInfo) -> bool {
        self.bottom != second.bottom
            && self.frame_num == second.frame_num
            && self.is_reference == second.is_reference
            && !second.idr
    }
}

/// SPS/PPS cache for classifying access units, fed from the stream's in-band
/// parameter sets.
#[derive(Debug, Clone, Default)]
pub struct AvcParamSets {
    sps: IdTable<AvcSliceSps>,
    pps: IdTable<AvcSlicePps>,
    #[cfg(test)]
    header_parses: usize,
}

impl AvcParamSets {
    /// An empty cache.
    pub fn new() -> Self {
        Self::default()
    }

    /// Record an SPS or PPS NAL unit. Any other NAL type is ignored. A set
    /// that fails to decode removes the entry its id names (when the id is
    /// readable): the slices that follow refer to content that could not be
    /// read, so they must not be measured against an older set.
    pub fn observe_nal(&mut self, nal: &[u8]) {
        match nal.first().map(|b| b & NAL_TYPE_MASK) {
            Some(AVC_NAL_SPS) => match decode_avc_slice_sps(nal) {
                Ok(s) => {
                    self.sps.insert(s.sps_id(), s);
                }
                Err(_) => {
                    if let Some(id) = peek_avc_sps_id(nal) {
                        self.sps.remove(&id);
                    }
                }
            },
            Some(AVC_NAL_PPS) => match decode_avc_slice_pps(nal) {
                Ok(p) => {
                    self.pps.insert(p.pps_id, p);
                }
                Err(_) => {
                    if let Some(id) = peek_pps_set_id(nal) {
                        self.pps.remove(&id);
                    }
                }
            },
            _ => {}
        }
    }

    /// Update the cache from the parameter sets of an Annex B access unit and
    /// classify its coded picture ([`AvcPicture`]). Every VCL slice NAL is
    /// parsed; slices that disagree on field/frame, parity or `frame_num`
    /// make the access unit a [`AvcPicture::Frame`] (it already holds more
    /// than one picture, so it is a complete sample on its own).
    pub fn classify_au(&mut self, annexb_au: &[u8]) -> AvcPicture {
        self.classify_nals(iter_annexb_nals(annexb_au))
    }

    /// [`Self::classify_au`] over an access unit already split into NAL units
    /// (for example from a length-prefixed sample).
    pub fn classify_nals<'a>(&mut self, nals: impl IntoIterator<Item = &'a [u8]>) -> AvcPicture {
        let mut result: Option<AvcPicture> = None;
        for nal in nals {
            let t = nal.first().map(|b| b & NAL_TYPE_MASK);
            match t {
                Some(AVC_NAL_SPS) | Some(AVC_NAL_PPS) => self.observe_nal(nal),
                Some(AVC_NAL_SLICE) | Some(AVC_NAL_IDR) => {
                    let this = self.classify_slice(nal);
                    result = Some(match (result, this) {
                        (None, p) => p,
                        (Some(a), b) if a == b => a,
                        _ => AvcPicture::Frame,
                    });
                }
                _ => {}
            }
        }
        result.unwrap_or(AvcPicture::Unknown)
    }

    /// Parse a slice NAL's header against the cached parameter sets, returning
    /// it with its SPS, or `None` when a parameter set is missing or the header
    /// is malformed.
    #[must_use]
    pub fn parse_slice(&self, nal: &[u8]) -> Option<(AvcSliceHeader, AvcSliceSps)> {
        let pps = self.pps.get(&peek_pps_id(nal, SLICE_PREFIX_BYTES)?)?;
        let sps = self.sps.get(&pps.sps_id)?;
        parse_avc_slice_header(nal, sps, pps)
            .ok()
            .map(|h| (h, *sps))
    }

    /// [`avc_slice_header_len`] against the cached parameter sets; a slice whose
    /// PPS or SPS has not been observed is [`Error::InvalidInput`].
    pub fn slice_header_len(
        &self,
        nal: &[u8],
        max_header_bytes: usize,
        scratch: &mut Vec<u8>,
    ) -> Result<AvcSliceHeaderLen> {
        let pps = peek_pps_id(nal, PPS_ID_PEEK_BYTES)
            .and_then(|id| self.pps.get(&id))
            .ok_or(Error::InvalidInput("slice refers to an unseen PPS"))?;
        let sps = self
            .sps
            .get(&pps.sps_id)
            .ok_or(Error::InvalidInput("slice refers to an unseen SPS"))?;
        avc_slice_header_len(nal, sps, pps, max_header_bytes, scratch)
    }

    fn classify_slice(&mut self, nal: &[u8]) -> AvcPicture {
        // pic_parameter_set_id is the third ue(v); peek it to select the PPS.
        let Some(pps_id) = peek_pps_id(nal, SLICE_PREFIX_BYTES) else {
            return AvcPicture::Unknown;
        };
        let Some(pps) = self.pps.get(&pps_id) else {
            return AvcPicture::Unknown;
        };
        let Some(sps) = self.sps.get(&pps.sps_id) else {
            return AvcPicture::Unknown;
        };
        if sps.frame_mbs_only() {
            return AvcPicture::Frame;
        }
        #[cfg(test)]
        {
            self.header_parses += 1;
        }
        match parse_avc_slice_header(nal, sps, pps) {
            Ok(h) if h.field_pic_flag => AvcPicture::Field(AvcFieldInfo::new(
                h.bottom_field_flag,
                h.frame_num,
                h.nal_ref_idc != 0,
                h.idr,
            )),
            Ok(_) => AvcPicture::Frame,
            Err(_) => AvcPicture::Unknown,
        }
    }
}

/// NAL bytes after the header that hold `first_mb_in_slice`, `slice_type` and
/// `pic_parameter_set_id` of any conforming slice (an Exp-Golomb code of at
/// most 65 bits, 7 bits and 15 bits: 87 bits, §7.3.3).
const PPS_ID_PEEK_BYTES: usize = PPS_PEEK_BYTES;

fn peek_pps_set_id(nal: &[u8]) -> Option<u8> {
    let end = nal.len().min(1 + PPS_PEEK_BYTES);
    let mut r = BitReader::with_unescape_prefix(nal.get(1..end)?, "H.264 PPS").ok()?;
    u8::try_from(r.read_ue("pic_parameter_set_id").ok()?).ok()
}

fn peek_pps_id(nal: &[u8], window: usize) -> Option<u8> {
    let end = nal.len().min(1usize.saturating_add(window));
    let mut r = BitReader::with_unescape_prefix(nal.get(1..end)?, "H.264 slice header").ok()?;
    read_pps_id(&mut r)
}

fn read_pps_id(r: &mut BitReader) -> Option<u8> {
    r.read_ue("first_mb_in_slice").ok()?;
    r.read_ue("slice_type").ok()?;
    u8::try_from(r.read_ue("pic_parameter_set_id").ok()?).ok()
}

#[cfg(test)]
mod tests {
    use broadcast_core::error::InvalidValue;

    use super::*;
    use alloc::vec;
    use alloc::vec::Vec;
    use test_fixtures::bits::BitWriter;

    const CHROMA_FORMAT_IDC_BEYOND_RANGE: u64 = 4;

    fn nal(ref_idc: u8, t: u8, rbsp: Vec<u8>) -> Vec<u8> {
        let mut v = vec![(ref_idc << 5) | t];
        v.extend(rbsp);
        v
    }

    fn sps_nal(poc_type: u32, frame_mbs_only: bool) -> Vec<u8> {
        let mut w = BitWriter::new();
        w.u(8, 77);
        w.u(8, 0);
        w.u(8, 30);
        w.ue(0); // sps id
        w.ue(0); // log2_max_frame_num_minus4 -> 4 bits
        w.ue(u64::from(poc_type));
        if poc_type == 0 {
            w.ue(2); // log2_max_poc_lsb_minus4 -> 6 bits
        } else if poc_type == 1 {
            w.u(1, 0); // delta_pic_order_always_zero_flag
            w.se(0);
            w.se(0);
            w.ue(0);
        }
        w.ue(1);
        w.u(1, 0);
        w.ue(3);
        w.ue(1);
        w.u(1, u64::from(frame_mbs_only as u32));
        if !frame_mbs_only {
            w.u(1, 0);
        }
        w.u(1, 1);
        w.u(1, 0);
        w.u(1, 0);
        nal(3, 7, w.trailing())
    }

    fn pps_nal(id: u32, bottom_poc: bool, redundant: bool, slice_groups: u32) -> Vec<u8> {
        let mut w = BitWriter::new();
        w.ue(u64::from(id));
        w.ue(0);
        w.u(1, 0);
        w.u(1, u64::from(bottom_poc as u32));
        w.ue(u64::from(slice_groups));
        if slice_groups > 0 {
            w.ue(6); // map type 6
            w.ue(3); // pic_size_in_map_units_minus1 -> 4 ids
            for _ in 0..4 {
                w.u(2, 1); // ceil(log2(3)) = 2 bits
            }
        }
        w.ue(0);
        w.ue(0);
        w.u(1, 0);
        w.u(2, 0);
        w.se(0);
        w.se(0);
        w.se(0);
        w.u(1, 1);
        w.u(1, 0);
        w.u(1, u64::from(redundant as u32));
        nal(3, 8, w.trailing())
    }

    fn slice(
        ref_idc: u8,
        idr: bool,
        frame_num: u32,
        field: Option<bool>,
        poc_lsb: u32,
        extra_after_poc: &dyn Fn(&mut BitWriter),
    ) -> Vec<u8> {
        let mut w = BitWriter::new();
        w.ue(0); // first_mb
        w.ue(7); // slice_type I
        w.ue(0); // pps id
        w.u(4, u64::from(frame_num));
        if let Some(bottom) = field {
            w.u(1, 1);
            w.u(1, u64::from(bottom as u32));
        } else {
            w.u(1, 0);
        }
        if idr {
            w.ue(9);
        }
        w.u(6, u64::from(poc_lsb));
        extra_after_poc(&mut w);
        w.ue(1); // trailing slice data stand-in
        nal(ref_idc, if idr { 5 } else { 1 }, w.trailing())
    }

    fn annexb(nals: &[Vec<u8>]) -> Vec<u8> {
        let mut v = Vec::new();
        for n in nals {
            v.extend([0, 0, 0, 1]);
            v.extend(n);
        }
        v
    }

    #[test]
    fn a_parameter_set_that_fails_to_decode_forgets_the_entry_it_names() {
        let sps = full_sps(1, 10, 8);
        let pps = full_pps(&PpsSpec::default());
        let mut sets = sets(&sps, &pps);
        let (slice, _) = header_then_data(2, 1, b_slice_header);
        assert!(
            sets.slice_header_len(&slice, slice.len(), &mut Vec::new())
                .is_ok()
        );

        let mut w = BitWriter::new();
        w.ue(0).ue(0);
        sets.observe_nal(&nal(3, 8, w.trailing()));
        assert!(
            sets.slice_header_len(&slice, slice.len(), &mut Vec::new())
                .is_err()
        );

        sets.observe_nal(&pps);
        assert!(
            sets.slice_header_len(&slice, slice.len(), &mut Vec::new())
                .is_ok()
        );

        let mut w = BitWriter::new();
        w.u(8, 100).u(8, 0).u(8, 40);
        w.ue(0).ue(CHROMA_FORMAT_IDC_BEYOND_RANGE);
        sets.observe_nal(&nal(3, 7, w.trailing()));
        assert!(
            sets.slice_header_len(&slice, slice.len(), &mut Vec::new())
                .is_err()
        );
    }

    #[test]
    fn a_one_byte_non_slice_nal_is_classified_before_unescaping() {
        let sps = decode_avc_slice_sps(&sps_nal(0, false)).unwrap();
        let pps = decode_avc_slice_pps(&pps_nal(0, true, true, 0)).unwrap();
        let sps_header = [0x67];
        assert!(matches!(
            parse_avc_slice_header(&sps_header, &sps, &pps),
            Err(Error::InvalidValue(_))
        ));
        assert!(matches!(
            avc_slice_header_len(&sps_header, &sps, &pps, sps_header.len(), &mut Vec::new()),
            Err(Error::InvalidValue(_))
        ));
        let extension = [0x74];
        assert!(matches!(
            avc_slice_header_len(&extension, &sps, &pps, extension.len(), &mut Vec::new()),
            Err(Error::Unsupported(_))
        ));
    }

    #[test]
    fn parses_every_prefix_field_bit_exact() {
        let sps = decode_avc_slice_sps(&sps_nal(0, false)).unwrap();
        assert_eq!(sps.log2_max_frame_num(), 4);
        assert_eq!(sps.log2_max_poc_lsb(), 6);
        assert!(!sps.frame_mbs_only());
        let pps = decode_avc_slice_pps(&pps_nal(0, true, true, 0)).unwrap();
        assert!(pps.bottom_field_pic_order_in_frame_present && pps.redundant_pic_cnt_present);
        // Frame picture (field_pic_flag = 0): delta_pic_order_cnt_bottom + redundant_pic_cnt present.
        let n = slice(2, true, 9, None, 37, &|w| {
            w.se(-5);
            w.ue(3);
        });
        let h = parse_avc_slice_header(&n, &sps, &pps).unwrap();
        assert_eq!(h.nal_ref_idc, 2);
        assert!(h.idr);
        assert_eq!((h.first_mb_in_slice, h.slice_type, h.frame_num), (0, 7, 9));
        assert!(!h.field_pic_flag && !h.bottom_field_flag);
        assert_eq!(h.idr_pic_id, Some(9));
        assert_eq!(h.pic_order_cnt_lsb, Some(37));
        assert_eq!(h.delta_pic_order_cnt_bottom, -5);
        assert_eq!(h.redundant_pic_cnt, 3);
        // Field picture: no delta_pic_order_cnt_bottom even though the PPS flag is set.
        let n = slice(2, false, 15, Some(true), 63, &|w| {
            w.ue(2);
        });
        let h = parse_avc_slice_header(&n, &sps, &pps).unwrap();
        assert!(h.field_pic_flag && h.bottom_field_flag);
        assert_eq!((h.frame_num, h.pic_order_cnt_lsb), (15, Some(63)));
        assert_eq!((h.delta_pic_order_cnt_bottom, h.redundant_pic_cnt), (0, 2));
        assert_eq!(h.idr_pic_id, None);
    }

    #[test]
    fn poc_type_1_and_progressive_sps() {
        let sps = decode_avc_slice_sps(&sps_nal(1, true)).unwrap();
        assert!(sps.frame_mbs_only());
        assert_eq!(sps.pic_order_cnt_type(), 1);
        let pps = decode_avc_slice_pps(&pps_nal(0, false, false, 0)).unwrap();
        // frame_mbs_only: no field_pic_flag bit at all; POC type 1: delta_pic_order_cnt[0].
        let mut w = BitWriter::new();
        w.ue(0);
        w.ue(0);
        w.ue(0);
        w.u(4, 3);
        w.se(7);
        let n = nal(1, 1, w.trailing());
        let h = parse_avc_slice_header(&n, &sps, &pps).unwrap();
        assert!(!h.field_pic_flag);
        assert_eq!((h.frame_num, h.delta_pic_order_cnt), (3, [7, 0]));
    }

    #[test]
    fn pps_slice_group_type_6_walked() {
        let pps = decode_avc_slice_pps(&pps_nal(0, false, true, 2)).unwrap();
        assert!(pps.redundant_pic_cnt_present);
    }

    #[test]
    fn truncated_or_wrong_pps_is_an_error_not_a_panic() {
        let sps = decode_avc_slice_sps(&sps_nal(0, false)).unwrap();
        let pps = decode_avc_slice_pps(&pps_nal(0, false, false, 0)).unwrap();
        let n = slice(1, false, 1, Some(false), 1, &|_| {});
        for cut in 1..4 {
            assert!(matches!(
                parse_avc_slice_header(&n[..cut], &sps, &pps),
                Err(Error::BufferTooShort(..))
            ));
        }
        let other = AvcSlicePps { pps_id: 4, ..pps };
        assert!(matches!(
            parse_avc_slice_header(&n, &sps, &other),
            Err(Error::InvalidValue(InvalidValue {
                field: "pic_parameter_set_id",
                ..
            }))
        ));
        assert!(matches!(
            parse_avc_slice_header(&[0x67, 0x01], &sps, &pps),
            Err(Error::InvalidValue(InvalidValue {
                field: "nal_unit_type",
                value: 7,
                ..
            }))
        ));
    }

    fn params() -> (Vec<u8>, Vec<u8>) {
        (sps_nal(0, false), pps_nal(0, false, false, 0))
    }

    #[test]
    fn classify_field_frame_and_unknown() {
        let (s, p) = params();
        let mut ps = AvcParamSets::new();
        // No parameter sets seen yet: Unknown.
        let f = slice(1, false, 2, Some(false), 4, &|_| {});
        assert_eq!(
            ps.classify_au(&annexb(core::slice::from_ref(&f))),
            AvcPicture::Unknown
        );
        // With them: a field...
        let au = annexb(&[s, p, f.clone()]);
        assert_eq!(
            ps.classify_au(&au),
            AvcPicture::Field(AvcFieldInfo::new(false, 2, true, false))
        );
        // ...and a frame picture (field_pic_flag = 0, MBAFF-like) is not a field.
        let fr = slice(1, false, 2, None, 4, &|_| {});
        assert_eq!(ps.classify_au(&annexb(&[fr])), AvcPicture::Frame);
        // An AU carrying both parities (two pictures in one PES) is a Frame.
        let b = slice(1, false, 2, Some(true), 5, &|_| {});
        assert_eq!(ps.classify_au(&annexb(&[f, b])), AvcPicture::Frame);
    }

    #[test]
    fn classifying_a_frame_only_au_skips_the_slice_header_walk() {
        let sps = sps_nal(1, true);
        let pps = pps_nal(0, false, false, 0);
        let mut w = BitWriter::new();
        w.ue(0).ue(0).ue(0).u(4, 3).se(7).ue(1);
        let frame = nal(1, 1, w.trailing());
        let mut sets = AvcParamSets::new();
        let au = annexb(&[sps, pps, frame]);
        assert_eq!(sets.classify_au(&au), AvcPicture::Frame);
        sets.header_parses = 0;
        assert_eq!(sets.classify_au(&au), AvcPicture::Frame);
        assert_eq!(sets.header_parses, 0);
    }

    #[test]
    fn pairing_rules() {
        let a = AvcFieldInfo::new(false, 3, true, true);
        let b = AvcFieldInfo::new(true, 3, true, false);
        assert!(a.pairs_with(&b)); // IDR first field + non-IDR second
        assert!(!a.pairs_with(&AvcFieldInfo::new(
            false,
            b.frame_num,
            b.is_reference,
            b.idr
        ))); // same parity
        assert!(!a.pairs_with(&AvcFieldInfo::new(b.bottom, 4, b.is_reference, b.idr))); // frame_num
        assert!(!a.pairs_with(&AvcFieldInfo::new(b.bottom, b.frame_num, false, b.idr))); // ref/non-ref mix
        assert!(!a.pairs_with(&AvcFieldInfo::new(
            b.bottom,
            b.frame_num,
            b.is_reference,
            true
        ))); // second field IDR
    }

    struct PpsSpec {
        entropy: bool,
        weighted_pred: bool,
        weighted_bipred_idc: u64,
        deblocking_control: bool,
        change_slice_groups: Option<u64>,
        l0_default_minus1: u64,
        l1_default_minus1: u64,
    }

    impl Default for PpsSpec {
        fn default() -> Self {
            Self {
                entropy: true,
                weighted_pred: true,
                weighted_bipred_idc: 1,
                deblocking_control: true,
                change_slice_groups: None,
                l0_default_minus1: 0,
                l1_default_minus1: 0,
            }
        }
    }

    fn full_pps(spec: &PpsSpec) -> Vec<u8> {
        let mut w = BitWriter::new();
        w.ue(0);
        w.ue(0);
        w.u(1, u64::from(spec.entropy));
        w.u(1, 0);
        match spec.change_slice_groups {
            Some(rate_minus1) => {
                w.ue(1);
                w.ue(4);
                w.u(1, 0);
                w.ue(rate_minus1);
            }
            None => {
                w.ue(0);
            }
        }
        w.ue(spec.l0_default_minus1);
        w.ue(spec.l1_default_minus1);
        w.u(1, u64::from(spec.weighted_pred));
        w.u(2, spec.weighted_bipred_idc);
        w.se(0);
        w.se(0);
        w.se(0);
        w.u(1, u64::from(spec.deblocking_control));
        w.u(1, 0);
        w.u(1, 0);
        nal(3, 8, w.trailing())
    }

    fn full_sps(
        chroma_format_idc: u64,
        width_mbs_minus1: u64,
        height_units_minus1: u64,
    ) -> Vec<u8> {
        let mut w = BitWriter::new();
        w.u(8, 100);
        w.u(8, 0);
        w.u(8, 40);
        w.ue(0);
        w.ue(chroma_format_idc);
        if chroma_format_idc == 3 {
            w.u(1, 0);
        }
        w.ue(0);
        w.ue(0);
        w.u(1, 0);
        w.u(1, 0);
        w.ue(0);
        w.ue(0);
        w.ue(2);
        w.ue(4);
        w.u(1, 0);
        w.ue(width_mbs_minus1);
        w.ue(height_units_minus1);
        w.u(1, 1);
        w.u(1, 1);
        w.u(1, 0);
        w.u(1, 0);
        nal(3, 7, w.trailing())
    }

    fn sets(sps: &[u8], pps: &[u8]) -> AvcParamSets {
        let mut sets = AvcParamSets::new();
        sets.observe_nal(sps);
        sets.observe_nal(pps);
        sets
    }

    fn header_then_data(
        ref_idc: u8,
        nal_type: u8,
        header: impl FnOnce(&mut BitWriter),
    ) -> (Vec<u8>, usize) {
        let mut w = BitWriter::new();
        header(&mut w);
        let bits = w.bit_len();
        w.u(8, 0xA5);
        w.u(8, 0x5A);
        (nal(ref_idc, nal_type, w.trailing()), bits)
    }

    fn weight_entry(w: &mut BitWriter, luma: bool, chroma: bool) {
        w.u(1, u64::from(luma));
        if luma {
            w.se(3);
            w.se(-2);
        }
        w.u(1, u64::from(chroma));
        if chroma {
            for _ in 0..2 {
                w.se(1);
                w.se(-1);
            }
        }
    }

    fn b_slice_header(w: &mut BitWriter) {
        w.ue(0);
        w.ue(1);
        w.ue(0);
        w.u(4, 3);
        w.u(6, 9);
        w.u(1, 1);
        w.u(1, 1);
        w.ue(1);
        w.ue(0);
        w.u(1, 1);
        for (idc, value) in [(0, 4), (1, 2), (2, 7)] {
            w.ue(idc);
            w.ue(value);
        }
        w.ue(3);
        w.u(1, 0);
        w.ue(2);
        w.ue(3);
        weight_entry(w, true, true);
        weight_entry(w, false, true);
        weight_entry(w, true, false);
        w.u(1, 1);
        for (mmco, values) in [
            (1, &[5][..]),
            (2, &[6]),
            (3, &[4, 1]),
            (4, &[2]),
            (5, &[]),
            (6, &[3]),
        ] {
            w.ue(mmco);
            for v in values {
                w.ue(*v);
            }
        }
        w.ue(0);
        w.ue(2);
        w.se(-4);
        w.ue(0);
        w.se(2);
        w.se(-3);
    }

    #[test]
    fn a_b_slice_with_every_optional_part_ends_where_the_writer_stopped() {
        let sps = full_sps(1, 10, 8);
        let pps = full_pps(&PpsSpec::default());
        let (slice, bits) = header_then_data(2, 1, b_slice_header);
        let len = sets(&sps, &pps)
            .slice_header_len(&slice, slice.len(), &mut Vec::new())
            .unwrap();
        assert_eq!(len.rbsp_bits(), bits);
        assert_eq!(len.nal_bytes(), 1 + bits.div_ceil(8));
    }

    fn expect_len(sets: &AvcParamSets, slice: &[u8], bits: usize) {
        let len = sets
            .slice_header_len(slice, slice.len(), &mut Vec::new())
            .unwrap();
        assert_eq!(len.rbsp_bits(), bits);
    }

    #[test]
    fn sp_and_si_slices_carry_their_switching_fields() {
        let sps = full_sps(1, 10, 8);
        let pps = full_pps(&PpsSpec {
            entropy: false,
            weighted_pred: false,
            ..PpsSpec::default()
        });
        let sets = sets(&sps, &pps);
        let (sp, bits) = header_then_data(0, 1, |w| {
            w.ue(0);
            w.ue(3);
            w.ue(0);
            w.u(4, 1);
            w.u(6, 2);
            w.u(1, 0);
            w.u(1, 0);
            w.se(1);
            w.u(1, 1);
            w.se(-3);
            w.ue(1);
        });
        expect_len(&sets, &sp, bits);
        let (si, bits) = header_then_data(0, 1, |w| {
            w.ue(0);
            w.ue(4);
            w.ue(0);
            w.u(4, 1);
            w.u(6, 2);
            w.se(1);
            w.se(-3);
            w.ue(0);
            w.se(1);
            w.se(2);
        });
        expect_len(&sets, &si, bits);
    }

    #[test]
    fn slice_group_change_cycle_is_ceil_log2_of_the_map_units_over_the_rate_plus_one() {
        assert_eq!(slice_group_change_cycle_bits(99, 4), 5);
        assert_eq!(slice_group_change_cycle_bits(100, 4), 5);
        assert_eq!(slice_group_change_cycle_bits(96, 4), 5);
        assert_eq!(slice_group_change_cycle_bits(12, 4), 2);
        assert_eq!(slice_group_change_cycle_bits(8, 4), 2);
        assert_eq!(slice_group_change_cycle_bits(4, 4), 1);
        assert_eq!(slice_group_change_cycle_bits(0, 1), 0);
        let sps = full_sps(1, 10, 8);
        let pps = full_pps(&PpsSpec {
            change_slice_groups: Some(3),
            ..PpsSpec::default()
        });
        let (slice, bits) = header_then_data(0, 1, |w| {
            w.ue(0);
            w.ue(2);
            w.ue(0);
            w.u(4, 1);
            w.u(6, 2);
            w.se(0);
            w.ue(0);
            w.se(0);
            w.se(0);
            w.u(5, 17);
        });
        expect_len(&sets(&sps, &pps), &slice, bits);
    }

    #[test]
    fn a_monochrome_picture_has_no_chroma_weights() {
        let pps = full_pps(&PpsSpec::default());
        let (slice, bits) = header_then_data(1, 1, |w| {
            w.ue(0);
            w.ue(0);
            w.ue(0);
            w.u(4, 1);
            w.u(6, 2);
            w.u(1, 0);
            w.u(1, 0);
            w.ue(1);
            w.u(1, 1);
            w.se(2);
            w.se(2);
            w.u(1, 0);
            w.ue(0);
            w.se(0);
            w.ue(1);
        });
        expect_len(&sets(&full_sps(0, 10, 8), &pps), &slice, bits);
        let with_chroma = sets(&full_sps(1, 10, 8), &pps)
            .slice_header_len(&slice, slice.len(), &mut Vec::new())
            .map(|len| len.rbsp_bits());
        assert_ne!(with_chroma.ok(), Some(bits));
    }

    #[test]
    fn the_length_counts_emulation_prevention_bytes_inside_the_header() {
        let sps = full_sps(1, 10, 8);
        let pps = full_pps(&PpsSpec {
            weighted_pred: false,
            ..PpsSpec::default()
        });
        let mut w = BitWriter::new();
        w.ue(0);
        w.ue(0);
        w.ue(0);
        w.u(4, 1);
        w.u(6, 2);
        w.u(1, 0);
        w.u(1, 1);
        w.ue(2);
        w.ue(1 << 30);
        w.ue(3);
        w.u(1, 0);
        w.ue(1);
        w.se(0);
        w.ue(0);
        w.se(0);
        w.se(0);
        let bits = w.bit_len();
        w.u(8, 0xA5);
        let rbsp = w.trailing();
        let escaped = crate::rbsp::escape(&rbsp);
        assert!(escaped.len() > rbsp.len());
        let mut slice = vec![(1u8 << 5) | 1];
        slice.extend(&escaped);
        let sets = sets(&sps, &pps);
        let len = sets
            .slice_header_len(&slice, slice.len(), &mut Vec::new())
            .unwrap();
        assert_eq!(len.rbsp_bits(), bits);
        let rbsp_header_bytes = bits.div_ceil(8);
        assert!(len.nal_bytes() > 1 + rbsp_header_bytes);
        assert_eq!(
            crate::rbsp::unescape(&slice[1..len.nal_bytes()]).len(),
            rbsp_header_bytes
        );
    }

    #[test]
    fn the_slice_header_is_refused_typed_when_unsupported_or_hostile() {
        let sps = full_sps(1, 10, 8);
        let pps = full_pps(&PpsSpec::default());
        let sets = sets(&sps, &pps);
        let (good, _) = header_then_data(2, 1, b_slice_header);

        let mut extension = good.clone();
        extension[0] = (2 << 5) | 20;
        assert!(matches!(
            sets.slice_header_len(&extension, extension.len(), &mut Vec::new()),
            Err(Error::Unsupported(_))
        ));
        let mut partition = good.clone();
        partition[0] = (2 << 5) | 2;
        assert!(matches!(
            sets.slice_header_len(&partition, partition.len(), &mut Vec::new()),
            Err(Error::Unsupported(_))
        ));

        for cut in 2..good.len() {
            let result = sets.slice_header_len(&good[..cut], cut, &mut Vec::new());
            if let Ok(len) = result {
                assert!(len.nal_bytes() <= cut);
            }
        }
        assert!(matches!(
            sets.slice_header_len(&good, 2, &mut Vec::new()),
            Err(Error::BufferTooShort(_))
        ));

        let (too_many_refs, _) = header_then_data(2, 1, |w| {
            w.ue(0);
            w.ue(1);
            w.ue(0);
            w.u(4, 3);
            w.u(6, 9);
            w.u(1, 1);
            w.u(1, 1);
            w.ue(40);
            w.ue(0);
        });
        assert!(matches!(
            sets.slice_header_len(&too_many_refs, too_many_refs.len(), &mut Vec::new()),
            Err(Error::InvalidValue(_))
        ));

        let endless_pps = full_pps(&PpsSpec {
            weighted_pred: false,
            ..PpsSpec::default()
        });
        let endless_sets = self::sets(&sps, &endless_pps);
        let mut w = BitWriter::new();
        w.ue(0);
        w.ue(0);
        w.ue(0);
        w.u(4, 3);
        w.u(6, 9);
        w.u(1, 0);
        w.u(1, 0);
        w.u(1, 1);
        for _ in 0..64 {
            w.ue(5);
        }
        let endless_mmco = nal(2, 1, w.finish());
        assert!(
            endless_sets
                .slice_header_len(&endless_mmco, endless_mmco.len(), &mut Vec::new())
                .is_err()
        );

        let (huge_ue, _) = header_then_data(2, 1, |w| {
            w.u(40, 0);
            w.u(1, 1);
        });
        assert!(
            sets.slice_header_len(&huge_ue, huge_ue.len(), &mut Vec::new())
                .is_err()
        );

        assert!(matches!(
            AvcParamSets::new().slice_header_len(&good, good.len(), &mut Vec::new()),
            Err(Error::InvalidInput(_))
        ));
    }

    /// Review round 1 (#4949): a parameter-set id peek reads only its prefix,
    /// so a malformed PPS longer than the inline window still forgets the
    /// stale entry its id names.
    #[test]
    fn a_long_pps_replaces_the_stale_entry_it_names() {
        let sps = full_sps(1, 10, 8);
        let good = full_pps(&PpsSpec::default());
        let mut sets = sets(&sps, &good);
        let (slice, _) = header_then_data(2, 1, b_slice_header);
        assert!(sets.parse_slice(&slice).is_some());

        let mut broken = vec![0x68, 0xC0];
        broken.extend_from_slice(&[0x80; 80]);
        sets.observe_nal(&broken);
        assert!(
            sets.parse_slice(&slice).is_none(),
            "a PPS that failed to decode must remove the stale entry"
        );
    }
}
