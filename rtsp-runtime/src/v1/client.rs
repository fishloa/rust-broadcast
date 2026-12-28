//! The RTSP 1.0 client engine on the engine contract: [`Client`] owns a [`ClientSession`] and
//! drives it through [`Connection`].

use std::collections::HashMap;

use broadcast_core::stage::Instant;
use broadcast_net::connection::{Action, Connection};

use super::{Bounds, Disconnect, EngineError, Event, Outbox, RequestId, Timings, arm, fits};
use crate::client::{ClientEvent, ClientSession};
use crate::config::RtspClientConfig;
use crate::error::Error;
use crate::transport::Transport;

/// RFC 2326 §12.37: the session timeout is twice the keep-alive interval the session reports
/// (`ClientSession::keepalive_interval`, half the timeout or the floor).
const KEEPALIVE_PER_TIMEOUT: u32 = 2;

/// The RTSP 1.0 client engine on the engine contract.
///
/// It owns the crate's [`ClientSession`] and uses it for every byte. `on_connected` starts the
/// engine; the request commands (`options`, `describe`, `setup`, `play`, `pause`, `teardown`,
/// `announce`, `record`, `get_parameter`) take the clock last, queue their bytes and return the
/// [`RequestId`] that names the request in [`Event::Response`].
///
/// Keep-alives, the 401 retry and the session timeout run inside the engine (see the module
/// docs of [`crate::v1`]).
pub struct Client {
    session: ClientSession,
    outbox: Outbox,
    timings: Timings,
    bounds: Bounds,
    connected: bool,
    ended: bool,
    next_request: u64,
    /// For each `CSeq`, the [`RequestId`] of the request it carries (a retry keeps the id
    /// under a new `CSeq`).
    cseqs: HashMap<u32, RequestId>,
    /// For each [`RequestId`] sent, when its answer is due at the latest, for the read idle.
    waiting: HashMap<RequestId, Instant>,
    /// When the peer must have sent something, at the latest (the read idle of the async
    /// adapter, restarted by every input).
    read_due: Option<Instant>,
    /// The keep-alive deadline of the session, at the latest.
    keepalive_due: Option<Instant>,
    /// When the server's session timeout falls due, once there is a session and a request went
    /// out since.
    session_due: Option<Instant>,
}

impl core::fmt::Debug for Client {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("Client")
            .field("ended", &self.ended)
            .field("connected", &self.connected)
            .field("waiting", &self.waiting.len())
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
            connected: false,
            ended: false,
            next_request: 0,
            cseqs: HashMap::new(),
            waiting: HashMap::new(),
            read_due: None,
            keepalive_due: None,
            session_due: None,
        })
    }

    /// The session this engine owns, for a query.
    #[must_use]
    pub fn session(&self) -> &ClientSession {
        &self.session
    }

    /// The connection is up at `now`: the engine can send requests from here.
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
        self.arm_idle();
        self.arm_read(now);
        Ok(())
    }

    /// The current session state.
    #[must_use]
    pub fn state(&self) -> crate::SessionState {
        self.session.state()
    }

    /// Whether there is an open connection.
    #[must_use]
    pub fn is_connected(&self) -> bool {
        self.connected && !self.ended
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
        self.begin()?;
        let bytes = self.session.options(uri)?;
        Ok(self.queued_request(bytes, now))
    }

    /// Queue a `DESCRIBE` request.
    ///
    /// # Errors
    /// As [`options`](Self::options).
    pub fn describe(&mut self, uri: &str, now: Instant) -> Result<RequestId, EngineError> {
        self.begin()?;
        let bytes = self.session.describe(uri)?;
        Ok(self.queued_request(bytes, now))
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
        self.begin()?;
        let bytes = self.session.setup(uri, transport)?;
        Ok(self.queued_request(bytes, now))
    }

    /// Queue a `PLAY` request.
    ///
    /// # Errors
    /// As [`options`](Self::options).
    pub fn play(&mut self, uri: &str, now: Instant) -> Result<RequestId, EngineError> {
        self.begin()?;
        let bytes = self.session.play(uri)?;
        Ok(self.queued_request(bytes, now))
    }

    /// Queue a `PAUSE` request.
    ///
    /// # Errors
    /// As [`options`](Self::options).
    pub fn pause(&mut self, uri: &str, now: Instant) -> Result<RequestId, EngineError> {
        self.begin()?;
        let bytes = self.session.pause(uri)?;
        Ok(self.queued_request(bytes, now))
    }

    /// Queue a `TEARDOWN` request.
    ///
    /// # Errors
    /// As [`options`](Self::options).
    pub fn teardown(&mut self, uri: &str, now: Instant) -> Result<RequestId, EngineError> {
        self.begin()?;
        let bytes = self.session.teardown(uri)?;
        Ok(self.queued_request(bytes, now))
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
        self.begin()?;
        let bytes = self.session.announce(uri, sdp)?;
        Ok(self.queued_request(bytes, now))
    }

    /// Queue a `RECORD` request.
    ///
    /// # Errors
    /// As [`options`](Self::options).
    pub fn record(&mut self, uri: &str, now: Instant) -> Result<RequestId, EngineError> {
        self.begin()?;
        let bytes = self.session.record(uri)?;
        Ok(self.queued_request(bytes, now))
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
        self.begin()?;
        let bytes = self.session.get_parameter(uri, body)?;
        Ok(self.queued_request(bytes, now))
    }

    /// Send one `$` frame (such as RTCP) between the messages.
    ///
    /// # Errors
    /// [`EngineError::NotAllowed`] with no open connection, [`EngineError::Session`] for a frame
    /// that cannot be built, [`EngineError::QueueFull`] over [`Bounds::max_queued_bytes`].
    pub fn send_frame(&mut self, channel: u8, payload: &[u8]) -> Result<(), EngineError> {
        self.begin().map(|_| ())?;
        let frame = crate::interleaved::InterleavedFrame::new(
            channel,
            bytes::Bytes::copy_from_slice(payload),
        );
        let bytes = frame.to_bytes()?;
        fits(self.outbox.queued(), bytes.len(), self.bounds)?;
        self.outbox.push_send(bytes);
        Ok(())
    }

    fn begin(&self) -> Result<(), EngineError> {
        if self.ended || self.outbox.is_ending() || !self.connected {
            return Err(EngineError::NotAllowed {
                what: "a request needs an open connection",
            });
        }
        Ok(())
    }

    fn queued_request(&mut self, bytes: Vec<u8>, now: Instant) -> RequestId {
        let id = RequestId {
            number: self.next_request,
        };
        self.next_request += 1;
        let cseq = self.session.peek_next_cseq().wrapping_sub(1);
        self.cseqs.insert(cseq, id);
        self.waiting.insert(id, now);
        self.outbox.push_send(bytes);
        self.touch_session(now);
        self.arm_idle();
        id
    }

    /// A request went out at `now`: the session timeout (if the server gave one) runs from here
    /// and the last activity is recorded for the keep-alive.
    fn touch_session(&mut self, now: Instant) {
        self.session.mark_activity(now);
        self.session_due = self.session_timeout(now);
    }

    /// When the server's session timeout falls due, counted from `now`. RFC 2326 §12.37: the
    /// session lasts for the timeout of the SETUP answer, or 60 s when none was given, and the
    /// keep-alive interval is half that.
    fn session_timeout(&self, now: Instant) -> Option<Instant> {
        self.session.session_id()?;
        let keepalive = self.session.keepalive_interval();
        now.checked_add(keepalive.saturating_mul(KEEPALIVE_PER_TIMEOUT))
    }

    /// Re-reads the keep-alive deadline of the session; the read idle is armed only by the
    /// connection starting or by input.
    fn arm_idle(&mut self) {
        self.keepalive_due = self.session.next_deadline();
    }

    fn arm_read(&mut self, now: Instant) {
        self.read_due = arm(now, self.timings.read_idle);
    }

    fn end(&mut self, reason: Disconnect) {
        self.ended = true;
        self.read_due = None;
        self.keepalive_due = None;
        self.session_due = None;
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
        let before = self.session.pending_cseqs();
        let outcome = self.session.handle_data(data);
        let retried = retry_cseqs(&before, &self.session.pending_cseqs());
        let mut retried_iter = retried.into_iter();
        for event in outcome.events {
            match event {
                ClientEvent::Response {
                    cseq,
                    method,
                    status,
                    body,
                } => {
                    if let Some(id) = self.cseqs.remove(&cseq) {
                        self.waiting.remove(&id);
                        self.outbox.push_event(Event::Response {
                            request: id,
                            method,
                            status,
                            body,
                        });
                        self.after_response(now);
                    }
                }
                ClientEvent::AuthRetry { cseq, request, .. } => {
                    if let Some(source) = retried_iter.next()
                        && let Some(id) = self.cseqs.remove(&source)
                    {
                        self.cseqs.insert(cseq, id);
                        self.waiting.insert(id, now);
                    }
                    self.outbox.push_send(request.into_bytes());
                    self.arm_idle();
                }
                ClientEvent::ServerRequest { response, .. } => {
                    self.outbox.push_send(response);
                }
                ClientEvent::MediaData { channel, data } => {
                    self.outbox.push_event(Event::Media { channel, data });
                }
                ClientEvent::Damage(damage) => {
                    self.outbox.push_event(Event::Damage(damage));
                }
            }
        }
        if let Some(error) = outcome.error {
            self.end(Disconnect::Protocol(error));
            return Ok(());
        }
        self.arm_idle();
        self.arm_read(now);
        Ok(())
    }

    fn on_closed(&mut self, now: Instant) {
        let _ = now;
        if self.ended || self.outbox.is_ending() {
            return;
        }
        if self.session.has_buffered_input() {
            let damage = broadcast_core::damage::Damage::new(
                broadcast_core::damage::DamageKind::InputTruncated,
                broadcast_core::damage::Severity::Degraded,
                "RTSP message",
            );
            self.outbox.push_event(Event::Damage(Box::new(damage)));
        }
        self.end(Disconnect::Closed);
    }

    fn on_deadline(&mut self, now: Instant) {
        if self.ended || self.outbox.is_ending() {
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
        if let Ok(Some(bytes)) = self.session.on_deadline(now) {
            self.outbox.push_send(bytes);
        }
        self.arm_idle();
    }

    fn poll(&mut self, _now: Instant) -> Option<Action<Vec<u8>>> {
        self.outbox.poll()
    }

    fn next_event(&mut self) -> Option<Event> {
        self.outbox.next_event()
    }

    fn next_deadline(&self) -> Option<Instant> {
        if self.ended {
            return None;
        }
        [self.read_due, self.keepalive_due, self.session_due]
            .into_iter()
            .flatten()
            .min()
    }
}

impl Client {
    fn after_response(&mut self, now: Instant) {
        self.session_due = self.session_timeout(now);
        self.arm_idle();
    }
}

/// The `CSeq`s that disappeared and appeared between two `pending_cseqs` snapshots: a sequence
/// the client no longer waits for under that number and a new one it waits for now is a `401`
/// retry.
fn retry_cseqs(before: &[u32], after: &[u32]) -> Vec<u32> {
    before
        .iter()
        .copied()
        .filter(|cseq| !after.contains(cseq))
        .collect()
}

const _: () = {
    fn takes<T: Connection>() {}
    let _ = takes::<Client>;
};
