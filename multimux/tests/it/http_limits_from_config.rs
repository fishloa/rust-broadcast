//! #2948: `HttpLimits::from(&Config)` is the only path by which the
//! operator's concurrency, body-size and timeout knobs reach the server, so
//! every field is asserted against the config it came from.

use std::time::Duration;

use multimux::config::Config;
use multimux::error::ConfigField;
use multimux::origin::{
    DEFAULT_H2_IDLE_TIMEOUT, DEFAULT_IDLE_WRITE_TIMEOUT, DEFAULT_MAX_CONCURRENT_REQUESTS_PER_IP,
    DEFAULT_MAX_REQUEST_BODY_BYTES, DEFAULT_QUEUE_TIMEOUT, DEFAULT_REQUEST_TIMEOUT, HttpLimits,
};

fn config_from_json(json: &str) -> Config {
    serde_json::from_str(json).expect("a valid config")
}

#[test]
fn every_http_limit_comes_from_the_config() {
    let cfg = config_from_json(
        r#"{
            "request_timeout_secs": 7.0,
            "max_concurrent_requests": 3,
            "max_concurrent_requests_per_ip": 2,
            "max_blocking_reloads_per_route": 5,
            "max_request_body_bytes": 123,
            "concurrency_queue_timeout_secs": 9.0,
            "idle_write_timeout_secs": 11.0,
            "h2_idle_timeout_secs": 13.0
        }"#,
    );
    let limits = HttpLimits::from(&cfg);
    assert_eq!(limits.request_timeout, Duration::from_secs(7));
    assert_eq!(limits.max_concurrent_requests, 3);
    assert_eq!(limits.max_concurrent_requests_per_ip, 2);
    assert_eq!(limits.max_blocking_reloads_per_route, 5);
    assert_eq!(limits.max_request_body_bytes, 123);
    assert_eq!(limits.queue_timeout, Duration::from_secs(9));
    assert_eq!(limits.idle_write_timeout, Duration::from_secs(11));
    assert_eq!(limits.h2_idle_timeout, Duration::from_secs(13));
}

#[test]
fn zero_timeouts_fall_back_to_the_documented_defaults() {
    let cfg = config_from_json(
        r#"{
            "request_timeout_secs": 0.0,
            "concurrency_queue_timeout_secs": 0.0,
            "idle_write_timeout_secs": 0.0,
            "h2_idle_timeout_secs": 0.0,
            "max_concurrent_requests_per_ip": 0
        }"#,
    );
    let limits = HttpLimits::from(&cfg);
    assert_eq!(limits.request_timeout, DEFAULT_REQUEST_TIMEOUT);
    assert_eq!(limits.request_timeout, Duration::from_secs(10));
    assert_eq!(limits.queue_timeout, DEFAULT_QUEUE_TIMEOUT);
    assert_eq!(limits.queue_timeout, Duration::from_secs(5));
    assert_eq!(limits.idle_write_timeout, DEFAULT_IDLE_WRITE_TIMEOUT);
    assert_eq!(limits.h2_idle_timeout, DEFAULT_H2_IDLE_TIMEOUT);
    assert_eq!(
        limits.max_concurrent_requests_per_ip,
        DEFAULT_MAX_CONCURRENT_REQUESTS_PER_IP
    );
    assert_eq!(DEFAULT_MAX_REQUEST_BODY_BYTES, 16_384);
}

#[test]
fn zero_request_bounds_are_rejected_by_validation() {
    let mut cfg = config_from_json(
        r#"{"routes":[{"name":"cam1","input":{"type":"rtsp","url":"rtsp://host/stream"}}]}"#,
    );
    cfg.idle_write_timeout = Duration::ZERO;
    let err = cfg.validate().expect_err("a zero idle deadline is invalid");
    assert!(
        format!("{err:?}").contains("IdleWriteTimeoutSecs"),
        "validation must name the field: {err:?}"
    );
    assert_eq!(
        ConfigField::IdleWriteTimeoutSecs.name(),
        "idle_write_timeout_secs"
    );

    let mut cfg = config_from_json(
        r#"{"routes":[{"name":"cam1","input":{"type":"rtsp","url":"rtsp://host/stream"}}]}"#,
    );
    cfg.max_concurrent_requests_per_ip = Some(0);
    let err = cfg
        .validate()
        .expect_err("a zero per-peer request share is invalid");
    assert!(
        format!("{err:?}").contains("MaxConcurrentRequestsPerIp"),
        "validation must name the field: {err:?}"
    );

    let mut cfg = config_from_json(
        r#"{"routes":[{"name":"cam1","input":{"type":"rtsp","url":"rtsp://host/stream"}}]}"#,
    );
    cfg.h2_idle_timeout = Duration::ZERO;
    let err = cfg
        .validate()
        .expect_err("a zero h2 idle deadline is invalid");
    assert!(
        format!("{err:?}").contains("H2IdleTimeoutSecs"),
        "validation must name the field: {err:?}"
    );

    let mut cfg = config_from_json(
        r#"{"routes":[{"name":"cam1","input":{"type":"rtsp","url":"rtsp://host/stream"}}]}"#,
    );
    cfg.max_concurrent_requests = 8;
    cfg.max_concurrent_requests_per_ip = Some(9);
    let err = cfg
        .validate()
        .expect_err("the per-peer share must not exceed the pool");
    assert!(
        format!("{err:?}").contains("MaxConcurrentRequestsPerIp"),
        "validation must name the field: {err:?}"
    );
}

#[test]
fn an_omitted_per_ip_share_follows_a_small_global_bound() {
    let cfg = config_from_json(
        r#"{
        "max_concurrent_requests": 32,
        "routes": [{"name":"cam1","input":{"type":"rtsp","url":"rtsp://host/stream"}}]
    }"#,
    );
    cfg.validate()
        .expect("a config that used to be valid still starts");
    let limits = HttpLimits::from(&cfg);
    assert_eq!(limits.max_concurrent_requests, 32);
    assert_eq!(
        limits.max_concurrent_requests_per_ip, 32,
        "the omitted share follows the smaller global bound"
    );
}
