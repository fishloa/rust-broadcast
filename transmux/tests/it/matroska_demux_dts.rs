//! `MatroskaDemux` gives B-frame video a decode timeline (#4570): Matroska
//! states a Block's presentation time only and stores the Blocks in decoding
//! order, so `dts` is derived from the reorder depth (`dts_derive`), strictly
//! increasing in storage order, at or below `pts`, and never moves `pts`.
//!
//! Fixtures: `fixtures/mkv/h264-aac.mkv` and `fixtures/mkv/hevc-aac.mkv`,
//! both with reorder depth 2 (ffprobe `has_b_frames=2`). Oracle: ffprobe's
//! packet `pts`/`dts` of the same files (`-show_packets -select_streams v`),
//! which is `dts = N/A, N/A, 23, 63, 103 ...` for the first.

#![cfg(feature = "cli")]

use std::path::PathBuf;
use std::process::Command;

use test_harness::cli_run::{Output, run_bytes};
use test_harness::collect::{CollectMode, Collected, media_from_matroska, media_from_ts};
use transmux::cli::{Opts, OutputFormat};

const REORDER_DEPTH: usize = 2;
const FRAME_MS: i64 = 40;

fn video(media: &Collected) -> &test_harness::collect::CollectedTrack {
    media
        .tracks
        .iter()
        .find(|track| track.spec.config.is_video())
        .expect("a video track")
}

fn times(track: &test_harness::collect::CollectedTrack) -> Vec<(i64, i64)> {
    track
        .samples
        .iter()
        .map(|sample| {
            let timing = sample.timing.expect("timed");
            (timing.dts().expect("dts"), timing.pts().expect("pts"))
        })
        .collect()
}

fn assert_decode_timeline(fixture: &str, first_pts: &[i64]) {
    let bytes = test_fixtures::read(fixture);
    let media = media_from_matroska(&bytes, CollectMode::Seekable).expect("demux");
    let track = video(&media);
    let timed = times(track);
    assert_eq!(
        timed
            .iter()
            .take(first_pts.len())
            .map(|t| t.1)
            .collect::<Vec<_>>(),
        first_pts,
        "{fixture}: pts is the Block timestamp, in storage order"
    );
    for window in timed.windows(2) {
        assert!(
            window[0].0 < window[1].0,
            "{fixture}: dts strictly increases"
        );
    }
    assert!(
        timed.iter().all(|(dts, pts)| dts <= pts),
        "{fixture}: dts <= pts"
    );
    let mut sorted: Vec<i64> = timed.iter().map(|t| t.1).collect();
    sorted.sort_unstable();
    for (k, (dts, _)) in timed.iter().enumerate().skip(REORDER_DEPTH) {
        assert_eq!(
            *dts,
            sorted[k - REORDER_DEPTH],
            "{fixture}: dts({k}) is the (k-2)th smallest pts"
        );
    }
    let first = sorted[0];
    for (k, (dts, _)) in timed.iter().enumerate().take(REORDER_DEPTH) {
        let behind = i64::try_from(REORDER_DEPTH - k).expect("small") * FRAME_MS;
        assert_eq!(
            *dts,
            first - behind,
            "{fixture}: dts({k}) steps back one frame period each"
        );
    }
    for sample in &track.samples {
        assert_eq!(
            sample.timing.and_then(|t| t.duration()),
            Some(u32::try_from(FRAME_MS).expect("small")),
            "{fixture}: the duration is the step to the next decode time"
        );
    }
}

#[test]
fn h264_video_gets_a_decode_timeline_from_its_declared_reorder_depth() {
    assert_decode_timeline("mkv/h264-aac.mkv", &[23, 183, 103, 63, 143, 343]);
}

#[test]
fn hevc_video_gets_a_decode_timeline_from_the_observed_reorder_depth() {
    assert_decode_timeline("mkv/hevc-aac.mkv", &[0, 80, 40, 240, 160, 120]);
}

#[test]
fn the_decode_timeline_does_not_depend_on_how_the_input_is_fed() {
    let bytes = test_fixtures::read("mkv/h264-aac.mkv");
    let whole = media_from_matroska(&bytes, CollectMode::Seekable).expect("seekable");
    for chunk in [1usize, 7, 4096] {
        let piecewise =
            media_from_matroska(&bytes, CollectMode::Sequential { chunk }).expect("sequential");
        assert_eq!(
            times(video(&whole)),
            times(video(&piecewise)),
            "chunk {chunk}"
        );
    }
}

fn pts_in_storage_order(media: &Collected) -> Vec<f64> {
    let track = video(media);
    let scale = f64::from(track.spec.timescale.get());
    let base = track
        .samples
        .iter()
        .filter_map(|s| s.timing.and_then(|t| t.pts()))
        .min()
        .expect("samples");
    track
        .samples
        .iter()
        .map(|s| (s.timing.and_then(|t| t.pts()).expect("pts") - base) as f64 / scale)
        .collect()
}

#[test]
fn every_output_keeps_the_presentation_times_and_a_monotonic_decode_time() {
    let input = test_fixtures::read("mkv/h264-aac.mkv");
    let source = media_from_matroska(&input, CollectMode::Seekable).expect("demux");
    let want = pts_in_storage_order(&source);
    for format in [
        OutputFormat::Cmaf,
        OutputFormat::Progressive,
        OutputFormat::Ts,
    ] {
        let opts = Opts {
            format,
            segment_duration: 1,
            ..Opts::default()
        };
        let Output::Bytes(bytes) = run_bytes(&input, &opts).expect("run") else {
            panic!("{format} writes one file");
        };
        let back = if format == OutputFormat::Ts {
            media_from_ts(&bytes).expect("read back TS")
        } else {
            test_harness::collect::media_from_mp4(&bytes, CollectMode::Seekable)
                .expect("read back MP4")
        };
        let got = pts_in_storage_order(&back);
        assert_eq!(got.len(), want.len(), "{format}: sample count");
        for (n, (a, b)) in want.iter().zip(&got).enumerate() {
            assert!((a - b).abs() < 0.002, "{format}: sample {n} pts {a} vs {b}");
        }
        let dts: Vec<i64> = times(video(&back)).iter().map(|t| t.0).collect();
        assert!(
            dts.windows(2).all(|w| w[0] < w[1]),
            "{format}: dts increases in decode order"
        );
    }
}

fn ffprobe_video_dts(path: &PathBuf) -> Vec<(Option<f64>, Option<f64>)> {
    let output = Command::new("ffprobe")
        .args([
            "-v",
            "error",
            "-select_streams",
            "v",
            "-show_entries",
            "packet=pts_time,dts_time",
            "-of",
            "json",
        ])
        .arg(path)
        .output()
        .expect("spawn ffprobe");
    assert!(
        output.status.success(),
        "ffprobe: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let json: serde_json::Value = serde_json::from_slice(&output.stdout).expect("json");
    json["packets"]
        .as_array()
        .expect("packets")
        .iter()
        .map(|p| {
            let read = |key: &str| p[key].as_str().and_then(|t| t.parse::<f64>().ok());
            (read("dts_time"), read("pts_time"))
        })
        .collect()
}

#[test]
fn ffprobe_reads_a_monotonic_decode_time_from_every_output() {
    if !test_fixtures::process::tool_available("ffprobe", "-version") {
        assert!(
            std::env::var("REQUIRE_FFPROBE").as_deref() != Ok("1"),
            "REQUIRE_FFPROBE=1 but ffprobe is missing"
        );
        eprintln!("SKIP: ffprobe is not installed");
        return;
    }
    let input = test_fixtures::read("mkv/h264-aac.mkv");
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../target/mkv-dts-tmp");
    std::fs::create_dir_all(&dir).expect("scratch");
    for (format, name) in [
        (OutputFormat::Cmaf, "out.cmaf.mp4"),
        (OutputFormat::Progressive, "out.mp4"),
        (OutputFormat::Ts, "out.ts"),
        (OutputFormat::Flv, "out.flv"),
    ] {
        let opts = Opts {
            format,
            segment_duration: 1,
            ..Opts::default()
        };
        let Output::Bytes(bytes) = run_bytes(&input, &opts).expect("run") else {
            panic!("{format} writes one file");
        };
        let path = dir.join(name);
        std::fs::write(&path, bytes).expect("write");
        let packets = ffprobe_video_dts(&path);
        let dts: Vec<f64> = packets.iter().filter_map(|p| p.0).collect();
        assert!(!dts.is_empty(), "{format}: ffprobe reads decode times");
        assert!(
            dts.windows(2).all(|w| w[0] < w[1]),
            "{format}: ffprobe dts increases: {dts:?}"
        );
        assert!(
            packets.iter().all(|(dts, pts)| match (dts, pts) {
                (Some(dts), Some(pts)) => dts <= pts,
                _ => true,
            }),
            "{format}: ffprobe dts <= pts"
        );
    }
}
