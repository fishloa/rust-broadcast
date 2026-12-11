//! The tag-body codecs (§E.4.2, §E.4.3) and the `onMetaData` body (§E.4.1).

use alloc::vec::Vec;

use broadcast_core::wire::Reader;
use broadcast_core::{Parse, Serialize};

use crate::RtmpError;
use crate::amf0::{Amf0Limits, Amf0Value, amf0_parse_values_with};
use crate::flv::{
    AacPacketType, AudioTagHeader, AvcPacketType, CodecId, FrameType, OnMetadata, PublishTrack,
    SET_DATA_FRAME, SoundFormat, SoundRate, SoundSize, SoundType, VideoTagHeader,
};

const TEST_AMF0_LIMITS: Amf0Limits = Amf0Limits {
    max_depth: 32,
    max_values: 4096,
};

/// The 320x240 AVC + 44.1 kHz mono AAC `onMetaData` body a real FFmpeg FLV
/// file carries (`fixtures/flv/av.flv`'s script tag, 172 bytes).
const FLV_AV_METADATA: &[u8] = &[
    0x02, 0x00, 0x0A, 0x6F, 0x6E, 0x4D, 0x65, 0x74, 0x61, 0x44, 0x61, 0x74, 0x61, 0x08, 0x00, 0x00,
    0x00, 0x0D, 0x00, 0x08, 0x64, 0x75, 0x72, 0x61, 0x74, 0x69, 0x6F, 0x6E, 0x00, 0x40, 0x08, 0xCA,
    0xC0, 0x83, 0x12, 0x6E, 0x98, 0x00, 0x05, 0x77, 0x69, 0x64, 0x74, 0x68, 0x00, 0x40, 0x74, 0x00,
    0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x06, 0x68, 0x65, 0x69, 0x67, 0x68, 0x74, 0x00, 0x40, 0x6E,
    0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x0D, 0x76, 0x69, 0x64, 0x65, 0x6F, 0x64, 0x61, 0x74,
    0x61, 0x72, 0x61, 0x74, 0x65, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x09,
    0x66, 0x72, 0x61, 0x6D, 0x65, 0x72, 0x61, 0x74, 0x65, 0x00, 0x40, 0x39, 0x00, 0x00, 0x00, 0x00,
    0x00, 0x00, 0x00, 0x0C, 0x76, 0x69, 0x64, 0x65, 0x6F, 0x63, 0x6F, 0x64, 0x65, 0x63, 0x69, 0x64,
    0x00, 0x40, 0x1C, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x0D, 0x61, 0x75, 0x64, 0x69, 0x6F,
    0x64, 0x61, 0x74, 0x61, 0x72, 0x61, 0x74, 0x65, 0x00, 0x40, 0x58, 0x07, 0xD0, 0x00, 0x00, 0x00,
    0x00, 0x00, 0x0F, 0x61, 0x75, 0x64, 0x69, 0x6F, 0x73, 0x61, 0x6D, 0x70, 0x6C, 0x65, 0x72, 0x61,
    0x74, 0x65, 0x00, 0x40, 0xE5, 0x88, 0x80, 0x00, 0x00, 0x00, 0x00, 0x00, 0x0F, 0x61, 0x75, 0x64,
    0x69, 0x6F, 0x73, 0x61, 0x6D, 0x70, 0x6C, 0x65, 0x73, 0x69, 0x7A, 0x65, 0x00, 0x40, 0x30, 0x00,
    0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x06, 0x73, 0x74, 0x65, 0x72, 0x65, 0x6F, 0x01, 0x00, 0x00,
    0x0C, 0x61, 0x75, 0x64, 0x69, 0x6F, 0x63, 0x6F, 0x64, 0x65, 0x63, 0x69, 0x64, 0x00, 0x40, 0x24,
    0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x07, 0x65, 0x6E, 0x63, 0x6F, 0x64, 0x65, 0x72, 0x02,
    0x00, 0x0D, 0x4C, 0x61, 0x76, 0x66, 0x36, 0x32, 0x2E, 0x31, 0x32, 0x2E, 0x31, 0x30, 0x32, 0x00,
    0x08, 0x66, 0x69, 0x6C, 0x65, 0x73, 0x69, 0x7A, 0x65, 0x00, 0x40, 0xEE, 0x81, 0x40, 0x00, 0x00,
    0x00, 0x00, 0x00, 0x00, 0x09,
];

#[test]
fn si24_is_signed() {
    assert_eq!(Reader::new(&[0x00, 0x00, 0x50]).i24("si24").unwrap(), 80);
    assert_eq!(Reader::new(&[0x00, 0x00, 0x00]).i24("si24").unwrap(), 0);
    assert_eq!(Reader::new(&[0xFF, 0xFF, 0xFF]).i24("si24").unwrap(), -1);
    assert_eq!(
        Reader::new(&[0x80, 0x00, 0x00]).i24("si24").unwrap(),
        -8_388_608
    );
}

#[test]
fn audio_tag_header_byte_layout() {
    let stereo = AudioTagHeader::new(
        SoundFormat::Aac,
        SoundRate::Khz44,
        SoundSize::Bits16,
        SoundType::Stereo,
        Some(AacPacketType::Raw),
    );
    // SoundFormat 10, rate 3, size 1, type stereo(1): 1010_11_1_1 = 0xAF.
    assert_eq!(stereo.first_byte().unwrap(), 0xAF);
    let mono = AudioTagHeader {
        sound_type: SoundType::Mono,
        ..stereo
    };
    // mono: 1010_11_1_0 = 0xAE.
    assert_eq!(mono.first_byte().unwrap(), 0xAE);
}

#[test]
fn an_over_range_code_in_the_first_byte_is_refused_not_masked() {
    let mut buf = [0u8; 16];
    let video = VideoTagHeader::new(
        FrameType::Unknown(0x1F),
        CodecId::Avc,
        Some(AvcPacketType::Nalu),
        None,
    );
    assert!(matches!(
        video.serialize_into(&mut buf),
        Err(RtmpError::FieldOverflow(_))
    ));
    let video = VideoTagHeader::new(FrameType::Keyframe, CodecId::Unknown(0x1F), None, None);
    assert!(matches!(
        video.serialize_into(&mut buf),
        Err(RtmpError::FieldOverflow(_))
    ));
    let audio = AudioTagHeader::new(
        SoundFormat::Reserved(0x1F),
        SoundRate::Khz44,
        SoundSize::Bits16,
        SoundType::Stereo,
        None,
    );
    assert!(matches!(
        audio.first_byte(),
        Err(RtmpError::FieldOverflow(_))
    ));
}

/// An AVC/AAC body without its packet-type byte cannot be written: parsing
/// the bytes back would read coded data as the packet header and lose bytes
/// (#4782).
#[test]
fn an_avc_header_without_a_packet_type_does_not_serialize() {
    let mut header = VideoTagHeader::new(FrameType::Keyframe, CodecId::Avc, None, Some(5));
    header.data = &[1, 2, 3, 4, 5];
    assert!(
        header.to_bytes().is_err(),
        "a body without AVCPacketType would parse back differently"
    );
}

#[test]
fn an_aac_header_without_a_packet_type_does_not_serialize() {
    let mut header = AudioTagHeader::new(
        SoundFormat::Aac,
        SoundRate::Khz44,
        SoundSize::Bits16,
        SoundType::Stereo,
        None,
    );
    header.data = &[0x12, 0x10];
    assert!(
        header.to_bytes().is_err(),
        "a body without AACPacketType would parse back differently"
    );
}

#[test]
fn video_tag_header_round_trips_every_avc_packet_type() {
    for packet_type in [
        AvcPacketType::SequenceHeader,
        AvcPacketType::Nalu,
        AvcPacketType::EndOfSequence,
        AvcPacketType::Unknown(9),
    ] {
        for frame_type in [FrameType::Keyframe, FrameType::Inter, FrameType::VideoInfo] {
            let mut header =
                VideoTagHeader::new(frame_type, CodecId::Avc, Some(packet_type), Some(-40));
            let body = [0x17_u8, 0x02, 0x03];
            header.data = &body;
            let bytes = header.to_bytes().expect("serializes");
            assert_eq!(bytes.len(), header.serialized_len());
            let parsed = VideoTagHeader::parse(&bytes).expect("parses");
            assert_eq!(parsed, header);
        }
    }
}

#[test]
fn audio_tag_header_round_trips_every_aac_packet_type() {
    for packet_type in [
        AacPacketType::SequenceHeader,
        AacPacketType::Raw,
        AacPacketType::Unknown(7),
    ] {
        let mut header = AudioTagHeader::new(
            SoundFormat::Aac,
            SoundRate::Khz44,
            SoundSize::Bits16,
            SoundType::Mono,
            Some(packet_type),
        );
        let body = [0x12_u8, 0x10];
        header.data = &body;
        let bytes = header.to_bytes().expect("serializes");
        assert_eq!(AudioTagHeader::parse(&bytes).expect("parses"), header);
    }
}

/// A codec with no packet layout modelled keeps every byte after the header as
/// data, and writes back exactly what it read.
#[test]
fn a_non_avc_video_body_keeps_its_coded_bytes_opaque() {
    let body = [0x35_u8, 0x00, 0x01, 0x02];
    let parsed = VideoTagHeader::parse(&body).expect("parses");
    assert_eq!(parsed.codec_id, CodecId::On2Vp6Alpha, "nibble 5");
    assert_eq!(parsed.avc_packet_type, None);
    assert_eq!(parsed.data, &body[1..]);
    assert_eq!(parsed.to_bytes().expect("serializes"), body);
}

#[test]
fn a_non_aac_audio_body_keeps_its_coded_bytes_opaque() {
    let body = [0x2F_u8, 0xAA, 0xBB];
    let parsed = AudioTagHeader::parse(&body).expect("parses");
    assert_eq!(parsed.sound_format, SoundFormat::Mp3);
    assert_eq!(parsed.aac_packet_type, None);
    assert_eq!(parsed.to_bytes().expect("serializes"), body);
}

#[test]
fn a_truncated_avc_body_is_not_a_header() {
    let err = VideoTagHeader::parse(&[0x17, 0x01, 0x00]).expect_err("SI24 is cut");
    assert!(matches!(err, RtmpError::BufferTooShort(_)));
    let err = AudioTagHeader::parse(&[0xAF]).expect_err("AACPacketType is cut");
    assert!(matches!(err, RtmpError::BufferTooShort(_)));
    assert!(VideoTagHeader::parse(&[]).is_err());
    assert!(AudioTagHeader::parse(&[]).is_err());
}

/// A `CompositionTime` is an `SI24`: a value past it is refused, never
/// truncated into a different presentation time.
#[test]
fn a_composition_time_outside_si24_is_refused() {
    let header = VideoTagHeader::new(
        FrameType::Keyframe,
        CodecId::Avc,
        Some(AvcPacketType::Nalu),
        Some(1 << 23),
    );
    let err = header.to_bytes().expect_err("past SI24");
    assert!(
        matches!(err, RtmpError::FieldOverflow(ref o) if o.field == "FLV CompositionTime"),
        "{err:?}"
    );
    let header = VideoTagHeader::new(
        FrameType::Keyframe,
        CodecId::Avc,
        Some(AvcPacketType::Nalu),
        Some(-(1 << 23) - 1),
    );
    assert!(header.to_bytes().is_err());
    let mut buf = [0u8; 16];
    let err = header.serialize_into(&mut buf).expect_err("past SI24");
    assert!(
        matches!(err, RtmpError::FieldOverflow(ref o) if o.field == "FLV CompositionTime"),
        "{err:?}"
    );
    let past = VideoTagHeader::new(
        FrameType::Keyframe,
        CodecId::Avc,
        Some(AvcPacketType::Nalu),
        Some(1 << 23),
    );
    assert!(past.serialize_into(&mut buf).is_err());
}

#[test]
fn a_packet_type_for_the_wrong_codec_is_refused_not_written() {
    let header = AudioTagHeader::new(
        SoundFormat::Mp3,
        SoundRate::Khz44,
        SoundSize::Bits16,
        SoundType::Mono,
        Some(AacPacketType::Raw),
    );
    assert!(matches!(
        header.to_bytes(),
        Err(RtmpError::Malformed { .. })
    ));
    let header = VideoTagHeader::new(FrameType::Keyframe, CodecId::SorensonH263, None, Some(1));
    assert!(matches!(
        header.to_bytes(),
        Err(RtmpError::Malformed { .. })
    ));
}

#[test]
fn sound_type_for_channels_follows_the_stereo_rule() {
    assert_eq!(AudioTagHeader::sound_type_for_channels(0), SoundType::Mono);
    assert_eq!(AudioTagHeader::sound_type_for_channels(1), SoundType::Mono);
    assert_eq!(
        AudioTagHeader::sound_type_for_channels(2),
        SoundType::Stereo
    );
    assert_eq!(
        AudioTagHeader::sound_type_for_channels(6),
        SoundType::Stereo
    );
}

/// A real file's script tag reads to the values ExifTool reports.
#[test]
fn the_real_av_on_metadata_body_is_typed() {
    let meta = OnMetadata::parse_body(FLV_AV_METADATA, true, TEST_AMF0_LIMITS)
        .expect("the fixture body parses");
    assert!((meta.duration().expect("duration") - 3.099).abs() < 1e-9);
    assert_eq!(meta.width(), Some(320));
    assert_eq!(meta.height(), Some(240));
    assert_eq!(meta.frame_rate(), Some(25.0));
    assert_eq!(meta.video_codec_id(), Some(7.0));
    assert_eq!(meta.audio_codec_id(), Some(10.0));
    assert_eq!(meta.audio_sample_rate(), Some(44_100));
    assert_eq!(meta.audio_sample_size(), Some(16));
    assert_eq!(meta.stereo(), Some(false));
    assert_eq!(meta.encoder(), Some("Lavf62.12.102"));
    assert_eq!(meta.file_size(), Some(62_474));
    assert_eq!(meta.raw_body(), FLV_AV_METADATA);
    assert_eq!(meta.serialize_into_vec().expect("writes"), FLV_AV_METADATA);
    assert_eq!(
        OnMetadata::parse_body(meta.raw_body(), true, TEST_AMF0_LIMITS).ok(),
        Some(meta)
    );
}

#[test]
fn the_publisher_wrapper_is_understood() {
    let mut wrapped = crate::amf0::Amf0Value::String(SET_DATA_FRAME.into())
        .try_to_bytes()
        .expect("writes");
    wrapped.extend_from_slice(FLV_AV_METADATA);
    let meta =
        OnMetadata::parse(&wrapped, TEST_AMF0_LIMITS).expect("the @setDataFrame form parses");
    assert_eq!(meta.width(), Some(320));
    let stripped = crate::flv::strip_set_data_frame(&wrapped);
    assert_eq!(stripped, FLV_AV_METADATA);
    assert_eq!(
        crate::flv::strip_set_data_frame(FLV_AV_METADATA),
        FLV_AV_METADATA
    );
}

#[test]
fn a_damaged_body_is_not_interpretation() {
    let mut damaged = Vec::from(FLV_AV_METADATA);
    damaged[0] = 0xFF;
    assert_eq!(OnMetadata::parse(&damaged, TEST_AMF0_LIMITS), None);
    assert_eq!(
        OnMetadata::parse(&[0x02, 0x00, 0x00], TEST_AMF0_LIMITS),
        None
    );
    assert_eq!(OnMetadata::parse(&[], TEST_AMF0_LIMITS), None);
}

#[test]
fn the_built_body_states_the_tracks_it_was_given() {
    let tracks = [
        PublishTrack::Video {
            width: 320,
            height: 240,
            avc_config: Vec::new(),
        },
        PublishTrack::Audio {
            sample_rate: 44_100,
            channel_count: 1,
            asc: Vec::new(),
        },
    ];
    let meta = OnMetadata::new(&tracks, Some(3.099)).expect("builds");
    assert_eq!(meta.width(), Some(320));
    assert_eq!(meta.height(), Some(240));
    assert_eq!(meta.video_codec_id(), Some(7.0));
    assert_eq!(meta.audio_codec_id(), Some(10.0));
    assert_eq!(meta.audio_sample_rate(), Some(44_100));
    assert_eq!(meta.stereo(), Some(false));
    let rendered = meta.serialize_into_vec().expect("renders");
    let parsed = OnMetadata::parse_body(&rendered, true, TEST_AMF0_LIMITS)
        .expect("the body it wrote parses");
    assert_eq!(parsed.properties(), meta.properties());
    assert_eq!(parsed.serialize_into_vec().expect("render"), rendered);

    let live = OnMetadata::new(&tracks, None).expect("a live body");
    assert_eq!(live.duration(), None, "a live stream states no length");
}

#[test]
fn a_metadata_without_a_carriable_track_is_refused() {
    let err = OnMetadata::new(&[], Some(1.0)).expect_err("nothing to describe");
    assert!(matches!(err, RtmpError::Malformed { .. }));
}

#[test]
fn a_session_body_keeps_the_source_bytes_and_the_file_size() {
    let tracks = [PublishTrack::Video {
        width: 320,
        height: 240,
        avc_config: Vec::new(),
    }];
    let meta = OnMetadata::with_session(
        &tracks,
        Some(3.099),
        Some((FLV_AV_METADATA, TEST_AMF0_LIMITS)),
        Some(62_474),
    )
    .expect("builds");
    assert_eq!(
        meta.raw_body(),
        FLV_AV_METADATA,
        "the source body is written back byte for byte"
    );
    assert_eq!(meta.file_size(), Some(62_474));
    let mut sized = alloc::vec![0u8; meta.serialized_len()];
    let written = meta.serialize_into(&mut sized).expect("serialises");
    assert_eq!(
        &sized[..written],
        FLV_AV_METADATA,
        "the serialiser writes the retained body, not a rebuilt one"
    );
    let object_form = [
        0x02, 0x00, 0x0A, b'o', b'n', b'M', b'e', b't', b'a', b'D', b'a', b't', b'a', 0x03, 0x00,
        0x05, b'w', b'i', b'd', b't', b'h', 0x00, 0x40, 0x74, 0, 0, 0, 0, 0, 0, 0x00, 0x00, 0x09,
    ];
    let kept = OnMetadata::with_session(
        &tracks,
        None,
        Some((&object_form, TEST_AMF0_LIMITS)),
        Some(9),
    )
    .expect("builds");
    assert_eq!(
        kept.try_to_bytes().expect("serialises"),
        object_form,
        "an Object-form source is written back as the Object it was"
    );
    let built = OnMetadata::with_session(&tracks, Some(3.099), None, Some(7)).expect("builds");
    assert_eq!(built.file_size(), Some(7));
    let rebuilt = built.try_to_bytes().expect("serialises");
    let values = amf0_parse_values_with(&rebuilt, TEST_AMF0_LIMITS)
        .expect("parses")
        .0;
    let Some(Amf0Value::EcmaArray(properties)) = values.last() else {
        panic!("no property array in {values:?}");
    };
    assert!(
        properties
            .iter()
            .any(|(key, value)| key == "filesize" && *value == Amf0Value::Number(7.0)),
        "the file size is written as a filesize Number: {properties:?}"
    );
    assert!(
        !built.raw_body().is_empty(),
        "track-built bodies are rendered"
    );
    let err = OnMetadata::with_session(
        &tracks,
        None,
        Some((&[0x02, 0x00, 0x03, 0x41, 0x42, 0x43], TEST_AMF0_LIMITS)),
        None,
    )
    .expect_err("a handler that is not onMetaData is refused");
    assert!(matches!(err, RtmpError::Malformed { .. }));
}

/// The public `Serialize` impl enforces the same ranges as `to_bytes`: an
/// out-of-range or stray `CompositionTime` is an error, not a silently
/// truncated or dropped field.
#[test]
fn serialize_into_refuses_an_out_of_range_or_stray_composition_time() {
    let mut buf = [0u8; 16];
    let past = VideoTagHeader::new(
        FrameType::Keyframe,
        CodecId::Avc,
        Some(AvcPacketType::Nalu),
        Some(0x0100_0000),
    );
    assert!(matches!(
        past.serialize_into(&mut buf),
        Err(RtmpError::FieldOverflow(_))
    ));
    let stray = VideoTagHeader::new(FrameType::Keyframe, CodecId::SorensonH263, None, Some(5));
    assert!(matches!(
        stray.serialize_into(&mut buf),
        Err(RtmpError::Malformed { .. })
    ));
}

/// A parsed Object-form `onMetaData` re-serialises to the bytes it came from
/// (not as an ECMA array), and a file size stated for a track-built body is
/// written as a `filesize` Number a file can patch.
#[test]
fn on_metadata_serialises_its_retained_body_and_a_stated_file_size() {
    let object_form = [
        0x02, 0x00, 0x0A, 0x6F, 0x6E, 0x4D, 0x65, 0x74, 0x61, 0x44, 0x61, 0x74, 0x61, 0x03, 0x00,
        0x05, 0x77, 0x69, 0x64, 0x74, 0x68, 0x00, 0x40, 0x74, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
        0x00, 0x00, 0x09,
    ];
    let parsed = OnMetadata::parse_body(&object_form, true, TEST_AMF0_LIMITS).expect("parses");
    assert_eq!(parsed.width(), Some(320));
    assert_eq!(parsed.try_to_bytes().expect("serialises"), object_form);

    let tracks = [PublishTrack::Video {
        width: 320,
        height: 240,
        avc_config: Vec::new(),
    }];
    let built = OnMetadata::with_session(&tracks, None, None, Some(62_474)).expect("builds");
    let reparsed = OnMetadata::parse_body(
        &built.try_to_bytes().expect("serialises"),
        false,
        TEST_AMF0_LIMITS,
    )
    .expect("parses");
    assert_eq!(reparsed.file_size(), Some(62_474));
}

#[test]
fn metadata_with_a_zoned_creation_date_parses_and_reports_the_zone() {
    let mut body = Amf0Value::String("onMetaData".into())
        .try_to_bytes()
        .unwrap();
    let array = Amf0Value::EcmaArray(vec![
        ("duration".into(), Amf0Value::Number(2.0)),
        (
            "creationdate".into(),
            Amf0Value::ZonedDate {
                millis: 1.0e12,
                time_zone: 0xFFC4,
            },
        ),
    ]);
    body.extend(array.try_to_bytes().unwrap());
    let (metadata, diagnostics) =
        OnMetadata::parse_body_with_diagnostics(&body, false, TEST_AMF0_LIMITS)
            .expect("a Date time zone must not lose the metadata");
    assert_eq!(metadata.duration(), Some(2.0));
    assert_eq!(diagnostics.len(), 1);
    assert!(OnMetadata::parse(&body, TEST_AMF0_LIMITS).is_some());
}

/// Every nibble value of each `VideoTagHeader`/`AudioTagHeader` code table
/// maps to a variant and back to the same code, and each tabled value keeps
/// its specification label (§E.4.2, §E.4.3).
#[test]
fn every_header_code_round_trips_with_its_label() {
    let frame_names = [
        "unknown",
        "keyframe",
        "inter frame",
        "disposable inter frame",
        "generated keyframe",
        "video info/command frame",
        "reserved",
        "reserved",
    ];
    for code in 0u8..16 {
        let frame = FrameType::from_code(code);
        assert_eq!(frame.to_code(), code);
        let expected = frame_names
            .get(usize::from(code))
            .copied()
            .unwrap_or("unknown");
        assert_eq!(frame.name(), expected, "FrameType {code}");
        assert_eq!(frame.is_keyframe(), code == 1 || code == 4);

        let codec = CodecId::from_code(code);
        assert_eq!(codec.to_code(), code);
        let codec_name = match code {
            2 => "Sorenson H.263",
            3 => "Screen video",
            4 => "On2 VP6",
            5 => "On2 VP6 with alpha channel",
            6 => "Screen video version 2",
            7 => "AVC",
            12 => "HEVC",
            10 | 11 => "unknown",
            _ => "reserved",
        };
        assert_eq!(codec.name(), codec_name, "CodecID {code}");

        let format = SoundFormat::from_code(code);
        assert_eq!(format.to_code(), code);
        let format_name = match code {
            0 => "linear PCM, platform endian",
            1 => "ADPCM",
            2 => "MP3",
            3 => "linear PCM, little endian",
            4 => "Nellymoser 16 kHz mono",
            5 => "Nellymoser 8 kHz mono",
            6 => "Nellymoser",
            7 => "G.711 A-law",
            8 => "G.711 mu-law",
            9 => "ExHeader",
            10 => "AAC",
            11 => "Speex",
            14 => "MP3 8 kHz",
            15 => "device-specific sound",
            _ => "unknown",
        };
        assert_eq!(format.name(), format_name, "SoundFormat {code}");
    }
    for code in 0u8..4 {
        let rate = SoundRate::from_code(code);
        assert_eq!(rate.to_code(), code);
        assert_eq!(
            rate.name(),
            ["5.5 kHz", "11 kHz", "22 kHz", "44 kHz"][usize::from(code)]
        );
    }
    for code in 0u8..2 {
        let size = SoundSize::from_code(code);
        assert_eq!(size.to_code(), code);
        assert_eq!(size.name(), ["8-bit", "16-bit"][usize::from(code)]);
        assert_eq!(size.bits(), [8, 16][usize::from(code)]);
        let kind = SoundType::from_code(code);
        assert_eq!(kind.to_code(), code);
        assert_eq!(kind.name(), ["mono", "stereo"][usize::from(code)]);
    }
    for code in 0u8..4 {
        let avc = AvcPacketType::from_code(code);
        assert_eq!(avc.to_code(), code);
        assert_eq!(
            avc.name(),
            ["sequence header", "NALU", "end of sequence", "unknown"][usize::from(code)]
        );
        let aac = AacPacketType::from_code(code);
        assert_eq!(aac.to_code(), code);
        assert_eq!(
            aac.name(),
            ["sequence header", "raw", "unknown", "unknown"][usize::from(code)]
        );
    }
    assert_eq!(alloc::format!("{}", SoundFormat::from_code(9)), "ExHeader");
    assert_eq!(
        alloc::format!("{}", SoundFormat::from_code(12)),
        "unknown(0x0C)"
    );
    assert_eq!(alloc::format!("{}", CodecId::Avc), "AVC");
}

/// The `Debug` forms name the header fields and the data length, never the
/// coded bytes themselves.
#[test]
fn header_debug_names_fields_not_bytes() {
    let mut video = VideoTagHeader::new(
        FrameType::Inter,
        CodecId::Avc,
        Some(AvcPacketType::Nalu),
        Some(3),
    );
    video.data = &[1, 2, 3];
    let text = alloc::format!("{video:?}");
    assert!(
        text.contains("data_len: 3") && text.contains("composition_time: Some(3)"),
        "{text}"
    );
    let mut audio = AudioTagHeader::new(
        SoundFormat::Aac,
        SoundRate::Khz44,
        SoundSize::Bits16,
        SoundType::Mono,
        Some(AacPacketType::Raw),
    );
    audio.data = &[9, 9];
    let text = alloc::format!("{audio:?}");
    assert!(
        text.contains("data_len: 2") && text.contains("sound_type: Mono"),
        "{text}"
    );
}
