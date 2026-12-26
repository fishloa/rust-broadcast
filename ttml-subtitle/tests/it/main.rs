mod declaration_validation;
#[cfg(feature = "std")]
mod deep_drop;
#[cfg(feature = "std")]
mod error_variants;
#[cfg(feature = "std")]
mod flatten;
mod golden;
#[cfg(feature = "std")]
mod hostile_structure;
mod integration;
mod limits;
#[cfg(feature = "std")]
mod mixed_content;
#[cfg(feature = "std")]
mod namespace_generated;
mod namespace_round_trip;
mod review_signalling_findings;
mod serialize_shape;
mod time_context;
mod time_expressions;
mod truncation;
#[cfg(feature = "std")]
mod typed_model;
#[cfg(feature = "std")]
mod unknown_attributes;
mod unknown_children_roundtrip;
mod validation_rules;
mod xml_declaration;
mod xml_escaping;
mod xml_space;

#[cfg(feature = "std")]
pub fn test_limits() -> broadcast_common::xml_chars::XmlLimits {
    broadcast_common::xml_chars::XmlLimits::for_profile(broadcast_core::Profile::Headend)
        .with_max_bytes(64 << 20)
        .with_max_depth(128)
        .with_max_elements(2_000_000)
        .with_max_attribute_bytes(64 * 1024)
        .with_max_attributes(256)
}
