#![no_main]

use broadcast_core::stage::Instant;
use broadcast_core::stage::Stage;
use libfuzzer_sys::fuzz_target;
use transmux::matroska_demux::{MatroskaDemux, MatroskaDemuxConfig, MatroskaInput};

fuzz_target!(|data: &[u8]| {
    let mut demux = MatroskaDemux::sequential(
        MatroskaDemuxConfig::for_profile(broadcast_core::Profile::Server)
            .with_limits(
                broadcast_matroska::Limits::for_profile(broadcast_core::Profile::Headend)
                    .with_max_depth(32)
                    .with_max_element_bytes(1 << 24)
                    .with_max_children(1 << 16)
                    .with_max_master_bytes(1 << 20)
                    .with_max_tracks(256)
                    .with_max_lace_frames(256)
                    .with_max_cues(1 << 16)
                    .with_max_clusters(1 << 16)
                    .with_max_block_header_bytes(1 << 16)
                    .with_max_read_bytes(1 << 20)
                    .with_max_resync_bytes(1 << 20),
            )
            .with_max_held_bytes(16 << 20)
            .with_max_unspaced_hold_bytes(16 << 20),
    );
    let _ = demux.feed(MatroskaInput::Next(data), Instant::ZERO);
    let _ = demux.feed(MatroskaInput::Eof, Instant::ZERO);
    let _ = demux.finish();
    while demux.poll().is_some() {}
});
