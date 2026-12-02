#![no_main]

use broadcast_core::{ParseWith, Serialize};
use broadcast_matroska::matroska::{Document, Element};
use libfuzzer_sys::fuzz_target;

fn limits() -> broadcast_matroska::Limits {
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
    })
}

fuzz_target!(|data: &[u8]| {
    if let Ok(document) = Document::parse_with(data, &limits()) {
        if let Ok(bytes) = document.try_to_bytes() {
            let _ = Document::parse_with(&bytes, &limits()) == Ok(document);
        }
    }
    if let Ok(element) = Element::parse_at(data, &limits()).map(|(element, _)| element) {
        if let Ok(bytes) = element.try_to_bytes() {
            let _ = Element::parse_at(&bytes, &limits()).map(|(element, _)| element) == Ok(element);
        }
    }
});
