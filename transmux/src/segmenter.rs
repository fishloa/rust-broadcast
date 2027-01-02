//! Stateful CMAF segmenter — a streaming wrapper over [`build_init_segment`] and
//! [`build_media_segment`].
//!
//! [`build_media_segment`] is a *batch* box
//! builder: hand it the samples for one segment and it emits the `styp`/`moof`/
//! `mdat`. It has no notion of *when* a segment should end. A live remuxer needs
//! that decision: accumulate coded access units, cut a segment on a keyframe once
//! it has reached a target duration, and expose finished segments to the caller.
//!
//! [`Segmenter`] adds exactly that state machine, as a [`Stage`] over
//! [`MuxInput`]:
//!
//! - [`Segmenter::init_segment`] — the `ftyp`+`moov` init, available immediately.
//! - [`MuxInput::Sample`] — feed one [`Sample`] for a track, in decode order.
//! - [`Stage::poll`] — drain each finished segment as a [`MuxOutput::Segment`],
//!   whose [`SegmentSummary`] carries the
//!   discontinuity flag for HLS playlist assembly.
//! - [`MuxInput::Flush`] — finalize the trailing partial segment at end-of-stream.
//! - [`MuxInput::Discontinuity`] — mark the *next* cut as discontinuous
//!   (RFC 8216 §4.3.2.3).
//!
//! Segments are cut on the **anchor track** (the first video track, else the
//! first [`is_anchor_capable`] track): when a sync sample arrives *and* the
//! anchor's buffered duration has reached the target, the buffered samples
//! across all tracks are emitted as one media segment and the incoming keyframe
//! starts the next one. So every video segment begins on a random-access point,
//! as CMAF requires, and no sample is dropped or reordered — the concatenation
//! of all segments carries the full input stream with contiguous per-track
//! decode times.
//!
//! # Anchor progress and the un-cut bound
//!
//! "The anchor's buffered duration" is accumulated by [`MediaClock`]: each
//! anchor sample's own `duration` when that is a real, non-zero span, and
//! otherwise the **`dts` delta** from the previous anchor sample. `dts` is
//! absolute (media plane step 2c), so elapsed media time is derivable without
//! `duration` at all — and it must be, because a `duration` of `Some(0)` is
//! routine on live input and would otherwise freeze the accumulator so that no
//! segment is ever cut and the pending buffer grows without bound.
//!
//! A stream that never produces a second sync sample (single-IDR / infinite
//! GOP — legal, and common for screen capture) can still never be cut, because
//! cutting mid-GOP would break CMAF's random-access guarantee. That case is
//! bounded rather than silently mis-cut: past
//! the caller's [`PendingLimits`] of un-cut samples or bytes,
//! [`Stage::demand`] reports `saturated` and [`Stage::feed`] returns a named
//! error. These same three primitives are shared verbatim by the other three
//! segmenters.
//!
//! # Discontinuity detection
//!
//! A media-timeline discontinuity (RFC 8216 §4.3.2.3) is signalled explicitly:
//! send [`MuxInput::Discontinuity`] before the next sample that triggers a
//! segment cut. The *next* segment that is cut will be marked discontinuous.
//! (A `Segmenter` cannot change its tracks' codec configuration after
//! construction, so there is no init-change to detect; a caller that starts a
//! new `Segmenter` for a new configuration sets the discontinuity itself.)
//!
//! The mechanism sets the `discontinuous` field of the
//! [`SegmentSummary`] on the emitted
//! [`MuxOutput::Segment`], which callers can forward directly to
//! [`broadcast_hls::MediaSegment::discontinuous`].

use alloc::boxed::Box;
use alloc::collections::VecDeque;
use alloc::vec::Vec;
use broadcast_core::ids::TrackId;
#[cfg(feature = "hls")]
use core::num::NonZeroU32;
use core::num::NonZeroUsize;

use broadcast_core::stage::{Demand, Instant, Stage};

use crate::error::{Error, Result};
use crate::mux_stage::{MuxInput, MuxOutput, SegmentOut, SegmentSummary};
use crate::one_behind::OneBehind;
use crate::pipeline::{
    CodecConfig, DataCarriage, DataIdentity, FragmentTrackData, Sample, TrackSpec,
    build_init_segment, build_media_segment,
};

// ── Shared segmentation primitives (all four segmenters) ────────────────────
//
// [`Segmenter`] (CMAF), [`LlSegmenter`](crate::ll_dash::LlSegmenter)
// (chunked CMAF / LL-DASH), [`LlHlsSegmenter`](crate::ll_hls::LlHlsSegmenter)
// (LL-HLS parts) and [`StreamingTsHlsSegmenter`](crate::ts_hls::StreamingTsHlsSegmenter)
// (classic TS-HLS) all cut on the same rule — "the anchor track's next sync
// sample once the anchor has buffered the target duration" — so anchor
// selection, anchor-clock accounting, and the un-cut buffer bound live here
// once and are shared, rather than re-derived (and drifting) per module.

/// True when `config`'s samples can advance an anchor clock, so the track is
/// eligible to be the segmentation anchor (the keyframe-cut boundary track).
///
/// False only for a section-carried [`CodecConfig::Data`] track
/// ([`DataCarriage::Sections`]): ISO/IEC 13818-1 §2.4.4 PSI/private sections
/// carry no PES timestamp at all, so `TsDemux`/`StreamingTsDemux` never
/// fabricate a `dts` *or* a `duration` for them (media plane step 2c) — every
/// sample is `dts: None, duration: None`, so neither term of
/// [`MediaClock::tick`] can ever advance and the segmenter would buffer
/// forever without cutting. A PES-carried `CodecConfig::Data` track
/// ([`DataCarriage::Pes`], e.g. private PES data) *does* get a real
/// lookahead-derived duration and an absolute dts exactly like audio/video,
/// so it stays anchor-eligible.
///
/// Deliberately narrower than [`CodecConfig::is_muxable_in_bmff`], which
/// excludes every `Data` track (`Pes` or `Sections`) plus `Subtitle`: unlike
/// ISOBMFF, this crate's TS mux path ([`crate::ts_mux`]) *can* and does carry
/// section tracks verbatim (raw on their own PID rather than PES), so a
/// section-carried track must stay in the segmenter's track set to be muxed
/// — it is just never chosen as the anchor.
pub fn is_anchor_capable(config: &CodecConfig) -> bool {
    !matches!(
        config,
        CodecConfig::Data {
            identity: DataIdentity::Ts {
                carriage: DataCarriage::Sections,
                ..
            },
        }
    )
}

/// The one media type a segment states its durations from, in order of
/// preference.
///
/// RFC 8216bis, Media Segment formats, general rules
/// (`private/specs-verified/hls/ietf/rfc8216bis-media-segment-formats.md`
/// section 1): the duration of a segment is the total presentation duration of
/// the samples of a single media type; when the segment carries several, the
/// values of one type are used, "preferring video media over audio over
/// subtitles". Apple's HLS Authoring Specification item 8.1
/// (`private/specs-verified/hls/apple/hls-authoring-spec.md`) bounds the
/// accuracy: the sum of the `EXTINF` values over any run of consecutive
/// segments stays within one video frame duration of the content's true duration. A track of
/// another type that leads or trails the preferred one is therefore not part
/// of the stated duration; the player places it by its own timestamps.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
#[non_exhaustive]
pub enum MediaPreference {
    /// A video track.
    Video,
    /// An audio track.
    Audio,
    /// Any other track.
    Other,
}

impl MediaPreference {
    /// The label of the media type.
    #[must_use]
    pub fn name(&self) -> &'static str {
        match self {
            Self::Video => "video",
            Self::Audio => "audio",
            Self::Other => "other",
        }
    }

    /// The preference of a track carrying `config`.
    #[must_use]
    pub fn of(config: &CodecConfig) -> Self {
        if config.is_video() {
            Self::Video
        } else if config.is_audio() {
            Self::Audio
        } else {
            Self::Other
        }
    }
}

broadcast_core::impl_spec_display!(MediaPreference);

/// Which of a segment's tracks states its duration: the anchor when it holds
/// any presentation time in the segment, else the track of the most preferred
/// media type that does (the first of its type), so a segment whose anchor
/// has no samples is still measured, never stated as zero. `spans` holds, per
/// track in the segmenter's order, its preference and its span in the segment
/// in any one unit; `None` when no track has any time. A reader that does not
/// know the segmenter's anchor passes `None`: the anchor is the first track of
/// the most preferred type, which is the rule applied here to every track.
#[must_use]
pub fn stating_track(anchor: Option<usize>, spans: &[(MediaPreference, u64)]) -> Option<usize> {
    if let Some(anchor) =
        anchor.filter(|&anchor| spans.get(anchor).is_some_and(|&(_, span)| span > 0))
    {
        return Some(anchor);
    }
    spans
        .iter()
        .enumerate()
        .filter(|(_, (_, span))| *span > 0)
        .min_by_key(|(index, (preference, _))| (*preference, *index))
        .map(|(index, _)| index)
}

/// Choose the anchor track index used for segment-cut boundaries: the first
/// track of the most preferred media type (video, else
/// audio, else any other) that is [`is_anchor_capable`] (any
/// `CodecConfig::is_video` codec counts as video — issue #628; that predicate
/// is crate-internal).
///
/// Never silently falls back to track 0 when no track qualifies: that would
/// pick a track whose clock can never advance (e.g. a section-only,
/// video-less input carrying only a SCTE-35 splice-info track), and the
/// segmenter would then buffer forever without ever cutting a segment. That
/// case is a construction error instead.
///
/// # Errors
/// [`Error::NoTracks`] if `configs` is empty, or [`Error::InvalidInput`] if no track is
/// anchor-capable (every track is a section-carried [`CodecConfig::Data`]
/// track).
pub fn choose_anchor<'a, I>(configs: I) -> Result<usize>
where
    I: Iterator<Item = &'a CodecConfig>,
{
    configs
        .enumerate()
        .filter(|(_, config)| is_anchor_capable(config))
        .min_by_key(|&(index, config)| (MediaPreference::of(config), index))
        .map(|(index, _)| index)
        .ok_or(Error::invalid_config(
            "tracks",
            "segmentation needs an anchor-capable track",
        ))
}

/// Per-track elapsed-media accounting: turns a stream of [`Sample`]s into
/// per-sample tick increments in that track's media timescale.
///
/// The increment for a sample is its own `duration` when that is a real,
/// non-zero span; **otherwise the `dts` delta from the previous sample of the
/// same track**. Media plane step 2c made `Sample::dts` an *absolute* tick
/// value, so elapsed media time is derivable without `duration` at all — and
/// it has to be, because `duration` is legitimately `Some(0)` on real inputs:
/// [`StreamingFlvDemux`](crate::flv_stream::StreamingFlvDemux) derives it as
/// the forward delta between consecutive FLV tag timestamps, so the first
/// sample of an RTMP publish, and any two tags sharing a timestamp, yield `0`.
/// Before this fallback existed a `Some(0)`/`None` duration froze every
/// segmenter's anchor accumulator: no segment was ever cut and the pending
/// buffer grew without bound.
///
/// `duration` stays the *primary* term so a stream that carries real
/// durations segments byte-identically to before this fallback existed; the
/// dts delta only fills the gap `duration` leaves. When neither is available
/// the increment is `0` — a track in that state is not
/// [`is_anchor_capable`], and the anchor role is refused at construction.
///
/// The clock also holds the track's **position**: the ticks elapsed since it
/// began, the sum of every increment [`tick`](Self::tick) returned plus every
/// [`advance`](Self::advance). A span (a segment, a part) is the difference of
/// two positions, read where it is needed. When a stated `duration` and the
/// next `dts` disagree, the position follows the rule above: the `duration`
/// wins whenever it is non-zero, so a `dts` jump past or behind it moves
/// nothing; only a missing or zero `duration` lets the `dts` delta count, and
/// a `dts` going back counts as `0`. The position never moves backwards.
#[derive(Debug, Default, Clone, Copy)]
pub struct MediaClock {
    /// Ticks elapsed since the clock began; saturates at `u64::MAX`.
    position: u64,
    /// `dts` of the most recent sample that carried one — deliberately *not*
    /// reset at a segment/part boundary, so the first sample of a new window
    /// can still take its delta from the last sample of the previous one.
    last_dts: Option<i64>,
}

impl MediaClock {
    /// A clock that has not yet seen a sample.
    pub const fn new() -> Self {
        Self {
            position: 0,
            last_dts: None,
        }
    }

    /// A clock resumed at `last_dts` — the `dts` of the last sample some
    /// *other* pass over the same track already consumed. Lets a read-only
    /// scan (e.g. deciding a segment split point without draining) take its
    /// first dts delta from the correct baseline instead of losing it.
    pub const fn resumed_at(last_dts: Option<i64>) -> Self {
        Self {
            position: 0,
            last_dts,
        }
    }

    /// Ticks elapsed since the clock began (a resumed clock begins at `0`).
    pub const fn position(&self) -> u64 {
        self.position
    }

    /// Move the position on by `ticks` without a sample: a gap in the track,
    /// or a last sample whose span is lengthened. The `dts` baseline moves by
    /// the same ticks (when there is one), so the next sample's delta is
    /// measured from where the clock now stands and the span is not counted
    /// twice.
    pub fn advance(&mut self, ticks: u64) {
        self.position = self.position.saturating_add(ticks);
        let shift = i64::try_from(ticks).unwrap_or(i64::MAX);
        self.last_dts = self.last_dts.map(|dts| dts.saturating_add(shift));
    }

    /// Forget the `dts` baseline: the next sample opens a new timeline and is
    /// not measured against the one before it. The position goes on.
    pub(crate) fn restart(&mut self) {
        self.last_dts = None;
    }

    /// The `dts` baseline the next [`tick`](Self::tick) would measure from.
    pub const fn last_dts(&self) -> Option<i64> {
        self.last_dts
    }

    /// The elapsed-tick increment `sample` contributes, and record its `dts`
    /// as the baseline for the next call. See the type docs for the
    /// duration-then-dts-delta rule.
    pub fn tick(&mut self, sample: &Sample) -> u64 {
        let increment = match sample.timing.and_then(|t| t.duration()) {
            Some(duration) if duration > 0 => u64::from(duration),
            _ => match (self.last_dts, sample.timing.and_then(|t| t.dts())) {
                (Some(previous), Some(now)) => now.saturating_sub(previous).max(0) as u64,
                _ => 0,
            },
        };
        if sample.timing.and_then(|t| t.dts()).is_some() {
            self.last_dts = sample.timing.and_then(|t| t.dts());
        }
        self.position = self.position.saturating_add(increment);
        increment
    }
}

/// The caller's bound on what one track may hold **un-cut** inside a
/// segmenter while it waits for the sync sample that opens the next segment.
///
/// A stream with one keyframe at the start and none after is legal, and
/// routine for screen capture and low-motion surveillance; it never satisfies
/// the "next sync sample" half of the cut rule, so without a bound every
/// segmenter buffers until memory is exhausted while
/// [`Stage::demand`] still answers "not saturated", inviting a well-behaved
/// driver to keep feeding.
///
/// Cutting mid-GOP is *not* the answer: a CMAF segment (and a classic-HLS
/// `.ts` segment) must begin on a random-access point. Instead the bound is
/// on data: once a track holds `max_samples` samples, or `max_bytes` bytes of
/// coded data, `demand()` reports `saturated` (a cooperative driver stops
/// feeding) and `push`/`feed` returns a named error rather than growing
/// further. Both halves are needed: samples bound the "how many access units
/// without a random-access point" pathology, bytes bound the memory it costs
/// at any bitrate. A track whose buffer is empty always accepts one sample,
/// however large, so a single oversize access unit cannot wedge the stream.
///
/// There is no `Default`: the numbers belong to the application. The bound is
/// deliberately not a wall-clock timeout, because these types are sans-IO.
///
/// A segmenter that has hit the bound is not wedged: `flush`/`finish` cuts
/// the whole pending buffer (a trailing partial segment is allowed not to
/// start on a keyframe) and the segmenter accepts input again.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct PendingLimits {
    /// Most samples one track may hold un-cut.
    pub max_samples: NonZeroUsize,
    /// Most coded bytes one track may hold un-cut.
    pub max_bytes: NonZeroUsize,
}

#[cfg(test)]
pub(crate) fn test_pending_limits() -> PendingLimits {
    PendingLimits {
        max_samples: NonZeroUsize::MIN.saturating_add(7199),
        max_bytes: NonZeroUsize::MIN.saturating_add((1 << 30) - 1),
    }
}

/// One track's un-cut samples, with the track's one [`MediaClock`].
///
/// The clock walks every sample as it is pushed, and the buffer remembers the
/// position after each one. A span is the difference of two positions:
/// [`start`](Self::start) is the position of the front sample, `end_of(n)`
/// the position after the first `n`, and [`end`](Self::end) the position
/// after the last. Draining moves `start` on, so what was flushed is never
/// walked again. The byte count is kept in step as well, so the byte bound
/// costs nothing per push.
#[derive(Debug, Default)]
pub(crate) struct PendingBuf {
    samples: Vec<Sample>,
    ends: Vec<u64>,
    bytes: usize,
    start: u64,
    clock: MediaClock,
    end_dts: Option<i64>,
}

#[cfg_attr(
    not(any(test, feature = "hls")),
    expect(dead_code, reason = "the HLS segmenters are the first on it")
)]
impl PendingBuf {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    /// Begin the timeline at `base` ticks; only before the first sample.
    pub(crate) fn start_at(&mut self, base: u64) {
        self.clock = MediaClock::new();
        self.clock.advance(base);
        self.start = base;
    }

    pub(crate) fn len_bytes(&self) -> usize {
        self.bytes
    }

    /// Position of the front sample: the ticks everything before it spans.
    pub(crate) fn start(&self) -> u64 {
        self.start
    }

    /// Position after the last sample pushed.
    pub(crate) fn end(&self) -> u64 {
        self.clock.position()
    }

    /// Position after the first `n` samples (`start` for `0`).
    pub(crate) fn end_of(&self, n: usize) -> u64 {
        n.checked_sub(1).map_or(self.start, |last| self.ends[last])
    }

    /// Ticks the first `n` samples span.
    pub(crate) fn span(&self, n: usize) -> u64 {
        self.end_of(n).saturating_sub(self.start)
    }

    /// Where the track's media ends on the samples' own `dts` line: the `dts`
    /// of the last sample with one, plus its duration and the gaps left
    /// after it. `None` before a sample with a `dts`. It outlives `drain`
    /// and `clear`, and it can run ahead of [`end`](Self::end): a picture
    /// lost without a stated gap leaves the position behind the `dts`.
    pub(crate) fn end_dts(&self) -> Option<i64> {
        self.end_dts
    }

    /// The next sample opens a new timeline: it is not measured against the
    /// `dts` before it, and the position goes on from where it is.
    pub(crate) fn restart(&mut self) {
        self.clock.restart();
    }

    /// The front sample opens a new timeline: the samples held are measured
    /// again from [`start`](Self::start), the first one against no `dts`
    /// before it. With none held it is [`restart`](Self::restart).
    #[cfg(feature = "hls")]
    pub(crate) fn restart_at_front(&mut self) {
        let held = core::mem::take(&mut self.samples);
        self.ends.clear();
        self.bytes = 0;
        self.clock = MediaClock::new();
        self.clock.advance(self.start);
        held.into_iter().for_each(|sample| self.push(sample));
    }

    /// The ticks `sample` would add to the position if it were pushed now.
    #[cfg(feature = "hls")]
    pub(crate) fn would_add(&self, sample: &Sample) -> u64 {
        let mut clock = self.clock;
        clock.tick(sample)
    }

    pub(crate) fn push(&mut self, sample: Sample) {
        let timing = sample.timing;
        let lasts = i64::from(timing.and_then(|t| t.duration()).unwrap_or(0));
        self.end_dts = match timing.and_then(|t| t.dts()) {
            Some(dts) => Some(dts.saturating_add(lasts)),
            None => self.end_dts.map(|end| end.saturating_add(lasts)),
        };
        self.clock.tick(&sample);
        self.ends.push(self.clock.position());
        self.bytes = self.bytes.saturating_add(sample.data.len());
        self.samples.push(sample);
    }

    /// Lengthen the sample at `index` by `ticks`, and everything after it
    /// with it (the end of the media on the `dts` line moves only when it was
    /// the last); `false`, and nothing done, when there is none or its
    /// duration could not state it. No position moves when the sample after
    /// it was measured by its `dts`: that distance holds the time already.
    #[cfg(feature = "hls")]
    pub(crate) fn lengthen(&mut self, index: usize, ticks: u64) -> bool {
        let Some(timing) = self.samples.get_mut(index).and_then(|s| s.timing.as_mut()) else {
            return false;
        };
        let lasts = u64::from(timing.duration().unwrap_or(0)).saturating_add(ticks);
        let Some(lasts) = u32::try_from(lasts).ok().and_then(NonZeroU32::new) else {
            return false;
        };
        *timing = timing.with_duration(lasts);
        let measured_by_dts = |next: &Sample| {
            let timing = next.timing;
            timing.and_then(|t| t.dts()).is_some()
                && timing
                    .and_then(|t| t.duration())
                    .is_none_or(|lasts| lasts == 0)
        };
        if self.samples.get(index + 1).is_some_and(measured_by_dts) {
            return true;
        }
        self.ends[index..]
            .iter_mut()
            .for_each(|end| *end = end.saturating_add(ticks));
        self.clock.advance(ticks);
        if index + 1 == self.samples.len() {
            self.shift_end_dts(ticks);
        }
        true
    }

    /// [`lengthen`](Self::lengthen) the last sample; `false` when there is none.
    #[cfg(feature = "hls")]
    pub(crate) fn lengthen_last(&mut self, ticks: u64) -> bool {
        self.samples
            .len()
            .checked_sub(1)
            .is_some_and(|last| self.lengthen(last, ticks))
    }

    /// Move the whole timeline on by `gap` ticks, for a gap no sample can
    /// state.
    #[cfg(feature = "hls")]
    pub(crate) fn skip(&mut self, gap: u64) {
        self.start = self.start.saturating_add(gap);
        self.ends
            .iter_mut()
            .for_each(|end| *end = end.saturating_add(gap));
        self.clock.advance(gap);
        self.shift_end_dts(gap);
    }

    fn shift_end_dts(&mut self, ticks: u64) {
        let shift = i64::try_from(ticks).unwrap_or(i64::MAX);
        self.end_dts = self.end_dts.map(|end| end.saturating_add(shift));
    }

    /// Take the samples in `range` out; the others keep their positions.
    pub(crate) fn drain(&mut self, range: core::ops::Range<usize>) {
        let end = self.end_of(range.end);
        let dropped: usize = self.samples[range.clone()]
            .iter()
            .map(|s| s.data.len())
            .sum();
        self.bytes = self.bytes.saturating_sub(dropped);
        self.samples.drain(range.clone());
        self.ends.drain(range.clone());
        match range.start.checked_sub(1) {
            Some(before) => self.ends[before] = end,
            None => self.start = end,
        }
    }

    pub(crate) fn clear(&mut self) {
        self.start = self.clock.position();
        self.bytes = 0;
        self.ends.clear();
        self.samples.clear();
    }

    pub(crate) fn would_overflow(&self, limits: &PendingLimits, incoming: &Sample) -> bool {
        !self.samples.is_empty()
            && (self.samples.len() >= limits.max_samples.get()
                || self.bytes.saturating_add(incoming.data.len()) > limits.max_bytes.get())
    }

    pub(crate) fn saturated(&self, limits: &PendingLimits) -> bool {
        self.samples.len() >= limits.max_samples.get() || self.bytes >= limits.max_bytes.get()
    }
}

impl core::ops::Deref for PendingBuf {
    type Target = [Sample];

    fn deref(&self) -> &[Sample] {
        &self.samples
    }
}

/// The error every segmenter returns when a `push`/`feed` would grow a
/// track's un-cut buffer past the caller's [`PendingLimits`] — i.e. the
/// anchor track produced that much with no sync sample to cut on.
pub(crate) fn no_sync_sample_error(
    limits: &PendingLimits,
    held_bytes: usize,
    incoming_bytes: usize,
) -> Error {
    Error::LimitExceeded(broadcast_core::error::LimitExceeded::new(
        "pending segment bytes",
        limits.max_bytes.get() as u64,
        held_bytes.saturating_add(incoming_bytes) as u64,
    ))
}

/// Per-track accumulation state for the segment currently being built.
struct TrackState {
    /// A sample has been pushed: the decode clock is running.
    started: bool,
    spec: TrackSpec,
    /// Samples buffered for the current (not-yet-cut) segment, in decode
    /// order. Its `start` is the `base_media_decode_time` (`tfdt`) of the next
    /// segment for this track.
    pending: PendingBuf,
}

impl TrackState {
    fn pending_ticks(&self) -> u64 {
        self.pending.span(self.pending.len())
    }
}

/// A stateful CMAF segmenter. Build it from the same [`TrackSpec`]s used for the
/// init segment, feed coded samples in decode order, and poll finished media
/// segments; a [`MuxInput::Flush`] closes the final partial segment.
///
/// ```
/// use transmux::{CodecConfig, Sample, Segmenter, TrackSpec};
/// # use isobmff::{AVCConfigurationBox, AVCDecoderConfigurationRecord, AvcPps, AvcSps};
/// # fn spec() -> TrackSpec {
/// #     let record = AVCDecoderConfigurationRecord {
/// #         configuration_version: 1,
/// #         profile_indication: 66,
/// #         profile_compatibility: 0,
/// #         level_indication: 30,
/// #         length_size_minus_one: 3,
/// #         sps: vec![AvcSps::new(vec![0x67, 0x42, 0xc0, 0x1e, 0xd9, 0x00, 0x80, 0x1e, 0x24])],
/// #         pps: vec![AvcPps::new(vec![0x68, 0xce, 0x3c, 0x80])],
/// #         chroma_format: None,
/// #         bit_depth_luma_minus8: None,
/// #         bit_depth_chroma_minus8: None,
/// #         sps_ext: vec![],
/// #     };
/// #     TrackSpec::new(broadcast_core::ids::TrackId::new(1), broadcast_core::timescale::Timescale::try_new(90_000).expect("non-zero timescale"), CodecConfig::Avc {
/// #         config: AVCConfigurationBox::new(record),
/// #         width: 16,
/// #         height: 16,
/// #     })
/// # }
/// # fn au(sync: bool) -> Sample {
/// #     use std::sync::atomic::{AtomicI64, Ordering};
/// #     static NEXT_DTS: AtomicI64 = AtomicI64::new(0);
/// #     let dts = NEXT_DTS.fetch_add(1000, Ordering::Relaxed);
/// #     Sample::new(vec![0u8; 4], Some(dts), Some(dts), Some(1000), sync)
/// #         .expect("valid timing")
/// # }
/// # let pending = transmux::segmenter::PendingLimits::for_profile(broadcast_core::Profile::Server)
/// #     .with_max_samples(core::num::NonZeroUsize::MIN.saturating_add(7199))
/// #     .with_max_bytes(core::num::NonZeroUsize::MIN.saturating_add((1 << 30) - 1));
/// let mut seg = Segmenter::new(vec![spec()], broadcast_core::timescale::Timescale::try_new(1000).expect("non-zero timescale"), core::time::Duration::from_secs(2), pending).unwrap();
/// let init = seg.init_segment().unwrap();      // ftyp + moov
/// assert_eq!(&init[4..8], b"ftyp");
/// # use broadcast_core::stage::{Stage, Instant};
/// # use transmux::mux_stage::MuxInput;
/// let sample = |sync| MuxInput::Sample { track: broadcast_core::ids::TrackId::new(1), sample: au(sync) };
/// seg.feed(sample(true), Instant::ZERO).unwrap();      // keyframe
/// seg.feed(sample(false), Instant::ZERO).unwrap();
/// assert!(seg.poll().is_none());               // still buffering: no cut yet
/// seg.feed(MuxInput::Flush, Instant::ZERO).unwrap();   // trailing segment
/// assert!(seg.poll().is_some());
/// ```
pub struct Segmenter {
    tracks: Vec<TrackState>,
    movie_timescale: broadcast_core::timescale::Timescale,
    /// Index into `tracks` of the segmentation anchor (keyframe cut boundary).
    anchor: usize,
    /// Target segment duration in the *anchor track's* media timescale.
    target_ticks: u64,
    /// `sequence_number` of the next media segment (`moof` `mfhd`), 1-based.
    next_seq: u32,
    /// Media segments finished but not yet polled by the caller, in playlist
    /// order.
    ready: VecDeque<SegmentOut>,
    /// Explicit discontinuity: when `true` the *next* cut is marked discontinuous.
    /// Reset to `false` after each cut.
    pending_discontinuity: bool,
    pending_limits: PendingLimits,
    one_behind: OneBehind,
}

impl Segmenter {
    pub(crate) fn without_one_behind(mut self) -> Self {
        self.one_behind = OneBehind::disabled();
        self
    }

    /// Create a segmenter for `tracks`, cutting segments roughly every
    /// `target_duration` on the anchor track's keyframes.
    ///
    /// The anchor is the first video track, falling back to the first
    /// [`is_anchor_capable`] track (audio-only input).
    /// `movie_timescale` matches [`build_init_segment`].
    ///
    /// # Errors
    /// [`Error::NoTracks`] if `tracks` is empty, [`Error::DuplicateTrack`] if it has duplicate `track_id`s,
    /// `target_duration` is zero, or no track is anchor-capable (every track is
    /// section-carried, so no cut boundary could ever advance — see
    /// [`choose_anchor`]).
    pub fn new(
        tracks: Vec<TrackSpec>,
        movie_timescale: impl Into<broadcast_core::timescale::Timescale>,
        target_duration: core::time::Duration,
        pending_limits: PendingLimits,
    ) -> Result<Self> {
        let movie_timescale: broadcast_core::timescale::Timescale = movie_timescale.into();
        if tracks.is_empty() {
            return Err(Error::NoTracks);
        }
        if target_duration.is_zero() {
            return Err(Error::invalid_config("target_duration", "must be positive"));
        }
        // Reject duplicate track IDs (they would collide in the moof/moov).
        for (i, a) in tracks.iter().enumerate() {
            if tracks[i + 1..].iter().any(|b| b.track_id == a.track_id) {
                return Err(Error::DuplicateTrack { track: a.track_id });
            }
        }

        // MUX = strict but filterable (media plane step-2 fix wave 1,
        // B2-B4): a track `build_init_segment` cannot place into an ISOBMFF
        // `trak` (opaque `CodecConfig::Data` or `CodecConfig::Subtitle`) is
        // no longer silently omitted here — it surfaces the same named
        // error every other mux entry point does, the first time
        // `init_segment`/a cut actually needs the `trak`. The caller must
        // pre-filter first (e.g. with
        // `tracks.retain(|t| t.config.is_muxable_in_bmff())`) if it wants
        // to drop such tracks rather than fail.

        // Anchor = first video track (any `CodecConfig::is_video` codec —
        // issue #628); else the first anchor-capable track. Never a silent
        // fallback to track 0: a section-only track set cannot advance a cut
        // boundary at all and is refused here rather than stalling later.
        let anchor = choose_anchor(tracks.iter().map(|t| &t.config))?;

        let target_ticks =
            crate::units::target_ticks_for(target_duration, tracks[anchor].timescale.get());

        let one_behind = OneBehind::from_specs(&tracks);
        let tracks = tracks
            .into_iter()
            .map(|spec| TrackState {
                spec,
                started: false,
                pending: PendingBuf::new(),
            })
            .collect();

        Ok(Self {
            tracks,
            movie_timescale,
            anchor,
            target_ticks,
            next_seq: 1,
            ready: VecDeque::new(),
            pending_discontinuity: false,
            pending_limits,
            one_behind,
        })
    }

    /// Start `track_id`'s first `tfdt` (`baseMediaDecodeTime`, ISO/IEC
    /// 14496-12:2026 §8.8.12) at `base` media-timescale ticks instead of 0, so
    /// a track that starts later than the others keeps that offset (issue
    /// #1021). Set it once per track, before the track's first sample.
    ///
    /// # Errors
    /// [`Error::UnannouncedTrack`] when `track_id` is not one of the
    /// segmenter's tracks; [`Error::TrackAlreadyStarted`] once the track has
    /// taken a sample.
    pub fn set_start_decode_time(&mut self, track_id: TrackId, base: u64) -> Result<()> {
        let t = self
            .tracks
            .iter_mut()
            .find(|t| t.spec.track_id == track_id)
            .ok_or(Error::UnannouncedTrack { track: track_id })?;
        if t.started {
            return Err(Error::TrackAlreadyStarted { track: track_id });
        }
        t.pending.start_at(base);
        Ok(())
    }

    /// The initialization segment (`ftyp` + fragmented-init `moov`). Stable for the
    /// life of the segmenter; write it once before any media segment.
    pub fn init_segment(&self) -> Result<Vec<u8>> {
        let specs: Vec<TrackSpec> = self.tracks.iter().map(|t| t.spec.clone()).collect();
        build_init_segment(&specs, self.movie_timescale)
    }

    /// Buffer one coded sample for `track`, in decode order.
    ///
    /// If this is a sync sample on the anchor track and the anchor has already
    /// buffered at least the target duration, the buffered samples are cut into a
    /// media segment (emitted by [`Stage::poll`]) *before* this sample is
    /// buffered — so the new sample opens the next segment on a random-access
    /// point.
    ///
    /// Anchor progress is measured by [`MediaClock`]: each anchor sample's own
    /// `duration` when that is a real, non-zero span, else the `dts` delta from
    /// the previous anchor sample. `duration` alone is not enough — a
    /// `Some(0)` duration is routine on live input (see [`MediaClock`]) and
    /// would otherwise freeze the accumulator so no segment is ever cut.
    ///
    /// # Errors
    /// [`Error::InvalidInput`] if `track` matches no track, the underlying
    /// [`build_media_segment`] fails while cutting, or this track already holds
    /// the caller's [`PendingLimits`] of un-cut samples (no anchor sync sample
    /// to cut on — send [`MuxInput::Flush`] to close a trailing partial
    /// segment).
    fn push_sample(&mut self, track: TrackId, sample: Sample) -> Result<()> {
        let idx = self
            .tracks
            .iter()
            .position(|t| t.spec.track_id == track)
            .ok_or(Error::UnannouncedTrack { track })?;
        self.tracks[idx].started = true;

        // Cut before buffering when the anchor hits a keyframe past the target.
        let cut_now = idx == self.anchor
            && sample.flags.is_sync
            && self.tracks[self.anchor].pending_ticks() >= self.target_ticks
            && !self.tracks[self.anchor].pending.is_empty();
        // `cut_segment` mutates nothing on failure (both builders it calls
        // return before any state change), so a failed cut — reachable since
        // `new` no longer filters BMFF-unmuxable tracks — must not also swallow
        // the sample that triggered it: buffer it below, then surface the
        // error. Dropping it here would silently punch a hole in the timeline
        // on every subsequent anchor keyframe.
        let cut_result = if cut_now { self.cut_segment() } else { Ok(()) };

        if self.tracks[idx]
            .pending
            .would_overflow(&self.pending_limits, &sample)
        {
            return Err(no_sync_sample_error(
                &self.pending_limits,
                self.tracks[idx].pending.len_bytes(),
                sample.data.len(),
            ));
        }

        self.tracks[idx].pending.push(sample);
        cut_result
    }

    /// Finalize the trailing partial segment. A no-op if nothing is buffered.
    ///
    /// # Errors
    /// Propagates a [`build_media_segment`] failure.
    fn flush_segment(&mut self) -> Result<()> {
        if self.tracks.iter().any(|t| !t.pending.is_empty()) {
            self.cut_segment()?;
        }
        Ok(())
    }

    /// Cut the buffered samples across all tracks into one media segment, advance
    /// each track's start, and clear the buffers.
    fn cut_segment(&mut self) -> Result<()> {
        let seg = {
            let frags: Vec<FragmentTrackData<'_>> = self
                .tracks
                .iter()
                .filter(|t| !t.pending.is_empty())
                .map(|t| FragmentTrackData {
                    track_id: t.spec.track_id,
                    base_media_decode_time: t.pending.start(),
                    samples: &t.pending,
                })
                .collect();
            if frags.is_empty() {
                return Ok(());
            }
            build_media_segment(self.next_seq, &frags)?
        };

        // The discontinuity flag is the explicit `MuxInput::Discontinuity`
        // request only: `Segmenter` has no API that changes a track's
        // `TrackSpec` after construction, so the init segment can never change
        // between cuts (the old byte-compare rebuilt the whole `moov` on every
        // cut to detect a change that cannot happen, audit r05-O5).
        let discontinuous = self.pending_discontinuity;
        self.pending_discontinuity = false;

        let sequence = u64::from(self.next_seq.saturating_sub(1));
        // Per-track parts before the buffers are cleared: each track's own
        // start, duration, bytes and sample count in this segment.
        let tracks: Vec<crate::mux_stage::TrackPart> = self
            .tracks
            .iter()
            .filter(|t| !t.pending.is_empty())
            .map(|t| crate::mux_stage::TrackPart {
                track: t.spec.track_id,
                start: t.pending.start(),
                duration: t.pending_ticks(),
                timescale: t.spec.timescale.get(),
                bytes: t.pending.iter().map(|s| s.data.len() as u64).sum(),
                samples: u32::try_from(t.pending.len()).unwrap_or(u32::MAX),
            })
            .collect();
        let spans: Vec<(MediaPreference, u64)> = self
            .tracks
            .iter()
            .map(|t| {
                let span = tracks
                    .iter()
                    .find(|part| part.track == t.spec.track_id)
                    .map_or(0, |part| part.duration);
                (MediaPreference::of(&t.spec.config), span)
            })
            .collect();
        let stating = &self.tracks[stating_track(Some(self.anchor), &spans).unwrap_or(self.anchor)];
        let track = stating.spec.track_id;
        let timescale = stating.spec.timescale.get();
        let start = stating.pending.start();
        let anchor_duration = tracks
            .iter()
            .find(|part| part.track == track)
            .map_or(0, |part| part.duration);
        let independent = stating.pending.first().is_some_and(|s| s.flags.is_sync);

        self.next_seq += 1;
        for t in &mut self.tracks {
            t.pending.clear();
        }
        self.ready.push_back(SegmentOut {
            summary: SegmentSummary {
                track,
                sequence,
                start,
                duration: anchor_duration,
                timescale,
                bytes: seg.len() as u64,
                independent,
                discontinuous,
            },
            bytes: bytes::Bytes::from(seg),
            tracks,
        });
        Ok(())
    }
}

/// [`Stage`] adoption: `In = MuxInput`, `Out = MuxOutput`. A [`Segmenter`]'s
/// track set is fixed at construction, so a [`MuxInput::Track`] is refused
/// naming the reason; [`MuxInput::Discontinuity`] marks the next cut (RFC 8216
/// §4.3.2.3) and [`MuxInput::Flush`] closes the trailing partial segment.
impl Stage for Segmenter {
    type In<'a> = MuxInput;
    type Out = MuxOutput;
    type Error = Error;

    fn feed(&mut self, input: MuxInput, _now: Instant) -> Result<()> {
        match input {
            MuxInput::Sample { track, sample } => {
                for sample in self.one_behind.push(track, sample).into_iter().flatten() {
                    self.push_sample(track, sample)?;
                }
                Ok(())
            }
            MuxInput::Discontinuity { track } => {
                for (sample_track, sample) in self.one_behind.discontinuity(track) {
                    self.push_sample(sample_track, sample)?;
                }
                self.pending_discontinuity = true;
                Ok(())
            }
            MuxInput::Flush => {
                for (sample_track, sample) in self.one_behind.finish() {
                    self.push_sample(sample_track, sample)?;
                }
                self.flush_segment()
            }
            MuxInput::Track(_) => Err(Error::TrackSetFixed { stage: "segmenter" }),
            MuxInput::TrackRemoved { .. } => Err(Error::TrackRemovalNotCarried { stage: "cmaf" }),
        }
    }

    fn poll(&mut self) -> Option<Self::Out> {
        self.ready
            .pop_front()
            .map(|segment| MuxOutput::Segment(Box::new(segment)))
    }

    fn finish(&mut self) -> Result<()> {
        for (track, sample) in self.one_behind.finish() {
            self.push_sample(track, sample)?;
        }
        self.flush_segment()
    }

    /// `saturated` once any track holds the caller's [`PendingLimits`] of
    /// un-cut samples or bytes — the point past which [`feed`](Stage::feed) errors
    /// rather than buffering further, so a cooperative driver must stop
    /// feeding (and [`finish`](Stage::finish) to close the trailing partial
    /// segment) instead of growing this segmenter without bound waiting for a
    /// sync sample that may never arrive. Below the bound there is no hard cap
    /// to report, so the demand stays the honest "no preference" default.
    fn demand(&self) -> Demand {
        Demand::saturated_if(
            self.tracks
                .iter()
                .any(|t| t.pending.saturated(&self.pending_limits)),
        )
    }
}

#[cfg(test)]
mod last_dts_tests {
    use super::*;

    fn dts_only(dts: i64) -> Sample {
        Sample::new(Vec::new(), Some(dts), None, None, false).expect("valid timing")
    }

    #[test]
    fn tick_records_the_dts_for_the_next_window() {
        let mut clock = MediaClock::new();
        assert_eq!(clock.tick(&dts_only(100)), 0);
        assert_eq!(clock.last_dts(), Some(100));
    }

    fn timed(dts: Option<i64>, duration: Option<u32>) -> Sample {
        Sample::new(Vec::new(), dts, None, duration, false).expect("valid timing")
    }

    #[test]
    fn position_sums_the_increments() {
        let mut clock = MediaClock::new();
        assert_eq!(clock.position(), 0);
        clock.tick(&timed(Some(0), Some(10)));
        clock.tick(&timed(Some(10), Some(20)));
        assert_eq!(clock.position(), 30);
    }

    #[test]
    fn advance_moves_the_position_and_the_baseline() {
        let mut clock = MediaClock::resumed_at(Some(50));
        clock.advance(7);
        assert_eq!(clock.position(), 7);
        assert_eq!(clock.last_dts(), Some(57));
        clock.advance(u64::MAX);
        assert_eq!(clock.position(), u64::MAX);
        assert_eq!(clock.last_dts(), Some(i64::MAX));
    }

    #[test]
    fn advance_without_a_baseline_leaves_none() {
        let mut clock = MediaClock::new();
        clock.advance(5);
        assert_eq!(clock.last_dts(), None);
    }

    #[test]
    fn a_gap_is_not_counted_twice_without_durations() {
        let mut clock = MediaClock::resumed_at(Some(100));
        clock.advance(900);
        assert_eq!(clock.tick(&timed(Some(1000), None)), 0);
        assert_eq!(clock.position(), 900);
        assert_eq!(clock.tick(&timed(Some(1040), None)), 40);
        assert_eq!(clock.position(), 940);
    }

    #[test]
    fn a_sample_earlier_than_the_advanced_baseline_adds_nothing() {
        let mut clock = MediaClock::resumed_at(Some(100));
        clock.advance(900);
        assert_eq!(clock.tick(&timed(Some(500), None)), 0);
        assert_eq!(clock.position(), 900);
    }

    #[test]
    fn a_gap_with_durations_is_unchanged() {
        let mut clock = MediaClock::resumed_at(Some(100));
        clock.advance(900);
        assert_eq!(clock.tick(&timed(Some(1000), Some(10))), 10);
        assert_eq!(clock.position(), 910);
    }

    #[test]
    fn a_gap_in_dts_counts_when_no_duration_is_stated() {
        let mut clock = MediaClock::new();
        clock.tick(&timed(Some(0), None));
        clock.tick(&timed(Some(1000), None));
        assert_eq!(clock.position(), 1000);
    }

    #[test]
    fn the_duration_wins_over_a_disagreeing_dts() {
        let mut clock = MediaClock::new();
        clock.tick(&timed(Some(0), Some(10)));
        assert_eq!(clock.tick(&timed(Some(500), Some(10))), 10);
        assert_eq!(clock.position(), 20);
        assert_eq!(clock.last_dts(), Some(500));
    }

    #[test]
    fn zero_duration_falls_back_to_the_dts_delta() {
        let mut clock = MediaClock::new();
        clock.tick(&timed(Some(100), Some(0)));
        assert_eq!(clock.tick(&timed(Some(140), Some(0))), 40);
        assert_eq!(clock.position(), 40);
    }

    #[test]
    fn missing_dts_and_duration_adds_nothing_and_keeps_the_baseline() {
        let mut clock = MediaClock::resumed_at(Some(100));
        assert_eq!(clock.tick(&timed(None, None)), 0);
        assert_eq!(clock.position(), 0);
        assert_eq!(clock.last_dts(), Some(100));
    }

    #[test]
    fn dts_going_back_adds_nothing_and_moves_the_baseline() {
        let mut clock = MediaClock::resumed_at(Some(100));
        assert_eq!(clock.tick(&timed(Some(90), None)), 0);
        assert_eq!(clock.position(), 0);
        assert_eq!(clock.last_dts(), Some(90));
        assert_eq!(clock.tick(&timed(Some(95), None)), 5);
        assert_eq!(clock.position(), 5);
    }

    #[test]
    fn a_copy_scans_without_moving_the_original() {
        let clock = MediaClock::new();
        let mut scan = clock;
        scan.tick(&timed(Some(0), Some(10)));
        assert_eq!(clock.position(), 0);
        assert_eq!(scan.position(), 10);
    }

    #[test]
    fn resumed_clock_measures_from_the_previous_sample() {
        let mut clock = MediaClock::resumed_at(Some(100));
        assert_eq!(clock.tick(&dts_only(140)), 40);
    }
}

/// Embedded: 1800 samples, 30 s of a 60 fps anchor. Measured (#4834): exercised on a real fixture by the Embedded harness.
const PENDING_MAX_SAMPLES_EMBEDDED: core::num::NonZeroUsize = crate::units::non_zero(1800);
/// Device: 7200 samples, 60 s of an anchor at 120 frames a second.
const PENDING_MAX_SAMPLES_DEVICE: core::num::NonZeroUsize = crate::units::non_zero(7200);
/// Server: 7200 samples, 60 s of an anchor at 120 frames a second.
const PENDING_MAX_SAMPLES_SERVER: core::num::NonZeroUsize = crate::units::non_zero(7200);
/// Headend: 7200 samples, the production headend value.
const PENDING_MAX_SAMPLES_HEADEND: core::num::NonZeroUsize = crate::units::non_zero(7200);
/// Every profile: the old maximum un-cut bound per track, 512 MiB (#4809).
const PENDING_MAX_BYTES: core::num::NonZeroUsize =
    crate::units::non_zero(512 * crate::units::BYTES_PER_MIB);

impl PendingLimits {
    /// The [`broadcast_core::Profile`] preset: every field is a documented constant of
    /// this module, replaceable through its `with_*` setter.
    #[must_use]
    pub const fn for_profile(profile: broadcast_core::Profile) -> Self {
        Self {
            max_samples: profile.select(
                PENDING_MAX_SAMPLES_EMBEDDED,
                PENDING_MAX_SAMPLES_DEVICE,
                PENDING_MAX_SAMPLES_SERVER,
                PENDING_MAX_SAMPLES_HEADEND,
            ),
            max_bytes: PENDING_MAX_BYTES,
        }
    }

    /// Replace [`Self::max_samples`].
    #[must_use]
    pub const fn with_max_samples(mut self, max_samples: core::num::NonZeroUsize) -> Self {
        self.max_samples = max_samples;
        self
    }

    /// Replace [`Self::max_bytes`].
    #[must_use]
    pub const fn with_max_bytes(mut self, max_bytes: core::num::NonZeroUsize) -> Self {
        self.max_bytes = max_bytes;
        self
    }
}

#[cfg(test)]
mod pending_limits_presets {
    use super::*;
    use broadcast_core::Profile;

    #[test]
    fn every_field_is_its_named_constant() {
        {
            let limits = PendingLimits::for_profile(Profile::Embedded);
            assert_eq!(
                limits.max_samples, PENDING_MAX_SAMPLES_EMBEDDED,
                "max_samples"
            );
            assert_eq!(limits.max_bytes, PENDING_MAX_BYTES, "max_bytes");
        }
        {
            let limits = PendingLimits::for_profile(Profile::Device);
            assert_eq!(
                limits.max_samples, PENDING_MAX_SAMPLES_DEVICE,
                "max_samples"
            );
            assert_eq!(limits.max_bytes, PENDING_MAX_BYTES, "max_bytes");
        }
        {
            let limits = PendingLimits::for_profile(Profile::Server);
            assert_eq!(
                limits.max_samples, PENDING_MAX_SAMPLES_SERVER,
                "max_samples"
            );
            assert_eq!(limits.max_bytes, PENDING_MAX_BYTES, "max_bytes");
        }
        {
            let limits = PendingLimits::for_profile(Profile::Headend);
            assert_eq!(
                limits.max_samples, PENDING_MAX_SAMPLES_HEADEND,
                "max_samples"
            );
            assert_eq!(limits.max_bytes, PENDING_MAX_BYTES, "max_bytes");
        }
    }

    #[test]
    fn capacities_grow_with_the_profile() {
        let v = Profile::ALL.map(|p| PendingLimits::for_profile(p).max_samples);
        assert!(v.windows(2).all(|w| w[0] <= w[1]), "max_samples: {v:?}");
        let v = Profile::ALL.map(|p| PendingLimits::for_profile(p).max_bytes);
        assert!(v.windows(2).all(|w| w[0] <= w[1]), "max_bytes: {v:?}");
    }

    #[test]
    fn each_setter_changes_only_its_field() {
        {
            let base = PendingLimits::for_profile(Profile::Server);
            let value = crate::units::non_zero(1);
            let changed = base.with_max_samples(value);
            assert_eq!(changed.max_samples, value);
            assert_eq!(changed.max_bytes, base.max_bytes, "max_bytes");
        }
        {
            let base = PendingLimits::for_profile(Profile::Server);
            let value = crate::units::non_zero(1);
            let changed = base.with_max_bytes(value);
            assert_eq!(changed.max_bytes, value);
            assert_eq!(changed.max_samples, base.max_samples, "max_samples");
        }
    }
}

#[cfg(test)]
mod target_ticks_tests {
    use super::*;
    use crate::units::{avc_track_spec, target_ticks_cases as case};

    #[test]
    fn the_target_is_the_exact_tick_count_of_the_duration() {
        let seg = Segmenter::new(
            alloc::vec![avc_track_spec(case::TIMESCALE)],
            test_harness::values::timescale(case::TIMESCALE),
            case::target(),
            test_pending_limits(),
        )
        .expect("segmenter");
        assert_eq!(seg.target_ticks, case::TICKS);
    }
}

#[cfg(test)]
mod pending_buf_tests {
    use super::*;

    fn lasting(dts: i64, duration: Option<u32>) -> Sample {
        Sample::new(vec![0; 3], Some(dts), Some(dts), duration, true).expect("valid timing")
    }

    fn filled() -> PendingBuf {
        let mut buf = PendingBuf::new();
        for index in 0..4 {
            buf.push(lasting(index * 10, Some(10)));
        }
        buf
    }

    #[test]
    fn positions_are_differences_of_ends() {
        let buf = filled();
        assert_eq!((buf.start(), buf.end()), (0, 40));
        assert_eq!([0, 1, 2, 4].map(|n| buf.end_of(n)), [0, 10, 20, 40]);
        assert_eq!(buf.span(3), 30);
        assert_eq!(buf.len_bytes(), 12);
    }

    #[test]
    fn start_at_begins_the_timeline_there() {
        let mut buf = PendingBuf::new();
        buf.start_at(500);
        buf.push(lasting(0, Some(10)));
        assert_eq!((buf.start(), buf.end_of(1), buf.span(1)), (500, 510, 10));
    }

    #[test]
    fn drain_moves_the_start_and_never_walks_again() {
        let mut buf = filled();
        buf.drain(0..3);
        assert_eq!((buf.start(), buf.end(), buf.span(1)), (30, 40, 10));
        assert_eq!(buf.len(), 1);
        assert_eq!(buf.len_bytes(), 3);
        buf.push(lasting(40, Some(10)));
        assert_eq!((buf.end_of(1), buf.end_of(2)), (40, 50));
    }

    #[test]
    fn clear_starts_at_the_end() {
        let mut buf = filled();
        buf.clear();
        assert_eq!(
            (buf.start(), buf.end(), buf.len(), buf.len_bytes()),
            (40, 40, 0, 0)
        );
    }

    #[test]
    fn lengthen_moves_the_ends_after_the_sample_and_the_clock() {
        let mut buf = filled();
        assert!(buf.lengthen(1, 5));
        assert_eq!(
            [buf.end_of(1), buf.end_of(2), buf.end_of(3), buf.end()],
            [10, 25, 35, 45]
        );
    }

    #[test]
    fn a_gap_counts_once_without_durations() {
        let mut buf = PendingBuf::new();
        buf.push(lasting(0, None));
        buf.push(lasting(100, None));
        assert!(buf.lengthen(1, 900));
        buf.push(lasting(1100, None));
        assert_eq!(buf.end_of(3), 1100);
    }

    #[test]
    fn a_sample_that_cannot_be_lengthened_leaves_everything() {
        let mut buf = PendingBuf::new();
        assert!(!buf.lengthen(0, 5));
        buf.push(lasting(0, None));
        assert!(!buf.lengthen(0, 0));
        assert_eq!(buf.end(), 0);
    }

    #[test]
    fn skip_moves_start_ends_and_clock() {
        let mut buf = filled();
        buf.skip(7);
        assert_eq!((buf.start(), buf.end_of(1), buf.end()), (7, 17, 47));
        assert_eq!(buf.span(2), 20);
        buf.push(lasting(40, Some(10)));
        assert_eq!(buf.end(), 57);
    }

    #[test]
    fn end_dts_is_the_last_dts_plus_its_duration() {
        let mut buf = PendingBuf::new();
        assert_eq!(buf.end_dts(), None);
        buf.push(lasting(1000, Some(200)));
        buf.push(lasting(1200, Some(200)));
        assert_eq!(buf.end_dts(), Some(1400));
    }

    #[test]
    fn end_dts_keeps_a_lost_picture_the_position_does_not() {
        let mut buf = PendingBuf::new();
        for dts in [
            0, 200, 400, 600, 800, 1000, 1200, 1400, 1600, 1800, 2000, 2400, 2600, 2800, 3000,
            3200, 3400, 3600, 3800, 4000, 4200, 4400, 4600,
        ] {
            buf.push(lasting(dts, Some(200)));
        }
        assert_eq!(buf.end_dts(), Some(4800));
        assert_eq!(buf.end(), 4600);
    }

    #[test]
    fn end_dts_survives_drain_and_clear() {
        let mut buf = filled();
        buf.drain(0..4);
        assert_eq!(buf.end_dts(), Some(40));
        buf.push(lasting(40, Some(10)));
        buf.clear();
        assert_eq!(buf.end_dts(), Some(50));
    }

    #[test]
    fn end_dts_moves_with_a_gap_and_a_lengthened_last_sample_only() {
        let mut buf = filled();
        assert!(buf.lengthen(3, 5));
        assert_eq!(buf.end_dts(), Some(45));
        assert!(buf.lengthen(1, 7));
        assert_eq!(buf.end_dts(), Some(45));
        buf.skip(9);
        assert_eq!(buf.end_dts(), Some(54));
    }

    #[test]
    fn a_sample_without_dts_extends_the_end_by_its_duration() {
        let mut buf = PendingBuf::new();
        buf.push(Sample::from_raw(vec![0], None, None, Some(10)).expect("valid timing"));
        assert_eq!(buf.end_dts(), None);
        buf.push(lasting(100, Some(10)));
        buf.push(Sample::from_raw(vec![0], None, None, Some(10)).expect("valid timing"));
        assert_eq!(buf.end_dts(), Some(120));
    }

    #[test]
    fn a_gap_before_a_sample_measured_by_its_dts_counts_once() {
        let mut buf = PendingBuf::new();
        buf.push(lasting(0, None));
        buf.push(lasting(100, None));
        buf.push(lasting(1100, None));
        assert!(buf.lengthen(1, 900));
        assert_eq!(buf.end(), 1100);
        buf.push(lasting(1200, None));
        assert_eq!(buf.end(), 1200);
    }

    #[test]
    fn samples_taken_out_leave_their_time() {
        let mut buf = PendingBuf::new();
        for dts in [0, 100, 200, 300] {
            buf.push(lasting(dts, Some(100)));
        }
        buf.drain(1..3);
        assert_eq!((buf.len(), buf.end_of(1), buf.end()), (2, 300, 400));
        buf.drain(0..1);
        assert_eq!((buf.len(), buf.start(), buf.end()), (1, 300, 400));
        assert_eq!(buf.len_bytes(), 3);
    }

    #[test]
    fn a_restart_at_the_front_takes_the_silence_out_of_the_first_sample() {
        let mut buf = PendingBuf::new();
        buf.push(lasting(0, None));
        buf.push(lasting(100, None));
        buf.drain(0..2);
        buf.push(lasting(5100, None));
        buf.push(lasting(5200, None));
        assert_eq!((buf.start(), buf.end()), (100, 5200));
        buf.restart_at_front();
        assert_eq!((buf.start(), buf.end_of(1), buf.end()), (100, 100, 200));
        assert_eq!(buf.end_dts(), Some(5200));
    }

    #[test]
    fn restart_drops_the_baseline_and_keeps_the_position() {
        let mut buf = PendingBuf::new();
        buf.push(lasting(1000, None));
        buf.push(lasting(1100, None));
        buf.restart();
        buf.push(lasting(5000, None));
        buf.push(lasting(5100, None));
        assert_eq!(
            [buf.end_of(1), buf.end_of(2), buf.end_of(3), buf.end_of(4)],
            [0, 100, 100, 200]
        );
    }

    #[test]
    fn lengthen_in_the_middle_moves_only_the_ends_from_it() {
        let mut buf = filled();
        assert!(buf.lengthen(2, 3));
        assert_eq!([1, 2, 3, 4].map(|n| buf.end_of(n)), [10, 20, 33, 43]);
        assert_eq!(buf.end(), 43);
    }

    #[test]
    fn an_empty_buffer_lengthens_nothing_and_skips_its_start() {
        let mut buf = PendingBuf::new();
        assert!(!buf.lengthen(0, 5));
        buf.skip(5);
        assert_eq!(
            (buf.start(), buf.end(), buf.end_of(0), buf.end_dts()),
            (5, 5, 5, None)
        );
    }

    #[test]
    fn the_gap_after_an_empty_buffer_moves_the_next_start() {
        let mut buf = PendingBuf::new();
        buf.skip(900);
        buf.push(lasting(900, Some(10)));
        assert_eq!((buf.start(), buf.end_of(1)), (900, 910));
    }
}
