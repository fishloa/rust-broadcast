mod chunk_caps;
mod codec_limits;
mod fourcc;
mod protection_and_errors;
mod round_trip_real;
mod same_stream;
mod serialize_exact;
mod spec_attributes;
mod xml_namespaces;

pub const TEST_MAX_CHUNK_RUN: usize = 100_000;
pub const TEST_MAX_HEX_LEN: usize = 65_536;

pub fn test_limits() -> broadcast_smooth::SmoothLimits {
    broadcast_smooth::SmoothLimits::for_profile(broadcast_core::Profile::Headend)
        .with_xml(
            broadcast_common::xml_chars::XmlLimits::for_profile(broadcast_core::Profile::Headend)
                .with_max_bytes(4 << 20)
                .with_max_depth(32)
                .with_max_elements(100_000)
                .with_max_attribute_bytes(2 * TEST_MAX_HEX_LEN)
                .with_max_attributes(256),
        )
        .with_max_chunk_run(TEST_MAX_CHUNK_RUN)
        .with_max_codec_private_data_hex_len(TEST_MAX_HEX_LEN)
}
