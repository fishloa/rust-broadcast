//! Re-registration and the start gate (tf-1 on tvOS, 2026-11-08,
//! `private/fixtures/logs/buffering/tf1-start-2026-11-08-*`, see its PROVENANCE.md).
//!
//! A re-registered track is a fresh registration: it holds the start until it delivers or the
//! silence rule excludes it, exactly like a track registered once. `unregister_track` releases a
//! start that was waiting on the track at the next tick, as documented. The field failure was a
//! caller that unregistered audio and ticked before registering it again (broadcast-client let a
//! transient `[video]` declaration through); the controller's start on video alone was correct
//! for the inputs it was given.
use broadcast_common::clock33::{PCR_EXT_MODULUS, PCR_WRAP_27MHZ};

fn as_instant(span: Duration) -> Instant {
    Instant::from_nanos(span.as_nanos().try_into().unwrap_or(u64::MAX))
}

/// A 27 MHz tick count as a validated clock position.
fn clock27(ticks: u64) -> Clock27 {
    Clock27::from_27mhz(ticks % PCR_WRAP_27MHZ).expect("a reduced count is on the clock")
}

const fn dur(us: u64) -> Duration {
    Duration::from_micros(us)
}
use broadcast_common::clock33::Clock27;
use broadcast_core::stage::Instant;
use buffering_runtime::input_log::{Input, InputLog};
use buffering_runtime::{BufferController, ControllerConfig, Event, PolicyConfig};
use core::time::Duration;

const VIDEO: u32 = 1;
const AUDIO: u32 = 2;
const TICKS_PER_US: u64 = 27;
const BASE: Clock27 = match Clock27::from_parts(
    (1_000_000 * TICKS_PER_US) / PCR_EXT_MODULUS,
    ((1_000_000 * TICKS_PER_US) % PCR_EXT_MODULUS) as u16,
) {
    Ok(c) => c,
    Err(_) => unreachable!(),
};
const T0: Duration = dur(50_000_000);
const CHUNK_US: Duration = dur(20_000);
const VIDEO_AHEAD_US: Duration = dur(1_000_000);
const AUDIO_FIRST_AT_US: Duration = dur(400_000);
const RUN_US: Duration = dur(2_000_000);

fn at(offset_us: u64) -> Clock27 {
    clock27(BASE.ticks() + offset_us * TICKS_PER_US)
}

const fn us(v: u64) -> Duration {
    dur(v)
}

fn controller() -> BufferController {
    let d = crate::support::controller_config();
    let mut p = PolicyConfig::for_profile(broadcast_core::Profile::Server);
    p.initial = us(500_000);
    let cfg = ControllerConfig::for_profile(broadcast_core::Profile::Headend)
        .with_jitter(d.jitter)
        .with_policy(p)
        .with_starve_threshold(d.starve_threshold)
        .with_nodata_after(d.nodata_after)
        .with_event_queue_cap(16)
        .with_max_tracks(16);
    BufferController::new(cfg, None).unwrap()
}

/// Video is ~1 s ahead from the first chunk, audio (past the join point) only from
/// `AUDIO_FIRST_AT_US`. `churn` runs once video is well ahead: `Some(false)` unregisters and
/// re-registers audio back to back, `Some(true)` ticks in between. Returns the first `Start`
/// instant (after `T0`) and its lead.
fn run(churn: Option<bool>) -> Option<(Duration, Duration)> {
    let mut c = controller();
    c.register_track(VIDEO);
    c.register_track(AUDIO);
    let mut churned = false;
    let mut t = 0u64;
    while t < RUN_US.as_micros() as u64 {
        let now = T0 + dur(t);
        c.on_chunk(as_instant(now), 1000, None);
        if t == 0 {
            c.on_track_media(as_instant(now), VIDEO, at(0));
        }
        c.on_track_media(
            as_instant(now),
            VIDEO,
            at(t + VIDEO_AHEAD_US.as_micros() as u64),
        );
        if t >= AUDIO_FIRST_AT_US.as_micros() as u64 {
            c.on_track_media(
                as_instant(now),
                AUDIO,
                at(t - AUDIO_FIRST_AT_US.as_micros() as u64 / 2),
            );
        }
        if let Some(tick_between) = churn
            && !churned
            && t >= AUDIO_FIRST_AT_US.as_micros() as u64 / 2
        {
            churned = true;
            c.unregister_track(AUDIO);
            if tick_between {
                c.on_tick(as_instant(now), None);
            }
            c.register_track(AUDIO);
        }
        c.on_tick(as_instant(now), None);
        while let Some(e) = c.poll_event() {
            if let Event::StartPlaying { lead, .. } = e {
                return Some((dur(t), lead));
            }
        }
        t += CHUNK_US.as_micros() as u64;
    }
    None
}

#[test]
fn a_re_registered_track_holds_the_start_until_it_delivers() {
    let once = run(None).expect("starts once audio delivers");
    assert!(
        once.0 >= AUDIO_FIRST_AT_US,
        "started at {}us",
        once.0.as_micros()
    );
    assert_eq!(
        run(Some(false)),
        Some(once),
        "unregister + register back to back is a fresh registration that holds like the first"
    );
}

#[test]
fn a_tick_between_unregister_and_register_releases_the_start_as_documented() {
    let (t, lead) = run(Some(true)).expect("released");
    assert!(
        t < AUDIO_FIRST_AT_US,
        "the tick in between starts on video alone, at {}us",
        t.as_micros()
    );
    assert!(lead >= VIDEO_AHEAD_US - CHUNK_US);
}

fn log(name: &str) -> Option<InputLog> {
    let path = test_fixtures::require(
        &format!("logs/buffering/tf1-start-2026-11-08-{name}-apple-tv.lb.csv"),
        "buffering-runtime reregistered_track_start",
    )?;
    let mut log = InputLog::parse(
        &std::fs::read_to_string(path).unwrap(),
        crate::support::controller_config(),
    )
    .unwrap();
    log.rebase();
    Some(log)
}

/// Index of the input whose call produced the first `StartPlaying`, and the event's lead.
fn first_start(log: &InputLog) -> (usize, Duration, Duration) {
    let mut c = log.controller().unwrap();
    for (i, input) in log.inputs.iter().enumerate() {
        input.apply(&mut c);
        while let Some(e) = c.poll_event() {
            if let Event::StartPlaying { lead, .. } = e {
                return (i, input.now().since_epoch(), lead);
            }
        }
    }
    panic!("the log never starts");
}

fn is_audio_unregister(i: &Input) -> bool {
    matches!(i, Input::Unregister { track, .. } if *track == AUDIO)
}

fn is_audio_register(i: &Input) -> bool {
    matches!(i, Input::Register { track, .. } if *track == AUDIO)
}

/// The audio unregister row and the re-register row that follows it.
fn churn_rows(log: &InputLog) -> (usize, usize) {
    let unregister = log.inputs.iter().position(is_audio_unregister).unwrap();
    let register = unregister
        + 1
        + log.inputs[unregister + 1..]
            .iter()
            .position(is_audio_register)
            .unwrap();
    (unregister, register)
}

#[test]
fn the_field_start_came_from_a_tick_while_audio_was_unregistered() {
    let Some(log) = log("fail") else {
        return;
    };
    let (unregister, register) = churn_rows(&log);
    let (start, _, lead) = first_start(&log);
    assert!(
        unregister < start && start < register,
        "Start at input {start}, audio unregistered at {unregister} and re-registered at {register}"
    );
    assert!(matches!(log.inputs[start], Input::Tick { .. }));
    assert_eq!(lead, us(1_000_000));
}

#[test]
fn without_the_churn_the_field_log_starts_only_once_audio_covers_the_lead() {
    let Some(mut log) = log("fail") else {
        return;
    };
    let (unregister, register) = churn_rows(&log);
    log.inputs.remove(register);
    log.inputs.remove(unregister);
    let first_audio = log
        .inputs
        .iter()
        .position(|i| matches!(i, Input::TrackMedia { track, .. } if *track == AUDIO))
        .unwrap();
    let (start, now, lead) = first_start(&log);
    assert!(
        start > first_audio,
        "Start at input {start} before audio's first media at {first_audio}"
    );
    let audio_end = log.inputs[..start]
        .iter()
        .filter_map(|i| match i {
            Input::TrackMedia { track, end, .. } if *track == AUDIO => Some(*end),
            _ => None,
        })
        .max()
        .unwrap();
    let origin = log
        .inputs
        .iter()
        .find_map(|i| match i {
            Input::TrackMedia { end, .. } => Some(*end),
            _ => None,
        })
        .unwrap();
    assert!(
        lead.as_micros() as u64 * TICKS_PER_US <= audio_end.ticks() - origin.ticks(),
        "lead {}us is not covered by audio, which ends {}us past the origin",
        lead.as_micros(),
        (audio_end.ticks() - origin.ticks()) / TICKS_PER_US
    );
    assert_eq!((now, lead), (us(681_132), us(687_995)));
}

#[test]
fn the_pass_log_is_unchanged() {
    let Some(log) = log("pass") else {
        return;
    };
    let (_, now, lead) = first_start(&log);
    assert_eq!((now, lead), (us(1_734_275), us(543_995)));
}
