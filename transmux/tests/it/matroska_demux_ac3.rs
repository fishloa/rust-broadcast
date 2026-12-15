//! `MatroskaDemux` reads `A_AC3` and `A_EAC3` tracks as AC-3 and E-AC-3, with
//! the configuration built from the first Block (the CodecIDs carry no
//! `CodecPrivate`), as the TS demuxer builds it from the first syncframe.
//!
//! Fixtures: `fixtures/mkv/ac3.mkv` and `fixtures/mkv/eac3.mkv`, stream-copy
//! remuxes of `fixtures/ts/dolby/{ac3,eac3}.ts` (see `fixtures/mkv/PROVENANCE.md`).
//! Oracle: ffprobe reads both as one mono 44.1 kHz audio stream of 58 packets.

use test_harness::collect::{CollectMode, Collected, media_from_matroska, media_from_ts};
use transmux::pipeline::CodecConfig;

const PACKETS: usize = 58;
const SAMPLE_RATE: u32 = 44_100;
const CHANNELS: u16 = 1;

fn audio(media: &Collected) -> &test_harness::collect::CollectedTrack {
    assert_eq!(media.tracks.len(), 1, "one audio track");
    &media.tracks[0]
}

fn read(fixture: &str) -> Collected {
    let bytes = test_fixtures::read(fixture);
    media_from_matroska(&bytes, CollectMode::Seekable).expect("demux Matroska")
}

fn payloads(track: &test_harness::collect::CollectedTrack) -> Vec<Vec<u8>> {
    track.samples.iter().map(|s| s.data.to_vec()).collect()
}

#[test]
fn a_ac3_is_ac3_with_the_ts_demuxers_config_and_frames() {
    let track = read("mkv/ac3.mkv");
    let track = audio(&track);
    let CodecConfig::Ac3 {
        config,
        channel_count,
        sample_rate,
        ..
    } = &track.spec.config
    else {
        panic!("expected AC-3, got {}", track.spec.config.name());
    };
    assert_eq!(*channel_count, CHANNELS);
    assert_eq!(*sample_rate, SAMPLE_RATE);
    assert_eq!(track.samples.len(), PACKETS);

    let ts = media_from_ts(&test_fixtures::read("ts/dolby/ac3.ts")).expect("demux TS");
    let ts = audio(&ts);
    let CodecConfig::Ac3 {
        config: ts_config, ..
    } = &ts.spec.config
    else {
        panic!("TS demux gives AC-3");
    };
    assert_eq!(config, ts_config, "the same dac3 as the TS demuxer builds");
    assert_eq!(payloads(track), payloads(ts), "the same syncframes");
}

#[test]
fn a_eac3_is_eac3_with_the_ts_demuxers_config_and_frames() {
    let track = read("mkv/eac3.mkv");
    let track = audio(&track);
    let CodecConfig::Eac3 {
        config,
        channel_count,
        sample_rate,
        ..
    } = &track.spec.config
    else {
        panic!("expected E-AC-3, got {}", track.spec.config.name());
    };
    assert_eq!(*channel_count, CHANNELS);
    assert_eq!(*sample_rate, SAMPLE_RATE);
    assert_eq!(track.samples.len(), PACKETS);

    let ts = media_from_ts(&test_fixtures::read("ts/dolby/eac3.ts")).expect("demux TS");
    let ts = audio(&ts);
    let CodecConfig::Eac3 {
        config: ts_config, ..
    } = &ts.spec.config
    else {
        panic!("TS demux gives E-AC-3");
    };
    assert_eq!(config, ts_config, "the same dec3 as the TS demuxer builds");
    assert_eq!(payloads(track), payloads(ts), "the same access units");
}

#[test]
fn the_config_does_not_depend_on_how_the_input_is_fed() {
    for fixture in ["mkv/ac3.mkv", "mkv/eac3.mkv"] {
        let bytes = test_fixtures::read(fixture);
        let whole = media_from_matroska(&bytes, CollectMode::Seekable).expect("seekable");
        let piecewise =
            media_from_matroska(&bytes, CollectMode::Sequential { chunk: 7 }).expect("sequential");
        assert_eq!(audio(&whole).spec.config, audio(&piecewise).spec.config);
        assert_eq!(payloads(audio(&whole)), payloads(audio(&piecewise)));
    }
}

fn with_damaged_first_syncframe(fixture: &str, syncword: [u8; 2]) -> Vec<u8> {
    let mut bytes = test_fixtures::read(fixture);
    let at = bytes
        .windows(syncword.len())
        .position(|w| w == syncword)
        .expect("the fixture holds a syncframe");
    bytes[at] ^= 0xFF;
    bytes
}

#[test]
fn a_damaged_first_frame_drops_the_ac3_track_and_names_the_cause() {
    for (fixture, syncword, field) in [
        ("mkv/ac3.mkv", [0x0B, 0x77], "AC-3 first frame"),
        ("mkv/eac3.mkv", [0x0B, 0x77], "E-AC-3 first frame"),
    ] {
        let bytes = with_damaged_first_syncframe(fixture, syncword);
        let error = media_from_matroska(&bytes, CollectMode::Seekable)
            .expect_err("a damaged first frame leaves no playable track");
        let transmux::error::Error::NoMatroskaPlayableTrack { causes, .. } = error else {
            panic!("{fixture}: expected a typed no-playable error, got {error:?}");
        };
        assert_eq!(causes.len(), 1, "{fixture}: {causes:?}");
        assert_eq!(causes[0].0.value(), 1);
        assert!(
            matches!(&causes[0].1, broadcast_core::error::WireError::InvalidField(bad) if bad.field == field),
            "{fixture}: wrong cause {:?}",
            causes[0].1
        );
    }
}

fn with_every_syncword_damaged(fixture: &str) -> Vec<u8> {
    let mut bytes = test_fixtures::read(fixture);
    let mut at = 0;
    while at + 1 < bytes.len() {
        if bytes[at] == 0x0B && bytes[at + 1] == 0x77 {
            bytes[at] ^= 0xFF;
            at += 2;
        } else {
            at += 1;
        }
    }
    bytes
}

fn block_drops(damages: &[broadcast_core::damage::Damage]) -> Vec<(Option<u32>, Option<u64>)> {
    damages
        .iter()
        .filter(|d| d.kind() == broadcast_core::damage::DamageKind::MediaUnitDropped)
        .map(|d| {
            (
                d.location().track().map(|track| track.value()),
                d.location().ordinal(),
            )
        })
        .collect()
}

/// A track none of whose Blocks can be configured reports its first dropped
/// Block at once (the track and the Block's ordinal), and at most one more
/// at the end, for the latest: never one per Block.
#[test]
fn blocks_of_a_track_that_never_configures_report_one_typed_track_drop() {
    for fixture in ["mkv/ac3.mkv", "mkv/eac3.mkv"] {
        let bytes = with_every_syncword_damaged(fixture);
        let error = media_from_matroska(&bytes, CollectMode::Seekable)
            .expect_err("a track none of whose frames configure it leaves no playable track");
        let transmux::error::Error::NoMatroskaPlayableTrack { causes, .. } = error else {
            panic!("{fixture}: expected a typed no-playable error, got {error:?}");
        };
        assert_eq!(causes.len(), 1, "{fixture}: {causes:?}");
    }
}

#[test]
fn leading_blocks_dropped_before_the_track_configures_abandon_the_track() {
    let bytes = test_fixtures::read("mkv/ac3.mkv");
    let mut damaged = bytes.clone();
    let mut hits = 0;
    let mut at = 0;
    while at + 1 < damaged.len() && hits < LEADING_DAMAGED {
        if damaged[at] == 0x0B && damaged[at + 1] == 0x77 {
            damaged[at] ^= 0xFF;
            hits += 1;
            at += 2;
        } else {
            at += 1;
        }
    }
    let error = media_from_matroska(&damaged, CollectMode::Seekable)
        .expect_err("the first damaged syncframe leaves no playable track");
    let transmux::error::Error::NoMatroskaPlayableTrack { causes, .. } = error else {
        panic!("expected a typed no-playable error, got {error:?}");
    };
    assert_eq!(causes.len(), 1, "{causes:?}");
    assert_eq!(causes[0].0.value(), 1);
}

/// A live source that never ends and never configures the track reports the
/// drop as it happens, not when the stream is over.
#[test]
fn a_live_stream_reports_the_first_dropped_block_before_it_ends() {
    use broadcast_core::stage::Stage as _;
    use transmux::DemuxEvent;
    use transmux::matroska_demux::{MatroskaDemux, MatroskaDemuxConfig, MatroskaInput};

    let bytes = with_every_syncword_damaged("mkv/ac3.mkv");
    let config = MatroskaDemuxConfig::for_profile(broadcast_core::Profile::Headend)
        .with_limits(test_harness::collect::matroska_limits())
        .with_max_held_bytes(64 << 20)
        .with_max_unspaced_hold_bytes(64 << 20);
    let mut demux = MatroskaDemux::sequential(config);
    let mut damages = Vec::new();
    for piece in bytes.chunks(512) {
        demux
            .feed(
                MatroskaInput::Next(piece),
                broadcast_core::stage::Instant::ZERO,
            )
            .expect("feed");
        while let Some(event) = demux.poll() {
            if let DemuxEvent::Damage(damage) = event {
                damages.push(damage);
            }
        }
    }
    assert_eq!(
        block_drops(&damages)[0],
        (Some(1), Some(0)),
        "reported while the stream is still open: {damages:?}"
    );
}

const LEADING_DAMAGED: usize = 5;

#[test]
fn damaged_ac3_first_frame_reports_one_track_dropped_with_a_typed_cause() {
    use broadcast_core::stage::Stage as _;
    use transmux::DemuxEvent;
    use transmux::matroska_demux::{MatroskaDemux, MatroskaDemuxConfig, MatroskaInput};

    let bytes = with_damaged_first_syncframe("mkv/ac3.mkv", [0x0B, 0x77]);
    let config = MatroskaDemuxConfig::for_profile(broadcast_core::Profile::Headend)
        .with_limits(test_harness::collect::matroska_limits())
        .with_max_held_bytes(64 << 20)
        .with_max_unspaced_hold_bytes(64 << 20);
    let mut demux = MatroskaDemux::sequential(config);
    let mut dropped = Vec::new();
    let mut collect = |demux: &mut MatroskaDemux| {
        while let Some(event) = demux.poll() {
            if let DemuxEvent::Damage(damage) = event
                && damage.kind() == broadcast_core::damage::DamageKind::TrackDropped
            {
                dropped.push(damage);
            }
        }
    };
    for piece in bytes.chunks(512) {
        demux
            .feed(
                MatroskaInput::Next(piece),
                broadcast_core::stage::Instant::ZERO,
            )
            .expect("feed");
        collect(&mut demux);
    }
    let _ = demux.feed(MatroskaInput::Eof, broadcast_core::stage::Instant::ZERO);
    collect(&mut demux);
    assert_eq!(dropped.len(), 1, "{dropped:?}");
    assert_eq!(dropped[0].location().track().map(|id| id.value()), Some(1));
    assert!(
        matches!(
            dropped[0].cause(),
            Some(broadcast_core::error::WireError::InvalidField(bad)) if bad.field == "AC-3 first frame"
        ),
        "the cause names the first frame, not CodecPrivate: {:?}",
        dropped[0].cause()
    );
    assert!(
        !dropped[0].what().is_empty(),
        "the report names the configuration that failed"
    );
}
