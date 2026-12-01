//! Tunables: [`SmoothClientConfig`] and the video-quality choice
//! [`QualitySelector`].

use std::fmt;
use std::num::NonZeroUsize;
use std::sync::{Arc, LazyLock};
use std::time::Duration;

use broadcast_common::xml_chars::XmlLimits;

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
    /// Live join point, in fragments behind the newest.
    pub live_join_fragments: usize,
    /// Consecutive failures of one fragment before it is skipped (live) or the session ends (static).
    pub max_fragment_failures: u32,
    /// Consecutive manifest failures before the session ends.
    pub max_manifest_failures: u32,
    /// Consecutive refreshes lacking a stream before that stream is abandoned.
    pub max_refresh_misses: u32,
    /// Fragment body bytes held back, across every stream, until all of them have
    /// announced their local track id. Past it the streams that have not announced one
    /// are abandoned ([`Dropped::StreamLost`](super::Dropped::StreamLost)), so an origin
    /// that serves one stream nothing usable cannot make the healthy streams' fragments
    /// accumulate without bound.
    pub max_held_bytes: usize,
    /// The bounds the Manifest is read under; a body longer than
    /// [`XmlLimits::max_bytes`] is a
    /// [`ManifestFault::TooLarge`](super::ManifestFault::TooLarge) manifest failure.
    pub manifest_xml: XmlLimits,
    /// Longest fragment body accepted; a longer one ends the session with
    /// [`SmoothError::FragmentTooLarge`](crate::SmoothError::FragmentTooLarge).
    pub max_fragment_bytes: usize,
    /// Most chunks one stream's plan may hold: a live refresh that appends more drops the
    /// oldest of them and the session reports [`Output::Discontinuity`](super::Output::Discontinuity).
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

/// The numbers a [`SmoothClientConfig`] runs on, all the caller's: no value is
/// chosen by this crate.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SmoothTuning {
    /// See [`SmoothClientConfig::manifest_xml`].
    pub manifest_xml: XmlLimits,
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
    /// See [`SmoothClientConfig::refresh_min`].
    pub refresh_min: Duration,
    /// See [`SmoothClientConfig::refresh_max`].
    pub refresh_max: Duration,
}

impl SmoothClientConfig {
    /// A client for the manifest at `manifest_url` (an absolute URL, e.g.
    /// `http://origin/live/Manifest`) running on the caller's `tuning`. A string
    /// that does not parse leaves [`SmoothClientConfig::manifest_url`] at a
    /// placeholder that no origin serves; [`SmoothClientConfig::with_manifest_url`]
    /// takes a `Url` already parsed.
    pub fn new(
        manifest_url: impl Into<String>,
        max_queued_output_bytes: NonZeroUsize,
        isobmff_limits: isobmff::Limits,
        tuning: SmoothTuning,
    ) -> Self {
        let mut config =
            Self::with_placeholder_url(max_queued_output_bytes, isobmff_limits, tuning);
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
    fn with_placeholder_url(
        max_queued_output_bytes: NonZeroUsize,
        isobmff_limits: isobmff::Limits,
        tuning: SmoothTuning,
    ) -> Self {
        Self {
            manifest_url: DEFAULT_MANIFEST_URL.clone(),
            damage_policy: broadcast_core::damage::DamagePolicy::new(),
            live_join_fragments: tuning.live_join_fragments,
            max_fragment_failures: tuning.max_fragment_failures,
            max_manifest_failures: tuning.max_manifest_failures,
            max_refresh_misses: tuning.max_refresh_misses,
            max_held_bytes: tuning.max_held_bytes,
            manifest_xml: tuning.manifest_xml,
            max_fragment_bytes: tuning.max_fragment_bytes,
            max_plan_len: tuning.max_plan_len,
            isobmff_limits,
            refresh_min: tuning.refresh_min,
            refresh_max: tuning.refresh_max,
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

    /// Set [`Self::manifest_xml`].
    #[must_use]
    pub fn with_manifest_xml(mut self, manifest_xml: XmlLimits) -> Self {
        self.manifest_xml = manifest_xml;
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

    fn tuning() -> SmoothTuning {
        SmoothTuning {
            manifest_xml: test_harness::limits::smooth_xml(),
            live_join_fragments: 2,
            max_fragment_failures: 5,
            max_manifest_failures: 5,
            max_refresh_misses: 5,
            max_held_bytes: 32 << 20,
            max_fragment_bytes: 16 << 20,
            max_plan_len: 10_000,
            refresh_min: Duration::from_millis(500),
            refresh_max: Duration::from_secs(5),
        }
    }

    #[test]
    fn new_carries_the_manifest_url_bytes_for_bytes() {
        let config = SmoothClientConfig::new(
            "http://origin.example/live/Manifest?token=a%20b",
            core::num::NonZeroUsize::MAX,
            test_harness::isobmff_limits(),
            tuning(),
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
            core::num::NonZeroUsize::MAX,
            test_harness::isobmff_limits(),
            tuning(),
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
                core::num::NonZeroUsize::MAX,
                test_harness::isobmff_limits(),
                tuning()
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
            core::num::NonZeroUsize::MAX,
            test_harness::isobmff_limits(),
            tuning.clone(),
        );
        assert_eq!(config.max_held_bytes, tuning.max_held_bytes);
        assert_eq!(config.max_fragment_bytes, tuning.max_fragment_bytes);
        assert_eq!(config.manifest_xml, tuning.manifest_xml);
    }

    #[test]
    fn every_timing_setter_reads_back() {
        let config = SmoothClientConfig::new(
            "http://localhost/Manifest",
            core::num::NonZeroUsize::MAX,
            test_harness::isobmff_limits(),
            tuning(),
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
