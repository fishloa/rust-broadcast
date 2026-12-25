use std::time::Duration;

use broadcast_core::stage;
use bytes::Bytes;
use dvb_si::descriptors::DescriptorLoop;
use dvb_si::epg::{PresentEventChange, PresentEventTracker};
use dvb_si::tables::RunningStatus;
use dvb_si::tables::SectionVersion;
use dvb_si::tables::eit::{EitEvent, EitKind, EitSection};
use media_plane::ids::SegmentSeq;
use media_plane::trunk::SegmentEntry;

#[cfg(feature = "fs")]
pub fn scratch(tag: &str) -> test_fixtures::process::Scratch {
    test_fixtures::process::scratch_dir(&format!("dvr-runtime-{tag}"))
}

fn short_event(name: &str) -> Vec<u8> {
    let mut bytes = Vec::new();
    bytes.push(0x4Du8);
    let name = name.as_bytes();
    bytes.push((3 + 1 + name.len() + 1) as u8);
    bytes.extend_from_slice(b"eng");
    bytes.push(name.len() as u8);
    bytes.extend_from_slice(name);
    bytes.push(0);
    bytes
}

pub fn present_event(
    tracker: &mut PresentEventTracker,
    service: u16,
    event: u16,
    title: &str,
    start: jiff::Timestamp,
    duration: Duration,
) -> PresentEventChange {
    let descriptors = short_event(title);
    let mut eit_event = EitEvent::new(
        event,
        [0; 5],
        [0; 3],
        RunningStatus::Running,
        false,
        DescriptorLoop::new(&descriptors),
    );
    eit_event.set_start_time(start).expect("start time");
    eit_event.set_duration(duration).expect("duration");
    let section = EitSection::new(
        EitKind::PresentFollowingActual,
        0x4E,
        service,
        SectionVersion::new(0, true, 0, 0),
        1,
        1,
        0,
        0x4E,
        vec![eit_event],
    );
    tracker.on_section(&section).expect("a present event")
}

pub fn segment_at(seq: u32, len: usize, at_ns: u64, discontinuous: bool) -> SegmentEntry {
    SegmentEntry::new(
        Bytes::from(vec![0xABu8; len]),
        SegmentSeq::new(seq),
        Duration::from_secs(2),
        stage::Instant::from_nanos(at_ns),
        discontinuous,
    )
}

/// Queue `inits` on the recorder's feed, then poll it.
#[cfg(feature = "fs")]
pub fn poll_fed(
    recorder: &mut dvr_runtime::fs::FsRecorder,
    now: stage::Instant,
    wall: Option<jiff::Timestamp>,
    inits: &[dvr_runtime::writer::InitGeneration],
) -> Result<(), dvr_runtime::fs::FsError> {
    for generation in inits {
        recorder
            .feed()
            .on_init(generation.first_seq, generation.init.clone());
    }
    recorder.poll(now, wall)
}

/// The parsed-playlist cache bounds the tests read archives under.
#[cfg(feature = "fs")]
pub const CACHE: dvr_runtime::fs::CacheLimits =
    dvr_runtime::fs::CacheLimits::for_profile(broadcast_core::Profile::Headend)
        .with_entries(4096)
        .with_segments(65_536)
        .with_playlist(
            broadcast_hls::limits::Limits::for_profile(broadcast_core::Profile::Headend)
                .with_max_playlist_bytes(4 << 20)
                .with_max_segments(1_000_000)
                .with_max_segment_bytes(64 << 20),
        );

pub fn ts_at(secs: u64) -> jiff::Timestamp {
    jiff::Timestamp::from_second(1_716_055_200 + i64::try_from(secs).expect("secs fit"))
        .expect("timestamp")
}

use dvr_runtime::writer::{PlanOutcome, Step, StoreOp, WriterEvent};
use dvr_runtime::{ArchiveConfig, ArchiveContainer, ArchiveWriter, RetentionLimits};

pub fn config(
    container: ArchiveContainer,
    target_secs: u64,
    retention: RetentionLimits,
) -> ArchiveConfig {
    ArchiveConfig::for_profile(
        broadcast_core::Profile::Headend,
        container,
        Duration::from_secs(target_secs),
    )
    .with_retention(retention)
    .with_store_retries(3)
    .with_max_queued_inits(std::num::NonZeroUsize::MAX)
    .with_max_playlist_bytes(test_harness::limits::hls().max_playlist_bytes)
    .with_period_duration(Some(Duration::from_secs(86400)))
}

pub fn periods(n: usize) -> RetentionLimits {
    RetentionLimits::unlimited().with_periods(std::num::NonZeroUsize::new(n).expect("nonzero"))
}

pub fn bytes_limit(n: u64) -> RetentionLimits {
    RetentionLimits::unlimited().with_bytes(std::num::NonZeroU64::new(n).expect("nonzero"))
}

pub fn plan(step: Step) -> dvr_runtime::writer::Plan {
    match step {
        Step::Execute(plan) => plan,
        other => panic!("expected a plan, got {other:?}"),
    }
}

pub fn events(writer: &mut ArchiveWriter) -> Vec<WriterEvent> {
    std::iter::from_fn(|| writer.poll_event()).collect()
}

pub fn playlist_text(ops: &[StoreOp]) -> String {
    let mut text = String::new();
    for op in ops {
        match op {
            StoreOp::CreatePlaylist { text: body, .. }
            | StoreOp::AppendPlaylist { text: body, .. } => text.push_str(body),
            _ => {}
        }
    }
    text
}

pub fn append_playlist_index(ops: &[StoreOp]) -> usize {
    ops.iter()
        .position(|op| matches!(op, StoreOp::AppendPlaylist { .. }))
        .expect("an append")
}

pub fn opened_events(
    events: &[WriterEvent],
) -> Vec<(dvr_runtime::PeriodNum, dvr_runtime::RollReason)> {
    events
        .iter()
        .filter_map(|event| match event {
            WriterEvent::PeriodOpened { period, reason } => Some((*period, *reason)),
            _ => None,
        })
        .collect()
}

pub fn evicted(events: &[WriterEvent]) -> Vec<dvr_runtime::PeriodNum> {
    events
        .iter()
        .filter_map(|event| match event {
            WriterEvent::Evicted { period } => Some(*period),
            _ => None,
        })
        .collect()
}

pub fn step_item(
    writer: &mut ArchiveWriter,
    now: stage::Instant,
    wall: Option<jiff::Timestamp>,
    item: media_plane::trunk::SegmentCursorItem,
) -> (dvr_runtime::writer::Plan, Vec<StoreOp>) {
    let step = writer.on_item(now, wall, &item).expect("on_item");
    let plan = plan(step);
    let ops = plan.ops.clone();
    writer
        .complete(plan.id, PlanOutcome::Done)
        .expect("complete");
    (plan, ops)
}

pub fn step_item_fail(
    writer: &mut ArchiveWriter,
    now: stage::Instant,
    wall: Option<jiff::Timestamp>,
    item: media_plane::trunk::SegmentCursorItem,
    at_op: usize,
    failure: dvr_runtime::writer::StoreFailure,
) -> (dvr_runtime::writer::Plan, Vec<StoreOp>) {
    let step = writer.on_item(now, wall, &item).expect("on_item");
    let plan = plan(step);
    let ops = plan.ops.clone();
    writer
        .complete(plan.id, PlanOutcome::Failed { at_op, failure })
        .expect("complete");
    (plan, ops)
}

/// Retry a recorder open only when the directory lock is briefly still held
/// after its previous owner was dropped: a process the host spawned can keep
/// the lock file shared for a moment after the lock is released. Every other
/// error, and `Locked` past the bounded window, is returned at once.
#[cfg(feature = "fs")]
pub fn retry_locked_recorder(
    mut open: impl FnMut() -> Result<dvr_runtime::fs::FsRecorder, dvr_runtime::fs::FsError>,
) -> Result<dvr_runtime::fs::FsRecorder, dvr_runtime::fs::FsError> {
    const ATTEMPTS: usize = 50;
    const PAUSE: Duration = Duration::from_millis(20);
    for _ in 0..ATTEMPTS.saturating_sub(1) {
        match open() {
            Ok(recorder) => return Ok(recorder),
            Err(dvr_runtime::fs::FsError::Locked { .. }) => std::thread::sleep(PAUSE),
            Err(other) => return Err(other),
        }
    }
    open()
}

/// Open a recorder on a directory a previous run used, retrying a `Locked`
/// refusal for a bounded window: a released lock file can still be shared for
/// a moment by a process the host spawned (`RecorderSlot::take_over` documents
/// the same window), so a host that restarts a route retries rather than
/// failing. `Locked` stays an error past the window.
#[cfg(feature = "fs")]
pub fn recorder_of(
    root: &std::path::Path,
    name: &str,
    config: dvr_runtime::ArchiveConfig,
    trunk: &std::sync::Arc<media_plane::trunk::Trunk>,
) -> dvr_runtime::fs::FsRecorder {
    retry_locked_recorder(|| {
        dvr_runtime::fs::FsRecorder::new(
            root,
            dvr_runtime::ArchiveName::new(name).expect("name"),
            config.clone(),
            trunk,
        )
    })
    .unwrap_or_else(|error| panic!("recorder: {error}"))
}

/// Record `count` consecutive segments numbered from `first_seq` into the
/// archive `name` under `root`, one period per segment (a one-second period
/// cap against two-second segments), through the crate's own recorder. The
/// recorder is dropped on return, so its lock is released.
#[cfg(feature = "fs")]
pub fn write_archive(
    root: &std::path::Path,
    name: &str,
    container: dvr_runtime::ArchiveContainer,
    first_seq: u32,
    count: u32,
) {
    use dvr_runtime::writer::InitGeneration;
    use media_plane::trunk::Trunk;

    let capacity = std::num::NonZeroUsize::new(16).expect("nonzero");
    let trunk = Trunk::new(
        test_harness::plane::trunk_config()
            .with_segment_capacity(capacity)
            .with_timed_capacity(capacity)
            .with_sparse_capacity(capacity)
            .with_event_capacity(capacity)
            .with_part_capacity(capacity),
    );
    let writer = trunk.segment_writer().expect("writer");
    let config =
        config(container, 2, periods(1000)).with_period_duration(Some(Duration::from_secs(1)));
    let mut recorder = recorder_of(root, name, config, &trunk);
    let inits = [InitGeneration::new(
        SegmentSeq::new(first_seq),
        Bytes::from(vec![0x49u8; 64]),
    )];
    let inits: &[InitGeneration] = match container {
        dvr_runtime::ArchiveContainer::Fmp4 => &inits,
        _ => &[],
    };
    for i in 0..count {
        let at = u64::from(i) * 2_000_000_000;
        writer
            .publish_segment(segment_at(first_seq + i, 100, at, false))
            .expect("publish");
        crate::support::poll_fed(&mut recorder, stage::Instant::from_nanos(at), None, inits)
            .expect("poll");
    }
}

/// The programme-tracking bounds the tests use: large explicit values.
pub fn programme(service_id: u16) -> dvr_runtime::ProgrammeService {
    dvr_runtime::ProgrammeService::new(
        service_id,
        std::num::NonZeroUsize::MAX,
        std::num::NonZeroUsize::MAX,
        mpeg_ts::resync::ResyncConfig::standard()
            .with_confirmations(
                std::num::NonZeroUsize::MIN.saturating_add(mpeg_ts::resync::LOCK_CONFIRMATIONS - 1),
            )
            .with_strides(&mpeg_ts::resync::PacketStride::ALL)
            .with_unlocked(mpeg_ts::resync::Unlocked::KeepWindow),
    )
}

/// Write the archive `name` with the sans-IO writer and no file sync:
/// `runs` of (first sequence number, segment count), a new period every
/// `per_period` segments, each segment's duration given by `duration`.
#[cfg(feature = "fs")]
pub fn write_long(
    root: &std::path::Path,
    name: &str,
    runs: &[(u32, u32)],
    per_period: u64,
    duration: impl Fn(u32) -> Duration,
) {
    use dvr_runtime::layout;
    use std::io::Write;

    let dir = root.join(name);
    std::fs::create_dir_all(&dir).expect("archive directory");
    let config = config(ArchiveContainer::Fmp4, 2, periods(100_000))
        .with_period_duration(Some(Duration::from_secs(per_period * 2)));
    let mut writer = ArchiveWriter::new(config).expect("writer");
    writer
        .on_inits(&[dvr_runtime::writer::InitGeneration::new(
            SegmentSeq::new(0),
            Bytes::from(fragment(b"moov", 64)),
        )])
        .expect("init");
    let body = Bytes::from([fragment(b"moof", 16), fragment(b"mdat", 48)].concat());
    let mut files = std::collections::BTreeMap::new();
    let mut at = stage::Instant::ZERO;
    for seq in runs.iter().flat_map(|(first, count)| *first..first + count) {
        let item = media_plane::trunk::SegmentCursorItem::Segment(SegmentEntry::new(
            body.clone(),
            SegmentSeq::new(seq),
            duration(seq),
            at,
            false,
        ));
        for input in [None, Some(&item)] {
            let step = match input {
                None => writer.on_tick(at),
                Some(item) => writer.on_item(at, None, item),
            };
            let Step::Execute(plan) = step.expect("step") else {
                continue;
            };
            for op in &plan.ops {
                let (file, bytes) = match op {
                    StoreOp::AppendData { period, bytes, .. } => (
                        layout::media_file_name(*period, ArchiveContainer::Fmp4),
                        bytes.as_ref(),
                    ),
                    StoreOp::CreatePlaylist { period, text }
                    | StoreOp::AppendPlaylist { period, text, .. } => {
                        (layout::playlist_file_name(*period), text.as_bytes())
                    }
                    _ => continue,
                };
                files
                    .entry(file.clone())
                    .or_insert_with(|| {
                        let file = std::fs::File::create(dir.join(file)).expect("file");
                        std::io::BufWriter::new(file)
                    })
                    .write_all(bytes)
                    .expect("write");
            }
            writer
                .complete(plan.id, PlanOutcome::Done)
                .expect("complete");
        }
        at = at.saturating_add(Duration::from_secs(2));
    }
}

#[cfg(feature = "fs")]
fn fragment(kind: &[u8; 4], len: u32) -> Vec<u8> {
    let mut bytes = len.to_be_bytes().to_vec();
    bytes.extend_from_slice(kind);
    bytes.resize(len as usize, 0);
    bytes
}
