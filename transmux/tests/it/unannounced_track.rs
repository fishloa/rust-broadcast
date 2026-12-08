//! A sample for a track the stage was never told about is one typed error that
//! names the track, from every stage family (#4700 R5-2).

use core::time::Duration;

use broadcast_core::ids::TrackId;
use broadcast_core::stage::{Instant, Stage};
use transmux::FragmentCut;
use transmux::mux_stage::MuxInput;
use transmux::pipeline::Sample;
use transmux::rebase::RebaseStage;
use transmux::{
    CmafMuxStage, Error, FlvMuxStage, LlHlsSegmenter, LlSegmenter, MkvMuxStage, RtpPacketiserStage,
    Segmenter, SmoothOrigin, SmoothSegmenter, StreamingTsHlsSegmenter,
};

use crate::hub_fixtures::video_track;
use test_harness::values::timescale;

const STRANGER: TrackId = TrackId::new(4242);

fn stranger_sample() -> Sample {
    Sample::new(vec![0u8; 4], Some(0), Some(0), Some(3000), true).expect("sample")
}

fn assert_names_the_stranger(error: Error, stage: &str) {
    match error {
        Error::UnannouncedTrack { track, .. } => assert_eq!(track, STRANGER, "{stage}"),
        other => panic!("{stage}: expected UnannouncedTrack, got {other:?}"),
    }
}

fn feed_stranger(stage: &mut impl for<'a> Stage<In<'a> = MuxInput, Error = Error>, name: &str) {
    let error = stage
        .feed(
            MuxInput::Sample {
                track: STRANGER,
                sample: stranger_sample(),
            },
            Instant::ZERO,
        )
        .expect_err(name);
    assert_names_the_stranger(error, name);
}

#[test]
fn the_segmenters_name_the_unannounced_track() {
    let spec = video_track();
    let target = Duration::from_secs(2);
    let limits = || test_harness::pending_limits();

    let mut segmenter =
        Segmenter::new(vec![spec.clone()], timescale(90_000), target, limits()).expect("hls");
    assert_names_the_stranger(
        segmenter.set_start_decode_time(STRANGER, 0).unwrap_err(),
        "Segmenter::set_start_decode_time",
    );
    feed_stranger(&mut segmenter, "Segmenter");

    let mut ts_hls = StreamingTsHlsSegmenter::new(
        vec![spec.clone()],
        core::time::Duration::from_secs(2),
        usize::MAX,
        limits(),
        test_harness::limits::ts_hls_timings(),
    )
    .expect("ts hls");
    feed_stranger(&mut ts_hls, "StreamingTsHlsSegmenter");
    assert_names_the_stranger(
        ts_hls.set_start_decode_time(STRANGER, 0).unwrap_err(),
        "StreamingTsHlsSegmenter::set_start_decode_time",
    );

    let mut ll_hls = LlHlsSegmenter::with_part_target(
        vec![spec.clone()],
        timescale(90_000),
        target,
        Duration::from_millis(500),
        limits(),
    )
    .expect("ll hls");
    assert_names_the_stranger(
        ll_hls.push(STRANGER, stranger_sample()).unwrap_err(),
        "LlHlsSegmenter::push",
    );
    assert_names_the_stranger(
        ll_hls.set_start_decode_time(STRANGER, 0).unwrap_err(),
        "LlHlsSegmenter::set_start_decode_time",
    );

    let mut ll_dash = LlSegmenter::new(
        vec![spec.clone()],
        timescale(90_000),
        target,
        1,
        transmux::segment_log::LogCapacity::Unbounded,
        limits(),
    )
    .expect("ll dash");
    assert_names_the_stranger(
        ll_dash.push(STRANGER, stranger_sample()).unwrap_err(),
        "LlSegmenter::push",
    );

    let mut smooth = SmoothSegmenter::new(vec![spec], SmoothOrigin::default(), target, limits())
        .expect("smooth");
    feed_stranger(&mut smooth, "SmoothSegmenter");
}

#[test]
fn the_mux_stages_name_the_unannounced_track() {
    let spec = video_track();
    let mut mkv = MkvMuxStage::new(Duration::from_millis(1_000));
    mkv.feed(MuxInput::Track(Box::new(spec.clone())), Instant::ZERO)
        .expect("announce");
    feed_stranger(&mut mkv, "MkvMuxStage");

    let mut cmaf = CmafMuxStage::new(
        timescale(1000),
        FragmentCut::AnchorKeyframe {
            track: spec.track_id,
            target: Duration::from_millis(250),
        },
        1,
        test_harness::isobmff_limits(),
    );
    cmaf.feed(MuxInput::Track(Box::new(spec.clone())), Instant::ZERO)
        .expect("announce");
    feed_stranger(&mut cmaf, "CmafMuxStage");

    let mut flv = FlvMuxStage::new();
    flv.feed(MuxInput::Track(Box::new(spec.clone())), Instant::ZERO)
        .expect("announce");
    let error = flv
        .feed(
            MuxInput::Sample {
                track: STRANGER,
                sample: stranger_sample(),
            },
            Instant::ZERO,
        )
        .expect_err("FlvMuxStage");
    match error {
        transmux::FlvError::Codec(inner) => assert_names_the_stranger(inner, "FlvMuxStage"),
        other => panic!("FlvMuxStage: expected the unannounced-track error, got {other:?}"),
    }

    let mut rtp = RtpPacketiserStage::new(1400);
    rtp.feed(MuxInput::Track(Box::new(spec)), Instant::ZERO)
        .expect("announce");
    feed_stranger(&mut rtp, "RtpPacketiserStage");
}

#[test]
fn the_transforms_name_the_unannounced_track() {
    let mut rebase = RebaseStage::start_window(Duration::from_secs(2), 1_048_576);
    feed_stranger(&mut rebase, "RebaseStage");
}
