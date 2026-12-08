#![no_main]

use libfuzzer_sys::fuzz_target;

const XML_LIMITS: broadcast_common::xml_chars::XmlLimits =
    broadcast_common::xml_chars::XmlLimits::for_profile(broadcast_core::Profile::Headend)
        .with_max_bytes(4 << 20)
        .with_max_depth(32)
        .with_max_elements(100_000)
        .with_max_attribute_bytes(8 * 1024)
        .with_max_attributes(256);

fuzz_target!(|data: &[u8]| {
    // Cap input to 256 KiB to prevent OOM from deeply nested XML
    if data.len() > test_fixtures::fuzz::INPUT_CAP_256K {
        return;
    }
    // XML must be valid UTF-8; skip non-UTF-8 input
    if let Ok(xml) = core::str::from_utf8(data) {
        // Parse both MulticastServerConfiguration and MulticastGatewayConfiguration
        // — must not panic on malformed input
        let _ = dvb_mabr::config::MulticastServerConfiguration::parse_str(xml, XML_LIMITS);
        let _ = dvb_mabr::config::MulticastGatewayConfiguration::parse_str(xml, XML_LIMITS);
    }
});
