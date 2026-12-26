//! The CPB bit rate and size of a VUI `hrd_parameters()` against real
//! captures. ffmpeg's `trace_headers` reads `bit_rate_scale` 0 / `cpb_size_scale`
//! 0, `bit_rate_value_minus1` 24999, `cpb_size_value_minus1` 49999 and
//! `cbr_flag` 1 in the H.264 capture, and `bit_rate_scale` 1 / `cpb_size_scale`
//! 4 with both values 39061 in the H.265 one; the rates follow from H.264
//! equations E-81 and E-82 and H.265 equations E-87 and E-88.

#![cfg(all(feature = "h264", feature = "hevc"))]

use broadcast_bitstream::sps::{decode_avc_display_facts, decode_hevc_display_facts};
use broadcast_bitstream::{NalCodec, iter_annexb_nals, nal_unit_type};

mod support;

use support::pes_payloads;

const AVC_SPS: u8 = 7;
const HEVC_SPS: u8 = 33;

fn first_sps(rel: &str, codec: NalCodec, sps_type: u8) -> Option<Vec<u8>> {
    let file = test_fixtures::require_bytes(rel, "hrd_fixtures")?;
    pes_payloads(&file).into_values().find_map(|es| {
        iter_annexb_nals(&es)
            .find(|nal| nal_unit_type(codec, nal) == Some(sps_type))
            .map(<[u8]>::to_vec)
    })
}

#[test]
fn h264_capture_states_its_nal_hrd() {
    let Some(sps) = first_sps(
        "ts/melodie-anamorphic-sar-64-45-zenith-tv.ts",
        NalCodec::Avc,
        AVC_SPS,
    ) else {
        return;
    };
    let facts = decode_avc_display_facts(&sps).expect("SPS");
    let hrd = facts.hrd().expect("a VUI hrd_parameters()");
    assert!(hrd.vcl().is_none());
    let cpbs = hrd.nal().expect("NAL HRD");
    assert_eq!(cpbs.len(), 1);
    assert_eq!(cpbs[0].bit_rate(), 1_600_000);
    assert_eq!(cpbs[0].cpb_size(), 800_000);
    assert!(cpbs[0].cbr());
}

#[test]
fn h265_capture_states_its_nal_hrd() {
    let Some(sps) = first_sps(
        "video/dolby-vision/sollevante-dv-p8.1-1080p24-10s.ts",
        NalCodec::Hevc,
        HEVC_SPS,
    ) else {
        return;
    };
    let facts = decode_hevc_display_facts(&sps).expect("SPS");
    let hrd = facts.hrd().expect("a VUI hrd_parameters()");
    assert!(hrd.vcl().is_none());
    let cpbs = hrd.nal().expect("NAL HRD");
    assert_eq!(cpbs.len(), 1);
    assert_eq!(cpbs[0].bit_rate(), 39_062 << 7);
    assert_eq!(cpbs[0].cpb_size(), 39_062 << 8);
    assert!(!cpbs[0].cbr());
}

#[test]
fn a_capture_without_an_hrd_states_none() {
    let Some(sps) = first_sps("ts/h264-aac.ts", NalCodec::Avc, AVC_SPS) else {
        return;
    };
    assert!(decode_avc_display_facts(&sps).unwrap().hrd().is_none());
}
