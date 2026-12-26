//! [`HlsClient`] — the sans-IO caller-driven engine.

use alloc::collections::{BTreeMap, BTreeSet, VecDeque};
use alloc::string::{String, ToString};
use alloc::sync::Arc;
use alloc::vec::Vec;
use broadcast_core::ids::TrackId;
use container_probe::segment;
use core::num::{NonZeroU32, NonZeroUsize};
use core::time::Duration;
use mpeg_ts::ts::TS_SYNC_BYTE;

use ::url::Url;
use broadcast_core::range::ByteRange;
use broadcast_core::timescale::Timescale;
use broadcast_hls::limits::Limits;
use broadcast_hls::{
    DecimalSeconds, EncryptionMethod, MapTag, MasterPlaylist, MediaKey, MediaPlaylist,
    MediaSegment, OpenSegment, ParseDiagnosticKind, PlaylistKind, PreloadHint, PreloadHintType,
    SubRange,
};
use broadcast_net::url_ref;
use isobmff::cenc::KEY_LEN;
use transmux::sample_aes::{BLOCK_LEN, aes128_decrypt_segment};
use transmux::segment_demux::{SegmentDemux, SegmentEvents, TrackChange, skipped_from_reason};
use transmux::segmenter::{MediaPreference, stating_track};
use transmux::{AbandonReason, DemuxEvent, Sample, StreamingTsDemux, TrackSpec, TsDemuxLimits};

use super::action::{Action, BlockingReload, KeyId, ResourceId};
use super::error::{Error, Result};
use super::output::{MasterSelection, Output, RenditionInfo, VariantInfo};
use super::url;
use broadcast_core::stage::Instant;
use broadcast_core::units::MILLIS_PER_SEC;
use broadcast_net::abr;
use broadcast_net::backoff::RetryLimit;
use broadcast_net::failures::{Attempts, Failure, FailureCounter, Verdict, verdict};
use broadcast_net::weighted_queue::WeightedQueue;

mod history;
use history::History;

fn output_weight(output: &Output) -> usize {
    match output {
        Output::Samples { samples, .. } => transmux::samples_weight(samples),
        _ => 1,
    }
}

/// Fixed-width allowance for a map's range in the canonical lookup key.
const MAP_KEY_FIXED_LEN: usize = 64;
/// Per-attribute allowance in the canonical map lookup key.
const MAP_ATTR_HINT_LEN: usize = 32;

/// Movie timescale of the init segment synthesized for classic TS-segment
/// HLS: the 90 kHz MPEG-2 system clock the PES PTS/DTS are expressed in
/// (ISO/IEC 13818-1 §2.4.3.7), the same clock `transmux`'s TS demuxer stamps
/// its samples with.
const TS_MOVIE_TIMESCALE: Timescale = transmux::VIDEO_CLOCK_TIMESCALE;

/// How many Target Durations before the end of a live Playlist the first
/// segment the client plays must start at the latest (RFC 8216 §6.3.3: "the
/// client SHOULD NOT choose a segment that starts less than three target
/// durations from the end of the Playlist file").
const LIVE_EDGE_TARGET_DURATIONS: f64 = 3.0;
/// Segments by which a wholly older view has to move on to be a live timeline of
/// its own: the distance a client starts from the end of one (RFC 8216 §6.3.3).
const OLDER_VIEW_SEGMENTS: u64 = 3;

/// One init segment's byte ceiling on every profile: init boxes stay far under it, and a ceiling allocates nothing (#4766).
const INIT_MAX_BYTES: usize = 16 << 20;

/// Embedded: a few error reports. Measured (#4834): exercised on a real fixture by the Embedded harness.
const CLIENT_MAX_PENDING_ERRORS_EMBEDDED: usize = 32;
/// Device: one session's error reports.
const CLIENT_MAX_PENDING_ERRORS_DEVICE: usize = 64;
/// Server: several sessions' reports.
const CLIENT_MAX_PENDING_ERRORS_SERVER: usize = 256;
/// Headend: the full error history.
const CLIENT_MAX_PENDING_ERRORS_HEADEND: usize = 1024;

/// Embedded: a few init generations. Measured (#4834): exercised on a real fixture by the Embedded harness.
const CLIENT_MAX_INIT_SLOTS_EMBEDDED: usize = 8;
/// Device: one service's init generations.
const CLIENT_MAX_INIT_SLOTS_DEVICE: usize = 16;
/// Server: several programs' init generations.
const CLIENT_MAX_INIT_SLOTS_SERVER: usize = 64;
/// Headend: the full init history.
const CLIENT_MAX_INIT_SLOTS_HEADEND: usize = 256;

/// Embedded: a few remembered diagnostics. Measured (#4834): exercised on a real fixture by the Embedded harness.
const CLIENT_MAX_REPORTED_DIAGNOSTICS_EMBEDDED: usize = 256;
/// Device: one session's diagnostics.
const CLIENT_MAX_REPORTED_DIAGNOSTICS_DEVICE: usize = 1024;
/// Server: several sessions' diagnostics.
const CLIENT_MAX_REPORTED_DIAGNOSTICS_SERVER: usize = 4096;
/// Headend: the full diagnostic history.
const CLIENT_MAX_REPORTED_DIAGNOSTICS_HEADEND: usize = 16 << 10;

/// Every profile: a cached live playlist is at most 2 minutes behind.
const CLIENT_MAX_COPY_LAG: Duration = Duration::from_secs(120);
/// Embedded: [`CLIENT_MAX_COPY_LAG`] of half-second segments.
const CLIENT_MAX_REMEMBERED_SEGMENTS_EMBEDDED: usize = 256;
/// Device: the same.
const CLIENT_MAX_REMEMBERED_SEGMENTS_DEVICE: usize = 256;
/// Server: the same for segments of an eighth of a second, about 100 KiB a client.
const CLIENT_MAX_REMEMBERED_SEGMENTS_SERVER: usize = 1024;
/// Headend: the same.
const CLIENT_MAX_REMEMBERED_SEGMENTS_HEADEND: usize = 1024;
/// Every profile: one less than the three Target Durations a client starts behind the live edge
/// (RFC 8216 §6.3.3), so that waiting for a newer list does not use up what is buffered.
const CLIENT_MAX_OLDER_LIST_TARGETS: u32 = 2;
/// Every profile: one refused delta is what an outage costs, two are an origin whose deltas do
/// not work.
const CLIENT_MAX_DELTA_REFUSALS: u32 = 2;
/// Embedded: a short reload cap. No run-time cost: a timing or retry count.
const CLIENT_MAX_RELOAD_WAIT_EMBEDDED: Duration = Duration::from_secs(10);
/// Device: the usual player reload cap.
const CLIENT_MAX_RELOAD_WAIT_DEVICE: Duration = Duration::from_secs(30);
/// Server: the origin's reload cap.
const CLIENT_MAX_RELOAD_WAIT_SERVER: Duration = Duration::from_secs(60);
/// Headend: the production reload cap.
const CLIENT_MAX_RELOAD_WAIT_HEADEND: Duration = Duration::from_secs(60);

/// Embedded: the RFC 8216bis minimum reload cadence. No run-time cost: a timing or retry count.
const CLIENT_RELOAD_DIVISOR_EMBEDDED: core::num::NonZeroU32 = match core::num::NonZeroU32::new(2) {
    Some(n) => n,
    None => core::num::NonZeroU32::MIN,
};
/// Device: the same cadence.
const CLIENT_RELOAD_DIVISOR_DEVICE: core::num::NonZeroU32 = match core::num::NonZeroU32::new(2) {
    Some(n) => n,
    None => core::num::NonZeroU32::MIN,
};
/// Server: a slightly slower cadence.
const CLIENT_RELOAD_DIVISOR_SERVER: core::num::NonZeroU32 = match core::num::NonZeroU32::new(3) {
    Some(n) => n,
    None => core::num::NonZeroU32::MIN,
};
/// Headend: the production cadence.
const CLIENT_RELOAD_DIVISOR_HEADEND: core::num::NonZeroU32 = match core::num::NonZeroU32::new(3) {
    Some(n) => n,
    None => core::num::NonZeroU32::MIN,
};

/// Embedded: a small feed unit. Measured (#4834): exercised on a real fixture by the Embedded harness.
const CLIENT_DEMUX_FEED_BYTES_EMBEDDED: NonZeroUsize = match NonZeroUsize::new(16 << 10) {
    Some(n) => n,
    None => NonZeroUsize::MIN,
};
/// Device: a normal feed unit.
const CLIENT_DEMUX_FEED_BYTES_DEVICE: NonZeroUsize = match NonZeroUsize::new(32 << 10) {
    Some(n) => n,
    None => NonZeroUsize::MIN,
};
/// Server: a large feed unit.
const CLIENT_DEMUX_FEED_BYTES_SERVER: NonZeroUsize = match NonZeroUsize::new(64 << 10) {
    Some(n) => n,
    None => NonZeroUsize::MIN,
};
/// Headend: the largest feed unit.
const CLIENT_DEMUX_FEED_BYTES_HEADEND: NonZeroUsize = match NonZeroUsize::new(256 << 10) {
    Some(n) => n,
    None => NonZeroUsize::MIN,
};

/// Embedded: a few outstanding fetches. Measured (#4834): exercised on a real fixture by the Embedded harness.
const CLIENT_MAX_OUTSTANDING_RESOURCE_FETCHES_EMBEDDED: NonZeroUsize = match NonZeroUsize::new(4) {
    Some(n) => n,
    None => NonZeroUsize::MIN,
};
/// Device: one service's fetches.
const CLIENT_MAX_OUTSTANDING_RESOURCE_FETCHES_DEVICE: NonZeroUsize = match NonZeroUsize::new(8) {
    Some(n) => n,
    None => NonZeroUsize::MIN,
};
/// Server: several programs' fetches.
const CLIENT_MAX_OUTSTANDING_RESOURCE_FETCHES_SERVER: NonZeroUsize = match NonZeroUsize::new(32) {
    Some(n) => n,
    None => NonZeroUsize::MIN,
};
/// Headend: the largest fetch window.
const CLIENT_MAX_OUTSTANDING_RESOURCE_FETCHES_HEADEND: NonZeroUsize = match NonZeroUsize::new(128) {
    Some(n) => n,
    None => NonZeroUsize::MIN,
};

/// Embedded: a short segment retry budget. No run-time cost: a timing or retry count.
const CLIENT_MAX_SEGMENT_FAILURES_EMBEDDED: u32 = 2;
/// Device: one service's segment retry budget.
const CLIENT_MAX_SEGMENT_FAILURES_DEVICE: u32 = 4;
/// Server: a live origin's segment retry budget.
const CLIENT_MAX_SEGMENT_FAILURES_SERVER: u32 = 8;
/// Headend: the production segment retry budget.
const CLIENT_MAX_SEGMENT_FAILURES_HEADEND: u32 = 16;

/// Embedded: a short playlist retry budget. No run-time cost: a timing or retry count.
const CLIENT_MAX_PLAYLIST_FAILURES_EMBEDDED: RetryLimit =
    RetryLimit::AtMost(match NonZeroU32::new(2) {
        Some(value) => value,
        None => NonZeroU32::MIN,
    });
/// Device: one service's playlist retry budget.
const CLIENT_MAX_PLAYLIST_FAILURES_DEVICE: RetryLimit =
    RetryLimit::AtMost(match NonZeroU32::new(4) {
        Some(value) => value,
        None => NonZeroU32::MIN,
    });
/// Server: a live origin's playlist retry budget.
const CLIENT_MAX_PLAYLIST_FAILURES_SERVER: RetryLimit =
    RetryLimit::AtMost(match NonZeroU32::new(8) {
        Some(value) => value,
        None => NonZeroU32::MIN,
    });
/// Headend: the production playlist retry budget.
const CLIENT_MAX_PLAYLIST_FAILURES_HEADEND: RetryLimit =
    RetryLimit::AtMost(match NonZeroU32::new(16) {
        Some(value) => value,
        None => NonZeroU32::MIN,
    });

/// The memory and pacing bounds of one [`HlsClient`], all the caller's: the
/// library supplies no number, so there is no `Default`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct ClientBounds {
    /// Ceiling on ciphertext held while its key is still missing (total bytes).
    pub max_pending_keyed_bytes: usize,
    /// Ceiling on Part/Segment bodies held until their init segment is ready
    /// (total bytes): the oldest waiting body is dropped past it and reported
    /// as [`Error::PendingDemuxOverflow`].
    pub max_pending_demux_bytes: usize,
    /// Ceiling on errors queued for [`HlsClient::next_error`]; the final slot
    /// coalesces any further report into one count, an
    /// [`Error::UnresolvableReferences`] while every coalesced report was an
    /// unresolvable reference and an [`Error::FurtherErrors`] otherwise. Zero
    /// holds none and counts them in [`HlsClient::errors_dropped`].
    pub max_pending_errors: usize,
    /// Ceiling on held Media Initialization Section slots; the oldest slot no
    /// segment refers to is evicted past it.
    pub max_init_slots: usize,
    /// Largest Media Initialization Section body accepted, in bytes; a larger
    /// one is refused as [`Error::ResourceTooLarge`] and not requested again.
    pub max_init_bytes: usize,
    /// Ceiling on playlist diagnostics remembered as already reported; the
    /// memory is cleared when it fills, so an old defect may be reported once
    /// more.
    pub max_reported_diagnostics: usize,
    /// Longest the non-blocking reload cadence may wait, however large the
    /// untrusted `EXT-X-TARGETDURATION` says the target duration is.
    pub max_reload_wait: Duration,
    /// The most a cached copy of a live playlist may be behind the newest one, in media
    /// time, and the longest the client waits for older playlists to catch up, by its waits
    /// between the reloads: after that it joins what it is given, behind an
    /// [`Output::Discontinuity`].
    pub max_copy_lag: Duration,
    /// Most segments remembered after they left a live playlist, a few machine words each,
    /// and none for longer than [`Self::max_copy_lag`] of media. By them an older copy of a
    /// playlist without dates is told from an origin that restarted; zero takes every such
    /// playlist for a restart.
    pub max_remembered_segments: usize,
    /// Target Durations without new media for which an undated older list is left alone, at
    /// most [`Self::max_copy_lag`]; after that it is played if it moves on. More repeats fewer
    /// segments between edges of different age, and joins an origin that restarted later.
    pub max_older_list_targets: u32,
    /// Playlist deltas refused in a row, because they do not apply or are no playlist, after
    /// which only full playlists are asked for; zero never asks for a delta.
    pub max_delta_refusals: u32,
    /// The non-blocking reload cadence is the Target Duration divided by this
    /// (RFC 8216 section 4.3.3.1 allows no more than one reload per Target
    /// Duration).
    pub reload_divisor: core::num::NonZeroU32,
    /// Bytes handed to one streaming `feed` of a Part/Segment body: the stage
    /// holds this piece plus the unit it is resolving, so the client's own
    /// buffer never grows to the body's length.
    pub demux_feed_bytes: NonZeroUsize,
    /// Most Part/Segment fetches the client has handed out and not yet seen
    /// answered. A playlist naming more is worked through in playlist order as
    /// answers come back, so a long VOD or EVENT playlist is never requested
    /// all at once.
    pub max_outstanding_resource_fetches: NonZeroUsize,
    /// Consecutive failures of one Part/Segment ([`HlsClient::on_failure`]) after
    /// which it is given up on. `0` makes the first failure final; `u32::MAX`
    /// retries forever.
    pub max_segment_failures: u32,
    /// Consecutive failures of the Media Playlist reload after which the
    /// client gives up on the stream: [`RetryLimit::Forever`] keeps a live
    /// pull retrying for as long as it runs, [`RetryLimit::AtMost`] gives up
    /// once that many reloads in a row have failed.
    pub max_playlist_failures: RetryLimit,
    /// Queued [`Output`] weight (sample bytes, one for every other output) at
    /// which [`HlsClient::poll`] stops handing out fetches until the consumer
    /// drains [`HlsClient::next_output`]. A response already in flight still
    /// lands, so the queue can exceed it by the bodies of the fetches already
    /// handed out (each bounded by the playlist limits' `max_segment_bytes`).
    pub max_queued_output_bytes: NonZeroUsize,
}

/// Embedded: 64 MiB of queued output, room for one largest unit (the broadcast-client session value).
const CLIENT_MAX_QUEUED_OUTPUT_BYTES_EMBEDDED: NonZeroUsize = match NonZeroUsize::new(64 << 20) {
    Some(n) => n,
    None => NonZeroUsize::MIN,
};
/// Device: 64 MiB of queued output, room for one largest unit.
const CLIENT_MAX_QUEUED_OUTPUT_BYTES_DEVICE: NonZeroUsize = match NonZeroUsize::new(64 << 20) {
    Some(n) => n,
    None => NonZeroUsize::MIN,
};
/// Server: 256 MiB of queued output, the origin's value.
const CLIENT_MAX_QUEUED_OUTPUT_BYTES_SERVER: NonZeroUsize = match NonZeroUsize::new(256 << 20) {
    Some(n) => n,
    None => NonZeroUsize::MIN,
};
/// Headend: 512 MiB of queued output across a multiplex.
const CLIENT_MAX_QUEUED_OUTPUT_BYTES_HEADEND: NonZeroUsize = match NonZeroUsize::new(512 << 20) {
    Some(n) => n,
    None => NonZeroUsize::MIN,
};

impl ClientBounds {
    /// The [`broadcast_core::Profile`] preset: every field is a documented constant of
    /// this module, replaceable through its `with_*` setter.
    #[must_use]
    pub const fn for_profile(profile: broadcast_core::Profile) -> Self {
        Self {
            max_pending_keyed_bytes: broadcast_core::units::UNIT_BYTES_4K,
            max_pending_demux_bytes: broadcast_core::units::UNIT_BYTES_4K,
            max_pending_errors: profile.select(
                CLIENT_MAX_PENDING_ERRORS_EMBEDDED,
                CLIENT_MAX_PENDING_ERRORS_DEVICE,
                CLIENT_MAX_PENDING_ERRORS_SERVER,
                CLIENT_MAX_PENDING_ERRORS_HEADEND,
            ),
            max_init_slots: profile.select(
                CLIENT_MAX_INIT_SLOTS_EMBEDDED,
                CLIENT_MAX_INIT_SLOTS_DEVICE,
                CLIENT_MAX_INIT_SLOTS_SERVER,
                CLIENT_MAX_INIT_SLOTS_HEADEND,
            ),
            max_init_bytes: INIT_MAX_BYTES,
            max_reported_diagnostics: profile.select(
                CLIENT_MAX_REPORTED_DIAGNOSTICS_EMBEDDED,
                CLIENT_MAX_REPORTED_DIAGNOSTICS_DEVICE,
                CLIENT_MAX_REPORTED_DIAGNOSTICS_SERVER,
                CLIENT_MAX_REPORTED_DIAGNOSTICS_HEADEND,
            ),
            max_copy_lag: CLIENT_MAX_COPY_LAG,
            max_remembered_segments: profile.select(
                CLIENT_MAX_REMEMBERED_SEGMENTS_EMBEDDED,
                CLIENT_MAX_REMEMBERED_SEGMENTS_DEVICE,
                CLIENT_MAX_REMEMBERED_SEGMENTS_SERVER,
                CLIENT_MAX_REMEMBERED_SEGMENTS_HEADEND,
            ),
            max_older_list_targets: CLIENT_MAX_OLDER_LIST_TARGETS,
            max_delta_refusals: CLIENT_MAX_DELTA_REFUSALS,
            max_reload_wait: profile.select(
                CLIENT_MAX_RELOAD_WAIT_EMBEDDED,
                CLIENT_MAX_RELOAD_WAIT_DEVICE,
                CLIENT_MAX_RELOAD_WAIT_SERVER,
                CLIENT_MAX_RELOAD_WAIT_HEADEND,
            ),
            reload_divisor: profile.select(
                CLIENT_RELOAD_DIVISOR_EMBEDDED,
                CLIENT_RELOAD_DIVISOR_DEVICE,
                CLIENT_RELOAD_DIVISOR_SERVER,
                CLIENT_RELOAD_DIVISOR_HEADEND,
            ),
            demux_feed_bytes: profile.select(
                CLIENT_DEMUX_FEED_BYTES_EMBEDDED,
                CLIENT_DEMUX_FEED_BYTES_DEVICE,
                CLIENT_DEMUX_FEED_BYTES_SERVER,
                CLIENT_DEMUX_FEED_BYTES_HEADEND,
            ),
            max_outstanding_resource_fetches: profile.select(
                CLIENT_MAX_OUTSTANDING_RESOURCE_FETCHES_EMBEDDED,
                CLIENT_MAX_OUTSTANDING_RESOURCE_FETCHES_DEVICE,
                CLIENT_MAX_OUTSTANDING_RESOURCE_FETCHES_SERVER,
                CLIENT_MAX_OUTSTANDING_RESOURCE_FETCHES_HEADEND,
            ),
            max_segment_failures: profile.select(
                CLIENT_MAX_SEGMENT_FAILURES_EMBEDDED,
                CLIENT_MAX_SEGMENT_FAILURES_DEVICE,
                CLIENT_MAX_SEGMENT_FAILURES_SERVER,
                CLIENT_MAX_SEGMENT_FAILURES_HEADEND,
            ),
            max_playlist_failures: profile.select(
                CLIENT_MAX_PLAYLIST_FAILURES_EMBEDDED,
                CLIENT_MAX_PLAYLIST_FAILURES_DEVICE,
                CLIENT_MAX_PLAYLIST_FAILURES_SERVER,
                CLIENT_MAX_PLAYLIST_FAILURES_HEADEND,
            ),
            max_queued_output_bytes: profile.select(
                CLIENT_MAX_QUEUED_OUTPUT_BYTES_EMBEDDED,
                CLIENT_MAX_QUEUED_OUTPUT_BYTES_DEVICE,
                CLIENT_MAX_QUEUED_OUTPUT_BYTES_SERVER,
                CLIENT_MAX_QUEUED_OUTPUT_BYTES_HEADEND,
            ),
        }
    }

    /// Replace [`Self::max_queued_output_bytes`].
    #[must_use]
    pub const fn with_max_queued_output_bytes(
        mut self,
        max_queued_output_bytes: NonZeroUsize,
    ) -> Self {
        self.max_queued_output_bytes = max_queued_output_bytes;
        self
    }

    /// Replace [`Self::max_pending_keyed_bytes`].
    #[must_use]
    pub const fn with_max_pending_keyed_bytes(mut self, max_pending_keyed_bytes: usize) -> Self {
        self.max_pending_keyed_bytes = max_pending_keyed_bytes;
        self
    }

    /// Replace [`Self::max_pending_demux_bytes`].
    #[must_use]
    pub const fn with_max_pending_demux_bytes(mut self, max_pending_demux_bytes: usize) -> Self {
        self.max_pending_demux_bytes = max_pending_demux_bytes;
        self
    }

    /// Replace [`Self::max_pending_errors`].
    #[must_use]
    pub const fn with_max_pending_errors(mut self, max_pending_errors: usize) -> Self {
        self.max_pending_errors = max_pending_errors;
        self
    }

    /// Replace [`Self::max_init_slots`].
    #[must_use]
    pub const fn with_max_init_slots(mut self, max_init_slots: usize) -> Self {
        self.max_init_slots = max_init_slots;
        self
    }

    /// Replace [`Self::max_init_bytes`].
    #[must_use]
    pub const fn with_max_init_bytes(mut self, max_init_bytes: usize) -> Self {
        self.max_init_bytes = max_init_bytes;
        self
    }

    /// Replace [`Self::max_reported_diagnostics`].
    #[must_use]
    pub const fn with_max_reported_diagnostics(mut self, max_reported_diagnostics: usize) -> Self {
        self.max_reported_diagnostics = max_reported_diagnostics;
        self
    }

    /// Replace [`Self::max_copy_lag`].
    #[must_use]
    pub const fn with_max_copy_lag(mut self, max_copy_lag: Duration) -> Self {
        self.max_copy_lag = max_copy_lag;
        self
    }

    /// Replace [`Self::max_remembered_segments`].
    #[must_use]
    pub const fn with_max_remembered_segments(mut self, max_remembered_segments: usize) -> Self {
        self.max_remembered_segments = max_remembered_segments;
        self
    }

    /// Replace [`Self::max_older_list_targets`].
    #[must_use]
    pub const fn with_max_older_list_targets(mut self, max_older_list_targets: u32) -> Self {
        self.max_older_list_targets = max_older_list_targets;
        self
    }

    /// Replace [`Self::max_delta_refusals`].
    #[must_use]
    pub const fn with_max_delta_refusals(mut self, max_delta_refusals: u32) -> Self {
        self.max_delta_refusals = max_delta_refusals;
        self
    }

    /// Replace [`Self::max_reload_wait`].
    #[must_use]
    pub const fn with_max_reload_wait(mut self, max_reload_wait: Duration) -> Self {
        self.max_reload_wait = max_reload_wait;
        self
    }

    /// Replace [`Self::reload_divisor`].
    #[must_use]
    pub const fn with_reload_divisor(mut self, reload_divisor: core::num::NonZeroU32) -> Self {
        self.reload_divisor = reload_divisor;
        self
    }

    /// Replace [`Self::demux_feed_bytes`].
    #[must_use]
    pub const fn with_demux_feed_bytes(mut self, demux_feed_bytes: NonZeroUsize) -> Self {
        self.demux_feed_bytes = demux_feed_bytes;
        self
    }

    /// Replace [`Self::max_outstanding_resource_fetches`].
    #[must_use]
    pub const fn with_max_outstanding_resource_fetches(
        mut self,
        max_outstanding_resource_fetches: NonZeroUsize,
    ) -> Self {
        self.max_outstanding_resource_fetches = max_outstanding_resource_fetches;
        self
    }

    /// Replace [`Self::max_segment_failures`].
    #[must_use]
    pub const fn with_max_segment_failures(mut self, max_segment_failures: u32) -> Self {
        self.max_segment_failures = max_segment_failures;
        self
    }

    /// Replace [`Self::max_playlist_failures`].
    #[must_use]
    pub const fn with_max_playlist_failures(mut self, max_playlist_failures: RetryLimit) -> Self {
        self.max_playlist_failures = max_playlist_failures;
        self
    }
}

/// The fetch an [`HlsClient::on_failure`] report is about.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum FailedFetch {
    /// The Media Playlist reload.
    Playlist,
    /// A Part, a Segment or the Media Initialization Section.
    Resource(ResourceId),
}

impl FailedFetch {
    /// The fetch's label.
    #[must_use]
    pub const fn name(&self) -> &'static str {
        match self {
            FailedFetch::Playlist => "playlist",
            FailedFetch::Resource(_) => "resource",
        }
    }
}

broadcast_core::impl_spec_display!(FailedFetch);

/// What the caller does after an [`HlsClient::on_failure`] report.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum FailureVerdict {
    /// Back off (the caller owns the arithmetic, `Retry-After` included) and
    /// fetch again. `attempt` is the 1-based count of consecutive failures of
    /// this fetch.
    Retry {
        /// Consecutive failures including this one.
        attempt: u32,
    },
    /// The failure count reached the caller's limit and nothing can be played
    /// past it (the Playlist, or a segment of a VOD playlist): stop, reporting
    /// `last`.
    GiveUp {
        /// The latest failure.
        last: Failure,
    },
    /// A live Part/Segment reached the limit: the client has skipped it
    /// ([`HlsClient::skip_resource_due_to`]), published the loss and queued
    /// [`Output::Discontinuity`]; playback carries on with the next one.
    Skipped {
        /// The latest failure.
        last: Failure,
    },
}

const HINT_LAST_BYTE_POS: u64 = (1 << 53) - 1;
const STATUS_NOT_FOUND: u16 = 404;
const STATUS_GONE: u16 = 410;

impl FailureVerdict {
    /// The verdict's label.
    #[must_use]
    pub const fn name(&self) -> &'static str {
        match self {
            FailureVerdict::Retry { .. } => "retry",
            FailureVerdict::GiveUp { .. } => "give up",
            FailureVerdict::Skipped { .. } => "skipped",
        }
    }
}

broadcast_core::impl_spec_display!(FailureVerdict);

fn skip_reason(failure: Failure) -> SkipReason {
    match failure {
        Failure::Status(STATUS_NOT_FOUND) => SkipReason::NotFound,
        Failure::Status(STATUS_GONE) => SkipReason::Gone,
        Failure::Timeout => SkipReason::TimedOut,
        _ => SkipReason::Unusable,
    }
}

/// Where a playlist's closed segments stopped being requested for want of a
/// free fetch slot, and what resuming them needs.
struct DeferredSegments {
    next: usize,
    keys: Vec<broadcast_hls::Result<Option<broadcast_hls::SharedKey>>>,
    lag_floor: Option<broadcast_hls::MediaSequence>,
}

impl core::fmt::Debug for DeferredSegments {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("DeferredSegments")
            .field("next", &self.next)
            .field("lag_floor", &self.lag_floor)
            .finish_non_exhaustive()
    }
}

const FNV_OFFSET_BASIS: u64 = 0xcbf2_9ce4_8422_2325;
const FNV_PRIME: u64 = 0x0000_0100_0000_01b3;
const KEY_SEPARATOR: u8 = 0xff;

/// A 64-bit FNV-1a digest of a diagnostic's kind and line text: the memory of
/// what was already reported holds eight bytes per entry whatever the line.
fn diagnostic_key(kind: &str, line: &str) -> u64 {
    fnv(kind
        .bytes()
        .chain(core::iter::once(KEY_SEPARATOR))
        .chain(line.bytes()))
}

fn fnv(bytes: impl Iterator<Item = u8>) -> u64 {
    bytes.fold(FNV_OFFSET_BASIS, |hash, byte| {
        (hash ^ u64::from(byte)).wrapping_mul(FNV_PRIME)
    })
}

/// [`StreamingTsDemux`] with a `Debug` impl (the transmux type has none), so
/// [`HlsClient`] can keep deriving it.
struct TsDemuxState(StreamingTsDemux);

impl core::fmt::Debug for TsDemuxState {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str("TsDemuxState(StreamingTsDemux)")
    }
}

/// A track with `TrackSpec::protection` is CENC/CBCS-protected: this client
/// decrypts AES-128 HLS segments only, never sample-level encryption, so the
/// track is reported and left out.
fn encrypted_data_track(spec: &transmux::TrackSpec) -> Option<AbandonReason> {
    spec.protection.as_ref()?;
    let fourcc = if spec.config.is_audio() {
        *b"enca"
    } else {
        *b"encv"
    };
    Some(AbandonReason::UnsupportedSampleEntry {
        fourcc,
        detail: Some(String::from(
            "CENC/CBCS sample encryption is not supported by this client",
        )),
    })
}

/// `usize` index -> `u64` (lossless on every supported target; saturates
/// rather than casting if a target ever had a wider `usize`).
fn index_u64(i: usize) -> u64 {
    u64::try_from(i).unwrap_or(u64::MAX)
}

/// Half the Target Duration, the non-blocking reload cadence (RFC 8216
/// §4.3.3.1: no more often than once per Target Duration), clamped because
/// the Target Duration is untrusted.
fn reload_wait(target_duration: u32, bounds: &ClientBounds) -> Duration {
    let ms = u64::from(target_duration.max(1)).saturating_mul(MILLIS_PER_SEC)
        / u64::from(bounds.reload_divisor.get());
    Duration::from_millis(ms).min(bounds.max_reload_wait)
}

/// The wait before the next reload after a Playlist that changed (or the
/// first one): at least the duration of the last segment in the Playlist
/// (RFC 8216bis §6.3.4), and never shorter than [`reload_wait`]. Clamped by
/// [`ClientBounds::max_reload_wait`] as that one is, since the duration is
/// untrusted.
fn changed_reload_wait(playlist: &MediaPlaylist, bounds: &ClientBounds) -> Duration {
    let last = playlist
        .segments
        .last()
        .map(|segment| Duration::from_secs_f64(segment.duration.get().max(0.0)))
        .unwrap_or_default();
    reload_wait(playlist.target_duration, bounds).max(last.min(bounds.max_reload_wait))
}

/// `uri` up to its query string: a CDN that re-signs a segment URL on every
/// reload changes only the query, on every segment of the window at once.
fn without_query(uri: &str) -> &str {
    uri.split_once('?').map_or(uri, |(path, _)| path)
}

/// The `EXT-X-KEY` tags in effect after `dropped` segments, one per
/// `KEYFORMAT`: when a playlist's window slides past the segment carrying a
/// key tag, a merged view must state that key again on its new first segment.
fn carried_key_tags<'a>(dropped: impl IntoIterator<Item = &'a MediaSegment>) -> Vec<String> {
    let mut latest: BTreeMap<String, &str> = BTreeMap::new();
    for segment in dropped {
        for (tag, key) in segment.key_tags() {
            if let Ok(key) = key {
                latest.insert(key.effective_keyformat().to_string(), tag);
            }
        }
    }
    latest.into_values().map(String::from).collect()
}

fn decrypt_segment(
    id: ResourceId,
    crypto: SegmentCrypto,
    key: &[u8; KEY_LEN],
    ciphertext: &[u8],
) -> Result<Vec<u8>> {
    aes128_decrypt_segment(key, &crypto.iv, ciphertext).map_err(|_| Error::DecryptFailed {
        id,
        key_id: crypto.key_id,
    })
}

/// Keep the first per-item failure for the caller and carry on with the rest
/// of the playlist; only a damage report the caller's policy turned into a
/// stop ends the pass.
fn absorb(first_error: &mut Option<Error>, outcome: Result<()>) -> Result<()> {
    match outcome {
        Err(error @ Error::Damage(_)) => Err(error),
        Err(error) => {
            first_error.get_or_insert(error);
            Ok(())
        }
        Ok(()) => Ok(()),
    }
}

/// Whether `bytes` can serve as a Media Initialization Section: a movie box
/// for ISO BMFF, or the PAT and PMT packets of an MPEG-2 Transport Stream
/// (RFC 8216bis §3.1.1, `private/specs-verified/hls/ietf/rfc8216bis-media-segment-formats.md`).
fn is_init_section(bytes: &[u8]) -> bool {
    isobmff::box_types::find_box(bytes, &isobmff::init_segment::MOOV).is_some()
        || segment::ts_structure(bytes)
}

/// The Media Sequence Number a tracked resource belongs to, `None` for the
/// MSN-less init segment.
fn resource_msn(id: &ResourceId) -> Option<broadcast_hls::MediaSequence> {
    match id {
        ResourceId::Part { msn, .. } | ResourceId::Segment { msn } => Some(*msn),
        _ => None,
    }
}

/// Identifies one Media Initialization Section the client holds or wants. Ids
/// are never reused, so a stale id can not alias a later init.
type InitId = u32;

/// Where a Media Initialization Section is in its fetch.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum InitFetch {
    /// Known and needed, waiting for the one init fetch in flight to finish.
    Wanted,
    /// Requested ([`ResourceId::Init`] refers to it).
    InFlight,
    /// Its fetch failed; the next playlist (or [`HlsClient::retry_init`]) asks again.
    Failed,
    /// Arrived encrypted, waiting for its key.
    Arrived,
    /// Held in plain.
    Ready,
}

/// What one fragment's events left for the client to emit.
struct DrainedFragment {
    specs: Vec<TrackSpec>,
    damaged: usize,
    abandoned: Vec<(Option<TrackId>, AbandonReason)>,
    samples: BTreeMap<TrackId, Vec<Sample>>,
    damage_reports: Vec<broadcast_core::damage::Damage>,
}

/// One Media Initialization Section: the `EXT-X-MAP` of one map-run
/// (RFC 8216bis §4.4.4.5 — a map applies to every following segment until the
/// next map).
#[derive(Debug)]
struct InitSlot {
    map: MapTag,
    url: Url,
    byte_range: Option<ByteRange>,
    encryption: Option<broadcast_hls::SharedKey>,
    crypto: Option<SegmentCrypto>,
    fetch: InitFetch,
    cipher: Option<Vec<u8>>,
    bytes: Option<Vec<u8>>,
    ts: bool,
    skipped_reported: BTreeSet<(Option<u32>, String)>,
    /// The one streaming MP4 stage this init feeds, kept across every Part and
    /// Segment of its map-run.
    demux: Option<SegmentDemux>,
    /// Events the stage produced while it was fed this init, replayed before
    /// the first Part/Segment's own.
    init_events: SegmentEvents,
    /// The stage's error from reading this init, if it could not.
    demux_error: Option<transmux::Error>,
    /// Track specs the stage has announced for this init.
    specs: Vec<TrackSpec>,
    /// Whether the stage has announced any track (added or abandoned) for this
    /// init.
    tracks_known: bool,
}

impl InitSlot {
    /// Fold this slot's held init events and one fragment's events into what
    /// the client emits: the track set, the samples kept for tracks that
    /// survived, and everything that was damaged or abandoned.
    /// Record one announced track, replacing the slot it already held. An
    /// encrypted data track cannot be carried, so it is dropped from the set
    /// and returned as abandoned instead.
    fn accept_spec(&mut self, spec: TrackSpec) -> Option<(Option<TrackId>, AbandonReason)> {
        if let Some(reason) = encrypted_data_track(&spec) {
            self.specs
                .retain(|existing| existing.track_id != spec.track_id);
            return Some((Some(spec.track_id), reason));
        }
        match self
            .specs
            .iter_mut()
            .find(|existing| existing.track_id == spec.track_id)
        {
            Some(existing) => *existing = spec,
            None => self.specs.push(spec),
        }
        None
    }

    fn drain_fragment(&mut self, segment_events: SegmentEvents) -> DrainedFragment {
        let init_events = core::mem::take(&mut self.init_events);
        let mut samples: BTreeMap<TrackId, Vec<Sample>> = BTreeMap::new();
        let mut damaged = 0usize;
        let mut damage_reports: Vec<broadcast_core::damage::Damage> = Vec::new();
        let mut abandoned: Vec<(Option<TrackId>, AbandonReason)> = Vec::new();
        for events in [init_events, segment_events] {
            for change in events.changes {
                match change {
                    TrackChange::Added(spec) | TrackChange::Updated(spec) => {
                        self.tracks_known = true;
                        if let Some(abandon) = self.accept_spec(spec) {
                            abandoned.push(abandon);
                        }
                    }
                    TrackChange::Abandoned { track_id, reason } => {
                        self.tracks_known = true;
                        abandoned.push((track_id, reason));
                    }
                    _ => {}
                }
            }
            for (track_id, track_samples) in events.samples {
                let held = samples.entry(track_id).or_default();
                if held.is_empty() {
                    *held = track_samples;
                } else {
                    held.extend(track_samples);
                }
            }
            damaged = damaged.saturating_add(events.damaged);
            damage_reports.extend(events.damage);
        }
        let mut specs = self.specs.clone();
        specs.sort_by_key(|spec| spec.track_id);
        samples.retain(|track_id, _| specs.iter().any(|spec| spec.track_id == *track_id));
        DrainedFragment {
            specs,
            damaged,
            abandoned,
            samples,
            damage_reports,
        }
    }
}

/// An `EXT-X-MAP` of the playlist being processed, with the key that encrypts
/// it and the Media Sequence Number of the first segment it applies to.
#[derive(Debug)]
struct MapEntry {
    map: broadcast_hls::SharedMap,
    url: Option<Url>,
    encryption: Option<broadcast_hls::SharedKey>,
    first_msn: broadcast_hls::MediaSequence,
}

fn push_len_prefixed(key: &mut String, part: &str) {
    key.push_str(&part.len().to_string());
    key.push(':');
    key.push_str(part);
}

fn map_content_key(map: &MapTag) -> Arc<str> {
    let mut key = String::with_capacity(
        map.uri.len() + MAP_KEY_FIXED_LEN + map.extra_attrs.len() * MAP_ATTR_HINT_LEN,
    );
    push_len_prefixed(&mut key, &map.uri);
    key.push(';');
    match &map.byte_range {
        Some(range) => {
            key.push('r');
            push_len_prefixed(&mut key, &range.length.to_string());
            key.push('@');
            match range.offset {
                Some(offset) => {
                    key.push('s');
                    push_len_prefixed(&mut key, &offset.to_string());
                }
                None => key.push('n'),
            }
        }
        None => key.push('n'),
    }
    key.push(';');
    key.push_str(&map.extra_attrs.len().to_string());
    key.push(';');
    for (name, value) in &map.extra_attrs {
        push_len_prefixed(&mut key, name);
        key.push('=');
        key.push(if value.is_quoted() { 'q' } else { 'b' });
        push_len_prefixed(&mut key, value.as_str());
        key.push(';');
    }
    Arc::from(key.into_boxed_str())
}

impl HlsClient {
    fn map_entry_index(&self, map: &broadcast_hls::SharedMap) -> Option<usize> {
        if let Some(content) = self.map_source_ids.get(&map.source_id()) {
            return self.map_index.get(content).copied();
        }
        self.map_index.get(&map_content_key(map.as_ref())).copied()
    }
}

fn keep_live_map(
    seen: &mut BTreeSet<usize>,
    live: &mut BTreeSet<String>,
    base: &Url,
    map: &broadcast_hls::SharedMap,
) {
    if seen.insert(map.source_id()) {
        live.insert(url::resolve(base, &map.uri));
    }
}

impl MapEntry {
    fn unusable(&self) -> Option<Error> {
        let key = self.encryption.as_ref()?;
        let what = if key.method != EncryptionMethod::Aes128 {
            "encrypted EXT-X-MAP: only METHOD=AES-128 is decrypted"
        } else if key.uri.is_none() {
            "encrypted EXT-X-MAP: key without URI"
        } else {
            return None;
        };
        Some(Error::UnsupportedEncryption {
            method: key.method,
            what,
        })
    }
}

/// An AES-128 key whose `Debug` never prints the key octets.
#[derive(Clone, Copy)]
struct KeyBytes([u8; KEY_LEN]);

impl core::fmt::Debug for KeyBytes {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str("KeyBytes(<redacted>)")
    }
}

/// The decryption parameters of one AES-128 segment (RFC 8216 §5.2).
#[derive(Debug, Clone, Copy)]
struct SegmentCrypto {
    key_id: KeyId,
    iv: [u8; BLOCK_LEN],
}

/// RFC 8216 §5.2: the Media Sequence Number as a big-endian 128-bit number,
/// zero-padded on the left.
fn media_sequence_iv(msn: broadcast_hls::MediaSequence) -> [u8; BLOCK_LEN] {
    let mut iv = [0u8; BLOCK_LEN];
    let msn_bytes = msn.value().to_be_bytes();
    let start = BLOCK_LEN - msn_bytes.len();
    iv[start..].copy_from_slice(&msn_bytes);
    iv
}

/// How a new playlist relates to the previous one (see
/// [`HlsClient::continuity`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Continuity {
    /// The same stream, moved on (or the same window again).
    Continues,
    /// The same stream, but an older view of it that still overlaps the
    /// previous window.
    Lagging,
    /// The same stream, but a view wholly *older* than the previous window
    /// (nothing in common): its segments are skipped, never delivered behind
    /// what was already delivered, until it proves to be a timeline of its own
    /// (see [`HlsClient::waits_out_older_copy`]).
    OlderWindow,
    /// A different stream: an origin restart.
    Restart,
}

/// The `EXT-X-PROGRAM-DATE-TIME` value attached to `seg`, if any.
fn program_date_time(seg: &MediaSegment) -> Option<broadcast_hls::ProgramDateTime> {
    seg.program_date_time
}

/// [`program_date_time`] as milliseconds since the Unix epoch.
fn program_date_time_ms(seg: &MediaSegment) -> Option<i64> {
    program_date_time(seg).map(|pdt| pdt.timestamp().as_millisecond())
}

/// A segment duration in whole milliseconds; zero for one no clock can hold.
fn duration_ms(duration: DecimalSeconds) -> u64 {
    Duration::try_from_secs_f64(duration.get())
        .ok()
        .and_then(|d| u64::try_from(d.as_millis()).ok())
        .unwrap_or_default()
}

/// The date of segment `at`, as milliseconds since the Unix epoch, from the nearest dated
/// segment of the playlist and the durations between the two (RFC 8216 §4.3.2.6).
fn segment_date_ms(playlist: &MediaPlaylist, at: usize) -> Option<i64> {
    let segments = &playlist.segments;
    let span = |range: core::ops::Range<usize>| {
        let total = segments
            .get(range)?
            .iter()
            .map(|s| duration_ms(s.duration))
            .fold(0, u64::saturating_add);
        i64::try_from(total).ok()
    };
    let (dated, date) = segments
        .iter()
        .enumerate()
        .filter_map(|(i, s)| Some((i, program_date_time_ms(s)?)))
        .min_by_key(|(i, _)| i.abs_diff(at))?;
    if dated <= at {
        date.checked_add(span(dated..at)?)
    } else {
        date.checked_sub(span(at..dated)?)
    }
}

/// A run of older views: where the numbers of the first ended, and the reload waits so far.
#[derive(Debug, Clone, Copy)]
struct OlderViews {
    from: broadcast_hls::MediaSequence,
    waited: Duration,
}

/// The newest position listed and when; no time for a caller that gives none.
#[derive(Debug, Clone, Copy)]
struct Front {
    next: broadcast_hls::MediaSequence,
    parts: usize,
    at: Option<Instant>,
}

/// What a Part or Segment was asked for by, and what reads the answer.
#[derive(PartialEq, Eq)]
struct Asked {
    url: Url,
    byte_range: Option<ByteRange>,
    read_by: ReadBy,
}

/// What decrypts a Part or Segment, and its Media Initialization Section.
#[derive(PartialEq, Eq)]
struct ReadBy {
    key: Option<(Url, [u8; BLOCK_LEN])>,
    init: Option<(Url, Option<ByteRange>)>,
}

impl core::fmt::Debug for Asked {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("Asked")
            .field("byte_range", &self.byte_range)
            .finish_non_exhaustive()
    }
}

/// Why a Part/Segment was given up on, as the report of its loss names it.
///
/// The caller knows what it saw (an HTTP status, a timeout); the client maps
/// it to the structure the report names, so a host counting losses can tell a
/// missing resource from a slow one without parsing log text.
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SkipReason {
    /// The origin answered 404.
    NotFound,
    /// The origin answered 410.
    Gone,
    /// The fetch did not complete within the caller's deadline.
    TimedOut,
    /// A failure with no status (a transport error, a short body).
    Unusable,
}

impl SkipReason {
    /// Stable label of this reason — used by `Display`.
    #[must_use]
    pub const fn name(&self) -> &'static str {
        match self {
            SkipReason::NotFound => "not found",
            SkipReason::Gone => "gone",
            SkipReason::TimedOut => "timed out",
            SkipReason::Unusable => "unusable",
        }
    }

    /// The label of a segment lost for this reason.
    #[must_use]
    pub const fn segment(self) -> &'static str {
        match self {
            SkipReason::NotFound => "HLS segment (not found)",
            SkipReason::Gone => "HLS segment (gone)",
            SkipReason::TimedOut => "HLS segment (timed out)",
            SkipReason::Unusable => "HLS segment (unusable)",
        }
    }

    /// The label of a part lost for this reason.
    #[must_use]
    pub const fn part(self) -> &'static str {
        match self {
            SkipReason::NotFound => "HLS part (not found)",
            SkipReason::Gone => "HLS part (gone)",
            SkipReason::TimedOut => "HLS part (timed out)",
            SkipReason::Unusable => "HLS part (unusable)",
        }
    }
}

broadcast_core::impl_spec_display!(SkipReason);

/// A driveable, sans-IO Low-Latency HLS (RFC 8216bis) playback client.
///
/// `HlsClient` never touches a socket or a clock. The caller drives it:
///
/// 1. [`HlsClient::new`] seeds the first [`Action::FetchPlaylist`]; drain it
///    with [`HlsClient::poll`] and perform the GET.
/// 2. Feed the response back with [`HlsClient::on_playlist`] (playlist) or
///    [`HlsClient::on_resource`] (init/part/segment bytes) —
///    [`Action::FetchResource`]'s `id` correlates the two.
/// 3. Drain [`HlsClient::poll`] again for the next round of actions (a new
///    reload, newly discoverable parts, a preload-hint prefetch, ...) and
///    [`HlsClient::next_output`] for newly available [`Output`]s.
///
/// # Behaviour
///
/// - **Reload scheduling** (issue #717 slice 2): once a playlist advertises
///   `EXT-X-SERVER-CONTROL`/`EXT-X-PART-INF` **and** the origin's
///   `CAN-BLOCK-RELOAD` attribute is `YES`
///   ([`broadcast_hls::LowLatencyConfig::can_block_reload`] is `true` —
///   *not* merely [`broadcast_hls::MediaPlaylist::low_latency`] being
///   `Some`, since an origin may carry parts/PART-INF while still
///   advertising `CAN-BLOCK-RELOAD=NO`), every reload is a Blocking
///   Playlist Reload (RFC 8216bis §6.2.5.2) naming the next not-yet-seen
///   Partial Segment's `_HLS_msn`/`_HLS_part`. Otherwise reloads are plain GETs
///   paced by an [`Action::Wait`] hint derived from `#EXT-X-TARGETDURATION`.
///   `EXT-X-SKIP`/`CAN-SKIP-UNTIL` Playlist Delta Updates (RFC 8216bis §4.4.5.2)
///   are requested once a full-playlist baseline exists, and merged back into
///   a full view before further processing — see `merge_delta` internally.
/// - **Fetch pipeline** (slice 3): the `EXT-X-PRELOAD-HINT`ed part is fetched
///   ahead of its own appearance as a numbered `EXT-X-PART`; `BYTERANGE`
///   parts are supported, including the RFC 8216bis §4.4.4.9 "omitted offset
///   means immediately after the previous sub-range of the same resource"
///   rule (tracked per resource URL). Each Media Initialization Section
///   (`EXT-X-MAP`) is fetched once, one at a time, and used for exactly the
///   segments of its own map-run (RFC 8216bis §4.4.4.5: a map applies to every
///   following segment until the next map).
/// - **Dedup / coalescing**: once *any* of a segment's parts have been
///   individually fetched, that segment is never re-fetched whole — when it
///   later closes (`#EXTINF`+URI), the client only fetches whichever of its
///   parts (if any) are still missing, and marks the segment "delivered" once
///   every part is accounted for (fetched, or `GAP=YES`). A playlist whose
///   segments carry **no** parts at all (a non-LL origin) falls back to
///   fetching the whole segment resource — the two paths never overlap for a
///   single segment, so a part's samples are never double-counted against its
///   parent's.
/// - **Output adapter** (slice 4): exactly one [`Output::Init`] precedes any
///   [`Output::Samples`]; parts/segments are demuxed by one streaming
///   [`transmux::mp4_demux::Mp4Demux`] per init segment (this crate never
///   re-implements ISOBMFF box parsing, only reuses transmux's), fed the init
///   once and then each fetched resource in bounded pieces, so `Output::Samples`
///   carries real access units, not opaque container bytes. `#EXT-X-DISCONTINUITY`
///   on a segment surfaces as [`Output::Discontinuity`] immediately before that
///   segment's first samples, whether the segment is still open or closed
///   ([`broadcast_hls::OpenSegment::discontinuous`] carries the flag).
/// - **Classic MPEG-TS-segment HLS** (issue #760): a playlist that never
///   advertises an `EXT-X-MAP` (HLS v3, the dominant legacy/IPTV form —
///   self-contained `.ts` segments carrying their own PAT/PMT/PES, no
///   separate init resource) routes each fetched Part/Segment through
///   [`transmux::StreamingTsDemux`] instead, content-sniffed by the MPEG-TS sync byte
///   rather than blocked on an init fetch that will never come. The first
///   successfully demuxed segment's recovered
///   [`TrackSpec`]s synthesize the one [`Output::Init`] this crate's contract
///   requires (via [`transmux::build_init_segment`]) so downstream callers
///   (e.g. `multimux`'s `HlsPull`, which recovers track specs from
///   `Output::Init`) need no TS-specific handling of their own. The
///   fMP4/CMAF plus LL (parts/preload-hint) path above is entirely
///   unchanged; the two never overlap for a single playlist.
#[derive(Debug)]
pub struct HlsClient {
    playlist_url: Url,
    base_override: Option<Url>,
    variant_policy: abr::Policy,
    limits: Limits,
    isobmff_limits: isobmff::Limits,
    /// The caller's bounds for the classic-TS demuxer.
    ts_demux_limits: TsDemuxLimits,
    /// What each damage report means for this client.
    damage_policy: broadcast_core::damage::DamagePolicy,
    /// How far a segment's demuxed media may differ from its `EXTINF` before
    /// it is reported; `None` never compares.
    segment_duration_tolerance: Option<core::time::Duration>,
    /// Playlist diagnostics already reported, so a live reload of the same
    /// malformed tag is one report rather than one per reload.
    reported_diagnostics: BTreeSet<u64>,
    bounds: ClientBounds,
    master: Option<MasterSelection>,

    pending_actions: VecDeque<Action>,
    /// The caller-clock instant at which the `Wait` now at the front of
    /// `pending_actions` was first observed by [`Self::next_deadline`]; the
    /// wait's absolute deadline is `anchor + wait`. Cleared whenever an action
    /// is drained, so a later wait is anchored afresh.
    wait_anchor: Option<Instant>,
    pending_outputs: WeightedQueue<Output>,
    max_queued_output_bytes: NonZeroUsize,
    /// Playlist references the guarded resolver refused (issue #2458), reported
    /// through [`Self::next_error`] in the order the playlist named them.
    pending_errors: VecDeque<Error>,

    /// Every Media Initialization Section the client holds or wants, by id.
    inits: BTreeMap<InitId, InitSlot>,
    next_init_id: InitId,
    /// The init [`ResourceId::Init`] currently refers to: the one in flight, or
    /// the last one that was.
    init_target: Option<InitId>,
    /// The init whose [`Output::Init`] the consumer saw last.
    announced_init: Option<InitId>,
    /// The init that applies to each Media Sequence Number being fetched (RFC
    /// 8216 §4.4.4.5: the map preceding the segment).
    msn_init: BTreeMap<broadcast_hls::MediaSequence, InitId>,
    /// The maps of the playlist being processed.
    playlist_maps: Vec<MapEntry>,
    /// Canonical content key of each map handle seen this reload, by its
    /// process-local source id, and the entry index for each distinct value.
    /// Repeated references then need no re-reading of a large URI (#4938,
    /// #4957).
    map_source_ids: BTreeMap<usize, Arc<str>>,
    map_index: BTreeMap<Arc<str>, usize>,
    /// Last fMP4 track spec set for which [`Output::Tracks`] was emitted, so a
    /// repeat is only emitted when a new init yields a different set.
    last_fmp4_specs: Option<Vec<TrackSpec>>,
    /// Part/Segment resources delivered before the init segment arrived —
    /// buffered (in arrival order) and replayed once their init is ready, so
    /// the caller's fetch/response IO can complete in any order (a real HTTP
    /// client has no reason to serialize on init-first).
    pending_demux: VecDeque<(ResourceId, Vec<u8>)>,

    /// Key id per distinct absolute key URI.
    key_ids: BTreeMap<Url, KeyId>,
    /// The URI each assigned id was issued for.
    key_urls: BTreeMap<KeyId, Url>,
    /// Keys fetched so far, cached for the life of the client.
    key_material: BTreeMap<KeyId, KeyBytes>,
    /// Keys whose fetch is outstanding.
    keys_in_flight: BTreeSet<KeyId>,
    /// Decryption parameters of every encrypted segment requested, by MSN.
    segment_crypto: BTreeMap<broadcast_hls::MediaSequence, SegmentCrypto>,
    /// Encrypted segments delivered before their key arrived (ciphertext).
    pending_keyed: Vec<(ResourceId, Vec<u8>)>,
    /// Next [`KeyId`] to hand out; never reused, so evicting a key can not
    /// make a stale id alias a live one.
    next_key_id: u32,
    /// A full playlist was asked for after an unmergeable delta; a repeat
    /// is paced by a wait instead of hot-looping.
    full_reload_requested: bool,

    /// Consecutive failures of each Part/Segment and the latest one; a count
    /// is cleared when the resource is accepted, when it leaves the playlist
    /// window or when the client restarts, never by an unrelated delivery.
    resource_failures: FailureCounter<ResourceId, Option<Failure>>,
    /// Consecutive failures of the Media Playlist reload, cleared by a
    /// playlist the client accepts.
    playlist_failures: Attempts,
    requested: BTreeSet<ResourceId>,
    /// URL and byte range of every Part/Segment fetch issued, so [`Self::retry_resource`] can re-request a failed one
    /// without a playlist reload. Pruned with the other MSN-keyed records.
    resource_requests: BTreeMap<ResourceId, (Url, Option<ByteRange>)>,
    /// Ids whose bytes `on_resource` has accepted (delivered *or* buffered in
    /// [`Self::pending_demux`]) — the exactly-once guard against a second
    /// delivery of the same id. Pruned with the other MSN-keyed sets.
    fulfilled: BTreeSet<ResourceId>,
    /// `true` once the first playlist has been processed (the live-edge join
    /// of RFC 8216 §6.3.3 applies to that one only).
    joined: bool,
    /// Classic-TS-HLS demuxer kept across segments, so the 33-bit PTS/DTS
    /// unwrap state and the PMT-derived track set survive a segment
    /// boundary. Replaced by a fresh one at `EXT-X-DISCONTINUITY`.
    ts_demux: Option<TsDemuxState>,
    /// The track specs `ts_demux` has reported, by track id.
    ts_specs: BTreeMap<TrackId, TrackSpec>,
    /// The init segment last synthesized from `ts_specs`; a new
    /// [`Output::Init`] goes out only when a re-synthesis differs from it.
    last_ts_init: Option<Vec<u8>>,
    delivered_parts: BTreeSet<(broadcast_hls::MediaSequence, broadcast_hls::PartIndex)>,
    delivered_segments: BTreeSet<broadcast_hls::MediaSequence>,
    discontinuous_msns: BTreeSet<broadcast_hls::MediaSequence>,
    discontinuity_emitted: BTreeSet<broadcast_hls::MediaSequence>,
    byte_range_cursor: BTreeMap<String, u64>,
    delivered_ranges: BTreeMap<String, Vec<(u64, u64)>>,

    outstanding_fetches: u64,
    /// Part/Segment fetches handed out and not yet answered, at most
    /// [`ClientBounds::max_outstanding_resource_fetches`].
    issued: BTreeSet<ResourceId>,
    /// Failed fetches waiting for a free slot to be asked for again.
    retry_queue: VecDeque<ResourceId>,
    /// The closed segments of the last playlist that were not requested
    /// because every fetch slot was taken, resumed from `next` as slots free.
    deferred: Option<DeferredSegments>,
    /// Set by [`Self::request_resource`] when it had no free slot.
    slots_full: bool,
    saw_endlist: bool,
    end_emitted: bool,
    last_full_playlist: Option<MediaPlaylist>,
    /// `EXT-X-MEDIA-SEQUENCE` of the previous playlist: RFC 8216 §6.2.2
    /// forbids it ever decreasing, so a smaller one is an origin restart
    /// (see [`Self::restart_after_regression`]).
    last_media_sequence: Option<broadcast_hls::MediaSequence>,
    /// The older views received in a row (see [`Self::waits_out_older_copy`]).
    older_views: Option<OlderViews>,
    /// The segments that left the live window.
    history: History,
    /// The newest position listed on this timeline, and when it was first listed.
    front: Option<Front>,
    /// Where the undated older list ended that came first since the front last moved, or that
    /// was played last.
    older_end: Option<broadcast_hls::MediaSequence>,
    /// The playlist asked for last is a delta.
    delta_asked: bool,
    /// Deltas refused since one was last applied.
    delta_refusals: u32,
    /// The `EXTINF` duration each segment declared, so the media its bytes
    /// actually carry can be compared with it once demuxed.
    segment_durations: BTreeMap<broadcast_hls::MediaSequence, DecimalSeconds>,
    /// The media span accumulated per (segment, track) while that segment's
    /// bytes are processed.
    duration_spans:
        BTreeMap<(broadcast_hls::MediaSequence, u32), (Timescale, i64, i64, MediaPreference)>,
    /// The segment whose bytes are being processed right now, so a drain can
    /// attribute the samples it sees to it.
    draining_msn: Option<broadcast_hls::MediaSequence>,
    errors_dropped: usize,
    ts_init_fed: Option<InitId>,
    /// The furthest position listed on this timeline.
    last_position: Option<(broadcast_hls::MediaSequence, usize)>,
    /// The playlist being read starts a timeline of its own.
    restarted: bool,
    /// What the fetches a restart withdrew asked for.
    withdrawn: BTreeMap<ResourceId, Asked>,
    /// When a restart last asked for a number by another URI.
    renamed_at: Option<Instant>,
    /// The Segments asked for again because the last restart withdrew them.
    asked_again: BTreeSet<ResourceId>,
    /// The time between two renames in which a Segment asked for again did not come.
    outpaced: Option<Duration>,
}

/// What an [`HlsClient`] is configured by: the playlist it follows and how it
/// chooses variants.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct HlsClientConfig {
    /// The ISO BMFF reader's hostile-input caps for every init and segment.
    pub isobmff_limits: isobmff::Limits,
    /// The Media (or Master) Playlist URL to follow.
    pub playlist_url: Url,
    /// How a Master Playlist's variant is chosen.
    pub variant_policy: abr::Policy,
    /// The URL relative playlist URIs resolve against until the first playlist
    /// response says otherwise; `None` resolves against `playlist_url`.
    pub playlist_base: Option<Url>,
    /// Hostile-input bounds: the playlist byte size and segment count the
    /// parser accepts, and the largest resource body [`HlsClient::on_resource`]
    /// accepts (audit 20 finding 41, issue #2852).
    pub limits: Limits,
    /// The caller's bounds for the classic-TS demuxer (the PES ceiling, the
    /// probe backlogs and the unattributed buffer). A caller whose segments
    /// arrive over a network sets a PES ceiling.
    pub ts_demux: TsDemuxLimits,
    /// What each damage report means: `Report` (the default for everything)
    /// publishes it as [`Output::Damage`] and keeps playing; `Fail` stops the
    /// client at the report and returns [`crate::client::Error::Damage`]
    /// carrying it.
    pub damage_policy: broadcast_core::damage::DamagePolicy,
    /// How far a segment's demuxed media may differ from its `EXTINF` before
    /// it is reported ([`Output::Damage`], `MediaUnitDamaged`): `None` (the
    /// default) never compares, so no number is chosen by the library. A
    /// caller sets a tolerance it can justify for its own content; one frame
    /// of a 30 fps segment is `Duration::from_millis(34)`.
    pub segment_duration_tolerance: Option<core::time::Duration>,
    /// The memory and pacing bounds, the output queue bound among them; see
    /// [`ClientBounds`].
    pub bounds: ClientBounds,
}

impl HlsClientConfig {
    /// A config following `playlist_url` with the default [`abr::Policy`],
    /// demuxing classic-TS segments within the caller's `ts_demux` bounds, the
    /// parser `limits`, the [`ClientBounds`] (whose `max_queued_output_bytes`
    /// is the output bound) and the ISO BMFF reader's `isobmff_limits`.
    pub fn new(
        playlist_url: Url,
        ts_demux: TsDemuxLimits,
        limits: Limits,
        bounds: ClientBounds,
        isobmff_limits: isobmff::Limits,
    ) -> Self {
        HlsClientConfig {
            playlist_url,
            variant_policy: abr::Policy::default(),
            playlist_base: None,
            isobmff_limits,
            limits,
            ts_demux,
            damage_policy: broadcast_core::damage::DamagePolicy::default(),
            segment_duration_tolerance: None,
            bounds,
        }
    }

    /// Replace [`HlsClientConfig::limits`].
    #[must_use]
    pub fn with_limits(mut self, limits: Limits) -> Self {
        self.limits = limits;
        self
    }

    /// Replace the output queue bound, `bounds.max_queued_output_bytes`.
    #[must_use]
    pub fn with_max_queued_output_bytes(mut self, bytes: NonZeroUsize) -> Self {
        self.bounds.max_queued_output_bytes = bytes;
        self
    }

    /// Replace [`HlsClientConfig::variant_policy`].
    #[must_use]
    pub fn with_variant_policy(mut self, variant_policy: abr::Policy) -> Self {
        self.variant_policy = variant_policy;
        self
    }

    /// Set what each damage report means (see [`HlsClientConfig::damage_policy`]).
    #[must_use]
    pub fn with_damage_policy(
        mut self,
        damage_policy: broadcast_core::damage::DamagePolicy,
    ) -> Self {
        self.damage_policy = damage_policy;
        self
    }

    /// Set [`HlsClientConfig::segment_duration_tolerance`].
    #[must_use]
    pub fn with_segment_duration_tolerance(
        mut self,
        segment_duration_tolerance: Option<core::time::Duration>,
    ) -> Self {
        self.segment_duration_tolerance = segment_duration_tolerance;
        self
    }

    /// Replace [`HlsClientConfig::playlist_base`].
    #[must_use]
    pub fn with_playlist_base(mut self, playlist_base: Url) -> Self {
        self.playlist_base = Some(playlist_base);
        self
    }
}

impl HlsClient {
    /// Create a new client from `config`, seeding the first
    /// [`Action::FetchPlaylist`] (a plain, non-blocking GET — the client does
    /// not yet know whether the origin supports blocking reload).
    pub fn new(config: HlsClientConfig) -> Self {
        let playlist_url = config.playlist_url;
        let mut pending_actions = VecDeque::new();
        pending_actions.push_back(Action::FetchPlaylist(super::action::PlaylistRequest {
            url: playlist_url.clone(),
            blocking: None,
            skip: false,
        }));
        Self {
            playlist_url,
            base_override: config.playlist_base,
            variant_policy: config.variant_policy,
            limits: config.limits,
            isobmff_limits: config.isobmff_limits,
            ts_demux_limits: config.ts_demux,
            damage_policy: config.damage_policy,
            segment_duration_tolerance: config.segment_duration_tolerance,
            reported_diagnostics: BTreeSet::new(),
            bounds: config.bounds,
            master: None,
            pending_actions,
            pending_errors: VecDeque::new(),
            wait_anchor: None,
            pending_outputs: WeightedQueue::new(output_weight),
            max_queued_output_bytes: config.bounds.max_queued_output_bytes,
            inits: BTreeMap::new(),
            next_init_id: 0,
            init_target: None,
            announced_init: None,
            msn_init: BTreeMap::new(),
            playlist_maps: Vec::new(),
            map_source_ids: BTreeMap::new(),
            map_index: BTreeMap::new(),
            last_fmp4_specs: None,
            pending_demux: VecDeque::new(),
            key_ids: BTreeMap::new(),
            key_urls: BTreeMap::new(),
            key_material: BTreeMap::new(),
            keys_in_flight: BTreeSet::new(),
            segment_crypto: BTreeMap::new(),
            pending_keyed: Vec::new(),
            next_key_id: 0,
            full_reload_requested: false,
            resource_failures: FailureCounter::new(),
            playlist_failures: Attempts::default(),
            requested: BTreeSet::new(),
            resource_requests: BTreeMap::new(),
            fulfilled: BTreeSet::new(),
            joined: false,
            ts_demux: None,
            ts_specs: BTreeMap::new(),
            last_ts_init: None,
            delivered_parts: BTreeSet::new(),
            delivered_segments: BTreeSet::new(),
            discontinuous_msns: BTreeSet::new(),
            discontinuity_emitted: BTreeSet::new(),
            byte_range_cursor: BTreeMap::new(),
            delivered_ranges: BTreeMap::new(),
            outstanding_fetches: 0,
            issued: BTreeSet::new(),
            retry_queue: VecDeque::new(),
            deferred: None,
            slots_full: false,
            saw_endlist: false,
            end_emitted: false,
            last_full_playlist: None,
            last_media_sequence: None,
            older_views: None,
            history: History::default(),
            front: None,
            older_end: None,
            delta_asked: false,
            delta_refusals: 0,
            segment_durations: BTreeMap::new(),
            duration_spans: BTreeMap::new(),
            draining_msn: None,
            errors_dropped: 0,
            ts_init_fed: None,
            last_position: None,
            restarted: false,
            withdrawn: BTreeMap::new(),
            renamed_at: None,
            asked_again: BTreeSet::new(),
            outpaced: None,
        }
    }

    /// The Media Playlist URL this client is following.
    pub fn playlist_url(&self) -> &Url {
        &self.playlist_url
    }

    /// Set the URL relative playlist URIs resolve against: the final URL of the next playlist
    /// response after redirects (RFC 3986 section 5.1.3). Reloads keep requesting
    /// [`HlsClient::playlist_url`]; the base is cleared when the client switches to another
    /// playlist URL. A pull client that follows redirects uses this per response (the config's
    /// [`HlsClientConfig::playlist_base`] is only the initial value).
    pub fn set_playlist_base(&mut self, base: Url) {
        self.base_override = Some(base);
    }

    fn base(&self) -> &Url {
        self.base_override.as_ref().unwrap_or(&self.playlist_url)
    }

    /// Whether a playlist carrying `EXT-X-ENDLIST` has been processed (the stream is VOD or
    /// has finished).
    pub fn endlist_seen(&self) -> bool {
        self.saw_endlist
    }

    /// Whether the answer to the fetch handed out for the Part or Segment `id` is still wanted.
    /// An origin that restarts withdraws the fetches of the old timeline, also when the new one
    /// asks for the same number by another URI or key: after each playlist a host drops those
    /// it still has queued or in flight. Only when the URIs change with every playlist, or sooner
    /// than media arrives, does the answer of an earlier one stay good.
    #[must_use]
    pub fn awaits(&self, id: ResourceId) -> bool {
        self.requested.contains(&id)
            && !self.fulfilled.contains(&id)
            && !self.withdrawn.contains_key(&id)
    }

    fn asked(&self, id: ResourceId) -> Option<Asked> {
        let (url, byte_range) = self.resource_requests.get(&id)?.clone();
        let msn = resource_msn(&id)?;
        let crypto = self.segment_crypto.get(&msn);
        let slot = self.msn_init.get(&msn).and_then(|id| self.inits.get(id));
        Some(Asked {
            url,
            byte_range,
            read_by: ReadBy {
                key: crypto.and_then(|c| Some((self.key_urls.get(&c.key_id)?.clone(), c.iv))),
                init: slot.map(|slot| (slot.url.clone(), slot.byte_range)),
            },
        })
    }

    /// Keep in [`Self::withdrawn`] only the fetches whose number the new timeline asks for by
    /// another name, and none when names changed lately too: they change with every playlist.
    /// Names that change again before what was withdrawn for the last change came would keep
    /// all media out: from then on an answer by an older name is good, unless its key or its
    /// `EXT-X-MAP` changed. Only a Segment shows it: a Part is late whenever it is slow.
    fn settle_withdrawn(&mut self, target_duration: u32, now: Option<Instant>) {
        let mut withdrawn = core::mem::take(&mut self.withdrawn);
        let late = withdrawn.keys().any(|id| self.asked_again.contains(id));
        withdrawn.retain(|id, was| self.asked(*id).is_some_and(|asked| asked != *was));
        if withdrawn.is_empty() {
            return;
        }
        let last = core::mem::replace(&mut self.renamed_at, now);
        let elapsed = last
            .zip(now)
            .map(|(last, now)| now.saturating_duration_since(last));
        if elapsed.is_some_and(|elapsed| elapsed < self.patience(target_duration)) {
            return;
        }
        let mut outpaced = elapsed.is_some() && elapsed <= self.outpaced;
        if late {
            self.outpaced = elapsed;
            outpaced = true;
        }
        if outpaced {
            withdrawn.retain(|id, was| {
                self.asked(*id)
                    .is_some_and(|asked| asked.read_by != was.read_by)
            });
        }
        self.asked_again = withdrawn
            .keys()
            .filter(|id| matches!(id, ResourceId::Segment { .. }))
            .copied()
            .collect();
        self.withdrawn = withdrawn;
    }

    /// `EXT-X-TARGETDURATION` in seconds of the last full media playlist, `None` before one
    /// was processed.
    pub fn target_duration_secs(&self) -> Option<u32> {
        self.last_full_playlist.as_ref().map(|p| p.target_duration)
    }

    /// Switch to a different variant by index (stall switching).
    pub fn select_variant(&mut self, index: usize) -> Result<()> {
        let variants_len = self
            .master
            .as_ref()
            .ok_or(Error::NoSuchVariant { index })?
            .variants
            .len();
        if index >= variants_len {
            return Err(Error::NoSuchVariant { index });
        }
        let url = self
            .master
            .as_ref()
            .and_then(|m| m.variants.get(index))
            .and_then(|v| v.uri.clone())
            .ok_or(Error::NoSuchVariant { index })?;
        self.restart_after_regression()?;
        self.history = History::default();
        self.restarted = false;
        self.withdrawn.clear();
        self.asked_again.clear();
        self.outpaced = None;
        self.front = None;
        self.older_end = None;
        self.delta_refusals = 0;
        self.pending_actions.clear();
        self.playlist_url = url.clone();
        self.base_override = None;
        self.pending_actions
            .push_back(Action::FetchPlaylist(super::action::PlaylistRequest {
                url,
                blocking: None,
                skip: false,
            }));
        if let Some(m) = &mut self.master {
            m.chosen = index;
        }
        Ok(())
    }

    /// Drain the next IO [`Action`] the caller must perform, if any.
    pub fn poll(&mut self) -> Option<Action> {
        if self.output_backlogged()
            && !matches!(self.pending_actions.front(), Some(Action::Wait(_)) | None)
        {
            return None;
        }
        self.wait_anchor = None;
        self.pending_actions.pop_front()
    }

    /// The `Wait` hint at the front of the action queue, as a `Duration`;
    /// `None` when the next queued action is a fetch (or nothing is queued). A
    /// wait is queued BEHIND the fetches `on_playlist` queued with it, so it is
    /// reported only once those have been drained with [`Self::poll`].
    /// Peeking never consumes it, and the core never reads a clock.
    pub fn next_wait(&self) -> Option<core::time::Duration> {
        match self.pending_actions.front() {
            Some(Action::Wait(wait)) => Some(*wait),
            _ => None,
        }
    }

    /// The absolute deadline of the queued `Wait`, on the caller's own clock
    /// (a [`Instant`], the same one every fetch callback takes): `None`
    /// unless a wait is at the front of the queue (see [`Self::next_wait`]).
    ///
    /// The deadline is anchored the first time this is called for a given wait
    /// (`now` + the wait) and every later call returns that SAME instant, until
    /// the wait is drained with [`Self::poll`]. Re-querying after unrelated
    /// wake-ups therefore never re-arms the timer. The core has no clock of its
    /// own, so "when the wait was scheduled" is the caller's `now` at the first
    /// query: query as soon as the wait reaches the front.
    pub fn next_deadline(&mut self, now: Instant) -> Option<Instant> {
        let wait = self.next_wait()?;
        let anchor = *self.wait_anchor.get_or_insert(now);
        Some(anchor.saturating_add(wait))
    }

    /// Hand one report to the caller's policy: publish it, or stop feeding
    /// with the same report inside [`Error::Damage`].
    fn publish_damage(&mut self, damage: broadcast_core::damage::Damage) -> Result<()> {
        match self.damage_policy.admit(damage) {
            Ok(damage) => {
                self.pending_outputs.push_back(Output::Damage(damage));
                Ok(())
            }
            Err(error) => Err(Error::Damage(error)),
        }
    }

    /// Report each playlist diagnostic the parser recorded, once per
    /// (kind, line text): a live reload of the same malformed tag is one
    /// report, not one per reload.
    ///
    /// The severity is the cost to the viewer: a dangling segment tag drops
    /// the segment it would have described, while a bad `PROGRAM-DATE-TIME`
    /// or a `DATERANGE` without `START-DATE` only loses metadata.
    fn report_playlist_diagnostics(&mut self, playlist: &MediaPlaylist) -> Result<()> {
        for diagnostic in &playlist.diagnostics {
            let (severity, what) = match diagnostic.kind {
                ParseDiagnosticKind::DanglingSegmentTags => (
                    broadcast_core::damage::Severity::Degraded,
                    "HLS segment tag",
                ),
                ParseDiagnosticKind::InvalidProgramDateTime => (
                    broadcast_core::damage::Severity::Informational,
                    "HLS PROGRAM-DATE-TIME",
                ),
                ParseDiagnosticKind::DateRangeWithoutStartDate => (
                    broadcast_core::damage::Severity::Informational,
                    "HLS date range",
                ),
                // A diagnostic a newer parser adds: it recorded a defect it
                // could not apply, so it is reported as metadata it skipped.
                _ => (
                    broadcast_core::damage::Severity::Informational,
                    "HLS playlist tag",
                ),
            };
            let key = diagnostic_key(diagnostic.kind.name(), &diagnostic.line);
            if self.reported_diagnostics.len() >= self.bounds.max_reported_diagnostics {
                self.reported_diagnostics.clear();
            }
            if !self.reported_diagnostics.insert(key) {
                continue;
            }
            let damage = broadcast_core::damage::Damage::new(
                broadcast_core::damage::DamageKind::MetadataSkipped,
                severity,
                what,
            );
            self.publish_damage(damage)?;
        }
        Ok(())
    }

    /// Report the segments a forward-continuing reload jumped over: the new
    /// window's first Media Sequence Number is later than the one after the
    /// previous window's last, and nothing ever requests the numbers between.
    fn report_media_sequence_gap(&mut self, playlist: &MediaPlaylist) -> Result<()> {
        let Some(previous) = &self.last_full_playlist else {
            return Ok(());
        };
        let Some(expected) = previous.msn.checked_add(index_u64(previous.segments.len())) else {
            return Ok(());
        };
        if playlist.msn <= expected {
            return Ok(());
        }
        let damage = broadcast_core::damage::Damage::new(
            broadcast_core::damage::DamageKind::MediaUnitDropped,
            broadcast_core::damage::Severity::Degraded,
            "HLS media sequence",
        )
        .with_ordinal(expected.value());
        self.publish_damage(damage)
    }

    /// Record the media span this drain saw per track, so the segment's whole
    /// span can be compared with its `EXTINF` once its bytes have all been
    /// processed (a resource arrives in pieces, and the classic-TS demuxer
    /// holds one access unit back; only the accumulated span is the segment).
    fn note_durations(&mut self, samples: &BTreeMap<TrackId, Vec<Sample>>, specs: &[TrackSpec]) {
        let Some(id_msn) = self.draining_msn else {
            return;
        };
        for (track_id, list) in samples {
            let Some(spec) = specs.iter().find(|spec| spec.track_id == *track_id) else {
                continue;
            };
            for sample in list {
                let Some(timing) = sample.timing else {
                    continue;
                };
                let (Some(start), Some(duration)) = (timing.pts(), timing.duration()) else {
                    continue;
                };
                let end = start.saturating_add(i64::from(duration));
                let entry = self
                    .duration_spans
                    .entry((id_msn, track_id.value()))
                    .or_insert((
                        spec.timescale,
                        start,
                        end,
                        MediaPreference::of(&spec.config),
                    ));
                entry.1 = entry.1.min(start);
                entry.2 = entry.2.max(end);
            }
        }
    }

    /// Compare a completed segment's demuxed media span with the `EXTINF` it
    /// declared, when the caller set a tolerance.
    ///
    /// The span is the stating track's ([`stating_track`], the rule the
    /// segmenters state a segment's duration by: video, then audio, then any
    /// other), from its first sample's presentation time to the end of its
    /// last, in that track's own timescale — audio that outlasts the video is
    /// not part of the stated duration.
    fn check_declared_duration(&mut self, id: ResourceId) -> Result<()> {
        let ResourceId::Segment { msn } = id else {
            return Ok(());
        };
        let Some(tolerance) = self.segment_duration_tolerance else {
            return Ok(());
        };
        let spans: Vec<(u32, Timescale, i64, i64, MediaPreference)> = self
            .duration_spans
            .iter()
            .filter(|((key, _), _)| *key == msn)
            .map(|((_, track), (timescale, start, end, preference))| {
                (*track, *timescale, *start, *end, *preference)
            })
            .collect();
        let stale: Vec<(broadcast_hls::MediaSequence, u32)> = self
            .duration_spans
            .keys()
            .filter(|(key, _)| *key == msn)
            .copied()
            .collect();
        for key in stale {
            self.duration_spans.remove(&key);
        }
        let Some(expected) = self.segment_durations.get(&msn).copied() else {
            return Ok(());
        };
        let measured: Vec<(MediaPreference, u64)> = spans
            .iter()
            .map(|&(_, _, start, end, preference)| {
                (
                    preference,
                    u64::try_from(end.saturating_sub(start)).unwrap_or(0),
                )
            })
            .collect();
        let Some(&(track, timescale, start, end, _)) =
            stating_track(None, &measured).and_then(|index| spans.get(index))
        else {
            return Ok(());
        };
        let span = end.saturating_sub(start);
        let actual = span as f64 / f64::from(timescale.get());
        if (actual - expected.get()).abs() <= tolerance.as_secs_f64() {
            return Ok(());
        }
        let damage = broadcast_core::damage::Damage::new(
            broadcast_core::damage::DamageKind::MediaUnitDamaged,
            broadcast_core::damage::Severity::Degraded,
            "HLS segment duration",
        )
        .with_track(broadcast_core::ids::TrackId::new(track))
        .with_media_time(broadcast_core::damage::MediaTimeRange::new(
            timescale,
            start,
            start.saturating_add(span),
        ))
        .with_ordinal(msn.value());
        self.publish_damage(damage)
    }

    /// Queued [`Output`] weight: sample bytes, one for every other output.
    pub fn queued_output_bytes(&self) -> usize {
        self.pending_outputs.weight()
    }

    /// Whether the queued output has reached the caller's bound, so [`Self::poll`]
    /// hands out no fetch until [`Self::next_output`] drains it.
    #[must_use]
    pub fn output_backlogged(&self) -> bool {
        self.pending_outputs.is_full(self.max_queued_output_bytes)
    }

    /// Drain the next [`Output`] event, if any.
    pub fn next_output(&mut self) -> Option<Output> {
        self.pending_outputs.pop_front()
    }

    /// [`Self::on_playlist_at`] for a caller without a clock. An undated older list is then
    /// played at once, as if the origin had restarted.
    ///
    /// # Errors
    /// As [`Self::on_playlist_at`].
    pub fn on_playlist(&mut self, bytes: &[u8]) -> Result<()> {
        self.feed_playlist(bytes, None)
    }

    /// Feed a freshly fetched Media Playlist response that arrived at `now`.
    ///
    /// An older list without dates, of segments listed before, is left alone while newer media
    /// came within [`ClientBounds::max_older_list_targets`]: it is the answer of an edge that is behind.
    ///
    /// # Errors
    /// [`Error::PlaylistNotUtf8`] / [`Error::PlaylistParse`] on malformed
    /// input.
    pub fn on_playlist_at(&mut self, bytes: &[u8], now: Instant) -> Result<()> {
        self.feed_playlist(bytes, Some(now))
    }

    fn feed_playlist(&mut self, bytes: &[u8], now: Option<Instant>) -> Result<()> {
        let delta_asked = core::mem::take(&mut self.delta_asked);
        self.withdrawn.clear();
        let outcome = self.accept_playlist(bytes, now);
        match &outcome {
            Ok(()) => self.playlist_failures.reset(),
            Err(Error::PlaylistNotUtf8(_) | Error::PlaylistParse(_)) if delta_asked => {
                self.delta_refusals = self.delta_refusals.saturating_add(1);
                self.ensure_playlist_reload();
            }
            Err(_) => {}
        }
        outcome
    }

    fn finish_playlist(&mut self, playlist: MediaPlaylist, next_msn: broadcast_hls::MediaSequence) {
        // A Playlist that differs from the one loaded before has changed; the
        // first one counts as changed too (RFC 8216bis §6.3.4).
        let changed = self
            .last_full_playlist
            .as_ref()
            .is_none_or(|held| *held != playlist);
        if playlist.endlist {
            self.saw_endlist = true;
        } else {
            // Issue #717 slice 1 fix: block only when the origin actually
            // advertises `CAN-BLOCK-RELOAD=YES` — `low_latency.is_some()`
            // alone is not enough (an origin sending `CAN-BLOCK-RELOAD=NO`
            // still carries parts/PART-INF, e.g. while ramping up support).
            let open_parts = playlist.open_segment.as_ref().map_or(0, |o| o.parts.len());
            let has_parts = playlist
                .low_latency
                .as_ref()
                .is_some_and(|ll| ll.part_target.is_some())
                || open_parts > 0
                || playlist.segments.iter().any(|seg| !seg.parts.is_empty());
            let blocking = playlist
                .low_latency
                .as_ref()
                .filter(|ll| ll.can_block_reload)
                .map(|_| BlockingReload {
                    msn: next_msn,
                    part: has_parts.then(|| {
                        broadcast_hls::PartIndex::new(u32::try_from(open_parts).unwrap_or(u32::MAX))
                    }),
                });
            let position = Some((next_msn, open_parts));
            let advances = position > self.last_position && !self.restarted;
            self.last_position = self.last_position.max(position);
            self.restarted = false;
            let can_skip = playlist
                .low_latency
                .as_ref()
                .and_then(|ll| ll.can_skip_until)
                .is_some();
            let skip = can_skip
                && self.last_full_playlist.is_some()
                && self.delta_refusals < self.bounds.max_delta_refusals;
            self.delta_asked = skip;
            self.pending_actions
                .push_back(Action::FetchPlaylist(super::action::PlaylistRequest {
                    url: self.playlist_url.clone(),
                    blocking,
                    skip,
                }));
            if blocking.is_none() || !advances {
                let wait = if blocking.is_none() && changed {
                    changed_reload_wait(&playlist, &self.bounds)
                } else {
                    reload_wait(playlist.target_duration, &self.bounds)
                };
                self.pending_actions.push_back(Action::Wait(wait));
            }
        }

        self.prune(&playlist);
        self.remember_departed(Some(&playlist));
        self.last_full_playlist = Some(playlist);
        self.pump_fetch_slots();
    }

    fn plan_join_and_lag(
        &mut self,
        playlist: &MediaPlaylist,
    ) -> Result<Option<broadcast_hls::MediaSequence>> {
        // An older view of the same stream must never make the client deliver
        // backwards: its segments below the previous window are skipped.
        let mut lag_floor: Option<broadcast_hls::MediaSequence> = None;
        if self.last_media_sequence.is_some() {
            match self.continuity(playlist) {
                Continuity::Restart => self.restart_after_regression()?,
                Continuity::OlderWindow => {
                    lag_floor = self.last_full_playlist.as_ref().map(|p| p.msn);
                }
                // A window that continues forwards but starts past the next
                // Media Sequence Number has jumped over segments: nothing
                // requests them, so they are lost and reported here.
                Continuity::Continues => self.report_media_sequence_gap(playlist)?,
                // What a live copy lists before the newest window was asked for
                // when it was listed, or passed over at the join.
                Continuity::Lagging if !playlist.endlist => {
                    lag_floor = self.last_media_sequence;
                }
                Continuity::Lagging => {}
            }
        }
        // A lagging copy never lowers the high-water mark.
        self.last_media_sequence = Some(
            self.last_media_sequence
                .map_or(playlist.msn, |p| p.max(playlist.msn)),
        );
        self.forget_keys_below(playlist.msn);

        if !self.joined {
            self.joined = true;
            self.join_start(playlist)?;
        }
        Ok(lag_floor)
    }

    fn accept_master_playlist(&mut self, text: &str) -> Result<bool> {
        if PlaylistKind::of(text) != PlaylistKind::Multivariant {
            return Ok(false);
        }
        let master = MasterPlaylist::parse(text, &self.limits).map_err(Self::playlist_error)?;
        if !master.defines.is_empty() {
            return Err(Error::UnsupportedDefine);
        }
        let base = self.base().clone();
        let variants = self.variant_infos(&master, &base);
        let renditions = self.rendition_infos(&master, &base);
        let chosen = abr::choose_variant(
            &variants
                .iter()
                .map(|v| v.variant.clone())
                .collect::<Vec<_>>(),
            &self.variant_policy,
        );
        let Some(variant) = variants.get(chosen).map(|v| v.variant.clone()) else {
            return Err(Error::NoSuchVariant { index: chosen });
        };
        let Some(chosen_url) = variants.get(chosen).and_then(|v| v.uri.clone()) else {
            return Err(Error::NoSuchVariant { index: chosen });
        };
        let selection = MasterSelection {
            variant,
            variants,
            chosen,
            renditions,
        };
        self.pending_outputs
            .push_back(Output::Master(selection.clone()));
        self.master = Some(selection);
        self.playlist_url = chosen_url.clone();
        self.base_override = None;
        self.pending_actions.clear();
        self.pending_actions
            .push_back(Action::FetchPlaylist(super::action::PlaylistRequest {
                url: chosen_url,
                blocking: None,
                skip: false,
            }));
        Ok(true)
    }

    /// Every `EXT-X-STREAM-INF` whose URI resolves, in playlist order.
    fn variant_infos(&mut self, master: &MasterPlaylist, base: &Url) -> Vec<VariantInfo> {
        master
            .variants
            .iter()
            .filter_map(|v| {
                let resolved = self.fetch_url(base, &v.uri)?;
                Some(VariantInfo {
                    uri: Url::parse(&resolved).ok(),
                    variant: abr::Variant::new_declared(
                        abr::Bandwidth::from(v.bandwidth),
                        v.average_bandwidth,
                        v.resolution,
                        v.codecs.clone(),
                    ),
                    audio_group: v.audio.clone(),
                    subtitles_group: v.subtitles.clone(),
                })
            })
            .collect()
    }

    /// Every `EXT-X-MEDIA` rendition; one without a URI keeps a `None` url
    /// (RFC 8216 §4.3.4.1 — it is carried in the variant itself).
    fn rendition_infos(&mut self, master: &MasterPlaylist, base: &Url) -> Vec<RenditionInfo> {
        master
            .media
            .iter()
            .map(|m| RenditionInfo {
                media_type: m.media_type,
                group_id: m.group_id.clone(),
                name: m.name.clone(),
                language: m.language.clone(),
                default: m.default,
                autoselect: m.autoselect,
                url: m.uri.as_deref().and_then(|u| self.fetch_url(base, u)),
            })
            .collect()
    }

    /// The open segment's parts, or the typed reason this client will not
    /// take them: an unusable `EXT-X-MAP`, or encryption it does not do.
    fn accept_open_segment(
        &mut self,
        next_msn: broadcast_hls::MediaSequence,
        open: &broadcast_hls::OpenSegment,
        open_key: Option<&broadcast_hls::SharedKey>,
        first_error: &mut Option<Error>,
    ) -> Result<()> {
        if let Some(e) = open.map.as_ref().and_then(|m| self.unusable_map(m)) {
            first_error.get_or_insert(e);
            return Ok(());
        }
        match open_key {
            Some(key) => {
                first_error.get_or_insert(Error::UnsupportedEncryption {
                    method: key.method,
                    what: "encrypted partial segments",
                });
                Ok(())
            }
            None => {
                let outcome = self.process_open_segment(next_msn, open);
                absorb(first_error, outcome)
            }
        }
    }

    /// Fetch what `#EXT-X-PRELOAD-HINT` points at ahead of its playlist
    /// (RFC 8216bis §4.4.5.3), so the next part or init is already in flight.
    fn prefetch_preload_hint(
        &mut self,
        playlist: &MediaPlaylist,
        next_msn: broadcast_hls::MediaSequence,
        first_error: &mut Option<Error>,
    ) -> Result<()> {
        let hints = playlist
            .low_latency
            .iter()
            .flat_map(|ll| ll.preload_hints());
        for hint in hints {
            match hint.hint_type {
                PreloadHintType::Part => {
                    self.prefetch_hinted_part(playlist, next_msn, &hint, first_error);
                }
                PreloadHintType::Map => self.prefetch_hinted_map(&hint, first_error)?,
                // RFC 8216bis §4.4.5.3 defines only PART/MAP today; a future
                // hint type is not prefetched (`PreloadHintType` is
                // `#[non_exhaustive]`).
                _ => {}
            }
        }
        Ok(())
    }

    /// Request the hinted next part of the open segment, unless it is already
    /// in flight or delivered.
    fn prefetch_hinted_part(
        &mut self,
        playlist: &MediaPlaylist,
        next_msn: broadcast_hls::MediaSequence,
        hint: &PreloadHint,
        first_error: &mut Option<Error>,
    ) {
        let part_idx = playlist
            .open_segment
            .as_ref()
            .map(|o| index_u64(o.parts.len()))
            .unwrap_or(0);
        let part_index = broadcast_hls::PartIndex::new(u32::try_from(part_idx).unwrap_or(u32::MAX));
        let id = ResourceId::Part {
            msn: next_msn,
            part: part_index,
        };
        if self.requested.contains(&id) || self.delivered_parts.contains(&(next_msn, part_index)) {
            return;
        }
        let Ok(url) = url_ref::resolve_http(self.base(), &hint.uri) else {
            return;
        };
        match Self::hint_byte_range(url.as_str(), hint) {
            Ok(byte_range) => self.request_resource(id, url, byte_range),
            Err(error) => {
                first_error.get_or_insert(error);
            }
        }
    }

    /// Request the hinted `EXT-X-MAP` as if the playlist had carried it.
    fn prefetch_hinted_map(
        &mut self,
        hint: &PreloadHint,
        first_error: &mut Option<Error>,
    ) -> Result<()> {
        let range = match Self::hint_byte_range(&hint.uri, hint) {
            Ok(range) => range,
            Err(error) => {
                first_error.get_or_insert(error);
                return Ok(());
            }
        };
        let map = MapTag {
            uri: hint.uri.clone(),
            byte_range: range.map(|range| SubRange {
                length: range.len(),
                offset: Some(range.offset()),
            }),
            extra_attrs: Vec::new(),
        };
        let outcome = self.ensure_init_requested(&map);
        absorb(first_error, outcome)
    }

    /// Report a delta update this client could not use, naming `what` was
    /// lost and the media sequence number it stood for.
    fn report_delta_damage(
        &mut self,
        what: &'static str,
        msn: broadcast_hls::MediaSequence,
    ) -> Result<()> {
        let damage = broadcast_core::damage::Damage::new(
            broadcast_core::damage::DamageKind::MetadataSkipped,
            broadcast_core::damage::Severity::Degraded,
            what,
        )
        .with_ordinal(msn.value());
        self.publish_damage(damage)
    }

    /// Move what the held view lists and `next` does not into [`Self::history`].
    fn remember_departed(&mut self, next: Option<&MediaPlaylist>) {
        if let Some(held) = self.last_full_playlist.take() {
            self.history.depart(
                &held,
                next,
                self.bounds.max_copy_lag,
                self.bounds.max_remembered_segments,
            );
        }
    }

    /// Whether new media came within [`ClientBounds::max_older_list_targets`] before `now`.
    fn media_came_lately(&self, now: Instant) -> bool {
        let (Some(held), Some(at)) = (
            &self.last_full_playlist,
            self.front.and_then(|front| front.at),
        ) else {
            return false;
        };
        now.saturating_duration_since(at) < self.patience(held.target_duration)
    }

    fn patience(&self, target_duration: u32) -> Duration {
        Duration::from_secs(u64::from(target_duration.max(1)))
            .saturating_mul(self.bounds.max_older_list_targets)
            .min(self.bounds.max_copy_lag)
    }

    /// Whether to leave an undated older list ([`History::lists`]) that ends before `next_msn`
    /// alone: new media came lately, or the list has not moved on and holds none. Otherwise it
    /// is played: a list that moves is better than none.
    fn waits_for_newer(&mut self, next_msn: broadcast_hls::MediaSequence, lately: bool) -> bool {
        if lately {
            self.older_end.get_or_insert(next_msn);
            return true;
        }
        self.older_end.replace(next_msn) == Some(next_msn)
    }

    /// Whether the older list waited for ([`Self::waits_for_newer`]) has moved on so far that
    /// it now overlaps the list held, and is still all there is.
    fn older_list_took_over(
        &self,
        playlist: &MediaPlaylist,
        next_msn: broadcast_hls::MediaSequence,
        lately: bool,
    ) -> bool {
        !lately
            && !playlist.endlist
            && self.older_end.is_some_and(|end| next_msn > end)
            && self.front.is_some_and(|front| next_msn < front.next)
    }

    /// Note how far the list just taken goes; a timeline of its own starts a new front.
    fn advance_front(
        &mut self,
        playlist: &MediaPlaylist,
        next: broadcast_hls::MediaSequence,
        own_timeline: bool,
        at: Option<Instant>,
    ) {
        let parts = playlist.open_segment.as_ref().map_or(0, |o| o.parts.len());
        let moved = |front: Front| (next, parts) > (front.next, front.parts);
        let brings_media = || !self.history.knows_the_end_of(playlist);
        if own_timeline || self.front.is_none_or(moved) && brings_media() {
            self.front = Some(Front { next, parts, at });
            self.older_end = None;
        }
        let goes_on = |held: &MediaPlaylist| {
            let held_next = held.msn.checked_add(index_u64(held.segments.len()));
            held_next.is_some_and(|held_next| playlist.msn < held_next && held_next < next)
        };
        if self.last_full_playlist.as_ref().is_some_and(goes_on) {
            self.older_end = None;
        }
    }

    fn accept_playlist(&mut self, bytes: &[u8], now: Option<Instant>) -> Result<()> {
        let text = core::str::from_utf8(bytes)?;
        if self.accept_master_playlist(text)? {
            return Ok(());
        }
        let playlist = MediaPlaylist::parse(text, &self.limits).map_err(Self::playlist_error)?;
        if !playlist.defines.is_empty() {
            return Err(Error::UnsupportedDefine);
        }
        let delta_msn = playlist.msn;
        let is_delta = playlist.skip.is_some();
        let playlist = self.merge_delta(playlist);
        if playlist.skip.is_none() && playlist.msn > delta_msn {
            self.report_delta_damage("HLS delta update over the segment bound", playlist.msn)?;
        }
        if playlist.skip.is_some() {
            // The delta could not be spliced into the view this client holds:
            // the reload it stands for is lost, a full playlist is requested
            // instead, and the caller is told what the fallback cost.
            self.report_delta_damage("HLS delta update", playlist.msn)?;
            return Err(self.request_full_playlist(&playlist));
        }
        self.full_reload_requested = false;
        if is_delta {
            self.delta_refusals = 0;
        }
        self.report_playlist_diagnostics(&playlist)?;
        let segment_keys = playlist.segment_key_results()?;
        if let Some(Err(e)) = segment_keys.first()
            && segment_keys.iter().all(|r| r.is_err())
        {
            return Err(Error::PlaylistParse(e.clone()));
        }
        let open_key = if playlist.open_segment.is_some() {
            playlist.open_segment_key()?
        } else {
            None
        };
        // `EXT-X-MEDIA-SEQUENCE` is an unbounded remote `u64`: every MSN
        // derived below is `media_sequence + index` with `index <
        // segments.len()`, so proving the end fits proves them all. Computed
        // before any state is mutated, so a hostile sequence number cannot
        // poison the high-water mark or drop key material before rejection.
        let next_msn = playlist
            .msn
            .checked_add(index_u64(playlist.segments.len()))
            .ok_or(Error::MediaSequenceOverflow {
                msn: playlist.msn,
                segments: playlist.segments.len(),
            })?;
        let lately = now.is_some_and(|now| self.media_came_lately(now));
        let old_list = !playlist.endlist
            && self.last_full_playlist.as_ref().is_some_and(|held| {
                next_msn <= held.msn
                    && self
                        .history
                        .lists(&playlist, held, self.bounds.max_copy_lag)
            });
        if old_list && now.is_some() && self.waits_for_newer(next_msn, lately) {
            self.ensure_playlist_reload();
            self.pending_actions.push_back(Action::Wait(reload_wait(
                playlist.target_duration,
                &self.bounds,
            )));
            return Ok(());
        }
        let took_over = self.older_list_took_over(&playlist, next_msn, lately);
        if took_over && self.continuity(&playlist) == Continuity::Lagging {
            self.restart_after_regression()?;
        }
        if self.waits_out_older_copy(&playlist, next_msn)? {
            return Ok(());
        }
        let mut first_error: Option<Error> = None;
        let lag_floor = self.plan_join_and_lag(&playlist)?;
        let own_timeline = self.last_full_playlist.is_none() && !old_list && !took_over;
        self.advance_front(&playlist, next_msn, own_timeline, now);
        self.playlist_maps = self.map_entries(&playlist, text, next_msn);

        self.deferred = None;
        self.retry_queue.clear();
        if let Some(next) =
            self.process_segments(&playlist, &segment_keys, lag_floor, 0, &mut first_error)?
        {
            self.deferred = Some(DeferredSegments {
                next,
                keys: segment_keys,
                lag_floor,
            });
        }

        if let Some(open) = &playlist.open_segment {
            self.accept_open_segment(next_msn, open, open_key.as_ref(), &mut first_error)?;
        }

        self.pump_init_fetch();

        self.prefetch_preload_hint(&playlist, next_msn, &mut first_error)?;
        self.settle_withdrawn(playlist.target_duration, now);

        self.finish_playlist(playlist.clone(), next_msn);
        if let Err(error) = self.resume_waiting() {
            self.push_pending_error(error);
        }
        self.maybe_emit_end_of_stream()?;
        match first_error {
            Some(e) => Err(e),
            None => Ok(()),
        }
    }

    /// Whether a wholly older view is a copy of the timeline held: the time between its last
    /// segment and the first one held is the media time of the segments missing between them,
    /// to within one segment, and no more than [`ClientBounds::max_copy_lag`]. Such a view
    /// catches up by itself. An origin that restarted took its numbers back without taking its
    /// clock back as far, or the reverse.
    fn is_copy(&self, older: &MediaPlaylist) -> bool {
        let Some(held) = &self.last_full_playlist else {
            return false;
        };
        let last = older.segments.len().saturating_sub(1);
        let (Some(from_ms), Some(to_ms), Some(from)) = (
            segment_date_ms(older, last),
            segment_date_ms(held, 0),
            older.msn.checked_add(index_u64(last)),
        ) else {
            return false;
        };
        let durations = || {
            let segments = older.segments.iter().chain(&held.segments);
            segments.map(|s| duration_ms(s.duration))
        };
        let (Some(shortest), Some(longest)) = (durations().min(), durations().max()) else {
            return false;
        };
        let (Some(missing), Ok(gap)) = (
            held.msn.checked_distance_from(from),
            u64::try_from(to_ms.saturating_sub(from_ms)),
        ) else {
            return false;
        };
        gap.saturating_add(longest) >= missing.saturating_mul(shortest)
            && gap <= missing.saturating_mul(longest).saturating_add(longest)
            && Duration::from_millis(gap) <= self.bounds.max_copy_lag
    }

    /// Whether a live `playlist` ending before `next_msn` is a wholly older view
    /// ([`Continuity::OlderWindow`]) to be left alone: nothing of it is taken, the
    /// view already held stays the one later playlists are compared with, and the
    /// next reload is queued.
    ///
    /// A cache hands out older copies ([`Self::is_copy`]) until it catches up. An
    /// older view that is no copy and has itself moved on by [`OLDER_VIEW_SEGMENTS`] is
    /// an origin that restarted with an earlier date, and is joined like any other
    /// restart. So is whatever is still older once older views have been received in a
    /// row for [`ClientBounds::max_copy_lag`], by the waits between the reloads.
    fn waits_out_older_copy(
        &mut self,
        playlist: &MediaPlaylist,
        next_msn: broadcast_hls::MediaSequence,
    ) -> Result<bool> {
        let continuity = self.continuity(playlist);
        let older = matches!(continuity, Continuity::OlderWindow | Continuity::Lagging);
        if playlist.endlist || !older {
            self.older_views = None;
            return Ok(false);
        }
        let wait = reload_wait(playlist.target_duration, &self.bounds);
        let views = self.older_views.get_or_insert(OlderViews {
            from: next_msn,
            waited: Duration::ZERO,
        });
        views.waited = views.waited.saturating_add(wait);
        let expired = views.waited > self.bounds.max_copy_lag;
        if continuity == Continuity::Lagging && !expired {
            return Ok(false);
        }
        let copy = self.is_copy(playlist);
        let moved_on = self.older_views.as_mut().is_some_and(|views| {
            if copy || next_msn < views.from {
                views.from = next_msn;
            }
            next_msn
                .checked_distance_from(views.from)
                .is_some_and(|moved| moved >= OLDER_VIEW_SEGMENTS)
        });
        if moved_on || expired {
            self.restart_after_regression()?;
            return Ok(false);
        }
        self.ensure_playlist_reload();
        self.pending_actions.push_back(Action::Wait(wait));
        Ok(true)
    }

    /// Queue a reload that does not ask for a delta, because the delta just
    /// received cannot be merged into a full view (no baseline, or it no
    /// longer covers the skipped range). Returns the error to report.
    fn request_full_playlist(&mut self, delta: &MediaPlaylist) -> Error {
        if self.full_reload_requested {
            self.pending_actions.push_back(Action::Wait(reload_wait(
                delta.target_duration,
                &self.bounds,
            )));
        }
        self.full_reload_requested = true;
        self.delta_refusals = self.delta_refusals.saturating_add(1);
        self.pending_actions
            .push_back(Action::FetchPlaylist(super::action::PlaylistRequest {
                url: self.playlist_url.clone(),
                blocking: None,
                skip: false,
            }));
        Error::DeltaNotMergeable {
            msn: delta.msn,
            skipped_segments: delta.skip.as_ref().map_or(0, |s| s.skipped_segments),
        }
    }

    /// Queue a plain playlist reload unless one is already queued. For a
    /// driver that has just dropped a response the core rejected before it
    /// could schedule the next reload itself.
    pub fn ensure_playlist_reload(&mut self) -> bool {
        if self
            .pending_actions
            .iter()
            .any(|a| matches!(a, Action::FetchPlaylist(_)))
        {
            return false;
        }
        self.pending_actions
            .push_back(Action::FetchPlaylist(super::action::PlaylistRequest {
                url: self.playlist_url.clone(),
                blocking: None,
                skip: false,
            }));
        true
    }

    /// Request a Media Initialization Section again after a failed fetch
    /// ([`Self::on_abandoned`] with [`ResourceId::Init`]). A live playlist's next
    /// reload does this by itself; a VOD playlist (`EXT-X-ENDLIST`) has no
    /// further reload, so its driver calls this. `false` when there is
    /// nothing to retry (an init is in flight, or none failed).
    pub fn retry_init(&mut self) -> bool {
        if self
            .inits
            .values()
            .any(|slot| slot.fetch == InitFetch::InFlight)
        {
            return false;
        }
        let failed: Vec<InitId> = self
            .inits
            .iter()
            .filter(|(_, slot)| slot.fetch == InitFetch::Failed)
            .map(|(id, _)| *id)
            .collect();
        for id in &failed {
            if let Some(slot) = self.inits.get_mut(id) {
                slot.fetch = InitFetch::Wanted;
            }
        }
        self.pump_init_fetch();
        !failed.is_empty()
    }

    /// Request a Part/Segment again after a failed fetch ([`Self::on_abandoned`]
    /// or an [`Error`] from [`Self::on_resource`]) without a playlist reload:
    /// a VOD playlist (`EXT-X-ENDLIST`) has no further reload to do it. `false`
    /// when there is nothing to retry (the fetch is in flight, the resource
    /// was accepted, or it left the window).
    pub fn retry_resource(&mut self, id: ResourceId) -> bool {
        if self.requested.contains(&id) {
            return false;
        }
        let Some((url, byte_range)) = self.resource_requests.get(&id).cloned() else {
            return false;
        };
        if !self.issued.contains(&id)
            && self.issued.len() >= self.bounds.max_outstanding_resource_fetches.get()
        {
            if !self.retry_queue.contains(&id) {
                self.retry_queue.push_back(id);
            }
            return true;
        }
        self.request_resource(id, url, byte_range);
        true
    }

    /// Give up on a Part/Segment that cannot be fetched and carry on with the
    /// next one: it is never requested again, the timeline restarts (held-back
    /// final access units of the old one are flushed first) and
    /// [`Output::Discontinuity`] follows, so the consumer re-syncs across the
    /// gap. No-op for [`ResourceId::Init`], which cannot be skipped.
    ///
    /// The loss is published as [`Output::Damage`]
    /// ([`broadcast_core::damage::DamageKind::MediaUnitDropped`]) because the
    /// content that resource carried never reaches the player; the cause is
    /// the caller's [`SkipReason`].
    ///
    /// # Errors
    /// [`Error::Damage`] when the caller's policy says this report means stop.
    pub fn skip_resource(&mut self, id: ResourceId) -> Result<()> {
        self.skip_resource_due_to(id, SkipReason::Unusable)
    }

    /// [`Self::skip_resource`] with the cause named, so the report says why
    /// the segment or part was lost (a 404, a 410, a timeout).
    ///
    /// # Errors
    /// [`Error::Damage`] when the caller's
    /// [`damage_policy`](HlsClientConfig::damage_policy) says this report
    /// means stop.
    pub fn skip_resource_due_to(&mut self, id: ResourceId, reason: SkipReason) -> Result<()> {
        if !matches!(id, ResourceId::Init) {
            let (what, msn) = match id {
                ResourceId::Segment { msn } => (reason.segment(), msn),
                ResourceId::Part { msn, .. } => (reason.part(), msn),
                ResourceId::Init => return Ok(()),
            };
            let damage = broadcast_core::damage::Damage::new(
                broadcast_core::damage::DamageKind::MediaUnitDropped,
                broadcast_core::damage::Severity::Degraded,
                what,
            )
            .with_ordinal(msn.value());
            self.publish_damage(damage)?;
        }
        self.forget_resource(id)
    }

    /// Mark `id` delivered and restart the timeline across the gap it leaves.
    fn forget_resource(&mut self, id: ResourceId) -> Result<()> {
        match id {
            ResourceId::Init => return Ok(()),
            ResourceId::Segment { msn } => {
                self.delivered_segments.insert(msn);
            }
            ResourceId::Part { msn, part } => {
                self.delivered_parts.insert((msn, part));
            }
        }
        if self.requested.contains(&id) {
            self.outstanding_fetches = self.outstanding_fetches.saturating_sub(1);
        }
        self.requested.remove(&id);
        self.resource_requests.remove(&id);
        self.issued.remove(&id);
        self.pump_fetch_slots();
        let restarted = self.restart_ts_demux(id);
        self.emit_discontinuity();
        restarted?;
        self.maybe_emit_end_of_stream()
    }

    /// The `EXT-X-MAP`s of `playlist`, in playlist order, each with the key
    /// that encrypts it and the Media Sequence Number it first applies to.
    fn map_entries(
        &mut self,
        playlist: &MediaPlaylist,
        text: &str,
        next_msn: broadcast_hls::MediaSequence,
    ) -> Vec<MapEntry> {
        let keyed: BTreeMap<Arc<str>, Option<broadcast_hls::SharedKey>> =
            MediaPlaylist::keys_at_maps(text)
                .into_iter()
                .map(|(map, key)| (map_content_key(&map), key))
                .collect();
        self.map_source_ids.clear();
        self.map_index.clear();
        let mut entries: Vec<MapEntry> = Vec::new();
        let listed = playlist
            .segments
            .iter()
            .enumerate()
            .filter_map(|(i, s)| {
                s.map.as_ref().map(|m| {
                    (
                        m,
                        broadcast_hls::MediaSequence::new(playlist.msn.value() + index_u64(i)),
                    )
                })
            })
            .chain(
                playlist
                    .open_segment
                    .as_ref()
                    .and_then(|o| o.map.as_ref())
                    .map(|m| (m, next_msn)),
            );
        for (map, msn) in listed {
            let source = map.source_id();
            if self.map_source_ids.contains_key(&source) {
                continue;
            }
            let content = map_content_key(map.as_ref());
            let existing = self.map_index.get(&content).copied();
            self.map_source_ids.insert(source, content.clone());
            if existing.is_some() {
                continue;
            }
            let key = keyed.get(&content).cloned().unwrap_or_else(|| {
                if self.inits.is_empty() {
                    return None;
                }
                self.resolved_url(self.base(), &map.uri)
                    .ok()
                    .and_then(|url| self.init_slot_for(&url, &map.byte_range))
                    .and_then(|id| self.inits.get(&id))
                    .and_then(|slot| slot.encryption.clone())
            });
            self.map_index.insert(content, entries.len());
            entries.push(MapEntry {
                map: map.clone(),
                url: self.resolved_url(self.base(), &map.uri).ok(),
                encryption: key,
                first_msn: msn,
            });
        }
        entries
    }

    fn unusable_map(&self, map: &broadcast_hls::SharedMap) -> Option<Error> {
        self.map_entry_index(map)
            .and_then(|index| self.playlist_maps.get(index))
            .and_then(MapEntry::unusable)
    }

    /// The init slot holding the resource at `url` (resolved) with `byte_range`.
    /// The query is not part of the identity: a CDN that re-signs the map URI
    /// on every reload (as it does segment URIs, see [`without_query`]) still
    /// names the same init.
    fn init_slot_for(&self, url: &Url, byte_range: &Option<SubRange>) -> Option<InitId> {
        self.inits
            .iter()
            .find(|(_, slot)| {
                without_query(slot.url.as_str()) == without_query(url.as_str())
                    && slot.map.byte_range == *byte_range
            })
            .map(|(id, _)| *id)
    }

    /// The init slot for `map`, created (and queued for fetching) when the
    /// client has none for that resource yet; a slot whose fetch failed is
    /// queued again.
    fn init_for_map(&mut self, map: &broadcast_hls::SharedMap) -> Result<InitId> {
        let url = match self
            .map_entry_index(map)
            .and_then(|index| self.playlist_maps.get(index))
            .and_then(|entry| entry.url.clone())
        {
            Some(url) => url,
            None => self.resolved_url(self.base(), &map.uri)?,
        };
        if let Some(id) = self.init_slot_for(&url, &map.byte_range)
            && let Some(slot) = self.inits.get_mut(&id)
        {
            if slot.url != url {
                slot.url = url;
                slot.map = (**map).clone();
            }
            if slot.fetch == InitFetch::Failed {
                slot.fetch = InitFetch::Wanted;
            }
            return Ok(id);
        }
        let (key, first_msn) = self
            .map_entry_index(map)
            .and_then(|index| self.playlist_maps.get(index))
            .map_or((None, broadcast_hls::MediaSequence::ZERO), |e| {
                (e.encryption.clone(), e.first_msn)
            });
        while self.inits.len() >= self.bounds.max_init_slots {
            if !self.evict_oldest_unpinned(None) {
                return Err(Error::InitSlotsFull {
                    max: self.bounds.max_init_slots,
                });
            }
        }
        let byte_range = self.resolve_byte_range(url.as_str(), &map.byte_range)?;
        let crypto = match key.as_ref().and_then(|k| k.uri.as_deref().map(|u| (k, u))) {
            Some((key, uri)) => {
                let key_id = self.ensure_key_requested(uri)?;
                let iv = key.iv.unwrap_or_else(|| media_sequence_iv(first_msn));
                Some(SegmentCrypto { key_id, iv })
            }
            None => None,
        };
        let id = self.next_init_id;
        self.next_init_id = self.next_init_id.saturating_add(1);
        self.inits.insert(
            id,
            InitSlot {
                map: (**map).clone(),
                url,
                byte_range,
                encryption: key,
                crypto,
                fetch: InitFetch::Wanted,
                cipher: None,
                bytes: None,
                ts: false,
                skipped_reported: BTreeSet::new(),
                demux: None,
                init_events: SegmentEvents::default(),
                demux_error: None,
                specs: Vec::new(),
                tracks_known: false,
            },
        );
        Ok(id)
    }

    /// Start the next wanted init fetch unless one is already in flight:
    /// [`ResourceId::Init`] names the one in flight, so inits go one at a time,
    /// in the order the playlist needs them.
    fn pump_init_fetch(&mut self) {
        if self
            .inits
            .values()
            .any(|slot| slot.fetch == InitFetch::InFlight)
        {
            return;
        }
        let Some((id, slot)) = self
            .inits
            .iter_mut()
            .find(|(_, slot)| slot.fetch == InitFetch::Wanted)
        else {
            return;
        };
        slot.fetch = InitFetch::InFlight;
        let id = *id;
        let fetch = Action::FetchResource {
            id: ResourceId::Init,
            url: slot.url.clone(),
            byte_range: slot.byte_range,
        };
        self.init_target = Some(id);
        self.pending_actions.push_back(fetch);
        self.outstanding_fetches += 1;
    }

    /// Bind Media Sequence Number `msn` to the init of `map`, the one that
    /// applies to it (RFC 8216bis §4.4.4.5), creating that init on first use.
    fn bind_init(
        &mut self,
        msn: broadcast_hls::MediaSequence,
        map: Option<&broadcast_hls::SharedMap>,
    ) -> Result<()> {
        if let Some(map) = map {
            let id = self.init_for_map(map)?;
            self.msn_init.insert(msn, id);
        }
        Ok(())
    }

    /// The init slot a Part/Segment resource is demuxed with: the one its
    /// Media Sequence Number is bound to, else the newest.
    fn init_of(&self, id: &ResourceId) -> Option<InitId> {
        resource_msn(id)
            .and_then(|msn| self.msn_init.get(&msn).copied())
            .or_else(|| self.inits.keys().next_back().copied())
    }

    fn init_ready(&self, slot: Option<InitId>) -> bool {
        slot.and_then(|id| self.inits.get(&id))
            .is_some_and(|slot| slot.bytes.is_some())
    }

    /// Feed the bytes fetched for a previously requested [`ResourceId`]
    /// (`init`/part/segment). Part/Segment resources delivered before the
    /// init segment are buffered internally and demuxed once the init
    /// arrives — the caller's fetches may complete in any order.
    ///
    /// # Errors
    /// [`Error::UnrequestedResource`] if `id` was never requested (the
    /// `requested` bookkeeping — or, for `Init`, `init_uri` — has no record
    /// of it): a caller/driver bug, or a stale/duplicate delivery after the
    /// client already moved past this id.
    /// [`Error::Demux`] if the streaming MP4 stage refuses `bytes` (a damaged
    /// body is reported through [`Output::FragmentDamaged`], not this error).
    /// [`Error::DecryptFailed`] or [`Error::NotMedia`] may name another segment than `id`: one
    /// that waited behind `id` with its key, was decrypted now, and has to be fetched again.
    pub fn on_resource(&mut self, id: ResourceId, bytes: &[u8]) -> Result<()> {
        let outcome = self.accept_resource(id, bytes);
        if outcome.is_ok() {
            self.resource_failures.clear(&id);
        }
        self.issued.remove(&id);
        self.pump_fetch_slots();
        outcome?;
        self.resume_waiting()
    }

    fn accept_resource(&mut self, id: ResourceId, bytes: &[u8]) -> Result<()> {
        let was_requested = match id {
            ResourceId::Init => self.init_target.is_some(),
            ResourceId::Part { .. } | ResourceId::Segment { .. } => self.requested.contains(&id),
        };
        if !was_requested {
            return Err(Error::UnrequestedResource { id });
        }
        let duplicate = match id {
            ResourceId::Init => !self
                .init_target
                .and_then(|t| self.inits.get(&t))
                .is_some_and(|slot| slot.fetch == InitFetch::InFlight),
            ResourceId::Part { .. } | ResourceId::Segment { .. } => self.fulfilled.contains(&id),
        };
        if duplicate {
            return Err(Error::DuplicateResource { id });
        }
        self.outstanding_fetches = self.outstanding_fetches.saturating_sub(1);
        let max_bytes = if id == ResourceId::Init {
            self.limits
                .max_segment_bytes
                .min(self.bounds.max_init_bytes)
        } else {
            self.limits.max_segment_bytes
        };
        if bytes.len() > max_bytes {
            self.requested.remove(&id);
            if let Some(slot) = self.init_target.and_then(|t| self.inits.get_mut(&t)) {
                slot.fetch = InitFetch::Failed;
            }
            return Err(Error::ResourceTooLarge {
                id,
                len: bytes.len(),
                max: max_bytes,
            });
        }
        if id != ResourceId::Init {
            self.fulfilled.insert(id);
        }
        match id {
            ResourceId::Init => self.accept_init(bytes)?,
            ResourceId::Part { .. } | ResourceId::Segment { .. } => {
                let processed = match self.undelivered_span(id, bytes) {
                    Some(fresh) => self.accept_media_resource(id, fresh),
                    None => {
                        self.mark_delivered(id);
                        Ok(())
                    }
                };
                match processed {
                    Ok(()) => self.record_delivered(id, bytes.len()),
                    Err(e @ Error::PendingKeyedOverflow { .. })
                    | Err(e @ Error::PendingDemuxOverflow { .. }) => return Err(e),
                    Err(e) => {
                        self.fulfilled.remove(&id);
                        self.requested.remove(&id);
                        return Err(e);
                    }
                }
            }
        }
        self.maybe_emit_end_of_stream()?;
        Ok(())
    }

    fn mark_delivered(&mut self, id: ResourceId) {
        match id {
            ResourceId::Part { msn, part } => {
                self.delivered_parts.insert((msn, part));
            }
            ResourceId::Segment { msn } => {
                self.delivered_segments.insert(msn);
            }
            ResourceId::Init => {}
        }
    }

    fn accept_init(&mut self, bytes: &[u8]) -> Result<()> {
        let Some(target) = self.init_target else {
            return Ok(());
        };
        let Some(slot) = self.inits.get_mut(&target) else {
            return Ok(());
        };
        if slot.crypto.is_none() && !is_init_section(bytes) {
            slot.fetch = InitFetch::Failed;
            return Err(Error::InitUndecodable);
        }
        match slot.crypto {
            Some(crypto) => match self.key_material.get(&crypto.key_id).copied() {
                Some(KeyBytes(key)) => self.complete_encrypted_init(target, crypto, &key, bytes),
                None => {
                    slot.cipher = Some(bytes.to_vec());
                    slot.fetch = InitFetch::Arrived;
                    Ok(())
                }
            },
            None => self.complete_init(target, bytes),
        }
    }

    /// Take `plain` as the Media Initialization Section of `target`: emit it
    /// when it is the first the consumer sees, and replay the media that
    /// arrived before it.
    fn complete_init(&mut self, target: InitId, plain: &[u8]) -> Result<()> {
        let ts = isobmff::box_types::find_box(plain, &isobmff::init_segment::MOOV).is_none();
        if let Some(slot) = self.inits.get_mut(&target) {
            slot.bytes = Some(plain.to_vec());
            slot.cipher = None;
            slot.fetch = InitFetch::Ready;
            slot.ts = ts;
        }
        if !ts {
            self.install_demux(target, plain);
            if self.announced_init.is_none() {
                self.announce_init(target);
            }
        }
        self.pump_init_fetch();
        let buffered: Vec<_> = self.pending_demux.drain(..).collect();
        let mut waiting = VecDeque::new();
        let mut failure = None;
        for (bid, bbytes) in buffered {
            if failure.is_some() || !self.init_ready(self.init_of(&bid)) {
                waiting.push_back((bid, bbytes));
                continue;
            }
            if let Err(e) = self.finish_routed(bid, &bbytes) {
                self.fulfilled.remove(&bid);
                self.requested.remove(&bid);
                failure = Some(e);
            }
        }
        self.pending_demux = waiting;
        match failure {
            Some(e) => Err(e),
            None => Ok(()),
        }
    }

    /// Make `slot` the init the consumer sees: its [`Output::Init`] goes out
    /// unless it was the last one announced.
    fn announce_init(&mut self, slot: InitId) {
        if self.announced_init == Some(slot) {
            return;
        }
        let Some(bytes) = self.inits.get(&slot).and_then(|s| s.bytes.clone()) else {
            return;
        };
        self.pending_outputs.push_back(Output::Init(bytes));
        self.announced_init = Some(slot);
        self.last_fmp4_specs = None;
    }

    fn complete_encrypted_init(
        &mut self,
        target: InitId,
        crypto: SegmentCrypto,
        key: &[u8; KEY_LEN],
        cipher: &[u8],
    ) -> Result<()> {
        match decrypt_segment(ResourceId::Init, crypto, key, cipher) {
            Ok(plain) if !is_init_section(&plain) => {
                if let Some(slot) = self.inits.get_mut(&target) {
                    slot.fetch = InitFetch::Failed;
                }
                Err(Error::InitUndecodable)
            }
            Ok(plain) => self.complete_init(target, &plain),
            Err(e) => {
                if let Some(slot) = self.inits.get_mut(&target) {
                    slot.fetch = InitFetch::Failed;
                }
                Err(e)
            }
        }
    }

    /// Route a delivered Part/Segment: decrypt it first when its segment is
    /// AES-128 encrypted (holding the ciphertext until the key arrives).
    fn accept_media_resource(&mut self, id: ResourceId, bytes: &[u8]) -> Result<()> {
        // Samples this resource's bytes produce are attributed to it; a
        // segment is only complete once all of them have been seen, which is
        // where its declared `EXTINF` is checked.
        let previous = core::mem::replace(&mut self.draining_msn, resource_msn(&id));
        let outcome = if let ResourceId::Segment { msn } = id
            && let Some(crypto) = self.segment_crypto.get(&msn).copied()
        {
            match self.key_material.get(&crypto.key_id).copied() {
                Some(KeyBytes(key)) => decrypt_segment(id, crypto, &key, bytes)
                    .and_then(|plain| self.route_media_resource(id, &plain)),
                None => self.buffer_until_keyed(id, bytes),
            }
        } else {
            self.route_media_resource(id, bytes)
        };
        self.draining_msn = previous;
        outcome?;
        self.check_declared_duration(id)
    }

    /// Hold ciphertext until its key arrives, within
    /// [`ClientBounds::max_pending_keyed_bytes`]: the oldest waiting segments are dropped
    /// (and become requestable again) to make room, reported as
    /// [`Error::PendingKeyedOverflow`].
    fn buffer_until_keyed(&mut self, id: ResourceId, bytes: &[u8]) -> Result<()> {
        if bytes.len() > self.bounds.max_pending_keyed_bytes {
            self.fulfilled.remove(&id);
            self.requested.remove(&id);
            return Err(Error::PendingKeyedOverflow { dropped: id });
        }
        let mut held: usize = self.pending_keyed.iter().map(|(_, b)| b.len()).sum();
        let mut dropped: Option<ResourceId> = None;
        while held.saturating_add(bytes.len()) > self.bounds.max_pending_keyed_bytes
            && !self.pending_keyed.is_empty()
        {
            let (old_id, old) = self.pending_keyed.remove(0);
            held = held.saturating_sub(old.len());
            self.fulfilled.remove(&old_id);
            self.requested.remove(&old_id);
            dropped.get_or_insert(old_id);
        }
        self.pending_keyed.push((id, bytes.to_vec()));
        match dropped {
            Some(dropped) => Err(Error::PendingKeyedOverflow { dropped }),
            None => Ok(()),
        }
    }

    fn route_media_resource(&mut self, id: ResourceId, bytes: &[u8]) -> Result<()> {
        let recognised = if self.is_ts_segment(bytes) {
            segment::ts_structure(bytes)
        } else {
            segment::media_fragment(bytes) || segment::progressive_movie(bytes)
        };
        if !recognised {
            return Err(Error::NotMedia { id });
        }
        if self.is_ts_segment(bytes) {
            if self.ts_map_pending(&id) {
                self.buffer_until_init(id, bytes)
            } else {
                self.finish_ts_resource(id, bytes)
            }
        } else if !self.init_ready(self.init_of(&id)) {
            self.buffer_until_init(id, bytes)
        } else {
            self.finish_media_resource(id, bytes)
        }
    }

    /// Demux a body whose init is ready, by what the body is.
    fn finish_routed(&mut self, id: ResourceId, bytes: &[u8]) -> Result<()> {
        if self.is_ts_segment(bytes) {
            self.finish_ts_resource(id, bytes)
        } else {
            self.finish_media_resource(id, bytes)
        }
    }

    /// The init slot an `EXT-X-MAP` bound to the resource's segment names, if
    /// any: a TS body with no map is self-contained and needs none.
    fn bound_init(&self, id: &ResourceId) -> Option<InitId> {
        resource_msn(id).and_then(|msn| self.msn_init.get(&msn).copied())
    }

    /// A TS body whose segment has a map that has not arrived yet: the map's
    /// PAT and PMT must reach the demuxer first.
    fn ts_map_pending(&self, id: &ResourceId) -> bool {
        self.bound_init(id)
            .is_some_and(|slot| !self.init_ready(Some(slot)))
    }

    /// Hold a Part/Segment body until its init becomes ready, within
    /// [`ClientBounds::max_pending_demux_bytes`]: the oldest waiting bodies are dropped (and
    /// become requestable again) to make room, reported as
    /// [`Error::PendingDemuxOverflow`].
    fn buffer_until_init(&mut self, id: ResourceId, bytes: &[u8]) -> Result<()> {
        if bytes.len() > self.bounds.max_pending_demux_bytes {
            self.fulfilled.remove(&id);
            self.requested.remove(&id);
            return Err(Error::PendingDemuxOverflow { dropped: id });
        }
        let mut held: usize = self.pending_demux.iter().map(|(_, b)| b.len()).sum();
        let mut dropped: Option<ResourceId> = None;
        while held.saturating_add(bytes.len()) > self.bounds.max_pending_demux_bytes {
            let Some((old_id, old)) = self.pending_demux.pop_front() else {
                break;
            };
            held = held.saturating_sub(old.len());
            self.fulfilled.remove(&old_id);
            self.requested.remove(&old_id);
            dropped.get_or_insert(old_id);
        }
        self.pending_demux.push_back((id, bytes.to_vec()));
        match dropped {
            Some(dropped) => Err(Error::PendingDemuxOverflow { dropped }),
            None => Ok(()),
        }
    }

    /// Feed the key file fetched for an [`Action::FetchKey`]. Encrypted
    /// segments that arrived earlier are decrypted and demuxed in Media
    /// Sequence Number order.
    ///
    /// # Errors
    /// [`Error::UnrequestedKey`] for an unknown id or a key already held;
    /// [`Error::BadKeyLength`] unless `bytes` is exactly 16 octets;
    /// [`Error::DecryptFailed`] if a waiting segment does not decrypt, and
    /// [`Error::InitUndecodable`]/[`Error::DecryptFailed`] for a waiting init
    /// that does not decode; the init's failure never stops the queued
    /// segments from being decrypted, they wait for the refetched init.
    pub fn on_key(&mut self, id: KeyId, bytes: &[u8]) -> Result<()> {
        if !self.key_urls.contains_key(&id) || self.key_material.contains_key(&id) {
            return Err(Error::UnrequestedKey { id });
        }
        if self.keys_in_flight.remove(&id) {
            self.outstanding_fetches = self.outstanding_fetches.saturating_sub(1);
        }
        let key: [u8; KEY_LEN] = bytes.try_into().map_err(|_| Error::BadKeyLength {
            id,
            len: bytes.len(),
        })?;
        self.key_material.insert(id, KeyBytes(key));
        let waiting_inits: Vec<(InitId, SegmentCrypto)> = self
            .inits
            .iter()
            .filter(|(_, slot)| slot.fetch == InitFetch::Arrived)
            .filter_map(|(init, slot)| slot.crypto.filter(|c| c.key_id == id).map(|c| (*init, c)))
            .collect();
        let mut init_failure = None;
        for (init, crypto) in waiting_inits {
            let cipher = self
                .inits
                .get_mut(&init)
                .and_then(|slot| slot.cipher.take());
            if let Some(cipher) = cipher
                && let Err(e) = self.complete_encrypted_init(init, crypto, &key, &cipher)
            {
                init_failure.get_or_insert(e);
            }
        }
        if let Err(e) = self.decrypt_waiting(|key_id, _| key_id == id) {
            return Err(init_failure.unwrap_or(e));
        }
        self.maybe_emit_end_of_stream()?;
        init_failure.map_or(Ok(()), Err)
    }

    /// Decrypt the segments that waited for a key now held, in order, as far as `wanted` goes;
    /// one that fails is asked for again and those after it wait for it.
    fn decrypt_waiting(
        &mut self,
        wanted: impl Fn(KeyId, broadcast_hls::MediaSequence) -> bool,
    ) -> Result<()> {
        let ready_crypto = |msn: broadcast_hls::MediaSequence| {
            let crypto = self.segment_crypto.get(&msn).copied()?;
            let KeyBytes(key) = self.key_material.get(&crypto.key_id).copied()?;
            wanted(crypto.key_id, msn).then_some((crypto, key))
        };
        let mut ready: Vec<_> = self
            .pending_keyed
            .iter()
            .filter_map(|(id, _)| Some((resource_msn(id)?, *id)))
            .filter_map(|(msn, id)| Some((msn, id, ready_crypto(msn)?)))
            .collect();
        ready.sort_by_key(|(msn, ..)| *msn);
        for (_, id, (crypto, key)) in ready {
            let Some(at) = self.pending_keyed.iter().position(|(held, _)| *held == id) else {
                continue;
            };
            let (_, cipher) = self.pending_keyed.remove(at);
            let result = decrypt_segment(id, crypto, &key, &cipher)
                .and_then(|plain| self.route_media_resource(id, &plain));
            if let Err(e) = result {
                self.fulfilled.remove(&id);
                self.requested.remove(&id);
                return Err(e);
            }
        }
        Ok(())
    }

    /// The segments asked for that have not come.
    fn awaited_msns(&self) -> BTreeSet<broadcast_hls::MediaSequence> {
        self.requested
            .difference(&self.fulfilled)
            .filter_map(resource_msn)
            .collect()
    }

    /// Go on with the segments [`Self::decrypt_waiting`] left behind one that failed, once that
    /// one has come, or is no longer asked for.
    fn resume_waiting(&mut self) -> Result<()> {
        if self.pending_keyed.is_empty() {
            return Ok(());
        }
        let first = self.awaited_msns().first().copied();
        self.decrypt_waiting(|_, msn| first.is_none_or(|first| msn < first))?;
        self.maybe_emit_end_of_stream()
    }

    /// Report that fetching key `id` failed. The next [`Self::on_playlist`]
    /// requests it again; segments already waiting on it keep waiting.
    pub fn on_key_failure(&mut self, id: KeyId) {
        if self.keys_in_flight.remove(&id) {
            self.outstanding_fetches = self.outstanding_fetches.saturating_sub(1);
        }
    }

    /// Request key `uri` once per distinct URI; the id is stable for the life
    /// of the client.
    fn ensure_key_requested(&mut self, uri: &str) -> Result<KeyId> {
        let url = self.resolved_url(self.base(), uri)?;
        let id = match self.key_ids.get(&url) {
            Some(id) => *id,
            None => {
                let id = KeyId(self.next_key_id);
                self.next_key_id = self.next_key_id.saturating_add(1);
                self.key_ids.insert(url.clone(), id);
                self.key_urls.insert(id, url);
                id
            }
        };
        self.request_key(id);
        Ok(id)
    }

    /// Queue the fetch of key `id` unless it is held or already in flight.
    fn request_key(&mut self, id: KeyId) {
        let Some(url) = self.key_urls.get(&id).cloned() else {
            return;
        };
        if !self.key_material.contains_key(&id) && self.keys_in_flight.insert(id) {
            self.outstanding_fetches += 1;
            self.pending_actions.push_back(Action::FetchKey { id, url });
        }
    }

    /// Drop every key no segment of the window (nor the init) refers to, its
    /// in-flight fetch included: the per-URL maps would otherwise grow
    /// with every tokenised key URL, and a key behind a URI that returns
    /// after its segments left the window is fetched afresh.
    fn forget_keys_below(&mut self, first_msn: broadcast_hls::MediaSequence) {
        self.forget_crypto_below(first_msn);
        let mut live: BTreeSet<KeyId> = self
            .segment_crypto
            .range(first_msn..)
            .map(|(_, c)| c.key_id)
            .collect();
        live.extend(
            self.inits
                .values()
                .filter_map(|slot| slot.crypto.map(|c| c.key_id)),
        );
        let abandoned: Vec<KeyId> = self
            .keys_in_flight
            .iter()
            .copied()
            .filter(|id| !live.contains(id))
            .collect();
        for id in abandoned {
            self.keys_in_flight.remove(&id);
            self.outstanding_fetches = self.outstanding_fetches.saturating_sub(1);
            self.pending_actions
                .retain(|a| !matches!(a, Action::FetchKey { id: queued, .. } if *queued == id));
        }
        self.key_ids.retain(|_, id| live.contains(id));
        self.key_urls.retain(|id, _| live.contains(id));
        live.extend(self.segment_crypto.values().map(|c| c.key_id));
        self.key_material.retain(|id, _| live.contains(id));
    }

    /// Drop what decrypts the segments below `first_msn`, but for those still on their way
    /// whose key is held: without it their answers would read as damaged media.
    fn forget_crypto_below(&mut self, first_msn: broadcast_hls::MediaSequence) {
        let awaited = self.awaited_msns();
        let keys = &self.key_material;
        self.segment_crypto.retain(|msn, crypto| {
            *msn >= first_msn || awaited.contains(msn) && keys.contains_key(&crypto.key_id)
        });
    }

    /// Record the decryption parameters of encrypted segment `msn` and make
    /// sure its key is requested.
    fn prepare_encrypted_segment(
        &mut self,
        msn: broadcast_hls::MediaSequence,
        seg: &MediaSegment,
        key: &MediaKey,
        iframes_only: bool,
    ) -> Result<()> {
        let unsupported = |what| Error::UnsupportedEncryption {
            method: key.method,
            what,
        };
        if key.method != EncryptionMethod::Aes128 {
            return Err(unsupported("only METHOD=AES-128 is decrypted"));
        }
        if iframes_only {
            return Err(unsupported("EXT-X-I-FRAMES-ONLY with encryption"));
        }
        if !seg.parts.is_empty() {
            return Err(unsupported("encrypted partial segments"));
        }
        let Some(uri) = key.uri.as_deref() else {
            return Err(unsupported("key without URI"));
        };
        if let Some(existing) = self.segment_crypto.get(&msn).copied() {
            self.request_key(existing.key_id);
            return Ok(());
        }
        let id = self.ensure_key_requested(uri)?;
        let iv = key.iv.unwrap_or_else(|| media_sequence_iv(msn));
        self.segment_crypto
            .insert(msn, SegmentCrypto { key_id: id, iv });
        Ok(())
    }

    /// Demux + emit + mark-delivered for a Part/Segment resource, once the
    /// init segment is known to be available.
    fn finish_media_resource(&mut self, id: ResourceId, bytes: &[u8]) -> Result<()> {
        match id {
            ResourceId::Part { msn, part } => {
                self.emit_discontinuity_if_needed(msn);
                self.demux_and_emit(id, bytes)?;
                self.delivered_parts.insert((msn, part));
            }
            ResourceId::Segment { msn } => {
                self.emit_discontinuity_if_needed(msn);
                self.demux_and_emit(id, bytes)?;
                self.delivered_segments.insert(msn);
            }
            ResourceId::Init => {}
        }
        Ok(())
    }

    /// The classic-TS-HLS counterpart to [`Self::finish_media_resource`]:
    /// demux + emit + mark-delivered for a self-contained MPEG-TS Part/
    /// Segment resource — never buffered pending an init fetch, since
    /// [`Self::is_ts_segment`] only routes here once this playlist is known
    /// to advertise no `EXT-X-MAP` at all.
    fn finish_ts_resource(&mut self, id: ResourceId, bytes: &[u8]) -> Result<()> {
        match id {
            ResourceId::Part { msn, part } => {
                self.begin_ts_resource(id, msn)?;
                self.demux_and_emit_ts(id, bytes)?;
                self.delivered_parts.insert((msn, part));
            }
            ResourceId::Segment { msn } => {
                self.begin_ts_resource(id, msn)?;
                self.demux_and_emit_ts(id, bytes)?;
                self.release_ts_segment_end(id)?;
                self.delivered_segments.insert(msn);
            }
            ResourceId::Init => {}
        }
        Ok(())
    }

    /// `true` when `bytes` should be routed to [`Self::finish_ts_resource`]
    /// (classic MPEG-TS-segment HLS, issue #760) rather than the fMP4/CMAF
    /// path: this playlist has never advertised an `EXT-X-MAP` (no init
    /// fetch is outstanding or cached — [`Self::inits`] is empty; by the
    /// time any Part/Segment fetch response reaches [`Self::on_resource`],
    /// [`Self::on_playlist`] has already fully processed the playlist that
    /// requested it, including any map it carries, so this check is never
    /// stale) **and** `bytes` starts with the MPEG-TS sync byte — an
    /// fMP4/CMAF resource always starts with an ISOBMFF box
    /// (`ftyp`/`styp`/`moof`), never [`TS_SYNC_BYTE`] — the classic TS
    /// form has no `EXT-X-MAP` at all.
    fn is_ts_segment(&self, bytes: &[u8]) -> bool {
        if self.inits.is_empty() {
            bytes.first() == Some(&TS_SYNC_BYTE) || segment::ts_structure(bytes)
        } else {
            segment::ts_structure(bytes)
        }
    }

    /// Report that a fetch failed, as the caller observed it, and learn what
    /// to do next. The client counts consecutive failures per resource (and
    /// of the Playlist reload) against [`ClientBounds::max_segment_failures`]
    /// and [`ClientBounds::max_playlist_failures`]; the caller owns the retry
    /// delay and acts on the [`FailureVerdict`]. A failed Part/Segment keeps
    /// its fetch slot until it is retried ([`Self::retry_resource`], the next
    /// playlist) or skipped. A Media Initialization Section failure is
    /// counted but never given up on here: the caller's init policy governs.
    ///
    /// # Errors
    /// [`Error::Damage`] when a live segment is skipped and the caller's
    /// [`damage_policy`](HlsClientConfig::damage_policy) says that report
    /// means stop.
    pub fn on_failure(&mut self, fetch: FailedFetch, failure: Failure) -> Result<FailureVerdict> {
        match fetch {
            FailedFetch::Playlist => {
                self.on_abandoned(None);
                let attempt = self.playlist_failures.bump();
                if self.bounds.max_playlist_failures.exhausted(attempt) {
                    self.playlist_failures.reset();
                    return Ok(FailureVerdict::GiveUp { last: failure });
                }
                Ok(FailureVerdict::Retry { attempt })
            }
            FailedFetch::Resource(id) => {
                self.on_abandoned(Some(id));
                let recorded = self.resource_failures.record(id, Some(failure));
                if id == ResourceId::Init
                    || verdict(recorded.count, self.bounds.max_segment_failures) == Verdict::Retry
                {
                    return Ok(FailureVerdict::Retry {
                        attempt: recorded.count,
                    });
                }
                self.resource_failures.clear(&id);
                let last = recorded.status.unwrap_or(failure);
                if self.saw_endlist {
                    return Ok(FailureVerdict::GiveUp { last });
                }
                self.skip_resource_due_to(id, skip_reason(last))?;
                Ok(FailureVerdict::Skipped { last })
            }
        }
    }

    /// End the bookkeeping of a fetch that did not complete, without counting
    /// it as a failure (the caller dropped the connection, a reconnect
    /// abandoned it). Clears the id's "requested" bookkeeping
    /// so the next [`Self::on_playlist`] call naturally re-requests it (no
    /// automatic retry timer — the caller drives retry cadence). A failed
    /// Part/Segment keeps its fetch slot until it is retried
    /// ([`Self::retry_resource`], the next playlist) or skipped
    /// ([`Self::skip_resource`]), so a retry is never starved by later
    /// segments taking the slot.
    pub fn on_abandoned(&mut self, id: Option<ResourceId>) {
        if let Some(id) = id {
            self.outstanding_fetches = self.outstanding_fetches.saturating_sub(1);
            match id {
                ResourceId::Init => {
                    if let Some(slot) = self
                        .init_target
                        .and_then(|target| self.inits.get_mut(&target))
                        .filter(|slot| slot.fetch == InitFetch::InFlight)
                    {
                        slot.fetch = InitFetch::Failed;
                    }
                    self.pump_init_fetch();
                }
                other => {
                    self.requested.remove(&other);
                }
            }
        }
        if let Err(error) = self.maybe_emit_end_of_stream() {
            self.push_pending_error(error);
        }
    }

    // -- internals ------------------------------------------------------

    /// Classify a `broadcast_hls` parse failure: a bound the playlist broke is
    /// permanent ([`Error::PlaylistTooLarge`]), never a retryable parse error.
    fn playlist_error(error: broadcast_hls::Error) -> Error {
        match error {
            broadcast_hls::Error::TooLarge { what, len, max, .. } => {
                Error::PlaylistTooLarge { what, len, max }
            }
            other => Error::PlaylistParse(other),
        }
    }

    /// Reconstruct a full playlist view from an `EXT-X-SKIP` delta update
    /// (RFC 8216bis §4.4.5.2), by splicing the skipped prefix back in from
    /// the last playlist this client processed (itself a full view, merged or
    /// not). A merged playlist has `skip` cleared; if there is no baseline,
    /// or it doesn't cover the skipped range, the delta is returned as-is
    /// with `skip` still set, which [`Self::on_playlist`] answers by
    /// requesting a full playlist.
    fn merge_delta(&self, playlist: MediaPlaylist) -> MediaPlaylist {
        let Some(skip) = &playlist.skip else {
            return playlist;
        };
        if skip.skipped_segments == 0 {
            let mut merged = playlist;
            merged.skip = None;
            return merged;
        }
        let Some(prev) = &self.last_full_playlist else {
            return playlist;
        };
        if playlist.msn < prev.msn {
            return playlist;
        }
        let Ok(prefix_start) = usize::try_from(playlist.msn.value() - prev.msn.value()) else {
            return playlist;
        };
        // `skip.skipped_segments` (`EXT-X-SKIP`'s `SKIPPED-SEGMENTS`,
        // RFC 8216bis §4.4.5.2) is untrusted `u64` straight from the remote
        // origin's playlist text, with no upper bound enforced by
        // `broadcast_hls::MediaPlaylist::parse`. `usize::try_from` +
        // `checked_add` guard both the u64->usize narrowing and the
        // addition itself, so an adversarial/corrupt value falls through to
        // the same "can't merge, return the delta as-is" fallback as every
        // other guard in this function rather than panicking (debug) or
        // wrapping to a bogus, silently-wrong slice bound (release).
        let prefix_end = usize::try_from(skip.skipped_segments)
            .ok()
            .and_then(|skipped| prefix_start.checked_add(skipped));
        let Some(prefix) = prefix_end.and_then(|end| prev.segments.get(prefix_start..end)) else {
            return playlist;
        };
        let mut merged = playlist;
        let excess = prefix
            .len()
            .saturating_add(merged.segments.len())
            .saturating_sub(self.limits.max_segments);
        let from_prefix = excess.min(prefix.len());
        let from_delta = excess - from_prefix;
        let dropped_head = prev
            .segments
            .get(..prefix_start + from_prefix)
            .unwrap_or(&[]);
        let dropped_delta = merged.segments.get(..from_delta).unwrap_or(&[]);
        let carried = carried_key_tags(dropped_head.iter().chain(dropped_delta));
        let mut segments: Vec<MediaSegment> =
            Vec::with_capacity(prefix.len() - from_prefix + merged.segments.len() - from_delta);
        segments.extend_from_slice(&prefix[from_prefix..]);
        segments.extend(merged.segments.drain(from_delta..));
        if let Some(first) = segments.first_mut() {
            let mut tags = carried;
            tags.append(&mut first.pre_tags);
            first.pre_tags = tags;
        }
        merged.msn = merged
            .msn
            .checked_add(index_u64(excess))
            .unwrap_or(merged.msn);
        merged.segments = segments;
        merged.skip = None;
        merged
    }

    fn process_closed_segment(
        &mut self,
        msn: broadcast_hls::MediaSequence,
        seg: &MediaSegment,
        key: Option<&broadcast_hls::SharedKey>,
        iframes_only: bool,
    ) -> Result<()> {
        if seg.discontinuous {
            self.discontinuous_msns.insert(msn);
        }
        if self.delivered_segments.contains(&msn) {
            return Ok(());
        }
        if seg.gap
            && !self.requested.contains(&ResourceId::Segment { msn })
            && !self.has_delivered_part(msn)
        {
            self.pass_over_gap(msn, seg);
            return Ok(());
        }
        match key {
            Some(key) => self.prepare_encrypted_segment(msn, seg, key, iframes_only)?,
            None => {
                self.segment_crypto.remove(&msn);
            }
        }
        if seg.parts.is_empty() {
            // Either a genuinely non-LL segment (never had parts), OR an LL
            // segment whose parts were already fetched individually while it
            // was still open and whose *closed* rendering simply omits them
            // — RFC 8216bis does not require a closed segment to keep
            // listing `#EXT-X-PART` lines, and real origins commonly don't
            // (e.g. `multimux`'s: `MediaSegment.parts` is always empty for a
            // closed segment; only the still-open segment carries parts).
            // Detect the latter via `delivered_parts`: if any part for this
            // `msn` was ever delivered, every one of its non-`GAP` parts was
            // already requested while it was open (`process_open_segment`
            // requests every known part each time it's polled, so by the
            // time the segment closes none can have been missed) — fetching
            // the whole segment *as well* would demux and emit its samples a
            // second time. Caught by `multimux/tests/it/glass_to_glass.rs`
            // (issue #717 slice 5): every sample was double-delivered for
            // the first two segments of a real, live-paced run.
            if self.has_delivered_part(msn) {
                self.begin_ts_resource(ResourceId::Segment { msn }, msn)?;
                self.retry_undelivered_parts(msn);
                if self.undelivered_parts(msn).is_empty() {
                    self.delivered_segments.insert(msn);
                }
                return Ok(());
            }
            self.request_media(
                ResourceId::Segment { msn },
                msn,
                seg,
                &seg.uri,
                &seg.byte_range,
            )?;
            return Ok(());
        }

        let mut fully_accounted = true;
        for (i, part) in seg.parts.iter().enumerate() {
            let part_index = broadcast_hls::PartIndex::new(u32::try_from(i).unwrap_or(u32::MAX));
            if part.gap || self.delivered_parts.contains(&(msn, part_index)) {
                continue;
            }
            fully_accounted = false;
            let id = ResourceId::Part {
                msn,
                part: part_index,
            };
            if !self.request_media(id, msn, seg, &part.uri, &part.byte_range)? {
                return Ok(());
            }
        }
        if fully_accounted {
            self.delivered_segments.insert(msn);
        }
        Ok(())
    }

    /// Go on without a segment that has no media (`EXT-X-GAP`, RFC 8216bis
    /// §4.4.4.7: it SHOULD NOT be loaded). A discontinuity it carries holds for
    /// the next segment, which is what follows the last one played.
    fn pass_over_gap(&mut self, msn: broadcast_hls::MediaSequence, seg: &MediaSegment) {
        if self.discontinuous_msns.contains(&msn)
            && let Some(next) = msn.checked_next()
        {
            self.discontinuous_msns.insert(next);
        }
        self.skip_segment(msn, seg);
    }

    /// Request one segment or part of `seg` unless it is already in flight,
    /// binding its `EXT-X-MAP` first. `false` means the URI did not resolve
    /// against the playlist, so nothing further of this segment can be asked
    /// for either.
    fn request_media(
        &mut self,
        id: ResourceId,
        msn: broadcast_hls::MediaSequence,
        seg: &MediaSegment,
        uri: &str,
        byte_range: &Option<SubRange>,
    ) -> Result<bool> {
        if self.requested.contains(&id) {
            return Ok(true);
        }
        let Some(url) = self.segment_url(msn, uri) else {
            return Ok(false);
        };
        self.bind_init(msn, seg.map.as_ref())?;
        let byte_range = self.request_byte_range(id, url.as_str(), byte_range)?;
        self.request_resource(id, url, byte_range);
        Ok(true)
    }

    fn undelivered_parts(&self, msn: broadcast_hls::MediaSequence) -> Vec<ResourceId> {
        self.resource_requests
            .range(
                ResourceId::Part {
                    msn,
                    part: broadcast_hls::PartIndex::ZERO,
                }..=ResourceId::Part {
                    msn,
                    part: broadcast_hls::PartIndex::MAX,
                },
            )
            .map(|(id, _)| *id)
            .filter(|id| match id {
                ResourceId::Part { part, .. } => !self.delivered_parts.contains(&(msn, *part)),
                _ => false,
            })
            .collect()
    }

    fn retry_undelivered_parts(&mut self, msn: broadcast_hls::MediaSequence) {
        for id in self.undelivered_parts(msn) {
            self.retry_resource(id);
        }
    }

    fn has_delivered_part(&self, msn: broadcast_hls::MediaSequence) -> bool {
        self.delivered_parts
            .range((msn, broadcast_hls::PartIndex::ZERO)..=(msn, broadcast_hls::PartIndex::MAX))
            .next()
            .is_some()
    }

    fn covered_by_parts(&self, msn: broadcast_hls::MediaSequence) -> bool {
        self.has_delivered_part(msn) && self.undelivered_parts(msn).is_empty()
    }

    fn process_open_segment(
        &mut self,
        msn: broadcast_hls::MediaSequence,
        open: &OpenSegment,
    ) -> Result<()> {
        if open.discontinuous {
            self.discontinuous_msns.insert(msn);
        }
        for (i, part) in open.parts.iter().enumerate() {
            let part_index = broadcast_hls::PartIndex::new(u32::try_from(i).unwrap_or(u32::MAX));
            if part.gap || self.delivered_parts.contains(&(msn, part_index)) {
                continue;
            }
            let id = ResourceId::Part {
                msn,
                part: part_index,
            };
            if !self.requested.contains(&id) {
                let Some(url) = self.segment_url(msn, &part.uri) else {
                    return Ok(());
                };
                self.bind_init(msn, open.map.as_ref())?;
                let byte_range = self.request_byte_range(id, url.as_str(), &part.byte_range)?;
                self.request_resource(id, url, byte_range);
            }
        }
        Ok(())
    }

    fn ensure_init_requested(&mut self, map: &MapTag) -> Result<()> {
        self.init_for_map(&broadcast_hls::SharedMap::new(map.clone()))?;
        self.pump_init_fetch();
        Ok(())
    }

    /// The URL `uri` resolves to against `base`, or `None` (with the typed
    /// [`Error::UnresolvableReference`] pushed as this client's pending error)
    /// when the guarded resolver in `broadcast_net::url_ref` refuses it:
    /// a reference carrying an ASCII control character is never sanitised into
    /// a different URL and never requested (issue #2458).
    fn fetch_url(&mut self, base: &Url, uri: &str) -> Option<String> {
        match self.resolved_url(base, uri) {
            Ok(url) => Some(url.to_string()),
            Err(report) => {
                self.push_pending_error(report);
                None
            }
        }
    }

    /// The resolved URL, or the [`Error::UnresolvableReference`] to report for
    /// it — without reporting it, so a caller that fails the whole playlist
    /// (an unusable init) can return the error directly.
    fn resolved_url(&self, base: &Url, uri: &str) -> core::result::Result<Url, Error> {
        url_ref::resolve_http(base, uri).map_err(|source| Error::UnresolvableReference {
            uri: uri.to_string(),
            source,
        })
    }

    /// The URL segment URI `uri` (with its query, which the byte-range cursor
    /// keeps) resolves to, or `None` (with the report queued) when the guarded
    /// resolver refuses it: the segment stays unrequested instead of being
    /// silently renamed (issue #2458).
    fn segment_url(&mut self, msn: broadcast_hls::MediaSequence, uri: &str) -> Option<Url> {
        match url_ref::resolve_http(self.base(), uri) {
            Ok(url) => Some(url),
            Err(source) => {
                self.report_unresolvable(msn, uri, source);
                None
            }
        }
    }

    /// Report an unresolvable reference naming segment `msn`, and drop the
    /// segment's decryption parameters so a key it would have fetched is not
    /// left stranded.
    fn report_unresolvable(
        &mut self,
        msn: broadcast_hls::MediaSequence,
        uri: &str,
        source: broadcast_net::url_ref::Error,
    ) {
        self.segment_crypto.remove(&msn);
        self.push_pending_error(Error::UnresolvableReference {
            uri: uri.to_string(),
            source,
        });
    }

    /// Queue an error for [`Self::next_error`] within [`ClientBounds::max_pending_errors`].
    /// Once the real slots are full the last one becomes a counted
    /// [`Error::UnresolvableReferences`] and every further report increments
    /// it, so the queue is bounded whether or not the host drains it.
    fn push_pending_error(&mut self, error: Error) {
        let slots = self.bounds.max_pending_errors.saturating_sub(1);
        if self.pending_errors.len() < slots {
            self.pending_errors.push_back(error);
            return;
        }
        if self.bounds.max_pending_errors == 0 {
            self.errors_dropped = self.errors_dropped.saturating_add(1);
            return;
        }
        let unresolvable = matches!(error, Error::UnresolvableReference { .. });
        match self.pending_errors.back_mut() {
            Some(Error::UnresolvableReferences { count }) if unresolvable => *count += 1,
            Some(Error::FurtherErrors { count }) => *count += 1,
            Some(Error::UnresolvableReferences { count }) => {
                let merged = *count + 1;
                self.pending_errors.pop_back();
                self.pending_errors
                    .push_back(Error::FurtherErrors { count: merged });
            }
            _ if unresolvable => self
                .pending_errors
                .push_back(Error::UnresolvableReferences { count: 1 }),
            _ => self
                .pending_errors
                .push_back(Error::FurtherErrors { count: 1 }),
        }
    }

    /// How many errors were discarded because
    /// [`ClientBounds::max_pending_errors`] is zero: the queue then holds
    /// none, and this count is the only trace of them.
    #[must_use]
    pub fn errors_dropped(&self) -> usize {
        self.errors_dropped
    }

    /// The errors [`Self::poll`] and [`Self::next_output`] raise on the
    /// caller's behalf: every playlist reference the guarded resolver refused
    /// (issue #2458), in playlist order. Reported once, in order, and never
    /// turned into a fetch.
    pub fn next_error(&mut self) -> Option<Error> {
        self.pending_errors.pop_front()
    }

    /// Request the closed segments of `playlist` from index `from` in playlist
    /// order, stopping at the first one that finds every fetch slot taken;
    /// that index is returned so the work can resume when a slot frees.
    fn process_segments(
        &mut self,
        playlist: &MediaPlaylist,
        segment_keys: &[broadcast_hls::Result<Option<broadcast_hls::SharedKey>>],
        lag_floor: Option<broadcast_hls::MediaSequence>,
        from: usize,
        first_error: &mut Option<Error>,
    ) -> Result<Option<usize>> {
        for (i, seg) in playlist.segments.iter().enumerate().skip(from) {
            let msn = broadcast_hls::MediaSequence::new(playlist.msn.value() + index_u64(i));
            if lag_floor.is_some_and(|floor| msn < floor) {
                self.skip_segment(msn, seg);
                continue;
            }
            if let Some(e) = seg.map.as_ref().and_then(|m| self.unusable_map(m)) {
                self.skip_segment(msn, seg);
                first_error.get_or_insert(e);
                continue;
            }
            let key = match segment_keys.get(i) {
                Some(Ok(key)) => key.as_ref(),
                Some(Err(e)) => {
                    self.skip_segment(msn, seg);
                    first_error.get_or_insert(Error::PlaylistParse(e.clone()));
                    continue;
                }
                None => None,
            };
            if self.issued.len() >= self.bounds.max_outstanding_resource_fetches.get() {
                return Ok(Some(i));
            }
            self.segment_durations.insert(msn, seg.duration);
            self.slots_full = false;
            match self.process_closed_segment(msn, seg, key, playlist.iframes_only) {
                Ok(()) => {}
                Err(e @ Error::Damage(_)) => return Err(e),
                Err(Error::InitSlotsFull { .. }) => return Ok(Some(i)),
                Err(e) => {
                    self.skip_segment(msn, seg);
                    first_error.get_or_insert(e);
                }
            }
            if self.slots_full {
                return Ok(Some(i));
            }
        }
        Ok(None)
    }

    /// Hand out the fetches that were waiting for a slot: failed ones asked
    /// for again first, then the playlist's deferred segments in order.
    fn pump_fetch_slots(&mut self) {
        while self.issued.len() < self.bounds.max_outstanding_resource_fetches.get() {
            let Some(id) = self.retry_queue.pop_front() else {
                break;
            };
            if self.requested.contains(&id) {
                continue;
            }
            if let Some((url, byte_range)) = self.resource_requests.get(&id).cloned() {
                self.request_resource(id, url, byte_range);
            }
        }
        let Some(deferred) = self.deferred.take() else {
            return;
        };
        let Some(playlist) = self.last_full_playlist.take() else {
            return;
        };
        let mut first_error = None;
        let outcome = self.process_segments(
            &playlist,
            &deferred.keys,
            deferred.lag_floor,
            deferred.next,
            &mut first_error,
        );
        self.last_full_playlist = Some(playlist);
        match outcome {
            Ok(Some(next)) => {
                self.deferred = Some(DeferredSegments { next, ..deferred });
            }
            Ok(None) => {}
            Err(error) => self.push_pending_error(error),
        }
        if let Some(error) = first_error {
            self.push_pending_error(error);
        }
    }

    fn request_resource(&mut self, id: ResourceId, url: Url, byte_range: Option<ByteRange>) {
        if !self.issued.contains(&id)
            && self.issued.len() >= self.bounds.max_outstanding_resource_fetches.get()
        {
            self.slots_full = true;
            return;
        }
        self.issued.insert(id);
        self.requested.insert(id);
        self.resource_requests.insert(id, (url.clone(), byte_range));
        self.outstanding_fetches += 1;
        self.pending_actions.push_back(Action::FetchResource {
            id,
            url,
            byte_range,
        });
    }

    /// The range to fetch for `id`: the one already resolved when it was first
    /// requested, so a re-request after a failure cannot continue from a
    /// cursor the first request advanced.
    fn request_byte_range(
        &mut self,
        id: ResourceId,
        url: &str,
        br: &Option<SubRange>,
    ) -> Result<Option<ByteRange>> {
        if let Some((_, stored)) = self.resource_requests.get(&id) {
            return Ok(*stored);
        }
        self.resolve_byte_range(url, br)
    }

    /// Resolve a `PartSpec`/`MediaSegment`/`MapTag` `BYTERANGE` into an
    /// absolute [`ByteRange`] (`offset`, `length`), honouring the "omitted
    /// offset continues the previous sub-range of the same resource" rule
    /// (tracked per resolved URL). A zero `length` names no byte and resolves
    /// to `None`: the resource is fetched whole, as before this carried a
    /// range type that can be empty.
    ///
    /// # Errors
    /// [`Error::ByteRangeOverflow`] if `offset + length` (both taken
    /// straight from the untrusted remote playlist) overflows `u64` — see
    /// that variant's doc for why this is rejected rather than saturated.
    fn resolve_byte_range(
        &mut self,
        url: &str,
        br: &Option<SubRange>,
    ) -> Result<Option<ByteRange>> {
        let Some(br) = br.as_ref() else {
            return Ok(None);
        };
        let offset = br
            .offset
            .unwrap_or_else(|| *self.byte_range_cursor.get(url).unwrap_or(&0));
        let next_cursor =
            offset
                .checked_add(br.length)
                .ok_or_else(|| Error::ByteRangeOverflow {
                    url: url.to_string(),
                    offset,
                    length: br.length,
                })?;
        self.byte_range_cursor.insert(url.to_string(), next_cursor);
        if br.length == 0 {
            return Ok(None);
        }
        Ok(Some(ByteRange::new(offset, br.length)))
    }

    /// The range a `PRELOAD-HINT` names: `BYTERANGE-START` defaults to 0 and
    /// an absent `BYTERANGE-LENGTH` runs to the last byte position a range
    /// request can name. A hint never moves the sub-range cursor of
    /// [`Self::resolve_byte_range`]: the part it announces may never appear.
    ///
    /// # Errors
    /// [`Error::ByteRangeOverflow`] if `start + length` overflows `u64`.
    fn hint_byte_range(url: &str, hint: &PreloadHint) -> Result<Option<ByteRange>> {
        let start = hint.byte_range_start;
        let Some(length) = hint.byte_range_length else {
            return Ok(start.map(|start| {
                ByteRange::new(
                    start,
                    HINT_LAST_BYTE_POS.saturating_sub(start).saturating_add(1),
                )
            }));
        };
        let offset = start.unwrap_or(0);
        offset
            .checked_add(length)
            .ok_or_else(|| Error::ByteRangeOverflow {
                url: url.to_string(),
                offset,
                length,
            })?;
        if length == 0 {
            return Ok(None);
        }
        Ok(Some(ByteRange::new(offset, length)))
    }

    /// The span of `bytes`, delivered for `id`, that no earlier delivery of
    /// the same resource already covered: `None` when all of it was
    /// delivered. Only resources whose URL is addressed by byte ranges are
    /// tracked, so a rewritten whole-file URL is never mistaken for a repeat.
    fn undelivered_span<'b>(&self, id: ResourceId, bytes: &'b [u8]) -> Option<&'b [u8]> {
        let Some((url, range)) = self.resource_requests.get(&id) else {
            return Some(bytes);
        };
        let Some(held) = self.delivered_ranges.get(url.as_str()) else {
            return Some(bytes);
        };
        if resource_msn(&id).is_some_and(|msn| self.segment_crypto.contains_key(&msn)) {
            return Some(bytes);
        }
        let start = range.map_or(0, ByteRange::offset);
        let end = start.saturating_add(index_u64(bytes.len()));
        let mut first = end;
        let mut last = start;
        let mut cursor = start;
        for &(a, b) in held {
            if b <= cursor {
                continue;
            }
            if a >= end {
                break;
            }
            if a > cursor {
                first = first.min(cursor);
                last = last.max(a);
            }
            cursor = cursor.max(b);
        }
        if cursor < end {
            first = first.min(cursor);
            last = end;
        }
        if first >= last {
            return None;
        }
        let from = usize::try_from(first - start).ok()?;
        let to = usize::try_from(last - start).ok()?;
        bytes.get(from..to)
    }

    /// Remember that `bytes` of `id`'s resource were delivered.
    fn record_delivered(&mut self, id: ResourceId, delivered: usize) {
        let Some((url, range)) = self.resource_requests.get(&id).cloned() else {
            return;
        };
        let tracked = self.delivered_ranges.contains_key(url.as_str());
        if range.is_none() && !tracked {
            return;
        }
        let start = range.map_or(0, ByteRange::offset);
        let end = start.saturating_add(index_u64(delivered));
        let held = self.delivered_ranges.entry(url.to_string()).or_default();
        held.push((start, end));
        held.sort_unstable();
        let mut merged: Vec<(u64, u64)> = Vec::with_capacity(held.len());
        for &(a, b) in held.iter() {
            match merged.last_mut() {
                Some(last) if a <= last.1 => last.1 = last.1.max(b),
                _ => merged.push((a, b)),
            }
        }
        *held = merged;
    }

    /// Start a fresh streaming MP4 stage on `plain` for `slot`, replaying the
    /// track announcements a re-read of the init makes.
    fn install_demux(&mut self, slot: InitId, plain: &[u8]) {
        let Some(state) = self.inits.get_mut(&slot) else {
            return;
        };
        state.demux = None;
        state.demux_error = None;
        state.init_events = SegmentEvents::default();
        match SegmentDemux::new(plain, self.isobmff_limits) {
            Ok((demux, mut events)) => {
                events.damaged = 0;
                state.init_events = events;
                state.demux = Some(demux);
            }
            Err(err) => state.demux_error = Some(err),
        }
    }

    /// Replace the stage of `slot` with a fresh one over its held init, so a
    /// segment that could not be demuxed costs only itself.
    fn restart_demux(&mut self, slot: InitId) {
        let Some(plain) = self.inits.get(&slot).and_then(|s| s.bytes.clone()) else {
            return;
        };
        self.install_demux(slot, &plain);
    }

    /// Feed one Part/Segment body to `slot`'s stage and close the unit: the
    /// body goes in [`ClientBounds::demux_feed_bytes`] pieces, so the stage's buffer holds a
    /// piece plus the one fragment it is resolving, never the whole body.
    /// One `Output::Samples` per track that has any, in track order.
    fn emit_samples(&mut self, samples: BTreeMap<TrackId, Vec<Sample>>) {
        for (track_id, samples) in samples {
            if !samples.is_empty() {
                self.pending_outputs
                    .push_back(Output::Samples { track_id, samples });
            }
        }
    }

    fn feed_segment(
        &mut self,
        slot: InitId,
        bytes: &[u8],
    ) -> core::result::Result<SegmentEvents, transmux::Error> {
        let Some(state) = self.inits.get_mut(&slot) else {
            return Err(transmux::Error::InvalidInput("no init slot for the stage"));
        };
        if let Some(source) = state.demux_error.clone() {
            return Err(source);
        }
        let Some(demux) = state.demux.as_mut() else {
            return Err(transmux::Error::InvalidInput(
                "no streaming MP4 stage for the init",
            ));
        };
        for chunk in bytes.chunks(self.bounds.demux_feed_bytes.get()) {
            demux.feed(chunk)?;
        }
        demux.end_segment()
    }

    fn demux_and_emit(&mut self, id: ResourceId, bytes: &[u8]) -> Result<()> {
        let slot = self.init_of(&id).filter(|s| self.init_ready(Some(*s)));
        let Some(slot) = slot else {
            return Err(Error::InitNotYetAvailable { id });
        };
        self.announce_init(slot);
        if segment::progressive_movie(bytes) {
            return Err(Error::NotFragmented { id });
        }
        let segment_events = match self.feed_segment(slot, bytes) {
            Ok(events) => events,
            Err(source) => {
                self.restart_demux(slot);
                return Err(Error::Demux { id, source });
            }
        };
        let drained = {
            let state = self
                .inits
                .get_mut(&slot)
                .ok_or(Error::InitNotYetAvailable { id })?;
            state.drain_fragment(segment_events)
        };
        let DrainedFragment {
            specs,
            damaged,
            abandoned,
            samples,
            damage_reports,
        } = drained;
        self.note_durations(&samples, &specs);
        for damage in damage_reports {
            self.publish_damage(damage)?;
        }
        if damaged > 0 {
            self.pending_outputs.push_back(Output::FragmentDamaged {
                id,
                skipped: damaged,
            });
        }
        for (track_id, reason) in abandoned {
            let skipped = skipped_from_reason(reason, track_id);
            let (fourcc, reason) = (skipped.fourcc, skipped.reason);
            let key = (track_id.map(TrackId::value), fourcc.clone());
            let first = self
                .inits
                .get_mut(&slot)
                .is_some_and(|s| s.skipped_reported.insert(key));
            if first {
                self.pending_outputs.push_back(Output::TrackSkipped {
                    track_id,
                    fourcc,
                    reason,
                });
            }
        }
        if self.inits.get(&slot).is_some_and(|s| s.tracks_known)
            && self.last_fmp4_specs.as_ref() != Some(&specs)
        {
            self.pending_outputs
                .push_back(Output::Tracks(specs.clone()));
            self.last_fmp4_specs = Some(specs);
        }
        self.emit_samples(samples);
        Ok(())
    }

    /// Emit the pending `EXT-X-DISCONTINUITY` for `msn` and, when one fires,
    /// restart the TS demuxer's timeline: the timestamps after a
    /// discontinuity are a new timeline (RFC 8216 §4.3.2.3), so the previous
    /// 33-bit unwrap anchor must not carry across it. The old timeline's
    /// held-back final access units are flushed *before* the marker. The
    /// track set is kept ([`StreamingTsDemux::restart_timeline`]): a fresh
    /// demuxer would have to re-probe every PID from the new timeline alone
    /// and loses any PID whose parameter sets are not in it (a segment that
    /// opens mid-GOP).
    fn begin_ts_resource(
        &mut self,
        id: ResourceId,
        msn: broadcast_hls::MediaSequence,
    ) -> Result<()> {
        if self.discontinuous_msns.contains(&msn) && !self.discontinuity_emitted.contains(&msn) {
            self.restart_ts_demux(id)?;
            self.emit_discontinuity_if_needed(msn);
        }
        Ok(())
    }

    fn restart_ts_demux(&mut self, id: ResourceId) -> Result<()> {
        let Some(TsDemuxState(demux)) = self.ts_demux.as_mut() else {
            return Ok(());
        };
        demux
            .restart_timeline()
            .map_err(|source| super::Error::Demux { id, source })?;
        self.drain_ts_demux(id)
    }

    /// The classic-TS-HLS counterpart to [`Self::demux_and_emit`]: demux a
    /// self-contained MPEG-TS Part/Segment resource through the one
    /// [`StreamingTsDemux`] this client keeps across segments (no init bytes
    /// to concatenate — each `.ts` segment carries its own PAT/PMT/PES), so
    /// the 33-bit PTS/DTS wrap (ISO/IEC 13818-1 §2.4.3.7, every ~26.5 h) is
    /// unrolled across segment boundaries instead of restarting per segment.
    ///
    /// The demuxer is **not** finished per segment: it resolves each video
    /// sample's duration from the next access unit's timestamp, so a
    /// segment's final access unit per stream is held back and emitted once
    /// the next segment supplies its real duration (or, at
    /// `EXT-X-ENDLIST`/`EXT-X-DISCONTINUITY`, flushed with the stream's last
    /// known duration). Samples therefore stay in decode order with true
    /// durations, one access unit per stream later than a per-segment flush.
    ///
    /// The [`Output::Init`] the crate's output contract requires is
    /// synthesized from the demuxer's track set via
    /// [`transmux::build_init_segment`] — a real `ftyp`+fragmented-`moov`,
    /// byte-for-byte demuxable by `transmux::mp4_demux::Mp4Demux` like any other init
    /// segment, so callers built against the fMP4 path (e.g. `multimux`'s
    /// `HlsPull`) need no TS-specific handling. It is emitted before the
    /// first samples and again whenever the track set (a new PID, a codec
    /// change) makes the re-synthesized init differ from the last one.
    fn demux_and_emit_ts(&mut self, id: ResourceId, bytes: &[u8]) -> Result<()> {
        let limits = self.ts_demux_limits;
        self.ts_demux
            .get_or_insert_with(|| TsDemuxState(StreamingTsDemux::new(limits)));
        let piece = self.bounds.demux_feed_bytes.get();
        let map = self
            .bound_init(&id)
            .filter(|slot| self.ts_init_fed != Some(*slot))
            .and_then(|slot| {
                self.inits
                    .get(&slot)
                    .filter(|state| state.ts)
                    .and_then(|state| state.bytes.clone())
                    .map(|map| (slot, map))
            });
        if let Some((slot, map)) = map {
            self.ts_init_fed = Some(slot);
            for chunk in map.chunks(piece) {
                let Some(TsDemuxState(demux)) = self.ts_demux.as_mut() else {
                    return Ok(());
                };
                demux
                    .feed(chunk)
                    .map_err(|source| super::Error::Demux { id, source })?;
                self.drain_ts_demux(id)?;
            }
        }
        for chunk in bytes.chunks(piece) {
            let Some(TsDemuxState(demux)) = self.ts_demux.as_mut() else {
                return Ok(());
            };
            demux
                .feed(chunk)
                .map_err(|source| super::Error::Demux { id, source })?;
            self.drain_ts_demux(id)?;
        }
        Ok(())
    }

    /// A whole media segment has been fed: a PID its PMT declares that sent
    /// nothing in it is absent, so it must not hold the rest of its program
    /// back until `EXT-X-ENDLIST` (a live playlist has none).
    fn release_ts_segment_end(&mut self, id: ResourceId) -> Result<()> {
        let Some(TsDemuxState(demux)) = self.ts_demux.as_mut() else {
            return Ok(());
        };
        demux
            .release_silent_heads()
            .map_err(|source| super::Error::Demux { id, source })?;
        self.drain_ts_demux(id)
    }

    /// Flush the TS demuxer's held-back access units (no more input on this
    /// timeline) and emit them.
    fn flush_ts_demux(&mut self, id: ResourceId) -> Result<()> {
        let Some(TsDemuxState(demux)) = self.ts_demux.as_mut() else {
            return Ok(());
        };
        demux
            .finish()
            .map_err(|source| super::Error::Demux { id, source })?;
        self.drain_ts_demux(id)
    }

    /// Turn the TS demuxer's pending events into [`Output`]s: the track set
    /// (re-synthesizing the init when it changed), then the samples per track.
    /// Build the TS movie's init segment from the tracks seen so far and
    /// announce it when it differs from the last one published.
    fn publish_ts_init(&mut self, id: ResourceId) -> Result<()> {
        if self.ts_specs.is_empty() {
            return Ok(());
        }
        let specs: Vec<TrackSpec> = self.ts_specs.values().cloned().collect();
        let init_bytes = transmux::build_init_segment(&specs, TS_MOVIE_TIMESCALE)
            .map_err(|source| Error::Demux { id, source })?;
        if self.last_ts_init.as_deref() != Some(init_bytes.as_slice()) {
            self.pending_outputs
                .push_back(Output::Tracks(specs.clone()));
            self.pending_outputs
                .push_back(Output::Init(init_bytes.clone()));
            self.last_ts_init = Some(init_bytes);
        }
        Ok(())
    }

    /// Gather the TS demuxer's samples per track, flushing a track's run
    /// before the display change that follows it so the two stay ordered.
    fn emit_ts_events(
        &mut self,
        events: Vec<DemuxEvent>,
        per_track: &mut BTreeMap<TrackId, Vec<Sample>>,
    ) {
        for event in events {
            match event {
                DemuxEvent::Sample {
                    track_id, sample, ..
                } => {
                    per_track.entry(track_id).or_default().push(sample);
                }
                DemuxEvent::DisplayChanged {
                    track_id,
                    display,
                    pts,
                    ..
                } => {
                    if let Some(samples) = per_track.remove(&track_id)
                        && !samples.is_empty()
                    {
                        self.pending_outputs
                            .push_back(Output::Samples { track_id, samples });
                    }
                    self.pending_outputs.push_back(Output::DisplayChanged {
                        track_id,
                        pts,
                        display,
                    });
                }
                _ => {}
            }
        }
    }

    fn drain_ts_demux(&mut self, id: ResourceId) -> Result<()> {
        let Some(TsDemuxState(demux)) = self.ts_demux.as_mut() else {
            return Ok(());
        };
        let mut per_track: BTreeMap<TrackId, Vec<Sample>> = BTreeMap::new();
        let mut events: Vec<DemuxEvent> = Vec::new();
        let mut damage_reports: Vec<broadcast_core::damage::Damage> = Vec::new();
        while let Some(event) = demux.poll_event() {
            match event {
                DemuxEvent::TrackAdded(spec) | DemuxEvent::TrackUpdated(spec) => {
                    accept_ts_spec(&mut self.ts_specs, &mut self.pending_outputs, spec);
                }
                DemuxEvent::TrackRemoved { track_id, .. } => {
                    self.ts_specs.remove(&track_id);
                }
                DemuxEvent::Sample { track_id, .. }
                | DemuxEvent::DisplayChanged { track_id, .. }
                    if self.ts_specs.contains_key(&track_id) =>
                {
                    events.push(event);
                }
                DemuxEvent::InputDegraded { .. } => {}
                // The TS reader's own report: a resynchronisation, a dropped
                // PES unit, a truncated tail, a continuity gap.
                DemuxEvent::Damage(damage) => damage_reports.push(damage),
                _ => {}
            }
        }
        for damage in damage_reports {
            self.publish_damage(damage)?;
        }
        self.publish_ts_init(id)?;
        self.emit_ts_events(events, &mut per_track);
        let specs: Vec<TrackSpec> = self.ts_specs.values().cloned().collect();
        self.note_durations(&per_track, &specs);
        self.emit_samples(per_track);
        Ok(())
    }

    /// Emit [`Output::Discontinuity`] once for a discontinuous `msn`;
    /// `true` when it was emitted by this call.
    fn emit_discontinuity_if_needed(&mut self, msn: broadcast_hls::MediaSequence) -> bool {
        if self.discontinuous_msns.contains(&msn) && !self.discontinuity_emitted.contains(&msn) {
            self.emit_discontinuity();
            self.discontinuity_emitted.insert(msn);
            return true;
        }
        false
    }

    /// Choose the first segment to play on the first playlist load and mark
    /// every closed segment before it as already delivered, so the join does
    /// not replay (or, for a long EVENT/DVR window, download) the history.
    ///
    /// - A live playlist (no `EXT-X-ENDLIST`) is not joined closer to its end
    ///   than the server's hold-back (RFC 8216 §6.3.3, RFC 8216bis §6.3.3):
    ///   `PART-HOLD-BACK` when the client plays in Low-Latency Mode
    ///   (`CAN-BLOCK-RELOAD=YES`), else the larger of `HOLD-BACK` and three
    ///   Target Durations (§4.4.3.8). The parts of the open segment count
    ///   towards the distance from the end.
    /// - `EXT-X-START` (§4.4.2.2) is honoured at segment granularity — a
    ///   positive `TIME-OFFSET` counts from the start, a negative one from the
    ///   end of the last segment; a live playlist never starts later than the
    ///   hold-back allows. `PRECISE` does not apply: segments are delivered
    ///   whole.
    /// - A VOD playlist without `EXT-X-START` is played from its start.
    ///
    /// A segment whose `EXTINF` is zero counts as one Target Duration, so a
    /// degenerate window still joins near its end. The byte-range cursor is
    /// advanced over every skipped segment, so a later omitted-offset
    /// `EXT-X-BYTERANGE` on the same resource continues from the right offset
    /// (RFC 8216 §4.3.2.2).
    ///
    /// # Errors
    /// [`Error::ByteRangeOverflow`] from the skipped segments' ranges.
    fn join_start(&mut self, playlist: &MediaPlaylist) -> Result<()> {
        let segments = &playlist.segments;
        let target = f64::from(playlist.target_duration.max(1));
        let duration_of = |seg: &MediaSegment| {
            let d = seg.duration.get();
            if d > 0.0 { d } else { target }
        };

        let from_start_tag = playlist.start.as_ref().map(|start| {
            let total: f64 = segments.iter().map(duration_of).sum();
            let offset = start.time_offset.get();
            let position = if offset >= 0.0 {
                offset
            } else {
                total + offset
            };
            let position = position.clamp(0.0, total);
            let mut elapsed = 0.0_f64;
            for (i, seg) in segments.iter().enumerate() {
                elapsed += duration_of(seg);
                if elapsed > position {
                    return i;
                }
            }
            // At (or past) the end: the last segment.
            segments.len().saturating_sub(1)
        });

        let from_hold_back = (!playlist.endlist).then(|| {
            let ll = playlist.low_latency.as_ref();
            let wanted = match ll.filter(|ll| ll.can_block_reload) {
                Some(ll) if ll.part_hold_back.is_some() => {
                    ll.part_hold_back.map_or(0.0, |p| p.get())
                }
                _ => {
                    let hold_back = ll.and_then(|ll| ll.hold_back).map_or(0.0, |h| h.get());
                    (LIVE_EDGE_TARGET_DURATIONS * target).max(hold_back)
                }
            };
            let mut behind: f64 = playlist
                .open_segment
                .as_ref()
                .map_or(0.0, |o| o.parts.iter().map(|p| p.duration.get()).sum());
            if behind >= wanted {
                return segments.len();
            }
            for (i, seg) in segments.iter().enumerate().rev() {
                behind += duration_of(seg);
                if behind >= wanted {
                    return i;
                }
            }
            0
        });

        let start = match (from_start_tag, from_hold_back) {
            (Some(s), Some(h)) => s.min(h),
            (Some(s), None) => s,
            (None, Some(h)) => h,
            (None, None) => 0,
        };
        for (i, seg) in segments.iter().enumerate().take(start) {
            let msn = broadcast_hls::MediaSequence::new(playlist.msn.value() + index_u64(i));
            self.skip_segment(msn, seg);
        }
        Ok(())
    }

    /// Mark a segment skipped at join time as delivered, advancing the
    /// byte-range cursor exactly as fetching it would have (a segment with
    /// parts is addressed by its parts' ranges, a plain one by its own).
    fn skip_segment(&mut self, msn: broadcast_hls::MediaSequence, seg: &MediaSegment) {
        if self.delivered_segments.contains(&msn) {
            return;
        }
        if seg.parts.is_empty() {
            if !self
                .resource_requests
                .contains_key(&ResourceId::Segment { msn })
            {
                let url = url::resolve(self.base(), &seg.uri);
                self.advance_cursor(&url, &seg.byte_range);
            }
        } else {
            for (i, part) in seg.parts.iter().enumerate().filter(|(_, p)| !p.gap) {
                let id = ResourceId::Part {
                    msn,
                    part: broadcast_hls::PartIndex::new(u32::try_from(i).unwrap_or(u32::MAX)),
                };
                if !self.resource_requests.contains_key(&id) {
                    let url = url::resolve(self.base(), &part.uri);
                    self.advance_cursor(&url, &part.byte_range);
                }
            }
        }
        self.delivered_segments.insert(msn);
    }

    /// Move the sub-range cursor of `url` past a range that is never fetched;
    /// a range that overflows is reported and leaves the cursor alone.
    fn advance_cursor(&mut self, url: &str, range: &Option<SubRange>) {
        if let Err(error) = self.resolve_byte_range(url, range) {
            self.push_pending_error(error);
        }
    }

    /// Drop every MSN-keyed record below the playlist's first segment (it
    /// can never be referenced again, and a long-lived pull would otherwise
    /// grow these sets without bound), and — for a full playlist — every
    /// byte-range cursor whose URL the playlist no longer references.
    /// Resources still in flight (requested, not yet fulfilled) are kept so
    /// their delivery is still accepted.
    fn prune(&mut self, playlist: &MediaPlaylist) {
        let first = playlist.msn;
        let below = |id: &ResourceId| resource_msn(id).is_some_and(|m| m < first);
        let fulfilled = &self.fulfilled;
        self.requested
            .retain(|id| !(below(id) && fulfilled.contains(id)));
        self.resource_requests.retain(|id, _| !below(id));
        self.resource_failures.retain(|id| !below(id));
        self.issued.retain(|id| !below(id));
        self.fulfilled.retain(|id| !below(id));
        self.pending_keyed.retain(|(id, _)| !below(id));
        self.pending_demux.retain(|(id, _)| !below(id));
        self.forget_crypto_below(first);
        self.delivered_parts.retain(|&(m, _)| m >= first);
        self.delivered_segments.retain(|&m| m >= first);
        self.discontinuous_msns.retain(|&m| m >= first);
        self.discontinuity_emitted.retain(|&m| m >= first);
        self.msn_init.retain(|&m, _| m >= first);
        self.segment_durations.retain(|&m, _| m >= first);
        self.duration_spans.retain(|(m, _), _| *m >= first);
        self.prune_inits();

        if playlist.skip.is_none()
            && (!self.byte_range_cursor.is_empty() || !self.delivered_ranges.is_empty())
        {
            let base = self.base();
            let mut live: BTreeSet<String> = BTreeSet::new();
            let mut seen_maps: BTreeSet<usize> = BTreeSet::new();
            for seg in &playlist.segments {
                live.insert(url::resolve(base, &seg.uri));
                for part in &seg.parts {
                    live.insert(url::resolve(base, &part.uri));
                }
                if let Some(map) = &seg.map {
                    keep_live_map(&mut seen_maps, &mut live, base, map);
                }
            }
            if let Some(open) = &playlist.open_segment {
                for part in &open.parts {
                    live.insert(url::resolve(base, &part.uri));
                }
                if let Some(map) = &open.map {
                    keep_live_map(&mut seen_maps, &mut live, base, map);
                }
            }
            if let Some(hint) = playlist
                .low_latency
                .as_ref()
                .and_then(|ll| ll.preload_hint_part.as_ref())
            {
                live.insert(url::resolve(base, hint));
            }
            self.byte_range_cursor.retain(|u, _| live.contains(u));
            self.delivered_ranges.retain(|u, _| live.contains(u));
        }
    }

    /// Drop every held init no segment still being fetched refers to and no
    /// map of the current playlist names, keeping the newest; then enforce
    /// [`ClientBounds::max_init_slots`], evicting the oldest slot nothing still
    /// needs. A slot in flight, or bound to a segment not yet delivered, is
    /// never evicted: [`Self::init_for_map`] refuses a new slot with
    /// [`Error::InitSlotsFull`] instead.
    fn prune_inits(&mut self) {
        let newest = self.inits.keys().next_back().copied();
        let bound: BTreeSet<InitId> = self.msn_init.values().copied().collect();
        let live: Vec<&broadcast_hls::SharedMap> =
            self.playlist_maps.iter().map(|e| &e.map).collect();
        self.inits.retain(|id, slot| {
            Some(*id) == newest
                || bound.contains(id)
                || live.iter().any(|map| map.as_ref() == &slot.map)
                || slot.fetch == InitFetch::Ready
        });
        let keep = newest;
        while self.inits.len() > self.bounds.max_init_slots {
            if !self.evict_oldest_unpinned(keep) {
                break;
            }
        }
    }

    /// Whether init `id` is still needed: its fetch is in flight, or a segment
    /// not yet delivered is bound to it (so demuxing it with any other init
    /// would use the wrong `moov`).
    fn init_pinned(&self, id: InitId) -> bool {
        self.inits
            .get(&id)
            .is_some_and(|slot| slot.fetch == InitFetch::InFlight)
            || self.init_target == Some(id)
            || self
                .msn_init
                .iter()
                .any(|(msn, bound)| *bound == id && !self.delivered_segments.contains(msn))
    }

    /// Evict the oldest init slot nothing needs, except `keep`; `false` when
    /// every slot is needed. The only way a slot leaves the table.
    fn evict_oldest_unpinned(&mut self, keep: Option<InitId>) -> bool {
        let victim = self
            .inits
            .keys()
            .copied()
            .find(|id| Some(*id) != keep && !self.init_pinned(*id));
        let Some(victim) = victim else {
            return false;
        };
        self.inits.remove(&victim);
        self.msn_init.retain(|_, id| *id != victim);
        if self.announced_init == Some(victim) {
            self.announced_init = None;
        }
        true
    }

    /// Decide whether `new` continues the stream the previous full playlist
    /// described, is merely an *older* copy of it (a CDN edge a poll — or a
    /// whole window — behind another), or is a different stream (an origin
    /// restart; audit r09-C3, issue #1031).
    ///
    /// Signals, strongest first:
    ///
    /// 1. **Segment identity at a shared number** — a media sequence number
    ///    listed by both windows must name the same segment (URI, duration,
    ///    byte range) and, when both carry `EXT-X-PROGRAM-DATE-TIME` for it,
    ///    the same wall-clock time. A mismatch is a restart *whatever the
    ///    direction of the numbers* — an origin that restarts to an equal or
    ///    higher number is caught here. The URI's query string is ignored only
    ///    when it differs on *every* shared segment (a CDN re-signing the whole
    ///    window); a window where some shared segments keep their query and
    ///    others change it is a restart.
    /// 2. **`EXT-X-DISCONTINUITY-SEQUENCE`** may never decrease while the
    ///    media sequence number does not (RFC 8216 §6.2.2): a decrease at an
    ///    equal or higher number is a restart.
    /// 3. When the media sequence number *went backwards* with **no** shared
    ///    number (the new window is wholly older, or a restart):
    ///    - a URI that the previous window listed under a *different* number
    ///      is a restart (names reused under new numbering);
    ///    - else, with `PROGRAM-DATE-TIME` on both sides, a new window that
    ///      ends before the previous one began is a wholly older copy
    ///      ([`Continuity::OlderWindow`], skipped), anything else a restart;
    ///    - else nothing distinguishes them and it is treated as a restart.
    ///
    /// **Residual, undetectable cases** (documented, not guessed at): a CDN
    /// edge lagging by a whole window behind an origin that carries *no*
    /// `PROGRAM-DATE-TIME` reads as a restart (one spurious `Discontinuity` and a
    /// re-join) unless [`HlsClient::waits_for_newer`] left it alone; and an origin
    /// restarting to a *higher*, non-overlapping number with consistent
    /// discontinuity sequence and no `PROGRAM-DATE-TIME` reads as the client
    /// having fallen behind.
    fn continuity(&self, new: &MediaPlaylist) -> Continuity {
        let Some(prev) = &self.last_full_playlist else {
            return if self.last_media_sequence.is_some_and(|p| new.msn < p) {
                Continuity::Restart
            } else {
                Continuity::Continues
            };
        };
        let (p0, n0) = (prev.msn, new.msn);
        let regressed = n0 < self.last_media_sequence.unwrap_or(p0).max(p0);

        // 1. Identity at every shared number. A query that differs is a re-signing
        //    only when it differs on every shared segment; on some of them it is a
        //    restart that reuses names.
        let mut overlap = false;
        let mut shared = 0usize;
        let mut requeried = 0usize;
        for (i, seg) in new.segments.iter().enumerate() {
            let Some(msn) = n0.checked_add(index_u64(i)) else {
                return Continuity::Restart;
            };
            let Some(old) = msn
                .checked_distance_from(p0)
                .and_then(|d| usize::try_from(d).ok())
                .and_then(|d| prev.segments.get(d))
            else {
                continue;
            };
            if without_query(&old.uri) != without_query(&seg.uri)
                || old.duration != seg.duration
                || old.byte_range != seg.byte_range
            {
                return Continuity::Restart;
            }
            if let (Some(a), Some(b)) = (program_date_time(old), program_date_time(seg))
                && a != b
            {
                return Continuity::Restart;
            }
            overlap = true;
            shared = shared.saturating_add(1);
            if old.uri != seg.uri {
                requeried = requeried.saturating_add(1);
            }
        }
        if requeried != 0 && requeried != shared {
            return Continuity::Restart;
        }

        // 2. The discontinuity sequence never decreases while the number does
        //    not.
        if !regressed && new.discontinuity_sequence < prev.discontinuity_sequence {
            return Continuity::Restart;
        }
        if !regressed {
            return Continuity::Continues;
        }

        // 3. Regressed.
        if overlap {
            return Continuity::Lagging;
        }
        let old_uris: BTreeSet<&str> = prev.segments.iter().map(|s| s.uri.as_str()).collect();
        if new
            .segments
            .iter()
            .any(|s| old_uris.contains(s.uri.as_str()))
        {
            // A URI the previous window lists under another number.
            return Continuity::Restart;
        }
        let new_last = segment_date_ms(new, new.segments.len().saturating_sub(1));
        let prev_first = segment_date_ms(prev, 0);
        match (new_last, prev_first) {
            (Some(end), Some(start)) if end < start => Continuity::OlderWindow,
            _ => Continuity::Restart,
        }
    }

    /// The Media Sequence Number went backwards (RFC 8216 §6.2.2 forbids it;
    /// restarting origins do it anyway — ffmpeg without `-start_number`,
    /// nginx-rtmp, a replaced origin; audit r09-C3, issue #1031). Every
    /// number the new playlist uses may name different media from the same
    /// number already delivered, so all MSN-keyed state is dropped (a new
    /// segment must not be skipped as "already delivered"), not-yet-polled
    /// fetches of the old numbering are withdrawn, the live-edge join is
    /// redone, the init segment is re-fetched (the restart may carry a new
    /// codec configuration), and [`Output::Discontinuity`] is emitted. A
    /// response still in flight for an old id is rejected as
    /// [`Error::UnrequestedResource`].
    /// Queue [`Output::Discontinuity`]; the timeline restarts, so the failure
    /// counts of the old one do too.
    fn emit_discontinuity(&mut self) {
        self.resource_failures.clear_all();
        self.pending_outputs.push_back(Output::Discontinuity);
    }

    fn restart_after_regression(&mut self) -> Result<()> {
        // Held-back TS access units belong to the old timeline: emit them
        // before the discontinuity, then start a fresh demuxer.
        self.flush_ts_demux(ResourceId::Init)?;
        self.ts_demux = None;
        self.ts_init_fed = None;
        self.ts_specs.clear();
        self.last_ts_init = None;
        self.pending_actions
            .retain(|a| !matches!(a, Action::FetchResource { .. }));
        self.pending_demux.clear();
        self.pending_actions
            .retain(|a| !matches!(a, Action::FetchKey { .. }));
        self.keys_in_flight.clear();
        self.last_position = None;
        self.restarted = true;
        let outstanding = self.requested.difference(&self.fulfilled);
        self.withdrawn = outstanding
            .filter_map(|id| Some((*id, self.asked(*id)?)))
            .collect();
        self.segment_crypto.clear();
        self.pending_keyed.clear();
        self.requested.clear();
        self.fulfilled.clear();
        self.delivered_parts.clear();
        self.delivered_segments.clear();
        self.discontinuous_msns.clear();
        self.discontinuity_emitted.clear();
        self.byte_range_cursor.clear();
        self.delivered_ranges.clear();
        self.resource_requests.clear();
        self.resource_failures.clear_all();
        self.last_media_sequence = None;
        self.older_views = None;
        self.outstanding_fetches = 0;
        self.issued.clear();
        self.retry_queue.clear();
        self.deferred = None;
        self.remember_departed(None);
        self.inits.clear();
        self.init_target = None;
        self.announced_init = None;
        self.msn_init.clear();
        self.last_fmp4_specs = None;
        self.full_reload_requested = false;
        self.joined = false;
        self.emit_discontinuity();
        Ok(())
    }

    fn all_playlist_segments_delivered(&self) -> bool {
        let Some(playlist) = &self.last_full_playlist else {
            return true;
        };
        (0..playlist.segments.len() as u64).all(|i| {
            let msn = broadcast_hls::MediaSequence::new(playlist.msn.value() + i);
            self.delivered_segments.contains(&msn)
                || self.fulfilled.contains(&ResourceId::Segment { msn })
                || self.covered_by_parts(msn)
        })
    }

    fn maybe_emit_end_of_stream(&mut self) -> Result<()> {
        if self.saw_endlist
            && !self.end_emitted
            && self.outstanding_fetches == 0
            && self.pending_keyed.is_empty()
            && self.inits.values().all(|slot| slot.bytes.is_some())
            && self.all_playlist_segments_delivered()
        {
            // The TS demuxer holds back each stream's last access unit until
            // the next one shows its real duration; nothing follows now.
            self.flush_ts_demux(ResourceId::Init)?;
            self.pending_outputs.push_back(Output::EndOfStream);
            self.end_emitted = true;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests;

/// Keep a TS track the ISOBMFF output can carry, or report the one it cannot
/// (with the `stream_type` that named it, when the PMT gave one).
fn accept_ts_spec(
    ts_specs: &mut BTreeMap<TrackId, TrackSpec>,
    pending_outputs: &mut WeightedQueue<Output>,
    spec: TrackSpec,
) {
    if spec.config.is_muxable_in_bmff() {
        ts_specs.insert(spec.track_id, spec);
        return;
    }
    ts_specs.remove(&spec.track_id);
    let stream_type = match &spec.config {
        transmux::CodecConfig::Data {
            identity: transmux::ir::DataIdentity::Ts { stream_type, .. },
        } => Some(*stream_type),
        _ => None,
    };
    pending_outputs.push_back(Output::TrackDropped {
        track_id: spec.track_id,
        stream_type,
    });
}
