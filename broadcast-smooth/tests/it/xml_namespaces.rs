//! Namespace resolution and hostile-input bounds of the Smooth manifest reader
//! (issue #1708, moved here with the reader in issue #2356). The `Protection`
//! probe that used to sit with the manifest cases stays in `transmux` (with the
//! fragment layer it reads for); its namespace cases moved to `transmux`'s
//! `manifest_protection` integration test.

use broadcast_common::xml_chars::{XmlLimit, XmlLimits};
use broadcast_smooth::{SmoothLimits, SmoothManifest, SmoothParseError};

const SMOOTH: &str = r#"MajorVersion="2" MinorVersion="0" TimeScale="10000000""#;

#[test]
fn smooth_namespaced_look_alike_is_ignored() {
    let xml = format!(
        r#"<SmoothStreamingMedia {SMOOTH} xmlns:x="urn:x"><x:StreamIndex Type="video" Url="u"/><StreamIndex Type="video" Url="u"/></SmoothStreamingMedia>"#
    );
    assert_eq!(
        SmoothManifest::parse(&xml, crate::test_limits())
            .unwrap()
            .streams
            .len(),
        1
    );
}

#[test]
fn smooth_namespaced_root_is_rejected() {
    let xml = format!(r#"<SmoothStreamingMedia xmlns="urn:x" {SMOOTH}/>"#);
    assert!(matches!(
        SmoothManifest::parse(&xml, crate::test_limits()),
        Err(SmoothParseError::UnexpectedElement { .. })
    ));
}

#[test]
fn smooth_unbound_prefix_trailing_and_depth_are_rejected() {
    let unbound = format!("<SmoothStreamingMedia {SMOOTH}><q:StreamIndex/></SmoothStreamingMedia>");
    assert!(matches!(
        SmoothManifest::parse(&unbound, crate::test_limits()),
        Err(SmoothParseError::Xml { .. })
    ));
    let trailing = format!("<SmoothStreamingMedia {SMOOTH}/><junk/>");
    assert!(matches!(
        SmoothManifest::parse(&trailing, crate::test_limits()),
        Err(SmoothParseError::Xml { .. })
    ));
    let deep = format!(
        "<SmoothStreamingMedia {SMOOTH}>{}{}</SmoothStreamingMedia>",
        "<x>".repeat(100),
        "</x>".repeat(100)
    );
    assert!(matches!(
        SmoothManifest::parse(&deep, crate::test_limits()),
        Err(SmoothParseError::TooLarge(
            broadcast_core::error::LimitExceeded { what: "depth", .. }
        ))
    ));
}

fn tight(
    mut limits: SmoothLimits,
    change: impl FnOnce(&mut XmlLimits),
) -> SmoothLimits {
    change(&mut limits.xml);
    limits
}

fn smooth_hit(xml: &str, limits: SmoothLimits) -> &'static str {
    match SmoothManifest::parse(xml, limits) {
        Err(SmoothParseError::TooLarge(exceeded)) => exceeded.what,
        other => panic!("expected TooLarge, got {:?}", other.map(|_| ())),
    }
}

#[test]
fn smooth_caller_limits_trip_each_bound_and_can_raise_the_defaults() {
    let xml = format!(
        r#"<SmoothStreamingMedia {SMOOTH}><StreamIndex Type="video" Url="u"/></SmoothStreamingMedia>"#
    );
    let d = crate::test_limits();
    assert_eq!(
        smooth_hit(&xml, tight(d.clone(), |l| l.max_bytes = xml.len() - 1)),
        XmlLimit::InputBytes.name()
    );
    assert_eq!(
        smooth_hit(&xml, tight(d.clone(), |l| l.max_depth = 1)),
        XmlLimit::Depth.name()
    );
    assert_eq!(
        smooth_hit(&xml, tight(d.clone(), |l| l.max_elements = 1)),
        XmlLimit::Elements.name()
    );
    assert_eq!(
        smooth_hit(&xml, tight(d.clone(), |l| l.max_attribute_bytes = 0)),
        XmlLimit::AttributeBytes.name()
    );
    assert_eq!(
        smooth_hit(&xml, tight(d.clone(), |l| l.max_attributes = 1)),
        XmlLimit::Attributes.name()
    );
    let deep = format!(
        "<SmoothStreamingMedia {SMOOTH}>{}{}</SmoothStreamingMedia>",
        "<x>".repeat(100),
        "</x>".repeat(100)
    );
    assert!(SmoothManifest::parse(&deep, crate::test_limits()).is_err());
    assert!(SmoothManifest::parse(&deep, tight(d, |l| l.max_depth = 200)).is_ok());
}
