//! Every tag body of the real Enhanced RTMP (E-RTMP v2) FLV files parses as
//! its `ExVideoTagHeader` / `ExAudioTagHeader` and serializes back byte for
//! byte ("Enhanced Video", "Enhanced Audio", "Metadata Frame").
//!
//! The files are `private/fixtures/rtmp/enhanced/` (see its `PROVENANCE.md`):
//! the spec authors' own AV1 + Opus lab files and `ffmpeg` 8.1.2 HEVC, VP9
//! and AV1 + Opus output.

use std::collections::BTreeSet;

use broadcast_core::{Parse, Serialize};
use rtmp_runtime::amf0::Amf0Limits;
use rtmp_runtime::flv::{
    AudioFourCc, AudioPacketType, AudioTag, ColorInfo, ExTracks, FlvHeader, FlvTag, TagType,
    VideoFourCc, VideoPacketType, VideoTag,
};

const LIMITS: Amf0Limits = Amf0Limits::for_profile(broadcast_core::Profile::Server)
    .with_max_depth(16)
    .with_max_values(1024);

const FILES: [(&str, VideoFourCc); 5] = [
    ("rtmp/enhanced/testsrc.flv", VideoFourCc::Av1),
    ("rtmp/enhanced/mptestsrc.flv", VideoFourCc::Av1),
    ("rtmp/enhanced/gen-av1-opus.flv", VideoFourCc::Av1),
    ("rtmp/enhanced/gen-hevc-opus.flv", VideoFourCc::Hevc),
    ("rtmp/enhanced/gen-vp9-opus.flv", VideoFourCc::Vp9),
];

#[derive(Default)]
struct Seen {
    video_packets: BTreeSet<&'static str>,
    audio_packets: BTreeSet<&'static str>,
    video_codecs: BTreeSet<&'static str>,
    audio_codecs: BTreeSet<&'static str>,
    composition_times: usize,
    color_info: Option<ColorInfo>,
    multichannel: usize,
}

fn walk(name: &str, bytes: &[u8]) -> Seen {
    let header = FlvHeader::parse(bytes).unwrap_or_else(|e| panic!("{name}: {e:?}"));
    let mut rebuilt = header.try_to_bytes().unwrap();
    let mut seen = Seen::default();
    for tag in rtmp_runtime::flv::tags(bytes, &header) {
        let tag = tag.unwrap_or_else(|e| panic!("{name}: {e:?}"));
        let body = match tag.tag_type {
            TagType::Video => {
                let parsed = VideoTag::parse(tag.body).unwrap_or_else(|e| panic!("{name}: {e:?}"));
                let VideoTag::Enhanced(ex) = &parsed else {
                    panic!("{name}: a legacy video body");
                };
                seen.video_packets.insert(ex.packet_type.name());
                for track in ex.tracks() {
                    seen.video_codecs.insert(track.fourcc.name());
                    if track.composition_time.is_some_and(|ct| ct != 0) {
                        seen.composition_times += 1;
                    }
                    if ex.packet_type == VideoPacketType::Metadata {
                        let values = track.metadata(LIMITS).expect("AMF0 metadata");
                        seen.color_info = ColorInfo::from_values(&values);
                    }
                }
                parsed.try_to_bytes().unwrap()
            }
            TagType::Audio => {
                let parsed = AudioTag::parse(tag.body).unwrap_or_else(|e| panic!("{name}: {e:?}"));
                let AudioTag::Enhanced(ex) = &parsed else {
                    panic!("{name}: a legacy audio body");
                };
                seen.audio_packets.insert(ex.packet_type.name());
                for track in ex.tracks.iter() {
                    seen.audio_codecs.insert(track.fourcc.name());
                    seen.multichannel += usize::from(track.multichannel.is_some());
                }
                assert!(matches!(ex.tracks, ExTracks::Single(_)));
                parsed.try_to_bytes().unwrap()
            }
            _ => tag.body.to_vec(),
        };
        assert_eq!(body, tag.body, "{name}: tag at {} ms", tag.timestamp);
        let rewritten = FlvTag { body: &body, ..tag };
        rebuilt.extend_from_slice(&rewritten.try_to_bytes().unwrap());
    }
    assert_eq!(rebuilt, bytes, "{name} rebuilds byte for byte");
    seen
}

#[test]
fn every_enhanced_tag_body_round_trips_byte_for_byte() {
    for (name, video) in FILES {
        let Some(bytes) = test_fixtures::require_bytes(name, "enhanced_flv") else {
            return;
        };
        let seen = walk(name, &bytes);
        assert_eq!(
            seen.video_codecs.into_iter().collect::<Vec<_>>(),
            [video.name()],
            "{name}"
        );
        assert_eq!(
            seen.audio_codecs.into_iter().collect::<Vec<_>>(),
            [AudioFourCc::Opus.name()],
            "{name}"
        );
        for packet in ["SequenceStart", "CodedFrames", "Metadata"] {
            assert!(seen.video_packets.contains(packet), "{name}: {packet}");
        }
        for packet in [
            AudioPacketType::SequenceStart.name(),
            AudioPacketType::CodedFrames.name(),
            AudioPacketType::MultichannelConfig.name(),
        ] {
            assert!(seen.audio_packets.contains(packet), "{name}: {packet}");
        }
        assert_eq!(seen.multichannel, 1, "{name}: one MultichannelConfig");
        assert!(seen.color_info.is_some(), "{name}: a colorInfo object");
        if video == VideoFourCc::Hevc {
            assert!(seen.video_packets.contains("CodedFramesX"), "{name}");
            assert!(
                seen.composition_times > 0,
                "{name}: B-frames state a CompositionTime"
            );
        }
    }
}
