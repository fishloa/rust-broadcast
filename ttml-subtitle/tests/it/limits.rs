//! Parse limits (#3084): the attribute-size ceiling admits a multi-KiB
//! value, and the unknown/metadata nesting guards accept exactly 64 levels
//! and reject 65. The iterative-`Drop` guards are covered by `deep_drop`.
#![cfg(feature = "std")]

use ttml_subtitle::document::NS_TT;
use ttml_subtitle::{Document, Error};

#[test]
fn attribute_size_ceiling_is_64_kib() {
    assert_eq!(crate::test_limits().max_attribute_bytes, 65_536);

    let long = "a".repeat(4096);
    let xml =
        format!(r#"<tt xmlns="{NS_TT}"><body><div><p region="{long}">x</p></div></body></tt>"#);
    let doc = Document::parse_str(&xml, crate::test_limits())
        .expect("a 4 KiB attribute value is inside the ceiling");
    let p = &doc.tt.body.as_ref().expect("body").divs[0].paragraphs[0];
    assert_eq!(p.region.as_deref(), Some(long.as_str()));
}

fn nested_unknown(levels: usize) -> String {
    format!(
        r#"<tt xmlns="{NS_TT}" xmlns:x="urn:x"><body><div><p>{}{}</p></div></body></tt>"#,
        "<x:u>".repeat(levels),
        "</x:u>".repeat(levels)
    )
}

#[test]
fn unknown_nesting_accepts_64_and_rejects_65() {
    Document::parse_str(&nested_unknown(64), crate::test_limits())
        .expect("64 unknown levels are allowed");
    match Document::parse_str(&nested_unknown(65), crate::test_limits()) {
        Err(Error::ConstraintViolation {
            constraint, detail, ..
        }) => {
            assert_eq!(constraint, "Unknown element nesting depth limit");
            assert!(detail.contains("64"), "{detail}");
        }
        other => panic!("expected the unknown-nesting guard, got {other:?}"),
    }
}

fn nested_metadata(levels: usize) -> String {
    format!(
        r#"<tt xmlns="{NS_TT}"><head>{}{}</head><body/></tt>"#,
        "<metadata>".repeat(levels),
        "</metadata>".repeat(levels)
    )
}

#[test]
fn metadata_nesting_is_bounded_by_the_callers_xml_depth() {
    let mut limits = crate::test_limits();
    limits.max_depth = 66;
    Document::parse_str(&nested_metadata(64), limits)
        .expect("64 metadata levels under tt and head fit 66 levels");
    match Document::parse_str(&nested_metadata(65), limits) {
        Err(Error::TooLarge(e)) => assert_eq!(e.what, "depth"),
        other => panic!("expected the depth bound, got {other:?}"),
    }
}

#[test]
fn committed_ttml_fixture_round_trips_under_the_embedded_preset() {
    use broadcast_common::xml_chars::XmlLimits;
    use broadcast_core::Profile;
    use ttml_subtitle::flatten::{FlattenLimits, flatten};

    let xml = test_fixtures::read_to_string("subtitles/subs.ttml");
    let doc = Document::parse_str(&xml, XmlLimits::for_profile(Profile::Embedded))
        .expect("a real TTML fixture parses under the Embedded preset");
    let flat = flatten(&doc, FlattenLimits::for_profile(Profile::Embedded))
        .expect("a real TTML fixture flattens under the Embedded preset");
    assert!(!flat.paragraphs.is_empty());
}

#[test]
fn namespace_text_copied_into_the_model_is_bounded_by_the_document() {
    let doc = |children: usize| {
        format!(
            r#"<tt xmlns="{NS_TT}" xmlns:v="urn:vendor:{}"><body><div>{}</div></body></tt>"#,
            "u".repeat(2000),
            r#"<v:a v:b="1"/>"#.repeat(children)
        )
    };
    let limits = crate::test_limits().with_max_namespace_ratio(8);
    let parsed = Document::parse_str(&doc(2), limits).expect("a few copies are inside the bound");
    let div = &parsed.tt.body.as_ref().expect("body").divs[0];
    assert_eq!(div.unknown_children.len(), 2);

    match Document::parse_str(&doc(100), limits) {
        Err(Error::TooLarge(e)) => assert_eq!(e.what, "namespace_bytes"),
        other => panic!("expected the namespace bound, got {other:?}"),
    }
}
