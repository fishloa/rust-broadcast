//! A rejected newest period no longer blocks a restart: the floor is rebuilt
//! from the longest parsing prefix of its playlist and its media file, is
//! never lower than the true last sequence, and the next run numbers above it.
//! Where nothing can be shown (a header that never landed, an unreadable file)
//! the typed error stands.

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use broadcast_core::stage::Instant;
use bytes::Bytes;
use dvr_runtime::fs::{FloorBasis, FsArchive};
use dvr_runtime::read::{PlaylistError, ReadError};
use dvr_runtime::writer::InitGeneration;
use dvr_runtime::{ArchiveContainer, ArchiveName};
use media_plane::ids::SegmentSeq;
use media_plane::trunk::{SegmentEntry, Trunk};
use test_harness::values::nz;

use crate::support::{cleanup, config, periods, poll_fed, recorder_of, temp_dir};

const SEGMENTS: u32 = 5;
const TS_SEGMENT_LEN: usize = 188;
const LAST: u32 = SEGMENTS - 1;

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

fn boxed(kind: &[u8; 4], payload: &[u8]) -> Vec<u8> {
    let size = u32::try_from(8 + payload.len()).expect("size");
    let mut bytes = size.to_be_bytes().to_vec();
    bytes.extend_from_slice(kind);
    bytes.extend_from_slice(payload);
    bytes
}

fn segment_bytes(container: ArchiveContainer) -> Vec<u8> {
    match container {
        ArchiveContainer::Fmp4 => {
            [boxed(b"moof", &[0x22; 8]), boxed(b"mdat", &[0x33; 32])].concat()
        }
        _ => vec![0x47; TS_SEGMENT_LEN],
    }
}

fn record(root: &Path, container: ArchiveContainer, offset: u64, count: u32) {
    let trunk = trunk();
    let writer = trunk.segment_writer().expect("writer");
    let config = config(container, 2, periods(10)).with_seq_offset(offset);
    let mut recorder = recorder_of(root, "route", config, &trunk);
    if container == ArchiveContainer::Fmp4 {
        let init = [boxed(b"ftyp", b"isom0000"), boxed(b"moov", &[0x11; 16])].concat();
        poll_fed(
            &mut recorder,
            Instant::ZERO,
            None,
            &[InitGeneration::new(SegmentSeq::new(0), Bytes::from(init))],
        )
        .expect("init");
    }
    for seq in 0..count {
        writer
            .publish_segment(SegmentEntry::new(
                Bytes::from(segment_bytes(container)),
                SegmentSeq::new(seq),
                Duration::from_secs(2),
                Instant::from_nanos(u64::from(seq) * 2_000_000_000),
                false,
            ))
            .expect("publish");
    }
    recorder.poll(Instant::ZERO, None).expect("record");
}

fn archive(root: &Path, container: ArchiveContainer) -> FsArchive {
    FsArchive::open(
        root,
        &ArchiveName::new("route").expect("name"),
        container,
        crate::support::CACHE,
    )
}

fn playlist_path(root: &Path) -> std::path::PathBuf {
    root.join("route").join("p0.m3u8")
}

fn extension(container: ArchiveContainer) -> &'static str {
    match container {
        ArchiveContainer::Fmp4 => "m4s",
        _ => "ts",
    }
}

fn corrupt_third_record(root: &Path, container: ArchiveContainer) {
    let path = playlist_path(root);
    let text = std::fs::read_to_string(&path).expect("playlist");
    let uri = format!("p0.{}", extension(container));
    let mut seen = 0;
    let damaged: Vec<String> = text
        .lines()
        .map(|line| {
            if line == uri {
                seen += 1;
                if seen == 3 {
                    return "not-this-period.bin".to_owned();
                }
            }
            line.to_owned()
        })
        .collect();
    std::fs::write(&path, damaged.join("\n") + "\n").expect("damage");
}

fn after_restart_no_number_is_reused(root: &Path, container: ArchiveContainer, floor: u32) {
    record(root, container, u64::from(floor) + 1, 2);
    let scan = archive(root, container).scan().expect("scan");
    assert!(scan.conflicts.is_empty(), "{:?}", scan.conflicts);
    let numbers: Vec<u32> = scan.segments.iter().map(|s| s.seq.value()).collect();
    assert_eq!(numbers, [floor + 1, floor + 2]);
    assert_eq!(
        scan.unreadable.len(),
        1,
        "the damaged period stays reported"
    );
}

fn repaired(container: ArchiveContainer) -> (std::path::PathBuf, Vec<u8>) {
    let root = temp_dir("floor-repair");
    record(&root, container, 0, SEGMENTS);
    corrupt_third_record(&root, container);
    let before = std::fs::read(playlist_path(&root)).expect("playlist");
    (root, before)
}

#[test]
fn a_corrupt_middle_line_in_an_fmp4_period_rebuilds_the_exact_floor() {
    let container = ArchiveContainer::Fmp4;
    let (root, before) = repaired(container);
    assert!(matches!(
        archive(&root, container).period(dvr_runtime::PeriodNum::new(0)),
        Err(PlaylistError::ForeignUri { .. })
    ));
    let outcome = archive(&root, container).seq_floor().expect("floor");
    assert_eq!(outcome.floor, Some(SegmentSeq::new(LAST)));
    let repair = outcome.repair.expect("reported as a repair");
    assert_eq!(repair.basis, FloorBasis::FragmentCount);
    assert_eq!(repair.counted, u64::from(SEGMENTS));
    assert_eq!(repair.kept_records, 2);
    assert!(matches!(repair.cause, PlaylistError::ForeignUri { .. }));
    assert_eq!(
        std::fs::read(playlist_path(&root)).expect("playlist"),
        before,
        "the damaged index is left untouched"
    );
    after_restart_no_number_is_reused(&root, container, LAST);
    cleanup(&root);
}

#[test]
fn a_corrupt_middle_line_in_a_ts_period_bounds_the_floor_from_above() {
    let container = ArchiveContainer::Ts;
    let (root, before) = repaired(container);
    let outcome = archive(&root, container).seq_floor().expect("floor");
    let unindexed = u64::from(SEGMENTS - 2) * TS_SEGMENT_LEN as u64;
    let floor = outcome.floor.expect("floor");
    assert_eq!(u64::from(floor.value()), 2 + unindexed - 1);
    assert!(floor.value() >= LAST, "never below the true last sequence");
    let repair = outcome.repair.expect("reported as a repair");
    assert_eq!(repair.basis, FloorBasis::UnindexedBytes);
    assert_eq!(repair.counted, unindexed);
    assert_eq!(repair.kept_records, 2);
    assert_eq!(std::fs::read(playlist_path(&root)).unwrap(), before);
    after_restart_no_number_is_reused(&root, container, floor.value());
    cleanup(&root);
}

#[test]
fn a_record_after_the_end_list_is_rebuilt_from_every_record_before_it() {
    for container in [ArchiveContainer::Fmp4, ArchiveContainer::Ts] {
        let root = temp_dir("floor-after-endlist");
        record(&root, container, 0, SEGMENTS);
        let path = playlist_path(&root);
        let mut text = std::fs::read_to_string(&path).expect("playlist");
        text.push_str("#EXT-X-ENDLIST\n#EXT-X-ENDLIST\n");
        std::fs::write(&path, text).expect("damage");
        let outcome = archive(&root, container).seq_floor().expect("floor");
        assert_eq!(outcome.floor, Some(SegmentSeq::new(LAST)), "{container:?}");
        let repair = outcome.repair.expect("reported");
        assert_eq!(repair.kept_records, SEGMENTS as usize);
        assert!(matches!(repair.cause, PlaylistError::DuplicateEndlist));
        after_restart_no_number_is_reused(&root, container, LAST);
        cleanup(&root);
    }
}

#[test]
fn a_playlist_cut_inside_its_header_cannot_give_a_floor_and_still_fails() {
    for container in [ArchiveContainer::Fmp4, ArchiveContainer::Ts] {
        let root = temp_dir("floor-truncated");
        record(&root, container, 0, SEGMENTS);
        let path = playlist_path(&root);
        let text = std::fs::read(&path).expect("playlist");
        std::fs::write(&path, &text[..text.len().min(24)]).expect("truncate");
        let result = archive(&root, container).seq_floor();
        assert!(
            matches!(result, Err(ReadError::Playlist(_))),
            "{container:?}: {result:?}"
        );
        cleanup(&root);
    }
}

#[test]
fn a_playlist_torn_mid_record_is_not_damage() {
    for container in [ArchiveContainer::Fmp4, ArchiveContainer::Ts] {
        let root = temp_dir("floor-torn");
        record(&root, container, 0, SEGMENTS);
        let path = playlist_path(&root);
        let text = std::fs::read(&path).expect("playlist");
        std::fs::write(&path, &text[..text.len() - 3]).expect("tear");
        let outcome = archive(&root, container).seq_floor().expect("floor");
        assert!(outcome.repair.is_none(), "{container:?}");
        assert_eq!(outcome.floor, Some(SegmentSeq::new(LAST - 1)));
        cleanup(&root);
    }
}

fn running_as_root() -> bool {
    std::process::Command::new("id")
        .arg("-u")
        .output()
        .ok()
        .and_then(|out| String::from_utf8(out.stdout).ok())
        .is_some_and(|uid| uid.trim() == "0")
}

fn set_mode(path: &Path, mode: u32) {
    let mut perms = std::fs::metadata(path).expect("meta").permissions();
    std::os::unix::fs::PermissionsExt::set_mode(&mut perms, mode);
    std::fs::set_permissions(path, perms).expect("chmod");
}

#[test]
fn an_unreadable_file_still_fails_the_floor() {
    if running_as_root() {
        return;
    }
    for container in [ArchiveContainer::Fmp4, ArchiveContainer::Ts] {
        let root = temp_dir("floor-permission");
        record(&root, container, 0, SEGMENTS);
        let playlist = playlist_path(&root);
        set_mode(&playlist, 0o000);
        let result = archive(&root, container).seq_floor();
        set_mode(&playlist, 0o644);
        assert!(
            matches!(result, Err(ReadError::Playlist(PlaylistError::Io { .. }))),
            "{container:?}: {result:?}"
        );

        corrupt_third_record(&root, container);
        let media = root
            .join("route")
            .join(format!("p0.{}", extension(container)));
        set_mode(&media, 0o000);
        let result = archive(&root, container).seq_floor();
        set_mode(&media, 0o644);
        match container {
            ArchiveContainer::Fmp4 => assert!(
                matches!(result, Err(ReadError::Io { .. })),
                "{container:?}: {result:?}"
            ),
            _ => assert!(
                result
                    .expect("a TS floor needs only the media length")
                    .repair
                    .is_some(),
                "{container:?}"
            ),
        }
        cleanup(&root);
    }
}

#[test]
fn a_damaged_period_only_blocks_the_numbers_it_may_hold() {
    for container in [ArchiveContainer::Fmp4, ArchiveContainer::Ts] {
        let (root, _) = repaired(container);
        let floor = archive(&root, container)
            .seq_floor()
            .expect("floor")
            .floor
            .expect("some")
            .value();
        let find = |root: &Path, seq: u32| archive(root, container).find(SegmentSeq::new(seq));

        assert!(
            matches!(find(&root, 3), Err(ReadError::Playlist(_))),
            "{container:?}: a number inside the damaged period's range"
        );
        assert_eq!(
            find(&root, floor + 1).expect("above the bound"),
            None,
            "{container:?}: the live tail before any new period exists"
        );

        record(&root, container, u64::from(floor) + 1, 2);
        let found = find(&root, floor + 1).expect("find").expect("archived");
        assert_eq!(found.seq.value(), floor + 1, "{container:?}");
        assert_eq!(
            find(&root, floor + 3).expect("live tail"),
            None,
            "{container:?}: above every period, readable or not"
        );
        assert!(
            matches!(find(&root, 2), Err(ReadError::Playlist(_))),
            "{container:?}: still inside the damaged range"
        );
        cleanup(&root);
    }
}
