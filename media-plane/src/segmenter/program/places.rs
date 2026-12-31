//! Where every sample of a programme goes on one timeline that never jumps.
//!
//! A sample's place is its source's time less one number for the whole programme. That number
//! changes at a [`Cut`] only, which the tracks take together: where the source's clock jumps, or
//! where no track has media. A track that has none while another goes on leaves a gap, and
//! everything keeps its place.
//!
//! A track is asked about where its samples do not follow each other, and where one says that it
//! lasts far longer than its track's samples usually do: that is a still picture, or the last one
//! before an outage. Where another track has media for that time, it is a gap at once. Else the
//! samples of the track wait until every other track has got there or has stepped as well. Only
//! when all have, and for the most part of what each of them has not, is it an outage: a break,
//! with the time for which there was nothing. In doubt it is a gap: nothing is misplaced by that.
//!
//! When a sample arrived says two things, both in [`Arrival`]: whether a step can be lost media at
//! all, and for how long a track that is silent is waited for.

use std::collections::{BTreeMap, VecDeque};
use std::num::{NonZeroU32, NonZeroUsize};
use std::time::Duration;

use broadcast_core::ids::TrackId;
use broadcast_core::stage::Instant;
use broadcast_core::timescale::{Rounding, Timescale, rescale};
use transmux::TimelineJumpConfig;
use transmux::pipeline::{Sample, TrackSpec};

/// A larger distance between where a sample ends and the next one starts is a step; a smaller one
/// is jitter or the rounding of a container's times.
const STEP_US: i128 = 100_000;
/// How much later or earlier than its time a sample may arrive.
pub(super) const JITTER_US: i128 = 400_000;
/// Further from the others than any source is fetched ahead, a track is on a clock of its own.
pub(super) const WINDOW_US: i128 = 10_000_000;
/// What was the longest lately is forgotten in this many times as long.
const FADES: i128 = 32;
/// So many times as long as the longest lately is unusual.
const UNUSUAL: i128 = 4;
/// How many cuts are kept for a track that returns, or whose first sample is from before them.
const KEPT_CUTS: usize = 16;

/// What the caller's configuration says about waiting.
#[derive(Clone, Copy)]
pub(super) struct Bounds {
    /// A hole no longer than this is none.
    pub(super) part_target: Duration,
    /// For how long a silent track is waited for, beyond what it usually comes behind.
    pub(super) wait: Duration,
    /// How much media waits at least, where it all arrives at once.
    pub(super) span: Duration,
    /// How many samples of a track wait at most.
    pub(super) samples: NonZeroUsize,
    /// The segments are cut in parts, also without the leading track.
    pub(super) in_parts: bool,
    /// Which steps are a jump where one track takes them alone; `None` states no jump.
    pub(super) jump: Option<TimelineJumpConfig>,
}

fn micros(time: Duration) -> i128 {
    i128::try_from(time.as_micros()).unwrap_or(i128::MAX)
}

fn duration(us: i128) -> Duration {
    Duration::from_micros(u64::try_from(us).unwrap_or(0))
}

/// The longest of something lately.
#[derive(Clone, Copy, Default)]
struct Lately(i128);

impl Lately {
    /// `passed_us` after the one before it.
    fn observe(&mut self, us: i128, passed_us: i128) {
        self.0 = us.max(self.0 - passed_us.max(0) / FADES);
    }
}

/// What the arrival of a sample says.
#[derive(Clone, Copy, Default)]
struct Arrival {
    /// For how long media of its track may have been lost before it: the silence, and as much
    /// more as it usually has nothing.
    silent_us: i128,
    /// For how much longer than usual the programme had nothing.
    nothing_us: i128,
}

/// When something had samples.
#[derive(Clone, Copy, Default)]
struct Heard {
    last: Option<Instant>,
    /// Its last silence of more than a part target, and when that ended.
    silence: Silence,
    ended: Option<Instant>,
    usually: Lately,
}

/// A time for which nothing arrived, and the longest one lately before it.
#[derive(Clone, Copy, Default)]
struct Silence {
    lasted_us: i128,
    before_us: i128,
}

impl Heard {
    /// The silence that ends now, or did within the last `short`.
    fn at(&mut self, now: Instant, short: Duration) -> Silence {
        let since = |then: Option<Instant>| then.map(|then| now.saturating_duration_since(then));
        let lasted = since(self.last).unwrap_or_default();
        self.last = Some(now);
        if lasted > short {
            self.silence = Silence {
                lasted_us: micros(lasted),
                before_us: self.usually.0,
            };
            self.ended = Some(now);
        } else if since(self.ended).is_none_or(|ended| ended > short) {
            self.silence = Silence::default();
        }
        self.usually.observe(micros(lasted), micros(lasted));
        self.silence
    }
}

/// A sample that is not placed yet, in ticks of its track on the source's clock.
struct Held {
    sample: Sample,
    at: i64,
    lasts: i64,
    arrival: Arrival,
    /// The programme leaves it out: its time is a gap.
    dropped: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum By {
    /// The next sample does not follow the last one.
    Step,
    /// The next sample is stated to last through it.
    Length,
    /// The last sample was, and the next one follows it.
    LengthOfLast,
}

/// A track has no media from one time of the source's clock to another, in its ticks.
#[derive(Clone, Copy)]
struct Absence {
    from: i64,
    to: i64,
    /// What it is said by.
    by: By,
}

struct Track {
    timescale: Timescale,
    is_video: bool,
    /// It has a playlist of its own, whose segments wait for it.
    followed: bool,
    /// What is taken from its times, and the part of it that is this track's alone.
    shift: i64,
    own_us: i128,
    /// How many cuts it has come through.
    cuts: u64,
    /// Where its last sample ends on the source's clock.
    end: Option<i64>,
    /// How long that one lasts, and the last one that lasted as long as they usually do.
    lasted: i64,
    frame: i64,
    /// Where that one would end if it lasted as long as those before it: it was handed out as it
    /// is stated, far longer, and the next one says whether that was so.
    in_doubt: Option<i64>,
    /// Its samples are further apart than a part lasts, or were before the last time without one.
    rests: bool,
    /// A sample of it was handed out.
    served: bool,
    /// Time without a sample before the next one; below zero what it is served behind its place,
    /// which its next gap makes up for.
    gap: i64,
    /// What its samples start later than they follow each other, where that is no step: a gap once
    /// it is as long as a sample.
    drift: i64,
    /// The longest sample or time without one, the furthest behind the others, lately.
    usual: Lately,
    behind: Lately,
    heard: Heard,
    /// The source said that its timeline breaks before the next sample.
    reported: bool,
    /// Its next sample is its first one behind a break.
    resumes: bool,
    waits: VecDeque<Held>,
    /// Where the samples that wait end, from the first one to the first step among them.
    run_end: Option<i64>,
}

impl Track {
    fn new(timescale: Timescale, is_video: bool) -> Self {
        Self {
            timescale,
            is_video,
            followed: false,
            shift: 0,
            own_us: 0,
            cuts: 0,
            end: None,
            lasted: 0,
            frame: 0,
            in_doubt: None,
            rests: false,
            served: false,
            gap: 0,
            drift: 0,
            usual: Lately::default(),
            behind: Lately::default(),
            heard: Heard::default(),
            reported: false,
            resumes: false,
            waits: VecDeque::new(),
            run_end: None,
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
        let ticks = rescale(us, Timescale::MICROS, self.timescale, Rounding::Nearest);
        i64::try_from(ticks).unwrap_or(0)
    }

    /// The place of a time of the source's clock, in microseconds.
    fn place_us(&self, at: i64) -> i128 {
        self.us(at.saturating_sub(self.shift))
    }

    /// Where it is served up to when its media ends at `end`: before the gap that is to come, and
    /// behind that place where its samples follow each other so that they come late.
    fn served_us(&self, end: i64) -> i128 {
        self.place_us(end.saturating_sub(self.gap).saturating_sub(self.drift))
    }

    /// Where its media that was handed out ends, in microseconds.
    fn end_us(&self) -> Option<i128> {
        Some(self.place_us(self.end?))
    }

    /// Whether two times are the same, as far as a container states them.
    fn meet(&self, a: i64, b: i64) -> bool {
        self.us(a.saturating_sub(b)).abs() <= STEP_US
    }

    /// Whether the last sample says how long it lasts; where it does not, the next one follows it.
    fn follows(&self, at: i64) -> bool {
        self.end
            .is_none_or(|end| self.lasted == 0 || self.meet(at, end))
    }

    /// The time without media that the first sample that waits is about.
    fn absence(&self, part_us: i128) -> Option<Absence> {
        let (held, end) = (self.waits.front()?, self.end?);
        if !self.follows(held.at) {
            return Some(Absence {
                from: end,
                to: held.at,
                by: By::Step,
            });
        }
        if let Some(from) = self.in_doubt {
            return Some(Absence {
                from,
                to: held.at,
                by: By::LengthOfLast,
            });
        }
        let lasts_us = self.us(held.lasts);
        let long = held.lasts > self.frame && lasts_us > part_us && self.is_unusual(lasts_us);
        long.then(|| Absence {
            from: held.at.saturating_add(self.frame),
            to: held.at.saturating_add(held.lasts),
            by: By::Length,
        })
    }

    /// Whether the track has not had a sample or a time without one nearly as long lately: what is
    /// usual for it says nothing about a loss.
    fn is_unusual(&self, lasts_us: i128) -> bool {
        self.usual.0 > 0 && lasts_us > UNUSUAL * self.usual.0
    }

    fn lasts_us(&self, absence: &Absence) -> i128 {
        self.us(absence.to.saturating_sub(absence.from))
    }

    /// Whether what did not arrive may be what it has no media for.
    fn may_be_lost(&self, absence: &Absence, slack_us: i128) -> bool {
        let arrival = self
            .waits
            .front()
            .map_or(Arrival::default(), |held| held.arrival);
        !self.reported && (0..=arrival.silent_us + slack_us).contains(&self.lasts_us(absence))
    }

    /// Whether the next sample goes on from the first one that waits, not from the one before it.
    fn is_confirmed(&self) -> Option<bool> {
        let (first, next) = (self.waits.front()?, self.waits.get(1)?);
        let after = |at: i64| self.meet(next.at, at.saturating_add(first.lasts));
        let goes_back = self
            .end
            .is_some_and(|end| self.meet(next.at, end) || after(end));
        Some(after(first.at) || !goes_back)
    }

    fn find_run_end(&mut self) {
        self.run_end = None;
        for held in &self.waits {
            let follows = self.run_end.is_none_or(|end| self.meet(held.at, end));
            if !follows {
                break;
            }
            self.run_end = Some(held.at.saturating_add(held.lasts));
        }
    }

    /// Where it has media up to without a step, in microseconds.
    fn reach_us(&self, part_us: i128) -> Option<i128> {
        let end = match self.absence(part_us) {
            Some(absence) => absence.from,
            None => self.run_end.or(self.end)?,
        };
        Some(self.place_us(end))
    }

    /// The same, counting a sample that lasts longer than a part as a part: the others are not
    /// that much behind when it comes.
    fn sure_us(&self, part_us: i128) -> Option<i128> {
        let rest_us = match self.waits.is_empty() {
            true => self.us(self.lasted) - part_us,
            false => 0,
        };
        Some(self.reach_us(part_us)? - rest_us.max(0))
    }

    /// The same track counted in another timescale.
    fn in_timescale(mut self, timescale: Timescale) -> Self {
        let from = self.timescale;
        let moved = |ticks: i64| {
            let ticks = rescale(i128::from(ticks), from, timescale, Rounding::Nearest);
            i64::try_from(ticks).unwrap_or(0)
        };
        self.shift = moved(self.shift);
        self.end = self.end.map(moved);
        self.run_end = self.run_end.map(moved);
        for held in &mut self.waits {
            (held.at, held.lasts) = (moved(held.at), moved(held.lasts));
        }
        self.lasted = moved(self.lasted);
        self.frame = moved(self.frame);
        self.gap = moved(self.gap);
        self.drift = moved(self.drift);
        self.timescale = timescale;
        self
    }
}

/// Where the programme's shift changed.
#[derive(Clone, Copy)]
struct Cut {
    /// The programme's time that it is at, in microseconds, and the shift before it.
    at_us: i128,
    before_us: i128,
    /// It is a jump of the source's clock, no hole.
    jump: bool,
    /// The playlist has a break there.
    states: bool,
}

/// A sample in its place.
pub(super) struct Placed {
    pub(super) track_id: TrackId,
    pub(super) sample: Sample,
    /// What to take from its times, in ticks of its track.
    pub(super) shift: i64,
    /// For how many ticks its track had no media before it.
    pub(super) gap: i64,
    /// Its track comes to the programme's last break with it.
    pub(super) resumes: bool,
    /// The samples of its track are usually further apart than a part lasts, as still pictures
    /// are: one that comes when its time was served without it is shown for the rest of that.
    pub(super) rests: bool,
    /// Where the programme had got before it, in microseconds.
    pub(super) reached_us: Option<i128>,
}

/// The programme breaks after all samples handed out before.
pub(super) struct Break {
    /// The time for which no track had media.
    pub(super) hole: Duration,
    /// Where it is on the programme's timeline, before the hole, in ticks of the leading track.
    pub(super) at: i64,
    /// For how many ticks the leading track had no media before it.
    pub(super) gap: i64,
    /// A track that is back, and the presentation time of its clock that the programme goes on at.
    pub(super) opens: (TrackId, i64),
}

pub(super) enum Out {
    Sample(Placed),
    Break(Break),
    /// A sample of a track that shares its segments, from before a break.
    Late,
}

/// What an absence is.
enum Verdict {
    /// The others are not that far yet.
    Wait,
    /// This track alone has no media.
    Gap,
    /// This track's clock alone jumps.
    Jump,
    /// The time of the first sample that waits is wrong.
    WrongTime,
    /// Every track is without media there, or jumps.
    Common,
}

pub(super) struct Places {
    bounds: Bounds,
    tracks: BTreeMap<TrackId, Track>,
    /// The track that the segments are cut by.
    lead: Option<TrackId>,
    /// What is taken from the source's times, in microseconds; `None` before the first sample.
    shift_us: Option<i128>,
    /// How many cuts there were, and the last of them.
    count: u64,
    cuts: VecDeque<Cut>,
    heard: Heard,
    /// When something arrived before now: what comes at once says nothing by its order, and a
    /// source fetched in pieces is not silent between two of them.
    before: Option<Instant>,
    /// When the programme came back after an unusual silence.
    back: Option<Instant>,
    /// The source has ended: nothing is waited for.
    ending: bool,
    out: VecDeque<Out>,
}

impl Places {
    pub(super) fn new(bounds: Bounds) -> Self {
        Self {
            bounds,
            tracks: BTreeMap::new(),
            lead: None,
            shift_us: None,
            count: 0,
            cuts: VecDeque::new(),
            heard: Heard::default(),
            before: None,
            back: None,
            ending: false,
            out: VecDeque::new(),
        }
    }

    /// Learn the audio and video tracks. One that stays keeps its place; one that comes for the
    /// only one of its kind that left goes on where that one ended.
    pub(super) fn on_tracks(
        &mut self,
        specs: &[TrackSpec],
        lead: Option<TrackId>,
        followed: impl Fn(TrackId) -> bool,
    ) {
        self.lead = lead;
        let media = |s: &&TrackSpec| s.config.is_video() || s.config.audio_sample_rate().is_some();
        let mut left = std::mem::take(&mut self.tracks);
        let mut came = Vec::new();
        for spec in specs.iter().filter(media) {
            let is_video = spec.config.is_video();
            match left.remove(&spec.track_id) {
                Some(track) if track.is_video == is_video => {
                    let track = track.in_timescale(spec.timescale);
                    self.tracks.insert(spec.track_id, track);
                }
                _ => came.push((spec, is_video)),
            }
        }
        for (spec, is_video) in &came {
            let alone = came.iter().filter(|(_, video)| video == is_video).count() == 1;
            let mut gone = left.iter().filter(|(_, t)| t.is_video == *is_video);
            let gone = match (gone.next(), gone.next()) {
                (Some((id, _)), None) if alone => Some(*id),
                _ => None,
            };
            let track = match gone.and_then(|id| left.remove(&id)) {
                Some(gone) => gone.in_timescale(spec.timescale),
                None => Track::new(spec.timescale, *is_video),
            };
            self.tracks.insert(spec.track_id, track);
        }
        for (id, track) in &mut self.tracks {
            track.followed = followed(*id);
        }
    }

    /// The source said that its timeline breaks: a step of a track's next sample is no lost media.
    pub(super) fn break_reported(&mut self) {
        for track in self.tracks.values_mut().filter(|t| t.end.is_some()) {
            track.reported = true;
        }
    }

    /// Place `sample` of `id`, and hand out with [`Self::poll`] what waits no more. `false` for a
    /// track that has no place of its own.
    pub(super) fn feed(&mut self, id: TrackId, sample: Sample, now: Instant) -> bool {
        self.push(id, sample, now, false)
    }

    /// The programme leaves out `sample` of `id`: its time is a gap.
    pub(super) fn dropped(&mut self, id: TrackId, sample: &Sample, now: Instant) {
        if self.tracks.get(&id).is_some_and(|t| t.end.is_some()) {
            let mut sample = sample.clone();
            sample.data = Default::default();
            self.push(id, sample, now, true);
        }
    }

    pub(super) fn poll(&mut self) -> Option<Out> {
        self.out.pop_front()
    }

    /// The source ends, or its tracks change: hand out all samples that wait.
    pub(super) fn release(&mut self) {
        self.ending = true;
        self.settle();
        self.ending = false;
    }

    /// Whether samples wait, and only of tracks that `stay`.
    pub(super) fn waits_for_only(&self, stay: impl Fn(TrackId) -> bool) -> bool {
        let mut waiting = self.tracks.iter().filter(|(_, t)| !t.waits.is_empty());
        waiting.all(|(id, _)| stay(*id))
    }

    /// Whether another track than `id` has started.
    pub(super) fn has_others(&self, id: TrackId) -> bool {
        self.others(id).next().is_some()
    }

    /// What to take from the times of a track that has no place of its own (data, subtitles),
    /// counted in `timescale`: it goes with the leading one.
    pub(super) fn shift_with_lead(&self, timescale: Timescale) -> i64 {
        let lead = self.lead.and_then(|lead| self.tracks.get(&lead));
        let Some(track) = lead.filter(|t| t.end.is_some()) else {
            return 0;
        };
        let shift = i128::from(track.shift);
        let shift = rescale(shift, track.timescale, timescale, Rounding::Nearest);
        i64::try_from(shift).unwrap_or(0)
    }

    /// The leading track has been silent for as long as one is waited for: where it would be on the
    /// programme's timeline, in its ticks, if it were as far behind the track furthest ahead as it
    /// was at most lately, when that is more than a part target beyond `ends`, where its parts
    /// end.
    pub(super) fn lead_is_due(&self, ends: Option<i64>) -> Option<i64> {
        let id = self.lead?;
        let lead = self.tracks.get(&id)?;
        if self.quiet_us(lead, None) < micros(self.bounds.wait) {
            return None;
        }
        let part_us = self.part_us();
        let sure = self.others(id).filter_map(|t| t.sure_us(part_us)).max();
        let due_us = sure? - lead.behind.0;
        let ends_us = ends.map_or_else(|| lead.end_us(), |ends| Some(lead.us(ends)));
        (ends_us? < due_us - part_us).then(|| lead.ticks(due_us))
    }

    fn part_us(&self) -> i128 {
        micros(self.bounds.part_target)
    }

    /// The tracks other than `id` that have started and have come through the same cuts.
    fn others(&self, id: TrackId) -> impl Iterator<Item = &Track> {
        let cuts = self.tracks.get(&id).map(|t| t.cuts);
        let others = self.tracks.iter().filter(move |(other, _)| **other != id);
        let beside = move |t: &&Track| t.end.is_some() && Some(t.cuts) == cuts;
        others.map(|(_, track)| track).filter(beside)
    }

    /// Where the track furthest ahead of those beside `id` has got.
    fn furthest_us(&self, id: TrackId) -> Option<i128> {
        let part_us = self.part_us();
        self.others(id).filter_map(|t| t.reach_us(part_us)).max()
    }

    fn push(&mut self, id: TrackId, sample: Sample, now: Instant, dropped: bool) -> bool {
        let Some(track) = self.tracks.get(&id) else {
            return false;
        };
        let Some(at) = sample.timing.and_then(|t| t.dts()) else {
            let shift = track.shift;
            self.hand_out(id, sample, shift, 0, false);
            return true;
        };
        let furthest_us = self.furthest_us(id);
        let short = self.bounds.part_target;
        if self.heard.last != Some(now) {
            self.before = self.heard.last;
        }
        let nothing = self.heard.at(now, short);
        if self.heard.ended == Some(now) && nothing.lasted_us > 2 * nothing.before_us {
            self.back = Some(now);
        }
        let Some(track) = self.tracks.get_mut(&id) else {
            return false;
        };
        let silence = track.heard.at(now, short);
        let lasts = i64::from(sample.timing.and_then(|t| t.duration()).unwrap_or(0));
        let as_usual = silence.lasted_us <= 2 * silence.before_us;
        if track.waits.is_empty() && track.follows(at) && as_usual {
            let place_us = match track.end {
                Some(_) => track.place_us(at),
                None => track.us(at) - self.shift_us.unwrap_or(0),
            };
            let behind_us = furthest_us.map_or(0, |us| us - place_us);
            track.behind.observe(behind_us.max(0), track.us(lasts));
        }
        track.waits.push_back(Held {
            sample,
            at,
            lasts,
            arrival: Arrival {
                silent_us: silence.lasted_us + track.heard.usually.0,
                nothing_us: (nothing.lasted_us - nothing.before_us).max(0),
            },
            dropped,
        });
        track.find_run_end();
        if track.waits.len() >= self.bounds.samples.get() {
            self.release();
        } else {
            self.settle();
        }
        true
    }

    /// Hand out every sample whose place is known.
    fn settle(&mut self) {
        loop {
            let mut moved = false;
            for index in 0..self.tracks.len() {
                let id = self.tracks.keys().nth(index).copied();
                while id.is_some_and(|id| self.advance(id)) {
                    moved = true;
                }
            }
            if !moved && !self.cut_together() {
                return;
            }
        }
    }

    /// Take the first sample of `id` that waits a step on; `false` when it goes on waiting.
    fn advance(&mut self, id: TrackId) -> bool {
        let Some(track) = self.tracks.get(&id) else {
            return false;
        };
        let Some(held) = track.waits.front() else {
            return false;
        };
        if track.end.is_none() {
            self.start(id);
            return true;
        }
        let at = held.at;
        if track.cuts < self.count && self.cross(id) {
            return true;
        }
        let Some(track) = self.tracks.get(&id) else {
            return false;
        };
        let Some(absence) = track.absence(self.part_us()) else {
            let ready = !self.leads_a_gap(track) || self.others_have_come_to(id, at);
            return ready && self.hand_out_first(id);
        };
        match self.judge(id, &absence) {
            Verdict::Wait | Verdict::Common => return false,
            Verdict::Gap => self.leave_gap(id, &absence),
            Verdict::Jump => self.jump(id, absence),
            Verdict::WrongTime => self.put_back(id),
        }
        true
    }

    /// The parts for a time without the leading track, or in which it holds one picture, hold what
    /// the tracks in its segments have for it: the leading track goes on when that is there.
    fn leads_a_gap(&self, track: &Track) -> bool {
        let leads = self.lead.and_then(|lead| self.tracks.get(&lead));
        self.bounds.in_parts
            && leads.is_some_and(|lead| std::ptr::eq(lead, track))
            && (track.gap > 0 || track.us(track.lasted) > self.part_us())
    }

    fn others_have_come_to(&self, id: TrackId, at: i64) -> bool {
        let Some(track) = self.tracks.get(&id) else {
            return true;
        };
        let (at_us, part_us) = (track.place_us(at), self.part_us());
        let come = |other: &Track| {
            let stepped = other.absence(part_us);
            let over = stepped.is_some_and(|absence| other.place_us(absence.to) >= at_us);
            over || other.end_us().is_none_or(|us| us >= at_us)
        };
        let shares = self.others(id).filter(|other| !other.followed);
        let mut awaited =
            shares.filter(|other| !self.is_given_up(other, track, at, micros(self.bounds.wait)));
        awaited.all(come)
    }

    /// For how long nothing of `track` has arrived, since `back` at most, while the programme did.
    fn quiet_us(&self, track: &Track, back: Option<Instant>) -> i128 {
        let since = track.heard.last.max(back);
        let pause = |(now, before): &(Instant, Instant)| {
            now.saturating_duration_since(*before) <= self.bounds.part_target
        };
        let goes_on = self.heard.last.zip(self.before).filter(pause);
        let until = goes_on.map(|(now, _)| now).or(self.before);
        micros(until.zip(since).map_or(Duration::ZERO, |(until, since)| {
            until.saturating_duration_since(since)
        }))
    }

    /// Whether `other` is waited for no longer by `track`, whose samples wait since `at`: it has
    /// been silent for more than `most_us`, or they are too many.
    fn is_given_up(&self, other: &Track, track: &Track, at: i64, most_us: i128) -> bool {
        let quiet_us = self.quiet_us(other, self.back);
        let waits = track
            .run_end
            .map_or(0, |end| track.us(end.saturating_sub(at)));
        self.ending
            || (other.waits.is_empty() && quiet_us > most_us)
            || waits > most_us.max(micros(self.bounds.span))
    }

    /// For how long a silent track is waited for: what it usually comes behind, and then some.
    fn patience_us(&self, track: &Track) -> i128 {
        micros(self.bounds.wait) + track.behind.0
    }

    /// Nothing of `other` arrived for longer than it usually does not, until now or just before.
    fn is_silent(&self, other: &Track) -> bool {
        let since = |then: Option<Instant>| {
            let both = then.zip(self.heard.last);
            both.map_or(Duration::ZERO, |(then, now)| {
                now.saturating_duration_since(then)
            })
        };
        let part_us = self.part_us();
        let silence = other.heard.silence;
        let was_silent = since(other.heard.ended) <= self.bounds.part_target
            && silence.lasted_us > part_us + silence.before_us;
        was_silent || micros(since(other.heard.last)) > part_us + other.heard.usually.0
    }

    fn judge(&self, id: TrackId, absence: &Absence) -> Verdict {
        let Some(track) = self.tracks.get(&id) else {
            return Verdict::Wait;
        };
        let part_us = self.part_us();
        let lasts_us = track.lasts_us(absence);
        let forward = lasts_us > 0;
        let may_be_lost = track.may_be_lost(absence, JITTER_US);
        if absence.by != By::Step && !may_be_lost {
            // The source knew how long the sample lasts before that time had passed.
            return Verdict::Gap;
        }
        if !track.reported && !may_be_lost {
            match track.is_confirmed() {
                Some(true) => {}
                None if !self.ending && self.quiet_us(track, None) <= self.patience_us(track) => {
                    return Verdict::Wait;
                }
                _ => return Verdict::WrongTime,
            }
        }
        if forward && absence.by == By::Step && !track.reported && !track.is_unusual(lasts_us) {
            return Verdict::Gap;
        }
        let mut from_us = track.place_us(absence.from);
        let mut to_us = track.place_us(absence.to);
        let (mut alone, mut awaited, mut all_silent) = (true, false, true);
        for other in self.others(id) {
            from_us = from_us.max(other.reach_us(part_us).unwrap_or(from_us));
            if let Some(also) = other.absence(part_us) {
                alone = false;
                if other.lasts_us(&also) > 0 {
                    to_us = to_us.min(other.place_us(also.to));
                }
            } else if !self.is_given_up(other, track, absence.to, self.patience_us(other)) {
                alone = false;
                awaited = true;
                all_silent &= self.is_silent(other);
            }
        }
        let has_it = forward && to_us - from_us <= part_us;
        if has_it || (absence.by != By::Step && awaited && !all_silent) {
            return Verdict::Gap;
        }
        if awaited {
            return Verdict::Wait;
        }
        if !alone {
            return Verdict::Common;
        }
        let slack = self.bounds.jump.map(|jump| micros(jump.forward_slack));
        let known = absence.by != By::Step;
        if known || (forward && track.may_be_lost(absence, slack.unwrap_or(JITTER_US))) {
            Verdict::Gap
        } else {
            Verdict::Jump
        }
    }

    /// All tracks wait at a step or at the end of the source's media: it is an outage of the whole
    /// programme, or its clock jumps. `false` when it is neither yet.
    fn cut_together(&mut self) -> bool {
        let part_us = self.part_us();
        let waiting = self.tracks.iter().filter(|(_, t)| t.cuts == self.count);
        let waiting = waiting.filter_map(|(id, t)| Some((*id, t, t.absence(part_us)?)));
        let waiting: Vec<(TrackId, &Track, Absence)> = waiting.collect();
        let common = |id, absence| matches!(self.judge(id, absence), Verdict::Common);
        if waiting.is_empty() || !waiting.iter().all(|(id, _, a)| common(*id, a)) {
            return false;
        }
        let ends = waiting.iter().map(|(_, t, a)| t.served_us(a.from));
        let starts = waiting.iter().map(|(_, t, a)| t.place_us(a.to));
        let furthest_us = starts.clone().max().unwrap_or(0);
        // The break is where the leading track ends, unless another has a sample from behind that,
        // and where it is back, when the others are within a frame of it: its segments end and
        // begin there.
        let lead = waiting.iter().find(|(id, ..)| self.lead == Some(*id));
        let lead = lead.map(|(_, t, a)| (t.served_us(a.from), t.place_us(a.to)));
        let last_begins =
            |(_, t, a): &(TrackId, &Track, Absence)| t.served_us(a.from.saturating_sub(t.frame));
        let last_begins = waiting.iter().map(last_begins).max().unwrap_or(0);
        let ends_us = ends.max().unwrap_or(0);
        let begins_us = starts.min().unwrap_or(0);
        let from_us = lead.map(|lead| lead.0).filter(|us| *us > last_begins);
        let from_us = from_us.unwrap_or(ends_us);
        let to_us = lead.map(|lead| lead.1);
        let to_us = to_us.filter(|us| us - begins_us <= STEP_US / 2);
        let to_us = to_us.unwrap_or(begins_us);
        let hole_us = to_us - from_us;
        let jumps = waiting.iter().any(|(_, t, a)| !t.may_be_lost(a, JITTER_US));
        // The source knew how long a sample lasts before that time had passed: only what the
        // others lack just as long says that it did not.
        let same = |(_, t, a): &(TrackId, &Track, Absence)| match a.by {
            By::LengthOfLast => t.lasts_us(a) <= hole_us + part_us,
            By::Step | By::Length => t.lasts_us(a) <= 2 * hole_us,
        };
        let most_of_each = waiting.iter().all(same);
        let nothing_us = waiting.iter().filter_map(|(_, t, _)| t.waits.front());
        let nothing_us = nothing_us.map(|held| held.arrival.nothing_us).max();
        let tracks: Vec<(TrackId, Absence)> = waiting.iter().map(|(id, _, a)| (*id, *a)).collect();
        // The segments break where the leading track does: without it the others go on.
        // One that was stated to last through it was served so, and only the leading track's
        // segments end it there.
        let served_whole = waiting
            .iter()
            .any(|(id, _, a)| a.by == By::LengthOfLast && self.lead != Some(*id));
        let of_all = lead.is_some() && !served_whole;
        if of_all && jumps && furthest_us - to_us <= WINDOW_US {
            let states = self.bounds.jump.is_some();
            self.cut(
                from_us,
                to_us,
                Some(nothing_us.unwrap_or(0)),
                states,
                &tracks,
            );
        } else if of_all && !jumps && most_of_each {
            self.cut(from_us, to_us, None, true, &tracks);
        } else {
            for (id, absence) in tracks {
                if absence.by == By::Step && (absence.to < absence.from || (of_all && jumps)) {
                    self.jump(id, absence);
                } else {
                    self.leave_gap(id, &absence);
                }
            }
        }
        true
    }

    /// The programme goes on at `to_us` where it was at `from_us`, both counted as before: for
    /// `tracks` at once, for the others when they come there. A jump has as its hole the time for
    /// which nothing arrived, `jumped_us`; else it is all of the time between the two.
    fn cut(
        &mut self,
        from_us: i128,
        to_us: i128,
        jumped_us: Option<i128>,
        states: bool,
        tracks: &[(TrackId, Absence)],
    ) {
        for (id, _) in tracks.iter().filter(|(_, a)| a.by == By::Length) {
            if let Some(track) = self.tracks.get_mut(id)
                && let Some(held) = track.waits.front_mut()
                && let Some(timing) = &mut held.sample.timing
                && let Some(frame) = u32::try_from(track.frame).ok().and_then(NonZeroU32::new)
            {
                *timing = timing.with_duration(frame);
                held.lasts = track.frame;
            }
            self.hand_out_first(*id);
        }
        let before_us = self.shift_us.unwrap_or(0);
        let after_us = before_us + to_us - from_us;
        self.shift_us = Some(after_us);
        self.count += 1;
        self.cuts.push_back(Cut {
            at_us: from_us,
            before_us,
            jump: jumped_us.is_some(),
            states,
        });
        if self.cuts.len() > KEPT_CUTS {
            self.cuts.pop_front();
        }
        let hole_us = jumped_us.unwrap_or(to_us - from_us);
        let hole_us = Some(hole_us).filter(|us| *us > self.part_us());
        let mut breaks = self.lead.and_then(|id| {
            let lead = self.tracks.get(&id).filter(|_| states)?;
            let at = lead.ticks(from_us);
            let end = lead.end?.saturating_sub(lead.shift);
            Some(Break {
                hole: duration(hole_us.unwrap_or(0)),
                at,
                gap: at
                    .saturating_sub(end)
                    .saturating_add(lead.gap)
                    .saturating_add(lead.drift)
                    .max(0),
                opens: (id, 0),
            })
        });
        let mut opens = None;
        for (id, absence) in tracks {
            let Some(track) = self.tracks.get_mut(id) else {
                continue;
            };
            let at = track.ticks(from_us);
            let from = match absence.by {
                By::LengthOfLast => track.end.unwrap_or(absence.from),
                _ => absence.from,
            };
            track.in_doubt = None;
            let served = from.saturating_sub(track.shift);
            let before = at.saturating_sub(served).saturating_add(track.gap);
            let before = before.saturating_add(std::mem::take(&mut track.drift));
            track.shift = track.ticks(after_us + track.own_us);
            let behind = absence.to.saturating_sub(track.shift).saturating_sub(at);
            let leads = self.lead == Some(*id);
            let stated = if leads && states { before.max(0) } else { 0 };
            track.gap = before.saturating_add(behind).saturating_sub(stated);
            track.end = Some(absence.to);
            track.cuts = self.count;
            track.resumes = states;
            track.reported = false;
            track.find_run_end();
            if leads || opens.is_none() {
                let timing = track.waits.front().and_then(|held| held.sample.timing);
                let later = timing.and_then(|t| Some(t.pts()?.saturating_sub(t.dts()?)));
                let goes_on = absence.to.saturating_sub(behind.max(0));
                opens = Some((*id, goes_on.saturating_add(later.unwrap_or(0))));
            }
        }
        if let Some((breaks, opens)) = breaks.as_mut().zip(opens) {
            breaks.opens = opens;
        }
        self.out.extend(breaks.map(Out::Break));
    }

    /// The clock of `id` jumps and no other does.
    fn jump(&mut self, id: TrackId, absence: Absence) {
        let only = !self.has_others(id);
        let shift_us = self.shift_us.unwrap_or(0);
        let Some(track) = self.tracks.get(&id) else {
            return;
        };
        let step_us = track.us(absence.to.saturating_sub(absence.from));
        let (from_us, to_us) = (track.place_us(absence.from), track.place_us(absence.to));
        let counts = self.bounds.jump.is_some_and(|jump| {
            step_us > micros(jump.forward_slack) || -step_us > micros(jump.backward)
        });
        let states = self.lead == Some(id) && (counts || track.reported);
        if states || only {
            let nothing = track.waits.front().map(|held| held.arrival.nothing_us);
            let nothing_us = nothing.unwrap_or(0);
            self.cut(from_us, to_us, Some(nothing_us), states, &[(id, absence)]);
            return;
        }
        // Another track did the same before: the two are on one clock again.
        let part_us = self.part_us();
        let on_clock_of = |other: &Track| {
            let place_us = track.us(absence.to) - shift_us - other.own_us;
            let reach_us = other.reach_us(part_us)?;
            let near = other.own_us != track.own_us && (place_us - reach_us).abs() <= WINDOW_US;
            (near && place_us >= from_us).then_some((other.own_us, place_us - from_us))
        };
        let joins = self.others(id).find_map(on_clock_of);
        let (own_us, gap_us) = joins.unwrap_or((track.own_us + step_us, 0));
        if let Some(track) = self.tracks.get_mut(&id) {
            track.own_us = own_us;
            track.shift = track.ticks(shift_us + own_us);
            track.gap = track.gap.saturating_add(track.ticks(gap_us));
            track.end = Some(absence.to);
            track.in_doubt = None;
            track.reported = false;
        }
    }

    /// The programme has media for `absence` of `id`: it lasts through it as it is stated, or that
    /// is a gap.
    fn leave_gap(&mut self, id: TrackId, absence: &Absence) {
        if absence.by == By::Length {
            self.hand_out_first(id);
        }
        let part_us = self.part_us();
        if let Some(track) = self.tracks.get_mut(&id) {
            let lasts_us = track.lasts_us(absence);
            track.rests = track.usual.0 > part_us;
            match absence.by {
                By::Length => {
                    track.in_doubt = Some(absence.from);
                    return;
                }
                By::LengthOfLast => track.in_doubt = None,
                By::Step => {
                    let ticks = absence.to.saturating_sub(absence.from);
                    track.gap = track.gap.saturating_add(ticks);
                }
            }
            track.usual.observe(lasts_us, lasts_us);
            track.end = Some(absence.to);
        }
    }

    /// The first sample that waits goes where its track ended.
    fn put_back(&mut self, id: TrackId) {
        if let Some(track) = self.tracks.get_mut(&id)
            && let Some((held, end)) = track.waits.front_mut().zip(track.end)
        {
            if let Some(timing) = &mut held.sample.timing {
                timing.shift(end.saturating_sub(held.at));
            }
            held.at = end;
            track.find_run_end();
        }
    }

    /// The first sample of a track: as far from the others as in the source, on the side of the
    /// last cuts that its time is on.
    fn start(&mut self, id: TrackId) {
        let part_us = self.part_us();
        let started = self.tracks.values().filter(|t| t.end.is_some());
        let furthest_us = started.filter_map(|t| t.reach_us(part_us)).max();
        let Some(track) = self.tracks.get_mut(&id) else {
            return;
        };
        let Some(at) = track.waits.front().map(|held| held.at) else {
            return;
        };
        let at_us = track.us(at);
        let shift_us = *self.shift_us.get_or_insert(at_us);
        let mut side = (self.count, shift_us);
        let mut until_us = furthest_us.unwrap_or(0) + WINDOW_US;
        let mut fits = false;
        for (n, cut) in (1..).zip(self.cuts.iter().rev()) {
            let place_us = at_us - side.1;
            fits = (cut.at_us - JITTER_US..=until_us).contains(&place_us);
            if fits {
                break;
            }
            until_us = cut.at_us;
            side = (self.count - n, cut.before_us);
        }
        fits |= furthest_us.is_none_or(|us| {
            let least_us = if self.cuts.is_empty() {
                us - WINDOW_US
            } else {
                until_us - WINDOW_US
            };
            (least_us..=until_us).contains(&(at_us - side.1))
        });
        if !fits {
            side = (self.count, shift_us);
            let apart_us = at_us - shift_us - furthest_us.unwrap_or(0);
            track.own_us = if apart_us.abs() > WINDOW_US {
                apart_us
            } else {
                0
            };
        }
        track.cuts = side.0;
        track.shift = track.ticks(side.1 + track.own_us);
        track.end = Some(at);
    }

    /// The first sample of `id` that waits comes while the programme is behind a cut that its track
    /// has not come to: `false` when it is before that and is placed there.
    fn cross(&mut self, id: TrackId) -> bool {
        let part_us = self.part_us();
        let shift_us = self.shift_us.unwrap_or(0);
        let ahead = self.tracks.values().filter(|t| t.cuts == self.count);
        let furthest_us = ahead.filter_map(|t| t.reach_us(part_us)).max();
        let leads = self.lead == Some(id);
        let Some(track) = self.tracks.get_mut(&id) else {
            return false;
        };
        let Some((held, end)) = track.waits.front().zip(track.end) else {
            return false;
        };
        let missed = usize::try_from(self.count - track.cuts).unwrap_or(usize::MAX);
        let index = self.cuts.len().saturating_sub(missed);
        let Some(cut) = self.cuts.get(index).copied() else {
            return false;
        };
        let after_us = self.cuts.get(index + 1).map_or(shift_us, |c| c.before_us);
        let ends_us = track.place_us(end);
        let mut place_us = track.us(held.at) - after_us - track.own_us;
        let follows = track.follows(held.at);
        let until_us = furthest_us.unwrap_or(cut.at_us) + WINDOW_US;
        let fits = (cut.at_us - STEP_US..=until_us).contains(&place_us);
        let before = track.place_us(held.at) < cut.at_us && (follows || !fits);
        if before && (track.followed || !cut.states) {
            return false;
        }
        if before || (!cut.jump && place_us < cut.at_us - STEP_US) {
            track.end = Some(held.at.saturating_add(held.lasts));
            track.waits.pop_front();
            track.find_run_end();
            self.out.push_back(Out::Late);
            return true;
        }
        if !fits {
            let goes_on_us = cut.at_us.max(ends_us);
            track.own_us += place_us - goes_on_us;
            place_us = goes_on_us;
        }
        let from_us = if leads && cut.states {
            cut.at_us
        } else {
            ends_us
        };
        let gap = track.ticks((place_us - from_us).max(0));
        track.gap = track.gap.saturating_add(gap);
        track.in_doubt = None;
        track.end = Some(held.at);
        track.shift = track.ticks(after_us + track.own_us);
        track.cuts = self.count - u64::try_from(self.cuts.len() - index - 1).unwrap_or(0);
        track.resumes = cut.states;
        track.reported = false;
        true
    }

    /// Hand out the first sample of `id` that waits, where its track is.
    fn hand_out_first(&mut self, id: TrackId) -> bool {
        let part_us = self.part_us();
        let leads = self.lead == Some(id);
        let Some(track) = self.tracks.get_mut(&id) else {
            return false;
        };
        let Some(held) = track.waits.pop_front() else {
            return false;
        };
        if let Some(end) = track.end.filter(|_| track.lasted > 0) {
            track.drift = (track.drift + held.at.saturating_sub(end)).max(0);
        }
        if track.gap > 0 || track.drift > held.lasts.max(1) {
            track.gap = track.gap.saturating_add(std::mem::take(&mut track.drift));
        }
        let lasts_us = track.us(held.lasts);
        let goes_on = held.at.saturating_sub(track.shift);
        if held.dropped {
            track.gap = track.gap.saturating_add(held.lasts);
        } else if std::mem::take(&mut track.reported) && leads {
            let gap = track.gap.max(0);
            track.gap -= gap;
            let pts = held.sample.timing.and_then(|t| t.pts());
            track.resumes = true;
            self.out.push_back(Out::Break(Break {
                hole: Duration::ZERO,
                at: goes_on,
                gap,
                opens: (id, pts.unwrap_or(held.at)),
            }));
        }
        if !held.dropped {
            let gap = track.gap.max(0);
            let shift = track.shift.saturating_add(track.gap.min(0));
            let resumes = std::mem::take(&mut track.resumes);
            self.hand_out(id, held.sample, shift, gap, resumes);
        }
        if let Some(track) = self.tracks.get_mut(&id) {
            if !held.dropped {
                track.gap = track.gap.min(0);
            }
            track.end = Some(held.at.saturating_add(held.lasts));
            track.lasted = held.lasts;
            if lasts_us <= part_us || !track.is_unusual(lasts_us) {
                track.frame = held.lasts;
                track.usual.observe(lasts_us, lasts_us);
            }
        }
        true
    }

    fn hand_out(&mut self, track_id: TrackId, sample: Sample, shift: i64, gap: i64, resumes: bool) {
        let served = self.tracks.values().filter(|t| t.served);
        let reached_us = served.filter_map(|t| Some(t.served_us(t.end?))).min();
        let part_us = self.part_us();
        let rests = self.tracks.get_mut(&track_id).is_some_and(|track| {
            track.served = true;
            std::mem::replace(&mut track.rests, track.usual.0 > part_us)
        });
        self.out.push_back(Out::Sample(Placed {
            track_id,
            sample,
            shift,
            gap,
            resumes,
            rests,
            reached_us,
        }));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::segmenter::program::tests::segmenter_tests::{aac_track_spec, track_spec};

    const VIDEO: u32 = 1;
    const AUDIO: u32 = 2;
    const OTHER: u32 = 3;

    /// What came out, in milliseconds.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    enum Got {
        /// The track, the source's time and the place of a sample, and the gap before it.
        Sample(u32, i64, i64, i64),
        /// Where a break is, and its hole.
        Break(i64, i64),
        Late,
    }

    struct Rig {
        places: Places,
        specs: Vec<TrackSpec>,
        got: Vec<Got>,
        /// How long the samples of a track last, in milliseconds, and how far its clock is off.
        lasts: BTreeMap<u32, i64>,
        off: BTreeMap<u32, i64>,
    }

    impl Rig {
        fn of(tracks: &[u32]) -> Self {
            let specs = tracks.iter().map(|id| match *id {
                VIDEO => track_spec(TrackId::new(*id)),
                _ => aac_track_spec(TrackId::new(*id)),
            });
            let mut rig = Self {
                places: Places::new(Bounds {
                    part_target: Duration::from_millis(500),
                    wait: Duration::from_millis(1500),
                    span: Duration::from_secs(4),
                    samples: NonZeroUsize::new(1000).expect("not zero"),
                    in_parts: true,
                    jump: Some(TimelineJumpConfig::for_profile(
                        broadcast_core::Profile::Server,
                    )),
                }),
                specs: specs.collect(),
                got: Vec::new(),
                lasts: tracks.iter().map(|id| (*id, 100)).collect(),
                off: BTreeMap::new(),
            };
            rig.learn();
            rig
        }

        /// Both tracks have played ten seconds.
        fn playing(tracks: &[u32]) -> Self {
            let mut rig = Self::of(tracks);
            rig.play(0..10_000, 0, &[]);
            rig.got.clear();
            rig
        }

        fn learn(&mut self) {
            let lead = self.specs.first().map(|s| s.track_id);
            self.places.on_tracks(&self.specs, lead, |_| false);
        }

        fn scale(&self, id: u32) -> i64 {
            let spec = self.specs.iter().find(|s| s.track_id == TrackId::new(id));
            i64::from(spec.expect("the track").timescale.get())
        }

        /// A sample of `id` that starts at `at` and lasts `lasts` arrives at `now`.
        fn feed(&mut self, id: u32, at: i64, lasts: i64, now: i64) {
            let scale = self.scale(id);
            let dts = Some((at + self.off.get(&id).copied().unwrap_or(0)) * scale / 1000);
            let lasts = u32::try_from(lasts * scale / 1000).ok();
            let sample = Sample::new(vec![0], dts, dts, lasts, true).expect("timing");
            let now = Instant::from_millis(now as u64);
            assert!(self.places.feed(TrackId::new(id), sample, now));
            self.take();
        }

        fn take(&mut self) {
            while let Some(out) = self.places.poll() {
                let got = match out {
                    Out::Sample(placed) => {
                        let id = placed.track_id.value();
                        let ms = |ticks: i64| (ticks as f64 * 1e3 / self.scale(id) as f64).round();
                        let dts = placed.sample.timing.and_then(|t| t.dts()).expect("a time");
                        let place = ms(dts - placed.shift) as i64;
                        Got::Sample(id, ms(dts) as i64, place, ms(placed.gap) as i64)
                    }
                    Out::Break(b) => {
                        let scale = self.scale(self.places.lead.expect("a lead").value());
                        Got::Break(b.at * 1000 / scale, b.hole.as_millis() as i64)
                    }
                    Out::Late => Got::Late,
                };
                self.got.push(got);
            }
        }

        /// The source goes on over `range`, each track without the ranges that `lost` has for it;
        /// it arrives `late` after its time.
        fn play(&mut self, range: std::ops::Range<i64>, late: i64, lost: &[(u32, i64, i64)]) {
            let ids: Vec<u32> = self.specs.iter().map(|s| s.track_id.value()).collect();
            for at in range.step_by(20) {
                for id in &ids {
                    let gone = lost
                        .iter()
                        .any(|(of, from, to)| of == id && (*from..*to).contains(&at));
                    if at % self.lasts[id] == 0 && !gone {
                        self.feed(*id, at, self.lasts[id], at + late);
                    }
                }
            }
        }

        fn breaks(&self) -> Vec<(i64, i64)> {
            let breaks = self.got.iter().filter_map(|got| match got {
                Got::Break(at, hole) => Some((*at, *hole)),
                _ => None,
            });
            breaks.collect()
        }

        fn gaps(&self, of: u32) -> Vec<(i64, i64)> {
            let gaps = self.got.iter().filter_map(|got| match got {
                Got::Sample(id, at, _, gap) if *id == of && *gap != 0 => Some((*at, *gap)),
                _ => None,
            });
            gaps.collect()
        }

        /// How much the places of a track are behind its source's times, at its last sample.
        fn moved(&self, of: u32) -> i64 {
            let samples = self.got.iter().rev().find_map(|got| match got {
                Got::Sample(id, at, place, _) if *id == of => Some(at - place),
                _ => None,
            });
            samples.expect("a sample")
        }
    }

    #[test]
    fn a_track_without_media_beside_another_has_a_gap() {
        for lost in [VIDEO, AUDIO] {
            for late in [0, 300] {
                let mut rig = Rig::playing(&[VIDEO, AUDIO]);
                rig.play(10_000..20_000, late, &[(lost, 10_000, 18_000)]);
                assert_eq!(rig.breaks(), [], "{lost}");
                assert_eq!(rig.gaps(lost), [(18_000, 8000)], "{lost}");
                assert_eq!((rig.moved(VIDEO), rig.moved(AUDIO)), (0, 0));
            }
        }
    }

    /// Of an outage of both the hole is what neither has, whichever ends or returns first.
    #[test]
    fn an_outage_of_all_is_a_break_with_what_none_of_them_has() {
        for (video, audio, at, hole) in [
            ((10_000, 13_000), (10_000, 13_000), 10_000, 3000),
            ((10_000, 13_000), (11_000, 13_000), 11_000, 2000),
            ((11_000, 14_000), (10_000, 13_000), 11_000, 2000),
            ((10_000, 13_000), (10_000, 14_000), 10_000, 3000),
            ((10_000, 14_000), (10_000, 13_000), 10_000, 3000),
        ] {
            let mut rig = Rig::playing(&[VIDEO, AUDIO]);
            let lost = [(VIDEO, video.0, video.1), (AUDIO, audio.0, audio.1)];
            rig.play(10_000..20_000, 0, &lost);
            assert_eq!(rig.breaks(), [(at, hole)], "{video:?} {audio:?}");
            assert_eq!((rig.moved(VIDEO), rig.moved(AUDIO)), (hole, hole));
        }
    }

    /// The common hole is less than half of what one of them lost: no break, and all in place.
    #[test]
    fn what_mostly_one_track_lost_is_no_break() {
        let mut rig = Rig::playing(&[VIDEO, AUDIO]);
        let lost = [(VIDEO, 10_000, 17_000), (AUDIO, 15_000, 17_000)];
        rig.play(10_000..20_000, 0, &lost);
        assert_eq!(rig.breaks(), []);
        assert_eq!(rig.gaps(VIDEO), [(17_000, 7000)]);
        assert_eq!(rig.gaps(AUDIO), [(17_000, 2000)]);
    }

    /// A picture is stated to last until the next one, with which it comes: beside sound it does,
    /// and in an outage it lasts a frame.
    #[test]
    fn the_last_picture_before_an_outage_lasts_a_frame() {
        for (sound_is_back, breaks) in [(10_000, vec![]), (15_000, vec![(10_000, 5000)])] {
            let mut rig = Rig::playing(&[VIDEO, AUDIO]);
            rig.lasts.insert(VIDEO, 1_000_000);
            rig.play(10_000..15_000, 0, &[(AUDIO, 10_000, sound_is_back)]);
            rig.lasts.insert(VIDEO, 100);
            rig.got.retain(|got| !matches!(got, Got::Sample(VIDEO, ..)));
            rig.places
                .tracks
                .get_mut(&TrackId::new(VIDEO))
                .expect("it")
                .end = Some(9_900 * rig.scale(VIDEO) / 1000);
            rig.feed(VIDEO, 9_900, 5100, 15_000);
            rig.play(15_000..17_000, 0, &[]);
            assert_eq!(rig.breaks(), breaks, "{sound_is_back}");
            let hole = breaks.first().map_or(0, |b| b.1);
            assert_eq!((rig.moved(VIDEO), rig.moved(AUDIO)), (hole, hole));
        }
    }

    /// One of them comes back so late that it is not waited for: the other goes on.
    #[test]
    fn a_track_that_does_not_come_back_is_waited_for_a_while_only() {
        let mut rig = Rig::playing(&[VIDEO, AUDIO]);
        let lost = [(VIDEO, 10_000, 30_000), (AUDIO, 10_000, 13_000)];
        rig.play(10_000..14_500, 0, &lost);
        assert_eq!(rig.got, []);
        rig.play(14_500..15_000, 0, &lost);
        assert_eq!(rig.gaps(AUDIO), [(13_000, 3000)]);
        rig.play(15_000..32_000, 0, &lost);
        assert_eq!(rig.breaks(), []);
        assert_eq!(rig.gaps(VIDEO), [(30_000, 20_000)]);
        assert_eq!((rig.moved(VIDEO), rig.moved(AUDIO)), (0, 0));
    }

    #[test]
    fn a_jump_of_both_is_a_break_without_a_hole() {
        for by in [30_000, 1500, -15_000, -5000] {
            for late in [0, 300] {
                let mut rig = Rig::playing(&[VIDEO, AUDIO]);
                let mut arrivals = Vec::new();
                for at in (10_000..20_000).step_by(100) {
                    for id in [VIDEO, AUDIO] {
                        let stamp = if at < 15_000 { at } else { at + by };
                        let now = at + if id == AUDIO { late } else { 0 };
                        arrivals.push((now, id, stamp));
                    }
                }
                arrivals.sort_by_key(|a| a.0);
                for (now, id, at) in arrivals {
                    rig.feed(id, at, 100, now);
                }
                assert_eq!(rig.breaks(), [(15_000, 0)], "{by} {late}");
                assert_eq!((rig.gaps(VIDEO), rig.gaps(AUDIO)), (vec![], vec![]));
                assert_eq!((rig.moved(VIDEO), rig.moved(AUDIO)), (by, by));
            }
        }
    }

    /// A source that starts again and again, its sound a little longer than its pictures each
    /// time: the two stay as they are, and nothing adds up.
    #[test]
    fn tracks_of_different_length_in_a_loop_do_not_drift() {
        let mut rig = Rig::playing(&[VIDEO, AUDIO]);
        for turn in 1..=8 {
            let now = turn * 10_000;
            rig.feed(AUDIO, 10_000, 100, now);
            for at in (0..10_000).step_by(100) {
                for id in [VIDEO, AUDIO] {
                    rig.feed(id, at, 100, now + at);
                }
            }
        }
        assert_eq!(rig.breaks().len(), 8);
        assert_eq!(rig.moved(VIDEO), rig.moved(AUDIO));
    }

    #[test]
    fn one_wrong_time_moves_nothing() {
        for by in [1500, 80_000, -2000] {
            for id in [VIDEO, AUDIO] {
                let mut rig = Rig::playing(&[VIDEO, AUDIO]);
                for at in (10_000..20_000).step_by(100) {
                    for track in [VIDEO, AUDIO] {
                        let wrong = track == id && at == 15_000;
                        rig.feed(track, at + if wrong { by } else { 0 }, 100, at);
                    }
                }
                assert_eq!(rig.breaks(), [], "{by} {id}");
                assert_eq!((rig.gaps(VIDEO), rig.gaps(AUDIO)), (vec![], vec![]));
                assert_eq!((rig.moved(VIDEO), rig.moved(AUDIO)), (0, 0));
            }
        }
    }

    /// Without a silence and without a step nothing waits, however long a picture lasts.
    #[test]
    fn nothing_waits_in_a_source_without_a_loss() {
        for picture in [100, 1000, 5000] {
            let mut rig = Rig::of(&[VIDEO, AUDIO]);
            for at in (0..30_000).step_by(100) {
                rig.feed(AUDIO, at, 100, at + 100);
                if (at + 100) % picture == 0 {
                    rig.feed(VIDEO, at + 100 - picture, picture, at + 100);
                }
                let waiting = rig.places.tracks.values().map(|t| t.waits.len());
                assert_eq!(waiting.sum::<usize>(), 0, "{picture} at {at}");
            }
            assert_eq!(rig.breaks(), []);
        }
    }

    /// Of two sounds beside a picture one is lost, the picture too: the other has media.
    #[test]
    fn an_outage_of_some_of_three_is_no_break() {
        let mut rig = Rig::playing(&[VIDEO, AUDIO, OTHER]);
        let lost = [(VIDEO, 11_000, 14_000), (AUDIO, 11_000, 14_000)];
        rig.play(10_000..20_000, 0, &lost);
        assert_eq!(rig.breaks(), []);
        for id in [VIDEO, AUDIO, OTHER] {
            assert_eq!(rig.moved(id), 0, "{id}");
        }
    }

    #[test]
    fn one_track_alone_breaks_at_a_jump_only() {
        for (now, breaks, gaps) in [
            (13_000, vec![], vec![(13_000, 3000)]),
            (10_000, vec![], vec![(13_000, 3000)]),
        ] {
            let mut rig = Rig::playing(&[VIDEO]);
            for n in 0..20 {
                rig.feed(VIDEO, 13_000 + n * 100, 100, now + n * 100);
            }
            assert_eq!((rig.breaks(), rig.gaps(VIDEO)), (breaks, gaps), "{now}");
        }
        for to in [40_000, 0] {
            let mut rig = Rig::playing(&[VIDEO]);
            for n in 0..20 {
                rig.feed(VIDEO, to + n * 100, 100, 10_000 + n * 100);
            }
            assert_eq!(rig.breaks(), [(10_000, 0)], "{to}");
        }
    }

    #[test]
    fn a_reported_step_is_a_break_unless_the_others_have_media_for_it() {
        let mut rig = Rig::playing(&[VIDEO, AUDIO]);
        rig.places.break_reported();
        rig.play(12_000..14_000, -2000, &[]);
        assert_eq!(rig.breaks(), [(10_000, 0)]);
        assert_eq!((rig.moved(VIDEO), rig.moved(AUDIO)), (2000, 2000));
    }

    #[test]
    fn a_track_that_replaces_another_goes_on_where_that_one_ended() {
        let mut rig = Rig::playing(&[VIDEO, AUDIO]);
        rig.specs[1] = aac_track_spec(TrackId::new(OTHER));
        rig.lasts.insert(OTHER, 100);
        rig.learn();
        rig.play(10_000..12_000, 0, &[(OTHER, 10_000, 11_000)]);
        assert_eq!(rig.gaps(OTHER), [(11_000, 1000)]);
        assert_eq!((rig.moved(VIDEO), rig.moved(OTHER)), (0, 0));
    }

    /// A track whose first sample is from before a cut, behind it, or on a clock of its own.
    #[test]
    fn a_track_that_joins_is_as_far_from_the_others_as_in_the_source() {
        for (from, moved, late) in [(16_000, 3000, 0), (9000, 3000, 10)] {
            let mut rig = Rig::playing(&[VIDEO, AUDIO]);
            rig.specs.push(aac_track_spec(TrackId::new(OTHER)));
            rig.lasts.insert(OTHER, 100);
            let both = [
                (VIDEO, 10_000, 13_000),
                (AUDIO, 10_000, 13_000),
                (OTHER, 0, 20_000),
            ];
            rig.play(10_000..14_000, 0, &both);
            rig.learn();
            for at in (from..18_000).step_by(100) {
                rig.feed(OTHER, at, 100, 14_000);
            }
            assert_eq!(rig.moved(OTHER), moved, "{from}");
            let of_none = rig.got.iter().filter(|got| **got == Got::Late).count();
            assert!(of_none >= late, "{from}: {of_none}");
        }
        let mut rig = Rig::playing(&[VIDEO, AUDIO]);
        rig.specs.push(aac_track_spec(TrackId::new(OTHER)));
        rig.learn();
        rig.feed(OTHER, 500_000, 100, 10_000);
        assert_eq!(rig.moved(OTHER), 490_000);
    }

    /// The time of samples that the programme leaves out is a gap.
    #[test]
    fn the_time_of_dropped_samples_is_a_gap() {
        let mut rig = Rig::playing(&[VIDEO, AUDIO]);
        rig.play(10_000..11_000, 0, &[(VIDEO, 10_000, 10_500)]);
        assert_eq!(rig.gaps(VIDEO), [(10_500, 500)]);
        let scale = rig.scale(VIDEO);
        for at in [11_000, 11_100] {
            let dts = Some(at * scale / 1000);
            let lasts = u32::try_from(scale / 10).ok();
            let sample = Sample::new(vec![0], dts, dts, lasts, true).expect("timing");
            let now = Instant::from_millis(at as u64);
            rig.places.dropped(TrackId::new(VIDEO), &sample, now);
        }
        rig.feed(AUDIO, 11_000, 100, 11_200);
        rig.feed(AUDIO, 11_100, 100, 11_200);
        rig.feed(VIDEO, 11_200, 100, 11_200);
        assert_eq!(rig.gaps(VIDEO), [(10_500, 500), (11_200, 200)]);
        assert_eq!(rig.moved(VIDEO), 0);
    }
}
