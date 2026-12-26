//! Stale, corrupt and stopped clocks (#5215), closed loop: an obedient renderer
//! on 40 ms chunks, media ends 740 ms ahead of the PCR. For every rule there is
//! the input it repairs and the input that would make it wrong.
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

/// `count` media ends off by `by` from the report at `when` on.
fn bad_ends(when: u64, count: u64, by: i64) -> Player {
    let mut p = Player::new();
    for t in steps(0, 60_000) {
        let media = BASE + t as i64;
        p.chunk(t, Some(media));
        let bad = (when..when + count * STEP).contains(&t);
        p.media(t, VIDEO, media + AHEAD + if bad { by } else { 0 });
        p.tick(t);
    }
    p
}

#[test]
fn corrupt_first_ends_are_not_the_origin() {
    for by in [HOUR, -HOUR, 60_000, -60_000] {
        for count in [1, 3, 10] {
            let lost = count * STEP;
            let p = bad_ends(0, count, by);
            assert_eq!(p.started_at(), [START_FILL + lost], "{count} off by {by}");
            let from = BASE + lost as i64 + AHEAD;
            assert_eq!(p.starts[0].1, from, "{count} off by {by}");
            assert!(p.pauses.is_empty(), "{count} off by {by}: {:?}", p.pauses);
        }
    }
}

#[test]
fn a_stray_end_far_behind_playback_resumes_where_playback_was() {
    for by in [HOUR, -HOUR, 60_000, -60_000] {
        let p = bad_ends(20_000, 1, by);
        if by > 0 {
            assert!(p.pauses.is_empty(), "{by}: {:?}", p.pauses);
            continue;
        }
        assert_eq!(p.pauses, [(20_000, Reason::DataArriving)], "{by}");
        let (resumed, from) = p.starts[1];
        assert!(resumed <= 20_400, "{by}: {resumed}");
        assert_eq!(from, BASE + AHEAD + 20_000 - START_FILL as i64, "{by}");
    }
}

#[test]
fn a_track_that_jumps_back_for_good_is_followed() {
    let p = bad_ends(20_000, u64::from(u16::MAX), -HOUR);
    assert_eq!(p.pauses.len(), 1, "{:?}", p.pauses);
    assert_eq!(p.starts[1].1, BASE + 20_000 + AHEAD - HOUR);
}

#[test]
fn an_overrun_resumes_at_the_position_it_held() {
    const OVERRUN: u64 = 400;
    let mut p = Player::new();
    for t in steps(0, 10_000) {
        p.step(t, BASE + t as i64);
    }
    let end = BASE + 10_000 - STEP as i64 + AHEAD;
    let (from, since) = p.playing_from.expect("playing");
    let late = since + (end - from) as u64 + OVERRUN;
    p.tick(late);
    assert_eq!(p.pauses.len(), 1);
    for t in steps(late, late + 5_000) {
        p.step(t, BASE + 10_000 + (t - late) as i64);
    }
    assert_eq!(p.starts[1].1, end);
}

#[test]
fn media_before_the_first_pcr_of_a_new_timeline_is_its_origin() {
    let mut p = Player::new();
    for t in steps(0, 30_000) {
        let new = t >= 20_000;
        if t == 20_000 {
            p.c.on_hint(at(t), Hint::PcrDiscontinuity);
            p.drain(t);
        }
        let media = if new { t as i64 } else { BASE + t as i64 };
        let has_pcr = !(20_000..20_200).contains(&t);
        p.chunk(t, has_pcr.then_some(media));
        p.media(t, VIDEO, media + AHEAD);
        p.tick(t);
    }
    assert_eq!(p.starts[1].1, 20_000 + AHEAD);
}

#[test]
fn an_unregistered_track_leaves_the_origin_it_set() {
    let mut p = Player::new();
    for t in steps(0, 5_000) {
        let media = BASE + t as i64;
        p.chunk(t, Some(media));
        p.media(t, VIDEO, media + AHEAD);
        if t == 0 {
            p.media(t, AUDIO, media);
        }
        if t == 200 {
            p.c.unregister_track(AUDIO);
        }
        p.tick(t);
    }
    assert_eq!(p.starts[0].1, BASE);
}

#[test]
fn an_end_that_alternates_goes_back_to_playback_once() {
    let mut p = Player::new();
    for t in steps(0, 60_000) {
        let media = BASE + t as i64;
        p.chunk(t, Some(media));
        let bad = (20_000..40_000).contains(&t) && t % 400 < 200;
        p.media(t, VIDEO, media + AHEAD - if bad { HOUR } else { 0 });
        p.tick(t);
    }
    assert_eq!(p.pauses.len(), 2, "{:?}", p.pauses);
}

const VIDEO_PERIOD: u64 = 40;
const FINE: u64 = 8;
const AUDIO_PES: u64 = 192;

/// Two tracks on 8 ms chunks. Delivered in whole segments of `segment` ms
/// (0: as it comes), a PCR every `pcr` ms (0: none).
#[derive(Clone, Copy)]
struct Source {
    pcr: u64,
    segment: u64,
    audio_period: u64,
    /// The source starts over after this long.
    looped: u64,
    end: u64,
    /// At this instant the timeline moves by this much.
    jump: (u64, i64),
    /// No PCR from here on.
    pcr_until: u64,
    /// This track sends that many PES of a timeline this far off, from here on.
    stale: Option<(u32, u64, u64, i64)>,
}

impl Default for Source {
    fn default() -> Self {
        Self {
            pcr: 40,
            segment: 0,
            audio_period: 24,
            looped: u64::MAX,
            end: 100_000,
            jump: (u64::MAX, 0),
            pcr_until: u64::MAX,
            stale: None,
        }
    }
}

impl Source {
    fn play(self) -> Player {
        let mut p = Player::new();
        let mut waiting: Vec<(u64, u64)> = Vec::new();
        let mut stale_left = self.stale.map_or(0, |s| s.2);
        for t in (0..self.end).step_by(FINE as usize) {
            let due = match t.checked_div(self.segment) {
                Some(n) => (n + 1) * self.segment,
                None => t,
            };
            waiting.push((due, t));
            let ready = waiting.iter().take_while(|w| w.0 <= t).count();
            for (_, m) in waiting.drain(..ready).collect::<Vec<_>>() {
                let off = if m >= self.jump.0 { self.jump.1 } else { 0 };
                let at = m % self.looped;
                let media = BASE + at as i64 + off;
                let has_pcr = self.pcr > 0 && at.is_multiple_of(self.pcr) && m < self.pcr_until;
                p.chunk(t, has_pcr.then_some(media));
                for (track, period, ahead) in [
                    (VIDEO, VIDEO_PERIOD, AHEAD),
                    (AUDIO, self.audio_period, 500),
                ] {
                    if !at.is_multiple_of(period) {
                        continue;
                    }
                    let mut end = media + ahead;
                    if let Some((_, _, _, by)) = self
                        .stale
                        .filter(|s| s.0 == track && m >= s.1 && stale_left > 0)
                    {
                        stale_left -= 1;
                        end += by;
                    }
                    p.media(t, track, end);
                }
            }
            if t % STEP == 0 {
                p.tick(t);
            }
        }
        p
    }
}

/// Where playback is at the end, relative to the newest media.
fn behind_live(p: &Player, s: Source) -> i64 {
    let (from, since) = p.playing_from.expect("playing");
    let live = BASE + s.end as i64 + if s.end >= s.jump.0 { s.jump.1 } else { 0 };
    live - (from + (s.end - since) as i64)
}

#[test]
fn a_step_back_of_seconds_resumes_on_the_new_media() {
    for segment in [0, 2_000, 4_000, 6_000] {
        for pcr in [0, 40, 104] {
            for by in [-1_200, -1_504, -2_000, -3_000, -5_000, 5_000, 20_000] {
                for phase in 0..3 {
                    let at = 18_000 + phase * 776;
                    let source = Source {
                        pcr,
                        segment,
                        jump: (at, by),
                        end: 36_000,
                        ..Source::default()
                    };
                    let p = source.play();
                    let case = format!("{by} ms at {at}, segment {segment}, PCR {pcr}");
                    let new = BASE + at as i64 + by;
                    let after = p.starts.iter().filter(|x| x.0 >= at);
                    for (t, from) in after {
                        assert!(*from >= new - 1_000, "{case}: {} ms at {t}", from - new);
                    }
                    let behind = behind_live(&p, source);
                    let limit = 4_000 + 2 * segment as i64;
                    assert!(behind < limit, "{case}: {behind} ms behind");
                }
            }
        }
    }
}

#[test]
fn a_run_of_stale_pes_in_the_first_fill_leaves_playout_on_held_media() {
    for by in [-HOUR, HOUR] {
        for count in [1, 2, 3, 4, 6, 10, 20] {
            for track in [VIDEO, AUDIO] {
                for from in (0..1_000).step_by(208) {
                    let only_stale = from == 0 && count * AUDIO_PES > START_FILL;
                    if only_stale && track == AUDIO {
                        continue;
                    }
                    let source = Source {
                        end: 12_000,
                        audio_period: AUDIO_PES,
                        stale: Some((track, from, count, by)),
                        ..Source::default()
                    };
                    let p = source.play();
                    let case = format!("{count} PES by {by} on {track} from {from}");
                    assert_eq!(p.c.state(), State::Playing, "{case}");
                    let behind = behind_live(&p, source);
                    assert!((-1_000..5_000).contains(&behind), "{case}: {behind} ms");
                }
            }
        }
    }
}

#[test]
fn a_clock_jump_is_acted_on_without_another_pcr() {
    for by in [HOUR, -HOUR] {
        for more in [8, 40, 104] {
            let source = Source {
                jump: (20_000, by),
                pcr_until: 20_000 + more,
                ..Source::default()
            };
            let p = source.play();
            let case = format!("{by} ms, PCRs for {more} ms more");
            assert_eq!(p.pauses, [(20_000, Reason::Discontinuity)], "{case}");
            assert!(p.starts[1].0 <= 20_600, "{case}: {:?}", p.starts);
            assert!(behind_live(&p, source) < 4_000, "{case}");
        }
    }
    for pcr in [504, 2_000, 6_000] {
        let source = Source {
            pcr,
            jump: (24_000, HOUR),
            ..Source::default()
        };
        let p = source.play();
        assert_eq!(
            p.pauses[0].0.div_ceil(pcr) * pcr,
            24_000_u64.div_ceil(pcr) * pcr
        );
        assert!(behind_live(&p, source) < 4_000, "PCR every {pcr} ms");
    }
}

#[test]
fn a_looped_source_charges_no_stall() {
    for pcr in [40, 104] {
        let p = Source {
            pcr,
            looped: 3_000,
            end: 45_000,
            ..Source::default()
        }
        .play();
        assert!(p.pauses.len() >= 10, "{:?}", p.pauses);
        let charged = p.pauses.iter().any(|x| x.1 != Reason::Discontinuity);
        assert!(!charged, "PCR {pcr}: {:?}", p.pauses);
        assert_eq!(p.c.target(), Duration::from_millis(300), "PCR {pcr}");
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
