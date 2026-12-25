//! One listening port for RTSP 1.0 and RTSP 2.0 clients: a [`Router`] in front of a
//! [`ServerSession`] for each 1.0 connection and one [`Server`] for every 2.0 one.
//!
//! `cargo run -p rtsp-runtime --example v2_router --features rtsp2 -- 127.0.0.1:8554` serves
//! `rtsp://127.0.0.1:8554/tone` to both until it is stopped. Without an address it plays to a 1.0 and a
//! 2.0 client of its own at the same time and ends.
//!
//! The router reads the first line of a connection and says which engine the connection belongs to.
//! A [`ServerSession`] is one per connection, since an RTSP 1.0 session is its connection; a
//! [`Server`] is one for all, since RTSP 2.0 sessions outlive theirs (RFC 7826 §10.2). So the host
//! keeps a router for every connection, a session for the 1.0 ones, and one server.

// The tests load this file and `v2_common` once each, so the module is theirs there.
#[cfg(not(test))]
#[path = "v2_common/mod.rs"]
pub(crate) mod tone;
#[cfg(test)]
pub(crate) use crate::v2::common as tone;

use core::time::Duration;
use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::time::Instant as Clock;

use broadcast_core::Profile;
use broadcast_core::stage::Instant;
use broadcast_net::timeouts::Timeouts;
use rtsp_runtime::v2::{
    AcceptVersions, ConnectionId, ErrorAnswer, Router, RouterAction, RouterConfig, RouterEvent,
    Rtsp2ServerLimits, Rtsp2ServerTimings, Security, Server, ServerAction, ServerAnswer,
    ServerConfig, SessionState as State2, Ticket,
};
use rtsp_runtime::{
    ClientEvent, ClientSession, InterleavedFrame, RtspClientConfig, RtspLimits, RtspServerConfig,
    ServerSession, SessionState, StatusCode, Transport, TransportSpec,
};
use tone::{Failure, PACKET_TIME, PATH, POLL, Peer, SDP, Tone};

/// How long a connection may go without a request that is served.
const SILENCE: Duration = Duration::from_secs(10);
/// How many requests in a version that is not served a connection may send.
const MAX_REFUSALS: u32 = 4;
const FIRST_CHANNEL: u8 = 0;

/// One connection: what was read from it, and the engine it belongs to.
struct Connection {
    peer: Peer,
    router: Router,
    /// When the request that is arriving has to be whole.
    whole_by: Option<Instant>,
    /// Set for a 1.0 connection; the channel its client asked for.
    v1: Option<(ServerSession, Option<u8>)>,
}

struct Host {
    server: Server,
    connections: BTreeMap<ConnectionId, Connection>,
    accepted: u64,
    started: Clock,
    router: RouterConfig,
    session_timeouts: Timeouts,
    limits: RtspLimits,
}

impl Host {
    fn new(accept: AcceptVersions) -> Result<Self, Failure> {
        let limits = Rtsp2ServerLimits::for_profile(Profile::Device).with_max_connections(16);
        let transport = limits.engine.transport;
        let timeouts = Timeouts::for_profile(Profile::Device)
            .with_connect(SILENCE)
            .with_handshake(SILENCE)
            .with_read_idle(SILENCE)
            .with_write(SILENCE);
        let config = ServerConfig::new(limits, Rtsp2ServerTimings::rfc7826())?;
        Ok(Self {
            server: Server::new(config.with_server_header("v2_router example")?),
            connections: BTreeMap::new(),
            accepted: 0,
            started: Clock::now(),
            router: RouterConfig::new(accept, transport),
            session_timeouts: timeouts,
            limits: transport,
        })
    }

    fn now(&self) -> Instant {
        Instant::after_epoch(self.started.elapsed())
    }

    fn accept(&mut self, listener: &TcpListener) {
        let Ok((socket, _)) = listener.accept() else {
            return;
        };
        if socket.set_nonblocking(true).is_err() {
            return;
        }
        let id = ConnectionId::new(self.accepted);
        self.accepted += 1;
        let peer = Peer {
            socket,
            unsent: Vec::new(),
            is_stopped: false,
            over_at: None,
        };
        let router = Router::new(self.router.clone(), SILENCE, MAX_REFUSALS, self.now());
        self.connections.insert(
            id,
            Connection {
                peer,
                router,
                whole_by: None,
                v1: None,
            },
        );
    }

    fn read(&mut self) {
        let now = self.now();
        let mut buffer = [0; 4096];
        let mut gone = Vec::new();
        let ids: Vec<_> = self.connections.keys().copied().collect();
        for id in ids {
            let Some(connection) = self.connections.get_mut(&id) else {
                continue;
            };
            if connection.peer.over_at.is_some() || connection.peer.is_stopped {
                continue;
            }
            match connection.peer.socket.read(&mut buffer) {
                Ok(count) if count > 0 => {
                    let _ = connection.router.on_data(&buffer[..count], now);
                }
                Err(error) if tone::is_for_later(&error) => {}
                Ok(_) | Err(_) => gone.push(id),
            }
            if connection
                .router
                .next_deadline()
                .is_some_and(|due| due <= now)
            {
                connection.router.on_deadline(now);
            }
            if !connection.router.is_in_a_request() {
                connection.whole_by = None;
            } else if connection.whole_by.is_none() {
                connection.whole_by = now.checked_add(SILENCE);
            }
            if connection.whole_by.is_some_and(|due| due <= now) {
                gone.push(id);
            }
            self.route(id);
        }
        if self.server.next_deadline().is_some_and(|due| due <= now) {
            self.server.on_deadline(now);
        }
        gone.into_iter().for_each(|id| self.lose(id));
    }

    /// Acts on what the router of a connection has to say.
    fn route(&mut self, id: ConnectionId) {
        let now = self.now();
        let Some(connection) = self.connections.get_mut(&id) else {
            return;
        };
        while let Some(event) = connection.router.next_event() {
            match event {
                RouterEvent::Chosen(rtsp_runtime::v2::RtspVersion::V2) => {
                    let peer = connection.peer.socket.peer_addr();
                    if let Ok(peer) = peer {
                        let _ = self.server.on_accept(id, peer, Security::Plain, now);
                    }
                }
                RouterEvent::Chosen(_) => {
                    let config = RtspServerConfig::new(self.limits, self.session_timeouts)
                        .with_describe_sdp(SDP);
                    connection.v1 = ServerSession::new(config).ok().map(|s| (s, None));
                }
                RouterEvent::Rtsp2Bytes(bytes) => {
                    let _ = self.server.on_data(id, &bytes, now);
                }
                RouterEvent::Rtsp1Request(request) => {
                    if let Some((session, channel)) = &mut connection.v1 {
                        match session.handle_request(&request) {
                            Ok((answer, _)) => connection.peer.unsent.extend_from_slice(&answer),
                            Err(_) => connection.peer.over_at = Some(Clock::now()),
                        }
                        if let Some(spec) =
                            session.negotiated_transport().and_then(|t| t.specs.first())
                        {
                            *channel = spec.interleaved.map(|(rtp, _)| rtp);
                        }
                    }
                }
                _ => {}
            }
        }
        while let Some(action) = connection.router.poll() {
            match action {
                RouterAction::Write(bytes) => connection.peer.unsent.extend_from_slice(&bytes),
                _ => connection.peer.over_at = Some(Clock::now() + tone::LAST_WORDS),
            }
        }
    }

    fn lose(&mut self, id: ConnectionId) {
        if let Some(connection) = self.connections.remove(&id)
            && connection.router.version() == Some(rtsp_runtime::v2::RtspVersion::V2)
        {
            let _ = self.server.on_closed(id, self.now());
        }
    }

    fn answer(&mut self) {
        while let Some(event) = self.server.next_event() {
            let Some(request) = tone::ticket(&event) else {
                continue;
            };
            match tone::answer(&event, self.started.elapsed()) {
                Ok(answer) => self.respond(request, answer),
                Err(_) => self.fail(request),
            }
        }
    }

    fn respond(&mut self, request: Ticket, answer: ServerAnswer) {
        if self.server.respond(request, answer, self.now()).is_err() {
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

    fn write(&mut self) {
        while let Some(action) = self.server.poll(self.now()) {
            let (ServerAction::Write { connection, .. }
            | ServerAction::Close(connection)
            | ServerAction::StopReading(connection)
            | ServerAction::ResumeReading(connection)) = &action
            else {
                continue;
            };
            let Some(peer) = self.connections.get_mut(connection).map(|c| &mut c.peer) else {
                continue;
            };
            match &action {
                ServerAction::Write { bytes, .. } => peer.unsent.extend_from_slice(bytes),
                ServerAction::Close(_) => peer.over_at = Some(Clock::now() + tone::LAST_WORDS),
                ServerAction::StopReading(_) => peer.is_stopped = true,
                _ => peer.is_stopped = false,
            }
        }
        let gone: Vec<_> = self
            .connections
            .iter_mut()
            .filter_map(|(id, connection)| (!connection.peer.send()).then_some(*id))
            .collect();
        gone.into_iter().for_each(|id| self.lose(id));
    }

    fn send_tone(&mut self, packet: &[u8]) {
        let plays = |session: &_| self.server.state(*session) == Some(State2::Play);
        let sessions = self.server.sessions().filter(plays);
        let streams: Vec<_> = sessions
            .flat_map(|session| self.server.streams(session))
            .map(|(stream, _)| stream)
            .collect();
        for stream in streams {
            let _ = self.server.send_rtp(stream, packet);
        }
        for connection in self.connections.values_mut() {
            let Some((session, Some(channel))) = &connection.v1 else {
                continue;
            };
            if session.state() == SessionState::Playing
                && let Ok(frame) = InterleavedFrame::slice_to_bytes(*channel, packet)
            {
                connection.peer.unsent.extend_from_slice(&frame);
            }
        }
    }
}

pub(crate) fn serve(
    listener: &TcpListener,
    accept: AcceptVersions,
    is_done: impl Fn() -> bool,
) -> Result<(), Failure> {
    listener.set_nonblocking(true)?;
    let mut host = Host::new(accept)?;
    let mut tone = Tone {
        sequence: 0,
        timestamp: 0,
    };
    let mut next_packet = Clock::now();
    while !is_done() {
        host.accept(listener);
        host.read();
        host.answer();
        if Clock::now() >= next_packet {
            next_packet += PACKET_TIME;
            host.send_tone(&tone.next());
        }
        host.write();
        std::thread::park_timeout(POLL);
    }
    Ok(())
}

/// Plays some packets as an RTSP 1.0 client.
pub(crate) fn watch_1(server: SocketAddr) -> Result<usize, Failure> {
    const PACKETS: usize = 5;
    let limits = RtspLimits::for_profile(Profile::Device);
    let mut client = ClientSession::new(RtspClientConfig::new(limits))?;
    let mut socket = TcpStream::connect(server)?;
    socket.set_read_timeout(Some(tone::PATIENCE))?;
    let url = format!("rtsp://{server}{PATH}");
    let track = format!("{url}/audio");
    let transport = Transport::single(TransportSpec::rtp_avp_tcp_interleaved(
        FIRST_CHANNEL,
        FIRST_CHANNEL + 1,
    ));
    let mut buffer = [0; 4096];
    let mut packets = 0;
    let mut step = 0;
    let mut request = Some(client.options(&url)?);
    loop {
        if let Some(bytes) = request.take() {
            socket.write_all(&bytes)?;
        }
        let count = socket.read(&mut buffer)?;
        if count == 0 {
            return Err("the server closed the connection".into());
        }
        for event in client.handle_data_strict(&buffer[..count])? {
            match event {
                ClientEvent::Response { .. } => {
                    step += 1;
                    request = match step {
                        1 => Some(client.describe(&url)?),
                        2 => Some(client.setup(&track, &transport)?),
                        3 => Some(client.play(&url)?),
                        _ => None,
                    };
                }
                ClientEvent::MediaData { .. } => packets += 1,
                _ => {}
            }
        }
        if packets >= PACKETS {
            return Ok(packets);
        }
    }
}

/// The server, a 1.0 client and a 2.0 client at the same time.
pub(crate) fn demonstrate() -> Result<(), Failure> {
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let address = listener.local_addr()?;
    let one = std::thread::spawn(move || watch_1(address).map(drop).map_err(|e| e.to_string()));
    let two = std::thread::spawn(move || tone::watch(address).map_err(|e| e.to_string()));
    let is_done = || one.is_finished() && two.is_finished();
    serve(&listener, AcceptVersions::both(), is_done)?;
    one.join().map_err(|_| "the 1.0 client panicked")??;
    two.join().map_err(|_| "the 2.0 client panicked")??;
    Ok(())
}

pub(crate) fn main() -> Result<(), Failure> {
    let Some(address) = std::env::args().nth(1) else {
        return demonstrate();
    };
    let listener = TcpListener::bind(address)?;
    println!("rtsp://{}{PATH}", listener.local_addr()?);
    serve(&listener, AcceptVersions::both(), || false)
}
