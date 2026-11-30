//! The per-period read API and the catch-up renderer: a request reads only
//! the period it needs, however many periods the archive holds.

use std::sync::Arc;
use std::time::Duration;

use broadcast_common::Timestamp;
use bytes::Bytes;
use dvr_runtime::fs::FsArchive;
use dvr_runtime::read::{
    CatchupKind, CatchupSegment, CatchupUris, InitRef, LiveSegment, merge, render_catchup, window,
};
use dvr_runtime::{ArchiveContainer, ArchiveName, PeriodNum};
use media_plane::ids::SegmentSeq;
use media_plane::trunk::{Trunk, TrunkConfig};

use crate::support::{cleanup, config, periods, recorder_of, segment_at, temp_dir, write_archive};

const PERIODS: u32 = 40;
const FIRST_SEQ: u32 = 100;

fn open(root: &std::path::Path, name: &str) -> FsArchive {
    FsArchive::open(
        root,
        &ArchiveName::new(name).expect("name"),
        ArchiveContainer::Fmp4,
        crate::support::CACHE,
    )
}

fn long_archive(tag: &str) -> (std::path::PathBuf, FsArchive) {
    let root = temp_dir(tag);
    write_archive(&root, "cam", ArchiveContainer::Fmp4, FIRST_SEQ, PERIODS);
    write_archive(&root, "cam@7", ArchiveContainer::Fmp4, 5000, PERIODS);
    let archive = open(&root, "cam");
    (root, archive)
}

#[test]
fn the_fixture_archive_has_one_period_per_segment_and_two_programmes() {
    let (root, archive) = long_archive("reads-fixture");
    let scan = archive.scan().expect("scan");
    assert_eq!(scan.segments.len(), PERIODS as usize);
    let distinct: std::collections::BTreeSet<_> = scan.segments.iter().map(|s| s.period).collect();
    assert_eq!(distinct.len(), PERIODS as usize);
    let other = open(&root, "cam@7");
    assert_eq!(
        other.scan().expect("scan").segments[0].seq,
        SegmentSeq::new(5000)
    );
    cleanup(&root);
}

#[test]
fn a_period_view_parses_one_playlist_whatever_the_archive_length() {
    let (root, archive) = long_archive("reads-period");
    let playlist = archive.period(PeriodNum::new(17)).expect("period");
    assert_eq!(playlist.segments.len(), 1);
    assert_eq!(playlist.segments[0].seq, SegmentSeq::new(FIRST_SEQ + 17));
    assert_eq!(archive.cached_periods(), 1);

    let fresh = open(&root, "cam");
    let init = fresh
        .period_init(PeriodNum::new(3))
        .expect("init")
        .expect("an fMP4 period has an init");
    assert_eq!(init, Bytes::from(vec![0x49u8; 64]));
    assert_eq!(fresh.cached_periods(), 1);

    let whole = open(&root, "cam");
    whole.scan().expect("scan");
    assert_eq!(whole.cached_periods(), PERIODS as usize);
    cleanup(&root);
}

#[test]
fn a_missing_period_has_no_init_and_no_view() {
    let (root, archive) = long_archive("reads-missing");
    assert_eq!(
        archive.period_init(PeriodNum::new(900)).expect("init"),
        None
    );
    assert!(matches!(
        archive.period(PeriodNum::new(900)),
        Err(dvr_runtime::read::PlaylistError::NotFound)
    ));
    cleanup(&root);
}

#[test]
fn a_ts_period_has_no_init() {
    let root = temp_dir("reads-ts");
    write_archive(&root, "cam", ArchiveContainer::Ts, 1, 3);
    let archive = FsArchive::open(
        &root,
        &ArchiveName::new("cam").expect("name"),
        ArchiveContainer::Ts,
        crate::support::CACHE,
    );
    assert_eq!(archive.period_init(PeriodNum::new(0)).expect("init"), None);
    cleanup(&root);
}

#[test]
fn a_period_is_closed_by_endlist_or_by_a_later_period() {
    let (root, archive) = long_archive("reads-closed");
    assert!(archive.period_is_closed(PeriodNum::new(0)).expect("closed"));
    let newest = PeriodNum::new(PERIODS - 1);
    assert!(!archive.period_is_closed(newest).expect("open"));
    cleanup(&root);
}

#[test]
fn a_period_the_writer_closed_before_the_next_segment_is_closed() {
    let root = temp_dir("reads-endlist");
    let capacity = std::num::NonZeroUsize::new(8).expect("nonzero");
    let trunk = Trunk::new(
        TrunkConfig::default()
            .with_segment_capacity(capacity)
            .with_timed_capacity(capacity)
            .with_sparse_capacity(capacity)
            .with_event_capacity(capacity)
            .with_part_capacity(capacity),
    );
    let writer = trunk.segment_writer().expect("writer");
    let config = config(ArchiveContainer::Fmp4, 2, periods(10))
        .with_period_duration(Some(Duration::from_secs(1)));
    let mut recorder = recorder_of(&root, "cam", config, &trunk);
    writer
        .publish_segment(segment_at(1, 100, 0, false))
        .expect("publish");
    let inits = [dvr_runtime::writer::InitGeneration::new(
        SegmentSeq::new(1),
        Bytes::from(vec![0x49u8; 64]),
    )];
    crate::support::poll_fed(&mut recorder, Timestamp::from_nanos(0), None, &inits)
        .expect("segment");
    recorder
        .poll(Timestamp::from_nanos(5_000_000_000), None)
        .expect("tick rolls the period");
    let archive = open(&root, "cam");
    let text = std::fs::read_to_string(root.join("cam").join("p0.m3u8")).expect("playlist");
    assert!(text.ends_with("#EXT-X-ENDLIST\n"), "{text}");
    assert!(!root.join("cam").join("p1.m3u8").exists());
    assert!(archive.period(PeriodNum::new(0)).expect("period").closed);
    assert!(archive.period_is_closed(PeriodNum::new(0)).expect("closed"));
    cleanup(&root);
}

#[test]
fn a_tail_scan_reads_only_the_periods_its_window_needs() {
    let (root, archive) = long_archive("reads-tail");
    let wanted = Some(Duration::from_secs(5));
    let tail = archive.scan_tail(wanted).expect("tail");
    assert!(
        archive.cached_periods() <= 4,
        "{} playlists read for a 5 s window over {PERIODS} periods",
        archive.cached_periods()
    );

    let whole = open(&root, "cam").scan().expect("scan");
    let from_whole = window(&merge::<()>(&whole.segments, &[]), wanted);
    let from_tail = window(&merge::<()>(&tail.segments, &[]), wanted);
    assert_eq!(from_tail, from_whole);

    let live = [LiveSegment::new(
        SegmentSeq::new(FIRST_SEQ + PERIODS),
        Timestamp::ZERO,
        Duration::from_secs(2),
        (),
    )];
    assert_eq!(
        window(&merge(&tail.segments, &live), wanted),
        window(&merge(&whole.segments, &live), wanted),
    );

    let unbounded = open(&root, "cam");
    assert_eq!(
        unbounded.scan_tail(None).expect("all").segments.len(),
        PERIODS as usize
    );
    assert_eq!(unbounded.cached_periods(), PERIODS as usize);
    cleanup(&root);
}

#[test]
fn the_floor_reads_the_newest_period_only() {
    let (root, _) = long_archive("reads-floor");
    std::fs::write(root.join("cam").join("p0.m3u8"), b"garbage").expect("corrupt oldest");
    let archive = open(&root, "cam");
    assert_eq!(
        archive.seq_floor().expect("floor"),
        Some(SegmentSeq::new(FIRST_SEQ + PERIODS - 1))
    );
    assert_eq!(archive.cached_periods(), 1);
    cleanup(&root);
}

#[test]
fn a_segment_lookup_of_a_recent_segment_reads_the_newest_period_first() {
    let (root, archive) = long_archive("reads-find");
    let newest = FIRST_SEQ + PERIODS - 1;
    let segment = archive
        .find(SegmentSeq::new(newest))
        .expect("find")
        .expect("archived");
    assert_eq!(segment.period, PeriodNum::new(PERIODS - 1));
    assert_eq!(archive.cached_periods(), 1);
    assert_eq!(archive.find(SegmentSeq::new(1)).expect("find"), None);
    cleanup(&root);
}

#[test]
fn an_archive_is_shared_across_threads_without_an_outer_lock() {
    let (root, archive) = long_archive("reads-shared");
    let archive = Arc::new(archive);
    std::thread::scope(|scope| {
        let scans = scope.spawn(|| {
            for _ in 0..5 {
                archive.scan().expect("scan");
            }
        });
        let finds = scope.spawn(|| {
            for seq in FIRST_SEQ..FIRST_SEQ + PERIODS {
                let found = archive.find(SegmentSeq::new(seq)).expect("find");
                let segment = found.expect("archived");
                archive.read(&segment).expect("read");
            }
        });
        scans.join().expect("scans");
        finds.join().expect("finds");
    });
    cleanup(&root);
}

struct Uris;

impl CatchupUris<u32> for Uris {
    fn segment(&self, seq: SegmentSeq, _duration: Duration) -> String {
        format!("catchup/seg-{seq}.m4s?program=7")
    }

    fn map(&self, init: InitRef<u32>) -> Option<String> {
        match init {
            InitRef::Archived { period, .. } => Some(format!("catchup/init-p{period}.mp4")),
            InitRef::Live(generation) => Some(format!("init-{generation}.mp4")),
            _ => None,
        }
    }
}

fn catchup_segments() -> Vec<CatchupSegment<u32>> {
    let span =
        broadcast_common::range::ByteSpan::new(0, std::num::NonZeroU64::new(64).expect("nonzero"));
    let archived = |seq: u32, period: u32, secs: u64| {
        CatchupSegment::new(
            SegmentSeq::new(seq),
            Timestamp::from_nanos(secs * 1_000_000_000),
            Duration::from_millis(2500),
        )
        .with_init(Some(InitRef::Archived {
            period: PeriodNum::new(period),
            span,
        }))
    };
    vec![
        archived(10, 0, 0),
        archived(11, 0, 3),
        archived(12, 1, 6).with_discontinuous(true),
        CatchupSegment::new(
            SegmentSeq::new(13),
            Timestamp::from_nanos(9_000_000_000),
            Duration::from_secs(4),
        )
        .with_init(Some(InitRef::Live(2))),
    ]
}

#[test]
fn a_live_catchup_playlist_is_the_committed_golden() {
    let text = render_catchup(
        &catchup_segments(),
        &Uris,
        CatchupKind::Live {
            removes_leading: false,
        },
    )
    .expect("render");
    let golden = "\
#EXTM3U
#EXT-X-VERSION:6
#EXT-X-TARGETDURATION:4
#EXT-X-MEDIA-SEQUENCE:10
#EXT-X-PLAYLIST-TYPE:EVENT
#EXT-X-MAP:URI=\"catchup/init-p0.mp4\"
#EXTINF:2.500,
catchup/seg-10.m4s?program=7
#EXTINF:2.500,
catchup/seg-11.m4s?program=7
#EXT-X-DISCONTINUITY
#EXT-X-MAP:URI=\"catchup/init-p1.mp4\"
#EXTINF:2.500,
catchup/seg-12.m4s?program=7
#EXT-X-MAP:URI=\"init-2.mp4\"
#EXTINF:4,
catchup/seg-13.m4s?program=7
";
    assert_eq!(text, golden);
}

#[test]
fn the_playlist_kind_decides_type_and_endlist() {
    let render = |kind| render_catchup(&catchup_segments(), &Uris, kind).expect("render");
    let removing = render(CatchupKind::Live {
        removes_leading: true,
    });
    assert!(!removing.contains("#EXT-X-PLAYLIST-TYPE"), "{removing}");
    assert!(!removing.contains("#EXT-X-ENDLIST"));
    let open = render(CatchupKind::Period { closed: false });
    assert!(open.contains("#EXT-X-PLAYLIST-TYPE:EVENT"), "{open}");
    assert!(!open.contains("#EXT-X-ENDLIST"));
    let closed = render(CatchupKind::Period { closed: true });
    assert!(closed.contains("#EXT-X-PLAYLIST-TYPE:VOD"), "{closed}");
    assert!(closed.ends_with("#EXT-X-ENDLIST\n"), "{closed}");
}

/// A playlist read that is stuck in the filesystem (a stalled disk, here a
/// named pipe nobody has opened for writing) holds nothing a segment lookup
/// of the same archive needs.
#[cfg(unix)]
#[test]
fn a_segment_read_completes_while_a_playlist_read_is_in_progress() {
    const STUCK: u32 = 3;
    let (root, archive) = long_archive("reads-stuck");
    let playlist = root.join("cam").join(format!("p{STUCK}.m3u8"));
    std::fs::remove_file(&playlist).expect("remove");
    let made = std::process::Command::new("mkfifo")
        .arg(&playlist)
        .status()
        .expect("mkfifo runs");
    assert!(made.success());

    let archive = Arc::new(archive);
    let stuck = {
        let archive = Arc::clone(&archive);
        std::thread::spawn(move || archive.period(PeriodNum::new(STUCK)).map(|_| ()))
    };
    std::thread::sleep(Duration::from_millis(200));

    let (done, answered) = std::sync::mpsc::channel();
    let lookup = {
        let archive = Arc::clone(&archive);
        std::thread::spawn(move || {
            let seq = SegmentSeq::new(FIRST_SEQ + PERIODS - 1);
            let found = archive.find(seq).expect("find").expect("archived");
            let bytes = archive.read(&found).expect("read");
            let _ = done.send(bytes.len());
        })
    };
    let answer = answered.recv_timeout(Duration::from_secs(10));

    std::fs::write(&playlist, b"not a playlist").expect("release the reader");
    assert!(stuck.join().expect("stuck reader").is_err());
    lookup.join().expect("lookup");
    assert_eq!(
        answer,
        Ok(100),
        "the segment read waited on the playlist read"
    );
    cleanup(&root);
}
