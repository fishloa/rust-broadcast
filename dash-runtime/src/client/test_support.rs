use core::time::Duration;

use super::{DashClockPolicy, DashConfig, PullLimits};

pub(crate) fn dash_config() -> DashConfig {
    DashConfig {
        clock_policy: DashClockPolicy::Auto,
        utc_timeout: Duration::from_secs(2),
        utc_wait: Duration::from_secs(5),
        utc_max_rtt: Duration::from_secs(2),
        utc_resync: Some(Duration::from_secs(600)),
        host_clock_uncertainty: Duration::from_millis(500),
        live_delay: None,
        availability_margin: Duration::ZERO,
        early_retry: Duration::from_millis(250),
        early_retry_cap: Duration::from_secs(1),
        early_grace: Duration::from_secs(1),
        min_mpd_refresh: Duration::from_secs(1),
        use_availability_time_offset: false,
        cross_origin_urls: true,
        allow_scheme_downgrade: false,
        missing_tail_max: Duration::from_millis(50),
        rotate_after_failures: 2,
        max_remembered_done: 4096,
        forced_resync_min_gap: Duration::from_secs(30),
    }
}

pub(crate) fn pull_limits() -> PullLimits {
    PullLimits {
        policy: broadcast_common::abr::Policy::default(),
        preferred_audio_language: None,
        limits: broadcast_dash::limits::Limits::default(),
        isobmff_limits: isobmff::Limits {
            max_depth: 16,
            max_moov_bytes: 256 << 20,
            max_samples_per_track: 50_000_000,
            max_sample_bytes: 64 << 20,
            max_fragment_bytes: 64 << 20,
            max_metadata_item_bytes: 16 << 20,
            max_items: u32::MAX,
            max_properties: u32::MAX,
            max_references: u32::MAX,
            max_fragment_samples: u64::MAX,
            max_item_ranges: u64::MAX,
            max_zero_width_trun_samples: 1 << 20,
            max_remembered_indexes: 16,
            max_carried_box_bytes: 0,
            max_resync_scan_bytes: u64::MAX,
            max_mdat_ranges_per_fragment: 1 << 16,
            max_top_level_boxes: 1 << 20,
        },
        max_segment_bytes: 64 << 20,
        max_inflight_segments: 4,
        max_segment_failures: 8,
        max_init_failures: 8,
    }
}
