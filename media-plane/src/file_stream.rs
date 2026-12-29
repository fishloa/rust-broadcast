//! Bounded-memory file playout: a TS/FLV/MP4/PS/Matroska file is fed to an
//! incremental demuxer, merged across tracks in presentation order and released
//! under a wall-clock pacing gate, so live memory is a function of
//! [`FileStreamLimits`] and never of the file's length (issue #4057).
//!
//! Sans-IO: the caller owns the file handle, feeds the bytes the session asks
//! for (a forward chunk, an absolute byte range, or end of input) and answers
//! [`FileDemand::Rewind`] by seeking back to offset 0. The session never opens
//! a file and never reads a clock beyond the wall-clock instants pacing
//! compares against.

use std::collections::HashMap;
use std::collections::VecDeque;
use std::num::NonZeroUsize;
use std::time::Duration;

use broadcast_common::clock33::{WRAP_33BIT, unwrap_delta};
use broadcast_core::damage::{Damage, DamageKind, Severity};
use broadcast_core::ids::TrackId;
use broadcast_core::stage::{self, Demand, Stage};
use bytes::Bytes;
use transmux::TsDemuxLimits;
use transmux::matroska_demux::{MatroskaDemux, MatroskaDemuxConfig, MatroskaInput};
use transmux::mp4_demux::{Mp4Demux, Mp4DemuxConfig, Mp4Input};
use transmux::ps_demux::PsDemuxLimits;
use transmux::{
    DemuxEvent, Sample, StreamingFlvDemux, StreamingPsDemux, StreamingTsDemux, TrackSpec,
};

use crate::file_source::{
    ADJACENT_PAIR_LEN, FileReaderError, PassRange, advance_offsets, secs_to_duration,
    ticks_to_duration,
};
use crate::ingress::{ProgramId, SessionEvent};
use crate::trunk::RetentionClass;

/// How many passes over the file a session plays.
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Looping {
    /// One pass, then the session is done.
    Once,
    /// The file is replayed until `n` passes have been played (`Passes(0)` and `Passes(1)`
    /// play one).
    Passes(u32),
    /// The file is replayed without end.
    Forever,
}

impl Looping {
    /// Label.
    #[must_use]
    pub const fn name(&self) -> &'static str {
        match self {
            Self::Once => "once",
            Self::Passes(_) => "passes",
            Self::Forever => "forever",
        }
    }
}

broadcast_core::impl_spec_display!(Looping);

/// The container whose bytes the session demuxes.
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StreamContainer {
    /// MPEG-2 transport stream ([`StreamingTsDemux`]).
    MpegTs,
    /// Flash Video ([`StreamingFlvDemux`]).
    Flv,
    /// ISO base media file format, progressive or fragmented
    /// ([`Mp4Demux`]).
    Mp4,
    /// MPEG-1/2 Program Stream ([`StreamingPsDemux`]).
    MpegPs,
    /// Matroska / WebM ([`MatroskaDemux`]).
    Matroska,
}

impl StreamContainer {
    /// Whether the session reaches this container's bytes by absolute range
    /// rather than as a forward chunk stream (MP4 and Matroska).
    #[must_use]
    pub fn reads_by_range(&self) -> bool {
        matches!(self, StreamContainer::Mp4 | StreamContainer::Matroska)
    }

    /// Stable label for this container.
    pub fn name(&self) -> &'static str {
        match self {
            StreamContainer::MpegTs => "mpeg-ts",
            StreamContainer::Flv => "flv",
            StreamContainer::Mp4 => "mp4",
            StreamContainer::MpegPs => "mpeg-ps",
            StreamContainer::Matroska => "matroska",
        }
    }
}

broadcast_core::impl_spec_display!(StreamContainer);

/// The memory and merge bounds of a [`StreamingFileSession`]. Every field is
/// the caller's: the library supplies no number, so a host states exactly how
/// much memory a playout may hold.
///
/// The library supplies no value for any field:
///
/// ```compile_fail
/// let _ = media_plane::file_stream::FileStreamLimits::default();
/// ```
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct FileStreamLimits {
    /// Bytes of demuxed samples held ahead of the pacing clock.
    pub max_queued_bytes: usize,
    /// Media time held ahead of the pacing clock.
    pub read_ahead: Duration,
    /// How far one track may trail another in the file before the merge
    /// stops waiting for it.
    pub interleave_skew: Duration,
    /// Media time the session waits at the start of a pass for every track
    /// to appear before announcing.
    pub start_window: Duration,
    /// Bytes fed before the start window closes regardless.
    pub start_window_bytes: usize,
    /// Distinct presentation times kept to measure the frame period; above
    /// the deepest decoder reorder of the streams played.
    pub pts_window: usize,
    /// The most samples one drain of a paced session (the polls from one
    /// call to the one that returns `None`) hands out before the controller
    /// loop gets control back; the next drain starts a fresh budget. A stall (a slow disk, a busy
    /// blocking pool) makes a whole stretch of the file due at once; without
    /// a bound a single drain could publish all of it, and any ring sized to
    /// absorb that would have to be sized to the file.
    pub max_samples_per_drain: NonZeroUsize,
    /// The MP4 stage's caller policy: the byte-range read window and the
    /// input's total length. A file playout sets the length so the stage can
    /// reach end of input.
    pub mp4: Mp4DemuxConfig,
    /// The Matroska stage's caller policy: the hostile-input caps and the
    /// input's total length, set by a file playout for the same reason.
    pub matroska: MatroskaDemuxConfig,
    /// The Transport Stream stage's bounds.
    pub ts: TsDemuxLimits,
    /// The Program Stream stage's hostile-input bounds.
    pub ps: PsDemuxLimits,
    /// The FLV stage's bounds.
    pub flv: transmux::FlvDemuxLimits,
}

/// One input to [`StreamingFileSession`]: the next file bytes, or the end of
/// the file.
#[non_exhaustive]
pub enum FileInput<'a> {
    /// The next chunk of the file, at the caller's current offset.
    Bytes(&'a [u8]),
    /// The bytes at `offset`, answering a [`FileDemand::BytesAt`]. `bytes`
    /// may be shorter than requested only when the file ends there.
    At {
        /// Absolute file offset of the first byte.
        offset: u64,
        /// The bytes themselves.
        bytes: Bytes,
    },
    /// The caller reached the end of the file.
    Eof,
}

impl FileInput<'_> {
    /// Stable label for this input.
    pub fn name(&self) -> &'static str {
        match self {
            FileInput::Bytes(_) => "bytes",
            FileInput::At { .. } => "at",
            FileInput::Eof => "eof",
        }
    }
}

broadcast_core::impl_spec_display!(FileInput<'_>);

/// What the session needs from the caller next.
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FileDemand {
    /// Feed the next chunk of the file.
    Bytes,
    /// Feed the `len` bytes at absolute `offset`.
    BytesAt {
        /// Absolute file offset of the first byte.
        offset: u64,
        /// How many bytes are wanted.
        len: usize,
    },
    /// The pass has consumed its input: feed [`FileInput::Eof`].
    Eof,
    /// Seek the file to offset 0, then feed.
    Rewind,
    /// Nothing wanted until `next_due()`.
    Wait,
    /// The session has finished; drop the file.
    Done,
}

impl FileDemand {
    /// Stable label for this demand.
    pub fn name(&self) -> &'static str {
        match self {
            FileDemand::Bytes => "bytes",
            FileDemand::BytesAt { .. } => "bytes-at",
            FileDemand::Eof => "eof",
            FileDemand::Rewind => "rewind",
            FileDemand::Wait => "wait",
            FileDemand::Done => "done",
        }
    }
}

broadcast_core::impl_spec_display!(FileDemand);

/// The demuxer the session drives, one variant per supported container.
enum Demux {
    /// MPEG-2 TS.
    Ts(Box<StreamingTsDemux>),
    /// FLV.
    Flv(StreamingFlvDemux),
    /// ISO base media file format (seekable byte ranges).
    Mp4(Box<Mp4Demux>),
    /// MPEG-1/2 Program Stream.
    Ps(StreamingPsDemux),
    /// Matroska / WebM (seekable byte ranges).
    Matroska(Box<MatroskaDemux>),
}

impl Demux {
    fn new(container: StreamContainer, limits: &FileStreamLimits) -> Self {
        match container {
            StreamContainer::MpegTs => Demux::Ts(Box::new(StreamingTsDemux::new(limits.ts))),
            StreamContainer::Flv => Demux::Flv(StreamingFlvDemux::new(limits.flv)),
            StreamContainer::Mp4 => Demux::Mp4(Box::new(Mp4Demux::seekable(limits.mp4.clone()))),
            StreamContainer::MpegPs => Demux::Ps(StreamingPsDemux::new(limits.ps)),
            StreamContainer::Matroska => {
                Demux::Matroska(Box::new(MatroskaDemux::seekable(limits.matroska.clone())))
            }
        }
    }

    fn map_matroska(error: transmux::Error) -> FileReaderError {
        match error {
            transmux::Error::NoMatroskaPlayableTrack { .. } => FileReaderError::NoPlayableSamples,
            other => FileReaderError::Demux(other),
        }
    }

    fn feed(&mut self, input: FileInput<'_>) -> Result<(), FileReaderError> {
        match (self, input) {
            (Demux::Ts(demux), FileInput::Bytes(bytes)) => {
                demux.feed(bytes).map_err(FileReaderError::Demux)
            }
            (Demux::Flv(demux), FileInput::Bytes(bytes)) => {
                demux.feed(bytes).map_err(FileReaderError::Flv)
            }
            (Demux::Ps(demux), FileInput::Bytes(bytes)) => demux
                .feed(bytes, stage::Instant::ZERO)
                .map_err(FileReaderError::Demux),
            (Demux::Mp4(demux), FileInput::At { offset, bytes }) => demux
                .feed(Mp4Input::At { offset, bytes }, stage::Instant::ZERO)
                .map_err(FileReaderError::Demux),
            (Demux::Matroska(demux), FileInput::At { offset, bytes }) => demux
                .feed(MatroskaInput::At { offset, bytes }, stage::Instant::ZERO)
                .map_err(Self::map_matroska),
            (demux, input) => Err(FileReaderError::WrongInput {
                container: demux.container_name(),
                input: input.name(),
            }),
        }
    }

    fn poll_event(&mut self) -> Option<DemuxEvent> {
        match self {
            Demux::Ts(demux) => demux.poll_event(),
            Demux::Flv(demux) => demux.poll_event(),
            Demux::Mp4(demux) => demux.poll(),
            Demux::Ps(demux) => demux.poll(),
            Demux::Matroska(demux) => demux.poll(),
        }
    }

    fn finish(&mut self) -> Result<(), FileReaderError> {
        match self {
            Demux::Ts(demux) => demux.finish().map_err(FileReaderError::Demux),
            Demux::Flv(demux) => demux.finish().map_err(FileReaderError::Flv),
            Demux::Mp4(demux) => demux.finish().map_err(FileReaderError::Demux),
            Demux::Ps(demux) => demux.finish().map_err(FileReaderError::Demux),
            Demux::Matroska(demux) => demux.finish().map_err(Self::map_matroska),
        }
    }

    /// The absolute byte range the stage wants next, when it reads by range.
    fn at_demand(&self) -> Option<(u64, usize)> {
        match self {
            Demux::Mp4(demux) => match demux.demand() {
                Demand::At { offset, len } => Some((offset, len)),
                _ => None,
            },
            Demux::Matroska(demux) => match demux.demand() {
                Demand::At { offset, len } => Some((offset, len)),
                _ => None,
            },
            _ => None,
        }
    }

    fn container_name(&self) -> &'static str {
        match self {
            Demux::Ts(_) => StreamContainer::MpegTs.name(),
            Demux::Flv(_) => StreamContainer::Flv.name(),
            Demux::Mp4(_) => StreamContainer::Mp4.name(),
            Demux::Ps(_) => StreamContainer::MpegPs.name(),
            Demux::Matroska(_) => StreamContainer::Matroska.name(),
        }
    }
}

/// The session's lifecycle within (and across) passes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Phase {
    /// Accepting bytes for the current pass.
    Streaming,
    /// End of input seen; the pass's queues are draining before the loop
    /// decision takes effect.
    Flushing,
    /// A new pass is wanted: the caller seeks to offset 0 and feeds again.
    Rewinding,
    /// The session has finished and will emit nothing more.
    Done,
}

/// One demuxed sample waiting for its release slot.
struct QueuedSample {
    sample: Sample,
    /// Presentation time in seconds, across-track comparable.
    due: f64,
    /// Decode time in seconds, the intra-track merge tie-break.
    decode: f64,
}

/// One track's streaming state: its spec, its own output queue, and the
/// per-pass accumulators the loop offsets and frame period are derived from.
struct StreamTrack {
    spec: TrackSpec,
    timescale: f64,
    queue: VecDeque<QueuedSample>,
    queued_bytes: usize,
    /// The container removed the track: its queued samples still go out, then
    /// the track is dropped.
    removed: bool,
    /// The largest presentation time currently queued on this track.
    latest_due: Option<f64>,
    /// Previous raw/widened presentation time, for the 33-bit wrap unroller.
    unroll: Option<(u64, i128)>,
    range_min: Option<i64>,
    range_max: Option<i64>,
    frame_ticks: Option<i64>,
    fallback_duration: Option<i64>,
    window: Vec<i64>,
    evicted_floor: Option<i64>,
    pts_window: usize,
}

impl StreamTrack {
    fn new(spec: TrackSpec, pts_window: usize) -> Self {
        Self {
            timescale: f64::from(spec.timescale.get()),
            spec,
            queue: VecDeque::new(),
            queued_bytes: 0,
            removed: false,
            latest_due: None,
            unroll: None,
            range_min: None,
            range_max: None,
            frame_ticks: None,
            fallback_duration: None,
            window: Vec::new(),
            evicted_floor: None,
            pts_window,
        }
    }

    fn observe(&mut self, pts: i64, duration: Option<i64>) {
        self.range_min = Some(self.range_min.map_or(pts, |min| min.min(pts)));
        self.range_max = Some(self.range_max.map_or(pts, |max| max.max(pts)));
        if self.fallback_duration.is_none()
            && let Some(duration) = duration.filter(|value| *value > 0)
        {
            self.fallback_duration = Some(duration);
        }
        self.observe_gap(pts);
    }

    /// Insert `pts` into the sorted window and, when the window overflows,
    /// compare the departing smallest value with its successor. All adjacent
    /// gaps of the distinct presentation times are measured exactly once.
    fn observe_gap(&mut self, pts: i64) {
        if let Some(floor) = self.evicted_floor
            && pts <= floor
        {
            return;
        }
        match self.window.binary_search(&pts) {
            Ok(_) => return,
            Err(position) => self.window.insert(position, pts),
        }
        while self.window.len() > self.pts_window.max(1) {
            let removed = self.window.remove(0);
            self.evicted_floor = Some(removed);
            if let Some(&next) = self.window.first() {
                self.record_gap(next.saturating_sub(removed));
            }
        }
    }

    fn record_gap(&mut self, gap: i64) {
        if gap > 0 {
            self.frame_ticks = Some(self.frame_ticks.map_or(gap, |frame| frame.min(gap)));
        }
    }

    fn drain_window(&mut self) {
        let mut frame = self.frame_ticks;
        for pair in self.window.windows(ADJACENT_PAIR_LEN) {
            let gap = pair[1].saturating_sub(pair[0]);
            if gap > 0 {
                frame = Some(frame.map_or(gap, |current| current.min(gap)));
            }
        }
        self.frame_ticks = frame;
    }

    /// Whether the pass gives this track a length at all: a span between its
    /// samples, a measured gap or a sample duration.
    fn has_period(&mut self) -> bool {
        self.drain_window();
        let span = match (self.range_min, self.range_max) {
            (Some(min), Some(max)) => max.saturating_sub(min),
            _ => 0,
        };
        span > 0 || self.frame_ticks.or(self.fallback_duration).is_some()
    }

    /// This pass's span/frame as the loop arithmetic consumes it.
    fn pass_range(&mut self) -> PassRange {
        self.drain_window();
        let Some(min) = self.range_min else {
            return PassRange {
                span_ticks: 0,
                frame_ticks: 1,
                span: Duration::ZERO,
                frame: Duration::ZERO,
            };
        };
        let max = self.range_max.unwrap_or(min);
        let span_ticks = max.checked_sub(min).unwrap_or(0);
        let frame_ticks = self
            .frame_ticks
            .or(self.fallback_duration)
            .filter(|frame| *frame > 0)
            .unwrap_or(1);
        PassRange {
            span_ticks,
            frame_ticks,
            span: ticks_to_duration(span_ticks, self.spec.timescale),
            frame: ticks_to_duration(frame_ticks, self.spec.timescale),
        }
    }
}

/// A bounded-memory streaming file session: one container file played into
/// [`SessionEvent`]s, never held whole.
pub struct StreamingFileSession {
    container: StreamContainer,
    program: ProgramId,
    looping: Looping,
    pace: bool,
    limits: FileStreamLimits,
    /// Latest caller-supplied stage instant, used for pacing.
    now: stage::Instant,
    demux: Option<Demux>,
    phase: Phase,
    established: bool,
    /// The spec set last announced, so a late track or a changed spec on a
    /// later pass produces a fresh `NewProgram`.
    announced_specs: Option<Vec<TrackSpec>>,
    tracks: Vec<StreamTrack>,
    /// Per-track loop offset applied at release, keyed by track id.
    pass_offsets: HashMap<TrackId, i64>,
    /// The offsets the next pass starts with, computed at end of input.
    next_offsets: HashMap<TrackId, i64>,
    latest_seen: Option<f64>,
    /// Contiguous media time observed since the pass began: a jump larger
    /// than the start window is a discontinuity and does not advance it.
    start_progress: f64,
    bytes_fed: usize,
    tracks_resolved: bool,
    start_closed: bool,
    pass_wall_start: Option<stage::Instant>,
    /// How long the finished pass takes on the wall clock; the next pass
    /// starts that long after this one's first sample was released.
    next_pass_length: Option<Duration>,
    pass_first_due: Option<f64>,
    drained_this_feed: usize,
    /// The last drain stopped at `max_samples_per_drain`: the next one starts
    /// a fresh budget, and the host is told to come back at once.
    drain_limited: bool,
    /// Reports the reader published, waiting to be handed out in order.
    damage: VecDeque<SessionEvent>,
    loops_done: u32,
    loop_next: bool,
    done: bool,
}

impl StreamingFileSession {
    /// Build a session for `container`, replaying it as `looping` says and
    /// pacing against the stage clock's `now` when `pace` is set.
    pub fn new(
        container: StreamContainer,
        program: ProgramId,
        looping: Looping,
        pace: bool,
        limits: FileStreamLimits,
    ) -> Self {
        let demux = Demux::new(container, &limits);
        Self {
            container,
            program,
            looping,
            pace,
            limits,
            now: stage::Instant::ZERO,
            demux: Some(demux),
            phase: Phase::Streaming,
            established: false,
            announced_specs: None,
            tracks: Vec::new(),
            pass_offsets: HashMap::new(),
            next_offsets: HashMap::new(),
            latest_seen: None,
            start_progress: 0.0,
            bytes_fed: 0,
            tracks_resolved: false,
            start_closed: false,
            pass_wall_start: None,
            next_pass_length: None,
            pass_first_due: None,
            drained_this_feed: 0,
            drain_limited: false,
            damage: VecDeque::new(),
            loops_done: 0,
            loop_next: false,
            done: false,
        }
    }

    /// Advance the caller's stage clock without feeding bytes. A host whose
    /// pacing wait completes with no new input calls this before polling again.
    pub fn on_stage_now(&mut self, now: stage::Instant) {
        self.now = now;
    }

    /// What the caller should do next.
    pub fn file_demand(&self) -> FileDemand {
        match self.phase {
            Phase::Done => FileDemand::Done,
            Phase::Rewinding => FileDemand::Rewind,
            Phase::Flushing => FileDemand::Wait,
            Phase::Streaming => {
                if self.container.reads_by_range() {
                    let Some(demux) = self.demux.as_ref() else {
                        return FileDemand::Eof;
                    };
                    let Some((offset, len)) = demux.at_demand() else {
                        return FileDemand::Eof;
                    };
                    if self.start_window_closed()
                        && (self.queued_bytes() >= self.limits.max_queued_bytes
                            || self.queued_media_time() >= self.limits.read_ahead.as_secs_f64())
                    {
                        return FileDemand::Wait;
                    }
                    return FileDemand::BytesAt { offset, len };
                }
                if !self.start_window_closed() {
                    // Before the program is announced the hold cap must not
                    // stop the feed short of the start window's own byte cap,
                    // or a container whose tracks all appear at the start
                    // (FLV never reports `TracksResolved`) would stall with a
                    // full hold and an open window.
                    if self.bytes_fed < self.limits.start_window_bytes {
                        return FileDemand::Bytes;
                    }
                    return FileDemand::Wait;
                }
                if self.queued_bytes() < self.limits.max_queued_bytes
                    && self.queued_media_time() < self.limits.read_ahead.as_secs_f64()
                {
                    FileDemand::Bytes
                } else {
                    FileDemand::Wait
                }
            }
        }
    }

    /// The caller-clock instant the next merge front is due, for the caller to
    /// sleep until. `None` when nothing is queued, pacing is off, or the
    /// deadline does not fit the clock.
    pub fn next_due(&self) -> Option<stage::Instant> {
        if !self.pace {
            return None;
        }
        if self.drain_limited {
            return Some(self.now);
        }
        let (_, front) = self.min_front()?;
        let base = self.pass_wall_start?;
        let first = self.pass_first_due.unwrap_or(front.due);
        let relative = (front.due - first).max(0.0);
        let wait = secs_to_duration(relative).ok()?;
        base.checked_add(wait)
    }

    /// `true` once the session has finished and nothing further will be
    /// emitted.
    pub fn drained(&self) -> bool {
        self.done
    }

    /// Acknowledge the caller's rewind: the next demand describes the new
    /// pass. A container that reads by absolute byte range needs this after it
    /// has repositioned the file and before it reads again; a forward-only
    /// container moves on by feeding its first chunk.
    pub fn rewound(&mut self) {
        if self.phase == Phase::Rewinding {
            self.phase = Phase::Streaming;
        }
    }

    fn queued_bytes(&self) -> usize {
        self.tracks.iter().map(|track| track.queued_bytes).sum()
    }

    /// The media time from the earliest queued presentation time to the
    /// latest one seen on any track.
    fn queued_media_time(&self) -> f64 {
        let Some((_, front)) = self.min_front() else {
            return 0.0;
        };
        let latest = self
            .tracks
            .iter()
            .filter_map(|track| track.latest_due)
            .reduce(f64::max)
            .unwrap_or(front.due);
        (latest - front.due).max(0.0)
    }

    /// The merge front: the queued sample with the smallest presentation
    /// time, ties broken by track index then decode time — the same key
    /// the whole-file reference path in `test_harness` uses.
    fn min_front(&self) -> Option<(usize, &QueuedSample)> {
        let mut best: Option<(usize, &QueuedSample)> = None;
        for (index, track) in self.tracks.iter().enumerate() {
            let Some(front) = track.queue.front() else {
                continue;
            };
            let better = match best {
                None => true,
                Some((best_index, current)) => front
                    .due
                    .total_cmp(&current.due)
                    .then(index.cmp(&best_index))
                    .then(front.decode.total_cmp(&current.decode))
                    .is_lt(),
            };
            if better {
                best = Some((index, front));
            }
        }
        best
    }
}

impl StreamingFileSession {
    fn drain_events(&mut self) -> Result<(), FileReaderError> {
        loop {
            let Some(event) = self.demux.as_mut().and_then(Demux::poll_event) else {
                return Ok(());
            };
            match event {
                DemuxEvent::TrackAdded(spec) | DemuxEvent::TrackUpdated(spec) => {
                    self.upsert_track(spec);
                }
                DemuxEvent::TrackRemoved { track_id, .. } => {
                    for track in &mut self.tracks {
                        if track.spec.track_id == track_id {
                            track.removed = true;
                        }
                    }
                }
                DemuxEvent::TracksResolved { .. } => self.tracks_resolved = true,
                DemuxEvent::Sample {
                    track_id, sample, ..
                } => self.ingest_sample(track_id, sample)?,
                // The reader's own report: kept in order with the samples it
                // publishes (a file's damage is as real as a wire's).
                DemuxEvent::Damage(damage) => {
                    self.damage.push_back(SessionEvent::Damage {
                        program: Some(self.program),
                        damage,
                    });
                }
                _ => {}
            }
        }
    }

    fn upsert_track(&mut self, spec: TrackSpec) {
        if let Some(track) = self
            .tracks
            .iter_mut()
            .find(|track| track.spec.track_id == spec.track_id)
        {
            track.spec = spec;
            track.removed = false;
        } else {
            self.tracks
                .push(StreamTrack::new(spec, self.limits.pts_window));
        }
    }

    fn ingest_sample(
        &mut self,
        track_id: TrackId,
        mut sample: Sample,
    ) -> Result<(), FileReaderError> {
        let Some(index) = self
            .tracks
            .iter()
            .position(|track| track.spec.track_id == track_id && !track.removed)
        else {
            return Ok(());
        };
        let Some(timing) = sample.timing else {
            return Ok(());
        };
        let Some(pts) = timing.pts() else {
            return Ok(());
        };
        let widened = self.unroll_pts(index, pts)?;
        let dts = timing.dts().unwrap_or(widened);
        let offset = self.pass_offsets.get(&track_id).copied().unwrap_or(0);
        let shifted_dts = dts
            .checked_add(offset)
            .ok_or(FileReaderError::OffsetOverflow)?;
        let shifted_pts = widened
            .checked_add(offset)
            .ok_or(FileReaderError::OffsetOverflow)?;
        sample.timing = Some(timing.with_composition(shifted_dts, shifted_pts));
        let duration = timing.duration();
        let track = &mut self.tracks[index];
        track.observe(widened, duration.map(i64::from));
        let due = widened as f64 / track.timescale;
        let decode = dts as f64 / track.timescale;
        let bytes = sample.data.len();
        track.queued_bytes = track.queued_bytes.saturating_add(bytes);
        let mut position = track.queue.len();
        while position > 0 {
            let Some(previous) = track.queue.get(position - 1) else {
                break;
            };
            if previous.decode <= decode {
                break;
            }
            position -= 1;
        }
        track.queue.insert(
            position,
            QueuedSample {
                sample,
                due,
                decode,
            },
        );
        track.latest_due = Some(track.latest_due.map_or(due, |max| max.max(due)));
        let previous = self.latest_seen;
        self.latest_seen = Some(previous.map_or(due, |latest| latest.max(due)));
        if let Some(previous) = previous {
            let step = due - previous;
            if step > 0.0 && step <= self.limits.start_window.as_secs_f64() {
                self.start_progress += step;
            }
        }
        Ok(())
    }

    /// Widen a raw 33-bit presentation time across a wrap, when the demuxer
    /// has not already done so. Values at or above the modulus (or negative)
    /// are passed through unchanged: the demuxer's own unrolled timeline.
    fn unroll_pts(&mut self, index: usize, raw: i64) -> Result<i64, FileReaderError> {
        let Ok(raw_u) = u64::try_from(raw) else {
            self.tracks[index].unroll = None;
            return Ok(raw);
        };
        if raw_u >= WRAP_33BIT {
            self.tracks[index].unroll = None;
            return Ok(raw);
        }
        let track = &mut self.tracks[index];
        let widened = match track.unroll {
            Some((previous_raw, previous_widened)) => {
                unwrap_delta(previous_widened, previous_raw, raw_u)
            }
            None => i128::from(raw_u),
        };
        track.unroll = Some((raw_u, widened));
        i64::try_from(widened).map_err(|_| FileReaderError::OffsetOverflow)
    }

    fn start_window_closed(&self) -> bool {
        if self.tracks_resolved || self.start_closed {
            return true;
        }
        if self.bytes_fed >= self.limits.start_window_bytes {
            return true;
        }
        self.start_progress >= self.limits.start_window.as_secs_f64()
    }
}

impl StreamingFileSession {
    fn feed_bytes(&mut self, bytes: &[u8]) -> Result<(), FileReaderError> {
        let Some(demux) = self.demux.as_mut() else {
            return Ok(());
        };
        demux.feed(FileInput::Bytes(bytes))?;
        self.bytes_fed = self.bytes_fed.saturating_add(bytes.len());
        self.drain_events()
    }

    fn feed_at(&mut self, offset: u64, bytes: Bytes) -> Result<(), FileReaderError> {
        let fed = bytes.len();
        let Some(demux) = self.demux.as_mut() else {
            return Ok(());
        };
        demux.feed(FileInput::At { offset, bytes })?;
        self.bytes_fed = self.bytes_fed.saturating_add(fed);
        self.drain_events()
    }

    fn feed_eof(&mut self) -> Result<(), FileReaderError> {
        let Some(mut demux) = self.demux.take() else {
            return Ok(());
        };
        demux.finish()?;
        self.demux = Some(demux);
        self.drain_events()?;
        self.demux = None;
        self.finish_pass()
    }

    /// End of the pass: decide whether the file loops, and derive the next
    /// pass's per-track offsets from this pass's measured span/frame.
    fn finish_pass(&mut self) -> Result<(), FileReaderError> {
        self.start_closed = true;
        if !self.tracks.iter().any(|track| track.range_min.is_some()) {
            return Err(FileReaderError::NoPlayableSamples);
        }
        self.loops_done = self.loops_done.saturating_add(1);
        self.loop_next = match self.looping {
            Looping::Once => false,
            Looping::Passes(max) => self.loops_done < max,
            Looping::Forever => true,
        };
        self.phase = Phase::Flushing;
        if !self.loop_next {
            return Ok(());
        }
        let mut timed = false;
        for track in &mut self.tracks {
            timed |= track.has_period();
        }
        if !timed {
            self.loop_next = false;
            self.damage.push_back(SessionEvent::Damage {
                program: Some(self.program),
                damage: Damage::new(
                    DamageKind::TimelineRepaired,
                    Severity::Degraded,
                    "loop ended: the file gives a pass no length",
                ),
            });
            return Ok(());
        }
        let mut ranges = Vec::with_capacity(self.tracks.len());
        for track in &mut self.tracks {
            ranges.push(track.pass_range());
        }
        let mut offsets: Vec<i64> = self
            .tracks
            .iter()
            .map(|track| {
                self.pass_offsets
                    .get(&track.spec.track_id)
                    .copied()
                    .unwrap_or(0)
            })
            .collect();
        advance_offsets(&mut offsets, &ranges)?;
        let mut next = self.pass_offsets.clone();
        for (track, offset) in self.tracks.iter().zip(offsets) {
            next.insert(track.spec.track_id, offset);
        }
        self.next_offsets = next;
        let duration = ranges
            .iter()
            .map(|range| range.span.saturating_add(range.frame))
            .fold(Duration::ZERO, Duration::max);
        self.next_pass_length = self.pace.then_some(duration);
        Ok(())
    }

    /// Start the next pass once the current one's queues are empty.
    fn advance_pass(&mut self) {
        if self.phase != Phase::Flushing || self.tracks.iter().any(|track| !track.queue.is_empty())
        {
            return;
        }
        if !self.loop_next {
            self.phase = Phase::Done;
            self.done = true;
            return;
        }
        self.tracks.clear();
        self.pass_offsets = self.next_offsets.clone();
        self.demux = Some(Demux::new(self.container, &self.limits));
        self.phase = Phase::Rewinding;
        self.bytes_fed = 0;
        self.tracks_resolved = false;
        self.start_closed = false;
        self.latest_seen = None;
        self.start_progress = 0.0;
        self.pass_first_due = None;
        self.drained_this_feed = 0;
        self.drain_limited = false;
        self.pass_wall_start = self
            .pass_wall_start
            .zip(self.next_pass_length.take())
            .and_then(|(base, length)| base.checked_add(length));
    }

    fn next_release(&mut self) -> Option<SessionEvent> {
        if self.pace && self.drained_this_feed >= self.limits.max_samples_per_drain.get() {
            self.drained_this_feed = 0;
            self.drain_limited = true;
            return None;
        }
        self.drain_limited = false;
        if !self.start_window_closed() {
            return None;
        }
        let (index, due) = {
            let (index, front) = self.min_front()?;
            (index, front.due)
        };
        let latest = self.latest_seen?;
        let skew = self.limits.interleave_skew.as_secs_f64();
        let every_track_ready = self.tracks.iter().all(|track| !track.queue.is_empty());
        if !every_track_ready && !self.start_closed && due > latest - skew {
            return None;
        }
        if self.pace {
            if self.pass_first_due.is_none() {
                self.pass_first_due = Some(due);
                if self.pass_wall_start.is_none() {
                    self.pass_wall_start = Some(self.now);
                }
            }
            let base = self.pass_wall_start?;
            let first = self.pass_first_due?;
            let wait = secs_to_duration((due - first).max(0.0)).ok()?;
            if self
                .now
                .checked_duration_since(base)
                .is_none_or(|elapsed| elapsed < wait)
            {
                return None;
            }
        }
        let track = self.tracks.get_mut(index)?;
        let item = track.queue.pop_front()?;
        track.queued_bytes = track.queued_bytes.saturating_sub(item.sample.data.len());
        if track.queue.is_empty() {
            track.latest_due = None;
        } else if track.latest_due.is_some_and(|max| item.due >= max) {
            track.latest_due = track.queue.iter().map(|queued| queued.due).reduce(f64::max);
        }
        self.drained_this_feed = self.drained_this_feed.saturating_add(1);
        Some(SessionEvent::Sample {
            program: self.program,
            track_id: track.spec.track_id,
            retention: RetentionClass::Timed,
            sample: item.sample,
        })
    }
}

impl StreamingFileSession {
    /// Sample bytes currently held in the per-track queues, the quantity
    /// [`FileStreamLimits::max_queued_bytes`] bounds.
    pub fn queued_sample_bytes(&self) -> usize {
        self.queued_bytes()
    }
}

impl Stage for StreamingFileSession {
    type In<'a> = FileInput<'a>;
    type Out = SessionEvent;
    type Error = FileReaderError;

    fn feed(&mut self, input: Self::In<'_>, now: stage::Instant) -> Result<(), Self::Error> {
        self.now = now;
        self.drained_this_feed = 0;
        if self.phase == Phase::Rewinding {
            self.phase = Phase::Streaming;
        }
        if self.phase != Phase::Streaming {
            return Ok(());
        }
        match input {
            FileInput::Bytes(bytes) => self.feed_bytes(bytes),
            FileInput::At { offset, bytes } => self.feed_at(offset, bytes),
            FileInput::Eof => self.feed_eof(),
        }
    }

    fn poll(&mut self) -> Option<Self::Out> {
        if !self.established {
            self.established = true;
            return Some(SessionEvent::Established);
        }
        if matches!(self.phase, Phase::Rewinding | Phase::Done) {
            return None;
        }
        self.tracks
            .retain(|track| !track.removed || !track.queue.is_empty());
        if self.start_window_closed() && !self.tracks.is_empty() {
            let specs: Vec<TrackSpec> =
                self.tracks.iter().map(|track| track.spec.clone()).collect();
            if self.announced_specs.as_ref() != Some(&specs) {
                self.announced_specs = Some(specs.clone());
                return Some(SessionEvent::NewProgram {
                    program: self.program,
                    tracks: specs,
                });
            }
        }
        if let Some(damage) = self.damage.pop_front() {
            return Some(damage);
        }
        if let Some(event) = self.next_release() {
            return Some(event);
        }
        self.advance_pass();
        None
    }

    fn finish(&mut self) -> Result<(), Self::Error> {
        if self.phase == Phase::Streaming {
            self.feed_eof()?;
        }
        Ok(())
    }

    fn demand(&self) -> Demand {
        match self.file_demand() {
            FileDemand::Bytes | FileDemand::Rewind | FileDemand::Eof => Demand::Next { hint: 0 },
            FileDemand::BytesAt { offset, len } => Demand::At { offset, len },
            FileDemand::Wait | FileDemand::Done => Demand::Saturated,
        }
    }
}

/// Embedded: 8 MiB of samples ahead of the pacing clock. Provisional until measured (#4834): a file-stream playout would exercise it.
const FILE_STREAM_MAX_QUEUED_BYTES_EMBEDDED: usize = 8 * crate::preset_units::BYTES_PER_MIB;
/// Device: 64 MiB, the byte cap on about 30 s of read-ahead.
const FILE_STREAM_MAX_QUEUED_BYTES_DEVICE: usize = 64 * crate::preset_units::BYTES_PER_MIB;
/// Server: 64 MiB of samples ahead of the pacing clock per playout.
const FILE_STREAM_MAX_QUEUED_BYTES_SERVER: usize = 64 * crate::preset_units::BYTES_PER_MIB;
/// Headend: 64 MiB of samples ahead of the pacing clock per playout.
const FILE_STREAM_MAX_QUEUED_BYTES_HEADEND: usize = 64 * crate::preset_units::BYTES_PER_MIB;
/// Embedded: 5 s of media held ahead of the pacing clock. No run-time cost: a timing or retry count.
const FILE_STREAM_READ_AHEAD_EMBEDDED: core::time::Duration = core::time::Duration::from_secs(5);
/// Device: 30 s of read-ahead, a player's buffer.
const FILE_STREAM_READ_AHEAD_DEVICE: core::time::Duration = core::time::Duration::from_secs(30);
/// Server: 2 s ahead of the pacing clock, the origin's file value.
const FILE_STREAM_READ_AHEAD_SERVER: core::time::Duration = core::time::Duration::from_secs(2);
/// Headend: 2 s ahead of the pacing clock, a paced playout.
const FILE_STREAM_READ_AHEAD_HEADEND: core::time::Duration = core::time::Duration::from_secs(2);
/// Every profile lets one track trail another by 1 s, the origin's file value.
const FILE_STREAM_INTERLEAVE_SKEW: core::time::Duration = core::time::Duration::from_secs(1);
/// Every profile waits 10 s of media for every track to appear, the origin's file value.
const FILE_STREAM_START_WINDOW: core::time::Duration = core::time::Duration::from_secs(10);
/// Every profile: the shared 4K-safe per-unit file start window ceiling (#4809).
const FILE_STREAM_START_WINDOW_BYTES: usize = broadcast_core::units::UNIT_BYTES_4K;
/// Every profile keeps 64 presentation times, above the deepest decoder reorder (16 frames).
const FILE_STREAM_PTS_WINDOW: usize = 64;
/// Embedded: 64 samples per drain, short slices on a small core. Provisional until measured (#4834): a file-stream playout would exercise it.
const FILE_STREAM_MAX_SAMPLES_PER_DRAIN_EMBEDDED: core::num::NonZeroUsize =
    crate::preset_units::non_zero(64);
/// Device: 256 samples per drain.
const FILE_STREAM_MAX_SAMPLES_PER_DRAIN_DEVICE: core::num::NonZeroUsize =
    crate::preset_units::non_zero(256);
/// Server: 256 samples per drain, the origin's file value.
const FILE_STREAM_MAX_SAMPLES_PER_DRAIN_SERVER: core::num::NonZeroUsize =
    crate::preset_units::non_zero(256);
/// Headend: 256 samples per drain.
const FILE_STREAM_MAX_SAMPLES_PER_DRAIN_HEADEND: core::num::NonZeroUsize =
    crate::preset_units::non_zero(256);

impl FileStreamLimits {
    /// The [`broadcast_core::Profile`] preset: every field is a documented
    /// constant of this module or the matching stage's own preset, replaceable
    /// through its `with_*` setter. The MP4 and Matroska stages are given no
    /// total length: a file playout sets it.
    #[must_use]
    pub fn for_profile(profile: broadcast_core::Profile) -> Self {
        Self {
            max_queued_bytes: profile.select(
                FILE_STREAM_MAX_QUEUED_BYTES_EMBEDDED,
                FILE_STREAM_MAX_QUEUED_BYTES_DEVICE,
                FILE_STREAM_MAX_QUEUED_BYTES_SERVER,
                FILE_STREAM_MAX_QUEUED_BYTES_HEADEND,
            ),
            read_ahead: profile.select(
                FILE_STREAM_READ_AHEAD_EMBEDDED,
                FILE_STREAM_READ_AHEAD_DEVICE,
                FILE_STREAM_READ_AHEAD_SERVER,
                FILE_STREAM_READ_AHEAD_HEADEND,
            ),
            interleave_skew: FILE_STREAM_INTERLEAVE_SKEW,
            start_window: FILE_STREAM_START_WINDOW,
            start_window_bytes: FILE_STREAM_START_WINDOW_BYTES,
            pts_window: FILE_STREAM_PTS_WINDOW,
            max_samples_per_drain: profile.select(
                FILE_STREAM_MAX_SAMPLES_PER_DRAIN_EMBEDDED,
                FILE_STREAM_MAX_SAMPLES_PER_DRAIN_DEVICE,
                FILE_STREAM_MAX_SAMPLES_PER_DRAIN_SERVER,
                FILE_STREAM_MAX_SAMPLES_PER_DRAIN_HEADEND,
            ),
            mp4: Mp4DemuxConfig::new(isobmff::Limits::for_profile(profile)),
            ts: TsDemuxLimits::for_profile(profile),
            ps: PsDemuxLimits::for_profile(profile),
            flv: transmux::FlvDemuxLimits::for_profile(profile),
            matroska: MatroskaDemuxConfig::for_profile(profile),
        }
    }

    /// Replace [`Self::max_queued_bytes`].
    #[must_use]
    pub const fn with_max_queued_bytes(mut self, max_queued_bytes: usize) -> Self {
        self.max_queued_bytes = max_queued_bytes;
        self
    }

    /// Replace [`Self::read_ahead`].
    #[must_use]
    pub const fn with_read_ahead(mut self, read_ahead: core::time::Duration) -> Self {
        self.read_ahead = read_ahead;
        self
    }

    /// Replace [`Self::interleave_skew`].
    #[must_use]
    pub const fn with_interleave_skew(mut self, interleave_skew: core::time::Duration) -> Self {
        self.interleave_skew = interleave_skew;
        self
    }

    /// Replace [`Self::start_window`].
    #[must_use]
    pub const fn with_start_window(mut self, start_window: core::time::Duration) -> Self {
        self.start_window = start_window;
        self
    }

    /// Replace [`Self::start_window_bytes`].
    #[must_use]
    pub const fn with_start_window_bytes(mut self, start_window_bytes: usize) -> Self {
        self.start_window_bytes = start_window_bytes;
        self
    }

    /// Replace [`Self::pts_window`].
    #[must_use]
    pub const fn with_pts_window(mut self, pts_window: usize) -> Self {
        self.pts_window = pts_window;
        self
    }

    /// Replace [`Self::max_samples_per_drain`].
    #[must_use]
    pub const fn with_max_samples_per_drain(
        mut self,
        max_samples_per_drain: core::num::NonZeroUsize,
    ) -> Self {
        self.max_samples_per_drain = max_samples_per_drain;
        self
    }

    /// Replace [`Self::mp4`].
    #[must_use]
    pub const fn with_mp4(mut self, mp4: Mp4DemuxConfig) -> Self {
        self.mp4 = mp4;
        self
    }

    /// Replace [`Self::ts`].
    #[must_use]
    pub const fn with_ts(mut self, ts: TsDemuxLimits) -> Self {
        self.ts = ts;
        self
    }

    /// Replace [`Self::ps`].
    #[must_use]
    pub const fn with_ps(mut self, ps: PsDemuxLimits) -> Self {
        self.ps = ps;
        self
    }

    /// Replace [`Self::flv`].
    #[must_use]
    pub const fn with_flv(mut self, flv: transmux::FlvDemuxLimits) -> Self {
        self.flv = flv;
        self
    }

    /// Replace [`Self::matroska`].
    #[must_use]
    pub const fn with_matroska(mut self, matroska: MatroskaDemuxConfig) -> Self {
        self.matroska = matroska;
        self
    }
}

#[cfg(test)]
mod file_stream_limits_presets {
    use super::*;
    use broadcast_core::Profile;

    fn test_matroska() -> MatroskaDemuxConfig {
        MatroskaDemuxConfig::for_profile(broadcast_core::Profile::Headend)
            .with_limits(test_harness::collect::matroska_limits())
            .with_max_held_bytes(1 << 20)
            .with_max_unspaced_hold_bytes(1 << 20)
    }

    #[test]
    fn every_field_is_its_named_constant() {
        {
            let limits =
                FileStreamLimits::for_profile(Profile::Embedded).with_matroska(test_matroska());
            assert_eq!(
                limits.max_queued_bytes, FILE_STREAM_MAX_QUEUED_BYTES_EMBEDDED,
                "max_queued_bytes"
            );
            assert_eq!(
                limits.read_ahead, FILE_STREAM_READ_AHEAD_EMBEDDED,
                "read_ahead"
            );
            assert_eq!(
                limits.interleave_skew, FILE_STREAM_INTERLEAVE_SKEW,
                "interleave_skew"
            );
            assert_eq!(
                limits.start_window, FILE_STREAM_START_WINDOW,
                "start_window"
            );
            assert_eq!(
                limits.start_window_bytes, FILE_STREAM_START_WINDOW_BYTES,
                "start_window_bytes"
            );
            assert_eq!(limits.pts_window, FILE_STREAM_PTS_WINDOW, "pts_window");
            assert_eq!(
                limits.max_samples_per_drain, FILE_STREAM_MAX_SAMPLES_PER_DRAIN_EMBEDDED,
                "max_samples_per_drain"
            );
            assert_eq!(
                limits.mp4.limits(),
                (Mp4DemuxConfig::new(isobmff::Limits::for_profile(Profile::Embedded))).limits(),
                "mp4"
            );
            assert_eq!(
                limits.ts,
                TsDemuxLimits::for_profile(Profile::Embedded),
                "ts"
            );
            assert_eq!(
                limits.ps,
                PsDemuxLimits::for_profile(Profile::Embedded),
                "ps"
            );
            assert_eq!(
                limits.flv,
                transmux::FlvDemuxLimits::for_profile(Profile::Embedded),
                "flv"
            );
        }
        {
            let limits =
                FileStreamLimits::for_profile(Profile::Device).with_matroska(test_matroska());
            assert_eq!(
                limits.max_queued_bytes, FILE_STREAM_MAX_QUEUED_BYTES_DEVICE,
                "max_queued_bytes"
            );
            assert_eq!(
                limits.read_ahead, FILE_STREAM_READ_AHEAD_DEVICE,
                "read_ahead"
            );
            assert_eq!(
                limits.interleave_skew, FILE_STREAM_INTERLEAVE_SKEW,
                "interleave_skew"
            );
            assert_eq!(
                limits.start_window, FILE_STREAM_START_WINDOW,
                "start_window"
            );
            assert_eq!(
                limits.start_window_bytes, FILE_STREAM_START_WINDOW_BYTES,
                "start_window_bytes"
            );
            assert_eq!(limits.pts_window, FILE_STREAM_PTS_WINDOW, "pts_window");
            assert_eq!(
                limits.max_samples_per_drain, FILE_STREAM_MAX_SAMPLES_PER_DRAIN_DEVICE,
                "max_samples_per_drain"
            );
            assert_eq!(
                limits.mp4.limits(),
                (Mp4DemuxConfig::new(isobmff::Limits::for_profile(Profile::Device))).limits(),
                "mp4"
            );
            assert_eq!(limits.ts, TsDemuxLimits::for_profile(Profile::Device), "ts");
            assert_eq!(limits.ps, PsDemuxLimits::for_profile(Profile::Device), "ps");
            assert_eq!(
                limits.flv,
                transmux::FlvDemuxLimits::for_profile(Profile::Device),
                "flv"
            );
        }
        {
            let limits =
                FileStreamLimits::for_profile(Profile::Server).with_matroska(test_matroska());
            assert_eq!(
                limits.max_queued_bytes, FILE_STREAM_MAX_QUEUED_BYTES_SERVER,
                "max_queued_bytes"
            );
            assert_eq!(
                limits.read_ahead, FILE_STREAM_READ_AHEAD_SERVER,
                "read_ahead"
            );
            assert_eq!(
                limits.interleave_skew, FILE_STREAM_INTERLEAVE_SKEW,
                "interleave_skew"
            );
            assert_eq!(
                limits.start_window, FILE_STREAM_START_WINDOW,
                "start_window"
            );
            assert_eq!(
                limits.start_window_bytes, FILE_STREAM_START_WINDOW_BYTES,
                "start_window_bytes"
            );
            assert_eq!(limits.pts_window, FILE_STREAM_PTS_WINDOW, "pts_window");
            assert_eq!(
                limits.max_samples_per_drain, FILE_STREAM_MAX_SAMPLES_PER_DRAIN_SERVER,
                "max_samples_per_drain"
            );
            assert_eq!(
                limits.mp4.limits(),
                (Mp4DemuxConfig::new(isobmff::Limits::for_profile(Profile::Server))).limits(),
                "mp4"
            );
            assert_eq!(limits.ts, TsDemuxLimits::for_profile(Profile::Server), "ts");
            assert_eq!(limits.ps, PsDemuxLimits::for_profile(Profile::Server), "ps");
            assert_eq!(
                limits.flv,
                transmux::FlvDemuxLimits::for_profile(Profile::Server),
                "flv"
            );
        }
        {
            let limits =
                FileStreamLimits::for_profile(Profile::Headend).with_matroska(test_matroska());
            assert_eq!(
                limits.max_queued_bytes, FILE_STREAM_MAX_QUEUED_BYTES_HEADEND,
                "max_queued_bytes"
            );
            assert_eq!(
                limits.read_ahead, FILE_STREAM_READ_AHEAD_HEADEND,
                "read_ahead"
            );
            assert_eq!(
                limits.interleave_skew, FILE_STREAM_INTERLEAVE_SKEW,
                "interleave_skew"
            );
            assert_eq!(
                limits.start_window, FILE_STREAM_START_WINDOW,
                "start_window"
            );
            assert_eq!(
                limits.start_window_bytes, FILE_STREAM_START_WINDOW_BYTES,
                "start_window_bytes"
            );
            assert_eq!(limits.pts_window, FILE_STREAM_PTS_WINDOW, "pts_window");
            assert_eq!(
                limits.max_samples_per_drain, FILE_STREAM_MAX_SAMPLES_PER_DRAIN_HEADEND,
                "max_samples_per_drain"
            );
            assert_eq!(
                limits.mp4.limits(),
                (Mp4DemuxConfig::new(isobmff::Limits::for_profile(Profile::Headend))).limits(),
                "mp4"
            );
            assert_eq!(
                limits.ts,
                TsDemuxLimits::for_profile(Profile::Headend),
                "ts"
            );
            assert_eq!(
                limits.ps,
                PsDemuxLimits::for_profile(Profile::Headend),
                "ps"
            );
            assert_eq!(
                limits.flv,
                transmux::FlvDemuxLimits::for_profile(Profile::Headend),
                "flv"
            );
        }
    }

    #[test]
    fn capacities_grow_with_the_profile() {
        let v = Profile::ALL.map(|p| {
            FileStreamLimits::for_profile(p)
                .with_matroska(test_matroska())
                .max_queued_bytes
        });
        assert!(
            v.windows(2).all(|w| w[0] <= w[1]),
            "max_queued_bytes: {v:?}"
        );
        let v = Profile::ALL.map(|p| {
            FileStreamLimits::for_profile(p)
                .with_matroska(test_matroska())
                .start_window_bytes
        });
        assert!(
            v.windows(2).all(|w| w[0] <= w[1]),
            "start_window_bytes: {v:?}"
        );
        let v = Profile::ALL.map(|p| {
            FileStreamLimits::for_profile(p)
                .with_matroska(test_matroska())
                .max_samples_per_drain
        });
        assert!(
            v.windows(2).all(|w| w[0] <= w[1]),
            "max_samples_per_drain: {v:?}"
        );
    }

    #[test]
    fn each_setter_changes_only_its_field() {
        {
            let base =
                FileStreamLimits::for_profile(Profile::Server).with_matroska(test_matroska());
            let value = 1;
            let changed = base.clone().with_max_queued_bytes(value);
            assert_eq!(changed.max_queued_bytes, value);
            assert_eq!(changed.read_ahead, base.read_ahead, "read_ahead");
            assert_eq!(
                changed.interleave_skew, base.interleave_skew,
                "interleave_skew"
            );
            assert_eq!(changed.start_window, base.start_window, "start_window");
            assert_eq!(
                changed.start_window_bytes, base.start_window_bytes,
                "start_window_bytes"
            );
            assert_eq!(changed.pts_window, base.pts_window, "pts_window");
            assert_eq!(
                changed.max_samples_per_drain, base.max_samples_per_drain,
                "max_samples_per_drain"
            );
            assert_eq!(changed.mp4.limits(), base.mp4.limits(), "mp4");
            assert_eq!(changed.ts, base.ts, "ts");
            assert_eq!(changed.ps, base.ps, "ps");
            assert_eq!(changed.flv, base.flv, "flv");
            assert_eq!(
                changed.matroska.max_held_bytes(),
                base.matroska.max_held_bytes(),
                "matroska"
            );
        }
        {
            let base =
                FileStreamLimits::for_profile(Profile::Server).with_matroska(test_matroska());
            let value = core::time::Duration::from_millis(1);
            let changed = base.clone().with_read_ahead(value);
            assert_eq!(changed.read_ahead, value);
            assert_eq!(
                changed.max_queued_bytes, base.max_queued_bytes,
                "max_queued_bytes"
            );
            assert_eq!(
                changed.interleave_skew, base.interleave_skew,
                "interleave_skew"
            );
            assert_eq!(changed.start_window, base.start_window, "start_window");
            assert_eq!(
                changed.start_window_bytes, base.start_window_bytes,
                "start_window_bytes"
            );
            assert_eq!(changed.pts_window, base.pts_window, "pts_window");
            assert_eq!(
                changed.max_samples_per_drain, base.max_samples_per_drain,
                "max_samples_per_drain"
            );
            assert_eq!(changed.mp4.limits(), base.mp4.limits(), "mp4");
            assert_eq!(changed.ts, base.ts, "ts");
            assert_eq!(changed.ps, base.ps, "ps");
            assert_eq!(changed.flv, base.flv, "flv");
            assert_eq!(
                changed.matroska.max_held_bytes(),
                base.matroska.max_held_bytes(),
                "matroska"
            );
        }
        {
            let base =
                FileStreamLimits::for_profile(Profile::Server).with_matroska(test_matroska());
            let value = core::time::Duration::from_millis(1);
            let changed = base.clone().with_interleave_skew(value);
            assert_eq!(changed.interleave_skew, value);
            assert_eq!(
                changed.max_queued_bytes, base.max_queued_bytes,
                "max_queued_bytes"
            );
            assert_eq!(changed.read_ahead, base.read_ahead, "read_ahead");
            assert_eq!(changed.start_window, base.start_window, "start_window");
            assert_eq!(
                changed.start_window_bytes, base.start_window_bytes,
                "start_window_bytes"
            );
            assert_eq!(changed.pts_window, base.pts_window, "pts_window");
            assert_eq!(
                changed.max_samples_per_drain, base.max_samples_per_drain,
                "max_samples_per_drain"
            );
            assert_eq!(changed.mp4.limits(), base.mp4.limits(), "mp4");
            assert_eq!(changed.ts, base.ts, "ts");
            assert_eq!(changed.ps, base.ps, "ps");
            assert_eq!(changed.flv, base.flv, "flv");
            assert_eq!(
                changed.matroska.max_held_bytes(),
                base.matroska.max_held_bytes(),
                "matroska"
            );
        }
        {
            let base =
                FileStreamLimits::for_profile(Profile::Server).with_matroska(test_matroska());
            let value = core::time::Duration::from_millis(1);
            let changed = base.clone().with_start_window(value);
            assert_eq!(changed.start_window, value);
            assert_eq!(
                changed.max_queued_bytes, base.max_queued_bytes,
                "max_queued_bytes"
            );
            assert_eq!(changed.read_ahead, base.read_ahead, "read_ahead");
            assert_eq!(
                changed.interleave_skew, base.interleave_skew,
                "interleave_skew"
            );
            assert_eq!(
                changed.start_window_bytes, base.start_window_bytes,
                "start_window_bytes"
            );
            assert_eq!(changed.pts_window, base.pts_window, "pts_window");
            assert_eq!(
                changed.max_samples_per_drain, base.max_samples_per_drain,
                "max_samples_per_drain"
            );
            assert_eq!(changed.mp4.limits(), base.mp4.limits(), "mp4");
            assert_eq!(changed.ts, base.ts, "ts");
            assert_eq!(changed.ps, base.ps, "ps");
            assert_eq!(changed.flv, base.flv, "flv");
            assert_eq!(
                changed.matroska.max_held_bytes(),
                base.matroska.max_held_bytes(),
                "matroska"
            );
        }
        {
            let base =
                FileStreamLimits::for_profile(Profile::Server).with_matroska(test_matroska());
            let value = 1;
            let changed = base.clone().with_start_window_bytes(value);
            assert_eq!(changed.start_window_bytes, value);
            assert_eq!(
                changed.max_queued_bytes, base.max_queued_bytes,
                "max_queued_bytes"
            );
            assert_eq!(changed.read_ahead, base.read_ahead, "read_ahead");
            assert_eq!(
                changed.interleave_skew, base.interleave_skew,
                "interleave_skew"
            );
            assert_eq!(changed.start_window, base.start_window, "start_window");
            assert_eq!(changed.pts_window, base.pts_window, "pts_window");
            assert_eq!(
                changed.max_samples_per_drain, base.max_samples_per_drain,
                "max_samples_per_drain"
            );
            assert_eq!(changed.mp4.limits(), base.mp4.limits(), "mp4");
            assert_eq!(changed.ts, base.ts, "ts");
            assert_eq!(changed.ps, base.ps, "ps");
            assert_eq!(changed.flv, base.flv, "flv");
            assert_eq!(
                changed.matroska.max_held_bytes(),
                base.matroska.max_held_bytes(),
                "matroska"
            );
        }
        {
            let base =
                FileStreamLimits::for_profile(Profile::Server).with_matroska(test_matroska());
            let value = 1;
            let changed = base.clone().with_pts_window(value);
            assert_eq!(changed.pts_window, value);
            assert_eq!(
                changed.max_queued_bytes, base.max_queued_bytes,
                "max_queued_bytes"
            );
            assert_eq!(changed.read_ahead, base.read_ahead, "read_ahead");
            assert_eq!(
                changed.interleave_skew, base.interleave_skew,
                "interleave_skew"
            );
            assert_eq!(changed.start_window, base.start_window, "start_window");
            assert_eq!(
                changed.start_window_bytes, base.start_window_bytes,
                "start_window_bytes"
            );
            assert_eq!(
                changed.max_samples_per_drain, base.max_samples_per_drain,
                "max_samples_per_drain"
            );
            assert_eq!(changed.mp4.limits(), base.mp4.limits(), "mp4");
            assert_eq!(changed.ts, base.ts, "ts");
            assert_eq!(changed.ps, base.ps, "ps");
            assert_eq!(changed.flv, base.flv, "flv");
            assert_eq!(
                changed.matroska.max_held_bytes(),
                base.matroska.max_held_bytes(),
                "matroska"
            );
        }
        {
            let base =
                FileStreamLimits::for_profile(Profile::Server).with_matroska(test_matroska());
            let value = crate::preset_units::non_zero(1);
            let changed = base.clone().with_max_samples_per_drain(value);
            assert_eq!(changed.max_samples_per_drain, value);
            assert_eq!(
                changed.max_queued_bytes, base.max_queued_bytes,
                "max_queued_bytes"
            );
            assert_eq!(changed.read_ahead, base.read_ahead, "read_ahead");
            assert_eq!(
                changed.interleave_skew, base.interleave_skew,
                "interleave_skew"
            );
            assert_eq!(changed.start_window, base.start_window, "start_window");
            assert_eq!(
                changed.start_window_bytes, base.start_window_bytes,
                "start_window_bytes"
            );
            assert_eq!(changed.pts_window, base.pts_window, "pts_window");
            assert_eq!(changed.mp4.limits(), base.mp4.limits(), "mp4");
            assert_eq!(changed.ts, base.ts, "ts");
            assert_eq!(changed.ps, base.ps, "ps");
            assert_eq!(changed.flv, base.flv, "flv");
            assert_eq!(
                changed.matroska.max_held_bytes(),
                base.matroska.max_held_bytes(),
                "matroska"
            );
        }
        {
            let base =
                FileStreamLimits::for_profile(Profile::Server).with_matroska(test_matroska());
            let value = Mp4DemuxConfig::new(isobmff::Limits::for_profile(Profile::Embedded));
            let changed = base.clone().with_mp4(value.clone());
            assert_eq!(changed.mp4.limits(), value.limits());
            assert_eq!(
                changed.max_queued_bytes, base.max_queued_bytes,
                "max_queued_bytes"
            );
            assert_eq!(changed.read_ahead, base.read_ahead, "read_ahead");
            assert_eq!(
                changed.interleave_skew, base.interleave_skew,
                "interleave_skew"
            );
            assert_eq!(changed.start_window, base.start_window, "start_window");
            assert_eq!(
                changed.start_window_bytes, base.start_window_bytes,
                "start_window_bytes"
            );
            assert_eq!(changed.pts_window, base.pts_window, "pts_window");
            assert_eq!(
                changed.max_samples_per_drain, base.max_samples_per_drain,
                "max_samples_per_drain"
            );
            assert_eq!(changed.ts, base.ts, "ts");
            assert_eq!(changed.ps, base.ps, "ps");
            assert_eq!(changed.flv, base.flv, "flv");
            assert_eq!(
                changed.matroska.max_held_bytes(),
                base.matroska.max_held_bytes(),
                "matroska"
            );
        }
        {
            let base =
                FileStreamLimits::for_profile(Profile::Server).with_matroska(test_matroska());
            let value = TsDemuxLimits::for_profile(Profile::Embedded);
            let changed = base.clone().with_ts(value);
            assert_eq!(changed.ts, value);
            assert_eq!(
                changed.max_queued_bytes, base.max_queued_bytes,
                "max_queued_bytes"
            );
            assert_eq!(changed.read_ahead, base.read_ahead, "read_ahead");
            assert_eq!(
                changed.interleave_skew, base.interleave_skew,
                "interleave_skew"
            );
            assert_eq!(changed.start_window, base.start_window, "start_window");
            assert_eq!(
                changed.start_window_bytes, base.start_window_bytes,
                "start_window_bytes"
            );
            assert_eq!(changed.pts_window, base.pts_window, "pts_window");
            assert_eq!(
                changed.max_samples_per_drain, base.max_samples_per_drain,
                "max_samples_per_drain"
            );
            assert_eq!(changed.mp4.limits(), base.mp4.limits(), "mp4");
            assert_eq!(changed.ps, base.ps, "ps");
            assert_eq!(changed.flv, base.flv, "flv");
            assert_eq!(
                changed.matroska.max_held_bytes(),
                base.matroska.max_held_bytes(),
                "matroska"
            );
        }
        {
            let base =
                FileStreamLimits::for_profile(Profile::Server).with_matroska(test_matroska());
            let value = PsDemuxLimits::for_profile(Profile::Embedded);
            let changed = base.clone().with_ps(value);
            assert_eq!(changed.ps, value);
            assert_eq!(
                changed.max_queued_bytes, base.max_queued_bytes,
                "max_queued_bytes"
            );
            assert_eq!(changed.read_ahead, base.read_ahead, "read_ahead");
            assert_eq!(
                changed.interleave_skew, base.interleave_skew,
                "interleave_skew"
            );
            assert_eq!(changed.start_window, base.start_window, "start_window");
            assert_eq!(
                changed.start_window_bytes, base.start_window_bytes,
                "start_window_bytes"
            );
            assert_eq!(changed.pts_window, base.pts_window, "pts_window");
            assert_eq!(
                changed.max_samples_per_drain, base.max_samples_per_drain,
                "max_samples_per_drain"
            );
            assert_eq!(changed.mp4.limits(), base.mp4.limits(), "mp4");
            assert_eq!(changed.ts, base.ts, "ts");
            assert_eq!(changed.flv, base.flv, "flv");
            assert_eq!(
                changed.matroska.max_held_bytes(),
                base.matroska.max_held_bytes(),
                "matroska"
            );
        }
        {
            let base =
                FileStreamLimits::for_profile(Profile::Server).with_matroska(test_matroska());
            let value = transmux::FlvDemuxLimits::for_profile(Profile::Embedded);
            let changed = base.clone().with_flv(value);
            assert_eq!(changed.flv, value);
            assert_eq!(
                changed.max_queued_bytes, base.max_queued_bytes,
                "max_queued_bytes"
            );
            assert_eq!(changed.read_ahead, base.read_ahead, "read_ahead");
            assert_eq!(
                changed.interleave_skew, base.interleave_skew,
                "interleave_skew"
            );
            assert_eq!(changed.start_window, base.start_window, "start_window");
            assert_eq!(
                changed.start_window_bytes, base.start_window_bytes,
                "start_window_bytes"
            );
            assert_eq!(changed.pts_window, base.pts_window, "pts_window");
            assert_eq!(
                changed.max_samples_per_drain, base.max_samples_per_drain,
                "max_samples_per_drain"
            );
            assert_eq!(changed.mp4.limits(), base.mp4.limits(), "mp4");
            assert_eq!(changed.ts, base.ts, "ts");
            assert_eq!(changed.ps, base.ps, "ps");
            assert_eq!(
                changed.matroska.max_held_bytes(),
                base.matroska.max_held_bytes(),
                "matroska"
            );
        }
        {
            let base =
                FileStreamLimits::for_profile(Profile::Server).with_matroska(test_matroska());
            let value = MatroskaDemuxConfig::for_profile(broadcast_core::Profile::Headend)
                .with_limits(test_harness::collect::matroska_limits())
                .with_max_held_bytes(1)
                .with_max_unspaced_hold_bytes(1);
            let changed = base.clone().with_matroska(value.clone());
            assert_eq!(changed.matroska.max_held_bytes(), value.max_held_bytes());
            assert_eq!(
                changed.max_queued_bytes, base.max_queued_bytes,
                "max_queued_bytes"
            );
            assert_eq!(changed.read_ahead, base.read_ahead, "read_ahead");
            assert_eq!(
                changed.interleave_skew, base.interleave_skew,
                "interleave_skew"
            );
            assert_eq!(changed.start_window, base.start_window, "start_window");
            assert_eq!(
                changed.start_window_bytes, base.start_window_bytes,
                "start_window_bytes"
            );
            assert_eq!(changed.pts_window, base.pts_window, "pts_window");
            assert_eq!(
                changed.max_samples_per_drain, base.max_samples_per_drain,
                "max_samples_per_drain"
            );
            assert_eq!(changed.mp4.limits(), base.mp4.limits(), "mp4");
            assert_eq!(changed.ts, base.ts, "ts");
            assert_eq!(changed.ps, base.ps, "ps");
            assert_eq!(changed.flv, base.flv, "flv");
        }
    }
}
