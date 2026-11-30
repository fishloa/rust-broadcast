use isobmff::Limits;

/// Caps small enough that a hostile table cannot allocate its way out of the
/// fuzzer's own budget; each target overrides the few it is about.
pub fn base() -> Limits {
    Limits {
        max_depth: 8,
        max_moov_bytes: 1 << 20,
        max_samples_per_track: 1 << 16,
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
    }
}
