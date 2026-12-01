//! `lifecycle`: what a recorder's life decides, as typed events.

use std::num::NonZeroUsize;
use std::sync::Arc;
use std::time::Duration;

use broadcast_core::stage::Instant;
use bytes::Bytes;
use dvr_runtime::fs::{FsError, FsRecorder, LockRetry, RecorderSlot};
use dvr_runtime::lifecycle::{FlushCause, LifecycleEvent, Verdict, prune_unrecorded};
use dvr_runtime::{ArchiveContainer, ArchiveName, RecorderFeed};
use media_plane::ids::SegmentSeq;
use media_plane::trunk::{SegmentEntry, Trunk};

use crate::support::{cleanup, config, periods, temp_dir};

const CAPACITY: usize = 4;

fn trunk() -> Arc<Trunk> {
    let n = NonZeroUsize::new(CAPACITY).expect("nonzero");
    Trunk::new(
        test_harness::plane::trunk_config()
            .with_segment_capacity(n)
            .with_timed_capacity(n)
            .with_sparse_capacity(n)
            .with_event_capacity(n)
            .with_part_capacity(n),
    )
}

fn at(secs: u64) -> Instant {
    Instant::from_nanos(secs * 1_000_000_000)
}

fn segment(seq: u32) -> SegmentEntry {
    SegmentEntry::new(
        Bytes::from(vec![u8::try_from(seq).expect("byte"); 188]),
        SegmentSeq::new(seq),
        Duration::from_secs(2),
        Instant::from_nanos(u64::from(seq) * 2_000_000_000),
        false,
    )
}

fn name(name: &str) -> ArchiveName {
    ArchiveName::new(name).expect("name")
}

fn slot(root: &std::path::Path, archive: &str, trunk: &Arc<Trunk>) -> RecorderSlot {
    RecorderSlot::new(
        root,
        name(archive),
        config(ArchiveContainer::Ts, 2, periods(10)),
        trunk,
        RecorderFeed::new(None, NonZeroUsize::MAX),
        LockRetry::new(Duration::from_secs(1), Duration::from_secs(3), 2),
    )
}

fn holder(root: &std::path::Path, archive: &str) -> FsRecorder {
    FsRecorder::new(
        root,
        name(archive),
        config(ArchiveContainer::Ts, 2, periods(10)),
        &trunk(),
    )
    .expect("the holder takes the lock")
}

fn names(events: &[LifecycleEvent]) -> Vec<&'static str> {
    events.iter().map(LifecycleEvent::name).collect()
}

/// A directory another recorder holds is a wait, not a fault: the slot is
/// kept, the event carries the lock and the time to the next attempt, and
/// the start once the lock is free is reported once.
#[test]
fn a_locked_directory_waits_and_a_later_start_is_reported_once() {
    let root = temp_dir("life-locked");
    let foreign = holder(&root, "held");
    let trunk = trunk();
    let mut slot = slot(&root, "held", &trunk);
    let report = slot.poll_guarded(at(0), None, || {});
    assert_eq!(report.verdict, Verdict::Continue);
    let [
        LifecycleEvent::ArchiveLocked {
            lock,
            retry_in: Some(retry_in),
        },
    ] = report.events.as_slice()
    else {
        panic!("{:?}", report.events);
    };
    assert!(lock.starts_with(root.join("held")));
    assert_eq!(*retry_in, Duration::from_secs(1));
    drop(foreign);
    let report = slot.poll_guarded(at(1), None, || {});
    assert_eq!(report.verdict, Verdict::Continue);
    assert_eq!(names(&report.events), ["started"]);
    let report = slot.poll_guarded(at(2), None, || {});
    assert!(report.events.is_empty(), "{:?}", report.events);
    cleanup(&root);
}

/// A panic in the poll, mid-period, fails closed: the verdict is a stop and
/// nothing after the panic runs.
#[test]
fn a_panic_mid_period_stops_the_slot() {
    let root = temp_dir("life-panic");
    let trunk = trunk();
    let writer = trunk.segment_writer().expect("writer");
    let mut slot = slot(&root, "boom", &trunk);
    writer.publish_segment(segment(1)).expect("publish");
    assert_eq!(
        slot.poll_guarded(at(0), None, || {}).verdict,
        Verdict::Continue
    );
    assert!(slot.is_started());
    writer.publish_segment(segment(2)).expect("publish");
    let report = slot.poll_guarded(at(1), None, || panic!("injected"));
    assert_eq!(report.verdict, Verdict::Stop);
    assert_eq!(names(&report.events), ["panicked"]);
    cleanup(&root);
}

/// A directory that cannot be created fails the slot for good.
#[test]
fn a_creation_failure_stops_the_slot() {
    let root = temp_dir("life-create");
    std::fs::write(root.join("blocked"), b"a file where the directory goes").expect("file");
    let trunk = trunk();
    let mut slot = slot(&root, "blocked", &trunk);
    let report = slot.poll_guarded(at(0), None, || {});
    assert_eq!(report.verdict, Verdict::Stop);
    assert_eq!(names(&report.events), ["creation-failed"]);
    assert!(slot.is_failed());
    cleanup(&root);
}

/// A write that fails once the recorder is started is retried, not fatal.
#[test]
fn a_failed_append_is_retried_by_the_next_poll() {
    let root = temp_dir("life-append");
    let trunk = trunk();
    let writer = trunk.segment_writer().expect("writer");
    let mut slot = slot(&root, "retry", &trunk);
    writer.publish_segment(segment(1)).expect("publish");
    slot.poll_guarded(at(0), None, || {});
    let path = root.join("retry").join("p0.ts");
    std::fs::remove_file(&path).expect("remove media");
    std::fs::create_dir(&path).expect("a directory where the media file was");
    writer.publish_segment(segment(2)).expect("publish");
    let report = slot.poll_guarded(at(1), None, || {});
    assert_eq!(report.verdict, Verdict::Continue);
    assert!(
        report.events.iter().any(|e| matches!(
            e,
            LifecycleEvent::PollFailed {
                error: FsError::Io { .. }
            }
        )),
        "{:?}",
        report.events
    );
    cleanup(&root);
}

/// A programme change on route A with its predecessor still flushing, while
/// route B's slot records another archive: the predecessor's lock passes to
/// the successor of the same archive and is released (pruned) for the other,
/// and each outcome is reported against its own archive.
#[test]
fn a_predecessor_still_flushing_hands_over_only_to_its_own_archive() {
    let root = temp_dir("life-handover");
    let trunk_a = trunk();
    let mut predecessor = slot(&root, "alpha", &trunk_a);
    predecessor.poll_guarded(at(0), None, || {});
    trunk_a
        .segment_writer()
        .expect("writer")
        .publish_segment(segment(1))
        .expect("publish");
    let finished = predecessor.finish_guarded(1, at(0), None);
    assert!(finished.events.is_empty(), "{:?}", finished.events);
    let handover = finished.handover.expect("handover");

    let mut other = slot(&root, "beta", &trunk());
    let handover = other.adopt(handover).expect_err("another archive");
    assert_eq!(handover.archive().as_str(), "alpha");

    let mut successor = slot(&root, "alpha", &trunk());
    let event = successor.adopt(*handover).expect("same archive");
    let LifecycleEvent::HandedOver { archive } = event else {
        panic!("{event:?}");
    };
    assert_eq!(archive.as_str(), "alpha");
    assert!(matches!(
        FsRecorder::new(
            &root,
            name("alpha"),
            config(ArchiveContainer::Ts, 2, periods(10)),
            &trunk()
        ),
        Err(FsError::Locked { .. })
    ));

    let finished = successor.finish_guarded(1, at(1), None);
    let event = finished.handover.expect("handover").retire_event();
    let LifecycleEvent::Retired { archive, evicted } = event else {
        panic!("{event:?}");
    };
    assert_eq!((archive.as_str(), evicted), ("alpha", 0));
    drop(holder(&root, "alpha"));
    cleanup(&root);
}

/// A final flush that archives nothing reports the segments lost and why,
/// against the archive it was flushing.
#[test]
fn an_incomplete_final_flush_reports_its_archive_and_loss() {
    let root = temp_dir("life-lost");
    let _foreign = holder(&root, "lost");
    let trunk = trunk();
    let writer = trunk.segment_writer().expect("writer");
    let slot = slot(&root, "lost", &trunk);
    for seq in 1..=3 {
        writer.publish_segment(segment(seq)).expect("publish");
    }
    let report = slot.finish_guarded(1, at(0), None);
    assert!(report.handover.is_some());
    let [
        LifecycleEvent::FlushIncomplete {
            archive,
            lost,
            error: Some(FsError::Locked { .. }),
            cause: FlushCause::Finish,
        },
    ] = report.events.as_slice()
    else {
        panic!("{:?}", report.events);
    };
    assert_eq!((archive.as_str(), *lost), ("lost", 3));
    cleanup(&root);
}

/// An archive a recorder holds is left to that recorder; a free one is
/// pruned and reported.
#[test]
fn pruning_an_unrecorded_archive_skips_a_held_one() {
    let root = temp_dir("life-prune");
    let held = holder(&root, "kept");
    let archive_config = config(ArchiveContainer::Ts, 2, periods(10));
    assert!(prune_unrecorded(&root, &name("kept"), archive_config.clone()).is_none());
    drop(held);
    let event = prune_unrecorded(&root, &name("kept"), archive_config).expect("event");
    assert!(matches!(event, LifecycleEvent::Retired { evicted: 0, .. }));
    cleanup(&root);
}
