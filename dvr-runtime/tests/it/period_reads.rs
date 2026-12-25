//! What a catch-up request reads from the disk, by count: a lookup reads the
//! one period that holds the number however long the archive is, one client's
//! walk over the archive leaves the playlists other clients use in memory,
//! and a damaged period is scanned once (#5192).

use std::path::Path;
use std::time::Duration;

use dvr_runtime::fs::FsArchive;
use dvr_runtime::read::ReadError;
use dvr_runtime::{ArchiveContainer, ArchiveName, PeriodNum};
use media_plane::ids::SegmentSeq;

use crate::support::{scratch, write_long};

const PERIODS: u32 = 40;
const PER_PERIOD: u32 = 60;
const CACHED_PERIODS: u32 = 4;
const HEAD: u64 = 4096;

fn open(root: &Path) -> FsArchive {
    FsArchive::open(
        root,
        &ArchiveName::new("cam").expect("name"),
        ArchiveContainer::Fmp4,
        crate::support::CACHE.with_segments((CACHED_PERIODS * PER_PERIOD) as usize),
    )
}

fn long_archive(tag: &str) -> (test_fixtures::process::Scratch, FsArchive) {
    let root = scratch(tag);
    write_long(
        &root,
        "cam",
        &[(1, PERIODS * PER_PERIOD)],
        u64::from(PER_PERIOD),
        |_| Duration::from_secs(2),
    );
    let archive = open(&root);
    assert_eq!(archive.periods().expect("periods").len(), PERIODS as usize);
    (root, archive)
}

fn first_of(period: u32) -> SegmentSeq {
    SegmentSeq::new(period * PER_PERIOD + 1)
}

fn playlist_len(root: &Path, period: u32) -> u64 {
    std::fs::metadata(root.join("cam").join(format!("p{period}.m3u8")))
        .expect("playlist")
        .len()
}

fn found_in(archive: &FsArchive, seq: SegmentSeq) -> PeriodNum {
    archive
        .find(seq)
        .expect("find")
        .expect("an archived number")
        .period
}

/// The playlists `f` opens and the bytes it reads from them.
fn reads(archive: &FsArchive, f: impl FnOnce()) -> (u64, u64) {
    let before = archive.reads();
    f();
    let after = archive.reads();
    (
        after.playlists - before.playlists,
        after.playlist_bytes - before.playlist_bytes,
    )
}

#[test]
fn a_lookup_reads_the_one_period_that_holds_the_number() {
    let (root, archive) = long_archive("reads-one");
    let (_, bytes) = reads(&archive, || {
        assert_eq!(found_in(&archive, first_of(0)), PeriodNum::new(0));
    });
    assert!(
        bytes <= playlist_len(&root, 0) + u64::from(PERIODS) * HEAD,
        "the first lookup after a start read {bytes} bytes"
    );
    let again = reads(&archive, || {
        for seq in 1..=PER_PERIOD {
            found_in(&archive, SegmentSeq::new(seq));
        }
    });
    assert_eq!(again, (0, 0), "a cached period is not read again");

    archive.scan().expect("scan");
    for period in (0..PERIODS).chain((0..PERIODS).rev()) {
        let (opened, _) = reads(&archive, || {
            assert_eq!(found_in(&archive, first_of(period)), PeriodNum::new(period));
        });
        assert!(opened <= 1, "period {period}: {opened} playlists read");
    }
    let missing = reads(&archive, || {
        assert_eq!(archive.find(SegmentSeq::new(0)).expect("find"), None);
        let above = SegmentSeq::new(PERIODS * PER_PERIOD + 1);
        assert_eq!(archive.find(above).expect("find"), None);
    });
    assert_eq!(missing, (0, 0), "a number in no period");
}

#[test]
fn a_walk_over_the_archive_leaves_the_playlists_in_use_cached() {
    let (_root, archive) = long_archive("reads-walk");
    let viewers = [31u32, 33];
    let view = |offset: u32| {
        for period in viewers {
            let seq = SegmentSeq::new(first_of(period).value() + offset);
            assert_eq!(found_in(&archive, seq), PeriodNum::new(period));
        }
    };
    view(0);
    view(1);
    let untouched = |what: &str, offset: u32| {
        assert_eq!(reads(&archive, || view(offset)), (0, 0), "after {what}");
    };

    for period in 0..PERIODS {
        found_in(&archive, first_of(period));
    }
    untouched("one segment of every period", 2);

    for seq in 1..=PERIODS * PER_PERIOD {
        found_in(&archive, SegmentSeq::new(seq));
    }
    untouched("every segment", 3);

    archive.scan().expect("scan");
    untouched("the whole playlist", 4);
}

fn damage(root: &Path, period: u32) {
    let path = root.join("cam").join(format!("p{period}.m3u8"));
    let text = std::fs::read_to_string(&path).expect("playlist");
    let at = text.rfind("#EXTINF:").expect("a record");
    let damaged = format!("{}#EXTINF:bad{}", &text[..at], &text[at + 9..]);
    std::fs::write(&path, damaged).expect("damage");
}

#[test]
fn a_damaged_period_is_scanned_once_until_a_file_changes() {
    const DAMAGED: u32 = 20;
    let (root, archive) = long_archive("reads-damaged");
    damage(&root, DAMAGED);
    archive.scan().expect("scan");
    let below = first_of(DAMAGED - 1);
    let inside = first_of(DAMAGED);
    let look = || {
        assert_eq!(found_in(&archive, below), PeriodNum::new(DAMAGED - 1));
        assert!(matches!(archive.find(inside), Err(ReadError::Playlist(_))));
        assert!(matches!(
            archive.find(SegmentSeq::new(0)),
            Err(ReadError::Playlist(_))
        ));
    };
    look();
    let before = archive.reads();
    for _ in 0..3 {
        look();
    }
    let after = archive.reads();
    assert_eq!(
        after.media, before.media,
        "the media file was scanned again"
    );
    assert_eq!(after.playlists, before.playlists);

    let media = root.join("cam").join(format!("p{DAMAGED}.m4s"));
    let len = std::fs::metadata(&media).expect("media").len();
    std::fs::OpenOptions::new()
        .write(true)
        .open(&media)
        .expect("media")
        .set_len(len - 1)
        .expect("shorten");
    look();
    assert!(
        archive.reads().media > after.media,
        "a changed media file is looked at again"
    );
}
