//! Low-Latency HLS — partial segments (CMAF chunks) + playlist directives.
//!
//! Reference: **RFC 8216bis** (HTTP Live Streaming 2nd Edition, draft-pantos-hls-rfc8216bis).
//!
//! Whole-segment CMAF ([`crate::segmenter::Segmenter`]) produces one
//! `styp`+`moof`+`mdat` per segment, so a client cannot begin a segment until the
//! whole thing exists — latency is at least one segment duration. **Low-Latency
//! HLS** cuts that by publishing each segment's **partial segments** ("parts",
//! RFC 8216bis §4.4.4.9) as they are produced: an independently addressable CMAF
//! chunk (a `moof`+`mdat` fragment) covering a sub-duration of the parent segment,
//! delivered before the parent segment finalizes.
//!
//! # One timeline
//!
//! [`LlHlsSegmenter`] states time on one line: the decode timeline of its
//! anchor track (the video, where there is one), in that track's ticks. It
//! keeps up to where the parts have stated time on it and where the open
//! segment began. A part states the time from there to its own end, so the
//! parts of a segment add up to it, and the segments to the timeline.
//!
//! A part ends where the anchor's media in it ends, at most a part target
//! from where the one before ended and, where a picture boundary allows it,
//! at least 85% of one. While the anchor has no media and the programme goes
//! on ([`LlHlsSegmenter::lead_without_anchor`]), parts end a part target
//! apart and hold what the other tracks have for that time. Anchor media that
//! comes for time already stated goes in the next part and adds none. A
//! picture that crosses a part's end and is no longer than a part target goes
//! in whole, and the part states time only up to its end; a longer picture
//! states its own time.
//!
//! A segment begins at a key frame of the anchor and ends at the first one
//! past the segment target. One of parts cut without the anchor ends at the
//! target, and the one in which the anchor comes back ends at its first key
//! frame. A segment is the bytes of its parts: time for which no track has
//! media is a segment without bytes, and no part of it is listed.
//!
//! A segmenter that follows another ([`LlHlsSegmenter::follow_part_stating`])
//! cuts where that one cut and states, part for part, what that one stated.
//!
//! # Part structure (ISO/IEC 14496-12:2026)
//!
//! A part is the same fragment structure the batch builder
//! [`crate::build_media_segment`] emits, scoped to the samples of one sub-duration:
//! a bare `moof` (§8.8.4) + `mdat` (§8.1.1), with the segment's one `styp`
//! on its first non-empty part so the concatenation is a complete segment.
//! Each part's `moof` carries its own
//! `mfhd.sequence_number` (§8.8.5) — contiguous and increasing across all parts —
//! and each track fragment's `tfdt.baseMediaDecodeTime` (§8.8.12) is the decode
//! time of that part's first sample. **The full segment is the exact byte
//! concatenation of its parts** (owner decision 2026-12-16): the segmenter
//! neither rebuilds nor reorders the samples, so a part and its segment can
//! never disagree. A part is marked
//! [`PartInfo::independent`] when it contains a sync sample
//! (`INDEPENDENT=YES` in the playlist, RFC 8216bis §4.4.4.9).
//!
//! Segment boundaries stay keyframe-aligned (each segment's first part begins on
//! the anchor track's sync sample), exactly as [`crate::segmenter::Segmenter`].
//!
//! # Playlist directives
//!
//! The playlist tags an LL-HLS client needs (`#EXT-X-SERVER-CONTROL`,
//! `#EXT-X-PART-INF`, `#EXT-X-PART`, `#EXT-X-PRELOAD-HINT`) are rendered by
//! [`broadcast_hls::MediaPlaylist`] when its
//! [`low_latency`](broadcast_hls::MediaPlaylist::low_latency) config is set;
//! see the `broadcast-hls` crate for the exact RFC 8216bis syntax and sections.
//!
//! # Timeline discontinuity
//!
//! [`MuxInput::Discontinuity`] with no named track closes the open segment and
//! its parts at the break; a picture held beyond a part before it
//! ([`LlHlsSegmenter::push_held`]) lasts one frame there, the rest of its
//! time being the source's time without media. The segment that follows carries
//! [`SegmentInfo::discontinuous`], so the caller renders
//! `#EXT-X-DISCONTINUITY` before it and advances
//! `#EXT-X-DISCONTINUITY-SEQUENCE` when a marked segment leaves the window
//! (RFC 8216 §4.3.2.3 / §4.3.3.3; the transcription is
//! `private/specs-verified/hls/ietf/rfc8216bis-playlist-tags.md`) — the tags
//! themselves are rendered by `broadcast-hls`, never here. A break with no
//! segment open marks the next one, so a break as the first input is stated
//! too; a new `#EXT-X-MAP` follows from the caller's own init-change detection.
//! A break naming one track closes the open segment when that track has
//! samples in it and no break is already pending; the other reanchors of the
//! same join then mark the next segment without closing it again. A break
//! starts a new timeline for the tracks it names at their next sample, which
//! is measured from no earlier one, so no sample, part or segment states a
//! span across a break of its own track, whether or not the break closed the
//! segment; the other tracks' timelines carry on.

use crate::units::ROUNDING_DIVISOR;
use alloc::collections::VecDeque;
use alloc::vec;
use alloc::vec::Vec;
use broadcast_core::damage::{Damage, DamageKind, DamageLocation, MediaTimeRange, Severity};
use broadcast_core::ids::TrackId;
use core::num::NonZeroU32;
use core::time::Duration;

use broadcast_core::stage::{Demand, Instant, Stage};
use broadcast_core::timescale::{Rounding, Timescale, cmp_ticks, rescale_i64, rescale_u64};
use broadcast_hls::MediaSequence;

use crate::error::{Error, Result};
use crate::mux_stage::MuxInput;
use crate::pipeline::build_chunk;
use crate::pipeline::{FragmentTrackData, Sample, TrackSpec, build_init_segment};
use crate::segmenter::{
    MediaPreference, PendingBuf, PendingLimits, choose_anchor, no_sync_sample_error, stating_track,
};
use broadcast_core::units::{MILLIS_PER_SEC, NANOS_PER_SEC};

/// One finished LL-HLS **partial segment** ("part") — RFC 8216bis §4.4.4.9.
///
/// The `bytes` are an independent `moof`+`mdat` CMAF chunk; a caller writes them
/// to the part's own URI (`#EXT-X-PART:...,URI="<uri>"`) and can serve them
/// before the parent segment is complete.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct PartInfo {
    /// The part bytes: a bare `moof`+`mdat` fragment (no `styp`).
    pub bytes: Vec<u8>,
    /// Part duration (the anchor track's buffered duration for this part) —
    /// rendered as the `#EXT-X-PART:DURATION` value via
    /// [`broadcast_hls::DecimalSeconds::from_duration`].
    pub duration: Duration,
    /// `true` when this part contains a sync sample of the anchor track
    /// (`INDEPENDENT=YES`, RFC 8216bis §4.4.4.9), wherever it sits in the part.
    pub independent: bool,
    /// 1-based sequence number of the parent segment this part belongs to.
    pub segment_seq: u32,
    /// 0-based index of this part within its parent segment.
    pub part_index: broadcast_hls::PartIndex,
    /// Set when this part's true duration misses the part target, because one
    /// sample outlasts it, or its 85% floor, because the samples that fit add
    /// less ([`PART_TARGET_UNFIT`]); the
    /// location names the track that placed the part, its decode span and its
    /// index. The stated `duration` is still the true one.
    /// Also set on a segment's final part whose samples add no time
    /// ([`PART_TIME_REPAIRED`]): that part states one anchor frame instead.
    pub finding: Option<Damage>,
}

impl PartInfo {
    /// Build a part record from its bytes, duration, and sequence numbers.
    #[must_use]
    pub fn new(
        bytes: Vec<u8>,
        duration: Duration,
        segment_seq: u32,
        part_index: broadcast_hls::PartIndex,
    ) -> Self {
        Self {
            bytes,
            duration,
            independent: false,
            segment_seq,
            part_index,
            finding: None,
        }
    }

    /// Set whether this part begins with a sync sample.
    #[must_use]
    pub fn with_independent(mut self, independent: bool) -> Self {
        self.independent = independent;
        self
    }
}

/// A finished full segment emitted by [`LlHlsSegmenter`] once its parts have all
/// been produced (the parent `styp`+`moof`+`mdat` covering the same samples).
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct SegmentInfo {
    /// Bytes of the full segment: the exact concatenation of its parts' bytes.
    /// A segment that listed no part is built directly instead.
    pub bytes: Vec<u8>,
    /// Segment duration.
    pub duration: Duration,
    /// 1-based sequence number of this segment.
    pub segment_seq: u32,
    /// Number of parts that made up this segment.
    pub part_count: u32,
    /// The segment opens a new media timeline: a caller renders
    /// `#EXT-X-DISCONTINUITY` before it (RFC 8216 §4.3.2.3).
    pub discontinuous: bool,
    /// The media time, on the `tfdt` clock, at which the segment starts; `None`
    /// for a follower's segment or one a caller built itself.
    pub media_start: Option<Duration>,
}

impl SegmentInfo {
    /// Build a segment record from its bytes, duration, and sequence number.
    #[must_use]
    pub fn new(bytes: Vec<u8>, duration: Duration, segment_seq: u32) -> Self {
        Self {
            bytes,
            duration,
            segment_seq,
            part_count: 0,
            discontinuous: false,
            media_start: None,
        }
    }

    /// Set the number of parts in this segment.
    #[must_use]
    pub fn with_part_count(mut self, part_count: u32) -> Self {
        self.part_count = part_count;
        self
    }

    /// Mark this segment as opening a new media timeline.
    #[must_use]
    pub fn with_discontinuous(mut self, discontinuous: bool) -> Self {
        self.discontinuous = discontinuous;
        self
    }

    /// State the media time at which the segment starts.
    #[must_use]
    pub fn with_media_start(mut self, media_start: Option<Duration>) -> Self {
        self.media_start = media_start;
        self
    }
}

/// A typed external-cut plan fed to a follower [`LlHlsSegmenter`] so it cuts
/// its segments and parts at the leader's boundaries (issue #1428 slice 2a).
///
/// One plan describes one leader segment: its media sequence number, its start
/// decode time in the leader's timescale, and (for LL-HLS) the part boundaries
/// within it. The follower converts every time with ceiling rounding into its
/// own tracks' timescales (see [`LlHlsSegmenter::follow`]).
#[derive(Debug, Clone)]
pub struct CutPlan {
    /// Media sequence number of this segment (must match the follower's).
    pub segment_seq: u32,
    /// Decode time of the segment's first sample in the leader's timescale.
    pub segment_start: i64,
    /// Timescale of [`Self::segment_start`] and of any [`PartCut`] that leaves
    /// its own timescale unset.
    pub timescale: Timescale,
    /// Part boundaries within this segment. Empty means "one part for the whole
    /// segment".
    pub parts: Vec<PartCut>,
}

/// One part boundary within a [`CutPlan`].
#[derive(Debug, Clone)]
pub struct PartCut {
    /// Part index within the parent segment.
    pub part_index: broadcast_hls::PartIndex,
    /// Decode time of the part's first sample in the leader's timescale.
    pub start: i64,
    /// Timescale of [`Self::start`]; `None` inherits the plan's timescale.
    pub timescale: Option<Timescale>,
}

impl CutPlan {
    /// A plan for the leader segment `segment_seq` starting at `segment_start`.
    ///
    /// # Errors
    /// [`Error::InvalidInput`] when `timescale` is zero: a leader time is
    /// unreadable without one, and flattening it to `1` Hz would silently cut
    /// everywhere.
    pub fn new(
        segment_seq: u32,
        segment_start: i64,
        timescale: u32,
        parts: Vec<PartCut>,
    ) -> Result<Self> {
        Ok(Self {
            segment_seq,
            segment_start,
            timescale: Timescale::try_new(timescale)
                .map_err(|_| Error::invalid_config("timescale", "must be greater than zero"))?,
            parts,
        })
    }
}

impl PartCut {
    /// A part boundary at `start` in `timescale`; `None` inherits the plan's.
    #[must_use]
    pub fn new(
        part_index: broadcast_hls::PartIndex,
        start: i64,
        timescale: Option<Timescale>,
    ) -> Self {
        Self {
            part_index,
            start,
            timescale,
        }
    }

    fn effective_timescale(&self, plan_timescale: Timescale) -> Timescale {
        self.timescale.unwrap_or(plan_timescale)
    }
}

/// A part boundary handed out by a leader [`LlHlsSegmenter`] as soon as that
/// part is cut, so a follower can cut the matching part without waiting for
/// the whole segment to close (issue #1428 part-level low-latency audio).
#[derive(Debug, Clone, Copy)]
pub struct PartCutReady {
    /// Media sequence number of the segment this part belongs to.
    pub msn: MediaSequence,
    /// Part index within that segment.
    pub part_index: broadcast_hls::PartIndex,
    /// Decode time of the part's first sample, in the leader's timescale.
    pub start_dts: i64,
    /// Timescale of [`Self::start_dts`].
    pub timescale: Timescale,
}

/// Per-track accumulation state for the segment currently being built.
struct TrackState {
    /// A sample has been pushed: the decode clock is running.
    started: bool,
    spec: TrackSpec,
    /// Samples buffered for the current (not-yet-cut) segment, in decode order.
    /// These are the samples of the whole segment; they are only cleared at the
    /// segment boundary (parts drain a *view* via `part_start`, not the buffer).
    pending: PendingBuf,
    /// Index into `pending` of the first sample not yet emitted in a *part*.
    part_start: usize,
    /// Whether the shared-origin offset has been applied to this track's
    /// first emitted follower segment.
    origin_applied: bool,
    /// A follower segment closed with no sample of this track, so the next
    /// one must restart its `tfdt` from its own first sample's decode time
    /// rather than continue contiguously.
    gap_pending: bool,
    /// Follower mode: ascending indices into `pending`, each with the ticks
    /// for which the track has no media before that sample
    /// ([`LlHlsSegmenter::leave_gap`]). Taken up once it is known whether the
    /// part ends in the gap.
    gaps: Vec<(usize, u64)>,
}

impl TrackState {
    /// The decode time of the next part: where the samples parts took end.
    fn part_base_decode(&self) -> u64 {
        self.pending.end_of(self.part_start)
    }

    fn seg_base_decode(&self) -> u64 {
        self.pending.start()
    }

    /// The same on the clock of the track's samples, where the next part
    /// has one.
    fn part_dts(&self) -> i64 {
        self.pending
            .get(self.part_start)
            .and_then(|s| s.timing.and_then(|t| t.dts()))
            .unwrap_or_else(|| ticks_to_i64(self.part_base_decode()))
    }

    /// The span of `pending[range]`.
    fn span(&self, range: core::ops::Range<usize>) -> u64 {
        self.pending.end_of(range.end) - self.pending.end_of(range.start)
    }

    /// Re-index the gaps once the first `count` pending samples are gone.
    fn forget_gaps_before(&mut self, count: usize) {
        for (index, _) in &mut self.gaps {
            *index = index.saturating_sub(count);
        }
    }

    /// Forget the samples that parts took.
    fn drop_parted(&mut self) {
        self.pending.drain(0..self.part_start);
        self.forget_gaps_before(self.part_start);
        self.part_start = 0;
    }

    /// Whether one of the track's samples that no part took yet, before
    /// `end`, is a sync sample.
    fn sync_before(&self, end: usize) -> bool {
        self.pending[self.part_start..end]
            .iter()
            .any(|s| s.flags.is_sync)
    }

    /// Put the gaps before the samples `pending[start..end]` of a part on the
    /// decode clock: one inside it lengthens the sample before the gap, one in
    /// front of it moves the part.
    fn take_gaps(&mut self, end: usize) {
        let taken = self.gaps.partition_point(|&(index, _)| index < end);
        for (index, ticks) in self.gaps.drain(..taken) {
            match index.checked_sub(1) {
                Some(before) => {
                    self.pending.lengthen(before, ticks);
                }
                None => self.pending.skip(ticks),
            }
        }
    }
}

/// A stateful **Low-Latency HLS** segmenter (RFC 8216bis).
///
/// Same segmentation state machine as [`crate::segmenter::Segmenter`] — segments
/// are cut on the anchor track's sync samples once the segment target is reached —
/// but each segment is additionally sub-divided into **parts**: whenever the
/// anchor track's buffered-since-last-part duration reaches the *part target*, a
/// part (`moof`+`mdat`) is flushed and made available via
/// [`take_ready_parts`](Self::take_ready_parts) before the parent segment closes.
/// When the segment is cut, its remaining tail becomes a final part and the whole
/// segment is emitted via [`take_ready_segments`](Self::take_ready_segments).
///
/// ```
/// use transmux::{CodecConfig, Sample, TrackSpec};
/// use transmux::ll_hls::LlHlsSegmenter;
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
/// // 1 s target segments, ~334 ms parts.
/// # let pending = transmux::segmenter::PendingLimits::for_profile(broadcast_core::Profile::Server)
/// #     .with_max_samples(core::num::NonZeroUsize::MIN.saturating_add(7199))
/// #     .with_max_bytes(core::num::NonZeroUsize::MIN.saturating_add((1 << 30) - 1));
/// let mut seg = LlHlsSegmenter::with_part_target(vec![spec()], broadcast_core::timescale::Timescale::try_new(1000).expect("non-zero timescale"), core::time::Duration::from_secs(1), core::time::Duration::from_millis(334), pending).unwrap();
/// let init = seg.init_segment().unwrap();      // ftyp + moov
/// assert_eq!(&init[4..8], b"ftyp");
/// seg.push(broadcast_core::ids::TrackId::new(1), au(true)).unwrap();              // keyframe
/// seg.push(broadcast_core::ids::TrackId::new(1), au(false)).unwrap();
/// assert!(seg.take_ready_parts().is_empty());  // still buffering: below the part target
/// seg.flush().unwrap();                        // trailing part + segment
/// assert_eq!(seg.take_ready_parts().len(), 1);
/// assert_eq!(seg.take_ready_segments().len(), 1);
/// ```
pub struct LlHlsSegmenter {
    pending_limits: PendingLimits,
    tracks: Vec<TrackState>,
    movie_timescale: Timescale,
    /// Index into `tracks` of the segmentation anchor (keyframe cut boundary).
    anchor: usize,
    /// Target segment duration in the *anchor track's* media timescale.
    target_ticks: u64,
    /// Target part duration in the *anchor track's* media timescale.
    part_target_ticks: u64,
    /// `part_target_ticks` expressed in whole milliseconds, as advertised.
    part_target_ms: u32,
    /// Anchor span at which a part is cut: the part target until the frame
    /// grid is sized, then the shortest span a whole number of frames can have.
    part_trigger_ticks: u64,
    /// Where the anchor's frame duration measurement stands.
    frame_probe: FrameProbe,
    /// The most any anchor sample's presentation time has trailed its decode
    /// time; with the latest decode time it bounds how early a sample not yet
    /// pushed can present, so a part boundary is only judged once that bound has
    /// passed every presentation time before it.
    anchor_reorder_slack: i64,
    /// The span the most recent anchor sample that added time added (anchor
    /// ticks): the frame duration a part whose samples add none is given.
    anchor_last_frame: u64,
    /// The track that leads the parts of an open segment in which the anchor
    /// has no time ([`Self::emit_anchorless_parts`]); its final part states
    /// that track's span too, so the parts add up to the segment.
    anchorless_leader: Option<usize>,
    /// Up to where the parts state time, on the anchor's decode timeline in
    /// its ticks (the clock of its `tfdt`). A part is where it ends there and
    /// states the time from here to its end, so the parts tile the timeline:
    /// ahead of the anchor's media in parts while parts are cut without it
    /// ([`Self::lead_without_anchor`]), behind it by a gap that the next part
    /// states ([`Self::leave_gap`]).
    stated_end: u64,
    /// Where the open segment starts on that timeline.
    segment_from: u64,
    /// What the parts of the open segment state from another track's media
    /// than the anchor's ([`Self::emit_anchorless_parts`]).
    stated_beside: Duration,
    /// Where the anchor of the segmenter before this one ended, on the clock
    /// of its samples in this anchor's ticks: where this anchor's media ends
    /// until it has a sample.
    resumed_end: Option<i64>,
    /// `mfhd.sequence_number` of the next part/segment `moof`, 1-based, contiguous.
    next_seq: u32,
    /// 1-based number of the segment currently being built.
    current_segment: u32,
    /// 0-based index of the next part within the current segment.
    next_part_index: u32,
    /// Parts and full segments finished but not yet taken by the caller, in
    /// the exact order they were cut. The single source of truth for the
    /// inherent [`take_ready_parts`](Self::take_ready_parts)/
    /// [`take_ready_segments`](Self::take_ready_segments) drains *and*
    /// [`Stage::poll`] — there is no separate staging copy. The inherent
    /// drains filter this queue by variant (each leaving the other kind's
    /// relative order undisturbed); `poll` pops the raw item. Whichever API
    /// (or mix of both) the caller uses, every part and segment is delivered
    /// exactly once.
    ready: VecDeque<LlHlsStageOutput>,
    /// Follower mode: cut only at externally supplied boundaries.
    external_cuts: bool,
    timeline_origin: Option<(i64, Timescale)>,
    /// Decode-clock start set by [`LlHlsSegmenter::set_start_time`], in nanoseconds; a
    /// follower adds it to the origin-relative `tfdt` it anchors.
    start_time_ns: u64,
    /// Leader mode: record the boundaries of every cut into `ready_cuts`.
    record_cuts: bool,
    /// Part boundaries of the segment being built (leader mode).
    current_cuts: Vec<PartCut>,
    /// Finished segments' boundaries not yet taken (leader mode).
    ready_cuts: VecDeque<CutPlan>,
    /// Leader mode: hand out each part boundary as the part closes.
    record_part_cuts: bool,
    /// Part boundaries handed out as parts close (leader mode), not yet
    /// taken, each with the time its part states.
    ready_part_cuts: VecDeque<(PartCutReady, Duration)>,
    /// Ticks that the anchor's last sample, not yet in a part, lasts beyond
    /// the time it was pushed with ([`LlHlsSegmenter::push_held`]): it is
    /// written lasting that much longer.
    held: u64,
    /// The same whether it is in a part or not, until the time is stated.
    unstated: u64,
    /// Plan for the segment currently being built (its start time and parts).
    current_plan: Option<CutPlan>,
    /// Follower mode: the open segment is fed part by part via `follow_part`.
    incremental: bool,
    /// A part boundary was reached and the part would have drained every
    /// buffered anchor sample while another track can still deliver samples
    /// for it (or the segment is waiting for its next keyframe): the part is
    /// held until the next anchor sample. If that sample closes the segment,
    /// or the segment is flushed or broken first, the held part becomes the
    /// final part and takes every trailing sample with it.
    part_deferred: bool,
    /// Index into the open incremental segment's parts of the next one to emit.
    inc_next_part: usize,
    /// Parts actually emitted for the open incremental segment.
    inc_part_count: u32,
    /// What the leader's part states for each part of the open incremental
    /// segment's plan: `None` where the caller gave none, and the follower's
    /// part states its own media.
    plan_states: Vec<Option<Duration>>,
    /// What the parts of the open follower segment that state what the
    /// leader's parts do state together.
    follower_segment_states: Duration,
    /// The media of the parts of the open follower segment that state their
    /// own, in the anchor's ticks.
    follower_segment_media: u64,
    /// [`Self::end_of_media`] was called.
    ended: bool,
    /// The time without media that the open follower segment has still to
    /// state ([`Self::state_without_media`]).
    without_media: Duration,
    /// The open segment's parts that are not listed yet: those without media,
    /// until the segment has some. A segment of nothing else lists no part.
    gap_parts: Vec<PartInfo>,
    /// Parts emitted for the segment currently being built, concatenated.
    /// The full segment is these exact bytes (owner decision 2026-12-16,
    /// #4970), so a part and its segment can never disagree and no second mux
    /// pass is needed.
    segment_part_bytes: Vec<u8>,
    /// A discontinuity closed the open segment; the next one it emits is
    /// marked [`SegmentInfo::discontinuous`].
    pending_discontinuity: bool,
}

/// What a segmenter hands to the one that follows it after a change of the
/// track set: the numbers to go on with, and up to where it stated time.
#[doc(hidden)]
#[derive(Debug, Clone, Copy)]
pub struct Resume {
    next_seq: u32,
    current_segment: u32,
    stated: Option<Stated>,
}

/// Where a segmenter's anchor ended on the clock of its samples, and the
/// time its parts stated beyond that, in ticks of `scale`.
#[derive(Debug, Clone, Copy)]
struct Stated {
    anchor_end: i64,
    led: u64,
    scale: Timescale,
}

impl Resume {
    /// Go on with the next `mfhd.sequence_number` and the number of the
    /// segment to build, with no time stated before.
    pub fn numbered(next_seq: u32, current_segment: u32) -> Self {
        Self {
            next_seq,
            current_segment,
            stated: None,
        }
    }

    /// The number of the segment to build.
    pub fn current_segment(&self) -> u32 {
        self.current_segment
    }

    /// The next `mfhd.sequence_number`.
    pub fn next_seq(&self) -> u32 {
        self.next_seq
    }
}

impl LlHlsSegmenter {
    /// Create an LL-HLS segmenter for `tracks`, cutting segments roughly every
    /// `target_duration` on the anchor track's keyframes, and flushing a
    /// part whenever the anchor buffers `part_target` since the last part.
    ///
    /// The anchor is chosen by the shared
    /// [`crate::segmenter::choose_anchor`] — the first **video**
    /// track (any codec, not just AVC), falling back to the first
    /// anchor-capable track — exactly as [`crate::segmenter::Segmenter`].
    /// `movie_timescale` matches [`build_init_segment`].
    ///
    /// # Errors
    /// [`Error::NoTracks`] if `tracks` is empty, [`Error::DuplicateTrack`] if it has duplicate `track_id`s,
    /// `target_duration` or `part_target` is zero, or no track is
    /// anchor-capable (every track is section-carried).
    pub fn with_part_target(
        tracks: Vec<TrackSpec>,
        movie_timescale: impl Into<Timescale>,
        target_duration: Duration,
        part_target: Duration,
        pending_limits: PendingLimits,
    ) -> Result<Self> {
        let movie_timescale = movie_timescale.into();
        if tracks.is_empty() {
            return Err(Error::NoTracks);
        }
        if target_duration.is_zero() {
            return Err(Error::invalid_config("target_duration", "must be positive"));
        }
        if part_target.is_zero() {
            return Err(Error::invalid_config("part_target", "must be positive"));
        }
        let part_target_ms = u32::try_from(part_target.as_millis()).unwrap_or(u32::MAX);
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
        // `init_segment`/a part build actually needs the `trak`. The caller
        // must pre-filter first (e.g. with
        // `tracks.retain(|t| t.config.is_muxable_in_bmff())`) if it wants
        // to drop such tracks rather than fail.

        // Anchor = first **video** track (any `CodecConfig::is_video` codec),
        // else the first anchor-capable track — the shared rule
        // `Segmenter`/`ts_hls` use. This used to match only
        // `CodecConfig::Avc`, so an HEVC+AAC media with audio first anchored on
        // the *audio* track: segments did not begin on an IRAP and every part
        // was reported `independent` (audio is all sync samples), advertising
        // `INDEPENDENT=YES` on parts that actually start mid-GOP.
        let anchor = choose_anchor(tracks.iter().map(|t| &t.config))?;

        let target_ticks =
            crate::units::target_ticks_for(target_duration, tracks[anchor].timescale.get());
        // part_target_ms / 1000 * timescale, integer-safe.
        let part_target_ticks = ((part_target_ms as u64 * tracks[anchor].timescale.get() as u64)
            / MILLIS_PER_SEC)
            .max(1);

        let tracks = tracks
            .into_iter()
            .map(|spec| TrackState {
                started: false,
                spec,
                pending: PendingBuf::new(),
                part_start: 0,
                gaps: Vec::new(),
                origin_applied: false,
                gap_pending: false,
            })
            .collect();

        Ok(Self {
            pending_limits,
            tracks,
            movie_timescale,
            anchor,
            target_ticks,
            part_target_ticks,
            part_target_ms,
            part_trigger_ticks: part_target_ticks,
            frame_probe: FrameProbe::default(),
            anchor_reorder_slack: 0,
            anchor_last_frame: 0,
            anchorless_leader: None,
            stated_end: 0,
            segment_from: 0,
            stated_beside: Duration::ZERO,
            resumed_end: None,
            next_seq: 1,
            current_segment: 1,
            next_part_index: 0,
            ready: VecDeque::new(),
            external_cuts: false,
            timeline_origin: None,
            start_time_ns: 0,
            record_cuts: false,
            current_cuts: Vec::new(),
            ready_cuts: VecDeque::new(),
            record_part_cuts: false,
            ready_part_cuts: VecDeque::new(),
            held: 0,
            unstated: 0,
            current_plan: None,
            incremental: false,
            inc_next_part: 0,
            inc_part_count: 0,
            plan_states: Vec::new(),
            follower_segment_states: Duration::ZERO,
            follower_segment_media: 0,
            ended: false,
            without_media: Duration::ZERO,
            gap_parts: Vec::new(),
            part_deferred: false,
            segment_part_bytes: Vec::new(),
            pending_discontinuity: false,
        })
    }

    /// The part-target duration — the `#EXT-X-PART-INF:PART-TARGET` value a
    /// caller should advertise (see [`broadcast_hls::LowLatencyConfig`], whose
    /// `with_part_target` takes a [`broadcast_hls::DecimalSeconds`]).
    ///
    /// It starts as the configured target and, once the anchor's constant
    /// frame duration has been measured from its first samples, is raised to a
    /// whole number of frames when needed (RFC 8216bis §4.4.4.9: every
    /// non-terminal Partial Segment lasts between 85% and 100% of the Part
    /// Target Duration, which a frame grid that does not divide the target
    /// cannot satisfy). A configured target whose whole-frame floor already
    /// lies within that band is kept. A variable or unmeasurable frame duration
    /// leaves the configured target in force. No part is cut before the frame
    /// grid is measured.
    pub fn part_target(&self) -> Duration {
        // Advertised whole milliseconds; the anchor's timescale is a
        // `Timescale` (a zero `mdhd.timescale` is refused where the demuxer
        // reads the track, ISO/IEC 14496-12:2026 §8.4.2), so the value is
        // always well formed.
        Duration::from_millis(u64::from(self.part_target_ms))
    }

    /// The `(next_seq, current_segment)` pair this segmenter would give the
    /// next emitted part and segment — the values `next_seq` (the next
    /// `mfhd.sequence_number`) and `current_segment` (the 1-based number of
    /// the segment currently being built, which becomes the next
    /// [`SegmentInfo::segment_seq`]). A caller that rebuilds the segmenter
    /// mid-stream (e.g. after a track-set change, issue #781) seeds the new
    /// one from these so sequence numbering is **strictly monotonic** across
    /// the rebuild — no `EXT-X-MEDIA-SEQUENCE` reset, no client playlists
    /// rewinding.
    pub fn next_sequence_numbers(&self) -> (u32, u32) {
        (self.next_seq, self.current_segment)
    }

    /// Where the segmenter that follows this one goes on
    /// ([`Self::with_part_target_resuming`]): call after [`Self::flush`].
    #[doc(hidden)]
    pub fn resume(&self) -> Resume {
        let scale = self.tracks[self.anchor].spec.timescale;
        Resume {
            next_seq: self.next_seq,
            current_segment: self.current_segment,
            stated: self.anchor_end_dts().map(|anchor_end| Stated {
                anchor_end,
                led: self.led_ticks(),
                scale,
            }),
        }
    }

    /// Build a segmenter that goes on where a previous one left off
    /// ([`Self::resume`], issue #781).
    ///
    /// The usual constructor, [`Self::with_part_target`], starts both numbers
    /// at 1.
    #[doc(hidden)]
    pub fn with_part_target_resuming(
        tracks: Vec<TrackSpec>,
        movie_timescale: impl Into<Timescale>,
        target_duration: Duration,
        part_target: Duration,
        resume: Resume,
        pending_limits: PendingLimits,
    ) -> Result<Self> {
        let mut seg = Self::with_part_target(
            tracks,
            movie_timescale,
            target_duration,
            part_target,
            pending_limits,
        )?;
        seg.next_seq = resume.next_seq;
        seg.current_segment = resume.current_segment;
        if let Some(stated) = resume.stated {
            let scale = seg.tracks[seg.anchor].spec.timescale;
            let end = rescale_i64(stated.anchor_end, stated.scale, scale, Rounding::Floor);
            seg.resumed_end = Some(end);
            seg.stated_end = rescale_u64(stated.led, stated.scale, scale, Rounding::Floor);
            seg.segment_from = seg.stated_end;
        }
        seg.next_part_index = 0;
        Ok(seg)
    }

    /// Build a segmenter that goes on with the given `mfhd.sequence_number`
    /// and segment number, stating no time before (issue #781). Published
    /// signature: [`Self::with_part_target_resuming`] carries the rest.
    #[doc(hidden)]
    pub fn with_part_target_at(
        tracks: Vec<TrackSpec>,
        movie_timescale: impl Into<Timescale>,
        target_duration: Duration,
        part_target: Duration,
        next_seq: u32,
        current_segment: u32,
        pending_limits: PendingLimits,
    ) -> Result<Self> {
        Self::with_part_target_resuming(
            tracks,
            movie_timescale,
            target_duration,
            part_target,
            Resume::numbered(next_seq, current_segment),
            pending_limits,
        )
    }

    fn index_of(&self, track: TrackId) -> Result<usize> {
        let mut ids = self.tracks.iter().map(|t| t.spec.track_id);
        ids.position(|id| id == track)
            .ok_or(Error::UnannouncedTrack { track })
    }

    /// The initialization segment (`ftyp` + fragmented-init `moov`). Stable for
    /// the life of the segmenter; write it once before any part or segment.
    pub fn init_segment(&self) -> Result<Vec<u8>> {
        let specs: Vec<TrackSpec> = self.tracks.iter().map(|t| t.spec.clone()).collect();
        build_init_segment(&specs, self.movie_timescale)
    }

    /// Push one coded sample for `track_id`, in decode order.
    ///
    /// When the anchor track reaches a sync sample past the segment target, the
    /// current segment is finalized (its trailing samples flushed as a final part,
    /// then the whole segment emitted) *before* this sample is buffered, so the
    /// new keyframe opens the next segment's first part on a random-access point.
    /// Otherwise, once the anchor buffers a part-target's worth of samples since
    /// the last part, a part is flushed.
    ///
    /// Both accumulators advance via [`crate::segmenter::MediaClock`]: each anchor sample's own
    /// `duration` when that is a real, non-zero span, else the `dts` delta from
    /// the previous anchor sample — `duration` alone stalls on the `Some(0)`
    /// durations live input legitimately produces (no part *and* no segment
    /// would ever be emitted).
    ///
    /// # Errors
    /// [`Error::InvalidInput`] if `track_id` matches no track, a part/segment
    /// build fails, or this track already holds
    /// the caller's [`PendingLimits`] un-cut samples (no anchor sync sample
    /// to cut on — call [`flush`](Self::flush) to close a trailing partial
    /// segment).
    pub fn push(&mut self, track_id: TrackId, sample: Sample) -> Result<()> {
        self.push_lasting(track_id, sample, 0)
    }

    /// [`Self::push`] for a sample that lasts `held` ticks longer than it
    /// states.
    fn push_lasting(&mut self, track_id: TrackId, sample: Sample, held: u64) -> Result<()> {
        let idx = self.index_of(track_id)?;
        self.tracks[idx].started = true;

        if self.external_cuts {
            if sample.timing.and_then(|t| t.dts()).is_none() {
                return Err(Error::InvalidInput(
                    "follower segmenter push: sample has no dts",
                ));
            }
            self.check_room(idx, &sample)?;
            self.tracks[idx].pending.push(sample);
            return self.try_emit_inc_parts();
        }

        let elapsed = self.tracks[idx].pending.would_add(&sample);
        if idx == self.anchor {
            self.held = 0;
        }

        // A key frame for time that the parts stated without it ends no segment.
        if idx == self.anchor
            && sample.flags.is_sync
            && (self.segment_span() >= self.target_ticks || self.broke_off_key())
            && self.anchor_unparted() >= self.led()
            && !(self.tracks[self.anchor].pending.is_empty() && self.next_part_index == 0)
        {
            self.finish_segment()?;
        }

        self.check_room(idx, &sample)?;

        // A held part goes out once an anchor sample that adds time arrives,
        // so the anchor samples left after it always have some. One that adds
        // none joins the held part instead.
        if idx == self.anchor && self.part_deferred && elapsed > 0 {
            self.part_deferred = false;
            self.emit_part(false, false)?;
        }

        if idx == self.anchor {
            if let Some(timing) = sample.timing
                && let (Some(dts), Some(pts)) = (timing.dts(), timing.pts())
            {
                self.anchor_reorder_slack = self.anchor_reorder_slack.max(dts.saturating_sub(pts));
            }
            if elapsed > 0 {
                self.anchor_last_frame = elapsed;
            }
            self.observe_frame(elapsed);
        }
        self.tracks[idx].pending.push(sample);
        if idx == self.anchor {
            self.held = held;
            self.unstated = held;
        }

        if idx == self.anchor
            && !self.frame_probe.is_measuring()
            && self.pushed_end() >= self.stated_end.saturating_add(self.part_trigger_ticks)
        {
            if self.would_end_with_empty_anchor_tail() {
                self.part_deferred = true;
            } else {
                self.emit_part(false, false)?;
            }
        }
        Ok(())
    }

    fn check_room(&self, idx: usize, sample: &Sample) -> Result<()> {
        let pending = &self.tracks[idx].pending;
        if pending.would_overflow(&self.pending_limits, sample) {
            return Err(no_sync_sample_error(
                &self.pending_limits,
                pending.len_bytes(),
                sample.data.len(),
            ));
        }
        Ok(())
    }

    /// [`Self::push`] for a sample that may last longer than a part: a picture
    /// that is held while the other tracks go on. Returns the ticks for which
    /// the sample lasts beyond what the parts count for it, zero for a sample
    /// that is pushed as it is: one of another track than the anchor, one that
    /// fits the part target in force, any sample before that target is
    /// settled, any sample of a segmenter that follows another's cuts.
    ///
    /// The parts count it as long as the sample before it; it is written with
    /// its whole duration. The time returned is
    /// time without the anchor's media to the parts: say so before the
    /// track's next sample with [`Self::lead_until_anchor`] and
    /// [`Self::leave_gap`], as for media that is lost, so that no part states
    /// more than the Part Target Duration (RFC 8216bis section 4.4.4.9;
    /// `private/specs-verified/hls/ietf/rfc8216bis-low-latency.md`).
    ///
    /// # Errors
    /// As [`Self::push`].
    pub fn push_held(&mut self, track_id: TrackId, mut sample: Sample) -> Result<u64> {
        let lasts = sample.timing.and_then(|t| t.duration()).unwrap_or(0);
        let long = u64::from(lasts) > self.part_target_ticks;
        let anchors = self.tracks[self.anchor].spec.track_id == track_id;
        if !long || !anchors || !self.holds_long_samples() {
            self.push(track_id, sample)?;
            return Ok(0);
        }
        let frame = self.anchor_last_frame.clamp(1, self.part_target_ticks);
        let held = u64::from(lasts) - frame;
        let counted = u32::try_from(frame).ok();
        if let (Some(timing), Some(counted)) =
            (&mut sample.timing, counted.and_then(NonZeroU32::new))
        {
            *timing = timing.with_duration(counted);
        }
        self.push_lasting(track_id, sample, held)?;
        Ok(held)
    }

    /// Whether [`Self::push_held`] holds the rest of a long sample of the
    /// anchor: not while the first ones tell how long a frame lasts.
    #[must_use]
    pub fn holds_long_samples(&self) -> bool {
        !self.external_cuts && !self.frame_probe.is_measuring()
    }

    /// The track has no media for `ticks` of its timescale after the last
    /// sample pushed: its next sample decodes that much later.
    ///
    /// The last sample lasts through the gap while its duration can state it
    /// and it is not published yet, so that a player has no hole in the
    /// track; else the track's next fragment starts later (`tfdt`). A gap in
    /// the anchor counts in the next part and in the segment.
    ///
    /// # Errors
    /// [`Error::UnannouncedTrack`] when `track_id` is not one of the
    /// segmenter's tracks, or a failure to close the open segment, which a gap
    /// longer than a sample duration can state needs.
    pub fn leave_gap(&mut self, track_id: TrackId, ticks: u64) -> Result<()> {
        let idx = self.index_of(track_id)?;
        if self.external_cuts {
            let t = &mut self.tracks[idx];
            t.gaps.push((t.pending.len(), ticks));
            return Ok(());
        }
        let last = self.tracks[idx].pending.len().checked_sub(1);
        if idx == self.anchor {
            self.held = 0;
            self.unstated = 0;
        }
        if !last.is_some_and(|last| self.tracks[idx].pending.lengthen(last, ticks)) {
            if last.is_some() {
                self.flush()?;
            }
            self.tracks[idx].pending.skip(ticks);
        }
        Ok(())
    }

    /// How far behind the leader's timeline a sample of the track that decodes
    /// at `dts` would be served if it were pushed now, in ticks of the track:
    /// zero in its place, below zero ahead of it. `None` for a segmenter that
    /// does not follow one.
    #[must_use]
    pub fn follower_offset(&self, track_id: TrackId, dts: i64) -> Option<i64> {
        if !self.external_cuts {
            return None;
        }
        let t = self.tracks.iter().find(|t| t.spec.track_id == track_id)?;
        let scale = t.spec.timescale;
        let placed = t.origin_applied && !t.gap_pending;
        let base = if placed {
            ticks_to_i64(t.seg_base_decode())
        } else {
            self.placed(scale, t.pending.first().map_or(dts, follower_dts))?
        };
        let gaps = t.gaps.iter().filter(|&&(index, _)| placed || index > 0);
        let gaps: u64 = gaps.map(|&(_, ticks)| ticks).sum();
        let held = t.pending.span(t.pending.len()).saturating_add(gaps);
        let next = base.saturating_add(ticks_to_i64(held));
        Some(next.saturating_sub(self.placed(scale, dts)?))
    }

    /// Start (or continue) **follower mode**: this segmenter stops cutting on its
    /// own and cuts exactly where a leader segmenter cut, so its segments and
    /// parts carry the leader's sequence numbers and boundaries (RFC 8216bis
    /// §4.4.4.9 matching Media Sequence Numbers and Parts across Renditions).
    ///
    /// Call once per leader segment, in order, as the leader finishes it. The
    /// call registers `plan` as the segment now being built and closes the
    /// previously registered one: its segment (and parts) are emitted from the
    /// buffered samples whose decode time is strictly less than `plan`'s start.
    /// The last registered segment is closed by [`flush`](Self::flush).
    ///
    /// Boundary rule: a sample belongs to the segment (and part) in which it
    /// *starts*; a sample whose decode time equals a boundary opens the next
    /// one. Boundaries are converted into each track's timescale with exact
    /// integer arithmetic, rounded up, which is exact for integer decode times
    /// (`d < ceil(x)` iff `d < x`). Samples earlier than the first registered
    /// start join the first segment's first part, so nothing is dropped.
    ///
    /// A segment (or part) in which no follower sample starts is not emitted,
    /// so its sequence number (or part index) is absent from the output; the
    /// samples around it are unaffected.
    ///
    /// # Errors
    /// [`Error::InvalidInput`] if `plan` does not advance the previous plan's
    /// sequence number and start, its part starts are not non-decreasing, or
    /// this segmenter already cut on its own before the first `follow` call.
    /// (A zero timescale cannot reach here: [`CutPlan::new`] refuses it.)
    pub fn follow(&mut self, plan: CutPlan) -> Result<()> {
        if self.incremental {
            self.close_incremental_segment(Some((plan.segment_start, plan.timescale)))?;
        }
        let mut previous_part: Option<(i64, Timescale)> = None;
        for p in &plan.parts {
            let ts = p.effective_timescale(plan.timescale);
            if let Some((start, prev_ts)) = previous_part
                && cmp_ticks(p.start, ts, start, prev_ts).is_lt()
            {
                return Err(Error::invalid_config(
                    "part starts",
                    "must be non-decreasing",
                ));
            }
            previous_part = Some((p.start, ts));
        }
        if !self.external_cuts && self.cut_on_its_own() {
            return Err(Error::InvalidInput(
                "follow: segmenter already cut on its own; call follow before the first cut",
            ));
        }
        if let Some(current) = &self.current_plan
            && (plan.segment_seq <= current.segment_seq
                || cmp_ticks(
                    plan.segment_start,
                    plan.timescale,
                    current.segment_start,
                    current.timescale,
                )
                .is_lt())
        {
            return Err(Error::invalid_config(
                "plan",
                "must advance the previous sequence number and start",
            ));
        }
        self.external_cuts = true;
        if let Some(current) = self.current_plan.take() {
            let end = (plan.segment_start, plan.timescale);
            self.cut_follower_segment(&current, Some(end))?;
        }
        self.current_segment = plan.segment_seq;
        self.current_plan = Some(plan);
        Ok(())
    }

    /// Feed one part boundary to a follower as soon as the leader cuts that
    /// part (issue #1428 part-level low-latency audio), the incremental
    /// counterpart of [`Self::follow`].
    ///
    /// The first call for a `segment_seq` opens that segment; a later call with
    /// a greater `segment_seq` closes the open one at the new boundary. A part
    /// is emitted as soon as a buffered sample starts at or after the next
    /// part's boundary, never earlier, so a part is only cut once the follower
    /// holds every sample it will contain. Parts and segments are byte-identical
    /// to what `follow` produces for the same boundaries. The last open segment
    /// is closed by [`flush`](Self::flush).
    ///
    /// # Errors
    /// [`Error::InvalidInput`] if `segment_seq` or the part starts go backwards,
    /// this segmenter already cut on its own, or it is following whole-segment
    /// plans through [`follow`](Self::follow). A zero timescale cannot be
    /// passed: the parameter is a non-zero [`Timescale`].
    pub fn follow_part(
        &mut self,
        segment_seq: MediaSequence,
        part_index: broadcast_hls::PartIndex,
        start: i64,
        timescale: Timescale,
    ) -> Result<()> {
        self.follow_cut(segment_seq, part_index, start, timescale, None)
    }

    /// [`Self::follow_part`] for a part that states `states` in the leader's
    /// playlist: the follower's part states the same, whatever media it
    /// holds, and one that holds none is listed without bytes once its
    /// segment has media, so both playlists state the same time part by part
    /// (RFC 8216bis section 4.4.4.9, `GAP=YES`;
    /// `private/specs-verified/hls/ietf/rfc8216bis-low-latency.md`). The
    /// parts behind the leader's last one, at the end of the stream, state
    /// their own media.
    ///
    /// # Errors
    /// As [`Self::follow_part`].
    pub fn follow_part_stating(
        &mut self,
        segment_seq: MediaSequence,
        part_index: broadcast_hls::PartIndex,
        start: i64,
        timescale: Timescale,
        states: Duration,
    ) -> Result<()> {
        self.follow_cut(segment_seq, part_index, start, timescale, Some(states))
    }

    fn follow_cut(
        &mut self,
        segment_seq: MediaSequence,
        part_index: broadcast_hls::PartIndex,
        start: i64,
        timescale: Timescale,
        states: Option<Duration>,
    ) -> Result<()> {
        if !self.incremental {
            if !self.external_cuts && self.cut_on_its_own() {
                return Err(Error::InvalidInput(
                    "follow_part: segmenter already cut on its own; call follow_part before the first cut",
                ));
            }
            if self.current_plan.is_some() {
                return Err(Error::InvalidInput(
                    "follow_part: segmenter is following whole-segment plans",
                ));
            }
        }
        if self.incremental
            && let Some(open) = &self.current_plan
        {
            if segment_seq.value() < u64::from(open.segment_seq) {
                return Err(Error::invalid_config(
                    "segment_seq",
                    "must not go backwards",
                ));
            }
            if segment_seq.value() > u64::from(open.segment_seq) {
                self.close_incremental_segment(Some((start, timescale)))?;
            }
        }
        if !self.incremental {
            self.external_cuts = true;
            self.incremental = true;
            self.inc_next_part = 0;
            self.inc_part_count = 0;
            self.plan_states.clear();
            self.current_segment = u32::try_from(segment_seq.value()).map_err(|_| {
                Error::invalid_config("segment_seq", "exceeds the u32 segment range")
            })?;
            self.current_plan = Some(CutPlan::new(
                self.current_segment,
                start,
                timescale.get(),
                Vec::new(),
            )?);
        }
        let plan = self
            .current_plan
            .as_mut()
            .ok_or(Error::InvalidInput("follow_part: no open segment"))?;
        if let Some(last) = plan.parts.last()
            && cmp_ticks(
                start,
                timescale,
                last.start,
                last.effective_timescale(plan.timescale),
            )
            .is_lt()
        {
            return Err(Error::invalid_config(
                "part starts",
                "must be non-decreasing",
            ));
        }
        plan.parts
            .push(PartCut::new(part_index, start, Some(timescale)));
        self.plan_states.push(states);
        self.try_emit_inc_parts()
    }

    /// No sample comes after those pushed. A follower's last part with media
    /// then states what the leader's does also where its media ends before:
    /// there is no hole that the media comes back from.
    pub fn end_of_media(&mut self) {
        self.ended = true;
    }

    fn cut_on_its_own(&self) -> bool {
        let cut = |t: &TrackState| t.part_start > 0 || t.seg_base_decode() > 0;
        !self.ready.is_empty() || self.tracks.iter().any(cut)
    }

    fn try_emit_inc_parts(&mut self) -> Result<()> {
        while let Some((segment_seq, next)) = self.next_inc_part() {
            let anchor = &self.tracks[self.anchor];
            let threshold = rescale_i64(next.0, next.1, anchor.spec.timescale, Rounding::Ceil);
            let reached = anchor.pending[anchor.part_start..]
                .iter()
                .any(|s| follower_dts(s) >= threshold);
            if !reached {
                break;
            }
            let states = self.plan_states[self.inc_next_part];
            self.emit_inc_part(segment_seq, Some(next), states)?;
            self.inc_next_part += 1;
        }
        Ok(())
    }

    /// The open segment's next unemitted part and the boundary that ends it,
    /// once that boundary is known.
    fn next_inc_part(&self) -> Option<(u32, (i64, Timescale))> {
        if !self.incremental {
            return None;
        }
        let plan = self.current_plan.as_ref()?;
        let next = plan.parts.get(self.inc_next_part + 1)?;
        Some((
            plan.segment_seq,
            (next.start, next.effective_timescale(plan.timescale)),
        ))
    }

    /// Emit the samples from each track's `part_start` up to `end` (all of
    /// them when `None`) as one part, which states what the leader's part
    /// `states`, or its own media. Returns whether a part with media was
    /// produced.
    fn emit_inc_part(
        &mut self,
        segment_seq: u32,
        end: Option<(i64, Timescale)>,
        states: Option<Duration>,
    ) -> Result<bool> {
        let take_ends: Vec<usize> = self
            .tracks
            .iter()
            .map(|t| match end {
                Some((value, ts)) => {
                    let threshold = rescale_i64(value, ts, t.spec.timescale, Rounding::Ceil);
                    t.part_start
                        + t.pending[t.part_start..].partition_point(|s| follower_dts(s) < threshold)
                }
                None => t.pending.len(),
            })
            .collect();
        let active: Vec<bool> = self
            .tracks
            .iter()
            .zip(&take_ends)
            .map(|(t, &e)| e > t.part_start)
            .collect();
        let Some(first_ti) = active.iter().position(|&a| a) else {
            if let Some(states) = states {
                if self.without_media.saturating_add(states) > self.part_target() {
                    self.state_without_media(segment_seq);
                }
                self.without_media = self.without_media.saturating_add(states);
                self.state_without_media(segment_seq);
            }
            return Ok(false);
        };
        for (t, &e) in self.tracks.iter_mut().zip(&take_ends) {
            t.take_gaps(e);
        }
        self.apply_follower_origin(&active);
        self.state_without_media(segment_seq);

        let frags: Vec<FragmentTrackData<'_>> = self
            .tracks
            .iter()
            .zip(&take_ends)
            .filter(|&(t, &e)| e > t.part_start)
            .map(|(t, &e)| FragmentTrackData {
                track_id: t.spec.track_id,
                base_media_decode_time: t.part_base_decode(),
                samples: &t.pending[t.part_start..e],
            })
            .collect();
        let data_tracks: Vec<_> = self
            .tracks
            .iter()
            .filter(|t| matches!(t.spec.config, crate::pipeline::CodecConfig::Data { .. }))
            .map(|t| t.spec.track_id)
            .collect();
        let bytes = build_chunk(
            self.next_seq,
            &frags,
            self.segment_part_bytes.is_empty(),
            &[],
            &data_tracks,
        )?;
        self.next_seq += 1;
        let independent = frags
            .first()
            .is_some_and(|f| f.samples.iter().any(|s| s.flags.is_sync));
        self.segment_part_bytes.extend_from_slice(&bytes);
        let media = self.tracks[first_ti].part_start..take_ends[first_ti];
        let lasts = states
            .filter(|_| independent)
            .zip(end)
            .and_then(|(states, end)| self.lasts_before_a_hole(first_ti, &media, states, end));
        if let Some((states, lasts)) = states.zip(lasts) {
            self.without_media = states.saturating_sub(lasts);
        }
        let duration = self.state_follower_part(first_ti, media, lasts.or(states));

        for (t, &e) in self.tracks.iter_mut().zip(&take_ends) {
            t.part_start = e;
        }
        let part_index = broadcast_hls::PartIndex::new(self.inc_part_count);
        self.inc_part_count += 1;
        self.ready
            .extend(self.gap_parts.drain(..).map(LlHlsStageOutput::Part));
        self.ready.push_back(LlHlsStageOutput::Part(PartInfo {
            bytes,
            duration,
            independent,
            segment_seq,
            part_index,
            finding: None,
        }));
        Ok(true)
    }

    /// What a follower's part over `pending[media]` of `track` states: what
    /// the leader's part `states`, else its own media. Either counts in its
    /// segment.
    fn state_follower_part(
        &mut self,
        track: usize,
        media: core::ops::Range<usize>,
        states: Option<Duration>,
    ) -> Duration {
        if let Some(states) = states {
            self.follower_segment_states = self.follower_segment_states.saturating_add(states);
            return states;
        }
        let t = &self.tracks[track];
        let (ticks, scale) = (t.span(media), t.spec.timescale);
        let anchor = self.tracks[self.anchor].spec.timescale;
        self.follower_segment_media += rescale_u64(ticks, scale, anchor, Rounding::Floor);
        ticks_duration(ticks, scale)
    }

    /// How long the media `pending[media]` of `track` lasts, where it ends
    /// more than a sample before the part that `states` its time and the
    /// track has none for a part target behind the part's `end`: such a part
    /// states its media, and the rest is without. A client waits for the
    /// media that a part states (hls.js asks for the part again).
    fn lasts_before_a_hole(
        &self,
        track: usize,
        media: &core::ops::Range<usize>,
        states: Duration,
        (end, end_scale): (i64, Timescale),
    ) -> Option<Duration> {
        let t = &self.tracks[track];
        let scale = t.spec.timescale;
        let goes_on = rescale_i64(end, end_scale, scale, Rounding::Ceil)
            .saturating_add(ticks_to_i64(self.part_target_in(scale)));
        let next = t.pending.get(media.end).map(follower_dts);
        let sample = ticks_duration(t.span(media.end.saturating_sub(1)..media.end), scale);
        let lasts = ticks_duration(t.span(media.clone()), scale);
        let ends_before = !lasts.is_zero() && lasts.saturating_add(sample) < states;
        (ends_before && next.map_or(!self.ended, |next| next >= goes_on)).then_some(lasts)
    }

    /// Put the time without media that is still to be stated in a part of its
    /// own, held until a part with media follows it or the segment closes
    /// with media in it.
    fn state_without_media(&mut self, segment_seq: u32) {
        let duration = core::mem::take(&mut self.without_media);
        if duration.is_zero() {
            return;
        }
        self.follower_segment_states = self.follower_segment_states.saturating_add(duration);
        self.gap_parts.push(PartInfo {
            bytes: Vec::new(),
            duration,
            independent: false,
            segment_seq,
            part_index: broadcast_hls::PartIndex::new(self.inc_part_count),
            finding: None,
        });
        self.inc_part_count += 1;
    }

    /// Where a sample of a track in `scale` that decodes at `dts` lies on a
    /// follower's decode line; `None` without a timeline origin.
    fn placed(&self, scale: Timescale, dts: i64) -> Option<i64> {
        let (origin, origin_ts) = self.timeline_origin?;
        let origin = rescale_i64(origin, origin_ts, scale, Rounding::Floor);
        let start = ticks_to_i64(self.start_time_ns);
        let start = rescale_i64(start, Timescale::NANOS, scale, Rounding::Floor);
        Some(dts.saturating_sub(origin).saturating_add(start))
    }

    /// Where a follower's part that no leader boundary ends (the stream ended)
    /// is cut so that it lasts at most the part target; `None` once the rest
    /// fits.
    fn follower_tail_cut(&self) -> Option<(i64, Timescale)> {
        let lead = self
            .tracks
            .iter()
            .find(|t| t.part_start < t.pending.len())?;
        let scale = lead.spec.timescale;
        let target = self.part_target_in(scale);
        let rest = lead.span(lead.part_start..lead.pending.len());
        if rest <= target {
            return None;
        }
        let end = take_span(lead, target);
        let dts = lead.pending.get(end)?.timing.and_then(|t| t.dts())?;
        Some((dts, scale))
    }

    /// The advertised part target in whole ticks of `timescale`, floored so a
    /// part of that many ticks stays within it, and at least one tick.
    fn part_target_in(&self, timescale: Timescale) -> u64 {
        (u64::from(self.part_target_ms) * u64::from(timescale.get()) / MILLIS_PER_SEC).max(1)
    }

    /// Close the open incremental segment: emit its remaining parts (bounded
    /// by `end`, the next segment's start, when known) and then the whole
    /// segment over every sample starting before `end`.
    fn close_incremental_segment(&mut self, end: Option<(i64, Timescale)>) -> Result<()> {
        let Some(plan) = self.current_plan.take() else {
            self.incremental = false;
            return Ok(());
        };
        let starts: Vec<(broadcast_hls::PartIndex, (i64, Timescale))> = plan
            .parts
            .iter()
            .map(|p| {
                (
                    p.part_index,
                    (p.start, p.effective_timescale(plan.timescale)),
                )
            })
            .collect();
        for k in self.inc_next_part..starts.len() {
            let part_end = starts.get(k + 1).map(|s| s.1).or(end);
            if part_end.is_some() {
                let states = self.plan_states[k];
                self.emit_inc_part(plan.segment_seq, part_end, states)?;
                continue;
            }
            while let Some(cut) = self.follower_tail_cut() {
                if !self.emit_inc_part(plan.segment_seq, Some(cut), None)? {
                    break;
                }
            }
            self.emit_inc_part(plan.segment_seq, None, None)?;
        }
        let splits: Vec<usize> = self
            .tracks
            .iter()
            .map(|t| match end {
                Some((value, ts)) => {
                    let threshold = rescale_i64(value, ts, t.spec.timescale, Rounding::Ceil);
                    let before = t.pending.partition_point(|s| follower_dts(s) < threshold);
                    before.max(t.part_start)
                }
                None => t.pending.len(),
            })
            .collect();
        self.state_without_media(plan.segment_seq);
        let part_count = self.inc_part_count;
        self.incremental = false;
        self.inc_next_part = 0;
        self.inc_part_count = 0;
        self.finish_follower_segment(plan.segment_seq, &splits, part_count)
    }

    /// Finalize the trailing segment at end-of-stream. A no-op if nothing is
    /// buffered. Emits the final part(s) and the whole segment. In follower
    /// mode the registered plan's segment takes every remaining sample.
    ///
    /// # Errors
    /// Propagates a part/segment build failure; in follower mode also
    /// [`Error::InvalidInput`] if samples are buffered with no registered plan.
    pub fn flush(&mut self) -> Result<()> {
        if self.incremental {
            return self.close_incremental_segment(None);
        }
        if self.external_cuts {
            return match self.current_plan.take() {
                Some(current) => self.cut_follower_segment(&current, None),
                None if self.tracks.iter().any(|t| !t.pending.is_empty()) => Err(
                    Error::InvalidInput("flush: follower has buffered samples but no cut plan"),
                ),
                None => Ok(()),
            };
        }
        if self.held > 0 {
            let held = self.held;
            let track_id = self.tracks[self.anchor].spec.track_id;
            self.leave_gap(track_id, held)?;
        } else if let Some(end) = self.anchor_end_dts().filter(|_| self.unstated > 0) {
            let rest = ticks_to_i64(core::mem::take(&mut self.unstated));
            self.lead_until_anchor(end.saturating_add(rest))?;
        }
        if self.tracks.iter().any(|t| !t.pending.is_empty()) {
            self.part_out_full_parts()?;
            if self.led() > 0 && self.next_part_index > 0 {
                self.lead_last_part()?;
            }
        }
        if self.tracks.iter().any(|t| !t.pending.is_empty()) {
            self.finish_segment()?;
        } else if self.next_part_index > 0 {
            self.close_led_segment()?;
        }
        Ok(())
    }

    /// Emit the segment described by `plan`: every buffered sample starting
    /// before `end` (all of them when `end` is `None`), split into parts at
    /// the plan's part starts.
    fn cut_follower_segment(
        &mut self,
        plan: &CutPlan,
        end: Option<(i64, Timescale)>,
    ) -> Result<()> {
        let part_starts: Vec<(broadcast_hls::PartIndex, i64, Timescale)> = if plan.parts.is_empty()
        {
            vec![(
                broadcast_hls::PartIndex::ZERO,
                plan.segment_start,
                plan.timescale,
            )]
        } else {
            plan.parts
                .iter()
                .map(|p| (p.part_index, p.start, p.effective_timescale(plan.timescale)))
                .collect()
        };
        let nparts = part_starts.len();

        // bounds[track][k]..bounds[track][k + 1] is part k's sample range; the
        // first part also takes samples before its own start.
        let mut bounds: Vec<Vec<usize>> = Vec::with_capacity(self.tracks.len());
        for t in &self.tracks {
            let before = |limit: Option<(i64, Timescale)>, upto: usize| match limit {
                Some((value, ts)) => {
                    let threshold = rescale_i64(value, ts, t.spec.timescale, Rounding::Ceil);
                    t.pending[..upto].partition_point(|s| follower_dts(s) < threshold)
                }
                None => upto,
            };
            let split = before(end, t.pending.len());
            let mut b = Vec::with_capacity(nparts + 1);
            b.push(0);
            for &(_, start, ts) in &part_starts[1..] {
                b.push(before(Some((start, ts)), split));
            }
            b.push(split);
            bounds.push(b);
        }

        for (t, b) in self.tracks.iter_mut().zip(&bounds) {
            t.take_gaps(b[nparts]);
        }
        let active: Vec<bool> = bounds.iter().map(|b| b[nparts] > 0).collect();
        self.apply_follower_origin(&active);

        let mut cumulative: Vec<Vec<u64>> = Vec::with_capacity(self.tracks.len());
        for (t, b) in self.tracks.iter().zip(&bounds) {
            let mut cum = Vec::with_capacity(b[nparts] + 1);
            cum.push(0u64);
            for index in 0..b[nparts] {
                let last = cum[cum.len() - 1];
                cum.push(last + t.span(index..index + 1));
            }
            cumulative.push(cum);
        }

        let seg_seq = plan.segment_seq;
        self.inc_part_count = 0;
        for k in 0..nparts {
            let frags: Vec<FragmentTrackData<'_>> = self
                .tracks
                .iter()
                .enumerate()
                .filter(|(ti, _)| bounds[*ti][k + 1] > bounds[*ti][k])
                .map(|(ti, t)| FragmentTrackData {
                    track_id: t.spec.track_id,
                    base_media_decode_time: t.seg_base_decode() + cumulative[ti][bounds[ti][k]],
                    samples: &t.pending[bounds[ti][k]..bounds[ti][k + 1]],
                })
                .collect();
            let Some(first) = frags.first() else {
                continue;
            };
            let data_tracks: Vec<_> = self
                .tracks
                .iter()
                .filter(|t| matches!(t.spec.config, crate::pipeline::CodecConfig::Data { .. }))
                .map(|t| t.spec.track_id)
                .collect();
            let bytes = build_chunk(
                self.next_seq,
                &frags,
                self.segment_part_bytes.is_empty(),
                &[],
                &data_tracks,
            )?;
            self.next_seq += 1;
            let first_ti = self
                .tracks
                .iter()
                .position(|t| t.spec.track_id == first.track_id)
                .ok_or(Error::UnannouncedTrack {
                    track: first.track_id,
                })?;
            let independent = first.samples.iter().any(|s| s.flags.is_sync);
            let media = bounds[first_ti][k]..bounds[first_ti][k + 1];
            let duration = self.state_follower_part(first_ti, media, None);
            self.segment_part_bytes.extend_from_slice(&bytes);
            self.ready.push_back(LlHlsStageOutput::Part(PartInfo {
                bytes,
                duration,
                independent,
                segment_seq: seg_seq,
                part_index: broadcast_hls::PartIndex::new(self.inc_part_count),
                finding: None,
            }));
            self.inc_part_count += 1;
        }

        let splits: Vec<usize> = bounds.iter().map(|b| b[nparts]).collect();
        let part_count = core::mem::take(&mut self.inc_part_count);
        self.finish_follower_segment(seg_seq, &splits, part_count)
    }

    /// Anchor each active track's first follower segment to the shared
    /// timeline origin: its `tfdt` starts at the first sample's decode time
    /// minus the origin, also after a silent stretch (`gap_pending`).
    fn apply_follower_origin(&mut self, active: &[bool]) {
        let Some((origin, origin_ts)) = self.timeline_origin else {
            return;
        };
        for (t, &is_active) in self.tracks.iter_mut().zip(active) {
            if !is_active || (t.origin_applied && !t.gap_pending) {
                continue;
            }
            t.origin_applied = true;
            t.gap_pending = false;
            let first = follower_dts(&t.pending[0]);
            let offset = i128::from(first) * i128::from(origin_ts.get())
                - i128::from(origin) * i128::from(t.spec.timescale.get());
            let ticks = offset / i128::from(origin_ts.get())
                + i128::from(self.start_time_ns) * i128::from(t.spec.timescale.get())
                    / i128::from(NANOS_PER_SEC);
            let placed = u64::try_from(ticks).unwrap_or(0);
            t.pending.skip(placed.saturating_sub(t.pending.start()));
        }
    }

    /// Emit the whole segment over `pending[..splits[track]]` of every track
    /// and drop those samples. A track with no samples in the segment is
    /// marked so its next segment re-anchors to the origin; nothing is
    /// emitted when no track has any. A follower's segment states no media
    /// start: DASH is served from the programme's own segments.
    fn finish_follower_segment(
        &mut self,
        segment_seq: u32,
        splits: &[usize],
        part_count: u32,
    ) -> Result<()> {
        for (t, &split) in self.tracks.iter_mut().zip(splits) {
            if split == 0 {
                t.gap_pending = true;
                // The track's next sample opens a new timeline, as its `tfdt`
                // is re-anchored: a part never states the silence before it
                // as the span of its first sample (#4982).
                t.pending.restart_at_front();
            }
        }
        let media = core::mem::take(&mut self.follower_segment_media);
        let media = ticks_duration(media, self.tracks[self.anchor].spec.timescale);
        let duration = core::mem::take(&mut self.follower_segment_states).saturating_add(media);
        if splits.iter().all(|&b| b == 0) {
            self.gap_parts.clear();
            return Ok(());
        }
        self.ready
            .extend(self.gap_parts.drain(..).map(LlHlsStageOutput::Part));
        let mut bytes = core::mem::take(&mut self.segment_part_bytes);
        if bytes.is_empty() {
            let seg_frags: Vec<FragmentTrackData<'_>> = self
                .tracks
                .iter()
                .zip(splits)
                .filter(|&(_, &b)| b > 0)
                .map(|(t, &b)| FragmentTrackData {
                    track_id: t.spec.track_id,
                    base_media_decode_time: t.seg_base_decode(),
                    samples: &t.pending[..b],
                })
                .collect();
            let data_tracks: Vec<_> = self
                .tracks
                .iter()
                .filter(|t| matches!(t.spec.config, crate::pipeline::CodecConfig::Data { .. }))
                .map(|t| t.spec.track_id)
                .collect();
            bytes = build_chunk(self.next_seq, &seg_frags, true, &[], &data_tracks)?;
            self.next_seq += 1;
        }
        self.ready.push_back(LlHlsStageOutput::Segment(SegmentInfo {
            bytes,
            duration,
            segment_seq,
            part_count,
            discontinuous: core::mem::take(&mut self.pending_discontinuity),
            media_start: None,
        }));

        for (t, &split) in self.tracks.iter_mut().zip(splits) {
            t.part_start = split;
            t.drop_parted();
        }
        Ok(())
    }

    /// Start recording the boundaries of every segment this segmenter cuts, so
    /// a follower can be fed the same cuts through
    /// [`take_ready_cut_plans`](Self::take_ready_cut_plans). Off by default; once
    /// on, the caller must drain the plans or they accumulate.
    pub fn record_cuts(&mut self) {
        self.record_cuts = true;
    }

    /// Start `track_id`'s decode clock at `base` media-timescale ticks instead
    /// of zero, so a track that starts later than the others keeps that offset
    /// on the one timeline every track of a programme shares: its first segment's
    /// `tfdt` (and its first part's) is `base`. Call before the first
    /// [`push`](Self::push) of that track's first sample; set it once per track.
    ///
    /// # Errors
    /// [`Error::UnannouncedTrack`] when `track_id` is not one of the
    /// segmenter's tracks; [`Error::TrackAlreadyStarted`] once the track has
    /// taken a sample.
    pub fn set_start_decode_time(&mut self, track_id: TrackId, base: u64) -> Result<()> {
        let index = self.index_of(track_id)?;
        if self.tracks[index].started {
            return Err(Error::TrackAlreadyStarted { track: track_id });
        }
        if index == self.anchor {
            if let Some(end) = self.resumed_end {
                self.lead_until_anchor(end.saturating_add(ticks_to_i64(base)))?;
            }
            if self.stated_end < base {
                self.stated_end = base;
                self.segment_from = base;
            }
        }
        self.tracks[index].pending.start_at(base);
        Ok(())
    }

    /// Start every track's decode clock at `start` instead of zero: the first
    /// segment's `tfdt` (and its first part's) is `start` in the track's own
    /// timescale, so a run that continues an earlier one (a source reconnect)
    /// carries on from where it ended. Call before the first
    /// [`push`](Self::push); a no-op for a segmenter that already took
    /// samples.
    pub fn set_start_time(&mut self, start: Duration) {
        if self.tracks.iter().any(|t| t.started) {
            return;
        }
        self.start_time_ns = u64::try_from(start.as_nanos()).unwrap_or(u64::MAX);
        for t in &mut self.tracks {
            let ticks = start
                .as_nanos()
                .saturating_mul(u128::from(t.spec.timescale.get()))
                / u128::from(NANOS_PER_SEC);
            t.pending.start_at(u64::try_from(ticks).unwrap_or(u64::MAX));
        }
        self.stated_end = self.tracks[self.anchor].part_base_decode();
        self.segment_from = self.stated_end;
    }

    /// Every track's decode clock goes on `by` later: time for which the
    /// source had nothing, which no part and no segment states, though the
    /// samples' decode times count it. Call after a
    /// [`MuxInput::Discontinuity`] with no named track, before the next
    /// sample.
    pub fn start_later(&mut self, by: Duration) {
        for t in &mut self.tracks {
            let nanos = u64::try_from(by.as_nanos()).unwrap_or(u64::MAX);
            let scale = t.spec.timescale;
            t.pending.skip(rescale_u64(
                nanos,
                Timescale::NANOS,
                scale,
                Rounding::Nearest,
            ));
        }
        self.stated_end = self.tracks[self.anchor].part_base_decode();
        self.segment_from = self.stated_end;
    }

    /// Align a follower's timeline with its leader's (issue #1428 slice 2b).
    ///
    /// The first segment each track emits in follower mode starts its
    /// `tfdt` at that track's first sample's decode time minus the origin
    /// (the leader's first segment start, rescaled into the track's
    /// timescale, floored at zero), rather than at zero. Later segments
    /// continue contiguously from there. A no-op for a segmenter that is not
    /// following, and never consulted by a leader.
    pub fn set_timeline_origin(&mut self, origin_dts: i64, origin_timescale: Timescale) {
        self.timeline_origin = Some((origin_dts, origin_timescale));
    }

    /// Remove and return the [`CutPlan`] of every segment finished since the
    /// last call, in order. Each plan carries the segment's sequence number and
    /// the absolute decode time of its first anchor-track sample (and of each
    /// part's), in the anchor track's timescale. Empty unless
    /// [`record_cuts`](Self::record_cuts) was called.
    pub fn take_ready_cut_plans(&mut self) -> Vec<CutPlan> {
        self.ready_cuts.drain(..).collect()
    }

    /// Start handing out each part boundary as its part closes, for
    /// [`take_ready_part_cuts`](Self::take_ready_part_cuts). Independent of
    /// [`record_cuts`](Self::record_cuts); once on, the caller must drain the
    /// boundaries or they accumulate.
    pub fn record_part_cuts(&mut self) {
        self.record_part_cuts = true;
    }

    /// Remove and return every part boundary handed out since the last call, in
    /// the order the parts closed. Each carries the segment's media sequence
    /// number, the part index and the part's first-sample decode time.
    pub fn take_ready_part_cuts(&mut self) -> Vec<PartCutReady> {
        self.ready_part_cuts.drain(..).map(|(cut, _)| cut).collect()
    }

    /// [`Self::take_ready_part_cuts`], each boundary with the time its part
    /// states in this segmenter's playlist, for
    /// [`Self::follow_part_stating`]. Both take from the same queue.
    pub fn take_ready_stated_cuts(&mut self) -> Vec<(PartCutReady, Duration)> {
        self.ready_part_cuts.drain(..).collect()
    }

    /// Remove and return every part finished since the last call, in order.
    /// Any not-yet-taken segments remain queued (retrievable via
    /// [`take_ready_segments`](Self::take_ready_segments) or `Stage::poll`),
    /// in their original relative order.
    pub fn take_ready_parts(&mut self) -> Vec<PartInfo> {
        let mut parts = Vec::new();
        let mut remaining = VecDeque::with_capacity(self.ready.len());
        for item in self.ready.drain(..) {
            match item {
                LlHlsStageOutput::Part(p) => parts.push(p),
                other => remaining.push_back(other),
            }
        }
        self.ready = remaining;
        parts
    }

    /// Remove and return every full segment finished since the last call, in
    /// order — distinct from the parts. Any not-yet-taken parts remain
    /// queued (retrievable via [`take_ready_parts`](Self::take_ready_parts)
    /// or `Stage::poll`), in their original relative order.
    pub fn take_ready_segments(&mut self) -> Vec<SegmentInfo> {
        let mut segments = Vec::new();
        let mut remaining = VecDeque::with_capacity(self.ready.len());
        for item in self.ready.drain(..) {
            match item {
                LlHlsStageOutput::Segment(s) => segments.push(s),
                other => remaining.push_back(other),
            }
        }
        self.ready = remaining;
        segments
    }

    /// Finalize the current segment: flush its remaining un-parted samples as a
    /// final part, emit the whole segment, then open the next segment.
    fn finish_segment(&mut self) -> Result<()> {
        let segment_start = {
            let t = &self.tracks[self.anchor];
            t.pending
                .first()
                .and_then(|s| s.timing.and_then(|t| t.dts()))
                .unwrap_or_else(|| ticks_to_i64(t.seg_base_decode()))
        };
        self.part_out_full_parts()?;
        if self.segment_span() == 0 && self.next_part_index == 0 && self.anchor_unparted() == 0 {
            self.emit_anchorless_parts()?;
        }
        if self.tracks.iter().any(|t| t.part_start < t.pending.len()) {
            self.emit_part(true, true)?;
        }

        debug_assert!(
            self.segment_part_bytes.is_empty()
                || self.tracks.iter().all(|t| t.part_start == t.pending.len()),
            "every buffered sample must be in a part before the segment is built"
        );
        let mut seg_bytes = core::mem::take(&mut self.segment_part_bytes);
        let without_parts = self.next_part_index == 0;
        if without_parts {
            seg_bytes = {
                let frags: Vec<FragmentTrackData<'_>> = self
                    .tracks
                    .iter()
                    .filter(|t| !t.pending.is_empty())
                    .map(|t| FragmentTrackData {
                        track_id: t.spec.track_id,
                        base_media_decode_time: t.seg_base_decode(),
                        samples: &t.pending,
                    })
                    .collect();
                let data_tracks: Vec<_> = self
                    .tracks
                    .iter()
                    .filter(|t| matches!(t.spec.config, crate::pipeline::CodecConfig::Data { .. }))
                    .map(|t| t.spec.track_id)
                    .collect();
                let bytes = build_chunk(self.next_seq, &frags, true, &[], &data_tracks)?;
                self.next_seq += 1;
                bytes
            };
        }

        let anchor_span = self.segment_span();
        let (stating, stated_ticks) = self.stating_span(|i, t| {
            if i == self.anchor {
                anchor_span
            } else {
                t.pending.span(t.pending.len())
            }
        });
        let duration = if without_parts {
            ticks_duration(stated_ticks, self.tracks[stating].spec.timescale)
        } else {
            self.parts_duration()
        };
        for t in &mut self.tracks {
            t.part_start = t.pending.len();
        }
        if without_parts {
            let end = self.tracks[self.anchor].part_base_decode();
            self.stated_end = self.stated_end.max(end);
        }
        self.part_deferred = false;
        self.close_segment(seg_bytes, duration, segment_start)
    }

    /// The open segment is `bytes`, lasts `duration` and starts at `start` of the
    /// anchor's clock: the samples that its parts took are gone, and the next
    /// one begins where its parts end.
    fn close_segment(&mut self, bytes: Vec<u8>, duration: Duration, start: i64) -> Result<()> {
        let part_count = if bytes.is_empty() {
            0
        } else {
            self.next_part_index
        };
        // A segmenter that has stated no time yet starts its first segment at the anchor's first sample.
        let from = if self.segment_from == 0 {
            self.tracks[self.anchor].seg_base_decode()
        } else {
            self.segment_from
        };
        let media_start = Some(ticks_duration(
            from,
            self.tracks[self.anchor].spec.timescale,
        ));
        self.ready.push_back(LlHlsStageOutput::Segment(SegmentInfo {
            bytes,
            duration,
            segment_seq: self.current_segment,
            part_count,
            discontinuous: core::mem::take(&mut self.pending_discontinuity),
            media_start,
        }));
        if self.record_cuts {
            let cuts = core::mem::take(&mut self.current_cuts);
            self.ready_cuts.push_back(CutPlan::new(
                self.current_segment,
                start,
                self.tracks[self.anchor].spec.timescale.get(),
                cuts,
            )?);
        }
        for t in &mut self.tracks {
            t.drop_parted();
        }
        self.gap_parts.clear();
        self.stated_beside = Duration::ZERO;
        self.segment_from = self.stated_end;
        self.anchorless_leader = None;
        self.current_segment += 1;
        self.next_part_index = 0;
        Ok(())
    }

    /// The most of the anchor's media the next part takes, in its ticks: up
    /// to a part target beyond where the parts state time.
    fn part_budget(&self) -> u64 {
        let base = self.tracks[self.anchor].part_base_decode();
        self.stated_end
            .saturating_add(self.part_target_ticks)
            .saturating_sub(base)
    }

    /// The time that parts cut without the anchor
    /// ([`Self::lead_without_anchor`]) state beyond its media so far, in its
    /// ticks.
    pub fn led_ticks(&self) -> u64 {
        self.stated_end.saturating_sub(self.pushed_end())
    }

    /// The same beyond its media in parts.
    fn led(&self) -> u64 {
        let base = self.tracks[self.anchor].part_base_decode();
        self.stated_end.saturating_sub(base)
    }

    /// Where the anchor's pushed media ends on the clock of its samples.
    fn anchor_end_dts(&self) -> Option<i64> {
        self.tracks[self.anchor]
            .pending
            .end_dts()
            .or(self.resumed_end)
    }

    /// Where `dts`, a time on the clock of the anchor's samples, is on its
    /// decode timeline; its pushed media ends at `end_dts`.
    fn on_timeline(&self, dts: i64, end_dts: i64) -> i64 {
        dts.saturating_sub(end_dts)
            .saturating_add(ticks_to_i64(self.pushed_end()))
    }

    /// Where the anchor's pushed media ends on its decode timeline.
    fn pushed_end(&self) -> u64 {
        self.tracks[self.anchor].pending.end()
    }

    /// What the open segment spans on the anchor's timeline: the time its
    /// parts state and the anchor's media beyond them.
    fn segment_span(&self) -> u64 {
        let end = self.stated_end.max(self.pushed_end());
        end.saturating_sub(self.segment_from)
    }

    /// What the parts of the open segment state together: its duration (RFC
    /// 8216bis section 4.4.4.9;
    /// `private/specs-verified/hls/ietf/rfc8216bis-low-latency.md`).
    fn parts_duration(&self) -> Duration {
        let scale = self.tracks[self.anchor].spec.timescale;
        let on_timeline = self.stated_end.saturating_sub(self.segment_from);
        ticks_duration(on_timeline, scale).saturating_add(self.stated_beside)
    }

    /// The anchor's span not yet in a part, in its own ticks.
    fn anchor_unparted(&self) -> u64 {
        let t = &self.tracks[self.anchor];
        t.pending.end() - t.part_base_decode()
    }

    /// The programme has media up to `until`, a time on the clock of the
    /// anchor's samples in the anchor's ticks, and the anchor has none there:
    /// it is lost or late. Parts of the part target are cut without it as
    /// long as one fits before `until`, each with what the other tracks have
    /// for its time. The first one also takes the anchor's samples not yet in
    /// a part. They stand in the open segment, which ends at the segment
    /// target when no key frame came to end it (RFC 8216bis section 4.4.4.9;
    /// `private/specs-verified/hls/ietf/rfc8216bis-low-latency.md`).
    ///
    /// Called while the anchor is silent or when its next sample shows the
    /// loss, it cuts the same parts. Media of the anchor that comes for time
    /// the parts stated already rides in the next part and adds no duration.
    /// A segmenter whose only track is the anchor hands out the cuts
    /// ([`Self::take_ready_part_cuts`]) and closes segments without bytes.
    ///
    /// # Errors
    /// A part or segment build failure;
    /// [`LimitExceeded`](Error::LimitExceeded), and nothing cut, when the
    /// time up to `until` is more parts than [`PendingLimits::max_samples`]
    /// lets a track hold samples.
    pub fn lead_without_anchor(&mut self, until: i64) -> Result<()> {
        self.lead_towards(until)?;
        self.close_full_led_segment()
    }

    /// Cut the parts without the anchor that fit before `until`
    /// ([`Self::lead_without_anchor`]).
    fn lead_towards(&mut self, until: i64) -> Result<()> {
        let Some(end_dts) = self.anchor_end_dts().filter(|_| !self.external_cuts) else {
            return Ok(());
        };
        let ahead = until
            .saturating_sub(end_dts)
            .saturating_sub(ticks_to_i64(self.led_ticks()));
        let parts = u64::try_from(ahead)
            .unwrap_or(0)
            .checked_div(self.part_target_ticks)
            .unwrap_or(0);
        let most = u64::try_from(self.pending_limits.max_samples.get()).unwrap_or(u64::MAX);
        if parts > most {
            return Err(Error::LimitExceeded(
                broadcast_core::error::LimitExceeded::new(
                    "parts cut without the anchor",
                    most,
                    parts,
                ),
            ));
        }
        self.part_out_full_parts()?;
        loop {
            let unparted = self.anchor_unparted();
            let pushed_end = self.pushed_end();
            let stated_end = self.stated_end;
            let reach = self.on_timeline(until, end_dts);
            if reach <= ticks_to_i64(stated_end.max(pushed_end)) {
                return Ok(());
            }
            let first = self.led() == 0;
            let parted = self
                .segment_span()
                .saturating_sub(if first { unparted } else { 0 });
            let room = self.target_ticks.saturating_sub(parted);
            let step = match room {
                0 => self.part_target_ticks,
                room => self.part_target_ticks.min(room).max(unparted),
            };
            let next = stated_end.saturating_add(step);
            // The short part that fills the segment would not be its last one
            // when the rest fits in too, and holds a late picture.
            let rest = u64::try_from(reach).unwrap_or(0).saturating_sub(next);
            let next = if step + rest < self.part_target_ticks
                && self.rounds_as_the_target(rest)
                && self.holds_late_media(&self.ends_before(next))
            {
                next + rest
            } else {
                next
            };
            if next < pushed_end || ticks_to_i64(next) > reach {
                return Ok(());
            }
            if room == 0 && self.next_part_index > 0 {
                self.close_led_segment()?;
                continue;
            }
            let take_ends = self.ends_before(next);
            let short = step < self.part_target_ticks && self.next_part_index > 0 && unparted == 0;
            if short && !self.others_have_media(&take_ends) {
                self.close_led_segment()?;
                continue;
            }
            self.part_deferred = false;
            let independent = self.any_sync(&take_ends);
            self.publish_led_part(&take_ends, stated_end, next, independent)?;
        }
    }

    /// The open segment ends when it is full and parts cut without the
    /// anchor state time beyond its media.
    fn close_full_led_segment(&mut self) -> Result<()> {
        let stated = self.stated_end.saturating_sub(self.segment_from);
        if self.led() > 0 && stated >= self.target_ticks {
            self.close_led_segment()?;
        }
        Ok(())
    }

    /// Whether a part that ends at `take_ends` holds a sample of a track other
    /// than the anchor, where there is one.
    fn others_have_media(&self, take_ends: &[usize]) -> bool {
        let of_tracks = self.tracks.iter().zip(take_ends).enumerate();
        let mut others = of_tracks.filter(|(i, _)| *i != self.anchor).peekable();
        others.peek().is_none() || others.any(|(_, (t, end))| *end > t.part_start)
    }

    /// The anchor has media again at `resumes`, a time on the clock of its
    /// samples in its ticks: the parts cut without it
    /// ([`Self::lead_without_anchor`]) go on up to there, the last one
    /// shorter than the part target; the anchor's next part states that rest
    /// where no other track has media for it, or where the part would hold
    /// late media of the anchor and be shorter than 85% of the target. Nothing is cut before the
    /// anchor's first sample. Call before [`Self::leave_gap`] for the anchor.
    ///
    /// # Errors
    /// As [`Self::lead_without_anchor`].
    pub fn lead_until_anchor(&mut self, resumes: i64) -> Result<()> {
        self.lead_towards(resumes)?;
        let Some(end_dts) = self.anchor_end_dts().filter(|_| !self.external_cuts) else {
            return Ok(());
        };
        let stated_end = self.stated_end;
        let reach = u64::try_from(self.on_timeline(resumes, end_dts)).unwrap_or(0);
        let rest = reach.saturating_sub(stated_end);
        // The anchor's next part holds a sample more than the rest.
        let too_much = rest.saturating_add(self.anchor_last_frame) > self.part_target_ticks;
        if rest > 0 && (self.led() > 0 || too_much) {
            if !self.rounds_as_the_target(rest) {
                self.close_full_led_segment()?;
            }
            let take_ends = self.ends_before(reach);
            let independent = self.any_sync(&take_ends);
            let short = self.holds_late_media(&take_ends) && reach < self.least_part_end();
            if !short && (too_much || self.others_have_media(&take_ends)) {
                self.publish_led_part(&take_ends, stated_end, reach, independent)?;
            }
        }
        self.close_full_led_segment()
    }

    /// Take out the anchor's samples that no part has yet and whose time the
    /// parts cut without it ([`Self::lead_without_anchor`]) stated already;
    /// how many. For the caller that knows that the anchor's media goes on
    /// after a hole: the pictures before the hole that come only now, as a
    /// demuxer hands them on, would lie in a part of a later time. Call
    /// before [`Self::lead_until_anchor`].
    ///
    /// None where the segments hold other tracks too: a player has one source
    /// buffer for all of them, and without the picture that lasts through the
    /// hole its buffered range ends there (hls.js stands until it jumps).
    pub fn leave_out_late(&mut self) -> usize {
        if self.external_cuts || self.led() == 0 || self.tracks.len() > 1 {
            return 0;
        }
        let stated = self.stated_end;
        let t = &mut self.tracks[self.anchor];
        let late = (t.part_start..t.pending.len())
            .take_while(|&index| t.pending.end_of(index + 1) <= stated)
            .count();
        t.pending.drain(t.part_start..t.part_start + late);
        if t.part_start == t.pending.len() {
            self.held = 0;
        }
        late
    }

    /// Whether a segment that lasts `more` ticks of the anchor beyond the target
    /// rounds to the same whole seconds as the target does (RFC 8216bis section
    /// 4.4.3.1: `EXTINF`, rounded, is no more than the target duration).
    fn rounds_as_the_target(&self, more: u64) -> bool {
        let scale = u64::from(self.tracks[self.anchor].spec.timescale.get());
        let whole = |ticks: u64| ticks.saturating_add(scale / ROUNDING_DIVISOR) / scale;
        whole(self.target_ticks.saturating_add(more)) <= whole(self.target_ticks)
    }

    /// Where a part that ends at the decode time `end` of the anchor's ticks
    /// ends in each track: all the anchor has, and of the others the samples
    /// that end by then.
    fn ends_before(&self, end: u64) -> Vec<usize> {
        let scale = self.tracks[self.anchor].spec.timescale;
        self.tracks
            .iter()
            .enumerate()
            .map(|(i, t)| {
                if i == self.anchor {
                    return t.pending.len();
                }
                let end = rescale_u64(end, scale, t.spec.timescale, Rounding::Floor);
                match end.checked_sub(t.part_base_decode()) {
                    Some(span) if span > 0 => take_span_within(t, span),
                    _ => t.part_start,
                }
            })
            .collect()
    }

    /// Whether a part cut without the anchor that ends at `take_ends` holds
    /// late media of it, and no key frame: 85% of the part target holds for
    /// it, as it is not independent.
    fn holds_late_media(&self, take_ends: &[usize]) -> bool {
        let anchor = &self.tracks[self.anchor];
        take_ends[self.anchor] > anchor.part_start && !anchor.sync_before(take_ends[self.anchor])
    }

    /// Whether a part that ends at `take_ends` starts on a sync sample: of the
    /// anchor when it has samples in the part, else of any track.
    fn any_sync(&self, take_ends: &[usize]) -> bool {
        let sync = |i: usize| self.tracks[i].sync_before(take_ends[i]);
        if take_ends[self.anchor] > self.tracks[self.anchor].part_start {
            sync(self.anchor)
        } else {
            (0..self.tracks.len()).any(sync)
        }
    }

    /// Close the open segment over the parts it has; what no part took goes
    /// in the next one.
    fn close_led_segment(&mut self) -> Result<()> {
        let duration = self.parts_duration();
        let bytes = core::mem::take(&mut self.segment_part_bytes);
        let start = self.current_cuts.first().map_or(0, |cut| cut.start);
        self.close_segment(bytes, duration, start)
    }

    /// Whether the open segment follows a break and its pictures begin without
    /// a key frame: it ends at the first one, else it would last too long.
    fn broke_off_key(&self) -> bool {
        let first = self.tracks[self.anchor].pending.first();
        self.pending_discontinuity && first.is_some_and(|s| !s.flags.is_sync)
    }

    /// Cut the regular parts the buffered anchor samples hold beyond the part
    /// budget, without waiting for a closed boundary to be final, and leave the
    /// rest (at most one part's worth, or what drains the anchor) unparted.
    fn part_out_full_parts(&mut self) -> Result<()> {
        while self.anchor_unparted() > self.part_budget() && !self.part_drains_anchor(true) {
            let before = self.next_part_index;
            self.emit_part(false, true)?;
            if self.next_part_index == before {
                break;
            }
        }
        Ok(())
    }

    /// The span of the samples no part has taken in the tracks beside the
    /// anchor, in the anchor's ticks, and the track that states it.
    fn unparted_beside_anchor(&self) -> (usize, u64) {
        let anchor = self.anchor;
        let unparted = |t: &TrackState| t.span(t.part_start..t.pending.len());
        let (leader, span) = self.stating_span(|i, t| if i == anchor { 0 } else { unparted(t) });
        let ticks = rescale_u64(
            span,
            self.tracks[leader].spec.timescale,
            self.tracks[anchor].spec.timescale,
            Rounding::Floor,
        );
        (leader, ticks)
    }

    /// The segment closes for good (a break, the end of the stream): the
    /// samples of the other tracks that the parts cut without the anchor left
    /// over go in more such parts, the last one shorter than the part target.
    fn lead_last_part(&mut self) -> Result<()> {
        let scale = self.tracks[self.anchor].spec.timescale;
        let unparted = |(_, t): &(usize, &TrackState)| t.part_start < t.pending.len();
        let ends = self
            .tracks
            .iter()
            .enumerate()
            .filter(unparted)
            .map(|(i, t)| {
                let count = t.pending.len();
                let lasts = t.span(count - 1..count);
                let beyond = lasts.saturating_sub(self.part_target_in(t.spec.timescale));
                let end = t.pending.end().saturating_sub(beyond);
                let end = rescale_u64(end, t.spec.timescale, scale, Rounding::Floor);
                (end, i)
            });
        let last = ends.filter(|(_, i)| *i != self.anchor).max();
        let Some((end_dts, (end, leader))) = self.anchor_end_dts().zip(last) else {
            return Ok(());
        };
        let beyond = ticks_to_i64(end.saturating_sub(self.pushed_end()));
        self.lead_towards(end_dts.saturating_add(beyond))?;
        let from = self.stated_end.max(self.pushed_end());
        let take_ends: Vec<usize> = self.tracks.iter().map(|t| t.pending.len()).collect();
        if end <= from || self.tracks[leader].part_start == take_ends[leader] {
            return Ok(());
        }
        let independent = self.any_sync(&take_ends);
        self.publish_led_part(&take_ends, from, end, independent)
    }

    /// Publish a part cut without the anchor over the tracks' samples up to
    /// `take_ends`, from `from` to `end` of the anchor's timeline.
    fn publish_led_part(
        &mut self,
        take_ends: &[usize],
        from: u64,
        end: u64,
        independent: bool,
    ) -> Result<()> {
        let Some(end_dts) = self.anchor_end_dts() else {
            return Ok(());
        };
        let scale = self.tracks[self.anchor].spec.timescale;
        let cut_start = end_dts
            .saturating_add(ticks_to_i64(from))
            .saturating_sub(ticks_to_i64(self.pushed_end()));
        let ticks = end.saturating_sub(self.stated_end);
        let duration = ticks_duration(ticks, scale);
        // Any part cut without the anchor may be short: what is left before it returns.
        let finding = self.unfit_part(self.anchor, cut_start, ticks, duration, independent, true);
        self.publish_part_until(take_ends, end, independent, finding, (cut_start, scale))
    }

    /// The track a segment (or part) states its duration from and that span in
    /// the track's own ticks: the anchor when `span` gives it any time, else the
    /// most preferred media type that has some ([`stating_track`]). A span of
    /// none at all is the anchor's, zero.
    fn stating_span(&self, span: impl Fn(usize, &TrackState) -> u64) -> (usize, u64) {
        let spans: Vec<(MediaPreference, u64)> = self
            .tracks
            .iter()
            .enumerate()
            .map(|(i, t)| (MediaPreference::of(&t.spec.config), span(i, t)))
            .collect();
        match stating_track(Some(self.anchor), &spans) {
            Some(index) => (index, spans[index].1),
            None => (self.anchor, 0),
        }
    }

    fn observe_frame(&mut self, elapsed: u64) {
        let Some(grid) = self.frame_probe.observe(elapsed) else {
            return;
        };
        let spread = grid.longest - grid.shortest;
        let hi = grid.longest + spread;
        let lo = grid.shortest.saturating_sub(spread);
        if lo == 0 || lo * PERCENT_SCALE < hi * PART_MIN_PERCENT {
            return;
        }
        let floor_frames = self.part_target_ticks / hi;
        if floor_frames >= 1
            && floor_frames * lo * PERCENT_SCALE >= self.part_target_ticks * PART_MIN_PERCENT
        {
            if (floor_frames - 1) * hi < floor_frames * lo {
                self.part_trigger_ticks = floor_frames * lo;
            }
            return;
        }
        let frames = self.part_target_ticks.div_ceil(hi).max(1);
        if (frames - 1) * hi >= frames * lo {
            return;
        }
        let timescale = u64::from(self.tracks[self.anchor].spec.timescale.get());
        let ms = (frames * hi * MILLIS_PER_SEC).div_ceil(timescale);
        let Ok(ms) = u32::try_from(ms) else {
            return;
        };
        self.part_target_ms = ms;
        self.part_target_ticks = u64::from(ms) * timescale / MILLIS_PER_SEC;
        self.part_trigger_ticks = frames * lo;
    }

    /// Whether emitting a part now could leave the segment's final part with
    /// no anchor time: it would hold samples of the other tracks and state
    /// nothing. Such a part is held back (see `part_deferred`).
    fn would_end_with_empty_anchor_tail(&self) -> bool {
        if self.tracks.len() == 1 && self.segment_span() < self.target_ticks {
            return false;
        }
        self.part_drains_anchor(false)
    }

    /// Whether the next regular part would leave no anchor time behind it:
    /// it takes every buffered anchor sample, or the ones it leaves add none.
    fn part_drains_anchor(&self, sealed: bool) -> bool {
        let t = &self.tracks[self.anchor];
        let limit = take_span(t, self.anchor_unparted().min(self.part_budget()));
        let PartEnd::At(end) = self.part_end(limit, sealed) else {
            return false;
        };
        if end >= t.pending.len() {
            return true;
        }
        t.span(end..t.pending.len()) == 0
    }

    /// Where a part that another one follows ends at the earliest, on the
    /// anchor's timeline: it lasts 85% of the part target.
    fn least_part_end(&self) -> u64 {
        let least = (self.part_target_ticks * PART_MIN_PERCENT).div_ceil(PERCENT_SCALE);
        self.stated_end.saturating_add(least)
    }

    /// Whether a part with `media` ticks of the anchor, the `last` picture
    /// among them, states time only up to the part target and leaves the rest
    /// to the part after it.
    fn overhangs(&self, media: u64, last: u64) -> bool {
        let over = media.saturating_sub(self.part_budget());
        over > 0 && over.max(last) <= self.part_target_ticks
    }

    /// Where the part that starts at the anchor's `part_start` ends (an index
    /// into the anchor's `pending`): the last reorder-closed boundary within
    /// `limit` that leaves it at least 85% of the part target, else the last
    /// sample that fits `limit`, else the first closed boundary above it.
    ///
    /// Behind a reorder-closed boundary no sample presents before one in
    /// front of it, so the part's duration is its presentation span as well;
    /// the 85% go first (RFC 8216bis section 4.4.4.9;
    /// `private/specs-verified/hls/ietf/rfc8216bis-low-latency.md`). Whether
    /// a boundary is closed is only known once no sample still to come can
    /// present before it, or the segment is `sealed`.
    fn part_end(&self, limit: usize, sealed: bool) -> PartEnd {
        let t = &self.tracks[self.anchor];
        let window = &t.pending[t.part_start..];
        if window.is_empty() {
            return PartEnd::At(t.part_start);
        }
        // Only video reorders: another track's unit that presents out of order
        // is damage, and no boundary is looked for behind it.
        if !t.spec.config.is_video() {
            return PartEnd::At(limit.max(t.part_start + 1));
        }
        let span = limit.saturating_sub(t.part_start);
        let floor = self.least_part_end().saturating_sub(t.part_base_decode());
        let present = |s: &Sample| {
            s.timing
                .and_then(|timing| timing.pts().or_else(|| timing.dts()))
        };
        let mut suffix_min: Vec<Option<i64>> = vec![None; window.len() + 1];
        for (i, s) in window.iter().enumerate().rev() {
            suffix_min[i] = match (present(s), suffix_min[i + 1]) {
                (Some(a), Some(b)) => Some(a.min(b)),
                (a, b) => a.or(b),
            };
        }
        let mut max_before: Option<i64> = None;
        let mut closed_in_band: Option<(usize, Option<i64>)> = None;
        let mut last_fit: Option<(usize, u64)> = None;
        let mut crossing: Option<(usize, u64)> = None;
        let mut above: Option<(usize, Option<i64>)> = None;
        let mut elapsed = 0u64;
        for (i, s) in window.iter().enumerate() {
            max_before = match (present(s), max_before) {
                (Some(a), Some(b)) => Some(a.max(b)),
                (a, b) => a.or(b),
            };
            elapsed += t.span(t.part_start + i..t.part_start + i + 1);
            let closed = match (max_before, suffix_min[i + 1]) {
                (Some(before), Some(rest)) => before <= rest,
                _ => true,
            };
            // A boundary before the part's first timed sample would end a
            // part that states no time.
            if elapsed == 0 {
                continue;
            }
            if i < span {
                last_fit = Some((i + 1, elapsed));
                if closed && elapsed >= floor {
                    closed_in_band = Some((i + 1, max_before));
                }
                continue;
            }
            crossing = crossing.or(Some((i + 1, elapsed)));
            if closed && above.is_none() {
                above = Some((i + 1, max_before));
            }
        }
        let in_band = last_fit.is_some_and(|(_, fits)| fits >= floor);
        let picture = |end: usize| t.span(t.part_start + end - 1..t.part_start + end);
        if let Some((end, _)) =
            crossing.filter(|&(end, lasts)| !in_band && self.overhangs(lasts, picture(end)))
        {
            if end < window.len() {
                return PartEnd::At(t.part_start + end);
            }
            if !sealed {
                return PartEnd::Wait;
            }
        }
        let Some((end, before)) = closed_in_band
            .or(last_fit.map(|(end, _)| (end, None)))
            .or(above)
        else {
            return PartEnd::Wait;
        };
        if sealed {
            return PartEnd::At(t.part_start + end);
        }
        let horizon = window
            .iter()
            .rev()
            .find_map(|s| s.timing.and_then(|timing| timing.dts()))
            .map(|dts| dts.saturating_sub(self.anchor_reorder_slack));
        match (before, horizon) {
            (Some(before), Some(horizon)) if before > horizon => PartEnd::Wait,
            _ => PartEnd::At(t.part_start + end),
        }
    }

    /// The finding for a part whose true duration `span_ticks` (ticks of the
    /// track at index `track`, which places the part, starting at its decode
    /// time `start`) is over the part target (one sample outlasts it), or
    /// under 85% of it where RFC 8216bis §4.4.4.9 asks for that (the samples
    /// that fit add less). The part states its true duration.
    ///
    /// The test is on the stated `duration` against the advertised
    /// [`Self::part_target`], never on anchor ticks: a coarse anchor timescale
    /// floors the part target to whole ticks (a 1 Hz track has one tick of a
    /// second), so a tick comparison passed parts many times the target.
    fn unfit_part(
        &self,
        track: usize,
        start: i64,
        span_ticks: u64,
        duration: Duration,
        independent: bool,
        final_part: bool,
    ) -> Option<Damage> {
        let target = self.part_target().as_nanos();
        let stated = duration.as_nanos();
        let over = stated > target;
        let under = !independent
            && !final_part
            && stated * u128::from(PERCENT_SCALE) < target * u128::from(PART_MIN_PERCENT);
        if !(over || under) {
            return None;
        }
        let timescale = self.tracks[track].spec.timescale;
        let end = start.saturating_add(ticks_to_i64(span_ticks));
        Some(
            Damage::new(
                DamageKind::LimitReached,
                Severity::Degraded,
                PART_TARGET_UNFIT,
            )
            .with_location(
                DamageLocation::new()
                    .with_track(self.tracks[track].spec.track_id)
                    .with_media_time(MediaTimeRange::new(timescale, start, end))
                    .with_ordinal(u64::from(self.next_part_index)),
            ),
        )
    }

    /// The time a final part states whose samples add none: one frame of the
    /// anchor, at most the part target, or what the other tracks have in it if
    /// that is less, in the anchor's ticks.
    fn timeless_part_ticks(&self) -> u64 {
        let frame = match self.anchor_last_frame {
            0 => self.part_target_ticks,
            frame => frame.min(self.part_target_ticks),
        };
        match self.unparted_beside_anchor() {
            (_, 0) => frame,
            (_, beside) => frame.min(beside),
        }
    }

    /// The finding on a final part whose samples add no time and which states
    /// [`Self::timeless_part_ticks`] instead ([`PART_TIME_REPAIRED`]).
    fn timeless_part_finding(&self, start: i64) -> Damage {
        let anchor = &self.tracks[self.anchor].spec;
        Damage::new(
            DamageKind::TimelineRepaired,
            Severity::Degraded,
            PART_TIME_REPAIRED,
        )
        .with_location(
            DamageLocation::new()
                .with_track(anchor.track_id)
                .with_media_time(MediaTimeRange::new(anchor.timescale, start, start))
                .with_ordinal(u64::from(self.next_part_index)),
        )
    }

    /// Per track, where a part led by `leader` (ending before `leader_end` of
    /// its `pending`) ends: the leader at `leader_end`, every other track
    /// after the prefix of its un-parted samples whose decode span is within
    /// the leader's, scaled to its own timescale. So a lower-rate track (audio)
    /// contributes its samples to *this* part rather than waiting for the
    /// segment's final one (audit r05-W27).
    fn ends_beside(&self, leader: usize, leader_end: usize) -> Vec<usize> {
        let lead_track = &self.tracks[leader];
        let leader_scale = u128::from(lead_track.spec.timescale.get());
        let leader_base = lead_track.part_base_decode();
        let part_span = lead_track.span(lead_track.part_start..leader_end);
        self.tracks
            .iter()
            .enumerate()
            .map(|(i, t)| {
                if i == leader {
                    return leader_end;
                }
                let track_scale = u128::from(t.spec.timescale.get());
                let window = |ticks: u64| u128::from(ticks) * track_scale / leader_scale;
                let lead = u128::from(t.part_base_decode()).saturating_sub(window(leader_base));
                let target = window(part_span).saturating_sub(lead);
                if target == 0 {
                    return t.part_start;
                }
                take_span(t, u64::try_from(target).unwrap_or(u64::MAX))
            })
            .collect()
    }

    /// Cut the parts of a segment in which the anchor has no time (no anchor
    /// sample, or only ones that add none), leaving the final part to
    /// [`Self::emit_part`]. The track the segment states its duration from
    /// leads, in parts of at most the part target: every part lasts at most
    /// the Part Target Duration (RFC 8216bis section 4.4.4.9) and they add up
    /// to the segment, which states that track's span (section 3: one media
    /// type's duration; `private/specs-verified/hls/ietf/rfc8216bis-low-latency.md`,
    /// `private/specs-verified/hls/ietf/rfc8216bis-media-segment-formats.md`).
    /// The leader's own decode times place the parts, also for a follower.
    fn emit_anchorless_parts(&mut self) -> Result<()> {
        let unparted = |t: &TrackState| t.span(t.part_start..t.pending.len());
        let (leader, _) = self.stating_span(|_, t| unparted(t));
        let leader_scale = self.tracks[leader].spec.timescale;
        let target_ticks = self.part_target_in(leader_scale);
        while unparted(&self.tracks[leader]) > target_ticks {
            let t = &self.tracks[leader];
            let span_to = |end: usize| t.span(t.part_start..end);
            let leader_end = take_span(t, target_ticks);
            let span = span_to(leader_end);
            let cut_start = t.part_dts();
            let independent = t.sync_before(leader_end);
            let duration = ticks_duration(span, leader_scale);
            let finding = self.unfit_part(leader, cut_start, span, duration, independent, false);
            let take_ends = self.ends_beside(leader, leader_end);
            self.anchorless_leader = Some(leader);
            self.publish_part(
                &take_ends,
                duration,
                independent,
                finding,
                (cut_start, leader_scale),
            )?;
            self.stated_beside = self.stated_beside.saturating_add(duration);
        }
        Ok(())
    }

    /// Emit one part covering the samples buffered since the last part. If
    /// `final_part`, drain every remaining sample of every track. Otherwise the
    /// anchor drains every buffered sample and each non-anchor track drains the
    /// samples whose buffered decode span falls inside the anchor's part span —
    /// so audio accompanies the anchor in every part instead of arriving only in
    /// the segment's last one (RFC 8216bis §4.4.4.9 / audit r05-W27).
    fn emit_part(&mut self, final_part: bool, sealed: bool) -> Result<()> {
        let anchor = self.anchor;
        let part_start = self.tracks[anchor].part_dts();

        let anchor_end = if final_part {
            self.tracks[anchor].pending.len()
        } else {
            let budget = self.part_budget();
            let limit = take_span(&self.tracks[anchor], self.anchor_unparted().min(budget));
            match self.part_end(limit, sealed) {
                PartEnd::Wait => return Ok(()),
                PartEnd::At(end) => end,
            }
        };
        let take_ends: Vec<usize> = if final_part {
            self.tracks.iter().map(|t| t.pending.len()).collect()
        } else {
            self.ends_beside(anchor, anchor_end)
        };

        if take_ends
            .iter()
            .zip(&self.tracks)
            .all(|(&end, t)| end == t.part_start)
        {
            return Ok(());
        }

        let (anchor_media_ticks, last_picture) = {
            let t = &self.tracks[anchor];
            let end = take_ends[anchor];
            (
                t.span(t.part_start..end),
                t.span(end.saturating_sub(1).max(t.part_start)..end),
            )
        };
        // Time that parts cut without the anchor already stated is not stated
        // again by the anchor's media for it.
        let base = self.tracks[anchor].part_base_decode();
        let stated_before = self.stated_end;
        let paid = anchor_media_ticks.min(self.led());
        let leaves_media = take_ends[anchor] < self.tracks[anchor].pending.len();
        let overhangs = self.overhangs(anchor_media_ticks, last_picture);
        let media_end = base.saturating_add(anchor_media_ticks).max(stated_before);
        let media_end = if !final_part && leaves_media && overhangs {
            media_end.min(stated_before.saturating_add(self.part_target_ticks))
        } else if !final_part && sealed && !self.any_sync(&take_ends) {
            media_end.max(self.least_part_end())
        } else {
            media_end
        };
        let anchor_span_ticks = media_end - stated_before;
        if !final_part && anchor_span_ticks == 0 {
            return Ok(());
        }
        // Another track's time would break the parts' sum to the segment's
        // duration, which is the anchor's span where it has any.
        let anchorless_leader = self.anchorless_leader.filter(|_| final_part);
        let (stating, stated_ticks) = if (final_part && self.segment_span() > 0) || paid > 0 {
            (anchor, anchor_span_ticks)
        } else if let Some(leader) = anchorless_leader {
            let t = &self.tracks[leader];
            (leader, t.span(t.part_start..take_ends[leader]))
        } else {
            self.stating_span(|i, t| match i == anchor {
                true => anchor_span_ticks,
                false => t.span(t.part_start..take_ends[i]),
            })
        };
        // A segment with no time lists no part: Apple's validator refuses a
        // part of no duration. Once it lists parts, the final one takes every
        // sample left (RFC 8216bis section 3.2) and states one frame of the
        // anchor where they add no time (`timeless_part_ticks`).
        let unlisted = self.next_part_index == 0 && paid == 0;
        if stated_ticks == 0 && (!final_part || unlisted) {
            return Ok(());
        }
        let stated = &self.tracks[stating];
        let independent = stated.sync_before(take_ends[stating]);
        let scale = self.tracks[anchor].spec.timescale;
        let stated_from = part_start
            .saturating_add(ticks_to_i64(stated_before))
            .saturating_sub(ticks_to_i64(base));
        let cut_start = (stated_from, scale);
        if stated_ticks == 0 {
            let end = stated_before.saturating_add(self.timeless_part_ticks());
            let finding = Some(self.timeless_part_finding(part_start));
            return self.publish_part_until(&take_ends, end, independent, finding, cut_start);
        }
        let part_duration = ticks_duration(stated_ticks, stated.spec.timescale);
        let stated_anchor_ticks =
            rescale_u64(stated_ticks, stated.spec.timescale, scale, Rounding::Floor);
        let finding = self.unfit_part(
            anchor,
            part_start,
            stated_anchor_ticks,
            part_duration,
            independent,
            final_part,
        );
        if stating != anchor {
            let t = &self.tracks[stating];
            let cut_start = (t.part_dts(), t.spec.timescale);
            self.publish_part(&take_ends, part_duration, independent, finding, cut_start)?;
            self.stated_beside = self.stated_beside.saturating_add(part_duration);
            return Ok(());
        }
        self.publish_part_until(&take_ends, media_end, independent, finding, cut_start)
    }

    /// Publish the part that ends at `end` of the anchor's timeline, in a
    /// segment of its kind ([`Self::in_a_segment_of_its_kind`]).
    fn publish_part_until(
        &mut self,
        take_ends: &[usize],
        end: u64,
        independent: bool,
        finding: Option<Damage>,
        cut_start: (i64, Timescale),
    ) -> Result<()> {
        let take_ends = self.in_a_segment_of_its_kind(take_ends)?;
        let scale = self.tracks[self.anchor].spec.timescale;
        let duration = ticks_duration(end.saturating_sub(self.stated_end), scale);
        self.publish_part(&take_ends, duration, independent, finding, cut_start)?;
        self.stated_end = self.stated_end.max(end);
        Ok(())
    }

    /// A segment is the bytes of the parts it lists: a part without media and
    /// one with media do not share a segment, so the open segment ends before
    /// a part of the other kind. Returns `take_ends` in the segment the part
    /// goes in.
    fn in_a_segment_of_its_kind(&mut self, take_ends: &[usize]) -> Result<Vec<usize>> {
        let starts: Vec<usize> = self.tracks.iter().map(|t| t.part_start).collect();
        let without_media = take_ends == starts;
        let listed = !self.segment_part_bytes.is_empty();
        if self.next_part_index == 0 || without_media != listed {
            return Ok(take_ends.to_vec());
        }
        self.close_led_segment()?;
        Ok(take_ends
            .iter()
            .zip(starts)
            .map(|(end, start)| end - start)
            .collect())
    }

    /// Build the part over each track's `pending[part_start..take_ends]`,
    /// advance the part cursors and publish it with its stated `duration`;
    /// `cut_start` is the decode time a follower cuts it at.
    fn publish_part(
        &mut self,
        take_ends: &[usize],
        part_duration: Duration,
        independent: bool,
        finding: Option<Damage>,
        cut_start: (i64, Timescale),
    ) -> Result<()> {
        let anchor = self.anchor;
        let seq = self.next_seq;
        let held_whole = {
            let t = &self.tracks[anchor];
            let taken = take_ends.get(anchor) == Some(&t.pending.len());
            let held = t.pending[t.part_start..].split_last().filter(|_| taken);
            held.and_then(|(last, before)| {
                Some([before, &[lasting_longer(last, self.held)?]].concat())
            })
        };
        let part_bytes = {
            let frags: Vec<FragmentTrackData<'_>> = self
                .tracks
                .iter()
                .zip(take_ends)
                .enumerate()
                .filter(|&(_, (t, &end))| end > t.part_start)
                .map(|(index, (t, &end))| FragmentTrackData {
                    track_id: t.spec.track_id,
                    base_media_decode_time: t.part_base_decode(),
                    samples: match &held_whole {
                        Some(whole) if index == anchor => whole,
                        _ => &t.pending[t.part_start..end],
                    },
                })
                .collect();
            // A part carries its segment's one `styp` only when it is first.
            if frags.is_empty() {
                Ok(Vec::new())
            } else {
                let data_tracks: Vec<_> = self
                    .tracks
                    .iter()
                    .filter(|t| matches!(t.spec.config, crate::pipeline::CodecConfig::Data { .. }))
                    .map(|t| t.spec.track_id)
                    .collect();
                build_chunk(
                    seq,
                    &frags,
                    self.segment_part_bytes.is_empty(),
                    &[],
                    &data_tracks,
                )
            }
        };
        if held_whole.is_some() {
            self.held = 0;
        }
        let part_bytes = part_bytes?;
        let without_media = part_bytes.is_empty();
        if !without_media {
            self.next_seq += 1;
            self.segment_part_bytes.extend_from_slice(&part_bytes);
        }

        for (t, &end) in self.tracks.iter_mut().zip(take_ends) {
            t.part_start = end;
        }

        let part_index = broadcast_hls::PartIndex::new(self.next_part_index);
        self.next_part_index += 1;

        self.gap_parts.push(PartInfo {
            bytes: part_bytes,
            duration: part_duration,
            independent,
            segment_seq: self.current_segment,
            part_index,
            finding,
        });
        if !self.segment_part_bytes.is_empty() {
            let listed = self.gap_parts.drain(..).map(LlHlsStageOutput::Part);
            self.ready.extend(listed);
        }
        if self.record_cuts {
            self.current_cuts
                .push(PartCut::new(part_index, cut_start.0, Some(cut_start.1)));
        }
        if self.record_part_cuts {
            let cut = PartCutReady {
                msn: MediaSequence::new(u64::from(self.current_segment)),
                part_index,
                start_dts: cut_start.0,
                timescale: cut_start.1,
            };
            self.ready_part_cuts.push_back((cut, part_duration));
        }
        Ok(())
    }
}

/// Where [`LlHlsSegmenter::part_end`] puts a part's end.
enum PartEnd {
    /// Not yet decidable: a sample still to come may present before it.
    Wait,
    /// The part ends before this index of the anchor's `pending`.
    At(usize),
}

/// [`LlHlsSegmenter`]'s [`Stage::Out`] — this segmenter drains two distinct
/// kinds of ready output today ([`take_ready_parts`](LlHlsSegmenter::take_ready_parts)
/// / [`take_ready_segments`](LlHlsSegmenter::take_ready_segments)); `Stage`
/// needs one `Out` type, and an enum is the honest way to carry that
/// distinction through rather than silently merging or dropping one kind.
/// Deliberately not unified with any other segmenter's `Out` — see the
/// `stage` module docs on why each implementor states its own shape.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub enum LlHlsStageOutput {
    /// A finished partial segment — see [`PartInfo`].
    Part(PartInfo),
    /// A finished full segment — see [`SegmentInfo`].
    Segment(SegmentInfo),
}

/// [`Stage`] adoption (media plane step 2e-2): `In = (u32, Sample)`, same
/// reasoning as [`crate::segmenter::Segmenter`]'s impl. `Out =
/// [`LlHlsStageOutput`]`, covering both parts and segments (see that type's
/// docs).
///
/// Every inherent method — [`push`](Self::push), [`take_ready_parts`
/// ](Self::take_ready_parts), [`take_ready_segments`](Self::take_ready_segments),
/// [`flush`](Self::flush) — keeps working unchanged; this impl is an
/// additional, uniform way to drive the same engine. [`Stage::poll`] and the
/// inherent `take_ready_parts`/`take_ready_segments` drains all read from the
/// *same* `ready` queue (there is no separate staging copy) — `poll` pops the
/// raw part-or-segment item in exact production order, while each inherent
/// drain filters out its own variant and leaves the other kind queued. So a
/// part or segment is delivered exactly once no matter which API — inherent,
/// `Stage`, or a mix of both on the same instance — the caller uses to
/// retrieve it.
impl Stage for LlHlsSegmenter {
    type In<'a> = MuxInput;
    type Out = LlHlsStageOutput;
    type Error = Error;

    fn feed(&mut self, input: MuxInput, _now: Instant) -> Result<()> {
        match input {
            MuxInput::Sample { track, sample } => self.push(track, sample),
            MuxInput::Discontinuity { track: None } => {
                self.flush()?;
                for index in 0..self.tracks.len() {
                    self.tracks[index].pending.restart();
                }
                self.pending_discontinuity = true;
                Ok(())
            }
            MuxInput::Discontinuity { track: Some(track) } => {
                let Some(index) = self
                    .tracks
                    .iter()
                    .position(|state| state.spec.track_id == track)
                else {
                    self.pending_discontinuity = true;
                    return Ok(());
                };
                if !self.pending_discontinuity && !self.tracks[index].pending.is_empty() {
                    self.flush()?;
                }
                self.tracks[index].pending.restart();
                self.pending_discontinuity = true;
                Ok(())
            }
            MuxInput::Flush => self.flush(),
            MuxInput::Track(_) => Err(Error::TrackSetFixed { stage: "ll-hls" }),
            MuxInput::TrackRemoved { .. } => Err(Error::TrackRemovalNotCarried { stage: "ll-hls" }),
        }
    }

    fn poll(&mut self) -> Option<Self::Out> {
        self.ready.pop_front()
    }

    fn finish(&mut self) -> Result<()> {
        self.flush()
    }

    /// `saturated` once any track holds the caller's [`PendingLimits`]
    /// un-cut samples — the same bound (and reasoning) as
    /// [`Segmenter`](crate::segmenter::Segmenter)'s: past it
    /// [`feed`](Stage::feed) errors rather than buffering a stream that never
    /// produces the sync sample a segment must open on.
    ///
    /// This segmenter is the one with the sharpest need for the bound: past
    /// the segment target it *also* stops emitting parts (a part is only
    /// flushed while `anchor_seg_dur < target_ticks`, so the segment's tail
    /// is held for the boundary), so a single-IDR stream produces no part
    /// **and** no segment while `pending` grows.
    fn demand(&self) -> Demand {
        Demand::saturated_if(
            self.tracks
                .iter()
                .any(|t| t.pending.saturated(&self.pending_limits)),
        )
    }
}
/// The end of the samples of `t` not yet in a part that last no longer than
/// `ticks` together, and of one that starts within them and lasts longer than
/// all of them: it is what the track has up to its next media.
fn take_span_within(t: &TrackState, ticks: u64) -> usize {
    let fits = |&end: &usize| t.span(t.part_start..end) <= ticks;
    let end = (t.part_start..=t.pending.len()).take_while(fits).last();
    let end = end.unwrap_or(t.part_start);
    let within = end < t.pending.len() && t.span(t.part_start..end) < ticks;
    end + usize::from(within && t.span(end..end + 1) > ticks)
}

/// How many of `t`'s un-parted samples (`pending[part_start..]`) fit inside a
/// decode span of `target_ticks` (in this track's timescale).
///
/// Stops *before* the sample that crosses `target_ticks` (a part never
/// over-runs the anchor's part span by a whole sample; the overhang lands in
/// the next part). Always takes at least one sample that adds time when one is
/// available, so an unusually long sample cannot stall the drain forever.
fn take_span(t: &TrackState, target_ticks: u64) -> usize {
    if t.part_start >= t.pending.len() {
        return t.part_start;
    }
    let mut span: u64 = 0;
    let mut end = t.part_start;
    for index in t.part_start..t.pending.len() {
        let next = t.span(index..index + 1);
        // Stop as soon as adding this sample would take the part *past* the
        // target: the part must stay ≤ the target (RFC 8216bis §4.4.4.9), and
        // taking the sample that reaches it would round every part up by one
        // sample (a 334 ms target with 33.3 ms AUs gave 367 ms parts).
        if span > 0 && span + next > target_ticks {
            break;
        }
        span += next;
        end += 1;
    }
    // No forced-take branch is needed: the `span > 0` guard in the loop never
    // breaks before the first sample that adds time, so a single sample longer
    // than the part target is still carried as its own part and the drain
    // advances. Leading samples that add no time (the first after a break)
    // ride with that sample: a part of them alone would state no time, and
    // the part would be withheld until the whole span fell to the final part.
    end
}

/// The `what` of the finding on a part that misses the part target, because
/// one sample outlasts it, or its 85% floor, because the samples that fit add
/// less.
pub const PART_TARGET_UNFIT: &str = "part-target-unfit";

/// The `what` of the finding on a segment's final part whose samples add no
/// time (a decode time that steps back or repeats): the part states one
/// anchor frame instead of none, and its segment states that frame too.
/// No media backs the repaired frame, so after each repair the playlist
/// timeline runs one frame ahead of the fragments' decode times (`tfdt`).
pub const PART_TIME_REPAIRED: &str = "part-time-repaired";

const PERCENT_SCALE: u64 = 100;

/// RFC 8216bis §4.4.4.9: a non-terminal Partial Segment lasts at least this
/// percentage of the Part Target Duration.
const PART_MIN_PERCENT: u64 = 85;

/// Anchor frames measured before the frame grid is trusted.
const FRAME_PROBE_FRAMES: u32 = 8;

/// Anchor samples examined for those frames before the measurement is
/// abandoned (a stream whose samples carry no usable duration).
const FRAME_PROBE_GIVE_UP: u32 = 16;

#[derive(Debug, Clone, Copy)]
struct FrameGrid {
    shortest: u64,
    longest: u64,
}

#[derive(Debug, Clone, Copy, Default)]
enum FrameProbe {
    #[default]
    Idle,
    Measuring {
        seen: u32,
        frames: u32,
        shortest: u64,
        longest: u64,
    },
    Done,
}

impl FrameProbe {
    fn is_measuring(&self) -> bool {
        matches!(self, Self::Idle | Self::Measuring { .. })
    }

    fn observe(&mut self, elapsed: u64) -> Option<FrameGrid> {
        let (mut seen, mut frames, mut shortest, mut longest) = match *self {
            Self::Idle => (0, 0, u64::MAX, 0),
            Self::Measuring {
                seen,
                frames,
                shortest,
                longest,
            } => (seen, frames, shortest, longest),
            Self::Done => return None,
        };
        seen += 1;
        if elapsed > 0 {
            frames += 1;
            shortest = shortest.min(elapsed);
            longest = longest.max(elapsed);
        }
        if frames >= FRAME_PROBE_FRAMES {
            *self = Self::Done;
            return Some(FrameGrid { shortest, longest });
        }
        if seen >= FRAME_PROBE_GIVE_UP {
            *self = Self::Done;
            return None;
        }
        *self = Self::Measuring {
            seen,
            frames,
            shortest,
            longest,
        };
        None
    }
}

fn ticks_to_i64(ticks: u64) -> i64 {
    i64::try_from(ticks).unwrap_or(i64::MAX)
}

/// Decode time a follower segmenter cuts on; `push` rejects samples without one.
fn follower_dts(sample: &Sample) -> i64 {
    sample.timing.and_then(|t| t.dts()).unwrap_or(i64::MIN)
}

/// Convert a media-timescale tick count to whole nanoseconds of wall-clock time.
fn ticks_duration(ticks: u64, timescale: Timescale) -> Duration {
    let denom = u128::from(timescale.get());
    let nanos = (u128::from(ticks) * u128::from(NANOS_PER_SEC)
        + denom / u128::from(ROUNDING_DIVISOR))
        / denom;
    Duration::from_nanos(u64::try_from(nanos).unwrap_or(u64::MAX))
}

/// `sample` lasting `ticks` longer, where there are any and its duration can
/// state them.
fn lasting_longer(sample: &Sample, ticks: u64) -> Option<Sample> {
    let timing = sample.timing.filter(|_| ticks > 0)?;
    let lasts = u64::from(timing.duration().unwrap_or(0)).saturating_add(ticks);
    let lasts = u32::try_from(lasts).ok().and_then(NonZeroU32::new)?;
    let mut longer = sample.clone();
    longer.timing = Some(timing.with_duration(lasts));
    Some(longer)
}

#[cfg(test)]
mod ticks_tests {
    use super::*;

    #[test]
    fn ticks_duration_rounds_to_the_nearest_nanosecond() {
        assert_eq!(
            ticks_duration(5, Timescale::try_new(90_000).expect("non-zero timescale")),
            Duration::from_nanos(55_556)
        );
        assert_eq!(
            ticks_duration(2, Timescale::try_new(3).expect("non-zero timescale")),
            Duration::from_nanos(666_666_667)
        );
    }

    #[test]
    fn ticks_to_i64_saturates_at_the_i64_bound() {
        assert_eq!(ticks_to_i64(u64::MAX), i64::MAX);
        assert_eq!(ticks_to_i64(42), 42);
    }
}

#[cfg(test)]
mod discontinuity_tests {
    use super::*;
    use crate::pipeline::CodecConfig;
    use broadcast_core::ids::TrackId;
    use isobmff::{AVCConfigurationBox, AVCDecoderConfigurationRecord, AvcPps, AvcSps};

    fn spec() -> TrackSpec {
        let record = AVCDecoderConfigurationRecord {
            configuration_version: 1,
            profile_indication: 66,
            profile_compatibility: 0,
            level_indication: 30,
            length_size_minus_one: 3,
            sps: alloc::vec![AvcSps::new(alloc::vec![0x67, 0x42, 0xc0, 0x1e])],
            pps: alloc::vec![AvcPps::new(alloc::vec![0x68, 0xce, 0x3c, 0x80])],
            chroma_format: None,
            bit_depth_luma_minus8: None,
            bit_depth_chroma_minus8: None,
            sps_ext: alloc::vec![],
        };
        TrackSpec::new(
            TrackId::new(1),
            Timescale::try_new(1000).expect("non-zero timescale"),
            CodecConfig::Avc {
                config: AVCConfigurationBox::new(record),
                width: 16,
                height: 16,
            },
        )
    }

    fn sample(dts: i64, sync: bool) -> Sample {
        Sample::new(alloc::vec![0u8; 4], Some(dts), Some(dts), Some(1000), sync)
            .expect("valid timing")
    }

    fn short_sample(dts: i64, sync: bool) -> Sample {
        Sample::new(alloc::vec![0u8; 4], Some(dts), Some(dts), Some(200), sync)
            .expect("valid timing")
    }

    fn segmenter() -> LlHlsSegmenter {
        LlHlsSegmenter::with_part_target(
            alloc::vec![spec()],
            Timescale::try_new(1000).expect("non-zero timescale"),
            Duration::from_secs(1),
            Duration::from_millis(500),
            crate::segmenter::test_pending_limits(),
        )
        .expect("segmenter")
    }

    fn segments(seg: &mut LlHlsSegmenter) -> Vec<SegmentInfo> {
        let mut out = Vec::new();
        while let Some(item) = seg.poll() {
            if let LlHlsStageOutput::Segment(segment) = item {
                out.push(segment);
            }
        }
        out
    }

    fn bare(dts: i64, sync: bool) -> Sample {
        Sample::new(alloc::vec![0u8; 4], Some(dts), Some(dts), None, sync).expect("valid timing")
    }

    fn assert_parts_add_up(seg: &mut LlHlsSegmenter) -> usize {
        let mut parts = Duration::ZERO;
        let mut part_count = 0;
        let mut closed = 0;
        while let Some(item) = seg.poll() {
            match item {
                LlHlsStageOutput::Part(part) => {
                    assert!(
                        part.duration <= Duration::from_secs(1),
                        "a part states {:?}, a span across the break",
                        part.duration
                    );
                    parts += part.duration;
                    part_count += 1;
                }
                LlHlsStageOutput::Segment(segment) => {
                    assert!(
                        part_count > 0 || segment.duration.is_zero(),
                        "a segment that states {:?} lists no part",
                        segment.duration
                    );
                    assert_eq!(
                        parts, segment.duration,
                        "parts sum to {parts:?}, segment states {:?}",
                        segment.duration
                    );
                    parts = Duration::ZERO;
                    part_count = 0;
                    closed += 1;
                }
            }
        }
        closed
    }

    #[test]
    fn a_later_named_break_with_open_samples_does_not_span_the_gap() {
        let mut seg = two_track_segmenter();
        let (video, audio) = (TrackId::new(1), TrackId::new(2));
        seg.push(video, sample(0, true)).expect("v0");
        seg.push(audio, bare(0, true)).expect("a0");
        seg.push(audio, bare(1000, true)).expect("a1");
        seg.feed(
            MuxInput::Discontinuity { track: Some(video) },
            Instant::ZERO,
        )
        .expect("video break closes the segment");
        seg.push(audio, bare(2000, true))
            .expect("audio still on its old timeline");
        seg.feed(
            MuxInput::Discontinuity { track: Some(audio) },
            Instant::ZERO,
        )
        .expect("audio break of the same join");
        seg.push(audio, bare(50_000, true))
            .expect("first audio sample after the break");
        seg.push(audio, bare(51_000, true)).expect("a4");
        seg.flush().expect("flush");
        let mut durations = Vec::new();
        while let Some(item) = seg.poll() {
            if let LlHlsStageOutput::Segment(segment) = item {
                durations.push(segment.duration);
            }
        }
        assert_eq!(
            durations.last(),
            Some(&Duration::from_secs(2)),
            "the audio after its break spans the gap: {durations:?}"
        );
    }

    #[test]
    fn a_named_break_restarts_the_clock_its_parts_and_segment_share() {
        let mut seg = segmenter();
        let id = TrackId::new(1);
        seg.push(id, bare(0, true)).expect("s0");
        seg.push(id, bare(1000, true)).expect("s1");
        seg.flush().expect("close the first segment");
        seg.feed(MuxInput::Discontinuity { track: Some(id) }, Instant::ZERO)
            .expect("break with nothing open");
        for dts in [5000, 6000, 7000, 8000] {
            seg.push(id, bare(dts, true)).expect("post-break sample");
        }
        seg.flush().expect("flush");
        assert!(assert_parts_add_up(&mut seg) >= 2);
    }

    #[test]
    fn a_named_break_after_emitted_parts_keeps_them_adding_up() {
        let mut seg = segmenter();
        let id = TrackId::new(1);
        seg.push(id, bare(0, true)).expect("s0");
        seg.push(id, bare(1000, true)).expect("s1");
        seg.feed(MuxInput::Discontinuity { track: Some(id) }, Instant::ZERO)
            .expect("first break closes the segment");
        for dts in (5000..=6600).step_by(200) {
            seg.push(id, bare(dts, false)).expect("post-break sample");
        }
        assert!(
            seg.next_part_index > 0,
            "no part was emitted before the break"
        );
        seg.feed(MuxInput::Discontinuity { track: Some(id) }, Instant::ZERO)
            .expect("second break after parts were emitted");
        for dts in [9000, 9200, 9400] {
            seg.push(id, bare(dts, true)).expect("post-break sample");
        }
        seg.flush().expect("flush");
        assert!(assert_parts_add_up(&mut seg) >= 2);
    }

    /// Two breaks inside one target duration mark two consecutive segments:
    /// the first close takes the flag set before it, the second marks the next.
    #[test]
    fn two_breaks_in_one_target_duration_mark_consecutive_segments() {
        let mut seg = segmenter();
        let id = TrackId::new(1);
        seg.push(id, sample(0, true)).expect("s0");
        seg.push(id, sample(1000, true)).expect("s1 cuts segment 0");
        assert!(!segments(&mut seg)[0].discontinuous);
        seg.feed(MuxInput::Discontinuity { track: None }, Instant::ZERO)
            .expect("break 1");
        seg.push(id, sample(10_000, true)).expect("s2");
        seg.feed(MuxInput::Discontinuity { track: None }, Instant::ZERO)
            .expect("break 2, inside the same target span");
        seg.push(id, sample(10_500, false)).expect("s3");
        seg.push(id, sample(11_000, true))
            .expect("s4 cuts segment 2");
        let cut = segments(&mut seg);
        assert_eq!(cut.len(), 3, "three segments closed so far");
        assert!(
            !cut[0].discontinuous,
            "the segment before either break is continuous"
        );
        assert!(
            cut[1].discontinuous,
            "the segment opened after break 1 carries its mark"
        );
        assert!(
            cut[2].discontinuous,
            "the segment opened after break 2 carries the second mark,              though both breaks fall inside one target duration"
        );
        seg.finish().expect("flush the trailing segment");
        let trailing = segments(&mut seg);
        assert_eq!(trailing.len(), 1);
        assert!(
            !trailing[0].discontinuous,
            "the break marks the segment after it, not every later one"
        );
    }

    fn two_track_segmenter() -> LlHlsSegmenter {
        let mut second = spec();
        second.track_id = TrackId::new(2);
        LlHlsSegmenter::with_part_target(
            alloc::vec![spec(), second],
            Timescale::try_new(1000).expect("non-zero timescale"),
            Duration::from_secs(1),
            Duration::from_millis(500),
            crate::segmenter::test_pending_limits(),
        )
        .expect("two-track segmenter")
    }

    fn lasting(dts: i64, lasts: u32, sync: bool) -> Sample {
        Sample::new(alloc::vec![0u8; 4], Some(dts), Some(dts), Some(lasts), sync)
            .expect("valid timing")
    }

    /// Two tracks of 100 ms samples up to `until` ms, a key frame of the
    /// first every second.
    fn settled_two_tracks(until: i64) -> LlHlsSegmenter {
        let mut seg = two_track_segmenter();
        for dts in (0..until).step_by(100) {
            seg.push(TrackId::new(1), lasting(dts, 100, dts % 1000 == 0))
                .expect("push");
            seg.push(TrackId::new(2), lasting(dts, 100, true))
                .expect("push");
        }
        seg
    }

    #[test]
    fn a_key_frame_where_the_stated_time_ends_starts_the_next_segment() {
        let mut seg = settled_two_tracks(4500);
        let (video, sound) = (TrackId::new(1), TrackId::new(2));
        for dts in (4500..5000).step_by(100) {
            seg.push(sound, lasting(dts, 100, true)).expect("push");
        }
        seg.lead_without_anchor(5000).expect("lead");
        for dts in (4500..5000).step_by(100) {
            seg.push(video, lasting(dts, 100, false)).expect("push");
        }
        for dts in (5000..7000).step_by(100) {
            seg.push(video, lasting(dts, 100, dts % 1000 == 0))
                .expect("push");
            seg.push(sound, lasting(dts, 100, true)).expect("push");
        }
        seg.flush().expect("flush");
        let segments: Vec<Duration> = segments(&mut seg).iter().map(|s| s.duration).collect();
        let longest = segments.iter().max().expect("segments");
        assert!(
            *longest <= Duration::from_secs(1),
            "a segment states {longest:?}: {segments:?}"
        );
        assert_eq!(segments.iter().sum::<Duration>(), Duration::from_secs(7));
    }

    #[test]
    fn a_gap_before_any_media_states_no_time_without_media() {
        let mut seg = two_track_segmenter();
        let (video, sound) = (TrackId::new(1), TrackId::new(2));
        seg.lead_until_anchor(600).expect("lead");
        seg.leave_gap(video, 600).expect("gap");
        for dts in (600..2600).step_by(100) {
            seg.push(video, lasting(dts, 100, dts % 1000 == 600))
                .expect("push");
            seg.push(sound, lasting(dts, 100, true)).expect("push");
        }
        seg.flush().expect("flush");
        let segments = segments(&mut seg);
        let without_media = segments.iter().filter(|s| s.bytes.is_empty()).count();
        assert_eq!(without_media, 0, "no track had started");
        let stated: Duration = segments.iter().map(|s| s.duration).sum();
        assert_eq!(stated, Duration::from_millis(2600), "the gap counts");
    }

    #[test]
    fn the_pictures_before_a_gap_stay_in_their_segment() {
        let mut seg = two_track_segmenter();
        let (video, sound) = (TrackId::new(1), TrackId::new(2));
        for dts in (0..4600).step_by(200) {
            seg.push(video, lasting(dts, 200, dts % 1000 == 0))
                .expect("push");
            seg.push(sound, lasting(dts, 200, true)).expect("push");
        }
        seg.push(video, lasting(4600, 200, false)).expect("push");
        seg.lead_until_anchor(7000).expect("lead");
        seg.leave_gap(video, 2200).expect("gap");
        for dts in (7000..9000).step_by(200) {
            seg.push(video, lasting(dts, 200, dts % 1000 == 0))
                .expect("push");
        }
        seg.flush().expect("flush");
        let segments: Vec<Duration> = segments(&mut seg).iter().map(|s| s.duration).collect();
        assert_eq!(
            segments[4],
            Duration::from_secs(1),
            "the segment the gap begins in holds its last pictures: {segments:?}"
        );
        assert_eq!(segments.iter().sum::<Duration>(), Duration::from_secs(9));
    }

    #[test]
    fn leading_ends_where_the_dts_say_after_a_picture_lost_without_a_gap() {
        let mut seg = two_track_segmenter();
        let (video, sound) = (TrackId::new(1), TrackId::new(2));
        for dts in (0..4800).step_by(200) {
            if dts != 2200 {
                seg.push(video, lasting(dts, 200, dts % 1000 == 0))
                    .expect("push");
            }
            seg.push(sound, lasting(dts, 200, true)).expect("push");
        }
        seg.lead_until_anchor(7000).expect("lead");
        assert_eq!(
            seg.led_ticks(),
            2000,
            "whole parts from the end of the last picture at 4800; the rest up to 7000 has no media"
        );
        seg.leave_gap(video, 2200).expect("gap");
        seg.push(video, lasting(7000, 200, true)).expect("push");
        seg.flush().expect("flush");
        let stated: Duration = segments(&mut seg).iter().map(|s| s.duration).sum();
        assert_eq!(stated, Duration::from_secs(7), "the rest is stated too");
    }

    #[test]
    fn leading_over_more_parts_than_a_track_may_hold_samples_is_refused() {
        let mut seg = two_track_segmenter();
        let (video, sound) = (TrackId::new(1), TrackId::new(2));
        seg.push(video, lasting(0, 200, true)).expect("push");
        seg.push(sound, lasting(0, 200, true)).expect("push");
        let most = crate::segmenter::test_pending_limits().max_samples.get();
        let until = 200 + 500 * (i64::try_from(most).expect("fits") + 1);
        let refused = seg.lead_until_anchor(until);
        assert!(
            matches!(refused, Err(Error::LimitExceeded(_))),
            "{refused:?}"
        );
        assert!(seg.poll().is_none(), "nothing is cut");
        seg.lead_until_anchor(until - 500).expect("one part less");
    }

    #[test]
    fn sound_that_goes_on_to_the_end_without_pictures_is_cut_into_parts() {
        let mut seg = two_track_segmenter();
        let (video, sound) = (TrackId::new(1), TrackId::new(2));
        for dts in (0..2000).step_by(100) {
            seg.push(video, lasting(dts, 100, dts % 1000 == 0))
                .expect("push");
            seg.push(sound, lasting(dts, 100, true)).expect("push");
        }
        for dts in (2000..2600).step_by(100) {
            seg.push(sound, lasting(dts, 100, true)).expect("push");
        }
        seg.lead_without_anchor(2500).expect("lead");
        for dts in (2600..6000).step_by(100) {
            seg.push(sound, lasting(dts, 100, true)).expect("push");
        }
        seg.flush().expect("flush");
        let mut parts = Vec::new();
        let mut stated = Duration::ZERO;
        while let Some(item) = seg.poll() {
            match item {
                LlHlsStageOutput::Part(part) => parts.push(part.duration),
                LlHlsStageOutput::Segment(segment) => stated += segment.duration,
            }
        }
        let longest = parts.iter().max().expect("parts");
        assert!(
            *longest <= Duration::from_millis(500),
            "a part states {longest:?}: {parts:?}"
        );
        assert_eq!(stated, Duration::from_secs(6), "all the sound is stated");
        assert_eq!(parts.iter().sum::<Duration>(), stated);
    }

    /// A part target shorter than one tick of the clock (fuzzing).
    #[test]
    fn a_part_without_pictures_over_the_part_target_is_reported() {
        let part_target = Duration::from_micros(500);
        let mut second = spec();
        second.track_id = TrackId::new(2);
        let mut seg = LlHlsSegmenter::with_part_target(
            alloc::vec![spec(), second],
            Timescale::try_new(1000).expect("non-zero timescale"),
            Duration::from_secs(1),
            part_target,
            crate::segmenter::test_pending_limits(),
        )
        .expect("segmenter");
        for dts in 0..4 {
            seg.push(TrackId::new(1), lasting(dts, 1, dts == 0))
                .expect("push");
        }
        for dts in 0..8 {
            seg.push(TrackId::new(2), lasting(dts, 1, true))
                .expect("push");
        }
        seg.lead_without_anchor(8).expect("lead");
        let parts = seg.take_ready_parts();
        assert!(parts.len() > 1, "{parts:?}");
        for part in parts {
            assert!(part.duration > part_target);
            let finding = part.finding.expect("a finding");
            assert_eq!(finding.what(), PART_TARGET_UNFIT);
        }
    }

    /// Two sounds, the first one silent (fuzzing): time that the segment before stated beyond its
    /// media kept the second one in a single part.
    #[test]
    fn sound_beside_a_silent_first_track_is_cut_into_parts() {
        let mut seg = settled_two_tracks(4000);
        for dts in (4000..4600).step_by(100) {
            seg.push(TrackId::new(2), lasting(dts, 100, true))
                .expect("push");
        }
        seg.lead_without_anchor(4600).expect("lead");
        seg.flush().expect("flush");
        for dts in (4600..6600).step_by(100) {
            seg.push(TrackId::new(2), lasting(dts, 100, true))
                .expect("push");
        }
        seg.flush().expect("flush");
        for part in seg.take_ready_parts() {
            assert!(part.duration <= Duration::from_millis(500), "{part:?}");
        }
    }

    /// The last sound states no length, behind parts without media (fuzzing).
    #[test]
    fn a_last_sample_of_no_length_behind_parts_without_media_is_served() {
        let mut seg = settled_two_tracks(4000);
        seg.lead_without_anchor(5500).expect("lead");
        for _ in 0..2 {
            seg.push(TrackId::new(2), lasting(4000, 0, true))
                .expect("push");
        }
        seg.flush().expect("flush");
        let sound = segments(&mut seg)
            .iter()
            .map(|segment| {
                let bytes: &[u8] = &segment.bytes;
                bytes.windows(4).filter(|w| w == b"mdat").count()
            })
            .collect::<Vec<_>>();
        assert_eq!(*sound.last().expect("a segment"), 1, "{sound:?}");
    }

    /// The last part before a flush holds late pictures that are no key frames, and sound.
    #[test]
    fn a_last_part_with_dependent_pictures_is_not_independent() {
        let mut seg = settled_two_tracks(4000);
        for dts in (4000..4700).step_by(100) {
            seg.push(TrackId::new(2), lasting(dts, 100, true))
                .expect("push");
        }
        seg.lead_without_anchor(4500).expect("lead");
        seg.push(TrackId::new(1), lasting(4000, 100, false))
            .expect("push");
        seg.take_ready_parts();
        seg.flush().expect("flush");
        let parts = seg.take_ready_parts();
        assert_eq!(parts.len(), 1);
        assert!(!parts[0].independent);
    }

    #[test]
    fn a_picture_longer_than_a_part_is_led_in_parts_of_the_part_target() {
        let mut seg = settled_two_tracks(4000);
        let (video, sound) = (TrackId::new(1), TrackId::new(2));
        let held = seg
            .push_held(video, lasting(4000, 3000, true))
            .expect("push");
        assert_eq!(held, 2900, "all but the frame the parts count for it");
        for dts in (4000..7000).step_by(100) {
            seg.push(sound, lasting(dts, 100, true)).expect("push");
        }
        seg.lead_until_anchor(7000).expect("lead");
        seg.leave_gap(video, held).expect("gap");
        for dts in (7000..9000).step_by(100) {
            seg.push(video, lasting(dts, 100, dts % 1000 == 0))
                .expect("push");
            seg.push(sound, lasting(dts, 100, true)).expect("push");
        }
        seg.flush().expect("flush");
        let mut parts = Vec::new();
        let mut stated = Duration::ZERO;
        while let Some(item) = seg.poll() {
            match item {
                LlHlsStageOutput::Part(part) => parts.push(part.duration),
                LlHlsStageOutput::Segment(segment) => stated += segment.duration,
            }
        }
        let longest = parts.iter().max().expect("parts");
        assert!(
            *longest <= Duration::from_millis(500),
            "a part states {longest:?}: {parts:?}"
        );
        assert_eq!(
            stated,
            Duration::from_secs(9),
            "the segments state all of it"
        );
        assert_eq!(
            parts.iter().sum::<Duration>(),
            stated,
            "and so do the parts"
        );
    }

    #[test]
    fn a_picture_held_at_the_end_of_a_track_alone_makes_no_part_without_it() {
        let mut seg = LlHlsSegmenter::with_part_target(
            alloc::vec![spec()],
            Timescale::try_new(1000).expect("non-zero timescale"),
            Duration::from_secs(1),
            Duration::from_millis(500),
            crate::segmenter::test_pending_limits(),
        )
        .expect("one-track segmenter");
        let video = TrackId::new(1);
        for dts in (0..4000).step_by(100) {
            seg.push(video, lasting(dts, 100, dts % 1000 == 0))
                .expect("push");
        }
        let held = seg
            .push_held(video, lasting(4000, 3000, true))
            .expect("push");
        assert_eq!(held, 2900);
        seg.flush().expect("flush");
        let mut parts = Vec::new();
        let mut stated = Duration::ZERO;
        while let Some(item) = seg.poll() {
            match item {
                LlHlsStageOutput::Part(part) => parts.push((part.duration, part.bytes.len())),
                LlHlsStageOutput::Segment(segment) => stated += segment.duration,
            }
        }
        assert!(
            parts.iter().all(|(_, bytes)| *bytes > 0),
            "a part holds nothing: {parts:?}"
        );
        assert_eq!(stated, Duration::from_secs(7));
        assert_eq!(parts.iter().map(|(d, _)| *d).sum::<Duration>(), stated);
    }

    #[test]
    fn only_a_settled_anchor_sample_longer_than_a_part_is_held() {
        let mut seg = two_track_segmenter();
        let (video, sound) = (TrackId::new(1), TrackId::new(2));
        let first = seg.push_held(video, lasting(0, 3000, true)).expect("push");
        assert_eq!(first, 0, "before the part target is settled");
        let mut seg = settled_two_tracks(4000);
        let fits = seg
            .push_held(video, lasting(4000, 500, true))
            .expect("push");
        assert_eq!(fits, 0, "a sample that fits a part");
        let other = seg
            .push_held(sound, lasting(4000, 3000, true))
            .expect("push");
        assert_eq!(other, 0, "a track the parts are not cut by");
    }

    #[test]
    fn named_breaks_at_one_join_close_only_one_segment() {
        let mut seg = two_track_segmenter();
        let (video, audio) = (TrackId::new(1), TrackId::new(2));
        seg.push(video, short_sample(0, true)).expect("v0");
        seg.push(audio, short_sample(0, true)).expect("a0");
        seg.push(video, short_sample(200, true)).expect("v1");
        seg.push(audio, short_sample(200, true)).expect("a1");
        assert!(
            segments(&mut seg).is_empty(),
            "no segment is cut before the join"
        );
        seg.feed(
            MuxInput::Discontinuity { track: Some(video) },
            Instant::ZERO,
        )
        .expect("video break");
        seg.feed(
            MuxInput::Discontinuity { track: Some(audio) },
            Instant::ZERO,
        )
        .expect("audio break, after the join was already closed");
        let joined = segments(&mut seg);
        assert_eq!(
            joined.len(),
            1,
            "the second named break closed another segment"
        );
        assert!(!joined[0].discontinuous);
        seg.push(video, sample(11_000, true)).expect("v3");
        seg.push(video, sample(12_000, true))
            .expect("v4 cuts the next segment");
        let cut = segments(&mut seg);
        assert_eq!(cut.len(), 1);
        assert!(
            cut[0].discontinuous,
            "the segment after the join is unmarked"
        );
        assert!(
            cut[0].duration.as_secs_f64() <= 2.0 + 0.04,
            "EXTINF {} s exceeds its samples' 2.0 s by over one frame",
            cut[0].duration.as_secs_f64()
        );
    }

    #[test]
    fn a_named_break_for_a_track_with_no_open_sample_does_not_flush() {
        let mut seg = two_track_segmenter();
        let (video, audio) = (TrackId::new(1), TrackId::new(2));
        seg.push(video, short_sample(0, true)).expect("v0");
        seg.feed(
            MuxInput::Discontinuity { track: Some(audio) },
            Instant::ZERO,
        )
        .expect("audio break");
        assert!(
            segments(&mut seg).is_empty(),
            "the break closed the open segment"
        );
        seg.push(video, sample(1000, true)).expect("v1");
        seg.push(video, sample(2000, true))
            .expect("v2 cuts the segment");
        let cut = segments(&mut seg);
        assert_eq!(cut.len(), 1);
        assert!(
            cut[0].discontinuous,
            "the segment after a named break is unmarked"
        );
        assert!(
            cut[0].duration.as_secs_f64() <= 2.0 + 0.04,
            "EXTINF {} s exceeds its samples' 2.0 s by over one frame",
            cut[0].duration.as_secs_f64()
        );
    }

    #[test]
    fn a_fresh_segmenters_first_segment_starts_at_the_first_picture() {
        let mut seg = two_track_segmenter();
        let (video, sound) = (TrackId::new(1), TrackId::new(2));
        seg.leave_gap(video, 967).expect("gap");
        for dts in (0..2000).step_by(100) {
            seg.push(video, lasting(dts, 100, dts % 1000 == 0))
                .expect("push");
            seg.push(sound, lasting(dts, 100, true)).expect("push");
        }
        seg.flush().expect("flush");
        let closed = segments(&mut seg);
        assert_eq!(closed.len(), 2, "{closed:?}");
        assert_eq!(closed[0].media_start, Some(Duration::from_millis(967)));
    }

    #[test]
    fn a_segment_after_the_first_starts_at_its_first_picture() {
        let mut seg = two_track_segmenter();
        let (video, sound) = (TrackId::new(1), TrackId::new(2));
        seg.leave_gap(video, 967).expect("gap");
        for dts in (0..2000).step_by(100) {
            seg.push(video, lasting(dts, 100, dts % 1000 == 0))
                .expect("push");
            seg.push(sound, lasting(dts, 100, true)).expect("push");
        }
        seg.flush().expect("flush");
        let closed = segments(&mut seg);
        assert_eq!(closed[0].media_start, Some(Duration::from_millis(967)));
        assert_eq!(
            closed[1].media_start,
            Some(Duration::from_millis(1967)),
            "the second segment's first picture"
        );
    }

    #[test]
    fn a_segment_opened_while_the_picture_is_away_starts_where_the_one_before_stopped_stating() {
        let mut seg = settled_two_tracks(4500);
        let (video, sound) = (TrackId::new(1), TrackId::new(2));
        for dts in (4500..8000).step_by(100) {
            seg.push(sound, lasting(dts, 100, true)).expect("push");
        }
        seg.lead_without_anchor(8000).expect("lead");
        for dts in (4500..8000).step_by(100) {
            seg.push(video, lasting(dts, 100, dts % 1000 == 0))
                .expect("push");
        }
        for dts in (8000..9000).step_by(100) {
            seg.push(video, lasting(dts, 100, dts % 1000 == 0))
                .expect("push");
            seg.push(sound, lasting(dts, 100, true)).expect("push");
        }
        seg.flush().expect("flush");
        let closed = segments(&mut seg);
        let away = 4;
        let before = &closed[away - 1];
        assert_eq!(before.media_start, Some(Duration::from_secs(3)));
        assert_eq!(
            closed[away].media_start,
            Some(Duration::from_secs(4)),
            "the segment opened while the picture is away"
        );
        assert_eq!(
            closed[away].media_start,
            Some(before.media_start.expect("a start") + before.duration)
        );
    }
}

#[cfg(test)]
mod target_ticks_tests {
    use super::*;
    use crate::units::{avc_track_spec, target_ticks_cases as case};

    #[test]
    fn the_target_is_the_exact_tick_count_of_the_duration() {
        let seg = LlHlsSegmenter::with_part_target(
            alloc::vec![avc_track_spec(case::TIMESCALE)],
            test_harness::values::timescale(case::TIMESCALE),
            case::target(),
            Duration::from_millis(100),
            crate::segmenter::test_pending_limits(),
        )
        .expect("segmenter");
        assert_eq!(seg.target_ticks, case::TICKS);
    }
}
