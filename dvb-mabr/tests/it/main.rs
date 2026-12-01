mod carousel;
mod child_selection;
mod error_variants;
mod golden;
mod hostile;
mod root_identity;
mod round_trip;
mod spec_fidelity;
mod transport_security;
mod truncation;
mod xml_escaping;

#[cfg(feature = "std")]
pub fn test_limits() -> broadcast_common::xml_chars::XmlLimits {
    broadcast_common::xml_chars::XmlLimits {
        max_bytes: 4 << 20,
        max_depth: 32,
        max_elements: 100_000,
        max_attribute_bytes: 8 * 1024,
        max_attributes: 256,
    }
}
