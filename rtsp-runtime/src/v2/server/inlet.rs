//! What a client sent over one connection, cut into frames and messages.
//!
//! A server is stricter about the end of a message than the client engine is, because another reader
//! in front of it (a proxy, §15) may see the same bytes: two readers that find different ends let one
//! client's bytes pass for another's request. So a head with a line end other than CRLF (§5), a line
//! that is not a header, and a `Content-Length` that is repeated or not a plain number end the
//! connection. Any other fault is answered and the next message is read.
//!
//! Who sent a request is known from its head, so the body of one that is refused is never kept.

use rtsp_types::Message;

use super::event::Requester;
use super::reply::Reply;
use crate::framer::{Inbound, parse_message};
use crate::framing::{Head as HeadEnd, head_end};
use crate::inlet::Backlog;
use crate::interleaved::{InterleavedFrame, MAGIC};
use crate::lex::{is_token, scan};
use crate::start_version::{Family, StartVersion, start_line_version};
use crate::v2::value::LONG_DIGITS;
use crate::{Method, RtspLimits, StatusCode};
use url::Url;

const CRLF: &str = "\r\n";
const WHITE_SPACE: [char; 2] = [' ', '\t'];
const NAME_END: char = ':';
const CONTENT_LENGTH: &str = "Content-Length";
const VERSION_2: &str = "RTSP/2.0";

/// A header block as received: a start line and header lines, CRLF at the end of each.
#[derive(Default)]
pub(super) struct Head(String);

/// It may hold credentials and a session identifier.
impl core::fmt::Debug for Head {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        write!(f, "Head({} bytes)", self.0.len())
    }
}

/// The first header line of `rest` with its continuation lines, and what is behind it.
fn next_line(rest: &str) -> Option<(&str, &str)> {
    let mut from = 0;
    loop {
        let end = from + rest[from..].find(CRLF)?;
        let next = end + CRLF.len();
        if rest[next..].starts_with(WHITE_SPACE) {
            from = next;
            continue;
        }
        return (end > 0).then_some((&rest[..end], &rest[next..]));
    }
}

impl Head {
    pub(super) fn len(&self) -> usize {
        self.0.len()
    }

    fn start_line(&self) -> &str {
        self.0.split_once(CRLF).map_or("", |(line, _)| line)
    }

    fn lines(&self) -> impl Iterator<Item = &str> {
        let mut rest = self.0.split_once(CRLF).map_or("", |(_, rest)| rest);
        core::iter::from_fn(move || {
            let (line, behind) = next_line(rest)?;
            rest = behind;
            Some(line)
        })
    }

    /// Every header, its value as received: it may still be folded.
    pub(super) fn fields(&self) -> impl Iterator<Item = (&str, &str)> {
        self.lines()
            .filter_map(|line| scan::halves(line, NAME_END))
            .map(|(name, value)| {
                let name = name.trim_end_matches(WHITE_SPACE);
                (name, value.trim_matches(WHITE_SPACE))
            })
    }

    /// The values of the header lines called `name`, in the order received.
    pub(super) fn values(&self, name: &str) -> impl Iterator<Item = &str> {
        self.fields()
            .filter(move |(field, _)| field.eq_ignore_ascii_case(name))
            .map(|(_, value)| value)
    }

    /// A continuation line that continues nothing is no header either.
    fn is_well_formed(&self) -> bool {
        self.lines().all(|line| {
            scan::halves(line, NAME_END)
                .is_some_and(|(name, _)| is_token(name.trim_end_matches(WHITE_SPACE)))
        })
    }

    /// `None` when there is no telling.
    fn body_len(&self) -> Option<u64> {
        let mut values = self.values(CONTENT_LENGTH);
        let Some(value) = values.next() else {
            return Some(0);
        };
        if values.next().is_some() {
            return None;
        }
        scan::number(&scan::unfold(value)?, LONG_DIGITS)
    }
}

/// A request whose head holds up.
#[derive(Debug)]
pub(super) struct Received {
    pub(super) head: Head,
    pub(super) method: Method,
    /// `None` for `*`.
    pub(super) uri: Option<Url>,
    /// Empty while the request is not admitted.
    pub(super) body: Vec<u8>,
}

impl Received {
    /// The request URI as the client wrote it, which is what it signs.
    pub(super) fn written_uri(&self) -> &str {
        self.head.start_line().split(' ').nth(1).unwrap_or_default()
    }
}

/// Why a message cannot be a request to the engine.
#[derive(Debug)]
pub(super) struct Unreadable {
    pub(super) status: StatusCode,
    pub(super) why: &'static str,
    /// As much as there is of it.
    pub(super) head: Head,
    pub(super) version: Option<StartVersion>,
    /// Whether what follows may still be part of it.
    pub(super) is_open: bool,
}

#[derive(Debug)]
pub(super) enum Inflow {
    Media(InterleavedFrame),
    /// A request the engine admits, and who sent it.
    Request(Box<Received>, Requester),
    /// One that it refuses for what the head says. Its body is not kept.
    Refused(Box<Received>, Box<Reply>),
    /// An answer, of which none is expected.
    Response,
    Unreadable(Unreadable),
}

#[derive(Debug)]
struct Admitted {
    request: Box<Received>,
    requester: Requester,
    body_len: usize,
}

#[derive(Debug)]
pub(super) struct Inlet {
    backlog: Backlog,
    /// How much of the backlog the search for the end of the head has covered.
    scanned: usize,
    /// A request whose body is still arriving.
    waiting: Option<Admitted>,
    /// What is left of a body that nobody wants.
    unwanted: usize,
    max_head_bytes: usize,
    max_message_bytes: usize,
}

impl Inlet {
    pub(super) fn new(limits: &RtspLimits) -> Self {
        Self {
            backlog: Backlog::default(),
            scanned: 0,
            waiting: None,
            unwanted: 0,
            max_head_bytes: limits.max_head_bytes,
            max_message_bytes: limits.max_message_bytes,
        }
    }

    pub(super) fn push(&mut self, data: &[u8]) {
        self.backlog.push(data);
    }

    /// The bytes that are kept and not used.
    pub(super) fn len(&self) -> usize {
        self.backlog.len()
    }

    /// Whether a message has begun and not ended, once [`next`](Self::next) has nothing to give.
    pub(super) fn is_in_a_message(&self) -> bool {
        self.backlog.len() > 0 || self.waiting.is_some() || self.unwanted > 0
    }

    /// The next thing in the received bytes, `None` until more arrive. `admit` looks at the head of a
    /// request before any of its body is kept. Nothing may be read after an [`Unreadable`] that is
    /// open.
    pub(super) fn next(
        &mut self,
        mut admit: impl FnMut(&Received) -> Result<Requester, Reply>,
    ) -> Option<Inflow> {
        loop {
            let dropped = self.unwanted.min(self.backlog.len());
            self.backlog.take(dropped);
            self.unwanted -= dropped;
            if self.unwanted > 0 {
                return None;
            }
            let is_whole = |waiting: &mut Admitted| self.backlog.len() >= waiting.body_len;
            if self.waiting.is_some() {
                let mut admitted = self.waiting.take_if(is_whole)?;
                admitted.request.body = self.backlog.as_slice()[..admitted.body_len].to_vec();
                self.backlog.take(admitted.body_len);
                return Some(Inflow::Request(admitted.request, admitted.requester));
            }
            let received = self.backlog.as_slice();
            match *received.first()? {
                b'\r' | b'\n' => {
                    let blank = received.iter().take_while(|b| matches!(b, b'\r' | b'\n'));
                    let blank = blank.count();
                    self.backlog.take(blank);
                }
                MAGIC => {
                    let (frame, used) = InterleavedFrame::parse(received).ok()??;
                    self.backlog.take(used);
                    return Some(Inflow::Media(frame));
                }
                _ => match self.read_head()? {
                    Err(unreadable) => return Some(Inflow::Unreadable(unreadable)),
                    Ok(None) => return Some(Inflow::Response),
                    Ok(Some(request)) => match admit(&request) {
                        Ok(requester) => {
                            self.waiting = Some(Admitted {
                                request: Box::new(request),
                                requester,
                                body_len: core::mem::take(&mut self.unwanted),
                            });
                        }
                        Err(reply) => {
                            return Some(Inflow::Refused(Box::new(request), Box::new(reply)));
                        }
                    },
                },
            }
        }
    }

    /// Reads a head, `None` until it is whole. The body behind it is unwanted at first.
    fn read_head(&mut self) -> Option<Result<Option<Received>, Unreadable>> {
        let received = self.backlog.as_slice();
        let open = |status, why, head, version| {
            Some(Err(Unreadable {
                status,
                why,
                head,
                version,
                is_open: true,
            }))
        };
        let head_len = match head_end(received, self.scanned, self.max_head_bytes) {
            Ok(None) => {
                self.scanned = received.len();
                return None;
            }
            Err(_) => {
                let over = &received[..received.len().min(self.max_head_bytes)];
                let (status, why) = if over.iter().any(|b| matches!(b, b'\r' | b'\n')) {
                    (StatusCode::BadRequest, "the header block is too long")
                } else {
                    (
                        StatusCode::RequestURITooLong,
                        "the request line is too long",
                    )
                };
                return open(status, why, Head::default(), None);
            }
            Ok(Some(HeadEnd {
                canonical: Some(_), ..
            })) => {
                const WHY: &str = "a line does not end in CRLF";
                return open(StatusCode::BadRequest, WHY, Head::default(), None);
            }
            Ok(Some(HeadEnd { end, .. })) => end,
        };
        self.scanned = 0;
        let head = Head(String::from_utf8_lossy(&received[..head_len]).into_owned());
        let bad = |why, head, version| open(StatusCode::BadRequest, why, head, version);
        let version = start_line_version(head.start_line().as_bytes());
        let Some(version) = version else {
            return bad("not an RTSP request line", head, version);
        };
        if !head.is_well_formed() {
            return bad("a line that is not a header", head, Some(version));
        }
        let Some(body_len) = head.body_len() else {
            return bad("no usable Content-Length", head, Some(version));
        };
        let body_len = usize::try_from(body_len).unwrap_or(self.max_message_bytes);
        if head_len.saturating_add(body_len) > self.max_message_bytes {
            const WHY: &str = "the message body is too large";
            let status = StatusCode::RequestMessageBodyTooLarge;
            return open(status, WHY, head, Some(version));
        }
        self.backlog.take(head_len);
        self.unwanted = body_len;
        Some(read_request(head, version))
    }
}

/// The request a head is, `None` for the head of a response.
fn read_request(head: Head, version: StartVersion) -> Result<Option<Received>, Unreadable> {
    let line = head.start_line();
    let first = line.split(' ').next().unwrap_or_default();
    if StartVersion::parse_token(first.as_bytes()).is_some() {
        return Ok(None);
    }
    // Everything the engine reads from the head it reads itself, so the codec gets the request line
    // alone, with the one version it knows.
    let before_version = line.rfind(WHITE_SPACE).map_or("", |end| &line[..=end]);
    let message = format!("{before_version}{VERSION_2}{CRLF}{CRLF}");
    match parse_message(message.as_bytes()) {
        Ok((Message::Request(request), _)) if version.family() == Family::Rtsp2 => {
            Ok(Some(Received {
                head,
                method: Method::from_wire(request.method()),
                uri: request.request_uri().cloned(),
                body: Vec::new(),
            }))
        }
        _ => Err(Unreadable {
            status: StatusCode::BadRequest,
            why: "not an RTSP request line",
            head,
            version: Some(version),
            is_open: false,
        }),
    }
}
