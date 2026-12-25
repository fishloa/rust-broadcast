//! The RTSP 2.0 server engine (RFC 7826): many connections and one table of sessions, without a
//! socket and without a clock.
//!
//! The host's side of it, and what works, is described in [`crate::v2`].

mod answer;
mod config;
mod connection;
mod decide;
mod event;
mod expiry;
mod inlet;
mod outgoing;
mod reply;
mod request;
mod respond;
mod session;

use core::fmt;
use core::net::SocketAddr;
use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};

use broadcast_core::error::LimitExceeded;
use broadcast_core::stage::Instant;
use url::Url;

pub use answer::{
    AnswerError, DescribeAnswer, ErrorAnswer, MediaExtent, OptionsAnswer, ParameterAnswer,
    PauseAnswer, PlayAnswer, PlayErrorAnswer, Position, RedirectAnswer, Redirection, ServerAnswer,
    SetParameterAnswer, SetupAnswer,
};
pub use config::{Rtsp2ServerLimits, Rtsp2ServerTimings, ServerConfig, SessionAccess};
pub use event::{
    ConnectionEnd, ConnectionId, NoAnswer, RequestUri, Requester, ServerAction, ServerError,
    ServerEvent, ServerRequestId, SessionHandle, StreamHandle, Ticket,
};
pub use request::{ConnectionRedirect, Notice, ServerMethod, ServerRequestError, SessionRedirect};

use connection::{Ask, Connection, Echo, Waiting, Work};
use decide::{Gate, Step};
pub(super) use inlet::Head as RequestHead;
use inlet::{Inflow, Unreadable};
use reply::Reply;
use session::Session;

use crate::client::RequestBytes;
use crate::interleaved::InterleavedFrame;
use crate::start_version::{Family, StartVersion};
use crate::v2::{
    Date, RangeFormat, Route, Security, Session as SessionHeader, SessionEnd, SessionState,
    SessionToken, TransportSpec,
};
use crate::{Method, StatusCode};

/// The schemes that give the secret to whoever reads the connection (RFC 7826 §19.1, RFC 6750 §5.3).
const OPEN_SCHEMES: [&str; 2] = ["Basic", "Bearer"];

/// A host that goes on reading after it was asked to stop is given up at so many times the limit.
const OVERRUN: usize = 2;

/// The server side of RTSP 2.0, for every connection of one host. [`crate::v2`] shows how a host
/// drives it.
///
/// # What it reports
///
/// A request that breaks RFC 7826 is refused with the status the RFC gives, and told as
/// [`ServerEvent::Refused`]. Nothing of it is used, so there is nothing to report as damage.
/// [`ServerEvent::Damage`] is for what has no answer: a response that cannot be used, or that no
/// request waits for. Frames on a channel that is not in use come as [`ServerEvent::Media`] without a stream.
pub struct Server {
    config: ServerConfig,
    /// Whether the credentials may only come over TLS.
    needs_tls: bool,
    wall_clock: Option<(jiff::Timestamp, Instant)>,
    connections: BTreeMap<ConnectionId, Connection>,
    /// Closed by the server, and not yet by the host.
    closing: BTreeSet<ConnectionId>,
    sessions: BTreeMap<SessionHandle, Session>,
    /// How many first SETUPs the host is working on. Each has its place among the sessions.
    reserved: usize,
    /// Places in the lines of the sessions, given out in rising order.
    next_place: u64,
    #[cfg(test)]
    decisions: usize,
    tokens: HashMap<SessionToken, SessionHandle>,
    streams: BTreeMap<StreamHandle, SessionHandle>,
    /// When a connection is due, for the first one to be found without looking at all.
    timers: BTreeSet<(Instant, ConnectionId)>,
    /// When the time of a session is up.
    expiries: BTreeSet<(Instant, SessionHandle)>,
    /// Connections that may be able to go on.
    ready: VecDeque<ConnectionId>,
    next_ticket: u64,
    next_session: u64,
    next_stream: u64,
    next_request: u64,
    actions: VecDeque<ServerAction>,
    events: VecDeque<ServerEvent>,
}

impl fmt::Debug for Server {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Server")
            .field("config", &self.config)
            .field("connections", &self.connections.len())
            .field("sessions", &self.sessions.len())
            .field("actions", &self.actions.len())
            .field("events", &self.events.len())
            .finish_non_exhaustive()
    }
}

impl Server {
    /// A server without connections.
    #[must_use]
    pub fn new(config: ServerConfig) -> Self {
        let needs_tls = config.verifier.as_ref().is_some_and(|verifier| {
            let challenge = verifier.challenge();
            let scheme = challenge.split(' ').next().unwrap_or_default();
            OPEN_SCHEMES.contains(&scheme)
        });
        Self {
            config,
            needs_tls,
            wall_clock: None,
            connections: BTreeMap::new(),
            closing: BTreeSet::new(),
            sessions: BTreeMap::new(),
            reserved: 0,
            next_place: 0,
            #[cfg(test)]
            decisions: 0,
            tokens: HashMap::new(),
            streams: BTreeMap::new(),
            timers: BTreeSet::new(),
            expiries: BTreeSet::new(),
            ready: VecDeque::new(),
            next_ticket: 0,
            next_session: 0,
            next_stream: 0,
            next_request: 0,
            actions: VecDeque::new(),
            events: VecDeque::new(),
        }
    }

    /// The time of day, for the `Date` of every message from now on (RFC 7826 §18.21). Without it none
    /// has one, as the RFC wants of a server without a clock, and the requests that cannot do without
    /// are refused with [`ServerError::NoWallClock`].
    pub const fn set_wall_clock(&mut self, utc: jiff::Timestamp, now: Instant) {
        self.wall_clock = Some((utc, now));
    }

    // --- Queries ------------------------------------------------------------

    /// The connections that are not over.
    pub fn connections(&self) -> impl Iterator<Item = ConnectionId> + '_ {
        self.connections.keys().copied()
    }

    /// The sessions that are not over.
    pub fn sessions(&self) -> impl Iterator<Item = SessionHandle> + '_ {
        self.sessions.keys().copied()
    }

    /// The state of a session (RFC 7826 App. B). `None` when it is over.
    #[must_use]
    pub fn state(&self, session: SessionHandle) -> Option<SessionState> {
        Some(self.sessions.get(&session)?.state)
    }

    /// The streams of a session and the URIs they were set up with, in that order. `RTP-Info` names
    /// them by these.
    #[must_use]
    pub fn streams(&self, session: SessionHandle) -> Vec<(StreamHandle, Url)> {
        let session = self.sessions.get(&session);
        let streams = session.map(|session| session.streams.as_slice());
        let streams = streams.unwrap_or_default().iter();
        streams
            .map(|stream| (stream.handle, stream.uri.clone()))
            .collect()
    }

    /// The transport in use for a stream.
    #[must_use]
    pub fn transport(&self, stream: StreamHandle) -> Option<&TransportSpec> {
        Some(&self.stream(stream)?.transport)
    }

    /// The identifier of the session on the wire. Whoever knows it controls the session (RFC 7826
    /// §21.1): keep it out of logs.
    #[must_use]
    pub fn session_id(&self, session: SessionHandle) -> Option<&SessionToken> {
        Some(&self.sessions.get(&session)?.token)
    }

    /// The connection that named the session last, which is the one it is controlled from (RFC 7826
    /// §10.2). `None` while there is none.
    #[must_use]
    pub fn connection(&self, session: SessionHandle) -> Option<ConnectionId> {
        self.sessions.get(&session)?.connection
    }

    /// The time format of the last [`PlayAnswer`](super::PlayAnswer), which the client goes by: that of the
    /// `Range` in a [`Notice::end_of_stream`] (RFC 7826 §13.5.1), and one it can read in any other.
    /// `None` before the first PLAY.
    #[must_use]
    pub fn time_format(&self, session: SessionHandle) -> Option<&RangeFormat> {
        let played = self.sessions.get(&session)?.played.as_ref()?;
        Some(&played.format)
    }

    /// Who made the session.
    #[must_use]
    pub fn owner(&self, session: SessionHandle) -> Option<&Requester> {
        Some(&self.sessions.get(&session)?.owner)
    }

    /// When the client showed last that it is there (RFC 7826 §10.5): by a request that names the
    /// session, by RTCP inside its connection, or by [`mark_alive`](Self::mark_alive). When its time was
    /// up and [media had gone out](Self::send_rtp) that stands in for one, or when the host has answered
    /// it, that is the time given here.
    #[must_use]
    pub fn last_heard(&self, session: SessionHandle) -> Option<Instant> {
        Some(self.sessions.get(&session)?.heard_at)
    }

    fn stream(&self, stream: StreamHandle) -> Option<&session::Stream> {
        let session = self.sessions.get(self.streams.get(&stream)?)?;
        session.streams.iter().find(|entry| entry.handle == stream)
    }

    // --- Output -------------------------------------------------------------

    /// The next thing the host has to do with a connection. A client has its time to answer a request of
    /// the server from the `now` at which the request is taken here, so take a write when it can be written.
    pub fn poll(&mut self, now: Instant) -> Option<ServerAction> {
        let action = self.actions.pop_front()?;
        match &action {
            ServerAction::Close(connection) => {
                self.closing.remove(connection);
            }
            ServerAction::Write { connection, .. } => {
                let entry = self.connections.get_mut(connection);
                if entry.is_some_and(|entry| entry.on_taken(now)) {
                    self.reschedule(*connection);
                }
            }
            _ => {}
        }
        Some(action)
    }

    /// The next thing that happened or is to be answered.
    pub fn next_event(&mut self) -> Option<ServerEvent> {
        self.events.pop_front()
    }

    /// When to call [`on_deadline`](Self::on_deadline), at the latest: a 100 (Continue) is due, a
    /// connection is to be closed, an answer of a client is overdue, or a session ends. It may be in the past until `on_deadline` has dealt with it, and
    /// then it is `None` or later than the `now` given.
    #[must_use]
    pub fn next_deadline(&self) -> Option<Instant> {
        let connection = self.timers.first().map(|(due, _)| *due);
        let session = self.expiries.first().map(|(due, _)| *due);
        connection.into_iter().chain(session).min()
    }

    // --- Connections and time -----------------------------------------------

    /// A client has connected. `security` is [`Security::Tls`] also when TLS ends in front of the host
    /// and what is behind it can be trusted.
    ///
    /// # Errors
    /// [`ServerError::ConnectionInUse`], and [`ServerError::Limit`] over
    /// [`Rtsp2ServerLimits::max_connections`]. The host closes the connection then, or waits.
    pub fn on_accept(
        &mut self,
        connection: ConnectionId,
        peer: SocketAddr,
        security: Security,
        now: Instant,
    ) -> Result<(), ServerError> {
        if self.connections.contains_key(&connection) || self.closing.contains(&connection) {
            return Err(ServerError::ConnectionInUse(connection));
        }
        let limits = &self.config.limits;
        let count = self.connections.len();
        if count >= limits.max_connections {
            let (limit, value) = (wide(limits.max_connections), wide(count).saturating_add(1));
            return Err(LimitExceeded::new("connections", limit, value).into());
        }
        let entry = Connection::new(peer, security, limits, self.config.first_cseq, now);
        self.connections.insert(connection, entry);
        self.reschedule(connection);
        Ok(())
    }

    /// Bytes from a client, in pieces of any size. What is found in them is there as events and
    /// actions when this returns, up to the first request that has to wait.
    ///
    /// A client can make the host hold more than it sent: some hundred bytes for the answer to a
    /// request of forty, an event for a `$` frame of four. Read from the connection in pieces of a
    /// bounded size, poll in between, and do not read from a connection that does not take what is
    /// written to it.
    ///
    /// # Errors
    /// [`ServerError::UnknownConnection`]. Whatever is wrong with the bytes is answered to the client.
    pub fn on_data(
        &mut self,
        connection: ConnectionId,
        data: &[u8],
        now: Instant,
    ) -> Result<(), ServerError> {
        let Some(entry) = self.connections.get_mut(&connection) else {
            return self.after_close(connection);
        };
        if data.is_empty() || entry.is_doomed {
            return Ok(());
        }
        entry.inlet.push(data);
        entry.heard_at = now;
        self.go_on(connection, now);
        let limit = self.config.limits.engine.transport.max_inbound_bytes;
        let limit = limit.saturating_mul(OVERRUN);
        let entry = self.connections.get(&connection);
        if entry.is_some_and(|entry| entry.stopped_at.is_some() && entry.held_bytes() > limit) {
            self.close(connection, ConnectionEnd::Overrun, now);
            self.run_ready(now);
        }
        Ok(())
    }

    /// A connection has ended. The requests that were not answered are [`ServerEvent::Cancelled`] and
    /// change nothing, and those of the server are [`ServerEvent::Unanswered`]. The sessions stay, and go on over whatever connection names them next; streams
    /// interleaved in this one are [`ServerEvent::StreamDetached`].
    ///
    /// # Errors
    /// [`ServerError::UnknownConnection`].
    pub fn on_closed(&mut self, connection: ConnectionId, now: Instant) -> Result<(), ServerError> {
        if !self.connections.contains_key(&connection) {
            return self.after_close(connection);
        }
        self.actions.retain(|action| match action {
            ServerAction::Write { connection: id, .. }
            | ServerAction::StopReading(id)
            | ServerAction::ResumeReading(id)
            | ServerAction::Close(id) => *id != connection,
        });
        self.detach(connection, now);
        self.run_ready(now);
        Ok(())
    }

    /// Closes a connection, after what is still to be written. For the rest it is as in
    /// [`on_closed`](Self::on_closed).
    ///
    /// # Errors
    /// [`ServerError::UnknownConnection`].
    pub fn disconnect(
        &mut self,
        connection: ConnectionId,
        now: Instant,
    ) -> Result<(), ServerError> {
        if !self.connections.contains_key(&connection) {
            return self.after_close(connection);
        }
        self.close(connection, ConnectionEnd::Host, now);
        self.run_ready(now);
        Ok(())
    }

    /// The host may not have seen the [`ServerAction::Close`] yet.
    fn after_close(&self, connection: ConnectionId) -> Result<(), ServerError> {
        if self.closing.contains(&connection) {
            return Ok(());
        }
        Err(ServerError::UnknownConnection(connection))
    }

    /// Does what is due at `now`: tells clients whose requests take long to wait (RFC 7826 §10.4),
    /// closes connections that hold up a message or have no session and are silent (§10.3), gives up
    /// requests of the server that were not answered (§10.4), and ends sessions whose clients gave no
    /// sign of life (§10.5).
    pub fn on_deadline(&mut self, now: Instant) {
        loop {
            let connection = self.timers.first().filter(|(due, _)| *due <= now);
            let session = self.expiries.first().filter(|(due, _)| *due <= now);
            match (connection.copied(), session.copied()) {
                (Some((_, connection)), _) => self.on_connection_due(connection, now),
                (None, Some((_, session))) => self.on_session_due(session, now),
                (None, None) => return,
            }
            self.run_ready(now);
        }
    }

    fn on_connection_due(&mut self, connection: ConnectionId, now: Instant) {
        if self.give_up_waiting(connection, now) {
            return self.reschedule(connection);
        }
        let timings = self.config.timings;
        let Some(entry) = self.connections.get_mut(&connection) else {
            self.timers.retain(|(_, id)| *id != connection);
            return;
        };
        let is_over = |due: Option<Instant>| due.is_some_and(|due| due <= now);
        if is_over(entry.message_due(&timings)) {
            return self.close(connection, ConnectionEnd::Incomplete, now);
        }
        if is_over(entry.message_limit_due(&timings)) {
            return self.close(connection, ConnectionEnd::Incomplete, now);
        }
        if is_over(entry.idle_due(&timings)) {
            return self.close(connection, ConnectionEnd::Idle, now);
        }
        let next = now.checked_add(timings.continue_interval);
        // One that the host has not written yet is as good as another.
        let is_behind = entry.has_interim_to_take();
        let mut interim = Vec::new();
        for waiting in &mut entry.queue {
            if is_over(waiting.continue_due) {
                waiting.continue_due = next;
                if !is_behind {
                    interim.push(waiting.echo.for_interim());
                }
            }
        }
        for echo in interim {
            self.write(
                connection,
                &echo,
                Reply::new(StatusCode::Continue),
                false,
                now,
            );
        }
        self.reschedule(connection);
    }

    /// Whoever calls this has [`run_ready`](Self::run_ready) to run: other connections may go on.
    fn close(&mut self, connection: ConnectionId, reason: ConnectionEnd, now: Instant) {
        self.closing.insert(connection);
        self.actions.push_back(ServerAction::Close(connection));
        self.detach(connection, now);
        self.events
            .push_back(ServerEvent::Disconnected { connection, reason });
    }

    /// Gives up every request of a connection. Nothing they asked for has happened.
    fn drop_requests(&mut self, connection: ConnectionId, now: Instant) {
        let Some(entry) = self.connections.get_mut(&connection) else {
            return;
        };
        let queue = entry.drop_queue();
        if let Some((session, place)) = entry.blocked_on.take()
            && let Some(session) = self.sessions.get_mut(&session)
        {
            session.waiters.remove(&place);
        }
        for waiting in &queue {
            if let Work::AtHost(ask) = &waiting.work {
                let ticket = Ticket {
                    connection,
                    number: waiting.number,
                };
                self.events.push_back(ServerEvent::Cancelled(ticket));
                self.reserved -= usize::from(ask.makes_session());
                if let Some(session) = ask.session() {
                    self.release(session, now);
                }
            }
        }
    }

    /// Takes a connection out, and its hold on sessions, streams and requests.
    fn detach(&mut self, connection: ConnectionId, now: Instant) {
        self.drop_requests(connection, now);
        let Some(entry) = self.connections.remove(&connection) else {
            return;
        };
        if let Some(due) = entry.due {
            self.timers.remove(&(due, connection));
        }
        for unanswered in entry.unanswered.values() {
            self.tell_unanswered(connection, unanswered, NoAnswer::ConnectionEnded);
        }
        // A sign of life may be in what was not looked at.
        if !entry.is_drained {
            for session in &entry.sessions {
                self.hear(*session, now);
            }
        }
        let detached: BTreeSet<_> = entry.channels.values().copied().collect();
        for stream in detached {
            let Some(session) = self.streams.get(&stream).copied() else {
                continue;
            };
            self.credit_media(session, now);
            let streams = self.sessions.get_mut(&session).map(|s| &mut s.streams);
            let mut streams = streams.into_iter().flatten();
            if let Some(entry) = streams.find(|entry| entry.handle == stream) {
                entry.carrier = None;
            }
            self.events
                .push_back(ServerEvent::StreamDetached { session, stream });
        }
        for session in &entry.sessions {
            if let Some(session) = self.sessions.get_mut(session) {
                session.connection = None;
            }
        }
        for session in entry.pipelines.values() {
            if let Some(session) = self.sessions.get_mut(session) {
                session.pipeline = None;
            }
        }
    }

    fn reschedule(&mut self, connection: ConnectionId) {
        let Some(entry) = self.connections.get_mut(&connection) else {
            return;
        };
        let due = entry.next_due(&self.config.timings);
        if due == entry.due {
            return;
        }
        if let Some(old) = core::mem::replace(&mut entry.due, due) {
            self.timers.remove(&(old, connection));
        }
        self.timers.extend(due.map(|due| (due, connection)));
    }

    // --- The queue ----------------------------------------------------------

    fn go_on(&mut self, connection: ConnectionId, now: Instant) {
        self.ready.push_back(connection);
        self.run_ready(now);
    }

    fn run_ready(&mut self, now: Instant) {
        while let Some(connection) = self.ready.pop_front() {
            self.run(connection, now);
        }
    }

    /// Works on the requests of a connection until one has to wait and the queue is full, or
    /// everything received is used.
    fn run(&mut self, connection: ConnectionId, now: Instant) {
        loop {
            if self.work(connection, now) {
                continue;
            }
            let Some(entry) = self.connections.get_mut(&connection) else {
                return;
            };
            if entry.is_doomed {
                break;
            }
            if entry.is_full(&self.config.limits) {
                entry.is_drained = false;
                // One at a time: what it changes may let the requests before it go on.
                let Some(head) = entry.inlet.answer_behind() else {
                    break;
                };
                self.on_response(connection, &head, now);
                continue;
            }
            let gate = Gate {
                config: &self.config,
                needs_tls: self.needs_tls,
                peer: entry.peer,
                security: entry.security,
            };
            let Some(inflow) = entry.inlet.next(|request| gate.admit(request)) else {
                if !entry.is_drained {
                    entry.is_drained = true;
                    entry.heard_at = now;
                }
                if !entry.inlet.is_in_a_message() {
                    entry.message_began = None;
                } else if entry.message_began.is_none() {
                    entry.message_began = Some(now);
                }
                for session in core::mem::take(&mut entry.parked) {
                    self.count_time(session, now);
                }
                break;
            };
            entry.message_began = None;
            self.take(connection, inflow, now);
        }
        self.regulate(connection, now);
        self.reschedule(connection);
    }

    /// Asks the host to stop reading while requests have to wait and the bytes behind them are as many
    /// as may be, and to go on when that is over.
    fn regulate(&mut self, connection: ConnectionId, now: Instant) {
        let Some(entry) = self.connections.get_mut(&connection) else {
            return;
        };
        let limit = self.config.limits.engine.transport.max_inbound_bytes;
        let is_enough = !entry.is_drained && entry.held_bytes() >= limit;
        if entry.is_doomed || entry.stopped_at.is_some() == is_enough {
            return;
        }
        if is_enough {
            entry.stopped_at = Some(now);
        } else {
            entry.resume(now);
        }
        self.actions.push_back(if is_enough {
            ServerAction::StopReading(connection)
        } else {
            ServerAction::ResumeReading(connection)
        });
    }

    fn take(&mut self, connection: ConnectionId, inflow: Inflow, now: Instant) {
        let is_leaving = |entry: &Connection| entry.is_leaving;
        if self.connections.get(&connection).is_some_and(is_leaving) {
            match inflow {
                Inflow::Media(_) | Inflow::Response(_) => {}
                Inflow::Unreadable(unreadable) if unreadable.is_open => {
                    return self.close(connection, ConnectionEnd::Unreadable, now);
                }
                // The client had not heard of the end when it sent this, and what it names was its to
                // end as well (§13.7.2: "all sessions [...] being managed via the connection").
                Inflow::Request(request, requester) => {
                    let limits = self.config.limits.engine.header;
                    let session = self.named_session(connection, &request, &requester, &limits);
                    return self.end_named(session, now);
                }
                Inflow::Refused(..) | Inflow::Unreadable(_) => return,
            }
        }
        let limits = self.config.limits.engine.header;
        let two = Some(Family::Rtsp2);
        let (echo, work, size, is_open) = match inflow {
            Inflow::Media(frame) => return self.on_frame(connection, frame, now),
            Inflow::Response(head) => return self.on_response(connection, &head, now),
            Inflow::Request(request, requester) => {
                let session = self.named_session(connection, &request, &requester, &limits);
                if let Some(session) = session {
                    self.hear(session, now);
                }
                let size = request.head.len().saturating_add(request.body.len());
                let echo = Echo::of(&request.head, two, &limits);
                (echo, Work::Request(request, requester), size, false)
            }
            Inflow::Refused(request, reply) => {
                let echo = Echo::of(&request.head, two, &limits);
                let size = request.head.len();
                (
                    echo,
                    Work::Refused(Some(request.method), reply),
                    size,
                    false,
                )
            }
            Inflow::Unreadable(unreadable) => {
                let version = unreadable.version.map(StartVersion::family);
                let echo = Echo::of(&unreadable.head, version, &limits);
                let reply = Box::new(refuse(&unreadable));
                let size = unreadable.head.len();
                (echo, Work::Refused(None, reply), size, unreadable.is_open)
            }
        };
        let closes = if is_open {
            Some(ConnectionEnd::Unreadable)
        } else {
            echo.wants_close.then_some(ConnectionEnd::ClientCloses)
        };
        let number = self.next_ticket;
        self.next_ticket += 1;
        let waits_for_100 = echo.cseq.is_some() && !echo.is_version_1;
        let continue_due = now.checked_add(self.config.timings.continue_interval);
        let waiting = Waiting {
            number,
            echo,
            work,
            closes,
            continue_due: continue_due.filter(|_| waits_for_100),
            size,
        };
        if let Some(entry) = self.connections.get_mut(&connection) {
            entry.push(waiting);
        }
    }

    fn on_frame(&mut self, connection: ConnectionId, frame: InterleavedFrame, now: Instant) {
        let entry = self.connections.get(&connection);
        let stream = entry.and_then(|entry| entry.channels.get(&frame.channel).copied());
        // §10.5: RTCP is a sign of life. RTP from a client is not defined (App. C.1.2).
        let transport = stream.and_then(|stream| self.transport(stream));
        let is_rtcp = transport.is_some_and(|transport| match transport.route() {
            Route::Interleaved(channels) => {
                channels.rtcp() == Some(frame.channel) || transport.rtcp_mux()
            }
            Route::Udp { .. } => false,
        });
        let session = stream.filter(|_| is_rtcp);
        let session = session.and_then(|stream| self.streams.get(&stream).copied());
        if let Some(session) = session {
            self.hear(session, now);
        }
        self.events.push_back(ServerEvent::Media {
            connection,
            frame,
            stream,
        });
    }

    /// Looks at the first request in the queue, and says whether it is done with.
    fn work(&mut self, connection: ConnectionId, now: Instant) -> bool {
        let Some(entry) = self.connections.get_mut(&connection) else {
            return false;
        };
        if entry.blocked_on.is_some() || entry.queue.front().is_none_or(Waiting::is_at_host) {
            return false;
        }
        let Some(waiting) = entry.pop() else {
            return false;
        };
        let turn = entry.turn.take();
        let is_done = self.work_on(connection, waiting, now);
        if let Some(session) = turn {
            self.end_turn(session);
        }
        is_done
    }

    fn work_on(&mut self, connection: ConnectionId, waiting: Waiting, now: Instant) -> bool {
        let ticket = Ticket {
            connection,
            number: waiting.number,
        };
        let (request, requester) = match waiting.work {
            Work::Request(request, requester) => (request, requester),
            Work::Refused(method, reply) => {
                self.tell_refused(connection, method, reply.status);
                self.answer(connection, &waiting.echo, waiting.closes, *reply, now);
                return true;
            }
            Work::AtHost(_) => return false,
        };
        let step = self.decide(ticket, &request, &requester, now);
        if step.is_ok() {
            self.note_admitted(connection, now);
        }
        let reply = match step {
            Ok(Step::Reply(reply)) => reply,
            Ok(Step::Ask(ask, event)) => {
                let work = Work::AtHost(ask);
                self.ask(ticket, Waiting { work, ..waiting }, *event, now);
                return false;
            }
            Ok(Step::Blocked(session)) => {
                let work = Work::Request(request, requester);
                self.wait_for(session, connection, Waiting { work, ..waiting });
                return false;
            }
            Err(refusal) => {
                let status = refusal.status;
                let session = refusal.session.filter(|_| request.method == Method::Play);
                let session = session.and_then(|key| Some((key, self.sessions.get(&key)?)));
                if let Some((session, entry)) = session {
                    let limits = &self.config.limits.engine.header;
                    let format = decide::asked_format(entry, &request, limits);
                    let event = ServerEvent::PlayRefused {
                        request: ticket,
                        from: requester,
                        session,
                        state: entry.state,
                        status,
                        format: format.clone().unwrap_or_else(|| entry.default_format()),
                        formats: entry.readable_formats(format.as_ref()),
                    };
                    let work = Work::AtHost(Ask::Position {
                        session,
                        format,
                        refusal,
                    });
                    self.ask(ticket, Waiting { work, ..waiting }, event, now);
                    return false;
                }
                self.tell_refused(connection, Some(request.method), status);
                refusal
            }
        };
        self.answer(connection, &waiting.echo, waiting.closes, reply, now);
        true
    }

    fn tell_refused(
        &mut self,
        connection: ConnectionId,
        method: Option<Method>,
        status: StatusCode,
    ) {
        let entry = self.connections.get(&connection);
        self.events.extend(entry.map(|entry| ServerEvent::Refused {
            connection,
            peer: entry.peer,
            method,
            status,
        }));
    }

    /// Puts a request at the end of the line for its session.
    fn wait_for(&mut self, session: SessionHandle, connection: ConnectionId, waiting: Waiting) {
        let place = self.next_place;
        self.next_place += 1;
        if let Some(session) = self.sessions.get_mut(&session) {
            session.waiters.insert(place, connection);
        }
        if let Some(entry) = self.connections.get_mut(&connection) {
            entry.blocked_on = Some((session, place));
            entry.unpop(waiting);
        }
    }

    /// Leaves a request to the host.
    fn ask(&mut self, ticket: Ticket, waiting: Waiting, event: ServerEvent, now: Instant) {
        let mut session = None;
        if let Work::AtHost(ask) = &waiting.work {
            session = ask.session();
            self.reserved += usize::from(ask.makes_session());
        }
        if let Some(key) = session {
            if let Some(session) = self.sessions.get_mut(&key) {
                session.busy = Some(ticket);
            }
            self.count_time(key, now);
        }
        if let Some(entry) = self.connections.get_mut(&ticket.connection) {
            entry.unpop(waiting);
        }
        self.events.push_back(event);
    }

    /// A request of `connection` was let in: its linger runs from `now` (and from the answer, when the
    /// host gives it later).
    fn note_admitted(&mut self, connection: ConnectionId, now: Instant) {
        if let Some(entry) = self.connections.get_mut(&connection) {
            entry.active_at = now;
        }
    }

    /// Writes the final answer to a request that is out of the queue.
    fn answer(
        &mut self,
        connection: ConnectionId,
        echo: &Echo,
        closes: Option<ConnectionEnd>,
        reply: Reply,
        now: Instant,
    ) {
        self.write(connection, echo, reply, closes.is_some(), now);
        if let Some(reason) = closes {
            self.close(connection, reason, now);
        }
    }

    fn write(
        &mut self,
        connection: ConnectionId,
        echo: &Echo,
        reply: Reply,
        closes: bool,
        now: Instant,
    ) {
        let session = reply.session.and_then(|key| self.sessions.get(&key));
        let session = session.map(|session| {
            let header = SessionHeader::new(session.token.clone());
            match self.config.session_timeout.filter(|_| reply.tells_timeout) {
                // The configuration refuses a timeout of zero, the only one that fails here.
                Some(timeout) => header
                    .clone()
                    .with_timeout(timeout)
                    .unwrap_or(header)
                    .to_string(),
                None => header.to_string(),
            }
        });
        let supported = self.config.supported.to_string();
        let server = &self.config.server_header;
        let is_interim = reply.status == StatusCode::Continue;
        let written = reply.write(echo, server, &supported, session, self.date(now), closes);
        // Every value in it was checked, so the codec has nothing to object to.
        if let Ok(bytes) = written {
            self.push_write(connection, bytes, is_interim);
        }
    }

    fn push_write(&mut self, connection: ConnectionId, bytes: Vec<u8>, is_interim: bool) {
        if let Some(entry) = self.connections.get_mut(&connection) {
            entry.on_written(is_interim);
        }
        self.actions.push_back(ServerAction::Write {
            connection,
            bytes: RequestBytes::new(bytes),
        });
    }

    /// Takes back a write that the host has not taken.
    fn withdraw(&mut self, connection: ConnectionId, place: u64) {
        let Some(entry) = self.connections.get_mut(&connection) else {
            return;
        };
        let before = entry.on_withdrawn(place);
        let is_its_own = |action: &ServerAction| matches!(action, ServerAction::Write { connection: id, .. } if *id == connection);
        let actions = self.actions.iter().enumerate();
        let mut writes = actions.filter(|(_, action)| is_its_own(action));
        if let Some((at, _)) = writes.nth(before) {
            self.actions.remove(at);
        }
    }

    fn date(&self, now: Instant) -> Option<Date> {
        let (utc, at) = self.wall_clock?;
        let passed = now.saturating_duration_since(at);
        Date::new(utc.checked_add(passed).ok()?).ok()
    }

    // --- Sessions -----------------------------------------------------------

    /// The client of a session has shown that it is there in a way the server cannot see: by RTCP over
    /// UDP (RFC 7826 §10.5).
    ///
    /// # Errors
    /// [`ServerError::UnknownSession`].
    pub fn mark_alive(&mut self, session: SessionHandle, now: Instant) -> Result<(), ServerError> {
        if !self.sessions.contains_key(&session) {
            return Err(ServerError::UnknownSession(session));
        }
        self.hear(session, now);
        Ok(())
    }

    /// Drops a session without telling the client, whose next request in it is answered with 454. No
    /// [`ServerEvent::SessionEnded`] follows. For a session whose client cannot be told, because it has
    /// no connection; [`terminate`](Self::terminate) tells it.
    ///
    /// # Errors
    /// [`ServerError::UnknownSession`].
    pub fn forget(&mut self, session: SessionHandle, now: Instant) -> Result<(), ServerError> {
        if !self.sessions.contains_key(&session) {
            return Err(ServerError::UnknownSession(session));
        }
        self.drop_session(session, now);
        self.run_ready(now);
        Ok(())
    }

    /// Takes a session out, and answers the request in it that the host is working on. Whoever calls
    /// this has [`run_ready`](Self::run_ready) to run.
    fn drop_session(&mut self, session: SessionHandle, now: Instant) {
        let busy = self.sessions.get(&session).and_then(|entry| entry.busy);
        self.remove_session(session, now);
        if let Some(ticket) = busy
            && let Some(entry) = self.connections.get_mut(&ticket.connection)
            && let Some(waiting) = entry.pop()
        {
            self.events.push_back(ServerEvent::Cancelled(ticket));
            let reply = Reply::new(StatusCode::SessionNotFound);
            let closes = waiting.closes;
            self.answer(ticket.connection, &waiting.echo, closes, reply, now);
            self.note_admitted(ticket.connection, now);
            self.ready.push_back(ticket.connection);
        }
    }

    fn end_session(&mut self, session: SessionHandle, reason: SessionEnd, now: Instant) {
        self.remove_session(session, now);
        self.events
            .push_back(ServerEvent::SessionEnded { session, reason });
    }

    fn remove_session(&mut self, session: SessionHandle, now: Instant) {
        let Some(entry) = self.sessions.remove(&session) else {
            return;
        };
        if let Some(due) = entry.due {
            self.expiries.remove(&(due, session));
        }
        // Each of them is told that there is no such session.
        for connection in entry.waiters.values() {
            if let Some(waiter) = self.connections.get_mut(connection) {
                waiter.blocked_on = None;
                self.ready.push_back(*connection);
            }
        }
        self.tokens.remove(&entry.token);
        for stream in &entry.streams {
            self.streams.remove(&stream.handle);
            self.free_channels(stream.carrier, stream.handle);
        }
        if let Some((connection, number)) = entry.pipeline
            && let Some(connection) = self.connections.get_mut(&connection)
        {
            connection.pipelines.remove(&(entry.owner.user, number));
        }
        if let Some(connection) = self.connections.get_mut(&entry.made_on) {
            connection.made.remove(&session);
        }
        if let Some(connection) = entry.connection {
            self.leave(session, connection, now);
        }
    }

    /// A connection does not have a session any more.
    fn leave(&mut self, session: SessionHandle, connection: ConnectionId, now: Instant) {
        if let Some(entry) = self.connections.get_mut(&connection) {
            entry.sessions.remove(&session);
            entry.active_at = entry.active_at.max(now);
        }
        self.reschedule(connection);
    }

    fn free_channels(&mut self, carrier: Option<ConnectionId>, stream: StreamHandle) {
        if let Some(connection) = carrier.and_then(|id| self.connections.get_mut(&id)) {
            connection.channels.retain(|_, owner| *owner != stream);
        }
    }

    /// The host is done with a request in a session.
    fn release(&mut self, session: SessionHandle, now: Instant) {
        if let Some(entry) = self.sessions.get_mut(&session) {
            entry.busy = None;
        }
        self.count_time(session, now);
        self.give_turn(session);
    }

    /// The request that had its turn has been looked at.
    fn end_turn(&mut self, session: SessionHandle) {
        if let Some(entry) = self.sessions.get_mut(&session) {
            entry.turn = None;
        }
        self.give_turn(session);
    }

    /// Lets the first of those that wait for a session go on. Nobody has the turn when this is called,
    /// and whoever gets it has used it before the next call of the host. One at a time: each looks at its request
    /// once more, and the others need not.
    fn give_turn(&mut self, session: SessionHandle) {
        let Some(entry) = self.sessions.get_mut(&session) else {
            return;
        };
        if entry.busy.is_some() {
            return;
        }
        let Some((_, connection)) = entry.waiters.pop_first() else {
            return;
        };
        entry.turn = Some(connection);
        if let Some(entry) = self.connections.get_mut(&connection) {
            entry.blocked_on = None;
            entry.turn = Some(session);
        }
        self.ready.push_back(connection);
    }

    fn new_token(&mut self) -> Result<SessionToken, ServerError> {
        let token = SessionToken::from_source(&mut self.config.entropy)?;
        // 128 random bits do not repeat, so the source is broken.
        if self.tokens.contains_key(&token) {
            return Err(crate::Error::RandomSource.into());
        }
        Ok(token)
    }

    // --- Media --------------------------------------------------------------

    /// Sends one RTP packet inside the connection the stream was set up over (RFC 7826 §14).
    ///
    /// When every stream of the session goes that way, media that goes out keeps the session although
    /// the client says nothing, one session timeout longer each time. What is behind that is that TCP
    /// fails when the client has gone, and only the host sees that: **it has to close a connection that
    /// takes no data**, or a client that has gone keeps its session for as long as there is media.
    ///
    /// # Errors
    /// [`ServerError::NotPlaying`] outside of the Play state, [`ServerError::NoChannel`] for a stream
    /// that is not interleaved or whose connection ended, [`ServerError::UnknownStream`], and
    /// [`ServerError::Engine`] above 65535 bytes.
    pub fn send_rtp(&mut self, stream: StreamHandle, packet: &[u8]) -> Result<(), ServerError> {
        let session = self.streams.get(&stream).copied();
        let state = session.and_then(|session| self.state(session));
        if state.ok_or(ServerError::UnknownStream(stream))? != SessionState::Play {
            return Err(ServerError::NotPlaying(stream));
        }
        self.send(stream, packet, |channels| Some(channels.rtp()))?;
        if let Some(entry) = session.and_then(|key| self.sessions.get_mut(&key)) {
            entry.has_sent = true;
        }
        Ok(())
    }

    /// Sends one RTCP packet, on the second channel of the stream, or on its only one when RTP and
    /// RTCP share it.
    ///
    /// # Errors
    /// As for [`send_rtp`](Self::send_rtp), without the state; [`ServerError::NoChannel`] also when
    /// the client did not ask for RTCP.
    pub fn send_rtcp(&mut self, stream: StreamHandle, packet: &[u8]) -> Result<(), ServerError> {
        let transport = self.transport(stream);
        let is_shared = transport.is_some_and(TransportSpec::rtcp_mux);
        self.send(stream, packet, |channels| {
            channels.rtcp().or(is_shared.then_some(channels.rtp()))
        })
    }

    fn send(
        &mut self,
        stream: StreamHandle,
        packet: &[u8],
        channel: impl FnOnce(crate::v2::InterleavedChannels) -> Option<u8>,
    ) -> Result<(), ServerError> {
        let entry = self.stream(stream);
        let entry = entry.ok_or(ServerError::UnknownStream(stream))?;
        let place = match (entry.transport.route(), entry.carrier) {
            (Route::Interleaved(channels), Some(connection)) => {
                channel(*channels).map(|channel| (connection, channel))
            }
            _ => None,
        };
        let (connection, channel) = place.ok_or(ServerError::NoChannel(stream))?;
        let bytes = InterleavedFrame::slice_to_bytes(channel, packet)?;
        self.push_write(connection, bytes, false);
        Ok(())
    }
}

fn refuse(unreadable: &Unreadable) -> Reply {
    match unreadable.version.map(StartVersion::family) {
        Some(Family::Rtsp1 | Family::Other) => {
            Reply::new(StatusCode::RTSPVersionNotSupported).because("This server speaks RTSP/2.0.")
        }
        _ => Reply::new(unreadable.status).because(unreadable.why),
    }
}

fn wide(count: usize) -> u64 {
    count as u64
}

#[cfg(test)]
mod tests {
    use broadcast_core::Profile;

    use super::*;

    const SETUP: &[u8] = b"SETUP rtsp://h/m RTSP/2.0\r\nCSeq: 1\r\nAccept-Ranges: npt\r\n\
        Transport: RTP/AVP/TCP;unicast;interleaved=0-1\r\n\r\n";

    fn server() -> (Server, Instant) {
        let limits = Rtsp2ServerLimits::for_profile(Profile::Device);
        let config = ServerConfig::new(limits, Rtsp2ServerTimings::rfc7826()).unwrap();
        (Server::new(config), Instant::from_millis(1))
    }

    fn accept(server: &mut Server, number: u64, now: Instant) -> ConnectionId {
        let connection = ConnectionId::new(number);
        let peer = "192.0.2.1:1".parse().unwrap();
        server
            .on_accept(connection, peer, Security::Plain, now)
            .unwrap();
        connection
    }

    fn answer_setup(server: &mut Server, now: Instant) -> String {
        let Some(ServerEvent::Setup {
            request, offers, ..
        }) = server.next_event()
        else {
            panic!("a SETUP")
        };
        let properties = "Immutable";
        let limits = crate::v2::HeaderLimits::for_profile(Profile::Device);
        let strict = crate::v2::Reading::Strict;
        let properties = crate::v2::MediaProperties::parse(properties, &limits, strict).unwrap();
        let formats = crate::v2::AcceptRanges::new([crate::v2::RangeFormat::Npt]).unwrap();
        let answer = SetupAnswer::new(
            offers[0].clone(),
            formats,
            properties.into_parts().0,
            MediaExtent::Unchanged,
        );
        server.respond(request, answer.unwrap(), now).unwrap();
        let session = server.sessions().next().unwrap();
        server.session_id(session).unwrap().to_string()
    }

    /// A client that knows a busy session cannot make the server remember connections that are over.
    #[test]
    fn connections_that_waited_and_ended_are_forgotten() {
        let (mut server, now) = server();
        let first = accept(&mut server, 0, now);
        server.on_data(first, SETUP, now).unwrap();
        let id = answer_setup(&mut server, now);
        let pause = format!("PAUSE rtsp://h/m RTSP/2.0\r\nCSeq: 2\r\nSession: {id}\r\n\r\n");
        server.on_data(first, pause.as_bytes(), now).unwrap();
        for number in 1..50 {
            let connection = accept(&mut server, number, now);
            server.on_data(connection, pause.as_bytes(), now).unwrap();
            let waiting = server.sessions.values().next().unwrap().waiters.len();
            assert_eq!(waiting, 1);
            server.on_closed(connection, now).unwrap();
        }
        assert!(server.sessions.values().next().unwrap().waiters.is_empty());
    }

    /// Each request that waits is looked at when it comes and when it has its turn, however many wait
    /// with it, and the turns are in the order in which they came.
    #[test]
    fn the_line_for_a_session_is_worked_off_once() {
        const WAITING: u64 = 500;
        let limits = Rtsp2ServerLimits::for_profile(Profile::Server);
        let config = ServerConfig::new(limits, Rtsp2ServerTimings::rfc7826()).unwrap();
        let (mut server, now) = (Server::new(config), Instant::from_millis(1));
        let first = accept(&mut server, 0, now);
        server.on_data(first, SETUP, now).unwrap();
        let id = answer_setup(&mut server, now);
        let options = format!("OPTIONS rtsp://h/x RTSP/2.0\r\nCSeq: 2\r\nSession: {id}\r\n\r\n");
        // Those that come later have lower numbers.
        let order: Vec<_> = (1..=WAITING).rev().map(ConnectionId::new).collect();
        for connection in &order {
            accept(&mut server, connection.get(), now);
            server
                .on_data(*connection, options.as_bytes(), now)
                .unwrap();
        }
        let looked_at = |server: &Server| server.decisions as u64;
        assert_eq!(looked_at(&server), 1 + WAITING);
        let mut answered = Vec::new();
        while let Some(event) = server.next_event() {
            let ServerEvent::Options { request, .. } = event else {
                panic!("{event:?}")
            };
            assert!(server.next_event().is_none(), "one at a time");
            answered.push(request.connection());
            let answer = OptionsAnswer::new();
            server.respond(request, answer, now).unwrap();
        }
        assert_eq!(answered, order);
        assert_eq!(looked_at(&server), 2 * WAITING);
        assert!(server.sessions.values().all(|entry| entry.turn.is_none()));
    }

    /// Requests that the engine answers itself pass the turn on, and so does a connection that ends.
    #[test]
    fn a_turn_that_is_not_used_goes_on() {
        let (mut server, now) = server();
        let first = accept(&mut server, 0, now);
        server.on_data(first, SETUP, now).unwrap();
        let id = answer_setup(&mut server, now);
        let of = |method: &str| {
            let place = if method == "OPTIONS" { "x" } else { "m" };
            format!("{method} rtsp://h/{place} RTSP/2.0\r\nCSeq: 2\r\nSession: {id}\r\n\r\n")
        };
        server.on_data(first, of("PAUSE").as_bytes(), now).unwrap();
        let methods = ["PLAY", "SET_PARAMETER", "PAUSE", "SET_PARAMETER", "OPTIONS"];
        for (number, method) in (1..).zip(methods) {
            let connection = accept(&mut server, number, now);
            server
                .on_data(connection, of(method).as_bytes(), now)
                .unwrap();
        }
        server.on_closed(ConnectionId::new(1), now).unwrap();
        // The first PAUSE is given up, and so is the next one: 2 answers itself.
        server.on_closed(first, now).unwrap();
        server.on_closed(ConnectionId::new(3), now).unwrap();
        let mut asked = Vec::new();
        while let Some(event) = server.next_event() {
            asked.extend(match event {
                ServerEvent::Options { request, .. } => Some(request.connection()),
                _ => None,
            });
        }
        assert_eq!(asked, [ConnectionId::new(5)]);
        let session = server.sessions.values().next().unwrap();
        assert!(session.waiters.is_empty() && session.busy.is_some());
    }

    /// What a client that has not said who it is can make the server keep: one head.
    #[test]
    fn nothing_of_a_refused_body_is_kept() {
        let verifier = broadcast_auth::Verifier::forwarded_from("X-User", None, Vec::new());
        let limits = Rtsp2ServerLimits::for_profile(Profile::Device);
        let config = ServerConfig::new(limits, Rtsp2ServerTimings::rfc7826()).unwrap();
        let mut server = Server::new(config.with_verifier(verifier));
        let now = Instant::from_millis(1);
        let connection = accept(&mut server, 0, now);
        let head = "SET_PARAMETER * RTSP/2.0\r\nCSeq: 1\r\nContent-Length: 90000\r\n\r\n";
        server.on_data(connection, head.as_bytes(), now).unwrap();
        for _ in 0..90 {
            assert!(
                server.connections[&connection]
                    .message_due(&server.config.timings)
                    .is_some()
            );
            server.on_data(connection, &[b'x'; 1000], now).unwrap();
            assert_eq!(server.connections[&connection].held_bytes(), 0);
        }
        assert!(
            server.connections[&connection]
                .message_due(&server.config.timings)
                .is_none()
        );
    }

    /// Whatever way a session goes, nothing of it stays behind.
    #[test]
    fn a_session_that_is_over_leaves_nothing() {
        let (mut server, now) = server();
        let connection = accept(&mut server, 0, now);
        for ends_by_client in [true, false] {
            let setup =
                String::from_utf8_lossy(SETUP).replace("CSeq", "Pipelined-Requests: 1\r\nCSeq");
            server.on_data(connection, setup.as_bytes(), now).unwrap();
            let id = answer_setup(&mut server, now);
            let entry = &server.connections[&connection];
            assert_eq!((entry.channels.len(), entry.pipelines.len()), (2, 1));
            let session = server.sessions().next().unwrap();
            if ends_by_client {
                let teardown =
                    format!("TEARDOWN rtsp://h/m RTSP/2.0\r\nCSeq: 2\r\nSession: {id}\r\n\r\n");
                server
                    .on_data(connection, teardown.as_bytes(), now)
                    .unwrap();
            } else {
                server.forget(session, now).unwrap();
            }
            while server.next_event().is_some() {}
            assert!(server.sessions.is_empty() && server.tokens.is_empty());
            assert!(server.streams.is_empty() && server.reserved == 0);
            let entry = &server.connections[&connection];
            assert!(entry.sessions.is_empty() && entry.channels.is_empty());
            assert!(entry.made.is_empty());
            assert!(entry.pipelines.is_empty());
        }
    }

    #[test]
    fn a_stream_that_was_taken_out_leaves_nothing() {
        let (mut server, now) = server();
        let connection = accept(&mut server, 0, now);
        server.on_data(connection, SETUP, now).unwrap();
        let id = answer_setup(&mut server, now);
        let session = server.sessions().next().unwrap();
        server.sessions.get_mut(&session).unwrap().aggregate =
            Some(Url::parse("rtsp://h/all").unwrap());
        let more = String::from_utf8_lossy(SETUP).replace("/m ", "/n ");
        let more = more.replace("CSeq", &format!("Session: {id}\r\nCSeq"));
        server.on_data(connection, more.as_bytes(), now).unwrap();
        answer_setup(&mut server, now);
        assert_eq!(server.streams.len(), 2);
        let teardown = format!("TEARDOWN rtsp://h/n RTSP/2.0\r\nCSeq: 2\r\nSession: {id}\r\n\r\n");
        server
            .on_data(connection, teardown.as_bytes(), now)
            .unwrap();
        assert_eq!(server.streams.len(), 1);
        assert_eq!(server.connections[&connection].channels.len(), 2);
    }

    /// Once the last request of a connection is there, what comes after it is not kept.
    #[test]
    fn nothing_is_kept_after_the_last_request() {
        let (mut server, now) = server();
        let connection = accept(&mut server, 0, now);
        let last = "DESCRIBE rtsp://h/m RTSP/2.0\r\nCSeq: 1\r\nConnection: close\r\n\r\n";
        server.on_data(connection, last.as_bytes(), now).unwrap();
        for _ in 0..100 {
            server.on_data(connection, &[b'x'; 1000], now).unwrap();
        }
        assert_eq!(server.connections[&connection].inlet.len(), 0);
        assert!(matches!(
            server.next_event(),
            Some(ServerEvent::Describe { .. })
        ));
    }
}
