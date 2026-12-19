//! AC-4 in MPEG-2 TS with no `ac4_dsi` in the PMT (issue #5061 part 3): a
//! `stream_type` 0x06 stream carrying only a registration descriptor `'AC-4'`
//! (or an AC-4 descriptor without an `ac4_dsi`) is typed as an AC-4 track
//! whose `dac4` is built from the first sync frame's `ac4_toc()`
//! (ETSI TS 103 190-2 V1.3.1 §6.2.1, Annex E; ETSI TS 101 154 §6.6/§6.7).
//!
//! The real TS fixture `ts/ac4/gpac-ac4.ts` (GPAC, registration descriptor
//! only) is demuxed, its built DSI compared with GPAC's own `dac4` in the
//! matching MP4 (`ts/ac4/gpac-ac4.mp4`) and with the DSI built from the ES
//! fixture, its sample count and durations compared with the MP4's through
//! `Mp4Demux`, then TS → MP4 through the CLI and `ffprobe` read.

use broadcast_bitstream::ac4_dsi::Ac4DsiV1;
use broadcast_bitstream::ac4_syncframe::split_syncframes;
use broadcast_bitstream::ac4_toc::Ac4Toc;
use test_harness::collect::{CollectMode, media_from_mp4, media_from_ts};
use transmux::pipeline::CodecConfig;

/// The `dac4` box body of `gpac-ac4.mp4` (GPAC built it from the TOC).
const GPAC_DAC4: &str = "209a01600000001fffffffe0010ef9000009000011ca02000011c080";

fn dsi_from_es() -> Vec<u8> {
    let es = test_fixtures::read("ts/ac4/ac4-channel.ac4");
    let frames = split_syncframes(&es);
    let toc = Ac4Toc::parse(frames[0].raw_frame()).expect("first TOC");
    Ac4DsiV1::from_toc(&toc)
        .into_dsi()
        .to_bytes()
        .expect("serialize the DSI")
}

fn ac4_dsi(track: &test_harness::collect::CollectedTrack) -> Vec<u8> {
    match track.config() {
        CodecConfig::Ac4 { config, .. } => config.ac4_dsi.clone(),
        other => panic!("expected an AC-4 track, got {other:?}"),
    }
}

#[test]
fn gpac_ac4_ts_without_dsi_is_typed_ac4_with_the_dac4_built_from_the_toc() {
    let ts = test_fixtures::read("ts/ac4/gpac-ac4.ts");
    let from_ts = media_from_ts(&ts).expect("demux gpac-ac4.ts");
    assert_eq!(from_ts.tracks.len(), 1);
    let ds = &from_ts.tracks[0];
    let CodecConfig::Ac4 {
        config,
        sample_rate,
        ..
    } = ds.config()
    else {
        panic!("an AC-4 track, not opaque data");
    };
    let built = dsi_from_es();
    assert_eq!(config.ac4_dsi, built, "dac4 equals the TOC-built DSI");
    assert_eq!(ac4_dsi(ds), built);
    // The header and presentation fields (the first 25 bytes, including both
    // channel-group fields) match GPAC's `dac4`; the tail differs on the two
    // documented GPAC deviations (`broadcast-bitstream/tests/ac4_dsi_fixture.rs`):
    // `b_presentation_core_differs` and `de_indicator`.
    let gpac = test_fixtures::hex_bytes(GPAC_DAC4);
    assert_eq!(
        built[..20],
        gpac[..20],
        "the header and presentation fields match GPAC"
    );
    assert_eq!(*sample_rate, 44_100);

    let mp4 = test_fixtures::read("ts/ac4/gpac-ac4.mp4");
    let from_mp4 = media_from_mp4(&mp4, CollectMode::Seekable).expect("demux gpac-ac4.mp4");
    assert_eq!(from_mp4.tracks.len(), 1);
    assert_eq!(
        ds.samples.len(),
        from_mp4.tracks[0].samples.len(),
        "sample count equals the MP4's"
    );
    let ts_durations: Vec<Option<u32>> = ds
        .samples
        .iter()
        .map(|s| s.timing.and_then(|t| t.duration()))
        .collect();
    let mp4_durations: Vec<Option<u32>> = from_mp4.tracks[0]
        .samples
        .iter()
        .map(|s| s.timing.and_then(|t| t.duration()))
        .collect();
    assert_eq!(ts_durations, mp4_durations, "durations equal the MP4's");
    assert!(ts_durations.iter().all(|d| *d == Some(2048)));
    assert_eq!(ds.timescale().get(), from_mp4.tracks[0].timescale().get());
}

#[test]
fn ac4_descriptor_without_a_dsi_is_typed_ac4_from_the_toc() {
    // A stream_type 0x06 PMT entry with the AC-4 extension descriptor present
    // but carrying no `ac4_dsi` (ETSI EN 300 468 §D.7: `ac4_dsi` optional),
    // built as an opaque data track carrying the ES fixture's sync frames.
    // The demuxer types it AC-4 and builds the DSI from the first TOC.
    use broadcast_core::ids::TrackId;
    use broadcast_core::timescale::Timescale;
    use test_harness::collect::{Collected as Media, CollectedTrack as Track};
    use transmux::pipeline::{DataCarriage, DataIdentity, Sample, TrackSpec};

    let es = test_fixtures::read("ts/ac4/ac4-channel.ac4");
    let frames = split_syncframes(&es);
    // The AC-4 extension descriptor with the empty flags byte and no ac4_dsi.
    let descriptor = vec![0x7F, 0x02, 0x15, 0x00];
    let timescale = Timescale::try_new(90_000).unwrap();
    let spec = TrackSpec::new(
        TrackId::new(1),
        timescale,
        CodecConfig::Data {
            identity: DataIdentity::Ts {
                stream_type: 0x06,
                descriptors: descriptor,
                carriage: DataCarriage::Pes,
            },
        },
    );
    let samples: Vec<Sample> = frames
        .iter()
        .enumerate()
        .map(|(i, f)| {
            let dts = i64::from(2048) * i as i64;
            Sample::new(
                broadcast_bitstream::ac4_syncframe::build_syncframe(f.raw_frame()).unwrap(),
                Some(dts),
                Some(dts),
                Some(2048),
                i == 0,
            )
            .unwrap()
        })
        .collect();
    let media = Media::new(vec![Track::new(spec, samples)], timescale);
    let ts = crate::ts_mux_stage::mux(&media);
    let back = media_from_ts(&ts).expect("demux");
    assert_eq!(back.tracks.len(), 1);
    let CodecConfig::Ac4 { config, .. } = back.tracks[0].config() else {
        panic!("an AC-4 track from the AC-4 descriptor without a DSI");
    };
    assert_eq!(config.ac4_dsi, dsi_from_es());
}

#[cfg(feature = "cli")]
#[test]
fn cli_ts_to_cmaf_from_gpac_ac4_ts_carries_the_toc_built_dac4() {
    use test_harness::cli_run::{Output, run_bytes};
    use transmux::cli::{Opts, OutputFormat};

    let ts = test_fixtures::read("ts/ac4/gpac-ac4.ts");
    let opts = Opts {
        format: OutputFormat::Cmaf,
        segment_duration: 1,
        ..Opts::default()
    };
    let output = run_bytes(&ts, &opts).expect("TS → CMAF through the CLI");
    let Output::Bytes(mp4) = output else {
        panic!("CMAF output is a byte stream");
    };
    let media = media_from_mp4(&mp4, CollectMode::Seekable).expect("the CLI's CMAF demuxes");
    assert_eq!(media.tracks.len(), 1);
    let CodecConfig::Ac4 { config, .. } = media.tracks[0].config() else {
        panic!("an AC-4 track in the CLI's CMAF");
    };
    assert_eq!(config.ac4_dsi, dsi_from_es());
    ffprobe_reads_ac4_cmaf(&mp4);
}

#[cfg(feature = "cli")]
fn ffprobe_reads_ac4_cmaf(mp4: &[u8]) {
    use std::process::Command;
    use std::time::Duration;
    if !test_fixtures::process::require_tool("ffprobe", "-version", "REQUIRE_FFPROBE") {
        return;
    }
    let scratch = test_fixtures::process::scratch_dir("ac4-toc-dsi");
    let path = scratch.join("gpac-ac4.cmaf");
    std::fs::write(&path, mp4).expect("write the CMAF");
    let out = test_fixtures::process::output_bounded(
        Command::new(test_fixtures::process::tool("ffprobe"))
            .args(["-v", "error", "-show_streams", "-of", "json"])
            .arg(&path),
        Duration::from_secs(60),
    )
    .expect("ffprobe runs");
    assert!(
        out.status.success(),
        "ffprobe rejected the CMAF: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let json: serde_json::Value = serde_json::from_slice(&out.stdout).expect("ffprobe json");
    let streams = json["streams"].as_array().expect("streams");
    assert_eq!(streams[0]["codec_name"], "ac4");
}

#[test]
fn no_ac4_toc_falls_back_to_data_within_the_probe_budget() {
    // The descriptor-without-DSI stream whose payloads are not AC-4: no TOC
    // can be read, so the probe gives up at the caller's probe backlog budget
    // (the same bound every other config probe has) and falls back to the
    // opaque Data track — never abandoned, never held forever.
    use broadcast_core::ids::TrackId;
    use broadcast_core::stage::Stage;
    use broadcast_core::timescale::Timescale;
    use test_harness::collect::{Collected as Media, CollectedTrack as Track};
    use transmux::pipeline::{DataCarriage, DataIdentity, Sample, TrackSpec};
    use transmux::{DemuxEvent, StreamingTsDemux};

    let descriptor = vec![0x7F, 0x02, 0x15, 0x00];
    let timescale = Timescale::try_new(90_000).unwrap();
    let spec = TrackSpec::new(
        TrackId::new(1),
        timescale,
        CodecConfig::Data {
            identity: DataIdentity::Ts {
                stream_type: 0x06,
                descriptors: descriptor.clone(),
                carriage: DataCarriage::Pes,
            },
        },
    );
    let samples: Vec<Sample> = (0..8i64)
        .map(|i| {
            Sample::new(
                vec![1, 2, 3],
                Some(i * 3600),
                Some(i * 3600),
                Some(3600),
                true,
            )
            .unwrap()
        })
        .collect();
    let media = Media::new(vec![Track::new(spec, samples)], timescale);
    let ts = crate::ts_mux_stage::mux(&media);

    // A probe backlog budget of one byte: the first held access unit trips it.
    let limits = test_harness::collect::ts_limits().with_max_probe_backlog_bytes(1);
    let mut demux = StreamingTsDemux::new(limits);
    let mut added: Vec<transmux::TrackSpec> = Vec::new();
    for packet in ts.chunks(188) {
        demux.feed(packet).expect("feed");
        while let Some(event) = demux.poll_event() {
            if let DemuxEvent::TrackAdded(spec) = event {
                added.push(spec);
            }
        }
    }
    // Resolved during feed (before finish): the fallback is bounded.
    assert_eq!(added.len(), 1, "the stream is announced, not held forever");
    let CodecConfig::Data { identity } = &added[0].config else {
        panic!(
            "the fallback is the opaque Data track, got {:?}",
            added[0].config
        );
    };
    let DataIdentity::Ts {
        stream_type,
        descriptors,
        carriage,
    } = identity
    else {
        panic!("a TS identity, got {identity:?}");
    };
    assert_eq!(*stream_type, 0x06);
    assert_eq!(*descriptors, descriptor);
    assert_eq!(*carriage, DataCarriage::Pes);
    // No abandonment.
    while let Some(event) = demux.poll_event() {
        assert!(
            !matches!(event, DemuxEvent::TrackAbandoned { .. }),
            "no track is abandoned"
        );
    }
    let _ = Stage::finish(&mut demux);
}
