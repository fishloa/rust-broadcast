use core::time::Duration;

pub fn dash_config() -> dash_runtime::client::DashConfig {
    dash_runtime::client::DashConfig::new(
        dash_runtime::client::DashTimings {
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
            http_ntp_resolution: Duration::from_millis(1),
        },
        dash_runtime::client::DashBounds {
            rotate_after_failures: 2,
            max_remembered_done: 4096,
            address: dash_runtime::limits::AddressBounds {
                max_timeline_segments: 1_000_000,
                max_base_candidates: 64,
            },
            utc_max_body_bytes: 4096,
        },
    )
}

pub const MPD_BYTES: u64 = 4 << 20;

pub fn mpd_limits() -> broadcast_dash::limits::Limits {
    broadcast_dash::limits::Limits {
        max_bytes: MPD_BYTES as usize,
        max_depth: 32,
        max_elements: 100_000,
        max_attribute_bytes: 8 * 1024,
        max_attributes: 256,
        max_periods: 1_000,
        max_adaptation_sets: 1_000,
        max_representations: 1_000,
        max_timeline_entries: 100_000,
        max_base_urls: 64,
        max_segment_urls: 100_000,
    }
}

pub fn pull_limits() -> dash_runtime::client::PullLimits {
    dash_runtime::client::PullLimits {
        policy: broadcast_net::abr::Policy::default(),
        preferred_audio_language: None,
        limits: mpd_limits(),
        isobmff_limits: isobmff::Limits {
            max_depth: 16,
            max_moov_bytes: 1 << 20,
            max_samples_per_track: 1 << 20,
            max_sample_bytes: 1 << 20,
            max_fragment_bytes: 1 << 20,
            max_metadata_item_bytes: 1 << 20,
            max_items: 1 << 12,
            max_properties: 1 << 12,
            max_references: 1 << 12,
            max_fragment_samples: 1 << 20,
            max_item_ranges: 1 << 12,
            max_zero_width_trun_samples: 1 << 16,
            max_remembered_indexes: 16,
            max_carried_box_bytes: 0,
            max_resync_scan_bytes: 1 << 20,
            max_mdat_ranges_per_fragment: 1 << 10,
            max_top_level_boxes: 1 << 16,
        },
        max_segment_bytes: 64 << 20,
        max_inflight_segments: 4,
        max_segment_failures: 8,
        max_init_failures: 8,
    }
}
