//! The bounds the client examples pass. Every number is the caller's: the
//! library chooses none.

use core::num::{NonZeroU32, NonZeroUsize};
use core::time::Duration;

use hls_runtime::client::{ClientBounds, HlsClient, HlsClientConfig};
use url::Url;

const MIB: usize = 1 << 20;

/// A client for `playlist` with bounds sized for the committed fixtures.
pub fn client(playlist: Url) -> HlsClient {
    let ts_limits = transmux::TsDemuxLimits::for_profile(broadcast_core::Profile::Headend)
        .with_max_pes_unit_bytes(NonZeroUsize::MAX)
        .with_max_probe_backlog_bytes(4 * MIB)
        .with_max_probe_backlog_total_bytes(64 * MIB)
        .with_max_unattributed_bytes(4 * MIB)
        .with_max_degraded_events(MIB)
        .with_max_programs(512)
        .with_max_es_pids(2048)
        .with_max_pes_total_bytes(64 * MIB)
        .with_damaged_units(transmux::UnitLossPolicy::Drop);
    HlsClient::new(
        HlsClientConfig::new(
            playlist,
            ts_limits,
            broadcast_hls::limits::Limits::for_profile(broadcast_core::Profile::Headend)
                .with_max_playlist_bytes(4 * MIB)
                .with_max_segments(1_000_000)
                .with_max_segment_bytes(64 * MIB),
            ClientBounds::for_profile(broadcast_core::Profile::Headend)
                .with_max_pending_keyed_bytes(MIB)
                .with_max_pending_demux_bytes(MIB)
                .with_max_pending_errors(16)
                .with_max_init_slots(8)
                .with_max_init_bytes(MIB)
                .with_max_reported_diagnostics(64)
                .with_max_reload_wait(Duration::from_secs(10))
                .with_reload_divisor(NonZeroU32::MIN.saturating_add(1))
                .with_demux_feed_bytes(NonZeroUsize::MIN.saturating_add(65_535))
                .with_max_outstanding_resource_fetches(NonZeroUsize::MIN.saturating_add(31))
                .with_max_segment_failures(3)
                .with_max_playlist_failures(broadcast_net::backoff::RetryLimit::AtMost(
                    core::num::NonZeroU32::new(3).unwrap(),
                )),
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
        .with_max_queued_output_bytes(NonZeroUsize::MAX),
    )
}

/// The last path segment of `url`: the fixture file a request names.
pub fn file_name(url: &Url) -> &str {
    url.path_segments()
        .and_then(|mut segments| segments.next_back())
        .unwrap_or("")
}
