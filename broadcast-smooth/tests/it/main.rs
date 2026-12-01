mod chunk_caps;
mod codec_limits;
mod fourcc;
mod protection_and_errors;
mod round_trip_real;
mod same_stream;
mod serialize_exact;
mod xml_namespaces;

pub const TEST_MAX_CHUNK_RUN: usize = 100_000;
pub const TEST_MAX_HEX_LEN: usize = 65_536;

pub fn test_limits() -> broadcast_smooth::SmoothLimits {
    broadcast_smooth::SmoothLimits {
        xml: broadcast_common::xml_chars::XmlLimits {
            max_bytes: 4 << 20,
            max_depth: 32,
            max_elements: 100_000,
            max_attribute_bytes: 2 * TEST_MAX_HEX_LEN,
            max_attributes: 256,
        },
        max_chunk_run: TEST_MAX_CHUNK_RUN,
        max_codec_private_data_hex_len: TEST_MAX_HEX_LEN,
    }
}
