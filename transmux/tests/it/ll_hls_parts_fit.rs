//! Every Partial Segment of a real capture lasts between 85% and 100% of the
//! Part Target Duration unless it is independent or the last of its segment
//! (RFC 8216bis section 4.4.4.9; `private/specs-verified/hls/ietf/rfc8216bis-low-latency.md`),
//! whatever the stream's reorder groups look like.

use core::time::Duration;
use transmux::ll_hls::LlHlsSegmenter;

const SEGMENT_TARGET: Duration = Duration::from_secs(2);

const FIXTURES: [&str; 6] = [
    "ts/h264-aac-40s.ts",
    "ts/france2.ts",
    "ts/gulli-opengop.ts",
    "ts/hevc/main.ts",
    "ts/h264/interlaced.ts",
    "ts/h264-aac.ts",
];

const PART_TARGETS_MS: [u64; 4] = [500, 334, 200, 120];

fn parts_of(fixture: &str, part_target: Duration) -> (LlHlsSegmenter, Vec<transmux::ll_hls::PartInfo>, Vec<transmux::ll_hls::SegmentInfo>) {
    let media = test_harness::collect::media_from_ts(&test_fixtures::read(fixture))
        .expect("demux fixture");
    let video = media
        .tracks
        .iter()
        .find(|track| track.spec.config.is_video())
        .expect("a video track");
    let mut segmenter = LlHlsSegmenter::with_part_target(
        vec![video.spec.clone()],
        media.movie_timescale,
        SEGMENT_TARGET,
        part_target,
        test_harness::pending_limits(),
    )
    .expect("segmenter");
    for sample in &video.samples {
        segmenter.push(video.spec.track_id, sample.clone()).expect("push");
    }
    segmenter.flush().expect("flush");
    let parts = segmenter.take_ready_parts();
    let segments = segmenter.take_ready_segments();
    (segmenter, parts, segments)
}

#[test]
fn parts_of_real_captures_last_85_to_100_percent_of_the_target() {
    for fixture in FIXTURES {
        for ms in PART_TARGETS_MS {
            let (segmenter, parts, segments) = parts_of(fixture, Duration::from_millis(ms));
            assert!(!parts.is_empty(), "{fixture} at {ms} ms: parts were cut");
            test_harness::ll_hls::assert_parts_fit(
                &format!("{fixture} at {ms} ms"),
                &parts,
                &segments,
                segmenter.part_target(),
            );
        }
    }
}
