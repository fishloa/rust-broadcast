//! Hostile-input bounds the player adds on top of the manifest reader's.
//!
//! The document and element bounds are the manifest reader's
//! ([`broadcast_dash::limits::Limits`]); this module owns the ones that limit
//! segment addressing and the BaseURL alternates a plan combines.

/// The segment-addressing bounds, all the caller's.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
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
