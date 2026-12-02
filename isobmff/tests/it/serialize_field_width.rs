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
