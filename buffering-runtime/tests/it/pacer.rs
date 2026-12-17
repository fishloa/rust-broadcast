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
    let config = cfg().with_drift_rebase_interval(ms(500)).unwrap();
    let mut pacer = PcrPacer::new(config).unwrap();
    let anchor = Instant::from_millis(4_000);
    let _ = pacer.observe(Some(pcr(0)), anchor);
    let lag = pacer.observe(Some(pcr(ticks(ms(900)))), at(anchor, ms(1_000)));
    assert_eq!(lag.at(), Some(at(anchor, ms(1_000))));
    let drained = pacer.observe(Some(pcr(ticks(ms(1_010)))), at(anchor, ms(1_010)));
    assert_eq!(drained.at(), Some(at(anchor, ms(1_010))));
    for wall in [1_500, 2_000, 2_500] {
        let aligned = pacer.observe(Some(pcr(ticks(ms(wall)))), at(anchor, ms(wall)));
        assert_eq!(aligned.at(), Some(at(anchor, ms(wall))));
        assert_eq!(aligned.event(), None);
    }
    let early = pacer.observe(Some(pcr(ticks(ms(2_540)))), at(anchor, ms(2_530)));
    assert_eq!(early.at(), Some(at(anchor, ms(2_540))));
    assert_eq!(pacer.stats().drift_rebases, 0);
    assert_eq!(pacer.stats().anchor, anchor);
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
    let config = cfg().with_drift_rebase_interval(ms(1_000)).unwrap();
    let mut pacer = PcrPacer::new(config).unwrap();
    assert_eq!(pacer.observe(None, Instant::from_millis(100)).at(), None);
    let anchor = Instant::from_millis(200);
    let mut step = |pcr_ms: u64, wall_ms: u64| {
        let now = at(anchor, ms(wall_ms));
        let release = pacer.observe(Some(pcr(ticks(ms(pcr_ms)))), now);
        (release, now)
    };
    assert_eq!(step(0, 0).0.event(), Some(PacerEvent::Anchored));
    let (ahead, now) = step(100, 5);
    assert_eq!(ahead.at(), Some(at(now, ms(95))));
    assert_eq!(step(200, 200).0.event(), None);
    let (held_back, now) = step(900, 1_000);
    assert_eq!(
        (held_back.at(), held_back.event()),
        (Some(now), Some(PacerEvent::DriftRebased))
    );
    assert_eq!(step(1_300, 1_400).0.event(), None);
    let (rebased, now) = step(2_000, 2_000);
    assert_eq!(rebased.event(), Some(PacerEvent::DriftRebased));
    assert_eq!(rebased.at(), Some(at(now, ms(100))));
    let (behind, _) = step(2_100, 2_500);
    assert_eq!(behind.event(), Some(PacerEvent::Behind { lag: ms(300) }));
    let (reanchored, now) = step(3_600, 2_510);
    assert!(matches!(
        reanchored.event(),
        Some(PacerEvent::Reanchored(ReanchorCause::PcrStep { .. }))
    ));
    assert_eq!(reanchored.at(), Some(now));
    let stats: PacerStats = pacer.stats();
    assert_eq!(stats.paced, 7);
    assert_eq!(stats.ahead, 2);
    assert_eq!(stats.behind, 1);
    assert_eq!(stats.reanchors, 1);
    assert_eq!(stats.drift_rebases, 2);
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
        .with_drift_rebase_interval(Duration::from_secs(1))
        .unwrap()
        .with_max_anchor_offset(half_wrap * 2)
        .unwrap()
        .with_pcr_step_max(half_wrap - Duration::from_secs(2))
        .unwrap();
    assert!(wide.with_pcr_step_max(half_wrap).is_err());
    assert!(wide.with_pcr_step_max(half_wrap * 2).is_err());
    assert!(cfg().with_drift_rebase_interval(half_wrap).is_err());
}

#[test]
fn on_time_stream_gains_no_latency_and_needs_no_drift_correction() {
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
    assert_eq!(pacer.stats().drift_rebases, 0, "{:?}", pacer.stats());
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
fn fourteen_hours_of_constant_small_lag_is_corrected_once_and_never_reanchors() {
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
        if release.event() != Some(PacerEvent::DriftRebased) {
            assert_eq!(release.event(), None, "step {k}");
        }
        assert_eq!(release.at(), Some(now), "step {k}");
    }
    assert_eq!(pacer.stats().reanchors, 0);
    assert_eq!(pacer.stats().behind, 0);
    assert_eq!(pacer.stats().drift_rebases, 1);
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

const GAP_MS: u64 = 40;
const BASE_MS: u64 = 100_000;

fn lagged(k: u64, lag_ms: i64) -> Clock27 {
    let value = i64::try_from(ticks(ms(BASE_MS + k * GAP_MS))).unwrap()
        - lag_ms * i64::try_from(ticks(ms(1))).unwrap();
    pcr(u64::try_from(value).unwrap())
}

fn first_reanchor(
    pacer: &mut PcrPacer,
    start: Instant,
    lag_ms: impl Fn(u64) -> i64,
    last: u64,
) -> Option<(u64, ReanchorCause)> {
    let _ = pacer.observe(Some(lagged(0, 0)), start);
    for k in 1..=last {
        let release = pacer.observe(Some(lagged(k, lag_ms(k))), at(start, ms(k * GAP_MS)));
        if let Some(PacerEvent::Reanchored(cause)) = release.event() {
            return Some((k, cause));
        }
    }
    None
}

#[test]
fn stall_then_double_speed_catch_up_drains_onto_the_original_anchor() {
    let mut pacer = PcrPacer::new(cfg()).unwrap();
    let anchor = Instant::from_millis(30_000);
    for k in 0..=25 {
        let now = at(anchor, ms(k * GAP_MS));
        assert_eq!(
            pacer.observe(Some(pcr(ticks(ms(k * GAP_MS)))), now).at(),
            Some(now)
        );
    }
    let resumed = at(anchor, ms(26 * GAP_MS + 2_500));
    for k in 26..=300 {
        let now = if k <= 151 {
            at(resumed, ms((k - 26) * GAP_MS / 2))
        } else {
            at(anchor, ms(k * GAP_MS))
        };
        let release = pacer.observe(Some(pcr(ticks(ms(k * GAP_MS)))), now);
        assert_eq!(release.at(), Some(now), "PCR {k}");
        if k >= 151 {
            assert_eq!(now, at(anchor, ms(k * GAP_MS)), "PCR {k}");
        }
    }
    assert_eq!(pacer.stats().reanchors, 0);
    assert_eq!(pacer.stats().anchor, anchor);
}

#[test]
fn an_early_outlier_moves_the_anchor_once_and_the_next_window_restores_it() {
    let config = cfg().with_drift_rebase_interval(ms(500)).unwrap();
    let mut pacer = PcrPacer::new(config).unwrap();
    let start = Instant::from_millis(10_000);
    let mut rebased = Vec::new();
    for k in (0..=40).filter(|k| *k != 10 && *k != 11) {
        let expected = at(start, ms(k * 100));
        let early = match k {
            12 => 120,
            40 => 10,
            _ => 0,
        };
        let now = Instant::from_nanos(expected.as_nanos() - ms(early).as_nanos() as u64);
        let release = pacer.observe(Some(pcr(ticks(ms(k * 100)))), now);
        if release.event() == Some(PacerEvent::DriftRebased) {
            rebased.push(k);
        }
        if early > 0 {
            assert_eq!(release.at(), Some(expected), "PCR {k}");
        } else {
            assert_eq!(release.at(), Some(now), "PCR {k}");
        }
    }
    assert_eq!(rebased, [16, 21]);
    assert_eq!(pacer.stats().anchor, at(start, ms(2_100)));
}

#[test]
fn an_early_first_pcr_converges_within_one_interval() {
    let config = cfg().with_drift_rebase_interval(ms(500)).unwrap();
    let mut pacer = PcrPacer::new(config).unwrap();
    let start = Instant::from_millis(10_000);
    let _ = pacer.observe(Some(pcr(0)), start);
    let mut rebased = None;
    for k in 1..=20 {
        let mut now = at(start, ms(120 + k * 100));
        if k == 10 {
            now = Instant::from_nanos(now.as_nanos() - ms(10).as_nanos() as u64);
        }
        let release = pacer.observe(Some(pcr(ticks(ms(k * 100)))), now);
        if release.event() == Some(PacerEvent::DriftRebased) {
            assert!(rebased.is_none());
            rebased = Some(k);
        }
        if k == 10 {
            assert_eq!(release.at(), Some(at(now, ms(10))));
        } else {
            assert_eq!(release.at(), Some(now), "PCR {k}");
        }
    }
    assert_eq!(rebased, Some(4));
}

#[test]
fn a_steady_lag_with_jitter_reanchors_after_offset_settle() {
    let mut pacer = PcrPacer::new(cfg()).unwrap();
    let start = Instant::from_millis(10_000);
    let jitter = [-10, 0, 10];
    let lag = |k: u64| 300 + jitter[usize::try_from(k % 3).unwrap()];
    let fired = first_reanchor(&mut pacer, start, lag, 200);
    let k = 1 + 2_000 / GAP_MS;
    assert_eq!(
        fired,
        Some((
            k,
            ReanchorCause::PersistentOffset {
                behind: ms(u64::try_from(lag(k)).unwrap()),
                ahead: Duration::ZERO,
            }
        ))
    );
}

#[test]
fn a_dip_under_the_threshold_restarts_the_streak() {
    let mut pacer = PcrPacer::new(cfg()).unwrap();
    let lag = |k: u64| if k == 38 { 100 } else { 300 };
    let fired = first_reanchor(&mut pacer, Instant::from_millis(10_000), lag, 200);
    assert_eq!(fired.map(|(k, _)| k), Some(39 + 2_000 / GAP_MS));
}

#[test]
fn a_side_flip_restarts_the_streak() {
    let mut pacer = PcrPacer::new(cfg()).unwrap();
    let lag = |k: u64| if k < 38 { 300 } else { -300 };
    let fired = first_reanchor(&mut pacer, Instant::from_millis(10_000), lag, 200);
    assert_eq!(
        fired,
        Some((
            38 + 2_000 / GAP_MS,
            ReanchorCause::PersistentOffset {
                behind: Duration::ZERO,
                ahead: ms(300),
            }
        ))
    );
}

#[test]
fn an_interval_plus_step_of_half_the_wrap_is_refused() {
    let below_half = Duration::from_micros(PCR_WRAP_27MHZ / 2 / 27);
    assert!(ticks(below_half) < PCR_WRAP_27MHZ / 2);
    assert!(ticks(below_half + Duration::from_micros(1)) >= PCR_WRAP_27MHZ / 2);
    let config = cfg()
        .with_max_anchor_offset(below_half)
        .unwrap()
        .with_pcr_step_max(ms(900))
        .unwrap();
    let largest = below_half - ms(900);
    assert!(config.with_drift_rebase_interval(largest).is_ok());
    assert!(
        config
            .with_drift_rebase_interval(largest + Duration::from_micros(1))
            .is_err()
    );
    assert!(
        config
            .with_drift_rebase_interval(below_half - ms(10))
            .is_err()
    );
}

#[test]
fn a_reanchored_packet_past_the_threshold_still_counts_as_behind() {
    let mut pacer = PcrPacer::new(cfg()).unwrap();
    let start = Instant::from_millis(10_000);
    let _ = pacer.observe(Some(pcr(0)), start);
    let release = pacer.observe(Some(pcr(ticks(ms(40)))), at(start, ms(4_040)));
    assert!(matches!(
        release.event(),
        Some(PacerEvent::Reanchored(
            ReanchorCause::OffsetBeyondCap { .. }
        ))
    ));
    assert_eq!(pacer.stats().behind, 1);

    let mut pacer = PcrPacer::new(cfg()).unwrap();
    let fired = first_reanchor(&mut pacer, start, |_| 300, 200);
    let (k, _) = fired.unwrap();
    assert_eq!(pacer.stats().behind, k);
}

#[test]
fn a_backward_step_after_renormalisation_reports_the_exact_lag() {
    let config = cfg().with_drift_rebase_interval(ms(500)).unwrap();
    let mut pacer = PcrPacer::new(config).unwrap();
    let wall = Instant::from_millis(10_000);
    let origin = ticks(Duration::from_secs(100));
    let _ = pacer.observe(Some(pcr(origin)), wall);
    let _ = pacer.observe(Some(pcr(origin + ticks(ms(600)) + 13)), at(wall, ms(600)));
    let back = ticks(ms(500)) + 7;
    let now = at(wall, ms(900));
    let target = at(wall, Duration::from_nanos(back * 1_000 / 27));
    let lag = now.checked_duration_since(target).unwrap();
    assert_eq!(lag, Duration::from_nanos(399_999_741));
    let release = pacer.observe(Some(pcr(origin + back)), now);
    assert_eq!(release.event(), Some(PacerEvent::Behind { lag }));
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

const NS_PER_MS: i128 = 1_000_000;

fn hold(release_at: Instant, now: Instant) -> i128 {
    i128::from(release_at.as_nanos()) - i128::from(now.as_nanos())
}

#[test]
fn soak_jitter_stall_bursts_and_clock_drift_for_two_hours() {
    let config = cfg();
    let gap = 40 * NS_PER_MS;
    let jitter = 30 * NS_PER_MS;
    let tolerance = i128::try_from(config.drift_rebase_tolerance.as_nanos()).unwrap();
    let interval = i128::try_from(config.drift_rebase_interval.as_nanos()).unwrap();
    let mut pacer = PcrPacer::new(config).unwrap();
    let mut rng = SplitMix(0x5017_5EED);
    let start: i128 = 1_000_000 * NS_PER_MS;
    let per_phase: i128 = 3_600_000 * NS_PER_MS / gap;
    let phase_end = per_phase * gap * 10_000 / 10_001;
    let ideal = |k: i128| {
        if k <= per_phase {
            k * gap * 10_000 / 10_001
        } else {
            phase_end + (k - per_phase) * gap * 10_000 / 9_999
        }
    };
    let origin = ticks(Duration::from_secs(1_000));
    let mut stall_at = rng.range(3_000, 5_000) * NS_PER_MS;
    let mut stall_len = rng.range(300, 500) * NS_PER_MS;
    let mut previous = 0;
    let mut first_arrival = None;
    let mut worst_hold = i128::MIN;
    let mut implied = Vec::new();
    for k in 0..=2 * per_phase {
        let mut arrival = ideal(k) + rng.range(-jitter, jitter);
        if k == 0 {
            arrival = ideal(0) + 200 * NS_PER_MS;
        }
        while arrival >= stall_at + stall_len {
            stall_at += stall_len + rng.range(3_000, 5_000) * NS_PER_MS;
            stall_len = rng.range(300, 500) * NS_PER_MS;
        }
        if arrival >= stall_at {
            arrival = stall_at + stall_len;
        }
        arrival = arrival.max(previous);
        previous = arrival;
        let first = *first_arrival.get_or_insert(arrival);
        let pcr_ticks = origin + u64::try_from(k).unwrap() * ticks(ms(40));
        let now = Instant::from_nanos(u64::try_from(start + arrival).unwrap());
        let release = pacer.observe(Some(Clock27::from_27mhz_wrapping(pcr_ticks)), now);
        let held = hold(release.at().unwrap(), now);
        if arrival >= first + interval {
            worst_hold = worst_hold.max(held);
            assert!(held <= 2 * jitter + tolerance, "PCR {k}: held {held} ns");
        }
        if release.event() == Some(PacerEvent::DriftRebased) {
            let delay = i128::from(pacer.stats().anchor.as_nanos()) - start - ideal(k);
            assert!(
                delay.abs() <= jitter + tolerance,
                "PCR {k}: anchor delay {delay} ns"
            );
            implied.push(delay);
        }
    }
    let stats = pacer.stats();
    assert_eq!(stats.reanchors, 0, "{stats:?}");
    assert!(stats.drift_rebases > 0, "{stats:?}");
    assert!(implied.len() > 1, "{implied:?}");
    assert!(worst_hold > 0);
}

#[test]
fn a_lag_that_grows_then_drains_never_reanchors() {
    let mut pacer = PcrPacer::new(cfg()).unwrap();
    let start: i128 = 10_000 * NS_PER_MS;
    let instant = |ns: i128| Instant::from_nanos(u64::try_from(ns).unwrap());
    let _ = pacer.observe(Some(pcr(0)), instant(start));
    let mut wall = start;
    for k in 1..=38 {
        wall += 60 * NS_PER_MS;
        let release = pacer.observe(Some(pcr(ticks(ms(k * GAP_MS)))), instant(wall));
        assert!(
            !matches!(release.event(), Some(PacerEvent::Reanchored(_))),
            "PCR {k}"
        );
    }
    assert_eq!(wall - start - 38 * 40 * NS_PER_MS, 760 * NS_PER_MS);
    let drain_start = wall;
    let mut caught_up = 0;
    for k in 39..=600 {
        let timeline = start + i128::from(k) * 40 * NS_PER_MS;
        let drained = drain_start + i128::from(k - 38) * 40 * NS_PER_MS * 10 / 11;
        let now = instant(drained.max(timeline));
        let release = pacer.observe(Some(pcr(ticks(ms(k * GAP_MS)))), now);
        assert!(
            !matches!(release.event(), Some(PacerEvent::Reanchored(_))),
            "PCR {k}"
        );
        assert_eq!(release.at(), Some(now), "PCR {k}");
        if drained <= timeline {
            caught_up += 1;
            assert_eq!(now, instant(timeline));
        }
    }
    assert!(caught_up > 100);
    assert_eq!(pacer.stats().reanchors, 0);
    assert_eq!(pacer.stats().anchor, instant(start));
}

#[test]
fn a_single_sample_window_never_moves_the_anchor() {
    let config = cfg().with_drift_rebase_interval(ms(500)).unwrap();
    let mut pacer = PcrPacer::new(config).unwrap();
    let start = Instant::from_millis(10_000);
    let _ = pacer.observe(Some(pcr(0)), start);
    let early = pacer.observe(Some(pcr(ticks(ms(600)))), at(start, ms(480)));
    assert_eq!(early.at(), Some(at(start, ms(600))));
    for wall in [1_200, 1_800, 2_400] {
        let now = at(start, ms(wall));
        let release = pacer.observe(Some(pcr(ticks(ms(wall)))), now);
        assert_eq!(release.event(), None, "{wall}");
        assert_eq!(release.at(), Some(now), "{wall}");
    }
    assert_eq!(pacer.stats().drift_rebases, 0);
    assert_eq!(pacer.stats().anchor, start);
}

#[test]
fn a_correction_before_instant_zero_is_clamped() {
    let config = cfg().with_drift_rebase_interval(ms(500)).unwrap();
    let mut pacer = PcrPacer::new(config).unwrap();
    let origin = ticks(Duration::from_secs(10));
    let _ = pacer.observe(Some(pcr(origin)), Instant::from_millis(10));
    let _ = pacer.observe(Some(pcr(origin + ticks(ms(900)))), Instant::from_millis(20));
    let _ = pacer.observe(Some(pcr(origin + ticks(ms(910)))), Instant::from_millis(30));
    let now = Instant::from_millis(510);
    let boundary = pacer.observe(Some(pcr(origin + ticks(ms(100)))), now);
    assert_eq!(boundary.event(), Some(PacerEvent::DriftRebased));
    assert_eq!(boundary.at(), Some(now));
    assert_eq!(pacer.stats().anchor, Instant::ZERO);
    let later = pacer.observe(
        Some(pcr(origin + ticks(ms(700)))),
        Instant::from_millis(590),
    );
    assert_eq!(later.at(), Some(Instant::from_millis(600)));
}

#[test]
fn latency_does_not_creep_across_many_drift_rebases() {
    let config = cfg().with_drift_rebase_interval(ms(200)).unwrap();
    let mut pacer = PcrPacer::new(config).unwrap();
    let mut rng = SplitMix(0x0C0F_FEE5);
    let start: i128 = 10_000 * NS_PER_MS;
    let gap = 40 * NS_PER_MS;
    let spread = 80 * NS_PER_MS;
    let mut previous = 0;
    let mut delays = Vec::new();
    for k in 0..10_000i128 {
        let arrival = (k * gap + rng.range(0, spread - gap) + rng.range(0, gap)).max(previous);
        previous = arrival;
        let now = Instant::from_nanos(u64::try_from(start + arrival).unwrap());
        let pcr_ticks = u64::try_from(k).unwrap() * ticks(ms(40));
        let release = pacer.observe(Some(pcr(pcr_ticks)), now);
        let held = hold(release.at().unwrap(), now);
        if arrival >= 200 * NS_PER_MS {
            assert!(held <= spread, "PCR {k}: held {held} ns");
        }
        if release.event() == Some(PacerEvent::DriftRebased) {
            let delay = i128::from(pacer.stats().anchor.as_nanos()) - start - k * gap;
            assert!(
                (0..=spread).contains(&delay),
                "PCR {k}: anchor delay {delay} ns"
            );
            delays.push(delay);
        }
    }
    assert!(delays.len() > 50, "{} rebases", delays.len());
    assert_eq!(pacer.stats().reanchors, 0);
    let early: i128 = delays[..20].iter().sum();
    let late: i128 = delays[delays.len() - 20..].iter().sum();
    assert!(late <= early + 20 * spread / 2, "early {early} late {late}");
}
