//! The discontinuity count each period's marker carries (archive format
//! version 2): a catch-up playlist's `EXT-X-DISCONTINUITY-SEQUENCE` is exact
//! however much of the archive a tail scan skips, and never decreases (#4711).

use std::time::Duration;

use broadcast_core::stage;
use bytes::Bytes;
use dvr_runtime::fs::FsArchive;
use dvr_runtime::writer::InitGeneration;
use dvr_runtime::{ArchiveContainer, ArchiveName, RetentionLimits};
use media_plane::ids::SegmentSeq;
use media_plane::trunk::Trunk;

use crate::support::{CACHE, config, periods, poll_fed, recorder_of, scratch, segment_at};

const FLAGGED: [u32; 3] = [3, 5, 9];
const SEGMENTS: u32 = 12;
const STEP_NS: u64 = 2_000_000_000;

fn trunk() -> std::sync::Arc<Trunk> {
    let capacity = std::num::NonZeroUsize::new(16).expect("nonzero");
    Trunk::new(
        test_harness::plane::trunk_config()
            .with_segment_capacity(capacity)
            .with_timed_capacity(capacity)
            .with_sparse_capacity(capacity)
            .with_event_capacity(capacity)
            .with_part_capacity(capacity),
    )
}

fn record(root: &std::path::Path, retention: RetentionLimits, first: u32, count: u32, base: u64) {
    let trunk = trunk();
    let writer = trunk.segment_writer().expect("writer");
    let config = config(ArchiveContainer::Fmp4, 2, retention)
        .with_period_duration(Some(Duration::from_secs(1)))
        .with_seq_offset(u64::from(first) - 1)
        .with_discontinuity_base(base);
    let mut recorder = recorder_of(root, "cam", config, &trunk);
    let inits = [InitGeneration::new(
        SegmentSeq::new(1),
        Bytes::from(vec![0x49u8; 64]),
    )];
    for i in 0..count {
        let seq = first + i;
        let at = u64::from(i) * STEP_NS;
        writer
            .publish_segment(segment_at(i + 1, 100, at, FLAGGED.contains(&seq)))
            .expect("publish");
        poll_fed(&mut recorder, stage::Instant::from_nanos(at), None, &inits).expect("poll");
    }
}

fn open(root: &std::path::Path) -> FsArchive {
    FsArchive::open(
        root,
        &ArchiveName::new("cam").expect("name"),
        ArchiveContainer::Fmp4,
        CACHE,
    )
}

fn flagged_below(whole: &[dvr_runtime::read::ArchivedSegment], seq: SegmentSeq) -> u64 {
    whole
        .iter()
        .filter(|s| s.discontinuous && s.seq < seq)
        .count() as u64
}

#[test]
fn discontinuities_in_periods_that_left_the_scan_are_still_counted_and_never_decrease() {
    let root = scratch("dsn-tail");
    record(&root, periods(1000), 1, SEGMENTS, 0);
    let archive = open(&root);
    let whole = archive.scan().expect("whole");
    assert_eq!(whole.leading_discontinuities, 0);
    assert!(whole.rebuilt_bases.is_empty());
    let mut previous = 0;
    for window_secs in [40u64, 20, 10, 6, 2] {
        let tail = archive
            .scan_tail(Some(Duration::from_secs(window_secs)))
            .expect("tail");
        let first = tail.segments.first().expect("a segment").seq;
        assert_eq!(
            tail.leading_discontinuities,
            flagged_below(
                &whole.segments,
                tail.segments
                    .first()
                    .map(|_| {
                        let first_period = tail.segments[0].period;
                        whole
                            .segments
                            .iter()
                            .find(|s| s.period == first_period)
                            .expect("in the whole scan")
                            .seq
                    })
                    .unwrap()
            ),
            "window {window_secs}s from seq {first:?}"
        );
        assert!(tail.leading_discontinuities >= previous, "monotonic");
        previous = tail.leading_discontinuities;
    }
    assert!(previous >= 2, "the smallest window skips flagged periods");
}

#[test]
fn the_count_survives_retention_pruning_and_a_recorder_restart() {
    let unpruned = scratch("dsn-unpruned");
    record(&unpruned, periods(1000), 1, SEGMENTS, 0);
    let all = open(&unpruned).scan().expect("all");
    let flagged_total = all.segments.iter().filter(|s| s.discontinuous).count() as u64;

    let root = scratch("dsn-pruned");
    record(&root, periods(4), 1, 8, 0);
    let first_run = open(&root);
    let scan = first_run.scan().expect("scan");
    let kept_first = scan.segments.first().expect("segments").seq;
    assert!(
        kept_first > SegmentSeq::new(1),
        "older periods were evicted"
    );
    assert_eq!(
        scan.leading_discontinuities,
        flagged_below(&all.segments, kept_first),
        "evicted periods' discontinuities stay counted"
    );
    let total_after_first_run = first_run.discontinuity_total().expect("total");

    record(&root, periods(4), 9, SEGMENTS - 8, total_after_first_run);
    let restarted = open(&root);
    let scan = restarted.scan().expect("scan after restart");
    let kept = scan.segments.first().expect("segments").seq;
    assert!(
        scan.leading_discontinuities >= flagged_below(&all.segments, kept),
        "never decreases across the restart"
    );
    let in_scan = scan.segments.iter().filter(|s| s.discontinuous).count() as u64;
    assert_eq!(
        restarted.discontinuity_total().expect("total"),
        scan.leading_discontinuities + in_scan
    );
    assert!(restarted.discontinuity_total().expect("total") >= flagged_total);
}

fn downgrade_to_version_one(root: &std::path::Path) {
    for entry in std::fs::read_dir(root.join("cam")).expect("dir") {
        let path = entry.expect("entry").path();
        if path.extension().is_some_and(|e| e == "m3u8") {
            let text = std::fs::read_to_string(&path).expect("read");
            let mut out = String::new();
            for line in text.split_inclusive('\n') {
                match line.strip_prefix("#EXT-X-RUSTBROADCAST-ARCHIVE:VERSION=2,") {
                    Some(rest) => {
                        let (head, _) = rest.split_once(",DISCONTINUITIES=").expect("a count");
                        out.push_str(&format!("#EXT-X-RUSTBROADCAST-ARCHIVE:VERSION=1,{head}\n"));
                    }
                    None => out.push_str(line),
                }
            }
            std::fs::write(&path, out).expect("write");
        }
    }
}

#[test]
fn a_version_one_archive_is_read_and_its_counts_rebuilt_once() {
    let root = scratch("dsn-legacy");
    record(&root, periods(1000), 1, SEGMENTS, 0);
    let current = open(&root);
    let want = current
        .scan_tail(Some(Duration::from_secs(6)))
        .expect("tail")
        .leading_discontinuities;
    let want_total = current.discontinuity_total().expect("total");
    assert!(want >= 2);

    downgrade_to_version_one(&root);
    let legacy = open(&root);
    let tail = legacy
        .scan_tail(Some(Duration::from_secs(6)))
        .expect("version 1 archives are readable");
    assert_eq!(
        tail.leading_discontinuities, want,
        "rebuilt from older periods"
    );
    assert_eq!(tail.rebuilt_bases.len(), 1, "reported once");
    assert_eq!(legacy.discontinuity_total().expect("total"), want_total);
}
