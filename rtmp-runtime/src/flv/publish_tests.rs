//! The publish opening sequence (RTMP 1.0 §7.1.4, §7.1.5; FLV §E.4.1–§E.4.3)
//! and the `app`/stream-key split of a publish URL.

use alloc::vec::Vec;

use crate::amf0::{Amf0Limits, Amf0Value, amf0_parse_values_with};
use crate::flv::{OnMetadata, PublishMessage, PublishTrack, publish_open};
use crate::message::MessageTypeId;

const TEST_AMF0_LIMITS: Amf0Limits = Amf0Limits {
    max_depth: 32,
    max_values: 4096,
};

/// The `avcC` record of the same real file (`flv/av.flv`'s video sequence
/// header body, after its 5-byte `VideoTagHeader`+`AVCPacketType`+`SI24`).
const AVC_CONFIG: &[u8] = &[
    0x01, 0x64, 0x00, 0x1E, 0xFF, 0xE1, 0x00, 0x19, 0x67, 0x64, 0x00, 0x1E, 0xAC, 0xD9, 0x40, 0xA0,
    0x2F, 0xF9, 0x70, 0x11, 0x00, 0x00, 0x03, 0x00, 0x01, 0x00, 0x00, 0x03, 0x00, 0x3C, 0x0F, 0x18,
    0x31, 0x96, 0x01, 0x00, 0x05, 0x68, 0xEB, 0xEC, 0xB2, 0x2C,
];

/// The `AudioSpecificConfig` of the same file (`flv/av.flv`'s audio sequence
/// header body: AAC-LC, 44.1 kHz, mono).
const ASC: &[u8] = &[0x12, 0x08];

/// Bytes of the AMF0 `onMetaData` string: marker, `u16` length, name.
const AMF0_STRING_ONMETADATA_LEN: usize = 3 + 10;

/// The audio track description a publisher sends on a 44.1 kHz mono AAC
/// track: the track's own sample rate and the sample size its `AudioSpecificConfig`
/// states.
fn av_and_aac() -> Vec<PublishTrack> {
    alloc::vec![
        PublishTrack::Video {
            width: 320,
            height: 240,
            avc_config: Vec::from(AVC_CONFIG),
        },
        PublishTrack::Audio {
            sample_rate: 44_100,
            channel_count: 1,
            asc: Vec::from(ASC),
        },
    ]
}

#[test]
fn the_plan_is_metadata_then_video_then_audio() {
    let plan = publish_open(&av_and_aac()).expect("the plan builds");
    let kinds: Vec<MessageTypeId> = plan.iter().map(PublishMessage::message_type).collect();
    assert_eq!(
        kinds,
        [
            MessageTypeId::DataAmf0,
            MessageTypeId::Video,
            MessageTypeId::Audio
        ]
    );
}

/// The properties of an `onMetaData` AMF0 body (`handler`, then an ECMA array).
fn script_properties(body: &[u8]) -> Vec<(alloc::string::String, Amf0Value)> {
    let values = amf0_parse_values_with(body, TEST_AMF0_LIMITS)
        .expect("the FLV script body parses")
        .0;
    match values.as_slice() {
        [Amf0Value::String(handler), Amf0Value::EcmaArray(properties)] => {
            assert_eq!(handler, "onMetaData");
            properties.clone()
        }
        other => panic!("not an onMetaData script body: {other:?}"),
    }
}

#[test]
fn the_metadata_message_is_the_publishers_data_message_without_a_duration() {
    let plan = publish_open(&av_and_aac()).expect("the plan builds");
    let PublishMessage::Metadata(body) = &plan[0] else {
        panic!("the first message is the metadata body");
    };
    let values = amf0_parse_values_with(body, TEST_AMF0_LIMITS)
        .expect("the data message parses")
        .0;
    let [
        Amf0Value::String(set),
        Amf0Value::String(handler),
        Amf0Value::EcmaArray(properties),
    ] = values.as_slice()
    else {
        panic!("not @setDataFrame, onMetaData, array: {values:?}");
    };
    assert_eq!(
        (set.as_str(), handler.as_str()),
        ("@setDataFrame", "onMetaData")
    );
    let names: Vec<&str> = properties.iter().map(|(name, _)| name.as_str()).collect();
    assert_eq!(
        names,
        [
            "width",
            "height",
            "videocodecid",
            "audiocodecid",
            "audiosamplerate",
            "stereo"
        ],
        "a live stream states no duration"
    );
    assert_eq!(properties[0].1, Amf0Value::Number(320.0));
    assert_eq!(properties[1].1, Amf0Value::Number(240.0));
    assert_eq!(properties[5].1, Amf0Value::Boolean(false));
}

/// The FLV file's script tag and the publisher's data message are two wire
/// forms of one property set.
#[test]
fn both_metadata_forms_state_the_same_properties() {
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
    let metadata = OnMetadata::new(&tracks, None).expect("builds");
    let file = metadata.script_body().expect("file form");
    assert!(
        file.starts_with(&[0x02, 0x00, 0x0A]),
        "the file form begins with the AMF0 onMetaData name (§E.4.1)"
    );
    let publish = metadata.publish_body().expect("publish form");
    assert_eq!(
        crate::flv::strip_set_data_frame(&publish)[..AMF0_STRING_ONMETADATA_LEN],
        file[..AMF0_STRING_ONMETADATA_LEN],
        "stripping @setDataFrame leaves the file form's handler name first"
    );
    let publish_values = amf0_parse_values_with(&publish, TEST_AMF0_LIMITS)
        .expect("parses")
        .0;
    assert_eq!(
        publish_values.last(),
        Some(&Amf0Value::EcmaArray(script_properties(&file)))
    );
}

#[test]
fn the_sequence_headers_are_the_files_own_tag_bodies() {
    let plan = publish_open(&av_and_aac()).expect("the plan builds");
    let PublishMessage::SequenceHeader {
        message_type_id,
        body,
    } = &plan[1]
    else {
        panic!("the second message is the video sequence header");
    };
    assert_eq!(*message_type_id, MessageTypeId::Video);
    let mut expected = alloc::vec![0x17, 0x00, 0x00, 0x00, 0x00];
    expected.extend_from_slice(AVC_CONFIG);
    assert_eq!(body, &expected);
    let PublishMessage::SequenceHeader {
        message_type_id,
        body,
    } = &plan[2]
    else {
        panic!("the third message is the audio sequence header");
    };
    assert_eq!(*message_type_id, MessageTypeId::Audio);
    assert_eq!(body, &alloc::vec![0xAE, 0x00, 0x12, 0x08]);
}

#[test]
fn the_metadata_message_goes_out_as_the_data_message_it_is() {
    let plan = publish_open(&av_and_aac()).expect("the plan builds");
    let message = plan[0].to_message();
    assert_eq!(message.message_type_id, MessageTypeId::DataAmf0);
    let PublishMessage::Metadata(body) = &plan[0] else {
        panic!("the first message is the metadata body");
    };
    assert_eq!(&message.payload, body);
}

#[test]
fn a_publish_without_a_carriable_track_is_refused() {
    assert!(publish_open(&[]).is_err());
}

/// An E-RTMP publish (v2 "Enhancing onMetaData", "Enhanced Video",
/// "Enhanced Audio"): the codec ids are FourCC numbers, each sequence start
/// is an `ExVideoTagHeader`/`ExAudioTagHeader` body, and a codec without a
/// configuration (AC-3) sends none.
#[test]
fn an_enhanced_publish_states_fourcc_codec_ids_and_ex_sequence_starts() {
    use crate::flv::{
        AudioFourCc, AudioPacketType, AudioTag, ExTracks, VideoFourCc, VideoPacketType, VideoTag,
    };
    use broadcast_core::Parse;
    let hvcc: &[u8] = &[0x01, 0x01, 0x60];
    let opus_head: &[u8] = b"OpusHead\x01\x02\x38\x01\x80\xbb\x00\x00\x00\x00\x00";
    let tracks = alloc::vec![
        PublishTrack::EnhancedVideo {
            fourcc: VideoFourCc::Hevc,
            width: 320,
            height: 240,
            config: Vec::from(hvcc),
        },
        PublishTrack::EnhancedAudio {
            fourcc: AudioFourCc::Opus,
            sample_rate: 48_000,
            channel_count: 2,
            config: Vec::from(opus_head),
        },
        PublishTrack::EnhancedAudio {
            fourcc: AudioFourCc::Ac3,
            sample_rate: 48_000,
            channel_count: 6,
            config: Vec::new(),
        },
    ];
    let plan = publish_open(&tracks).expect("an enhanced publish");
    assert_eq!(
        plan.len(),
        3,
        "metadata, the HEVC and the Opus sequence starts"
    );
    let PublishMessage::Metadata(body) = &plan[0] else {
        panic!("metadata first");
    };
    let metadata = OnMetadata::parse(body, TEST_AMF0_LIMITS).expect("onMetaData");
    assert_eq!(
        metadata.video_codec_id(),
        Some(VideoFourCc::Hevc.to_metadata_id())
    );
    assert_eq!(
        metadata.audio_codec_id(),
        Some(AudioFourCc::Opus.to_metadata_id())
    );
    assert_eq!(metadata.stereo(), Some(true));
    let PublishMessage::SequenceHeader { body, .. } = &plan[1] else {
        panic!("video sequence start");
    };
    let VideoTag::Enhanced(video) = VideoTag::parse(body).expect("video body") else {
        panic!("enhanced");
    };
    assert_eq!(video.packet_type, VideoPacketType::SequenceStart);
    assert_eq!(video.tracks().next().map(|t| t.data), Some(hvcc));
    let PublishMessage::SequenceHeader {
        body,
        message_type_id,
    } = &plan[2]
    else {
        panic!("audio sequence start");
    };
    assert_eq!(*message_type_id, MessageTypeId::Audio);
    let AudioTag::Enhanced(audio) = AudioTag::parse(body).expect("audio body") else {
        panic!("enhanced");
    };
    assert_eq!(audio.packet_type, AudioPacketType::SequenceStart);
    let ExTracks::Single(track) = &audio.tracks else {
        panic!("single");
    };
    assert_eq!((track.fourcc, track.data), (AudioFourCc::Opus, opus_head));
    assert!(publish_open(&[]).is_err(), "no track describes no stream");
}

/// A second track of a media type opens as an E-RTMP multitrack message
/// (`OneTrack`, trackId 1, "Multitrack Streaming via Enhanced RTMP"): a
/// legacy AAC track then uses the `mp4a` FourCC, and `onMetaData` describes
/// it in `audioTrackIdInfoMap` ("Enhancing onMetaData").
#[test]
fn a_second_track_of_a_kind_opens_as_multitrack() {
    use crate::flv::{
        AudioFourCc, AudioPacketType, AudioTag, AvMultitrackType, ExTrackId, ExTracks,
    };
    use broadcast_core::Parse;
    let tracks = alloc::vec![
        PublishTrack::Audio {
            sample_rate: 44_100,
            channel_count: 1,
            asc: Vec::from(ASC),
        },
        PublishTrack::Audio {
            sample_rate: 48_000,
            channel_count: 2,
            asc: alloc::vec![0x11, 0x90],
        },
    ];
    let plan = publish_open(&tracks).expect("two audio tracks");
    assert_eq!(plan.len(), 3);
    let PublishMessage::SequenceHeader { body, .. } = &plan[2] else {
        panic!("the second sequence header");
    };
    let AudioTag::Enhanced(audio) = AudioTag::parse(body).expect("audio body") else {
        panic!("an E-RTMP body");
    };
    assert_eq!(audio.packet_type, AudioPacketType::SequenceStart);
    let ExTracks::Multitrack {
        multitrack_type,
        tracks,
    } = &audio.tracks
    else {
        panic!("multitrack");
    };
    assert_eq!(*multitrack_type, AvMultitrackType::OneTrack);
    assert_eq!(tracks[0].track_id, ExTrackId::new(1));
    assert_eq!(tracks[0].fourcc, AudioFourCc::Aac);
    assert_eq!(tracks[0].data, [0x11, 0x90]);
    let PublishMessage::Metadata(body) = &plan[0] else {
        panic!("metadata");
    };
    let metadata = OnMetadata::parse(body, TEST_AMF0_LIMITS).expect("onMetaData");
    let Some(Amf0Value::Object(map)) = metadata.property("audioTrackIdInfoMap") else {
        panic!("an audioTrackIdInfoMap");
    };
    assert_eq!(map[0].0, "1");
    let Amf0Value::Object(entry) = &map[0].1 else {
        panic!("a track entry");
    };
    assert!(entry.contains(&(
        "audiocodecid".into(),
        Amf0Value::Number(AudioFourCc::Aac.to_metadata_id())
    )));
    assert!(entry.contains(&("samplerate".into(), Amf0Value::Number(48_000.0))));
    assert!(entry.contains(&("channels".into(), Amf0Value::Number(2.0))));
}

/// A `colorInfo` frame of the second video track goes out as a one-track
/// `Multitrack` `Metadata` message of that track (with a frame type that is
/// not `VideoInfo`, which would read as a video command); the first video
/// track's is the single-track form.
#[test]
fn a_second_video_tracks_color_info_is_a_multitrack_metadata_frame() {
    use crate::flv::{
        AvMultitrackType, ColorInfo, ExTrackId, ExTracks, ExVideoBody, FrameType, VideoFourCc,
        VideoPacketType, VideoTag, publish_open_with_color,
    };
    use broadcast_core::Parse;
    let av1c: &[u8] = &[0x81, 0x00, 0x0c, 0x00];
    let tracks = alloc::vec![
        PublishTrack::EnhancedVideo {
            fourcc: VideoFourCc::Av1,
            width: 64,
            height: 64,
            config: Vec::from(av1c),
        },
        PublishTrack::EnhancedVideo {
            fourcc: VideoFourCc::Av1,
            width: 64,
            height: 64,
            config: Vec::from(av1c),
        },
    ];
    let info = ColorInfo {
        color_primaries: Some(9.0),
        ..ColorInfo::default()
    };
    let colors = alloc::vec![Some(info.clone()), Some(info)];
    let plan = publish_open_with_color(&tracks, &colors).expect("the plan builds");
    let metadata: Vec<&Vec<u8>> = plan
        .iter()
        .filter_map(|m| match m {
            PublishMessage::SequenceHeader {
                message_type_id: MessageTypeId::Video,
                body,
            } => Some(body),
            _ => None,
        })
        .collect();
    assert_eq!(
        metadata.len(),
        4,
        "two sequence starts and two colorInfo frames"
    );
    let second = metadata.last().expect("the second track's colorInfo");
    let tag = VideoTag::parse(second).expect("a video tag");
    let VideoTag::Enhanced(tag) = tag else {
        panic!("an E-RTMP video tag");
    };
    assert_eq!(tag.packet_type, VideoPacketType::Metadata);
    assert_ne!(tag.frame_type, FrameType::VideoInfo);
    let ExVideoBody::Tracks(ExTracks::Multitrack { tracks, .. }) = &tag.body else {
        panic!("a multitrack metadata frame");
    };
    assert_eq!(tracks[0].track_id, ExTrackId::new(1));
    assert_eq!(tracks[0].fourcc, VideoFourCc::Av1);
    let _ = AvMultitrackType::OneTrack;
}
