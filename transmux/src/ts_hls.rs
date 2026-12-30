//! Classic HLS with MPEG-2 TS media segments — RFC 8216 + ISO/IEC 13818-1.
//!
//! Where [`HlsPackager`](crate::media::HlsPackager) emits **CMAF-HLS** (fMP4
//! `.m4s` segments described by an `#EXT-X-MAP`-bearing media playlist), this
//! module emits **classic HLS**: MPEG-2 Transport Stream `.ts` media segments
//! plus an RFC 8216 media playlist referencing them. Each `.ts` segment is a
//! self-contained MPEG-2 TS (its own PAT + PMT then a keyframe-aligned PES),
//! so it is independently decodable — there is no init/`#EXT-X-MAP` segment, as
//! that is a CMAF-only concept (RFC 8216 §4.3.2.5 applies only to fMP4 media).
//!
//! HEVC in MPEG-2 TS segments is outside Apple's HLS Authoring Spec 1.5,
//! which requires fMP4 for HEVC
//! (`private/specs-verified/hls/apple/hls-authoring-spec.md`, section 1.5).
//! This low-level segmenter does not refuse it: it segments any codec the
//! caller announces, on a best-effort basis. An origin that must stay inside
//! the authoring spec refuses HEVC on this output and sends it to an fMP4
//! route (LL-HLS or CMAF HLS); that decision belongs to the caller.
//!
//! # Behaviour
//!
//! [`StreamingTsHlsSegmenter`] segments at keyframe boundaries on the **anchor
//! track** (the first video track, else the first track whose samples can
//! advance a clock — never a section-carried track, whose `duration` *and*
//! `dts` are always `None`; see [`crate::segmenter::choose_anchor`]), cutting a
//! new segment on the first sync sample at or past the target duration —
//! mirroring [`Segmenter`](crate::segmenter::Segmenter)'s CMAF rule so every
//! video segment begins on a random-access point. Every track's samples are
//! partitioned across the segments by decode time, so the concatenation of all
//! segments carries the full input (no sample dropped, duplicated, or
//! reordered). Each segment is then muxed via the shared [`crate::ts_mux`]
//! machinery, re-emitting PAT + PMT at its start (ISO/IEC 13818-1 §2.4.4 PSI
//! repetition — a receiver joining mid-stream must find the PSI at each
//! segment boundary).
//!
//! The segmenter is given every collected track and fed every
//! sample in decode order; the resulting playlist is a VOD media playlist: `#EXTM3U`,
//! `#EXT-X-VERSION`, `#EXT-X-TARGETDURATION` (≥ every `#EXTINF`),
//! `#EXT-X-MEDIA-SEQUENCE`, one `#EXTINF` + `.ts` URI per segment, and a
//! trailing `#EXT-X-ENDLIST` (RFC 8216 §4.3.3). `#EXT-X-DISCONTINUITY`
//! (RFC 8216 §4.3.2.3) and `#EXT-X-DISCONTINUITY-SEQUENCE` (RFC 8216
//! §4.3.3.3) are rendered from the segmenter's own discontinuity state.
//!
//! # Cut policy
//!
//! [`StreamingTsHlsSegmenter::with_cut_policy`] selects a
//! [`SegmentCutPolicy`]: the default `AnyRap` cuts on
//! any sync sample; `IdrOnly` cuts only on an IDR picture and drops leading
//! access units until the first one (Apple HLS Authoring Spec 7.4,
//! `docs/hls-apple-conformance/`).
//!
//! # Input — [`StreamingTsHlsSegmenter`]
//!
//! The segmenter speaks the muxer stage vocabulary
//! ([`crate::mux_stage::MuxInput`]/[`crate::mux_stage::MuxOutput`]): feed it a
//! track announcement or update, one coded sample at a time, a timeline
//! discontinuity or an explicit flush, and pull a finished `.ts`
//! [`MuxOutput::Segment`] — its bytes
//! plus a filled [`SegmentSummary`] — whenever the anchor track crosses a
//! keyframe past the target duration. [`Stage::finish`] flushes the trailing
//! partial segment; [`StreamingTsHlsSegmenter::playlist`] renders a rolling
//! media playlist over a configurable sliding window, advancing
//! `#EXT-X-MEDIA-SEQUENCE` and `#EXT-X-DISCONTINUITY-SEQUENCE` as older
//! segments roll off (RFC 8216 §6.2.1 defines a segment's Discontinuity
//! Sequence Number as the header value plus the `#EXT-X-DISCONTINUITY` tags
//! still visible ahead of it in the *current* playlist, so the header only
//! needs to advance once a discontinuous segment's own inline tag has rolled
//! out of the window), and omitting `#EXT-X-ENDLIST` until `finish` has been
//! called.
//!
//! Anchor selection, the cut decision and duration accounting all come from
//! [`crate::segmenter::choose_anchor`] and [`crate::segmenter::MediaClock`]
//! (shared with the other segmenters), plus this module's private
//! `is_cut_point`/`segment_duration`/`placement_secs` helpers.
//!
//! # Spec
//!
//! - **HLS media playlist**: RFC 8216 §4.1 / §4.3.2 (`#EXTINF`) / §4.3.3
//!   (`#EXT-X-TARGETDURATION`, `#EXT-X-MEDIA-SEQUENCE`, `#EXT-X-ENDLIST`).
//! - **TS segment constraints (PAT/PMT at each segment start)**:
//!   ISO/IEC 13818-1 §2.4.4 — PSI is periodically repeated so any access point
//!   is self-describing.

use crate::units::{ROUNDING_DIVISOR, target_ticks_for};
use alloc::boxed::Box;
use alloc::collections::VecDeque;
use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;
use broadcast_core::damage::{Damage, DamageKind, DamageLocation, Severity};
use broadcast_core::ids::TrackId;
use core::time::Duration;

use broadcast_core::stage::{Demand, Instant, Stage};
use broadcast_core::timescale::Timescale;
use broadcast_hls::{DecimalSeconds, MediaPlaylist, MediaSegment};

use crate::error::{Error, Result};
use crate::ir::DeclaredComponent;
use crate::mux_stage::{MuxInput, MuxOutput, SegmentOut, SegmentSummary, TrackPart};
use crate::pipeline::{CodecConfig, Sample, TrackSpec};
use crate::segment_cut::SegmentCutPolicy;
use crate::segmenter::{
    MediaClock, MediaPreference, PendingBuf, PendingLimits, choose_anchor, is_anchor_capable,
    no_sync_sample_error, stating_track,
};
use crate::ts_mux::{
    HlsMuxState, PCR_GAP_DAMAGE, PidPolicy, TsContinuity, mux_tracks_at_continuing,
};
use broadcast_bitstream::annexb::NAL_LENGTH_SIZE;
use broadcast_bitstream::nal::NalCodec;

/// Outcome of [`StreamingTsHlsSegmenter::update_track`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum UpdateTrackOutcome {
    /// A discontinuity-triggering field differed; a discontinuity was armed.
    Changed,
    /// No discontinuity-triggering field differed; the stored spec was still
    /// refreshed.
    Unchanged,
    /// No track with that `track_id` exists; nothing was modified.
    Unknown,
}

/// Default `#EXT-X-VERSION` for a classic (TS-segment) media playlist. Version 3
/// is the floor for floating-point `#EXTINF` durations (RFC 8216 §7).
const DEFAULT_HLS_VERSION: u8 = 3;

/// Targets that the segment holding the end of a video track may last while it
/// waits for the first random-access point of the video announced after it:
/// its own, and one more in which a group of pictures of that length starts.
const AWAITED_VIDEO_TARGETS: u64 = 2;

// ── Shared segment-cutting arithmetic ──────────────────────────────────────
//
// The segmenter cuts segments on the anchor track's keyframe rule and derives
// every duration below from the one [`MediaClock`], so the placement and
// duration rules cannot drift apart (issue #571).

// Anchor selection (`is_anchor_capable`/`choose_anchor`) and the anchor
// progress clock (`MediaClock`) are the *shared* implementations in
// [`crate::segmenter`] — this module used to carry its own copies, so the four
// segmenters could drift apart on which track may be the anchor. See
// [`choose_anchor`](crate::segmenter::choose_anchor) for the rule and why a
// section-only track set is a construction error rather than a silent stall.

/// Decode-start time of one sample of a **non-anchor** track, in seconds on
/// the segmentation timeline (`0.0` = the anchor's first sample), used to
/// decide which segment that sample belongs to.
///
/// Normally the running per-track accumulator `acc_ticks` (advanced by
/// [`MediaClock`]). A sample carrying **no `duration` of its own but an
/// absolute `dts`** is instead placed by that `dts`, relative to
/// `origin_secs` (the anchor's first sample's decode time in seconds): that is
/// exactly a section-carried sample (ISO/IEC 13818-1 §2.4.4 — an SCTE-35
/// `splice_info_section`, say), for which the accumulator can never advance,
/// so without this rule *every* section sample would be placed at time `0.0`
/// and land in segment 0 no matter how late it actually occurs.
///
/// [`StreamingTsHlsSegmenter::cut_segment`] calls this for every non-anchor
/// track, so a sample of a track with a different timescale lands in the same
/// segment an anchor-relative split would place it.
///
/// A section sample carrying *neither* a duration nor a dts has no time
/// information anywhere in the IR; it keeps the accumulator's value, i.e. it
/// stays with the samples around it.
fn placement_secs(sample: &Sample, acc_ticks: u64, timescale: Timescale, origin_secs: f64) -> f64 {
    let timescale = f64::from(timescale.get());
    match (
        sample.timing.and_then(|t| t.duration()).filter(|&d| d != 0),
        sample.timing.and_then(|t| t.dts()),
    ) {
        (None, Some(dts)) => (dts.max(0) as f64 / timescale) - origin_secs,
        _ => acc_ticks as f64 / timescale,
    }
}

/// The segmentation timeline's origin in seconds: the anchor track's first
/// sample's absolute decode time, or `0.0` when the anchor carries no `dts`
/// (segment start times are then relative to the anchor's first sample, which
/// is the same thing).
fn timeline_origin_secs(anchor_first_dts: Option<i64>, anchor_scale: Timescale) -> f64 {
    anchor_first_dts.map_or(0.0, |d| d.max(0) as f64 / f64::from(anchor_scale.get()))
}

/// Segment duration, plus the RFC 8216 `#EXT-X-TARGETDURATION` ceiling
/// (whole seconds, rounded up) for `anchor_ticks` of buffered anchor media at
/// `ts_scale` ticks/second.
fn segment_duration(anchor_ticks: u64, ts_scale: Timescale) -> (Duration, u32) {
    let denom = u128::from(ts_scale.get());
    let nanos = (u128::from(anchor_ticks) * u128::from(broadcast_core::units::NANOS_PER_SEC)
        + denom / u128::from(ROUNDING_DIVISOR))
        / denom;
    let duration = Duration::from_nanos(u64::try_from(nanos).unwrap_or(u64::MAX));
    let ceil_secs = anchor_ticks.div_ceil(u64::from(ts_scale)) as u32;
    (duration, ceil_secs)
}

/// True when the anchor should be cut *before* buffering the incoming sample:
/// the current segment already has content (`has_pending`), the sample is a
/// sync sample, and the buffered duration has reached the target — the
/// segmenter's incremental cut decision.
fn is_cut_point(has_pending: bool, is_sync: bool, buffered_ticks: u64, target_ticks: u64) -> bool {
    has_pending && is_sync && buffered_ticks >= target_ticks
}

// ── Streaming (incremental) TS-HLS segmentation for live input (issue #571) ─

/// Playlist-relevant metadata for one segment retained in the rolling window
/// — the segment bytes themselves are handed to the caller by
/// [`StreamingTsHlsSegmenter::push`]/[`finish`](StreamingTsHlsSegmenter::finish)
/// and are not kept here.
#[derive(Debug, Clone)]
struct WindowEntry {
    uri: String,
    duration: DecimalSeconds,
    discontinuous: bool,
}

/// Per-track accumulation state for [`StreamingTsHlsSegmenter`].
/// A cut the anchor triggered whose non-anchor audio has not yet caught up.
///
/// A live multiplex delivers a track's PES later than the video it
/// accompanies, by a jitter that varies per segment. Cutting the instant the
/// anchor reaches its next sync sample therefore closes each segment with
/// however much audio had arrived (zenith captures: 1.15 s to 1.34 s of audio
/// against 1.28 s of video), and Apple's `mediastreamvalidator` rejects the
/// playlist-vs-segment duration mismatch. The cut is held until every audio
/// track holds a sample at or past the boundary, bounded by
/// [`CATCH_UP_MAX_SECS`] of further anchor media.
#[derive(Debug, Clone, Copy)]
struct DeferredCut {
    /// The anchor of the segment that closes: another track may lead since.
    anchor: usize,
    /// Anchor samples (from the front of `pending`) that close the segment.
    anchor_split: usize,
    /// Anchor ticks those samples span: the segment's `EXTINF`.
    closed_anchor_dur: u64,
    /// The boundary: where the next segment starts, in seconds from the
    /// anchor's first sample.
    next_start_secs: f64,
    /// The boundary is a break in the timeline: the next segment opens a new
    /// one.
    breaks: bool,
    /// The track that leads from the next segment on, whose first sample is
    /// the boundary.
    opens: Option<usize>,
}

/// The two times a [`StreamingTsHlsSegmenter`] is given: the caller owns both
/// numbers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct TsHlsTimings {
    /// The largest gap between two PCR stamps a segment fills with PCR-only
    /// packets; a larger gap is left unfilled, marked discontinuous and
    /// reported.
    pub max_pcr_fill: Duration,
    /// Longest the segmenter holds a cut for lagging audio, in further anchor
    /// media. Beyond it the segment is cut with whatever audio arrived, so a
    /// silent or stalled audio track cannot stop segments.
    pub catch_up_hold: Duration,
}

/// Added before the cut to whole ticks: `core` has no `f64::round`.
const TICK_ROUNDING: f64 = 0.5;

struct StreamTrackState {
    /// A sample has been pushed: the decode clock is running.
    started: bool,
    /// The source removed the track: the open segment takes the rest of its
    /// media, the one after it no longer carries the track.
    gone: bool,
    /// Announced while the open segment still holds a track that is gone: the
    /// next segment is the first to carry this one.
    waits: bool,
    /// A video track with no random-access point yet since it was announced;
    /// what comes before that cannot be decoded and is dropped.
    needs_rap: bool,
    /// The next sample is placed by its source time, beside the other tracks,
    /// and not where this track's own media ended.
    joins: bool,
    /// Where the track's media on the timeline that the source is on starts
    /// and ends, in seconds of the source's clock.
    source: Option<(f64, f64)>,
    spec: TrackSpec,
    /// Samples buffered so far that have not yet been flushed into a
    /// segment, in decode order.
    pending: PendingBuf,
    /// Decode time of `pending[0]`, in this track's media timescale ticks —
    /// the clock's position at the last flush. Mirrors
    /// `TrackState::base_decode` in [`Segmenter`](crate::segmenter::Segmenter).
    base_decode: u64,
    /// Walks every sample pushed on this track and every gap left on it.
    clock: MediaClock,
    /// The clock's position after each pending sample.
    ends: Vec<u64>,
}

impl StreamTrackState {
    fn new(spec: TrackSpec) -> Self {
        Self {
            started: false,
            gone: false,
            waits: false,
            needs_rap: false,
            joins: false,
            source: None,
            spec,
            pending: PendingBuf::new(),
            base_decode: 0,
            clock: MediaClock::new(),
            ends: Vec::new(),
        }
    }

    fn start_at(&mut self, base: u64) {
        self.clock = MediaClock::new();
        self.clock.advance(base);
        self.base_decode = base;
    }

    fn push(&mut self, sample: Sample) {
        self.clock.tick(&sample);
        self.ends.push(self.clock.position());
        self.pending.push(sample);
    }

    /// Ticks the first `n` pending samples span.
    fn ticks_to(&self, n: usize) -> u64 {
        n.checked_sub(1)
            .map_or(0, |last| self.ends[last].saturating_sub(self.base_decode))
    }

    fn drain(&mut self, n: usize) {
        if let Some(last) = n.checked_sub(1) {
            self.base_decode = self.ends[last];
        }
        self.ends.drain(..n);
        self.pending.drain(..n);
    }

    /// Let the last pending sample last `gap` ticks longer; `false` when it
    /// cannot state it.
    fn lengthen_last(&mut self, gap: u64) -> bool {
        let Some(last) = self.pending.len().checked_sub(1) else {
            return false;
        };
        if !self.pending.lengthen(last, gap) {
            return false;
        }
        self.ends[last] = self.ends[last].saturating_add(gap);
        self.clock.advance(gap);
        true
    }

    /// Move the track's timeline on by `gap` ticks without media.
    fn skip(&mut self, gap: u64) {
        self.base_decode = self.base_decode.saturating_add(gap);
        self.ends
            .iter_mut()
            .for_each(|end| *end = end.saturating_add(gap));
        self.clock.advance(gap);
    }

    fn secs(&self, ticks: u64) -> f64 {
        ticks as f64 / f64::from(self.spec.timescale.get())
    }

    fn ticks(&self, secs: f64) -> u64 {
        (secs * f64::from(self.spec.timescale.get()) + TICK_ROUNDING) as u64
    }

    /// How many buffered samples start before `at_secs`, and the ticks they
    /// span.
    fn before(&self, at_secs: f64, origin_secs: f64) -> (usize, u64) {
        for (index, sample) in self.pending.iter().enumerate() {
            let before = self.ticks_to(index);
            let acc = self.base_decode + before;
            if placement_secs(sample, acc, self.spec.timescale, origin_secs) >= at_secs {
                return (index, before);
            }
        }
        (self.pending.len(), self.pending_ticks())
    }

    fn pending_ticks(&self) -> u64 {
        self.ticks_to(self.pending.len())
    }

    /// Where the buffered media ends, in seconds on the segmentation timeline.
    fn end_secs(&self) -> f64 {
        self.secs(self.base_decode.saturating_add(self.pending_ticks()))
    }

    fn is_closing_video(&self) -> bool {
        self.gone && !self.pending.is_empty() && self.spec.config.is_video()
    }

    fn is_media(&self) -> bool {
        self.spec.config.is_video() || self.spec.config.is_audio()
    }
}

/// A sample's decode time in seconds on the source's timeline.
fn source_secs(sample: &Sample, timescale: Timescale) -> Option<f64> {
    let dts = sample.timing.and_then(|t| t.dts())?;
    Some(dts as f64 / f64::from(timescale.get()))
}

/// A stateful classic-HLS segmenter for live and whole-input segments,
/// mirroring how [`Segmenter`](crate::segmenter::Segmenter) drives incremental
/// CMAF fragment production.
///
/// Build it from the same [`TrackSpec`]s (in the same order) as the source
/// collected tracks, `push` coded samples in decode order, and pull finished
/// `.ts` segments from `push`'s return value; `finish` emits the final
/// partial segment. [`Self::playlist`] renders the current rolling media
/// playlist over the configured window.
///
/// ```
/// use transmux::{CodecConfig, Sample, TrackSpec};
/// use transmux::ts_hls::StreamingTsHlsSegmenter;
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
/// // 2 s target segments, keep the last 3 in the rolling playlist.
/// use broadcast_core::stage::{Stage, Instant};
/// use transmux::mux_stage::{MuxInput, MuxOutput};
/// # let pending = transmux::segmenter::PendingLimits::for_profile(broadcast_core::Profile::Server)
/// #     .with_max_samples(core::num::NonZeroUsize::MIN.saturating_add(7199))
/// #     .with_max_bytes(core::num::NonZeroUsize::MIN.saturating_add((1 << 30) - 1));
/// let mut seg = StreamingTsHlsSegmenter::new(vec![spec()], core::time::Duration::from_secs(2), 3, pending, transmux::TsHlsTimings::for_profile(broadcast_core::Profile::Server)
///     .with_max_pcr_fill(core::time::Duration::from_secs(10))
///     .with_catch_up_hold(core::time::Duration::from_secs(1))).unwrap();
/// Stage::feed(
///     &mut seg,
///     MuxInput::Sample { track: broadcast_core::ids::TrackId::new(1), sample: au(true) },
///     Instant::ZERO,
/// )
/// .unwrap();
/// Stage::finish(&mut seg).unwrap();
/// let mut segments = 0;
/// while let Some(output) = Stage::poll(&mut seg) {
///     if let MuxOutput::Segment(segment) = output {
///         assert_eq!(segment.bytes[0], 0x47); // MPEG-TS sync byte
///         segments += 1;
///     }
/// }
/// assert_eq!(segments, 1);
/// let playlist = seg.playlist().unwrap(); // rolling window, #EXT-X-ENDLIST after finish
/// assert!(playlist.contains("#EXT-X-ENDLIST"));
/// ```
pub struct StreamingTsHlsSegmenter {
    pending_limits: PendingLimits,
    timings: TsHlsTimings,
    pcr_gap_breaks: u64,
    damage: Option<Damage>,
    tracks: Vec<StreamTrackState>,
    /// Index into `tracks` of the segmentation anchor (keyframe cut boundary).
    anchor: usize,
    /// Target segment duration, as given to [`Self::new`] —
    /// retained (alongside the derived `target_ticks`) so
    /// [`Self::add_track`] can recompute `target_ticks` in the anchor-track's
    /// timescale if a late-added track becomes the new anchor (issue #624).
    target: core::time::Duration,
    /// Target segment duration in the *anchor track's* media timescale.
    target_ticks: u64,
    /// The anchor clock's position where the open segment's progress began.
    segment_mark: u64,
    /// A segment boundary the anchor reached while an audio track had not yet
    /// delivered the media up to it; see [`DeferredCut`].
    deferred_cut: Option<DeferredCut>,
    /// How much earlier than its anchor the open segment starts: the media of
    /// the other tracks since a change, before the new anchor's first sample.
    led_by_secs: f64,
    /// The absolute decode time (seconds) of the anchor's **first** sample —
    /// the origin the time-based non-anchor split measures against, so a
    /// section sample's absolute `dts` can be compared with the
    /// relative-from-zero segment start times (see [`placement_secs`]).
    /// `None` until the first anchor sample is pushed.
    origin_secs: Option<f64>,
    /// Explicit discontinuity: when `true` the *next* cut is marked
    /// discontinuous. Reset to `false` after each cut.
    pending_discontinuity: bool,
    /// The timeline breaks in the open segment: the anchor's next random-access
    /// point closes it, however short, and opens the discontinuous one.
    break_at_rap: bool,
    /// [`Self::pending_discontinuity`] was set by a change inside the open
    /// segment, which carries the mark; a break that follows in the same
    /// segment takes it over, so one event is not marked twice.
    marked_midway: bool,
    /// Which anchor pictures may open a segment ([`SegmentCutPolicy`]).
    cut_policy: SegmentCutPolicy,
    /// [`SegmentCutPolicy::IdrOnly`] only: no IDR has been seen since the
    /// session start or the last [`StreamingTsHlsSegmenter::mark_discontinuity`],
    /// so every sample is dropped until the anchor delivers one.
    awaiting_idr: bool,
    /// [`SegmentCutPolicy::IdrOnly`] only: the segment opened by the IDR that
    /// ends the current wait must be flagged discontinuous.
    discontinuity_at_resync: bool,
    /// Anchor access units dropped while awaiting an IDR.
    dropped_leading_aus: u64,
    /// Bound on the wait for the first IDR; `None` waits forever (strict).
    idr_wait: Option<crate::segment_cut::IdrWait>,
    /// [`SegmentCutPolicy::IdrOnly`] gave up waiting for an IDR and cuts on
    /// any sync sample for the rest of the stream.
    idr_fallback_active: bool,
    /// Set by [`Stage::finish`]; makes [`Self::playlist`] emit
    /// `#EXT-X-ENDLIST`.
    finished: bool,
    /// `#EXT-X-VERSION` written to the playlist.
    pub version: u8,
    /// URI prefix for generated `.ts` segment entries (`"{prefix}{sequence}.ts"`).
    pub uri_prefix: String,
    /// Maximum number of segments retained in the rolling playlist window.
    window: usize,
    /// The segments currently in the rolling window, oldest first.
    window_segments: VecDeque<WindowEntry>,
    /// Cross-segment continuity-counter state (§2.4.3.3): the segments of one
    /// stream concatenate into a single transport stream, so each PID's
    /// `continuity_counter` must keep counting across cuts (audit r05-W21).
    continuity: TsContinuity,
    /// The PID policy, declared PMT components, and source-PID preservation
    /// reports the TS muxer carries across cuts (issue #5105).
    hls_state: HlsMuxState,
    /// Total number of segments ever cut (also the sequence number of the
    /// next segment).
    total_segments: u64,
    /// `#EXT-X-DISCONTINUITY-SEQUENCE`: count of discontinuous segments that
    /// have already rolled out of the window. RFC 8216 §6.2.1 defines a
    /// segment's Discontinuity Sequence Number as this header value *plus*
    /// the number of `#EXT-X-DISCONTINUITY` tags still visible in the
    /// current playlist preceding that segment's URI line — so a
    /// discontinuous segment's own inline tag (rendered while it's still in
    /// the window) already accounts for its own boundary; the header must
    /// only advance once that segment (and its tag) has rolled off, or every
    /// segment still in the window would be double-counted.
    discontinuity_sequence: u64,
    /// Running max `#EXT-X-TARGETDURATION` ceiling ever produced (monotonic,
    /// per RFC 8216 §4.3.3.1 — never shrinks even as segments roll off).
    target_duration: u32,
    /// Segments cut but not yet handed to the caller — the **single** source
    /// of truth for retrieval: [`Stage::poll`] drains it. Every cut lands here
    /// and *only* here (issue R2), so there is no value a caller can silently
    /// drop.
    ready: VecDeque<MuxOutput>,
}

/// Whether `new` can go on where `old` ended without a change in what a
/// segment says about the stream.
fn is_same_stream(old: &TrackSpec, new: &TrackSpec, policy: PidPolicy) -> bool {
    old.config == new.config
        && old.timescale == new.timescale
        && old.es_info_descriptors == new.es_info_descriptors
        && (policy != PidPolicy::Preserve || old.source_pid == new.source_pid)
}

fn audio_discontinuity_trigger(old: &CodecConfig, new: &CodecConfig) -> bool {
    if core::mem::discriminant(old) != core::mem::discriminant(new) {
        return false;
    }
    if old.audio_sample_rate() != new.audio_sample_rate()
        || old.audio_channel_field() != new.audio_channel_field()
    {
        return true;
    }
    match (old, new) {
        (CodecConfig::Aac { esds: e1, .. }, CodecConfig::Aac { esds: e2, .. }) => {
            let asc = |e: &isobmff::mp4esds::EsdsBox| {
                e.es_descriptor
                    .decoder_config
                    .as_ref()
                    .and_then(|dc| dc.decoder_specific_info.as_ref())
                    .map(|d| d.data.clone())
            };
            asc(e1) != asc(e2)
        }
        _ => false,
    }
}

impl StreamingTsHlsSegmenter {
    /// Start `track_id`'s decode clock at `base` media-timescale ticks instead
    /// of zero, so a track that starts later than the others keeps that offset
    /// on the one timeline every track of a programme shares. Set it once per
    /// track, before that track's first sample.
    ///
    /// # Errors
    /// [`Error::UnannouncedTrack`] when `track_id` is not one of the
    /// segmenter's tracks; [`Error::TrackAlreadyStarted`] once the track has
    /// taken a sample.
    pub fn set_start_decode_time(&mut self, track_id: TrackId, base: u64) -> Result<()> {
        let anchor = self.anchor;
        let (index, track) = self
            .tracks
            .iter_mut()
            .enumerate()
            .find(|(_, t)| t.spec.track_id == track_id && !t.gone)
            .ok_or(Error::UnannouncedTrack { track: track_id })?;
        if track.started {
            return Err(Error::TrackAlreadyStarted { track: track_id });
        }
        track.start_at(base);
        track.joins = false;
        if index == anchor {
            self.set_segment_progress(0);
        }
        Ok(())
    }

    /// Start every track's decode clock at `start` instead of zero, so a run
    /// that continues an earlier one (a source reconnect) carries on from
    /// where it ended. Call before the first sample; a no-op
    /// once any track has taken one.
    pub fn set_start_time(&mut self, start: Duration) {
        if self.tracks.iter().any(|t| t.started) {
            return;
        }
        for t in &mut self.tracks {
            let ticks = start
                .as_nanos()
                .saturating_mul(u128::from(t.spec.timescale.get()))
                / u128::from(broadcast_core::units::NANOS_PER_SEC);
            t.start_at(u64::try_from(ticks).unwrap_or(u64::MAX));
        }
        self.set_segment_progress(0);
    }

    /// Create a streaming segmenter for `tracks`, cutting segments roughly
    /// every `target_duration` on the anchor
    /// track's keyframes, and keeping at most `window` segments in the
    /// rolling media playlist returned by [`Self::playlist`].
    ///
    /// The anchor is the first **video** track (any codec), else the first
    /// anchor-capable track — [`crate::segmenter::choose_anchor`],
    /// the same rule the other three segmenters use.
    /// `tracks` must be given in the
    /// same order the caller will later `push` matching `track_id`s, and in
    /// the same order as the source track set, so the muxed PID/PMT
    /// layout is the one a whole-input drive produces.
    ///
    /// # Errors
    /// [`Error::NoTracks`] if `tracks` is empty, [`Error::DuplicateTrack`] if it has duplicate
    /// `track_id`s, `target_duration` is zero, `window` is `0`, or no track is anchor-capable (e.g.
    /// every track is a section-carried `CodecConfig::Data` track, whose
    /// samples are always `duration: None`).
    pub fn new(
        tracks: Vec<TrackSpec>,
        target_duration: core::time::Duration,
        window: usize,
        pending_limits: PendingLimits,
        timings: TsHlsTimings,
    ) -> Result<Self> {
        if tracks.is_empty() {
            return Err(Error::NoTracks);
        }
        if target_duration.is_zero() {
            return Err(Error::invalid_config("target_duration", "must be non-zero"));
        }
        if window == 0 {
            return Err(Error::invalid_config("window", "must be at least one"));
        }
        for (i, a) in tracks.iter().enumerate() {
            if tracks[i + 1..].iter().any(|b| b.track_id == a.track_id) {
                return Err(Error::DuplicateTrack { track: a.track_id });
            }
        }

        let anchor = choose_anchor(tracks.iter().map(|t| &t.config))?;
        let target_ticks = target_ticks_for(target_duration, tracks[anchor].timescale.get());

        let tracks = tracks.into_iter().map(StreamTrackState::new).collect();

        Ok(Self {
            pending_limits,
            timings,
            pcr_gap_breaks: 0,
            damage: None,
            tracks,
            anchor,
            target: target_duration,
            target_ticks,
            segment_mark: 0,
            deferred_cut: None,
            led_by_secs: 0.0,
            origin_secs: None,
            pending_discontinuity: false,
            break_at_rap: false,
            marked_midway: false,
            cut_policy: SegmentCutPolicy::AnyRap,
            awaiting_idr: false,
            discontinuity_at_resync: false,
            dropped_leading_aus: 0,
            idr_wait: None,
            idr_fallback_active: false,
            finished: false,
            version: DEFAULT_HLS_VERSION,
            uri_prefix: String::from("seg"),
            window,
            window_segments: VecDeque::new(),
            continuity: TsContinuity::new(),
            hls_state: HlsMuxState::default(),
            total_segments: 0,
            discontinuity_sequence: 0,
            target_duration: 0,
            ready: VecDeque::new(),
        })
    }

    /// Build a streaming TS-HLS segmenter whose segment numbering starts
    /// from `next_sequence` (0-based, matching
    /// [`SegmentSummary::sequence`](crate::mux_stage::SegmentSummary::sequence)'s own
    /// convention) rather than [`Self::new`]'s implicit `0` — the classic-TS
    /// analogue of [`crate::ll_hls::LlHlsSegmenter::with_part_target_at`]: a
    /// segmenter rebuilt after a track-set change, or built against a
    /// `Trunk` that already holds segments from an earlier `SegmentWriter`,
    /// must resume numbering from there rather than renumbering from 0
    /// again — a restarted segmenter that numbers from 0 is exactly what a
    /// `Trunk`'s monotonic-`sequence_number` guard rejects every publish
    /// for.
    ///
    /// The usual constructor, [`Self::new`], starts at `0`.
    #[doc(hidden)]
    pub fn with_start_sequence(
        tracks: Vec<TrackSpec>,
        target_duration: core::time::Duration,
        window: usize,
        next_sequence: u64,
        pending_limits: PendingLimits,
        timings: TsHlsTimings,
    ) -> Result<Self> {
        let mut seg = Self::new(tracks, target_duration, window, pending_limits, timings)?;
        seg.total_segments = next_sequence;
        Ok(seg)
    }

    /// The report of PCR gaps left unfilled since the last call, or `None`
    /// when no gap passed the `max_pcr_fill` given to [`Self::new`].
    ///
    /// Reports coalesce: one report covers every break since the previous
    /// call and its ordinal is the running count of breaks.
    pub fn take_damage(&mut self) -> Option<Damage> {
        self.damage
            .take()
            .or_else(|| self.hls_state.pid_damage.pop_front())
    }

    /// Select the [`PidPolicy`] the segmenter's TS muxer applies to a track's
    /// elementary PID (issue #5105). [`PidPolicy::Allocate`] (the default of
    /// [`Self::new`]) numbers the PIDs from `ES_PID_BASE` in track order;
    /// [`PidPolicy::Preserve`] keeps each track's `TrackSpec::source_pid` when
    /// it is usable (outside `0x0000..=0x000F`, not the PAT/PMT or null PID,
    /// and not already held by another live track) and allocates otherwise,
    /// reporting the allocation through [`Self::take_damage`] naming the
    /// track. Set it before the first segment is cut: a PID already emitted
    /// cannot be taken back.
    pub fn with_pid_policy(mut self, policy: PidPolicy) -> Self {
        self.hls_state.pid_policy = policy;
        self
    }

    /// Carry the program's declared components — from
    /// [`DemuxEvent::ProgramDeclared`](crate::DemuxEvent::ProgramDeclared) — into
    /// each segment's PMT (issue #5105): each component with no announced
    /// track yet is emitted as a PMT entry with its `elementary_PID`, its
    /// `stream_type` and its `ES_info` descriptor loop verbatim (ISO/IEC
    /// 13818-1 §2.4.4.9). Honoured only under [`PidPolicy::Preserve`]; under
    /// [`PidPolicy::Allocate`] the list is ignored.
    pub fn with_declared_components(mut self, components: Vec<DeclaredComponent>) -> Self {
        self.hls_state.declared_components = components;
        self
    }

    /// Select the [`SegmentCutPolicy`] (default [`SegmentCutPolicy::AnyRap`]).
    ///
    /// With [`SegmentCutPolicy::IdrOnly`] the segmenter drops every sample
    /// until the anchor track delivers its first IDR picture, so the first
    /// segment starts on an IDR (Apple HLS Authoring Spec 7.4); the dropped
    /// anchor access units are counted by [`Self::dropped_leading_aus`].
    /// Only AVC/HEVC/VVC anchors carry IDR pictures: any other anchor codec
    /// keeps the sync-flag rule under either policy.
    ///
    /// Call before the first sample; a later call re-arms the wait
    /// only if nothing has been buffered or cut yet.
    #[must_use]
    pub fn with_cut_policy(mut self, policy: SegmentCutPolicy) -> Self {
        self.cut_policy = policy;
        let untouched =
            self.total_segments == 0 && self.tracks.iter().all(|t| t.pending.is_empty());
        self.awaiting_idr = policy == SegmentCutPolicy::IdrOnly && untouched;
        self
    }

    /// Bound the [`SegmentCutPolicy::IdrOnly`] wait for the first IDR: once
    /// `bound` of anchor media has been dropped without one, the segmenter
    /// falls back to any sync sample for the rest of the stream
    /// ([`Self::idr_fallback_active`]). Without this call it waits forever.
    #[must_use]
    pub fn with_idr_fallback(mut self, bound: core::time::Duration) -> Self {
        self.idr_wait = Some(crate::segment_cut::IdrWait::new(bound));
        self
    }

    /// Stop requiring an IDR: cut on any sync sample from now on. For a caller
    /// that measured the wait itself.
    pub fn fall_back_to_any_rap(&mut self) {
        self.idr_fallback_active = true;
    }

    /// `true` once [`SegmentCutPolicy::IdrOnly`] has fallen back to any sync
    /// sample (see [`Self::with_idr_fallback`]).
    pub fn idr_fallback_active(&self) -> bool {
        self.idr_fallback_active
    }

    /// The sequence number of the segment being filled, as its
    /// [`SegmentSummary::sequence`](crate::mux_stage::SegmentSummary::sequence)
    /// will state it.
    #[must_use]
    pub fn open_sequence(&self) -> u64 {
        self.total_segments
    }

    /// The configured [`SegmentCutPolicy`].
    pub fn cut_policy(&self) -> SegmentCutPolicy {
        self.cut_policy
    }

    /// Anchor access units dropped because [`SegmentCutPolicy::IdrOnly`] was
    /// waiting for an IDR (session start, or after
    /// [`Self::mark_discontinuity`]). Always `0` under
    /// [`SegmentCutPolicy::AnyRap`].
    pub fn dropped_leading_aus(&self) -> u64 {
        self.dropped_leading_aus
    }

    fn nal_codec(&self, track: usize) -> Option<NalCodec> {
        match self.tracks[track].spec.config {
            CodecConfig::Avc { .. } => Some(NalCodec::Avc),
            CodecConfig::Hevc { .. } => Some(NalCodec::Hevc),
            CodecConfig::Vvc { .. } => Some(NalCodec::Vvc),
            _ => None,
        }
    }

    fn opens_segment(&self, track: usize, sample: &Sample) -> bool {
        match (self.cut_policy, self.nal_codec(track)) {
            (SegmentCutPolicy::IdrOnly, Some(codec)) if !self.idr_fallback_active => {
                sample.opens_idr(codec, NAL_LENGTH_SIZE)
            }
            _ => sample.flags.is_sync,
        }
    }

    /// Push one coded sample for `track_id`, in decode order.
    ///
    /// The cut rule: when the anchor track reaches a sync sample past the
    /// target duration, the samples buffered so far are cut into a `.ts`
    /// segment *before* this sample is buffered, so the new keyframe opens the
    /// next segment. Non-anchor tracks are split by decode time. Feeding every
    /// sample of every track — interleaved so that no sample is fed before an
    /// earlier-or-equal-decode-time sample on another track — then finishing
    /// reproduces the segment boundaries and bytes a whole-input drive
    /// produces.
    ///
    /// Anchor progress is measured by [`MediaClock`]: each anchor sample's own
    /// `duration` when that is a real, non-zero span, else the `dts` delta
    /// from the previous anchor sample. Requiring a real `duration` used to be
    /// enforced here with a hard error, which rejected a shipped path outright
    /// — [`StreamingFlvDemux`](crate::flv_stream::StreamingFlvDemux) derives
    /// `duration` as the forward delta between FLV tag timestamps, so an RTMP
    /// publish's first sample (and any two tags sharing a timestamp) carries
    /// `Some(0)`, which the *other* three segmenters silently stalled on.
    ///
    /// [`Stage::feed`]'s sample body, leaving any cut segment on
    /// [`ready`](Self::ready) rather than returning it.
    fn push_inner(&mut self, track_id: TrackId, sample: Sample) -> Result<()> {
        sample.require_no_key_group(track_id, "the TS HLS segmenter")?;
        let mut idx = self
            .tracks
            .iter()
            .position(|t| t.spec.track_id == track_id && !t.gone)
            .ok_or(Error::UnannouncedTrack { track: track_id })?;
        if self.tracks[idx].needs_rap {
            if !self.opens_segment(idx, &sample) {
                if self.cut_policy == SegmentCutPolicy::IdrOnly {
                    self.count_dropped(idx, &sample);
                }
                self.note_source(idx, &sample);
                return Ok(());
            }
            self.tracks[idx].needs_rap = false;
        }
        let leads = self.leads_from(idx, &sample);
        if !leads && !self.join_beside(idx, &sample) {
            return Ok(());
        }
        self.tracks[idx].started = true;
        if leads {
            self.hand_over(track_id, &sample)?;
            idx = self.anchor;
        }

        if self.awaiting_idr {
            if idx != self.anchor {
                return Ok(());
            }
            if !self.opens_segment(idx, &sample) {
                self.count_dropped(idx, &sample);
                return Ok(());
            }
            self.awaiting_idr = false;
            self.complete_deferred()?;
            if !self.tracks[self.anchor].pending.is_empty() {
                self.cut_segment(false)?;
            }
            if self.discontinuity_at_resync {
                self.pending_discontinuity = self.total_segments > 0;
                self.discontinuity_at_resync = false;
            }
            idx = self.anchor;
        }

        let target_ticks = if self.break_at_rap {
            0
        } else {
            self.closing_ticks()
        };
        if idx == self.anchor
            && is_cut_point(
                !self.tracks[self.anchor].pending.is_empty(),
                self.opens_segment(idx, &sample),
                self.segment_progress(),
                target_ticks,
            )
        {
            self.cut_or_defer()?;
            idx = self.anchor;
        }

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

        if idx == self.anchor {
            if self.origin_secs.is_none() {
                self.origin_secs = Some(timeline_origin_secs(
                    sample.timing.and_then(|t| t.dts()),
                    self.tracks[self.anchor].spec.timescale,
                ));
            }
        }
        self.note_source(idx, &sample);
        self.tracks[idx].push(sample);
        self.try_complete_deferred()
    }

    fn count_dropped(&mut self, idx: usize, sample: &Sample) {
        self.dropped_leading_aus += 1;
        let timescale = self.tracks[idx].spec.timescale;
        if let Some(wait) = self.idr_wait.as_mut()
            && wait.observe_dropped(sample, timescale)
        {
            self.idr_fallback_active = true;
        }
    }

    /// The anchor media after which the open segment closes. One that holds
    /// the end of a video track goes on past the target for the first
    /// random-access point of the video announced after it, so the change is
    /// one boundary; it waits for at most a target more, less what the anchor
    /// may be ahead of the video. Players refuse a playlist with a segment of
    /// more than twice its target duration.
    fn closing_ticks(&self) -> u64 {
        let awaits = self.tracks.iter().any(|t| t.needs_rap);
        if awaits && self.tracks.iter().any(StreamTrackState::is_closing_video) {
            let ahead = self.timings.catch_up_hold.as_secs_f64();
            self.target_ticks
                .saturating_mul(AWAITED_VIDEO_TARGETS)
                .saturating_sub(self.tracks[self.anchor].ticks(ahead))
                .max(self.target_ticks)
        } else {
            self.target_ticks
        }
    }

    /// Whether the track takes over as the anchor with this sample: a video
    /// track where none leads, or any track where the anchor is gone.
    fn leads_from(&self, idx: usize, sample: &Sample) -> bool {
        let (track, anchor) = (&self.tracks[idx], &self.tracks[self.anchor]);
        idx != self.anchor
            && is_anchor_capable(&track.spec.config)
            && (anchor.gone || (track.spec.config.is_video() && !anchor.spec.config.is_video()))
            && self.opens_segment(idx, sample)
    }

    /// Since when the track is on the timeline of `at`, a time on the source's
    /// clock.
    fn since(&self, idx: usize, at: f64) -> f64 {
        let hold = self.timings.catch_up_hold.as_secs_f64();
        match self.tracks[idx].source {
            Some((since, end)) if (at - end).abs() <= hold => since,
            _ => at,
        }
    }

    /// The other track whose end is nearest to `at` in the source, and how much
    /// later `at` is. Only a track on the same timeline counts: one whose media
    /// meets that of this track, however late one of the two is delivered. A
    /// track is not late but on another timeline when it starts before the end
    /// of the one it replaces: that time was played already.
    fn beside(&self, idx: usize, at: f64) -> Option<(usize, f64)> {
        let hold = self.timings.catch_up_hold.as_secs_f64();
        let gap = self.target.as_secs_f64().max(hold);
        let is_video = |t: &StreamTrackState| t.spec.config.is_video();
        let own_since = self.since(idx, at);
        let own_kind = is_video(&self.tracks[idx]);
        let replaced = self.tracks.iter().enumerate();
        let left = replaced
            .filter(|(other, t)| (t.gone && is_video(t) == own_kind) || *other == idx)
            .filter_map(|(_, t)| t.source.map(|(_, end)| end - hold))
            .filter(|left| at < *left)
            .fold(f64::INFINITY, f64::min);
        let others = self.tracks.iter().enumerate();
        others
            .filter(|(other, t)| *other != idx && t.started && t.is_media())
            .filter_map(|(other, t)| {
                let (since, end) = t.source?;
                let meets = own_since <= end + gap && at >= since - hold && end < left;
                meets.then_some((other, at - end))
            })
            .min_by(|(_, a), (_, b)| a.abs().total_cmp(&b.abs()))
    }

    /// Take note of where the source's clock has the track. One that joins is on
    /// the timeline of the others for as long as they are.
    fn note_source(&mut self, idx: usize, sample: &Sample) {
        let Some(at) = source_secs(sample, self.tracks[idx].spec.timescale) else {
            return;
        };
        let mut since = self.since(idx, at);
        if self.tracks[idx].joins
            && let Some((other, _)) = self.beside(idx, at)
            && let Some((others_since, _)) = self.tracks[other].source
        {
            since = since.min(others_since);
        }
        let lasts = sample.timing.and_then(|t| t.duration()).unwrap_or(0);
        let track = &mut self.tracks[idx];
        track.source = Some((since, at + track.secs(u64::from(lasts))));
    }

    /// Where a track that joins the others starts: as far from them as in the
    /// source, or where they end when it is on another timeline.
    fn joining_secs(&self, idx: usize, sample: &Sample) -> f64 {
        let track = &self.tracks[idx];
        if !track.joins {
            return track.end_secs();
        }
        let at = source_secs(sample, track.spec.timescale);
        let start = match at.and_then(|at| self.beside(idx, at)) {
            Some((other, apart)) => (self.tracks[other].end_secs() + apart).max(0.0),
            None => {
                let playing = self.tracks.iter().filter(|t| t.started && t.is_media());
                playing
                    .map(StreamTrackState::end_secs)
                    .fold(track.end_secs(), f64::max)
            }
        };
        track.secs(track.ticks(start))
    }

    /// The source's clock breaks: what the tracks have played is no longer on
    /// the timeline of what comes, so a time among it is not late.
    pub fn leave_timeline(&mut self) {
        for track in &mut self.tracks {
            track.source = None;
        }
    }

    /// Place the first sample of a track that joins. `false` for one that
    /// repeats time for which the track it replaces already gave media.
    fn join_beside(&mut self, idx: usize, sample: &Sample) -> bool {
        if !self.tracks[idx].joins {
            return true;
        }
        let at = self.joining_secs(idx, sample);
        self.note_source(idx, sample);
        let track = &mut self.tracks[idx];
        let (at, end) = (track.ticks(at), track.ticks(track.end_secs()));
        let lasts = sample.timing.and_then(|t| t.duration()).unwrap_or(0);
        if track.started && lasts > 0 && at.saturating_add(u64::from(lasts)) <= end {
            return false;
        }
        track.joins = false;
        let gap = at.saturating_sub(end);
        if !track.lengthen_last(gap) {
            track.skip(gap);
        }
        if idx == self.anchor {
            self.segment_mark = self.segment_mark.saturating_add(gap);
        }
        true
    }

    /// Close the open segment where the track delivers `sample`, and let it
    /// lead from there on.
    fn hand_over(&mut self, track_id: TrackId, sample: &Sample) -> Result<()> {
        self.complete_deferred()?;
        let known = |t: &StreamTrackState| t.spec.track_id == track_id && !t.gone;
        let idx = self
            .tracks
            .iter()
            .position(known)
            .ok_or(Error::UnannouncedTrack { track: track_id })?;
        let at = self.joining_secs(idx, sample);
        let closing = self.anchor;
        let opened = self.tracks[closing].secs(self.tracks[closing].base_decode);
        let holds = |t: &StreamTrackState| !t.waits && !t.pending.is_empty();
        let fresh = self.pending_discontinuity && !self.tracks.iter().any(|t| t.gone && holds(t));
        let anchor = &self.tracks[closing];
        let held = if anchor.gone {
            anchor.pending_ticks()
        } else {
            0
        };
        let closed_anchor_dur = anchor
            .ticks(at)
            .saturating_sub(anchor.base_decode)
            .max(held);

        self.lead(idx, 0);
        if let Some(source) = source_secs(sample, self.tracks[idx].spec.timescale) {
            self.origin_secs = Some(source - at);
        }
        let origin_secs = self.origin_secs.unwrap_or(0.0);
        let ends_here = |t: &StreamTrackState| t.gone || t.before(at, origin_secs).0 > 0;
        let closes = !fresh && self.tracks.iter().any(|t| holds(t) && ends_here(t));
        self.awaiting_idr = false;
        self.discontinuity_at_resync = false;
        self.break_at_rap = false;
        if closes {
            self.deferred_cut = Some(DeferredCut {
                anchor: closing,
                anchor_split: self.tracks[closing].pending.len(),
                closed_anchor_dur,
                next_start_secs: at,
                breaks: true,
                opens: Some(idx),
            });
        }
        self.join_beside(idx, sample);
        if closes {
            return self.try_complete_deferred();
        }
        if fresh {
            self.led_by_secs = (at - opened).max(0.0);
        }
        self.pending_discontinuity = self.total_segments > 0;
        self.settle_tracks(Some(idx));
        Ok(())
    }

    /// The anchor media the open segment has gathered, in the anchor's ticks.
    fn segment_progress(&self) -> u64 {
        self.tracks[self.anchor]
            .clock
            .position()
            .saturating_sub(self.segment_mark)
    }

    fn set_segment_progress(&mut self, progress: u64) {
        self.segment_mark = self.tracks[self.anchor]
            .clock
            .position()
            .saturating_sub(progress);
    }

    fn lead(&mut self, idx: usize, progress: u64) {
        self.anchor = idx;
        self.set_segment_progress(progress);
        self.target_ticks = target_ticks_for(self.target, self.tracks[idx].spec.timescale.get());
    }

    fn drop_track(&mut self, index: usize) -> StreamTrackState {
        let shift = |at: &mut usize| *at -= usize::from(index < *at);
        shift(&mut self.anchor);
        if let Some(cut) = self.deferred_cut.as_mut() {
            shift(&mut cut.anchor);
            cut.opens.iter_mut().for_each(shift);
        }
        self.tracks.remove(index)
    }

    /// At a segment boundary: let go of the tracks that are gone, and take in
    /// the ones that waited; `opens` leads the segment that starts here.
    /// Returns whether the segment carries other tracks than the last one.
    fn settle_tracks(&mut self, opens: Option<usize>) -> bool {
        let mut changed = false;
        for (index, track) in self.tracks.iter_mut().enumerate() {
            if track.waits && (!track.needs_rap || opens == Some(index)) {
                track.waits = false;
                changed = true;
            }
        }
        let live = self.tracks.iter().any(|t| !t.gone);
        for index in (0..self.tracks.len()).rev() {
            if live && self.tracks[index].gone && index != self.anchor {
                let gone = self.drop_track(index);
                self.hls_state.retire(gone.spec);
                changed = true;
            }
        }
        for track in self.tracks.iter().filter(|t| !t.waits) {
            self.hls_state.succeed(&track.spec);
        }
        changed
    }

    /// Say that the track has no media for `ticks` of its timescale after the
    /// last sample fed: its next sample decodes that much later, so a track
    /// that lost media stays in step with the others. A gap in the anchor
    /// counts towards the segment's duration.
    ///
    /// # Errors
    /// [`Error::UnannouncedTrack`] when `track_id` is not one of the
    /// segmenter's tracks, or a failure to close the open segment, which a gap
    /// longer than a sample duration can state needs.
    pub fn leave_gap(&mut self, track_id: TrackId, ticks: u64) -> Result<()> {
        let live = |t: &StreamTrackState| t.spec.track_id == track_id && !t.gone;
        let unannounced = Error::UnannouncedTrack { track: track_id };
        let idx = self.tracks.iter().position(live);
        let mut idx = idx.ok_or(unannounced.clone())?;
        if !self.tracks[idx].lengthen_last(ticks) {
            if !self.tracks[idx].pending.is_empty() {
                self.flush_inner()?;
                idx = self.tracks.iter().position(live).ok_or(unannounced)?;
            }
            self.tracks[idx].skip(ticks);
        }
        Ok(())
    }

    /// Cut now, or hold the cut while an audio track still lags the boundary
    /// ([`DeferredCut`]).
    fn cut_or_defer(&mut self) -> Result<()> {
        let breaks = core::mem::take(&mut self.break_at_rap);
        self.complete_deferred()?;
        let anchor = self.anchor;
        if self.tracks[anchor].pending.is_empty() {
            self.pending_discontinuity |= breaks;
            return Ok(());
        }
        self.break_at_rap = breaks;
        let anchor_scale = self.tracks[anchor].spec.timescale.get() as u64;
        let progress = self.segment_progress();
        let next_start_ticks = self.tracks[anchor].base_decode + progress;
        let next_start_secs = next_start_ticks as f64 / anchor_scale as f64;
        let cut = DeferredCut {
            anchor,
            anchor_split: self.tracks[anchor].pending.len(),
            closed_anchor_dur: progress,
            next_start_secs,
            breaks: self.break_at_rap,
            opens: None,
        };
        if !self.audio_lags(&cut) {
            return self.cut_segment(false);
        }
        self.break_at_rap = false;
        self.deferred_cut = Some(cut);
        self.set_segment_progress(0);
        Ok(())
    }

    fn complete_deferred(&mut self) -> Result<()> {
        match self.deferred_cut.take() {
            Some(cut) => self.cut_segment_with(false, Some(cut)),
            None => Ok(()),
        }
    }

    fn try_complete_deferred(&mut self) -> Result<()> {
        let Some(cut) = self.deferred_cut else {
            return Ok(());
        };
        let scale = self.tracks[self.anchor].spec.timescale.get() as u64;
        let hold_ticks = self
            .timings
            .catch_up_hold
            .as_nanos()
            .saturating_mul(u128::from(scale))
            / u128::from(broadcast_core::units::NANOS_PER_SEC);
        let waited_out = u128::from(self.segment_progress()) >= hold_ticks;
        if waited_out || !self.audio_lags(&cut) {
            self.complete_deferred()?;
        }
        Ok(())
    }

    /// Whether some audio track that has delivered media holds none at or
    /// past the boundary, so cutting there would close its segment short.
    fn audio_lags(&self, cut: &DeferredCut) -> bool {
        let origin_secs = self.origin_secs.unwrap_or(0.0);
        self.tracks.iter().enumerate().any(|(i, t)| {
            let closes_itself = i == cut.anchor && cut.opens.is_none();
            if closes_itself
                || t.gone
                || t.waits
                || t.spec.config.audio_sample_rate().is_none()
                || (t.base_decode == 0 && t.pending.is_empty())
            {
                return false;
            }
            t.before(cut.next_start_secs, origin_secs).0 == t.pending.len()
        })
    }

    /// Close the unit being built now: cut every track's pending samples into
    /// one segment without marking the segmenter finished, so the playlist
    /// keeps its live form.
    fn flush_inner(&mut self) -> Result<()> {
        self.complete_deferred()?;
        while self.tracks.iter().any(|t| !t.pending.is_empty()) {
            if self
                .tracks
                .iter()
                .any(|t| !t.waits && !t.pending.is_empty())
            {
                self.cut_segment(true)?;
            } else {
                let changed = self.settle_tracks(None);
                self.pending_discontinuity |= changed && self.total_segments > 0;
            }
        }
        Ok(())
    }

    /// Finalize the trailing partial segment (call once at end-of-stream),
    /// leaving it on [`ready`](Self::ready) for [`Stage::poll`]. Every track's
    /// remaining pending samples are flushed into this one final segment
    /// regardless of decode time, and the segmenter is marked finished so
    /// [`Self::playlist`] appends `#EXT-X-ENDLIST`.
    fn finish_inner(&mut self) -> Result<()> {
        self.finished = true;
        self.flush_inner()
    }

    /// Mark the *next* segment cut as a media-timeline discontinuity
    /// (RFC 8216 §4.3.2.3) — call this when the caller detects a PID/PCR
    /// reset in the live source (e.g. an upstream PMT/PCR-PID change)
    /// between one push and the next.
    ///
    /// Under [`SegmentCutPolicy::IdrOnly`] the segmenter additionally drops
    /// samples until the anchor's next IDR, closes the pre-gap segment there,
    /// and flags the segment that IDR opens as discontinuous.
    pub fn mark_discontinuity(&mut self) {
        if self.cut_policy == SegmentCutPolicy::IdrOnly {
            self.awaiting_idr = true;
            self.discontinuity_at_resync = true;
        } else {
            self.mark_open_segment();
        }
    }

    /// Mark the segment being built, unless a break is about to close it and
    /// mark the next one.
    fn mark_open_segment(&mut self) {
        if self.break_at_rap {
            return;
        }
        self.marked_midway |=
            !self.pending_discontinuity && !self.tracks[self.anchor].pending.is_empty();
        self.pending_discontinuity = true;
    }

    /// Register a track after construction (issue #624).
    ///
    /// A live [`StreamingTsDemux`](crate::ts_demux::StreamingTsDemux) resolves
    /// tracks incrementally — `DemuxEvent::TrackAdded` for one track can land
    /// after a segmenter has already been built and has already cut segments
    /// from an earlier-resolving track (e.g. video resolves and cuts a
    /// segment before audio's first frame parses). `add_track` lets that
    /// track join the segmenter mid-stream instead of forcing a rebuild that
    /// would silently drop it. Segments cut *before* `add_track` simply have
    /// no PES data for this track (spec-legal: a PMT may declare a track with
    /// zero samples in a given segment); every segment cut *after*
    /// `add_track` carries it correctly in both the PMT and the PES.
    ///
    /// # Anchor recomputation
    ///
    /// The anchor (the track whose access points cut the segments, normally
    /// "first video, else first track": `choose_anchor`) stays the one it is
    /// while it is a video track. Without a video track the new one takes over
    /// when it is video: at once while nothing is cut or buffered, else with
    /// its first random-access point, which closes the open segment. What the
    /// new track delivers before that point is dropped, and until then the
    /// segments are cut on the anchor there is.
    ///
    /// # Where the track starts
    ///
    /// A track that joins others that already play starts as far from them as
    /// in the source.
    ///
    /// # PMT version and discontinuity
    ///
    /// Once any segment has been cut, the track set the stream carries
    /// changes, so the next segment's PMT is written with `version_number`
    /// incremented modulo 32 (ISO/IEC 13818-1 §2.4.4.9; issue #1699) and that
    /// segment is flagged discontinuous, because RFC 8216bis §4.4.4.3 requires
    /// `#EXT-X-DISCONTINUITY` when the number, type or identifiers of tracks
    /// change.
    ///
    /// # Errors
    /// [`Error::DuplicateTrack`] if `spec.track_id` collides with an existing
    /// track.
    pub fn add_track(&mut self, spec: TrackSpec) -> Result<()> {
        let known = |t: &StreamTrackState| t.spec.track_id == spec.track_id;
        if self.tracks.iter().any(|t| known(t) && !t.gone) {
            return Err(Error::DuplicateTrack {
                track: spec.track_id,
            });
        }
        let codec = |spec: &TrackSpec| core::mem::discriminant(&spec.config);
        let is_back = |t: &StreamTrackState| known(t) && codec(&t.spec) == codec(&spec);
        if let Some(back) = self.tracks.iter().position(is_back) {
            return self.bring_back(back, spec);
        }
        let policy = self.hls_state.pid_policy;
        let takes_over = |t: &StreamTrackState| t.gone && is_same_stream(&t.spec, &spec, policy);
        if let Some(gone) = self.tracks.iter().position(takes_over)
            && !spec.config.is_video()
        {
            return self.bring_back(gone, spec);
        }

        let nothing_cut_or_buffered =
            self.total_segments == 0 && self.tracks.iter().all(|t| t.pending.is_empty());
        let current_anchor_is_video = self.tracks[self.anchor].spec.config.is_video();
        let new_is_video = spec.config.is_video();

        let new_index = self.tracks.len();
        let anchor_gone = self.tracks[self.anchor].gone;
        let changes = self.tracks.iter().any(|t| t.gone);
        let mut track = StreamTrackState::new(spec);
        track.joins = self.tracks.iter().any(|t| t.started);
        track.needs_rap = track.joins && new_is_video && (anchor_gone || !current_anchor_is_video);
        track.waits = track.needs_rap || (track.joins && changes);
        let waits = track.waits;
        self.tracks.push(track);

        if !waits {
            self.hls_state.succeed(&self.tracks[new_index].spec);
        }
        if waits && !new_is_video {
            self.break_at_next_segment();
        } else if !waits && self.total_segments > 0 {
            self.mark_open_segment();
        }

        if nothing_cut_or_buffered && new_is_video && !current_anchor_is_video && !waits {
            self.lead(new_index, self.segment_progress());
        }

        Ok(())
    }

    /// The tracks the source has, in announcement order.
    pub fn tracks(&self) -> impl Iterator<Item = &TrackSpec> {
        self.tracks.iter().filter(|t| !t.gone).map(|t| &t.spec)
    }

    /// Whether a video track that joined has yet to deliver the random-access
    /// point it starts with.
    pub fn awaits_video(&self) -> bool {
        self.tracks.iter().any(|t| t.needs_rap)
    }

    /// The source no longer has the track: what it delivered goes out with the
    /// open segment, and the next segment, marked discontinuous, no longer
    /// carries it.
    ///
    /// When the track is the anchor, segments go on without it: on the audio,
    /// until a video track announced with [`Self::add_track`] delivers its
    /// first random-access point. That point closes the open segment and
    /// opens the next one, so that a replaced video track is one
    /// discontinuity.
    ///
    /// # Errors
    /// [`Error::UnannouncedTrack`] when the segmenter has no such track.
    pub fn remove_track(&mut self, track_id: TrackId) -> Result<()> {
        let index = self
            .tracks
            .iter()
            .position(|t| t.spec.track_id == track_id && !t.gone)
            .ok_or(Error::UnannouncedTrack { track: track_id })?;
        if self.tracks[index].waits && index != self.anchor {
            self.drop_track(index);
            return Ok(());
        }
        self.tracks[index].gone = true;
        self.tracks[index].needs_rap = false;
        if index != self.anchor {
            return Ok(());
        }
        let stays = |t: &StreamTrackState| {
            !t.gone && !t.waits && t.started && is_anchor_capable(&t.spec.config)
        };
        let next = self
            .tracks
            .iter()
            .enumerate()
            .filter(|(_, t)| stays(t) && !t.spec.config.is_video())
            .min_by_key(|(index, t)| (MediaPreference::of(&t.spec.config), *index));
        if let Some((next, track)) = next {
            let carried = if self.deferred_cut.is_some() {
                0
            } else {
                track.pending_ticks()
            };
            self.lead(next, carried);
        }
        Ok(())
    }

    /// A track that is gone goes on as `spec`: the same one again, or one that
    /// carries the same stream under another id.
    fn bring_back(&mut self, index: usize, spec: TrackSpec) -> Result<()> {
        let track = &mut self.tracks[index];
        track.gone = false;
        track.joins = track.started;
        track.needs_rap = track.started && spec.config.is_video();
        let replaced = core::mem::replace(&mut track.spec.track_id, spec.track_id);
        if replaced != spec.track_id {
            self.hls_state.rename(replaced, spec.track_id);
        }
        let started = track.started;
        let video_changes = |t: &StreamTrackState| t.needs_rap || t.is_closing_video();
        if started && !self.tracks.iter().any(video_changes) {
            self.break_at_next_segment();
        }
        self.update_track(spec).map(|_| ())
    }

    /// Close the open segment at the anchor's next random-access point and
    /// mark the one after it.
    fn break_at_next_segment(&mut self) {
        if !self.tracks[self.anchor].pending.is_empty() {
            self.break_at_rap = true;
        } else if self.total_segments > 0 {
            self.pending_discontinuity = true;
        }
    }

    /// Update an existing track's spec mid-stream (issue #1425; RFC 8216
    /// section 4.3.4.3, Apple HLS Authoring Spec 2.11 / 8.14).
    ///
    /// Arms a discontinuity only when audio `sample_rate`, `channel_count` or
    /// the AAC AudioSpecificConfig bytes change, or the video `timescale` or
    /// `display` changes. SPS or bitrate-only changes do not. The stored spec
    /// is always refreshed. Another codec is another track under the same id:
    /// the open segment takes the rest of the old one, and the next carries the
    /// new one ([`Self::remove_track`], [`Self::add_track`]).
    ///
    /// An unknown `track_id` returns [`UpdateTrackOutcome::Unknown`]; use
    /// [`Self::add_track`] for a new track.
    pub fn update_track(&mut self, spec: TrackSpec) -> Result<UpdateTrackOutcome> {
        let Some(idx) = self
            .tracks
            .iter()
            .position(|t| t.spec.track_id == spec.track_id && !t.gone)
        else {
            return Ok(UpdateTrackOutcome::Unknown);
        };

        let old = &self.tracks[idx].spec;
        let codec = |spec: &TrackSpec| core::mem::discriminant(&spec.config);
        if self.tracks[idx].started && codec(old) != codec(&spec) {
            self.remove_track(spec.track_id)?;
            self.add_track(spec)?;
            return Ok(UpdateTrackOutcome::Changed);
        }

        let discontinuity = old.timescale != spec.timescale
            || old.display != spec.display
            || audio_discontinuity_trigger(&old.config, &spec.config);

        let old_timescale = self.tracks[idx].spec.timescale;
        self.tracks[idx].spec = spec;
        if discontinuity {
            if idx == self.anchor && self.tracks[idx].spec.timescale != old_timescale {
                self.target_ticks =
                    target_ticks_for(self.target, self.tracks[self.anchor].spec.timescale.get());
            }
            self.mark_discontinuity();
            Ok(UpdateTrackOutcome::Changed)
        } else {
            Ok(UpdateTrackOutcome::Unchanged)
        }
    }

    /// The current rolling media playlist: at most [`window`](Self::new)
    /// segments (the most recently cut), with `#EXT-X-MEDIA-SEQUENCE`
    /// advanced past every segment that has rolled out of the window and
    /// `#EXT-X-DISCONTINUITY-SEQUENCE` incremented once per discontinuous
    /// segment that has rolled *off* the window. RFC 8216 §6.2.1 defines a
    /// segment's Discontinuity Sequence Number as this header value plus the
    /// number of `#EXT-X-DISCONTINUITY` tags still visible in the current
    /// playlist preceding that segment's URI — so a discontinuous segment's
    /// own inline tag (rendered while it is still in the window) already
    /// accounts for its own boundary, and the header must only advance once
    /// that segment (and its tag) is gone, or every segment sharing the
    /// window with it would have its Discontinuity Sequence Number
    /// double-counted. No `#EXT-X-ENDLIST` until [`Stage::finish`] has been
    /// called.
    pub fn playlist(&self) -> crate::Result<String> {
        let segments: Vec<MediaSegment> = self
            .window_segments
            .iter()
            .map(|e| MediaSegment {
                uri: e.uri.clone(),
                duration: e.duration,
                discontinuous: e.discontinuous,
                parts: vec![],
                ..Default::default()
            })
            .collect();

        let msn = broadcast_hls::MediaSequence::new(
            self.total_segments - self.window_segments.len() as u64,
        );

        Ok(MediaPlaylist {
            version: self.version,
            target_duration: self.target_duration.max(1),
            msn,
            discontinuity_sequence: self.discontinuity_sequence,
            segments,
            endlist: self.finished,
            extra_tags: vec![],
            low_latency: None,
            iframes_only: false,
            open_segment: None,
            ..Default::default()
        }
        .to_m3u8()?)
    }

    /// Cut samples into one `.ts` segment.
    ///
    /// When `final_cut` is `false` (a keyframe-triggered cut from
    /// a sample feed), the anchor's whole pending buffer closes out, and a
    /// non-anchor track's samples that decode-start at or after the new
    /// segment's start time stay pending for the next segment — the
    /// time-based split for non-anchor tracks. When `final_cut` is `true`
    /// (from [`Stage::finish`] or [`Stage::feed`]'s flush), every track's
    /// entire pending buffer is flushed regardless of decode time, so the
    /// trailing tail of every track lands in the closing segment.
    ///
    /// The cut segment is pushed onto [`ready`](Self::ready), the single queue
    /// both the inherent API and [`Stage::poll`] drain.
    fn cut_segment(&mut self, final_cut: bool) -> Result<()> {
        self.cut_segment_with(final_cut, None)
    }

    fn cut_segment_with(&mut self, final_cut: bool, deferred: Option<DeferredCut>) -> Result<()> {
        let closed_anchor_dur =
            deferred.map_or_else(|| self.segment_progress(), |d| d.closed_anchor_dur);
        let anchor = deferred.map_or(self.anchor, |d| d.anchor);
        let opens = deferred.and_then(|d| d.opens);
        let anchor_scale = self.tracks[anchor].spec.timescale.get() as u64;
        let origin_secs = self.origin_secs.unwrap_or(0.0);
        // The new segment's start time = this track's cumulative decode time
        // so far (already-flushed ticks + the pending anchor buffer) — the
        // The segment's start time: cumulative decode ticks so far.
        let next_start_ticks = self.tracks[anchor].base_decode + closed_anchor_dur;
        let next_start_secs = match deferred {
            Some(cut) if opens.is_some() => cut.next_start_secs,
            _ => next_start_ticks as f64 / anchor_scale as f64,
        };

        // Per-track split point: everything pending for the anchor (and for
        // every track on the final cut); time-partitioned for non-anchor
        // tracks on a regular keyframe-triggered cut.
        let split_at: Vec<usize> = self
            .tracks
            .iter()
            .enumerate()
            .map(|(i, t)| {
                if t.waits {
                    return 0;
                }
                if final_cut || t.gone {
                    return t.pending.len();
                }
                if i == anchor && opens.is_none() {
                    return deferred.map_or(t.pending.len(), |d| d.anchor_split);
                }
                t.before(next_start_secs, origin_secs).0
            })
            .collect();

        // The mux reads each track's spec for PID/stream_type planning; the
        // samples are passed separately as borrowed slices below.
        let carried = || self.tracks.iter().zip(&split_at).filter(|(t, _)| !t.waits);
        let mux_specs: Vec<TrackSpec> = carried().map(|(t, _)| t.spec.clone()).collect();
        let sample_slices: Vec<&[Sample]> = carried().map(|(t, &n)| &t.pending[..n]).collect();
        let base_dts: Vec<u64> = carried().map(|(t, _)| t.base_decode).collect();
        let (bytes, breaks) = mux_tracks_at_continuing(
            &mux_specs,
            &sample_slices,
            &base_dts,
            &mut self.continuity,
            &mut self.hls_state,
            self.timings.max_pcr_fill,
        )?;
        if breaks > 0 {
            self.pcr_gap_breaks = self.pcr_gap_breaks.saturating_add(breaks);
            self.damage = Some(
                Damage::new(DamageKind::LimitReached, Severity::Degraded, PCR_GAP_DAMAGE)
                    .with_location(
                        DamageLocation::new()
                            .with_track(self.tracks[anchor].spec.track_id)
                            .with_ordinal(self.pcr_gap_breaks),
                    ),
            );
        }

        self.marked_midway = false;
        let discontinuous = self.pending_discontinuity;
        self.pending_discontinuity = match deferred {
            Some(cut) => cut.breaks,
            None => core::mem::take(&mut self.break_at_rap),
        };

        // Drop the flushed prefix of each track's pending buffer and advance
        // its base_decode past it.
        let mut parts = Vec::with_capacity(self.tracks.len());
        for (t, &n) in self.tracks.iter_mut().zip(&split_at) {
            if n > 0 {
                parts.push(TrackPart {
                    track: t.spec.track_id,
                    start: t.base_decode,
                    duration: t.ticks_to(n),
                    timescale: t.spec.timescale.get(),
                    bytes: t.pending[..n]
                        .iter()
                        .map(|s| u64::try_from(s.data.len()).unwrap_or(u64::MAX))
                        .sum(),
                    samples: u32::try_from(n).unwrap_or(u32::MAX),
                });
            }
            t.drain(n);
        }
        if deferred.is_none() {
            self.set_segment_progress(0);
        } else if self.anchor != anchor {
            self.set_segment_progress(self.tracks[self.anchor].pending_ticks());
        }

        let led_by_ticks = self.tracks[anchor].ticks(core::mem::take(&mut self.led_by_secs));
        let spans: Vec<(MediaPreference, u64)> = self
            .tracks
            .iter()
            .map(|t| {
                let span = if t.spec.track_id == self.tracks[anchor].spec.track_id {
                    closed_anchor_dur + led_by_ticks
                } else {
                    parts
                        .iter()
                        .find(|part| part.track == t.spec.track_id)
                        .map_or(0, |part| part.duration)
                };
                (MediaPreference::of(&t.spec.config), span)
            })
            .collect();
        let stating = stating_track(Some(anchor), &spans).unwrap_or(anchor);
        let stated_spec = &self.tracks[stating].spec;
        let stated_track = stated_spec.track_id;
        let stated_scale = stated_spec.timescale;
        let stated_ticks = spans[stating].1;
        let stated_start = parts
            .iter()
            .find(|part| part.track == stated_track)
            .map_or(next_start_ticks, |part| part.start);
        let (duration, ceil_secs) = segment_duration(stated_ticks, stated_scale);
        if ceil_secs > self.target_duration {
            self.target_duration = ceil_secs;
        }

        let sequence = self.total_segments;
        let uri = format!("{}{}.ts", self.uri_prefix, sequence);
        self.window_segments.push_back(WindowEntry {
            uri: uri.clone(),
            // A `Duration` is always finite and non-negative.
            duration: DecimalSeconds::from_duration(duration),
            discontinuous,
        });
        self.total_segments += 1;
        while self.window_segments.len() > self.window {
            if let Some(dropped) = self.window_segments.pop_front()
                && dropped.discontinuous
            {
                self.discontinuity_sequence += 1;
            }
        }

        let summary = SegmentSummary {
            track: stated_track,
            sequence,
            start: stated_start,
            duration: stated_ticks,
            timescale: stated_scale.get(),
            bytes: u64::try_from(bytes.len()).unwrap_or(u64::MAX),
            independent: true,
            discontinuous,
        };
        self.pending_discontinuity |= self.settle_tracks(opens);
        self.ready
            .push_back(MuxOutput::Segment(Box::new(SegmentOut {
                bytes: bytes.into(),
                summary,
                tracks: parts,
            })));
        Ok(())
    }
}

/// [`Stage`] adoption (media plane step 2e-2 / Phase 4): the segmenter takes
/// the muxer vocabulary — a track announcement or update, one sample, a
/// timeline discontinuity or an explicit flush — and emits
/// [`MuxOutput::Segment`] per cut (a filled [`SegmentSummary`] plus the
/// segment's bytes).
///
/// Every cut lands on the private `ready` queue [`poll`](Stage::poll) drains
/// and *only* there (issue R2), so a segment is retrievable exactly once.
impl Stage for StreamingTsHlsSegmenter {
    type In<'a> = MuxInput;
    type Out = MuxOutput;
    type Error = Error;

    fn feed(&mut self, input: MuxInput, _now: Instant) -> Result<()> {
        input.require_clear("TS HLS")?;
        match input {
            MuxInput::Track(spec) => {
                let spec = *spec;
                if self.tracks().any(|t| t.track_id == spec.track_id) {
                    self.update_track(spec).map(|_| ())
                } else {
                    self.add_track(spec)
                }
            }
            MuxInput::TrackRemoved { track } => self.remove_track(track),
            MuxInput::Sample { track, sample } => self.push_inner(track, sample),
            MuxInput::Discontinuity { track } => {
                self.leave_timeline();
                if core::mem::take(&mut self.marked_midway) {
                    self.pending_discontinuity = false;
                }
                let anchor = &self.tracks[self.anchor];
                let follows_anchor = track.is_some_and(|t| t != anchor.spec.track_id);
                if self.cut_policy == SegmentCutPolicy::IdrOnly || anchor.pending.is_empty() {
                    self.mark_discontinuity();
                } else if !(follows_anchor
                    && (self.pending_discontinuity || self.deferred_cut.is_some_and(|c| c.breaks)))
                {
                    self.break_at_rap = true;
                }
                Ok(())
            }
            MuxInput::Flush => self.flush_inner(),
        }
    }

    fn poll(&mut self) -> Option<Self::Out> {
        self.ready.pop_front()
    }

    fn finish(&mut self) -> Result<()> {
        self.finish_inner()
    }

    /// `saturated` once any track holds the caller's [`PendingLimits`]
    /// un-cut samples — the same bound (and reasoning) as
    /// [`Segmenter`](crate::segmenter::Segmenter)'s: past it
    /// [`feed`](Stage::feed) errors rather than buffering a stream that never
    /// produces the sync sample a `.ts` segment must open on.
    fn demand(&self) -> Demand {
        Demand::saturated_if(
            self.tracks
                .iter()
                .any(|t| t.pending.saturated(&self.pending_limits)),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_timings() -> TsHlsTimings {
        TsHlsTimings {
            max_pcr_fill: test_harness::limits::ts_max_pcr_fill(),
            catch_up_hold: Duration::from_secs(1),
        }
    }
    use crate::pipeline::{CodecConfig, DataCarriage, DataIdentity};

    fn feed_sample(seg: &mut StreamingTsHlsSegmenter, track: TrackId, sample: Sample) {
        Stage::feed(seg, MuxInput::Sample { track, sample }, Instant::ZERO).expect("feed sample");
    }

    fn drain_segments(seg: &mut StreamingTsHlsSegmenter) -> Vec<SegmentOut> {
        let mut out = Vec::new();
        while let Some(item) = Stage::poll(seg) {
            if let MuxOutput::Segment(segment) = item {
                out.push(*segment);
            }
        }
        out
    }

    const BREAK_SCALE: u32 = 1000;

    fn break_segmenter(tracks: u32, policy: SegmentCutPolicy) -> StreamingTsHlsSegmenter {
        StreamingTsHlsSegmenter::new(
            (1..=tracks)
                .map(|id| aac_track(TrackId::new(id), BREAK_SCALE))
                .collect(),
            Duration::from_secs(10),
            8,
            crate::segmenter::test_pending_limits(),
            TsHlsTimings {
                catch_up_hold: Duration::from_secs(3),
                ..test_timings()
            },
        )
        .expect("segmenter")
        .with_cut_policy(policy)
    }

    /// One-second samples of `track` at `seconds`; a negative one is not a
    /// random-access point.
    fn feed_seconds(seg: &mut StreamingTsHlsSegmenter, track: u32, seconds: &[i64]) {
        for second in seconds {
            let at = Some(second.abs() * i64::from(BREAK_SCALE));
            let sample = Sample::new(vec![0; 8], at, at, Some(BREAK_SCALE), *second >= 0);
            feed_sample(seg, TrackId::new(track), sample.expect("timing"));
        }
    }

    fn feed_break(seg: &mut StreamingTsHlsSegmenter, track: Option<u32>) {
        let track = track.map(TrackId::new);
        Stage::feed(seg, MuxInput::Discontinuity { track }, Instant::ZERO).expect("a break");
    }

    /// The seconds each segment lasts and whether it is marked.
    fn finish_cuts(mut seg: StreamingTsHlsSegmenter) -> Vec<(u64, bool)> {
        Stage::finish(&mut seg).expect("finish");
        drain_segments(&mut seg)
            .iter()
            .map(|s| {
                let seconds = s.summary.duration / u64::from(BREAK_SCALE);
                (seconds, s.summary.discontinuous)
            })
            .collect()
    }

    #[test]
    fn a_break_closes_the_segment_before_it_and_marks_the_one_after() {
        let mut seg = break_segmenter(1, SegmentCutPolicy::AnyRap);
        feed_seconds(&mut seg, 1, &[50, 51]);
        feed_break(&mut seg, None);
        feed_seconds(&mut seg, 1, &[0, 1, 2]);
        assert_eq!(finish_cuts(seg), [(2, false), (3, true)]);
    }

    /// A segment has to start with a picture that decodes on its own, so what
    /// follows a break in the middle of a group stays with what was before it.
    #[test]
    fn a_break_between_random_access_points_is_marked_at_the_next_one() {
        let mut seg = break_segmenter(1, SegmentCutPolicy::AnyRap);
        feed_seconds(&mut seg, 1, &[50, 51]);
        feed_break(&mut seg, None);
        feed_seconds(&mut seg, 1, &[-1, -2, 3, 4]);
        assert_eq!(finish_cuts(seg), [(4, false), (2, true)]);
    }

    #[test]
    fn two_breaks_are_two_marks() {
        let mut seg = break_segmenter(1, SegmentCutPolicy::AnyRap);
        feed_seconds(&mut seg, 1, &[50, 51]);
        feed_break(&mut seg, None);
        feed_seconds(&mut seg, 1, &[0]);
        feed_break(&mut seg, None);
        feed_seconds(&mut seg, 1, &[90, 91]);
        assert_eq!(finish_cuts(seg), [(2, false), (1, true), (2, true)]);
    }

    /// Each track reports the one break for itself.
    #[test]
    fn a_break_told_for_each_track_is_one_mark() {
        for told in [[1, 2], [2, 1]] {
            let mut seg = break_segmenter(2, SegmentCutPolicy::AnyRap);
            for track in [1, 2] {
                feed_seconds(&mut seg, track, &[50, 51]);
            }
            for track in told {
                feed_break(&mut seg, Some(track));
                feed_seconds(&mut seg, track, &[0, 1, 2]);
            }
            feed_seconds(&mut seg, 1, &[3, 4]);
            let cuts = finish_cuts(seg);
            assert_eq!(cuts.iter().filter(|c| c.1).count(), 1, "{told:?}: {cuts:?}");
        }
    }

    /// The closing segment waits for its audio, and the mark for the segment.
    #[test]
    fn audio_that_lags_a_break_stays_in_the_segment_it_belongs_to() {
        let mut seg = break_segmenter(2, SegmentCutPolicy::AnyRap);
        feed_seconds(&mut seg, 1, &[50, 51]);
        feed_seconds(&mut seg, 2, &[50]);
        feed_break(&mut seg, None);
        feed_seconds(&mut seg, 1, &[0]);
        assert!(
            drain_segments(&mut seg).is_empty(),
            "audio is a second short"
        );
        feed_seconds(&mut seg, 2, &[51, 0]);
        let closed = drain_segments(&mut seg);
        assert_eq!(closed.len(), 1);
        assert!(!closed[0].summary.discontinuous);
        assert_eq!(
            closed[0]
                .tracks
                .iter()
                .map(|t| t.samples)
                .collect::<Vec<_>>(),
            [2, 2]
        );
        assert_eq!(finish_cuts(seg), [(1, true)]);
    }

    /// A programme that gets a new track where its timeline breaks has one
    /// mark for both; without a break the track keeps its own.
    #[test]
    fn a_new_track_at_a_break_is_one_mark() {
        for (track_first, breaks, expect) in [
            (true, false, vec![(3, false), (3, true)]),
            (true, true, vec![(3, false), (2, false), (1, true)]),
            (false, true, vec![(3, false), (2, false), (1, true)]),
        ] {
            let mut seg = break_segmenter(1, SegmentCutPolicy::AnyRap);
            feed_seconds(&mut seg, 1, &[50, -51, -52]);
            Stage::feed(&mut seg, MuxInput::Flush, Instant::ZERO).expect("flush");
            feed_seconds(&mut seg, 1, &[53, -54]);
            if breaks && !track_first {
                feed_break(&mut seg, None);
            }
            seg.add_track(aac_track(TrackId::new(9), BREAK_SCALE))
                .expect("a new track");
            if breaks && track_first {
                feed_break(&mut seg, None);
            }
            feed_seconds(&mut seg, 1, &[if breaks { 0 } else { -55 }]);
            assert_eq!(finish_cuts(seg), expect, "{track_first} {breaks}");
        }
    }

    #[test]
    fn a_zero_target_duration_is_refused_and_a_fraction_of_a_second_is_kept() {
        const AUDIO_ID: u32 = 1;
        const TIMESCALE: u32 = 1000;
        let make = |target| {
            StreamingTsHlsSegmenter::new(
                vec![aac_track(TrackId::new(AUDIO_ID), TIMESCALE)],
                target,
                1,
                crate::segmenter::test_pending_limits(),
                test_timings(),
            )
        };
        assert!(matches!(
            make(core::time::Duration::ZERO),
            Err(Error::InvalidConfig { .. })
        ));
        let seg = make(core::time::Duration::from_millis(1500)).expect("a 1.5 s target");
        assert_eq!(seg.target_ticks, u64::from(TIMESCALE) * 3 / 2);
    }

    #[test]
    fn cut_point_needs_pending_media_a_sync_sample_and_the_target() {
        // The cut rule every segmenter shares: a sync sample past the target,
        // with media already buffered for the segment it closes.
        assert!(is_cut_point(true, true, 2, 2), "sync at the target cuts");
        assert!(is_cut_point(true, true, 3, 2), "sync past the target cuts");
        assert!(
            !is_cut_point(true, true, 1, 2),
            "a sync sample before the target does not cut"
        );
        assert!(
            !is_cut_point(false, true, 1000, 1),
            "the first sample opens a segment, it never closes one"
        );
        assert!(
            !is_cut_point(true, false, 1000, 1),
            "a non-sync sample never opens a segment"
        );
    }

    // ── Issue B9: a section-carried anchor must not stall the segmenter ────
    //
    // A section-carried track (e.g. SCTE-35 `splice_info_section`, carried
    // directly on its own PID with no PES header — ISO/IEC 13818-1 §2.4.4)
    // always has `duration: None` (media plane step 2c: never fabricated).
    // Before this fix, `choose_anchor` fell back to track index 0 whenever
    // no video track was present, so a track set like "SCTE-35 first, audio
    // second" picked the SCTE-35 track as the anchor: its buffered duration
    // could never advance, `push` never returned a segment, and every
    // track's `pending` buffer grew without bound.

    use isobmff::mp4esds::{
        DecoderConfigDescriptor, DecoderSpecificInfo, ESDescriptor, EsdsBox, SLConfigDescriptor,
    };

    use test_harness::values::timescale;
    fn dummy_esds() -> EsdsBox {
        EsdsBox::new(ESDescriptor::new(
            1,
            0,
            Some(DecoderConfigDescriptor::new(
                0x40,
                0x05,
                false,
                0,
                0,
                0,
                Some(DecoderSpecificInfo::new(vec![0x12, 0x10])),
            )),
            Some(SLConfigDescriptor::predefined_two()),
        ))
    }

    /// A section-carried SCTE-35 track spec (ISO/IEC 13818-1 Table 2-34
    /// stream_type 0x86, ANSI/SCTE 35): permanently `duration: None`, so it
    /// must never be picked as the segmentation anchor.
    fn scte35_track(track_id: TrackId) -> TrackSpec {
        TrackSpec::new(
            track_id,
            timescale(90_000),
            CodecConfig::Data {
                identity: DataIdentity::Ts {
                    stream_type: 0x86,
                    descriptors: Vec::new(),
                    carriage: DataCarriage::Sections,
                },
            },
        )
    }

    /// A `splice_info_section`-shaped placeholder sample: no timestamp, no
    /// duration — exactly what `TsDemux`/`StreamingTsDemux` emit for a
    /// section-carried track (never fabricated).
    fn section_sample() -> Sample {
        Sample {
            data: vec![0xFCu8, 0x30, 0x11].into(),
            timing: None,
            flags: crate::ir::SampleFlags::SYNC,
            provenance: None,
            display: None,
            protection: None,
            trim: crate::ir::SampleTrim::NONE,
        }
    }

    fn aac_track(track_id: TrackId, timescale: u32) -> TrackSpec {
        TrackSpec::new(
            track_id,
            broadcast_core::timescale::Timescale::try_new(timescale).expect("timescale"),
            CodecConfig::Aac {
                esds: dummy_esds(),
                channel_count: 2,
                sample_rate: timescale,
                sample_size: 16,
            },
        )
    }

    /// An AAC-shaped audio sample: always a sync sample (mirrors
    /// `Sample::from_raw`), with a real, caller-supplied duration.
    fn audio_sample(duration: u32) -> Sample {
        Sample::from_raw(vec![0u8; 4], None, None, Some(duration)).expect("valid timing")
    }

    #[test]
    fn streaming_segmenter_advances_past_a_section_track_anchor_and_cuts_real_segments() {
        const SCTE_ID: u32 = 10;
        const AUDIO_ID: u32 = 20;
        const TIMESCALE: u32 = 1000;
        const TARGET_SECS: u32 = 1; // target_ticks = 1000

        // Section track first, no video — the exact routine DVB/ad-insertion
        // shape that used to stall forever.
        let mut seg = StreamingTsHlsSegmenter::new(
            vec![
                scte35_track(TrackId::new(SCTE_ID)),
                aac_track(TrackId::new(AUDIO_ID), TIMESCALE),
            ],
            core::time::Duration::from_secs(u64::from(TARGET_SECS)),
            usize::MAX,
            crate::segmenter::test_pending_limits(),
            test_timings(),
        )
        .expect("construct: audio is anchor-capable even though it isn't first");

        // A couple of section samples up front (duration: None) must not
        // prevent the audio anchor from advancing.
        feed_sample(&mut seg, TrackId::new(SCTE_ID), section_sample());

        // 12 audio samples of 200 ticks each: a cut fires once buffered
        // reaches the 1000-tick target on the 6th and 11th pushes. Cuts are
        // queued, not returned inline (issue R2) — drained via `take_ready`.
        for _ in 0..12 {
            feed_sample(&mut seg, TrackId::new(AUDIO_ID), audio_sample(200));
        }
        let cuts = drain_segments(&mut seg);

        assert_eq!(
            cuts.len(),
            2,
            "the audio anchor must have advanced past the 1000-tick target twice \
             — before the fix this was 0 (the segmenter stalled forever)"
        );
        for (i, c) in cuts.iter().enumerate() {
            assert!(
                !c.bytes.is_empty(),
                "cut segment {i} must carry real TS bytes"
            );
            assert!(
                c.summary.duration > 0,
                "cut segment {i} must have a positive duration"
            );
        }

        // Every emitted segment is a byte-oracle-verifiable real TS mux —
        // decode the first one and confirm it actually carries the AAC PES.
        let demuxed = crate::collect::media_from_ts(&cuts[0].bytes)
            .expect("cut segment must be a valid TS stream");
        assert!(
            demuxed
                .tracks
                .iter()
                .any(|t| matches!(t.spec.config, CodecConfig::Aac { .. }) && !t.samples.is_empty()),
            "cut segment must carry the audio track's samples, not just PSI"
        );

        // The pending buffer stayed bounded (2 audio samples left over after
        // 12 pushes and 2 cuts) — before the fix this would have grown to
        // 12 (audio) with the section track's backlog also never draining.
        let audio_track_state = seg
            .tracks
            .iter()
            .find(|t| t.spec.track_id == TrackId::new(AUDIO_ID))
            .expect("audio track state");
        assert_eq!(
            audio_track_state.pending.len(),
            2,
            "pending must be bounded by the cut cadence, not grow without bound"
        );
    }

    #[test]
    fn streaming_segmenter_construction_errors_loudly_with_no_anchorable_track() {
        // Only section/opaque tracks, no video/audio: there is no track
        // whose duration can ever advance a cut boundary. Prefer a loud
        // construction error over a segmenter that silently never cuts.
        let result = StreamingTsHlsSegmenter::new(
            vec![
                scte35_track(TrackId::new(10)),
                scte35_track(TrackId::new(11)),
            ],
            core::time::Duration::from_secs(1),
            usize::MAX,
            crate::segmenter::test_pending_limits(),
            test_timings(),
        );
        match result {
            Err(Error::InvalidConfig { .. }) => {}
            Err(other) => panic!("expected an InvalidConfig for tracks, got {other:?}"),
            Ok(_) => panic!("a track set of only section-carried tracks must not construct"),
        }
    }

    /// A `Stage`-driven segmenter must hand the trailing segment `finish`
    /// cuts back through `Stage::poll`, never lose it.
    #[test]
    fn finish_bare_call_does_not_lose_the_trailing_segment_to_a_poll_driver() {
        const AUDIO_ID: u32 = 1;
        const TIMESCALE: u32 = 1000;

        let mut seg = StreamingTsHlsSegmenter::new(
            vec![aac_track(TrackId::new(AUDIO_ID), TIMESCALE)],
            core::time::Duration::from_secs(1000),
            usize::MAX,
            crate::segmenter::test_pending_limits(),
            test_timings(),
        )
        .expect("construct");

        // One sample only: not enough to cross the (huge) cut target, so
        // nothing is cut yet and the only segment `Stage::poll` will ever see
        // is the trailing one `finish` cuts below.
        feed_sample(&mut seg, TrackId::new(AUDIO_ID), audio_sample(200));
        assert!(
            Stage::poll(&mut seg).is_none(),
            "no cut yet: nothing should be ready before finish"
        );

        Stage::finish(&mut seg).expect("finish");

        assert!(
            matches!(Stage::poll(&mut seg), Some(MuxOutput::Segment(_))),
            "the trailing segment cut by finish must be retrievable via Stage::poll"
        );
    }

    /// [`StreamingTsHlsSegmenter::with_start_sequence`] must number the
    /// first segment it cuts from the seed, not from `0` — the seam
    /// `multimux::source::segment` uses to resume TS numbering across an
    /// `add_track` failure/rebuild instead of renumbering from `0` again
    /// (which a `Trunk`'s monotonic `sequence_number` guard would then
    /// reject forever). `Self::new` (seed implicitly `0`) is exercised by
    /// every other test in this module; this is the seeded constructor's
    /// own coverage.
    #[test]
    fn with_start_sequence_numbers_the_first_cut_segment_from_the_seed() {
        const AUDIO_ID: u32 = 1;
        const TIMESCALE: u32 = 1000;
        const SEED: u64 = 41;

        let mut seg = StreamingTsHlsSegmenter::with_start_sequence(
            vec![aac_track(TrackId::new(AUDIO_ID), TIMESCALE)],
            core::time::Duration::from_secs(1),
            usize::MAX,
            SEED,
            crate::segmenter::test_pending_limits(),
            test_timings(),
        )
        .expect("construct");

        // Two 1000-tick (1s) samples cross the 1s target on the second push.
        feed_sample(&mut seg, TrackId::new(AUDIO_ID), audio_sample(1000));
        feed_sample(&mut seg, TrackId::new(AUDIO_ID), audio_sample(1000));
        Stage::finish(&mut seg).expect("finish");

        let cut = drain_segments(&mut seg);
        assert_eq!(
            cut.iter().map(|s| s.summary.sequence).collect::<Vec<_>>(),
            vec![SEED, SEED + 1],
            "segments cut by a seeded segmenter must number from the seed, not from 0"
        );
    }
    fn avc_spec(track_id: u32) -> TrackSpec {
        use isobmff::nalu_types::{AvcPps, AvcSps};
        let record = isobmff::avc_config::AVCDecoderConfigurationRecord {
            configuration_version: 1,
            profile_indication: 0x42,
            profile_compatibility: 0,
            level_indication: 0x1E,
            length_size_minus_one: 3,
            sps: vec![AvcSps::new(vec![0x67, 0x42, 0xc0, 0x1e, 0xd9])],
            pps: vec![AvcPps::new(vec![0x68, 0xce, 0x3c, 0x80])],
            chroma_format: None,
            bit_depth_luma_minus8: None,
            bit_depth_chroma_minus8: None,
            sps_ext: vec![],
        };
        TrackSpec::new(
            TrackId::new(track_id),
            timescale(90_000),
            CodecConfig::Avc {
                config: isobmff::avc_config::AVCConfigurationBox::new(record),
                width: 320,
                height: 240,
            },
        )
    }

    fn timed_sample(dts: i64, duration: Option<u32>, sync: bool) -> Sample {
        Sample::new(vec![0u8; 4], Some(dts), Some(dts), duration, sync).expect("valid timing")
    }

    #[test]
    fn timeline_origin_is_the_anchor_first_decode_time() {
        assert_eq!(timeline_origin_secs(Some(900_000), timescale(90_000)), 10.0);
        assert_eq!(timeline_origin_secs(None, timescale(90_000)), 0.0);
        assert_eq!(timeline_origin_secs(Some(-5), timescale(90_000)), 0.0);
        let s = timed_sample(900_000, None, false);
        assert_eq!(placement_secs(&s, 0, timescale(90_000), 10.0), 0.0);
    }

    #[test]
    fn duration_less_dts_samples_partition_by_their_own_dts() {
        // A timestamped, duration-less sample (a section-carried SCTE-35
        // splice, say) is placed by its own `dts`, not by an accumulator that
        // can never advance: video starts at 10 s with one 1 s sample each,
        // the data samples sit at 10.0/10.5/11.0/11.5 s, so the 1 s segments
        // take two data samples each into the first two and none into the
        // last two.
        let video = avc_spec(1);
        let data = scte35_track(TrackId::new(2));
        let mut seg = StreamingTsHlsSegmenter::new(
            vec![video, data],
            core::time::Duration::from_secs(1),
            usize::MAX,
            crate::segmenter::test_pending_limits(),
            test_timings(),
        )
        .expect("construct");
        let video_dts = [900_000i64, 990_000, 1_080_000, 1_170_000];
        let data: Vec<Sample> = [900_000, 945_000, 990_000, 1_035_000]
            .iter()
            .map(|&dts| timed_sample(dts, None, true))
            .collect();
        let mut order: Vec<(TrackId, Sample)> = video_dts
            .iter()
            .map(|&dts| (TrackId::new(1), timed_sample(dts, Some(90_000), true)))
            .collect();
        order.extend(data.into_iter().map(|sample| (TrackId::new(2), sample)));
        order.sort_by_key(|(track, sample)| {
            (
                sample.timing.and_then(|t| t.dts()).unwrap_or(0),
                track.value(),
            )
        });

        let mut counts: Vec<usize> = Vec::new();
        for (track, sample) in order {
            let before = seg.tracks[1].pending.len();
            feed_sample(&mut seg, track, sample);
            if seg.total_segments as usize > counts.len() {
                counts.push(before - seg.tracks[1].pending.len());
            }
        }
        let before = seg.tracks[1].pending.len();
        Stage::finish(&mut seg).expect("finish");
        if seg.total_segments as usize > counts.len() {
            counts.push(before - seg.tracks[1].pending.len());
        }
        assert_eq!(counts, vec![2, 2, 0, 0]);
    }

    #[test]
    fn segment_duration_rounds_half_up_and_ceils_seconds() {
        let (duration, ceil_secs) = segment_duration(5, timescale(90_000));
        assert_eq!(duration, Duration::from_nanos(55_556));
        assert_eq!(ceil_secs, 1);
        assert_eq!(
            segment_duration(90_000, timescale(90_000)),
            (Duration::from_secs(1), 1)
        );
    }

    fn dts_only(dts: Option<i64>) -> Sample {
        Sample::new(vec![0u8; 4], dts, dts, None, true).expect("valid timing")
    }

    fn one_second_segmenter(tracks: Vec<TrackSpec>) -> StreamingTsHlsSegmenter {
        StreamingTsHlsSegmenter::new(
            tracks,
            Duration::from_secs(1),
            8,
            crate::segmenter::test_pending_limits(),
            test_timings(),
        )
        .expect("segmenter")
    }

    #[test]
    fn a_gap_on_a_track_without_durations_counts_once() {
        let track = TrackId::new(1);
        let mut seg = one_second_segmenter(vec![aac_track(track, 1000)]);
        feed_sample(&mut seg, track, dts_only(Some(0)));
        feed_sample(&mut seg, track, dts_only(Some(100)));
        seg.leave_gap(track, 900).expect("gap");
        feed_sample(&mut seg, track, dts_only(Some(1100)));
        feed_sample(&mut seg, track, dts_only(Some(1200)));
        Stage::finish(&mut seg).expect("finish");
        let spans: Vec<(u64, u64)> = drain_segments(&mut seg)
            .iter()
            .map(|s| (s.summary.start, s.summary.duration))
            .collect();
        assert_eq!(spans, [(0, 1000), (1000, 200)]);
    }

    #[test]
    fn the_new_anchor_measures_from_the_last_dts_it_was_given() {
        let (gone, stays) = (TrackId::new(1), TrackId::new(2));
        let mut seg = one_second_segmenter(vec![aac_track(gone, 1000), aac_track(stays, 1000)]);
        feed_sample(&mut seg, gone, dts_only(Some(0)));
        feed_sample(&mut seg, stays, dts_only(Some(0)));
        feed_sample(&mut seg, stays, dts_only(None));
        seg.remove_track(gone).expect("remove");
        feed_sample(&mut seg, stays, dts_only(Some(1000)));
        feed_sample(&mut seg, stays, dts_only(Some(1500)));
        assert_eq!(drain_segments(&mut seg).len(), 1);
    }
}

/// Every profile fills a PCR gap up to 10 s (about 47 kB of PCR-only packets).
const TS_HLS_MAX_PCR_FILL: core::time::Duration = core::time::Duration::from_secs(10);
/// Every profile holds a cut 1 s for lagging audio, the origin's production value.
const TS_HLS_CATCH_UP_HOLD: core::time::Duration = core::time::Duration::from_secs(1);

impl TsHlsTimings {
    /// The [`broadcast_core::Profile`] preset: every field is a documented constant of
    /// this module, replaceable through its `with_*` setter. Neither time sizes
    /// memory, so every profile gets the same two.
    #[must_use]
    pub const fn for_profile(_profile: broadcast_core::Profile) -> Self {
        Self {
            max_pcr_fill: TS_HLS_MAX_PCR_FILL,
            catch_up_hold: TS_HLS_CATCH_UP_HOLD,
        }
    }

    /// Replace [`Self::max_pcr_fill`].
    #[must_use]
    pub const fn with_max_pcr_fill(mut self, max_pcr_fill: core::time::Duration) -> Self {
        self.max_pcr_fill = max_pcr_fill;
        self
    }

    /// Replace [`Self::catch_up_hold`].
    #[must_use]
    pub const fn with_catch_up_hold(mut self, catch_up_hold: core::time::Duration) -> Self {
        self.catch_up_hold = catch_up_hold;
        self
    }
}

#[cfg(test)]
mod ts_hls_timings_presets {
    use super::*;
    use broadcast_core::Profile;

    #[test]
    fn every_field_is_its_named_constant() {
        {
            let limits = TsHlsTimings::for_profile(Profile::Embedded);
            assert_eq!(limits.max_pcr_fill, TS_HLS_MAX_PCR_FILL, "max_pcr_fill");
            assert_eq!(limits.catch_up_hold, TS_HLS_CATCH_UP_HOLD, "catch_up_hold");
        }
        {
            let limits = TsHlsTimings::for_profile(Profile::Device);
            assert_eq!(limits.max_pcr_fill, TS_HLS_MAX_PCR_FILL, "max_pcr_fill");
            assert_eq!(limits.catch_up_hold, TS_HLS_CATCH_UP_HOLD, "catch_up_hold");
        }
        {
            let limits = TsHlsTimings::for_profile(Profile::Server);
            assert_eq!(limits.max_pcr_fill, TS_HLS_MAX_PCR_FILL, "max_pcr_fill");
            assert_eq!(limits.catch_up_hold, TS_HLS_CATCH_UP_HOLD, "catch_up_hold");
        }
        {
            let limits = TsHlsTimings::for_profile(Profile::Headend);
            assert_eq!(limits.max_pcr_fill, TS_HLS_MAX_PCR_FILL, "max_pcr_fill");
            assert_eq!(limits.catch_up_hold, TS_HLS_CATCH_UP_HOLD, "catch_up_hold");
        }
    }

    #[test]
    fn each_setter_changes_only_its_field() {
        {
            let base = TsHlsTimings::for_profile(Profile::Server);
            let value = core::time::Duration::from_millis(1);
            let changed = base.with_max_pcr_fill(value);
            assert_eq!(changed.max_pcr_fill, value);
            assert_eq!(changed.catch_up_hold, base.catch_up_hold, "catch_up_hold");
        }
        {
            let base = TsHlsTimings::for_profile(Profile::Server);
            let value = core::time::Duration::from_millis(1);
            let changed = base.with_catch_up_hold(value);
            assert_eq!(changed.catch_up_hold, value);
            assert_eq!(changed.max_pcr_fill, base.max_pcr_fill, "max_pcr_fill");
        }
    }
}
