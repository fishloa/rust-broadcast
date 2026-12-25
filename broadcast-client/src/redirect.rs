//! Redirect handling.

use alloc::borrow::Cow;

use broadcast_net::url_ref;
use http::HeaderMap;
use url::Url;

const SCHEME_HTTP: &str = "http";
const SCHEME_HTTPS: &str = "https";
const SCHEME_RTSP: &str = "rtsp";
const SCHEME_RTSPS: &str = "rtsps";

/// The status codes that carry a redirect (RFC 9110 §15.4), whichever transport delivered
/// them: a live stream follows the same five whether the reply arrives over HTTP, RTSP or the
/// Smooth Streaming HTTP pulls.
pub const REDIRECT_STATUSES: [u16; 5] = [301, 302, 303, 307, 308];

/// `url` as a request carries it: without user information. A redirect target, a playlist or
/// manifest entry, a `Content-Base` or an `a=control` is the server's word, not the caller's
/// credentials; those are taken from the source URL when the session opens. Every request the
/// crate makes gets its URL here.
pub(crate) fn request_url(mut url: Url) -> Url {
    let _ = url.set_username("");
    let _ = url.set_password(None);
    url
}

/// [`request_url`] of an RTSP request URI or an announced URL held as text. Text that is no URL,
/// or carries no user information, is returned byte for byte: a server may match its own spelling.
pub(crate) fn request_uri(text: &str) -> Cow<'_, str> {
    match Url::parse(text) {
        Ok(url) if !url.username().is_empty() || url.password().is_some() => {
            Cow::Owned(request_url(url).into())
        }
        _ => Cow::Borrowed(text),
    }
}

/// Resolve a redirect target. Only `http` and `https` targets are followed, and an `https`
/// request is never redirected to `http`. The target carries no user information.
pub fn resolve(req_url: &Url, headers: &HeaderMap, taken: u32, max: u32) -> Option<Url> {
    if taken >= max {
        return None;
    }
    let loc = crate::headers::text(headers, "location")?;
    let target = url_ref::resolve(req_url, loc).ok()?;
    let allowed = match target.scheme() {
        SCHEME_HTTPS => true,
        SCHEME_HTTP => req_url.scheme() != SCHEME_HTTPS,
        _ => false,
    };
    allowed.then(|| request_url(target))
}

/// Resolve an RTSP redirect `Location`. Only `rtsp` and `rtsps` targets with a host are
/// followed, and an `rtsps` request is never redirected to `rtsp`. The target carries no user
/// information.
pub fn resolve_rtsp(req_url: &Url, location: &str, taken: u32, max: u32) -> Option<Url> {
    if taken >= max {
        return None;
    }
    let target = url_ref::resolve(req_url, location).ok()?;
    target.host()?;
    let allowed = match target.scheme() {
        SCHEME_RTSPS => true,
        SCHEME_RTSP => req_url.scheme() != SCHEME_RTSPS,
        _ => false,
    };
    allowed.then(|| request_url(target))
}

#[cfg(test)]
mod tests {
    use super::*;
    use http::{HeaderMap, HeaderName, HeaderValue};
    use url::Url;

    fn h(pairs: &[(&str, &str)]) -> HeaderMap {
        let mut map = HeaderMap::new();
        for (k, v) in pairs {
            let name = HeaderName::from_bytes(k.as_bytes()).unwrap();
            map.append(name, HeaderValue::from_str(v).unwrap());
        }
        map
    }

    #[test]
    fn resolve_301_with_location() {
        let req = Url::parse("http://example/live.ts").unwrap();
        let headers = h(&[("Location", "/moved.ts")]);
        let target = resolve(&req, &headers, 0, 5).unwrap();
        assert_eq!(target.as_str(), "http://example/moved.ts");
    }

    #[test]
    fn resolve_relative_location() {
        let req = Url::parse("http://example/a/live.ts").unwrap();
        let headers = h(&[("Location", "moved.ts")]);
        let target = resolve(&req, &headers, 0, 5).unwrap();
        assert_eq!(target.as_str(), "http://example/a/moved.ts");
    }

    #[test]
    fn resolve_max_redirects_returns_none() {
        let req = Url::parse("http://example/live.ts").unwrap();
        let headers = h(&[("Location", "/moved.ts")]);
        assert!(resolve(&req, &headers, 5, 5).is_none());
    }

    #[test]
    fn resolve_without_location_returns_none() {
        let req = Url::parse("http://example/live.ts").unwrap();
        let headers = h(&[]);
        assert!(resolve(&req, &headers, 0, 5).is_none());
    }

    #[test]
    fn redirects_only_follow_http_and_https_and_never_downgrade() {
        let https = Url::parse("https://example/live.ts").unwrap();
        let http = Url::parse("http://example/live.ts").unwrap();
        let to = |target: &str| h(&[("Location", target)]);
        let resolve = |from: &Url, target: &str| resolve(from, &to(target), 0, 5);
        for bad in [
            "file:///etc/passwd",
            "ftp://example/live.ts",
            "rtsp://example/live",
            "javascript:alert(1)",
        ] {
            assert!(resolve(&http, bad).is_none(), "{bad}");
        }
        assert!(resolve(&https, "http://example/live.ts").is_none());
        assert!(resolve(&http, "https://example/live.ts").is_some());
        assert!(resolve(&https, "https://other/live.ts").is_some());
        assert!(resolve(&http, "http://other/live.ts").is_some());
        assert!(resolve(&https, "/relative.ts").is_some());
    }

    /// RFC 3986 §2: a reference never contains a control character or a space,
    /// and the WHATWG parser behind `Url::join` would delete a TAB/CR/LF and
    /// join a different URL than the header text names. Such a `Location` is
    /// not followed.
    #[test]
    fn a_location_with_a_control_character_or_space_is_not_followed() {
        let req = Url::parse("http://origin.example/a/live.ts").unwrap();
        for bad in ["ht\ntp://other.example/x", "/pa\tth", "x y"] {
            let mut headers = HeaderMap::new();
            if let Ok(value) = HeaderValue::from_str(bad) {
                headers.insert(HeaderName::from_static("location"), value);
            }
            assert!(resolve(&req, &headers, 0, 5).is_none(), "{bad:?}");
        }
        let rtsp = Url::parse("rtsp://cam.example/live").unwrap();
        assert!(resolve_rtsp(&rtsp, "rt\nsp://other.example/x", 0, 5).is_none());
    }
}
