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
    broadcast_common::xml_chars::XmlLimits::for_profile(broadcast_core::Profile::Headend)
        .with_max_bytes(4 << 20)
        .with_max_depth(32)
        .with_max_elements(100_000)
        .with_max_attribute_bytes(8 * 1024)
        .with_max_attributes(256)
}
mod growth;
