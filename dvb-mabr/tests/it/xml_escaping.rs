//! XML escaping and malformed-input gate for the `quick-xml`-backed codec:
//! all five XML specials (`& < > " '`) in attribute values and element text are
//! escaped on output (exact text asserted) and re-parse to the original
//! strings; malformed documents are structured errors, never panics.
#![cfg(feature = "std")]

use broadcast_common::xml_chars::{XmlLimit, XmlLimits};
use dvb_mabr::{Error, MulticastGatewayConfiguration, MulticastServerConfiguration};

/// All five XML specials in one string.
const SPECIALS: &str = "a&b<c>d\"e'f";
/// `SPECIALS` as quick-xml escapes it.
const SPECIALS_ESCAPED: &str = "a&amp;b&lt;c&gt;d&quot;e&apos;f";

const NS: &str = "urn:dvb:metadata:MulticastSessionConfiguration:2024";

fn gateway_doc(service_identifier: &str, locator: &str) -> String {
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<MulticastGatewayConfiguration schemaVersion="2" xmlns="{NS}">
  <MulticastSession serviceIdentifier="{service_identifier}">
    <PresentationManifestLocator manifestId="m1" contentType="application/dash+xml">{locator}</PresentationManifestLocator>
  </MulticastSession>
</MulticastGatewayConfiguration>"#
    )
}

#[test]
fn specials_in_attributes_and_text_are_escaped_and_round_trip() {
    let xml = gateway_doc(SPECIALS_ESCAPED, SPECIALS_ESCAPED);
    let parsed =
        MulticastGatewayConfiguration::parse_str(&xml, crate::test_limits()).expect("parse");
    let session = &parsed.sessions[0];
    assert_eq!(session.service_identifier, SPECIALS);
    assert_eq!(session.manifest_locators[0].locator, SPECIALS);

    let out = parsed.to_xml().expect("render");
    assert!(
        out.contains(&format!("serviceIdentifier=\"{SPECIALS_ESCAPED}\"")),
        "attribute must be escaped on the wire:\n{out}"
    );
    assert!(
        out.contains(&format!(
            ">{SPECIALS_ESCAPED}</PresentationManifestLocator>"
        )),
        "text must be escaped on the wire:\n{out}"
    );

    let reparsed =
        MulticastGatewayConfiguration::parse_str(&out, crate::test_limits()).expect("re-parse");
    assert_eq!(reparsed, parsed);
    assert_eq!(reparsed.sessions[0].service_identifier, SPECIALS);
    assert_eq!(reparsed.sessions[0].manifest_locators[0].locator, SPECIALS);
}

#[test]
fn numeric_character_references_and_cdata_decode() {
    let xml = gateway_doc("a&#38;b&#x3C;c", "<![CDATA[https://x/?a=1&b=2]]>");
    let parsed =
        MulticastGatewayConfiguration::parse_str(&xml, crate::test_limits()).expect("parse");
    assert_eq!(parsed.sessions[0].service_identifier, "a&b<c");
    assert_eq!(
        parsed.sessions[0].manifest_locators[0].locator,
        "https://x/?a=1&b=2"
    );
}

/// A comment between two text runs must not truncate the value (MABR-W4).
#[test]
fn comment_inside_text_does_not_truncate() {
    let xml = gateway_doc("s", "a<!-- x -->b");
    let parsed =
        MulticastGatewayConfiguration::parse_str(&xml, crate::test_limits()).expect("parse");
    assert_eq!(parsed.sessions[0].manifest_locators[0].locator, "ab");
}

/// Hostile input: a long run of entity references decodes without blowing up.
#[test]
fn twenty_thousand_entities_decode() {
    let xml = gateway_doc("s", &"&amp;".repeat(20_000));
    let parsed =
        MulticastGatewayConfiguration::parse_str(&xml, crate::test_limits()).expect("parse");
    assert_eq!(
        parsed.sessions[0].manifest_locators[0].locator,
        "&".repeat(20_000)
    );
}

fn assert_xml_parse_error(xml: &str, what: &str) {
    match MulticastGatewayConfiguration::parse_str(xml, crate::test_limits()) {
        Err(Error::XmlParse(_) | Error::XmlInvalid(_) | Error::InvalidStructure(_)) => {}
        other => panic!("{what}: expected a typed XML error, got {other:?}"),
    }
}

#[test]
fn malformed_documents_are_structured_errors() {
    let good = gateway_doc("s", "u");
    // (Truncation at every offset is asserted in tests/it/truncation.rs.)
    assert_xml_parse_error("", "empty input");
    assert_xml_parse_error("not xml", "plain text");
    assert_xml_parse_error(&good[..good.len() - 10], "truncated close tag");
    assert_xml_parse_error(
        &gateway_doc("a&nope;b", "u"),
        "undefined entity in attribute",
    );
    assert_xml_parse_error(&gateway_doc("s", "a&nope;b"), "undefined entity in text");
    assert_xml_parse_error(
        &good.replace("</MulticastSession>", "</Mismatch>"),
        "mismatched end tag",
    );
    assert_xml_parse_error(
        &good.replace(
            "MulticastSession serviceIdentifier",
            "x:MulticastSession serviceIdentifier",
        ),
        "unbound namespace prefix",
    );
    assert_xml_parse_error(
        &format!("<!DOCTYPE x [<!ENTITY e \"v\">]>{good}"),
        "DOCTYPE is rejected",
    );
    assert_xml_parse_error(&format!("{good}<Extra/>"), "second root element");
    assert_xml_parse_error(&format!("{good}trailing"), "content after the root");
    assert_xml_parse_error(
        &good.replace(
            r#"schemaVersion="2""#,
            r#"schemaVersion="2" schemaVersion="2""#,
        ),
        "duplicate attribute",
    );
}

/// Hostile input: very deep nesting is handled without recursion in the tree
/// builder (no stack overflow), ending in a structured error or a clean parse.
#[test]
fn deeply_nested_document_does_not_overflow_the_stack() {
    let depth = 100_000;
    let xml = format!(
        "<MulticastGatewayConfiguration xmlns=\"{NS}\" schemaVersion=\"2\">{}{}</MulticastGatewayConfiguration>",
        "<a>".repeat(depth),
        "</a>".repeat(depth)
    );
    assert!(matches!(
        MulticastGatewayConfiguration::parse_str(&xml, crate::test_limits()).unwrap_err(),
        Error::TooLarge(broadcast_core::error::LimitExceeded {
            what: "depth",
            limit,
            ..
        }) if limit == crate::test_limits().max_depth as u64
    ));
}

fn tight(change: impl FnOnce(&mut XmlLimits)) -> XmlLimits {
    let mut limits = crate::test_limits();
    change(&mut limits);
    limits
}

fn limit_hit(xml: &str, limits: XmlLimits) -> &'static str {
    match MulticastGatewayConfiguration::parse_str(xml, limits) {
        Err(Error::TooLarge(exceeded)) => exceeded.what,
        other => panic!("expected TooLarge, got {other:?}"),
    }
}

#[test]
fn each_input_limit_is_enforced() {
    let xml = gateway_doc("sid", "loc");
    assert_eq!(
        limit_hit(&xml, tight(|l| l.max_bytes = xml.len() - 1)),
        XmlLimit::InputBytes.name()
    );
    assert_eq!(
        limit_hit(&xml, tight(|l| l.max_depth = 2)),
        XmlLimit::Depth.name()
    );
    assert_eq!(
        limit_hit(&xml, tight(|l| l.max_elements = 2)),
        XmlLimit::Elements.name()
    );
    assert_eq!(
        limit_hit(&xml, tight(|l| l.max_attribute_bytes = 2)),
        XmlLimit::AttributeBytes.name()
    );
    assert_eq!(
        limit_hit(&xml, tight(|l| l.max_attributes = 1)),
        XmlLimit::Attributes.name()
    );
}

#[test]
fn a_skipped_foreign_subtree_still_counts_against_the_limits() {
    let xml = format!(
        "<MulticastGatewayConfiguration xmlns=\"{NS}\" schemaVersion=\"2\"><x:f xmlns:x=\"urn:x\"><x:g/><x:g/><x:g/></x:f></MulticastGatewayConfiguration>"
    );
    assert_eq!(
        limit_hit(&xml, tight(|l| l.max_elements = 3)),
        XmlLimit::Elements.name()
    );
}

#[test]
fn custom_limits_override_the_defaults() {
    let xml = gateway_doc("sid", "loc");
    let roomy = tight(|l| l.max_bytes = xml.len());
    assert!(MulticastGatewayConfiguration::parse_str(&xml, roomy).is_ok());
    let deep = tight(|l| l.max_depth = 1_000_000);
    let nested = format!(
        "<MulticastGatewayConfiguration xmlns=\"{NS}\" schemaVersion=\"2\">{}{}</MulticastGatewayConfiguration>",
        "<a>".repeat(100),
        "</a>".repeat(100)
    );
    assert!(MulticastGatewayConfiguration::parse_str(&nested, crate::test_limits()).is_err());
    assert!(MulticastGatewayConfiguration::parse_str(&nested, deep).is_ok());
}

#[test]
fn largest_real_fixture_parses_with_the_defaults() {
    let xml = test_fixtures::read_to_string("mabr/annex-c1-server-config.xml");
    assert!(xml.len() > 20_000);
    MulticastServerConfiguration::parse_str(&xml, crate::test_limits())
        .expect("defaults admit the fixture");
}

/// XML 1.0 §2.2: a control character is not allowed, literally or through a
/// character reference, in text or in an attribute value.
#[test]
fn control_characters_are_rejected() {
    for bad in ["&#x1;", "&#1;", "&#xB;", "\u{1}", "&#x0;"] {
        assert_xml_parse_error(&gateway_doc("s", bad), &format!("text {bad:?}"));
        assert_xml_parse_error(&gateway_doc(bad, "u"), &format!("attribute {bad:?}"));
    }
    // The allowed whitespace controls still parse.
    let parsed = MulticastGatewayConfiguration::parse_str(
        &gateway_doc("a&#9;b", "&#10;"),
        crate::test_limits(),
    )
    .unwrap();
    assert_eq!(parsed.sessions[0].service_identifier, "a\tb");
}

/// Content before the root other than whitespace/comments is rejected, including
/// a bare entity reference or CDATA.
#[test]
fn reference_or_cdata_before_the_root_is_rejected() {
    let good = gateway_doc("s", "u");
    assert_xml_parse_error(&format!("&amp;{good}"), "reference before root");
    assert_xml_parse_error(&format!("<![CDATA[x]]>{good}"), "CDATA before root");
}

/// Character data the parser never models — inside an extension element, inside
/// a baseline element it skips, or between elements — is validated exactly like
/// modelled text: undefined entities, forbidden character references and
/// literal control characters are errors there too.
#[test]
fn invalid_character_data_in_skipped_or_unmodelled_content_is_rejected() {
    for bad in ["&nope;", "&#1;", "&#x1;", "\u{1}", "<![CDATA[\u{1}]]>"] {
        let foreign = format!(
            r#"<MulticastGatewayConfiguration xmlns="{NS}" xmlns:x="urn:f" schemaVersion="2"><x:Foo>{bad}</x:Foo></MulticastGatewayConfiguration>"#
        );
        assert_xml_parse_error(&foreign, &format!("foreign element {bad:?}"));
        let nested = format!(
            r#"<MulticastGatewayConfiguration xmlns="{NS}" schemaVersion="2"><Unknown><Deep>{bad}</Deep></Unknown></MulticastGatewayConfiguration>"#
        );
        assert_xml_parse_error(&nested, &format!("skipped baseline element {bad:?}"));
        let between = format!(
            r#"<MulticastGatewayConfiguration xmlns="{NS}" schemaVersion="2">{bad}<MulticastSession serviceIdentifier="s"/></MulticastGatewayConfiguration>"#
        );
        assert_xml_parse_error(&between, &format!("between elements {bad:?}"));
    }
}

#[test]
fn to_xml_refuses_characters_xml_1_0_forbids_in_attributes_and_text() {
    use broadcast_common::xml_chars::WriteRefusal;
    let parse = |locator: &str| {
        MulticastGatewayConfiguration::parse_str(&gateway_doc("svc", locator), crate::test_limits())
            .unwrap()
    };
    for bad in ["\u{0}", "\u{1}\u{b}", "\u{FFFE}", "a\u{FFFF}b"] {
        let mut config = parse("http://x/m.mpd");
        config.sessions[0].service_identifier = format!("s{bad}");
        assert!(
            matches!(
                config.to_xml(),
                Err(Error::XmlWrite(WriteRefusal::InvalidChar))
            ),
            "attribute {bad:?}"
        );
        let mut config = parse("http://x/m.mpd");
        config.sessions[0].manifest_locators[0].locator = format!("http://x/{bad}");
        assert!(
            matches!(
                config.to_xml(),
                Err(Error::XmlWrite(WriteRefusal::InvalidChar))
            ),
            "text {bad:?}"
        );
    }
    let mut config = parse("http://x/m.mpd");
    config.sessions[0].service_identifier = "tab\tnl\nok\u{10FFFF}".into();
    let xml = config.to_xml().unwrap();
    assert!(
        MulticastGatewayConfiguration::parse_str(&xml, crate::test_limits()).is_ok(),
        "{xml}"
    );
}
