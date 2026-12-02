//! Protection child selection, malformed-document reporting and the
//! user-facing error text (MS-SSTR §2.2.2.2).

use broadcast_smooth::{SmoothManifest, SmoothParseError};

#[test]
fn the_first_protection_element_wins() {
    let xml = r#"<SmoothStreamingMedia>
        <Protection><ProtectionHeader SystemID="first">AAA</ProtectionHeader></Protection>
        <Protection><ProtectionHeader SystemID="second">BBB</ProtectionHeader></Protection>
    </SmoothStreamingMedia>"#;
    let m = SmoothManifest::parse(xml, crate::test_limits()).unwrap();
    assert_eq!(m.protection.unwrap().header.unwrap(), "AAA");
}

#[test]
fn a_non_protection_sibling_does_not_replace_the_protection() {
    let xml = r#"<SmoothStreamingMedia>
        <Protection><ProtectionHeader SystemID="only">AAA</ProtectionHeader></Protection>
        <StreamIndex Type="video" Url="u"><QualityLevel Index="0" Bitrate="1" FourCC="H264"/></StreamIndex>
    </SmoothStreamingMedia>"#;
    let m = SmoothManifest::parse(xml, crate::test_limits()).unwrap();
    assert_eq!(m.protection.unwrap().header.unwrap(), "AAA");
    assert_eq!(m.streams.len(), 1);
}

#[test]
fn the_first_protection_header_child_wins() {
    let xml = r#"<SmoothStreamingMedia>
        <Protection>
            <ProtectionHeader SystemID="first">AAA</ProtectionHeader>
            <ProtectionHeader SystemID="second">BBB</ProtectionHeader>
        </Protection>
    </SmoothStreamingMedia>"#;
    let m = SmoothManifest::parse(xml, crate::test_limits()).unwrap();
    assert_eq!(m.protection.unwrap().header.unwrap(), "AAA");
}

#[test]
fn malformed_xml_reports_the_reader_position_and_message() {
    let err = SmoothManifest::parse(
        "<SmoothStreamingMedia><a></SmoothStreamingMedia>",
        crate::test_limits(),
    )
    .unwrap_err();
    assert_eq!(
        err,
        SmoothParseError::xml(
            48,
            "ill-formed document: expected `</a>`, but `</SmoothStreamingMedia>` was found".into(),
        )
    );
}

#[test]
fn parse_error_display_is_exact() {
    assert_eq!(
        SmoothParseError::unexpected_element("SmoothStreamingMedia", "x".into()).to_string(),
        "expected element <SmoothStreamingMedia>, found <x>"
    );
    assert_eq!(
        SmoothParseError::unexpected_element("SmoothStreamingMedia", String::new()).to_string(),
        "expected element <SmoothStreamingMedia>, found none"
    );
    assert_eq!(
        SmoothParseError::invalid_hex("zz".into()).to_string(),
        "invalid CodecPrivateData hex \"zz\""
    );
    assert_eq!(
        SmoothParseError::xml(7, "boom".into()).to_string(),
        "XML error at byte offset 7: boom"
    );
}

#[test]
fn parse_error_display_pins_every_remaining_variant() {
    assert_eq!(
        SmoothParseError::missing_attribute("QualityLevel", "Bitrate").to_string(),
        "<QualityLevel> is missing required attribute @Bitrate"
    );
    assert_eq!(
        SmoothParseError::invalid_attribute_value("StreamIndex", "Type", "x".into()).to_string(),
        "<StreamIndex>@Type has invalid value \"x\""
    );
    assert_eq!(
        SmoothParseError::invalid_repeat_count(0).to_string(),
        "<c>@r has invalid value 0 (must be >= 1)"
    );
    assert_eq!(
        SmoothParseError::missing_duration(3).to_string(),
        "<c> at index 3 duration cannot be derived"
    );
    assert_eq!(
        SmoothParseError::indivisible_run(4).to_string(),
        "<c> at index 4 run does not divide evenly"
    );
    assert_eq!(
        SmoothParseError::non_monotonic_time(5).to_string(),
        "<c> at index 5 has non-monotonic time"
    );
    assert_eq!(
        SmoothParseError::chunk_run_too_long(100_001, 100_000).to_string(),
        "c@r repeat run exceeded max chunk count (100001 > 100000)"
    );
    assert_eq!(
        SmoothParseError::codec_private_data_too_long(70_000, 65_536).to_string(),
        "CodecPrivateData hex length 70000 exceeds max 65536"
    );
    assert_eq!(
        SmoothParseError::TooLarge(broadcast_core::error::LimitExceeded {
            what: "depth",
            limit: 32,
            value: 33,
        })
        .to_string(),
        "manifest exceeds the depth limit of 32"
    );
}

fn declares_protection(xml: &str) -> bool {
    SmoothManifest::parse(xml, crate::test_limits()).is_ok_and(|m| m.protection.is_some())
}

#[test]
fn protection_is_matched_on_the_tag_boundary_not_the_substring() {
    assert!(declares_protection(
        "<SmoothStreamingMedia><Protection></Protection></SmoothStreamingMedia>"
    ));
    assert!(declares_protection(
        "<SmoothStreamingMedia><Protection/></SmoothStreamingMedia>"
    ));
    assert!(!declares_protection(
        "<SmoothStreamingMedia><ProtectionFoo/></SmoothStreamingMedia>"
    ));
    assert!(!declares_protection(
        "<SmoothStreamingMedia></SmoothStreamingMedia>"
    ));
}

#[test]
fn a_look_alike_in_a_foreign_namespace_comment_or_attribute_is_not_protection() {
    assert!(!declares_protection(
        "<SmoothStreamingMedia xmlns:ms=\"urn:x\"><ms:Protection/></SmoothStreamingMedia>"
    ));
    assert!(!declares_protection(
        "<SmoothStreamingMedia><Protection xmlns=\"urn:x\"/></SmoothStreamingMedia>"
    ));
    assert!(!declares_protection(
        "<SmoothStreamingMedia><!-- <Protection> --></SmoothStreamingMedia>"
    ));
    assert!(!declares_protection(
        "<SmoothStreamingMedia note=\"<Protection>\"/>"
    ));
}

#[test]
fn protection_past_the_depth_bound_is_not_reported() {
    let deep = format!(
        "<SmoothStreamingMedia>{}<Protection/>{}</SmoothStreamingMedia>",
        "<x>".repeat(100),
        "</x>".repeat(100)
    );
    assert!(!declares_protection(&deep));
}
