//! The blocking `std::fs` adapter: [`FsRecorder`] executes the writer's plans
//! synchronously, and [`FsArchive`] reads archived periods with its own
//! bounded, per-archive parsed-playlist cache.
//!
//! Everything here blocks. A host on an async runtime must run it on a
//! blocking pool, as `multimux` does; the crate core never does I/O.

use std::collections::BTreeMap;
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, SystemTime};

mod catchup;
mod floor;
mod index;

pub use catchup::{CatchupPlan, CatchupSurvey};
pub use floor::{FloorBasis, FloorRepair, SeqFloor};
use index::{Cache, Contents, Demand, Known, Reach, Stamp};

use broadcast_common::bounded::{BoundedReadError, Limit, read_file_bounded};
use broadcast_core::range::ByteRange;
use broadcast_core::stage::Instant;
use bytes::Bytes;
use media_plane::ids::SegmentSeq;
use media_plane::trunk::{SegmentCursor, SegmentCursorItem, SegmentEntry, Trunk};

use crate::feed::RecorderFeed;
use crate::layout::{self, ArchiveFile, ProgramArchive, SeedFile};
use crate::read::{
    ArchiveScan, ArchivedSegment, PeriodPlaylist, PlaylistError, ReadError, SeqConflict,
    checked_range, parse_period_playlist,
};
use crate::recover::{BOX_HEADER_MAX, Fmp4Scan, RecoverError, RecoveredBox, ScanStep};
use crate::writer::{
    ArchiveWriter, InitGeneration, Plan, PlanOutcome, Step, StoreFailure, StoreOp,
};
use crate::{
    ArchiveConfig, ArchiveContainer, ArchiveError, ArchiveName, ConfigError, PeriodNum, WriterEvent,
};

/// Embedded: a few playlists on a small device. Provisional until measured (#4834): an archive write would exercise it.
const CACHE_ENTRIES_EMBEDDED: usize = 8;
/// Device: one service's recent periods.
const CACHE_ENTRIES_DEVICE: usize = 32;
/// Server: several programs' periods.
const CACHE_ENTRIES_SERVER: usize = 256;
/// Headend: a whole multiplex's periods.
const CACHE_ENTRIES_HEADEND: usize = 1024;

/// Embedded: a small segment index. Provisional until measured (#4834): an archive write would exercise it.
const CACHE_SEGMENTS_EMBEDDED: usize = 4096;
/// Device: one service's segments.
const CACHE_SEGMENTS_DEVICE: usize = 16 << 10;
/// Server: several programs' segments.
const CACHE_SEGMENTS_SERVER: usize = 64 << 10;
/// Headend: a whole multiplex's segments.
const CACHE_SEGMENTS_HEADEND: usize = 1 << 20;
/// Every profile: the old Headend playlist ceiling, 64 MiB, a non-media hostile-input bound (#4809).
const CACHE_PLAYLIST_BYTES: usize = 64 << 20;

/// Embedded: few segments in a small playlist. Provisional until measured (#4834): an archive write would exercise it.
const CACHE_PLAYLIST_SEGMENTS_EMBEDDED: usize = 4096;
/// Device: one service's playlist.
const CACHE_PLAYLIST_SEGMENTS_DEVICE: usize = 64 << 10;
/// Server: a long DVR playlist.
const CACHE_PLAYLIST_SEGMENTS_SERVER: usize = 1 << 20;
/// Headend: the longest playlist carried.
const CACHE_PLAYLIST_SEGMENTS_HEADEND: usize = 4 << 20;

/// How much of a playlist is read to learn its first sequence number: room
/// for the header and the first record.
const PLAYLIST_HEAD_BYTES: usize = 4 << 10;

/// The caller's bounds on one [`FsArchive`]'s parsed-playlist cache. While
/// either is exceeded a playlist is dropped: the least recently used of those
/// no request came back to sooner than a walk over the archive would, then of
/// the others. Beside
/// the cache the archive keeps an index of a fixed size for every period that
/// exists.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct CacheLimits {
    /// Most parsed period playlists cached.
    pub entries: usize,
    /// Most segments all cached playlists hold in total.
    pub segments: usize,
    /// The bounds a period playlist is read and parsed under.
    pub playlist: broadcast_hls::limits::Limits,
}

impl CacheLimits {
    /// The [`broadcast_core::Profile`] preset: every field is a documented constant of
    /// this module, replaceable through its `with_*` setter.
    #[must_use]
    pub const fn for_profile(profile: broadcast_core::Profile) -> Self {
        Self {
            entries: profile.select(
                CACHE_ENTRIES_EMBEDDED,
                CACHE_ENTRIES_DEVICE,
                CACHE_ENTRIES_SERVER,
                CACHE_ENTRIES_HEADEND,
            ),
            segments: profile.select(
                CACHE_SEGMENTS_EMBEDDED,
                CACHE_SEGMENTS_DEVICE,
                CACHE_SEGMENTS_SERVER,
                CACHE_SEGMENTS_HEADEND,
            ),
            playlist: broadcast_hls::limits::Limits::for_profile(profile)
                .with_max_playlist_bytes(CACHE_PLAYLIST_BYTES)
                .with_max_segments(profile.select(
                    CACHE_PLAYLIST_SEGMENTS_EMBEDDED,
                    CACHE_PLAYLIST_SEGMENTS_DEVICE,
                    CACHE_PLAYLIST_SEGMENTS_SERVER,
                    CACHE_PLAYLIST_SEGMENTS_HEADEND,
                ))
                .with_max_segment_bytes(broadcast_core::units::UNIT_BYTES_4K),
        }
    }

    /// Replace [`Self::entries`].
    #[must_use]
    pub const fn with_entries(mut self, entries: usize) -> Self {
        self.entries = entries;
        self
    }

    /// Replace [`Self::segments`].
    #[must_use]
    pub const fn with_segments(mut self, segments: usize) -> Self {
        self.segments = segments;
        self
    }

    /// Replace [`Self::playlist`].
    #[must_use]
    pub const fn with_playlist(mut self, playlist: broadcast_hls::limits::Limits) -> Self {
        self.playlist = playlist;
        self
    }
}

/// An `fs`-adapter failure.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum FsError {
    /// The writer rejected the input.
    #[error(transparent)]
    Archive(#[from] ArchiveError),
    /// A storage operation failed.
    #[error("{op} {}: {source}", path.display())]
    #[non_exhaustive]
    Io {
        /// The operation that failed.
        op: crate::writer::StoreOpKind,
        /// The file or directory it was working on.
        path: PathBuf,
        /// The underlying error.
        #[source]
        source: std::io::Error,
    },
    /// A programme change's period roll failed; it is retried by the next
    /// poll.
    #[error("programme roll failed: {source}")]
    #[non_exhaustive]
    Programme {
        /// What stopped the roll.
        #[source]
        source: Box<FsError>,
    },
    /// Another recorder holds the archive directory's single-writer lock.
    /// A child process the host spawns at the moment a predecessor releases
    /// the lock can share its open file description briefly, so a drop-then-new
    /// restart must retry this error, or use [`RecorderSlot::take_over`], which
    /// never releases the lock.
    #[error("archive directory {} is locked by another recorder", path.display())]
    #[non_exhaustive]
    Locked {
        /// The lock file that is held.
        path: PathBuf,
    },
    /// The same failure shared with an immediate caller, without rebuilding
    /// an I/O error and losing its OS error code.
    #[error("{0}")]
    Shared(Arc<FsError>),
}

fn path_of(dir: &Path, op: &StoreOp, container: ArchiveContainer) -> PathBuf {
    match op {
        StoreOp::CreateDir => dir.to_path_buf(),
        StoreOp::CreateData { period }
        | StoreOp::AppendData { period, .. }
        | StoreOp::SyncData { period } => dir.join(layout::media_file_name(*period, container)),
        StoreOp::CreatePlaylist { period, .. } | StoreOp::AppendPlaylist { period, .. } => {
            dir.join(layout::playlist_file_name(*period))
        }
        StoreOp::Remove { file } => dir.join(layout::file_name(*file, container)),
    }
}

fn io_error(path: PathBuf, op: crate::writer::StoreOpKind, source: std::io::Error) -> FsError {
    FsError::Io { op, path, source }
}

/// The blocking archive recorder: one [`ArchiveWriter`], one pinning
/// [`SegmentCursor`] on the Trunk, the archive's directory, and the
/// [`RecorderFeed`] the ingest side queues inits and EIT bytes on.
///
/// [`Self::poll`] is the only driver: every disk write, the period roll a
/// programme change causes included, happens there. `FsRecorder` does not
/// implement `media_plane::egress::SegmentEgress`: that trait hands over one
/// cursor item with no monotonic time, no wall time and no fMP4 init
/// generations, so a period could never roll on `period_duration` (and
/// periods-only retention would never evict) and an fMP4 archive would drop
/// every segment as arriving before its init.
///
/// ```compile_fail
/// fn egress<E: media_plane::egress::SegmentEgress>() {}
/// egress::<dvr_runtime::fs::FsRecorder>();
/// ```
pub struct FsRecorder {
    writer: ArchiveWriter,
    cursor: SegmentCursor,
    backlog: Option<SegmentCursor>,
    last_seen: Option<SegmentSeq>,
    trunk: Arc<Trunk>,
    dir: PathBuf,
    _lock: File,
    feed: RecorderFeed,
    container: ArchiveContainer,
    retry: Option<(SegmentCursorItem, u8)>,
    programme_retry: Option<dvb_si::epg::PresentEventChange>,
    stalled: bool,
    init_fed: bool,
    wall_anchor: Option<(Instant, jiff::Timestamp)>,
    store_retries: u8,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Execution {
    /// The input is durable (or produced no plan); never retry it.
    Consumed,
    /// The plan failed before its record landed; the input must be retried.
    Retry,
}

impl FsRecorder {
    /// Create a recorder for the archive `name` under `root`, adopt the
    /// periods already on disk, and pin a segment cursor on `trunk` with the
    /// configured overrun policy. The recorder gets a feed of its own
    /// ([`Self::feed`]) tracking `config.programme_service`.
    ///
    /// The directory is created if absent and guarded by an exclusive advisory
    /// lock on [`layout::LOCK_FILE_NAME`] (`File::try_lock`), held until the
    /// recorder drops. The kernel releases it when the process exits or
    /// crashes, so there is no stale-lock state to reason about. A child
    /// process the host spawns just as a predecessor drops the recorder can
    /// share the open file description until it execs, so a host restarting
    /// with drop-then-new must retry [`FsError::Locked`], or use
    /// [`RecorderSlot::take_over`], which hands the lock over without releasing
    /// it. The lock file is never an archive file: it is not listed, scanned or
    /// evicted.
    ///
    /// `config.seq_offset` must put this run's archive sequence numbers
    /// (Trunk sequence plus offset) above [`FsArchive::seq_floor`] of the
    /// archive being resumed. A run that restarts at lower numbers collides
    /// with archived sequences: [`FsArchive::scan`] keeps the earlier period's
    /// record and reports each later claim in `ArchiveScan::conflicts`, so the
    /// colliding segments are hidden from readers (never silently lost on
    /// disk).
    ///
    /// Stale `.pN.m3u8.tmp` files from a crash between the temp write and the
    /// rename are removed and reported as
    /// [`WriterEvent::StaleTempPlaylistRemoved`].
    ///
    /// # Errors
    ///
    /// [`FsError::Archive`] for an invalid configuration or exhausted period
    /// numbers; [`FsError::Locked`] when another recorder holds the directory
    /// or a child spawned during a predecessor's release still shares its open
    /// file description (retry, or use [`RecorderSlot::take_over`]);
    /// [`FsError::Io`] when the directory cannot be created,
    /// locked or listed (a permission error is surfaced, never read as an
    /// empty archive).
    pub fn new(
        root: &Path,
        name: ArchiveName,
        config: ArchiveConfig,
        trunk: &Arc<Trunk>,
    ) -> Result<Self, FsError> {
        let feed = RecorderFeed::new(config.programme_service, config.max_queued_inits);
        let dir = layout::route_dir(root, &name);
        let lock = lock_dir(&dir)?;
        Self::open(dir, lock, config, trunk, feed, None).map_err(|(error, _)| error)
    }

    /// The recorder of a new run on this recorder's archive, keeping this
    /// recorder's directory lock: it is never released in between, so a
    /// process the host spawns at that moment cannot briefly share it and
    /// refuse the new run. The archive is re-seeded, so the new run opens a
    /// new period. On an error the lock is dropped.
    fn succeed(
        self,
        config: ArchiveConfig,
        trunk: &Arc<Trunk>,
        feed: RecorderFeed,
        backlog: Option<SegmentCursor>,
    ) -> Result<Self, (FsError, Option<SegmentCursor>)> {
        let Self { dir, _lock, .. } = self;
        Self::open(dir, _lock, config, trunk, feed, backlog)
    }

    /// Seed the writer from the directory and pin the recording cursor now.
    /// `backlog`, a non-pinning cursor taken earlier, is drained first, so a
    /// segment that closed before the pin is still archived while the live
    /// ring holds it; one it already evicted is a counted gap.
    fn open(
        dir: PathBuf,
        lock: File,
        config: ArchiveConfig,
        trunk: &Arc<Trunk>,
        feed: RecorderFeed,
        mut backlog: Option<SegmentCursor>,
    ) -> Result<Self, (FsError, Option<SegmentCursor>)> {
        let open = || -> Result<Self, FsError> {
            let container = config.container;
            let overrun = config.overrun;
            let store_retries = config.store_retries;
            let (existing, stale_temps) = list_archive(&dir, container)?;
            let tracks_programme = config.programme_service.is_some();
            let mut writer = ArchiveWriter::new(config)?;
            writer.seed(&existing)?;
            writer.note_stale_temp_playlists(&stale_temps)?;
            let history = feed.take_history();
            let init_fed = !history.is_empty();
            if init_fed {
                writer.on_inits(&history)?;
            }
            let programme_retry = if tracks_programme {
                feed.programme()
                    .map(dvb_si::epg::PresentEventChange::Baseline)
            } else {
                None
            };
            Ok(Self {
                writer,
                cursor: trunk.pin_segments(overrun),
                backlog: backlog.take(),
                last_seen: None,
                trunk: Arc::clone(trunk),
                dir,
                _lock: lock,
                feed,
                container,
                retry: None,
                programme_retry,
                stalled: false,
                init_fed,
                wall_anchor: None,
                store_retries,
            })
        };
        open().map_err(|error| (error, backlog.take()))
    }

    /// The handle the ingest side feeds this recorder through.
    #[must_use]
    pub fn feed(&self) -> &RecorderFeed {
        &self.feed
    }

    /// A cheap "is there anything to do" check: a closed segment this
    /// recorder has not archived (`latest_closed` is the Trunk's newest), an
    /// init or programme change waiting on the feed, or a retry. When this is
    /// `false` the host can skip the poll entirely.
    #[must_use]
    pub fn needs_poll(&self, latest_closed: Option<SegmentSeq>) -> bool {
        self.retry.is_some()
            || self.programme_retry.is_some()
            || self.feed.has_input()
            || self
                .writer
                .needs_poll(latest_closed, self.feed.current_init().as_deref())
    }

    /// Take what the feed queued, act on a programme change, and drain the
    /// cursor, executing every plan the writer produces. Blocking.
    ///
    /// `now` is the caller's monotonic clock (period age). `now_wall` is the
    /// wall-clock time now; the first poll that sees a closed segment
    /// anchors the Trunk timeline to it at the end of the newest closed
    /// segment, and every archived segment's `EXT-X-PROGRAM-DATE-TIME` is
    /// placed from that anchor by its timeline position, so a backlog drained
    /// by a recorder that started late keeps the times its segments closed
    /// at. With `None` no segment carries a wall-clock time (and a
    /// configuration that tracks programmes rejects every segment).
    ///
    /// A store failure that leaves its record uncommitted keeps that item and
    /// retries it on the next poll ([`ArchiveConfig::store_retries`] times);
    /// after the budget it
    /// is dropped as a counted gap and a [`WriterEvent::Gap`] is emitted. An
    /// I/O error is still returned once so the caller can log it; the item
    /// stays queued. A failure after the record landed consumes the input and
    /// is not retried. A programme roll that fails is kept and retried by the
    /// next poll (a newer change replaces it) and reported as
    /// [`FsError::Programme`].
    ///
    /// # Errors
    ///
    /// [`FsError::Archive`] when the writer rejects an input; [`FsError::Io`]
    /// for a store failure (the input is retained for the next poll);
    /// [`FsError::Programme`] when the programme roll failed.
    pub fn poll(&mut self, now: Instant, now_wall: Option<jiff::Timestamp>) -> Result<(), FsError> {
        self.stalled = false;
        self.writer
            .set_latest_closed(self.trunk.last_closed_segment());
        let taken = self.feed.take();
        self.writer.note_inits_dropped(taken.inits_dropped);
        if let Some(last) = self.trunk.last_closed_segment() {
            let held = u32::try_from(self.trunk.segment_len()).unwrap_or(u32::MAX);
            self.feed
                .prune_history(SegmentSeq::new(last.value().saturating_sub(held)));
        }
        self.feed_inits(taken.inits, taken.current_init)?;
        if self.wall_anchor.is_none()
            && let Some(wall) = now_wall
            && let Some(end) = self.trunk.last_closed_segment_end()
        {
            self.wall_anchor = Some((end, wall));
        }
        let tick = self.writer.on_tick(now)?;
        let _ = self.handle_step(tick)?;
        let retry = self.programme_retry.take();
        if let Some(change) = taken.change.or(retry) {
            self.apply_programme(change)?;
        }
        if let Some((item, attempts)) = self.retry.take() {
            match self.process(&item, now) {
                Ok(Execution::Consumed) => {}
                Ok(Execution::Retry) => {
                    self.schedule_retry(item, attempts.saturating_add(1), now)?;
                    self.stalled = true;
                    return Ok(());
                }
                Err(error) => {
                    self.schedule_retry(item, attempts.saturating_add(1), now)?;
                    return Err(error);
                }
            }
        }
        while let Some(item) = self.next_item() {
            match self.process(&item, now) {
                Ok(Execution::Consumed) => {}
                Ok(Execution::Retry) => {
                    self.schedule_retry(item, 1, now)?;
                    self.stalled = true;
                    break;
                }
                Err(error) => {
                    self.schedule_retry(item, 1, now)?;
                    return Err(error);
                }
            }
        }
        Ok(())
    }

    /// The next queued writer event, if any.
    pub fn poll_event(&mut self) -> Option<WriterEvent> {
        self.writer.poll_event()
    }

    /// The underlying writer.
    #[must_use]
    pub fn writer(&self) -> &ArchiveWriter {
        &self.writer
    }

    /// The next item to archive: the backlog first, then the pinned cursor,
    /// skipping a segment the backlog already yielded.
    fn next_item(&mut self) -> Option<SegmentCursorItem> {
        loop {
            let item = match self.backlog.as_mut() {
                Some(backlog) => match backlog.poll() {
                    Some(item) => item,
                    None => {
                        self.backlog = None;
                        continue;
                    }
                },
                None => self.cursor.poll()?,
            };
            if let SegmentCursorItem::Segment(entry) = &item {
                if self
                    .last_seen
                    .is_some_and(|seen| entry.sequence_number <= seen)
                {
                    continue;
                }
                self.last_seen = Some(entry.sequence_number);
            }
            return Some(item);
        }
    }

    /// Whether the last poll left work behind: an item or programme change
    /// waiting for a retry, or a cursor it stopped draining.
    fn has_pending_work(&self) -> bool {
        self.stalled || self.retry.is_some() || self.programme_retry.is_some()
    }

    /// Close the open period with its `#EXT-X-ENDLIST`.
    fn close_period(&mut self) -> Result<(), FsError> {
        let step = self.writer.on_close()?;
        match self.handle_step(step)? {
            Execution::Consumed => Ok(()),
            Execution::Retry => Err(FsError::Archive(ArchiveError::PlanPending)),
        }
    }

    /// Count, and drop, every segment this recorder has not archived: the
    /// retried item and whatever its cursors still hold.
    fn drop_unarchived(&mut self) -> u64 {
        let mut lost = 0u64;
        let mut count = |item: &SegmentCursorItem| match item {
            SegmentCursorItem::Segment(_) => lost = lost.saturating_add(1),
            SegmentCursorItem::Gap { skipped } | SegmentCursorItem::Lagged { skipped } => {
                lost = lost.saturating_add(*skipped);
            }
            _ => {}
        };
        if let Some((item, _)) = self.retry.take() {
            count(&item);
        }
        while let Some(item) = self.next_item() {
            count(&item);
        }
        lost
    }

    fn feed_inits(
        &mut self,
        queued: Vec<InitGeneration>,
        current: Option<Bytes>,
    ) -> Result<(), FsError> {
        if !queued.is_empty() {
            self.writer.on_inits(&queued)?;
            self.init_fed = true;
        } else if !self.init_fed
            && let Some(current) = current
        {
            self.writer
                .on_inits(&[InitGeneration::new(SegmentSeq::new(0), current)])?;
            self.init_fed = true;
        }
        Ok(())
    }

    fn wall_of(&self, entry: &SegmentEntry) -> Option<jiff::Timestamp> {
        let (anchor_position, anchor_wall) = self.wall_anchor?;
        let delta =
            i128::from(entry.timeline_position.as_nanos()) - i128::from(anchor_position.as_nanos());
        let delta = jiff::SignedDuration::from_nanos(i64::try_from(delta).ok()?);
        anchor_wall.checked_add(delta).ok()
    }

    fn process(&mut self, item: &SegmentCursorItem, now: Instant) -> Result<Execution, FsError> {
        let wall_time = match item {
            SegmentCursorItem::Segment(entry) => self.wall_of(entry),
            _ => None,
        };
        let step = self.writer.on_item(now, wall_time, item)?;
        self.handle_step(step)
    }

    fn apply_programme(&mut self, change: dvb_si::epg::PresentEventChange) -> Result<(), FsError> {
        let retry = change.clone();
        let outcome = self
            .writer
            .on_programme(change)
            .map_err(FsError::from)
            .and_then(|step| self.handle_step(step));
        match outcome {
            Ok(Execution::Consumed) => Ok(()),
            Ok(Execution::Retry) => {
                self.programme_retry = Some(retry);
                Ok(())
            }
            Err(error) => {
                self.programme_retry = Some(retry);
                Err(FsError::Programme {
                    source: Box::new(error),
                })
            }
        }
    }

    fn schedule_retry(
        &mut self,
        item: SegmentCursorItem,
        attempts: u8,
        now: Instant,
    ) -> Result<(), FsError> {
        if attempts <= self.store_retries {
            self.retry = Some((item, attempts));
            return Ok(());
        }
        let gap = SegmentCursorItem::Gap { skipped: 1 };
        let step = self.writer.on_item(now, None, &gap)?;
        if self.handle_step(step)? == Execution::Retry {
            self.retry = Some((gap, 1));
        }
        Ok(())
    }

    fn handle_step(&mut self, step: Step) -> Result<Execution, FsError> {
        match step {
            Step::Idle | Step::Stopped => Ok(Execution::Consumed),
            Step::Rearm { .. } => {
                self.cursor = self.trunk.pin_segments(self.writer.overrun());
                Ok(Execution::Consumed)
            }
            Step::Execute(plan) => self.execute(plan),
        }
    }

    fn execute(&mut self, plan: Plan) -> Result<Execution, FsError> {
        execute_plan(&mut self.writer, &self.dir, self.container, plan)
    }
}

/// How long a [`RecorderSlot`] waits before it tries again to take an
/// archive directory another recorder holds: `first` after the first refusal,
/// multiplied by `growth` after each further one, never more than `max`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct LockRetry {
    /// The wait after the first refusal.
    pub first: Duration,
    /// The longest wait.
    pub max: Duration,
    /// The factor each further refusal multiplies the wait by.
    pub growth: u32,
}

impl LockRetry {
    /// A backoff starting at `first`, multiplied by `growth` per refusal, up
    /// to `max`.
    #[must_use]
    pub const fn new(first: Duration, max: Duration, growth: u32) -> Self {
        Self { first, max, growth }
    }
}

/// A [`Handover`] offered to a [`RecorderSlot`] of another archive: taking
/// it over would keep writing the predecessor's directory, so it is refused
/// and the predecessor's lock released.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("a recorder of archive {to} cannot take over the recorder of archive {from}")]
#[non_exhaustive]
pub struct ArchiveMismatch {
    /// The archive the handover records.
    pub from: ArchiveName,
    /// The archive the slot records.
    pub to: ArchiveName,
}

/// What a finished [`RecorderSlot`] leaves: the directory lock its recorder
/// held (passed to a successor with [`RecorderSlot::take_over`], or released
/// by [`Handover::retire`] or by dropping it), and what it could not archive.
pub struct Handover {
    root: PathBuf,
    name: ArchiveName,
    config: ArchiveConfig,
    recorder: Option<FsRecorder>,
    lost: u64,
    error: Option<Arc<FsError>>,
}

impl Handover {
    /// The archive the finished slot recorded.
    #[must_use]
    pub fn archive(&self) -> &ArchiveName {
        &self.name
    }

    /// How many segments the slot dropped unarchived: those still queued when
    /// its final polls failed, or every segment of a slot that never started.
    #[must_use]
    pub fn lost(&self) -> u64 {
        self.lost
    }

    /// The error that stopped the final flush, if one did.
    #[must_use]
    pub fn error(&self) -> Option<&FsError> {
        self.error.as_deref()
    }

    pub(crate) fn take_error(&mut self) -> Option<FsError> {
        self.error
            .take()
            .map(|error| Arc::try_unwrap(error).unwrap_or_else(FsError::Shared))
    }

    /// Whether every segment was archived and the open period closed.
    #[must_use]
    pub fn is_clean(&self) -> bool {
        self.lost == 0 && self.error.is_none()
    }

    /// Release the archive for good, for one no program records any more:
    /// first bring it within its retention limits (see [`enforce_retention`];
    /// the period the finish closed now counts as closed), then drop the
    /// lock. Returns the evicted periods. Blocking.
    ///
    /// # Errors
    ///
    /// As [`enforce_retention`]; the lock is released either way.
    pub fn retire(self) -> Result<Vec<PeriodNum>, FsError> {
        match self.recorder {
            Some(mut recorder) => prune(&mut recorder.writer, &recorder.dir, recorder.container),
            None => enforce_retention(&self.root, &self.name, self.config),
        }
    }
}

/// Bring the archive `name` under `root`, which no recorder writes, within
/// `config`'s retention limits: whole periods are evicted, oldest first,
/// every period counting as closed. Takes the directory's lock for the
/// duration, so it never races a recorder. Returns the evicted periods (none
/// for an archive that does not exist; it is not created). Blocking.
///
/// # Errors
///
/// [`FsError::Locked`] when a recorder holds the archive (its own retention
/// applies); [`FsError::Io`] when the directory cannot be listed or a removal
/// fails (the period is kept); [`FsError::Archive`] for an invalid
/// configuration.
pub fn enforce_retention(
    root: &Path,
    name: &ArchiveName,
    config: ArchiveConfig,
) -> Result<Vec<PeriodNum>, FsError> {
    let dir = layout::route_dir(root, name);
    let _lock = match lock_existing_dir(&dir) {
        Err(FsError::Io { source, .. }) if source.kind() == std::io::ErrorKind::NotFound => {
            return Ok(Vec::new());
        }
        other => other?,
    };
    let container = config.container;
    let (existing, _) = list_archive(&dir, container)?;
    let mut writer = ArchiveWriter::new(config)?;
    writer.seed(&existing)?;
    prune(&mut writer, &dir, container)
}

/// Run the writer's retention plan and return the periods it evicted.
fn prune(
    writer: &mut ArchiveWriter,
    dir: &Path,
    container: ArchiveContainer,
) -> Result<Vec<PeriodNum>, FsError> {
    while writer.poll_event().is_some() {}
    let step = writer.on_retention()?;
    let outcome = match step {
        Step::Execute(plan) => execute_plan(writer, dir, container, plan).map(|_| ()),
        _ => Ok(()),
    };
    let mut evicted = Vec::new();
    while let Some(event) = writer.poll_event() {
        if let WriterEvent::Evicted { period } = event {
            evicted.push(period);
        }
    }
    outcome.map(|()| evicted)
}

#[derive(Default)]
enum Slot {
    Waiting(Box<Waiting>),
    Started(Box<FsRecorder>),
    #[default]
    Failed,
}

struct Waiting {
    backlog: SegmentCursor,
    retry_at: Instant,
    backoff: Duration,
    inherited: Option<FsRecorder>,
}

/// One archive's recorder through its whole life: created on a poll, never
/// at construction; backed off while another recorder holds the archive
/// directory; finished with a final flush; its directory lock handed to the
/// next run of the same archive. Blocking, like [`FsRecorder`].
///
/// A slot that cannot take the directory's lock holds no pin on the Trunk,
/// so it never stalls live publication, whatever the overrun policy: it
/// reads a non-pinning cursor instead. When it starts, every segment the live
/// ring still holds is archived; any the ring evicted meanwhile is one
/// [`WriterEvent::Gap`] with their count. A slot finished before it ever
/// started archives nothing and reports every segment in [`Handover::lost`].
pub struct RecorderSlot {
    root: PathBuf,
    name: ArchiveName,
    config: ArchiveConfig,
    trunk: Arc<Trunk>,
    feed: RecorderFeed,
    retry: LockRetry,
    slot: Slot,
    failure: Option<(Arc<FsError>, Option<SegmentCursor>)>,
}

impl RecorderSlot {
    /// A slot for the archive `name` under `root`, recording `trunk` from now
    /// and fed by `feed`. Does no I/O: the recorder is created by the first
    /// [`Self::poll`].
    #[must_use]
    pub fn new(
        root: &Path,
        name: ArchiveName,
        config: ArchiveConfig,
        trunk: &Arc<Trunk>,
        feed: RecorderFeed,
        retry: LockRetry,
    ) -> Self {
        let backlog = trunk.subscribe_segments();
        Self {
            root: root.to_path_buf(),
            name,
            config,
            trunk: Arc::clone(trunk),
            feed,
            retry,
            slot: Slot::Waiting(Box::new(Waiting {
                backlog,
                retry_at: Instant::ZERO,
                backoff: retry.first,
                inherited: None,
            })),
            failure: None,
        }
    }

    /// The archive this slot records.
    #[must_use]
    pub fn archive(&self) -> &ArchiveName {
        &self.name
    }

    /// Whether the recorder holds the directory and records.
    #[must_use]
    pub fn is_started(&self) -> bool {
        matches!(self.slot, Slot::Started(_))
    }

    /// While the recorder is not created yet (the directory is locked, or no
    /// poll has run), when its next attempt is due on the caller's monotonic
    /// clock.
    #[must_use]
    pub fn retry_at(&self) -> Option<Instant> {
        match &self.slot {
            Slot::Waiting(waiting) => Some(waiting.retry_at),
            _ => None,
        }
    }

    /// Whether recording cannot start or was stopped for good.
    #[must_use]
    pub fn is_failed(&self) -> bool {
        matches!(self.slot, Slot::Failed)
    }

    /// The recorder, once started.
    #[must_use]
    pub fn recorder(&self) -> Option<&FsRecorder> {
        match &self.slot {
            Slot::Started(recorder) => Some(recorder),
            _ => None,
        }
    }

    /// A cheap "is there anything to do" check: a start attempt that is due
    /// at `now`, or [`FsRecorder::needs_poll`] once started.
    #[must_use]
    pub fn needs_poll(&self, now: Instant, latest_closed: Option<SegmentSeq>) -> bool {
        match &self.slot {
            Slot::Waiting(waiting) => now >= waiting.retry_at,
            Slot::Started(recorder) => recorder.needs_poll(latest_closed),
            Slot::Failed => false,
        }
    }

    /// Create the recorder if it is due at `now`, then poll it (see
    /// [`FsRecorder::poll`]). Blocking.
    ///
    /// # Errors
    ///
    /// [`FsError::Locked`] when this attempt was refused because another
    /// recorder holds the directory: the slot waits [`LockRetry`] before the
    /// next one ([`Self::retry_at`] names when). Any other error creating the
    /// recorder fails the slot for good (the feed is closed). Once started,
    /// as [`FsRecorder::poll`].
    pub fn poll(&mut self, now: Instant, now_wall: Option<jiff::Timestamp>) -> Result<(), FsError> {
        if let Slot::Waiting(waiting) = &self.slot
            && now >= waiting.retry_at
        {
            self.start(now)?;
        }
        if let Slot::Started(recorder) = &mut self.slot {
            recorder.poll(now, now_wall)?;
        }
        Ok(())
    }

    /// The next queued writer event of the recorder, if any.
    pub fn poll_event(&mut self) -> Option<WriterEvent> {
        match &mut self.slot {
            Slot::Started(recorder) => recorder.poll_event(),
            _ => None,
        }
    }

    /// Record from the directory lock `handover` holds, without releasing it
    /// in between; the start is due at once.
    ///
    /// # Errors
    ///
    /// [`ArchiveMismatch`] when `handover` records another archive; its lock
    /// is released.
    pub fn take_over(&mut self, handover: Handover) -> Result<(), ArchiveMismatch> {
        if handover.name != self.name {
            return Err(ArchiveMismatch {
                from: handover.name,
                to: self.name.clone(),
            });
        }
        if let Slot::Waiting(waiting) = &mut self.slot {
            waiting.inherited = handover.recorder;
            waiting.retry_at = Instant::ZERO;
        }
        Ok(())
    }

    /// Finish the slot: up to `attempts` final polls (each starts the
    /// recorder if it is not started yet, regardless of the backoff), then
    /// close the open period with its `#EXT-X-ENDLIST`. With `0` attempts
    /// nothing is written. What could not be archived is counted in
    /// [`Handover::lost`]. Blocking.
    pub fn finish(
        mut self,
        attempts: u8,
        now: Instant,
        now_wall: Option<jiff::Timestamp>,
    ) -> Handover {
        if matches!(self.slot, Slot::Failed)
            && let Some((error, backlog)) = self.failure.take()
        {
            let lost = backlog.map_or(0, |mut cursor| count_unarchived(&mut cursor));
            return Handover {
                root: self.root,
                name: self.name,
                config: self.config,
                recorder: None,
                lost,
                error: Some(error),
            };
        }
        let mut error = None;
        let mut flushed = false;
        for _ in 0..attempts {
            let result = self.start(now).and_then(|()| match &mut self.slot {
                Slot::Started(recorder) => {
                    recorder.poll(now, now_wall)?;
                    if recorder.has_pending_work() {
                        return Err(FsError::Archive(ArchiveError::PlanPending));
                    }
                    recorder.close_period()
                }
                _ => Ok(()),
            });
            match result {
                Ok(()) => {
                    error = None;
                    flushed = matches!(self.slot, Slot::Started(_));
                    break;
                }
                Err(e) => error = Some(e),
            }
        }
        let (recorder, lost) = match std::mem::take(&mut self.slot) {
            Slot::Started(mut recorder) => {
                let lost = if flushed {
                    0
                } else {
                    recorder.drop_unarchived()
                };
                (Some(*recorder), lost)
            }
            Slot::Waiting(mut waiting) => {
                let lost = count_unarchived(&mut waiting.backlog);
                (waiting.inherited, lost)
            }
            Slot::Failed => (None, 0),
        };
        let (lost, error) = match (self.failure.take(), error) {
            (Some((error, backlog)), later) => {
                let dropped = backlog.map_or(0, |mut cursor| count_unarchived(&mut cursor));
                (
                    lost.saturating_add(dropped),
                    Some(later.map_or(error, Arc::new)),
                )
            }
            (None, error) => (lost, error.map(Arc::new)),
        };
        Handover {
            root: self.root,
            name: self.name,
            config: self.config,
            recorder,
            lost,
            error,
        }
    }

    /// Move this slot to the archive `name`: the current recorder is
    /// finished (see [`Self::finish`]) and a new one, recording from
    /// `cursor` (a non-pinning cursor the host took when it decided the
    /// move), starts at the next poll. A slot that never started keeps its
    /// own older cursor, so the segments closed before the move are recorded
    /// in the new archive. Returns what the old archive's recorder left.
    pub fn retarget(
        &mut self,
        name: ArchiveName,
        config: ArchiveConfig,
        cursor: SegmentCursor,
        attempts: u8,
        now: Instant,
        now_wall: Option<jiff::Timestamp>,
    ) -> Handover {
        let backlog = match &mut self.slot {
            Slot::Waiting(old) => std::mem::replace(&mut old.backlog, cursor),
            _ => cursor,
        };
        let mut next = Self::new(
            &self.root,
            name,
            config,
            &self.trunk,
            self.feed.clone(),
            self.retry,
        );
        if let Slot::Waiting(new) = &mut next.slot {
            new.backlog = backlog;
        }
        let mut previous = std::mem::replace(self, next);
        match previous.slot {
            Slot::Started(_) => previous.finish(attempts, now, now_wall),
            Slot::Waiting(waiting) => Handover {
                root: previous.root,
                name: previous.name,
                config: previous.config,
                recorder: waiting.inherited,
                lost: 0,
                error: None,
            },
            Slot::Failed => {
                let Some((error, backlog)) = previous.failure.take() else {
                    return Handover {
                        root: previous.root,
                        name: previous.name,
                        config: previous.config,
                        recorder: None,
                        lost: 0,
                        error: None,
                    };
                };
                let lost = backlog.map_or(0, |mut cursor| count_unarchived(&mut cursor));
                Handover {
                    root: previous.root,
                    name: previous.name,
                    config: previous.config,
                    recorder: None,
                    lost,
                    error: Some(error),
                }
            }
        }
    }

    fn start(&mut self, now: Instant) -> Result<(), FsError> {
        let Slot::Waiting(waiting) = &mut self.slot else {
            return Ok(());
        };
        let created = match waiting.inherited.take() {
            Some(previous) => {
                let Slot::Waiting(waiting) = std::mem::take(&mut self.slot) else {
                    return Ok(());
                };
                previous.succeed(
                    self.config.clone(),
                    &self.trunk,
                    self.feed.clone(),
                    Some(waiting.backlog),
                )
            }
            None => {
                let dir = layout::route_dir(&self.root, &self.name);
                let lock = match lock_dir(&dir) {
                    Ok(lock) => lock,
                    Err(e @ FsError::Locked { .. }) => {
                        waiting.retry_at = now.saturating_add(waiting.backoff);
                        waiting.backoff = waiting
                            .backoff
                            .saturating_mul(self.retry.growth)
                            .min(self.retry.max);
                        return Err(e);
                    }
                    Err(e) => {
                        let backlog = match &mut self.slot {
                            Slot::Waiting(waiting) => Some(std::mem::replace(
                                &mut waiting.backlog,
                                self.trunk.subscribe_segments(),
                            )),
                            _ => None,
                        };
                        let shared = self.fail(e, backlog);
                        return Err(FsError::Shared(shared));
                    }
                };
                let Slot::Waiting(waiting) = std::mem::take(&mut self.slot) else {
                    return Ok(());
                };
                FsRecorder::open(
                    dir,
                    lock,
                    self.config.clone(),
                    &self.trunk,
                    self.feed.clone(),
                    Some(waiting.backlog),
                )
            }
        };
        match created {
            Ok(recorder) => {
                self.slot = Slot::Started(Box::new(recorder));
                Ok(())
            }
            Err((e, backlog)) => {
                let shared = self.fail(e, backlog);
                Err(FsError::Shared(shared))
            }
        }
    }

    fn fail(&mut self, error: FsError, backlog: Option<SegmentCursor>) -> Arc<FsError> {
        let shared = Arc::new(error);
        self.slot = Slot::Failed;
        self.failure = Some((Arc::clone(&shared), backlog));
        self.feed.close();
        shared
    }
}

impl std::fmt::Debug for Handover {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Handover")
            .field("name", &self.name)
            .field("holds_lock", &self.recorder.is_some())
            .field("lost", &self.lost)
            .field("error", &self.error)
            .finish_non_exhaustive()
    }
}

impl std::fmt::Debug for RecorderSlot {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RecorderSlot")
            .field("name", &self.name)
            .field("started", &self.is_started())
            .field("retry_at", &self.retry_at())
            .finish_non_exhaustive()
    }
}

/// Drain a cursor that was never archived, counting what it held.
fn count_unarchived(cursor: &mut SegmentCursor) -> u64 {
    let mut lost = 0u64;
    while let Some(item) = cursor.poll() {
        match item {
            SegmentCursorItem::Segment(_) => lost = lost.saturating_add(1),
            SegmentCursorItem::Gap { skipped } | SegmentCursorItem::Lagged { skipped } => {
                lost = lost.saturating_add(skipped);
            }
            _ => {}
        }
    }
    lost
}

/// Create `dir` if absent and take its exclusive single-writer lock.
fn lock_dir(dir: &Path) -> Result<File, FsError> {
    fs::create_dir_all(dir)
        .map_err(|e| io_error(dir.to_path_buf(), crate::writer::StoreOpKind::CreateDir, e))?;
    lock_existing_dir(dir)
}

/// Take the exclusive single-writer lock of the existing directory `dir`.
fn lock_existing_dir(dir: &Path) -> Result<File, FsError> {
    let lock_path = dir.join(layout::LOCK_FILE_NAME);
    let lock = OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(&lock_path)
        .map_err(|e| io_error(lock_path.clone(), crate::writer::StoreOpKind::Lock, e))?;
    match lock.try_lock() {
        Ok(()) => Ok(lock),
        Err(fs::TryLockError::WouldBlock) => Err(FsError::Locked { path: lock_path }),
        Err(fs::TryLockError::Error(e)) => {
            Err(io_error(lock_path, crate::writer::StoreOpKind::Lock, e))
        }
    }
}

/// List an archive directory: every archive file with its size, and the
/// period numbers of the stale temporary playlists removed on the way.
fn list_archive(
    dir: &Path,
    container: ArchiveContainer,
) -> Result<(Vec<SeedFile>, Vec<PeriodNum>), FsError> {
    let mut existing = Vec::new();
    let mut stale_temps = Vec::new();
    let entries = match fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok((existing, stale_temps)),
        Err(e) => {
            return Err(io_error(
                dir.to_path_buf(),
                crate::writer::StoreOpKind::List,
                e,
            ));
        }
    };
    for entry in entries {
        let entry =
            entry.map_err(|e| io_error(dir.to_path_buf(), crate::writer::StoreOpKind::List, e))?;
        let file_name = entry.file_name();
        let Some(file_name) = file_name.to_str() else {
            continue;
        };
        if let Some(period) = layout::classify_playlist_tmp(file_name) {
            let path = entry.path();
            fs::remove_file(&path)
                .map_err(|e| io_error(path, crate::writer::StoreOpKind::Remove, e))?;
            stale_temps.push(period);
        } else if let Some(file) = layout::classify(file_name, container) {
            let bytes = entry
                .metadata()
                .map_err(|e| io_error(dir.to_path_buf(), crate::writer::StoreOpKind::List, e))?
                .len();
            existing.push(SeedFile::new(file, bytes));
        }
    }
    Ok((existing, stale_temps))
}

/// Execute `plan` against the archive directory and report the outcome to
/// `writer`: whether the input that produced it was consumed, or must be
/// retried (with the I/O error that stopped it, if any).
fn execute_plan(
    writer: &mut ArchiveWriter,
    dir: &Path,
    container: ArchiveContainer,
    plan: Plan,
) -> Result<Execution, FsError> {
    let mut outcome = PlanOutcome::Done;
    let mut error = None;
    for (at_op, op) in plan.ops.iter().enumerate() {
        if let Err(failed) = store_op(dir, container, op) {
            if let Some(source) = failed.source {
                error = Some(io_error(path_of(dir, op, container), op.kind(), source));
            }
            outcome = PlanOutcome::Failed {
                at_op,
                failure: failed.failure,
            };
            break;
        }
    }
    writer.complete(plan.id, outcome)?;
    if writer.last_input_consumed() {
        Ok(Execution::Consumed)
    } else {
        match error {
            Some(error) => Err(error),
            None => Ok(Execution::Retry),
        }
    }
}

/// A failed store operation: the typed failure the writer records, plus the
/// OS error it came from (which `StoreFailure` keeps only as a kind).
#[derive(Debug)]
struct StoreOpFailure {
    failure: StoreFailure,
    source: Option<std::io::Error>,
}

impl StoreOpFailure {
    fn io(error: std::io::Error) -> Self {
        Self {
            failure: StoreFailure::Io(error.kind()),
            source: Some(error),
        }
    }

    fn not_durable(error: std::io::Error) -> Self {
        Self {
            failure: StoreFailure::NotDurable(error.kind()),
            source: Some(error),
        }
    }

    fn bare(failure: StoreFailure) -> Self {
        Self {
            failure,
            source: None,
        }
    }
}

fn store_op(dir: &Path, container: ArchiveContainer, op: &StoreOp) -> Result<(), StoreOpFailure> {
    match op {
        StoreOp::CreateDir => fs::create_dir_all(dir).map_err(StoreOpFailure::io),
        StoreOp::CreateData { period } => {
            let path = dir.join(layout::media_file_name(*period, container));
            OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(path)
                .map(|_| ())
                .map_err(StoreOpFailure::io)
        }
        StoreOp::AppendData {
            period,
            expect_len,
            bytes,
        } => {
            let path = dir.join(layout::media_file_name(*period, container));
            append_at(&path, *expect_len, bytes)
        }
        StoreOp::SyncData { period } => {
            let media = dir.join(layout::media_file_name(*period, container));
            sync_file(&media)?;
            let playlist = dir.join(layout::playlist_file_name(*period));
            match sync_file(&playlist) {
                Ok(()) => Ok(()),
                Err(failed) if failed.failure == StoreFailure::Io(std::io::ErrorKind::NotFound) => {
                    Ok(())
                }
                Err(failed) => Err(failed),
            }
        }
        StoreOp::CreatePlaylist { period, text } => {
            let tmp = dir.join(layout::playlist_tmp_name(*period));
            let path = dir.join(layout::playlist_file_name(*period));
            let write = || -> std::io::Result<()> {
                if path.exists() {
                    return Err(std::io::Error::from(std::io::ErrorKind::AlreadyExists));
                }
                let mut file = File::create(&tmp)?;
                file.write_all(text.as_bytes())?;
                file.sync_all()?;
                fs::rename(&tmp, &path)
            };
            write().map_err(StoreOpFailure::io)?;
            File::open(dir)
                .and_then(|handle| handle.sync_all())
                .map_err(StoreOpFailure::not_durable)
        }
        StoreOp::AppendPlaylist {
            period,
            expect_len,
            text,
        } => {
            let path = dir.join(layout::playlist_file_name(*period));
            append_at(&path, *expect_len, text.as_bytes())
        }
        StoreOp::Remove { file } => {
            let path = dir.join(layout::file_name(*file, container));
            match fs::remove_file(path) {
                Ok(()) => Ok(()),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
                Err(e) => Err(StoreOpFailure::io(e)),
            }
        }
    }
}

fn sync_file(path: &Path) -> Result<(), StoreOpFailure> {
    OpenOptions::new()
        .append(true)
        .open(path)
        .and_then(|file| file.sync_data())
        .map_err(StoreOpFailure::io)
}

fn append_at(path: &Path, expect_len: u64, bytes: &[u8]) -> Result<(), StoreOpFailure> {
    let mut file = OpenOptions::new()
        .write(true)
        .open(path)
        .map_err(StoreOpFailure::io)?;
    let actual = file.metadata().map_err(StoreOpFailure::io)?.len();
    if actual != expect_len {
        let settled = if actual > expect_len {
            file.set_len(expect_len).map_err(StoreOpFailure::io)?;
            expect_len
        } else {
            actual
        };
        return Err(StoreOpFailure::bare(StoreFailure::LengthMismatch {
            actual: settled,
        }));
    }
    let result = file
        .seek(SeekFrom::End(0))
        .and_then(|_| file.write_all(bytes));
    if let Err(e) = result {
        let _ = file.set_len(expect_len);
        return Err(StoreOpFailure::io(e));
    }
    Ok(())
}

/// What an [`FsArchive`] has read from the disk since it was opened.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct ArchiveReads {
    /// Period playlists opened.
    pub playlists: u64,
    /// Bytes read from them.
    pub playlist_bytes: u64,
    /// Period media files opened.
    pub media: u64,
    /// Bytes read from them.
    pub media_bytes: u64,
    /// Times the archive directory was listed.
    pub listings: u64,
    /// Files and directories whose status was asked for.
    pub statuses: u64,
}

#[derive(Default)]
struct Reads {
    playlists: AtomicU64,
    playlist_bytes: AtomicU64,
    media: AtomicU64,
    media_bytes: AtomicU64,
    listings: AtomicU64,
    statuses: AtomicU64,
}

fn count(counter: &AtomicU64, by: usize) {
    counter.fetch_add(u64::try_from(by).unwrap_or(u64::MAX), Ordering::Relaxed);
}

enum Held {
    Here(ArchivedSegment),
    StartsAtOrBelow,
    No,
    Unknown(ReadError),
}

/// The blocking read half: the readable segments of one archive, plus its
/// own bounded parsed-playlist cache and an index of its periods.
///
/// The index holds a few numbers for every period that was read (its first
/// and last sequence number, its durations, whether it is damaged), for as
/// long as the period exists, so its size follows the number of periods and
/// never the number of segments. An entry is used only while the period's
/// playlist is the file it was made from.
///
/// Every method takes `&self`: the cache is behind a short lock that is never
/// held across file I/O or a playlist parse, so a segment read does not wait
/// for a playlist read of the same archive.
pub struct FsArchive {
    dir: PathBuf,
    container: ArchiveContainer,
    limits: CacheLimits,
    cache: Mutex<Cache>,
    reads: Reads,
}

impl FsArchive {
    /// Open the archive `name` under `root`, its parsed-playlist cache
    /// bounded by `limits`. No I/O.
    #[must_use]
    pub fn open(
        root: &Path,
        name: &ArchiveName,
        container: ArchiveContainer,
        limits: CacheLimits,
    ) -> Self {
        Self {
            dir: layout::route_dir(root, name),
            container,
            limits,
            cache: Mutex::new(Cache::default()),
            reads: Reads::default(),
        }
    }

    /// Every readable segment across every period, plus the periods that
    /// could not be read. A missing archive directory is an empty archive.
    ///
    /// # Errors
    ///
    /// [`ReadError::Io`] when the archive directory exists but cannot be
    /// listed: an unlistable archive is never reported as an empty one.
    pub fn scan(&self) -> Result<ArchiveScan, ReadError> {
        let periods = self.listing()?;
        Ok(self.scan_periods(&periods))
    }

    /// The readable segments of the newest periods that cover the trailing
    /// `window` of the archive, reading no older period. `None` or a zero
    /// window is the whole archive, as [`Self::scan`].
    ///
    /// A period whose segments end the walk is the first one at which the
    /// segments read so far, less the newest, last longer than `window`, so
    /// `read::window` over the result and over a whole scan agree. The
    /// discontinuities of the periods left unread are in
    /// [`ArchiveScan::leading_discontinuities`], from the first read period's
    /// marker.
    ///
    /// # Errors
    ///
    /// As [`Self::scan`].
    pub fn scan_tail(&self, window: Option<Duration>) -> Result<ArchiveScan, ReadError> {
        let Some(window) = window.filter(|w| !w.is_zero()) else {
            return self.scan();
        };
        let mut chosen = Vec::new();
        let mut covered = Duration::ZERO;
        let mut seen_any = false;
        for &period in self.listing()?.iter().rev() {
            chosen.push(period);
            if let Ok(playlist) = self.load(period, Demand::Walk) {
                let mut durations = playlist.segments.iter().rev().map(|s| s.duration);
                if !seen_any && playlist.segments.is_empty() {
                    continue;
                }
                if !seen_any {
                    durations.next();
                    seen_any = true;
                }
                covered = durations.fold(covered, Duration::saturating_add);
                if covered > window {
                    break;
                }
            }
        }
        chosen.sort_unstable();
        Ok(self.scan_periods(&chosen))
    }

    fn scan_periods(&self, periods: &[PeriodNum]) -> ArchiveScan {
        let mut scan = ArchiveScan::default();
        let mut owner: BTreeMap<SegmentSeq, PeriodNum> = BTreeMap::new();
        let mut based = false;
        for &period in periods {
            match self.load(period, Demand::Walk) {
                Ok(playlist) => {
                    if !core::mem::replace(&mut based, true) {
                        let (base, rebuilt) =
                            self.discontinuity_base(period, playlist.discontinuities_before);
                        scan.leading_discontinuities = base;
                        if rebuilt {
                            scan.rebuilt_bases.push(period);
                        }
                    }
                    for segment in &playlist.segments {
                        match owner.get(&segment.seq) {
                            Some(kept) => {
                                scan.conflicts
                                    .push(SeqConflict::new(segment.seq, *kept, period))
                            }
                            None => {
                                owner.insert(segment.seq, period);
                                scan.segments.push(*segment);
                            }
                        }
                    }
                }
                Err(error) => scan.unreadable.push((period, error)),
            }
        }
        scan.segments.sort_by_key(|segment| segment.seq);
        scan
    }

    /// How many segments flagged discontinuous came before `period`'s first
    /// segment, and whether that was rebuilt. A version 2 playlist states it
    /// in its marker. A version 1 playlist does not, so the count is rebuilt
    /// once from the older periods (the marker's count where an older period
    /// has one, plus each one's own flagged segments) and remembered; an
    /// older period that cannot be read counts for nothing.
    fn discontinuity_base(&self, period: PeriodNum, stated: Option<u64>) -> (u64, bool) {
        if let Some(base) = stated {
            return (base, false);
        }
        if let Some(base) = self.lock_cache().rebuilt_bases.get(&period) {
            return (*base, true);
        }
        let mut running = 0u64;
        let listed = self.listing().unwrap_or_default();
        for &older in listed.iter().take_while(|older| **older < period) {
            if let Ok(earlier) = self.contents(older) {
                if let Some(base) = earlier.discontinuities_before {
                    running = base;
                }
                running = running.saturating_add(earlier.summary.map_or(0, |s| s.discontinuities));
            }
        }
        self.lock_cache().rebuilt_bases.insert(period, running);
        (running, true)
    }

    /// How many segments flagged discontinuous came before `period`'s first
    /// segment, evicted periods included (see [`ArchiveScan::leading_discontinuities`]).
    ///
    /// # Errors
    ///
    /// [`PlaylistError`] when `period`'s playlist cannot be read.
    pub fn period_discontinuity_base(&self, period: PeriodNum) -> Result<u64, PlaylistError> {
        let contents = self.contents(period)?;
        Ok(self
            .discontinuity_base(period, contents.discontinuities_before)
            .0)
    }

    /// How many segments flagged discontinuous the archive holds in all,
    /// evicted periods included: what a restarted recorder passes to
    /// [`ArchiveConfig::with_discontinuity_base`] so its numbering continues.
    /// Reads the newest period only (and the older ones once for a version 1
    /// archive).
    ///
    /// # Errors
    ///
    /// As [`Self::scan`]; [`ReadError::Playlist`] when the newest period's
    /// playlist cannot be read.
    pub fn discontinuity_total(&self) -> Result<u64, ReadError> {
        for &period in self.listing()?.iter().rev() {
            match self.contents(period) {
                Ok(contents) => {
                    let (base, _) =
                        self.discontinuity_base(period, contents.discontinuities_before);
                    let own = contents.summary.map_or(0, |s| s.discontinuities);
                    return Ok(base.saturating_add(own));
                }
                Err(PlaylistError::NotFound) => {}
                Err(error) => return Err(error.into()),
            }
        }
        Ok(0)
    }

    /// The archived segment numbered `seq`, if any.
    ///
    /// A number in a period that was read before is found from the index: it
    /// reads that period's playlist, or nothing while the playlist is cached.
    /// Otherwise the newest periods are tried first, and of a period not read
    /// before only the head of the playlist is read when that shows it starts
    /// above `seq`. A number in no period reads each period not read before
    /// once, to know that none is damaged. After that the periods found readable
    /// that start above `seq` are not looked at again for it, so the cost of a
    /// lookup does not follow the number of periods.
    ///
    /// A lookup has three outcomes. `Ok(Some(_))`: found. `Ok(None)`: `seq`
    /// is provably in no period, so it is above every readable period and
    /// above the upper bound of every period whose playlist is rejected (the
    /// floor [`SeqFloor::repair`] rebuilds for it; sequence numbers rise with
    /// the period number, so a number above that bound was never in it).
    /// `Err`: some period whose playlist cannot be read, or whose damage
    /// leaves no provable bound, may hold `seq`. A period that vanished
    /// between the listing and the read (evicted) is skipped.
    ///
    /// A damaged period therefore never makes a number that was never in it
    /// unreachable: a live tail above the repaired floor is `Ok(None)`.
    ///
    /// # Errors
    ///
    /// As [`Self::scan`], and the newest unreadable period's error when no
    /// readable period holds `seq` and that period may.
    pub fn find(&self, seq: SegmentSeq) -> Result<Option<ArchivedSegment>, ReadError> {
        let holder = self.lock_cache().holder(seq);
        if let Some(period) = holder
            && let Ok(playlist) = self.load(period, Demand::Named)
            && let Some(segment) = playlist.segment(seq)
        {
            return Ok(Some(*segment));
        }
        let mut unread = Vec::new();
        let mut unreadable: Option<(PeriodNum, ReadError)> = None;
        self.listing()?;
        let mut below = None;
        while let Some(period) = self.next_to_look_at(seq, below) {
            below = Some(period);
            if self.first_seq(period).is_some_and(|first| first > seq) {
                unread.push(period);
                continue;
            }
            match self.holds(period, seq) {
                Held::Here(segment) => return Ok(Some(segment)),
                Held::StartsAtOrBelow => break,
                Held::No => {}
                Held::Unknown(error) => {
                    unreadable.get_or_insert((period, error));
                }
            }
        }
        for period in unread {
            if unreadable
                .as_ref()
                .is_some_and(|(newest, _)| *newest > period)
            {
                break;
            }
            let Err(error) = self.contents(period) else {
                continue;
            };
            if let Some(error) = self.unreadable_for(period, seq, error) {
                unreadable = Some((period, error));
                break;
            }
        }
        match unreadable {
            Some((_, error)) => Err(error),
            None => Ok(None),
        }
    }

    fn next_to_look_at(&self, seq: SegmentSeq, below: Option<PeriodNum>) -> Option<PeriodNum> {
        self.lock_cache().next_to_look_at(seq, below)
    }

    fn holds(&self, period: PeriodNum, seq: SegmentSeq) -> Held {
        let known = match self.known_contents(period) {
            Some(contents) if contents.summary.is_none_or(|s| !s.contains(seq)) => Ok(contents),
            _ => match self.load(period, Demand::Named) {
                Ok(playlist) => match playlist.segment(seq) {
                    Some(segment) => return Held::Here(*segment),
                    None => Ok(Contents::of(&playlist)),
                },
                Err(error) => Err(error),
            },
        };
        match known {
            Ok(contents) if contents.summary.is_some_and(|s| s.first <= seq) => {
                Held::StartsAtOrBelow
            }
            Ok(_) => Held::No,
            Err(error) => self
                .unreadable_for(period, seq, error)
                .map_or(Held::No, Held::Unknown),
        }
    }

    /// The error a lookup of `seq` gets from `period`, whose playlist failed
    /// with `error`: none when the period is gone, or is damaged and the bound
    /// rebuilt for it is below `seq`. The bound is remembered until the
    /// playlist or the media file changes.
    fn unreadable_for(
        &self,
        period: PeriodNum,
        seq: SegmentSeq,
        error: PlaylistError,
    ) -> Option<ReadError> {
        match error {
            PlaylistError::NotFound => return None,
            PlaylistError::Io { .. } | PlaylistError::TooLarge { .. } => return Some(error.into()),
            _ => {}
        }
        let playlist = self.playlist_stamp(period).ok();
        let media = fs::metadata(
            self.dir
                .join(layout::media_file_name(period, self.container)),
        )
        .ok()
        .map(|metadata| Stamp::of(&metadata));
        let remembered = playlist.and_then(|stamp| match self.lock_cache().known(period, stamp) {
            Some(Known::Damaged {
                reach: Some(reach), ..
            }) if reach.media == media => Some(reach.clone()),
            _ => None,
        });
        let reach = match remembered {
            Some(reach) => reach,
            None => {
                let (bound, cause) = match self.repaired_floor(period, error) {
                    Ok(SeqFloor { floor, repair }) => (floor, repair?.cause.into()),
                    Err(error @ ReadError::Io { .. }) => return Some(error),
                    Err(error) => (None, error),
                };
                let reach = Reach {
                    media,
                    bound,
                    cause,
                };
                if let Some(stamp) = playlist {
                    self.lock_cache().learn_reach(period, stamp, reach.clone());
                }
                reach
            }
        };
        reach
            .bound
            .is_none_or(|bound| seq <= bound)
            .then_some(reach.cause)
    }

    fn playlist_stamp(&self, period: PeriodNum) -> Result<Stamp, PlaylistError> {
        count(&self.reads.statuses, 1);
        match fs::metadata(self.dir.join(layout::playlist_file_name(period))) {
            Ok(metadata) => Ok(Stamp::of(&metadata)),
            Err(error) => {
                let error = io_playlist_error(error);
                if matches!(error, PlaylistError::NotFound) {
                    self.lock_cache().forget(period);
                }
                Err(error)
            }
        }
    }

    fn learn(&self, period: PeriodNum, stamp: Stamp, known: Known) {
        let listing_due = self.lock_cache().learn(period, stamp, known);
        if listing_due {
            let _ = self.listing();
        }
    }

    fn known_contents(&self, period: PeriodNum) -> Option<Contents> {
        let stamp = self.playlist_stamp(period).ok()?;
        match self.lock_cache().known(period, stamp) {
            Some(Known::Readable(contents)) => Some(*contents),
            _ => None,
        }
    }

    fn contents(&self, period: PeriodNum) -> Result<Contents, PlaylistError> {
        match self.known_contents(period) {
            Some(contents) => Ok(contents),
            None => Ok(Contents::of(&*self.load(period, Demand::Walk)?)),
        }
    }

    /// The first number of `period`, from the index or from the head of its
    /// playlist. `None` when only the whole playlist can tell.
    fn first_seq(&self, period: PeriodNum) -> Option<SegmentSeq> {
        let stamp = self.playlist_stamp(period).ok()?;
        match self.lock_cache().known(period, stamp) {
            Some(Known::From(first)) => return Some(*first),
            Some(Known::Readable(contents)) => return contents.summary.map(|s| s.first),
            Some(Known::Damaged { .. }) => return None,
            None => {}
        }
        if stamp.len <= PLAYLIST_HEAD_BYTES as u64 {
            return None;
        }
        let head = self.read_head(period).ok()?;
        let parsed =
            parse_period_playlist(period, self.container, &head, &self.limits.playlist).ok()?;
        let first = parsed.segments.first()?.seq;
        self.learn(period, stamp, Known::From(first));
        Some(first)
    }

    fn read_head(&self, period: PeriodNum) -> std::io::Result<Vec<u8>> {
        let mut file = File::open(self.dir.join(layout::playlist_file_name(period)))?;
        count(&self.reads.playlists, 1);
        let mut head = vec![0u8; PLAYLIST_HEAD_BYTES];
        file.read_exact(&mut head)?;
        count(&self.reads.playlist_bytes, head.len());
        Ok(head)
    }

    fn read_playlist(&self, period: PeriodNum) -> Result<Vec<u8>, PlaylistError> {
        count(&self.reads.playlists, 1);
        let data = read_bounded_playlist(
            &self.dir.join(layout::playlist_file_name(period)),
            &self.limits.playlist,
        )?;
        count(&self.reads.playlist_bytes, data.len());
        Ok(data)
    }

    /// How much this archive reader has read from the disk so far.
    #[must_use]
    pub fn reads(&self) -> ArchiveReads {
        ArchiveReads {
            playlists: self.reads.playlists.load(Ordering::Relaxed),
            playlist_bytes: self.reads.playlist_bytes.load(Ordering::Relaxed),
            media: self.reads.media.load(Ordering::Relaxed),
            media_bytes: self.reads.media_bytes.load(Ordering::Relaxed),
            listings: self.reads.listings.load(Ordering::Relaxed),
            statuses: self.reads.statuses.load(Ordering::Relaxed),
        }
    }

    /// Read one archived segment's exact bytes.
    ///
    /// # Errors
    ///
    /// [`ReadError::Gone`] when the period was evicted, and
    /// [`ReadError::RangeBeyondFile`] when the recorded range is not backed
    /// by the file.
    pub fn read(&self, segment: &ArchivedSegment) -> Result<Bytes, ReadError> {
        self.read_span(segment.period, segment.span)
    }

    /// Read a period's init bytes.
    ///
    /// # Errors
    ///
    /// As [`Self::read`].
    pub fn read_init(&self, period: PeriodNum, span: ByteRange) -> Result<Bytes, ReadError> {
        self.read_span(period, span)
    }

    /// One period's parsed playlist, from the cache while the file is
    /// unchanged. Reads only that period's file.
    ///
    /// # Errors
    ///
    /// [`PlaylistError::NotFound`] when the playlist does not exist, and
    /// the other [`PlaylistError`] kinds when it cannot be read or is not a
    /// valid archive period.
    pub fn period(&self, period: PeriodNum) -> Result<Arc<PeriodPlaylist>, PlaylistError> {
        self.load(period, Demand::Named)
    }

    fn load(
        &self,
        period: PeriodNum,
        demand: Demand,
    ) -> Result<Arc<PeriodPlaylist>, PlaylistError> {
        let stamp = self.playlist_stamp(period)?;
        {
            let mut cache = self.lock_cache();
            if let Some(playlist) = cache.playlist(period, stamp, demand) {
                return Ok(playlist);
            }
            if let Some(Known::Damaged { cause, .. }) = cache.known(period, stamp) {
                return Err(cause.clone());
            }
        }
        let parsed = self.read_playlist(period).and_then(|data| {
            parse_period_playlist(period, self.container, &data, &self.limits.playlist)
        });
        match parsed {
            Ok(playlist) => {
                let playlist = Arc::new(playlist);
                self.learn(period, stamp, Known::Readable(Contents::of(&playlist)));
                self.lock_cache()
                    .store(self.limits, period, stamp, Arc::clone(&playlist), demand);
                Ok(playlist)
            }
            Err(error) => {
                if !matches!(error, PlaylistError::NotFound | PlaylistError::Io { .. }) {
                    let cause = error.clone();
                    self.learn(period, stamp, Known::Damaged { cause, reach: None });
                }
                Err(error)
            }
        }
    }

    /// Whether `period` takes no more records: its playlist ends with
    /// `#EXT-X-ENDLIST`, or a later period's playlist exists (a recorder
    /// that died never closed it, and its successor opens a new period).
    /// Reads the one period's playlist and lists the directory.
    ///
    /// # Errors
    ///
    /// [`ReadError::Playlist`] as [`Self::period`], [`ReadError::Io`] when
    /// the archive directory cannot be listed.
    pub fn period_is_closed(&self, period: PeriodNum) -> Result<bool, ReadError> {
        if self.period(period)?.closed {
            return Ok(true);
        }
        Ok(self
            .listing()?
            .last()
            .is_some_and(|newest| *newest > period))
    }

    /// The init bytes of `period`: the span its first fMP4 segment names.
    /// `None` when the period has no playlist or no segment carries an init
    /// (a TS period, or one with no segment yet). Reads only that period.
    ///
    /// # Errors
    ///
    /// [`ReadError::Playlist`] when the playlist is unreadable or invalid,
    /// and as [`Self::read`] for the init bytes.
    pub fn period_init(&self, period: PeriodNum) -> Result<Option<Bytes>, ReadError> {
        let contents = match self.contents(period) {
            Ok(contents) => contents,
            Err(PlaylistError::NotFound) => return Ok(None),
            Err(error) => return Err(error.into()),
        };
        let Some(span) = contents.summary.and_then(|s| s.init) else {
            return Ok(None);
        };
        self.read_span(period, span).map(Some)
    }

    /// The highest archived sequence number, or `None` for an archive that
    /// holds no segment, for a restarted route to number above.
    ///
    /// Sequence numbers rise with the period number, so only the newest
    /// period that holds a segment is read; an older period is never parsed.
    ///
    /// When that period's playlist is rejected (a corrupt line, a bad marker,
    /// a record after the end list) the floor is rebuilt from the longest
    /// prefix of it that parses and from the period's media file, and
    /// [`SeqFloor::repair`] says so: see [`FloorBasis`]. The rebuilt floor is
    /// never lower than the true last sequence. The damaged playlist is not
    /// touched.
    ///
    /// # Errors
    ///
    /// As [`Self::scan`], and [`ReadError::Playlist`] when the newest
    /// period's playlist exists but cannot be read (an I/O error, an oversize
    /// file), or is rejected and no floor at least as high as its true last
    /// sequence can be shown: its sequence numbers are unknown, so any floor
    /// could be too low and a restart would reuse them. Only a playlist that
    /// vanished between the listing and the read (evicted) is skipped.
    pub fn seq_floor(&self) -> Result<SeqFloor, ReadError> {
        for &period in self.listing()?.iter().rev() {
            match self.period(period) {
                Ok(playlist) => {
                    if let Some(seq) = playlist.segments.iter().map(|s| s.seq).max() {
                        return Ok(SeqFloor::read(Some(seq)));
                    }
                }
                Err(PlaylistError::NotFound) => {}
                Err(error @ (PlaylistError::Io { .. } | PlaylistError::TooLarge { .. })) => {
                    return Err(error.into());
                }
                Err(error) => return self.repaired_floor(period, error),
            }
        }
        Ok(SeqFloor::read(None))
    }

    /// Recover a period's init and fragment spans from its media file,
    /// refusing one that holds more than `max_fragments`.
    ///
    /// # Errors
    ///
    /// [`ReadError::Gone`] when the period was evicted,
    /// [`ReadError::Recover`] when the file is not a recoverable fMP4
    /// period.
    pub fn recover_spans(
        &self,
        period: PeriodNum,
        max_fragments: usize,
    ) -> Result<Vec<RecoveredBox>, ReadError> {
        let path = self
            .dir
            .join(layout::media_file_name(period, self.container));
        let mut file = File::open(&path).map_err(|e| io_read_error(period, e))?;
        count(&self.reads.media, 1);
        let file_len = file
            .metadata()
            .map_err(|e| ReadError::Io { kind: e.kind() })?
            .len();
        let mut scan = Fmp4Scan::new(file_len, max_fragments);
        let mut header = [0u8; BOX_HEADER_MAX];
        loop {
            match scan.step()? {
                ScanStep::Need { offset, len } => {
                    let Some(bytes) = header.get_mut(..len) else {
                        return Err(ReadError::Recover(RecoverError::UnexpectedSupply));
                    };
                    file.seek(SeekFrom::Start(offset))
                        .map_err(|e| ReadError::Io { kind: e.kind() })?;
                    file.read_exact(bytes)
                        .map_err(|e| ReadError::Io { kind: e.kind() })?;
                    count(&self.reads.media_bytes, bytes.len());
                    scan.supply(offset, bytes)?;
                }
                ScanStep::Done(spans) => return Ok(spans),
            }
        }
    }

    /// How many period playlists the cache holds.
    #[must_use]
    pub fn cached_periods(&self) -> usize {
        self.lock_cache().entries.len()
    }

    /// How many periods the index holds an entry for.
    #[must_use]
    pub fn indexed_periods(&self) -> usize {
        self.lock_cache().indexed_periods()
    }

    /// The numbers of the periods whose playlists exist, ascending. A missing
    /// archive directory is an empty archive.
    ///
    /// The directory is listed again only when its modification time is not
    /// the one of the last listing: a playlist created or removed by any
    /// process changes it. A listing taken so soon after a change that the
    /// next one could leave the same time is not reused.
    ///
    /// # Errors
    ///
    /// As [`Self::scan`].
    pub fn periods(&self) -> Result<Vec<PeriodNum>, ReadError> {
        Ok(self.listing()?.to_vec())
    }

    fn listing(&self) -> Result<Arc<[PeriodNum]>, ReadError> {
        count(&self.reads.statuses, 1);
        let directory = match fs::metadata(&self.dir) {
            Ok(metadata) => Stamp::of(&metadata),
            Err(e) => return self.no_listing(e),
        };
        if let Some(listed) = self.lock_cache().listed(directory) {
            return Ok(listed);
        }
        let settled = directory.is_settled_at(SystemTime::now());
        count(&self.reads.listings, 1);
        let entries = match fs::read_dir(&self.dir) {
            Ok(entries) => entries,
            Err(e) => return self.no_listing(e),
        };
        let mut periods = Vec::new();
        for entry in entries {
            let entry = entry.map_err(|e| ReadError::Io { kind: e.kind() })?;
            let name = entry.file_name();
            if let Some(ArchiveFile::Playlist(period)) = name
                .to_str()
                .and_then(|name| layout::classify(name, self.container))
            {
                periods.push(period);
            }
        }
        periods.sort_unstable();
        let periods: Arc<[PeriodNum]> = periods.into();
        self.lock_cache()
            .retain_listed(&periods, settled.then_some(directory));
        Ok(periods)
    }

    fn no_listing(&self, error: std::io::Error) -> Result<Arc<[PeriodNum]>, ReadError> {
        if error.kind() != std::io::ErrorKind::NotFound {
            return Err(ReadError::Io { kind: error.kind() });
        }
        let none: Arc<[PeriodNum]> = Arc::default();
        self.lock_cache().retain_listed(&none, None);
        Ok(none)
    }

    fn lock_cache(&self) -> MutexGuard<'_, Cache> {
        self.cache.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn read_span(&self, period: PeriodNum, span: ByteRange) -> Result<Bytes, ReadError> {
        let path = self
            .dir
            .join(layout::media_file_name(period, self.container));
        let mut file = File::open(&path).map_err(|e| io_read_error(period, e))?;
        count(&self.reads.media, 1);
        let file_len = file
            .metadata()
            .map_err(|e| ReadError::Io { kind: e.kind() })?
            .len();
        let span = checked_range(span, file_len)?;
        file.seek(SeekFrom::Start(span.offset()))
            .map_err(|e| ReadError::Io { kind: e.kind() })?;
        let len = usize::try_from(span.len())
            .map_err(|_| ReadError::RangeBeyondFile { span, file_len })?;
        let mut buf = vec![0u8; len];
        file.read_exact(&mut buf)
            .map_err(|e| ReadError::Io { kind: e.kind() })?;
        count(&self.reads.media_bytes, buf.len());
        Ok(Bytes::from(buf))
    }
}

/// A failure listing or reading the archives of one route's family.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum FamilyError {
    /// The route name cannot name an archive.
    #[error(transparent)]
    Name(#[from] ConfigError),
    /// The archive root exists but cannot be listed, so the family's
    /// membership is unknown.
    #[error("archive root {} cannot be listed: {source}", root.display())]
    #[non_exhaustive]
    List {
        /// The archive root.
        root: PathBuf,
        /// Why the listing failed.
        #[source]
        source: std::io::Error,
    },
    /// A member archive, or one of its period playlists, exists but cannot be
    /// read.
    #[error("archive {archive} cannot be read: {source}")]
    #[non_exhaustive]
    Read {
        /// The member archive's directory name.
        archive: String,
        /// Why the read failed.
        #[source]
        source: ReadError,
    },
}

/// The non-default program archives of route `route` under `root`; none when
/// `root` does not exist yet.
///
/// # Errors
///
/// [`FamilyError::List`] when `root` exists but cannot be listed: an
/// unlistable root is never reported as an empty family.
pub fn family(root: &Path, route: &str) -> Result<Vec<ProgramArchive>, FamilyError> {
    let list_error = |source| FamilyError::List {
        root: root.to_path_buf(),
        source,
    };
    let entries = match fs::read_dir(root) {
        Ok(entries) => entries,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(list_error(e)),
    };
    let mut archives = Vec::new();
    for entry in entries {
        let entry = entry.map_err(list_error)?;
        if let Some(archive) = entry
            .file_name()
            .to_str()
            .and_then(|name| ProgramArchive::from_dir_name(route, name))
        {
            archives.push(archive);
        }
    }
    archives.sort_unstable();
    Ok(archives)
}

/// The highest archived sequence number of every archive of route `route`:
/// the default archive (always present, `None` when empty or missing) and each
/// program archive found under `root`. Each is opened under the route's own
/// spelling of its name. A floor rebuilt from a damaged newest period says so
/// in [`SeqFloor::repair`]; the caller reports it.
///
/// # Errors
///
/// [`FamilyError::Name`] for a route name that cannot name an archive,
/// [`FamilyError::List`] as [`family`], and [`FamilyError::Read`] when a
/// member archive cannot be read: a restarted route must fail rather than
/// number from `0` over an archive that may hold higher sequences.
pub fn family_seq_floors(
    root: &Path,
    route: &str,
    container: ArchiveContainer,
    limits: CacheLimits,
) -> Result<BTreeMap<ProgramArchive, SeqFloor>, FamilyError> {
    ProgramArchive::Default.dir_name(route)?;
    let mut members = vec![ProgramArchive::Default];
    members.extend(family(root, route)?);
    let mut floors = BTreeMap::new();
    for member in members {
        let name = member.dir_name(route)?;
        let floor = FsArchive::open(root, &name, container, limits)
            .seq_floor()
            .map_err(|source| FamilyError::Read {
                archive: name.as_str().to_owned(),
                source,
            })?;
        floors.insert(member, floor);
    }
    Ok(floors)
}

fn read_bounded_playlist(
    path: &Path,
    limits: &broadcast_hls::limits::Limits,
) -> Result<Vec<u8>, PlaylistError> {
    let limit = Limit::new("archive period playlist", limits.max_playlist_bytes as u64);
    read_file_bounded(path, limit).map_err(playlist_read_error)
}

fn playlist_read_error(error: BoundedReadError) -> PlaylistError {
    match error {
        BoundedReadError::TooLarge {
            limit_name,
            limit_bytes,
            ..
        } => PlaylistError::TooLarge {
            limit_name,
            limit_bytes,
        },
        BoundedReadError::Io(error) if error.kind() == std::io::ErrorKind::NotFound => {
            PlaylistError::NotFound
        }
        BoundedReadError::Io(error) => PlaylistError::Io { kind: error.kind() },
        _ => PlaylistError::Io {
            kind: std::io::ErrorKind::InvalidData,
        },
    }
}

fn io_playlist_error(error: std::io::Error) -> PlaylistError {
    if error.kind() == std::io::ErrorKind::NotFound {
        PlaylistError::NotFound
    } else {
        PlaylistError::Io { kind: error.kind() }
    }
}

fn io_read_error(period: PeriodNum, error: std::io::Error) -> ReadError {
    if error.kind() == std::io::ErrorKind::NotFound {
        ReadError::Gone { period }
    } else {
        ReadError::Io { kind: error.kind() }
    }
}

#[cfg(test)]
mod tests {
    fn test_limits() -> CacheLimits {
        CacheLimits::for_profile(broadcast_core::Profile::Headend)
            .with_entries(4096)
            .with_segments(65_536)
            .with_playlist(test_harness::limits::hls())
    }
    use super::index::CacheEntry;
    use super::*;
    use crate::read::ArchivedSegment;

    fn playlist(segments: usize) -> Arc<PeriodPlaylist> {
        let one = ArchivedSegment::new(
            SegmentSeq::new(0),
            Instant::ZERO,
            std::time::Duration::from_secs(2),
            PeriodNum::new(0),
            ByteRange::new(0, 1),
        );
        Arc::new(PeriodPlaylist {
            segments: vec![one; segments],
            programmes: Vec::new(),
            closed: true,
            torn_bytes: 0,
            torn_records: 0,
            untimed_segments: 0,
            discontinuities_before: Some(0),
        })
    }

    fn entry(segments: usize, last_used: u64) -> CacheEntry {
        CacheEntry {
            stamp: Stamp::default(),
            playlist: playlist(segments),
            last_used,
            reused: false,
        }
    }

    #[test]
    fn a_failed_media_sync_is_reported_not_swallowed() {
        let dir = test_fixtures::process::scratch_dir("dvr-sync");
        let media = dir.join(layout::media_file_name(
            PeriodNum::new(0),
            ArchiveContainer::Ts,
        ));
        fs::write(&media, b"bytes").expect("media");
        let mut permissions = fs::metadata(&media).expect("meta").permissions();
        permissions.set_readonly(true);
        fs::set_permissions(&media, permissions).expect("readonly");
        let result = store_op(
            &dir,
            ArchiveContainer::Ts,
            &StoreOp::SyncData {
                period: PeriodNum::new(0),
            },
        );
        let _ = fs::remove_dir_all(&dir);
        assert_eq!(
            result.map_err(|failed| failed.failure),
            Err(StoreFailure::Io(std::io::ErrorKind::PermissionDenied))
        );
    }

    #[test]
    fn a_missing_playlist_is_not_a_sync_failure() {
        let dir = test_fixtures::process::scratch_dir("dvr-sync-ok");
        let media = dir.join(layout::media_file_name(
            PeriodNum::new(0),
            ArchiveContainer::Ts,
        ));
        fs::write(&media, b"bytes").expect("media");
        let result = store_op(
            &dir,
            ArchiveContainer::Ts,
            &StoreOp::SyncData {
                period: PeriodNum::new(0),
            },
        );
        let _ = fs::remove_dir_all(&dir);
        assert_eq!(result.map_err(|failed| failed.failure), Ok(()));
    }

    fn archive(tag: &str) -> FsArchive {
        FsArchive::open(
            Path::new(tag),
            &ArchiveName::new("a").expect("name"),
            ArchiveContainer::Fmp4,
            test_limits(),
        )
    }

    #[test]
    fn a_vanished_playlist_is_not_found_and_an_unreadable_one_is_io() {
        let root = test_fixtures::process::scratch_dir("dvr-runtime-typed-errors");
        let dir = root.join("a");
        std::fs::create_dir_all(&dir).expect("dir");
        let name = ArchiveName::new("a").expect("name");
        let archive = FsArchive::open(&root, &name, ArchiveContainer::Ts, test_limits());
        let playlist = dir.join("p0.m3u8");
        std::fs::write(&playlist, b"#EXTM3U\n").expect("write");
        assert!(matches!(
            archive.period(PeriodNum::new(0)),
            Err(PlaylistError::Hls(_))
        ));
        std::fs::remove_file(&playlist).expect("remove");
        assert!(matches!(
            archive.period(PeriodNum::new(0)),
            Err(PlaylistError::NotFound)
        ));
        std::fs::write(&playlist, b"#EXTM3U\n").expect("write");
        let mut perms = std::fs::metadata(&playlist).expect("meta").permissions();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            perms.set_mode(0o000);
            std::fs::set_permissions(&playlist, perms).expect("chmod");
            let result = archive.period(PeriodNum::new(0));
            let mut restore = std::fs::metadata(&playlist).expect("meta").permissions();
            restore.set_mode(0o644);
            std::fs::set_permissions(&playlist, restore).expect("restore");
            if !running_as_root() {
                assert!(
                    matches!(result, Err(PlaylistError::Io { .. })),
                    "expected an I/O error, got {result:?}"
                );
            }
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

    #[test]
    fn an_oversize_playlist_is_a_typed_too_large_error() {
        let root = test_fixtures::process::scratch_dir("dvr-runtime-oversize-playlist");
        let dir = root.join("a");
        std::fs::create_dir_all(&dir).expect("dir");
        let name = ArchiveName::new("a").expect("name");
        let archive = FsArchive::open(&root, &name, ArchiveContainer::Ts, test_limits());
        let playlist = dir.join("p0.m3u8");
        std::fs::write(
            &playlist,
            vec![b'#'; test_harness::limits::hls().max_playlist_bytes + 1],
        )
        .expect("write");
        let result = archive.period(PeriodNum::new(0));
        let _ = std::fs::remove_dir_all(&root);
        assert!(
            matches!(
                result,
                Err(PlaylistError::TooLarge {
                    limit_name: "archive period playlist",
                    limit_bytes,
                }) if limit_bytes == test_harness::limits::hls().max_playlist_bytes as u64
            ),
            "a playlist past the playlist byte ceiling must name the limit, got {result:?}"
        );
    }

    #[test]
    fn the_cache_evicts_only_the_least_recently_used_entry_at_the_exact_bound() {
        let archive = archive("first");
        for tick in 0..test_limits().entries as u64 {
            archive.lock_cache().entries.insert(
                PeriodNum::new(u32::try_from(tick).expect("tick")),
                entry(1, tick),
            );
        }
        archive
            .lock_cache()
            .enforce_bounds(archive.limits, PeriodNum::new(0));
        assert_eq!(archive.cached_periods(), test_limits().entries);
        archive.lock_cache().entries.insert(
            PeriodNum::new(u32::try_from(test_limits().entries).expect("period")),
            entry(1, test_limits().entries as u64),
        );
        archive
            .lock_cache()
            .enforce_bounds(archive.limits, PeriodNum::new(test_limits().entries as u32));
        assert_eq!(archive.cached_periods(), test_limits().entries);
        assert!(
            !archive
                .lock_cache()
                .entries
                .contains_key(&PeriodNum::new(0))
        );
        assert!(
            archive
                .lock_cache()
                .entries
                .contains_key(&PeriodNum::new(test_limits().entries as u32))
        );
    }

    #[test]
    fn two_archives_bound_their_caches_independently() {
        let first = archive("first");
        let second = archive("second");
        first
            .lock_cache()
            .entries
            .insert(PeriodNum::new(0), entry(1, 0));
        second
            .lock_cache()
            .entries
            .insert(PeriodNum::new(0), entry(1, 0));
        second
            .lock_cache()
            .entries
            .insert(PeriodNum::new(1), entry(1, 1));
        first
            .lock_cache()
            .enforce_bounds(first.limits, PeriodNum::new(0));
        second
            .lock_cache()
            .enforce_bounds(second.limits, PeriodNum::new(1));
        assert_eq!(first.cached_periods(), 1);
        assert_eq!(second.cached_periods(), 2);
    }

    #[test]
    fn the_cache_is_bounded_by_total_segments() {
        let per_entry = test_limits().segments / 4 + 1;
        let archive = archive("first");
        for tick in 0..4u64 {
            archive.lock_cache().entries.insert(
                PeriodNum::new(u32::try_from(tick).expect("tick")),
                entry(per_entry, tick),
            );
        }
        archive
            .lock_cache()
            .enforce_bounds(archive.limits, PeriodNum::new(3));
        let total: usize = archive
            .lock_cache()
            .entries
            .values()
            .map(|entry| entry.playlist.segments.len())
            .sum();
        assert!(total <= test_limits().segments, "total segments {total}");
        assert!(
            archive.cached_periods() < 4,
            "the oldest entries were evicted"
        );
        assert!(
            archive
                .lock_cache()
                .entries
                .contains_key(&PeriodNum::new(3))
        );
    }

    #[test]
    fn cache_presets_pin_the_server_and_headend_values() {
        use broadcast_core::Profile;
        let server = CacheLimits::for_profile(Profile::Server);
        assert_eq!(server.entries, 256);
        assert_eq!(server.segments, 64 << 10);
        assert_eq!(server.playlist.max_playlist_bytes, 64 << 20);
        let headend = CacheLimits::for_profile(Profile::Headend);
        assert_eq!(headend.entries, 1024);
        assert_eq!(headend.playlist.max_segment_bytes, 64 << 20);
    }

    #[test]
    fn cache_segment_cap_is_equal_on_every_profile() {
        use broadcast_core::Profile;
        for profile in Profile::ALL {
            assert_eq!(
                CacheLimits::for_profile(profile).playlist.max_segment_bytes,
                64 << 20
            );
        }
    }

    #[test]
    fn cache_caps_grow_with_the_profile() {
        use broadcast_core::Profile;
        let values = Profile::ALL.map(|p| {
            let l = CacheLimits::for_profile(p);
            [
                l.entries,
                l.segments,
                l.playlist.max_playlist_bytes,
                l.playlist.max_segments,
            ]
        });
        assert!(
            values
                .windows(2)
                .all(|w| w[0].iter().zip(w[1].iter()).all(|(a, b)| a <= b))
        );
    }
}
