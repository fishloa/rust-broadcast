//! The tracks of one programme share one timeline (#4569): the first sample of
//! each track keeps its offset from the earliest track, in every segmented
//! output, and a track's chunk starts at the decode time of its first sample,
//! not at the segment boundary.
//!
//! Fixture: `fixtures/ts/h264-aac.ts`. Its video starts at DTS 1.400 s and its
//! audio at 1.4568 s (ffprobe `-show_packets`), so the audio starts 56.8 ms
//! after the earliest track.

#![cfg(feature = "cli")]

use test_harness::cli_run::{Output, run_bytes};
use test_harness::collect::{CollectMode, Collected, media_from_mp4, media_from_ts};
use transmux::cli::{Opts, OutputFormat};

const AUDIO_OFFSET_SECS: f64 = (64_243.0 / 44_100.0) - (126_000.0 / 90_000.0);
const TOLERANCE_SECS: f64 = 0.001;

fn first_dts_secs(media: &Collected, video: bool) -> f64 {
    let track = media
        .tracks
        .iter()
        .find(|track| track.spec.config.is_video() == video)
        .expect("the track");
    let dts = track
        .samples
        .first()
        .and_then(|sample| sample.timing)
        .and_then(|timing| timing.dts())
        .expect("a timed first sample");
    dts as f64 / f64::from(track.spec.timescale.get())
}

fn manifest(format: OutputFormat, low_latency: bool) -> (String, Vec<(String, Vec<u8>)>) {
    let opts = Opts {
        format,
        segment_duration: 1,
        low_latency,
        ..Opts::default()
    };
    match run_bytes(&test_fixtures::read("ts/h264-aac.ts"), &opts).expect("run") {
        Output::Manifest { text, segments } => (text, segments),
        _ => panic!("{format} writes a manifest"),
    }
}

fn file<'a>(segments: &'a [(String, Vec<u8>)], name: &str) -> &'a [u8] {
    segments
        .iter()
        .find(|(candidate, _)| candidate == name)
        .unwrap_or_else(|| panic!("the output wrote no {name}"))
        .1
        .as_slice()
}

fn assert_offset(media: &Collected, what: &str) {
    let video = first_dts_secs(media, true);
    let audio = first_dts_secs(media, false);
    assert!(
        video.abs() < TOLERANCE_SECS,
        "{what}: the earliest track starts at zero, got {video}"
    );
    assert!(
        (audio - video - AUDIO_OFFSET_SECS).abs() < TOLERANCE_SECS,
        "{what}: audio starts {} s after video, the input's is {AUDIO_OFFSET_SECS} s",
        audio - video
    );
}

#[test]
fn cmaf_hls_segments_start_each_track_at_its_offset_from_the_earliest() {
    let (_, segments) = manifest(OutputFormat::Hls, false);
    let mut joined = file(&segments, "init.mp4").to_vec();
    joined.extend_from_slice(file(&segments, "seg0.m4s"));
    let media = media_from_mp4(&joined, CollectMode::Seekable).expect("read back");
    assert_offset(&media, "hls");
}

#[test]
fn ll_hls_segments_start_each_track_at_its_offset_from_the_earliest() {
    let (_, segments) = manifest(OutputFormat::LlHls, false);
    let first = segments
        .iter()
        .filter_map(|(name, _)| {
            let number: u32 = name
                .strip_prefix("seg")?
                .strip_suffix(".m4s")?
                .parse()
                .ok()?;
            Some((number, name))
        })
        .min()
        .expect("a whole segment")
        .1;
    let mut joined = file(&segments, "init.mp4").to_vec();
    joined.extend_from_slice(file(&segments, first));
    let media = media_from_mp4(&joined, CollectMode::Seekable).expect("read back");
    assert_offset(&media, "ll-hls");
}

#[test]
fn ts_hls_segments_start_each_track_at_its_offset_from_the_earliest() {
    let (_, segments) = manifest(OutputFormat::TsHls, false);
    let media = media_from_ts(file(&segments, "seg0.ts")).expect("read back");
    let video = first_dts_secs(&media, true);
    let audio = first_dts_secs(&media, false);
    assert!(
        (audio - video - AUDIO_OFFSET_SECS).abs() < TOLERANCE_SECS,
        "ts-hls: audio starts {} s after video, the input's is {AUDIO_OFFSET_SECS} s",
        audio - video
    );
}

#[test]
fn dash_chunks_start_at_their_first_sample_and_continue_without_a_snap() {
    let (_, segments) = manifest(OutputFormat::Dash, false);
    let read = |id: u32, chunk: u32| {
        let mut joined = file(&segments, &format!("init-stream{id}.m4s")).to_vec();
        joined.extend_from_slice(file(&segments, &format!("chunk-stream{id}-{chunk}.m4s")));
        media_from_mp4(&joined, CollectMode::Seekable).expect("read back")
    };
    let video = first_dts_secs(&read(1, 1), true);
    let audio_first = read(2, 1);
    let audio = first_dts_secs(&audio_first, false);
    assert!(
        video.abs() < TOLERANCE_SECS,
        "the earliest track starts at zero"
    );
    assert!(
        (audio - AUDIO_OFFSET_SECS).abs() < TOLERANCE_SECS,
        "the audio chunk opens at its first sample ({audio} s), {AUDIO_OFFSET_SECS} s after the earliest track"
    );
    let track = &audio_first.tracks[0];
    let scale = f64::from(track.spec.timescale.get());
    let first = track.samples[0]
        .timing
        .and_then(|timing| timing.dts())
        .expect("dts");
    let span: u64 = track
        .samples
        .iter()
        .map(|sample| {
            u64::from(
                sample
                    .timing
                    .and_then(|timing| timing.duration())
                    .expect("duration"),
            )
        })
        .sum();
    let second = read(2, 2).tracks[0].samples[0]
        .timing
        .and_then(|timing| timing.dts())
        .expect("dts");
    assert_eq!(
        second as f64 / scale,
        (first as f64 + span as f64) / scale,
        "chunk 2 starts where chunk 1's samples end, not at the segment boundary"
    );
}
