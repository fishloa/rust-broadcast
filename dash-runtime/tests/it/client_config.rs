//! `DashConfig` defaults and validation (`docs/dash-runtime/DESIGN.md` 6.4).

use core::time::Duration;

use dash_runtime::client::config::{DashClockPolicy, DashConfig};

fn secs(n: u64) -> Duration {
    Duration::from_secs(n)
}

fn field(cfg: &DashConfig) -> Option<&'static str> {
    cfg.validate().err().map(|e| e.field)
}

#[test]
fn the_harness_config_is_valid() {
    assert_eq!(test_harness::dash::dash_config().validate(), Ok(()));
}

#[test]
fn every_zero_timeout_and_period_is_rejected_by_name() {
    type Set = fn(&mut DashConfig);
    let cases: [(&str, Set); 8] = [
        ("rotate_after_failures", |c| c.rotate_after_failures = 0),
        ("max_remembered_done", |c| c.max_remembered_done = 0),
        ("utc_timeout", |c| c.utc_timeout = Duration::ZERO),
        ("utc_wait", |c| c.utc_wait = Duration::ZERO),
        ("utc_max_rtt", |c| c.utc_max_rtt = Duration::ZERO),
        ("utc_resync", |c| c.utc_resync = Some(Duration::ZERO)),
        ("early_retry", |c| c.early_retry = Duration::ZERO),
        ("min_mpd_refresh", |c| c.min_mpd_refresh = Duration::ZERO),
    ];
    for (name, set) in cases {
        let mut cfg = test_harness::dash::dash_config();
        set(&mut cfg);
        assert_eq!(field(&cfg), Some(name), "{name}");
    }
}

#[test]
fn zero_is_a_valid_value_where_it_means_none() {
    let mut cfg = test_harness::dash::dash_config();
    cfg.availability_margin = Duration::ZERO;
    cfg.early_grace = Duration::ZERO;
    cfg.host_clock_uncertainty = Duration::ZERO;
    cfg.live_delay = Some(Duration::ZERO);
    assert_eq!(cfg.validate(), Ok(()));
    cfg.utc_resync = None;
    assert_eq!(cfg.validate(), Ok(()), "None never re-syncs on age");
}

#[test]
fn the_largest_value_is_accepted_for_every_numeric_field() {
    let mut cfg = test_harness::dash::dash_config();
    cfg.utc_timeout = Duration::MAX;
    cfg.utc_wait = Duration::MAX;
    cfg.utc_max_rtt = Duration::MAX;
    cfg.utc_resync = Some(Duration::MAX);
    cfg.host_clock_uncertainty = Duration::MAX;
    cfg.live_delay = Some(Duration::MAX);
    cfg.availability_margin = Duration::MAX;
    cfg.early_retry = Duration::MAX;
    cfg.early_grace = Duration::MAX;
    cfg.min_mpd_refresh = Duration::MAX;
    assert_eq!(cfg.validate(), Ok(()));
}

#[test]
fn the_ladder_wait_may_not_be_shorter_than_one_request() {
    let mut cfg = test_harness::dash::dash_config();
    cfg.utc_timeout = secs(3);
    cfg.utc_wait = secs(3);
    assert_eq!(cfg.validate(), Ok(()), "equal is allowed");
    cfg.utc_wait = secs(3) - Duration::from_micros(1);
    assert_eq!(field(&cfg), Some("utc_wait"));
}

#[test]
fn a_zero_timeout_is_reported_before_the_combination_rule() {
    let mut cfg = test_harness::dash::dash_config();
    cfg.utc_timeout = Duration::ZERO;
    cfg.utc_wait = Duration::ZERO;
    assert_eq!(field(&cfg), Some("utc_timeout"));
}

#[test]
fn the_non_boolean_policy_and_flags_never_invalidate() {
    for policy in [DashClockPolicy::Auto, DashClockPolicy::PreferHost] {
        for toa in [false, true] {
            for cross in [false, true] {
                let mut cfg = test_harness::dash::dash_config();
                cfg.clock_policy = policy;
                cfg.use_availability_time_offset = toa;
                cfg.cross_origin_urls = cross;
                assert_eq!(cfg.validate(), Ok(()));
            }
        }
    }
}

#[test]
fn clock_policy_labels() {
    assert_eq!(DashClockPolicy::Auto.name(), "auto");
    assert_eq!(DashClockPolicy::PreferHost.name(), "prefer_host");
    assert_eq!(DashClockPolicy::Auto.to_string(), "auto");
    assert_eq!(DashClockPolicy::PreferHost.to_string(), "prefer_host");
    assert_eq!(DashClockPolicy::default(), DashClockPolicy::Auto);
}

#[test]
fn the_error_names_the_offending_field() {
    let mut cfg = test_harness::dash::dash_config();
    cfg.utc_resync = Some(Duration::ZERO);
    let err = cfg.validate().unwrap_err();
    assert_eq!(err.field, "utc_resync");
}
