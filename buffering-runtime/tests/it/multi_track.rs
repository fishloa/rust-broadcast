//! Per-track media ends: the lead is judged on the MINIMUM over the rendered
//! tracks, not on video alone (Apple TV client bug: TS muxes send video ~1 s
//! ahead of play time and audio near real time; a video-only lead made every
//! audio buffer arrive after its play time).
//!
//! Synthetic scenario, 35 ms steps, media time == arrival time:
//! video end = t + `VIDEO_AHEAD`, audio end = t. Positions start near the
//! 27 MHz wrap so every comparison also crosses it.

fn as_instant(span: Duration) -> Instant {
    Instant::from_nanos(span.as_nanos().try_into().unwrap_or(u64::MAX))
}

const fn dur(us: u64) -> Duration {
    Duration::from_micros(us)
}
use broadcast_common::clock33::Clock27;
use broadcast_common::clock33::PCR_WRAP_27MHZ;
use broadcast_common::clock33::{PCR_EXT_MODULUS, PCR_HZ};
use broadcast_core::stage::Instant;
use buffering_runtime::{
    BufferController, ControllerConfig, DEFAULT_TRACK, Event, EventRecord, State,
};
use core::time::Duration;

const AUDIO: u32 = 1;
const VIDEO: u32 = 2;
const STEP_US: u64 = 35_000;
const VIDEO_AHEAD_US: u64 = 900_000;
const TICKS_PER_US: u64 = PCR_HZ / 1_000_000;
/// 10 s before the 27 MHz wrap.
/// A reduced 27 MHz tick count as a validated clock position.
const fn clock27(ticks: u64) -> Clock27 {
    match Clock27::from_parts(ticks / PCR_EXT_MODULUS, (ticks % PCR_EXT_MODULUS) as u16) {
        Ok(c) => c,
        Err(_) => unreachable!(),
    }
}

const BASE: Clock27 = clock27(PCR_WRAP_27MHZ - 10 * 27_000_000);

fn at(base: Clock27, offset_us: u64) -> Clock27 {
    clock27((base.ticks() + offset_us * TICKS_PER_US) % PCR_WRAP_27MHZ)
}

const fn us(v: u64) -> Duration {
    dur(v)
}

/// Renderer + controller driven in lock step.
struct Sim {
    c: BufferController,
    now: Duration,
    /// Media time of the data delivered so far, in microseconds.
    t_us: u64,
    clock: Clock27,
    running: bool,
    t_set: Duration,
    log: Vec<(Duration, Event)>,
}

impl Sim {
    fn new(cfg: ControllerConfig) -> Self {
        Self {
            c: BufferController::new(cfg, None).unwrap(),
            now: us(1_000_000),
            t_us: 0,
            clock: BASE,
            running: false,
            t_set: us(0),
            log: vec![],
        }
    }
    fn pos(&self) -> Clock27 {
        if self.running {
            at(self.clock, (self.now - self.t_set).as_micros() as u64)
        } else {
            self.clock
        }
    }
    fn drain(&mut self) {
        while let Some(e) = self.c.poll_event() {
            match e {
                Event::StartPlaying { media_27mhz, .. } | Event::Resume { media_27mhz, .. } => {
                    self.clock = media_27mhz;
                    self.t_set = self.now;
                    self.running = true;
                }
                Event::Pause { hold_at_27mhz, .. } => {
                    self.clock = hold_at_27mhz;
                    self.running = false;
                }
                _ => {}
            }
            self.log.push((self.now, e));
        }
    }
    fn tick(&mut self) {
        let p = Some(self.pos());
        self.c.on_tick(as_instant(self.now), p);
        self.drain();
    }
    fn first(&self) -> Vec<(u32, Clock27)> {
        vec![(AUDIO, BASE), (VIDEO, BASE)]
    }
    fn starts(&self) -> Vec<(Duration, Duration)> {
        self.log
            .iter()
            .filter_map(|(t, e)| match e {
                Event::StartPlaying { lead, .. } => Some((*t, *lead)),
                _ => None,
            })
            .collect()
    }
    fn resumes(&self) -> Vec<Duration> {
        self.log
            .iter()
            .filter_map(|(t, e)| matches!(e, Event::Resume { .. }).then_some(*t))
            .collect()
    }
    fn pauses(&self) -> Vec<(Duration, Option<u32>)> {
        self.log
            .iter()
            .filter_map(|(t, e)| match e {
                Event::Pause { track, .. } => Some((*t, *track)),
                _ => None,
            })
            .collect()
    }
    /// One 35 ms step delivering the listed tracks.
    fn step(&mut self, audio: bool, video: bool) {
        self.now += Duration::from_micros(STEP_US);
        self.t_us += STEP_US;
        if audio {
            self.c
                .on_track_media(as_instant(self.now), AUDIO, at(BASE, self.t_us));
        }
        if video {
            self.c.on_track_media(
                as_instant(self.now),
                VIDEO,
                at(BASE, self.t_us + VIDEO_AHEAD_US),
            );
        }
        self.tick();
    }
}

fn cfg() -> ControllerConfig {
    crate::support::controller_config()
}

fn started_sim() -> Sim {
    let mut s = Sim::new(cfg());
    for (t, e) in s.first() {
        s.c.on_track_media(as_instant(s.now), t, e);
    }
    while s.starts().is_empty() {
        s.step(true, true);
        assert!(s.t_us < 10_000_000, "never started");
    }
    s
}

/// The bug: video alone says "ready" while audio has only buffered
/// `t`; the per-track controller waits for audio.
#[test]
fn video_only_lead_starts_early_min_over_tracks_waits_for_audio() {
    let start_us = cfg().policy.initial;

    // Video-only (the old behaviour): `on_media` fed the video end.
    let mut video_only = Sim::new(cfg());
    video_only.c.on_media(as_instant(video_only.now), BASE);
    // Per-track.
    let mut both = Sim::new(cfg());
    for (t, e) in both.first() {
        both.c.on_track_media(as_instant(both.now), t, e);
    }
    while video_only.starts().is_empty() {
        video_only.now += Duration::from_micros(STEP_US);
        video_only.t_us += STEP_US;
        video_only.c.on_media(
            as_instant(video_only.now),
            at(BASE, video_only.t_us + VIDEO_AHEAD_US),
        );
        video_only.tick();
        assert!(video_only.t_us < 10_000_000);
    }
    while both.starts().is_empty() {
        both.step(true, true);
        assert!(both.t_us < 10_000_000);
    }
    // The video-only controller started with only `start - ahead` of audio.
    let (_, vo_lead) = video_only.starts()[0];
    let audio_lead_at_vo_start = video_only.t_us;
    assert!(audio_lead_at_vo_start + VIDEO_AHEAD_US >= start_us.as_micros() as u64);
    assert!(
        audio_lead_at_vo_start < start_us.as_micros() as u64,
        "audio had only {audio_lead_at_vo_start} us when video-only said ready"
    );
    assert!(vo_lead >= start_us);
    // The min-over-tracks controller started only once AUDIO had a full start lead.
    let (t_both, both_lead) = both.starts()[0];
    assert!(both_lead >= start_us);
    assert!(
        both.t_us >= start_us.as_micros() as u64,
        "StartPlaying with audio at {} us",
        both.t_us
    );
    assert!(t_both > video_only.starts()[0].0);
    // And its reported lead is the audio lead, not the video lead.
    assert!(both_lead < start_us + 2 * Duration::from_micros(STEP_US));
}

/// A starved audio track (video still arriving) pauses playback, is named,
/// and Resume is gated on audio, not on the plentiful video.
#[test]
fn starved_track_is_named_and_resume_waits_for_it() {
    let mut s = started_sim();
    assert_eq!(s.c.state(), State::Playing);
    assert_eq!(s.c.stats().limiting_track, Some(AUDIO));
    // Audio stops (video continues, well inside the silence timeout).
    let stopped = s.now;
    while s.pauses().is_empty() {
        s.step(false, true);
        assert!(s.now - stopped < us(2_900_000), "never starved");
    }
    let (_, track) = s.pauses()[0];
    assert_eq!(track, Some(AUDIO));
    assert_eq!(s.c.state(), State::Starved);
    assert_eq!(s.c.stats().limiting_track, Some(AUDIO));
    let rec = s
        .log
        .iter()
        .find_map(|(_, e)| matches!(e, Event::Pause { .. }).then(|| e.to_record()))
        .unwrap();
    assert_eq!((rec.track, rec.track_valid), (AUDIO, 1));
    // Video alone keeps arriving: still no Resume.
    let before = s.now;
    while s.now - before < us(600_000) {
        s.step(false, true);
    }
    assert!(s.resumes().is_empty(), "resumed on video alone");
    // Audio returns: Resume only once ITS lead reaches the resume target.
    while s.resumes().is_empty() {
        s.step(true, true);
        assert!(s.now - before < us(6_000_000), "never resumed");
    }
    assert_eq!(s.c.state(), State::Playing);
}

/// A track silent past the timeout is excluded, so video alone resumes.
#[test]
fn silent_track_is_excluded_after_the_timeout() {
    let mut s = started_sim();
    let last_audio = s.now;
    while s.pauses().is_empty() {
        s.step(false, true);
        assert!(s.now - last_audio < us(2_900_000), "never starved");
    }
    assert!(s.resumes().is_empty());
    let timeout = cfg().track_silence_timeout;
    while s.resumes().is_empty() {
        s.step(false, true);
        assert!(
            s.now - last_audio < 2 * timeout + us(1_000_000),
            "never excluded"
        );
    }
    let resumed_after = s.resumes()[0] - last_audio;
    assert!(
        resumed_after >= timeout,
        "resumed after only {}us of audio silence",
        resumed_after.as_micros()
    );
    assert!(resumed_after < timeout + 2 * Duration::from_micros(STEP_US));
    // Audio coming back is part of the minimum again.
    assert_eq!(s.c.stats().limiting_track, Some(VIDEO));
    s.c.on_track_media(as_instant(s.now), AUDIO, at(BASE, s.t_us));
    assert_eq!(s.c.stats().limiting_track, Some(AUDIO));
}

/// A registered track that never delivers blocks the first fill, then is
/// excluded after the timeout.
#[test]
fn registered_but_silent_track_blocks_then_times_out() {
    let mut s = Sim::new(cfg());
    s.c.on_tick(as_instant(s.now), None); // the arrival clock is read before the registration
    let registered_at = s.now;
    s.c.register_track(AUDIO);
    s.c.on_track_media(as_instant(s.now), VIDEO, BASE);
    while s.starts().is_empty() {
        s.now += Duration::from_micros(STEP_US);
        s.t_us += STEP_US;
        s.c.on_track_media(as_instant(s.now), VIDEO, at(BASE, s.t_us + 2_500_000));
        s.tick();
        assert!(s.now - registered_at < us(10_000_000), "never started");
    }
    let waited = s.starts()[0].0 - registered_at;
    let timeout = cfg().track_silence_timeout;
    assert!(
        waited >= timeout,
        "started after {}us, before the {} timeout",
        waited.as_micros(),
        timeout.as_micros()
    );
    assert!(waited < timeout + 2 * Duration::from_micros(STEP_US));
}

/// A global delivery gap (nothing delivered anywhere) excludes nobody: the
/// effective end stays the MIN of the last ends, not the latest.
#[test]
fn global_gap_keeps_the_minimum_of_the_last_ends() {
    let mut s = Sim::new(cfg());
    s.c.on_track_media(as_instant(s.now), AUDIO, BASE);
    s.c.on_track_media(as_instant(s.now), VIDEO, BASE);
    s.now += Duration::from_micros(STEP_US);
    s.c.on_track_media(as_instant(s.now), AUDIO, at(BASE, 1_000_000));
    s.c.on_track_media(as_instant(s.now), VIDEO, at(BASE, 4_000_000));
    s.tick();
    // min = audio at 1.0 s: below the 1.8 s start threshold.
    assert!(s.starts().is_empty());
    assert_eq!(s.c.stats().limiting_track, Some(AUDIO));
    let gap_end = s.now + 2 * cfg().track_silence_timeout;
    while s.now < gap_end {
        s.now += Duration::from_micros(STEP_US);
        s.tick();
    }
    assert!(s.starts().is_empty(), "started on stale video end in a gap");
    assert_eq!(s.c.stats().limiting_track, Some(AUDIO));
    // Audio returns: the start lead is the audio (minimum) end.
    s.c.on_track_media(as_instant(s.now), AUDIO, at(BASE, 3_000_000));
    s.tick();
    let starts = s.starts();
    assert_eq!(starts.len(), 1);
    assert_eq!(starts[0].1, us(3_000_000));
}

/// The integrator's repro: Pause with audio starving, then a global gap longer
/// than the silence timeout. No Resume during the gap; Resume only once audio
/// data is back and its lead satisfied; no second stall.
#[test]
fn global_gap_after_pause_does_not_resume_on_stale_data() {
    let mut s = started_sim();
    let stopped = s.now;
    while s.pauses().is_empty() {
        s.step(false, true);
        assert!(s.now - stopped < us(2_900_000), "never starved");
    }
    assert_eq!(s.c.state(), State::Starved);
    // Global gap: nothing delivered for well over the timeout.
    let gap_end = s.now + cfg().track_silence_timeout + us(2_000_000);
    while s.now < gap_end {
        s.now += Duration::from_micros(STEP_US);
        s.tick();
        assert!(s.resumes().is_empty(), "Resume during a global gap");
    }
    assert_eq!(s.c.state(), State::Starved);
    assert_eq!(s.c.stats().limiting_track, Some(AUDIO));
    // Data returns on both tracks; Resume only after audio is delivered.
    let back = s.now;
    while s.resumes().is_empty() {
        s.step(true, true);
        assert!(s.now - back < us(6_000_000), "never resumed");
    }
    assert!(s.resumes()[0] > back);
    assert_eq!(s.pauses().len(), 1, "second stall after the gap");
    assert_eq!(s.c.state(), State::Playing);
}

/// A registered track that never delivered is not excluded by a global gap:
/// it blocks until another track delivers again (only then is it silent
/// relative to a delivering track).
#[test]
fn never_delivered_track_is_excluded_only_while_others_deliver() {
    let mut s = Sim::new(cfg());
    s.c.on_tick(as_instant(s.now), None);
    s.c.register_track(AUDIO);
    // One big video delivery (enough lead to start), then nothing at all.
    s.c.on_track_media(as_instant(s.now), VIDEO, BASE);
    s.now += Duration::from_micros(STEP_US);
    s.c.on_track_media(as_instant(s.now), VIDEO, at(BASE, 2_500_000));
    let end = s.now + 3 * cfg().track_silence_timeout;
    while s.now < end {
        s.now += Duration::from_micros(STEP_US);
        s.tick();
        assert!(s.starts().is_empty(), "started in a global gap");
    }
    // Video delivers again: AUDIO is now silent relative to it and excluded.
    s.c.on_track_media(as_instant(s.now), VIDEO, at(BASE, 2_600_000));
    s.tick();
    assert_eq!(s.starts().len(), 1);
}

/// `on_media` is track-0 shorthand: it joins the per-track minimum.
#[test]
fn on_media_is_track_zero_shorthand_and_mixes_with_tracks() {
    let mut a = Sim::new(cfg());
    let mut b = Sim::new(cfg());
    a.c.on_media(as_instant(a.now), BASE);
    b.c.on_track_media(as_instant(b.now), DEFAULT_TRACK, BASE);
    a.c.on_track_media(as_instant(a.now), VIDEO, BASE);
    b.c.on_track_media(as_instant(b.now), VIDEO, BASE);
    for _ in 0..200 {
        for s in [&mut a, &mut b] {
            s.now += Duration::from_micros(STEP_US);
            s.t_us += STEP_US;
        }
        a.c.on_media(as_instant(a.now), at(BASE, a.t_us));
        b.c.on_track_media(as_instant(b.now), DEFAULT_TRACK, at(BASE, b.t_us));
        a.c.on_track_media(as_instant(a.now), VIDEO, at(BASE, a.t_us + VIDEO_AHEAD_US));
        b.c.on_track_media(as_instant(b.now), VIDEO, at(BASE, b.t_us + VIDEO_AHEAD_US));
        a.tick();
        b.tick();
    }
    assert!(!a.starts().is_empty());
    assert_eq!(a.log, b.log);
    // Track 0 (the `on_media` side) is the minimum and was the one waited on.
    assert_eq!(a.c.stats().limiting_track, Some(DEFAULT_TRACK));
}

#[test]
fn single_track_never_names_a_track() {
    let mut s = Sim::new(cfg());
    s.c.on_media(as_instant(s.now), BASE);
    while s.starts().is_empty() {
        s.now += Duration::from_micros(STEP_US);
        s.t_us += STEP_US;
        s.c.on_media(as_instant(s.now), at(BASE, s.t_us));
        s.tick();
    }
    assert_eq!(s.c.stats().limiting_track, None);
    // Run the renderer past the data: a starvation pause names no track.
    while s.pauses().is_empty() {
        s.now += Duration::from_micros(STEP_US);
        s.tick();
        assert!(s.now < us(60_000_000));
    }
    assert_eq!(s.pauses()[0].1, None);
    let rec = s
        .log
        .iter()
        .find(|(_, e)| matches!(e, Event::Pause { .. }))
        .unwrap()
        .1
        .to_record();
    assert_eq!((rec.track, rec.track_valid), (0, 0));
}

#[test]
fn rebaseline_forgets_ends_but_keeps_registrations() {
    let mut s = started_sim();
    s.c.register_track(7);
    s.c.on_hint(as_instant(s.now), buffering_runtime::Hint::SyncLoss);
    s.drain();
    assert_eq!(s.c.state(), State::Buffering);
    let before = s.log.len();
    // Plenty of audio and video, but registered track 7 never delivers: the
    // refill is blocked (a forgotten registration would resume at once).
    let t0 = s.now;
    while s.now - t0 < us(2_500_000) {
        s.t_us += STEP_US;
        s.now += Duration::from_micros(STEP_US);
        s.c.on_track_media(as_instant(s.now), AUDIO, at(BASE, s.t_us + 5_000_000));
        s.c.on_track_media(as_instant(s.now), VIDEO, at(BASE, s.t_us + 5_000_000));
        s.tick();
    }
    assert_eq!(
        s.log.len(),
        before,
        "refill started despite registered silent track"
    );
    assert_eq!(s.c.state(), State::Buffering);
}

#[test]
fn track_cap_is_enforced_without_panicking() {
    let mut c = BufferController::new(cfg(), None).unwrap();
    for t in 0..16_u32 {
        c.on_track_media(as_instant(us(1_000_000)), t, at(BASE, 10_000_000));
    }
    const OVERFLOW: u32 = 1_000;
    c.register_track(OVERFLOW);
    c.on_track_media(as_instant(us(1_000_000)), OVERFLOW, at(BASE, 0));
    c.on_tick(as_instant(us(1_100_000)), None);
    let limiting = c.stats().limiting_track;
    assert!(
        matches!(limiting, Some(t) if (t as usize) < 16),
        "a track beyond 16 must not be tracked, limiting_track = {limiting:?}"
    );
}

#[test]
fn silence_timeout_is_validated() {
    assert_eq!(cfg().track_silence_timeout, us(3_000_000));
    let bad = cfg().with_track_silence_timeout(us(0));
    assert_eq!(
        bad,
        Err(buffering_runtime::Error::InvalidConfig(
            buffering_runtime::ConfigField::TrackSilence
        ))
    );
    assert_eq!(
        cfg()
            .with_track_silence_timeout(us(500_000))
            .unwrap()
            .track_silence_timeout,
        us(500_000)
    );
}

/// ABI v2 layout: 40 bytes, `track`/`track_valid` appended after `b_us`.
#[test]
fn event_record_layout_is_abi_v2() {
    assert_eq!(buffering_runtime::ABI_VERSION, 2);
    assert_eq!(core::mem::size_of::<EventRecord>(), 40);
    assert_eq!(core::mem::align_of::<EventRecord>(), 8);
    let r = EventRecord::default();
    let base = core::ptr::addr_of!(r) as usize;
    let off = |p: usize| p - base;
    assert_eq!(off(core::ptr::addr_of!(r.kind) as usize), 0);
    assert_eq!(off(core::ptr::addr_of!(r.reason) as usize), 4);
    assert_eq!(off(core::ptr::addr_of!(r.media_27mhz) as usize), 8);
    assert_eq!(off(core::ptr::addr_of!(r.a) as usize), 16);
    assert_eq!(off(core::ptr::addr_of!(r.b) as usize), 24);
    assert_eq!(off(core::ptr::addr_of!(r.track) as usize), 32);
    assert_eq!(off(core::ptr::addr_of!(r.track_valid) as usize), 36);
}

/// Removing a replaced track un-gates the first fill: a registered track that
/// never delivers (the old audio) blocks until `unregister_track`.
#[test]
fn unregister_replaced_track_ungates_start() {
    let mut s = Sim::new(cfg());
    s.c.on_tick(as_instant(s.now), None);
    s.c.register_track(AUDIO);
    s.c.on_track_media(as_instant(s.now), VIDEO, BASE);
    for _ in 0..30 {
        s.now += Duration::from_micros(STEP_US);
        s.t_us += STEP_US;
        s.c.on_track_media(as_instant(s.now), VIDEO, at(BASE, s.t_us + 2_500_000));
        s.tick();
    }
    assert!(s.starts().is_empty(), "registered silent track must block");
    s.c.unregister_track(AUDIO);
    s.tick();
    assert_eq!(s.starts().len(), 1, "unregister must release the start");
}

/// Same for a resume: audio replaced while paused no longer gates it, and an
/// unknown track is a no-op.
#[test]
fn unregister_replaced_track_ungates_resume() {
    let mut s = started_sim();
    s.c.unregister_track(99); // unknown: no-op
    assert_eq!(s.c.stats().limiting_track, Some(AUDIO));
    // Audio stops (replaced); video keeps going, so the lead is audio-limited
    // and starves.
    while s.pauses().is_empty() {
        s.step(false, true);
        assert!(s.t_us < 30_000_000, "never paused");
    }
    assert_eq!(s.pauses()[0].1, Some(AUDIO));
    s.c.unregister_track(AUDIO);
    assert_eq!(s.c.stats().limiting_track, None, "one track left");
    s.step(false, true);
    s.step(false, true);
    assert_eq!(s.resumes().len(), 1, "video alone must now resume");
}

/// Removing the last track leaves no effective end; ticks are inert and a
/// later delivery works again.
#[test]
fn unregister_last_track_is_inert() {
    let mut s = Sim::new(cfg());
    s.c.on_track_media(as_instant(s.now), AUDIO, BASE);
    s.c.unregister_track(AUDIO);
    s.tick();
    assert!(s.starts().is_empty());
    assert_eq!(s.c.stats().limiting_track, None);
    s.c.on_track_media(as_instant(s.now), VIDEO, BASE);
    while s.starts().is_empty() {
        s.now += Duration::from_micros(STEP_US);
        s.t_us += STEP_US;
        s.c.on_track_media(as_instant(s.now), VIDEO, at(BASE, s.t_us + 2_500_000));
        s.tick();
        assert!(s.t_us < 10_000_000, "never started");
    }
    assert_eq!(s.starts().len(), 1);
}

/// A `PcrDiscontinuity` while playing yields `Pause` then `Resume`, never a
/// second `StartPlaying`: callers must treat both as "go".
#[test]
fn discontinuity_while_playing_resumes_not_restarts() {
    let mut s = started_sim();
    s.c.on_hint(as_instant(s.now), buffering_runtime::Hint::PcrDiscontinuity);
    s.drain();
    while s.resumes().is_empty() {
        s.step(true, true);
        assert!(s.t_us < 30_000_000, "never resumed");
    }
    assert_eq!(s.starts().len(), 1, "no second StartPlaying");
    assert_eq!(s.pauses().len(), 1);
    assert_eq!(s.resumes().len(), 1);
}

/// Caller contract (join point): the first reported end is the start origin.
/// Audio reported BEFORE the join point (audio is muxed ~1 s behind video in
/// TS) anchors the origin early, so start fires with ~1 s less audio cushion
/// past the join point than when the first report is from the join point.
#[test]
fn audio_before_the_join_point_anchors_start_early() {
    const EARLY_US: u64 = 1_000_000;
    // Both runs deliver identical ends from the join point (BASE) on; they
    // differ only in the first audio report.
    let run = |audio_first: Clock27| {
        let mut s = Sim::new(cfg());
        s.c.on_track_media(as_instant(s.now), AUDIO, audio_first);
        s.c.on_track_media(as_instant(s.now), VIDEO, BASE);
        while s.starts().is_empty() {
            s.step(true, true);
            assert!(s.t_us < 10_000_000, "never started");
        }
        s.t_us // audio cushion past the join point at start
    };
    let early = run(clock27(BASE.ticks() - EARLY_US * TICKS_PER_US));
    let from_join = run(BASE);
    assert!(
        from_join >= cfg().policy.initial.as_micros() as u64,
        "join-point-first start with only {from_join} us of audio"
    );
    assert!(
        early + EARLY_US <= from_join + 2 * STEP_US && early + 2 * STEP_US < from_join,
        "early origin should lose ~{EARLY_US} us: early {early}, from join {from_join}"
    );
}

/// Chunked delivery from a clock at 0, one end per track per 40 ms chunk: a
/// track registered mid-play and the PCR-less estimator feed.
mod chunked {
    use buffering_runtime::{BufferController, Event};

    use super::{Clock27, Duration, as_instant, clock27, dur};
    use broadcast_common::clock33::{PCR_HZ, PCR_WRAP_27MHZ};

    const fn us(v: u64) -> Duration {
        dur(v)
    }

    const TICKS_PER_US: u64 = PCR_HZ / 1_000_000;
    const STEP_US: u64 = 40_000;
    const VIDEO: u32 = 1;
    const AUDIO: u32 = 2;

    fn t27(us: u64) -> Clock27 {
        clock27(us * TICKS_PER_US)
    }

    struct Sim {
        c: BufferController,
        now: Duration,
        clock: Clock27,
        running: bool,
        t_set: Duration,
        log: Vec<(Duration, Event)>,
    }

    impl Sim {
        fn new() -> Self {
            Self {
                c: BufferController::new(crate::support::controller_config(), None).unwrap(),
                now: us(0),
                clock: clock27(0),
                running: false,
                t_set: us(0),
                log: vec![],
            }
        }

        fn pos(&self) -> Clock27 {
            if self.running {
                clock27(
                    (self.clock.ticks()
                        + (self.now - self.t_set).as_micros() as u64 * TICKS_PER_US)
                        % PCR_WRAP_27MHZ,
                )
            } else {
                self.clock
            }
        }

        fn tick(&mut self) {
            let p = self.running.then(|| self.pos());
            self.c.on_tick(as_instant(self.now), p.or(Some(self.clock)));
            while let Some(e) = self.c.poll_event() {
                match e {
                    Event::StartPlaying { media_27mhz, .. } | Event::Resume { media_27mhz, .. } => {
                        self.clock = media_27mhz;
                        self.t_set = self.now;
                        self.running = true;
                    }
                    Event::Pause { hold_at_27mhz, .. } => {
                        self.clock = hold_at_27mhz;
                        self.running = false;
                    }
                    _ => {}
                }
                self.log.push((self.now, e));
            }
        }

        fn starts(&self) -> usize {
            self.log
                .iter()
                .filter(|(_, e)| matches!(e, Event::StartPlaying { .. }))
                .count()
        }

        fn pauses(&self) -> usize {
            self.log
                .iter()
                .filter(|(_, e)| matches!(e, Event::Pause { .. }))
                .count()
        }

        fn rebaselines(&self) -> usize {
            self.log
                .iter()
                .filter(|(_, e)| matches!(e, Event::Rebaselined))
                .count()
        }
    }

    /// A track registered while Playing (an audio switch, or a PMT update adding
    /// the rendered audio) has no end yet; starvation is still judged over the
    /// tracks that have delivered, so a global delivery stall in that window
    /// pauses before the renderer clock runs past the data.
    #[test]
    fn track_registered_while_playing_keeps_starvation_detection() {
        let mut s = Sim::new();
        let media_ahead = 500_000;
        while s.now < us(4_000_000) {
            s.c.on_chunk(
                as_instant(s.now),
                1316,
                Some(t27(s.now.as_micros() as u64 + media_ahead)),
            );
            s.c.on_track_media(as_instant(s.now), VIDEO, t27(s.now.as_micros() as u64));
            s.tick();
            s.now += Duration::from_micros(STEP_US);
        }
        assert_eq!(s.starts(), 1, "precondition: playing on video");
        let last_end_us = s.now - Duration::from_micros(STEP_US);
        s.c.register_track(AUDIO);
        // global delivery stall: nothing arrives anywhere for 2.5 s, the renderer keeps ticking
        let stall_end = s.now + us(2_500_000);
        while s.now < stall_end {
            s.tick();
            s.now += Duration::from_micros(STEP_US);
        }
        let pos_us = dur(s.pos().ticks() / TICKS_PER_US);
        assert!(
            s.pauses() >= 1,
            "no Pause although the renderer clock ({} us) ran {} ms past the last media end ({} us); events: {:?}",
            pos_us.as_micros(),
            (pos_us.saturating_sub(last_end_us)).as_micros() / 1000,
            last_end_us.as_micros(),
            s.log
        );
    }

    /// PCR-less source (RTSP/RTMP), two unregistered tracks, video 1.2 s ahead of
    /// audio. Audio joining behind lowers the minimum end by more than
    /// `discontinuity_us`; that is not a delivery discontinuity, so the stream
    /// starts once and never rebaselines.
    #[test]
    fn pcr_less_second_track_joining_behind_is_not_a_discontinuity() {
        let mut s = Sim::new();
        let video_ahead = 1_200_000;
        let audio_from = 400_000u64;
        while s.now < us(6_000_000) {
            s.c.on_chunk(as_instant(s.now), 1316, None);
            s.c.on_track_media(
                as_instant(s.now),
                VIDEO,
                t27(s.now.as_micros() as u64 + video_ahead),
            );
            if s.now.as_micros() as u64 >= audio_from {
                s.c.on_track_media(as_instant(s.now), AUDIO, t27(s.now.as_micros() as u64));
            }
            s.tick();
            s.now += Duration::from_micros(STEP_US);
        }
        let st = s.c.stats();
        assert!(
            s.rebaselines() == 0 && s.starts() == 1,
            "rebaselines {} discontinuities {} starts {}",
            s.rebaselines(),
            st.discontinuities,
            s.starts()
        );
    }

    /// PCR-less: once the track feeding the estimator is removed, the next track
    /// takes over with a fresh baseline; its media clock 1.2 s behind is not a
    /// discontinuity, so playback goes on without a rebaseline.
    #[test]
    fn pcr_less_estimator_track_removed_hands_over_without_a_discontinuity() {
        let mut s = Sim::new();
        let video_ahead = 1_200_000;
        while s.now < us(4_000_000) {
            s.c.on_chunk(as_instant(s.now), 1316, None);
            s.c.on_track_media(
                as_instant(s.now),
                VIDEO,
                t27(s.now.as_micros() as u64 + video_ahead),
            );
            s.c.on_track_media(as_instant(s.now), AUDIO, t27(s.now.as_micros() as u64));
            s.tick();
            s.now += Duration::from_micros(STEP_US);
        }
        assert_eq!(s.starts(), 1, "precondition: playing");
        s.c.unregister_track(VIDEO);
        while s.now < us(8_000_000) {
            s.c.on_chunk(as_instant(s.now), 1316, None);
            s.c.on_track_media(as_instant(s.now), AUDIO, t27(s.now.as_micros() as u64));
            s.tick();
            s.now += Duration::from_micros(STEP_US);
        }
        assert_eq!(s.rebaselines(), 0, "events: {:?}", s.log);
        assert_eq!(s.c.stats().discontinuities, 0);
    }
}

#[test]
fn the_track_limit_is_the_callers() {
    let mut cfg = cfg();
    cfg.max_tracks = 2;
    let mut c = BufferController::new(cfg, None).unwrap();
    c.on_track_media(as_instant(us(1_000_000)), 0, at(BASE, 10_000_000));
    c.on_track_media(as_instant(us(1_000_000)), 1, at(BASE, 10_000_000));
    c.register_track(7);
    c.on_track_media(as_instant(us(1_000_000)), 7, at(BASE, 0));
    c.on_tick(as_instant(us(1_100_000)), None);
    let limiting = c.stats().limiting_track;
    assert!(
        matches!(limiting, Some(t) if t < 2),
        "a third track must not be tracked, limiting_track = {limiting:?}"
    );
    cfg.max_tracks = 0;
    assert!(BufferController::new(cfg, None).is_err());
}
