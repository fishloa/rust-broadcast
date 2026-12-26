//! Planning a catch-up playlist over an archive from the period index, so a
//! request holds no more than one period's segments whatever its window is.

use std::sync::Arc;
use std::time::Duration;

use media_plane::ids::SegmentSeq;

use super::FsArchive;
use super::index::Demand;
use crate::PeriodNum;
use crate::read::{
    CatchupFold, CatchupSummary, CatchupUris, LiveSegment, PeriodSummary, PlaylistError, ReadError,
    SeqConflict,
};

/// The periods a catch-up request covers, being gathered: see
/// [`FsArchive::survey`].
#[derive(Debug)]
pub struct CatchupSurvey {
    listed: Arc<[PeriodNum]>,
    pending: usize,
    window: Option<Duration>,
    covered: Duration,
    found: Vec<PeriodSummary>,
    unreadable: Vec<(PeriodNum, PlaylistError)>,
    oldest: Option<(PeriodNum, Option<u64>)>,
}

/// What a catch-up playlist lists of an archive: see
/// [`FsArchive::plan_catchup`].
#[derive(Debug)]
#[non_exhaustive]
pub struct CatchupPlan {
    /// The periods with a listed segment, in sequence order.
    pub periods: Vec<PeriodNum>,
    /// The fold to pass each of those periods' segments and then the live
    /// tail through, which leaves out what the window cuts off.
    pub fold: CatchupFold,
    /// What the playlist's header states.
    pub summary: CatchupSummary,
    /// The Discontinuity Sequence Number of the first listed segment.
    pub discontinuity_sequence: u64,
    /// The highest archived sequence number, `None` when no readable period
    /// holds a segment.
    pub archive_max: Option<SegmentSeq>,
    /// For each period that claims numbers an earlier one holds, the first of
    /// them.
    pub conflicts: Vec<SeqConflict>,
    /// The periods that could not be read.
    pub unreadable: Vec<(PeriodNum, PlaylistError)>,
}

struct WindowWalk {
    window: Duration,
    distance: Duration,
    start: Option<SegmentSeq>,
}

impl WindowWalk {
    fn takes(&mut self, first: SegmentSeq, duration: Duration, last_duration: Duration) -> bool {
        let before_edge = match self.start {
            Some(_) => duration,
            None => duration.saturating_sub(last_duration),
        };
        let distance = self.distance.saturating_add(before_edge);
        if distance > self.window {
            return false;
        }
        self.distance = distance;
        self.start = Some(first);
        true
    }
}

impl FsArchive {
    /// Start gathering the periods that cover the trailing `window` of the
    /// archive, the whole archive for `None` or a zero window. Drive it with
    /// [`Self::advance`] until that returns `false`, then pass it to
    /// [`Self::plan_catchup`].
    ///
    /// # Errors
    ///
    /// As [`Self::scan`].
    pub fn survey(&self, window: Option<Duration>) -> Result<CatchupSurvey, ReadError> {
        let listed = self.listing()?;
        Ok(CatchupSurvey {
            pending: listed.len(),
            listed,
            window: window.filter(|w| !w.is_zero()),
            covered: Duration::ZERO,
            found: Vec::new(),
            unreadable: Vec::new(),
            oldest: None,
        })
    }

    /// Gather more periods, newest first, reading at most one whole playlist:
    /// a period already in the index costs one file status. Returns whether
    /// there is more to gather, so a caller can let other requests run
    /// between two playlists.
    pub fn advance(&self, survey: &mut CatchupSurvey) -> bool {
        while let Some((newest, _)) = survey
            .listed
            .get(..survey.pending)
            .and_then(<[PeriodNum]>::split_last)
        {
            let period = *newest;
            survey.pending = survey.pending.saturating_sub(1);
            let indexed = self.known_contents(period);
            let contents = match indexed {
                Some(contents) => Ok(contents),
                None => self.contents(period),
            };
            match contents {
                Ok(contents) => {
                    survey.oldest = Some((period, contents.discontinuities_before));
                    if let Some(summary) = contents.summary {
                        let edge = if survey.found.is_empty() {
                            summary.last_duration
                        } else {
                            Duration::ZERO
                        };
                        survey.covered = survey
                            .covered
                            .saturating_add(summary.duration.saturating_sub(edge));
                        survey.found.push(summary);
                        if survey.window.is_some_and(|window| survey.covered > window) {
                            survey.pending = 0;
                        }
                    }
                }
                Err(error) => survey.unreadable.push((period, error)),
            }
            if indexed.is_none() {
                break;
            }
        }
        survey.pending > 0
    }

    /// Plan the playlist of a finished `survey` followed by the `live` tail:
    /// the segments, marks and header [`crate::read::merge`],
    /// [`crate::read::window`] and [`crate::read::render_catchup`] give over
    /// the same periods, without holding them. Only the period the window
    /// starts in, and one that claims an earlier period's numbers, is read.
    ///
    /// # Errors
    ///
    /// [`ReadError::Playlist`] for a URI that cannot be an attribute value.
    pub fn plan_catchup<G: Copy>(
        &self,
        survey: CatchupSurvey,
        live: &[LiveSegment<G>],
        uris: &impl CatchupUris<G>,
    ) -> Result<CatchupPlan, ReadError> {
        let (periods, conflicts) = self.without_overlap(survey.found);
        let archive_max = periods.last().map(|period| period.last);
        let from = survey
            .window
            .and_then(|window| self.window_start(window, &periods, live, archive_max));

        let mut summary = CatchupSummary::new();
        let mut whole = CatchupFold::new();
        let mut fold = CatchupFold::bounded_to(archive_max).starting_at(from);
        let mut listed = Vec::new();
        let mut dropped = 0u64;
        for period in &periods {
            whole.skip(period);
            let shown = match from {
                Some(from) if from > period.last => None,
                Some(from) if from > period.first => self.summary_above(period.period, from),
                _ => Some(*period),
            };
            let Some(shown) = shown else {
                fold.skip(period);
                dropped = dropped.saturating_add(period.discontinuities);
                continue;
            };
            dropped = dropped
                .saturating_add(period.discontinuities.saturating_sub(shown.discontinuities));
            summary
                .observe_period(&shown, uris)
                .map_err(PlaylistError::from)?;
            listed.push(period.period);
        }
        let mut tail = whole.live(live);
        let cut = tail.partition_point(|s| from.is_some_and(|from| s.seq < from));
        let cut_off = tail.drain(..cut).filter(|s| s.discontinuous).count();
        dropped = dropped.saturating_add(u64::try_from(cut_off).unwrap_or(u64::MAX));
        summary.observe(&tail, uris).map_err(PlaylistError::from)?;

        let base = survey.oldest.map_or(0, |(period, stated)| {
            self.discontinuity_base(period, stated).0
        });
        Ok(CatchupPlan {
            periods: listed,
            fold,
            summary,
            discontinuity_sequence: base.saturating_add(dropped),
            archive_max,
            conflicts,
            unreadable: survey.unreadable,
        })
    }

    /// `found` in sequence order, each number left to the first that has it.
    fn without_overlap(
        &self,
        mut found: Vec<PeriodSummary>,
    ) -> (Vec<PeriodSummary>, Vec<SeqConflict>) {
        found.sort_unstable_by_key(|period| (period.first, period.period));
        let mut periods: Vec<PeriodSummary> = Vec::with_capacity(found.len());
        let mut conflicts = Vec::new();
        for period in found {
            let Some(earlier) = periods.last().filter(|e| period.first <= e.last) else {
                periods.push(period);
                continue;
            };
            conflicts.push(SeqConflict::new(
                period.first,
                earlier.period,
                period.period,
            ));
            if period.last > earlier.last {
                let next = earlier.last.saturating_next();
                periods.extend(self.summary_above(period.period, next));
            }
        }
        (periods, conflicts)
    }

    fn summary_above(&self, period: PeriodNum, from: SegmentSeq) -> Option<PeriodSummary> {
        self.load(period, Demand::Walk).ok()?.summary_from(from)
    }

    fn window_start<G>(
        &self,
        window: Duration,
        periods: &[PeriodSummary],
        live: &[LiveSegment<G>],
        archive_max: Option<SegmentSeq>,
    ) -> Option<SegmentSeq> {
        let mut walk = WindowWalk {
            window,
            distance: Duration::ZERO,
            start: None,
        };
        for segment in live
            .iter()
            .rev()
            .filter(|s| archive_max.is_none_or(|max| s.seq > max))
        {
            if !walk.takes(segment.seq, segment.duration, segment.duration) {
                return walk.start;
            }
        }
        for period in periods.iter().rev() {
            if walk.takes(period.first, period.duration, period.last_duration) {
                continue;
            }
            if let Ok(playlist) = self.load(period.period, Demand::Walk) {
                for segment in playlist
                    .segments
                    .iter()
                    .rev()
                    .filter(|s| period.contains(s.seq))
                {
                    if !walk.takes(segment.seq, segment.duration, segment.duration) {
                        break;
                    }
                }
            }
            break;
        }
        walk.start
    }

    /// `period`'s playlist for a playlist that lists the whole archive or a
    /// window of it: as [`Self::period`], but kept in the cache only where
    /// there is room, so such a request displaces nothing.
    ///
    /// # Errors
    ///
    /// As [`Self::period`].
    pub fn period_in_passing(
        &self,
        period: PeriodNum,
    ) -> Result<Arc<crate::read::PeriodPlaylist>, PlaylistError> {
        self.load(period, Demand::Walk)
    }
}
