//! Tells a gap in one track of a programme from a jump of the whole programme.
//!
//! A segmenter places a sample where the last one of its track ended. When a track lost media, that
//! puts everything after the gap too early against the other tracks, for good. [`TrackGaps`] reads
//! the source's own decode times and says how much time a track must leave out
//! ([`Step::Gap`]) so that audio and video stay where the source has them.
//!
//! When the timeline of the whole programme jumps, no time is left out: every track goes on where it
//! ended, and the jump is marked. The tracks cross a jump one after the other, so a track that steps
//! forward further than [`TimelineJumpConfig::forward_slack`] while no other track has said which of
//! the two it is waits, for at most that much of its own media.

use std::collections::{BTreeMap, VecDeque};

use broadcast_core::ids::TrackId;
use broadcast_core::timescale::{Rounding, Timescale, rescale, rescale_i64};
use transmux::TimelineJumpConfig;
use transmux::pipeline::{Sample, TrackSpec};
use transmux::segmenter::PendingLimits;

/// A track this far from where the source has it has lost media; less is the rounding of a
/// container's times or the grid of its audio frames.
const LOST_US: i128 = 40_000;

/// What to do next, in order.
pub(super) enum Step {
    /// `track` has no media for `ticks` of its timescale after its last sample.
    Gap { track: TrackId, ticks: i64 },
    /// Segment the sample. `alone` when it follows a gap that only its own track has, so its time
    /// step is no jump of the programme.
    Sample {
        track: TrackId,
        sample: Sample,
        alone: bool,
    },
}

struct Track {
    timescale: Timescale,
    /// Whether this track decides that the programme's timeline jumps.
    leads: bool,
    /// Where the last sample ends on the source's timeline; `None` before the first.
    end: Option<i64>,
    /// Whether the last sample states a duration.
    measured: bool,
    /// How far the track is served behind (below zero: ahead of) the source's timeline.
    level: i64,
    /// Where `level` was when the track last had all its media.
    home: i64,
    /// Where the media since the last gap starts, and where the media before it ended.
    resumed: Option<(i64, i64)>,
}

impl Track {
    fn us(&self, ticks: i64) -> i128 {
        rescale(
            i128::from(ticks),
            self.timescale,
            Timescale::MICROS,
            Rounding::Nearest,
        )
    }

    fn ticks(&self, us: i128) -> i64 {
        let us = i64::try_from(us).unwrap_or(if us < 0 { i64::MIN } else { i64::MAX });
        rescale_i64(us, Timescale::MICROS, self.timescale, Rounding::Nearest)
    }
}

/// A forward jump the leading track took for the whole programme's before any other track crossed it.
struct Taken {
    lead: TrackId,
    from_us: i128,
    home: i64,
}

pub(super) struct TrackGaps {
    slack_us: Option<i128>,
    limits: PendingLimits,
    tracks: BTreeMap<TrackId, Track>,
    held: VecDeque<(TrackId, Sample)>,
    taken: Option<Taken>,
}

impl TrackGaps {
    /// Without `jumps` no jump is ever found, so every step forward is a gap.
    pub(super) fn new(jumps: Option<TimelineJumpConfig>, limits: PendingLimits) -> Self {
        Self {
            slack_us: jumps
                .map(|j| i128::try_from(j.forward_slack.as_micros()).unwrap_or(i128::MAX)),
            limits,
            tracks: BTreeMap::new(),
            held: VecDeque::new(),
            taken: None,
        }
    }

    /// Learn the audio and video tracks; one that stays as it was keeps its place.
    pub(super) fn on_tracks(&mut self, specs: &[TrackSpec]) {
        let has_video = specs.iter().any(|s| s.config.is_video());
        let mut first_audio = !has_video;
        let mut tracks = BTreeMap::new();
        for spec in specs {
            let audio = spec.config.audio_sample_rate().is_some();
            let leads = spec.config.is_video() || (audio && std::mem::take(&mut first_audio));
            if !audio && !leads {
                continue;
            }
            let known = self.tracks.remove(&spec.track_id);
            let track = match known.filter(|t| t.timescale == spec.timescale) {
                Some(track) => Track { leads, ..track },
                None => Track {
                    timescale: spec.timescale,
                    leads,
                    end: None,
                    measured: false,
                    level: 0,
                    home: 0,
                    resumed: None,
                },
            };
            tracks.insert(spec.track_id, track);
        }
        self.tracks = tracks;
        self.taken = None;
    }

    /// The steps that `sample` leads to; `jumps` when its time step alone is a jump.
    pub(super) fn place(&mut self, track: TrackId, sample: Sample, jumps: bool) -> Vec<Step> {
        let mut steps = Vec::new();
        if self.held.front().is_some_and(|(held, _)| *held == track) {
            self.held.push_back((track, sample));
        } else {
            self.step(track, sample, jumps, false, &mut steps);
        }
        self.release(false, &mut steps);
        steps
    }

    /// Everything still held, when nothing more is to come that could tell.
    pub(super) fn finish(&mut self) -> Vec<Step> {
        let mut steps = Vec::new();
        self.release(true, &mut steps);
        steps
    }

    fn release(&mut self, all: bool, steps: &mut Vec<Step>) {
        while let Some((track, first)) = self.held.front() {
            let track = *track;
            if self.is_back(track) {
                self.pass_strays(track, steps);
                continue;
            }
            if !(all || self.is_told(track, first) || self.held_enough(track)) {
                return;
            }
            let held = std::mem::take(&mut self.held);
            for (index, (track, sample)) in held.into_iter().enumerate() {
                if self.held.is_empty() {
                    self.step(track, sample, false, index == 0, steps);
                } else {
                    self.held.push_back((track, sample));
                }
            }
        }
    }

    /// Whether the held track is back where it stepped away from: what it held
    /// had wrong times.
    fn is_back(&self, id: TrackId) -> bool {
        let end = self.tracks.get(&id).and_then(|t| t.end);
        let at = |held: Option<&(TrackId, Sample)>| held.and_then(|(_, s)| dts(s));
        match (end, at(self.held.front()), at(self.held.back())) {
            (Some(end), Some(first), Some(last)) => {
                last.saturating_sub(end) < first.saturating_sub(last)
            }
            _ => false,
        }
    }

    /// The held samples but the last go on where the track ended, whatever
    /// their times say.
    fn pass_strays(&mut self, id: TrackId, steps: &mut Vec<Step>) {
        let mut held = std::mem::take(&mut self.held);
        let last = held.pop_back();
        for (track, sample) in held {
            if let Some(end) = self.tracks.get_mut(&id).and_then(|t| t.end.as_mut()) {
                let lasts = sample.timing.and_then(|t| t.duration()).unwrap_or(0);
                *end = end.saturating_add(i64::from(lasts));
            }
            steps.push(Step::Sample {
                track,
                sample,
                alone: false,
            });
        }
        if let Some((track, sample)) = last {
            self.step(track, sample, false, false, steps);
        }
    }

    /// Whether the other tracks tell what the held track's step was.
    fn is_told(&self, id: TrackId, first: &Sample) -> bool {
        let Some(track) = self.tracks.get(&id) else {
            return true;
        };
        let (Some(end), Some(from)) = (track.end, dts(first)) else {
            return true;
        };
        let raw = track.level.saturating_sub(from.saturating_sub(end));
        self.crossed(id, track, raw).is_some() || self.is_passed(id, track, end)
    }

    fn held_enough(&self, id: TrackId) -> bool {
        let Some(track) = self.tracks.get(&id) else {
            return true;
        };
        let at = |held: Option<&(TrackId, Sample)>| held.and_then(|(_, s)| dts(s));
        let span = match (at(self.held.front()), at(self.held.back())) {
            (Some(first), Some(last)) => track.us(last.saturating_sub(first)),
            _ => 0,
        };
        let bytes: usize = self.held.iter().map(|(_, s)| s.data.len()).sum();
        self.slack_us.is_none_or(|slack| span >= slack)
            || self.held.len() >= self.limits.max_samples.get()
            || bytes >= self.limits.max_bytes.get()
    }

    /// The other tracks on the timeline `track` was on.
    fn beside<'a>(
        &'a self,
        id: TrackId,
        track: &'a Track,
    ) -> impl Iterator<Item = &'a Track> + use<'a> {
        let home = track.us(track.home);
        let slack = self.slack_us.unwrap_or(i128::MAX);
        self.tracks
            .iter()
            .filter(move |(other, _)| **other != id)
            .map(|(_, other)| other)
            .filter(move |other| other.end.is_some())
            .filter(move |other| (other.us(other.home) - home).abs() <= slack)
    }

    /// Whether another track went on, on this timeline, past the place where `track` ended at `end`:
    /// a jump of the programme there would have taken it too.
    fn is_passed(&self, id: TrackId, track: &Track, end: i64) -> bool {
        let limit = track.us(end).saturating_add(self.slack_us.unwrap_or(0));
        self.beside(id, track)
            .any(|other| other.end.is_some_and(|end| other.us(end) > limit))
    }

    /// [`Self::is_passed`] with media all the way, not with a gap in the same place.
    fn is_played_over(&self, id: TrackId, track: &Track, end: i64) -> bool {
        let limit = track.us(end).saturating_add(self.slack_us.unwrap_or(0));
        self.beside(id, track).any(|other| {
            let until = match other.resumed {
                Some((from, before)) if other.us(from) > limit => Some(before),
                _ => other.end,
            };
            until.is_some_and(|until| other.us(until) > limit)
        })
    }

    /// The timeline of another track that `track`, now at `raw`, is nearer to than to its own.
    fn crossed(&self, id: TrackId, track: &Track, raw: i64) -> Option<i128> {
        let raw = track.us(raw);
        let own = (track.us(track.home) - raw).abs();
        self.tracks
            .iter()
            .filter(|(other, t)| **other != id && t.end.is_some())
            .map(|(_, t)| t.us(t.home))
            .filter(|home| (home - raw).abs() < own)
            .min_by_key(|home| (home - raw).abs())
    }

    /// The place on the timeline around `home_us` that has every track in step: a track cannot go
    /// back, so the one served latest gives it.
    fn in_step_us(&self, home_us: i128) -> i128 {
        let slack = self.slack_us.unwrap_or(0);
        self.tracks
            .values()
            .filter(|t| t.end.is_some())
            .map(|t| t.us(t.home))
            .filter(|home| (home - home_us).abs() <= slack)
            .fold(home_us, i128::max)
    }

    fn step(
        &mut self,
        id: TrackId,
        sample: Sample,
        jumps: bool,
        decided: bool,
        steps: &mut Vec<Step>,
    ) {
        let (Some(track), Some(at)) = (self.tracks.get(&id), dts(&sample)) else {
            steps.push(Step::Sample {
                track: id,
                sample,
                alone: false,
            });
            return;
        };
        let duration = sample.timing.and_then(|t| t.duration()).unwrap_or(0);
        let measured = duration > 0;
        let mut home = track.home;
        let mut level = track.level;
        let mut resumed = track.resumed;
        let mut alone = false;
        let mut taken = None;
        let mut gap = 0;
        if let Some(end) = track.end {
            let raw = level.saturating_sub(at.saturating_sub(end));
            let lost_us = track.us(home.saturating_sub(raw));
            if !(track.measured && measured) {
                if jumps {
                    level = raw;
                    home = raw;
                }
            } else if lost_us < -LOST_US {
                level = raw;
                home = raw;
                resumed = None;
            } else if lost_us <= LOST_US {
                level = raw;
            } else {
                let far = self.slack_us.is_some_and(|slack| lost_us > slack);
                let crossed = self.crossed(id, track, raw);
                let passed = self.is_passed(id, track, end);
                alone = jumps && self.is_played_over(id, track, end);
                if far
                    && !track.leads
                    && !decided
                    && !passed
                    && crossed.is_none()
                    && self.beside(id, track).next().is_some()
                {
                    self.held.push_back((id, sample));
                    return;
                }
                if jumps && !passed {
                    taken = Some(Taken {
                        lead: id,
                        from_us: track.us(end),
                        home,
                    });
                    level = raw;
                    home = raw;
                    resumed = None;
                } else {
                    let to = self.in_step_us(crossed.unwrap_or(track.us(home)));
                    let to = track.ticks(to);
                    gap = to.saturating_sub(raw).max(0);
                    level = raw.saturating_add(gap);
                    home = level;
                    resumed = crossed.is_none().then_some((at, end));
                }
            }
        }
        if gap > 0 {
            steps.push(Step::Gap {
                track: id,
                ticks: gap,
            });
        }
        if taken.is_some() {
            self.taken = taken;
        }
        if let Some(track) = self.tracks.get_mut(&id) {
            track.level = level;
            track.home = home;
            track.resumed = resumed;
            track.measured = measured;
            track.end = Some(at.saturating_add(i64::from(duration)));
        }
        steps.push(Step::Sample {
            track: id,
            sample,
            alone,
        });
        self.review(id);
    }

    /// A jump the leading track took for the programme's was a gap in that track if another one goes
    /// on past it: the time is given back before the leading track's next sample.
    fn review(&mut self, id: TrackId) {
        let (Some(taken), Some(track), Some(slack)) =
            (&self.taken, self.tracks.get(&id), self.slack_us)
        else {
            return;
        };
        let Some(lead) = self.tracks.get(&taken.lead).filter(|_| taken.lead != id) else {
            return;
        };
        let home = track.us(track.home);
        let old = (lead.us(taken.home) - home).abs();
        let new = (lead.us(lead.home) - home).abs();
        if new < old {
            self.taken = None;
        } else if track
            .end
            .is_some_and(|end| track.us(end) > taken.from_us + slack)
        {
            let (id, home) = (taken.lead, taken.home);
            self.taken = None;
            if let Some(lead) = self.tracks.get_mut(&id) {
                lead.home = home;
            }
        }
    }
}

fn dts(sample: &Sample) -> Option<i64> {
    sample.timing.and_then(|t| t.dts())
}
