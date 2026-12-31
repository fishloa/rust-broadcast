//! Puts every sample of a programme on one timeline.
//!
//! A segmenter places a sample where the last one of its track ended, and what follows a track
//! (a rendition of its own, a track that joins) compares decode times. Neither holds when the
//! source's clock jumps, a track loses media, or the tracks change. [`ProgramClock`] keeps for
//! each audio and video track the distance between the source's clock and the programme's own
//! ([`Placed::shift`]); a sample stamped anew with it is on a clock that never jumps.
//!
//! A step in a track's times is judged when its sample arrives. The track goes on where it ended,
//! and is from then on one of three things: beside the track it is compared with on the timeline
//! that one is on, the first on a new timeline, or, once the other track has got as far without a
//! step of its own, back on the one it left. A timeline (an epoch) says where each track is in its
//! place, whichever way the track came there, so two tracks that end on one epoch are in step. A
//! track that is before its place leaves the difference out ([`Gap`]), which is known at its next
//! sample that goes on without a step: one wrong time stamp steps back first and leaves nothing
//! out. The caller keeps a sample that stepped ([`Placed::stepped`]) until then, so that the gap
//! goes before it. After a sample that is held, the next one is expected later and is no wrong
//! time stamp: what it leaves out on the timeline its track stays on is known at once.
//!
//! A step no longer than nothing had arrived is an outage. It begins where the last track ended, not
//! where the one that steps did: up to there that one alone had no media ([`Placed::gap`]).

use std::collections::{BTreeMap, BTreeSet};
use std::num::NonZeroU32;
use std::time::Duration;

use broadcast_core::ids::TrackId;
use broadcast_core::timescale::{Rounding, Timescale, rescale};
use transmux::ir::SampleTiming;
use transmux::pipeline::{Sample, TrackSpec};

/// A larger distance between where a sample ends and the next one starts is a step; a smaller one is
/// jitter or the rounding of a container's times.
pub(super) const STEP_US: i128 = 100_000;
/// How much further from the other track than it was lately a track may be and still be beside it:
/// time stamps that jitter reach as far.
pub(super) const APART_US: i128 = 400_000;
/// For how long the distances between two tracks are kept, at least: longer than the pieces a
/// source is fetched in.
pub(super) const WINDOW_US: i128 = 10_000_000;

/// How many epochs are kept for a track that is announced and has had no sample: its first one
/// may be from before the programme's latest steps.
const KEPT_EPOCHS: usize = 16;

/// Time that a track leaves out before its next sample.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Gap {
    pub(super) ticks: i64,
    /// How much later the source's time is served than when the media clock was last taken from
    /// the track ([`ProgramClock::anchored`]).
    pub(super) past_anchor: i64,
}

/// The time for which nothing of a track arrived before a sample.
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct Silence {
    pub(super) lasted: Duration,
    /// The one before it, when it was not long ago and hid nothing: a source that is fetched in
    /// pieces is silent between them.
    pub(super) usual: Duration,
}

impl Silence {
    /// Whether media of `step_us` may have been lost in it. What is late after an outage makes
    /// the silence longer than the loss; a longer step than the silence is one of the clock.
    fn may_hide(&self, step_us: i128) -> bool {
        let longest = self.lasted.saturating_add(self.usual).as_micros();
        let longest_us = i128::try_from(longest).unwrap_or(i128::MAX);
        self.lasted > self.usual && step_us <= longest_us.saturating_add(APART_US)
    }
}

/// Where a sample goes on the programme's timeline.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Placed {
    /// What to take from the sample's times, in ticks of the track.
    pub(super) shift: i64,
    /// Goes before the sample that stepped last, with this sample's `shift` for both.
    pub(super) gap: Option<Gap>,
    /// The sample is not where its track ended: where it goes is known at the track's next one.
    pub(super) stepped: bool,
    /// The sample is where its track ended, and the track it is compared with has media
    /// without a step, on the same timeline, for all the time that the sample before it lasts:
    /// no time is missing before it.
    pub(super) follows: bool,
    /// The sample stepped over an outage: for that much of the source's time, in microseconds,
    /// its track has no media.
    pub(super) missing_us: Option<i128>,
}

/// The distances of a track from the one it is compared with, lately.
#[derive(Clone, Copy, Default)]
struct Window {
    newer: Option<(i128, i128, i128)>,
    older: Option<(i128, i128)>,
}

impl Window {
    fn observe(&mut self, lead_us: i128, now_us: i128) {
        match &mut self.newer {
            Some((since, low, high)) if (0..WINDOW_US).contains(&(now_us - *since)) => {
                *low = (*low).min(lead_us);
                *high = (*high).max(lead_us);
            }
            newer => {
                let recent = |(since, ..): &(i128, i128, i128)| {
                    (0..WINDOW_US + WINDOW_US).contains(&(now_us - *since))
                };
                self.older = newer.filter(recent).map(|(_, low, high)| (low, high));
                *newer = Some((now_us, lead_us, lead_us));
            }
        }
    }

    /// The track's own times are `by_us` further from the other track's from now on.
    fn moved(&mut self, by_us: i128) {
        self.newer = self
            .newer
            .map(|(since, low, high)| (since, low + by_us, high + by_us));
        self.older = self.older.map(|(low, high)| (low + by_us, high + by_us));
    }

    fn spans(&self) -> impl Iterator<Item = (i128, i128)> {
        let newer = self.newer.map(|(_, low, high)| (low, high));
        newer.into_iter().chain(self.older)
    }

    fn holds(&self, lead_us: i128) -> bool {
        let mut spans = self.spans();
        spans.any(|(low, high)| (low - APART_US..=high + APART_US).contains(&lead_us))
    }

    /// The other track has got as far as the track's sample, or further: it has media for the
    /// time the track stepped over.
    fn reached(&self, lead_us: i128) -> bool {
        let usual = self.spans().map(|(_, high)| high).max();
        lead_us <= 0 || lead_us <= usual.unwrap_or(0) + APART_US
    }
}

/// A step forward that opened an epoch while the other track stayed: taken back when that one
/// gets as far without following.
#[derive(Clone, Copy)]
struct Undo {
    epoch: u32,
    /// Where the track ended before a step that the source reported or that it took alone, in
    /// microseconds of the source's clock: the other track breaks there too, or it was a gap.
    reported_at_us: Option<i128>,
}

#[derive(Clone)]
struct Track {
    timescale: Timescale,
    is_video: bool,
    /// Where the last sample ends on the source's timeline; `None` before the first.
    end: Option<i64>,
    /// Where the last sample starts on the source's timeline.
    began: i64,
    /// Whether the last sample states a duration.
    measured: bool,
    /// The last sample lasts longer than the clock was told: the next one is expected later.
    held: bool,
    /// The source's time of the programme's start on the first epoch.
    base: i64,
    /// The source's time of the programme's start as the track is served.
    off: i64,
    epoch: u32,
    window: Window,
    undo: Option<Undo>,
    /// The source said that its timeline breaks before the next sample.
    reported: bool,
    /// Where the samples start and end that the programme dropped since the last one, each
    /// going on where the one before it ended, on the source's timeline.
    dropped: Option<(i64, i64)>,
    /// `off` when the media clock was last taken from the track.
    anchored_off: i64,
    /// When the track last had a sample, counted in samples of the programme.
    seen: u64,
    /// The last step forward: where the track was, counted as [`Track::plain_us`], and how far
    /// it went, in microseconds.
    stepped: Option<(i128, i128)>,
}

impl Track {
    fn new(timescale: Timescale, is_video: bool) -> Self {
        Self {
            timescale,
            is_video,
            end: None,
            began: 0,
            measured: false,
            held: false,
            base: 0,
            off: 0,
            epoch: 0,
            window: Window::default(),
            undo: None,
            reported: false,
            dropped: None,
            anchored_off: 0,
            seen: 0,
            stepped: None,
        }
    }

    fn us(&self, ticks: i64) -> i128 {
        let ticks = i128::from(ticks);
        rescale(ticks, self.timescale, Timescale::MICROS, Rounding::Nearest)
    }

    fn ticks(&self, us: i128, rounding: Rounding) -> i64 {
        let ticks = rescale(us, Timescale::MICROS, self.timescale, rounding);
        i64::try_from(ticks).unwrap_or(0)
    }

    /// A time of the source's clock counted from the programme's start on the first epoch.
    fn plain_us(&self, at: i64) -> i128 {
        self.us(at.saturating_sub(self.base))
    }

    /// Where the track ends on the programme's timeline, in microseconds.
    fn end_us(&self) -> Option<i128> {
        Some(self.us(self.end?.saturating_sub(self.off)))
    }

    /// The epoch shift under which the track is served where it is.
    fn served_us(&self) -> i128 {
        self.plain_us(self.off)
    }

    /// Where the track is, `dev_us` before its place, is its place from now on.
    fn stay(&mut self, dev_us: i128) {
        let ticks = self.ticks(dev_us, Rounding::Nearest);
        self.base = self.base.saturating_add(ticks);
        self.window.moved(-dev_us);
    }

    /// The track goes on `ticks` later.
    fn leave(&mut self, ticks: i64) -> Gap {
        self.off = self.off.saturating_sub(ticks);
        let past_anchor = self.anchored_off.saturating_sub(self.off);
        self.anchored_off = self.off;
        Gap { ticks, past_anchor }
    }

    /// The same track counted in another timescale.
    fn in_timescale(&self, timescale: Timescale) -> Self {
        let moved = |ticks: i64| {
            let ticks = rescale(
                i128::from(ticks),
                self.timescale,
                timescale,
                Rounding::Nearest,
            );
            i64::try_from(ticks).unwrap_or(0)
        };
        Self {
            timescale,
            began: moved(self.began),
            end: self.end.map(moved),
            base: moved(self.base),
            off: moved(self.off),
            anchored_off: moved(self.anchored_off),
            undo: None,
            dropped: None,
            ..self.clone()
        }
    }
}

/// The track that another one is compared with, as it is when that one's sample arrives.
#[derive(Clone, Copy)]
pub(super) struct Other {
    id: TrackId,
    is_video: bool,
    seen: u64,
    epoch: u32,
    end_us: i128,
    /// Where the track ends on the source's clock.
    source_end_us: i128,
    base: i64,
    timescale: Timescale,
    stepped: Option<(i128, i128)>,
    /// How far behind the one it is compared with it was at most lately.
    late_us: i128,
}

/// The track has media after the source's time `at_us` without a break of its own there.
fn went_on_past(other: &Other, at_us: i128) -> bool {
    other.source_end_us > at_us + APART_US
}

#[derive(Default)]
pub(super) struct ProgramClock {
    tracks: BTreeMap<TrackId, Track>,
    /// What each epoch adds to the source's time of the programme's start, in microseconds.
    epochs: BTreeMap<u32, i128>,
    /// Where on the programme's timeline each epoch began, in microseconds.
    began: BTreeMap<u32, i128>,
    /// The epochs that began behind an outage.
    outages: BTreeSet<u32>,
    opened: u32,
    samples: u64,
}

impl ProgramClock {
    /// Learn the audio and video tracks. One that stays keeps its place; one that comes for the
    /// only one of its kind that left goes on where that one ended.
    pub(super) fn on_tracks(&mut self, specs: &[TrackSpec]) {
        let media = |s: &&TrackSpec| s.config.is_video() || s.config.audio_sample_rate().is_some();
        let mut left = std::mem::take(&mut self.tracks);
        let mut came = Vec::new();
        for spec in specs.iter().filter(media) {
            match left.remove(&spec.track_id) {
                Some(track) if track.is_video == spec.config.is_video() => {
                    let track = track.in_timescale(spec.timescale);
                    self.tracks.insert(spec.track_id, track);
                }
                _ => came.push(spec),
            }
        }
        for spec in &came {
            let is_video = spec.config.is_video();
            let alone = came
                .iter()
                .filter(|s| s.config.is_video() == is_video)
                .count()
                == 1;
            let mut gone = left.values().filter(|t| t.is_video == is_video);
            let track = match (gone.next(), gone.next()) {
                (Some(gone), None) if alone => gone.in_timescale(spec.timescale),
                _ => Track::new(spec.timescale, is_video),
            };
            self.tracks.insert(spec.track_id, track);
        }
        self.forget_epochs();
    }

    /// The source said that its timeline breaks: a step of a track's next sample is no gap.
    pub(super) fn break_reported(&mut self) {
        for track in self.tracks.values_mut() {
            track.reported = true;
        }
    }

    /// The programme drops `sample` of `id`: where the track goes on within what was dropped
    /// without a step, the time of the dropped samples is left out.
    pub(super) fn dropped(&mut self, id: TrackId, sample: &Sample) {
        let Some(track) = self.tracks.get_mut(&id) else {
            return;
        };
        let timing = sample.timing.and_then(|t| Some((t.dts()?, t.duration()?)));
        let Some((at, lasts)) = timing else {
            return;
        };
        let goes_on = |(_, to): &(i64, i64)| track.us(at.saturating_sub(*to)).abs() <= STEP_US;
        let from = track.dropped.filter(goes_on).map_or(at, |(from, _)| from);
        track.dropped = Some((from, at.saturating_add(i64::from(lasts))));
    }

    /// The media clock is taken anew from the last sample of `id`.
    pub(super) fn anchored(&mut self, id: TrackId) {
        if let Some(track) = self.tracks.get_mut(&id) {
            track.anchored_off = track.off;
        }
    }

    /// What to take from the times of a track that has no place of its own (data, subtitles),
    /// counted in `timescale`: it goes with `lead`.
    pub(super) fn shift_with(&self, lead: TrackId, timescale: Timescale) -> i64 {
        let Some(track) = self.tracks.get(&lead).filter(|t| t.end.is_some()) else {
            return 0;
        };
        let off = i128::from(track.off);
        let shift = rescale(off, track.timescale, timescale, Rounding::Nearest);
        i64::try_from(shift).unwrap_or(0)
    }

    /// Where `id` ends on the programme's timeline, in microseconds.
    pub(super) fn end_us(&self, id: TrackId) -> Option<i128> {
        self.tracks.get(&id)?.end_us()
    }

    /// How long before `at`, a time of `id` on the programme's timeline in its ticks, the epoch
    /// that it is on began, in its ticks.
    pub(super) fn behind_break(&self, id: TrackId, at: i64) -> Option<i64> {
        let track = self.tracks.get(&id)?;
        let began_us = self.began.get(&track.epoch)?;
        Some(track.ticks(track.us(at) - began_us, Rounding::Nearest))
    }

    /// Whether `id` went over an outage that `lead` has not come to.
    pub(super) fn is_ahead_of(&self, id: TrackId, lead: Option<TrackId>) -> bool {
        let epoch = |id: TrackId| self.tracks.get(&id).map(|track| track.epoch);
        lead.is_some_and(|lead| epoch(id) != epoch(lead))
    }

    /// A frame of sound that comes with the next one, after a silence, and is stated to last until
    /// that lasts as long as the one before it: the rest is a hole.
    pub(super) fn without_hole(&self, id: TrackId, timing: SampleTiming) -> SampleTiming {
        let sound = self.tracks.get(&id).filter(|t| !t.is_video && t.measured);
        let frame = sound.and_then(|t| {
            let frame = t.end?.saturating_sub(t.began);
            let hole = i64::from(timing.duration()?).saturating_sub(frame);
            u32::try_from(frame).ok().filter(|_| t.us(hole) > STEP_US)
        });
        match frame.and_then(NonZeroU32::new) {
            Some(frame) => timing.with_duration(frame),
            None => timing,
        }
    }

    /// How far beyond the break `sample` of `id` begins, in microseconds, when it goes on where its
    /// track ended before an outage and `lead` is behind that already.
    pub(super) fn past_break_of(
        &self,
        lead: TrackId,
        id: TrackId,
        sample: &Sample,
    ) -> Option<i128> {
        let (own, lead) = (self.tracks.get(&id)?, self.tracks.get(&lead)?);
        let at = sample.timing.and_then(|t| t.dts())?;
        let end = own.dropped.map_or(own.end, |(_, to)| Some(to))?;
        let goes_on = own.us(at.saturating_sub(end)).abs() <= STEP_US;
        let left = goes_on && lead.epoch > own.epoch && self.outages.contains(&lead.epoch);
        let began_us = self.began.get(&lead.epoch).filter(|_| left)?;
        Some(own.us(at.saturating_sub(own.off)) - began_us)
    }

    /// The earliest time of the programme at which one of its tracks goes on, in microseconds.
    pub(super) fn frontier_us(&self) -> Option<i128> {
        self.tracks.values().filter_map(Track::end_us).min()
    }

    /// Where `id` would be on the programme's timeline, in its ticks, if it were as far behind
    /// the track furthest ahead on its epoch as it was at most at any of its samples lately,
    /// when that is more than `more_us` beyond where it is.
    pub(super) fn others_ahead_of(&self, id: TrackId, more_us: i128) -> Option<i64> {
        let own = self.tracks.get(&id)?;
        let ahead_us = self.beside_us(id)?;
        let usual_us = own.window.spans().map(|(low, _)| low).min()?;
        let due_us = ahead_us + usual_us.min(0);
        (own.end_us()? < due_us - more_us).then(|| own.ticks(due_us, Rounding::Floor))
    }

    /// Where the track furthest ahead on the epoch of `id`, other than `id`, is on the
    /// programme's timeline, in microseconds.
    pub(super) fn beside_us(&self, id: TrackId) -> Option<i128> {
        self.furthest_beside(id)?.end_us()
    }

    fn furthest_beside(&self, id: TrackId) -> Option<&Track> {
        let own = self.tracks.get(&id)?;
        let others = self.tracks.iter().filter(|(other, _)| **other != id);
        let beside = others.filter(|(_, t)| t.epoch == own.epoch && t.end.is_some());
        beside.max_by_key(|(_, t)| t.end_us()).map(|(_, t)| t)
    }

    /// The track that `id` is compared with: one of the other kind, else of its own; among them
    /// the one that had a sample last.
    pub(super) fn other(&self, id: TrackId) -> Option<Other> {
        let is_video = self.tracks.get(&id)?.is_video;
        self.others(id)
            .max_by_key(|other| (other.is_video != is_video, other.seen))
    }

    /// The tracks other than `id` that have started.
    fn others(&self, id: TrackId) -> impl Iterator<Item = Other> {
        let others = self.tracks.iter().filter(move |(other, _)| **other != id);
        others.filter_map(|(id, track)| {
            let end = track.end?;
            Some(Other {
                id: *id,
                is_video: track.is_video,
                seen: track.seen,
                epoch: track.epoch,
                source_end_us: track.us(end),
                end_us: track.plain_us(end),
                base: track.base,
                timescale: track.timescale,
                stepped: track.stepped,
                late_us: {
                    let lows = track.window.spans().map(|(low, _)| low);
                    -lows.min().unwrap_or(0).min(0)
                },
            })
        })
    }

    fn shift_us(&self, epoch: u32) -> i128 {
        self.epochs.get(&epoch).copied().unwrap_or(0)
    }

    fn forget_epochs(&mut self) {
        let held = |t: &Track| [Some(t.epoch), t.undo.map(|u| u.epoch)];
        let held: Vec<u32> = self.tracks.values().flat_map(held).flatten().collect();
        let awaited = self.tracks.values().any(|t| t.end.is_none());
        let kept = if awaited { KEPT_EPOCHS } else { 0 };
        let oldest_kept = self.epochs.keys().rev().take(kept).min().copied();
        let stays = |epoch: &u32| held.contains(epoch) || oldest_kept.is_some_and(|k| *epoch >= k);
        self.epochs.retain(|epoch, _| stays(epoch));
        self.began.retain(|epoch, _| stays(epoch));
        self.outages.retain(stays);
    }

    /// Where `sample` of `id` goes. `None` for a track that has no place of its own. `jump` is
    /// what the programme's jump rule says of the sample, which decides for a track that has no
    /// other to be compared with.
    pub(super) fn before(
        &mut self,
        id: TrackId,
        sample: &Sample,
        held: u32,
        jump: bool,
        silence: Silence,
    ) -> Option<Placed> {
        let mut track = self.tracks.get(&id)?.clone();
        let mut gap = None;
        let mut stepped = false;
        let mut follows = false;
        let mut missing_us = None;
        let Some(at) = sample.timing.and_then(|t| t.dts()) else {
            let shift = track.off;
            return Some(Placed {
                shift,
                gap,
                stepped,
                follows,
                missing_us,
            });
        };
        let lasts = sample.timing.and_then(|t| t.duration()).unwrap_or(0) - held;
        let other = self.other(id);
        match track.end {
            None => self.start(&mut track, at, other),
            Some(end) if track.measured => {
                // The track went on where the first of the dropped samples before this one was.
                let run = |(from, to): &(i64, i64)| {
                    *from <= at && track.us(at.saturating_sub(*to)) <= STEP_US
                };
                let went_on = track.dropped.filter(run).map_or(at, |(from, _)| from);
                let lost = at.saturating_sub(went_on);
                let (at, whole) = (went_on, at);
                let step = at.saturating_sub(end);
                if track.us(step).abs() <= STEP_US {
                    track.off = track.off.saturating_add(lost);
                    gap = self.settle(&mut track, whole, other);
                    let since_us = track.plain_us(track.began);
                    let whole_us = track.us(whole);
                    let has_it = |o: &Other| {
                        o.epoch == track.epoch
                            && o.source_end_us >= whole_us
                            && o.stepped.is_none_or(|(from_us, _)| from_us < since_us)
                    };
                    follows = other.is_some_and(|o| has_it(&o));
                } else {
                    let alone = other.is_none() && step > 0 && !jump && !track.reported;
                    let was = (track.plain_us(end), track.us(step));
                    let on = track.epoch;
                    if alone {
                        track.off = track.off.saturating_add(step);
                    } else {
                        let step_us = track.us(step);
                        let outage = step > 0 && silence.may_hide(step_us);
                        missing_us = outage.then_some(step_us);
                        let beside = missing_us.and_then(|_| self.furthest_beside(id)).cloned();
                        let opened = self.opened;
                        self.step(id, &mut track, end, step, other);
                        if missing_us.is_some() && self.opened != opened {
                            self.outages.insert(track.epoch);
                            gap = beside.and_then(|b| self.go_on_behind(&mut track, at, &b));
                        }
                        if track.epoch == on {
                            missing_us = None;
                        }
                    }
                    if step > 0 {
                        track.stepped = Some(was);
                    }
                    track.off = track.off.saturating_add(lost);
                    if track.held && !alone && track.epoch == on {
                        gap = self.leave_out(&mut track);
                    }
                    stepped = gap.is_none() || track.epoch != on;
                }
            }
            Some(_) => {}
        }
        track.reported = false;
        track.dropped = None;
        track.measured = lasts > 0;
        track.held = held > 0;
        track.began = at;
        track.end = Some(at.saturating_add(i64::from(lasts)));
        self.samples = self.samples.saturating_add(1);
        track.seen = self.samples;
        let dev_us = track.served_us() - self.shift_us(track.epoch);
        if let Some(other) = other.filter(|o| o.epoch == track.epoch && dev_us.abs() <= STEP_US) {
            let now_us = track.us(at.saturating_sub(track.off));
            track
                .window
                .observe(track.plain_us(at) - other.end_us, now_us);
        }
        let shift = track.off;
        self.tracks.insert(id, track);
        self.forget_epochs();
        Some(Placed {
            shift,
            gap,
            stepped,
            follows,
            missing_us,
        })
    }

    /// A step of `track` opened an epoch after an outage, before which `beside` had samples that
    /// begin past its end: up to there it was this track alone that had none.
    fn go_on_behind(&mut self, track: &mut Track, at: i64, beside: &Track) -> Option<Gap> {
        let goes_on = |track: &Track| track.us(at.saturating_sub(track.off));
        let began_us = beside.us(beside.began.saturating_sub(beside.off));
        if began_us < goes_on(track) {
            return None;
        }
        let ticks = track.ticks(beside.end_us()? - goes_on(track), Rounding::Floor);
        let gap = track.leave(ticks);
        self.epochs.insert(track.epoch, track.served_us());
        self.began.insert(track.epoch, goes_on(track));
        Some(gap)
    }

    /// The first sample of a track: as far from the other one as in the source.
    fn start(&mut self, track: &mut Track, at: i64, other: Option<Other>) {
        let newest = self.epochs.keys().next_back().copied().unwrap_or(0);
        track.epoch = other.map_or(newest, |o| o.epoch);
        let at_us = track.us(at);
        let base_us = other.map(|o| {
            let base = rescale(
                i128::from(o.base),
                o.timescale,
                Timescale::MICROS,
                Rounding::Nearest,
            );
            let lead_us = at_us - base - o.end_us;
            // Further from the other track than a source is fetched ahead: the two are not on one
            // clock, and the track starts where the other one is.
            if let Some(epoch) = self.epoch_of(at_us - base) {
                track.epoch = epoch;
                base
            } else if lead_us.abs() > WINDOW_US {
                at_us - o.end_us
            } else {
                base
            }
        });
        let shift = track.ticks(self.shift_us(track.epoch), Rounding::Nearest);
        track.base = match base_us {
            Some(base_us) => track.ticks(base_us, Rounding::Nearest),
            None => at.saturating_sub(shift),
        };
        track.off = track.base.saturating_add(shift);
        self.epochs.entry(track.epoch).or_insert(0);
        track.anchored_off = track.off;
    }

    /// The epoch of a first sample `plain_us` after the programme's start on the source's clock:
    /// the newest one that holds that time on the programme's timeline.
    fn epoch_of(&self, plain_us: i128) -> Option<u32> {
        let reached = |epoch: u32| {
            let on = self.tracks.values().filter(|t| t.epoch == epoch);
            let ends = on.filter_map(|t| Some(t.plain_us(t.end?) - self.shift_us(epoch)));
            ends.max()
        };
        let ended = |epoch: u32| {
            let next = self.began.range(epoch.saturating_add(1)..).next();
            let began = self.began.get(&epoch).copied().unwrap_or(0);
            reached(epoch)
                .or(next.map(|(_, began)| *began))
                .unwrap_or(began)
        };
        let holds = |epoch: &u32| {
            let at_us = plain_us - self.shift_us(*epoch);
            let began = self.began.get(epoch).copied().unwrap_or(0);
            (began - APART_US..=ended(*epoch) + APART_US).contains(&at_us)
        };
        let mut epochs = self.epochs.keys().rev().copied();
        epochs.find(holds)
    }

    /// A track of the same epoch, other than `other`, that has media where `track` steps to.
    fn ahead(&self, id: TrackId, track: &Track, at: i64, other: Option<Other>) -> Option<Other> {
        let to_us = track.plain_us(at);
        self.others(id).find(|o| {
            o.epoch == track.epoch
                && other.is_none_or(|other| other.id != o.id)
                && (-APART_US..=WINDOW_US).contains(&(o.end_us + o.late_us - to_us))
        })
    }

    /// A step: the track goes on where it ended, beside the other one on that one's epoch or as
    /// the first on a new one.
    fn step(&mut self, id: TrackId, track: &mut Track, end: i64, step: i64, other: Option<Other>) {
        let at = end.saturating_add(step);
        let ahead = self.ahead(id, track, at, other).filter(|_| step > 0);
        track.off = track.off.saturating_add(step);
        track.undo = None;
        let alone = other.is_none();
        let beside = |o: &Other| {
            let lead_us = track.plain_us(at) - o.end_us;
            step > 0 && lead_us >= -APART_US && track.window.reached(lead_us)
        };
        let gone = self
            .others(id)
            .find(|o| o.epoch != track.epoch && beside(o));
        let other = ahead.or(gone).or(other);
        let (from_us, by_us) = (track.plain_us(end), track.us(step));
        // The other track took the same step at the same place: this one does as that one did.
        let same = |o: &Other| {
            o.stepped.is_some_and(|(from, by)| {
                (from - from_us).abs() <= APART_US && (by - by_us).abs() <= STEP_US
            })
        };
        let near = |o: &Other| {
            let lead_us = track.plain_us(at) - o.end_us;
            if step > 0 {
                ahead.is_some() || same(o) || track.window.reached(lead_us)
            } else {
                track.window.holds(lead_us)
            }
        };
        let stays = |o: &Other| o.epoch == track.epoch;
        let reported_at_us = track.reported.then(|| track.us(end));
        let broke = |o: &Other| reported_at_us.is_some_and(|at_us| !went_on_past(o, at_us));
        let no_gap = |o: &Other| step < 0 || broke(o);
        let served_us = track.served_us();
        let follows =
            |o: &Other| !stays(o) && (served_us - self.shift_us(o.epoch)).abs() <= STEP_US;
        if let Some(other) = other.filter(|o| follows(o) || (near(o) && !(stays(o) && no_gap(o)))) {
            track.epoch = other.epoch;
            // Tracks rarely jump by the same to a sample: what is within a step is where the
            // track is on this epoch, and is not carried from one epoch to the next. Behind an
            // outage the source has them as far apart as before.
            let dev_us = track.served_us() - self.shift_us(track.epoch);
            if dev_us.abs() <= STEP_US && !self.outages.contains(&track.epoch) {
                track.stay(dev_us);
            }
            return;
        }
        if let Some(other) = other.filter(|_| step > 0) {
            track.undo = Some(Undo {
                epoch: other.epoch,
                reported_at_us,
            });
        } else if alone && step > 0 {
            track.undo = Some(Undo {
                epoch: track.epoch,
                reported_at_us: Some(track.us(end)),
            });
        }
        self.opened = self.opened.saturating_add(1);
        track.epoch = self.opened;
        self.epochs.insert(track.epoch, track.served_us());
        let began_us = track.us(at.saturating_sub(track.off));
        self.began.insert(track.epoch, began_us);
    }

    /// A sample that goes on without a step: the track takes its place on its epoch.
    fn settle(&mut self, track: &mut Track, at: i64, other: Option<Other>) -> Option<Gap> {
        if let Some(undo) = track.undo {
            let stays = other.filter(|o| o.epoch == undo.epoch);
            let reached = |o: &Other| match undo.reported_at_us {
                Some(at_us) => went_on_past(o, at_us),
                None => track.window.reached(track.plain_us(at) - o.end_us),
            };
            if stays.is_none() {
                if other.is_some() {
                    track.undo = None;
                }
            } else if stays.is_some_and(|o| reached(&o)) {
                // What started on the epoch that the step opened was put beside this track.
                let left = track.epoch;
                let beside = self.tracks.values_mut().filter(|t| t.epoch == left);
                beside.for_each(|t| t.epoch = undo.epoch);
                track.epoch = undo.epoch;
                track.undo = None;
            }
        }
        let dev_us = track.served_us() - self.shift_us(track.epoch);
        if dev_us < -STEP_US {
            self.epochs.insert(track.epoch, track.served_us());
            return None;
        }
        self.leave_out(track)
    }

    /// The time the track is before its place on its epoch.
    fn leave_out(&mut self, track: &mut Track) -> Option<Gap> {
        let dev_us = track.served_us() - self.shift_us(track.epoch);
        let ticks = track.ticks(dev_us, Rounding::Floor);
        if ticks <= 0 {
            return None;
        }
        Some(track.leave(ticks))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::segmenter::program::tests::segmenter_tests::{aac_track_spec, track_spec};

    const VIDEO: u32 = 1;
    const AUDIO: u32 = 2;

    struct Rig {
        clock: ProgramClock,
        specs: Vec<TrackSpec>,
        /// Where each track's last sample went on the programme's timeline, in milliseconds.
        placed: BTreeMap<u32, i64>,
        jump: bool,
    }

    impl Rig {
        fn new() -> Self {
            let specs = vec![
                track_spec(TrackId::new(VIDEO)),
                aac_track_spec(TrackId::new(AUDIO)),
            ];
            let mut clock = ProgramClock::default();
            clock.on_tracks(&specs);
            Self {
                clock,
                specs,
                placed: BTreeMap::new(),
                jump: false,
            }
        }

        /// Both tracks have played ten seconds.
        fn playing() -> Self {
            let mut rig = Self::new();
            for at in 0..100 {
                for id in [VIDEO, AUDIO] {
                    assert_eq!(rig.at(id, at), 0, "track {id} at {at}");
                }
            }
            rig
        }

        fn scale(&self, id: u32) -> i64 {
            let spec = self.specs.iter().find(|s| s.track_id == TrackId::new(id));
            i64::from(spec.expect("the track").timescale.get())
        }

        /// A sample of a tenth of a second at `at` tenths: the time left out before it, in
        /// milliseconds.
        fn at(&mut self, id: u32, at: i32) -> i64 {
            let scale = self.scale(id);
            let dts = i64::from(at) * scale / 10;
            let lasts = u32::try_from(scale / 10).ok();
            let sample = Sample::new(vec![0], Some(dts), Some(dts), lasts, true).expect("timing");
            let placed = self
                .clock
                .before(TrackId::new(id), &sample, 0, self.jump, Silence::default())
                .expect("a place");
            assert!(!(placed.stepped && placed.gap.is_some()));
            self.placed.insert(id, (dts - placed.shift) * 1_000 / scale);
            placed.gap.map_or(0, |gap| gap.ticks * 1_000 / scale)
        }

        fn one(&mut self, id: u32, tenths: std::ops::Range<i32>) -> Vec<(i32, i64)> {
            let gaps = tenths.map(|at| (at, self.at(id, at)));
            gaps.filter(|(_, gap)| *gap != 0).collect()
        }

        /// How much later than the video the audio is placed, both at their last samples.
        fn apart_ms(&self) -> i64 {
            self.placed[&AUDIO] - self.placed[&VIDEO]
        }
    }

    #[test]
    fn a_gap_is_known_at_the_second_sample_after_it() {
        for (lost, kept) in [(VIDEO, AUDIO), (AUDIO, VIDEO)] {
            let mut rig = Rig::playing();
            assert!(rig.one(kept, 100..200).is_empty());
            assert_eq!(rig.one(lost, 180..200), [(181, 8_000)], "{lost}");
            assert_eq!(rig.apart_ms(), 0);
        }
    }

    #[test]
    fn a_jump_of_both_tracks_takes_no_time_whichever_takes_it_first() {
        for by in [15, 300, 36_000, -50, -36_000] {
            for late in [-30, 0, 30] {
                let mut rig = Rig::playing();
                let mut arrivals: Vec<(i32, u32, i32)> = Vec::new();
                for at in 100..300 {
                    let stamp = if at < 200 { at } else { at + by };
                    arrivals.push((at, VIDEO, stamp));
                    arrivals.push((at + late, AUDIO, stamp));
                }
                arrivals.sort_unstable();
                for (_, id, at) in arrivals {
                    assert_eq!(rig.at(id, at), 0, "{by} {late} {id} {at}");
                }
            }
        }
    }

    /// What one track lost more than the other in an outage is left out in that one, whichever
    /// comes back first.
    #[test]
    fn an_outage_of_both_tracks_of_different_length() {
        let mut rig = Rig::playing();
        assert!(rig.one(AUDIO, 130..300).is_empty());
        assert_eq!(rig.one(VIDEO, 200..260), [(201, 7_000)]);
        assert_eq!(rig.apart_ms(), 4_000);

        let mut rig = Rig::playing();
        assert!(rig.one(VIDEO, 200..260).is_empty());
        assert_eq!(rig.one(AUDIO, 130..150), []);
        assert_eq!(rig.one(VIDEO, 260..262), [(260, 7_000)]);
        assert_eq!(rig.at(AUDIO, 150), 0);
        assert_eq!(rig.apart_ms(), -11_100);
    }

    #[test]
    fn one_wrong_time_stamp_leaves_nothing_out() {
        for by in [3, 80, 1_500, -20] {
            for id in [VIDEO, AUDIO] {
                let mut rig = Rig::playing();
                for at in 100..300 {
                    for track in [VIDEO, AUDIO] {
                        let wrong = track == id && at == 150;
                        let stamp = at + if wrong { by } else { 0 };
                        assert_eq!(rig.at(track, stamp), 0, "{by} {id} {at}");
                    }
                }
                assert_eq!(rig.apart_ms(), 0);
            }
        }
    }

    #[test]
    fn a_step_the_source_reported_is_no_gap() {
        let mut rig = Rig::playing();
        rig.clock.break_reported();
        assert!(rig.one(VIDEO, 103..150).is_empty());
        assert!(rig.one(AUDIO, 103..150).is_empty());
        assert_eq!(rig.apart_ms(), 0);
    }

    /// The other track was not there yet when the track came back, so the step looked like the
    /// source's: it is taken back when the other one gets there without a step.
    #[test]
    fn a_gap_taken_for_a_jump_is_left_out_when_the_other_track_gets_there() {
        let mut rig = Rig::playing();
        assert!(rig.one(VIDEO, 150..170).is_empty());
        assert!(rig.one(AUDIO, 100..168).is_empty());
        assert_eq!(rig.one(VIDEO, 170..175), [(170, 5_000)]);
        assert!(rig.one(AUDIO, 168..175).is_empty());
        assert_eq!(rig.apart_ms(), 0);
    }

    /// Nothing says whether a track alone lost media or its source jumped, but the programme's
    /// jump rule.
    #[test]
    fn a_track_alone_leaves_out_a_step_that_is_no_jump() {
        for (jump, gap_ms) in [(false, 3_000), (true, 0)] {
            let mut rig = Rig::new();
            rig.specs.truncate(1);
            rig.clock.on_tracks(&rig.specs);
            assert!(rig.one(VIDEO, 0..100).is_empty());
            rig.jump = jump;
            assert_eq!(rig.at(VIDEO, 130), 0);
            rig.jump = false;
            assert_eq!(rig.at(VIDEO, 131), gap_ms);
            assert!(rig.one(VIDEO, 132..140).is_empty());
            assert_eq!(rig.placed[&VIDEO], 10_900 + gap_ms);
        }
    }

    /// A source that starts again and again, its audio a little longer than its video each time:
    /// neither track leaves anything out for it.
    #[test]
    fn tracks_that_step_by_nearly_the_same_leave_nothing_out_however_often() {
        let mut rig = Rig::playing();
        for turn in 0..8 {
            assert_eq!(rig.at(AUDIO, 100), 0, "{turn}");
            for at in 0..100 {
                for id in [VIDEO, AUDIO] {
                    assert_eq!(rig.at(id, at), 0, "{turn} {id} {at}");
                }
            }
        }
    }

    #[test]
    fn a_track_that_replaces_another_goes_on_where_that_one_ended() {
        const NEW_AUDIO: u32 = 7;
        let mut rig = Rig::playing();
        assert!(rig.one(AUDIO, 100..150).is_empty());
        rig.specs[1] = aac_track_spec(TrackId::new(NEW_AUDIO));
        rig.clock.on_tracks(&rig.specs);
        assert!(rig.one(NEW_AUDIO, 150..180).is_empty());
        assert_eq!(rig.one(VIDEO, 170..180), [(171, 7_000)]);
        assert_eq!(rig.placed[&NEW_AUDIO], rig.placed[&VIDEO]);
    }

    #[test]
    fn a_track_that_joins_is_as_far_from_the_others_as_in_the_source() {
        const JOINS: u32 = 7;
        let mut rig = Rig::playing();
        rig.specs.push(aac_track_spec(TrackId::new(JOINS)));
        rig.clock.on_tracks(&rig.specs);
        assert_eq!(rig.at(JOINS, 130), 0);
        assert_eq!(rig.at(VIDEO, 100), 0);
        assert_eq!(rig.placed[&JOINS] - rig.placed[&VIDEO], 3_000);
    }

    #[test]
    fn samples_are_stamped_on_a_timeline_that_does_not_jump() {
        let mut rig = Rig::playing();
        rig.one(VIDEO, 5_100..5_200);
        assert_eq!(rig.placed[&VIDEO], 19_900);
        rig.one(AUDIO, 5_100..5_200);
        assert_eq!(rig.apart_ms(), 0);
        let shift = rig.clock.shift_with(TrackId::new(VIDEO), Timescale::MICROS);
        assert_eq!(shift, 500_000_000);
    }

    const SECOND_VIDEO: u32 = 3;
    const SECOND_AUDIO: u32 = 7;

    impl Rig {
        fn with_a_second_audio(mut self) -> Self {
            self.specs.push(aac_track_spec(TrackId::new(SECOND_AUDIO)));
            self.clock.on_tracks(&self.specs);
            self
        }

        /// The programme drops the samples of `id` at `tenths`.
        fn drop(&mut self, id: u32, tenths: std::ops::Range<i32>) {
            let scale = self.scale(id);
            for at in tenths {
                let dts = i64::from(at) * scale / 10;
                let lasts = u32::try_from(scale / 10).ok();
                let sample =
                    Sample::new(vec![0], Some(dts), Some(dts), lasts, true).expect("timing");
                self.clock.dropped(TrackId::new(id), &sample);
            }
        }

        fn with_a_second_video(mut self) -> Self {
            self.specs.push(track_spec(TrackId::new(SECOND_VIDEO)));
            self.clock.on_tracks(&self.specs);
            self
        }
    }

    /// The video has stepped before the audio's first sample comes, which is from before the
    /// step: the audio starts on the epoch that its time is on, and follows.
    #[test]
    fn a_first_sample_from_before_a_step_is_placed_before_it() {
        for by in [30, 36_000, -100, -954_437] {
            let mut rig = Rig::new();
            rig.jump = true;
            rig.one(VIDEO, 1_000_000..1_000_020);
            rig.one(VIDEO, 1_000_020 + by..1_000_060 + by);
            rig.jump = false;
            assert_eq!(rig.at(AUDIO, 1_000_000), 0);
            assert_eq!(rig.placed[&AUDIO], 0, "{by}");
            rig.one(AUDIO, 1_000_001..1_000_020);
            assert!(rig.one(AUDIO, 1_000_020 + by..1_000_060 + by).is_empty());
            assert_eq!(rig.apart_ms(), 0, "{by}");
        }
    }

    /// A step that a track took for a jump while it was alone is a gap when the track that
    /// starts later has media for that time.
    #[test]
    fn a_step_taken_alone_is_left_out_when_another_track_has_media_for_it() {
        let mut rig = Rig::new();
        rig.jump = true;
        rig.one(VIDEO, 1_000..1_020);
        rig.one(VIDEO, 1_100..1_160);
        rig.jump = false;
        assert!(rig.one(AUDIO, 1_000..1_160).is_empty());
        assert_eq!(rig.one(VIDEO, 1_160..1_163), [(1_160, 8_000)]);
        assert_eq!(rig.apart_ms(), -300);
    }

    /// A step that the source reported is taken back when a track goes on past it, whichever
    /// of two the stepping track is compared with by then.
    #[test]
    fn a_reported_step_is_taken_back_beside_two_other_tracks() {
        let mut rig = Rig::playing().with_a_second_audio();
        for at in 100..110 {
            for id in [VIDEO, SECOND_AUDIO, AUDIO] {
                assert_eq!(rig.at(id, at), 0, "{id} {at}");
            }
        }
        rig.clock.break_reported();
        assert_eq!(rig.at(VIDEO, 112), 0);
        for at in 110..117 {
            for id in [AUDIO, SECOND_AUDIO] {
                assert_eq!(rig.at(id, at), 0, "{id} {at}");
            }
        }
        assert_eq!(rig.one(VIDEO, 113..117), [(113, 200)]);
        assert_eq!(rig.apart_ms(), 0);
    }

    /// Samples that the programme dropped are no step of the source, however late the other
    /// track is.
    #[test]
    fn the_time_of_dropped_samples_is_left_out_at_once() {
        let mut rig = Rig::playing();
        assert!(rig.one(VIDEO, 100..125).is_empty());
        rig.drop(VIDEO, 125..130);
        assert_eq!(rig.one(VIDEO, 130..140), [(130, 500)]);
        assert!(rig.one(AUDIO, 100..140).is_empty());
        assert_eq!(rig.apart_ms(), 0);
    }

    /// The source jumped before the samples that the programme dropped: the jump is taken as
    /// one, and only the dropped time is left out.
    #[test]
    fn a_jump_before_dropped_samples_is_still_a_jump() {
        let mut rig = Rig::playing();
        rig.drop(VIDEO, 400..405);
        assert_eq!(rig.one(VIDEO, 405..420), [(406, 500)]);
        assert!(rig.one(AUDIO, 400..420).is_empty());
        assert_eq!(rig.apart_ms(), 0);
        assert_eq!(rig.placed[&AUDIO], 11_900);
    }

    /// The other track was fetched ahead and is past the place a track steps to: it has media
    /// for the time stepped over, however far behind the track usually is.
    #[test]
    fn a_step_to_where_the_other_track_already_is_is_a_gap() {
        let mut rig = Rig::new();
        assert!(rig.one(VIDEO, 0..60).is_empty());
        assert!(rig.one(AUDIO, 0..20).is_empty());
        assert_eq!(rig.one(AUDIO, 40..60), [(41, 2_000)]);
        assert_eq!(rig.apart_ms(), 0);
    }

    /// A track that takes the step another one took at the same place does with it as that one.
    #[test]
    fn the_same_step_at_the_same_place_is_taken_the_same_way() {
        let mut rig = Rig::new();
        rig.one(VIDEO, 1_000..1_020);
        assert_eq!(rig.one(VIDEO, 1_050..1_090), [(1_051, 3_000)]);
        rig.one(AUDIO, 1_000..1_020);
        assert_eq!(rig.one(AUDIO, 1_050..1_090), [(1_051, 3_000)]);
        assert_eq!(rig.apart_ms(), 0);
    }

    /// A track whose first sample is from after a jump that only one of the others has taken.
    #[test]
    fn a_track_that_joins_at_a_jump_is_beside_the_others() {
        for audio_behind in [0, 7] {
            let mut rig = Rig::playing().with_a_second_video();
            let (before, after) = (100 + audio_behind, 130 + audio_behind);
            rig.one(VIDEO, 100..before);
            rig.at(VIDEO, after);
            rig.at(SECOND_VIDEO, after);
            rig.one(VIDEO, after + 1..after + 10);
            rig.one(SECOND_VIDEO, after + 1..after + 10);
            rig.one(AUDIO, 100..before);
            rig.one(AUDIO, after..after + 10);
            assert_eq!(rig.apart_ms(), 0, "{audio_behind}");
            assert_eq!(
                rig.placed[&SECOND_VIDEO], rig.placed[&VIDEO],
                "{audio_behind}"
            );
        }
    }

    /// A track that starts beside one that has stepped goes back with it when the step is a gap.
    #[test]
    fn a_track_that_joins_in_a_gap_of_another_is_beside_the_others() {
        let mut rig = Rig::playing().with_a_second_video();
        rig.at(VIDEO, 120);
        rig.at(SECOND_VIDEO, 120);
        assert!(rig.one(AUDIO, 100..125).is_empty());
        assert_eq!(rig.one(VIDEO, 121..125), [(121, 2_000)]);
        assert_eq!(rig.one(SECOND_VIDEO, 121..125), [(121, 2_000)]);
        assert_eq!(rig.apart_ms(), 0);
        assert_eq!(rig.placed[&SECOND_VIDEO], rig.placed[&VIDEO]);
    }

    /// Both tracks lose time, the audio less, and the audio comes late and all at once: what the
    /// video lost more is left out in it when the audio gets there.
    #[test]
    fn an_outage_of_different_length_with_the_shorter_one_delivered_late() {
        let mut rig = Rig::playing();
        assert!(rig.one(AUDIO, 120..160).is_empty());
        assert!(rig.one(VIDEO, 180..185).is_empty());
        assert!(rig.one(AUDIO, 160..200).is_empty());
        assert_eq!(rig.one(VIDEO, 185..200), [(185, 6_000)]);
        assert_eq!(rig.apart_ms(), 0);
    }
}
