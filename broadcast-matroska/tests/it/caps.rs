//! The caps the tests read under.

use broadcast_matroska::Limits;

/// The caps these tests run under: generous, stated by the test.
pub fn limits() -> Limits {
    Limits::for_profile(broadcast_core::Profile::Headend)
        .with_max_depth(32)
        .with_max_element_bytes(256 << 20)
        .with_max_children(1_000_000)
        .with_max_master_bytes(16 << 20)
        .with_max_tracks(256)
        .with_max_lace_frames(256)
        .with_max_cues(1_000_000)
        .with_max_clusters(1_000_000)
        .with_max_block_header_bytes(64 << 10)
        .with_max_read_bytes(1 << 20)
        .with_max_resync_bytes(1 << 20)
}
