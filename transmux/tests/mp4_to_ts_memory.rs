#![cfg(feature = "std")]
//! A generated progressive MP4 remuxed to MPEG-2 TS under a hard live-byte
//! cap far below the file's size (#4057): the demuxer reads one demanded range
//! at a time and the muxer holds one interleave window, so neither the input
//! nor the output is held. `ThreadCapped` aborts the allocation that would
//! cross the cap.
//!
//! The file is a sparse image (a real `moov`, a declared `mdat`), so its bytes
//! are never written to disk. `RUST_BROADCAST_SOAK=1` runs the multi-gigabyte
//! size; the default size is still several times the cap.

use std::fs::File;
use std::io::Error;

use broadcast_core::stage::{Instant, Stage};
use test_alloc::ThreadCapped;
use test_harness::big_media::{BigMp4Options, write_big_mp4};
use transmux::mp4_demux::{Mp4Demux, Mp4DemuxConfig, drive_read_seek};
use transmux::mux_stage::{MuxInput, MuxOutput};
use transmux::{DEFAULT_PSI_INTERVAL, DemuxEvent, TsMuxStage};

const BUDGET: usize = 32 << 20;

#[global_allocator]
static ALLOC: ThreadCapped<BUDGET> = ThreadCapped::new();

const SOAK_TARGET_BYTES: u64 = 4 << 30;
const SHORT_TARGET_BYTES: u64 = 256 << 20;
const SHORT_SAMPLES: u32 = 20_000;
const TS_PACKET_LEN: u64 = 188;

fn soak() -> bool {
    std::env::var_os("RUST_BROADCAST_SOAK").is_some()
}

#[test]
fn a_progressive_mp4_remuxed_to_ts_holds_one_window_not_the_file() {
    let path_scratch = test_fixtures::process::scratch_dir("transmux-mp4-to-ts");
    let path = path_scratch.join("file.mp4");
    let defaults = BigMp4Options::default();
    let written = write_big_mp4(
        &path,
        &BigMp4Options {
            target_bytes: if soak() {
                SOAK_TARGET_BYTES
            } else {
                SHORT_TARGET_BYTES
            },
            sample_count: if soak() {
                defaults.sample_count
            } else {
                SHORT_SAMPLES
            },
            ..defaults
        },
    );
    let mut file = File::open(&path).expect("open generated mp4");
    let config =
        Mp4DemuxConfig::new(test_harness::isobmff_limits()).with_total_len(Some(written.bytes));
    let mut demux = Mp4Demux::seekable(config);
    let mut mux = TsMuxStage::new(
        Some(DEFAULT_PSI_INTERVAL),
        u64::MAX,
        test_harness::limits::ts_max_pcr_fill(),
    );
    let mut samples = 0u64;
    let mut out_bytes = 0u64;

    ThreadCapped::<BUDGET>::reset_peak();
    let verdict = drive_read_seek::<_, Error>(&mut demux, &mut file, |_, event| {
        match event {
            DemuxEvent::TrackAdded(spec) | DemuxEvent::TrackUpdated(spec) => {
                mux.feed(MuxInput::Track(Box::new(spec)), Instant::ZERO)
                    .expect("announce track");
            }
            DemuxEvent::Sample {
                track_id, sample, ..
            } => {
                samples += 1;
                mux.feed(
                    MuxInput::Sample {
                        track: track_id,
                        sample,
                    },
                    Instant::ZERO,
                )
                .expect("mux sample");
            }
            _ => {}
        }
        while let Some(MuxOutput::Bytes(chunk)) = Stage::poll(&mut mux) {
            out_bytes += chunk.len() as u64;
        }
        Ok(())
    })
    .expect("reading the generated file");
    verdict.expect("demux");
    Stage::finish(&mut mux).expect("finish muxer");
    while let Some(MuxOutput::Bytes(chunk)) = Stage::poll(&mut mux) {
        out_bytes += chunk.len() as u64;
    }
    let peak = ThreadCapped::<BUDGET>::peak();
    let _ = std::fs::remove_file(&path);

    let expected: u64 = written.samples_per_track.iter().map(|(_, n)| n).sum();
    assert_eq!(samples, expected, "every sample reaches the muxer");
    assert!(
        out_bytes > 0 && out_bytes.is_multiple_of(TS_PACKET_LEN),
        "whole TS packets"
    );
    eprintln!(
        "mp4 to ts peak: {peak} bytes for a {} byte file",
        written.bytes
    );
}
