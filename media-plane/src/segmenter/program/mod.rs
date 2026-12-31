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

mod clock;

use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};
use std::sync::Arc;
use std::time::Duration;

use broadcast_core::stage;

use broadcast_common::clock33::PTS_TIMESCALE;
use broadcast_core::damage::{Damage, DamageKind, Severity};
use broadcast_core::ids::TrackId;
use broadcast_core::timescale::{Rounding, Timescale, rescale, rescale_i64, rescale_u64};
use broadcast_core::units::MILLIS_PER_SEC;

use crate::ingress::ProgramId;
use crate::publish_queue::{PendingPublish, PublishQueueLimits, drain_publish_queue, part_entry};
use crate::trunk::{SampleCursor, SampleCursorItem, SegmentEntry, SegmentWriter, Trunk};
use broadcast_common::bcp47_language;
use dvb_si::descriptors::atsc_caption_service::AtscCaptionService;
use transmux::Container;
use transmux::ll_hls::{LlHlsSegmenter, PartInfo};
use transmux::pipeline::{CodecConfig, Sample, TrackSpec};
use transmux::ts_hls::StreamingTsHlsSegmenter;
use transmux::{CaptionDetector, DetectedCaption, declared_caption_services};

use crate::ids::SegmentSeq;
use crate::segmenter::audio::AudioFollower;

use crate::segmenter::audio::{LeaderDurations, leader_tracks};
use crate::segmenter::subtitle::{LeaderPart, SubtitleFollower};
use crate::segmenter::timeline::SegmentTimeline;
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
    /// How long the track that times the segments of a
    /// [`SegmenterConfig::live_multiplex`] may deliver nothing, while another
    /// track is further ahead of it than this delivery has had it, before
    /// LL-HLS parts are cut without it. Chosen at or above a client's
    /// PART-HOLD-BACK, at least three part targets (RFC 8216bis section
    /// 4.4.3.8; `private/specs-verified/hls/ietf/rfc8216bis-low-latency.md`).
    pub anchor_wait: Duration,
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
    /// The source delivers its tracks together as they are made (a live
    /// multiplex), so a track that delivers nothing while another goes on has
    /// lost its media: LL-HLS parts are then cut without it after
    /// [`SegmenterLimits::anchor_wait`]. Off for a source that delivers each
    /// track in pieces of its own, where a silent track may only come later
    /// and is waited for.
    pub live_multiplex: bool,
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
            live_multiplex: false,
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
    /// Sets [`Self::live_multiplex`].
    pub fn with_live_multiplex(mut self, v: bool) -> Self {
        self.live_multiplex = v;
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
    Fmp4(Box<LlHlsSegmenter>),
    Ts(Box<StreamingTsHlsSegmenter>),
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
            AnySegmenter::Fmp4(seg) => broadcast_core::stage::Stage::feed(
                &mut **seg,
                input,
                broadcast_core::stage::Instant::ZERO,
            ),
            AnySegmenter::Ts(seg) => broadcast_core::stage::Stage::feed(
                &mut **seg,
                input,
                broadcast_core::stage::Instant::ZERO,
            ),
        }
    }

    fn push(&mut self, track_id: TrackId, sample: Sample) -> transmux::Result<()> {
        match self {
            AnySegmenter::Fmp4(seg) => seg.push(track_id, sample),
            AnySegmenter::Ts(seg) => broadcast_core::stage::Stage::feed(
                &mut **seg,
                transmux::mux_stage::MuxInput::Sample {
                    track: track_id,
                    sample,
                },
                broadcast_core::stage::Instant::ZERO,
            ),
        }
    }

    fn leave_gap(&mut self, track_id: TrackId, ticks: u64) -> transmux::Result<()> {
        match self {
            AnySegmenter::Fmp4(seg) => seg.leave_gap(track_id, ticks),
            AnySegmenter::Ts(seg) => seg.leave_gap(track_id, ticks),
        }
    }

    fn ll_hls(&mut self) -> Option<&mut LlHlsSegmenter> {
        match self {
            AnySegmenter::Fmp4(seg) => Some(seg),
            AnySegmenter::Ts(_) => None,
        }
    }

    fn set_start_decode_time(&mut self, track_id: TrackId, base: u64) -> transmux::Result<()> {
        match self {
            AnySegmenter::Fmp4(seg) => seg.set_start_decode_time(track_id, base),
            AnySegmenter::Ts(seg) => seg.set_start_decode_time(track_id, base),
        }
    }

    /// The number of the segment being filled.
    fn open_segment(&self) -> u32 {
        match self {
            AnySegmenter::Fmp4(seg) => seg.next_sequence_numbers().1,
            AnySegmenter::Ts(seg) => u32::try_from(seg.open_sequence())
                .unwrap_or(u32::MAX)
                .saturating_add(1),
        }
    }

    fn part_target(&self) -> Option<Duration> {
        match self {
            AnySegmenter::Fmp4(seg) => Some(seg.part_target()),
            AnySegmenter::Ts(_) => None,
        }
    }

    /// Finalize any trailing buffered partial segment — `LlHlsSegmenter::flush`
    /// for fMP4, `StreamingTsHlsSegmenter::finish` for classic TS (same job,
    /// different name: see that method's own doc for why it is not named
    /// `flush` there).
    fn finish(&mut self) -> transmux::Result<()> {
        match self {
            AnySegmenter::Fmp4(seg) => seg.flush(),
            AnySegmenter::Ts(seg) => broadcast_core::stage::Stage::finish(&mut **seg),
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

    fn take_ready_part_cuts(&mut self) -> Vec<LeaderPart> {
        match self {
            AnySegmenter::Fmp4(seg) => leader_parts(seg),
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
                while let Some(item) = broadcast_core::stage::Stage::poll(&mut **seg) {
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

    /// Take the tracks that are not in `keep` out of a running TS-HLS
    /// segmenter. Returns whether there was one.
    fn retain_tracks(&mut self, keep: &[TrackSpec]) -> bool {
        let AnySegmenter::Ts(seg) = self else {
            return false;
        };
        let gone: Vec<TrackId> = seg
            .tracks()
            .map(|t| t.track_id)
            .filter(|id| !keep.iter().any(|k| k.track_id == *id))
            .collect();
        for track_id in &gone {
            if let Err(e) = seg.remove_track(*track_id) {
                tracing::warn!(error = %e, %track_id, "TS-HLS segmenter kept a removed track");
            }
        }
        !gone.is_empty()
    }

    fn has_video(&self) -> bool {
        match self {
            AnySegmenter::Fmp4(_) => false,
            AnySegmenter::Ts(seg) => seg.tracks().any(|t| t.config.is_video()),
        }
    }

    fn awaits_video(&self) -> bool {
        match self {
            AnySegmenter::Fmp4(_) => false,
            AnySegmenter::Ts(seg) => seg.awaits_video(),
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

fn build_fmp4_segmenter(
    config: &SegmenterConfig,
    muxable: Vec<TrackSpec>,
    resume: transmux::ll_hls::Resume,
) -> transmux::Result<LlHlsSegmenter> {
    LlHlsSegmenter::with_part_target_resuming(
        muxable,
        transmux::VIDEO_CLOCK_TIMESCALE,
        config.target_duration,
        config.part_target,
        resume,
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

/// One program's segmenting state: a [`SampleCursor`] on its driver-minted
/// [`Trunk`], an [`LlHlsSegmenter`] fed from it, and the *same* `Trunk`'s own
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
    playlist: SegmentTimeline,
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
    /// The source said that its timeline breaks: the next sample of the leading
    /// track opens the new one, whatever its time.
    reported_break: bool,
    /// Set when a track change re-armed [`Self::start_gate_open`] mid-stream:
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
    /// The segments with time that the leading track had no media for.
    without_media: BTreeMap<u32, Duration>,
    /// The segments after which the source's clock is this much earlier than
    /// [`Self::anchor`] says, 90 kHz: the anchor was taken after a gap that has
    /// been left out since.
    anchor_moves: BTreeMap<u32, i64>,
    /// When a sample of the track that times the segments last arrived.
    anchor_seen: Option<stage::Instant>,
    /// Samples of the track that times the segments from the one that came
    /// back after a gap, while the other tracks have not come that far.
    returning: Vec<Waiting>,
    /// Samples that share the segments of the leading track and come from
    /// behind a break that it has not come to: they belong behind it.
    ahead: Vec<Waiting>,
    /// The last sample segmented of this track lasts longer than a part: the
    /// ticks, of the timescale it is segmented in, that the parts do not
    /// count for it, until the track's next sample.
    held_over: Option<(TrackId, u64, i64)>,
    /// [`Self::lag_us`] when the first segment was queued.
    usual_lag_us: Option<i128>,
    heard: BTreeMap<TrackId, Heard>,
    /// Each segment's earliest presentation time among the leading track's
    /// samples, on the source's 90 kHz clock: the segment's start on the source
    /// clock that [`SegmentWriter::note_segment_start`] reports for it.
    segment_earliest_pts: BTreeMap<u32, u64>,
    /// Where every sample goes on the programme's own timeline, which the
    /// segmenter and the renditions that follow it all count in.
    clock: clock::ProgramClock,
    /// Set when the segmenter was built anew: each track then starts as far
    /// from the others as the programme's timeline has it.
    rebase: Rebase,
    /// The samples behind one whose times stepped, in the order they came:
    /// that one waits for the next of its track, which says where it goes.
    stepped: VecDeque<Waiting>,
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
    /// Sound that came before the picture the start gate opens on and is
    /// timed after it, with its time in microseconds: a multiplex sends a
    /// picture ahead of the time it is decoded at.
    gate_tail: VecDeque<(TrackId, Sample, i128)>,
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

fn left_out(what: &'static str) -> Damage {
    Damage::new(DamageKind::MediaUnitDropped, Severity::Degraded, what)
}

/// When a track had samples lately.
struct Heard {
    last: stage::Instant,
    /// Its last silence of more than a part target, and when that ended.
    silence: clock::Silence,
    ended: stage::Instant,
    /// Its times stepped over that one.
    stepped: bool,
}

impl Heard {
    fn at(now: stage::Instant) -> Self {
        Self {
            last: now,
            silence: clock::Silence::default(),
            ended: now,
            stepped: false,
        }
    }
}

/// A sample on its way to the segmenter.
struct Waiting {
    track_id: TrackId,
    sample: Sample,
    /// Where the clock puts it; `stepped` until its track has had another.
    place: clock::Placed,
    /// Where the programme was before it.
    reached: Option<i128>,
    /// The clock places its track.
    clocked: bool,
    /// The ticks it lasts beyond a part, which are time without its track's
    /// media.
    holds: u32,
    /// The time for which its track had nothing, when it came just after it.
    quiet: Duration,
    /// For how many ticks its track had nothing behind the break that `broke`
    /// states, while another one was back.
    alone_after: i64,
    /// Its times stepped and the step is taken out of the timeline: the time
    /// for which the source had nothing before it.
    broke: Option<Duration>,
}

impl Waiting {
    /// The hole of the break before it.
    fn outage(&self) -> Option<Duration> {
        self.broke.filter(|hole| !hole.is_zero())
    }

    /// Where its track goes on behind the gap before it, in its ticks on the
    /// programme's timeline: before what it had not behind a break.
    fn goes_on(&self) -> Option<i64> {
        let at = self.dts()?.saturating_sub(self.place.shift);
        Some(at.saturating_sub(self.alone_after))
    }

    fn dts(&self) -> Option<i64> {
        self.sample.timing.and_then(|t| t.dts())
    }
}

/// Where the segmenter starts on the programme's timeline, and which of its
/// tracks have started.
struct Rebase {
    /// The decode time the segmenter starts at.
    start_ns: u64,
    /// The programme's time that this is, in microseconds, once known.
    zero_us: Option<i128>,
    placed: BTreeSet<TrackId>,
    /// The first samples of a transport-stream programme, kept until every
    /// track has shown where it starts: sound from before the first picture
    /// is served there, before it, as a multiplex carries it.
    starting: Vec<Waiting>,
    /// The tracks the segmenter had at its first sample. One that comes later
    /// is placed by the segmenter's own rule for a track that joins.
    built: Option<BTreeSet<TrackId>>,
}

impl Rebase {
    fn at(start_ns: u64) -> Self {
        Self {
            start_ns,
            zero_us: None,
            placed: BTreeSet::new(),
            starting: Vec::new(),
            built: None,
        }
    }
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

/// The start on the source clock of the segment whose start is `timeline_ns`
/// on this segmenter's internal timeline, by [`MediaAnchor`]: the anchor plus
/// the decode time elapsed since it. Used where no sample of the segment was
/// seen to take the earliest presentation time from.
fn anchor_segment_start(anchor: MediaAnchor, timeline_ns: u64) -> u64 {
    let delta_ns = timeline_ns.saturating_sub(anchor.timeline_ns);
    let delta_90k = rescale_u64(delta_ns, Timescale::NANOS, PTS_TIMESCALE, Rounding::Floor);
    anchor.source_90k.saturating_add(delta_90k)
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

    fn drain_damage(&mut self, events: &mut Vec<SegmenterEvent>) {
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
    }

    fn apply_published_track_change(
        &mut self,
        program: ProgramId,
        trunk: &Trunk,
        events: &mut Vec<SegmenterEvent>,
        siblings: &dyn SiblingTrunks,
        generation: u64,
        tracks: Arc<[TrackSpec]>,
        now: stage::Instant,
    ) {
        if generation > self.track_generation {
            // A transport-stream segmenter takes a track that joins as it is: a sample that
            // waits to learn whether its step is a gap goes on waiting, so that the track
            // which joins is put beside where its track then is.
            let stays = |id: TrackId| tracks.iter().any(|t| t.track_id == id);
            let waits_on = matches!(self.seg, AnySegmenter::Ts(_))
                && self.stepped.iter().all(|w| stays(w.track_id));
            if !waits_on {
                self.release_stepped();
            }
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
            self.learn_tracks();
            self.caption_detectors.clear();
        }
    }

    fn start_gate(
        &mut self,
        program: ProgramId,
        events: &mut Vec<SegmenterEvent>,
        track_id: TrackId,
        sample: Sample,
    ) -> Option<Sample> {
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
                && self.start_gate_video_dropped >= self.config.limits.start_gate_max_video_dropped;
            if valve {
                tracing::warn!(
                    program = program.get(),
                    dropped = self.start_gate_dropped,
                    "start gate: no video sync sample after {} video samples; \
                 opening the gate on a non-sync sample",
                    self.config.limits.start_gate_max_video_dropped
                );
            } else if !opens_gate {
                self.keep_gate_tail(is_video_sample, track_id, &sample);
                // The TS segmenter drops what comes before the key frame of a
                // new video itself, and reads the source's clock in it.
                let passes_on =
                    self.gate_video_only && matches!(self.config.container, Container::MpegTs);
                let mut passed = None;
                if !(passes_on && is_video_sample) {
                    self.clock.dropped(track_id, &sample);
                }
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
                    if passes_on {
                        passed = Some(sample);
                    } else if self.idr_wait_applies() && self.config.ts_idr_fallback.falls_back() {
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
                            let opens_at = self
                                .idr_hold
                                .front()
                                .and_then(|(id, held)| self.decoded_at_us(*id, held));
                            self.gate_tail
                                .retain(|kept| opens_at.is_some_and(|at| kept.2 >= at));
                            for (held_track, held) in std::mem::take(&mut self.idr_hold) {
                                self.keep_time(held_track, held);
                                self.release_gate_tail();
                            }
                        }
                    }
                } else if self.idr_wait_applies() && self.config.ts_idr_fallback.falls_back() {
                    self.hold_for_fallback(false, track_id, sample);
                }
                return passed;
            }
            let opens_at = self.decoded_at_us(track_id, &sample);
            self.gate_tail
                .retain(|kept| opens_at.is_some_and(|at| kept.2 >= at));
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
        Some(sample)
    }

    fn rearm_start_gate(&mut self, video_only: bool) {
        self.start_gate_open = false;
        self.start_gate_dropped = 0;
        self.start_gate_video_dropped = 0;
        self.start_gate_opened_logged = false;
        self.gate_tail.clear();
        self.gate_video_only = video_only;
        self.idr_wait = transmux::IdrWait::new(self.idr_wait.bound());
        self.idr_hold.clear();
        self.idr_hold_bytes = 0;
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
        if self.rebase.placed.is_empty() {
            self.rebase.start_ns = start_ns;
        }
        self.playlist.start_at(start);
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
                let first = transmux::ll_hls::Resume::numbered(next_seq.value(), next_seq.value());
                match build_fmp4_segmenter(&config, muxable, first) {
                    Ok(seg) => AnySegmenter::Fmp4(Box::new(seg)),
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
                    Ok(seg) => {
                        AnySegmenter::Ts(Box::new(seg.with_cut_policy(config.ts_cut_policy)))
                    }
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
            playlist: SegmentTimeline::default(),
            track_generation,
            published_tracks,
            reported_break: false,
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
            gate_tail: VecDeque::new(),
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
            without_media: BTreeMap::new(),
            anchor_moves: BTreeMap::new(),
            anchor_seen: None,
            returning: Vec::new(),
            ahead: Vec::new(),
            held_over: None,
            usual_lag_us: None,
            heard: BTreeMap::new(),
            segment_earliest_pts: BTreeMap::new(),
            clock: clock::ProgramClock::default(),
            rebase: Rebase::at(0),
            stepped: VecDeque::new(),
            ingest_origin: now,
        };
        ps.timeline.on_tracks(&ps.published_tracks);
        ps.learn_tracks();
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
                self.apply_published_track_change(
                    program, trunk, events, siblings, generation, tracks, now,
                );
            } else if let SampleCursorItem::Timed { track_id, sample } = item {
                if self.gap.is_some() {
                    continue;
                }
                let subtitles = |f: &&mut SubtitleFollower| f.source_track_id == track_id;
                if self.subtitle_followers.iter_mut().any(|f| subtitles(&f)) {
                    let mut sample = sample;
                    let shift = self.shift_with_lead(track_id);
                    if let Some(timing) = &mut sample.timing {
                        timing.shift(shift.saturating_neg());
                    }
                    for follower in self.subtitle_followers.iter_mut().filter(subtitles) {
                        follower.push(&sample);
                    }
                    continue;
                }
                if self.times(track_id) {
                    self.anchor_seen = Some(now);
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
                let Some(sample) = self.start_gate(program, events, track_id, sample) else {
                    continue;
                };
                self.keep_time(track_id, sample);
                self.release_gate_tail();
                if self.timeline_reanchor_pending {
                    self.timeline_reanchor_pending = false;
                    events.push(SegmenterEvent::Damage(broadcast_core::damage::Damage::new(
                        broadcast_core::damage::DamageKind::TimelineRepaired,
                        broadcast_core::damage::Severity::Informational,
                        "segmenter timeline",
                    )));
                }
            } else if matches!(item, SampleCursorItem::Discontinuity) {
                self.reported_break = true;
                self.clock.break_reported();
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
        self.lead_while_the_anchor_is_silent();
        self.drain_damage(events);
        self.publish_part_target(events);
        let counts = self.publish_ready(now);
        self.parts_produced += counts.0;
        self.segments_produced += counts.1;
        counts
    }

    /// Parts are cut without the track that times the segments when it has
    /// delivered nothing for [`SegmenterLimits::anchor_wait`] and another
    /// track is ahead of it by a part target more than this delivery has had
    /// it: a track that only comes later than the others, as its delivery
    /// has it, is not taken for a silent one.
    fn lead_while_the_anchor_is_silent(&mut self) {
        let leads = self.config.live_multiplex && self.gap.is_none();
        let Some(seen) = self.anchor_seen.filter(|_| leads) else {
            return;
        };
        if self.now.saturating_duration_since(seen) < self.config.limits.anchor_wait {
            return;
        }
        let Some(track_id) = self.timed_by().map(|t| t.track_id) else {
            return;
        };
        let part_us = i128::try_from(self.config.part_target.as_micros()).unwrap_or(i128::MAX);
        let Some(until) = self.clock.others_ahead_of(track_id, part_us) else {
            return;
        };
        let until = self.in_declared_ticks(track_id, until);
        if let Some(seg) = self.seg.ll_hls()
            && let Err(e) = seg.lead_without_anchor(until)
        {
            tracing::warn!(error = %e, %track_id, "segmenter refused parts without a track");
        }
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
        let timescale = self.spec_of(track_id).map(|t| t.timescale);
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

    fn spec_of(&self, track_id: TrackId) -> Option<&TrackSpec> {
        self.published_tracks
            .iter()
            .find(|t| t.track_id == track_id)
    }

    /// The tracks that the programme's clock places.
    fn clocked_tracks(&self) -> impl Iterator<Item = &TrackSpec> + Clone {
        let clocked =
            |t: &&TrackSpec| t.config.is_video() || t.config.audio_sample_rate().is_some();
        self.published_tracks.iter().filter(clocked)
    }

    /// Whether the track has a rendition of its own.
    fn is_followed(&self, track_id: TrackId) -> bool {
        self.followers.iter().any(|f| f.source_track_id == track_id)
    }

    /// Whether the segments have the durations of the track.
    fn times(&self, track_id: TrackId) -> bool {
        self.timed_by().is_some_and(|t| t.track_id == track_id)
    }

    /// `ticks` of the track as the source counts them, in the timescale it is
    /// segmented in.
    fn in_declared_ticks(&self, track_id: TrackId, ticks: i64) -> i64 {
        match self.timescale_moves.get(&track_id) {
            Some(&(from, to)) => rescale_i64(ticks, from, to, Rounding::Nearest),
            None => ticks,
        }
    }

    /// `ticks` of the track as the source counts them, in microseconds.
    fn in_us(&self, track_id: TrackId, ticks: i64) -> Option<i128> {
        let scale = self.spec_of(track_id)?.timescale;
        let ticks = i128::from(ticks);
        Some(rescale(ticks, scale, Timescale::MICROS, Rounding::Nearest))
    }

    /// Segment `sample` where the programme's clock puts it ([`clock`]). A
    /// sample whose times stepped waits for the next one of its track, which
    /// says whether time is left out before it; what comes meanwhile waits
    /// behind it.
    fn keep_time(&mut self, track_id: TrackId, mut sample: Sample) {
        let silence = self.silence_before(track_id);
        let after_silence = !silence.lasted.is_zero();
        if let Some(timing) = sample.timing.as_mut().filter(|_| after_silence) {
            *timing = self.clock.without_hole(track_id, *timing);
        }
        let reached = self.clock.frontier_us();
        let jump = self.leads(track_id)
            && (self.timeline).is_jump(track_id, &sample, None, self.since_origin_us());
        let held = self.held_beyond_a_part(track_id, &sample);
        if after_silence && self.is_left_over(track_id, &sample) {
            self.extra_damage.lock().push(left_out(
                "samples from before an outage that came after its break was served",
            ));
            self.clock.dropped(track_id, &sample);
            return;
        }
        let placed = self.clock.before(track_id, &sample, held, jump, silence);
        if let Some(heard) = self.heard.get_mut(&track_id) {
            heard.stepped |= placed.is_some_and(|placed| placed.stepped);
        }
        let mut waiting = Waiting {
            track_id,
            sample,
            place: placed.unwrap_or_else(|| clock::Placed {
                shift: self.shift_with_lead(track_id),
                gap: None,
                stepped: false,
                follows: false,
                missing_us: None,
            }),
            reached,
            clocked: placed.is_some(),
            holds: held,
            quiet: silence.lasted,
            alone_after: 0,
            broke: None,
        };
        let own = |w: &Waiting| w.track_id == track_id && w.place.stepped;
        if let Some(index) = self.stepped.iter().position(own) {
            self.settle_step(index, &mut waiting.place);
        }
        if !waiting.place.stepped && self.went_on_without(&waiting) {
            for index in 0..self.stepped.len() {
                if self.stepped[index].place.stepped {
                    let mut none = clock::Placed {
                        gap: None,
                        ..self.stepped[index].place
                    };
                    self.settle_step(index, &mut none);
                }
            }
        }
        self.stepped.push_back(waiting);
        while let Some(next) = self.stepped.pop_front_if(|first| !first.place.stepped) {
            self.segment_placed(next);
        }
    }

    /// The next sample of its track says what the step of the one that waits
    /// at `index` was: a gap in this track alone, before the break or behind
    /// it, and a hole in all of them.
    fn settle_step(&mut self, index: usize, next: &mut clock::Placed) {
        let track_id = self.stepped[index].track_id;
        let leads = self.leads(track_id) && self.seg.ll_hls().is_some();
        let arrived_later = self.hole_before_break();
        let gap = next.gap.take();
        let place = &mut self.stepped[index].place;
        place.stepped = false;
        let alone = place.gap.map_or(0, |gap| gap.ticks);
        let alone = alone.saturating_add(gap.map_or(0, |gap| gap.ticks));
        if let Some(gap) = gap {
            place.gap = Some(clock::Gap {
                ticks: alone,
                ..gap
            });
            place.shift = next.shift;
        }
        let missing = place.missing_us.zip(self.in_us(track_id, alone));
        let hole = missing.map(|(missing_us, alone_us)| self.hole_of(missing_us - alone_us));
        let stepped = &mut self.stepped[index];
        let by_arrival = gap.is_none() && !next.stepped;
        stepped.broke = hole.or(by_arrival.then(|| arrived_later.min(stepped.quiet)));
        if !leads || hole.is_none_or(|hole| hole.is_zero()) {
            return;
        }
        let since_break = stepped.goes_on();
        let since_break = since_break.and_then(|at| self.clock.behind_break(track_id, at));
        stepped.alone_after = since_break.unwrap_or(0).clamp(0, alone);
        if stepped.alone_after > 0 {
            let ticks = alone - stepped.alone_after;
            stepped.place.gap = (ticks > 0).then_some(clock::Gap {
                ticks,
                past_anchor: 0,
            });
        }
    }

    /// Whether `sample` is from before an outage and the segment it belongs
    /// to is closed: a demuxer hands on the last packet of a track when the
    /// next one starts, and another track was back before that.
    fn is_left_over(&self, track_id: TrackId, sample: &Sample) -> bool {
        let lead = self.leading_track().filter(|lead| *lead != track_id);
        let past_us = lead.and_then(|lead| self.clock.past_break_of(lead, track_id, sample));
        past_us.is_some_and(|past_us| past_us >= 0 || !self.is_followed(track_id))
    }

    /// For how long the track of a sample that arrives now had nothing, when
    /// that ended no longer than a part target ago.
    fn silence_before(&mut self, track_id: TrackId) -> clock::Silence {
        let (now, short) = (self.now, self.config.part_target);
        let heard = self.heard.entry(track_id).or_insert_with(|| Heard::at(now));
        let lasted = now.saturating_duration_since(heard.last);
        if lasted > short {
            let since = heard.last.saturating_duration_since(heard.ended);
            let before = heard.silence.lasted;
            let paused = !heard.stepped && since <= before.saturating_mul(2);
            let usual = if paused { before } else { Duration::ZERO };
            heard.silence = clock::Silence { lasted, usual };
            heard.ended = now;
            heard.stepped = false;
        }
        heard.last = now;
        if now.saturating_duration_since(heard.ended) <= short {
            heard.silence
        } else {
            clock::Silence::default()
        }
    }

    /// The track of `sample` has gone on for longer than a sample lasts while
    /// another one waits for its next: that one has none.
    fn went_on_without(&self, sample: &Waiting) -> bool {
        let behind = |w: &&Waiting| w.track_id == sample.track_id;
        let first = self.stepped.iter().find(behind).and_then(Waiting::dts);
        let went = first
            .zip(sample.dts())
            .and_then(|(first, now)| self.in_us(sample.track_id, now.saturating_sub(first)));
        went.is_some_and(|went_us| went_us > clock::APART_US)
    }

    /// Segment the samples that wait, where their tracks ended: no next one
    /// comes before what follows.
    fn release_stepped(&mut self) {
        for waiting in std::mem::take(&mut self.stepped) {
            self.segment_placed(waiting);
        }
        self.release_start();
        self.release_returning();
        self.release_ahead();
    }

    fn segment_placed(&mut self, waiting: Waiting) {
        let starts = waiting.clocked && waiting.reached.is_none();
        let waits = matches!(self.seg, AnySegmenter::Ts(_)) && self.rebase.zero_us.is_none();
        if waits && (starts || !self.rebase.starting.is_empty()) {
            self.rebase.starting.push(waiting);
            if self.start_is_known() {
                self.release_start();
            }
            return;
        }
        self.segment_started(waiting);
    }

    /// Where `waiting` is on the programme's timeline, in microseconds.
    fn at_us(&self, waiting: &Waiting) -> Option<i128> {
        self.in_us(
            waiting.track_id,
            waiting.dts()?.saturating_sub(waiting.place.shift),
        )
    }

    /// Where the gap before `waiting` begins, the same way.
    fn placed_at_us(&self, waiting: &Waiting) -> Option<i128> {
        let gap = waiting.place.gap.map_or(0, |gap| gap.ticks);
        self.in_us(waiting.track_id, waiting.goes_on()?.saturating_sub(gap))
    }

    /// Every track that the clock places has shown its first sample, or the
    /// one that times the segments has, and one has gone on too far for
    /// another to be beside it. Until that one comes, no more is kept than a
    /// source is fetched ahead.
    fn start_is_known(&mut self) -> bool {
        let timed = self.timed_by().map(|t| t.track_id);
        let held = &self.rebase.starting;
        let of = |id: TrackId| held.iter().filter(move |w| w.track_id == id);
        let span = |id: TrackId| {
            let first = of(id).next().and_then(|w| self.placed_at_us(w));
            let last = of(id).last().and_then(|w| self.placed_at_us(w));
            first.zip(last).map_or(0, |(first, last)| last - first)
        };
        let clocked = self.clocked_tracks();
        if clocked.clone().all(|t| of(t.track_id).next().is_some()) {
            return true;
        }
        if timed.is_some_and(|timed| of(timed).next().is_some()) {
            return clocked.clone().any(|t| span(t.track_id) > clock::APART_US);
        }
        let long = clocked.map(|t| t.track_id);
        let long: Vec<TrackId> = long.filter(|id| span(*id) > clock::WINDOW_US).collect();
        for id in long {
            let starting = &mut self.rebase.starting;
            if let Some(oldest) = starting.iter().position(|w| w.track_id == id) {
                starting.remove(oldest);
            }
        }
        false
    }

    /// Start the programme at the first sample of the track that times the
    /// segments, or before it where sound that came after it is earlier.
    fn release_start(&mut self) {
        let held = std::mem::take(&mut self.rebase.starting);
        let first_of = |id: TrackId| {
            let first = held.iter().find(|w| w.track_id == id && w.clocked);
            first.and_then(|w| self.placed_at_us(w))
        };
        let timed = self.timed_by().map(|t| t.track_id);
        if let Some(timed_us) = timed.and_then(first_of) {
            let picture_first = held.first().map(|w| w.track_id) == timed;
            let firsts = self
                .published_tracks
                .iter()
                .filter_map(|t| first_of(t.track_id).filter(|_| !self.is_followed(t.track_id)));
            let beside = firsts.filter(|at| (0..=clock::WINDOW_US).contains(&(timed_us - at)));
            let earliest = beside.min().filter(|_| picture_first);
            self.rebase.zero_us = Some(earliest.unwrap_or(timed_us));
        }
        for waiting in held {
            self.segment_started(waiting);
        }
    }

    /// `waiting` comes after a gap in the track that times the segments, once
    /// that has started, and the segments hold other tracks too.
    fn returns_among_others(&self, waiting: &Waiting) -> bool {
        let mut others = self.clocked_tracks();
        let held_over = self.held_over.map(|(track_id, ..)| track_id);
        (waiting.place.gap.is_some()
            || waiting.alone_after > 0
            || held_over == Some(waiting.track_id))
            && self.rebase.placed.contains(&waiting.track_id)
            && matches!(self.seg, AnySegmenter::Fmp4(_))
            && others.any(|t| t.track_id != waiting.track_id && !self.is_followed(t.track_id))
    }

    /// The other tracks have come as far as the first sample that waits for
    /// them, or the samples that wait span a segment: what the other tracks
    /// have for the time of the gap is all here, or does not come.
    fn returning_is_due(&self) -> bool {
        let Some(first) = self.returning.first() else {
            return false;
        };
        let reach = self.clock.beside_us(first.track_id);
        let come_as_far = reach
            .zip(self.at_us(first))
            .is_none_or(|(reach, at)| reach >= at);
        come_as_far || self.spans_a_segment(&self.returning)
    }

    /// Whether `waiting` lasts for a segment, or is as much as a track may
    /// hold without one.
    fn spans_a_segment(&self, waiting: &[Waiting]) -> bool {
        let ends = waiting.first().zip(waiting.last());
        let ends = ends.and_then(|(from, to)| Some((self.at_us(from)?, self.at_us(to)?)));
        let target = self.config.target_duration.as_micros();
        ends.is_none_or(|(from, to)| (to - from).unsigned_abs() >= target)
            || waiting.len() >= self.config.limits.pending.max_samples.get()
    }

    /// Whether `waiting` is from behind a break that the leading track, whose
    /// segments it shares, has not come to.
    fn is_ahead(&self, waiting: &Waiting) -> bool {
        let track_id = waiting.track_id;
        let broke = waiting.outage().is_some();
        matches!(self.seg, AnySegmenter::Fmp4(_))
            && !self.leads(track_id)
            && !self.is_followed(track_id)
            && self.rebase.placed.contains(&track_id)
            && (broke && !self.lead_came_to(track_id)
                || self.ahead.iter().any(|w| w.track_id == track_id))
    }

    /// The leading track is over the outage that `track_id` went over, and
    /// its first sample behind it does not wait any more.
    fn lead_came_to(&self, track_id: TrackId) -> bool {
        let lead = self.leading_track();
        let over = |w: &Waiting| w.place.stepped || w.outage().is_some();
        let waiting = self.stepped.iter().chain(&self.returning);
        let mut waiting = waiting.filter(|w| Some(w.track_id) == lead);
        !self.clock.is_ahead_of(track_id, lead) && !waiting.any(over)
    }

    /// The samples from behind a break go on once the leading track has come
    /// to it, or they span a segment: it does not come.
    fn release_ahead(&mut self) {
        for waiting in std::mem::take(&mut self.ahead) {
            self.segment_now(waiting);
        }
    }

    fn release_returning(&mut self) {
        for waiting in std::mem::take(&mut self.returning) {
            self.segment_now(waiting);
        }
    }

    /// A sample of the track that times the segments that comes back after a
    /// gap waits until the other tracks have come as far: the parts for the
    /// time of the gap hold what those have for it (#5267).
    fn segment_started(&mut self, waiting: Waiting) {
        let timed = self.times(waiting.track_id);
        let waits = !self.returning.is_empty() || self.returns_among_others(&waiting);
        if self.is_ahead(&waiting) {
            self.ahead.push(waiting);
            if self.spans_a_segment(&self.ahead) {
                self.release_ahead();
            }
        } else if timed && waits {
            self.returning.push(waiting);
        } else {
            self.segment_now(waiting);
        }
        if self.returning_is_due() {
            self.release_returning();
        }
        let came = |w: &Waiting| self.lead_came_to(w.track_id);
        if self.returning.is_empty() && self.ahead.first().is_some_and(came) {
            self.release_ahead();
        }
    }

    /// How much of the gap before `waiting` the sample before it lasts
    /// through, in the ticks its track is segmented in; the gap starts where
    /// the parts end for that sample ([`Self::held_over`]).
    fn after_held(&mut self, waiting: &mut Waiting) -> u64 {
        let own = |held: &mut (TrackId, u64, i64)| held.0 == waiting.track_id;
        let Some((_, held, ended)) = self.held_over.take_if(own) else {
            return 0;
        };
        let resumes = waiting.goes_on().unwrap_or(ended);
        let place = &mut waiting.place;
        place.gap = Some(clock::Gap {
            ticks: resumes.saturating_sub(ended).max(0),
            past_anchor: place.gap.map_or(0, |gap| gap.past_anchor),
        });
        held
    }

    /// The ticks of `sample`, in its own timescale, that are time without its
    /// track's media: those beyond a part, while another track has a place.
    fn held_beyond_a_part(&mut self, track_id: TrackId, sample: &Sample) -> u32 {
        if self.clock.other(track_id).is_none() {
            return 0;
        }
        let lasts = sample.timing.and_then(|t| t.duration()).unwrap_or(0);
        let lasts = self.in_declared_ticks(track_id, i64::from(lasts));
        let Some(seg) = self.seg.ll_hls() else {
            return 0;
        };
        let held = seg.held_ticks(track_id, u64::try_from(lasts).unwrap_or(0));
        let held = match self.timescale_moves.get(&track_id) {
            Some(&(from, to)) => rescale_u64(held, to, from, Rounding::Nearest),
            None => held,
        };
        u32::try_from(held).unwrap_or(0)
    }

    fn segment_now(&mut self, mut waiting: Waiting) {
        let held = self.after_held(&mut waiting);
        let track_id = waiting.track_id;
        let built = &mut self.rebase.built;
        let tracks = self.published_tracks.iter().map(|t| t.track_id);
        let built = built.get_or_insert_with(|| tracks.collect());
        if !built.contains(&track_id) {
            self.rebase.placed.insert(track_id);
        }
        if !self.start_track(&waiting) {
            return;
        }
        let left = waiting.place.gap.map_or(Ok(()), |gap| {
            self.leave_gap(track_id, gap, waiting.goes_on(), held)
        });
        let left = left.and_then(|()| self.go_on_alone(&mut waiting));
        if let Err(e) = left {
            tracing::warn!(error = %e, %track_id, "segmenter refused a gap in a track");
        }
        self.ingest_placed(waiting);
    }

    /// The leading track comes back later than another one: the break is
    /// where that one came back, and what it has until `waiting` is led.
    fn go_on_alone(&mut self, waiting: &mut Waiting) -> transmux::Result<()> {
        let ticks = std::mem::take(&mut waiting.alone_after);
        let track_id = waiting.track_id;
        let scale = self.spec_of(track_id).map(|t| t.timescale);
        let pts = waiting.sample.timing.and_then(|t| t.pts());
        let Some((scale, pts)) = scale.zip(pts).filter(|_| ticks > 0) else {
            return Ok(());
        };
        let hole = waiting.broke.take().unwrap_or_default();
        self.break_at(
            track_id,
            rescale_to_90k(pts.saturating_sub(ticks), scale),
            hole,
        );
        waiting.place.follows = true;
        self.release_ahead();
        let gap = clock::Gap {
            ticks,
            past_anchor: 0,
        };
        self.leave_gap(track_id, gap, waiting.goes_on(), 0)
    }

    /// The source's timeline breaks before `source_90k` of the leading track,
    /// `hole` after the media before it.
    fn break_at(&mut self, track_id: TrackId, source_90k: u64, hole: Duration) {
        self.clock.anchored(track_id);
        self.record_break(hole);
        self.pending_anchor = Some(MediaAnchor {
            source_90k,
            timeline_ns: self.playlist.end_ns(),
        });
    }

    fn learn_tracks(&mut self) {
        self.clock.on_tracks(&self.published_tracks);
        let tracks = &self.published_tracks;
        self.heard
            .retain(|id, _| tracks.iter().any(|t| t.track_id == *id));
    }

    /// What to take from the times of a track that the clock does not place:
    /// it goes with the track that the segments are timed by.
    fn shift_with_lead(&self, track_id: TrackId) -> i64 {
        match (self.timed_by(), self.spec_of(track_id)) {
            (Some(lead), Some(own)) => self.clock.shift_with(lead.track_id, own.timescale),
            _ => 0,
        }
    }

    /// Start a track of the segmenter where the programme's timeline has its
    /// first sample: every track is as far from the others as the source has
    /// it. `false` for a sample from before the segmenter's start, which is not
    /// served: sound from before the first picture has no place before it, and
    /// after it would be late.
    fn start_track(&mut self, waiting: &Waiting) -> bool {
        let (track_id, clocked) = (waiting.track_id, waiting.clocked);
        let spec = self.spec_of(track_id).cloned();
        let follows = self.is_followed(track_id);
        let (Some(spec), Some(at_us), false) = (
            spec,
            self.placed_at_us(waiting),
            self.rebase.placed.contains(&track_id),
        ) else {
            return true;
        };
        let times = self.times(track_id);
        let zero_us = match (self.rebase.zero_us, waiting.reached) {
            (Some(zero_us), _) => zero_us,
            (None, Some(reached)) if clocked => {
                for follower in &mut self.followers {
                    follower.set_origin(reached);
                }
                reached
            }
            (None, None) if clocked && times => at_us,
            _ => return follows || !clocked,
        };
        self.rebase.zero_us = Some(zero_us);
        if follows {
            return true;
        }
        let since_us = at_us.saturating_sub(zero_us);
        if since_us < 0 && clocked {
            return false;
        }
        self.rebase.placed.insert(track_id);
        let start_us = rescale(
            i128::from(self.rebase.start_ns),
            Timescale::NANOS,
            Timescale::MICROS,
            Rounding::Nearest,
        );
        let declared = self.timescale_moves.get(&track_id);
        let declared = declared.map_or(spec.timescale, |(_, declared)| *declared);
        let base = rescale(
            start_us.saturating_add(since_us.max(0)),
            Timescale::MICROS,
            declared,
            Rounding::Nearest,
        );
        let base = u64::try_from(base).unwrap_or(0);
        if let Err(e) = self.seg.set_start_decode_time(track_id, base) {
            tracing::warn!(error = %e, %track_id, "segmenter refused a track's start");
        }
        true
    }

    /// Leave `gap` out of a track, whose next sample `resumes` on the
    /// programme's timeline; the sample before it lasts through `held` of it.
    fn leave_gap(
        &mut self,
        track_id: TrackId,
        gap: clock::Gap,
        resumes: Option<i64>,
        held: u64,
    ) -> transmux::Result<()> {
        let ticks = self.in_declared_ticks(track_id, gap.ticks);
        let ticks = u64::try_from(ticks).unwrap_or(0);
        let resumes = resumes.map(|at| self.in_declared_ticks(track_id, at));
        let mut followers = self.followers.iter_mut();
        if let Some(follower) = followers.find(|f| f.source_track_id == track_id) {
            return follower.leave_gap(ticks);
        }
        if let Some(lead) = self.timed_by().filter(|t| t.track_id == track_id) {
            let scale = lead.timescale;
            let moved = rescale_i64(gap.past_anchor, scale, PTS_TIMESCALE, Rounding::Nearest);
            self.lead_to(track_id, resumes)?;
            *self
                .anchor_moves
                .entry(self.seg.open_segment())
                .or_default() += moved;
        }
        self.pass_time(track_id, ticks, held)
    }

    /// The track that times the segments has media again at `resumes`: the
    /// parts cut without it go on up to there.
    fn lead_to(&mut self, track_id: TrackId, resumes: Option<i64>) -> transmux::Result<()> {
        let Some((seg, resumes)) = self.seg.ll_hls().zip(resumes) else {
            return Ok(());
        };
        let late = seg.leave_out_late();
        if late > 0 {
            self.segment_earliest_pts
                .remove(&seg.next_sequence_numbers().1);
            tracing::warn!(%track_id, late, "samples came after their time was served");
            self.extra_damage.lock().push(left_out(
                "samples that came after their time was served without them",
            ));
        }
        match seg.lead_until_anchor(resumes) {
            Err(transmux::Error::LimitExceeded(e)) => {
                tracing::warn!(error = %e, %track_id, "gap not led in parts");
                Ok(())
            }
            led => led,
        }
    }

    /// The track has no sample for `ticks` of its declared timescale, `held`
    /// of which its last sample lasts through.
    fn pass_time(&mut self, track_id: TrackId, ticks: u64, held: u64) -> transmux::Result<()> {
        if let Some(lead) = self.timed_by().filter(|t| t.track_id == track_id) {
            let moved = self.timescale_moves.get(&track_id);
            let scale = moved.map_or(lead.timescale, |(_, declared)| *declared);
            let led = self.seg.ll_hls().map_or(0, |seg| seg.led_ticks());
            let unstated = ticks.saturating_sub(led.max(held));
            let nanos = rescale_u64(unstated, scale, Timescale::NANOS, Rounding::Nearest);
            let open = self.seg.open_segment();
            let time = Duration::from_nanos(nanos);
            *self.without_media.entry(open).or_default() += time;
            for follower in &mut self.subtitle_followers {
                follower.time_without_media(open, time);
            }
        }
        self.seg.leave_gap(track_id, ticks)
    }

    /// The track whose durations are those of the segments.
    fn timed_by(&self) -> Option<&TrackSpec> {
        let mut tracks = self.published_tracks.iter();
        let video = tracks.clone().find(|t| t.config.is_video());
        video.or_else(|| tracks.find(|t| t.config.audio_sample_rate().is_some()))
    }

    /// Anchor the media timeline on `waiting` and push it through the
    /// segmenter, on the programme's timeline.
    fn ingest_placed(&mut self, waiting: Waiting) {
        let outage = waiting.outage();
        let Waiting {
            track_id,
            sample,
            place,
            holds,
            ..
        } = waiting;
        let shift = place.shift;
        // Another track had samples for the time before it: no jump.
        let led = place.follows || place.gap.is_some_and(|gap| gap.ticks > 0);
        let on_programme_time = |mut sample: Sample| {
            if let Some(timing) = &mut sample.timing {
                timing.shift(shift.saturating_neg());
            }
            sample
        };
        if let Some(follower) = self
            .followers
            .iter_mut()
            .find(|f| f.source_track_id == track_id)
        {
            let sample = on_programme_time(sample);
            let sample = in_declared_timescale(&self.timescale_moves, track_id, sample);
            follower.placed_by(shift, &sample);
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
            && let Some(timescale) = self.spec_of(track_id).map(|t| t.timescale)
            && timescale.get() > 0
        {
            let now_us = self.since_origin_us();
            let leads = self.leads(track_id);
            let reported = leads && std::mem::take(&mut self.reported_break);
            let jumped = !led && self.timeline.is_jump(track_id, &sample, None, now_us);
            let re_anchor = match self.anchor {
                None => true,
                Some(_) => leads && (reported || jumped || outage.is_some()),
            };
            self.timeline.record(track_id, &sample, None, now_us);
            let source_90k = rescale_to_90k(pts, timescale);
            if re_anchor && self.anchor.is_some() {
                // The segment that is open keeps the old anchor.
                self.break_at(track_id, source_90k, outage.unwrap_or_default());
            } else if re_anchor {
                self.clock.anchored(track_id);
                self.anchor = Some(MediaAnchor {
                    source_90k,
                    timeline_ns: self.playlist.end_ns(),
                });
            }
        }
        let leading_pts_90k = self.leads(track_id).then(|| {
            let timescale = self.spec_of(track_id)?.timescale;
            let pts = sample.timing.and_then(|t| t.pts())?;
            (timescale.get() > 0).then(|| rescale_to_90k(pts, timescale))
        });
        let ended = sample.timing.and_then(|t| t.dts()).map_or(0, |at| {
            let lasts = sample.timing.and_then(|t| t.duration()).unwrap_or(0);
            at.saturating_sub(shift)
                .saturating_add(i64::from(lasts.saturating_sub(holds)))
        });
        let sample = on_programme_time(sample);
        let sample = in_declared_timescale(&self.timescale_moves, track_id, sample);
        let lasts = sample.timing.and_then(|t| t.duration()).unwrap_or(0);
        let pushed = match self.seg.ll_hls().filter(|_| holds > 0) {
            Some(seg) => seg.push_held(track_id, sample),
            None => self.seg.push(track_id, sample).map(|()| 0),
        };
        if let Ok(held) = pushed
            && held > 0
        {
            self.held_over = Some((track_id, held, ended));
        }
        if let Err(e) = pushed {
            tracing::warn!(error = %e, "driver-backed segmenter push failed");
            if matches!(e, transmux::Error::LimitExceeded(_))
                && let Err(e) = self.pass_time(track_id, u64::from(lasts), 0)
            {
                tracing::warn!(error = %e, %track_id, "segmenter refused a gap in a track");
            }
        } else if let Some(Some(pts)) = leading_pts_90k {
            let open = self.seg.open_segment();
            let earliest = self.segment_earliest_pts.entry(open).or_insert(pts);
            *earliest = (*earliest).min(pts);
        }
    }

    fn since_origin_us(&self) -> u64 {
        let elapsed = self.now.saturating_duration_since(self.ingest_origin);
        u64::try_from(elapsed.as_micros()).unwrap_or(u64::MAX)
    }

    /// Whether `track_id` decides for the programme that the timeline jumps:
    /// the first of the watched tracks, so that two video tracks which jump
    /// together are one jump.
    fn leads(&self, track_id: TrackId) -> bool {
        self.leading_track() == Some(track_id)
    }

    fn leading_track(&self) -> Option<TrackId> {
        let watched = |t: &&TrackSpec| self.timeline.watches(t.track_id);
        self.published_tracks
            .iter()
            .find(watched)
            .map(|t| t.track_id)
    }

    /// Record a source-clock break: close the open segment and mark the next
    /// one, so the served manifests state the discontinuity the player needs
    /// (RFC 8216 §4.3.2.3 for HLS, a new `Period` for DASH). Both segmenters
    /// render the mark on the segment *after* the break from their own input,
    /// so nothing is also stamped on the segment that closes at the seam.
    fn record_break(&mut self, hole: Duration) {
        if let Err(e) = self.seg.discontinuity() {
            tracing::warn!(error = %e, "segmenter refused the timeline discontinuity");
        }
        let opened = self.seg.open_segment();
        self.playlist.break_before(opened, hole);
        if let Some(zero_us) = &mut self.rebase.zero_us {
            *zero_us -= i128::try_from(hole.as_micros()).unwrap_or(i128::MAX);
        }
        if let Some(seg) = self.seg.ll_hls() {
            seg.start_later(hole);
            self.mark_renditions(opened, hole);
        }
        // The manifest discontinuity the players see is the same event in the
        // segmenter's own vocabulary; `pump` turns this into the report a host
        // that counts what viewers missed reads.
        self.timeline_reanchor_pending = true;
    }

    fn decoded_at_us(&self, track_id: TrackId, sample: &Sample) -> Option<i128> {
        self.in_us(track_id, sample.timing.and_then(|t| t.dts())?)
    }

    /// A sample the start gate drops: sound is kept while it may be timed
    /// after the picture the gate opens on, which no picture before that one
    /// is later than.
    fn keep_gate_tail(&mut self, is_video: bool, track_id: TrackId, sample: &Sample) {
        if self.gate_video_only || !self.idr_hold.is_empty() {
            return;
        }
        let Some(at_us) = self.decoded_at_us(track_id, sample) else {
            return;
        };
        if is_video {
            self.gate_tail.retain(|kept| kept.2 >= at_us);
            return;
        }
        if self
            .spec_of(track_id)
            .is_some_and(|t| t.config.audio_sample_rate().is_some())
        {
            self.gate_tail
                .retain(|kept| at_us - kept.2 <= clock::WINDOW_US);
            self.gate_tail.push_back((track_id, sample.clone(), at_us));
        }
    }

    fn release_gate_tail(&mut self) {
        if !self.start_gate_open {
            return;
        }
        for (track_id, sample, _) in std::mem::take(&mut self.gate_tail) {
            self.keep_time(track_id, sample);
        }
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
    /// For [`Container::MpegTs`], the running segmenter changes its tracks in
    /// place: [`StreamingTsHlsSegmenter::remove_track`] for each one the set
    /// no longer has, then [`StreamingTsHlsSegmenter::add_track`] for each new
    /// one. It is rebuilt after a gap, or when the set changes nothing in it.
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

        let mut admitted = false;
        if is_ts && self.gap.is_none() {
            let audio_alone = !self.seg.has_video();
            admitted = self.seg.retain_tracks(&new_specs);
            for spec in &new_specs {
                admitted |= match self.seg.update_track(spec, events) {
                    Ok(transmux::UpdateTrackOutcome::Unchanged) => false,
                    Ok(transmux::UpdateTrackOutcome::Unknown) | Err(_) => {
                        self.seg.add_track(spec, events)
                    }
                    Ok(_) => true,
                };
            }
            if admitted && self.seg.awaits_video() && (self.start_gate_open || audio_alone) {
                self.rearm_start_gate(self.anchor.is_some());
                // The segmenter places a track that joins by its own rule, which
                // takes a step for another timeline.
                self.clock.break_reported();
            }
        }

        if !admitted {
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
                    let mut resume = old_seg.resume();
                    if let Some(gap) = self.gap {
                        let segment = resume.current_segment().max(gap.resume_segment.value());
                        resume = transmux::ll_hls::Resume::numbered(resume.next_seq(), segment);
                    }
                    let leader_parts = leader_parts(old_seg);
                    self.note_leader_segments(&segments);
                    let last_flushed = segments.iter().map(|s| s.segment_seq.value()).max();
                    self.publish_in_stream_order(parts, segments);
                    self.feed_followers(&leader_parts);
                    self.finish_followers();
                    let last_queued = self
                        .last_queued_segment(trunk)
                        .into_iter()
                        .chain(last_flushed)
                        .max();
                    let new_init_first_segment =
                        SegmentSeq::new(last_queued.unwrap_or(0)).saturating_next();
                    first_segment = Some(new_init_first_segment);

                    match build_fmp4_segmenter(&self.config, muxable, resume) {
                        Ok(seg) => {
                            if let Ok(init) = seg.init_segment() {
                                events.push(SegmenterEvent::InitFrom {
                                    init,
                                    first_segment: new_init_first_segment,
                                });
                            }
                            self.seg = AnySegmenter::Fmp4(Box::new(seg));
                            self.part_target_published = None;
                            self.rebuild_followers(trunk, siblings, &mapped, &new_tracks);
                            self.rebase = Rebase::at(0);
                            self.rearm_start_gate(true);
                            tracing::info!(
                                "fMP4 segmenter rebuilt with updated track set for \
                                 mid-stream addition (resuming seq={} seg={})",
                                resume.next_seq(),
                                resume.current_segment()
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
                    // TS segmenter: the rebuild path, after a gap or when the
                    // set changed nothing.
                    //
                    // Seeded from `self.segment_writer.next_sequence_number()`
                    // — same reasoning as `try_new`'s own Ts arm: the plain
                    // `StreamingTsHlsSegmenter::new` always numbers its first
                    // cut segment `0`, which this `Trunk` (already holding
                    // segments from the *old* segmenter this rebuild is
                    // replacing) rejects as non-monotonic forever after.
                    // The old segmenter's last segment is published first: it
                    // takes the next number.
                    if let AnySegmenter::Ts(old) = &mut self.seg
                        && let Err(e) = broadcast_core::stage::Stage::finish(&mut **old)
                    {
                        tracing::warn!(error = %e, "old TS segmenter finish on rebuild failed");
                    }
                    let closed = self.seg.take_ready_segments();
                    self.publish_in_stream_order(Vec::new(), closed);
                    let last_queued = self.last_queued_segment(trunk);
                    let mut next_seq = self.segment_writer.next_sequence_number();
                    if let Some(last) = last_queued {
                        next_seq = next_seq.max(SegmentSeq::new(last).saturating_next());
                    }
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
                            if last_queued.is_some() {
                                let start_ns = self.playlist.end_ns();
                                seg.set_start_time(Duration::from_nanos(start_ns));
                                self.rebase = Rebase::at(start_ns);
                                self.mark_next_discontinuous = true;
                            }
                            self.seg = AnySegmenter::Ts(Box::new(seg));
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
        let starts = self.playlist.close(seq.value(), duration).starts;
        if !self.followers.is_empty() || !self.subtitle_followers.is_empty() {
            self.remember_leader_duration(seq.value(), duration);
        }
        self.publish_without_blocking(
            PendingPublish::Segment(SegmentEntry::new(Vec::new(), seq, duration, starts, false)),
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
        self.release_stepped();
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
        let leader_parts = self.seg.take_ready_part_cuts();
        self.note_leader_segments(&segments);
        let counts = self.publish_in_stream_order(parts, segments);
        self.feed_followers(&leader_parts);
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

    /// The segment `seq` starts after a break and `hole` later, in every
    /// rendition.
    fn mark_renditions(&mut self, seq: u32, hole: Duration) {
        for follower in &mut self.followers {
            follower.mark_discontinuous(seq, hole);
        }
        for follower in &mut self.subtitle_followers {
            follower.mark_discontinuous(seq, hole);
        }
    }

    /// How far the timeline of the track that leads is behind the arrival of
    /// its media, in microseconds.
    fn lag_us(&self) -> Option<i128> {
        let media_us = self.clock.end_us(self.leading_track()?)? - self.rebase.zero_us?;
        Some(i128::from(self.since_origin_us()) - media_us)
    }

    /// The time for which the source had nothing before the sample that came
    /// last: how much further behind its arrival the timeline is than it was
    /// at the start, which is right to within one piece for a source fetched
    /// in pieces; no more than the time for which the sample's track had
    /// nothing ([`Waiting::quiet`]), since a source may have fallen behind
    /// without losing anything.
    fn hole_before_break(&self) -> Duration {
        let lag = self.lag_us().zip(self.usual_lag_us);
        self.hole_of(lag.map_or(0, |(lag, usual)| lag - usual))
    }

    /// A hole of `us`: less than a part target is none, so short a hole is no
    /// break.
    fn hole_of(&self, us: i128) -> Duration {
        let hole = Duration::from_micros(u64::try_from(us).unwrap_or(0));
        if hole > self.config.part_target {
            hole
        } else {
            Duration::ZERO
        }
    }

    fn remember_leader_duration(&mut self, seq: u32, duration: Duration) {
        self.leader_durations.insert(seq, duration);
        while self.leader_durations.len() > self.config.limits.leader_duration_history {
            self.leader_durations.pop_first();
        }
    }

    fn feed_followers(&mut self, leader_parts: &[LeaderPart]) {
        for follower in &mut self.subtitle_followers {
            follower.on_part_cuts(leader_parts, &self.leader_durations);
        }
        if leader_parts.is_empty() {
            return;
        }
        let leader_target = self.seg.part_target();
        for follower in &mut self.followers {
            if let Some(target) = leader_target {
                follower.set_leader_part_target(target);
            }
            follower.on_part_cuts(leader_parts, &self.leader_durations);
        }
    }

    /// Queue one part, converting it to the `Trunk`'s [`PartEntry`] shape.
    fn queue_part(&mut self, part: PartInfo) {
        let after_break = self.playlist.hole_before(part.segment_seq);
        let discontinuous = part.part_index.value() == 0 && after_break.is_some();
        self.publish_without_blocking(
            PendingPublish::Part(part_entry(part).with_discontinuous(discontinuous)),
            self.now,
        );
    }

    /// Queue one closed segment, converting it to the `Trunk`'s
    /// [`SegmentEntry`] shape and advancing [`Self::playlist`] by its
    /// duration.
    pub(crate) fn queue_segment(&mut self, segment: ReadySegment) {
        let duration = segment.duration;
        let number = segment.segment_seq.value();
        let at = self.playlist.close(number, duration);
        let start_ns = at.starts.as_nanos();
        if let Some((anchor, hole)) = self.anchor.as_mut().zip(at.after_break) {
            let hole_ns = u64::try_from(hole.as_nanos()).unwrap_or(u64::MAX);
            anchor.timeline_ns = anchor.timeline_ns.saturating_add(hole_ns);
        }
        // Tell the trunk where this segment starts on the media (90 kHz)
        // clock, so `Trunk::events_in_segment` can attribute inband SCTE-35
        // events to it (issue #1083, W9 — no production caller of
        // `note_segment_start` existed before this). A segment's start on the
        // source clock is its earliest presentation time, the lowest PTS among
        // the leading track's samples, which is not the anchor plus the decode
        // time elapsed when the source's pictures are reordered (the first
        // sample's composition offset is not the segment's).
        let later = self
            .segment_earliest_pts
            .split_off(&segment.segment_seq.value().saturating_add(1));
        let start_90k = std::mem::replace(&mut self.segment_earliest_pts, later)
            .remove(&segment.segment_seq.value())
            .or_else(|| {
                self.anchor
                    .map(|anchor| anchor_segment_start(anchor, start_ns))
            });
        if let Some(start_90k) = start_90k {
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
            pending.timeline_ns = self.playlist.end_ns();
            self.anchor = Some(pending);
        }
        if let Some(moved) = self.anchor_moves.remove(&segment.segment_seq.value())
            && let Some(anchor) = &mut self.anchor
        {
            anchor.source_90k = anchor
                .source_90k
                .saturating_add_signed(moved.saturating_neg());
        }
        self.usual_lag_us = self.usual_lag_us.or_else(|| self.lag_us());
        let discontinuous =
            segment.discontinuous | std::mem::take(&mut self.mark_next_discontinuous);
        let without_media = self
            .without_media
            .remove(&segment.segment_seq.value())
            .unwrap_or_default();
        let entry = SegmentEntry::new(
            segment.bytes,
            segment.segment_seq,
            duration,
            at.starts,
            discontinuous,
        )
        .with_time_without_media(without_media)
        .with_break_after(at.break_after);
        self.publish_without_blocking(PendingPublish::Segment(entry), self.now);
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
        anchor_wait: TEST_ANCHOR_WAIT,
    }
}

#[cfg(test)]
const TEST_ANCHOR_WAIT: Duration = Duration::from_millis(750);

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
    use crate::segmenter::program::tests::segmenter_tests::{
        GOP, NO_SIBLINGS, fmp4_config, sample_at, track_spec,
    };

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
            crate::segmenter::program::tests::segmenter_tests::segmenter_for(&trunk, fmp4_config());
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
/// Every profile: three part targets of 250 ms, the least a client's
/// PART-HOLD-BACK is (RFC 8216bis section 4.4.3.8;
/// `private/specs-verified/hls/ietf/rfc8216bis-low-latency.md`). No run-time
/// cost: a timing.
const SEGMENTER_ANCHOR_WAIT: core::time::Duration = core::time::Duration::from_millis(750);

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
            anchor_wait: SEGMENTER_ANCHOR_WAIT,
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

    /// Replace [`Self::anchor_wait`].
    #[must_use]
    pub const fn with_anchor_wait(mut self, anchor_wait: core::time::Duration) -> Self {
        self.anchor_wait = anchor_wait;
        self
    }
}

/// The parts the leader has cut since they were last taken, each boundary
/// with the time its part states: the followers' parts state the same.
fn leader_parts(seg: &mut LlHlsSegmenter) -> Vec<LeaderPart> {
    let cuts = seg.take_ready_stated_cuts().into_iter();
    cuts.map(|(cut, duration)| LeaderPart { cut, duration })
        .collect()
}

#[cfg(test)]
mod tests;
