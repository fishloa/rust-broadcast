//! What a client sent over one connection, cut into frames and messages.
//!
//! A server is stricter about the end of a message than the client engine is, because another reader
//! in front of it (a proxy, §15) may see the same bytes: two readers that find different ends let one
//! client's bytes pass for another's request. So a head with a line end other than CRLF (§5), a line
//! that is not a header, and a `Content-Length` that is repeated or not a plain number end the
//! connection. Any other fault is answered and the next message is read.
//!
//! Who sent a request is known from its head, so the body of one that is refused is never kept.

use core::ops::Range;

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
/// `Status-Code = 3DIGIT` (§20.2.2).
const STATUS_DIGITS: usize = 3;

/// A header block as received: a start line and header lines, CRLF at the end of each. Neither it nor
/// what holds it has a `Debug`, since it may hold credentials and a session identifier.
#[derive(Default)]
pub(in crate::v2) struct Head(String);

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
    /// The head that is `bytes`, whose lines end in CRLF.
    pub(in crate::v2) fn new(bytes: &[u8]) -> Self {
        Self(String::from_utf8_lossy(bytes).into_owned())
    }

    pub(super) fn len(&self) -> usize {
        self.0.len()
    }

    fn start_line(&self) -> &str {
        self.0.split_once(CRLF).map_or("", |(line, _)| line)
    }

    /// Whether the start line begins as that of a response does.
    fn is_of_response(&self) -> bool {
        self.response_version().is_some()
    }

    fn response_version(&self) -> Option<StartVersion> {
        let first = self.start_line().split(' ').next().unwrap_or_default();
        StartVersion::parse_token(first.as_bytes())
    }

    /// The status and the version, if this is the head of a response in RTSP 2.0 or 1.0.
    pub(super) fn status(&self) -> Option<(StatusCode, Family)> {
        let family = self.response_version()?.family();
        let code = self.start_line().split(' ').nth(1)?;
        let code = scan::number(code, STATUS_DIGITS)?;
        let status = StatusCode::from_code(u16::try_from(code).ok()?).ok()?;
        (family != Family::Other).then_some((status, family))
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
    pub(in crate::v2) fn values(&self, name: &str) -> impl Iterator<Item = &str> {
        self.fields()
            .filter(move |(field, _)| field.eq_ignore_ascii_case(name))
            .map(|(_, value)| value)
    }

    /// A continuation line that continues nothing is no header either.
    pub(in crate::v2) fn is_well_formed(&self) -> bool {
        self.lines().all(|line| {
            scan::halves(line, NAME_END)
                .is_some_and(|(name, _)| is_token(name.trim_end_matches(WHITE_SPACE)))
        })
    }

    /// `None` when there is no telling.
    pub(in crate::v2) fn body_len(&self) -> Option<u64> {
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
pub(super) struct Unreadable {
    pub(super) status: StatusCode,
    pub(super) why: &'static str,
    /// As much as there is of it.
    pub(super) head: Head,
    pub(super) version: Option<StartVersion>,
    /// Whether what follows may still be part of it.
    pub(super) is_open: bool,
}

pub(super) enum Inflow {
    Media(InterleavedFrame),
    /// A request the engine admits, and who sent it.
    Request(Box<Received>, Requester),
    /// One that it refuses for what the head says. Its body is not kept.
    Refused(Box<Received>, Box<Reply>),
    /// The head of an answer, whose body is not kept.
    Response(Head),
    Unreadable(Unreadable),
}

struct Admitted {
    request: Box<Received>,
    requester: Requester,
    body_len: usize,
}

enum Measured {
    /// Not whole yet.
    Unknown {
        scanned: usize,
        needed: usize,
    },
    /// There is no telling.
    Lost,
    /// Something that has to wait for its turn, of this length.
    Passed(usize),
    Answer(Head, usize),
}

/// How far the search for answers behind a full queue has come, from the front of the backlog.
#[derive(Default)]
struct Search {
    /// Where the next message begins. It may lie beyond what was received.
    at: usize,
    /// How much of it the search for the end of its head has covered.
    scanned: usize,
    /// How long it is, for an answer that is not whole yet.
    needed: usize,
    /// Nobody can tell where the next message begins. [`Inlet::next`] will say so in its turn.
    is_lost: bool,
}

pub(super) struct Inlet {
    backlog: Backlog,
    search: Search,
    /// Answers in the backlog that were given out.
    cuts: Vec<Range<usize>>,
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
            search: Search::default(),
            cuts: Vec::new(),
            scanned: 0,
            waiting: None,
            unwanted: 0,
            max_head_bytes: limits.max_head_bytes,
            max_message_bytes: limits.max_message_bytes,
        }
    }

    /// Drops what was used from the front.
    fn take(&mut self, count: usize) {
        self.backlog.take(count);
        self.search = match self.search.at.checked_sub(count) {
            Some(at) => Search {
                at,
                ..core::mem::take(&mut self.search)
            },
            None => Search::default(),
        };
    }

    /// The next answer among the requests that have to wait (§10.2: "any response messages can be
    /// processed immediately upon reception"). Everything else stays where it is, and the answer is
    /// taken out from between it.
    pub(super) fn answer_behind(&mut self) -> Option<Head> {
        // The body of a request that was refused by its head may still be there. One that is admitted is
        // whole before the queue can be full.
        self.search.at = self.search.at.max(self.unwanted);
        while !self.search.is_lost {
            let received = self.backlog.as_slice().get(self.search.at..);
            let rest = received.filter(|rest| !rest.is_empty() && rest.len() >= self.search.needed);
            let Some(rest) = rest else {
                break;
            };
            let from = self.search.at;
            let (answer, length) = match self.measure(rest) {
                Measured::Unknown { scanned, needed } => {
                    self.search.scanned = scanned;
                    self.search.needed = needed;
                    break;
                }
                Measured::Lost => {
                    self.search.is_lost = true;
                    break;
                }
                Measured::Passed(length) => (None, length),
                Measured::Answer(head, length) => (Some(head), length),
            };
            self.search = Search {
                at: from.saturating_add(length),
                ..Search::default()
            };
            if answer.is_some() {
                self.cuts.push(from..self.search.at);
                return answer;
            }
        }
        self.cut();
        None
    }

    /// Takes the answers that were found out of the backlog, all at once.
    fn cut(&mut self) {
        let length: usize = self.cuts.iter().map(ExactSizeIterator::len).sum();
        self.backlog.cut(&self.cuts);
        self.cuts.clear();
        self.search.at = self.search.at.saturating_sub(length);
    }

    /// How long the message is that `rest` begins with.
    fn measure(&self, rest: &[u8]) -> Measured {
        let unknown = |needed| Measured::Unknown { scanned: 0, needed };
        match rest.first() {
            Some(b'\r' | b'\n') => return Measured::Passed(1),
            Some(&MAGIC) => {
                return match InterleavedFrame::parse(rest) {
                    Ok(Some((_, used))) => Measured::Passed(used),
                    _ => unknown(0),
                };
            }
            _ => {}
        }
        let end = match head_end(rest, self.search.scanned, self.max_head_bytes) {
            Ok(None) => {
                return Measured::Unknown {
                    scanned: rest.len(),
                    needed: 0,
                };
            }
            Ok(Some(HeadEnd {
                end,
                canonical: None,
            })) => end,
            _ => return Measured::Lost,
        };
        let head = Head::new(&rest[..end]);
        let is_readable = start_line_version(head.start_line().as_bytes()).is_some();
        let body_len = head.body_len().and_then(|len| usize::try_from(len).ok());
        let Some(body_len) = body_len.filter(|_| is_readable && head.is_well_formed()) else {
            return Measured::Lost;
        };
        let length = end.saturating_add(body_len);
        if length > self.max_message_bytes {
            return Measured::Lost;
        }
        if !head.is_of_response() {
            return Measured::Passed(length);
        }
        if length > rest.len() {
            return unknown(length);
        }
        Measured::Answer(head, length)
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
        self.cut();
        loop {
            let dropped = self.unwanted.min(self.backlog.len());
            self.take(dropped);
            self.unwanted -= dropped;
            if self.unwanted > 0 {
                return None;
            }
            let is_whole = |waiting: &mut Admitted| self.backlog.len() >= waiting.body_len;
            if self.waiting.is_some() {
                let mut admitted = self.waiting.take_if(is_whole)?;
                admitted.request.body = self.backlog.as_slice()[..admitted.body_len].to_vec();
                self.take(admitted.body_len);
                return Some(Inflow::Request(admitted.request, admitted.requester));
            }
            let received = self.backlog.as_slice();
            match *received.first()? {
                b'\r' | b'\n' => {
                    let blank = received.iter().take_while(|b| matches!(b, b'\r' | b'\n'));
                    let blank = blank.count();
                    self.take(blank);
                }
                MAGIC => {
                    let (frame, used) = InterleavedFrame::parse(received).ok()??;
                    self.take(used);
                    return Some(Inflow::Media(frame));
                }
                _ => match self.read_head()? {
                    Err(unreadable) => return Some(Inflow::Unreadable(unreadable)),
                    Ok(Start::Response(head)) => return Some(Inflow::Response(head)),
                    Ok(Start::Request(request)) => match admit(&request) {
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
    fn read_head(&mut self) -> Option<Result<Start, Unreadable>> {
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
        let head = Head::new(&received[..head_len]);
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
        self.take(head_len);
        self.unwanted = body_len;
        Some(read_start(head, version))
    }
}

/// What a whole head begins.
enum Start {
    Request(Received),
    Response(Head),
}

/// What a head is that holds up.
fn read_start(head: Head, version: StartVersion) -> Result<Start, Unreadable> {
    if head.is_of_response() {
        return Ok(Start::Response(head));
    }
    let line = head.start_line();
    // Everything the engine reads from the head it reads itself, so the codec gets the request line
    // alone, with the one version it knows.
    let before_version = line.rfind(WHITE_SPACE).map_or("", |end| &line[..=end]);
    let message = format!("{before_version}{VERSION_2}{CRLF}{CRLF}");
    match parse_message(message.as_bytes()) {
        Ok((Message::Request(request), _)) if version.family() == Family::Rtsp2 => {
            Ok(Start::Request(Received {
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
