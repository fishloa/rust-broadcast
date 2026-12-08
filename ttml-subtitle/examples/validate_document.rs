//! Validate a TTML document against an IMSC profile.
//!
//! Usage: `cargo run -p ttml-subtitle --example validate_document`

use broadcast_common::bounded::{Limit, read_file_bounded_string};
use broadcast_common::xml_chars::XmlLimits;

use ttml_subtitle::{
    Document,
    validation::{ImscVersion, Profile, Validator},
};

const MAX_DOCUMENT_BYTES: usize = 64 << 20;

const DOCUMENT_LIMIT: Limit = Limit::new("TTML document", MAX_DOCUMENT_BYTES as u64);

const XML_LIMITS: XmlLimits = XmlLimits::for_profile(broadcast_core::Profile::Headend)
    .with_max_bytes(MAX_DOCUMENT_BYTES)
    .with_max_depth(128)
    .with_max_elements(2_000_000)
    .with_max_attribute_bytes(64 * 1024)
    .with_max_attributes(256);

fn main() {
    let fixture = test_fixtures::path("subtitles/imsc1.1-ruby-001.ttml");

    let xml = read_file_bounded_string(&fixture, DOCUMENT_LIMIT).expect("failed to read fixture");

    let doc = Document::parse_str(&xml, XML_LIMITS).expect("failed to parse document");

    // Validate as IMSC 1.1 Text Profile
    let validator = Validator::new(Profile::Text, ImscVersion::V1_1);
    let result = validator.validate(&doc);

    if result.valid {
        println!("Document is valid IMSC 1.1 Text Profile.");
    } else {
        println!("Validation errors:");
        for err in &result.errors {
            println!("  - {}: {}", err.constraint, err.detail);
        }
    }

    // Try validating as Image Profile (should fail — ruby is not in Image Profile)
    let img_validator = Validator::new(Profile::Image, ImscVersion::V1_1);
    let img_result = img_validator.validate(&doc);
    println!(
        "Image Profile check: {}",
        if img_result.valid {
            "valid"
        } else {
            "non-conformant (expected)"
        }
    );
}
