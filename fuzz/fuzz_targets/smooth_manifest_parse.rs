#![no_main]

use libfuzzer_sys::fuzz_target;

// Fuzz the Smooth Streaming client Manifest on arbitrary UTF-8 text (#738,
// moved to broadcast-smooth in #2356). The parser handles untrusted remote
// XML and must not panic on any input, however malformed; when it does accept
// a document, serializing the model and parsing it again must give the same
// model.
const XML_LIMITS: broadcast_common::xml_chars::XmlLimits = broadcast_common::xml_chars::XmlLimits {
    max_bytes: 4 << 20,
    max_depth: 32,
    max_elements: 100_000,
    max_attribute_bytes: 2 * broadcast_smooth::MAX_CODEC_PRIVATE_DATA_HEX_LEN,
    max_attributes: 256,
};

fuzz_target!(|data: &[u8]| {
    if let Ok(s) = core::str::from_utf8(data) {
        if let Ok(manifest) = broadcast_smooth::SmoothManifest::parse(s, XML_LIMITS) {
            let xml = manifest.to_xml().expect("the model renders");
            let reparsed = broadcast_smooth::SmoothManifest::parse(&xml, XML_LIMITS)
                .expect("a serialized manifest re-parses");
            assert_eq!(
                reparsed, manifest,
                "the model round-trips through its serializer"
            );
        }
    }
});
