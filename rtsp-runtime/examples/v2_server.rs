//! A small RTSP 2.0 server (RFC 7826) that plays a tone to whoever asks, over TCP.
//!
//! `cargo run -p rtsp-runtime --example v2_server --features rtsp2 -- 127.0.0.1:8554` serves
//! `rtsp://127.0.0.1:8554/tone` until it is stopped. Without an address it plays to a client of its own
//! and ends.
//!
//! What one client does wrong ends that request or that connection, never the server: a client that
//! does not read is dropped once [`MAX_UNSENT`] bytes wait for it, and a session nobody was heard of
//! for [`SILENCE`] is forgotten.

use core::time::Duration;
use std::collections::BTreeMap;
use std::io::Read;
use std::net::TcpListener;
use std::time::Instant as Clock;

use broadcast_core::Profile;
use broadcast_core::stage::Instant;
use rtsp_runtime::StatusCode;
use rtsp_runtime::v2::{
    ConnectionId, DEFAULT_SESSION_TIMEOUT, ErrorAnswer, Rtsp2ServerLimits, Rtsp2ServerTimings,
    Security, Server, ServerAction, ServerAnswer, ServerConfig, ServerEvent, SessionState,
    StreamHandle, Ticket,
};

// The tests load this file and `v2_common` once each, so the module is theirs there.
#[cfg(not(test))]
#[path = "v2_common/mod.rs"]
pub(crate) mod common;
#[cfg(test)]
use crate::v2::common;
use common::{
    Failure, LAST_WORDS, PACKET_TIME, PATH, POLL, Peer, Tone, answer, is_for_later, ticket, watch,
};

/// The session timeout that a client goes by when it is told none, and the time a keep-alive may take.
pub(crate) const SILENCE: Duration =
    DEFAULT_SESSION_TIMEOUT.saturating_add(Duration::from_secs(10));

struct Host {
    server: Server,
    peers: BTreeMap<ConnectionId, Peer>,
    accepted: u64,
    started: Clock,
    silence: Duration,
}

impl Host {
    fn new(silence: Duration) -> Result<Self, Failure> {
        // Every bound comes from the caller: a preset, and what the application changes about it.
        let limits = Rtsp2ServerLimits::for_profile(Profile::Device).with_max_connections(16);
        let config = ServerConfig::new(limits, Rtsp2ServerTimings::rfc7826())?;
        Ok(Self {
            server: Server::new(config.with_server_header("v2_server example")?),
            peers: BTreeMap::new(),
            accepted: 0,
            started: Clock::now(),
            silence,
        })
    }

    fn now(&self) -> Instant {
        Instant::after_epoch(self.started.elapsed())
    }

    fn accept(&mut self, listener: &TcpListener) {
        let (socket, peer) = match listener.accept() {
            Ok(accepted) => accepted,
            Err(error) if is_for_later(&error) => return,
            // It is about the client that has gone again, or passes when others go.
            Err(error) => return eprintln!("server: cannot accept: {error}"),
        };
        if socket.set_nonblocking(true).is_err() {
            return;
        }
        let connection = ConnectionId::new(self.accepted);
        self.accepted += 1;
        // A server that is full drops the socket, which closes it.
        let now = self.now();
        let accepted = self
            .server
            .on_accept(connection, peer, Security::Plain, now);
        if accepted.is_ok() {
            let peer = Peer {
                socket,
                unsent: Vec::new(),
                is_stopped: false,
                over_at: None,
            };
            self.peers.insert(connection, peer);
        }
    }

    /// Reads a little from everybody, so that nobody has to wait for long.
    fn read(&mut self) {
        let now = self.now();
        let mut buffer = [0; 4096];
        let mut gone = Vec::new();
        for (connection, peer) in &mut self.peers {
            if peer.is_stopped || peer.over_at.is_some() {
                continue;
            }
            match peer.socket.read(&mut buffer) {
                Ok(count) if count > 0 => {
                    // It fails for a connection that the server has just closed.
                    let _ = self.server.on_data(*connection, &buffer[..count], now);
                }
                Err(error) if is_for_later(&error) => {}
                Ok(_) | Err(_) => gone.push(*connection),
            }
        }
        gone.into_iter().for_each(|gone| self.lose(gone));
        if self.server.next_deadline().is_some_and(|due| due <= now) {
            self.server.on_deadline(now);
        }
    }

    /// A connection is no more.
    fn lose(&mut self, connection: ConnectionId) {
        self.peers.remove(&connection);
        // The server may be done with it already.
        let _ = self.server.on_closed(connection, self.now());
    }

    /// The host keeps the clock of the sessions: a client that has gone does not say so.
    fn forget_the_silent(&mut self) {
        let now = self.now();
        let is_silent = |session: &_| {
            let heard = self.server.last_heard(*session);
            heard.is_some_and(|heard| now.saturating_duration_since(heard) > self.silence)
        };
        let silent: Vec<_> = self.server.sessions().filter(is_silent).collect();
        for session in silent {
            println!("server: nothing was heard of session {session}");
            let _ = self.server.forget(session, now);
        }
    }

    fn answer(&mut self) {
        while let Some(event) = self.server.next_event() {
            if let Some(request) = ticket(&event) {
                match answer(&event, self.started.elapsed()) {
                    Ok(answer) => self.respond(request, answer),
                    Err(error) => {
                        eprintln!("server: no answer: {error}");
                        self.fail(request);
                    }
                }
                continue;
            }
            match event {
                ServerEvent::SessionEnded {
                    session, reason, ..
                } => println!("server: session {session} is over: {reason}"),
                ServerEvent::Refused { status, .. } => {
                    println!("server: refused with {}", status.code());
                }
                _ => {}
            }
        }
    }

    fn respond(&mut self, request: Ticket, answer: ServerAnswer) {
        if let Err(error) = self.server.respond(request, answer, self.now()) {
            eprintln!("server: not an answer: {error}");
            self.fail(request);
        }
    }

    /// A fault of this host costs one request, or the connection when the request can have no error.
    fn fail(&mut self, request: Ticket) {
        let now = self.now();
        let failure = ErrorAnswer::new(StatusCode::InternalServerError);
        let is_answered =
            failure.is_ok_and(|failure| self.server.respond(request, failure, now).is_ok());
        if !is_answered {
            let _ = self.server.disconnect(request.connection(), now);
        }
    }

    fn streams_that_play(&self) -> Vec<StreamHandle> {
        let plays = |session: &_| self.server.state(*session) == Some(SessionState::Play);
        let sessions = self.server.sessions().filter(plays);
        let streams = sessions.flat_map(|session| self.server.streams(session));
        streams.map(|(stream, _)| stream).collect()
    }

    fn write(&mut self) {
        while let Some(action) = self.server.poll() {
            let (ServerAction::Write { connection, .. }
            | ServerAction::Close(connection)
            | ServerAction::StopReading(connection)
            | ServerAction::ResumeReading(connection)) = &action
            else {
                continue;
            };
            let Some(peer) = self.peers.get_mut(connection) else {
                continue;
            };
            match &action {
                ServerAction::Write { bytes, .. } => peer.unsent.extend_from_slice(bytes),
                ServerAction::Close(_) => peer.over_at = Some(Clock::now() + LAST_WORDS),
                ServerAction::StopReading(_) => peer.is_stopped = true,
                _ => peer.is_stopped = false,
            }
        }
        let sent = self.peers.iter_mut();
        let gone = sent.filter_map(|(connection, peer)| (!peer.send()).then_some(*connection));
        let gone: Vec<_> = gone.collect();
        gone.into_iter().for_each(|gone| self.lose(gone));
    }
}

pub(crate) fn serve(
    listener: &TcpListener,
    silence: Duration,
    is_done: impl Fn() -> bool,
) -> Result<(), Failure> {
    listener.set_nonblocking(true)?;
    let mut host = Host::new(silence)?;
    let mut tone = Tone {
        sequence: 0,
        timestamp: 0,
    };
    let mut next_packet = Clock::now();
    while !is_done() {
        host.accept(listener);
        host.read();
        host.forget_the_silent();
        host.answer();
        if Clock::now() >= next_packet {
            next_packet += PACKET_TIME;
            let packet = tone.next();
            for stream in host.streams_that_play() {
                // The connection of a stream may be gone while its session is not.
                let _ = host.server.send_rtp(stream, &packet);
            }
        }
        host.write();
        std::thread::park_timeout(POLL);
    }
    Ok(())
}

/// The server and a client in one program.
pub(crate) fn demonstrate() -> Result<(), Failure> {
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let address = listener.local_addr()?;
    let client = std::thread::spawn(move || watch(address));
    serve(&listener, SILENCE, || client.is_finished())?;
    client.join().map_err(|_| "the client panicked")?
}

pub(crate) fn main() -> Result<(), Failure> {
    let Some(address) = std::env::args().nth(1) else {
        return demonstrate();
    };
    let listener = TcpListener::bind(address)?;
    println!("rtsp://{}{PATH}", listener.local_addr()?);
    serve(&listener, SILENCE, || false)
}
