//! Shared HTTP request/response types and typed-header helpers for the WHIP
//! (RFC 9725) and WHEP state machines.
//!
//! The four state machines (`whip::{client,server}`, `whep::{player,server}`)
//! all speak [`http`] types: [`http::Method`], [`http::StatusCode`] and
//! [`http::HeaderMap`], with the `headers` crate's typed headers
//! (`ETag`/`If-Match`/`Content-Type`/`Location`/`Retry-After`)
//! instead of hand-formatted header strings; `Authorization` values come from
//! `broadcast_auth`. This module is crate-private; the
//! types are re-exported from each state-machine module.

use std::time::Duration;

use headers::{ContentType, ETag, Header, HeaderMapExt, IfMatch, Location, RetryAfter};
use http::{HeaderMap, HeaderValue, Method, StatusCode};

use crate::Error;

/// An HTTP request the caller must send on behalf of a state machine.
#[derive(Clone)]
#[non_exhaustive]
pub struct HttpRequest {
    /// HTTP method to use.
    pub method: Method,
    /// Absolute URL to send the request to (parsed, so a request never carries an unvalidated
    /// string).
    pub url: url::Url,
    /// Headers to send (`Content-Type`, `Authorization`, `If-Match`, ...).
    pub headers: HeaderMap,
    /// Request body bytes.
    pub body: Vec<u8>,
}

fn header_names(headers: &HeaderMap) -> Vec<&str> {
    headers.keys().map(http::HeaderName::as_str).collect()
}

/// The headers carry `Authorization` and cookies and the URL may carry userinfo or a token, so
/// only the method, the origin and path, the header names and the body length render.
impl core::fmt::Debug for HttpRequest {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("HttpRequest")
            .field("method", &self.method)
            .field("origin", &self.url.origin().ascii_serialization())
            .field("path", &self.url.path())
            .field("header_names", &header_names(&self.headers))
            .field("body_len", &self.body.len())
            .finish()
    }
}

/// The headers may carry `Set-Cookie` or a token in `Location`, so only the status, the header
/// names and the body length render.
impl core::fmt::Debug for HttpResponse {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("HttpResponse")
            .field("status", &self.status)
            .field("header_names", &header_names(&self.headers))
            .field("body_len", &self.body.len())
            .finish()
    }
}

impl HttpRequest {
    /// Build a request from its method and URL, with no headers or body.
    #[must_use]
    pub fn new(method: Method, url: url::Url) -> Self {
        Self {
            method,
            url,
            headers: HeaderMap::new(),
            body: Vec::new(),
        }
    }

    /// Attach request headers.
    #[must_use]
    pub fn with_headers(mut self, headers: HeaderMap) -> Self {
        self.headers = headers;
        self
    }

    /// Attach a request body.
    #[must_use]
    pub fn with_body(mut self, body: Vec<u8>) -> Self {
        self.body = body;
        self
    }

    /// The `Content-Type` header's media type, if the request carries one.
    pub fn content_type(&self) -> Option<String> {
        self.headers
            .typed_get::<ContentType>()
            .map(|content_type| content_type.to_string())
    }

    /// The `If-Match` header's value as sent (`*` or the quoted entity-tags),
    /// if the request carries one.
    pub fn if_match(&self) -> Option<String> {
        self.headers
            .get(http::header::IF_MATCH)
            .and_then(|value| value.to_str().ok())
            .map(str::to_owned)
    }
}

/// An HTTP response: the one a server-side state machine asks the caller to
/// send, or the one a client-side state machine is fed from the peer.
#[derive(Clone)]
#[non_exhaustive]
pub struct HttpResponse {
    /// HTTP status code.
    pub status: StatusCode,
    /// Response headers (`Content-Type`, `Location`, `ETag`, `Retry-After`, ...).
    pub headers: HeaderMap,
    /// Response body bytes.
    pub body: Vec<u8>,
}

impl HttpResponse {
    /// A response with `status`, no headers and no body.
    pub fn new(status: StatusCode) -> Self {
        Self {
            status,
            headers: HeaderMap::new(),
            body: Vec::new(),
        }
    }

    /// Set the response body.
    #[must_use]
    pub fn with_body(mut self, body: Vec<u8>) -> Self {
        self.body = body;
        self
    }

    /// Set the typed `Content-Type` header from a media-type string
    /// (parameters allowed, e.g. `application/sdp; charset=utf-8`).
    ///
    /// # Errors
    /// [`Error::InvalidHeader`] if `mime` is not a valid media type.
    pub fn with_content_type(mut self, mime: &str) -> Result<Self, Error> {
        self.headers.typed_insert(content_type(mime)?);
        Ok(self)
    }

    /// Set the typed `Location` header.
    ///
    /// # Errors
    /// [`Error::InvalidHeader`] if `url` is not a valid header value (for
    /// example it contains non-ASCII characters).
    pub fn with_location(mut self, url: &str) -> Result<Self, Error> {
        self.headers.typed_insert(location(url)?);
        Ok(self)
    }

    /// Set the typed `ETag` header to the strong entity-tag `"opaque"`.
    ///
    /// # Errors
    /// [`Error::InvalidHeader`] if `opaque` cannot be an entity-tag (for
    /// example it contains a double quote or non-ASCII characters).
    pub fn with_etag(mut self, opaque: &str) -> Result<Self, Error> {
        self.headers.typed_insert(etag(opaque)?);
        Ok(self)
    }
}

/// `"opaque"` as a strong typed `ETag`.
pub(crate) fn etag(opaque: &str) -> Result<ETag, Error> {
    format!("\"{opaque}\"")
        .parse()
        .map_err(|_| Error::InvalidHeader { header: "ETag" })
}

/// The opaque tag of a typed `ETag` (quotes and any `W/` prefix removed).
pub(crate) fn etag_opaque(e: &ETag) -> String {
    let mut v: Vec<HeaderValue> = Vec::new();
    e.encode(&mut v);
    v.first()
        .and_then(|h| h.to_str().ok())
        .map(|s| s.trim_start_matches("W/").trim_matches('"').to_string())
        .unwrap_or_default()
}

/// A typed `Content-Type` from a media-type string.
pub(crate) fn content_type(mime: &str) -> Result<ContentType, Error> {
    mime.parse().map_err(|_| Error::InvalidHeader {
        header: "Content-Type",
    })
}

/// A typed `Location` from a URL string.
pub(crate) fn location(url: &str) -> Result<Location, Error> {
    let invalid = || Error::InvalidHeader { header: "Location" };
    // A URI reference is ASCII (RFC 3986 §2); `HeaderValue` alone would let raw
    // UTF-8 bytes through as obs-text.
    if !url.is_ascii() {
        return Err(invalid());
    }
    let v = HeaderValue::from_str(url).map_err(|_| invalid())?;
    Location::decode(&mut std::iter::once(&v)).map_err(|_| invalid())
}

/// The `Location` header of `h`, as text.
pub(crate) fn location_of(base: &url::Url, h: &HeaderMap) -> Option<url::Url> {
    let l = h.typed_get::<Location>()?;
    let mut v: Vec<HeaderValue> = Vec::new();
    l.encode(&mut v);
    let text = v.first().and_then(|h| h.to_str().ok())?;
    broadcast_net::url_ref::resolve(base, text).ok()
}

/// The opaque tag of the `ETag` header of `h`.
///
/// A weak entity-tag yields `None`: it can never satisfy `If-Match` (strong
/// comparison), and re-quoting it as a strong tag would misrepresent it.
pub(crate) fn etag_of(h: &HeaderMap) -> Option<String> {
    h.typed_get::<ETag>()
        .filter(|e| !e.is_weak())
        .map(|e| etag_opaque(&e))
}

/// A `Retry-After: <seconds>` typed header.
pub(crate) fn retry_after(delay: Duration) -> RetryAfter {
    RetryAfter::delay(delay)
}

/// True if the request's `Content-Type` is `expected` by essence (parameters
/// ignored, RFC 9110 §8.3.1) and sent exactly once.
#[must_use]
pub fn content_type_is(h: &HeaderMap, expected: &str) -> bool {
    h.get_all(http::header::CONTENT_TYPE).iter().count() == 1
        && h.typed_get::<ContentType>()
            .map(headers::Mime::from)
            .is_some_and(|m| m.essence_str().eq_ignore_ascii_case(expected))
}

/// What `fetch` sends for a string body when the page names no type.
const FETCH_DEFAULT_TYPE: &str = "text/plain";

/// Checks the `Content-Type` of a `POST` that carries an SDP offer (RFC 9725
/// §4.2). Parameters and letter case do not matter, and a request that states
/// no type is taken for what the endpoint expects. `text/plain` states none
/// either: a browser's `fetch` puts it on every string body whose page sets no
/// header.
///
/// # Errors
/// [`Error::UnsupportedMediaType`] when the request states another type.
pub fn check_offer_content_type(headers: &HeaderMap) -> Result<(), Error> {
    let stated = content_type_text(headers);
    let essence = stated.split(';').next().unwrap_or_default().trim();
    let not_stated = essence.is_empty() || essence.eq_ignore_ascii_case(FETCH_DEFAULT_TYPE);
    if not_stated || essence.eq_ignore_ascii_case(crate::session::content_type::SDP) {
        Ok(())
    } else {
        Err(Error::unsupported_media_type(stated))
    }
}

/// The `Content-Type` of `h` as text, for error messages.
pub(crate) fn content_type_text(h: &HeaderMap) -> String {
    h.get(http::header::CONTENT_TYPE)
        .map(|v| String::from_utf8_lossy(v.as_bytes()).into_owned())
        .unwrap_or_default()
}

/// Outcome of evaluating an `If-Match` precondition against the resource's
/// current entity-tag.
pub(crate) enum Precondition {
    /// No `If-Match` header.
    Absent,
    /// `If-Match: *`.
    Any,
    /// `If-Match` lists the current tag (strong comparison).
    Passes,
}

/// Shared `If-Match` evaluation (RFC 9110 §13.1.1) for the two servers.
///
/// # Errors
/// [`Error::InvalidHeader`] if the typed decoder rejects the header;
/// [`Error::ETagMismatch`] if no listed tag strongly matches `current` — a weak
/// tag never does, and neither does an unquoted token such as `etag1`
/// (`headers` 0.4's `If-Match` decoder is lenient about list members: it does
/// not reject a malformed one, it simply never matches it).
/// Consequently a list with one valid current tag plus garbage still passes, and
/// `*` only counts when it is the whole header. `ETagMismatch::got` carries the
/// raw header text (visible ASCII/obs-text by construction of `HeaderValue`);
/// escape it before logging it as untrusted input.
pub(crate) fn check_if_match(h: &HeaderMap, current: &str) -> Result<Precondition, Error> {
    let Some(raw) = h.get(http::header::IF_MATCH) else {
        return Ok(Precondition::Absent);
    };
    let invalid = || Error::InvalidHeader { header: "If-Match" };
    let parsed = h
        .typed_try_get::<IfMatch>()
        .map_err(|_| invalid())?
        .ok_or_else(invalid)?;
    if parsed.is_any() {
        return Ok(Precondition::Any);
    }
    if parsed.precondition_passes(&etag(current)?) {
        Ok(Precondition::Passes)
    } else {
        Err(Error::ETagMismatch {
            expected: current.to_string(),
            got: raw.to_str().unwrap_or("").to_string(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_weak_server_etag_is_not_reused_as_a_strong_if_match_tag() {
        let mut h = HeaderMap::new();
        h.insert(http::header::ETAG, HeaderValue::from_static("W/\"v1\""));
        assert_eq!(etag_of(&h), None);
        h.insert(http::header::ETAG, HeaderValue::from_static("\"v1\""));
        assert_eq!(etag_of(&h).as_deref(), Some("v1"));
    }

    /// A session URL (the server's `Location`) is parsed once, against the endpoint, so a
    /// reference with a control character names no URL at all and can never share the endpoint's
    /// origin (the WHATWG join would delete the TAB and call `https://a.exam\tple/` the endpoint's
    /// own origin).
    #[test]
    fn a_location_with_a_control_character_resolves_to_nothing() {
        let endpoint = url::Url::parse("https://a.example/whip").expect("endpoint");
        let mut headers = HeaderMap::new();
        headers.insert(
            http::header::LOCATION,
            HeaderValue::from_static("/resource"),
        );
        let resolved = location_of(&endpoint, &headers).expect("a relative Location resolves");
        assert!(broadcast_net::url_ref::same_origin(&endpoint, &resolved));
        let mut bad = HeaderMap::new();
        if let Ok(value) = HeaderValue::from_str("/re\nsource") {
            bad.insert(http::header::LOCATION, value);
        }
        assert!(location_of(&endpoint, &bad).is_none());
    }

    /// Audit-22 #3007: the typed `If-Match` an ICE-restart/trickle PATCH
    /// carries (RFC 9725 §4.3) must be visible on the request the state
    /// machine hands the caller. Bite test: an `if_match()` that always
    /// answers `None` hides the precondition the server compares.
    #[test]
    fn if_match_is_visible_on_the_typed_request() {
        use http::Method;

        let mut req = HttpRequest::new(
            Method::PATCH,
            url::Url::parse("https://a.example/session/1").expect("session URL"),
        );
        assert!(req.if_match().is_none());

        req.headers.typed_insert(IfMatch::any());
        assert_eq!(req.if_match().as_deref(), Some("*"));

        req.headers
            .typed_insert(IfMatch::from(etag("v1").expect("a strong tag")));
        assert_eq!(req.if_match().as_deref(), Some("\"v1\""));
    }

    #[test]
    fn only_an_offer_of_another_stated_type_is_refused() {
        let check = |value: Option<&'static str>| {
            let mut headers = HeaderMap::new();
            if let Some(value) = value {
                headers.insert(
                    http::header::CONTENT_TYPE,
                    http::HeaderValue::from_static(value),
                );
            }
            check_offer_content_type(&headers)
        };
        for accepted in [
            None,
            Some(""),
            Some("application/sdp"),
            Some("application/sdp; charset=utf-8"),
            Some("application/sdp;"),
            Some("Application/SDP"),
            Some("text/plain;charset=UTF-8"),
            Some("Text/Plain"),
        ] {
            assert_eq!(check(accepted), Ok(()), "{accepted:?}");
        }
        for refused in ["text/html", "application/json", "application/sdpx"] {
            assert_eq!(
                check(Some(refused)),
                Err(Error::unsupported_media_type(refused.into()))
            );
        }
    }

    /// Audit-22 #3007: the `Content-Type` text an error message reports.
    /// Bite test: a constant (or empty) answer hides what the peer actually
    /// sent.
    #[test]
    fn content_type_text_renders_the_header_the_peer_sent() {
        let mut headers = HeaderMap::new();
        assert_eq!(content_type_text(&headers), "");
        headers.typed_insert(content_type("application/sdp").expect("a media type"));
        assert_eq!(content_type_text(&headers), "application/sdp");
    }
}
