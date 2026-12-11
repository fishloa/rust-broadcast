//! PeriodStart derivation and Period kinds (ISO/IEC 23009-1 5.3.2.1).
//!
//! The five rules are a plain list in the standard, evaluated here per Period
//! in document order:
//! 1. `@start` present: PeriodStart = `@start`.
//! 2. `@start` absent, previous Period has `@duration`: previous start plus
//!    previous duration.
//! 3. `@start` absent, first Period of a static MPD: 0.
//! 4. `@start` absent, first Period or previous without `@duration`, dynamic
//!    MPD: Early Available Period (no PeriodStart yet).
//! 5. `@duration` present and (the next Period has `@start` or
//!    `MPD@minimumUpdatePeriod` exists): Early Terminated Period.

use std::time::Duration;

use broadcast_core::impl_spec_display;

use broadcast_core::units::{MICROS_PER_SEC, NANOS_PER_MICRO};
use broadcast_dash::{Mpd, PresentationType};

/// Duration to whole microseconds, as an `i128` for overflow-safe later sums.
#[must_use]
pub(crate) fn duration_micros(d: Duration) -> i128 {
    i128::from(d.as_secs()) * (MICROS_PER_SEC as i128)
        + i128::from(d.subsec_nanos() / (NANOS_PER_MICRO as u32))
}

/// 5.3.2.1 Period kind.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum PeriodKind {
    /// Ends where the next Period starts (or the presentation ends).
    Regular,
    /// Ends after its own `@duration`.
    EarlyTerminated,
    /// Announced before it has a PeriodStart; not part of the presentation.
    EarlyAvailable,
}

impl PeriodKind {
    /// Stable snake_case label.
    #[must_use]
    pub fn name(&self) -> &'static str {
        match self {
            Self::Regular => "regular",
            Self::EarlyTerminated => "early_terminated",
            Self::EarlyAvailable => "early_available",
        }
    }
}
impl_spec_display!(PeriodKind);

/// A Period's place on the presentation timeline.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct PeriodTiming {
    /// PeriodStart from the presentation start; `None` until one can be
    /// derived.
    pub start: Option<Duration>,
    /// The Period end in the same domain, when known.
    pub end: Option<Duration>,
    /// The kind.
    pub kind: PeriodKind,
}

/// Derive the timing of every Period of `mpd`, in document order.
#[must_use]
pub fn period_timings(mpd: &Mpd) -> Vec<PeriodTiming> {
    let mut out: Vec<PeriodTiming> = Vec::with_capacity(mpd.periods.len());
    let starts: Vec<Option<i128>> = {
        let mut starts: Vec<Option<i128>> = Vec::with_capacity(mpd.periods.len());
        for (i, p) in mpd.periods.iter().enumerate() {
            let start = if let Some(s) = p.start {
                Some(duration_micros(s))
            } else if i == 0 {
                // 5.3.1.4: a list presentation follows the static rules.
                matches!(mpd.kind, PresentationType::Static | PresentationType::List).then_some(0)
            } else {
                let prev = &mpd.periods[i - 1];
                match (prev.duration, starts[i - 1]) {
                    (Some(d), Some(ps)) => Some(ps.saturating_add(duration_micros(d))),
                    _ => None,
                }
            };
            starts.push(start);
        }
        starts
    };
    for (i, p) in mpd.periods.iter().enumerate() {
        let start = starts[i];
        let next_has_start = mpd.periods.get(i + 1).is_some_and(|n| n.start.is_some());
        let early_terminated =
            p.duration.is_some() && (next_has_start || mpd.minimum_update_period.is_some());
        let kind = match start {
            None if mpd.kind == PresentationType::Dynamic => PeriodKind::EarlyAvailable,
            _ if early_terminated => PeriodKind::EarlyTerminated,
            _ => PeriodKind::Regular,
        };
        let next_start = starts.get(i + 1).copied().flatten();
        let end = match (start, p.duration) {
            (Some(s), Some(d)) => Some(s.saturating_add(duration_micros(d))),
            (Some(_), None) => next_start.or_else(|| {
                (i + 1 == mpd.periods.len())
                    .then(|| mpd.media_presentation_duration.map(duration_micros))
                    .flatten()
            }),
            (None, _) => None,
        };
        out.push(PeriodTiming {
            start: start.and_then(micros_to_duration),
            end: end.and_then(micros_to_duration),
            kind,
        });
    }
    out
}

fn micros_to_duration(us: i128) -> Option<Duration> {
    let us = u64::try_from(us.max(0)).ok()?;
    Some(Duration::from_micros(us))
}
