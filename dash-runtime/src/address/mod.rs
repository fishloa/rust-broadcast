//! Representation to Segment plan (ISO/IEC 23009-1 5.3.9.2-5.3.9.6).
//!
//! [`plan::SegmentPlan`] is a lazy, ordered view of a Representation's Media
//! Segments: number, media time, duration, URL reference, byte range and, for
//! dynamic MPDs, availability window. Nothing is materialised per segment
//! except where the MPD itself lists them (`SegmentList`, `sidx`).

use thiserror::Error;

use broadcast_dash::error::Unsupported;

pub mod base_index;
pub mod list;
pub mod plan;
pub mod representation;
pub mod timeline;

pub use plan::{DynamicContext, PlanInput, ResourceRef, SegmentPlan, SegmentRef};
pub use representation::{PlanError, PlanOptions, PlannedRepresentation, plan_representation};

/// Why a Representation's segments cannot be addressed.
#[derive(Debug, Clone, PartialEq, Error)]
#[non_exhaustive]
pub enum AddressError {
    /// A template string is invalid (5.3.9.4.4); the Representation is
    /// dropped.
    #[error("invalid template `{template}`: {fault}")]
    #[non_exhaustive]
    InvalidTemplate {
        /// The template text.
        template: String,
        /// What is wrong with it.
        fault: broadcast_dash::template::TemplateFault,
    },
    /// A template names a `$Number$` or `$Time$` the Representation has no
    /// value for; rendering it would address the wrong segment.
    #[error("template `{template}` names {which} but there is no value for it")]
    #[non_exhaustive]
    MissingTemplateValue {
        /// The template text.
        template: String,
        /// Which identifier (`number`, `time`).
        which: &'static str,
    },
    /// A feature outside the 0.1 scope.
    #[error("unsupported: {0}")]
    Unsupported(Unsupported),
    /// `S@p` names a `Pattern@id` the `SegmentTimeline` does not carry.
    #[error("S@p {id} names no Pattern of the SegmentTimeline")]
    #[non_exhaustive]
    UnknownPattern {
        /// The `@p` value.
        id: u64,
    },
    /// A `Pattern` references itself or another Pattern from a referenced
    /// Pattern (Table 25: `P@ssp` shall not appear in a referenced Pattern).
    #[error("Pattern reference cycle or nested reference at id {id}")]
    #[non_exhaustive]
    PatternCycle {
        /// The offending `Pattern@id`.
        id: u64,
    },
    /// `S@pE` is not an index into its pattern.
    #[error("S@pE {entry} is outside a pattern of {len} segments")]
    #[non_exhaustive]
    PatternEntryOutOfRange {
        /// The `@pE` value.
        entry: u64,
        /// The pattern's segment count.
        len: u64,
    },
    /// A template Representation with no `@media`.
    #[error("SegmentTemplate has no @media")]
    MissingMediaTemplate,
    /// A multi-segment list with neither `@duration` nor a timeline.
    #[error("no @duration or SegmentTimeline to time the segments")]
    MissingDuration,
    /// `S@t` smaller than the end of the previous run.
    #[error("S@t {t} is before the end of the previous run ({floor})")]
    #[non_exhaustive]
    TimelineNotIncreasing {
        /// The offending `@t`.
        t: u64,
        /// The previous end.
        floor: u64,
    },
    /// `S@n` smaller than the next expected number.
    #[error("S@n {n} is below the expected next number {expected}")]
    #[non_exhaustive]
    NumberNotIncreasing {
        /// The offending `@n`.
        n: u64,
        /// The expected number.
        expected: u64,
    },
    /// An `S` with `@d` of zero cannot time a segment (5.3.9.6.1).
    #[error("S@d is zero")]
    ZeroSegmentDuration,
    /// The timeline describes more segments than the bound allows.
    #[error("timeline describes at least {count_hint} segments")]
    #[non_exhaustive]
    TimelineTooLong {
        /// Count reached.
        count_hint: u64,
    },
    /// A `SegmentList` whose URL count and timeline disagree.
    #[error("SegmentList has {urls} SegmentURL entries but its timeline describes {segments}")]
    #[non_exhaustive]
    ListTimelineMismatch {
        /// `SegmentURL` entries.
        urls: usize,
        /// Timeline segments.
        segments: u64,
    },
    /// The index bytes are not a usable `sidx`.
    #[error("sidx: {0}")]
    Sidx(#[from] transmux::Error),
    /// The `sidx` states a `timescale` of 0, which no time can be read in.
    #[error("sidx timescale is 0")]
    SidxZeroTimescale,
    /// Arithmetic overflow on hostile values.
    #[error("segment arithmetic overflow")]
    Overflow,
    /// A SegmentBase Representation whose `sidx` has not been supplied yet.
    #[error("the Representation index (sidx) is required before its segments can be addressed")]
    IndexRequired,
    /// A `SegmentList` entry with no `@media` and no `@mediaRange`.
    #[error("SegmentURL has neither @media nor @mediaRange")]
    EmptySegmentUrl,
    /// A Segment addressing kind this core does not plan (a future
    /// `broadcast-dash` variant), or a template fault it does not classify.
    #[error("unsupported segment addressing")]
    UnsupportedFeature,
}

impl AddressError {
    /// Builds [`Self::ListTimelineMismatch`].
    #[must_use]
    pub fn list_timeline_mismatch(urls: usize, segments: u64) -> Self {
        Self::ListTimelineMismatch { urls, segments }
    }
}
