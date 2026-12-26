//! Buffer-event feeder: owns the buffering controller and feeding state.

use alloc::collections::{BTreeMap, BTreeSet};
use alloc::vec::Vec;
use core::time::Duration;

use broadcast_common::clock33::Clock27;
use broadcast_common::clock33::{PCR_TIMESCALE, pcr_signed_distance};
use broadcast_core::ids::TrackId;
use broadcast_core::stage::Instant;
use broadcast_core::timescale::{Rounding, Timescale, rescale};
use buffering_runtime::input_log::Input;
use buffering_runtime::{
    BufferController, ControllerConfig, Event as RtEvent, Hint, StallMemorySnapshot,
    duration_between, instant_micros, micros_as_duration,
};
use transmux::{JoinDecision, Sample, TrackSpec};

use crate::events::{BufferEvent, ErrorKind, Event, Status, StreamKind};
use crate::join::VideoJoin;

/// Divisor giving the half-slot tolerance a reordered picture may leave when
/// abutting the contiguous run.
const ABUT_TOLERANCE_DIVISOR: i64 = 2;

/// A raw 27 MHz tick count as a playback position, reduced onto the clock.
fn clock27(ticks: u64) -> Clock27 {
    Clock27::from_27mhz_wrapping(ticks)
}

/// The end of the contiguous decodable run of a video track, in presentation order. Samples arrive
/// in decode order, so the highest PTS seen can be a whole reorder depth ahead of the pictures
/// actually delivered. The end only advances over pictures that abut the run, or over a hole no
/// later sample can fill: every picture still to come has `pts >= dts` and a `dts` above the
/// highest one delivered.
struct ReorderEnd {
    end: i64,
    decoded: i64,
    ahead: BTreeMap<i64, i64>,
    max_ahead: usize,
}

impl ReorderEnd {
    fn new(pts: i64, dts: i64, dur: i64, max_ahead: usize) -> Self {
        Self {
            end: pts.saturating_add(dur),
            decoded: dts,
            ahead: BTreeMap::new(),
            max_ahead,
        }
    }

    fn push(&mut self, pts: i64, dts: i64, dur: i64) -> i64 {
        self.decoded = self.decoded.max(dts);
        if dur == 0 {
            self.end = self.end.max(pts);
            return self.end;
        }
        self.ahead.insert(pts, pts.saturating_add(dur));
        while let Some((&first, &first_end)) = self.ahead.first_key_value() {
            let slot = first_end - first;
            let abuts = first <= self.end.saturating_add(slot / ABUT_TOLERANCE_DIVISOR);
            let unfillable = first.saturating_sub(slot) <= self.decoded;
            if !abuts && !unfillable {
                break;
            }
            self.end = self.end.max(first_end);
            self.ahead.remove(&first);
        }
        while self.ahead.len() > self.max_ahead {
            let Some((_, oldest_end)) = self.ahead.pop_first() else {
                break;
            };
            self.end = self.end.max(oldest_end);
        }
        self.end
    }
}

/// The end of an audio track: the highest reported, but a rise over a hole is taken back when
/// the samples go on from before it (one PES with a corrupt PTS).
struct AudioEnd {
    end: i64,
    /// The end before the latest rise over a hole, and the end it rose to.
    rose: Option<(i64, i64)>,
}

impl AudioEnd {
    fn new(end: i64) -> Self {
        Self { end, rose: None }
    }

    fn push(&mut self, end: i64, jump: i64) -> i64 {
        if let Some((before, _)) = self
            .rose
            .filter(|(before, _)| end > *before && end <= before.saturating_add(jump))
        {
            self.end = before;
            self.rose = None;
        }
        if end > self.end.saturating_add(jump) {
            self.rose = Some((self.end, end));
        } else if self
            .rose
            .is_some_and(|(_, to)| end > to.saturating_add(jump))
        {
            self.rose = None;
        }
        self.end = self.end.max(end);
        self.end
    }
}

pub(crate) struct InputLog {
    enabled: bool,
    cap: usize,
    queue: Vec<Input>,
    dropped: u64,
    last_now_us: u64,
}

impl InputLog {
    fn new() -> Self {
        Self {
            enabled: false,
            cap: 0,
            queue: Vec::new(),
            dropped: 0,
            last_now_us: 0,
        }
    }

    pub(crate) fn now(&mut self, now_us: u64) -> u64 {
        self.last_now_us = self.last_now_us.max(now_us);
        self.last_now_us
    }

    /// The last recorded instant as the controller's clock.
    pub(crate) fn last_now(&self) -> Duration {
        micros_as_duration(self.last_now_us)
    }

    pub(crate) fn record(&mut self, input: Input) -> bool {
        if !self.enabled {
            return false;
        }
        if self.queue.len() >= self.cap {
            self.dropped = self.dropped.saturating_add(1);
            return self.dropped == 1;
        }
        self.queue.push(input);
        false
    }

    #[cfg(feature = "test-seams")]
    pub(crate) fn peek(&self) -> &[Input] {
        &self.queue
    }

    pub(crate) fn drain(&mut self) -> alloc::vec::Drain<'_, Input> {
        self.queue.drain(..)
    }

    pub(crate) fn dropped(&self) -> u64 {
        self.dropped
    }
}

macro_rules! rec {
    ($s:expr, $e:expr) => {
        if $s.log.record($e) {
            $s.pending_events.push(Event::Error {
                kind: ErrorKind::BufferInputsDropped,
                fatal: false,
            });
        }
    };
}

/// Controller key of the placeholder for a declared stream that has not resolved yet; a real
/// `TrackId` never takes it.
const PENDING_TRACK_KEY: u32 = u32::MAX;

pub(crate) fn raw_27mhz(pts: i64, timescale: Timescale) -> i128 {
    rescale(
        i128::from(pts),
        timescale,
        PCR_TIMESCALE,
        Rounding::TowardZero,
    )
}

pub(crate) fn negative_origin(raw: i128) -> i128 {
    raw.min(0)
}

pub(crate) fn pts_to_27mhz_from(pts: i64, timescale: Timescale, origin: i128) -> u64 {
    let v = raw_27mhz(pts, timescale).saturating_sub(origin);
    u64::try_from(v).unwrap_or(if v < 0 { 0 } else { u64::MAX })
}

#[cfg(test)]
pub(crate) fn pts_to_27mhz(pts: i64, timescale: Timescale) -> u64 {
    pts_to_27mhz_from(pts, timescale, 0)
}

pub(crate) fn lowest_id_per_kind(
    tracks: impl IntoIterator<Item = (TrackId, bool, bool)>,
) -> (Option<TrackId>, Option<TrackId>) {
    let mut video: Option<TrackId> = None;
    let mut audio: Option<TrackId> = None;
    for (id, is_video, is_audio) in tracks {
        let slot = if is_video {
            &mut video
        } else if is_audio {
            &mut audio
        } else {
            continue;
        };
        if slot.is_none_or(|cur| id < cur) {
            *slot = Some(id);
        }
    }
    (video, audio)
}

pub(crate) fn effective_controller_config(
    mut cfg: ControllerConfig,
    start_pending_track_wait: Duration,
    start_pending_track_hard_cap: Duration,
    silence_margin: Duration,
) -> ControllerConfig {
    let floor = start_pending_track_wait
        .max(start_pending_track_hard_cap)
        .checked_add(silence_margin)
        .unwrap_or(Duration::MAX);
    cfg.track_silence_timeout = cfg.track_silence_timeout.max(floor);
    cfg
}

pub(crate) struct Feeder {
    silence_margin: Duration,
    config: ControllerConfig,
    replay_seed_value: Option<StallMemorySnapshot>,
    seed: Option<StallMemorySnapshot>,
    seed_at_us: Option<u64>,
    controller: Option<BufferController>,
    finite: bool,
    rendered: BTreeSet<TrackId>,
    rendered_explicit: bool,
    held: BTreeMap<TrackId, u64>,
    live_joins: BTreeMap<TrackId, VideoJoin>,
    track_specs: BTreeMap<TrackId, TrackSpec>,
    pending_ends: BTreeMap<TrackId, u64>,
    pending_zero: BTreeMap<TrackId, (i64, Timescale)>,
    video_joined: BTreeSet<TrackId>,
    video_join_at: BTreeMap<TrackId, (i64, Timescale)>,
    video_reorder: BTreeMap<TrackId, ReorderEnd>,
    video_end: BTreeMap<TrackId, i64>,
    audio_end: BTreeMap<TrackId, AudioEnd>,
    audio_max_end: BTreeMap<TrackId, i64>,
    first_seen: BTreeMap<TrackId, i64>,
    video_join_pts_27: Option<u64>,
    origin: Option<i128>,
    last_chunk_us: Option<u64>,
    expecting: bool,
    pending_registered: bool,
    started: bool,
    first_media_us: Option<u64>,
    start_pending_track_wait: Duration,
    start_pending_track_hard_cap: Duration,
    max_reorder_ahead: usize,
    pending_events: Vec<Event>,
    cap_notice_emitted: bool,
    holding: bool,
    audio_pending: bool,
    pub(crate) log: InputLog,
}

impl Feeder {
    pub(crate) fn new(
        config: ControllerConfig,
        seed: Option<StallMemorySnapshot>,
        start_pending_track_wait: Duration,
        start_pending_track_hard_cap: Duration,
        max_reorder_ahead: usize,
        silence_margin: Duration,
    ) -> Self {
        Self {
            silence_margin,
            config,
            replay_seed_value: seed,
            seed,
            seed_at_us: None,
            controller: None,
            finite: false,
            rendered: BTreeSet::new(),
            rendered_explicit: false,
            held: BTreeMap::new(),
            live_joins: BTreeMap::new(),
            track_specs: BTreeMap::new(),
            pending_ends: BTreeMap::new(),
            pending_zero: BTreeMap::new(),
            video_joined: BTreeSet::new(),
            video_join_at: BTreeMap::new(),
            video_reorder: BTreeMap::new(),
            video_end: BTreeMap::new(),
            audio_end: BTreeMap::new(),
            audio_max_end: BTreeMap::new(),
            first_seen: BTreeMap::new(),
            video_join_pts_27: None,
            origin: None,
            last_chunk_us: None,
            expecting: false,
            pending_registered: false,
            started: false,
            first_media_us: None,
            start_pending_track_wait,
            start_pending_track_hard_cap,
            max_reorder_ahead,
            pending_events: Vec::new(),
            cap_notice_emitted: false,
            holding: false,
            audio_pending: false,
            log: InputLog::new(),
        }
    }

    pub(crate) fn set_recording(&mut self, enabled: bool, cap: usize) {
        self.log.enabled = enabled;
        self.log.cap = cap;
    }

    pub(crate) fn replay_config(&self) -> ControllerConfig {
        self.controller_config()
    }

    pub(crate) fn replay_seed(&self) -> Option<StallMemorySnapshot> {
        self.replay_seed_value
    }

    /// A finite connection drops the controller; a later live connection builds a new one that
    /// starts from this one's stall memory and under the same first-start rules.
    pub(crate) fn set_finite(&mut self) {
        self.finite = true;
        if let Some(c) = self.controller.take() {
            self.seed = Some(c.snapshot_memory());
            self.seed_at_us = Some(instant_micros(self.log.last_now()));
        }
        self.pending_registered = false;
        self.started = false;
        self.first_media_us = None;
        self.holding = false;
        self.cap_notice_emitted = false;
    }

    pub(crate) fn has_audio(&self) -> bool {
        self.track_specs
            .values()
            .any(|s| s.config.audio_sample_rate().is_some())
    }

    pub(crate) fn has_video(&self) -> bool {
        self.track_specs
            .keys()
            .any(|t| self.live_joins.contains_key(t))
    }

    pub(crate) fn rendered_explicit(&self) -> bool {
        self.rendered_explicit
    }

    #[cfg(test)]
    pub(crate) fn is_expecting(&self) -> bool {
        self.expecting
    }

    #[cfg(test)]
    pub(crate) fn is_audio_pending(&self) -> bool {
        self.audio_pending
    }

    /// A stream the source knows exists (PMT-declared) has no track yet: until one appears, or
    /// [`Config::start_pending_track_wait`] after the first media, or the first `Start`, the
    /// controller waits for it like for any registered track that has not delivered. The
    /// placeholder is registered with the first media report, so a stream whose tracks all resolve
    /// before any media never shows it to the controller.
    pub(crate) fn set_expecting(&mut self, now_us: u64, expecting: bool, audio_pending: bool) {
        self.expecting = expecting;
        self.audio_pending = audio_pending;
        self.sync_pending(now_us);
    }

    fn effective_wait(&self) -> Duration {
        if self.audio_pending {
            self.start_pending_track_wait
                .max(self.start_pending_track_hard_cap)
        } else {
            self.start_pending_track_wait
        }
    }

    fn sync_pending(&mut self, now_us: u64) {
        self.log.now(now_us);
        let effective = self.effective_wait();
        let now = Instant::from_micros(now_us);
        let waited = self
            .first_media_us
            .map(|f| now.saturating_duration_since(Instant::from_micros(f)));
        let want = self.expecting && !self.started && waited.is_some_and(|w| w < effective);
        if want && !self.holding {
            self.pending_events
                .push(Event::Status(Status::AwaitingTracks));
        }
        if !want
            && self.holding
            && self.expecting
            && self.audio_pending
            && !self.started
            && !self.cap_notice_emitted
        {
            self.cap_notice_emitted = true;
            self.pending_events.push(Event::Error {
                kind: ErrorKind::PendingTrackUnresolved {
                    kind: StreamKind::Audio,
                },
                fatal: false,
            });
        }
        self.holding = want;
        let Some(c) = &mut self.controller else {
            return;
        };
        if want && !self.pending_registered {
            c.register_track(PENDING_TRACK_KEY);
            rec!(
                self,
                Input::Register {
                    now: broadcast_core::stage::Instant::after_epoch(self.log.last_now()),
                    track: PENDING_TRACK_KEY
                }
            );
        } else if !want && self.pending_registered {
            c.unregister_track(PENDING_TRACK_KEY);
            rec!(
                self,
                Input::Unregister {
                    now: broadcast_core::stage::Instant::after_epoch(self.log.last_now()),
                    track: PENDING_TRACK_KEY
                }
            );
        }
        self.pending_registered = want;
    }

    #[cfg(test)]
    pub(crate) fn has_track(&self, t: TrackId) -> bool {
        self.track_specs.contains_key(&t)
    }

    pub(crate) fn default_rendered(&self) -> (Option<TrackId>, Option<TrackId>) {
        lowest_id_per_kind(self.track_specs.iter().map(|(id, spec)| {
            (
                *id,
                self.live_joins.contains_key(id),
                spec.config.audio_sample_rate().is_some(),
            )
        }))
    }

    pub(crate) fn new_connection(&mut self) {
        self.finite = false;
    }

    pub(crate) fn retain_tracks(&mut self, now_us: u64, specs: &[TrackSpec]) {
        self.log.now(now_us);
        let present: BTreeSet<TrackId> = specs.iter().map(|s| s.track_id).collect();
        let gone: Vec<TrackId> = self
            .track_specs
            .keys()
            .filter(|t| !present.contains(t))
            .copied()
            .collect();
        for t in gone {
            self.remove_track(t);
        }
    }

    fn remove_track(&mut self, t: TrackId) {
        self.track_specs.remove(&t);
        self.live_joins.remove(&t);
        self.forget_progress(t);
        self.held.remove(&t);
        if self.rendered.remove(&t)
            && let Some(c) = &mut self.controller
        {
            c.unregister_track(t.value());
            rec!(
                self,
                Input::Unregister {
                    now: broadcast_core::stage::Instant::after_epoch(self.log.last_now()),
                    track: t.value()
                }
            );
        }
    }

    fn forget_progress(&mut self, t: TrackId) {
        self.pending_ends.remove(&t);
        self.pending_zero.remove(&t);
        self.video_joined.remove(&t);
        self.video_join_at.remove(&t);
        self.video_reorder.remove(&t);
        self.video_end.remove(&t);
        self.audio_end.remove(&t);
        self.audio_max_end.remove(&t);
        self.first_seen.remove(&t);
    }

    pub(crate) fn on_track_added(&mut self, now_us: u64, spec: &TrackSpec) {
        self.log.now(now_us);
        self.track_specs.insert(spec.track_id, spec.clone());
        if let Some(join) = VideoJoin::for_config(&spec.config) {
            self.live_joins.entry(spec.track_id).or_insert(join);
        }
        self.retarget_default();
    }

    fn retarget_default(&mut self) {
        if self.rendered_explicit {
            return;
        }
        let (video, audio) = self.default_rendered();
        let wanted: BTreeSet<TrackId> = video.into_iter().chain(audio).collect();
        self.apply_rendered(wanted);
    }

    pub(crate) fn set_rendered(&mut self, now_us: u64, tracks: Option<&[TrackId]>) {
        self.log.now(now_us);
        self.rendered_explicit = tracks.is_some();
        match tracks {
            Some(t) => self.apply_rendered(t.iter().copied().collect()),
            None => self.retarget_default(),
        }
    }

    /// A track the host drops from an explicit rendered set before the first `Start` keeps
    /// holding the start (it stays registered and its ends are still reported) until that `Start`
    /// or until [`Config::start_pending_track_wait`](crate::Config::start_pending_track_wait)
    /// after the drop, whichever comes first: a host that declares `[video]` and then
    /// `[video, audio]` a few ms later must not get a `Start` judged on video alone in between,
    /// and a host that really renders video only waits at most that long.
    fn holds_start(&self) -> bool {
        self.rendered_explicit && !self.started && !self.finite
    }

    fn apply_rendered(&mut self, wanted: BTreeSet<TrackId>) {
        let removed: Vec<TrackId> = self.rendered.difference(&wanted).copied().collect();
        self.held.retain(|t, _| !wanted.contains(t));
        if self.holds_start() {
            let at = self.log.last_now();
            for t in removed {
                self.held.entry(t).or_insert(instant_micros(at));
            }
        } else {
            for t in removed {
                self.unrender(t);
            }
        }
        self.forget_join_without_video();
        let added: Vec<TrackId> = wanted.difference(&self.rendered).copied().collect();
        for t in &added {
            self.rendered.insert(*t);
            if let Some(c) = &mut self.controller {
                c.register_track(t.value());
                rec!(
                    self,
                    Input::Register {
                        now: broadcast_core::stage::Instant::after_epoch(self.log.last_now()),
                        track: t.value()
                    }
                );
            }
            self.seed_from_history(*t);
        }
        if !added.is_empty()
            && let Some(now_us) = self.last_chunk_us
        {
            self.flush_pending(now_us);
        }
    }

    fn unrender(&mut self, t: TrackId) {
        self.held.remove(&t);
        self.rendered.remove(&t);
        self.pending_ends.remove(&t);
        self.pending_zero.remove(&t);
        if let Some(c) = &mut self.controller {
            c.unregister_track(t.value());
            rec!(
                self,
                Input::Unregister {
                    now: broadcast_core::stage::Instant::after_epoch(self.log.last_now()),
                    track: t.value()
                }
            );
        }
        self.forget_join_without_video();
    }

    fn forget_join_without_video(&mut self) {
        if !self.renders_video() {
            self.video_join_pts_27 = None;
        }
    }

    fn release_held(&mut self) {
        let held: Vec<TrackId> = core::mem::take(&mut self.held).into_keys().collect();
        for t in held {
            self.unrender(t);
        }
    }

    fn expire_held(&mut self, now_us: u64) {
        let wait = self.start_pending_track_wait;
        let now = Instant::from_micros(now_us);
        let expired: Vec<TrackId> = self
            .held
            .iter()
            .filter(|(_, at)| now.saturating_duration_since(Instant::from_micros(**at)) >= wait)
            .map(|(t, _)| *t)
            .collect();
        for t in expired {
            self.unrender(t);
        }
    }

    fn seed_from_history(&mut self, t: TrackId) {
        if self.live_joins.contains_key(&t) {
            if self.video_joined.contains(&t) {
                self.queue_video_join(t);
                self.queue_video_end(t);
            }
        } else if self.audio_max_end.contains_key(&t) {
            self.queue_audio_end(t);
        }
    }

    fn conv(&self, pts: i64, timescale: Timescale) -> u64 {
        pts_to_27mhz_from(pts, timescale, self.origin.unwrap_or(0))
    }

    fn arm_origin(&mut self, pts: i64, timescale: Timescale) {
        if self.origin.is_none() {
            self.origin = Some(negative_origin(raw_27mhz(pts, timescale)));
        }
    }

    fn timescale_of(&self, t: TrackId) -> Option<Timescale> {
        self.track_specs.get(&t).map(|s| s.timescale)
    }

    fn queue_video_join(&mut self, t: TrackId) {
        let Some(&(pts, timescale)) = self.video_join_at.get(&t) else {
            return;
        };
        self.arm_origin(pts, timescale);
        self.pending_zero.insert(t, (pts, timescale));
        if self.video_join_pts_27.is_none() {
            self.video_join_pts_27 = Some(self.conv(pts, timescale));
        }
    }

    fn queue_video_end(&mut self, t: TrackId) {
        let (Some(&end), Some(timescale)) = (self.video_end.get(&t), self.timescale_of(t)) else {
            return;
        };
        self.pending_ends.insert(t, self.conv(end, timescale));
    }

    fn renders_video(&self) -> bool {
        self.rendered
            .iter()
            .any(|t| self.live_joins.contains_key(t))
    }

    fn queue_audio_end(&mut self, t: TrackId) {
        let (Some(&end), Some(timescale)) = (self.audio_max_end.get(&t), self.timescale_of(t))
        else {
            return;
        };
        let join_pts = match (self.renders_video(), self.video_join_pts_27) {
            (false, _) => None,
            (true, None) => return,
            (true, Some(j)) => Some(j),
        };
        let first = self.first_seen.get(&t).copied().unwrap_or(end);
        self.arm_origin(first, timescale);
        let end_27 = self.conv(end, timescale);
        if join_pts.is_none_or(|j| pcr_signed_distance(j, end_27) > 0) {
            self.pending_ends.insert(t, end_27);
        }
    }

    pub(crate) fn join_sample(&mut self, track: TrackId, sample: &Sample) -> Option<JoinDecision> {
        self.live_joins.get_mut(&track).map(|j| j.push(sample))
    }

    pub(crate) fn on_sample(
        &mut self,
        track: TrackId,
        sample: &Sample,
        join: Option<JoinDecision>,
    ) {
        let Some(timescale) = self.timescale_of(track) else {
            return;
        };
        let Some(pts) = sample.timing.and_then(|t| t.pts()) else {
            return;
        };
        let dur = i64::from(sample.timing.and_then(|t| t.duration()).unwrap_or(0));
        let rendered = self.rendered.contains(&track);
        let first = !self.first_seen.contains_key(&track);
        self.first_seen.entry(track).or_insert(pts);

        if self.live_joins.contains_key(&track) {
            match join {
                Some(JoinDecision::JoinPoint(_)) if !self.video_joined.contains(&track) => {
                    self.video_joined.insert(track);
                    self.video_join_at.insert(track, (pts, timescale));
                    let run = ReorderEnd::new(
                        pts,
                        sample.timing.and_then(|t| t.dts()).unwrap_or(pts),
                        dur,
                        self.max_reorder_ahead,
                    );
                    self.video_end.insert(track, run.end);
                    self.video_reorder.insert(track, run);
                    if rendered {
                        self.queue_video_join(track);
                        self.queue_video_end(track);
                    }
                }
                Some(JoinDecision::Keep) if self.video_joined.contains(&track) => {
                    let run = self
                        .video_reorder
                        .entry(track)
                        .or_insert_with(|| ReorderEnd::new(pts, pts, 0, self.max_reorder_ahead));
                    let end =
                        run.push(pts, sample.timing.and_then(|t| t.dts()).unwrap_or(pts), dur);
                    self.video_end.insert(track, end);
                    if rendered {
                        self.queue_video_end(track);
                    }
                }
                _ => {}
            }
            return;
        }

        let end = pts.saturating_add(dur);
        let jump = rescale(
            i128::from(instant_micros(self.config.jitter.discontinuity)),
            Timescale::MICROS,
            timescale,
            Rounding::TowardZero,
        );
        let jump = i64::try_from(jump).unwrap_or(i64::MAX);
        let max_end = self
            .audio_end
            .entry(track)
            .or_insert_with(|| AudioEnd::new(end))
            .push(end, jump);
        self.audio_max_end.insert(track, max_end);
        if rendered && first && !self.renders_video() {
            self.arm_origin(pts, timescale);
            self.pending_zero.insert(track, (pts, timescale));
        }
        if rendered {
            self.queue_audio_end(track);
        }
    }

    pub(crate) fn rejoin(&mut self) {
        self.video_joined.clear();
        self.pending_ends.clear();
        self.pending_zero.clear();
        self.video_join_at.clear();
        self.video_reorder.clear();
        self.video_end.clear();
        self.audio_end.clear();
        self.audio_max_end.clear();
        self.first_seen.clear();
        self.video_join_pts_27 = None;
        self.origin = None;
        for j in self.live_joins.values_mut() {
            j.rejoin();
        }
    }

    fn controller_config(&self) -> ControllerConfig {
        effective_controller_config(
            self.config,
            self.start_pending_track_wait,
            self.start_pending_track_hard_cap,
            self.silence_margin,
        )
    }

    fn ensure_controller(&mut self) {
        if self.finite || self.controller.is_some() {
            return;
        }
        let now = self.log.last_now();
        let seed = self.seed.map(|s| {
            s.aged(micros_as_duration(self.seed_at_us.map_or(0, |at| {
                instant_micros(duration_between(micros_as_duration(at), now))
            })))
        });
        if let Ok(mut c) = BufferController::new(self.controller_config(), seed) {
            self.replay_seed_value = seed;
            self.seed = None;
            self.seed_at_us = None;
            for t in &self.rendered {
                c.register_track(t.value());
                rec!(
                    self,
                    Input::Register {
                        now: broadcast_core::stage::Instant::after_epoch(self.log.last_now()),
                        track: t.value()
                    }
                );
            }
            self.controller = Some(c);
            self.pending_registered = false;
        }
    }

    pub(crate) fn flush_pending(&mut self, now_us: u64) {
        if self.finite || self.controller.is_none() {
            return;
        }
        let zeros = core::mem::take(&mut self.pending_zero);
        for (t, (pts, ts)) in zeros {
            let end = self.conv(pts, ts);
            self.report_media(now_us, t, end);
        }
        let ends = core::mem::take(&mut self.pending_ends);
        for (t, end) in ends {
            self.report_media(now_us, t, end);
        }
    }

    fn report_media(&mut self, now_us: u64, t: TrackId, end: u64) {
        self.log.now(now_us);
        self.first_media_us.get_or_insert(now_us);
        self.sync_pending(now_us);
        if let Some(c) = &mut self.controller {
            c.on_track_media(
                broadcast_core::stage::Instant::from_micros(now_us),
                t.value(),
                clock27(end),
            );
            rec!(
                self,
                Input::TrackMedia {
                    now: broadcast_core::stage::Instant::from_micros(now_us),
                    track: t.value(),
                    end: clock27(end)
                }
            );
        }
    }

    /// One read arrived with these PCRs. The controller gets each of them: it takes two that are
    /// far apart in media and not in time for a jump.
    pub(crate) fn on_chunk(&mut self, now_us: u64, bytes: usize, pcrs: &[u64]) {
        if self.finite {
            self.pending_ends.clear();
            self.pending_zero.clear();
            return;
        }
        self.log.now(now_us);
        self.ensure_controller();
        self.last_chunk_us = Some(now_us);
        self.sync_pending(now_us);
        let (last, earlier) = match pcrs.split_last() {
            Some((last, earlier)) => (Some(*last), earlier),
            None => (None, pcrs),
        };
        for pcr in earlier {
            self.report_chunk(now_us, 0, Some(*pcr));
        }
        self.report_chunk(now_us, bytes, last);
        self.flush_pending(now_us);
    }

    fn report_chunk(&mut self, now_us: u64, bytes: usize, pcr: Option<u64>) {
        let Some(c) = &mut self.controller else {
            return;
        };
        let now = Instant::from_micros(now_us);
        let bytes = u32::try_from(bytes).unwrap_or(u32::MAX);
        let pcr = pcr.map(clock27);
        c.on_chunk(now, bytes, pcr);
        rec!(self, Input::Chunk { now, bytes, pcr });
    }

    pub(crate) fn on_demux_discontinuity(&mut self, now_us: u64) {
        self.rejoin();
        self.hint(now_us, Hint::PcrDiscontinuity);
    }

    pub(crate) fn hint(&mut self, now_us: u64, h: Hint) {
        if self.finite {
            return;
        }
        self.log.now(now_us);
        self.ensure_controller();
        if let Some(c) = &mut self.controller {
            c.on_hint(broadcast_core::stage::Instant::from_micros(now_us), h);
            rec!(
                self,
                Input::Hint {
                    now: broadcast_core::stage::Instant::from_micros(now_us),
                    hint: h
                }
            );
        }
    }

    pub(crate) fn on_playback_position(&mut self, now_us: u64, pts: Option<u64>) {
        if self.finite {
            return;
        }
        self.sync_pending(now_us);
        self.expire_held(now_us);
        if let Some(c) = &mut self.controller {
            c.on_tick(
                broadcast_core::stage::Instant::from_micros(now_us),
                pts.map(clock27),
            );
            rec!(
                self,
                Input::Tick {
                    now: broadcast_core::stage::Instant::from_micros(now_us),
                    pts: pts.map(clock27)
                }
            );
        }
    }

    pub(crate) fn drain(&mut self) -> Vec<Event> {
        let mut out = Vec::new();
        if let Some(c) = &mut self.controller {
            while let Some(ev) = c.poll_event() {
                match ev {
                    RtEvent::StartPlaying { media_27mhz, .. } => {
                        self.started = true;
                        out.push(Event::Buffer(BufferEvent::Start {
                            at_27mhz: media_27mhz.ticks(),
                        }));
                    }
                    RtEvent::Pause {
                        hold_at_27mhz,
                        reason: rt_reason,
                        track,
                        ..
                    } => {
                        out.push(Event::Buffer(BufferEvent::Pause {
                            hold_at_27mhz: hold_at_27mhz.ticks(),
                            reason: match rt_reason {
                                buffering_runtime::Reason::NoData => {
                                    crate::events::PauseReason::NoData
                                }
                                buffering_runtime::Reason::DataArriving => {
                                    crate::events::PauseReason::DataArriving
                                }
                                buffering_runtime::Reason::Discontinuity => {
                                    crate::events::PauseReason::Discontinuity
                                }
                                buffering_runtime::Reason::Reprime => {
                                    crate::events::PauseReason::Reprime
                                }
                                _ => crate::events::PauseReason::NoData,
                            },
                            starving_track: track,
                        }));
                    }
                    RtEvent::Resume { media_27mhz, .. } => {
                        out.push(Event::Buffer(BufferEvent::Resume {
                            at_27mhz: media_27mhz.ticks(),
                        }));
                    }
                    _ => {}
                }
            }
        }
        if self.started {
            self.release_held();
        }
        if !self.pending_events.is_empty() {
            out.append(&mut self.pending_events);
        }
        out
    }

    pub(crate) fn stall_memory(&self) -> StallMemorySnapshot {
        self.controller
            .as_ref()
            .map(|c| c.snapshot_memory())
            .unwrap_or_else(|| self.seed.unwrap_or_default())
    }

    pub(crate) fn buffer_stats(&self) -> crate::events::BufferStats {
        self.controller
            .as_ref()
            .map_or_else(crate::events::BufferStats::default, |c| {
                let s = c.stats();
                crate::events::BufferStats {
                    stalls: s.stalls,
                    reprimes: s.reprimes,
                    discontinuities: s.discontinuities,
                    longest_freeze: s.longest_freeze,
                }
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use broadcast_common::clock33::PCR_HZ;
    use transmux::LiveJoin;

    const FIXTURE: &str = "ts/h264-aac.ts";
    const FAR_PTS_DURATION: u32 = 3_000;

    struct Streams {
        video: (TrackSpec, Vec<Sample>),
        audio: (TrackSpec, Vec<Sample>),
    }

    fn streams() -> Streams {
        let data = test_fixtures::read(FIXTURE);
        let media = test_harness::collect::media_from_ts(&data[..]).unwrap();
        let mut video = None;
        let mut audio = None;
        for track in media.tracks {
            if LiveJoin::for_config(&track.spec.config).is_some() {
                video = Some((track.spec, track.samples));
            } else if track.spec.config.audio_sample_rate().is_some() {
                audio = Some((track.spec, track.samples));
            }
        }
        Streams {
            video: video.unwrap(),
            audio: audio.unwrap(),
        }
    }

    fn feeder() -> Feeder {
        Feeder::new(
            crate::test_support::controller_config(),
            None,
            crate::test_support::DEFAULT_START_PENDING_TRACK_WAIT,
            crate::test_support::DEFAULT_START_PENDING_TRACK_HARD_CAP,
            crate::test_support::DEFAULT_MAX_REORDER_AHEAD,
            crate::test_support::DEFAULT_TRACK_SILENCE_MARGIN,
        )
    }

    fn far(sample: &Sample) -> Sample {
        let mut s = sample.clone();
        if let Some(t) = s.timing.as_mut() {
            *t = t
                .with_composition(i64::MAX, i64::MAX)
                .with_duration(std::num::NonZeroU32::new(FAR_PTS_DURATION).expect("non-zero"))
        } else {
            s.timing = Some(transmux::ir::SampleTiming::timed_with_duration(
                i64::MAX,
                i64::MAX,
                FAR_PTS_DURATION,
            ));
        }
        s
    }

    #[test]
    fn the_27mhz_conversions_use_the_shared_pcr_clock() {
        assert_eq!(u64::from(PCR_TIMESCALE), PCR_HZ);
        assert_eq!(PCR_HZ, 27_000_000);
        assert_eq!(raw_27mhz(PCR_HZ as i64, PCR_TIMESCALE), i128::from(PCR_HZ));
        assert_eq!(
            pts_to_27mhz(90_000, broadcast_common::clock33::PTS_TIMESCALE),
            PCR_HZ
        );
    }

    #[test]
    fn pts_to_27mhz_clamps_instead_of_truncating() {
        assert_eq!(
            pts_to_27mhz(i64::MAX, Timescale::try_new(1).expect("non-zero timescale")),
            u64::MAX
        );
        assert_eq!(
            pts_to_27mhz(i64::MIN, Timescale::try_new(1).expect("non-zero timescale")),
            0
        );
        assert_eq!(
            pts_to_27mhz(
                90_000,
                Timescale::try_new(90_000).expect("non-zero timescale")
            ),
            27_000_000
        );
    }

    #[test]
    fn audio_sample_at_the_end_of_the_i64_range_does_not_overflow() {
        let st = streams();
        let mut f = feeder();
        f.on_track_added(0, &st.audio.0);
        let id = st.audio.0.track_id;
        f.on_sample(id, &far(&st.audio.1[0]), None);
        assert_eq!(f.pending_ends.get(&id), Some(&u64::MAX));
    }

    #[test]
    fn video_sample_at_the_end_of_the_i64_range_does_not_overflow() {
        let st = streams();
        let mut f = feeder();
        f.on_track_added(0, &st.video.0);
        let id = st.video.0.track_id;
        let mut joined = false;
        for s in &st.video.1 {
            let join = f.join_sample(id, s);
            f.on_sample(id, s, join);
            if matches!(join, Some(JoinDecision::JoinPoint(_))) {
                joined = true;
                break;
            }
        }
        assert!(joined, "fixture has no join point");
        let next = far(&st.video.1[st.video.1.len() - 1]);
        let join = f.join_sample(id, &next);
        assert_eq!(join, Some(JoinDecision::Keep));
        f.on_sample(id, &next, join);
        assert_eq!(f.pending_ends.get(&id), Some(&u64::MAX));
    }

    #[test]
    fn a_live_connection_after_a_finite_one_starts_under_the_first_start_rules() {
        const PEAK_US: u64 = 2_000_000;
        const CHUNK: usize = 1316;
        const LATER_US: u64 = 1_000_000;
        let st = streams();
        let mut f = Feeder::new(
            crate::test_support::controller_config(),
            Some(StallMemorySnapshot::new(
                micros_as_duration(PEAK_US),
                micros_as_duration(0),
            )),
            crate::test_support::DEFAULT_START_PENDING_TRACK_WAIT,
            crate::test_support::DEFAULT_START_PENDING_TRACK_HARD_CAP,
            crate::test_support::DEFAULT_MAX_REORDER_AHEAD,
            crate::test_support::DEFAULT_TRACK_SILENCE_MARGIN,
        );
        f.set_recording(true, usize::MAX);
        f.on_chunk(0, CHUNK, &[]);
        f.started = true;
        f.set_finite();
        f.new_connection();
        f.set_expecting(LATER_US, true, false);
        f.on_track_added(LATER_US, &st.audio.0);
        f.on_sample(st.audio.0.track_id, &st.audio.1[0], None);
        f.on_chunk(LATER_US, CHUNK, &[]);
        assert_eq!(
            f.stall_memory().peak,
            micros_as_duration(PEAK_US),
            "the live controller after a finite connection lost the stall memory"
        );
        let placeholder = f
            .log
            .drain()
            .any(|i| matches!(i, Input::Register { track, .. } if track == PENDING_TRACK_KEY));
        assert!(
            placeholder,
            "the live controller after a finite connection skipped the pending-track placeholder"
        );
    }

    #[test]
    fn replay_seed_is_the_one_the_current_controller_was_built_with() {
        const PEAK_US: u64 = 2_000_000;
        const CHUNK: usize = 1316;
        const LATER_US: u64 = 1_000_000;
        let st = streams();
        let first = StallMemorySnapshot::new(micros_as_duration(PEAK_US), micros_as_duration(0));
        let mut f = Feeder::new(
            crate::test_support::controller_config(),
            Some(first),
            crate::test_support::DEFAULT_START_PENDING_TRACK_WAIT,
            crate::test_support::DEFAULT_START_PENDING_TRACK_HARD_CAP,
            crate::test_support::DEFAULT_MAX_REORDER_AHEAD,
            crate::test_support::DEFAULT_TRACK_SILENCE_MARGIN,
        );
        f.set_recording(true, usize::MAX);
        f.on_chunk(0, CHUNK, &[]);
        assert_eq!(f.replay_seed(), Some(first));
        f.set_finite();
        f.new_connection();
        f.set_expecting(LATER_US, true, false);
        f.on_track_added(LATER_US, &st.audio.0);
        f.on_sample(st.audio.0.track_id, &st.audio.1[0], None);
        f.on_chunk(LATER_US, CHUNK, &[]);
        assert_ne!(
            f.replay_seed(),
            Some(first),
            "the log seed stayed the first controller's after a finite connection"
        );
        assert_eq!(
            f.replay_seed().map(|s| s.peak),
            Some(micros_as_duration(PEAK_US))
        );
    }

    #[test]
    fn video_end_does_not_run_ahead_of_reordered_pictures() {
        const FRAME: i64 = 3_000;
        const BASE: i64 = 1_000_000;
        let st = streams();
        let mut f = feeder();
        f.on_track_added(0, &st.video.0);
        let vid = st.video.0.track_id;
        let at = |f: &mut Feeder, pts_slot: i64, dts_slot: i64, join: JoinDecision| {
            let mut s = st.video.1[0].clone();
            let pts = BASE + pts_slot * FRAME;
            let dts = BASE + dts_slot * FRAME;
            let dur = std::num::NonZeroU32::new(u32::try_from(FRAME).unwrap())
                .expect("a non-zero frame span");
            if let Some(t) = s.timing.as_mut() {
                *t = t.with_composition(dts, pts).with_duration(dur)
            } else {
                s.timing = Some(transmux::ir::SampleTiming::timed_with_duration(
                    dts,
                    pts,
                    dur.get(),
                ));
            }
            f.on_sample(vid, &s, Some(join));
            f.video_end.get(&vid).copied().map(|e| (e - BASE) / FRAME)
        };
        let rap = st
            .video
            .1
            .iter()
            .find_map(|s| {
                f.join_sample(vid, s)
                    .filter(|d| matches!(d, JoinDecision::JoinPoint(_)))
            })
            .expect("fixture has a join point");
        let keep = JoinDecision::Keep;
        assert_eq!(at(&mut f, 0, -3, rap), Some(1));
        assert_eq!(
            at(&mut f, 3, -2, keep),
            Some(1),
            "an I P B B end counted the P before its B pictures arrived"
        );
        assert_eq!(at(&mut f, 1, -1, keep), Some(2));
        assert_eq!(at(&mut f, 6, 0, keep), Some(2), "slot 2 may still arrive");
        assert_eq!(at(&mut f, 4, 1, keep), Some(2));
        assert_eq!(
            at(&mut f, 5, 2, keep),
            Some(7),
            "slot 2 can no longer arrive (every later picture has pts >= dts > 2), so the run goes on"
        );
    }

    #[test]
    fn retain_tracks_forgets_removed_tracks() {
        let st = streams();
        let mut f = feeder();
        f.on_track_added(0, &st.video.0);
        f.on_track_added(0, &st.audio.0);
        let (vid, aid) = (st.video.0.track_id, st.audio.0.track_id);
        for s in &st.video.1 {
            let join = f.join_sample(vid, s);
            f.on_sample(vid, s, join);
            if matches!(join, Some(JoinDecision::JoinPoint(_))) {
                break;
            }
        }
        let mut late_audio = st.audio.1[0].clone();
        if let Some(t) = late_audio.timing.as_mut() {
            t.shift((1 << 40) - t.dts().unwrap_or(1 << 40));
        } else {
            late_audio.timing = Some(transmux::ir::SampleTiming::timed(1 << 40, 1 << 40));
        }
        f.on_sample(aid, &late_audio, None);
        assert!(f.rendered.contains(&vid) && f.video_joined.contains(&vid));
        assert!(f.pending_zero.contains_key(&vid) && f.pending_ends.contains_key(&aid));

        f.retain_tracks(0, std::slice::from_ref(&st.audio.0));
        assert!(!f.track_specs.contains_key(&vid));
        assert!(!f.live_joins.contains_key(&vid));
        assert!(!f.rendered.contains(&vid));
        assert!(!f.video_joined.contains(&vid));
        assert!(!f.pending_zero.contains_key(&vid));
        assert!(!f.pending_ends.contains_key(&vid));
        assert!(!f.video_reorder.contains_key(&vid));
        assert!(f.track_specs.contains_key(&aid));
        assert!(f.rendered.contains(&aid));
        assert!(f.pending_ends.contains_key(&aid));
    }

    const SLICE_US: u64 = 100_000;
    const SLICE_CHUNK_BYTES: usize = 1316;
    const PREFILL_SLICES: u64 = 50;
    const PREFILL_STEP_US: u64 = 20_000;
    const VIDEO_ID: u32 = 1;
    const AUDIO_A_ID: u32 = 2;
    const AUDIO_B_ID: u32 = 3;
    const SLICES_PER_SEC: i64 = 10;
    const TICK_STEP_US: u64 = 50_000;
    const STARVE_MARGIN_27MHZ: u64 = PCR_HZ;

    struct Rig {
        f: Feeder,
        key: Sample,
        plain: Sample,
        audio: Sample,
        stray_audio: Option<(core::ops::Range<i64>, i64)>,
        specs: BTreeMap<u32, TrackSpec>,
        emitting: Vec<u32>,
        now: u64,
        next_slice: i64,
        playing: Option<(u64, u64)>,
        held: Option<u64>,
        events: Vec<(u64, BufferEvent)>,
    }

    fn respec(spec: &TrackSpec, id: u32) -> TrackSpec {
        let mut s = spec.clone();
        s.track_id = TrackId::new(id);
        s
    }

    impl Rig {
        fn new() -> Self {
            let st = streams();
            let mut key = None;
            let mut plain = None;
            let mut probe = LiveJoin::for_config(&st.video.0.config).unwrap();
            for s in &st.video.1 {
                match probe.push(s) {
                    JoinDecision::JoinPoint(_) if key.is_none() => key = Some(s.clone()),
                    JoinDecision::Keep if plain.is_none() => plain = Some(s.clone()),
                    _ => {}
                }
            }
            let specs = BTreeMap::from([
                (VIDEO_ID, respec(&st.video.0, VIDEO_ID)),
                (AUDIO_A_ID, respec(&st.audio.0, AUDIO_A_ID)),
                (AUDIO_B_ID, respec(&st.audio.0, AUDIO_B_ID)),
            ]);
            Self {
                f: feeder(),
                key: key.unwrap(),
                plain: plain.unwrap(),
                audio: st.audio.1[0].clone(),
                stray_audio: None,
                specs,
                emitting: Vec::new(),
                now: 0,
                next_slice: 0,
                playing: None,
                held: None,
                events: Vec::new(),
            }
        }

        fn announce(&mut self, ids: &[u32]) {
            for id in ids {
                self.f.on_track_added(0, &self.specs[id]);
                self.emitting.push(*id);
            }
        }

        fn collect(&mut self) {
            for e in self.f.drain() {
                let Event::Buffer(b) = e else { continue };
                match &b {
                    BufferEvent::Start { at_27mhz } | BufferEvent::Resume { at_27mhz } => {
                        self.playing = Some((*at_27mhz, self.now));
                        self.held = None;
                    }
                    BufferEvent::Pause { hold_at_27mhz, .. } => {
                        self.playing = None;
                        self.held = Some(*hold_at_27mhz);
                    }
                }
                self.events.push((self.now, b));
            }
        }

        fn position(&self) -> Option<u64> {
            match (self.playing, self.held) {
                (Some((base, since)), _) => Some(base + (self.now - since) * PCR_HZ / 1_000_000),
                (None, held) => held,
            }
        }

        fn tick(&mut self) {
            let pos = self.position();
            self.f.on_playback_position(self.now, pos);
            self.collect();
        }

        fn slice(&mut self) {
            let k = self.next_slice;
            self.next_slice += 1;
            for id in self.emitting.clone() {
                let spec = &self.specs[&id];
                let ts = i64::from(spec.timescale.get());
                let slice = u32::try_from(ts / SLICES_PER_SEC).unwrap();
                let dur = std::num::NonZeroU32::new(slice).expect("a non-zero slice span");
                let stray = match &self.stray_audio {
                    Some((at, secs)) if at.contains(&k) && id != VIDEO_ID => secs * ts,
                    _ => 0,
                };
                let pts = 100 * ts + k * i64::from(slice) + stray;
                let track = TrackId::new(id);
                let mut s = if id == VIDEO_ID {
                    if k == 0 {
                        self.key.clone()
                    } else {
                        self.plain.clone()
                    }
                } else {
                    self.audio.clone()
                };
                if let Some(t) = s.timing.as_mut() {
                    *t = t.with_composition(pts, pts).with_duration(dur)
                } else {
                    s.timing = Some(transmux::ir::SampleTiming::timed_with_duration(
                        pts,
                        pts,
                        dur.get(),
                    ));
                }
                let join = if id == VIDEO_ID && k == 0 {
                    self.f.join_sample(track, &s)
                } else if id == VIDEO_ID {
                    Some(JoinDecision::Keep)
                } else {
                    None
                };
                self.f.on_sample(track, &s, join);
            }
            self.f.on_chunk(self.now, SLICE_CHUNK_BYTES, &[]);
            self.collect();
        }

        fn prefill(&mut self) {
            for _ in 0..PREFILL_SLICES {
                self.now += PREFILL_STEP_US;
                self.slice();
                self.tick();
            }
        }

        fn run_for(&mut self, us: u64) {
            let end = self.now + us;
            while self.now < end {
                self.now += SLICE_US;
                self.slice();
                self.tick();
            }
        }

        fn tick_for(&mut self, us: u64) {
            let end = self.now + us;
            while self.now < end {
                self.now += TICK_STEP_US;
                self.tick();
            }
        }

        fn emitted_end_27mhz(&self) -> u64 {
            let secs = 100 + self.next_slice / SLICES_PER_SEC;
            u64::try_from(secs).unwrap() * PCR_HZ
        }

        fn pauses_after(&self, t: u64) -> Vec<(u64, BufferEvent)> {
            self.events
                .iter()
                .filter(|(at, e)| *at > t && matches!(e, BufferEvent::Pause { .. }))
                .cloned()
                .collect()
        }
    }

    #[test]
    fn declaring_an_already_emitting_audio_track_late_is_transparent() {
        let mut r = Rig::new();
        r.announce(&[VIDEO_ID, AUDIO_A_ID, AUDIO_B_ID]);
        r.prefill();
        r.tick_for(2_000_000);
        assert!(
            r.events
                .iter()
                .any(|(_, e)| matches!(e, BufferEvent::Start { .. })),
            "{:?}",
            r.events
        );
        let declared_at = r.now;
        r.f.set_rendered(0, Some(&[TrackId::new(VIDEO_ID), TrackId::new(AUDIO_B_ID)]));
        r.tick();
        let emitted_end = r.emitted_end_27mhz();
        r.tick_for(8_000_000);
        let pauses = r.pauses_after(declared_at);
        let [(_, BufferEvent::Pause { hold_at_27mhz, .. })] = pauses.as_slice() else {
            panic!("the controller must see the declared track run dry: {pauses:?}");
        };
        assert!(
            *hold_at_27mhz + STARVE_MARGIN_27MHZ >= emitted_end,
            "{hold_at_27mhz} {emitted_end}"
        );
    }

    /// Playing for 4 s with `count` audio samples `stray_secs` off, then no more audio.
    fn audio_stops_after_stray_ends(stray_secs: i64, count: i64) -> Vec<(u64, BufferEvent)> {
        const BEFORE_STRAY: i64 = 20;
        let mut r = Rig::new();
        r.announce(&[VIDEO_ID, AUDIO_A_ID]);
        r.prefill();
        let from = r.next_slice + BEFORE_STRAY;
        r.stray_audio = Some((from..from + count, stray_secs));
        r.run_for(4_000_000);
        r.emitting = vec![VIDEO_ID];
        r.run_for(8_000_000);
        r.events
    }

    #[test]
    fn stray_audio_ends_do_not_hide_a_later_audio_starvation() {
        const AUDIO_STOPS_US: u64 = 5_000_000;
        for stray in [0, 4, 20, 100, 3_600] {
            for count in [1, 3, 7] {
                let events = audio_stops_after_stray_ends(stray, count);
                let starved = events.iter().any(|(at, e)| {
                    *at >= AUDIO_STOPS_US
                        && matches!(
                            e,
                            BufferEvent::Pause {
                                starving_track: Some(AUDIO_A_ID),
                                ..
                            }
                        )
                });
                assert!(starved, "{count} samples {stray} s ahead: {events:?}");
            }
        }
    }

    #[test]
    fn stale_audio_samples_never_lower_the_end() {
        let clean = audio_stops_after_stray_ends(0, 0);
        for stray in [-2, -3, -4, -20, -50] {
            for count in [1, 2, 3, 10] {
                let got = audio_stops_after_stray_ends(stray, count);
                assert_eq!(got, clean, "{count} samples {stray} s behind");
            }
        }
    }

    #[test]
    fn an_audio_end_keeps_a_lasting_rise() {
        let mut e = AudioEnd::new(100);
        assert_eq!(e.push(500, 10), 500);
        assert_eq!(e.push(505, 10), 505);
        assert_eq!(e.push(511, 10), 511);
        assert_eq!(e.push(105, 10), 511, "the rise lasted");
        let mut e = AudioEnd::new(100);
        assert_eq!(e.push(500, 10), 500);
        assert_eq!(e.push(100, 10), 500, "a repeat does not go on from it");
        assert_eq!(e.push(110, 10), 110);
        assert_eq!(e.push(50, 10), 110);
    }

    #[test]
    fn default_rendered_is_the_lowest_id_of_each_kind_whatever_the_announce_order() {
        let mut r = Rig::new();
        r.announce(&[AUDIO_B_ID, VIDEO_ID, AUDIO_A_ID]);
        let want = (Some(TrackId::new(VIDEO_ID)), Some(TrackId::new(AUDIO_A_ID)));
        assert_eq!(r.f.default_rendered(), want);
        assert_eq!(
            r.f.rendered,
            BTreeSet::from([TrackId::new(VIDEO_ID), TrackId::new(AUDIO_A_ID)])
        );
    }

    #[test]
    fn a_lower_id_track_announced_later_takes_over_the_default_without_pausing() {
        let mut r = Rig::new();
        r.announce(&[VIDEO_ID, AUDIO_B_ID]);
        r.prefill();
        r.run_for(2_000_000);
        assert!(
            r.events
                .iter()
                .any(|(_, e)| matches!(e, BufferEvent::Start { .. }))
        );
        let at = r.now;
        r.announce(&[AUDIO_A_ID]);
        r.tick();
        assert_eq!(r.f.default_rendered().1, Some(TrackId::new(AUDIO_A_ID)));
        assert!(r.f.rendered.contains(&TrackId::new(AUDIO_A_ID)));
        assert!(!r.f.rendered.contains(&TrackId::new(AUDIO_B_ID)));
        r.run_for(3_000_000);
        let pauses = r.pauses_after(at);
        assert!(pauses.is_empty(), "{pauses:?}");
    }

    #[test]
    fn declaring_a_track_that_never_emitted_leaves_it_without_an_end() {
        let mut r = Rig::new();
        r.f.on_track_added(0, &r.specs[&VIDEO_ID]);
        r.f.on_track_added(0, &r.specs[&AUDIO_A_ID]);
        r.f.on_track_added(0, &r.specs[&AUDIO_B_ID]);
        r.emitting = vec![VIDEO_ID, AUDIO_A_ID];
        r.prefill();
        let b = TrackId::new(AUDIO_B_ID);
        r.f.set_rendered(0, Some(&[TrackId::new(VIDEO_ID), b]));
        assert!(r.f.rendered.contains(&b));
        assert!(!r.f.pending_ends.contains_key(&b));
        assert!(!r.f.audio_max_end.contains_key(&b));
    }

    #[test]
    fn av1_and_vp9_tracks_are_default_rendered_video() {
        for fixture in ["mp4/frag/av1.frag.mp4", "mp4/frag/vp9.frag.mp4"] {
            let data = test_fixtures::read(fixture);
            let media = test_harness::collect::media_from_mp4(
                &data[..],
                test_harness::collect::CollectMode::Seekable,
            )
            .unwrap();
            let video = media
                .tracks
                .iter()
                .find(|t| t.spec.config.is_video())
                .unwrap();
            let mut f = feeder();
            f.on_track_added(0, &video.spec);
            assert_eq!(
                f.default_rendered(),
                (Some(video.spec.track_id), None),
                "{fixture}"
            );
            assert!(f.rendered.contains(&video.spec.track_id));
        }
    }

    #[test]
    fn a_pcr_discontinuity_while_playing_reports_discontinuity_reason() {
        let mut r = Rig::new();
        r.announce(&[VIDEO_ID, AUDIO_A_ID, AUDIO_B_ID]);
        r.prefill();
        assert!(r.playing.is_some(), "must be playing before the hint");
        r.f.hint(r.now, Hint::PcrDiscontinuity);
        r.collect();
        assert!(
            r.events.iter().any(|(_, e)| {
                matches!(e, BufferEvent::Pause { reason, .. } if *reason == crate::events::PauseReason::Discontinuity)
            }),
            "{:?}",
            r.events
        );
        assert_eq!(r.f.buffer_stats().discontinuities, 1);
    }

    #[test]
    fn a_new_connection_clears_the_finite_flag() {
        let mut f = feeder();
        f.set_finite();
        assert!(f.finite);
        f.new_connection();
        assert!(!f.finite);
        f.on_chunk(0, 1316, &[]);
        assert!(f.controller.is_some());
    }

    fn set_timing(s: &mut Sample, pts: i64, dts: i64, dur: u32) {
        let d = std::num::NonZeroU32::new(dur).expect("a non-zero frame span");
        if let Some(t) = s.timing.as_mut() {
            *t = t.with_composition(dts, pts).with_duration(d);
        } else {
            s.timing = Some(transmux::ir::SampleTiming::timed_with_duration(
                dts, pts, dur,
            ));
        }
    }

    const TEST_AHEAD: usize = 8;

    #[test]
    fn a_sustained_pts_dts_offset_holds_no_more_than_the_callers_count() {
        const FRAMES: i64 = 100_000;
        const SLOT: i64 = 40;
        const OFFSET: i64 = 3_600_000;
        let mut r = ReorderEnd::new(OFFSET, 0, SLOT, TEST_AHEAD);
        let mut peak = 0;
        for frame in 1..FRAMES {
            r.push(OFFSET + frame * SLOT * 2, frame * SLOT, SLOT);
            peak = peak.max(r.ahead.len());
        }
        assert!(peak <= TEST_AHEAD, "peak {peak}");
    }

    #[test]
    fn a_reordered_picture_abuts_only_within_half_a_slot() {
        let mut r = ReorderEnd::new(0, -20, 10, TEST_AHEAD);
        assert_eq!(
            r.push(25, -20, 10),
            10,
            "fifteen is more than half a slot past the end"
        );
        let mut r = ReorderEnd::new(0, -20, 10, TEST_AHEAD);
        assert_eq!(
            r.push(15, -20, 10),
            25,
            "exactly half a slot past the end still abuts"
        );
    }

    #[test]
    fn the_lowest_id_of_a_kind_is_the_primary() {
        let (video, audio) = lowest_id_per_kind([
            (TrackId::new(3), true, false),
            (TrackId::new(1), true, false),
            (TrackId::new(9), false, true),
            (TrackId::new(7), false, true),
        ]);
        assert_eq!(
            (video, audio),
            (Some(TrackId::new(1)), Some(TrackId::new(7)))
        );
        let (video, _) = lowest_id_per_kind([
            (TrackId::new(1), true, false),
            (TrackId::new(1), true, false),
        ]);
        assert_eq!(video, Some(TrackId::new(1)));
    }

    #[test]
    fn has_video_follows_the_live_join_tracks_and_explicit_rendering() {
        let st = streams();
        let mut f = feeder();
        f.on_track_added(0, &st.audio.0);
        assert!(!f.has_video());
        assert!(!f.rendered_explicit());
        f.on_track_added(0, &st.video.0);
        assert!(f.has_video());
        f.set_rendered(0, Some(&[st.audio.0.track_id]));
        assert!(f.rendered_explicit());
    }

    #[test]
    fn the_pending_track_hold_ends_exactly_at_the_effective_wait() {
        let mut f = feeder();
        let wait = crate::test_support::DEFAULT_START_PENDING_TRACK_WAIT;
        f.first_media_us = Some(0);
        f.set_expecting(instant_micros(wait) - 1, true, false);
        assert!(f.holding, "one microsecond short still waits");
        assert!(matches!(
            f.pending_events.first(),
            Some(Event::Status(Status::AwaitingTracks))
        ));
        f.pending_events.clear();
        f.set_expecting(instant_micros(wait), true, false);
        assert!(!f.holding, "the wait is over at exactly the effective span");
    }

    #[test]
    fn dropping_the_last_rendered_video_track_forgets_the_video_join() {
        let mut r = Rig::new();
        r.announce(&[VIDEO_ID, AUDIO_A_ID]);
        r.prefill();
        assert!(r.f.video_join_pts_27.is_some());
        r.f.set_rendered(r.now, Some(&[TrackId::new(AUDIO_A_ID)]));
        assert!(r.f.video_join_pts_27.is_none());
    }

    #[test]
    fn an_audio_end_exactly_at_the_video_join_is_not_ahead_of_it() {
        let st = streams();
        let mut f = feeder();
        f.on_track_added(0, &st.video.0);
        f.on_track_added(0, &st.audio.0);
        let aid = st.audio.0.track_id;
        let end = st.audio.1[0]
            .timing
            .and_then(|t| t.pts())
            .expect("the fixture audio sample has a PTS");
        f.audio_max_end.insert(aid, end);
        f.first_seen.insert(aid, end);
        f.origin = Some(0);
        f.video_join_pts_27 = Some(pts_to_27mhz(end, st.audio.0.timescale));
        f.queue_audio_end(aid);
        assert!(!f.pending_ends.contains_key(&aid));
    }

    #[test]
    fn a_second_join_point_does_not_replace_the_first() {
        let st = streams();
        let mut f = feeder();
        f.on_track_added(0, &st.video.0);
        let id = st.video.0.track_id;
        let rap = st
            .video
            .1
            .iter()
            .find_map(|s| {
                f.join_sample(id, s)
                    .filter(|d| matches!(d, JoinDecision::JoinPoint(_)))
            })
            .expect("the fixture has a join point");
        let mut first = st.video.1[0].clone();
        set_timing(&mut first, 10, 10, 3_000);
        f.on_sample(id, &first, Some(rap));
        let joined_at = f.video_join_at.get(&id).copied();
        assert_eq!(joined_at, Some((10, st.video.0.timescale)));
        let mut second = first.clone();
        set_timing(&mut second, 20, 20, 3_000);
        f.on_sample(id, &second, Some(rap));
        assert_eq!(f.video_join_at.get(&id).copied(), joined_at);
    }

    #[test]
    fn a_keep_before_the_join_point_is_not_a_video_sample() {
        let st = streams();
        let mut f = feeder();
        f.on_track_added(0, &st.video.0);
        let id = st.video.0.track_id;
        let sample = st.video.1[0].clone();
        f.on_sample(id, &sample, Some(JoinDecision::Keep));
        assert!(!f.video_reorder.contains_key(&id));
        assert!(!f.video_end.contains_key(&id));
    }

    #[test]
    fn a_finite_connection_does_not_flush_a_pending_end() {
        let st = streams();
        let mut f = feeder();
        f.on_track_added(0, &st.audio.0);
        f.on_chunk(0, 1316, &[]);
        assert!(f.controller.is_some());
        let aid = st.audio.0.track_id;
        f.pending_ends.insert(aid, 1_000);
        f.finite = true;
        f.flush_pending(0);
        assert!(f.pending_ends.contains_key(&aid));
    }

    #[test]
    fn a_reprime_pause_keeps_its_reason() {
        let st = streams();
        let mut f = feeder();
        f.config.policy.min = Duration::from_millis(20);
        f.config.policy.initial = Duration::from_millis(20);
        f.config.policy.reprime_floor = Duration::from_millis(200);
        f.config.policy.reprime_hold = Duration::from_millis(100);
        f.config.starve_threshold = Duration::from_millis(1);
        f.config.track_granularity = false;
        f.on_track_added(0, &st.audio.0);
        let aid = st.audio.0.track_id;
        let ts = st.audio.0.timescale;
        let one_second = i64::from(ts.get());
        let dur = u32::try_from(one_second).expect("a one-second span");
        let mut first = st.audio.1[0].clone();
        set_timing(&mut first, 0, 0, dur);
        let mut second = first.clone();
        set_timing(&mut second, one_second, one_second, dur);
        f.on_sample(aid, &first, None);
        f.on_chunk(0, 1316, &[]);
        f.on_sample(aid, &second, None);
        f.on_chunk(1_000, 1316, &[]);
        f.on_playback_position(2_000, Some(0));
        assert!(
            f.drain()
                .iter()
                .any(|e| matches!(e, Event::Buffer(BufferEvent::Start { .. })))
        );
        let playback = 54_000_000 - 5_373_000;
        f.on_playback_position(10_000, Some(playback));
        f.on_playback_position(110_000, Some(playback));
        assert!(
            f.drain().iter().any(|e| matches!(
                e,
                Event::Buffer(BufferEvent::Pause {
                    reason: crate::events::PauseReason::Reprime,
                    ..
                })
            )),
            "the re-prime pause lost its reason"
        );
    }
}
