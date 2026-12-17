//! Scenario tests for the PCR pacer, against the public API only.

use core::time::Duration;

use broadcast_common::clock33::{Clock27, PCR_HZ, PCR_WRAP_27MHZ};
use broadcast_core::stage::Instant;
use buffering_runtime::pacer::{PacerConfig, PacerEvent, PacerStats, PcrPacer, ReanchorCause};

fn cfg() -> PacerConfig {
    PacerConfig::for_profile(broadcast_core::Profile::Server)
}

fn pcr(ticks: u64) -> Clock27 {
    Clock27::from_27mhz(ticks).unwrap()
}

fn ticks(span: Duration) -> u64 {
    u64::try_from(span.as_nanos() * u128::from(PCR_HZ) / 1_000_000_000).unwrap()
}

fn at(base: Instant, span: Duration) -> Instant {
    base.checked_add(span).unwrap()
}

fn ms(value: u64) -> Duration {
    Duration::from_millis(value)
}

#[test]
fn first_pcr_is_released_now() {
    let mut pacer = PcrPacer::new(cfg()).unwrap();
    let now = Instant::from_millis(500);
    let release = pacer.observe(Some(pcr(1_000_000)), now);
    assert_eq!(release.at(), Some(now));
    assert_eq!(release.event(), Some(PacerEvent::Anchored));
    assert_eq!(pacer.stats().anchor, now);
}

#[test]
fn before_first_pcr_release_is_none_and_non_pcr_packets_take_last_target() {
    let mut pacer = PcrPacer::new(cfg()).unwrap();
    let now = Instant::from_millis(100);
    assert_eq!(pacer.observe(None, now).at(), None);
    assert_eq!(
        pacer.observe(None, at(now, Duration::from_millis(5))).at(),
        None
    );
    let anchor = at(now, Duration::from_millis(10));
    let _ = pacer.observe(Some(pcr(0)), anchor);
    let _ = pacer.observe(Some(pcr(ticks(Duration::from_millis(100)))), anchor);
    let target = at(anchor, Duration::from_millis(100));
    let release = pacer.observe(None, at(anchor, Duration::from_millis(5)));
    assert_eq!(release.at(), Some(target));
    assert_eq!(release.event(), None);
}

#[test]
fn hundred_ms_pcr_delta_after_five_ms_wall_is_ninety_five_ms_ahead() {
    let mut pacer = PcrPacer::new(cfg()).unwrap();
    let anchor = Instant::from_millis(1_000);
    let _ = pacer.observe(Some(pcr(0)), anchor);
    let now = at(anchor, Duration::from_millis(5));
    let release = pacer.observe(Some(pcr(ticks(Duration::from_millis(100)))), now);
    assert_eq!(release.at(), Some(at(anchor, Duration::from_millis(100))));
    assert_eq!(
        release.at().unwrap().checked_duration_since(now),
        Some(Duration::from_millis(95))
    );
    assert!(release.event().is_none());
}

#[test]
fn steady_live_pacing_stays_on_the_anchor() {
    let mut pacer = PcrPacer::new(cfg()).unwrap();
    let anchor = Instant::from_millis(2_000);
    let _ = pacer.observe(Some(pcr(0)), anchor);
    for step in 1..=10 {
        let now = at(anchor, Duration::from_millis(step * 40));
        let release = pacer.observe(Some(pcr(ticks(Duration::from_millis(step * 40)))), now);
        assert_eq!(release.at(), Some(now));
        assert_eq!(pacer.stats().anchor, anchor);
    }
    assert_eq!(pacer.stats().reanchors, 0);
    assert_eq!(pacer.stats().drift_rebases, 0);
}

#[test]
fn stall_backlog_drains_onto_the_original_anchor() {
    let mut pacer = PcrPacer::new(cfg()).unwrap();
    let anchor = Instant::from_millis(3_000);
    let _ = pacer.observe(Some(pcr(0)), anchor);
    let stalled = at(anchor, Duration::from_millis(1_000));
    let release = pacer.observe(Some(pcr(ticks(Duration::from_millis(900)))), stalled);
    assert_eq!(release.at(), Some(stalled));
    assert_eq!(pacer.stats().anchor, anchor);
    assert_eq!(pacer.stats().reanchors, 0);
    let later = pacer.observe(
        Some(pcr(ticks(Duration::from_millis(1_020)))),
        at(stalled, Duration::from_millis(20)),
    );
    assert_eq!(later.at(), Some(at(anchor, Duration::from_millis(1_020))));
    assert_eq!(pacer.stats().anchor, anchor);
}

#[test]
fn drift_rebase_does_not_bake_in_stall_lag() {
    let config = cfg()
        .with_drift_rebase_interval(Duration::from_millis(500))
        .unwrap()
        .with_drift_rebase_tolerance(Duration::from_millis(20))
        .unwrap();
    let mut pacer = PcrPacer::new(config).unwrap();
    let anchor = Instant::from_millis(4_000);
    let _ = pacer.observe(Some(pcr(0)), anchor);
    let lag = pacer.observe(
        Some(pcr(ticks(Duration::from_millis(900)))),
        at(anchor, Duration::from_millis(1_000)),
    );
    assert_eq!(lag.at(), Some(at(anchor, Duration::from_millis(1_000))));
    assert_eq!(pacer.stats().drift_rebases, 0);
    let aligned = pacer.observe(
        Some(pcr(ticks(Duration::from_millis(1_500)))),
        at(anchor, Duration::from_millis(1_500)),
    );
    assert_eq!(aligned.at(), Some(at(anchor, Duration::from_millis(1_500))));
    assert_eq!(aligned.event(), Some(PacerEvent::DriftRebased));
    assert_eq!(
        pacer.stats().anchor,
        at(anchor, Duration::from_millis(1_500))
    );
    let after = pacer.observe(
        Some(pcr(ticks(Duration::from_millis(1_540)))),
        at(anchor, Duration::from_millis(1_540)),
    );
    assert_eq!(after.at(), Some(at(anchor, Duration::from_millis(1_540))));
}

#[test]
fn offset_beyond_cap_reanchors_without_burst_or_sleep() {
    let config = cfg()
        .with_max_anchor_offset(Duration::from_secs(3))
        .unwrap();
    let mut pacer = PcrPacer::new(config).unwrap();
    let anchor = Instant::from_millis(5_000);
    let _ = pacer.observe(Some(pcr(0)), anchor);
    let mut release = None;
    let mut now = anchor;
    for step in 1..=7 {
        now = at(anchor, Duration::from_millis(step * 20));
        release = Some(pacer.observe(Some(pcr(ticks(Duration::from_millis(step * 500)))), now));
        if matches!(
            release.unwrap().event(),
            Some(PacerEvent::Reanchored(
                ReanchorCause::OffsetBeyondCap { .. }
            ))
        ) {
            break;
        }
    }
    let release = release.unwrap();
    assert_eq!(release.at(), Some(now));
    assert_eq!(
        release.event(),
        Some(PacerEvent::Reanchored(ReanchorCause::OffsetBeyondCap {
            behind: Duration::ZERO,
            ahead: Duration::from_millis(3_500 - 140),
        }))
    );
    assert_eq!(pacer.stats().anchor, now);
    assert_eq!(pacer.stats().reanchors, 1);
}

#[test]
fn forward_and_backward_pcr_steps_over_threshold_reanchor() {
    let first = pcr(ticks(Duration::from_secs(10)));
    for (second, forward) in [
        (pcr(first.ticks() + ticks(ms(1_500))), true),
        (pcr(first.ticks() - ticks(ms(1_500))), false),
    ] {
        assert_eq!(second.ticks() > first.ticks(), forward);
        let mut pacer = PcrPacer::new(cfg()).unwrap();
        let anchor = Instant::from_millis(6_000);
        let _ = pacer.observe(Some(first), anchor);
        let release = pacer.observe(Some(second), at(anchor, ms(20)));
        assert!(
            matches!(release.event(), Some(PacerEvent::Reanchored(ReanchorCause::PcrStep { from, to })) if from == first && to == second),
            "forward={forward}: {:?}",
            release.event()
        );
        assert_eq!(release.at(), Some(at(anchor, ms(20))));
        assert_eq!(pacer.stats().reanchors, 1);
    }
}

#[test]
fn wrap_is_seamless_without_event_or_reanchor() {
    let mut pacer = PcrPacer::new(cfg()).unwrap();
    let anchor = Instant::from_millis(7_000);
    let near_wrap = PCR_WRAP_27MHZ - ticks(Duration::from_millis(50));
    let _ = pacer.observe(Some(pcr(near_wrap)), anchor);
    let now = at(anchor, Duration::from_millis(100));
    let release = pacer.observe(Some(pcr(ticks(Duration::from_millis(50)))), now);
    assert_eq!(release.at(), Some(at(anchor, Duration::from_millis(100))));
    assert_eq!(release.event(), None);
    assert_eq!(pacer.stats().anchor, anchor);
    assert_eq!(pacer.stats().reanchors, 0);
}

#[test]
fn on_discontinuity_resets_the_anchor() {
    let mut pacer = PcrPacer::new(cfg()).unwrap();
    let anchor = Instant::from_millis(8_000);
    let _ = pacer.observe(Some(pcr(0)), anchor);
    pacer.on_discontinuity();
    let now = at(anchor, Duration::from_millis(10));
    let release = pacer.observe(Some(pcr(ticks(Duration::from_secs(10)))), now);
    assert_eq!(release.at(), Some(now));
    assert_eq!(release.event(), Some(PacerEvent::Anchored));
    assert_eq!(pacer.stats().anchor, now);
    assert_eq!(pacer.stats().reanchors, 0);
}

#[test]
fn never_paces_behind_real_time_and_reports_behind() {
    let config = cfg()
        .with_behind_threshold(Duration::from_millis(50))
        .unwrap();
    let mut pacer = PcrPacer::new(config).unwrap();
    let anchor = Instant::from_millis(9_000);
    let _ = pacer.observe(Some(pcr(0)), anchor);
    let now = at(anchor, Duration::from_millis(400));
    let release = pacer.observe(Some(pcr(ticks(Duration::from_millis(300)))), now);
    assert_eq!(release.at(), Some(now));
    assert_eq!(
        release.event(),
        Some(PacerEvent::Behind {
            lag: Duration::from_millis(100)
        })
    );
    assert_eq!(pacer.stats().anchor, anchor);
    assert_eq!(pacer.stats().behind, 1);
}

#[test]
fn each_counter_increments() {
    let config = cfg()
        .with_drift_rebase_interval(Duration::from_millis(500))
        .unwrap()
        .with_drift_rebase_tolerance(Duration::from_millis(20))
        .unwrap();
    let mut pacer = PcrPacer::new(config).unwrap();
    assert_eq!(pacer.observe(None, Instant::from_millis(100)).at(), None);
    let anchor = Instant::from_millis(200);
    let _ = pacer.observe(Some(pcr(0)), anchor);
    assert_eq!(
        pacer
            .observe(
                Some(pcr(ticks(Duration::from_millis(100)))),
                at(anchor, Duration::from_millis(5))
            )
            .at(),
        Some(at(anchor, Duration::from_millis(100)))
    );
    let _ = pacer.observe(
        Some(pcr(ticks(Duration::from_millis(200)))),
        at(anchor, Duration::from_millis(20)),
    );
    let ahead = pacer.observe(
        Some(pcr(ticks(Duration::from_millis(900)))),
        at(anchor, Duration::from_millis(1_000)),
    );
    assert_eq!(ahead.at(), Some(at(anchor, Duration::from_millis(1_000))));
    assert_eq!(ahead.event(), None);
    let _ = pacer.observe(
        Some(pcr(ticks(Duration::from_millis(1_200)))),
        at(anchor, Duration::from_millis(1_500)),
    );
    let behind = pacer.observe(
        Some(pcr(ticks(Duration::from_millis(1_800)))),
        at(anchor, Duration::from_millis(2_100)),
    );
    assert_eq!(
        behind.event(),
        Some(PacerEvent::Behind {
            lag: Duration::from_millis(300)
        })
    );
    let rebased = pacer.observe(
        Some(pcr(ticks(Duration::from_millis(2_510)))),
        at(anchor, Duration::from_millis(2_510)),
    );
    assert_eq!(rebased.event(), Some(PacerEvent::DriftRebased));
    let reanchored = pacer.observe(
        Some(pcr(ticks(Duration::from_millis(3_810)))),
        at(anchor, Duration::from_millis(2_520)),
    );
    assert!(matches!(
        reanchored.event(),
        Some(PacerEvent::Reanchored(ReanchorCause::PcrStep { .. }))
    ));
    let stats: PacerStats = pacer.stats();
    assert_eq!(stats.paced, 6);
    assert_eq!(stats.ahead, 2);
    assert_eq!(stats.behind, 2);
    assert_eq!(stats.reanchors, 1);
    assert_eq!(stats.drift_rebases, 1);
}

#[test]
fn config_rejects_zero_and_inconsistent_values() {
    assert!(cfg().with_max_anchor_offset(Duration::ZERO).is_err());
    assert!(cfg().with_drift_rebase_interval(Duration::ZERO).is_err());
    assert!(cfg().with_drift_rebase_tolerance(Duration::ZERO).is_err());
    assert!(cfg().with_pcr_step_max(Duration::ZERO).is_err());
    assert!(cfg().with_behind_threshold(Duration::ZERO).is_err());
    assert!(
        cfg()
            .with_drift_rebase_tolerance(Duration::from_millis(5))
            .unwrap()
            .with_drift_rebase_interval(Duration::from_millis(10))
            .unwrap()
            .with_drift_rebase_tolerance(Duration::from_millis(20))
            .is_err()
    );
    assert!(
        cfg()
            .with_behind_threshold(Duration::from_millis(30))
            .unwrap()
            .with_pcr_step_max(Duration::from_millis(30))
            .unwrap()
            .with_max_anchor_offset(Duration::from_millis(50))
            .unwrap()
            .with_pcr_step_max(Duration::from_millis(100))
            .is_err()
    );
    assert!(cfg().with_offset_settle(Duration::ZERO).is_err());
    assert!(cfg().with_drift_rebase_tolerance(ms(200)).is_err());
    let half_wrap = Duration::from_secs(PCR_WRAP_27MHZ / 2 / PCR_HZ + 1);
    let wide = cfg()
        .with_max_anchor_offset(half_wrap * 2)
        .unwrap()
        .with_pcr_step_max(half_wrap - Duration::from_secs(2))
        .unwrap();
    assert!(wide.with_pcr_step_max(half_wrap).is_err());
    assert!(wide.with_pcr_step_max(half_wrap * 2).is_err());
    assert!(cfg().with_drift_rebase_interval(half_wrap).is_err());
}

#[test]
fn on_time_stream_gains_no_latency_across_many_drift_rebases() {
    let config = cfg().with_drift_rebase_interval(ms(510)).unwrap();
    let mut pacer = PcrPacer::new(config).unwrap();
    let start = Instant::from_millis(10_000);
    for step in 0..400 {
        for packet in 0..20 {
            let now = at(start, ms(step * 100 + packet * 5));
            let carried = (packet == 0).then(|| pcr(ticks(ms(step * 100))));
            let release = pacer.observe(carried, now);
            if packet == 0 {
                assert_eq!(release.at(), Some(now), "PCR {step}");
            }
        }
    }
    assert!(pacer.stats().drift_rebases >= 50, "{:?}", pacer.stats());
    assert_eq!(pacer.stats().reanchors, 0);
}

#[test]
fn late_first_pcr_converges_to_the_live_edge_within_one_rebase_interval() {
    let interval = ms(500);
    let config = cfg().with_drift_rebase_interval(interval).unwrap();
    let mut pacer = PcrPacer::new(config).unwrap();
    let start = Instant::from_millis(10_000);
    let first = at(start, ms(50));
    assert_eq!(pacer.observe(Some(pcr(0)), first).at(), Some(first));
    for step in 1..=100 {
        let now = at(start, ms(step * 100));
        let release = pacer.observe(Some(pcr(ticks(ms(step * 100)))), now);
        if now >= at(first, interval) {
            assert_eq!(release.at(), Some(now), "PCR {step}");
        } else {
            assert_eq!(release.at(), Some(at(now, ms(50))), "PCR {step}");
        }
    }
    assert_eq!(pacer.stats().behind, 0);
    assert_eq!(pacer.stats().reanchors, 0);
}

#[test]
fn unflagged_steps_under_the_limit_reanchor_after_offset_settle() {
    let gap = 40;
    let settle = cfg().offset_settle;
    for (step_ms, behind, ahead) in [(900, 0, 900), (-500, 500, 0)] {
        let mut pacer = PcrPacer::new(cfg()).unwrap();
        let start = Instant::from_millis(20_000);
        let base = ticks(Duration::from_secs(100));
        let shifted = |k: u64, step: i64| {
            let value = i64::try_from(base + ticks(ms(k * gap))).unwrap()
                + step * i64::try_from(ticks(ms(1))).unwrap();
            pcr(u64::try_from(value).unwrap())
        };
        for k in 0..=25 {
            let now = at(start, ms(k * gap));
            assert_eq!(pacer.observe(Some(shifted(k, 0)), now).at(), Some(now));
        }
        let stepped = at(start, ms(26 * gap));
        let mut reanchored = None;
        let mut behind_events = 0;
        for k in 26..=200 {
            let now = at(start, ms(k * gap));
            let next = shifted(k, step_ms);
            if k == 26 {
                let last = shifted(25, 0);
                assert_eq!(next.ticks() < last.ticks(), step_ms < 0);
            }
            let release = pacer.observe(Some(next), now);
            match release.event() {
                Some(PacerEvent::Reanchored(cause)) => {
                    assert_eq!(
                        cause,
                        ReanchorCause::PersistentOffset {
                            behind: ms(behind),
                            ahead: ms(ahead),
                        },
                        "step {step_ms}"
                    );
                    assert!(reanchored.is_none());
                    reanchored = Some(now);
                    assert_eq!(release.at(), Some(now));
                }
                Some(PacerEvent::Behind { lag }) => {
                    assert!(reanchored.is_none(), "behind after re-anchor");
                    assert_eq!(lag, ms(behind));
                    behind_events += 1;
                }
                None if reanchored.is_some() => assert_eq!(release.at(), Some(now)),
                None => assert_eq!(release.at(), Some(at(now, ms(ahead)))),
                other => panic!("step {step_ms}: unexpected {other:?}"),
            }
        }
        assert_eq!(reanchored, Some(at(stepped, settle)), "step {step_ms}");
        assert_eq!(behind_events > 0, behind > 0);
        assert_eq!(pacer.stats().reanchors, 1);
    }
}

#[test]
fn fourteen_hours_of_constant_small_lag_never_reanchor() {
    let mut pacer = PcrPacer::new(cfg()).unwrap();
    let start = Instant::from_millis(1_000);
    let gap = ms(900);
    let _ = pacer.observe(Some(pcr(0)), start);
    let steps =
        u32::try_from(Duration::from_secs(14 * 3_600).as_millis() / gap.as_millis()).unwrap();
    for k in 1..=steps {
        let carried = Clock27::from_27mhz_wrapping(u64::from(k) * ticks(gap));
        let now = at(start, gap * k + ms(50));
        let release = pacer.observe(Some(carried), now);
        assert_eq!(release.event(), None, "step {k}");
        assert_eq!(release.at(), Some(now), "step {k}");
    }
    assert_eq!(pacer.stats().reanchors, 0);
    assert_eq!(pacer.stats().behind, 0);
}

#[test]
fn a_target_saturated_at_zero_still_reports_the_true_lag() {
    let mut pacer = PcrPacer::new(cfg()).unwrap();
    let first = ticks(Duration::from_secs(10));
    let _ = pacer.observe(Some(pcr(first)), Instant::from_millis(100));
    let now = Instant::from_millis(200);
    let release = pacer.observe(Some(pcr(first - ticks(ms(450)))), now);
    assert_eq!(release.event(), Some(PacerEvent::Behind { lag: ms(550) }));
    assert_eq!(release.at(), Some(now));
}
