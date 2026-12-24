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
use std::io::{ErrorKind, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::time::Instant as Clock;

use broadcast_core::Profile;
use broadcast_core::stage::Instant;
use rtsp_runtime::v2::{
    AcceptRanges, Action, Client, ClientConfig, ConnectionId, ContentModification,
    DEFAULT_SESSION_TIMEOUT, Decimal, DescribeAnswer, DescribeRequest, ErrorAnswer, Event,
    InterleavedChannels, Interval, MediaExtent, MediaProperties, MediaRange, NptTime,
    OptionsAnswer, ParameterAnswer, PauseAnswer, PlayAnswer, PlayRequest, Position, RandomAccess,
    RangeFormat, Retention, Route, RtpProfile, Rtsp2Limits, Rtsp2ServerLimits, Rtsp2ServerTimings,
    Rtsp2Timings, Security, SeekStyle, Server, ServerAction, ServerAnswer, ServerConfig,
    ServerEvent, SessionState, SetupAnswer, SetupRequest, Startup, StreamHandle, Ticket, TimeRange,
    TransportOffer, TransportSpec,
};
use rtsp_runtime::{Method, StatusCode};
use url::Url;

type Failure = Box<dyn std::error::Error + Send + Sync>;

const SDP: &str = "v=0\r\no=- 1 1 IN IP4 127.0.0.1\r\ns=A tone\r\nt=0 0\r\na=control:*\r\n\
    m=audio 0 RTP/AVP 0\r\na=control:audio\r\n";
const PATH: &str = "/tone";
const PACKET_TIME: Duration = Duration::from_millis(20);
/// 20 ms of PCMU, 8000 samples in a second.
const SAMPLES: u16 = 160;
/// How long a client has to read what is left when its connection ends.
const LAST_WORDS: Duration = Duration::from_secs(2);
const POLL: Duration = Duration::from_millis(5);
/// Two seconds of the tone and the answers to a full queue.
const MAX_UNSENT: usize = 64 << 10;
/// The session timeout that a client goes by when it is told none, and the time a keep-alive may take.
const SILENCE: Duration = DEFAULT_SESSION_TIMEOUT.saturating_add(Duration::from_secs(10));

/// RTP packets with a square wave.
struct Tone {
    sequence: u16,
    timestamp: u32,
}

impl Tone {
    fn next(&mut self) -> Vec<u8> {
        self.sequence = self.sequence.wrapping_add(1);
        self.timestamp = self.timestamp.wrapping_add(u32::from(SAMPLES));
        let mut packet = vec![0x80, 0];
        packet.extend_from_slice(&self.sequence.to_be_bytes());
        packet.extend_from_slice(&self.timestamp.to_be_bytes());
        packet.extend_from_slice(b"TONE");
        packet.extend((0..SAMPLES).map(|at| if at / 10 % 2 == 0 { 0x20 } else { 0xA0 }));
        packet
    }
}

fn is_tone(uri: &Url) -> bool {
    uri.path() == PATH || uri.path().starts_with("/tone/")
}

/// The question in an event, if it is one.
fn ticket(event: &ServerEvent) -> Option<Ticket> {
    match event {
        ServerEvent::Options { request, .. }
        | ServerEvent::Describe { request, .. }
        | ServerEvent::Setup { request, .. }
        | ServerEvent::Play { request, .. }
        | ServerEvent::PlayRefused { request, .. }
        | ServerEvent::Pause { request, .. }
        | ServerEvent::GetParameter { request, .. } => Some(*request),
        _ => None,
    }
}

/// What the media has to say to a request.
fn answer(event: &ServerEvent, played: Duration) -> Result<ServerAnswer, Failure> {
    use rtsp_runtime::v2::HeaderName;

    let here = TimeRange::Npt(Interval::From(NptTime::at(played)?));
    // The tone never ends, and what is played is gone.
    let media = MediaRange::new([here.clone()]);
    let error = |status| Ok(ErrorAnswer::new(status)?.into());
    match event {
        ServerEvent::Options { uri, .. }
        | ServerEvent::Describe { uri, .. }
        | ServerEvent::Setup { uri, .. }
            if !is_tone(uri) =>
        {
            error(StatusCode::NotFound)
        }
        ServerEvent::Options { .. } => Ok(OptionsAnswer::new().into()),
        ServerEvent::Describe { uri, .. } => {
            let answer = DescribeAnswer::new("application/sdp", SDP)?;
            Ok(answer.with_content_base(uri.join("/tone/")?).into())
        }
        // The tone goes on as it is while it plays.
        ServerEvent::Setup {
            change: Some(SessionState::Play),
            ..
        } => error(StatusCode::MethodNotValidInThisState),
        ServerEvent::Setup {
            uri,
            offers,
            accept_ranges,
            ..
        } => {
            let formats = AcceptRanges::new([RangeFormat::Npt])?;
            if !accept_ranges.formats().contains(&RangeFormat::Npt) {
                return Ok(ErrorAnswer::range_format(&formats).into());
            }
            let is_inside = |offer: &&TransportSpec| matches!(offer.route(), Route::Interleaved(_));
            let Some(offer) = offers.iter().find(is_inside) else {
                return error(StatusCode::UnsupportedTransport);
            };
            let live = MediaProperties::new(
                RandomAccess::NoSeeking,
                ContentModification::TimeProgressing,
                Retention::TimeDuration(Decimal::ZERO),
            );
            let transport = offer.clone().with_ssrc([u32::from_be_bytes(*b"TONE")]);
            let answer = SetupAnswer::new(transport, formats, live, MediaExtent::Now(media))?;
            Ok(answer.with_aggregate(uri.join("/tone/")?).into())
        }
        ServerEvent::Play { .. } => {
            Ok(PlayAnswer::new(here, SeekStyle::Next, MediaExtent::Now(media))?.into())
        }
        ServerEvent::PlayRefused { .. } => Ok(Position::new(here, media)?.into()),
        ServerEvent::Pause { .. } => Ok(PauseAnswer::new(here, MediaExtent::Now(media))?.into()),
        ServerEvent::GetParameter { queries, .. } => {
            let is_known = |query| matches!(query, &HeaderName::MediaRange | &HeaderName::Range);
            if !queries.iter().all(is_known) {
                return error(StatusCode::ParameterNotUnderstood);
            }
            let answer = ParameterAnswer::new().with_media_range(media);
            Ok(answer.with_range(here)?.into())
        }
        _ => Err("not a question".into()),
    }
}

/// One client: its socket, and what was written to it that the socket has not taken yet.
struct Peer {
    socket: TcpStream,
    unsent: Vec<u8>,
    /// The server has as much of this client waiting as it may.
    is_stopped: bool,
    /// The server is done with it, and this is how long the client has to read the rest.
    over_at: Option<Clock>,
}

impl Peer {
    /// Sends what the socket takes, and says whether the client is worth keeping.
    fn send(&mut self) -> bool {
        while !self.unsent.is_empty() {
            match self.socket.write(&self.unsent) {
                Ok(0) => return false,
                Ok(count) => drop(self.unsent.drain(..count)),
                Err(error) if is_for_later(&error) => break,
                Err(_) => return false,
            }
        }
        let is_over = |at| self.unsent.is_empty() || Clock::now() >= at;
        self.unsent.len() <= MAX_UNSENT && !self.over_at.is_some_and(is_over)
    }
}

fn is_for_later(error: &std::io::Error) -> bool {
    matches!(
        error.kind(),
        ErrorKind::WouldBlock | ErrorKind::TimedOut | ErrorKind::Interrupted
    )
}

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

/// Plays some packets with the client of this crate.
fn watch(server: SocketAddr) -> Result<(), Failure> {
    const PACKETS: usize = 5;
    let url = Url::parse(&format!("rtsp://{server}{PATH}"))?;
    let limits = Rtsp2Limits::for_profile(Profile::Device);
    let mut client = Client::new(ClientConfig::new(&url, limits, Rtsp2Timings::rfc7826())?);
    let mut socket = TcpStream::connect(server)?;
    let started = Clock::now();
    let now = || Instant::after_epoch(started.elapsed());
    client.on_connected(Security::Plain, now())?;
    client.describe(&url, DescribeRequest::new(), now())?;
    let session = client.open(Startup::Pipelined)?;
    let aggregate = url.join("/tone/")?;
    let mut buffer = [0; 4096];
    let mut packets = 0;
    loop {
        while let Some(action) = client.poll() {
            match action {
                Action::Write(bytes) => socket.write_all(&bytes)?,
                _ => return Err("the server closed the connection".into()),
            }
        }
        let count = socket.read(&mut buffer)?;
        client.on_data(&buffer[..count], now())?;
        while let Some(event) = client.next_event() {
            match event {
                Event::Response { method, answer, .. } => {
                    println!("client: {method}: {}", answer.status().code());
                    if method != Method::Describe {
                        continue;
                    }
                    let channels = InterleavedChannels::new(0, 1)?;
                    let spec = TransportSpec::interleaved(RtpProfile::Avp, channels);
                    let offer = TransportOffer::new([spec])?;
                    let request = SetupRequest::new(offer, AcceptRanges::new([RangeFormat::Npt])?);
                    client.setup(session, &aggregate.join("audio")?, request, now())?;
                    client.play(session, &aggregate, PlayRequest::new(), now())?;
                }
                Event::Media { frame, .. } => {
                    packets += 1;
                    println!("client: {} bytes of tone", frame.payload.len());
                    if packets == PACKETS {
                        client.teardown(session, &aggregate, now())?;
                    }
                }
                Event::SessionEnded { .. } => return Ok(()),
                other => println!("client: {other:?}"),
            }
        }
    }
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
