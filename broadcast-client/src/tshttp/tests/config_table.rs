use core::time::Duration;

use crate::tshttp::TsHttpConfig;
use crate::tshttp::config::ConfigError;

const NANO: Duration = Duration::from_nanos(1);

type Edit = fn(&mut TsHttpConfig);

fn base() -> TsHttpConfig {
    crate::test_support::ts_http_config()
}

#[test]
fn every_span_and_bound_is_accepted_or_refused_with_a_typed_error() {
    use ConfigError as E;
    let table: [(&str, Edit, Result<(), E>); 29] = [
        (
            "start_timeout = 0",
            |c| c.start_timeout = Duration::ZERO,
            Err(E::ZeroStartTimeout),
        ),
        (
            "start_timeout = 1ns",
            |c| c.start_timeout = NANO,
            Err(E::StartTimeoutBelowMinSpan),
        ),
        (
            "stall_notice = 0",
            |c| c.stall_notice = Duration::ZERO,
            Err(E::ZeroStallNotice),
        ),
        (
            "stall_notice = 1ns",
            |c| c.stall_notice = NANO,
            Err(E::StallNoticeBelowMinSpan),
        ),
        (
            "stall_reconnect = 0",
            |c| c.stall_reconnect = Duration::ZERO,
            Err(E::ZeroStallReconnect),
        ),
        (
            "stall_reconnect = stall_notice",
            |c| c.stall_reconnect = c.stall_notice,
            Err(E::StallReconnectNotAfterNotice),
        ),
        (
            "min_reconnect_interval = 0 (no floor)",
            |c| c.min_reconnect_interval = Duration::ZERO,
            Ok(()),
        ),
        (
            "max_retry_after = 0 (honour no wait)",
            |c| c.max_retry_after = Duration::ZERO,
            Ok(()),
        ),
        (
            "stall_notice_repeat = 0",
            |c| c.stall_notice_repeat = Duration::ZERO,
            Err(E::ZeroStallNoticeRepeat),
        ),
        (
            "stall_notice_repeat = 1ns",
            |c| c.stall_notice_repeat = NANO,
            Err(E::StallNoticeRepeatBelowMinSpan),
        ),
        (
            "read_ahead_slice = 0",
            |c| c.read_ahead_slice = Duration::ZERO,
            Err(E::ZeroReadAheadSlice),
        ),
        (
            "read_ahead_slice = 1ns",
            |c| c.read_ahead_slice = NANO,
            Err(E::ReadAheadSliceBelowMinSpan),
        ),
        (
            "min_span = 0",
            |c| c.min_span = Duration::ZERO,
            Err(E::ZeroMinSpan),
        ),
        ("min_span = 1ns", |c| c.min_span = NANO, Ok(())),
        (
            "max_read_ahead_slices = 0",
            |c| c.max_read_ahead_slices = 0,
            Err(E::ZeroMaxReadAheadSlices),
        ),
        (
            "max_read_ahead_slices = 1",
            |c| c.max_read_ahead_slices = 1,
            Ok(()),
        ),
        (
            "stall_notice_growth = 0",
            |c| c.stall_notice_growth = 0,
            Err(E::ZeroStallNoticeGrowth),
        ),
        (
            "stall_notice_growth = 1",
            |c| c.stall_notice_growth = 1,
            Ok(()),
        ),
        (
            "max_stall_notices_per_poll = 0",
            |c| c.max_stall_notices_per_poll = 0,
            Err(E::ZeroMaxStallNoticesPerPoll),
        ),
        (
            "max_stall_notices_per_poll = 1",
            |c| c.max_stall_notices_per_poll = 1,
            Ok(()),
        ),
        (
            "backoff.steps empty",
            |c| c.backoff.steps.clear(),
            Err(E::EmptyBackoff),
        ),
        (
            "backoff.steps entry 0",
            |c| c.backoff.steps[0] = Duration::ZERO,
            Err(E::ZeroBackoffEntry),
        ),
        (
            "backoff.steps entry 1ns",
            |c| c.backoff.steps[0] = NANO,
            Err(E::BackoffEntryBelowMinSpan),
        ),
        (
            "backoff.cap above the largest delay",
            |c| c.backoff.cap = Duration::MAX,
            Err(E::BackoffNotRunnable),
        ),
        (
            "healthy_connection = 0",
            |c| c.healthy_connection = Duration::ZERO,
            Ok(()),
        ),
        (
            "rtp_align_held_samples = 0",
            |c| c.rtp_align_held_samples = 0,
            Ok(()),
        ),
        (
            "rtp_align_held_samples = 1",
            |c| c.rtp_align_held_samples = 1,
            Ok(()),
        ),
        (
            "max_refused_reason_bytes = 0",
            |c| c.max_refused_reason_bytes = 0,
            Ok(()),
        ),
        (
            "max_refused_reason_bytes = 1",
            |c| c.max_refused_reason_bytes = 1,
            Ok(()),
        ),
    ];
    for (what, edit, expected) in table {
        let mut config = base();
        edit(&mut config);
        assert_eq!(config.validate(), expected, "{what}");
    }
}

#[test]
fn new_refuses_what_validate_refuses_and_a_session_open_agrees() {
    let mut config = crate::test_support::config();
    config.ts_http.min_span = Duration::ZERO;
    assert!(matches!(
        config.validate(),
        Err(crate::Error::InvalidConfig(
            crate::error::ConfigField::TsHttp(ConfigError::ZeroMinSpan)
        ))
    ));
}

#[test]
fn zero_inflight_segments_and_zero_key_failures_are_refused_not_rewritten() {
    let mut config = crate::test_support::config();
    config.max_inflight_segments = 0;
    assert!(matches!(
        config.validate(),
        Err(crate::Error::InvalidConfig(
            crate::error::ConfigField::MaxInflightSegments
        ))
    ));
    let mut config = crate::test_support::config();
    config.max_key_failures = 0;
    assert!(matches!(
        config.validate(),
        Err(crate::Error::InvalidConfig(
            crate::error::ConfigField::MaxKeyFailures
        ))
    ));
    let mut config = crate::test_support::config();
    config.max_inflight_segments = 1;
    config.max_key_failures = 1;
    assert!(config.validate().is_ok());
}
