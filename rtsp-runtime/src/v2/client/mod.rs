//! The RTSP 2.0 client engine (RFC 7826): requests, pipelining, the state of each session,
//! keep-alive and reconnection, without a socket and without a clock.
//!
//! The host's side of it, and what works, is described in [`crate::v2`].

mod answer;
mod config;
mod connection;
mod debug;
mod event;
mod incoming;
mod ledger;
mod nonces;
mod read;
mod request;
mod serve;
mod session;

use core::time::Duration;
use std::collections::{BTreeMap, VecDeque};
use std::sync::Arc;

use broadcast_auth::{Authenticator, Credentials, RequestContext};
use broadcast_core::damage::{Damage, DamageKind, Severity};
use broadcast_core::error::{InvalidField, LimitExceeded, WireError};
use broadcast_core::range::ByteRange;
use broadcast_core::stage::Instant;
use broadcast_net::mono_utc::MonoUtc;
use rtsp_types::{Message, Request, Response, Version, headers};
use url::Url;

pub use answer::Answer;
pub use config::ClientConfig;
pub use connection::Security;
pub use event::{
    Action, ChannelOwner, ClientError, Disconnect, Event, RequestId, SessionEnd, SessionKey,
    Withheld,
};
pub use incoming::{Location, Notification, Redirect, RedirectDue, ServerTeardown};
pub use request::{DescribeRequest, ParameterRequest, PlayRequest, SetupRequest};
pub use session::Startup;

use answer::ReadAnswer;
use config::{TLS_SCHEME, request_uri};
use connection::{Connection, Pending, Purpose};
use ledger::Operation;
use nonces::Authenticators;
use request::Headers;
use session::Entry;

use crate::client::{RequestBytes, serialize};
use crate::inlet::Inflow;
use crate::interleaved::{InterleavedFrame, MAGIC as FRAME_MAGIC};
use crate::sdp::same_authority;
use crate::v2::{
    CSeq, Date, Reading, Refusal, RetryAfter, Route, Session, SessionState, SessionToken,
    TransportOffer, TransportSpec,
};
use crate::{Method, StatusCode};

/// The one scheme that does not give the secret to whoever reads the connection.
const DIGEST: &str = "Digest ";

const VALUE: &str = "value";

/// The method that keeps sessions alive (RFC 7826 §10.5).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum KeepAlive {
    /// The recommended one, which every server must have.
    SetParameter,
    /// For a server that refused it all the same.
    Options,
}

/// The client side of RTSP 2.0 for one server: at most one connection at a time, and sessions that
/// outlive it. [`crate::v2`] shows how a host drives it.
///
/// # What it reports
///
/// [`Event::Damage`] says what was left out: junk between messages, a response that no request waits
/// for, a header that is broken or that RFC 7826 makes mandatory and is missing, a `Session` that is
/// not the one asked about, a changed session timeout, a stream whose transport cannot be used, a
/// request of the server that was refused or that lacks what RFC 7826 wants in it, a message cut off by the end of the connection. Playback goes on after each
/// of them, unless [`ClientConfig::with_damage_policy`] says otherwise; the report the policy
/// refuses ends the connection as [`Event::Disconnected`] with [`Disconnect::Damage`]. What cannot
/// be followed any more is a header block or a backlog over the caller's limit, or a message the
/// codec refuses: it ends the connection as [`Event::Disconnected`] with [`Disconnect::Unreadable`]
/// and keeps the sessions. What the host said ended (`on_closed`) is [`Disconnect::Closed`], and a
/// connection that a server abuses past the caller's limits is [`Disconnect::Limit`].
///
/// # The contract
///
/// [`Client`] implements [`broadcast_net::connection::Connection`] (`docs/ENGINES.md`): an input
/// returns no output, an `Err` is a mistake of the caller only, and the end of the connection is
/// one [`Event::Disconnected`], the last event of that connection. `on_closed` and `on_deadline`
/// return nothing; [`poll`](Self::poll) takes the clock and starts the answer timer of a
/// request.
pub struct Client {
    config: ClientConfig,
    credentials: Option<Credentials>,
    authenticators: Authenticators,
    connection: Option<Connection>,
    sessions: BTreeMap<SessionKey, Entry>,
    keep_alive: KeepAlive,
    next_session: u64,
    next_request: u64,
    writes: VecDeque<Outbound>,
    /// How many of `writes` are answers to the server.
    unwritten_answers: usize,
    /// The most sessions there were since the last time none of them waited.
    answered_sessions: usize,
    /// The connection is over and the host is to close it: [`Action::Close`] is still to be polled
    /// once the events before it are read. Not so when the host said that the connection ended.
    close_action: bool,
    events: VecDeque<Event>,
    wall_clock: Option<MonoUtc>,
    /// The host reads the connection. When it does not, no answer is late.
    reading: bool,
    /// Bytes came since the host last started reading.
    heard: bool,
    /// When the host stopped reading.
    paused_at: Option<Instant>,
}

/// Bytes the host has not polled yet.
#[derive(Debug)]
struct Outbound {
    bytes: RequestBytes,
    is_answer: bool,
    /// The `CSeq` of a request that leaves here, whose answer is due one response time from the
    /// moment the host takes it ([`poll`](Client::poll)). `None` for an answer of the client and a
    /// `$` frame.
    sent: Option<CSeq>,
}

/// What ended a connection because of the peer, the network, the time or the caller's damage
/// policy: one reason, told as one [`Event::Disconnected`].
#[derive(Debug)]
enum Failure {
    /// What was received cannot be followed; or a request could not be written or signed.
    Unreadable(Box<crate::Error>),
    /// The server exceeded a limit the caller set (RFC 7826 §10.2, §5.4): the name of the limit is
    /// in [`LimitExceeded::what`].
    Limit(Box<LimitExceeded>),
    /// The damage policy refused a report.
    Refused(crate::Error),
}

/// The limit the caller set that the server exceeded, if that is what `error` is: a message, an
/// inbound backlog or a head over its cap (the framer's and the inlet's limit errors). What cannot
/// be parsed is none of this.
fn limit_of(error: &crate::Error) -> Option<LimitExceeded> {
    use crate::error::MessageParseError;
    let crate::Error::MessageParse { source, .. } = error else {
        return None;
    };
    let (what, limit, value) = match source {
        MessageParseError::TooLarge { at_least, limit } => ("message bytes", *limit, *at_least),
        MessageParseError::Buffered { buffered, limit } => ("inbound bytes", *limit, *buffered),
        MessageParseError::HeaderUnterminated { at_least, limit } => {
            ("head bytes", *limit, *at_least)
        }
        _ => return None,
    };
    Some(LimitExceeded::new(what, wide(limit), wide(value)))
}

impl From<crate::Error> for Failure {
    fn from(error: crate::Error) -> Self {
        if let Some(limit) = limit_of(&error) {
            return Self::Limit(Box::new(limit));
        }
        match error {
            crate::Error::Damage(_) => Self::Refused(error),
            other => Self::Unreadable(Box::new(other)),
        }
    }
}

impl Failure {
    fn into_reason(self) -> Disconnect {
        match self {
            Self::Unreadable(error) => Disconnect::Unreadable(error),
            Self::Limit(limit) => Disconnect::Limit(limit),
            Self::Refused(crate::Error::Damage(error)) => {
                Disconnect::Damage(Box::new(error.into_damage()))
            }
            Self::Refused(error) => Disconnect::Unreadable(Box::new(error)),
        }
    }
}

fn skipped(what: &'static str, why: &'static str, severity: Severity) -> Damage {
    Damage::new(DamageKind::MetadataSkipped, severity, what)
        .with_cause(WireError::InvalidField(InvalidField::new(VALUE, why)))
}

pub(super) fn wide(count: usize) -> u64 {
    count as u64
}

fn within(count: usize, limit: usize, what: &'static str) -> Result<(), ClientError> {
    if count < limit {
        return Ok(());
    }
    let value = wide(count).saturating_add(1);
    Err(LimitExceeded::new(what, wide(limit), value).into())
}

/// How long the server asks to be left alone. A date counts from the `Date` of the same answer, so
/// that only the server's clock matters.
fn wait_of(retry_after: RetryAfter, date: Option<Date>) -> Option<Duration> {
    match retry_after {
        RetryAfter::In(delay) => Some(delay.as_duration()),
        RetryAfter::At(until) => {
            let until = until.timestamp().ok()?;
            let sent = date?.timestamp().ok()?;
            Duration::try_from(until.duration_since(sent)).ok()
        }
    }
}

impl Client {
    /// A client without a connection.
    #[must_use]
    pub fn new(config: ClientConfig) -> Self {
        Self {
            config,
            credentials: None,
            authenticators: Authenticators::default(),
            connection: None,
            sessions: BTreeMap::new(),
            keep_alive: KeepAlive::SetParameter,
            next_session: 0,
            next_request: 0,
            writes: VecDeque::new(),
            unwritten_answers: 0,
            answered_sessions: 0,
            close_action: false,
            events: VecDeque::new(),
            wall_clock: None,
            reading: true,
            heard: false,
            paused_at: None,
        }
    }

    /// The time of day, for the `Date` header, which RFC 7826 §18.21 wants from whoever has a clock.
    /// Until it is set the client sends none. Nothing else depends on it: a wrong clock moves no
    /// deadline. Set it again when the clock of the host is adjusted.
    pub fn set_wall_clock(&mut self, utc: jiff::Timestamp, now: Instant) {
        self.wall_clock = Some(MonoUtc::new(now, utc));
    }

    fn date(&self, now: Instant) -> Option<Date> {
        Date::new(self.wall_clock?.utc_at(now)).ok()
    }

    /// The host stops reading the connection, or reads it again. While it does not, no answer is late
    /// and the connection is not given up, and every session is kept alive at its rhythm, also when
    /// the requests that wait fill the room for them: a keep-alive that nobody can answer yet is not
    /// kept as a request but as a record of its number, in a range with those of the same session
    /// that follow it. One session needs one range for the whole pause; sessions whose keep-alives
    /// alternate need one for each keep-alive, about 80 bytes, until the answers come.
    ///
    /// When reading resumes, what waits in the connection has one response time to arrive, in any
    /// number and order; a second answer to one keep-alive finds no request. Of the answers to one
    /// session's keep-alives that fail, at most one is replayed (after a 401) or replaced (a method
    /// the server lacks). When nothing came in since the host last started reading, the time a request
    /// had is not given again: stopping and starting again, however often, does not keep a dead server
    /// from being found.
    ///
    /// The state belongs to the client, not to a connection: a host that does not read when the
    /// connection is replaced goes on not reading, and calls this with `true` when it does, which
    /// gives what waits on the new connection its response time.
    pub fn set_reading(&mut self, reading: bool, now: Instant) {
        if self.reading == reading {
            return;
        }
        self.reading = reading;
        if !reading {
            self.paused_at = Some(now);
            return;
        }
        let fresh = now.checked_add(self.config.timings.response_timeout);
        let paused_for = self
            .paused_at
            .take()
            .filter(|_| !self.heard)
            .map(|at| now.saturating_duration_since(at));
        self.heard = false;
        if let Some(connection) = &mut self.connection {
            connection.rearm(fresh, paused_for);
        }
    }

    /// What to answer a 401 with. They go to the server of this client only, and on a connection
    /// without TLS only as Digest.
    pub fn set_credentials(&mut self, credentials: Credentials) {
        self.credentials = Some(credentials);
        self.authenticators.clear();
    }

    /// [`set_credentials`](Self::set_credentials), with a challenge this server gave on an earlier
    /// connection, so that the first request answers it already: a server that closes the connection
    /// after each 401 is never answered otherwise.
    ///
    /// # Errors
    /// [`ClientError::Engine`] for a challenge the credentials cannot answer. They are set all the same.
    pub fn set_credentials_for(
        &mut self,
        credentials: Credentials,
        challenge: &str,
    ) -> Result<(), ClientError> {
        self.set_credentials(credentials.clone());
        let fresh =
            Authenticator::from_challenge(challenge, credentials).map_err(crate::Error::from)?;
        let most = self.config.limits.transport.max_auth_challenges;
        self.authenticators.adopt(challenge, fresh, most);
        Ok(())
    }

    // --- Queries ------------------------------------------------------------

    /// Whether there is a connection.
    #[must_use]
    pub const fn is_connected(&self) -> bool {
        self.connection.is_some()
    }

    /// The sessions that have not ended.
    pub fn sessions(&self) -> impl Iterator<Item = SessionKey> + '_ {
        self.sessions.keys().copied()
    }

    /// The state the server is believed to have the session in, from its answers. `None` for a
    /// session that ended.
    #[must_use]
    pub fn state(&self, session: SessionKey) -> Option<SessionState> {
        Some(self.sessions.get(&session)?.ledger.believed().state)
    }

    /// The URIs of the streams that were set up, in order.
    #[must_use]
    pub fn streams(&self, session: SessionKey) -> Vec<Url> {
        let streams = self
            .sessions
            .get(&session)
            .map(|entry| entry.ledger.believed().streams);
        let streams = streams.unwrap_or_default();
        streams.iter().map(|uri| Url::clone(uri)).collect()
    }

    /// The identifier the server gave the session.
    #[must_use]
    pub fn session_id(&self, session: SessionKey) -> Option<&SessionToken> {
        self.sessions.get(&session)?.id.as_ref()
    }

    /// How long the server keeps the session without a sign of life.
    #[must_use]
    pub fn session_timeout(&self, session: SessionKey) -> Option<Duration> {
        Some(self.sessions.get(&session)?.timeout())
    }

    /// Whose media comes on an interleaved channel now. A frame has its owner in
    /// [`Event::Media`], which may be another by the time the event is read.
    #[must_use]
    pub fn channel_owner(&self, channel: u8) -> Option<ChannelOwner> {
        self.connection.as_ref()?.channels.get(&channel).cloned()
    }

    // --- Output -------------------------------------------------------------

    /// The next thing the host has to do with the connection. [`Action::Close`] waits until
    /// [`next_event`](Self::next_event) has nothing left.
    ///
    /// It takes the clock because the time a request leaves here is the time its answer timer
    /// starts from (RFC 7826 §10.4): the engine counts from the moment the host takes the bytes
    /// over, as the server does.
    pub fn poll(&mut self, now: Instant) -> Option<Action> {
        if let Some(write) = self.writes.pop_front() {
            self.unwritten_answers -= usize::from(write.is_answer);
            if let (Some(cseq), Some(connection)) = (write.sent, &mut self.connection) {
                connection.mark_sent(cseq, now, self.config.timings.response_timeout);
            }
            return Some(Action::Send(write.bytes));
        }
        if !self.events.is_empty() || !self.close_action {
            return None;
        }
        self.close_action = false;
        Some(Action::Close)
    }

    /// The next thing that happened. They pile up until they are read.
    pub fn next_event(&mut self) -> Option<Event> {
        self.events.pop_front()
    }

    /// When to call [`on_deadline`](Self::on_deadline), at the latest. It may be in the past until
    /// `on_deadline` has dealt with it, and then it is `None` or later than the `now` given. Without a
    /// connection only a redirection of a session can be due, and an [`Action::Close`] still to be
    /// polled never is: that is the host's business through [`poll`](Self::poll).
    #[must_use]
    pub fn next_deadline(&self) -> Option<Instant> {
        let on_connection = self.connection.as_ref().and_then(|c| self.due_on(c));
        on_connection.into_iter().chain(self.redirect_due()).min()
    }

    fn due_on(&self, connection: &Connection) -> Option<Instant> {
        let keep_alive = self
            .sessions
            .values()
            .filter_map(Entry::keep_alive_due)
            .min()
            .filter(|_| self.can_keep_alive(connection));
        let answer = connection.answer_due().filter(|_| self.reading);
        answer.into_iter().chain(keep_alive).min()
    }

    /// A keep-alive of a host that does not read needs no room: it is not kept as a request.
    fn can_keep_alive(&self, connection: &Connection) -> bool {
        !self.reading || self.has_room(connection)
    }

    fn has_room(&self, connection: &Connection) -> bool {
        connection.pending.len() < self.config.limits.transport.max_pending_requests
    }

    // --- Sessions -----------------------------------------------------------

    /// A new session, for the client to begin with. The server hears of it with the first SETUP.
    ///
    /// # Errors
    /// [`ClientError::Limit`] over [`Rtsp2Limits::max_sessions`](crate::v2::Rtsp2Limits::max_sessions).
    pub fn open(&mut self, startup: Startup) -> Result<SessionKey, ClientError> {
        within(
            self.sessions.len(),
            self.config.limits.max_sessions,
            "sessions",
        )?;
        let key = SessionKey(self.next_session);
        self.next_session += 1;
        self.sessions.insert(key, Entry::new(startup));
        Ok(key)
    }

    /// Drops a session without telling the server, which keeps it until it times out. For a session
    /// that was never set up, or that is known to be gone. No event follows.
    ///
    /// A SETUP that is in flight is not taken back. If the server creates a session for it, the client
    /// tears that down.
    ///
    /// Forgetting the last session of a connection that a REDIRECT has taken effect on closes the
    /// connection, as its ending would ([`Disconnect::Redirected`]).
    ///
    /// # Errors
    /// [`ClientError::UnknownSession`]. The session is forgotten all the same; a refusal of the
    /// damage policy about what the connection leaves behind ends it, told as
    /// [`Event::Disconnected`].
    pub fn forget(&mut self, session: SessionKey, _now: Instant) -> Result<(), ClientError> {
        self.entry(session)?;
        self.remove(session);
        self.close_if_left();
        Ok(())
    }

    fn remove(&mut self, session: SessionKey) {
        self.sessions.remove(&session);
        if let Some(connection) = &mut self.connection {
            connection.forget_channels(session, None);
        }
    }

    fn end(&mut self, session: SessionKey, reason: SessionEnd, location: Option<Location>) {
        self.remove(session);
        self.events.push_back(Event::SessionEnded {
            session,
            reason,
            location: location.map(Box::new),
        });
    }

    fn entry(&mut self, session: SessionKey) -> Result<&mut Entry, ClientError> {
        self.sessions
            .get_mut(&session)
            .ok_or(ClientError::UnknownSession(session))
    }

    // --- Requests -----------------------------------------------------------

    /// Asks for the description of `uri`.
    ///
    /// # Errors
    /// Any [`ClientError`]; nothing was sent.
    pub fn describe(
        &mut self,
        uri: &Url,
        request: DescribeRequest,
        now: Instant,
    ) -> Result<RequestId, ClientError> {
        let outgoing = Outgoing {
            headers: request.into_headers(),
            ..Outgoing::new(Method::Describe, None, uri)
        };
        self.request(outgoing, now)
    }

    /// Asks what the server can do, in general or, by the URI, with a resource.
    ///
    /// # Errors
    /// Any [`ClientError`]; nothing was sent.
    pub fn options(
        &mut self,
        session: Option<SessionKey>,
        uri: &Url,
        now: Instant,
    ) -> Result<RequestId, ClientError> {
        let supported = self.config.supported.as_ref().map(ToString::to_string);
        let outgoing = Outgoing {
            headers: supported
                .map(|tags| (headers::SUPPORTED, tags))
                .into_iter()
                .collect(),
            ..Outgoing::new(Method::Options, session, uri)
        };
        self.request(outgoing, now)
    }

    /// Adds the stream `uri` to a session, or changes the transport of one that is in it.
    ///
    /// # Errors
    /// Any [`ClientError`]; nothing was sent.
    pub fn setup(
        &mut self,
        session: SessionKey,
        uri: &Url,
        request: SetupRequest,
        now: Instant,
    ) -> Result<RequestId, ClientError> {
        let (offer, headers) = request.into_parts();
        let outgoing = Outgoing {
            headers,
            offer: Some(offer),
            ..Outgoing::new(Method::Setup, Some(session), uri)
        };
        self.request(outgoing, now)
    }

    /// Starts playback, or changes what is played. `uri` is the aggregate control URI unless the
    /// session has one stream.
    ///
    /// # Errors
    /// Any [`ClientError`]; nothing was sent.
    pub fn play(
        &mut self,
        session: SessionKey,
        uri: &Url,
        request: PlayRequest,
        now: Instant,
    ) -> Result<RequestId, ClientError> {
        let outgoing = Outgoing {
            headers: request.into_headers(),
            ..Outgoing::new(Method::Play, Some(session), uri)
        };
        self.request(outgoing, now)
    }

    /// Stops playback and keeps the session.
    ///
    /// # Errors
    /// Any [`ClientError`]; nothing was sent.
    pub fn pause(
        &mut self,
        session: SessionKey,
        uri: &Url,
        now: Instant,
    ) -> Result<RequestId, ClientError> {
        self.request(Outgoing::new(Method::Pause, Some(session), uri), now)
    }

    /// Ends the session, or takes the stream `uri` out of it, which is possible while it does not
    /// play.
    ///
    /// After a REDIRECT has taken effect on the connection, ending the last session closes it once
    /// the answer is in ([`Disconnect::Redirected`]), however long after: the connection is on its way
    /// out, and a SETUP that RFC 7826 §10.3 would allow next needs a new one.
    ///
    /// # Errors
    /// Any [`ClientError`]; nothing was sent.
    pub fn teardown(
        &mut self,
        session: SessionKey,
        uri: &Url,
        now: Instant,
    ) -> Result<RequestId, ClientError> {
        self.request(Outgoing::new(Method::Teardown, Some(session), uri), now)
    }

    /// Sets parameters of the server, a resource or a session.
    ///
    /// # Errors
    /// Any [`ClientError`]; nothing was sent.
    pub fn set_parameter(
        &mut self,
        session: Option<SessionKey>,
        uri: &Url,
        request: ParameterRequest,
        now: Instant,
    ) -> Result<RequestId, ClientError> {
        let (headers, body) = request.into_parts();
        let outgoing = Outgoing {
            headers,
            body,
            ..Outgoing::new(Method::SetParameter, session, uri)
        };
        self.request(outgoing, now)
    }

    /// Asks for parameters of the server, a resource or a session.
    ///
    /// # Errors
    /// Any [`ClientError`]; nothing was sent.
    pub fn get_parameter(
        &mut self,
        session: Option<SessionKey>,
        uri: &Url,
        request: ParameterRequest,
        now: Instant,
    ) -> Result<RequestId, ClientError> {
        let (headers, body) = request.into_parts();
        let outgoing = Outgoing {
            headers,
            body,
            ..Outgoing::new(Method::GetParameter, session, uri)
        };
        self.request(outgoing, now)
    }

    /// Sends one `$` frame, such as an RTCP report, between the messages. It does not put off the
    /// keep-alive.
    ///
    /// # Errors
    /// [`ClientError::NotConnected`], and [`ClientError::Engine`] above 65535 bytes.
    pub fn send_frame(&mut self, channel: u8, payload: &[u8]) -> Result<(), ClientError> {
        if self.connection.is_none() {
            return Err(ClientError::NotConnected);
        }
        let bytes = InterleavedFrame::slice_to_bytes(channel, payload)?;
        self.push_write(bytes);
        Ok(())
    }

    fn push_write(&mut self, bytes: Vec<u8>) {
        self.writes.push_back(Outbound {
            bytes: RequestBytes::new(bytes),
            is_answer: false,
            sent: None,
        });
    }

    fn request(&mut self, outgoing: Outgoing<'_>, now: Instant) -> Result<RequestId, ClientError> {
        let connection = self.connection.as_ref().ok_or(ClientError::NotConnected)?;
        let uri = Arc::new(request_uri(outgoing.uri)?);
        if !same_authority(&uri, &self.config.server) {
            return Err(ClientError::AnotherServer);
        }
        within(
            connection.pending.len(),
            self.config.limits.transport.max_pending_requests,
            "unanswered requests",
        )?;
        let operation = Operation::of(&outgoing.method);
        if let Some(session) = outgoing.session {
            self.check_session(session, &outgoing.method, operation, &uri)?;
        }

        let request = RequestId(self.next_request);
        let pending = Pending {
            purpose: Purpose::Caller(request),
            method: outgoing.method,
            uri: Arc::clone(&uri),
            session: outgoing.session,
            named: None,
            headers: outgoing.headers,
            body: outgoing.body,
            offer: outgoing.offer,
            auth_retries: 0,
            rest: Vec::new(),
            aggregate: None,
            answer_due: None,
            silent_repeat: false,
        };
        self.send(pending, now)?;
        self.next_request += 1;
        let entry = outgoing.session.and_then(|key| self.sessions.get_mut(&key));
        if let (Some(operation), Some(entry)) = (operation, entry) {
            entry.ledger.sent(request, operation, uri);
        }
        Ok(request)
    }

    /// Whether the session will be able to do it, once what was sent before has succeeded.
    fn check_session(
        &mut self,
        session: SessionKey,
        method: &Method,
        operation: Option<Operation>,
        uri: &Arc<Url>,
    ) -> Result<(), ClientError> {
        let max_streams = self.config.limits.max_streams;
        let entry = self.entry(session)?;
        if operation == Some(Operation::Setup) && entry.may_be_ending() {
            return Err(ClientError::SessionEnding);
        }
        let mut standing = entry.ledger.projected();
        let state = standing.state;
        let possible = match operation {
            Some(operation) => standing.try_apply(operation, uri),
            None if state == SessionState::Init => Err(Refusal::SessionNotFound),
            None => Ok(()),
        };
        possible.map_err(|refusal| ClientError::NotAllowed {
            method: method.clone(),
            state,
            refusal,
        })?;
        if operation == Some(Operation::Setup) {
            let others = entry.ledger.most_streams_with(uri).saturating_sub(1);
            within(others, max_streams, "streams in a session")?;
        }
        let creates_it = operation == Some(Operation::Setup) && state == SessionState::Init;
        if entry.id.is_none() && entry.startup == Startup::Sequential && !creates_it {
            return Err(ClientError::SessionIdPending);
        }
        Ok(())
    }

    fn send(&mut self, pending: Pending, now: Instant) -> Result<(), ClientError> {
        let authorization = self.authorization(&pending)?;
        let written = self.write(&pending, authorization, now)?;
        self.sent(pending, written, now);
        Ok(())
    }

    /// The `Authorization` of a request, `None` when there is no challenge to answer yet, or when it
    /// would give the secret to whoever reads the connection.
    fn authorization(&mut self, pending: &Pending) -> crate::Result<Option<String>> {
        let Some(authenticator) = self.authenticators.current() else {
            return Ok(None);
        };
        let context = RequestContext::new(pending.method.as_str(), pending.uri.as_str())
            .with_body(&pending.body);
        let value = authenticator.authorization(&context)?;
        let is_digest = value
            .get(..DIGEST.len())
            .is_some_and(|scheme| scheme.eq_ignore_ascii_case(DIGEST));
        let is_protected = self
            .connection
            .as_ref()
            .is_some_and(|connection| connection.security == Security::Tls);
        Ok((is_digest || is_protected).then_some(value))
    }

    /// The bytes of a request on the current connection.
    fn write(
        &mut self,
        pending: &Pending,
        authorization: Option<String>,
        now: Instant,
    ) -> Result<Written, ClientError> {
        let date = self.date(now);
        let connection = self.connection.as_mut().ok_or(ClientError::NotConnected)?;
        let cseq = connection.peek_cseq()?;
        let mut request = Request::builder(pending.method.to_wire(), Version::V2_0)
            .request_uri(Url::clone(&pending.uri))
            .header(headers::CSEQ, cseq.to_string())
            .header(headers::USER_AGENT, self.config.user_agent.clone());
        if let Some(date) = date {
            request = request.header(headers::DATE, date.to_string());
        }
        let entry = pending.session.and_then(|key| self.sessions.get_mut(&key));
        let mut named = pending.named.clone();
        if let Some(entry) = entry {
            named.clone_from(&entry.id);
            if named.is_none() && entry.startup == Startup::Pipelined {
                let id = match entry.pipeline {
                    Some(id) => id,
                    None => connection.take_pipeline_id()?,
                };
                entry.pipeline = Some(id);
                request = request.header(headers::PIPELINED_REQUESTS, id.to_string());
            }
        }
        if let Some(id) = &named {
            request = request.header(headers::SESSION, Session::new(id.clone()).to_string());
        }
        for (name, value) in &pending.headers {
            request = request.header(name.clone(), value.clone());
        }
        if let Some(authorization) = authorization {
            request = request.header(headers::AUTHORIZATION, authorization);
        }
        let message = Message::from(request.build(pending.body.clone()));
        Ok(Written {
            cseq,
            named,
            bytes: serialize(&message)?,
        })
    }

    fn sent(&mut self, pending: Pending, written: Written, now: Instant) {
        let reading = self.reading;
        let Some(connection) = &mut self.connection else {
            return;
        };
        let silent = pending
            .session
            .filter(|_| !reading && pending.purpose == Purpose::KeepAlive);
        let entry = pending.session.and_then(|key| self.sessions.get_mut(&key));
        if let Some(entry) = entry {
            match silent {
                Some(_) => entry.sent_silently(now),
                None => entry.sent(written.cseq, now),
            }
        }
        let pending = Pending {
            named: written.named,
            ..pending
        };
        match silent {
            Some(session) => connection.sent_silent(session, written.cseq, &pending),
            None => connection.sent(written.cseq, pending),
        }
        self.writes.push_back(Outbound {
            bytes: RequestBytes::new(written.bytes),
            is_answer: false,
            sent: Some(written.cseq),
        });
    }

    // --- Connections and time -----------------------------------------------

    /// There is a connection to the server. Every session the server has named gets a keep-alive on
    /// it, so that the server knows which connection to use (RFC 7826 §10.4).
    ///
    /// # Errors
    /// [`ClientError::AlreadyConnected`], and [`ClientError::TlsRequired`] when the
    /// connection has no TLS the server or one of the sessions needs. Nothing else fails here: what
    /// the server or the last connection left behind that the damage policy refuses is told as an
    /// [`Event::Disconnected`] of the new connection, which is then already over.
    pub fn on_connected(&mut self, security: Security, now: Instant) -> Result<(), ClientError> {
        if self.connection.is_some() {
            return Err(ClientError::AlreadyConnected);
        }
        let needs_tls = self.config.server.scheme() == TLS_SCHEME
            || self.sessions.values().any(|entry| entry.needs_tls);
        if needs_tls && security != Security::Tls {
            return Err(ClientError::TlsRequired);
        }
        self.close_action = false;
        self.end_redirected(now);
        if let Err(error) = self.discard_writes() {
            self.give_up(Failure::Refused(error));
            return Ok(());
        }
        self.connection = Some(Connection::new(security, &self.config));
        self.send_keep_alives(now);
        Ok(())
    }

    /// The host says that the connection ended: a read of zero bytes, or an error of the transport.
    /// Every request without an answer is an [`Event::Lost`]; none is sent again. A session the
    /// server has not named yet begins anew, the others stay. The host is told once, as
    /// [`Event::Disconnected`] with [`Disconnect::Closed`], and nothing is left to close: the host
    /// closed the connection itself, so no [`Action::Close`] follows.
    ///
    /// When the client had already given the connection up (it pushed [`Event::Disconnected`] and
    /// has an [`Action::Close`] still to be polled), this only cancels that `Close`: no second
    /// event is told.
    ///
    /// Interleaved media belonged to the connection: a SETUP gives the stream a channel on the next.
    /// What the damage policy refuses about a message that was cut off, junk, or frames of
    /// [`send_frame`](Self::send_frame) that were not written ends the connection as well, and the
    /// refusal is the reason in [`Disconnect::Damage`].
    pub fn on_closed(&mut self, _now: Instant) {
        if self.connection.is_none() {
            // The client has ended the connection already (it gave up, or its writer ended): the
            // host is cancelling the Close that followed, and nothing more is told.
            self.close_action = false;
            return;
        }
        let partial = self.holds_partial_message();
        let mut refused = self.end_connection().err();
        if let Some(error) = self.report_cut_off(partial).err() {
            refused.get_or_insert(error);
        }
        if let Some(error) = self.discard_writes().err() {
            refused.get_or_insert(error);
        }
        let reason = match refused {
            Some(error) => Failure::Refused(error).into_reason(),
            None => Disconnect::Closed,
        };
        self.end_as(reason, false);
    }

    fn holds_partial_message(&self) -> bool {
        let connection = self.connection.as_ref();
        connection.is_some_and(Connection::holds_partial_message)
    }

    fn report_cut_off(&mut self, partial: bool) -> crate::Result<()> {
        if !partial {
            return Ok(());
        }
        const MESSAGE: &str = "RTSP message";
        self.report(Damage::new(
            DamageKind::InputTruncated,
            Severity::Degraded,
            MESSAGE,
        ))
    }

    /// Drops what was not written. The requests are lost by themselves, and the answers to the server
    /// are worth nothing to a new connection.
    fn discard_writes(&mut self) -> crate::Result<()> {
        let is_frame = |write: &Outbound| write.bytes.first() == Some(&FRAME_MAGIC);
        let frames = self.writes.drain(..).filter(is_frame).count();
        self.unwritten_answers = 0;
        if frames == 0 {
            return Ok(());
        }
        const FRAME: &str = "interleaved frame";
        self.report(
            Damage::new(DamageKind::MediaUnitDropped, Severity::Degraded, FRAME)
                .with_count(wide(frames)),
        )
    }

    /// Takes the connection out, telling every request that waited as lost. Nothing is refused
    /// here: junk that was received is reported, and a refusal of the policy is the error.
    fn end_connection(&mut self) -> crate::Result<()> {
        let Some(mut connection) = self.connection.take() else {
            return Ok(());
        };
        for (_, pending) in core::mem::take(&mut connection.pending) {
            let Purpose::Caller(request) = pending.purpose else {
                continue;
            };
            if let Some(entry) = pending.session.and_then(|key| self.sessions.get_mut(&key)) {
                entry.ledger.failed(request);
            }
            self.events.push_back(Event::Lost {
                request,
                session: pending.session,
                method: pending.method,
            });
        }
        self.keep_schedule(&connection);
        self.sessions.values_mut().for_each(Entry::disconnected);
        let junk = connection.take_junk();
        self.report_junk(junk)
    }

    /// The connection is over for `reason`: [`Event::Disconnected`] is the last event of the
    /// connection, and [`Action::Close`] follows once the events before it are read when the
    /// client or the server ended the connection (`close`). When the host said that the connection
    /// ended (`!close`), nothing is left to close.
    fn end_as(&mut self, reason: Disconnect, close: bool) {
        self.close_action = close;
        self.events.push_back(Event::Disconnected(reason));
    }

    /// Ends the connection with `failure` as the reason, unless taking the connection out refuses
    /// a report itself: that refusal is then the reason (the first one is the one to tell).
    fn give_up(&mut self, failure: Failure) {
        let refused = self.end_connection().err();
        let reason = match refused {
            Some(error) if !matches!(failure, Failure::Refused(_)) => {
                Failure::Refused(error).into_reason()
            }
            _ => failure.into_reason(),
        };
        self.end_as(reason, true);
    }

    /// Ends the connection for `reason` that is not a failure of the client, telling any refusal
    /// of the policy about what the connection leaves behind instead.
    fn close_with(&mut self, reason: Disconnect) {
        let refused = self.end_connection().err();
        let reason = match refused {
            Some(error) => Failure::Refused(error).into_reason(),
            None => reason,
        };
        self.end_as(reason, true);
    }

    /// Does what is due at `now`: gives up a connection on which a request has waited too long for its
    /// answer, ends the sessions a REDIRECT has set a time for, and keeps the others alive.
    ///
    /// Nothing is refused: a failure of the connection is an [`Event::Disconnected`], and a request
    /// the server refused is a [`Event::KeepAliveRefused`] or a damage report.
    pub fn on_deadline(&mut self, now: Instant) {
        let answer_due = self
            .connection
            .as_ref()
            .and_then(Connection::answer_due)
            .filter(|_| self.reading);
        let gave_up = if answer_due.is_some_and(|due| due <= now) {
            let partial = self.holds_partial_message();
            let refused = self.end_connection().err();
            let report = self.report_cut_off(partial).err();
            Some(match refused.or(report) {
                Some(error) => Failure::from(error).into_reason(),
                None => Disconnect::Unresponsive,
            })
        } else {
            None
        };
        self.end_redirected(now);
        if let Some(reason) = gave_up {
            self.end_as(reason, true);
            return;
        }
        self.close_if_left();
        self.send_keep_alives(now);
    }

    fn send_keep_alives(&mut self, now: Instant) {
        let mut due: Vec<_> = self
            .sessions
            .iter()
            .filter_map(|(key, entry)| Some((entry.keep_alive_due()?, *key)))
            .filter(|(at, _)| *at <= now)
            .collect();
        due.sort_unstable();
        for (_, session) in due {
            if !self
                .connection
                .as_ref()
                .is_some_and(|c| self.can_keep_alive(c))
            {
                break;
            }
            if let Err(error) = self.send_keep_alive(session, now) {
                self.tell_keep_alive_not_sent(session, error);
            }
        }
    }

    /// The client could not send the request that keeps a session alive: the host is told, once
    /// for each failed attempt (docs/ENGINES.md rule 2: what goes wrong inside `on_deadline` or
    /// `on_connected` is an event).
    fn tell_keep_alive_not_sent(&mut self, session: SessionKey, error: ClientError) {
        if matches!(error, ClientError::UnknownSession(_)) {
            return;
        }
        self.events.push_back(Event::KeepAliveNotSent {
            session,
            error: Box::new(error),
        });
    }

    fn send_keep_alive(&mut self, session: SessionKey, now: Instant) -> Result<(), ClientError> {
        let entry = self.entry(session)?;
        entry.tries(now);
        let Some(uri) = entry.control_uri() else {
            return Ok(());
        };
        let method = match self.keep_alive {
            KeepAlive::SetParameter => Method::SetParameter,
            KeepAlive::Options => Method::Options,
        };
        let pending = Pending::own(Purpose::KeepAlive, method, uri, Some(session));
        self.send(pending, now)
    }

    // --- Input --------------------------------------------------------------

    /// Bytes from the server, in pieces of any size. Those that come while [`Action::Close`] is still to
    /// be polled are ignored.
    ///
    /// What is found in them is there as events when this returns. A server can make that many times
    /// more than it sent, as [`crate::v2`] says, so read from the connection in pieces of a bounded size
    /// and read the events in between.
    ///
    /// # Errors
    /// [`ClientError::NotConnected`], a mistake of the caller. What the server sent that cannot be
    /// followed ends the connection with an [`Event::Disconnected`] (the last event, after the
    /// events before it) and [`Action::Close`] for the host.
    pub fn on_data(&mut self, data: &[u8], now: Instant) -> Result<(), ClientError> {
        self.heard |= !data.is_empty();
        let Some(connection) = &mut self.connection else {
            return match self.close_action {
                true => Ok(()),
                false => Err(ClientError::NotConnected),
            };
        };
        connection.push(data);
        if let Err(error) = self.receive(now)
            && self.connection.is_some()
        {
            // The first failure is the one to tell.
            self.give_up(Failure::from(error));
        }
        Ok(())
    }

    fn receive(&mut self, now: Instant) -> crate::Result<()> {
        while let Some(connection) = &mut self.connection {
            let found = connection.next();
            if matches!(found, Ok(None)) {
                return connection.check_backlog();
            }
            let junk = connection.take_junk();
            self.report_junk(junk)?;
            match found? {
                Some(Inflow::Media(frame)) => self.on_frame(frame),
                Some(Inflow::Message(Message::Response(response))) => {
                    self.on_response(response, now)?;
                }
                Some(Inflow::Message(Message::Request(request))) => {
                    self.on_request(&request, now)?
                }
                Some(Inflow::Message(Message::Data(data))) => {
                    let frame = InterleavedFrame::new(data.channel_id(), data.into_body());
                    self.on_frame(frame);
                }
                Some(Inflow::Junk(_)) | None => {}
            }
            self.close_if_left();
            if self.connection.is_none() {
                break;
            }
        }
        Ok(())
    }

    fn on_frame(&mut self, frame: InterleavedFrame) {
        let owner = self.channel_owner(frame.channel);
        self.events.push_back(Event::Media { frame, owner });
    }

    fn report(&mut self, damage: Damage) -> crate::Result<()> {
        let damage = self.config.damage_policy.admit(damage)?;
        self.events.push_back(Event::Damage(Box::new(damage)));
        Ok(())
    }

    fn report_junk(&mut self, junk: Option<ByteRange>) -> crate::Result<()> {
        let Some(range) = junk else {
            return Ok(());
        };
        let junk = Damage::new(DamageKind::Resynchronised, Severity::Degraded, "RTSP junk");
        self.report(junk.with_byte_range(range))
    }

    fn cseq(&self, text: &str) -> Option<CSeq> {
        let parsed = CSeq::parse(text, &self.config.limits.header, Reading::BestEffort);
        parsed.ok().map(|cseq| *cseq.value())
    }

    fn on_response(&mut self, response: Response<Vec<u8>>, now: Instant) -> crate::Result<()> {
        const RESPONSE: &str = "RTSP response";
        let unusable = |why| skipped(RESPONSE, why, Severity::Informational);
        let cseq = response.header(&headers::CSEQ);
        let Some(cseq) = cseq.and_then(|value| self.cseq(value.as_str())) else {
            return self.report(unusable("no usable CSeq"));
        };
        let Some(status) = StatusCode::from_wire(response.status()) else {
            return self.report(unusable("not a status code"));
        };
        let Some(connection) = &mut self.connection else {
            return Ok(());
        };
        let speaks_2_0 = response.version() == Version::V2_0;
        if status.is_informational()
            && speaks_2_0
            && let Some(pending) = connection.pending.get_mut(&cseq)
        {
            pending.answer_due = now.checked_add(self.config.timings.response_timeout);
            if let Purpose::Caller(request) = pending.purpose {
                self.events.push_back(Event::Interim { request, status });
            }
            return Ok(());
        }
        if status.is_informational() && speaks_2_0 && connection.in_run(cseq) {
            return Ok(());
        }
        let (pending, silent) = match connection.pending.remove(&cseq) {
            Some(pending) => (pending, None),
            None => match connection.answer_silent(cseq, !status.is_success()) {
                Some(answer) => (answer.pending, Some((answer.sent_at, answer.run_ended))),
                None => return self.report(unusable("no request waits for it")),
            },
        };
        if let Some(entry) = pending.session.and_then(|key| self.sessions.get_mut(&key)) {
            let succeeded = speaks_2_0 && status.is_success();
            match silent {
                Some((sent_at, run_ended)) => entry.answered_silent(succeeded, sent_at, run_ended),
                None => entry.answered(cseq, succeeded),
            }
            if let (true, Method::Play, Purpose::Caller(request)) =
                (succeeded, &pending.method, pending.purpose)
            {
                entry.played = Some((cseq, request));
            }
        }
        if !speaks_2_0 {
            self.answered_in_1_0(&pending, status);
            return Ok(());
        }
        let pending = if status == StatusCode::Unauthorized {
            match self.answer_challenge(pending, &response, now) {
                Some(pending) => pending,
                None => return Ok(()),
            }
        } else {
            pending
        };
        self.on_answer(pending, response, status, now)
    }

    fn answered_in_1_0(&mut self, pending: &Pending, status: StatusCode) {
        let Purpose::Caller(request) = pending.purpose else {
            if pending.purpose == Purpose::KeepAlive {
                self.tell_keep_alive_refused(pending, status);
            }
            return;
        };
        if let Some(entry) = pending.session.and_then(|key| self.sessions.get_mut(&key)) {
            entry.ledger.failed(request);
        }
        self.events
            .push_back(Event::AnsweredInRtsp1 { request, status });
    }

    /// Whether a request may be sent again after a 401. Not once its session is gone, and not a SETUP
    /// that would arrive behind the TEARDOWN of its session and make another.
    fn is_wanted(&self, pending: &Pending) -> bool {
        let Some(session) = pending.session else {
            return true;
        };
        self.sessions
            .get(&session)
            .is_some_and(|entry| pending.method != Method::Setup || !entry.may_be_ending())
    }

    /// Sends a request again with credentials, or gives it back for its 401 to be reported.
    fn answer_challenge(
        &mut self,
        mut pending: Pending,
        response: &Response<Vec<u8>>,
        now: Instant,
    ) -> Option<Pending> {
        if pending.silent_repeat || crate::auth::refuses_for_good(response, pending.auth_retries) {
            return Some(pending);
        }
        let Some(credentials) = self
            .credentials
            .clone()
            .filter(|_| self.is_wanted(&pending))
        else {
            return Some(pending);
        };
        let limits = &self.config.limits.transport;
        let plan = crate::auth::plan_retry(response, credentials, pending.auth_retries, limits);
        let authorization = match plan {
            Ok(plan) => {
                let challenge = response.header(&headers::WWW_AUTHENTICATE);
                self.authenticators.adopt(
                    challenge.map_or("", |value| value.as_str()),
                    plan.authenticator,
                    limits.max_auth_challenges,
                );
                if !plan.retry {
                    return Some(pending);
                }
                self.authorization(&pending)
            }
            Err(error) => Err(error),
        };
        let withheld = match authorization {
            Ok(Some(authorization)) => {
                let Ok(written) = self.write(&pending, Some(authorization), now) else {
                    return Some(pending);
                };
                pending.auth_retries = pending.auth_retries.saturating_add(1);
                if let Purpose::Caller(request) = pending.purpose
                    && let Some(entry) = pending.session.and_then(|key| self.sessions.get_mut(&key))
                {
                    entry.ledger.sent_again(request);
                }
                self.sent(pending, written, now);
                return None;
            }
            Ok(None) => Withheld::InsecureConnection,
            Err(_) => Withheld::UnusableChallenge,
        };
        if let Purpose::Caller(request) = pending.purpose {
            self.events.push_back(Event::CredentialsWithheld {
                request,
                reason: withheld,
            });
        }
        Some(pending)
    }

    fn on_answer(
        &mut self,
        pending: Pending,
        response: Response<Vec<u8>>,
        status: StatusCode,
        now: Instant,
    ) -> crate::Result<()> {
        let mut read = Answer::read(
            response,
            status,
            &pending.method,
            &pending.uri,
            pending.offer.as_ref(),
            &self.config.limits.header,
        );
        let end = self.settle(&pending, &mut read, now);
        let location = read.answer.location().cloned();

        // The answer is told even when a report about it ends the connection.
        let mut refused = None;
        for report in core::mem::take(&mut read.reports) {
            if let Err(error) = self.report(report) {
                refused.get_or_insert(error);
            }
        }
        if let Purpose::Caller(request) = pending.purpose {
            self.events.push_back(Event::Response {
                request,
                session: pending.session,
                method: pending.method.clone(),
                answer: Box::new(read.answer),
            });
        }
        if let Some((session, reason)) = end {
            if reason == SessionEnd::Redirected && pending.method != Method::Teardown {
                self.leave(session, now);
            }
            let location = location.filter(|_| reason == SessionEnd::Redirected);
            self.end(session, reason, location);
        } else if let Some(id) = self.unwanted(&pending, read.session.as_ref(), status) {
            self.leave_next(Some(id), vec![pending.uri], None, now);
        } else if pending.purpose == Purpose::KeepAlive && !status.is_success() {
            self.keep_alive_refused(&pending, status, now);
        } else if pending.purpose == Purpose::Cleanup {
            let is_over = status == StatusCode::SessionNotFound
                || status.is_success() && read.session.is_none();
            let is_alone_refused = matches!(
                status,
                StatusCode::MethodNotValidInThisState | StatusCode::OnlyAggregateOperationAllowed
            );
            match pending.aggregate {
                Some(aggregate) if is_alone_refused && *aggregate != *pending.uri => {
                    self.leave_next(pending.named, vec![aggregate], None, now);
                }
                _ if !is_over => {
                    self.leave_next(pending.named, pending.rest, pending.aggregate, now);
                }
                _ => {}
            }
        }
        if let Some(error) = refused {
            return Err(error);
        }
        if read.closes {
            self.close_with(Disconnect::ServerCloses);
        }
        Ok(())
    }

    /// The session a pipelined request has made for one that ended meanwhile, by the host or by the
    /// server: the server drops the `Pipelined-Requests` binding with the session (RFC 7826 §18.33), so
    /// the requests behind it begin another, which nobody would know.
    fn unwanted(
        &self,
        pending: &Pending,
        session: Option<&Session>,
        status: StatusCode,
    ) -> Option<SessionToken> {
        let is_gone = pending
            .session
            .is_some_and(|key| !self.sessions.contains_key(&key));
        let may_begin = matches!(pending.method, Method::Setup | Method::Play);
        let id = session?.id();
        let is_new = pending.named.is_none() && self.session_named(id).is_none();
        (is_gone && may_begin && is_new && status.is_success()).then(|| id.clone())
    }

    /// Brings the session up to date with an answer, and says whether that ended it.
    fn settle(
        &mut self,
        pending: &Pending,
        read: &mut ReadAnswer,
        now: Instant,
    ) -> Option<(SessionKey, SessionEnd)> {
        const HEADER: &str = "Session";
        let session = pending.session?;
        // One identifier is one session on the server: two sessions here with it would end together
        // there, and a TEARDOWN of one would end the other.
        let is_taken = read.session.as_ref().is_some_and(|header| {
            let others = self.sessions.iter().filter(|(key, _)| **key != session);
            others
                .into_iter()
                .any(|(_, other)| other.id.as_ref() == Some(header.id()))
        });
        let connection = self.connection.as_ref();
        let is_secure = connection.is_some_and(|connection| connection.security == Security::Tls);
        let entry = self.sessions.get_mut(&session)?;
        let answer = &read.answer;
        let status = answer.status();
        let success = status.is_success();
        let is_setup = pending.method == Method::Setup;

        let mut is_ours = true;
        match (&read.session, &entry.id) {
            (Some(header), None) => {
                let exists = success || !is_setup && status != StatusCode::SessionNotFound;
                if exists && is_taken {
                    is_ours = false;
                    let why = "the identifier of another session";
                    read.reports.push(skipped(HEADER, why, Severity::Degraded));
                } else {
                    entry.id = exists.then(|| header.id().clone());
                    entry.needs_tls = is_secure;
                }
            }
            (Some(header), Some(id)) if header.id() != id => {
                is_ours = false;
                read.reports
                    .push(skipped(HEADER, "another session", Severity::Degraded));
            }
            (None, _)
                if success
                    && matches!(pending.method, Method::Setup | Method::Play | Method::Pause) =>
            {
                let severity = match entry.id {
                    Some(_) => Severity::Informational,
                    None => Severity::Degraded,
                };
                read.reports.push(skipped(HEADER, "missing", severity));
            }
            _ => {}
        }
        if let Some(header) = read.session.as_ref().filter(|_| is_ours && success) {
            match entry.timeout {
                None if is_setup || header.declared_timeout().is_some() => {
                    entry.timeout = Some(header.timeout());
                }
                Some(timeout)
                    if header
                        .declared_timeout()
                        .is_some_and(|declared| declared.as_duration() != timeout) =>
                {
                    read.reports.push(skipped(
                        HEADER,
                        "a changed timeout",
                        Severity::Informational,
                    ));
                }
                _ => {}
            }
        }
        entry.hold_until = match status {
            StatusCode::ServiceUnavailable => answer
                .retry_after()
                .and_then(|retry_after| wait_of(retry_after, answer.date()))
                .and_then(|wait| now.checked_add(wait)),
            _ => None,
        };

        let mut may_outlive = false;
        if let Purpose::Caller(request) = pending.purpose {
            if success && is_ours {
                may_outlive = entry.ledger.may_outlive(request, &pending.uri);
                if matches!(pending.method, Method::Play | Method::Pause)
                    && !entry.ledger.possible_streams().contains(&pending.uri)
                {
                    entry.aggregate = Some(Arc::clone(&pending.uri));
                }
                entry.ledger.accepted(request);
            } else {
                entry.ledger.failed(request);
            }
        }
        if status == StatusCode::SessionNotFound
            && pending.named.is_some()
            && pending.named == entry.id
        {
            return Some((session, SessionEnd::NotFound));
        }
        if answer.is_redirect() && entry.id.is_some() {
            return Some((session, SessionEnd::Redirected));
        }
        // A TEARDOWN that was answered before a request sent earlier.
        let is_over = entry.ledger.is_over();
        if is_over && pending.method != Method::Teardown {
            return Some((session, SessionEnd::TornDown));
        }
        if !success || !is_ours {
            return None;
        }
        let is_there = entry.ledger.believed().streams.contains(&pending.uri);
        match pending.method {
            Method::Setup if !is_there => None,
            Method::Setup => {
                let transport = answer.transport().cloned();
                self.take_channels(session, &pending.uri, transport, &mut read.reports);
                None
            }
            Method::Teardown => {
                if may_outlive && read.session.is_some() && !is_over {
                    if let Some(connection) = &mut self.connection {
                        connection.forget_channels(session, Some(&pending.uri));
                    }
                    return None;
                }
                if read.session.is_some() {
                    read.reports.push(skipped(
                        HEADER,
                        "present although the session ended",
                        Severity::Informational,
                    ));
                }
                Some((session, SessionEnd::TornDown))
            }
            _ => None,
        }
    }

    /// Gives the channels of an answer to a stream. One that another stream has stays there.
    fn take_channels(
        &mut self,
        session: SessionKey,
        uri: &Arc<Url>,
        transport: Option<TransportSpec>,
        reports: &mut Vec<Damage>,
    ) {
        let Some(connection) = &mut self.connection else {
            return;
        };
        connection.forget_channels(session, Some(uri));
        let Some(Route::Interleaved(channels)) = transport.as_ref().map(TransportSpec::route)
        else {
            return;
        };
        for channel in core::iter::once(channels.rtp()).chain(channels.rtcp()) {
            if connection.channels.contains_key(&channel) {
                const CHANNEL: &str = "interleaved channel";
                let cause = InvalidField::new(CHANNEL, "used by another stream");
                reports.push(
                    Damage::new(DamageKind::TrackDropped, Severity::Degraded, CHANNEL)
                        .with_cause(WireError::InvalidField(cause)),
                );
                continue;
            }
            connection.channels.insert(
                channel,
                ChannelOwner {
                    session,
                    uri: Arc::clone(uri),
                },
            );
        }
    }

    /// Tells the server that a redirected session is not wanted any more (RFC 7826 §17.3).
    fn leave(&mut self, session: SessionKey, now: Instant) {
        let Some(entry) = self.sessions.get(&session) else {
            return;
        };
        let (uris, aggregate) = match entry.confirmed_aggregate() {
            Some(aggregate) => (vec![aggregate], None),
            None => (
                entry.ledger.possible_streams(),
                entry.ledger.unconfirmed_aggregate(),
            ),
        };
        self.leave_next(entry.id.clone(), uris, aggregate, now);
    }

    /// Tears down the first of `uris`, and the others after its answer. A server that will not take a
    /// stream down by itself (455 or 460, which is so while a PLAY the client sent has taken effect)
    /// is asked once more with `aggregate`, RFC 7826 App. B. Without a number left to do so, the
    /// server finds out by its timeout.
    fn leave_next(
        &mut self,
        id: Option<SessionToken>,
        mut uris: Vec<Arc<Url>>,
        aggregate: Option<Arc<Url>>,
        now: Instant,
    ) {
        if uris.is_empty() {
            return;
        }
        let uri = uris.remove(0);
        let pending = Pending {
            named: id,
            rest: uris,
            aggregate,
            ..Pending::own(Purpose::Cleanup, Method::Teardown, uri, None)
        };
        let _ = self.send(pending, now);
    }

    /// Whether there was anybody to tell it about.
    fn tell_keep_alive_refused(&mut self, pending: &Pending, status: StatusCode) -> bool {
        let session = pending
            .session
            .filter(|key| self.sessions.contains_key(key));
        self.events
            .extend(session.map(|session| Event::KeepAliveRefused { session, status }));
        session.is_some()
    }

    /// A method the server does not have is replaced at once: only a request that succeeds counts as
    /// a sign of life (RFC 7826 §13.9).
    fn keep_alive_refused(&mut self, pending: &Pending, status: StatusCode, now: Instant) {
        if !self.tell_keep_alive_refused(pending, status) || pending.silent_repeat {
            return;
        }
        let not_supported = status.is_client_error()
            || matches!(
                status,
                StatusCode::NotImplemented | StatusCode::OptionNotSupported
            );
        if pending.method == Method::SetParameter && not_supported {
            self.keep_alive = KeepAlive::Options;
            if let Some(session) = pending.session
                && let Err(error) = self.send_keep_alive(session, now)
            {
                self.tell_keep_alive_not_sent(session, error);
            }
        }
    }
}

struct Outgoing<'u> {
    method: Method,
    session: Option<SessionKey>,
    uri: &'u Url,
    headers: Headers,
    body: Vec<u8>,
    offer: Option<TransportOffer>,
}

impl<'u> Outgoing<'u> {
    const fn new(method: Method, session: Option<SessionKey>, uri: &'u Url) -> Self {
        Self {
            method,
            session,
            uri,
            headers: Headers::new(),
            body: Vec::new(),
            offer: None,
        }
    }
}

/// A request in the form it goes out in.
struct Written {
    cseq: CSeq,
    named: Option<SessionToken>,
    bytes: Vec<u8>,
}

impl broadcast_net::connection::Connection for Client {
    type Event = Event;
    type Bytes = RequestBytes;

    fn on_data(&mut self, data: &[u8], now: Instant) {
        let _ = Client::on_data(self, data, now);
    }

    fn on_closed(&mut self, now: Instant) {
        Client::on_closed(self, now);
    }

    fn on_deadline(&mut self, now: Instant) {
        Client::on_deadline(self, now);
    }

    fn poll(&mut self, now: Instant) -> Option<Action> {
        Client::poll(self, now)
    }

    fn next_event(&mut self) -> Option<Event> {
        Client::next_event(self)
    }

    fn next_deadline(&self) -> Option<Instant> {
        Client::next_deadline(self)
    }

    fn queued(&self) -> usize {
        self.writes.iter().map(|out| out.bytes.len()).sum()
    }
}
