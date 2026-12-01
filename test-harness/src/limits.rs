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
