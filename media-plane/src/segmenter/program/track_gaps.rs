//! Brings a track that lost media back in step with the others.
//!
//! A segmenter places a sample where the last one of its track ended. When one track lost media,
//! that puts everything after the gap too early against the other tracks, for good. [`TrackGaps`]
//! reads the source's own decode times and says when a track must leave time out.
//!
//! One time stamp proves nothing: it may be wrong, and a step may be the whole source's, which takes
//! no time. So a step forward counts only once the track has gone on from it for [`SURE_US`] beside
//! another track that did not step meanwhile. By then a step of the whole source has left the two
//! together, and what is between them is what one lost and the other did not. A track whose times are
//! wrong from one sample on also comes ahead of the other by as much, and is left alone. Until a gap
//! is certain, and whenever it never is, the media stays where the segmenter puts it.

use std::collections::BTreeMap;

use broadcast_core::ids::TrackId;
use broadcast_core::timescale::{Rounding, Timescale, rescale, rescale_i64};
use transmux::pipeline::{Sample, TrackSpec};

/// A larger distance between where a sample ends and the next one starts is a step; a smaller one is
/// jitter or the rounding of a container's times.
const STEP_US: i128 = 100_000;
/// Tracks closer than this are left as they are: time stamps that jitter reach as far.
const APART_US: i128 = 400_000;
/// How long a track goes on after a gap, and another one beyond it, before it is taken for one.
const SURE_US: i128 = 2_000_000;

/// Time that a track leaves out before its next sample.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Gap {
    pub(super) ticks: i64,
    /// How far the track is then served behind the source.
    pub(super) level: i64,
}

struct Track {
    timescale: Timescale,
    is_video: bool,
    /// Where the last sample ends on the source's timeline; `None` before the first.
    end: Option<i64>,
    /// Whether the last sample states a duration.
    measured: bool,
    /// Where the media since the last step starts.
    since: i64,
    /// How far the track is served behind the source (below zero: ahead of it).
    level: i64,
    /// The furthest that its media came ahead of another track's while they were in step.
    ahead_us: i128,
    /// Whether the last step was forward and is still to be judged.
    unsure: bool,
    /// Ticks to leave out before the next sample that can follow a gap.
    owes: i64,
}

impl Track {
    fn new(spec: &TrackSpec) -> Self {
        Self {
            timescale: spec.timescale,
            is_video: spec.config.is_video(),
            end: None,
            measured: false,
            since: 0,
            level: 0,
            ahead_us: i128::MIN,
            unsure: false,
            owes: 0,
        }
    }

    fn us(&self, ticks: i64) -> i128 {
        rescale(
            i128::from(ticks),
            self.timescale,
            Timescale::MICROS,
            Rounding::Nearest,
        )
    }

    fn ticks(&self, us: i128) -> i64 {
        let us = i64::try_from(us).unwrap_or(0);
        rescale_i64(us, Timescale::MICROS, self.timescale, Rounding::Nearest)
    }

    fn end_us(&self) -> i128 {
        self.us(self.end.unwrap_or(0))
    }

    /// Where the track is served, its debt paid.
    fn level_us(&self) -> i128 {
        self.us(self.level.saturating_add(self.owes))
    }

    /// Whether the track has media without a step from `at_us` for [`SURE_US`].
    fn goes_on(&self, at_us: i128) -> bool {
        self.end.is_some() && self.us(self.since) <= at_us && self.end_us() >= at_us + SURE_US
    }
}

#[derive(Default)]
pub(super) struct TrackGaps {
    tracks: BTreeMap<TrackId, Track>,
}

impl TrackGaps {
    /// Learn the audio and video tracks; one that stays as it was keeps its place.
    pub(super) fn on_tracks(&mut self, specs: &[TrackSpec]) {
        let mut known = std::mem::take(&mut self.tracks);
        for spec in specs {
            if !spec.config.is_video() && spec.config.audio_sample_rate().is_none() {
                continue;
            }
            let track = known
                .remove(&spec.track_id)
                .filter(|t| t.timescale == spec.timescale)
                .unwrap_or_else(|| Track::new(spec));
            self.tracks.insert(spec.track_id, track);
        }
    }

    /// Every track starts anew with its next sample, in a segmenter that has none yet.
    pub(super) fn restart(&mut self) {
        for track in self.tracks.values_mut() {
            track.end = None;
            track.level = 0;
            track.unsure = false;
            track.ahead_us = i128::MIN;
            track.owes = 0;
        }
    }

    /// The time that `id` has to leave out before `sample`.
    pub(super) fn before(&mut self, id: TrackId, sample: &Sample) -> Option<Gap> {
        let beside = self.beside(id).map(|t| (t.level_us(), t.end_us()));
        let track = self.tracks.get_mut(&id)?;
        let at = sample.timing.and_then(|t| t.dts())?;
        let lasts = sample.timing.and_then(|t| t.duration()).unwrap_or(0);
        let measured = lasts > 0;
        match track.end {
            None => {
                track.level = beside.map_or(0, |(level, _)| track.ticks(level));
                track.since = at;
            }
            Some(end) if track.measured && measured => {
                let step = at.saturating_sub(end);
                track.level = track.level.saturating_sub(step);
                if track.us(step).abs() > STEP_US {
                    track.unsure = step > 0;
                    track.since = at;
                    if step < 0 {
                        track.owes = 0;
                    }
                }
            }
            Some(_) => {}
        }
        track.measured = measured;
        track.end = Some(at.saturating_add(i64::from(lasts)));
        if let Some((level_us, end_us)) = beside
            && (track.level_us() - level_us).abs() <= STEP_US
        {
            track.ahead_us = track.ahead_us.max(track.end_us() - end_us);
        }
        let mut gap = None;
        if track.owes > 0 && (!track.is_video || sample.flags.is_sync) {
            let ticks = std::mem::take(&mut track.owes);
            track.level = track.level.saturating_add(ticks);
            gap = Some(Gap {
                ticks,
                level: track.level,
            });
        }
        self.settle();
        gap
    }

    /// The track to compare `id` with: the video, or without one the first that has media.
    fn beside(&self, id: TrackId) -> Option<&Track> {
        self.tracks
            .iter()
            .filter(|(other, t)| **other != id && t.end.is_some())
            .map(|(_, t)| t)
            .min_by_key(|t| !t.is_video)
    }

    fn settle(&mut self) {
        let unsure = |(id, t): (&TrackId, &Track)| t.unsure.then_some(*id);
        let ids: Vec<TrackId> = self.tracks.iter().filter_map(unsure).collect();
        for id in ids {
            let Some(track) = self.tracks.get(&id) else {
                continue;
            };
            let at_us = track.us(track.since);
            let over = self
                .tracks
                .iter()
                .filter(|(other, t)| **other != id && t.goes_on(at_us))
                .map(|(_, t)| t)
                .min_by_key(|t| !t.is_video);
            let Some(over) = over.filter(|_| track.goes_on(at_us)) else {
                continue;
            };
            let apart_us = over.level_us() - track.level_us();
            let ahead_us = track.end_us() - over.end_us();
            if ahead_us > track.ahead_us.saturating_add(apart_us / 2) {
                continue;
            }
            let owes = track.ticks(apart_us);
            if let Some(track) = self.tracks.get_mut(&id) {
                track.unsure = false;
                if apart_us > APART_US {
                    track.owes = track.owes.saturating_add(owes);
                }
            }
        }
    }
}
