//! The Interstitial tag is `broadcast_hls::DateRange` — the workspace's one
//! `EXT-X-DATERANGE` model — rather than a private parser/renderer (issue
//! #4227). These pin the behaviour the private copy used to own, on the shape
//! the owner's model now enforces.

use broadcast_hls::{DateRange, DateRangeError, Error as HlsError};
use ssai_runtime::InterstitialDateRange;
use ssai_runtime::{AssetSource, Error, RestrictMode, SnapMode};

fn sample() -> InterstitialDateRange {
    InterstitialDateRange {
        id: "ad1".to_string(),
        start_date: "2020-01-02T21:55:44.000Z".to_string(),
        duration: Some(15.0),
        asset: AssetSource::Uri("http://example.com/ad1.m3u8".to_string()),
        resume_offset: Some(0.0),
        playout_limit: None,
        snap: Vec::new(),
        restrict: vec![RestrictMode::Skip, RestrictMode::Jump],
        other_attrs: Vec::new(),
    }
}

fn attribute_line(attribute: &str) -> String {
    format!(
        "#EXT-X-DATERANGE:ID=\"ad1\",CLASS=\"com.apple.hls.interstitial\",\
         START-DATE=\"2020-01-02T21:55:44.000Z\",X-ASSET-URI=\"http://x/a.m3u8\",{attribute}"
    )
}

#[test]
fn the_rendered_line_is_the_owners_canonical_tag() {
    let line = sample().to_tag_line().expect("a valid interstitial tag");
    assert_eq!(
        line,
        "#EXT-X-DATERANGE:ID=\"ad1\",CLASS=\"com.apple.hls.interstitial\",\
         START-DATE=\"2020-01-02T21:55:44.000Z\",DURATION=15,\
         X-ASSET-URI=\"http://example.com/ad1.m3u8\",X-RESUME-OFFSET=0,\
         X-RESTRICT=\"SKIP,JUMP\""
    );
    let owner = DateRange::parse_tag_line(&line).expect("the owner parses its own tag");
    assert_eq!(owner.to_tag_line().expect("re-render"), line);
}

#[test]
fn parsing_keeps_the_spelling_the_line_carried() {
    let line = attribute_line("DURATION=15.5");
    let parsed = InterstitialDateRange::parse_tag_line(&line).expect("parses");
    assert_eq!(parsed.duration, Some(15.5));
    assert_eq!(parsed.start_date, "2020-01-02T21:55:44.000Z");
    assert!(parsed.id == "ad1" && parsed.resume_offset.is_none());
    let again = InterstitialDateRange::parse_tag_line(&parsed.to_tag_line().expect("re-renders"))
        .expect("re-parses");
    assert_eq!(again, parsed);
}

/// The owner refuses an attribute its model cannot represent, and the same
/// line is refused end to end.
#[test]
fn an_attribute_the_owner_refuses_is_refused_end_to_end() {
    for attribute in ["DURATION=nan", "DURATION=\"15\""] {
        let line = attribute_line(attribute);
        assert!(
            matches!(
                DateRange::parse_tag_line(&line),
                Err(HlsError::InvalidDateRange { .. })
            ),
            "{attribute}"
        );
        assert!(
            InterstitialDateRange::parse_tag_line(&line).is_err(),
            "{attribute}"
        );
    }
}

#[test]
fn the_unknown_interstitial_attributes_are_the_owners_extra_attributes() {
    let line = attribute_line("X-TIMELINE-OCCUPIES=\"X\"");
    let owner = DateRange::parse_tag_line(&line).expect("the owner parses the line");
    assert_eq!(owner.to_tag_line().expect("re-renders"), line);
    assert_eq!(
        owner
            .client_attrs()
            .iter()
            .map(|(name, _)| name.as_str())
            .collect::<Vec<_>>(),
        ["X-ASSET-URI", "X-TIMELINE-OCCUPIES"],
    );
    let parsed = InterstitialDateRange::parse_tag_line(&line).expect("the interstitial reads it");
    assert_eq!(
        parsed.asset,
        AssetSource::Uri("http://x/a.m3u8".to_string())
    );
}

/// A name outside the §4.2 set stops the owner's strict scanner.
#[test]
fn a_malformed_attribute_list_is_refused() {
    let line = attribute_line("BAD_NAME=1");
    assert!(matches!(
        DateRange::parse_tag_line(&line),
        Err(HlsError::InvalidAttributeList { .. })
    ));
    assert!(matches!(
        InterstitialDateRange::parse_tag_line(&line),
        Err(Error::HlsAttrValue(_))
    ));
}

/// `END-ON-NEXT` with `END-DATE` breaks §4.4.5.1, which only the owner
/// validates; a private parser could not.
#[test]
fn the_owners_date_range_rules_apply_to_an_interstitial_line() {
    let line = attribute_line("END-ON-NEXT=YES,END-DATE=\"2020-01-02T21:57:00.000Z\"");
    assert!(matches!(
        DateRange::parse_tag_line(&line),
        Err(HlsError::InvalidDateRange {
            reason: DateRangeError::EndOnNextWithEndDate,
            ..
        })
    ));
}

/// Illegal list identifiers are refused on the way in, exactly as the
/// ad-decision path refuses them on the way out.
#[test]
fn an_unsafe_identifier_cannot_be_rendered() {
    let mut unrenderable = sample();
    unrenderable.snap = vec![SnapMode::Out, SnapMode::Other("a,b".to_string())];
    assert!(unrenderable.to_tag_line().is_err());
    let mut unrenderable = sample();
    unrenderable.restrict = vec![RestrictMode::Other("a\"b".to_string())];
    assert!(unrenderable.to_tag_line().is_err());
}

/// This crate's own contract holds on the way in: its `playout_limit` is a
/// non-negative exit point, and a tag whose `X-PLAYOUT-LIMIT` is negative is
/// read as having none rather than the owner's permissive value.
#[test]
fn a_negative_playout_limit_reads_as_absent() {
    let line = attribute_line("X-PLAYOUT-LIMIT=-1");
    assert!(DateRange::parse_tag_line(&line).is_ok());
    let parsed = InterstitialDateRange::parse_tag_line(&line).expect("parses");
    assert_eq!(parsed.playout_limit, None);
}

/// A negative `X-PLAYOUT-LIMIT` is a §D.2 exit point that does not exist
/// before the interstitial; the crate has always refused to render one.
#[test]
fn a_negative_playout_limit_is_not_rendered() {
    let mut range = sample();
    range.playout_limit = Some(-1.0);
    assert!(matches!(
        range.to_tag_line(),
        Err(Error::InvalidDuration { .. })
    ));
}

// Appendix D.2 and D.3 attributes beyond the ones this crate interprets, and a vendor
// extension (Appendix D.6 `X-COM-EXAMPLE-BEACON`), survive parse -> render in their order and
// with their value kind. The lines are worked out by hand from
// `private/specs-verified/hls/ietf/rfc8216bis-interstitials.md` §D.2, §D.3, §D.6, §D.7.
#[test]
fn every_interstitial_x_attribute_survives_parse_and_render() {
    let line = concat!(
        "#EXT-X-DATERANGE:ID=\"ad1\",CLASS=\"com.apple.hls.interstitial\",",
        "START-DATE=\"2020-01-02T21:55:44.000Z\",DURATION=15,",
        "X-ASSET-URI=\"http://example.com/ad1.m3u8\",X-RESUME-OFFSET=0,",
        "X-PLAYOUT-LIMIT=12.5,X-SNAP=\"OUT,IN\",X-RESTRICT=\"SKIP,JUMP\",",
        "X-CONTENT-MAY-VARY=\"NO\",X-TIMELINE-OCCUPIES=\"RANGE\",",
        "X-TIMELINE-STYLE=\"PRIMARY\",X-SKIP-CONTROL-OFFSET=2,",
        "X-SKIP-CONTROL-DURATION=5,X-SKIP-CONTROL-LABEL-ID=\"Exit-Label\",",
        "X-COM-EXAMPLE-BEACON=123,X-COM-EXAMPLE-AD-ID=\"XYZ123\""
    );
    let parsed = InterstitialDateRange::parse_tag_line(line).expect("parses");
    assert_eq!(
        parsed
            .other_attr("X-CONTENT-MAY-VARY")
            .map(|(v, q)| (v.as_str(), q)),
        Some(("NO", true))
    );
    assert_eq!(
        parsed
            .other_attr("X-TIMELINE-OCCUPIES")
            .map(|(v, q)| (v.as_str(), q)),
        Some(("RANGE", true))
    );
    assert_eq!(
        parsed
            .other_attr("X-TIMELINE-STYLE")
            .map(|(v, q)| (v.as_str(), q)),
        Some(("PRIMARY", true))
    );
    assert_eq!(
        parsed
            .other_attr("X-SKIP-CONTROL-OFFSET")
            .map(|(v, q)| (v.as_str(), q)),
        Some(("2", false))
    );
    assert_eq!(
        parsed
            .other_attr("X-SKIP-CONTROL-DURATION")
            .map(|(v, q)| (v.as_str(), q)),
        Some(("5", false))
    );
    assert_eq!(
        parsed
            .other_attr("X-SKIP-CONTROL-LABEL-ID")
            .map(|(v, q)| (v.as_str(), q)),
        Some(("Exit-Label", true))
    );
    assert_eq!(
        parsed
            .other_attr("X-COM-EXAMPLE-BEACON")
            .map(|(v, q)| (v.as_str(), q)),
        Some(("123", false))
    );
    assert_eq!(
        parsed
            .other_attr("X-COM-EXAMPLE-AD-ID")
            .map(|(v, q)| (v.as_str(), q)),
        Some(("XYZ123", true))
    );
    let names: Vec<&str> = parsed.other_attrs.iter().map(|(n, _)| n.as_str()).collect();
    assert_eq!(
        names,
        [
            "X-CONTENT-MAY-VARY",
            "X-TIMELINE-OCCUPIES",
            "X-TIMELINE-STYLE",
            "X-SKIP-CONTROL-OFFSET",
            "X-SKIP-CONTROL-DURATION",
            "X-SKIP-CONTROL-LABEL-ID",
            "X-COM-EXAMPLE-BEACON",
            "X-COM-EXAMPLE-AD-ID"
        ]
    );
    let again = parsed.to_tag_line().expect("renders");
    for attr in [
        "X-CONTENT-MAY-VARY=\"NO\"",
        "X-TIMELINE-OCCUPIES=\"RANGE\"",
        "X-TIMELINE-STYLE=\"PRIMARY\"",
        "X-SKIP-CONTROL-OFFSET=2",
        "X-SKIP-CONTROL-DURATION=5",
        "X-SKIP-CONTROL-LABEL-ID=\"Exit-Label\"",
        "X-COM-EXAMPLE-BEACON=123",
        "X-COM-EXAMPLE-AD-ID=\"XYZ123\"",
    ] {
        assert!(again.contains(attr), "{attr} lost from {again}");
    }
    assert_eq!(
        InterstitialDateRange::parse_tag_line(&again).unwrap(),
        parsed
    );
    let owner = DateRange::parse_tag_line(line).expect("owner parses");
    assert_eq!(
        DateRange::parse_tag_line(&again).expect("owner parses render"),
        owner
    );
}

/// A caller-built tag carries extra `X-` attributes the same way, and an
/// attribute the crate does model cannot be smuggled through `other_attrs`
/// to override it silently.
#[test]
fn caller_built_other_attrs_render_and_the_modeled_ones_cannot_be_overridden() {
    use broadcast_hls::{AttrValue, ClientAttrName};
    let mut dr = sample();
    let beacon = ClientAttrName::new("X-COM-EXAMPLE-BEACON").unwrap();
    dr.other_attrs
        .push((beacon.clone(), AttrValue::bare("456").unwrap()));
    let line = dr.to_tag_line().expect("renders");
    assert!(line.contains("X-COM-EXAMPLE-BEACON=456"), "{line}");
    assert!(line.contains("X-RESTRICT=\"SKIP,JUMP\""), "{line}");
    let back = InterstitialDateRange::parse_tag_line(&line).unwrap();
    assert_eq!(
        back.other_attrs,
        vec![(beacon.clone(), AttrValue::bare("456").unwrap())]
    );
}
