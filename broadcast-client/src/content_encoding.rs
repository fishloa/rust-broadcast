//! The `Content-Encoding` of an HTTP answer (RFC 9110 §8.4) and the `Accept-Encoding` a pull sends.
//!
//! A pull asks for `identity` and refuses an answer whose body is really in another coding:
//! playlists, manifests and segments are parsed as the bytes the server sent, and the session
//! never decompresses. The header alone does not refuse an answer, because a host whose HTTP
//! client decodes gzip or br itself leaves `Content-Encoding` on bytes it already decoded;
//! [`sniff`] decides from the first bytes of the body.
//! `identity` is a content coding only in `Accept-Encoding` (§12.5.3); in `Content-Encoding`
//! it names no coding and is ignored (§8.4.1), as is an empty list member (§5.6.1.2).

use alloc::string::String;

use http::header::{ACCEPT_ENCODING, CONTENT_ENCODING};
use http::{HeaderMap, HeaderValue};

const IDENTITY: &str = "identity";
const X_GZIP: &str = "x-gzip";
const GZIP: &str = "gzip";
const ZSTD: &str = "zstd";
const X_COMPRESS: &str = "x-compress";
const COMPRESS: &str = "compress";

/// The first coding of `headers` that is not `identity`, lower-cased, with the `x-` aliases of
/// RFC 9110 §8.4.1.3 spelled as `gzip` and `compress`; `None` when the body is as the server
/// sent it. Several `Content-Encoding` fields and comma lists are read as one list.
pub(crate) fn declared(headers: &HeaderMap) -> Option<String> {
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
            _ => name,
        })
}

/// What the first bytes of a body say about a `Content-Encoding` the header declared.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Sniff {
    Encoded,
    Plain,
    Undecided,
}

const GZIP_MAGIC: [u8; 2] = [0x1F, 0x8B];
const ZSTD_MAGIC: [u8; 4] = [0x28, 0xB5, 0x2F, 0xFD];
const ZLIB_METHOD_MASK: u8 = 0x0F;
const ZLIB_DEFLATE_METHOD: u8 = 8;
const ZLIB_CHECK_MODULUS: u16 = 31;
const ZLIB_CHECK_SHIFT: u32 = 8;
const UTF8_BOM: [u8; 3] = [0xEF, 0xBB, 0xBF];
const TEXT_MARKERS: &[&[u8]] = &[b"#EXTM3U", b"WEBVTT", b"ID3", b"<?xml", b"<"];
const TS_SYNC: u8 = mpeg_ts::ts::TS_SYNC_BYTE;
const ADTS_SYNC_MASK: u8 = 0xE0;
const AUDIO_SYNC_FIRST: u8 = 0xFF;
const AC3_SYNC: [u8; 2] = [0x0B, 0x77];

fn is_prefix_of_any(bytes: &[u8], whole: &[&[u8]]) -> bool {
    whole
        .iter()
        .any(|w| bytes.len() < w.len() && w.starts_with(bytes))
}

fn is_zlib_header(first: u8, second: u8) -> bool {
    first & ZLIB_METHOD_MASK == ZLIB_DEFLATE_METHOD
        && (u16::from(first) << ZLIB_CHECK_SHIFT | u16::from(second))
            .is_multiple_of(ZLIB_CHECK_MODULUS)
}

fn begins_like_media(bytes: &[u8]) -> Sniff {
    let bytes = bytes.strip_prefix(&UTF8_BOM[..]).unwrap_or(bytes);
    let text = bytes
        .iter()
        .position(|b| !b.is_ascii_whitespace())
        .map_or(&[][..], |at| &bytes[at..]);
    if text.is_empty() {
        return Sniff::Undecided;
    }
    if TEXT_MARKERS.iter().any(|m| text.starts_with(m)) || text[0].is_ascii_digit() {
        return Sniff::Plain;
    }
    if is_prefix_of_any(text, TEXT_MARKERS) {
        return Sniff::Undecided;
    }
    if text[0] == TS_SYNC {
        return match bytes.get(mpeg_ts::ts::TS_PACKET_SIZE) {
            Some(&next) if next == TS_SYNC => Sniff::Plain,
            Some(_) => Sniff::Encoded,
            None => Sniff::Undecided,
        };
    }
    if let Ok(header) = <isobmff::box_types::BoxHeader as broadcast_core::Parse>::parse(bytes)
        && header
            .box_type
            .get()
            .iter()
            .all(|b| b.is_ascii_alphanumeric() || *b == b' ')
    {
        return Sniff::Plain;
    }
    if text[0] == AUDIO_SYNC_FIRST
        && bytes
            .get(1)
            .is_some_and(|b| b & ADTS_SYNC_MASK == ADTS_SYNC_MASK)
        || bytes.starts_with(&AC3_SYNC)
    {
        return Sniff::Plain;
    }
    let could_still_be_binary_media = bytes.len() < isobmff::box_types::BOX_HEADER_MIN_SIZE
        && (bytes.first() == Some(&AUDIO_SYNC_FIRST)
            || bytes.first() == Some(&AC3_SYNC[0])
            || bytes.first() == Some(&0)
            || bytes
                .iter()
                .all(|b| b.is_ascii_alphanumeric() || *b == b' ' || *b == 0));
    if could_still_be_binary_media {
        Sniff::Undecided
    } else {
        Sniff::Encoded
    }
}

/// Whether `body` (the bytes received so far) is in the `declared` coding. A gzip, zstd or (for
/// `deflate`) zlib header says so. A body declared gzip or zstd without that header was decoded by
/// the host, whatever it holds (a key, an encrypted segment). Of any other coding, which has no
/// header of its own, a body is encoded when it does not begin like a playlist, manifest, TS,
/// ISO BMFF, ID3, ADTS, WebVTT or the like. A body too short to tell is
/// [`Sniff::Undecided`] until more arrives.
pub(crate) fn sniff(declared: &str, body: &[u8]) -> Sniff {
    let Some(&first) = body.first() else {
        return Sniff::Undecided;
    };
    if body.starts_with(&GZIP_MAGIC) || body.starts_with(&ZSTD_MAGIC) {
        return Sniff::Encoded;
    }
    if body.len() < ZSTD_MAGIC.len() && ZSTD_MAGIC.starts_with(body)
        || body.len() < GZIP_MAGIC.len() && GZIP_MAGIC.starts_with(body)
    {
        return Sniff::Undecided;
    }
    if declared == GZIP || declared == ZSTD {
        return Sniff::Plain;
    }
    if declared == "deflate" {
        match body.get(1) {
            Some(&second) if is_zlib_header(first, second) => return Sniff::Encoded,
            None if first & ZLIB_METHOD_MASK == ZLIB_DEFLATE_METHOD => return Sniff::Undecided,
            _ => {}
        }
    }
    begins_like_media(body)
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
    fn a_key_the_host_decoded_from_gzip_or_zstd_is_plain() {
        let key = [
            0x9E, 0x37, 0x79, 0xB9, 0x7F, 0x4A, 0x7C, 0x15, 1, 2, 3, 4, 5, 6, 7, 8,
        ];
        for coding in ["gzip", "zstd"] {
            assert_eq!(sniff(coding, &key), Sniff::Plain, "{coding}");
        }
        assert_eq!(sniff("br", &key), Sniff::Encoded);
    }

    #[test]
    fn identity_empty_and_absent_are_not_refused() {
        assert_eq!(declared(&HeaderMap::new()), None);
        assert_eq!(declared(&map(&["identity"])), None);
        assert_eq!(declared(&map(&["Identity"])), None);
        assert_eq!(declared(&map(&[""])), None);
        assert_eq!(declared(&map(&[" , identity ,"])), None);
        assert_eq!(declared(&map(&["identity", "identity"])), None);
    }

    #[test]
    fn a_real_coding_is_named_in_lower_case() {
        assert_eq!(declared(&map(&["gzip"])).as_deref(), Some("gzip"));
        assert_eq!(declared(&map(&["GZIP"])).as_deref(), Some("gzip"));
        assert_eq!(declared(&map(&["br"])).as_deref(), Some("br"));
        assert_eq!(declared(&map(&["zstd"])).as_deref(), Some("zstd"));
    }

    #[test]
    fn x_gzip_is_gzip_and_x_compress_is_compress() {
        assert_eq!(declared(&map(&["x-gzip"])).as_deref(), Some("gzip"));
        assert_eq!(declared(&map(&["X-Compress"])).as_deref(), Some("compress"));
    }

    #[test]
    fn lists_and_repeated_fields_are_one_list() {
        assert_eq!(declared(&map(&["gzip, identity"])).as_deref(), Some("gzip"));
        assert_eq!(declared(&map(&["identity, br"])).as_deref(), Some("br"));
        assert_eq!(
            declared(&map(&["identity", "deflate"])).as_deref(),
            Some("deflate")
        );
        assert_eq!(
            declared(&map(&["deflate, gzip"])).as_deref(),
            Some("deflate")
        );
    }

    const PLAYLIST: &[u8] = b"#EXTM3U\n#EXT-X-VERSION:3\n";

    fn scrambled(body: &[u8]) -> Vec<u8> {
        body.iter().map(|b| b ^ 0xA5).collect()
    }

    #[test]
    fn real_magic_numbers_are_encoded_for_any_declared_coding() {
        for declared in ["gzip", "br", "zstd", "deflate"] {
            assert_eq!(sniff(declared, &[0x1F, 0x8B, 8, 0]), Sniff::Encoded);
            assert_eq!(
                sniff(declared, &[0x28, 0xB5, 0x2F, 0xFD, 1]),
                Sniff::Encoded
            );
        }
        assert_eq!(sniff("deflate", &[0x78, 0x9C, 1, 2]), Sniff::Encoded);
        assert_eq!(sniff("gzip", &[0x1F]), Sniff::Undecided);
        assert_eq!(sniff("zstd", &[0x28, 0xB5]), Sniff::Undecided);
        assert_eq!(sniff("deflate", &[0x78]), Sniff::Undecided);
    }

    #[test]
    fn what_was_asked_for_is_plain_and_a_decoded_host_plays() {
        let mut ts = vec![0u8; 400];
        ts[0] = TS_SYNC;
        ts[188] = TS_SYNC;
        let mut mp4 = vec![0, 0, 0, 24];
        mp4.extend_from_slice(b"ftypiso6");
        for body in [
            PLAYLIST,
            b"\xEF\xBB\xBF  #EXTM3U",
            b"<?xml version=\"1.0\"?><MPD/>",
            b"WEBVTT\n",
            b"ID3\x04\0",
            b"2026-12-26T00:00:00Z",
            &ts,
            &mp4,
            &[0xFF, 0xF1, 0x50, 0x80, 0, 0, 0, 0],
        ] {
            assert_eq!(sniff("br", body), Sniff::Plain, "{body:?}");
        }
    }

    #[test]
    fn a_scrambled_body_is_encoded_and_a_short_start_waits() {
        for declared in ["br", "deflate"] {
            assert_eq!(sniff(declared, &scrambled(PLAYLIST)), Sniff::Encoded);
        }
        assert_eq!(sniff("br", b"#EX"), Sniff::Undecided);
        assert_eq!(sniff("br", b"#"), Sniff::Undecided);
        assert_eq!(sniff("br", &[TS_SYNC]), Sniff::Undecided);
        assert_eq!(sniff("br", b""), Sniff::Undecided);
        assert_eq!(sniff("br", &[0, 0, 0, 24]), Sniff::Undecided);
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
