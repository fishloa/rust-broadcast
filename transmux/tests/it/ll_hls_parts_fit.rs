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

fn parts_of(
    fixture: &str,
    part_target: Duration,
) -> (
    LlHlsSegmenter,
    Vec<transmux::ll_hls::PartInfo>,
    Vec<transmux::ll_hls::SegmentInfo>,
) {
    let media =
        test_harness::collect::media_from_ts(&test_fixtures::read(fixture)).expect("demux fixture");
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
        segmenter
            .push(video.spec.track_id, sample.clone())
            .expect("push");
    }
    segmenter.flush().expect("flush");
    let parts = segmenter.take_ready_parts();
    let segments = segmenter.take_ready_segments();
    (segmenter, parts, segments)
}

/// `h264-aac-40s.ts` repeats a 122 ms picture every 3.04 s among 40 ms ones.
/// At a 120 ms target the 2 ms it lasts beyond a part cannot be made up by
/// 40 ms pictures before its segment ends, so one part there states its true
/// duration and is reported. At 200 ms the part with that picture states the
/// target and the next one the rest (#5377).
const IRREDUCIBLE: [(&str, u64); 1] = [("ts/h264-aac-40s.ts", 120)];

#[test]
fn parts_of_real_captures_last_85_to_100_percent_of_the_target() {
    for fixture in FIXTURES {
        for ms in PART_TARGETS_MS {
            if IRREDUCIBLE.contains(&(fixture, ms)) {
                continue;
            }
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

#[test]
fn a_part_outside_the_band_is_reported() {
    for (fixture, ms) in IRREDUCIBLE {
        let (segmenter, parts, segments) = parts_of(fixture, Duration::from_millis(ms));
        let target = segmenter.part_target();
        let outside: Vec<_> = parts
            .iter()
            .filter(|part| {
                let last = segments.iter().any(|segment| {
                    segment.segment_seq == part.segment_seq
                        && segment.part_count == part.part_index.value() + 1
                });
                part.duration > target
                    || (!part.independent
                        && !last
                        && part.duration.as_nanos() * 100 < target.as_nanos() * 85)
            })
            .collect();
        assert!(
            !outside.is_empty(),
            "{fixture} at {ms} ms: the picture is irreducible"
        );
        for part in outside {
            let finding = part
                .finding
                .as_ref()
                .expect("a part outside the band carries a finding");
            assert_eq!(finding.what(), transmux::ll_hls::PART_TARGET_UNFIT);
        }
    }
}

/// The fuzz target's case: five pictures of 40 ms whose presentation order
/// differs from decode order, among which no cut gives a part between 85% and
/// 100% of every target at a reorder-closed boundary.
#[test]
fn parts_of_a_reordering_run_add_up_to_the_segment_and_report_what_misses_the_band() {
    const TICKS: u32 = 3600;
    const DTS_PTS: [(i64, i64); 5] = [
        (18000, 32400),
        (21600, 25200),
        (25200, 28800),
        (28800, 43200),
        (32400, 36000),
    ];
    for ms in PART_TARGETS_MS {
        let spec = crate::hub_fixtures::video_track();
        let mut segmenter = LlHlsSegmenter::with_part_target(
            vec![spec.clone()],
            test_harness::values::timescale(1000),
            SEGMENT_TARGET,
            Duration::from_millis(ms),
            test_harness::pending_limits(),
        )
        .expect("segmenter");
        for (i, (dts, pts)) in DTS_PTS.into_iter().enumerate() {
            let mut sample =
                transmux::Sample::timed(vec![0u8; 16], dts, pts, core::num::NonZeroU32::new(TICKS));
            sample.flags.is_sync = i == 0;
            segmenter.push(spec.track_id, sample).expect("push");
        }
        segmenter.flush().expect("flush");
        let parts = segmenter.take_ready_parts();
        let segments = segmenter.take_ready_segments();
        let target = segmenter.part_target();
        let total: Duration = parts.iter().map(|part| part.duration).sum();
        assert_eq!(
            total,
            Duration::from_millis(200),
            "{ms} ms: no picture lost or doubled"
        );
        for segment in &segments {
            let sum: Duration = parts
                .iter()
                .filter(|part| part.segment_seq == segment.segment_seq)
                .map(|part| part.duration)
                .sum();
            assert_eq!(sum, segment.duration, "{ms} ms: parts add up to EXTINF");
        }
        for part in &parts {
            let last = segments.iter().any(|segment| {
                segment.segment_seq == part.segment_seq
                    && segment.part_count == part.part_index.value() + 1
            });
            let outside = part.duration > target
                || (!part.independent
                    && !last
                    && part.duration.as_nanos() * 100 < target.as_nanos() * 85);
            if outside {
                let finding = part
                    .finding
                    .as_ref()
                    .expect("a part outside the band is reported");
                assert_eq!(finding.what(), transmux::ll_hls::PART_TARGET_UNFIT);
            }
        }
    }
}
