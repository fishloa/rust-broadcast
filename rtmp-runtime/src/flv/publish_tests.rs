//! The publish opening sequence (RTMP 1.0 §7.1.4, §7.1.5; FLV §E.4.1–§E.4.3)
//! and the `app`/stream-key split of a publish URL.

use alloc::vec::Vec;

use crate::flv::{OnMetadata, PublishMessage, PublishTrack, publish_open};
use crate::message::MessageTypeId;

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

fn hexify(bytes: &[u8]) -> alloc::string::String {
    let mut out = alloc::string::String::new();
    for byte in bytes {
        let _ = core::fmt::Write::write_fmt(&mut out, format_args!("{byte:02x}"));
    }
    out
}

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
            sample_size: 16,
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

#[test]
fn the_metadata_message_is_the_flv_script_tag_without_a_duration() {
    let plan = publish_open(&av_and_aac()).expect("the plan builds");
    let PublishMessage::Metadata(body) = &plan[0] else {
        panic!("the first message is the metadata body");
    };
    let parsed = match OnMetadata::parse_body(body, false) {
        Ok(parsed) => parsed,
        Err(error) => panic!("{error:?}: {}", hexify(body)),
    };
    assert_eq!(parsed.duration(), None, "a live stream states no length");
    assert_eq!(parsed.width(), Some(320));
    assert_eq!(parsed.height(), Some(240));
    assert_eq!(parsed.audio_codec_id(), Some(10.0));
    assert_eq!(parsed.stereo(), Some(false));
    assert!(
        body.starts_with(&[0x02, 0x00, 0x0A]),
        "the body begins with the AMF0 onMetaData name (§E.4.1)"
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

/// A publisher addresses its server with `@setDataFrame`; the FLV script tag
/// of §E.4.1 begins with `onMetaData` directly, so that wrapper is the
/// publisher's, not the plan's.
#[test]
fn the_metadata_message_carries_no_publisher_wrapper() {
    let plan = publish_open(&av_and_aac()).expect("the plan builds");
    let message = plan[0].to_message();
    assert_eq!(message.message_type_id, MessageTypeId::DataAmf0);
    assert_eq!(
        crate::flv::strip_set_data_frame(&message.payload),
        &message.payload[..],
        "there is no @setDataFrame prefix to strip"
    );
    let PublishMessage::Metadata(body) = &plan[0] else {
        panic!("the first message is the metadata body");
    };
    assert_eq!(&message.payload, body);
}

#[test]
fn a_publish_without_a_carriable_track_is_refused() {
    assert!(publish_open(&[]).is_err());
}

#[cfg(feature = "target")]
mod target {
    use crate::flv::PublishTarget;

    /// Issue #934: `rtmp://host/app/streamkey` must split into
    /// `app="app"`, `stream_key="streamkey"` — before this fix, `app` was
    /// derived from the *whole* path (`"app/streamkey"`) and `stream_key`
    /// was always `""`, so the publish target was wrong end to end.
    #[test]
    fn rtmp_url_splits_app_and_stream_key() {
        let split = |url: &str| {
            let target = PublishTarget::parse(url);
            (target.app, target.stream_key)
        };
        assert_eq!(
            split("rtmp://host/app/streamkey"),
            ("app".to_string(), "streamkey".to_string()),
            "two path segments: app + stream key"
        );
        assert_eq!(
            split("rtmp://host:1935/live/mystream"),
            ("live".to_string(), "mystream".to_string()),
            "with an explicit port"
        );
        assert_eq!(
            split("rtmp://host/app/instance/streamkey"),
            ("app/instance".to_string(), "streamkey".to_string()),
            "multi-segment app: everything but the last segment"
        );
        assert_eq!(
            split("rtmp://host/app"),
            ("app".to_string(), String::new()),
            "one segment only: no stream key given"
        );
        assert_eq!(
            split("rtmp://host"),
            ("live".to_string(), String::new()),
            "no path at all: falls back to the pre-existing \"live\" default"
        );
        assert_eq!(
            split("not a url"),
            ("live".to_string(), String::new()),
            "unparseable URL: same fallback, never panics"
        );
    }
}
