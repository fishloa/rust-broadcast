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
    /// Read a `SegmentTimeline` that steps back from its last step on.
    pub(crate) after_restart: bool,
    /// Media end of the last list accepted for the Representation, and the
    /// tolerance above which a list ending before it steps back.
    pub(crate) floor: Option<(u64, broadcast_core::timescale::Timescale, u64)>,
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
            after_restart: false,
            floor: None,
        }
    }

    /// Read a list ending more than `tolerance` ticks before the media end
    /// `end` of the last accepted one as stepping back.
    pub(crate) fn with_floor(
        mut self,
        end: u64,
        timescale: broadcast_core::timescale::Timescale,
        tolerance: u64,
    ) -> Self {
        self.floor = Some((end, timescale, tolerance));
        self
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

    pub(crate) fn after_restart(mut self) -> Self {
        self.after_restart = true;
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
    input.after_restart = opts.after_restart;
    input.floor = opts.floor;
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

#[cfg(test)]
mod tests {
    use super::*;
    use broadcast_core::ParseWith;

    fn bounds() -> AddressBounds {
        AddressBounds {
            max_timeline_segments: 1_000,
            max_base_candidates: 64,
        }
    }

    /// `entries` of 100 ticks in a `SegmentTemplate` or a `SegmentList`.
    fn stepped(kind: &str, listed: bool, entries: &[u64]) -> String {
        let s: String = entries
            .iter()
            .map(|t| format!(r#"<S t="{t}" d="100"/>"#))
            .collect();
        let segments = if listed {
            let urls: String = (0..entries.len())
                .map(|i| format!(r#"<SegmentURL media="{i}.m4s"/>"#))
                .collect();
            format!(
                r#"<SegmentList timescale="100" startNumber="5"><SegmentTimeline>{s}</SegmentTimeline>{urls}</SegmentList>"#
            )
        } else {
            format!(
                r#"<SegmentTemplate timescale="100" startNumber="5" media="$Number$.m4s"><SegmentTimeline>{s}</SegmentTimeline></SegmentTemplate>"#
            )
        };
        format!(
            r#"<?xml version="1.0"?><MPD xmlns="urn:mpeg:dash:schema:mpd:2011" {kind} minBufferTime="PT1S"><Period id="p" start="PT0S"><AdaptationSet mimeType="video/mp4">{segments}<Representation id="v" bandwidth="1"/></AdaptationSet></Period></MPD>"#
        )
    }

    /// Shaka Packager and nginx-rtmp go on with the list when the media time goes back.
    #[test]
    fn a_live_timeline_that_went_back_is_what_follows_the_last_step() {
        let live = r#"type="dynamic" availabilityStartTime="2026-01-01T00:00:00Z" minimumUpdatePeriod="PT2S""#;
        let planned = |entries: &[u64], listed: bool, after_restart: bool| {
            let mpd = stepped(live, listed, entries);
            let mpd =
                Mpd::parse_with(mpd.as_bytes(), &test_harness::limits::dash()).expect("an MPD");
            let options = PlanOptions {
                after_restart,
                ..PlanOptions::new(bounds())
            };
            plan_representation(&mpd, RepRef::at(0, 0, 0), &options).map(|p| {
                p.plan
                    .iter()
                    .map(|s| (s.time_ticks, s.number, s.reference))
                    .collect::<Vec<_>>()
            })
        };
        let cases: [(&[u64], &[usize]); 4] = [
            (&[900, 1_000, 0, 100], &[2, 3]),
            (&[900, 1_000, 50, 150, 20], &[4]),
            (&[900, 1_000, 1_000, 1_100], &[2, 3]),
            (&[900, 1_000, 1_100], &[0, 1, 2]),
        ];
        for (entries, kept) in cases {
            for listed in [false, true] {
                let expected: Vec<_> = kept
                    .iter()
                    .map(|&i| {
                        let number = i as u64 + 5;
                        let name = if listed { i as u64 } else { number };
                        (entries[i], number, format!("{name}.m4s"))
                    })
                    .collect();
                let found = planned(entries, listed, true).expect("a plan");
                assert_eq!(found, expected, "{entries:?} listed {listed}");
                let refused = planned(entries, listed, false).is_err();
                assert_eq!(refused, kept.len() < entries.len(), "{entries:?}");
            }
        }
        assert!(planned(&[900, 1_000, 1_050], false, true).is_err());
    }
}
