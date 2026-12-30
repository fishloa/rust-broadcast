//! The file-playout memory bound (issue #4057): a TS file far larger than the
//! memory budget must play from disk through the tokio reader without holding
//! memory proportional to its length.
//!
//! The capture is generated incrementally at test time (a quarter-gigabyte
//! fixture cannot be committed); the process-wide peak allocator reports the
//! live-byte high-water mark of the whole run.

#![cfg(target_pointer_width = "64")]

use std::sync::Arc;

use media_plane::trunk::Trunk;
use multimux::source::file_reader::{FileReader, FileReaderConfig};

#[path = "support/trunk_drain.rs"]
pub mod trunk_drain;

#[global_allocator]
static A: test_alloc::ProcessPeak = test_alloc::ProcessPeak::new();

static TURN: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// The generated capture's size: big enough that a whole-file read would blow
/// the budget several times over.
const FILE_BYTES: u64 = 256 << 20;
/// Live bytes the reader may hold while playing it: the session's own hold
/// bound plus the trunk ring, never the file.
const BUDGET: usize = 64 << 20;
/// Timed samples the trunk retains: a few drains' worth, independent of the
/// file's length.
const RING: usize = 2048;

fn trunk() -> Arc<Trunk> {
    let nz = std::num::NonZeroUsize::new(RING).unwrap_or(std::num::NonZeroUsize::MIN);
    Trunk::new(
        test_harness::plane::trunk_config()
            .with_timed_capacity(nz)
            .with_sparse_capacity(std::num::NonZeroUsize::MIN)
            .with_segment_capacity(std::num::NonZeroUsize::MIN)
            .with_event_capacity(std::num::NonZeroUsize::MIN)
            .with_part_capacity(std::num::NonZeroUsize::MIN),
    )
}

#[tokio::test(flavor = "current_thread")]
async fn ts_file_playout_holds_less_than_the_budget() {
    let _turn = TURN.lock().await;
    let dir = test_fixtures::process::scratch_dir("multimux-file-memory");
    let path = dir.join("big.ts");
    let made = test_harness::big_media::write_big_ts(
        &path,
        &test_fixtures::path("ts/h264-aac.ts"),
        FILE_BYTES,
    );
    let expected: u64 = made.samples_per_track.iter().map(|(_, n)| *n).sum();

    let trunk = trunk();
    let mut cursor = trunk.subscribe_from_backlog();
    let config = FileReaderConfig::new(path, trunk.clone())
        .with_pace(false)
        .with_max_retries(0);
    A.reset();
    let baseline = A.live();
    let handle = tokio::spawn(FileReader::new(config).run());

    let drained = trunk_drain::drain(&mut cursor, || handle.is_finished(), |_, _| {}).await;
    handle
        .await
        .expect("the reader task must not panic")
        .expect("a TS file must stream cleanly");

    let held = A.peak().saturating_sub(baseline);
    eprintln!(
        "peak {held} bytes above baseline for a {FILE_BYTES}-byte TS capture, {} samples",
        drained.delivered()
    );
    let _ = std::fs::remove_dir_all(&dir);

    assert_eq!(
        drained.total(),
        expected,
        "every sample of the capture must reach the trunk ({} evicted before the cursor)",
        drained.missed()
    );
    assert!(
        held < BUDGET,
        "playing a {FILE_BYTES}-byte file held {held} live bytes, over the {BUDGET} budget"
    );
}

#[tokio::test(flavor = "current_thread")]
async fn a_known_size_matroska_segment_over_the_element_cap_plays_every_sample() {
    let _turn = TURN.lock().await;
    if std::env::var_os("RUST_BROADCAST_SOAK").is_none() {
        eprintln!("SKIPPED: set RUST_BROADCAST_SOAK=1 to play a 272 MiB Matroska file");
        return;
    }
    let dir = test_fixtures::process::scratch_dir("multimux-file-known-segment");
    let path = dir.join("big.mkv");
    let made = test_harness::big_media::write_big_mkv(
        &path,
        &test_fixtures::path("mkv/h264-aac.mkv"),
        (256 << 20) + (16 << 20),
    );
    test_harness::big_media::seal_mkv_segment_size(&path);
    let expected: u64 = made.samples_per_track.iter().map(|(_, n)| *n).sum();

    let trunk = trunk();
    let mut cursor = trunk.subscribe_from_backlog();
    let config = FileReaderConfig::new(path, trunk.clone())
        .with_pace(false)
        .with_max_retries(0);
    let handle = tokio::spawn(FileReader::new(config).run());
    let drained = trunk_drain::drain(&mut cursor, || handle.is_finished(), |_, _| {}).await;
    handle
        .await
        .expect("the reader task must not panic")
        .expect("a Matroska file must stream cleanly");
    let _ = std::fs::remove_dir_all(&dir);
    assert_eq!(drained.total(), expected);
}
