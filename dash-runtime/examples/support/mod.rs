use core::time::Duration;

pub fn dash_config() -> dash_runtime::client::DashConfig {
    dash_runtime::client::DashConfig::new(
        dash_runtime::client::DashTimings::for_profile(broadcast_core::Profile::Headend)
            .with_utc_timeout(Duration::from_secs(2))
            .with_utc_wait(Duration::from_secs(5))
            .with_utc_max_rtt(Duration::from_secs(2))
            .with_utc_resync(Some(Duration::from_secs(600)))
            .with_host_clock_uncertainty(Duration::from_millis(500))
            .with_availability_margin(Duration::ZERO)
            .with_early_retry(Duration::from_millis(250))
            .with_early_retry_cap(Duration::from_secs(1))
            .with_early_grace(Duration::from_secs(1))
            .with_min_mpd_refresh(Duration::from_secs(1))
            .with_missing_tail_max(Duration::from_millis(50))
            .with_forced_resync_min_gap(Duration::from_secs(30))
            .with_http_ntp_resolution(Duration::from_millis(1)),
        dash_runtime::client::DashBounds::for_profile(broadcast_core::Profile::Headend)
            .with_rotate_after_failures(2)
            .with_max_remembered_done(4096)
            .with_address(
                dash_runtime::limits::AddressBounds::for_profile(broadcast_core::Profile::Headend)
                    .with_max_timeline_segments(1_000_000)
                    .with_max_base_candidates(64),
            )
            .with_utc_max_body_bytes(4096),
    )
}

pub const MPD_BYTES: u64 = 4 << 20;

pub fn mpd_limits() -> broadcast_dash::limits::Limits {
    broadcast_dash::limits::Limits::for_profile(broadcast_core::Profile::Headend)
        .with_max_bytes(MPD_BYTES as usize)
        .with_max_depth(32)
        .with_max_elements(100_000)
        .with_max_attribute_bytes(8 * 1024)
        .with_max_attributes(256)
        .with_max_periods(1_000)
        .with_max_adaptation_sets(1_000)
        .with_max_representations(1_000)
        .with_max_timeline_entries(100_000)
        .with_max_base_urls(64)
        .with_max_segment_urls(100_000)
}

pub fn pull_limits() -> dash_runtime::client::PullLimits {
    dash_runtime::client::PullLimits::for_profile(broadcast_core::Profile::Headend)
        .with_policy(broadcast_net::abr::Policy::default())
        .with_preferred_audio_language(None)
        .with_limits(mpd_limits())
        .with_isobmff_limits(
            isobmff::Limits::for_profile(broadcast_core::Profile::Headend)
                .with_max_depth(16)
                .with_max_moov_bytes(1 << 20)
                .with_max_samples_per_track(1 << 20)
                .with_max_sample_bytes(1 << 20)
                .with_max_fragment_bytes(1 << 20)
                .with_max_metadata_item_bytes(1 << 20)
                .with_max_items(1 << 12)
                .with_max_properties(1 << 12)
                .with_max_references(1 << 12)
                .with_max_fragment_samples(1 << 20)
                .with_max_item_ranges(1 << 12)
                .with_max_zero_width_trun_samples(1 << 16)
                .with_max_remembered_indexes(16)
                .with_max_carried_box_bytes(0)
                .with_max_resync_scan_bytes(1 << 20)
                .with_max_mdat_ranges_per_fragment(1 << 10)
                .with_max_top_level_boxes(1 << 16),
        )
        .with_max_segment_bytes(64 << 20)
        .with_max_inflight_segments(4)
        .with_max_segment_failures(8)
        .with_max_init_failures(8)
}
