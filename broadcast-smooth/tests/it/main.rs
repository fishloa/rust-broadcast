mod chunk_caps;
mod codec_limits;
mod fourcc;
mod protection_and_errors;
mod round_trip_real;
mod same_stream;
mod serialize_exact;
mod xml_namespaces;

pub fn test_limits() -> broadcast_common::xml_chars::XmlLimits {
    broadcast_common::xml_chars::XmlLimits {
        max_bytes: 4 << 20,
        max_depth: 32,
        max_elements: 100_000,
        max_attribute_bytes: 2 * broadcast_smooth::MAX_CODEC_PRIVATE_DATA_HEX_LEN,
        max_attributes: 256,
    }
}
