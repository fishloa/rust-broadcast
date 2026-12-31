//! Where every sample of a programme goes on one timeline that never jumps.
//!
//! A sample's place is its source's time less one number for the whole programme. That number
//! changes at a cut only ([`Side`]), which the tracks take together: where the source's clock jumps, or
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
//! When a sample arrived says two things: whether a step can be lost media at all, and for how
//! long a track that is silent is waited for.

use std::collections::VecDeque;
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
/// How many sides are kept for a track that returns, or whose first sample is from before a cut.
const KEPT_SIDES: usize = 16;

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
    /// The segments are cut in parts, also without the leading track, and end at a hole. Else they
    /// go on up to a picture that one can start with: a hole is a gap in each of their tracks.
    pub(super) in_parts: bool,
    /// Which steps are a jump where one track takes them alone; `None` states no jump.
    pub(super) jump: Option<TimelineJumpConfig>,
}

fn micros(time: Duration) -> i128 {
    i128::try_from(time.as_micros()).unwrap_or(i128::MAX)
}

/// The time from `then` until `now`.
fn after(then: Instant, now: Instant) -> Duration {
    now.saturating_duration_since(then)
}

fn in_ticks(ticks: i64, from: Timescale, to: Timescale) -> i64 {
    let ticks = rescale(i128::from(ticks), from, to, Rounding::Nearest);
    i64::try_from(ticks).unwrap_or(0)
}

fn in_us(ticks: i64, scale: Timescale) -> i128 {
    let ticks = i128::from(ticks);
    rescale(ticks, scale, Timescale::MICROS, Rounding::Nearest)
}

fn ticks_of(us: i128, scale: Timescale) -> i64 {
    let ticks = rescale(us, Timescale::MICROS, scale, Rounding::Nearest);
    i64::try_from(ticks).unwrap_or(0)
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

impl Silence {
    fn is_usual(&self) -> bool {
        self.lasted_us <= 2 * self.before_us
    }
}

impl Heard {
    /// The silence that ends now, or did within the last `short`.
    fn at(&mut self, now: Instant, short: Duration) -> Silence {
        let since = |then: Option<Instant>| then.map(|then| after(then, now));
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
    /// For how long its track had nothing before it, and usually has.
    silent_us: i128,
    usually_us: i128,
    /// For how much longer than usual the programme had nothing.
    nothing_us: i128,
    /// Where the others had got, in microseconds of the programme; unknown for what comes with the
    /// first sample of its track, which says nothing about where that usually is.
    others_us: Option<i128>,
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
    id: TrackId,
    timescale: Timescale,
    is_video: bool,
    /// It has a playlist of its own, whose segments wait for it.
    followed: bool,
    /// What is taken from its times, and the part of it that is this track's alone.
    shift: i64,
    own_us: i128,
    /// The holes before it, and how many cuts it has come through.
    holes_us: i128,
    side: u64,
    /// Where its last sample ends on the source's clock.
    end: Option<i64>,
    /// How long that one lasts, and the last one that lasted as long as they usually do.
    lasted: i64,
    frame: i64,
    /// Where that one would end if it lasted as long as those before it: it was handed out as it
    /// is stated, far longer, and the next one says whether that was so.
    in_doubt: Option<i64>,
    /// The segmenter does not hold what that one is stated longer: a break cannot end it.
    whole: bool,
    /// Its samples are further apart than a part lasts, or were before the last time without one.
    rests: bool,
    /// A sample of it was handed out.
    served: bool,
    /// Time without a sample before the next one; below zero what it is served behind its place,
    /// which its next gap makes up for.
    gap: i64,
    /// That time is as long as its samples are apart at times.
    rested: bool,
    /// What its samples start later than they follow each other, where that is no step: a gap once
    /// it is as long as a sample.
    drift: i64,
    /// The longest sample or time without one, the furthest behind the others, lately.
    usual: Lately,
    behind: Lately,
    heard: Heard,
    first: Option<Instant>,
    /// The source said that its timeline breaks before the next sample.
    reported: bool,
    /// Its next sample is its first one behind a break.
    resumes: bool,
    /// Where its samples may begin at the earliest, in microseconds of the programme: what is
    /// before that has no segment any more, or its own media.
    from_us: Option<i128>,
    waits: VecDeque<Held>,
    /// Where the samples that wait end, from the first one to the first step among them.
    run_end: Option<i64>,
}

impl Track {
    fn new(id: TrackId, timescale: Timescale, is_video: bool) -> Self {
        Self {
            id,
            timescale,
            is_video,
            followed: false,
            shift: 0,
            own_us: 0,
            holes_us: 0,
            side: 0,
            end: None,
            lasted: 0,
            frame: 0,
            in_doubt: None,
            whole: false,
            rests: false,
            served: false,
            gap: 0,
            rested: false,
            drift: 0,
            usual: Lately::default(),
            behind: Lately::default(),
            heard: Heard::default(),
            first: None,
            reported: false,
            resumes: false,
            from_us: None,
            waits: VecDeque::new(),
            run_end: None,
        }
    }

    fn us(&self, ticks: i64) -> i128 {
        in_us(ticks, self.timescale)
    }

    fn ticks(&self, us: i128) -> i64 {
        ticks_of(us, self.timescale)
    }

    /// The place of a time of the source's clock, in microseconds.
    fn place_us(&self, at: i64) -> i128 {
        self.us(at.saturating_sub(self.shift))
    }

    /// What to take from the times of its samples for the programme's: a hole stays in them, a jump
    /// of the clock does not.
    fn jumped(&self) -> i64 {
        self.shift.saturating_sub(self.ticks(self.holes_us))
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

    /// Whether a sample at `at` goes on from the last one: where that does not say how long it lasts,
    /// for as long as is usual.
    fn follows(&self, at: i64) -> bool {
        self.end.is_none_or(|end| {
            let open =
                self.lasted == 0 && at >= end && !self.is_unusual(self.us(at.saturating_sub(end)));
            open || self.meet(at, end)
        })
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
        let (to, by) = (held.at, By::LengthOfLast);
        if let Some(from) = self.in_doubt {
            return Some(Absence { from, to, by });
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

    /// Whether a time of `lasts_us` without a sample of it is a still picture as it has them, longer
    /// than a part: the parts wait for the next one.
    fn rests_for(&self, lasts_us: i128, part_us: i128) -> bool {
        lasts_us > part_us && !self.is_unusual(lasts_us)
    }

    fn lasts_us(&self, absence: &Absence) -> i128 {
        self.us(absence.to.saturating_sub(absence.from))
    }

    /// For how long media of the track may have been lost before the first sample that waits: the
    /// silence, and as much more as it usually has nothing. The silence before its first sample
    /// counts there: a healthy track that opens late comes in as long steps, which are no jumps.
    fn lost_us(&self) -> i128 {
        let first = self.waits.front();
        first.map_or(0, |held| held.silent_us + held.usually_us)
    }

    /// Whether what did not arrive may be what it has no media for.
    fn may_be_lost(&self, absence: &Absence, slack_us: i128) -> bool {
        !self.reported && (0..=self.lost_us() + slack_us).contains(&self.lasts_us(absence))
    }

    /// Whether the next sample goes on from the first one that waits, not from the one before it.
    fn is_confirmed(&self) -> Option<bool> {
        let (first, next) = (self.waits.front()?, self.waits.get(1)?);
        let after = |at: i64| self.meet(next.at, at.saturating_add(first.lasts));
        let goes_back = |end: i64| self.meet(next.at, end) || after(end);
        Some(after(first.at) || !self.end.is_some_and(goes_back))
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
        let end = self.absence(part_us).map(|absence| absence.from);
        Some(self.place_us(end.or(self.run_end).or(self.end)?))
    }

    /// The first sample that waits goes where the track ended.
    fn put_back(&mut self) {
        if let Some((held, end)) = self.waits.front_mut().zip(self.end) {
            if let Some(timing) = &mut held.sample.timing {
                timing.shift(end.saturating_sub(held.at));
            }
            held.at = end;
            self.find_run_end();
        }
    }

    /// The first sample that waits lasts as long as those before it, whatever it is stated to.
    fn end_at_a_frame(&mut self) {
        if let Some(held) = self.waits.front_mut()
            && let Some(timing) = &mut held.sample.timing
            && let Some(frame) = u32::try_from(self.frame).ok().and_then(NonZeroU32::new)
        {
            *timing = timing.with_duration(frame);
            held.lasts = self.frame;
        }
    }

    /// The sample at `at`, which waits no more, has no place: its time is a gap.
    fn leave_out(&mut self, at: i64, lasts: i64) {
        self.gap = self.gap.saturating_add(lasts);
        self.end = Some(at.saturating_add(lasts));
        self.lasted = lasts;
        self.find_run_end();
    }

    /// The track goes on behind the cut that `side` begins at, `own_us` off it.
    fn stand_on(&mut self, side: &Side, own_us: i128) {
        self.side = side.number;
        self.holes_us = side.holes_us;
        self.own_us = own_us;
        self.shift = self.ticks(side.shift_us + own_us);
    }

    /// The next sample is known to be at `at`, whatever is before it.
    fn goes_on_at(&mut self, at: i64) {
        self.end = Some(at);
        self.in_doubt = None;
        self.reported = false;
        self.find_run_end();
    }

    /// The same track counted in another timescale.
    fn in_timescale(mut self, timescale: Timescale) -> Self {
        let from = self.timescale;
        let moved = |ticks: i64| in_ticks(ticks, from, timescale);
        self.shift = moved(self.shift);
        self.end = self.end.map(moved);
        self.run_end = self.run_end.map(moved);
        self.in_doubt = self.in_doubt.map(moved);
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

/// The programme's timeline between two cuts.
#[derive(Clone, Copy, Default)]
struct Side {
    /// How many cuts are before it.
    number: u64,
    /// Where on the timeline it begins, in microseconds, if at a cut.
    begins_us: Option<i128>,
    /// What is taken from the source's times on it, in microseconds.
    shift_us: i128,
    /// The time for which no track had media, before all breaks up to it.
    holes_us: i128,
    /// It begins where the source's clock jumped, not behind a hole.
    jumped: bool,
    /// The playlist has a break before it.
    stated: bool,
}

/// A sample in its place.
pub(super) struct Placed {
    pub(super) track_id: TrackId,
    pub(super) sample: Sample,
    /// Its track has a place of its own, not that of the leading one.
    pub(super) clocked: bool,
    /// What to take from its times, in ticks of its track.
    pub(super) shift: i64,
    /// For how many ticks its track had no media before it.
    pub(super) gap: i64,
    /// Its track comes to the programme's last break with it.
    pub(super) resumes: bool,
    /// The samples of its track are usually further apart than a part lasts, as still pictures
    /// are: one that comes when its time was served without it is shown for the rest of that.
    pub(super) rests: bool,
    /// The time without media before it, and its own length, are those of still pictures as its
    /// track has them.
    pub(super) rested: bool,
    pub(super) still: bool,
    /// Where the programme had got before it, in microseconds.
    pub(super) reached_us: Option<i128>,
}

impl Placed {
    /// Where it is on the programme's timeline, in ticks of its track.
    pub(super) fn at(&self) -> Option<i64> {
        let dts = self.sample.timing.and_then(|t| t.dts())?;
        Some(dts.saturating_sub(self.shift))
    }

    /// The sample with its times on the programme's timeline.
    pub(super) fn on_programme_time(mut self) -> Sample {
        if let Some(timing) = &mut self.sample.timing {
            timing.shift(self.shift.saturating_neg());
        }
        self.sample
    }
}

/// The programme breaks after all samples handed out before.
pub(super) struct Break {
    /// The time for which no track had media.
    pub(super) hole: Duration,
    /// Where it is on the programme's timeline, before the hole, in ticks of the leading track.
    pub(super) at: i64,
    /// For how many ticks the leading track had no media before it.
    pub(super) gap: i64,
    /// The presentation time on the clock of the leading track that the programme goes on at.
    pub(super) opens: i64,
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
    tracks: Vec<Track>,
    /// The track that the segments are cut by.
    lead: Option<TrackId>,
    /// The last sides of the programme's cuts; none before the first sample.
    sides: VecDeque<Side>,
    /// What the segmenter's parts last at most: whole pictures, so it may be more than asked for.
    longest_part: Duration,
    /// It holds what a picture is stated longer than the ones before it.
    holds: bool,
    heard: Heard,
    /// When something arrived before now: what comes at once says nothing by its order, and a
    /// source fetched in pieces is not silent between two of them.
    before: Option<Instant>,
    /// When the programme began, or came back after an unusual silence.
    back: Option<Instant>,
    /// The source has ended: nothing is waited for.
    ending: bool,
    out: VecDeque<Out>,
    /// The samples that go with the leading track.
    beside: VecDeque<(TrackId, Timescale, Sample)>,
}

impl Places {
    pub(super) fn new(bounds: Bounds) -> Self {
        Self {
            bounds,
            tracks: Vec::new(),
            lead: None,
            sides: VecDeque::new(),
            longest_part: bounds.part_target,
            holds: bounds.in_parts,
            heard: Heard::default(),
            before: None,
            back: None,
            ending: false,
            out: VecDeque::new(),
            beside: VecDeque::new(),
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
        let media: Vec<&TrackSpec> = specs.iter().filter(media).collect();
        let had = std::mem::take(&mut self.tracks);
        let same =
            |t: &Track, s: &TrackSpec| t.id == s.track_id && t.is_video == s.config.is_video();
        let stays = |t: &Track| media.iter().any(|s| same(t, s));
        let (mut stay, mut left): (Vec<_>, Vec<_>) = had.into_iter().partition(stays);
        let is_new = |s: &&&TrackSpec| !stay.iter().any(|t| same(t, s));
        let new: Vec<&TrackSpec> = media.iter().filter(is_new).copied().collect();
        for spec in &media {
            let is_video = spec.config.is_video();
            let of_kind = |t: &Track| t.is_video == is_video;
            let come = new.iter().filter(|s| s.config.is_video() == is_video);
            let replaces = come.count() == 1 && left.iter().filter(|t| of_kind(t)).count() == 1;
            let track = if let Some(known) = stay.iter().position(|t| same(t, spec)) {
                stay.swap_remove(known)
            } else if let Some(gone) = left.iter().position(|t| replaces && of_kind(t)) {
                left.swap_remove(gone)
            } else {
                Track::new(spec.track_id, spec.timescale, is_video)
            };
            let mut track = track.in_timescale(spec.timescale);
            track.id = spec.track_id;
            track.followed = followed(spec.track_id);
            self.tracks.push(track);
        }
    }

    /// The segmenter cuts parts of up to `part`, and `holds` or not what a picture lasts longer.
    pub(super) fn parts_last(&mut self, part: Duration, holds: bool) {
        self.longest_part = part;
        self.holds = holds;
    }

    /// The source said that its timeline breaks: a step of a track's next sample is no lost media.
    pub(super) fn break_reported(&mut self) {
        for track in self.tracks.iter_mut().filter(|t| t.end.is_some()) {
            track.reported = true;
        }
    }

    /// Place `sample` of `id`, and hand out with [`Self::poll`] what waits no more.
    pub(super) fn feed(&mut self, id: TrackId, sample: Sample, now: Instant) {
        self.push(id, sample, now, false);
    }

    /// The programme leaves out `sample` of `id`: its time is a gap.
    pub(super) fn dropped(&mut self, id: TrackId, sample: &Sample, now: Instant) {
        if self.tracks.iter().any(|t| t.id == id && t.end.is_some()) {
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
        while let Some(n) = self.tracks.iter().position(|t| !t.waits.is_empty()) {
            match self.tracks[n].absence(self.part_us()) {
                Some(absence) => self.take_alone(n, absence),
                None => _ = self.hand_out_first(n),
            }
            self.settle();
        }
        self.ending = false;
    }

    /// Whether the samples that wait are only of tracks that `stay`.
    pub(super) fn waits_for_only(&self, stay: impl Fn(TrackId) -> bool) -> bool {
        self.tracks.iter().all(|t| t.waits.is_empty() || stay(t.id))
    }

    /// Whether another track than `id` has started.
    pub(super) fn has_others(&self, id: TrackId) -> bool {
        let n = self.tracks.iter().position(|t| t.id == id);
        n.is_some_and(|n| self.others(n).next().is_some())
    }

    /// Hand out `sample` of a track that has no place of its own (data, subtitles) once it is known
    /// where the leading one goes on: it goes with that.
    pub(super) fn feed_beside(&mut self, id: TrackId, timescale: Timescale, sample: Sample) {
        self.beside.push_back((id, timescale, sample));
        self.hand_out_beside();
    }

    fn hand_out_beside(&mut self) {
        let waits = self
            .lead()
            .is_some_and(|n| !self.tracks[n].waits.is_empty());
        let most = self.bounds.samples.get();
        while (!waits || self.beside.len() > most)
            && let Some((track_id, timescale, sample)) = self.beside.pop_front()
        {
            let at = sample.timing.and_then(|t| t.dts().or(t.pts()));
            let lead = self.lead().map(|n| &self.tracks[n]);
            let shift = lead.zip(at).map_or(0, |(lead, at)| {
                let at_us = in_us(at, timescale) - lead.own_us;
                match self
                    .side_of(at_us, 0)
                    .filter(|side| side.number < lead.side)
                {
                    Some(side) => ticks_of(side.shift_us - side.holes_us, timescale),
                    None => in_ticks(lead.jumped(), lead.timescale, timescale),
                }
            });
            self.out.push_back(Out::Sample(Placed {
                track_id,
                sample,
                shift,
                clocked: false,
                gap: 0,
                resumes: false,
                rests: false,
                rested: false,
                still: false,
                reached_us: None,
            }));
        }
    }

    /// The leading track has been silent for as long as one is waited for: where it would be on the
    /// programme's timeline, in its ticks, if it were as far behind the track furthest ahead as it
    /// was at most lately, when that is more than a part target beyond `ends`, where its parts
    /// end.
    pub(super) fn lead_is_due(&self, ends: Option<i64>) -> Option<i64> {
        let n = self.lead()?;
        let lead = &self.tracks[n];
        // While samples wait, a break may come before them, and the segment before it says so.
        let waits = self.tracks.iter().any(|t| !t.waits.is_empty());
        if waits || self.quiet_us(lead, None) < micros(self.bounds.wait) {
            return None;
        }
        let part_us = self.part_us();
        // A sample that lasts longer than a part counts as a part: the others are not that much
        // behind when it comes.
        let sure_us = |t: &Track| Some(t.reach_us(part_us)? - (t.us(t.lasted) - part_us).max(0));
        let sure_us = self.others(n).filter_map(sure_us).max()?;
        let due_us = sure_us - lead.behind.0;
        let ends_us = ends.map(|ends| lead.us(ends) - lead.holes_us);
        let ends_us = ends_us.or(lead.end_us())?;
        let leads = ends_us < due_us - part_us && lead.is_unusual(due_us - ends_us);
        leads.then(|| lead.ticks(due_us + lead.holes_us))
    }

    fn lead(&self) -> Option<usize> {
        self.tracks.iter().position(|t| Some(t.id) == self.lead)
    }

    /// The side of the last cut.
    fn side(&self) -> Side {
        self.sides.back().copied().unwrap_or_default()
    }

    fn part_us(&self) -> i128 {
        micros(self.bounds.part_target)
    }

    /// The tracks other than the one at `n` that have started and have come through the same cuts.
    fn others(&self, n: usize) -> impl Iterator<Item = &Track> {
        let own = &self.tracks[n];
        let beside = |t: &&Track| t.id != own.id && t.end.is_some() && t.side == own.side;
        self.tracks.iter().filter(beside)
    }

    /// Where the track furthest ahead of those that have come through all cuts has got.
    fn furthest_us(&self) -> Option<i128> {
        let part_us = self.part_us();
        let number = self.side().number;
        let started = self.tracks.iter().filter(|t| t.end.is_some());
        let ahead = started.filter(|t| t.side == number);
        ahead.filter_map(|t| t.reach_us(part_us)).max()
    }

    fn push(&mut self, id: TrackId, sample: Sample, now: Instant, dropped: bool) {
        let Some(n) = self.tracks.iter().position(|t| t.id == id) else {
            return;
        };
        let Some(at) = sample.timing.and_then(|t| t.dts()) else {
            self.hand_out(n, sample, self.tracks[n].shift, 0);
            return;
        };
        let (part_us, short) = (self.part_us(), self.bounds.part_target);
        let furthest_us = self.others(n).filter_map(|t| t.reach_us(part_us)).max();
        if self.heard.last != Some(now) {
            self.before = self.heard.last;
        }
        let nothing = self.heard.at(now, short);
        if self.back.is_none() || (self.heard.ended == Some(now) && !nothing.is_usual()) {
            self.back = Some(now);
        }
        let shift_us = self.side().shift_us;
        let track = &mut self.tracks[n];
        let first = *track.first.get_or_insert(now);
        let silence = track.heard.at(now, short);
        let lasts = i64::from(sample.timing.and_then(|t| t.duration()).unwrap_or(0));
        if track.waits.is_empty() && track.follows(at) && silence.is_usual() {
            let starts_us = track.us(at) - shift_us;
            let place_us = track.end.map_or(starts_us, |_| track.place_us(at));
            let behind_us = furthest_us.map_or(0, |us| us - place_us).max(0);
            track.behind.observe(behind_us, track.us(lasts));
        }
        track.waits.push_back(Held {
            sample,
            at,
            lasts,
            silent_us: silence.lasted_us,
            usually_us: track.heard.usually.0,
            nothing_us: (nothing.lasted_us - nothing.before_us).max(0),
            others_us: furthest_us.filter(|_| first < now),
            dropped,
        });
        track.find_run_end();
        if track.waits.len() >= self.bounds.samples.get() {
            self.release();
        } else {
            self.settle();
        }
    }

    /// Hand out every sample whose place is known, the earliest first.
    fn settle(&mut self) {
        loop {
            let first = |(n, t): (usize, &Track)| Some((t.place_us(t.waits.front()?.at), n));
            let waiting = self.tracks.iter().enumerate().filter_map(first);
            let mut waiting: Vec<(i128, usize)> = waiting.collect();
            waiting.sort_unstable();
            let moved = waiting.into_iter().any(|(_, n)| self.advance(n));
            if !moved && !self.cut_together() {
                return self.hand_out_beside();
            }
        }
    }

    /// Take the first sample that waits of the track at `n` a step on; `false` when it goes on
    /// waiting.
    fn advance(&mut self, n: usize) -> bool {
        let track = &self.tracks[n];
        let Some(at) = track.waits.front().map(|held| held.at) else {
            return false;
        };
        let behind = track.end.is_none() || track.side < self.side().number;
        if behind && self.join(n) {
            return true;
        }
        let Some(absence) = self.tracks[n].absence(self.part_us()) else {
            let goes_on = !self.leads_a_gap(n) || self.others_have_come_to(n, at);
            return goes_on && self.hand_out_first(n);
        };
        match self.judge(n, &absence) {
            // The others had media for it: they are behind the next cut.
            Verdict::Common if behind => self.take_alone(n, absence),
            Verdict::Wait | Verdict::Common => return false,
            Verdict::Gap => self.leave_gap(n, &absence),
            Verdict::Jump => self.jump(n, absence),
            Verdict::WrongTime => self.tracks[n].put_back(),
        }
        true
    }

    /// The parts for a time without the leading track, or in which it holds one picture, hold what
    /// the tracks in its segments have for it: the leading track goes on when that is there.
    fn leads_a_gap(&self, n: usize) -> bool {
        let track = &self.tracks[n];
        self.bounds.in_parts
            && Some(track.id) == self.lead
            && (track.gap > 0 || track.us(track.lasted) > micros(self.longest_part))
    }

    fn others_have_come_to(&self, n: usize, at: i64) -> bool {
        let (track, part_us) = (&self.tracks[n], self.part_us());
        let (at_us, wait_us) = (track.place_us(at), micros(self.bounds.wait));
        let come = |other: &Track| {
            let steps_to = other.absence(part_us).map(|absence| absence.to);
            let over = steps_to.is_some_and(|to| other.place_us(to) >= at_us);
            over || other.end_us().is_none_or(|us| us >= at_us)
        };
        let mut shares = self.others(n).filter(|other| !other.followed);
        shares.all(|other| come(other) || self.is_given_up(other, track, at, wait_us))
    }

    /// For how long nothing of `track` has arrived, since `back` at most, while the programme did.
    fn quiet_us(&self, track: &Track, back: Option<Instant>) -> i128 {
        let until = match (self.heard.last, self.before) {
            (Some(now), Some(before)) if after(before, now) > self.bounds.part_target => before,
            (now, before) => match now.filter(|_| before.is_some()) {
                Some(now) => now,
                None => return 0,
            },
        };
        let since = track.heard.last.max(back);
        since.map_or(0, |since| micros(after(since, until)))
    }

    /// Whether `other` is waited for no longer by `track`, whose samples wait since `at`: it has
    /// been silent for more than `most_us`, or they are too many.
    fn is_given_up(&self, other: &Track, track: &Track, at: i64, most_us: i128) -> bool {
        let quiet_us = self.quiet_us(other, self.back);
        let waits = track.run_end.map_or(0, |end| end.saturating_sub(at));
        self.ending
            || (other.waits.is_empty() && quiet_us > most_us)
            || track.us(waits) > most_us.max(micros(self.bounds.span))
    }

    /// For how long a silent track is waited for: what it usually comes behind, and then some.
    fn patience_us(&self, track: &Track) -> i128 {
        micros(self.bounds.wait) + track.behind.0
    }

    /// Nothing of `other` arrived for longer than it usually does not, until now or just before.
    fn is_silent(&self, other: &Track) -> bool {
        let (part_us, heard) = (self.part_us(), &other.heard);
        let since = heard.last.zip(self.heard.last);
        since.is_some_and(|(then, now)| micros(after(then, now)) > part_us + heard.usually.0)
            || heard.silence.lasted_us > part_us + heard.silence.before_us
    }

    fn judge(&self, n: usize, absence: &Absence) -> Verdict {
        let (track, part_us) = (&self.tracks[n], self.part_us());
        let lasts_us = track.lasts_us(absence);
        let (forward, steps) = (lasts_us > 0, absence.by == By::Step);
        let may_be_lost = track.may_be_lost(absence, JITTER_US);
        if absence.by == By::Length && !may_be_lost {
            // The source knew it before that time had passed, or, where that is long enough for a
            // jump, its clock did: then the next sample comes at once.
            let part_us = micros(self.longest_part);
            let over = self.ending || self.quiet_us(track, None) > part_us;
            let passed = |next: &Held| next.silent_us + next.usually_us + JITTER_US >= lasts_us;
            let jumps = |jump: TimelineJumpConfig| lasts_us > micros(jump.forward_slack);
            let jumps = self.bounds.jump.is_some_and(jumps);
            match track.waits.get(1) {
                Some(next) if jumps && !passed(next) => {}
                None if jumps && !over => return Verdict::Wait,
                _ => return Verdict::Gap,
            }
        }
        if steps && !track.reported && !may_be_lost {
            let over = self.ending || self.quiet_us(track, None) > self.patience_us(track);
            match track.is_confirmed() {
                Some(true) => {}
                None if !over => return Verdict::Wait,
                _ => return Verdict::WrongTime,
            }
        }
        if forward && steps && !track.reported && !track.is_unusual(lasts_us) {
            return Verdict::Gap;
        }
        if self.joins(n, absence).is_some() {
            return Verdict::Jump;
        }
        let (clock_steps, alone) = match absence.by {
            By::Step | By::Length if !may_be_lost => self.clock_steps(n, absence),
            _ => (false, false),
        };
        if alone {
            return Verdict::Jump;
        }
        let mut from_us = track.place_us(absence.from);
        let mut to_us = track.place_us(absence.to);
        let (mut alone, mut awaited, mut all_silent) = (true, false, true);
        for other in self.others(n) {
            from_us = from_us.max(other.reach_us(part_us).unwrap_or(from_us));
            if let Some(also) = other.absence(part_us) {
                alone = false;
                if other.lasts_us(&also) > 0 {
                    to_us = to_us.min(other.place_us(also.to));
                }
            } else if !self.is_given_up(other, track, absence.to, self.patience_us(other)) {
                (alone, awaited) = (false, true);
                all_silent &= self.is_silent(other);
            }
        }
        // A track that is announced and has had no sample yet may jump too.
        let wait_us = micros(self.bounds.wait);
        let comes = |t: &Track| t.end.is_none() && !self.is_given_up(t, track, absence.to, wait_us);
        if !may_be_lost && self.tracks.iter().any(comes) {
            (alone, awaited, all_silent) = (false, true, false);
        }
        let has_it = forward && !clock_steps && to_us - from_us <= part_us;
        if has_it || (!steps && may_be_lost && awaited && !all_silent) {
            return Verdict::Gap;
        }
        if awaited {
            return Verdict::Wait;
        }
        match self.jumps_alone(n, absence) {
            _ if !alone => Verdict::Common,
            true => Verdict::Jump,
            false => Verdict::Gap,
        }
    }

    /// Whether the playlist has a break where the clock jumps by `step_us`.
    fn is_stated(&self, step_us: i128, reported: bool) -> bool {
        let slight = |jump: TimelineJumpConfig| (-micros(jump.backward)..=0).contains(&step_us);
        reported || self.bounds.jump.is_some_and(|jump| !slight(jump))
    }

    /// Whether a step that no other track has to be compared with is one of the clock.
    fn jumps_alone(&self, n: usize, absence: &Absence) -> bool {
        let slack_us = (self.bounds.jump).map_or(JITTER_US, |jump| micros(jump.forward_slack));
        absence.by == By::Step && !self.tracks[n].may_be_lost(absence, slack_us)
    }

    /// What the track at `n` waits at is about no other track.
    fn take_alone(&mut self, n: usize, absence: Absence) {
        if self.jumps_alone(n, &absence) {
            self.jump(n, absence);
        } else {
            self.leave_gap(n, &absence);
        }
    }

    /// All tracks wait at a step or at the end of the source's media: it is an outage of the whole
    /// programme, or its clock jumps. `false` when it is neither yet.
    fn cut_together(&mut self) -> bool {
        let part_us = self.part_us();
        let number = self.side().number;
        let all = self.tracks.iter().enumerate();
        let waiting = all.filter(|(_, t)| t.side == number);
        let waiting = waiting.filter_map(|(n, t)| Some((n, t.absence(part_us)?)));
        let waiting: Vec<(usize, Absence)> = waiting.collect();
        let common = |(n, a): &(usize, Absence)| matches!(self.judge(*n, a), Verdict::Common);
        if waiting.is_empty() || !waiting.iter().all(common) {
            return false;
        }
        // A sample that was handed out whole did last until the next one.
        let lasted = |(n, a): &(usize, Absence)| match a.by == By::LengthOfLast {
            true if self.tracks[*n].whole => (*n, Absence { from: a.to, ..*a }),
            _ => (*n, *a),
        };
        let waiting: Vec<(usize, Absence)> = waiting.iter().map(lasted).collect();
        let of = waiting.iter().map(|(n, a)| (&self.tracks[*n], a));
        let ends_us = of.clone().map(|(t, a)| t.served_us(a.from)).max();
        let begins_us = of.clone().map(|(t, a)| t.place_us(a.to)).min();
        let lead = of.clone().find(|(t, _)| Some(t.id) == self.lead);
        let (mut from_us, to_us) = (ends_us.unwrap_or(0), begins_us.unwrap_or(0));
        // The break is where the leading track ends, unless another has a sample from behind that:
        // its segments end there.
        if let Some((lead, absence)) = lead {
            let ends = lead.served_us(absence.from);
            let begins = |(t, a): (&Track, &Absence)| t.served_us(a.from.saturating_sub(t.frame));
            if of.clone().all(|last| begins(last) < ends) {
                from_us = ends;
            }
        }
        let hole_us = to_us - from_us;
        let jumps = of.clone().any(|(t, a)| !t.may_be_lost(a, JITTER_US));
        // The source knew how long a sample lasts before that time had passed: only what the
        // others lack just as long says that it did not.
        let same = |(t, a): (&Track, &Absence)| match a.by {
            By::LengthOfLast => t.lasts_us(a) <= hole_us + part_us,
            By::Step | By::Length => t.lasts_us(a) <= 2 * hole_us,
        };
        if let Some((lead, absence)) = lead.filter(|_| jumps) {
            // The smallest step is how far the clock jumped, any more of it time without media.
            let step_us = of.clone().map(|(t, a)| t.lasts_us(a)).min().unwrap_or(0);
            if lead.lasts_us(absence) <= step_us + STEP_US {
                from_us = lead.served_us(absence.from);
            }
            let stated = self.is_stated(step_us, of.clone().any(|(t, _)| t.reported));
            self.cut([from_us, from_us + step_us], None, stated, &waiting);
        } else if self.bounds.in_parts && lead.is_some() && !jumps && of.clone().all(same) {
            self.cut([from_us, to_us], Some(hole_us), true, &waiting);
        } else {
            for (n, absence) in waiting {
                self.take_alone(n, absence);
            }
        }
        true
    }

    /// The programme goes on at `to_us` where it was at `from_us`, both counted as before: for
    /// `tracks` at once, for the others when they come there. It had nothing for `hole_us`, or its
    /// clock jumped: then the hole is the silence.
    fn cut(
        &mut self,
        [from_us, to_us]: [i128; 2],
        hole_us: Option<i128>,
        stated: bool,
        tracks: &[(usize, Absence)],
    ) {
        let first = |(n, _): &(usize, Absence)| self.tracks[*n].waits.front();
        let silence_us = tracks.iter().filter_map(first).map(|held| held.nothing_us);
        let nothing_us = hole_us.or(silence_us.max()).unwrap_or(0);
        for (n, _) in tracks.iter().filter(|(_, a)| a.by == By::Length) {
            self.tracks[*n].end_at_a_frame();
            self.hand_out_first(*n);
        }
        let is_hole = self.bounds.in_parts && stated && nothing_us > self.part_us();
        let before = self.side();
        let side = Side {
            number: before.number + 1,
            begins_us: Some(from_us),
            shift_us: before.shift_us + to_us - from_us,
            holes_us: before.holes_us + if is_hole { nothing_us } else { 0 },
            jumped: hole_us.is_none(),
            stated,
        };
        self.sides.push_back(side);
        if self.sides.len() > KEPT_SIDES {
            self.sides.pop_front();
        }
        for (n, absence) in tracks {
            let track = &mut self.tracks[*n];
            let at = track.ticks(from_us);
            let lacks = track.gap.saturating_add(std::mem::take(&mut track.drift));
            let ends = at.saturating_sub(absence.from.saturating_sub(track.shift));
            let mut lacks = ends.saturating_add(lacks);
            track.stand_on(&side, track.own_us);
            let behind = absence.to.saturating_sub(track.shift).saturating_sub(at);
            track.goes_on_at(absence.to);
            track.resumes = stated;
            if stated && Some(track.id) == self.lead {
                let timing = track.waits.front().and_then(|held| held.sample.timing);
                let later = timing.and_then(|t| Some(t.pts()?.saturating_sub(t.dts()?)));
                let goes_on = absence.to.saturating_sub(behind.max(0));
                let hole_us = u64::try_from(side.holes_us - before.holes_us).unwrap_or(0);
                self.out.push_back(Out::Break(Break {
                    hole: Duration::from_micros(hole_us),
                    at: at.saturating_add(track.ticks(before.holes_us)),
                    gap: lacks.max(0),
                    opens: goes_on.saturating_add(later.unwrap_or(0)),
                }));
                lacks = lacks.min(0);
            }
            track.gap = lacks.saturating_add(behind);
        }
    }

    /// The clock of the track at `n` jumps and no other does, or not yet: that is taken from its
    /// own times, and the others go on as they are.
    fn jump(&mut self, n: usize, absence: Absence) {
        if absence.by == By::Length && self.others(n).next().is_some() {
            self.tracks[n].end_at_a_frame();
            self.hand_out_first(n);
        }
        let track = &self.tracks[n];
        let side = self.side();
        let step_us = track.lasts_us(&absence);
        let (from_us, to_us) = (track.place_us(absence.from), track.place_us(absence.to));
        let leads = Some(track.id) == self.lead;
        let stated = leads && self.is_stated(step_us, track.reported);
        if self.others(n).next().is_none() {
            self.cut([from_us, to_us], None, stated, &[(n, absence)]);
            return;
        }
        let joins = self.joins(n, &absence);
        let (own_us, gap_us) = joins.unwrap_or((track.own_us + step_us, 0));
        let track = &mut self.tracks[n];
        track.stand_on(&side, own_us);
        track.gap = track.gap.saturating_add(track.ticks(gap_us));
        track.from_us = Some(from_us);
        track.goes_on_at(absence.to);
        track.reported = stated;
        // Once all have jumped as far, it is the programme's clock that did.
        let mut all = self.tracks.iter().filter(|t| t.end.is_some());
        if all.all(|t| t.own_us == own_us && t.side == side.number)
            && let Some(side) = self.sides.back_mut()
        {
            side.shift_us += own_us;
            self.tracks.iter_mut().for_each(|t| t.own_us = 0);
        }
    }

    /// The clock that the track at `n` steps to is the one that another jumped to alone before, or
    /// that of the programme: what is the track's own in its shift there, and for how long it has
    /// no media, which agrees better with the time for which nothing of it arrived than on its own.
    fn joins(&self, n: usize, absence: &Absence) -> Option<(i128, i128)> {
        let track = &self.tracks[n];
        let place_us = track.us(absence.to) - self.side().shift_us;
        let from_us = track.place_us(absence.from);
        let silent_us = track.waits.front().map_or(0, |held| held.silent_us);
        let off_us = |gap_us: i128| (gap_us - silent_us).abs();
        let clocks = self.others(n).map(|other| other.own_us).chain([0]);
        let clocks = clocks.filter(|own_us| *own_us != track.own_us);
        let joins = clocks.map(|own_us| (own_us, place_us - own_us - from_us));
        let best = joins.min_by_key(|(_, gap_us)| off_us(*gap_us));
        best.filter(|(_, gap_us)| {
            gap_us.abs() <= track.lost_us() + JITTER_US
                && off_us(*gap_us) + JITTER_US < off_us(track.lasts_us(absence))
        })
    }

    /// The step of the track at `n`, for which nothing was silent as long, is one of its clock
    /// alone: it is further from where it usually is beside the others than without it, and one of
    /// them goes on, without a step, to there or for as long as one is waited for.
    fn clock_steps(&self, n: usize, absence: &Absence) -> (bool, bool) {
        let (track, part_us) = (&self.tracks[n], self.part_us());
        let Some(others_us) = track.waits.front().and_then(|held| held.others_us) else {
            return (false, false);
        };
        let (from_us, to_us) = (track.place_us(absence.from), track.place_us(absence.to));
        let ahead_us = self.others(n).map(|other| other.behind.0 + other.usual.0);
        let ahead_us = ahead_us.max().unwrap_or(0);
        let off_us = |at_us: i128| {
            let lead_us = at_us - others_us;
            (lead_us - ahead_us).max(-track.behind.0 - lead_us).max(0)
        };
        let steps = off_us(to_us) > off_us(from_us) + STEP_US;
        let there_us = to_us.max(from_us + part_us);
        let goes_on = |other: &Track| {
            let steps = other.in_doubt.is_some() || other.absence(part_us).is_some();
            let far = |us| us >= there_us || us - others_us > self.patience_us(other);
            !steps && !self.is_silent(other) && other.reach_us(part_us).is_some_and(far)
        };
        (steps, steps && self.others(n).any(goes_on))
    }

    /// The programme has media for `absence`: the track at `n` lasts through it as it is stated,
    /// or that is a gap.
    fn leave_gap(&mut self, n: usize, absence: &Absence) {
        let (lasts_us, part_us) = (self.tracks[n].lasts_us(absence), self.part_us());
        if absence.by == By::Length {
            let beside = self.others(n).next().is_some();
            self.hand_out_first(n);
            self.tracks[n].in_doubt = Some(absence.from).filter(|_| beside);
            self.tracks[n].whole = !self.holds || Some(self.tracks[n].id) != self.lead;
            return;
        }
        let track = &mut self.tracks[n];
        if absence.by == By::Step {
            let ticks = absence.to.saturating_sub(absence.from);
            track.gap = track.gap.saturating_add(ticks);
            track.rested = track.rests_for(lasts_us, part_us);
        }
        track.usual.observe(lasts_us, lasts_us);
        track.in_doubt = None;
        track.end = Some(absence.to);
    }

    /// The first sample that waits of the track at `n` is its first one, or comes while the
    /// programme is behind a cut that its track has not come to. Where it goes on from the last one
    /// before that cut it stays there, for which this is `false`, or is left out. Else the track
    /// comes to the side on which its time is, or goes on beside the others on a clock of its own.
    fn join(&mut self, n: usize) -> bool {
        let furthest_us = self.furthest_us();
        let track = &self.tracks[n];
        let Some((at, lasts)) = track.waits.front().map(|held| (held.at, held.lasts)) else {
            return false;
        };
        let at_us = track.us(at);
        if self.sides.is_empty() {
            self.sides.push_back(Side {
                shift_us: at_us,
                ..Side::default()
            });
        }
        let next = self.sides.iter().find(|side| side.number > track.side);
        let next = next.copied().filter(|_| track.end.is_some());
        let ends_us = track.end.map(|end| track.place_us(end));
        let (follows, forward) = (track.follows(at), track.end.is_some_and(|end| at >= end));
        let cut_us = next.and_then(|side| side.begins_us).unwrap_or(0);
        if let Some(side) = next
            && track.place_us(at) < cut_us
            && (follows || (forward && !side.jumped))
        {
            if track.followed {
                return false;
            }
            let track = &mut self.tracks[n];
            track.waits.pop_front();
            track.leave_out(at, lasts);
            self.out.push_back(Out::Late);
            return true;
        }
        let begins_us = ends_us.map(|us| us.max(cut_us));
        let first = next.map_or(0, |side| side.number);
        let goes_on = next.is_some_and(|side| side.jumped) && follows;
        let near = self
            .side_of(at_us - track.own_us, first)
            .filter(|_| !goes_on);
        let lasting = next.is_some_and(|side| !side.jumped) && forward;
        let side = near.unwrap_or(self.side());
        let own_us = if near.is_some() || lasting {
            track.own_us
        } else {
            let place_us = begins_us.or(furthest_us).unwrap_or(0);
            at_us - side.shift_us - place_us
        };
        let led = Some(track.id) == self.lead && side.stated;
        let track = &mut self.tracks[n];
        track.stand_on(&side, own_us);
        track.goes_on_at(at);
        if let Some(ends_us) = ends_us {
            let from_us = if led { cut_us } else { ends_us };
            let gap = track.ticks(at_us - side.shift_us - own_us - from_us);
            track.gap = track.gap.saturating_add(gap);
            track.from_us = begins_us;
            track.resumes = side.stated;
        }
        true
    }

    /// The side from the one with the number `first` on on which `at_us`, a time of the source's
    /// clock, is nearest to where the programme has got, if it is near on any.
    fn side_of(&self, at_us: i128, first: u64) -> Option<Side> {
        let furthest_us = self.furthest_us().unwrap_or(0);
        let last_first = self.sides.iter().rev();
        let ends = last_first.clone().map(|side| side.begins_us);
        let ends = std::iter::once(None).chain(ends);
        let ends = ends.map(|us| us.unwrap_or(furthest_us + WINDOW_US));
        let sides = last_first.zip(ends);
        let near = sides.filter_map(|(side, ends_us)| {
            let early_us = ends_us.min(furthest_us) - WINDOW_US;
            let begins_us = side.begins_us.map_or(early_us, |us| us - JITTER_US);
            let place_us = at_us - side.shift_us;
            let off_us = (place_us - furthest_us).abs();
            let on_it = side.number >= first && (begins_us..=ends_us).contains(&place_us);
            (on_it && off_us < WINDOW_US).then_some((off_us, *side))
        });
        near.min_by_key(|(off_us, _)| *off_us).map(|(_, side)| side)
    }

    /// Hand out the first sample that waits of the track at `n`, where its track is.
    fn hand_out_first(&mut self, n: usize) -> bool {
        let part_us = self.part_us();
        let track = &mut self.tracks[n];
        let Some(held) = track.waits.pop_front() else {
            return false;
        };
        let at_us = track.place_us(held.at) + STEP_US;
        if track.from_us.is_some_and(|from_us| at_us < from_us) {
            track.leave_out(held.at, held.lasts);
            self.out.push_back(Out::Late);
            return true;
        }
        if let Some(end) = track.end.filter(|_| track.lasted > 0) {
            track.drift = (track.drift + held.at.saturating_sub(end)).max(0);
        }
        if track.gap > 0 || track.drift > held.lasts.max(1) {
            track.gap = track.gap.saturating_add(std::mem::take(&mut track.drift));
        }
        if held.dropped {
            track.gap = track.gap.saturating_add(held.lasts);
        } else {
            if std::mem::take(&mut track.reported) && Some(track.id) == self.lead {
                let gap = track.gap.max(0);
                track.gap -= gap;
                track.resumes = true;
                let pts = held.sample.timing.and_then(|t| t.pts());
                self.out.push_back(Out::Break(Break {
                    hole: Duration::ZERO,
                    at: held.at.saturating_sub(track.shift),
                    gap,
                    opens: pts.unwrap_or(held.at),
                }));
            }
            let shift = track.shift.saturating_add(track.gap.min(0));
            let gap = track.gap.max(0);
            self.hand_out(n, held.sample, shift, gap);
        }
        let track = &mut self.tracks[n];
        track.end = Some(held.at.saturating_add(held.lasts));
        track.lasted = held.lasts;
        let lasts_us = track.us(held.lasts);
        if lasts_us <= part_us || !track.is_unusual(lasts_us) {
            track.frame = held.lasts;
            track.usual.observe(lasts_us, lasts_us);
        }
        track.find_run_end();
        true
    }

    fn hand_out(&mut self, n: usize, sample: Sample, shift: i64, gap: i64) {
        let part_us = self.part_us();
        // Where one stopped that is waited for no longer says nothing of the others.
        let served = self.tracks.iter().filter(|t| t.served);
        let reached = |t: &Track| Some(t.served_us(t.end?) + t.holes_us);
        let comes = |t: &&Track| self.quiet_us(t, None) <= self.patience_us(t);
        let going_on = served.clone().filter(comes);
        let reached_us = going_on.filter_map(reached).min();
        let reached_us = reached_us.or(served.filter_map(reached).max());
        let track = &mut self.tracks[n];
        let lasts = sample.timing.and_then(|t| t.duration()).unwrap_or(0);
        track.served = true;
        track.gap = track.gap.min(0);
        self.out.push_back(Out::Sample(Placed {
            track_id: track.id,
            sample,
            clocked: true,
            shift: shift.saturating_sub(track.ticks(track.holes_us)),
            gap,
            resumes: std::mem::take(&mut track.resumes),
            rests: std::mem::replace(&mut track.rests, track.usual.0 > part_us),
            rested: std::mem::take(&mut track.rested),
            still: track.rests_for(track.us(i64::from(lasts)), part_us),
            reached_us,
        }));
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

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
            self.places.feed(TrackId::new(id), sample, now);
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
            assert_eq!((rig.moved(VIDEO), rig.moved(AUDIO)), (0, 0));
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
            rig.places.tracks[0].end = Some(9_900 * rig.scale(VIDEO) / 1000);
            rig.feed(VIDEO, 9_900, 5100, 15_000);
            rig.play(15_000..17_000, 0, &[]);
            assert_eq!(rig.breaks(), breaks, "{sound_is_back}");
            assert_eq!((rig.moved(VIDEO), rig.moved(AUDIO)), (0, 0));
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

    /// The clock jumps while some of the tracks are lost: what goes on breaks alone, and those that
    /// return are beside it again.
    #[test]
    fn tracks_that_return_behind_a_jump_are_beside_the_one_that_took_it() {
        for lost in [&[VIDEO][..], &[AUDIO], &[VIDEO, AUDIO]] {
            for by in [20_000, -8000, -900_000] {
                let mut rig = Rig::playing(&[VIDEO, AUDIO, OTHER]);
                for at in (10_000..20_000).step_by(100) {
                    for id in [VIDEO, AUDIO, OTHER] {
                        if !lost.contains(&id) || at >= 15_000 {
                            rig.feed(id, if at < 10_300 { at } else { at + by }, 100, at);
                        }
                    }
                }
                let moved = [VIDEO, AUDIO, OTHER].map(|id| rig.moved(id));
                assert_eq!(moved, [by; 3], "{lost:?} {by}");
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
                let waiting = rig.places.tracks.iter().map(|t| t.waits.len());
                assert_eq!(waiting.sum::<usize>(), 0, "{picture} at {at}");
            }
            assert_eq!(rig.breaks(), []);
        }
    }

    /// Two sounds come back behind a cut that the others took without them, and both step before
    /// it: neither waits for the other.
    #[test]
    fn tracks_behind_a_cut_that_step_together_go_on() {
        const FOURTH: u32 = 4;
        let tracks = [VIDEO, AUDIO, OTHER, FOURTH];
        for most in [1000, 40] {
            let mut rig = Rig::of(&tracks);
            let lead = Some(TrackId::new(VIDEO));
            rig.places
                .on_tracks(&rig.specs, lead, |id| Some(id) != lead);
            rig.places.bounds.samples = NonZeroUsize::new(most).expect("not zero");
            let mut arrivals = Vec::new();
            for at in (0..30_000).step_by(100) {
                for id in tracks {
                    let late = matches!(id, OTHER | FOURTH) && at >= 8000;
                    let gone = if late { 8500..9500 } else { 10_000..13_000 };
                    if !gone.contains(&at) {
                        arrivals.push((if late { at.max(15_000) } else { at }, at, id));
                    }
                }
            }
            arrivals.sort_unstable();
            for (now, at, id) in arrivals {
                rig.feed(id, at, 100, now);
            }
            assert_eq!(rig.breaks().len(), 1, "{:?}", rig.breaks());
            for id in tracks {
                let is_last = |got: &Got| matches!(got, Got::Sample(of, 29_900, ..) if *of == id);
                assert!(rig.got.iter().any(is_last), "{id} waits for ever, {most}");
            }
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
        for (from, late) in [(16_000, 0), (9000, 10)] {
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
            assert_eq!(rig.moved(OTHER), 0, "{from}");
            let of_none = rig.got.iter().filter(|got| **got == Got::Late).count();
            assert!(of_none >= late, "{from}: {of_none}");
        }
        let mut rig = Rig::playing(&[VIDEO, AUDIO]);
        rig.specs.push(aac_track_spec(TrackId::new(OTHER)));
        rig.learn();
        rig.feed(OTHER, 500_000, 100, 10_000);
        assert_eq!(rig.moved(OTHER), 490_000);
    }

    /// Clocks that jump a hundred times, both ways, the sound's 300 ms later or alone and back,
    /// leave nothing.
    #[test]
    fn jumps_leave_no_remainder() {
        let mut rig = Rig::playing(&[VIDEO, AUDIO]);
        rig.play(10_000..10_300, 0, &[(AUDIO, 10_000, 10_300)]);
        let mut jumped = 0;
        for n in 0..100 {
            let from = 10_300 + 4000 * n;
            let by = (7000 + 130 * n) * [1, -1, -1, 1][n as usize % 4];
            let alone = n % 3 == 0;
            for now in (from..from + 4000).step_by(100) {
                let off = |at: i64, back: i64| {
                    let behind = (from + 1500..from + back).contains(&at);
                    if behind { jumped + by } else { jumped }
                };
                let of_all = if alone { 0 } else { i64::MAX - from };
                rig.off.insert(VIDEO, off(now, of_all));
                rig.feed(VIDEO, now, 100, now);
                let back = if alone { 2500 } else { of_all };
                rig.off.insert(AUDIO, off(now - 300, back));
                rig.feed(AUDIO, now - 300, 100, now);
            }
            jumped += if alone { 0 } else { by };
            let own: Vec<i128> = rig.places.tracks.iter().map(|t| t.own_us).collect();
            assert_eq!(own, [0, 0], "{n}");
            let moved = (rig.moved(VIDEO), rig.moved(AUDIO));
            assert_eq!(moved, (jumped, jumped), "{n}");
        }
        assert!(rig.places.sides.len() <= KEPT_SIDES);
    }

    /// A track that is announced and never comes keeps nothing back.
    #[test]
    fn a_track_that_never_comes_delays_no_start() {
        let played = |ids: &[u32], playing: &[u32]| {
            let mut rig = Rig::of(ids);
            for at in (0..1000).step_by(100) {
                for id in playing {
                    rig.feed(*id, at, 100, at);
                }
            }
            rig.got.len()
        };
        let both = [VIDEO, AUDIO];
        assert_eq!(played(&both, &both), 20);
        assert_eq!(played(&[VIDEO, AUDIO, OTHER], &both), 20);
        assert_eq!(played(&both, &[AUDIO]), 10);
    }

    /// Frames that are lost one at a time are no step each, and a gap together.
    #[test]
    fn small_steps_add_up_to_a_gap() {
        let mut rig = Rig::playing(&[VIDEO, AUDIO]);
        for at in (10_000..12_000).step_by(100) {
            rig.feed(AUDIO, at, 100, at);
            rig.feed(VIDEO, at + (at - 10_000) / 4, 100, at);
        }
        let gaps: i64 = rig.gaps(VIDEO).iter().map(|(_, gap)| gap).sum();
        assert!((375..=475).contains(&gaps), "{gaps}");
        assert_eq!(rig.moved(VIDEO), 0);
    }

    /// A picture that is stated to last far longer than the sound beside it was gone did last.
    #[test]
    fn a_picture_that_outlasts_the_hole_of_the_sound_is_no_break() {
        for (sound_ends, breaks) in [(10_000, 1), (13_000, 0)] {
            let mut rig = Rig::playing(&[VIDEO, AUDIO]);
            rig.feed(VIDEO, 10_000, 7000, 10_000);
            rig.play(
                10_000..17_000,
                0,
                &[(VIDEO, 0, 17_000), (AUDIO, sound_ends, 17_000)],
            );
            rig.play(17_000..19_000, 0, &[]);
            assert_eq!(rig.breaks().len(), breaks, "{sound_ends}");
            assert_eq!((rig.moved(VIDEO), rig.moved(AUDIO)), (0, 0));
        }
    }

    /// Sound whose last frame is stated to last until it is back, before the pictures are: that
    /// frame is handed out, and no break can end it.
    #[test]
    fn sound_that_was_served_through_an_outage_makes_it_none() {
        let mut rig = Rig::playing(&[VIDEO, AUDIO]);
        rig.play(10_000..10_100, 0, &[(AUDIO, 10_000, 10_100)]);
        rig.feed(AUDIO, 10_000, 5000, 15_000);
        rig.play(15_000..19_000, 0, &[(VIDEO, 15_000, 17_500)]);
        assert_eq!(rig.breaks(), []);
        assert_eq!(rig.gaps(VIDEO), [(17_500, 7400)]);
        assert_eq!((rig.moved(VIDEO), rig.moved(AUDIO)), (0, 0));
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
