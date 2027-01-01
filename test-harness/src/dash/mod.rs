pub mod capture;
pub mod goes_back;
pub mod loopback;
pub mod synth;
pub mod timeline;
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
    dash_runtime::client::DashConfig::new(
        dash_runtime::client::DashTimings::for_profile(broadcast_core::Profile::Headend)
            .with_utc_timeout(UTC_TIMEOUT)
            .with_utc_wait(UTC_WAIT)
            .with_utc_max_rtt(UTC_MAX_RTT)
            .with_utc_resync(Some(UTC_RESYNC))
            .with_host_clock_uncertainty(HOST_CLOCK_UNCERTAINTY)
            .with_availability_margin(Duration::ZERO)
            .with_early_retry(EARLY_RETRY)
            .with_early_retry_cap(EARLY_RETRY_CAP)
            .with_early_grace(EARLY_GRACE)
            .with_min_mpd_refresh(MIN_MPD_REFRESH)
            .with_missing_tail_max(MISSING_TAIL_MAX)
            .with_forced_resync_min_gap(FORCED_RESYNC_MIN_GAP)
            .with_http_ntp_resolution(Duration::from_millis(1)),
        dash_runtime::client::DashBounds::for_profile(broadcast_core::Profile::Headend)
            .with_rotate_after_failures(ROTATE_AFTER_FAILURES)
            .with_max_remembered_done(MAX_REMEMBERED_DONE)
            .with_address(
                dash_runtime::limits::AddressBounds::for_profile(broadcast_core::Profile::Headend)
                    .with_max_timeline_segments(1_000_000)
                    .with_max_base_candidates(64),
            )
            .with_utc_max_body_bytes(4096),
    )
}

pub fn pull_limits() -> dash_runtime::client::PullLimits {
    dash_runtime::client::PullLimits::for_profile(broadcast_core::Profile::Headend)
        .with_policy(broadcast_net::abr::Policy::default())
        .with_preferred_audio_language(None)
        .with_limits(crate::limits::dash())
        .with_isobmff_limits(crate::collect::isobmff_limits())
        .with_max_segment_bytes(MAX_SEGMENT_BYTES)
        .with_max_inflight_segments(MAX_INFLIGHT_SEGMENTS)
        .with_max_segment_failures(MAX_SEGMENT_FAILURES)
        .with_max_init_failures(MAX_INIT_FAILURES)
}
