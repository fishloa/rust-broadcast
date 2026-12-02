//! `Mp4Demux` applies each track's edit list (ISO/IEC 14496-12:2026 §8.6.6,
//! `private/specs-verified/mpeg/isobmff/edit-and-sampletable.md`) to the
//! timeline it emits, so the inter-track start an MP4 states survives.
//!
//! `fixtures/mp4/progressive/av-prog.mp4` states (its `elst`) that the video
//! starts 23 ms after the audio.

use test_harness::cli_run::{Output, run_bytes};
use test_harness::collect::{self, CollectMode, Collected};
use transmux::cli::{Opts, OutputFormat};

const AV_PROG: &str = "mp4/progressive/av-prog.mp4";
const STATED_VIDEO_DELAY_SECS: f64 = 0.023;
const TOLERANCE_SECS: f64 = 1e-3;

fn fixture() -> Vec<u8> {
    let path = test_fixtures::root().join(AV_PROG);
    std::fs::read(&path).unwrap_or_else(|error| panic!("read {}: {error}", path.display()))
}

fn first_pts_secs(media: &Collected, handler_is_video: bool) -> f64 {
    let track = media
        .tracks
        .iter()
        .find(|track| matches!(track.spec.config.name(), "AVC") == handler_is_video)
        .expect("track");
    let timing = track.samples[0].timing.expect("timed");
    let ticks = timing.pts().or(timing.dts()).expect("time");
    ticks as f64 / f64::from(track.spec.timescale.get())
}

fn video_after_audio_secs(media: &Collected) -> f64 {
    first_pts_secs(media, true) - first_pts_secs(media, false)
}

fn demux(bytes: &[u8]) -> Collected {
    collect::media_from_mp4(bytes, CollectMode::Seekable).expect("demux")
}

#[test]
fn the_fixture_states_the_video_23_ms_after_the_audio() {
    let media = demux(&fixture());
    let stated = video_after_audio_secs(&media);
    assert!(
        (stated - STATED_VIDEO_DELAY_SECS).abs() < TOLERANCE_SECS,
        "video starts {stated} s after the audio, the file states {STATED_VIDEO_DELAY_SECS}"
    );
    assert!(media.damages.is_empty(), "{:?}", media.damages);
}

#[test]
fn a_round_trip_through_progressive_states_the_same_offset_once() {
    let out = run_bytes(
        &fixture(),
        &Opts {
            format: OutputFormat::Progressive,
            ..Opts::default()
        },
    )
    .expect("repackage");
    let Output::Bytes(bytes) = out else {
        panic!("progressive output is one file");
    };
    let back = video_after_audio_secs(&demux(&bytes));
    assert!(
        (back - STATED_VIDEO_DELAY_SECS).abs() < TOLERANCE_SECS,
        "after the round trip the video starts {back} s after the audio"
    );
}

fn elst_entries(bytes: &[u8]) -> Vec<usize> {
    bytes
        .windows(4)
        .enumerate()
        .filter(|(_, window)| *window == b"elst")
        .map(|(at, _)| at)
        .collect()
}

const ELST_VERSION_AND_FLAGS: usize = 4;
const ELST_ENTRY_COUNT: usize = 4;
const ELST_ENTRY_RATE_INTEGER_AT: usize = 8;
const ELST_V0_ENTRY: usize = 12;
const BOX_TYPE: usize = 4;

fn first_entry_at(bytes: &[u8], elst_type_at: usize) -> usize {
    assert_eq!(bytes[elst_type_at + BOX_TYPE], 0, "a version 0 elst");
    elst_type_at + BOX_TYPE + ELST_VERSION_AND_FLAGS + ELST_ENTRY_COUNT
}

fn entry_count(bytes: &[u8], elst_type_at: usize) -> usize {
    let at = elst_type_at + BOX_TYPE + ELST_VERSION_AND_FLAGS;
    u32::from_be_bytes([bytes[at], bytes[at + 1], bytes[at + 2], bytes[at + 3]]) as usize
}

#[test]
fn a_rate_other_than_one_is_reported_and_the_rest_still_applies() {
    let mut bytes = fixture();
    let types = elst_entries(&bytes);
    assert!(!types.is_empty());
    let mut patched = 0;
    for at in types {
        let count = entry_count(&bytes, at);
        let entry = first_entry_at(&bytes, at) + (count - 1) * ELST_V0_ENTRY;
        bytes[entry + ELST_ENTRY_RATE_INTEGER_AT] = 0;
        bytes[entry + ELST_ENTRY_RATE_INTEGER_AT + 1] = 2;
        patched += 1;
    }
    let media = demux(&bytes);
    let reported = media
        .damages
        .iter()
        .filter(|damage| damage.what() == "edit rate is not one")
        .count();
    assert_eq!(reported, patched, "{:?}", media.damages);
    assert!(
        media.tracks.iter().all(|track| !track.samples.is_empty()),
        "every sample is still delivered"
    );
}
