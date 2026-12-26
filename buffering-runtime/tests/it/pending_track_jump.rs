//! A jump of a timeline without PCRs while a registered sparse track keeps the
//! estimator from seeing it (#5254).
use broadcast_common::clock33::Clock27;
use broadcast_core::Profile;
use broadcast_core::stage::Instant;
use buffering_runtime::{BufferController, ControllerConfig, Event, State};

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

#[test]
fn a_track_that_keeps_alternating_does_not_put_off_the_start_for_good() {
    let r = run(40, false, |id, t| {
        let away = id == VIDEO && t / 160 % 2 == 1;
        t + if away { HOUR_MS } else { 0 }
    });
    let (at, _) = r.start_ms.expect("a start");
    assert!(at <= 6_000, "{at}");
}
