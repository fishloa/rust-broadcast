//! The RTSP 1.0 engines on the engine contract of `broadcast_net::connection`.
//!
//! [`Client`] and [`Server`] own the crate's present [`crate::ClientSession`] and
//! [`crate::ServerSession`] and drive them, so no request, response, timer or keep-alive is
//! written twice. A command (`describe`, `setup`, `play`, ...) takes the clock last, queues its
//! bytes for [`Connection::poll`](broadcast_net::connection::Connection::poll) and returns
//! [`EngineError`] only for a mistake of the caller. What the peer does is
//! [`Event::Disconnected`], by [`Disconnect`], the last event of the connection, followed by
//! [`Action::Close`].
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
//! [`Event::Response`], [`Event::Media`], [`Event::Damage`], [`Event::Disconnected`].
//!
//! # What the engine does by itself
//!
//! - **Keep-alives**: [`ClientSession::next_deadline`](crate::ClientSession::next_deadline) and [`ClientSession::on_deadline`](crate::ClientSession::on_deadline), the
//!   half-timeout interval of RFC 2326 §12.37, with the method the server advertised
//!   (§12.28). The bytes the session builds are queued for the next `poll`.
//! - **The 401 retry**: [`ClientEvent::AuthRetry`](crate::ClientEvent::AuthRetry) is followed in [`Connection::on_data`](broadcast_net::connection::Connection::on_data), with the
//!   bytes it carries queued under the same [`RequestId`] as the request the server answered
//!   with `401`.
//! - **The session timeout**: when the server's `Session` `timeout` (`timeout=`) has passed
//!   with no answer to a keep-alive, the session is gone: [`Disconnect::SessionTimeout`].
//! - **Answers to the server's own requests** ([`ClientEvent::ServerRequest`](crate::ClientEvent::ServerRequest)): the session
//!   builds the answer; the bytes are queued.
//!
//! # Timers
//!
//! Every timeout is [`Timings`], built from a [`Profile`].
//!
//! - `read_idle`: the longest wait for a complete frame from the peer, as `Timeouts::read_idle`
//!   of the async adapter. It ends the connection with [`Disconnect::Timeout`] `"read"`.
//! - `handshake` (server): the first complete request must arrive inside it, as
//!   `Timeouts::handshake` of `AsyncRtspServer::next_request`. It ends the connection with
//!   [`Disconnect::Timeout`] `"handshake"`.
//!
//! A `Duration::ZERO` turns a timer off: it never fires.

mod client;
mod server;

pub use client::Client;
pub use server::Server;

use core::time::Duration;

use broadcast_core::Profile;
use broadcast_core::stage::Instant;
use broadcast_net::connection::Action;

use crate::error::Error;

/// Every profile: 30 s, the `Timeouts::read_idle` the async adapter used in its examples.
const TIMINGS_READ_IDLE: Duration = Duration::from_secs(30);

/// Every profile: 10 s, the `Timeouts::handshake` the async adapter used in its examples.
const TIMINGS_HANDSHAKE: Duration = Duration::from_secs(10);

/// Every profile: 16 MiB, the `Timeouts` default of the async adapter's examples for one write
/// wait; the engine never waits on a write, so this only bounds what a peer can make it hold.
const BOUNDS_MAX_QUEUED_BYTES: usize = 16 << 20;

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

/// Why one RTSP connection ended. The last event of a connection is
/// [`Event::Disconnected`] with one of these.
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
    /// The server's session timed out: no answer came to the keep-alive.
    SessionTimeout,
    /// A damage report the configuration's policy says ends the session.
    Damage(Box<broadcast_core::damage::Damage>),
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
    /// sends media is [`EngineError::QueueFull`]; protocol answers still go out.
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
/// setter. A `Duration::ZERO` turns a timer off: it never fires.
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Timings {
    /// Longest wait for a complete frame from the peer, as `Timeouts::read_idle` of the async
    /// adapter.
    pub read_idle: Duration,
    /// The server's first complete request must arrive inside this, as `Timeouts::handshake` of
    /// `AsyncRtspServer::next_request`.
    pub handshake: Duration,
}

impl Timings {
    /// The [`Profile`] preset: every field is a documented constant of this module, replaceable
    /// through its `with_*` setter.
    #[must_use]
    pub const fn for_profile(_profile: Profile) -> Self {
        Self {
            read_idle: TIMINGS_READ_IDLE,
            handshake: TIMINGS_HANDSHAKE,
        }
    }

    /// Replace [`Self::read_idle`].
    #[must_use]
    pub const fn with_read_idle(mut self, read_idle: Duration) -> Self {
        self.read_idle = read_idle;
        self
    }

    /// Replace [`Self::handshake`].
    #[must_use]
    pub const fn with_handshake(mut self, handshake: Duration) -> Self {
        self.handshake = handshake;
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
    /// The session refused the error before any byte was queued.
    #[error(transparent)]
    Session(#[from] Error),
}

/// Something that happened on the connection, in order.
#[non_exhaustive]
#[derive(Debug)]
pub enum Event {
    /// The final answer to a request the caller made (client), or a request the peer made
    /// (server): its status, its method and the payload it carried.
    Response {
        /// The request (client side); `None` for the server's own.
        request: RequestId,
        /// The method of the request.
        method: crate::Method,
        /// The status of the answer.
        status: crate::StatusCode,
        /// The body of the answer or of the request, possibly empty.
        body: Vec<u8>,
    },
    /// Interleaved binary media data (RFC 2326 §10.12).
    Media {
        /// The interleaved channel id.
        channel: u8,
        /// The payload bytes (one upper-layer PDU).
        data: bytes::Bytes,
    },
    /// A session event of the server role: what the request did to the session.
    Server(crate::ServerEvent),
    /// Content the session skipped or repaired.
    Damage(Box<broadcast_core::damage::Damage>),
    /// The connection ended; the last event of it. [`Action::Close`] follows from
    /// [`Connection::poll`](broadcast_net::connection::Connection::poll).
    Disconnected(Disconnect),
}

impl Event {
    /// A short label of the event.
    #[must_use]
    pub fn name(&self) -> &'static str {
        match self {
            Self::Response { .. } => "response",
            Self::Media { .. } => "media",
            Self::Server(_) => "server",
            Self::Damage(_) => "damage",
            Self::Disconnected(_) => "disconnected",
        }
    }
}

/// Bytes a connection has queued, the events it has to tell and how it ended.
#[derive(Debug)]
pub(crate) struct Outbox {
    sends: std::collections::VecDeque<Vec<u8>>,
    queued: usize,
    events: std::collections::VecDeque<Event>,
    ending: Option<()>,
    closed: bool,
}

impl Outbox {
    pub(crate) fn new() -> Self {
        Self {
            sends: std::collections::VecDeque::new(),
            queued: 0,
            events: std::collections::VecDeque::new(),
            ending: None,
            closed: false,
        }
    }

    pub(crate) fn push_send(&mut self, bytes: Vec<u8>) {
        if bytes.is_empty() {
            return;
        }
        self.queued += bytes.len();
        self.sends.push_back(bytes);
    }

    pub(crate) fn push_event(&mut self, event: Event) {
        if self.ending.is_none() {
            self.events.push_back(event);
        }
    }

    pub(crate) fn end(&mut self, reason: Disconnect) {
        if self.ending.is_none() {
            self.ending = Some(());
            self.events.push_back(Event::Disconnected(reason));
        }
    }

    pub(crate) fn is_ending(&self) -> bool {
        self.ending.is_some()
    }

    pub(crate) fn queued(&self) -> usize {
        self.queued
    }

    pub(crate) fn poll(&mut self) -> Option<Action<Vec<u8>>> {
        if self.closed {
            return None;
        }
        if let Some(bytes) = self.sends.pop_front() {
            self.queued -= bytes.len();
            return Some(Action::Send(bytes));
        }
        if self.events.is_empty() && self.is_ending() {
            self.closed = true;
            return Some(Action::Close);
        }
        None
    }

    pub(crate) fn next_event(&mut self) -> Option<Event> {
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

/// The bound check a media command makes before queueing its bytes.
pub(crate) fn fits(queued: usize, len: usize, bounds: Bounds) -> Result<(), EngineError> {
    if queued + len > bounds.max_queued_bytes {
        return Err(EngineError::QueueFull {
            limit: bounds.max_queued_bytes,
        });
    }
    Ok(())
}
