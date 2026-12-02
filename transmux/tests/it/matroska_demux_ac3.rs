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
