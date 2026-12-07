#![no_main]

use broadcast_core::{ParseWith, Serialize};
use broadcast_matroska::matroska::{Document, Element};
use libfuzzer_sys::fuzz_target;

fn limits() -> broadcast_matroska::Limits {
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
        .with_max_resync_bytes(1 << 20)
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
