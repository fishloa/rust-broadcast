//! The RTSP 1.0 server engine on the engine contract: [`Server`] owns a [`ServerSession`] and
//! drives it through [`Connection`].

use broadcast_core::damage::{Damage, DamageKind, Severity};
use broadcast_core::range::ByteRange;
use broadcast_core::stage::Instant;
use broadcast_net::connection::{Action, Connection};
use bytes::{Buf, BytesMut};

use super::{
    Bounds, DEFAULT_SESSION_TIMEOUT, Disconnect, EngineError, Outbox, Phase, ServerEvent, Timings,
    arm, fits,
};
use crate::RequestBytes;
use crate::error::Error;
use crate::framer::{Framer, Side, Step};
use crate::interleaved::InterleavedFrame;
use crate::limits::RtspLimits;
use crate::server::{ServerEvent as SessionEvent, ServerSession};
use crate::server_config::RtspServerConfig;

/// The RTSP 1.0 server engine on the engine contract.
///
/// It owns the crate's [`ServerSession`] and uses it for every byte. Inbound bytes are framed
/// with the crate's own framer; a request goes to [`ServerSession::handle_request`](crate::ServerSession::handle_request) and its
/// answer is queued, an interleaved `$` frame is told as
/// [`ServerEvent::Session`](crate::ServerEvent::MediaData). The events of the session travel as
/// [`ServerEvent::Session`].
pub struct Server {
    session: ServerSession,
    framer: Framer,
    /// Inbound bytes the framer has not consumed yet.
    backlog: BytesMut,
    outbox: Outbox<ServerEvent>,
    timings: Timings,
    bounds: Bounds,
    /// The first complete frame must arrive by this, from `on_connected`.
    handshake_due: Option<Instant>,
    /// Without a session: the client must send a frame by this.
    idle_due: Option<Instant>,
    /// With a session: a request must arrive by this, or the session timed out.
    session_due: Option<Instant>,
    /// The session timeout the server advertises (RFC 2326 §12.37: 60 s when unset).
    session_timeout: core::time::Duration,
    /// Bytes of the stream consumed so far, for the byte range of junk reports.
    offset: u64,
}

impl core::fmt::Debug for Server {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("Server")
            .field("phase", &self.outbox.phase())
            .field("state", &self.session.state())
            .finish_non_exhaustive()
    }
}

impl Server {
    /// An engine over `config`, the caller's `timings` and `bounds`.
    ///
    /// # Errors
    /// [`Error::InvalidLimits`] when a field of the config's limits is zero, or the OS random
    /// source of the session ids failed to start.
    pub fn new(config: RtspServerConfig, timings: Timings, bounds: Bounds) -> Result<Self, Error> {
        let limits: RtspLimits = config.limits;
        let session_timeout = config.session_timeout.unwrap_or(DEFAULT_SESSION_TIMEOUT);
        Ok(Self {
            session: ServerSession::new(config)?,
            framer: Framer::new(Side::Server, &limits),
            backlog: BytesMut::new(),
            outbox: Outbox::new(),
            timings,
            bounds,
            handshake_due: None,
            idle_due: None,
            session_due: None,
            session_timeout,
            offset: 0,
        })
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
        if self.outbox.phase() != Phase::Idle {
            return Err(EngineError::NotAllowed {
                what: "on_connected needs a connection this engine has not used",
            });
        }
        self.outbox.set_phase(Phase::Open);
        self.handshake_due = arm(now, self.timings.handshake);
        Ok(())
    }

    /// The current session state.
    #[must_use]
    pub fn state(&self) -> crate::SessionState {
        self.session.state()
    }

    /// The allocated session id, once a SETUP has been handled.
    #[must_use]
    pub fn session_id(&self) -> Option<crate::SessionId> {
        self.session.session_id()
    }

    /// The negotiated transport, once a SETUP has been handled.
    #[must_use]
    pub fn negotiated_transport(&self) -> Option<&crate::transport::Transport> {
        self.session.negotiated_transport()
    }

    /// Send one `$` frame to the client: RTP or RTCP on the channel its transport named
    /// (RFC 2326 §10.12) — what `AsyncRtspServer::send_interleaved` sends.
    ///
    /// # Errors
    /// [`EngineError::NotAllowed`] with no open connection, [`EngineError::Session`] for a frame
    /// that cannot be built, [`EngineError::QueueFull`] over [`Bounds::max_queued_bytes`].
    pub fn send_frame(&mut self, channel: u8, payload: &[u8]) -> Result<(), EngineError> {
        if !self.outbox.phase().is_open() {
            return Err(EngineError::NotAllowed {
                what: "a frame needs an open connection",
            });
        }
        let frame = InterleavedFrame::new(channel, bytes::Bytes::copy_from_slice(payload));
        let bytes = frame.to_bytes()?;
        fits(self.outbox.queued(), bytes.len(), self.bounds)?;
        self.outbox.push_send(bytes);
        Ok(())
    }

    fn end(&mut self, reason: Disconnect) {
        if self.outbox.phase().is_open() {
            self.handshake_due = None;
            self.idle_due = None;
            self.session_due = None;
            self.outbox.end(ServerEvent::Disconnected(reason));
        }
    }

    /// Arms what the client owes after a complete frame arrived at `now`: with a session, a
    /// request within the session timeout; without one, a frame within the read idle.
    fn arm_after_frame(&mut self, now: Instant) {
        if self.session.session_id().is_some() {
            self.idle_due = None;
            self.session_due = arm(now, self.session_timeout);
        } else {
            self.session_due = None;
            self.idle_due = arm(now, self.timings.read_idle);
        }
    }

    /// Takes every complete frame out of `backlog` and handles it. Returns `false` when the
    /// connection ended.
    fn drain_frames(&mut self, now: Instant) -> bool {
        loop {
            let step = match self.framer.step(&mut self.backlog, 0) {
                Ok(step) => step,
                Err(error) => {
                    self.end(Disconnect::Protocol(error));
                    return false;
                }
            };
            let consumed = match step {
                Step::Need => return true,
                Step::Blank(len) => {
                    self.backlog.advance(len);
                    self.offset = self.offset.saturating_add(len as u64);
                    continue;
                }
                Step::Junk { len } => {
                    let range = ByteRange::new(self.offset, len as u64);
                    self.outbox.push_event(ServerEvent::Damage(Box::new(
                        Damage::new(DamageKind::Resynchronised, Severity::Degraded, "RTSP junk")
                            .with_byte_range(range),
                    )));
                    self.backlog.advance(len);
                    self.offset = self.offset.saturating_add(len as u64);
                    continue;
                }
                Step::Media {
                    frame,
                    consumed: len,
                } => {
                    self.backlog.advance(len);
                    self.outbox
                        .push_event(ServerEvent::Session(SessionEvent::MediaData {
                            channel: frame.channel,
                            data: frame.payload,
                        }));
                    len
                }
                Step::Message { consumed: len, .. } => {
                    let message = self.backlog.split_to(len);
                    match self.session.handle_request(&message) {
                        Ok((reply, events)) => {
                            self.outbox.push_send(reply);
                            for event in events {
                                self.outbox.push_event(ServerEvent::Session(event));
                            }
                        }
                        Err(error) => {
                            self.end(Disconnect::Protocol(error));
                            return false;
                        }
                    }
                    len
                }
            };
            self.offset = self.offset.saturating_add(consumed as u64);
            self.handshake_due = None;
            self.arm_after_frame(now);
        }
    }
}

impl Connection for Server {
    type Event = ServerEvent;
    type Error = EngineError;
    type Bytes = RequestBytes;

    fn on_data(&mut self, data: &[u8], now: Instant) -> Result<(), EngineError> {
        match self.outbox.phase() {
            Phase::Closed | Phase::Idle => {
                return Err(EngineError::NotAllowed {
                    what: "on_data needs an open connection",
                });
            }
            Phase::Ended { close: true } => return Ok(()),
            Phase::Ended { close: false } => {
                return Err(EngineError::NotAllowed {
                    what: "on_data needs an open connection",
                });
            }
            Phase::Open => {}
        }
        self.backlog.extend_from_slice(data);
        self.drain_frames(now);
        Ok(())
    }

    fn on_closed(&mut self, now: Instant) {
        let _ = now;
        match self.outbox.phase() {
            Phase::Closed | Phase::Idle => {}
            Phase::Open | Phase::Ended { .. } => {
                if !self.backlog.is_empty() {
                    let damage = Damage::new(
                        DamageKind::InputTruncated,
                        Severity::Degraded,
                        "RTSP message",
                    );
                    self.outbox
                        .push_event(ServerEvent::Damage(Box::new(damage)));
                }
                self.handshake_due = None;
                self.idle_due = None;
                self.session_due = None;
                self.outbox
                    .end_by_host(|| ServerEvent::Disconnected(Disconnect::Closed));
            }
        }
    }

    fn on_deadline(&mut self, now: Instant) {
        if !self.outbox.phase().is_open() {
            return;
        }
        if self.handshake_due.is_some_and(|due| now >= due) {
            self.end(Disconnect::Timeout { what: "handshake" });
            return;
        }
        if self.idle_due.is_some_and(|due| now >= due) {
            self.end(Disconnect::Timeout { what: "read" });
            return;
        }
        if self.session_due.is_some_and(|due| now >= due) {
            self.end(Disconnect::SessionTimeout);
        }
    }

    fn poll(&mut self, _now: Instant) -> Option<Action<RequestBytes>> {
        self.outbox.poll()
    }

    fn next_event(&mut self) -> Option<ServerEvent> {
        self.outbox.next_event()
    }

    fn next_deadline(&self) -> Option<Instant> {
        if self.outbox.phase().is_over() {
            return None;
        }
        [self.handshake_due, self.idle_due, self.session_due]
            .into_iter()
            .flatten()
            .min()
    }
}
