//! Scenario tests for the RTP send pacer and the shared media-clock core,
//! against the public API only. Every item of the review of the first attempt
//! (branch `pl/rtpp`, `rtpp-review1.md`) is a named test here.

use core::time::Duration;

use broadcast_core::Profile;
use broadcast_core::stage::Instant;
use buffering_runtime::pacer::{
    PacerConfig, PacerCore, PacerEvent, Pcr27, Reading, ReanchorCause, Rtp, RtpPacingEvent,
    RtpSendError, RtpSendPacer, RtpSpreadConfig,
};

const CLOCK_RATE: u32 = 90_000;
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

fn rtp_pacer() -> RtpSendPacer<u32> {
    RtpSendPacer::<u32, CLOCK_RATE>::new(cfg(), spread()).unwrap()
}

fn hold(at: Instant, now: Instant) -> i128 {
    i128::from(at.as_nanos()) - i128::from(now.as_nanos())
}

fn is_reanchor(event: &RtpPacingEvent) -> bool {
    matches!(event, RtpPacingEvent::Core(PacerEvent::Reanchored(_)))
}

fn is_drift(event: &RtpPacingEvent) -> bool {
    matches!(event, RtpPacingEvent::Core(PacerEvent::DriftRebased))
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
fn rtp_config_rejects_invalid_values() {
    assert!(spread().with_spread(0, 0).is_err());
    assert!(spread().with_spread(3, 2).is_err());
    assert!(spread().with_spread(1, 2).is_ok());
    assert!(spread().with_max_hold(Duration::ZERO).is_err());
    assert!(spread().with_max_burst_packets(0).is_err());
    assert!(spread().with_late_threshold(Duration::ZERO).is_err());
    assert!(spread().with_initial_interval(Duration::ZERO).is_err());
    assert!(RtpSendPacer::<u32, 0>::new(cfg(), spread()).is_err());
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

    let mut pcr = PacerCore::<Pcr27>::new(config).unwrap();
    let first = pcr.observe(Reading::pcr(
        broadcast_common::clock33::Clock27::from_27mhz_wrapping(0),
        start,
    ));
    assert_eq!(first.at(), Some(start));
    assert_eq!(first.event(), Some(PacerEvent::Anchored));
    let ahead = pcr.observe(Reading::pcr(
        broadcast_common::clock33::Clock27::from_27mhz_wrapping(40 * 27_000),
        start,
    ));
    assert_eq!(ahead.at(), Some(instant(1_040 * NS_PER_MS)));
    let plain = pcr.observe(Reading::at(instant(1_010 * NS_PER_MS)));
    assert_eq!(plain.at(), Some(instant(1_040 * NS_PER_MS)));
    assert_eq!(plain.event(), None);

    let mut rtp = PacerCore::<Rtp<CLOCK_RATE>>::new(config).unwrap();
    let first = rtp.observe(Reading::rtp(0, start));
    assert_eq!(first.at(), Some(start));
    assert_eq!(first.event(), Some(PacerEvent::Anchored));
    let ahead = rtp.observe(Reading::rtp(3_600, start));
    assert_eq!(ahead.at(), Some(instant(1_040 * NS_PER_MS)));
    let plain = rtp.observe(Reading::at(instant(1_010 * NS_PER_MS)));
    assert_eq!(plain.at(), Some(instant(1_040 * NS_PER_MS)));
    assert_eq!(rtp.stats().behind, 0);
    assert_eq!(rtp.stats().paced, 3);
    assert_eq!(rtp.stats().reanchors, 0);

    rtp.on_discontinuity();
    let again = rtp.observe(Reading::rtp(40_000, instant(2_000 * NS_PER_MS)));
    assert_eq!(again.event(), Some(PacerEvent::Anchored));
    assert_eq!(rtp.stats().anchor, instant(2_000 * NS_PER_MS));
    assert_eq!(rtp.stats().reanchors, 0);

    assert_eq!(Reading::rtp(7, start).rtp_reading(), Some(7));
    assert_eq!(Reading::at(start).rtp_reading(), None);
    assert!(
        Reading::pcr(
            broadcast_common::clock33::Clock27::from_27mhz_wrapping(0),
            start
        )
        .pcr_reading()
        .is_some()
    );
    assert!(PacerCore::<Rtp<0>>::new(config).is_err());
}

#[test]
fn a_clock_step_in_either_direction_reanchors_across_the_wrap() {
    for step in [500_000i64, -500_000] {
        let mut pacer = PacerCore::<Rtp<CLOCK_RATE>>::new(
            cfg()
                .with_max_anchor_offset(Duration::from_secs(300))
                .unwrap(),
        )
        .unwrap();
        let start = instant(1_000 * NS_PER_MS);
        let near_wrap = 0xFFFF_F000u32;
        let _ = pacer.observe(Reading::rtp(near_wrap, start));
        let next = near_wrap.wrapping_add_signed(i32::try_from(step).unwrap());
        let now = instant(1_040 * NS_PER_MS);
        let release = pacer.observe(Reading::rtp(next, now));
        assert!(
            matches!(
                release.event(),
                Some(PacerEvent::Reanchored(ReanchorCause::PcrStep { .. }))
            ),
            "{step}: {:?}",
            release.event()
        );
        assert_eq!(release.at(), Some(now));
        assert_eq!(pacer.stats().reanchors, 1);
        assert!(
            Rtp::<CLOCK_RATE>::new(near_wrap).unwrap() != Rtp::<CLOCK_RATE>::new(next).unwrap()
        );
    }

    let mut pacer = RtpSendPacer::<u32, CLOCK_RATE>::new(
        cfg()
            .with_max_anchor_offset(Duration::from_secs(300))
            .unwrap(),
        spread(),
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
    assert_eq!(
        pacer.next_deadline(),
        Some(now),
        "re-anchored frame is due now"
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
fn a_step_fixed_when_the_frame_is_scheduled_is_never_rescaled() {
    let mut pacer = rtp_pacer();
    let start = instant(10_000 * NS_PER_MS);
    pacer.push_frame(frame(10, 0), 0, start).unwrap();
    let step = ms(40) / 9;
    for ordinal in 0..=3 {
        assert!(pacer.poll(plus(start, ns_of(step) * ordinal)).is_some());
    }
    let arrive = plus(start, ns_of(step) * 4);
    let send_ts = u32::try_from(ns_of(step) * 4 * i128::from(CLOCK_RATE) / 1_000_000_000).unwrap();
    pacer.push_frame(frame(4, 1), send_ts, arrive).unwrap();
    assert_eq!(pacer.next_deadline(), Some(arrive));
    for tag in 4..10 {
        assert_eq!(
            pacer.poll(arrive),
            Some(tag),
            "overtaken frame drains at once"
        );
    }
    let new_due = arrive;
    assert_eq!(pacer.next_deadline(), Some(new_due));
    assert_eq!(pacer.poll(new_due), Some(1000));
    let learned = pacer.interval();
    assert!(
        (ns_of(learned) - ns_of(arrive.checked_duration_since(start).unwrap())).abs()
            <= ns_of(ms(1)),
        "learned {learned:?}"
    );
    let second = plus(new_due, ns_of(learned) / 3);
    assert_eq!(pacer.next_deadline(), Some(second));
    assert_eq!(pacer.poll(second), Some(1001));
    let third = plus(new_due, ns_of(learned) / 3 * 2);
    assert_eq!(pacer.next_deadline(), Some(third));
    assert_eq!(pacer.poll(third), Some(1002));
    let last = plus(new_due, ns_of(learned));
    assert_eq!(pacer.poll(last), Some(1003));
    assert_eq!(pacer.poll(plus(last, ns_of(ms(1_000)))), None);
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
    let mut pacer = RtpSendPacer::<u32, CLOCK_RATE>::new(config, spread).unwrap();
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

    let late = plus(start, ns_of(ms(100)));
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
    let mut pacer = RtpSendPacer::<u32, CLOCK_RATE>::new(cfg(), spread).unwrap();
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
    let mut pacer = RtpSendPacer::<u32, CLOCK_RATE>::new(cfg(), spread).unwrap();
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
fn b_frames_never_reanchor_the_rtp_clock() {
    let mut pacer = rtp_pacer();
    let start = instant(10_000 * NS_PER_MS);
    let gap_ns = ns_ms(40);
    for index in 0..400i128 {
        let now = instant(10_000 * NS_PER_MS + index * gap_ns + 3 * NS_PER_MS);
        // Every eighth frame's stamp goes back two frames (a reorder behind
        // the newest stamp seen): the monotone send clock must not move.
        let slot = if index % 8 == 6 && index > 1 {
            index - 2
        } else {
            index
        };
        let send_ts = ticks_at(slot, 25);
        pacer
            .push_frame(frame(3, u32::try_from(index).unwrap()), send_ts, now)
            .unwrap();
        while pacer.poll(now).is_some() {}
    }
    let events = pacer.take_events();
    assert!(!events.iter().any(is_reanchor), "{events:?}");
    assert!(!events.iter().any(is_drift), "{events:?}");
    assert_eq!(pacer.stats().reanchors, 0);
    assert_eq!(pacer.stats().drift_rebases, 0);
    assert_eq!(pacer.stats().anchor, plus(start, 3 * NS_PER_MS));

    let mut reordered = rtp_pacer();
    reordered.push_frame(frame(2, 0), 0, start).unwrap();
    reordered
        .push_frame(frame(2, 1), 0, plus(start, ns_of(ms(40))))
        .unwrap();
    assert!(!reordered.take_events().iter().any(is_reanchor));
    let arrive = plus(start, ns_of(ms(40)));
    assert_eq!(reordered.next_deadline(), Some(arrive));
    assert_eq!(reordered.poll(arrive), Some(0));
    assert_eq!(reordered.poll(arrive), Some(1));
    assert_eq!(reordered.poll(arrive), Some(1000));
    assert_eq!(reordered.stats().reanchors, 0);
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

fn realtime_soak(fps: u32, minutes: u32) -> (i128, i128) {
    let mut pacer = rtp_pacer();
    let mut rng = SplitMix(0x5019_50A0 + u64::from(fps));
    let frame_ns = NS_PER_S / i128::from(fps);
    let total = i128::from(fps) * 60 * i128::from(minutes);
    let start: i128 = 1_000 * NS_PER_MS;
    let max_hold = ns_of(spread().max_hold);
    let mut previous = 0i128;
    let mut worst_hold = -i128::MAX;
    let mut cumulative_hold: i128 = 0;
    let mut frames_held = 0i128;
    let mut stall_until = 0i128;
    let mut stall_at = start + 700 * frame_ns;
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
        // I-P-B-B decode order: an I frame every 12 frames, a 300-packet
        // access unit there, P frames of 5-20 packets and B frames after them.
        let position = step % 12;
        let count = if position == 0 {
            300
        } else {
            usize::try_from(rng.range(5, 20)).unwrap()
        };
        let dts = ticks_at(step, fps);
        let now = instant(arrival);
        pacer
            .push_frame(frame(count, u32::try_from(step).unwrap()), dts, now)
            .unwrap();
        let mut frame_worst: Option<i128> = None;
        while let Some(deadline) = pacer.next_deadline() {
            let held = hold(deadline, now);
            frame_worst = Some(frame_worst.map_or(held, |w| w.max(held)));
            if pacer.poll(now).is_none() {
                break;
            }
        }
        if let Some(held) = frame_worst {
            worst_hold = worst_hold.max(held);
            if held > 0 {
                cumulative_hold += held;
                frames_held += 1;
            }
        }
        assert!(
            worst_hold <= max_hold,
            "fps {fps} frame {step}: hold {worst_hold} > {max_hold}"
        );
    }
    let stats = pacer.stats();
    assert_eq!(stats.reanchors, 0, "fps {fps}: {stats:?}");
    assert_eq!(stats.drift_rebases, 0, "fps {fps}: {stats:?}");
    let mean_hold = if frames_held > 0 {
        cumulative_hold / frames_held
    } else {
        0
    };
    (worst_hold, mean_hold)
}

#[test]
fn realtime_arrival_soak_at_25_50_and_60_fps_holds_under_max_hold_without_reanchors() {
    for fps in [25u32, 50, 60] {
        let (worst, mean) = realtime_soak(fps, 10);
        assert!(
            worst <= ns_of(spread().max_hold),
            "fps {fps}: worst {worst}"
        );
        assert!(mean <= ns_of(ms(30)), "fps {fps}: mean hold {mean} ns");
    }
}
