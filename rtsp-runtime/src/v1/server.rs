//! The RTSP 1.0 server engine on the engine contract: [`Server`] owns a [`ServerSession`] and
//! drives it through [`Connection`].

use bytes::{Buf, BytesMut};
use broadcast_core::stage::Instant;
use broadcast_net::connection::{Action, Connection};

use super::{Disconnect, EngineError, Event, Outbox, Timings, arm};
use crate::error::Error;
use crate::framer::{Framer, Side, Step};
use crate::limits::RtspLimits;
use crate::server::ServerSession;
use crate::server_config::RtspServerConfig;

/// The RTSP 1.0 server engine on the engine contract.
///
/// It owns the crate's [`ServerSession`] and uses it for every byte. Inbound bytes are framed
/// with the crate's own framer; a request goes to [`ServerSession::handle_request`](crate::ServerSession::handle_request) and its
/// answer is queued, an interleaved `$` frame is told as [`Event::Media`]. The events of the
/// session travel as [`Event::Server`].
pub struct Server {
    session: ServerSession,
    framer: Framer,
    /// Inbound bytes the framer has not consumed yet.
    backlog: BytesMut,
    outbox: Outbox,
    timings: Timings,
    connected: bool,
    ended: bool,
    /// The server's first complete request is awaited until this.
    handshake_due: Option<Instant>,
    /// The peer must send a frame before this, once it has spoken.
    idle_due: Option<Instant>,
}

impl core::fmt::Debug for Server {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("Server")
            .field("ended", &self.ended)
            .field("connected", &self.connected)
            .field("state", &self.session.state())
            .finish_non_exhaustive()
    }
}

impl Server {
    /// An engine over `config`, the caller's `timings`.
    ///
    /// # Errors
    /// [`Error::InvalidLimits`] when a field of the config's limits is zero, or the OS random
    /// source of the session ids failed to start.
    pub fn new(config: RtspServerConfig, timings: Timings) -> Result<Self, Error> {
        let limits: RtspLimits = config.limits;
        let framer = Framer::new(Side::Server, &limits);
        Ok(Self {
            session: ServerSession::new(config)?,
            framer,
            backlog: BytesMut::new(),
            outbox: Outbox::new(),
            timings,
            connected: false,
            ended: false,
            handshake_due: None,
            idle_due: None,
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
        if self.connected || self.ended {
            return Err(EngineError::NotAllowed {
                what: "on_connected needs a connection this engine has not used",
            });
        }
        self.connected = true;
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

    fn end(&mut self, reason: Disconnect) {
        self.ended = true;
        self.handshake_due = None;
        self.idle_due = None;
        self.outbox.end(reason);
    }

    /// Takes every complete frame out of `backlog` and handles it; an error of the session
    /// ends the connection and is told as [`Disconnect::Protocol`].
    fn drain_frames(&mut self, _now: Instant) {
        loop {
            let step = match self.framer.step(&mut self.backlog, 0) {
                Ok(step) => step,
                Err(error) => {
                    self.end(Disconnect::Protocol(error));
                    return;
                }
            };
            let advance = match step {
                Step::Need => break,
                Step::Blank(len) | Step::Junk { len } => {
                    self.backlog.advance(len);
                    len
                }
                Step::Media {
                    frame,
                    consumed: len,
                } => {
                    self.backlog.advance(len);
                    self.outbox.push_event(Event::Media {
                        channel: frame.channel,
                        data: frame.payload,
                    });
                    len
                }
                Step::Message {
                    consumed: len, ..
                } => {
                    let message = self.backlog.split_to(len);
                    match self.session.handle_request(&message) {
                        Ok((reply, events)) => {
                            self.outbox.push_send(reply);
                            for event in events {
                                self.outbox.push_event(Event::Server(event));
                            }
                        }
                        Err(error) => {
                            self.end(Disconnect::Protocol(error));
                            return;
                        }
                    }
                    len
                }
            };
            let _ = advance;
            self.handshake_due = None;
            self.idle_due = None;
        }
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
        self.backlog.extend_from_slice(data);
        self.drain_frames(now);
        if !self.ended && self.idle_due.is_none() && self.handshake_due.is_none() {
            self.idle_due = arm(now, self.timings.read_idle);
        }
        Ok(())
    }

    fn on_closed(&mut self, now: Instant) {
        let _ = now;
        if self.ended || self.outbox.is_ending() {
            return;
        }
        if !self.backlog.is_empty() {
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
        if self.handshake_due.is_some_and(|due| now >= due) {
            self.end(Disconnect::Timeout {
                what: "handshake",
            });
            return;
        }
        if self.idle_due.is_some_and(|due| now >= due) {
            self.end(Disconnect::Timeout { what: "read" });
        }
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
        match (self.handshake_due, self.idle_due) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        }
    }
}

const _: () = {
    fn takes<T: Connection>() {}
    let _ = takes::<Server>;
};
