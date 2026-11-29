#![no_main]

use broadcast_bitstream::nal::{
    NalCodec, avc_pps_ids, avc_recovery_point, avc_slice_pps_id, avc_sps_id, hevc_pps_ids,
    hevc_slice_pps_id, hevc_sps_id, is_leading_picture, rap_kind_of_access_unit,
};
use libfuzzer_sys::fuzz_target;

// Fuzz the parameter-set / slice id readers, the random-access-point
// classification and its SEI field reader on arbitrary bytes: none may panic,
// and each is a pure function of its input.
fuzz_target!(|data: &[u8]| {
    assert_eq!(avc_sps_id(data), avc_sps_id(data));
    assert_eq!(avc_pps_ids(data), avc_pps_ids(data));
    assert_eq!(avc_slice_pps_id(data), avc_slice_pps_id(data));
    assert_eq!(hevc_sps_id(data), hevc_sps_id(data));
    assert_eq!(hevc_pps_ids(data), hevc_pps_ids(data));
    assert_eq!(hevc_slice_pps_id(data), hevc_slice_pps_id(data));
    assert_eq!(avc_recovery_point(data), avc_recovery_point(data));
    for codec in [NalCodec::Avc, NalCodec::Hevc, NalCodec::Vvc] {
        let kind = rap_kind_of_access_unit(codec, data);
        assert_eq!(kind, rap_kind_of_access_unit(codec, data));
        let _ = is_leading_picture(codec, data, Some(1), Some(0));
    }
});
