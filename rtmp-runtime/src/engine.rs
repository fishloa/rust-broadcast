//! The RTMP 1.0 engines on the engine contract of `broadcast_net::connection`.
//!
//! [`Client`] and [`Server`] own the crate's present [`crate::client::ClientSession`] and
//! [`crate::server::ServerSession`] and drive them, so no protocol message, timer or command
//! is written twice. A command (`send_video`, `reconnect_request`, ...) takes the clock last,
//! queues its bytes for [`Connection::poll`](broadcast_net::connection::Connection::poll) and
//! returns [`EngineError`] only for a mistake of the caller. What the peer does is
//! [`Event::Disconnected`], by [`Reason`], the last event of the connection, followed by
//! [`Action::Close`](broadcast_net::connection::Action::Close).
//!
//! | The host | calls |
//! |---|---|
//! | connected | [`Client::on_connected`], [`Server::on_connected`] |
//! | received bytes, in pieces of any size | [`Connection::on_data`](broadcast_net::connection::Connection::on_data) |
//! | the connection ended | [`Connection::on_closed`](broadcast_net::connection::Connection::on_closed) |
//! | reached [`Connection::next_deadline`](broadcast_net::connection::Connection::next_deadline) | [`Connection::on_deadline`](broadcast_net::connection::Connection::on_deadline) |
//! | after any of these | [`Connection::poll`](broadcast_net::connection::Connection::poll) until `None`, then [`Connection::next_event`](broadcast_net::connection::Connection::next_event) likewise |
//!
//! The client puts C0+C1 on the wire at [`Client::on_connected`]; the server starts its
//! handshake reply when the client's C0+C1 arrives.
//!
//! # Timers
//!
//! Every timer is the caller's [`Timings`], built from a [`Profile`](broadcast_core::Profile)
//! like the limits are.
//!
//! - `handshake`: was `Timeouts::handshake` of `crate::io::Driver`, where a handshake that
//!   did not finish inside it ended the connection. Here it ends with [`Reason::Timeout`]
//!   `"handshake"`.
//! - `read_idle`: was `Timeouts::read_idle` of `crate::io::Driver`, which ran while a read
//!   waited and was cleared by any event, then only by media bytes once media had started.
//!   Here it ends with [`Reason::Timeout`] `"read"`.
//!
//! A `Duration::ZERO` turns a timer off: it never fires.
//!
//! # Queued bytes
//!
//! [`Bounds::max_queued_bytes`] bounds the bytes a connection has queued and the host has not
//! polled yet. A command that sends media past it is [`EngineError::QueueFull`]; a protocol
//! answer always goes out.
//!
//! # Damage
//!
//! A session's damage report travels as [`Event::Damage`], and the configuration's damage
//! policy decides whether one also ends the session ([`Reason::Damage`]). Bytes left over in a
//! half-formed message when the host reports the end of the input are reported as
//! `DamageKind::InputTruncated` (they are the last thing before [`Reason::Closed`]).

use alloc::boxed::Box;
use alloc::collections::VecDeque;
use alloc::string::String;
use alloc::vec::Vec;
use core::time::Duration;

use broadcast_core::Profile;
use broadcast_core::damage::Damage;
use broadcast_core::stage::Instant;
use broadcast_net::connection::{Action, Connection};

use crate::RtmpError;
use crate::amf0::Amf0Value;
use crate::client::{ClientEvent, ClientMode, ClientSession, RtmpClientConfig};
use crate::ids::Timestamp;
use crate::server::{RtmpServerConfig, ServerEvent, ServerSession};

/// Every profile: 4 MiB of queued bytes, a burst of keyframes and the answers that came before.
const BOUNDS_MAX_QUEUED_BYTES: usize = 4 << 20;

/// Every profile: 30 s for the handshake, the `Timeouts::handshake` the async adapter used.
const TIMINGS_HANDSHAKE: Duration = Duration::from_secs(30);

/// Every profile: 10 s of silence before a peer is given up, the `Timeouts::read_idle` the
/// async adapter used.
const TIMINGS_READ_IDLE: Duration = Duration::from_secs(10);

/// Why one RTMP connection ended. The last event of a connection is [`Event::Disconnected`]
/// with one of these.
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq)]
pub enum Reason {
    /// The host said the connection is closed ([`Connection::on_closed`]).
    Closed,
    /// The peer broke the protocol: the session's own error.
    Protocol(RtmpError),
    /// The server refused `connect` or `publish`, with the status code and text it gave.
    Refused {
        /// The status code of the server, e.g. `NetStream.Publish.BadName`.
        code: String,
        /// The description that came with it.
        description: String,
    },
    /// The peer said nothing for too long.
    Timeout {
        /// What the time was for: `"handshake"` or `"read"`.
        what: &'static str,
    },
    /// A damage report the configuration's policy says ends the session.
    Damage(Box<Damage>),
    /// The server asked this client to reconnect (E-RTMP v2 "Reconnect Request").
    Reconnect(crate::ertmp::ReconnectRequest),
}

impl Reason {
    /// A short label of the reason.
    #[must_use]
    pub fn name(&self) -> &'static str {
        match self {
            Self::Closed => "closed",
            Self::Protocol(_) => "protocol",
            Self::Refused { .. } => "refused",
            Self::Timeout { .. } => "timeout",
            Self::Damage(_) => "damage",
            Self::Reconnect(_) => "reconnect",
        }
    }
}

broadcast_core::impl_spec_display!(Reason);

/// The caller's bounds of one engine, on top of the session's own limits.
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
    /// The handshake must finish inside this, or the connection ends with [`Reason::Timeout`]
    /// `"handshake"`. Was `Timeouts::handshake` of `crate::io::Driver`.
    pub handshake: Duration,
    /// The peer must send something inside this or the connection ends with
    /// [`Reason::Timeout`] `"read"`; once media has started only media bytes count. Was
    /// `Timeouts::read_idle` of `crate::io::Driver`.
    pub read_idle: Duration,
}

impl Timings {
    /// The [`Profile`] preset: every field is a documented constant of this module, replaceable
    /// through its `with_*` setter.
    #[must_use]
    pub const fn for_profile(_profile: Profile) -> Self {
        Self {
            handshake: TIMINGS_HANDSHAKE,
            read_idle: TIMINGS_READ_IDLE,
        }
    }

    /// Replace [`Self::handshake`].
    #[must_use]
    pub const fn with_handshake(mut self, handshake: Duration) -> Self {
        self.handshake = handshake;
        self
    }

    /// Replace [`Self::read_idle`].
    #[must_use]
    pub const fn with_read_idle(mut self, read_idle: Duration) -> Self {
        self.read_idle = read_idle;
        self
    }
}

/// A mistake of the caller of an RTMP engine: never what the peer, the network or the time did.
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, thiserror::Error)]
pub enum EngineError {
    /// A command that needs the session in a state it is not in, or a connection the engine no
    /// longer has.
    #[error("not allowed in this state: {what}")]
    NotAllowed {
        /// Which state the command needs.
        what: &'static str,
    },
    /// The queued bytes and this command would pass [`Bounds::max_queued_bytes`]: the caller
    /// has not polled.
    #[error("queued bytes would exceed {limit}: the caller has not polled")]
    QueueFull {
        /// The bound that was crossed.
        limit: usize,
    },
    /// The message cannot be encoded: the session's own error before any byte is queued.
    #[error(transparent)]
    Encode(#[from] RtmpError),
}

/// Something that happened on the connection, in order.
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq)]
pub enum Event {
    /// A client-side session event.
    Client(ClientEvent),
    /// A server-side session event.
    Server(ServerEvent),
    /// A damage report of the session.
    Damage(Box<Damage>),
    /// The connection ended; the last event of it. [`Action::Close`] follows from
    /// [`Connection::poll`](broadcast_net::connection::Connection::poll).
    Disconnected(Reason),
}

impl Event {
    /// A short label of the event.
    #[must_use]
    pub fn name(&self) -> &'static str {
        match self {
            Self::Client(event) => client_event_name(event),
            Self::Server(event) => server_event_name(event),
            Self::Damage(_) => "damage",
            Self::Disconnected(_) => "disconnected",
        }
    }
}

fn client_event_name(event: &ClientEvent) -> &'static str {
    match event {
        ClientEvent::Connected { .. } => "connected",
        ClientEvent::StreamCreated { .. } => "stream created",
        ClientEvent::Publishing => "publishing",
        ClientEvent::Playing { .. } => "playing",
        ClientEvent::Media { .. } => "media",
        ClientEvent::StreamEnded => "stream ended",
        ClientEvent::Error { .. } => "error",
        ClientEvent::ReconnectRequest(_) => "reconnect request",
        ClientEvent::Closed => "closed",
        ClientEvent::Damage(_) => "damage",
    }
}

fn server_event_name(event: &ServerEvent) -> &'static str {
    match event {
        ServerEvent::Connected { .. } => "connected",
        ServerEvent::Publish { .. } => "publish",
        ServerEvent::Media { .. } => "media",
        ServerEvent::Eof => "eof",
        ServerEvent::Unsupported { .. } => "unsupported",
        ServerEvent::Damage(_) => "damage",
    }
}

/// What one engine has to send and to tell, until the host takes it.
#[derive(Debug)]
struct Outbox {
    sends: VecDeque<Vec<u8>>,
    /// Bytes in `sends` that the host has not polled yet.
    queued: usize,
    events: VecDeque<Event>,
    /// Why the connection ended, once. The last event.
    ending: Option<Reason>,
    /// [`Action::Close`] was handed out.
    closed: bool,
}

impl Outbox {
    fn new() -> Self {
        Self {
            sends: VecDeque::new(),
            queued: 0,
            events: VecDeque::new(),
            ending: None,
            closed: false,
        }
    }

    fn push_send(&mut self, bytes: Vec<u8>) {
        if bytes.is_empty() {
            return;
        }
        self.queued += bytes.len();
        self.sends.push_back(bytes);
    }

    fn push_event(&mut self, event: Event) {
        if self.ending.is_none() {
            self.events.push_back(event);
        }
    }

    /// Ends the connection once: the reason is the last event.
    fn end(&mut self, reason: Reason) {
        if self.ending.is_none() {
            self.ending = Some(reason.clone());
            self.events.push_back(Event::Disconnected(reason));
        }
    }

    fn is_ending(&self) -> bool {
        self.ending.is_some()
    }

    fn poll(&mut self) -> Option<Action<Vec<u8>>> {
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

    fn next_event(&mut self) -> Option<Event> {
        self.events.pop_front()
    }
}

/// The timers of one connection: the handshake, then the read idle timer of `crate::io::Driver`.
#[derive(Debug)]
struct Timers {
    timings: Timings,
    /// Runs from the start until the handshake ends.
    handshake_due: Option<Instant>,
    /// Runs while a read waits for the peer.
    idle_due: Option<Instant>,
    /// Set once the media phase began: from then on only media bytes arm `idle_due` again.
    media_phase: bool,
    /// The media byte count when `idle_due` was armed, or last checked.
    media_mark: u64,
}

impl Timers {
    fn new(timings: Timings) -> Self {
        Self {
            timings,
            handshake_due: None,
            idle_due: None,
            media_phase: false,
            media_mark: 0,
        }
    }

    fn deadline(&self, ended: bool) -> Option<Instant> {
        if ended {
            return None;
        }
        match (self.handshake_due, self.idle_due) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        }
    }

    fn on_deadline(&mut self, now: Instant, outbox: &mut Outbox) -> bool {
        if outbox.is_ending() {
            return false;
        }
        if self.handshake_due.is_some_and(|due| now >= due) {
            self.handshake_due = None;
            self.idle_due = None;
            outbox.end(Reason::Timeout {
                what: "handshake",
            });
            return true;
        }
        if self.idle_due.is_some_and(|due| now >= due) {
            self.handshake_due = None;
            self.idle_due = None;
            outbox.end(Reason::Timeout { what: "read" });
            return true;
        }
        false
    }

    /// The connection is up at `now`: the handshake timer starts from here.
    fn connected(&mut self, now: Instant) {
        self.handshake_due = arm(now, self.timings.handshake);
    }

    /// The handshake completed: no handshake timer.
    fn handshake_done(&mut self) {
        self.handshake_due = None;
    }

    /// A read wait starts at `now` if no idle deadline is armed.
    fn wait(&mut self, now: Instant) {
        if self.idle_due.is_none() && !self.timings.read_idle.is_zero() {
            self.idle_due = now.checked_add(self.timings.read_idle);
        }
    }

    /// Events came out of the session: before the media phase the wait restarts, once it began
    /// only media bytes restart it.
    fn events_came(&mut self, events: &[Event]) {
        if events.is_empty() {
            return;
        }
        if !self.media_phase {
            self.idle_due = None;
        }
        if events
            .iter()
            .any(|event| matches!(event, Event::Server(ServerEvent::Publish { .. })))
        {
            self.media_phase = true;
        }
    }

    /// Media arrived (`media` is the session's media byte count): once the media phase began,
    /// only media bytes clear the idle deadline.
    fn media_came(&mut self, media: u64) {
        if self.media_phase && media > self.media_mark {
            self.idle_due = None;
        }
        self.media_mark = media;
    }

    /// The host is writing a command that sends media at `now`: the read wait restarts.
    fn command_sent(&mut self, now: Instant) {
        if self.idle_due.is_none() && !self.timings.read_idle.is_zero() {
            self.idle_due = now.checked_add(self.timings.read_idle);
        }
    }
}

fn arm(now: Instant, duration: Duration) -> Option<Instant> {
    if duration.is_zero() {
        return None;
    }
    now.checked_add(duration)
}

/// The RTMP client engine on the engine contract.
///
/// It owns a [`ClientSession`] and uses it for every byte: [`on_connected`](Self::on_connected)
/// queues C0+C1 with [`ClientSession::start`], [`Connection::on_data`] feeds the session and
/// queues its answers, and the commands queue the session's bytes.
#[derive(Debug)]
pub struct Client {
    session: ClientSession,
    outbox: Outbox,
    timers: Timers,
    bounds: Bounds,
    connected: bool,
    ended: bool,
}

impl Client {
    /// An engine over `config`, the caller's `timings` and `bounds`.
    #[must_use]
    pub fn new(config: RtmpClientConfig, timings: Timings, bounds: Bounds) -> Self {
        Self {
            session: ClientSession::new(config),
            outbox: Outbox::new(),
            timers: Timers::new(timings),
            bounds,
            connected: false,
            ended: false,
        }
    }

    /// The session this engine owns, for a query.
    #[must_use]
    pub fn session(&self) -> &ClientSession {
        &self.session
    }

    /// Be a playing client instead of a publishing one. Only before
    /// [`on_connected`](Self::on_connected).
    #[must_use]
    pub fn with_mode(mut self, mode: ClientMode) -> Self {
        self.session.set_mode(mode);
        self
    }

    /// The mode of this client.
    #[must_use]
    pub fn mode(&self) -> ClientMode {
        self.session.mode()
    }

    /// Whether the session is publishing.
    #[must_use]
    pub fn is_publishing(&self) -> bool {
        self.session.is_publishing()
    }

    /// The connection is up at `now`: C0+C1 is queued for the next `poll` and the handshake
    /// timer starts from `now`.
    ///
    /// # Errors
    /// [`EngineError::NotAllowed`] when this engine was connected before or its connection
    /// ended.
    pub fn on_connected(&mut self, now: Instant) -> Result<(), EngineError> {
        if self.connected || self.ended {
            return Err(EngineError::NotAllowed {
                what: "on_connected needs a connection this engine has not used",
            });
        }
        self.connected = true;
        self.timers.connected(now);
        self.timers.wait(now);
        let c0c1 = self.session.start();
        self.outbox.push_send(c0c1);
        Ok(())
    }

    /// Queue an audio message (type 8) at `timestamp`. Only once publishing.
    ///
    /// # Errors
    /// [`EngineError::NotAllowed`] before the server accepted `publish` or after the
    /// connection ended, [`EngineError::QueueFull`] when the queued bytes and this message pass
    /// [`Bounds::max_queued_bytes`], [`EngineError::Encode`] for a message the chunk writer
    /// refuses.
    pub fn send_audio(
        &mut self,
        timestamp: Timestamp,
        data: &[u8],
        now: Instant,
    ) -> Result<(), EngineError> {
        self.check_publishing()?;
        let bytes = self.session.send_audio(timestamp, data)?;
        self.queue_media(bytes, now)
    }

    /// Queue a video message (type 9) at `timestamp`. Only once publishing.
    ///
    /// # Errors
    /// As [`send_audio`](Self::send_audio).
    pub fn send_video(
        &mut self,
        timestamp: Timestamp,
        data: &[u8],
        now: Instant,
    ) -> Result<(), EngineError> {
        self.check_publishing()?;
        let bytes = self.session.send_video(timestamp, data)?;
        self.queue_media(bytes, now)
    }

    /// Queue a metadata message (`@setDataFrame`/`onMetaData`, type 18). Only once publishing.
    ///
    /// # Errors
    /// As [`send_audio`](Self::send_audio).
    pub fn send_metadata(
        &mut self,
        metadata: &[(String, Amf0Value)],
        now: Instant,
    ) -> Result<(), EngineError> {
        self.check_publishing()?;
        let bytes = self.session.send_metadata(metadata)?;
        self.queue_media(bytes, now)
    }

    /// Queue one message of a [`crate::flv::publish_open`] plan. Only once publishing.
    ///
    /// # Errors
    /// As [`send_audio`](Self::send_audio).
    pub fn send_publish_message(
        &mut self,
        message: &crate::flv::PublishMessage,
        now: Instant,
    ) -> Result<(), EngineError> {
        self.check_publishing()?;
        let bytes = self.session.send_publish_message(message)?;
        self.queue_media(bytes, now)
    }

    /// Queue the closing commands (`FCUnpublish`, `deleteStream`). The session is then no
    /// longer publishing. Only once publishing.
    ///
    /// # Errors
    /// [`EngineError::NotAllowed`] unless the session is publishing, [`EngineError::QueueFull`]
    /// over the bound, [`EngineError::Encode`] for a command the chunk writer refuses.
    pub fn close_publish(&mut self, now: Instant) -> Result<(), EngineError> {
        self.check_publishing()?;
        let bytes = self.session.close_publish()?;
        self.queue_media(bytes, now)
    }

    fn check_publishing(&self) -> Result<(), EngineError> {
        if self.ended || self.outbox.is_ending() {
            return Err(EngineError::NotAllowed {
                what: "the connection has ended",
            });
        }
        if !self.session.is_publishing() {
            return Err(EngineError::NotAllowed {
                what: "this command requires the Publishing state",
            });
        }
        Ok(())
    }

    fn queue_media(&mut self, bytes: Vec<u8>, now: Instant) -> Result<(), EngineError> {
        let bound = self.bounds.max_queued_bytes;
        if self.outbox.queued + bytes.len() > bound {
            return Err(EngineError::QueueFull { limit: bound });
        }
        self.outbox.push_send(bytes);
        self.timers.command_sent(now);
        Ok(())
    }

    fn end(&mut self, reason: Reason) {
        self.ended = true;
        self.timers.handshake_due = None;
        self.timers.idle_due = None;
        self.outbox.end(reason);
    }
}

impl Connection for Client {
    type Event = Event;
    type Error = EngineError;
    type Bytes = Vec<u8>;

    fn on_data(&mut self, data: &[u8], now: Instant) -> Result<(), EngineError> {
        if self.ended || self.outbox.is_ending() {
            return Err(EngineError::NotAllowed {
                what: "on_data needs an open connection",
            });
        }
        self.timers.idle_due = None;
        let media_before = self.session.media_bytes_received();
        match self.session.handle_data(data) {
            Ok((out, events)) => {
                self.outbox.push_send(out);
                let mut converted = Vec::with_capacity(events.len());
                for event in events {
                    if matches!(event, ClientEvent::Connected { .. }) {
                        self.timers.handshake_done();
                    }
                    converted.push(self.map_client_event(event));
                }
                self.timers.events_came(&converted);
                let mut disconnected = false;
                for event in converted {
                    if matches!(event, Event::Disconnected(_)) {
                        disconnected = true;
                    }
                    self.outbox.push_event(event);
                }
                if disconnected {
                    self.ended = true;
                } else {
                    self.timers
                        .media_came(self.session.media_bytes_received().max(media_before));
                    if self.session.is_closed() {
                        self.end(Reason::Closed);
                    }
                }
                self.timers.wait(now);
                Ok(())
            }
            Err(error) => {
                self.end_from_session(error);
                Ok(())
            }
        }
    }

    fn on_closed(&mut self, now: Instant) {
        let _ = now;
        if self.ended || self.outbox.is_ending() {
            return;
        }
        if self.session.pending_len() > 0 && !self.session.is_closed() {
            let damage = crate::damage::truncated();
            match self.session.damage_policy().admit(damage) {
                Ok(damage) => self.outbox.push_event(Event::Damage(Box::new(damage))),
                Err(error) => {
                    self.end(Reason::Damage(Box::new(error.into_damage())));
                    return;
                }
            }
        }
        self.end(Reason::Closed);
    }

    fn on_deadline(&mut self, now: Instant) {
        if self.timers.on_deadline(now, &mut self.outbox) {
            self.ended = true;
        }
    }

    fn poll(&mut self, _now: Instant) -> Option<Action<Vec<u8>>> {
        self.outbox.poll()
    }

    fn next_event(&mut self) -> Option<Event> {
        self.outbox.next_event()
    }

    fn next_deadline(&self) -> Option<Instant> {
        self.timers.deadline(self.ended)
    }
}

impl Client {
    fn map_client_event(&mut self, event: ClientEvent) -> Event {
        match event {
            ClientEvent::Damage(damage) => Event::Damage(damage),
            ClientEvent::ReconnectRequest(request) => {
                let reason = Reason::Reconnect(request.clone());
                self.timers.handshake_due = None;
                self.timers.idle_due = None;
                self.outbox.end(reason);
                Event::Client(ClientEvent::ReconnectRequest(request))
            }
            ClientEvent::Error { code, description } => {
                let reason = Reason::Refused {
                    code: code.clone(),
                    description: description.clone(),
                };
                self.timers.handshake_due = None;
                self.timers.idle_due = None;
                self.outbox.end(reason);
                Event::Client(ClientEvent::Error { code, description })
            }
            other => Event::Client(other),
        }
    }

    fn end_from_session(&mut self, error: RtmpError) {
        match error {
            RtmpError::Damage(error) => {
                let damage = error.into_damage();
                self.end(Reason::Damage(Box::new(damage)));
            }
            other => self.end(Reason::Protocol(other)),
        }
    }
}

/// The RTMP server engine on the engine contract.
///
/// It owns a [`ServerSession`] and uses it for every byte. The RTMP server side speaks first
/// only after the client's C0+C1 arrives, so [`Server::on_connected`] only starts the handshake
/// timer; [`Connection::on_data`] works without it.
#[derive(Debug)]
pub struct Server {
    session: ServerSession,
    outbox: Outbox,
    timers: Timers,
    bounds: Bounds,
    connected: bool,
    ended: bool,
}

impl Server {
    /// An engine over `config`, the caller's `timings` and `bounds`.
    #[must_use]
    pub fn new(config: RtmpServerConfig, timings: Timings, bounds: Bounds) -> Self {
        Self {
            session: ServerSession::new(config),
            outbox: Outbox::new(),
            timers: Timers::new(timings),
            bounds,
            connected: false,
            ended: false,
        }
    }

    /// The session this engine owns, for a query.
    #[must_use]
    pub fn session(&self) -> &ServerSession {
        &self.session
    }

    /// The connection is up at `now`: the handshake timer starts from `now`.
    ///
    /// # Errors
    /// [`EngineError::NotAllowed`] when this engine was connected before or its connection
    /// ended.
    pub fn on_connected(&mut self, now: Instant) -> Result<(), EngineError> {
        if self.connected || self.ended {
            return Err(EngineError::NotAllowed {
                what: "on_connected needs a connection this engine has not used",
            });
        }
        self.connected = true;
        self.timers.connected(now);
        self.timers.wait(now);
        Ok(())
    }

    /// Queue an `onStatus` `NetConnection.Connect.ReconnectRequest` on a connected session.
    ///
    /// # Errors
    /// [`EngineError::NotAllowed`] before `connect` or after the connection ended,
    /// [`EngineError::QueueFull`] over [`Bounds::max_queued_bytes`], [`EngineError::Encode`] for
    /// a command the chunk writer refuses.
    pub fn reconnect_request(
        &mut self,
        request: &crate::ertmp::ReconnectRequest,
        now: Instant,
    ) -> Result<(), EngineError> {
        if self.ended || self.outbox.is_ending() {
            return Err(EngineError::NotAllowed {
                what: "the connection has ended",
            });
        }
        let bytes = self.session.reconnect_request(request)?;
        let bound = self.bounds.max_queued_bytes;
        if self.outbox.queued + bytes.len() > bound {
            return Err(EngineError::QueueFull { limit: bound });
        }
        self.outbox.push_send(bytes);
        self.timers.command_sent(now);
        Ok(())
    }

    fn end(&mut self, reason: Reason) {
        self.ended = true;
        self.timers.handshake_due = None;
        self.timers.idle_due = None;
        self.outbox.end(reason);
    }
}

impl Connection for Server {
    type Event = Event;
    type Error = EngineError;
    type Bytes = Vec<u8>;

    fn on_data(&mut self, data: &[u8], now: Instant) -> Result<(), EngineError> {
        if self.ended || self.outbox.is_ending() {
            return Err(EngineError::NotAllowed {
                what: "on_data needs an open connection",
            });
        }
        self.timers.idle_due = None;
        let media_before = self.session.media_bytes_received();
        match self.session.handle_data(data) {
            Ok((out, events)) => {
                self.outbox.push_send(out);
                let mut converted = Vec::with_capacity(events.len());
                for event in events {
                    if matches!(event, ServerEvent::Connected { .. }) {
                        self.timers.handshake_done();
                    }
                    converted.push(match event {
                        ServerEvent::Damage(damage) => Event::Damage(damage),
                        other => Event::Server(other),
                    });
                }
                self.timers.events_came(&converted);
                for event in converted {
                    self.outbox.push_event(event);
                }
                self.timers
                    .media_came(self.session.media_bytes_received().max(media_before));
                self.timers.wait(now);
                Ok(())
            }
            Err(error) => {
                match error {
                    RtmpError::Damage(error) => {
                        let damage = error.into_damage();
                        self.end(Reason::Damage(Box::new(damage)));
                    }
                    other => self.end(Reason::Protocol(other)),
                }
                Ok(())
            }
        }
    }

    fn on_closed(&mut self, now: Instant) {
        let _ = now;
        if self.ended || self.outbox.is_ending() {
            return;
        }
        if self.session.pending_len() > 0 {
            let damage = crate::damage::truncated();
            match self.session.damage_policy().admit(damage) {
                Ok(damage) => self.outbox.push_event(Event::Damage(Box::new(damage))),
                Err(error) => {
                    self.end(Reason::Damage(Box::new(error.into_damage())));
                    return;
                }
            }
        }
        self.end(Reason::Closed);
    }

    fn on_deadline(&mut self, now: Instant) {
        if self.timers.on_deadline(now, &mut self.outbox) {
            self.ended = true;
        }
    }

    fn poll(&mut self, _now: Instant) -> Option<Action<Vec<u8>>> {
        self.outbox.poll()
    }

    fn next_event(&mut self) -> Option<Event> {
        self.outbox.next_event()
    }

    fn next_deadline(&self) -> Option<Instant> {
        self.timers.deadline(self.ended)
    }
}

const _: () = {
    fn assert_impls() {
        fn takes<T: Connection>() {}
        takes::<Client>();
        takes::<Server>();
    }
    let _ = assert_impls;
};
