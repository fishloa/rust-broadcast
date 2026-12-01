pub mod capture;
pub mod loopback;
pub mod synth;
pub mod world;

use core::time::Duration;

const UTC_TIMEOUT: Duration = Duration::from_secs(2);
const UTC_WAIT: Duration = Duration::from_secs(5);
const UTC_MAX_RTT: Duration = Duration::from_secs(2);
const UTC_RESYNC: Duration = Duration::from_secs(600);
const HOST_CLOCK_UNCERTAINTY: Duration = Duration::from_millis(500);
const EARLY_RETRY: Duration = Duration::from_millis(250);
const EARLY_RETRY_CAP: Duration = Duration::from_secs(1);
const EARLY_GRACE: Duration = Duration::from_secs(1);
const MIN_MPD_REFRESH: Duration = Duration::from_secs(1);
const MISSING_TAIL_MAX: Duration = Duration::from_millis(50);
const ROTATE_AFTER_FAILURES: u32 = 2;
const MAX_REMEMBERED_DONE: usize = 4096;
const FORCED_RESYNC_MIN_GAP: Duration = Duration::from_secs(30);
const MAX_SEGMENT_BYTES: usize = 64 << 20;
const MAX_INFLIGHT_SEGMENTS: usize = 4;
const MAX_SEGMENT_FAILURES: u32 = 8;
const MAX_INIT_FAILURES: u32 = 8;

pub fn dash_config() -> dash_runtime::client::DashConfig {
    dash_runtime::client::DashConfig {
        clock_policy: dash_runtime::client::DashClockPolicy::Auto,
        utc_timeout: UTC_TIMEOUT,
        utc_wait: UTC_WAIT,
        utc_max_rtt: UTC_MAX_RTT,
        utc_resync: Some(UTC_RESYNC),
        host_clock_uncertainty: HOST_CLOCK_UNCERTAINTY,
        live_delay: None,
        availability_margin: Duration::ZERO,
        early_retry: EARLY_RETRY,
        early_retry_cap: EARLY_RETRY_CAP,
        early_grace: EARLY_GRACE,
        min_mpd_refresh: MIN_MPD_REFRESH,
        use_availability_time_offset: false,
        cross_origin_urls: true,
        allow_scheme_downgrade: false,
        missing_tail_max: MISSING_TAIL_MAX,
        rotate_after_failures: ROTATE_AFTER_FAILURES,
        max_remembered_done: MAX_REMEMBERED_DONE,
        forced_resync_min_gap: FORCED_RESYNC_MIN_GAP,
    }
}

pub fn pull_limits() -> dash_runtime::client::PullLimits {
    dash_runtime::client::PullLimits {
        policy: broadcast_common::abr::Policy::default(),
        preferred_audio_language: None,
        limits: broadcast_dash::limits::Limits::default(),
        isobmff_limits: crate::collect::isobmff_limits(),
        max_segment_bytes: MAX_SEGMENT_BYTES,
        max_inflight_segments: MAX_INFLIGHT_SEGMENTS,
        max_segment_failures: MAX_SEGMENT_FAILURES,
        max_init_failures: MAX_INIT_FAILURES,
    }
}

pub fn ingest_config() -> dash_runtime::ingest::DashifIngestConfig {
    dash_runtime::ingest::DashifIngestConfig {
        max_object_bytes: 64 << 20,
        max_buffered_object_bytes: 8 << 20,
        buffered_budget_bytes: 64 << 20,
        isobmff_limits: crate::collect::isobmff_limits(),
    }
}
