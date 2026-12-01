#![no_main]

use broadcast_core::Serialize;
use broadcast_matroska::{Element, LimitValues, Limits};
use libfuzzer_sys::fuzz_target;

fn limits() -> Limits {
    Limits::new(LimitValues {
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
    })
}

fuzz_target!(|data: &[u8]| {
    let limits = limits();
    let mut position = 0usize;
    while position < data.len() {
        let rest = &data[position..];
        let Ok((element, used)) = Element::parse_at(rest, &limits) else {
            break;
        };
        if used == 0 || used > rest.len() {
            break;
        }
        if let Ok(bytes) = element.try_to_bytes() {
            let _ = bytes == rest[..used];
        }
        position += used;
    }
});
