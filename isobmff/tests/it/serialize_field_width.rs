//! A serializer refuses a value that does not fit its field instead of
//! writing different bits (the `& MASK` wrap, #4615 and its sweep).

use broadcast_core::{Parse, Serialize};
use isobmff::Error;
use isobmff::av1::Av1ConfigurationBox;
use isobmff::cenc::TrackEncryptionBox;
use isobmff::dovi::{
    DOVI_RESERVED_LEN, DoviBlSignalCompatibilityId, DoviDecoderConfigurationRecord,
    pack_config_word,
};
use isobmff::dts::DtsSpecificBox;
use isobmff::flac::{FlacMetadataBlock, FlacSpecificBox};

const AV1C_BODY: [u8; 4] = [0x81, 0x00, 0x0C, 0x00];

fn refused<T: Serialize<Error = Error>>(value: &T) -> bool {
    let mut out = vec![0u8; value.serialized_len()];
    matches!(value.serialize_into(&mut out), Err(Error::FieldOverflow(_)))
}

#[test]
fn av1c_refuses_fields_wider_than_their_bits() {
    let base = Av1ConfigurationBox::parse(&AV1C_BODY).expect("parse");
    let mut wide = base.clone();
    wide.seq_profile = 8;
    assert!(refused(&wide));
    let mut wide = base.clone();
    wide.seq_level_idx_0 = 32;
    assert!(refused(&wide));
    let mut wide = base.clone();
    wide.chroma_sample_position = 4;
    assert!(refused(&wide));
    let mut wide = base.clone();
    wide.version = 128;
    assert!(refused(&wide));
    assert!(!refused(&base));
}

#[test]
fn flac_refuses_a_block_type_wider_than_seven_bits() {
    let flac = FlacSpecificBox {
        version: 0,
        flags: 0,
        blocks: vec![FlacMetadataBlock {
            last: true,
            block_type: 0x80,
            data: vec![0; 34],
        }],
        trailing: Vec::new(),
    };
    assert!(refused(&flac));
}

#[test]
fn tenc_refuses_a_crypt_or_skip_block_wider_than_a_nibble() {
    let base = TrackEncryptionBox {
        wire: Default::default(),
        version: 1,
        default_crypt_byte_block: 1,
        default_skip_byte_block: 9,
        default_is_protected: 1,
        default_per_sample_iv_size: 8,
        default_kid: [0x11; 16],
        default_constant_iv: None,
    };
    assert!(!refused(&base));
    let mut wide = base.clone();
    wide.default_crypt_byte_block = 16;
    assert!(refused(&wide));
    let mut wide = base.clone();
    wide.default_skip_byte_block = 16;
    assert!(refused(&wide));
}

#[test]
fn dovi_refuses_a_profile_or_level_wider_than_its_bits() {
    let base = DoviDecoderConfigurationRecord {
        version_major: 1,
        version_minor: 0,
        profile: 8,
        level: 6,
        rpu_present: true,
        el_present: false,
        bl_present: true,
        bl_signal_compatibility_id: DoviBlSignalCompatibilityId::None,
        reserved: [0; DOVI_RESERVED_LEN],
    };
    assert!(pack_config_word(&base).is_ok());
    let mut wide = base;
    wide.profile = 128;
    assert!(matches!(
        pack_config_word(&wide),
        Err(Error::FieldOverflow(_))
    ));
    let mut wide = base;
    wide.level = 64;
    assert!(matches!(
        pack_config_word(&wide),
        Err(Error::FieldOverflow(_))
    ));
}

#[test]
fn ddts_refuses_a_field_wider_than_its_bits() {
    let base = DtsSpecificBox {
        dts_sampling_frequency: 48_000,
        max_bitrate: 1_536_000,
        avg_bitrate: 1_536_000,
        pcm_sample_depth: 24,
        frame_duration: 1,
        stream_construction: 1,
        core_lfe_present: false,
        core_layout: 9,
        core_size: 1024,
        stereo_downmix: false,
        representation_type: 0,
        channel_layout: 0x0003,
        multi_asset_flag: false,
        lbr_duration_mod: false,
        reserved_box_present: false,
        reserved: Default::default(),
        trailing: Vec::new(),
    };
    assert!(!refused(&base));
    let mut wide = base.clone();
    wide.frame_duration = 4;
    assert!(refused(&wide));
    let mut wide = base.clone();
    wide.stream_construction = 32;
    assert!(refused(&wide));
    let mut wide = base.clone();
    wide.core_layout = 64;
    assert!(refused(&wide));
    let mut wide = base.clone();
    wide.core_size = 0x4000;
    assert!(refused(&wide));
    let mut wide = base;
    wide.representation_type = 8;
    assert!(refused(&wide));
}

fn serializes<T: Serialize<Error = Error>>(value: &T) {
    value.try_to_bytes().expect("an in-range value serializes");
}

fn round_trips<T>(value: &T)
where
    T: for<'a> Parse<'a, Error = Error> + Serialize<Error = Error> + PartialEq + core::fmt::Debug,
{
    let bytes = value.try_to_bytes().expect("an in-range value serializes");
    assert_eq!(&T::parse(&bytes).expect("parse back"), value);
}

fn avc_record() -> isobmff::AVCDecoderConfigurationRecord {
    isobmff::AVCDecoderConfigurationRecord::parse(&[
        0x01, 0x42, 0x00, 0x1E, 0xFF, 0xE1, 0x00, 0x04, 0x67, 0x42, 0x00, 0x1E, 0x01, 0x00, 0x04,
        0x68, 0xCE, 0x3C, 0x80,
    ])
    .expect("avcC record")
}

#[test]
fn avcc_refuses_a_length_size_wider_than_two_bits() {
    let mut record = avc_record();
    assert!(!refused(&record));
    record.length_size_minus_one = 4;
    assert!(refused(&record));
}

#[test]
fn tran_refuses_a_conversion_idc_wider_than_two_bits() {
    let mut max = isobmff::avc_config::TranscodingInfoBox::new(3);
    round_trips(&max);
    max = isobmff::avc_config::TranscodingInfoBox::new(4);
    assert!(refused(&max));
}

fn vvc_record() -> isobmff::VvcDecoderConfigurationRecord {
    isobmff::VvcDecoderConfigurationRecord {
        length_size_minus_one: 3,
        ptl_present: true,
        ols_idx: 0,
        num_sublayers: 1,
        constant_frame_rate: 0,
        chroma_format_idc: 1,
        bit_depth_minus8: 2,
        ptl: Some(isobmff::VvcPtlRecord {
            num_bytes_constraint_info: 0,
            general_profile_idc: 1,
            general_tier_flag: false,
            general_level_idc: 51,
            ptl_frame_only_constraint_flag: true,
            ptl_multilayer_enabled_flag: false,
            general_constraint_info: Vec::new(),
            sublayer_level_present: Vec::new(),
            sublayer_level_idc: Vec::new(),
            sub_profile_idc: Vec::new(),
        }),
        max_picture_width: 1920,
        max_picture_height: 1080,
        avg_frame_rate: 0,
        arrays: vec![isobmff::VvcNalArray::new(
            true,
            isobmff::VvcNalUnitType::Sps.to_u8(),
            vec![vec![0x00, 0x79, 0x01]],
        )],
    }
}

#[test]
fn vvcc_refuses_a_field_wider_than_its_bits() {
    let base = vvc_record();
    assert!(!refused(&base));
    let mut wide = base.clone();
    wide.length_size_minus_one = 4;
    assert!(refused(&wide));
    let mut wide = base.clone();
    wide.ols_idx = 512;
    assert!(refused(&wide));
    let mut wide = base.clone();
    wide.num_sublayers = 8;
    assert!(refused(&wide));
    let mut wide = base.clone();
    wide.constant_frame_rate = 4;
    assert!(refused(&wide));
    let mut wide = base.clone();
    wide.chroma_format_idc = 4;
    assert!(refused(&wide));
    let mut wide = base.clone();
    wide.bit_depth_minus8 = 8;
    assert!(refused(&wide));
    let mut wide = base.clone();
    wide.arrays[0].nal_unit_type = 32;
    assert!(refused(&wide));
    let mut wide = base.clone();
    wide.arrays[0].nalus = vec![Vec::new(); usize::from(u16::MAX) + 1];
    assert!(refused(&wide));
    let mut wide = base.clone();
    wide.arrays[0].nalus = vec![vec![0; usize::from(u16::MAX) + 1]];
    assert!(refused(&wide));
    let mut wide = base.clone();
    wide.arrays = vec![wide.arrays[0].clone(); usize::from(u8::MAX) + 1];
    assert!(refused(&wide));
    let mut wide = base.clone();
    if let Some(ptl) = wide.ptl.as_mut() {
        ptl.general_profile_idc = 128;
    }
    assert!(refused(&wide));
    let mut wide = base.clone();
    if let Some(ptl) = wide.ptl.as_mut() {
        ptl.num_bytes_constraint_info = 64;
        ptl.general_constraint_info = vec![0; 64];
    }
    assert!(refused(&wide));
    let mut wide = base.clone();
    if let Some(ptl) = wide.ptl.as_mut() {
        ptl.sub_profile_idc = vec![0; usize::from(u8::MAX) + 1];
    }
    assert!(refused(&wide));
}

#[test]
fn vvcc_largest_in_range_fields_round_trip() {
    let mut max = vvc_record();
    max.ols_idx = 511;
    max.num_sublayers = 7;
    max.constant_frame_rate = 3;
    max.chroma_format_idc = 3;
    max.bit_depth_minus8 = 7;
    max.arrays[0].nal_unit_type = 31;
    if let Some(ptl) = max.ptl.as_mut() {
        ptl.general_profile_idc = 127;
        ptl.sublayer_level_present = vec![false; 6];
    }
    let bytes = max.try_to_bytes().expect("in-range record serializes");
    let parsed = isobmff::VvcDecoderConfigurationRecord::parse(&bytes).expect("parse");
    assert_eq!(parsed, max);
}

#[test]
fn esds_refuses_a_field_wider_than_its_bits() {
    let base = isobmff::mp4esds::EsdsBox::for_stream(1, 0x40, 5, 0, 0, Some(vec![0x12, 0x08]));
    assert!(!refused(&base));
    let mut wide = base.clone();
    wide.es_descriptor.stream_priority = 32;
    assert!(refused(&wide));
    let mut wide = base.clone();
    if let Some(config) = wide.es_descriptor.decoder_config.as_mut() {
        config.stream_type = isobmff::mp4esds::StreamType::new(64);
    }
    assert!(refused(&wide));
    let mut max = base;
    max.es_descriptor.stream_priority = 31;
    if let Some(config) = max.es_descriptor.decoder_config.as_mut() {
        config.stream_type = isobmff::mp4esds::StreamType::new(63);
    }
    serializes(&max);
}

#[test]
fn iods_refuses_an_object_descriptor_id_wider_than_ten_bits() {
    let od = isobmff::mp4esds::ObjectDescriptor::new(1024);
    assert!(refused(&od));
    serializes(&isobmff::mp4esds::ObjectDescriptor::new(1023));
}

#[test]
fn iloc_refuses_a_field_size_the_nibble_cannot_name() {
    let mut iloc = isobmff::item::ItemLocationBox::new();
    assert!(iloc.set_field_sizes(16, 4, 0, 0).is_err());
    assert!(iloc.set_field_sizes(4, 4, 0, 16).is_err());
    iloc.set_field_sizes(8, 8, 8, 0).expect("8 is a width");
    round_trips(&iloc);
}

#[test]
fn padb_refuses_a_padding_count_wider_than_three_bits() {
    let max = isobmff::sample_tables_extra::PaddingBitsBox::new(vec![7, 7, 0]);
    round_trips(&max);
    assert!(refused(&isobmff::sample_tables_extra::PaddingBitsBox::new(
        vec![8]
    )));
    assert!(refused(&isobmff::sample_tables_extra::PaddingBitsBox::new(
        vec![1, 8]
    )));
}

#[test]
fn hint_boxes_refuse_a_field_wider_than_its_bits() {
    use isobmff::hint::{PatBox, TimestampSynchronyBox, TsTimingBox};
    round_trips(&TimestampSynchronyBox::new(3));
    assert!(refused(&TimestampSynchronyBox::new(4)));
    round_trips(&TsTimingBox::new(1, 0x1FFF));
    assert!(refused(&TsTimingBox::new(2, 0)));
    assert!(refused(&TsTimingBox::new(0, 0x2000)));
    round_trips(&PatBox::new(0x1FFF, &[0x00]));
    assert!(refused(&PatBox::new(0x2000, &[0x00])));
}

#[test]
fn rtp_packet_refuses_a_field_wider_than_its_bits() {
    use isobmff::hint::{RtpPacket, RtpSample};
    let mut max = RtpSample::new();
    max.push_packet(RtpPacket::new(0, 127, 0, 15));
    serializes(&max);
    let mut wide = RtpSample::new();
    wide.push_packet(RtpPacket::new(0, 128, 0, 0));
    assert!(refused(&wide));
    let mut wide = RtpSample::new();
    wide.push_packet(RtpPacket::new(0, 0, 0, 16));
    assert!(refused(&wide));
}
