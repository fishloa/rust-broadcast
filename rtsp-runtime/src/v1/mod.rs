//! The RTSP 1.0 engines on the engine contract of `broadcast_net::connection`.
//!
//! [`Client`] and [`Server`] own the crate's present [`crate::ClientSession`] and
//! [`crate::ServerSession`] and drive them, so no request, response, timer or keep-alive is
//! written twice. A command (`describe`, `setup`, `play`, ...) takes the clock last, queues its
//! bytes for [`Connection::poll`](broadcast_net::connection::Connection::poll) and returns
//! [`EngineError`] only for a mistake of the caller. What the peer does is
//! [`ClientEvent::Disconnected`] / [`ServerEvent::Disconnected`], by [`Disconnect`], the last
//! event of the connection, followed by [`Action::Close`].
//!
//! | The host | calls |
//! |---|---|
//! | connected | [`Client::on_connected`], [`Server::on_connected`] |
//! | received bytes, in pieces of any size | [`Connection::on_data`](broadcast_net::connection::Connection::on_data) |
//! | the connection ended | [`Connection::on_closed`](broadcast_net::connection::Connection::on_closed) |
//! | reached [`Connection::next_deadline`](broadcast_net::connection::Connection::next_deadline) | [`Connection::on_deadline`](broadcast_net::connection::Connection::on_deadline) |
//! | after any of these | [`Connection::poll`](broadcast_net::connection::Connection::poll) until `None`, then [`Connection::next_event`](broadcast_net::connection::Connection::next_event) likewise |
//!
//! The names follow the RTSP 2.0 client of `v2`: `on_connected`, `describe`, `setup`, `play`,
//! `pause`, `teardown`, `options`, `announce`, `record`, `send_frame`, and
//! `Event::{Response, Media, Damage, Disconnected}` (here [`ClientEvent`]).
//!
//! # What the engine does by itself
//!
//! - **Keep-alives**: [`ClientSession::next_deadline`](crate::ClientSession::next_deadline) and [`ClientSession::on_deadline`](crate::ClientSession::on_deadline), the
//!   half-timeout interval of RFC 2326 §12.37, with the method the server advertised
//!   (§12.28). The bytes the session builds are queued for the next `poll`.
//! - **The 401 retry**: [`ClientEvent::AuthRetry`](crate::ClientEvent::AuthRetry) is followed in [`Connection::on_data`](broadcast_net::connection::Connection::on_data), with the
//!   bytes it carries queued under the same [`RequestId`] as the request the server answered
//!   with `401`.
//! - **The session timeout**: the server drops a session after the `Session` `timeout` without
//!   a sign of life (RFC 2326 §12.37; 60 s when the answer named none). When no answer came to
//!   a keep-alive or request for that long the session is gone:
//!   [`Disconnect::SessionTimeout`].
//! - **Answers to the server's own requests** ([`ClientEvent::ServerRequest`](crate::ClientEvent::ServerRequest)): the session
//!   builds the answer; the bytes are queued and the host is told.
//!
//! # Timers
//!
//! Every timeout is [`Timings`], built from a [`Profile`].
//!
//! - `idle` (client): time without a complete message or frame while the host awaits one: an
//!   answer to a request it made, or a frame while the session plays, and any read it awaits
//!   in the ready state (armed in [`Connection::poll`](broadcast_net::connection::Connection::poll)).
//!   A recording client awaits nothing and is not armed, and time with nothing awaited does
//!   not count. It ends the connection with [`Disconnect::Timeout`] `"read"`.
//! - `idle` (server): the longest wait for a frame from a client that has no session yet.
//! - `handshake` (server): the first complete request must arrive inside it, as
//!   `Timeouts::handshake` of `AsyncRtspServer::next_request`. It ends the connection with
//!   [`Disconnect::Timeout`] `"handshake"`.
//! - `session_timeout` (client): the session timeout the server named (60 s per RFC 2326 §12.37
//!   when none), from the last answer; its half is the keep-alive interval (§10.6). No answer
//!   to a keep-alive or request for that long ends the connection with
//!   [`Disconnect::SessionTimeout`]. `Duration::ZERO` turns it and the keep-alive off.
//! - `session_timeout` (server): the session timeout it advertises
//!   ([`RtspServerConfig::session_timeout`](crate::RtspServerConfig::session_timeout)): with a
//!   session, no request for that long ends the connection with [`Disconnect::SessionTimeout`].
//!
//! A `Duration::ZERO` turns a timer off: it never fires; `idle` and `session_timeout` are
//! independent.
//!
//! # The end of a connection
//!
//! The end is one event, `Disconnected(Disconnect)`, the last event of the connection, and
//! then [`Action::Close`] once the host has read it.
//! After the end no input is taken as new work: [`Connection::on_data`](broadcast_net::connection::Connection::on_data)
//! is `Ok` and ignored until `Action::Close` is taken, and `Err` after that.
//! [`Connection::on_closed`](broadcast_net::connection::Connection::on_closed) says the host
//! closed the connection itself: nothing is sent or closed afterwards, and the events still
//! wait to be read.

mod client;
mod server;

pub use client::Client;
pub use server::Server;

use core::time::Duration;

use broadcast_core::Profile;
use broadcast_core::damage::Damage;
use broadcast_core::stage::Instant;
use broadcast_net::connection::Action;

use crate::error::Error;

/// Every profile: 30 s, the `Timeouts::read_idle` the async adapter used in its examples.
const TIMINGS_IDLE: Duration = Duration::from_secs(30);

/// Every profile: 10 s, the `Timeouts::handshake` the async adapter used in its examples.
const TIMINGS_HANDSHAKE: Duration = Duration::from_secs(10);

/// Every profile: 60 s, RFC 2326 §12.37's session timeout when the server named none.
const TIMINGS_SESSION_TIMEOUT: Duration = Duration::from_secs(60);

/// Every profile: 16 MiB, the `Timeouts` default of the async adapter's examples for one write
/// wait; the engine never waits on a write, so this only bounds what a peer can make it hold.
const BOUNDS_MAX_QUEUED_BYTES: usize = 16 << 20;

/// RFC 2326 §12.37: the `Session` timeout when the server names none.
pub(crate) const DEFAULT_SESSION_TIMEOUT: Duration = Duration::from_secs(60);

/// A request the caller made, for as long as the [`Client`] lives. A request sent again after a
/// `401` keeps its id.
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct RequestId {
    number: u64,
}

impl RequestId {
    /// The number, counted from 0.
    #[must_use]
    pub const fn get(self) -> u64 {
        self.number
    }
}

impl core::fmt::Display for RequestId {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        write!(f, "{}", self.number)
    }
}

/// Why one RTSP connection ended. The last event of a connection is `Disconnected` with one of
/// these.
#[non_exhaustive]
#[derive(Debug)]
pub enum Disconnect {
    /// The host said the connection is closed ([`Connection::on_closed`](broadcast_net::connection::Connection::on_closed)).
    Closed,
    /// The peer broke the protocol: the session's own error.
    Protocol(Error),
    /// The peer said nothing for too long.
    Timeout {
        /// What the time was for: `"read"` or `"handshake"`.
        what: &'static str,
    },
    /// The server's session timed out: no answer came to a keep-alive or request within the
    /// session timeout (RFC 2326 §12.37), or the server's own session timeout passed without
    /// a request.
    SessionTimeout,
    /// A damage report the configuration's policy says ends the session.
    Damage(Box<Damage>),
}

impl Disconnect {
    /// A short label of the reason.
    #[must_use]
    pub fn name(&self) -> &'static str {
        match self {
            Self::Closed => "closed",
            Self::Protocol(_) => "protocol",
            Self::Timeout { .. } => "timeout",
            Self::SessionTimeout => "session timeout",
            Self::Damage(_) => "damage",
        }
    }
}

broadcast_core::impl_spec_display!(Disconnect);

/// The caller's bounds of one engine, on top of the session's own [`RtspLimits`](crate::RtspLimits).
///
/// No `Default`: start from [`Bounds::for_profile`] and replace a field with its `with_*`
/// setter.
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Bounds {
    /// Most bytes the engine queues and the host has not polled yet before a command that
    /// sends bytes is [`EngineError::QueueFull`]; protocol answers still go out.
    pub max_queued_bytes: usize,
}

impl Bounds {
    /// The [`Profile`] preset: every field is a documented constant of this module, replaceable
    /// through its `with_*` setter.
    #[must_use]
    pub const fn for_profile(_profile: Profile) -> Self {
        Self {
            max_queued_bytes: BOUNDS_MAX_QUEUED_BYTES,
        }
    }

    /// Replace [`Self::max_queued_bytes`].
    #[must_use]
    pub const fn with_max_queued_bytes(mut self, max_queued_bytes: usize) -> Self {
        self.max_queued_bytes = max_queued_bytes;
        self
    }
}

/// The caller's timers of one engine.
///
/// No `Default`: start from [`Timings::for_profile`] and replace a field with its `with_*`
/// setter. A `Duration::ZERO` turns a timer off: it never fires. `idle` and `session_timeout`
/// are independent: one off does not switch the other off.
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Timings {
    /// Time without a complete message or frame while the peer owes one: an answer to a host
    /// request, or a frame while the session plays. Was `Timeouts::read_idle` of the async
    /// adapter.
    pub idle: Duration,
    /// The server's first complete request must arrive inside this, as `Timeouts::handshake` of
    /// `AsyncRtspServer::next_request`.
    pub handshake: Duration,
    /// The client's session timeout: the server's `Session` `timeout=` (60 s per RFC 2326
    /// §12.37 when none was named); half of it is the keep-alive interval (RFC 2326 §10.6), and
    /// with no answer to a keep-alive or a request for that long the session is gone
    /// ([`Disconnect::SessionTimeout`]). The server's is its advertised session timeout.
    /// `Duration::ZERO` turns the timer off and with it the keep-alive.
    pub session_timeout: Duration,
}

impl Timings {
    /// The [`Profile`] preset: every field is a documented constant of this module, replaceable
    /// through its `with_*` setter.
    #[must_use]
    pub const fn for_profile(_profile: Profile) -> Self {
        Self {
            idle: TIMINGS_IDLE,
            handshake: TIMINGS_HANDSHAKE,
            session_timeout: TIMINGS_SESSION_TIMEOUT,
        }
    }

    /// Replace [`Self::idle`].
    #[must_use]
    pub const fn with_idle(mut self, idle: Duration) -> Self {
        self.idle = idle;
        self
    }

    /// Replace [`Self::handshake`].
    #[must_use]
    pub const fn with_handshake(mut self, handshake: Duration) -> Self {
        self.handshake = handshake;
        self
    }

    /// Replace [`Self::session_timeout`].
    #[must_use]
    pub const fn with_session_timeout(mut self, session_timeout: Duration) -> Self {
        self.session_timeout = session_timeout;
        self
    }
}

/// A mistake of the caller of an RTSP engine: never what the peer, the network or the time did.
#[non_exhaustive]
#[derive(Debug, thiserror::Error)]
pub enum EngineError {
    /// A request, or a connection, that the engine cannot take now: the session refuses the
    /// method in its state, or the connection has ended.
    #[error("not allowed in this state: {what}")]
    #[non_exhaustive]
    NotAllowed {
        /// What was asked.
        what: &'static str,
    },
    /// The queued bytes and this command would pass [`Bounds::max_queued_bytes`]: the caller
    /// has not polled.
    #[error("queued bytes would exceed {limit}: the caller has not polled")]
    #[non_exhaustive]
    QueueFull {
        /// The bound that was crossed.
        limit: usize,
    },
    /// The session refused the command before any byte was queued.
    #[error(transparent)]
    Session(#[from] Error),
}

/// Something that happened on a client connection, in order.
#[non_exhaustive]
#[derive(Debug)]
pub enum ClientEvent {
    /// The final answer to a request the host made.
    Response {
        /// The request the answer belongs to.
        request: RequestId,
        /// The `CSeq` the request was sent (last) with: a `401` retry keeps the request under
        /// a new `CSeq`.
        cseq: u32,
        /// The method of the request.
        method: crate::Method,
        /// The status of the answer.
        status: crate::StatusCode,
        /// The body of the answer, possibly empty.
        body: Vec<u8>,
    },
    /// What the session read out of the answer of a host request, told once just before its
    /// [`ClientEvent::Response`]: the parts a host would otherwise re-read from the session.
    /// Boxed, so the events of a media frame stay small.
    Answer(Box<AnswerParts>),
    /// The engine sent a request again by itself, with credentials, after a `401` (RFC 2326
    /// §14): the bytes are queued for the next [`Connection::poll`](broadcast_net::connection::Connection::poll). The answer comes under the
    /// same [`RequestId`], with a new `CSeq`.
    AuthRetry {
        /// The request sent again.
        request: RequestId,
        /// The `CSeq` it was sent with this time.
        cseq: u32,
    },
    /// A request of the server (`OPTIONS`, `GET_PARAMETER`, `SET_PARAMETER`, `ANNOUNCE`,
    /// `REDIRECT`, ...). It was answered with `status`, and the answer is queued.
    ServerRequest {
        /// The method of the request.
        method: crate::Method,
        /// The status the session answered it with.
        status: crate::StatusCode,
    },
    /// Interleaved binary media data (RFC 2326 §10.12).
    Media {
        /// The interleaved channel id.
        channel: u8,
        /// The payload bytes (one upper-layer PDU).
        data: bytes::Bytes,
    },
    /// The server refused the engine's own keep-alive (RFC 2326 §10.6): its status.
    KeepAliveRefused {
        /// The method of the keep-alive.
        method: crate::Method,
        /// The status the server answered with.
        status: crate::StatusCode,
    },
    /// Content the session skipped or repaired.
    Damage(Box<Damage>),
    /// The connection ended; the last event of it. [`Action::Close`] follows from
    /// [`Connection::poll`](broadcast_net::connection::Connection::poll).
    Disconnected(Disconnect),
}

impl ClientEvent {
    /// A short label of the event.
    #[must_use]
    pub fn name(&self) -> &'static str {
        match self {
            Self::Response { .. } => "response",
            Self::Answer(_) => "answer",
            Self::AuthRetry { .. } => "auth retry",
            Self::KeepAliveRefused { .. } => "keep-alive refused",
            Self::ServerRequest { .. } => "server request",
            Self::Media { .. } => "media",
            Self::Damage(_) => "damage",
            Self::Disconnected(_) => "disconnected",
        }
    }
}

/// What the session read out of the answer of a host request: the parts of an answer a host
/// would otherwise re-read from the session (RFC 2326 §12.30 `Location`, §12.5 `Content-Base`,
/// §12.44 `WWW-Authenticate`, §12.33 `RTP-Info`, §12.39 `Transport`).
#[non_exhaustive]
#[derive(Debug, Clone)]
pub struct AnswerParts {
    /// The request the answer belongs to.
    pub id: RequestId,
    /// The `Location` of a 3xx answer, if it gave one.
    pub location: Option<String>,
    /// The `Content-Base` of a 200 to DESCRIBE, if the answer gave one.
    pub content_base: Option<String>,
    /// The `WWW-Authenticate` challenge of a 401, if the answer gave one.
    pub challenge: Option<String>,
    /// The `RTP-Info` entries of a 200 to PLAY.
    pub rtp_info: Vec<crate::RtpInfoEntry>,
    /// The transport a 200 to SETUP negotiated.
    pub transport: Option<crate::Transport>,
}

/// Something that happened on a server connection, in order.
#[non_exhaustive]
#[derive(Debug)]
pub enum ServerEvent {
    /// What the session did with a request or a frame: its own event.
    Session(crate::ServerEvent),
    /// Content the session skipped or repaired.
    Damage(Box<Damage>),
    /// The connection ended; the last event of it. [`Action::Close`] follows from
    /// [`Connection::poll`](broadcast_net::connection::Connection::poll).
    Disconnected(Disconnect),
}

impl ServerEvent {
    /// A short label of the event.
    #[must_use]
    pub fn name(&self) -> &'static str {
        match self {
            Self::Session(event) => match event {
                crate::ServerEvent::RequestAccepted { .. } => "request accepted",
                crate::ServerEvent::MethodNotValid { .. } => "method not valid",
                crate::ServerEvent::SessionSetup { .. } => "session setup",
                crate::ServerEvent::MediaData { .. } => "media",
            },
            Self::Damage(_) => "damage",
            Self::Disconnected(_) => "disconnected",
        }
    }
}

/// Where a connection is in its life: the one field that says whether it is over.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Phase {
    /// Not connected yet: `on_connected` has not been called.
    Idle,
    /// The connection is up.
    Open,
    /// The connection ended and `Disconnected` is queued. `close` is true when the engine
    /// ended it and [`Action::Close`] is still to be given; false when the host said it closed
    /// the connection ([`Connection::on_closed`](broadcast_net::connection::Connection::on_closed))
    /// and nothing is left to close.
    Ended { close: bool },
    /// [`Action::Close`] was handed out: nothing more is taken, sent or told.
    Closed,
}

impl Phase {
    pub(crate) const fn is_open(self) -> bool {
        matches!(self, Self::Open)
    }

    pub(crate) const fn is_closed(self) -> bool {
        matches!(self, Self::Closed)
    }

    pub(crate) const fn is_over(self) -> bool {
        !matches!(self, Self::Idle | Self::Open)
    }
}

/// Bytes a connection has queued, the events it has to tell and where it is in its life. One
/// type for the client and the server.
#[derive(Debug)]
pub(crate) struct Outbox<E> {
    sends: std::collections::VecDeque<crate::RequestBytes>,
    queued: usize,
    events: std::collections::VecDeque<E>,
    phase: Phase,
}

impl<E> Outbox<E> {
    pub(crate) const fn new() -> Self {
        Self {
            sends: std::collections::VecDeque::new(),
            queued: 0,
            events: std::collections::VecDeque::new(),
            phase: Phase::Idle,
        }
    }

    pub(crate) const fn phase(&self) -> Phase {
        self.phase
    }

    pub(crate) const fn set_phase(&mut self, phase: Phase) {
        self.phase = phase;
    }

    pub(crate) fn push_send(&mut self, bytes: Vec<u8>) {
        if bytes.is_empty() {
            return;
        }
        self.queued += bytes.len();
        self.sends.push_back(crate::RequestBytes::new(bytes));
    }

    pub(crate) fn push_event(&mut self, event: E) {
        if self.phase.is_open() {
            self.events.push_back(event);
        }
    }

    /// Ends the connection once (`event` is its [`Disconnect`] as the event type of this
    /// outbox). [`Action::Close`] follows once the events are read.
    pub(crate) fn end(&mut self, event: E) {
        if self.phase.is_open() {
            self.phase = Phase::Ended { close: true };
            self.events.push_back(event);
        }
    }

    /// The host said the connection is closed: nothing is sent or closed any more. When the
    /// engine had not ended it, `event` is the end, told once; when it had, the pending Close
    /// is only cancelled. The events from before stay.
    pub(crate) fn end_by_host(&mut self, event: impl FnOnce() -> E) {
        match self.phase {
            Phase::Idle | Phase::Open => {
                self.phase = Phase::Ended { close: false };
                self.events.push_back(event());
            }
            Phase::Ended { .. } => {
                self.phase = Phase::Ended { close: false };
            }
            Phase::Closed => {}
        }
        self.drop_sends();
    }

    fn drop_sends(&mut self) {
        self.sends.clear();
        self.queued = 0;
    }

    pub(crate) fn queued(&self) -> usize {
        self.queued
    }

    /// The next thing the host has to do: the queued bytes first, then [`Action::Close`] once
    /// the events are read and the engine ended the connection.
    pub(crate) fn poll(&mut self) -> Option<Action<crate::RequestBytes>> {
        if let Some(bytes) = self.sends.pop_front() {
            self.queued -= bytes.len();
            return Some(Action::Send(bytes));
        }
        match self.phase {
            Phase::Ended { close: true } if self.events.is_empty() => {
                self.phase = Phase::Closed;
                Some(Action::Close)
            }
            Phase::Ended { close: false } if self.events.is_empty() => {
                self.phase = Phase::Closed;
                None
            }
            _ => None,
        }
    }

    pub(crate) fn next_event(&mut self) -> Option<E> {
        self.events.pop_front()
    }
}

/// Arms `now + duration` unless it is zero (a timer off).
pub(crate) fn arm(now: Instant, duration: Duration) -> Option<Instant> {
    if duration.is_zero() {
        return None;
    }
    now.checked_add(duration)
}

/// The bound check a command makes before queueing its bytes.
pub(crate) fn fits(queued: usize, len: usize, bounds: Bounds) -> Result<(), EngineError> {
    if queued + len > bounds.max_queued_bytes {
        return Err(EngineError::QueueFull {
            limit: bounds.max_queued_bytes,
        });
    }
    Ok(())
}
