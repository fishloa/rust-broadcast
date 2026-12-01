#![no_main]

use broadcast_common::Stage;
use broadcast_common::stage::Timestamp;
use libfuzzer_sys::fuzz_target;
use transmux::matroska_demux::{MatroskaDemux, MatroskaDemuxConfig, MatroskaInput};

fuzz_target!(|data: &[u8]| {
    let mut demux = MatroskaDemux::sequential(MatroskaDemuxConfig::new(
        broadcast_matroska::Limits::new(broadcast_matroska::LimitValues {
            max_depth: 32,
            max_element_bytes: 1 << 24,
            max_children: 1 << 16,
            max_master_bytes: 1 << 20,
            max_tracks: 256,
            max_lace_frames: 256,
            max_cues: 1 << 16,
            max_clusters: 1 << 16,
            max_block_header_bytes: 1 << 16,
            max_read_bytes: 1 << 20,
            max_resync_bytes: 1 << 20,
        }),
        16 << 20,
        16 << 20,
    ));
    let _ = demux.feed(MatroskaInput::Next(data), Timestamp::ZERO);
    let _ = demux.feed(MatroskaInput::Eof, Timestamp::ZERO);
    let _ = demux.finish();
    while demux.poll().is_some() {}
});
