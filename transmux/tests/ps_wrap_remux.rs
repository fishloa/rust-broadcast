//! The 33-bit PTS/DTS wrap on the Program Stream path, in normal CI time.
//!
//! The soak test `ps_remux_memory` remuxes four gigabytes to cross 2^33. This
//! one generates short files from the committed `h264-ac3.ps` fixture (whose
//! H.264 video has B-frames, so every video PES states a PTS ahead of its DTS)
//! placed just below the wrap, demuxes them with `StreamingPsDemux` and muxes
//! to TS. Each sample must keep the composition offset and the decode spacing
//! the same file states when it starts at zero, where no stamp is near the
//! wrap.

#![cfg(feature = "std")]

use broadcast_common::Stage;
use broadcast_common::clock33::WRAP_33BIT;
use broadcast_common::stage::Timestamp;
use test_harness::big_media::{ps_pass_span_90k, write_ps_from};
use transmux::mux_stage::{MuxInput, MuxOutput};
use transmux::{DEFAULT_PSI_INTERVAL, DemuxEvent, StreamingPsDemux, TsMuxStage};

const FIXTURE: &str = "ps/h264-ac3.ps";

/// Enough repeated fixture for a dozen passes.
const TARGET_BYTES: u64 = 1 << 20;

/// The fixture's first video PES: PTS 52 200, DTS 45 000 (90 kHz).
const FIRST_VIDEO_PTS: u64 = 52_200;
const FIRST_VIDEO_DTS: u64 = 45_000;

/// The H.264 track, timed on the 90 kHz clock itself.
const VIDEO_TRACK: u32 = 1;

/// The AC-3 track is rescaled from 90 kHz to its sample rate with a floor, so
/// moving the whole file along the clock may move one of its decode times by
/// a tick.
const RESCALE_SLACK: i64 = 1;

/// `(track, dts, pts)` of every sample, in demux order.
type Timeline = Vec<(u32, i64, i64)>;

fn remux(start_90k: u64, tag: &str) -> Timeline {
    let dir = std::env::temp_dir().join(format!("transmux-ps-wrap-{}-{tag}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("create scratch dir");
    let path = dir.join("wrap.ps");
    let made = write_ps_from(
        &path,
        &test_fixtures::path(FIXTURE),
        TARGET_BYTES,
        start_90k,
    );
    assert!(made.bytes >= TARGET_BYTES);
    let data = std::fs::read(&path).expect("read generated PS");
    let _ = std::fs::remove_dir_all(&dir);

    let mut demux = StreamingPsDemux::new(test_harness::collect::ps_limits());
    demux
        .feed(&data, Timestamp::ZERO)
        .expect("feed the generated PS");
    demux.finish().expect("finish the demuxer");
    let mut mux = TsMuxStage::new(Some(DEFAULT_PSI_INTERVAL), u64::MAX);
    let mut timeline = Timeline::new();
    while let Some(event) = demux.poll() {
        match event {
            DemuxEvent::TrackAdded(spec) | DemuxEvent::TrackUpdated(spec) => {
                mux.feed(MuxInput::Track(Box::new(spec)), Timestamp::ZERO)
                    .expect("announce track");
            }
            DemuxEvent::Sample {
                track_id, sample, ..
            } => {
                let timing = sample.timing.expect("a demuxed sample is timed");
                let (Some(dts), Some(pts)) = (timing.dts(), timing.pts()) else {
                    panic!("track {} sample without dts/pts", track_id.value());
                };
                timeline.push((track_id.value(), dts, pts));
                mux.feed(
                    MuxInput::Sample {
                        track: track_id,
                        sample,
                    },
                    Timestamp::ZERO,
                )
                .unwrap_or_else(|error| {
                    panic!(
                        "start {start_90k}: mux sample {} (track {}, dts {dts}, pts {pts}): {error:?}",
                        timeline.len(),
                        track_id.value()
                    )
                });
            }
            _ => {}
        }
        while let Some(output) = Stage::poll(&mut mux) {
            if let MuxOutput::Bytes(chunk) = output {
                assert_eq!(chunk.len() % 188, 0, "whole TS packets");
            }
        }
    }
    Stage::finish(&mut mux).expect("finish the muxer");
    timeline
}

/// Every sample of the shifted run states the composition offset and the
/// decode spacing (from its track's first sample) of the unshifted run, and
/// the shifted run's video decode times cross 2^33.
fn assert_same_timeline(start_90k: u64, tag: &str) {
    let reference = remux(0, "reference");
    let shifted = remux(start_90k, tag);
    assert_eq!(shifted.len(), reference.len(), "same sample count");
    assert!(
        reference.iter().any(|&(_, dts, pts)| pts != dts),
        "the fixture states composition offsets"
    );
    let wrap = i64::try_from(WRAP_33BIT).expect("2^33 fits i64");
    let mut first: std::collections::BTreeMap<u32, (i64, i64)> = Default::default();
    let mut crossed = false;
    for (index, (&(track, dts, pts), &(ref_track, ref_dts, ref_pts))) in
        shifted.iter().zip(&reference).enumerate()
    {
        assert_eq!(track, ref_track, "sample {index}: track order");
        assert_eq!(
            pts - dts,
            ref_pts - ref_dts,
            "start {start_90k}: track {track} sample {index} (dts {dts}, pts {pts}): composition offset"
        );
        let &mut (base, ref_base) = first.entry(track).or_insert((dts, ref_dts));
        let slack = if track == VIDEO_TRACK {
            0
        } else {
            RESCALE_SLACK
        };
        assert!(
            ((dts - base) - (ref_dts - ref_base)).abs() <= slack,
            "start {start_90k}: track {track} sample {index}: decode spacing {} vs {}",
            dts - base,
            ref_dts - ref_base
        );
        crossed |= track == VIDEO_TRACK && dts >= wrap;
    }
    assert!(crossed, "start {start_90k}: the video crosses 2^33");
}

/// The first video access unit straddles the wrap: its DTS is 3 600 ticks
/// below 2^33 and its PTS 3 600 ticks past it.
#[test]
fn a_first_access_unit_straddling_the_wrap_keeps_its_composition_offset() {
    let half_offset = (FIRST_VIDEO_PTS - FIRST_VIDEO_DTS) / 2;
    assert_same_timeline(WRAP_33BIT - FIRST_VIDEO_DTS - half_offset, "straddle");
}

/// The wrap falls inside the stream, one pass after the start.
#[test]
fn a_wrap_inside_the_stream_keeps_every_composition_offset() {
    let span = ps_pass_span_90k(&test_fixtures::read(FIXTURE));
    assert_same_timeline(WRAP_33BIT - span - FIRST_VIDEO_DTS, "inside");
}
