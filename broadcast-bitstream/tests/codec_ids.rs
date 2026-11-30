//! The parameter-set and slice ids of a real capture: the SPS/PPS ids a
//! tracker binds, and the id a coded slice references, read from the committed
//! transport streams' own NAL units.

use broadcast_bitstream::annexb::iter_annexb_nals;
use broadcast_bitstream::nal::{
    AVC_NAL_PPS, AVC_NAL_SPS, NalCodec, avc_pps_ids, avc_slice_pps_id, avc_sps_id, hevc_pps_ids,
    hevc_slice_pps_id, hevc_sps_id, nal_unit_type,
};
use broadcast_bitstream::slice_header::decode_avc_slice_pps;
use broadcast_bitstream::sps::decode_avc_slice_sps;
use broadcast_bitstream::{HevcNalUnitType, decode_hevc_display_facts};
mod support;

use support::pes_payloads;

/// The elementary stream of the one PID that carries H.264 NAL units.
fn avc_es() -> Vec<u8> {
    let file = test_fixtures::read("ts/h264-aac.ts");
    pes_payloads(&file)
        .into_values()
        .find(|es| iterator_has_nal_type(es, 7) && iterator_has_nal_type(es, 8))
        .expect("an H.264 PES payload")
}

/// The elementary stream of the one PID that carries H.265 NAL units.
fn hevc_es() -> Vec<u8> {
    let file = test_fixtures::read("ts/hevc/main.ts");
    pes_payloads(&file)
        .into_values()
        .find(|es| iter_annexb_nals(es).any(|nal| nal_unit_type(NalCodec::Hevc, nal) == Some(39)))
        .expect("an H.265 PES payload")
}

fn iterator_has_nal_type(es: &[u8], want: u8) -> bool {
    iter_annexb_nals(es).any(|nal| nal_unit_type(NalCodec::Avc, nal) == Some(want))
}

/// H.264: the SPS id matches the crate's own SPS decoder, the PPS ids match
/// its PPS decoder, and every coded slice names a received PPS.
#[test]
fn avc_parameter_set_and_slice_ids_agree() {
    let es = avc_es();
    let mut sps_ids = Vec::new();
    let mut pps_ids = Vec::new();
    for nal in iter_annexb_nals(&es) {
        match nal_unit_type(NalCodec::Avc, nal) {
            Some(AVC_NAL_SPS) => {
                let want = decode_avc_slice_sps(nal).expect("the SPS decodes").sps_id();
                assert_eq!(avc_sps_id(nal), Some(want), "seq_parameter_set_id");
                sps_ids.push(want);
            }
            Some(AVC_NAL_PPS) => {
                let pps = decode_avc_slice_pps(nal).expect("the PPS decodes");
                assert_eq!(
                    avc_pps_ids(nal),
                    Some((pps.pps_id(), pps.sps_id())),
                    "pic_parameter_set_id / seq_parameter_set_id"
                );
                assert!(sps_ids.contains(&pps.sps_id()), "a PPS names a seen SPS");
                pps_ids.push(pps.pps_id());
            }
            _ => {}
        }
    }
    assert!(
        !sps_ids.is_empty() && !pps_ids.is_empty(),
        "the capture has a parameter set"
    );

    let mut slices = 0usize;
    for nal in iter_annexb_nals(&es) {
        if matches!(nal_unit_type(NalCodec::Avc, nal), Some(1 | 5)) {
            let pps_id = avc_slice_pps_id(nal).expect("a coded slice's pps id");
            assert!(pps_ids.contains(&pps_id), "slice names PPS {pps_id}");
            slices += 1;
        }
    }
    assert!(slices > 10, "the capture has coded slices ({slices})");
}

/// H.265: every SPS id decodes, every PPS names a seen SPS, and every slice
/// image's slices name a received PPS.
#[test]
fn hevc_parameter_set_and_slice_ids_agree() {
    let es = hevc_es();
    let mut sps_ids = Vec::new();
    let mut pps_ids = Vec::new();
    for nal in iter_annexb_nals(&es) {
        match HevcNalUnitType::from_u8(nal_unit_type(NalCodec::Hevc, nal).expect("a NAL header")) {
            HevcNalUnitType::SpsNut => {
                let facts = decode_hevc_display_facts(nal).expect("the SPS decodes");
                assert!(facts.coded_width() > 0, "the SPS describes a picture");
                sps_ids.push(hevc_sps_id(nal).expect("sps_seq_parameter_set_id"));
            }
            HevcNalUnitType::PpsNut => {
                let (pps_id, sps_id) = hevc_pps_ids(nal).expect("the PPS ids");
                assert!(sps_ids.contains(&sps_id), "a PPS names a seen SPS");
                pps_ids.push(pps_id);
            }
            _ => {}
        }
    }
    assert!(
        !sps_ids.is_empty() && !pps_ids.is_empty(),
        "the capture has a parameter set"
    );

    let mut slices = 0usize;
    for nal in iter_annexb_nals(&es) {
        let Some(t) = nal_unit_type(NalCodec::Hevc, nal) else {
            continue;
        };
        if t <= 31
            && let Some(pps_id) = hevc_slice_pps_id(nal)
        {
            assert!(pps_ids.contains(&pps_id), "slice names PPS {pps_id}");
            slices += 1;
        }
    }
    assert!(slices > 10, "the capture has coded slices ({slices})");
}

/// A NAL that is not the parameter set it is asked about yields no id.
#[test]
fn non_parameter_sets_yield_no_id() {
    let es = avc_es();
    let slice = iter_annexb_nals(&es)
        .find(|nal| matches!(nal_unit_type(NalCodec::Avc, nal), Some(1 | 5)))
        .expect("a slice");
    assert!(
        avc_slice_pps_id(slice).is_some(),
        "the capture's slice names a PPS"
    );
    assert_eq!(avc_slice_pps_id(&[]), None);
    assert_eq!(avc_sps_id(&[]), None);
    assert_eq!(avc_pps_ids(&[0x68]), None);
    let hevc = hevc_es();
    let hevc_sps = iter_annexb_nals(&hevc)
        .find(|nal| nal_unit_type(NalCodec::Hevc, nal) == Some(33))
        .expect("an H.265 SPS");
    assert_eq!(hevc_pps_ids(hevc_sps), None, "an SPS is not a PPS");
}
