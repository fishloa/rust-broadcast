//! The RTSP 1.0 client engine on the engine contract: [`Client`] owns a [`ClientSession`] and
//! drives it through [`Connection`].

use std::collections::{HashMap, HashSet};

use broadcast_core::damage::Damage;
use broadcast_core::stage::Instant;
use broadcast_net::connection::{Action, Connection};

use super::{
    Bounds, ClientEvent, DEFAULT_SESSION_TIMEOUT, Disconnect, EngineError, Outbox, Phase,
    RequestId, Timings, arm, fits,
};
use crate::RequestBytes;
use crate::client::{ClientEvent as SessionEvent, ClientSession};
use crate::config::RtspClientConfig;
use crate::error::Error;
use crate::interleaved::InterleavedFrame;
use crate::state::SessionState;
use crate::transport::Transport;

/// The RTSP 1.0 client engine on the engine contract.
///
/// It owns the crate's [`ClientSession`] and uses it for every byte. `on_connected` starts the
/// engine; the request commands (`options`, `describe`, `setup`, `play`, `pause`, `teardown`,
/// `announce`, `record`, `get_parameter`) take the clock last, queue their bytes and return the
/// [`RequestId`] that names the request in [`ClientEvent::Response`].
///
/// Keep-alives, the 401 retry and the session timeout run inside the engine (see the module
/// docs of [`crate::v1`]).
pub struct Client {
    session: ClientSession,
    outbox: Outbox<ClientEvent>,
    timings: Timings,
    bounds: Bounds,
    next_request: u64,
    /// The host requests waiting for an answer: the `CSeq` of each and the [`RequestId`] it
    /// answers to (a `401` retry keeps the id under a new `CSeq`).
    requests: HashMap<u32, RequestId>,
    /// The `CSeq`s of the keep-alives the engine sent itself: their answers are not events.
    keepalives: HashSet<u32>,
    /// When the peer owes the host a frame: an answer to a host request, or media while the
    /// session plays. Not armed while recording or paused (see the module docs).
    read_due: Option<Instant>,
    /// When the server's session timeout falls due: the last answer moved it, so a session
    /// whose keep-alives go unanswered ends here.
    session_due: Option<Instant>,
}

impl core::fmt::Debug for Client {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("Client")
            .field("phase", &self.outbox.phase())
            .field("state", &self.session.state())
            .field("requests", &self.requests.len())
            .field("keepalives", &self.keepalives.len())
            .finish_non_exhaustive()
    }
}

impl Client {
    /// An engine over `config`, the caller's `timings` and `bounds`.
    ///
    /// # Errors
    /// [`Error::InvalidLimits`] when a field of the config's limits is zero.
    pub fn new(config: RtspClientConfig, timings: Timings, bounds: Bounds) -> Result<Self, Error> {
        Ok(Self {
            session: ClientSession::new(config)?,
            outbox: Outbox::new(),
            timings,
            bounds,
            next_request: 0,
            requests: HashMap::new(),
            keepalives: HashSet::new(),
            read_due: None,
            session_due: None,
        })
    }

    /// The session this engine owns, for a query.
    #[must_use]
    pub fn session(&self) -> &ClientSession {
        &self.session
    }

    /// Sends the engine's own keep-alive if its deadline has passed (RFC 2326 §10.6), queues
    /// its bytes for [`Connection::poll`] and tells nothing to the host: its answer is not a
    /// host event. A no-op when no keep-alive is due. Unlike [`Connection::on_deadline`], it
    /// checks no other timer and ignores [`Timings::session_timeout`] (the caller keeps its
    /// own clock).
    ///
    /// # Errors
    /// [`EngineError::NotAllowed`] with no open connection, [`EngineError::Session`] for a
    /// keep-alive the session cannot build.
    pub fn keepalive(&mut self, now: Instant) -> Result<(), EngineError> {
        if !self.outbox.phase().is_open() {
            return Err(EngineError::NotAllowed {
                what: "a keepalive needs an open connection",
            });
        }
        let cseq = self.session.peek_next_cseq();
        match self.session.on_deadline(now) {
            Ok(Some(bytes)) => {
                self.keepalives.insert(cseq);
                self.outbox.push_send(bytes);
                Ok(())
            }
            Ok(None) => Ok(()),
            Err(error) => Err(EngineError::Session(error)),
        }
    }

    /// The session this engine owns, for a query the async adapter takes off it
    /// (`take_negotiated_transport`).
    #[must_use]
    pub fn session_mut(&mut self) -> &mut ClientSession {
        &mut self.session
    }

    /// An engine over an already-built session, the caller's `timings` and `bounds`.
    #[must_use]
    pub fn from_session(session: ClientSession, timings: Timings, bounds: Bounds) -> Self {
        Self {
            session,
            outbox: Outbox::new(),
            timings,
            bounds,
            next_request: 0,
            requests: HashMap::new(),
            keepalives: HashSet::new(),
            read_due: None,
            session_due: None,
        }
    }

    /// Whether the engine gave this `CSeq` to a request the host made (not a keep-alive).
    #[must_use]
    pub fn is_host_request(&self, cseq: u32) -> bool {
        self.requests.contains_key(&cseq)
    }

    /// The credentials a `401` is answered with (RFC 2326 §14). The retry runs inside the
    /// engine: the bytes the session builds are queued under the [`RequestId`] of the request
    /// the server answered with `401`.
    pub fn set_credentials(&mut self, credentials: broadcast_auth::Credentials) {
        self.session.set_credentials(credentials);
    }

    /// [`set_credentials`](Self::set_credentials), in a builder.
    #[must_use]
    pub fn with_credentials(mut self, credentials: broadcast_auth::Credentials) -> Self {
        self.session.set_credentials(credentials);
        self
    }

    /// The connection is up at `now`: the engine can send requests from here.
    ///
    /// # Errors
    /// [`EngineError::NotAllowed`] when this engine was connected before or its connection
    /// ended.
    pub fn on_connected(&mut self, _now: Instant) -> Result<(), EngineError> {
        if self.outbox.phase() != Phase::Idle {
            return Err(EngineError::NotAllowed {
                what: "on_connected needs a connection this engine has not used",
            });
        }
        self.outbox.set_phase(Phase::Open);
        Ok(())
    }

    /// The current session state.
    #[must_use]
    pub fn state(&self) -> SessionState {
        self.session.state()
    }

    /// Whether there is an open connection.
    #[must_use]
    pub fn is_connected(&self) -> bool {
        self.outbox.phase().is_open()
    }

    /// The negotiated session id, once a SETUP response has been processed.
    #[must_use]
    pub fn session_id(&self) -> Option<crate::SessionId> {
        self.session.session_id()
    }

    /// Queue an `OPTIONS` request. Returns the [`RequestId`] of its answer.
    ///
    /// # Errors
    /// [`EngineError::NotAllowed`] with no open connection, [`EngineError::Session`] for a
    /// method the state refuses, [`EngineError::QueueFull`] over [`Bounds::max_queued_bytes`].
    pub fn options(&mut self, uri: &str, now: Instant) -> Result<RequestId, EngineError> {
        self.open()?;
        let bytes = self.session.options(uri)?;
        self.queue_request(bytes, now)
    }

    /// Queue a `DESCRIBE` request.
    ///
    /// # Errors
    /// As [`options`](Self::options).
    pub fn describe(&mut self, uri: &str, now: Instant) -> Result<RequestId, EngineError> {
        self.open()?;
        let bytes = self.session.describe(uri)?;
        self.queue_request(bytes, now)
    }

    /// Queue a `SETUP` request carrying `transport`.
    ///
    /// # Errors
    /// As [`options`](Self::options).
    pub fn setup(
        &mut self,
        uri: &str,
        transport: &Transport,
        now: Instant,
    ) -> Result<RequestId, EngineError> {
        self.open()?;
        let bytes = self.session.setup(uri, transport)?;
        self.queue_request(bytes, now)
    }

    /// Queue a `PLAY` request.
    ///
    /// # Errors
    /// As [`options`](Self::options).
    pub fn play(&mut self, uri: &str, now: Instant) -> Result<RequestId, EngineError> {
        self.open()?;
        let bytes = self.session.play(uri)?;
        self.queue_request(bytes, now)
    }

    /// Queue a `PAUSE` request.
    ///
    /// # Errors
    /// As [`options`](Self::options).
    pub fn pause(&mut self, uri: &str, now: Instant) -> Result<RequestId, EngineError> {
        self.open()?;
        let bytes = self.session.pause(uri)?;
        self.queue_request(bytes, now)
    }

    /// Queue a `TEARDOWN` request.
    ///
    /// # Errors
    /// As [`options`](Self::options).
    pub fn teardown(&mut self, uri: &str, now: Instant) -> Result<RequestId, EngineError> {
        self.open()?;
        let bytes = self.session.teardown(uri)?;
        self.queue_request(bytes, now)
    }

    /// Queue an `ANNOUNCE` request with an SDP body.
    ///
    /// # Errors
    /// As [`options`](Self::options).
    pub fn announce(
        &mut self,
        uri: &str,
        sdp: &str,
        now: Instant,
    ) -> Result<RequestId, EngineError> {
        self.open()?;
        let bytes = self.session.announce(uri, sdp)?;
        self.queue_request(bytes, now)
    }

    /// Queue a `RECORD` request.
    ///
    /// # Errors
    /// As [`options`](Self::options).
    pub fn record(&mut self, uri: &str, now: Instant) -> Result<RequestId, EngineError> {
        self.open()?;
        let bytes = self.session.record(uri)?;
        self.queue_request(bytes, now)
    }

    /// Queue a `GET_PARAMETER` request.
    ///
    /// # Errors
    /// As [`options`](Self::options).
    pub fn get_parameter(
        &mut self,
        uri: &str,
        body: &[u8],
        now: Instant,
    ) -> Result<RequestId, EngineError> {
        self.open()?;
        let bytes = self.session.get_parameter(uri, body)?;
        self.queue_request(bytes, now)
    }

    /// Send one `$` frame (such as RTCP, or media while recording) between the messages.
    ///
    /// # Errors
    /// [`EngineError::NotAllowed`] with no open connection, [`EngineError::Session`] for a frame
    /// that cannot be built, [`EngineError::QueueFull`] over [`Bounds::max_queued_bytes`].
    pub fn send_frame(&mut self, channel: u8, payload: &[u8]) -> Result<(), EngineError> {
        self.open()?;
        let frame = InterleavedFrame::new(channel, bytes::Bytes::copy_from_slice(payload));
        let bytes = frame.to_bytes()?;
        self.queue_frame(bytes)
    }

    fn open(&self) -> Result<(), EngineError> {
        if !self.outbox.phase().is_open() {
            return Err(EngineError::NotAllowed {
                what: "a request needs an open connection",
            });
        }
        Ok(())
    }

    fn queue_request(&mut self, bytes: Vec<u8>, now: Instant) -> Result<RequestId, EngineError> {
        let cseq = self.session.peek_next_cseq().wrapping_sub(1);
        if let Err(error) = fits(self.outbox.queued(), bytes.len(), self.bounds) {
            // The request is never sent: the session forgets it.
            self.session.forget_request(cseq);
            return Err(error);
        }
        let id = RequestId {
            number: self.next_request,
        };
        self.next_request += 1;
        self.requests.insert(cseq, id);
        self.outbox.push_send(bytes);
        self.session.mark_activity(now);
        self.arm_read(now);
        Ok(id)
    }

    /// Queues one `$` frame, or refuses it over the bound.
    fn queue_frame(&mut self, bytes: Vec<u8>) -> Result<(), EngineError> {
        fits(self.outbox.queued(), bytes.len(), self.bounds)?;
        self.outbox.push_send(bytes);
        Ok(())
    }

    /// Arms the read idle timer when the peer owes the host a complete message or frame: the
    /// answer to a host request, or media while the session plays. A recording or paused
    /// client owes nothing. The wait starts at `now`; a message or frame that completes restarts
    /// it (`on_session_event`), so a peer that drips bytes cannot stay, and time with nothing
    /// owed does not count. An input that completes nothing leaves an armed wait running, and
    /// arms one if none is armed (its first byte starts the wait).
    fn arm_read(&mut self, now: Instant) {
        self.read_due = if self.owes_read() {
            arm(now, self.timings.idle)
        } else {
            None
        };
    }

    /// Whether the peer owes the host a complete message or frame: the answer to a host
    /// request, or media while the host awaits a read (playing or ready). A recording or
    /// paused client owes nothing: the server has nothing to send there.
    fn owes_read(&self) -> bool {
        !self.requests.is_empty() || self.session.state() == SessionState::Playing
    }

    /// The session timeout of the server: the `Session` header's `timeout=`, or the 60 s of
    /// RFC 2326 §12.37.
    fn timeout(&self) -> core::time::Duration {
        self.session
            .session_timeout()
            .map_or(DEFAULT_SESSION_TIMEOUT, core::time::Duration::from_secs)
    }

    fn end(&mut self, reason: Disconnect) {
        if self.outbox.phase().is_open() {
            self.read_due = None;
            self.session_due = None;
            self.outbox.end(ClientEvent::Disconnected(reason));
        }
    }

    /// When the server's session timeout falls due, counted from `now`: the time of an answer
    /// that shows the session is alive. `None` without a session.
    fn session_due_at(&self, now: Instant) -> Option<Instant> {
        if self.timings.session_timeout.is_zero() {
            return None;
        }
        self.session.session_id()?;
        now.checked_add(self.timeout())
    }

    /// Handles one event of the session: what the host is told, what the engine does by
    /// itself.
    fn on_session_event(&mut self, event: SessionEvent, now: Instant) {
        match event {
            SessionEvent::Response {
                cseq,
                method,
                status,
                body,
            } => {
                if self.keepalives.remove(&cseq) {
                    // The answer to the engine's own keep-alive: the session is alive, and
                    // the host is not told unless the server refused it.
                    self.session_due = self.session_due_at(now);
                    if !status.is_success() {
                        self.outbox
                            .push_event(ClientEvent::KeepAliveRefused { method, status });
                    }
                    self.arm_read(now);
                    return;
                }
                if let Some(id) = self.requests.remove(&cseq) {
                    self.outbox.push_event(ClientEvent::Response {
                        request: id,
                        method,
                        status,
                        body,
                    });
                    self.session_due = self.session_due_at(now);
                    self.arm_read(now);
                }
            }
            SessionEvent::AuthRetry { cseq, request, .. } => {
                if let Some(source) = self.session.retried_from(cseq)
                    && let Some(id) = self.requests.remove(&source)
                {
                    self.requests.insert(cseq, id);
                }
                self.outbox.push_send(request.into_bytes());
                self.session_due = self.session_due_at(now);
                self.arm_read(now);
            }
            SessionEvent::ServerRequest {
                method,
                status,
                response,
            } => {
                self.outbox.push_send(response);
                self.outbox
                    .push_event(ClientEvent::ServerRequest { method, status });
            }
            SessionEvent::MediaData { channel, data } => {
                self.outbox.push_event(ClientEvent::Media { channel, data });
                if self.requests.is_empty() {
                    self.arm_read(now);
                }
            }
            SessionEvent::Damage(damage) => {
                self.outbox.push_event(ClientEvent::Damage(damage));
            }
        }
    }
}

impl Connection for Client {
    type Event = ClientEvent;
    type Bytes = RequestBytes;

    fn on_data(&mut self, data: &[u8], now: Instant) {
        if !self.outbox.phase().is_open() {
            return;
        }
        let outcome = self.session.handle_data(data);
        for event in outcome.events {
            self.on_session_event(event, now);
        }
        if let Some(error) = outcome.error {
            self.end_from_session_error(error);
            return;
        }
        if self.owes_read() && self.read_due.is_none() {
            self.arm_read(now);
        }
    }

    fn on_closed(&mut self, now: Instant) {
        let _ = now;
        if self.outbox.phase().is_closed() {
            return;
        }
        if self.outbox.phase() == Phase::Idle {
            return;
        }
        if self.session.has_buffered_input() {
            let damage = cut_off();
            match self.session.damage_policy().admit(damage) {
                Ok(damage) => self
                    .outbox
                    .push_event(ClientEvent::Damage(Box::new(damage))),
                Err(error) => {
                    let damage = error.into_damage();
                    self.read_due = None;
                    self.session_due = None;
                    self.outbox.end_by_host(|| {
                        ClientEvent::Disconnected(Disconnect::Damage(Box::new(damage)))
                    });
                    return;
                }
            }
        }
        self.read_due = None;
        self.session_due = None;
        self.outbox
            .end_by_host(|| ClientEvent::Disconnected(Disconnect::Closed));
    }

    fn on_deadline(&mut self, now: Instant) {
        if !self.outbox.phase().is_open() {
            return;
        }
        if self.read_due.is_some_and(|due| now >= due) {
            self.end(Disconnect::Timeout { what: "read" });
            return;
        }
        if self.session_due.is_some_and(|due| now >= due) {
            self.end(Disconnect::SessionTimeout);
            return;
        }
        let cseq = self.session.peek_next_cseq();
        match self.session.on_deadline(now) {
            Ok(Some(bytes)) => {
                // The engine's own keep-alive: its answer is not a host event.
                self.keepalives.insert(cseq);
                self.outbox.push_send(bytes);
            }
            Ok(None) => {}
            Err(error) => self.end(Disconnect::Protocol(error)),
        }
    }

    fn poll(&mut self, now: Instant) -> Option<Action<RequestBytes>> {
        if self.outbox.phase().is_open()
            && self.session.state() == SessionState::Ready
            && self.requests.is_empty()
            && self.read_due.is_none()
        {
            self.read_due = arm(now, self.timings.idle);
        }
        self.outbox.poll()
    }

    fn next_event(&mut self) -> Option<ClientEvent> {
        self.outbox.next_event()
    }

    fn next_deadline(&self) -> Option<Instant> {
        if self.outbox.phase().is_over() {
            return None;
        }
        [
            self.read_due,
            self.session_due,
            self.session.next_deadline(),
        ]
        .into_iter()
        .flatten()
        .min()
    }

    fn queued(&self) -> usize {
        self.outbox.queued()
    }
}

impl Client {
    fn end_from_session_error(&mut self, error: Error) {
        match error {
            Error::Damage(error) => {
                let damage = error.into_damage();
                self.end(Disconnect::Damage(Box::new(damage)));
            }
            other => self.end(Disconnect::Protocol(other)),
        }
    }
}

/// The damage for input that ended inside a message.
fn cut_off() -> Damage {
    Damage::new(
        broadcast_core::damage::DamageKind::InputTruncated,
        broadcast_core::damage::Severity::Degraded,
        "RTSP message",
    )
}
