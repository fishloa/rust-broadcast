//! Hostile parameter sets: a short NAL that claims a huge count in a `ue(v)`
//! field must fail (or stop) without allocating in proportion to the count.
//! Every loop the models run over a parsed count reads at least one bit per
//! iteration or hits a named bound, so the work and memory are O(input size).

use broadcast_bitstream::avc_params::{AvcPictureParameterSet, AvcSequenceParameterSet};
use broadcast_bitstream::hevc_params::{
    HevcPictureParameterSet, HevcSequenceParameterSet, HevcVideoParameterSet,
};
use broadcast_bitstream::vvc::ps::{VvcSequenceParameterSet, VvcVideoParameterSet};
use test_alloc::ThreadCounting;
use test_fixtures::bits::BitWriter;

#[global_allocator]
static ALLOC: ThreadCounting = ThreadCounting::new();

/// Allocations allowed for parsing a short hostile NAL: a few copies of the
/// RBSP and the small model, never one entry per counted element.
const HOSTILE_ALLOC_BUDGET: usize = 8 << 10;

fn hevc_nal(kind: u8, body: &[u8]) -> Vec<u8> {
    let mut out = vec![(kind << 1), 1];
    out.extend_from_slice(body);
    out
}

fn vvc_nal(kind: u8, body: &[u8]) -> Vec<u8> {
    let mut out = vec![0, kind << 3 | 1];
    out.extend_from_slice(body);
    out
}

fn huge_ue(w: &mut BitWriter) {
    w.ue(1u64 << 32);
}

#[test]
fn avc_sps_poc_cycle_count_huge_allocates_nothing() {
    let mut w = BitWriter::new();
    w.u(8, 77); // profile_idc Main
    w.u(8, 0);
    w.u(8, 40);
    w.ue(0); // seq_parameter_set_id
    w.ue(0); // log2_max_frame_num_minus4
    w.ue(1); // pic_order_cnt_type 1
    w.u(1, 0); // delta_pic_order_always_zero_flag
    w.se(0); // offset_for_non_ref_pic
    w.se(0); // offset_for_top_to_bottom_field
    huge_ue(&mut w); // num_ref_frames_in_pic_order_cnt_cycle
    let nal = {
        let mut v = vec![0x67];
        v.extend_from_slice(&w.finish());
        v
    };
    let (result, snap) = ThreadCounting::measure(|| AvcSequenceParameterSet::parse(&nal));
    assert!(result.is_err() || snap.bytes <= HOSTILE_ALLOC_BUDGET);
    assert!(snap.bytes <= HOSTILE_ALLOC_BUDGET, "{} bytes", snap.bytes);
}

#[test]
fn avc_pps_slice_group_count_huge() {
    let mut w = BitWriter::new();
    w.ue(0); // pic_parameter_set_id
    w.ue(0); // seq_parameter_set_id
    w.u(1, 0);
    w.u(1, 0);
    huge_ue(&mut w); // num_slice_groups_minus1
    let nal = {
        let mut v = vec![0x68];
        v.extend_from_slice(&w.finish());
        v
    };
    let (result, snap) = ThreadCounting::measure(|| AvcPictureParameterSet::parse(&nal, 1));
    assert!(result.is_err() || snap.bytes <= HOSTILE_ALLOC_BUDGET);
    assert!(snap.bytes <= HOSTILE_ALLOC_BUDGET, "{} bytes", snap.bytes);
}

#[test]
fn hevc_sps_long_term_count_huge() {
    let mut w = BitWriter::new();
    w.u(4, 0); // sps_video_parameter_set_id
    w.u(3, 0); // sps_max_sub_layers_minus1
    w.u(1, 1); // sps_temporal_id_nesting_flag
    // profile_tier_level(1, 0)
    w.u(2, 0);
    w.u(1, 0);
    w.u(5, 1);
    w.u(32, 0);
    w.u(48, 0);
    w.u(8, 93);
    w.ue(0); // sps_seq_parameter_set_id
    w.ue(1); // chroma_format_idc
    w.ue(1920); // sps_pic_width_in_luma_samples
    w.ue(1080); // sps_pic_height_in_luma_samples
    w.u(1, 0); // conformance_window_flag
    w.ue(0); // bit_depth_luma_minus8
    w.ue(0); // bit_depth_chroma_minus8
    w.ue(0); // log2_max_pic_order_cnt_lsb_minus4
    w.u(1, 0); // sps_sub_layer_ordering_info_present_flag
    w.ue(0); // sps_max_dec_pic_buffering_minus1[0]
    w.ue(0); // sps_max_num_reorder_pics[0]
    w.ue(0); // sps_max_latency_increase_plus1[0]
    w.ue(0); // log2_min_luma_coding_block_size_minus3
    w.ue(0); // log2_diff_max_min_luma_coding_block_size
    w.ue(0); // log2_min_luma_transform_block_size_minus2
    w.ue(0); // log2_diff_max_min_luma_transform_block_size
    w.ue(0); // max_transform_hierarchy_depth_inter
    w.ue(0); // max_transform_hierarchy_depth_intra
    w.u(1, 0); // scaling_list_enabled_flag
    w.u(1, 0); // amp_enabled_flag
    w.u(1, 0); // sample_adaptive_offset_enabled_flag
    w.u(1, 0); // pcm_enabled_flag
    w.ue(0); // num_short_term_ref_pic_sets
    w.u(1, 1); // long_term_ref_pics_present_flag
    huge_ue(&mut w); // num_long_term_ref_pics_sps
    let nal = hevc_nal(33, &w.finish());
    let (result, snap) = ThreadCounting::measure(|| HevcSequenceParameterSet::parse(&nal));
    assert!(result.is_err() || snap.bytes <= HOSTILE_ALLOC_BUDGET);
    assert!(snap.bytes <= HOSTILE_ALLOC_BUDGET, "{} bytes", snap.bytes);
}

#[test]
fn hevc_vps_layer_count_huge() {
    let mut w = BitWriter::new();
    w.u(4, 0); // vps_video_parameter_set_id
    w.u(1, 1); // vps_base_layer_internal_flag
    w.u(1, 1); // vps_base_layer_available_flag
    w.u(6, 63); // vps_max_layers_minus1 (64 layers)
    w.u(3, 0); // vps_max_sub_layers_minus1
    w.u(1, 1); // vps_temporal_id_nesting_flag
    w.u(16, 0xFFFF);
    // profile_tier_level(1, 0)
    w.u(2, 0);
    w.u(1, 0);
    w.u(5, 1);
    w.u(32, 0);
    w.u(48, 0);
    w.u(8, 93);
    w.u(1, 0); // vps_sub_layer_ordering_info_present_flag
    w.u(1, 1); // vps_max_layer_id
    huge_ue(&mut w); // vps_num_layer_sets_minus1
    let nal = hevc_nal(32, &w.finish());
    let (result, snap) = ThreadCounting::measure(|| HevcVideoParameterSet::parse(&nal));
    assert!(result.is_err() || snap.bytes <= HOSTILE_ALLOC_BUDGET);
    assert!(snap.bytes <= HOSTILE_ALLOC_BUDGET, "{} bytes", snap.bytes);
}

#[test]
fn hevc_pps_tile_counts_huge() {
    let mut w = BitWriter::new();
    w.ue(0); // pps_pic_parameter_set_id
    w.ue(0); // pps_seq_parameter_set_id
    w.u(1, 0); // dependent_slice_segments_enabled_flag
    w.u(1, 0); // output_flag_present_flag
    w.u(3, 0); // num_extra_slice_header_bits
    w.u(1, 0); // sign_data_hiding_enabled_flag
    w.u(1, 0); // cabac_init_present_flag
    w.ue(0); // num_ref_idx_l0_default_active_minus1
    w.ue(0); // num_ref_idx_l1_default_active_minus1
    w.se(0); // init_qp_minus26
    w.u(1, 0); // constrained_intra_pred_flag
    w.u(1, 0); // transform_skip_enabled_flag
    w.u(1, 0); // cu_qp_delta_enabled_flag
    w.se(0); // pps_cb_qp_offset
    w.se(0); // pps_cr_qp_offset
    w.u(1, 0); // pps_slice_chroma_qp_offsets_present_flag
    w.u(1, 0); // weighted_pred_flag
    w.u(1, 0); // weighted_bipred_flag
    w.u(1, 0); // transquant_bypass_enabled_flag
    w.u(1, 1); // tiles_enabled_flag
    w.u(1, 0); // entropy_coding_sync_enabled_flag
    huge_ue(&mut w); // num_tile_columns_minus1
    huge_ue(&mut w); // num_tile_rows_minus1
    w.u(1, 0); // uniform_spacing_flag
    let nal = hevc_nal(34, &w.finish());
    let (result, snap) = ThreadCounting::measure(|| HevcPictureParameterSet::parse(&nal));
    assert!(result.is_err() || snap.bytes <= HOSTILE_ALLOC_BUDGET);
    assert!(snap.bytes <= HOSTILE_ALLOC_BUDGET, "{} bytes", snap.bytes);
}

#[test]
fn vvc_sps_subpic_count_huge() {
    let mut w = BitWriter::new();
    w.u(4, 0); // sps_seq_parameter_set_id
    w.u(4, 0); // sps_video_parameter_set_id
    w.u(3, 0); // sps_max_sublayers_minus1
    w.u(2, 1); // sps_chroma_format_idc
    w.u(2, 1); // sps_log2_ctu_size_minus5
    w.u(1, 0); // sps_ptl_dpb_hrd_params_present_flag
    w.u(1, 0); // sps_gdr_enabled_flag
    w.u(1, 0); // sps_ref_pic_resampling_enabled_flag
    w.ue(1920); // sps_pic_width_max_in_luma_samples
    w.ue(1080); // sps_pic_height_max_in_luma_samples
    w.u(1, 0); // sps_conformance_window_flag
    w.u(1, 1); // sps_subpic_info_present_flag
    huge_ue(&mut w); // sps_num_subpics_minus1
    let nal = vvc_nal(15, &w.finish());
    let (result, snap) = ThreadCounting::measure(|| VvcSequenceParameterSet::parse(&nal));
    assert!(result.is_err() || snap.bytes <= HOSTILE_ALLOC_BUDGET);
    assert!(snap.bytes <= HOSTILE_ALLOC_BUDGET, "{} bytes", snap.bytes);
}

#[test]
fn vvc_sps_qp_table_count_huge() {
    let mut w = BitWriter::new();
    w.u(4, 0);
    w.u(4, 0);
    w.u(3, 0);
    w.u(2, 1);
    w.u(2, 1);
    w.u(1, 0);
    w.u(1, 0);
    w.u(1, 0);
    w.ue(1920);
    w.ue(1080);
    w.u(1, 0);
    w.u(1, 0); // sps_subpic_info_present_flag
    w.ue(0); // sps_bitdepth_minus8
    w.u(1, 0); // sps_entropy_coding_sync_enabled_flag
    w.u(1, 0); // sps_entry_point_offsets_present_flag
    w.u(4, 0); // sps_log2_max_pic_order_cnt_lsb_minus4
    w.u(1, 0); // sps_poc_msb_cycle_flag
    w.u(2, 0); // sps_num_extra_ph_bytes
    w.u(2, 0); // sps_num_extra_sh_bytes
    w.ue(0); // sps_log2_min_luma_coding_block_size_minus2
    w.u(1, 0); // sps_partition_constraints_override_enabled_flag
    w.ue(0); // sps_log2_diff_min_qt_min_cb_intra_slice_luma
    w.ue(0); // sps_max_mtt_hierarchy_depth_intra_slice_luma
    w.ue(0); // sps_log2_diff_min_qt_min_cb_inter_slice
    w.ue(0); // sps_max_mtt_hierarchy_depth_inter_slice
    w.u(1, 0); // sps_max_luma_transform_size_64_flag
    w.u(1, 0); // sps_transform_skip_enabled_flag
    w.u(1, 0); // sps_bdpcm_enabled_flag
    w.u(1, 0); // sps_mts_enabled_flag
    w.u(1, 0); // sps_lfnst_enabled_flag
    w.u(1, 0); // sps_joint_cbcr_enabled_flag
    w.u(1, 1); // sps_same_qp_table_for_chroma_flag
    w.se(-26); // sps_qp_table_start_minus26
    huge_ue(&mut w); // sps_num_points_in_qp_table_minus1
    let nal = vvc_nal(15, &w.finish());
    let (result, snap) = ThreadCounting::measure(|| VvcSequenceParameterSet::parse(&nal));
    assert!(result.is_err() || snap.bytes <= HOSTILE_ALLOC_BUDGET);
    assert!(snap.bytes <= HOSTILE_ALLOC_BUDGET, "{} bytes", snap.bytes);
}

#[test]
fn vvc_vps_layer_count_huge() {
    let mut w = BitWriter::new();
    w.u(4, 0); // vps_video_parameter_set_id
    w.u(6, 63); // vps_max_layers_minus1
    w.u(3, 0); // vps_max_sublayers_minus1
    w.u(1, 0); // vps_all_independent_layers_flag
    w.u(6, 0); // the only vps_layer_id written: the model wants 64
    let nal = vvc_nal(14, &w.finish());
    let (result, snap) = ThreadCounting::measure(|| VvcVideoParameterSet::parse(&nal));
    assert!(result.is_err() || snap.bytes <= HOSTILE_ALLOC_BUDGET);
    assert!(snap.bytes <= HOSTILE_ALLOC_BUDGET, "{} bytes", snap.bytes);
}

#[test]
fn hostile_inputs_reach_the_named_bound() {
    let mut w = BitWriter::new();
    w.u(8, 77);
    w.u(8, 0);
    w.u(8, 40);
    w.ue(0);
    w.ue(0);
    w.ue(1);
    w.u(1, 0);
    w.se(0);
    w.se(0);
    huge_ue(&mut w);
    let mut nal = vec![0x67];
    nal.extend_from_slice(&w.finish());
    let e = AvcSequenceParameterSet::parse(&nal)
        .unwrap_err()
        .to_string();
    assert!(e.contains("num_ref_frames_in_pic_order_cnt_cycle"), "{e}");
}
