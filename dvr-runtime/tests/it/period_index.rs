//! The period index answers as a reader that has just opened the archive
//! does, whatever happened to the files since, and a catch-up playlist
//! planned from it is the one the whole segment list renders (#5192).

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use broadcast_core::stage::Instant;
use bytes::Bytes;
use dvr_runtime::fs::{FsArchive, FsRecorder};
use dvr_runtime::read::{
    ArchivedSegment, CatchupKind, CatchupUris, CatchupWriter, InitRef, LiveSegment, merge,
    render_catchup, window,
};
use dvr_runtime::writer::InitGeneration;
use dvr_runtime::{ArchiveContainer, ArchiveName, PeriodNum};
use media_plane::ids::SegmentSeq;
use media_plane::trunk::{SegmentWriter, Trunk};
use test_harness::values::nz;

use crate::support::{config, periods, poll_fed, recorder_of, scratch, segment_at, write_long};

fn open(root: &Path) -> FsArchive {
    FsArchive::open(
        root,
        &ArchiveName::new("cam").expect("name"),
        ArchiveContainer::Fmp4,
        crate::support::CACHE.with_segments(12),
    )
}

fn answer(archive: &FsArchive, seq: u32) -> Result<Option<ArchivedSegment>, String> {
    archive
        .find(SegmentSeq::new(seq))
        .map_err(|error| error.to_string())
}

fn answers_as_a_fresh_reader(root: &Path, archive: &FsArchive, up_to: u32, when: &str) {
    for seq in (0..=up_to).chain((0..=up_to).rev()) {
        assert_eq!(
            answer(archive, seq),
            answer(&open(root), seq),
            "{when}: {seq}"
        );
    }
}

struct Recording {
    recorder: FsRecorder,
    writer: SegmentWriter,
    _trunk: Arc<Trunk>,
    next: u32,
}

const PER_PERIOD: u32 = 5;

impl Recording {
    fn start(root: &Path, first: u32, keep: usize) -> Self {
        let trunk = Trunk::new(
            test_harness::plane::trunk_config()
                .with_segment_capacity(nz(16))
                .with_timed_capacity(nz(4))
                .with_sparse_capacity(nz(4))
                .with_event_capacity(nz(4))
                .with_part_capacity(nz(4)),
        );
        let config = config(ArchiveContainer::Fmp4, 2, periods(keep))
            .with_period_duration(Some(Duration::from_secs(u64::from(PER_PERIOD) * 2)));
        let mut recorder = recorder_of(root, "cam", config, &trunk);
        let init = InitGeneration::new(SegmentSeq::new(0), Bytes::from(vec![0x49u8; 64]));
        poll_fed(&mut recorder, Instant::ZERO, None, &[init]).expect("init");
        Self {
            writer: trunk.segment_writer().expect("writer"),
            recorder,
            _trunk: trunk,
            next: first,
        }
    }

    fn record(&mut self, count: u32) {
        for _ in 0..count {
            let at = u64::from(self.next) * 2_000_000_000;
            self.writer
                .publish_segment(segment_at(self.next, 100, at, false))
                .expect("publish");
            self.recorder
                .poll(Instant::from_nanos(at), None)
                .expect("poll");
            self.next += 1;
        }
    }
}

fn playlist(root: &Path, period: PeriodNum) -> std::path::PathBuf {
    root.join("cam").join(format!("p{period}.m3u8"))
}

fn damage(path: &Path) {
    let text = std::fs::read_to_string(path).expect("playlist");
    std::fs::write(path, text.replacen("#EXTINF:", "#EXTINF:bad", 2)).expect("damage");
}

#[test]
fn a_long_lived_reader_answers_as_a_fresh_one_whatever_happens_to_the_files() {
    let root = scratch("index-current");
    let archive = open(&root);
    answers_as_a_fresh_reader(&root, &archive, 3, "an absent archive");

    let mut recording = Recording::start(&root, 1, 6);
    for _ in 0..12 {
        recording.record(1);
        answers_as_a_fresh_reader(&root, &archive, recording.next + 1, "while recording");
    }
    recording.record(40);
    answers_as_a_fresh_reader(&root, &archive, recording.next + 1, "after pruning");
    let existing = archive.periods().expect("periods");
    assert!(existing.len() <= 7, "retention ran: {existing:?}");
    assert_eq!(archive.indexed_periods(), existing.len());

    let next = recording.next;
    drop(recording);
    let mut recording = Recording::start(&root, next + 7, 6);
    recording.record(8);
    let top = recording.next + 1;
    drop(recording);
    answers_as_a_fresh_reader(&root, &archive, top, "after a restart with a gap");

    let existing = archive.periods().expect("periods");
    let (middle, later) = (existing[2], existing[4]);
    let healthy = std::fs::read(playlist(&root, middle)).expect("playlist");
    damage(&playlist(&root, middle));
    let first = archive.find(SegmentSeq::new(0)).expect("find");
    assert_eq!(first, None, "the period was read: it does not hold 0");
    archive.scan().expect("scan");
    answers_as_a_fresh_reader(&root, &archive, top, "a damaged period");
    std::fs::remove_file(playlist(&root, later)).expect("remove");
    answers_as_a_fresh_reader(&root, &archive, top, "a period removed by hand");
    std::fs::write(playlist(&root, middle), healthy).expect("repair");
    answers_as_a_fresh_reader(&root, &archive, top, "a period repaired by hand");
    std::fs::remove_dir_all(root.join("cam")).expect("remove");
    answers_as_a_fresh_reader(&root, &archive, top, "the archive removed");
    assert_eq!(archive.indexed_periods(), 0);
}

#[test]
fn the_index_forgets_pruned_periods_without_a_listing_by_the_caller() {
    let root = scratch("index-bounded");
    let archive = open(&root);
    let mut recording = Recording::start(&root, 1, 3);
    let mut most = 0;
    for _ in 0..40 {
        recording.record(PER_PERIOD);
        let newest = open(&root).periods().expect("periods").pop().expect("one");
        archive.period_init(newest).expect("init").expect("fMP4");
        most = most.max(archive.indexed_periods());
    }
    assert!(most <= 9, "{most} entries for at most 4 periods");
}

struct Uris;

impl CatchupUris<u32> for Uris {
    fn segment(&self, seq: SegmentSeq, _duration: Duration) -> String {
        format!("seg-{seq}.m4s")
    }

    fn map(&self, init: InitRef<u32>) -> Option<String> {
        match init {
            InitRef::Archived { period, .. } => Some(format!("init-p{period}.mp4")),
            InitRef::Live(generation) => Some(format!("init-{generation}.mp4")),
            _ => None,
        }
    }
}

fn kind(discontinuity_sequence: u64) -> CatchupKind {
    CatchupKind::Live {
        removes_leading: true,
        discontinuity_sequence,
    }
}

fn planned(archive: &FsArchive, wanted: Option<Duration>, live: &[LiveSegment<u32>]) -> String {
    let mut survey = archive.survey(wanted).expect("survey");
    while archive.advance(&mut survey) {}
    let mut plan = archive.plan_catchup(survey, live, &Uris).expect("plan");
    let mut writer = CatchupWriter::new(&plan.summary, kind(plan.discontinuity_sequence));
    let mut text = writer.header().expect("header");
    for period in &plan.periods {
        let playlist = archive.period_in_passing(*period).expect("period");
        let chunk = plan.fold.archived::<u32>(&playlist.segments);
        text.push_str(&writer.chunk(&chunk, &Uris).expect("chunk"));
    }
    let tail = plan.fold.live(live);
    text.push_str(&writer.chunk(&tail, &Uris).expect("tail"));
    text.push_str(&writer.end().expect("end"));
    text
}

fn rendered(archive: &FsArchive, wanted: Option<Duration>, live: &[LiveSegment<u32>]) -> String {
    let scan = archive.scan_tail(wanted).expect("scan");
    let windowed = window(&merge(&scan.segments, live), wanted);
    let discontinuities = scan.leading_discontinuities + windowed.dropped_discontinuities;
    render_catchup(&windowed.segments, &Uris, kind(discontinuities)).expect("render")
}

#[test]
fn a_planned_playlist_is_the_rendered_one_for_every_window() {
    let root = scratch("index-plan");
    let duration = |seq: u32| Duration::from_millis(1500 + u64::from(seq % 4) * 250);
    write_long(&root, "cam", &[(1, 17), (21, 12), (33, 3)], 5, duration);
    let archive = open(&root);
    assert!(archive.periods().expect("periods").len() >= 7);
    let live = |from: u32, count: u32| -> Vec<LiveSegment<u32>> {
        (from..from + count)
            .map(|seq| LiveSegment::new(SegmentSeq::new(seq), duration(seq), seq / 40))
            .collect()
    };
    for live in [live(0, 0), live(30, 4), live(34, 9), live(38, 6)] {
        assert_eq!(
            planned(&archive, None, &live),
            rendered(&archive, None, &live)
        );
        for millis in (250..90_000).step_by(250) {
            let wanted = Some(Duration::from_millis(millis));
            assert_eq!(
                planned(&archive, wanted, &live),
                rendered(&archive, wanted, &live),
                "{millis} ms, {} live",
                live.len()
            );
        }
    }
}

#[test]
fn whole_second_segments_keep_their_playlist_version() {
    let root = scratch("index-version");
    write_long(&root, "cam", &[(1, 12)], 5, |_| Duration::from_secs(2));
    let archive = open(&root);
    assert_eq!(planned(&archive, None, &[]), rendered(&archive, None, &[]));
}

#[test]
fn a_number_two_periods_claim_is_listed_once() {
    let root = scratch("index-overlap");
    let duration = |_| Duration::from_secs(2);
    write_long(&root, "cam", &[(1, 10)], 5, duration);
    write_long(&root, "other", &[(8, 9)], 9, duration);
    let moved = |name: &str| {
        let text = std::fs::read_to_string(root.join("other").join("p0.m3u8")).expect("playlist");
        let text = text
            .replace("p0.m4s", &format!("{name}.m4s"))
            .replace("PERIOD=0", "PERIOD=2");
        std::fs::write(root.join("cam").join(format!("{name}.m3u8")), text).expect("playlist");
        std::fs::copy(
            root.join("other").join("p0.m4s"),
            root.join("cam").join(format!("{name}.m4s")),
        )
        .expect("media");
    };
    moved("p2");
    let archive = open(&root);
    let scan = archive.scan().expect("scan");
    assert_eq!(scan.conflicts.len(), 3, "{:?}", scan.unreadable);
    for wanted in [None, Some(3), Some(9), Some(13), Some(21), Some(400)] {
        let wanted = wanted.map(Duration::from_secs);
        assert_eq!(
            planned(&archive, wanted, &[]),
            rendered(&archive, wanted, &[]),
            "{wanted:?}"
        );
    }
    let mut survey = archive.survey(None).expect("survey");
    while archive.advance(&mut survey) {}
    let plan = archive.plan_catchup(survey, &[], &Uris).expect("plan");
    assert_eq!(plan.conflicts.len(), 1);
    assert_eq!(plan.conflicts[0].seq, SegmentSeq::new(8));
}

/// Write the playlist as a response does, dropping each chunk once it is
/// made: how many segments it lists and the most bytes held meanwhile.
fn write_playlist(archive: &FsArchive, wanted: Duration) -> (usize, usize) {
    crate::Counting::reset_peak();
    let entry = crate::Counting::live();
    let mut survey = archive.survey(Some(wanted)).expect("survey");
    while archive.advance(&mut survey) {}
    let mut plan = archive.plan_catchup(survey, &[], &Uris).expect("plan");
    let mut writer = CatchupWriter::new(&plan.summary, kind(plan.discontinuity_sequence));
    let mut listed = 0;
    for period in &plan.periods {
        let playlist = archive.period_in_passing(*period).expect("period");
        let chunk = plan.fold.archived::<u32>(&playlist.segments);
        let text = writer.chunk(&chunk, &Uris).expect("chunk");
        listed += text.matches("#EXTINF").count();
    }
    (listed, crate::Counting::peak() - entry)
}

#[test]
fn a_window_does_not_decide_the_memory_of_a_request() {
    const PERIODS: u32 = 60;
    const PER_PERIOD: u32 = 60;
    const PER_COVERED_PERIOD: usize = 1024;
    let root = scratch("index-memory");
    let segment = Duration::from_secs(2);
    let run = [(1, PERIODS * PER_PERIOD)];
    write_long(&root, "cam", &run, u64::from(PER_PERIOD), |_| segment);
    let archive = FsArchive::open(
        &root,
        &ArchiveName::new("cam").expect("name"),
        ArchiveContainer::Fmp4,
        crate::support::CACHE.with_segments(0),
    );
    archive.scan().expect("scan");

    let (short, short_peak) = write_playlist(&archive, segment * (3 * PER_PERIOD));
    let (whole, whole_peak) = write_playlist(&archive, Duration::MAX);
    assert_eq!(whole, (PERIODS * PER_PERIOD) as usize);
    assert!(short < whole / 10, "{short} of {whole} listed");
    assert!(
        whole_peak <= short_peak + PERIODS as usize * PER_COVERED_PERIOD,
        "{whole_peak} bytes held for the whole archive, {short_peak} for three periods"
    );
}
