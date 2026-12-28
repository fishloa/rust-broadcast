use crate::rbsp::{escape, unescape};
use crate::vvc::ps::{VvcSequenceParameterSet, VvcVideoParameterSet};

/// An SPS whose `ref_pic_list_struct()` writes a `ltrp_in_header_flag` of 0:
/// found by the `broadcast_bitstream_vvc_param_sets` fuzz target (the writer
/// used to leave the 0 flag out, so the written NAL read back differently).
#[test]
fn sps_write_is_a_fixed_point() {
    let nal = alloc::vec![
        0xee, 0x7e, 0x00, 0x10, 0xff, 0xff, 0xff, 0x00, 0x0a, 0xff, 0xff, 0xff, 0x53, 0x53, 0x53,
        0x53, 0x53, 0x53, 0x53, 0x53, 0x53, 0xff, 0x07, 0xe3, 0x00, 0x01, 0xff, 0xff, 0xff, 0x3a,
        0x75, 0x51, 0x86, 0xc4, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x04, 0xfa, 0xef,
    ];
    let sps = VvcSequenceParameterSet::parse(&nal).expect("parse sps");
    let written = sps.to_nal(nal[0] & 0x3f, nal[1] & 7);
    let back = VvcSequenceParameterSet::parse(&written).expect("reparse");
    assert_eq!(back, sps, "SPS write is a fixed point");
}

/// A VPS with an extension data flag loop: writing it back re-reads to the
/// same model once the non-canonically escaped RBSP is escaped again (found
/// by the fuzz target).
#[test]
fn vps_write_is_a_fixed_point() {
    let nal = alloc::vec![
        0x75, 0x75, 0x00, 0x19, 0x00, 0x00, 0x00, 0x41, 0x00, 0x00, 0xff, 0x00, 0x00, 0xfd, 0x02,
        0x72, 0x72, 0x72, 0x72, 0x72, 0x72, 0x72, 0x72, 0x72, 0x72, 0x72, 0x7e, 0xff, 0x00, 0x0e,
        0x81, 0xc5, 0xfd,
    ];
    let vps = VvcVideoParameterSet::parse(&nal).expect("parse vps");
    let written = vps.to_nal(nal[0] & 0x3f, nal[1] & 7).expect("write vps");
    let back = VvcVideoParameterSet::parse(&written).expect("reparse");
    assert_eq!(back, vps, "VPS write is a fixed point");
    let body: &[u8] = &written[2..];
    assert_eq!(
        escape(&unescape(body)),
        body,
        "the written RBSP is canonically escaped"
    );
}

/// An SPS with subpictures whose `sps_subpic_treated_as_pic_flag` and
/// `sps_loop_filter_across_subpic_enabled_flag` follow each subpicture's
/// position fields: the writer used to emit all positions first and all flags
/// after them (found by the `broadcast_bitstream_vvc_param_sets` fuzz target).
#[test]
fn sps_subpic_flags_are_written_with_each_subpicture() {
    let nal = alloc::vec![
        0xc7, 0x79, 0x00, 0x00, 0x00, 0x92, 0x92, 0x9d, 0x9d, 0x9d, 0x9d, 0x9d, 0x9d, 0x9d, 0x9d,
        0x9d, 0x9d, 0x9d, 0x9d, 0x9d, 0x9d, 0x9d, 0x9d, 0x9d, 0x9d, 0x9d, 0x9d, 0x9d, 0x9d, 0x9d,
        0x9d, 0x9d, 0x9d, 0x9d, 0x9d, 0x9d, 0x9d, 0x9d, 0x10, 0x00, 0x00, 0x00, 0xe5,
    ];
    let sps = VvcSequenceParameterSet::parse(&nal).expect("parse sps");
    assert_eq!(sps.sps_num_subpics_minus1, 4);
    let written = sps.to_nal(nal[0] & 0x3f, nal[1] & 7);
    let back = VvcSequenceParameterSet::parse(&written).expect("reparse");
    assert_eq!(back, sps, "SPS write is a fixed point");
}
