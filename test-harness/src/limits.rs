pub fn hls() -> broadcast_hls::limits::Limits {
    broadcast_hls::limits::Limits {
        max_playlist_bytes: 4 << 20,
        max_segments: 1_000_000,
        max_segment_bytes: 64 << 20,
    }
}

pub fn dash() -> broadcast_dash::limits::Limits {
    broadcast_dash::limits::Limits {
        max_bytes: 4 << 20,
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

pub fn xml() -> broadcast_common::xml_chars::XmlLimits {
    broadcast_common::xml_chars::XmlLimits {
        max_bytes: 4 << 20,
        max_depth: 32,
        max_elements: 100_000,
        max_attribute_bytes: 8 * 1024,
        max_attributes: 256,
    }
}

pub fn smooth_xml() -> broadcast_common::xml_chars::XmlLimits {
    broadcast_common::xml_chars::XmlLimits {
        max_attribute_bytes: 2 * broadcast_smooth::MAX_CODEC_PRIVATE_DATA_HEX_LEN,
        ..xml()
    }
}

pub fn smooth_tuning() -> smooth_runtime::SmoothTuning {
    smooth_runtime::SmoothTuning {
        manifest_xml: smooth_xml(),
        live_join_fragments: 2,
        max_fragment_failures: 5,
        max_manifest_failures: 5,
        max_refresh_misses: 5,
        max_held_bytes: 32 << 20,
        max_fragment_bytes: 16 << 20,
        max_plan_len: 10_000,
        refresh_min: std::time::Duration::from_millis(500),
        refresh_max: std::time::Duration::from_secs(5),
    }
}
