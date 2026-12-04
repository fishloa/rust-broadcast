//! `RecorderSlot`: the recorder's lock, backoff, handover and final flush.

use std::num::NonZeroUsize;
use std::sync::Arc;
use std::time::Duration;

use broadcast_core::stage::Instant;
use bytes::Bytes;
use dvr_runtime::fs::{FsArchive, FsError, FsRecorder, LockRetry, RecorderSlot};
use dvr_runtime::{ArchiveContainer, ArchiveName, RecorderFeed, WriterEvent};
use media_plane::ids::SegmentSeq;
use media_plane::trunk::{ArchiveOverrun, SegmentEntry, Trunk};

use crate::support::{config, periods, scratch};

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

fn retry() -> LockRetry {
    LockRetry::new(Duration::from_secs(1), Duration::from_secs(3), 2)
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

fn slot(root: &std::path::Path, name: &str, trunk: &Arc<Trunk>, stall: bool) -> RecorderSlot {
    let mut config = config(ArchiveContainer::Ts, 2, periods(10));
    if stall {
        config = config.with_overrun(ArchiveOverrun::StallIngest);
    }
    RecorderSlot::new(
        root,
        ArchiveName::new(name).expect("name"),
        config,
        trunk,
        RecorderFeed::new(None, NonZeroUsize::MAX),
        retry(),
    )
}

fn archived(root: &std::path::Path, name: &str) -> Vec<u32> {
    let archive = FsArchive::open(
        root,
        &ArchiveName::new(name).expect("name"),
        ArchiveContainer::Ts,
        crate::support::CACHE,
    );
    archive
        .scan()
        .expect("scan")
        .segments
        .iter()
        .map(|s| s.seq.value())
        .collect()
}

fn holder(root: &std::path::Path, name: &str) -> FsRecorder {
    FsRecorder::new(
        root,
        ArchiveName::new(name).expect("name"),
        config(ArchiveContainer::Ts, 2, periods(10)),
        &trunk(),
    )
    .expect("the holder takes the lock")
}

/// A slot whose archive another recorder holds pins nothing: under the stall
/// policy live publication goes on past the ring's capacity. Once the lock is
/// free, what the ring still holds is archived and what it evicted is one
/// counted gap. Before, the waiting recorder's cursor was pinned and
/// publication stalled.
#[test]
fn a_locked_slot_never_stalls_publication_and_records_what_the_ring_kept() {
    let root = scratch("slot-locked");
    let foreign = holder(&root, "held");
    let trunk = trunk();
    let writer = trunk.segment_writer().expect("writer");
    let mut slot = slot(&root, "held", &trunk, true);
    assert!(matches!(
        slot.poll(at(0), None),
        Err(FsError::Locked { .. })
    ));
    assert_eq!(slot.retry_at(), Some(at(1)));
    let published = u32::try_from(CAPACITY * 2).expect("count");
    for seq in 1..=published {
        writer
            .try_publish_segment(segment(seq))
            .expect("publication is never held by a waiting recorder");
    }
    drop(foreign);
    slot.poll(at(1), None).expect("start");
    assert!(slot.is_started());
    let kept: Vec<u32> =
        (published - u32::try_from(CAPACITY).expect("cap") + 1..=published).collect();
    assert_eq!(archived(&root, "held"), kept);
    let mut gaps = 0;
    while let Some(event) = slot.poll_event() {
        if let WriterEvent::Gap { skipped } = event {
            gaps += skipped;
        }
    }
    assert_eq!(gaps, u64::try_from(CAPACITY).expect("cap"));
}

/// The lock backoff starts at `first`, grows by `growth` and stops at `max`;
/// a poll before the attempt is due makes none.
#[test]
fn the_lock_backoff_grows_to_its_cap() {
    let root = scratch("slot-backoff");
    let _foreign = holder(&root, "back");
    let trunk = trunk();
    let mut slot = slot(&root, "back", &trunk, false);
    assert!(slot.needs_poll(at(0), None));
    assert!(slot.poll(at(0), None).is_err());
    assert!(!slot.needs_poll(at(0), None));
    slot.poll(at(0), None).expect("not due");
    assert_eq!(slot.retry_at(), Some(at(1)));
    assert!(slot.poll(at(1), None).is_err());
    assert_eq!(slot.retry_at(), Some(at(3)));
    assert!(slot.poll(at(3), None).is_err());
    assert_eq!(slot.retry_at(), Some(at(6)));
    assert!(slot.poll(at(6), None).is_err());
    assert_eq!(slot.retry_at(), Some(at(9)));
}

/// `finish` closes the open period and hands the directory lock to the next
/// run of the same archive without releasing it: a third recorder is refused
/// before, during and after the handover, and the new run records into a new
/// period.
#[test]
fn finish_hands_the_lock_to_the_next_run_without_releasing_it() {
    let root = scratch("slot-handover");
    let refused = || {
        matches!(
            FsRecorder::new(
                &root,
                ArchiveName::new("succ").expect("name"),
                config(ArchiveContainer::Ts, 2, periods(10)),
                &trunk(),
            ),
            Err(FsError::Locked { .. })
        )
    };
    let first_trunk = trunk();
    let mut first = slot(&root, "succ", &first_trunk, false);
    first.poll(at(0), None).expect("start");
    first_trunk
        .segment_writer()
        .expect("writer")
        .publish_segment(segment(1))
        .expect("publish");
    assert!(refused());
    let handover = first.finish(1, at(0), None);
    assert!(handover.is_clean(), "{handover:?}");
    let p0 = std::fs::read_to_string(root.join("succ").join("p0.m3u8")).expect("p0");
    assert!(p0.ends_with("#EXT-X-ENDLIST\n"), "{p0}");
    assert!(refused(), "the lock was never released");

    let second_trunk = trunk();
    let mut second = slot(&root, "succ", &second_trunk, false);
    second.take_over(handover).expect("same archive");
    assert!(refused(), "the lock was never released");
    second_trunk
        .segment_writer()
        .expect("writer")
        .publish_segment(segment(2))
        .expect("publish");
    second.poll(at(0), None).expect("start");
    assert!(second.is_started());
    assert!(root.join("succ").join("p1.m3u8").exists());
    assert_eq!(archived(&root, "succ"), [1, 2]);
    assert!(refused());
    drop(second);
    assert!(!refused(), "dropping the slot releases the lock");
}

/// A handover of another archive is refused, and its lock released.
#[test]
fn a_handover_of_another_archive_is_refused() {
    let root = scratch("slot-mismatch");
    let trunk = trunk();
    let mut first = slot(&root, "one", &trunk, false);
    first.poll(at(0), None).expect("start");
    let handover = first.finish(1, at(0), None);
    let mut other = slot(&root, "two", &trunk, false);
    let refused = other.take_over(handover).expect_err("another archive");
    assert_eq!(refused.from.as_str(), "one");
    assert_eq!(refused.to.as_str(), "two");
    drop(holder(&root, "one"));
}

/// A slot finished while another recorder still holds its archive archives
/// nothing and reports every segment it saw as lost, never silently.
#[test]
fn a_slot_that_never_starts_reports_every_segment_lost() {
    let root = scratch("slot-never");
    let _foreign = holder(&root, "never");
    let trunk = trunk();
    let writer = trunk.segment_writer().expect("writer");
    let slot = slot(&root, "never", &trunk, false);
    for seq in 1..=3 {
        writer.publish_segment(segment(seq)).expect("publish");
    }
    let handover = slot.finish(2, at(0), None);
    assert_eq!(handover.lost(), 3);
    assert!(matches!(handover.error(), Some(FsError::Locked { .. })));
    assert!(!handover.is_clean());
}

/// A slot that fails to start reports the error and everything its backlog
/// held, even after a later finish attempt sees the failed state. Before,
/// `finish` cleared the error and reported `lost = 0`.
#[test]
fn a_slot_failing_to_start_reports_its_error_and_backlog() {
    let root = scratch("slot-failed-start");
    std::fs::write(root.join("blocked"), b"not a directory").expect("blocker");
    let trunk = trunk();
    let writer = trunk.segment_writer().expect("writer");
    let slot = slot(&root, "blocked", &trunk, false);
    for seq in 1..=3 {
        writer.publish_segment(segment(seq)).expect("publish");
    }
    let handover = slot.finish(2, at(0), None);
    assert!(!handover.is_clean());
    assert!(matches!(handover.error(), Some(FsError::Io { .. })));
    assert_eq!(handover.lost(), 3);
}

/// A slot failed by an earlier poll stays failed through `finish`.
#[test]
fn a_slot_failed_by_a_poll_is_not_clean_at_finish() {
    let root = scratch("slot-failed-poll");
    std::fs::write(root.join("broken"), b"not a directory").expect("blocker");
    let trunk = trunk();
    let writer = trunk.segment_writer().expect("writer");
    let mut slot = slot(&root, "broken", &trunk, false);
    writer.publish_segment(segment(1)).expect("publish");
    let error = slot.poll(at(0), None).expect_err("failed start");
    let FsError::Shared(shared) = error else {
        panic!("the immediate caller gets the shared failure: {error:?}");
    };
    let FsError::Io { source, .. } = shared.as_ref() else {
        panic!("the shared failure keeps its original kind: {shared:?}");
    };
    assert!(source.raw_os_error().is_some(), "the OS error is kept");
    assert!(slot.is_failed());
    writer
        .publish_segment(segment(2))
        .expect("publish after failure");
    let handover = slot.finish(1, at(0), None);
    assert!(!handover.is_clean());
    assert!(matches!(handover.error(), Some(FsError::Io { .. })));
    assert_eq!(
        handover.lost(),
        2,
        "segments published after failure are lost too"
    );
}

fn playlists(root: &std::path::Path, name: &str) -> Vec<String> {
    let mut found: Vec<String> = std::fs::read_dir(root.join(name))
        .expect("archive")
        .filter_map(|e| e.ok()?.file_name().into_string().ok())
        .filter(|n| n.ends_with(".m3u8"))
        .collect();
    found.sort();
    found
}

/// An archive no recorder writes any more is brought within its retention
/// limits, oldest periods first, and an archive a recorder holds is left to
/// that recorder's own retention.
#[test]
fn an_archive_without_a_recorder_is_pruned_to_its_limits() {
    let root = scratch("orphan-retention");
    crate::support::write_archive(&root, "orphan", ArchiveContainer::Ts, 1, 5);
    assert_eq!(playlists(&root, "orphan").len(), 5);
    let name = ArchiveName::new("orphan").expect("name");
    let limits = config(ArchiveContainer::Ts, 2, periods(2));
    let holder = holder(&root, "orphan");
    assert!(matches!(
        dvr_runtime::fs::enforce_retention(&root, &name, limits.clone()),
        Err(FsError::Locked { .. })
    ));
    drop(holder);
    let evicted = dvr_runtime::fs::enforce_retention(&root, &name, limits).expect("prune");
    assert_eq!(evicted.len(), 3, "{evicted:?}");
    assert_eq!(playlists(&root, "orphan"), ["p3.m3u8", "p4.m3u8"]);
    let missing = ArchiveName::new("missing").expect("name");
    let none = dvr_runtime::fs::enforce_retention(
        &root,
        &missing,
        config(ArchiveContainer::Ts, 2, periods(2)),
    )
    .expect("a missing archive has nothing to prune");
    assert!(none.is_empty());
    assert!(!root.join("missing").exists(), "pruning creates no archive");
}

/// Retiring a finished slot prunes its archive with the lock it already
/// holds: the period the finish closed counts against the limits.
#[test]
fn retiring_a_finished_slot_prunes_its_archive() {
    let root = scratch("retire");
    let trunk = trunk();
    let writer = trunk.segment_writer().expect("writer");
    let mut slot = RecorderSlot::new(
        &root,
        ArchiveName::new("ret").expect("name"),
        config(ArchiveContainer::Ts, 2, periods(1))
            .with_period_duration(Some(Duration::from_secs(1))),
        &trunk,
        RecorderFeed::new(None, NonZeroUsize::MAX),
        retry(),
    );
    for seq in 1..=3u32 {
        writer.publish_segment(segment(seq)).expect("publish");
        slot.poll(at(u64::from(seq) * 2), None).expect("record");
    }
    assert_eq!(
        playlists(&root, "ret").len(),
        2,
        "one closed plus the open one"
    );
    let handover = slot.finish(1, at(6), None);
    assert!(handover.is_clean(), "{handover:?}");
    let evicted = handover.retire().expect("retire");
    assert_eq!(evicted.len(), 1, "{evicted:?}");
    assert_eq!(playlists(&root, "ret"), ["p2.m3u8"]);
    let p2 = std::fs::read_to_string(root.join("ret").join("p2.m3u8")).expect("p2");
    assert!(p2.ends_with("#EXT-X-ENDLIST\n"), "{p2}");
    drop(holder(&root, "ret"));
}

fn truncate_media(root: &std::path::Path, name: &str) {
    let path = root.join(name).join("p0.ts");
    let file = std::fs::OpenOptions::new()
        .write(true)
        .open(&path)
        .expect("open media");
    let len = file.metadata().expect("meta").len();
    file.set_len(len / 2).expect("truncate");
}

/// A media file that no longer has the length the writer expects makes the
/// final flush's append retry, not succeed: with one attempt the segments
/// still waiting are counted lost and the period is not closed as complete.
/// Before, `finish` reported a clean flush with the ENDLIST written and the
/// retried segment and the whole cursor dropped uncounted.
#[test]
fn a_final_flush_that_cannot_append_reports_the_segments_it_dropped() {
    let root = scratch("slot-truncated");
    let trunk = trunk();
    let writer = trunk.segment_writer().expect("writer");
    let mut slot = slot(&root, "trunc", &trunk, false);
    writer.publish_segment(segment(1)).expect("publish");
    slot.poll(at(0), None).expect("start and archive");
    truncate_media(&root, "trunc");
    for seq in 2..=4 {
        writer.publish_segment(segment(seq)).expect("publish");
    }
    let handover = slot.finish(1, at(1), None);
    assert!(!handover.is_clean(), "{handover:?}");
    assert_eq!(handover.lost(), 3, "{handover:?}");
    let p0 = std::fs::read_to_string(root.join("trunc").join("p0.m3u8")).expect("p0");
    assert!(!p0.ends_with("#EXT-X-ENDLIST\n"), "{p0}");
}

const TF1: u16 = 0x0601;
const TF1_EVENT: &str = "X-DVB-EVENT-ID=30807";

fn tf1_capture() -> Vec<u8> {
    std::fs::read(test_fixtures::path("ts/tnt-5w-12732v-isi6-10s.ts"))
        .expect("read genuine DVB-T capture")
}

fn programme_slot(
    root: &std::path::Path,
    name: &str,
    container: ArchiveContainer,
    trunk: &Arc<Trunk>,
    feed: &RecorderFeed,
) -> RecorderSlot {
    RecorderSlot::new(
        root,
        ArchiveName::new(name).expect("name"),
        config(container, 2, periods(10)).with_programme_service(crate::support::programme(TF1)),
        trunk,
        feed.clone(),
        retry(),
    )
}

fn wall(secs: u64) -> Option<jiff::Timestamp> {
    Some(crate::support::ts_at(secs))
}

/// A programme the host's ingest detected before the recorder existed is
/// recorded as the first segment's `EXT-X-DATERANGE`, once.
#[test]
fn a_programme_detected_before_the_recorder_starts_is_recorded() {
    let root = scratch("slot-programme");
    let trunk = trunk();
    let feed = RecorderFeed::new(Some(crate::support::programme(TF1)), NonZeroUsize::MAX);
    feed.feed_ts(&tf1_capture());
    let mut slot = programme_slot(&root, "prog", ArchiveContainer::Ts, &trunk, &feed);
    trunk
        .segment_writer()
        .expect("writer")
        .publish_segment(segment(1))
        .expect("publish");
    slot.poll(at(0), wall(10)).expect("record");
    let playlist = std::fs::read_to_string(root.join("prog").join("p0.m3u8")).expect("playlist");
    assert_eq!(
        playlist.matches("#EXT-X-DATERANGE").count(),
        1,
        "{playlist}"
    );
    assert!(playlist.contains(TF1_EVENT), "{playlist}");
}

/// After an archive move the new archive is given the programme the old
/// recorder already took from the feed. Before, only a later EIT transition
/// reached it.
#[test]
fn a_moved_archive_starts_with_the_current_programme() {
    let root = scratch("slot-move-programme");
    let trunk = trunk();
    let writer = trunk.segment_writer().expect("writer");
    let feed = RecorderFeed::new(Some(crate::support::programme(TF1)), NonZeroUsize::MAX);
    let mut slot = programme_slot(&root, "old", ArchiveContainer::Ts, &trunk, &feed);
    slot.poll(at(0), wall(0)).expect("start");
    feed.feed_ts(&tf1_capture());
    writer.publish_segment(segment(1)).expect("publish");
    slot.poll(at(1), wall(2))
        .expect("record in the old archive");
    let cursor = trunk.subscribe_segments();
    let handover = slot.retarget(
        ArchiveName::new("new").expect("name"),
        config(ArchiveContainer::Ts, 2, periods(10))
            .with_programme_service(crate::support::programme(TF1)),
        cursor,
        1,
        at(2),
        wall(3),
    );
    assert!(handover.is_clean(), "{handover:?}");
    writer.publish_segment(segment(2)).expect("publish");
    slot.poll(at(3), wall(4)).expect("start the new archive");
    let playlist = std::fs::read_to_string(root.join("new").join("p0.m3u8")).expect("playlist");
    assert!(playlist.contains(TF1_EVENT), "{playlist}");
}

fn init_of(tag: u8) -> Bytes {
    Bytes::from(vec![tag; 64])
}

/// After an archive move the new archive archives its backlog against the
/// init each segment was closed under, not against the newest init: the init
/// generations the old recorder took from the feed are not lost to it.
#[test]
fn a_moved_archive_keeps_the_init_of_each_backlog_segment() {
    let root = scratch("slot-move-init");
    let n = NonZeroUsize::new(CAPACITY).expect("nonzero");
    let trunk = Trunk::new(
        test_harness::plane::trunk_config()
            .with_segment_capacity(n)
            .with_timed_capacity(n)
            .with_sparse_capacity(n)
            .with_event_capacity(n)
            .with_part_capacity(n),
    );
    let writer = trunk.segment_writer().expect("writer");
    let feed = RecorderFeed::new(None, NonZeroUsize::MAX);
    let fmp4 = |name: &str| {
        RecorderSlot::new(
            &root,
            ArchiveName::new(name).expect("name"),
            config(ArchiveContainer::Fmp4, 2, periods(10)),
            &trunk,
            feed.clone(),
            retry(),
        )
    };
    let mut slot = fmp4("old");
    slot.poll(at(0), None).expect("start");
    let cursor = trunk.subscribe_segments();
    feed.on_init(SegmentSeq::new(0), init_of(0xA1));
    writer.publish_segment(segment(1)).expect("publish");
    feed.on_init(SegmentSeq::new(2), init_of(0xB2));
    writer.publish_segment(segment(2)).expect("publish");
    slot.poll(at(1), None).expect("record in the old archive");
    let handover = slot.retarget(
        ArchiveName::new("new").expect("name"),
        config(ArchiveContainer::Fmp4, 2, periods(10)),
        cursor,
        1,
        at(2),
        None,
    );
    assert!(handover.is_clean(), "{handover:?}");
    slot.poll(at(3), None).expect("start the new archive");
    let dir = root.join("new");
    let starts = |period: &str| {
        let bytes = std::fs::read(dir.join(period)).expect("period file");
        bytes.first().copied()
    };
    assert_eq!(starts("p0.m4s"), Some(0xA1));
    assert_eq!(starts("p1.m4s"), Some(0xB2));
}
