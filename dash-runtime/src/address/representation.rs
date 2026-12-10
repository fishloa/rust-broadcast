//! One call from an MPD position to a ready [`SegmentPlan`]: resolve the
//! inherited Segment information, derive the Period's place on the timeline,
//! gather the BaseURL candidates and build the plan.

use isobmff::timing::SegmentIndexBox;
use thiserror::Error;

use super::AddressError;
use super::plan::{DynamicContext, PlanInput, SegmentPlan};
use crate::limits::AddressBounds;
use crate::mpd::urls::{BaseCandidate, representation_candidates};
use crate::selection::RepRef;
use crate::timing::availability::ato_seconds;
use crate::timing::period::{PeriodTiming, period_timings};
use broadcast_dash::inherit::{InheritError, SegmentInfo, resolve_segment_info};
use broadcast_dash::{Mpd, PresentationType};

/// Why a Representation could not be planned.
#[derive(Debug, Clone, PartialEq, Error)]
#[non_exhaustive]
pub enum PlanError {
    /// `RepRef` names nothing in this MPD.
    #[error("no such Representation")]
    NoSuchRepresentation,
    /// Segment information inheritance failed.
    #[error(transparent)]
    Inherit(#[from] InheritError),
    /// Addressing failed.
    #[error(transparent)]
    Address(#[from] AddressError),
    /// The Period has no PeriodStart yet (Early Available Period).
    #[error("the Period has no PeriodStart")]
    PeriodUnresolved,
    /// A dynamic MPD without `@availabilityStartTime`.
    #[error("dynamic MPD without availabilityStartTime")]
    MissingAvailabilityStartTime,
}

/// Knobs of [`plan_representation`].
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct PlanOptions<'a> {
    /// The caller's addressing bounds.
    pub bounds: AddressBounds,
    /// Apply `@availabilityTimeOffset` (early requests; LL-DASH).
    pub use_availability_time_offset: bool,
    /// `FetchTime + minimumUpdatePeriod`, for a trailing negative `@r` of a
    /// Period with no known end.
    pub horizon_utc: Option<jiff::Timestamp>,
    /// The parsed `sidx` and its anchor, for a SegmentBase Representation.
    pub index: Option<(&'a SegmentIndexBox, u64)>,
    /// Number to use for index 0 of a duration template; needed when a live
    /// origin numbers segments from its wall clock rather than from
    /// `startNumber` (the caller knows the origin's numbering).
    pub number_base: Option<u64>,
}

impl<'a> PlanOptions<'a> {
    /// Options under the caller's `bounds`: no availability time offset, no
    /// horizon, no `sidx`.
    #[must_use]
    pub fn new(bounds: AddressBounds) -> Self {
        Self {
            bounds,
            use_availability_time_offset: false,
            horizon_utc: None,
            index: None,
            number_base: None,
        }
    }

    /// Supply the parsed `sidx` and its anchor offset.
    #[must_use]
    pub fn with_index(mut self, sidx: &'a SegmentIndexBox, anchor: u64) -> Self {
        self.index = Some((sidx, anchor));
        self
    }

    /// Set the horizon of a trailing negative `@r`.
    #[must_use]
    pub fn with_horizon(mut self, horizon_utc: jiff::Timestamp) -> Self {
        self.horizon_utc = Some(horizon_utc);
        self
    }

    /// Supply the first `$Number$` of an open-ended duration template.
    #[must_use]
    pub const fn with_number_base(mut self, number_base: u64) -> Self {
        self.number_base = Some(number_base);
        self
    }

    /// Opt into applying `@availabilityTimeOffset`.
    #[must_use]
    pub fn with_availability_time_offset(mut self, apply: bool) -> Self {
        self.use_availability_time_offset = apply;
        self
    }
}

/// A planned Representation.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct PlannedRepresentation {
    /// The segments.
    pub plan: SegmentPlan,
    /// The resolved Segment information.
    pub info: SegmentInfo,
    /// BaseURL candidates, best first.
    pub candidates: Vec<BaseCandidate>,
    /// The Period's timing.
    pub period: PeriodTiming,
}

fn info_tsb(info: &SegmentInfo) -> Option<std::time::Duration> {
    match info {
        SegmentInfo::Template(t) => t.multi.base.time_shift_buffer_depth,
        SegmentInfo::List(l) => l.multi.base.time_shift_buffer_depth,
        SegmentInfo::Base(b) => b.time_shift_buffer_depth,
        _ => None,
    }
}

fn info_ato(info: &SegmentInfo) -> Option<f64> {
    match info {
        SegmentInfo::Template(t) => t.multi.base.availability_time_offset,
        SegmentInfo::List(l) => l.multi.base.availability_time_offset,
        SegmentInfo::Base(b) => b.availability_time_offset,
        _ => None,
    }
}

/// Plan the Representation at `at`.
///
/// # Errors
/// [`PlanError`]; the caller drops the Representation (or, for
/// `AddressError::IndexRequired`, calls again with `opts.index`).
pub fn plan_representation(
    mpd: &Mpd,
    at: RepRef,
    opts: &PlanOptions<'_>,
) -> Result<PlannedRepresentation, PlanError> {
    let (period, set, rep) = at.resolve(mpd).ok_or(PlanError::NoSuchRepresentation)?;
    let info = resolve_segment_info(period, set, rep)?;
    let timing = *period_timings(mpd)
        .get(at.period)
        .ok_or(PlanError::NoSuchRepresentation)?;
    let start = timing.start.ok_or(PlanError::PeriodUnresolved)?;
    let candidates =
        representation_candidates(mpd, period, set, rep, opts.bounds.max_base_candidates);
    let mut input = PlanInput::new(
        &rep.id,
        rep.bandwidth,
        &info,
        opts.bounds.max_timeline_segments,
    );
    input.period_start = start;
    input.period_end = timing.end;
    input.index = opts.index;
    input.number_base = opts.number_base;
    if mpd.kind == PresentationType::Dynamic {
        let ast = mpd
            .availability_start_time
            .ok_or(PlanError::MissingAvailabilityStartTime)?;
        let tsb = info_tsb(&info)
            .or_else(|| rep.base_urls.iter().find_map(|b| b.time_shift_buffer_depth))
            .or(mpd.time_shift_buffer_depth);
        let mut ctx = DynamicContext::new(ast, tsb);
        if opts.use_availability_time_offset {
            let base_ato = candidates
                .first()
                .map_or(0.0, |c| c.availability_time_offset_s);
            ctx.availability_time_offset = ato_seconds(base_ato + info_ato(&info).unwrap_or(0.0));
        }
        ctx.horizon_utc = opts.horizon_utc;
        input.dynamic = Some(ctx);
    }
    let plan = SegmentPlan::build(&input)?;
    Ok(PlannedRepresentation {
        plan,
        info,
        candidates,
        period: timing,
    })
}
