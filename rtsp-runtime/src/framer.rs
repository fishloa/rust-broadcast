//! The inbound byte stream of one RTSP connection, framed once for the client core and the
//! server codec: `$` frames (RFC 2326 §10.12, RFC 7826 §14), the head cap, resynchronisation
//! over junk, and `rtsp_types::Message::parse` called once per message.
//!
//! This is not protocol parsing: where a header block ends is found by [`crate::framing`] and
//! every header and body decision stays in `rtsp_types`. The two sides differ in what they do
//! with a stream that is not well formed (see [`Side`]). What either yields never depends on
//! where a read ended.

use bytes::BytesMut;
use rtsp_types::Message;

use crate::error::{Error, MessageKind, MessageParseError, Result};
use crate::framing;
use crate::interleaved::{InterleavedFrame, MAGIC};
use crate::limits::RtspLimits;

type Body = Vec<u8>;

/// Which end of the connection reads this stream.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Side {
    /// Reads responses and the requests a server sends. Bytes that cannot start a message are
    /// junk to resynchronise over (it resumes at the next `$` or plausible start line), a body
    /// has no cap of its own (the caller bounds the buffer), and a parse failure is a response
    /// error.
    Client,
    /// Reads requests. Bytes that cannot start a message go to the parser and fail there, a
    /// message past `max_message_bytes` is refused as soon as its `Content-Length` says so, and
    /// a parse failure is a request error.
    Server,
}

impl Side {
    fn kind(self) -> MessageKind {
        match self {
            Side::Client => MessageKind::Response,
            Side::Server => MessageKind::Request,
        }
    }
}

/// A buffer the framer reads from and may rewrite the head of.
pub(crate) trait Inbound {
    fn as_slice(&self) -> &[u8];
    /// Replaces `as_slice()[at..at + old_len]` with `canonical`.
    fn rewrite_head(&mut self, at: usize, old_len: usize, canonical: Vec<u8>);
}

#[cfg(test)]
impl Inbound for Vec<u8> {
    fn as_slice(&self) -> &[u8] {
        self
    }

    fn rewrite_head(&mut self, at: usize, old_len: usize, canonical: Vec<u8>) {
        self.splice(at..at + old_len, canonical);
    }
}

impl Inbound for BytesMut {
    fn as_slice(&self) -> &[u8] {
        self
    }

    fn rewrite_head(&mut self, at: usize, old_len: usize, canonical: Vec<u8>) {
        let tail = self.split_off(at + old_len);
        self.truncate(at);
        self.extend_from_slice(&canonical);
        self.unsplit(tail);
    }
}

/// What one call of [`Framer::step`] found at the front of the unread bytes.
#[derive(Debug)]
pub(crate) enum Step {
    /// Nothing complete yet; read more bytes.
    Need,
    /// Line ends between messages, to drop (RFC 2326 §4.1 defers to HTTP, whose receivers ignore
    /// empty lines where a start line is expected).
    Blank(usize),
    /// Bytes that are not the start of anything, to report and drop (client side only).
    Junk { len: usize },
    Media {
        frame: InterleavedFrame,
        consumed: usize,
    },
    Message {
        message: Message<Body>,
        /// Bytes of the buffer the message took, after a head was rewritten to CRLF line ends.
        consumed: usize,
        /// Bytes of the message as they were received: `consumed` less what the rewrite added.
        received: usize,
    },
}

#[cfg(test)]
thread_local! {
    static MESSAGE_PARSES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// How many times [`parse_message`] ran on this thread.
#[cfg(test)]
pub(crate) fn message_parses() -> usize {
    MESSAGE_PARSES.with(std::cell::Cell::get)
}

/// The one `Message::parse` of the crate, over a buffer that holds a complete head.
pub(crate) fn parse_message(
    bytes: &[u8],
) -> core::result::Result<(Message<Body>, usize), rtsp_types::ParseError> {
    #[cfg(test)]
    MESSAGE_PARSES.with(|n| n.set(n.get() + 1));
    Message::<Body>::parse(bytes)
}

#[derive(Debug)]
pub(crate) struct Framer {
    side: Side,
    max_head_bytes: usize,
    max_message_bytes: usize,
    /// Buffered length below which a parse cannot succeed yet (a body still arriving).
    pub(crate) skip_until: usize,
    /// How much of the unread bytes the terminator search already covered.
    scanned: usize,
    line: framing::StartLine,
    /// Bytes skipped as junk since the last frame or message (client side).
    junk_run: usize,
    /// Bytes a head rewrite added to the message being read.
    growth: usize,
    #[cfg(test)]
    pub(crate) parse_calls: usize,
    #[cfg(test)]
    pub(crate) head_scans: usize,
    #[cfg(test)]
    pub(crate) frame_probes: usize,
}

impl Framer {
    pub(crate) fn new(side: Side, limits: &RtspLimits) -> Self {
        Self {
            side,
            max_head_bytes: limits.max_head_bytes,
            max_message_bytes: limits.max_message_bytes,
            skip_until: 0,
            scanned: 0,
            line: framing::StartLine::new(false),
            junk_run: 0,
            growth: 0,
            #[cfg(test)]
            parse_calls: 0,
            #[cfg(test)]
            head_scans: 0,
            #[cfg(test)]
            frame_probes: 0,
        }
    }

    fn restart(&mut self) {
        self.scanned = 0;
        self.skip_until = 0;
        #[cfg(test)]
        let examined = self.line.examined;
        self.line = framing::StartLine::new(self.junk_run > 0);
        #[cfg(test)]
        {
            self.line.examined = examined;
        }
        self.growth = 0;
    }

    #[cfg(test)]
    pub(crate) fn start_line_bytes_examined(&self) -> usize {
        self.line.examined
    }

    /// The next thing in `buf[pos..]`. A caller consumes what the step names and calls again;
    /// `buf` is only ever rewritten inside the head that step is reading.
    pub(crate) fn step<B: Inbound>(&mut self, buf: &mut B, pos: usize) -> Result<Step> {
        let rest = &buf.as_slice()[pos..];
        let blank = rest
            .iter()
            .take_while(|byte| matches!(**byte, b'\r' | b'\n'))
            .count();
        if blank > 0 {
            if self.side == Side::Client && self.junk_run > 0 {
                return self.junk(blank);
            }
            self.restart();
            return Ok(Step::Blank(blank));
        }
        if rest.is_empty() {
            return Ok(Step::Need);
        }
        if rest[0] == MAGIC {
            #[cfg(test)]
            {
                self.frame_probes += 1;
            }
            return Ok(match InterleavedFrame::parse(rest)? {
                Some((frame, consumed)) => {
                    self.junk_run = 0;
                    self.restart();
                    Step::Media { frame, consumed }
                }
                None => Step::Need,
            });
        }
        if self.side == Side::Client {
            match self.line.advance(rest) {
                framing::Verdict::Message => {}
                framing::Verdict::More if rest.len() > self.max_head_bytes => {
                    return Err(self.too_long(rest.len()));
                }
                framing::Verdict::More => return Ok(Step::Need),
                framing::Verdict::Junk => {
                    let len = framing::next_candidate(rest, 1).unwrap_or(rest.len());
                    return self.junk(len);
                }
            }
        }
        if rest.len() < self.skip_until {
            return Ok(Step::Need);
        }
        #[cfg(test)]
        {
            self.head_scans += 1;
        }
        match framing::head_end(rest, self.scanned, self.max_head_bytes)? {
            None => {
                self.scanned = rest.len();
                return Ok(Step::Need);
            }
            Some(head) => {
                if let Some(canonical) = head.canonical {
                    self.growth += canonical.len() - head.end;
                    buf.rewrite_head(pos, head.end, canonical);
                }
            }
        }
        let rest = &buf.as_slice()[pos..];
        #[cfg(test)]
        {
            self.parse_calls += 1;
        }
        match parse_message(rest) {
            Ok((message, consumed)) => {
                let received = consumed - self.growth;
                self.junk_run = 0;
                self.restart();
                Ok(Step::Message {
                    message,
                    consumed,
                    received,
                })
            }
            Err(rtsp_types::ParseError::Incomplete(Some(more))) => {
                let want = rest.len().saturating_add(more.get());
                if self.side == Side::Server && want > self.max_message_bytes {
                    return Err(Error::MessageParse {
                        what: self.side.kind(),
                        source: MessageParseError::TooLarge {
                            at_least: want,
                            limit: self.max_message_bytes,
                        },
                    });
                }
                self.skip_until = want;
                Ok(Step::Need)
            }
            Err(rtsp_types::ParseError::Incomplete(None)) => {
                if self.side == Side::Server && rest.len() > self.max_head_bytes {
                    return Err(Error::MessageParse {
                        what: self.side.kind(),
                        source: MessageParseError::TooLarge {
                            at_least: rest.len(),
                            limit: self.max_head_bytes,
                        },
                    });
                }
                Ok(Step::Need)
            }
            Err(error @ (rtsp_types::ParseError::Error | rtsp_types::ParseError::Invalid(_))) => {
                Err(Error::MessageParse {
                    what: self.side.kind(),
                    source: MessageParseError::codec(&error),
                })
            }
        }
    }

    fn too_long(&self, at_least: usize) -> Error {
        Error::MessageParse {
            what: MessageKind::Framing,
            source: MessageParseError::HeaderUnterminated {
                at_least,
                limit: self.max_head_bytes,
            },
        }
    }

    /// Skips `len` junk bytes. Junk adding up to a whole header block since the last frame or
    /// message means this is not an interleaved stream with a gap in it: the framing is gone,
    /// which is the one thing a player cannot scan past.
    fn junk(&mut self, len: usize) -> Result<Step> {
        let run = self.junk_run.saturating_add(len);
        if run >= self.max_head_bytes {
            return Err(self.too_long(run));
        }
        self.junk_run = run;
        self.restart();
        Ok(Step::Junk { len })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const BODY_LEN: usize = 64 * 1024;
    const FRAME_LEN: usize = 60_000;

    fn limits() -> RtspLimits {
        crate::test_support::limits()
    }

    fn drive(side: Side, wire: &[u8], piece: usize) -> (Framer, Vec<Step>) {
        let mut framer = Framer::new(side, &limits());
        let mut buf: Vec<u8> = Vec::new();
        let mut pos = 0;
        let mut steps = Vec::new();
        for chunk in wire.chunks(piece) {
            buf.extend_from_slice(chunk);
            loop {
                match framer.step(&mut buf, pos).expect("a well formed stream") {
                    Step::Need => break,
                    Step::Blank(n) | Step::Junk { len: n } => pos += n,
                    step @ (Step::Media { .. } | Step::Message { .. }) => {
                        pos += match &step {
                            Step::Media { consumed, .. } | Step::Message { consumed, .. } => {
                                *consumed
                            }
                            _ => 0,
                        };
                        steps.push(step);
                    }
                }
            }
        }
        (framer, steps)
    }

    fn junk_bytes(len: usize) -> Vec<u8> {
        let mut state = 0x9e37_79b9_u32;
        (0..len)
            .map(|_| {
                state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                u8::try_from(state >> 24).expect("one byte")
            })
            .filter(|b| *b != MAGIC)
            .collect()
    }

    #[test]
    fn junk_arriving_a_byte_at_a_time_is_read_a_bounded_number_of_times_per_byte() {
        let mut wire = junk_bytes(6000);
        wire.truncate(6000);
        let tokens = b"A B C D E ".repeat(300);
        let runs = [b'a'; 200].repeat(10);
        for junk in [wire, tokens, runs] {
            let mut wire = junk.clone();
            wire.extend_from_slice(b"RTSP/1.0 200 OK\r\nCSeq: 1\r\n\r\n");
            let (framer, steps) = drive(Side::Client, &wire, 1);
            assert!(
                steps.iter().any(|s| matches!(s, Step::Message { .. })),
                "the message behind the junk is found"
            );
            assert!(
                framer.start_line_bytes_examined() <= 4 * wire.len(),
                "{} bytes examined for {} received",
                framer.start_line_bytes_examined(),
                wire.len()
            );
        }
    }

    fn with_body(first_line: &str, body: &[u8]) -> Vec<u8> {
        let mut wire = format!(
            "{first_line}\r\nCSeq: 1\r\nContent-Length: {}\r\n\r\n",
            body.len()
        )
        .into_bytes();
        wire.extend_from_slice(body);
        wire
    }

    #[test]
    fn a_large_body_arriving_a_byte_at_a_time_costs_two_parses_and_no_scan_of_the_body() {
        let body = vec![b'x'; BODY_LEN];
        for (side, first_line) in [
            (Side::Client, "RTSP/1.0 200 OK"),
            (Side::Server, "ANNOUNCE rtsp://h/s RTSP/1.0"),
        ] {
            let wire = with_body(first_line, &body);
            let head_len = wire.len() - BODY_LEN;
            let before = message_parses();
            let (framer, steps) = drive(side, &wire, 1);
            assert_eq!(steps.len(), 1, "{side:?}");
            assert_eq!(
                message_parses() - before,
                2,
                "{side:?}: one parse learns the length, one takes the message"
            );
            assert!(
                framer.head_scans <= head_len + 1,
                "{side:?}: the head is looked at at most once per byte it took to arrive, the body never ({} scans)",
                framer.head_scans
            );
        }
    }

    #[test]
    fn a_large_interleaved_frame_arriving_a_byte_at_a_time_is_probed_once_per_read() {
        let payload = vec![7u8; FRAME_LEN];
        let mut wire = vec![MAGIC, 2];
        wire.extend_from_slice(&u16::try_from(FRAME_LEN).expect("fits").to_be_bytes());
        wire.extend_from_slice(&payload);
        for side in [Side::Client, Side::Server] {
            let (framer, steps) = drive(side, &wire, 1);
            assert_eq!(framer.frame_probes, wire.len(), "{side:?}");
            assert_eq!(framer.parse_calls, 0, "{side:?}");
            assert_eq!(framer.head_scans, 0, "{side:?}");
            assert!(
                matches!(&steps[..], [Step::Media { frame, consumed }]
                    if frame.channel == 2 && frame.payload.len() == FRAME_LEN && *consumed == wire.len()),
                "{side:?}"
            );
        }
    }
}
