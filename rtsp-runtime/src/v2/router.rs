//! The accept router: one listening port for RTSP 1.0 and RTSP 2.0.
//!
//! RFC 7826 §4.1 gives the version of a message in the first line, and Appendix H says what a server
//! does with the other one: an RTSP 2.0 server that does not serve 1.0 answers a 1.0 request with
//! 505 (§17.5.6), must not answer an RTSP 1.0 request with an RTSP 2.0 response, and a server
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
//! - A refusal, 505 or 400, is in the version the request names: `RTSP/1.0` for a 1.x request,
//!   `RTSP/2.0` for a 2.x request, and the highest version served for any other major. That holds for
//!   a line that is no request line but still shows a version, such as `OPTIONS RTSP/1.0`. Where none
//!   can be told, because the line has none or its end never came within the head cap, the answer is
//!   `RTSP/1.0`: a request in 1.0 must never be answered in 2.0, and nothing forbids the reverse. The
//!   body of a 505 names the versions served (§17.5.6).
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
//! A line and a head are bounded by [`RtspLimits::max_head_bytes`] and a request by
//! [`RtspLimits::max_message_bytes`], for the whole life of an RTSP 1.0 connection. Until a request is
//! accepted the connection has the caller's silence timeout, counted from the start and again from
//! each request it refused, never from a byte received: a client that sends one byte at a time gets no
//! longer. The refusals of one connection are bounded by the caller too, so it cannot go on like that.
//! The router holds the clock by value only, so the host calls [`Router::on_deadline`] at
//! [`Router::next_deadline`].
//!
//! **Once a version is chosen, time is the host's.** The router has no deadline then, because an
//! RTSP 1.0 client may be silent for as long as its session lives, and how long that is only the
//! session and the host know. The host ends a connection that is silent for too long, and one that
//! began a request and does not finish it: [`Router::is_in_a_request`] tells the two apart. The
//! [`Server`](crate::v2::Server) has its own deadlines for RTSP 2.0.
//!
//! A host that has a connection for an attacker has a router for it as well: that is the
//! host's limit on connections that are not accepted yet. The events are not capped; read them
//! after every call and read the connection in pieces of a bounded size.

use core::time::Duration;

use std::collections::VecDeque;

use rtsp_types::headers;
use rtsp_types::{Message, Response, Version};

use crate::StatusCode;
use crate::client::RequestBytes;
use crate::framer::{Framer, Inbound, Side, Step};
use crate::framing::head_end;
use crate::inlet::Backlog;
use crate::interleaved::{InterleavedFrame, MAGIC};
use crate::limits::RtspLimits;
use crate::start_version::{
    Family, StartVersion, shown_family, start_line_version, with_codec_version,
};
use crate::v2::CSeq;
use crate::v2::server::RequestHead;
use broadcast_core::stage::Instant;

const TEXT_PLAIN: &str = "text/plain";
const NOT_A_REQUEST: &str = "Not an RTSP request.";
const CSEQ: &str = "CSeq";
const LINE_ENDS: [u8; 2] = *b"\r\n";
const WHITE_SPACE: [u8; 2] = *b" \t";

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
}

impl RouterConfig {
    /// A router that serves `accept`, within `limits`.
    #[must_use]
    pub const fn new(accept: AcceptVersions, limits: RtspLimits) -> Self {
        Self { accept, limits }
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
    /// A start line, with what was passed over before it, or the head of a refused request is longer
    /// than the head cap.
    HeadTooLong,
    /// An RTSP 1.0 request could not be framed: it was too large or not an RTSP message.
    Unframeable,
    /// A refused request has no length that can be told, so there is no telling where the next one
    /// begins.
    UnknownLength,
    /// More requests were refused than the caller allows one connection.
    TooManyRefusals,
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
            Self::TooManyRefusals => "too many refusals",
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

/// What the host does to the connection, in order: [`broadcast_net::connection::Action`] with
/// [`RequestBytes`] as its bytes, as [`crate::v2::Action`], [`ProbeAction`](crate::v2::ProbeAction)
/// and [`ServerAction`](crate::v2::ServerAction) do, so one host loop fits them all. `Debug` prints
/// only their number.
pub type RouterAction = broadcast_net::connection::Action<crate::RequestBytes>;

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
    silence: Duration,
    refusals_left: u32,
    mode: Mode,
    deadline: Option<Instant>,
    backlog: Backlog,
    framer: Framer,
    /// Bytes at the front of the backlog that are passed over and kept for the engine.
    passed: usize,
    /// How much of the line at `passed` the search for its end has covered.
    line_scanned: usize,
    /// The start line of the RTSP 1.0 request at the front was judged and says `RTSP/1.0`; what is
    /// missing is the rest of the request.
    is_cutting: bool,
    refusing: Option<Refusing>,
    /// What is left of the body of a refused request.
    unwanted: u64,
    events: VecDeque<RouterEvent>,
    actions: VecDeque<RouterAction>,
    /// Bytes of start lines looked at.
    #[cfg(test)]
    examined: usize,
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
    /// A router for a connection that started at `now`. Both bounds are the caller's.
    ///
    /// `silence` is how long the connection may go without an accepted request, counted from its start
    /// and from each request that was refused. `max_refusals` is how many refused requests it
    /// survives: the next one is answered and ends it. With 0 the first ends it; a client that probes
    /// and then goes on in the other version needs 1.
    #[must_use]
    pub fn new(config: RouterConfig, silence: Duration, max_refusals: u32, now: Instant) -> Self {
        let framer = Framer::new(Side::Server, &config.limits);
        Self {
            deadline: now.checked_add(silence),
            silence,
            refusals_left: max_refusals,
            config,
            mode: Mode::Undecided,
            backlog: Backlog::default(),
            framer,
            passed: 0,
            line_scanned: 0,
            is_cutting: false,
            refusing: None,
            unwanted: 0,
            events: VecDeque::new(),
            actions: VecDeque::new(),
            #[cfg(test)]
            examined: 0,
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

    /// Whether a request of an RTSP 1.0 or undecided connection has begun and not ended. A host that
    /// ends connections which never finish one looks here; bytes for [`Server`](crate::v2::Server) are
    /// passed on at once and never count.
    #[must_use]
    pub fn is_in_a_request(&self) -> bool {
        self.backlog.len() > self.passed || self.unwanted > 0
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

    /// The connection ended: a read of zero bytes, or an error.
    pub fn on_closed(&mut self, _now: Instant) {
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
    pub fn poll(&mut self, _now: Instant) -> Option<RouterAction> {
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
            self.line_too_long();
        }
    }

    fn abandon(&mut self, why: Abandon, reply: Option<Vec<u8>>) {
        if let Some(reply) = reply {
            self.actions
                .push_back(RouterAction::Send(RequestBytes::new(reply)));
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
        if self.is_cutting {
            return self.cut_request();
        }
        let rest = &self.backlog.as_slice()[self.passed..];
        let Some(&first) = rest.first() else {
            return Progress::Need;
        };
        if LINE_ENDS.contains(&first) || first == MAGIC {
            return self.skip_or_frame();
        }
        let line_end = self.line_end();
        let line_len = line_end.unwrap_or(self.backlog.len() - self.passed);
        if self.passed + line_len > self.config.limits.max_head_bytes {
            self.line_too_long();
            return Progress::Need;
        }
        let Some(line_end) = line_end else {
            return Progress::Need;
        };
        #[cfg(test)]
        {
            self.examined += line_end;
        }
        let line = &self.backlog.as_slice()[self.passed..self.passed + line_end];
        match self.judge(line) {
            Verdict::NotARequest => {
                let shown = shown_family(line, true);
                let reply = self.bad_request_reply(shown, NOT_A_REQUEST);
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
        #[cfg(test)]
        {
            self.examined += found.unwrap_or(rest.len() - self.line_scanned);
        }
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
                let reply = self.bad_request_reply(Some(Family::Rtsp1), NOT_A_REQUEST);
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
        if !self.is_cutting {
            self.canonical_line();
            self.is_cutting = true;
            self.line_scanned = 0;
        }
        match self.framer.step(&mut self.backlog, 0) {
            Ok(Step::Need) => Progress::Need,
            Ok(Step::Message { consumed, .. }) => {
                let request = self.backlog.as_slice()[..consumed].to_vec();
                self.backlog.take(consumed);
                self.is_cutting = false;
                self.events.push_back(RouterEvent::Rtsp1Request(request));
                Progress::More
            }
            _ => {
                let reply = self.bad_request_reply(Some(Family::Rtsp1), NOT_A_REQUEST);
                self.abandon(Abandon::Unframeable, Some(reply));
                Progress::Need
            }
        }
    }

    fn canonical_line(&mut self) {
        let rest = self.backlog.as_slice();
        let end = rest.iter().position(|byte| LINE_ENDS.contains(byte));
        let end = end.unwrap_or(rest.len());
        if let Some(canonical) = with_codec_version(&rest[..end], false) {
            self.backlog.rewrite_head(0, end, canonical);
        }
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
        let text = head.canonical.as_deref().unwrap_or(&rest[..head.end]);
        let request = RequestHead::new(text);
        let cseq = request.values(CSEQ).last();
        let cseq = cseq.and_then(|value| CSeq::from_digits(value).ok());
        let reply = self.refusal_reply(refusing.version, cseq);
        self.actions
            .push_back(RouterAction::Send(RequestBytes::new(reply)));
        self.events.push_back(RouterEvent::Refused {
            major: refusing.version.major(),
            minor: refusing.version.minor(),
        });
        self.backlog.take(head.end);
        self.refusing = None;
        let Some(body) = request.body_len().filter(|_| request.is_well_formed()) else {
            self.abandon(Abandon::UnknownLength, None);
            return Progress::Need;
        };
        let Some(refusals_left) = self.refusals_left.checked_sub(1) else {
            self.abandon(Abandon::TooManyRefusals, None);
            return Progress::Need;
        };
        self.refusals_left = refusals_left;
        self.unwanted = body;
        if self.mode == Mode::Undecided {
            self.deadline = now.checked_add(self.silence);
        }
        Progress::More
    }

    /// Ends the connection for a line over the head cap. Its version counts if it is within the cap,
    /// so that the answer does not depend on how much of the line was received.
    fn line_too_long(&mut self) {
        let max_head = self.config.limits.max_head_bytes;
        let within_cap = &self.backlog.as_slice()[..max_head.min(self.backlog.len())];
        let line = within_cap.get(self.passed..).unwrap_or_default();
        let shown = shown_family(line, false).filter(|_| line.first() != Some(&MAGIC));
        let reply = self.bad_request_reply(shown, "The start line is too long.");
        self.abandon(Abandon::HeadTooLong, Some(reply));
    }

    /// The version of an answer to a request that shows `requested`. RTSP 1.0 when nothing does: a
    /// request in 1.0 must not be answered in 2.0 (RFC 7826 Appendix H).
    fn reply_version(&self, requested: Option<Family>) -> RtspVersion {
        match requested {
            Some(Family::Rtsp1) | None => RtspVersion::V1,
            Some(Family::Rtsp2) => RtspVersion::V2,
            Some(Family::Other) => self.config.accept.highest(),
        }
    }

    fn refusal_reply(&self, requested: StartVersion, cseq: Option<CSeq>) -> Vec<u8> {
        let version = self.reply_version(Some(requested.family()));
        let mut why = format!("This server speaks {}.", self.config.accept.describe());
        if let Mode::Chosen(fixed) = self.mode {
            why.push_str(&format!(" This connection speaks {fixed}."));
        }
        write_status(version, StatusCode::RTSPVersionNotSupported, cseq, &why)
    }

    fn bad_request_reply(&self, requested: Option<Family>, why: &str) -> Vec<u8> {
        let version = self.reply_version(requested);
        write_status(version, StatusCode::BadRequest, None, why)
    }
}

fn starts_with_version(line: &[u8]) -> bool {
    let first = line
        .split(|byte| WHITE_SPACE.contains(byte))
        .find(|token| !token.is_empty());
    first.is_some_and(|token| StartVersion::parse_token(token).is_some())
}

fn write_status(
    version: RtspVersion,
    status: StatusCode,
    cseq: Option<CSeq>,
    why: &str,
) -> Vec<u8> {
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

impl broadcast_net::connection::Connection for Router {
    type Event = RouterEvent;
    type Bytes = RequestBytes;

    fn on_data(&mut self, data: &[u8], now: Instant) {
        let _ = Router::on_data(self, data, now);
    }

    fn on_closed(&mut self, now: Instant) {
        Router::on_closed(self, now);
    }

    fn on_deadline(&mut self, now: Instant) {
        Router::on_deadline(self, now);
    }

    fn poll(&mut self, now: Instant) -> Option<RouterAction> {
        Router::poll(self, now)
    }

    fn next_event(&mut self) -> Option<RouterEvent> {
        Router::next_event(self)
    }

    fn next_deadline(&self) -> Option<Instant> {
        Router::next_deadline(self)
    }

    fn queued(&self) -> usize {
        self.actions
            .iter()
            .map(|action| match action {
                broadcast_net::connection::Action::Send(bytes) => bytes.len(),
                _ => 0,
            })
            .sum()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FIRST: &[u8] = b"OPTIONS * RTSP/1.0\r\nCSeq: 1\r\n\r\n";

    fn router(limits: RtspLimits) -> Router {
        let config = RouterConfig::new(AcceptVersions::both(), limits);
        let mut router = Router::new(config, Duration::from_secs(1), 1, Instant::from_millis(0));
        feed(&mut router, FIRST, FIRST.len());
        router.examined = 0;
        router.framer.head_scans = 0;
        router.framer.parse_calls = 0;
        router
    }

    fn feed(router: &mut Router, wire: &[u8], piece: usize) {
        for bytes in wire.chunks(piece) {
            router
                .on_data(bytes, Instant::from_millis(0))
                .expect("an open connection");
        }
    }

    #[test]
    fn a_body_that_arrives_a_byte_at_a_time_looks_at_its_head_once() {
        const BODY: usize = 20_000;
        for (uri, version) in [(10, "1.0"), (10_000, "1.0"), (10_000, "1.7")] {
            let uri = "a".repeat(uri);
            let line = format!("SET_PARAMETER rtsp://h/{uri} RTSP/{version}");
            let head = format!("{line}\r\nCSeq: 2\r\nContent-Length: {BODY}\r\n\r\n");
            let mut router = router(crate::test_support::limits());
            feed(&mut router, head.as_bytes(), 1);
            let (examined, head_scans) = (router.examined, router.framer.head_scans);
            assert!(
                examined <= 2 * line.len() + 1,
                "{examined} bytes examined for a line of {}",
                line.len()
            );
            assert!(head_scans <= head.len() - line.len() + 1, "{head_scans}");
            feed(&mut router, &vec![b'x'; BODY], 1);
            assert_eq!(router.examined, examined, "the body costs no line scan");
            assert_eq!(router.framer.head_scans, head_scans + 1);
            assert_eq!(router.framer.parse_calls, 2);
            assert!(!router.is_in_a_request());
        }
    }

    #[test]
    fn a_line_that_arrives_a_byte_at_a_time_is_examined_once() {
        const LINE: usize = 50_000;
        let mut router = router(crate::test_support::limits().with_max_head_bytes(LINE + 1));
        feed(&mut router, &vec![b'x'; LINE], 1);
        assert_eq!(router.examined, LINE);
    }
}
