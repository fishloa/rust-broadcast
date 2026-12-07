#![no_main]

use libfuzzer_sys::fuzz_target;

const XML_LIMITS: broadcast_common::xml_chars::XmlLimits =
    broadcast_common::xml_chars::XmlLimits::for_profile(broadcast_core::Profile::Headend)
        .with_max_bytes(64 << 20)
        .with_max_depth(128)
        .with_max_elements(2_000_000)
        .with_max_attribute_bytes(64 * 1024)
        .with_max_attributes(256);

fuzz_target!(|data: &[u8]| {
    // Cap input to 256 KiB to prevent OOM from deeply nested XML
    if data.len() > test_fixtures::fuzz::INPUT_CAP_256K {
        return;
    }
    // XML must be valid UTF-8; skip non-UTF-8 input
    if let Ok(xml) = core::str::from_utf8(data) {
        // Parse and validate — must not panic
        let _ = ttml_subtitle::Document::parse_str(xml, XML_LIMITS);
    }
});
