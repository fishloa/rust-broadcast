//! Hostile-input bounds the player adds on top of the manifest reader's.
//!
//! The document and element bounds are the manifest reader's
//! ([`broadcast_dash::limits::Limits`]); this module owns the ones that limit
//! segment addressing and the BaseURL alternates a plan combines.

/// Embedded: a small timeline. Measured (#4834): exercised on a real fixture by the Embedded harness.
const ADDRESS_MAX_TIMELINE_SEGMENTS_EMBEDDED: u64 = 100_000;
/// Device: one service's timeline.
const ADDRESS_MAX_TIMELINE_SEGMENTS_DEVICE: u64 = 500_000;
/// Server: a multi-program timeline.
const ADDRESS_MAX_TIMELINE_SEGMENTS_SERVER: u64 = 1_000_000;
/// Headend: a full multiplex timeline.
const ADDRESS_MAX_TIMELINE_SEGMENTS_HEADEND: u64 = 4_000_000;

/// Embedded: a few base locations. Measured (#4834): exercised on a real fixture by the Embedded harness.
const ADDRESS_MAX_BASE_CANDIDATES_EMBEDDED: usize = 8;
/// Device: one service's alternates.
const ADDRESS_MAX_BASE_CANDIDATES_DEVICE: usize = 16;
/// Server: several programs' alternates.
const ADDRESS_MAX_BASE_CANDIDATES_SERVER: usize = 64;
/// Headend: a full multiplex of alternates.
const ADDRESS_MAX_BASE_CANDIDATES_HEADEND: usize = 256;

/// The segment-addressing bounds, all the caller's.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct AddressBounds {
    /// Most Media Segments one `SegmentTimeline` may describe once `@r` and
    /// `Pattern` repeats are expanded. The expansion is lazy: one run per `S`
    /// element, whatever it repeats, so this bounds the segment count (the
    /// index arithmetic and the plan a client walks), and the memory a
    /// timeline holds follows the `S` elements and pattern steps the MPD
    /// carries, which the manifest reader's own limits bound.
    pub max_timeline_segments: u64,
    /// Most candidate base locations kept when `BaseURL` alternates are
    /// combined across levels.
    pub max_base_candidates: usize,
}

impl AddressBounds {
    /// The [`broadcast_core::Profile`] preset: every field is a documented constant of
    /// this module, replaceable through its `with_*` setter.
    #[must_use]
    pub const fn for_profile(profile: broadcast_core::Profile) -> Self {
        Self {
            max_timeline_segments: profile.select(
                ADDRESS_MAX_TIMELINE_SEGMENTS_EMBEDDED,
                ADDRESS_MAX_TIMELINE_SEGMENTS_DEVICE,
                ADDRESS_MAX_TIMELINE_SEGMENTS_SERVER,
                ADDRESS_MAX_TIMELINE_SEGMENTS_HEADEND,
            ),
            max_base_candidates: profile.select(
                ADDRESS_MAX_BASE_CANDIDATES_EMBEDDED,
                ADDRESS_MAX_BASE_CANDIDATES_DEVICE,
                ADDRESS_MAX_BASE_CANDIDATES_SERVER,
                ADDRESS_MAX_BASE_CANDIDATES_HEADEND,
            ),
        }
    }

    /// Replace [`Self::max_timeline_segments`].
    #[must_use]
    pub const fn with_max_timeline_segments(mut self, max_timeline_segments: u64) -> Self {
        self.max_timeline_segments = max_timeline_segments;
        self
    }

    /// Replace [`Self::max_base_candidates`].
    #[must_use]
    pub const fn with_max_base_candidates(mut self, max_base_candidates: usize) -> Self {
        self.max_base_candidates = max_base_candidates;
        self
    }
}

#[cfg(test)]
mod presets {
    use super::*;
    use broadcast_core::Profile;

    #[test]
    fn presets_pin_the_server_and_headend_values() {
        let server = AddressBounds::for_profile(Profile::Server);
        assert_eq!(server.max_timeline_segments, 1_000_000);
        assert_eq!(server.max_base_candidates, 64);
        let headend = AddressBounds::for_profile(Profile::Headend);
        assert_eq!(headend.max_timeline_segments, 4_000_000);
        assert_eq!(headend.max_base_candidates, 256);
    }

    #[test]
    fn caps_grow_with_the_profile() {
        let values = Profile::ALL.map(|p| {
            let l = AddressBounds::for_profile(p);
            [
                l.max_timeline_segments,
                u64::try_from(l.max_base_candidates).unwrap_or(u64::MAX),
            ]
        });
        assert!(
            values
                .windows(2)
                .all(|w| w[0][0] <= w[1][0] && w[0][1] <= w[1][1])
        );
    }
}
