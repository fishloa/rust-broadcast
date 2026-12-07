//! The caps the examples read under. A library never picks these: each
//! application states what it is willing to hold for a file it did not write.

use isobmff::Limits;

const MIB: u64 = 1 << 20;

pub fn limits() -> Limits {
    Limits::for_profile(broadcast_core::Profile::Headend)
        .with_max_depth(16)
        .with_max_moov_bytes(256 * MIB)
        .with_max_samples_per_track(50_000_000)
        .with_max_sample_bytes(64 << 20)
        .with_max_fragment_bytes(64 * MIB)
        .with_max_metadata_item_bytes(16 * MIB)
        .with_max_items(1 << 20)
        .with_max_properties(1 << 20)
        .with_max_references(1 << 20)
        .with_max_fragment_samples(1 << 26)
        .with_max_item_ranges(1 << 20)
        .with_max_zero_width_trun_samples(1 << 20)
        .with_max_remembered_indexes(16)
        .with_max_carried_box_bytes(0)
        .with_max_resync_scan_bytes(64 * MIB)
        .with_max_mdat_ranges_per_fragment(1 << 16)
        .with_max_top_level_boxes(1 << 20)
}
