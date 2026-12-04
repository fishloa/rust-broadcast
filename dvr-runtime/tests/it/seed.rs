//! The fs adapter: seeding, the archive floor, cache bounds and read errors
//! (8.1 seed/floor rows, #3678, #3685).

use std::sync::Arc;
use std::time::Duration;

use broadcast_core::stage::Instant;
use bytes::Bytes;
use dvr_runtime::fs::{FsArchive, FsError, FsRecorder, LockRetry, RecorderSlot};
use dvr_runtime::lifecycle::LifecycleEvent;
use dvr_runtime::read::ReadError;
use dvr_runtime::recover::RecoveredBox;
use dvr_runtime::writer::InitGeneration;
use dvr_runtime::{ArchiveConfig, ArchiveContainer, ArchiveName, RecorderFeed, RetentionLimits};
use media_plane::ids::SegmentSeq;
use media_plane::trunk::{SegmentEntry, Trunk};

use crate::support::{config, periods, recorder_of, scratch};

use test_harness::values::nz;
fn trunk() -> Arc<Trunk> {
    Trunk::new(
        test_harness::plane::trunk_config()
            .with_segment_capacity(nz(16))
            .with_timed_capacity(nz(4))
            .with_sparse_capacity(nz(4))
            .with_event_capacity(nz(4))
            .with_part_capacity(nz(4)),
    )
}

fn init() -> Bytes {
    Bytes::from(vec![0x49u8; 812])
}

fn record_run(
    root: &std::path::Path,
    name: &str,
    retention: RetentionLimits,
    offset: u64,
    segments: &[(u32, u8)],
) {
    let trunk = trunk();
    let writer = trunk.segment_writer().expect("writer");
    let config = config(ArchiveContainer::Fmp4, 2, retention).with_seq_offset(offset);
    let mut recorder = recorder_of(root, name, config, &trunk);
    crate::support::poll_fed(
        &mut recorder,
        Instant::ZERO,
        None,
        &[InitGeneration::new(SegmentSeq::new(0), init())],
    )
    .expect("init");
    for &(seq, fill) in segments {
        let entry = SegmentEntry::new(
            Bytes::from(vec![fill; 100]),
            SegmentSeq::new(seq),
            Duration::from_secs(2),
            Instant::from_nanos(u64::from(seq) * 2_000_000_000),
            false,
        );
        writer.publish_segment(entry).expect("publish");
    }
    recorder.poll(Instant::ZERO, None).expect("record");
}

#[test]
fn a_later_recorder_leaves_earlier_periods_untouched() {
    let root = scratch("seed");
    record_run(
        &root,
        "run",
        periods(10),
        0,
        &[(0, 0xA0), (1, 0xA1), (2, 0xA2)],
    );
    let dir = root.join("run");
    let p0_media = std::fs::read(dir.join("p0.m4s")).expect("p0 media");
    let p0_playlist = std::fs::read(dir.join("p0.m3u8")).expect("p0 playlist");

    record_run(&root, "run", periods(10), 3, &[(0, 0xB0), (1, 0xB1)]);
    assert_eq!(
        std::fs::read(dir.join("p0.m4s")).expect("p0 media"),
        p0_media
    );
    assert_eq!(
        std::fs::read(dir.join("p0.m3u8")).expect("p0 playlist"),
        p0_playlist
    );
    let p1 = std::fs::read(dir.join("p1.m4s")).expect("p1");
    assert!(p1.starts_with(&init()));
    let mut tail = vec![0xB0u8; 100];
    tail.extend_from_slice(&[0xB1u8; 100]);
    assert_eq!(&p1[init().len()..], tail.as_slice());

    let archive = FsArchive::open(
        &root,
        &ArchiveName::new("run").expect("name"),
        ArchiveContainer::Fmp4,
        crate::support::CACHE,
    );
    let scan = archive.scan().expect("scan");
    assert!(scan.unreadable.is_empty());
    assert_eq!(
        scan.segments
            .iter()
            .map(|s| s.seq.value())
            .collect::<Vec<_>>(),
        vec![0, 1, 2, 3, 4]
    );
    assert!(
        scan.segments[3].discontinuous,
        "a new run does not continue the timeline"
    );
    assert!(!scan.segments[4].discontinuous);
    let found = archive
        .find(SegmentSeq::new(3))
        .expect("listing")
        .expect("seq 3");
    assert_eq!(found.period.value(), 1);
    assert_eq!(
        archive.read(&found).expect("read"),
        Bytes::from(vec![0xB0u8; 100])
    );
}

#[test]
fn retention_covers_periods_left_by_earlier_runs() {
    let root = scratch("seed-retention");
    for (n, fill) in [(0u32, 1u8), (1, 2), (2, 3), (3, 4)] {
        record_run(&root, "ret", periods(2), u64::from(n), &[(0, fill)]);
    }
    let dir = root.join("ret");
    assert!(!dir.join("p0.m4s").exists(), "p0 media is evicted");
    assert!(!dir.join("p0.m3u8").exists(), "p0 playlist is evicted");
    assert!(dir.join("p3.m4s").exists());
}

#[test]
fn archive_floor_is_the_highest_archived_sequence() {
    let root = scratch("floor");
    let name = ArchiveName::new("floor").expect("name");
    let archive = FsArchive::open(&root, &name, ArchiveContainer::Fmp4, crate::support::CACHE);
    assert_eq!(
        archive.seq_floor().expect("floor").floor,
        None,
        "no archive yet"
    );
    record_run(&root, "floor", periods(10), 0, &[(0, 1), (1, 2), (2, 3)]);
    record_run(&root, "floor", periods(10), 3, &[(0, 4), (1, 5)]);
    assert_eq!(
        archive.seq_floor().expect("floor").floor,
        Some(SegmentSeq::new(4))
    );
}

fn running_as_root() -> bool {
    let root = std::process::Command::new("id")
        .arg("-u")
        .output()
        .ok()
        .and_then(|out| String::from_utf8(out.stdout).ok())
        .is_some_and(|uid| uid.trim() == "0");
    if root {
        eprintln!("SKIP: running as root, so a 000 path is still readable");
    }
    root
}

fn set_mode(path: &std::path::Path, mode: u32) {
    let mut perms = std::fs::metadata(path).expect("meta").permissions();
    std::os::unix::fs::PermissionsExt::set_mode(&mut perms, mode);
    std::fs::set_permissions(path, perms).expect("chmod");
}

#[test]
fn an_unlistable_archive_is_an_error_not_an_empty_floor() {
    if running_as_root() {
        return;
    }
    let root = scratch("floor-chmod");
    record_run(&root, "route", periods(10), 0, &[(0, 1), (1, 2), (2, 3)]);
    let name = ArchiveName::new("route").expect("name");
    let dir = root.join("route");
    let archive = FsArchive::open(&root, &name, ArchiveContainer::Fmp4, crate::support::CACHE);
    assert_eq!(
        archive.seq_floor().expect("floor").floor,
        Some(SegmentSeq::new(2))
    );
    set_mode(&dir, 0o000);
    let floor = archive.seq_floor();
    let scan = archive.scan();
    let find = archive.find(SegmentSeq::new(0));
    set_mode(&dir, 0o755);
    assert!(
        matches!(floor, Err(ReadError::Io { .. })),
        "seq_floor: {floor:?}"
    );
    assert!(matches!(scan, Err(ReadError::Io { .. })), "scan: {scan:?}");
    assert!(matches!(find, Err(ReadError::Io { .. })), "find: {find:?}");
}

#[test]
fn an_unreadable_period_playlist_fails_the_floor() {
    if running_as_root() {
        return;
    }
    let root = scratch("floor-playlist-chmod");
    record_run(&root, "route", periods(10), 0, &[(0, 1), (1, 2), (2, 3)]);
    let name = ArchiveName::new("route").expect("name");
    let playlist = root.join("route").join("p0.m3u8");
    let archive = FsArchive::open(&root, &name, ArchiveContainer::Fmp4, crate::support::CACHE);
    set_mode(&playlist, 0o000);
    let floor = archive.seq_floor();
    set_mode(&playlist, 0o644);
    assert!(
        matches!(
            floor,
            Err(ReadError::Playlist(
                dvr_runtime::read::PlaylistError::Io { .. }
            ))
        ),
        "{floor:?}"
    );
}

#[test]
fn a_non_not_found_listing_error_is_surfaced() {
    if running_as_root() {
        return;
    }
    let root = scratch("chmod");
    let dir = root.join("locked");
    std::fs::create_dir_all(&dir).expect("dir");
    let mut perms = std::fs::metadata(&dir).expect("meta").permissions();
    std::os::unix::fs::PermissionsExt::set_mode(&mut perms, 0o000);
    std::fs::set_permissions(&dir, perms).expect("chmod");
    let trunk = trunk();
    let result = FsRecorder::new(
        &root,
        ArchiveName::new("locked").expect("name"),
        config(ArchiveContainer::Fmp4, 2, periods(2)),
        &trunk,
    );
    let mut perms = std::fs::metadata(&dir).expect("meta").permissions();
    std::os::unix::fs::PermissionsExt::set_mode(&mut perms, 0o755);
    std::fs::set_permissions(&dir, perms).expect("restore");
    match result {
        Err(FsError::Io { op, .. }) => assert_eq!(op, dvr_runtime::writer::StoreOpKind::Lock),
        Err(other) => panic!("expected an I/O error, got {other}"),
        Ok(_) => panic!("a 000 directory must not read as an empty archive"),
    }
}

#[test]
fn the_cache_is_invalidated_when_a_playlist_changes() {
    let root = scratch("cache-change");
    let name = ArchiveName::new("cache").expect("name");
    let trunk = trunk();
    let writer = trunk.segment_writer().expect("writer");
    let mut config = config(ArchiveContainer::Fmp4, 2, periods(10));
    config.period_duration = Some(Duration::from_secs(86400));
    let mut recorder = FsRecorder::new(
        &root,
        ArchiveName::new("cache").expect("name"),
        config,
        &trunk,
    )
    .expect("recorder");
    crate::support::poll_fed(
        &mut recorder,
        Instant::ZERO,
        None,
        &[InitGeneration::new(SegmentSeq::new(0), init())],
    )
    .expect("init");
    let archive = FsArchive::open(&root, &name, ArchiveContainer::Fmp4, crate::support::CACHE);
    for seq in 0..2u32 {
        writer
            .publish_segment(SegmentEntry::new(
                Bytes::from(vec![0x11u8; 100]),
                SegmentSeq::new(seq),
                Duration::from_secs(2),
                Instant::from_nanos(u64::from(seq) * 2_000_000_000),
                false,
            ))
            .expect("publish");
        recorder.poll(Instant::ZERO, None).expect("record");
        assert_eq!(
            archive.scan().expect("scan").segments.len(),
            seq as usize + 1
        );
        assert_eq!(archive.cached_periods(), 1);
    }
}

#[test]
fn the_cache_invalidates_a_same_length_rewrite_with_a_new_inode() {
    let root = scratch("cache-inode");
    let name = ArchiveName::new("cache").expect("name");
    let trunk = trunk();
    let writer = trunk.segment_writer().expect("writer");
    let mut config = config(ArchiveContainer::Fmp4, 2, periods(10));
    config.period_duration = Some(Duration::from_secs(86400));
    let mut recorder = FsRecorder::new(
        &root,
        ArchiveName::new("cache").expect("name"),
        config,
        &trunk,
    )
    .expect("recorder");
    crate::support::poll_fed(
        &mut recorder,
        Instant::ZERO,
        None,
        &[InitGeneration::new(SegmentSeq::new(0), init())],
    )
    .expect("init");
    writer
        .publish_segment(SegmentEntry::new(
            Bytes::from(vec![0x11u8; 100]),
            SegmentSeq::new(0),
            Duration::from_secs(2),
            Instant::from_nanos(2_000_000_000),
            false,
        ))
        .expect("publish");
    recorder.poll(Instant::ZERO, None).expect("record");

    let playlist = root.join("cache").join("p0.m3u8");
    let archive = FsArchive::open(&root, &name, ArchiveContainer::Fmp4, crate::support::CACHE);
    assert_eq!(
        archive.scan().expect("scan").segments[0].start,
        Instant::from_nanos(2_000_000_000)
    );
    let before = std::fs::read_to_string(&playlist).expect("playlist");
    let after = before.replace("DTS=2000000000", "DTS=2000001000");
    assert_eq!(
        before.len(),
        after.len(),
        "the rewrite must keep the length"
    );
    let mtime = std::fs::metadata(&playlist)
        .expect("meta")
        .modified()
        .expect("mtime");
    let replacement = root.join("cache").join("p0.m3u8.new");
    std::fs::write(&replacement, after).expect("write");
    std::fs::rename(&replacement, &playlist).expect("rename");
    let file = std::fs::OpenOptions::new()
        .write(true)
        .open(&playlist)
        .expect("open");
    file.set_modified(mtime).expect("restore mtime");
    drop(file);
    assert_eq!(
        archive.scan().expect("scan").segments[0].start,
        Instant::from_nanos(2_000_001_000),
        "a same-length rewrite with the same mtime is caught by the inode"
    );
}

#[test]
fn each_archive_has_its_own_cache() {
    let first = scratch("cache-first");
    let second = scratch("cache-second");
    record_run(&first, "a", periods(10), 0, &[(0, 1)]);
    record_run(&second, "b", periods(10), 0, &[(0, 2)]);
    let a = FsArchive::open(
        &first,
        &ArchiveName::new("a").expect("name"),
        ArchiveContainer::Fmp4,
        crate::support::CACHE,
    );
    let b = FsArchive::open(
        &second,
        &ArchiveName::new("b").expect("name"),
        ArchiveContainer::Fmp4,
        crate::support::CACHE,
    );
    assert_eq!(a.scan().expect("scan").segments.len(), 1);
    assert_eq!(a.cached_periods(), 1);
    assert_eq!(
        b.cached_periods(),
        0,
        "one archive's cache never covers another"
    );
    assert_eq!(b.scan().expect("scan").segments.len(), 1);
    assert_eq!(b.cached_periods(), 1);
    assert_eq!(a.cached_periods(), 1);
    drop(a);
    let a = FsArchive::open(
        &first,
        &ArchiveName::new("a").expect("name"),
        ArchiveContainer::Fmp4,
        crate::support::CACHE,
    );
    assert_eq!(
        a.cached_periods(),
        0,
        "dropping the archive releases its cache"
    );
}

#[test]
fn reading_a_gone_or_short_period_is_typed() {
    let root = scratch("gone");
    let name = ArchiveName::new("gone").expect("name");
    record_run(&root, "gone", periods(10), 0, &[(0, 1)]);
    let archive = FsArchive::open(&root, &name, ArchiveContainer::Fmp4, crate::support::CACHE);
    let segment = archive
        .find(SegmentSeq::new(0))
        .expect("listing")
        .expect("segment");
    std::fs::remove_file(root.join("gone").join("p0.m4s")).expect("remove media");
    assert!(matches!(
        archive.read(&segment),
        Err(ReadError::Gone { .. })
    ));
    std::fs::write(root.join("gone").join("p0.m4s"), [0u8; 4]).expect("short media");
    assert!(matches!(
        archive.read(&segment),
        Err(ReadError::RangeBeyondFile { file_len: 4, .. })
    ));
}

#[test]
fn recover_spans_walks_a_recorded_period() {
    let root = scratch("recover-fs");
    let name = ArchiveName::new("rec").expect("name");
    let trunk = trunk();
    let writer = trunk.segment_writer().expect("writer");
    let mut config = config(ArchiveContainer::Fmp4, 2, periods(10));
    config.period_duration = Some(Duration::from_secs(86400));
    let mut recorder = FsRecorder::new(
        &root,
        ArchiveName::new("rec").expect("name"),
        config,
        &trunk,
    )
    .expect("recorder");
    let ftyp = boxed(b"ftyp", b"isom0000");
    let moov = boxed(b"moov", &[0x11; 16]);
    let init: Vec<u8> = [ftyp.clone(), moov.clone()].concat();
    crate::support::poll_fed(
        &mut recorder,
        Instant::ZERO,
        None,
        &[InitGeneration::new(
            SegmentSeq::new(0),
            Bytes::from(init.clone()),
        )],
    )
    .expect("init");
    let pair = [boxed(b"moof", &[0x22; 8]), boxed(b"mdat", &[0x33; 32])].concat();
    for seq in 0..2u32 {
        writer
            .publish_segment(SegmentEntry::new(
                Bytes::from(pair.clone()),
                SegmentSeq::new(seq),
                Duration::from_secs(2),
                Instant::from_nanos(u64::from(seq) * 2_000_000_000),
                false,
            ))
            .expect("publish");
    }
    recorder.poll(Instant::ZERO, None).expect("record");

    let archive = FsArchive::open(&root, &name, ArchiveContainer::Fmp4, crate::support::CACHE);
    let recovered = archive
        .recover_spans(dvr_runtime::PeriodNum::new(0), 1 << 20)
        .expect("recover");
    assert_eq!(recovered.len(), 3);
    assert!(
        matches!(recovered[0], RecoveredBox::Init(span) if span.offset() == 0 && span.len() == init.len() as u64)
    );
    assert!(
        matches!(recovered[1], RecoveredBox::Fragment(span) if span.offset() == init.len() as u64 && span.len() == pair.len() as u64)
    );
    assert!(
        matches!(recovered[2], RecoveredBox::Fragment(span) if span.offset() == (init.len() + pair.len()) as u64)
    );
}

fn boxed(kind: &[u8; 4], payload: &[u8]) -> Vec<u8> {
    let size = u32::try_from(8 + payload.len()).expect("size");
    let mut bytes = size.to_be_bytes().to_vec();
    bytes.extend_from_slice(kind);
    bytes.extend_from_slice(payload);
    bytes
}

#[test]
fn a_broken_period_is_reported_and_the_others_still_read() {
    let root = scratch("unreadable");
    let name = ArchiveName::new("broken").expect("name");
    record_run(&root, "broken", periods(10), 0, &[(0, 1), (1, 2)]);
    let dir = root.join("broken");
    std::fs::write(dir.join("p1.m3u8"), b"not a playlist\n").expect("write junk");
    std::fs::write(dir.join("p1.m4s"), [0u8; 4]).expect("write junk media");
    let archive = FsArchive::open(&root, &name, ArchiveContainer::Fmp4, crate::support::CACHE);
    let scan = archive.scan().expect("scan");
    assert_eq!(scan.segments.len(), 2);
    assert_eq!(scan.unreadable.len(), 1);
    assert_eq!(scan.unreadable[0].0, dvr_runtime::PeriodNum::new(1));
    assert!(matches!(
        scan.unreadable[0].1,
        dvr_runtime::read::PlaylistError::Hls(_)
    ));
}

#[test]
fn a_restart_counts_each_seeded_periods_real_size() {
    let root = scratch("seed-bytes");
    let name = ArchiveName::new("sized").expect("name");
    let cfg = ArchiveConfig::new(
        ArchiveContainer::Ts,
        Duration::from_secs(2),
        dvr_runtime::RetentionLimits::unlimited()
            .with_bytes(std::num::NonZeroU64::new(2000).expect("nonzero")),
        3,
        std::num::NonZeroUsize::MAX,
        test_harness::limits::hls().max_playlist_bytes,
    )
    .with_period_duration(Some(Duration::from_secs(3600)));
    let mut predecessor = None;
    for fill in [0x11u8, 0x22] {
        let trunk = trunk();
        let writer = trunk.segment_writer().expect("writer");
        let mut slot = RecorderSlot::new(
            &root,
            name.clone(),
            cfg.clone(),
            &trunk,
            RecorderFeed::new(None, std::num::NonZeroUsize::MAX),
            LockRetry::new(Duration::from_secs(1), Duration::from_secs(3), 2),
        );
        if let Some(handover) = predecessor.take() {
            let event = slot.adopt(handover).expect("same archive handover");
            eprintln!("seed lifecycle adopt: {event:?}");
            assert!(matches!(event, LifecycleEvent::HandedOver { .. }));
        }
        let report = slot.poll_guarded(Instant::ZERO, None, || {
            writer
                .publish_segment(SegmentEntry::new(
                    Bytes::from(vec![fill; 1500]),
                    SegmentSeq::new(0),
                    Duration::from_secs(2),
                    Instant::ZERO,
                    false,
                ))
                .expect("publish");
        });
        eprintln!("seed lifecycle poll fill={fill:02x}: {:?}", report.events);
        assert!(
            report
                .events
                .iter()
                .any(|event| matches!(event, LifecycleEvent::Started)),
            "{:?}",
            report.events
        );
        assert!(
            !report
                .events
                .iter()
                .any(|event| matches!(event, LifecycleEvent::ArchiveLocked { .. })),
            "{:?}",
            report.events
        );
        let finished = slot.finish_guarded(1, Instant::ZERO, None);
        eprintln!(
            "seed lifecycle finish fill={fill:02x}: {:?}",
            finished.events
        );
        assert!(finished.events.is_empty(), "{:?}", finished.events);
        predecessor = Some(finished.handover.expect("handover"));
    }
    let handover = predecessor.expect("last handover");
    let event = handover.retire_event();
    eprintln!("seed lifecycle retire: {event:?}");
    assert!(matches!(event, LifecycleEvent::Retired { .. }));
    let dir = root.join("sized");
    assert!(
        !dir.join("p0.ts").exists(),
        "the seeded period's real size must count toward the cap"
    );
    assert!(!dir.join("p0.m3u8").exists());
    assert!(dir.join("p1.ts").exists());
    let archive = FsArchive::open(&root, &name, ArchiveContainer::Ts, crate::support::CACHE);
    let scan = archive.scan().expect("scan");
    assert_eq!(scan.segments.len(), 1);
    assert_eq!(scan.segments[0].period.value(), 1);
}

fn recorder_for(root: &std::path::Path, name: &str) -> Result<FsRecorder, FsError> {
    FsRecorder::new(
        root,
        ArchiveName::new(name).expect("name"),
        config(ArchiveContainer::Fmp4, 2, periods(10)),
        &trunk(),
    )
}

#[test]
fn a_second_recorder_on_one_directory_is_refused() {
    let root = scratch("lock");
    let first = recorder_for(&root, "route").expect("first");
    match recorder_for(&root, "route") {
        Err(FsError::Locked { path, .. }) => assert!(path.ends_with(".lock")),
        other => panic!("expected Locked, got {:?}", other.map(|_| ())),
    }
    drop(first);
}

#[test]
fn dropping_the_recorder_releases_the_lock() {
    let root = scratch("lock-release");
    let config = config(ArchiveContainer::Fmp4, 2, periods(10));
    let trunk = trunk();
    drop(recorder_of(&root, "route", config.clone(), &trunk));
    drop(recorder_of(&root, "route", config, &trunk));
}

#[test]
fn the_lock_file_is_never_scanned_listed_or_evicted() {
    let root = scratch("lock-ignored");
    let dir = root.join("route");
    record_run(&root, "route", periods(1), 0, &[(0, 1)]);
    record_run(&root, "route", periods(1), 1, &[(0, 2)]);
    record_run(&root, "route", periods(1), 2, &[(0, 3)]);
    assert!(dir.join(".lock").exists(), "retention never removes it");
    assert!(!dir.join("p0.m4s").exists(), "retention still evicts");
    let archive = FsArchive::open(
        &root,
        &ArchiveName::new("route").expect("name"),
        ArchiveContainer::Fmp4,
        crate::support::CACHE,
    );
    let scan = archive.scan().expect("scan");
    assert!(scan.unreadable.is_empty());
    assert!(scan.conflicts.is_empty());
    assert!(dvr_runtime::layout::classify(".lock", ArchiveContainer::Fmp4).is_none());
}

#[test]
fn a_restart_given_the_seq_floor_produces_no_conflicts() {
    let root = scratch("floor-ok");
    record_run(&root, "route", periods(10), 0, &[(0, 1), (1, 2), (2, 3)]);
    let name = ArchiveName::new("route").expect("name");
    let archive = FsArchive::open(&root, &name, ArchiveContainer::Fmp4, crate::support::CACHE);
    let floor = archive.seq_floor().expect("floor").floor.expect("archived");
    let offset = u64::from(floor.value()) + 1;
    record_run(&root, "route", periods(10), offset, &[(0, 4), (1, 5)]);
    let scan = archive.scan().expect("scan");
    assert!(scan.conflicts.is_empty());
    assert_eq!(
        scan.segments
            .iter()
            .map(|s| s.seq.value())
            .collect::<Vec<_>>(),
        vec![0, 1, 2, 3, 4]
    );
}

#[test]
fn a_restart_without_the_seq_floor_reports_the_conflict() {
    let root = scratch("floor-missing");
    record_run(&root, "route", periods(10), 0, &[(0, 1), (1, 2), (2, 3)]);
    record_run(&root, "route", periods(10), 0, &[(0, 4), (1, 5)]);
    let name = ArchiveName::new("route").expect("name");
    let archive = FsArchive::open(&root, &name, ArchiveContainer::Fmp4, crate::support::CACHE);
    let scan = archive.scan().expect("scan");
    assert_eq!(scan.segments.len(), 3, "the later run is hidden");
    let conflicts: Vec<u32> = scan.conflicts.iter().map(|c| c.seq.value()).collect();
    assert_eq!(conflicts, vec![0, 1]);
    assert!(
        scan.conflicts
            .iter()
            .all(|c| c.dropped.value() > c.kept.value())
    );
}

#[test]
fn a_stale_temp_playlist_is_removed_reported_and_never_an_archive_file() {
    use dvr_runtime::PeriodNum;
    use dvr_runtime::writer::WriterEvent;

    let root = scratch("stale-tmp");
    let dir = root.join("route");
    record_run(&root, "route", periods(10), 0, &[(0, 1)]);
    std::fs::write(dir.join(".p5.m3u8.tmp"), b"#EXTM3U\n").expect("tmp");
    assert!(dvr_runtime::layout::classify(".p5.m3u8.tmp", ArchiveContainer::Fmp4).is_none());
    let mut recorder = recorder_for(&root, "route").expect("recorder");
    assert!(!dir.join(".p5.m3u8.tmp").exists());
    assert_eq!(
        recorder.poll_event(),
        Some(WriterEvent::StaleTempPlaylistRemoved {
            period: PeriodNum::new(5)
        })
    );
    drop(recorder);
    let archive = FsArchive::open(
        &root,
        &ArchiveName::new("route").expect("name"),
        ArchiveContainer::Fmp4,
        crate::support::CACHE,
    );
    let scan = archive.scan().expect("scan");
    assert!(scan.unreadable.is_empty());
    assert_eq!(scan.segments.len(), 1);
}

fn two_run_archive(tag: &str) -> (test_fixtures::process::Scratch, FsArchive) {
    let root = scratch(tag);
    record_run(&root, "route", periods(10), 0, &[(0, 1), (1, 2), (2, 3)]);
    record_run(&root, "route", periods(10), 3, &[(0, 4), (1, 5)]);
    let name = ArchiveName::new("route").expect("name");
    let archive = FsArchive::open(&root, &name, ArchiveContainer::Fmp4, crate::support::CACHE);
    (root, archive)
}

#[test]
fn find_reports_an_unreadable_period_instead_of_not_found() {
    if running_as_root() {
        return;
    }
    let (root, archive) = two_run_archive("find-playlist-chmod");
    let newest = root.join("route").join("p1.m3u8");
    set_mode(&newest, 0o000);
    let held = archive.find(SegmentSeq::new(3));
    let beyond = archive.find(SegmentSeq::new(99));
    let older = archive.find(SegmentSeq::new(1));
    set_mode(&newest, 0o644);
    assert!(
        matches!(
            held,
            Err(ReadError::Playlist(
                dvr_runtime::read::PlaylistError::Io { .. }
            ))
        ),
        "a segment of the unreadable period: {held:?}"
    );
    assert!(
        matches!(beyond, Err(ReadError::Playlist(_))),
        "a number no readable period holds, with one period unreadable: {beyond:?}"
    );
    assert_eq!(
        older.expect("find").map(|s| s.period.value()),
        Some(0),
        "a readable period that holds the number still answers"
    );
}

#[test]
fn find_reports_a_rejected_period_instead_of_not_found() {
    let (root, archive) = two_run_archive("find-playlist-garbage");
    std::fs::write(root.join("route").join("p1.m3u8"), b"garbage").expect("corrupt newest");
    let held = archive.find(SegmentSeq::new(3));
    assert!(
        matches!(
            held,
            Err(ReadError::Playlist(dvr_runtime::read::PlaylistError::Hls(
                _
            )))
        ),
        "{held:?}"
    );
}

#[test]
fn a_rejected_newest_period_fails_the_floor() {
    let (root, archive) = two_run_archive("floor-playlist-garbage");
    assert_eq!(
        archive.seq_floor().expect("floor").floor,
        Some(SegmentSeq::new(4))
    );
    std::fs::write(root.join("route").join("p1.m3u8"), b"garbage").expect("corrupt newest");
    let floor = FsArchive::open(
        &root,
        &ArchiveName::new("route").expect("name"),
        ArchiveContainer::Fmp4,
        crate::support::CACHE,
    )
    .seq_floor();
    assert!(
        matches!(
            floor,
            Err(ReadError::Playlist(dvr_runtime::read::PlaylistError::Hls(
                _
            )))
        ),
        "a floor of 2 from p0 would let a restart reuse 3 and 4: {floor:?}"
    );
}
