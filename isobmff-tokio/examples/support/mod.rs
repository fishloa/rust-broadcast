//! The caps the examples read under. A library never picks these: each
//! application states what it is willing to hold for a file it did not write.

use isobmff::Limits;

const MIB: u64 = 1 << 20;

pub fn limits() -> Limits {
    Limits {
        max_depth: 16,
        max_moov_bytes: 256 * MIB,
        max_samples_per_track: 50_000_000,
        max_sample_bytes: 64 << 20,
        max_fragment_bytes: 64 * MIB,
        max_metadata_item_bytes: 16 * MIB,
        max_items: 1 << 20,
        max_properties: 1 << 20,
        max_references: 1 << 20,
        max_fragment_samples: 1 << 26,
        max_item_ranges: 1 << 20,
        max_zero_width_trun_samples: 1 << 20,
        max_remembered_indexes: 16,
        max_carried_box_bytes: 0,
        max_resync_scan_bytes: 64 * MIB,
        max_mdat_ranges_per_fragment: 1 << 16,
        max_top_level_boxes: 1 << 20,
    }
}
