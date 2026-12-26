//! A jump of a timeline without PCRs while a registered sparse track keeps the
//! estimator from seeing it (#5254).
use broadcast_common::clock33::Clock27;
use broadcast_core::Profile;
use broadcast_core::stage::Instant;
use buffering_runtime::{BufferController, ControllerConfig, Event, Reason, State};

const TICKS_PER_MS: u64 = 27_000;
const BASE_MS: i64 = 7_200_000;
const HOUR_MS: i64 = 3_600_000;
const VIDEO: u32 = 1;
const AUDIO: u32 = 2;
const SUBTITLES: u32 = 3;

fn pos(ms: i64) -> Clock27 {
    Clock27::from_27mhz(ms.unsigned_abs() * TICKS_PER_MS).expect("on the clock")
}

struct Run {
    /// When playback started, and where against the timeline of the media.
    start_ms: Option<(i64, i64)>,
    discontinuities: u32,
    state: State,
}

/// 20 s of a stream without PCRs, reads of `read` ms; `end` moves the end of a
/// track at a time. The subtitles report once, at the start, if at all.
fn run(read: i64, subtitles: bool, end: impl Fn(u32, i64) -> i64) -> Run {
    let mut c = BufferController::new(ControllerConfig::for_profile(Profile::Server), None)
        .expect("a valid configuration");
    for track in [VIDEO, AUDIO, SUBTITLES] {
        c.register_track(track);
    }
    let mut start_ms = None;
    for now in (0..20_000i64).step_by(40) {
        let at = Instant::from_millis(now.unsigned_abs());
        if now % read == 0 {
            c.on_chunk(at, 1316, None);
            for media in ((now - read + 40).max(0)..=now).step_by(40) {
                c.on_track_media(at, VIDEO, pos(BASE_MS + 700 + end(VIDEO, media)));
                c.on_track_media(at, AUDIO, pos(BASE_MS + 500 + end(AUDIO, media)));
            }
            if subtitles && now == 0 {
                c.on_track_media(at, SUBTITLES, pos(BASE_MS + 900));
            }
        }
        c.on_tick(at, None);
        while let Some(event) = c.poll_event() {
            if let Event::StartPlaying { media_27mhz, .. } = event {
                let media = i64::try_from(media_27mhz.ticks() / TICKS_PER_MS).expect("fits");
                start_ms = Some((now, media - BASE_MS));
            }
        }
    }
    Run {
        start_ms,
        discontinuities: c.stats().discontinuities,
        state: c.state(),
    }
}

#[test]
fn a_jump_behind_a_pending_track_starts_on_the_new_timeline() {
    for subtitles in [false, true] {
        for by in [HOUR_MS, -HOUR_MS, 60_000, -60_000] {
            for jump in [400, 1_000, 1_600] {
                let r = run(40, subtitles, |_, t| t + if t >= jump { by } else { 0 });
                let what = format!("subtitles {subtitles}, {by} ms at {jump} ms");
                println!("{what}: {:?}", r.start_ms);
                assert_eq!(r.state, State::Playing, "{what}");
                let (at, media) = r.start_ms.expect("a start");
                assert!(at <= 6_000, "{what}: {at}");
                assert!((media - by - jump).abs() <= 1_000, "{what}: {media}");
            }
        }
    }
}

#[test]
fn a_stray_end_behind_a_pending_track_does_not_put_off_the_start() {
    let clean = run(40, false, |_, t| t).start_ms.expect("a start");
    for track in [VIDEO, AUDIO] {
        for by in [HOUR_MS, -HOUR_MS] {
            let r = run(40, false, |id, t| {
                t + if id == track && t == 800 { by } else { 0 }
            });
            let start = r.start_ms.expect("a start");
            println!("track {track}, {by} ms: {start:?}, clean {clean:?}");
            assert!((start.0 - clean.0).abs() <= 80, "{start:?} {clean:?}");
            assert!((start.1 - clean.1).abs() <= 1_000, "{start:?} {clean:?}");
        }
    }
}

#[test]
fn steps_of_a_sparse_track_in_a_burst_are_no_jump() {
    let sparse = |id, t| if id == AUDIO { t - t % 2_000 } else { t };
    let r = run(4_000, false, sparse);
    assert_eq!(r.discontinuities, 0);
    assert!(r.start_ms.is_some());
}

/// `secs` s of a stream without PCRs whose tracks are all registered, a report
/// of each every 40 ms; `end` gives the end of a track in ms, if it reports.
/// Returns the ms not played, or played away from the end of every track, and
/// the state at the end.
fn unplayed(secs: i64, end: impl Fn(u32, i64) -> Option<i64>) -> (i64, State) {
    let mut c = BufferController::new(ControllerConfig::for_profile(Profile::Server), None)
        .expect("a valid configuration");
    for track in [VIDEO, AUDIO, SUBTITLES] {
        c.register_track(track);
    }
    let mut playing: Option<(i64, i64)> = None;
    let mut unplayed = 0;
    let mut ends = [None; 4];
    for now in (0..secs * 1_000).step_by(40) {
        let at = Instant::from_millis(now.unsigned_abs());
        c.on_chunk(at, 1316, None);
        for track in [VIDEO, AUDIO, SUBTITLES] {
            if let Some(end) = end(track, now) {
                ends[track as usize] = Some(BASE_MS + end);
                c.on_track_media(at, track, pos(BASE_MS + end));
            }
        }
        c.on_tick(at, playing.map(|(from, since)| pos(from + now - since)));
        while let Some(event) = c.poll_event() {
            match event {
                Event::StartPlaying { media_27mhz, .. } | Event::Resume { media_27mhz, .. } => {
                    let media = i64::try_from(media_27mhz.ticks() / TICKS_PER_MS).expect("fits");
                    playing = Some((media, now));
                }
                Event::Pause { .. } => playing = None,
                _ => {}
            }
        }
        let right = playing.is_some_and(|(from, since)| {
            let position = from + now - since;
            ends.iter().flatten().any(|e| (e - position).abs() < 5_000)
        });
        unplayed += if right { 0 } else { 40 };
    }
    (unplayed, c.state())
}

/// `away` in every second group of `group` ms from `from` to `to`.
fn alternating(t: i64, [from, to]: [i64; 2], group: i64, away: i64) -> i64 {
    let odd = (from..to).contains(&t) && (t - from) / group % 2 == 0;
    if odd { away } else { 0 }
}

#[test]
fn video_that_steps_between_timelines_plays_on_after_it() {
    for away in [HOUR_MS, -HOUR_MS, 60_000] {
        for steps in 1..12 {
            let to = 40_000 + steps * 320;
            let (unplayed, state) = unplayed(90, |track, t| match track {
                VIDEO => Some(700 + t + alternating(t, [40_000, to], 160, away)),
                AUDIO => (t < 20_000).then_some(500 + t),
                _ => None,
            });
            println!("{away} ms, {steps} times: {unplayed} ms not played");
            assert_eq!(state, State::Playing, "{away} {steps}");
            assert!(unplayed <= 13_000, "{away} {steps}: {unplayed}");
        }
    }
}

#[test]
fn a_track_that_alternates_beside_a_steady_one_does_not_put_off_the_start() {
    for track in [VIDEO, AUDIO] {
        let (unplayed, state) = unplayed(40, |id, t| {
            let away = alternating(t, [160, 20_000], 160, HOUR_MS);
            (id != SUBTITLES).then_some(600 + t + if id == track { away } else { 0 })
        });
        println!("track {track}: {unplayed} ms not played");
        assert_eq!(state, State::Playing);
        assert!(unplayed <= 21_000, "{track}: {unplayed}");
    }
}

#[test]
fn a_jump_while_playing_with_a_silent_subtitle_track_is_followed() {
    for by in [HOUR_MS, -HOUR_MS] {
        let (unplayed, state) = unplayed(30, |track, t| match track {
            SUBTITLES => (t == 0).then_some(6_000),
            _ => Some(600 + t + if t >= 2_520 { by } else { 0 }),
        });
        println!("{by} ms: {unplayed} ms not played");
        assert_eq!(state, State::Playing);
        assert!(unplayed <= 6_000, "{by}: {unplayed}");
    }
}

#[test]
fn a_jump_of_the_video_waits_for_audio_known_by_one_step() {
    let (unplayed, state) = unplayed(40, |track, t| match track {
        VIDEO => Some(700 + t + if t >= 1_480 { 33_000 } else { 0 }),
        AUDIO => (t % 760 == 0).then_some(500 + t + if t >= 2_280 { 33_000 } else { 0 }),
        _ => None,
    });
    assert_eq!(state, State::Playing);
    assert!(unplayed <= 7_000, "{unplayed}");
}

#[test]
fn audio_that_alternates_while_playing_does_not_take_playback_away() {
    let (unplayed, state) = unplayed(100, |track, t| {
        let jumped = if t >= 160 { 2_180 } else { 0 };
        let away = alternating(t, [48_160, 57_000], 400, -HOUR_MS);
        match track {
            VIDEO => Some(700 + t + jumped),
            AUDIO => (t % 200 == 0).then_some(500 + t + jumped + away),
            _ => None,
        }
    });
    println!("{unplayed} ms not played");
    assert_eq!(state, State::Playing);
    assert!(unplayed <= 16_000, "{unplayed}");
}

#[test]
fn a_jump_after_a_stall_is_followed_while_a_new_track_is_waited_for() {
    let mut c = BufferController::new(ControllerConfig::for_profile(Profile::Server), None)
        .expect("a valid configuration");
    c.register_track(VIDEO);
    let mut playing: Option<(i64, i64)> = None;
    let mut resumed = None;
    for now in (0..20_000i64).step_by(40) {
        let at = Instant::from_millis(now.unsigned_abs());
        if !(8_000..12_000).contains(&now) {
            let by = if now >= 12_000 { HOUR_MS } else { 0 };
            c.on_chunk(at, 1316, None);
            c.on_track_media(at, VIDEO, pos(BASE_MS + 700 + now + by));
            if now == 12_000 {
                assert_eq!(c.state(), State::Buffering);
                assert_eq!(c.stats().reason, Reason::Discontinuity);
            }
        }
        c.on_tick(at, playing.map(|(from, since)| pos(from + now - since)));
        if now == 11_000 {
            assert_eq!(c.state(), State::Starved);
            c.register_track(AUDIO);
        }
        while let Some(event) = c.poll_event() {
            match event {
                Event::StartPlaying { media_27mhz, .. } | Event::Resume { media_27mhz, .. } => {
                    let media = i64::try_from(media_27mhz.ticks() / TICKS_PER_MS).expect("fits");
                    playing = Some((media, now));
                    resumed = Some(media - BASE_MS - HOUR_MS);
                }
                Event::Pause { .. } => playing = None,
                _ => {}
            }
        }
    }
    assert_eq!(resumed, Some(12_700));
}

#[test]
fn after_a_jump_the_dense_track_that_made_it_is_followed() {
    let (unplayed, state) = unplayed(100, |track, t| {
        let by = if t >= 800 { HOUR_MS } else { 0 };
        let reordered = [0, 3_000, 0, -2_000, -1_000][(t / 1_000 % 5) as usize];
        match track {
            VIDEO => (t % 1_000 == 0).then_some(4_000 + t + by + reordered),
            AUDIO => Some(500 + t + by),
            _ => None,
        }
    });
    println!("{unplayed} ms not played");
    assert_eq!(state, State::Playing);
    assert!(unplayed <= 12_000, "{unplayed}");
}

#[test]
fn audio_that_comes_back_once_resumes_where_playback_was() {
    let of = |away: i64| {
        unplayed(60, |track, t| match track {
            VIDEO => Some(700 + t),
            AUDIO => Some(500 + t + alternating(t, [30_000, 30_400], 400, away)),
            _ => None,
        })
        .0
    };
    let clean = of(0);
    for away in [-HOUR_MS, -60_000] {
        let unplayed = of(away);
        println!("{away} ms: {unplayed} ms not played, {clean} without");
        assert!(unplayed <= clean + 400, "{away}: {unplayed}, {clean}");
    }
}
