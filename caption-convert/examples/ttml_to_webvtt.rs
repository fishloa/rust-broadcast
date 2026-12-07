//! Convert the authored TTML fixture (`fixtures/subtitles/subs.ttml`) to WebVTT
//! and SRT and print what each conversion left out.
//!
//! Run with `cargo run -p caption-convert --example ttml_to_webvtt`.

use broadcast_common::bounded::{Limit, read_file_bounded_string};
use broadcast_common::xml_chars::XmlLimits;

const TTML_LIMIT: Limit = Limit::new("TTML document", 4 * 1024 * 1024);

fn main() {
    let path = test_fixtures::path("subtitles/subs.ttml");
    let xml = read_file_bounded_string(&path, TTML_LIMIT)
        .unwrap_or_else(|e| panic!("read {}: {e}", path.display()));
    let xml_limits = XmlLimits::for_profile(broadcast_core::Profile::Headend)
        .with_max_bytes(4 * 1024 * 1024)
        .with_max_depth(64)
        .with_max_elements(100_000)
        .with_max_attribute_bytes(64 * 1024)
        .with_max_attributes(64);
    let limits = caption_convert::TtmlLimits::for_profile(broadcast_core::Profile::Headend)
        .with_xml(xml_limits)
        .with_max_style_depth(16);

    let vtt = caption_convert::ttml_to_webvtt(&xml, limits.clone()).expect("valid TTML");
    println!("--- WebVTT ---\n{}", vtt.text);
    for item in &vtt.report.items {
        println!("not carried: {:?} x{}", item.feature, item.occurrences);
    }

    let srt = caption_convert::ttml_to_srt(&xml, limits).expect("valid TTML");
    println!("--- SRT ---\n{}", srt.text);
    for item in &srt.report.items {
        println!("not carried: {:?} x{}", item.feature, item.occurrences);
    }
}
