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
    assert_eq!(p.binding.region.as_deref(), Some(long.as_str()));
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
    let limits = crate::test_limits()
        .with_max_namespace_ratio(8)
        .with_namespace_floor_bytes(0);
    let parsed = Document::parse_str(&doc(2), limits).expect("a few copies are inside the bound");
    let div = &parsed.tt.body.as_ref().expect("body").divs[0];
    assert_eq!(div.unknown_children.len(), 2);

    match Document::parse_str(&doc(100), limits) {
        Err(Error::TooLarge(e)) => assert_eq!(e.what, "namespace_bytes"),
        other => panic!("expected the namespace bound, got {other:?}"),
    }
}

fn vendor_document(uris: &[String], block: &str, repeat: usize) -> String {
    let declared: String = uris
        .iter()
        .enumerate()
        .map(|(i, uri)| format!(r#" xmlns:v{i}="{uri}""#))
        .collect();
    format!(
        r#"<tt xmlns="{NS_TT}"{declared}><body><div>{}</div></body></tt>"#,
        block.repeat(repeat)
    )
}

#[test]
fn short_documents_with_many_vendor_namespaces_are_read_in_full() {
    use broadcast_common::xml_chars::XmlLimits;
    use broadcast_core::Profile;

    let uris = |count: usize, len: usize| -> Vec<String> {
        (0..count)
            .map(|i| format!("{:u<len$}", format!("http://vendor{i}.example/ns/")))
            .collect()
    };
    let span = r#"<span v1:row="1" v2:col="2">hi</span>"#;
    let in_paragraph = |count: usize| format!("<p>{}</p>", span.repeat(count));
    let cases = [
        (
            "15 vendors, 20 spans",
            Profile::Embedded,
            vendor_document(&uris(15, 55), &in_paragraph(20), 1),
        ),
        (
            "15 vendors, 110 spans",
            Profile::Server,
            vendor_document(&uris(15, 55), &in_paragraph(110), 1),
        ),
        (
            "8 vendors, 3 attributes",
            Profile::Embedded,
            vendor_document(
                &uris(8, 55),
                r#"<p><span v0:a="1" v1:b="2" v2:c="3">hi</span></p>"#,
                300,
            ),
        ),
        (
            "one long URI, 4 attributes",
            Profile::Embedded,
            vendor_document(
                &uris(1, 235),
                r#"<p v0:a="1" v0:b="2" v0:c="3" v0:d="4">hi</p>"#,
                320,
            ),
        ),
    ];
    for (name, profile, xml) in cases {
        let limits = XmlLimits::for_profile(profile);
        Document::parse_str(&xml, limits)
            .unwrap_or_else(|e| panic!("{name}, {} bytes: {e}", xml.len()));
        assert!(
            Document::parse_str(&xml, limits.with_namespace_floor_bytes(0)).is_err(),
            "{name}, {} bytes: the ratio alone allows it",
            xml.len()
        );
    }
}
