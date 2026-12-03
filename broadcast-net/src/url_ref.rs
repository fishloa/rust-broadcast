//! Guarded RFC 3986 §5 reference resolution (issue #2458).
//!
//! One resolver for every manifest reader in the workspace. The `url` crate
//! implements RFC 3986 §5 (as the WHATWG URL algorithm) via [`Url::join`], but
//! it *deletes* a raw TAB, CR or LF instead of rejecting it, so `a\r\nb` would
//! join to a clean-looking `ab` and a manifest reference could become a
//! request to a URL the manifest never named. [`resolve`] therefore rejects any
//! reference (or base) containing an ASCII control character *before* joining;
//! otherwise the result is exactly `Url::join`'s.
//!
//! `url` is `no_std` + `alloc`, so this module needs neither `std` nor the
//! crate's `std` feature.

use alloc::string::ToString;

use url::Url;

/// Why a reference could not be resolved.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Error {
    /// The reference (or the base) contained an ASCII control character, which
    /// RFC 3986 §2 does not allow in a URI.
    ForbiddenChar(char),
    /// The base or the joined reference did not parse as a URL.
    Parse,
    /// The joined reference is not an `http`/`https` URL, or it drops from
    /// `https` to `http`: [`resolve_http`] refuses both.
    ForbiddenScheme,
}

impl Error {
    /// Stable label for this error kind.
    pub fn name(&self) -> &'static str {
        match self {
            Self::ForbiddenChar(_) => "forbidden char",
            Self::Parse => "parse",
            Self::ForbiddenScheme => "forbidden scheme",
        }
    }
}

broadcast_core::impl_spec_display!(Error);

impl core::error::Error for Error {}

/// Result alias for this module.
pub type Result<T> = core::result::Result<T, Error>;

/// The first character of `s` that cannot appear in a URI: an ASCII control
/// character (CR, LF, TAB, other C0, DEL) or a space.
///
/// RFC 3986 §2 restricts a URI to a US-ASCII subset with neither, and the
/// WHATWG parser behind [`Url::join`] deletes TAB, CR and LF outright while
/// percent-encoding a space — in both cases joining a *different* URL than the
/// text names, so a reference carrying one is refused before the join. The
/// space is included because a manifest reader that normalises XML attribute
/// whitespace (XML 1.0 §3.3.3 turns a TAB, LF or CR in an attribute into a
/// space) hands the resolver exactly such a renamed reference.
pub fn first_forbidden_char(s: &str) -> Option<char> {
    s.chars().find(|c| c.is_ascii_control() || *c == ' ')
}

/// Whether `a` and `b` share an origin (scheme, host and port; RFC 6454 §4),
/// the test a credential or cookie must pass before it is sent to another URL.
/// A scheme's default port equals the explicit one, scheme and host compare
/// case-insensitively, and userinfo, path and query play no part.
pub fn same_origin(a: &Url, b: &Url) -> bool {
    a.origin() == b.origin()
}

const FILE_SCHEME: &str = "file";
const DRIVE_DELIMITERS: [u8; 2] = [b':', b'|'];

/// A `file:` base whose last path segment, beyond the first, looks like a
/// Windows drive letter (`p:`). The `url` crate's join mishandles `..` against
/// it: a debug build fails an assertion in the parser and a release build
/// returns a URL that keeps the drive-letter segment (`file:///a/p:` joined
/// with a parent-directory reference gives `file:///a/p:/b`, not `file:///b`). No manifest lives in
/// such a file, so the base is refused rather than resolved wrongly.
fn ends_in_drive_letter_segment(base: &Url) -> bool {
    if base.scheme() != FILE_SCHEME {
        return false;
    }
    let Some(segments) = base.path_segments() else {
        return false;
    };
    let segments: alloc::vec::Vec<&str> = segments.collect();
    segments.len() > 1
        && segments.last().is_some_and(|last| {
            matches!(last.as_bytes(), [letter, delimiter]
                if letter.is_ascii_alphabetic() && DRIVE_DELIMITERS.contains(delimiter))
        })
}

/// Resolve `reference` against `base`, per RFC 3986 §5.2.
///
/// # Errors
/// [`Error::ForbiddenChar`] when the reference or the base contains a control
/// character; [`Error::Parse`] when the two do not join into a URL, or when a
/// `file:` base ends in a drive-letter-shaped segment (see the `url` crate's
/// join defect noted on that refusal).
pub fn resolve(base: &Url, reference: &str) -> Result<Url> {
    if let Some(c) = first_forbidden_char(reference) {
        return Err(Error::ForbiddenChar(c));
    }
    if let Some(c) = first_forbidden_char(base.as_str()) {
        return Err(Error::ForbiddenChar(c));
    }
    if ends_in_drive_letter_segment(base) {
        return Err(Error::Parse);
    }
    base.join(reference).map_err(|_| Error::Parse)
}

/// Resolve `reference` against the URL text `base`, returning the joined URL
/// as text.
///
/// # Errors
/// As [`resolve`], plus [`Error::Parse`] when `base` is not a URL.
pub fn resolve_str(base: &str, reference: &str) -> Result<alloc::string::String> {
    let base = Url::parse(base).map_err(|_| Error::Parse)?;
    resolve(&base, reference).map(|joined| joined.to_string())
}

/// `http`, the only scheme a manifest reference may resolve to over a plain
/// connection.
const HTTP: &str = "http";
/// `https`.
const HTTPS: &str = "https";

/// [`resolve`], then require the joined URL to be an `http`/`https` one reached
/// without downgrading `https` to `http`.
///
/// A manifest is remote input: a playlist, `EXT-X-KEY`, `EXT-X-MAP` or Smooth
/// `Url` template naming `file:`, `ftp:` or an `https`->`http` downgrade must
/// not become a fetch the caller performs — a key reference downgraded to
/// `http` would leak the key fetch in clear. Cross-origin `http(s)` itself is
/// ordinary, so only the scheme is restricted.
///
/// # Errors
/// As [`resolve`], plus [`Error::ForbiddenScheme`] when the joined URL's scheme
/// is neither `http` nor `https`, or when it is `http` and `base` is `https`.
pub fn resolve_http(base: &Url, reference: &str) -> Result<Url> {
    let joined = resolve(base, reference)?;
    let scheme = joined.scheme();
    if scheme == HTTPS || (scheme == HTTP && base.scheme() != HTTPS) {
        return Ok(joined);
    }
    Err(Error::ForbiddenScheme)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn same_origin_compares_scheme_host_and_port_only() {
        let url = |s: &str| Url::parse(s).expect("parses");
        let table = [
            ("http://h/a", "http://h/b?q=1", true),
            ("http://h/a", "http://h:80/b", true),
            ("https://h/a", "https://h:443/b", true),
            ("http://h/a", "http://h:8080/b", false),
            ("HTTP://H/a", "http://h/b", true),
            ("http://h/a", "https://h/a", false),
            ("http://h/a", "http://other/a", false),
            ("http://u:p@h/a", "http://h/a", true),
            ("http://h/a", "http://sub.h/a", false),
        ];
        for (a, b, expected) in table {
            assert_eq!(same_origin(&url(a), &url(b)), expected, "{a} vs {b}");
            assert_eq!(same_origin(&url(b), &url(a)), expected, "{b} vs {a}");
        }
    }

    fn base() -> Url {
        Url::parse("http://h/a/b/playlist.mpd").expect("base parses")
    }

    #[test]
    fn control_characters_are_rejected_before_joining() {
        for evil in [
            "seg\r\n1.m4s",
            "seg\n1.m4s",
            "seg\r1.m4s",
            "seg\t1.m4s",
            "seg\u{0}1.m4s",
            "seg\u{1b}[31m",
            "seg\u{7f}",
            "seg 1.m4s",
            "/di\r\nr/seg.m4s",
            "http://cdn/seg\r\n.m4s",
        ] {
            let first = first_forbidden_char(evil).expect("has one");
            assert_eq!(
                resolve(&base(), evil),
                Err(Error::ForbiddenChar(first)),
                "{evil:?}"
            );
            assert_eq!(
                resolve_str("http://h/a/b/playlist.mpd", evil),
                Err(Error::ForbiddenChar(first)),
                "{evil:?}"
            );
        }
    }

    #[test]
    fn a_clean_reference_carries_no_forbidden_character() {
        assert_eq!(first_forbidden_char("seg1.m4s"), None);
        assert_eq!(first_forbidden_char("my-seg1.m4s"), None);
        assert_eq!(first_forbidden_char("./a/../b.m4s?q=1#f"), None);
        assert_eq!(
            resolve(&base(), "my seg1.m4s"),
            Err(Error::ForbiddenChar(' ')),
            "a space would be percent-encoded into a different URL"
        );
    }

    #[test]
    fn a_file_base_ending_in_a_drive_letter_segment_is_refused() {
        for base in ["file:///a/p:", "file://host/a/b/Z:", "file:///a/p|"] {
            let base = Url::parse(base).expect("parses");
            for r in ["../b", "..", "../../b", "b"] {
                assert_eq!(resolve(&base, r), Err(Error::Parse), "{base} + {r:?}");
            }
        }
        for base in [
            "file:///p:",
            "file:///p:/a",
            "file:///a/p:/",
            "file:///a/pp:",
        ] {
            let base = Url::parse(base).expect("parses");
            assert!(resolve(&base, "../b").is_ok(), "{base}");
        }
    }

    #[test]
    fn relative_references_resolve_as_url_join() {
        let base = base();
        for r in [
            "seg1.m4s",
            "./seg1.m4s",
            "../seg1.m4s",
            "../../seg1.m4s",
            "../../../../seg1.m4s",
            "a/./b/../c.m4s",
        ] {
            assert_eq!(resolve(&base, r), Ok(base.join(r).expect("joins")), "{r:?}");
        }
        assert_eq!(
            resolve(&base, "seg1.m4s").expect("joins").as_str(),
            "http://h/a/b/seg1.m4s"
        );
        assert_eq!(
            resolve(&base, "../seg1.m4s").expect("joins").as_str(),
            "http://h/a/seg1.m4s"
        );
        assert_eq!(
            resolve(&base, "../../seg1.m4s").expect("joins").as_str(),
            "http://h/seg1.m4s"
        );
        assert_eq!(
            resolve(&base, "../../../../seg1.m4s")
                .expect("joins")
                .as_str(),
            "http://h/seg1.m4s",
            "cannot climb above the root"
        );
    }

    #[test]
    fn absolute_and_authority_references_resolve_as_url_join() {
        let base = base();
        for r in [
            "https://cdn.example/seg1.m4s",
            "//cdn.example/seg1.m4s",
            "/segs/seg1.m4s",
            "?q=1",
            "#frag",
        ] {
            assert_eq!(resolve(&base, r), Ok(base.join(r).expect("joins")), "{r:?}");
        }
    }

    #[test]
    fn resolve_str_renders_the_joined_url() {
        assert_eq!(
            resolve_str("http://h/a/b/playlist.mpd", "seg1.m4s"),
            Ok("http://h/a/b/seg1.m4s".to_string())
        );
        assert_eq!(
            resolve_str("http://h/a/b/playlist.mpd", "seg\r\n1.m4s"),
            Err(Error::ForbiddenChar('\r'))
        );
        assert_eq!(resolve_str("not a url", "seg1.m4s"), Err(Error::Parse));
    }

    #[test]
    fn an_unparseable_reference_is_a_parse_error() {
        assert_eq!(resolve(&base(), "http://[::1"), Err(Error::Parse));
    }

    #[test]
    fn resolve_http_refuses_a_scheme_the_caller_cannot_fetch() {
        let plain = Url::parse("http://h/a/b/playlist.mpd").expect("base parses");
        for evil in [
            "file:///etc/passwd",
            "ftp://h/seg1.m4s",
            "data:text/plain,seg",
            "javascript:alert(1)",
            "rtsp://h/seg1.m4s",
        ] {
            assert_eq!(
                resolve_http(&plain, evil),
                Err(Error::ForbiddenScheme),
                "{evil:?}"
            );
        }
        assert_eq!(
            resolve_http(&plain, "seg1.m4s"),
            Ok(plain.join("seg1.m4s").expect("joins"))
        );
        assert_eq!(
            resolve_http(&plain, "https://cdn.example/seg1.m4s")
                .expect("an upgrade is ordinary")
                .scheme(),
            "https"
        );
        assert_eq!(
            resolve_http(&Url::parse("file:///a/p.m3u8").expect("base"), "seg1.m4s"),
            Err(Error::ForbiddenScheme),
            "a relative reference inherits a non-web base scheme"
        );
    }

    #[test]
    fn resolve_http_refuses_an_https_to_http_downgrade() {
        let secure = Url::parse("https://h/a/b/playlist.mpd").expect("base parses");
        for downgrade in ["http://h/seg1.m4s", "http://other.example/seg1.m4s"] {
            assert_eq!(
                resolve_http(&secure, downgrade),
                Err(Error::ForbiddenScheme),
                "{downgrade:?}"
            );
        }
        assert_eq!(
            resolve_http(&secure, "//h/seg1.m4s")
                .expect("a scheme-relative reference inherits https")
                .scheme(),
            "https"
        );
        assert_eq!(
            resolve_http(&secure, "seg1.m4s")
                .expect("a relative reference stays secure")
                .scheme(),
            "https"
        );
        assert_eq!(
            resolve_http(&secure, "https://cdn.example/seg1.m4s")
                .expect("staying on https")
                .host_str(),
            Some("cdn.example")
        );
    }

    #[test]
    fn resolve_http_keeps_the_control_character_rule() {
        assert_eq!(
            resolve_http(&base(), "seg\r\n1.m4s"),
            Err(Error::ForbiddenChar('\r'))
        );
    }

    #[test]
    fn labels() {
        assert_eq!(Error::ForbiddenChar('\r').name(), "forbidden char");
        assert_eq!(Error::ForbiddenChar('\r').to_string(), "forbidden char");
        assert_eq!(Error::Parse.name(), "parse");
        assert_eq!(Error::ForbiddenScheme.name(), "forbidden scheme");
    }
}
