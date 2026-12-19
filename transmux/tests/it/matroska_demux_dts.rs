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
use std::time::Duration;
use test_fixtures::process::output_bounded;

use test_harness::cli_run::{Output, run_bytes};
use test_harness::collect::{CollectMode, Collected, media_from_matroska, media_from_ts};
use transmux::cli::{Opts, OutputFormat};

/// Hard deadline for one `ffprobe` oracle run.
const TOOL_DEADLINE: Duration = Duration::from_secs(60);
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
fn hevc_video_gets_a_decode_timeline_from_its_declared_reorder_depth() {
    assert_decode_timeline("mkv/hevc-aac.mkv", &[0, 80, 40, 240, 160, 120]);
}

fn observed_reorder_depth(pts_in_decode_order: &[i64]) -> usize {
    (0..pts_in_decode_order.len())
        .map(|k| {
            pts_in_decode_order[..k]
                .iter()
                .filter(|&&earlier| earlier > pts_in_decode_order[k])
                .count()
        })
        .max()
        .unwrap_or(0)
}

#[test]
fn the_hevc_sps_reorder_depth_is_what_the_stream_itself_shows() {
    let ts = media_from_ts(&test_fixtures::read("ts/hevc/main.ts")).expect("demux TS");
    let track = video(&ts);
    let pts: Vec<i64> = times(track).iter().map(|t| t.1).collect();
    let stream_depth = observed_reorder_depth(&pts);
    assert!(stream_depth > 0, "the fixture has B-frames");
    let transmux::CodecConfig::Hevc { config, .. } = &track.spec.config else {
        panic!("HEVC track");
    };
    let sps = config
        .config
        .arrays
        .iter()
        .find(|array| array.nal_unit_type == broadcast_bitstream::nal::HEVC_SPS_NUT)
        .and_then(|array| array.nalus.first())
        .expect("hvcC carries the SPS");
    let declared = broadcast_bitstream::sps::decode_hevc_reorder_depth(sps.get())
        .expect("SPS decodes")
        .depth();
    assert_eq!(usize::try_from(declared).expect("small"), stream_depth);
}

#[test]
fn matroska_hevc_decode_times_equal_the_transport_streams_own() {
    let ts = media_from_ts(&test_fixtures::read("ts/hevc/main.ts")).expect("demux TS");
    let mkv = media_from_matroska(
        &test_fixtures::read("mkv/hevc-aac.mkv"),
        CollectMode::Seekable,
    )
    .expect("demux MKV");
    let relative = |track: &test_harness::collect::CollectedTrack| {
        let timed = times(track);
        let (dts0, pts0) = (timed[0].0, timed[0].1);
        let scale = i64::from(track.spec.timescale.get());
        timed
            .iter()
            .map(|(dts, pts)| ((dts - dts0) * 1000 / scale, (pts - pts0) * 1000 / scale))
            .collect::<Vec<_>>()
    };
    let from_ts = relative(video(&ts));
    let from_mkv = relative(video(&mkv));
    let shared = from_mkv.len().min(from_ts.len());
    assert!(shared > REORDER_DEPTH);
    let pts_offset = |v: &[(i64, i64)]| v[0].1 - v[0].0;
    assert_eq!(
        from_mkv[..shared]
            .iter()
            .map(|(d, _)| *d)
            .collect::<Vec<_>>(),
        from_ts[..shared]
            .iter()
            .map(|(d, _)| *d)
            .collect::<Vec<_>>(),
        "decode times, offset {} vs {}",
        pts_offset(&from_mkv),
        pts_offset(&from_ts)
    );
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
    let output = output_bounded(
        Command::new(test_fixtures::process::tool("ffprobe"))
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
            .arg(path),
        TOOL_DEADLINE,
    )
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
    let dir = test_fixtures::process::scratch_dir("mkv-dts");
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
