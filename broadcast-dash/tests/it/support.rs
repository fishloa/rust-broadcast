use broadcast_dash::limits::Limits;

pub fn limits() -> Limits {
    Limits {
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
