//! The `Content-Encoding` of an HTTP answer (RFC 9110 §8.4) and the `Accept-Encoding` a pull sends.
//!
//! A pull asks for `identity` and refuses an answer in any other coding: playlists, manifests and
//! segments are parsed as the bytes the server sent, and the session never decompresses.
//! `identity` is a content coding only in `Accept-Encoding` (§12.5.3); in `Content-Encoding`
//! it names no coding and is ignored (§8.4.1), as is an empty list member (§5.6.1.2).

use alloc::string::String;

use http::header::{ACCEPT_ENCODING, CONTENT_ENCODING};
use http::{HeaderMap, HeaderValue};

const IDENTITY: &str = "identity";
const X_GZIP: &str = "x-gzip";
const GZIP: &str = "gzip";
const X_COMPRESS: &str = "x-compress";
const COMPRESS: &str = "compress";
const MAX_NAME_CHARS: usize = 32;

/// The first coding of `headers` that is not `identity`, lower-cased, with the `x-` aliases of
/// RFC 9110 §8.4.1.3 spelled as `gzip` and `compress`; `None` when the body is as the server
/// sent it. Several `Content-Encoding` fields and comma lists are read as one list.
pub(crate) fn refused(headers: &HeaderMap) -> Option<String> {
    headers
        .get_all(CONTENT_ENCODING)
        .iter()
        .flat_map(|value| value.as_bytes().split(|b| *b == b','))
        .filter_map(|member| {
            let name = String::from_utf8_lossy(member).trim().to_ascii_lowercase();
            (!name.is_empty() && name != IDENTITY).then_some(name)
        })
        .next()
        .map(|name| match name.as_str() {
            X_GZIP => String::from(GZIP),
            X_COMPRESS => String::from(COMPRESS),
            _ => name.chars().take(MAX_NAME_CHARS).collect(),
        })
}

/// Adds `Accept-Encoding: identity` unless the caller's own headers already carry one.
pub(crate) fn ask_for_identity(headers: &mut HeaderMap) {
    if !headers.contains_key(ACCEPT_ENCODING) {
        headers.insert(ACCEPT_ENCODING, HeaderValue::from_static(IDENTITY));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn map(values: &[&str]) -> HeaderMap {
        let mut headers = HeaderMap::new();
        for value in values {
            headers.append(
                CONTENT_ENCODING,
                HeaderValue::from_str(value).expect("value"),
            );
        }
        headers
    }

    #[test]
    fn identity_empty_and_absent_are_not_refused() {
        assert_eq!(refused(&HeaderMap::new()), None);
        assert_eq!(refused(&map(&["identity"])), None);
        assert_eq!(refused(&map(&["Identity"])), None);
        assert_eq!(refused(&map(&[""])), None);
        assert_eq!(refused(&map(&[" , identity ,"])), None);
        assert_eq!(refused(&map(&["identity", "identity"])), None);
    }

    #[test]
    fn a_real_coding_is_named_in_lower_case() {
        assert_eq!(refused(&map(&["gzip"])).as_deref(), Some("gzip"));
        assert_eq!(refused(&map(&["GZIP"])).as_deref(), Some("gzip"));
        assert_eq!(refused(&map(&["br"])).as_deref(), Some("br"));
        assert_eq!(refused(&map(&["zstd"])).as_deref(), Some("zstd"));
    }

    #[test]
    fn x_gzip_is_gzip_and_x_compress_is_compress() {
        assert_eq!(refused(&map(&["x-gzip"])).as_deref(), Some("gzip"));
        assert_eq!(refused(&map(&["X-Compress"])).as_deref(), Some("compress"));
    }

    #[test]
    fn lists_and_repeated_fields_are_one_list() {
        assert_eq!(refused(&map(&["gzip, identity"])).as_deref(), Some("gzip"));
        assert_eq!(refused(&map(&["identity, br"])).as_deref(), Some("br"));
        assert_eq!(
            refused(&map(&["identity", "deflate"])).as_deref(),
            Some("deflate")
        );
        assert_eq!(
            refused(&map(&["deflate, gzip"])).as_deref(),
            Some("deflate")
        );
    }

    #[test]
    fn a_long_name_is_cut() {
        let long = "a".repeat(200);
        assert_eq!(
            refused(&map(&[&long])).map(|n| n.len()),
            Some(MAX_NAME_CHARS)
        );
    }

    #[test]
    fn identity_is_asked_for_unless_the_caller_chose() {
        let mut headers = HeaderMap::new();
        ask_for_identity(&mut headers);
        assert_eq!(
            headers.get(ACCEPT_ENCODING).map(HeaderValue::as_bytes),
            Some(&b"identity"[..])
        );
        let mut own = HeaderMap::new();
        own.insert(ACCEPT_ENCODING, HeaderValue::from_static("gzip"));
        ask_for_identity(&mut own);
        assert_eq!(
            own.get(ACCEPT_ENCODING).map(HeaderValue::as_bytes),
            Some(&b"gzip"[..])
        );
    }
}
