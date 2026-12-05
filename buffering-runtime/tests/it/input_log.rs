use broadcast_common::clock33::PCR_WRAP_27MHZ;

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
use buffering_runtime::input_log::{ConfigKey, Input, InputLog, InputLogError, Reason};
use buffering_runtime::{
    BufferController, ControllerConfig, Event, Hint, PolicyConfig, StallMemorySnapshot,
};
use core::time::Duration;

const fn us(v: u64) -> Duration {
    dur(v)
}

fn t(v: u64) -> Clock27 {
    clock27(v)
}

fn every_variant() -> Vec<Input> {
    let mut v = vec![
        Input::Chunk {
            now: as_instant(us(1)),
            bytes: 1316,
            pcr: Some(t(27_000_000)),
        },
        Input::Chunk {
            now: as_instant(us(2)),
            bytes: 0,
            pcr: None,
        },
        Input::TrackMedia {
            now: as_instant(us(3)),
            track: 7,
            end: t(u64::MAX),
        },
        Input::Tick {
            now: as_instant(us(4)),
            pts: Some(t(0)),
        },
        Input::Tick {
            now: as_instant(us(5)),
            pts: None,
        },
        Input::Register {
            now: as_instant(us(6)),
            track: u32::MAX,
        },
        Input::Unregister {
            now: as_instant(us(7)),
            track: 1,
        },
    ];
    v.extend((1..).map_while(Hint::from_code).map(|hint| Input::Hint {
        now: as_instant(us(8)),
        hint,
    }));
    v
}

fn row(i: &Input) -> String {
    let mut s = String::new();
    i.write_row(&mut s).unwrap();
    s
}

#[test]
fn every_input_round_trips_through_its_row() {
    for i in every_variant() {
        let text = row(&i);
        let back = Input::parse_row(&text).unwrap();
        assert_eq!(back, i, "{text}");
        assert_eq!(row(&back), text);
    }
}

#[test]
fn rows_match_the_documented_shapes() {
    assert_eq!(
        row(&Input::Chunk {
            now: as_instant(us(9)),
            bytes: 188,
            pcr: None
        }),
        "chunk,9,188,"
    );
    assert_eq!(
        row(&Input::Tick {
            now: as_instant(us(9)),
            pts: None
        }),
        "tick,9,0,"
    );
    assert_eq!(
        row(&Input::TrackMedia {
            now: as_instant(us(9)),
            track: 2,
            end: t(5)
        }),
        "media,9,2,5"
    );
    assert_eq!(
        row(&Input::Hint {
            now: as_instant(us(9)),
            hint: Hint::Reconnected
        }),
        "hint,9,reconnected,"
    );
}

#[test]
fn a_logged_instant_truncates_to_the_microsecond_it_is_in() {
    let at = Duration::from_nanos(1_500);
    assert_eq!(
        row(&Input::Chunk {
            now: as_instant(at),
            bytes: 188,
            pcr: None
        }),
        "chunk,1,188,",
        "a logged reading is floored, never rounded up to the next microsecond"
    );
    let back = Input::parse_row("chunk,1,188,").expect("a written row parses");
    assert!(
        back.now() <= as_instant(at),
        "{:?} is not after {at:?}",
        back.now()
    );
}

#[test]
fn malformed_rows_are_typed_errors_carrying_the_line() {
    let cases: [(&str, Reason); 6] = [
        ("bogus,1,2,3", Reason::UnknownKind),
        ("chunk,x,1,", Reason::BadNumber { field: "now_us" }),
        ("chunk,1,,", Reason::MissingField { field: "bytes" }),
        ("media,1,2,zz", Reason::BadNumber { field: "end" }),
        ("hint,1,nonsense,", Reason::UnknownHint),
        (
            "tick,1,2,3",
            Reason::BadNumber {
                field: "has_position",
            },
        ),
    ];
    for (line, reason) in cases {
        let e: InputLogError = Input::parse_row(line).unwrap_err();
        assert_eq!(e.reason, reason, "{line}");
        assert_eq!(e.line, line);
        assert!(e.to_string().contains(line));
    }
}

fn custom_config() -> ControllerConfig {
    let mut c = crate::support::controller_config();
    let mut p = PolicyConfig::for_profile(broadcast_core::Profile::Server);
    p.initial = us(500_000);
    c.policy = p;
    c.track_granularity = false;
    c.track_silence_timeout = us(5_500_000);
    c
}

#[test]
fn a_log_round_trips_with_config_seed_and_inputs() {
    let log = InputLog::new(
        custom_config(),
        Some(StallMemorySnapshot::new(us(120_000), us(3_000))),
        every_variant(),
    );
    let mut text = String::new();
    log.write(&mut text).unwrap();
    assert_eq!(
        text.lines().filter(|l| l.starts_with("config,")).count(),
        ConfigKey::ALL.len()
    );
    let back = InputLog::parse(&text, crate::support::controller_config()).unwrap();
    assert_eq!(back, log);
    let mut again = String::new();
    back.write(&mut again).unwrap();
    assert_eq!(again, text);
}

/// A log written before the spans lost their `_us` suffix still replays: the
/// same field is read from its old token, so an archived log needs no edit.
#[test]
fn a_log_with_the_old_unit_suffixed_tokens_still_parses() {
    let mut c = crate::support::controller_config();
    c.policy.initial = us(1_000_000);
    let mut text = String::new();
    InputLog::new(c, None, Vec::new()).write(&mut text).unwrap();
    let renamed = text
        .replace("policy.initial,", "policy.initial_us,")
        .replace("jitter.min_window,", "jitter.min_window_us,")
        .replace(
            "policy.max_step_down_per_s,",
            "policy.max_step_down_us_per_s,",
        );
    assert_ne!(renamed, text);
    let back = InputLog::parse(&renamed, crate::support::controller_config()).unwrap();
    assert_eq!(back.config, c);
    assert_eq!(
        ConfigKey::from_name_or_legacy("policy.initial_us"),
        Some(ConfigKey::from_name("policy.initial").unwrap())
    );
}

#[test]
fn every_config_field_is_covered_by_a_key() {
    let mut c = crate::support::controller_config();
    c.jitter.min_window += us(1);
    c.jitter.interval += us(1);
    c.jitter.outlier += us(1);
    c.jitter.bucket += us(1);
    c.jitter.buckets += 1;
    c.jitter.forget_q15 += 1;
    c.jitter.quantile_permille -= 1;
    c.jitter.hold += us(1);
    c.jitter.decay += us(1);
    c.jitter.max_samples += 1;
    c.jitter.discontinuity += us(1);
    c.policy.min += us(1);
    c.policy.initial += us(1);
    c.policy.max -= us(1);
    c.policy.k1_q8 += 1;
    c.policy.margin += us(1);
    c.policy.k2_q8 += 1;
    c.policy.after_rebuffer_q8 += 1;
    c.policy.max_step_down_per_s += us(1);
    c.policy.reprime_floor += us(1);
    c.policy.reprime_hold += us(1);
    c.starve_threshold += us(1);
    c.nodata_after += us(1);
    c.track_silence_timeout += us(1);
    c.track_granularity = !c.track_granularity;
    c.granularity_hold += us(1);
    c.granularity_decay += us(1);
    c.validate().unwrap();
    let mut text = String::new();
    InputLog::new(c, None, vec![]).write(&mut text).unwrap();
    assert_eq!(
        InputLog::parse(&text, crate::support::controller_config())
            .unwrap()
            .config,
        c
    );
}

#[test]
fn a_log_without_config_rows_needs_a_caller_config() {
    let text = "kind,now_us,a,b\nchunk,10,188,\n";
    assert_eq!(
        InputLog::parse(text, crate::support::controller_config())
            .unwrap_err()
            .reason,
        Reason::NoConfig
    );
    let log = InputLog::parse_with_config(text, custom_config()).unwrap();
    assert_eq!(log.config, custom_config());
    assert_eq!(log.inputs.len(), 1);
}

#[test]
fn bad_header_and_bad_config_are_rejected() {
    assert_eq!(
        InputLog::parse("nope\n", crate::support::controller_config())
            .unwrap_err()
            .reason,
        Reason::BadHeader
    );
    let unknown = "kind,now_us,a,b\nconfig,0,no.such,1\n";
    assert_eq!(
        InputLog::parse(unknown, crate::support::controller_config())
            .unwrap_err()
            .reason,
        Reason::UnknownConfigKey
    );
    let invalid = "kind,now_us,a,b\nconfig,0,policy.min,0\n";
    assert!(matches!(
        InputLog::parse_with_config(invalid, crate::support::controller_config())
            .unwrap_err()
            .reason,
        Reason::InvalidConfig(_)
    ));
}

#[test]
fn replay_matches_driving_a_controller_directly() {
    let cfg = custom_config();
    let mut live = BufferController::new(cfg, None).unwrap();
    let mut inputs = Vec::new();
    let mut expected = Vec::new();
    let mut at = 0u64;
    let mut media = 0u64;
    live.register_track(1);
    inputs.push(Input::Register {
        now: as_instant(us(0)),
        track: 1,
    });
    for k in 0..400u64 {
        at += 20_000;
        media += 20_000 * 27;
        let step = [
            Input::Chunk {
                now: as_instant(us(at)),
                bytes: 1316,
                pcr: Some(t(media)),
            },
            Input::TrackMedia {
                now: as_instant(us(at)),
                track: 1,
                end: t(media),
            },
            Input::Tick {
                now: as_instant(us(at)),
                pts: (k > 60).then_some(t(media.saturating_sub(300_000 * 27))),
            },
        ];
        for i in step {
            i.apply(&mut live);
            while let Some(e) = live.poll_event() {
                expected.push((i.now().since_epoch(), e));
            }
            inputs.push(i);
        }
    }
    assert!(
        expected
            .iter()
            .any(|(_, e)| matches!(e, Event::StartPlaying { .. })),
        "the drive must reach a decision or the comparison is vacuous"
    );
    let mut text = String::new();
    InputLog::new(cfg, None, inputs).write(&mut text).unwrap();
    assert_eq!(
        InputLog::parse(&text, crate::support::controller_config())
            .unwrap()
            .replay()
            .unwrap(),
        expected
    );
}
