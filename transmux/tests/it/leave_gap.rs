//! `leave_gap` of the live segmenters: a track that lost media goes on at its own time (issue #5260).

use std::time::Duration;

use broadcast_core::Profile;
use broadcast_core::ids::TrackId;
use broadcast_core::stage::{Instant, Stage};
use broadcast_core::timescale::Timescale;
use test_harness::collect::{CollectMode, Collected, media_from_mp4, media_from_ts};
use transmux::ll_hls::LlHlsSegmenter;
use transmux::mux_stage::{MuxInput, MuxOutput};
use transmux::segmenter::PendingLimits;
use transmux::ts_hls::StreamingTsHlsSegmenter;
use transmux::{Sample, TrackSpec, TsHlsTimings};

const VIDEO: TrackId = TrackId::new(1);
const AUDIO: TrackId = TrackId::new(2);
/// Ticks of either track per sample, and per second.
const STEP: u32 = 4_000;
const SCALE: u32 = 100_000;

fn spec(id: TrackId, scale: u32) -> TrackSpec {
    let media = media_from_ts(&test_fixtures::read("ts/h264-aac.ts")).expect("demux");
    let track = media
        .tracks
        .iter()
        .find(|t| t.spec.config.is_video() == (id == VIDEO));
    let mut spec = track.expect("the track").spec.clone();
    spec.track_id = id;
    spec.timescale = Timescale::try_new(scale).expect("non-zero");
    spec
}

fn sample(sync: bool) -> Sample {
    let nal = [0, 0, 0, 3, if sync { 0x65 } else { 0x41 }, 0xAA, 0xBB];
    Sample::from_raw(nal.to_vec(), None, None, Some(STEP))
        .map(|mut s| {
            s.flags.is_sync = sync;
            s
        })
        .expect("valid timing")
}

fn fmp4(specs: Vec<TrackSpec>) -> LlHlsSegmenter {
    LlHlsSegmenter::with_part_target(
        specs,
        transmux::VIDEO_CLOCK_TIMESCALE,
        Duration::from_secs(1),
        Duration::from_millis(200),
        PendingLimits::for_profile(Profile::Server),
    )
    .expect("segmenter")
}

/// When each sample of a track decodes, in samples.
fn times(media: &Collected, video: bool, scale: u32) -> Vec<f64> {
    let track = media
        .tracks
        .iter()
        .find(|t| t.spec.config.is_video() == video)
        .expect("the track");
    let step = f64::from(STEP) / f64::from(scale) * f64::from(track.spec.timescale.get());
    let at = |s: &Sample| s.timing.and_then(|t| t.dts()).expect("timed") as f64 / step;
    track.samples.iter().map(at).collect()
}

fn expect(before: usize, gap: usize, after: usize) -> Vec<f64> {
    (0..before)
        .chain(before + gap..before + gap + after)
        .map(|n| n as f64)
        .collect()
}

struct Cut {
    media: Collected,
    segments: Vec<Duration>,
    parts: Duration,
}

fn finish(mut seg: LlHlsSegmenter) -> Cut {
    seg.flush().expect("flush");
    let parts = seg.take_ready_parts().iter().map(|p| p.duration).sum();
    let segments = seg.take_ready_segments();
    let mut bytes = seg.init_segment().expect("init");
    for segment in &segments {
        bytes.extend_from_slice(&segment.bytes);
    }
    Cut {
        media: media_from_mp4(&bytes, CollectMode::Seekable).expect("demux"),
        segments: segments.iter().map(|s| s.duration).collect(),
        parts,
    }
}

fn ticks(samples: usize) -> u64 {
    u64::from(STEP) * u64::try_from(samples).expect("fits")
}

/// The gap comes at every place in a segment: before the first sample, in an open part, after a part
/// that took the last sample, and at a key frame that closes the segment.
#[test]
fn video_alone_goes_on_after_a_gap_and_the_playlist_counts_it() {
    const AFTER: usize = 40;
    for before in 0..60 {
        for gap in [1, 9, 200] {
            let mut seg = fmp4(vec![spec(VIDEO, SCALE)]);
            for n in 0..before {
                seg.push(VIDEO, sample(n % 25 == 0)).expect("push");
            }
            seg.leave_gap(VIDEO, ticks(gap)).expect("gap");
            for n in 0..AFTER {
                seg.push(VIDEO, sample(n % 25 == 0)).expect("push");
            }
            let cut = finish(seg);
            let case = format!("{before} samples, then a gap of {gap}");
            let out = times(&cut.media, true, SCALE);
            assert_eq!(out, expect(before, gap, AFTER), "{case}");
            let lasts =
                Duration::from_millis(40) * u32::try_from(before + gap + AFTER).expect("fits");
            let listed: Duration = cut.segments.iter().sum();
            assert_eq!(listed, lasts, "{case}: {:?}", cut.segments);
            let alone = Duration::from_millis(40) * u32::try_from(gap).expect("fits");
            let closed_at_gap = before > 0 && before + gap >= 25 && cut.parts + alone == lasts;
            assert!(
                cut.parts == lasts || closed_at_gap,
                "{case}: the parts last {:?}",
                cut.parts
            );
        }
    }
}

#[test]
fn a_gap_in_one_track_does_not_move_the_other() {
    for (lost, kept) in [(VIDEO, AUDIO), (AUDIO, VIDEO)] {
        for before in [3, 25, 31, 50] {
            let mut seg = fmp4(vec![spec(VIDEO, SCALE), spec(AUDIO, SCALE)]);
            let mut ts = ts(vec![spec(VIDEO, SCALE), spec(AUDIO, SCALE)]);
            let gap = 40;
            for n in 0..before + gap + 60 {
                for id in [VIDEO, AUDIO] {
                    if id == lost && (before..before + gap).contains(&n) {
                        continue;
                    }
                    if id == lost && n == before + gap {
                        seg.leave_gap(id, ticks(gap)).expect("gap");
                        ts.leave_gap(id, ticks(gap)).expect("gap");
                    }
                    let sync = id == AUDIO || (n % 25 == 0) || n == before + gap;
                    seg.push(id, sample(sync)).expect("push");
                    let track = id;
                    let sample = sample(sync);
                    ts.feed(MuxInput::Sample { track, sample }, Instant::ZERO)
                        .expect("feed");
                }
            }
            for (name, media) in [("fMP4", finish(seg).media), ("TS", finish_ts(ts))] {
                let case = format!("{name}: {lost} lost {gap} after {before}");
                let out = |id| {
                    let out = times(&media, id == VIDEO, SCALE);
                    let first = out[0];
                    out.iter()
                        .map(|at| (at - first).round())
                        .collect::<Vec<_>>()
                };
                assert_eq!(out(lost), expect(before, gap, 60), "{case}");
                assert_eq!(out(kept), expect(before + gap + 60, 0, 0), "{case}");
            }
        }
    }
}

fn ts(specs: Vec<TrackSpec>) -> StreamingTsHlsSegmenter {
    StreamingTsHlsSegmenter::new(
        specs,
        Duration::from_secs(1),
        8,
        PendingLimits::for_profile(Profile::Server),
        TsHlsTimings::for_profile(Profile::Server),
    )
    .expect("segmenter")
}

fn finish_ts(mut seg: StreamingTsHlsSegmenter) -> Collected {
    seg.finish().expect("finish");
    let mut bytes = Vec::new();
    while let Some(output) = seg.poll() {
        if let MuxOutput::Segment(segment) = output {
            bytes.extend_from_slice(&segment.bytes);
        }
    }
    media_from_ts(&bytes).expect("demux")
}

/// Smooth's 10 MHz clock: a sample duration cannot state seven minutes and more.
#[test]
fn a_gap_longer_than_a_sample_duration_can_state_is_kept() {
    const FAST: u32 = 10_000_000;
    let gap = u64::from(u32::MAX) * 3;
    let mut seg = fmp4(vec![spec(VIDEO, FAST)]);
    seg.push(VIDEO, sample(true)).expect("push");
    seg.leave_gap(VIDEO, gap).expect("gap");
    seg.push(VIDEO, sample(true)).expect("push");
    let cut = finish(seg);
    let track = &cut.media.tracks[0];
    let dts = |n: usize| {
        track.samples[n]
            .timing
            .and_then(|t| t.dts())
            .expect("timed")
    };
    let apart = u64::try_from(dts(1) - dts(0)).expect("forward");
    assert_eq!(apart, u64::from(STEP) + gap);
}

#[test]
fn a_track_that_was_not_announced_has_no_gap() {
    let unknown = TrackId::new(9);
    let mut seg = fmp4(vec![spec(VIDEO, SCALE)]);
    assert!(seg.leave_gap(unknown, 1).is_err());
    assert!(ts(vec![spec(VIDEO, SCALE)]).leave_gap(unknown, 1).is_err());
}
