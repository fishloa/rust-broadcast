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
                i += CRLF.len();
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
    if let Some(canonical) = &canonical
        && canonical.len() > max_head
    {
        return too_long(canonical.len());
    }
    Ok(Some(Head { end, canonical }))
}

/// The version token every RTSP start line carries (`RTSP/x.y`, RFC 2326 §6.1).
const VERSION_PREFIX: &[u8] = b"RTSP/";

/// A byte of an RFC 2616 §2.2 `token` (the `Method` of RFC 2326 §6.1 is one, so
/// `GET_PARAMETER` and any extension method qualify).
fn is_token_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric()
        || matches!(
            byte,
            b'!' | b'#'
                | b'$'
                | b'%'
                | b'&'
                | b'\''
                | b'*'
                | b'+'
                | b'-'
                | b'.'
                | b'^'
                | b'_'
                | b'`'
                | b'|'
                | b'~'
        )
}

/// A byte of a `Request-URI` as far as framing goes: visible, and not a space.
fn is_uri_byte(byte: u8) -> bool {
    byte.is_ascii_graphic()
}

/// What the bytes read so far say about a start line.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Verdict {
    /// A plausible request line or status line: parsing takes over.
    Message,
    /// Cannot become one.
    Junk,
    /// Could still become one; read more.
    More,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Phase {
    Method,
    Uri { len: usize },
    Literal { at: usize },
    Major { digits: usize },
    Minor,
    RequestEnd,
    StatusMajor { digits: usize },
    StatusMinor { digits: usize },
    StatusCode { digits: usize },
    Decided,
}

/// Digits of a `Status-Code` (RFC 2326 §7.1.1).
const STATUS_CODE_DIGITS: usize = 3;

/// Recognises `Method SP Request-URI SP RTSP/x.y` or `RTSP/x.y SP ddd` one byte at a time,
/// resuming where the last call stopped, so a start line arriving byte by byte is read once.
/// Where a message is due, a line starting `RTSP/` is a status line (RFC 2326 §7.1) and goes to the
/// parser, which refuses a malformed one. Behind junk it has to be whole through the status code,
/// or it is more junk: a stream being resynchronised must not end on it. Anything else is a message only as a whole request line, judged to its end,
/// which is what keeps binary junk from passing for one: a bare token line, as `GARBAGE\r\n`,
/// is junk, and so is `D E RTSP/1.0 200 OK`, which has the shape of a request line only up to
/// its tail.
#[derive(Debug, Clone, Copy)]
pub(crate) struct StartLine {
    pos: usize,
    phase: Phase,
    after_junk: bool,
    #[cfg(test)]
    pub(crate) examined: usize,
}

impl StartLine {
    pub(crate) fn new(after_junk: bool) -> Self {
        Self {
            pos: 0,
            phase: Phase::Method,
            after_junk,
            #[cfg(test)]
            examined: 0,
        }
    }

    /// How many bytes were read before the last verdict: after [`Verdict::Junk`], where the byte is
    /// that decided it.
    pub(crate) fn position(&self) -> usize {
        self.pos
    }

    /// Reads `buf[self.pos..]`; `buf` is always the same buffer, grown, from its first byte.
    pub(crate) fn advance(&mut self, buf: &[u8]) -> Verdict {
        while self.pos < buf.len() {
            if self.phase == Phase::Decided {
                return Verdict::Message;
            }
            let byte = buf[self.pos];
            #[cfg(test)]
            {
                self.examined += 1;
            }
            let next = match self.phase {
                Phase::Method => match byte {
                    b' ' if self.pos > 0 => Some(Phase::Uri { len: 0 }),
                    b'/' if buf[..self.pos] == VERSION_PREFIX[..VERSION_PREFIX.len() - 1] => {
                        Some(if self.after_junk {
                            Phase::StatusMajor { digits: 0 }
                        } else {
                            Phase::Decided
                        })
                    }
                    _ if is_token_byte(byte) => Some(Phase::Method),
                    _ => None,
                },
                Phase::Uri { len } => match byte {
                    b' ' if len > 0 => Some(Phase::Literal { at: 0 }),
                    _ if is_uri_byte(byte) && byte != b' ' => Some(Phase::Uri { len: len + 1 }),
                    _ => None,
                },
                Phase::Literal { at } => {
                    if byte != VERSION_PREFIX[at] {
                        None
                    } else if at + 1 == VERSION_PREFIX.len() {
                        Some(Phase::Major { digits: 0 })
                    } else {
                        Some(Phase::Literal { at: at + 1 })
                    }
                }
                Phase::Major { digits } => match byte {
                    b'.' if digits > 0 => Some(Phase::Minor),
                    b'0'..=b'9' => Some(Phase::Major { digits: digits + 1 }),
                    _ => None,
                },
                Phase::Minor => match byte {
                    b'0'..=b'9' => Some(Phase::RequestEnd),
                    _ => None,
                },
                Phase::RequestEnd => match byte {
                    b'0'..=b'9' => Some(Phase::RequestEnd),
                    b'\r' | b'\n' => Some(Phase::Decided),
                    _ => None,
                },
                Phase::StatusMajor { digits } => match byte {
                    b'.' if digits > 0 => Some(Phase::StatusMinor { digits: 0 }),
                    b'0'..=b'9' => Some(Phase::StatusMajor { digits: digits + 1 }),
                    _ => None,
                },
                Phase::StatusMinor { digits } => match byte {
                    b' ' if digits > 0 => Some(Phase::StatusCode { digits: 0 }),
                    b'0'..=b'9' => Some(Phase::StatusMinor { digits: digits + 1 }),
                    _ => None,
                },
                Phase::StatusCode { digits } => match byte {
                    b'0'..=b'9' if digits + 1 == STATUS_CODE_DIGITS => Some(Phase::Decided),
                    b'0'..=b'9' => Some(Phase::StatusCode { digits: digits + 1 }),
                    _ => None,
                },
                Phase::Decided => Some(Phase::Decided),
            };
            let Some(next) = next else {
                return Verdict::Junk;
            };
            self.phase = next;
            self.pos += 1;
        }
        if self.phase == Phase::Decided {
            Verdict::Message
        } else {
            Verdict::More
        }
    }
}

/// The first offset at or after `from` where something that can start a message or a frame may
/// begin: a `$`, the start of a run of token bytes (a request line starts at one), the version
/// token `RTSP/` wherever it sits (a status line glued to junk), or a proper prefix of it ending
/// the buffer. One pass, so a junk run costs its length once however it arrives.
pub(crate) fn next_candidate(buf: &[u8], from: usize) -> Option<usize> {
    (from..buf.len()).find(|&at| {
        let rest = &buf[at..];
        buf[at] == crate::interleaved::MAGIC
            || (is_token_byte(buf[at]) && (at == 0 || !is_token_byte(buf[at - 1])))
            || rest.starts_with(VERSION_PREFIX)
            || (rest.len() < VERSION_PREFIX.len() && VERSION_PREFIX.starts_with(rest))
    })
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
