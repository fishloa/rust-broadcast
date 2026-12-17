//! Scenario tests for the PCR pacer, against the public API only.

use core::time::Duration;

use broadcast_common::clock33::{Clock27, PCR_HZ};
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
    for (delta, forward) in [
        (ticks(Duration::from_millis(1_500)), true),
        (
            u64::try_from(
                (u128::from(PCR_HZ) * 3_000_000_000 / 1_000_000_000)
                    .saturating_sub(u128::from(ticks(Duration::from_millis(1_500)))),
            )
            .unwrap(),
            false,
        ),
    ] {
        let mut pacer = PcrPacer::new(cfg()).unwrap();
        let anchor = Instant::from_millis(6_000);
        let first = pcr(10_000_000);
        let _ = pacer.observe(Some(first), anchor);
        let second = pcr(first.ticks().wrapping_add(delta) % (8_589_934_592 * 300));
        let release = pacer.observe(Some(second), at(anchor, Duration::from_millis(20)));
        assert!(
            matches!(release.event(), Some(PacerEvent::Reanchored(ReanchorCause::PcrStep { from, to })) if from == first && to == second),
            "{delta}, forward={forward}"
        );
        assert_eq!(release.at(), Some(at(anchor, Duration::from_millis(20))));
        assert_eq!(pacer.stats().reanchors, 1);
    }
}

#[test]
fn wrap_is_seamless_without_event_or_reanchor() {
    let mut pacer = PcrPacer::new(cfg()).unwrap();
    let anchor = Instant::from_millis(7_000);
    let near_wrap = 8_589_934_592 * 300 - ticks(Duration::from_millis(50));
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
            .with_behind_threshold(Duration::from_millis(20))
            .unwrap()
            .with_pcr_step_max(Duration::from_millis(30))
            .unwrap()
            .with_max_anchor_offset(Duration::from_millis(50))
            .unwrap()
            .with_pcr_step_max(Duration::from_millis(100))
            .is_err()
    );
}
