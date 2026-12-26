#![cfg(feature = "std")]
//! `nominal_frame_rate_millihertz` — H.264 SPS VUI timing only.

use broadcast_bitstream::sps::decode_hevc_vui_timing;
use broadcast_core::Parse;
use isobmff::nalu_types::{HevcNalArray, HevcNalUnit};
use isobmff::{HEVCConfigurationBox, HEVCDecoderConfigurationRecord};
use transmux::CodecConfig;
use transmux::nominal_frame_rate;

// Re-exported? nominal_frame_rate is in transmux root.

// Re-exported? nominal_frame_rate is in transmux root.
const HEVC_SPS_NUT: u8 = 33;

fn find_box<'a>(data: &'a [u8], four_cc: &[u8; 4]) -> Option<&'a [u8]> {
    let mut offset = 0usize;
    while offset + 8 <= data.len() {
        let size = u32::from_be_bytes(data[offset..offset + 4].try_into().ok()?) as usize;
        if size < 8 {
            break;
        }
        let ty = &data[offset + 4..offset + 8];
        let body = &data[offset + 8..offset + size];
        if ty == four_cc {
            return Some(body);
        }
        offset += size;
    }
    None
}

fn extract_hevc_sps(path: &str) -> Vec<u8> {
    let file = std::fs::read(test_fixtures::path(path)).expect("fixture must exist");
    let moov = find_box(&file, b"moov").expect("moov");
    let trak = find_box(moov, b"trak").expect("trak");
    let mdia = find_box(trak, b"mdia").expect("mdia");
    let minf = find_box(mdia, b"minf").expect("minf");
    let stbl = find_box(minf, b"stbl").expect("stbl");
    let stsd_body = find_box(stbl, b"stsd").expect("stsd");
    let entries = &stsd_body[8..];
    let hvc1_body = find_box(entries, b"hev1").expect("hev1");
    let config_region = &hvc1_body[78..];
    let hvcc_body = find_box(config_region, b"hvcC").expect("hvcC");
    let record = HEVCDecoderConfigurationRecord::parse(hvcc_body).expect("hvcC parse");
    let sps_array = record
        .arrays
        .iter()
        .find(|a| a.nal_unit_type == HEVC_SPS_NUT)
        .expect("SPS array");
    sps_array.nalus[0].get().to_vec()
}

fn hevc_config(sps: Vec<u8>) -> CodecConfig {
    let record = HEVCDecoderConfigurationRecord {
        reserved: isobmff::HvcCReserved::default(),
        configuration_version: 1,
        general_profile_space: 0,
        general_tier_flag: false,
        general_profile_idc: 1,
        general_profile_compatibility_flags: 0,
        general_constraint_indicator_flags: 0,
        general_level_idc: 93,
        min_spatial_segmentation_idc: 0,
        parallelism_type: 0,
        chroma_format_idc: 1,
        bit_depth_luma_minus8: 0,
        bit_depth_chroma_minus8: 0,
        avg_frame_rate: 0,
        constant_frame_rate: 0,
        num_temporal_layers: 1,
        temporal_id_nested: true,
        length_size_minus_one: 3,
        arrays: vec![HevcNalArray {
            array_completeness: true,
            reserved: false,
            nal_unit_type: 33,
            nalus: vec![HevcNalUnit::new(sps)],
        }],
    };
    CodecConfig::Hevc {
        config: HEVCConfigurationBox::new(record),
        width: 320,
        height: 240,
    }
}

struct VuiRow {
    fixture: &'static str,
    vui: Option<(u32, u32, bool, bool, Option<u32>)>,
    rate: Option<(u32, transmux::FrameRateBasis)>,
}

#[test]
fn hevc_vui_timing_and_nominal_rate_per_fixture() {
    use transmux::FrameRateBasis::{Convention, Normative};
    let rows = [
        VuiRow {
            fixture: "hevc-vui-hrd",
            vui: Some((1, 25, false, false, Some(1))),
            rate: Some((25_000, Normative)),
        },
        VuiRow {
            fixture: "hevc-vui-ntsc",
            vui: Some((1001, 30000, false, false, None)),
            rate: Some((29_970, Convention)),
        },
        VuiRow {
            fixture: "hevc-vui-field",
            vui: Some((1, 25, true, true, None)),
            rate: None,
        },
        VuiRow {
            fixture: "hevc-vui-field-hrd",
            vui: Some((1, 25, true, true, Some(1))),
            rate: Some((12_500, Normative)),
        },
        VuiRow {
            fixture: "hevc-main",
            vui: None,
            rate: Some((25_000, Convention)),
        },
    ];
    for r in rows {
        let sps = extract_hevc_sps(&format!("mp4/{}.mp4", r.fixture));
        if let Some((tick, scale, field_seq, ffi, hrd)) = r.vui {
            let t = decode_hevc_vui_timing(&sps).unwrap().unwrap();
            assert_eq!(t.num_units_in_tick(), tick, "{}", r.fixture);
            assert_eq!(t.time_scale(), scale, "{}", r.fixture);
            assert_eq!(t.field_seq(), field_seq, "{}", r.fixture);
            assert_eq!(t.frame_field_info_present(), ffi, "{}", r.fixture);
            assert_eq!(t.hrd_fixed_pic_rate(), hrd, "{}", r.fixture);
        }
        assert_eq!(
            nominal_frame_rate(&hevc_config(sps)),
            r.rate,
            "{}",
            r.fixture
        );
    }
}

#[test]
fn real_h264_fixture_with_vui_timing() {
    let data = test_fixtures::require_bytes("ts/h264-aac.ts", "frame_rate").expect("fixture");
    let media = test_harness::collect::media_from_ts(&data).expect("demux");
    let spec = media
        .tracks
        .into_iter()
        .find(|t| matches!(t.spec.config, CodecConfig::Avc { .. }))
        .expect("video track");
    assert_eq!(
        transmux::nominal_frame_rate_millihertz(&spec.spec.config),
        Some(25_000)
    );
    assert_eq!(
        transmux::nominal_frame_rate(&spec.spec.config),
        Some((25_000, transmux::FrameRateBasis::Convention))
    );
}

#[test]
fn missing_sps_yields_none() {
    use isobmff::AVCConfigurationBox;
    let cfg = CodecConfig::Avc {
        config: AVCConfigurationBox::new(isobmff::AVCDecoderConfigurationRecord {
            configuration_version: 1,
            profile_indication: 66,
            profile_compatibility: 0,
            level_indication: 30,
            length_size_minus_one: 3,
            sps: vec![],
            pps: vec![],
            chroma_format: None,
            bit_depth_luma_minus8: None,
            bit_depth_chroma_minus8: None,
            sps_ext: vec![],
        }),
        width: 640,
        height: 360,
    };
    assert_eq!(transmux::nominal_frame_rate_millihertz(&cfg), None);
}

/// The #204 label pair for [`transmux::FrameRateBasis`]: the spec tokens, with
/// `Display` equal to `name()`.
#[test]
fn frame_rate_basis_labels_are_the_documented_tokens() {
    use transmux::FrameRateBasis::{Convention, Normative};
    assert_eq!(Normative.name(), "normative");
    assert_eq!(Convention.name(), "convention");
    assert_eq!(Normative.to_string(), "normative");
    assert_eq!(Convention.to_string(), "convention");
}

/// H.266: the SPS HRD states a fixed picture interval (1/25 s tick, one tick per
/// picture); ffprobe reports 25/1 for the same files.
#[test]
fn real_vvc_fixtures_state_their_frame_rate_in_the_sps_hrd() {
    let ts =
        test_fixtures::require_bytes("ts/vvc/ffmpeg-vvc-main10.ts", "frame_rate").expect("fixture");
    let media = test_harness::collect::media_from_ts(&ts).expect("demux");
    let spec = media
        .tracks
        .into_iter()
        .find(|t| matches!(t.spec.config, CodecConfig::Vvc { .. }))
        .expect("VVC track");
    assert_eq!(
        nominal_frame_rate(&spec.spec.config),
        Some((25_000, transmux::FrameRateBasis::Normative))
    );
}
