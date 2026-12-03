//! A response body accumulated under a size cap, with the byte-range rules of a ranged request.
//!
//! A request carrying a byte range must be answered with `206` and a `Content-Range` naming
//! exactly that range, or with a `200` (the server ignored `Range`), from which the range is
//! sliced out once the whole body arrived (the cap applies to the whole file). Any other 2xx
//! answer to a ranged request is a failure.

use alloc::vec::Vec;

use broadcast_net::content_range::ContentRange;
use http::{HeaderMap, StatusCode};

const HEADER_CONTENT_LENGTH: &str = "content-length";

/// The body would exceed its cap.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Oversize;

/// What [`BodyAcc::accept`] made of a response head.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum HeadVerdict {
    /// The answer honours the request and declares no more bytes than the cap allows.
    Accepted,
    /// The answer to a ranged request does not honour the range.
    Refused,
    /// The answer declares more bytes than the cap allows, so the request is closed before the
    /// body is read rather than downloaded until the cap trips.
    Oversize,
}

#[derive(Debug)]
pub(crate) struct BodyAcc {
    limit: usize,
    bytes: Vec<u8>,
    expected_len: Option<u64>,
    slice: Option<(usize, usize)>,
}

impl BodyAcc {
    pub(crate) fn new(limit: usize) -> Self {
        Self {
            limit,
            bytes: Vec::new(),
            expected_len: None,
            slice: None,
        }
    }

    /// Forgets everything received so the same request can be sent again.
    pub(crate) fn reset(&mut self) {
        self.bytes.clear();
        self.expected_len = None;
        self.slice = None;
    }

    /// Takes the response head of a 2xx answer: [`HeadVerdict::Refused`] when `byte_range` was
    /// requested and the answer does not honour it, [`HeadVerdict::Oversize`] when the length the
    /// answer declares (its `Content-Length`, or the length its `Content-Range` names) is already
    /// past the cap. Records that length for the truncation check.
    pub(crate) fn accept(
        &mut self,
        status: StatusCode,
        headers: &HeaderMap,
        byte_range: Option<broadcast_core::range::ByteRange>,
    ) -> HeadVerdict {
        if !self.range_honoured(status, headers, byte_range) {
            return HeadVerdict::Refused;
        }
        self.expected_len = crate::headers::text(headers, HEADER_CONTENT_LENGTH)
            .and_then(|v| v.trim().parse::<u64>().ok())
            .or_else(|| {
                (status == StatusCode::PARTIAL_CONTENT)
                    .then(|| content_range_len(headers))
                    .flatten()
            });
        if self
            .expected_len
            .is_some_and(|n| n > u64::try_from(self.limit).unwrap_or(u64::MAX))
        {
            return HeadVerdict::Oversize;
        }
        HeadVerdict::Accepted
    }

    fn range_honoured(
        &mut self,
        status: StatusCode,
        headers: &HeaderMap,
        byte_range: Option<broadcast_core::range::ByteRange>,
    ) -> bool {
        let Some(span) = byte_range else {
            return true;
        };
        if span.is_empty() {
            return false;
        }
        match status {
            StatusCode::PARTIAL_CONTENT => content_range_is(headers, span.offset(), span.len()),
            StatusCode::OK => {
                let bounds = usize::try_from(span.offset())
                    .ok()
                    .zip(usize::try_from(span.len()).ok())
                    .filter(|(s, l)| s.checked_add(*l).is_some());
                self.slice = bounds;
                bounds.is_some()
            }
            _ => false,
        }
    }

    pub(crate) fn len(&self) -> usize {
        self.bytes.len()
    }

    /// Declares how many bytes the rest of a resumed transfer carries, so the truncation check
    /// covers the prefix kept from the earlier attempt plus the suffix.
    pub(crate) fn expect_suffix(&mut self, suffix_len: Option<u64>) {
        let kept = u64::try_from(self.bytes.len()).unwrap_or(u64::MAX);
        self.expected_len = suffix_len.map(|n| n.saturating_add(kept));
    }

    pub(crate) fn push(&mut self, bytes: &[u8]) -> Result<(), Oversize> {
        if self.bytes.len().saturating_add(bytes.len()) > self.limit {
            return Err(Oversize);
        }
        self.bytes.extend_from_slice(bytes);
        Ok(())
    }

    /// The transfer ended short of the declared `Content-Length`.
    pub(crate) fn is_truncated(&self) -> bool {
        self.expected_len
            .is_some_and(|n| n != u64::try_from(self.bytes.len()).unwrap_or(u64::MAX))
    }

    /// Cuts the requested range out of a whole-file `200` body: `false` when the body is too short
    /// to hold it. A body that was not ranged is left as it is.
    pub(crate) fn finish(&mut self) -> bool {
        let Some((start, len)) = self.slice else {
            return true;
        };
        let Some(end) = start
            .checked_add(len)
            .filter(|end| *end <= self.bytes.len())
        else {
            return false;
        };
        self.bytes.truncate(end);
        self.bytes.drain(..start);
        true
    }

    pub(crate) fn as_slice(&self) -> &[u8] {
        &self.bytes
    }

    pub(crate) fn into_bytes(self) -> Vec<u8> {
        self.bytes
    }
}

/// The first `Content-Range` header, parsed (RFC 9110 §14.4).
pub(crate) fn content_range(headers: &HeaderMap) -> Option<ContentRange> {
    crate::headers::text(headers, "content-range").and_then(ContentRange::parse)
}

pub(crate) fn content_range_bytes(headers: &HeaderMap) -> Option<(u64, u64)> {
    content_range(headers).map(|range| (range.first, range.last))
}

pub(crate) fn content_range_len(headers: &HeaderMap) -> Option<u64> {
    let (first, last) = content_range_bytes(headers)?;
    (last - first).checked_add(1)
}

pub(crate) fn content_range_is(headers: &HeaderMap, start: u64, len: u64) -> bool {
    let Some(last) = len.checked_sub(1).and_then(|l| start.checked_add(l)) else {
        return false;
    };
    content_range_bytes(headers) == Some((start, last))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn h(pairs: &[(&str, &str)]) -> HeaderMap {
        let mut map = HeaderMap::new();
        for (k, v) in pairs {
            let name = http::HeaderName::from_bytes(k.as_bytes()).unwrap();
            map.append(name, http::HeaderValue::from_str(v).unwrap());
        }
        map
    }

    fn span(offset: u64, len: u64) -> broadcast_core::range::ByteRange {
        broadcast_core::range::ByteRange::new(offset, len)
    }

    #[test]
    fn a_body_may_reach_its_cap_exactly_and_no_further() {
        let mut body = BodyAcc::new(4);
        assert_eq!(body.push(b"ab"), Ok(()));
        assert_eq!(body.push(b"cd"), Ok(()));
        assert_eq!(body.push(b"e"), Err(Oversize));
        assert_eq!(body.as_slice(), b"abcd", "a refused chunk is not kept");
    }

    #[test]
    fn one_chunk_over_the_cap_is_refused_whole() {
        let mut body = BodyAcc::new(3);
        assert_eq!(body.push(b"abcd"), Err(Oversize));
        assert!(body.as_slice().is_empty());
    }

    #[test]
    fn the_cap_check_does_not_overflow() {
        let mut body = BodyAcc::new(usize::MAX);
        assert_eq!(body.push(b"a"), Ok(()));
        assert_eq!(body.push(b"b"), Ok(()));
    }

    #[test]
    fn an_unranged_request_accepts_any_2xx_and_keeps_every_byte() {
        for status in [200, 201, 204, 206] {
            let mut body = BodyAcc::new(16);
            assert_eq!(
                body.accept(StatusCode::from_u16(status).unwrap(), &h(&[]), None),
                HeadVerdict::Accepted,
                "{status}"
            );
            body.push(b"abcdef").unwrap();
            assert!(body.finish());
            assert_eq!(body.as_slice(), b"abcdef");
        }
    }

    #[test]
    fn a_206_must_name_exactly_the_requested_range() {
        let range = Some(span(500, 1000));
        let ok = h(&[("Content-Range", "bytes 500-1499/9000")]);
        assert_eq!(
            BodyAcc::new(4_096).accept(StatusCode::PARTIAL_CONTENT, &ok, range),
            HeadVerdict::Accepted
        );
        for wrong in [
            "bytes 500-1498/9000",
            "bytes 500-1500/9000",
            "bytes 499-1499/9000",
            "bytes 501-1499/9000",
            "items 500-1499/9000",
            "bytes 500-1499",
            "bytes */9000",
            "",
        ] {
            assert_eq!(
                BodyAcc::new(4_096).accept(
                    StatusCode::PARTIAL_CONTENT,
                    &h(&[("Content-Range", wrong)]),
                    range
                ),
                HeadVerdict::Refused,
                "{wrong}"
            );
        }
        assert_eq!(
            BodyAcc::new(4_096).accept(StatusCode::PARTIAL_CONTENT, &h(&[]), range),
            HeadVerdict::Refused,
            "no Content-Range at all"
        );
    }

    /// RFC 9110 §14.4: a last position at or past a known complete length is
    /// invalid, even when it names exactly the requested range; an unknown
    /// length (`*`) is valid.
    #[test]
    fn a_206_range_past_its_known_length_is_refused_and_an_unknown_length_is_valid() {
        let range = Some(span(5, 16));
        assert_eq!(
            BodyAcc::new(64).accept(
                StatusCode::PARTIAL_CONTENT,
                &h(&[("Content-Range", "bytes 5-20/10")]),
                range
            ),
            HeadVerdict::Refused
        );
        assert_eq!(
            BodyAcc::new(64).accept(
                StatusCode::PARTIAL_CONTENT,
                &h(&[("Content-Range", "bytes 5-20/*")]),
                range
            ),
            HeadVerdict::Accepted
        );
        assert_eq!(
            BodyAcc::new(64).accept(
                StatusCode::PARTIAL_CONTENT,
                &h(&[("Content-Range", "bytes 5-20/21")]),
                range
            ),
            HeadVerdict::Accepted
        );
    }

    #[test]
    fn a_206_without_content_length_is_truncated_by_its_content_range() {
        let mut body = BodyAcc::new(2_000);
        assert_eq!(
            body.accept(
                StatusCode::PARTIAL_CONTENT,
                &h(&[("Content-Range", "bytes 500-599/9000")]),
                Some(span(500, 100))
            ),
            HeadVerdict::Accepted
        );
        body.push(&[0u8; 99]).unwrap();
        assert!(body.is_truncated());
        body.push(&[0u8; 1]).unwrap();
        assert!(!body.is_truncated());
    }

    #[test]
    fn a_ranged_request_rejects_every_other_2xx() {
        let range = Some(span(0, 10));
        for status in [201, 202, 204, 205] {
            assert_eq!(
                BodyAcc::new(1).accept(StatusCode::from_u16(status).unwrap(), &h(&[]), range),
                HeadVerdict::Refused,
                "{status}"
            );
        }
    }

    #[test]
    fn a_200_to_a_ranged_request_is_sliced_once_the_whole_file_arrived() {
        let mut body = BodyAcc::new(64);
        assert_eq!(
            body.accept(StatusCode::OK, &h(&[]), Some(span(3, 4))),
            HeadVerdict::Accepted
        );
        body.push(b"0123").unwrap();
        body.push(b"456789").unwrap();
        assert!(body.finish());
        assert_eq!(body.as_slice(), b"3456");
    }

    #[test]
    fn a_200_body_that_ends_inside_the_range_fails() {
        let mut body = BodyAcc::new(64);
        assert_eq!(
            body.accept(StatusCode::OK, &h(&[]), Some(span(3, 4))),
            HeadVerdict::Accepted
        );
        body.push(b"012345").unwrap();
        assert!(!body.finish(), "bytes 3..7 do not fit in 6");
    }

    #[test]
    fn a_200_body_that_ends_exactly_at_the_range_end_is_sliced() {
        let mut body = BodyAcc::new(64);
        assert_eq!(
            body.accept(StatusCode::OK, &h(&[]), Some(span(3, 4))),
            HeadVerdict::Accepted
        );
        body.push(b"0123456").unwrap();
        assert!(body.finish());
        assert_eq!(body.as_slice(), b"3456");
    }

    #[test]
    fn the_cap_applies_to_the_whole_file_not_the_slice() {
        let mut body = BodyAcc::new(5);
        assert_eq!(
            body.accept(StatusCode::OK, &h(&[]), Some(span(0, 2))),
            HeadVerdict::Accepted
        );
        assert_eq!(body.push(b"0123456"), Err(Oversize));
    }

    #[test]
    fn a_range_that_cannot_be_addressed_is_refused() {
        assert_eq!(
            BodyAcc::new(1).accept(StatusCode::OK, &h(&[]), Some(span(u64::MAX, 1))),
            HeadVerdict::Refused
        );
        assert_eq!(
            BodyAcc::new(1).accept(StatusCode::OK, &h(&[]), Some(span(u64::MAX - 1, u64::MAX))),
            HeadVerdict::Refused
        );
    }

    #[test]
    fn an_empty_range_is_refused_whatever_the_status() {
        for status in [StatusCode::OK, StatusCode::PARTIAL_CONTENT] {
            assert_eq!(
                BodyAcc::new(16).accept(status, &h(&[]), Some(span(4, 0))),
                HeadVerdict::Refused,
                "{status}"
            );
        }
    }

    #[test]
    fn a_body_shorter_than_its_content_length_is_truncated() {
        let mut body = BodyAcc::new(16);
        assert_eq!(
            body.accept(StatusCode::OK, &h(&[("Content-Length", " 6 ")]), None),
            HeadVerdict::Accepted
        );
        body.push(b"abcde").unwrap();
        assert!(body.is_truncated());
        body.push(b"f").unwrap();
        assert!(!body.is_truncated());
    }

    #[test]
    fn a_body_longer_than_its_content_length_is_truncated_too() {
        let mut body = BodyAcc::new(16);
        assert_eq!(
            body.accept(StatusCode::OK, &h(&[("content-length", "2")]), None),
            HeadVerdict::Accepted
        );
        body.push(b"abc").unwrap();
        assert!(body.is_truncated());
    }

    #[test]
    fn no_or_unparseable_content_length_is_never_truncated() {
        for headers in [h(&[]), h(&[("Content-Length", "many")])] {
            let mut body = BodyAcc::new(16);
            assert_eq!(
                body.accept(StatusCode::OK, &headers, None),
                HeadVerdict::Accepted
            );
            body.push(b"abc").unwrap();
            assert!(!body.is_truncated());
        }
    }

    #[test]
    fn reset_forgets_bytes_length_and_range() {
        let mut body = BodyAcc::new(16);
        assert_eq!(
            body.accept(
                StatusCode::OK,
                &h(&[("Content-Length", "9")]),
                Some(span(1, 2))
            ),
            HeadVerdict::Accepted
        );
        body.push(b"abc").unwrap();
        body.reset();
        assert!(body.as_slice().is_empty());
        assert!(!body.is_truncated());
        assert!(body.finish(), "no range remembered");
    }

    #[test]
    fn a_declared_length_past_the_cap_is_refused_before_the_body_is_read() {
        assert_eq!(
            BodyAcc::new(4).accept(StatusCode::OK, &h(&[("Content-Length", "5")]), None),
            HeadVerdict::Oversize
        );
        assert_eq!(
            BodyAcc::new(4).accept(StatusCode::OK, &h(&[("Content-Length", "4")]), None),
            HeadVerdict::Accepted,
            "a body that reaches the cap exactly fits"
        );
        assert_eq!(
            BodyAcc::new(4).accept(
                StatusCode::PARTIAL_CONTENT,
                &h(&[("Content-Range", "bytes 0-4/9")]),
                Some(span(0, 5))
            ),
            HeadVerdict::Oversize,
            "the length the Content-Range names is past the cap"
        );
    }

    #[test]
    fn into_bytes_returns_what_was_accepted() {
        let mut body = BodyAcc::new(16);
        body.push(b"xyz").unwrap();
        assert_eq!(body.into_bytes(), b"xyz");
    }
}
