//! The buffer controller: estimator + policy + state machine + events.
//!
//! **Two clock domains, kept apart.** The jitter estimator is fed the 27 MHz
//! *PCR* through [`BufferController::on_chunk`] (when a chunk carries one).
//! The *lead* is measured in the *playback (PTS) domain*: the caller reports
//! the end of the last demuxed sample with [`BufferController::on_media`] and
//! the renderer clock with [`BufferController::on_tick`], both PTS-derived
//! (`PTS90k x 300`, see [`crate::pts90k_to_clock27`]). PCR typically runs ahead
//! of PTS by the mux/decoder delay, so a lead taken from PCR would overstate
//! what can play; every position in an [`Event`] is in the PTS domain.
//!
//! **PCR-less fallback.** If no chunk with a PCR has ever been fed, the
//! estimator is fed from `on_media` (its `media_end` is the media time), one
//! track's own series: the first track to deliver, until it is removed or
//! silent. Never the minimum over tracks, which jumps whenever a track joins
//! behind or the limiting track changes. The first PCR seen switches the estimator to PCR for good (its baseline is
//! reset once because the two clocks differ); from then on `on_media` never
//! feeds the estimator.
//!
//! **Stale and stopped clocks.** A first media end far from the PCR is not the
//! origin of the fill once its track reports one that is near (see
//! [`crate::tracks`]). When a track's end jumps far behind playback and comes
//! back, playback resumes where it was, at most once per
//! [`JitterConfig::hold`](crate::JitterConfig::hold). When chunks go on without
//! PCRs for [`ControllerConfig::track_silence_timeout`], time alone moves the
//! target.
//!
//! **Several tracks.** A TS mux sends video well ahead of play time and audio
//! close to real time, so the media that can be *played* ends at the least
//! advanced rendered track. The lead is therefore measured against the
//! **minimum media end over the rendered tracks**: either the caller reduces
//! them and calls [`BufferController::on_media`] with that minimum, or it
//! reports each track with [`BufferController::on_track_media`] and the
//! controller does it (see [`crate::tracks`] for the active/silent rules).

use core::time::Duration;

use crate::config::{ControllerConfig, REARM_DEN, REARM_NUM, TICKS_PER_US};
use crate::error::Error;
use crate::events::{Event, EventQueue, Hint, Reason, State, Stats};
use crate::jitter::{DeliveryJitter, SampleOutcome};
use crate::policy::Policy;
use crate::stall_memory::StallMemorySnapshot;
use crate::time::{instant_micros, micros_as_duration, window_micros};
use crate::tracks::{DEFAULT_TRACK, Effective, StepRules, TrackSet, nearer};
use broadcast_common::clock33::Clock27;
use broadcast_core::stage::Instant;

fn dur(us: u64) -> Duration {
    Duration::from_micros(us)
}
use broadcast_common::clock33::pcr_signed_distance;

const TICKS_PER_US_I: i64 = TICKS_PER_US as i64;

/// Fewest known tracks for a limiting track to be meaningful.
const MIN_LIMITING_TRACKS: usize = 2;

/// Signed lead in microseconds of `media_end` over `from` (PTS domain).
fn lead_between(from: Clock27, media_end: Clock27) -> i64 {
    pcr_signed_distance(from.ticks(), media_end.ticks()) / TICKS_PER_US_I
}

/// Is `end` more than `limit` behind `position`?
fn is_behind(position: Clock27, end: Clock27, limit: Duration) -> bool {
    let limit = i64::try_from(window_micros(limit)).unwrap_or(i64::MAX);
    lead_between(position, end) < -limit
}

fn to_u64(v: i64) -> u64 {
    u64::try_from(v.max(0)).unwrap_or(0)
}

/// The decision engine. Sans-IO: the caller passes every clock reading.
#[derive(Clone, Debug)]
pub struct BufferController {
    cfg: ControllerConfig,
    jitter: DeliveryJitter,
    policy: Policy,
    events: EventQueue,
    state: State,
    reason: Reason,
    started: bool,
    neutral_pause: bool,
    last_tick: Instant,
    latest: Instant,
    last_chunk_at: Option<Instant>,
    gap_end_at: Option<Instant>,
    chunks: u64,
    tracks: TrackSet,
    queue_start: Option<Clock27>,
    last_playback: Option<Clock27>,
    fill_from: Option<Clock27>,
    /// The track whose end jumped far behind playback, and where playback was.
    left_at: Option<(u32, Clock27)>,
    /// When playback last went back to such a position.
    returned_at: Option<Instant>,
    /// The latest PCR of the current timeline.
    pcr: Option<Clock27>,
    /// Arrival of the last chunk with a PCR.
    last_pcr_at: Option<Instant>,
    pause_at: Instant,
    source_down: bool,
    degraded: bool,
    pcr_seen: bool,
    fed_media: bool,
    media_ref: Option<u32>,
    below_since: Option<Instant>,
    over_armed: bool,
    reported_target: u64,
    lead: i64,
    stalls: u32,
    reprimes: u32,
    last_stall_depth: Duration,
    longest_freeze: Duration,
    regressions: u32,
    discontinuities: u32,
    hints: u32,
}

impl BufferController {
    /// Build a controller, optionally seeded with a persisted stall memory
    /// (age it with [`StallMemorySnapshot::aged`] first).
    ///
    /// # Errors
    /// Any [`ControllerConfig::validate`] failure.
    pub fn new(cfg: ControllerConfig, seed: Option<StallMemorySnapshot>) -> Result<Self, Error> {
        cfg.validate()?;
        let mut c = Self {
            jitter: DeliveryJitter::new(cfg.jitter)?,
            policy: Policy::new(cfg.policy),
            events: EventQueue::new(cfg.event_queue_cap),
            state: State::Buffering,
            reason: Reason::Startup,
            started: false,
            neutral_pause: false,
            last_tick: Instant::ZERO,
            latest: Instant::ZERO,
            last_chunk_at: None,
            gap_end_at: None,
            chunks: 0,
            tracks: TrackSet::new(cfg.granularity_hold, cfg.granularity_decay, cfg.max_tracks),
            queue_start: None,
            last_playback: None,
            fill_from: None,
            left_at: None,
            returned_at: None,
            pcr: None,
            last_pcr_at: None,
            pause_at: Instant::ZERO,
            source_down: false,
            degraded: false,
            pcr_seen: false,
            fed_media: false,
            media_ref: None,
            below_since: None,
            over_armed: true,
            reported_target: window_micros(cfg.policy.min),
            lead: 0,
            stalls: 0,
            reprimes: 0,
            last_stall_depth: Duration::ZERO,
            longest_freeze: Duration::ZERO,
            regressions: 0,
            discontinuities: 0,
            hints: 0,
            cfg,
        };
        if let Some(s) = seed {
            c.restore_memory(s);
        }
        Ok(c)
    }

    /// The validated configuration in force.
    #[must_use]
    pub fn config(&self) -> &ControllerConfig {
        &self.cfg
    }

    /// One chunk arrived. `pcr_27mhz` is a PCR (raw, wrapped) of the chunk if
    /// it has one. Call this BEFORE [`on_media`](Self::on_media) for the same
    /// chunk.
    ///
    /// **Several PCRs in one chunk: one call for each, in order**, all at the
    /// same `arrival`, the chunk's `bytes` with the last and 0 with the others,
    /// then the media ends. With the last one alone, a chunk that holds more
    /// than [`JitterConfig::discontinuity`](crate::JitterConfig::discontinuity)
    /// of media (32 KB at 250 kbit/s) looks like a clock jump whenever it
    /// arrives in a burst, and each jump throws the fill away.
    ///
    /// **Delivery instant.** A chunk boundary is the delivery instant of the
    /// per-track granularity floor: every
    /// [`on_track_media`](Self::on_track_media) call for a track between two
    /// `on_chunk` calls is ONE delivery (step = end after the last call - end
    /// before the first). Reporting once per delivered chunk or once per
    /// demuxed sample gives the same floor. A caller that never calls
    /// `on_chunk` gets calls less than [`COALESCE`](crate::COALESCE)
    /// apart coalesced instead. The step is folded in (and the target
    /// re-evaluated) at the next `on_chunk`.
    pub fn on_chunk(&mut self, arrival: Instant, bytes: u32, pcr_27mhz: Option<Clock27>) {
        self.latest = self.latest.max(arrival);
        // the previous chunk's deliveries are complete: fold their steps before
        // this chunk's arrival can mark a gap
        self.tracks.close_windows(self.step_rules());
        if self.cfg.track_granularity && self.granularity_need(arrival) > self.policy.target() {
            self.after_sample(arrival);
        }
        self.chunks = self.chunks.wrapping_add(1).max(1);
        if self
            .last_chunk_at
            .is_some_and(|t| arrival.saturating_duration_since(t) >= self.cfg.nodata_after)
        {
            self.gap_end_at = Some(arrival);
        }
        self.last_chunk_at = Some(self.last_chunk_at.map_or(arrival, |t| t.max(arrival)));
        if let Some(pcr) = pcr_27mhz {
            self.last_pcr_at = Some(arrival);
            if !self.pcr_seen {
                self.pcr_seen = true;
                if self.fed_media {
                    self.jitter.reset_baseline();
                    self.fed_media = false;
                }
            }
            self.feed(arrival, pcr, bytes);
            self.pcr = Some(pcr);
        } else if self.pcr_stopped(arrival) {
            self.after_sample(arrival);
        }
    }

    /// Has there been no PCR for the silence timeout, after there were some?
    /// Time alone then moves the target.
    fn pcr_stopped(&self, now: Instant) -> bool {
        self.last_pcr_at
            .is_some_and(|t| now.saturating_duration_since(t) >= self.cfg.track_silence_timeout)
    }

    /// The demuxer's media position advanced: `media_end_27mhz` is the end of
    /// the last demuxed sample in the **playback (PTS) domain** (27 MHz ticks;
    /// `PTS90k x 300`). The first value after (re)start is taken as the oldest
    /// buffered position; report the first sample's *start* PTS as a
    /// zero-length first report so that sample is not skipped.
    ///
    /// **Caller contract (join point).** The first end reported is the start
    /// origin (with several tracks, the earliest first report). Report the
    /// first end only from the join point (the first video random-access
    /// point) and never report an end for media before it: audio reported
    /// before the join point (normal in a TS mux, audio is ~1 s behind video)
    /// anchors the origin that much early and the start loses that much audio
    /// cushion. The controller cannot see RAPs, so the caller must withhold
    /// ends before the join point.
    ///
    /// `media_end_27mhz` means **the end of the media playable on ALL rendered
    /// tracks**: when audio and video are both rendered the caller must pass
    /// the *minimum* of their ends (video is typically ~1 s ahead of audio in a
    /// TS mux; judging the lead on video alone makes audio arrive after its
    /// play time). Or use [`on_track_media`](Self::on_track_media) and let the
    /// controller take the minimum.
    ///
    /// Mixing: this is shorthand for
    /// `on_track_media(now, DEFAULT_TRACK, media_end)` (track 0), so
    /// it participates in the same per-track minimum as any explicit track.
    pub fn on_media(&mut self, now: Instant, media_end: Clock27) {
        self.on_track_media(now, DEFAULT_TRACK, media_end);
    }

    /// Announce that `track` will be rendered, so a start or resume waits for
    /// it before its first delivery. A registered track that never delivers is
    /// excluded once other tracks have delivered for
    /// [`ControllerConfig::track_silence_timeout`] without it (never after a
    /// global delivery gap). Optional:
    /// an unregistered track becomes active on its first delivery (join-point
    /// contract: see [`on_media`](Self::on_media), report only from the join
    /// point). At most
    /// [`ControllerConfig::max_tracks`](crate::ControllerConfig::max_tracks) distinct tracks are kept.
    pub fn register_track(&mut self, track: u32) {
        self.tracks.make_room(track, self.cfg.track_silence_timeout);
        self.tracks.register(track, self.latest);
    }

    /// Remove `track` (a replaced or dead audio/video track) so it can no
    /// longer hold back the lead: its end and any registration are forgotten
    /// at once, so the minimum is taken over the remaining tracks and a
    /// start/resume that was waiting on it is released on the next tick.
    /// [`Stats::limiting_track`] and the track named by a later `Pause` follow
    /// the remaining set. An unknown `track` is a no-op. If no track is left
    /// there is no effective end (ticks do nothing, as before the first
    /// delivery) until a track delivers or is registered again. The track may
    /// be reported again later; it then rejoins as a new one.
    pub fn unregister_track(&mut self, track: u32) {
        self.tracks.unregister(track);
    }

    /// Per-track media position: `media_end_27mhz` is the end of the last
    /// demuxed sample of `track` in the playback (PTS) domain (same units and
    /// first-report rule and join-point caller contract as
    /// [`on_media`](Self::on_media)). The controller keeps
    /// every track's end and measures the lead against the **minimum over the
    /// active tracks**. A track is excluded only when it is silent *relative to
    /// the other tracks*: its last delivery is at least
    /// [`ControllerConfig::track_silence_timeout`] before the most recent
    /// delivery on any track. A global delivery gap (nothing delivered
    /// anywhere) excludes nobody: the minimum of the last ends is kept, so a
    /// reconnect does not make the controller resume on stale data. A `Pause` for starvation names the
    /// limiting track in [`Event::Pause::track`] and [`Stats::limiting_track`].
    ///
    /// A `now` earlier than the latest instant seen on any call is clamped to it, as
    /// [`on_hint`](Self::on_hint) does, so a stepped-back clock cannot stamp a delivery in the past.
    pub fn on_track_media(&mut self, now: Instant, track: u32, media_end: Clock27) {
        let now = now.max(self.latest);
        self.latest = now;
        self.jitter.anchor(now);
        self.tracks.make_room(track, self.cfg.track_silence_timeout);
        let jumps = self
            .tracks
            .note_jump(track, now, media_end, self.cfg.jitter.discontinuity);
        let rules = self.step_rules();
        let Some(first) = self.tracks.deliver(track, now, media_end, rules) else {
            return;
        };
        if !self.pcr_seen && !jumps && self.has_jumped(now, track, media_end) {
            self.start_over(now, track);
            let rules = self.step_rules();
            self.tracks.deliver(track, now, media_end, rules);
        }
        if self.granularity_need(now) > self.policy.target() {
            // a coarser delivery cadence than the target covers: raise it now,
            // not at the next PCR chunk
            self.after_sample(now);
        }
        if !self.pcr_seen && self.effective().is_some() && self.feeds_estimator(track) {
            self.fed_media = true;
            self.feed(now, media_end, 0);
        }
        match self.queue_start {
            None => self.queue_start = Some(media_end),
            Some(q) if first && pcr_signed_distance(q.ticks(), media_end.ticks()) < 0 => {
                self.queue_start = Some(media_end);
            }
            Some(_) => {}
        }
    }

    /// Without a PCR: has the timeline jumped, whether or not the estimator sees it? It gets no
    /// end while a registered track is waited for, and none that jumps while it follows a track
    /// that reports once in minutes. A `track` that has jumped has taken the timeline along when
    /// the position is nearer to where it would be, and the others are nearer to where it is.
    fn has_jumped(&self, now: Instant, track: u32, end: Clock27) -> bool {
        let Some(unjumped) = self.tracks.unjumped(track, end) else {
            return false;
        };
        let position = if self.state == State::Playing {
            self.last_playback
        } else {
            self.fill_origin(now)
        };
        position.is_some_and(|p| nearer(p, unjumped, end))
            && self
                .tracks
                .other_ends(track, now, self.cfg.track_silence_timeout)
                .all(|e| nearer(e, end, unjumped))
    }

    fn start_over(&mut self, now: Instant, track: u32) {
        if self.state == State::Playing {
            self.rebaseline(now, true);
        } else {
            self.restart_pending_fill();
        }
        if !self.media_ref.is_some_and(|r| self.tracks.is_dense(r)) {
            self.media_ref = Some(track);
        }
    }

    /// A track taking over the PCR-less feed starts a fresh baseline: its
    /// media clock is offset from the previous track's.
    fn feeds_estimator(&mut self, track: u32) -> bool {
        if self.media_ref == Some(track) {
            return true;
        }
        if let Some(r) = self.media_ref {
            if self
                .tracks
                .is_live(r, self.latest, self.cfg.track_silence_timeout)
            {
                return false;
            }
            if self.fed_media {
                self.jitter.reset_baseline();
            }
        }
        self.media_ref = Some(track);
        true
    }

    fn step_rules(&self) -> StepRules {
        StepRules {
            max_interval: self.cfg.track_silence_timeout,
            max_excess: self.cfg.nodata_after,
            gap_end_at: self.gap_end_at,
            epoch: self.chunks,
            pcr: self.pcr,
        }
    }

    fn effective(&self) -> Option<Effective> {
        self.tracks.effective(
            self.latest,
            self.cfg.track_silence_timeout,
            self.state != State::Playing,
        )
    }

    /// The limiting track, only meaningful with two or more tracks known.
    fn limiting(&self) -> Option<u32> {
        if self.tracks.len() < MIN_LIMITING_TRACKS {
            return None;
        }
        self.effective().map(|e| e.limiting)
    }

    /// Delivery-granularity floor (`step + margin`), 0 when disabled or unknown.
    fn granularity_need(&self, now: Instant) -> Duration {
        if !self.cfg.track_granularity {
            return Duration::ZERO;
        }
        let g = self.tracks.granularity(now, self.cfg.track_silence_timeout);
        micros_as_duration(self.policy.granularity_need_us(instant_micros(g)))
    }

    fn feed(&mut self, arrival: Instant, media: Clock27, bytes: u32) {
        match self.jitter.on_chunk(arrival, media, bytes) {
            SampleOutcome::Accepted => self.after_sample(arrival),
            SampleOutcome::Discontinuity => {
                self.rebaseline(arrival, false);
                self.after_sample(arrival);
            }
            SampleOutcome::NonMonotonicArrival => {
                self.regressions = self.regressions.saturating_add(1);
            }
            SampleOutcome::Duplicate => {}
        }
    }

    fn after_sample(&mut self, now: Instant) {
        let base = instant_micros(self.jitter.baseline());
        let peak = instant_micros(self.jitter.stall_peak_at(now));
        let gran = if self.cfg.track_granularity {
            instant_micros(self.tracks.granularity(now, self.cfg.track_silence_timeout))
        } else {
            0
        };
        let need = self.policy.need_with_granularity_us(base, peak, gran);
        let max = instant_micros(self.cfg.policy.max);
        if need > max {
            if self.over_armed {
                self.over_armed = false;
                self.events.push(Event::OverMax {
                    need: dur(need),
                    max: dur(max),
                });
            }
        } else if u128::from(need) * u128::from(REARM_DEN)
            <= u128::from(max) * u128::from(REARM_NUM)
        {
            self.over_armed = true;
        }
        let new = self.policy.follow(need, now);
        let old = self.reported_target;
        if new != old {
            let bound = new == instant_micros(self.cfg.policy.min) || new == max;
            let moved = new.max(old) - new.min(old);
            if moved >= instant_micros(self.cfg.jitter.bucket) || bound {
                self.reported_target = new;
                self.events.push(Event::TargetChanged {
                    old: dur(old),
                    new: dur(new),
                });
            }
        }
    }

    /// Periodic tick (recommended 50 ms). `playback_27mhz` is the renderer
    /// clock in the PTS domain, `None` while it is not running; it is only
    /// read while `Playing` (while paused the controller uses the position it
    /// told the caller to hold).
    pub fn on_tick(&mut self, now: Instant, playback_27mhz: Option<Clock27>) {
        let now = if now < self.last_tick {
            self.regressions = self.regressions.saturating_add(1);
            self.last_tick
        } else {
            self.last_tick = now;
            now
        };
        self.latest = self.latest.max(now);
        self.jitter.anchor(now);
        if playback_27mhz.is_some() {
            self.last_playback = playback_27mhz;
        }
        let Some(media_end) = self.effective().map(|e| e.end) else {
            return;
        };
        if self.state == State::Playing {
            let Some(p) = playback_27mhz else { return };
            let lead = lead_between(p, media_end);
            self.lead = lead;
            if lead <= i64::try_from(instant_micros(self.cfg.starve_threshold)).unwrap_or(i64::MAX)
            {
                self.pause_starved(now, p, media_end, lead);
            } else {
                self.maybe_reprime(now, p, media_end, lead);
            }
            return;
        }
        let Some(origin) = self.fill_origin(now) else {
            return;
        };
        let lead = lead_between(origin, media_end);
        self.lead = lead;
        let need = instant_micros(self.exit_target(now));
        if lead >= i64::try_from(need).unwrap_or(i64::MAX) && self.granularity_ready(now) {
            self.begin_playing(now, origin, lead);
        }
    }

    /// The position the fill is measured from.
    fn fill_origin(&self, now: Instant) -> Option<Clock27> {
        self.position_returned_to()
            .or(self.fill_from)
            .or_else(|| {
                self.tracks
                    .moved_origin(now, self.cfg.track_silence_timeout)
            })
            .or(self.queue_start)
    }

    /// Where playback was, once the track that jumped far behind it is back.
    fn position_returned_to(&self) -> Option<Clock27> {
        let (track, position) = self.left_at?;
        let end = self.tracks.end_of(track)?;
        (!is_behind(position, end, self.cfg.jitter.discontinuity)).then_some(position)
    }

    /// Start/resume gate on the delivery granularity (see the module docs of
    /// [`crate::tracks`]): every delivering track must have shown enough
    /// deliveries to know its cadence, bounded by the start fill so a slow
    /// track cannot block forever.
    fn granularity_ready(&self, now: Instant) -> bool {
        !self.cfg.track_granularity
            || self.tracks.granularity_known(
                now,
                self.cfg.track_silence_timeout,
                self.policy.start(),
            )
    }

    fn exit_target(&self, now: Instant) -> Duration {
        if !self.started {
            self.policy.start()
        } else if self.neutral_pause {
            self.policy.target()
        } else {
            self.policy.resume(self.jitter.stall_peak_at(now))
        }
    }

    fn begin_playing(&mut self, now: Instant, origin: Clock27, lead: i64) {
        let lead = dur(to_u64(lead));
        if self.started {
            let freeze = now.saturating_duration_since(self.pause_at);
            self.longest_freeze = self.longest_freeze.max(freeze);
            if !self.neutral_pause {
                self.last_stall_depth = self.jitter.stall_peak_at(now);
            }
            self.events.push(Event::Resume {
                media_27mhz: origin,
                lead,
            });
        } else {
            self.started = true;
            self.events.push(Event::StartPlaying {
                media_27mhz: origin,
                lead,
            });
        }
        if self.position_returned_to().is_some() {
            self.returned_at = Some(now);
        }
        self.state = State::Playing;
        self.fill_from = None;
        self.left_at = None;
        self.neutral_pause = false;
        self.below_since = None;
    }

    fn enter_pause(
        &mut self,
        now: Instant,
        hold_at: Clock27,
        reason: Reason,
        neutral: bool,
        lead: i64,
        track: Option<u32>,
    ) {
        self.reason = reason;
        self.neutral_pause = neutral;
        self.pause_at = now;
        self.below_since = None;
        let resume_target = if neutral {
            self.policy.target()
        } else {
            self.policy.resume(self.jitter.stall_peak_at(now))
        };
        self.events.push(Event::Pause {
            hold_at_27mhz: hold_at,
            reason,
            depth: dur(to_u64(lead)),
            resume_target,
            track,
        });
    }

    fn pause_starved(&mut self, now: Instant, playback: Clock27, media_end: Clock27, lead: i64) {
        let hold_at = if lead < 0 { media_end } else { playback };
        let silent = self
            .last_chunk_at
            .is_none_or(|t| now.saturating_duration_since(t) >= self.cfg.nodata_after);
        let reason = if self.source_down || silent {
            Reason::NoData
        } else {
            Reason::DataArriving
        };
        self.stalls = self.stalls.saturating_add(1);
        if reason == Reason::DataArriving {
            // Starved with data flowing (track-limited delivery, no gap): the
            // PDV never saw it, so charge the failed target to the stall memory
            // (a repeat then ratchets the target and the resume bar).
            self.jitter.note_starvation(now, self.policy.target());
        }
        let track = self.limiting();
        self.enter_pause(now, hold_at, reason, false, lead, track);
        if reason == Reason::DataArriving {
            // after the Pause event: the target follows the new stall memory now
            self.after_sample(now);
        }
        self.state = State::Starved;
        self.tracks.settle(hold_at);
        self.fill_from = Some(hold_at);
        let rested = self
            .returned_at
            .is_none_or(|t| now.saturating_duration_since(t) >= self.cfg.jitter.hold);
        self.left_at = self
            .effective()
            .filter(|e| rested && is_behind(playback, e.end, self.cfg.granularity_hold))
            .map(|e| (e.limiting, playback));
    }

    fn maybe_reprime(&mut self, now: Instant, playback: Clock27, media_end: Clock27, lead: i64) {
        let floor = self.cfg.policy.reprime_floor;
        if floor == Duration::ZERO {
            return;
        }
        if lead < i64::try_from(instant_micros(floor)).unwrap_or(i64::MAX) {
            let since = *self.below_since.get_or_insert(now);
            if now.saturating_duration_since(since) >= self.cfg.policy.reprime_hold {
                let hold_at = if lead < 0 { media_end } else { playback };
                self.reprimes = self.reprimes.saturating_add(1);
                let track = self.limiting();
                self.enter_pause(now, hold_at, Reason::Reprime, true, lead, track);
                self.state = State::Starved;
                self.fill_from = Some(hold_at);
            }
        } else {
            self.below_since = None;
        }
    }

    /// Report an out-of-band hint. `Reconnected` must be sent before the
    /// first chunk of the new connection is fed.
    pub fn on_hint(&mut self, now: Instant, hint: Hint) {
        let now = now.max(self.latest);
        self.latest = now;
        self.jitter.anchor(now);
        self.hints = self.hints.saturating_add(1);
        match hint {
            Hint::InputDegraded => self.degraded = true,
            Hint::InputRecovered => self.degraded = false,
            Hint::SourceEnded | Hint::SourceError => self.source_down = true,
            Hint::Reconnected => {
                self.source_down = false;
                self.rebaseline(now, true);
            }
            Hint::SyncLoss | Hint::PcrDiscontinuity => self.rebaseline(now, true),
        }
    }

    /// The timeline jumped while a registered track is still waited for and there is no PCR:
    /// nothing feeds the estimator then. The fill starts over on the new timeline, the wait
    /// goes on.
    fn restart_pending_fill(&mut self) {
        self.jitter.reset_baseline();
        self.discontinuities = self.discontinuities.saturating_add(1);
        self.tracks.restart_fill();
        self.queue_start = None;
        self.left_at = None;
        self.fill_from = None;
        if self.state == State::Starved {
            self.state = State::Buffering;
            self.reason = Reason::Discontinuity;
            self.neutral_pause = true;
        }
        self.events.push(Event::Rebaselined);
    }

    fn rebaseline(&mut self, now: Instant, reset_jitter: bool) {
        if reset_jitter {
            self.jitter.reset_baseline();
        }
        self.pcr = None;
        self.left_at = None;
        self.discontinuities = self.discontinuities.saturating_add(1);
        let old_end = self.effective().map(|e| e.end);
        self.tracks.rebaseline(now);
        self.queue_start = None;
        match self.state {
            State::Playing => {
                let hold_at = match (self.last_playback, old_end) {
                    (Some(p), Some(e)) => {
                        if lead_between(p, e) >= 0 {
                            p
                        } else {
                            e
                        }
                    }
                    (None, Some(e)) => e,
                    (Some(p), None) => p,
                    (None, None) => Clock27::from_27mhz(0).expect("zero is on the clock"),
                };
                let lead = self.lead;
                self.enter_pause(now, hold_at, Reason::Discontinuity, true, lead, None);
                self.state = State::Buffering;
                self.fill_from = None;
            }
            State::Starved => {
                self.state = State::Buffering;
                self.reason = Reason::Discontinuity;
                self.neutral_pause = true;
                self.fill_from = None;
            }
            State::Buffering => self.fill_from = None,
        }
        self.events.push(Event::Rebaselined);
    }

    /// Next pending event, oldest first. An `EventsDropped` precedes the
    /// survivors after an overflow.
    pub fn poll_event(&mut self) -> Option<Event> {
        self.events.poll()
    }

    /// Current state.
    #[must_use]
    pub fn state(&self) -> State {
        self.state
    }

    /// Current desired lead; always within `[min, max]`.
    #[must_use]
    pub fn target(&self) -> Duration {
        self.policy.target()
    }

    /// Statistics snapshot.
    #[must_use]
    pub fn stats(&self) -> Stats {
        let lead = dur(to_u64(self.lead));
        Stats {
            state: self.state,
            reason: self.reason,
            lead,
            target: self.policy.target(),
            stalls: self.stalls,
            reprimes: self.reprimes,
            last_stall_depth: self.last_stall_depth,
            longest_freeze: self.longest_freeze,
            est: self.jitter.estimate(),
            clock_regressions: self.regressions,
            discontinuities: self.discontinuities,
            hints_seen: self.hints,
            events_dropped: self.events.dropped_total(),
            input_degraded: self.degraded,
            window_overflows: self.jitter.window_overflows(),
            limiting_track: self.limiting(),
        }
    }

    /// The stall memory, for persistence (age it on restore with
    /// [`StallMemorySnapshot::aged`]).
    #[must_use]
    pub fn snapshot_memory(&self) -> StallMemorySnapshot {
        self.jitter.snapshot_at(self.latest)
    }

    /// Install a stall memory and lift the target to what it implies.
    pub fn restore_memory(&mut self, snapshot: StallMemorySnapshot) {
        self.jitter.restore(snapshot);
        self.reseed();
    }

    fn reseed(&mut self) {
        let peak = instant_micros(self.jitter.stall_peak_at(self.latest));
        self.policy.raise(self.policy.need_us(0, peak));
        self.reported_target = self.policy.target_us();
    }

    /// New channel (`keep_memory = false`) or reconnect-style restart
    /// (`keep_memory = true`): back to the first fill; counters are kept.
    pub fn reset(&mut self, keep_memory: bool) {
        let kept = keep_memory.then(|| self.jitter.snapshot_at(self.latest));
        self.jitter.reset();
        self.policy.reset();
        self.events.clear();
        self.state = State::Buffering;
        self.reason = Reason::Startup;
        self.started = false;
        self.neutral_pause = false;
        self.last_chunk_at = None;
        self.gap_end_at = None;
        self.tracks.clear();
        self.queue_start = None;
        self.last_playback = None;
        self.fill_from = None;
        self.left_at = None;
        self.returned_at = None;
        self.pcr = None;
        self.last_pcr_at = None;
        self.source_down = false;
        self.degraded = false;
        self.pcr_seen = false;
        self.fed_media = false;
        self.media_ref = None;
        self.below_since = None;
        self.over_armed = true;
        self.lead = 0;
        self.reported_target = instant_micros(self.cfg.policy.min);
        if let Some(s) = kept {
            self.restore_memory(s);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::BufferController;
    use crate::config::{ControllerConfig, JitterConfig, PolicyConfig};
    use crate::events::{Event, Hint, Reason, State};
    use crate::jitter::DeliveryJitter;
    use crate::stall_memory::StallMemorySnapshot;
    use crate::tracks::DEFAULT_TRACK;
    use alloc::vec::Vec;
    use broadcast_common::clock33::Clock27;
    use broadcast_core::stage::Instant;
    use core::time::Duration;

    fn ms(n: u64) -> Duration {
        Duration::from_millis(n)
    }

    fn us(n: u64) -> Duration {
        Duration::from_micros(n)
    }

    fn ticks(n: u64) -> Clock27 {
        Clock27::from_27mhz(n).expect("on the clock")
    }

    fn sample_config() -> ControllerConfig {
        ControllerConfig {
            jitter: JitterConfig::for_profile(broadcast_core::Profile::Server),
            policy: PolicyConfig {
                min: ms(20),
                initial: ms(20),
                max: ms(100),
                margin: ms(75),
                ..PolicyConfig::for_profile(broadcast_core::Profile::Server)
            },
            starve_threshold: ms(1),
            ..crate::config::test_config()
        }
    }

    fn plain_config() -> ControllerConfig {
        ControllerConfig {
            jitter: JitterConfig::for_profile(broadcast_core::Profile::Server),
            policy: PolicyConfig {
                min: ms(20),
                initial: ms(20),
                max: ms(100),
                margin: Duration::ZERO,
                ..PolicyConfig::for_profile(broadcast_core::Profile::Server)
            },
            starve_threshold: ms(1),
            ..crate::config::test_config()
        }
    }

    fn reprime_config() -> ControllerConfig {
        ControllerConfig {
            jitter: JitterConfig::for_profile(broadcast_core::Profile::Server),
            policy: PolicyConfig {
                min: ms(20),
                initial: ms(20),
                max: ms(1_000),
                margin: Duration::ZERO,
                reprime_floor: ms(200),
                reprime_hold: ms(1_000),
                ..PolicyConfig::for_profile(broadcast_core::Profile::Server)
            },
            starve_threshold: ms(1),
            track_granularity: false,
            ..crate::config::test_config()
        }
    }

    fn drain(c: &mut BufferController) -> Vec<Event> {
        let mut out = Vec::new();
        while let Some(e) = c.poll_event() {
            out.push(e);
        }
        out
    }

    fn over_max(c: &mut BufferController) -> Vec<(Duration, Duration)> {
        drain(c)
            .into_iter()
            .filter_map(|e| match e {
                Event::OverMax { need, max } => Some((need, max)),
                _ => None,
            })
            .collect()
    }

    fn pauses(c: &mut BufferController) -> Vec<(u64, Reason)> {
        drain(c)
            .into_iter()
            .filter_map(|e| match e {
                Event::Pause {
                    hold_at_27mhz,
                    reason,
                    ..
                } => Some((hold_at_27mhz.ticks(), reason)),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn over_max_fires_once_and_rearms_at_three_quarters_of_the_cap() {
        let mut c = BufferController::new(sample_config(), None).expect("config validates");
        c.jitter.note_starvation(Instant::ZERO, ms(100));
        c.after_sample(Instant::ZERO);
        assert_eq!(over_max(&mut c), [(us(119_921), ms(100))]);
        c.after_sample(Instant::ZERO);
        assert!(
            over_max(&mut c).is_empty(),
            "a held excursion must not repeat"
        );
        let jc = c.config().jitter;
        c.jitter = DeliveryJitter::new(jc).expect("config validates");
        c.jitter.note_starvation(Instant::ZERO, ms(70));
        c.after_sample(Instant::ZERO);
        c.jitter.note_starvation(Instant::ZERO, ms(100));
        c.after_sample(Instant::ZERO);
        assert!(
            over_max(&mut c).is_empty(),
            "a need between the re-arm threshold and the cap must not re-arm"
        );
        c.jitter = DeliveryJitter::new(jc).expect("config validates");
        c.after_sample(Instant::ZERO);
        c.jitter.note_starvation(Instant::ZERO, ms(100));
        c.after_sample(Instant::ZERO);
        assert_eq!(over_max(&mut c), [(us(119_921), ms(100))]);
    }

    #[test]
    fn a_need_exactly_at_the_cap_does_not_report_over_max() {
        let cfg = ControllerConfig {
            jitter: JitterConfig::for_profile(broadcast_core::Profile::Server),
            policy: PolicyConfig {
                min: ms(20),
                initial: ms(20),
                max: ms(100),
                margin: ms(100),
                ..PolicyConfig::for_profile(broadcast_core::Profile::Server)
            },
            starve_threshold: ms(1),
            ..crate::config::test_config()
        };
        let mut c = BufferController::new(cfg, None).expect("config validates");
        c.after_sample(Instant::ZERO);
        assert!(over_max(&mut c).is_empty());
    }

    #[test]
    fn a_target_change_is_reported_at_a_bound_or_a_whole_bucket() {
        let mut c = BufferController::new(plain_config(), None).expect("config validates");
        c.policy.follow(0, Instant::ZERO);
        c.policy.raise(29_999);
        c.reported_target = 29_999;
        c.after_sample(Instant::after_epoch(us(100_000)));
        let changed: Vec<(Duration, Duration)> = drain(&mut c)
            .into_iter()
            .filter_map(|e| match e {
                Event::TargetChanged { old, new } => Some((old, new)),
                _ => None,
            })
            .collect();
        assert_eq!(changed, [(us(29_999), ms(20))], "the floor is a bound");

        let mut c = BufferController::new(plain_config(), None).expect("config validates");
        c.policy.follow(0, Instant::ZERO);
        c.reported_target = 30_000;
        c.jitter.note_starvation(Instant::ZERO, ms(42));
        c.after_sample(Instant::after_epoch(us(100_000)));
        let changed: Vec<(Duration, Duration)> = drain(&mut c)
            .into_iter()
            .filter_map(|e| match e {
                Event::TargetChanged { old, new } => Some((old, new)),
                _ => None,
            })
            .collect();
        assert_eq!(changed, [(us(30_000), us(50_367))], "a whole bucket moved");
    }

    fn granularity_rig() -> BufferController {
        let cfg = ControllerConfig {
            jitter: JitterConfig::for_profile(broadcast_core::Profile::Server),
            policy: PolicyConfig {
                min: ms(20),
                initial: ms(20),
                max: ms(200),
                margin: Duration::ZERO,
                ..PolicyConfig::for_profile(broadcast_core::Profile::Server)
            },
            starve_threshold: ms(1),
            ..crate::config::test_config()
        };
        let mut c = BufferController::new(cfg, None).expect("config validates");
        c.on_chunk(Instant::ZERO, 1, None);
        c.on_track_media(Instant::ZERO, DEFAULT_TRACK, ticks(0));
        c.on_chunk(Instant::after_epoch(ms(60)), 1, None);
        c.on_track_media(
            Instant::after_epoch(ms(60)),
            DEFAULT_TRACK,
            ticks(1_620_000),
        );
        c.pcr_seen = true;
        c
    }

    #[test]
    fn a_chunk_at_the_granularity_floor_does_not_raise_the_target() {
        let mut c = granularity_rig();
        c.policy.raise(60_000);
        c.jitter
            .note_starvation(Instant::after_epoch(ms(80)), ms(100));
        drain(&mut c);
        c.on_chunk(Instant::after_epoch(ms(80)), 1, None);
        assert_eq!(c.target(), ms(60));
        assert!(
            !drain(&mut c)
                .iter()
                .any(|e| matches!(e, Event::TargetChanged { .. })),
            "the floor was already the target"
        );
    }

    #[test]
    fn a_track_report_at_the_granularity_floor_does_not_raise_the_target() {
        let mut c = granularity_rig();
        c.on_chunk(Instant::after_epoch(ms(80)), 1, None);
        assert_eq!(c.target(), ms(60));
        c.jitter
            .note_starvation(Instant::after_epoch(ms(80)), ms(100));
        drain(&mut c);
        c.on_track_media(
            Instant::after_epoch(ms(90)),
            DEFAULT_TRACK,
            ticks(2_160_000),
        );
        assert_eq!(c.target(), ms(60));
        assert!(
            !drain(&mut c)
                .iter()
                .any(|e| matches!(e, Event::TargetChanged { .. })),
            "the floor was already the target"
        );
    }

    #[test]
    fn a_later_first_delivery_behind_the_queue_start_moves_it() {
        let mut c = BufferController::new(plain_config(), None).expect("config validates");
        c.on_chunk(Instant::ZERO, 1, None);
        c.on_track_media(Instant::ZERO, 0, ticks(1_000));
        c.on_track_media(Instant::after_epoch(ms(1)), 1, ticks(900));
        assert_eq!(c.queue_start.map(|q| q.ticks()), Some(900));
        c.on_track_media(Instant::after_epoch(ms(2)), 0, ticks(800));
        assert_eq!(
            c.queue_start.map(|q| q.ticks()),
            Some(900),
            "only a track's first report can move the queue start"
        );
    }

    #[test]
    fn a_repeated_tick_instant_is_not_a_clock_regression() {
        let mut c = BufferController::new(plain_config(), None).expect("config validates");
        c.on_tick(Instant::after_epoch(ms(5)), None);
        c.on_tick(Instant::after_epoch(ms(5)), None);
        assert_eq!(c.stats().clock_regressions, 0);
    }

    fn playing(cfg: ControllerConfig) -> BufferController {
        let mut c = BufferController::new(cfg, None).expect("config validates");
        c.on_chunk(Instant::ZERO, 1, None);
        c.on_track_media(Instant::ZERO, DEFAULT_TRACK, ticks(0));
        c.on_track_media(
            Instant::after_epoch(ms(1)),
            DEFAULT_TRACK,
            ticks(27_000_000),
        );
        c.on_tick(Instant::after_epoch(ms(2)), Some(ticks(0)));
        assert_eq!(c.state(), State::Playing);
        drain(&mut c);
        c
    }

    #[test]
    fn a_zero_lead_holds_at_the_playback_position() {
        let mut c = playing(reprime_config());
        let playback = 27_000_000 - 1;
        c.on_tick(Instant::after_epoch(ms(3)), Some(ticks(playback)));
        assert_eq!(pauses(&mut c), [(playback, Reason::DataArriving)]);
    }

    #[test]
    fn a_neutral_resume_does_not_charge_the_stall_memory_to_the_last_stall() {
        let seed = StallMemorySnapshot::new(ms(500), Duration::ZERO);
        let mut c = BufferController::new(reprime_config(), Some(seed)).expect("config validates");
        assert_eq!(c.stats().last_stall_depth, Duration::ZERO);
        c.on_chunk(Instant::ZERO, 1, None);
        c.on_track_media(Instant::ZERO, DEFAULT_TRACK, ticks(0));
        c.on_track_media(
            Instant::after_epoch(ms(1)),
            DEFAULT_TRACK,
            ticks(27_000_000),
        );
        c.on_tick(Instant::after_epoch(ms(2)), Some(ticks(0)));
        assert_eq!(c.state(), State::Playing);
        c.on_hint(Instant::after_epoch(ms(3)), Hint::SyncLoss);
        assert_eq!(c.state(), State::Buffering);
        drain(&mut c);
        c.on_chunk(Instant::after_epoch(ms(4)), 1, None);
        c.on_track_media(
            Instant::after_epoch(ms(4)),
            DEFAULT_TRACK,
            ticks(54_000_000),
        );
        c.on_track_media(
            Instant::after_epoch(ms(5)),
            DEFAULT_TRACK,
            ticks(81_000_000),
        );
        c.on_tick(Instant::after_epoch(ms(6)), Some(ticks(54_000_000)));
        assert_eq!(c.state(), State::Playing);
        assert_eq!(c.stats().last_stall_depth, Duration::ZERO);
    }

    #[test]
    fn a_lead_above_the_reprime_floor_never_starts_the_hold() {
        let mut c = playing(reprime_config());
        let playback = 27_000_000 - 6_750_000;
        c.on_tick(Instant::after_epoch(ms(10)), Some(ticks(playback)));
        c.on_tick(Instant::after_epoch(ms(1_010)), Some(ticks(playback)));
        c.on_tick(Instant::after_epoch(ms(2_010)), Some(ticks(playback)));
        assert!(pauses(&mut c).is_empty());
    }

    #[test]
    fn a_lead_exactly_at_the_reprime_floor_is_not_below_it() {
        let mut c = playing(reprime_config());
        let playback = 27_000_000 - 5_400_000;
        c.on_tick(Instant::after_epoch(ms(10)), Some(ticks(playback)));
        c.on_tick(Instant::after_epoch(ms(1_010)), Some(ticks(playback)));
        assert!(pauses(&mut c).is_empty());
    }

    #[test]
    fn a_lead_held_below_the_floor_for_exactly_the_hold_reprimes_at_the_playback() {
        let mut c = playing(reprime_config());
        let playback = 27_000_000 - 5_373_000;
        c.on_tick(Instant::after_epoch(ms(10)), Some(ticks(playback)));
        assert!(pauses(&mut c).is_empty(), "the hold has not elapsed yet");
        c.on_tick(Instant::after_epoch(ms(1_010)), Some(ticks(playback)));
        assert_eq!(pauses(&mut c), [(playback, Reason::Reprime)]);
    }

    #[test]
    fn a_reprime_resume_does_not_charge_the_stall_memory() {
        let mut c = playing(reprime_config());
        let playback = 27_000_000 - 5_373_000;
        c.on_tick(Instant::after_epoch(ms(10)), Some(ticks(playback)));
        c.on_tick(Instant::after_epoch(ms(1_010)), Some(ticks(playback)));
        assert_eq!(pauses(&mut c), [(playback, Reason::Reprime)]);
        c.on_chunk(Instant::after_epoch(ms(1_020)), 1, None);
        c.on_track_media(
            Instant::after_epoch(ms(1_020)),
            DEFAULT_TRACK,
            ticks(54_000_000),
        );
        c.on_track_media(
            Instant::after_epoch(ms(1_030)),
            DEFAULT_TRACK,
            ticks(81_000_000),
        );
        c.on_tick(Instant::after_epoch(ms(1_040)), Some(ticks(54_000_000)));
        assert_eq!(c.state(), State::Playing);
        assert_eq!(c.stats().last_stall_depth, Duration::ZERO);
    }

    #[test]
    fn a_jump_counts_when_the_track_stays_away_and_starts_with_that_end() {
        let mut c = BufferController::new(plain_config(), None).expect("config validates");
        c.register_track(1);
        for n in 0..4 {
            c.on_track_media(Instant::from_millis(40 * n), 0, ticks(1_080_000 * n));
        }
        c.on_track_media(Instant::from_millis(160), 0, ticks(270_000_000));
        assert_eq!(c.stats().discontinuities, 0);
        let stays = ticks(271_080_000);
        c.on_track_media(Instant::from_millis(200), 0, stays);
        assert_eq!(c.stats().discontinuities, 1);
        assert_eq!(c.queue_start, Some(stays));
        assert_eq!(c.tracks.end_of(0), Some(stays));
    }
}
