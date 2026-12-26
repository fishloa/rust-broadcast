use core::time::Duration;

use super::{DashBounds, DashConfig, DashTimings, PullLimits};

pub(crate) fn dash_config() -> DashConfig {
    DashConfig::new(
        DashTimings {
            utc_timeout: Duration::from_secs(2),
            utc_wait: Duration::from_secs(5),
            utc_max_rtt: Duration::from_secs(2),
            utc_resync: Some(Duration::from_secs(600)),
            host_clock_uncertainty: Duration::from_millis(500),
            availability_margin: Duration::ZERO,
            early_retry: Duration::from_millis(250),
            early_retry_cap: Duration::from_secs(1),
            early_grace: Duration::from_secs(1),
            min_mpd_refresh: Duration::from_secs(1),
            missing_tail_max: Duration::from_millis(50),
            forced_resync_min_gap: Duration::from_secs(30),
            max_doubt: Duration::from_secs(120),
            http_ntp_resolution: Duration::from_millis(1),
        },
        DashBounds {
            rotate_after_failures: 2,
            max_remembered_done: 4096,
            address: crate::limits::AddressBounds {
                max_timeline_segments: 1_000_000,
                max_base_candidates: 64,
            },
            utc_max_body_bytes: 4096,
            max_imported_mpds: 4,
            alternative_mpd_attempts: 3,
            max_alternative_events: 64,
        },
    )
}

pub(crate) fn pull_limits() -> PullLimits {
    PullLimits {
        policy: broadcast_net::abr::Policy::default(),
        preferred_audio_language: None,
        limits: test_harness::limits::dash(),
        isobmff_limits: isobmff::Limits::for_profile(broadcast_core::Profile::Headend)
            .with_max_depth(16)
            .with_max_moov_bytes(256 << 20)
            .with_max_samples_per_track(50_000_000)
            .with_max_sample_bytes(64 << 20)
            .with_max_fragment_bytes(64 << 20)
            .with_max_metadata_item_bytes(16 << 20)
            .with_max_items(u32::MAX)
            .with_max_properties(u32::MAX)
            .with_max_references(u32::MAX)
            .with_max_fragment_samples(u64::MAX)
            .with_max_item_ranges(u64::MAX)
            .with_max_zero_width_trun_samples(1 << 20)
            .with_max_remembered_indexes(16)
            .with_max_carried_box_bytes(0)
            .with_max_resync_scan_bytes(u64::MAX)
            .with_max_mdat_ranges_per_fragment(1 << 16)
            .with_max_top_level_boxes(1 << 20),
        max_segment_bytes: 64 << 20,
        max_inflight_segments: 4,
        max_segment_failures: 8,
        max_init_failures: 8,
        max_queued_output_bytes: core::num::NonZeroUsize::MAX,
    }
}
