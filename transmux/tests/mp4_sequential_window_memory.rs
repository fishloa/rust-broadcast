//! A forward-only `Mp4Demux` over a fast-start progressive MP4 batched samples
//! up to the reader's `max_need_bytes` (256 MiB) before it emitted any, holding
//! that much input (#4333). With the caller's read window it emits as it goes:
//! `test_alloc::ThreadCapped` aborts the run if this thread's live bytes pass
//! [`BUDGET`], and the test asserts the peak and how early the first sample
//! came out.
#![cfg(feature = "std")]

use std::fs::File;
use std::io::Read;
use std::num::NonZeroUsize;

use broadcast_core::stage::{Demand, Instant, Stage};
use test_alloc::ThreadCapped;
use test_harness::big_media::{BigMp4Options, write_big_mp4};
use transmux::mp4_demux::{Mp4Demux, Mp4DemuxConfig, Mp4Input};

/// The live-byte budget for one thread: half the generated file.
const BUDGET: usize = 32 << 20;

#[global_allocator]
static ALLOC: ThreadCapped<BUDGET> = ThreadCapped::new();

/// The generated file: twice the budget.
const FILE_BYTES: u64 = 64 << 20;

/// The caller's read window.
const WINDOW: usize = 1 << 20;

/// Bytes read from the file per feed.
const READ_CHUNK: usize = 64 << 10;

#[test]
fn a_forward_only_progressive_mp4_emits_within_the_read_window() {
    let path = std::path::Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("mp4-sequential-window-{}.mp4", std::process::id()));
    let options = BigMp4Options {
        target_bytes: FILE_BYTES,
        sample_count: 20_000,
        video_sample_bytes: 2_000,
        audio_sample_bytes: 1_000,
        ..BigMp4Options::default()
    };
    write_big_mp4(&path, &options);
    let mut file = File::open(&path).expect("open the generated MP4");
    let length = file.metadata().expect("metadata").len();
    let config = Mp4DemuxConfig::new(test_harness::isobmff_limits())
        .with_total_len(Some(length))
        .with_read_window(NonZeroUsize::new(WINDOW));
    let mut demux = Mp4Demux::sequential(config);
    let mut buffer = vec![0u8; READ_CHUNK];
    let mut fed = 0u64;
    let mut first_sample_at = None;
    let mut samples = 0u64;
    ThreadCapped::<BUDGET>::reset_peak();
    let base = ThreadCapped::<BUDGET>::live();
    loop {
        while let Some(event) = demux.poll() {
            if matches!(event, transmux::DemuxEvent::Sample { .. }) {
                samples += 1;
                first_sample_at.get_or_insert(fed);
            }
        }
        let hint = match demux.demand() {
            Demand::Saturated => break,
            Demand::Next { hint } => hint,
            _ => 0,
        };
        let want = hint.max(1).min(buffer.len());
        let read = file.read(&mut buffer[..want]).expect("read");
        if read == 0 {
            break;
        }
        fed += read as u64;
        demux
            .feed(Mp4Input::Next(&buffer[..read]), Instant::ZERO)
            .expect("feed");
    }
    demux.finish().expect("finish");
    while let Some(event) = demux.poll() {
        if matches!(event, transmux::DemuxEvent::Sample { .. }) {
            samples += 1;
        }
    }
    let peak = ThreadCapped::<BUDGET>::peak().saturating_sub(base);
    drop(file);
    let _ = std::fs::remove_file(&path);
    assert_eq!(samples, 2 * u64::from(options.sample_count));
    let first = first_sample_at.expect("samples were emitted");
    assert!(
        first < 4 * WINDOW as u64,
        "the first sample came out after {first} bytes"
    );
    assert!(peak < 8 * WINDOW, "peak {peak} bytes");
}
