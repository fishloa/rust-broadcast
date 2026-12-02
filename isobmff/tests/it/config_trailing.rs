//! A codec configuration box whose layout is fixed keeps the bytes that follow
//! it, so a rewrite is byte-identical, and a body shorter than the layout is
//! still a typed error.

use broadcast_core::{Parse, Serialize};
use isobmff::flac::{FlacMetadataBlock, FlacSpecificBox};
use isobmff::mpegh::MHADecoderConfigurationRecord;
use isobmff::opus::OpusSpecificBox;
use isobmff::vp9::Vp9ConfigurationBox;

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
        assert_eq!(parsed.try_to_bytes().unwrap(), body, "{tail} trailing bytes");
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
