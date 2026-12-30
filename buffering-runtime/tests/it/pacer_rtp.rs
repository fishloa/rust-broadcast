//! Scenario tests for the RTP send pacer and the shared media-clock core,
//! against the public API only. Every item of the review of the first attempt
//! (branch `pl/rtpp`, `rtpp-review1.md`) is a named test here.

use core::time::Duration;

use broadcast_core::Profile;
use broadcast_core::stage::Instant;
use broadcast_core::timescale::Timescale;
use buffering_runtime::pacer::{
    PacerClock, PacerConfig, PacerCore, PacerEvent, Reading, ReanchorCause, RtpPacingEvent,
    RtpSendError, RtpSendPacer, RtpSpreadConfig,
};

const CLOCK_RATE: u32 = 90_000;
const RATE: Timescale = broadcast_core::timescale!(90_000);

fn timescale(hz: u32) -> Timescale {
    Timescale::new(hz).unwrap()
}
const NS_PER_MS: i128 = 1_000_000;
const NS_PER_S: i128 = 1_000_000_000;

fn cfg() -> PacerConfig {
    PacerConfig::for_profile(Profile::Server)
}

fn spread() -> RtpSpreadConfig {
    RtpSpreadConfig::for_profile(Profile::Server)
}

fn ms(value: u64) -> Duration {
    Duration::from_millis(value)
}

fn ns_ms(value: u64) -> i128 {
    i128::from(value) * NS_PER_MS
}

fn instant(ns: i128) -> Instant {
    Instant::from_nanos(u64::try_from(ns).unwrap())
}

fn plus(base: Instant, ns: i128) -> Instant {
    let value = i128::from(base.as_nanos()) + ns;
    instant(value)
}

fn ns_of(span: Duration) -> i128 {
    i128::try_from(span.as_nanos()).unwrap()
}

fn frame(count: usize, tag: u32) -> Vec<u32> {
    (0..count)
        .map(|index| u32::try_from(index).unwrap() + tag * 1_000)
        .collect()
}

/// The RTP preset at the live edge (no latency budget), so a frame's due
/// time stays `anchor + DTS` for the schedule these tests check; the budget
/// has its own tests in `pacer_latency`.
fn rtp_pacer() -> RtpSendPacer<u32> {
    RtpSendPacer::<u32>::new(live_edge_cfg(), spread(), RATE).unwrap()
}

fn live_edge_cfg() -> PacerConfig {
    rtp_cfg().with_latency_budget(Duration::ZERO).unwrap()
}

fn hold(at: Instant, now: Instant) -> i128 {
    i128::from(at.as_nanos()) - i128::from(now.as_nanos())
}

fn is_reanchor(event: &RtpPacingEvent) -> bool {
    matches!(event, RtpPacingEvent::Core(PacerEvent::Reanchored(_)))
}

fn ticks_at(step: i128, fps: u32) -> u32 {
    u32::try_from(step * i128::from(CLOCK_RATE) / i128::from(fps)).unwrap()
}

struct SplitMix(u64);

impl SplitMix {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    fn range(&mut self, lo: i128, hi: i128) -> i128 {
        lo + i128::from(self.next() % u64::try_from(hi - lo + 1).unwrap())
    }
}

#[test]
fn every_profile_has_the_same_rtp_preset() {
    for profile in Profile::ALL {
        let config = RtpSpreadConfig::for_profile(profile);
        config.validate().unwrap();
        assert_eq!(config, RtpSpreadConfig::for_profile(Profile::Server));
    }
}

#[test]
fn the_rtp_core_preset_shortens_the_drift_window_and_adds_a_latency_budget() {
    for profile in Profile::ALL {
        let rtp = PacerConfig::for_rtp_profile(profile);
        rtp.validate_for_clock(PacerClock::rtp(RATE)).unwrap();
        assert_eq!(
            rtp.drift_rebase_interval,
            buffering_runtime::pacer::RTP_DRIFT_REBASE_INTERVAL
        );
        assert_eq!(rtp.drift_rebase_interval, Duration::from_secs(2));
        assert_eq!(
            rtp.latency_budget,
            buffering_runtime::pacer::RTP_LATENCY_BUDGET
        );
        assert_eq!(rtp.latency_budget, Duration::from_millis(500));
        assert_eq!(rtp.latency_decay_windows, 15);
        assert_eq!(
            rtp.with_drift_rebase_interval(cfg().drift_rebase_interval)
                .unwrap()
                .with_latency_budget(Duration::ZERO)
                .unwrap(),
            cfg()
        );
    }
}

#[test]
fn rtp_config_rejects_invalid_values() {
    assert!(spread().with_spread(0, 0).is_err());
    assert!(spread().with_spread(3, 2).is_err());
    assert!(spread().with_spread(1, 2).is_ok());
    assert!(spread().with_max_hold(Duration::ZERO).is_err());
    assert!(spread().with_max_burst_packets(0).is_err());
    assert!(spread().with_late_threshold(Duration::ZERO).is_err());
    assert!(spread().with_initial_interval(Duration::ZERO).is_err());
    assert!(spread().with_spread(4, 3).is_err());
    assert!(cfg().with_behind_threshold(Duration::ZERO).is_err());
    assert!(spread().with_max_hold(Duration::ZERO).is_err());
    assert!(spread().with_max_burst_packets(0).is_err());
    assert!(spread().with_late_threshold(Duration::ZERO).is_err());
}

#[test]
fn the_core_paces_pcr_and_rtp_readings_alike() {
    let start = instant(1_000 * NS_PER_MS);
    let config = cfg()
        .with_max_anchor_offset(Duration::from_millis(1_500))
        .unwrap();

    let mut pcr = PacerCore::new(config, PacerClock::PCR).unwrap();
    let first = pcr
        .observe(Reading::pcr(
            broadcast_common::clock33::Clock27::from_27mhz_wrapping(0),
            start,
        ))
        .unwrap();
    assert_eq!(first.at(), Some(start));
    assert_eq!(first.event(), Some(PacerEvent::Anchored));
    let ahead = pcr
        .observe(Reading::pcr(
            broadcast_common::clock33::Clock27::from_27mhz_wrapping(40 * 27_000),
            start,
        ))
        .unwrap();
    assert_eq!(ahead.at(), Some(instant(1_040 * NS_PER_MS)));
    let plain = pcr
        .observe(Reading::at(instant(1_010 * NS_PER_MS)))
        .unwrap();
    assert_eq!(plain.at(), Some(instant(1_040 * NS_PER_MS)));
    assert_eq!(plain.event(), None);

    let mut rtp = PacerCore::new(config, PacerClock::rtp(RATE)).unwrap();
    let first = rtp.observe(Reading::rtp(0, RATE, start)).unwrap();
    assert_eq!(first.at(), Some(start));
    assert_eq!(first.event(), Some(PacerEvent::Anchored));
    let ahead = rtp.observe(Reading::rtp(3_600, RATE, start)).unwrap();
    assert_eq!(ahead.at(), Some(instant(1_040 * NS_PER_MS)));
    let plain = rtp
        .observe(Reading::at(instant(1_010 * NS_PER_MS)))
        .unwrap();
    assert_eq!(plain.at(), Some(instant(1_040 * NS_PER_MS)));
    assert_eq!(rtp.stats().behind, 0);
    assert_eq!(rtp.stats().paced, 3);
    assert_eq!(rtp.stats().reanchors, 0);

    rtp.on_discontinuity();
    let again = rtp
        .observe(Reading::rtp(40_000, RATE, instant(2_000 * NS_PER_MS)))
        .unwrap();
    assert_eq!(again.event(), Some(PacerEvent::Anchored));
    assert_eq!(rtp.stats().anchor, instant(2_000 * NS_PER_MS));
    assert_eq!(rtp.stats().reanchors, 0);

    assert_eq!(Reading::rtp(7, RATE, start).rtp_reading(), Some((7, RATE)));
    assert_eq!(Reading::at(start).rtp_reading(), None);
    assert!(
        Reading::pcr(
            broadcast_common::clock33::Clock27::from_27mhz_wrapping(0),
            start
        )
        .pcr_reading()
        .is_some()
    );
}

#[test]
fn a_clock_step_in_either_direction_reanchors_across_the_wrap() {
    for step in [500_000i64, -500_000] {
        let mut pacer = PacerCore::new(
            cfg()
                .with_max_anchor_offset(Duration::from_secs(300))
                .unwrap(),
            PacerClock::rtp(RATE),
        )
        .unwrap();
        let start = instant(1_000 * NS_PER_MS);
        let near_wrap = 0xFFFF_F000u32;
        let _ = pacer.observe(Reading::rtp(near_wrap, RATE, start)).unwrap();
        let next = near_wrap.wrapping_add_signed(i32::try_from(step).unwrap());
        let now = instant(1_040 * NS_PER_MS);
        let release = pacer.observe(Reading::rtp(next, RATE, now)).unwrap();
        assert!(
            matches!(
                release.event(),
                Some(PacerEvent::Reanchored(ReanchorCause::RtpStep {
                    clock_rate: CLOCK_RATE,
                    ..
                }))
            ),
            "{step}: {:?}",
            release.event()
        );
        assert_eq!(release.at(), Some(now));
        assert_eq!(pacer.stats().reanchors, 1);
        assert_ne!(near_wrap, next);
    }

    let mut pacer = RtpSendPacer::<u32>::new(
        cfg()
            .with_max_anchor_offset(Duration::from_secs(300))
            .unwrap(),
        spread(),
        RATE,
    )
    .unwrap();
    let start = instant(1_000 * NS_PER_MS);
    let near_wrap = 0xFFFF_F000u32;
    pacer.push_frame(frame(2, 0), near_wrap, start).unwrap();
    let _ = pacer.poll(start);
    let now = instant(1_010 * NS_PER_MS);
    pacer
        .push_frame(frame(2, 1), near_wrap.wrapping_add(4_500_000), now)
        .unwrap();
    let events = pacer.take_events();
    assert!(events.iter().any(is_reanchor), "{events:?}");
    let tail = plus(start, ns_of(ms(40)));
    assert_eq!(
        pacer.poll(tail),
        Some(1),
        "the first frame's tail keeps its due time"
    );
    assert_eq!(
        pacer.next_deadline(),
        Some(tail),
        "the re-anchored frame starts after the previous frame's last packet"
    );
}

#[test]
fn the_interval_is_learned_from_consecutive_send_clock_deltas() {
    let mut pacer = rtp_pacer();
    let start = instant(10_000 * NS_PER_MS);
    assert_eq!(pacer.interval(), ms(40));
    pacer.push_frame(frame(5, 0), 0, start).unwrap();
    let step = ms(40) / 4;
    for ordinal in 0..5u32 {
        let due = plus(start, ns_of(step) * i128::from(ordinal));
        assert_eq!(pacer.next_deadline(), Some(due), "packet {ordinal}");
        assert!(pacer.poll(due).is_some());
        assert_eq!(pacer.poll(due), None, "one packet per call");
    }
    assert_eq!(pacer.next_deadline(), None);

    pacer
        .push_frame(frame(3, 1), 4_500, instant(50_000 * NS_PER_MS))
        .unwrap();
    assert_eq!(pacer.interval(), ms(50));
    pacer
        .push_frame(frame(3, 2), 9_000, instant(100_000 * NS_PER_MS))
        .unwrap();
    assert_eq!(pacer.interval(), ms(50));
}

#[test]
fn a_successor_respreads_only_the_unreleased_packets_and_never_early() {
    // The first frame starts on the initial 40 ms interval. Its successor
    // arrives mid-frame with a 50 ms delta: the four packets already sent
    // stay where they left, and the other six are re-spread from their place
    // on the exact 50 ms line to the successor's due time, so none leaves
    // before that place.
    let mut pacer = rtp_pacer();
    let start = instant(10_000 * NS_PER_MS);
    pacer.push_frame(frame(10, 0), 0, start).unwrap();
    let step = ns_of(ms(40)) / 9;
    for ordinal in 0..=3 {
        assert_eq!(
            pacer.poll(plus(start, step * ordinal)),
            Some(u32::try_from(ordinal).unwrap())
        );
    }
    let arrive = plus(start, step * 4);
    pacer.push_frame(frame(4, 1), 4_500, arrive).unwrap();
    assert_eq!(pacer.interval(), ms(50));
    let place = plus(start, ns_of(ms(50)) / 9 * 4);
    let end = plus(start, ns_of(ms(50)));
    let respread = (i128::from(end.as_nanos()) - i128::from(place.as_nanos())) / 5;
    assert_eq!(
        pacer.poll(arrive),
        None,
        "the fifth packet waits for its place"
    );
    for ordinal in 4..10 {
        let due = plus(place, respread * (ordinal - 4));
        assert_eq!(pacer.next_deadline(), Some(due), "packet {ordinal}");
        assert_eq!(pacer.poll(due), Some(u32::try_from(ordinal).unwrap()));
    }
    let second_step = ns_of(ms(50)) / 3;
    for ordinal in 0..4u32 {
        let due = plus(end, second_step * i128::from(ordinal));
        assert_eq!(
            pacer.next_deadline(),
            Some(due),
            "second frame packet {ordinal}"
        );
        assert_eq!(pacer.poll(due), Some(1_000 + ordinal));
    }
    assert_eq!(pacer.next_deadline(), None);
}

#[test]
fn no_packet_is_held_past_its_frame_due_time_plus_max_hold() {
    let config = cfg()
        .with_max_anchor_offset(ms(1_500))
        .unwrap()
        .with_pcr_step_max(ms(500))
        .unwrap();
    let spread = spread()
        .with_max_hold(ms(30))
        .unwrap()
        .with_initial_interval(ms(100))
        .unwrap();
    let mut pacer = RtpSendPacer::<u32>::new(config, spread, RATE).unwrap();
    let start = instant(10_000 * NS_PER_MS);
    pacer.push_frame(frame(300, 0), 0, start).unwrap();
    let limit = plus(start, ns_of(ms(30)));
    let mut count = 0u32;
    while let Some(deadline) = pacer.next_deadline() {
        let now = start.max(deadline);
        assert!(
            now <= limit,
            "packet {count} due {deadline:?} past {limit:?}"
        );
        assert_eq!(pacer.poll(now), Some(count));
        count += 1;
    }
    assert_eq!(count, 300);
    assert!(pacer.poll(limit).is_none());

    let mut pacer = rtp_pacer();
    let start = instant(10_000 * NS_PER_MS);
    let mut advance = start;
    for tag in 0..10u32 {
        pacer
            .push_frame(frame(5, tag), ticks_at(i128::from(tag) * 4, 100), advance)
            .unwrap();
        while let Some(deadline) = pacer.next_deadline() {
            advance = advance.max(deadline);
            assert!(
                advance
                    <= plus(
                        start,
                        i128::from(tag) * ns_of(ms(40)) + ns_of(ms(40)) + ns_of(ms(100))
                    )
            );
            if pacer.poll(advance).is_none() {
                break;
            }
        }
    }
}

#[test]
fn a_late_frame_drains_at_once_and_counts_only_past_the_threshold() {
    let mut pacer = rtp_pacer();
    let start = instant(10_000 * NS_PER_MS);
    pacer.push_frame(frame(3, 0), 0, start).unwrap();
    let within = plus(start, ns_of(ms(4)));
    pacer.push_frame(frame(2, 1), 3_600, within).unwrap();
    let events = pacer.take_events();
    assert!(
        events
            .iter()
            .all(|event| !matches!(event, RtpPacingEvent::Late { .. })),
        "{events:?}"
    );

    let late = plus(start, ns_of(ms(110)));
    let due = plus(start, ns_of(ms(80)));
    pacer.push_frame(frame(2, 2), 7_200, late).unwrap();
    let events = pacer.take_events();
    assert!(
        events.iter().any(|event| matches!(event, RtpPacingEvent::Late { by } if *by == late.checked_duration_since(due).unwrap())),
        "{events:?}"
    );
    for tag in [0, 1, 2, 1000, 1001, 2000] {
        assert_eq!(pacer.poll(late), Some(tag));
    }
    assert_eq!(pacer.poll(late), None);
    let after = plus(late, ns_of(pacer.interval()));
    assert_eq!(pacer.poll(after), Some(2001));
    assert_eq!(pacer.poll(after), None);
}

#[test]
fn an_empty_frame_is_refused_and_leaves_the_queue_untouched() {
    let mut pacer = rtp_pacer();
    let start = instant(10_000 * NS_PER_MS);
    pacer.push_frame(frame(3, 0), 0, start).unwrap();
    let deadline = pacer.next_deadline();
    assert_eq!(
        pacer.push_frame(Vec::new(), 3_600, plus(start, ns_of(ms(1)))),
        Err(RtpSendError::EmptyFrame)
    );
    assert_eq!(pacer.next_deadline(), deadline);
    assert_eq!(pacer.interval(), ms(40));
    assert_eq!(pacer.queued(), 3);
    assert_eq!(pacer.poll(start), Some(0));
    assert_eq!(pacer.poll(plus(start, ns_of(ms(100)))), Some(1));
}

#[test]
fn an_overflowing_frame_is_spread_like_any_other_and_reported() {
    let spread = spread().with_max_burst_packets(4).unwrap();
    let mut pacer = RtpSendPacer::<u32>::new(cfg(), spread, RATE).unwrap();
    let start = instant(10_000 * NS_PER_MS);
    pacer.push_frame(frame(20, 0), 0, start).unwrap();
    let events = pacer.take_events();
    assert!(
        events.contains(&RtpPacingEvent::Overflow {
            packets: 20,
            limit: 4
        }),
        "{events:?}"
    );
    assert_eq!(pacer.overflows(), 1);
    let step = ms(40) / 19;
    let mut released = Vec::new();
    while let Some(deadline) = pacer.next_deadline() {
        released.push(deadline);
        assert!(pacer.poll(deadline).is_some());
    }
    assert_eq!(released.len(), 20);
    for window in released.windows(2) {
        assert_eq!(window[1].checked_duration_since(window[0]), Some(step));
    }
    assert_eq!(*released.last().unwrap(), plus(start, ns_of(step) * 19));
    assert_eq!(pacer.released(), 20);
}

#[test]
fn spread_fraction_scales_the_span() {
    let spread = spread()
        .with_spread(1, 2)
        .unwrap()
        .with_initial_interval(ms(60))
        .unwrap();
    let mut pacer = RtpSendPacer::<u32>::new(cfg(), spread, RATE).unwrap();
    let start = instant(10_000 * NS_PER_MS);
    pacer.push_frame(frame(3, 0), 0, start).unwrap();
    let step = ms(30) / 2;
    for (ordinal, tag) in [0u32, 1, 2].into_iter().enumerate() {
        let due = plus(start, ns_of(step) * i128::try_from(ordinal).unwrap());
        assert_eq!(pacer.next_deadline(), Some(due));
        assert_eq!(pacer.poll(due), Some(tag));
    }
    assert_eq!(pacer.next_deadline(), None);
}

#[test]
fn arrival_jitter_is_absorbed_and_the_hold_stays_within_the_contract() {
    let mut pacer = rtp_pacer();
    let mut rng = SplitMix(0x5019_A221);
    let start: i128 = 1_000 * NS_PER_MS;
    let mut previous = 0;
    let mut worst = 0i128;
    for step in 0..3_000i128 {
        let ideal = start + step * 40 * NS_PER_MS;
        let arrival = (ideal + rng.range(-30 * NS_PER_MS, 30 * NS_PER_MS)).max(previous);
        previous = arrival;
        let now = instant(arrival);
        pacer
            .push_frame(frame(4, 0), ticks_at(step, 25), now)
            .unwrap();
        while let Some(deadline) = pacer.next_deadline() {
            worst = worst.max(hold(deadline, now));
            if pacer.poll(now).is_none() {
                break;
            }
        }
        assert!(worst <= ns_ms(100) + ns_ms(3_000));
        let events = pacer.take_events();
        assert!(!events.iter().any(is_reanchor), "frame {step}: {events:?}");
    }
    assert!(
        worst <= ns_ms(40) + ns_ms(30) + ns_ms(20),
        "worst hold {worst}"
    );
}

#[test]
fn a_200_ms_stall_is_paced_by_the_hold_bound_and_reported() {
    let mut pacer = rtp_pacer();
    let start = instant(10_000 * NS_PER_MS);
    let mut now = start;
    let mut late_frames = 0;
    for step in 0..400i128 {
        let due = plus(start, step * 40 * NS_PER_MS);
        now = if step == 100 {
            plus(due, 200 * NS_PER_MS)
        } else {
            now.max(due)
        };
        pacer
            .push_frame(frame(4, 0), ticks_at(step, 25), now)
            .unwrap();
        while let Some(deadline) = pacer.next_deadline() {
            let held = hold(deadline, now);
            assert!(held <= ns_ms(40) + NS_PER_MS, "frame {step}: {held}");
            if pacer.poll(now).is_none() {
                break;
            }
        }
        late_frames += pacer
            .take_events()
            .iter()
            .filter(|event| matches!(event, RtpPacingEvent::Late { .. }))
            .count();
        now = plus(now, ns_of(ms(1)));
    }
    assert!(late_frames > 0);
    assert_eq!(pacer.stats().reanchors, 0);
}

#[test]
fn a_long_constrained_run_keeps_the_hold_bounded_and_never_reanchors() {
    let mut pacer = rtp_pacer();
    let start = instant(10_000 * NS_PER_MS);
    let mut worst = 0i128;
    for step in 0..20_000i128 {
        let now = plus(start, step * 40 * NS_PER_MS);
        pacer
            .push_frame(frame(6, 0), ticks_at(step, 25), now)
            .unwrap();
        while let Some(deadline) = pacer.next_deadline() {
            worst = worst.max(hold(deadline, now));
            if pacer.poll(now).is_none() {
                break;
            }
        }
    }
    assert!(worst <= ns_ms(40));
    assert_eq!(pacer.stats().reanchors, 0);
}

#[derive(Debug)]
struct SoakReport {
    worst_hold: i128,
    worst_latency: i128,
    bursts: usize,
    max_burst: usize,
    reanchors: u64,
    drift_rebases: u64,
    packets: usize,
    whole_frame_bursts_after_warm_up: Vec<usize>,
    late_after_warm_up: Vec<usize>,
}

struct ScriptedFrame {
    arrival: Instant,
    send_ts: u32,
    rtp_ts: u32,
    packets: usize,
}

fn script(fps: u32, minutes: u32) -> Vec<ScriptedFrame> {
    let mut rng = SplitMix(0x5019_50A0 + u64::from(fps));
    let frame_ns = NS_PER_S / i128::from(fps);
    let total = i128::from(fps) * 60 * i128::from(minutes);
    let start: i128 = 1_000 * NS_PER_MS;
    let mut previous = 0i128;
    let mut stall_until = 0i128;
    let mut stall_at = start + 700 * frame_ns;
    let mut frames = Vec::with_capacity(usize::try_from(total).unwrap());
    for step in 0..total {
        let ideal = start + step * frame_ns;
        let jitter = rng.range(-5 * NS_PER_MS, 5 * NS_PER_MS);
        let mut arrival = (ideal + jitter).max(previous);
        if arrival >= stall_at {
            stall_until = stall_at + 200 * NS_PER_MS;
            stall_at = stall_until + frame_ns * rng.range(22, 37);
        }
        arrival = arrival.max(previous).max(stall_until);
        previous = arrival;
        // I-P-B-B decode order: an I frame every 12 frames is a 300-packet
        // access unit; the others are 5-20 packet P and B frames. The RTP
        // timestamp is the presentation time, reordered; the send clock is
        // the decode time at the frame index, monotone, 25/50/60 fps.
        let position = step % 12;
        let packets = if position == 0 {
            300
        } else {
            usize::try_from(rng.range(5, 20)).unwrap()
        };
        let (presentation, decode) = ipbb(step);
        frames.push(ScriptedFrame {
            arrival: instant(arrival),
            send_ts: ticks_at(decode, fps),
            rtp_ts: ticks_at(presentation, fps),
            packets,
        });
    }
    frames
}

/// The soak at the live edge (budget 0): the anchor never moves, so every
/// bound is exact against `anchor + DTS`.
fn event_driven_soak(fps: u32, minutes: u32) -> SoakReport {
    event_driven_soak_with(fps, minutes, live_edge_cfg())
}

/// The soak under `config`. With a latency budget the drift correction holds
/// up to the budget on the least-delayed frame, so each upper bound on a
/// release widens by the budget (`slack`); at budget 0 the slack is zero.
/// Nothing is ever early either way. Warm-up ends one drift window and one
/// interval after the first stall, which sets the held latency.
fn event_driven_soak_with(fps: u32, minutes: u32, config: PacerConfig) -> SoakReport {
    let frames = script(fps, minutes);
    let mut pacer = RtpSendPacer::<u32>::new(config, spread(), RATE).unwrap();
    let slack = ns_of(config.latency_budget);
    let clock_rate = i128::from(CLOCK_RATE);
    let max_hold = ns_of(spread().max_hold);
    let interval = NS_PER_S / i128::from(fps);
    let max_latency = interval + max_hold + slack;
    // The core's target for a frame: the first arrival (its anchor) plus the
    // send clock advance over the anchor stamp, divided by the clock rate. No
    // frame re-anchors (asserted below), so this holds for the whole run.
    let anchor = i128::from(frames[0].arrival.as_nanos());
    let first_ts = i128::from(frames[0].send_ts);
    let due_of = |index: usize| -> i128 {
        anchor + (i128::from(frames[index].send_ts) - first_ts) * NS_PER_S / clock_rate
    };
    let first_stall = (0..frames.len())
        .find(|index| {
            i128::from(frames[*index].arrival.as_nanos()) - due_of(*index) > 100 * NS_PER_MS
        })
        .expect("the script stalls");
    let warm_until = i128::from(frames[first_stall].arrival.as_nanos())
        + ns_of(config.drift_rebase_interval)
        + interval;
    let mut first_release = vec![None::<i128>; frames.len()];
    let mut late = vec![false; frames.len()];
    let mut last_release = vec![0i128; frames.len()];

    let mut next_frame = 0usize;
    let mut pushed_at: Vec<Option<Instant>> = vec![None; frames.len()];
    let mut remaining = vec![0usize; frames.len()];
    let mut last_released: Option<usize> = None;
    let mut bursts = 0usize;
    let mut max_burst = 0usize;
    let mut worst_hold = i128::MIN;
    let mut worst_latency = i128::MIN;
    let mut packets = 0usize;
    let mut now: Option<Instant> = None;
    let mut released_this_instant = 0usize;
    let mut frame_ordinal = 0u32;
    loop {
        let arrival = frames.get(next_frame).map(|frame| frame.arrival);
        let deadline = pacer.next_deadline();
        let event = match (arrival, deadline) {
            (Some(a), Some(d)) => a.min(d),
            (Some(a), None) => a,
            (None, Some(d)) => d,
            (None, None) => break,
        };
        if now.is_some_and(|current| event > current) {
            if released_this_instant > 1 {
                bursts += 1;
            }
            max_burst = max_burst.max(released_this_instant);
            released_this_instant = 0;
        }
        now = Some(now.map_or(event, |current| current.max(event)));
        let at = now.unwrap();
        while let Some(scripted) = frames.get(next_frame) {
            if scripted.arrival > at {
                break;
            }
            pacer
                .push_frame(
                    frame(scripted.packets, u32::try_from(next_frame).unwrap()),
                    scripted.send_ts,
                    at,
                )
                .unwrap();
            pushed_at[next_frame] = Some(at);
            late[next_frame] = pacer
                .take_events()
                .iter()
                .any(|event| matches!(event, RtpPacingEvent::Late { .. }));
            remaining[next_frame] = scripted.packets;
            next_frame += 1;
        }
        while pacer.next_deadline().is_some_and(|deadline| deadline <= at) {
            let packet = pacer.poll(at).expect("a packet is due at its deadline");
            let frame_index = (packet / 1_000) as usize;
            let ordinal = packet % 1_000;
            let pushed = pushed_at[frame_index].expect("a released packet's frame was pushed");
            let due = due_of(frame_index);
            let release = i128::from(at.as_nanos());
            first_release[frame_index].get_or_insert(release);
            last_release[frame_index] = release;
            let bound = pushed
                .as_nanos()
                .max(u64::try_from(due + slack).unwrap_or(u64::MAX))
                as i128
                + max_hold;
            // release <= max(push, due) + max_hold
            assert!(
                release <= bound + 1,
                "fps {fps} frame {frame_index} packet {ordinal}: released at {release} > max(push, due {due}) + max_hold {bound}"
            );
            // The contract's hold: release <= max(push, due) + max_hold.
            let hold = release - bound + max_hold;
            if hold > 0 {
                worst_hold = worst_hold.max(hold);
            }
            let latency = release - i128::from(frames[frame_index].arrival.as_nanos());
            if latency > 0 {
                worst_latency = worst_latency.max(latency);
            }
            assert!(
                latency <= max_latency,
                "fps {fps} frame {frame_index}: latency {latency} > {max_latency}"
            );
            assert_eq!(
                ordinal, frame_ordinal,
                "packets of frame {frame_index} leave in order"
            );
            // Never early: a packet leaves no sooner than its nominal place
            // in its frame's window, so an instant holding several packets
            // (a stall backlog) holds only packets already due. Each step
            // is a whole number of nanoseconds, hence one per ordinal.
            let count = frames[frame_index].packets;
            let nominal_step = if count > 1 {
                interval / i128::try_from(count - 1).unwrap()
            } else {
                0
            };
            let nominal = due + nominal_step * i128::from(ordinal);
            assert!(
                release + i128::try_from(count).unwrap() >= nominal,
                "fps {fps} frame {frame_index} packet {ordinal}: released at {release}, {} ns before its place {nominal}",
                nominal - release
            );
            frame_ordinal += 1;
            if frame_ordinal as usize == frames[frame_index].packets {
                frame_ordinal = 0;
                if let Some(last) = last_released {
                    assert!(
                        frame_index > last,
                        "frames leave in order: {last} then {frame_index}"
                    );
                }
                last_released = Some(frame_index);
            }
            remaining[frame_index] -= 1;
            released_this_instant += 1;
            packets += 1;
        }
    }
    assert_eq!(next_frame, frames.len());
    assert_eq!(pacer.queued(), 0, "every packet left");
    let stats = pacer.stats();
    let after_warm_up = |index: &usize| i128::from(frames[*index].arrival.as_nanos()) >= warm_until;
    SoakReport {
        worst_hold,
        worst_latency,
        bursts,
        max_burst,
        reanchors: stats.reanchors,
        drift_rebases: stats.drift_rebases,
        packets,
        whole_frame_bursts_after_warm_up: (0..frames.len())
            .filter(after_warm_up)
            .filter(|index| {
                frames[*index].packets > 1 && first_release[*index] == Some(last_release[*index])
            })
            .collect(),
        late_after_warm_up: (0..frames.len())
            .filter(after_warm_up)
            .filter(|index| late[*index])
            .collect(),
    }
}

#[test]
fn realtime_arrival_soak_at_25_50_and_60_fps_holds_under_max_hold_without_reanchors() {
    for fps in [25u32, 50, 60] {
        let report = event_driven_soak(fps, 10);
        assert_eq!(report.reanchors, 0, "fps {fps}: {report:?}");
        assert_eq!(report.drift_rebases, 0, "fps {fps}: {report:?}");
        let interval = NS_PER_S / i128::from(fps);
        let max_latency = interval + ns_of(spread().max_hold);
        assert!(
            report.worst_hold <= ns_of(spread().max_hold),
            "fps {fps}: worst hold {:?}",
            report.worst_hold
        );
        assert!(
            report.worst_latency <= max_latency,
            "fps {fps}: worst latency {:?} > {max_latency}",
            report.worst_latency
        );
        // No single-instant burst larger than the backlog being released: a
        // 200 ms stall releases the frames that became due while stalled (at
        // most 200 ms / frame interval + 2), each at most 300 packets (an I
        // frame). Every packet of an instant is already due (checked per
        // packet in the loop above).
        let stalled_frames = (200 * fps / 1_000 + 2) as usize;
        assert!(
            report.max_burst >= 1 && report.max_burst <= 300 * stalled_frames,
            "fps {fps}: largest instant {} packets (stall backlog at most {stalled_frames} frames)",
            report.max_burst
        );
        assert!(
            report.packets >= fps as usize * 60 * 10,
            "fps {fps}: {} packets over 10 minutes",
            report.packets
        );
        assert!(
            report.bursts > 0,
            "fps {fps}: the stall and jitter profile overtakes some frames"
        );
    }
}

#[test]
fn the_soak_script_paced_on_its_rtp_timestamps_is_refused_at_the_first_b_frame() {
    let frames = script(25, 1);
    let mut pacer = rtp_pacer();
    for (index, scripted) in frames.iter().enumerate().take(2) {
        pacer
            .push_frame(
                frame(scripted.packets, u32::try_from(index).unwrap()),
                scripted.rtp_ts,
                scripted.arrival,
            )
            .unwrap();
    }
    assert_eq!(
        pacer.push_frame(
            frame(frames[2].packets, 2),
            frames[2].rtp_ts,
            frames[2].arrival
        ),
        Err(RtpSendError::send_clock_went_back(
            frames[1].rtp_ts,
            frames[2].rtp_ts
        ))
    );
    assert!(
        frames
            .windows(2)
            .all(|pair| pair[1].send_ts > pair[0].send_ts)
    );
    assert!(
        frames
            .windows(2)
            .any(|pair| pair[1].rtp_ts < pair[0].rtp_ts)
    );
}

#[test]
fn a_source_restart_reanchors_once_with_or_without_on_discontinuity() {
    // 25 fps, 40 ms frames, sent from send_ts ~2.0e9; then the source restarts
    // at ~1.0e9 and keeps going. The backward step is far larger than the
    // step limit (1 s = 90 000 ticks), so it goes to the core as a step and
    // re-anchors exactly once; then pacing is normal with no Late events.
    for discontinuity in [false, true] {
        let mut pacer = rtp_pacer();
        let start = instant(10_000 * NS_PER_MS);
        let frame_ns = ns_of(ms(40));
        let before = 2_000_000_000u32;
        let after = 1_000_000_000u32;
        let mut sent = 0i128;
        let mut reanchors = 0usize;
        let mut late = 0usize;
        let mut anchored = 0usize;
        let mut push = |step: i128, ts: u32, pacer: &mut RtpSendPacer<u32>, sent: &mut i128| {
            let now = plus(start, step * frame_ns);
            pacer
                .push_frame(frame(4, u32::try_from(step).unwrap()), ts, now)
                .unwrap();
            for event in pacer.take_events() {
                match event {
                    RtpPacingEvent::Core(PacerEvent::Reanchored(_)) => reanchors += 1,
                    RtpPacingEvent::Core(PacerEvent::Anchored) => anchored += 1,
                    RtpPacingEvent::Late { .. } => late += 1,
                    _ => {}
                }
            }
            *sent += 1;
            now
        };
        // 50 frames (2 s) on the first timeline.
        for k in 0..50i128 {
            let now = push(
                k,
                before.wrapping_add(ticks_at(k, 25)),
                &mut pacer,
                &mut sent,
            );
            while let Some(deadline) = pacer.next_deadline() {
                assert!(pacer.poll(deadline.max(now)).is_some());
            }
        }
        if discontinuity {
            pacer.on_discontinuity();
        }
        // The restart: a fresh timeline at 1.0e9, starting at the current
        // arrival instant.
        let restart_step = 50i128;
        let restart_now = plus(start, restart_step * frame_ns);
        for k in 0..50i128 {
            let ts = after.wrapping_add(ticks_at(k, 25));
            let now = if k == 0 {
                restart_now
            } else {
                plus(restart_now, k * frame_ns)
            };
            pacer
                .push_frame(frame(4, u32::try_from(restart_step + k).unwrap()), ts, now)
                .unwrap();
            for event in pacer.take_events() {
                match event {
                    RtpPacingEvent::Core(PacerEvent::Reanchored(_)) => reanchors += 1,
                    RtpPacingEvent::Core(PacerEvent::Anchored) => anchored += 1,
                    RtpPacingEvent::Late { .. } => late += 1,
                    _ => {}
                }
            }
            while let Some(deadline) = pacer.next_deadline() {
                assert!(pacer.poll(deadline.max(now)).is_some());
            }
        }
        if discontinuity {
            assert_eq!(reanchors, 0, "a flagged discontinuity anchors afresh");
            assert_eq!(
                anchored, 2,
                "first anchor and the post-discontinuity anchor"
            );
        } else {
            assert_eq!(reanchors, 1, "a source restart re-anchors exactly once");
            assert_eq!(anchored, 1);
        }
        assert_eq!(
            late, 0,
            "discontinuity={discontinuity}: no Late after the restart"
        );
        assert_eq!(pacer.stats().reanchors, usize::from(!discontinuity) as u64);
        assert_eq!(pacer.interval(), ms(40), "interval still 40 ms");
    }
}

#[test]
fn a_late_frame_spreads_over_the_remainder_of_its_window_only() {
    // 25 fps: frames due at 0, 40, 80, 120, 160 ms. The frame due at 80 ms
    // arrives 31 ms late (at 111 ms): its nominal window [80, 120] still has
    // 9 ms left, so its 4 packets span [111, 120] — ending where the window
    // would have ended. The next frame arrives on time at 120 ms; its window
    // [120, 160] is untouched (no flush of the tail that was still within its
    // window, no burst of the late frame's packets).
    let mut pacer = rtp_pacer();
    let start = instant(10_000 * NS_PER_MS);
    let frame_ns = ns_of(ms(40));
    let mut releases: Vec<(u32, Instant)> = Vec::new();
    fn push(
        pacer: &mut RtpSendPacer<u32>,
        releases: &mut Vec<(u32, Instant)>,
        index: i128,
        arrive: Instant,
    ) {
        let ts = ticks_at(index, 25);
        pacer
            .push_frame(frame(4, u32::try_from(index).unwrap()), ts, arrive)
            .unwrap();
        while let Some(deadline) = pacer.next_deadline() {
            let packet = pacer.poll(deadline.max(arrive)).expect("due");
            releases.push((packet, deadline.max(arrive)));
        }
    }
    for index in 0..2i128 {
        push(
            &mut pacer,
            &mut releases,
            index,
            plus(start, index * frame_ns),
        );
    }
    // The frame due at 80 ms (index 2) arrives 31 ms late, at 111 ms, past
    // the 25 ms late threshold.
    let late_arrival = plus(start, 2 * frame_ns + ns_of(ms(31)));
    push(&mut pacer, &mut releases, 2, late_arrival);
    let events = pacer.take_events();
    assert!(
        events
            .iter()
            .any(|event| matches!(event, RtpPacingEvent::Late { .. })),
        "{events:?}"
    );
    let late_releases: Vec<&(u32, Instant)> = releases
        .iter()
        .filter(|(packet, _)| packet / 1_000 == 2)
        .collect();
    assert_eq!(late_releases.len(), 4);
    let window_end = plus(start, 3 * frame_ns);
    assert_eq!(
        late_releases[0].1, late_arrival,
        "the late frame starts at its arrival"
    );
    assert_eq!(
        late_releases[3].1, window_end,
        "and ends where its nominal window would have ended"
    );
    let mut instants: Vec<Instant> = late_releases.iter().map(|(_, at)| *at).collect();
    instants.sort();
    instants.dedup();
    assert_eq!(instants.len(), 4, "no burst: one instant per packet");
    for window in late_releases.windows(2) {
        assert!(window[1].1 > window[0].1, "strictly spaced");
        assert!(window[1].1 <= window_end);
    }
    // The on-time frame at 120 ms keeps its own full window [120, 160].
    push(&mut pacer, &mut releases, 3, plus(start, 3 * frame_ns));
    let on_time: Vec<&(u32, Instant)> = releases
        .iter()
        .filter(|(packet, _)| packet / 1_000 == 3)
        .collect();
    assert_eq!(on_time.len(), 4);
    assert_eq!(on_time[0].1, plus(start, 3 * frame_ns));
    let tail_end = plus(start, 4 * frame_ns);
    assert!(
        on_time[3].1.checked_duration_since(tail_end).is_none()
            && on_time[3]
                .1
                .saturating_duration_since(plus(start, 3 * frame_ns))
                >= Duration::from_millis(39),
        "the on-time frame's tail is not flushed: {:?}, window ends {tail_end:?}",
        on_time[3].1
    );
    assert_eq!(pacer.stats().reanchors, 0);
}

fn perfect_six_hours<const HZ: u32>(frame_ticks: u32) -> (i128, u64, u64) {
    let frame_span = Duration::from_nanos(
        u64::try_from(i128::from(frame_ticks) * NS_PER_S / i128::from(HZ)).unwrap(),
    );
    let mut pacer = RtpSendPacer::<u32>::new(
        cfg(),
        spread().with_initial_interval(frame_span).unwrap(),
        timescale(HZ),
    )
    .unwrap();
    let start = instant(1_000 * NS_PER_MS);
    // 6 h at a perfect clock: each frame arrives exactly on the wall-clock
    // grid; its due time must equal the arrival to the nanosecond.
    let duration_ns = ns_of(Duration::from_secs(6 * 3_600));
    let frames = duration_ns * i128::from(HZ) / (i128::from(frame_ticks) * NS_PER_S);
    let mut worst_error = 0i128;
    for step in 0..frames {
        // The clock's exact wall position for this stamp (whole nanoseconds).
        let ideal = (step * i128::from(frame_ticks) * NS_PER_S) / i128::from(HZ);
        let now = plus(start, ideal);
        let send_ts = u32::try_from(step * i128::from(frame_ticks)).unwrap_or(0);
        pacer.push_frame(frame(2, 0), send_ts, now).unwrap();
        while let Some(deadline) = pacer.next_deadline() {
            let packet = pacer.poll(deadline.max(now)).expect("due");
            if packet.is_multiple_of(1_000) {
                let target = i128::from(deadline.as_nanos()) - i128::from(start.as_nanos());
                let error = (target - ideal).abs();
                if error > worst_error {
                    worst_error = error;
                }
                // The first packet's due equals the arrival instant.
                assert_eq!(deadline, now, "step {step}: first packet due at arrival");
            }
        }
    }
    (
        worst_error,
        pacer.stats().reanchors,
        pacer.stats().drift_rebases,
    )
}

#[test]
fn six_hours_of_a_perfect_clock_keeps_every_target_exact_at_three_rates() {
    let (e90, r90, d90) = perfect_six_hours::<90_000>(3_003);
    assert_eq!((e90, r90, d90), (0, 0, 0), "90 kHz (3003-tick frames)");
    let (e48, r48, d48) = perfect_six_hours::<48_000>(1_024);
    assert_eq!((e48, r48, d48), (0, 0, 0), "48 kHz");
    let (e44, r44, d44) = perfect_six_hours::<44_100>(1_024);
    assert_eq!((e44, r44, d44), (0, 0, 0), "44.1 kHz");
}

#[test]
fn a_reading_from_another_clock_is_a_typed_error() {
    use buffering_runtime::pacer::ClockError;
    // A PCR reading into an RTP core (either rate) and an RTP reading of the
    // wrong rate into an RTP core: ClockError::ClockMismatch, never a silent
    // "no reading".
    let config = cfg()
        .with_max_anchor_offset(Duration::from_secs(300))
        .unwrap();
    let start = instant(1_000 * NS_PER_MS);
    let mut rtp = PacerCore::new(config, PacerClock::rtp(RATE)).unwrap();
    let pcr_reading = Reading::pcr(
        broadcast_common::clock33::Clock27::from_27mhz_wrapping(0),
        start,
    );
    assert_eq!(rtp.observe(pcr_reading), Err(ClockError::ClockMismatch));
    assert_eq!(rtp.stats().paced, 0, "the core is unchanged on mismatch");
    let wrong_rate = Reading::rtp(0, timescale(48_000), start);
    assert_eq!(rtp.observe(wrong_rate), Err(ClockError::ClockMismatch));
    // The right rate is accepted, and so is a reading with no clock.
    assert!(rtp.observe(Reading::rtp(0, RATE, start)).is_ok());
    assert!(rtp.observe(Reading::at(start)).is_ok());
    let mut pcr = PacerCore::new(config, PacerClock::PCR).unwrap();
    let rtp_reading = Reading::rtp(0, RATE, start);
    assert_eq!(pcr.observe(rtp_reading), Err(ClockError::ClockMismatch));
}

#[test]
fn the_wrap_rule_is_checked_against_the_clock_in_use_at_construction() {
    // Half of the PCR wrap is 13.25 h; half of a 90 kHz RTP wrap is 13.24 h
    // at most... make an interval that fits the PCR wrap but not the RTP one:
    // half the 32-bit RTP tick space at 90 kHz is 6.62 h.
    let interval = Duration::from_secs(8 * 3_600);
    let config = cfg()
        .with_pcr_step_max(ms(500))
        .unwrap()
        .with_drift_rebase_interval(interval)
        .unwrap();
    // PCR: 8 h + 0.5 s is far below half the 27 MHz 33-bit wrap.
    assert!(PacerCore::new(config, PacerClock::PCR).is_ok());
    // RTP at 90 kHz: 8 h exceeds half the 2^32-tick wrap (6.62 h).
    assert!(PacerCore::new(config, PacerClock::rtp(RATE)).is_err());
    assert!(RtpSendPacer::<u32>::new(config, spread(), RATE).is_err());
    assert!(
        PacerCore::new(
            cfg().with_pcr_step_max(ms(500)).unwrap(),
            PacerClock::rtp(RATE)
        )
        .is_ok()
    );
}

#[test]
fn peek_borrows_the_next_release_and_take_commits_it() {
    let mut pacer = rtp_pacer();
    let start = instant(10_000 * NS_PER_MS);
    pacer.push_frame(frame(3, 0), 0, start).unwrap();
    assert_eq!(pacer.peek(start), Some(&0));
    assert_eq!(pacer.peek(start), Some(&0), "peek does not remove");
    assert_eq!(pacer.released(), 0);
    assert_eq!(pacer.take_released(), Some(0));
    assert_eq!(pacer.released(), 1);
    let step = ms(40) / 2;
    let second = plus(start, ns_of(step));
    assert_eq!(pacer.peek(start), None, "not due yet");
    assert_eq!(pacer.peek(second), Some(&1));
    assert_eq!(
        pacer.take_released(),
        Some(1),
        "take commits the peeked head"
    );
    let third = plus(second, ns_of(step));
    assert_eq!(pacer.peek(third), Some(&2));
    assert_eq!(pacer.take_released(), Some(2));
    assert_eq!(pacer.take_released(), None);
    assert_eq!(pacer.queued(), 0);
    assert_eq!(pacer.released(), 3);
}

fn rtp_cfg() -> PacerConfig {
    PacerConfig::for_rtp_profile(Profile::Server)
}

/// One scripted frame: its arrival, its send clock reading (the DTS on the
/// RTP clock) and its packet count.
#[derive(Clone, Copy)]
struct Push {
    arrival: i128,
    send_ts: u32,
    packets: usize,
}

/// What an event-driven run saw, per frame: each packet's release instant
/// and the events its push raised.
struct Driven {
    releases: Vec<Vec<i128>>,
    events: Vec<Vec<RtpPacingEvent>>,
    intervals: Vec<Duration>,
}

impl Driven {
    fn late(&self, from: usize) -> usize {
        self.events
            .iter()
            .skip(from)
            .flatten()
            .filter(|event| matches!(event, RtpPacingEvent::Late { .. }))
            .count()
    }

    fn reanchors(&self, from: usize) -> usize {
        self.events
            .iter()
            .skip(from)
            .flatten()
            .filter(|event| is_reanchor(event))
            .count()
    }

    /// Frames of more than one packet whose packets all left at one instant.
    fn bursts(&self, from: usize) -> Vec<usize> {
        self.releases
            .iter()
            .enumerate()
            .skip(from)
            .filter(|(_, at)| at.len() > 1 && at.first() == at.last())
            .map(|(index, _)| index)
            .collect()
    }
}

/// Push each frame at its arrival and release every packet at its deadline,
/// jumping from event to event.
fn drive(pacer: &mut RtpSendPacer<u32>, frames: &[Push]) -> Driven {
    let mut releases = vec![Vec::new(); frames.len()];
    let mut events = vec![Vec::new(); frames.len()];
    let mut intervals = vec![Duration::ZERO; frames.len()];
    let mut next = 0usize;
    let mut now = i128::MIN;
    loop {
        let arrival = frames.get(next).map(|frame| frame.arrival);
        let deadline = pacer
            .next_deadline()
            .map(|deadline| i128::from(deadline.as_nanos()));
        let event = match (arrival, deadline) {
            (Some(a), Some(d)) => a.min(d),
            (Some(a), None) => a,
            (None, Some(d)) => d,
            (None, None) => break,
        };
        now = now.max(event);
        while let Some(scripted) = frames.get(next) {
            if scripted.arrival > now {
                break;
            }
            pacer
                .push_frame(
                    frame(scripted.packets, u32::try_from(next).unwrap()),
                    scripted.send_ts,
                    instant(now),
                )
                .unwrap();
            events[next] = pacer.take_events();
            intervals[next] = pacer.interval();
            next += 1;
        }
        while let Some(packet) = pacer.poll(instant(now)) {
            releases[usize::try_from(packet / 1_000).unwrap()].push(now);
        }
    }
    Driven {
        releases,
        events,
        intervals,
    }
}

#[test]
fn a_send_clock_step_back_within_the_step_limit_is_refused_and_queues_nothing() {
    let mut pacer = rtp_pacer();
    let start = instant(10_000 * NS_PER_MS);
    pacer.push_frame(frame(3, 0), 7_200, start).unwrap();
    let deadline = pacer.next_deadline();
    let interval = pacer.interval();
    assert_eq!(
        pacer.push_frame(frame(3, 1), 3_600, plus(start, ns_of(ms(40)))),
        Err(RtpSendError::send_clock_went_back(7_200, 3_600))
    );
    assert_eq!(pacer.queued(), 3, "nothing queued");
    assert_eq!(pacer.next_deadline(), deadline);
    assert_eq!(pacer.interval(), interval);
    assert!(pacer.take_events().iter().all(|event| !is_reanchor(event)));
    pacer
        .push_frame(frame(3, 2), 10_800, plus(start, ns_of(ms(40))))
        .unwrap();
    assert_eq!(pacer.queued(), 6);
}

#[test]
fn a_frame_spans_its_send_clock_delta_to_the_next_frame_under_variable_frame_rate() {
    // Variable frame rate, pushed ahead of time: each frame spans exactly its
    // own DTS delta to the next frame; the last one, whose successor has not
    // arrived, spans the previous delta.
    let start: i128 = 10_000 * NS_PER_MS;
    let deltas_ms: [i128; 5] = [20, 33, 50, 25, 40];
    let mut frames = Vec::new();
    let mut ts = 0i128;
    for index in 0..=deltas_ms.len() {
        frames.push(Push {
            arrival: start,
            send_ts: u32::try_from(ts * 90).unwrap(),
            packets: 5,
        });
        if let Some(delta) = deltas_ms.get(index) {
            ts += delta;
        }
    }
    let mut pacer = rtp_pacer();
    let driven = drive(&mut pacer, &frames);
    let mut due = start;
    for (index, releases) in driven.releases.iter().enumerate() {
        let span = deltas_ms
            .get(index)
            .copied()
            .unwrap_or(deltas_ms[deltas_ms.len() - 1]);
        let step = span * NS_PER_MS / 4;
        let expected: Vec<i128> = (0..5i128).map(|ordinal| due + step * ordinal).collect();
        assert_eq!(*releases, expected, "frame {index}");
        due += span * NS_PER_MS;
    }
    assert_eq!(pacer.interval(), ms(40));
}

#[test]
fn a_forward_restart_reanchors_without_poisoning_the_interval() {
    let mut frames = Vec::new();
    for index in 0..60i128 {
        let base = if index < 30 { 0 } else { 1_000_000_000 };
        frames.push(Push {
            arrival: 10_000 * NS_PER_MS + index * 40 * NS_PER_MS,
            send_ts: u32::try_from(base + index * 3_600).unwrap(),
            packets: 30,
        });
    }
    let mut pacer = rtp_pacer();
    let driven = drive(&mut pacer, &frames);
    assert_eq!(driven.reanchors(30), 1, "the restart re-anchors once");
    assert!(
        driven.intervals.iter().all(|interval| *interval == ms(40)),
        "{:?}",
        driven.intervals
    );
    assert_eq!(driven.bursts(30), Vec::<usize>::new());
}

#[test]
fn a_dropped_frame_disturbs_at_most_the_frame_after_it() {
    let mut frames = Vec::new();
    for index in 0..40i128 {
        if index == 20 {
            continue;
        }
        frames.push(Push {
            arrival: 10_000 * NS_PER_MS + index * 40 * NS_PER_MS,
            send_ts: u32::try_from(index * 3_600).unwrap(),
            packets: 30,
        });
    }
    let mut pacer = rtp_pacer();
    let driven = drive(&mut pacer, &frames);
    assert_eq!(
        driven.bursts(0),
        Vec::<usize>::new(),
        "no whole-frame burst"
    );
    assert_eq!(driven.late(0), 0);
    for (position, interval) in driven.intervals.iter().enumerate() {
        let expected = if position == 20 { ms(80) } else { ms(40) };
        assert_eq!(*interval, expected, "frame at position {position}");
    }
}

#[test]
fn ten_frames_pushed_at_once_release_every_packet_at_or_after_its_due() {
    let start: i128 = 10_000 * NS_PER_MS;
    let frames: Vec<Push> = (0..10i128)
        .map(|index| Push {
            arrival: start,
            send_ts: u32::try_from(index * 3_600).unwrap(),
            packets: 10,
        })
        .collect();
    let mut pacer = rtp_pacer();
    let driven = drive(&mut pacer, &frames);
    let step = ns_of(ms(40)) / 9;
    for (index, releases) in driven.releases.iter().enumerate() {
        assert_eq!(releases.len(), 10, "frame {index}");
        let due = start + i128::try_from(index).unwrap() * 40 * NS_PER_MS;
        for (ordinal, at) in releases.iter().enumerate() {
            let packet_due = due + step * i128::try_from(ordinal).unwrap();
            assert!(
                *at >= packet_due,
                "frame {index} packet {ordinal} left at {at}, due {packet_due}"
            );
        }
    }
    assert_eq!(driven.bursts(0), Vec::<usize>::new());
}

#[test]
fn a_lasting_100_ms_delay_rise_is_absorbed_within_one_correction_window() {
    let start: i128 = 10_000 * NS_PER_MS;
    let rise_at = 250usize;
    let rise = 100 * NS_PER_MS;
    let frames: Vec<Push> = (0..25 * 150i128)
        .map(|index| Push {
            arrival: start
                + index * 40 * NS_PER_MS
                + if index >= rise_at as i128 { rise } else { 0 },
            send_ts: u32::try_from(index * 3_600).unwrap(),
            packets: 300,
        })
        .collect();
    let mut pacer = RtpSendPacer::<u32>::new(rtp_cfg(), spread(), RATE).unwrap();
    let driven = drive(&mut pacer, &frames);
    let settled_by =
        frames[rise_at].arrival + ns_of(rtp_cfg().drift_rebase_interval) + ns_of(ms(40));
    let settled = frames
        .iter()
        .position(|frame| frame.arrival >= settled_by)
        .unwrap();
    assert!(settled < rise_at + 60, "settled at frame {settled}");
    assert_eq!(
        driven.bursts(settled),
        Vec::<usize>::new(),
        "no burst from frame {settled}"
    );
    assert_eq!(driven.late(settled), 0, "no Late from frame {settled}");
    assert_eq!(driven.reanchors(0), 0);
}

/// I-P-B-B decode order at 25 fps, in frames: the presentation stamp of
/// decode position `index` (the RTP timestamp) and its decode stamp.
fn ipbb(index: i128) -> (i128, i128) {
    let presentation = if index == 0 {
        1
    } else if index % 3 == 1 {
        index + 3
    } else {
        index
    };
    (presentation, index)
}

#[test]
fn an_ipbb_stream_is_paced_on_its_dts_and_its_rtp_timestamps_are_refused() {
    let start: i128 = 10_000 * NS_PER_MS;
    let mut pts_pacer = rtp_pacer();
    let mut refused = None;
    for index in 0..10i128 {
        let (presentation, _) = ipbb(index);
        let result = pts_pacer.push_frame(
            frame(20, u32::try_from(index).unwrap()),
            u32::try_from(presentation * 3_600).unwrap(),
            instant(start + index * 40 * NS_PER_MS),
        );
        if result.is_err() {
            refused = Some((index, result));
            break;
        }
    }
    assert_eq!(
        refused,
        Some((
            2,
            Err(RtpSendError::send_clock_went_back(4 * 3_600, 2 * 3_600))
        ))
    );

    let frames: Vec<Push> = (0..4_500i128)
        .map(|index| Push {
            arrival: start + index * 40 * NS_PER_MS,
            send_ts: u32::try_from(ipbb(index).1 * 3_600).unwrap(),
            packets: 20,
        })
        .collect();
    let mut pacer = rtp_pacer();
    let driven = drive(&mut pacer, &frames);
    assert_eq!(driven.late(0), 0);
    assert_eq!(driven.reanchors(0), 0);
    assert_eq!(driven.bursts(0), Vec::<usize>::new());
    assert!(driven.intervals.iter().all(|interval| *interval == ms(40)));
    let step = ns_of(ms(40)) / 19;
    for (index, releases) in driven.releases.iter().enumerate() {
        let due = start + i128::try_from(index).unwrap() * 40 * NS_PER_MS;
        for (ordinal, at) in releases.iter().enumerate() {
            assert_eq!(*at, due + step * i128::try_from(ordinal).unwrap());
        }
    }
}

#[test]
fn live_frame_deltas_alternating_60_and_20_ms_never_burst_a_whole_frame() {
    let start: i128 = 10_000 * NS_PER_MS;
    let mut frames = Vec::new();
    let mut at = 0i128;
    for index in 0..400i128 {
        frames.push(Push {
            arrival: start + at * NS_PER_MS,
            send_ts: u32::try_from(at * 90).unwrap(),
            packets: 30,
        });
        at += if index % 2 == 0 { 60 } else { 20 };
    }
    let mut pacer = rtp_pacer();
    let driven = drive(&mut pacer, &frames);
    assert_eq!(driven.bursts(0), Vec::<usize>::new());
    assert_eq!(driven.late(0), 0);
    for (index, releases) in driven.releases.iter().enumerate() {
        let due = frames[index].arrival;
        assert!(
            releases.iter().all(|release| *release >= due),
            "frame {index} early"
        );
    }
}

#[test]
fn the_first_frame_above_25_fps_is_respread_when_the_second_arrives() {
    let start: i128 = 10_000 * NS_PER_MS;
    let frames: Vec<Push> = (0..120i128)
        .map(|index| Push {
            arrival: start + index * NS_PER_S / 60,
            send_ts: u32::try_from(index * 1_500).unwrap(),
            packets: 20,
        })
        .collect();
    let mut pacer = rtp_pacer();
    let driven = drive(&mut pacer, &frames);
    assert_eq!(driven.bursts(0), Vec::<usize>::new());
    let second = frames[1].arrival;
    assert!(
        driven.releases[0].iter().all(|release| *release <= second),
        "the first frame ends by the second frame's due time: {:?}",
        driven.releases[0]
    );
}

#[test]
fn a_frame_longer_than_max_hold_is_compressed_into_it_not_burst_at_it() {
    let start: i128 = 10_000 * NS_PER_MS;
    let frames: Vec<Push> = (0..50i128)
        .map(|index| Push {
            arrival: start + index * 200 * NS_PER_MS,
            send_ts: u32::try_from(index * 18_000).unwrap(),
            packets: 100,
        })
        .collect();
    let mut pacer = rtp_pacer();
    let driven = drive(&mut pacer, &frames);
    let hold = ns_of(spread().max_hold);
    let step = hold / 99;
    let mut per_instant = std::collections::BTreeMap::<i128, usize>::new();
    for (index, releases) in driven.releases.iter().enumerate().skip(1) {
        for (ordinal, at) in releases.iter().enumerate() {
            assert_eq!(
                *at,
                frames[index].arrival + step * i128::try_from(ordinal).unwrap(),
                "frame {index} packet {ordinal}"
            );
            *per_instant.entry(*at).or_default() += 1;
        }
    }
    let largest = per_instant.values().max().copied().unwrap_or(0);
    assert!(largest <= 2, "{largest} packets left at one instant");
}

#[test]
fn a_discontinuity_locks_the_newest_frame_on_the_interval_it_arrived_with() {
    let mut pacer = rtp_pacer();
    let start = instant(10_000 * NS_PER_MS);
    pacer.push_frame(frame(1, 0), 0, start).unwrap();
    pacer.push_frame(frame(5, 1), 1_500, start).unwrap();
    assert_eq!(pacer.poll(start), Some(0));
    pacer.on_discontinuity();
    assert_eq!(pacer.interval(), ms(40), "the interval starts over");
    pacer.push_frame(frame(2, 2), 5_000_000, start).unwrap();
    let second = plus(start, NS_PER_S / 60);
    let step = (NS_PER_S / 60) / 4;
    for ordinal in 0..5u32 {
        let due = plus(second, step * i128::from(ordinal));
        assert_eq!(pacer.next_deadline(), Some(due), "packet {ordinal}");
        assert_eq!(pacer.poll(due), Some(1_000 + ordinal));
    }
}

#[test]
fn a_duplicate_send_timestamp_is_refused_and_queues_nothing() {
    let mut pacer = rtp_pacer();
    let start = instant(10_000 * NS_PER_MS);
    pacer.push_frame(frame(3, 0), 3_600, start).unwrap();
    let deadline = pacer.next_deadline();
    assert_eq!(
        pacer.push_frame(frame(3, 1), 3_600, plus(start, ns_of(ms(40)))),
        Err(RtpSendError::duplicate_send_ts(3_600))
    );
    assert_eq!(pacer.queued(), 3);
    assert_eq!(pacer.next_deadline(), deadline);
    assert_eq!(pacer.interval(), ms(40));
}

#[test]
fn max_hold_bounds_every_packet_from_its_frame_start_even_after_a_respread() {
    let mut pacer = rtp_pacer();
    let start = instant(10_000 * NS_PER_MS);
    pacer.push_frame(frame(10, 0), 0, start).unwrap();
    let step = ns_of(ms(40)) / 9;
    for ordinal in 0..=3 {
        assert_eq!(
            pacer.poll(plus(start, step * ordinal)),
            Some(u32::try_from(ordinal).unwrap())
        );
    }
    let arrive = plus(start, step * 4);
    pacer.push_frame(frame(3, 1), 18_000, arrive).unwrap();
    let hold_end = plus(start, ns_of(spread().max_hold));
    for ordinal in 4..10u32 {
        let deadline = pacer.next_deadline().unwrap();
        assert!(
            deadline <= hold_end,
            "packet {ordinal} due {deadline:?}, past the frame start + max_hold {hold_end:?}"
        );
        assert_eq!(pacer.poll(deadline.max(arrive)), Some(ordinal));
    }
}

#[test]
fn a_respread_never_schedules_a_packet_before_the_instant_it_respreads() {
    // The first frame runs on the 40 ms initial interval; its successor
    // arrives with a 20 ms delta, after the exact line has already passed
    // the fifth packet's place. The six unsent packets are spread from the
    // arrival to the end of the exact window, so none is due before the
    // arrival and they do not all leave at once.
    let mut pacer = rtp_pacer();
    let start = instant(10_000 * NS_PER_MS);
    pacer.push_frame(frame(10, 0), 0, start).unwrap();
    let step = ns_of(ms(40)) / 9;
    for ordinal in 0..=3 {
        assert!(pacer.poll(plus(start, step * ordinal)).is_some());
    }
    let arrive = plus(start, step * 4);
    pacer.push_frame(frame(2, 1), 1_800, arrive).unwrap();
    let end = plus(start, ns_of(ms(20)));
    let mut previous = arrive;
    for ordinal in 4..10u32 {
        let deadline = pacer.next_deadline().unwrap();
        assert!(
            deadline >= arrive,
            "packet {ordinal} due {deadline:?}, before the re-spread at {arrive:?}"
        );
        assert!(deadline >= previous && deadline <= end, "packet {ordinal}");
        if ordinal > 4 {
            assert!(
                deadline > arrive,
                "packet {ordinal} leaves at once with packet 4"
            );
        }
        previous = deadline;
        assert_eq!(pacer.poll(deadline), Some(ordinal));
    }
}

#[test]
fn the_ipbb_soak_holds_its_bounds_on_the_shipped_rtp_preset() {
    let config = rtp_cfg();
    assert_eq!(config.latency_budget, ms(500));
    let report = event_driven_soak_with(25, 10, config);
    assert_eq!(report.reanchors, 0, "{report:?}");
    let max_latency = ns_of(config.latency_budget) + NS_PER_S / 25 + ns_of(spread().max_hold);
    assert!(report.worst_latency <= max_latency, "{report:?}");
    assert_eq!(
        report.whole_frame_bursts_after_warm_up,
        Vec::<usize>::new(),
        "no whole-frame burst after warm-up"
    );
    assert_eq!(
        report.late_after_warm_up,
        Vec::<usize>::new(),
        "no Late after warm-up"
    );
    assert!(report.packets >= 25 * 60 * 10);
}

#[test]
fn hold_until_is_the_head_frames_start_plus_max_hold() {
    let mut pacer = rtp_pacer();
    assert_eq!(pacer.hold_until(), None);
    let start = instant(10_000 * NS_PER_MS);
    pacer.push_frame(frame(3, 0), 0, start).unwrap();
    assert_eq!(
        pacer.hold_until(),
        Some(plus(start, ns_of(spread().max_hold)))
    );
}

#[test]
fn readings_across_several_wraps_in_a_row_stay_on_one_line() {
    let hours = |count: u64| Duration::from_secs(count * 3_600);
    let config = cfg()
        .with_max_anchor_offset(hours(5))
        .unwrap()
        .with_pcr_step_max(hours(4))
        .unwrap();
    let clock = PacerClock::rtp(timescale(8_000));
    let mut core = PacerCore::new(config, clock).unwrap();
    let step_ticks = 4 * 3_600 * 8_000u64;
    let start = instant(1_000 * NS_PER_MS);
    let mut ts = u32::MAX - 100;
    core.observe(Reading::rtp(ts, timescale(8_000), start))
        .unwrap();
    let mut wall = start;
    for _ in 0..20 {
        ts = ts.wrapping_add(u32::try_from(step_ticks).unwrap());
        wall = plus(wall, ns_of(hours(4)));
        let release = core
            .observe(Reading::rtp(ts, timescale(8_000), wall))
            .unwrap();
        assert_eq!(release.at(), Some(wall));
        assert_eq!(release.event(), None);
    }
    assert_eq!(core.stats().reanchors, 0);
}

#[test]
fn a_step_of_exactly_half_the_wrap_reanchors_either_way() {
    for step in [1u32 << 31, (1u32 << 31) + 1, (1u32 << 31) - 1] {
        let mut core = PacerCore::new(cfg(), PacerClock::rtp(RATE)).unwrap();
        let start = instant(1_000 * NS_PER_MS);
        core.observe(Reading::rtp(0, RATE, start)).unwrap();
        let release = core.observe(Reading::rtp(step, RATE, start)).unwrap();
        assert!(
            matches!(
                release.event(),
                Some(PacerEvent::Reanchored(ReanchorCause::RtpStep { from: 0, to, .. })) if to == step
            ),
            "{step}: {:?}",
            release.event()
        );
    }
}

#[test]
fn a_distance_beyond_half_the_wrap_is_a_lag_not_a_target_hours_ahead() {
    let config = cfg()
        .with_max_anchor_offset(Duration::from_secs(34_000))
        .unwrap()
        .with_pcr_step_max(Duration::from_secs(20_000))
        .unwrap()
        .with_behind_threshold(Duration::from_secs(30_000))
        .unwrap();
    let mut core = PacerCore::new(config, PacerClock::rtp(RATE)).unwrap();
    let now = instant(100_000 * NS_PER_S);
    let back = 1_800_000_000u32;
    core.observe(Reading::rtp(0, RATE, now)).unwrap();
    let first = core
        .observe(Reading::rtp(0u32.wrapping_sub(back), RATE, now))
        .unwrap();
    assert_eq!(first.at(), Some(now));
    let second = core
        .observe(Reading::rtp(0u32.wrapping_sub(2 * back), RATE, now))
        .unwrap();
    assert!(
        matches!(
            second.event(),
            Some(PacerEvent::Reanchored(
                ReanchorCause::OffsetBeyondCap { .. }
            ))
        ),
        "{:?}",
        second.event()
    );
    assert_eq!(second.at(), Some(now));
}
