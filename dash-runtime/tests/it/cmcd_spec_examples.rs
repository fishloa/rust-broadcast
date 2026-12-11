//! CTA-5004-B section 8.1 (Request mode): every example's raw keys parse, and
//! the encoder reproduces the raw keys, the query argument and the four
//! headers exactly. The examples are read from the private transcription at
//! run time (`private/specs-verified/cta/cta-5004-b/cta-5004-b-cmcd.md`).

use dash_runtime::cmcd::{CmcdHeader, CmcdKey, CmcdPayload, CmcdValue};

pub struct Example {
    pub title: String,
    pub raw: String,
    pub query: String,
    pub headers: Vec<(String, String)>,
}

fn code(line: &str) -> &str {
    line.trim().trim_matches('`')
}

/// The Request-mode examples of section 8.1, in document order.
pub fn request_mode_examples() -> Option<Vec<Example>> {
    let text = test_fixtures::spec_string("cta/cta-5004-b/cta-5004-b-cmcd.md", "cmcd examples")?;
    let start = text.find("### 8.1 Request mode").expect("section 8.1");
    let end = text.find("### 8.2 Event mode").expect("section 8.2");
    let lines: Vec<&str> = text[start..end].lines().collect();
    let mut out = Vec::new();
    let mut title = String::new();
    let mut i = 0;
    while i < lines.len() {
        let line = lines[i].trim();
        if let Some(t) = line.strip_prefix("#### ") {
            title = t.to_owned();
        }
        if line == "Raw keys:" {
            let raw = code(lines[i + 2]).to_owned();
            assert_eq!(lines[i + 4].trim(), "Query-arg:", "{title}");
            let query = code(lines[i + 6]).to_owned();
            assert_eq!(lines[i + 8].trim(), "Headers:", "{title}");
            let mut headers = Vec::new();
            let mut j = i + 10;
            loop {
                let l = lines[j].trim();
                if !l.is_empty() {
                    let (name, value) = code(l).split_once(": ").expect("header line");
                    headers.push((name.to_owned(), value.to_owned()));
                    if l.ends_with('`') {
                        break;
                    }
                }
                j += 1;
            }
            out.push(Example {
                title: title.clone(),
                raw,
                query,
                headers,
            });
            i = j;
        }
        i += 1;
    }
    Some(out)
}

#[test]
fn every_request_mode_example_round_trips_exactly() {
    let Some(examples) = request_mode_examples() else {
        return;
    };
    assert!(examples.len() >= 15, "found {} examples", examples.len());
    for ex in &examples {
        let payload = CmcdPayload::parse(&ex.raw).unwrap_or_else(|e| panic!("{}: {e}", ex.title));
        assert_eq!(payload.to_string(), ex.raw, "{}: raw", ex.title);
        assert_eq!(payload.to_query(), ex.query, "{}: query", ex.title);
        assert_eq!(
            payload.to_headers().unwrap(),
            ex.headers,
            "{}: headers",
            ex.title
        );
    }
}

#[test]
fn the_standard_video_request_is_built_from_typed_values() {
    let Some(examples) = request_mode_examples() else {
        return;
    };
    let mut p = CmcdPayload::new();
    p.insert(CmcdKey::V, CmcdValue::integer(2));
    p.insert(CmcdKey::Tb, CmcdValue::list(vec![(6000, Some("v"))]));
    p.insert(CmcdKey::Sta, CmcdValue::token("p"));
    p.insert(CmcdKey::St, CmcdValue::token("v"));
    p.insert(CmcdKey::Sid, CmcdValue::string("session-id-123"));
    p.insert(CmcdKey::Sf, CmcdValue::token("d"));
    p.insert(CmcdKey::Rtp, CmcdValue::integer(12000));
    p.insert(CmcdKey::Ot, CmcdValue::token("v"));
    p.insert(
        CmcdKey::Nor,
        CmcdValue::string_list(vec!["next-seg.mp4".to_owned()]),
    );
    p.insert(CmcdKey::Mtp, CmcdValue::list(vec![(15000, None)]));
    p.insert(CmcdKey::Dl, CmcdValue::integer(1000));
    p.insert(CmcdKey::D, CmcdValue::integer(4000));
    p.insert(CmcdKey::Cid, CmcdValue::string("content-id-123"));
    p.insert(CmcdKey::Br, CmcdValue::list(vec![(3000, Some("v"))]));
    p.insert(CmcdKey::Bl, CmcdValue::list(vec![(2000, None)]));
    assert_eq!(p.to_string(), examples[0].raw);
}

#[test]
fn a_true_boolean_is_the_bare_key_and_a_false_one_is_never_written_by_insert() {
    let mut p = CmcdPayload::new();
    p.insert(CmcdKey::Su, CmcdValue::boolean(true));
    p.insert(CmcdKey::Bs, CmcdValue::boolean(false));
    assert_eq!(p.to_string(), "su");
}

#[test]
fn strings_escape_quotes_and_backslashes() {
    let mut p = CmcdPayload::new();
    p.insert(CmcdKey::Cid, CmcdValue::string("a\"b\\c"));
    assert_eq!(p.to_string(), r#"cid="a\"b\\c""#);
    assert_eq!(CmcdPayload::parse(&p.to_string()).unwrap(), p);
}

#[test]
fn a_decimal_keeps_at_least_one_fraction_digit() {
    let mut p = CmcdPayload::new();
    p.insert(CmcdKey::Pr, CmcdValue::decimal_thousandths(2000));
    assert_eq!(p.to_string(), "pr=2.0");
    p.insert(CmcdKey::Pr, CmcdValue::decimal_thousandths(1250));
    assert_eq!(p.to_string(), "pr=1.25");
}

#[test]
fn a_query_is_appended_after_an_existing_one() {
    let mut p = CmcdPayload::new();
    p.insert(CmcdKey::V, CmcdValue::integer(2));
    let mut url = url::Url::parse("https://cdn.example/a/seg.m4s?token=1").unwrap();
    p.append_to_url(&mut url);
    assert_eq!(
        url.as_str(),
        "https://cdn.example/a/seg.m4s?token=1&CMCD=v%3D2"
    );
    let mut bare = url::Url::parse("https://cdn.example/a/seg.m4s").unwrap();
    p.append_to_url(&mut bare);
    assert_eq!(bare.as_str(), "https://cdn.example/a/seg.m4s?CMCD=v%3D2");
}

#[test]
fn every_reserved_key_has_its_table_1_header() {
    assert_eq!(CmcdKey::Bl.header(), Some(CmcdHeader::Request));
    assert_eq!(CmcdKey::Br.header(), Some(CmcdHeader::Object));
    assert_eq!(CmcdKey::Rtp.header(), Some(CmcdHeader::Status));
    assert_eq!(CmcdKey::Msd.header(), Some(CmcdHeader::Session));
    assert_eq!(CmcdKey::E.header(), None);
    assert_eq!(CmcdKey::parse_name("ttfbb"), Some(CmcdKey::Ttfbb));
    assert_eq!(CmcdKey::parse_name("x-custom"), None);
}

#[test]
fn malformed_payloads_are_refused() {
    for bad in [
        "",
        "v=",
        "v=2,",
        "bl=(1",
        "cid=\"unterminated",
        "Bl=1",
        "pr=1.2345",
        "d=1234567890123456",
    ] {
        assert!(CmcdPayload::parse(bad).is_err(), "{bad:?} parsed");
    }
}

#[test]
fn custom_keys_parse_and_are_refused_in_header_mode() {
    let p = CmcdPayload::parse("com.example-x=\"y\",v=2").unwrap();
    assert_eq!(p.to_string(), "com.example-x=\"y\",v=2");
    assert!(p.to_headers().is_err());
}

/// RFC 8941 4.2.2: a repeated dictionary key overwrites the value in place.
#[test]
fn a_repeated_key_keeps_its_place_and_takes_the_last_value() {
    let p = CmcdPayload::parse("v=1,cid=\"a\",v=2").unwrap();
    assert_eq!(p.to_string(), "v=2,cid=\"a\"");
}

/// RFC 8941 sections 3.3.1-3.3.4: a value outside its type's grammar would
/// make the whole payload invalid, so it is refused and the key left out.
#[test]
fn values_outside_the_structured_field_grammar_are_refused() {
    let mut p = CmcdPayload::new();
    assert!(!p.insert(CmcdKey::Cid, CmcdValue::string("caf\u{e9}")));
    assert!(!p.insert(CmcdKey::Cid, CmcdValue::string("a\u{1}b")));
    assert!(!p.insert(CmcdKey::Ot, CmcdValue::token("9v")));
    assert!(!p.insert(CmcdKey::Ot, CmcdValue::token("v v")));
    assert!(!p.insert(CmcdKey::D, CmcdValue::integer(1_000_000_000_000_000)));
    assert!(!p.insert(CmcdKey::Br, CmcdValue::list(vec![(i64::MAX, Some("v"))])));
    assert!(!p.insert(CmcdKey::Br, CmcdValue::list(vec![(1, Some("V"))])));
    assert!(!p.insert(
        CmcdKey::Pr,
        CmcdValue::decimal_thousandths(1_000_000_000_000_000)
    ));
    assert!(p.is_empty(), "{p}");
    assert!(p.insert(CmcdKey::D, CmcdValue::integer(999_999_999_999_999)));
    assert!(p.insert(CmcdKey::Ot, CmcdValue::token("*a:b/c")));
}

/// CTA-5004-B Table 1: `sid` holds at most 64 characters, `cid` at most 128.
#[test]
fn over_long_session_and_content_ids_are_refused() {
    let mut p = CmcdPayload::new();
    assert!(!p.insert(CmcdKey::Sid, CmcdValue::string(&"s".repeat(65))));
    assert!(p.insert(CmcdKey::Sid, CmcdValue::string(&"s".repeat(64))));
    assert!(!p.insert(CmcdKey::Cid, CmcdValue::string(&"c".repeat(129))));
    assert!(p.insert(CmcdKey::Cid, CmcdValue::string(&"c".repeat(128))));
}

/// RFC 8941 section 4.2.2: optional whitespace may follow the comma.
#[test]
fn whitespace_after_a_member_separator_is_accepted() {
    let p = CmcdPayload::parse("cid=\"a\",  v=2").unwrap();
    assert_eq!(p.to_string(), "cid=\"a\",v=2");
}
