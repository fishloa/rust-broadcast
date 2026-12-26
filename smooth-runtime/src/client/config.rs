//! Tunables: [`SmoothClientConfig`] and the video-quality choice
//! [`QualitySelector`].

use std::fmt;
use std::num::NonZeroUsize;
use std::sync::{Arc, LazyLock};
use std::time::Duration;

use broadcast_smooth::SmoothLimits;

use url::Url;

use super::output::QualityInfo;
use broadcast_core::timescale::Timescale;

/// `mvhd` timescale of each synthesized init segment (ISO/IEC 14496-12:2026 §8.2.2).
pub const SYNTHETIC_MOVIE_TIMESCALE: Timescale = transmux::VIDEO_CLOCK_TIMESCALE;
/// The placeholder manifest URL of an unparsable [`SmoothClientConfig::new`] argument: it has no
/// real manifest, so a client built from one is only useful after
/// [`SmoothClientConfig::new`] or `with_manifest_url`.
static DEFAULT_MANIFEST_URL: LazyLock<Url> = LazyLock::new(|| {
    if let Ok(url) = Url::parse("http://localhost/Manifest") {
        url
    } else {
        std::process::abort()
    }
});

type SelectFn = dyn Fn(&[QualityInfo]) -> usize + Send + Sync;

/// Chooses which `QualityLevel` of the first video stream to play.
#[derive(Clone)]
pub struct QualitySelector(Arc<SelectFn>);

impl QualitySelector {
    /// A selector backed by `f`, which returns an index into the offered list.
    pub fn new(f: impl Fn(&[QualityInfo]) -> usize + Send + Sync + 'static) -> Self {
        Self(Arc::new(f))
    }

    /// Always the first `QualityLevel`.
    pub fn first() -> Self {
        Self::new(|_| 0)
    }

    pub(crate) fn choose(&self, qualities: &[QualityInfo]) -> usize {
        (self.0)(qualities).min(qualities.len().saturating_sub(1))
    }
}

impl fmt::Debug for QualitySelector {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("QualitySelector(..)")
    }
}

/// Engine tunables and the manifest to play: build it with
/// [`SmoothClientConfig::new`] (the manifest URL and the caller's
/// [`SmoothTuning`]) and set what differs with the `with_*` setters.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct SmoothClientConfig {
    /// The manifest URL the first [`Action`](super::Action) fetches.
    pub manifest_url: Url,
    /// What each damage report means: `Report` (the default for everything)
    /// publishes it as [`Output::Damage`](super::Output::Damage) and keeps
    /// playing; `Fail` ends the session with the same report.
    pub damage_policy: broadcast_core::damage::DamagePolicy,
    /// Live join point, in fragments behind the newest: at the start, and again when the next
    /// fragment has left the live manifest before it could be fetched, after one
    /// [`Output::Discontinuity`](super::Output::Discontinuity). A stream with more fragments
    /// than this left to fetch does not hold back the refresh another waits for.
    pub live_join_fragments: usize,
    /// Consecutive failures of one fragment before it is skipped (live) or the session ends
    /// (static). A live one the manifest no longer lists is not tried again, and one of a
    /// presentation that was live when it was joined is skipped even once that has ended.
    pub max_fragment_failures: u32,
    /// Consecutive manifest failures before the session ends. Those of a live refresh made while
    /// fragments are still to be tried again do not count.
    pub max_manifest_failures: u32,
    /// Consecutive refreshes lacking a stream before that stream is abandoned, and the chunks
    /// a list wholly in the past, with no chunk of the timeline being played, has to gain
    /// before it counts as a restarted timeline and is played from its live edge after an
    /// [`Output::Discontinuity`](super::Output::Discontinuity). Also the consecutive lists,
    /// shorter than the ones before, that have to lack a chunk before it is given up; until then
    /// it is not asked for. A list of the usual length that lacks it is believed at once.
    /// Refreshes made while fragments fail do not count for a stream.
    pub max_refresh_misses: u32,
    /// Fragment body bytes held back, across every stream, until all of them have
    /// announced their local track id. Past it the streams that have not announced one
    /// are abandoned ([`Dropped::StreamLost`](super::Dropped::StreamLost)), so an origin
    /// that serves one stream nothing usable cannot make the healthy streams' fragments
    /// accumulate without bound.
    pub max_held_bytes: usize,
    /// The bounds the Manifest is read under; a body longer than
    /// [`SmoothLimits::xml`]'s `max_bytes` is a
    /// [`ManifestFault::TooLarge`](super::ManifestFault::TooLarge) manifest failure.
    pub manifest: SmoothLimits,
    /// Longest fragment body accepted; a longer one ends the session with
    /// [`SmoothError::FragmentTooLarge`](crate::SmoothError::FragmentTooLarge).
    pub max_fragment_bytes: usize,
    /// Most chunks one stream's plan may hold: a live refresh that appends more drops the
    /// oldest of them and the session reports [`Output::Discontinuity`](super::Output::Discontinuity).
    pub max_plan_len: usize,
    /// Most streams played at once. Past it the first video and the first audio stream
    /// with a playable codec are kept, then the others in manifest order; the rest are
    /// left out and reported.
    pub max_streams: usize,
    /// Most chunks the plans of all streams hold together. A stream whose list does not
    /// fit in what the streams before it left is left out and reported; a live refresh
    /// keeps the newest chunks that fit.
    pub max_chunks: usize,
    /// Most fragment fetches outstanding at once; the stream whose next fragment starts
    /// earliest goes first, after the streams whose first fragment is still missing.
    pub max_inflight_fragments: NonZeroUsize,
    /// The most a cached copy of the live manifest may be behind the newest one, in media
    /// time. The chunk start times listed over this span are remembered: a list naming one of
    /// them is an older copy and is waited out. A restarted timeline whose times fall on them,
    /// or just before them, is also taken for a copy, and is played once it passes the chunks
    /// already planned. It is also the longest the client waits for lists in the past to
    /// catch up, whatever they say: then it joins what they list.
    pub max_copy_lag: Duration,
    /// The ISO BMFF reader's hostile-input caps for every fragment body.
    pub isobmff_limits: isobmff::Limits,
    /// Lower clamp of the live refresh wait.
    pub refresh_min: Duration,
    /// Upper clamp of the live refresh wait.
    pub refresh_max: Duration,
    /// Video quality choice.
    pub video_quality: QualitySelector,
    /// Queued [`Output`](super::Output) weight (sample bytes, one for every other output) at
    /// which the engine stops issuing fetches until the consumer drains
    /// [`SmoothClient::next_output`](super::SmoothClient::next_output). Fetches already handed
    /// out still land, so the queue exceeds it by at most one fragment per stream
    /// ([`Self::max_fragment_bytes`] each).
    pub max_queued_output_bytes: NonZeroUsize,
}

/// The numbers a [`SmoothClientConfig`] runs on, from the caller's
/// [`SmoothTuning::for_profile`] preset and `with_*` setters.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct SmoothTuning {
    /// See [`SmoothClientConfig::manifest`].
    pub manifest: SmoothLimits,
    /// See [`SmoothClientConfig::live_join_fragments`].
    pub live_join_fragments: usize,
    /// See [`SmoothClientConfig::max_fragment_failures`].
    pub max_fragment_failures: u32,
    /// See [`SmoothClientConfig::max_manifest_failures`].
    pub max_manifest_failures: u32,
    /// See [`SmoothClientConfig::max_refresh_misses`].
    pub max_refresh_misses: u32,
    /// See [`SmoothClientConfig::max_held_bytes`].
    pub max_held_bytes: usize,
    /// See [`SmoothClientConfig::max_fragment_bytes`].
    pub max_fragment_bytes: usize,
    /// See [`SmoothClientConfig::max_plan_len`].
    pub max_plan_len: usize,
    /// See [`SmoothClientConfig::max_streams`].
    pub max_streams: usize,
    /// See [`SmoothClientConfig::max_chunks`].
    pub max_chunks: usize,
    /// See [`SmoothClientConfig::max_inflight_fragments`].
    pub max_inflight_fragments: NonZeroUsize,
    /// See [`SmoothClientConfig::max_copy_lag`].
    pub max_copy_lag: Duration,
    /// See [`SmoothClientConfig::refresh_min`].
    pub refresh_min: Duration,
    /// See [`SmoothClientConfig::refresh_max`].
    pub refresh_max: Duration,
    /// See [`SmoothClientConfig::max_queued_output_bytes`].
    pub max_queued_output_bytes: NonZeroUsize,
}

/// Every profile: the old Headend Smooth manifest ceiling, 16 MiB, a hostile-input bound (#4809).
const SMOOTH_MAX_MANIFEST_BYTES: usize = 16 << 20;
/// Embedded: 16 levels, several times a Smooth manifest's nesting. No run-time cost: a timing or retry count.
const SMOOTH_MAX_DEPTH_EMBEDDED: usize = 16;
/// Device: 32 levels.
const SMOOTH_MAX_DEPTH_DEVICE: usize = 32;
/// Server: 32, the value the origin always used.
const SMOOTH_MAX_DEPTH_SERVER: usize = 32;
/// Headend: 64 levels.
const SMOOTH_MAX_DEPTH_HEADEND: usize = 64;
/// Embedded: 25 000 manifest elements. Provisional until measured (#4834): a Smooth manifest pull would exercise it.
const SMOOTH_MAX_ELEMENTS_EMBEDDED: usize = 25_000;
/// Device: 50 000 manifest elements.
const SMOOTH_MAX_ELEMENTS_DEVICE: usize = 50_000;
/// Server: 100 000, the value the origin always used.
const SMOOTH_MAX_ELEMENTS_SERVER: usize = 100_000;
/// Headend: 400 000 manifest elements.
const SMOOTH_MAX_ELEMENTS_HEADEND: usize = 400_000;
/// Every profile: 128 KiB, twice the longest `CodecPrivateData`, so no real manifest is refused.
const SMOOTH_MAX_ATTRIBUTE_BYTES: usize = 128 << 10;
/// Embedded: 64 attributes on one element. Provisional until measured (#4834): a Smooth manifest pull would exercise it.
const SMOOTH_MAX_ATTRIBUTES_EMBEDDED: usize = 64;
/// Device: 128 attributes on one element.
const SMOOTH_MAX_ATTRIBUTES_DEVICE: usize = 128;
/// Server: 256, the value the origin always used.
const SMOOTH_MAX_ATTRIBUTES_SERVER: usize = 256;
/// Headend: 1024 attributes on one element.
const SMOOTH_MAX_ATTRIBUTES_HEADEND: usize = 1024;
/// Embedded: 25 000 chunks from one `c@r` run. Provisional until measured (#4834): a Smooth manifest pull would exercise it.
const SMOOTH_MAX_CHUNK_RUN_EMBEDDED: usize = 25_000;
/// Device: 50 000 chunks from one `c@r` run.
const SMOOTH_MAX_CHUNK_RUN_DEVICE: usize = 50_000;
/// Server: 100 000, the value the origin always used.
const SMOOTH_MAX_CHUNK_RUN_SERVER: usize = 100_000;
/// Headend: 400 000 chunks from one `c@r` run.
const SMOOTH_MAX_CHUNK_RUN_HEADEND: usize = 400_000;
/// Every profile: a 65 536-character `CodecPrivateData`, above any real codec configuration.
const SMOOTH_CODEC_PRIVATE_DATA_HEX_LEN: usize = 65_536;
/// Every profile: a live join starts 2 fragments before the edge.
const SMOOTH_LIVE_JOIN_FRAGMENTS: usize = 2;
/// Embedded: 4 consecutive failures of one fragment. No run-time cost: a timing or retry count.
const SMOOTH_MAX_FRAGMENT_FAILURES_EMBEDDED: u32 = 4;
/// Device: 8 consecutive failures of one fragment.
const SMOOTH_MAX_FRAGMENT_FAILURES_DEVICE: u32 = 8;
/// Server: 8, the value the origin always used.
const SMOOTH_MAX_FRAGMENT_FAILURES_SERVER: u32 = 8;
/// Headend: 16 consecutive failures of one fragment.
const SMOOTH_MAX_FRAGMENT_FAILURES_HEADEND: u32 = 16;
/// Embedded: 4 consecutive manifest failures. No run-time cost: a timing or retry count.
const SMOOTH_MAX_MANIFEST_FAILURES_EMBEDDED: u32 = 4;
/// Device: 8 consecutive manifest failures.
const SMOOTH_MAX_MANIFEST_FAILURES_DEVICE: u32 = 8;
/// Server: 8, the value the origin always used.
const SMOOTH_MAX_MANIFEST_FAILURES_SERVER: u32 = 8;
/// Headend: 16 consecutive manifest failures.
const SMOOTH_MAX_MANIFEST_FAILURES_HEADEND: u32 = 16;
/// Every profile: a stream missing from 5 refreshes in a row is abandoned.
const SMOOTH_MAX_REFRESH_MISSES: u32 = 5;
/// Embedded: 64 MiB held until every stream has its track id, room for one largest fragment. Provisional until measured (#4834): a Smooth manifest pull would exercise it.
const SMOOTH_MAX_HELD_BYTES_EMBEDDED: usize = 64 << 20;
/// Device: 64 MiB held until every stream has its track id, room for one largest fragment.
const SMOOTH_MAX_HELD_BYTES_DEVICE: usize = 64 << 20;
/// Server: 64 MiB held until every stream has its track id, room for one largest fragment.
const SMOOTH_MAX_HELD_BYTES_SERVER: usize = 64 << 20;
/// Headend: 128 MiB held until every stream has its track id.
const SMOOTH_MAX_HELD_BYTES_HEADEND: usize = 128 << 20;
/// Every profile: 64 MiB, a ceiling not an allocation, so a 4K or contribution-rate fragment is never refused.
const SMOOTH_MAX_FRAGMENT_BYTES: usize = broadcast_core::units::UNIT_BYTES_4K;
/// Embedded: 2500 chunks per stream plan. Provisional until measured (#4834): a Smooth manifest pull would exercise it.
const SMOOTH_MAX_PLAN_LEN_EMBEDDED: usize = 2500;
/// Device: 5000 chunks per stream plan.
const SMOOTH_MAX_PLAN_LEN_DEVICE: usize = 5000;
/// Server: 10 000, the value the origin always used.
const SMOOTH_MAX_PLAN_LEN_SERVER: usize = 10_000;
/// Headend: 40 000 chunks per stream plan.
const SMOOTH_MAX_PLAN_LEN_HEADEND: usize = 40_000;
/// Embedded: 8 streams, one video with a few audio languages; each may hold a largest fragment.
const SMOOTH_MAX_STREAMS_EMBEDDED: usize = 8;
/// Device: 16 streams, a film with a dozen audio languages.
const SMOOTH_MAX_STREAMS_DEVICE: usize = 16;
/// Server: 32 streams, several videos and two dozen audio languages.
const SMOOTH_MAX_STREAMS_SERVER: usize = 32;
/// Headend: 64 streams.
const SMOOTH_MAX_STREAMS_HEADEND: usize = 64;
/// Embedded: 100 000 chunks in all plans, 1.6 MB: 8 streams of six hours in 2 s chunks.
const SMOOTH_MAX_CHUNKS_EMBEDDED: usize = 100_000;
/// Device: 200 000 chunks in all plans, 3.2 MB: 16 streams of six hours in 2 s chunks.
const SMOOTH_MAX_CHUNKS_DEVICE: usize = 200_000;
/// Server: 800 000 chunks in all plans, 12.8 MB: 18 streams of a day in 2 s chunks.
const SMOOTH_MAX_CHUNKS_SERVER: usize = 800_000;
/// Headend: 3 200 000 chunks in all plans, 51.2 MB: 64 streams of a day in 2 s chunks.
const SMOOTH_MAX_CHUNKS_HEADEND: usize = 3_200_000;
/// Embedded: 4 fragment fetches at once.
const SMOOTH_MAX_INFLIGHT_FRAGMENTS_EMBEDDED: NonZeroUsize = match NonZeroUsize::new(4) {
    Some(n) => n,
    None => NonZeroUsize::MIN,
};
/// Device: 8 fragment fetches at once.
const SMOOTH_MAX_INFLIGHT_FRAGMENTS_DEVICE: NonZeroUsize = match NonZeroUsize::new(8) {
    Some(n) => n,
    None => NonZeroUsize::MIN,
};
/// Server: 16 fragment fetches at once.
const SMOOTH_MAX_INFLIGHT_FRAGMENTS_SERVER: NonZeroUsize = match NonZeroUsize::new(16) {
    Some(n) => n,
    None => NonZeroUsize::MIN,
};
/// Headend: 32 fragment fetches at once.
const SMOOTH_MAX_INFLIGHT_FRAGMENTS_HEADEND: NonZeroUsize = match NonZeroUsize::new(32) {
    Some(n) => n,
    None => NonZeroUsize::MIN,
};
/// Every profile: a cached live manifest is at most 2 minutes behind, 60 chunks of 2 s.
const SMOOTH_MAX_COPY_LAG: Duration = Duration::from_secs(120);
/// Every profile: a live manifest refresh waits at least 500 ms.
const SMOOTH_REFRESH_MIN: Duration = Duration::from_millis(500);
/// Every profile: a live manifest refresh waits at most 5 s.
const SMOOTH_REFRESH_MAX: Duration = Duration::from_secs(5);
/// Embedded: 64 MiB of queued output, room for one largest unit (the broadcast-client session value).
const SMOOTH_MAX_QUEUED_OUTPUT_BYTES_EMBEDDED: NonZeroUsize = match NonZeroUsize::new(64 << 20) {
    Some(n) => n,
    None => NonZeroUsize::MIN,
};
/// Device: 64 MiB of queued output, room for one largest unit.
const SMOOTH_MAX_QUEUED_OUTPUT_BYTES_DEVICE: NonZeroUsize = match NonZeroUsize::new(64 << 20) {
    Some(n) => n,
    None => NonZeroUsize::MIN,
};
/// Server: 256 MiB of queued output, the origin's value.
const SMOOTH_MAX_QUEUED_OUTPUT_BYTES_SERVER: NonZeroUsize = match NonZeroUsize::new(256 << 20) {
    Some(n) => n,
    None => NonZeroUsize::MIN,
};
/// Headend: 512 MiB of queued output across a multiplex.
const SMOOTH_MAX_QUEUED_OUTPUT_BYTES_HEADEND: NonZeroUsize = match NonZeroUsize::new(512 << 20) {
    Some(n) => n,
    None => NonZeroUsize::MIN,
};

impl SmoothTuning {
    /// The [`broadcast_core::Profile`] preset: every field is a documented
    /// constant of this module, replaceable through its `with_*` setter.
    #[must_use]
    pub const fn for_profile(profile: broadcast_core::Profile) -> Self {
        let manifest = SmoothLimits::for_profile(profile);
        let xml = manifest
            .xml
            .with_max_bytes(SMOOTH_MAX_MANIFEST_BYTES)
            .with_max_depth(profile.select(
                SMOOTH_MAX_DEPTH_EMBEDDED,
                SMOOTH_MAX_DEPTH_DEVICE,
                SMOOTH_MAX_DEPTH_SERVER,
                SMOOTH_MAX_DEPTH_HEADEND,
            ))
            .with_max_elements(profile.select(
                SMOOTH_MAX_ELEMENTS_EMBEDDED,
                SMOOTH_MAX_ELEMENTS_DEVICE,
                SMOOTH_MAX_ELEMENTS_SERVER,
                SMOOTH_MAX_ELEMENTS_HEADEND,
            ))
            .with_max_attribute_bytes(SMOOTH_MAX_ATTRIBUTE_BYTES)
            .with_max_attributes(profile.select(
                SMOOTH_MAX_ATTRIBUTES_EMBEDDED,
                SMOOTH_MAX_ATTRIBUTES_DEVICE,
                SMOOTH_MAX_ATTRIBUTES_SERVER,
                SMOOTH_MAX_ATTRIBUTES_HEADEND,
            ));
        Self {
            manifest: manifest
                .with_xml(xml)
                .with_max_chunk_run(profile.select(
                    SMOOTH_MAX_CHUNK_RUN_EMBEDDED,
                    SMOOTH_MAX_CHUNK_RUN_DEVICE,
                    SMOOTH_MAX_CHUNK_RUN_SERVER,
                    SMOOTH_MAX_CHUNK_RUN_HEADEND,
                ))
                .with_max_codec_private_data_hex_len(SMOOTH_CODEC_PRIVATE_DATA_HEX_LEN),
            live_join_fragments: SMOOTH_LIVE_JOIN_FRAGMENTS,
            max_fragment_failures: profile.select(
                SMOOTH_MAX_FRAGMENT_FAILURES_EMBEDDED,
                SMOOTH_MAX_FRAGMENT_FAILURES_DEVICE,
                SMOOTH_MAX_FRAGMENT_FAILURES_SERVER,
                SMOOTH_MAX_FRAGMENT_FAILURES_HEADEND,
            ),
            max_manifest_failures: profile.select(
                SMOOTH_MAX_MANIFEST_FAILURES_EMBEDDED,
                SMOOTH_MAX_MANIFEST_FAILURES_DEVICE,
                SMOOTH_MAX_MANIFEST_FAILURES_SERVER,
                SMOOTH_MAX_MANIFEST_FAILURES_HEADEND,
            ),
            max_refresh_misses: SMOOTH_MAX_REFRESH_MISSES,
            max_held_bytes: profile.select(
                SMOOTH_MAX_HELD_BYTES_EMBEDDED,
                SMOOTH_MAX_HELD_BYTES_DEVICE,
                SMOOTH_MAX_HELD_BYTES_SERVER,
                SMOOTH_MAX_HELD_BYTES_HEADEND,
            ),
            max_fragment_bytes: SMOOTH_MAX_FRAGMENT_BYTES,
            max_plan_len: profile.select(
                SMOOTH_MAX_PLAN_LEN_EMBEDDED,
                SMOOTH_MAX_PLAN_LEN_DEVICE,
                SMOOTH_MAX_PLAN_LEN_SERVER,
                SMOOTH_MAX_PLAN_LEN_HEADEND,
            ),
            max_streams: profile.select(
                SMOOTH_MAX_STREAMS_EMBEDDED,
                SMOOTH_MAX_STREAMS_DEVICE,
                SMOOTH_MAX_STREAMS_SERVER,
                SMOOTH_MAX_STREAMS_HEADEND,
            ),
            max_chunks: profile.select(
                SMOOTH_MAX_CHUNKS_EMBEDDED,
                SMOOTH_MAX_CHUNKS_DEVICE,
                SMOOTH_MAX_CHUNKS_SERVER,
                SMOOTH_MAX_CHUNKS_HEADEND,
            ),
            max_inflight_fragments: profile.select(
                SMOOTH_MAX_INFLIGHT_FRAGMENTS_EMBEDDED,
                SMOOTH_MAX_INFLIGHT_FRAGMENTS_DEVICE,
                SMOOTH_MAX_INFLIGHT_FRAGMENTS_SERVER,
                SMOOTH_MAX_INFLIGHT_FRAGMENTS_HEADEND,
            ),
            max_copy_lag: SMOOTH_MAX_COPY_LAG,
            refresh_min: SMOOTH_REFRESH_MIN,
            refresh_max: SMOOTH_REFRESH_MAX,
            max_queued_output_bytes: profile.select(
                SMOOTH_MAX_QUEUED_OUTPUT_BYTES_EMBEDDED,
                SMOOTH_MAX_QUEUED_OUTPUT_BYTES_DEVICE,
                SMOOTH_MAX_QUEUED_OUTPUT_BYTES_SERVER,
                SMOOTH_MAX_QUEUED_OUTPUT_BYTES_HEADEND,
            ),
        }
    }

    /// Replace [`Self::manifest`].
    #[must_use]
    pub const fn with_manifest(mut self, manifest: SmoothLimits) -> Self {
        self.manifest = manifest;
        self
    }

    /// Replace [`Self::live_join_fragments`].
    #[must_use]
    pub const fn with_live_join_fragments(mut self, live_join_fragments: usize) -> Self {
        self.live_join_fragments = live_join_fragments;
        self
    }

    /// Replace [`Self::max_fragment_failures`].
    #[must_use]
    pub const fn with_max_fragment_failures(mut self, max_fragment_failures: u32) -> Self {
        self.max_fragment_failures = max_fragment_failures;
        self
    }

    /// Replace [`Self::max_manifest_failures`].
    #[must_use]
    pub const fn with_max_manifest_failures(mut self, max_manifest_failures: u32) -> Self {
        self.max_manifest_failures = max_manifest_failures;
        self
    }

    /// Replace [`Self::max_refresh_misses`].
    #[must_use]
    pub const fn with_max_refresh_misses(mut self, max_refresh_misses: u32) -> Self {
        self.max_refresh_misses = max_refresh_misses;
        self
    }

    /// Replace [`Self::max_held_bytes`].
    #[must_use]
    pub const fn with_max_held_bytes(mut self, max_held_bytes: usize) -> Self {
        self.max_held_bytes = max_held_bytes;
        self
    }

    /// Replace [`Self::max_fragment_bytes`].
    #[must_use]
    pub const fn with_max_fragment_bytes(mut self, max_fragment_bytes: usize) -> Self {
        self.max_fragment_bytes = max_fragment_bytes;
        self
    }

    /// Replace [`Self::max_plan_len`].
    #[must_use]
    pub const fn with_max_plan_len(mut self, max_plan_len: usize) -> Self {
        self.max_plan_len = max_plan_len;
        self
    }

    /// Replace [`Self::max_streams`].
    #[must_use]
    pub const fn with_max_streams(mut self, max_streams: usize) -> Self {
        self.max_streams = max_streams;
        self
    }

    /// Replace [`Self::max_chunks`].
    #[must_use]
    pub const fn with_max_chunks(mut self, max_chunks: usize) -> Self {
        self.max_chunks = max_chunks;
        self
    }

    /// Replace [`Self::max_inflight_fragments`].
    #[must_use]
    pub const fn with_max_inflight_fragments(
        mut self,
        max_inflight_fragments: NonZeroUsize,
    ) -> Self {
        self.max_inflight_fragments = max_inflight_fragments;
        self
    }

    /// Replace [`Self::max_copy_lag`].
    #[must_use]
    pub const fn with_max_copy_lag(mut self, max_copy_lag: Duration) -> Self {
        self.max_copy_lag = max_copy_lag;
        self
    }

    /// Replace [`Self::refresh_min`].
    #[must_use]
    pub const fn with_refresh_min(mut self, refresh_min: Duration) -> Self {
        self.refresh_min = refresh_min;
        self
    }

    /// Replace [`Self::refresh_max`].
    #[must_use]
    pub const fn with_refresh_max(mut self, refresh_max: Duration) -> Self {
        self.refresh_max = refresh_max;
        self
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
}

impl SmoothClientConfig {
    /// A client for the manifest at `manifest_url` (an absolute URL, e.g.
    /// `http://origin/live/Manifest`) running on the caller's `tuning`. A string
    /// that does not parse leaves [`SmoothClientConfig::manifest_url`] at a
    /// placeholder that no origin serves; [`SmoothClientConfig::with_manifest_url`]
    /// takes a `Url` already parsed.
    pub fn new(
        manifest_url: impl Into<String>,
        isobmff_limits: isobmff::Limits,
        tuning: SmoothTuning,
    ) -> Self {
        let mut config = Self::with_placeholder_url(isobmff_limits, tuning);
        let Ok(url) = Url::parse(&manifest_url.into()) else {
            return config;
        };
        config.manifest_url = url;
        config
    }

    /// Replace [`SmoothClientConfig::manifest_url`].
    #[must_use]
    pub fn with_manifest_url(mut self, manifest_url: Url) -> Self {
        self.manifest_url = manifest_url;
        self
    }
}

impl SmoothClientConfig {
    fn with_placeholder_url(isobmff_limits: isobmff::Limits, tuning: SmoothTuning) -> Self {
        Self {
            manifest_url: DEFAULT_MANIFEST_URL.clone(),
            damage_policy: broadcast_core::damage::DamagePolicy::default(),
            live_join_fragments: tuning.live_join_fragments,
            max_fragment_failures: tuning.max_fragment_failures,
            max_manifest_failures: tuning.max_manifest_failures,
            max_refresh_misses: tuning.max_refresh_misses,
            max_held_bytes: tuning.max_held_bytes,
            manifest: tuning.manifest,
            max_fragment_bytes: tuning.max_fragment_bytes,
            max_plan_len: tuning.max_plan_len,
            max_streams: tuning.max_streams,
            max_chunks: tuning.max_chunks,
            max_inflight_fragments: tuning.max_inflight_fragments,
            max_copy_lag: tuning.max_copy_lag,
            isobmff_limits,
            refresh_min: tuning.refresh_min,
            refresh_max: tuning.refresh_max,
            video_quality: QualitySelector::first(),
            max_queued_output_bytes: tuning.max_queued_output_bytes,
        }
    }
}

impl SmoothClientConfig {
    /// Set [`Self::damage_policy`].
    #[must_use]
    pub fn with_damage_policy(
        mut self,
        damage_policy: broadcast_core::damage::DamagePolicy,
    ) -> Self {
        self.damage_policy = damage_policy;
        self
    }

    /// Set [`Self::live_join_fragments`].
    #[must_use]
    pub fn with_live_join_fragments(mut self, live_join_fragments: usize) -> Self {
        self.live_join_fragments = live_join_fragments;
        self
    }

    /// Set [`Self::max_fragment_failures`].
    #[must_use]
    pub fn with_max_fragment_failures(mut self, max_fragment_failures: u32) -> Self {
        self.max_fragment_failures = max_fragment_failures;
        self
    }

    /// Set [`Self::max_manifest_failures`].
    #[must_use]
    pub fn with_max_manifest_failures(mut self, max_manifest_failures: u32) -> Self {
        self.max_manifest_failures = max_manifest_failures;
        self
    }

    /// Set [`Self::max_refresh_misses`].
    #[must_use]
    pub fn with_max_refresh_misses(mut self, max_refresh_misses: u32) -> Self {
        self.max_refresh_misses = max_refresh_misses;
        self
    }

    /// Set [`Self::max_held_bytes`].
    #[must_use]
    pub fn with_max_held_bytes(mut self, max_held_bytes: usize) -> Self {
        self.max_held_bytes = max_held_bytes;
        self
    }

    /// Set [`Self::manifest`].
    #[must_use]
    pub fn with_manifest(mut self, manifest: SmoothLimits) -> Self {
        self.manifest = manifest;
        self
    }

    /// Set [`Self::max_fragment_bytes`].
    #[must_use]
    pub fn with_max_fragment_bytes(mut self, max_fragment_bytes: usize) -> Self {
        self.max_fragment_bytes = max_fragment_bytes;
        self
    }

    /// Set [`Self::max_plan_len`].
    #[must_use]
    pub fn with_max_plan_len(mut self, max_plan_len: usize) -> Self {
        self.max_plan_len = max_plan_len;
        self
    }

    /// Set [`Self::max_streams`].
    #[must_use]
    pub fn with_max_streams(mut self, max_streams: usize) -> Self {
        self.max_streams = max_streams;
        self
    }

    /// Set [`Self::max_chunks`].
    #[must_use]
    pub fn with_max_chunks(mut self, max_chunks: usize) -> Self {
        self.max_chunks = max_chunks;
        self
    }

    /// Set [`Self::max_inflight_fragments`].
    #[must_use]
    pub fn with_max_inflight_fragments(mut self, max_inflight_fragments: NonZeroUsize) -> Self {
        self.max_inflight_fragments = max_inflight_fragments;
        self
    }

    /// Set [`Self::max_copy_lag`].
    #[must_use]
    pub fn with_max_copy_lag(mut self, max_copy_lag: Duration) -> Self {
        self.max_copy_lag = max_copy_lag;
        self
    }

    /// Set [`Self::refresh_min`].
    #[must_use]
    pub fn with_refresh_min(mut self, refresh_min: Duration) -> Self {
        self.refresh_min = refresh_min;
        self
    }

    /// Set [`Self::refresh_max`].
    #[must_use]
    pub fn with_refresh_max(mut self, refresh_max: Duration) -> Self {
        self.refresh_max = refresh_max;
        self
    }

    /// Set [`Self::max_queued_output_bytes`].
    #[must_use]
    pub fn with_max_queued_output_bytes(mut self, bytes: NonZeroUsize) -> Self {
        self.max_queued_output_bytes = bytes;
        self
    }

    /// Set [`Self::video_quality`].
    #[must_use]
    pub fn with_video_quality(mut self, video_quality: QualitySelector) -> Self {
        self.video_quality = video_quality;
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tuning() -> SmoothTuning {
        SmoothTuning {
            manifest: test_harness::limits::smooth_limits(),
            live_join_fragments: 2,
            max_fragment_failures: 5,
            max_manifest_failures: 5,
            max_refresh_misses: 5,
            max_held_bytes: 32 << 20,
            max_fragment_bytes: 16 << 20,
            max_plan_len: 10_000,
            max_streams: 32,
            max_chunks: 200_000,
            max_inflight_fragments: NonZeroUsize::new(16).expect("not zero"),
            max_copy_lag: Duration::from_secs(120),
            refresh_min: Duration::from_millis(500),
            refresh_max: Duration::from_secs(5),
            max_queued_output_bytes: NonZeroUsize::MAX,
        }
    }

    #[test]
    fn new_carries_the_manifest_url_bytes_for_bytes() {
        let config = SmoothClientConfig::new(
            "http://origin.example/live/Manifest?token=a%20b",
            test_harness::isobmff_limits(),
            (tuning()).with_max_queued_output_bytes(core::num::NonZeroUsize::MAX),
        );
        assert_eq!(
            config.manifest_url.as_str(),
            "http://origin.example/live/Manifest?token=a%20b"
        );
    }

    #[test]
    fn with_manifest_url_replaces_the_url_and_keeps_the_tunables() {
        let config = SmoothClientConfig::new(
            "http://a.example/Manifest",
            test_harness::isobmff_limits(),
            (tuning()).with_max_queued_output_bytes(core::num::NonZeroUsize::MAX),
        )
        .with_live_join_fragments(7)
        .with_manifest_url(Url::parse("http://b.example/Manifest").expect("URL"));
        assert_eq!(config.manifest_url.as_str(), "http://b.example/Manifest");
        assert_eq!(config.live_join_fragments, 7);
    }

    #[test]
    fn a_parsed_manifest_url_is_kept() {
        assert!(
            SmoothClientConfig::new(
                "http://localhost/Manifest",
                test_harness::isobmff_limits(),
                (tuning()).with_max_queued_output_bytes(core::num::NonZeroUsize::MAX)
            )
            .manifest_url
            .has_host()
        );
    }

    #[test]
    fn new_carries_the_callers_tuning() {
        let tuning = tuning();
        let config = SmoothClientConfig::new(
            "http://localhost/Manifest",
            test_harness::isobmff_limits(),
            (tuning.clone()).with_max_queued_output_bytes(core::num::NonZeroUsize::MAX),
        );
        assert_eq!(config.max_held_bytes, tuning.max_held_bytes);
        assert_eq!(config.max_fragment_bytes, tuning.max_fragment_bytes);
        assert_eq!(config.manifest, tuning.manifest);
        assert_eq!(config.max_streams, tuning.max_streams);
        assert_eq!(config.max_chunks, tuning.max_chunks);
        assert_eq!(config.max_inflight_fragments, tuning.max_inflight_fragments);
    }

    #[test]
    fn every_timing_setter_reads_back() {
        let config = SmoothClientConfig::new(
            "http://localhost/Manifest",
            test_harness::isobmff_limits(),
            (tuning()).with_max_queued_output_bytes(core::num::NonZeroUsize::MAX),
        )
        .with_max_refresh_misses(7)
        .with_refresh_min(Duration::from_millis(150))
        .with_refresh_max(Duration::from_secs(9));
        assert_eq!(config.max_refresh_misses, 7);
        assert_eq!(config.refresh_min, Duration::from_millis(150));
        assert_eq!(config.refresh_max, Duration::from_secs(9));
    }

    #[test]
    fn the_quality_selector_debug_names_its_type() {
        assert!(format!("{:?}", QualitySelector::first()).contains("QualitySelector"));
    }
}
