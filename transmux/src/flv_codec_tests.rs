//! The FLV codec mapping, both ways: every sequence start this crate reads
//! is the one it writes for the same configuration.

use super::*;
use alloc::vec;

/// A VP9 `VPCodecConfigurationRecord`: profile 0, level 2.0, 8-bit 4:2:0,
/// BT.709 colour, no initialisation data (the record an `ffmpeg` E-FLV
/// carries after its FullBox prefix).
const VP9_RECORD: [u8; 8] = [0x00, 0x14, 0x82, 0x02, 0x02, 0x02, 0x00, 0x00];

/// The `av1C` the spec authors' `testsrc.flv` opens with.
const AV1_RECORD: [u8; 20] = [
    0x81, 0x24, 0x00, 0x00, 0x0A, 0x0E, 0x20, 0x00, 0x00, 0x24, 0xCF, 0xA7, 0x0D, 0xBF, 0xFF, 0x34,
    0x04, 0x34, 0x00, 0x80,
];

/// The Opus ID header of the real E-FLV files (mono, 312 samples pre-skip,
/// 48 kHz input, family 0).
const OPUS_HEAD: [u8; 19] = [
    b'O', b'p', b'u', b's', b'H', b'e', b'a', b'd', 0x01, 0x01, 0x38, 0x01, 0x80, 0xBB, 0x00, 0x00,
    0x00, 0x00, 0x00,
];

/// STREAMINFO (RFC 9639 §8.2): 4096-sample blocks, 44.1 kHz, stereo, 16-bit.
const STREAMINFO: [u8; 18] = [
    0x10, 0x00, 0x10, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x0A, 0xC4, 0x42, 0xF0, 0x00, 0x00,
    0x00, 0x00,
];

/// `fLaC`, then one last STREAMINFO block (type 0, 34 bytes).
fn flac_sequence_start() -> Vec<u8> {
    let mut out = b"fLaC".to_vec();
    out.extend_from_slice(&[0x80, 0x00, 0x00, 0x22]);
    out.extend_from_slice(&STREAMINFO);
    out.extend_from_slice(&[0u8; 16]);
    out
}

fn video_config_with(
    fourcc: VideoFourCc,
    record: &[u8],
    fallback: (u16, u16),
) -> Result<Option<VideoCodec>, ConfigError> {
    let limits = broadcast_bitstream::Av1Limits::for_profile(broadcast_core::Profile::Headend);
    let mut findings = broadcast_bitstream::Findings::new();
    video_config(fourcc, record, fallback, &limits, &mut findings)
}

fn video(fourcc: VideoFourCc, record: &[u8]) -> VideoCodec {
    match video_config_with(fourcc, record, (640, 360)) {
        Ok(Some(codec)) => codec,
        _ => panic!("{fourcc} record reads"),
    }
}

#[test]
fn vp9_reads_both_record_forms_and_writes_the_specification_one() {
    let spec_form = video(VideoFourCc::Vp9, &VP9_RECORD);
    let mut boxed = vec![1, 0, 0, 0];
    boxed.extend_from_slice(&VP9_RECORD);
    let ffmpeg_form = video(VideoFourCc::Vp9, &boxed);
    assert_eq!(spec_form.config, ffmpeg_form.config);
    let CodecConfig::Vp9 {
        config,
        width,
        height,
    } = &spec_form.config
    else {
        panic!("VP9");
    };
    assert_eq!(
        (config.level, config.bit_depth, *width, *height),
        (0x14, 8, 640, 360)
    );
    assert_eq!(spec_form.nal_length_size, None);
    assert_eq!(
        sequence_start_record(&spec_form.config).unwrap(),
        VP9_RECORD,
        "the record form, without the FullBox prefix"
    );
    let vp8 = video(VideoFourCc::Vp8, &VP9_RECORD);
    assert!(matches!(vp8.config, CodecConfig::Vp8 { .. }));
    assert_eq!(
        carriage(&vp8.config),
        Some(Carriage::Video(VideoFourCc::Vp8))
    );
    assert!(matches!(
        video_config_with(VideoFourCc::Vp9, &[0x00, 0x14], (0, 0)),
        Err(ConfigError::Unreadable)
    ));
}

#[test]
fn av1_takes_its_size_from_the_sequence_header_else_the_metadata() {
    let codec = video(VideoFourCc::Av1, &AV1_RECORD);
    assert_eq!(
        video_shape(&codec.config),
        (980, 540),
        "the sequence header's size"
    );
    assert_eq!(sequence_start_record(&codec.config).unwrap(), AV1_RECORD);
    assert_eq!(
        carriage(&codec.config),
        Some(Carriage::Video(VideoFourCc::Av1))
    );
    let bare = video(VideoFourCc::Av1, &AV1_RECORD[..4]);
    assert_eq!(
        video_shape(&bare.config),
        (640, 360),
        "no configOBUs: the metadata size"
    );
    assert!(matches!(
        video_config_with(VideoFourCc::Av1, &[0x00], (0, 0)),
        Err(ConfigError::Unreadable)
    ));
}

#[test]
fn an_unmapped_fourcc_is_none() {
    assert!(matches!(
        video_config_with(VideoFourCc::Unknown(7), &[1, 2, 3], (0, 0)),
        Ok(None)
    ));
    assert!(matches!(audio_config(AudioFourCc::Ac3, &[1]), Ok(None)));
    assert!(matches!(
        audio_config_from_frame(AudioFourCc::Opus, &[1]),
        Ok(None)
    ));
}

#[test]
fn opus_round_trips_its_id_header() {
    let Ok(Some(config)) = audio_config(AudioFourCc::Opus, &OPUS_HEAD) else {
        panic!("Opus reads");
    };
    let CodecConfig::Opus {
        channel_count,
        sample_rate,
        ..
    } = &config
    else {
        panic!("Opus");
    };
    assert_eq!((*channel_count, *sample_rate), (1, 48_000));
    assert_eq!(sequence_start_record(&config).unwrap(), OPUS_HEAD);
    assert_eq!(audio_shape(&config), (48_000, 1));
    assert!(matches!(
        audio_config(AudioFourCc::Opus, b"OpusTags"),
        Err(ConfigError::Unreadable)
    ));
}

#[test]
fn flac_round_trips_its_signature_and_streaminfo() {
    let start = flac_sequence_start();
    let Ok(Some(config)) = audio_config(AudioFourCc::Flac, &start) else {
        panic!("FLAC reads");
    };
    let CodecConfig::Flac {
        channel_count,
        sample_rate,
        sample_size,
        ..
    } = &config
    else {
        panic!("FLAC");
    };
    assert_eq!(
        (*sample_rate, *channel_count, *sample_size),
        (44_100, 2, 16)
    );
    assert_eq!(sequence_start_record(&config).unwrap(), start);
    assert_eq!(carriage(&config), Some(Carriage::Audio(AudioFourCc::Flac)));
    for broken in [
        b"fLaX".to_vec(),
        b"fLaC\x81\x00\x00\x02\x00\x00".to_vec(),
        b"fLaC\x80\x00\x00\x02\x00\x00".to_vec(),
    ] {
        assert!(
            matches!(
                audio_config(AudioFourCc::Flac, &broken),
                Err(ConfigError::Unreadable)
            ),
            "{broken:02X?}"
        );
    }
}

#[test]
fn aac_reads_its_audio_specific_config() {
    let Ok(Some(config)) = audio_config(AudioFourCc::Aac, &[0x12, 0x10]) else {
        panic!("AAC reads");
    };
    assert_eq!(audio_shape(&config), (44_100, 2));
    assert_eq!(carriage(&config), Some(Carriage::LegacyAac));
    assert!(sequence_start_record(&config).unwrap().is_empty());
    assert!(matches!(aac_config(&[0xF8]), Err(ConfigError::Unreadable)));
}

#[test]
fn frame_configured_codecs_read_their_first_frame() {
    let eac3 = test_harness::ac3::seven_one_eac3_es();
    let Ok(Some(config)) = audio_config_from_frame(AudioFourCc::Eac3, &eac3) else {
        panic!("E-AC-3 reads");
    };
    assert_eq!(carriage(&config), Some(Carriage::Audio(AudioFourCc::Eac3)));
    assert!(sequence_start_record(&config).unwrap().is_empty());
    assert!(matches!(
        audio_config_from_frame(AudioFourCc::Eac3, &[0u8; 8]),
        Err(ConfigError::Unreadable)
    ));
    assert!(matches!(
        audio_config_from_frame(AudioFourCc::Ac3, &[0u8; 8]),
        Err(ConfigError::Unreadable)
    ));
    let mut mp3 = vec![0xFF, 0xFB, 0x90, 0x64];
    mp3.resize(417, 0);
    let Ok(Some(config)) = audio_config_from_frame(AudioFourCc::Mp3, &mp3) else {
        panic!("MP3 reads");
    };
    assert_eq!(audio_shape(&config), (44_100, 2));
    assert_eq!(
        carriage(&config),
        Some(Carriage::LegacyMp3),
        "44.1 kHz MP3 keeps the Annex E SoundFormat 2 every reader knows"
    );
    assert!(matches!(
        audio_config_from_frame(AudioFourCc::Mp3, &[0u8; 4]),
        Err(ConfigError::Unreadable)
    ));
}

#[test]
fn carriage_marks_video_and_refuses_what_flv_cannot_carry() {
    assert!(Carriage::LegacyAvc.is_video());
    assert!(Carriage::Video(VideoFourCc::Hevc).is_video());
    assert!(!Carriage::LegacyAac.is_video());
    assert!(!Carriage::Audio(AudioFourCc::Opus).is_video());
    let vorbis = CodecConfig::Vorbis {
        codec_private: Vec::new(),
        channels: 2,
        sample_rate: 48_000,
    };
    assert_eq!(carriage(&vorbis), None);
    assert_eq!(audio_shape(&vorbis), (0, 0));
    assert_eq!(video_shape(&vorbis), (0, 0));
}

/// The real HEVC `hvcC` of an `ffmpeg` E-FLV: the size comes from its SPS,
/// the NAL length size is kept for the samples, and the record written back
/// states 4-byte lengths.
#[test]
fn hevc_takes_its_size_from_the_sps() {
    let Some(file) =
        test_fixtures::require_bytes("rtmp/enhanced/gen-hevc-opus.flv", "flv_codec_tests")
    else {
        return;
    };
    let needle = b"hvc1";
    let at = file
        .windows(needle.len())
        .position(|w| w == needle)
        .expect("the HEVC sequence start");
    let tag_start = at - rtmp_runtime::flv::FLV_TAG_HEADER_LEN - 1;
    let size = usize::try_from(u32::from_be_bytes([
        0,
        file[tag_start + 1],
        file[tag_start + 2],
        file[tag_start + 3],
    ]))
    .unwrap();
    let record = &file[at + needle.len()..tag_start + rtmp_runtime::flv::FLV_TAG_HEADER_LEN + size];
    let codec = video(VideoFourCc::Hevc, record);
    assert_eq!(video_shape(&codec.config), (320, 240));
    assert_eq!(codec.nal_length_size, Some(4));
    let written = sequence_start_record(&codec.config).unwrap();
    assert_eq!(
        written, record,
        "a 4-byte-length hvcC is written back unchanged"
    );
    assert!(matches!(
        video_config_with(VideoFourCc::Hevc, &record[..10], (0, 0)),
        Err(ConfigError::Unreadable)
    ));
}
