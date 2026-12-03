use super::TsHttpClient;
use broadcast_core::stage::Instant;
use std::time::Duration;

/// `ms` on the tshttp policy's millisecond clock, as the session's `now`.
fn ts(ms: u64) -> Instant {
    Instant::from_millis(ms)
}

const BACKOFF_WITH_ZERO: [Duration; 3] = [
    Duration::from_millis(2_000),
    Duration::ZERO,
    Duration::from_millis(8_000),
];

#[test]
fn a_zero_backoff_entry_is_refused() {
    let config =
        crate::test_support::ts_http_config().with_backoff(broadcast_net::backoff::BackoffSteps {
            steps: BACKOFF_WITH_ZERO.to_vec(),
            cap: Duration::from_millis(10_000),
        });
    assert!(
        matches!(
            config.validate(),
            Err(crate::tshttp::config::ConfigError::ZeroBackoffEntry)
        ),
        "a 0 ms backoff spins"
    );
    assert!(matches!(
        TsHttpClient::try_with_seed("u", config, ts(0), ts(0).as_millis()),
        Err(crate::tshttp::config::ConfigError::ZeroBackoffEntry)
    ));
    assert_eq!(
        crate::test_support::ts_http_config().validate(),
        Ok(()),
        "a valid configuration is accepted"
    );
}

#[test]
fn a_zero_backoff_entry_never_reaches_a_client_that_could_reconnect_back_to_back() {
    let config =
        crate::test_support::ts_http_config().with_backoff(broadcast_net::backoff::BackoffSteps {
            steps: vec![Duration::ZERO, Duration::ZERO],
            cap: Duration::from_millis(10_000),
        });
    assert!(matches!(
        TsHttpClient::try_with_seed("u", config, ts(0), ts(0).as_millis()),
        Err(crate::tshttp::config::ConfigError::ZeroBackoffEntry)
    ));
}
