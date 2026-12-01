//! The whole-file reference path of linear file playout: demux a complete
//! buffer into every sample in memory, merge the tracks into one publish
//! order and replay it as a [`SessionEvent`] stream through
//! [`FileIngestSession`]. Production plays files through
//! `media_plane::file_stream::StreamingFileSession` in bounded memory; this
//! path exists only so tests can compare the two.

use std::collections::VecDeque;
use std::time::Duration;

use broadcast_core::stage::{self, Demand, Stage};
use container_probe::{Format, Probe};
use media_plane::file_source::{
    ADJACENT_PAIR_LEN, DemuxerKind, FileReaderError, PassRange, advance_offsets, secs_to_duration,
    select_demuxer, ticks_to_duration,
};

/// The most samples one drain of the reference session hands out.
pub const MAX_SAMPLES_PER_DRAIN: usize = 256;

/// The sample-ring depth the reference session's trunk needs.
pub const FILE_TIMED_RING: usize = MAX_SAMPLES_PER_DRAIN * 4;

use media_plane::ingress::{IngestSession, ProgramId, SessionEvent};
use media_plane::trunk::RetentionClass;
use transmux::{
    DemuxEvent, Sample, StreamingFlvDemux, StreamingTsDemux, TrackId, TrackSpec, TsDemuxLimits,
};

/// One sample reference in a pass's merge-ordered publish list.
pub struct PublishItem {
    /// Index into the track table.
    pub track_ref: usize,
    /// The sample itself (from the parsed IR). The per-track loop offset is
    /// applied to its `pts`/`dts` on every write.
    pub sample: Sample,
    /// The sample's **absolute** presentation time in seconds, `pts /
    /// timescale`. This is the one cross-track-comparable key: it orders the
    /// merge by true presentation cadence regardless of a track's own
    /// timescale, so the written absolute-PTS sequence is strictly monotonic
    /// for a sane source (the invariant the timeline tests assert).
    pub due_seconds: f64,
    /// The sample's **absolute decode** time in seconds, `dts / timescale`
    /// (falling back to `pts` when `dts` is absent). Intra-track samples are
    /// emitted in this order — decode order, so a B-frame reference is always
    /// published before the B-frame that will reference it, regardless of the
    /// presentation-time reorder.
    pub decode_seconds: f64,
}

/// One parsed track: its identity/config plus the samples to replay.
#[derive(Debug, Clone)]
pub struct ParsedTrack {
    /// Track identity + codec configuration.
    pub spec: TrackSpec,
    /// The track's samples, in decode order.
    pub samples: Vec<Sample>,
}

impl ParsedTrack {
    /// A track of `spec` replaying `samples`.
    #[must_use]
    pub fn new(spec: TrackSpec, samples: Vec<Sample>) -> Self {
        Self { spec, samples }
    }
}

/// A parsed file: the per-track samples plus their specs, prepared for
/// replay. The tracks' samples are in decode order and the IR already has
/// absolute per-sample times.
pub struct ParsedFile {
    /// One [`ParsedTrack`] per elementary stream to publish.
    pub tracks: Vec<ParsedTrack>,
    /// What the reader skipped while collecting the file: a broken frame, a
    /// truncated tail, a resynchronisation. A finished file is not exempt from
    /// reporting.
    pub damage: Vec<broadcast_core::damage::Damage>,
}

impl ParsedFile {
    /// Build the playout structure: per-track metadata (`PassRange`), a flat
    /// **decode-ordered per track, presentation-interleaved across tracks**
    /// merge of all samples, and a `TrackSpec` list for the trunk's track set.
    ///
    /// Two distinct orderings coexist and are deliberately NOT collapsed into
    /// one sort key:
    /// * **within a track** samples are emitted in decode order (`dts`, falling
    ///   back to `pts`), so a B-frame reference is always published before the
    ///   B-frame that references it — a global presentation sort would emit the
    ///   referencing B-frame before its P-frame reference and break `trun`
    ///   decode.
    /// * **across tracks** the merge is interleaved by presentation time
    ///   (`pts`), the natural wall-clock cadence.
    pub fn build_playout(&self) -> (Vec<TrackSpec>, Vec<PublishItem>, Vec<PassRange>) {
        let specs: Vec<TrackSpec> = self.tracks.iter().map(|t| t.spec.clone()).collect();

        let mut per_track: Vec<std::collections::VecDeque<PublishItem>> = Vec::new();
        let mut ranges: Vec<PassRange> = Vec::new();

        for (ti, track) in self.tracks.iter().enumerate() {
            let timescale = track.spec.timescale.get() as f64;
            // Both the pass span and the frame period must reflect the
            // track's **presentation** timeline, not decode order — a track
            // with B-frames reorders, so the decode-order "last" sample is
            // not the presentation max and a loop offset based on it would
            // step backwards across the loop point.
            let mut pres_pts: Vec<i64> = track
                .samples
                .iter()
                .filter_map(|s| s.timing.and_then(|t| t.pts()))
                .collect();
            // A track with no timed samples cannot be paced/looped; give it a
            // zero span/frame so `advance_offsets`' zip stays aligned with the
            // track table, but it contributes no `order` entries.
            if pres_pts.is_empty() {
                ranges.push(PassRange {
                    span_ticks: 0,
                    frame_ticks: 1,
                    span: Duration::ZERO,
                    frame: Duration::ZERO,
                });
                per_track.push(std::collections::VecDeque::new());
                continue;
            }
            pres_pts.sort_unstable();
            pres_pts.dedup();
            let first_pts = pres_pts[0];
            let max_pts = pres_pts.last().copied().unwrap_or(first_pts);
            let span_ticks = max_pts.checked_sub(first_pts).unwrap_or(0);
            let mut frame = 0i64;
            for pair in pres_pts.windows(ADJACENT_PAIR_LEN) {
                let d = match pair[1].checked_sub(pair[0]) {
                    Some(d) => d,
                    None => continue,
                };
                if d > 0 && (frame == 0 || d < frame) {
                    frame = d;
                }
            }
            if frame == 0 {
                // Fall back to the first sample's *positive* declared
                // duration — a `Some(0)` duration is treated as absent so the
                // loop offset cannot become a permanent no-op.
                frame = track
                    .samples
                    .iter()
                    .filter_map(|s| {
                        s.timing
                            .and_then(|t| t.duration())
                            .map(i64::from)
                            .filter(|&d| d > 0)
                    })
                    .next()
                    .unwrap_or(1);
            }
            ranges.push(PassRange {
                span_ticks,
                frame_ticks: frame,
                span: ticks_to_duration(span_ticks, track.spec.timescale),
                frame: ticks_to_duration(frame, track.spec.timescale),
            });

            // This track's timed samples, in decode order (`dts`, falling back
            // to `pts`). Keeping this intra-track order is what lets the
            // multi-way merge below interleave by presentation time *without*
            // ever reordering a track's own decode sequence.
            let mut mine: Vec<(f64, f64, Sample)> = track
                .samples
                .iter()
                .filter_map(|s| {
                    let pts = s.timing.and_then(|t| t.pts())?;
                    let dts = s
                        .timing
                        .and_then(|t| t.dts())
                        .or(s.timing.and_then(|t| t.pts()))?;
                    Some((dts as f64 / timescale, pts as f64 / timescale, s.clone()))
                })
                .collect();
            mine.sort_by(|a, b| a.0.total_cmp(&b.0));
            per_track.push(
                mine.into_iter()
                    .map(|(decode_seconds, due_seconds, sample)| PublishItem {
                        track_ref: ti,
                        sample,
                        due_seconds,
                        decode_seconds,
                    })
                    .collect(),
            );
        }

        // Multi-way merge across tracks, keyed by presentation time (`pts`) —
        // the cross-track interleave. Each track's samples are already in
        // decode order, and taking from the front of each queue preserves that
        // within-track decode order: the only freedom is *which* track emits
        // next, decided by the smallest due presentation time (ties broken by
        // track index, then decode time). `due_seconds` can be negative from a
        // version-1 `ctts` composition offset, so compare with `total_cmp` — a
        // total order correct across zero and signs.
        let mut order: Vec<PublishItem> = Vec::new();
        loop {
            // Carry the winning key alongside the index rather than re-reading
            // `front()` on the current best. The re-read needed an `.expect()`
            // to restate an invariant the loop had already established, and a
            // production `.expect()` is a panic-class exception however sound
            // its argument (RELEASE-AUDIT §3 G). Keeping the key makes the
            // invariant structural: there is nothing left to assert.
            let mut best: Option<(usize, f64, usize, f64)> = None;
            for (ti, q) in per_track.iter().enumerate() {
                let Some(front) = q.front() else { continue };
                let key = (ti, front.due_seconds, front.track_ref, front.decode_seconds);
                let better = match &best {
                    None => true,
                    Some((_, due, tref, dec)) => key
                        .1
                        .total_cmp(due)
                        .then(key.2.cmp(tref))
                        .then(key.3.total_cmp(dec))
                        .is_lt(),
                };
                if better {
                    best = Some(key);
                }
            }
            let Some((bi, ..)) = best else { break };
            // `bi` indexed a queue whose `front()` succeeded this pass, so
            // `pop_front` cannot be `None`; handled rather than asserted.
            let Some(item) = per_track[bi].pop_front() else {
                break;
            };
            order.push(item);
        }

        (specs, order, ranges)
    }
}

/// Identify `bytes` (the whole file, never a prefix) with `container-probe`
/// and demux it: [`demux_identified`] for a settled verdict, and a distinct
/// [`FileReaderError`] for every verdict that cannot name a demuxer.
/// CPU-heavy and synchronous: a host runs it off its async workers. A TS file
/// is demuxed within the caller's `limits`.
pub fn probe_and_demux(bytes: &[u8], limits: TsDemuxLimits) -> Result<ParsedFile, FileReaderError> {
    match container_probe::probe_with_budget(bytes, bytes.len()) {
        Probe::Identified { format, detail, .. } => demux_identified(bytes, format, detail, limits),
        Probe::Ambiguous { candidates, .. } => Err(FileReaderError::AmbiguousProbe {
            candidates: candidates
                .iter()
                .map(|c| c.format.name().to_string())
                .collect(),
        }),
        // The whole file was probed, so "supply more bytes" cannot be
        // satisfied: report the file as too short to identify.
        Probe::Insufficient { need_at_least, .. } => Err(FileReaderError::FileTooShortToIdentify {
            need_at_least,
            file_bytes: bytes.len(),
        }),
        // Any other outcome cannot name a demuxer; fail rather than guess.
        _ => Err(FileReaderError::UnknownProbe),
    }
}

/// Map probe+detail to the transmux demuxer per the design spec's table, run
/// it, and return the parsed tracks.
pub fn demux_identified(
    bytes: &[u8],
    format: Format,
    detail: container_probe::Detail,
    limits: TsDemuxLimits,
) -> Result<ParsedFile, FileReaderError> {
    // `MpegTs` always carries a `Detail::Ts { .. }`; the format arm below
    // routes by the demuxer selection and the Ts detail is ignored.
    match select_demuxer(format, detail)? {
        DemuxerKind::StreamingTs => demux_streaming_ts(bytes, limits).map_err(map_demux_error),
        // An MP4 is streamed by `StreamingFileSession` over
        // `Mp4Demux::seekable`; the whole-buffer path has no arm for it.
        DemuxerKind::Fmp4 | DemuxerKind::Progressive | DemuxerKind::Mp4 => {
            Err(FileReaderError::UnsupportedFormat {
                format: Format::Isobmff.name(),
            })
        }
        // A Matroska file streams through `MatroskaDemux` in
        // `StreamingFileSession`; this whole-buffer path has no arm for it.
        DemuxerKind::Webm => Err(FileReaderError::UnsupportedFormat {
            format: Format::Matroska.name(),
        }),
        // A Program Stream streams through `StreamingPsDemux` in
        // `StreamingFileSession`; this whole-buffer path has no arm for it.
        DemuxerKind::Ps => Err(FileReaderError::UnsupportedFormat {
            format: Format::MpegPs.name(),
        }),
        DemuxerKind::StreamingFlv => demux_streaming_flv(bytes).map_err(map_demux_error),
        other => Err(FileReaderError::UnsupportedFormat {
            format: other.name(),
        }),
    }
}

/// Internal demux phase error — flattened into [`FileReaderError`] variants
/// at the `read_probe_demux_once` boundary.
pub enum DemuxError {
    /// A transmux demux error.
    Transmux(transmux::Error),
    /// A streaming FLV demux feed error — kept distinct because a streaming
    /// feed surfaces its container errors as [`transmux::flv::FlvError`].
    Flv(transmux::flv::FlvError),
}

impl From<transmux::Error> for DemuxError {
    fn from(e: transmux::Error) -> Self {
        DemuxError::Transmux(e)
    }
}

fn map_demux_error(e: DemuxError) -> FileReaderError {
    match e {
        DemuxError::Transmux(inner) => FileReaderError::Demux(inner),
        DemuxError::Flv(inner) => FileReaderError::Flv(inner),
    }
}

/// Feed a whole TS file through [`StreamingTsDemux`] and collect its tracks.
fn demux_streaming_ts(bytes: &[u8], limits: TsDemuxLimits) -> Result<ParsedFile, DemuxError> {
    let mut demux = StreamingTsDemux::new(limits);
    demux.feed(bytes).map_err(DemuxError::Transmux)?;
    // End of input: without `finish()` the demux never announces a track whose
    // sibling PID stayed silent and never emits each live track's held-back
    // final access unit (it needs the *next* unit for its duration).
    demux.finish().map_err(DemuxError::Transmux)?;
    collect_streaming_media(&mut demux, |d| d.poll_event())
}

/// Feed a whole FLV file through [`StreamingFlvDemux`] and collect its tracks.
fn demux_streaming_flv(bytes: &[u8]) -> Result<ParsedFile, DemuxError> {
    let mut demux = StreamingFlvDemux::new(crate::amf0_limits());
    demux.feed(bytes).map_err(DemuxError::Flv)?;
    let finished = demux.finish().map_err(DemuxError::Flv);
    let media = collect_streaming_media(&mut demux, |d| d.poll_event());
    finished?;
    media
}

/// Drain every [`DemuxEvent`] into the parsed tracks: `TrackAdded` becomes a
/// [`TrackSpec`], `Sample` appends to that track's samples (in emitted order,
/// which for a given track is decode order), `TracksResolved` marks the set
/// stable. Section-carried tracks (no timestamp) cannot be placed on the
/// presentation timeline this reader paces off, so they are skipped with a
/// count surfaced only for diagnostics.
pub fn collect_streaming_media<D, F>(demux: &mut D, mut poll: F) -> Result<ParsedFile, DemuxError>
where
    F: FnMut(&mut D) -> Option<DemuxEvent>,
{
    let mut tracks: Vec<(TrackSpec, Vec<Sample>)> = Vec::new();
    let mut index: std::collections::HashMap<TrackId, usize> = std::collections::HashMap::new();
    let mut damage_reports: Vec<broadcast_core::damage::Damage> = Vec::new();

    while let Some(event) = poll(demux) {
        match event {
            DemuxEvent::TrackAdded(spec) => {
                match index.get(&spec.track_id) {
                    // A repeat `TrackAdded` for an already-known id updates the
                    // existing track in place — never push an orphan duplicate.
                    Some(&i) => tracks[i].0 = spec,
                    None => {
                        let idx = tracks.len();
                        index.insert(spec.track_id, idx);
                        tracks.push((spec, Vec::new()));
                    }
                }
            }
            DemuxEvent::TrackUpdated(spec) => {
                if let Some(&i) = index.get(&spec.track_id) {
                    tracks[i].0 = spec;
                }
            }
            DemuxEvent::Sample {
                track_id, sample, ..
            } => {
                if let Some(&i) = index.get(&track_id) {
                    tracks[i].1.push(sample);
                }
            }
            // The reader's own report is kept: what it skipped is content the
            // host may want to count, even from a finished file.
            DemuxEvent::Damage(damage) => damage_reports.push(damage),
            // Track removal / abandonment / clock / discontinuity /
            // degradation events carry either metadata we do not need to
            // replay or warnings on channels this reader does not expose —
            // none place a sample on the timeline, so all are ignored for a
            // source that (by contract) is a finished file.
            DemuxEvent::TrackRemoved { .. }
            | DemuxEvent::TrackAbandoned { .. }
            | DemuxEvent::ClockReference { .. }
            | DemuxEvent::Discontinuity { .. }
            | DemuxEvent::InputDegraded { .. }
            | DemuxEvent::TracksResolved { .. } => {}
            // Any future event is metadata or a warning, never a sample this
            // reader can place on the timeline — ignore it rather than guess.
            _ => {}
        }
    }

    let tracks: Vec<ParsedTrack> = tracks
        .into_iter()
        .map(|(spec, samples)| ParsedTrack::new(spec, samples))
        .collect();
    Ok(ParsedFile {
        tracks,
        damage: damage_reports,
    })
}

/// A sans-IO `IngestSession` that replays a demuxed file into the shared
/// driver/segmenter machinery: it announces one program (the file's track
/// set) on the **first** feed, and emits the samples on **subsequent** feeds,
/// so `crate::source::advance_route` (called between those feeds) creates the
/// per-program segmenter before any sample lands — a segmenter subscribes its
/// trunk cursor at the live edge, so samples published in the same drain as
/// the `NewProgram` that mints the trunk would be invisible to it.
///
/// With `loop_file: true`, once a pass's queue is exhausted `feed` refills it
/// from the **same** parsed content (never re-demuxing, never growing), applying
/// the per-track PTS offset from `ParsedFile::build_playout`'s `PassRange`s via
/// [`advance_offsets`] so the output timeline stays strictly monotonic — no
/// reset to zero, no backwards step — across every loop point.
///
/// With `pace: true` (the route's setting), `poll` hands out only the samples
/// whose within-pass media time has elapsed on the wall clock — so the trunk
/// advances at roughly realtime instead of dumping the whole file in one drain
/// (which, with the 10 ms route tick, used to republish ~300× realtime). With
/// `pace: false` (the unit tests), every sample is due immediately — no wall
/// clock consulted, so the tests stay deterministic.
pub struct FileIngestSession {
    program: ProgramId,
    tracks: std::sync::Arc<[TrackSpec]>,
    /// The presentation-ordered samples (`track_ref` → sample), reused for
    /// every loop pass — never re-demuxed.
    order: Vec<PublishItem>,
    /// Per-track pass spans/frame periods, from `build_playout`.
    ranges: Vec<PassRange>,
    /// Per-track running PTS offset (tracks the loop point), advanced by
    /// [`advance_offsets`] after each pass.
    offsets: Vec<i64>,
    /// `track_ref` → the track's id, for publishing.
    track_ids: Vec<TrackId>,
    /// The file's earliest presentation time in seconds, across all tracks —
    /// the pacing anchor each sample's within-pass offset is measured from.
    file_start_secs: f64,
    /// The current pass's sample queue, in presentation order, PTS-offset
    /// applied, with each sample's **within-pass** media time in seconds
    /// (`due_seconds - file_start_secs`, non-negative) for wall-clock pacing.
    pub queue: VecDeque<(u32, Sample, f64)>,
    /// The wall-clock instant the current pass began — each sample is due at
    /// `pass_wall_start + within_pass_secs`. `None` until the first sample
    /// phase.
    pub pass_wall_start: Option<std::time::Instant>,
    /// Gate emission on wall clock (`true`) or emit everything immediately
    /// (`false`).
    pace: bool,
    loop_file: bool,
    established: bool,
    announced: bool,
    started: bool,
    /// Samples handed out since the last [`Stage::feed`] — bounded by
    /// [`MAX_SAMPLES_PER_DRAIN`].
    drained_this_feed: usize,
    /// What the reader skipped collecting the file, published once before the
    /// first sample so a host sees the report ahead of the content it describes.
    damage: VecDeque<broadcast_core::damage::Damage>,
}

impl FileIngestSession {
    /// Build the session from an already-demuxed file, honouring `loop_file`
    /// and `pace`. Fails ([`FileReaderError::NoPlayableSamples`]) if the file
    /// produced no timed samples.
    pub fn new(
        parsed: ParsedFile,
        program: ProgramId,
        loop_file: bool,
        pace: bool,
    ) -> Result<Self, FileReaderError> {
        let damage: VecDeque<broadcast_core::damage::Damage> = parsed.damage.clone().into();
        let (specs, order, ranges) = parsed.build_playout();
        if order.is_empty() {
            return Err(FileReaderError::NoPlayableSamples);
        }
        let file_start_secs = order
            .iter()
            .map(|i| i.due_seconds)
            .fold(f64::INFINITY, f64::min);
        let track_ids: Vec<TrackId> = specs.iter().map(|t| t.track_id).collect();
        let mut session = FileIngestSession {
            program,
            tracks: specs.into(),
            order,
            ranges,
            offsets: vec![0i64; track_ids.len()],
            track_ids,
            file_start_secs,
            queue: VecDeque::new(),
            pass_wall_start: None,
            pace,
            loop_file,
            established: false,
            announced: false,
            started: false,
            drained_this_feed: 0,
            damage,
        };
        // First pass: offsets are all zero (the file's own timeline), so this
        // cannot overflow; the checked path is still taken for uniformity.
        session.refill()?;
        Ok(session)
    }

    /// Samples queued for the current pass.
    #[must_use]
    pub fn queue_len(&self) -> usize {
        self.queue.len()
    }

    /// `true` once the finite (non-looping) file is fully drained and nothing
    /// further will be emitted — the controller uses this to finish cleanly.
    pub fn drained(&self) -> bool {
        self.started && !self.loop_file && self.queue.is_empty()
    }

    /// The wall-clock instant the front sample is due, for the controller to
    /// sleep until (rather than tick at 100 Hz). `None` when the queue is
    /// empty or `pace` is off.
    pub fn next_due(&self) -> Option<std::time::Instant> {
        let rel = self.queue.front()?.2;
        let base = self.pass_wall_start?;
        // `rel` is a non-negative within-pass media time, but its magnitude is
        // unbounded (version-1 `tfdt` is 64-bit); a non-representable value
        // clamps to "due now" so the controller does not sleep past forever,
        // and the actual failure surfaces through `poll`'s pacing path.
        let dur = secs_to_duration(rel).ok()?;
        base.checked_add(dur).or_else(|| {
            // Overflow → due immediately (never a panic, never sleeps forever).
            std::time::Instant::now().checked_sub(Duration::ZERO)
        })
    }

    /// Refill the queue from the already-parsed content, applying the current
    /// per-track PTS offset (the loop point), then advance the offset so the
    /// next pass continues monotonically. Reuses the parsed `order` — nothing
    /// is re-demuxed and the queue's capacity is reused, so memory is bounded
    /// at the file's own sample count no matter how many passes happen.
    fn refill(&mut self) -> Result<(), FileReaderError> {
        // Advance the pass's wall-clock baseline by one pass's worth of media
        // time *before* queueing the next pass, the same way `publish_looping`
        // advances its `start` — derived from the same `PassRange` data, not a
        // second mechanism. Without this, from pass 2 on every queued sample's
        // within-pass time is already behind `base.elapsed()`, so `poll` hands
        // out the whole pass in one drain and `next_due()` returns a past
        // instant — the original ~300× behaviour, restored from pass 2 onward.
        let pass_duration = self
            .ranges
            .iter()
            .map(|r| r.span + r.frame)
            .fold(Duration::ZERO, |acc, d| acc.max(d));
        if self.pace
            && let Some(base) = &mut self.pass_wall_start
        {
            *base = base
                .checked_add(pass_duration)
                .ok_or(FileReaderError::PacingOverflow {
                    value: pass_duration.as_secs_f64(),
                })?;
        }
        self.queue.clear();
        for item in &self.order {
            let mut sample = item.sample.clone();
            let off = self.offsets[item.track_ref];
            if let Some(t) = sample.timing.as_mut() {
                let current = t.pts().unwrap_or(0);
                let shifted = current
                    .checked_add(off)
                    .ok_or(FileReaderError::OffsetOverflow)?;
                t.shift(shifted - current);
            }
            let within_pass = (item.due_seconds - self.file_start_secs).max(0.0);
            self.queue
                .push_back((self.track_ids[item.track_ref].value(), sample, within_pass));
        }
        advance_offsets(&mut self.offsets, &self.ranges)?;
        Ok(())
    }
}

impl Stage for FileIngestSession {
    type In<'a> = ();
    type Out = SessionEvent;
    type Error = FileReaderError;

    fn feed(&mut self, _input: (), _now: stage::Instant) -> Result<(), Self::Error> {
        self.drained_this_feed = 0;
        // With `loop_file`, refill when the previous pass's queue has drained.
        if self.loop_file && self.queue.is_empty() {
            self.refill()?;
        }
        Ok(())
    }

    fn poll(&mut self) -> Option<SessionEvent> {
        if let Some(damage) = self.damage.pop_front() {
            // Reports come before the content they describe (the reader saw
            // them while collecting it), and only once: the file is parsed
            // once and replayed, not re-read.
            return Some(SessionEvent::damage(Some(self.program), damage));
        }
        if !self.established {
            self.established = true;
            return Some(SessionEvent::Established);
        }
        if !self.announced {
            self.announced = true;
            return Some(SessionEvent::NewProgram {
                program: self.program,
                tracks: self.tracks.to_vec(),
            });
        }
        if !self.started {
            // End this drain right after `NewProgram` so the driver's later
            // `advance_route` creates the segmenter before any sample flows.
            self.started = true;
            if self.pace {
                self.pass_wall_start = Some(std::time::Instant::now());
            }
            return None;
        }
        if self.pace {
            // A burst (everything due at once after a stall) is handed out
            // in bounded drains; the controller loop comes back for the rest.
            if self.drained_this_feed >= MAX_SAMPLES_PER_DRAIN {
                return None;
            }
            // Handle out only the samples whose within-pass media time has
            // elapsed on the wall clock — pacing, so the trunk advances at
            // roughly realtime. A sample not yet due stops this drain (the
            // controller sleeps until `next_due` and feeds again).
            let rel = self.queue.front()?.2;
            let base = self.pass_wall_start?;
            // `rel` is unbounded (see `next_due`); a non-representable value
            // is treated as "elapsed" so the sample is emitted rather than
            // panicked over or held forever.
            match secs_to_duration(rel) {
                Ok(dur) if base.elapsed() < dur => return None,
                Ok(_) | Err(_) => {}
            }
        }
        self.drained_this_feed = self.drained_this_feed.saturating_add(1);
        self.queue
            .pop_front()
            .map(|(track_id, sample, _)| SessionEvent::Sample {
                program: self.program,
                track_id: TrackId::new(track_id),
                retention: RetentionClass::Timed,
                sample,
            })
    }

    fn finish(&mut self) -> Result<(), Self::Error> {
        Ok(())
    }

    fn demand(&self) -> Demand {
        Demand::new(0)
    }
}

impl IngestSession for FileIngestSession {
    type Request = bytes::Bytes;
}
