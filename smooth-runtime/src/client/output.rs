//! What the engine hands back: [`Output`], drained with
//! [`super::SmoothClient::next_output`].

use broadcast_core::ids::TrackId;
use broadcast_core::impl_spec_display;
use transmux::{Sample, TrackSpec};

use super::action::StreamId;
use crate::error::SmoothError;

/// One selectable video `QualityLevel`.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct QualityInfo {
    /// `QualityLevel@Bitrate`, bits per second.
    pub bitrate: u64,
    /// `(MaxWidth, MaxHeight)`.
    pub resolution: Option<(u32, u32)>,
    /// The RFC 6381 codec string, when it can be derived.
    pub codecs: Option<String>,
}

/// Why a manifest could not be used.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum ManifestFault {
    /// The fetch failed (transport, timeout or HTTP status).
    Fetch,
    /// The body is not UTF-8.
    Utf8,
    /// The body is not a parseable Smooth manifest.
    Parse,
    /// A chunk timeline could not be enumerated.
    Timeline,
    /// The body is longer than `max_manifest_bytes`.
    TooLarge,
}

impl ManifestFault {
    /// A stable machine-readable label.
    pub fn name(&self) -> &'static str {
        match self {
            Self::Fetch => "fetch",
            Self::Utf8 => "utf8",
            Self::Parse => "parse",
            Self::Timeline => "timeline",
            Self::TooLarge => "too_large",
        }
    }
}

impl_spec_display!(ManifestFault);

/// Something the engine gave up on and carried on without.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Dropped {
    /// A manifest fetch or parse failed and will be retried.
    Manifest(ManifestFault),
    /// A live fragment kept failing, or left the live manifest before it was fetched, and was
    /// skipped, with any after it that playback jumped over.
    Fragment {
        /// The stream it belonged to.
        stream: StreamId,
        /// The final HTTP status, when HTTP failed it.
        status: Option<http::StatusCode>,
    },
    /// A fragment URL template did not resolve against the manifest URL.
    FragmentUrl {
        /// The stream it belonged to.
        stream: StreamId,
    },
    /// A stream vanished from the refreshed manifest for too long and was dropped.
    StreamLost {
        /// The stream that was dropped.
        stream: StreamId,
    },
}

impl Dropped {
    /// The one damage report this drop stands for: `Dropped` names what was
    /// given up on in Smooth's own terms, the report carries the severity and
    /// is what the caller's `DamagePolicy` decides on.
    #[must_use]
    pub fn damage(&self) -> broadcast_core::damage::Damage {
        use broadcast_core::damage::{Damage, DamageKind, Severity};
        match self {
            Self::Manifest(_) => Damage::new(
                DamageKind::MetadataSkipped,
                Severity::Degraded,
                "Smooth manifest",
            ),
            Self::Fragment { stream, .. } => Damage::new(
                DamageKind::MediaUnitDropped,
                Severity::Degraded,
                "Smooth fragment",
            )
            .with_ordinal(u64::try_from(stream.get()).unwrap_or(u64::MAX)),
            Self::FragmentUrl { stream } => Damage::new(
                DamageKind::MetadataSkipped,
                Severity::Degraded,
                "Smooth fragment URL",
            )
            .with_ordinal(u64::try_from(stream.get()).unwrap_or(u64::MAX)),
            Self::StreamLost { stream } => Damage::new(
                DamageKind::TrackDropped,
                Severity::Degraded,
                "Smooth stream",
            )
            .with_ordinal(u64::try_from(stream.get()).unwrap_or(u64::MAX)),
        }
    }
}

/// A failed fetch that is worth another try. The caller decides how long to wait (its backoff
/// and any `Retry-After`), then hands the value back to [`super::SmoothClient::retry`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Retry {
    /// The manifest fetch failed.
    Manifest {
        /// Consecutive manifest failures including this one, from 1.
        attempt: u32,
    },
    /// A fragment fetch failed.
    Fragment {
        /// The stream whose fragment failed.
        stream: StreamId,
        /// Consecutive failures of this stream's fragment including this one, from 1.
        attempt: u32,
    },
}

impl Retry {
    /// Stable label of the resource: `manifest` or `fragment`.
    #[must_use]
    pub fn name(&self) -> &'static str {
        match self {
            Self::Manifest { .. } => "manifest",
            Self::Fragment { .. } => "fragment",
        }
    }

    /// Consecutive failures of the same resource including this one, from 1.
    #[must_use]
    pub fn attempt(&self) -> u32 {
        match self {
            Self::Manifest { attempt } | Self::Fragment { attempt, .. } => *attempt,
        }
    }
}

impl_spec_display!(Retry);

/// One thing the host should act on.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub enum Output {
    /// The video `QualityLevel`s on offer and the index chosen.
    Qualities {
        /// One entry per `QualityLevel` of the first video stream.
        qualities: Vec<QualityInfo>,
        /// Index into `qualities`.
        chosen: usize,
    },
    /// The first manifest fetch answered 404/410.
    ManifestNotFound,
    /// Every stream's first fragment resolved: the track set, one per stream, ids
    /// `1..` in stream order.
    Tracks(Vec<TrackSpec>),
    /// A track's codec configuration changed because the host switched the video
    /// `QualityLevel`: the complete replacement track set, same ids and order as
    /// [`Output::Tracks`]. Emitted once, before the first sample of the new level;
    /// [`Output::Tracks`] itself is announced only once.
    TracksChanged(Vec<TrackSpec>),
    /// One demuxed sample, timestamps in its track's timescale.
    Sample {
        /// The track carrying it.
        track: TrackId,
        /// The sample.
        sample: Sample,
    },
    /// A gap in the timeline: samples were skipped or the live window moved past
    /// the last fragment.
    Discontinuity,
    /// Content the reader skipped, altered, resynchronised past or truncated —
    /// the one [`broadcast_core::damage::Damage`] report, in order with the
    /// samples around it. What it means is the caller's
    /// [`SmoothClientConfig::damage_policy`](crate::SmoothClientConfig::damage_policy);
    /// with `Fail` the session ends with
    /// [`Output::Fatal`]`(`[`SmoothError::Damage`](crate::SmoothError::Damage)`)`
    /// carrying the same report.
    Damage(broadcast_core::damage::Damage),
    /// Carried on without something.
    Dropped(Dropped),
    /// A fetch failed and is to be tried again after the caller's wait: see [`Retry`].
    Retry(Retry),
    /// A static presentation played to its end.
    Ended,
    /// The session is over.
    Fatal(SmoothError),
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_manifest_fault_has_its_own_label() {
        assert_eq!(ManifestFault::Fetch.name(), "fetch");
        assert_eq!(ManifestFault::Utf8.name(), "utf8");
        assert_eq!(ManifestFault::Parse.name(), "parse");
        assert_eq!(ManifestFault::Timeline.name(), "timeline");
        assert_eq!(ManifestFault::TooLarge.name(), "too_large");
    }
}
