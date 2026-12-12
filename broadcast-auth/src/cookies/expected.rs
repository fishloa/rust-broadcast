//! RFC 6265 §5.1.3 domain matching and §5.1.4 path matching decisions, hand-derived.
//!
//! `private/specs-verified/ietf/specs/rfc6265_http_state_management.txt`:
//! a domain attribute must domain-match the host (canonicalised, no trailing dot,
//! IP literals and single-label hosts host-only), and a path attribute must be
//! an exact or slash-boundary prefix of the request path. The cookie jar ignores
//! `Expires`, so §5.3 max-age wins.

extern crate alloc;
use alloc::string::ToString;

use url::Url;

use crate::auth::TEST_LIMITS;

use super::CookieJar;

const SECOND_US: u64 = 1_000_000;
const MINUTE_US: u64 = 60 * SECOND_US;

struct Case {
    origin: &'static str,
    response: &'static str,
    line: &'static str,
    probe: &'static str,
    expected: Option<&'static str>,
}

const fn case(
    origin: &'static str,
    response: &'static str,
    line: &'static str,
    probe: &'static str,
    expected: Option<&'static str>,
) -> Case {
    Case {
        origin,
        response,
        line,
        probe,
        expected,
    }
}

const EXPIRES_COMMA: &str = "sid=1; Path=/; Expires=Wed, 21 Oct 2037 07:28:00 GMT";
const EXPIRES_PAST: &str = "sid=1; Path=/; Expires=Thu, 01 Jan 1970 00:00:01 GMT";

const CASES: &[Case] = &[
    case(
        "http://example.com/",
        "http://example.com/",
        "a=1",
        "http://example.com/",
        Some("a=1"),
    ),
    case(
        "http://example.com/",
        "http://example.com/",
        "a=1; Path=/",
        "http://example.com/x",
        Some("a=1"),
    ),
    case(
        "http://example.com/",
        "http://example.com/live/a.ts",
        "a=1",
        "http://example.com/live/b.ts",
        Some("a=1"),
    ),
    case(
        "http://example.com/",
        "http://example.com/live/a.ts",
        "a=1",
        "http://example.com/other",
        None,
    ),
    case(
        "http://example.com/",
        "http://example.com/live/",
        "a=1",
        "http://example.com/live",
        Some("a=1"),
    ),
    case(
        "http://example.com/",
        "http://example.com/live/",
        "a=1",
        "http://example.com/live/x/y",
        Some("a=1"),
    ),
    case(
        "http://example.com/",
        "http://example.com/a/b/c",
        "a=1",
        "http://example.com/a/b/d",
        Some("a=1"),
    ),
    case(
        "http://example.com/",
        "http://example.com/a/b/c",
        "a=1",
        "http://example.com/a/x",
        None,
    ),
    case(
        "http://example.com/",
        "http://example.com//a/b",
        "a=1",
        "http://example.com//a/z",
        Some("a=1"),
    ),
    case(
        "http://example.com/",
        "http://example.com/a//",
        "a=1",
        "http://example.com/a//x",
        Some("a=1"),
    ),
    case(
        "http://example.com/",
        "http://example.com/a",
        "a=1; Path=",
        "http://example.com/zzz",
        Some("a=1"),
    ),
    case(
        "http://example.com/",
        "http://example.com/a/b",
        "a=1; Path=rel",
        "http://example.com/a/c",
        Some("a=1"),
    ),
    case(
        "http://example.com/",
        "http://example.com/a/b",
        "a=1; Path=/a",
        "http://example.com/a",
        Some("a=1"),
    ),
    case(
        "http://example.com/",
        "http://example.com/a/b",
        "a=1; Path=/a",
        "http://example.com/ab",
        None,
    ),
    case(
        "http://example.com/",
        "http://example.com/a/b",
        "a=1; Path=/a",
        "http://example.com/a/b/c",
        Some("a=1"),
    ),
    case(
        "http://example.com/",
        "http://example.com/a/b",
        "a=1; Path=/a/",
        "http://example.com/a",
        None,
    ),
    case(
        "http://example.com/",
        "http://example.com/a/b",
        "a=1; Path=/a/",
        "http://example.com/a/",
        Some("a=1"),
    ),
    case(
        "http://example.com/",
        "http://example.com/",
        "a=1; Path=/Case",
        "http://example.com/case",
        None,
    ),
    case(
        "http://example.com/",
        "http://example.com/",
        "a=1; Path=/Case",
        "http://example.com/Case",
        Some("a=1"),
    ),
    case(
        "http://example.com/",
        "http://example.com/",
        "a=1; Path=/%41",
        "http://example.com/%41",
        Some("a=1"),
    ),
    case(
        "http://example.com/",
        "http://example.com/",
        "a=1; Path=/é",
        "http://example.com/é",
        None,
    ),
    case(
        "http://example.com/",
        "http://example.com/?q=1",
        "a=1",
        "http://example.com/x?q=1",
        Some("a=1"),
    ),
    case(
        "http://example.com/",
        "http://example.com/a/b?x=/y/z",
        "a=1",
        "http://example.com/a/q",
        Some("a=1"),
    ),
    case(
        "http://example.com/",
        "http://example.com/",
        EXPIRES_COMMA,
        "http://example.com/",
        Some("sid=1"),
    ),
    case(
        "http://example.com/",
        "http://example.com/",
        EXPIRES_PAST,
        "http://example.com/",
        Some("sid=1"),
    ),
    case(
        "http://example.com/",
        "http://example.com/",
        "sid=1; Expires=Wed, 21 Oct 2037 07:28:00 GMT; Path=/p",
        "http://example.com/p",
        Some("sid=1"),
    ),
    case(
        "http://example.com/",
        "http://example.com/",
        "sid=1; Max-Age=60; Path=/",
        "http://example.com/",
        Some("sid=1"),
    ),
    case(
        "http://example.com/",
        "http://example.com/",
        "sid=1; Max-Age=0; Path=/",
        "http://example.com/",
        None,
    ),
    case(
        "http://example.com/",
        "http://example.com/",
        "sid=1; Max-Age=-5",
        "http://example.com/",
        None,
    ),
    case(
        "http://example.com/",
        "http://example.com/",
        "sid=1; Max-Age=abc",
        "http://example.com/",
        Some("sid=1"),
    ),
    case(
        "http://example.com/",
        "http://example.com/",
        "sid=1; Secure",
        "http://example.com/",
        None,
    ),
    case(
        "https://example.com/",
        "https://example.com/",
        "sid=1; Secure",
        "https://example.com/",
        Some("sid=1"),
    ),
    case(
        "https://example.com/",
        "https://example.com/",
        "sid=1; Secure; HttpOnly; SameSite=Lax",
        "https://example.com/x",
        Some("sid=1"),
    ),
    case(
        "https://example.com/",
        "https://example.com/",
        "__Secure-s=1; Secure",
        "https://example.com/",
        Some("__Secure-s=1"),
    ),
    case(
        "https://example.com/",
        "https://example.com/",
        "__Secure-s=1",
        "https://example.com/",
        None,
    ),
    case(
        "https://example.com/",
        "https://example.com/",
        "__Host-h=1; Secure; Path=/",
        "https://example.com/",
        Some("__Host-h=1"),
    ),
    case(
        "https://example.com/",
        "https://example.com/",
        "__Host-h=1; Secure; Path=/; Domain=example.com",
        "https://example.com/",
        None,
    ),
    case(
        "https://example.com/",
        "https://example.com/",
        "__Host-h=1; Secure; Path=/x",
        "https://example.com/x",
        None,
    ),
    case(
        "http://example.com/",
        "http://other.example.com/",
        "a=1",
        "http://example.com/",
        None,
    ),
    case(
        "http://example.com/",
        "http://example.com:8080/",
        "a=1",
        "http://example.com/",
        None,
    ),
    case(
        "http://example.com/",
        "https://example.com/",
        "a=1",
        "http://example.com/",
        None,
    ),
    case(
        "http://example.com/",
        "http://example.com/",
        "a=1",
        "http://example.com:8080/",
        None,
    ),
    case(
        "http://example.com/",
        "http://example.com/",
        "a=1",
        "http://other.com/",
        None,
    ),
    case(
        "http://example.com:8080/",
        "http://example.com:8080/",
        "a=1",
        "http://example.com:8080/x",
        Some("a=1"),
    ),
    case(
        "http://example.com:8080/",
        "http://example.com:8080/",
        "a=1",
        "http://example.com:9090/x",
        None,
    ),
    case(
        "http://example.com/",
        "http://example.com/",
        "a=1; Domain=example.com",
        "http://example.com/",
        Some("a=1"),
    ),
    case(
        "http://example.com/",
        "http://example.com/",
        "a=1; Domain=.example.com",
        "http://example.com/",
        Some("a=1"),
    ),
    case(
        "http://example.com/",
        "http://example.com/",
        "a=1; Domain=EXAMPLE.COM",
        "http://example.com/",
        Some("a=1"),
    ),
    case(
        "http://example.com/",
        "http://example.com/",
        "a=1; Domain=Example.Com.",
        "http://example.com/",
        None,
    ),
    case(
        "http://www.example.com/",
        "http://www.example.com/",
        "a=1; Domain=example.com",
        "http://www.example.com/",
        Some("a=1"),
    ),
    case(
        "http://www.example.com/",
        "http://www.example.com/",
        "a=1; Domain=.example.com",
        "http://www.example.com/p",
        Some("a=1"),
    ),
    case(
        "http://a.b.example.com/",
        "http://a.b.example.com/",
        "a=1; Domain=b.example.com",
        "http://a.b.example.com/",
        Some("a=1"),
    ),
    case(
        "http://example.com/",
        "http://example.com/",
        "a=1; Domain=www.example.com",
        "http://example.com/",
        None,
    ),
    case(
        "http://example.com/",
        "http://example.com/",
        "a=1; Domain=other.com",
        "http://example.com/",
        None,
    ),
    case(
        "http://example.com/",
        "http://example.com/",
        "a=1; Domain=ample.com",
        "http://example.com/",
        None,
    ),
    case(
        "http://example.com/",
        "http://example.com/",
        "a=1; Domain=com",
        "http://example.com/",
        Some("a=1"),
    ),
    case(
        "http://example.com/",
        "http://example.com/",
        "a=1; Domain=.com",
        "http://example.com/",
        Some("a=1"),
    ),
    case(
        "http://example.co.uk/",
        "http://example.co.uk/",
        "a=1; Domain=co.uk",
        "http://example.co.uk/",
        Some("a=1"),
    ),
    case(
        "http://example.com/",
        "http://example.com/",
        "a=1; Domain=",
        "http://example.com/",
        Some("a=1"),
    ),
    case(
        "http://example.com/",
        "http://example.com/",
        "a=1; Domain=.",
        "http://example.com/",
        Some("a=1"),
    ),
    case(
        "http://example.com/",
        "http://example.com/",
        "a=1; Domain=exa mple.com",
        "http://example.com/",
        None,
    ),
    case(
        "http://example.com/",
        "http://example.com/",
        "a=1; Domain=xn--invalid-.com",
        "http://example.com/",
        None,
    ),
    case(
        "http://127.0.0.1/",
        "http://127.0.0.1/",
        "a=1",
        "http://127.0.0.1/",
        Some("a=1"),
    ),
    case(
        "http://127.0.0.1/",
        "http://127.0.0.1/",
        "a=1; Domain=127.0.0.1",
        "http://127.0.0.1/",
        Some("a=1"),
    ),
    case(
        "http://127.0.0.1/",
        "http://127.0.0.1/",
        "a=1; Domain=.0.0.1",
        "http://127.0.0.1/",
        None,
    ),
    case(
        "http://127.0.0.1/",
        "http://127.0.0.1/",
        "a=1; Domain=0.0.1",
        "http://127.0.0.1/",
        None,
    ),
    case(
        "http://[::1]:8080/",
        "http://[::1]:8080/",
        "a=1",
        "http://[::1]:8080/",
        Some("a=1"),
    ),
    case(
        "http://[::1]:8080/",
        "http://[::1]:8080/",
        "a=1; Domain=::1",
        "http://[::1]:8080/",
        None,
    ),
    case(
        "http://localhost/",
        "http://localhost/",
        "a=1; Domain=localhost",
        "http://localhost/",
        Some("a=1"),
    ),
    case(
        "http://localhost/",
        "http://localhost/",
        "a=1",
        "http://localhost/",
        Some("a=1"),
    ),
    case(
        "http://bücher.example/",
        "http://bücher.example/",
        "a=1; Domain=bücher.example",
        "http://bücher.example/",
        None,
    ),
    case(
        "http://bücher.example/",
        "http://bücher.example/",
        "a=1; Domain=xn--bcher-kva.example",
        "http://bücher.example/",
        Some("a=1"),
    ),
    case(
        "rtsp://cam.example/",
        "rtsp://cam.example/",
        "a=1",
        "rtsp://cam.example/",
        None,
    ),
    case(
        "http://example.com/",
        "http://example.com/",
        "bad line without equals",
        "http://example.com/",
        None,
    ),
    case(
        "http://example.com/",
        "http://example.com/",
        "=novalue",
        "http://example.com/",
        None,
    ),
    case(
        "http://example.com/",
        "http://example.com/",
        " sp = v ; Path=/",
        "http://example.com/",
        Some("sp=v"),
    ),
];

fn headers(line: &str) -> http::HeaderMap {
    let mut map = http::HeaderMap::new();
    let value =
        http::HeaderValue::from_str(line).unwrap_or_else(|_| http::HeaderValue::from_static(""));
    map.append(http::header::SET_COOKIE, value);
    map
}

#[test]
fn rfc6265_domain_and_path_decisions() {
    let mut failures = alloc::vec::Vec::new();
    for c in CASES {
        let origin = Url::parse(c.origin).unwrap();
        let response = Url::parse(c.response).unwrap();
        let probe = Url::parse(c.probe).unwrap();
        let mut jar = CookieJar::new(&origin, TEST_LIMITS);
        jar.receive(&response, &headers(c.line), 0);
        let actual = jar.header_for(&probe, MINUTE_US / 2);
        if actual.as_deref() != c.expected {
            failures.push((c.origin, c.line, c.probe, c.expected, actual));
        }
    }
    assert!(failures.is_empty(), "{failures:#?}");
    assert!(CASES.len() >= 60, "{}", CASES.len());
}

#[test]
fn foreign_domain_cookie_is_refused_not_merely_unmatched() {
    let origin = Url::parse("http://example.com/").unwrap();
    let mut jar = CookieJar::new(&origin, TEST_LIMITS);
    jar.receive(&origin, &headers("a=1; Domain=other.com"), 0);
    jar.receive(&origin, &headers("b=2; Domain=example.com"), 0);
    assert_eq!(
        jar.export(0),
        alloc::vec![("b".to_string(), "2".to_string())]
    );
}
