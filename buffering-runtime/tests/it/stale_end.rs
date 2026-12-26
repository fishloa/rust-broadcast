//! Stale, corrupt and stopped clocks (#5215), closed loop: an obedient renderer
//! on 40 ms chunks, media ends 740 ms ahead of the PCR. For every rule there is
//! the input it repairs and the input that would make it wrong.
use crate::support::Rng;
use broadcast_common::clock33::{Clock27, PCR_WRAP_27MHZ};
use broadcast_core::Profile;
use broadcast_core::stage::Instant;
use buffering_runtime::{BufferController, ControllerConfig, Event, Hint, Reason, State};
use core::time::Duration;

const STEP: u64 = 40;
const AHEAD: i64 = 740;
const HOUR: i64 = 3_600_000;
const BASE: i64 = 2 * HOUR;
const WRAP_MS: i64 = (PCR_WRAP_27MHZ / 27_000) as i64;
const TICKS_PER_MS: i64 = 27_000;
const START_FILL: u64 = 1_800;
const VIDEO: u32 = 1;
const AUDIO: u32 = 2;
const SUBTITLE: u32 = 3;

fn at(ms: u64) -> Instant {
    Instant::from_millis(ms)
}

fn pos(ms: i64) -> Clock27 {
    let ticks = (ms * TICKS_PER_MS).rem_euclid(PCR_WRAP_27MHZ as i64);
    Clock27::from_27mhz(ticks as u64).expect("reduced")
}

fn ms_of(c: Clock27) -> i64 {
    c.ticks() as i64 / TICKS_PER_MS
}

struct Player {
    c: BufferController,
    playing_from: Option<(i64, u64)>,
    starts: Vec<(u64, i64)>,
    pauses: Vec<(u64, Reason)>,
    paused_ms: u64,
}

impl Player {
    fn new() -> Self {
        Self::with(ControllerConfig::for_profile(Profile::Server))
    }

    fn with(cfg: ControllerConfig) -> Self {
        Self {
            c: BufferController::new(cfg, None).expect("config validates"),
            playing_from: None,
            starts: Vec::new(),
            pauses: Vec::new(),
            paused_ms: 0,
        }
    }

    fn drain(&mut self, t: u64) {
        while let Some(e) = self.c.poll_event() {
            match e {
                Event::StartPlaying { media_27mhz, .. } | Event::Resume { media_27mhz, .. } => {
                    self.playing_from = Some((ms_of(media_27mhz), t));
                    self.starts.push((t, ms_of(media_27mhz)));
                }
                Event::Pause { reason, .. } => {
                    self.playing_from = None;
                    self.pauses.push((t, reason));
                }
                _ => {}
            }
        }
    }

    fn chunk(&mut self, t: u64, pcr: Option<i64>) {
        self.c.on_chunk(at(t), 1316, pcr.map(pos));
        self.drain(t);
    }

    fn media(&mut self, t: u64, track: u32, end: i64) {
        self.c.on_track_media(at(t), track, pos(end));
        self.drain(t);
    }

    fn tick(&mut self, t: u64) {
        let p = self
            .playing_from
            .map(|(from, since)| pos(from + (t - since) as i64));
        self.c.on_tick(at(t), p);
        self.drain(t);
        if self.playing_from.is_none() {
            self.paused_ms += STEP;
        }
    }

    /// One chunk whose single track continues at `media`.
    fn step(&mut self, t: u64, media: i64) {
        self.chunk(t, Some(media));
        self.media(t, VIDEO, media + AHEAD);
        self.tick(t);
    }

    fn started_at(&self) -> Vec<u64> {
        self.starts.iter().map(|s| s.0).collect()
    }
}

fn steps(from: u64, to: u64) -> impl Iterator<Item = u64> {
    (from..to).step_by(STEP as usize)
}

const SWITCH: u64 = 20_000;

/// The source restarts at `SWITCH`; the first media end after it is `stragglers`
/// reports of the old timeline.
fn restart(old: i64, new: i64, stragglers: u64) -> Player {
    let mut p = Player::new();
    for t in steps(0, 60_000) {
        let media = if t < SWITCH {
            old + t as i64
        } else {
            new + (t - SWITCH) as i64
        };
        let late = (SWITCH..SWITCH + stragglers * STEP).contains(&t);
        p.chunk(t, Some(media));
        let end = if late { old + t as i64 } else { media };
        p.media(t, VIDEO, end + AHEAD);
        p.tick(t);
    }
    p
}

#[test]
fn a_straggler_after_a_restart_does_not_hold_playout() {
    let cases = [
        ("back 2 h", BASE, 0),
        ("ahead 2 h", 0, BASE),
        ("ahead 10 s", BASE, BASE + SWITCH as i64 + 10_000),
        ("back 10 s", BASE, BASE + SWITCH as i64 - 10_000),
        ("back across the wrap", 5_000, WRAP_MS - 60_000),
        ("ahead across the wrap", WRAP_MS - 60_000, 5_000),
    ];
    for (name, old, new) in cases {
        for stragglers in [0, 1, 3] {
            let p = restart(old, new, stragglers);
            assert_eq!(p.c.state(), State::Playing, "{name}, {stragglers}");
            assert_eq!(p.pauses.len(), 1, "{name}, {stragglers}: {:?}", p.pauses);
            let (resumed, from) = p.starts[1];
            assert!(
                resumed <= SWITCH + 400 + stragglers * STEP,
                "{name}, {stragglers}: resumed at {resumed}"
            );
            let first_new = new + AHEAD + (stragglers * STEP) as i64;
            assert_eq!(from, first_new, "{name}, {stragglers}: position");
        }
    }
}

/// One media end off by `by` in the report at `when`.
fn one_bad_end(when: u64, by: i64, pcr: bool) -> Player {
    let mut p = Player::new();
    for t in steps(0, 60_000) {
        let media = BASE + t as i64;
        p.chunk(t, pcr.then_some(media));
        let off = if t == when { by } else { 0 };
        p.media(t, VIDEO, media + AHEAD + off);
        p.tick(t);
    }
    p
}

#[test]
fn one_corrupt_first_end_costs_one_report() {
    for by in [HOUR, -HOUR, 60_000, -60_000, 10_000] {
        let p = one_bad_end(0, by, true);
        assert_eq!(p.started_at(), [START_FILL + STEP], "off by {by} ms");
        assert_eq!(p.starts[0].1, BASE + STEP as i64 + AHEAD, "off by {by} ms");
        assert!(p.pauses.is_empty(), "off by {by} ms: {:?}", p.pauses);
    }
}

#[test]
fn one_corrupt_end_during_the_fill_or_while_playing_changes_nothing() {
    for when in [800, 20_000] {
        for by in [HOUR, -HOUR, 60_000, -60_000, -10_000] {
            for pcr in [true, false] {
                let p = one_bad_end(when, by, pcr);
                assert!(p.pauses.is_empty(), "{when} by {by}: {:?}", p.pauses);
                assert_eq!(p.starts.len(), 1);
                if pcr {
                    assert_eq!(p.starts, [(START_FILL, BASE + AHEAD)], "{when} by {by}");
                }
            }
        }
    }
}

#[test]
fn every_sample_of_one_corrupt_pes_is_one_stray() {
    const FRAMES: i64 = 12;
    const PES: u64 = 280;
    let cases = [
        (0, HOUR),
        (0, -HOUR),
        (840, HOUR),
        (840, -HOUR),
        (840, -10_000),
        (20_160, HOUR),
        (20_160, -HOUR),
        (20_160, -10_000),
    ];
    for (when, by) in cases {
        for chunks in [true, false] {
            let mut p = Player::new();
            for t in steps(0, 60_000) {
                if chunks {
                    p.chunk(t, Some(BASE + t as i64));
                }
                if t % PES == 0 {
                    let off = if t == when { by } else { 0 };
                    for frame in 0..FRAMES {
                        let end = BASE + t as i64 + AHEAD + frame * PES as i64 / FRAMES;
                        p.media(t, AUDIO, end + off);
                    }
                }
                p.tick(t);
            }
            let case = format!("{when} by {by}, chunks {chunks}");
            assert!(p.pauses.is_empty(), "{case}: {:?}", p.pauses);
            assert_eq!(p.c.state(), State::Playing, "{case}");
            if chunks || when > 0 {
                assert!(
                    p.starts[0].0 <= START_FILL + 2 * PES,
                    "{case}: {:?}",
                    p.starts
                );
            }
            assert!(p.starts[0].1 >= BASE + AHEAD, "{case}: {:?}", p.starts);
            assert!(p.starts[0].1 < BASE + 60_000, "{case}: {:?}", p.starts);
        }
    }
}

#[test]
fn a_jump_of_the_media_alone_while_starved_does_not_hold_playout() {
    for by in [-HOUR, HOUR] {
        let mut p = Player::new();
        for t in steps(0, 40_000) {
            if (20_000..24_000).contains(&t) {
                p.tick(t);
                continue;
            }
            let media = BASE + t as i64;
            p.chunk(t, Some(media));
            let off = if t >= 24_000 { by } else { 0 };
            p.media(t, VIDEO, media + AHEAD + off);
            p.tick(t);
        }
        assert_eq!(p.c.state(), State::Playing, "by {by}");
        assert_eq!(p.pauses.len(), 1, "by {by}: {:?}", p.pauses);
        assert_eq!(p.starts[1].1, BASE + 24_000 + AHEAD + by, "by {by}");
    }
}

#[test]
fn reordered_pictures_do_not_move_the_origin() {
    let display = [0i64, 4, 2, 1, 3];
    let mut p = Player::new();
    for (i, t) in steps(0, 10_000).enumerate() {
        let group = (i / display.len() * display.len()) as i64;
        p.chunk(t, Some(BASE + t as i64));
        let picture = (group + display[i % display.len()]) * 160;
        p.media(t, VIDEO, BASE + picture);
        p.tick(t);
    }
    assert_eq!(p.starts[0].1, BASE);
    assert!(p.pauses.is_empty(), "{:?}", p.pauses);
}

#[test]
fn tracks_far_apart_and_a_sparse_track_keep_the_earliest_origin() {
    let mut p = Player::new();
    for t in steps(0, 30_000) {
        let media = BASE + t as i64;
        p.chunk(t, Some(media));
        p.media(t, VIDEO, media + 45_000);
        p.media(t, AUDIO, media);
        if t % 2_000 == 0 {
            p.media(t, SUBTITLE, media + 4_000);
        }
        p.tick(t);
    }
    assert_eq!(p.starts, [(START_FILL, BASE)]);
    assert!(p.pauses.is_empty(), "{:?}", p.pauses);
}

#[test]
fn an_hour_without_delivery_keeps_the_origin_and_resumes_once() {
    let gap = HOUR as u64;
    let mut p = Player::new();
    for t in steps(0, 1_000).chain(steps(gap, gap + 5_000)) {
        p.step(t, BASE + t as i64);
    }
    assert_eq!(p.starts, [(gap, BASE + AHEAD)], "media kept pace");

    let mut p = Player::new();
    for t in steps(0, 1_000) {
        p.step(t, BASE + t as i64);
    }
    for t in steps(gap, gap + 5_000) {
        p.step(t, BASE + 1_000 + (t - gap) as i64);
    }
    assert_eq!(p.starts.len(), 1, "media waited");
    assert_eq!(p.starts[0].1, BASE + AHEAD);
    assert!(p.pauses.is_empty());
}

#[test]
fn whole_segments_in_one_report_are_not_a_jump() {
    const SEGMENT: i64 = 10_000;
    let mut p = Player::new();
    p.chunk(0, None);
    p.media(0, VIDEO, BASE);
    p.media(0, AUDIO, BASE);
    let mut delivered = 0;
    for t in steps(0, 60_000) {
        if t == 0 || t == STEP || (t >= 10_000 && t % 10_000 == 0) {
            delivered += SEGMENT;
            p.chunk(t, None);
            p.media(t, AUDIO, BASE + delivered);
        }
        p.tick(t);
    }
    assert!(p.c.stats().discontinuities <= 3);
    assert_eq!(p.c.state(), State::Playing);

    let mut p = Player::new();
    p.chunk(0, Some(BASE));
    p.media(0, VIDEO, BASE);
    p.media(0, VIDEO, BASE + SEGMENT);
    for t in steps(0, 9_000) {
        p.tick(t);
    }
    assert_eq!(p.starts[0].1, BASE, "a coarse first delivery is held media");
}

#[test]
fn a_track_that_has_not_followed_a_jump_is_waited_for() {
    const LAG: u64 = 2_500;
    const LAST_OLD: u64 = 10_080;
    let mut p = Player::new();
    for t in steps(0, 30_000) {
        let old = BASE + t as i64;
        let new = t as i64;
        p.chunk(t, Some(if t < 10_000 { old } else { new }));
        p.media(t, VIDEO, if t <= LAST_OLD { old } else { new } + AHEAD);
        if t <= LAST_OLD || t >= 10_000 + LAG {
            p.media(t, AUDIO, if t <= LAST_OLD { old } else { new } + AHEAD);
        }
        p.tick(t);
    }
    assert_eq!(p.pauses.len(), 1, "{:?}", p.pauses);
    assert!(p.starts[1].0 >= 10_000 + LAG, "{:?}", p.starts);
    assert!(p.starts[1].0 <= 10_000 + LAG + 400, "{:?}", p.starts);
}

#[test]
fn a_track_that_ended_with_the_old_timeline_is_not_the_origin() {
    for new in [0, BASE + HOUR] {
        let mut p = Player::new();
        for t in steps(0, 30_000) {
            let old = BASE + t as i64;
            let media = if t < SWITCH { old } else { new + t as i64 };
            p.chunk(t, Some(media));
            let end = if t <= SWITCH + 2 * STEP { old } else { media };
            p.media(t, VIDEO, end + AHEAD);
            if t <= SWITCH + 2 * STEP {
                p.media(t, AUDIO, old);
            }
            p.tick(t);
        }
        assert_eq!(p.pauses.len(), 1, "to {new}: {:?}", p.pauses);
        assert!(p.starts[1].0 <= SWITCH + 3_200, "to {new}: {:?}", p.starts);
        let first_new = new + (SWITCH + 3 * STEP) as i64 + AHEAD;
        assert_eq!(p.starts[1].1, first_new, "to {new}");
    }
}

#[test]
fn a_step_back_inside_the_fill_keeps_the_origin() {
    let mut cfg = ControllerConfig::for_profile(Profile::Server);
    cfg.policy.initial = Duration::from_secs(3);
    let mut p = Player::with(cfg);
    for t in steps(0, 10_000) {
        let back = if t >= 2_000 { 1_500 } else { 0 };
        p.chunk(t, Some(BASE + t as i64));
        p.media(t, VIDEO, BASE + t as i64 + AHEAD - back);
        p.tick(t);
    }
    assert_eq!(p.starts, [(4_520, BASE + AHEAD)]);
}

#[test]
fn a_silent_track_rejoins_wherever_it_now_is() {
    let mut p = Player::new();
    for t in steps(0, 30_000) {
        let media = BASE + t as i64;
        p.chunk(t, Some(media));
        p.media(t, VIDEO, media + AHEAD);
        if t % 10_000 == 0 {
            let jumped = if t >= 20_000 { HOUR } else { 0 };
            p.media(t, SUBTITLE, media + AHEAD + jumped);
        }
        p.tick(t);
    }
    let after: Vec<_> = p.pauses.iter().filter(|x| x.0 >= 20_000).collect();
    assert!(after.is_empty(), "{after:?}");
}

#[test]
fn a_jump_of_one_track_while_starved_resumes_where_playback_holds() {
    let mut p = Player::new();
    for t in steps(0, 40_000) {
        if (20_000..24_000).contains(&t) {
            p.tick(t);
            continue;
        }
        let media = BASE + t as i64;
        p.chunk(t, Some(media));
        p.media(t, VIDEO, media + AHEAD);
        let off = if t >= 24_000 { HOUR } else { 0 };
        p.media(t, AUDIO, media + AHEAD + off);
        p.tick(t);
    }
    let held = BASE + 20_000 - STEP as i64 + AHEAD;
    assert_eq!(p.pauses.len(), 1, "{:?}", p.pauses);
    assert!(
        (held - 100..=held).contains(&p.starts[1].1),
        "{:?}",
        p.starts
    );
}

fn churn(ids: u64, sparse: Option<u32>, registered: Option<u32>) -> Player {
    const LIFE: u64 = 10_000;
    let mut p = Player::new();
    if let Some(r) = registered {
        p.c.register_track(r);
    }
    for t in steps(0, ids * LIFE) {
        let media = BASE + t as i64;
        p.chunk(t, Some(media));
        p.media(t, 100 + (t / LIFE) as u32, media + AHEAD);
        if let Some(s) = sparse.filter(|_| t % 25_000 == 0) {
            p.media(t, s, media + 30_000);
        }
        p.tick(t);
    }
    p
}

#[test]
fn ended_tracks_give_their_slots_back() {
    let max = ControllerConfig::for_profile(Profile::Server).max_tracks as u64;
    let few = churn(max - 2, None, None);
    let many = churn(3 * max, None, None);
    assert_eq!(many.c.state(), State::Playing);
    assert_eq!(many.pauses.len(), few.pauses.len(), "{:?}", many.pauses);
    assert_eq!(many.paused_ms, few.paused_ms);
}

#[test]
fn a_sparse_or_registered_track_keeps_its_slot() {
    let cfg = ControllerConfig::for_profile(Profile::Server).with_max_tracks(2);
    let mut p = Player::with(cfg);
    p.c.register_track(AUDIO);
    let feed = |p: &mut Player, from: u64, to: u64, id: u32| {
        for t in steps(from, to) {
            let media = BASE + t as i64;
            p.chunk(t, Some(media));
            p.media(t, id, media + AHEAD);
            p.tick(t);
        }
    };
    feed(&mut p, 0, 10_000, VIDEO);
    feed(&mut p, 10_000, 40_000, 100);
    assert_eq!(p.c.state(), State::Playing);
    assert_eq!(
        p.c.stats().limiting_track,
        Some(100),
        "the ended video gave way, the silent registered audio did not"
    );

    let cfg = ControllerConfig::for_profile(Profile::Server).with_max_tracks(2);
    let mut p = Player::with(cfg);
    for t in steps(0, 100_000) {
        let media = BASE + t as i64;
        p.chunk(t, Some(media));
        p.media(t, VIDEO, media + AHEAD);
        if t % 25_000 == 0 {
            p.media(t, SUBTITLE, media + 500);
        }
        if t > 60_000 && t < 70_000 {
            p.media(t, AUDIO, media + 100);
        }
        p.c.on_tick(at(t), None);
        p.drain(t);
        if t == 75_000 || t == 69_960 {
            assert_ne!(p.c.stats().limiting_track, Some(AUDIO), "at {t}");
        }
        if t == 75_000 {
            assert_eq!(p.c.stats().limiting_track, Some(SUBTITLE));
        }
    }
}

/// A 2.4 s stall at 30 s, its backlog in one burst, and from 40 s on no PCR.
fn pcr_stops(later_stalls: &[u64], end: u64) -> Player {
    const STALL: u64 = 2_400;
    let mut p = Player::new();
    let mut owed = Vec::new();
    for t in steps(0, end) {
        let stalled = core::iter::once(&30_000)
            .chain(later_stalls)
            .any(|s| (*s..s + STALL).contains(&t));
        owed.push(BASE + t as i64);
        if !stalled {
            for media in owed.drain(..) {
                p.chunk(t, (t < 40_000).then_some(media));
                p.media(t, VIDEO, media + AHEAD);
            }
        }
        p.tick(t);
    }
    p
}

#[test]
fn the_target_falls_after_the_pcrs_stop() {
    let p = pcr_stops(&[], 60_000);
    assert!(p.c.target() > Duration::from_secs(2), "still held");
    let p = pcr_stops(&[], 240_000);
    assert_eq!(p.c.target(), Duration::from_millis(300));
    assert_eq!(p.pauses.len(), 1, "{:?}", p.pauses);
}

#[test]
fn stalls_after_the_pcrs_stop_are_still_learnt() {
    let before = pcr_stops(&[], 242_400).c.target();
    let after = pcr_stops(&[240_000], 245_000).c.target();
    assert_eq!(before, Duration::from_millis(300));
    assert!(after > Duration::from_millis(2_400), "{after:?}");
}

#[test]
fn a_reconnect_after_the_pcrs_stopped_is_not_a_stall() {
    let mut p = pcr_stops(&[], 240_000);
    p.c.on_hint(at(250_000), Hint::Reconnected);
    for t in steps(250_000, 252_000) {
        p.chunk(t, None);
        p.media(t, VIDEO, BASE + t as i64 + AHEAD);
        p.tick(t);
    }
    assert_eq!(p.c.target(), Duration::from_millis(300));
}

#[test]
fn a_dead_source_does_not_lower_the_target() {
    let mut p = Player::new();
    for t in steps(0, 40_000) {
        if !(30_000..32_400).contains(&t) {
            p.step(t, BASE + t as i64);
        }
    }
    let held = p.c.target();
    for t in steps(40_000, 300_000) {
        p.tick(t);
    }
    assert_eq!(p.c.target(), held);
}

#[test]
fn one_corrupt_pcr_does_not_pause_held_media() {
    for by in [5_000, -5_000, HOUR, -HOUR] {
        let mut p = Player::new();
        for t in steps(0, 120_000) {
            let media = BASE + t as i64;
            let off = if t > 20_000 && t % 2_000 == 0 { by } else { 0 };
            p.chunk(t, Some(media + off));
            p.media(t, VIDEO, media + AHEAD);
            p.tick(t);
        }
        assert!(p.pauses.is_empty(), "by {by}: {:?}", p.pauses);
        assert_eq!(p.c.stats().discontinuities, 0);
        assert_eq!(p.c.target(), Duration::from_millis(300));
    }
}

#[test]
fn a_repeated_corrupt_pcr_is_not_its_own_confirmation() {
    let mut p = Player::new();
    for t in steps(0, 30_000) {
        let media = BASE + t as i64;
        let bad = t == 20_000 || t == 20_000 + STEP;
        p.chunk(t, Some(if bad { BASE + HOUR } else { media }));
        p.media(t, VIDEO, media + AHEAD);
        p.tick(t);
    }
    assert!(p.pauses.is_empty(), "{:?}", p.pauses);
}

#[test]
fn a_real_clock_jump_still_pauses_at_the_next_pcr() {
    let p = restart(BASE, 0, 0);
    assert_eq!(p.pauses, [(SWITCH + STEP, Reason::Discontinuity)]);
    assert_eq!(p.starts[1].1, AHEAD, "the first new report is the origin");
}

#[test]
fn playout_recovers_from_any_burst_of_corruption() {
    const TROUBLE_UNTIL: u64 = 60_000;
    const SETTLED: u64 = TROUBLE_UNTIL + 10_000;
    const END: u64 = SETTLED + 30_000;
    for seed in 1..=300 {
        let mut rng = Rng(seed);
        let mut base = (rng.below(WRAP_MS as u64)) as i64;
        let mut p = Player::new();
        let offset = |rng: &mut Rng| {
            let span = [2_000, 20_000, 7_200_000, 40_000_000][rng.below(4) as usize];
            rng.below(2 * span) as i64 - span as i64
        };
        for t in steps(0, END) {
            let trouble = t < TROUBLE_UNTIL;
            if trouble && rng.below(400) == 0 {
                base += offset(&mut rng);
            }
            if t == SETTLED {
                p.pauses.clear();
                p.paused_ms = 0;
            }
            let media = base + t as i64;
            let bad = trouble && rng.below(50) == 0;
            let pcr = media + if bad { offset(&mut rng) } else { 0 };
            p.chunk(t, (rng.below(3) != 0).then_some(pcr));
            for (track, lead) in [(VIDEO, AHEAD), (AUDIO, 100)] {
                let bad = trouble && rng.below(50) == 0;
                let off = if bad { offset(&mut rng) } else { 0 };
                p.media(t, track, media + lead + off);
            }
            p.tick(t);
        }
        assert_eq!(p.c.state(), State::Playing, "seed {seed}");
        assert!(p.pauses.is_empty(), "seed {seed}: {:?}", p.pauses);
        assert_eq!(p.paused_ms, 0, "seed {seed}");
        let (from, since) = p.playing_from.expect("playing");
        let playing = from + (END - since) as i64;
        let held = pos(base + END as i64);
        let behind =
            broadcast_common::clock33::pcr_signed_distance(pos(playing).ticks(), held.ticks())
                / TICKS_PER_MS;
        assert!((0..60_000).contains(&behind), "seed {seed}: {behind} ms");
    }
}
