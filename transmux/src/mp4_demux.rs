//! The streaming MP4 demux stage over [`isobmff::reader::Reader`].
//!
//! [`Mp4Demux`] is the one MP4 demuxer: it answers the reader's byte demands
//! through [`Stage::demand`] and emits the crate's existing [`DemuxEvent`]
//! vocabulary, so a segment consumer keeps one stage per representation and a
//! file consumer reads through bounded byte ranges. It never holds a whole
//! file: a seekable input delivers exactly the ranges the reader asks for, and
//! a sequential input holds at most one bounded unit (a `moov`, or a `moof`
//! plus the `mdat` payload its runs address).
//!
//! The reader is best effort (its default): a fault it tolerates becomes
//! [`DemuxEvent::Damage`] beside the crate's [`DemuxEvent::InputDegraded`]
//! view, never a silent skip. A fault it cannot tolerate is the stage's error,
//! after which the stage is poisoned.
//! A sequential consumer marks each media segment with [`Mp4Input::SegmentEnd`]:
//! the stage drops any partially read top-level box, keeps the parsed `moov`
//! and its track state, and resumes at the next segment's first byte.
//!
//! Sample timing and conditioning are exactly the whole-input demuxers':
//! `dts` is the reader's absolute decode time, `pts = dts + composition
//! offset`, and the shared helpers in [`crate::media`] recover each track's
//! codec config and per-access-unit display state.
//!
//! Each track's edit list (ISO/IEC 14496-12:2026 §8.6.6) is applied to the
//! timeline: `isobmff::edit_timeline` resolves a leading empty edit and the
//! media time the first media edit skips into one shift, added to `dts` and
//! `pts` alike, so the start a file states between its tracks is on the hub.
//! A fragmented movie's `moov` list applies to the whole track. A shape the
//! shift cannot express (a media edit that is not a continuation, a rate other
//! than one, a dwell) is reported as [`DemuxEvent::Damage`] and the rest of the
//! list still applies.
//!
//! See the streaming-first design §4.2 and §4.4 and ISO/IEC 14496-12:2026 §4.2,
//! §8.2-§8.7 (`private/specs-verified/mpeg/isobmff/iso-iec-14496-12-2026.md`).

use alloc::collections::VecDeque;
use alloc::sync::Arc;
use alloc::vec::Vec;
use broadcast_core::damage::{Damage, DamageKind, Severity};
use broadcast_core::range::ByteRange;
use broadcast_core::stage::{Demand, Instant, Stage};
use broadcast_core::timescale::Timescale;
use bytes::{Buf, Bytes, BytesMut};
use core::num::NonZeroUsize;
use isobmff::Limits;
use isobmff::edit_timeline::{EditFinding, EditTimeline, TrackEdits, resolve_movie_edits};
use isobmff::reader::{
    FragmentInfo, Reader, ReaderConfig, SampleOrder, Source, Step, TrackInfo, Warning,
};
use isobmff::sample_table::{SampleLocation, SampleRef};

use crate::error::{Error, Result};
use crate::ir::{
    AbandonReason, CodecConfig, DemuxEvent, EventProvenance, InputDegradation, Sample, SampleFlags,
    SampleProtection, SampleTiming, TrackSpec,
};
use crate::media::{
    InbandDisplayTagger, nal_length_size, normalise_nal_lengths, normalise_spec_nal_length,
    refine_legacy_config, track_entry_inband_and_extras, track_spec_from_track_info,
};

/// `what` of the finding for a `dOps` whose `Version` is not the one the
/// Opus-in-ISOBMFF encapsulation defines; the box is read and written back as
/// `Version` 0.
const OPUS_DOPS_VERSION_DAMAGE: &str = "opus-dops-version";

/// The fragment ordinal at which unresolved tracks are declared resolved.
const FRAGMENTS_BEFORE_RESOLVE: u32 = 2;

/// Bytes in a box header's 32-bit `size` field (ISO/IEC 14496-12:2026 §4.2).
const BOX_SIZE_FIELD_SIZE: usize = 4;

/// Capacity a sequential stage retains at a segment end. Nothing: the buffer a
/// finished segment grew must not become the next segment's floor.
const SEGMENT_END_RETAINED_CAPACITY: usize = 0;

/// Which way the stage reaches its input.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SourceMode {
    /// Arbitrary byte ranges are available (a file).
    Seekable,
    /// The input only moves forward (a pipe or socket).
    Sequential,
}

/// One unit of input handed to [`Mp4Demux`].
#[non_exhaustive]
#[derive(Debug)]
pub enum Mp4Input<'a> {
    /// The bytes at `offset`, answering a [`Demand::At`] request. `bytes` may
    /// be shorter than requested only when the input ends there.
    At {
        /// Absolute input offset of the first byte.
        offset: u64,
        /// The bytes themselves.
        bytes: Bytes,
    },
    /// The next sequential bytes (never used by a seekable stage).
    Next(&'a [u8]),
    /// A sequential media segment ended here; the next bytes start a new one.
    SegmentEnd,
    /// No more input will arrive.
    Eof,
}

/// Configuration for [`Mp4Demux`].
#[non_exhaustive]
#[derive(Debug, Clone)]
pub struct Mp4DemuxConfig {
    limits: Limits,
    order: SampleOrder,
    read_window: Option<NonZeroUsize>,
    total_len: Option<u64>,
    mode: isobmff::Mode,
}

impl Mp4DemuxConfig {
    /// A configuration under the caller's hostile-input caps, reading in
    /// decode order, permissively, with no read window and no known length.
    #[must_use]
    pub fn new(limits: Limits) -> Self {
        Self {
            limits,
            order: SampleOrder::DecodeTime,
            read_window: None,
            total_len: None,
            mode: isobmff::Mode::Permissive,
        }
    }

    /// Set the hostile-input caps.
    #[must_use]
    pub fn with_limits(mut self, limits: Limits) -> Self {
        self.limits = limits;
        self
    }

    /// Set the sample order (seekable mode only; sequential mode always reads
    /// file order).
    #[must_use]
    pub fn with_order(mut self, order: SampleOrder) -> Self {
        self.order = order;
        self
    }

    /// Set the largest byte range one sample request may cover. `None` (the
    /// default) requests one sample at a time from a seekable source and from
    /// a forward-only progressive file, whether or not the caller declared a
    /// total length; the library never picks a window itself. A forward-only
    /// fragmented file without a window emits one fragment's samples at a
    /// time, as far as the reader's `max_need_bytes`. A sequential stage with
    /// a set window emits a batch once it spans that window, and as soon as
    /// the batch is buffered and the next sample is not. A forward-only read
    /// keeps the bytes of a progressive track whose later chunks reach back to
    /// earlier ones until the last sample that needs them is out.
    #[must_use]
    pub fn with_read_window(mut self, read_window: Option<NonZeroUsize>) -> Self {
        self.read_window = read_window;
        self
    }

    /// How strictly the reader treats a known fault.
    ///
    /// Best effort is the default: content still addressable past a fault is
    /// delivered and the fault is published as [`DemuxEvent::Damage`]. A
    /// validator asks for [`isobmff::Mode::Strict`].
    #[must_use]
    pub fn with_mode(mut self, mode: isobmff::Mode) -> Self {
        self.mode = mode;
        self
    }

    /// The reader's fault policy.
    #[must_use]
    pub fn mode(&self) -> isobmff::Mode {
        self.mode
    }

    /// Set the total input length, when the caller knows it.
    #[must_use]
    pub fn with_total_len(mut self, total_len: Option<u64>) -> Self {
        self.total_len = total_len;
        self
    }

    /// The hostile-input caps.
    #[must_use]
    pub fn limits(&self) -> &Limits {
        &self.limits
    }

    /// The sample order.
    #[must_use]
    pub fn order(&self) -> SampleOrder {
        self.order
    }

    /// The largest byte range one sample request may cover.
    #[must_use]
    pub fn read_window(&self) -> Option<NonZeroUsize> {
        self.read_window
    }

    /// The total input length, when the caller knows it.
    #[must_use]
    pub fn total_len(&self) -> Option<u64> {
        self.total_len
    }
}

/// One owned reader step, so the reader is never borrowed across a demand.
#[derive(Debug)]
enum OwnedStep {
    Need(ByteRange),
    Tracks(Vec<TrackInfo>),
    Fragment(FragmentInfo),
    Sample(SampleRef),
    Damage(broadcast_core::damage::Damage),
    Done,
}

/// One mapped track's conditioning state.
struct Mapped {
    spec: TrackSpec,
    length_size: Option<usize>,
    in_band: bool,
    extra: Vec<isobmff::box_support::OpaqueBox>,
    tagger: Option<InbandDisplayTagger>,
    live: bool,
    edit_shift: i64,
}

/// One track of the movie, mapped or abandoned.
struct TrackState {
    id: broadcast_core::ids::TrackId,
    mapped: Option<Mapped>,
    abandoned: bool,
}

impl TrackState {
    fn is_live(&self) -> bool {
        self.mapped.as_ref().is_some_and(|mapped| mapped.live)
    }

    fn is_resolved(&self) -> bool {
        self.abandoned || self.is_live()
    }
}

/// The streaming MP4 demux stage.
pub struct Mp4Demux {
    config: Mp4DemuxConfig,
    source: SourceMode,
    reader: Reader,
    events: VecDeque<DemuxEvent>,
    tracks: Vec<TrackState>,
    saw_tracks: bool,
    resolved: bool,
    fragments: u32,
    last_structure: u64,
    staged: Option<OwnedStep>,
    structure: Option<ByteRange>,
    batch: Vec<SampleRef>,
    /// The byte span of `batch`, kept as samples join it.
    batch_span: Option<(u64, u64)>,
    batch_range: Option<ByteRange>,
    /// Per track of a progressive sequential read: how far back its later
    /// samples reach, so the buffer is never discarded past them.
    floors: Vec<TrackFloor>,
    buf: BytesMut,
    buf_start: u64,
    eof: bool,
    done: bool,
    finished: bool,
    flushed: bool,
    poisoned: Option<Error>,
}

impl Mp4Demux {
    /// A stage over a source that can serve any byte range (a file).
    #[must_use]
    pub fn seekable(config: Mp4DemuxConfig) -> Self {
        let reader_config = ReaderConfig::new(config.limits)
            .with_total_len(config.total_len)
            .with_order(config.order)
            .with_source(Source::Seekable)
            .with_mode(config.mode);
        Self::create(config, SourceMode::Seekable, reader_config)
    }

    /// A stage over a source that only moves forward (a pipe or socket).
    #[must_use]
    pub fn sequential(config: Mp4DemuxConfig) -> Self {
        let reader_config = ReaderConfig::new(config.limits)
            .with_total_len(config.total_len)
            .with_order(SampleOrder::File)
            .with_source(Source::ForwardOnly)
            .with_mode(config.mode);
        Self::create(config, SourceMode::Sequential, reader_config)
    }

    fn create(config: Mp4DemuxConfig, source: SourceMode, reader_config: ReaderConfig) -> Self {
        let mut demux = Self {
            config,
            source,
            reader: Reader::new(reader_config),
            events: VecDeque::new(),
            tracks: Vec::new(),
            saw_tracks: false,
            resolved: false,
            fragments: 0,
            last_structure: 0,
            staged: None,
            structure: None,
            batch: Vec::new(),
            batch_span: None,
            batch_range: None,
            floors: Vec::new(),
            buf: BytesMut::new(),
            buf_start: 0,
            eof: false,
            done: false,
            finished: false,
            flushed: false,
            poisoned: None,
        };
        if let Err(err) = demux.pump() {
            demux.poisoned = Some(err);
        }
        demux
    }

    /// The movie timescale, once the `moov` is parsed.
    #[must_use]
    pub fn movie_timescale(&self) -> Option<Timescale> {
        self.reader.movie_timescale()
    }

    /// Whether the movie is fragmented (`moov` carries `mvex`), once the track
    /// table is known.
    #[must_use]
    pub fn is_fragmented(&self) -> Option<bool> {
        self.reader.is_fragmented()
    }

    /// How many tracks the one `moov` maps, once it has been read, and `None`
    /// before. Each of them is announced by [`DemuxEvent::TrackAdded`] at its
    /// first sample or at the end of the input; a second `moov` is an error, so
    /// no later event adds a track. A track the `moov` could not map is not
    /// counted.
    #[must_use]
    pub fn declared_tracks(&self) -> Option<usize> {
        let mapped = self
            .tracks
            .iter()
            .filter(|state| state.mapped.is_some())
            .count();
        (self.saw_tracks && mapped > 0).then_some(mapped)
    }

    /// Every mapped track's spec, as the `moov` announced it, available as
    /// soon as that `moov` has been parsed (an init alone, no `finish`).
    ///
    /// The NAL length prefix is already canonical here. A legacy codec's
    /// provisional config is the reader's; the first sample may refine it, and
    /// [`DemuxEvent::TrackAdded`] then carries the refined spec.
    pub fn init_tracks(&self) -> impl Iterator<Item = &TrackSpec> + '_ {
        self.tracks
            .iter()
            .filter_map(|state| state.mapped.as_ref().map(|mapped| &mapped.spec))
    }

    /// Bytes the sequential buffer currently holds, and the capacity it keeps
    /// allocated for more.
    ///
    /// A consumer that sizes its own reads can assert its memory policy
    /// against this. After a segment end the stage retains no capacity, never
    /// the finished segment's.
    #[must_use]
    pub fn buffered(&self) -> (usize, usize) {
        (self.buf.len(), self.buf.capacity())
    }

    /// Declare that the bytes fed so far end one sequential media segment and
    /// keep the `moov` and its track state for the next.
    ///
    /// The reader drops any top-level box whose declared end runs past the
    /// segment: in its permissive mode the cut fragment is reported as
    /// [`InputDegradation::MalformedUnit`], the kind the whole-input demuxers
    /// use for the same damage. The buffered partial bytes are dropped, so a
    /// damaged segment cannot affect the next one.
    fn segment_end(&mut self) -> Result<()> {
        let unit_end = self.buf_end();
        let drained = self.pump();
        if let Some(OwnedStep::Damage(damage)) = self.staged.take() {
            self.push_damage(damage);
        }
        self.staged = None;
        self.structure = None;
        self.batch_range = None;
        self.clear_batch();
        let result = drained
            .and_then(|()| self.reader.end_of_unit(unit_end).map_err(Error::from))
            .and_then(|()| self.pump());
        self.buf = BytesMut::with_capacity(SEGMENT_END_RETAINED_CAPACITY);
        self.buf_start = unit_end;
        self.done = false;
        result
    }

    fn pump(&mut self) -> Result<()> {
        if let Some(err) = &self.poisoned {
            return Err(err.clone());
        }
        let result = self.pump_inner();
        if let Err(err) = &result {
            self.poisoned = Some(err.clone());
        }
        result
    }

    fn pump_inner(&mut self) -> Result<()> {
        loop {
            if self.done {
                self.finish_flush();
                return Ok(());
            }
            if let Some(range) = self.batch_range.take() {
                match self.source {
                    SourceMode::Sequential => {
                        if self.emit_batch_from_buffer(range)? {
                            continue;
                        }
                        self.batch_range = Some(range);
                        return Ok(());
                    }
                    SourceMode::Seekable => {
                        if self.eof {
                            self.push_truncated(range.offset());
                            self.clear_batch();
                            continue;
                        }
                        self.batch_range = Some(range);
                        return Ok(());
                    }
                }
            }
            if let Some(range) = self.structure.take() {
                match self.source {
                    SourceMode::Sequential => {
                        if self.supply_structure_from_buffer(range)? {
                            continue;
                        }
                        self.structure = Some(range);
                        return Ok(());
                    }
                    SourceMode::Seekable => {
                        if self.eof {
                            if self.supply_structure_at_eof(range)? {
                                continue;
                            }
                            return Ok(());
                        }
                        self.structure = Some(range);
                        return Ok(());
                    }
                }
            }
            let Some(step) = self.next_owned_step()? else {
                continue;
            };
            if !self.batch.is_empty() && !matches!(step, OwnedStep::Sample(_)) {
                self.staged = Some(step);
                self.seal_batch();
                continue;
            }
            match step {
                OwnedStep::Need(range) => {
                    self.structure = Some(range);
                }
                OwnedStep::Tracks(infos) => self.on_tracks(infos)?,
                OwnedStep::Fragment(info) => self.on_fragment(info),
                OwnedStep::Sample(sref) => {
                    // Data in another file was reported at its `dref`; a
                    // dropped track's samples are not read.
                    let Some(position) = self.track_position(sref.track) else {
                        continue;
                    };
                    if sref.location == SampleLocation::External || self.tracks[position].abandoned
                    {
                        continue;
                    }
                    if !self.on_sample(sref)? {
                        if let Some(range) = self.batch_range {
                            if self.emit_batch_from_buffer(range)? {
                                continue;
                            }
                            self.batch_range = Some(range);
                        }
                        return Ok(());
                    }
                }
                OwnedStep::Damage(damage) => self.push_damage(damage),
                OwnedStep::Done => self.done = true,
            }
        }
    }
}

impl Mp4Demux {
    fn next_owned_step(&mut self) -> Result<Option<OwnedStep>> {
        if let Some(step) = self.staged.take() {
            return Ok(Some(step));
        }
        let step = match self.reader.step() {
            Ok(step) => step,
            Err(isobmff::Error::SampleDataBudgetExceeded { .. }) => {
                self.push_malformed(self.last_structure);
                self.done = true;
                return Ok(None);
            }
            Err(err) => return Err(err.into()),
        };
        Ok(match step {
            Step::Need(range) => Some(OwnedStep::Need(range)),
            Step::Tracks(infos) => Some(OwnedStep::Tracks(infos.to_vec())),
            Step::Metadata(_) => None,
            Step::Fragment(info) => Some(OwnedStep::Fragment(info)),
            Step::Sample(sref) => Some(OwnedStep::Sample(sref)),
            Step::Damage(damage) => Some(OwnedStep::Damage(damage)),
            Step::Done => Some(OwnedStep::Done),
            _ => None,
        })
    }

    fn on_tracks(&mut self, infos: Vec<TrackInfo>) -> Result<()> {
        if self.saw_tracks {
            return Err(Error::InvalidInput(
                "MP4 input carries a second moov; start a new Mp4Demux stage",
            ));
        }
        self.saw_tracks = true;
        self.tracks.clear();
        self.build_floors();
        let shifts = self.edit_shifts(&infos);
        for (info, edit_shift) in infos.into_iter().zip(shifts) {
            match track_spec_from_track_info(&info) {
                Ok((mut spec, finding)) => {
                    if let Some(finding) = finding {
                        self.events.push_back(DemuxEvent::GaplessSignalConflict {
                            track_id: info.track_id,
                            used: finding.used,
                            ignored: finding.ignored,
                        });
                    }
                    if let CodecConfig::Opus { config, .. } = &spec.config
                        && config.version != isobmff::opus::DOPS_VERSION
                    {
                        self.push_damage(
                            Damage::new(
                                DamageKind::MetadataUninterpreted,
                                Severity::Informational,
                                OPUS_DOPS_VERSION_DAMAGE,
                            )
                            .with_track(spec.track_id),
                        );
                    }
                    let (in_band, extra) = info
                        .entries
                        .first()
                        .and_then(|entry| entry.typed.as_ref())
                        .map_or((false, Vec::new()), track_entry_inband_and_extras);
                    let length_size = if spec.is_protected() {
                        None
                    } else {
                        nal_length_size(&spec.config)
                    };
                    if !spec.is_protected() {
                        normalise_spec_nal_length(&mut spec);
                    }
                    self.tracks.push(TrackState {
                        id: info.track_id,
                        mapped: Some(Mapped {
                            length_size,
                            spec,
                            in_band,
                            extra,
                            tagger: None,
                            live: false,
                            edit_shift,
                        }),
                        abandoned: false,
                    });
                }
                Err(err) => {
                    self.events.push_back(DemuxEvent::TrackAbandoned {
                        track_id: Some(info.track_id),
                        reason: abandon_reason(&err, &info),
                        provenance: EventProvenance::default(),
                    });
                    self.tracks.push(TrackState {
                        id: info.track_id,
                        mapped: None,
                        abandoned: true,
                    });
                }
            }
        }
        self.maybe_resolve();
        Ok(())
    }

    /// Each track's shift onto the common presentation timeline, in its own
    /// media ticks, in `infos` order (`isobmff::edit_timeline`); what an edit
    /// list states that a shift cannot express is reported as damage.
    fn edit_shifts(&mut self, infos: &[TrackInfo]) -> Vec<i64> {
        let Some(movie) = self.reader.movie_timescale() else {
            return alloc::vec![0; infos.len()];
        };
        let tracks: Vec<TrackEdits<'_>> = infos
            .iter()
            .map(|info| TrackEdits {
                edits: &info.edits,
                timescale: info.timescale,
                duration: info.duration,
            })
            .collect();
        let timelines = resolve_movie_edits(movie, &tracks);
        for (info, timeline) in infos.iter().zip(&timelines) {
            for finding in timeline.findings() {
                self.events.push_back(DemuxEvent::damage(
                    Damage::from(*finding).with_track(info.track_id),
                ));
            }
        }
        timelines.iter().map(EditTimeline::shift).collect()
    }

    fn on_fragment(&mut self, _info: FragmentInfo) {
        self.fragments = self.fragments.saturating_add(1);
        if self.fragments == FRAGMENTS_BEFORE_RESOLVE {
            self.emit_resolved();
        }
    }

    fn maybe_resolve(&mut self) {
        if self.tracks.iter().all(TrackState::is_resolved) {
            self.emit_resolved();
        }
    }

    fn emit_resolved(&mut self) {
        if self.resolved {
            return;
        }
        self.resolved = true;
        self.events
            .push_back(DemuxEvent::TracksResolved { generation: 0 });
    }

    fn finish_flush(&mut self) {
        if self.flushed {
            return;
        }
        self.flushed = true;
        let specs: Vec<TrackSpec> = self
            .tracks
            .iter_mut()
            .filter_map(|state| {
                let mapped = state.mapped.as_mut()?;
                if mapped.live {
                    return None;
                }
                mapped.live = true;
                Some(mapped.spec.clone())
            })
            .collect();
        for spec in specs {
            self.events.push_back(DemuxEvent::TrackAdded(spec));
        }
        self.emit_resolved();
    }

    /// Publish one reader report: the crate's long-standing
    /// [`DemuxEvent::InputDegraded`] view of it and, beside it, the one
    /// [`DemuxEvent::Damage`] every reader publishes.
    fn push_damage(&mut self, damage: broadcast_core::damage::Damage) {
        let position = damage
            .location()
            .byte_range()
            .map_or(0, broadcast_core::range::ByteRange::offset);
        // The crate's own vocabulary keeps its meaning: only a cut media tail
        // is a truncated unit, a fault in a fragment's structure is malformed.
        // A sample of a track the init never declared is left out on its
        // own: the unit around it is intact, so no unit is marked damaged.
        if damage.what() == "undeclared-track" {
            self.events.push_back(DemuxEvent::damage(damage));
            return;
        }
        let kind = if damage.what() == "truncated-mdat" {
            InputDegradation::TruncatedUnit { position }
        } else {
            InputDegradation::MalformedUnit { position }
        };
        self.events.push_back(DemuxEvent::InputDegraded {
            track: None,
            kind,
            provenance: EventProvenance::default(),
        });
        self.events.push_back(DemuxEvent::damage(damage));
    }

    fn push_malformed(&mut self, position: u64) {
        self.push_damage(broadcast_core::damage::Damage::from(
            Warning::MalformedFragment { offset: position },
        ));
    }

    fn push_truncated(&mut self, position: u64) {
        self.push_damage(broadcast_core::damage::Damage::from(
            Warning::TruncatedFragment { offset: position },
        ));
    }
}

fn abandon_reason(err: &Error, info: &TrackInfo) -> AbandonReason {
    match err {
        Error::UnsupportedSampleEntry { fourcc }
            if fourcc.len() == isobmff::box_types::BOX_TYPE_SIZE =>
        {
            let mut bytes = [0u8; isobmff::box_types::BOX_TYPE_SIZE];
            for (slot, byte) in bytes.iter_mut().zip(fourcc.as_bytes()) {
                *slot = *byte;
            }
            let detail = info
                .entries
                .iter()
                .find(|entry| entry.fourcc == bytes)
                .and_then(|entry| entry.error.clone());
            AbandonReason::UnsupportedSampleEntry {
                fourcc: bytes,
                detail,
            }
        }
        Error::UnsupportedSampleEntry { .. } => AbandonReason::UnsupportedCodec,
        Error::UnexpectedBox { expected } => AbandonReason::MalformedTrack { expected },
        _ => AbandonReason::ConfigUnrecoverable,
    }
}

impl Mp4Demux {
    fn on_sample(&mut self, sref: SampleRef) -> Result<bool> {
        let limit = self.config.limits.max_sample_bytes;
        if sref.size > limit {
            if self.config.mode == isobmff::Mode::Strict {
                return Err(Error::LimitExceeded(
                    broadcast_core::error::LimitExceeded::new(
                        "sample size",
                        u64::from(limit),
                        u64::from(sref.size),
                    ),
                ));
            }
            self.events.push_back(DemuxEvent::damage(
                broadcast_core::damage::Damage::new(
                    broadcast_core::damage::DamageKind::LimitReached,
                    broadcast_core::damage::Severity::Degraded,
                    "sample size",
                )
                .with_byte_range(ByteRange::new(sref.offset, u64::from(sref.size)))
                .with_track(sref.track),
            ));
            if self.batch.is_empty() {
                return Ok(true);
            }
            self.seal_batch();
            return Ok(false);
        }
        if sref.size == 0 {
            if self.batch.is_empty() {
                self.emit_sample(sref, Bytes::new())?;
                return Ok(true);
            }
            self.staged = Some(OwnedStep::Sample(sref));
            self.seal_batch();
            return Ok(false);
        }
        match self.source {
            SourceMode::Seekable => {
                if self.batch.is_empty() {
                    self.push_batch(sref);
                    if self.config.read_window.is_none() {
                        self.seal_batch();
                        return Ok(false);
                    }
                    return Ok(true);
                }
                if self.can_merge(&sref) {
                    self.push_batch(sref);
                    if self.batch.len() >= self.batch_limit() {
                        self.seal_batch();
                        return Ok(false);
                    }
                    return Ok(true);
                }
                self.staged = Some(OwnedStep::Sample(sref));
                self.seal_batch();
                Ok(false)
            }
            SourceMode::Sequential => {
                if self.batch.is_empty() {
                    self.push_batch(sref);
                    if self.config.read_window.is_none()
                        && self.reader.is_fragmented() == Some(false)
                    {
                        self.seal_batch();
                        return Ok(false);
                    }
                    return Ok(true);
                }
                let (start, end) = self
                    .batch_bounds()
                    .unwrap_or((sref.offset, sample_end(&sref)));
                let union_start = start.min(sref.offset);
                let union_end = end.max(sample_end(&sref));
                let cap = self.config.limits.max_need_bytes();
                let window = self.config.read_window.map_or(cap, |window| {
                    u64::try_from(window.get()).unwrap_or(u64::MAX)
                });
                let buffered = end <= self.buf_end() && sample_end(&sref) > self.buf_end();
                if buffered || union_end.saturating_sub(union_start) > window.min(cap) {
                    self.staged = Some(OwnedStep::Sample(sref));
                    self.seal_batch();
                    return Ok(false);
                }
                self.push_batch(sref);
                Ok(true)
            }
        }
    }

    fn can_merge(&self, sref: &SampleRef) -> bool {
        let Some((start, end)) = self.batch_bounds() else {
            return true;
        };
        let Some(window) = self.config.read_window else {
            return false;
        };
        let window = u64::try_from(window.get()).unwrap_or(u64::MAX);
        if sref.offset < start {
            return false;
        }
        if sref.offset.saturating_sub(end) > window {
            return false;
        }
        end.max(sample_end(sref)).saturating_sub(start) <= window
    }

    fn batch_bounds(&self) -> Option<(u64, u64)> {
        self.batch_span
    }

    fn push_batch(&mut self, sref: SampleRef) {
        let (start, end) = (sref.offset, sample_end(&sref));
        self.batch_span = Some(match self.batch_span {
            Some((first, last)) => (first.min(start), last.max(end)),
            None => (start, end),
        });
        self.batch.push(sref);
    }

    fn clear_batch(&mut self) {
        self.batch.clear();
        self.batch_span = None;
    }

    fn take_batch(&mut self) -> Vec<SampleRef> {
        self.batch_span = None;
        core::mem::take(&mut self.batch)
    }

    /// Hand a drained batch's allocation back, so a run of one-sample batches
    /// does not allocate a vector per sample.
    fn reuse_batch(&mut self, mut samples: Vec<SampleRef>) {
        samples.clear();
        if self.batch.is_empty() {
            self.batch = samples;
        }
    }

    fn seal_batch(&mut self) {
        let Some((start, end)) = self.batch_bounds() else {
            return;
        };
        self.batch_range = Some(ByteRange::new(start, end.saturating_sub(start)));
    }

    fn batch_limit(&self) -> usize {
        usize::try_from(self.config.limits.max_samples_per_track).unwrap_or(usize::MAX)
    }

    fn emit_batch_from_buffer(&mut self, range: ByteRange) -> Result<bool> {
        let available_end = self.buf_end();
        if range.offset() > available_end {
            if self.eof {
                self.push_truncated(range.offset());
                self.clear_batch();
                self.done = true;
                return Ok(true);
            }
            return Ok(false);
        }
        if range.offset() > self.buf_start {
            self.discard_to(range.offset());
        }
        if range.offset() < self.buf_start {
            return Err(Error::InvalidInput(
                "MP4 sample range lies behind the sequential buffer",
            ));
        }
        if self.buf_end() < end_of(range)? {
            if !self.eof {
                return Ok(false);
            }
            self.truncate_batch();
            return Ok(true);
        }
        let mut samples = self.take_batch();
        let mut last_offset = range.offset();
        for sref in samples.drain(..) {
            let start = usize::try_from(sref.offset.saturating_sub(self.buf_start)).unwrap_or(0);
            let size = usize::try_from(sref.size).unwrap_or(0);
            let end = start.saturating_add(size);
            if end > self.buf.len() {
                self.push_truncated(sref.offset);
                break;
            }
            last_offset = last_offset.max(sref.offset);
            let data = Bytes::copy_from_slice(&self.buf[start..end]);
            self.emit_sample(sref, data)?;
        }
        self.reuse_batch(samples);
        self.batch_range = None;
        self.discard_to(last_offset);
        Ok(true)
    }

    fn truncate_batch(&mut self) {
        let samples = self.take_batch();
        for sref in samples {
            if sample_end(&sref) <= self.buf_end() {
                let start =
                    usize::try_from(sref.offset.saturating_sub(self.buf_start)).unwrap_or(0);
                let size = usize::try_from(sref.size).unwrap_or(0);
                let data = Bytes::copy_from_slice(&self.buf[start..start.saturating_add(size)]);
                if let Err(err) = self.emit_sample(sref, data) {
                    self.poisoned = Some(err);
                    break;
                }
            } else {
                self.push_truncated(sref.offset);
                break;
            }
        }
        self.batch_range = None;
    }

    fn drop_edit_shift(&mut self, index: usize) {
        let Some(state) = self.tracks.get_mut(index) else {
            return;
        };
        let id = state.id;
        if let Some(mapped) = state.mapped.as_mut() {
            mapped.edit_shift = 0;
        }
        self.events.push_back(DemuxEvent::damage(
            Damage::from(EditFinding::ShiftNotRepresentable).with_track(id),
        ));
    }

    fn emit_sample(&mut self, sref: SampleRef, data: Bytes) -> Result<()> {
        self.consume_floor(&sref);
        let Some(index) = self.track_position(sref.track) else {
            return Ok(());
        };
        let edit_shift = self
            .tracks
            .get(index)
            .and_then(|state| state.mapped.as_ref())
            .map_or(0, |mapped| mapped.edit_shift);
        let stated = i64::try_from(sref.decode_time)
            .map_err(|_| Error::InvalidInput("decode time exceeds i64"))?;
        let composition = i64::from(sref.composition_offset);
        let dts = match stated
            .checked_add(edit_shift)
            .filter(|shifted| shifted.checked_add(composition).is_some())
        {
            Some(shifted) => shifted,
            None => {
                self.drop_edit_shift(index);
                stated
            }
        };
        let pts = isobmff::frag_offsets::add_offset(dts, i64::from(sref.composition_offset))?;
        let mapped_spec = self
            .tracks
            .get(index)
            .and_then(|state| state.mapped.as_ref())
            .map(|mapped| &mapped.spec);
        let constant_iv = mapped_spec
            .and_then(|spec| spec.protection.as_ref())
            .is_some_and(|protection| protection.tenc.default_per_sample_iv_size == 0);
        let unrecognised = mapped_spec.is_some_and(|spec| spec.unrecognised_protection.is_some());
        let mut sample = Sample {
            data,
            timing: Some(SampleTiming::timed_with_duration(dts, pts, sref.duration)),
            flags: SampleFlags::new(sref.sync),
            provenance: None,
            display: None,
            protection: match sref.aux.as_ref() {
                Some(aux) => Some(Arc::new(SampleProtection::from(aux))),
                None if constant_iv || unrecognised || sref.encryption_group.is_some() => {
                    Some(Arc::new(SampleProtection {
                        iv: Bytes::new(),
                        subsamples: Vec::new(),
                        key_group: sref.encryption_group.clone(),
                        keyed_entry: None,
                    }))
                }
                None => None,
            },
            trim: crate::ir::SampleTrim::NONE,
        };
        let added = {
            let state = self
                .tracks
                .get_mut(index)
                .ok_or(Error::InvalidInput("unknown track"))?;
            let Some(mapped) = state.mapped.as_mut() else {
                return Ok(());
            };
            if let Some(length_size) = mapped.length_size {
                normalise_nal_lengths(length_size, &mut sample)?;
            }
            if mapped.live {
                None
            } else {
                let fragmented = self.reader.is_fragmented() == Some(true);
                let readable: &[u8] = if mapped.spec.is_protected() && sample.protection.is_none() {
                    &[]
                } else {
                    sample.readable_prefix()
                };
                refine_legacy_config(&mut mapped.spec.config, readable);
                if mapped.spec.padding.is_none()
                    && matches!(mapped.spec.config, CodecConfig::MpegAudio { .. })
                    && let Some(padding) = crate::media::lame_padding(readable)
                {
                    mapped.spec.padding = padding;
                }
                if mapped.in_band && fragmented {
                    mapped.tagger = InbandDisplayTagger::new(&mapped.spec.config, &mapped.extra);
                }
                if fragmented
                    && !mapped.spec.is_protected()
                    && matches!(mapped.spec.config, CodecConfig::Hevc { .. })
                {
                    mapped.spec.hdr10plus =
                        broadcast_bitstream::Hdr10PlusMetadata::sample_carries_hdr10plus(
                            &sample.data,
                        );
                }
                if !mapped.spec.is_protected()
                    && matches!(mapped.spec.config, CodecConfig::Av1 { .. })
                {
                    let mut findings = broadcast_bitstream::Findings::new();
                    let mut hdr = mapped.spec.hdr.unwrap_or_default();
                    hdr.absorb_av1_obus(&sample.data, &mut findings);
                    if !hdr.is_empty() {
                        mapped.spec.hdr = Some(hdr);
                    }
                    mapped.spec.hdr10plus =
                        broadcast_bitstream::Hdr10PlusMetadata::av1_sample_carries_hdr10plus(
                            &sample.data,
                            &mut findings,
                        );
                }
                mapped.live = true;
                Some(mapped.spec.clone())
            }
        };
        if let Some(spec) = added {
            self.events.push_back(DemuxEvent::TrackAdded(spec));
            self.maybe_resolve();
        }
        if let Some(state) = self.tracks.get_mut(index)
            && let Some(mapped) = state.mapped.as_mut()
            && !mapped.spec.is_protected()
            && let Some(tagger) = mapped.tagger.as_mut()
        {
            let findings = tagger.tag(&mut sample);
            self.events.extend(
                findings
                    .into_vec()
                    .into_iter()
                    .map(|finding| DemuxEvent::damage(finding.into())),
            );
        }
        self.events.push_back(DemuxEvent::Sample {
            track_id: sref.track,
            sample,
        });
        Ok(())
    }

    fn track_position(&self, id: broadcast_core::ids::TrackId) -> Option<usize> {
        self.tracks.iter().position(|state| state.id == id)
    }
}

fn sample_end(sref: &SampleRef) -> u64 {
    sref.offset.saturating_add(u64::from(sref.size))
}

/// One progressive track's sample offsets in sample order, read from its
/// tables without touching media bytes.
fn track_offsets<'a>(
    plan: &isobmff::plan::SamplePlan<'a>,
    track: broadcast_core::ids::TrackId,
    limits: &Limits,
) -> Option<impl Iterator<Item = u64> + 'a> {
    let cursor = plan.cursor(track, limits).ok()?;
    Some(
        cursor
            .map_while(core::result::Result::ok)
            .map(|sref| sref.offset),
    )
}

/// A run of one track's samples, by index, whose later samples of the same
/// track start below their own offset: `floor` is the lowest offset any
/// sample from `first` on still needs.
#[derive(Debug, Clone, Copy)]
struct FloorRun {
    first: u32,
    last: u32,
    floor: u64,
}

/// One track's runs and the index of its first sample not yet handed out.
#[derive(Debug)]
struct TrackFloor {
    track: broadcast_core::ids::TrackId,
    runs: Vec<FloorRun>,
    next_run: usize,
    next_index: u32,
}

impl TrackFloor {
    fn floor(&self) -> Option<u64> {
        let run = self.runs.get(self.next_run)?;
        (run.first <= self.next_index).then_some(run.floor)
    }

    fn consume(&mut self, index: u32) {
        let next = index.saturating_add(1);
        if next <= self.next_index {
            return;
        }
        self.next_index = next;
        while self
            .runs
            .get(self.next_run)
            .is_some_and(|run| run.last < self.next_index)
        {
            self.next_run += 1;
        }
    }
}

/// The runs of a track whose sample offsets go backwards, from its offsets in
/// sample order. A sample whose suffix minimum lies below its own offset needs
/// that minimum kept, and so does the sample after it, which can start behind
/// it; every other sample starts at or after the one handed out before it.
fn floor_runs(offsets: &[u64]) -> Vec<FloorRun> {
    let mut lowest = alloc::vec![0; offsets.len()];
    let mut running: Option<u64> = None;
    for (index, &offset) in offsets.iter().enumerate().rev() {
        let low = running.map_or(offset, |low| low.min(offset));
        running = Some(low);
        lowest[index] = low;
    }
    let mut runs: Vec<FloorRun> = Vec::new();
    let mut after_backward = false;
    for (index, (&offset, &floor)) in offsets.iter().zip(&lowest).enumerate() {
        let backward = floor < offset;
        let covered = backward || after_backward;
        after_backward = backward;
        let Ok(index) = u32::try_from(index) else {
            break;
        };
        if !covered {
            continue;
        }
        match runs.last_mut() {
            Some(run) if run.floor == floor && run.last.saturating_add(1) == index => {
                run.last = index;
            }
            _ => runs.push(FloorRun {
                first: index,
                last: index,
                floor,
            }),
        }
    }
    runs
}

impl Mp4Demux {
    fn buf_end(&self) -> u64 {
        self.buf_start
            .saturating_add(u64::try_from(self.buf.len()).unwrap_or(u64::MAX))
    }

    /// The lowest offset a sample not yet handed out still needs, beyond the
    /// next sample in file order.
    fn retain_floor(&self) -> Option<u64> {
        self.floors.iter().filter_map(TrackFloor::floor).min()
    }

    /// Record, for a progressive sequential read, each track's samples whose
    /// later samples reach back below them. The common case, every track's
    /// offsets non-decreasing, records nothing and allocates nothing.
    fn build_floors(&mut self) {
        self.floors.clear();
        if self.source != SourceMode::Sequential || self.reader.is_fragmented() != Some(false) {
            return;
        }
        let Some(plan) = self.reader.plan() else {
            return;
        };
        let limits = self.config.limits;
        let mut floors = Vec::new();
        for info in plan.tracks() {
            let Some(mut walk) = track_offsets(&plan, info.track_id, &limits) else {
                continue;
            };
            let mut previous = 0;
            let backwards = walk.any(|offset| {
                let behind = offset < previous;
                previous = offset;
                behind
            });
            if !backwards {
                continue;
            }
            let Some(walk) = track_offsets(&plan, info.track_id, &limits) else {
                continue;
            };
            let all: Vec<u64> = walk.collect();
            floors.push(TrackFloor {
                track: info.track_id,
                runs: floor_runs(&all),
                next_run: 0,
                next_index: 0,
            });
        }
        self.floors = floors;
    }

    fn consume_floor(&mut self, sref: &SampleRef) {
        if let Some(floor) = self
            .floors
            .iter_mut()
            .find(|floor| floor.track == sref.track)
        {
            floor.consume(sref.index);
        }
    }

    fn discard_to(&mut self, absolute: u64) {
        let absolute = self
            .retain_floor()
            .map_or(absolute, |floor| floor.min(absolute));
        let keep = u64::try_from(isobmff::box_types::MAX_BOX_HEADER_SIZE).unwrap_or(0);
        let target = absolute.saturating_sub(keep);
        if target <= self.buf_start {
            return;
        }
        let drop = target - self.buf_start;
        let drop = usize::try_from(drop)
            .unwrap_or(usize::MAX)
            .min(self.buf.len());
        if drop == 0 {
            return;
        }
        self.buf.advance(drop);
        self.buf_start = self
            .buf_start
            .saturating_add(u64::try_from(drop).unwrap_or(u64::MAX));
    }

    fn supply_structure_from_buffer(&mut self, range: ByteRange) -> Result<bool> {
        if range.offset() < self.buf_start {
            return Err(Error::InvalidInput(
                "MP4 structure range lies behind the sequential buffer",
            ));
        }
        let rel = usize::try_from(range.offset() - self.buf_start).unwrap_or(usize::MAX);
        if rel > self.buf.len() {
            if self.eof {
                self.truncate_structure(range);
                return Ok(true);
            }
            return Ok(false);
        }
        let available = self.buf.len() - rel;
        let wanted = usize::try_from(range.len()).unwrap_or(usize::MAX);
        if available >= wanted {
            self.last_structure = range.offset();
            self.reader
                .supply(range.offset(), &self.buf[rel..rel + wanted])?;
            self.discard_to(end_of(range)?);
            return Ok(true);
        }
        if !self.eof {
            return Ok(false);
        }
        let supplied = &self.buf[rel..];
        match self.reader.supply(range.offset(), supplied) {
            Ok(()) => {
                let end = range
                    .offset()
                    .saturating_add(u64::try_from(available).unwrap_or(u64::MAX));
                self.discard_to(end);
                Ok(true)
            }
            Err(err) if is_truncation_error(&err) => {
                self.truncate_structure(range);
                Ok(true)
            }
            Err(err) => Err(err.into()),
        }
    }

    fn truncate_structure(&mut self, range: ByteRange) {
        self.push_truncated(range.offset());
        self.done = true;
    }

    fn supply_structure_at_eof(&mut self, range: ByteRange) -> Result<bool> {
        match self.reader.supply(range.offset(), &[]) {
            Ok(()) => Ok(true),
            Err(err) if is_truncation_error(&err) => {
                self.truncate_structure(range);
                Ok(true)
            }
            Err(err) => Err(err.into()),
        }
    }

    fn feed_at(&mut self, offset: u64, bytes: Bytes) -> Result<()> {
        let got_len = u64::try_from(bytes.len()).unwrap_or(u64::MAX);
        let (range, is_sample) = if let Some(range) = self.structure {
            (range, false)
        } else if let Some(range) = self.batch_range {
            (range, true)
        } else {
            return Err(Error::InvalidInput(
                "Mp4Demux was fed with no outstanding byte range",
            ));
        };
        if offset != range.offset() || got_len > range.len() {
            return Err(Error::InputRangeMismatch {
                expected_offset: range.offset(),
                expected_len: range.len(),
                got_offset: offset,
                got_len,
            });
        }
        if is_sample {
            self.batch_range = None;
            self.emit_batch_bytes(range, bytes)?;
        } else {
            self.last_structure = range.offset();
            self.structure = None;
            let short = got_len < range.len();
            if short {
                self.eof = true;
            }
            match self.reader.supply(range.offset(), &bytes) {
                Ok(()) => {}
                Err(err) if is_truncation_error(&err) => {
                    self.truncate_structure(range);
                }
                Err(isobmff::Error::BoxSizeUnderflow { .. })
                    if self.saw_tracks
                        && usize::try_from(range.len())
                            .is_ok_and(|len| len > isobmff::box_types::BOX_HEADER_MIN_SIZE)
                        && bytes.len()
                            >= isobmff::box_types::BOX_TYPE_SIZE + BOX_SIZE_FIELD_SIZE
                        && read_box_size(&bytes)
                            >= u32::try_from(isobmff::box_types::BOX_HEADER_MIN_SIZE)
                                .unwrap_or(u32::MAX) =>
                {
                    self.push_malformed(range.offset());
                    self.reader.end_of_unit(end_of(range)?)?;
                    self.done = false;
                }
                Err(isobmff::Error::SampleDataBudgetExceeded { .. }) => {
                    self.push_malformed(range.offset());
                    self.reader.end_of_unit(end_of(range)?)?;
                    self.done = false;
                }
                Err(err) => return Err(err.into()),
            }
        }
        let pumped = self.pump();
        if pumped.as_ref().err().is_some_and(is_truncation_error_crate) {
            self.push_truncated(range.offset());
            self.done = true;
            return Ok(());
        }
        pumped
    }

    fn emit_batch_bytes(&mut self, range: ByteRange, bytes: Bytes) -> Result<()> {
        let samples = self.take_batch();
        for sref in samples {
            let start = sref.offset.saturating_sub(range.offset());
            let end = start.saturating_add(u64::from(sref.size));
            let (Ok(start), Ok(end)) = (usize::try_from(start), usize::try_from(end)) else {
                self.push_truncated(sref.offset);
                return Ok(());
            };
            if end > bytes.len() {
                self.push_truncated(sref.offset);
                return Ok(());
            }
            let data = bytes.slice(start..end);
            self.emit_sample(sref, data)?;
        }
        Ok(())
    }

    fn feed_next(&mut self, data: &[u8]) -> Result<()> {
        if let Some(offset) = self.next_need_offset() {
            self.discard_to(offset);
        }
        let cap = usize::try_from(self.config.limits.max_need_bytes()).unwrap_or(usize::MAX);
        if self.buf.len().saturating_add(data.len()) > cap {
            return Err(Error::LimitExceeded(
                broadcast_core::error::LimitExceeded::new(
                    "mp4 sequential buffer",
                    u64::try_from(cap).unwrap_or(u64::MAX),
                    u64::try_from(self.buf.len().saturating_add(data.len())).unwrap_or(u64::MAX),
                ),
            ));
        }
        self.buf.extend_from_slice(data);
        self.pump()
    }

    fn next_need_offset(&self) -> Option<u64> {
        if let Some(range) = self.structure {
            return Some(range.offset());
        }
        self.batch_range.map(|range| range.offset())
    }

    fn demand_inner(&self) -> Demand {
        if self.poisoned.is_some() {
            return Demand::Saturated;
        }
        match self.source {
            SourceMode::Seekable => {
                if let Some(range) = self.structure {
                    return Demand::At {
                        offset: range.offset(),
                        len: usize::try_from(range.len()).unwrap_or(usize::MAX),
                    };
                }
                if let Some(range) = self.batch_range {
                    return Demand::At {
                        offset: range.offset(),
                        len: usize::try_from(range.len()).unwrap_or(usize::MAX),
                    };
                }
                Demand::Saturated
            }
            SourceMode::Sequential => {
                let cap = self.config.limits.max_need_bytes();
                let buffered = u64::try_from(self.buf.len()).unwrap_or(u64::MAX);
                if buffered >= cap {
                    return Demand::Saturated;
                }
                if self.done || self.finished || self.eof {
                    return Demand::Saturated;
                }
                let room = cap - buffered;
                let wanted = self
                    .structure
                    .or(self.batch_range)
                    .and_then(|range| range.end())
                    .map(|end| end.saturating_sub(self.buf_end()))
                    .filter(|&wanted| wanted > 0);
                let ask = wanted.map_or(room, |wanted| wanted.min(room));
                Demand::Next {
                    hint: usize::try_from(ask).unwrap_or(usize::MAX),
                }
            }
        }
    }
}

fn is_truncation_error(err: &isobmff::Error) -> bool {
    matches!(
        err,
        isobmff::Error::BufferTooShort(_)
            | isobmff::Error::LargesizeBufferTooShort { .. }
            | isobmff::Error::UuidBufferTooShort { .. }
    )
}

fn read_box_size(bytes: &[u8]) -> u32 {
    let mut size = [0u8; BOX_SIZE_FIELD_SIZE];
    size.copy_from_slice(&bytes[..4]);
    u32::from_be_bytes(size)
}

fn is_truncation_error_crate(err: &Error) -> bool {
    matches!(
        err,
        Error::BufferTooShort(_)
            | Error::LargesizeBufferTooShort { .. }
            | Error::UuidBufferTooShort { .. }
    )
}

/// The offset one past `range`, or an error when the input declares a range
/// that ends past the largest 64-bit offset (it cannot be read).
fn end_of(range: broadcast_core::range::ByteRange) -> Result<u64> {
    range.end().ok_or(Error::InvalidValue(
        broadcast_core::error::InvalidValue::new(
            "MP4 byte range",
            range.len(),
            "the range ends past the largest 64-bit offset",
        ),
    ))
}

/// Drive a seekable [`Mp4Demux`] to the end of its input, one byte range at a
/// time: `read` answers each [`Demand::At`] with the bytes at `(offset,
/// len)` (fewer only at the end of the input), `sink` receives every
/// [`DemuxEvent`] as it is produced.
///
/// The one driver every seekable caller shares, so the error policy is one
/// policy: the events already queued are always delivered to `sink` before
/// the run ends, and the demuxer's own verdict is the inner result. The outer
/// result is the caller's: a failed `read` or `sink` stops the run at once.
///
/// # Errors
/// The outer error is whatever `read` or `sink` returned; the inner one is the
/// stage's [`Error`] from a `feed` or from `finish`.
pub fn drive<E>(
    demux: &mut Mp4Demux,
    mut read: impl FnMut(u64, usize) -> core::result::Result<Bytes, E>,
    mut sink: impl FnMut(&Mp4Demux, DemuxEvent) -> core::result::Result<(), E>,
) -> core::result::Result<Result<()>, E> {
    loop {
        while let Some(event) = demux.poll() {
            sink(demux, event)?;
        }
        let demand = demux.demand();
        let Demand::At { offset, len } = demand else {
            break;
        };
        let bytes = read(offset, len)?;
        if let Err(error) = demux.feed(Mp4Input::At { offset, bytes }, Instant::ZERO) {
            while let Some(event) = demux.poll() {
                sink(demux, event)?;
            }
            return Ok(Err(error));
        }
    }
    let finished = demux.finish();
    while let Some(event) = demux.poll() {
        sink(demux, event)?;
    }
    Ok(finished)
}

/// [`drive`] over an in-memory image.
///
/// # Errors
/// As [`drive`]; only `sink` can fail the outer result.
pub fn drive_slice<E>(
    demux: &mut Mp4Demux,
    bounded_image: &[u8],
    sink: impl FnMut(&Mp4Demux, DemuxEvent) -> core::result::Result<(), E>,
) -> core::result::Result<Result<()>, E> {
    drive(
        demux,
        |offset, want| {
            let start = usize::try_from(offset).unwrap_or(usize::MAX);
            let end = start.saturating_add(want).min(bounded_image.len());
            Ok(Bytes::copy_from_slice(
                bounded_image.get(start..end).unwrap_or(&[]),
            ))
        },
        sink,
    )
}

/// [`drive`] over a `Read + Seek` source: one seek and one bounded read per
/// demanded range, never a read to the end.
///
/// # Errors
/// As [`drive`]; a failed seek or read is the outer error.
#[cfg(feature = "std")]
pub fn drive_read_seek<R, E>(
    demux: &mut Mp4Demux,
    reader: &mut R,
    sink: impl FnMut(&Mp4Demux, DemuxEvent) -> core::result::Result<(), E>,
) -> core::result::Result<Result<()>, E>
where
    R: std::io::Read + std::io::Seek,
    E: From<std::io::Error>,
{
    drive(
        demux,
        |offset, want| {
            reader.seek(std::io::SeekFrom::Start(offset))?;
            let mut buffer = Vec::new();
            isobmff::driver::read_up_to(reader, &mut buffer, want)?;
            Ok(Bytes::from(buffer))
        },
        sink,
    )
}

impl Stage for Mp4Demux {
    type In<'a> = Mp4Input<'a>;
    type Out = DemuxEvent;
    type Error = Error;

    fn feed(&mut self, input: Self::In<'_>, _now: Instant) -> Result<()> {
        if let Some(err) = &self.poisoned {
            return Err(err.clone());
        }
        match input {
            Mp4Input::Eof => {
                if self.finished {
                    return Ok(());
                }
                self.eof = true;
                self.pump()
            }
            Mp4Input::At { offset, bytes } => {
                if self.finished {
                    return Err(Error::FedAfterFinish);
                }
                if self.eof {
                    return Err(Error::FedAfterFinish);
                }
                if self.source != SourceMode::Seekable {
                    return Err(Error::InputModeMismatch {
                        stage: "Mp4Demux",
                        input: "seekable byte range",
                    });
                }
                self.feed_at(offset, bytes)
            }
            Mp4Input::Next(data) => {
                if self.finished {
                    return Err(Error::FedAfterFinish);
                }
                if self.eof {
                    return Err(Error::FedAfterFinish);
                }
                if self.source != SourceMode::Sequential {
                    return Err(Error::InputModeMismatch {
                        stage: "Mp4Demux",
                        input: "sequential bytes",
                    });
                }
                self.feed_next(data)
            }
            Mp4Input::SegmentEnd => {
                if self.finished {
                    return Err(Error::FedAfterFinish);
                }
                if self.eof {
                    return Err(Error::FedAfterFinish);
                }
                if self.source != SourceMode::Sequential {
                    return Err(Error::InvalidInput(
                        "Mp4Input::SegmentEnd was fed to a seekable Mp4Demux",
                    ));
                }
                let result = self.segment_end();
                if let Err(err) = &result {
                    self.poisoned = Some(err.clone());
                }
                result
            }
        }
    }

    fn poll(&mut self) -> Option<DemuxEvent> {
        self.events.pop_front()
    }

    fn finish(&mut self) -> Result<()> {
        if let Some(err) = &self.poisoned {
            return Err(err.clone());
        }
        if self.finished {
            return Ok(());
        }
        self.finished = true;
        self.eof = true;
        loop {
            let before = (
                self.batch.len(),
                self.batch_range.is_some(),
                self.structure.is_some(),
                self.staged.is_some(),
                self.events.len(),
            );
            if let Err(err) = self.pump() {
                if !is_truncation_error_crate(&err) {
                    return Err(err);
                }
                let position = self
                    .structure
                    .or(self.batch_range)
                    .map_or(self.buf_start, |range| range.offset());
                self.structure = None;
                self.batch_range = None;
                self.push_truncated(position);
                self.done = true;
            }
            let after = (
                self.batch.len(),
                self.batch_range.is_some(),
                self.structure.is_some(),
                self.staged.is_some(),
                self.events.len(),
            );
            if self.done || after == before {
                break;
            }
        }
        self.finish_flush();
        Ok(())
    }

    fn demand(&self) -> Demand {
        self.demand_inner()
    }
}

/// Feed a validating (`Mode::Strict`) `Mp4Demux` the CMAF init fixture with
/// the timescale of its first `fourcc` header (`mvhd` or `mdhd`) set to 0:
/// the boundary where a wire zero timescale meets this crate.
#[cfg(test)]
pub(crate) fn feed_zero_timescale(fourcc: &[u8; 4]) -> Result<()> {
    zero_timescale_demux(fourcc, isobmff::Mode::Strict)?.finish()
}

#[cfg(test)]
fn zero_timescale_demux(fourcc: &[u8; 4], mode: isobmff::Mode) -> Result<Mp4Demux> {
    let bytes = zero_timescale_init(fourcc);
    let mut demux =
        Mp4Demux::sequential(Mp4DemuxConfig::new(test_harness::isobmff_limits()).with_mode(mode));
    demux.feed(Mp4Input::Next(&bytes), Instant::ZERO)?;
    Ok(demux)
}

/// The CMAF init fixture with the timescale of its first `fourcc` header set
/// to 0.
#[cfg(test)]
fn zero_timescale_init(fourcc: &[u8; 4]) -> Vec<u8> {
    let mut bytes = test_fixtures::read("hls/cmaf-fmp4/init.mp4");
    let at = bytes
        .windows(fourcc.len())
        .position(|window| window == fourcc)
        .expect("the header is in the fixture")
        - 4;
    let timescale = if bytes[at + 8] == 1 { at + 28 } else { at + 20 };
    bytes[timescale..timescale + 4].fill(0);
    bytes
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ir::DemuxEvent;

    const INIT: &str = "hls/cmaf-fmp4/init.mp4";

    /// A zero timescale is an error at the boundary that reads it, never a
    /// silent 1 Hz: a strict demux refuses a wire zero `mdhd`/`mvhd`
    /// timescale with a typed error naming the field.
    #[test]
    fn a_zero_timescale_is_a_typed_error_not_flattened_to_one() {
        for header in [b"mdhd", b"mvhd"] {
            let err = zero_timescale_demux(header, isobmff::Mode::Strict)
                .and_then(|mut demux| demux.finish())
                .expect_err("a wire zero timescale must be refused");
            assert_eq!(
                err,
                crate::Error::InvalidValue(broadcast_core::error::InvalidValue::new(
                    "timescale",
                    0,
                    "must be non-zero"
                ))
            );
        }
    }

    /// Issue #4456: the default best-effort demux of a zero movie timescale
    /// announces every track and reports the fault instead of refusing.
    #[test]
    fn a_zero_movie_timescale_is_demuxed_with_damage_when_tolerant() {
        let bytes = zero_timescale_init(b"mvhd");
        let good = test_fixtures::read(INIT);
        let mut reference =
            Mp4Demux::sequential(Mp4DemuxConfig::new(test_harness::isobmff_limits()));
        reference
            .feed(Mp4Input::Next(&good), Instant::ZERO)
            .expect("feed init");
        let expected: Vec<TrackSpec> = reference.init_tracks().cloned().collect();
        let mut demux = Mp4Demux::sequential(Mp4DemuxConfig::new(test_harness::isobmff_limits()));
        demux
            .feed(Mp4Input::Next(&bytes), Instant::ZERO)
            .expect("a zero movie timescale is read best effort");
        demux.finish().expect("finish");
        let mut announced = Vec::new();
        let mut damaged = false;
        while let Some(event) = demux.poll() {
            match event {
                DemuxEvent::TrackAdded(spec) => announced.push(spec),
                DemuxEvent::Damage(damage) => damaged |= damage.what() == "zero-movie-timescale",
                _ => {}
            }
        }
        assert_eq!(announced, expected, "every track is announced as before");
        assert!(damaged, "the zero timescale is reported");
    }

    #[test]
    fn init_tracks_are_available_before_finish() {
        let bytes = test_fixtures::read(INIT);
        let mut demux = Mp4Demux::sequential(Mp4DemuxConfig::new(test_harness::isobmff_limits()));
        demux
            .feed(Mp4Input::Next(&bytes), Instant::ZERO)
            .expect("feed init");
        let before: Vec<TrackSpec> = demux.init_tracks().cloned().collect();
        assert!(!before.is_empty(), "the moov announces its tracks");

        demux.finish().expect("finish");
        let mut announced: Vec<TrackSpec> = Vec::new();
        while let Some(event) = demux.poll() {
            if let DemuxEvent::TrackAdded(spec) = event {
                announced.push(spec);
            }
        }
        assert_eq!(announced, before, "TrackAdded carries the init's own specs");
    }

    /// In the default (tolerant) mode a wire zero `mdhd` timescale drops that
    /// track with a reported `TrackDropped` and ends the movie without an
    /// error, where `Mode::Strict` refuses it; the dropped track is never
    /// announced with a made-up 1 Hz clock.
    #[test]
    fn a_zero_mdhd_timescale_drops_the_track_with_a_report_when_tolerant() {
        let mut demux =
            zero_timescale_demux(b"mdhd", isobmff::Mode::Permissive).expect("tolerant feed");
        demux.finish().expect("an unreadable track is not an error");
        let mut dropped = 0;
        let mut announced = 0;
        while let Some(event) = demux.poll() {
            match event {
                DemuxEvent::TrackAdded(_) => announced += 1,
                DemuxEvent::Damage(damage)
                    if damage.kind() == broadcast_core::damage::DamageKind::TrackDropped =>
                {
                    dropped += 1;
                }
                _ => {}
            }
        }
        assert_eq!(dropped, 1, "the zero-timescale track is reported dropped");
        let intact = {
            let mut whole =
                Mp4Demux::sequential(Mp4DemuxConfig::new(test_harness::isobmff_limits()));
            let bytes = test_fixtures::read(INIT);
            whole
                .feed(Mp4Input::Next(&bytes), Instant::ZERO)
                .expect("feed");
            whole.init_tracks().count()
        };
        assert_eq!(announced + dropped, intact, "every other track still plays");
    }

    #[test]
    fn buffered_reports_len_and_capacity() {
        let bytes = test_fixtures::read(INIT);
        let mut demux = Mp4Demux::sequential(Mp4DemuxConfig::new(test_harness::isobmff_limits()));
        demux
            .feed(Mp4Input::Next(&bytes), Instant::ZERO)
            .expect("feed init");
        let (len, capacity) = demux.buffered();
        assert!(capacity >= len);
        demux
            .feed(Mp4Input::SegmentEnd, Instant::ZERO)
            .expect("segment end");
        assert_eq!(demux.buffered(), (0, 0), "the buffer is released");
    }
}
