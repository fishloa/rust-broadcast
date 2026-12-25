//! The host of a [`Server`] in a test: a clock moved by hand, connections as byte strings, responses
//! read with `rtsp-types`, and a movie to serve.

use core::net::SocketAddr;
use core::time::Duration;
use std::collections::{BTreeMap, BTreeSet, VecDeque};

use broadcast_core::Profile;
use broadcast_core::stage::Instant;
use rtsp_runtime::v2::{
    AcceptRanges, Address, AddressPair, ConnectionId, ContentModification, DescribeAnswer,
    ErrorAnswer, Interval, MediaExtent, MediaProperties, MediaRange, NptTime, OptionsAnswer,
    ParameterAnswer, ParameterName, PauseAnswer, PlayAnswer, Position, RandomAccess, RangeFormat,
    Retention, Route, RtpInfo, Rtsp2ServerLimits, Rtsp2ServerTimings, Security, SeekStyle, Server,
    ServerAction, ServerAnswer, ServerConfig, ServerEvent, SessionHandle, SetParameterAnswer,
    SetupAnswer, SsrcInfo, StreamInfo, TextParameter, TextParameters, Ticket, TimeRange,
    TransportSpec,
};
use rtsp_runtime::{InterleavedFrame, StatusCode};
use url::Url;

use super::host::Sent;

pub const MOVIE: &str = "rtsp://example.com/movie/";
pub const PEER: &str = "192.0.2.53:40000";
pub const SDP: &str = "v=0\r\ns=movie\r\n";

pub fn uri(text: &str) -> Url {
    Url::parse(text).unwrap()
}

pub fn limits() -> Rtsp2ServerLimits {
    Rtsp2ServerLimits::for_profile(Profile::Device)
}

/// Session identifiers from a counter, so that two runs are the same.
pub fn counted(config: ServerConfig) -> ServerConfig {
    let mut count = 0u64;
    config.with_entropy(move |bytes| {
        count += 1;
        bytes.fill(0);
        bytes[8..].copy_from_slice(&count.to_be_bytes());
        Ok(())
    })
}

pub fn config() -> ServerConfig {
    counted(ServerConfig::new(limits(), Rtsp2ServerTimings::rfc7826()).unwrap())
}

/// A response as the client reads it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Got {
    pub status: u16,
    pub version: rtsp_types::Version,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

impl Got {
    pub fn header(&self, name: &str) -> Option<&str> {
        let found = self
            .headers
            .iter()
            .find(|(n, _)| n.eq_ignore_ascii_case(name));
        found.map(|(_, value)| value.as_str())
    }

    pub fn list(&self, name: &str) -> BTreeSet<String> {
        let value = self.header(name).unwrap_or_default();
        let items = value.split(',').map(|item| item.trim().to_owned());
        items.filter(|item| !item.is_empty()).collect()
    }

    pub fn session(&self) -> Option<&str> {
        self.header("Session").map(|v| v.split(';').next().unwrap())
    }

    pub fn cseq(&self) -> u32 {
        self.header("CSeq").expect("CSeq").parse().unwrap()
    }
}

pub struct Bench {
    pub server: Server,
    pub now: Instant,
    pub closed: BTreeSet<ConnectionId>,
    pub stopped: BTreeSet<ConnectionId>,
    pub written: BTreeMap<ConnectionId, Vec<u8>>,
    pub seen: Vec<ServerEvent>,
    ahead: VecDeque<ServerEvent>,
}

pub const fn conn(number: u64) -> ConnectionId {
    ConnectionId::new(number)
}

impl Bench {
    pub fn new(config: ServerConfig) -> Self {
        Self {
            server: Server::new(config),
            now: Instant::from_millis(1_000),
            closed: BTreeSet::new(),
            stopped: BTreeSet::new(),
            written: BTreeMap::new(),
            seen: Vec::new(),
            ahead: VecDeque::new(),
        }
    }

    /// A server with one client, number 1.
    pub fn connected() -> Self {
        let mut bench = Self::new(config());
        bench.accept(1);
        bench
    }

    pub fn accept(&mut self, number: u64) {
        self.accept_from(number, PEER, Security::Plain);
    }

    pub fn accept_from(&mut self, number: u64, peer: &str, security: Security) {
        let peer: SocketAddr = peer.parse().unwrap();
        self.server
            .on_accept(conn(number), peer, security, self.now)
            .unwrap();
    }

    pub fn wait(&mut self, time: Duration) {
        self.now = self.now.checked_add(time).unwrap();
        self.server.on_deadline(self.now);
        let due = self.server.next_deadline();
        assert!(due.is_none_or(|due| due > self.now), "{due:?}");
    }

    pub fn feed(&mut self, number: u64, bytes: &[u8]) {
        self.server.on_data(conn(number), bytes, self.now).unwrap();
    }

    /// `\n` stands for CRLF, and the empty line is added.
    pub fn send(&mut self, number: u64, text: &str) {
        self.feed(number, wire(text).as_bytes());
    }

    fn drain(&mut self) {
        while let Some(action) = self.server.poll(self.now) {
            match action {
                ServerAction::Write {
                    connection, bytes, ..
                } => {
                    assert!(!self.closed.contains(&connection), "written after the end");
                    self.written
                        .entry(connection)
                        .or_default()
                        .extend_from_slice(&bytes);
                }
                ServerAction::StopReading(connection) => {
                    assert!(self.stopped.insert(connection), "stopped twice");
                }
                ServerAction::ResumeReading(connection) => {
                    assert!(self.stopped.remove(&connection), "not stopped");
                }
                ServerAction::Close(connection) => {
                    assert!(self.closed.insert(connection), "closed twice");
                }
                other => panic!("{other:?}"),
            }
        }
    }

    /// What was written to a client since the last call: responses, and frames.
    pub fn received(&mut self, number: u64) -> (Vec<Got>, Vec<(u8, Vec<u8>)>) {
        self.drain();
        read_all(&self.written.remove(&conn(number)).unwrap_or_default())
    }

    /// What the server asked a client since the last call, and answered it.
    pub fn asked(&mut self, number: u64) -> (Vec<Sent>, Vec<Got>) {
        self.drain();
        let written = self.written.remove(&conn(number)).unwrap_or_default();
        let (responses, requests, frames) = sort_out(&written);
        assert_eq!(frames, []);
        (requests, responses)
    }

    /// Takes everything that was written, unread.
    pub fn drop_written(&mut self) {
        self.drain();
        self.written.clear();
    }

    /// The one request of the server since the last call, with nothing else.
    pub fn asked_one(&mut self, number: u64) -> Sent {
        let (mut requests, responses) = self.asked(number);
        assert_eq!((requests.len(), responses.len()), (1, 0), "{requests:#?}");
        requests.remove(0)
    }

    /// The bytes written to a client since the last call.
    pub fn responses_into(&mut self, number: u64, bytes: &mut Vec<u8>) {
        self.drain();
        bytes.extend(self.written.remove(&conn(number)).unwrap_or_default());
    }

    pub fn responses(&mut self, number: u64) -> Vec<Got> {
        let (responses, frames) = self.received(number);
        assert_eq!(frames, []);
        responses
    }

    pub fn next_event(&mut self) -> Option<ServerEvent> {
        self.ahead.pop_front().or_else(|| self.server.next_event())
    }

    /// How many events there are to read.
    pub fn pending(&mut self) -> usize {
        self.ahead
            .extend(core::iter::from_fn(|| self.server.next_event()));
        self.ahead.len()
    }

    pub fn events(&mut self) -> Vec<ServerEvent> {
        core::iter::from_fn(|| self.next_event()).collect()
    }

    /// Answers every question about the movie, until there is none, and keeps the events in `seen`.
    pub fn serve(&mut self) {
        while let Some(event) = self.next_event() {
            if let Some((ticket, answer)) = movie(&self.server, &event) {
                self.server.respond(ticket, answer, self.now).unwrap();
            }
            self.seen.push(event);
        }
    }

    /// One request that is served and answered.
    pub fn ask(&mut self, number: u64, text: &str) -> Got {
        self.send(number, text);
        self.serve();
        let mut responses = self.responses(number);
        assert_eq!(responses.len(), 1, "{text}: {responses:#?}");
        responses.remove(0)
    }

    /// A session with `streams` interleaved streams in Ready, and its identifier.
    pub fn ready(&mut self, number: u64, streams: u8) -> (SessionHandle, String) {
        let mut id = String::new();
        for stream in 0..streams {
            let session = if id.is_empty() {
                String::new()
            } else {
                format!("Session: {id}\n")
            };
            let text = format!(
                "{}{session}",
                setup(stream, "RTP/AVP/TCP;unicast;interleaved=0-1")
            );
            let got = self.ask(number, &text);
            assert_eq!(got.status, 200, "{got:#?}");
            id = got.session().unwrap().to_owned();
        }
        let session = self.server.sessions().last().unwrap();
        assert_eq!(self.server.session_id(session).unwrap().as_str(), id);
        self.seen.clear();
        (session, id)
    }

    pub fn playing(&mut self, number: u64, streams: u8) -> (SessionHandle, String) {
        let (session, id) = self.ready(number, streams);
        let got = self.ask(
            number,
            &format!("PLAY {MOVIE} RTSP/2.0\nCSeq: 9\nSession: {id}\n"),
        );
        assert_eq!(got.status, 200, "{got:#?}");
        self.seen.clear();
        (session, id)
    }
}

pub fn wire(text: &str) -> String {
    let text = text.replace('\n', "\r\n");
    let end = if text.ends_with("\r\n") {
        "\r\n"
    } else {
        "\r\n\r\n"
    };
    format!("{text}{end}")
}

pub fn track(number: u8) -> String {
    format!("{MOVIE}track{number}")
}

pub fn setup(stream: u8, transport: &str) -> String {
    format!(
        "SETUP {} RTSP/2.0\nCSeq: 1{stream}\nTransport: {transport}\nAccept-Ranges: npt\n",
        track(stream)
    )
}

pub fn read_all(bytes: &[u8]) -> (Vec<Got>, Vec<(u8, Vec<u8>)>) {
    let (responses, requests, frames) = sort_out(bytes);
    assert_eq!(requests, [], "nobody expects a request here");
    (responses, frames)
}

type Sorted = (Vec<Got>, Vec<Sent>, Vec<(u8, Vec<u8>)>);

/// Responses, requests of the server, and frames.
fn sort_out(mut bytes: &[u8]) -> Sorted {
    let mut responses = Vec::new();
    let mut requests = Vec::new();
    let mut frames = Vec::new();
    while !bytes.is_empty() {
        if bytes[0] == b'$' {
            let (frame, used) = InterleavedFrame::parse(bytes)
                .unwrap()
                .expect("a whole frame");
            frames.push((frame.channel, frame.payload.to_vec()));
            bytes = &bytes[used..];
            continue;
        }
        let (message, used) = rtsp_types::Message::<Vec<u8>>::parse(bytes).expect("a response");
        let rtsp_types::Message::Response(response) = message else {
            requests.push(Sent::read(&bytes[..used]));
            bytes = &bytes[used..];
            continue;
        };
        responses.push(Got {
            status: u16::from(response.status()),
            version: response.version(),
            headers: response
                .headers()
                .map(|(name, value)| (name.to_string(), value.as_str().to_owned()))
                .collect(),
            body: response.into_body(),
        });
        bytes = &bytes[used..];
    }
    (responses, requests, frames)
}

pub fn from_npt(seconds: u64) -> TimeRange {
    TimeRange::Npt(Interval::From(
        NptTime::at(Duration::from_secs(seconds)).unwrap(),
    ))
}

pub fn whole() -> MediaRange {
    let end = NptTime::at(Duration::from_secs(600)).unwrap();
    let start = NptTime::at(Duration::ZERO).unwrap();
    MediaRange::new([TimeRange::Npt(Interval::Between(start, end))])
}

pub fn position() -> Position {
    Position::new(from_npt(7), whole()).unwrap()
}

pub fn stored() -> MediaProperties {
    MediaProperties::new(
        RandomAccess::Anywhere(None),
        ContentModification::Immutable,
        Retention::Unlimited,
    )
}

pub fn npt() -> AcceptRanges {
    AcceptRanges::new([RangeFormat::Npt]).unwrap()
}

/// An offer with what the server has to add to it.
pub fn complete(offer: &TransportSpec) -> TransportSpec {
    let own = |port| Address::new("198.51.100.5".try_into().unwrap(), port);
    let offer = offer.clone().with_ssrc([0x93CB_001E]);
    match offer.route() {
        Route::Interleaved(_) => offer,
        _ => offer
            .with_src(AddressPair::new(own(9000), own(9001)))
            .unwrap(),
    }
}

pub fn set_up(offer: &TransportSpec) -> SetupAnswer {
    SetupAnswer::new(complete(offer), npt(), stored(), MediaExtent::Unchanged)
        .unwrap()
        .with_aggregate(uri(MOVIE))
}

pub fn play() -> PlayAnswer {
    PlayAnswer::new(from_npt(0), SeekStyle::Rap, MediaExtent::Unchanged).unwrap()
}

pub fn paused() -> PauseAnswer {
    PauseAnswer::new(from_npt(7), MediaExtent::Unchanged).unwrap()
}

pub fn rtp_info(url: &str) -> RtpInfo {
    RtpInfo::new([StreamInfo::new(&uri(url), SsrcInfo::new(0x93CB_001E, 1, 2)).unwrap()])
}

pub fn ticket(event: &ServerEvent) -> Option<Ticket> {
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

const LENGTH: &str = "length";

fn unknown<'n>(
    names: impl Iterator<Item = &'n ParameterName>,
) -> impl Iterator<Item = ParameterName> {
    let is_unknown = |name: &&ParameterName| !["volume", LENGTH].contains(&name.as_str());
    names.filter(is_unknown).cloned()
}

fn values(names: &[ParameterName]) -> TextParameters {
    let values = names.iter();
    TextParameters::new(values.map(|name| TextParameter::new(name.clone(), "3").unwrap()))
}

/// A server of one movie with tracks, that never changes a transport while it plays.
pub fn movie(_: &Server, event: &ServerEvent) -> Option<(Ticket, ServerAnswer)> {
    let is_there = |uri: &Url| uri.as_str().starts_with(MOVIE.trim_end_matches('/'));
    let error = |status| ErrorAnswer::new(status).unwrap().into();
    let answer: ServerAnswer = match event {
        ServerEvent::Options { uri, .. } | ServerEvent::Describe { uri, .. } if !is_there(uri) => {
            error(StatusCode::NotFound)
        }
        ServerEvent::Setup { uri, .. } if !is_there(uri) => error(StatusCode::NotFound),
        ServerEvent::Options { .. } => OptionsAnswer::new().into(),
        ServerEvent::Describe { .. } => DescribeAnswer::new("application/sdp", SDP)
            .unwrap()
            .with_content_base(uri(MOVIE))
            .into(),
        ServerEvent::Setup {
            change: Some(rtsp_runtime::v2::SessionState::Play),
            ..
        } => error(StatusCode::MethodNotValidInThisState),
        ServerEvent::Setup { offers, .. } => set_up(&offers[0]).into(),
        ServerEvent::Play { .. } => play().into(),
        ServerEvent::PlayRefused { .. } => position().into(),
        ServerEvent::Pause { .. } => paused().into(),
        // The movie has one parameter, `volume`, which is always 3, and `length`, which is fixed.
        ServerEvent::GetParameter { parameters, .. }
            if unknown(parameters.iter()).next().is_some() =>
        {
            let names = unknown(parameters.iter());
            ErrorAnswer::parameters_not_understood(names)
                .unwrap()
                .into()
        }
        ServerEvent::SetParameter { parameters, .. } => {
            let names = || parameters.entries().iter().map(TextParameter::name);
            let fixed = names().filter(|name| name.as_str() == LENGTH).cloned();
            let fixed: Vec<_> = fixed.collect();
            if unknown(names()).next().is_some() {
                ErrorAnswer::parameters_not_understood(unknown(names()))
                    .unwrap()
                    .into()
            } else if !fixed.is_empty() {
                ErrorAnswer::parameters_read_only(fixed).unwrap().into()
            } else {
                SetParameterAnswer::new().into()
            }
        }
        ServerEvent::GetParameter {
            parameters,
            queries,
            ..
        } if queries.is_empty() => ParameterAnswer::new()
            .with_parameters(values(parameters))
            .into(),
        ServerEvent::GetParameter { parameters, .. } => ParameterAnswer::new()
            .with_parameters(values(parameters))
            .with_accept_ranges(npt())
            .with_media_range(whole())
            .with_media_properties(stored())
            .with_range(from_npt(7))
            .unwrap()
            .with_rtp_info(RtpInfo::query())
            .into(),
        _ => return None,
    };
    Some((ticket(event)?, answer))
}
