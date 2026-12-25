//! What `v2_server` and `v2_router` share: the tone, how its requests are answered, a peer socket and a client.

use core::time::Duration;
use std::io::{ErrorKind, Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::time::Instant as Clock;

use broadcast_core::Profile;
use broadcast_core::stage::Instant;
use rtsp_runtime::v2::{
    AcceptRanges, Action, Client, ClientConfig, ContentModification, Decimal, DescribeAnswer,
    DescribeRequest, ErrorAnswer, Event, InterleavedChannels, Interval, MediaExtent,
    MediaProperties, MediaRange, NptTime, OptionsAnswer, ParameterAnswer, PauseAnswer, PlayAnswer,
    PlayRequest, Position, RandomAccess, RangeFormat, Retention, Route, RtpProfile, Rtsp2Limits,
    Rtsp2Timings, Security, SeekStyle, ServerAnswer, ServerEvent, SessionState, SetupAnswer,
    SetupRequest, Startup, Ticket, TimeRange, TransportOffer, TransportSpec,
};
use rtsp_runtime::{Method, StatusCode};
use url::Url;

pub(crate) type Failure = Box<dyn std::error::Error + Send + Sync>;

pub(crate) const SDP: &str = "v=0\r\no=- 1 1 IN IP4 127.0.0.1\r\ns=A tone\r\nt=0 0\r\na=control:*\r\n\
    m=audio 0 RTP/AVP 0\r\na=control:audio\r\n";
pub(crate) const PATH: &str = "/tone";
pub(crate) const PACKET_TIME: Duration = Duration::from_millis(20);
/// 20 ms of PCMU, 8000 samples in a second.
const SAMPLES: u16 = 160;
/// How long a client has to read what is left when its connection ends.
pub(crate) const LAST_WORDS: Duration = Duration::from_secs(2);
pub(crate) const POLL: Duration = Duration::from_millis(5);
/// Two seconds of the tone and the answers to a full queue.
pub(crate) const MAX_UNSENT: usize = 64 << 10;
/// RTP packets with a square wave.
pub(crate) struct Tone {
    pub(crate) sequence: u16,
    pub(crate) timestamp: u32,
}

impl Tone {
    pub(crate) fn next(&mut self) -> Vec<u8> {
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
pub(crate) fn ticket(event: &ServerEvent) -> Option<Ticket> {
    match event {
        ServerEvent::Options { request, .. }
        | ServerEvent::Describe { request, .. }
        | ServerEvent::Setup { request, .. }
        | ServerEvent::Play { request, .. }
        | ServerEvent::PlayRefused { request, .. }
        | ServerEvent::Pause { request, .. }
        | ServerEvent::GetParameter { request, .. }
        | ServerEvent::SetParameter { request, .. } => Some(*request),
        _ => None,
    }
}

/// What the media has to say to a request.
pub(crate) fn answer(event: &ServerEvent, played: Duration) -> Result<ServerAnswer, Failure> {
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
        // The tone has no parameters.
        ServerEvent::SetParameter { parameters, .. } => {
            let names = parameters
                .entries()
                .iter()
                .map(|entry| entry.name().clone());
            Ok(ErrorAnswer::parameters_not_understood(names)?.into())
        }
        ServerEvent::GetParameter { parameters, .. } if !parameters.is_empty() => {
            Ok(ErrorAnswer::parameters_not_understood(parameters.iter().cloned())?.into())
        }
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
pub(crate) struct Peer {
    pub(crate) socket: TcpStream,
    pub(crate) unsent: Vec<u8>,
    /// The server has as much of this client waiting as it may.
    pub(crate) is_stopped: bool,
    /// The server is done with it, and this is how long the client has to read the rest.
    pub(crate) over_at: Option<Clock>,
}

impl Peer {
    /// Sends what the socket takes, and says whether the client is worth keeping.
    pub(crate) fn send(&mut self) -> bool {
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

pub(crate) fn is_for_later(error: &std::io::Error) -> bool {
    matches!(
        error.kind(),
        ErrorKind::WouldBlock | ErrorKind::TimedOut | ErrorKind::Interrupted
    )
}

/// How long a client of the example waits for the server.
pub(crate) const PATIENCE: Duration = Duration::from_secs(30);

/// Plays some packets with the client of this crate.
pub(crate) fn watch(server: SocketAddr) -> Result<(), Failure> {
    const PACKETS: usize = 5;
    let url = Url::parse(&format!("rtsp://{server}{PATH}"))?;
    let limits = Rtsp2Limits::for_profile(Profile::Device);
    let mut client = Client::new(ClientConfig::new(&url, limits, Rtsp2Timings::rfc7826())?);
    let mut socket = TcpStream::connect(server)?;
    socket.set_read_timeout(Some(PATIENCE))?;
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
        if count == 0 {
            return Err("the server closed the connection".into());
        }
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
