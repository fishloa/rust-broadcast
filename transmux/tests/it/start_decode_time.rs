//! `set_start_decode_time` is set once per track, before the track's first
//! sample: a later call is a typed error, never a silent rewind of a clock that
//! has already written segments (#4700 R5-9).

use core::time::Duration;

use broadcast_core::stage::{Instant, Stage};
use transmux::mux_stage::MuxInput;
use transmux::pipeline::Sample;
use transmux::{Error, LlHlsSegmenter, Segmenter, StreamingTsHlsSegmenter};

use crate::hub_fixtures::video_track;
use test_harness::values::timescale;

fn sample(dts: i64) -> Sample {
    Sample::new(vec![0u8; 4], Some(dts), Some(dts), Some(3000), true).expect("sample")
}

fn run_a_segment_then_flush(stage: &mut impl for<'a> Stage<In<'a> = MuxInput, Error = Error>) {
    let track = video_track().track_id;
    stage
        .feed(
            MuxInput::Sample {
                track,
                sample: sample(0),
            },
            Instant::ZERO,
        )
        .expect("feed");
    stage.feed(MuxInput::Flush, Instant::ZERO).expect("flush");
}

fn assert_started(error: Error) {
    match error {
        Error::TrackAlreadyStarted { track, .. } => assert_eq!(track, video_track().track_id),
        other => panic!("expected TrackAlreadyStarted, got {other:?}"),
    }
}

#[test]
fn a_started_track_refuses_a_new_start_decode_time_on_every_segmenter() {
    let spec = video_track();
    let track = spec.track_id;
    let limits = || test_harness::pending_limits();

    let mut hls = Segmenter::new(
        vec![spec.clone()],
        timescale(90_000),
        Duration::from_secs(2),
        limits(),
    )
    .expect("hls");
    hls.set_start_decode_time(track, 90_000)
        .expect("before the first sample");
    run_a_segment_then_flush(&mut hls);
    assert_started(hls.set_start_decode_time(track, 0).unwrap_err());

    let mut ts_hls = StreamingTsHlsSegmenter::new(
        vec![spec.clone()],
        core::time::Duration::from_secs(2),
        usize::MAX,
        limits(),
        test_harness::limits::ts_hls_timings(),
    )
    .expect("ts hls");
    ts_hls
        .set_start_decode_time(track, 90_000)
        .expect("before the first sample");
    run_a_segment_then_flush(&mut ts_hls);
    assert_started(ts_hls.set_start_decode_time(track, 0).unwrap_err());

    let mut ll_hls = LlHlsSegmenter::with_part_target(
        vec![spec],
        timescale(90_000),
        Duration::from_secs(2),
        Duration::from_millis(500),
        limits(),
    )
    .expect("ll hls");
    ll_hls
        .set_start_decode_time(track, 90_000)
        .expect("before the first sample");
    run_a_segment_then_flush(&mut ll_hls);
    assert_started(ll_hls.set_start_decode_time(track, 0).unwrap_err());
}
