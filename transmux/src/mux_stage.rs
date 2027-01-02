//! The one input and output vocabulary every muxer [`Stage`]
//! speaks: a muxer is `Stage<In<'a> = MuxInput, Out = MuxOutput>`.
//!
//! A muxer holds at most one output unit (a fragment, a TS PES, an FLV tag,
//! a Matroska cluster, an RTP packet group). Manifest packagers never see
//! samples: they render from the [`SegmentSummary`] each [`MuxOutput::Segment`]
//! carries.

use alloc::boxed::Box;
use alloc::collections::{BTreeMap, VecDeque};
use alloc::string::String;
use alloc::vec::Vec;

use broadcast_core::stage::Demand;
use broadcast_core::stage::{Instant, Stage};
use bytes::Bytes;

use crate::error::Result;
pub use crate::interleave::{InterleaveLimits, InterleaveOrder, InterleaveStage};
use crate::ir::{CodecConfig, Sample, SampleTiming, TrackSpec};
use crate::one_behind::{SATURATED_SAMPLE_DURATION, one_behind_span};
use broadcast_core::ids::TrackId;

/// What a muxer stage is fed.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub enum MuxInput {
    /// A track is announced, or an announced track's setup changed.
    Track(Box<TrackSpec>),
    /// One coded sample of an announced track, in decode order per track.
    Sample {
        /// The announced track this sample belongs to.
        track: TrackId,
        /// The sample.
        sample: Sample,
    },
    /// The media timeline is discontinuous before the next sample of
    /// `track`, or of every track when `None`.
    ///
    /// A stage that can express the break records it: an HLS
    /// `#EXT-X-DISCONTINUITY` on the next cut, the next fragment's
    /// `SegmentSummary`, or the MPEG-2 TS adaptation-field
    /// `discontinuity_indicator` on the next packet of each affected
    /// elementary PID, or an emitted [`MuxOutput::Discontinuity`] when only the
    /// manifest (an LL-DASH `Period`) can state it. One that cannot refuses it with
    /// [`Error::UnsupportedFeature`](crate::Error::UnsupportedFeature) rather
    /// than returning `Ok(())` and dropping the mark.
    Discontinuity {
        /// The track the discontinuity applies to; `None` for all tracks.
        track: Option<TrackId>,
    },
    /// `track` is no longer part of the stream before the next sample of any
    /// other track: the source stopped carrying it (a PMT version bump that
    /// drops an elementary stream, a track that ended early).
    ///
    /// The demux side already names this ([`DemuxEvent::TrackRemoved`]), so a
    /// transform that removes a track says it here. A muxer whose output has a
    /// fixed track set (an fMP4/CMAF init segment, a progressive file) refuses
    /// it with [`Error::UnsupportedFeature`](crate::Error::UnsupportedFeature)
    /// rather than silently continuing to describe a track it will never see
    /// again; an MPEG-2 TS muxer re-emits its PMT without the stream.
    ///
    /// [`DemuxEvent::TrackRemoved`]: crate::ir::DemuxEvent::TrackRemoved
    TrackRemoved {
        /// The track the source stopped carrying.
        track: TrackId,
    },
    /// Close the unit being built now, without waiting for its natural cut.
    Flush,
}

impl MuxInput {
    /// Refuse a protected track announcement or protected sample, for a muxer
    /// whose container has no carriage for common encryption
    /// ([`Error::ProtectionNotCarried`](crate::Error::ProtectionNotCarried)).
    ///
    /// # Errors
    /// When the input is a track that [`TrackSpec::is_protected`], or a sample
    /// that carries [`Sample::protection`].
    pub fn require_clear(&self, output: &'static str) -> crate::Result<()> {
        let protected = match self {
            MuxInput::Track(spec) => Some((spec.track_id, spec.is_protected())),
            MuxInput::Sample { track, sample } => Some((*track, sample.protection.is_some())),
            _ => None,
        };
        match protected {
            Some((track, true)) => Err(crate::Error::ProtectionNotCarried { track, output }),
            _ => Ok(()),
        }
    }

    /// The mux-vocabulary input a demux event becomes, or `None` for an event
    /// with no place in it (a degradation note, a display-geometry change, a
    /// clock reference).
    ///
    /// The demux side's event vocabulary is wider than a muxer's, so this is
    /// the one translation: the CLI and the `test-harness` `Repackage` both route their
    /// demux events through it before feeding a transform.
    #[must_use]
    pub fn from_demux(event: crate::ir::DemuxEvent) -> Option<Self> {
        use crate::ir::DemuxEvent;
        match event {
            DemuxEvent::TrackAdded(spec) | DemuxEvent::TrackUpdated(spec) => {
                Some(MuxInput::Track(Box::new(spec)))
            }
            DemuxEvent::TrackRemoved { track_id, .. } => {
                Some(MuxInput::TrackRemoved { track: track_id })
            }
            DemuxEvent::Sample { track_id, sample } => Some(MuxInput::Sample {
                track: track_id,
                sample,
            }),
            DemuxEvent::Discontinuity { track, .. } => Some(MuxInput::Discontinuity { track }),
            _ => None,
        }
    }
}

/// What a muxer stage produces.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum MuxOutput {
    /// Bytes appended to the output stream.
    Bytes(Bytes),
    /// Bytes written over an earlier part of the output at `offset`; only a
    /// muxer writing to a seekable output emits this.
    BytesAt {
        /// Absolute byte offset in the output.
        offset: u64,
        /// The bytes to write there.
        bytes: Bytes,
    },
    /// An initialisation segment.
    Init(Bytes),
    /// One finished media segment and its summary.
    Segment(Box<SegmentOut>),
    /// The media timeline breaks before the next output unit.
    ///
    /// A muxer whose format has no in-stream marker (LL-DASH chunks: the break
    /// is a new `Period` in the manifest) emits this so its caller renders the
    /// break instead of the stage silently dropping [`MuxInput::Discontinuity`].
    Discontinuity {
        /// The track the break applies to; `None` for all tracks.
        track: Option<TrackId>,
    },
    /// A rendered playlist or manifest.
    Text(String),
}

#[derive(Debug, Default)]
struct SampleLengthTrack {
    pid: Option<u16>,
    held: Option<Sample>,
    last_ts: Option<i64>,
    last_gap: u32,
}

/// Holds a timed data sample with no stated length until the next sample of
/// its track (or a discontinuity, a removed track, a flush or the end) gives
/// its length, then hands it on with that span; every sample else passes
/// through at once and untouched, in order.
///
/// Compose it in front of a muxer as [`InterleaveStage`] is composed. A
/// caller that writes the data tracks of a live source into MP4 or Matroska
/// needs it, because such a source states no length for a data sample. The
/// cost is that a data sample waits for the next sample of its track (or one
/// of the events above) before it leaves.
#[derive(Debug, Default)]
pub struct SampleLengthStage {
    tracks: BTreeMap<TrackId, SampleLengthTrack>,
    held_order: Vec<TrackId>,
    out: VecDeque<MuxInput>,
}

impl SampleLengthStage {
    /// A stage with no tracks; announce them with [`MuxInput::Track`] before
    /// feeding their samples.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    fn register(&mut self, spec: &TrackSpec) {
        if !matches!(spec.config, CodecConfig::Data { .. }) {
            self.tracks.remove(&spec.track_id);
            return;
        }
        let state = self.tracks.entry(spec.track_id).or_default();
        state.pid = spec.source_pid.map(|pid| pid.value());
    }

    fn push_sample(&mut self, track: TrackId, sample: Sample) -> [Option<Sample>; 2] {
        let Some(state) = self.tracks.get_mut(&track) else {
            return [Some(sample), None];
        };
        let mut ready: [Option<Sample>; 2] = [None, None];
        let here = sample_timestamp(&sample);
        if let Some(mut previous) = state.held.take() {
            let duration = match (sample_timestamp(&previous), here) {
                (Some(previous), Some(next)) => {
                    one_behind_span(i128::from(previous), i128::from(next))
                        .unwrap_or(SATURATED_SAMPLE_DURATION)
                }
                _ => state.last_gap,
            };
            set_duration(&mut previous, duration);
            ready[0] = Some(previous);
        }
        if let Some(here) = here {
            if let Some(previous) = state.last_ts {
                state.last_gap = one_behind_span(i128::from(previous), i128::from(here))
                    .unwrap_or(SATURATED_SAMPLE_DURATION);
            }
            state.last_ts = Some(here);
        }
        let held = here.is_some() && sample.timing.and_then(|timing| timing.duration()).is_none();
        if held {
            if !self.held_order.contains(&track) {
                self.held_order.push(track);
            }
            state.held = Some(sample);
        } else {
            self.held_order.retain(|&id| id != track);
            if ready[0].is_some() {
                ready[1] = Some(sample);
            } else {
                ready[0] = Some(sample);
            }
        }
        ready
    }

    fn flush_tracks(&mut self, track: Option<TrackId>) -> Vec<(TrackId, Sample)> {
        let mut out = Vec::new();
        let mut ids = core::mem::take(&mut self.held_order);
        if track.is_none() {
            ids.sort_by_key(|id| self.tracks.get(id).and_then(|state| state.pid));
        }
        for id in ids {
            if track.is_some_and(|named| named != id) {
                self.held_order.push(id);
                continue;
            }
            let Some(state) = self.tracks.get_mut(&id) else {
                continue;
            };
            if let Some(mut held) = state.held.take() {
                set_duration(&mut held, state.last_gap);
                out.push((id, held));
            }
            state.last_ts = None;
            state.last_gap = 0;
        }
        match track {
            None => {
                for state in self.tracks.values_mut() {
                    state.last_ts = None;
                    state.last_gap = 0;
                }
            }
            Some(id) => {
                if let Some(state) = self.tracks.get_mut(&id) {
                    state.last_ts = None;
                    state.last_gap = 0;
                }
            }
        }
        out
    }

    fn emit_flushed(&mut self, track: Option<TrackId>) {
        for (track, sample) in self.flush_tracks(track) {
            self.out.push_back(MuxInput::Sample { track, sample });
        }
    }
}

fn sample_timestamp(sample: &Sample) -> Option<i64> {
    sample
        .timing
        .and_then(|timing| timing.pts().or_else(|| timing.dts()))
}

fn set_duration(sample: &mut Sample, duration: u32) {
    let Some(timing) = sample.timing else {
        return;
    };
    let dts = timing.dts().unwrap_or_default();
    let pts = timing.pts().unwrap_or_default();
    sample.timing = Some(SampleTiming::timed_with_duration(dts, pts, duration));
}

impl Stage for SampleLengthStage {
    type In<'a> = MuxInput;
    type Out = MuxInput;
    type Error = crate::Error;

    fn feed(&mut self, input: MuxInput, _now: Instant) -> Result<()> {
        match input {
            MuxInput::Track(spec) => {
                let was_data = self.tracks.contains_key(&spec.track_id);
                let is_data = matches!(spec.config, CodecConfig::Data { .. });
                if was_data && !is_data {
                    self.emit_flushed(Some(spec.track_id));
                }
                self.register(&spec);
                self.out.push_back(MuxInput::Track(spec));
            }
            MuxInput::Sample { track, sample } => {
                for sample in self.push_sample(track, sample).into_iter().flatten() {
                    self.out.push_back(MuxInput::Sample { track, sample });
                }
            }
            MuxInput::Discontinuity { track } => {
                self.emit_flushed(track);
                self.out.push_back(MuxInput::Discontinuity { track });
            }
            MuxInput::TrackRemoved { track } => {
                self.emit_flushed(Some(track));
                self.tracks.remove(&track);
                self.out.push_back(MuxInput::TrackRemoved { track });
            }
            MuxInput::Flush => {
                self.emit_flushed(None);
                self.out.push_back(MuxInput::Flush);
            }
        }
        Ok(())
    }

    fn poll(&mut self) -> Option<Self::Out> {
        self.out.pop_front()
    }

    fn finish(&mut self) -> Result<()> {
        self.emit_flushed(None);
        Ok(())
    }
}

/// One finished media segment.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SegmentOut {
    /// The segment's bytes.
    pub bytes: Bytes,
    /// What a manifest needs to describe the segment as a whole.
    pub summary: SegmentSummary,
    /// One entry per track the segment carries, in the segment's track order:
    /// what a per-representation manifest needs (its own start, duration, byte
    /// count and sample count), which the segment-level summary cannot express.
    pub tracks: Vec<TrackPart>,
}

/// One track's share of a segment: the per-representation view a DASH or Smooth
/// manifest describes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TrackPart {
    /// The track this part belongs to.
    pub track: TrackId,
    /// Decode time of this track's first sample in the segment, in
    /// [`Self::timescale`] ticks.
    pub start: u64,
    /// This track's duration in the segment, in [`Self::timescale`] ticks.
    pub duration: u64,
    /// Ticks per second of [`Self::start`] and [`Self::duration`].
    pub timescale: u32,
    /// This track's bytes in the segment: its own fragment bytes where the
    /// container separates tracks, its coded sample bytes where it multiplexes
    /// them (an MPEG-2 TS segment).
    pub bytes: u64,
    /// The samples this track contributed to the segment.
    pub samples: u32,
}

/// What a manifest needs to know about one segment, without its samples.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SegmentSummary {
    /// The track whose timeline cut the segment (the anchor track of a
    /// multiplexed segment).
    pub track: TrackId,
    /// 0-based, ever-increasing segment number for this output.
    pub sequence: u64,
    /// Decode time of the segment's first sample, in `timescale` ticks.
    pub start: u64,
    /// Segment duration, in `timescale` ticks.
    pub duration: u64,
    /// Ticks per second of `start` and `duration`.
    pub timescale: u32,
    /// Size of the segment's bytes.
    pub bytes: u64,
    /// The segment starts with a sync sample.
    pub independent: bool,
    /// The segment follows a timeline discontinuity.
    pub discontinuous: bool,
}

impl SegmentSummary {
    /// The segment's duration, or `None` when [`Self::timescale`] is zero.
    #[must_use]
    pub fn duration(&self) -> Option<core::time::Duration> {
        let timescale = broadcast_core::timescale::Timescale::new(self.timescale)?;
        Some(broadcast_core::timescale::to_duration(
            self.duration,
            timescale,
            broadcast_core::timescale::Rounding::Nearest,
        ))
    }
}
/// A transform plus the one rule every muxer downstream of it already assumes:
/// the track set has settled before the first sample arrives.
///
/// A transform may announce a track later than the demuxer did — a transcode
/// holds its output until its encoder has reported the parameters that name
/// the new codec, which is after it has seen some samples — while a muxer
/// builds its initialisation segment, PMT or file header from the announced
/// track set at its first sample. [`MuxChain`] is the seam between those two
/// facts: it feeds every [`MuxInput`] through the transform and releases the
/// transform's output downstream only once every *expected* track (the tracks
/// the upstream announced) has been announced or removed by the transform.
///
/// It knows nothing about what the transform does. A pass-through transform
/// re-announces every track immediately, so the chain releases everything at
/// once; nothing is special-cased for a codec change.
///
/// The held window holds whole samples, so it is bounded by the
/// `hold_limit` the caller gives [`MuxChain::new`] (no library-chosen number;
/// `u64::MAX` states that the input is known to be small). It ends as soon as the last expected track settles; a transform
/// that never announces an expected track leaves the chain holding until
/// [`MuxChain::finish`].
#[non_exhaustive]
pub struct MuxChain<T> {
    transform: T,
    expected: Vec<TrackId>,
    announced: Vec<Option<TrackSpec>>,
    extra: Vec<TrackSpec>,
    settled: usize,
    open: bool,
    /// Track announcements held while the set settles; released first, so a
    /// muxer builds its header from the whole set.
    held_tracks: Vec<MuxInput>,
    held: VecDeque<MuxInput>,
    held_bytes: u64,
    limit: u64,
    ready: VecDeque<MuxInput>,
    finished: bool,
}

impl<T> MuxChain<T>
where
    T: for<'a> Stage<In<'a> = MuxInput, Out = MuxInput, Error = crate::Error>,
{
    /// Chain `transform`, expecting the upstream's `expected` tracks.
    ///
    /// `expected` is the demuxer's announcement order; [`MuxChain::specs`]
    /// reports the transform's announcements in that order, so an output
    /// derived from it is stable across a pass-through and a transform.
    ///
    /// `transform` is any stage over the mux vocabulary
    /// (`Stage<In = MuxInput, Out = MuxInput, Error = Error>`), taken by value.
    /// Before the track set settles the chain holds at most `hold_limit` bytes
    /// (every held item counts, a sample by its data, anything else by its
    /// size); past it [`MuxChain::feed`] fails with
    /// [`crate::Error::TransformHoldExceeded`].
    #[must_use]
    pub fn new(transform: T, expected: impl IntoIterator<Item = TrackId>, hold_limit: u64) -> Self {
        let mut expected: Vec<TrackId> = expected.into_iter().collect();
        expected.dedup();
        let announced = expected.iter().map(|_| None).collect();
        let open = expected.is_empty();
        Self {
            transform,
            expected,
            announced,
            extra: Vec::new(),
            settled: 0,
            open,
            held_tracks: Vec::new(),
            held: VecDeque::new(),
            held_bytes: 0,
            limit: hold_limit,
            ready: VecDeque::new(),
            finished: false,
        }
    }

    /// The announced track set, in the order the upstream announced it, with
    /// any track the transform added appended in announcement order.
    #[must_use]
    pub fn specs(&self) -> Vec<TrackSpec> {
        self.announced
            .iter()
            .flatten()
            .cloned()
            .chain(self.extra.iter().cloned())
            .collect()
    }

    /// Whether the track set has settled and output is released.
    #[must_use]
    pub fn is_open(&self) -> bool {
        self.open
    }

    /// The transform's current demand.
    #[must_use]
    pub fn demand(&self) -> Demand {
        self.transform.demand()
    }

    /// Feed `input` through the transform and release whatever the track-set
    /// rule allows.
    ///
    /// An input naming a track this chain was not told to expect is dropped
    /// before the transform sees it: the caller named the tracks it keeps, and
    /// a transform has no business transcoding (or a muxer emitting) one the
    /// caller filtered out. A [`MuxInput::Discontinuity`] for no named track
    /// and a [`MuxInput::Flush`] always pass.
    ///
    /// # Errors
    /// The transform's error, or [`crate::Error::TransformHoldExceeded`] past the
    /// caller's cap.
    pub fn feed(&mut self, input: MuxInput) -> Result<()> {
        if !self.keeps(&input) {
            return Ok(());
        }
        self.transform.feed(input, Instant::ZERO)?;
        self.drain()
    }

    /// Whether `input` names a track this chain expects, or names none at all.
    fn keeps(&self, input: &MuxInput) -> bool {
        match input {
            MuxInput::Track(spec) => self.expected.contains(&spec.track_id),
            MuxInput::Sample { track, .. } | MuxInput::TrackRemoved { track } => {
                self.expected.contains(track)
            }
            MuxInput::Discontinuity { track } => {
                track.is_none_or(|track| self.expected.contains(&track))
            }
            MuxInput::Flush => true,
        }
    }

    /// Take one released output.
    pub fn poll(&mut self) -> Option<MuxInput> {
        self.ready.pop_front()
    }

    /// Signal end of input: flush the transform, release what it produced, and
    /// release the held window (a transform that never announced an expected
    /// track must not leave the output stalled past end of stream).
    ///
    /// # Errors
    /// The transform's error from [`Stage::finish`].
    pub fn finish(&mut self) -> Result<()> {
        if self.finished {
            return Ok(());
        }
        self.finished = true;
        self.transform.finish()?;
        self.drain()?;
        self.release();
        Ok(())
    }

    /// The track-set rule's settlement bookkeeping for `input`.
    fn record(&mut self, input: &MuxInput) {
        match input {
            MuxInput::Track(spec) => match self.expected.iter().position(|id| *id == spec.track_id)
            {
                Some(index) => {
                    if self.announced[index].is_none() {
                        self.settled += 1;
                    }
                    self.announced[index] = Some(*spec.clone());
                }
                None => match self.extra.iter_mut().find(|s| s.track_id == spec.track_id) {
                    Some(existing) => *existing = *spec.clone(),
                    None => self.extra.push(*spec.clone()),
                },
            },
            MuxInput::TrackRemoved { track } => {
                if let Some(index) = self.expected.iter().position(|id| id == track)
                    && self.announced[index].is_some()
                {
                    self.announced[index] = None;
                    self.settled = self.settled.saturating_sub(1);
                }
                self.extra.retain(|spec| spec.track_id != *track);
            }
            _ => {}
        }
    }

    /// Whether every expected track has been announced.
    fn settled(&self) -> bool {
        self.settled >= self.expected.len()
    }

    /// Collect the transform's queued output and release what the track-set
    /// rule allows.
    fn drain(&mut self) -> Result<()> {
        while let Some(output) = self.transform.poll() {
            self.record(&output);
            if self.open {
                self.ready.push_back(output);
                continue;
            }
            let cost = match &output {
                MuxInput::Sample { sample, .. } => sample.data.len() as u64,
                _ => core::mem::size_of::<MuxInput>() as u64,
            };
            self.held_bytes = self.held_bytes.saturating_add(cost);
            if self.held_bytes > self.limit {
                return Err(crate::Error::TransformHoldExceeded { limit: self.limit });
            }
            match output {
                MuxInput::Track(_) => self.held_tracks.push(output),
                other => self.held.push_back(other),
            }
        }
        if !self.open && self.settled() {
            self.release();
        }
        Ok(())
    }

    /// Open the chain: release the held track announcements first (a muxer
    /// builds its init segment, PMT or file header from the whole set, and a
    /// transform may announce one track after another track's samples were
    /// ready), then the held inputs in arrival order.
    fn release(&mut self) {
        self.open = true;
        self.held_bytes = 0;
        self.ready.extend(self.held_tracks.drain(..));
        self.ready.extend(self.held.drain(..));
    }
}

#[cfg(test)]
mod summary_duration_tests {
    use super::*;
    use core::time::Duration;

    fn summary(duration: u64, timescale: u32) -> SegmentSummary {
        SegmentSummary {
            track: TrackId::new(1),
            sequence: 0,
            start: 0,
            duration,
            timescale,
            bytes: 0,
            independent: true,
            discontinuous: false,
        }
    }

    #[test]
    fn ninety_khz() {
        assert_eq!(
            summary(540_000, 90_000).duration(),
            Some(Duration::from_secs(6))
        );
    }

    #[test]
    fn forty_eight_khz() {
        assert_eq!(
            summary(96_000, 48_000).duration(),
            Some(Duration::from_secs(2))
        );
    }

    #[test]
    fn zero_timescale_is_none() {
        assert_eq!(summary(1000, 0).duration(), None);
    }

    #[test]
    fn large_tick_count_does_not_overflow() {
        let d = summary(u64::MAX, 90_000).duration().unwrap();
        assert!(d > Duration::from_secs(1_000_000_000));
    }
}

#[cfg(test)]
mod sample_length_tests {
    use super::*;
    use crate::ir::{DataCarriage, DataIdentity};
    use broadcast_core::timescale::Timescale;

    fn stage_data_spec(id: u32) -> TrackSpec {
        TrackSpec::new(
            TrackId::new(id),
            Timescale::try_new(90_000).expect("timescale"),
            CodecConfig::Data {
                identity: DataIdentity::Ts {
                    stream_type: 0x06,
                    descriptors: Vec::new(),
                    carriage: DataCarriage::Pes,
                },
            },
        )
    }

    fn stage_video_spec(id: u32) -> TrackSpec {
        let base = crate::units::avc_track_spec(90_000);
        TrackSpec::new(TrackId::new(id), base.timescale, base.config)
    }

    fn stage_timed(byte: u8, ts: i64, duration: Option<u32>) -> Sample {
        Sample::timed(
            alloc::vec![byte],
            ts,
            ts,
            duration.and_then(core::num::NonZeroU32::new),
        )
    }

    fn stage_untimed(byte: u8) -> Sample {
        Sample::new(alloc::vec![byte], None, None, None, false).expect("sample")
    }

    fn stage_durations(samples: &[Sample]) -> Vec<Option<u32>> {
        samples
            .iter()
            .map(|sample| sample.timing.and_then(|timing| timing.duration()))
            .collect()
    }

    fn stage_announce(stage: &mut SampleLengthStage, specs: &[TrackSpec]) {
        for spec in specs {
            stage
                .feed(MuxInput::Track(Box::new(spec.clone())), Instant::ZERO)
                .expect("track");
        }
        while stage.poll().is_some() {}
    }

    fn stage_samples(stage: &mut SampleLengthStage) -> Vec<(TrackId, Sample)> {
        let mut out = Vec::new();
        while let Some(input) = stage.poll() {
            if let MuxInput::Sample { track, sample } = input {
                out.push((track, sample));
            }
        }
        out
    }

    fn stage_feed(
        stage: &mut SampleLengthStage,
        track: TrackId,
        sample: Sample,
    ) -> Vec<(TrackId, Sample)> {
        stage
            .feed(MuxInput::Sample { track, sample }, Instant::ZERO)
            .expect("sample");
        stage_samples(stage)
    }

    #[test]
    fn three_data_samples_are_held_one_behind_and_flushed_at_end() {
        let track = TrackId::new(1);
        let mut stage = SampleLengthStage::new();
        stage_announce(&mut stage, &[stage_data_spec(1)]);
        assert!(stage_feed(&mut stage, track, stage_timed(1, 1_000, None)).is_empty());
        let second = stage_feed(&mut stage, track, stage_timed(2, 1_300, None));
        assert_eq!(stage_durations(&[second[0].1.clone()]), [Some(300)]);
        assert_eq!(&second[0].1.data[..], &[1]);
        let third = stage_feed(&mut stage, track, stage_timed(3, 1_600, None));
        assert_eq!(stage_durations(&[third[0].1.clone()]), [Some(300)]);
        assert_eq!(&third[0].1.data[..], &[2]);
        stage.finish().expect("finish");
        let end = stage_samples(&mut stage);
        assert_eq!(end.len(), 1);
        assert_eq!(end[0].0, track);
        assert_eq!(stage_durations(&[end[0].1.clone()]), [Some(300)]);
        assert_eq!(&end[0].1.data[..], &[3]);
    }

    #[test]
    fn a_video_sample_passes_at_once_untouched() {
        let data = TrackId::new(1);
        let video = TrackId::new(2);
        let mut stage = SampleLengthStage::new();
        stage_announce(&mut stage, &[stage_data_spec(1), stage_video_spec(2)]);
        assert!(stage_feed(&mut stage, data, stage_timed(1, 1_000, None)).is_empty());
        let ready = stage_feed(&mut stage, video, stage_timed(9, 2_000, None));
        assert_eq!(ready.len(), 1);
        assert_eq!(&ready[0].1.data[..], &[9]);
        assert_eq!(stage_durations(&[ready[0].1.clone()]), [None]);
        let released = stage_feed(&mut stage, data, stage_timed(2, 1_300, None));
        assert_eq!(stage_durations(&[released[0].1.clone()]), [Some(300)]);
        assert_eq!(&released[0].1.data[..], &[1]);
    }

    #[test]
    fn an_untimed_sample_passes_and_flushes_with_the_previous_gap() {
        let track = TrackId::new(1);
        let mut stage = SampleLengthStage::new();
        stage_announce(&mut stage, &[stage_data_spec(1)]);
        stage_feed(&mut stage, track, stage_timed(1, 1_000, None));
        stage_feed(&mut stage, track, stage_timed(2, 1_500, None));
        let ready = stage_feed(&mut stage, track, stage_untimed(3));
        assert_eq!(ready.len(), 2);
        assert_eq!(&ready[0].1.data[..], &[2]);
        assert_eq!(
            stage_durations(&[ready[0].1.clone(), ready[1].1.clone()]),
            [Some(500), None]
        );
        assert_eq!(&ready[1].1.data[..], &[3]);
    }

    #[test]
    fn a_stated_length_passes_untouched_after_the_held_sample() {
        let track = TrackId::new(1);
        let mut stage = SampleLengthStage::new();
        stage_announce(&mut stage, &[stage_data_spec(1)]);
        stage_feed(&mut stage, track, stage_timed(1, 1_000, None));
        let ready = stage_feed(&mut stage, track, stage_timed(2, 1_400, Some(77)));
        assert_eq!(
            stage_durations(&[ready[0].1.clone(), ready[1].1.clone()]),
            [Some(400), Some(77)]
        );
        assert_eq!(&ready[1].1.data[..], &[2]);
        stage_feed(&mut stage, track, stage_timed(3, 1_600, None));
        stage.finish().expect("finish");
        let end = stage_samples(&mut stage);
        assert_eq!(stage_durations(&[end[0].1.clone()]), [Some(200)]);
    }

    #[test]
    fn a_discontinuity_hands_on_the_held_sample() {
        let track = TrackId::new(1);
        let mut stage = SampleLengthStage::new();
        stage_announce(&mut stage, &[stage_data_spec(1)]);
        stage_feed(&mut stage, track, stage_timed(1, 1_000, None));
        stage_feed(&mut stage, track, stage_timed(2, 1_400, None));
        stage
            .feed(
                MuxInput::Discontinuity { track: Some(track) },
                Instant::ZERO,
            )
            .expect("discontinuity");
        let mut flushed = Vec::new();
        let mut saw_break = false;
        while let Some(input) = stage.poll() {
            match input {
                MuxInput::Sample { track, sample } => flushed.push((track, sample)),
                MuxInput::Discontinuity { track: named } => {
                    assert_eq!(named, Some(track));
                    saw_break = true;
                }
                other => panic!("unexpected {other:?}"),
            }
        }
        assert!(saw_break);
        assert_eq!(flushed.len(), 1);
        assert_eq!(stage_durations(&[flushed[0].1.clone()]), [Some(400)]);
        assert_eq!(&flushed[0].1.data[..], &[2]);
        stage.finish().expect("finish");
        assert!(stage_samples(&mut stage).is_empty());
    }

    #[test]
    fn two_data_samples_with_the_same_timestamp_state_no_duration() {
        let track = TrackId::new(1);
        let mut stage = SampleLengthStage::new();
        stage_announce(&mut stage, &[stage_data_spec(1)]);
        assert!(stage_feed(&mut stage, track, stage_timed(1, 1_000, None)).is_empty());
        let second = stage_feed(&mut stage, track, stage_timed(2, 1_000, None));
        assert_eq!(stage_durations(&[second[0].1.clone()]), [None]);
        assert_eq!(&second[0].1.data[..], &[1]);
        stage.finish().expect("finish");
        let end = stage_samples(&mut stage);
        assert_eq!(stage_durations(&[end[0].1.clone()]), [None]);
        assert_eq!(&end[0].1.data[..], &[2]);
    }

    #[test]
    fn flush_and_track_removal_hand_on_held_samples() {
        let track = TrackId::new(1);
        let mut stage = SampleLengthStage::new();
        stage_announce(&mut stage, &[stage_data_spec(1)]);
        stage_feed(&mut stage, track, stage_timed(1, 1_000, None));
        stage_feed(&mut stage, track, stage_timed(2, 1_400, None));
        stage.feed(MuxInput::Flush, Instant::ZERO).expect("flush");
        let mut saw_flush = false;
        let mut flushed = Vec::new();
        while let Some(input) = stage.poll() {
            match input {
                MuxInput::Sample { track, sample } => flushed.push((track, sample)),
                MuxInput::Flush => saw_flush = true,
                other => panic!("unexpected {other:?}"),
            }
        }
        assert!(saw_flush);
        assert_eq!(stage_durations(&[flushed[0].1.clone()]), [Some(400)]);
        stage_feed(&mut stage, track, stage_timed(3, 2_000, None));
        stage_feed(&mut stage, track, stage_timed(4, 2_300, None));
        stage
            .feed(MuxInput::TrackRemoved { track }, Instant::ZERO)
            .expect("remove");
        let mut saw_removed = false;
        let mut removed = Vec::new();
        while let Some(input) = stage.poll() {
            match input {
                MuxInput::Sample { track, sample } => removed.push((track, sample)),
                MuxInput::TrackRemoved { track: named } => {
                    assert_eq!(named, track);
                    saw_removed = true;
                }
                other => panic!("unexpected {other:?}"),
            }
        }
        assert!(saw_removed);
        assert_eq!(stage_durations(&[removed[0].1.clone()]), [Some(300)]);
    }
}
