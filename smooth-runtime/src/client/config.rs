//! Tunables: [`SmoothClientConfig`] and the video-quality choice
//! [`QualitySelector`].

use std::fmt;
use std::num::NonZeroUsize;
use std::sync::{Arc, LazyLock};
use std::time::Duration;

use url::Url;

use super::output::QualityInfo;
use broadcast_core::timescale::Timescale;

/// Fragments before the live edge a live join starts at.
pub const DEFAULT_LIVE_JOIN_FRAGMENTS: usize = 2;
/// Fragment fetch failures tolerated before a fragment is skipped (live) or the
/// session ends (static).
pub const DEFAULT_MAX_FRAGMENT_FAILURES: u32 = 5;
/// Manifest failures tolerated before the session ends.
pub const DEFAULT_MAX_MANIFEST_FAILURES: u32 = 5;
/// Consecutive refreshes lacking a stream before that stream is abandoned.
pub const DEFAULT_MAX_REFRESH_MISSES: u32 = 5;
/// Fragment body bytes held back, across every stream, until all of them have
/// announced their local track id.
pub const DEFAULT_MAX_HELD_BYTES: usize = 32 * 1024 * 1024;
/// Longest client Manifest body the session accepts, in bytes: the shared XML
/// reader's own document bound, which the manifest parser is given.
pub const DEFAULT_MAX_MANIFEST_BYTES: usize = broadcast_common::xml_chars::MAX_XML_BYTES;
/// Longest fragment body the session accepts, in bytes.
pub const DEFAULT_MAX_FRAGMENT_BYTES: usize = 16 * 1024 * 1024;
/// Most chunks one stream's plan may hold after a live refresh merges the
/// manifest's new ones.
pub const DEFAULT_MAX_PLAN_LEN: usize = 10_000;
/// Default for the ISO BMFF reader's hostile-input caps: the values `isobmff`
/// used to default to, held here until the crate's own defaults are removed.
pub const DEFAULT_ISOBMFF_LIMITS: isobmff::Limits = isobmff::Limits {
    max_depth: 16,
    max_moov_bytes: 256 << 20,
    max_samples_per_track: 50_000_000,
    max_sample_bytes: 64 << 20,
    max_fragment_bytes: 64 << 20,
    max_metadata_item_bytes: 16 << 20,
    max_items: u32::MAX,
    max_properties: u32::MAX,
    max_references: u32::MAX,
    max_fragment_samples: u64::MAX,
    max_item_ranges: u64::MAX,
    max_zero_width_trun_samples: 1 << 20,
    max_remembered_indexes: 16,
    max_carried_box_bytes: 0,
    max_resync_scan_bytes: u64::MAX,
    max_mdat_ranges_per_fragment: 1 << 16,
    max_top_level_boxes: 1 << 20,
};

/// Shortest live manifest refresh wait.
pub const DEFAULT_REFRESH_MIN: Duration = Duration::from_millis(500);
/// Longest live manifest refresh wait.
pub const DEFAULT_REFRESH_MAX: Duration = Duration::from_secs(5);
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
/// [`SmoothClientConfig::new`] (the manifest URL) and set what differs with the
/// `with_*` setters. Every engine field has a documented default.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct SmoothClientConfig {
    /// The manifest URL the first [`Action`](super::Action) fetches.
    pub manifest_url: Url,
    /// What each damage report means: `Report` (the default for everything)
    /// publishes it as [`Output::Damage`](super::Output::Damage) and keeps
    /// playing; `Fail` ends the session with the same report.
    pub damage_policy: broadcast_core::damage::DamagePolicy,
    /// Live join point, in fragments behind the newest.
    pub live_join_fragments: usize,
    /// Consecutive failures of one fragment before it is skipped (live) or the session ends (static); default 5.
    pub max_fragment_failures: u32,
    /// Consecutive manifest failures before the session ends; default 5.
    pub max_manifest_failures: u32,
    /// Consecutive refreshes lacking a stream before that stream is abandoned; default 5.
    pub max_refresh_misses: u32,
    /// Fragment body bytes held back, across every stream, until all of them have
    /// announced their local track id. Past it the streams that have not announced one
    /// are abandoned ([`Dropped::StreamLost`](super::Dropped::StreamLost)), so an origin
    /// that serves one stream nothing usable cannot make the healthy streams' fragments
    /// accumulate without bound; default 32 MiB.
    pub max_held_bytes: usize,
    /// Longest client Manifest body accepted; a longer one is a
    /// [`ManifestFault::TooLarge`](super::ManifestFault::TooLarge) manifest failure; default 4 MiB.
    pub max_manifest_bytes: usize,
    /// Longest fragment body accepted; a longer one ends the session with
    /// [`SmoothError::FragmentTooLarge`](crate::SmoothError::FragmentTooLarge); default 16 MiB.
    pub max_fragment_bytes: usize,
    /// Most chunks one stream's plan may hold: a live refresh that appends more drops the
    /// oldest of them and the session reports [`Output::Discontinuity`](super::Output::Discontinuity);
    /// default 10 000.
    pub max_plan_len: usize,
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

impl SmoothClientConfig {
    /// A client for the manifest at `manifest_url` (an absolute URL, e.g.
    /// `http://origin/live/Manifest`), with every engine tunable at its
    /// default. A string that does not parse leaves
    /// [`SmoothClientConfig::manifest_url`] at a placeholder that no origin
    /// serves; [`SmoothClientConfig::with_manifest_url`]
    /// takes a `Url` already parsed.
    pub fn new(manifest_url: impl Into<String>, max_queued_output_bytes: NonZeroUsize) -> Self {
        let mut config = Self::with_placeholder_url(max_queued_output_bytes);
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
    fn with_placeholder_url(max_queued_output_bytes: NonZeroUsize) -> Self {
        Self {
            manifest_url: DEFAULT_MANIFEST_URL.clone(),
            damage_policy: broadcast_core::damage::DamagePolicy::new(),
            live_join_fragments: DEFAULT_LIVE_JOIN_FRAGMENTS,
            max_fragment_failures: DEFAULT_MAX_FRAGMENT_FAILURES,
            max_manifest_failures: DEFAULT_MAX_MANIFEST_FAILURES,
            max_refresh_misses: DEFAULT_MAX_REFRESH_MISSES,
            max_held_bytes: DEFAULT_MAX_HELD_BYTES,
            max_manifest_bytes: DEFAULT_MAX_MANIFEST_BYTES,
            max_fragment_bytes: DEFAULT_MAX_FRAGMENT_BYTES,
            max_plan_len: DEFAULT_MAX_PLAN_LEN,
            isobmff_limits: DEFAULT_ISOBMFF_LIMITS,
            refresh_min: DEFAULT_REFRESH_MIN,
            refresh_max: DEFAULT_REFRESH_MAX,
            video_quality: QualitySelector::first(),
            max_queued_output_bytes,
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

    /// Set [`Self::max_manifest_bytes`].
    #[must_use]
    pub fn with_max_manifest_bytes(mut self, max_manifest_bytes: usize) -> Self {
        self.max_manifest_bytes = max_manifest_bytes;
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

    #[test]
    fn new_carries_the_manifest_url_bytes_for_bytes() {
        let config = SmoothClientConfig::new(
            "http://origin.example/live/Manifest?token=a%20b",
            core::num::NonZeroUsize::MAX,
        );
        assert_eq!(
            config.manifest_url.as_str(),
            "http://origin.example/live/Manifest?token=a%20b"
        );
    }

    #[test]
    fn with_manifest_url_replaces_the_url_and_keeps_the_tunables() {
        let config =
            SmoothClientConfig::new("http://a.example/Manifest", core::num::NonZeroUsize::MAX)
                .with_live_join_fragments(7)
                .with_manifest_url(Url::parse("http://b.example/Manifest").expect("URL"));
        assert_eq!(config.manifest_url.as_str(), "http://b.example/Manifest");
        assert_eq!(config.live_join_fragments, 7);
    }

    #[test]
    fn the_default_carries_a_parsed_placeholder_manifest() {
        assert!(
            SmoothClientConfig::new("http://localhost/Manifest", core::num::NonZeroUsize::MAX)
                .manifest_url
                .has_host()
        );
    }

    #[test]
    fn the_default_size_caps_are_32_and_16_mib() {
        let config =
            SmoothClientConfig::new("http://localhost/Manifest", core::num::NonZeroUsize::MAX);
        assert_eq!(config.max_held_bytes, 33_554_432);
        assert_eq!(config.max_fragment_bytes, 16_777_216);
    }

    #[test]
    fn every_timing_setter_reads_back() {
        let config =
            SmoothClientConfig::new("http://localhost/Manifest", core::num::NonZeroUsize::MAX)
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
