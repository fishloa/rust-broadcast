#![no_main]

use broadcast_core::Serialize;
use broadcast_matroska::{Element, Limits};
use libfuzzer_sys::fuzz_target;

fn limits() -> Limits {
    Limits::for_profile(broadcast_core::Profile::Headend)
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
        .with_max_resync_bytes(1 << 20)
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
