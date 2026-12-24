//! The inbound byte stream of one RTSP connection, framed once for the client core and the
//! server codec: `$` frames (RFC 2326 §10.12, RFC 7826 §14), the head cap, resynchronisation
//! over junk, and `rtsp_types::Message::parse` called once per message.
//!
//! This is not protocol parsing: where a header block ends is found by [`crate::framing`] and
//! every header and body decision stays in `rtsp_types`. The two sides differ in what they do
//! with a stream that is not well formed, and each keeps what it did before the loops were
//! merged (see [`Side`]).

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
    /// Reads responses. Bytes that cannot start a message are junk to resynchronise over (the
    /// next `$` is where it resumes), a body has no cap of its own (the caller bounds the
    /// buffer), and a parse failure is a response error.
    Client,
    /// Reads requests. Leading line ends between messages are dropped, bytes that cannot start
    /// a message go to the parser and fail there, a message past `max_message_bytes` is
    /// refused as soon as its `Content-Length` says so, and a parse failure is a request error.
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
    fn bytes(&self) -> &[u8];
    /// Replaces `bytes()[at..at + old_len]` with `canonical`.
    fn rewrite_head(&mut self, at: usize, old_len: usize, canonical: Vec<u8>);
}

impl Inbound for Vec<u8> {
    fn bytes(&self) -> &[u8] {
        self
    }

    fn rewrite_head(&mut self, at: usize, old_len: usize, canonical: Vec<u8>) {
        self.splice(at..at + old_len, canonical);
    }
}

impl Inbound for BytesMut {
    fn bytes(&self) -> &[u8] {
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
    /// Line ends between messages, to drop (server side only).
    Blank(usize),
    /// Bytes that are not the start of anything, to report and drop (client side only).
    Junk { len: usize },
    Media {
        frame: InterleavedFrame,
        consumed: usize,
    },
    Message {
        message: Message<Body>,
        consumed: usize,
    },
}

/// The one `Message::parse` of the crate, over a buffer that holds a complete head.
pub(crate) fn parse_message(
    bytes: &[u8],
) -> core::result::Result<(Message<Body>, usize), rtsp_types::ParseError> {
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
    #[cfg(test)]
    pub(crate) parse_calls: usize,
}

impl Framer {
    pub(crate) fn new(side: Side, limits: &RtspLimits) -> Self {
        Self {
            side,
            max_head_bytes: limits.max_head_bytes,
            max_message_bytes: limits.max_message_bytes,
            skip_until: 0,
            scanned: 0,
            #[cfg(test)]
            parse_calls: 0,
        }
    }

    fn restart(&mut self) {
        self.scanned = 0;
        self.skip_until = 0;
    }

    /// The next thing in `buf[pos..]`. A caller consumes what the step names and calls again;
    /// `buf` is only ever rewritten inside the head that step is reading.
    pub(crate) fn step<B: Inbound>(&mut self, buf: &mut B, pos: usize) -> Result<Step> {
        let rest = &buf.bytes()[pos..];
        if self.side == Side::Server {
            let blank = rest
                .iter()
                .take_while(|byte| matches!(**byte, b'\r' | b'\n'))
                .count();
            if blank > 0 {
                self.restart();
                return Ok(Step::Blank(blank));
            }
        }
        if rest.is_empty() {
            return Ok(Step::Need);
        }
        if rest[0] == MAGIC {
            return Ok(match InterleavedFrame::parse(rest)? {
                Some((frame, consumed)) => Step::Media { frame, consumed },
                None => Step::Need,
            });
        }
        if self.side == Side::Client {
            match framing::start_line_is_message(rest) {
                Some(true) => {}
                None => return Ok(Step::Need),
                Some(false) => return self.junk(rest),
            }
        }
        if rest.len() < self.skip_until {
            return Ok(Step::Need);
        }
        match framing::head_end(rest, self.scanned, self.max_head_bytes)? {
            None => {
                self.scanned = rest.len();
                return Ok(Step::Need);
            }
            Some(head) => {
                if let Some(canonical) = head.canonical {
                    buf.rewrite_head(pos, head.end, canonical);
                }
            }
        }
        let rest = &buf.bytes()[pos..];
        #[cfg(test)]
        {
            self.parse_calls += 1;
        }
        match parse_message(rest) {
            Ok((message, consumed)) => {
                self.restart();
                Ok(Step::Message { message, consumed })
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

    /// A run of junk longer than a whole header block means this is not an interleaved stream
    /// with a gap in it: the framing is gone, which is the one thing a player cannot scan past.
    fn junk(&self, rest: &[u8]) -> Result<Step> {
        let len = rest.iter().position(|b| *b == MAGIC).unwrap_or(rest.len());
        if len >= self.max_head_bytes {
            return Err(Error::MessageParse {
                what: MessageKind::Framing,
                source: MessageParseError::HeaderUnterminated {
                    at_least: len,
                    limit: self.max_head_bytes,
                },
            });
        }
        Ok(Step::Junk { len })
    }
}
