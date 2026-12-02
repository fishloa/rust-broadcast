//! Subtitling-specific traits. `Parse` is provided by `broadcast_core`.

use broadcast_core::Parse;

/// The supertrait that keeps a dispatch trait closed: only this crate's own
/// types implement it, so a constant or method can be added later without
/// breaking an outside implementor.
pub(crate) mod sealed {
    pub trait Sealed {}
}

/// Implemented by every typed subtitling segment; drives
/// [`crate::any::AnySegment`] dispatch. `SEGMENT_TYPE` is the wire
/// segment_type this type parses.
///
/// Sealed: dispatch plumbing, implemented by this crate's own segments only.
pub trait SegmentDef<'a>: Parse<'a, Error = crate::error::Error> + sealed::Sealed {
    /// Wire segment_type.
    const SEGMENT_TYPE: u8;
    /// Diagnostic name. Convention: SCREAMING_SNAKE, suffix-free —
    /// `PAGE_COMPOSITION`, `REGION_COMPOSITION`, `OBJECT_DATA`.
    const NAME: &'static str;
}
