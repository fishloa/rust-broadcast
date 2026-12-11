//! Routing E-RTMP v2 messages to IR tracks ("Enhanced Video", "Enhanced
//! Audio", "Multitrack Streaming via Enhanced RTMP").

use alloc::vec;
use alloc::vec::Vec;
use core::num::NonZeroUsize;

use broadcast_core::Serialize;
use broadcast_core::damage::DamageKind;
use rtmp_runtime::amf0::{Amf0Limits, Amf0Value};
use rtmp_runtime::flv::{
    AudioFourCc, AudioPacketType, AvMultitrackType, ExAudioTag, ExAudioTrack, ExTrackId, ExTracks,
    ExVideoBody, ExVideoTag, ExVideoTrack, FlvHeader, FlvTag, FrameType, TagType, VideoCommand,
    VideoFourCc, VideoPacketType,
};

use crate::flv_stream::{FlvDemuxLimits, StreamingFlvDemux};
use crate::ir::DemuxEvent;
use crate::pipeline::CodecConfig;

const LIMITS: FlvDemuxLimits = FlvDemuxLimits::for_profile(broadcast_core::Profile::Server)
    .with_amf0(
        Amf0Limits::for_profile(broadcast_core::Profile::Server)
            .with_max_depth(16)
            .with_max_values(256),
    )
    .with_max_resync_bytes(NonZeroUsize::MIN);

/// The `av1C` the spec authors' `testsrc.flv` opens with.
const AV1_RECORD: [u8; 20] = [
    0x81, 0x24, 0x00, 0x00, 0x0A, 0x0E, 0x20, 0x00, 0x00, 0x24, 0xCF, 0xA7, 0x0D, 0xBF, 0xFF, 0x34,
    0x04, 0x34, 0x00, 0x80,
];

/// An AV1 temporal unit: a temporal delimiter OBU only.
const AV1_TU: [u8; 2] = [0x12, 0x00];

struct File(Vec<u8>);

impl File {
    fn new() -> Self {
        Self(FlvHeader::new(true, true).try_to_bytes().unwrap())
    }

    fn tag(mut self, tag_type: TagType, timestamp: u32, body: &[u8]) -> Self {
        self.0.extend_from_slice(
            &FlvTag::new(tag_type, timestamp, body)
                .try_to_bytes()
                .unwrap(),
        );
        self
    }

    fn video(self, timestamp: u32, tag: &ExVideoTag<'_>) -> Self {
        self.tag(TagType::Video, timestamp, &tag.try_to_bytes().unwrap())
    }

    fn audio(self, timestamp: u32, tag: &ExAudioTag<'_>) -> Self {
        self.tag(TagType::Audio, timestamp, &tag.try_to_bytes().unwrap())
    }

    fn events(self) -> Vec<DemuxEvent> {
        let mut demux = StreamingFlvDemux::new(LIMITS);
        demux.feed(&self.0).expect("feed");
        let _ = demux.finish();
        let mut events = Vec::new();
        while let Some(event) = demux.poll_event() {
            events.push(event);
        }
        events
    }
}

fn av1_start(track: ExTrackId) -> ExVideoTrack<'static> {
    ExVideoTrack::new(VideoFourCc::Av1, &AV1_RECORD).with_track_id(track)
}

fn multitrack<'a>(packet_type: VideoPacketType, tracks: Vec<ExVideoTrack<'a>>) -> ExVideoTag<'a> {
    ExVideoTag::new(
        FrameType::Keyframe,
        packet_type,
        ExVideoBody::Tracks(ExTracks::Multitrack {
            multitrack_type: AvMultitrackType::ManyTracks,
            tracks,
        }),
    )
}

fn added(events: &[DemuxEvent]) -> Vec<(u32, &'static str)> {
    events
        .iter()
        .filter_map(|e| match e {
            DemuxEvent::TrackAdded(spec) => Some((spec.track_id.value(), spec.config.name())),
            _ => None,
        })
        .collect()
}

fn samples(events: &[DemuxEvent]) -> Vec<(u32, Option<i64>)> {
    events
        .iter()
        .filter_map(|e| match e {
            DemuxEvent::Sample { track_id, sample } => {
                Some((track_id.value(), sample.timing.and_then(|t| t.dts())))
            }
            _ => None,
        })
        .collect()
}

fn damage(events: &[DemuxEvent]) -> Vec<DamageKind> {
    events
        .iter()
        .filter_map(|e| match e {
            DemuxEvent::Damage(d) => Some(d.kind()),
            _ => None,
        })
        .collect()
}

/// Each multitrack `trackId` is its own IR track, announced at its own
/// sequence start, and its frames feed only that track.
#[test]
fn each_multitrack_track_id_is_its_own_track() {
    let ids = [ExTrackId::DEFAULT, ExTrackId::new(1)];
    let starts: Vec<_> = ids.iter().map(|id| av1_start(*id)).collect();
    let frames: Vec<_> = ids
        .iter()
        .map(|id| ExVideoTrack::new(VideoFourCc::Av1, &AV1_TU).with_track_id(*id))
        .collect();
    let events = File::new()
        .video(0, &multitrack(VideoPacketType::SequenceStart, starts))
        .video(0, &multitrack(VideoPacketType::CodedFrames, frames.clone()))
        .video(40, &multitrack(VideoPacketType::CodedFrames, frames))
        .events();
    assert_eq!(added(&events), [(1, "AV1"), (2, "AV1")]);
    let mut got = samples(&events);
    got.sort();
    assert_eq!(
        got,
        [(1, Some(0)), (1, Some(40)), (2, Some(0)), (2, Some(40))]
    );
    assert!(damage(&events).is_empty(), "{events:?}");
}

/// A codec whose record states no size takes the `onMetaData` size, for the
/// default track only.
#[test]
fn av1_takes_the_metadata_size() {
    let mut script = Amf0Value::String("onMetaData".into())
        .try_to_bytes()
        .unwrap();
    script.extend_from_slice(
        &Amf0Value::EcmaArray(vec![
            ("width".into(), Amf0Value::Number(980.0)),
            ("height".into(), Amf0Value::Number(540.0)),
        ])
        .try_to_bytes()
        .unwrap(),
    );
    let events = File::new()
        .tag(TagType::Script, 0, &script)
        .video(
            0,
            &ExVideoTag::single(
                FrameType::Keyframe,
                VideoPacketType::SequenceStart,
                av1_start(ExTrackId::DEFAULT),
            ),
        )
        .events();
    let size = events.iter().find_map(|e| match e {
        DemuxEvent::TrackAdded(spec) => match &spec.config {
            CodecConfig::Av1 { width, height, .. } => Some((*width, *height)),
            _ => None,
        },
        _ => None,
    });
    assert_eq!(size, Some((980, 540)));
}

/// The caller's AV1 bounds decide how much of an `av1C`'s configOBUs may be
/// read; a limit below the sequence header falls back to the metadata size
/// and reports the skipped OBU.
#[test]
fn the_callers_av1_limit_bounds_the_sequence_header_read() {
    let mut script = Amf0Value::String("onMetaData".into())
        .try_to_bytes()
        .unwrap();
    script.extend_from_slice(
        &Amf0Value::EcmaArray(vec![
            ("width".into(), Amf0Value::Number(980.0)),
            ("height".into(), Amf0Value::Number(540.0)),
        ])
        .try_to_bytes()
        .unwrap(),
    );
    let file = File::new()
        .tag(TagType::Script, 0, &script)
        .video(
            0,
            &ExVideoTag::single(
                FrameType::Keyframe,
                VideoPacketType::SequenceStart,
                av1_start(ExTrackId::DEFAULT),
            ),
        );
    let limits = LIMITS.with_av1(
        broadcast_bitstream::Av1Limits::for_profile(broadcast_core::Profile::Headend)
            .with_max_obu_bytes(1),
    );
    let mut demux = StreamingFlvDemux::new(limits);
    demux.feed(&file.0).expect("a tight AV1 limit is not fatal");
    let _ = demux.finish();
    let mut events = Vec::new();
    while let Some(event) = demux.poll_event() {
        events.push(event);
    }
    let size = events.iter().find_map(|event| match event {
        DemuxEvent::TrackAdded(spec) => match &spec.config {
            CodecConfig::Av1 { width, height, .. } => Some((*width, *height)),
            _ => None,
        },
        _ => None,
    });
    assert_eq!(size, Some((980, 540)), "no AV1 size under the caller's cap");
    assert!(
        damage(&events).contains(&DamageKind::Resynchronised),
        "the skipped OBU is reported"
    );
}

/// Frames before their sequence start, a reserved packet type and a FourCC
/// this crate does not map are each reported, never silently dropped; a
/// command frame and a repeated identical sequence start are not damage.
#[test]
fn what_is_left_out_is_reported() {
    let start = ExVideoTag::single(
        FrameType::Keyframe,
        VideoPacketType::SequenceStart,
        av1_start(ExTrackId::DEFAULT),
    );
    let frame = ExVideoTag::single(
        FrameType::Keyframe,
        VideoPacketType::CodedFrames,
        ExVideoTrack::new(VideoFourCc::Av1, &AV1_TU),
    );
    let events = File::new()
        .video(0, &frame)
        .video(0, &start)
        .video(0, &start)
        .video(
            0,
            &ExVideoTag::new(
                FrameType::VideoInfo,
                VideoPacketType::CodedFrames,
                ExVideoBody::Command(VideoCommand::StartSeek),
            ),
        )
        .tag(TagType::Video, 0, &[0x99, b'a', b'v', b'0', b'1'])
        .video(
            0,
            &ExVideoTag::single(
                FrameType::Keyframe,
                VideoPacketType::SequenceStart,
                ExVideoTrack::new(VideoFourCc::Unknown(0x7878_7878), &[1])
                    .with_track_id(ExTrackId::DEFAULT),
            ),
        )
        .video(40, &frame)
        .events();
    assert_eq!(added(&events), [(1, "AV1")]);
    assert!(
        !events
            .iter()
            .any(|e| matches!(e, DemuxEvent::TrackUpdated(_))),
        "an identical re-send updates nothing"
    );
    assert_eq!(
        damage(&events),
        [
            DamageKind::MediaUnitDropped,
            DamageKind::MetadataUninterpreted,
            DamageKind::MetadataUninterpreted,
        ]
    );
    assert_eq!(samples(&events), [(1, Some(40))]);
}

/// A sequence start whose record does not read is skipped metadata.
#[test]
fn an_unreadable_sequence_start_is_skipped_metadata() {
    let events = File::new()
        .video(
            0,
            &ExVideoTag::single(
                FrameType::Keyframe,
                VideoPacketType::SequenceStart,
                ExVideoTrack::new(VideoFourCc::Hevc, &[0x01, 0x02]),
            ),
        )
        .audio(
            0,
            &ExAudioTag::single(
                AudioPacketType::SequenceStart,
                ExAudioTrack::new(AudioFourCc::Opus, b"OpusTags"),
            ),
        )
        .events();
    assert_eq!(
        damage(&events),
        [DamageKind::MetadataSkipped, DamageKind::MetadataSkipped]
    );
    assert!(added(&events).is_empty());
}

/// E-AC-3 has no sequence start: its first frame configures the track, and
/// audio frames of an unmapped codec are reported.
#[test]
fn a_frame_configured_audio_track_starts_at_its_first_frame() {
    let es = test_harness::ac3::seven_one_eac3_es();
    let frame = ExAudioTag::single(
        AudioPacketType::CodedFrames,
        ExAudioTrack::new(AudioFourCc::Eac3, &es),
    );
    let events = File::new()
        .audio(0, &frame)
        .audio(32, &frame)
        .audio(
            64,
            &ExAudioTag::single(
                AudioPacketType::CodedFrames,
                ExAudioTrack::new(AudioFourCc::Opus, &[0xF8]),
            ),
        )
        .audio(
            64,
            &ExAudioTag::single(
                AudioPacketType::Reserved(9),
                ExAudioTrack::new(AudioFourCc::Opus, &[]),
            ),
        )
        .events();
    assert_eq!(added(&events), [(1, "E-AC-3")]);
    assert_eq!(samples(&events), [(1, Some(0)), (1, Some(32))]);
    assert_eq!(
        damage(&events),
        [
            DamageKind::MediaUnitDropped,
            DamageKind::MetadataUninterpreted
        ]
    );
}

/// A changed sequence start on the same track updates it in place.
#[test]
fn a_changed_sequence_start_updates_the_track() {
    let mut other = AV1_RECORD;
    other[1] = 0x08;
    let events = File::new()
        .video(
            0,
            &ExVideoTag::single(
                FrameType::Keyframe,
                VideoPacketType::SequenceStart,
                av1_start(ExTrackId::DEFAULT),
            ),
        )
        .video(
            0,
            &ExVideoTag::single(
                FrameType::Keyframe,
                VideoPacketType::SequenceStart,
                ExVideoTrack::new(VideoFourCc::Av1, &other),
            ),
        )
        .events();
    let updated = events
        .iter()
        .filter(|e| matches!(e, DemuxEvent::TrackUpdated(spec) if spec.track_id.value() == 1))
        .count();
    assert_eq!(updated, 1);
}

/// A strict demuxer refuses a backwards timestamp on an E-RTMP track too.
#[test]
fn strict_mode_reaches_enhanced_tracks() {
    let frame = ExVideoTag::single(
        FrameType::Keyframe,
        VideoPacketType::CodedFrames,
        ExVideoTrack::new(VideoFourCc::Av1, &AV1_TU),
    );
    let file = File::new()
        .video(
            0,
            &ExVideoTag::single(
                FrameType::Keyframe,
                VideoPacketType::SequenceStart,
                av1_start(ExTrackId::DEFAULT),
            ),
        )
        .video(40, &frame)
        .video(20, &frame);
    let mut demux = StreamingFlvDemux::strict(LIMITS);
    assert!(demux.feed(&file.0).is_err(), "a rewind is refused");
}

/// A legacy AVC tag never feeds a track configured for another codec: the
/// real HEVC sequence start followed by 75 real legacy AVC NALU tags gives
/// an HEVC track with no samples and one dropped-unit report per AVC tag.
#[test]
fn legacy_frames_never_feed_a_track_of_another_codec() {
    let Some(file) =
        test_fixtures::require_bytes("rtmp/enhanced/mix-hevc-start-legacy-avc.flv", "flv_route")
    else {
        return;
    };
    let mut demux = StreamingFlvDemux::new(LIMITS);
    demux.feed(&file).expect("feed");
    let _ = demux.finish();
    let mut events = Vec::new();
    while let Some(event) = demux.poll_event() {
        events.push(event);
    }
    assert_eq!(added(&events), [(1, "HEVC")]);
    assert!(
        samples(&events).is_empty(),
        "no AVC frame in the HEVC track"
    );
    let dropped = damage(&events)
        .into_iter()
        .filter(|kind| *kind == DamageKind::MediaUnitDropped)
        .count();
    assert_eq!(dropped, 75);
}

/// The same for audio: a legacy AAC raw frame after an Opus sequence start
/// is reported, not appended to the Opus track.
#[test]
fn legacy_aac_frames_never_feed_an_opus_track() {
    let opus_head = [
        b'O', b'p', b'u', b's', b'H', b'e', b'a', b'd', 0x01, 0x01, 0x38, 0x01, 0x80, 0xBB, 0x00,
        0x00, 0x00, 0x00, 0x00,
    ];
    let events = File::new()
        .audio(
            0,
            &ExAudioTag::single(
                AudioPacketType::SequenceStart,
                ExAudioTrack::new(AudioFourCc::Opus, &opus_head),
            ),
        )
        .tag(TagType::Audio, 20, &[0xAF, 0x01, 0x21, 0x10])
        .events();
    assert_eq!(added(&events), [(1, "Opus")]);
    assert!(samples(&events).is_empty());
    assert_eq!(damage(&events), [DamageKind::MediaUnitDropped]);
}

/// A `ModEx` `TimestampOffsetNano` is applied at the millisecond clock
/// (rounded to the nearest millisecond); one past 999 999 ns is reported and
/// not applied.
#[test]
fn a_nanosecond_offset_moves_the_sample_to_the_nearest_millisecond() {
    use rtmp_runtime::flv::{ModEx, ModExType};
    let start = ExVideoTag::single(
        FrameType::Keyframe,
        VideoPacketType::SequenceStart,
        av1_start(ExTrackId::DEFAULT),
    );
    let frame = |nanos: u32| {
        ExVideoTag::single(
            FrameType::Keyframe,
            VideoPacketType::CodedFrames,
            ExVideoTrack::new(VideoFourCc::Av1, &AV1_TU),
        )
        .with_mod_ex(vec![ModEx::new(
            ModExType::TimestampOffsetNano,
            Vec::leak(nanos.to_be_bytes()[1..].to_vec()),
        )])
    };
    let events = File::new()
        .video(0, &start)
        .video(40, &frame(600_000))
        .video(80, &frame(400_000))
        .video(120, &frame(0xFF_FFFF))
        .events();
    assert_eq!(
        samples(&events),
        [(1, Some(41)), (1, Some(80)), (1, Some(120))]
    );
    assert_eq!(damage(&events), [DamageKind::MetadataUninterpreted]);
}

/// A message carries one `TimestampOffsetNano`: a hostile tag repeating the
/// signal does not move its sample by the sum (five signals would be 5 ms,
/// past the next tag). The first is applied, each further one is reported.
#[test]
fn repeated_nanosecond_offsets_are_not_summed() {
    use rtmp_runtime::flv::{ModEx, ModExType};
    let start = ExVideoTag::single(
        FrameType::Keyframe,
        VideoPacketType::SequenceStart,
        av1_start(ExTrackId::DEFAULT),
    );
    let offset = || {
        ModEx::new(
            ModExType::TimestampOffsetNano,
            Vec::leak(600_000u32.to_be_bytes()[1..].to_vec()),
        )
    };
    let frame = |signals: usize| {
        ExVideoTag::single(
            FrameType::Keyframe,
            VideoPacketType::CodedFrames,
            ExVideoTrack::new(VideoFourCc::Av1, &AV1_TU),
        )
        .with_mod_ex((0..signals).map(|_| offset()).collect())
    };
    let events = File::new()
        .video(0, &start)
        .video(40, &frame(5))
        .video(42, &frame(0))
        .events();
    assert_eq!(samples(&events), [(1, Some(41)), (1, Some(42))]);
    assert_eq!(
        damage(&events),
        [DamageKind::MetadataUninterpreted; 4],
        "each repeated signal is reported"
    );
}

/// An AV1 sequence start in its MPEG-2 TS form configures no track and is
/// reported.
#[test]
fn an_mpeg2ts_sequence_start_is_reported() {
    let events = File::new()
        .video(
            0,
            &ExVideoTag::single(
                FrameType::Keyframe,
                VideoPacketType::Mpeg2TsSequenceStart,
                ExVideoTrack::new(VideoFourCc::Av1, &[0x80, 0x04, 0x01, 0x02]),
            ),
        )
        .events();
    assert!(added(&events).is_empty());
    assert_eq!(damage(&events), [DamageKind::MetadataUninterpreted]);
}

/// A legacy MP3 tag (`SoundFormat` 2) is a track configured from its first
/// frame header.
#[test]
fn legacy_mp3_is_carried() {
    let mut frame = vec![0x2F, 0xFF, 0xFB, 0x90, 0x64];
    frame.resize(1 + 417, 0);
    let events = File::new()
        .tag(TagType::Audio, 0, &frame)
        .tag(TagType::Audio, 26, &frame)
        .events();
    assert_eq!(added(&events), [(1, "MPEG-1/2 Audio")]);
    assert_eq!(samples(&events), [(1, Some(0)), (1, Some(26))]);
}

/// The caller's `max_tracks` bounds how many tracks one stream announces: a
/// further track is dropped and reported, and the stream goes on.
#[test]
fn the_track_count_is_the_callers() {
    let starts: Vec<_> = (0..3u8).map(|id| av1_start(ExTrackId::new(id))).collect();
    let file = File::new().video(0, &multitrack(VideoPacketType::SequenceStart, starts));
    let mut demux = StreamingFlvDemux::new(LIMITS.with_max_tracks(NonZeroUsize::new(2).unwrap()));
    demux
        .feed(&file.0)
        .expect("a track past the limit is dropped, the stream goes on");
    let _ = demux.finish();
    let mut events = Vec::new();
    while let Some(event) = demux.poll_event() {
        events.push(event);
    }
    assert_eq!(added(&events).len(), 2, "the two tracks within the limit");
    assert_eq!(damage(&events), [DamageKind::TrackDropped]);
}

/// An encoder resends its sequence header on every keyframe: a track that
/// was refused for the caller's limit is reported once, not once per header.
#[test]
fn a_dropped_track_is_reported_once_when_its_header_is_resent() {
    let starts: Vec<_> = (0..3u8).map(|id| av1_start(ExTrackId::new(id))).collect();
    let packet = multitrack(VideoPacketType::SequenceStart, starts);
    let file = File::new()
        .video(0, &packet)
        .video(0, &packet)
        .video(0, &packet);
    let mut demux = StreamingFlvDemux::new(LIMITS.with_max_tracks(NonZeroUsize::new(2).unwrap()));
    demux.feed(&file.0).expect("a dropped track is not fatal");
    let _ = demux.finish();
    let mut events = Vec::new();
    while let Some(event) = demux.poll_event() {
        events.push(event);
    }
    assert_eq!(
        damage(&events)
            .iter()
            .filter(|kind| **kind == DamageKind::TrackDropped)
            .count(),
        1
    );
}

/// A non-default video track takes its size from `videoTrackIdInfoMap`.
#[test]
fn a_non_default_track_takes_its_info_map_size() {
    let vp9 = [0x00u8, 0x14, 0x82, 0x02, 0x02, 0x02, 0x00, 0x00];
    let mut script = Amf0Value::String("onMetaData".into())
        .try_to_bytes()
        .unwrap();
    script.extend_from_slice(
        &Amf0Value::EcmaArray(vec![(
            "videoTrackIdInfoMap".into(),
            Amf0Value::Object(vec![(
                "1".into(),
                Amf0Value::Object(vec![
                    ("width".into(), Amf0Value::Number(1024.0)),
                    ("height".into(), Amf0Value::Number(768.0)),
                ]),
            )]),
        )])
        .try_to_bytes()
        .unwrap(),
    );
    let events = File::new()
        .tag(TagType::Script, 0, &script)
        .video(
            0,
            &ExVideoTag::new(
                FrameType::Keyframe,
                VideoPacketType::SequenceStart,
                ExVideoBody::Tracks(ExTracks::Multitrack {
                    multitrack_type: AvMultitrackType::OneTrack,
                    tracks: vec![
                        ExVideoTrack::new(VideoFourCc::Vp9, &vp9).with_track_id(ExTrackId::new(1)),
                    ],
                }),
            ),
        )
        .events();
    let size = events.iter().find_map(|e| match e {
        DemuxEvent::TrackAdded(spec) => match &spec.config {
            CodecConfig::Vp9 { width, height, .. } => Some((*width, *height)),
            _ => None,
        },
        _ => None,
    });
    assert_eq!(size, Some((1024, 768)));
}

/// A `Metadata` packet's `colorInfo` with every value a typical HDR10
/// stream states: BT.2020 primaries, PQ, the P3-D65 mastering display.
fn hdr10_color_info() -> Vec<u8> {
    use alloc::string::ToString;
    let number = |name: &str, value: f64| (name.to_string(), Amf0Value::Number(value));
    let values = [
        Amf0Value::String(rtmp_runtime::flv::COLOR_INFO.to_string()),
        Amf0Value::Object(vec![
            (
                "colorConfig".to_string(),
                Amf0Value::Object(vec![
                    number("bitDepth", 10.0),
                    number("colorPrimaries", 9.0),
                    number("transferCharacteristics", 16.0),
                    number("matrixCoefficients", 9.0),
                ]),
            ),
            (
                "hdrCll".to_string(),
                Amf0Value::Object(vec![number("maxFall", 400.0), number("maxCLL", 1000.0)]),
            ),
            (
                "hdrMdcv".to_string(),
                Amf0Value::Object(vec![
                    number("redX", 0.68),
                    number("redY", 0.32),
                    number("greenX", 0.265),
                    number("greenY", 0.69),
                    number("blueX", 0.15),
                    number("blueY", 0.06),
                    number("whitePointX", 0.3127),
                    number("whitePointY", 0.329),
                    number("maxLuminance", 1000.0),
                    number("minLuminance", 0.0001),
                ]),
            ),
        ]),
    ];
    let mut body = Vec::new();
    for value in &values {
        body.extend_from_slice(&value.try_to_bytes().unwrap());
    }
    body
}

/// The HDR10 static metadata [`hdr10_color_info`] states, in the H.265
/// D.3.28 / D.3.35 units the IR holds (chromaticity in 0.00002, luminance in
/// 0.0001 cd/m2; primaries in SEI order green, blue, red).
fn hdr10_static() -> broadcast_bitstream::hdr::HdrStaticMetadata {
    use isobmff::hdr_boxes::{ChromaticityXy, ContentLightLevel, MasteringDisplayColourVolume};
    let xy = |x, y| ChromaticityXy { x, y };
    broadcast_bitstream::hdr::HdrStaticMetadata::new(
        Some(MasteringDisplayColourVolume {
            display_primaries: [xy(13_250, 34_500), xy(7_500, 3_000), xy(34_000, 16_000)],
            white_point: xy(15_635, 16_450),
            max_display_mastering_luminance: 10_000_000,
            min_display_mastering_luminance: 1,
        }),
        Some(ContentLightLevel {
            max_content_light_level: 1000,
            max_pic_average_light_level: 400,
        }),
    )
}

fn metadata_packet(body: &[u8]) -> ExVideoTag<'_> {
    ExVideoTag::single(
        FrameType::VideoInfo,
        VideoPacketType::Metadata,
        ExVideoTrack::new(VideoFourCc::Av1, body),
    )
}

/// A `colorInfo` sent before the sequence start is the track's HDR static
/// metadata when it is announced; one sent after updates the track. AV1
/// has no colour description in the IR, so its `colorConfig` is reported.
#[test]
fn color_info_is_the_tracks_hdr_metadata() {
    let body = hdr10_color_info();
    let start = ExVideoTag::single(
        FrameType::Keyframe,
        VideoPacketType::SequenceStart,
        av1_start(ExTrackId::DEFAULT),
    );
    let before = File::new()
        .video(0, &metadata_packet(&body))
        .video(0, &start)
        .events();
    let announced = before
        .iter()
        .find_map(|e| match e {
            DemuxEvent::TrackAdded(spec) => Some(spec.hdr),
            _ => None,
        })
        .expect("the track");
    assert_eq!(announced, Some(hdr10_static()));
    assert_eq!(damage(&before), [DamageKind::MetadataUninterpreted]);

    let after = File::new()
        .video(0, &start)
        .video(0, &metadata_packet(&body))
        .events();
    let updated = after
        .iter()
        .find_map(|e| match e {
            DemuxEvent::TrackUpdated(spec) => Some(spec.hdr),
            _ => None,
        })
        .expect("the track is updated");
    assert_eq!(updated, Some(hdr10_static()));
}

/// A `colorInfo` that states only one HDR part merges with what the track's
/// codec already carries; an out-of-range part is refused with damage.
#[test]
fn color_info_merges_its_hdr_parts_with_the_tracks_metadata() {
    use alloc::collections::VecDeque;
    use alloc::string::ToString;
    use broadcast_bitstream::hdr::HdrStaticMetadata;
    use rtmp_runtime::flv::COLOR_INFO;

    let cll = |max_cll: f64| {
        rtmp_runtime::flv::ColorInfo::from_values(&[
            Amf0Value::String(COLOR_INFO.to_string()),
            Amf0Value::Object(vec![(
                "hdrCll".to_string(),
                Amf0Value::Object(vec![
                    ("maxCLL".to_string(), Amf0Value::Number(max_cll)),
                    ("maxFall".to_string(), Amf0Value::Number(400.0)),
                ]),
            )]),
        ])
        .expect("a colorInfo")
    };

    let start = ExVideoTag::single(
        FrameType::Keyframe,
        VideoPacketType::SequenceStart,
        av1_start(ExTrackId::DEFAULT),
    );
    let events = File::new().video(0, &start).events();
    let mut base = events
        .iter()
        .find_map(|event| match event {
            DemuxEvent::TrackAdded(spec) => Some(spec.clone()),
            _ => None,
        })
        .expect("the track");
    let expected = hdr10_static();
    let mdcv = *expected.mastering_display().expect("the mastering display");
    base.hdr = Some(HdrStaticMetadata::new(Some(mdcv), None));
    let span = super::TagSpan { offset: 0, len: 0 };

    let cll_only = cll(1000.0);
    let mut reports = VecDeque::new();
    let merged = super::with_color(&base, Some(&cll_only), span, &mut reports);
    let hdr = merged.hdr.expect("HDR metadata");
    assert_eq!(
        hdr.mastering_display(),
        Some(&mdcv),
        "keep the codec's MDCV"
    );
    assert_eq!(hdr.content_light_level(), expected.content_light_level());
    assert!(reports.is_empty(), "valid values are not damage");

    let out_of_range = cll(1e9);
    let mut reports = VecDeque::new();
    let merged = super::with_color(&base, Some(&out_of_range), span, &mut reports);
    assert_eq!(
        merged.hdr.expect("HDR metadata").mastering_display(),
        Some(&mdcv)
    );
    let reports: Vec<_> = reports.into_iter().collect();
    assert!(
        damage(&reports).contains(&DamageKind::MetadataUninterpreted),
        "a refused HDR value is reported"
    );
}
