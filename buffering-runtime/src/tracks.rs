//! Per-track media ends and the effective (minimum) media end.
//!
//! A TS mux sends video well ahead of its play time and audio close to real
//! time, so the amount of media that can actually be played is bounded by the
//! *least advanced* rendered track, not by video alone. The set keeps the end
//! of the last delivered sample per track and reduces them to one position:
//!
//! * a track becomes **active** on its first delivery;
//! * a track announced with [`BufferController::register_track`](crate::BufferController::register_track) that has not delivered yet
//!   **blocks** a start or resume (no effective end) until it delivers or has
//!   been silent for `track_silence_timeout`; while playing it is skipped, so the
//!   starvation check keeps running over the tracks that have delivered;
//! * a track removed with
//!   [`BufferController::unregister_track`](crate::BufferController::unregister_track)
//!   (a replaced or dead track) leaves the reduction at once; if no track is
//!   left there is no effective end until one delivers;
//! * a track is **excluded** when it is silent *relative to the other tracks*:
//!   its own last delivery (or, if it never delivered, its registration) lies
//!   at least `silence_timeout_us` before the most recent delivery on ANY
//!   track. A dead track therefore cannot starve playback while the others
//!   keep delivering, but the clock is the arrival time of the latest delivery,
//!   not wall time, advanced towards now by at most the largest held delivery
//!   step (the time the next delivery is expected; a source delivering every
//!   2.3 s is not charged the quantisation of its own cadence): when nothing at
//!   all is delivered (a global stall such as a reconnect or server restart)
//!   nobody becomes excluded, however long the gap, and the stall is not
//!   mistaken for the tracks being dead. Before any
//!   delivery (or after a rebaseline) nothing is excluded either;
//! * the effective end is the earliest end over the non-excluded tracks, so a
//!   global stall keeps the MIN of the tracks' last ends (there is no
//!   "all silent" fallback: the most recently delivering track is never
//!   excluded).
//!
//! **Delivery granularity.** Each track also remembers the largest *step* its
//! end advanced between two distinct delivery instants, as a max-hold with a hold and a
//! linear decay (the stall-memory max-hold, bounded memory: a few scalars per track,
//! at most [`ControllerConfig::max_tracks`](crate::ControllerConfig::max_tracks) tracks). A step counts only when it looks like a
//! delivery cadence: it advanced forward, the instants are less than the
//! silence timeout apart, it is no more than the arrival interval plus
//! `nodata_after_us` (a catch-up burst or a forward jump is not a cadence;
//! the PDV and the stall memory cover those), and the
//! caller reports no global data gap (a chunk gap of `nodata_after_us` or more)
//! inside the interval (a gap is PDV, which the stall memory already covers).
//! The policy keeps the target at least the largest held step plus the margin.
//!
//! **Delivery instant.** A track's delivery instant is the *chunk boundary*:
//! all [`on_track_media`](crate::BufferController::on_track_media) calls for a
//! track between two [`on_chunk`](crate::BufferController::on_chunk) calls are
//! ONE delivery, and the step is `end after the last call - end before the
//! first call`. A caller that never calls `on_chunk` gets the fallback: calls
//! less than [`COALESCE`] apart are one delivery. So a caller reporting one
//! end per delivered chunk and a caller reporting one per demuxed sample (a
//! 0.3 s MP2 PES as 12 frames of 24 ms) produce the same floor. The step is
//! folded into the memory when the window closes (at the next `on_chunk`, or at
//! the next call that does not belong to it), so the floor rises at the chunk
//! boundary that ends the delivery, with identical events however the calls
//! were split.
//!
//! **Start gate.** `TrackSet::granularity_known` tells the controller whether
//! every delivering track has shown [`LEARN_STEPS`] closed steps (or has been
//! delivering for a bounded wait), so a start/resume is never granted before the
//! floor could have been learnt.
//!
//! **Runs.** A track's reports form a *run* as long as each one continues the
//! last: no further back than `discontinuity`, and no further ahead than the
//! arrival time since that report plus an allowance. A report that breaks the
//! run is only *held*: it moves neither the end nor the origin. If the next
//! delivery (one corrupt PES can be many reports) continues the held one, the track has jumped and the held run takes
//! over; if it continues the old run, the held report was a stray and is
//! forgotten. The allowance ahead is `granularity_hold` (a longer step cannot
//! be a delivery cadence, its memory would lapse before the next one), or
//! `discontinuity` where the caller has other evidence of a new timeline: a
//! PCR jump awaiting its confirmation, or a first report after a rebaseline
//! that continues the end the track had before it. After a jump the fill
//! origin is the earliest run start over the non-excluded tracks, and a track
//! that has not delivered since the jump is waited for like a registered one.
//!
//! **Slots.** At the cap a new track takes the slot of the track that has been
//! silent longest, if that one was never registered and has been silent for the
//! silence timeout plus the longest interval it ever showed between deliveries
//! (or, with no interval known, until its granularity memory has lapsed).
//!
//! All position comparisons are wrap-safe (`broadcast_common::clock33`).

use core::time::Duration;

use crate::config::TICKS_PER_US;
use crate::stall_memory::MaxHold;
use crate::time::{instant_micros, micros_as_duration, window_micros};
use alloc::vec::Vec;
use broadcast_common::clock33::Clock27;
use broadcast_common::clock33::pcr_signed_distance;
use broadcast_core::stage::Instant;

/// The track `BufferController::on_media` reports as.
pub const DEFAULT_TRACK: u32 = 0;

/// Fallback coalescing window (microseconds) for a caller that never calls
/// `on_chunk`: calls this close are one delivery.
pub const COALESCE: Duration = Duration::from_millis(1);

/// Delivery steps a track must have shown before a start/resume is granted on
/// its granularity (see `TrackSet::granularity_known`): the third delivery's
/// window has closed, so two steps were measured.
pub const LEARN_STEPS: u32 = 2;

/// Wrap-safe: is `a` strictly before `b`?
fn before(a: Clock27, b: Clock27) -> bool {
    pcr_signed_distance(a.ticks(), b.ticks()) > 0
}

/// Does going from `from` to `to`, `elapsed` later, leave the timeline: more
/// than `back` backwards, or more than `elapsed + ahead` forwards?
pub(crate) fn breaks_timeline(
    from: Clock27,
    to: Clock27,
    elapsed: Duration,
    back: Duration,
    ahead: Duration,
) -> bool {
    let step = i128::from(pcr_signed_distance(from.ticks(), to.ticks())) / i128::from(TICKS_PER_US);
    let us = |d: Duration| i128::from(window_micros(d));
    step < -us(back) || step - us(elapsed) > us(ahead)
}

/// Do two reports belong to one delivery: the same chunk, or, for a caller
/// without chunk calls, less than [`COALESCE`] apart?
pub(crate) fn same_delivery(a: (u64, Instant), b: (u64, Instant)) -> bool {
    a.0 == b.0 && (a.0 > 0 || b.1.saturating_duration_since(a.1) < COALESCE)
}

/// Consecutive reports of one track that continue each other.
#[derive(Clone, Copy, Debug)]
struct Run {
    start: Clock27,
    end: Clock27,
    first_at: Instant,
    last_at: Instant,
    /// Chunk counter of the first report.
    epoch: u64,
}

impl Run {
    fn new(end: Clock27, now: Instant, epoch: u64) -> Self {
        Self {
            start: end,
            end,
            first_at: now,
            last_at: now,
            epoch,
        }
    }

    fn broken_by(&self, end: Clock27, now: Instant, back: Duration, ahead: Duration) -> bool {
        let elapsed = now.saturating_duration_since(self.last_at);
        breaks_timeline(self.end, end, elapsed, back, ahead)
    }

    fn extend(&mut self, end: Clock27, now: Instant) {
        self.end = end;
        self.last_at = self.last_at.max(now);
    }

    fn spans(&self, position: Clock27) -> bool {
        !before(position, self.start) && !before(self.end, position)
    }
}

/// What one report did to its track's run.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Advance {
    Continued,
    Held,
    Jumped { since: Instant },
}

/// Delivery-instant bookkeeping for the granularity measurement.
#[derive(Clone, Copy, Debug)]
struct Step {
    /// End as of the previous distinct delivery instant, and that instant.
    prev_end: Clock27,
    prev_at: Instant,
    /// End as of the current delivery instant, and that instant.
    cur_end: Clock27,
    cur_at: Instant,
    /// Chunk counter of the current delivery window.
    cur_epoch: u64,
    /// The window holds calls not yet folded into the memory.
    pending: bool,
}

/// Rules deciding whether an end advance is a delivery step.
#[derive(Clone, Copy, Debug)]
pub(crate) struct StepRules {
    /// Instants this far apart or more are not a cadence (the silence timeout).
    pub(crate) max_interval: Duration,
    /// Allowance of media advance over the arrival interval (`nodata_after`): more is a catch-up or a jump, not a cadence.
    pub(crate) max_excess: Duration,
    /// Arrival time of the chunk that ended the latest global data gap.
    pub(crate) gap_end_at: Option<Instant>,
    /// Number of `on_chunk` calls so far: the delivery-window counter. 0 means
    /// the caller does not use chunk calls (time-based coalescing applies).
    pub(crate) epoch: u64,
    /// A step back beyond this breaks a track's run, and so does a step ahead
    /// beyond it when a new timeline is suspected.
    pub(crate) discontinuity: Duration,
    /// The estimator has seen a clock jump that is not confirmed yet.
    pub(crate) jump_suspected: bool,
}

#[derive(Clone, Debug)]
struct Track {
    id: u32,
    registered: bool,
    run: Option<Run>,
    /// A report that broke `run`, awaiting the next one.
    held: Option<Run>,
    /// The first report continued the end from before a rebaseline: until this
    /// instant a step ahead is judged as a possible new timeline.
    suspect_until: Option<Instant>,
    /// Chunk counter of the last report.
    epoch: u64,
    /// Arrival time of the last delivery, or of the registration while none.
    seen_at: Instant,
    /// Longest interval between two deliveries so far.
    longest_wait: Option<Duration>,
    step: Option<Step>,
    /// Arrival time of the first delivery since the slot was (re)started.
    first_at: Instant,
    /// Delivery windows closed so far (deliveries seen, minus the open one).
    windows: u32,
    /// Largest delivery step (microseconds) with hold and decay.
    gran: MaxHold,
}

/// The reduction result.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Effective {
    pub(crate) end: Clock27,
    /// The track that bounds `end`.
    pub(crate) limiting: u32,
}

impl Track {
    fn end(&self) -> Option<Clock27> {
        self.run.map(|r| r.end)
    }

    /// Judge one report against the run. `was_silent`: the track had left the
    /// reduction, so it rejoins wherever it now is.
    fn advance(
        &mut self,
        now: Instant,
        end: Clock27,
        rules: StepRules,
        loose: Duration,
        was_silent: bool,
    ) -> Advance {
        let back = rules.discontinuity;
        let suspected = rules.jump_suspected || self.suspect_until.is_some_and(|u| now < u);
        let ahead = if suspected && (self.epoch != rules.epoch || self.held.is_some()) {
            back
        } else {
            loose.max(back)
        };
        self.epoch = rules.epoch;
        let held = self.held.take();
        let Some(run) = self.run.as_mut() else {
            self.run = Some(Run::new(end, now, rules.epoch));
            return Advance::Continued;
        };
        if !run.broken_by(end, now, back, ahead) {
            run.extend(end, now);
            return Advance::Continued;
        }
        let mut next = match held {
            Some(mut h) if !h.broken_by(end, now, back, ahead) => {
                if same_delivery((h.epoch, h.first_at), (rules.epoch, now)) {
                    h.extend(end, now);
                    self.held = Some(h);
                    return Advance::Held;
                }
                h
            }
            _ if was_silent => Run::new(end, now, rules.epoch),
            _ => {
                self.held = Some(Run::new(end, now, rules.epoch));
                return Advance::Held;
            }
        };
        next.extend(end, now);
        self.step = None;
        if run.spans(next.start) {
            next.start = run.start;
            *run = next;
            return Advance::Continued;
        }
        *run = next;
        Advance::Jumped {
            since: next.first_at,
        }
    }

    /// Close the open delivery window (if any) and fold its step into the
    /// granularity memory: `end after the last call - end before the first`.
    fn commit_window(&mut self, rules: StepRules) {
        let Some(s) = self.step.as_mut() else {
            return;
        };
        if !s.pending {
            return;
        }
        s.pending = false;
        self.windows = self.windows.saturating_add(1);
        let (prev_end, prev_at, cur_end, cur_at) = (s.prev_end, s.prev_at, s.cur_end, s.cur_at);
        s.prev_end = cur_end;
        s.prev_at = cur_at;
        let advance = pcr_signed_distance(prev_end.ticks(), cur_end.ticks());
        let interval = cur_at.saturating_duration_since(prev_at);
        if advance <= 0 || interval.is_zero() || interval >= rules.max_interval {
            return;
        }
        if rules.gap_end_at.is_some_and(|g| g > prev_at) {
            return;
        }
        let step = u64::try_from(advance).unwrap_or(0) / TICKS_PER_US;
        if step > instant_micros(interval).saturating_add(instant_micros(rules.max_excess)) {
            return;
        }
        self.gran.observe(cur_at, step);
    }

    /// Fold one delivery into its delivery window; a call that does not belong
    /// to the open window closes it first.
    fn observe_step(&mut self, now: Instant, end: Clock27, rules: StepRules) {
        let same_window = self
            .step
            .as_ref()
            .is_some_and(|s| same_delivery((s.cur_epoch, s.cur_at), (rules.epoch, now)));
        if !same_window {
            self.commit_window(rules);
        }
        match self.step.as_mut() {
            None => {
                self.step = Some(Step {
                    prev_end: end,
                    prev_at: now,
                    cur_end: end,
                    cur_at: now,
                    cur_epoch: rules.epoch,
                    pending: true,
                });
            }
            Some(s) => {
                s.cur_epoch = rules.epoch;
                s.cur_end = end;
                s.cur_at = now;
                s.pending = true;
            }
        }
    }
}

/// Per-track ends.
#[derive(Clone, Debug)]
pub(crate) struct TrackSet {
    v: Vec<Track>,
    gran_hold: Duration,
    gran_decay: Duration,
    max_tracks: usize,
    /// Arrival time of the most recent delivery on any track; the clock the
    /// silence rule measures against. `None` until a delivery.
    last_delivery: Option<Instant>,
    /// Arrival time of the first delivery on any track since the set was
    /// cleared or rebaselined: where a never-delivered track's silence clock
    /// starts (a registration made before any media carries a clock that has
    /// not started, so it cannot be the origin).
    first_delivery: Option<Instant>,
    /// Arrival time of the most recent report, kept or refused.
    last_report: Option<Instant>,
    /// When a track last jumped during the current fill.
    jumped_at: Option<Instant>,
    /// Ends from before the last rebaseline, and until when a first report is
    /// compared with them.
    previous: Vec<(u32, Run)>,
    previous_until: Option<Instant>,
}

impl TrackSet {
    pub(crate) fn new(gran_hold: Duration, gran_decay: Duration, max_tracks: usize) -> Self {
        Self {
            max_tracks,
            v: Vec::new(),
            gran_hold,
            gran_decay,
            last_delivery: None,
            first_delivery: None,
            last_report: None,
            jumped_at: None,
            previous: Vec::new(),
            previous_until: None,
        }
    }

    pub(crate) fn len(&self) -> usize {
        self.v.len()
    }

    pub(crate) fn clear(&mut self) {
        self.v.clear();
        self.last_delivery = None;
        self.first_delivery = None;
        self.last_report = None;
        self.jumped_at = None;
        self.previous.clear();
        self.previous_until = None;
    }

    /// At the cap, free the slot an unknown `id` needs (see the module docs).
    /// Silence is measured to the previous report on any track, a refused one
    /// included, so a global gap ends no track.
    pub(crate) fn make_room(&mut self, id: u32, silence: Duration) {
        if self.v.len() < self.max_tracks || self.v.iter().any(|t| t.id == id) {
            return;
        }
        let Some(clock) = self.last_report else {
            return;
        };
        let lapsed = self.gran_hold.saturating_add(self.gran_decay).max(silence);
        let ended = |t: &Track| {
            let patience = t.longest_wait.map_or(lapsed, |w| silence.saturating_add(w));
            !t.registered && clock.saturating_duration_since(t.seen_at) >= patience
        };
        let oldest = self
            .v
            .iter()
            .enumerate()
            .filter(|(_, t)| ended(t))
            .min_by_key(|(_, t)| t.seen_at)
            .map(|(i, _)| i);
        if let Some(i) = oldest {
            self.v.remove(i);
        }
    }

    fn slot(&mut self, id: u32, now: Instant) -> Option<&mut Track> {
        let i = match self.v.iter().position(|t| t.id == id) {
            Some(i) => i,
            None => {
                if self.v.len() >= self.max_tracks {
                    return None;
                }
                self.v.push(Track {
                    id,
                    registered: false,
                    run: None,
                    held: None,
                    suspect_until: None,
                    epoch: 0,
                    seen_at: now,
                    longest_wait: None,
                    step: None,
                    first_at: now,
                    windows: 0,
                    gran: MaxHold::new(
                        window_micros(self.gran_hold),
                        window_micros(self.gran_decay),
                    ),
                });
                self.v.len() - 1
            }
        };
        self.v.get_mut(i)
    }

    pub(crate) fn register(&mut self, id: u32, now: Instant) {
        if let Some(t) = self.slot(id, now) {
            t.registered = true;
        }
    }

    /// Forget `id` entirely (registration and end). Unknown id: no-op.
    pub(crate) fn unregister(&mut self, id: u32) {
        self.v.retain(|t| t.id != id);
    }

    /// Record a delivery. `None` when the track cap was hit; otherwise whether
    /// this was the track's first delivery since the last (re)start.
    pub(crate) fn deliver(
        &mut self,
        id: u32,
        now: Instant,
        end: Clock27,
        rules: StepRules,
    ) -> Option<bool> {
        self.last_report = Some(self.last_report.map_or(now, |l| l.max(now)));
        let loose = self.gran_hold;
        let was_silent = self
            .v
            .iter()
            .any(|t| t.id == id && self.is_silent(t, &rules.max_interval, self.last_delivery));
        let suspect_until = self.previous_until.filter(|_| {
            self.previous.iter().any(|(p, run)| {
                *p == id && !run.broken_by(end, now, rules.discontinuity, rules.discontinuity)
            })
        });
        let t = self.slot(id, now)?;
        let first = t.run.is_none();
        if first {
            t.seen_at = now;
            t.step = None;
            t.first_at = now;
            t.suspect_until = suspect_until;
        }
        let wait = now.saturating_duration_since(t.seen_at);
        if !wait.is_zero() {
            t.longest_wait = Some(t.longest_wait.map_or(wait, |w| w.max(wait)));
        }
        t.seen_at = t.seen_at.max(now);
        let advance = t.advance(now, end, rules, loose, was_silent);
        if advance != Advance::Held {
            t.observe_step(now, end, rules);
        }
        if let Advance::Jumped { since } = advance {
            self.jumped_at = Some(self.jumped_at.map_or(since, |j| j.max(since)));
        }
        self.last_delivery = Some(self.last_delivery.map_or(now, |l| l.max(now)));
        self.first_delivery.get_or_insert(now);
        Some(first)
    }

    /// A chunk boundary: close every open delivery window and fold its step.
    pub(crate) fn close_windows(&mut self, rules: StepRules) {
        for t in &mut self.v {
            t.commit_window(rules);
        }
    }

    /// The clock the silence rule measures against at `now`: the latest
    /// delivery, advanced towards `now` by at most the largest held delivery
    /// step (the time the next delivery is *expected* after the last one). A
    /// sparse-but-regular track (one picture every 2.3 s) is then not charged
    /// the quantisation of its own cadence (a never-delivered track used to be
    /// excluded only at the first delivery that landed `silence_us` after the
    /// first one, up to a whole step late), while a global gap still moves the
    /// clock by no more than one expected step, so it excludes nobody.
    fn silence_clock(&self, now: Instant) -> Option<Instant> {
        let last = self.last_delivery?;
        let step = self.v.iter().map(|t| t.gran.value(now)).max().unwrap_or(0);
        Some(last.max(now.min(last.saturating_add(micros_as_duration(step)))))
    }

    /// Silent relative to the (expected) most recent delivery on any track.
    fn is_silent(&self, t: &Track, silence: &Duration, clock: Option<Instant>) -> bool {
        // a track that never delivered has been waited for since the first
        // delivery on any track at the earliest, whenever it was registered
        let since = match (t.end(), self.first_delivery) {
            (None, Some(f)) => t.seen_at.max(f),
            _ => t.seen_at,
        };
        clock.is_some_and(|l| l.saturating_duration_since(since) >= *silence)
    }

    /// Is `id` known and not excluded by the relative-silence rule at `now`?
    pub(crate) fn is_live(&self, id: u32, now: Instant, silence: Duration) -> bool {
        let clock = self.silence_clock(now);
        self.v
            .iter()
            .any(|t| t.id == id && !self.is_silent(t, &silence, clock))
    }

    /// Largest held delivery step over the non-excluded tracks at `now`.
    pub(crate) fn granularity(&self, now: Instant, silence: Duration) -> Duration {
        let clock = self.silence_clock(now);
        self.v
            .iter()
            .filter(|t| !self.is_silent(t, &silence, clock))
            .map(|t| micros_as_duration(t.gran.value(now)))
            .max()
            .unwrap_or(Duration::ZERO)
    }

    /// Has every non-excluded, delivering track shown enough deliveries for its
    /// granularity to be known ([`LEARN_STEPS`] closed steps), or been
    /// delivering for `max_wait_us` (so a slow or one-shot track never blocks
    /// forever)? A start before this would be granted blind to the cadence.
    pub(crate) fn granularity_known(
        &self,
        now: Instant,
        silence: Duration,
        max_wait: Duration,
    ) -> bool {
        let clock = self.silence_clock(now);
        self.v
            .iter()
            .filter(|t| t.end().is_some() && !self.is_silent(t, &silence, clock))
            .all(|t| {
                t.windows > LEARN_STEPS || now.saturating_duration_since(t.first_at) >= max_wait
            })
    }

    /// Forget every end (a discontinuity); registrations survive and wait
    /// again from `now`. Reports received since `keep_from` already belong to
    /// the new timeline and stay. `stragglers_until`: until then a first report
    /// that continues its track's old end is taken as a possible straggler.
    pub(crate) fn rebaseline(
        &mut self,
        now: Instant,
        keep_from: Option<Instant>,
        stragglers_until: Option<Instant>,
    ) {
        self.previous.clear();
        self.previous_until = stragglers_until;
        if stragglers_until.is_some() {
            self.previous
                .extend(self.v.iter().filter_map(|t| t.run.map(|r| (t.id, r))));
        }
        self.jumped_at = None;
        self.last_delivery = None;
        self.first_delivery = None;
        for t in &mut self.v {
            let kept = [t.held.take(), t.run]
                .into_iter()
                .flatten()
                .find(|r| keep_from.is_some_and(|k| r.first_at >= k));
            t.run = kept;
            t.suspect_until = None;
            t.step = None;
            t.seen_at = kept.map_or(now, |r| r.last_at);
            if let Some(r) = kept {
                t.first_at = r.first_at;
                self.first_delivery = Some(
                    self.first_delivery
                        .map_or(r.first_at, |f| f.min(r.first_at)),
                );
                self.last_delivery =
                    Some(self.last_delivery.map_or(r.last_at, |l| l.max(r.last_at)));
            }
        }
        self.v.retain(|t| t.registered || t.run.is_some());
    }

    /// Playback holds at `position`: nothing before it is wanted any more, and
    /// jumps up to here are settled.
    pub(crate) fn hold_at(&mut self, position: Clock27) {
        self.jumped_at = None;
        for run in self.v.iter_mut().filter_map(|t| t.run.as_mut()) {
            if before(run.start, position) {
                run.start = position;
            }
        }
    }

    /// Has a track jumped to another timeline during the current fill?
    pub(crate) fn has_jumped(&self) -> bool {
        self.jumped_at.is_some()
    }

    /// Earliest run start over the non-excluded tracks.
    pub(crate) fn earliest_start(&self, now: Instant, silence: Duration) -> Option<Clock27> {
        let clock = self.silence_clock(now);
        self.v
            .iter()
            .filter(|t| !self.is_silent(t, &silence, clock))
            .filter_map(|t| t.run.map(|r| r.start))
            .reduce(|a, b| if before(b, a) { b } else { a })
    }

    /// Earliest end over the non-excluded tracks (see the module docs for the
    /// relative-silence rule). With `pending_blocks`, `None` while a
    /// non-excluded track has no end; without it such a track is skipped (the
    /// registered-but-silent rule gates only a start or resume, never the
    /// starvation check while playing), and so does a track that has not
    /// delivered since another one jumped.
    pub(crate) fn effective(
        &self,
        now: Instant,
        silence: Duration,
        pending_blocks: bool,
    ) -> Option<Effective> {
        let clock = self.silence_clock(now);
        let mut min: Option<Effective> = None;
        for t in self
            .v
            .iter()
            .filter(|t| !self.is_silent(t, &silence, clock))
        {
            if pending_blocks && self.jumped_at.is_some_and(|j| t.seen_at < j) {
                return None;
            }
            let Some(end) = t.end() else {
                if pending_blocks {
                    return None;
                }
                continue;
            };
            if min.is_none_or(|m| before(end, m.end)) {
                min = Some(Effective {
                    end,
                    limiting: t.id,
                });
            }
        }
        min
    }
}

#[cfg(test)]
mod tests {
    use super::{StepRules, TrackSet};
    use alloc::vec::Vec;
    use broadcast_common::clock33::Clock27;
    use broadcast_core::stage::Instant;
    use core::time::Duration;

    fn set() -> TrackSet {
        TrackSet::new(Duration::from_secs(30), Duration::from_secs(30), 16)
    }

    fn rules(
        epoch: u64,
        max_interval: Duration,
        max_excess: Duration,
        gap: Option<Duration>,
    ) -> StepRules {
        StepRules {
            max_interval,
            max_excess,
            gap_end_at: gap.map(Instant::after_epoch),
            epoch,
            discontinuity: Duration::from_secs(1),
            jump_suspected: false,
        }
    }

    fn short(epoch: u64, gap: Option<Duration>) -> StepRules {
        rules(
            epoch,
            Duration::from_secs(3),
            Duration::from_millis(200),
            gap,
        )
    }

    fn ticks(n: u64) -> Clock27 {
        Clock27::from_27mhz(n).expect("on the clock")
    }

    fn clock(secs: u64) -> Clock27 {
        Clock27::from_27mhz(secs * 27_000_000).expect("whole seconds are on the clock")
    }

    #[test]
    fn equal_ends_keep_the_first_track_as_the_limiting_one() {
        let mut s = set();
        let r = short(0, None);
        assert_eq!(s.deliver(0, Instant::ZERO, clock(5), r), Some(true));
        assert_eq!(s.deliver(1, Instant::ZERO, clock(5), r), Some(true));
        let e = s
            .effective(Instant::ZERO, Duration::from_secs(3), true)
            .expect("both tracks delivered");
        assert_eq!(e.limiting, 0);
        assert_eq!(e.end, clock(5));
    }

    #[test]
    fn a_zero_length_delivery_interval_is_not_a_step() {
        let mut s = set();
        let r = short(1, None);
        s.deliver(0, Instant::ZERO, ticks(0), r);
        s.close_windows(r);
        s.deliver(0, Instant::ZERO, ticks(540_000), r);
        s.close_windows(r);
        assert_eq!(
            s.granularity(Instant::ZERO, Duration::from_secs(3)),
            Duration::ZERO
        );
    }

    #[test]
    fn a_delivery_interval_at_the_silence_timeout_is_not_a_step() {
        let mut s = set();
        let r = short(1, None);
        s.deliver(0, Instant::ZERO, ticks(0), r);
        s.close_windows(r);
        s.deliver(
            0,
            Instant::after_epoch(Duration::from_secs(3)),
            ticks(540_000),
            r,
        );
        s.close_windows(r);
        assert_eq!(
            s.granularity(
                Instant::after_epoch(Duration::from_secs(3)),
                Duration::from_secs(3)
            ),
            Duration::ZERO
        );
    }

    #[test]
    fn a_gap_after_the_delivery_interval_suppresses_the_step() {
        let mut s = set();
        let r = short(1, Some(Duration::from_secs(1)));
        s.deliver(0, Instant::ZERO, ticks(0), r);
        s.close_windows(r);
        s.deliver(
            0,
            Instant::after_epoch(Duration::from_secs(1)),
            ticks(540_000),
            r,
        );
        s.close_windows(r);
        assert_eq!(
            s.granularity(
                Instant::after_epoch(Duration::from_secs(1)),
                Duration::from_secs(3)
            ),
            Duration::ZERO
        );
    }

    #[test]
    fn a_gap_at_the_previous_delivery_instant_is_not_inside_the_interval() {
        let mut s = set();
        let r = short(1, Some(Duration::ZERO));
        s.deliver(0, Instant::ZERO, ticks(0), r);
        s.close_windows(r);
        s.deliver(
            0,
            Instant::after_epoch(Duration::from_secs(1)),
            ticks(540_000),
            r,
        );
        s.close_windows(r);
        assert_eq!(
            s.granularity(
                Instant::after_epoch(Duration::from_secs(1)),
                Duration::from_secs(3)
            ),
            Duration::from_millis(20)
        );
    }

    #[test]
    fn a_step_exactly_at_the_interval_plus_allowance_is_recorded() {
        let mut s = set();
        let r = short(1, None);
        s.deliver(0, Instant::ZERO, ticks(0), r);
        s.close_windows(r);
        s.deliver(
            0,
            Instant::after_epoch(Duration::from_secs(1)),
            ticks(32_400_000),
            r,
        );
        s.close_windows(r);
        assert_eq!(
            s.granularity(
                Instant::after_epoch(Duration::from_secs(1)),
                Duration::from_secs(3)
            ),
            Duration::from_millis(1_200)
        );
    }

    #[test]
    fn deliveries_in_one_chunk_epoch_are_one_window_however_far_apart() {
        let mut s = set();
        let r = short(1, None);
        s.deliver(0, Instant::ZERO, ticks(0), r);
        s.deliver(
            0,
            Instant::after_epoch(Duration::from_millis(2)),
            ticks(540_000),
            r,
        );
        s.deliver(
            0,
            Instant::after_epoch(Duration::from_millis(4)),
            ticks(1_080_000),
            r,
        );
        s.deliver(
            0,
            Instant::after_epoch(Duration::from_millis(6)),
            ticks(1_620_000),
            r,
        );
        assert!(!s.granularity_known(
            Instant::after_epoch(Duration::from_millis(6)),
            Duration::from_secs(3),
            Duration::MAX
        ));
    }

    #[test]
    fn deliveries_exactly_one_coalescing_window_apart_are_separate_windows() {
        let mut s = set();
        let r = short(0, None);
        s.deliver(0, Instant::ZERO, ticks(0), r);
        s.deliver(
            0,
            Instant::after_epoch(Duration::from_millis(1)),
            ticks(540_000),
            r,
        );
        s.deliver(
            0,
            Instant::after_epoch(Duration::from_millis(3)),
            ticks(1_080_000),
            r,
        );
        s.deliver(
            0,
            Instant::after_epoch(Duration::from_millis(5)),
            ticks(1_620_000),
            r,
        );
        assert!(s.granularity_known(
            Instant::after_epoch(Duration::from_millis(5)),
            Duration::from_secs(3),
            Duration::MAX
        ));
    }

    #[test]
    fn clearing_the_set_forgets_every_track_and_delivery() {
        let mut s = set();
        let r = short(0, None);
        s.deliver(0, Instant::ZERO, clock(1), r);
        s.register(7, Instant::ZERO);
        assert_eq!(s.len(), 2);
        s.clear();
        assert_eq!(s.len(), 0);
        assert_eq!(
            s.effective(Instant::ZERO, Duration::from_secs(3), true),
            None
        );
        assert!(!s.is_live(0, Instant::ZERO, Duration::from_secs(3)));
        assert_eq!(
            s.granularity(Instant::ZERO, Duration::from_secs(3)),
            Duration::ZERO
        );
    }

    #[test]
    fn only_a_known_speaking_track_is_live() {
        let mut s = set();
        let r = short(0, None);
        let silence = Duration::from_secs(3);
        s.deliver(1, Instant::ZERO, clock(0), r);
        assert!(s.is_live(1, Instant::ZERO, silence));
        assert!(!s.is_live(9, Instant::ZERO, silence));
        s.deliver(2, Instant::ZERO, clock(0), r);
        s.deliver(
            2,
            Instant::after_epoch(Duration::from_secs(20)),
            clock(20),
            r,
        );
        assert!(!s.is_live(1, Instant::after_epoch(Duration::from_secs(20)), silence));
        s.deliver(
            1,
            Instant::after_epoch(Duration::from_secs(20)),
            clock(20),
            r,
        );
        assert!(s.is_live(1, Instant::after_epoch(Duration::from_secs(20)), silence));
    }

    #[test]
    fn a_track_that_never_delivered_does_not_block_the_granularity_gate() {
        let mut s = set();
        let r = short(1, None);
        s.register(1, Instant::ZERO);
        s.deliver(0, Instant::ZERO, ticks(0), r);
        s.close_windows(r);
        s.deliver(
            0,
            Instant::after_epoch(Duration::from_millis(1)),
            ticks(540_000),
            r,
        );
        s.close_windows(r);
        s.deliver(
            0,
            Instant::after_epoch(Duration::from_millis(2)),
            ticks(1_080_000),
            r,
        );
        s.close_windows(r);
        s.deliver(
            0,
            Instant::after_epoch(Duration::from_millis(3)),
            ticks(1_620_000),
            r,
        );
        s.close_windows(r);
        assert!(s.granularity_known(
            Instant::after_epoch(Duration::from_millis(3)),
            Duration::from_secs(3),
            Duration::MAX
        ));
    }

    #[test]
    fn a_registered_track_never_gives_up_its_slot() {
        let silence = Duration::from_secs(3);
        let mut s = TrackSet::new(Duration::from_secs(30), Duration::from_secs(30), 2);
        let r = short(1, None);
        s.register(1, Instant::ZERO);
        for ms in (0..200_000).step_by(1_000) {
            s.deliver(2, Instant::from_millis(ms), clock(ms / 1_000), r);
        }
        s.make_room(3, silence);
        assert_eq!(s.v.iter().map(|t| t.id).collect::<Vec<_>>(), [1, 2]);
    }
}
