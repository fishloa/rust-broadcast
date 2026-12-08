#![no_main]

use libfuzzer_sys::fuzz_target;

// Fuzz the Smooth Streaming client Manifest on arbitrary UTF-8 text (#738,
// moved to broadcast-smooth in #2356). The parser handles untrusted remote
// XML and must not panic on any input, however malformed; when it does accept
// a document, serializing the model and parsing it again must give the same
// model.
const MAX_CODEC_PRIVATE_DATA_HEX_LEN: usize = 65_536;

const XML_LIMITS: broadcast_smooth::SmoothLimits =
    broadcast_smooth::SmoothLimits::for_profile(broadcast_core::Profile::Headend)
        .with_xml(
            broadcast_common::xml_chars::XmlLimits::for_profile(broadcast_core::Profile::Headend)
                .with_max_bytes(4 << 20)
                .with_max_depth(32)
                .with_max_elements(100_000)
                .with_max_attribute_bytes(2 * MAX_CODEC_PRIVATE_DATA_HEX_LEN)
                .with_max_attributes(256),
        )
        .with_max_chunk_run(100_000)
        .with_max_codec_private_data_hex_len(MAX_CODEC_PRIVATE_DATA_HEX_LEN);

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
            for stream in &manifest.streams {
                if broadcast_smooth::FragmentUrlPattern::parse(&stream.url).is_err() {
                    continue;
                }
                for quality in &stream.qualities {
                    let url = stream.resolve_fragment_url(quality, u64::MAX);
                    for token in [
                        "{bitrate}",
                        "{Bitrate}",
                        "{CustomAttributes}",
                        "{start time}",
                        "{start_time}",
                    ] {
                        assert!(!url.contains(token), "{token} left in {url}");
                    }
                }
            }
        }
    }
});
