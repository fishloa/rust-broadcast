//! E-RTMP v2 tag bodies ("Enhanced Video", "Enhanced Audio", "Multitrack").

use alloc::string::ToString;
use alloc::vec;
use alloc::vec::Vec;

use broadcast_core::{Parse, Serialize};

use super::*;
use crate::flv::{AacPacketType, SoundRate, SoundSize, SoundType};

const LIMITS: Amf0Limits = Amf0Limits {
    max_depth: 16,
    max_values: 1024,
};

fn round_trip_video(bytes: &[u8]) -> ExVideoTag<'_> {
    let tag = ExVideoTag::parse(bytes).expect("parses");
    assert_eq!(tag.serialized_len(), bytes.len(), "{tag:?}");
    assert_eq!(tag.try_to_bytes().expect("serializes"), bytes, "{tag:?}");
    tag
}

fn round_trip_audio(bytes: &[u8]) -> ExAudioTag<'_> {
    let tag = ExAudioTag::parse(bytes).expect("parses");
    assert_eq!(tag.serialized_len(), bytes.len(), "{tag:?}");
    assert_eq!(tag.try_to_bytes().expect("serializes"), bytes, "{tag:?}");
    tag
}

/// The two FourCC numbers the specification spells out ("Enhancing
/// onMetaData").
#[test]
fn fourcc_metadata_numbers_match_the_specification_examples() {
    assert_eq!(AudioFourCc::Opus.to_metadata_id(), 1_332_770_163.0);
    assert_eq!(VideoFourCc::Av1.to_metadata_id(), 1_635_135_537.0);
    assert_eq!(
        AudioFourCc::from_metadata_id(1_332_770_163.0),
        Some(AudioFourCc::Opus)
    );
    assert_eq!(VideoFourCc::from_metadata_id(7.5), None);
    assert_eq!(VideoFourCc::from_metadata_id(-1.0), None);
    assert_eq!(
        VideoFourCc::from_metadata_id(7.0),
        Some(VideoFourCc::Unknown(7))
    );
}

#[test]
fn every_fourcc_round_trips_with_its_label() {
    for (codec, bytes) in [
        (VideoFourCc::Vp8, *b"vp08"),
        (VideoFourCc::Vp9, *b"vp09"),
        (VideoFourCc::Av1, *b"av01"),
        (VideoFourCc::Avc, *b"avc1"),
        (VideoFourCc::Hevc, *b"hvc1"),
        (VideoFourCc::Vvc, *b"vvc1"),
    ] {
        assert_eq!(VideoFourCc::from_bytes(bytes), codec);
        assert_eq!(codec.to_bytes(), bytes);
        assert_eq!(codec.name().as_bytes(), &bytes);
        assert_eq!(
            codec.has_composition_time(),
            matches!(
                codec,
                VideoFourCc::Avc | VideoFourCc::Hevc | VideoFourCc::Vvc
            )
        );
    }
    for (codec, bytes) in [
        (AudioFourCc::Ac3, *b"ac-3"),
        (AudioFourCc::Eac3, *b"ec-3"),
        (AudioFourCc::Opus, *b"Opus"),
        (AudioFourCc::Mp3, *b".mp3"),
        (AudioFourCc::Flac, *b"fLaC"),
        (AudioFourCc::Aac, *b"mp4a"),
    ] {
        assert_eq!(AudioFourCc::from_bytes(bytes), codec);
        assert_eq!(codec.to_bytes(), bytes);
        assert_eq!(codec.name().as_bytes(), &bytes);
    }
    let unknown = VideoFourCc::from_bytes(*b"xyz1");
    assert_eq!(unknown.to_bytes(), *b"xyz1");
    assert_eq!(unknown.to_string(), "unknown(0x78797A31)");
    assert_eq!(AudioFourCc::Opus.to_string(), "Opus");
}

#[test]
fn every_code_table_round_trips_with_its_label() {
    let video = [
        "SequenceStart",
        "CodedFrames",
        "SequenceEnd",
        "CodedFramesX",
        "Metadata",
        "MPEG2TSSequenceStart",
        "Multitrack",
        "ModEx",
    ];
    for code in 0u8..16 {
        let t = VideoPacketType::from_code(code);
        assert_eq!(t.to_code(), code);
        assert_eq!(
            t.name(),
            video.get(usize::from(code)).copied().unwrap_or("reserved")
        );
        let a = AudioPacketType::from_code(code);
        assert_eq!(a.to_code(), code);
        let audio = match code {
            0 => "SequenceStart",
            1 => "CodedFrames",
            2 => "SequenceEnd",
            4 => "MultichannelConfig",
            5 => "Multitrack",
            7 => "ModEx",
            _ => "reserved",
        };
        assert_eq!(a.name(), audio);
        let m = AvMultitrackType::from_code(code);
        assert_eq!(m.to_code(), code);
        assert_eq!(
            m.name(),
            ["OneTrack", "ManyTracks", "ManyTracksManyCodecs"]
                .get(usize::from(code))
                .copied()
                .unwrap_or("reserved")
        );
        let x = ModExType::from_code(code);
        assert_eq!(x.to_code(), code);
        assert_eq!(
            x.name(),
            if code == 0 {
                "TimestampOffsetNano"
            } else {
                "reserved"
            }
        );
        let c = VideoCommand::from_code(code);
        assert_eq!(c.to_code(), code);
        assert_eq!(
            c.name(),
            ["StartSeek", "EndSeek"]
                .get(usize::from(code))
                .copied()
                .unwrap_or("reserved")
        );
    }
    for code in 0u8..=255 {
        let ch = AudioChannel::from_code(code);
        assert_eq!(ch.to_code(), code);
        let reserved = (24..0xFE).contains(&code);
        assert_eq!(ch.name() == "reserved", reserved, "{code}");
    }
    assert_eq!(AudioChannel::from_code(18).name(), "LowFrequency2");
    assert_eq!(AudioChannel::from_code(0xFE).name(), "Unused");
    assert_eq!(VideoPacketType::from_code(9).to_string(), "reserved(0x09)");
    for (order, name, code) in [
        (ChannelOrder::Unspecified, "Unspecified", 0),
        (ChannelOrder::Native(AudioChannelMask::new(3)), "Native", 1),
        (ChannelOrder::Custom(Vec::new()), "Custom", 2),
        (ChannelOrder::Reserved(9), "reserved", 9),
    ] {
        assert_eq!(order.name(), name);
        assert_eq!(order.to_code(), code);
    }
    assert_eq!(ExTracks::Single(0u8).name(), "single track");
}

#[test]
fn channel_mask_flags_compose() {
    let stereo = AudioChannelMask::FRONT_LEFT.union(AudioChannelMask::FRONT_RIGHT);
    assert_eq!(stereo.get(), 3);
    assert!(stereo.contains(AudioChannelMask::FRONT_RIGHT));
    assert!(!stereo.contains(AudioChannelMask::FRONT_CENTER));
    assert_eq!(AudioChannelMask::BOTTOM_FRONT_RIGHT.get(), 0x0080_0000);
}

/// A real `ffmpeg` HEVC `CodedFrames` body: `IsExVideoHeader`, keyframe,
/// `hvc1`, an `SI24` `CompositionTime`, then the length-prefixed NAL units.
#[test]
fn hevc_coded_frames_carry_their_composition_time() {
    let bytes = [0x91, b'h', b'v', b'c', b'1', 0x00, 0x00, 0x50, 0xAA, 0xBB];
    let tag = round_trip_video(&bytes);
    assert_eq!(tag.frame_type, FrameType::Keyframe);
    assert_eq!(tag.packet_type, VideoPacketType::CodedFrames);
    let track = tag.tracks().next().expect("one track");
    assert_eq!(track.fourcc, VideoFourCc::Hevc);
    assert_eq!(track.composition_time, Some(0x50));
    assert_eq!(track.data, [0xAA, 0xBB]);

    let x = [0xA3, b'h', b'v', b'c', b'1', 0xAA];
    let tag = round_trip_video(&x);
    assert_eq!(tag.packet_type, VideoPacketType::CodedFramesX);
    assert_eq!(tag.tracks().next().unwrap().composition_time, None);

    let av1 = [0x91, b'a', b'v', b'0', b'1', 0x12, 0x00];
    let tag = round_trip_video(&av1);
    assert_eq!(tag.tracks().next().unwrap().composition_time, None);
    assert_eq!(tag.tracks().next().unwrap().data, [0x12, 0x00]);
}

#[test]
fn a_short_composition_time_is_an_error() {
    assert!(ExVideoTag::parse(&[0x91, b'a', b'v', b'c', b'1', 0x00]).is_err());
    assert!(ExVideoTag::parse(&[0x90, b'a', b'v', b'c']).is_err());
    assert!(ExVideoTag::parse(&[]).is_err());
}

#[test]
fn a_legacy_body_is_not_enhanced() {
    assert!(ExVideoTag::parse(&[0x17, 0x01, 0, 0, 0]).is_err());
    assert!(ExAudioTag::parse(&[0xAF, 0x01]).is_err());
    assert!(matches!(
        VideoTag::parse(&[0x17, 0x01, 0, 0, 0]),
        Ok(VideoTag::Legacy(_))
    ));
    assert!(matches!(
        VideoTag::parse(&[0x90, b'h', b'v', b'c', b'1']),
        Ok(VideoTag::Enhanced(_))
    ));
    assert!(matches!(AudioTag::parse(&[]), Ok(AudioTag::Silence)));
    assert!(matches!(
        AudioTag::parse(&[0xAF, 0x01]),
        Ok(AudioTag::Legacy(_))
    ));
    assert!(matches!(
        AudioTag::parse(&[0x90, b'O', b'p', b'u', b's']),
        Ok(AudioTag::Enhanced(_))
    ));
}

#[test]
fn the_layout_dispatchers_round_trip_and_name_their_layout() {
    for bytes in [
        vec![0x17u8, 0x01, 0, 0, 0, 9],
        vec![0x91, b'h', b'v', b'c', b'1', 0, 0, 0, 9],
    ] {
        let tag = VideoTag::parse(&bytes).unwrap();
        assert_eq!(tag.try_to_bytes().unwrap(), bytes);
        assert_eq!(tag.serialized_len(), bytes.len());
    }
    assert_eq!(
        VideoTag::parse(&[0x17, 1, 0, 0, 0]).unwrap().name(),
        "VideoTagHeader"
    );
    assert_eq!(
        VideoTag::parse(&[0x90, b'h', b'v', b'c', b'1'])
            .unwrap()
            .name(),
        "ExVideoTagHeader"
    );
    for bytes in [
        vec![],
        vec![0xAFu8, 0x01, 7],
        vec![0x91, b'O', b'p', b'u', b's', 7],
    ] {
        let tag = AudioTag::parse(&bytes).unwrap();
        assert_eq!(tag.try_to_bytes().unwrap(), bytes);
        assert_eq!(tag.serialized_len(), bytes.len());
    }
    assert_eq!(AudioTag::Silence.name(), "silence");
    assert_eq!(
        AudioTag::parse(&[0xAF, 1]).unwrap().name(),
        "AudioTagHeader"
    );
    assert_eq!(
        AudioTag::parse(&[0x91, b'O', b'p', b'u', b's'])
            .unwrap()
            .name(),
        "ExAudioTagHeader"
    );
    let ex_format = AudioTagHeader::new(
        SoundFormat::ExHeader,
        SoundRate::Khz44,
        SoundSize::Bits16,
        SoundType::Stereo,
        None,
    );
    assert!(AudioTag::Legacy(ex_format).try_to_bytes().is_err());
    let legacy_with_ex_bit = VideoTagHeader::new(
        FrameType::Unknown(9),
        crate::flv::CodecId::Avc,
        Some(crate::flv::AvcPacketType::Nalu),
        Some(0),
    );
    assert!(VideoTag::Legacy(legacy_with_ex_bit).try_to_bytes().is_err());
    let aac = AudioTagHeader::new(
        SoundFormat::Aac,
        SoundRate::Khz44,
        SoundSize::Bits16,
        SoundType::Stereo,
        Some(AacPacketType::Raw),
    );
    assert_eq!(AudioTag::Legacy(aac).try_to_bytes().unwrap(), [0xAF, 0x01]);
}

/// A command frame ("ExVideoTagHeader": `VideoFrameType` 5 with any packet
/// type but `Metadata`) carries one `VideoCommand` and no FourCC.
#[test]
fn a_command_frame_carries_one_command() {
    round_trip_video(&[0xD6, 0x32]);
    let tag = round_trip_video(&[0xD1, 0x01]);
    assert_eq!(tag.body, ExVideoBody::Command(VideoCommand::EndSeek));
    assert_eq!(tag.tracks().count(), 0);
    assert!(
        ExVideoTag::parse(&[0xD1, 0x01, 0x00]).is_err(),
        "no payload follows"
    );
    let mismatched = ExVideoTag::new(
        FrameType::Inter,
        VideoPacketType::CodedFrames,
        ExVideoBody::Command(VideoCommand::StartSeek),
    );
    assert!(mismatched.try_to_bytes().is_err());
    let missing = ExVideoTag::single(
        FrameType::VideoInfo,
        VideoPacketType::CodedFrames,
        ExVideoTrack::new(VideoFourCc::Av1, &[]),
    );
    assert!(missing.try_to_bytes().is_err());
}

/// The `Metadata` packet of a real `ffmpeg` E-FLV: `VideoFrameType` 5 is
/// ignored, the body is AMF0 `colorInfo` and its object.
#[test]
fn a_metadata_frame_carries_color_info() {
    let mut body = vec![0xD4, b'a', b'v', b'0', b'1'];
    let values = vec![
        Amf0Value::String(COLOR_INFO.to_string()),
        Amf0Value::Object(vec![
            (
                "colorConfig".to_string(),
                Amf0Value::Object(vec![
                    ("bitDepth".to_string(), Amf0Value::Number(10.0)),
                    ("colorPrimaries".to_string(), Amf0Value::Number(9.0)),
                    (
                        "transferCharacteristics".to_string(),
                        Amf0Value::Number(16.0),
                    ),
                    ("matrixCoefficients".to_string(), Amf0Value::Number(9.0)),
                ]),
            ),
            (
                "hdrCll".to_string(),
                Amf0Value::Object(vec![
                    ("maxFall".to_string(), Amf0Value::Number(400.0)),
                    ("maxCLL".to_string(), Amf0Value::Number(1000.0)),
                ]),
            ),
            (
                "hdrMdcv".to_string(),
                Amf0Value::Object(vec![
                    ("redX".to_string(), Amf0Value::Number(0.68)),
                    ("note".to_string(), Amf0Value::String("x".to_string())),
                ]),
            ),
        ]),
    ];
    for value in &values {
        body.extend_from_slice(&value.try_to_bytes().unwrap());
    }
    let tag = round_trip_video(&body);
    assert_eq!(tag.packet_type, VideoPacketType::Metadata);
    assert_eq!(tag.frame_type, FrameType::VideoInfo);
    let track = tag.tracks().next().expect("the metadata track");
    let parsed = track.metadata(LIMITS).expect("AMF0");
    assert_eq!(parsed, values);
    let info = ColorInfo::from_values(&parsed).expect("colorInfo");
    assert_eq!(info.bit_depth, Some(10.0));
    assert_eq!(info.color_primaries, Some(9.0));
    assert_eq!(info.transfer_characteristics, Some(16.0));
    assert_eq!(info.matrix_coefficients, Some(9.0));
    assert_eq!(info.max_fall, Some(400.0));
    assert_eq!(info.max_cll, Some(1000.0));
    assert_eq!(info.mdcv, vec![("redX".to_string(), 0.68)]);
    assert_eq!(ColorInfo::from_values(&values[..1]), None);
    assert_eq!(ColorInfo::from_values(&[]), None);
    let empty = ColorInfo::from_values(&[
        Amf0Value::String(COLOR_INFO.to_string()),
        Amf0Value::EcmaArray(Vec::new()),
    ])
    .expect("an empty object resets the colour state");
    assert_eq!(empty, ColorInfo::default());
}

/// A `Metadata` frame of a non-default video track: the `Multitrack`
/// `OneTrack` form with the `Metadata` packet type inside it, which the
/// encoder must write (a second video track's `colorInfo` goes this way).
#[test]
fn a_metadata_frame_of_a_second_video_track_is_multitrack() {
    let mut body = Vec::new();
    let values = vec![
        Amf0Value::String(COLOR_INFO.to_string()),
        Amf0Value::Object(vec![(
            "colorConfig".to_string(),
            Amf0Value::Object(vec![("bitDepth".to_string(), Amf0Value::Number(10.0))]),
        )]),
    ];
    for value in &values {
        body.extend_from_slice(&value.try_to_bytes().unwrap());
    }
    let track = ExVideoTrack::new(VideoFourCc::Av1, &body).with_track_id(ExTrackId::new(1));
    let tag = ExVideoTag::new(
        FrameType::Keyframe,
        VideoPacketType::Metadata,
        ExVideoBody::Tracks(ExTracks::Multitrack {
            multitrack_type: AvMultitrackType::OneTrack,
            tracks: vec![track],
        }),
    );
    let bytes = tag.try_to_bytes().expect("multitrack Metadata encodes");
    let back = round_trip_video(&bytes);
    assert_eq!(back.packet_type, VideoPacketType::Metadata);
    let parsed = back
        .tracks()
        .next()
        .expect("the metadata track")
        .metadata(LIMITS)
        .expect("AMF0");
    assert_eq!(parsed, values);
}

/// `ModEx` in both size forms, and the `TimestampOffsetNano` it carries.
#[test]
fn mod_ex_signals_precede_the_packet_type_in_both_size_forms() {
    let short = [
        0x97, // ex, keyframe, ModEx
        0x02, 0x00, 0x01, 0x02, // size 3, data
        0x01, // TimestampOffsetNano, CodedFrames
        b'a', b'v', b'0', b'1', 0xEE,
    ];
    let tag = round_trip_video(&short);
    assert_eq!(tag.packet_type, VideoPacketType::CodedFrames);
    assert_eq!(tag.mod_ex.len(), 1);
    assert!(!tag.mod_ex[0].long_size);
    assert_eq!(tag.mod_ex[0].timestamp_offset_nanos(), Some(0x0102));

    let mut long = vec![0x97, 0xFF, 0x00, 0x02, 0x00, 0x00, 0x07];
    long.extend_from_slice(&[0x07, 0x01, 0x02, 0x03, 0x31]);
    long.extend_from_slice(b"av01");
    let tag = round_trip_video(&long);
    assert_eq!(tag.mod_ex.len(), 2, "two chained signals");
    assert!(tag.mod_ex[0].long_size);
    assert_eq!(tag.mod_ex[0].data.len(), 3);
    assert_eq!(tag.mod_ex[1].mod_ex_type, ModExType::Reserved(3));
    assert_eq!(
        tag.mod_ex[1].timestamp_offset_nanos(),
        None,
        "a reserved type"
    );

    let audio = [
        0x97, 0x02, 0x00, 0x00, 0x05, 0x01, b'O', b'p', b'u', b's', 0x55,
    ];
    let tag = round_trip_audio(&audio);
    assert_eq!(tag.packet_type, AudioPacketType::CodedFrames);
    assert_eq!(tag.mod_ex[0].timestamp_offset_nanos(), Some(5));

    let big = vec![0u8; 300];
    assert!(ModEx::new(ModExType::TimestampOffsetNano, &big).long_size);
    let two = [1u8, 2];
    assert_eq!(
        ModEx::new(ModExType::TimestampOffsetNano, &two).timestamp_offset_nanos(),
        None,
        "fewer than three bytes"
    );
}

#[test]
fn mod_ex_writes_are_checked() {
    let track = ExVideoTrack::new(VideoFourCc::Av1, &[]);
    let empty = ExVideoTag::single(FrameType::Keyframe, VideoPacketType::CodedFrames, track)
        .with_mod_ex(vec![ModEx::new(ModExType::TimestampOffsetNano, &[])]);
    assert!(empty.try_to_bytes().is_err(), "no empty ModEx data");
    let big = vec![0u8; 300];
    let mut short_form = ModEx::new(ModExType::TimestampOffsetNano, &big);
    short_form.long_size = false;
    let tag = ExVideoTag::single(FrameType::Keyframe, VideoPacketType::CodedFrames, track)
        .with_mod_ex(vec![short_form]);
    assert!(tag.try_to_bytes().is_err(), "300 bytes need the long form");
    let huge = vec![0u8; 65_537];
    let tag = ExVideoTag::single(FrameType::Keyframe, VideoPacketType::CodedFrames, track)
        .with_mod_ex(vec![ModEx::new(ModExType::TimestampOffsetNano, &huge)]);
    assert!(tag.try_to_bytes().is_err(), "past the 16-bit form");
    let mut big_tag = tag.clone();
    big_tag.mod_ex = vec![ModEx::new(ModExType::TimestampOffsetNano, &huge[..65_536])];
    let bytes = big_tag.try_to_bytes().expect("the largest size");
    assert_eq!(ExVideoTag::parse(&bytes).unwrap(), big_tag);
}

/// Video multitrack in all three forms ("Multitrack Streaming via Enhanced
/// RTMP"): `OneTrack` has no size, the other two a `UI24` per track, and
/// `ManyTracksManyCodecs` a FourCC per track.
#[test]
fn video_multitrack_round_trips_in_every_form() {
    let one = [
        0x96, // ex, keyframe, Multitrack
        0x01, // OneTrack, CodedFrames
        b'h', b'v', b'c', b'1', 0x03, // trackId 3
        0x00, 0x00, 0x28, 0xAB,
    ];
    let tag = round_trip_video(&one);
    let ExVideoBody::Tracks(ExTracks::Multitrack {
        multitrack_type,
        tracks,
    }) = &tag.body
    else {
        panic!("multitrack");
    };
    assert_eq!(*multitrack_type, AvMultitrackType::OneTrack);
    assert_eq!(tracks[0].track_id, ExTrackId::new(3));
    assert_eq!(tracks[0].composition_time, Some(0x28));
    assert_eq!(tracks[0].data, [0xAB]);

    let many = [
        0x96, 0x11, // ManyTracks, CodedFrames
        b'a', b'v', b'0', b'1', 0x00, 0x00, 0x00, 0x02, 0xA1, 0xA2, 0x01, 0x00, 0x00, 0x01, 0xB1,
    ];
    let tag = round_trip_video(&many);
    let ids: Vec<_> = tag
        .tracks()
        .map(|t| (t.track_id.get(), t.data.len()))
        .collect();
    assert_eq!(ids, [(0, 2), (1, 1)]);

    let mixed = [
        0x96, 0x21, // ManyTracksManyCodecs, CodedFrames
        b'a', b'v', b'c', b'1', 0x00, 0x00, 0x00, 0x04, 0x00, 0x00, 0x01, 0xC1, b'v', b'p', b'0',
        b'9', 0x01, 0x00, 0x00, 0x01, 0xD1,
    ];
    let tag = round_trip_video(&mixed);
    let fourccs: Vec<_> = tag
        .tracks()
        .map(|t| (t.fourcc, t.composition_time))
        .collect();
    assert_eq!(
        fourccs,
        [(VideoFourCc::Avc, Some(1)), (VideoFourCc::Vp9, None)]
    );
}

#[test]
fn malformed_video_multitrack_is_an_error() {
    assert!(
        ExVideoTag::parse(&[0x96, 0x16, b'a', b'v', b'0', b'1']).is_err(),
        "a multitrack packet type of Multitrack"
    );
    assert!(
        ExVideoTag::parse(&[0x96, 0x31, b'a', b'v', b'0', b'1', 0, 0, 0, 0]).is_err(),
        "a reserved multitrack type"
    );
    assert!(
        ExVideoTag::parse(&[0x96, 0x11, b'a', b'v', b'0', b'1', 0, 0, 0, 9, 1]).is_err(),
        "a track size past the message"
    );
}

#[test]
fn video_multitrack_writes_are_checked() {
    let a = ExVideoTrack::new(VideoFourCc::Av1, &[1]);
    let b = ExVideoTrack::new(VideoFourCc::Vp9, &[2]).with_track_id(ExTrackId::new(1));
    let tag = |multitrack_type, tracks| {
        ExVideoTag::new(
            FrameType::Keyframe,
            VideoPacketType::CodedFrames,
            ExVideoBody::Tracks(ExTracks::Multitrack {
                multitrack_type,
                tracks,
            }),
        )
    };
    assert!(
        tag(AvMultitrackType::ManyTracks, vec![a, b])
            .try_to_bytes()
            .is_err(),
        "one codec, two FourCCs"
    );
    assert!(
        tag(AvMultitrackType::OneTrack, vec![a, a])
            .try_to_bytes()
            .is_err(),
        "OneTrack with two tracks"
    );
    assert!(
        tag(AvMultitrackType::Reserved(5), vec![a])
            .try_to_bytes()
            .is_err()
    );
    let mixed = tag(AvMultitrackType::ManyTracksManyCodecs, vec![a, b]);
    let bytes = mixed.try_to_bytes().expect("mixed codecs");
    assert_eq!(ExVideoTag::parse(&bytes).unwrap(), mixed);
    let empty = tag(AvMultitrackType::ManyTracks, Vec::new());
    assert!(empty.try_to_bytes().is_err(), "one codec, no track");
    assert!(ExVideoTag::parse(&[0x96, 0x11, b'a', b'v', b'0', b'1']).is_err());
    assert!(ExVideoTag::parse(&[0x96, 0x01, b'a', b'v', b'0', b'1']).is_err());
    let none = tag(AvMultitrackType::ManyTracksManyCodecs, Vec::new());
    assert_eq!(none.try_to_bytes().unwrap(), [0x96, 0x21]);
    assert_eq!(
        ExVideoTag::parse(&[0x96, 0x21]).unwrap().tracks().count(),
        0
    );
    let wrong_id = ExVideoTag::single(FrameType::Keyframe, VideoPacketType::CodedFrames, b);
    assert!(wrong_id.try_to_bytes().is_err(), "single track 1");
    let body_form = ExVideoTag::single(FrameType::Keyframe, VideoPacketType::Multitrack, a);
    assert!(body_form.try_to_bytes().is_err());
    let stray = ExVideoTag::single(
        FrameType::Keyframe,
        VideoPacketType::SequenceStart,
        ExVideoTrack::new(VideoFourCc::Hevc, &[]).with_composition_time(1),
    );
    assert!(
        stray.try_to_bytes().is_err(),
        "a CompositionTime on SequenceStart"
    );
    let out_of_range = ExVideoTag::single(
        FrameType::Keyframe,
        VideoPacketType::CodedFrames,
        ExVideoTrack::new(VideoFourCc::Hevc, &[]).with_composition_time(1 << 23),
    );
    assert!(out_of_range.try_to_bytes().is_err(), "past SI24");
    let negative = ExVideoTag::single(
        FrameType::Inter,
        VideoPacketType::CodedFrames,
        ExVideoTrack::new(VideoFourCc::Avc, &[5]).with_composition_time(-2),
    );
    let bytes = negative.try_to_bytes().unwrap();
    assert_eq!(bytes, [0xA1, b'a', b'v', b'c', b'1', 0xFF, 0xFF, 0xFE, 5]);
    assert_eq!(ExVideoTag::parse(&bytes).unwrap(), negative);
}

/// The real `MultichannelConfig` an `ffmpeg` Opus E-FLV opens with: native
/// order, one channel, `FrontCenter`.
#[test]
fn a_native_multichannel_config_carries_its_mask() {
    let bytes = [
        0x94, b'O', b'p', b'u', b's', 0x01, 0x01, 0x00, 0x00, 0x00, 0x04,
    ];
    let tag = round_trip_audio(&bytes);
    assert_eq!(tag.packet_type, AudioPacketType::MultichannelConfig);
    let ExTracks::Single(track) = &tag.tracks else {
        panic!("single");
    };
    assert_eq!(
        track.multichannel,
        Some(MultichannelConfig::new(
            1,
            ChannelOrder::Native(AudioChannelMask::FRONT_CENTER)
        ))
    );
    assert!(track.data.is_empty());
}

#[test]
fn custom_unspecified_and_reserved_channel_orders_round_trip() {
    let custom = [0x94, b'O', b'p', b'u', b's', 0x02, 0x02, 0x00, 0x01];
    let tag = round_trip_audio(&custom);
    let ExTracks::Single(track) = &tag.tracks else {
        panic!("single");
    };
    assert_eq!(
        track.multichannel.as_ref().map(|c| c.order.clone()),
        Some(ChannelOrder::Custom(vec![
            AudioChannel::FrontLeft,
            AudioChannel::FrontRight
        ]))
    );
    round_trip_audio(&[0x94, b'O', b'p', b'u', b's', 0x00, 0x06]);
    let reserved = round_trip_audio(&[0x94, b'O', b'p', b'u', b's', 0x07, 0x02, 0xEE]);
    let ExTracks::Single(track) = &reserved.tracks else {
        panic!("single");
    };
    assert_eq!(
        track.multichannel.as_ref().map(|c| c.order.clone()),
        Some(ChannelOrder::Reserved(7))
    );
    assert_eq!(track.data, [0xEE], "bytes after a reserved order are kept");
    assert!(ExAudioTag::parse(&[0x94, b'O', b'p', b'u', b's', 0x02, 0x03, 0x00]).is_err());
}

#[test]
fn multichannel_writes_are_checked() {
    let wrong = ExAudioTrack::new(AudioFourCc::Opus, &[]).with_multichannel(
        MultichannelConfig::new(3, ChannelOrder::Custom(vec![AudioChannel::FrontLeft])),
    );
    assert!(
        ExAudioTag::single(AudioPacketType::MultichannelConfig, wrong)
            .try_to_bytes()
            .is_err(),
        "mapping length differs from channelCount"
    );
    let missing = ExAudioTrack::new(AudioFourCc::Opus, &[]);
    assert!(
        ExAudioTag::single(AudioPacketType::MultichannelConfig, missing)
            .try_to_bytes()
            .is_err()
    );
    let stray = ExAudioTrack::new(AudioFourCc::Opus, &[])
        .with_multichannel(MultichannelConfig::new(1, ChannelOrder::Unspecified));
    assert!(
        ExAudioTag::single(AudioPacketType::CodedFrames, stray)
            .try_to_bytes()
            .is_err()
    );
    let body_form = ExAudioTag::single(
        AudioPacketType::ModEx,
        ExAudioTrack::new(AudioFourCc::Opus, &[]),
    );
    assert!(body_form.try_to_bytes().is_err());
    let not_default = ExAudioTag::single(
        AudioPacketType::CodedFrames,
        ExAudioTrack::new(AudioFourCc::Opus, &[]).with_track_id(ExTrackId::new(2)),
    );
    assert!(not_default.try_to_bytes().is_err());
}

#[test]
fn audio_multitrack_round_trips_in_every_form() {
    let one = [0x95, 0x01, b'O', b'p', b'u', b's', 0x02, 0xA0];
    let tag = round_trip_audio(&one);
    assert_eq!(
        tag.tracks.iter().next().unwrap().track_id,
        ExTrackId::new(2)
    );
    let many = [
        0x95, 0x14, // ManyTracks, MultichannelConfig
        b'O', b'p', b'u', b's', 0x00, 0x00, 0x00, 0x02, 0x00, 0x01, 0x01, 0x00, 0x00, 0x02, 0x00,
        0x02,
    ];
    let tag = round_trip_audio(&many);
    let counts: Vec<_> = tag
        .tracks
        .iter()
        .map(|t| t.multichannel.as_ref().map(|c| c.channel_count))
        .collect();
    assert_eq!(counts, [Some(1), Some(2)]);
    let mixed = [
        0x95, 0x20, // ManyTracksManyCodecs, SequenceStart
        b'm', b'p', b'4', b'a', 0x00, 0x00, 0x00, 0x02, 0x12, 0x10, b'f', b'L', b'a', b'C', 0x01,
        0x00, 0x00, 0x00,
    ];
    let tag = round_trip_audio(&mixed);
    let fourccs: Vec<_> = tag.tracks.iter().map(|t| t.fourcc).collect();
    assert_eq!(fourccs, [AudioFourCc::Aac, AudioFourCc::Flac]);
    assert!(ExAudioTag::parse(&[0x95, 0x05, b'O', b'p', b'u', b's']).is_err());
    assert!(ExAudioTag::parse(&[0x95, 0x07, b'O', b'p', b'u', b's']).is_err());
    let built = ExAudioTag::new(
        AudioPacketType::CodedFrames,
        ExTracks::Multitrack {
            multitrack_type: AvMultitrackType::ManyTracks,
            tracks: vec![
                ExAudioTrack::new(AudioFourCc::Aac, &[1]),
                ExAudioTrack::new(AudioFourCc::Aac, &[2, 3]).with_track_id(ExTrackId::new(1)),
            ],
        },
    );
    let bytes = built.try_to_bytes().unwrap();
    assert_eq!(ExAudioTag::parse(&bytes).unwrap(), built);
}

#[test]
fn debug_forms_name_lengths_not_bytes() {
    let video = ExVideoTrack::new(VideoFourCc::Av1, &[1, 2, 3]);
    let text = alloc::format!("{video:?}");
    assert!(text.contains("data_len: 3"), "{text}");
    let audio = ExAudioTrack::new(AudioFourCc::Opus, &[1, 2]);
    let text = alloc::format!("{audio:?}");
    assert!(text.contains("data_len: 2"), "{text}");
}

#[test]
fn a_short_output_buffer_is_an_error() {
    let tag = ExVideoTag::single(
        FrameType::Keyframe,
        VideoPacketType::SequenceStart,
        ExVideoTrack::new(VideoFourCc::Av1, &[1, 2]),
    );
    let mut small = [0u8; 3];
    assert!(tag.serialize_into(&mut small).is_err());
    let audio = ExAudioTag::single(
        AudioPacketType::SequenceStart,
        ExAudioTrack::new(AudioFourCc::Opus, &[1]),
    );
    assert!(audio.serialize_into(&mut small).is_err());
    let mut exact = vec![0u8; tag.serialized_len()];
    assert_eq!(tag.serialize_into(&mut exact).unwrap(), 7);
}

/// A constructed message serializes only to bytes that parse back to the
/// same message: a non-canonical spelling of a listed value (an `Unknown`
/// FourCC holding `avc1`, a `Reserved` code a variant names) is refused, and
/// a multitrack `Metadata` message of `VideoFrameType` 5 is not read back as
/// a command.
#[test]
fn constructed_messages_serialize_to_what_parses_back_equal() {
    let unknown_avc = ExVideoTag::single(
        FrameType::Inter,
        VideoPacketType::CodedFrames,
        ExVideoTrack::new(
            VideoFourCc::Unknown(u32::from_be_bytes(*b"avc1")),
            &[1, 2, 3, 4],
        ),
    );
    if let Ok(bytes) = unknown_avc.try_to_bytes() {
        assert_eq!(ExVideoTag::parse(&bytes).unwrap(), unknown_avc);
    }
    let reserved_listed = ExVideoTag::single(
        FrameType::Keyframe,
        VideoPacketType::Reserved(1),
        ExVideoTrack::new(VideoFourCc::Av1, &[1]),
    );
    if let Ok(bytes) = reserved_listed.try_to_bytes() {
        assert_eq!(ExVideoTag::parse(&bytes).unwrap(), reserved_listed);
    }
    let unknown_opus = ExAudioTag::single(
        AudioPacketType::CodedFrames,
        ExAudioTrack::new(AudioFourCc::Unknown(u32::from_be_bytes(*b"Opus")), &[1]),
    );
    if let Ok(bytes) = unknown_opus.try_to_bytes() {
        assert_eq!(ExAudioTag::parse(&bytes).unwrap(), unknown_opus);
    }
    let metadata = ExVideoTag::new(
        FrameType::VideoInfo,
        VideoPacketType::Metadata,
        ExVideoBody::Tracks(ExTracks::Multitrack {
            multitrack_type: AvMultitrackType::OneTrack,
            tracks: vec![ExVideoTrack::new(VideoFourCc::Av1, &[0x05])],
        }),
    );
    if let Ok(bytes) = metadata.try_to_bytes() {
        assert_eq!(ExVideoTag::parse(&bytes).unwrap(), metadata);
    }
}

/// `colorInfo` writes back to the values it is read from ("Metadata Frame").
#[test]
fn color_info_round_trips_through_its_values() {
    let info = ColorInfo {
        bit_depth: Some(10.0),
        color_primaries: Some(9.0),
        transfer_characteristics: Some(16.0),
        matrix_coefficients: Some(9.0),
        max_fall: Some(400.0),
        max_cll: Some(1000.0),
        mdcv: vec![
            ("redX".to_string(), 0.68),
            ("maxLuminance".to_string(), 1000.0),
        ],
    };
    let values = info.to_values();
    assert_eq!(values[0], Amf0Value::String(COLOR_INFO.to_string()));
    assert_eq!(ColorInfo::from_values(&values), Some(info));
    let empty = ColorInfo::default();
    assert_eq!(ColorInfo::from_values(&empty.to_values()), Some(empty));
}
