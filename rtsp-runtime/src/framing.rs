//! Bounded header-framing check shared by the client core and the server codec.
//!
//! This is NOT protocol parsing: it only finds where a header block ends (the
//! blank line) so that (a) the head cap can be enforced on the bytes buffered
//! *before* the terminator, whatever shape they have, and (b)
//! `rtsp_types::Message::parse` runs once per message instead of once per
//! read. A line ends in CRLF, a lone LF or a lone CR (RFC 2326 section 4,
//! `private/specs-verified/rtp/rtsp-runtime/rfc2326.md`: "receivers should be
//! prepared to also interpret CR and LF by themselves as line terminators");
//! `rtsp_types` parses only CRLF, so a head that uses another terminator is
//! rewritten to CRLF here, inside the same cap, before it reaches the parser.
//! All header and body interpretation stays in `rtsp_types`.

use memchr::memmem;

use crate::error::{Error, MessageKind, Result};

/// Longest terminator pair (`\r\n\r\n`); a resumed scan reaches back this much
/// minus one.
const TERMINATOR_MAX_LEN: usize = 4;

const CRLF: &[u8] = b"\r\n";

/// A complete header block found in a buffer.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Head {
    /// Index just past the blank line, in the buffer as received.
    pub(crate) end: usize,
    /// The head rewritten with CRLF line ends, when it was not already.
    pub(crate) canonical: Option<Vec<u8>>,
}

fn blank_line_end(buf: &[u8], from: usize) -> Option<usize> {
    let mut i = from;
    let mut after_terminator = false;
    while i < buf.len() {
        let len = match buf[i] {
            b'\n' => 1,
            b'\r' => match buf.get(i + 1) {
                Some(b'\n') => 2,
                Some(_) => 1,
                None => return None,
            },
            _ => {
                after_terminator = false;
                i += 1;
                continue;
            }
        };
        if after_terminator {
            return Some(i + len);
        }
        after_terminator = true;
        i += len;
    }
    None
}

fn canonical_head(head: &[u8]) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(head.len());
    let mut rewritten = false;
    let mut i = 0;
    while i < head.len() {
        match head[i] {
            b'\r' if head.get(i + 1) == Some(&b'\n') => {
                out.extend_from_slice(CRLF);
                i += 2;
            }
            b'\r' | b'\n' => {
                out.extend_from_slice(CRLF);
                rewritten = true;
                i += 1;
            }
            byte => {
                out.push(byte);
                i += 1;
            }
        }
    }
    rewritten.then_some(out)
}

/// The header block ending the first message in `buf`, scanning only bytes not
/// yet scanned (`scanned` = how much of `buf` earlier calls already covered).
/// `Ok(None)` = no blank line yet; the caller stores `buf.len()` as the new
/// `scanned`. Errors when the head, as received or once rewritten to CRLF,
/// exceeds `max_head`, terminated or not.
pub(crate) fn head_end(buf: &[u8], scanned: usize, max_head: usize) -> Result<Option<Head>> {
    let from = scanned
        .saturating_sub(TERMINATOR_MAX_LEN - 1)
        .min(buf.len());
    let end = blank_line_end(buf, from);
    let head_len = end.unwrap_or(buf.len());
    let too_long = |at_least| {
        Err(Error::MessageParse {
            what: MessageKind::Framing,
            source: crate::error::MessageParseError::HeaderUnterminated {
                at_least,
                limit: max_head,
            },
        })
    };
    if head_len > max_head {
        return too_long(head_len);
    }
    let Some(end) = end else {
        return Ok(None);
    };
    let canonical = canonical_head(&buf[..end]);
    if let Some(canonical) = &canonical {
        if canonical.len() > max_head {
            return too_long(canonical.len());
        }
    }
    Ok(Some(Head { end, canonical }))
}

/// The version token every RTSP start line carries (`RTSP/x.y`, RFC 2326
/// §6.1).
const VERSION_PREFIX: &[u8] = b"RTSP/";

/// Longest start-line prefix this check reads before calling the bytes junk:
/// longer than any `METHOD` (RFC 2326 §10).
const MAX_TOKEN: usize = 32;

/// The end of the first line of `buf`, if it holds one.
fn line_end(buf: &[u8]) -> Option<usize> {
    let crlf = memmem::find(buf, b"\r\n");
    let lf = memchr::memchr(b'\n', buf);
    match (crlf, lf) {
        (Some(a), Some(b)) => Some(a.min(b)),
        (a, b) => a.or(b),
    }
}

/// Whether the first line names the RTSP version as one of its tokens.
fn line_names_version(line: &[u8]) -> bool {
    line.split(|b| *b == b' ' || *b == b'\t')
        .any(|token| token.starts_with(VERSION_PREFIX))
}

/// Whether `buf` begins with something that can be an RTSP start line
/// (`METHOD SP ... RTSP/x.y` or `RTSP/x.y SP code`).
///
/// `Some(false)` is the resynchronisation signal: a `$`-frame stream may carry
/// junk where a message head was expected, and a player scans forward to the
/// next frame instead of giving up. `None` means "not decided yet" — the
/// buffer ends inside the start line, so the caller waits for more bytes.
pub(crate) fn start_line_is_message(buf: &[u8]) -> Option<bool> {
    if let Some(end) = line_end(buf) {
        return Some(line_names_version(&buf[..end]));
    }
    for byte in buf.iter().take(MAX_TOKEN) {
        match *byte {
            b' ' | b'\t' => return Some(true),
            b'\r' | b'\n' => return Some(false),
            _ if byte.is_ascii_alphanumeric() || matches!(*byte, b'-' | b'/' | b'.') => {}
            _ => return Some(false),
        }
    }
    // A start line this long with neither a space nor a line end cannot be
    // one: every method is followed by a space well inside this bound.
    if buf.len() < MAX_TOKEN {
        None
    } else {
        Some(false)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MAX_HEAD: usize = 64 * 1024;

    fn end_of(buf: &[u8], scanned: usize) -> Option<usize> {
        head_end(buf, scanned, MAX_HEAD)
            .expect("within the cap")
            .map(|head| head.end)
    }

    #[test]
    fn finds_the_terminator_and_resumes_across_a_split() {
        assert_eq!(end_of(b"A: b\r\n\r\nbody", 0), Some(8));
        let buf = b"A: b\r\n\r\n";
        assert_eq!(end_of(&buf[..6], 0), None);
        assert_eq!(end_of(buf, 6), Some(8));
    }

    #[test]
    fn a_head_with_bare_line_feeds_is_rewritten_to_crlf() {
        let head = head_end(b"A: b\n\nbody", 0, MAX_HEAD)
            .expect("accepted")
            .expect("complete");
        assert_eq!(head.end, 6);
        assert_eq!(head.canonical.as_deref(), Some(&b"A: b\r\n\r\n"[..]));
    }

    #[test]
    fn mixed_and_lone_cr_line_ends_are_rewritten_and_crlf_is_left_alone() {
        let mixed = head_end(b"OPTIONS * RTSP/1.0\nCSeq: 1\r\n\n", 0, MAX_HEAD)
            .expect("accepted")
            .expect("complete");
        assert_eq!(
            mixed.canonical.as_deref(),
            Some(&b"OPTIONS * RTSP/1.0\r\nCSeq: 1\r\n\r\n"[..])
        );
        let cr = head_end(b"A: b\r\rbody", 0, MAX_HEAD)
            .expect("accepted")
            .expect("complete");
        assert_eq!(cr.canonical.as_deref(), Some(&b"A: b\r\n\r\n"[..]));
        let plain = head_end(b"A: b\r\n\r\n", 0, MAX_HEAD)
            .expect("accepted")
            .expect("complete");
        assert_eq!(plain.canonical, None);
    }

    #[test]
    fn a_trailing_cr_is_undecided_until_the_next_byte_arrives() {
        assert_eq!(end_of(b"A: b\r\n\r", 0), None);
        assert_eq!(end_of(b"A: b\r\n\r\n", 7), Some(8));
    }

    #[test]
    fn the_cap_applies_to_any_unterminated_shape() {
        let a = vec![b'A'; 70 * 1024];
        assert!(matches!(
            head_end(&a, 0, MAX_HEAD),
            Err(crate::error::Error::MessageParse { .. })
        ));
        let lines = b"X-A: b\r\n".repeat(9000);
        assert!(matches!(
            head_end(&lines, 0, MAX_HEAD),
            Err(crate::error::Error::MessageParse { .. })
        ));
        assert!(head_end(&a[..1000], 0, MAX_HEAD).unwrap().is_none());
    }

    #[test]
    fn the_cap_applies_to_the_head_once_rewritten() {
        let mut head = b"X: a\n".repeat(12_000);
        head.push(b'\n');
        assert!(head.len() <= MAX_HEAD);
        assert!(matches!(
            head_end(&head, 0, MAX_HEAD),
            Err(crate::error::Error::MessageParse {
                source: crate::error::MessageParseError::HeaderUnterminated { at_least, .. },
                ..
            }) if at_least > MAX_HEAD
        ));
    }

    #[test]
    fn a_chunked_head_is_found_whatever_the_chunk_boundary() {
        for buf in [
            &b"OPTIONS rtsp://h/s RTSP/1.0\r\nCSeq: 1\r\n\r\nbody"[..],
            &b"OPTIONS rtsp://h/s RTSP/1.0\nCSeq: 1\n\nbody"[..],
            &b"OPTIONS rtsp://h/s RTSP/1.0\r\nCSeq: 1\n\r\nbody"[..],
        ] {
            let end = buf.len() - 4;
            for chunk in 1..=buf.len() {
                let mut scanned = 0;
                let mut found = None;
                let mut upto = 0;
                while upto < buf.len() {
                    upto = (upto + chunk).min(buf.len());
                    match head_end(&buf[..upto], scanned, MAX_HEAD) {
                        Ok(Some(head)) => {
                            found = Some(head.end);
                            break;
                        }
                        Ok(None) => scanned = upto,
                        Err(e) => panic!("chunk {chunk} at {upto}: {e:?}"),
                    }
                }
                assert_eq!(found, Some(end), "chunk size {chunk}");
            }
        }
    }

    #[test]
    fn a_start_line_is_recognised_and_junk_is_not() {
        assert_eq!(
            start_line_is_message(b"OPTIONS rtsp://h/s RTSP/1.0\r\n"),
            Some(true)
        );
        assert_eq!(start_line_is_message(b"RTSP/1.0 200 OK\r\n"), Some(true));
        assert_eq!(start_line_is_message(b"garbage!$"), Some(false));
        assert_eq!(start_line_is_message(b"garbage$"), Some(false));
        assert_eq!(start_line_is_message(b"$\x00\x00\x01"), Some(false));
        assert_eq!(
            start_line_is_message(b"GARBAGE\r\n\r\n"),
            Some(false),
            "a token line without the version is junk, not a request"
        );
        assert_eq!(
            start_line_is_message(&vec![b'A'; 70 * 1024]),
            Some(false),
            "a long unterminated run with no separator is junk"
        );
        assert_eq!(start_line_is_message(b"OPT"), None);
        assert_eq!(start_line_is_message(b"RTS"), None);
        assert_eq!(start_line_is_message(b""), None);
    }

    #[test]
    fn the_head_cap_includes_the_terminator() {
        let mut head = Vec::new();
        head.extend_from_slice(b"OPTIONS rtsp://h/s RTSP/1.0\r\nX-Pad: ");
        head.resize(MAX_HEAD - 4, b'a');
        head.extend_from_slice(b"\r\n\r\n");
        assert_eq!(head.len(), MAX_HEAD);
        assert_eq!(end_of(&head, 0), Some(MAX_HEAD));

        head.insert(MAX_HEAD - 4, b'a');
        assert_eq!(head.len(), MAX_HEAD + 1);
        match head_end(&head, 0, MAX_HEAD) {
            Err(crate::error::Error::MessageParse {
                source: crate::error::MessageParseError::HeaderUnterminated { at_least, limit },
                ..
            }) => {
                assert_eq!(at_least, MAX_HEAD + 1);
                assert_eq!(limit, MAX_HEAD);
            }
            other => panic!("expected HeaderUnterminated, got {other:?}"),
        }
    }
}
