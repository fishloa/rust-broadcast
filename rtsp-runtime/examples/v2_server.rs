//! A small RTSP 2.0 server (RFC 7826) that plays a tone to whoever asks, over TCP.
//!
//! `cargo run -p rtsp-runtime --example v2_server --features rtsp2 -- 127.0.0.1:8554` serves
//! `rtsp://127.0.0.1:8554/tone` until it is stopped. Without an address it plays to a client of its own
//! and ends.

use core::time::Duration;
use std::collections::{BTreeMap, BTreeSet};
use std::io::{ErrorKind, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::time::Instant as Clock;

use broadcast_core::Profile;
use broadcast_core::stage::Instant;
use rtsp_runtime::v2::{
    AcceptRanges, Action, Client, ClientConfig, ConnectionId, ContentModification, DescribeAnswer,
    DescribeRequest, ErrorAnswer, Event, InterleavedChannels, Interval, MediaExtent,
    MediaProperties, MediaRange, NptTime, OptionsAnswer, ParameterAnswer, PauseAnswer, PlayAnswer,
    PlayRequest, Position, RandomAccess, RangeFormat, Retention, RtpProfile, Rtsp2Limits,
    Rtsp2ServerLimits, Rtsp2ServerTimings, Rtsp2Timings, Security, SeekStyle, Server, ServerAction,
    ServerAnswer, ServerConfig, ServerEvent, SessionState, SetupAnswer, SetupRequest, Startup,
    StreamHandle, Ticket, TimeRange, TransportOffer, TransportSpec,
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
const POLL: Duration = Duration::from_millis(5);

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

/// What the media has to say to a request.
fn answer(
    event: &ServerEvent,
    played: Duration,
) -> Result<Option<(Ticket, ServerAnswer)>, Failure> {
    let here = || Ok::<_, Failure>(TimeRange::Npt(Interval::From(NptTime::at(played)?)));
    // The tone never ends, and what is played is gone.
    let media = || Ok::<_, Failure>(MediaRange::new([here()?]));
    Ok(Some(match event {
        ServerEvent::Options { request, uri, .. }
        | ServerEvent::Describe { request, uri, .. }
        | ServerEvent::Setup { request, uri, .. }
            if !is_tone(uri) =>
        {
            (*request, ErrorAnswer::new(StatusCode::NotFound)?.into())
        }
        ServerEvent::Options { request, .. } => (*request, OptionsAnswer::new().into()),
        ServerEvent::Describe { request, uri, .. } => {
            let answer = DescribeAnswer::new("application/sdp", SDP)?;
            let base = uri.join("/tone/")?;
            (*request, answer.with_content_base(base).into())
        }
        ServerEvent::Setup {
            request,
            uri,
            offers,
            ..
        } => {
            let inside = |offer: &&TransportSpec| {
                matches!(offer.route(), rtsp_runtime::v2::Route::Interleaved(_))
            };
            let Some(offer) = offers.iter().find(inside) else {
                let error = ErrorAnswer::new(StatusCode::UnsupportedTransport)?;
                return Ok(Some((*request, error.into())));
            };
            let live = MediaProperties::new(
                RandomAccess::NoSeeking,
                ContentModification::TimeProgressing,
                Retention::TimeDuration(rtsp_runtime::v2::Decimal::ZERO),
            );
            let formats = AcceptRanges::new([RangeFormat::Npt])?;
            let extent = MediaExtent::Now(media()?);
            let transport = offer.clone().with_ssrc([u32::from_be_bytes(*b"TONE")]);
            let answer = SetupAnswer::new(transport, formats, live, extent)?;
            let aggregate = uri.join("/tone/")?;
            (*request, answer.with_aggregate(aggregate).into())
        }
        ServerEvent::Play { request, .. } => {
            let extent = MediaExtent::Now(media()?);
            (
                *request,
                PlayAnswer::new(here()?, SeekStyle::Next, extent)?.into(),
            )
        }
        ServerEvent::PlayRefused { request, .. } => {
            (*request, Position::new(here()?, media()?)?.into())
        }
        ServerEvent::Pause { request, .. } => {
            let extent = MediaExtent::Now(media()?);
            (*request, PauseAnswer::new(here()?, extent)?.into())
        }
        ServerEvent::GetParameter { request, .. } => {
            let answer = ParameterAnswer::new().with_media_range(media()?);
            let answer = answer.with_range(here()?)?;
            let fits = ErrorAnswer::new(StatusCode::ParameterNotUnderstood)?;
            let ServerEvent::GetParameter { queries, .. } = event else {
                return Ok(None);
            };
            use rtsp_runtime::v2::HeaderName::{MediaRange, Range};
            if queries
                .iter()
                .all(|query| matches!(query, MediaRange | Range))
            {
                (*request, answer.into())
            } else {
                (*request, fits.into())
            }
        }
        _ => return Ok(None),
    }))
}

struct Host {
    server: Server,
    sockets: BTreeMap<ConnectionId, TcpStream>,
    /// Connections with as many requests waiting as they may have.
    stopped: BTreeSet<ConnectionId>,
    accepted: u64,
    started: Clock,
}

impl Host {
    fn new() -> Result<Self, Failure> {
        // Every bound comes from the caller: a preset, and what the application changes about it.
        let limits = Rtsp2ServerLimits::for_profile(Profile::Device).with_max_connections(16);
        let config = ServerConfig::new(limits, Rtsp2ServerTimings::rfc7826())?;
        Ok(Self {
            server: Server::new(config.with_server_header("v2_server example")?),
            sockets: BTreeMap::new(),
            stopped: BTreeSet::new(),
            accepted: 0,
            started: Clock::now(),
        })
    }

    fn now(&self) -> Instant {
        Instant::after_epoch(self.started.elapsed())
    }

    fn accept(&mut self, listener: &TcpListener) -> Result<(), Failure> {
        let (socket, peer) = match listener.accept() {
            Ok(accepted) => accepted,
            Err(error) if error.kind() == ErrorKind::WouldBlock => return Ok(()),
            Err(error) => return Err(error.into()),
        };
        socket.set_nonblocking(false)?;
        socket.set_read_timeout(Some(POLL))?;
        let connection = ConnectionId::new(self.accepted);
        self.accepted += 1;
        // A server that is full drops the socket, which closes it.
        if self
            .server
            .on_accept(connection, peer, Security::Plain, self.now())
            .is_ok()
        {
            self.sockets.insert(connection, socket);
        }
        Ok(())
    }

    fn read(&mut self) -> Result<(), Failure> {
        let now = self.now();
        let mut buffer = [0; 4096];
        for (connection, mut socket) in &self.sockets {
            if self.stopped.contains(connection) {
                continue;
            }
            match socket.read(&mut buffer) {
                Ok(0) => self.server.on_closed(*connection, now)?,
                Ok(count) => self.server.on_data(*connection, &buffer[..count], now)?,
                Err(error)
                    if matches!(error.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {}
                Err(_) => self.server.on_closed(*connection, now)?,
            }
        }
        let server = &self.server;
        let mut open: Vec<_> = server.connections().collect();
        open.sort();
        let is_open = |connection: &ConnectionId| open.binary_search(connection).is_ok();
        self.sockets.retain(|connection, _| is_open(connection));
        self.stopped.retain(is_open);
        if server.next_deadline().is_some_and(|due| due <= now) {
            self.server.on_deadline(now);
        }
        Ok(())
    }

    fn answer(&mut self) -> Result<(), Failure> {
        while let Some(event) = self.server.next_event() {
            let now = self.now();
            match answer(&event, self.started.elapsed())? {
                Some((request, answer)) => self.server.respond(request, answer, now)?,
                None => match event {
                    ServerEvent::SessionEnded {
                        session, reason, ..
                    } => println!("server: session {session} is over: {reason}"),
                    ServerEvent::Refused { status, .. } => {
                        println!("server: refused with {}", status.code());
                    }
                    _ => {}
                },
            }
        }
        Ok(())
    }

    fn streams_that_play(&self) -> Vec<StreamHandle> {
        let plays = |session: &_| self.server.state(*session) == Some(SessionState::Play);
        let sessions = self.server.sessions().filter(plays);
        let streams = sessions.flat_map(|session| self.server.streams(session));
        streams.map(|(stream, _)| stream).collect()
    }

    fn write(&mut self) {
        while let Some(action) = self.server.poll() {
            match action {
                ServerAction::Write {
                    connection, bytes, ..
                } => {
                    if let Some(socket) = self.sockets.get_mut(&connection) {
                        // A connection that fails shows it when it is read.
                        let _ = socket.write_all(&bytes);
                    }
                }
                ServerAction::Close(connection) => drop(self.sockets.remove(&connection)),
                ServerAction::StopReading(connection) => {
                    self.stopped.insert(connection);
                }
                ServerAction::ResumeReading(connection) => {
                    self.stopped.remove(&connection);
                }
                _ => {}
            }
        }
    }
}

fn serve(listener: &TcpListener, is_done: impl Fn() -> bool) -> Result<(), Failure> {
    listener.set_nonblocking(true)?;
    let mut host = Host::new()?;
    let mut tone = Tone {
        sequence: 0,
        timestamp: 0,
    };
    let mut next_packet = Clock::now();
    while !is_done() {
        host.accept(listener)?;
        host.read()?;
        host.answer()?;
        if Clock::now() >= next_packet {
            next_packet += PACKET_TIME;
            let packet = tone.next();
            for stream in host.streams_that_play() {
                // The connection of a stream may be gone while its session is not.
                let _ = host.server.send_rtp(stream, &packet);
            }
        }
        host.write();
        if host.sockets.is_empty() {
            std::thread::park_timeout(POLL);
        }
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

fn main() -> Result<(), Failure> {
    if let Some(address) = std::env::args().nth(1) {
        let listener = TcpListener::bind(address)?;
        println!("rtsp://{}{PATH}", listener.local_addr()?);
        return serve(&listener, || false);
    }
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let address = listener.local_addr()?;
    let client = std::thread::spawn(move || watch(address));
    serve(&listener, || client.is_finished())?;
    client.join().map_err(|_| "the client panicked")?
}
