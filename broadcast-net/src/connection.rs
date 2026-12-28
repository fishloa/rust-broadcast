//! The engine contract: how a host drives one protocol engine over one byte-stream connection.
//!
//! This is the trait side of the contract written in `docs/ENGINES.md` ("Engine verbs" in
//! `docs/API-CONVENTIONS.md`). `Stage` (`broadcast_core::stage`) is the contract for data that
//! flows through (demuxers, muxers); this one is for a conversation with a peer (RTSP, RTMP).
//!
//! | Layer | Knows | Does not know |
//! |---|---|---|
//! | Engine | the protocol, its state, its timers | sockets, clock, threads, TLS |
//! | Driver | sockets, clock, TLS | the protocol |
//! | Host | what is wanted: play this, serve that | either |
//!
//! # The shape
//!
//! ```rust
//! # use broadcast_core::stage::Instant;
//! # use broadcast_net::connection::Action;
//! pub trait Connection {
//!     type Event;
//!     type Error;              // mistakes of the caller only
//!     type Bytes: AsRef<[u8]>; // what Send carries; may hide its content in Debug
//!     fn on_data(&mut self, data: &[u8], now: Instant) -> Result<(), Self::Error>;
//!     fn on_closed(&mut self, now: Instant);
//!     fn on_deadline(&mut self, now: Instant);
//!     fn poll(&mut self, now: Instant) -> Option<Action<Self::Bytes>>; // until None
//!     fn next_event(&mut self) -> Option<Self::Event>;                 // until None
//!     fn next_deadline(&self) -> Option<Instant>;
//! }
//! # fn _check<T: Connection>() {}
//! ```
//!
//! `Connection` is one connection that carries a stream of bytes. Commands (`play`, `publish`) and
//! the way a connection begins (`on_connected`) are the engine's own methods. An engine with many
//! connections (`rtsp_runtime::v2::Server`) has the same methods with a connection id first, and
//! polls `(ConnectionId, Action)`, it does not implement the trait. Datagram engines (SRT, WebRTC)
//! and fetching ones (HLS, DASH, Smooth) follow the names and rules, not the trait.
//!
//! # Rules
//!
//! 1. **An input returns no output.** Bytes to send are an [`Action`], never a return value.
//! 2. **`Err` means the caller made a mistake** (no connection, unknown session, not allowed in
//!    this state). What the peer, the network or the time does is never an `Err`: it is an
//!    `Event`. So a failure is told once, in one place.
//! 3. **A timer and a closed connection cannot be refused:** [`Connection::on_deadline`] and
//!    [`Connection::on_closed`] return nothing.
//! 4. **The end of a connection is one event**, `Disconnected(reason)`, whoever ended it, and the
//!    last of that connection. The reasons are the protocol's own.
//! 5. **`poll` takes the clock**, because the time a request leaves starts its answer timer.
//! 6. After [`Action::Close`] nothing more is sent; the driver writes what came before it.
//! 7. Limits and times come from the caller; an engine reads no clock and opens nothing.
//!
//! # A small engine and its loop
//!
//! An engine that echoes every line it reads back, uppercased, and closes after the line `BYE`.
//! The driver loop is the one a [`Connection`] is written for: drain the events, drain the actions
//! (sending each [`Action::Send`] and writing them in order), then wait for input or the engine's
//! next deadline, whichever first.
//!
//! ```rust
//! use core::time::Duration;
//! use std::collections::VecDeque;
//!
//! use broadcast_core::stage::Instant;
//! use broadcast_net::connection::{Action, Connection};
//!
//! #[derive(Debug, PartialEq)]
//! enum Event {
//!     Line(Vec<u8>),
//!     Disconnected(&'static str),
//! }
//!
//! #[derive(Debug, PartialEq)]
//! enum Mistake {
//!     Closed,
//! }
//!
//! struct Echo {
//!     input: Vec<u8>,
//!     events: VecDeque<Event>,
//!     sends: VecDeque<Vec<u8>>,
//!     closing: bool,
//!     closed: bool,
//!     idle_due: Option<Instant>,
//!     idle: Duration,
//! }
//!
//! impl Echo {
//!     fn new(idle: Duration, now: Instant) -> Self {
//!         Self {
//!             input: Vec::new(),
//!             events: VecDeque::new(),
//!             sends: VecDeque::new(),
//!             closing: false,
//!             closed: false,
//!             idle_due: now.checked_add(idle),
//!             idle,
//!         }
//!     }
//!
//!     fn finish(&mut self, reason: &'static str, now: Instant) {
//!         if !self.closing {
//!             self.closing = true;
//!             self.idle_due = None;
//!             self.events.push_back(Event::Disconnected(reason));
//!         }
//!     }
//! }
//!
//! impl Connection for Echo {
//!     type Event = Event;
//!     type Error = Mistake;
//!     type Bytes = Vec<u8>;
//!
//!     fn on_data(&mut self, data: &[u8], now: Instant) -> Result<(), Mistake> {
//!         if self.closing {
//!             return Err(Mistake::Closed);
//!         }
//!         self.idle_due = now.checked_add(self.idle);
//!         self.input.extend_from_slice(data);
//!         while let Some(at) = self.input.iter().position(|b| *b == b'\n') {
//!             let line: Vec<u8> = self.input.drain(..=at).collect();
//!             let text = line[..line.len() - 1].to_vec();
//!             if text == b"BYE" {
//!                 self.finish("client said bye", now);
//!                 return Ok(());
//!             }
//!             self.events.push_back(Event::Line(text.clone()));
//!             self.sends.push_back(text.to_ascii_uppercase());
//!         }
//!         Ok(())
//!     }
//!
//!     fn on_closed(&mut self, now: Instant) {
//!         self.finish("connection ended", now);
//!     }
//!
//!     fn on_deadline(&mut self, now: Instant) {
//!         if self.idle_due.is_some_and(|due| due <= now) {
//!             self.finish("idle", now);
//!         }
//!     }
//!
//!     fn poll(&mut self, _now: Instant) -> Option<Action<Vec<u8>>> {
//!         if let Some(bytes) = self.sends.pop_front() {
//!             return Some(Action::Send(bytes));
//!         }
//!         if self.closing && !self.closed && self.events.is_empty() {
//!             self.closed = true;
//!             return Some(Action::Close);
//!         }
//!         None
//!     }
//!
//!     fn next_event(&mut self) -> Option<Event> {
//!         self.events.pop_front()
//!     }
//!
//!     fn next_deadline(&self) -> Option<Instant> {
//!         self.idle_due
//!     }
//! }
//!
//! let start = Instant::from_millis(0);
//! let mut engine = Echo::new(Duration::from_secs(5), start);
//! engine.on_data(b"PING\nwhat\n", Instant::from_millis(1)).unwrap();
//!
//! // The driver: events first, then what to write, then the wait.
//! let mut written = Vec::new();
//! let mut events = Vec::new();
//! let now = Instant::from_millis(1);
//! while let Some(event) = engine.next_event() {
//!     events.push(event);
//! }
//! while let Some(action) = engine.poll(now) {
//!     if let Action::Send(bytes) = action {
//!         written.push(bytes);
//!     }
//! }
//! assert_eq!(written, [b"PING".to_vec(), b"WHAT".to_vec()]);
//! assert_eq!(events, [Event::Line(b"PING".to_vec()), Event::Line(b"what".to_vec())]);
//! assert_eq!(engine.next_deadline(), Some(Instant::from_millis(5001)));
//!
//! // Silence past the idle time ends the connection with one event, and nothing more is sent.
//! let late = Instant::from_millis(5001);
//! engine.on_deadline(late);
//! assert_eq!(engine.next_deadline(), None);
//! assert_eq!(engine.next_event(), Some(Event::Disconnected("idle")));
//! assert_eq!(engine.next_event(), None);
//! let mut actions = Vec::new();
//! while let Some(action) = engine.poll(late) {
//!     actions.push(action);
//! }
//! assert_eq!(actions, [Action::Close]);
//! assert_eq!(engine.on_data(b"x\n", late), Err(Mistake::Closed));
//! ```

use alloc::vec::Vec;
use core::fmt;

use broadcast_core::stage::Instant;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_action_defaults_to_owned_bytes() {
        let action: Action = Action::Send(alloc::vec![1, 2, 3]);
        assert_eq!(action, Action::Send(alloc::vec![1, 2, 3]));
        assert_eq!(Action::<Vec<u8>>::Close, Action::Close);
        assert_ne!(Action::<Vec<u8>>::PauseRead, Action::ResumeRead);
    }
}

/// What the host does with the connection next, in order. Everything is about the connection the
/// engine was given.
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Action<B = Vec<u8>> {
    /// Write these bytes, whole and in order.
    Send(B),
    /// Stop reading from the connection until [`Action::ResumeRead`]: input that arrives meanwhile
    /// is held by the host, not fed to the engine.
    PauseRead,
    /// Read from the connection again.
    ResumeRead,
    /// Close the connection, once what came before is written. Nothing is sent after it, and the
    /// host writes what it was given before it. This is the last action.
    Close,
}

impl Action<alloc::vec::Vec<u8>> {
    /// A short label.
    #[must_use]
    pub const fn name(&self) -> &'static str {
        match self {
            Self::Send(_) => "send",
            Self::PauseRead => "pause read",
            Self::ResumeRead => "resume read",
            Self::Close => "close",
        }
    }
}

impl fmt::Display for Action {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.name())
    }
}

/// One connection that carries a stream of bytes: RTSP 1.0 and 2.0, RTMP, client and server.
///
/// The contract is `docs/ENGINES.md`: the rules on this crate's [`connection`](self) module, and
/// the reason each method exists. Commands (`play`, `publish`) and the way a connection begins
/// (`on_connected`) are the engine's own methods, not these.
///
/// `on_data`, `on_closed` and `on_deadline` take the clock as `now` and return no output: an input
/// returns no output, `Err` means the caller made a mistake (never what the peer, the network or
/// the time does: that is an event), and a timer or a closed connection cannot be refused. The end
/// of a connection is one event, `Disconnected(reason)`, and the last of it; [`Action::Close`]
/// comes after it (rule 6).
pub trait Connection {
    /// Something that happened, told once in order.
    type Event;
    /// A mistake of the caller only (no connection, unknown session, not allowed in this state).
    type Error;
    /// What [`Action::Send`] carries; may hide its content in `Debug`.
    type Bytes: AsRef<[u8]>;

    /// Bytes arrived from the peer, in pieces of any size.
    ///
    /// # Errors
    /// The caller's own mistake, such as calling it with no connection. What the peer, the network
    /// or the time did is told as an event instead (rule 2).
    fn on_data(&mut self, data: &[u8], now: Instant) -> Result<(), Self::Error>;

    /// The connection ended: a read of zero bytes, a reset, or an error of the transport. Told
    /// whatever the peer did, as the event `Disconnected(reason)` (rules 3 and 4).
    fn on_closed(&mut self, now: Instant);

    /// The clock reached [`next_deadline`](Self::next_deadline). Told (rule 3); a deadline that
    /// has not passed does nothing, so a host that calls too early is safe.
    fn on_deadline(&mut self, now: Instant);

    /// The next thing the host has to do with the connection, until `None`.
    ///
    /// It takes the clock (rule 5): the time a request leaves now starts its answer timer, so the
    /// moment the engine hands the bytes over is the moment it waits from. [`Action::Close`] comes
    /// after the last event (rule 6).
    fn poll(&mut self, now: Instant) -> Option<Action<Self::Bytes>>;

    /// The next event, until `None`. They pile up until they are read.
    fn next_event(&mut self) -> Option<Self::Event>;

    /// When to call [`on_deadline`](Self::on_deadline), at the latest; `None` when nothing is
    /// waiting.
    fn next_deadline(&self) -> Option<Instant>;
}
