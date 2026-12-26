pub fn vp9() -> broadcast_bitstream::vp9::Vp9Limits {
    broadcast_bitstream::vp9::Vp9Limits::for_profile(broadcast_core::Profile::Headend)
}

pub fn av1() -> broadcast_bitstream::av1::Av1Limits {
    broadcast_bitstream::av1::Av1Limits::for_profile(broadcast_core::Profile::Headend)
}

pub fn hls() -> broadcast_hls::limits::Limits {
    broadcast_hls::limits::Limits::for_profile(broadcast_core::Profile::Headend)
        .with_max_playlist_bytes(4 << 20)
        .with_max_segments(1_000_000)
        .with_max_segment_bytes(64 << 20)
}

pub fn dash() -> broadcast_dash::limits::Limits {
    broadcast_dash::limits::Limits::for_profile(broadcast_core::Profile::Headend)
        .with_max_bytes(4 << 20)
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

pub fn xml() -> broadcast_common::xml_chars::XmlLimits {
    broadcast_common::xml_chars::XmlLimits::for_profile(broadcast_core::Profile::Headend)
        .with_max_bytes(4 << 20)
        .with_max_depth(32)
        .with_max_elements(100_000)
        .with_max_attribute_bytes(8 * 1024)
        .with_max_attributes(256)
}

pub const SMOOTH_MAX_CHUNK_RUN: usize = 100_000;
pub const SMOOTH_MAX_CODEC_PRIVATE_DATA_HEX_LEN: usize = 65_536;

pub fn smooth_limits() -> broadcast_smooth::SmoothLimits {
    broadcast_smooth::SmoothLimits::for_profile(broadcast_core::Profile::Headend)
        .with_xml(xml().with_max_attribute_bytes(2 * SMOOTH_MAX_CODEC_PRIVATE_DATA_HEX_LEN))
        .with_max_chunk_run(SMOOTH_MAX_CHUNK_RUN)
        .with_max_codec_private_data_hex_len(SMOOTH_MAX_CODEC_PRIVATE_DATA_HEX_LEN)
}

pub fn smooth_tuning() -> smooth_runtime::SmoothTuning {
    smooth_runtime::SmoothTuning::for_profile(broadcast_core::Profile::Headend)
        .with_manifest(smooth_limits())
        .with_live_join_fragments(2)
        .with_max_fragment_failures(5)
        .with_max_manifest_failures(5)
        .with_max_refresh_misses(5)
        .with_max_held_bytes(32 << 20)
        .with_max_fragment_bytes(16 << 20)
        .with_max_plan_len(10_000)
        .with_max_streams(32)
        .with_max_chunks(800_000)
        .with_refresh_min(std::time::Duration::from_millis(500))
        .with_refresh_max(std::time::Duration::from_secs(5))
}

pub fn ts_max_pcr_fill() -> std::time::Duration {
    std::time::Duration::from_secs(10)
}

pub fn ts_hls_timings() -> transmux::TsHlsTimings {
    transmux::TsHlsTimings::for_profile(broadcast_core::Profile::Headend)
        .with_max_pcr_fill(ts_max_pcr_fill())
        .with_catch_up_hold(std::time::Duration::from_secs(1))
}
