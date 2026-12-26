//! Where the tracks of a rebuilt fMP4 segmenter start.
//!
//! A segmenter that takes over at a track change goes on with the timeline of the one before it. Its
//! tracks do not all start with the same sample time: the video waits for a random-access point
//! while the audio plays on. [`TrackStarts`] gives each track the place that the source gives it
//! beside the others.

use std::collections::BTreeMap;
use std::time::Duration;

use broadcast_core::ids::TrackId;
use broadcast_core::timescale::{Rounding, Timescale, rescale_i64};
use transmux::pipeline::Sample;
use transmux::segmenter::MediaClock;

/// The timeline the source is on: from where the programme has played it to where it has come.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Played {
    since_ns: i64,
    end_ns: i64,
}

impl Played {
    /// Take note of media from `at` to `end`, which `leads` when it decides for the programme what
    /// its timeline is. Media further than `apart` from what was played is on another timeline.
    pub(super) fn extend(played: &mut Option<Self>, at: i64, end: i64, leads: bool, apart: i64) {
        match played {
            Some(known) if known.has(at, apart) => known.end_ns = known.end_ns.max(end),
            _ if leads => {
                *played = Some(Self {
                    since_ns: at,
                    end_ns: end,
                });
            }
            _ => {}
        }
    }

    fn has(&self, at: i64, apart: i64) -> bool {
        (self.since_ns.saturating_sub(apart)..=self.end_ns.saturating_add(apart)).contains(&at)
    }
}

struct Started {
    timescale: Timescale,
    clock: MediaClock,
    /// Where the last sample ends, on the source's timeline and on the segmenter's.
    source_end_ns: Option<i64>,
    end_ns: i64,
}

/// The places of the tracks that have started, until the last one has.
pub(super) struct TrackStarts {
    from_ns: i64,
    /// Media further than this from what a timeline has played is not on it.
    beside_ns: i64,
    waiting: Vec<TrackId>,
    started: BTreeMap<TrackId, Started>,
}

fn saturating_ns(span: Duration) -> i64 {
    i64::try_from(span.as_nanos()).unwrap_or(i64::MAX)
}

impl TrackStarts {
    pub(super) fn new(from: Duration, beside: Duration, tracks: Vec<TrackId>) -> Self {
        Self {
            from_ns: saturating_ns(from),
            beside_ns: saturating_ns(beside),
            waiting: tracks,
            started: BTreeMap::new(),
        }
    }

    pub(super) fn is_done(&self) -> bool {
        self.waiting.is_empty()
    }

    /// Whether the track has yet to start: a break in front of its first sample
    /// is the mark that the rebuilt segmenter starts with.
    pub(super) fn awaits(&self, track: TrackId) -> bool {
        self.waiting.contains(&track)
    }

    /// Take note of `sample`; the start of its track when it is the first one.
    pub(super) fn place(
        &mut self,
        track: TrackId,
        timescale: Timescale,
        sample: &Sample,
        played: Option<Played>,
    ) -> Option<Duration> {
        let to_ns = |ticks| rescale_i64(ticks, timescale, Timescale::NANOS, Rounding::Nearest);
        let dts = sample.timing.and_then(|t| t.dts());
        let lasts = sample.timing.and_then(|t| t.duration()).unwrap_or(0);
        let mut start = None;
        if let Some(index) = self.waiting.iter().position(|t| *t == track) {
            self.waiting.swap_remove(index);
            let at = self.beside(dts.map(to_ns), played);
            let at = at.unwrap_or(self.from_ns).max(0);
            start = u64::try_from(at).ok().map(Duration::from_nanos);
            self.started.insert(
                track,
                Started {
                    timescale,
                    clock: MediaClock::new(),
                    source_end_ns: None,
                    end_ns: at,
                },
            );
        }
        if let Some(started) = self.started.get_mut(&track) {
            let ticks = i64::try_from(started.clock.tick(sample)).unwrap_or(i64::MAX);
            let ns = rescale_i64(
                ticks,
                started.timescale,
                Timescale::NANOS,
                Rounding::Nearest,
            );
            started.end_ns = started.end_ns.saturating_add(ns);
            started.source_end_ns = dts.map(|d| to_ns(d.saturating_add(i64::from(lasts))));
        }
        start
    }

    /// Beside the track whose end is nearest in the source, however late the new one comes, when both
    /// are on the timeline that the programme has `played`. Else where that track has come.
    fn beside(&self, at_ns: Option<i64>, played: Option<Played>) -> Option<i64> {
        let at_ns = at_ns?;
        let on_it = |ns| played.is_some_and(|p| p.has(ns, self.beside_ns));
        let ends = self.started.values();
        let ends = ends.filter_map(|t| Some((t.end_ns, t.source_end_ns?)));
        let (strays, end, apart) = ends
            .map(|(end, source)| (!on_it(source), end, at_ns.saturating_sub(source)))
            .min_by_key(|(strays, _, apart)| (*strays, apart.saturating_abs()))?;
        Some(if on_it(at_ns) && !strays {
            end.saturating_add(apart)
        } else {
            end
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MS: Timescale = match Timescale::new(1000) {
        Some(timescale) => timescale,
        None => unreachable!(),
    };

    fn sample(at_ms: i64, lasts_ms: u32) -> Sample {
        Sample::new(vec![0], Some(at_ms), Some(at_ms), Some(lasts_ms), true).expect("timing")
    }

    fn starts() -> TrackStarts {
        TrackStarts::new(
            Duration::from_secs(60),
            Duration::from_secs(1),
            vec![TrackId::new(1), TrackId::new(2)],
        )
    }

    fn place(starts: &mut TrackStarts, track: u32, at_ms: i64, lasts_ms: u32) -> Option<u128> {
        place_on(starts, track, at_ms, lasts_ms, (0, 100_000))
    }

    /// [`place`] when the programme has played from the first to the second of `played_ms`.
    fn place_on(
        starts: &mut TrackStarts,
        track: u32,
        at_ms: i64,
        lasts_ms: u32,
        played_ms: (i64, i64),
    ) -> Option<u128> {
        let ns = |ms: i64| ms * 1_000_000;
        let played = Played {
            since_ns: ns(played_ms.0),
            end_ns: ns(played_ms.1),
        };
        let sample = sample(at_ms, lasts_ms);
        starts
            .place(TrackId::new(track), MS, &sample, Some(played))
            .map(|d| d.as_millis())
    }

    #[test]
    fn a_track_that_starts_later_keeps_its_distance() {
        let mut starts = starts();
        assert_eq!(place(&mut starts, 2, 5_000, 1_000), Some(60_000));
        assert_eq!(place(&mut starts, 2, 6_000, 1_000), None);
        assert!(!starts.is_done());
        assert_eq!(place(&mut starts, 1, 7_400, 40), Some(62_400));
        assert!(starts.is_done());
    }

    /// However late: it is on the timeline that has been played.
    #[test]
    fn a_track_that_lags_starts_before_the_first_one() {
        for late in [800, 5_000] {
            let mut starts = starts();
            assert_eq!(place(&mut starts, 1, 50_000, 40), Some(60_000));
            let expected = u128::try_from(60_000 - late).expect("positive");
            assert_eq!(place(&mut starts, 2, 50_000 - late, 20), Some(expected));
        }
    }

    #[test]
    fn a_track_on_another_timeline_starts_where_the_other_has_come() {
        let mut starts = starts();
        assert_eq!(place(&mut starts, 2, 5_000, 1_000), Some(60_000));
        assert_eq!(place(&mut starts, 1, 900_000, 40), Some(61_000));
    }

    /// The tail of the old timeline came first: the video that opens the new
    /// one is not measured from it.
    #[test]
    fn a_track_is_not_placed_by_one_that_is_still_on_the_old_timeline() {
        let mut starts = starts();
        assert_eq!(place(&mut starts, 2, 50_000, 1_000), Some(60_000));
        let new = (42_000, 42_040);
        assert_eq!(place_on(&mut starts, 1, 42_000, 40, new), Some(61_000));
    }

    #[test]
    fn what_is_played_is_one_timeline_until_the_leading_track_leaves_it() {
        let mut played = None;
        let mut extend = |at, end, leads| {
            Played::extend(&mut played, at, end, leads, 10);
            played.map(|p| (p.since_ns, p.end_ns))
        };
        assert_eq!(extend(100, 140, false), None);
        assert_eq!(extend(100, 140, true), Some((100, 140)));
        assert_eq!(extend(95, 160, false), Some((100, 160)));
        assert_eq!(extend(900, 940, false), Some((100, 160)));
        assert_eq!(extend(900, 940, true), Some((900, 940)));
    }
}
