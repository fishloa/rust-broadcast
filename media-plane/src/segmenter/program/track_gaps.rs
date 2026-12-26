//! Keeps the tracks of a programme in step when one of them has a gap.
//!
//! A segmenter places a sample where the last one of its track ended. When a track lost media, that
//! puts everything after the gap too early against the other tracks, for good. [`TrackGaps`] reads
//! the source's own decode times and says how much time a track must leave out ([`Step::Gap`]) so
//! that audio and video stay where the source has them.
//!
//! When the timeline of the whole programme steps forward, because it jumps or because the source
//! gave nothing for a while, no time is left out: every track goes on where it ended. The two look
//! the same in the first track that steps. For a step further than
//! [`TimelineJumpConfig::forward_slack`] the other tracks decide: one that plays on over it makes it
//! a gap, one that takes the same step makes it the programme's. The leading track (the video) does
//! not wait for that: it goes on, and leaves the time out later if it was a gap. Another track waits
//! for at most the slack's worth of its own media first.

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

/// A step forward that a track took for the programme's before another track told.
struct Stepped {
    /// Where the media before it ended.
    end: i64,
    /// [`Track::home`] before it.
    home: i64,
}

struct Track {
    timescale: Timescale,
    /// Whether this track decides that the programme's timeline jumps.
    leads: bool,
    /// Where the last sample ends on the source's timeline; `None` before the first.
    end: Option<i64>,
    /// Where the media on the timeline that the track is on starts.
    since: i64,
    /// Whether the last sample states a duration.
    measured: bool,
    /// How far the track is served behind (below zero: ahead of) the source's timeline.
    level: i64,
    /// Where `level` was when the track last had all its media.
    home: i64,
    /// Where the media since the last gap starts, and where the media before it ended.
    resumed: Option<(i64, i64)>,
    stepped: Option<Stepped>,
    /// Ticks to leave out before the next sample ([`TrackGaps::review`]).
    owes: i64,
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

pub(super) struct TrackGaps {
    slack_us: i128,
    limits: PendingLimits,
    tracks: BTreeMap<TrackId, Track>,
    held: VecDeque<(TrackId, Sample)>,
}

impl TrackGaps {
    /// Without `jumps` every step forward is a gap.
    pub(super) fn new(jumps: Option<TimelineJumpConfig>, limits: PendingLimits) -> Self {
        let slack = jumps.and_then(|j| i64::try_from(j.forward_slack.as_micros()).ok());
        Self {
            slack_us: i128::from(slack.unwrap_or(i64::MAX)),
            limits,
            tracks: BTreeMap::new(),
            held: VecDeque::new(),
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
                    since: 0,
                    measured: false,
                    level: 0,
                    home: 0,
                    resumed: None,
                    stepped: None,
                    owes: 0,
                },
            };
            tracks.insert(spec.track_id, track);
        }
        self.tracks = tracks;
    }

    /// Every track starts anew with its next sample, in a segmenter that has none yet.
    pub(super) fn restart(&mut self) {
        for track in self.tracks.values_mut() {
            track.end = None;
            track.resumed = None;
            track.stepped = None;
            track.owes = 0;
        }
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

    /// Whether the held track is back where it stepped away from: what it held had wrong times.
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

    /// The held samples but the last go on where the track ended, whatever their times say.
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
        self.crossed(id, track, raw).is_some() || self.is_passed(id, track, raw)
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
        span >= self.slack_us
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
        self.tracks
            .iter()
            .filter(move |(other, _)| **other != id)
            .map(|(_, other)| other)
            .filter(move |other| {
                other.end.is_some() && (other.us(other.home) - home).abs() <= self.slack_us
            })
    }

    /// Where another track must have come for a step of `lost_us` from `end_us` to be a gap: past
    /// where a jump there would have taken it too, and as far as the step but for how much later its
    /// media comes.
    fn over_us(&self, end_us: i128, lost_us: i128) -> i128 {
        end_us + self.slack_us.max(lost_us.saturating_sub(self.slack_us))
    }

    /// Whether another track went on over the step that takes `track` to `raw`.
    fn is_passed(&self, id: TrackId, track: &Track, raw: i64) -> bool {
        let lost_us = track.us(track.home.saturating_sub(raw));
        let over = self.over_us(track.us(track.end.unwrap_or(0)), lost_us);
        self.beside(id, track)
            .any(|other| other.end.is_some_and(|end| other.us(end) > over))
    }

    /// [`Self::is_passed`] with media all the way, not with a gap in the same place.
    fn is_played_over(&self, id: TrackId, track: &Track, raw: i64) -> bool {
        let lost_us = track.us(track.home.saturating_sub(raw));
        let over = self.over_us(track.us(track.end.unwrap_or(0)), lost_us);
        self.beside(id, track).any(|other| {
            let until = match other.resumed {
                Some((from, before)) if other.us(from) > over => Some(before),
                _ => other.end,
            };
            until.is_some_and(|until| other.us(until) > over)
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
        self.tracks
            .values()
            .filter(|t| t.end.is_some())
            .map(|t| t.us(t.home))
            .filter(|home| (home - home_us).abs() <= self.slack_us)
            .fold(home_us, i128::max)
    }

    /// Where a track that starts at `at_us` is on the timelines of the others: on theirs, or on one
    /// that the programme has jumped to and they have yet to cross to.
    fn joins_at_us(&self, at_us: i128) -> i128 {
        let started = |t: &&Track| t.end.is_some();
        let beside = self.tracks.values().filter(started).max_by_key(|t| t.leads);
        let Some((beside, end)) = beside.and_then(|t| Some((t, t.end?))) else {
            return 0;
        };
        let home = beside.us(beside.home);
        let (since, end) = (beside.us(beside.since), beside.us(end));
        if at_us > end + self.slack_us || at_us < since - self.slack_us {
            home - (at_us - end)
        } else {
            home
        }
    }

    /// Place `sample`. `waited` when it was held and nothing told.
    fn step(
        &mut self,
        id: TrackId,
        sample: Sample,
        jumps: bool,
        waited: bool,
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
        let (mut home, mut level, mut since) = (track.home, track.level, track.since);
        let mut resumed = track.resumed;
        let mut stepped = None;
        let mut alone = false;
        let mut gap = track.owes;
        if let Some(end) = track.end {
            let raw = level.saturating_sub(at.saturating_sub(end));
            let lost_us = track.us(home.saturating_sub(raw));
            if !(track.measured && measured) {
                if jumps {
                    (level, home) = (raw, raw);
                }
            } else if lost_us < -LOST_US {
                (level, home) = (raw, raw);
                resumed = None;
            } else if lost_us <= LOST_US {
                level = raw;
            } else {
                let far = jumps || lost_us > self.slack_us;
                let crossed = self.crossed(id, track, raw);
                let told = crossed.is_some() || self.is_passed(id, track, raw);
                let others = self.tracks.iter().any(|(t, o)| *t != id && o.end.is_some());
                let beside = self.beside(id, track).next().is_some();
                alone = jumps && self.is_played_over(id, track, raw);
                if !others {
                    (level, home) = (raw, raw);
                } else if far && !told && (track.leads || beside) {
                    if !(track.leads || waited) {
                        self.held.push_back((id, sample));
                        return;
                    }
                    stepped = Some(Stepped { end, home });
                    (level, home) = (raw, raw);
                    resumed = None;
                } else {
                    let to = self.in_step_us(crossed.unwrap_or(track.us(home)));
                    let lost = track.ticks(to).saturating_sub(raw).max(0);
                    gap = gap.saturating_add(lost);
                    level = raw.saturating_add(lost);
                    home = level;
                    resumed = crossed.is_none().then_some((at, end));
                }
            }
            if (track.us(home) - track.us(track.home)).abs() > self.slack_us {
                since = at;
            }
        } else {
            level = track.ticks(self.joins_at_us(track.us(at)));
            home = level;
            since = at;
        }
        if gap > 0 {
            steps.push(Step::Gap {
                track: id,
                ticks: gap,
            });
        }
        if let Some(track) = self.tracks.get_mut(&id) {
            track.owes = 0;
            track.since = since;
            track.level = level;
            track.home = home;
            track.resumed = resumed;
            if stepped.is_some() {
                track.stepped = stepped;
            }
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

    /// What the last sample of `id` tells about a step another track took. One that took it too makes
    /// it the programme's, less what the first track lost there and this one did not. One that played
    /// on over it makes it a gap. The first track leaves that time out before its next sample.
    fn review(&mut self, id: TrackId) {
        let Some(track) = self.tracks.get(&id) else {
            return;
        };
        let home = track.us(track.home);
        let end = track.us(track.end.unwrap_or(0));
        let slack = self.slack_us;
        for (_, other) in self.tracks.iter_mut().filter(|(other, _)| **other != id) {
            let Some(step) = &other.stepped else {
                continue;
            };
            let (now, before) = (other.us(other.home), other.us(step.home));
            let over = other.us(step.end) + slack.max(before - now - slack);
            let to = if (now - home).abs() < (before - home).abs() {
                home
            } else if end > over {
                before
            } else {
                continue;
            };
            other.stepped = None;
            if to - now > LOST_US {
                let owes = other.ticks(to - now);
                other.owes = other.owes.saturating_add(owes);
                other.home = other.home.saturating_add(owes);
                other.level = other.level.saturating_add(owes);
            }
        }
    }
}

fn dts(sample: &Sample) -> Option<i64> {
    sample.timing.and_then(|t| t.dts())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::segmenter::program::tests::segmenter_tests::{aac_track_spec, track_spec};
    use broadcast_core::Profile;

    const VIDEO: u32 = 1;
    const AUDIO: u32 = 2;

    fn gaps() -> TrackGaps {
        let jumps = TimelineJumpConfig::for_profile(Profile::Server);
        let mut gaps = TrackGaps::new(Some(jumps), PendingLimits::for_profile(Profile::Server));
        gaps.on_tracks(&[
            track_spec(TrackId::new(VIDEO)),
            aac_track_spec(TrackId::new(AUDIO)),
        ]);
        gaps
    }

    fn scale(gaps: &TrackGaps, id: u32) -> f64 {
        f64::from(gaps.tracks[&TrackId::new(id)].timescale.get())
    }

    /// One second of `id` from `at_s` on, and what comes of it: a gap as its seconds, a sample as `S`,
    /// one after a gap of its own track as `A`.
    fn second(gaps: &mut TrackGaps, id: u32, at_s: f64, jumps: bool) -> String {
        let scale = scale(gaps, id);
        let at = (at_s * scale) as i64;
        let sample = Sample::new(vec![0], Some(at), Some(at), Some(scale as u32), true);
        let steps = gaps.place(TrackId::new(id), sample.expect("valid timing"), jumps);
        told(gaps, steps)
    }

    fn told(gaps: &TrackGaps, steps: Vec<Step>) -> String {
        steps
            .into_iter()
            .map(|step| match step {
                Step::Gap { track, ticks } => {
                    format!("{:.2}", ticks as f64 / scale(gaps, track.value()))
                }
                Step::Sample { alone: false, .. } => "S".to_string(),
                Step::Sample { alone: true, .. } => "A".to_string(),
            })
            .collect::<Vec<_>>()
            .join(" ")
    }

    /// Both tracks have played ten seconds.
    fn playing() -> TrackGaps {
        let mut gaps = gaps();
        for at in 0..10 {
            assert_eq!(second(&mut gaps, VIDEO, f64::from(at), false), "S");
            assert_eq!(second(&mut gaps, AUDIO, f64::from(at), false), "S");
        }
        gaps
    }

    #[test]
    fn a_short_gap_is_told_at_once() {
        for id in [VIDEO, AUDIO] {
            let mut gaps = playing();
            assert_eq!(second(&mut gaps, id, 13.0, false), "3.00 S");
            assert_eq!(second(&mut gaps, id, 14.0, false), "S");
        }
    }

    #[test]
    fn rounding_is_no_gap_and_lost_time_adds_up() {
        let mut gaps = playing();
        assert_eq!(second(&mut gaps, AUDIO, 10.03, false), "S");
        assert_eq!(second(&mut gaps, AUDIO, 11.0, false), "S");
        assert_eq!(second(&mut gaps, AUDIO, 12.03, false), "S");
        assert_eq!(second(&mut gaps, AUDIO, 13.06, false), "0.06 S");
        assert_eq!(second(&mut gaps, AUDIO, 14.06, false), "S");
    }

    #[test]
    fn a_long_gap_beside_a_track_that_plays_on_is_told_at_once() {
        let mut gaps = playing();
        for at in 10..20 {
            second(&mut gaps, VIDEO, f64::from(at), false);
        }
        assert_eq!(second(&mut gaps, AUDIO, 20.0, false), "10.00 S");
    }

    /// The step alone looks like a jump when the media comes faster than it is played.
    #[test]
    fn a_step_of_the_video_that_the_audio_plays_over_is_its_own_gap() {
        let mut gaps = playing();
        for at in 10..20 {
            second(&mut gaps, AUDIO, f64::from(at), false);
        }
        assert_eq!(second(&mut gaps, VIDEO, 20.0, true), "10.00 A");
    }

    #[test]
    fn a_jump_leaves_no_gap_in_the_track_that_crosses_it_later() {
        let mut gaps = playing();
        assert_eq!(second(&mut gaps, VIDEO, 40.0, true), "S");
        assert_eq!(second(&mut gaps, AUDIO, 10.0, false), "S");
        assert_eq!(second(&mut gaps, AUDIO, 41.0, false), "S");
        assert_eq!(second(&mut gaps, VIDEO, 41.0, false), "S");
        assert_eq!(second(&mut gaps, AUDIO, 45.0, false), "3.00 S");
    }

    /// Audio that starts only after a jump was not beside the video before it.
    #[test]
    fn a_track_that_starts_after_the_jump_does_not_tell_that_there_was_none() {
        let mut gaps = gaps();
        for at in 0..10 {
            assert_eq!(second(&mut gaps, VIDEO, f64::from(at), false), "S");
        }
        for at in 40..50 {
            assert_eq!(second(&mut gaps, AUDIO, f64::from(at), false), "S");
        }
        assert_eq!(second(&mut gaps, VIDEO, 40.0, true), "S");
        assert_eq!(second(&mut gaps, VIDEO, 41.0, false), "S");
    }

    #[test]
    fn a_track_that_starts_after_a_jump_keeps_its_own_gaps() {
        let mut gaps = gaps();
        assert_eq!(second(&mut gaps, VIDEO, 0.0, false), "S");
        assert_eq!(second(&mut gaps, VIDEO, 30.0, true), "S");
        assert_eq!(second(&mut gaps, AUDIO, 31.0, false), "S");
        for at in 31..60 {
            second(&mut gaps, VIDEO, f64::from(at), false);
        }
        assert_eq!(second(&mut gaps, AUDIO, 57.0, false), "25.00 S");
    }

    #[test]
    fn a_track_that_steps_first_waits_for_the_video_to_jump() {
        let mut gaps = playing();
        assert_eq!(second(&mut gaps, AUDIO, 40.0, false), "");
        assert_eq!(second(&mut gaps, AUDIO, 41.0, false), "");
        assert_eq!(second(&mut gaps, VIDEO, 40.0, true), "S S S");
        assert_eq!(second(&mut gaps, AUDIO, 42.0, false), "S");
    }

    #[test]
    fn a_track_that_steps_first_waits_until_the_video_has_played_on() {
        let mut gaps = playing();
        assert_eq!(second(&mut gaps, AUDIO, 20.0, false), "");
        for at in 10..15 {
            assert_eq!(second(&mut gaps, VIDEO, f64::from(at), false), "S");
        }
        assert_eq!(second(&mut gaps, VIDEO, 15.0, false), "S 10.00 S");
    }

    #[test]
    fn no_track_waits_for_more_than_the_slack() {
        let mut gaps = playing();
        for at in 40..45 {
            assert_eq!(second(&mut gaps, AUDIO, f64::from(at), false), "");
        }
        assert_eq!(second(&mut gaps, AUDIO, 45.0, false), "S S S S S S");
        assert_eq!(second(&mut gaps, AUDIO, 46.0, false), "S");
        assert_eq!(second(&mut gaps, VIDEO, 40.0, true), "S");
        assert_eq!(second(&mut gaps, VIDEO, 41.0, false), "S");
    }

    /// The audio did not know that it was a gap until the video, after a pause, plays over it.
    #[test]
    fn a_track_that_waited_in_vain_leaves_the_gap_out_later() {
        let mut gaps = playing();
        for at in 20..30 {
            second(&mut gaps, AUDIO, f64::from(at), false);
        }
        for at in 10..15 {
            assert_eq!(second(&mut gaps, VIDEO, f64::from(at), false), "S");
        }
        assert_eq!(second(&mut gaps, AUDIO, 30.0, false), "S");
        assert_eq!(second(&mut gaps, VIDEO, 15.0, false), "S");
        assert_eq!(second(&mut gaps, AUDIO, 31.0, false), "10.00 S");
        assert_eq!(second(&mut gaps, VIDEO, 16.0, false), "S");
    }

    /// A track that never comes near the other's new times does not make a gap of hours.
    #[test]
    fn a_jump_the_audio_never_takes_is_no_gap() {
        let mut gaps = playing();
        assert_eq!(second(&mut gaps, VIDEO, 25_000.0, true), "S");
        for at in 1..60 {
            assert_eq!(second(&mut gaps, AUDIO, f64::from(9 + at), false), "S");
            let at = f64::from(25_000 + at);
            assert_eq!(second(&mut gaps, VIDEO, at, false), "S");
        }
    }

    #[test]
    fn samples_whose_time_is_not_moving_are_not_held_without_bound() {
        let mut gaps = playing();
        let mut held = 0;
        while second(&mut gaps, AUDIO, 40.0, false).is_empty() {
            held += 1;
        }
        let limits = PendingLimits::for_profile(Profile::Server);
        assert!(held < limits.max_samples.get(), "{held}");
    }

    #[test]
    fn the_end_of_the_stream_releases_what_is_held() {
        let mut gaps = playing();
        assert_eq!(second(&mut gaps, AUDIO, 40.0, false), "");
        let steps = gaps.finish();
        assert_eq!(told(&gaps, steps), "S");
        assert!(gaps.finish().is_empty());
    }

    #[test]
    fn samples_with_wrong_times_leave_no_gap() {
        let mut gaps = playing();
        assert_eq!(second(&mut gaps, AUDIO, 500.0, false), "");
        assert_eq!(second(&mut gaps, AUDIO, 11.0, false), "S S");
        assert_eq!(second(&mut gaps, AUDIO, 12.0, false), "S");
    }

    /// The video steps before the audio beside its gap has come: that looks like a jump until it has.
    #[test]
    fn a_gap_taken_for_a_jump_is_given_back() {
        let mut gaps = playing();
        assert_eq!(second(&mut gaps, VIDEO, 40.0, true), "S");
        for at in 10..36 {
            assert_eq!(second(&mut gaps, AUDIO, f64::from(at), false), "S");
        }
        assert_eq!(second(&mut gaps, VIDEO, 41.0, false), "30.00 S");
        assert_eq!(second(&mut gaps, VIDEO, 42.0, false), "S");
        assert_eq!(second(&mut gaps, AUDIO, 36.0, false), "S");
    }

    /// An outage of the whole source takes no time, and what one track lost more than the other is a
    /// gap in that track, whichever comes back first.
    #[test]
    fn both_tracks_lose_a_different_amount() {
        for (video, audio, first, then) in [
            (50, 25, "15.00 S", "40.00 S"),
            (50, 40, "S", "10.00 S"),
            (30, 50, "20.00 S", "S"),
        ] {
            let mut gaps = playing();
            assert_eq!(second(&mut gaps, VIDEO, f64::from(video), false), "S");
            assert_eq!(second(&mut gaps, AUDIO, f64::from(audio), false), first);
            for at in audio + 1..video {
                assert_eq!(second(&mut gaps, AUDIO, f64::from(at), false), "S");
            }
            assert_eq!(second(&mut gaps, VIDEO, f64::from(video + 1), false), then);
            assert_eq!(second(&mut gaps, VIDEO, f64::from(video + 2), false), "S");
            let [video, audio] = [VIDEO, AUDIO].map(|id| {
                let track = &gaps.tracks[&TrackId::new(id)];
                track.us(track.level)
            });
            assert!((video - audio).abs() < 1_000, "{video} {audio}");
        }
    }

    #[test]
    fn a_track_without_another_to_keep_to_goes_on_where_it_ended() {
        let mut gaps = gaps();
        for at in [0, 1, 4, 40] {
            assert_eq!(second(&mut gaps, VIDEO, f64::from(at), false), "S");
        }
    }

    /// A source gives the first seconds of one track before it starts the other.
    #[test]
    fn a_track_that_comes_after_many_seconds_of_the_other_is_beside_it() {
        let mut gaps = gaps();
        for at in 0..9 {
            assert_eq!(second(&mut gaps, VIDEO, f64::from(at), false), "S");
        }
        for at in 0..9 {
            assert_eq!(second(&mut gaps, AUDIO, f64::from(at), false), "S");
        }
        assert_eq!(second(&mut gaps, AUDIO, 11.0, false), "2.00 S");
    }

    /// The video comes back under another id on the timeline it jumped to.
    #[test]
    fn audio_crosses_to_the_timeline_a_new_video_track_starts_on() {
        for to in [40.0, 2.0] {
            let mut gaps = playing();
            for at in 10..20 {
                second(&mut gaps, VIDEO, f64::from(at), false);
                second(&mut gaps, AUDIO, f64::from(at), false);
            }
            gaps.on_tracks(&[
                track_spec(TrackId::new(9)),
                aac_track_spec(TrackId::new(AUDIO)),
            ]);
            assert_eq!(second(&mut gaps, 9, to, false), "S");
            assert_eq!(second(&mut gaps, AUDIO, 20.0, false), "S");
            assert_eq!(second(&mut gaps, AUDIO, to + 1.0, false), "S");
            assert_eq!(second(&mut gaps, 9, to + 1.0, false), "S");
        }
    }

    #[test]
    fn a_new_segmenter_has_no_gap_in_front() {
        let mut gaps = playing();
        gaps.restart();
        assert_eq!(second(&mut gaps, VIDEO, 14.0, false), "S");
        assert_eq!(second(&mut gaps, AUDIO, 14.0, false), "S");
        assert_eq!(second(&mut gaps, AUDIO, 17.0, false), "2.00 S");
    }

    /// Pictures shown for longer than the slack say so in their durations.
    #[test]
    fn slides_are_no_gap() {
        let mut gaps = gaps();
        for at in [0, 8, 16, 24] {
            for beside in at..at + 8 {
                assert_eq!(second(&mut gaps, AUDIO, f64::from(beside), false), "S");
            }
            let sample = Sample::new(
                vec![0],
                Some(at.into()),
                Some(at.into()),
                Some(8 * 90_000),
                true,
            );
            let mut sample = sample.expect("valid timing");
            let ticks = i64::from(at) * 89_999;
            sample.timing.as_mut().expect("a time").shift(ticks);
            let steps = gaps.place(TrackId::new(VIDEO), sample, false);
            assert_eq!(told(&gaps, steps), "S");
        }
    }

    /// A sample without a duration is measured from the one before it by the segmenter's own clock.
    #[test]
    fn samples_without_a_duration_are_left_to_the_segmenter() {
        let mut gaps = gaps();
        for at in [0, 1, 9, 10] {
            let at = Some(at * 90_000);
            let sample = Sample::new(vec![0], at, at, None, true).expect("valid timing");
            let steps = gaps.place(TrackId::new(VIDEO), sample, false);
            assert_eq!(told(&gaps, steps), "S");
        }
    }

    /// Random losses of either track or both and any order of arrival: some seconds
    /// later the tracks are in step, every sample came out once and in order, and none was held for
    /// longer than allowed.
    #[test]
    fn tracks_are_in_step_after_any_losses() {
        const ROUNDS: u64 = 15;
        const SETTLED_S: i64 = 20;
        let mut seed = 5260_u64;
        let mut next = |below: u64| {
            seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
            (seed >> 33) % below
        };
        for round in 0..ROUNDS {
            let mut gaps = gaps();
            let mut detector =
                transmux::JumpDetector::new(Some(TimelineJumpConfig::for_profile(Profile::Server)));
            detector.on_tracks(&[
                track_spec(TrackId::new(VIDEO)),
                aac_track_spec(TrackId::new(AUDIO)),
            ]);
            let live = next(2) == 0;
            // The audio comes up to three seconds before or after the video, and after a loss up to
            // half a minute, as a source gives what it still has.
            let mut late = |far: u64| i64::try_from(next(2 * far + 1)).expect("fits") - far as i64;
            let mut late_us = [late(3_000_000), 0, 0, 0];
            for late_us in &mut late_us[1..] {
                *late_us = late(30_000_000);
            }
            let mut arrivals: Vec<(i64, u32, i64)> = Vec::new();
            let lost: Vec<[(i64, i64); 2]> = (0..3)
                .map(|n| {
                    let at = (n + 1) * 120_000_000;
                    [0, 1].map(|_| {
                        let from = at + i64::try_from(next(2_000_000)).expect("fits");
                        let lasts = match next(4) {
                            0 => 0,
                            1 => next(1_000_000),
                            2 => next(6_000_000),
                            _ => next(70_000_000),
                        };
                        (from, from + i64::try_from(lasts).expect("fits"))
                    })
                })
                .collect();
            for (id, step_us) in [(VIDEO, 40_000), (AUDIO, 24_000)] {
                let track = usize::from(id == AUDIO);
                let mut arrives = i64::MIN;
                for n in 0..480_000_000 / step_us {
                    let at = n * step_us;
                    if lost.iter().any(|l| (l[track].0..l[track].1).contains(&at)) {
                        continue;
                    }
                    let losses = lost.iter().filter(|l| at >= l[track].1).count();
                    let late = if id == AUDIO { late_us[losses] } else { 0 };
                    arrives = arrives.max(at + late);
                    arrivals.push((arrives, id, at));
                }
            }
            arrivals.sort_unstable();
            let mut came = [0_usize; 2];
            let mut went = [0_usize; 2];
            let mut played = [0_i64; 2];
            for (arrives, id, at) in arrivals {
                let scale = scale(&gaps, id) as i64;
                let ticks = |us: i64| us * scale / 1_000_000;
                let step_us = if id == VIDEO { 40_000 } else { 24_000 };
                let lasts = u32::try_from(ticks(at + step_us) - ticks(at)).expect("fits");
                let dts = Some(ticks(at));
                let sample = Sample::new(vec![0], dts, dts, Some(lasts), true).expect("timed");
                let now = if live { arrives.max(0) } else { 0 };
                let now = u64::try_from(now).expect("positive");
                let track = TrackId::new(id);
                let jumps = detector.is_jump(track, &sample, None, now);
                detector.record(track, &sample, None, now);
                came[usize::from(id == AUDIO)] += 1;
                played[usize::from(id == AUDIO)] = at;
                let (behind, ahead) = (played[0].min(played[1]), played[0].max(played[1]));
                for step in gaps.place(track, sample, jumps) {
                    if let Step::Sample { track, .. } = step {
                        went[usize::from(track.value() == AUDIO)] += 1;
                    }
                }
                assert_eq!(came[0], went[0], "the video never waits");
                assert!(came[1] - went[1] <= 5_000_000 / 24_000 + 2, "round {round}");
                let settled = lost.iter().all(|l| {
                    let end = l[0].1.max(l[1].1) + SETTLED_S * 1_000_000;
                    ahead < l[0].0.min(l[1].0) || behind > end
                });
                if settled {
                    let [video, audio] = [VIDEO, AUDIO].map(|id| {
                        let track = &gaps.tracks[&TrackId::new(id)];
                        track.us(track.level)
                    });
                    assert!(
                        (video - audio).abs() <= 2 * LOST_US,
                        "round {round}, live {live}, late {late_us:?}, at {at}: {video} {audio}, {lost:?}"
                    );
                }
            }
            assert_eq!(came, went, "round {round}");
        }
    }
}
