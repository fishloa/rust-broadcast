//! The RTMP 1.0 engines on the engine contract of `broadcast_net::connection`.
//!
//! [`Client`] and [`Server`] own the crate's present [`crate::client::ClientSession`] and
//! [`crate::server::ServerSession`] and drive them, so no protocol message, timer or command
//! is written twice. A command (`send_video`, `reconnect_request`, ...) takes the clock last,
//! queues its bytes for [`Connection::poll`] and returns [`EngineError`] only for a mistake of
//! the caller. What the peer does is `Disconnected(Disconnect)`, the last event of the
//! connection, followed by [`Action::Close`].
//!
//! | The host | calls |
//! |---|---|
//! | connected | [`Client::on_connected`], [`Server::on_connected`] |
//! | received bytes, in pieces of any size | [`Connection::on_data`] |
//! | the connection ended | [`Connection::on_closed`] |
//! | reached [`Connection::next_deadline`] | [`Connection::on_deadline`] |
//! | after any of these | [`Connection::poll`] until `None`, then [`Connection::next_event`] likewise |
//!
//! The client puts C0+C1 on the wire at [`Client::on_connected`]; the server starts its
//! handshake reply when the client's C0+C1 arrives.
//!
//! # Timers
//!
//! Every timer is the caller's [`Timings`], built from a [`Profile`]
//! like the limits are, and runs the way `crate::io::Driver` runs it.
//!
//! - `handshake`: was `Timeouts::handshake` of `crate::io::Driver`: armed at the connection;
//!   cleared when the session opens its stream (`Publishing` for the client, `Connected` for
//!   the server — `RtmpSession::opens_stream`); when it passes, [`Disconnect::Timeout`]
//!   `"handshake"`.
//! - `read_idle`: was `Timeouts::read_idle` of the async adapter: armed when the host waits
//!   (`Connection::on_wait`) if not armed, restarted from the input's time by an input that
//!   produced an event, then, once the media phase began (the server's `Publish` event),
//!   only media bytes restart it. Input that produces no event does not restart it. When it
//!   passes, [`Disconnect::Timeout`] `"read"`.
//!
//! A `Duration::ZERO` turns a timer off: it never fires.
//!
//! # Queued bytes
//!
//! [`Bounds::max_queued_bytes`] bounds the bytes a connection has queued and the host has not
//! polled yet. A command past it is [`EngineError::QueueFull`], and it is refused before the
//! session is touched (the size is an upper bound of what the chunk writer would write), so
//! nothing is encoded and nothing changes in the session. Protocol answers and the session's
//! own messages always go out.
//!
//! # Damage
//!
//! A damage report travels as `ClientEvent::Session(crate::client::ClientEvent::Damage(_))`
//! (the server's likewise), and the configuration's damage policy decides whether one also
//! ends the session ([`Disconnect::Damage`]). Bytes left over in a half-formed message when
//! the host reports the end of the input are reported the same way
//! (`DamageKind::InputTruncated`).
//!
//! # The end of a connection
//!
//! The end is one event, `Disconnected(Disconnect)`, the last event of the connection, and
//! then [`Action::Close`] once the host has read the events. After the end no input is taken as
//! new work: [`Connection::on_data`] is ignored, before and after [`Action::Close`] is taken.
//! [`Connection::on_closed`] says the host closed the connection itself:
//! nothing is sent or closed afterwards, and the events still wait to be read.

use alloc::boxed::Box;
use alloc::collections::VecDeque;
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use core::time::Duration;

use broadcast_core::Profile;
use broadcast_core::damage::Damage;
use broadcast_core::stage::Instant;
use broadcast_net::connection::{Action, Connection};

use crate::RtmpError;
use crate::amf0::Amf0Value;
use crate::chunk::DEFAULT_CHUNK_SIZE_VALUE;
use crate::client::{
    ClientEvent as SessionClientEvent, ClientMode, ClientSession, RtmpClientConfig,
};
use crate::ids::Timestamp;
use crate::server::{RtmpServerConfig, ServerEvent as SessionServerEvent, ServerSession};

/// Every profile: 4 MiB of queued bytes, a burst of keyframes and the answers that came before.
const BOUNDS_MAX_QUEUED_BYTES: usize = 4 << 20;

/// Every profile: 30 s for the handshake, the `Timeouts::handshake` the async adapter used.
const TIMINGS_HANDSHAKE: Duration = Duration::from_secs(30);

/// Every profile: 10 s of silence before a peer is given up, the `Timeouts::read_idle` the
/// async adapter used.
const TIMINGS_READ_IDLE: Duration = Duration::from_secs(10);

/// Upper bound of a chunk header: the one-byte basic header of chunk streams 2..63, the
/// 11-byte Type 0 message header and the 4-byte extended timestamp (an RTMP 1.0 §5.3 header).
const CHUNK_HEADER_BOUND: usize = 1 + 11 + 4;

/// Upper bound of a continuation chunk header: the one-byte basic header and the 4-byte
/// extended timestamp of a Type 3 chunk.
const CONTINUATION_HEADER_BOUND: usize = 1 + 4;

/// Why one RTMP connection ended. The last event of a connection is `Disconnected` with one of
/// these.
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq)]
pub enum Disconnect {
    /// The host said the connection is closed ([`Connection::on_closed`]), or the session
    /// itself ended the stream (`Eof` of a server session).
    Closed,
    /// The peer broke the protocol: the session's own error.
    Protocol(RtmpError),
    /// The peer said nothing for too long.
    Timeout {
        /// What the time was for: `"handshake"` or `"read"`.
        what: &'static str,
    },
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
            Self::Damage(_) => "damage",
        }
    }
}

broadcast_core::impl_spec_display!(Disconnect);

/// The caller's bounds of one engine, on top of the session's own limits.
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
/// setter. A `Duration::ZERO` turns a timer off: it never fires.
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Timings {
    /// The handshake must finish inside this, or the connection ends with [`Disconnect::Timeout`]
    /// `"handshake"`. Was `Timeouts::handshake` of `crate::io::Driver`.
    pub handshake: Duration,
    /// The longest wait without a finished batch: input that produces no event does not restart
    /// it, once media has started only media bytes do. A wait that starts with no deadline armed
    /// arms it at that time. When it passes, the connection ends with [`Disconnect::Timeout`]
    /// `"read"`. Was `Timeouts::read_idle` of the async adapter.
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
    #[non_exhaustive]
    NotAllowed {
        /// Which state the command needs.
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
    /// The message cannot be encoded: the session's own error before any byte is queued.
    #[error(transparent)]
    Encode(#[from] RtmpError),
}

/// Something that happened on a client connection, in order.
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq)]
pub enum ClientEvent {
    /// The session's own event.
    Session(SessionClientEvent),
    /// The connection ended; the last event of it. [`Action::Close`] follows from
    /// [`Connection::poll`].
    Disconnected(Disconnect),
}

impl ClientEvent {
    /// A short label of the event.
    #[must_use]
    pub fn name(&self) -> &'static str {
        match self {
            Self::Session(event) => client_session_event_name(event),
            Self::Disconnected(_) => "disconnected",
        }
    }
}

fn client_session_event_name(event: &SessionClientEvent) -> &'static str {
    match event {
        SessionClientEvent::Connected { .. } => "connected",
        SessionClientEvent::StreamCreated { .. } => "stream created",
        SessionClientEvent::Publishing => "publishing",
        SessionClientEvent::Playing { .. } => "playing",
        SessionClientEvent::Media { .. } => "media",
        SessionClientEvent::StreamEnded => "stream ended",
        SessionClientEvent::Error { .. } => "error",
        SessionClientEvent::ReconnectRequest(_) => "reconnect request",
        SessionClientEvent::Closed => "closed",
        SessionClientEvent::Damage(_) => "damage",
    }
}

/// Something that happened on a server connection, in order.
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq)]
pub enum ServerEvent {
    /// The session's own event.
    Session(SessionServerEvent),
    /// The connection ended; the last event of it. [`Action::Close`] follows from
    /// [`Connection::poll`].
    Disconnected(Disconnect),
}

impl ServerEvent {
    /// A short label of the event.
    #[must_use]
    pub fn name(&self) -> &'static str {
        match self {
            Self::Session(event) => server_session_event_name(event),
            Self::Disconnected(_) => "disconnected",
        }
    }
}

fn server_session_event_name(event: &SessionServerEvent) -> &'static str {
    match event {
        SessionServerEvent::Connected { .. } => "connected",
        SessionServerEvent::Publish { .. } => "publish",
        SessionServerEvent::Media { .. } => "media",
        SessionServerEvent::Eof => "eof",
        SessionServerEvent::Unsupported { .. } => "unsupported",
        SessionServerEvent::Damage(_) => "damage",
    }
}

/// Where a connection is in its life: the one field that says whether it is over.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Phase {
    /// Not connected yet: `on_connected` has not been called.
    Idle,
    /// The connection is up.
    Open,
    /// The connection ended and `Disconnected` is queued. `close` is true when the engine
    /// ended it and [`Action::Close`] is still to be given; false when the host said it closed
    /// the connection and nothing is left to close.
    Ended { close: bool },
    /// [`Action::Close`] was handed out: nothing more is taken, sent or told.
    Closed,
}

impl Phase {
    const fn is_open(self) -> bool {
        matches!(self, Self::Open)
    }

    const fn is_over(self) -> bool {
        !matches!(self, Self::Idle | Self::Open)
    }
}

/// What one engine has to send and to tell, until the host takes it. One type for the client
/// and the server.
#[derive(Debug)]
struct Outbox<E> {
    sends: VecDeque<Vec<u8>>,
    /// Bytes in `sends` that the host has not polled yet.
    queued: usize,
    events: VecDeque<E>,
    phase: Phase,
}

impl<E> Outbox<E> {
    const fn new() -> Self {
        Self {
            sends: VecDeque::new(),
            queued: 0,
            events: VecDeque::new(),
            phase: Phase::Idle,
        }
    }

    const fn phase(&self) -> Phase {
        self.phase
    }

    fn push_send(&mut self, bytes: Vec<u8>) {
        if bytes.is_empty() {
            return;
        }
        self.queued += bytes.len();
        self.sends.push_back(bytes);
    }

    fn push_event(&mut self, event: E) {
        if self.phase.is_open() {
            self.events.push_back(event);
        }
    }

    /// Ends the connection once (`event` carries the reason): the last event, then
    /// [`Action::Close`] once the host has read the events.
    fn end(&mut self, event: E) {
        if self.phase.is_open() {
            self.phase = Phase::Ended { close: true };
            self.events.push_back(event);
        }
    }

    /// The host said the connection is closed: nothing is sent or closed any more. When the
    /// engine had not ended it, `event` is the end, told once; when it had, the pending Close
    /// is only cancelled. The events from before stay.
    fn end_by_host(&mut self, event: impl FnOnce() -> E) {
        match self.phase {
            Phase::Idle | Phase::Open => {
                self.phase = Phase::Ended { close: false };
                self.events.push_back(event());
            }
            Phase::Ended { .. } => self.phase = Phase::Ended { close: false },
            Phase::Closed => {}
        }
        self.sends.clear();
        self.queued = 0;
    }

    fn poll(&mut self) -> Option<Action<Vec<u8>>> {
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

    fn next_event(&mut self) -> Option<E> {
        self.events.pop_front()
    }
}

/// The timers of one connection, as the async adapter's `Clock` kept them.
#[derive(Debug)]
struct Timers {
    timings: Timings,
    /// Armed at the connection until the handshake is over (`Session::handshake_done`).
    handshake_due: Option<Instant>,
    /// Time without a finished batch: armed at the connection and at a wait that starts
    /// unarmed (`on_wait`); cleared by an input that produced an event, then once the media
    /// phase began by media bytes only.
    idle_due: Option<Instant>,
    /// Set once the media phase began: from then on only media bytes restart `idle_due`.
    media_phase: bool,
    /// The media byte count at the last look.
    media_mark: u64,
}

impl Timers {
    const fn new(timings: Timings) -> Self {
        Self {
            timings,
            handshake_due: None,
            idle_due: None,
            media_phase: false,
            media_mark: 0,
        }
    }

    fn deadline(&self, over: bool) -> Option<Instant> {
        if over {
            return None;
        }
        match (self.handshake_due, self.idle_due) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        }
    }

    /// `true` when a timer passed and ended the connection with `reason`.
    fn on_deadline<E>(
        &mut self,
        now: Instant,
        outbox: &mut Outbox<E>,
        reason: fn(&'static str) -> E,
    ) -> bool {
        if !outbox.phase().is_open() {
            return false;
        }
        if self.handshake_due.is_some_and(|due| now >= due) {
            self.handshake_due = None;
            self.idle_due = None;
            outbox.end(reason("handshake"));
            return true;
        }
        if self.idle_due.is_some_and(|due| now >= due) {
            self.handshake_due = None;
            self.idle_due = None;
            outbox.end(reason("read"));
            return true;
        }
        false
    }

    /// The connection is up at `now`: the handshake timer starts from here.
    fn connected(&mut self, now: Instant) {
        self.handshake_due = arm(now, self.timings.handshake);
        self.idle_due = arm(now, self.timings.read_idle);
    }

    /// A wait for the peer starts at `now` if no idle deadline is armed: the adapter's
    /// `idle_deadline.get_or_insert_with(|| now + read_idle)` before a read.
    fn wait(&mut self, now: Instant) {
        if self.idle_due.is_none() && !self.timings.read_idle.is_zero() {
            self.idle_due = now.checked_add(self.timings.read_idle);
        }
    }

    /// Events came out of one piece of input: `opened` clears the handshake bound; an input
    /// that produced an event before the media phase clears the read wait (the next wait arms
    /// it from its own time), input that produced none leaves it running; once the media phase
    /// began, only media bytes clear it.
    fn events_came<E>(&mut self, events: &[E], opened: bool, starts_media: bool, media: u64) {
        if opened {
            self.handshake_due = None;
        }
        let media_grew = media > self.media_mark;
        self.media_mark = media;
        let restart = if self.media_phase {
            media_grew
        } else {
            !events.is_empty()
        };
        let entering_media = !self.media_phase && starts_media;
        self.media_phase |= starts_media;
        if restart || entering_media {
            self.idle_due = None;
        }
    }
}

fn arm(now: Instant, duration: Duration) -> Option<Instant> {
    if duration.is_zero() {
        return None;
    }
    now.checked_add(duration)
}

/// The most bytes the chunk writer writes for a message payload of `payload` bytes at chunk
/// size `chunk`: a Type 0 first chunk with its header and extended timestamp, then Type 3
/// continuation chunks of a basic header and extended timestamp.
fn encoded_upper_bound(payload: usize, chunk: usize) -> usize {
    let chunk = chunk.max(1);
    let continuations = payload.div_ceil(chunk);
    payload
        .saturating_add(CHUNK_HEADER_BOUND)
        .saturating_add(continuations.saturating_mul(CONTINUATION_HEADER_BOUND))
}

/// The chunk size used for the upper bound: the writer starts at the 128-byte default and
/// takes the configured size at `connect`, so the smaller of the two bounds both.
fn chunk_for_bound(configured: u32) -> usize {
    usize::try_from(configured.min(DEFAULT_CHUNK_SIZE_VALUE)).unwrap_or(usize::MAX)
}

/// The session behind one engine: the present [`ClientSession`] or [`ServerSession`], with
/// what the engine has to know of it. One place for the code the two engines share.
trait Session {
    type SessionEvent;
    type EngineEvent;

    fn handle_data(
        &mut self,
        input: &[u8],
    ) -> Result<(Vec<u8>, Vec<Self::SessionEvent>), RtmpError>;
    fn wrap(event: Self::SessionEvent) -> Self::EngineEvent;
    /// Whether the event says the handshake is over: `Connected` on both sides. `io.rs` clears
    /// its handshake deadline on `RtmpSession::opens_stream` instead, which is `Publishing` for
    /// the client; a playing client never sees that event, and its handshake is over anyway
    /// when the server accepts `connect`.
    fn handshake_done(event: &Self::SessionEvent) -> bool;
    /// Whether the event ends the stream from the session's side (`ServerEvent::Eof`).
    fn is_eof(event: &Self::SessionEvent) -> bool;
    /// Whether the event begins the media phase (`ServerEvent::Publish`).
    fn starts_media(event: &Self::SessionEvent) -> bool;
    fn media_bytes(&self) -> u64;
    /// Bytes buffered from the peer that have not yet formed a message.
    fn pending(&self) -> usize;
    fn damage_policy(&self) -> &broadcast_core::damage::DamagePolicy;
    /// The session's own event for a damage report.
    fn damage_event(damage: Box<Damage>) -> Self::SessionEvent;
    fn disconnected(reason: Disconnect) -> Self::EngineEvent;
}

impl Session for ClientSession {
    type SessionEvent = SessionClientEvent;
    type EngineEvent = ClientEvent;

    fn handle_data(
        &mut self,
        input: &[u8],
    ) -> Result<(Vec<u8>, Vec<SessionClientEvent>), RtmpError> {
        ClientSession::handle_data(self, input)
    }

    fn wrap(event: SessionClientEvent) -> ClientEvent {
        ClientEvent::Session(event)
    }

    fn handshake_done(event: &SessionClientEvent) -> bool {
        matches!(event, SessionClientEvent::Connected { .. })
    }

    fn is_eof(event: &SessionClientEvent) -> bool {
        matches!(event, SessionClientEvent::Closed)
    }

    fn starts_media(event: &SessionClientEvent) -> bool {
        matches!(
            event,
            SessionClientEvent::Publishing | SessionClientEvent::Playing { .. }
        )
    }

    fn media_bytes(&self) -> u64 {
        self.media_bytes_received()
    }

    fn pending(&self) -> usize {
        ClientSession::pending_len(self)
    }

    fn damage_policy(&self) -> &broadcast_core::damage::DamagePolicy {
        ClientSession::damage_policy(self)
    }

    fn damage_event(damage: Box<Damage>) -> SessionClientEvent {
        SessionClientEvent::Damage(damage)
    }

    fn disconnected(reason: Disconnect) -> ClientEvent {
        ClientEvent::Disconnected(reason)
    }
}

impl Session for ServerSession {
    type SessionEvent = SessionServerEvent;
    type EngineEvent = ServerEvent;

    fn handle_data(
        &mut self,
        input: &[u8],
    ) -> Result<(Vec<u8>, Vec<SessionServerEvent>), RtmpError> {
        ServerSession::handle_data(self, input)
    }

    fn wrap(event: SessionServerEvent) -> ServerEvent {
        ServerEvent::Session(event)
    }

    fn handshake_done(event: &SessionServerEvent) -> bool {
        matches!(event, SessionServerEvent::Connected { .. })
    }

    fn is_eof(event: &SessionServerEvent) -> bool {
        matches!(event, SessionServerEvent::Eof)
    }

    fn starts_media(event: &SessionServerEvent) -> bool {
        matches!(event, SessionServerEvent::Publish { .. })
    }

    fn media_bytes(&self) -> u64 {
        self.media_bytes_received()
    }

    fn pending(&self) -> usize {
        ServerSession::pending_len(self)
    }

    fn damage_policy(&self) -> &broadcast_core::damage::DamagePolicy {
        ServerSession::damage_policy(self)
    }

    fn damage_event(damage: Box<Damage>) -> SessionServerEvent {
        SessionServerEvent::Damage(damage)
    }

    fn disconnected(reason: Disconnect) -> ServerEvent {
        ServerEvent::Disconnected(reason)
    }
}

/// One connection of an engine: the session, what is queued, the timers and where the
/// connection is in its life. The code the client and the server share.
#[derive(Debug)]
struct Engine<S: Session> {
    session: S,
    outbox: Outbox<S::EngineEvent>,
    timers: Timers,
    bounds: Bounds,
}

impl<S: Session> Engine<S> {
    const fn new(session: S, timings: Timings, bounds: Bounds) -> Self {
        Self {
            session,
            outbox: Outbox::new(),
            timers: Timers::new(timings),
            bounds,
        }
    }

    const fn phase(&self) -> Phase {
        self.outbox.phase()
    }

    fn end(&mut self, reason: Disconnect) {
        if self.outbox.phase().is_open() {
            self.timers.handshake_due = None;
            self.timers.idle_due = None;
            self.outbox.end(S::disconnected(reason));
        }
    }

    /// The connection is up at `now`: the timers start, and the wait for the peer's first
    /// input counts from here.
    fn connected(&mut self, now: Instant) {
        self.outbox.set_open();
        self.timers.connected(now);
    }

    /// Queues bytes the session already encoded (an answer, or a command that passed the
    /// bound check).
    fn push_send(&mut self, bytes: Vec<u8>) {
        self.outbox.push_send(bytes);
    }

    fn data(&mut self, data: &[u8], _now: Instant) {
        if self.outbox.phase() != Phase::Open {
            return;
        }
        let media_before = self.session.media_bytes();
        match self.session.handle_data(data) {
            Ok((out, events)) => {
                self.outbox.push_send(out);
                let opened = events.iter().any(S::handshake_done);
                let starts_media = events.iter().any(S::starts_media);
                let eof = events.iter().any(S::is_eof);
                let converted: Vec<S::EngineEvent> = events.into_iter().map(S::wrap).collect();
                self.timers.events_came(
                    &converted,
                    opened,
                    starts_media,
                    self.session.media_bytes().max(media_before),
                );
                for event in converted {
                    self.outbox.push_event(event);
                }
                if eof {
                    self.end(Disconnect::Closed);
                }
            }
            Err(error) => {
                self.end_from_error(error);
            }
        }
    }

    fn queued(&self) -> usize {
        self.outbox.queued
    }

    fn closed(&mut self) {
        if self.outbox.phase().is_over() {
            self.outbox.cancel_close();
            return;
        }
        if self.outbox.phase() == Phase::Idle {
            return;
        }
        if self.session.pending() > 0 {
            let damage = crate::damage::truncated();
            match self.session.damage_policy().admit(damage) {
                Ok(damage) => self
                    .outbox
                    .push_event(S::wrap(S::damage_event(Box::new(damage)))),
                Err(error) => {
                    let damage = error.into_damage();
                    self.outbox
                        .end_by_host(|| S::disconnected(Disconnect::Damage(Box::new(damage))));
                    return;
                }
            }
        }
        self.timers.handshake_due = None;
        self.timers.idle_due = None;
        self.outbox
            .end_by_host(|| S::disconnected(Disconnect::Closed));
    }

    fn deadline(&mut self, now: Instant) {
        let reason = |what: &'static str| S::disconnected(Disconnect::Timeout { what });
        self.timers.on_deadline(now, &mut self.outbox, reason);
    }

    fn on_wait(&mut self, now: Instant) {
        if self.outbox.phase().is_open() {
            self.timers.wait(now);
        }
    }

    fn next_deadline(&self) -> Option<Instant> {
        self.timers.deadline(self.outbox.phase().is_over())
    }

    fn poll(&mut self) -> Option<Action<Vec<u8>>> {
        self.outbox.poll()
    }

    fn next_event(&mut self) -> Option<S::EngineEvent> {
        self.outbox.next_event()
    }

    fn end_from_error(&mut self, error: RtmpError) {
        match error {
            RtmpError::Damage(error) => {
                let damage = error.into_damage();
                self.end(Disconnect::Damage(Box::new(damage)));
            }
            other => self.end(Disconnect::Protocol(other)),
        }
    }
}

impl<S> Outbox<S> {
    fn set_open(&mut self) {
        self.phase = Phase::Open;
    }

    fn cancel_close(&mut self) {
        if matches!(self.phase, Phase::Ended { close: true }) {
            self.phase = Phase::Ended { close: false };
        }
        self.sends.clear();
        self.queued = 0;
    }
}

/// The bound check a command makes before the session is asked to encode its bytes.
fn fits(queued: usize, bytes: usize, bounds: Bounds) -> Result<(), EngineError> {
    if queued.saturating_add(bytes) > bounds.max_queued_bytes {
        return Err(EngineError::QueueFull {
            limit: bounds.max_queued_bytes,
        });
    }
    Ok(())
}

/// The RTMP client engine on the engine contract.
///
/// It owns a [`ClientSession`] and uses it for every byte: [`on_connected`](Self::on_connected)
/// queues C0+C1 with [`ClientSession::start`], [`Connection::on_data`] feeds the session and
/// queues its answers, and the commands queue the session's bytes.
#[derive(Debug)]
pub struct Client {
    engine: Engine<ClientSession>,
    /// The length of the stream key, for the size of the closing commands before they are
    /// encoded (the key itself is only in the session).
    stream_key_len: usize,
    /// The chunk size the writer uses for the bound of an encoded message.
    chunk: usize,
}

impl Client {
    /// An engine over `config`, the caller's `timings` and `bounds`.
    #[must_use]
    pub fn new(config: RtmpClientConfig, timings: Timings, bounds: Bounds) -> Self {
        let stream_key_len = config.stream_key.len();
        let chunk = chunk_for_bound(config.chunk_size);
        Self {
            engine: Engine::new(ClientSession::new(config), timings, bounds),
            stream_key_len,
            chunk,
        }
    }

    /// The session this engine owns, for a query.
    #[must_use]
    pub fn session(&self) -> &ClientSession {
        &self.engine.session
    }

    /// The session this engine owns, for a query of the server's capabilities and the
    /// message encoders that do not queue through the engine (`encode_*` of the async adapter).
    pub fn session_mut(&mut self) -> &mut ClientSession {
        &mut self.engine.session
    }

    /// Be a playing client instead of a publishing one. Only before
    /// [`on_connected`](Self::on_connected).
    #[must_use]
    pub fn with_mode(mut self, mode: ClientMode) -> Self {
        self.engine.session.set_mode(mode);
        self
    }

    /// The mode of this client.
    #[must_use]
    pub fn mode(&self) -> ClientMode {
        self.engine.session.mode()
    }

    /// Whether the session is publishing.
    #[must_use]
    pub fn is_publishing(&self) -> bool {
        self.engine.session.is_publishing()
    }

    /// Whether there is an open connection.
    #[must_use]
    pub fn is_connected(&self) -> bool {
        self.engine.phase().is_open()
    }

    /// The connection is up at `now`: C0+C1 is queued for the next `poll` and the handshake
    /// timer starts from `now`.
    ///
    /// # Errors
    /// [`EngineError::NotAllowed`] when this engine was connected before or its connection
    /// ended.
    pub fn on_connected(&mut self, now: Instant) -> Result<(), EngineError> {
        if self.engine.phase() != Phase::Idle {
            return Err(EngineError::NotAllowed {
                what: "on_connected needs a connection this engine has not used",
            });
        }
        self.engine.connected(now);
        let c0c1 = self.engine.session.start();
        self.engine.push_send(c0c1);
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
        self.room_for_payload(data.len())?;
        let bytes = self.engine.session.send_audio(timestamp, data)?;
        self.engine.push_send(bytes);
        let _ = now;
        Ok(())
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
        self.room_for_payload(data.len())?;
        let bytes = self.engine.session.send_video(timestamp, data)?;
        self.engine.push_send(bytes);
        let _ = now;
        Ok(())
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
        let payload = crate::flv::set_data_frame_body(metadata)?;
        fits(
            self.engine.queued(),
            encoded_upper_bound(payload.len(), self.chunk),
            self.engine.bounds,
        )?;
        let bytes = self.engine.session.send_metadata(metadata)?;
        self.engine.push_send(bytes);
        let _ = now;
        Ok(())
    }

    /// Queue already-framed bytes as they are (an `encode_*` output, or a message of
    /// [`crate::flv::publish_open`]), on an open connection.
    ///
    /// # Errors
    /// [`EngineError::NotAllowed`] when the connection is not open or has ended,
    /// [`EngineError::QueueFull`] over [`Bounds::max_queued_bytes`].
    pub fn write_frame(&mut self, bytes: Vec<u8>, now: Instant) -> Result<(), EngineError> {
        if !self.engine.phase().is_open() {
            return Err(EngineError::NotAllowed {
                what: "write_frame needs an open connection",
            });
        }
        fits(self.engine.queued(), bytes.len(), self.engine.bounds)?;
        self.engine.push_send(bytes);
        let _ = now;
        Ok(())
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
        let payload = match message {
            crate::flv::PublishMessage::Metadata(payload) => payload.len(),
            crate::flv::PublishMessage::SequenceHeader { body, .. } => body.len(),
        };
        self.room_for_payload(payload)?;
        let bytes = self.engine.session.send_publish_message(message)?;
        self.engine.push_send(bytes);
        let _ = now;
        Ok(())
    }

    /// Queue the closing commands (`FCUnpublish`, `deleteStream`). The session is then no
    /// longer publishing. Only once publishing.
    ///
    /// # Errors
    /// [`EngineError::NotAllowed`] unless the session is publishing, [`EngineError::QueueFull`]
    /// over the bound, [`EngineError::Encode`] for a command the chunk writer refuses.
    pub fn close_publish(&mut self, now: Instant) -> Result<(), EngineError> {
        self.check_publishing()?;
        // The size of the two commands, before the session builds them: the stream key has the
        // same encoded length as any string of its length.
        let name = alloc::string::String::from("k").repeat(self.stream_key_len);
        let unpublish = crate::amf0::Command {
            name: crate::client::CMD_FC_UNPUBLISH.to_string(),
            transaction_id: 0.0,
            arguments: alloc::vec![Amf0Value::Null, Amf0Value::String(name),],
        };
        let delete = crate::amf0::Command {
            name: crate::client::CMD_DELETE_STREAM.to_string(),
            transaction_id: 0.0,
            arguments: alloc::vec![Amf0Value::Null, Amf0Value::Number(0.0)],
        };
        let upper = encoded_upper_bound(unpublish.to_body()?.len(), self.chunk)
            .saturating_add(encoded_upper_bound(delete.to_body()?.len(), self.chunk));
        fits(self.engine.queued(), upper, self.engine.bounds)?;
        let bytes = self.engine.session.close_publish()?;
        self.engine.push_send(bytes);
        let _ = now;
        Ok(())
    }

    fn check_publishing(&self) -> Result<(), EngineError> {
        if self.engine.phase().is_over() {
            return Err(EngineError::NotAllowed {
                what: "the connection has ended",
            });
        }
        if !self.engine.session.is_publishing() {
            return Err(EngineError::NotAllowed {
                what: "this command requires the Publishing state",
            });
        }
        Ok(())
    }

    /// Checks the room for a message whose payload takes `payload` bytes, before the session
    /// is asked to encode it.
    fn room_for_payload(&self, payload: usize) -> Result<(), EngineError> {
        self.check_publishing()?;
        fits(
            self.engine.queued(),
            encoded_upper_bound(payload, self.chunk),
            self.engine.bounds,
        )
    }
}

impl Connection for Client {
    type Event = ClientEvent;
    type Bytes = Vec<u8>;

    fn on_data(&mut self, data: &[u8], now: Instant) {
        self.engine.data(data, now);
    }

    fn on_closed(&mut self, now: Instant) {
        let _ = now;
        self.engine.closed();
    }

    fn on_deadline(&mut self, now: Instant) {
        self.engine.deadline(now);
    }

    fn poll(&mut self, _now: Instant) -> Option<Action<Vec<u8>>> {
        self.engine.poll()
    }

    fn next_event(&mut self) -> Option<ClientEvent> {
        self.engine.next_event()
    }

    fn next_deadline(&self) -> Option<Instant> {
        self.engine.next_deadline()
    }

    fn queued(&self) -> usize {
        self.engine.queued()
    }

    fn on_wait(&mut self, now: Instant) {
        self.engine.on_wait(now);
    }
}

/// The RTMP server engine on the engine contract.
///
/// It owns a [`ServerSession`] and uses it for every byte. The RTMP server side speaks first
/// only after the client's C0+C1 arrives, so [`Server::on_data`](Connection::on_data) answers
/// it; [`Server::on_connected`] starts the timers.
#[derive(Debug)]
pub struct Server {
    engine: Engine<ServerSession>,
    chunk: usize,
}

impl Server {
    /// An engine over `config`, the caller's `timings` and `bounds`.
    #[must_use]
    pub fn new(config: RtmpServerConfig, timings: Timings, bounds: Bounds) -> Self {
        let chunk = chunk_for_bound(config.chunk_size);
        Self {
            engine: Engine::new(ServerSession::new(config), timings, bounds),
            chunk,
        }
    }

    /// The session this engine owns, for a query.
    #[must_use]
    pub fn session(&self) -> &ServerSession {
        &self.engine.session
    }

    /// Whether there is an open connection.
    #[must_use]
    pub fn is_connected(&self) -> bool {
        self.engine.phase().is_open()
    }

    /// The connection is up at `now`: the timers start from `now`.
    ///
    /// # Errors
    /// [`EngineError::NotAllowed`] when this engine was connected before or its connection
    /// ended.
    pub fn on_connected(&mut self, now: Instant) -> Result<(), EngineError> {
        if self.engine.phase() != Phase::Idle {
            return Err(EngineError::NotAllowed {
                what: "on_connected needs a connection this engine has not used",
            });
        }
        self.engine.connected(now);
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
        if self.engine.phase().is_over() {
            return Err(EngineError::NotAllowed {
                what: "the connection has ended",
            });
        }
        let command = crate::amf0::Command {
            name: "onStatus".to_string(),
            transaction_id: 0.0,
            arguments: alloc::vec![Amf0Value::Null, request.info_object()],
        };
        let upper = encoded_upper_bound(command.to_body()?.len(), self.chunk);
        fits(self.engine.queued(), upper, self.engine.bounds)?;
        let bytes = self.engine.session.reconnect_request(request)?;
        self.engine.push_send(bytes);
        let _ = now;
        Ok(())
    }
}

impl Connection for Server {
    type Event = ServerEvent;
    type Bytes = Vec<u8>;

    fn on_data(&mut self, data: &[u8], now: Instant) {
        self.engine.data(data, now);
    }

    fn on_closed(&mut self, now: Instant) {
        let _ = now;
        self.engine.closed();
    }

    fn on_deadline(&mut self, now: Instant) {
        self.engine.deadline(now);
    }

    fn poll(&mut self, _now: Instant) -> Option<Action<Vec<u8>>> {
        self.engine.poll()
    }

    fn next_event(&mut self) -> Option<ServerEvent> {
        self.engine.next_event()
    }

    fn next_deadline(&self) -> Option<Instant> {
        self.engine.next_deadline()
    }

    fn queued(&self) -> usize {
        self.engine.queued()
    }

    fn on_wait(&mut self, now: Instant) {
        self.engine.on_wait(now);
    }
}
