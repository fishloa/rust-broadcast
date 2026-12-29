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
//! that one is on, the first on a new timeline, or, after two seconds beside the other track that
//! never stepped, back on the one it left. A timeline (an epoch) says where each track is in its
//! place, whichever way the track came there, so two tracks that end on one epoch are in step. A
//! track that is before its place leaves the difference out ([`Gap`]) at its next sample that goes
//! on without a step: one wrong time stamp steps back first and leaves nothing out.

use std::collections::BTreeMap;

use broadcast_core::ids::TrackId;
use broadcast_core::timescale::{Rounding, Timescale, rescale};
use transmux::pipeline::{Sample, TrackSpec};

/// A larger distance between where a sample ends and the next one starts is a step; a smaller one is
/// jitter or the rounding of a container's times.
const STEP_US: i128 = 100_000;
/// How much further from the other track than it was lately a track may be and still be beside it:
/// time stamps that jitter reach as far.
const APART_US: i128 = 400_000;
/// How long a track that stepped alone goes on beside the other one before it is put back.
const SURE_US: i128 = 2_000_000;
/// For how long the distances between two tracks are kept, at least: longer than the pieces a
/// source is fetched in.
const WINDOW_US: i128 = 10_000_000;

/// Time that a track leaves out before its next sample.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Gap {
    pub(super) ticks: i64,
    /// How much later the source's time is served than when the media clock was last taken from
    /// the track ([`ProgramClock::anchored`]).
    pub(super) past_anchor: i64,
}

/// Where a sample goes on the programme's timeline.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Placed {
    /// What to take from the sample's times, in ticks of the track.
    pub(super) shift: i64,
    pub(super) gap: Option<Gap>,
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

    fn holds(&self, lead_us: i128) -> bool {
        let newer = self.newer.map(|(_, low, high)| (low, high));
        let mut spans = newer.into_iter().chain(self.older);
        spans.any(|(low, high)| (low - APART_US..=high + APART_US).contains(&lead_us))
    }
}

/// A step forward that opened an epoch while the other track stayed: taken back when that one
/// never follows.
#[derive(Clone, Copy)]
struct Undo {
    epoch: u32,
    other: TrackId,
    since: i64,
    other_end: i64,
}

#[derive(Clone)]
struct Track {
    timescale: Timescale,
    is_video: bool,
    /// Starts as far from the other tracks as the source has it, and not together with them.
    beside: bool,
    /// Where the last sample ends on the source's timeline; `None` before the first.
    end: Option<i64>,
    /// Whether the last sample states a duration.
    measured: bool,
    /// The source's time of the programme's start on the first epoch.
    base: i64,
    /// The source's time of the programme's start as the track is served.
    off: i64,
    epoch: u32,
    window: Window,
    undo: Option<Undo>,
    /// The source said that its timeline breaks before the next sample.
    reported: bool,
    /// `off` when the media clock was last taken from the track.
    anchored_off: i64,
    /// How much later the track is in the source than the programme's first sample, less how
    /// much later it is served: a segmenter puts the first samples of its tracks together.
    early_us: i128,
    /// When the track last had a sample, counted in samples of the programme.
    seen: u64,
}

impl Track {
    fn new(timescale: Timescale, is_video: bool, beside: bool) -> Self {
        Self {
            timescale,
            is_video,
            beside,
            end: None,
            measured: false,
            base: 0,
            off: 0,
            epoch: 0,
            window: Window::default(),
            undo: None,
            reported: false,
            anchored_off: 0,
            early_us: 0,
            seen: 0,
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

    /// The epoch shift under which the track is served where it is.
    fn served_us(&self) -> i128 {
        self.plain_us(self.off)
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
            end: self.end.map(moved),
            base: moved(self.base),
            off: moved(self.off),
            anchored_off: moved(self.anchored_off),
            undo: None,
            ..self.clone()
        }
    }
}

/// The track that another one is compared with, as it is when that one's sample arrives.
#[derive(Clone, Copy)]
struct Other {
    id: TrackId,
    epoch: u32,
    end: i64,
    end_us: i128,
    base: i64,
    timescale: Timescale,
    early_us: i128,
}

#[derive(Default)]
pub(super) struct ProgramClock {
    tracks: BTreeMap<TrackId, Track>,
    /// What each epoch adds to the source's time of the programme's start, in microseconds.
    epochs: BTreeMap<u32, i128>,
    opened: u32,
    samples: u64,
}

impl ProgramClock {
    /// Learn the audio and video tracks. One that stays keeps its place; one that comes for the
    /// only one of its kind that left goes on where that one ended. `together` names the tracks
    /// whose first samples a segmenter puts together, which holds before the programme's first
    /// sample only.
    pub(super) fn on_tracks(&mut self, specs: &[TrackSpec], together: &dyn Fn(TrackId) -> bool) {
        let fresh = self.samples == 0;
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
                _ => Track::new(
                    spec.timescale,
                    is_video,
                    !(fresh && together(spec.track_id)),
                ),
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

    /// The earliest time of the programme at which one of its tracks goes on, in microseconds.
    pub(super) fn frontier_us(&self) -> Option<i128> {
        let ends = self.tracks.values().filter_map(|t| Some((t, t.end?)));
        ends.map(|(t, end)| t.us(end.saturating_sub(t.off))).min()
    }

    /// The track that `id` is compared with: one of the other kind, else of its own; among them
    /// the one that had a sample last.
    fn other(&self, id: TrackId) -> Option<Other> {
        let own = self.tracks.get(&id)?;
        let others = self.tracks.iter().filter(|(other, _)| **other != id);
        let started = others.filter_map(|(other, t)| Some((*other, t, t.end?)));
        let (id, track, end) =
            started.max_by_key(|(_, t, _)| (t.is_video != own.is_video, t.seen))?;
        Some(Other {
            id,
            epoch: track.epoch,
            end,
            end_us: track.plain_us(end),
            base: track.base,
            timescale: track.timescale,
            early_us: track.early_us,
        })
    }

    fn shift_us(&self, epoch: u32) -> i128 {
        self.epochs.get(&epoch).copied().unwrap_or(0)
    }

    fn forget_epochs(&mut self) {
        let held = |t: &Track| [Some(t.epoch), t.undo.map(|u| u.epoch)];
        let held: Vec<u32> = self.tracks.values().flat_map(held).flatten().collect();
        self.epochs.retain(|epoch, _| held.contains(epoch));
    }

    /// Where `sample` of `id` goes. `None` for a track that has no place of its own.
    pub(super) fn before(&mut self, id: TrackId, sample: &Sample) -> Option<Placed> {
        let mut track = self.tracks.get(&id)?.clone();
        let mut gap = None;
        let Some(at) = sample.timing.and_then(|t| t.dts()) else {
            let shift = track.off;
            return Some(Placed { shift, gap });
        };
        let lasts = sample.timing.and_then(|t| t.duration()).unwrap_or(0);
        let other = self.other(id);
        match track.end {
            None => self.start(&mut track, at, other),
            Some(end) if track.measured => {
                let step = at.saturating_sub(end);
                if track.us(step).abs() <= STEP_US {
                    gap = self.settle(&mut track, at, other);
                } else {
                    self.step(&mut track, at, step, other);
                }
            }
            Some(_) => {}
        }
        track.reported = false;
        track.measured = lasts > 0;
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
        Some(Placed { shift, gap })
    }

    /// The first sample of a track: as far from the other one as in the source, or where a
    /// segmenter puts it.
    fn start(&mut self, track: &mut Track, at: i64, other: Option<Other>) {
        let newest = self.epochs.keys().next_back().copied().unwrap_or(0);
        track.epoch = other.map_or(newest, |o| o.epoch);
        let shift = track.ticks(self.shift_us(track.epoch), Rounding::Nearest);
        match other.filter(|_| track.beside) {
            Some(other) => {
                let base = i128::from(other.base);
                let base = rescale(base, other.timescale, track.timescale, Rounding::Nearest);
                track.base = i64::try_from(base).unwrap_or(0);
                track.off = track.base.saturating_add(shift);
                track.early_us = other.early_us;
            }
            None => {
                track.off = at;
                track.base = track.off.saturating_sub(shift);
                let first = other.map(|o| {
                    let base = i128::from(o.base);
                    rescale(base, o.timescale, Timescale::MICROS, Rounding::Nearest) - o.early_us
                });
                track.early_us = first.map_or(0, |first| track.us(track.base) - first);
            }
        }
        self.epochs.entry(track.epoch).or_insert(0);
        track.anchored_off = track.off;
    }

    /// A step: the track goes on where it ended, beside the other one on that one's epoch or as
    /// the first on a new one.
    fn step(&mut self, track: &mut Track, at: i64, step: i64, other: Option<Other>) {
        track.off = track.off.saturating_add(step);
        track.undo = None;
        let near = |o: &Other| track.window.holds(track.plain_us(at) - o.end_us);
        let stays = |o: &Other| o.epoch == track.epoch;
        let no_gap = step < 0 || track.reported;
        if let Some(other) = other.filter(|o| near(o) && !(stays(o) && no_gap)) {
            track.epoch = other.epoch;
            return;
        }
        if let Some(other) = other.filter(|o| stays(o) && step > 0) {
            track.undo = Some(Undo {
                epoch: track.epoch,
                other: other.id,
                since: at,
                other_end: other.end,
            });
        }
        self.opened = self.opened.saturating_add(1);
        track.epoch = self.opened;
        self.epochs.insert(track.epoch, track.served_us());
    }

    /// A sample that goes on without a step: the track takes its place on its epoch.
    fn settle(&mut self, track: &mut Track, at: i64, other: Option<Other>) -> Option<Gap> {
        if let Some(undo) = track.undo {
            let beside = other.filter(|o| o.id == undo.other && o.epoch == undo.epoch);
            let near = |o: &Other| track.window.holds(track.plain_us(at) - o.end_us);
            match beside.filter(near) {
                Some(other) => {
                    let own = track.us(at.saturating_sub(undo.since));
                    let others = self.tracks.get(&other.id);
                    let others = others.map(|t| t.us(other.end.saturating_sub(undo.other_end)));
                    if own >= SURE_US && others.is_some_and(|went| went >= SURE_US) {
                        track.epoch = undo.epoch;
                        track.undo = None;
                    }
                }
                None => track.undo = None,
            }
        }
        let dev_us = track.served_us() - self.shift_us(track.epoch);
        if dev_us < -STEP_US {
            self.epochs.insert(track.epoch, track.served_us());
            return None;
        }
        let ticks = track.ticks(dev_us, Rounding::Floor);
        if ticks <= 0 {
            return None;
        }
        // Left as it is when that is nearer to where the source has the track than leaving the
        // time out: its first sample was put beside the other track's, wherever the source had it.
        let early_us = other.map_or(0, |o| track.early_us - o.early_us);
        if early_us.abs() >= (early_us + dev_us).abs() {
            track.base = track.base.saturating_add(ticks);
            track.early_us += dev_us;
            track.window.moved(-dev_us);
            return None;
        }
        track.off = track.off.saturating_sub(ticks);
        let past_anchor = track.anchored_off.saturating_sub(track.off);
        track.anchored_off = track.off;
        Some(Gap { ticks, past_anchor })
    }
}
