//! The HLS Interstitials attribute set (draft-pantos-hls-rfc8216bis
//! Appendix D §D.2) on the typed [`DateRange`]: `X-ASSET-URI`/
//! `X-ASSET-LIST`, `X-RESUME-OFFSET`, `X-PLAYOUT-LIMIT`, `X-SNAP`,
//! `X-RESTRICT`. `ssai-runtime` renders a per-viewer interstitial tag through
//! exactly this API, so its injection and quoting rules are pinned here.

use broadcast_hls::{
    DateRange, DateRangeError, DecimalSeconds, Error, INTERSTITIAL_ASSET_LIST,
    INTERSTITIAL_ASSET_URI, INTERSTITIAL_CLASS, INTERSTITIAL_PLAYOUT_LIMIT, INTERSTITIAL_RESTRICT,
    INTERSTITIAL_RESUME_OFFSET, INTERSTITIAL_SNAP, ProgramDateTime,
};

const START: &str = "2020-01-02T21:55:44.000Z";

fn interstitial() -> DateRange {
    let mut range = DateRange::new("ad1")
        .and_then(|r| r.with_class(INTERSTITIAL_CLASS))
        .and_then(|r| {
            r.with_start(ProgramDateTime::parse(START).expect("a valid start date"))
                .with_duration(DecimalSeconds::new(15.0).expect("15 s"))
                .pipe_quoted(INTERSTITIAL_ASSET_URI, "http://example.com/ad1.m3u8")
        })
        .expect("a valid interstitial range");
    range
        .set_float_client_attr(INTERSTITIAL_RESUME_OFFSET, Some(0.0))
        .expect("a valid resume offset");
    range
        .set_identifier_list(INTERSTITIAL_RESTRICT, Some(&["SKIP", "JUMP"]))
        .expect("valid restrict identifiers");
    range
}

trait PipeQuoted: Sized {
    fn pipe_quoted(self, name: &str, value: &str) -> broadcast_hls::Result<Self>;
}

impl PipeQuoted for DateRange {
    fn pipe_quoted(mut self, name: &str, value: &str) -> broadcast_hls::Result<Self> {
        self.set_quoted_client_attr(name, Some(value))?;
        Ok(self)
    }
}

/// Appendix D §D.6 example shape: the fixed attribute order and spelling an
/// interstitial tag has always rendered.
#[test]
fn the_spec_example_shape_renders_in_the_interstitial_attribute_order() {
    let line = interstitial().to_tag_line().expect("a valid tag");
    assert_eq!(
        line,
        "#EXT-X-DATERANGE:ID=\"ad1\",CLASS=\"com.apple.hls.interstitial\",\
         START-DATE=\"2020-01-02T21:55:44.000Z\",DURATION=15,\
         X-ASSET-URI=\"http://example.com/ad1.m3u8\",X-RESUME-OFFSET=0,\
         X-RESTRICT=\"SKIP,JUMP\""
    );
}

#[test]
fn every_interstitial_attribute_round_trips_through_the_typed_accessors() {
    let range = interstitial();
    let line = range.to_tag_line().expect("a valid tag");
    let back = DateRange::parse_tag_line(&line).expect("the rendered tag parses");
    assert_eq!(back, range);
    assert_eq!(back.class(), Some(INTERSTITIAL_CLASS));
    assert_eq!(
        back.float_client_attr(INTERSTITIAL_RESUME_OFFSET),
        Some(0.0)
    );
    assert_eq!(
        back.identifier_list(INTERSTITIAL_RESTRICT),
        ["SKIP", "JUMP"]
    );
    assert_eq!(
        back.client_attr(&broadcast_hls::ClientAttrName::new(INTERSTITIAL_ASSET_URI).unwrap())
            .map(broadcast_hls::AttrValue::as_str),
        Some("http://example.com/ad1.m3u8")
    );

    let mut asset_list = range.clone();
    asset_list
        .set_quoted_client_attr(INTERSTITIAL_ASSET_URI, None::<&str>)
        .expect("removing a quoted attribute");
    asset_list
        .set_quoted_client_attr(INTERSTITIAL_ASSET_LIST, Some("http://example.com/adv.json"))
        .expect("an asset list");
    asset_list
        .set_float_client_attr(INTERSTITIAL_PLAYOUT_LIMIT, Some(20.0))
        .expect("a playout limit");
    asset_list
        .set_identifier_list(INTERSTITIAL_SNAP, Some(&["OUT", "IN"]))
        .expect("valid snap identifiers");
    let line = asset_list.to_tag_line().expect("a valid tag");
    assert!(line.contains("X-ASSET-LIST=\"http://example.com/adv.json\""));
    assert!(line.contains("X-PLAYOUT-LIMIT=20"));
    assert!(line.contains("X-SNAP=\"OUT,IN\""));
    assert!(!line.contains("X-ASSET-URI"));
    assert_eq!(
        DateRange::parse_tag_line(&line).expect("parses"),
        asset_list
    );
}

/// The anti-cheat property: mutating any typed value changes the rendered tag,
/// which a raw passthrough of the parsed text could not satisfy.
#[test]
fn mutating_a_field_changes_the_output() {
    let base = interstitial();
    let base_line = base.to_tag_line().expect("a valid tag");

    let mut changed = base.clone();
    changed.set_id("different-id").expect("a different id");
    assert_ne!(changed.to_tag_line().expect("valid"), base_line);

    let mut changed = base.clone();
    changed
        .set_float_client_attr(INTERSTITIAL_RESUME_OFFSET, Some(5.0))
        .expect("a resume offset");
    assert_ne!(changed.to_tag_line().expect("valid"), base_line);

    let mut changed = base.clone();
    changed
        .set_identifier_list(INTERSTITIAL_RESTRICT, Some(&["SKIP"]))
        .expect("one identifier");
    assert_ne!(changed.to_tag_line().expect("valid"), base_line);

    let mut changed = base;
    changed
        .set_quoted_client_attr(
            INTERSTITIAL_ASSET_URI,
            Some("http://example.com/other.m3u8"),
        )
        .expect("another asset uri");
    assert_ne!(changed.to_tag_line().expect("valid"), base_line);
}

/// An ad-server-supplied `"`, CR or LF in a quoted attribute, or a list
/// identifier carrying a `,` or `"`, is refused — never rendered into the
/// playlist, where it would terminate the attribute list and inject tag lines.
#[test]
fn injection_capable_values_are_refused() {
    for bad in [
        "http://example.com/a.m3u8\"\r\n#EXT-X-ENDLIST",
        "ad\"1",
        "a\rb",
        "a\nb",
    ] {
        let mut range = interstitial();
        let err = range
            .set_quoted_client_attr(INTERSTITIAL_ASSET_URI, Some(bad))
            .expect_err(bad);
        assert!(
            matches!(
                err,
                Error::InvalidAttrValue { .. }
                    | Error::InvalidQuotedString { .. }
                    | Error::InvalidAttributeList { .. }
            ),
            "{bad:?}: {err:?}"
        );
        let mut range = interstitial();
        assert!(
            range
                .set_identifier_list(INTERSTITIAL_SNAP, Some(&[bad]))
                .is_err(),
            "{bad:?}"
        );
    }
}

#[test]
fn identifier_list_tokens_trim_and_drop_empties_on_parse() {
    let line = interstitial().to_tag_line().expect("a valid tag");
    let base = line.replace(",X-RESTRICT=\"SKIP,JUMP\"", "");
    for (attr, expect) in [
        (",X-SNAP=\" OUT , IN \"", vec!["OUT", "IN"]),
        (",X-SNAP=\"OUT,\"", vec!["OUT"]),
        (",X-RESTRICT=\" SKIP , JUMP \"", vec!["SKIP", "JUMP"]),
        (",X-RESTRICT=\"SKIP,\"", vec!["SKIP"]),
        (",X-SNAP=\"OUT,SIDEWAYS\"", vec!["OUT", "SIDEWAYS"]),
    ] {
        let line = format!("{base}{attr}");
        let parsed = DateRange::parse_tag_line(&line).unwrap_or_else(|e| panic!("{attr}: {e}"));
        let name = attr
            .trim_start_matches(',')
            .split('=')
            .next()
            .expect("an attribute name");
        assert_eq!(parsed.identifier_list(name), expect, "{attr}");
    }
}

#[test]
fn a_negative_resume_offset_is_signed_and_round_trips() {
    let mut range = interstitial();
    range
        .set_float_client_attr(INTERSTITIAL_RESUME_OFFSET, Some(-5.0))
        .expect("a signed offset");
    let line = range.to_tag_line().expect("a valid tag");
    assert!(line.contains("X-RESUME-OFFSET=-5"), "{line}");
    assert_eq!(
        DateRange::parse_tag_line(&line)
            .expect("parses")
            .float_client_attr(INTERSTITIAL_RESUME_OFFSET),
        Some(-5.0)
    );
}

#[test]
fn non_finite_floats_and_empty_list_tokens_are_refused() {
    for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
        let mut range = interstitial();
        assert!(
            matches!(
                range.set_float_client_attr(INTERSTITIAL_RESUME_OFFSET, Some(bad)),
                Err(Error::InvalidDateRange {
                    reason: DateRangeError::InvalidDurationValue,
                    ..
                })
            ),
            "{bad}"
        );
    }
    let mut range = interstitial();
    assert!(matches!(
        range.set_identifier_list(INTERSTITIAL_SNAP, Some(&[""])),
        Err(Error::InvalidDateRange {
            reason: DateRangeError::InvalidIdentifierListToken,
            ..
        })
    ));
}

#[test]
fn an_empty_identifier_list_or_none_removes_the_attribute() {
    let mut range = interstitial();
    let without = range
        .to_tag_line()
        .expect("valid")
        .replace(",X-RESTRICT=\"SKIP,JUMP\"", "");
    range
        .set_identifier_list(INTERSTITIAL_RESTRICT, Some(&[] as &[&str]))
        .expect("an empty list");
    assert_eq!(range.to_tag_line().expect("valid"), without);
    range
        .set_float_client_attr(INTERSTITIAL_RESUME_OFFSET, None)
        .expect("clear the offset");
    assert!(
        !range
            .to_tag_line()
            .expect("valid")
            .contains("X-RESUME-OFFSET")
    );
}

#[test]
fn an_attribute_name_outside_the_client_namespace_is_refused() {
    let mut range = interstitial();
    assert!(matches!(
        range.set_quoted_client_attr("ASSET-URI", Some("http://x/a.m3u8")),
        Err(Error::InvalidClientAttrName { .. })
    ));
    assert!(matches!(
        range.set_float_client_attr("RESUME-OFFSET", Some(0.0)),
        Err(Error::InvalidClientAttrName { .. })
    ));
}

/// The interstitial attribute block is exactly the one `ssai-runtime` renders
/// for a real fixture's break, byte for byte.
#[test]
fn a_real_interstitial_line_round_trips_byte_identically() {
    let line = test_fixtures::read_to_string("hls/interstitial/session-daterange.txt");
    let line = line.trim();
    let parsed = DateRange::parse_tag_line(line).expect("the fixture parses");
    assert_eq!(parsed.to_tag_line().expect("re-renders"), line);
    assert_eq!(parsed.class(), Some(INTERSTITIAL_CLASS));
    let asset = broadcast_hls::ClientAttrName::new(INTERSTITIAL_ASSET_URI).expect("a client name");
    assert!(parsed.client_attr(&asset).is_some());
}

/// A decimal and a date the producer already spelled travel unchanged, and
/// `from_parts` keeps the caller's date text.
#[test]
fn a_kept_spelling_is_written_unchanged() {
    let mut range = interstitial();
    range
        .set_float_client_attr_text(INTERSTITIAL_RESUME_OFFSET, Some("2.25"))
        .expect("a decimal");
    range
        .set_start_text(Some("2020-01-02T21:55:44.500Z"))
        .expect("a date with a fraction");
    let line = range.to_tag_line().expect("a valid tag");
    assert!(line.contains("X-RESUME-OFFSET=2.25"), "{line}");
    assert!(
        line.contains("START-DATE=\"2020-01-02T21:55:44.500Z\""),
        "{line}"
    );
    assert_eq!(
        DateRange::parse_tag_line(&line)
            .expect("parses")
            .start_text(),
        Some("2020-01-02T21:55:44.500Z")
    );
    for bad in ["nan", "inf", "1,5", " 1"] {
        let mut range = interstitial();
        assert!(
            matches!(
                range.set_float_client_attr_text(INTERSTITIAL_PLAYOUT_LIMIT, Some(bad)),
                Err(Error::InvalidDateRange { .. })
            ),
            "{bad}"
        );
    }
    let mut range = interstitial();
    assert!(range.set_start_text(Some("2020-02-30T00:00:00Z")).is_err());
}

/// A hex payload is written exactly as given (either digit case) and only a
/// hexadecimal-sequence is accepted.
#[test]
fn a_hex_payload_is_written_as_given() {
    let name = || broadcast_hls::ClientAttrName::new("X-TITLE-UTF8").expect("a client name");
    let mut range = interstitial();
    range
        .set_client_attr_hex(name(), "0x446965")
        .expect("an uppercase hex payload");
    assert!(
        range
            .to_tag_line()
            .expect("a valid tag")
            .contains("X-TITLE-UTF8=0x446965")
    );
    let mut range = interstitial();
    range
        .set_client_attr_hex(name(), "0x4469656166")
        .expect("a lowercase hex payload");
    let line = range.to_tag_line().expect("a valid tag");
    assert!(line.contains("X-TITLE-UTF8=0x4469656166"), "{line}");
    assert_eq!(
        DateRange::parse_tag_line(&line)
            .expect("the owner parses its own tag")
            .to_tag_line()
            .expect("re-renders"),
        line
    );
    for bad in ["446965", "0x", "0xZZ", "0x44 69"] {
        let mut range = interstitial();
        assert!(
            matches!(
                range.set_client_attr_hex(name(), bad),
                Err(Error::InvalidDateRange { .. }) | Err(Error::InvalidAttrValue { .. })
            ),
            "{bad}"
        );
    }
}

/// A setter on an attribute the tag does not carry yet validates the tag with
/// the value in it, so it is never stored unrenderable.
#[test]
fn a_new_client_attribute_is_validated_once_installed() {
    let mut range = DateRange::new("x")
        .expect("an id")
        .with_class("vendor.example")
        .expect("a class");
    range
        .set_quoted_client_attr(INTERSTITIAL_ASSET_URI, Some("http://example.com/a.m3u8"))
        .expect("a first client attribute");
    let line = range.to_tag_line().expect("a valid tag");
    assert!(
        line.contains("X-ASSET-URI=\"http://example.com/a.m3u8\""),
        "{line}"
    );
}
