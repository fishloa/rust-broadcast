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
                        if let Some(info) = &seen.color_info {
                            assert_eq!(
                                ColorInfo::from_values(&info.to_values()).as_ref(),
                                Some(info),
                                "{name}: the real colorInfo survives a write and read"
                            );
                        }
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

/// What a server stated in `connect`'s `_result` decides what a publisher
/// may send ("Enhancing NetConnection connect Command"): legacy AVC and AAC
/// always, an E-RTMP codec only when the server lists or maps it, and a
/// further track of a media type only when it also states `Multitrack`.
#[test]
fn a_publish_sends_only_what_the_server_offered() {
    use rtmp_runtime::ertmp::{CapsEx, CodecKey, EnhancedCaps, FourCcInfo, NotOffered};
    use rtmp_runtime::flv::PublishTrack;
    let avc = PublishTrack::Video {
        width: 16,
        height: 16,
        avc_config: vec![1],
    };
    let hevc = PublishTrack::EnhancedVideo {
        fourcc: VideoFourCc::Hevc,
        width: 16,
        height: 16,
        config: vec![1],
    };
    let ac3 = PublishTrack::EnhancedAudio {
        fourcc: AudioFourCc::Ac3,
        sample_rate: 48_000,
        channel_count: 2,
        config: Vec::new(),
    };
    let aac = PublishTrack::Audio {
        sample_rate: 48_000,
        channel_count: 2,
        asc: vec![0x11, 0x90],
    };
    let legacy = EnhancedCaps::new();
    assert_eq!(legacy.check_publish(&[avc.clone(), aac.clone()]), Ok(()));
    assert_eq!(
        legacy.check_publish(std::slice::from_ref(&hevc)),
        Err(NotOffered::Codec(*b"hvc1"))
    );
    let listed = EnhancedCaps::new().with_fourcc_list(vec![CodecKey::FourCc(*b"hvc1")]);
    assert_eq!(listed.check_publish(&[hevc.clone(), aac.clone()]), Ok(()));
    assert_eq!(
        listed.check_publish(&[aac.clone(), ac3.clone()]),
        Err(NotOffered::Codec(*b"ac-3")),
        "a second audio track is an E-RTMP ac-3 message"
    );
    let forwards = EnhancedCaps::new()
        .with_audio_fourcc_info(vec![(CodecKey::Any, FourCcInfo::CAN_FORWARD)])
        .with_video_fourcc_info(vec![(CodecKey::Any, FourCcInfo::CAN_FORWARD)]);
    assert_eq!(
        forwards.check_publish(&[aac.clone(), ac3.clone()]),
        Err(NotOffered::Multitrack)
    );
    let multitrack = forwards.with_caps_ex(CapsEx::MULTITRACK);
    assert_eq!(multitrack.check_publish(&[avc, hevc, aac, ac3]), Ok(()));
}

/// A second track of a legacy codec is still an E-RTMP multitrack message
/// (`mp4a` on track 1), so it needs that FourCC offered like any other:
/// listing `hvc1` alone does not offer it.
#[test]
fn a_second_legacy_track_needs_its_fourcc_offered() {
    use rtmp_runtime::ertmp::{CapsEx, CodecKey, EnhancedCaps, NotOffered};
    use rtmp_runtime::flv::PublishTrack;
    let aac = PublishTrack::Audio {
        sample_rate: 48_000,
        channel_count: 2,
        asc: vec![0x11, 0x90],
    };
    let hevc_only = EnhancedCaps::new()
        .with_fourcc_list(vec![CodecKey::FourCc(*b"hvc1")])
        .with_caps_ex(CapsEx::MULTITRACK);
    assert_eq!(
        hevc_only.check_publish(&[aac.clone(), aac.clone()]),
        Err(NotOffered::Codec(*b"mp4a"))
    );
    let mp4a = EnhancedCaps::new()
        .with_fourcc_list(vec![CodecKey::FourCc(*b"mp4a")])
        .with_caps_ex(CapsEx::MULTITRACK);
    assert_eq!(mp4a.check_publish(&[aac.clone(), aac]), Ok(()));
}

/// A publish keeps every track the server offered and drops the rest, each
/// with what was not offered: a server that states nothing takes the legacy
/// AVC and AAC track 0 only, and dropping a track renumbers the ones after
/// it, so a later track of the same type can take its place.
#[test]
fn a_publish_keeps_what_was_offered_and_names_what_it_drops() {
    use rtmp_runtime::ertmp::{CapsEx, CodecKey, EnhancedCaps, NotOffered};
    use rtmp_runtime::flv::PublishTrack;
    let avc = PublishTrack::Video {
        width: 16,
        height: 16,
        avc_config: vec![1],
    };
    let aac = PublishTrack::Audio {
        sample_rate: 48_000,
        channel_count: 2,
        asc: vec![0x11, 0x90],
    };
    let ac3 = PublishTrack::EnhancedAudio {
        fourcc: AudioFourCc::Ac3,
        sample_rate: 48_000,
        channel_count: 2,
        config: Vec::new(),
    };
    let opus = PublishTrack::EnhancedAudio {
        fourcc: AudioFourCc::Opus,
        sample_rate: 48_000,
        channel_count: 2,
        config: vec![1],
    };
    let silent = EnhancedCaps::new();
    let selection = silent.select_publish(&[avc.clone(), aac.clone(), ac3.clone()]);
    assert_eq!(selection.kept(), &[0, 1]);
    assert_eq!(selection.dropped(), &[(2, NotOffered::Codec(*b"ac-3"))]);
    let selection = silent.select_publish(&[avc.clone(), aac.clone(), aac.clone()]);
    assert_eq!(selection.kept(), &[0, 1]);
    assert_eq!(selection.dropped(), &[(2, NotOffered::Codec(*b"mp4a"))]);

    let opus_single = EnhancedCaps::new().with_fourcc_list(vec![CodecKey::FourCc(*b"Opus")]);
    let selection = opus_single.select_publish(&[ac3.clone(), opus.clone()]);
    assert_eq!(
        selection.kept(),
        &[1],
        "the Opus takes the dropped AC-3's slot"
    );
    assert_eq!(selection.dropped(), &[(0, NotOffered::Codec(*b"ac-3"))]);

    let no_multitrack = EnhancedCaps::new()
        .with_fourcc_list(vec![CodecKey::FourCc(*b"Opus"), CodecKey::FourCc(*b"ac-3")]);
    let selection = no_multitrack.select_publish(&[aac.clone(), opus.clone()]);
    assert_eq!(selection.kept(), &[0]);
    assert_eq!(selection.dropped(), &[(1, NotOffered::Multitrack)]);

    let everything = no_multitrack.with_caps_ex(CapsEx::MULTITRACK);
    let selection = everything.select_publish(&[avc, aac, ac3, opus]);
    assert_eq!(selection.kept(), &[0, 1, 2, 3]);
    assert!(selection.dropped().is_empty());
}
