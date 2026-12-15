//! A damaged per-track `CodecPrivate` drops only its own Matroska track.

use broadcast_core::damage::DamageKind;
use broadcast_core::error::WireError;
use broadcast_core::ids::TrackId;
use broadcast_core::stage::Instant;
use broadcast_matroska::{ElementHeader, ElementId};
use test_harness::collect::{self, CollectMode};
use test_harness::damage::{Damage, apply};
use transmux::CodecConfig;
use transmux::DemuxEvent;

const FIXTURE: &str = "mkv/av1-opus.webm";

fn demux(bytes: &[u8]) -> collect::Collected {
    collect::media_from_matroska(bytes, CollectMode::Seekable)
        .unwrap_or_else(|error| panic!("demux: {error}"))
}

fn samples(media: &collect::Collected, track: TrackId) -> Vec<u8> {
    let track = media
        .tracks
        .iter()
        .find(|entry| entry.spec.track_id == track)
        .unwrap_or_else(|| panic!("no track {track}"));
    track
        .samples
        .iter()
        .flat_map(|sample| sample.data.as_ref())
        .copied()
        .collect()
}

fn codec_private_offsets(bytes: &[u8], first_byte: Option<u8>) -> Vec<usize> {
    let id = ElementId::try_from_raw(broadcast_matroska::matroska::ids::CODEC_PRIVATE)
        .unwrap_or_else(|error| panic!("CodecPrivate id: {error}"));
    let mut id_bytes = [0u8; 4];
    let used = id
        .write(&mut id_bytes)
        .unwrap_or_else(|error| panic!("id: {error}"));
    let needle = &id_bytes[..used];
    bytes
        .windows(needle.len())
        .enumerate()
        .filter_map(|(offset, window)| {
            if window != needle {
                return None;
            }
            let (header, payload, _) = ElementHeader::split(&bytes[offset..]).ok()?;
            if header.id() != id || first_byte.is_some_and(|want| payload.first() != Some(&want)) {
                return None;
            }
            Some(offset)
        })
        .collect()
}

fn codec_private_offset(bytes: &[u8], first_byte: u8) -> usize {
    codec_private_offsets(bytes, Some(first_byte))
        .into_iter()
        .next()
        .unwrap_or_else(|| panic!("no CodecPrivate starting with {first_byte:#04x}"))
}

const AV1C_MARKER: u8 = 0x81;

#[test]
fn damaged_av1_codec_private_drops_only_the_av1_track() {
    let clean_bytes = test_fixtures::read(FIXTURE);
    let clean = demux(&clean_bytes);
    let av1 = clean
        .tracks
        .iter()
        .find(|entry| matches!(entry.spec.config, CodecConfig::Av1 { .. }))
        .unwrap_or_else(|| panic!("fixture has no AV1 track"));
    let audio = clean
        .tracks
        .iter()
        .find(|entry| matches!(entry.spec.config, CodecConfig::Opus { .. }))
        .unwrap_or_else(|| panic!("fixture has no Opus track"));
    let av1_samples = samples(&clean, av1.spec.track_id);
    let audio_samples = samples(&clean, audio.spec.track_id);

    let offset = codec_private_offset(&clean_bytes, AV1C_MARKER);
    let (_, payload, occupied) =
        ElementHeader::split(&clean_bytes[offset..]).expect("CodecPrivate element");
    let payload_offset = offset + occupied - payload.len();
    let damaged = apply(
        &clean_bytes,
        payload_offset,
        Damage::Field { width: 1, value: 0 },
        0x4891,
    );
    assert_ne!(
        damaged, clean_bytes,
        "damage must change CodecPrivate bytes"
    );

    let read = demux(&damaged);
    assert!(
        read.tracks
            .iter()
            .all(|entry| !matches!(entry.spec.config, CodecConfig::Av1 { .. })),
        "damaged AV1 track must never be announced"
    );
    assert!(
        read.tracks
            .iter()
            .any(|entry| entry.spec.track_id == audio.spec.track_id),
        "the Opus track must survive"
    );
    assert_eq!(
        samples(&read, audio.spec.track_id),
        audio_samples,
        "Opus sample bytes must be unchanged"
    );
    assert!(
        read.damages.iter().any(|damage| {
            damage.kind() == DamageKind::TrackDropped
                && damage.location().track() == Some(av1.spec.track_id)
                && damage.cause().is_some()
        }),
        "the dropped AV1 track must be reported with its id and cause: {:?}",
        read.damages
    );
    assert!(!av1_samples.is_empty(), "the clean AV1 track had samples");
}

fn stage_events(bytes: &[u8]) -> (Vec<DemuxEvent>, Option<transmux::Error>) {
    use broadcast_core::stage::Stage as _;
    use transmux::matroska_demux::{MatroskaDemux, MatroskaDemuxConfig, MatroskaInput};

    let config = MatroskaDemuxConfig::for_profile(broadcast_core::Profile::Headend)
        .with_limits(test_harness::collect::matroska_limits())
        .with_max_held_bytes(64 << 20)
        .with_max_unspaced_hold_bytes(64 << 20);
    let mut demux = MatroskaDemux::sequential(config);
    let mut events = Vec::new();
    let mut error = None;
    let drain = |demux: &mut MatroskaDemux, events: &mut Vec<DemuxEvent>| {
        while let Some(event) = demux.poll() {
            events.push(event);
        }
    };
    for piece in bytes.chunks(512) {
        if let Err(why) = demux.feed(MatroskaInput::Next(piece), Instant::ZERO) {
            error = Some(why);
            break;
        }
        drain(&mut demux, &mut events);
    }
    if error.is_none() {
        if let Err(why) = demux.feed(MatroskaInput::Eof, Instant::ZERO) {
            error = Some(why);
        }
        drain(&mut demux, &mut events);
    }
    if error.is_none() {
        if let Err(why) = demux.finish() {
            error = Some(why);
        }
        drain(&mut demux, &mut events);
    }
    (events, error)
}

fn track_dropped(events: &[DemuxEvent]) -> Vec<&broadcast_core::damage::Damage> {
    events
        .iter()
        .filter_map(|event| match event {
            DemuxEvent::Damage(damage)
                if damage.kind() == DamageKind::TrackDropped && damage.cause().is_some() =>
            {
                Some(damage)
            }
            _ => None,
        })
        .collect()
}

#[test]
fn damaged_avc_codec_private_drops_its_track_without_deferring() {
    let source = test_fixtures::read("mkv/h264-aac.mkv");
    let mut media = demux(&source);
    media.tracks[0].samples.clear();
    let bytes = crate::mux_bytes::mux_bytes(
        &mut transmux::MkvMuxStage::new(std::time::Duration::from_millis(5_000)),
        &media,
    );
    let offset = codec_private_offset(&bytes, AVC_START_CODE_MARKER);
    let damaged = apply(
        &bytes,
        offset,
        Damage::Field {
            width: 4,
            value: u32::MAX,
        },
        0x4891,
    );
    let (events, error) = stage_events(&damaged);
    assert!(error.is_none(), "the AAC track still plays: {error:?}");
    assert!(
        events.iter().all(|event| match event {
            DemuxEvent::TrackAdded(spec) => !matches!(spec.config, CodecConfig::Avc { .. }),
            _ => true,
        }),
        "the damaged AVC track is never announced"
    );
    let dropped = track_dropped(&events);
    assert_eq!(
        dropped.len(),
        1,
        "one typed report, not one per Block: {events:?}"
    );
    let track = dropped[0]
        .location()
        .track()
        .expect("the report names its track");
    assert_eq!(track.value(), 1);
    assert!(
        matches!(dropped[0].cause(), Some(WireError::BufferTooShort(short)) if short.what == "configurationVersion" || short.what == "avcC body")
            || matches!(dropped[0].cause(), Some(WireError::InvalidField(bad)) if bad.field == "AVC CodecPrivate"),
        "wrong cause: {:?}",
        dropped[0].cause()
    );
    assert!(
        events.iter().any(|event| matches!(event, DemuxEvent::TrackAbandoned { track_id: Some(id), .. } if *id == track)),
        "TrackAbandoned names the same track as the Damage"
    );
}

#[test]
fn a_damaged_track_does_not_hold_back_the_other_track() {
    let bytes = test_fixtures::read("mkv/h264-aac.mkv");
    let offset = codec_private_offset(&bytes, AVC_START_CODE_MARKER);
    let damaged = apply(
        &bytes,
        offset,
        Damage::Field {
            width: 4,
            value: u32::MAX,
        },
        0x4891,
    );
    let (events, error) = stage_events(&damaged);
    assert!(error.is_none(), "the AAC track still plays: {error:?}");
    let audio = events.iter().find_map(|event| match event {
        DemuxEvent::TrackAdded(spec) if matches!(spec.config, CodecConfig::Aac { .. }) => {
            Some(spec.track_id)
        }
        _ => None,
    });
    assert!(
        audio.is_some(),
        "the later AAC track is announced: {events:?}"
    );
    assert!(
        events
            .iter()
            .any(|event| matches!(event, DemuxEvent::TracksResolved { .. })),
        "TracksResolved is not held behind the abandoned track"
    );
    assert_eq!(track_dropped(&events).len(), 1);
}

const AVC_START_CODE_MARKER: u8 = 0x01;
const AAC_ASC_MARKER: u8 = 0x12;

#[test]
fn no_playable_track_after_every_codec_config_fails() {
    let bytes = test_fixtures::read("mkv/h264-aac.mkv");
    let offsets = [
        codec_private_offset(&bytes, AVC_START_CODE_MARKER),
        codec_private_offset(&bytes, AAC_ASC_MARKER),
    ];
    let mut damaged = bytes.clone();
    for offset in offsets {
        let field = apply(
            &bytes,
            offset,
            Damage::Field {
                width: 4,
                value: u32::MAX,
            },
            0x4891,
        );
        damaged[offset..offset + 4].copy_from_slice(&field[offset..offset + 4]);
    }
    let (events, error) = stage_events(&damaged);
    let causes = match error.expect("no playable track remains") {
        transmux::Error::NoMatroskaPlayableTrack { causes, .. } => causes,
        other => panic!("expected a typed no-playable error, got {other:?}"),
    };
    assert_eq!(causes.len(), 2, "both dropped tracks are named: {causes:?}");
    assert_eq!(track_dropped(&events).len(), 2);
    assert!(
        events
            .iter()
            .all(|event| !matches!(event, DemuxEvent::TrackAdded(_))),
        "no damaged track is announced"
    );
}
