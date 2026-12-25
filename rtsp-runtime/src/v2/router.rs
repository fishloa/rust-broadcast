//! The accept router: one listening port for RTSP 1.0 and RTSP 2.0.
//!
//! RFC 7826 §4.1 gives the version of a message in the first line, and Appendix H says what a server
//! does with the other one: an RTSP 2.0 server that does not serve 1.0 answers a 1.0 request with
//! 505 (§17.5.6), "MUST NOT respond to an RTSP 1.0 request with an RTSP 2.0 response", and a server
//! that serves both answers in the version of the request. The router reads that first line before
//! `rtsp-types` does, because the codec accepts only `RTSP/1.0` and `RTSP/2.0` and has no way to
//! turn another version into an answer.
//!
//! One [`Router`] belongs to one connection. It owns no session: it says which engine the
//! connection belongs to and hands over the bytes.
//!
//! | The router says | The host |
//! |---|---|
//! | [`RouterEvent::Chosen`] | makes a [`ServerSession`](crate::ServerSession) for the connection, or calls [`Server::on_accept`](crate::v2::Server::on_accept) |
//! | [`RouterEvent::Rtsp1Request`] | gives the request to [`ServerSession::handle_request`](crate::ServerSession::handle_request) and writes the answer |
//! | [`RouterEvent::Rtsp1Frame`] | takes the interleaved frame of an RTSP 1.0 client |
//! | [`RouterEvent::Rtsp2Bytes`] | gives the bytes to [`Server::on_data`](crate::v2::Server::on_data) |
//!
//! A [`ServerSession`](crate::ServerSession) is one per connection and a [`Server`](crate::v2::Server)
//! is one for all, because RTSP 2.0 sessions outlive their connection (§10.2). So the host keeps one
//! router per connection, one session per RTSP 1.0 connection and one server.
//!
//! # What it does
//!
//! - The first request that is not refused fixes the version of the connection. A request in the
//!   other version after it is answered 505, in the version it came in, and read past: the
//!   connection stays open, so a client that probes can go on with the version it was told.
//! - A refused request is answered in the version it names: `RTSP/1.0` for a 1.x request, `RTSP/2.0`
//!   for a 2.x request, and the highest version served for any other major. The body names the
//!   versions served (§17.5.6).
//! - The major and the minor number are separate integers and leading zeros do not count (§4.1), so
//!   `RTSP/2.13` and `RTSP/02.0` are RTSP 2.0, `RTSP/1.1` is RTSP 1.0, and `RTSP/12.3` and `RTSP/3.0`
//!   are neither. A request line that does not say its version, a response as the first thing sent
//!   and any other text is answered 400 and ends the connection.
//! - Blank lines and `$` frames before the first request are passed over and given to the engine
//!   with the rest, unread bytes of the connection. Every byte of the connection that was not
//!   refused reaches the engine, however the input was split.
//! - Once RTSP 2.0 is chosen the router only forwards: [`Server`](crate::v2::Server) reads the rest,
//!   and answers a later 1.0 request with 505 by itself. For RTSP 1.0 the router cuts the stream
//!   into requests with the framer of the 1.0 server, and a 1.x request line is rewritten to
//!   `RTSP/1.0` first, which is the one version [`ServerSession`](crate::ServerSession) reads.
//!
//! # What bounds it
//!
//! The head is bounded by [`RtspLimits::max_head_bytes`] and a request by
//! [`RtspLimits::max_message_bytes`]. Until a request is accepted the connection has the caller's
//! silence timeout, counted from the start and again from each request it refused, never from a
//! byte received: a client that sends one byte at a time gets no longer. The router holds the clock
//! by value only, so the host calls [`Router::on_deadline`] at [`Router::next_deadline`].
//!
//! A host that has a connection for an attacker has a router for it as well: that is the
//! host's limit on connections that are not accepted yet. The events are not capped; read them
//! after every call and read the connection in pieces of a bounded size.

use core::time::Duration;

use broadcast_net::timeouts::Timeouts;
use std::collections::VecDeque;

use rtsp_types::headers;
use rtsp_types::{Message, Response, Version};

use crate::StatusCode;
use crate::framer::{Framer, Inbound, Side, Step};
use crate::framing::head_end;
use crate::inlet::Backlog;
use crate::interleaved::{InterleavedFrame, MAGIC};
use crate::lex::scan;
use crate::limits::RtspLimits;
use crate::start_version::{Family, StartVersion, start_line_version};
use broadcast_core::stage::Instant;

const TEXT_PLAIN: &str = "text/plain";
const CONTENT_LENGTH: &str = "Content-Length";
const CSEQ: &str = "CSeq";
const NAME_END: char = ':';
const CSEQ_DIGITS: usize = 10;
const LENGTH_DIGITS: usize = 19;
const LINE_ENDS: [u8; 2] = *b"\r\n";
const WHITE_SPACE: [u8; 2] = *b" \t";
const RTSP_1_LINE_END: &str = "RTSP/1.0";

/// A version of RTSP that a server may serve.
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum RtspVersion {
    /// RTSP 1.0 (RFC 2326).
    V1,
    /// RTSP 2.0 (RFC 7826).
    V2,
}

impl RtspVersion {
    /// The version as a start line writes it.
    #[must_use]
    pub const fn name(&self) -> &'static str {
        match self {
            Self::V1 => "RTSP/1.0",
            Self::V2 => "RTSP/2.0",
        }
    }

    const fn wire(self) -> Version {
        match self {
            Self::V1 => Version::V1_0,
            Self::V2 => Version::V2_0,
        }
    }
}

broadcast_core::impl_spec_display!(RtspVersion);

/// The versions a router lets through.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct AcceptVersions {
    v1: bool,
    v2: bool,
}

impl AcceptVersions {
    /// RTSP 1.0 and RTSP 2.0.
    #[must_use]
    pub const fn both() -> Self {
        Self { v1: true, v2: true }
    }

    /// One version.
    #[must_use]
    pub const fn only(version: RtspVersion) -> Self {
        match version {
            RtspVersion::V1 => Self {
                v1: true,
                v2: false,
            },
            RtspVersion::V2 => Self {
                v1: false,
                v2: true,
            },
        }
    }

    /// Whether `version` is served.
    #[must_use]
    pub const fn serves(&self, version: RtspVersion) -> bool {
        match version {
            RtspVersion::V1 => self.v1,
            RtspVersion::V2 => self.v2,
        }
    }

    /// The highest version served, which is what a request of an unknown major version is answered in.
    #[must_use]
    pub const fn highest(&self) -> RtspVersion {
        if self.v2 {
            RtspVersion::V2
        } else {
            RtspVersion::V1
        }
    }

    fn describe(&self) -> String {
        match (self.v1, self.v2) {
            (true, true) => format!("{} and {}", RtspVersion::V1, RtspVersion::V2),
            _ => self.highest().to_string(),
        }
    }
}

/// What a [`Router`] is built from.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct RouterConfig {
    accept: AcceptVersions,
    limits: RtspLimits,
    silence: Duration,
}

impl RouterConfig {
    /// A router that serves `accept`. `timeouts.handshake` is how long a connection may go without an
    /// accepted request, counted from its start and from each request that was refused; the caller's
    /// number.
    #[must_use]
    pub const fn new(accept: AcceptVersions, limits: RtspLimits, timeouts: Timeouts) -> Self {
        Self {
            accept,
            limits,
            silence: timeouts.handshake,
        }
    }

    /// The versions served.
    #[must_use]
    pub const fn accept(&self) -> AcceptVersions {
        self.accept
    }
}

/// Why a router ended a connection.
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Abandon {
    /// No request was accepted within the silence timeout.
    TimedOut,
    /// The first line was not a request line.
    NotARequest,
    /// More than the head cap arrived without a complete start line, or a head that was refused went
    /// past it.
    HeadTooLong,
    /// An RTSP 1.0 request could not be framed: it was too large or not an RTSP message.
    Unframeable,
    /// A refused request has no length that can be told, so there is no telling where the next one
    /// begins.
    UnknownLength,
}

impl Abandon {
    /// A short label.
    #[must_use]
    pub const fn name(&self) -> &'static str {
        match self {
            Self::TimedOut => "timed out",
            Self::NotARequest => "not a request",
            Self::HeadTooLong => "head too long",
            Self::Unframeable => "unframeable",
            Self::UnknownLength => "unknown length",
        }
    }
}

broadcast_core::impl_spec_display!(Abandon);

/// Something the host is to act on, in order.
#[non_exhaustive]
#[derive(Clone, PartialEq, Eq)]
pub enum RouterEvent {
    /// The version of the connection is fixed. Comes once, before any bytes for the engine.
    Chosen(RtspVersion),
    /// A whole RTSP 1.0 request for [`ServerSession::handle_request`](crate::ServerSession::handle_request).
    Rtsp1Request(Vec<u8>),
    /// An interleaved frame of an RTSP 1.0 client (RFC 2326 §10.12).
    Rtsp1Frame(InterleavedFrame),
    /// Bytes for [`Server::on_data`](crate::v2::Server::on_data), in order and without a gap.
    Rtsp2Bytes(Vec<u8>),
    /// A request was answered 505 and read past.
    #[non_exhaustive]
    Refused {
        /// The major number it named, saturating.
        major: u64,
        /// The minor number it named, saturating.
        minor: u64,
    },
    /// The router ended the connection: the host closes it after it has written what was polled.
    Abandoned(Abandon),
}

impl core::fmt::Debug for RouterEvent {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::Chosen(version) => f.debug_tuple("Chosen").field(version).finish(),
            Self::Rtsp1Request(bytes) => write!(f, "Rtsp1Request({} bytes)", bytes.len()),
            Self::Rtsp1Frame(frame) => write!(
                f,
                "Rtsp1Frame(channel {}, {} bytes)",
                frame.channel,
                frame.payload.len()
            ),
            Self::Rtsp2Bytes(bytes) => write!(f, "Rtsp2Bytes({} bytes)", bytes.len()),
            Self::Refused { major, minor } => f
                .debug_struct("Refused")
                .field("major", major)
                .field("minor", minor)
                .finish(),
            Self::Abandoned(why) => f.debug_tuple("Abandoned").field(why).finish(),
        }
    }
}

/// What the host does to the connection, in order.
#[non_exhaustive]
#[derive(Clone, PartialEq, Eq)]
pub enum RouterAction {
    /// Write these bytes, whole.
    Write(Vec<u8>),
    /// Close the connection, once what came before is written.
    Close,
}

impl core::fmt::Debug for RouterAction {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::Write(bytes) => write!(f, "Write({} bytes)", bytes.len()),
            Self::Close => f.write_str("Close"),
        }
    }
}

/// A call that cannot be made.
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum RouterError {
    /// The router ended the connection, or the host said that it ended.
    #[error("the connection of this router is closed")]
    Closed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Mode {
    Undecided,
    Chosen(RtspVersion),
    Closed,
}

/// A request that is refused and whose head is still arriving.
#[derive(Debug, Clone, Copy)]
struct Refusing {
    version: StartVersion,
    scanned: usize,
}

/// The router of one connection.
#[derive(Debug)]
pub struct Router {
    config: RouterConfig,
    mode: Mode,
    deadline: Option<Instant>,
    backlog: Backlog,
    framer: Framer,
    /// Bytes at the front of the backlog that are passed over and kept for the engine.
    passed: usize,
    /// How much of the line at `passed` the search for its end has covered.
    line_scanned: usize,
    /// The start line of the RTSP 1.0 request at the front has been written as `RTSP/1.0`.
    line_is_canonical: bool,
    refusing: Option<Refusing>,
    /// What is left of the body of a refused request.
    unwanted: u64,
    events: VecDeque<RouterEvent>,
    actions: VecDeque<RouterAction>,
}

enum Progress {
    More,
    Need,
}

enum Verdict {
    Accept(RtspVersion),
    Refuse(StartVersion),
    NotARequest,
}

impl Router {
    /// A router for a connection that started at `now`.
    #[must_use]
    pub fn new(config: RouterConfig, now: Instant) -> Self {
        let framer = Framer::new(Side::Server, &config.limits);
        Self {
            deadline: now.checked_add(config.silence),
            config,
            mode: Mode::Undecided,
            backlog: Backlog::default(),
            framer,
            passed: 0,
            line_scanned: 0,
            line_is_canonical: false,
            refusing: None,
            unwanted: 0,
            events: VecDeque::new(),
            actions: VecDeque::new(),
        }
    }

    /// The version of the connection, once an accepted request has fixed it.
    #[must_use]
    pub const fn version(&self) -> Option<RtspVersion> {
        match self.mode {
            Mode::Chosen(version) => Some(version),
            _ => None,
        }
    }

    /// Whether the connection is over for the router.
    #[must_use]
    pub const fn is_closed(&self) -> bool {
        matches!(self.mode, Mode::Closed)
    }

    /// Bytes the router has received and not passed on: a start line that is not complete yet, and
    /// what was passed over before it.
    #[must_use]
    pub fn buffered(&self) -> usize {
        self.backlog.len()
    }

    /// When the connection has waited long enough for an accepted request, `None` once one came.
    #[must_use]
    pub const fn next_deadline(&self) -> Option<Instant> {
        self.deadline
    }

    /// The host reached [`next_deadline`](Self::next_deadline). A deadline that has not passed does
    /// nothing, so a host that calls too early is safe.
    pub fn on_deadline(&mut self, now: Instant) {
        if self.deadline.is_some_and(|due| due <= now) && self.mode == Mode::Undecided {
            self.abandon(Abandon::TimedOut, None);
        }
    }

    /// The peer closed the connection.
    pub fn on_closed(&mut self) {
        self.mode = Mode::Closed;
        self.deadline = None;
        self.backlog = Backlog::default();
    }

    /// Bytes arrived, in a piece of any size. What they say is in [`next_event`](Self::next_event) and
    /// [`poll`](Self::poll).
    ///
    /// # Errors
    /// [`RouterError::Closed`] once the router has ended the connection.
    pub fn on_data(&mut self, data: &[u8], now: Instant) -> Result<(), RouterError> {
        if self.mode == Mode::Closed {
            return Err(RouterError::Closed);
        }
        self.backlog.push(data);
        self.run(now);
        Ok(())
    }

    /// The next thing to do to the connection.
    pub fn poll(&mut self) -> Option<RouterAction> {
        self.actions.pop_front()
    }

    /// The next thing the host is told.
    pub fn next_event(&mut self) -> Option<RouterEvent> {
        self.events.pop_front()
    }

    fn run(&mut self, now: Instant) {
        loop {
            let dropped = usize::try_from(self.unwanted)
                .unwrap_or(usize::MAX)
                .min(self.backlog.len());
            self.backlog.take(dropped);
            self.unwanted -= dropped as u64;
            if self.unwanted > 0 {
                return;
            }
            let progress = match self.mode {
                Mode::Closed => return,
                Mode::Chosen(RtspVersion::V2) => {
                    self.forward();
                    return;
                }
                Mode::Undecided | Mode::Chosen(RtspVersion::V1) => self.step(now),
            };
            if matches!(progress, Progress::Need) {
                return self.check_cap();
            }
        }
    }

    fn forward(&mut self) {
        let bytes = self.backlog.as_slice().to_vec();
        if bytes.is_empty() {
            return;
        }
        self.backlog.take(bytes.len());
        self.events.push_back(RouterEvent::Rtsp2Bytes(bytes));
    }

    fn check_cap(&mut self) {
        let waiting = self.backlog.len();
        if self.mode == Mode::Undecided
            && self.refusing.is_none()
            && waiting > self.config.limits.max_head_bytes
        {
            self.abandon(Abandon::HeadTooLong, Some(self.not_served_reply(None)));
        }
    }

    fn abandon(&mut self, why: Abandon, reply: Option<Vec<u8>>) {
        if let Some(reply) = reply {
            self.actions.push_back(RouterAction::Write(reply));
        }
        self.actions.push_back(RouterAction::Close);
        self.events.push_back(RouterEvent::Abandoned(why));
        self.mode = Mode::Closed;
        self.deadline = None;
        self.backlog = Backlog::default();
    }

    fn step(&mut self, now: Instant) -> Progress {
        if let Some(refusing) = self.refusing {
            return self.finish_refusal(refusing, now);
        }
        let rest = &self.backlog.as_slice()[self.passed..];
        let Some(&first) = rest.first() else {
            return Progress::Need;
        };
        if LINE_ENDS.contains(&first) || first == MAGIC {
            return self.skip_or_frame();
        }
        let Some(line_end) = self.line_end() else {
            return Progress::Need;
        };
        if self.mode == Mode::Undecided
            && self.passed + line_end > self.config.limits.max_head_bytes
        {
            self.abandon(Abandon::HeadTooLong, Some(self.not_served_reply(None)));
            return Progress::Need;
        }
        let line = &self.backlog.as_slice()[self.passed..self.passed + line_end];
        match self.judge(line) {
            Verdict::NotARequest => {
                let reply = self.bad_request_reply();
                self.abandon(Abandon::NotARequest, Some(reply));
                Progress::Need
            }
            Verdict::Refuse(version) => {
                self.backlog.take(self.passed);
                self.passed = 0;
                self.line_scanned = 0;
                self.refusing = Some(Refusing {
                    version,
                    scanned: 0,
                });
                Progress::More
            }
            Verdict::Accept(version) => self.accept(version),
        }
    }

    fn line_end(&mut self) -> Option<usize> {
        let rest = &self.backlog.as_slice()[self.passed..];
        let found = rest[self.line_scanned..]
            .iter()
            .position(|byte| LINE_ENDS.contains(byte));
        match found {
            Some(at) => Some(self.line_scanned + at),
            None => {
                self.line_scanned = rest.len();
                None
            }
        }
    }

    fn judge(&self, line: &[u8]) -> Verdict {
        let Some(version) = start_line_version(line) else {
            return Verdict::NotARequest;
        };
        if starts_with_version(line) {
            return Verdict::NotARequest;
        }
        let served = |version| self.config.accept.serves(version);
        match (version.family(), self.mode) {
            (Family::Rtsp1, _) if served(RtspVersion::V1) => Verdict::Accept(RtspVersion::V1),
            (Family::Rtsp2, Mode::Undecided) if served(RtspVersion::V2) => {
                Verdict::Accept(RtspVersion::V2)
            }
            _ => Verdict::Refuse(version),
        }
    }

    fn skip_or_frame(&mut self) -> Progress {
        let step = self.framer.step(&mut self.backlog, self.passed);
        match (step, self.mode) {
            (Ok(Step::Blank(len)), Mode::Undecided) => self.pass(len),
            (Ok(Step::Blank(len)), _) => self.backlog.take(len),
            (Ok(Step::Media { consumed, .. }), Mode::Undecided) => self.pass(consumed),
            (Ok(Step::Media { frame, consumed }), _) => {
                self.backlog.take(consumed);
                self.events.push_back(RouterEvent::Rtsp1Frame(frame));
            }
            (Ok(Step::Need), _) => return Progress::Need,
            _ => {
                let reply = self.bad_request_reply();
                self.abandon(Abandon::Unframeable, Some(reply));
                return Progress::Need;
            }
        }
        Progress::More
    }

    fn pass(&mut self, len: usize) {
        self.passed += len;
        self.line_scanned = 0;
    }

    fn accept(&mut self, version: RtspVersion) -> Progress {
        match version {
            RtspVersion::V2 => {
                self.mode = Mode::Chosen(RtspVersion::V2);
                self.deadline = None;
                self.passed = 0;
                self.events.push_back(RouterEvent::Chosen(RtspVersion::V2));
                Progress::More
            }
            RtspVersion::V1 => {
                if self.mode == Mode::Undecided {
                    self.mode = Mode::Chosen(RtspVersion::V1);
                    self.deadline = None;
                    self.passed = 0;
                    self.line_scanned = 0;
                    self.events.push_back(RouterEvent::Chosen(RtspVersion::V1));
                    return Progress::More;
                }
                self.cut_request()
            }
        }
    }

    fn cut_request(&mut self) -> Progress {
        if !self.line_is_canonical {
            self.canonical_line();
            self.line_is_canonical = true;
            self.line_scanned = 0;
        }
        match self.framer.step(&mut self.backlog, 0) {
            Ok(Step::Need) => Progress::Need,
            Ok(Step::Message { consumed, .. }) => {
                let request = self.backlog.as_slice()[..consumed].to_vec();
                self.backlog.take(consumed);
                self.line_is_canonical = false;
                self.line_scanned = 0;
                self.events.push_back(RouterEvent::Rtsp1Request(request));
                Progress::More
            }
            _ => {
                let reply = self.bad_request_reply();
                self.abandon(Abandon::Unframeable, Some(reply));
                Progress::Need
            }
        }
    }

    fn canonical_line(&mut self) {
        let rest = self.backlog.as_slice();
        let end = rest
            .iter()
            .position(|byte| LINE_ENDS.contains(byte))
            .unwrap_or(rest.len());
        let line = &rest[..end];
        let before = line
            .iter()
            .rposition(|byte| WHITE_SPACE.contains(byte))
            .map_or(0, |at| at + 1);
        if &line[before..] == RTSP_1_LINE_END.as_bytes() {
            return;
        }
        let mut canonical = line[..before].to_vec();
        canonical.extend_from_slice(RTSP_1_LINE_END.as_bytes());
        self.backlog.rewrite_head(0, end, canonical);
    }

    fn finish_refusal(&mut self, refusing: Refusing, now: Instant) -> Progress {
        let rest = self.backlog.as_slice();
        let max_head = self.config.limits.max_head_bytes;
        let head = match head_end(rest, refusing.scanned, max_head) {
            Ok(Some(head)) => head,
            Ok(None) => {
                self.refusing = Some(Refusing {
                    scanned: rest.len(),
                    ..refusing
                });
                return Progress::Need;
            }
            Err(_) => {
                let reply = self.refusal_reply(refusing.version, None);
                self.abandon(Abandon::HeadTooLong, Some(reply));
                return Progress::Need;
            }
        };
        let text = String::from_utf8_lossy(&rest[..head.end]).into_owned();
        let fields = HeadFields::read(&text);
        let reply = self.refusal_reply(refusing.version, fields.cseq);
        self.actions.push_back(RouterAction::Write(reply));
        self.events.push_back(RouterEvent::Refused {
            major: refusing.version.major(),
            minor: refusing.version.minor(),
        });
        self.backlog.take(head.end);
        self.refusing = None;
        self.line_scanned = 0;
        self.line_is_canonical = false;
        let Some(body) = fields.body_len else {
            self.abandon(Abandon::UnknownLength, None);
            return Progress::Need;
        };
        self.unwanted = body;
        if self.mode == Mode::Undecided {
            self.deadline = now.checked_add(self.config.silence);
        }
        Progress::More
    }

    fn reply_version(&self, requested: Option<Family>) -> RtspVersion {
        match requested {
            Some(Family::Rtsp1) => RtspVersion::V1,
            Some(Family::Rtsp2) => RtspVersion::V2,
            _ => self.config.accept.highest(),
        }
    }

    fn refusal_reply(&self, requested: StartVersion, cseq: Option<u32>) -> Vec<u8> {
        let version = self.reply_version(Some(requested.family()));
        let mut why = format!("This server speaks {}.", self.config.accept.describe());
        if let Mode::Chosen(fixed) = self.mode {
            why.push_str(&format!(" This connection speaks {fixed}."));
        }
        write_status(version, StatusCode::RTSPVersionNotSupported, cseq, &why)
    }

    fn not_served_reply(&self, cseq: Option<u32>) -> Vec<u8> {
        let version = self.reply_version(None);
        write_status(
            version,
            StatusCode::BadRequest,
            cseq,
            "The start line is too long.",
        )
    }

    fn bad_request_reply(&self) -> Vec<u8> {
        let version = match self.mode {
            Mode::Chosen(fixed) => fixed,
            _ => self.config.accept.highest(),
        };
        write_status(
            version,
            StatusCode::BadRequest,
            None,
            "Not an RTSP request.",
        )
    }
}

fn starts_with_version(line: &[u8]) -> bool {
    let first = line
        .split(|byte| WHITE_SPACE.contains(byte))
        .find(|token| !token.is_empty());
    first.is_some_and(|token| StartVersion::parse_token(token).is_some())
}

fn write_status(version: RtspVersion, status: StatusCode, cseq: Option<u32>, why: &str) -> Vec<u8> {
    let mut response = Response::builder(version.wire(), status.to_wire());
    if let Some(cseq) = cseq {
        response = response.header(headers::CSEQ, cseq.to_string());
    }
    response = response.header(headers::CONTENT_TYPE, TEXT_PLAIN);
    let body = format!("{why}\r\n").into_bytes();
    let mut bytes = Vec::new();
    // Writing to a `Vec` cannot fail, and a message that cannot be written is not sent.
    match Message::from(response.build(body)).write(&mut bytes) {
        Ok(()) => bytes,
        Err(_) => Vec::new(),
    }
}

/// What the head of a refused request says that the router needs.
struct HeadFields {
    cseq: Option<u32>,
    /// `None` when there is no telling where the request ends.
    body_len: Option<u64>,
}

impl HeadFields {
    fn read(head: &str) -> Self {
        let mut lengths = Vec::new();
        let mut cseq = None;
        for line in head.split(['\r', '\n']).skip(1) {
            let Some((name, value)) = scan::halves(line, NAME_END) else {
                continue;
            };
            let (name, value) = (
                name.trim_end_matches([' ', '\t']),
                value.trim_matches([' ', '\t']),
            );
            if name.eq_ignore_ascii_case(CONTENT_LENGTH) {
                lengths.push(scan::number(value, LENGTH_DIGITS));
            } else if name.eq_ignore_ascii_case(CSEQ) {
                cseq = scan::number(value, CSEQ_DIGITS).and_then(|n| u32::try_from(n).ok());
            }
        }
        let body_len = match lengths.as_slice() {
            [] => Some(0),
            [one] => *one,
            _ => None,
        };
        Self { cseq, body_len }
    }
}
