//! The RTSP 2.0 client engine (RFC 7826): requests, pipelining, the state of each session,
//! keep-alive and reconnection, without a socket and without a clock.
//!
//! A [`Client`] talks to one server over at most one connection at a time, and may have several
//! sessions, which outlive the connection. The host
//!
//! 1. opens a connection and says so with [`on_connected`](Client::on_connected),
//! 2. does what [`poll`](Client::poll) returns until it returns nothing, after every call,
//! 3. passes received bytes to [`on_data`](Client::on_data) and the end of the connection to
//!    [`on_closed`](Client::on_closed),
//! 4. calls [`on_deadline`](Client::on_deadline) at [`next_deadline`](Client::next_deadline), and
//! 5. reads [`next_event`](Client::next_event) until it returns nothing.
//!
//! # What this client reports
//!
//! [`Event::Damage`] says what was left out: junk between messages, a response that no request
//! waits for, a header that is broken or that RFC 7826 makes mandatory and is missing, a `Session`
//! that is not the one asked about, a changed session timeout, a stream whose transport cannot be
//! used, a request of the server, a message cut off by the end of the connection. Playback goes on
//! after each of them. What stays an error is a received stream that cannot be followed any more:
//! a header block or a backlog over the caller's limit, and a message the codec refuses.

mod answer;
mod config;
mod connection;
mod event;
mod ledger;
mod request;
mod session;

use core::time::Duration;
use std::collections::{BTreeMap, VecDeque};
use std::sync::Arc;

use broadcast_auth::{Authenticator, Credentials, RequestContext};
use broadcast_core::damage::{Damage, DamageKind, Severity};
use broadcast_core::error::{InvalidField, LimitExceeded, WireError};
use broadcast_core::range::ByteRange;
use broadcast_core::stage::Instant;
use rtsp_types::{Message, Request, Response, Version, headers};
use url::Url;

pub use answer::Answer;
pub use config::ClientConfig;
pub use connection::Security;
pub use event::{
    Action, ChannelOwner, ClientError, Disconnect, Event, RequestId, SessionEnd, SessionKey,
    Withheld,
};
pub use request::{DescribeRequest, ParameterRequest, PlayRequest, SetupRequest};
pub use session::Startup;

use answer::ReadAnswer;
use config::{TLS_SCHEME, request_uri};
use connection::{Connection, Pending, Purpose};
use ledger::Operation;
use request::Headers;
use session::Entry;

use crate::client::{RequestBytes, serialize};
use crate::inlet::Inflow;
use crate::interleaved::InterleavedFrame;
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

/// The client side of RTSP 2.0 for one server. See the [module](self).
#[derive(Debug)]
pub struct Client {
    config: ClientConfig,
    credentials: Option<Credentials>,
    authenticator: Option<Authenticator>,
    connection: Option<Connection>,
    sessions: BTreeMap<SessionKey, Entry>,
    keep_alive: KeepAlive,
    next_session: u64,
    next_request: u64,
    actions: VecDeque<Action>,
    events: VecDeque<Event>,
}

fn skipped(what: &'static str, why: &'static str, severity: Severity) -> Damage {
    Damage::new(DamageKind::MetadataSkipped, severity, what)
        .with_cause(WireError::InvalidField(InvalidField::new(VALUE, why)))
}

fn wide(count: usize) -> u64 {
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
            authenticator: None,
            connection: None,
            sessions: BTreeMap::new(),
            keep_alive: KeepAlive::SetParameter,
            next_session: 0,
            next_request: 0,
            actions: VecDeque::new(),
            events: VecDeque::new(),
        }
    }

    /// What to answer a 401 with. They go to the server of this client only, and on a connection
    /// without TLS only as Digest.
    pub fn set_credentials(&mut self, credentials: Credentials) {
        self.credentials = Some(credentials);
        self.authenticator = None;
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

    /// Whose media comes on an interleaved channel of this connection.
    #[must_use]
    pub fn channel_owner(&self, channel: u8) -> Option<ChannelOwner<'_>> {
        let (session, uri) = self.connection.as_ref()?.channels.get(&channel)?;
        Some(ChannelOwner {
            session: *session,
            uri,
        })
    }

    // --- Output -------------------------------------------------------------

    /// The next thing the host has to do with the connection.
    pub fn poll(&mut self) -> Option<Action> {
        self.actions.pop_front()
    }

    /// The next thing that happened. They pile up until they are read.
    pub fn next_event(&mut self) -> Option<Event> {
        self.events.pop_front()
    }

    /// When to call [`on_deadline`](Self::on_deadline), at the latest. It may be in the past, and stays
    /// what it is until it is dealt with. `None` while nothing is due, which is always so without a
    /// connection.
    #[must_use]
    pub fn next_deadline(&self) -> Option<Instant> {
        let connection = self.connection.as_ref()?;
        let keep_alive = self
            .sessions
            .values()
            .filter_map(Entry::keep_alive_due)
            .min()
            .filter(|_| self.has_room(connection));
        connection.answer_due().into_iter().chain(keep_alive).min()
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
    /// # Errors
    /// [`ClientError::UnknownSession`].
    pub fn forget(&mut self, session: SessionKey) -> Result<(), ClientError> {
        self.entry(session)?;
        self.remove(session);
        Ok(())
    }

    fn remove(&mut self, session: SessionKey) {
        self.sessions.remove(&session);
        if let Some(connection) = &mut self.connection {
            connection.forget_channels(session, None);
        }
    }

    fn end(&mut self, session: SessionKey, reason: SessionEnd, location: Option<Url>) {
        self.remove(session);
        self.events.push_back(Event::SessionEnded {
            session,
            reason,
            location,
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
        self.actions
            .push_back(Action::Write(RequestBytes::new(bytes)));
        Ok(())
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
            answer_due: None,
        };
        self.send(pending, now)?;
        self.next_request += 1;
        let entry = outgoing.session.and_then(|key| self.sessions.get_mut(&key));
        if let (Some(operation), Some(entry)) = (operation, entry) {
            if matches!(operation, Operation::Play | Operation::Pause) {
                entry.control = Some(Arc::clone(&uri));
            }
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
        let mut standing = entry.ledger.projected();
        let state = standing.state;
        let streams = standing.streams.len();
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
        if standing.streams.len() > streams {
            within(streams, max_streams, "streams in a session")?;
        }
        let creates_it = operation == Some(Operation::Setup) && state == SessionState::Init;
        if entry.id.is_none() && entry.startup == Startup::Sequential && !creates_it {
            return Err(ClientError::SessionIdPending);
        }
        Ok(())
    }

    fn send(&mut self, pending: Pending, now: Instant) -> Result<(), ClientError> {
        let authorization = self.authorization(&pending)?;
        let written = self.write(&pending, authorization)?;
        self.sent(pending, written, now);
        Ok(())
    }

    /// The `Authorization` of a request, `None` when there is no challenge to answer yet, or when it
    /// would give the secret to whoever reads the connection.
    fn authorization(&mut self, pending: &Pending) -> crate::Result<Option<String>> {
        let Some(authenticator) = &mut self.authenticator else {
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
    ) -> Result<Written, ClientError> {
        let connection = self.connection.as_mut().ok_or(ClientError::NotConnected)?;
        let cseq = connection.peek_cseq()?;
        let mut request = Request::builder(pending.method.to_wire(), Version::V2_0)
            .request_uri(Url::clone(&pending.uri))
            .header(headers::CSEQ, cseq.to_string())
            .header(headers::USER_AGENT, self.config.user_agent.clone());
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
        if let Some(entry) = pending.session.and_then(|key| self.sessions.get_mut(&key)) {
            entry.refreshed_at = Some(now);
            entry.unannounced = false;
        }
        if let Some(connection) = &mut self.connection {
            let pending = Pending {
                named: written.named,
                answer_due: now.checked_add(self.config.timings.response_timeout),
                ..pending
            };
            connection.sent(written.cseq, pending);
            self.actions
                .push_back(Action::Write(RequestBytes::new(written.bytes)));
        }
    }

    // --- Connections and time -----------------------------------------------

    /// There is a connection to the server. Every session the server has named gets a keep-alive on
    /// it, so that the server knows which connection to use (RFC 7826 §10.4).
    ///
    /// # Errors
    /// [`ClientError::AlreadyConnected`], [`ClientError::TlsRequired`], and what sending a request may
    /// fail with, in which case the connection stands.
    pub fn on_connected(&mut self, security: Security, now: Instant) -> Result<(), ClientError> {
        if self.connection.is_some() {
            return Err(ClientError::AlreadyConnected);
        }
        if self.config.server.scheme() == TLS_SCHEME && security != Security::Tls {
            return Err(ClientError::TlsRequired);
        }
        self.actions.clear();
        self.connection = Some(Connection::new(security, &self.config));
        self.send_keep_alives(now)
    }

    /// The connection ended. Every request without an answer is an [`Event::Lost`]; none is sent
    /// again. A session the server has not named yet begins anew, the others stay.
    ///
    /// Interleaved media belonged to the connection: a SETUP gives the stream a channel on the next.
    ///
    /// # Errors
    /// [`ClientError::Connection`] when the damage policy refuses the report about a message that was
    /// cut off.
    pub fn on_closed(&mut self) -> Result<(), ClientError> {
        let partial = self.holds_partial_message();
        self.actions.clear();
        self.end_connection()
            .and_then(|()| self.report_cut_off(partial))
            .map_err(ClientError::Connection)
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
        self.sessions.values_mut().for_each(Entry::disconnected);
        self.report_junk(connection.take_junk())
    }

    fn give_up(&mut self, reason: Disconnect) -> crate::Result<()> {
        let ended = self.end_connection();
        self.actions.push_back(Action::Close);
        self.events.push_back(Event::Disconnected(reason));
        ended
    }

    /// Does what is due at `now`: gives up a connection on which a request has waited too long for its
    /// answer, else keeps sessions alive.
    ///
    /// # Errors
    /// What sending a request may fail with, and [`ClientError::Connection`] as in
    /// [`on_closed`](Self::on_closed).
    pub fn on_deadline(&mut self, now: Instant) -> Result<(), ClientError> {
        let answer_due = self.connection.as_ref().and_then(Connection::answer_due);
        if answer_due.is_some_and(|due| due <= now) {
            let partial = self.holds_partial_message();
            return self
                .give_up(Disconnect::Unresponsive)
                .and_then(|()| self.report_cut_off(partial))
                .map_err(ClientError::Connection);
        }
        self.send_keep_alives(now)
    }

    fn send_keep_alives(&mut self, now: Instant) -> Result<(), ClientError> {
        let mut due: Vec<_> = self
            .sessions
            .iter()
            .filter_map(|(key, entry)| Some((entry.keep_alive_due()?, *key)))
            .filter(|(at, _)| *at <= now)
            .collect();
        due.sort_unstable();
        for (_, session) in due {
            if !self.connection.as_ref().is_some_and(|c| self.has_room(c)) {
                break;
            }
            self.send_keep_alive(session, now)?;
        }
        Ok(())
    }

    fn send_keep_alive(&mut self, session: SessionKey, now: Instant) -> Result<(), ClientError> {
        let entry = self.entry(session)?;
        // Set before anything can fail, so that a failure is not due again at once.
        entry.refreshed_at = Some(now);
        entry.unannounced = false;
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

    /// Bytes from the server, in pieces of any size.
    ///
    /// # Errors
    /// [`ClientError::NotConnected`], and [`ClientError::Connection`] when the connection cannot be
    /// used any more. That ends it as [`on_closed`](Self::on_closed) does, with [`Action::Close`] for
    /// the host; the events before the failure are there.
    pub fn on_data(&mut self, data: &[u8], now: Instant) -> Result<(), ClientError> {
        let connection = self.connection.as_mut().ok_or(ClientError::NotConnected)?;
        connection.push(data);
        self.receive(now).map_err(|error| {
            if self.connection.is_some() {
                // The first failure is the one to tell.
                let _ = self.end_connection();
                self.actions.push_back(Action::Close);
            }
            ClientError::Connection(error)
        })
    }

    fn receive(&mut self, now: Instant) -> crate::Result<()> {
        while let Some(connection) = &mut self.connection {
            let found = connection.next();
            if matches!(found, Ok(None)) {
                let limit = self.config.limits.transport.max_inbound_bytes;
                return connection.check_backlog(limit);
            }
            let junk = connection.take_junk();
            self.report_junk(junk)?;
            match found? {
                Some(Inflow::Media(frame)) => self.events.push_back(Event::Media(frame)),
                Some(Inflow::Message(Message::Response(response))) => {
                    self.on_response(response, now)?;
                }
                Some(Inflow::Message(Message::Request(request))) => self.on_request(&request)?,
                Some(Inflow::Message(Message::Data(data))) => {
                    let frame = InterleavedFrame::new(data.channel_id(), data.into_body());
                    self.events.push_back(Event::Media(frame));
                }
                Some(Inflow::Junk(_)) | None => {}
            }
        }
        Ok(())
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

    /// Requests of the server are not supported yet, and every one is refused with 501 (RFC 7826
    /// §13). One without a `CSeq` cannot be answered with one: 400 (§17.4.1).
    fn on_request(&mut self, request: &Request<Vec<u8>>) -> crate::Result<()> {
        let cseq = request
            .header(&headers::CSEQ)
            .and_then(|value| self.cseq(value.as_str()));
        let status = match cseq {
            Some(_) => StatusCode::NotImplemented,
            None => StatusCode::BadRequest,
        };
        let mut response = Response::builder(Version::V2_0, status.to_wire());
        if let Some(cseq) = cseq {
            response = response.header(headers::CSEQ, cseq.to_string());
        }
        let bytes = serialize(&Message::from(response.build(Vec::new())))?;
        self.actions
            .push_back(Action::Write(RequestBytes::new(bytes)));
        self.report(skipped(
            "RTSP request from the server",
            "not implemented",
            Severity::Informational,
        ))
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
        let Some(pending) = connection.pending.remove(&cseq) else {
            return self.report(unusable("no request waits for it"));
        };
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
            return;
        };
        if let Some(entry) = pending.session.and_then(|key| self.sessions.get_mut(&key)) {
            entry.ledger.failed(request);
        }
        self.events
            .push_back(Event::AnsweredInRtsp1 { request, status });
    }

    /// Sends a request again with credentials, or gives it back for its 401 to be reported.
    fn answer_challenge(
        &mut self,
        mut pending: Pending,
        response: &Response<Vec<u8>>,
        now: Instant,
    ) -> Option<Pending> {
        let Some(credentials) = self.credentials.clone() else {
            return Some(pending);
        };
        let limits = &self.config.limits.transport;
        let plan = crate::auth::plan_retry(response, credentials, pending.auth_retries, limits);
        let authorization = match plan {
            Ok(plan) => {
                self.authenticator = Some(plan.authenticator);
                if !plan.retry {
                    return Some(pending);
                }
                self.authorization(&pending)
            }
            Err(error) => Err(error),
        };
        let withheld = match authorization {
            Ok(Some(authorization)) => {
                let Ok(written) = self.write(&pending, Some(authorization)) else {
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
        } else if pending.purpose == Purpose::KeepAlive && !status.is_success() {
            self.keep_alive_refused(&pending, status, now);
        }
        if let Some(error) = refused {
            return Err(error);
        }
        if read.closes {
            return self.give_up(Disconnect::ServerCloses);
        }
        Ok(())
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
        let entry = self.sessions.get_mut(&session)?;
        let answer = &read.answer;
        let status = answer.status();
        let success = status.is_success();
        let is_setup = pending.method == Method::Setup;

        let mut is_ours = true;
        match (&read.session, &entry.id) {
            (Some(header), None) => {
                let exists = success || !is_setup && status != StatusCode::SessionNotFound;
                entry.id = exists.then(|| header.id().clone());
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
                None if is_setup => entry.timeout = Some(header.timeout()),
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

        let before = entry.ledger.believed().streams;
        if let Purpose::Caller(request) = pending.purpose {
            if success && is_ours {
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
        if !success || !is_ours {
            return None;
        }
        match pending.method {
            Method::Setup => {
                let transport = answer.transport().cloned();
                self.take_channels(session, &pending.uri, transport, &mut read.reports);
                None
            }
            Method::Teardown => {
                let was_one_of_several = before.len() > 1 && before.contains(&pending.uri);
                if was_one_of_several && read.session.is_some() {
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
            connection
                .channels
                .insert(channel, (session, Arc::clone(uri)));
        }
    }

    /// Tells the server that a redirected session is not wanted any more (RFC 7826 §17.3). Without a
    /// number left to do so, the server finds out by its timeout.
    fn leave(&mut self, session: SessionKey, now: Instant) {
        let Some(entry) = self.sessions.get(&session) else {
            return;
        };
        if let (Some(id), Some(uri)) = (entry.id.clone(), entry.control_uri()) {
            let pending = Pending {
                named: Some(id),
                ..Pending::own(Purpose::Cleanup, Method::Teardown, uri, None)
            };
            let _ = self.send(pending, now);
        }
    }

    /// A method the server does not have is replaced at once: only a request that succeeds counts as
    /// a sign of life (RFC 7826 §13.9).
    fn keep_alive_refused(&mut self, pending: &Pending, status: StatusCode, now: Instant) {
        let Some(session) = pending.session else {
            return;
        };
        self.events
            .push_back(Event::KeepAliveRefused { session, status });
        let not_supported = status.is_client_error()
            || matches!(
                status,
                StatusCode::NotImplemented | StatusCode::OptionNotSupported
            );
        if pending.method == Method::SetParameter && not_supported {
            self.keep_alive = KeepAlive::Options;
            // A failure to send leaves the next one to the timer.
            let _ = self.send_keep_alive(session, now);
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
