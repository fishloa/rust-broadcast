//! The caps the tests read under.

use broadcast_matroska::{LimitValues, Limits};

/// The caps these tests run under: generous, stated by the test.
pub fn limits() -> Limits {
    Limits::new(LimitValues {
        max_depth: 32,
        max_element_bytes: 256 << 20,
        max_children: 1_000_000,
        max_master_bytes: 16 << 20,
        max_tracks: 256,
        max_lace_frames: 256,
        max_cues: 1_000_000,
        max_clusters: 1_000_000,
        max_block_header_bytes: 64 << 10,
        max_read_bytes: 1 << 20,
        max_resync_bytes: 1 << 20,
    })
}
