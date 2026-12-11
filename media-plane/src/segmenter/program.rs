//! Productionises the segmenter gap `media_plane::ts_session`'s own test proved closed
//! (issue #805 task 2b): task 2 wired all eight `media_plane`-ported inputs
//! (rtsp/rtp/ts_udp/ts_http/srt/hls_pull/dash_pull/smooth_pull) so they
//! *ingest* — each publishes its driver-minted [`Trunk`] into
//! `crate::route::RouteHandle`'s program registry
//! (`crate::source::report_driver_progress`), and egress resolves through
//! that registry. But nothing turned the raw samples the driver publishes
//! into segments/parts: the eight inputs wrote samples via the driver's
//! `TrunkWriter` and nothing ever read them back out, so a driver-backed
//! route's LL-HLS/DASH playlists came back empty — ingest was observable,
//! playback was not.
//!
//! `ProgramSegmenter` is the missing stage: one per announced
//! [`ProgramId`], subscribing a [`SampleCursor`] to that program's
//! driver-minted `Trunk`, feeding a [`transmux::ll_hls::LlHlsSegmenter`], and
//! publishing the resulting parts/segments back into **the same `Trunk`**
//! via [`Trunk::segment_writer`] — never a second `Trunk`, and never copying
//! samples between trunks (decided in
//! `docs/superpowers/specs/2026-07-26-media-plane-architecture.md` §8: the
//! ring-group split, `Trunk::segment_writer`, is exactly what makes holding
//! both the driver's sample writer and this segmenter's segment writer live
//! simultaneously on one `Trunk` legal). `drive_program_segmenters` is the
//! per-iteration driver every `run_*` entry point calls, mirroring
//! `report_driver_progress`'s own shape: build a segmenter the first time a
//! program's tracks have landed, then pump every already-built segmenter's
//! cursor.
//!
//! **Issue #887**: `ProgramSegmenter` feeds one of *two* segmenter kinds —
//! [`transmux::ll_hls::LlHlsSegmenter`] (fMP4/CMAF, LL-HLS parts) or
//! [`transmux::ts_hls::StreamingTsHlsSegmenter`] (classic whole-`.ts`
//! segments, no parts) — selected per-program by that program's route's
//! configured `crate::route::RouteHandle::container()` (see `AnySegmenter`,
//! below). A route's container is fixed at route-construction time
//! (`crate::config::OutputKind::TsHls` is mutually exclusive with
//! `llhls`/`dash`/`ll_dash` on the same route, enforced by
//! `crate::config::Route::validate_standalone`), so every program on one
//! route always takes the same branch.
//!
//! Both are `pub(crate)` (issue #805 task 6 narrowed them back from `pub`):
//! the supported extension surface for a `crate::registry::SchemeRegistry`
//! `Custom` input factory is now the single `crate::source::advance_route`
//! facade over `report_driver_progress` + this module's own
//! `drive_program_segmenters`, not either call directly — a factory that
//! called them separately (in the wrong order, or one without the other)
//! could silently ingest with nothing ever becoming servable, the exact
//! footgun `advance_route` exists to remove. See `examples/custom_scheme.rs`.
//!
//! # Init bytes and `RouteHandle::set_init`
//!
//! The fMP4 init segment has no home in a `Trunk` (no ring holds it — see
//! `hls_runtime::server::engine`'s own module doc, "the one thing that
//! genuinely cannot come from the `Trunk` alone"); it lives inside the
//! route's `hls_runtime::server::HlsOrigin` instead.
//! `RouteHandle::publish_program` (crate-private) builds that program's
//! `ProgramServing` bundle (`HlsOrigin`+`DashState`) the first time its
//! `Trunk` is published — see that method's own doc — so calling
//! `crate::route::RouteHandle::set_init` here, *after* this program's
//! `Trunk` has already been published into the registry, lands the init
//! bytes in the same bundle every driver-backed `run_*` reads from.
//! Init is pushed for **every** program, not just `SPTS_PROGRAM_ID` — DVR
//! recording needs it for all programs (issue #906).
//!
//! # Why segmenting is per-program, not per-route
//!
//! An MPTS route carries several programs on one `IngestDriver`; each has
//! its own driver-minted `Trunk` (see `media_plane::ingress`'s own docs) and
//! must be segmented independently — `drive_program_segmenters` iterates
//! every program `driver.programs()` reports, not just one. Every program
//! gets its own `crate::route::RouteHandle` registry entry (issue #805 task
//! 6: per-program serving state), so every program's `Trunk` carries its own
//! real segments/parts, individually resolvable exactly like the
//! `media_plane::ts_session` test proves and `crate::route`'s own
//! `two_programs_serve_distinct_media` test proves end to end. *Selecting*
//! one from an incoming HTTP request (as opposed to segmenting/serving it at
//! all) is the addressing question `crate::route`'s own module doc records
//! options for.

use std::collections::{BTreeSet, HashMap, VecDeque};
use std::sync::Arc;
use std::time::Duration;

use broadcast_core::stage;

use broadcast_common::clock33::PTS_TIMESCALE;
use broadcast_core::ids::TrackId;
use broadcast_core::timescale::{Rounding, Timescale, rescale_u64};
use broadcast_core::units::MILLIS_PER_SEC;

use crate::ingress::ProgramId;
use crate::publish_queue::{PendingPublish, PublishQueueLimits, drain_publish_queue, part_entry};
use crate::trunk::{SampleCursor, SampleCursorItem, SegmentEntry, SegmentWriter, Trunk};
use broadcast_common::bcp47_language;
use dvb_si::descriptors::atsc_caption_service::AtscCaptionService;
use transmux::Container;
use transmux::ll_hls::{LlHlsSegmenter, PartCutReady, PartInfo};
use transmux::pipeline::{CodecConfig, Sample, TrackSpec};
use transmux::ts_hls::StreamingTsHlsSegmenter;
use transmux::{CaptionDetector, DetectedCaption, declared_caption_services};

use crate::ids::SegmentSeq;
use crate::segmenter::audio::AudioFollower;

use crate::segmenter::audio::{LeaderDurations, leader_tracks};
use crate::segmenter::subtitle::{LeaderPart, SubtitleFollower};
use broadcast_hls::InstreamId;

/// The caller's bounds of one [`ProgramSegmenter`]; the library holds none of
/// these numbers.
///
/// The library supplies no value for any field:
///
/// ```compile_fail
/// let _ = media_plane::segmenter::program::SegmenterLimits::default();
/// ```
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct SegmenterLimits {
    /// Most sample payload bytes the IDR-fallback hold keeps. Past it the hold
    /// is discarded and restarts at the next sync sample, so a stream with no
    /// usable random-access point cannot grow it without bound.
    pub idr_hold_max_bytes: usize,
    /// Start-gate safety valve: the gate drops leading video samples until the
    /// first sync sample; if a video track flags no sync sample at all within
    /// this many video samples the gate opens anyway (with a warning) instead
    /// of dropping the program forever.
    pub start_gate_max_video_dropped: u64,
    /// Media time of video examined for captions before a route that has found
    /// none declares `CLOSED-CAPTIONS=NONE`; a later detection replaces it.
    pub caption_scan_window: Duration,
    /// Cursor items one [`ProgramSegmenter::pump_batch`] call processes before
    /// it returns, leaving the rest queued so the caller can yield to the
    /// runtime between batches.
    pub pump_batch_items: std::num::NonZeroUsize,
    /// The pending-publish queue's bounds.
    pub publish: PublishQueueLimits,
    /// What each of the program's segmenters may hold un-cut per track.
    pub pending: transmux::segmenter::PendingLimits,
    /// The TS-HLS segmenter's timings: the largest gap between two PCR stamps
    /// a segment fills with PCR-only packets (a larger gap is left unfilled,
    /// marked discontinuous and reported as [`SegmenterEvent::Damage`]), and
    /// the longest a segment's cut is held for lagging audio, in further
    /// anchor media.
    pub ts: transmux::TsHlsTimings,
    /// The ring bounds of the sibling trunks a configuration starts with.
    pub trunk: crate::trunk::TrunkLimits,
    /// Leader segment durations remembered to size gap placeholders.
    pub leader_duration_history: usize,
}

/// The cut targets of a [`SegmenterConfig`], named so none can be transposed.
/// The library supplies no value for any field.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SegmenterTargets {
    /// Target segment duration.
    pub target_duration: Duration,
    /// Target LL-HLS part duration.
    pub part_target: Duration,
    /// Segments the advertised window holds.
    pub window_segments_cap: std::num::NonZeroUsize,
    /// What an IDR-only TS-HLS output does when the stream carries no IDR.
    pub ts_idr_fallback: TsHlsIdrFallback,
    /// Thresholds of the timeline-jump detector; `None` turns detection off.
    pub timeline_jump: Option<transmux::TimelineJumpConfig>,
}

/// Configuration for one [`ProgramSegmenter`], replaceable on route reload:
/// start from [`SegmenterConfig::new`] and set what differs with the
/// `with_*` setters.
///
/// The library supplies no value for any field:
///
/// ```compile_fail
/// let _ = media_plane::segmenter::program::SegmenterConfig::default();
/// ```
#[derive(Clone, Debug)]
#[non_exhaustive]
pub struct SegmenterConfig {
    /// Output container family: fMP4/CMAF parts or classic MPEG-TS segments.
    pub container: transmux::Container,
    /// Where a classic-TS segment is cut: IDR-only or any random-access point.
    pub ts_cut_policy: transmux::SegmentCutPolicy,
    /// What to do when no IDR arrives within the TS-HLS fallback bound.
    pub ts_idr_fallback: TsHlsIdrFallback,
    /// Timeline-jump detection thresholds; `None` disables detection.
    pub timeline_jump: Option<transmux::TimelineJumpConfig>,
    /// Target duration of a closed segment, in wall-clock time.
    pub target_duration: Duration,
    /// Target duration of an LL-HLS part, in wall-clock time.
    pub part_target: Duration,
    /// Maximum number of segments held in the advertised live window.
    pub window_segments_cap: std::num::NonZeroUsize,
    /// Route label used in warnings and admin status, not part of any playlist.
    pub route_name: String,
    /// Selectors naming the source audio tracks for split-mux renditions.
    pub audio_rendition_sources: Vec<transmux::audio_profile::AudioTrackSelector>,
    /// Declared audio profile overrides applied before segmenting.
    pub audio_profiles: Vec<transmux::audio_profile::AudioProfileOverride>,
    /// Whether teletext-to-WebVTT subtitle followers are built.
    pub subtitles_enabled: bool,
    /// Ring bounds for the trunks this configuration creates.
    pub trunk_config: crate::trunk::TrunkConfig,
    /// All remaining caller-supplied bounds of the segmenter and its followers.
    pub limits: SegmenterLimits,
}

impl SegmenterConfig {
    /// A configuration bounded by `limits` and cutting to `targets`, with
    /// every other field at its documented starting value.
    #[must_use]
    pub fn new(limits: SegmenterLimits, targets: SegmenterTargets) -> Self {
        Self {
            container: transmux::Container::default(),
            ts_cut_policy: transmux::SegmentCutPolicy::default(),
            ts_idr_fallback: targets.ts_idr_fallback,
            timeline_jump: targets.timeline_jump,
            target_duration: targets.target_duration,
            part_target: targets.part_target,
            window_segments_cap: targets.window_segments_cap,
            route_name: "unknown".to_string(),
            audio_rendition_sources: Vec::new(),
            audio_profiles: Vec::new(),
            subtitles_enabled: true,
            trunk_config: crate::trunk::TrunkConfig::new(limits.trunk),
            limits,
        }
    }

    /// Sets the output container family.
    pub fn with_container(mut self, v: transmux::Container) -> Self {
        self.container = v;
        self
    }
    /// Sets where a classic-TS segment may be cut.
    pub fn with_ts_cut_policy(mut self, v: transmux::SegmentCutPolicy) -> Self {
        self.ts_cut_policy = v;
        self
    }
    /// Sets what happens when a TS-HLS stream carries no IDR picture.
    pub fn with_ts_idr_fallback(mut self, v: TsHlsIdrFallback) -> Self {
        self.ts_idr_fallback = v;
        self
    }
    /// Sets the target duration of a closed segment.
    pub fn with_target_duration(mut self, v: Duration) -> Self {
        self.target_duration = v;
        self
    }
    /// Sets the target duration of an LL-HLS part.
    pub fn with_part_target(mut self, v: Duration) -> Self {
        self.part_target = v;
        self
    }
    /// Sets how many segments the live window advertises.
    pub fn with_window_segments_cap(mut self, v: std::num::NonZeroUsize) -> Self {
        self.window_segments_cap = v;
        self
    }
    /// Sets the route label used in warnings and admin status.
    pub fn with_route_name(mut self, v: impl Into<String>) -> Self {
        self.route_name = v.into();
        self
    }
    /// Sets the selectors naming split-mux audio rendition sources.
    pub fn with_audio_rendition_sources(
        mut self,
        v: Vec<transmux::audio_profile::AudioTrackSelector>,
    ) -> Self {
        self.audio_rendition_sources = v;
        self
    }
    /// Sets the audio profile overrides declared by the host.
    pub fn with_audio_profiles(
        mut self,
        v: Vec<transmux::audio_profile::AudioProfileOverride>,
    ) -> Self {
        self.audio_profiles = v;
        self
    }
    /// Enables or disables teletext-to-WebVTT subtitle followers.
    pub fn with_subtitles(mut self, v: bool) -> Self {
        self.subtitles_enabled = v;
        self
    }
    /// Sets the ring bounds of the trunks this configuration creates.
    pub fn with_trunk_config(mut self, v: crate::trunk::TrunkConfig) -> Self {
        self.trunk_config = v;
        self
    }

    /// Applies this configuration's declared overrides to `tracks`,
    /// returning the track set to segment. Selectors that match no track or
    /// cannot be applied are warned about and left as the source stated them.
    pub fn apply_declared_audio_profiles(
        &self,
        tracks: Vec<transmux::pipeline::TrackSpec>,
    ) -> Vec<transmux::pipeline::TrackSpec> {
        let applied = transmux::audio_profile::apply_overrides(&self.audio_profiles, tracks);
        for declared in &applied.unmatched {
            tracing::warn!(route = %self.route_name, selector = %declared.track, "audio_profiles entry matches no audio track; ignoring until one appears");
        }
        for (declared, error) in &applied.refused {
            tracing::warn!(route = %self.route_name, selector = %declared.track, profile = %declared.audio_profile, %error, "audio_profiles entry cannot be applied to this track; leaving it as the source states it");
        }
        applied.tracks
    }

    /// Resolves the configured rendition selectors against `tracks`,
    /// returning `(rendition index, source spec)` pairs in configuration order.
    pub fn resolve_audio_sources(
        &self,
        tracks: &[transmux::pipeline::TrackSpec],
    ) -> Vec<(usize, transmux::pipeline::TrackSpec)> {
        crate::segmenter::audio::resolve_sources(
            &self.route_name,
            &self.audio_rendition_sources,
            tracks,
        )
    }
}

/// What [`ProgramSegmenter::pump`] and [`ProgramSegmenter::flush`] hand back
/// to the host: track and init changes, caption services, TS-HLS cut
/// failures, and loss reports. Never a media sample; the host renders
/// playlists from these and the trunk's segment log.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub enum SegmenterEvent {
    /// The current set of track specs, re-announced after a track change.
    TrackSpecs(Vec<transmux::pipeline::TrackSpec>),
    /// Whether the programme has any active track to serve.
    TracksActive(bool),
    /// A new track set that takes effect at `first_segment`.
    BeginTrackSpecs {
        /// First segment sequence number using these specs.
        first_segment: SegmentSeq,
        /// The track specs to use from that segment onward.
        specs: Vec<transmux::pipeline::TrackSpec>,
    },
    /// fMP4 init bytes for an output that needs them in a separate response.
    Init(Vec<u8>),
    /// Init bytes that take effect at `first_segment`.
    InitFrom {
        /// The init segment bytes.
        init: Vec<u8>,
        /// First segment sequence number described by these bytes.
        first_segment: SegmentSeq,
    },
    /// A changed LL-HLS part target, in wall-clock time.
    PartTarget(Duration),
    /// Closed-caption services detected in the programme's media.
    ClosedCaptions {
        /// The detected CEA-608/708 service identifiers.
        detected: Vec<InstreamId>,
        /// Each detected service paired with its declared language.
        languages: Vec<(InstreamId, String)>,
    },
    /// No IDR picture arrived within the TS-HLS fallback bound.
    TsIdrMissing(TsHlsIdrStatus),
    /// A track's codec cannot be carried by a classic-TS HLS output.
    OutputFailed(TsHlsRejection),
    /// Content the segmenter lost: a cursor that fell behind the trunk's rings,
    /// a retention eviction, or a timeline it re-anchored. The in-band
    /// [`Self::TracksActive`]/segment output still says what was produced; this
    /// is the same loss in the workspace's one report vocabulary, for a host
    /// that counts what its viewers did not see.
    Damage(broadcast_core::damage::Damage),
}

/// How long an IDR-only TS-HLS output tolerates a stream with no IDR picture:
/// `targets` target durations, never less than `floor`. The caller supplies
/// both.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct IdrWaitBound {
    /// Target durations to wait for the first IDR.
    pub targets: u32,
    /// Lower bound on the wait.
    pub floor: Duration,
}

/// What an IDR-only TS-HLS output does when the stream carries no IDR picture
/// (open-GOP H.264 with recovery-point SEI). The caller supplies every number.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum TsHlsIdrFallback {
    /// Fall back to any random-access point once the wait passes the bound.
    After(IdrWaitBound),
    /// Never fall back: wait for an IDR forever (the empty-playlist behaviour
    /// of the strict policy), but still report the wait once it passes the
    /// bound.
    Never(IdrWaitBound),
}

impl TsHlsIdrFallback {
    /// Whether the output falls back to any random-access point at the bound.
    pub fn falls_back(&self) -> bool {
        matches!(self, TsHlsIdrFallback::After(_))
    }
    /// How much IDR-less media the output tolerates before it reports (and,
    /// unless the setting is `Never`, falls back).
    pub fn bound(&self, target_duration: Duration) -> std::time::Duration {
        let (TsHlsIdrFallback::After(bound) | TsHlsIdrFallback::Never(bound)) = self;
        target_duration
            .saturating_mul(bound.targets)
            .max(bound.floor)
    }
    /// The setting's label.
    pub fn name(&self) -> &'static str {
        match self {
            TsHlsIdrFallback::After(_) => "after",
            TsHlsIdrFallback::Never(_) => "never",
        }
    }
}

broadcast_core::impl_spec_display!(TsHlsIdrFallback);

/// Why a classic-TS output is not IDR-aligned: the stream carried no IDR
/// picture within [`TsHlsIdrFallback::bound`]. Open-GOP H.264 (recovery-point
/// SEI, no type-5 NAL) is the usual cause.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum TsHlsIdrStatus {
    /// The output fell back to cutting on non-IDR random-access points;
    /// segments do not all start on an IDR (Apple HLS Authoring Spec 7.4).
    FellBack,
    /// Fallback is off (`"never"`): the output serves no segment until an IDR
    /// arrives.
    Awaiting,
}

impl TsHlsIdrStatus {
    /// The admin-status and metric-label token.
    pub fn name(&self) -> &'static str {
        match self {
            TsHlsIdrStatus::FellBack => "fell_back",
            TsHlsIdrStatus::Awaiting => "awaiting",
        }
    }
}

broadcast_core::impl_spec_display!(TsHlsIdrStatus);

/// Why a classic MPEG-TS HLS output could not be produced: the codec a track
/// carries that a TS segment may not carry. HEVC needs an fMP4 route (LL-HLS
/// or CMAF HLS) under Apple HLS Authoring Spec 1.5
/// (`private/specs-verified/hls/apple/hls-authoring-spec.md`, section 1.5).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum TsHlsRejection {
    /// The track is HEVC.
    Hevc,
    /// The track is AV1.
    Av1,
}

impl TsHlsRejection {
    /// The admin-status and metric-label token for the codec.
    pub fn name(&self) -> &'static str {
        match self {
            TsHlsRejection::Hevc => "HEVC",
            TsHlsRejection::Av1 => "AV1",
        }
    }

    /// The refusal reason (the codec is forbidden); the route's full
    /// user-facing message adds the `ts_hls output cannot carry <codec>:` prefix.
    pub fn reason(&self) -> &'static str {
        match self {
            TsHlsRejection::Hevc => {
                "HEVC needs an fMP4 route (LL-HLS or CMAF HLS): HEVC is not allowed in MPEG-TS HLS segments (Apple HLS Authoring Spec 1.5, private/specs-verified/hls/apple/hls-authoring-spec.md)"
            }
            TsHlsRejection::Av1 => "AV1 is not allowed in MPEG-TS HLS segments",
        }
    }

    /// The full user-facing message a route reports as its `output_error`.
    pub fn message(&self) -> String {
        format!(
            "ts_hls output cannot carry {}: {}",
            self.name(),
            self.reason()
        )
    }
}

broadcast_core::impl_spec_display!(TsHlsRejection);

/// Supplies the sibling trunks a segmenter's audio and subtitle followers
/// write into. The unit implementation builds none; a host with split-mux
/// renditions implements this so the master playlist sees them all from the
/// start.
pub trait SiblingTrunks {
    /// Build audio follower renditions for `trunk`. The only registration
    /// call besides [`Self::build_subtitle_followers`]: the host builds the
    /// sibling trunks (see [`crate::trunk::Trunk`]) before the segmenter
    /// runs, because the master playlist depends on that ordering.
    fn build_audio_followers(
        &self,
        trunk: &crate::trunk::Trunk,
        mapped: &[(usize, transmux::pipeline::TrackSpec)],
        target_duration: Duration,
        part_target: Duration,
        now: stage::Instant,
    ) -> Vec<crate::segmenter::audio::AudioFollower>;
    /// Builds subtitle followers for `trunk`. Called after
    /// [`Self::build_audio_followers`] so rendition order is stable.
    fn build_subtitle_followers(
        &self,
        trunk: &crate::trunk::Trunk,
        tracks: &[transmux::pipeline::TrackSpec],
        now: stage::Instant,
    ) -> Vec<crate::segmenter::subtitle::SubtitleFollower>;
}

impl SiblingTrunks for () {
    fn build_audio_followers(
        &self,
        _trunk: &crate::trunk::Trunk,
        _mapped: &[(usize, transmux::pipeline::TrackSpec)],
        _target_duration: Duration,
        _part_target: Duration,
        _now: stage::Instant,
    ) -> Vec<crate::segmenter::audio::AudioFollower> {
        Vec::new()
    }
    fn build_subtitle_followers(
        &self,
        _trunk: &crate::trunk::Trunk,
        _tracks: &[transmux::pipeline::TrackSpec],
        _now: stage::Instant,
    ) -> Vec<crate::segmenter::subtitle::SubtitleFollower> {
        Vec::new()
    }
}

/// One closed segment, normalised across the two segmenter kinds
/// [`AnySegmenter`] wraps — [`transmux::ll_hls::SegmentInfo`] (fMP4) and
/// [`transmux::mux_stage::SegmentOut`] (classic TS) carry the same information
/// under different field names/numbering conventions (see
/// [`AnySegmenter::take_ready_segments`]), so [`ProgramSegmenter::publish_ready`]
/// works against this one shape regardless of which segmenter produced it.
pub(crate) struct ReadySegment {
    bytes: bytes::Bytes,
    /// 1-based, matching [`media_plane::trunk::SegmentEntry::sequence_number`]'s
    /// own convention (which in turn mirrors
    /// [`transmux::ll_hls::SegmentInfo::segment_seq`]) — a
    /// [`transmux::mux_stage::SegmentSummary::sequence`] is 0-based, so
    /// [`AnySegmenter::take_ready_segments`] adds one when normalising it.
    segment_seq: SegmentSeq,
    duration: Duration,
    discontinuous: bool,
}

impl From<transmux::ll_hls::SegmentInfo> for ReadySegment {
    fn from(info: transmux::ll_hls::SegmentInfo) -> Self {
        ReadySegment {
            bytes: bytes::Bytes::from(info.bytes),
            segment_seq: SegmentSeq::new(info.segment_seq),
            duration: info.duration,
            // `LlHlsSegmenter` marks the segment that opens a new timeline
            // (its `MuxInput::Discontinuity` arm closes the open one first);
            // `ProgramSegmenter` ORs this with its own reconnect mark.
            discontinuous: info.discontinuous,
        }
    }
}

impl From<transmux::mux_stage::SegmentOut> for ReadySegment {
    fn from(seg: transmux::mux_stage::SegmentOut) -> Self {
        let summary = seg.summary;
        ReadySegment {
            bytes: seg.bytes,
            segment_seq: SegmentSeq::new(
                u32::try_from(summary.sequence)
                    .unwrap_or(u32::MAX)
                    .saturating_add(1),
            ),
            duration: duration_from_ticks(summary.duration, summary.timescale),
            discontinuous: summary.discontinuous,
        }
    }
}

/// `ticks` of a segment summary's own `timescale`, as a [`Duration`].
fn duration_from_ticks(ticks: u64, timescale: u32) -> Duration {
    let nanos = Timescale::new(timescale.max(1)).map_or(0, |timescale| {
        rescale_u64(ticks, timescale, Timescale::NANOS, Rounding::Floor)
    });
    Duration::from_nanos(nanos)
}

/// The two segmenter kinds a [`ProgramSegmenter`] can drive, selected by the
/// route's configured [`Container`] (`crate::route::RouteHandle::container`,
/// issue #887): [`Container::Fmp4`] feeds an [`LlHlsSegmenter`] (parts +
/// segments), [`Container::MpegTs`] feeds a [`StreamingTsHlsSegmenter`]
/// (whole self-initialising `.ts` segments only — no parts, no init segment;
/// see that type's own module doc). Kept as one enum (rather than
/// `ProgramSegmenter` being generic) so `drive_program_segmenters` and its
/// `HashMap<ProgramId, ProgramSegmenter>` stay a single concrete type
/// regardless of which container any given route is configured for.
pub(crate) enum AnySegmenter {
    Fmp4(LlHlsSegmenter),
    Ts(StreamingTsHlsSegmenter),
}

fn report_track_change_failure(events: &mut Vec<SegmenterEvent>, what: &'static str) {
    events.push(SegmenterEvent::Damage(broadcast_core::damage::Damage::new(
        broadcast_core::damage::DamageKind::TrackDropped,
        broadcast_core::damage::Severity::Degraded,
        what,
    )));
}

impl AnySegmenter {
    fn set_start_time(&mut self, start: Duration) {
        match self {
            AnySegmenter::Fmp4(seg) => seg.set_start_time(start),
            AnySegmenter::Ts(seg) => seg.set_start_time(start),
        }
    }

    /// Tell the segmenter the source clock broke before the next sample: it
    /// closes the open segment and marks the following one discontinuous, which
    /// is what the served playlists render (`EXT-X-DISCONTINUITY`).
    fn discontinuity(&mut self) -> transmux::Result<()> {
        let input = transmux::mux_stage::MuxInput::Discontinuity { track: None };
        match self {
            AnySegmenter::Fmp4(seg) => {
                broadcast_core::stage::Stage::feed(seg, input, broadcast_core::stage::Instant::ZERO)
            }
            AnySegmenter::Ts(seg) => {
                broadcast_core::stage::Stage::feed(seg, input, broadcast_core::stage::Instant::ZERO)
            }
        }
    }

    fn push(&mut self, track_id: TrackId, sample: Sample) -> transmux::Result<()> {
        match self {
            AnySegmenter::Fmp4(seg) => seg.push(track_id, sample),
            AnySegmenter::Ts(seg) => broadcast_core::stage::Stage::feed(
                seg,
                transmux::mux_stage::MuxInput::Sample {
                    track: track_id,
                    sample,
                },
                broadcast_core::stage::Instant::ZERO,
            ),
        }
    }

    /// Finalize any trailing buffered partial segment — `LlHlsSegmenter::flush`
    /// for fMP4, `StreamingTsHlsSegmenter::finish` for classic TS (same job,
    /// different name: see that method's own doc for why it is not named
    /// `flush` there).
    fn part_target(&self) -> Option<Duration> {
        match self {
            AnySegmenter::Fmp4(seg) => Some(seg.part_target()),
            AnySegmenter::Ts(_) => None,
        }
    }

    fn finish(&mut self) -> transmux::Result<()> {
        match self {
            AnySegmenter::Fmp4(seg) => seg.flush(),
            AnySegmenter::Ts(seg) => broadcast_core::stage::Stage::finish(seg),
        }
    }

    /// The init segment bytes, fMP4 only — `Container::MpegTs`'s classic TS
    /// segments are self-initialising (in-band PAT/PMT at the head of every
    /// segment; see [`StreamingTsHlsSegmenter`]'s own doc), so this is always
    /// `None` for [`AnySegmenter::Ts`] — mirroring
    /// `hls_runtime::server::HlsOrigin::set_init`'s documented no-op under
    /// [`Container::MpegTs`].
    fn init_segment(&self, damage: &mut Vec<broadcast_core::damage::Damage>) -> Option<Vec<u8>> {
        match self {
            AnySegmenter::Fmp4(seg) => match seg.init_segment() {
                Ok(bytes) => Some(bytes),
                Err(e) => {
                    tracing::warn!(error = %e, "driver-backed segmenter init segment build failed");
                    damage.push(broadcast_core::damage::Damage::new(
                        broadcast_core::damage::DamageKind::MediaUnitDamaged,
                        broadcast_core::damage::Severity::Degraded,
                        "fMP4 init segment",
                    ));
                    None
                }
            },
            AnySegmenter::Ts(_) => None,
        }
    }

    /// LL-HLS partial segments — always empty for [`AnySegmenter::Ts`], which
    /// has no partial-segment concept at all (see [`AnySegmenter`]'s own doc).
    fn record_part_cuts(&mut self) {
        if let AnySegmenter::Fmp4(seg) = self {
            seg.record_part_cuts();
        }
    }

    fn take_ready_part_cuts(&mut self) -> Vec<PartCutReady> {
        match self {
            AnySegmenter::Fmp4(seg) => seg.take_ready_part_cuts(),
            AnySegmenter::Ts(_) => Vec::new(),
        }
    }

    fn take_ready_parts(&mut self) -> Vec<PartInfo> {
        match self {
            AnySegmenter::Fmp4(seg) => seg.take_ready_parts(),
            AnySegmenter::Ts(_) => Vec::new(),
        }
    }

    fn take_damage(&mut self) -> Option<broadcast_core::damage::Damage> {
        match self {
            AnySegmenter::Fmp4(_) => None,
            AnySegmenter::Ts(seg) => seg.take_damage(),
        }
    }

    /// Closed segments, normalised to [`ReadySegment`] — see that type's own
    /// doc for the fMP4/TS field-mapping differences this bridges.
    fn take_ready_segments(&mut self) -> Vec<ReadySegment> {
        match self {
            AnySegmenter::Fmp4(seg) => seg
                .take_ready_segments()
                .into_iter()
                .map(Into::into)
                .collect(),
            AnySegmenter::Ts(seg) => {
                let mut out = Vec::new();
                while let Some(item) = broadcast_core::stage::Stage::poll(seg) {
                    if let transmux::mux_stage::MuxOutput::Segment(segment) = item {
                        out.push(ReadySegment::from(*segment));
                    }
                }
                out
            }
        }
    }

    /// Admit a new track into a running segmenter — issue #781: a mid-stream
    /// PMT change adds an elementary stream.
    ///
    /// For [`Container::MpegTs`], [`StreamingTsHlsSegmenter::add_track`]
    /// admits the new track in place; the next muxed `.ts` segment will carry
    /// it in its PMT.
    ///
    /// For [`Container::Fmp4`], [`LlHlsSegmenter`] has no `add_track` (its
    /// track set is frozen at construction) — returns `false` to signal the
    /// caller must rebuild the segmenter at a segment boundary (when no
    /// samples are buffered mid-segment).
    ///
    /// Returns `true` if the track was admitted in place, `false` if a
    /// rebuild is required.
    fn add_track(&mut self, spec: &TrackSpec, events: &mut Vec<SegmenterEvent>) -> bool {
        match self {
            AnySegmenter::Fmp4(_) => false,
            AnySegmenter::Ts(seg) => match seg.add_track(spec.clone()) {
                Ok(()) => {
                    tracing::info!(
                        track_id = %spec.track_id,
                        "admitted new track into running TS-HLS segmenter"
                    );
                    true
                }
                Err(e) => {
                    tracing::warn!(
                        error = %e,
                        track_id = %spec.track_id,
                        "failed to admit new track into TS-HLS segmenter"
                    );
                    report_track_change_failure(
                        events,
                        "new track admission into TS-HLS segmenter",
                    );
                    false
                }
            },
        }
    }

    /// Apply a changed track spec in place (issue #1425). fMP4 cannot, and
    /// reports `Unknown` so the caller keeps its rebuild path.
    fn update_track(
        &mut self,
        spec: &TrackSpec,
        events: &mut Vec<SegmenterEvent>,
    ) -> Result<transmux::UpdateTrackOutcome, transmux::Error> {
        match self {
            AnySegmenter::Fmp4(_) => Ok(transmux::UpdateTrackOutcome::Unknown),
            AnySegmenter::Ts(seg) => match seg.update_track(spec.clone()) {
                Ok(outcome) => {
                    if matches!(outcome, transmux::UpdateTrackOutcome::Changed) {
                        tracing::info!(
                            track_id = %spec.track_id,
                            "applied changed track config to running TS-HLS segmenter"
                        );
                    }
                    Ok(outcome)
                }
                Err(e) => {
                    tracing::warn!(
                        error = %e,
                        track_id = %spec.track_id,
                        "failed to apply changed track config to TS-HLS segmenter"
                    );
                    report_track_change_failure(events, "changed track config in TS-HLS segmenter");
                    Err(e)
                }
            },
        }
    }
}

/// One program's segmenting state: a [`SampleCursor`] on its driver-minted
/// [`Trunk`], an [`LlHlsSegmenter`] fed from it, and the *same* `Trunk`'s own
fn build_fmp4_segmenter(
    config: &SegmenterConfig,
    muxable: Vec<TrackSpec>,
    next_seq: u32,
    current_seg: u32,
) -> transmux::Result<LlHlsSegmenter> {
    LlHlsSegmenter::with_part_target_at(
        muxable,
        transmux::VIDEO_CLOCK_TIMESCALE,
        config.target_duration,
        config.part_target,
        next_seq,
        current_seg,
        config.limits.pending,
    )
}

fn build_ts_segmenter(
    config: &SegmenterConfig,
    tracks: Vec<TrackSpec>,
    next_seq: u32,
    target_duration: Duration,
) -> transmux::Result<StreamingTsHlsSegmenter> {
    StreamingTsHlsSegmenter::with_start_sequence(
        tracks,
        target_duration,
        ts_segmenter_window(config),
        u64::from(next_seq.saturating_sub(1)),
        config.limits.pending,
        config.limits.ts,
    )
}

/// [`SegmentWriter`] the resulting parts/segments are published back
/// through.
///
/// `pub(crate)` (not `pub`, issue #805 task 6): the one caller outside this
/// module, `crate::source::advance_route`, is the facade a
/// `crate::registry::SchemeRegistry` `Custom` factory calls instead of
/// touching this type or [`drive_program_segmenters`] directly — see that
/// facade's own doc.
/// What [`ProgramSegmenter::apply_track_change`] did with a track-set change.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TrackChange {
    /// Admitted in place: the init segment is unchanged.
    Admitted,
    /// The segmenter was rebuilt; the new init serves from this segment.
    Rebuilt { first_segment: SegmentSeq },
    /// The set carries no media the container can mux (empty, or data only).
    NoMuxableMedia,
    /// The change could not be applied; the previous segmenter stays.
    Refused,
}

/// The program has no muxable media: its current segment was closed, a gap
/// placeholder published, and every sample is dropped until a track set the
/// container can mux arrives.
#[derive(Debug, Clone, Copy)]
pub(crate) struct GapState {
    resume_segment: SegmentSeq,
}

/// [`SegmentWriter`] the resulting parts/segments are published back
/// through.
///
/// The per-program fMP4/TS segmenter a driver-backed route runs.
///
/// Public (issue #1083) so an embedder or a test can drive the exact
/// production segmenting path — [`Self::try_new`] → push samples into the
/// program's `Trunk` → [`Self::pump`] → [`Self::flush`] — rather than
/// reimplementing it. Most callers should use the
/// `multimux::source::segment::drive_program_segmenters` facade instead.
pub struct ProgramSegmenter {
    /// The caller's configuration and bounds for this programme.
    pub config: SegmenterConfig,
    /// Parts published into the trunk since construction.
    pub parts_produced: usize,
    /// Segments published into the trunk since construction.
    pub segments_produced: usize,
    /// TS-HLS cuts made on a non-IDR random-access point.
    pub non_idr_ts_cuts: u64,
    pub(crate) cursor: SampleCursor,
    /// The last [`Self::pump`] stopped at its per-call item budget with samples still queued.
    pub backlogged: bool,
    /// Per track whose declared timescale differs from the `Trunk`'s (an
    /// `audio_profiles` HE-AAC override moves it to the output rate): the
    /// `(trunk, declared)` timescales its samples are re-expressed between
    /// on their way into the segmenter.
    pub(crate) timescale_moves: HashMap<TrackId, (Timescale, Timescale)>,
    pub(crate) segment_writer: SegmentWriter,
    pub(crate) seg: AnySegmenter,
    /// Failures that cannot be returned through the segmenter's `Result` shape.
    pub(crate) extra_damage: parking_lot::Mutex<Vec<broadcast_core::damage::Damage>>,
    /// The next segment published opens a replacement run, so it carries
    /// `EXT-X-DISCONTINUITY` (RFC 8216bis 6.2.1: a change of timing or
    /// encoding is signalled with it).
    pub(crate) mark_next_discontinuous: bool,
    pub(crate) gap: Option<GapState>,
    /// Cumulative nanoseconds of segment duration published so far by this
    /// segmenter — mirrors `crate::route::RouteHandle`'s own
    /// `next_timeline_ns`, kept per-program here since each program's
    /// timeline is independent.
    pub(crate) next_timeline_ns: u64,
    /// Last-seen [`Trunk::track_generation`] — compared each pump to detect
    /// a mid-stream track-set change (issue #781). When the trunk's
    /// generation advances past this, [`Self::apply_track_change`] admits
    /// new tracks into (or rebuilds) the segmenter.
    pub(crate) track_generation: u64,
    /// The track set the samples being drained were published under: the
    /// trunk's set at construction, replaced at each in-band
    /// [`SampleCursorItem::TracksChanged`]. Never read from the trunk, which
    /// may already be ahead of the cursor.
    pub published_tracks: Arc<[TrackSpec]>,
    /// Set when an fMP4 rebuild re-armed [`Self::start_gate_open`] mid-stream:
    /// the gate then holds back only video, so audio that is not part of the
    /// change keeps flowing.
    gate_video_only: bool,
    /// Parts/segments this segmenter could not hand to `segment_writer` on a
    /// previous call (a segment's `ArchiveOverrun::StallIngest` pin had not
    /// caught up yet), oldest first — see
    /// [`Self::publish_without_blocking`]/[`Self::drain_pending`] for why
    /// this exists: `pump`/`flush` run synchronously on a shared tokio
    /// worker thread (via `drive_program_segmenters`, called directly from
    /// every ingest source's async task loop), so this segmenter must never
    /// call the blocking `SegmentWriter::publish_segment` — a stalled DVR
    /// pin would then park that worker thread for up to
    /// `media_plane::trunk::SegmentWriter`'s bounded wait (issue #1082's T7
    /// finding). Bounded by [`PublishQueueLimits::max_queued_segments`].
    pub(crate) pending: VecDeque<PendingPublish>,
    /// When the entry currently at the front of `pending` first became
    /// stuck — `None` whenever `pending` is empty. Compared against
    /// [`PublishQueueLimits::max_wait`] in [`Self::drain_pending`].
    pub(crate) pending_since: Option<stage::Instant>,
    /// Caller-supplied wall clock for the publish queue and the timeline jump detector.
    pub(crate) now: stage::Instant,
    /// The mapping from the trunk's internal segment timeline to the
    /// source's own media (90 kHz) clock — see [`MediaAnchor`]. Reported to
    /// the trunk via [`SegmentWriter::note_segment_start`] so
    /// `Trunk::events_in_segment` can attribute inband SCTE-35 events to the
    /// right segment (issue #1083, W9). `None` until the first timed sample.
    pub(crate) anchor: Option<MediaAnchor>,
    /// An anchor to apply at the NEXT segment boundary, not now: a
    /// discontinuity detected mid-segment must not retro-stamp the segment
    /// already being filled with the post-jump clock (item 5). Set while
    /// samples of the in-progress segment are still arriving; consumed by
    /// [`Self::queue_segment`] once that segment closes, so the following
    /// segment is anchored to the first post-jump sample.
    pub(crate) pending_anchor: Option<MediaAnchor>,
    /// Per-track timeline-jump detector (broadcast-client semantics), moved
    /// to transmux.
    pub(crate) timeline: transmux::JumpDetector,
    /// Wall-clock origin for delivery times passed to the detector.
    pub(crate) ingest_origin: stage::Instant,
    /// Start-gate (Apple authoring 7.4 MUST: segments start on a sync/IDR
    /// picture, issue #1425): for a program whose track set contains a video
    /// track, drop every timed sample until the first sync sample of a video
    /// track has been seen. `true` once opened.
    pub(crate) start_gate_open: bool,
    /// Number of timed samples dropped by the start-gate so far.
    pub(crate) start_gate_dropped: u64,
    /// Of those, how many were on a video track.
    pub(crate) start_gate_video_dropped: u64,
    /// Whether the one-shot `tracing::info!` on gate open has fired.
    pub(crate) start_gate_opened_logged: bool,
    /// A source-clock break was recorded and still has to be reported through
    /// [`SegmenterEvent::Damage`] (the break itself is recorded where the
    /// manifest mark is, which has no event channel).
    timeline_reanchor_pending: bool,
    /// How long the start gate has dropped IDR-less video while an `idr_only`
    /// classic-TS route waits for its first IDR.
    pub(crate) idr_wait: transmux::IdrWait,
    /// The wait ran out and the route cuts on non-IDR sync samples
    /// (`ts_hls_idr_fallback` permitting).
    pub(crate) idr_fallback_active: bool,
    /// Every sample since the first non-IDR sync sample, kept while the gate
    /// waits for an IDR: when the wait runs out the stream is replayed from
    /// that sync sample, so a stream whose only random-access points came
    /// before the bound still yields its first segment.
    pub(crate) idr_hold: VecDeque<(TrackId, Sample)>,
    pub(crate) idr_hold_bytes: usize,
    /// Separate audio renditions (issue #1428 slice 2b): one follower per
    /// mapped audio track, empty unless the route opts into split audio.
    pub followers: Vec<AudioFollower>,
    /// WebVTT subtitle renditions built from teletext subtitle pages (issue
    /// #1428): one follower per declared page.
    pub subtitle_followers: Vec<SubtitleFollower>,
    /// Duration of each recent leader segment, for sizing gap placeholders.
    pub(crate) leader_durations: LeaderDurations,
    /// Per-track caption detectors (`None` for a track whose codec has no
    /// caption carriage), built lazily and dropped on a track-set change.
    pub(crate) caption_detectors: HashMap<TrackId, Option<CaptionDetector>>,
    /// Every caption stream this segmenter has seen, across track changes.
    pub(crate) captions_seen: BTreeSet<DetectedCaption>,
    pub(crate) captions_declared: Vec<AtscCaptionService>,
    /// `captions_seen` has grown, or the scan window has ended, since the
    /// state was last handed to the route.
    pub(crate) captions_unreported: bool,
    /// First DTS seen per track the caption scan covers.
    pub(crate) caption_scan_started: HashMap<TrackId, i64>,
    /// A full [`SegmenterLimits::caption_scan_window`] of video has been examined; an
    /// empty `captions_seen` then means the route declares no captions.
    pub(crate) captions_scan_complete: bool,
    /// The leader's `PART-TARGET` last handed to the route's origin.
    pub(crate) part_target_published: Option<Duration>,
}

/// One second in milliseconds, as the rounding base of a whole-second target.
const MILLIS_PER_SEC_U128: u128 = MILLIS_PER_SEC as u128;
/// Rounding term of a millisecond-to-second conversion: half a second.
const MILLIS_ROUNDING: u128 = MILLIS_PER_SEC_U128 / 2;

/// Maps this segmenter's internal per-segment timeline
/// ([`SegmentEntry::timeline_position`], which starts at 0 for a fresh
/// segmenter and advances by segment durations) onto the **source's** own
/// 90 kHz media clock — the same clock SCTE-35 events are anchored on.
///
/// `source_90k` is the rescaled PTS of a real sample, and `timeline_ns` the
/// internal timeline position at the moment that sample was seen. Every
/// segment's start is then `source_90k + (segment.timeline_position -
/// timeline_ns)`, which is exact for any segment (no per-segment rounding
/// accumulation — the delta is computed once from real values). A PTS
/// discontinuity (or a track change) re-anchors: the anchor is re-taken from
/// the first sample after it, so a jump in the source clock does not smear
/// every later boundary (issue #1083, E).
#[derive(Debug, Clone, Copy)]
pub(crate) struct MediaAnchor {
    source_90k: u64,
    timeline_ns: u64,
}

/// Rolling-window depth [`StreamingTsHlsSegmenter::new`] is given —
/// irrelevant to a driver-backed route in practice (its own `.playlist()`
/// method, the only consumer of this window, is never called here: the
/// served playlist is rendered from the `Trunk`'s own segment log via
/// `crate::route::ProgramServing`'s `HlsOrigin`, exactly like the fMP4 path).
/// Any positive value works; matches this route's own advertised-window
/// depth (`crate::route::RouteHandle::window_segments_cap`) so memory use is
/// at least bounded consistently with everything else per-route.
fn ts_segmenter_window(config: &SegmenterConfig) -> usize {
    config.window_segments_cap.get()
}

/// Refuse a track a classic MPEG-TS HLS segment may not carry: Apple HLS
/// Authoring Spec 1.5 (`private/specs-verified/hls/apple/hls-authoring-spec.md`,
/// section 1.5) requires fMP4 for HEVC, so HEVC is routed to LL-HLS or CMAF
/// HLS instead of producing a TS stream outside the authoring spec. AV1 has
/// no TS carriage here either.
///
/// Fail `route_handle`'s output on the first track [`ts_hls_track_check`]
/// refuses, logging once. `true` when every track is acceptable.
fn ts_hls_tracks_acceptable<'a>(
    config: &SegmenterConfig,
    events: &mut Vec<SegmenterEvent>,
    configs: impl IntoIterator<Item = &'a CodecConfig>,
) -> bool {
    for cfg in configs {
        let rejection = match cfg {
            transmux::pipeline::CodecConfig::Hevc { .. } => TsHlsRejection::Hevc,
            transmux::pipeline::CodecConfig::Av1 { .. } => TsHlsRejection::Av1,
            _ => continue,
        };
        events.push(SegmenterEvent::OutputFailed(rejection));
        tracing::error!(route = %config.route_name, "ts_hls output failed: {}", rejection.reason());
        return false;
    }
    true
}

/// Whether `sample` of a video track may open the start gate: a sync sample,
/// or under a classic-TS route cutting on IDR only
/// ([`transmux::SegmentCutPolicy::IdrOnly`]) a sample carrying an IDR slice,
/// so the media-time anchor is pinned on the picture the first segment starts
/// with rather than on dropped leading pictures.
fn gate_opens_on(
    config: &SegmenterConfig,
    codec_config: Option<&CodecConfig>,
    sample: &Sample,
    idr_fallback_active: bool,
) -> bool {
    let idr_only = matches!(config.container, Container::MpegTs)
        && config.ts_cut_policy == transmux::SegmentCutPolicy::IdrOnly
        && !idr_fallback_active;
    let codec = match codec_config {
        Some(CodecConfig::Avc { .. }) => Some(broadcast_bitstream::NalCodec::Avc),
        Some(CodecConfig::Hevc { .. }) => Some(broadcast_bitstream::NalCodec::Hevc),
        Some(CodecConfig::Vvc { .. }) => Some(broadcast_bitstream::NalCodec::Vvc),
        _ => None,
    };
    match (idr_only, codec) {
        (true, Some(codec)) => {
            sample.opens_idr(codec, broadcast_bitstream::annexb::NAL_LENGTH_SIZE)
        }
        _ => sample.flags.is_sync,
    }
}

/// A target segment duration as whole seconds, rounded half away from zero
/// (the classic-MPEG-TS segmenter's integer-second cut rule).
fn round_secs_u32(duration: Duration) -> u32 {
    let millis = duration.as_millis();
    u32::try_from(millis.saturating_add(MILLIS_ROUNDING) / MILLIS_PER_SEC_U128)
        .unwrap_or(u32::MAX)
        .max(1)
}

impl ProgramSegmenter {
    fn rebuild_followers(
        &mut self,
        trunk: &Trunk,
        siblings: &dyn SiblingTrunks,
        mapped: &[(usize, TrackSpec)],
        tracks: &[TrackSpec],
    ) {
        self.followers.clear();
        self.followers = siblings.build_audio_followers(
            trunk,
            mapped,
            self.config.target_duration,
            self.config.part_target,
            self.now,
        );
        self.subtitle_followers.clear();
        self.subtitle_followers = siblings.build_subtitle_followers(trunk, tracks, self.now);
        if !self.followers.is_empty() || !self.subtitle_followers.is_empty() {
            self.seg.record_part_cuts();
        }
    }

    fn rearm_start_gate(&mut self, fmp4: bool) {
        self.start_gate_open = false;
        self.start_gate_dropped = 0;
        self.start_gate_video_dropped = 0;
        self.start_gate_opened_logged = false;
        if fmp4 {
            self.gate_video_only = true;
        } else {
            self.idr_wait = transmux::IdrWait::new(self.idr_wait.bound());
            self.idr_hold.clear();
            self.idr_hold_bytes = 0;
        }
    }

    /// Start this run's media timeline where `route_handle` says `program`'s
    /// serving begins it (a no-op for the first run on a route): call once,
    /// right after [`Self::try_new`] and the program's publication, before
    /// the first [`Self::pump`].
    pub fn continue_after_reconnect(&mut self, media_start: Duration) {
        self.continue_media_timeline(media_start);
    }

    /// Start this run's media timeline at `start` instead of zero: the
    /// leader's and every follower's decode clock and the segment timeline.
    pub(crate) fn continue_media_timeline(&mut self, start: Duration) {
        self.continue_media_timeline_ns(u64::try_from(start.as_nanos()).unwrap_or(u64::MAX));
    }

    /// [`Self::continue_media_timeline`] in the nanosecond unit a wire field
    /// may carry.
    pub(crate) fn continue_media_timeline_ns(&mut self, start_ns: u64) {
        let start = Duration::from_nanos(start_ns);
        if start.is_zero() {
            return;
        }
        self.seg.set_start_time(start);
        self.next_timeline_ns = start_ns;
        self.mark_next_discontinuous = true;
        for follower in &mut self.followers {
            follower.set_start_time(start);
        }
        for follower in &mut self.subtitle_followers {
            follower.set_start_time(start);
        }
    }

    /// Attempt to start segmenting `trunk`. `None` if its track set hasn't
    /// landed yet (a `NewProgram` announcement with samples pending is
    /// unusual but not impossible — retried on the next call), if its
    /// segment writer has already been taken (must never happen for a
    /// freshly-observed per-program `Trunk`, but defensive rather than
    /// panicking on a driver/caller bug), or if the underlying segmenter
    /// constructor ([`LlHlsSegmenter::with_part_target`] for
    /// [`Container::Fmp4`], [`StreamingTsHlsSegmenter::new`] for
    /// [`Container::MpegTs`]) itself rejects the track set (logged, not
    /// propagated — a segmentation failure on one program must not tear down
    /// the whole ingest session; see `drive_program_segmenters`'s own doc).
    pub fn try_new(
        trunk: &Arc<Trunk>,
        config: SegmenterConfig,
        now: stage::Instant,
    ) -> (Option<Self>, Vec<SegmenterEvent>) {
        Self::try_new_with_siblings(trunk, config, &(), now)
    }

    /// Builds a segmenter for `trunk`, or returns `None` when it has no
    /// muxable track yet. The returned events describe the track set and any
    /// startup refusal; a refusal is reported, not propagated.
    pub fn try_new_with_siblings(
        trunk: &Arc<Trunk>,
        config: SegmenterConfig,
        siblings: &dyn SiblingTrunks,
        now: stage::Instant,
    ) -> (Option<Self>, Vec<SegmenterEvent>) {
        let target_duration = config.target_duration;
        let part_target = config.part_target;
        let (cursor, track_generation, published_tracks) =
            trunk.subscribe_from_backlog_with_tracks();
        let tracks = config.apply_declared_audio_profiles(published_tracks.to_vec());
        if tracks.is_empty() {
            return (None, Vec::new());
        }
        let timescale_moves = timescale_moves(&published_tracks, &tracks);
        let segment_writer = match trunk.segment_writer() {
            Some(w) => w,
            None => return (None, Vec::new()),
        };
        // Seeded from `next_sequence_number` rather than the plain
        // `with_part_target` constructor's implicit `1`: this `Trunk` may
        // already have accepted segments from an earlier `SegmentWriter`
        // that was dropped and re-issued (`media_plane` issue #1082) —
        // `publish_segment` now rejects a `sequence_number` that is not
        // strictly greater than the last one accepted, so this segmenter
        // must resume from there, not renumber from 1 again. For a fresh
        // `Trunk` this is exactly `1`, matching `with_part_target`'s own
        // default.
        let next_seq = segment_writer.next_sequence_number();
        let mapped = if matches!(config.container, Container::Fmp4) {
            config.resolve_audio_sources(&tracks)
        } else {
            Vec::new()
        };
        let mut seg = match config.container {
            Container::Fmp4 => {
                let muxable = leader_tracks(&tracks, &mapped);
                if muxable.is_empty() {
                    return (None, Vec::new());
                }
                match build_fmp4_segmenter(&config, muxable, next_seq.value(), next_seq.value()) {
                    Ok(seg) => AnySegmenter::Fmp4(seg),
                    Err(e) => {
                        tracing::warn!(error = %e, "driver-backed fMP4 segmenter build failed");
                        return (None, Vec::new());
                    }
                }
            }
            Container::MpegTs => {
                // Whole seconds, clamped >= 1 (mirrors
                // `StreamingTsHlsSegmenter::new`'s own clamp) — the target
                // duration is configured as `f64` seconds route-wide
                // (`crate::config::Config::target_duration_secs`), but the
                // classic-TS segmenter's cut rule is integer-second, per
                // `transmux::ts_hls`'s own module doc ("no_std-friendly").
                let target_secs = round_secs_u32(target_duration);
                // Seeded from `next_seq` (see this function's own doc above,
                // on the Fmp4 arm) — a `StreamingTsHlsSegmenter::new` built
                // from the plain, unseeded constructor always numbers its
                // first cut segment `0`; on a `Trunk` that already holds
                // segments (or after an `apply_track_change` rebuild) that
                // is not strictly greater than the last one accepted, so
                // every segment this segmenter ever cuts would be rejected
                // as `NonMonotonicSequenceNumber` and dropped forever
                // (`drain_pending`'s `Err(TryPublishSegmentError::NonMonotonic(_))`
                // arm), silently taking the whole route's TS-HLS output dark.
                let mut events = Vec::new();
                if !ts_hls_tracks_acceptable(&config, &mut events, tracks.iter().map(|t| &t.config))
                {
                    return (None, events);
                }
                match build_ts_segmenter(
                    &config,
                    tracks.to_vec(),
                    next_seq.value(),
                    core::time::Duration::from_secs(u64::from(target_secs)),
                ) {
                    Ok(seg) => AnySegmenter::Ts(seg.with_cut_policy(config.ts_cut_policy)),
                    Err(e) => {
                        tracing::warn!(error = %e, "driver-backed TS-HLS segmenter build failed");
                        return (None, Vec::new());
                    }
                }
            }
            // `Container` is `#[non_exhaustive]`: a future container variant
            // this segmenter has no branch for is refused (logged, not
            // propagated — see this function's own doc), not silently
            // defaulted into one of the two existing branches.
            other => {
                tracing::warn!(
                    ?other,
                    "driver-backed segmenter: no segmenter implementation for this container"
                );
                return (None, Vec::new());
            }
        };
        let followers =
            siblings.build_audio_followers(trunk, &mapped, target_duration, part_target, now);
        let subtitle_followers = if matches!(config.container, Container::Fmp4) {
            siblings.build_subtitle_followers(trunk, &tracks, now)
        } else {
            Vec::new()
        };
        if !followers.is_empty() || !subtitle_followers.is_empty() {
            seg.record_part_cuts();
        }
        let mut ps = ProgramSegmenter {
            config: config.clone(),
            extra_damage: parking_lot::Mutex::new(Vec::new()),
            parts_produced: 0,
            segments_produced: 0,
            non_idr_ts_cuts: 0,
            backlogged: false,
            timescale_moves,
            // `subscribe_from_backlog`, not `subscribe` (issue #808): the
            // driver's own `feed` call that announced this program's
            // `NewProgram` routinely carries its first samples too (a
            // single MPEG-TS feed batch commonly holds the PMT *and* the
            // first PES packets) — those samples are already sitting in
            // the ring by the time this constructor runs, and a
            // live-tail `subscribe()` cursor would never see them (the
            // opening IDR risks landing in that skipped batch). Replaying
            // whatever backlog the ring still retains is exactly this
            // consumer's shape: it exists to segment everything a program
            // ever publishes, not just what arrives after it happens to be
            // built.
            cursor,
            segment_writer,
            seg,
            mark_next_discontinuous: false,
            gap: None,
            next_timeline_ns: 0,
            track_generation,
            published_tracks,
            gate_video_only: false,
            pending: VecDeque::new(),
            now,
            pending_since: None,
            anchor: None,
            pending_anchor: None,
            start_gate_open: false,
            start_gate_dropped: 0,
            start_gate_video_dropped: 0,
            start_gate_opened_logged: false,
            timeline_reanchor_pending: false,
            idr_wait: transmux::IdrWait::new(config.ts_idr_fallback.bound(target_duration)),
            idr_fallback_active: false,
            idr_hold: VecDeque::new(),
            idr_hold_bytes: 0,
            followers,
            subtitle_followers,
            leader_durations: LeaderDurations::new(),
            caption_detectors: HashMap::new(),
            captions_seen: BTreeSet::new(),
            captions_declared: Vec::new(),
            captions_unreported: false,
            caption_scan_started: HashMap::new(),
            captions_scan_complete: false,
            part_target_published: None,
            timeline: transmux::JumpDetector::new(config.timeline_jump),
            ingest_origin: now,
        };
        ps.timeline.on_tracks(&ps.published_tracks);
        (Some(ps), Vec::new())
    }

    /// Queue `item` (behind anything already queued from an earlier call,
    /// so order is preserved) and immediately try to drain the queue — see
    /// [`Self::drain_pending`]. Never blocks.
    pub(crate) fn publish_without_blocking(&mut self, item: PendingPublish, now: stage::Instant) {
        self.pending.push_back(item);
        self.drain_pending(now);
    }

    /// Drain [`Self::pending`] from the front for as long as items keep
    /// going through, in order — a live part always succeeds
    /// ([`SegmentWriter::publish_part`] never blocks or rejects), so only a
    /// segment can actually get stuck (its `ArchiveOverrun::StallIngest` pin
    /// not yet caught up); when one does, this stops rather than letting a
    /// later queued item (another segment, or a part that belongs after it)
    /// jump ahead of it.
    ///
    /// Called on every call to [`Self::pump`]/[`Self::flush`] — not only
    /// when this segmenter has something new to publish — so a backlog left
    /// over from an earlier call keeps getting retried even on a tick that
    /// produces nothing new, and the tail is drained (with this same
    /// deadline/expiry rule) at end of stream rather than lost.
    ///
    /// While the front is stuck, tracks how long via [`Self::pending_since`]
    /// and, once [`PublishQueueLimits::max_wait`] elapses **or**
    /// [`PublishQueueLimits::max_queued_segments`] is reached (memory must stay bounded
    /// even before the deadline, for a pin that never advances at all),
    /// force-expires the blocking pin via
    /// [`SegmentWriter::expire_stalled_pins`] and retries immediately —
    /// applying, non-blockingly, the exact bound
    /// `SegmentWriter::publish_segment`'s own internal blocking wait uses.
    pub(crate) fn drain_pending(&mut self, now: stage::Instant) {
        self.now = now;
        drain_publish_queue(
            &mut self.segment_writer,
            &mut self.pending,
            &mut self.pending_since,
            self.config.limits.publish,
            self.now,
        );
    }

    /// The init segment bytes — built once, at construction, stable for the
    /// life of the segmenter (mirrors [`LlHlsSegmenter::init_segment`]'s own
    /// doc). Always `None` under [`Container::MpegTs`].
    /// Callers publish it with the host's `set_init` once the program is
    /// registered.
    pub fn init_segment(&self) -> Option<Vec<u8>> {
        let mut damage = self.extra_damage.lock();
        self.seg.init_segment(&mut damage)
    }

    /// Drain every sample this program's cursor has observed since the last
    /// call, push it through the segmenter, and publish whatever parts/
    /// segments that produced. Returns `(parts_published, segments_published)`
    /// this call — issue #809: `drive_program_segmenters` sums these across
    /// every segmenter to drive `crate::prometheus::PARTS_PRODUCED_TOTAL`/
    /// `SEGMENTS_PRODUCED_TOTAL`.
    ///
    /// A track-set change (issue #781) arrives in-band as
    /// [`SampleCursorItem::TracksChanged`], ordered against the samples: every
    /// sample before it is segmented under the previous track set, every one
    /// after under the new. The segmenter admits new tracks in place or, for
    /// fMP4 (which has no in-place `add_track`), flushes the old segmenter and
    /// rebuilds it at that boundary; the rebuild gates only video until the new
    /// level's first sync sample, so audio keeps flowing.
    pub fn pump(
        &mut self,
        program: ProgramId,
        trunk: &Trunk,
        events: &mut Vec<SegmenterEvent>,
        siblings: &dyn SiblingTrunks,
        now: stage::Instant,
    ) -> (usize, usize) {
        let mut totals = (0, 0);
        loop {
            let (parts, segments) = self.pump_batch(program, trunk, events, siblings, now);
            totals.0 += parts;
            totals.1 += segments;
            if !self.backlogged {
                return totals;
            }
        }
    }

    /// [`Self::pump`] for at most `SegmenterLimits::pump_batch_items` queued items, leaving the rest queued and
    /// setting `backlogged` so the caller can yield to the runtime before the next batch.
    pub fn pump_batch(
        &mut self,
        program: ProgramId,
        trunk: &Trunk,
        events: &mut Vec<SegmenterEvent>,
        siblings: &dyn SiblingTrunks,
        now: stage::Instant,
    ) -> (usize, usize) {
        self.now = now;
        for follower in &mut self.followers {
            follower.set_now(now);
        }
        for follower in &mut self.subtitle_followers {
            follower.set_now(now);
        }
        let mut drained = 0usize;
        self.backlogged = false;
        loop {
            if drained == self.config.limits.pump_batch_items.get() {
                self.backlogged = true;
                break;
            }
            let Some(item) = self.cursor.poll() else {
                break;
            };
            drained += 1;
            if let SampleCursorItem::TracksChanged { generation, tracks }
            | SampleCursorItem::TracksLagged {
                generation, tracks, ..
            } = item
            {
                if generation > self.track_generation {
                    let previous_tracks = std::mem::replace(&mut self.published_tracks, tracks);
                    let previous_moves = self.timescale_moves.clone();
                    match self.apply_track_change(trunk, events, siblings, generation, now) {
                        TrackChange::Admitted => {
                            events.push(SegmenterEvent::TrackSpecs(self.published_tracks.to_vec()));
                            events.push(SegmenterEvent::TracksActive(true));
                        }
                        TrackChange::Rebuilt { first_segment } => {
                            events.push(SegmenterEvent::BeginTrackSpecs {
                                first_segment,
                                specs: self.published_tracks.to_vec(),
                            });
                            events.push(SegmenterEvent::TracksActive(true));
                        }
                        TrackChange::NoMuxableMedia => {
                            self.published_tracks = previous_tracks;
                            self.timescale_moves = previous_moves;
                            self.enter_gap(program, trunk, events, siblings);
                        }
                        TrackChange::Refused => {
                            self.published_tracks = previous_tracks;
                            self.timescale_moves = previous_moves;
                        }
                    }
                    self.track_generation = generation;
                    self.timeline.on_tracks(&self.published_tracks);
                    self.caption_detectors.clear();
                }
            } else if let SampleCursorItem::Timed { track_id, sample } = item {
                if self.gap.is_some() {
                    continue;
                }
                let mut matched = false;
                for follower in self
                    .subtitle_followers
                    .iter_mut()
                    .filter(|f| f.source_track_id == track_id)
                {
                    follower.push(&sample);
                    matched = true;
                }
                if matched {
                    continue;
                }
                let findings = self.observe_captions(
                    track_id,
                    &sample.data,
                    sample.timing.and_then(|t| t.dts()),
                );
                events.extend(
                    findings
                        .into_vec()
                        .into_iter()
                        .map(|finding| SegmenterEvent::Damage(finding.into())),
                );
                // Start-gate (Apple authoring 7.4 MUST: segments start on a
                // sync/IDR picture, issue #1425): for a program whose track set
                // contains a video track, drop every timed sample until the
                // first sync sample of a video track has been seen. Runs
                // BEFORE the media-anchor block so dropped samples never pin
                // timeline 0.
                let tracks = Arc::clone(&self.published_tracks);
                let has_video_track = tracks.iter().any(|t| t.config.is_video());
                let track = tracks.iter().find(|t| t.track_id == track_id);
                let passes_video_only_gate =
                    self.gate_video_only && !track.is_some_and(|t| t.config.is_video());
                if has_video_track && !self.start_gate_open && !passes_video_only_gate {
                    let is_video_sample = track.is_some_and(|t| t.config.is_video());
                    let opens_gate = is_video_sample
                        && gate_opens_on(
                            &self.config,
                            track.map(|t| &t.config),
                            &sample,
                            self.idr_fallback_active,
                        );
                    // Safety valve: a video track that NEVER flags a sync
                    // sample (a broken or non-keyframe-signalling source)
                    // must not be dropped forever — after
                    // `SegmenterLimits::start_gate_max_video_dropped` video samples open the gate anyway, loudly, and let the
                    // segmenter's own cut rules apply as they did before the
                    // gate existed.
                    let valve = is_video_sample
                        && self.start_gate_video_dropped
                            >= self.config.limits.start_gate_max_video_dropped;
                    if valve {
                        tracing::warn!(
                            program = program.get(),
                            dropped = self.start_gate_dropped,
                            "start gate: no video sync sample after {} video samples; \
                             opening the gate on a non-sync sample",
                            self.config.limits.start_gate_max_video_dropped
                        );
                    } else if !opens_gate {
                        self.start_gate_dropped += 1;
                        if is_video_sample {
                            self.start_gate_video_dropped += 1;
                            // A track this program knows about always has a
                            // non-zero `Timescale`; a track it does not know
                            // has no clock at all, so there is nothing to
                            // account to the IDR wait. The sample is still
                            // gated away below, exactly as before.
                            let timescale = track.map(|t| t.timescale);
                            let tripped = self.idr_wait_applies()
                                && timescale.is_some_and(|timescale| {
                                    self.idr_wait.observe_dropped(&sample, timescale)
                                });
                            if self.idr_wait_applies() && self.config.ts_idr_fallback.falls_back() {
                                self.hold_for_fallback(is_video_sample, track_id, sample);
                            }
                            if tripped {
                                self.idr_wait_ran_out(program, events);
                                if !self.idr_hold.is_empty() {
                                    self.start_gate_open = true;
                                    tracing::info!(
                                        program = program.get(),
                                        dropped = self.start_gate_dropped,
                                        replayed = self.idr_hold.len(),
                                        "start gate opened on the first non-IDR sync sample after the IDR wait ran out"
                                    );
                                    self.start_gate_opened_logged = true;
                                    self.idr_hold_bytes = 0;
                                    for (held_track, held) in std::mem::take(&mut self.idr_hold) {
                                        self.ingest_sample(held_track, held);
                                    }
                                }
                            }
                        } else if self.idr_wait_applies()
                            && self.config.ts_idr_fallback.falls_back()
                        {
                            self.hold_for_fallback(false, track_id, sample);
                        }
                        continue;
                    }
                    self.start_gate_open = true;
                    self.gate_video_only = false;
                    self.idr_hold.clear();
                    self.idr_hold_bytes = 0;
                    if !self.start_gate_opened_logged {
                        tracing::info!(
                            program = program.get(),
                            dropped = self.start_gate_dropped,
                            video_dropped = self.start_gate_video_dropped,
                            "start gate opened on first video sync sample"
                        );
                        self.start_gate_opened_logged = true;
                    }
                }
                self.ingest_sample(track_id, sample);
                if self.timeline_reanchor_pending {
                    self.timeline_reanchor_pending = false;
                    events.push(SegmenterEvent::Damage(broadcast_core::damage::Damage::new(
                        broadcast_core::damage::DamageKind::TimelineRepaired,
                        broadcast_core::damage::Severity::Informational,
                        "segmenter timeline",
                    )));
                }
            } else if let SampleCursorItem::Lagged { skipped } = item {
                tracing::warn!(
                    program = program.get(),
                    skipped,
                    "segmenter fell behind the trunk's timed ring; those samples are lost"
                );
                if let Some(damage) = item.damage() {
                    events.push(SegmenterEvent::Damage(damage));
                }
            }
            // `Sparse`/`Degraded` items: a section-carried (sparse) track has
            // no place in either segmenter's media segment (fMP4 or classic
            // TS) and `Degraded` is cursor bookkeeping, not media — nothing
            // to feed the segmenter with either way, mirroring `media_plane::ts_session`'s
            // own reference test, which only ever matches
            // `SampleCursorItem::Timed`.
        }
        if let Some(damage) = self.seg.take_damage() {
            events.push(SegmenterEvent::Damage(damage));
        }
        for follower in &mut self.followers {
            events.extend(
                follower
                    .take_damage()
                    .into_iter()
                    .map(SegmenterEvent::Damage),
            );
        }
        for follower in &mut self.subtitle_followers {
            events.extend(
                follower
                    .take_damage()
                    .into_iter()
                    .map(SegmenterEvent::Damage),
            );
        }
        for report in self.extra_damage.lock().drain(..) {
            events.push(SegmenterEvent::Damage(report));
        }
        if self.captions_unreported {
            let languages = self
                .captions_seen
                .iter()
                .filter_map(|caption| {
                    let iso = caption.declared_language(&self.captions_declared)?;
                    Some((caption.instream_id(), bcp47_language(&iso)?))
                })
                .collect();
            let detected_vec: Vec<InstreamId> = self
                .captions_seen
                .iter()
                .map(DetectedCaption::instream_id)
                .collect();
            events.push(SegmenterEvent::ClosedCaptions {
                detected: detected_vec,
                languages,
            });
            self.captions_unreported = false;
        }
        self.publish_part_target(events);
        let counts = self.publish_ready(now);
        self.parts_produced += counts.0;
        self.segments_produced += counts.1;
        counts
    }

    fn publish_part_target(&mut self, events: &mut Vec<SegmenterEvent>) {
        let Some(part_target) = self.seg.part_target() else {
            return;
        };
        if self.part_target_published != Some(part_target) {
            events.push(SegmenterEvent::PartTarget(part_target));
            self.part_target_published = Some(part_target);
        }
    }

    /// Fold one video sample into its track's caption detector, returning
    /// what the caption SEI walk could not parse in it.
    fn observe_captions(
        &mut self,
        track_id: TrackId,
        data: &[u8],
        dts: Option<i64>,
    ) -> broadcast_bitstream::Findings {
        let mut findings = broadcast_bitstream::Findings::new();
        let declared = &mut self.captions_declared;
        let tracks = &self.published_tracks;
        let detector = self.caption_detectors.entry(track_id).or_insert_with(|| {
            let spec = tracks.iter().find(|t| t.track_id == track_id)?;
            let detector = CaptionDetector::for_config(&spec.config)?;
            *declared = declared_caption_services(&spec.es_info_descriptors);
            Some(detector)
        });
        let Some(detector) = detector else {
            return findings;
        };
        if detector.observe(data, &mut findings) {
            self.captions_seen.extend(detector.detected());
            self.captions_unreported = true;
        }
        if self.captions_scan_complete {
            return findings;
        }
        let timescale = tracks
            .iter()
            .find(|t| t.track_id == track_id)
            .map(|t| t.timescale);
        let (Some(dts), Some(timescale)) = (dts, timescale) else {
            return findings;
        };
        let started = *self.caption_scan_started.entry(track_id).or_insert(dts);
        let window_ticks = i64::try_from(
            u128::from(timescale.get()) * self.config.limits.caption_scan_window.as_millis()
                / u128::from(MILLIS_PER_SEC),
        )
        .unwrap_or(i64::MAX);
        if dts.saturating_sub(started) >= window_ticks {
            self.captions_scan_complete = true;
            self.captions_unreported = true;
        }
        findings
    }

    /// Anchor the media timeline on `sample` and push it through the
    /// segmenter.
    fn ingest_sample(&mut self, track_id: TrackId, sample: Sample) {
        if let Some(follower) = self
            .followers
            .iter_mut()
            .find(|f| f.source_track_id == track_id)
        {
            let sample = in_declared_timescale(&self.timescale_moves, track_id, sample);
            follower.push(sample, &self.leader_durations);
            return;
        }
        // Keep the internal-timeline -> source-90kHz mapping anchored
        // (issue #1083, E): anchor on the first timed sample, and
        // re-anchor on a genuine source-clock discontinuity so a jump
        // in the source PTS is not smeared across every later segment
        // boundary. This is what makes `note_segment_start` (below)
        // report the source clock the SCTE-35 events are on, not the
        // segmenter's own restart-from-zero timeline.
        if let Some(pts) = sample.timing.and_then(|t| t.pts())
            && let Some(timescale) = self
                .published_tracks
                .iter()
                .find(|t| t.track_id == track_id)
                .map(|t| t.timescale)
            && timescale.get() > 0
        {
            let elapsed = self.now.saturating_duration_since(self.ingest_origin);
            let now_us = u64::try_from(elapsed.as_micros()).unwrap_or(u64::MAX);
            let re_anchor = match self.anchor {
                None => true,
                Some(_) => self.timeline.is_jump(track_id, &sample, None, now_us),
            };
            self.timeline.record(track_id, &sample, None, now_us);
            if re_anchor {
                let fresh = MediaAnchor {
                    source_90k: rescale_to_90k(pts, timescale),
                    timeline_ns: self.next_timeline_ns,
                };
                if self.anchor.is_none() {
                    // No anchor at all yet: this IS the first
                    // segment's clock, so it applies immediately.
                    self.anchor = Some(fresh);
                } else {
                    // A discontinuity mid-stream. The segment being
                    // filled right now must keep the OLD anchor (its
                    // start really was before the jump); the new one
                    // takes effect at the next segment boundary
                    // (item 5). Every track sees its own first
                    // post-break sample, so only the first one marks
                    // the break: `pending_anchor` stays set until the
                    // next segment publishes.
                    if self.pending_anchor.is_none() {
                        self.record_break();
                    }
                    self.pending_anchor = Some(fresh);
                }
            }
        }
        let sample = in_declared_timescale(&self.timescale_moves, track_id, sample);
        if let Err(e) = self.seg.push(track_id, sample) {
            tracing::warn!(error = %e, "driver-backed segmenter push failed");
        }
    }

    /// Record a source-clock break: close the open segment and mark the next
    /// one, so the served manifests state the discontinuity the player needs
    /// (RFC 8216 §4.3.2.3 for HLS, a new `Period` for DASH). Both segmenters
    /// render the mark on the segment *after* the break from their own input,
    /// so nothing is also stamped on the segment that closes at the seam.
    fn record_break(&mut self) {
        if let Err(e) = self.seg.discontinuity() {
            tracing::warn!(error = %e, "segmenter refused the timeline discontinuity");
        }
        // The manifest discontinuity the players see is the same event in the
        // segmenter's own vocabulary; `pump` turns this into the report a host
        // that counts what viewers missed reads.
        self.timeline_reanchor_pending = true;
    }

    /// Keep `sample` for the IDR-fallback replay: collection starts at the
    /// first non-IDR sync sample of a video track and takes every sample after
    /// it, so the replay opens on the oldest random-access point the wait saw.
    fn hold_for_fallback(&mut self, is_video: bool, track_id: TrackId, sample: Sample) {
        if self.idr_hold.is_empty() && !(is_video && sample.flags.is_sync) {
            return;
        }
        self.idr_hold_bytes = self.idr_hold_bytes.saturating_add(sample.data.len());
        self.idr_hold.push_back((track_id, sample));
        if self.idr_hold_bytes > self.config.limits.idr_hold_max_bytes {
            self.idr_hold.clear();
            self.idr_hold_bytes = 0;
        }
    }

    /// Whether this route is a classic-TS output cutting on IDR only, so a
    /// stream without IDR pictures is a stall rather than normal operation.
    fn idr_wait_applies(&self) -> bool {
        matches!(self.config.container, Container::MpegTs)
            && self.config.ts_cut_policy == transmux::SegmentCutPolicy::IdrOnly
            && !self.idr_fallback_active
    }

    /// The IDR wait passed its bound: fall back to non-IDR sync samples when
    /// the route allows it, and tell the operator either way (once per route:
    /// log, `multimux_ts_hls_non_idr_total`, admin `ts_hls_idr`).
    fn idr_wait_ran_out(&mut self, _program: ProgramId, events: &mut Vec<SegmenterEvent>) {
        let falls_back = self.config.ts_idr_fallback.falls_back();
        let status = if falls_back {
            TsHlsIdrStatus::FellBack
        } else {
            TsHlsIdrStatus::Awaiting
        };
        if falls_back {
            self.idr_fallback_active = true;
            if let AnySegmenter::Ts(seg) = &mut self.seg {
                seg.fall_back_to_any_rap();
            }
        }
        self.non_idr_ts_cuts += 1;
        events.push(SegmenterEvent::TsIdrMissing(status));
    }

    /// Apply a mid-stream track-set change detected via
    /// [`Trunk::track_generation`] advancing past `self.track_generation`
    /// (issue #781).
    ///
    /// For [`Container::MpegTs`], [`StreamingTsHlsSegmenter::add_track`]
    /// admits new tracks into the running segmenter in place — the next
    /// muxed segment carries them. Removals are handled by the trunk alone
    /// (samples stop arriving for the removed track).
    ///
    /// For [`Container::Fmp4`], [`LlHlsSegmenter`] has no `add_track` so
    /// the segmenter is rebuilt from the trunk's current track set. Rebuilding
    /// must NOT reset segment numbering or the media sequence — those live
    /// in the `Trunk`'s `SegmentLog`, which is never touched here (only the
    /// `LlHlsSegmenter`'s internal `next_seq`/`current_segment` state gets
    /// fresh, but since the `Trunk` already has the published segments, the
    /// served playlist sees no discontinuity). The rebuild runs only when
    /// no samples are buffered (i.e. at a segment boundary); if the previous
    /// segmenter still holds buffered samples, they are flushed first via
    /// [`Self::pump`]'s normal drain→cut cycle, and the generation change
    /// is detected on the NEXT call (post-boundary).
    pub(crate) fn apply_track_change(
        &mut self,
        trunk: &Trunk,
        events: &mut Vec<SegmenterEvent>,
        siblings: &dyn SiblingTrunks,
        generation: u64,
        now: stage::Instant,
    ) -> TrackChange {
        self.now = now;
        let new_tracks = self
            .config
            .apply_declared_audio_profiles(self.published_tracks.to_vec());
        self.timescale_moves = timescale_moves(&self.published_tracks, &new_tracks);
        tracing::info!(
            generation,
            track_count = new_tracks.len(),
            "mid-stream track-set change detected — admitting into segmenter"
        );

        // TS adds each new track individually; fMP4 rebuilds below with the complete set.
        let is_ts = matches!(self.config.container, Container::MpegTs);
        let new_specs: Vec<TrackSpec> = if is_ts {
            new_tracks
                .iter()
                .filter(|t| {
                    ts_hls_tracks_acceptable(&self.config, events, std::iter::once(&t.config))
                })
                .cloned()
                .collect()
        } else {
            Vec::new()
        };

        if is_ts && new_specs.is_empty() {
            tracing::warn!("mid-stream track-set change left no TS-muxable track — entering a gap");
            return TrackChange::NoMuxableMedia;
        }

        let mut any_admitted = false;
        for spec in new_specs.iter().filter(|_| self.gap.is_none()) {
            match self.seg.update_track(spec, events) {
                Ok(transmux::UpdateTrackOutcome::Unchanged) => {}
                Ok(transmux::UpdateTrackOutcome::Unknown) => {
                    any_admitted |= self.seg.add_track(spec, events);
                }
                Ok(_) => any_admitted = true,
                Err(_) => {
                    any_admitted |= self.seg.add_track(spec, events);
                }
            }
        }

        if matches!(self.config.container, Container::Fmp4) || !any_admitted {
            let mut first_segment = None;
            // Rebuild the segmenter from the trunk's current complete
            // track set. The previous segmenter's buffered samples have
            // already been flushed by `pump` (which calls this before
            // draining the cursor, and the previous drain already cut any
            // due segment). The new segmenter starts fresh with the
            // updated track set.
            match self.config.container {
                Container::Fmp4 => {
                    // Only the tracks an fMP4 segmenter can carry, exactly as
                    // `try_new` filters them: a Data/Subtitle PID joining a
                    // DVB source mid-stream (a routine PMT version bump) must
                    // not make the rebuild fail (audit r07-C7, #1083).
                    let mapped = self.config.resolve_audio_sources(&new_tracks);
                    let muxable = leader_tracks(&new_tracks, &mapped);
                    if muxable.is_empty() {
                        tracing::warn!(
                            "mid-stream track-set change left no fMP4-muxable track — \
                             entering a gap"
                        );
                        return TrackChange::NoMuxableMedia;
                    }
                    // Flush the old segmenter in place, drain its output and
                    // read its next sequence numbers — the replacement
                    // resumes from there so segment numbering is strictly
                    // monotonic (issue #781 BLOCKER). The old segmenter stays
                    // installed until the replacement is built, so a failed
                    // rebuild leaves a working fMP4 segmenter, never a
                    // placeholder of another container.
                    let AnySegmenter::Fmp4(old_seg) = &mut self.seg else {
                        return TrackChange::Refused;
                    };
                    if let Err(e) = old_seg.flush() {
                        tracing::warn!(error = %e, "old segmenter flush on rebuild failed");
                    }
                    // Stream order, not "all parts then all segments" — see
                    // `Self::publish_in_stream_order`'s own doc for why the
                    // latter can publish a later segment's opening part
                    // ahead of an earlier segment's own close.
                    let parts = old_seg.take_ready_parts();
                    let segments: Vec<ReadySegment> = old_seg
                        .take_ready_segments()
                        .into_iter()
                        .map(Into::into)
                        .collect();
                    let (next_seq, mut current_seg) = old_seg.next_sequence_numbers();
                    if let Some(gap) = self.gap {
                        current_seg = current_seg.max(gap.resume_segment.value());
                    }
                    let part_cuts = old_seg.take_ready_part_cuts();
                    self.note_leader_segments(&segments);
                    let leader_parts = self.leader_parts(&part_cuts, &parts);
                    let last_flushed = segments.iter().map(|s| s.segment_seq.value()).max();
                    self.publish_in_stream_order(parts, segments);
                    self.feed_followers(part_cuts, &leader_parts);
                    self.finish_followers();
                    let last_queued = self
                        .last_queued_segment(trunk)
                        .into_iter()
                        .chain(last_flushed)
                        .max();
                    let new_init_first_segment =
                        SegmentSeq::new(last_queued.unwrap_or(0)).saturating_next();
                    first_segment = Some(new_init_first_segment);

                    match build_fmp4_segmenter(&self.config, muxable, next_seq, current_seg) {
                        Ok(seg) => {
                            if let Ok(init) = seg.init_segment() {
                                events.push(SegmenterEvent::InitFrom {
                                    init,
                                    first_segment: new_init_first_segment,
                                });
                            }
                            self.seg = AnySegmenter::Fmp4(seg);
                            self.part_target_published = None;
                            self.rebuild_followers(trunk, siblings, &mapped, &new_tracks);
                            self.rearm_start_gate(true);
                            tracing::info!(
                                "fMP4 segmenter rebuilt with updated track set for \
                                 mid-stream addition (resuming seq={next_seq} seg={current_seg})"
                            );
                        }
                        Err(e) => {
                            tracing::warn!(
                                error = %e,
                                "fMP4 segmenter rebuild failed — keeping the current \
                                 segmenter, track change dropped"
                            );
                            return TrackChange::Refused;
                        }
                    }
                }
                Container::MpegTs => {
                    // TS segmenter: the rebuild path. Should only be reached
                    // if add_track failed on every new track (unusual).
                    //
                    // Seeded from `self.segment_writer.next_sequence_number()`
                    // — same reasoning as `try_new`'s own Ts arm: the plain
                    // `StreamingTsHlsSegmenter::new` always numbers its first
                    // cut segment `0`, which this `Trunk` (already holding
                    // segments from the *old* segmenter this rebuild is
                    // replacing) rejects as non-monotonic forever after.
                    let mut next_seq = self.segment_writer.next_sequence_number();
                    if let Some(gap) = self.gap {
                        next_seq = next_seq.max(gap.resume_segment);
                    }
                    match build_ts_segmenter(
                        &self.config,
                        new_tracks.to_vec(),
                        next_seq.value(),
                        self.config.target_duration,
                    ) {
                        Ok(seg) => {
                            let mut seg = seg.with_cut_policy(self.config.ts_cut_policy);
                            if self.idr_fallback_active {
                                seg.fall_back_to_any_rap();
                            }
                            let replaced = std::mem::replace(&mut self.seg, AnySegmenter::Ts(seg));
                            if let AnySegmenter::Ts(mut old) = replaced {
                                if let Err(e) = broadcast_core::stage::Stage::finish(&mut old) {
                                    tracing::warn!(error = %e, "old TS segmenter finish on rebuild failed");
                                }
                                let mut segments: Vec<ReadySegment> = Vec::new();
                                while let Some(item) = broadcast_core::stage::Stage::poll(&mut old)
                                {
                                    if let transmux::mux_stage::MuxOutput::Segment(segment) = item {
                                        segments.push(ReadySegment::from(*segment));
                                    }
                                }
                                self.publish_in_stream_order(Vec::new(), segments);
                            }
                            self.rearm_start_gate(false);
                            tracing::info!(
                                "TS segmenter rebuilt with updated track set for \
                                 mid-stream addition"
                            );
                        }
                        Err(e) => {
                            tracing::warn!(
                                error = %e,
                                "TS segmenter rebuild failed — track addition dropped"
                            );
                            return TrackChange::Refused;
                        }
                    }
                }
                // `#[non_exhaustive]`: a future container has no rebuild
                // path — log and carry on.
                _ => {
                    tracing::warn!(
                        "mid-stream track-set change on an unsupported container — \
                         new tracks will not be served"
                    );
                    return TrackChange::Refused;
                }
            }
            if self.gap.take().is_some() {
                self.mark_next_discontinuous = true;
            }
            return first_segment.map_or(TrackChange::Admitted, |first_segment| {
                TrackChange::Rebuilt { first_segment }
            });
        }
        TrackChange::Admitted
    }

    fn last_queued_segment(&self, trunk: &Trunk) -> Option<u32> {
        self.pending
            .iter()
            .filter_map(|p| match p {
                PendingPublish::Segment(entry) => Some(entry.sequence_number.value()),
                _ => None,
            })
            .chain(trunk.last_closed_segment().map(SegmentSeq::value))
            .max()
    }

    fn enter_gap(
        &mut self,
        _program: ProgramId,
        trunk: &Trunk,
        events: &mut Vec<SegmenterEvent>,
        _siblings: &dyn SiblingTrunks,
    ) {
        events.push(SegmenterEvent::TracksActive(false));
        if self.gap.is_some() {
            return;
        }
        self.flush(self.now);
        let seq = SegmentSeq::new(self.last_queued_segment(trunk).unwrap_or(0)).saturating_next();
        let duration = self.config.target_duration;
        let start_ns = self.next_timeline_ns;
        self.next_timeline_ns = self
            .next_timeline_ns
            .saturating_add(u64::try_from(duration.as_nanos()).unwrap_or(u64::MAX));
        if !self.followers.is_empty() || !self.subtitle_followers.is_empty() {
            self.remember_leader_duration(seq.value(), duration);
        }
        self.publish_without_blocking(
            PendingPublish::Segment(SegmentEntry::new(
                Vec::new(),
                seq,
                duration,
                broadcast_core::stage::Instant::from_nanos(start_ns),
                false,
            )),
            self.now,
        );
        self.gap = Some(GapState {
            resume_segment: seq.saturating_next(),
        });
    }

    /// Parts published into the trunk since construction.
    pub fn parts_produced(&self) -> usize {
        self.parts_produced
    }
    /// Segments published into the trunk since construction.
    pub fn segments_produced(&self) -> usize {
        self.segments_produced
    }
    /// TS-HLS cuts made on a non-IDR random-access point.
    pub fn non_idr_ts_cuts(&self) -> u64 {
        self.non_idr_ts_cuts
    }

    /// Finalizes the trailing partial segment and finishes every follower.
    /// Call once when the driver reaches a terminal health state, so a
    /// disconnecting route does not drop its last partial segment.
    /// Returns `(parts_published, segments_published)` from this call.
    pub fn flush(&mut self, now: stage::Instant) -> (usize, usize) {
        self.now = now;
        if let Err(e) = self.seg.finish() {
            tracing::warn!(error = %e, "driver-backed segmenter flush failed");
        }
        let counts = self.publish_ready(now);
        self.parts_produced += counts.0;
        self.segments_produced += counts.1;
        self.finish_followers();
        counts
    }

    fn finish_followers(&mut self) {
        for follower in &mut self.followers {
            follower.finish(&self.leader_durations);
        }
        for follower in &mut self.subtitle_followers {
            follower.finish(&self.leader_durations);
        }
    }

    /// Retries [`Self::pending`] first (issue #1082 T7: this must happen on
    /// every call — `pump`'s and `flush`'s own docs — not only when there is
    /// something new to publish, so a backlog left over from an earlier
    /// call keeps draining even on an otherwise-idle tick, and the tail is
    /// drained rather than lost at end of stream), then queues whatever
    /// this segmenter has newly finished producing, in stream order — see
    /// [`Self::publish_in_stream_order`].
    pub(crate) fn publish_ready(&mut self, now: stage::Instant) -> (usize, usize) {
        self.drain_pending(now);
        let parts = self.seg.take_ready_parts();
        let segments = self.seg.take_ready_segments();
        let part_cuts = self.seg.take_ready_part_cuts();
        self.note_leader_segments(&segments);
        let leader_parts = self.leader_parts(&part_cuts, &parts);
        let counts = self.publish_in_stream_order(parts, segments);
        self.feed_followers(part_cuts, &leader_parts);
        counts
    }

    fn note_leader_segments(&mut self, segments: &[ReadySegment]) {
        if self.followers.is_empty() && self.subtitle_followers.is_empty() {
            return;
        }
        for segment in segments {
            self.remember_leader_duration(segment.segment_seq.value(), segment.duration);
        }
    }

    fn remember_leader_duration(&mut self, seq: u32, duration: Duration) {
        self.leader_durations.insert(seq, duration);
        while self.leader_durations.len() > self.config.limits.leader_duration_history {
            self.leader_durations.pop_first();
        }
    }

    /// The cuts paired with the duration the leader's own part has, for the
    /// subtitle followers: their parts carry the video playlist's durations.
    fn leader_parts(&self, cuts: &[PartCutReady], parts: &[PartInfo]) -> Vec<LeaderPart> {
        if self.subtitle_followers.is_empty() {
            return Vec::new();
        }
        cuts.iter()
            .filter_map(|cut| {
                let part = parts.iter().find(|p| {
                    u64::from(p.segment_seq) == u64::from(cut.msn) && p.part_index == cut.part_index
                })?;
                Some(LeaderPart {
                    cut: *cut,
                    duration: part.duration,
                })
            })
            .collect()
    }

    fn feed_followers(&mut self, cuts: Vec<PartCutReady>, leader_parts: &[LeaderPart]) {
        for follower in &mut self.subtitle_followers {
            follower.on_part_cuts(leader_parts, &self.leader_durations);
        }
        if cuts.is_empty() {
            return;
        }
        for follower in &mut self.followers {
            follower.on_part_cuts(cuts.clone(), &self.leader_durations);
        }
    }

    /// Queue one part, converting it to the `Trunk`'s [`PartEntry`] shape.
    fn queue_part(&mut self, part: PartInfo) {
        self.publish_without_blocking(PendingPublish::Part(part_entry(part)), self.now);
    }

    /// Queue one closed segment, converting it to the `Trunk`'s
    /// [`SegmentEntry`] shape and advancing [`Self::next_timeline_ns`] by
    /// its duration.
    pub(crate) fn queue_segment(&mut self, segment: ReadySegment) {
        let duration = segment.duration;
        let start_ns = self.next_timeline_ns;
        // Tell the trunk where this segment starts on the media (90 kHz)
        // clock, so `Trunk::events_in_segment` can attribute inband SCTE-35
        // events to it (issue #1083, W9 — no production caller of
        // `note_segment_start` existed before this). The start is derived
        // from the real anchor plus this segment's exact internal-timeline
        // offset — no per-segment rounding accumulation (issue #1083, E).
        if let Some(anchor) = self.anchor {
            let delta_ns = self.next_timeline_ns.saturating_sub(anchor.timeline_ns);
            let delta_90k = rescale_u64(delta_ns, Timescale::NANOS, PTS_TIMESCALE, Rounding::Floor);
            let start_90k = anchor.source_90k.saturating_add(delta_90k);
            self.segment_writer.note_segment_start(
                segment.segment_seq,
                timed_metadata::MediaTime::from_90khz_ticks(start_90k),
            );
        }
        // A discontinuity recorded while this segment was filling becomes
        // effective for the NEXT one (item 5): its `timeline_ns` is this
        // segment's end, so the next segment's start maps exactly onto the
        // post-jump source clock.
        if let Some(mut pending) = self.pending_anchor.take() {
            pending.timeline_ns = self
                .next_timeline_ns
                .saturating_add(u64::try_from(duration.as_nanos()).unwrap_or(u64::MAX));
            self.anchor = Some(pending);
        }
        self.next_timeline_ns = self
            .next_timeline_ns
            .saturating_add(u64::try_from(duration.as_nanos()).unwrap_or(u64::MAX));
        let discontinuous =
            segment.discontinuous || std::mem::take(&mut self.mark_next_discontinuous);
        self.publish_without_blocking(
            PendingPublish::Segment(SegmentEntry::new(
                segment.bytes,
                segment.segment_seq,
                duration,
                broadcast_core::stage::Instant::from_nanos(start_ns),
                discontinuous,
            )),
            self.now,
        );
    }

    /// Queue `parts` and `segments` interleaved by `segment_seq`, in the
    /// order they actually occurred on the wire — parts of segment N, then
    /// segment N's own close, then parts of segment N+1, and so on — rather
    /// than every ready part followed by every ready segment.
    ///
    /// The latter (this method's predecessor) queues `take_ready_parts()`'s
    /// *entire* batch before touching a single entry of
    /// `take_ready_segments()`. When a call's batch spans a segment
    /// boundary — the segmenter has both cut segment N *and* already
    /// produced segment N+1's opening part before this method next runs —
    /// that ordering publishes part (N+1, 0) into the `Trunk`'s live-part
    /// log (through [`Self::publish_without_blocking`], which never waits
    /// for anything ahead of it in [`Self::pending`]) before segment N's own
    /// [`SegmentEntry`] has even been queued, let alone published. A part
    /// ring reader that assumes "no part of segment N+1 precedes segment
    /// N's close" (the shape [`media_plane::trunk::Trunk::parts_in_segment`]
    /// used to rely on) then loses segment N's still-open parts entirely —
    /// and, in LL-HLS terms, the just-closing segment's own
    /// `#EXT-X-PART` tags silently vanish from the playlist.
    ///
    /// `parts` and `segments` are each already in production order
    /// (ascending `segment_seq`, and ascending `part_index` within a
    /// `segment_seq`) — a merge by `segment_seq` (a part with `segment_seq`
    /// `<=` the next unqueued segment's `segment_seq` goes first, so a
    /// segment's own trailing parts are queued immediately before its
    /// close) recovers the true interleaving without needing any additional
    /// timestamp.
    pub(crate) fn publish_in_stream_order(
        &mut self,
        parts: Vec<PartInfo>,
        segments: Vec<ReadySegment>,
    ) -> (usize, usize) {
        let mut parts = parts.into_iter().peekable();
        let mut segments = segments.into_iter().peekable();
        let mut parts_published = 0usize;
        let mut segments_published = 0usize;
        loop {
            let take_part = match (parts.peek(), segments.peek()) {
                (Some(part), Some(segment)) => part.segment_seq <= segment.segment_seq.value(),
                (Some(_), None) => true,
                (None, Some(_)) => false,
                (None, None) => break,
            };
            if take_part {
                self.queue_part(parts.next().expect("peeked Some above"));
                parts_published += 1;
            } else {
                self.queue_segment(segments.next().expect("peeked Some above"));
                segments_published += 1;
            }
        }
        (parts_published, segments_published)
    }
}

fn in_declared_timescale(
    moves: &HashMap<TrackId, (Timescale, Timescale)>,
    track_id: TrackId,
    sample: Sample,
) -> Sample {
    match moves.get(&track_id) {
        Some(&(from, to)) => sample
            .rescale_timescale(from, to)
            .expect("test timing rescales"),
        None => sample,
    }
}

fn timescale_moves(
    published: &[TrackSpec],
    declared: &[TrackSpec],
) -> HashMap<TrackId, (Timescale, Timescale)> {
    declared
        .iter()
        .filter_map(|d| {
            let from = published
                .iter()
                .find(|t| t.track_id == d.track_id)?
                .timescale;
            (from != d.timescale && from.get() > 0).then_some((d.track_id, (from, d.timescale)))
        })
        .collect()
}

/// Rescale a timestamp in `timescale` ticks to the trunk event ring's fixed
/// 90 kHz clock (issue #1083, W9). Rounds down, saturating — a value that
/// overflows `u64` is clamped, never wrapped.
fn rescale_to_90k(pts: i64, timescale: broadcast_core::timescale::Timescale) -> u64 {
    // A negative PTS (a pre-roll/PTS-base offset a demuxer may produce) is
    // clamped to 0: the event ring has no representation for a time before
    // zero, and a segment starting there simply begins the timeline.
    rescale_u64(
        u64::try_from(pts).unwrap_or(0),
        timescale,
        PTS_TIMESCALE,
        Rounding::Floor,
    )
}

#[cfg(test)]
const TEST_IDR_HOLD_MAX_BYTES: usize = 32 * 1024 * 1024;
#[cfg(test)]
const TEST_START_GATE_MAX_VIDEO_DROPPED: u64 = 1800;
#[cfg(test)]
const TEST_PUMP_BATCH_ITEMS: usize = 512;

#[cfg(test)]
const TEST_LEADER_DURATION_HISTORY: usize = 512;

#[cfg(test)]
fn test_idr_fallback() -> TsHlsIdrFallback {
    TsHlsIdrFallback::After(IdrWaitBound {
        targets: 3,
        floor: Duration::from_secs(6),
    })
}

#[cfg(test)]
fn test_timeline_jump() -> transmux::TimelineJumpConfig {
    transmux::TimelineJumpConfig::for_profile(broadcast_core::Profile::Headend)
        .with_backward(Duration::from_secs(1))
        .with_forward_slack(Duration::from_secs(5))
}

#[cfg(test)]
fn test_targets() -> SegmenterTargets {
    SegmenterTargets {
        target_duration: Duration::from_secs(1),
        part_target: Duration::from_millis(250),
        window_segments_cap: std::num::NonZeroUsize::new(8).expect("the test window is non-zero"),
        ts_idr_fallback: test_idr_fallback(),
        timeline_jump: Some(test_timeline_jump()),
    }
}

#[cfg(test)]
fn test_limits() -> SegmenterLimits {
    SegmenterLimits {
        idr_hold_max_bytes: TEST_IDR_HOLD_MAX_BYTES,
        start_gate_max_video_dropped: TEST_START_GATE_MAX_VIDEO_DROPPED,
        caption_scan_window: Duration::from_secs(10),
        pump_batch_items: std::num::NonZeroUsize::new(TEST_PUMP_BATCH_ITEMS)
            .expect("the test batch size is non-zero"),
        publish: crate::publish_queue::test_publish_limits(),
        pending: test_harness::pending_limits(),
        ts: test_harness::limits::ts_hls_timings()
            .with_max_pcr_fill(test_harness::limits::ts_max_pcr_fill()),
        trunk: crate::trunk::TrunkConfig::for_test_limits(),
        leader_duration_history: TEST_LEADER_DURATION_HISTORY,
    }
}

#[cfg(test)]
mod segmenter_tests {
    /// #4363: a finished TS-HLS segment's bytes reach the trunk entry as the
    /// segmenter's own shared buffer, not a copy of it.
    #[test]
    fn a_ready_segment_shares_the_segmenters_buffer() {
        let bytes = bytes::Bytes::from(vec![7u8; 1024]);
        let out = transmux::mux_stage::SegmentOut {
            bytes: bytes.clone(),
            summary: transmux::mux_stage::SegmentSummary {
                track: broadcast_core::ids::TrackId::new(1),
                sequence: 0,
                start: 0,
                duration: 90_000,
                timescale: 90_000,
                bytes: 1024,
                independent: true,
                discontinuous: false,
            },
            tracks: Vec::new(),
        };
        let ready = ReadySegment::from(out);
        assert_eq!(ready.bytes.as_ptr(), bytes.as_ptr());
    }

    use super::*;
    use crate::publish_queue::{
        TEST_PENDING_PUBLISH_MAX_WAIT as PENDING_PUBLISH_MAX_WAIT,
        TEST_PENDING_PUBLISH_QUEUE_CAP as PENDING_PUBLISH_QUEUE_CAP,
    };
    use crate::trunk::{
        ArchiveOverrun, EventAnchor, PartEntry, RetentionClass, SegmentCursorItem, TrunkConfig,
    };
    use broadcast_hls::PartIndex;
    use timed_metadata::MediaTime;
    use transmux::pipeline::CodecConfig;

    pub(super) const FRAME_DUR: u32 = transmux::VIDEO_CLOCK_RATE / 30;
    pub(super) const GOP: u32 = 30;

    pub(super) use test_harness::values::nz;
    pub(super) fn sample_at(i: u32, is_sync: bool) -> Sample {
        let nal = [0x65u8, 0xAAu8.wrapping_add(i as u8), (i % 256) as u8];
        let mut data = (nal.len() as u32).to_be_bytes().to_vec();
        data.extend_from_slice(&nal);
        Sample::new(
            data,
            Some(i64::from(i) * i64::from(FRAME_DUR)),
            Some(i64::from(i) * i64::from(FRAME_DUR)),
            Some(FRAME_DUR),
            is_sync,
        )
        .expect("valid timing")
    }

    /// A real H.264 video track at 90 kHz, as `media_plane::ts_session`'s
    /// test support builds it.
    pub(super) fn track_spec(track_id: TrackId) -> TrackSpec {
        crate::ts_session::test_support::track_spec(track_id)
    }

    /// A Data track (a DVB SCTE-35/teletext PID) that cannot ride in fMP4.
    pub(super) fn data_track_spec(track_id: TrackId) -> TrackSpec {
        TrackSpec::new(
            track_id,
            Timescale::try_new(90_000).expect("non-zero timescale"),
            CodecConfig::Data {
                identity: transmux::pipeline::DataIdentity::Ts {
                    stream_type: 0x86,
                    descriptors: Vec::new(),
                    carriage: transmux::pipeline::DataCarriage::Sections,
                },
            },
        )
    }

    pub(super) fn fake_ready_entry(seq: u32) -> SegmentEntry {
        SegmentEntry::new(
            bytes::Bytes::from(vec![seq as u8; 4]),
            SegmentSeq::new(seq),
            Duration::from_secs(1),
            broadcast_core::stage::Instant::from_nanos(u64::from(seq)),
            false,
        )
    }

    /// A helper for these low-level tests: build a `ProgramSegmenter`
    /// directly (bypassing `try_new`'s real TS/fMP4 pipeline) over a
    /// caller-supplied `Trunk`, so a test can control the `Trunk`'s segment
    /// capacity and pins precisely.
    pub(super) fn bare_segmenter(trunk: &Arc<Trunk>) -> ProgramSegmenter {
        let segment_writer = trunk.segment_writer().expect("first take succeeds");
        let seg = AnySegmenter::Ts(
            StreamingTsHlsSegmenter::new(
                vec![track_spec(TrackId::new(1))],
                core::time::Duration::from_secs(1),
                8,
                test_harness::pending_limits(),
                test_harness::limits::ts_hls_timings(),
            )
            .expect("valid placeholder TS segmenter"),
        );
        let mut ps = ProgramSegmenter {
            config: SegmenterConfig::new(test_limits(), test_targets()),
            extra_damage: parking_lot::Mutex::new(Vec::new()),
            parts_produced: 0,
            segments_produced: 0,
            non_idr_ts_cuts: 0,
            backlogged: false,
            timescale_moves: HashMap::new(),
            cursor: trunk.subscribe_from_backlog(),
            segment_writer,
            seg,
            mark_next_discontinuous: false,
            gap: None,
            next_timeline_ns: 0,
            track_generation: trunk.track_generation(),
            published_tracks: trunk.tracks(),
            gate_video_only: false,
            pending: VecDeque::new(),
            now: stage::Instant::ZERO,
            pending_since: None,
            anchor: None,
            pending_anchor: None,
            start_gate_open: false,
            start_gate_dropped: 0,
            start_gate_video_dropped: 0,
            start_gate_opened_logged: false,
            timeline_reanchor_pending: false,
            idr_wait: transmux::IdrWait::new(std::time::Duration::from_secs(6)),
            idr_fallback_active: false,
            idr_hold: VecDeque::new(),
            idr_hold_bytes: 0,
            followers: Vec::new(),
            subtitle_followers: Vec::new(),
            leader_durations: LeaderDurations::new(),
            caption_detectors: HashMap::new(),
            captions_seen: BTreeSet::new(),
            captions_declared: Vec::new(),
            captions_unreported: false,
            caption_scan_started: HashMap::new(),
            captions_scan_complete: false,
            part_target_published: None,
            timeline: transmux::JumpDetector::new(Some(test_timeline_jump())),
            ingest_origin: broadcast_core::stage::Instant::ZERO,
        };
        ps.timeline.on_tracks(&ps.published_tracks);
        ps
    }

    /// Pre-populate `trunk`'s segment log with segments `1..=5`, as if
    /// published by an earlier `SegmentWriter`.
    pub(super) fn pre_seed_five_segments(trunk: &Arc<Trunk>) {
        let seeding_writer = trunk.segment_writer().expect("first take succeeds");
        for seq in 1..=5u32 {
            seeding_writer
                .publish_segment(fake_ready_entry(seq))
                .expect("pre-seed accepted");
        }
    }

    pub(super) fn pending_sequence_numbers(segmenter: &ProgramSegmenter) -> Vec<u32> {
        segmenter
            .pending
            .iter()
            .map(|item| match item {
                PendingPublish::Segment(e) => e.sequence_number.value(),
                PendingPublish::Part(p) => p.segment_number.value(),
            })
            .collect()
    }

    pub(super) const NO_SIBLINGS: () = ();

    /// Build a segmenter for `trunk` with the route-like config a test wants.
    pub(super) fn segmenter_for(trunk: &Arc<Trunk>, config: SegmenterConfig) -> ProgramSegmenter {
        let (segmenter, events) = ProgramSegmenter::try_new_with_siblings(
            trunk,
            config,
            &NO_SIBLINGS,
            stage::Instant::ZERO,
        );
        assert!(
            events.is_empty(),
            "a healthy build emits no constructor events"
        );
        segmenter.expect("segmenter builds")
    }

    /// A trunk sized like the start-gate tests want (a 64-frame sample ring)
    /// carrying one real H.264 video track.
    pub(super) fn video_trunk() -> (Arc<Trunk>, crate::trunk::TrunkWriter) {
        let trunk = Trunk::new(
            TrunkConfig::for_test()
                .with_timed_capacity(nz(64))
                .with_sparse_capacity(nz(64))
                .with_segment_capacity(nz(16))
                .with_event_capacity(nz(8))
                .with_part_capacity(nz(8)),
        );
        let writer = trunk.writer().expect("writer");
        writer.set_tracks(vec![track_spec(TrackId::new(1))]);
        (trunk, writer)
    }

    /// The AAC track spec of the public `h264-aac.ts` capture, renumbered.
    pub(super) fn aac_track_spec(track_id: TrackId) -> TrackSpec {
        let ts = test_fixtures::read("ts/h264-aac.ts");
        let media = test_harness::collect::media_from_ts(&ts).expect("demux TS");
        let mut spec = media
            .tracks
            .iter()
            .find(|t| matches!(t.spec.config, CodecConfig::Aac { .. }))
            .expect("fixture has an AAC track")
            .spec
            .clone();
        spec.track_id = track_id;
        spec
    }

    pub(super) fn fmp4_config() -> SegmenterConfig {
        SegmenterConfig::new(test_limits(), test_targets())
            .with_container(Container::Fmp4)
            .with_target_duration(Duration::from_secs(1))
            .with_part_target(Duration::from_millis(250))
    }

    pub(super) fn ts_config() -> SegmenterConfig {
        SegmenterConfig::new(test_limits(), test_targets())
            .with_container(Container::MpegTs)
            .with_target_duration(Duration::from_secs(1))
            .with_part_target(Duration::from_millis(250))
    }

    /// A zero timescale is an error where it is read, never a silent 1 Hz:
    /// the typed boundary refuses it (`Timescale::try_new(0)`), and
    /// `rescale_to_90k` only ever sees a non-zero `Timescale`.
    #[test]
    pub(super) fn a_zero_timescale_is_a_typed_error_not_a_silent_one() {
        let err = Timescale::try_new(0).expect_err("a zero timescale is an error");
        assert_eq!(err.field, "timescale");
        assert_eq!(err.reason, "must be non-zero");
        assert_eq!(
            rescale_to_90k(7, Timescale::try_new(1).expect("non-zero timescale")),
            7 * 90_000
        );
    }

    /// Issue #1083 W9: the production segmenter must call
    /// [`SegmentWriter::note_segment_start`], so the trunk's per-segment
    /// event attribution (`Trunk::events_in_segment`) is non-empty for a
    /// segment a real SCTE-35 event falls inside. Before this fix nothing in
    /// production ever called `note_segment_start`, so the DASH `emsg`
    /// injection path (`crate::origin::resource::inject_segment_events`) saw
    /// an empty event list for every real segment.
    ///
    /// Drives the real `ProgramSegmenter::pump` (the production entry point
    /// `drive_program_segmenters` calls, where the segment start is
    /// recorded), not a direct `seg.push` — the latter would bypass exactly
    /// the code this fixes.
    ///
    /// Biting test: delete the `self.segment_writer.note_segment_start(...)`
    /// call from `queue_segment` and this test's `events_in_segment` walk
    /// finds nothing, failing the assertion.
    #[test]
    pub(super) fn program_segmenter_notes_each_segments_start_media_time() {
        // A bare trunk with the real video track (90000 ticks/s == the event
        // ring's own 90 kHz clock).
        // A sample ring large enough to retain every frame (the segmenter
        // subscribes from the backlog; a small ring would evict the head).
        let trunk = Trunk::new(
            TrunkConfig::for_test()
                .with_timed_capacity(nz(512))
                .with_sparse_capacity(nz(16))
                .with_segment_capacity(nz(8))
                .with_event_capacity(nz(16))
                .with_part_capacity(nz(16)),
        );
        let writer = trunk.writer().expect("first trunk writer");
        writer.set_tracks(vec![track_spec(TrackId::new(1))]);

        // A real SCTE-35 splice_insert (event_id 2002) at pts 0.
        let splice_bytes = test_fixtures::read("scte35/splice-insert-2002.bin");
        let mut timeline = timed_metadata::Timeline::default();
        let ev = timeline.push_scte35(&splice_bytes).unwrap();
        writer.publish_event(ev, EventAnchor::Media(MediaTime::from_90khz_ticks(0)));

        // Write enough frames into the trunk to cut a few real segments (a
        // sync frame every 45 frames == 0.5 s, target 1.0 s).
        for i in 0..200u32 {
            writer.publish(
                TrackId::new(1),
                RetentionClass::Timed,
                sample_at(i, i.is_multiple_of(45)),
            );
        }

        let mut segmenter = segmenter_for(&trunk, fmp4_config());
        // `pump` drains the backlog cursor and publishes whatever segments
        // that produced — the production path.
        let mut events = Vec::new();
        segmenter.pump(
            ProgramId::new(0),
            &trunk,
            &mut events,
            &NO_SIBLINGS,
            stage::Instant::ZERO,
        );
        segmenter.flush(broadcast_core::stage::Instant::ZERO);

        let last = trunk
            .last_closed_segment()
            .expect("the segmenter must have closed at least one segment");
        let attributed = (1..=last.value()).any(|seq| {
            trunk
                .events_in_segment(SegmentSeq::new(seq))
                .iter()
                .any(|e| {
                    matches!(
                        e.event.source,
                        timed_metadata::event::SourcePayload::Scte35 { .. }
                    )
                })
        });
        assert!(
            attributed,
            "a published SCTE-35 event must be attributable to a segment;  \
            `note_segment_start` was never called by the production segmenter before W9  \
            (closed segments: 1..={last})"
        );
    }

    /// **Review item 1, `try_new`'s `Container::MpegTs` arm.** Building a
    /// TS-container segmenter against a `Trunk` that already holds segments
    /// (e.g. a `SegmentWriter` dropped and re-issued — `media_plane` issue
    /// #1082) must resume numbering from `SegmentWriter::next_sequence_number()`,
    /// not renumber from 1 — a segmenter seeded from 1 has every segment it
    /// cuts rejected as non-monotonic and dropped.
    #[test]
    pub(super) fn try_new_ts_arm_seeds_from_an_already_populated_trunk() {
        let trunk = Trunk::new(
            TrunkConfig::for_test()
                .with_timed_capacity(nz(64))
                .with_sparse_capacity(nz(64))
                .with_segment_capacity(nz(16))
                .with_event_capacity(nz(8))
                .with_part_capacity(nz(8)),
        );
        trunk
            .writer()
            .expect("first take succeeds")
            .set_tracks(vec![track_spec(TrackId::new(1))]);
        pre_seed_five_segments(&trunk);

        let mut segmenter = segmenter_for(&trunk, ts_config());

        // Push samples through a sync boundary past the 1s target so the
        // segmenter cuts at least one real segment.
        for i in 0..90u32 {
            segmenter
                .seg
                .push(TrackId::new(1), sample_at(i, i.is_multiple_of(45)))
                .expect("push");
        }
        segmenter.publish_ready(stage::Instant::ZERO);

        assert_eq!(
            trunk.last_closed_segment(),
            Some(SegmentSeq::new(6)),
            "the first segment a freshly-built TS segmenter cuts against an \
             already-populated Trunk must resume from next_sequence_number(), \
             not renumber from 1"
        );
    }

    #[test]
    fn apply_track_change_ts_rebuild_rearms_the_start_gate() {
        let trunk = Trunk::new(
            TrunkConfig::for_test()
                .with_timed_capacity(nz(64))
                .with_sparse_capacity(nz(64))
                .with_segment_capacity(nz(16))
                .with_event_capacity(nz(8))
                .with_part_capacity(nz(8)),
        );
        trunk
            .writer()
            .expect("first take succeeds")
            .set_tracks(vec![track_spec(TrackId::new(1))]);
        let mut segmenter = bare_segmenter(&trunk);
        segmenter.config = ts_config();
        segmenter.published_tracks = trunk.tracks();
        segmenter.start_gate_open = true;
        segmenter.start_gate_dropped = 7;
        segmenter.start_gate_video_dropped = 7;
        segmenter.start_gate_opened_logged = true;
        segmenter
            .idr_hold
            .push_back((TrackId::new(1), sample_at(0, true)));
        segmenter.idr_hold_bytes = 1;

        let mut events = Vec::new();
        segmenter.apply_track_change(
            &trunk,
            &mut events,
            &NO_SIBLINGS,
            trunk.track_generation(),
            stage::Instant::ZERO,
        );

        assert!(!segmenter.start_gate_open);
        assert_eq!(segmenter.start_gate_dropped, 0);
        assert_eq!(segmenter.start_gate_video_dropped, 0);
        assert!(!segmenter.start_gate_opened_logged);
        assert!(segmenter.idr_hold.is_empty());
        assert_eq!(segmenter.idr_hold_bytes, 0);
    }

    #[test]
    fn build_fmp4_segmenter_uses_the_caller_sequence_numbers() {
        let config = fmp4_config();
        let seg = build_fmp4_segmenter(&config, vec![track_spec(TrackId::new(1))], 9, 8)
            .expect("fMP4 builder succeeds with one video track");
        assert_eq!(seg.next_sequence_numbers(), (9, 8));
    }

    /// **Review item 1's rebuild arm.** A rebuilt TS segmenter's first cut
    /// segment must resume from `next_sequence_number()`, not renumber from 1.
    #[test]
    pub(super) fn apply_track_change_ts_rebuild_seeds_from_next_sequence_number() {
        let trunk = Trunk::new(
            TrunkConfig::for_test()
                .with_timed_capacity(nz(64))
                .with_sparse_capacity(nz(64))
                .with_segment_capacity(nz(16))
                .with_event_capacity(nz(8))
                .with_part_capacity(nz(8)),
        );
        trunk
            .writer()
            .expect("first take succeeds")
            .set_tracks(vec![track_spec(TrackId::new(1))]);
        pre_seed_five_segments(&trunk);

        // `bare_segmenter` already builds its placeholder Ts segmenter over
        // track 1 — so re-announcing that same track_id below fails
        // `add_track`'s duplicate check on the (only) entry, forcing the
        // rebuild path.
        let mut segmenter = bare_segmenter(&trunk);
        // The placeholder segmenter `bare_segmenter` builds is a TS one, so
        // the rebuild it triggers below takes `apply_track_change`'s own
        // `Container::MpegTs` arm.
        segmenter.config = ts_config();

        segmenter.published_tracks = trunk.tracks();
        let mut events = Vec::new();
        segmenter.apply_track_change(
            &trunk,
            &mut events,
            &NO_SIBLINGS,
            trunk.track_generation(),
            stage::Instant::ZERO,
        );

        for i in 0..90u32 {
            segmenter
                .seg
                .push(TrackId::new(1), sample_at(i, i.is_multiple_of(45)))
                .expect("push");
        }
        segmenter.publish_ready(stage::Instant::ZERO);

        assert_eq!(
            trunk.last_closed_segment(),
            Some(SegmentSeq::new(6)),
            "the rebuilt TS segmenter's first cut segment must resume from \
             next_sequence_number(), not renumber from 1"
        );
    }

    /// Push ~3 s of 25 fps video (a keyframe every 25 frames) and publish what
    /// closes.
    pub(super) fn push_gop_run(segmenter: &mut ProgramSegmenter, first_frame: u32) {
        for i in first_frame..first_frame + 75 {
            segmenter
                .seg
                .push(TrackId::new(1), sample_at(i, i.is_multiple_of(25)))
                .expect("push");
        }
        segmenter.publish_ready(stage::Instant::ZERO);
    }

    /// Audit r07-C7 (#1083): a Data/Subtitle track joining mid-stream must
    /// neither panic the rebuild nor leave an MPEG-TS placeholder installed
    /// on an fMP4 route (which would publish TS bytes as `seg-*.m4s`). The
    /// fMP4 segmenter is rebuilt over the muxable tracks only and numbering
    /// continues.
    #[test]
    pub(super) fn fmp4_rebuild_with_a_data_track_keeps_fmp4_and_numbering() {
        let trunk = Trunk::new(
            TrunkConfig::for_test()
                .with_timed_capacity(nz(64))
                .with_sparse_capacity(nz(64))
                .with_segment_capacity(nz(16))
                .with_event_capacity(nz(8))
                .with_part_capacity(nz(64)),
        );
        let writer = trunk.writer().expect("first take succeeds");
        writer.set_tracks(vec![track_spec(TrackId::new(1))]);
        let mut segmenter = segmenter_for(&trunk, fmp4_config());
        let mut cursor = trunk.subscribe_segments();
        push_gop_run(&mut segmenter, 0);
        let before = trunk.last_closed_segment().expect("a segment closed");

        // A routine PMT version bump adds a Data PID.
        writer.set_tracks(vec![
            track_spec(TrackId::new(1)),
            data_track_spec(TrackId::new(2)),
        ]);
        segmenter.published_tracks = trunk.tracks();
        let mut events = Vec::new();
        segmenter.apply_track_change(
            &trunk,
            &mut events,
            &NO_SIBLINGS,
            trunk.track_generation(),
            stage::Instant::ZERO,
        );
        let AnySegmenter::Fmp4(rebuilt) = &segmenter.seg else {
            panic!("an fMP4 route must keep producing fMP4 after a track change");
        };
        // The rebuilt segmenter carries only the muxable tracks, so its init
        // segment is buildable (a Data track of another family makes it `DataIdentityMismatch`).
        rebuilt
            .init_segment()
            .expect("rebuilt segmenter must be able to build its init segment");

        push_gop_run(&mut segmenter, 75);
        let after = trunk.last_closed_segment().expect("segments closed");
        assert!(
            after > before,
            "numbering must continue: {before} -> {after}"
        );
        let mut checked = 0;
        while let Some(item) = cursor.poll() {
            if let SegmentCursorItem::Segment(entry) = item {
                assert_ne!(
                    entry.bytes[0], TS_SYNC_BYTE,
                    "segment {} is MPEG-TS bytes on an fMP4 route",
                    entry.sequence_number
                );
                let four_cc = &entry.bytes[4..8];
                assert!(
                    four_cc == isobmff::segments::STYP.as_slice()
                        || four_cc == isobmff::segments::MOOF.as_slice(),
                    "segment {} does not start with an fMP4 box: {:02x?}",
                    entry.sequence_number,
                    &entry.bytes[..8]
                );
                checked += 1;
            }
        }
        assert!(
            checked >= 2,
            "expected segments from both runs, saw {checked}"
        );
    }

    pub(super) const TS_SYNC_BYTE: u8 = 0x47;

    /// The effective track set a refused change leaves behind: the segmenter
    /// keeps producing fMP4 and its published set does not grow.
    #[test]
    pub(super) fn fmp4_rebuild_with_no_muxable_track_keeps_the_current_segmenter() {
        let trunk = Trunk::new(
            TrunkConfig::for_test()
                .with_timed_capacity(nz(64))
                .with_sparse_capacity(nz(64))
                .with_segment_capacity(nz(16))
                .with_event_capacity(nz(8))
                .with_part_capacity(nz(64)),
        );
        let writer = trunk.writer().expect("first take succeeds");
        writer.set_tracks(vec![track_spec(TrackId::new(1))]);
        let mut segmenter = segmenter_for(&trunk, fmp4_config());

        writer.set_tracks(vec![data_track_spec(TrackId::new(2))]);
        let mut events = Vec::new();
        segmenter.pump(
            ProgramId::new(0),
            &trunk,
            &mut events,
            &NO_SIBLINGS,
            stage::Instant::ZERO,
        );
        assert!(matches!(segmenter.seg, AnySegmenter::Fmp4(_)));
        assert!(
            events
                .iter()
                .any(|e| matches!(e, SegmenterEvent::TracksActive(false))),
            "a data-only change must announce no active tracks: {events:?}"
        );
        assert_eq!(
            segmenter
                .published_tracks
                .iter()
                .map(|t| t.track_id)
                .collect::<Vec<_>>(),
            vec![TrackId::new(1)],
            "a refused change must leave the published set the installed segmenter carries"
        );

        // And an empty set (every track removed).
        writer.set_tracks(Vec::new());
        segmenter.published_tracks = trunk.tracks();
        let mut events = Vec::new();
        segmenter.apply_track_change(
            &trunk,
            &mut events,
            &NO_SIBLINGS,
            trunk.track_generation(),
            stage::Instant::ZERO,
        );
        assert!(matches!(segmenter.seg, AnySegmenter::Fmp4(_)));
    }

    /// The in-band marker, not the trunk's generation, decides when the
    /// announced track specs move.
    #[test]
    pub(super) fn route_track_specs_follow_the_in_band_marker_not_the_trunk_generation() {
        let trunk = Trunk::new(
            TrunkConfig::for_test()
                .with_timed_capacity(nz(512))
                .with_sparse_capacity(nz(16))
                .with_segment_capacity(nz(8))
                .with_event_capacity(nz(16))
                .with_part_capacity(nz(16)),
        );
        let writer = trunk.writer().expect("first take succeeds");
        writer.set_tracks(vec![track_spec(TrackId::new(1))]);
        let mut segmenter = segmenter_for(&trunk, ts_config());
        for i in 0..10u32 {
            writer.publish(
                TrackId::new(1),
                RetentionClass::Timed,
                sample_at(i, i.is_multiple_of(45)),
            );
        }
        let mut changed = track_spec(TrackId::new(1));
        changed.timescale = broadcast_core::timescale!(45_000);
        writer.set_tracks(vec![changed.clone()]);
        assert_eq!(trunk.track_generation(), 2);
        let mut events = Vec::new();
        segmenter.pump(
            ProgramId::new(0),
            &trunk,
            &mut events,
            &NO_SIBLINGS,
            stage::Instant::ZERO,
        );
        assert!(
            events
                .iter()
                .any(|e| matches!(e, SegmenterEvent::TrackSpecs(_))),
            "the in-band marker must announce the new specs: {events:?}"
        );
        assert_eq!(segmenter.published_tracks[0].timescale.get(), 45_000);
    }

    /// Item 5 (unit): a discontinuity recorded while a segment is in progress
    /// must NOT change that segment's start — it is promoted to the NEXT
    /// segment boundary. Driven directly on the anchor state, since an fMP4
    /// segmenter cannot be made to keep cutting after a jump large enough to
    /// be detected as a discontinuity.
    ///
    /// Biting test: assign `self.anchor = Some(fresh)` unconditionally (the
    /// pre-fix behaviour) and the in-progress segment's start changes.
    #[test]
    fn a_pending_anchor_does_not_change_the_in_progress_segment() {
        let trunk = Trunk::new(
            TrunkConfig::for_test()
                .with_timed_capacity(nz(64))
                .with_sparse_capacity(nz(16))
                .with_segment_capacity(nz(8))
                .with_event_capacity(nz(16))
                .with_part_capacity(nz(16)),
        );
        trunk
            .writer()
            .expect("writer")
            .set_tracks(vec![track_spec(TrackId::new(1))]);
        let mut segmenter = segmenter_for(&trunk, fmp4_config());

        // Establish the initial anchor for segment 1.
        segmenter.anchor = Some(MediaAnchor {
            source_90k: 0,
            timeline_ns: 0,
        });
        // A discontinuity observed mid-segment-1: it must NOT retro-stamp
        // segment 1.
        segmenter.pending_anchor = Some(MediaAnchor {
            source_90k: 900_090,
            timeline_ns: 0,
        });
        assert_eq!(
            segmenter.anchor.map(|a| a.source_90k),
            Some(0),
            "the in-progress segment's anchor must be unchanged by a pending one"
        );

        // Close segment 1 (duration 1 s == 90000 ticks) -> the pending anchor
        // is promoted, offset by that segment's duration.
        segmenter.queue_segment(ReadySegment {
            bytes: vec![0u8; 8].into(),
            segment_seq: SegmentSeq::new(1),
            duration: Duration::from_secs(1),
            discontinuous: false,
        });
        let promoted = segmenter.anchor.expect("anchor promoted");
        assert_eq!(
            promoted.source_90k, 900_090,
            "the NEXT segment must be anchored to the post-jump clock"
        );
        assert_eq!(
            promoted.timeline_ns, 1_000_000_000,
            "the promoted anchor's timeline position is the end of the closed segment (1 s in ns)"
        );
        assert!(
            segmenter.pending_anchor.is_none(),
            "the pending anchor is consumed, not re-applied"
        );
    }

    /// Issue #1428: an AAC config change (sample rate or channel count) is a
    /// discontinuity trigger on a classic-TS route; an unchanged AAC
    /// re-announce is not.
    #[test]
    fn apply_track_change_ts_aac_config_change_arms_discontinuity() {
        let video = track_spec(TrackId::new(1));
        let audio = aac_track_spec(TrackId::new(2));

        let unchanged = ts_playlist_after_respec(
            vec![video.clone(), audio.clone()],
            vec![video.clone(), audio.clone()],
        );
        assert!(
            !unchanged.contains("#EXT-X-DISCONTINUITY"),
            "unchanged AAC re-announce must not arm a discontinuity: {unchanged}"
        );

        let mut rate = audio.clone();
        if let CodecConfig::Aac { sample_rate, .. } = &mut rate.config {
            *sample_rate = if *sample_rate == 48_000 {
                44_100
            } else {
                48_000
            };
        }
        let pl = ts_playlist_after_respec(
            vec![video.clone(), audio.clone()],
            vec![video.clone(), rate],
        );
        assert!(
            pl.contains("#EXT-X-DISCONTINUITY"),
            "AAC sample_rate change must arm a discontinuity: {pl}"
        );

        let mut chans = audio.clone();
        if let CodecConfig::Aac { channel_count, .. } = &mut chans.config {
            *channel_count = if *channel_count == 2 { 1 } else { 2 };
        }
        let pl = ts_playlist_after_respec(vec![video.clone(), audio], vec![video, chans]);
        assert!(
            pl.contains("#EXT-X-DISCONTINUITY"),
            "AAC channel_count change must arm a discontinuity: {pl}"
        );
    }

    /// Push a first run, apply `respec` as a track change, push a second run,
    /// and return the rebuilt TS segmenter's rendered playlist.
    fn ts_playlist_after_respec(initial: Vec<TrackSpec>, respec: Vec<TrackSpec>) -> String {
        let trunk = Trunk::new(
            TrunkConfig::for_test()
                .with_timed_capacity(nz(64))
                .with_sparse_capacity(nz(64))
                .with_segment_capacity(nz(16))
                .with_event_capacity(nz(8))
                .with_part_capacity(nz(8)),
        );
        let writer = trunk.writer().expect("first take succeeds");
        writer.set_tracks(initial);
        let mut segmenter = segmenter_for(&trunk, ts_config());
        for i in 0..45u32 {
            segmenter
                .seg
                .push(TrackId::new(1), sample_at(i, i.is_multiple_of(45)))
                .expect("push");
        }
        segmenter.publish_ready(stage::Instant::ZERO);
        writer.set_tracks(respec);
        segmenter.published_tracks = trunk.tracks();
        let mut events = Vec::new();
        segmenter.apply_track_change(
            &trunk,
            &mut events,
            &NO_SIBLINGS,
            trunk.track_generation(),
            stage::Instant::ZERO,
        );
        for i in 45..90u32 {
            segmenter
                .seg
                .push(TrackId::new(1), sample_at(i, i.is_multiple_of(45)))
                .expect("push");
        }
        segmenter.publish_ready(stage::Instant::ZERO);
        let AnySegmenter::Ts(ts) = &segmenter.seg else {
            panic!("ts")
        };
        ts.playlist().expect("playlist")
    }

    /// A changed spec must arm a discontinuity on the rebuilt TS segmenter;
    /// an unchanged re-announce must not.
    #[test]
    pub(super) fn apply_track_change_ts_changed_spec_arms_discontinuity() {
        let trunk = Trunk::new(
            TrunkConfig::for_test()
                .with_timed_capacity(nz(64))
                .with_sparse_capacity(nz(64))
                .with_segment_capacity(nz(16))
                .with_event_capacity(nz(8))
                .with_part_capacity(nz(8)),
        );
        let writer = trunk.writer().expect("first take succeeds");
        writer.set_tracks(vec![track_spec(TrackId::new(1))]);
        let mut segmenter = segmenter_for(&trunk, ts_config());

        // Push a first run so a segment closes.
        for i in 0..45u32 {
            segmenter
                .seg
                .push(TrackId::new(1), sample_at(i, i.is_multiple_of(45)))
                .expect("push");
        }
        segmenter.publish_ready(stage::Instant::ZERO);

        // Changed spec: bump the timescale (a discontinuity trigger).
        let mut changed = track_spec(TrackId::new(1));
        changed.timescale = broadcast_core::timescale!(45_000);
        writer.set_tracks(vec![changed.clone()]);
        segmenter.published_tracks = trunk.tracks();
        let mut events = Vec::new();
        segmenter.apply_track_change(
            &trunk,
            &mut events,
            &NO_SIBLINGS,
            trunk.track_generation(),
            stage::Instant::ZERO,
        );

        for i in 45..90u32 {
            segmenter
                .seg
                .push(TrackId::new(1), sample_at(i, i.is_multiple_of(45)))
                .expect("push");
        }
        segmenter.publish_ready(stage::Instant::ZERO);

        let AnySegmenter::Ts(ts) = &segmenter.seg else {
            panic!("ts")
        };
        let pl = ts.playlist().expect("playlist");
        assert!(
            pl.contains("#EXT-X-DISCONTINUITY"),
            "changed spec must arm a discontinuity: {pl}"
        );

        // Unchanged re-announce: no discontinuity armed.
        let trunk2 = Trunk::new(
            TrunkConfig::for_test()
                .with_timed_capacity(nz(64))
                .with_sparse_capacity(nz(64))
                .with_segment_capacity(nz(16))
                .with_event_capacity(nz(8))
                .with_part_capacity(nz(8)),
        );
        let writer2 = trunk2.writer().expect("first take succeeds");
        writer2.set_tracks(vec![track_spec(TrackId::new(1))]);
        let mut segmenter2 = segmenter_for(&trunk2, ts_config());
        for i in 0..45u32 {
            segmenter2
                .seg
                .push(TrackId::new(1), sample_at(i, i.is_multiple_of(45)))
                .expect("push");
        }
        segmenter2.publish_ready(stage::Instant::ZERO);
        writer2.set_tracks(vec![track_spec(TrackId::new(1))]);
        segmenter2.published_tracks = trunk2.tracks();
        let mut events2 = Vec::new();
        segmenter2.apply_track_change(
            &trunk2,
            &mut events2,
            &NO_SIBLINGS,
            trunk2.track_generation(),
            stage::Instant::ZERO,
        );
        for i in 45..90u32 {
            segmenter2
                .seg
                .push(TrackId::new(1), sample_at(i, i.is_multiple_of(45)))
                .expect("push");
        }
        segmenter2.publish_ready(stage::Instant::ZERO);
        let AnySegmenter::Ts(ts2) = &segmenter2.seg else {
            panic!("ts")
        };
        let pl2 = ts2.playlist().expect("playlist");
        assert!(
            !pl2.contains("#EXT-X-DISCONTINUITY"),
            "unchanged re-announce must not arm a discontinuity: {pl2}"
        );
    }

    /// `ProgramSegmenter::publish_without_blocking` must never call the
    /// blocking `SegmentWriter::publish_segment` — `pump`/`flush` run
    /// synchronously on whatever thread the owning async ingest task is
    /// scheduled on (a shared tokio worker in production), so a stalled
    /// `ArchiveOverrun::StallIngest` DVR pin blocking that call would park
    /// the worker thread for up to `media_plane`'s bounded wait.
    #[test]
    pub(super) fn publish_without_blocking_never_blocks_the_calling_thread() {
        // Segment-log capacity 1, and a `StallIngest` pin this test never
        // drains: every publish past the first would need to block under
        // the pre-fix, direct `publish_segment` call. Only 5 entries — well
        // under `PENDING_PUBLISH_QUEUE_CAP` — so the queue-depth expiry
        // (tested separately below) does not also fire here.
        let trunk = Trunk::new(
            TrunkConfig::for_test()
                .with_timed_capacity(nz(8))
                .with_sparse_capacity(nz(8))
                .with_segment_capacity(nz(1))
                .with_event_capacity(nz(8))
                .with_part_capacity(nz(8)),
        );
        let _pinned_cursor = trunk.pin_segments(ArchiveOverrun::StallIngest);
        let mut segmenter = bare_segmenter(&trunk);

        let (done_tx, done_rx) = std::sync::mpsc::channel();
        let handle = std::thread::spawn(move || {
            for seq in 1..=5u32 {
                segmenter.publish_without_blocking(
                    PendingPublish::Segment(fake_ready_entry(seq)),
                    stage::Instant::ZERO,
                );
            }
            done_tx.send(segmenter).expect("send back for inspection");
        });

        let segmenter = done_rx.recv_timeout(Duration::from_millis(500)).expect(
            "publish_without_blocking must never block — the pinned \
                 cursor above is never drained in this test",
        );
        handle.join().unwrap();

        // Nothing was silently dropped: whatever could not go through yet
        // is queued, in order, for the next call to retry.
        assert_eq!(
            pending_sequence_numbers(&segmenter),
            (2..=5).collect::<Vec<_>>(),
            "the queue must hold exactly the entries that could not be \
             published yet, in order — seq 1 alone fit before capacity was reached"
        );
    }

    #[test]
    pub(super) fn pending_queue_is_capped_even_before_the_deadline_elapses() {
        let trunk = Trunk::new(
            TrunkConfig::for_test()
                .with_timed_capacity(nz(8))
                .with_sparse_capacity(nz(8))
                .with_segment_capacity(nz(1))
                .with_event_capacity(nz(8))
                .with_part_capacity(nz(8)),
        );
        let mut stall = trunk.pin_segments(ArchiveOverrun::StallIngest);
        let mut segmenter = bare_segmenter(&trunk);

        // Publish well past the cap; the never-drained `stall` pin blocks
        // every eviction past the first.
        for seq in 1..=(PENDING_PUBLISH_QUEUE_CAP as u32 + 20) {
            segmenter.publish_without_blocking(
                PendingPublish::Segment(fake_ready_entry(seq)),
                stage::Instant::ZERO,
            );
        }

        assert!(
            segmenter.pending.len() <= PENDING_PUBLISH_QUEUE_CAP,
            "queue length {} exceeded the cap {}",
            segmenter.pending.len(),
            PENDING_PUBLISH_QUEUE_CAP
        );
        // The stalled pin must actually have been terminated (live output
        // unfroze), not merely have its backlog silently truncated.
        assert!(
            matches!(stall.poll(), Some(SegmentCursorItem::Terminated)),
            "the stalled StallIngest pin must be terminated once the queue cap is hit"
        );
    }

    #[test]
    pub(super) fn queue_cap_counts_stuck_segments_not_queued_parts() {
        let trunk = Trunk::new(
            TrunkConfig::for_test()
                .with_timed_capacity(nz(8))
                .with_sparse_capacity(nz(8))
                .with_segment_capacity(nz(1))
                .with_event_capacity(nz(64))
                .with_part_capacity(nz(64)),
        );
        let mut stall = trunk.pin_segments(ArchiveOverrun::StallIngest);
        let mut segmenter = bare_segmenter(&trunk);

        // Seg 1 fills the (capacity-1) segment log with no eviction needed,
        // so it publishes immediately. Seg 2 needs to evict seg 1, which
        // the never-drained `stall` pin (still sitting on seg 1) blocks —
        // this is the one that actually gets stuck.
        segmenter.publish_without_blocking(
            PendingPublish::Segment(fake_ready_entry(1)),
            stage::Instant::ZERO,
        );
        segmenter.publish_without_blocking(
            PendingPublish::Segment(fake_ready_entry(2)),
            stage::Instant::ZERO,
        );

        // ...then far more parts than the (item-count) cap used to allow —
        // simulating an LL-HLS route's part cadence while that one segment
        // stays stuck. Every one of these queues up behind the stuck
        // segment (parts never jump ahead — see `publish_in_stream_order`'s
        // own doc) rather than draining.
        for i in 0..(PENDING_PUBLISH_QUEUE_CAP as u32 * 4) {
            segmenter.publish_without_blocking(
                PendingPublish::Part(PartEntry::new(
                    bytes::Bytes::from_static(b"x"),
                    SegmentSeq::new(2),
                    PartIndex::new(i),
                    Duration::from_millis(200),
                    i == 0,
                )),
                stage::Instant::ZERO,
            );
        }

        // `stall`'s cursor legitimately has real backlog to read (seg 1) —
        // the assertion is that it was never force-expired (`Terminated`),
        // not that `poll()` returns nothing at all.
        assert!(
            !matches!(stall.poll(), Some(SegmentCursorItem::Terminated)),
            "a single stuck segment behind a flood of queued parts must not \
             force-expire the pin — only PENDING_PUBLISH_QUEUE_CAP SEGMENTS \
             (or the 30s deadline) may do that"
        );
    }

    #[test]
    pub(super) fn stuck_segment_under_the_deadline_is_not_expired() {
        let trunk = Trunk::new(
            TrunkConfig::for_test()
                .with_timed_capacity(nz(8))
                .with_sparse_capacity(nz(8))
                .with_segment_capacity(nz(1))
                .with_event_capacity(nz(8))
                .with_part_capacity(nz(8)),
        );
        let mut stall = trunk.pin_segments(ArchiveOverrun::StallIngest);
        let mut segmenter = bare_segmenter(&trunk);
        let base = stage::Instant::from_millis(60_000);

        // Seg 1 fills the (capacity-1) log with no eviction needed; seg 2
        // needs to evict it, which the never-drained `stall` pin blocks.
        segmenter.publish_without_blocking(
            PendingPublish::Segment(fake_ready_entry(1)),
            stage::Instant::ZERO,
        );
        segmenter.publish_without_blocking(
            PendingPublish::Segment(fake_ready_entry(2)),
            stage::Instant::ZERO,
        );
        assert_eq!(
            segmenter.pending.len(),
            1,
            "seg 2 must be stuck, not dropped"
        );

        // A 3s-old stall — comfortably under PENDING_PUBLISH_MAX_WAIT (30s).
        segmenter.pending_since = Some(
            base.checked_sub(Duration::from_secs(3))
                .expect("injected past instant"),
        );
        segmenter.drain_pending(base);

        // `stall`'s cursor legitimately has real backlog to read (seg 1) —
        // the assertion is that it was never force-expired (`Terminated`),
        // not that `poll()` returns nothing at all.
        assert!(
            !matches!(stall.poll(), Some(SegmentCursorItem::Terminated)),
            "a 3s stall must not force-expire the pin — PENDING_PUBLISH_MAX_WAIT is 30s"
        );
        assert_eq!(
            segmenter.pending.len(),
            1,
            "the segment must still be queued, waiting for the pin to advance"
        );
    }

    #[test]
    pub(super) fn stuck_segment_past_the_deadline_is_expired() {
        let trunk = Trunk::new(
            TrunkConfig::for_test()
                .with_timed_capacity(nz(8))
                .with_sparse_capacity(nz(8))
                .with_segment_capacity(nz(1))
                .with_event_capacity(nz(8))
                .with_part_capacity(nz(8)),
        );
        let mut stall = trunk.pin_segments(ArchiveOverrun::StallIngest);
        let mut segmenter = bare_segmenter(&trunk);
        let base = stage::Instant::from_millis(60_000);

        segmenter.publish_without_blocking(
            PendingPublish::Segment(fake_ready_entry(1)),
            stage::Instant::ZERO,
        );
        segmenter.publish_without_blocking(
            PendingPublish::Segment(fake_ready_entry(2)),
            stage::Instant::ZERO,
        );

        segmenter.pending_since = Some(
            base.checked_sub(PENDING_PUBLISH_MAX_WAIT + Duration::from_secs(1))
                .expect("injected past instant"),
        );
        segmenter.drain_pending(base);

        assert!(
            matches!(stall.poll(), Some(SegmentCursorItem::Terminated)),
            "a stall past PENDING_PUBLISH_MAX_WAIT must force-expire the pin"
        );
        assert_eq!(
            segmenter.pending.len(),
            0,
            "the segment must have been retried and accepted once the pin was expired"
        );
    }

    #[test]
    pub(super) fn pending_since_resets_when_the_front_item_publishes_not_only_when_the_queue_empties()
     {
        let trunk = Trunk::new(
            TrunkConfig::for_test()
                .with_timed_capacity(nz(8))
                .with_sparse_capacity(nz(8))
                .with_segment_capacity(nz(1))
                .with_event_capacity(nz(8))
                .with_part_capacity(nz(8)),
        );
        let mut stall = trunk.pin_segments(ArchiveOverrun::StallIngest);
        let mut segmenter = bare_segmenter(&trunk);
        let base = stage::Instant::from_millis(60_000);

        // Seg 1 fills the (capacity-1) log immediately. Seg 2 needs to
        // evict it, which the pin (not yet having consumed seg 1) blocks.
        segmenter.publish_without_blocking(
            PendingPublish::Segment(fake_ready_entry(1)),
            stage::Instant::ZERO,
        );
        segmenter.publish_without_blocking(
            PendingPublish::Segment(fake_ready_entry(2)),
            stage::Instant::ZERO,
        );
        // Seg 3 queues up behind the still-stuck seg 2 — never even
        // attempted yet, since `drain_pending` stops at the stuck front.
        segmenter.publish_without_blocking(
            PendingPublish::Segment(fake_ready_entry(3)),
            stage::Instant::ZERO,
        );
        assert_eq!(
            pending_sequence_numbers(&segmenter),
            vec![2, 3],
            "seg 2 stuck, seg 3 queued behind it"
        );

        // Make seg 2's stall LOOK already past the deadline — simulating
        // that it has been stuck for a long time before finally resolving.
        segmenter.pending_since = Some(
            base.checked_sub(PENDING_PUBLISH_MAX_WAIT + Duration::from_secs(1))
                .expect("injected past instant"),
        );

        // The pin genuinely advances now: it consumes seg 1, so evicting it
        // for seg 2 is no longer blocked.
        assert!(
            matches!(stall.poll(), Some(SegmentCursorItem::Segment(_))),
            "the pin must read real backlog (seg 1) here, not Terminated"
        );
        segmenter.drain_pending(base);

        // The decisive check: seg 3's own stall (the pin still has not
        // consumed seg 2, so evicting it for seg 3 is freshly blocked) has
        // been underway for 0 real seconds and must not be force-expired on
        // the strength of seg 2's old, already-resolved stall timestamp.
        // Pre-fix, it IS force-expired here — which (as an observable side
        // effect) also lets seg 3 itself slip through immediately once the
        // pin gives up, leaving `pending` empty instead of `[3]`.
        assert!(
            !matches!(stall.poll(), Some(SegmentCursorItem::Terminated)),
            "seg 3's stall just started (0s old) — it must not be force-expired on \
             the strength of seg 2's old, already-resolved stall timestamp"
        );
        assert_eq!(
            pending_sequence_numbers(&segmenter),
            vec![3],
            "seg 2 must have been accepted once the pin advanced past it, and seg 3 \
             must still be waiting (genuinely stuck, not force-expired through)"
        );
    }

    #[test]
    pub(super) fn stream_order_keeps_a_later_segments_part_from_landing_ahead_of_a_stuck_segment() {
        let trunk = Trunk::new(
            TrunkConfig::for_test()
                .with_timed_capacity(nz(8))
                .with_sparse_capacity(nz(8))
                .with_segment_capacity(nz(1))
                .with_event_capacity(nz(64))
                .with_part_capacity(nz(64)),
        );
        let _stall = trunk.pin_segments(ArchiveOverrun::StallIngest);
        let mut segmenter = bare_segmenter(&trunk);

        // Segment 0 fills the (capacity-1) log; the pin (created before it,
        // and never drained) has not consumed it, so evicting it for
        // segment 1 is blocked.
        segmenter.publish_without_blocking(
            PendingPublish::Segment(fake_ready_entry(0)),
            stage::Instant::ZERO,
        );

        let parts = vec![
            PartInfo::new(
                vec![0u8; 4],
                Duration::from_millis(200),
                1,
                PartIndex::new(0),
            )
            .with_independent(true),
            PartInfo::new(
                vec![0u8; 4],
                Duration::from_millis(200),
                1,
                PartIndex::new(1),
            )
            .with_independent(false),
            // Segment 2's opening part — already produced (the segmenter
            // has started buffering the next segment) even though segment
            // 1 has not been queued yet in this same call.
            PartInfo::new(
                vec![0u8; 4],
                Duration::from_millis(200),
                2,
                PartIndex::new(0),
            )
            .with_independent(true),
        ];
        let segments = vec![ReadySegment {
            bytes: vec![1u8; 4].into(),
            segment_seq: SegmentSeq::new(1),
            duration: Duration::from_secs(1),
            discontinuous: false,
        }];

        segmenter.publish_in_stream_order(parts, segments);

        // Segment 1's own two parts must have gone through — they were
        // never behind anything stuck.
        assert!(
            trunk
                .part_bytes(SegmentSeq::new(1), PartIndex::new(0))
                .is_some()
                && trunk
                    .part_bytes(SegmentSeq::new(1), PartIndex::new(1))
                    .is_some(),
            "segment 1's own parts must reach the Trunk — nothing was ever stuck ahead of them"
        );
        // Segment 1 itself must be stuck (queued, not yet in the Trunk) —
        // the last CLOSED segment is still segment 0, the one that filled
        // capacity.
        assert_eq!(
            trunk.last_closed_segment(),
            Some(SegmentSeq::new(0)),
            "segment 1 must still be stuck behind the un-consumed StallIngest pin"
        );
        // THE INVARIANT: segment 2's opening part must NOT have bypassed
        // the still-stuck segment 1 — it must be queued behind it, in
        // stream order, not delivered early.
        assert!(
            trunk
                .part_bytes(SegmentSeq::new(2), PartIndex::new(0))
                .is_none(),
            "segment 2's opening part must not land in the Trunk ahead of the \
             still-stuck segment 1's own close"
        );
    }

    /// One segment per second: 30 fps frames with a sync sample every 30.
    pub(super) fn gapless_pts(i: u32) -> i64 {
        i64::from(i) * i64::from(FRAME_DUR)
    }

    pub(super) fn on_90k(pts: i64) -> u64 {
        u64::try_from(pts).expect("test clocks stay positive")
    }

    pub(super) struct JumpRig {
        trunk: Arc<Trunk>,
        writer: crate::trunk::TrunkWriter,
        segmenter: ProgramSegmenter,
    }

    impl JumpRig {
        fn new() -> Self {
            let trunk = Trunk::new(
                TrunkConfig::for_test()
                    .with_timed_capacity(nz(256))
                    .with_sparse_capacity(nz(64))
                    .with_segment_capacity(nz(16))
                    .with_event_capacity(nz(8))
                    .with_part_capacity(nz(8)),
            );
            let writer = trunk.writer().expect("writer");
            writer.set_tracks(vec![track_spec(TrackId::new(1))]);
            let segmenter = segmenter_for(&trunk, fmp4_config());
            Self {
                trunk,
                writer,
                segmenter,
            }
        }

        /// Push `count` frames from frame index `first`, with a sync sample
        /// every [`GOP`] frames, through the production `pump` path.
        fn push_frames(&mut self, first: u32, count: u32, pts_at: impl Fn(u32) -> i64) {
            for i in first..first + count {
                let pts = pts_at(i);
                let mut sample = sample_at(i, i.is_multiple_of(GOP));
                if let Some(t) = sample.timing.as_mut() {
                    t.shift(pts - t.dts().unwrap_or(pts));
                } else {
                    sample.timing = Some(transmux::ir::SampleTiming::timed(pts, pts));
                }
                self.writer
                    .publish(TrackId::new(1), RetentionClass::Timed, sample);
                let mut events = Vec::new();
                self.segmenter.pump(
                    ProgramId::new(0),
                    &self.trunk,
                    &mut events,
                    &NO_SIBLINGS,
                    stage::Instant::ZERO,
                );
            }
        }

        /// The reported start of segments `1..=last` on the source clock.
        fn source_starts(&mut self, last: u32) -> Vec<Option<u64>> {
            self.segmenter.flush(broadcast_core::stage::Instant::ZERO);
            (1..=last)
                .map(|seq| {
                    self.trunk
                        .segment_start_time(SegmentSeq::new(seq))
                        .map(|t| t.ticks_90khz())
                })
                .collect()
        }
    }

    /// (a) A video track whose PTS steps back 2 s mid-stream re-anchors: the
    /// first segment after the step starts at the stepped-back source clock,
    /// not at the pre-step clock continued forward.
    #[test]
    pub(super) fn a_backward_pts_step_reanchors_the_segments_source_clock() {
        let mut rig = JumpRig::new();
        rig.push_frames(0, 60, gapless_pts);
        let back = 2 * i64::from(transmux::VIDEO_CLOCK_RATE);
        rig.push_frames(60, 60, |i| gapless_pts(i) - back);

        assert_eq!(
            rig.source_starts(3),
            vec![Some(0), Some(90_000), Some(on_90k(gapless_pts(60) - back))],
            "the segment after a 2 s backward PTS step must restart from the stepped-back \
             source clock (frame 60 PTS minus 2 s), not continue the pre-step line at 180000"
        );
    }

    /// (b) A forward PTS step re-anchors to the jumped-to clock.
    #[test]
    pub(super) fn a_forward_pts_step_reanchors_the_segments_source_clock() {
        let mut rig = JumpRig::new();
        rig.push_frames(0, 60, gapless_pts);
        let forward = 8 * i64::from(transmux::VIDEO_CLOCK_RATE);
        rig.push_frames(60, 60, |i| gapless_pts(i) + forward);

        assert_eq!(
            rig.source_starts(3),
            vec![
                Some(0),
                Some(90_000),
                Some(on_90k(gapless_pts(60) + forward))
            ],
            "the segment after an 8 s forward PTS step must restart from the jumped-to source \
             clock (frame 60 PTS plus 8 s)"
        );
    }

    /// (c) B-frame reordering is not a jump: the starts follow the first
    /// picture of each segment and stay 90 000 apart.
    #[test]
    pub(super) fn b_frame_reordering_does_not_reanchor() {
        let mut rig = JumpRig::new();
        let reordered = |i: u32| -> i64 {
            let display_offset = match i % 3 {
                0 => 1,
                1 => -2,
                _ => -1,
            };
            gapless_pts(i) + i64::from(display_offset * 1_000)
        };
        rig.push_frames(0, 60, reordered);
        rig.push_frames(60, 60, reordered);

        assert_eq!(
            rig.source_starts(3),
            vec![Some(1_000), Some(91_000), Some(181_000)],
            "B-frame reordering must not re-anchor: the starts follow the first picture of each \
             segment (frame 0, 30, 60 at +1 ms per the reorder) and stay 90000 apart"
        );
    }

    #[test]
    fn segmenter_config_builders_store_their_arguments() {
        use transmux::audio_profile::{AudioProfile, AudioProfileOverride, AudioTrackSelector};
        let config = SegmenterConfig::new(test_limits(), test_targets())
            .with_container(Container::MpegTs)
            .with_ts_cut_policy(transmux::SegmentCutPolicy::IdrOnly)
            .with_ts_idr_fallback(TsHlsIdrFallback::After(IdrWaitBound {
                targets: 5,
                floor: Duration::ZERO,
            }))
            .with_target_duration(Duration::from_secs(4))
            .with_part_target(Duration::from_millis(600))
            .with_window_segments_cap(nz(3))
            .with_route_name("route-r7")
            .with_audio_rendition_sources(vec![AudioTrackSelector::Index(1)])
            .with_audio_profiles(vec![AudioProfileOverride {
                track: AudioTrackSelector::TrackId(2),
                audio_profile: AudioProfile::HeAac,
            }])
            .with_subtitles(false)
            .with_trunk_config(TrunkConfig::for_test().with_segment_capacity(nz(3)));

        assert_eq!(config.container, Container::MpegTs);
        assert_eq!(config.ts_cut_policy, transmux::SegmentCutPolicy::IdrOnly);
        assert_eq!(
            config.ts_idr_fallback,
            TsHlsIdrFallback::After(IdrWaitBound {
                targets: 5,
                floor: Duration::ZERO,
            })
        );
        assert_eq!(config.target_duration, Duration::from_secs(4));
        assert_eq!(config.part_target, Duration::from_millis(600));
        assert_eq!(config.window_segments_cap.get(), 3);
        assert_eq!(config.route_name, "route-r7");
        assert_eq!(
            config.audio_rendition_sources,
            vec![AudioTrackSelector::Index(1)]
        );
        assert_eq!(config.audio_profiles.len(), 1);
        assert_eq!(config.audio_profiles[0].audio_profile, AudioProfile::HeAac);
        assert_eq!(
            config.audio_profiles[0].track,
            AudioTrackSelector::TrackId(2)
        );
        assert!(!config.subtitles_enabled);
        assert_eq!(config.trunk_config.segment_capacity.get(), 3);

        let defaults = SegmenterConfig::new(test_limits(), test_targets());
        assert_ne!(config.container, defaults.container);
        assert_ne!(config.ts_cut_policy, defaults.ts_cut_policy);
        assert_ne!(config.ts_idr_fallback, defaults.ts_idr_fallback);
        assert_ne!(config.target_duration, defaults.target_duration);
        assert_ne!(config.part_target, defaults.part_target);
        assert_ne!(config.window_segments_cap, defaults.window_segments_cap);
        assert_ne!(config.route_name, defaults.route_name);
        assert_ne!(
            config.trunk_config.segment_capacity,
            defaults.trunk_config.segment_capacity
        );
    }

    #[test]
    fn resolve_audio_sources_returns_both_declared_renditions() {
        let tracks = vec![
            track_spec(TrackId::new(1)),
            aac_track_spec(TrackId::new(2)),
            aac_track_spec(TrackId::new(3)),
        ];
        let config = SegmenterConfig::new(test_limits(), test_targets())
            .with_audio_rendition_sources(vec![
                transmux::audio_profile::AudioTrackSelector::Index(0),
                transmux::audio_profile::AudioTrackSelector::Index(1),
            ]);
        let mapped = config.resolve_audio_sources(&tracks);
        assert_eq!(mapped.len(), 2, "both audio renditions must map");
        assert_eq!(mapped[0].0, 0);
        assert_eq!(mapped[0].1.track_id, TrackId::new(2));
        assert_eq!(mapped[1].0, 1);
        assert_eq!(mapped[1].1.track_id, TrackId::new(3));
    }

    #[test]
    fn unit_siblings_build_no_followers_and_the_segmenter_runs_with_them() {
        let (trunk, writer) = video_trunk();
        let mapped = vec![(0, aac_track_spec(TrackId::new(2)))];
        assert!(
            <() as SiblingTrunks>::build_audio_followers(
                &(),
                &trunk,
                &mapped,
                Duration::from_secs(1),
                Duration::from_millis(250),
                stage::Instant::ZERO,
            )
            .is_empty()
        );
        assert!(
            <() as SiblingTrunks>::build_subtitle_followers(
                &(),
                &trunk,
                &[track_spec(TrackId::new(1))],
                stage::Instant::ZERO,
            )
            .is_empty()
        );

        let (segmenter, events) =
            ProgramSegmenter::try_new(&trunk, fmp4_config(), stage::Instant::ZERO);
        assert!(events.is_empty());
        let mut segmenter = segmenter.expect("a segmenter builds with the unit siblings");
        assert!(segmenter.followers.is_empty());
        assert!(segmenter.subtitle_followers.is_empty());
        for i in 0..45u32 {
            writer.publish(
                TrackId::new(1),
                RetentionClass::Timed,
                sample_at(i, i.is_multiple_of(15)),
            );
        }
        let (_, segments) = segmenter.pump(
            ProgramId::new(0),
            &trunk,
            &mut Vec::new(),
            &NO_SIBLINGS,
            stage::Instant::ZERO,
        );
        assert!(
            segments >= 1,
            "the segmenter must still cut with no siblings"
        );
    }

    /// The timeline-jump detector's origin is the caller's instant, not a
    /// clock read inside the segmenter.
    #[test]
    fn segmenter_uses_the_injected_clock_for_its_timeline_origin() {
        let (trunk, _writer) = video_trunk();
        let fixed = stage::Instant::ZERO;
        let (segmenter, _) = ProgramSegmenter::try_new(&trunk, fmp4_config(), fixed);
        let segmenter = segmenter.expect("a segmenter");
        assert_eq!(segmenter.ingest_origin, fixed);
    }

    /// The same PTS step is a jump only when the injected clock has not
    /// advanced to explain it.
    #[test]
    fn jump_decision_follows_the_injected_clock() {
        for (now, expect_jump) in [
            (stage::Instant::ZERO, true),
            (stage::Instant::from_millis(8_000), false),
        ] {
            let (trunk, _writer) = video_trunk();
            let (segmenter, _) =
                ProgramSegmenter::try_new(&trunk, fmp4_config(), stage::Instant::ZERO);
            let mut segmenter = segmenter.expect("a segmenter");
            let track = TrackId::new(1);
            segmenter.ingest_sample(track, sample_at(0, true));
            let mut stepped = sample_at(1, true);
            if let Some(timing) = stepped.timing.as_mut() {
                timing.shift(8 * i64::from(transmux::VIDEO_CLOCK_RATE));
            }
            segmenter.now = now;
            segmenter.ingest_sample(track, stepped);
            assert_eq!(
                segmenter.pending_anchor.is_some(),
                expect_jump,
                "the caller's now at {now:?} must decide the jump"
            );
        }
    }

    #[test]
    fn ts_hls_idr_fallback_labels_and_policy() {
        let bound = |targets, floor_secs| IdrWaitBound {
            targets,
            floor: Duration::from_secs(floor_secs),
        };
        assert!(TsHlsIdrFallback::After(bound(3, 6)).falls_back());
        assert!(!TsHlsIdrFallback::Never(bound(3, 6)).falls_back());

        assert_eq!(TsHlsIdrFallback::After(bound(3, 6)).name(), "after");
        assert_eq!(TsHlsIdrFallback::Never(bound(3, 6)).name(), "never");

        assert_eq!(
            TsHlsIdrFallback::After(bound(3, 6)).bound(Duration::from_secs(1)),
            Duration::from_secs(6),
            "the floor wins under three short targets"
        );
        assert_eq!(
            TsHlsIdrFallback::After(bound(3, 6)).bound(Duration::from_secs(3)),
            Duration::from_secs(9),
            "the targets win once past the floor"
        );
        assert_eq!(
            TsHlsIdrFallback::After(bound(2, 0)).bound(Duration::from_secs(3)),
            Duration::from_secs(6),
            "a zero floor leaves exactly n target durations"
        );
        assert_eq!(
            TsHlsIdrFallback::Never(bound(3, 6)).bound(Duration::from_secs(2)),
            Duration::from_secs(6)
        );
        assert_eq!(
            TsHlsIdrFallback::Never(bound(3, 6)).bound(Duration::from_secs(4)),
            Duration::from_secs(12)
        );

        assert_eq!(TsHlsIdrStatus::FellBack.name(), "fell_back");
        assert_eq!(TsHlsIdrStatus::Awaiting.name(), "awaiting");
    }

    #[test]
    fn ts_hls_rejection_labels_name_the_forbidden_codec() {
        assert_eq!(TsHlsRejection::Hevc.name(), "HEVC");
        assert_eq!(TsHlsRejection::Av1.name(), "AV1");
        assert_eq!(
            TsHlsRejection::Hevc.reason(),
            "HEVC needs an fMP4 route (LL-HLS or CMAF HLS): HEVC is not allowed in MPEG-TS HLS segments (Apple HLS Authoring Spec 1.5, private/specs-verified/hls/apple/hls-authoring-spec.md)"
        );
        assert_eq!(
            TsHlsRejection::Av1.reason(),
            "AV1 is not allowed in MPEG-TS HLS segments"
        );
        assert_eq!(
            TsHlsRejection::Hevc.message(),
            "ts_hls output cannot carry HEVC: HEVC needs an fMP4 route (LL-HLS or CMAF HLS): HEVC is not allowed in MPEG-TS HLS segments (Apple HLS Authoring Spec 1.5, private/specs-verified/hls/apple/hls-authoring-spec.md)"
        );
        assert_eq!(
            TsHlsRejection::Av1.message(),
            "ts_hls output cannot carry AV1: AV1 is not allowed in MPEG-TS HLS segments"
        );
    }

    fn any_segmenter(container: Container) -> AnySegmenter {
        let tracks = vec![track_spec(TrackId::new(1))];
        match container {
            Container::Fmp4 => AnySegmenter::Fmp4(
                LlHlsSegmenter::with_part_target(
                    tracks,
                    transmux::VIDEO_CLOCK_TIMESCALE,
                    Duration::from_secs(1),
                    Duration::from_millis(250),
                    test_harness::pending_limits(),
                )
                .expect("fmp4 segmenter"),
            ),
            Container::MpegTs => AnySegmenter::Ts(
                StreamingTsHlsSegmenter::new(
                    tracks,
                    core::time::Duration::from_secs(1),
                    8,
                    test_harness::pending_limits(),
                    test_harness::limits::ts_hls_timings(),
                )
                .expect("ts segmenter"),
            ),
            _ => panic!("test builds only the two delegated containers"),
        }
    }

    fn tfdt_of(segment: &[u8]) -> u64 {
        let moof = isobmff::box_types::find_box(segment, &isobmff::segments::MOOF)
            .expect("an fMP4 segment carries a moof box");
        let body = isobmff::box_types::box_body(moof, 0, "moof").expect("moof has a header");
        let moof = isobmff::movie_fragment::MovieFragmentBox::parse_body_budgeted(body, &mut {
            test_harness::isobmff_limits().max_zero_width_trun_samples
        })
        .expect("an fMP4 segment carries a parsable moof");
        moof.traf[0]
            .tfdt
            .as_ref()
            .expect("an fMP4 segment carries a tfdt box")
            .base_media_decode_time()
    }

    #[test]
    fn any_segmenter_delegates_init_and_part_target_per_container() {
        let fmp4 = any_segmenter(Container::Fmp4);
        let mut damage = Vec::new();
        let init = fmp4
            .init_segment(&mut damage)
            .expect("fMP4 has an init segment");
        assert!(damage.is_empty());
        assert!(!init.is_empty());
        assert_eq!(
            &init[4..8],
            isobmff::segments::FTYP.as_slice(),
            "the init segment starts with ftyp"
        );
        assert_eq!(
            fmp4.part_target(),
            Some(Duration::from_millis(250)),
            "fMP4 advertises the configured part target"
        );

        let ts = any_segmenter(Container::MpegTs);
        assert!(
            ts.init_segment(&mut Vec::new()).is_none(),
            "classic TS segments are self-initialising"
        );
        assert_eq!(ts.part_target(), None, "classic TS has no parts");
    }

    #[test]
    fn any_segmenter_delegates_push_cuts_parts_segments_and_finish() {
        for container in [Container::Fmp4, Container::MpegTs] {
            let mut seg = any_segmenter(container);
            seg.record_part_cuts();
            for i in 0..60u32 {
                seg.push(TrackId::new(1), sample_at(i, i.is_multiple_of(30)))
                    .expect("push");
            }
            let parts = seg.take_ready_parts();
            let cuts = seg.take_ready_part_cuts();
            let mut segments = seg.take_ready_segments();
            seg.finish().expect("finish");
            segments.extend(seg.take_ready_segments());

            match container {
                Container::Fmp4 => {
                    assert!(!parts.is_empty(), "fMP4 produces parts");
                    assert!(!cuts.is_empty(), "record_part_cuts is honoured");
                }
                Container::MpegTs => {
                    assert!(parts.is_empty(), "classic TS produces no parts");
                    assert!(cuts.is_empty(), "classic TS produces no cuts");
                }
                _ => panic!("test builds only the two delegated containers"),
            }
            assert!(
                segments.len() >= 2,
                "{container:?}: the sync at frame 30 closes one segment and finish \
                 flushes the trailing one, got {}",
                segments.len()
            );
            assert_eq!(
                segments[0].segment_seq.value(),
                1,
                "the first segment is numbered from 1"
            );
        }
    }

    #[test]
    fn any_segmenter_add_track_is_in_place_only_for_classic_ts() {
        let mut ts = any_segmenter(Container::MpegTs);
        assert!(
            ts.add_track(&track_spec(TrackId::new(2)), &mut Vec::new()),
            "classic TS admits a track in place"
        );
        let mut fmp4 = any_segmenter(Container::Fmp4);
        assert!(
            !fmp4.add_track(&track_spec(TrackId::new(2)), &mut Vec::new()),
            "fMP4 has no add_track and reports a rebuild is required"
        );
    }

    #[test]
    fn any_segmenter_set_start_time_offsets_the_first_segment() {
        let mut fmp4 = any_segmenter(Container::Fmp4);
        fmp4.set_start_time(Duration::from_secs(10));
        for i in 0..45u32 {
            fmp4.push(TrackId::new(1), sample_at(i, i.is_multiple_of(15)))
                .expect("push");
        }
        let segments = fmp4.take_ready_segments();
        assert_eq!(
            tfdt_of(&segments[0].bytes),
            900_000,
            "10 s at 90 kHz is the first segment's tfdt"
        );

        let mut ts = any_segmenter(Container::MpegTs);
        ts.set_start_time(Duration::from_secs(10));
        for i in 0..45u32 {
            ts.push(TrackId::new(1), sample_at(i, i.is_multiple_of(15)))
                .expect("push");
        }
        let segments = ts.take_ready_segments();
        let media = test_harness::collect::media_from_ts(&segments[0].bytes)
            .expect("demux the muxed segment");
        let first_pts = media
            .tracks
            .iter()
            .filter_map(|track| track.samples.first())
            .find_map(|sample| sample.timing.and_then(|t| t.pts()))
            .expect("the first sample carries a PTS");
        assert_eq!(
            first_pts, 909_000,
            "classic TS restarts at 10 s (900000) plus the muxer's 9000-tick PCR lead"
        );
    }

    fn hevc_config() -> CodecConfig {
        CodecConfig::Hevc {
            config: isobmff::HEVCConfigurationBox::new(isobmff::HEVCDecoderConfigurationRecord {
                reserved: isobmff::HvcCReserved::default(),
                configuration_version: 1,
                general_profile_space: 0,
                general_tier_flag: false,
                general_profile_idc: 1,
                general_profile_compatibility_flags: 0,
                general_constraint_indicator_flags: 0,
                general_level_idc: 90,
                min_spatial_segmentation_idc: 0,
                parallelism_type: 0,
                chroma_format_idc: 1,
                bit_depth_luma_minus8: 0,
                bit_depth_chroma_minus8: 0,
                avg_frame_rate: 0,
                constant_frame_rate: 0,
                num_temporal_layers: 1,
                temporal_id_nested: true,
                length_size_minus_one: 3,
                arrays: Vec::new(),
            }),
            width: 0,
            height: 0,
        }
    }

    fn vvc_config() -> CodecConfig {
        CodecConfig::Vvc {
            config: isobmff::VvcConfigurationBox::new(isobmff::VvcDecoderConfigurationRecord {
                length_size_minus_one: 3,
                ptl_present: false,
                ols_idx: 0,
                num_sublayers: 1,
                constant_frame_rate: 0,
                chroma_format_idc: 1,
                bit_depth_minus8: 0,
                ptl: None,
                max_picture_width: 0,
                max_picture_height: 0,
                avg_frame_rate: 0,
                arrays: Vec::new(),
            }),
            width: 0,
            height: 0,
        }
    }

    fn av1_config() -> CodecConfig {
        CodecConfig::Av1 {
            config: isobmff::Av1ConfigurationBox {
                version: 1,
                seq_profile: 0,
                seq_level_idx_0: 0,
                seq_tier_0: false,
                high_bitdepth: false,
                twelve_bit: false,
                monochrome: false,
                chroma_subsampling_x: true,
                chroma_subsampling_y: true,
                chroma_sample_position: 0,
                initial_presentation_delay_minus_one: None,
                reserved: Default::default(),
                config_obus: Vec::new(),
            },
            width: 0,
            height: 0,
        }
    }

    fn gate_sample(codec: broadcast_bitstream::NalCodec, idr: bool, is_sync: bool) -> Sample {
        use broadcast_bitstream::NalCodec;
        let nal: [u8; 4] = match (codec, idr) {
            (NalCodec::Avc, true) => [0x65, 0x01, 0x00, 0x00],
            (NalCodec::Avc, false) => [0x41, 0x01, 0x00, 0x00],
            (NalCodec::Hevc, true) => [19 << 1, 0x01, 0x00, 0x00],
            (NalCodec::Hevc, false) => [1 << 1, 0x01, 0x00, 0x00],
            (NalCodec::Vvc, true) => [0x00, 7 << 3, 0x01, 0x00],
            (NalCodec::Vvc, false) => [0x00, 1 << 3, 0x01, 0x00],
            _ => panic!("the test builds only the codecs the gate understands"),
        };
        let mut data = (nal.len() as u32).to_be_bytes().to_vec();
        data.extend_from_slice(&nal);
        Sample::new(data, Some(0), Some(0), Some(FRAME_DUR), is_sync).expect("valid timing")
    }

    fn gate_config(container: Container, policy: transmux::SegmentCutPolicy) -> SegmenterConfig {
        SegmenterConfig::new(test_limits(), test_targets())
            .with_container(container)
            .with_ts_cut_policy(policy)
    }

    #[test]
    fn gate_opens_on_requires_an_idr_for_ts_idr_only_per_codec() {
        use broadcast_bitstream::NalCodec;
        let config = gate_config(Container::MpegTs, transmux::SegmentCutPolicy::IdrOnly);
        let cases = [
            ("avc", NalCodec::Avc, track_spec(TrackId::new(1)).config),
            ("hevc", NalCodec::Hevc, hevc_config()),
            ("vvc", NalCodec::Vvc, vvc_config()),
        ];
        for (name, codec, codec_config) in cases {
            assert!(
                gate_opens_on(
                    &config,
                    Some(&codec_config),
                    &gate_sample(codec, true, false),
                    false
                ),
                "{name}: an IDR slice opens the gate even without the sync flag"
            );
            assert!(
                !gate_opens_on(
                    &config,
                    Some(&codec_config),
                    &gate_sample(codec, false, true),
                    false
                ),
                "{name}: a non-IDR sync sample must not open an idr_only gate"
            );
            assert!(
                !gate_opens_on(
                    &config,
                    Some(&codec_config),
                    &gate_sample(codec, true, false),
                    true
                ),
                "{name}: with fallback active the sync flag alone decides (false)"
            );
            assert!(
                gate_opens_on(
                    &config,
                    Some(&codec_config),
                    &gate_sample(codec, false, true),
                    true
                ),
                "{name}: with fallback active a non-IDR sync sample opens the gate"
            );
        }

        let avc = track_spec(TrackId::new(1)).config;
        let fmp4 = gate_config(Container::Fmp4, transmux::SegmentCutPolicy::IdrOnly);
        assert!(
            gate_opens_on(
                &fmp4,
                Some(&avc),
                &gate_sample(NalCodec::Avc, false, true),
                false
            ),
            "outside classic TS the sync flag decides"
        );
        assert!(
            !gate_opens_on(
                &fmp4,
                Some(&avc),
                &gate_sample(NalCodec::Avc, true, false),
                false
            ),
            "outside classic TS an IDR without the sync flag is not a gate opener"
        );

        let any_rap = gate_config(Container::MpegTs, transmux::SegmentCutPolicy::AnyRap);
        assert!(
            !gate_opens_on(
                &any_rap,
                Some(&avc),
                &gate_sample(NalCodec::Avc, true, false),
                false
            ),
            "an AnyRap TS route uses the sync flag, not IDR detection"
        );
        assert!(
            gate_opens_on(
                &any_rap,
                Some(&avc),
                &gate_sample(NalCodec::Avc, false, true),
                false
            ),
            "an AnyRap TS route opens on any sync sample"
        );
    }

    #[test]
    fn ts_hls_tracks_acceptable_rejects_the_forbidden_codecs() {
        let config = SegmenterConfig::new(test_limits(), test_targets());
        let avc = track_spec(TrackId::new(1)).config;
        let mut events = Vec::new();
        assert!(
            ts_hls_tracks_acceptable(&config, &mut events, [&avc]),
            "AVC is allowed in classic TS"
        );
        assert!(events.is_empty());

        let mut events = Vec::new();
        assert!(
            !ts_hls_tracks_acceptable(&config, &mut events, [&hevc_config()]),
            "HEVC is not allowed in classic TS"
        );
        assert!(matches!(
            events.as_slice(),
            [SegmenterEvent::OutputFailed(TsHlsRejection::Hevc)]
        ));

        let mut events = Vec::new();
        assert!(
            !ts_hls_tracks_acceptable(&config, &mut events, [&av1_config()]),
            "AV1 is not allowed in classic TS"
        );
        assert!(matches!(
            events.as_slice(),
            [SegmenterEvent::OutputFailed(TsHlsRejection::Av1)]
        ));

        let mut events = Vec::new();
        assert!(
            ts_hls_tracks_acceptable(&config, &mut events, [&vvc_config()]),
            "the codec gate has no VVC rejection (it only names HEVC and AV1)"
        );
        assert!(events.is_empty());
    }

    #[test]
    fn round_secs_u32_rounds_half_away_from_zero_and_floors_at_one() {
        assert_eq!(round_secs_u32(Duration::from_millis(1499)), 1);
        assert_eq!(round_secs_u32(Duration::from_millis(1500)), 2);
        assert_eq!(round_secs_u32(Duration::ZERO), 1);
        assert_eq!(round_secs_u32(Duration::from_millis(6_000)), 6);
        assert_eq!(round_secs_u32(Duration::from_millis(499)), 1);
        assert_eq!(round_secs_u32(Duration::from_millis(2_499)), 2);
    }

    #[test]
    fn ts_segmenter_window_is_the_configured_segment_cap() {
        for cap in [3usize, 7] {
            let config = SegmenterConfig::new(test_limits(), test_targets())
                .with_window_segments_cap(nz(cap));
            assert_eq!(ts_segmenter_window(&config), cap);
        }
    }

    struct TestSiblings {
        audio: Option<Arc<Trunk>>,
        subtitle: Option<Arc<Trunk>>,
    }

    impl SiblingTrunks for TestSiblings {
        fn build_audio_followers(
            &self,
            _trunk: &Trunk,
            mapped: &[(usize, transmux::pipeline::TrackSpec)],
            target_duration: Duration,
            part_target: Duration,
            now: stage::Instant,
        ) -> Vec<AudioFollower> {
            let Some(sibling) = &self.audio else {
                return Vec::new();
            };
            let Some((_, spec)) = mapped.first() else {
                return Vec::new();
            };
            AudioFollower::try_new(
                spec,
                sibling,
                target_duration,
                part_target,
                crate::segmenter::audio::AudioFollowerLimits {
                    max_queued_cuts: 16,
                    max_held_samples: 8192,
                    publish: crate::publish_queue::test_publish_limits(),
                    pending: test_harness::pending_limits(),
                },
                now,
            )
            .into_iter()
            .collect()
        }

        fn build_subtitle_followers(
            &self,
            _trunk: &Trunk,
            tracks: &[transmux::pipeline::TrackSpec],
            now: stage::Instant,
        ) -> Vec<SubtitleFollower> {
            let Some(sibling) = &self.subtitle else {
                return Vec::new();
            };
            let Some(spec) = tracks
                .iter()
                .find(|t| matches!(t.config, CodecConfig::Data { .. }))
            else {
                return Vec::new();
            };
            let page = crate::segmenter::subtitle::TeletextPage {
                source_track: spec.track_id,
                language: "en".to_string(),
                hearing_impaired: false,
                magazine: 8,
                page: 0x89,
            };
            SubtitleFollower::try_new(
                &page,
                spec.timescale,
                sibling,
                crate::publish_queue::test_publish_limits(),
                now,
            )
            .into_iter()
            .collect()
        }
    }

    fn audio_sample(i: u32) -> Sample {
        let at = i64::from(i) * 1024;
        Sample::new(vec![0xAA; 8], Some(at), Some(at), Some(1024), false)
            .expect("valid audio timing")
    }

    fn teletext_data_track(track_id: TrackId) -> TrackSpec {
        let mut spec = data_track_spec(track_id);
        spec.es_info_descriptors = vec![
            dvb_si::descriptors::teletext::TAG,
            5,
            b'e',
            b'n',
            b'g',
            (0x02 << 3) | 8,
            0x88,
        ];
        spec
    }

    fn counted_trunk() -> (Arc<Trunk>, crate::trunk::TrunkWriter) {
        let trunk = Trunk::new(
            TrunkConfig::for_test()
                .with_timed_capacity(nz(4096))
                .with_sparse_capacity(nz(16))
                .with_segment_capacity(nz(32))
                .with_event_capacity(nz(8))
                .with_part_capacity(nz(64)),
        );
        let writer = trunk.writer().expect("writer");
        (trunk, writer)
    }

    #[test]
    fn continue_after_reconnect_moves_the_published_timeline() {
        let (trunk, writer) = counted_trunk();
        writer.set_tracks(vec![track_spec(TrackId::new(1))]);
        let mut segmenter = segmenter_for(&trunk, fmp4_config());
        let mut cursor = trunk.subscribe_segments();

        for i in 0..60u32 {
            writer.publish(
                TrackId::new(1),
                RetentionClass::Timed,
                sample_at(i, i.is_multiple_of(15)),
            );
            segmenter.pump(
                ProgramId::new(0),
                &trunk,
                &mut Vec::new(),
                &NO_SIBLINGS,
                stage::Instant::ZERO,
            );
        }
        segmenter.continue_after_reconnect(Duration::from_secs(5));
        for i in 60..150u32 {
            writer.publish(
                TrackId::new(1),
                RetentionClass::Timed,
                sample_at(i, i.is_multiple_of(15)),
            );
            segmenter.pump(
                ProgramId::new(0),
                &trunk,
                &mut Vec::new(),
                &NO_SIBLINGS,
                stage::Instant::ZERO,
            );
        }
        segmenter.flush(broadcast_core::stage::Instant::ZERO);

        let mut starts = Vec::new();
        while let Some(item) = cursor.poll() {
            if let crate::trunk::SegmentCursorItem::Segment(entry) = item {
                starts.push((entry.timeline_position.as_nanos(), entry.discontinuous));
            }
        }
        let first_after = starts
            .iter()
            .position(|(_, discontinuous)| *discontinuous)
            .expect("the reconnected segment is marked discontinuous");
        assert_eq!(
            starts[first_after].0, 5_000_000_000,
            "the first segment after the reconnect starts at the resumed 5 s"
        );
        assert!(
            starts[first_after..]
                .iter()
                .all(|(start, _)| *start >= 5_000_000_000),
            "no segment after the reconnect may fall back before 5 s: {:?}",
            &starts[first_after..]
        );
    }

    #[test]
    fn try_new_gates_on_tracks_and_container_codec_rules() {
        let (valid, _writer) = video_trunk();
        let (segmenter, events) =
            ProgramSegmenter::try_new(&valid, ts_config(), stage::Instant::ZERO);
        assert!(segmenter.is_some(), "a muxable classic-TS track set builds");
        assert!(events.is_empty());

        let empty = Trunk::new(
            TrunkConfig::for_test()
                .with_timed_capacity(nz(8))
                .with_sparse_capacity(nz(8))
                .with_segment_capacity(nz(8))
                .with_event_capacity(nz(8))
                .with_part_capacity(nz(8)),
        );
        let (segmenter, events) =
            ProgramSegmenter::try_new(&empty, ts_config(), stage::Instant::ZERO);
        assert!(segmenter.is_none(), "no tracks means no segmenter");
        assert!(events.is_empty());

        let (hevc_trunk, hevc_writer) = counted_trunk();
        hevc_writer.set_tracks(vec![TrackSpec::new(
            TrackId::new(1),
            transmux::VIDEO_CLOCK_TIMESCALE,
            hevc_config(),
        )]);
        let (segmenter, events) =
            ProgramSegmenter::try_new(&hevc_trunk, ts_config(), stage::Instant::ZERO);
        assert!(segmenter.is_none(), "HEVC cannot be muxed into classic TS");
        assert!(matches!(
            events.as_slice(),
            [SegmenterEvent::OutputFailed(TsHlsRejection::Hevc)]
        ));
    }

    #[test]
    fn init_segment_is_the_fmp4_init_and_absent_for_classic_ts() {
        let (fmp4_trunk, _writer) = video_trunk();
        let fmp4 = segmenter_for(&fmp4_trunk, fmp4_config());
        let init = fmp4.init_segment().expect("fMP4 exposes its init segment");
        assert!(!init.is_empty());
        assert_eq!(&init[4..8], isobmff::segments::FTYP.as_slice());

        let (ts_trunk, _writer) = video_trunk();
        let ts = segmenter_for(&ts_trunk, ts_config());
        assert!(
            ts.init_segment().is_none(),
            "classic TS segments self-initialise"
        );
    }

    fn non_idr_sample_at(i: u32, is_sync: bool) -> Sample {
        let nal = [0x41u8, 0xAAu8.wrapping_add(i as u8), (i % 256) as u8];
        let mut data = (nal.len() as u32).to_be_bytes().to_vec();
        data.extend_from_slice(&nal);
        Sample::new(
            data,
            Some(i64::from(i) * i64::from(FRAME_DUR)),
            Some(i64::from(i) * i64::from(FRAME_DUR)),
            Some(FRAME_DUR),
            is_sync,
        )
        .expect("valid timing")
    }

    #[test]
    fn pump_totals_count_the_segments_it_actually_published() {
        let (trunk, writer) = counted_trunk();
        writer.set_tracks(vec![
            track_spec(TrackId::new(1)),
            aac_track_spec(TrackId::new(2)),
        ]);
        let mut segmenter = segmenter_for(&trunk, ts_config());
        writer.publish(TrackId::new(1), RetentionClass::Timed, sample_at(0, true));
        for i in 1..120u32 {
            writer.publish(
                TrackId::new(1),
                RetentionClass::Timed,
                sample_at(i, i.is_multiple_of(30)),
            );
            writer.publish(TrackId::new(2), RetentionClass::Timed, audio_sample(i));
        }
        let totals = segmenter.pump(
            ProgramId::new(0),
            &trunk,
            &mut Vec::new(),
            &NO_SIBLINGS,
            stage::Instant::ZERO,
        );
        assert_eq!(
            totals,
            (0, 3),
            "classic TS has no parts; the syncs at 30/60/90 cut three segments"
        );
        assert_eq!(segmenter.parts_produced(), 0);
        assert_eq!(segmenter.segments_produced(), 3);
    }

    #[test]
    fn pump_batch_splits_at_the_item_budget_and_accumulates_totals() {
        let (trunk, writer) = counted_trunk();
        writer.set_tracks(vec![track_spec(TrackId::new(1))]);
        let mut segmenter = segmenter_for(&trunk, fmp4_config());
        for i in 0..600u32 {
            writer.publish(
                TrackId::new(1),
                RetentionClass::Timed,
                sample_at(i, i.is_multiple_of(15)),
            );
        }
        let first = segmenter.pump_batch(
            ProgramId::new(0),
            &trunk,
            &mut Vec::new(),
            &NO_SIBLINGS,
            stage::Instant::ZERO,
        );
        assert!(segmenter.backlogged, "600 items exceed one 512-item batch");
        assert!(first.0 > 0, "the first batch produced fMP4 parts");
        assert!(first.1 > 1, "the first batch closed fMP4 segments");
        assert_eq!(
            (segmenter.parts_produced(), segmenter.segments_produced()),
            first
        );

        let second = segmenter.pump_batch(
            ProgramId::new(0),
            &trunk,
            &mut Vec::new(),
            &NO_SIBLINGS,
            stage::Instant::ZERO,
        );
        assert!(!segmenter.backlogged, "the remainder fits one batch");
        assert_eq!(
            (segmenter.parts_produced(), segmenter.segments_produced()),
            (first.0 + second.0, first.1 + second.1),
            "the cumulative counters add both batches"
        );
    }

    #[test]
    fn pump_totals_equal_the_counters_across_batches() {
        let (trunk, writer) = counted_trunk();
        writer.set_tracks(vec![track_spec(TrackId::new(1))]);
        let mut segmenter = segmenter_for(&trunk, fmp4_config());
        for i in 0..600u32 {
            writer.publish(
                TrackId::new(1),
                RetentionClass::Timed,
                sample_at(i, i.is_multiple_of(15)),
            );
        }
        let totals = segmenter.pump(
            ProgramId::new(0),
            &trunk,
            &mut Vec::new(),
            &NO_SIBLINGS,
            stage::Instant::ZERO,
        );
        assert!(totals.0 > 0 && totals.1 > 1);
        assert_eq!(
            totals,
            (segmenter.parts_produced(), segmenter.segments_produced()),
            "pump sums every batch, like pump_batch's counters"
        );
    }

    #[test]
    fn a_stale_or_equal_track_marker_does_not_rebuild_the_segmenter() {
        for generation in [1u64, 2] {
            let (trunk, writer) = counted_trunk();
            writer.set_tracks(vec![track_spec(TrackId::new(1))]);
            let mut segmenter = segmenter_for(&trunk, fmp4_config());
            segmenter.track_generation = generation;
            writer.publish(TrackId::new(1), RetentionClass::Timed, sample_at(0, true));
            let mut events = Vec::new();
            segmenter.pump(
                ProgramId::new(0),
                &trunk,
                &mut events,
                &NO_SIBLINGS,
                stage::Instant::ZERO,
            );
            assert!(
                !events.iter().any(|e| matches!(
                    e,
                    SegmenterEvent::TrackSpecs(_) | SegmenterEvent::BeginTrackSpecs { .. }
                )),
                "a generation {generation} marker is not newer than the segmenter's",
            );
            assert!(segmenter.start_gate_open, "no rebuild re-armed the gate");
        }
    }

    #[test]
    fn start_gate_does_not_drop_a_non_sync_sample_after_it_opened() {
        let (trunk, writer) = video_trunk();
        let mut segmenter = segmenter_for(&trunk, fmp4_config());
        writer.publish(TrackId::new(1), RetentionClass::Timed, sample_at(0, true));
        writer.publish(TrackId::new(1), RetentionClass::Timed, sample_at(1, false));
        segmenter.pump(
            ProgramId::new(0),
            &trunk,
            &mut Vec::new(),
            &NO_SIBLINGS,
            stage::Instant::ZERO,
        );
        assert!(segmenter.start_gate_open);
        assert_eq!(
            segmenter.start_gate_dropped, 0,
            "once open, the gate must not gate later samples"
        );
        assert!(
            segmenter.start_gate_opened_logged,
            "the gate-open transition is recorded exactly once"
        );
    }

    #[test]
    fn start_gate_does_not_open_on_a_sync_audio_sample() {
        let (trunk, writer) = counted_trunk();
        writer.set_tracks(vec![
            track_spec(TrackId::new(1)),
            aac_track_spec(TrackId::new(2)),
        ]);
        let mut segmenter = segmenter_for(&trunk, fmp4_config());
        writer.publish(TrackId::new(2), RetentionClass::Timed, sample_at(0, true));
        writer.publish(TrackId::new(1), RetentionClass::Timed, sample_at(0, true));
        segmenter.pump(
            ProgramId::new(0),
            &trunk,
            &mut Vec::new(),
            &NO_SIBLINGS,
            stage::Instant::ZERO,
        );
        assert!(segmenter.start_gate_open);
        assert_eq!(
            segmenter.start_gate_dropped, 1,
            "the leading audio sample is gated away; only video opens the gate"
        );
    }

    #[test]
    fn idr_wait_exhaustion_reports_and_replays_through_pump() {
        let (trunk, writer) = counted_trunk();
        writer.set_tracks(vec![track_spec(TrackId::new(1))]);
        let config = SegmenterConfig::new(test_limits(), test_targets())
            .with_container(Container::MpegTs)
            .with_ts_cut_policy(transmux::SegmentCutPolicy::IdrOnly)
            .with_target_duration(Duration::from_secs(1));
        let mut segmenter = segmenter_for(&trunk, config);
        for i in 0..180u32 {
            writer.publish(
                TrackId::new(1),
                RetentionClass::Timed,
                non_idr_sample_at(i, true),
            );
        }
        let mut events = Vec::new();
        segmenter.pump(
            ProgramId::new(0),
            &trunk,
            &mut events,
            &NO_SIBLINGS,
            stage::Instant::ZERO,
        );

        assert_eq!(segmenter.non_idr_ts_cuts(), 1);
        assert!(segmenter.idr_fallback_active);
        assert!(segmenter.start_gate_open);
        assert!(matches!(
            events.first(),
            Some(SegmenterEvent::TsIdrMissing(TsHlsIdrStatus::FellBack))
        ));
        assert!(
            segmenter.segments_produced() > 0,
            "the held stream must be replayed from the first non-IDR sync sample"
        );
    }

    #[test]
    fn idr_hold_starts_only_when_an_idr_wait_that_falls_back_applies() {
        let (fmp4_trunk, fmp4_writer) = counted_trunk();
        fmp4_writer.set_tracks(vec![track_spec(TrackId::new(1))]);
        let mut fmp4 = segmenter_for(&fmp4_trunk, fmp4_config());
        fmp4_writer.publish(
            TrackId::new(1),
            RetentionClass::Timed,
            non_idr_sample_at(0, true),
        );
        fmp4.pump(
            ProgramId::new(0),
            &fmp4_trunk,
            &mut Vec::new(),
            &NO_SIBLINGS,
            stage::Instant::ZERO,
        );
        assert!(
            fmp4.idr_hold.is_empty(),
            "an fMP4 route has no IDR wait, so nothing is held"
        );

        let (ts_trunk, ts_writer) = counted_trunk();
        ts_writer.set_tracks(vec![track_spec(TrackId::new(1))]);
        let mut ts = segmenter_for(
            &ts_trunk,
            ts_config()
                .with_ts_cut_policy(transmux::SegmentCutPolicy::IdrOnly)
                .with_ts_idr_fallback(TsHlsIdrFallback::Never(IdrWaitBound {
                    targets: 3,
                    floor: Duration::from_secs(6),
                })),
        );
        ts_writer.publish(
            TrackId::new(1),
            RetentionClass::Timed,
            non_idr_sample_at(0, true),
        );
        ts.pump(
            ProgramId::new(0),
            &ts_trunk,
            &mut Vec::new(),
            &NO_SIBLINGS,
            stage::Instant::ZERO,
        );
        assert!(
            ts.idr_hold.is_empty(),
            "a never-fall-back route holds nothing for a replay it will not do"
        );
    }

    #[test]
    fn idr_wait_applies_is_exactly_a_classic_ts_idr_only_wait_that_has_not_fallen_back() {
        let (trunk, writer) = counted_trunk();
        writer.set_tracks(vec![track_spec(TrackId::new(1))]);
        let mut segmenter = segmenter_for(
            &trunk,
            ts_config().with_ts_cut_policy(transmux::SegmentCutPolicy::IdrOnly),
        );
        assert!(segmenter.idr_wait_applies());

        segmenter.config = fmp4_config().with_ts_cut_policy(transmux::SegmentCutPolicy::IdrOnly);
        assert!(
            !segmenter.idr_wait_applies(),
            "only classic TS has an IDR wait"
        );

        segmenter.config = ts_config();
        assert!(
            !segmenter.idr_wait_applies(),
            "an any_rap classic-TS route does not wait for an IDR"
        );

        segmenter.config = ts_config().with_ts_cut_policy(transmux::SegmentCutPolicy::IdrOnly);
        segmenter.idr_fallback_active = true;
        assert!(
            !segmenter.idr_wait_applies(),
            "a route that already fell back no longer waits"
        );
    }

    #[test]
    fn idr_hold_starts_on_a_sync_video_sample_then_takes_everything() {
        let (trunk, writer) = counted_trunk();
        writer.set_tracks(vec![track_spec(TrackId::new(1))]);
        let mut segmenter = segmenter_for(&trunk, ts_config());

        segmenter.hold_for_fallback(false, TrackId::new(1), non_idr_sample_at(0, false));
        assert!(segmenter.idr_hold.is_empty(), "audio cannot start the hold");
        segmenter.hold_for_fallback(true, TrackId::new(1), non_idr_sample_at(1, false));
        assert!(
            segmenter.idr_hold.is_empty(),
            "a non-sync video sample cannot start the hold"
        );
        segmenter.hold_for_fallback(true, TrackId::new(1), non_idr_sample_at(2, true));
        assert_eq!(segmenter.idr_hold.len(), 1, "a sync video sample starts it");
        segmenter.hold_for_fallback(false, TrackId::new(1), non_idr_sample_at(3, false));
        assert_eq!(
            segmenter.idr_hold.len(),
            2,
            "once started, every later sample is held"
        );
    }

    #[test]
    fn idr_hold_is_cleared_only_when_it_exceeds_the_byte_cap() {
        let (trunk, writer) = counted_trunk();
        writer.set_tracks(vec![track_spec(TrackId::new(1))]);
        let mut segmenter = segmenter_for(&trunk, ts_config());

        let exact = Sample::new(
            vec![0u8; TEST_IDR_HOLD_MAX_BYTES],
            Some(0),
            Some(0),
            Some(FRAME_DUR),
            true,
        )
        .expect("valid timing");
        segmenter.hold_for_fallback(true, TrackId::new(1), exact);
        assert_eq!(segmenter.idr_hold.len(), 1);
        assert_eq!(segmenter.idr_hold_bytes, TEST_IDR_HOLD_MAX_BYTES);

        let plus_one = Sample::new(
            vec![0u8; 1],
            Some(FRAME_DUR.into()),
            Some(FRAME_DUR.into()),
            Some(FRAME_DUR),
            false,
        )
        .expect("valid timing");
        segmenter.hold_for_fallback(false, TrackId::new(1), plus_one);
        assert!(
            segmenter.idr_hold.is_empty(),
            "one byte past the cap clears the hold"
        );
        assert_eq!(segmenter.idr_hold_bytes, 0);
    }

    #[test]
    fn idr_wait_exhaustion_replays_held_samples_and_opens_the_gate() {
        let (trunk, writer) = counted_trunk();
        writer.set_tracks(vec![track_spec(TrackId::new(1))]);
        let mut segmenter = segmenter_for(
            &trunk,
            ts_config().with_ts_cut_policy(transmux::SegmentCutPolicy::IdrOnly),
        );
        segmenter.hold_for_fallback(true, TrackId::new(1), non_idr_sample_at(0, true));
        for index in 1..=TEST_START_GATE_MAX_VIDEO_DROPPED + 4 {
            writer.publish(
                TrackId::new(1),
                RetentionClass::Timed,
                non_idr_sample_at(u32::try_from(index).unwrap(), false),
            );
        }
        let mut events = Vec::new();
        segmenter.pump(
            ProgramId::new(0),
            &trunk,
            &mut events,
            &NO_SIBLINGS,
            stage::Instant::ZERO,
        );

        assert!(segmenter.idr_hold.is_empty());
        assert_eq!(segmenter.idr_hold_bytes, 0);
        assert!(segmenter.start_gate_open);
        assert!(events.iter().any(|event| matches!(
            event,
            SegmenterEvent::TsIdrMissing(TsHlsIdrStatus::FellBack)
        )));
    }

    #[test]
    fn idr_wait_exhaustion_reports_fell_back_or_awaiting_and_counts_every_call() {
        let (trunk, writer) = counted_trunk();
        writer.set_tracks(vec![track_spec(TrackId::new(1))]);
        let mut segmenter = segmenter_for(
            &trunk,
            ts_config().with_ts_cut_policy(transmux::SegmentCutPolicy::IdrOnly),
        );
        let mut events = Vec::new();
        segmenter.idr_wait_ran_out(ProgramId::new(0), &mut events);
        assert_eq!(segmenter.non_idr_ts_cuts(), 1);
        assert!(segmenter.idr_fallback_active);
        assert!(matches!(
            events.as_slice(),
            [SegmenterEvent::TsIdrMissing(TsHlsIdrStatus::FellBack)]
        ));
        let AnySegmenter::Ts(ts) = &segmenter.seg else {
            panic!("classic TS segmenter");
        };
        assert!(ts.idr_fallback_active(), "the TS segmenter fell back too");
        segmenter.idr_wait_ran_out(ProgramId::new(0), &mut events);
        assert_eq!(segmenter.non_idr_ts_cuts(), 2);

        let (never_trunk, never_writer) = counted_trunk();
        never_writer.set_tracks(vec![track_spec(TrackId::new(1))]);
        let mut never = segmenter_for(
            &never_trunk,
            ts_config()
                .with_ts_cut_policy(transmux::SegmentCutPolicy::IdrOnly)
                .with_ts_idr_fallback(TsHlsIdrFallback::Never(IdrWaitBound {
                    targets: 3,
                    floor: Duration::from_secs(6),
                })),
        );
        let mut events = Vec::new();
        never.idr_wait_ran_out(ProgramId::new(0), &mut events);
        assert_eq!(never.non_idr_ts_cuts(), 1);
        assert!(!never.idr_fallback_active, "never falls back");
        assert!(matches!(
            events.as_slice(),
            [SegmenterEvent::TsIdrMissing(TsHlsIdrStatus::Awaiting)]
        ));
        never.idr_wait_ran_out(ProgramId::new(0), &mut events);
        assert_eq!(never.non_idr_ts_cuts(), 2);
    }

    fn cc_data_caption_au() -> Vec<u8> {
        fn odd(byte: u8) -> u8 {
            if byte.count_ones() % 2 == 1 {
                byte
            } else {
                byte | 0x80
            }
        }
        let triplets = [
            [0xFC, odd(0x14), odd(0x29)],
            [0xFC, odd(b'H'), odd(b'I')],
            [0xFC, odd(0x14), odd(0x2F)],
        ];
        let mut cc = vec![0xC0 | 3, 0xFF];
        for triplet in triplets {
            cc.extend_from_slice(&triplet);
        }
        cc.push(0xFF);
        let mut payload = vec![0xB5, 0x00, 0x31, b'G', b'A', b'9', b'4', 0x03];
        payload.extend_from_slice(&cc);
        let mut nal = vec![0x00, 0x00, 0x01, 0x06, 0x04, payload.len() as u8];
        nal.extend_from_slice(&payload);
        broadcast_bitstream::annexb_to_length_prefixed(&nal)
    }

    #[test]
    fn caption_scan_declares_none_exactly_at_the_ten_second_window() {
        let (trunk, writer) = counted_trunk();
        writer.set_tracks(vec![track_spec(TrackId::new(1))]);
        let mut segmenter = segmenter_for(&trunk, fmp4_config());
        let video = sample_at(0, true).data;

        segmenter.observe_captions(TrackId::new(1), &video, Some(0));
        let mut events = Vec::new();
        segmenter.observe_captions(TrackId::new(1), &video, Some(891_000));
        segmenter.pump(
            ProgramId::new(0),
            &trunk,
            &mut events,
            &NO_SIBLINGS,
            stage::Instant::ZERO,
        );
        assert!(!segmenter.captions_scan_complete);
        assert!(
            !events
                .iter()
                .any(|e| matches!(e, SegmenterEvent::ClosedCaptions { .. })),
            "9.9 s is still inside the scan window"
        );

        segmenter.observe_captions(TrackId::new(1), &video, Some(900_000));
        assert!(segmenter.captions_scan_complete);
        segmenter.pump(
            ProgramId::new(0),
            &trunk,
            &mut events,
            &NO_SIBLINGS,
            stage::Instant::ZERO,
        );
        assert!(
            events.iter().any(|event| matches!(
                event,
                SegmenterEvent::ClosedCaptions { detected, .. } if detected.is_empty()
            )),
            "10 s with no caption declares NONE: {events:?}"
        );

        segmenter.observe_captions(TrackId::new(1), &cc_data_caption_au(), Some(990_000));
        segmenter.pump(
            ProgramId::new(0),
            &trunk,
            &mut events,
            &NO_SIBLINGS,
            stage::Instant::ZERO,
        );
        assert!(
            events.iter().any(|event| matches!(
                event,
                SegmenterEvent::ClosedCaptions { detected, .. } if !detected.is_empty()
            )),
            "a later detection replaces NONE: {events:?}"
        );
    }

    #[test]
    fn part_target_is_published_once_and_again_only_when_it_changes() {
        let (trunk, writer) = counted_trunk();
        writer.set_tracks(vec![track_spec(TrackId::new(1))]);
        let mut segmenter = segmenter_for(&trunk, fmp4_config());
        let mut events = Vec::new();
        segmenter.publish_part_target(&mut events);
        assert!(matches!(
            events.as_slice(),
            [SegmenterEvent::PartTarget(target)] if *target == Duration::from_millis(250)
        ));
        segmenter.publish_part_target(&mut events);
        assert_eq!(events.len(), 1, "an unchanged target is not republished");

        segmenter.part_target_published = Some(Duration::from_millis(1));
        segmenter.publish_part_target(&mut events);
        assert_eq!(events.len(), 2, "a changed target is republished");

        let (ts_trunk, ts_writer) = counted_trunk();
        ts_writer.set_tracks(vec![track_spec(TrackId::new(1))]);
        let mut ts = segmenter_for(&ts_trunk, ts_config());
        let mut ts_events = Vec::new();
        ts.publish_part_target(&mut ts_events);
        assert!(ts_events.is_empty(), "classic TS has no part target");
    }

    fn ts_of(v: u32) -> Timescale {
        Timescale::try_new(v).expect("non-zero timescale")
    }

    #[test]
    fn timescale_moves_names_only_tracks_whose_declared_timescale_differs() {
        let published = vec![track_spec(TrackId::new(1))];
        let mut moved = track_spec(TrackId::new(1));
        moved.timescale = ts_of(48_000);
        let moves = timescale_moves(&published, &[moved]);
        assert_eq!(moves.len(), 1);
        assert_eq!(
            moves.get(&TrackId::new(1)),
            Some(&(ts_of(90_000), ts_of(48_000)))
        );

        assert!(
            timescale_moves(&published, &published).is_empty(),
            "an unchanged timescale needs no move"
        );
        assert!(
            timescale_moves(&published, &[track_spec(TrackId::new(2))]).is_empty(),
            "a track that was not published needs no move"
        );
    }

    #[test]
    fn ts_track_addition_is_admitted_in_place_and_does_not_rearm_the_gate() {
        let (trunk, writer) = counted_trunk();
        writer.set_tracks(vec![track_spec(TrackId::new(1))]);
        let mut segmenter = segmenter_for(&trunk, ts_config());
        writer.publish(TrackId::new(1), RetentionClass::Timed, sample_at(0, true));
        segmenter.pump(
            ProgramId::new(0),
            &trunk,
            &mut Vec::new(),
            &NO_SIBLINGS,
            stage::Instant::ZERO,
        );
        assert!(segmenter.start_gate_open);

        writer.set_tracks(vec![
            track_spec(TrackId::new(1)),
            aac_track_spec(TrackId::new(2)),
        ]);
        let mut events = Vec::new();
        segmenter.pump(
            ProgramId::new(0),
            &trunk,
            &mut events,
            &NO_SIBLINGS,
            stage::Instant::ZERO,
        );
        assert!(
            segmenter.start_gate_open,
            "classic TS adds the track in place, without rebuilding the segmenter"
        );
        assert!(
            events
                .iter()
                .any(|e| matches!(e, SegmenterEvent::TrackSpecs(specs) if specs.iter().any(|t| t.track_id == TrackId::new(2)))),
            "the in-place admission announces the new set: {events:?}"
        );
    }

    #[test]
    fn ts_unchanged_reannounce_rebuilds_and_rearms_the_gate() {
        let (trunk, writer) = counted_trunk();
        writer.set_tracks(vec![track_spec(TrackId::new(1))]);
        let mut segmenter = segmenter_for(&trunk, ts_config());
        writer.publish(TrackId::new(1), RetentionClass::Timed, sample_at(0, true));
        segmenter.pump(
            ProgramId::new(0),
            &trunk,
            &mut Vec::new(),
            &NO_SIBLINGS,
            stage::Instant::ZERO,
        );
        assert!(segmenter.start_gate_open);

        writer.set_tracks(vec![track_spec(TrackId::new(1))]);
        segmenter.pump(
            ProgramId::new(0),
            &trunk,
            &mut Vec::new(),
            &NO_SIBLINGS,
            stage::Instant::ZERO,
        );
        assert!(
            !segmenter.start_gate_open,
            "an unchanged re-announce admits nothing, so it takes the rebuild path"
        );
    }

    #[test]
    fn fmp4_track_addition_rebuilds_and_advances_the_generation() {
        let (trunk, writer) = counted_trunk();
        writer.set_tracks(vec![track_spec(TrackId::new(1))]);
        let mut segmenter = segmenter_for(&trunk, fmp4_config());
        writer.set_tracks(vec![
            track_spec(TrackId::new(1)),
            track_spec(TrackId::new(2)),
        ]);
        let mut events = Vec::new();
        segmenter.pump(
            ProgramId::new(0),
            &trunk,
            &mut events,
            &NO_SIBLINGS,
            stage::Instant::ZERO,
        );
        assert!(
            events
                .iter()
                .any(|e| matches!(e, SegmenterEvent::BeginTrackSpecs { .. })),
            "fMP4 has no in-place add_track, so it rebuilds: {events:?}"
        );
        assert!(matches!(segmenter.seg, AnySegmenter::Fmp4(_)));
        assert_eq!(segmenter.track_generation, trunk.track_generation());
    }

    #[test]
    fn enter_gap_publishes_one_empty_segment_and_stops_keeping_its_own_state() {
        let (trunk, writer) = counted_trunk();
        writer.set_tracks(vec![track_spec(TrackId::new(1))]);
        let mut segmenter = segmenter_for(&trunk, fmp4_config());
        let mut cursor = trunk.subscribe_segments();
        let mut events = Vec::new();
        segmenter.enter_gap(ProgramId::new(0), &trunk, &mut events, &NO_SIBLINGS);
        assert!(matches!(events[0], SegmenterEvent::TracksActive(false)));
        assert!(segmenter.gap.is_some());
        assert!(
            segmenter.leader_durations.is_empty(),
            "no follower needs a placeholder duration"
        );

        let mut gap_segments = 0;
        while let Some(item) = cursor.poll() {
            if let crate::trunk::SegmentCursorItem::Segment(entry) = item {
                assert!(entry.bytes.is_empty());
                gap_segments += 1;
            }
        }
        assert_eq!(gap_segments, 1, "exactly one gap segment is published");

        segmenter.enter_gap(ProgramId::new(0), &trunk, &mut events, &NO_SIBLINGS);
        assert!(
            cursor.poll().is_none(),
            "a second gap must not publish another placeholder"
        );
        assert_eq!(
            events
                .iter()
                .filter(|e| matches!(e, SegmenterEvent::TracksActive(false)))
                .count(),
            2
        );
    }

    #[test]
    fn enter_gap_remembers_the_duration_when_a_follower_needs_it() {
        let (trunk, writer) = counted_trunk();
        let (audio_trunk, _audio_writer) = counted_trunk();
        writer.set_tracks(vec![
            track_spec(TrackId::new(1)),
            aac_track_spec(TrackId::new(2)),
        ]);
        let siblings = TestSiblings {
            audio: Some(audio_trunk),
            subtitle: None,
        };
        let config = fmp4_config().with_audio_rendition_sources(vec![
            transmux::audio_profile::AudioTrackSelector::Index(0),
        ]);
        let (segmenter, _events) = ProgramSegmenter::try_new_with_siblings(
            &trunk,
            config,
            &siblings,
            stage::Instant::ZERO,
        );
        let mut segmenter = segmenter.expect("segmenter");
        let mut events = Vec::new();
        segmenter.enter_gap(ProgramId::new(0), &trunk, &mut events, &siblings);
        let seq = trunk
            .last_closed_segment()
            .expect("a gap segment was published");
        assert_eq!(
            segmenter.leader_durations.get(&seq.value()),
            Some(&Duration::from_secs(1)),
            "a follower sizes its own gap from the leader's duration"
        );
    }

    #[test]
    fn repeated_gaps_keep_the_leader_duration_history_bounded() {
        let (trunk, writer) = counted_trunk();
        let (audio_trunk, _audio_writer) = counted_trunk();
        writer.set_tracks(vec![
            track_spec(TrackId::new(1)),
            aac_track_spec(TrackId::new(2)),
        ]);
        let siblings = TestSiblings {
            audio: Some(audio_trunk),
            subtitle: None,
        };
        let config = fmp4_config().with_audio_rendition_sources(vec![
            transmux::audio_profile::AudioTrackSelector::Index(0),
        ]);
        let (segmenter, _events) = ProgramSegmenter::try_new_with_siblings(
            &trunk,
            config,
            &siblings,
            stage::Instant::ZERO,
        );
        let mut segmenter = segmenter.expect("segmenter");
        let mut events = Vec::new();
        for _ in 0..TEST_LEADER_DURATION_HISTORY * 2 {
            segmenter.gap = None;
            segmenter.enter_gap(ProgramId::new(0), &trunk, &mut events, &siblings);
        }
        assert_eq!(
            segmenter.leader_durations.len(),
            TEST_LEADER_DURATION_HISTORY,
            "gap placeholders prune the history like segments do"
        );
    }

    #[test]
    fn last_queued_segment_sees_queued_segments_and_the_closed_log() {
        let (trunk, writer) = counted_trunk();
        writer.set_tracks(vec![track_spec(TrackId::new(1))]);
        let mut segmenter = segmenter_for(&trunk, fmp4_config());
        assert_eq!(segmenter.last_queued_segment(&trunk), None);

        segmenter
            .pending
            .push_back(PendingPublish::Segment(fake_ready_entry(7)));
        assert_eq!(
            segmenter.last_queued_segment(&trunk),
            Some(7),
            "a queued segment counts even before it is published"
        );
        segmenter.pending.clear();

        segmenter
            .segment_writer
            .publish_segment(fake_ready_entry(4))
            .expect("publish");
        assert_eq!(segmenter.last_queued_segment(&trunk), Some(4));
    }

    #[test]
    fn fmp4_rebuild_records_part_cuts_for_an_audio_only_follower_set() {
        let (trunk, writer) = counted_trunk();
        let (audio_trunk, _audio_writer) = counted_trunk();
        writer.set_tracks(vec![
            track_spec(TrackId::new(1)),
            aac_track_spec(TrackId::new(2)),
        ]);
        let siblings = TestSiblings {
            audio: Some(audio_trunk.clone()),
            subtitle: None,
        };
        let config = fmp4_config().with_audio_rendition_sources(vec![
            transmux::audio_profile::AudioTrackSelector::Index(0),
        ]);
        let (segmenter, _events) = ProgramSegmenter::try_new_with_siblings(
            &trunk,
            config,
            &siblings,
            stage::Instant::ZERO,
        );
        let mut segmenter = segmenter.expect("segmenter");
        let mut audio_segments = audio_trunk.subscribe_segments();

        writer.set_tracks(vec![
            track_spec(TrackId::new(1)),
            aac_track_spec(TrackId::new(2)),
            track_spec(TrackId::new(3)),
        ]);
        segmenter.pump(
            ProgramId::new(0),
            &trunk,
            &mut Vec::new(),
            &siblings,
            stage::Instant::ZERO,
        );
        assert_eq!(
            segmenter.followers.len(),
            1,
            "the rebuild rebuilt the follower"
        );

        writer.publish(TrackId::new(1), RetentionClass::Timed, sample_at(0, true));
        for i in 0..120u32 {
            writer.publish(TrackId::new(2), RetentionClass::Timed, audio_sample(i));
        }
        for i in 1..120u32 {
            writer.publish(
                TrackId::new(1),
                RetentionClass::Timed,
                sample_at(i, i.is_multiple_of(15)),
            );
        }
        segmenter.pump(
            ProgramId::new(0),
            &trunk,
            &mut Vec::new(),
            &siblings,
            stage::Instant::ZERO,
        );
        segmenter.flush(broadcast_core::stage::Instant::ZERO);

        let mut carried_audio = 0;
        while let Some(item) = audio_segments.poll() {
            if let crate::trunk::SegmentCursorItem::Segment(entry) = item
                && !entry.bytes.is_empty()
            {
                carried_audio += 1;
            }
        }
        assert!(
            carried_audio >= 2,
            "a rebuilt fMP4 segmenter must record part cuts for its rebuilt audio follower"
        );
    }

    #[test]
    fn fmp4_rebuild_records_part_cuts_for_a_subtitle_only_follower_set() {
        let (trunk, writer) = counted_trunk();
        let (subtitle_trunk, _subtitle_writer) = counted_trunk();
        writer.set_tracks(vec![
            track_spec(TrackId::new(1)),
            teletext_data_track(TrackId::new(2)),
        ]);
        let siblings = TestSiblings {
            audio: None,
            subtitle: Some(subtitle_trunk.clone()),
        };
        let (segmenter, _events) = ProgramSegmenter::try_new_with_siblings(
            &trunk,
            fmp4_config(),
            &siblings,
            stage::Instant::ZERO,
        );
        let mut segmenter = segmenter.expect("segmenter");

        writer.set_tracks(vec![
            track_spec(TrackId::new(1)),
            teletext_data_track(TrackId::new(2)),
            track_spec(TrackId::new(3)),
        ]);
        segmenter.pump(
            ProgramId::new(0),
            &trunk,
            &mut Vec::new(),
            &siblings,
            stage::Instant::ZERO,
        );
        assert_eq!(segmenter.subtitle_followers.len(), 1);

        for i in 0..120u32 {
            writer.publish(
                TrackId::new(1),
                RetentionClass::Timed,
                sample_at(i, i.is_multiple_of(15)),
            );
        }
        segmenter.pump(
            ProgramId::new(0),
            &trunk,
            &mut Vec::new(),
            &siblings,
            stage::Instant::ZERO,
        );
        segmenter.flush(broadcast_core::stage::Instant::ZERO);

        assert!(
            subtitle_trunk.part_len() + subtitle_trunk.segment_len() > 0,
            "a rebuilt fMP4 segmenter must record part cuts for its rebuilt subtitle follower"
        );
    }

    fn audio_follower_segmenter() -> (
        Arc<Trunk>,
        crate::trunk::TrunkWriter,
        Arc<Trunk>,
        TestSiblings,
        ProgramSegmenter,
    ) {
        let (trunk, writer) = counted_trunk();
        let (audio_trunk, _audio_writer) = counted_trunk();
        writer.set_tracks(vec![
            track_spec(TrackId::new(1)),
            aac_track_spec(TrackId::new(2)),
        ]);
        let siblings = TestSiblings {
            audio: Some(audio_trunk.clone()),
            subtitle: None,
        };
        let config = fmp4_config().with_audio_rendition_sources(vec![
            transmux::audio_profile::AudioTrackSelector::Index(0),
        ]);
        let (segmenter, events) = ProgramSegmenter::try_new_with_siblings(
            &trunk,
            config,
            &siblings,
            stage::Instant::ZERO,
        );
        assert!(events.is_empty());
        (
            trunk,
            writer,
            audio_trunk,
            siblings,
            segmenter.expect("segmenter"),
        )
    }

    #[test]
    fn a_follower_publishes_the_leaders_three_segments() {
        let (trunk, writer, audio_trunk, siblings, mut segmenter) = audio_follower_segmenter();
        let mut leader_segments = trunk.subscribe_segments();
        let mut audio_segments = audio_trunk.subscribe_segments();

        writer.publish(TrackId::new(1), RetentionClass::Timed, sample_at(0, true));
        for i in 0..150u32 {
            writer.publish(TrackId::new(2), RetentionClass::Timed, audio_sample(i));
        }
        for i in 1..90u32 {
            writer.publish(
                TrackId::new(1),
                RetentionClass::Timed,
                sample_at(i, i.is_multiple_of(15)),
            );
        }
        segmenter.pump(
            ProgramId::new(0),
            &trunk,
            &mut Vec::new(),
            &siblings,
            stage::Instant::ZERO,
        );
        segmenter.flush(broadcast_core::stage::Instant::ZERO);

        let mut leader: Vec<(u32, Duration)> = Vec::new();
        while let Some(item) = leader_segments.poll() {
            if let crate::trunk::SegmentCursorItem::Segment(entry) = item {
                leader.push((entry.sequence_number.value(), entry.duration));
            }
        }
        assert_eq!(leader.len(), 3, "the leader closed three segments");
        let mut follower: Vec<(u32, Duration)> = Vec::new();
        while let Some(item) = audio_segments.poll() {
            if let crate::trunk::SegmentCursorItem::Segment(entry) = item {
                follower.push((entry.sequence_number.value(), entry.duration));
            }
        }
        assert_eq!(
            follower.iter().map(|(seq, _)| *seq).collect::<Vec<_>>(),
            leader.iter().map(|(seq, _)| *seq).collect::<Vec<_>>(),
            "the follower's segments carry the leader's sequence numbers"
        );
        assert!(
            follower.iter().all(|(_, duration)| !duration.is_zero()),
            "every follower segment has a duration"
        );
    }

    #[test]
    fn leader_parts_pairs_each_cut_with_its_own_renditions_part() {
        let (_trunk, _writer, _audio_trunk, siblings, mut segmenter) = audio_follower_segmenter();
        let _ = &siblings;
        let (subtitle_trunk, _subtitle_writer) = counted_trunk();
        segmenter.subtitle_followers = vec![
            crate::segmenter::subtitle::SubtitleFollower::try_new(
                &crate::segmenter::subtitle::TeletextPage {
                    source_track: TrackId::new(2),
                    language: "en".to_string(),
                    hearing_impaired: false,
                    magazine: 8,
                    page: 0x89,
                },
                Timescale::try_new(90_000).expect("non-zero timescale"),
                &subtitle_trunk,
                crate::publish_queue::test_publish_limits(),
                stage::Instant::ZERO,
            )
            .expect("subtitle follower"),
        ];
        let cut = |msn: u64, part: u32| LeaderPart {
            cut: PartCutReady {
                msn: broadcast_hls::MediaSequence::new(msn),
                part_index: PartIndex::new(part),
                start_dts: 0,
                timescale: Timescale::try_new(90_000).expect("non-zero timescale"),
            },
            duration: Duration::ZERO,
        };
        let cuts: Vec<LeaderPart> = vec![cut(1, 0), cut(1, 1), cut(2, 0)];
        let parts = vec![
            PartInfo::new(vec![2], Duration::from_millis(300), 2, PartIndex::new(0)),
            PartInfo::new(vec![1], Duration::from_millis(200), 1, PartIndex::new(1)),
            PartInfo::new(vec![0], Duration::from_millis(100), 1, PartIndex::new(0)),
        ];
        let leader_parts =
            segmenter.leader_parts(&cuts.iter().map(|p| p.cut).collect::<Vec<_>>(), &parts);
        assert_eq!(
            leader_parts.iter().map(|p| p.duration).collect::<Vec<_>>(),
            vec![
                Duration::from_millis(100),
                Duration::from_millis(200),
                Duration::from_millis(300)
            ],
            "each cut uses its own (msn, part index) part, never another rendition's"
        );
    }

    #[test]
    fn note_leader_segments_remembers_recent_durations_and_bounds_history() {
        let (_trunk, _writer, _audio, _siblings, mut segmenter) = audio_follower_segmenter();
        let segments: Vec<ReadySegment> = (1..=513u32)
            .map(|seq| ReadySegment {
                bytes: vec![0u8; 4].into(),
                segment_seq: SegmentSeq::new(seq),
                duration: Duration::from_millis(u64::from(seq)),
                discontinuous: false,
            })
            .collect();
        segmenter.note_leader_segments(&segments);
        assert_eq!(
            segmenter.leader_durations.len(),
            TEST_LEADER_DURATION_HISTORY
        );
        assert_eq!(
            segmenter.leader_durations.keys().next().copied(),
            Some(2),
            "the oldest durations are dropped first"
        );
        assert_eq!(
            segmenter.leader_durations.get(&513),
            Some(&Duration::from_millis(513))
        );
    }

    #[test]
    fn queue_segment_marks_a_discontinuity_from_either_source() {
        let (trunk, writer) = counted_trunk();
        writer.set_tracks(vec![track_spec(TrackId::new(1))]);
        let mut segmenter = segmenter_for(&trunk, fmp4_config());
        let mut cursor = trunk.subscribe_segments();
        let ready = |seq: u32, discontinuous: bool| ReadySegment {
            bytes: vec![seq as u8; 4].into(),
            segment_seq: SegmentSeq::new(seq),
            duration: Duration::from_secs(1),
            discontinuous,
        };

        segmenter.mark_next_discontinuous = false;
        segmenter.queue_segment(ready(1, true));
        segmenter.queue_segment(ready(2, false));
        segmenter.mark_next_discontinuous = true;
        segmenter.queue_segment(ready(3, false));

        let mut marks = Vec::new();
        while let Some(item) = cursor.poll() {
            if let crate::trunk::SegmentCursorItem::Segment(entry) = item {
                marks.push((entry.sequence_number.value(), entry.discontinuous));
            }
        }
        assert_eq!(marks, vec![(1, true), (2, false), (3, true)]);
    }

    #[test]
    fn try_new_with_siblings_records_part_cuts_for_an_audio_only_follower_set() {
        let (trunk, writer) = counted_trunk();
        let (audio_trunk, _audio_writer) = counted_trunk();
        writer.set_tracks(vec![
            track_spec(TrackId::new(1)),
            aac_track_spec(TrackId::new(2)),
        ]);
        let siblings = TestSiblings {
            audio: Some(audio_trunk.clone()),
            subtitle: None,
        };
        let config = fmp4_config().with_audio_rendition_sources(vec![
            transmux::audio_profile::AudioTrackSelector::Index(0),
        ]);
        let (segmenter, events) = ProgramSegmenter::try_new_with_siblings(
            &trunk,
            config,
            &siblings,
            stage::Instant::ZERO,
        );
        assert!(events.is_empty());
        let mut segmenter = segmenter.expect("segmenter");
        assert_eq!(segmenter.followers.len(), 1);
        let mut audio_segments = audio_trunk.subscribe_segments();

        writer.publish(TrackId::new(1), RetentionClass::Timed, sample_at(0, true));
        for i in 0..120u32 {
            writer.publish(TrackId::new(2), RetentionClass::Timed, audio_sample(i));
        }
        for i in 1..120u32 {
            writer.publish(
                TrackId::new(1),
                RetentionClass::Timed,
                sample_at(i, i.is_multiple_of(15)),
            );
        }
        segmenter.pump(
            ProgramId::new(0),
            &trunk,
            &mut Vec::new(),
            &siblings,
            stage::Instant::ZERO,
        );
        segmenter.flush(broadcast_core::stage::Instant::ZERO);

        let mut carried_audio = 0;
        while let Some(item) = audio_segments.poll() {
            if let crate::trunk::SegmentCursorItem::Segment(entry) = item
                && !entry.bytes.is_empty()
            {
                carried_audio += 1;
            }
        }
        assert!(
            carried_audio >= 2,
            "the audio follower must cut with the leader (only {carried_audio} segments \
             carry audio; the rest are gap placeholders)"
        );
    }

    fn teletext_fixture_track() -> Option<(TrackSpec, Vec<Sample>)> {
        let path = test_fixtures::tsduck("input/test-012.ts", "media-plane")?;
        let bytes = std::fs::read(path).ok()?;
        let media = test_harness::collect::media_from_ts(&bytes).ok()?;
        let track = media
            .tracks
            .into_iter()
            .find(|t| matches!(t.spec.config, CodecConfig::Data { .. }))?;
        let first = track
            .samples
            .iter()
            .filter_map(|s| s.timing.and_then(|t| t.pts()))
            .min()?;
        let mut spec = track.spec.clone();
        spec.track_id = TrackId::new(2);
        let samples = track
            .samples
            .iter()
            .filter_map(|s| {
                let pts = s.timing.and_then(|t| t.pts())? - first;
                Sample::new(s.data.to_vec(), Some(pts), Some(pts), None, false).ok()
            })
            .collect();
        Some((spec, samples))
    }

    #[test]
    fn subtitle_follower_decodes_its_own_tracks_pes_data() {
        let Some((teletext, data_samples)) = teletext_fixture_track() else {
            return;
        };
        let (trunk, writer) = counted_trunk();
        writer.set_tracks(vec![track_spec(TrackId::new(1)), teletext]);
        let (subtitle_trunk, _subtitle_writer) = counted_trunk();
        let siblings = TestSiblings {
            audio: None,
            subtitle: Some(subtitle_trunk.clone()),
        };
        let (segmenter, events) = ProgramSegmenter::try_new_with_siblings(
            &trunk,
            fmp4_config(),
            &siblings,
            stage::Instant::ZERO,
        );
        assert!(events.is_empty());
        let mut segmenter = segmenter.expect("segmenter");
        let mut cursor = subtitle_trunk.subscribe_segments();

        for sample in data_samples {
            writer.publish(TrackId::new(2), RetentionClass::Timed, sample);
        }
        for i in 0..240u32 {
            writer.publish(
                TrackId::new(1),
                RetentionClass::Timed,
                sample_at(i, i.is_multiple_of(15)),
            );
        }
        segmenter.pump(
            ProgramId::new(0),
            &trunk,
            &mut Vec::new(),
            &siblings,
            stage::Instant::ZERO,
        );
        segmenter.flush(broadcast_core::stage::Instant::ZERO);

        let mut published = String::new();
        while let Some(item) = cursor.poll() {
            if let crate::trunk::SegmentCursorItem::Segment(entry) = item {
                published.push_str(&String::from_utf8_lossy(&entry.bytes));
                published.push('\n');
            }
        }
        assert!(
            published.contains("Un train met dix secondes"),
            "the subtitle rendition must carry the teletext page's first cue; got {published:?}"
        );
    }

    #[test]
    fn try_new_with_siblings_records_part_cuts_for_a_subtitle_only_follower_set() {
        let (trunk, writer) = counted_trunk();
        let (subtitle_trunk, _subtitle_writer) = counted_trunk();
        writer.set_tracks(vec![
            track_spec(TrackId::new(1)),
            teletext_data_track(TrackId::new(2)),
        ]);
        let siblings = TestSiblings {
            audio: None,
            subtitle: Some(subtitle_trunk.clone()),
        };
        let (segmenter, events) = ProgramSegmenter::try_new_with_siblings(
            &trunk,
            fmp4_config(),
            &siblings,
            stage::Instant::ZERO,
        );
        assert!(events.is_empty());
        let mut segmenter = segmenter.expect("segmenter");
        assert_eq!(segmenter.subtitle_followers.len(), 1);

        for i in 0..120u32 {
            writer.publish(
                TrackId::new(1),
                RetentionClass::Timed,
                sample_at(i, i.is_multiple_of(15)),
            );
        }
        segmenter.pump(
            ProgramId::new(0),
            &trunk,
            &mut Vec::new(),
            &siblings,
            stage::Instant::ZERO,
        );
        segmenter.flush(broadcast_core::stage::Instant::ZERO);

        assert!(
            subtitle_trunk.part_len() + subtitle_trunk.segment_len() > 0,
            "the subtitle follower must receive the leader's part cuts"
        );
    }
    #[test]
    fn a_ts_add_track_refusal_is_reported_as_track_dropped() {
        let mut ts = any_segmenter(Container::MpegTs);
        let mut events = Vec::new();
        assert!(!ts.add_track(&track_spec(TrackId::new(1)), &mut events));
        assert!(
            events.iter().any(|event| matches!(
                event,
                SegmenterEvent::Damage(damage)
                    if damage.kind() == broadcast_core::damage::DamageKind::TrackDropped
            )),
            "the refused track must be reported: {events:?}"
        );
    }

    #[test]
    fn a_ts_update_track_failure_is_reported_as_track_dropped() {
        let mut events = Vec::new();
        report_track_change_failure(&mut events, "changed track config in TS-HLS segmenter");
        assert!(
            events.iter().any(|event| matches!(
                event,
                SegmenterEvent::Damage(damage)
                    if damage.kind() == broadcast_core::damage::DamageKind::TrackDropped
            )),
            "the failed track update must be reported: {events:?}"
        );
    }

    #[test]
    fn an_fmp4_init_build_failure_is_reported_as_damaged_media() {
        let mut broken_data = data_track_spec(TrackId::new(3));
        broken_data.config = CodecConfig::Data {
            identity: transmux::pipeline::DataIdentity::Mp4 {
                handler: *b"meta",
                sample_entry: bytes::Bytes::from_static(b"short"),
            },
        };
        let seg = LlHlsSegmenter::with_part_target(
            vec![track_spec(TrackId::new(1)), broken_data],
            transmux::VIDEO_CLOCK_TIMESCALE,
            Duration::from_secs(1),
            Duration::from_millis(250),
            test_harness::pending_limits(),
        )
        .expect("a data track can be admitted to the segmenter");
        let fmp4 = AnySegmenter::Fmp4(seg);
        let mut damage = Vec::new();
        assert!(fmp4.init_segment(&mut damage).is_none());
        assert!(
            damage
                .iter()
                .any(|report| report.kind() == broadcast_core::damage::DamageKind::MediaUnitDamaged),
            "the init build failure must be reported: {damage:?}"
        );
    }
}

#[cfg(test)]
mod segmenter_gate_tests {
    use super::segmenter_tests::*;
    use super::*;
    use crate::trunk::{RetentionClass, TrunkConfig};
    use transmux::pipeline::CodecConfig;

    #[test]
    fn start_gate_drops_leading_non_sync_video() {
        let (trunk, writer) = video_trunk();
        let mut segmenter = segmenter_for(&trunk, fmp4_config());
        for i in 0..4u32 {
            writer.publish(TrackId::new(1), RetentionClass::Timed, sample_at(i, i == 3));
        }
        segmenter.pump(
            ProgramId::new(0),
            &trunk,
            &mut Vec::new(),
            &NO_SIBLINGS,
            stage::Instant::ZERO,
        );
        assert_eq!(segmenter.start_gate_dropped, 3);
        assert_eq!(segmenter.start_gate_video_dropped, 3);
        assert!(segmenter.start_gate_open);
    }

    /// The gate runs BEFORE the media-anchor block (issue #1425): the first
    /// segment's reported start is the first KEPT (sync) sample's PTS on the
    /// source 90 kHz clock, not a dropped leading sample's. Biting: with the
    /// gate placed after the anchor block timeline 0 pins to sample 0 and the
    /// start comes out `3 * FRAME_DUR` early.
    #[test]
    fn start_gate_anchor_pins_to_the_first_kept_sync_sample() {
        let (trunk, writer) = video_trunk();
        let mut segmenter = segmenter_for(&trunk, fmp4_config());
        // Source clock starts 10 s in; samples 0..3 are mid-GOP, 3 is the
        // first sync, then a sync every 45 frames (1 s) so segment 1 closes
        // when sample 48 arrives.
        let offset = 10 * i64::from(transmux::VIDEO_CLOCK_RATE);
        let at = |i: u32, is_sync: bool| {
            let mut s = sample_at(i, is_sync);
            let pts = offset + i64::from(i) * i64::from(FRAME_DUR);
            if let Some(t) = s.timing.as_mut() {
                t.shift(pts - t.dts().unwrap_or(pts));
            } else {
                s.timing = Some(transmux::ir::SampleTiming::timed(pts, pts));
            }
            s
        };
        for i in 0..100u32 {
            let is_sync = i == 3 || (i > 3 && (i - 3).is_multiple_of(45));
            writer.publish(TrackId::new(1), RetentionClass::Timed, at(i, is_sync));
            // Pump as we go: the sample ring is bounded (64), so an unpumped
            // burst of 100 would evict the leading samples before the gate
            // ever saw them.
            if i % 16 == 15 {
                segmenter.pump(
                    ProgramId::new(0),
                    &trunk,
                    &mut Vec::new(),
                    &NO_SIBLINGS,
                    stage::Instant::ZERO,
                );
            }
        }
        segmenter.pump(
            ProgramId::new(0),
            &trunk,
            &mut Vec::new(),
            &NO_SIBLINGS,
            stage::Instant::ZERO,
        );
        assert_eq!(segmenter.start_gate_dropped, 3);
        assert!(
            trunk.last_closed_segment().is_some(),
            "segment 1 must have closed"
        );
        let first_kept_pts_90k = u64::try_from(offset + 3 * i64::from(FRAME_DUR)).unwrap();
        assert_eq!(
            trunk.segment_start_time(SegmentSeq::new(1)),
            Some(timed_metadata::MediaTime::from_90khz_ticks(
                first_kept_pts_90k
            )),
            "first segment starts at the first kept sync sample's PTS"
        );
    }

    #[test]
    fn start_gate_safety_valve_opens_without_any_sync_sample() {
        let (trunk, writer) = video_trunk();
        let mut segmenter = segmenter_for(&trunk, fmp4_config());
        let total = u32::try_from(TEST_START_GATE_MAX_VIDEO_DROPPED).unwrap() + 3;
        for i in 0..total {
            writer.publish(TrackId::new(1), RetentionClass::Timed, sample_at(i, false));
            if i % 16 == 15 {
                segmenter.pump(
                    ProgramId::new(0),
                    &trunk,
                    &mut Vec::new(),
                    &NO_SIBLINGS,
                    stage::Instant::ZERO,
                );
            }
        }
        segmenter.pump(
            ProgramId::new(0),
            &trunk,
            &mut Vec::new(),
            &NO_SIBLINGS,
            stage::Instant::ZERO,
        );
        assert!(segmenter.start_gate_open, "valve must open the gate");
        assert_eq!(
            segmenter.start_gate_video_dropped, TEST_START_GATE_MAX_VIDEO_DROPPED,
            "exactly the valve's worth of video samples were dropped first"
        );
    }

    #[test]
    fn start_gate_no_drop_when_starts_on_sync() {
        let (trunk, writer) = video_trunk();
        let mut segmenter = segmenter_for(&trunk, fmp4_config());
        for i in 0..4u32 {
            writer.publish(TrackId::new(1), RetentionClass::Timed, sample_at(i, true));
        }
        segmenter.pump(
            ProgramId::new(0),
            &trunk,
            &mut Vec::new(),
            &NO_SIBLINGS,
            stage::Instant::ZERO,
        );
        assert_eq!(segmenter.start_gate_dropped, 0);
        assert!(segmenter.start_gate_open);
    }

    #[test]
    fn start_gate_audio_only_drops_nothing() {
        let trunk = Trunk::new(
            TrunkConfig::for_test()
                .with_timed_capacity(nz(64))
                .with_sparse_capacity(nz(64))
                .with_segment_capacity(nz(16))
                .with_event_capacity(nz(8))
                .with_part_capacity(nz(8)),
        );
        let writer = trunk.writer().expect("writer");
        writer.set_tracks(vec![TrackSpec::new(
            TrackId::new(2),
            Timescale::try_new(48000).expect("non-zero timescale"),
            CodecConfig::Vorbis {
                codec_private: Vec::new(),
                channels: 2,
                sample_rate: 48000,
            },
        )]);
        let mut segmenter = segmenter_for(&trunk, ts_config());
        for i in 0..4u32 {
            writer.publish(TrackId::new(2), RetentionClass::Timed, sample_at(i, false));
        }
        segmenter.pump(
            ProgramId::new(0),
            &trunk,
            &mut Vec::new(),
            &NO_SIBLINGS,
            stage::Instant::ZERO,
        );
        assert_eq!(segmenter.start_gate_dropped, 0);
    }

    #[test]
    fn start_gate_video_plus_audio_drops_audio_before_first_video_sync() {
        let trunk = Trunk::new(
            TrunkConfig::for_test()
                .with_timed_capacity(nz(64))
                .with_sparse_capacity(nz(64))
                .with_segment_capacity(nz(16))
                .with_event_capacity(nz(8))
                .with_part_capacity(nz(8)),
        );
        let writer = trunk.writer().expect("writer");
        writer.set_tracks(vec![
            track_spec(TrackId::new(1)),
            data_track_spec(TrackId::new(2)),
        ]);
        let mut segmenter = segmenter_for(&trunk, fmp4_config());
        for i in 0..3u32 {
            writer.publish(TrackId::new(1), RetentionClass::Timed, sample_at(i, false));
            let s = sample_at(i, false);
            writer.publish(TrackId::new(2), RetentionClass::Timed, s);
        }
        writer.publish(TrackId::new(1), RetentionClass::Timed, sample_at(3, true));
        // audio after the sync is kept
        writer.publish(TrackId::new(2), RetentionClass::Timed, sample_at(4, false));
        segmenter.pump(
            ProgramId::new(0),
            &trunk,
            &mut Vec::new(),
            &NO_SIBLINGS,
            stage::Instant::ZERO,
        );
        assert_eq!(segmenter.start_gate_dropped, 6);
        assert_eq!(segmenter.start_gate_video_dropped, 3);
        assert!(segmenter.start_gate_open);
    }

    const GEN1_MARK: u8 = 0xDD;
    const GEN2_MARK: u8 = 0xEE;

    fn marked_sample(i: u32, is_sync: bool, mark: u8) -> Sample {
        let nal = [0x65u8, mark, (i % 256) as u8];
        let mut data = (nal.len() as u32).to_be_bytes().to_vec();
        data.extend_from_slice(&nal);
        Sample::new(
            data,
            Some(i64::from(i) * i64::from(FRAME_DUR)),
            Some(i64::from(i) * i64::from(FRAME_DUR)),
            Some(FRAME_DUR),
            is_sync,
        )
        .expect("valid timing")
    }

    fn marks_in(bytes: &[u8]) -> (bool, bool) {
        let has = |mark: u8| bytes.windows(2).any(|w| w == [0x65, mark]);
        (has(GEN1_MARK), has(GEN2_MARK))
    }

    /// **A9-4.** Samples published before `set_tracks` are muxed under the
    /// old track set even when the segmenter first runs after both the
    /// samples and the change are already in the ring.
    #[test]
    fn samples_published_before_a_track_change_are_not_muxed_under_the_new_set() {
        let trunk = Trunk::new(
            TrunkConfig::for_test()
                .with_timed_capacity(nz(256))
                .with_sparse_capacity(nz(64))
                .with_segment_capacity(nz(16))
                .with_event_capacity(nz(8))
                .with_part_capacity(nz(64)),
        );
        let writer = trunk.writer().expect("writer");
        writer.set_tracks(vec![track_spec(TrackId::new(1))]);
        let mut segmenter = segmenter_for(&trunk, fmp4_config());
        let mut segments = trunk.subscribe_segments();

        for i in 0..45u32 {
            let sample = marked_sample(i, i == 0, GEN1_MARK);
            writer.publish(TrackId::new(1), RetentionClass::Timed, sample);
        }
        writer.set_tracks(vec![
            track_spec(TrackId::new(1)),
            data_track_spec(TrackId::new(2)),
        ]);
        for i in 45..120u32 {
            let sample = marked_sample(i, i % 30 == 0, GEN2_MARK);
            writer.publish(TrackId::new(1), RetentionClass::Timed, sample);
        }
        segmenter.pump(
            ProgramId::new(0),
            &trunk,
            &mut Vec::new(),
            &NO_SIBLINGS,
            stage::Instant::ZERO,
        );

        let mut checked = 0;
        let mut saw = (false, false);
        while let Some(item) = segments.poll() {
            if let crate::trunk::SegmentCursorItem::Segment(entry) = item {
                let marks = marks_in(&entry.bytes);
                assert!(
                    !(marks.0 && marks.1),
                    "segment {} mixes samples of both track sets",
                    entry.sequence_number
                );
                saw = (saw.0 || marks.0, saw.1 || marks.1);
                checked += 1;
            }
        }
        assert!(
            checked >= 2,
            "expected segments from both sets, saw {checked}"
        );
        assert_eq!(saw, (true, true), "both generations must reach a segment");
    }

    /// A video-only spec change must not re-arm the start gate for audio: the
    /// gate holds back video only.
    #[test]
    fn audio_keeps_flowing_across_a_video_only_track_change() {
        let trunk = Trunk::new(
            TrunkConfig::for_test()
                .with_timed_capacity(nz(256))
                .with_sparse_capacity(nz(64))
                .with_segment_capacity(nz(16))
                .with_event_capacity(nz(8))
                .with_part_capacity(nz(64)),
        );
        let writer = trunk.writer().expect("writer");
        let video = track_spec(TrackId::new(1));
        let audio = aac_track_spec(TrackId::new(2));
        writer.set_tracks(vec![video.clone(), audio.clone()]);
        let mut segmenter = segmenter_for(&trunk, fmp4_config());
        writer.publish(
            TrackId::new(1),
            RetentionClass::Timed,
            marked_sample(0, true, GEN1_MARK),
        );
        segmenter.pump(
            ProgramId::new(0),
            &trunk,
            &mut Vec::new(),
            &NO_SIBLINGS,
            stage::Instant::ZERO,
        );
        assert!(segmenter.start_gate_open);

        let mut changed = video.clone();
        if let CodecConfig::Avc { width, .. } = &mut changed.config {
            *width = 1280;
        }
        writer.set_tracks(vec![changed, audio]);
        for i in 0..3u32 {
            writer.publish(TrackId::new(2), RetentionClass::Timed, sample_at(i, true));
        }
        writer.publish(
            TrackId::new(1),
            RetentionClass::Timed,
            marked_sample(1, true, GEN2_MARK),
        );
        segmenter.pump(
            ProgramId::new(0),
            &trunk,
            &mut Vec::new(),
            &NO_SIBLINGS,
            stage::Instant::ZERO,
        );
        assert_eq!(
            segmenter.start_gate_dropped, 0,
            "audio must not be dropped by the video start gate after a video-only change"
        );
        assert!(segmenter.start_gate_open);
    }
}

/// The third insertion site the pipeline property names: `media-plane`'s ingest
/// path (`IngestSession` → `TrunkWriter` → `Trunk` → `ProgramSegmenter`).
///
/// A caller inserts a stage there today by wrapping the [`IngestSession`]
/// itself — the pipeline's own extension point, the shape every source
/// implements — so no new API was needed in this crate. What this test proves
/// is the other half of the property: that the trunk and `ProgramSegmenter`
/// downstream of that stage cope with a track whose spec arrives late and
/// whose sample count is not one-for-one.
#[cfg(test)]
mod transform_property_tests {
    use std::collections::VecDeque;
    use std::sync::Arc;

    use broadcast_core::ids::TrackId;
    use broadcast_core::stage::Stage;
    use broadcast_core::timescale::{Rounding, Timescale, rescale_i64};
    use transmux::ir::SampleTiming;
    use transmux::mux_stage::{MuxChain, MuxInput};
    use transmux::pipeline::{Sample, TrackSpec};

    use crate::ingress::{
        HandshakePolicy, IngestConfig, IngestDriver, IngestSession, ProgramId, SessionEvent,
    };
    use crate::trunk::{RetentionClass, Trunk};

    use super::ProgramSegmenter;
    use super::segmenter_tests::{GOP, NO_SIBLINGS, fmp4_config, sample_at, track_spec};

    /// Samples the source yields.
    const SAMPLES: u32 = 120;
    /// Inputs the inserted stage holds before it announces or emits.
    const HOLD: usize = 3;

    /// The media timescale the inserted stage announces: whole milliseconds,
    /// plainly a different time base from the source's 90 kHz.
    fn announced_timescale() -> Timescale {
        Timescale::try_new(1000).expect("a non-zero timescale")
    }

    /// A source that announces one real H.264 track and yields one sample per
    /// `feed`.
    struct Source {
        spec: TrackSpec,
        next: u32,
        pending: VecDeque<SessionEvent>,
    }

    impl Source {
        fn new() -> Self {
            Self {
                spec: track_spec(TrackId::new(1)),
                next: 0,
                pending: VecDeque::new(),
            }
        }
    }

    impl Stage for Source {
        type In<'a> = &'a [u8];
        type Out = SessionEvent;
        type Error = transmux::Error;

        fn feed(
            &mut self,
            _input: &[u8],
            _now: broadcast_core::stage::Instant,
        ) -> transmux::Result<()> {
            if self.next == 0 {
                self.pending.push_back(SessionEvent::NewProgram {
                    program: ProgramId::new(0),
                    tracks: vec![self.spec.clone()],
                });
            }
            if self.next >= SAMPLES {
                return Ok(());
            }
            self.pending.push_back(SessionEvent::Sample {
                program: ProgramId::new(0),
                track_id: self.spec.track_id,
                retention: RetentionClass::Timed,
                sample: sample_at(self.next, self.next.is_multiple_of(GOP)),
            });
            self.next += 1;
            Ok(())
        }

        fn poll(&mut self) -> Option<SessionEvent> {
            self.pending.pop_front()
        }

        fn finish(&mut self) -> transmux::Result<()> {
            Ok(())
        }
    }

    impl IngestSession for Source {
        type Request = bytes::Bytes;
    }

    /// The inserted stage: holds three inputs, announces the track with a
    /// different media timescale, and emits one extra sample per batch — no
    /// codec knowledge, no container knowledge.
    struct Doubling {
        spec: Option<TrackSpec>,
        held: VecDeque<Sample>,
        ready: VecDeque<MuxInput>,
        announced: bool,
    }

    impl Doubling {
        fn new() -> Self {
            Self {
                spec: None,
                held: VecDeque::new(),
                ready: VecDeque::new(),
                announced: false,
            }
        }

        fn rescale(sample: &Sample, from: Timescale) -> Sample {
            let Some(timing) = sample.timing else {
                return sample.clone();
            };
            let (Some(dts), Some(pts)) = (timing.dts(), timing.pts()) else {
                return sample.clone();
            };
            let scale = |ticks: u32| {
                u32::try_from(rescale_i64(
                    i64::from(ticks),
                    from,
                    announced_timescale(),
                    Rounding::Floor,
                ))
                .unwrap_or(1)
                .max(1)
            };
            sample
                .clone()
                .with_timing(Some(SampleTiming::timed_with_duration(
                    rescale_i64(dts, from, announced_timescale(), Rounding::Floor),
                    rescale_i64(pts, from, announced_timescale(), Rounding::Floor),
                    scale(timing.duration().unwrap_or(1)),
                )))
        }

        fn release(&mut self) {
            if !self.announced
                && let Some(spec) = self.spec.as_ref()
            {
                self.announced = true;
                self.ready
                    .push_back(MuxInput::Track(Box::new(TrackSpec::new(
                        spec.track_id,
                        announced_timescale(),
                        spec.config.clone(),
                    ))));
            }
            let from = self
                .spec
                .as_ref()
                .map_or(announced_timescale(), |spec| spec.timescale);
            let held: Vec<Sample> = self.held.drain(..).collect();
            for sample in held {
                self.ready.push_back(MuxInput::Sample {
                    track: TrackId::new(1),
                    sample: Self::rescale(&sample, from),
                });
            }
            if let Some(MuxInput::Sample { track, sample }) = self.ready.back().cloned() {
                let dts = sample.timing.and_then(|timing| timing.dts()).unwrap_or(0);
                let copy = sample.clone().with_timing(Some(SampleTiming::timed(
                    dts.saturating_add(1),
                    dts.saturating_add(1),
                )));
                self.ready.push_back(MuxInput::Sample {
                    track,
                    sample: copy,
                });
            }
        }
    }

    impl Stage for Doubling {
        type In<'a> = MuxInput;
        type Out = MuxInput;
        type Error = transmux::Error;

        fn feed(
            &mut self,
            input: MuxInput,
            _now: broadcast_core::stage::Instant,
        ) -> transmux::Result<()> {
            match input {
                MuxInput::Track(spec) => {
                    self.spec = Some(*spec);
                    Ok(())
                }
                MuxInput::Sample { sample, .. } => {
                    self.held.push_back(sample);
                    if self.held.len() >= HOLD {
                        self.release();
                    }
                    Ok(())
                }
                other => {
                    self.ready.push_back(other);
                    Ok(())
                }
            }
        }

        fn poll(&mut self) -> Option<MuxInput> {
            self.ready.pop_front()
        }

        fn finish(&mut self) -> transmux::Result<()> {
            if !self.held.is_empty() || !self.announced {
                self.release();
            }
            Ok(())
        }
    }

    /// The caller-side wrapper: the stage inserted into the ingest path. It
    /// needs no change to the driver, the trunk or the segmenter.
    struct Wrapping {
        inner: Source,
        chain: Option<MuxChain<Doubling>>,
        announced: bool,
        pending: VecDeque<SessionEvent>,
    }

    impl Wrapping {
        fn new() -> Self {
            Self {
                inner: Source::new(),
                chain: None,
                announced: false,
                pending: VecDeque::new(),
            }
        }

        fn drain_chain(&mut self) {
            let Some(chain) = self.chain.as_mut() else {
                return;
            };
            if !self.announced && chain.is_open() {
                self.announced = true;
                self.pending.push_back(SessionEvent::NewProgram {
                    program: ProgramId::new(0),
                    tracks: chain.specs(),
                });
            }
            if !self.announced {
                return;
            }
            while let Some(input) = chain.poll() {
                match input {
                    MuxInput::Sample { track, sample } => {
                        self.pending.push_back(SessionEvent::Sample {
                            program: ProgramId::new(0),
                            track_id: track,
                            retention: RetentionClass::Timed,
                            sample,
                        });
                    }
                    MuxInput::Track(spec) => self.pending.push_back(SessionEvent::TracksChanged {
                        program: ProgramId::new(0),
                        tracks: vec![*spec],
                    }),
                    _ => {}
                }
            }
        }
    }

    impl Stage for Wrapping {
        type In<'a> = &'a [u8];
        type Out = SessionEvent;
        type Error = transmux::Error;

        fn feed(
            &mut self,
            input: &[u8],
            now: broadcast_core::stage::Instant,
        ) -> transmux::Result<()> {
            self.inner.feed(input, now)?;
            while let Some(event) = self.inner.poll() {
                if let SessionEvent::NewProgram { tracks, .. } = &event
                    && self.chain.is_none()
                {
                    let expected: Vec<TrackId> = tracks.iter().map(|spec| spec.track_id).collect();
                    let mut chain = MuxChain::new(Doubling::new(), expected, u64::MAX);
                    for spec in tracks {
                        chain.feed(MuxInput::Track(Box::new(spec.clone())))?;
                    }
                    self.chain = Some(chain);
                }
                if let Some(chain) = self.chain.as_mut()
                    && let SessionEvent::Sample {
                        track_id, sample, ..
                    } = &event
                {
                    chain.feed(MuxInput::Sample {
                        track: *track_id,
                        sample: sample.clone(),
                    })?;
                }
                self.drain_chain();
            }
            Ok(())
        }

        fn poll(&mut self) -> Option<SessionEvent> {
            self.pending.pop_front()
        }

        fn finish(&mut self) -> transmux::Result<()> {
            self.inner.finish()?;
            if let Some(chain) = self.chain.as_mut() {
                chain.finish()?;
            }
            self.drain_chain();
            Ok(())
        }
    }

    impl IngestSession for Wrapping {
        type Request = bytes::Bytes;
    }

    #[test]
    fn a_wrapping_ingest_session_reaches_the_trunk_and_its_segmenter() {
        let mut driver = IngestDriver::new(
            Wrapping::new(),
            IngestConfig::for_test(HandshakePolicy::establish_by(
                broadcast_core::stage::Instant::from_micros(u64::MAX),
            )),
        );
        for _ in 0..SAMPLES {
            driver.feed(&[], broadcast_core::stage::Instant::ZERO);
        }
        driver.finish();

        let trunk: Arc<Trunk> = driver
            .trunk(ProgramId::new(0))
            .expect("the wrapped session announced its program")
            .clone();
        let tracks = trunk.tracks();
        assert_eq!(tracks.len(), 1, "one track reaches the trunk");
        assert_eq!(
            tracks[0].timescale,
            announced_timescale(),
            "the trunk carries the inserted stage's track, not the source's"
        );

        let mut segmenter: ProgramSegmenter =
            super::segmenter_tests::segmenter_for(&trunk, fmp4_config());
        let mut events = Vec::new();
        segmenter.pump(
            ProgramId::new(0),
            &trunk,
            &mut events,
            &NO_SIBLINGS,
            broadcast_core::stage::Instant::ZERO,
        );
        segmenter.flush(broadcast_core::stage::Instant::ZERO);
        assert!(
            trunk.last_closed_segment().is_some(),
            "the program segmenter segments the track the inserted stage announced and rescaled"
        );
    }
}
/// Every profile: the shared 4K-safe per-unit IDR hold ceiling (#4809).
const SEGMENTER_IDR_HOLD_MAX_BYTES: usize = broadcast_core::units::UNIT_BYTES_4K;
/// Embedded: 600 video samples, 10 s at 60 fps, before the gate opens anyway. Measured (#4834): exercised on a real fixture by the Embedded harness.
const SEGMENTER_START_GATE_MAX_VIDEO_DROPPED_EMBEDDED: u64 = 600;
/// Device: 1800 video samples, 30 s at 60 fps.
const SEGMENTER_START_GATE_MAX_VIDEO_DROPPED_DEVICE: u64 = 1800;
/// Server: 1800 video samples, the origin's value.
const SEGMENTER_START_GATE_MAX_VIDEO_DROPPED_SERVER: u64 = 1800;
/// Headend: 3600 video samples, 60 s at 60 fps.
const SEGMENTER_START_GATE_MAX_VIDEO_DROPPED_HEADEND: u64 = 3600;
/// Every profile scans 10 s of video for captions, the origin's value.
const SEGMENTER_CAPTION_SCAN_WINDOW: core::time::Duration = core::time::Duration::from_secs(10);
/// Embedded: 64 cursor items per pump, short slices on a small core. Measured (#4834): exercised on a real fixture by the Embedded harness.
const SEGMENTER_PUMP_BATCH_ITEMS_EMBEDDED: core::num::NonZeroUsize =
    crate::preset_units::non_zero(64);
/// Device: 256 cursor items per pump.
const SEGMENTER_PUMP_BATCH_ITEMS_DEVICE: core::num::NonZeroUsize =
    crate::preset_units::non_zero(256);
/// Server: 512 cursor items, the origin's value.
const SEGMENTER_PUMP_BATCH_ITEMS_SERVER: core::num::NonZeroUsize =
    crate::preset_units::non_zero(512);
/// Headend: 1024 cursor items per pump.
const SEGMENTER_PUMP_BATCH_ITEMS_HEADEND: core::num::NonZeroUsize =
    crate::preset_units::non_zero(1024);
/// Embedded: 64 leader durations remembered. No run-time cost: a timing or retry count.
const SEGMENTER_LEADER_DURATION_HISTORY_EMBEDDED: usize = 64;
/// Device: 256 leader durations remembered.
const SEGMENTER_LEADER_DURATION_HISTORY_DEVICE: usize = 256;
/// Server: 512 leader durations, the origin's value.
const SEGMENTER_LEADER_DURATION_HISTORY_SERVER: usize = 512;
/// Headend: 1024 leader durations remembered.
const SEGMENTER_LEADER_DURATION_HISTORY_HEADEND: usize = 1024;

impl SegmenterLimits {
    /// The [`broadcast_core::Profile`] preset: every field is a documented constant of
    /// this module, replaceable through its `with_*` setter.
    #[must_use]
    pub fn for_profile(profile: broadcast_core::Profile) -> Self {
        Self {
            idr_hold_max_bytes: SEGMENTER_IDR_HOLD_MAX_BYTES,
            start_gate_max_video_dropped: profile.select(
                SEGMENTER_START_GATE_MAX_VIDEO_DROPPED_EMBEDDED,
                SEGMENTER_START_GATE_MAX_VIDEO_DROPPED_DEVICE,
                SEGMENTER_START_GATE_MAX_VIDEO_DROPPED_SERVER,
                SEGMENTER_START_GATE_MAX_VIDEO_DROPPED_HEADEND,
            ),
            caption_scan_window: SEGMENTER_CAPTION_SCAN_WINDOW,
            pump_batch_items: profile.select(
                SEGMENTER_PUMP_BATCH_ITEMS_EMBEDDED,
                SEGMENTER_PUMP_BATCH_ITEMS_DEVICE,
                SEGMENTER_PUMP_BATCH_ITEMS_SERVER,
                SEGMENTER_PUMP_BATCH_ITEMS_HEADEND,
            ),
            publish: crate::publish_queue::PublishQueueLimits::for_profile(profile),
            pending: transmux::segmenter::PendingLimits::for_profile(profile),
            ts: transmux::TsHlsTimings::for_profile(profile),
            trunk: crate::trunk::TrunkLimits::for_profile(profile),
            leader_duration_history: profile.select(
                SEGMENTER_LEADER_DURATION_HISTORY_EMBEDDED,
                SEGMENTER_LEADER_DURATION_HISTORY_DEVICE,
                SEGMENTER_LEADER_DURATION_HISTORY_SERVER,
                SEGMENTER_LEADER_DURATION_HISTORY_HEADEND,
            ),
        }
    }

    /// Replace [`Self::idr_hold_max_bytes`].
    #[must_use]
    pub const fn with_idr_hold_max_bytes(mut self, idr_hold_max_bytes: usize) -> Self {
        self.idr_hold_max_bytes = idr_hold_max_bytes;
        self
    }

    /// Replace [`Self::start_gate_max_video_dropped`].
    #[must_use]
    pub const fn with_start_gate_max_video_dropped(
        mut self,
        start_gate_max_video_dropped: u64,
    ) -> Self {
        self.start_gate_max_video_dropped = start_gate_max_video_dropped;
        self
    }

    /// Replace [`Self::caption_scan_window`].
    #[must_use]
    pub const fn with_caption_scan_window(
        mut self,
        caption_scan_window: core::time::Duration,
    ) -> Self {
        self.caption_scan_window = caption_scan_window;
        self
    }

    /// Replace [`Self::pump_batch_items`].
    #[must_use]
    pub const fn with_pump_batch_items(
        mut self,
        pump_batch_items: core::num::NonZeroUsize,
    ) -> Self {
        self.pump_batch_items = pump_batch_items;
        self
    }

    /// Replace [`Self::publish`].
    #[must_use]
    pub const fn with_publish(mut self, publish: crate::publish_queue::PublishQueueLimits) -> Self {
        self.publish = publish;
        self
    }

    /// Replace [`Self::pending`].
    #[must_use]
    pub const fn with_pending(mut self, pending: transmux::segmenter::PendingLimits) -> Self {
        self.pending = pending;
        self
    }

    /// Replace [`Self::ts`].
    #[must_use]
    pub const fn with_ts(mut self, ts: transmux::TsHlsTimings) -> Self {
        self.ts = ts;
        self
    }

    /// Replace `ts.max_pcr_fill`, the largest PCR gap a TS-HLS segment fills.
    #[must_use]
    pub const fn with_ts_max_pcr_fill(mut self, ts_max_pcr_fill: core::time::Duration) -> Self {
        self.ts.max_pcr_fill = ts_max_pcr_fill;
        self
    }

    /// Replace `ts.catch_up_hold`, how long a TS-HLS cut waits for lagging audio.
    #[must_use]
    pub const fn with_ts_catch_up_hold(mut self, ts_catch_up_hold: core::time::Duration) -> Self {
        self.ts.catch_up_hold = ts_catch_up_hold;
        self
    }

    /// Replace [`Self::trunk`].
    #[must_use]
    pub const fn with_trunk(mut self, trunk: crate::trunk::TrunkLimits) -> Self {
        self.trunk = trunk;
        self
    }

    /// Replace [`Self::leader_duration_history`].
    #[must_use]
    pub const fn with_leader_duration_history(mut self, leader_duration_history: usize) -> Self {
        self.leader_duration_history = leader_duration_history;
        self
    }
}

#[cfg(test)]
mod segmenter_limits_presets {
    use super::*;
    use broadcast_core::Profile;

    #[test]
    fn every_field_is_its_named_constant() {
        {
            let limits = SegmenterLimits::for_profile(Profile::Embedded);
            assert_eq!(
                limits.idr_hold_max_bytes, SEGMENTER_IDR_HOLD_MAX_BYTES,
                "idr_hold_max_bytes"
            );
            assert_eq!(
                limits.start_gate_max_video_dropped,
                SEGMENTER_START_GATE_MAX_VIDEO_DROPPED_EMBEDDED,
                "start_gate_max_video_dropped"
            );
            assert_eq!(
                limits.caption_scan_window, SEGMENTER_CAPTION_SCAN_WINDOW,
                "caption_scan_window"
            );
            assert_eq!(
                limits.pump_batch_items, SEGMENTER_PUMP_BATCH_ITEMS_EMBEDDED,
                "pump_batch_items"
            );
            assert_eq!(
                limits.publish,
                crate::publish_queue::PublishQueueLimits::for_profile(Profile::Embedded),
                "publish"
            );
            assert_eq!(
                limits.pending,
                transmux::segmenter::PendingLimits::for_profile(Profile::Embedded),
                "pending"
            );
            assert_eq!(
                limits.ts.max_pcr_fill,
                transmux::TsHlsTimings::for_profile(Profile::Embedded).max_pcr_fill,
                "ts_max_pcr_fill"
            );
            assert_eq!(
                limits.ts.catch_up_hold,
                transmux::TsHlsTimings::for_profile(Profile::Embedded).catch_up_hold,
                "ts_catch_up_hold"
            );
            assert_eq!(
                limits.trunk,
                crate::trunk::TrunkLimits::for_profile(Profile::Embedded),
                "trunk"
            );
            assert_eq!(
                limits.leader_duration_history, SEGMENTER_LEADER_DURATION_HISTORY_EMBEDDED,
                "leader_duration_history"
            );
        }
        {
            let limits = SegmenterLimits::for_profile(Profile::Device);
            assert_eq!(
                limits.idr_hold_max_bytes, SEGMENTER_IDR_HOLD_MAX_BYTES,
                "idr_hold_max_bytes"
            );
            assert_eq!(
                limits.start_gate_max_video_dropped, SEGMENTER_START_GATE_MAX_VIDEO_DROPPED_DEVICE,
                "start_gate_max_video_dropped"
            );
            assert_eq!(
                limits.caption_scan_window, SEGMENTER_CAPTION_SCAN_WINDOW,
                "caption_scan_window"
            );
            assert_eq!(
                limits.pump_batch_items, SEGMENTER_PUMP_BATCH_ITEMS_DEVICE,
                "pump_batch_items"
            );
            assert_eq!(
                limits.publish,
                crate::publish_queue::PublishQueueLimits::for_profile(Profile::Device),
                "publish"
            );
            assert_eq!(
                limits.pending,
                transmux::segmenter::PendingLimits::for_profile(Profile::Device),
                "pending"
            );
            assert_eq!(
                limits.ts.max_pcr_fill,
                transmux::TsHlsTimings::for_profile(Profile::Device).max_pcr_fill,
                "ts_max_pcr_fill"
            );
            assert_eq!(
                limits.ts.catch_up_hold,
                transmux::TsHlsTimings::for_profile(Profile::Device).catch_up_hold,
                "ts_catch_up_hold"
            );
            assert_eq!(
                limits.trunk,
                crate::trunk::TrunkLimits::for_profile(Profile::Device),
                "trunk"
            );
            assert_eq!(
                limits.leader_duration_history, SEGMENTER_LEADER_DURATION_HISTORY_DEVICE,
                "leader_duration_history"
            );
        }
        {
            let limits = SegmenterLimits::for_profile(Profile::Server);
            assert_eq!(
                limits.idr_hold_max_bytes, SEGMENTER_IDR_HOLD_MAX_BYTES,
                "idr_hold_max_bytes"
            );
            assert_eq!(
                limits.start_gate_max_video_dropped, SEGMENTER_START_GATE_MAX_VIDEO_DROPPED_SERVER,
                "start_gate_max_video_dropped"
            );
            assert_eq!(
                limits.caption_scan_window, SEGMENTER_CAPTION_SCAN_WINDOW,
                "caption_scan_window"
            );
            assert_eq!(
                limits.pump_batch_items, SEGMENTER_PUMP_BATCH_ITEMS_SERVER,
                "pump_batch_items"
            );
            assert_eq!(
                limits.publish,
                crate::publish_queue::PublishQueueLimits::for_profile(Profile::Server),
                "publish"
            );
            assert_eq!(
                limits.pending,
                transmux::segmenter::PendingLimits::for_profile(Profile::Server),
                "pending"
            );
            assert_eq!(
                limits.ts.max_pcr_fill,
                transmux::TsHlsTimings::for_profile(Profile::Server).max_pcr_fill,
                "ts_max_pcr_fill"
            );
            assert_eq!(
                limits.ts.catch_up_hold,
                transmux::TsHlsTimings::for_profile(Profile::Server).catch_up_hold,
                "ts_catch_up_hold"
            );
            assert_eq!(
                limits.trunk,
                crate::trunk::TrunkLimits::for_profile(Profile::Server),
                "trunk"
            );
            assert_eq!(
                limits.leader_duration_history, SEGMENTER_LEADER_DURATION_HISTORY_SERVER,
                "leader_duration_history"
            );
        }
        {
            let limits = SegmenterLimits::for_profile(Profile::Headend);
            assert_eq!(
                limits.idr_hold_max_bytes, SEGMENTER_IDR_HOLD_MAX_BYTES,
                "idr_hold_max_bytes"
            );
            assert_eq!(
                limits.start_gate_max_video_dropped, SEGMENTER_START_GATE_MAX_VIDEO_DROPPED_HEADEND,
                "start_gate_max_video_dropped"
            );
            assert_eq!(
                limits.caption_scan_window, SEGMENTER_CAPTION_SCAN_WINDOW,
                "caption_scan_window"
            );
            assert_eq!(
                limits.pump_batch_items, SEGMENTER_PUMP_BATCH_ITEMS_HEADEND,
                "pump_batch_items"
            );
            assert_eq!(
                limits.publish,
                crate::publish_queue::PublishQueueLimits::for_profile(Profile::Headend),
                "publish"
            );
            assert_eq!(
                limits.pending,
                transmux::segmenter::PendingLimits::for_profile(Profile::Headend),
                "pending"
            );
            assert_eq!(
                limits.ts.max_pcr_fill,
                transmux::TsHlsTimings::for_profile(Profile::Headend).max_pcr_fill,
                "ts_max_pcr_fill"
            );
            assert_eq!(
                limits.ts.catch_up_hold,
                transmux::TsHlsTimings::for_profile(Profile::Headend).catch_up_hold,
                "ts_catch_up_hold"
            );
            assert_eq!(
                limits.trunk,
                crate::trunk::TrunkLimits::for_profile(Profile::Headend),
                "trunk"
            );
            assert_eq!(
                limits.leader_duration_history, SEGMENTER_LEADER_DURATION_HISTORY_HEADEND,
                "leader_duration_history"
            );
        }
    }

    #[test]
    fn capacities_grow_with_the_profile() {
        let v = Profile::ALL.map(|p| SegmenterLimits::for_profile(p).idr_hold_max_bytes);
        assert!(
            v.windows(2).all(|w| w[0] <= w[1]),
            "idr_hold_max_bytes: {v:?}"
        );
        let v = Profile::ALL.map(|p| SegmenterLimits::for_profile(p).start_gate_max_video_dropped);
        assert!(
            v.windows(2).all(|w| w[0] <= w[1]),
            "start_gate_max_video_dropped: {v:?}"
        );
        let v = Profile::ALL.map(|p| SegmenterLimits::for_profile(p).pump_batch_items);
        assert!(
            v.windows(2).all(|w| w[0] <= w[1]),
            "pump_batch_items: {v:?}"
        );
        let v = Profile::ALL.map(|p| SegmenterLimits::for_profile(p).leader_duration_history);
        assert!(
            v.windows(2).all(|w| w[0] <= w[1]),
            "leader_duration_history: {v:?}"
        );
    }

    #[test]
    fn each_setter_changes_only_its_field() {
        {
            let base = SegmenterLimits::for_profile(Profile::Server);
            let value = 1;
            let changed = base.with_idr_hold_max_bytes(value);
            assert_eq!(changed.idr_hold_max_bytes, value);
            assert_eq!(
                changed.start_gate_max_video_dropped, base.start_gate_max_video_dropped,
                "start_gate_max_video_dropped"
            );
            assert_eq!(
                changed.caption_scan_window, base.caption_scan_window,
                "caption_scan_window"
            );
            assert_eq!(
                changed.pump_batch_items, base.pump_batch_items,
                "pump_batch_items"
            );
            assert_eq!(changed.publish, base.publish, "publish");
            assert_eq!(changed.pending, base.pending, "pending");
            assert_eq!(
                changed.ts.max_pcr_fill, base.ts.max_pcr_fill,
                "ts_max_pcr_fill"
            );
            assert_eq!(
                changed.ts.catch_up_hold, base.ts.catch_up_hold,
                "ts_catch_up_hold"
            );
            assert_eq!(changed.trunk, base.trunk, "trunk");
            assert_eq!(
                changed.leader_duration_history, base.leader_duration_history,
                "leader_duration_history"
            );
        }
        {
            let base = SegmenterLimits::for_profile(Profile::Server);
            let value = 1;
            let changed = base.with_start_gate_max_video_dropped(value);
            assert_eq!(changed.start_gate_max_video_dropped, value);
            assert_eq!(
                changed.idr_hold_max_bytes, base.idr_hold_max_bytes,
                "idr_hold_max_bytes"
            );
            assert_eq!(
                changed.caption_scan_window, base.caption_scan_window,
                "caption_scan_window"
            );
            assert_eq!(
                changed.pump_batch_items, base.pump_batch_items,
                "pump_batch_items"
            );
            assert_eq!(changed.publish, base.publish, "publish");
            assert_eq!(changed.pending, base.pending, "pending");
            assert_eq!(
                changed.ts.max_pcr_fill, base.ts.max_pcr_fill,
                "ts_max_pcr_fill"
            );
            assert_eq!(
                changed.ts.catch_up_hold, base.ts.catch_up_hold,
                "ts_catch_up_hold"
            );
            assert_eq!(changed.trunk, base.trunk, "trunk");
            assert_eq!(
                changed.leader_duration_history, base.leader_duration_history,
                "leader_duration_history"
            );
        }
        {
            let base = SegmenterLimits::for_profile(Profile::Server);
            let value = core::time::Duration::from_millis(1);
            let changed = base.with_caption_scan_window(value);
            assert_eq!(changed.caption_scan_window, value);
            assert_eq!(
                changed.idr_hold_max_bytes, base.idr_hold_max_bytes,
                "idr_hold_max_bytes"
            );
            assert_eq!(
                changed.start_gate_max_video_dropped, base.start_gate_max_video_dropped,
                "start_gate_max_video_dropped"
            );
            assert_eq!(
                changed.pump_batch_items, base.pump_batch_items,
                "pump_batch_items"
            );
            assert_eq!(changed.publish, base.publish, "publish");
            assert_eq!(changed.pending, base.pending, "pending");
            assert_eq!(
                changed.ts.max_pcr_fill, base.ts.max_pcr_fill,
                "ts_max_pcr_fill"
            );
            assert_eq!(
                changed.ts.catch_up_hold, base.ts.catch_up_hold,
                "ts_catch_up_hold"
            );
            assert_eq!(changed.trunk, base.trunk, "trunk");
            assert_eq!(
                changed.leader_duration_history, base.leader_duration_history,
                "leader_duration_history"
            );
        }
        {
            let base = SegmenterLimits::for_profile(Profile::Server);
            let value = crate::preset_units::non_zero(1);
            let changed = base.with_pump_batch_items(value);
            assert_eq!(changed.pump_batch_items, value);
            assert_eq!(
                changed.idr_hold_max_bytes, base.idr_hold_max_bytes,
                "idr_hold_max_bytes"
            );
            assert_eq!(
                changed.start_gate_max_video_dropped, base.start_gate_max_video_dropped,
                "start_gate_max_video_dropped"
            );
            assert_eq!(
                changed.caption_scan_window, base.caption_scan_window,
                "caption_scan_window"
            );
            assert_eq!(changed.publish, base.publish, "publish");
            assert_eq!(changed.pending, base.pending, "pending");
            assert_eq!(
                changed.ts.max_pcr_fill, base.ts.max_pcr_fill,
                "ts_max_pcr_fill"
            );
            assert_eq!(
                changed.ts.catch_up_hold, base.ts.catch_up_hold,
                "ts_catch_up_hold"
            );
            assert_eq!(changed.trunk, base.trunk, "trunk");
            assert_eq!(
                changed.leader_duration_history, base.leader_duration_history,
                "leader_duration_history"
            );
        }
        {
            let base = SegmenterLimits::for_profile(Profile::Server);
            let value = crate::publish_queue::PublishQueueLimits::for_profile(Profile::Embedded);
            let changed = base.with_publish(value);
            assert_eq!(changed.publish, value);
            assert_eq!(
                changed.idr_hold_max_bytes, base.idr_hold_max_bytes,
                "idr_hold_max_bytes"
            );
            assert_eq!(
                changed.start_gate_max_video_dropped, base.start_gate_max_video_dropped,
                "start_gate_max_video_dropped"
            );
            assert_eq!(
                changed.caption_scan_window, base.caption_scan_window,
                "caption_scan_window"
            );
            assert_eq!(
                changed.pump_batch_items, base.pump_batch_items,
                "pump_batch_items"
            );
            assert_eq!(changed.pending, base.pending, "pending");
            assert_eq!(
                changed.ts.max_pcr_fill, base.ts.max_pcr_fill,
                "ts_max_pcr_fill"
            );
            assert_eq!(
                changed.ts.catch_up_hold, base.ts.catch_up_hold,
                "ts_catch_up_hold"
            );
            assert_eq!(changed.trunk, base.trunk, "trunk");
            assert_eq!(
                changed.leader_duration_history, base.leader_duration_history,
                "leader_duration_history"
            );
        }
        {
            let base = SegmenterLimits::for_profile(Profile::Server);
            let value = transmux::segmenter::PendingLimits::for_profile(Profile::Embedded);
            let changed = base.with_pending(value);
            assert_eq!(changed.pending, value);
            assert_eq!(
                changed.idr_hold_max_bytes, base.idr_hold_max_bytes,
                "idr_hold_max_bytes"
            );
            assert_eq!(
                changed.start_gate_max_video_dropped, base.start_gate_max_video_dropped,
                "start_gate_max_video_dropped"
            );
            assert_eq!(
                changed.caption_scan_window, base.caption_scan_window,
                "caption_scan_window"
            );
            assert_eq!(
                changed.pump_batch_items, base.pump_batch_items,
                "pump_batch_items"
            );
            assert_eq!(changed.publish, base.publish, "publish");
            assert_eq!(
                changed.ts.max_pcr_fill, base.ts.max_pcr_fill,
                "ts_max_pcr_fill"
            );
            assert_eq!(
                changed.ts.catch_up_hold, base.ts.catch_up_hold,
                "ts_catch_up_hold"
            );
            assert_eq!(changed.trunk, base.trunk, "trunk");
            assert_eq!(
                changed.leader_duration_history, base.leader_duration_history,
                "leader_duration_history"
            );
        }
        {
            let base = SegmenterLimits::for_profile(Profile::Server);
            let value = core::time::Duration::from_millis(1);
            let changed = base.with_ts_max_pcr_fill(value);
            assert_eq!(changed.ts.max_pcr_fill, value);
            assert_eq!(
                changed.idr_hold_max_bytes, base.idr_hold_max_bytes,
                "idr_hold_max_bytes"
            );
            assert_eq!(
                changed.start_gate_max_video_dropped, base.start_gate_max_video_dropped,
                "start_gate_max_video_dropped"
            );
            assert_eq!(
                changed.caption_scan_window, base.caption_scan_window,
                "caption_scan_window"
            );
            assert_eq!(
                changed.pump_batch_items, base.pump_batch_items,
                "pump_batch_items"
            );
            assert_eq!(changed.publish, base.publish, "publish");
            assert_eq!(changed.pending, base.pending, "pending");
            assert_eq!(
                changed.ts.catch_up_hold, base.ts.catch_up_hold,
                "ts_catch_up_hold"
            );
            assert_eq!(changed.trunk, base.trunk, "trunk");
            assert_eq!(
                changed.leader_duration_history, base.leader_duration_history,
                "leader_duration_history"
            );
        }
        {
            let base = SegmenterLimits::for_profile(Profile::Server);
            let value = core::time::Duration::from_millis(1);
            let changed = base.with_ts_catch_up_hold(value);
            assert_eq!(changed.ts.catch_up_hold, value);
            assert_eq!(
                changed.idr_hold_max_bytes, base.idr_hold_max_bytes,
                "idr_hold_max_bytes"
            );
            assert_eq!(
                changed.start_gate_max_video_dropped, base.start_gate_max_video_dropped,
                "start_gate_max_video_dropped"
            );
            assert_eq!(
                changed.caption_scan_window, base.caption_scan_window,
                "caption_scan_window"
            );
            assert_eq!(
                changed.pump_batch_items, base.pump_batch_items,
                "pump_batch_items"
            );
            assert_eq!(changed.publish, base.publish, "publish");
            assert_eq!(changed.pending, base.pending, "pending");
            assert_eq!(
                changed.ts.max_pcr_fill, base.ts.max_pcr_fill,
                "ts_max_pcr_fill"
            );
            assert_eq!(changed.trunk, base.trunk, "trunk");
            assert_eq!(
                changed.leader_duration_history, base.leader_duration_history,
                "leader_duration_history"
            );
        }
        {
            let base = SegmenterLimits::for_profile(Profile::Server);
            let value = crate::trunk::TrunkLimits::for_profile(Profile::Embedded);
            let changed = base.with_trunk(value);
            assert_eq!(changed.trunk, value);
            assert_eq!(
                changed.idr_hold_max_bytes, base.idr_hold_max_bytes,
                "idr_hold_max_bytes"
            );
            assert_eq!(
                changed.start_gate_max_video_dropped, base.start_gate_max_video_dropped,
                "start_gate_max_video_dropped"
            );
            assert_eq!(
                changed.caption_scan_window, base.caption_scan_window,
                "caption_scan_window"
            );
            assert_eq!(
                changed.pump_batch_items, base.pump_batch_items,
                "pump_batch_items"
            );
            assert_eq!(changed.publish, base.publish, "publish");
            assert_eq!(changed.pending, base.pending, "pending");
            assert_eq!(
                changed.ts.max_pcr_fill, base.ts.max_pcr_fill,
                "ts_max_pcr_fill"
            );
            assert_eq!(
                changed.ts.catch_up_hold, base.ts.catch_up_hold,
                "ts_catch_up_hold"
            );
            assert_eq!(
                changed.leader_duration_history, base.leader_duration_history,
                "leader_duration_history"
            );
        }
        {
            let base = SegmenterLimits::for_profile(Profile::Server);
            let value = 1;
            let changed = base.with_leader_duration_history(value);
            assert_eq!(changed.leader_duration_history, value);
            assert_eq!(
                changed.idr_hold_max_bytes, base.idr_hold_max_bytes,
                "idr_hold_max_bytes"
            );
            assert_eq!(
                changed.start_gate_max_video_dropped, base.start_gate_max_video_dropped,
                "start_gate_max_video_dropped"
            );
            assert_eq!(
                changed.caption_scan_window, base.caption_scan_window,
                "caption_scan_window"
            );
            assert_eq!(
                changed.pump_batch_items, base.pump_batch_items,
                "pump_batch_items"
            );
            assert_eq!(changed.publish, base.publish, "publish");
            assert_eq!(changed.pending, base.pending, "pending");
            assert_eq!(
                changed.ts.max_pcr_fill, base.ts.max_pcr_fill,
                "ts_max_pcr_fill"
            );
            assert_eq!(
                changed.ts.catch_up_hold, base.ts.catch_up_hold,
                "ts_catch_up_hold"
            );
            assert_eq!(changed.trunk, base.trunk, "trunk");
        }
    }
}
