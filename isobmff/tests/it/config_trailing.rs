//! A codec configuration box whose layout is fixed keeps the bytes that follow
//! it, so a rewrite is byte-identical, and a body shorter than the layout is
//! still a typed error.

use broadcast_core::{Parse, Serialize};
use isobmff::ac3::Ac3SpecificBox;
use isobmff::dts::DtsSpecificBox;
use isobmff::flac::{FlacMetadataBlock, FlacSpecificBox};
use isobmff::mpegh::MHADecoderConfigurationRecord;
use isobmff::opus::OpusSpecificBox;
use isobmff::vp9::Vp9ConfigurationBox;
use isobmff::vvc_config::{VvcConfigurationBox, VvcDecoderConfigurationRecord};
use isobmff::{AVCConfigurationBox, HEVCConfigurationBox};

const TRAILER: [u8; 3] = [0xA5, 0x5A, 0x00];

fn carries<T>(canonical: &T)
where
    T: for<'a> Parse<'a, Error = isobmff::Error> + Serialize<Error = isobmff::Error> + PartialEq,
    T: core::fmt::Debug,
{
    let exact = canonical.try_to_bytes().unwrap();
    assert_eq!(T::parse(&exact).unwrap().try_to_bytes().unwrap(), exact);
    for tail in 1..=TRAILER.len() {
        let mut body = exact.clone();
        body.extend_from_slice(&TRAILER[..tail]);
        let parsed = T::parse(&body).unwrap();
        assert_eq!(
            parsed.try_to_bytes().unwrap(),
            body,
            "{tail} trailing bytes"
        );
    }
}

fn opus(family: u8) -> OpusSpecificBox {
    OpusSpecificBox::from_opus_head(&{
        let mut head = b"OpusHead".to_vec();
        head.extend_from_slice(&[1, 2, 0x38, 0x01, 0x80, 0xBB, 0x00, 0x00, 0, 0, family]);
        if family != 0 {
            head.extend_from_slice(&[1, 1, 0, 1]);
        }
        head
    })
    .unwrap()
}

#[test]
fn dops_keeps_what_follows_the_layout() {
    carries(&opus(0));
    carries(&opus(1));
}

#[test]
fn vpcc_keeps_what_follows_the_layout() {
    for init in [Vec::new(), vec![1, 2, 3]] {
        carries(&Vp9ConfigurationBox {
            version: 1,
            flags: 0,
            profile: 0,
            level: 10,
            bit_depth: 8,
            chroma_subsampling: 1,
            video_full_range_flag: false,
            colour_primaries: 2,
            transfer_characteristics: 2,
            matrix_coefficients: 2,
            codec_initialization_data: init,
            trailing: Vec::new(),
        });
    }
}

#[test]
fn mhac_keeps_what_follows_the_layout() {
    carries(&MHADecoderConfigurationRecord::new(0x0B, 2, vec![7; 4]));
    carries(&MHADecoderConfigurationRecord::new(0x0B, 2, Vec::new()));
}

#[test]
fn dfla_keeps_what_follows_the_last_block() {
    carries(&FlacSpecificBox {
        version: 0,
        flags: 0,
        blocks: vec![FlacMetadataBlock {
            last: true,
            block_type: 0,
            data: vec![0x11; 34],
        }],
        trailing: Vec::new(),
    });
}

#[test]
fn a_body_shorter_than_the_layout_is_a_typed_error() {
    let exact = opus(1).try_to_bytes().unwrap();
    assert!(OpusSpecificBox::parse(&exact[..exact.len() - 1]).is_err());
    assert!(MHADecoderConfigurationRecord::parse(&[1, 0x0B]).is_err());
}

#[test]
fn dac3_keeps_what_follows_its_three_bytes() {
    carries(&Ac3SpecificBox {
        fscod: 1,
        bsid: 8,
        bsmod: 0,
        acmod: 7,
        lfeon: true,
        bit_rate_code: 10,
        reserved: Default::default(),
        trailing: Vec::new(),
    });
}

#[test]
fn ddts_keeps_its_reserved_bits_and_what_follows() {
    let boxed = DtsSpecificBox {
        dts_sampling_frequency: 48_000,
        max_bitrate: 1_509_000,
        avg_bitrate: 754_500,
        pcm_sample_depth: 16,
        frame_duration: 1,
        stream_construction: 2,
        core_lfe_present: true,
        core_layout: 9,
        core_size: 0x0200,
        stereo_downmix: false,
        representation_type: 3,
        channel_layout: 0x0003,
        multi_asset_flag: false,
        lbr_duration_mod: false,
        reserved_box_present: true,
        reserved: Default::default(),
        trailing: Vec::new(),
    };
    carries(&boxed);
    let mut body = boxed.try_to_bytes().unwrap();
    *body.last_mut().unwrap() |= 0x15;
    assert_eq!(
        DtsSpecificBox::parse(&body)
            .unwrap()
            .try_to_bytes()
            .unwrap(),
        body
    );
}

fn box_body(file: &str, four_cc: &[u8; 4]) -> Vec<u8> {
    let data = std::fs::read(test_fixtures::path(file)).expect("fixture");
    let at = data
        .windows(4)
        .position(|w| w == four_cc)
        .expect("box present")
        - 4;
    let size = u32::from_be_bytes(data[at..at + 4].try_into().unwrap()) as usize;
    data[at + 8..at + size].to_vec()
}

fn assert_box_keeps_tail<T: Serialize<Error = isobmff::Error>>(
    parse_body: fn(&[u8]) -> Result<T, isobmff::Error>,
    four_cc: &[u8; 4],
    body: &[u8],
) {
    let rewritten = |body: &[u8]| {
        let mut bytes = ((8 + body.len()) as u32).to_be_bytes().to_vec();
        bytes.extend_from_slice(four_cc);
        bytes.extend_from_slice(body);
        (parse_body(body).unwrap().try_to_bytes().unwrap(), bytes)
    };
    let (got, want) = rewritten(body);
    assert_eq!(got, want, "exact body");
    for tail in 1..=TRAILER.len() {
        let mut padded = body.to_vec();
        padded.extend_from_slice(&TRAILER[..tail]);
        let (got, want) = rewritten(&padded);
        assert_eq!(got, want, "{tail} trailing bytes");
    }
}

#[test]
fn avcc_keeps_what_follows_the_record() {
    let body = box_body("mp4/h264-high.mp4", b"avcC");
    assert_box_keeps_tail(AVCConfigurationBox::parse_body, b"avcC", &body);
    let padded = {
        let mut padded = body.clone();
        padded.extend_from_slice(&TRAILER);
        AVCConfigurationBox::parse_body(&padded).unwrap()
    };
    assert_eq!(padded.trailing(), TRAILER);
}

#[test]
fn hvcc_keeps_what_follows_the_record() {
    let body = box_body("mp4/hevc-main.mp4", b"hvcC");
    assert_box_keeps_tail(HEVCConfigurationBox::parse_body, b"hvcC", &body);
}

#[test]
fn vvcc_keeps_what_follows_the_record() {
    let boxed = VvcConfigurationBox::new(VvcDecoderConfigurationRecord {
        length_size_minus_one: 3,
        ptl_present: false,
        ols_idx: 0,
        num_sublayers: 1,
        constant_frame_rate: 0,
        chroma_format_idc: 1,
        bit_depth_minus8: 0,
        ptl: None,
        max_picture_width: 0,
        max_picture_height: 0,
        avg_frame_rate: 0,
        arrays: vec![],
    });
    let bytes = boxed.try_to_bytes().unwrap();
    assert_box_keeps_tail(VvcConfigurationBox::parse_body, b"vvcC", &bytes[8..]);
}

#[test]
fn a_sample_entry_hands_each_child_exactly_its_own_body() {
    use isobmff::Ac3SampleEntry;
    use isobmff::box_support::OpaqueBox;

    let dac3 = Ac3SpecificBox {
        fscod: 1,
        bsid: 8,
        bsmod: 0,
        acmod: 7,
        lfeon: true,
        bit_rate_code: 10,
        reserved: Default::default(),
        trailing: Vec::new(),
    };
    let mut dac3_body = dac3.try_to_bytes().unwrap();
    dac3_body.extend_from_slice(&TRAILER);
    let btrt_body = vec![0u8; 12];
    let child = |box_type: &[u8; 4], data: &[u8]| OpaqueBox {
        box_type: *box_type,
        data: data.to_vec(),
        to_end: false,
        largesize: false,
    };
    let entry = Ac3SampleEntry {
        reserved: [0; 6],
        entry_version: 0,
        reserved_1: [0; 6],
        data_reference_index: 1,
        channelcount: 6,
        samplesize: 16,
        compression_id_and_packet_size: [0; 4],
        samplerate: 48_000,
        quicktime: None,
        config_boxes: vec![child(b"dac3", &dac3_body), child(b"btrt", &btrt_body)],
        trailing: Vec::new(),
    };
    let bytes = entry.try_to_bytes().unwrap();
    let parsed = Ac3SampleEntry::parse(&bytes).unwrap();
    assert_eq!(parsed.config_boxes.len(), 2);
    assert_eq!(parsed.config_boxes[0].data, dac3_body);
    assert_eq!(parsed.config_boxes[1].data, btrt_body);
    assert_eq!(parsed.try_to_bytes().unwrap(), bytes);
    let typed = Ac3SpecificBox::parse(&parsed.config_boxes[0].data).unwrap();
    assert_eq!(typed.trailing, TRAILER);
    assert_eq!(typed.try_to_bytes().unwrap(), dac3_body);
}
