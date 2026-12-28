//! Random clients against [`Server`], and what must hold whatever they do.
//!
//! [`Model`] says what RFC 7826 has a server answer and what it has left afterwards. It is written
//! from §10.2, §13, §17.4, §18.33, §18.49, §18.54 and App. B, and shares nothing with the server, nor
//! with `v2::Client`, which plays against the server by itself further down.

use core::time::Duration;
use std::collections::{BTreeMap, BTreeSet};

use broadcast_auth::Verifier;
use rtsp_runtime::StatusCode;
use rtsp_runtime::v2::{
    AcceptRanges, Action, Client, ConnectionId, ContentModification, ErrorAnswer, Event, Interval,
    MediaExtent, MediaProperties, MediaRange, PauseAnswer, PlayAnswer, PlayErrorAnswer,
    PlayRequest, Position, RandomAccess, RangeFormat, RedirectAnswer, Redirection, Retention,
    Security, SeekStyle, ServerAction, ServerAnswer, ServerConfig, ServerEvent, SessionHandle,
    SessionKey, SessionState, SetupAnswer, Startup, TimeRange, UtcTime,
};

use super::bench::{
    Bench, Got, MOVIE, conn, counted, from_npt, limits, movie, npt, rtp_info, ticket, track, uri,
};
use super::client_model::Random;
use super::host;

const STEPS: usize = 60;
pub const TRACKS: usize = 4;
const CONNECTIONS: usize = 3;
const MAX_SESSIONS: usize = 4;
const MAX_PER_CONNECTION: usize = 3;
const MAX_STREAMS: usize = 3;

/// The full length runs with the soak tests: `RUST_BROADCAST_SOAK=1`.
pub fn runs(few: u64) -> u64 {
    if std::env::var_os("RUST_BROADCAST_SOAK").is_some() {
        return 20_000;
    }
    few
}

// --- The model --------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum State {
    Ready,
    Play,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Stream {
    pub track: usize,
    /// The connection whose channels it uses, `None` for UDP.
    pub carrier: Option<Carrier>,
}

impl Stream {
    pub fn is_carried(&self) -> bool {
        matches!(self.carrier, Some(Carrier::On(_)))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Carrier {
    On(u64),
    Gone,
}

#[derive(Debug, Clone)]
pub struct Session {
    pub state: State,
    pub streams: Vec<Stream>,
    pub connection: Option<u64>,
    /// §21.1: whose it is.
    pub user: usize,
    pub made_on: Option<u64>,
    /// The time formats of the media, by the last SETUP.
    pub media: Formats,
    /// §10.5: since when nobody was heard of, in seconds.
    pub silent_since: u64,
    /// Media went out over a connection since the time was last looked at.
    pub has_media: bool,
    /// The host has a question about it.
    pub is_busy: bool,
    /// The connection on which its time ran out while the server had not read everything on it.
    pub parked_on: Option<u64>,
}

/// §18.49, without a `timeout` in the SETUP answer.
const TIMEOUT: u64 = 60;

impl Session {
    /// The design: media that goes out stands in for a sign of life, once, if all the session has goes
    /// over connections that are there.
    pub fn credit_media(&mut self, clock: u64) {
        let is_carried = self.state == State::Play && self.streams.iter().all(Stream::is_carried);
        if core::mem::take(&mut self.has_media) && is_carried {
            self.is_heard(clock);
        }
    }

    /// The time does not count while the client waits for the server.
    pub fn is_excused(&self) -> bool {
        self.is_busy || self.parked_on.is_some()
    }

    pub fn is_heard(&mut self, clock: u64) {
        self.silent_since = clock;
        self.parked_on = None;
    }
}

/// Which time formats: NPT, clock.
pub type Formats = [bool; 2];
pub const FORMATS: [Formats; 3] = [[true, false], [false, true], [true, true]];

fn formats(which: Formats) -> AcceptRanges {
    let all = [RangeFormat::Npt, RangeFormat::Clock].into_iter();
    AcceptRanges::new(
        all.zip(which)
            .filter_map(|(format, is_in)| is_in.then_some(format)),
    )
    .unwrap()
}

/// What may be wrong with a request, one thing at a time.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Fault {
    None,
    NoCseq,
    Version,
    Method,
    Feature,
    NoTransport,
    NoFormats,
    SecureTransport,
    ForeignHost,
    RangeFormat,
    RangeSyntax,
    /// Parameters in a format that nobody has.
    Body,
    /// Parameters that are not what their format says.
    BadBody,
    /// A parameter that is not there, that is there, and that is there and fixed.
    Unknown,
    Volume,
    Length,
}

const FAULTS: [Fault; 15] = [
    Fault::NoCseq,
    Fault::Version,
    Fault::Method,
    Fault::Feature,
    Fault::NoTransport,
    Fault::NoFormats,
    Fault::SecureTransport,
    Fault::ForeignHost,
    Fault::RangeFormat,
    Fault::RangeSyntax,
    Fault::Body,
    Fault::BadBody,
    Fault::Unknown,
    Fault::Volume,
    Fault::Length,
];

/// What the host makes of a request that gets that far.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mood {
    Willing,
    Refuses,
    Redirects,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Uri {
    Aggregate,
    Track(usize),
    Server,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Naming {
    Nothing,
    Session(usize),
    Unknown,
    Pipeline(u64),
}

#[derive(Debug, Clone)]
pub struct Request {
    pub method: &'static str,
    pub uri: Uri,
    pub naming: Naming,
    pub fault: Fault,
    pub udp: bool,
    pub mood: Mood,
    pub user: usize,
    /// In `Accept-Ranges`.
    pub reads: Formats,
    /// What the host says of the media when this is a SETUP, and whether it is live.
    pub media: Formats,
    pub is_live: bool,
    /// The format of the `Range` in a PLAY.
    pub range: Option<usize>,
    /// A PLAY that the host was asked about when every stream had its connection.
    pub was_ready: bool,
}

#[derive(Debug, Default)]
pub struct Model {
    /// By the order they were made in.
    pub sessions: BTreeMap<usize, Session>,
    pub made: usize,
    pub pipelines: BTreeMap<(u64, usize, u64), usize>,
    pub clock: u64,
    /// First SETUPs that the host has over other connections: each has a place.
    pub reserved: usize,
    /// Connections on which something waits that the server has not looked at.
    pub behind: BTreeSet<u64>,
}

#[derive(Debug, PartialEq, Eq)]
pub struct Expected {
    pub status: u16,
    /// The session the response names.
    pub session: Option<usize>,
}

fn expected(status: u16, session: Option<usize>) -> Expected {
    Expected { status, session }
}

impl Model {
    /// §12: one request after another, each finished before the next.
    pub fn handle(&mut self, connection: u64, request: &Request) -> Expected {
        match request.fault {
            // App. H, §17.4.1, §13.
            Fault::Version => return expected(505, None),
            Fault::NoCseq => return expected(400, None),
            _ => {}
        }
        let names_a_session = request.method != "DESCRIBE" || request.fault == Fault::Method;
        let named = match &request.naming {
            // §21.1: to another user it is not there.
            Naming::Session(number) => match self.sessions.get(number) {
                Some(session) if session.user == request.user => Some(Some(*number)),
                _ => None,
            },
            Naming::Unknown => None,
            Naming::Pipeline(id) => {
                let binding = (connection, request.user, *id);
                Some(self.pipelines.get(&binding).copied())
            }
            Naming::Nothing => Some(None),
        };
        // §10.5: "RTSP requests with a Session header", whatever becomes of them.
        let heard = named.flatten().filter(|_| names_a_session);
        if let Some(session) = heard.and_then(|number| self.sessions.get_mut(&number)) {
            session.is_heard(self.clock);
        }
        if request.fault == Fault::Method {
            return expected(501, None);
        }
        let session = if names_a_session {
            // §18.49: 454 "MUST be returned if the session identifier is invalid". A feature that is
            // not there is told first or last, the RFC does not say; the server says 551 first.
            match (named, request.fault) {
                (None, Fault::Feature) => return expected(551, None),
                (None, _) => return expected(454, None),
                (Some(session), _) => session,
            }
        } else {
            None
        };
        // §10.2: "the most recently used client-to-server connection".
        if let Some(entry) = session.and_then(|number| self.sessions.get_mut(&number)) {
            entry.connection = Some(connection);
        }
        if request.fault == Fault::Feature {
            return expected(551, session);
        }
        match request.method {
            "SETUP" => self.setup(connection, request, session),
            "PLAY" | "PAUSE" | "TEARDOWN" => match session {
                Some(number) => self.control(request, number),
                None => expected(454, None),
            },
            "SET_PARAMETER" | "GET_PARAMETER" => match (request.method, request.fault) {
                // §13.8, §13.9.
                (_, Fault::Body) => expected(415, session),
                // App. F.
                (_, Fault::BadBody) => expected(400, session),
                (method, fault @ (Fault::Unknown | Fault::Volume | Fault::Length)) => {
                    let status = match (method, fault) {
                        (_, Fault::Unknown) => 451,
                        ("SET_PARAMETER", Fault::Length) => 458,
                        _ => 200,
                    };
                    self.ask_host(request, session)
                        .unwrap_or(expected(status, session))
                }
                _ => expected(200, session),
            },
            "OPTIONS" => {
                let streams = session.map(|number| &self.sessions[&number].streams);
                let is_known = match request.uri {
                    Uri::Server => true,
                    Uri::Aggregate => session.is_some(),
                    Uri::Track(track) => {
                        streams.is_some_and(|all| all.iter().any(|one| one.track == track))
                    }
                };
                if is_known {
                    return expected(200, session);
                }
                self.ask_host(request, session)
                    .unwrap_or(expected(200, session))
            }
            _ => self.ask_host(request, None).unwrap_or(expected(200, None)),
        }
    }

    /// The session a request is about, if it is there.
    pub fn named(&self, connection: u64, request: &Request) -> Option<usize> {
        if request.method == "DESCRIBE" {
            return None;
        }
        match &request.naming {
            Naming::Session(number) => {
                let session = self.sessions.get(number)?;
                (session.user == request.user).then_some(*number)
            }
            Naming::Pipeline(id) => {
                let binding = (connection, request.user, *id);
                self.pipelines.get(&binding).copied()
            }
            Naming::Unknown | Naming::Nothing => None,
        }
    }

    /// The outcome when the host does not do what was asked. App. B.4: 3rr ends the session, 4xx
    /// changes nothing.
    fn ask_host(&mut self, request: &Request, session: Option<usize>) -> Option<Expected> {
        match request.mood {
            Mood::Willing => None,
            Mood::Refuses => Some(expected(403, session)),
            Mood::Redirects => {
                session.into_iter().for_each(|number| self.end(number));
                Some(expected(302, None))
            }
        }
    }

    pub fn end(&mut self, number: usize) {
        self.sessions.remove(&number);
        self.pipelines.retain(|_, bound| *bound != number);
    }

    fn setup(&mut self, connection: u64, request: &Request, session: Option<usize>) -> Expected {
        // §13.3, §18.5: mandatory.
        if matches!(request.fault, Fault::NoTransport | Fault::NoFormats) {
            return expected(400, session);
        }
        let known = match (session, request.uri) {
            (Some(number), Uri::Track(track)) => {
                let entry = &self.sessions[&number];
                entry.streams.iter().any(|stream| stream.track == track)
            }
            _ => false,
        };
        match session {
            Some(number) if !known => {
                let entry = &self.sessions[&number];
                if entry.state == State::Play {
                    return expected(455, session);
                }
                if request.uri == Uri::Aggregate {
                    return expected(459, session);
                }
                if entry.streams.len() >= MAX_STREAMS {
                    return expected(503, session);
                }
            }
            None => {
                let mine = |entry: &&Session| {
                    entry.connection == Some(connection) || entry.made_on == Some(connection)
                };
                if self.sessions.len() + self.reserved >= MAX_SESSIONS
                    || self.sessions.values().filter(mine).count() >= MAX_PER_CONNECTION
                {
                    return expected(503, None);
                }
            }
            _ => {}
        }
        match request.fault {
            Fault::SecureTransport => return expected(461, session),
            Fault::ForeignHost => return expected(463, session),
            _ => {}
        }
        if let Some(refused) = self.ask_host(request, session) {
            return refused;
        }
        let Uri::Track(track) = request.uri else {
            // The host has no such stream.
            return expected(404, session);
        };
        // §13.3: no time format in common.
        if !(0..2).any(|at| request.reads[at] && request.media[at]) {
            return expected(456, session);
        }
        let carrier = (!request.udp).then_some(Carrier::On(connection));
        let stream = Stream { track, carrier };
        let number = match session {
            Some(number) => {
                let entry = self.sessions.get_mut(&number).unwrap();
                entry.media = request.media;
                let streams = &mut entry.streams;
                match streams.iter_mut().find(|stream| stream.track == track) {
                    Some(old) => *old = stream,
                    None => streams.push(stream),
                }
                number
            }
            None => {
                let number = self.made;
                self.made += 1;
                let session = Session {
                    state: State::Ready,
                    streams: vec![stream],
                    connection: Some(connection),
                    user: request.user,
                    made_on: Some(connection),
                    media: request.media,
                    silent_since: self.clock,
                    has_media: false,
                    is_busy: false,
                    parked_on: None,
                };
                self.sessions.insert(number, session);
                if let Naming::Pipeline(id) = request.naming {
                    self.pipelines
                        .insert((connection, request.user, id), number);
                }
                number
            }
        };
        expected(200, Some(number))
    }

    fn control(&mut self, request: &Request, number: usize) -> Expected {
        let named = Some(number);
        let entry = self.sessions.get_mut(&number).unwrap();
        let is_one_of_several = match request.uri {
            Uri::Aggregate => false,
            Uri::Track(track) if entry.streams.iter().any(|stream| stream.track == track) => {
                entry.streams.len() > 1
            }
            _ => return expected(404, named),
        };
        match request.method {
            // §13.4.2, §13.6.
            "PLAY" | "PAUSE" if is_one_of_several => return expected(460, named),
            "TEARDOWN" if is_one_of_several && entry.state == State::Play => {
                return expected(455, named);
            }
            "TEARDOWN" if is_one_of_several => {
                let gone = request.uri;
                entry
                    .streams
                    .retain(|stream| Uri::Track(stream.track) != gone);
                return expected(200, named);
            }
            "TEARDOWN" => {
                self.end(number);
                return expected(200, None);
            }
            _ => {}
        }
        if request.method == "PLAY" {
            match request.fault {
                Fault::RangeSyntax => return expected(400, named),
                Fault::RangeFormat => return expected(456, named),
                Fault::None if request.range.is_some_and(|at| !entry.media[at]) => {
                    return expected(456, named);
                }
                _ => {}
            }
            let mut streams = entry.streams.iter();
            let is_gone = streams.any(|stream| stream.carrier == Some(Carrier::Gone));
            if is_gone && !request.was_ready {
                return expected(464, named);
            }
        }
        if let Some(refused) = self.ask_host(request, named) {
            return refused;
        }
        let entry = self.sessions.get_mut(&number).unwrap();
        entry.state = match request.method {
            "PLAY" => State::Play,
            _ => State::Ready,
        };
        expected(200, named)
    }

    pub fn close(&mut self, connection: u64) {
        self.pipelines.retain(|(on, ..), _| *on != connection);
        for session in self.sessions.values_mut() {
            let mut carriers = session.streams.iter().map(|stream| stream.carrier);
            if carriers.any(|carrier| carrier == Some(Carrier::On(connection))) {
                session.credit_media(self.clock);
            }
            let was_excused = session.is_excused();
            if session.connection == Some(connection) {
                if self.behind.contains(&connection) {
                    session.is_heard(self.clock);
                }
                session.connection = None;
                // The question came over it (§10.2), and is over with it.
                session.is_busy = false;
            }
            if session.made_on == Some(connection) {
                session.made_on = None;
            }
            if session.parked_on == Some(connection) {
                session.parked_on = None;
            }
            for stream in &mut session.streams {
                if stream.carrier == Some(Carrier::On(connection)) {
                    stream.carrier = Some(Carrier::Gone);
                }
            }
            if was_excused && !session.is_excused() {
                session.silent_since = self.clock;
            }
        }
    }

    /// App. B.4: the server times the session out once the specified period has passed.
    pub fn wait(&mut self, seconds: u64) {
        self.clock += seconds;
        let is_over = |session: &Session| {
            !session.is_excused() && self.clock - session.silent_since >= TIMEOUT
        };
        let sessions = self.sessions.iter();
        let over: Vec<_> = sessions
            .filter_map(|(number, session)| is_over(session).then_some(*number))
            .collect();
        for number in over {
            let session = self.sessions.get_mut(&number).unwrap();
            session.credit_media(self.clock);
            if session.silent_since == self.clock {
                continue;
            }
            // The design: a sign of life may be in what was not read.
            session.parked_on = session.connection.filter(|on| self.behind.contains(on));
            if session.parked_on.is_none() {
                self.end(number);
            }
        }
    }

    /// Whether the server has not looked at everything on `connection`.
    pub fn is_behind(&mut self, connection: u64, is_behind: bool) {
        if is_behind {
            self.behind.insert(connection);
            return;
        }
        self.behind.remove(&connection);
        for session in self.sessions.values_mut() {
            if session.parked_on == Some(connection) {
                session.parked_on = None;
                if !session.is_excused() {
                    session.silent_since = self.clock;
                }
            }
        }
    }
}

// --- Model against server ---------------------------------------------------

/// What the host knows of its media, by session.
pub type Media = BTreeMap<SessionHandle, (AcceptRanges, bool)>;

struct World {
    bench: Bench,
    media: Media,
    model: Model,
    random: Random,
    /// The identifiers of the sessions of the model, also of those that are over.
    ids: Vec<String>,
    open: BTreeSet<u64>,
    accepted: u64,
    cseq: u32,
    log: Vec<String>,
    /// Every status there was.
    statuses: BTreeSet<u16>,
}

pub fn small_config() -> ServerConfig {
    let engine = limits()
        .engine
        .with_max_sessions(MAX_SESSIONS)
        .with_max_streams(MAX_STREAMS)
        // So that a queue in which three requests wait can be full.
        .with_transport(limits().engine.transport.with_max_inbound_bytes(700));
    let bounds = limits()
        .with_engine(engine)
        .with_max_sessions_per_connection(MAX_PER_CONNECTION)
        .with_max_queued_requests(3);
    let timings = rtsp_runtime::v2::Rtsp2ServerTimings::rfc7826();
    counted(ServerConfig::new(bounds, timings).unwrap())
}

/// The same server behind a proxy that says who the user is.
fn users_config() -> ServerConfig {
    let trusted = vec!["192.0.2.53/32".parse().unwrap()];
    small_config().with_verifier(Verifier::forwarded_from("X-User", None, trusted))
}

fn noon() -> TimeRange {
    let noon = "2026-12-24T12:00:00Z".parse().unwrap();
    TimeRange::Clock(Interval::From(UtcTime::new(noon).unwrap()))
}

/// A range in the format that an event asks for.
fn range_in(format: &RangeFormat) -> TimeRange {
    match format {
        RangeFormat::Npt => from_npt(7),
        RangeFormat::Clock => noon(),
        other => panic!("nobody has {other:?}"),
    }
}

fn uri_of(uri: Uri) -> String {
    match uri {
        Uri::Aggregate => MOVIE.to_owned(),
        Uri::Track(number) => track(u8::try_from(number).unwrap()),
        Uri::Server => "*".to_owned(),
    }
}

/// The host in the mood the request was made for. Everything it says follows from the event and from
/// what it said of the media itself, so the server takes every answer.
pub fn host_answer(
    bench: &Bench,
    media: &mut Media,
    event: &ServerEvent,
    wanted: Option<&Request>,
) -> Option<ServerAnswer> {
    ticket(event)?;
    let mood = wanted.map_or(Mood::Willing, |request| request.mood);
    let ranges = |formats: &AcceptRanges| MediaRange::new(formats.formats().iter().map(range_in));
    let of = |session: &SessionHandle| {
        let known = media.get(session).cloned();
        known.unwrap_or_else(|| (npt(), false))
    };
    let position = |session: &SessionHandle, format: &RangeFormat| {
        Position::new(range_in(format), ranges(&of(session).0)).unwrap()
    };
    let extent = |session: &SessionHandle| match of(session) {
        (formats, true) => MediaExtent::Now(ranges(&formats)),
        _ => MediaExtent::Unchanged,
    };
    if let ServerEvent::PlayRefused {
        session,
        format,
        formats,
        ..
    } = event
    {
        assert!(formats.formats().contains(format), "{event:?}");
        // Any of them will do.
        let any = formats.formats().last().unwrap();
        return Some(position(session, any).into());
    }
    let forbidden = || ErrorAnswer::new(StatusCode::Forbidden).unwrap();
    Some(match (mood, event) {
        (Mood::Redirects, _) => {
            let there = uri("rtsp://other.example.com/movie");
            RedirectAnswer::new(Redirection::Found, there)
                .unwrap()
                .into()
        }
        (
            Mood::Refuses,
            ServerEvent::Play {
                session, format, ..
            },
        ) => PlayErrorAnswer::new(forbidden(), position(session, format)).into(),
        (Mood::Refuses, _) => forbidden().into(),
        (_, ServerEvent::Setup { uri, .. }) if !uri.path().contains("track") => {
            ErrorAnswer::new(StatusCode::NotFound).unwrap().into()
        }
        // This host lets a transport change while it plays.
        (
            _,
            ServerEvent::Setup {
                session,
                offers,
                uri,
                change,
                accept_ranges,
                ..
            },
        ) => {
            let ours = wanted.map_or_else(npt, |request| formats(request.media));
            let is_live = wanted.is_some_and(|request| request.is_live);
            let mut common = ours.formats().iter();
            let common = common.find(|format| accept_ranges.formats().contains(format));
            let Some(common) = common else {
                return Some(ErrorAnswer::range_format(&ours).into());
            };
            let (content, extent) = if is_live {
                let extent = MediaExtent::Now(ranges(&ours));
                (ContentModification::TimeProgressing, extent)
            } else {
                (ContentModification::Immutable, MediaExtent::Unchanged)
            };
            let properties =
                MediaProperties::new(RandomAccess::NoSeeking, content, Retention::Unlimited);
            let transport = super::bench::complete(&offers[0]);
            let mut answer = SetupAnswer::new(transport, ours.clone(), properties, extent)
                .unwrap()
                .with_aggregate(super::bench::uri(MOVIE));
            if *change == Some(SessionState::Play) {
                let info = rtp_info(uri.as_str());
                answer = answer.with_change_point(range_in(common), info).unwrap();
            }
            media.insert(*session, (ours, is_live));
            answer.into()
        }
        (
            _,
            ServerEvent::Play {
                session, format, ..
            },
        ) => PlayAnswer::new(range_in(format), SeekStyle::Next, extent(session))
            .unwrap()
            .into(),
        (
            _,
            ServerEvent::Pause {
                session, format, ..
            },
        ) => PauseAnswer::new(range_in(format), extent(session))
            .unwrap()
            .into(),
        _ => movie(&bench.server, event)?.1,
    })
}

impl World {
    fn new(seed: u64) -> Self {
        let mut world = Self {
            bench: Bench::new(users_config()),
            media: Media::new(),
            model: Model::default(),
            random: Random::new(seed),
            ids: Vec::new(),
            open: BTreeSet::new(),
            accepted: 0,
            cseq: 0,
            log: Vec::new(),
            statuses: BTreeSet::new(),
        };
        world.accept();
        world
    }

    fn accept(&mut self) -> u64 {
        self.accepted += 1;
        self.bench.accept(self.accepted);
        self.open.insert(self.accepted);
        self.accepted
    }

    fn connection(&mut self) -> u64 {
        if self.open.is_empty() || self.open.len() < CONNECTIONS && self.random.one_in(8) {
            return self.accept();
        }
        let at = self.random.below(self.open.len());
        *self.open.iter().nth(at).unwrap()
    }

    fn request(&mut self) -> Request {
        const METHODS: [&str; 12] = [
            "SETUP",
            "SETUP",
            "SETUP",
            "SETUP",
            "PLAY",
            "PLAY",
            "PAUSE",
            "TEARDOWN",
            "OPTIONS",
            "DESCRIBE",
            "SET_PARAMETER",
            "GET_PARAMETER",
        ];
        let method = METHODS[self.random.below(METHODS.len())];
        let uri = match self.random.below(3) {
            0 if method != "SETUP" || self.random.one_in(5) => Uri::Aggregate,
            1 if method == "OPTIONS" => Uri::Server,
            _ => Uri::Track(self.random.below(TRACKS)),
        };
        let naming = match self.random.below(12) {
            0 | 1 => Naming::Nothing,
            2 => Naming::Unknown,
            3 | 4 => Naming::Pipeline(self.random.below(3) as u64),
            _ if self.ids.is_empty() => Naming::Nothing,
            // Most of the time one that may still be there.
            _ => {
                let from = self.ids.len().saturating_sub(4);
                Naming::Session(from + self.random.below(self.ids.len() - from))
            }
        };
        let mut fault = Fault::None;
        if self.random.one_in(5) {
            fault = FAULTS[self.random.below(FAULTS.len())];
        }
        let applies = match fault {
            Fault::NoTransport | Fault::NoFormats | Fault::SecureTransport | Fault::ForeignHost => {
                method == "SETUP"
            }
            Fault::RangeFormat | Fault::RangeSyntax => method == "PLAY",
            Fault::Body | Fault::BadBody | Fault::Unknown | Fault::Volume | Fault::Length => {
                method.ends_with("PARAMETER")
            }
            _ => true,
        };
        Request {
            method,
            uri,
            naming,
            fault: if applies { fault } else { Fault::None },
            udp: self.random.one_in(4),
            mood: match self.random.below(10) {
                0 => Mood::Refuses,
                1 if self.random.one_in(2) => Mood::Redirects,
                _ => Mood::Willing,
            },
            user: usize::from(self.random.one_in(5)),
            reads: FORMATS[self.random.below(FORMATS.len())],
            media: FORMATS[self.random.below(FORMATS.len())],
            is_live: self.random.one_in(3),
            range: Some(self.random.below(4)).filter(|format| *format < 2),
            was_ready: false,
        }
    }

    fn write(&mut self, request: &Request) -> String {
        self.cseq += 1;
        let version = match request.fault {
            Fault::Version => "RTSP/3.0",
            _ => "RTSP/2.0",
        };
        let method = match request.fault {
            Fault::Method => "RECORD",
            _ => request.method,
        };
        let uri = match (request.fault, request.uri) {
            // `*` is for OPTIONS.
            (Fault::Method, Uri::Server) => MOVIE.to_owned(),
            (_, uri) => uri_of(uri),
        };
        let mut text = format!(
            "{method} {uri} {version}\r\nX-User: user{}\r\n",
            request.user
        );
        if request.fault != Fault::NoCseq {
            text.push_str(&format!("CSeq: {}\r\n", self.cseq));
        }
        match &request.naming {
            Naming::Nothing => {}
            Naming::Session(number) => {
                text.push_str(&format!("Session: {}\r\n", self.ids[*number]));
            }
            Naming::Unknown => text.push_str("Session: nobodyknows\r\n"),
            Naming::Pipeline(id) => text.push_str(&format!("Pipelined-Requests: {id}\r\n")),
        }
        if request.method == "SETUP" {
            let port = 4000 + self.random.below(100);
            let transport = match (request.fault, request.udp) {
                (Fault::SecureTransport, _) => "RTP/SAVP;unicast;dest_addr=\":1\"".to_owned(),
                (Fault::ForeignHost, _) => "RTP/AVP;unicast;dest_addr=\"192.0.2.1:1\"".to_owned(),
                (_, true) => format!("RTP/AVP;unicast;dest_addr=\":{port}\"/\":{}\"", port + 1),
                (_, false) => {
                    let channel = self.random.below(255);
                    format!("RTP/AVP/TCP;unicast;interleaved={channel}-{}", channel + 1)
                }
            };
            if request.fault != Fault::NoTransport {
                text.push_str(&format!("Transport: {transport}\r\n"));
            }
            if request.fault != Fault::NoFormats {
                text.push_str(&format!("Accept-Ranges: {}\r\n", formats(request.reads)));
            }
        }
        if request.method == "PLAY"
            && !matches!(request.fault, Fault::RangeFormat | Fault::RangeSyntax)
            && let Some(at) = request.range
        {
            let range = ["npt=3-", "clock=20261224T110000Z-"][at];
            text.push_str(&format!("Range: {range}\r\n"));
        }
        match request.fault {
            Fault::Feature => text.push_str("Require: x.y\r\n"),
            Fault::RangeFormat => text.push_str("Range: smpte=0:10:00-\r\n"),
            Fault::RangeSyntax => text.push_str("Range: npt\r\n"),
            Fault::Body | Fault::BadBody | Fault::Unknown | Fault::Volume | Fault::Length => {
                let (content_type, body) = match request.fault {
                    Fault::Body => ("application/json", "{}"),
                    Fault::BadBody => ("text/parameters", "no line end"),
                    Fault::Unknown => ("text/parameters", "nothing: 1\r\nvolume: 2\r\n"),
                    Fault::Volume => ("Text/Parameters;charset=utf-8", "volume: 3\r\n"),
                    _ => ("text/parameters", "length: 3\r\n"),
                };
                text.push_str(&format!(
                    "Content-Type: {content_type}\r\nContent-Length: {}\r\n\r\n{body}",
                    body.len()
                ));
                return text;
            }
            _ => {}
        }
        text.push_str("\r\n");
        text
    }

    /// Some requests in one go, answered one after the other.
    fn exchange(&mut self) {
        let connection = self.connection();
        let count = 1 + if self.random.one_in(4) {
            self.random.below(6)
        } else {
            0
        };
        let requests: Vec<_> = (0..count).map(|_| self.request()).collect();
        let mut bytes = String::new();
        for request in &requests {
            let text = self.write(request);
            self.log.push(format!("{connection}: {request:?}"));
            bytes.push_str(&text);
        }
        let cut = self.random.below(bytes.len() + 1);
        let mut asked = requests.iter();
        let mut answered = Vec::new();
        for piece in [&bytes[..cut], &bytes[cut..]] {
            self.bench.feed(connection, piece.as_bytes());
            self.serve(connection, &mut asked, &mut answered);
        }
        assert_eq!(answered.len(), requests.len(), "{:#?}", self.log);
        for (request, got) in requests.iter().zip(&answered) {
            let wanted = self.model.handle(connection, request);
            self.compare(request, got, &wanted);
        }
        self.check_states();
    }

    /// Answers what the host is asked. Which request a question belongs to follows from how many
    /// have been answered.
    fn serve<'a>(
        &mut self,
        connection: u64,
        asked: &mut (impl Iterator<Item = &'a Request> + Clone),
        answered: &mut Vec<Got>,
    ) {
        loop {
            let done = self.bench.responses(connection);
            for got in done {
                asked.next();
                answered.push(got);
            }
            let Some(event) = self.bench.next_event() else {
                return;
            };
            let wanted = asked.clone().next();
            if let Some(answer) = host_answer(&self.bench, &mut self.media, &event, wanted) {
                let now = self.bench.now;
                let request = ticket(&event).unwrap();
                self.bench.server.respond(request, answer, now).unwrap();
            }
        }
    }

    fn compare(&mut self, request: &Request, got: &Got, wanted: &Expected) {
        let what = format!("{request:?}: {got:#?} {:#?}", self.log);
        assert_eq!(got.status, wanted.status, "{what}");
        self.statuses.insert(got.status);
        match (wanted.session, got.session()) {
            (Some(number), Some(id)) if number == self.ids.len() => self.ids.push(id.to_owned()),
            (Some(number), id) => assert_eq!(id, Some(&*self.ids[number]), "{what}"),
            (None, id) => assert_eq!(id, None, "{what}"),
        }
        // §18, Figures 2 and 3, and §13.4.1.
        let needs: &[&str] = match (request.method, wanted.status) {
            (_, 505) => &[],
            (_, 501) => &["Public"],
            (_, 455) => &["Allow"],
            (_, 551) => &["Unsupported"],
            ("OPTIONS", 200) => &["Public"],
            ("SETUP", 200) => &["Transport", "Accept-Ranges", "Media-Properties"],
            ("PLAY", 200) => &["Range", "Seek-Style"],
            ("PAUSE", 200) => &["Range"],
            ("PLAY", 456) => &["Accept-Ranges", "Range", "Media-Range"],
            ("PLAY", 302) => &["Location"],
            ("PLAY", _) if wanted.session.is_some() => &["Range", "Media-Range"],
            (_, 302) => &["Location"],
            _ => &[],
        };
        for name in needs {
            assert!(got.header(name).is_some(), "{name} {what}");
        }
        if wanted.status == 551 && request.method == "PLAY" && wanted.session.is_some() {
            assert!(got.header("Range").is_some(), "{what}");
        }
        assert_eq!(got.header("CSeq").is_some(), request.fault != Fault::NoCseq);
    }

    fn check_states(&mut self) {
        let server = &self.bench.server;
        let mut real = BTreeMap::new();
        for session in server.sessions() {
            let id = server.session_id(session).unwrap().as_str().to_owned();
            let streams = server.streams(session);
            let streams: Vec<_> = streams.iter().map(|(_, uri)| uri.to_string()).collect();
            let connection = server.connection(session).map(|id| id.get());
            real.insert(id, (server.state(session).unwrap(), streams, connection));
        }
        let mut believed = BTreeMap::new();
        for (number, session) in &self.model.sessions {
            let state = match session.state {
                State::Ready => SessionState::Ready,
                State::Play => SessionState::Play,
            };
            let streams = session.streams.iter();
            let streams = streams.map(|stream| uri_of(Uri::Track(stream.track)));
            let entry = (state, streams.collect::<Vec<_>>(), session.connection);
            believed.insert(self.ids[*number].clone(), entry);
        }
        assert_eq!(real, believed, "{:#?}", self.log);
    }

    /// A connection ends, sometimes with a request at the host, which then never happened.
    fn close(&mut self) {
        let connection = self.connection();
        if self.random.one_in(2) {
            let request = self.request();
            let is_harmless = matches!(request.method, "SETUP" | "PLAY" | "PAUSE");
            if is_harmless && request.fault == Fault::None && request.naming == Naming::Nothing {
                let text = self.write(&request);
                self.bench.feed(connection, text.as_bytes());
                self.log
                    .push(format!("{connection}: {request:?} at the end"));
            }
        }
        self.bench
            .server
            .on_closed(conn(connection), self.bench.now)
            .unwrap();
        self.bench.events();
        self.open.remove(&connection);
        self.model.close(connection);
        self.log.push(format!("{connection} closed"));
        self.check_states();
    }

    /// The host sends a packet of each stream it can, over the connection it was set up on.
    fn send_media(&mut self) {
        for session in self.bench.server.sessions().collect::<Vec<_>>() {
            let id = self.bench.server.session_id(session).unwrap().to_string();
            let number = self.ids.iter().position(|known| *known == id).unwrap();
            for (stream, _) in self.bench.server.streams(session) {
                if self.bench.server.send_rtp(stream, b"media").is_ok() {
                    let session = self.model.sessions.get_mut(&number).unwrap();
                    assert_eq!(session.state, State::Play);
                    session.has_media = true;
                }
            }
        }
        self.bench.drop_written();
        self.log.push("media".to_owned());
    }

    /// Time passes: connections without a session go, and sessions without a client.
    fn wait(&mut self) {
        let time = [1, 9, 29, 30, 59, 60][self.random.below(6)];
        self.log.push(format!("{time} s pass"));
        self.bench.wait(Duration::from_secs(time));
        self.model.wait(time);
        for number in self.open.clone() {
            assert_eq!(self.bench.responses(number), []);
            if self.bench.closed.contains(&conn(number)) {
                let owns = |session: &Session| session.connection == Some(number);
                assert!(!self.model.sessions.values().any(owns), "{:#?}", self.log);
                self.open.remove(&number);
                self.model.close(number);
                self.log.push(format!("{number} idle"));
            }
        }
        self.bench.events();
        self.check_states();
    }
}

#[test]
fn server_and_model_agree_after_every_step() {
    let mut statuses = BTreeSet::new();
    for seed in 1..=runs(1_000) {
        let mut world = World::new(seed);
        for _ in 0..STEPS {
            match world.random.below(20) {
                0 => world.close(),
                1 => {
                    if world.random.one_in(2) {
                        world.send_media();
                    }
                    world.wait();
                }
                _ => world.exchange(),
            }
        }
        statuses.extend(world.statuses);
    }
    let wanted = [
        200, 302, 400, 403, 404, 415, 451, 454, 455, 456, 458, 459, 460, 461, 463, 464, 501, 503,
        505, 551,
    ];
    assert_eq!(statuses, BTreeSet::from(wanted), "all of them came up");
}

// --- However the bytes are cut ----------------------------------------------

/// When the host answers.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Host {
    /// After every read.
    AtOnce,
    /// Once all has been read.
    AtLast,
}

#[derive(Debug, PartialEq, Default)]
struct Seen {
    events: Vec<ServerEvent>,
    actions: Vec<(ConnectionId, ServerAction)>,
}

const ANSWER: &[u8] = b"RTSP/2.0 200 OK\r\nCSeq: 1\r\n\r\n";

fn replay(pieces: &[&[u8]], host: Host) -> Seen {
    let mut bench = Bench::new(small_config());
    bench.accept(1);
    let mut seen = Seen::default();
    let mut media = Media::new();
    let mut serve = |bench: &mut Bench, seen: &mut Seen| {
        loop {
            seen.actions
                .extend(core::iter::from_fn(|| bench.server.poll(bench.now)));
            let Some(event) = bench.server.next_event() else {
                return;
            };
            if let Some(answer) = host_answer(bench, &mut media, &event, None) {
                let request = ticket(&event).unwrap();
                bench.server.respond(request, answer, bench.now).unwrap();
            }
            seen.events.push(event);
        }
    };
    for piece in pieces {
        // The connection may be over for the rest of the input.
        let _ = bench.server.on_data(conn(1), piece, bench.now);
        if host == Host::AtOnce {
            serve(&mut bench, &mut seen);
        }
    }
    serve(&mut bench, &mut seen);
    if host == Host::AtOnce {
        // What the host did in between is not the server's: whether a frame came before an answer, and
        // whether many requests of one read had to wait.
        seen.events.retain(|event| {
            !matches!(
                event,
                ServerEvent::Media { .. } | ServerEvent::Damage { .. }
            )
        });
    }
    // An answer that is taken out from behind a full queue once it is whole makes room again, so with one
    // in the input how much is held at the most depends on the pieces.
    let input = pieces.concat();
    let has_answer = input.windows(ANSWER.len()).any(|part| part == ANSWER);
    if host == Host::AtOnce || has_answer {
        seen.actions.retain(|(_, action)| {
            !matches!(action, ServerAction::PauseRead | ServerAction::ResumeRead)
        });
    }
    seen
}

fn random_input(seed: u64) -> Vec<u8> {
    let mut world = World::new(seed);
    let mut input = Vec::new();
    // Sessions are numbered by the counting source of the configuration.
    world.ids = (1..=4).map(|number| format!("{number:032x}")).collect();
    for _ in 0..8 {
        match world.random.below(10) {
            0 => input.extend_from_slice(b"$\x01\x00\x03abc"),
            1 => input.extend_from_slice(b"\r\n\r\n"),
            2 => input.extend_from_slice(ANSWER),
            3 => input.extend_from_slice(b"OPTIONS * RTSP/2.0\r\nCSeq : 1\r\nX:\r\n y\r\n\r\n"),
            _ => {
                let request = world.request();
                input.extend_from_slice(world.write(&request).as_bytes());
            }
        }
    }
    match world.random.below(6) {
        0 => input.extend_from_slice(b"garbage\r\n\r\nOPTIONS * RTSP/2.0\r\nCSeq: 1\r\n\r\n"),
        1 => {
            input.extend_from_slice(b"OPTIONS * RTSP/2.0\r\nCSeq: 1\r\nConnection: close\r\n\r\nX")
        }
        2 => input.extend_from_slice(b"OPTIONS * RTSP/2.0\nCSeq: 1\r\n\r\n"),
        3 => input.extend_from_slice(
            b"OPTIONS * RTSP/2.0\r\nContent-Length: 1\r\ncontent-length: 1\r\n\r\nX",
        ),
        _ => {}
    }
    input
}

#[test]
fn every_cut_of_the_input_gives_the_same_output() {
    let mut has_stopped = false;
    for seed in 1..=runs(25).min(400) {
        let input = random_input(seed);
        for host in [Host::AtLast, Host::AtOnce] {
            let whole = replay(&[&input], host);
            let stop = (conn(1), ServerAction::PauseRead);
            has_stopped |= whole.actions.contains(&stop);
            let bytes: Vec<_> = input.chunks(1).collect();
            assert_eq!(replay(&bytes, host), whole, "seed {seed}, {host:?}");
            for at in 1..input.len() {
                let pieces = [&input[..at], &input[at..]];
                let what = format!("seed {seed}, {host:?}, cut at {at}");
                assert_eq!(replay(&pieces, host), whole, "{what}");
            }
        }
    }
    assert!(has_stopped, "a queue was full");
}

// --- v2::Client against v2::Server ------------------------------------------

/// The two engines with a pipe each way.
pub struct Pair {
    pub bench: Bench,
    media: Media,
    pub client: Client,
    connection: u64,
    is_up: bool,
    to_server: Vec<u8>,
    to_client: Vec<u8>,
    /// Questions the host has not answered yet.
    pub open: Vec<ServerEvent>,
    pub events: Vec<Event>,
    log: Vec<String>,
}

impl Pair {
    pub fn new(config: ServerConfig) -> Self {
        let mut pair = Self {
            bench: Bench::new(config),
            media: Media::new(),
            client: Client::new(host::config(MOVIE)),
            connection: 0,
            is_up: false,
            to_server: Vec::new(),
            to_client: Vec::new(),
            open: Vec::new(),
            events: Vec::new(),
            log: Vec::new(),
        };
        pair.connect();
        pair
    }

    fn connect(&mut self) {
        self.connection += 1;
        self.bench.accept(self.connection);
        self.client
            .on_connected(Security::Plain, self.bench.now)
            .unwrap();
        self.is_up = true;
    }

    fn disconnect(&mut self) {
        self.is_up = false;
        self.client.on_closed(self.bench.now);
        let now = self.bench.now;
        self.bench
            .server
            .on_closed(conn(self.connection), now)
            .unwrap();
        self.to_server.clear();
        self.to_client.clear();
        self.open.clear();
        self.log.push("disconnected".to_owned());
    }

    /// Moves up to `most` bytes each way.
    pub fn flow(&mut self, most: usize) {
        let now = self.bench.now;
        while let Some(action) = self.client.poll(now) {
            match action {
                Action::Send(bytes) => self.to_server.extend_from_slice(&bytes),
                other => panic!("{other:?} {:#?}", self.log),
            }
        }
        if !self.bench.stopped.contains(&conn(self.connection)) {
            let count = self.to_server.len().min(most);
            let piece: Vec<_> = self.to_server.drain(..count).collect();
            self.bench.feed(self.connection, &piece);
        }
        let mut written = core::mem::take(&mut self.to_client);
        self.bench.responses_into(self.connection, &mut written);
        self.to_client = written;
        let count = self.to_client.len().min(most);
        let piece: Vec<_> = self.to_client.drain(..count).collect();
        self.client.on_data(&piece, self.bench.now).unwrap();
        self.events
            .extend(core::iter::from_fn(|| self.client.next_event()));
        self.open.extend(self.bench.events());
    }

    fn answer(&mut self, mood: Mood) {
        if self.open.is_empty() {
            return;
        }
        let event = self.open.remove(0);
        let wanted = Request {
            method: "",
            uri: Uri::Server,
            naming: Naming::Nothing,
            fault: Fault::None,
            udp: false,
            mood,
            user: 0,
            reads: FORMATS[0],
            media: FORMATS[0],
            is_live: false,
            range: None,
            was_ready: false,
        };
        if let Some(answer) = host_answer(&self.bench, &mut self.media, &event, Some(&wanted)) {
            self.log.push(format!("{mood:?} {event:?}"));
            let request = ticket(&event).unwrap();
            self.bench
                .server
                .respond(request, answer, self.bench.now)
                .unwrap();
        }
    }

    pub fn settle(&mut self) {
        for _ in 0..200 {
            self.flow(usize::MAX);
            while !self.open.is_empty() {
                self.answer(Mood::Willing);
            }
        }
        assert!(self.to_server.is_empty() && self.to_client.is_empty());
    }

    /// Both sides have the same sessions in the same states.
    fn check(&mut self, keys: &[SessionKey]) {
        let server = &self.bench.server;
        let mut real = BTreeMap::new();
        for session in server.sessions() {
            let id = server.session_id(session).unwrap().to_string();
            let streams: Vec<_> = server.streams(session);
            let streams: Vec<_> = streams.into_iter().map(|(_, uri)| uri).collect();
            real.insert(id, (server.state(session).unwrap(), streams));
        }
        let mut believed = BTreeMap::new();
        for key in keys {
            let (Some(id), Some(state)) = (self.client.session_id(*key), self.client.state(*key))
            else {
                continue;
            };
            if state != SessionState::Init {
                believed.insert(id.to_string(), (state, self.client.streams(*key)));
            }
        }
        assert_eq!(believed, real, "{:#?}", self.log);
    }
}

#[test]
fn client_and_server_play_two_streams_one_by_one_and_in_a_pipeline() {
    for startup in [Startup::Sequential, Startup::Pipelined] {
        for most in [1, 7, 100, usize::MAX] {
            let mut pair = Pair::new(super::bench::config());
            let now = pair.bench.now;
            let session = pair.client.open(startup).unwrap();
            let run = |pair: &mut Pair| {
                for _ in 0..3000 {
                    pair.flow(most);
                    pair.answer(Mood::Willing);
                }
            };
            for number in 0..2 {
                let request = host::interleaved(2 * number);
                pair.client
                    .setup(session, &uri(&track(number)), request, now)
                    .unwrap();
                if startup == Startup::Sequential {
                    run(&mut pair);
                }
            }
            pair.client
                .play(session, &uri(MOVIE), PlayRequest::new(), now)
                .unwrap();
            run(&mut pair);
            assert_eq!(pair.client.state(session), Some(SessionState::Play));
            pair.check(&[session]);
            let of_server = pair.bench.server.sessions().next().unwrap();
            for (at, (stream, _)) in pair.bench.server.streams(of_server).iter().enumerate() {
                pair.bench
                    .server
                    .send_rtp(*stream, &[at as u8; 40])
                    .unwrap();
                pair.bench.server.send_rtcp(*stream, &[9; 8]).unwrap();
            }
            pair.client.send_frame(1, b"report").unwrap();
            pair.events.clear();
            run(&mut pair);
            let media: Vec<_> = pair
                .events
                .iter()
                .map(|event| match event {
                    Event::Media { frame, owner, .. } => {
                        let owner = owner.as_ref().expect("a stream").uri().to_string();
                        (frame.channel, frame.payload.len(), owner)
                    }
                    other => panic!("{other:?}"),
                })
                .collect();
            let of = |channel, len, number| (channel, len, track(number));
            assert_eq!(
                media,
                [of(0, 40, 0), of(1, 8, 0), of(2, 40, 1), of(3, 8, 1)]
            );
            assert!(matches!(pair.open[..], []), "RTCP is no question");

            pair.client.pause(session, &uri(MOVIE), now).unwrap();
            run(&mut pair);
            pair.check(&[session]);
            pair.client.teardown(session, &uri(MOVIE), now).unwrap();
            run(&mut pair);
            assert_eq!(pair.client.state(session), None);
            assert_eq!(pair.bench.server.sessions().count(), 0);
            assert!(
                pair.events
                    .iter()
                    .all(|event| !matches!(event, Event::Damage(_))),
                "nothing is missing"
            );
        }
    }
}

/// The client goes on over a new connection, and its keep-alive tells the server.
#[test]
fn a_client_that_reconnects_keeps_its_session() {
    let mut pair = Pair::new(super::bench::config());
    let now = pair.bench.now;
    let session = pair.client.open(Startup::Pipelined).unwrap();
    pair.client
        .setup(session, &uri(&track(0)), host::interleaved(0), now)
        .unwrap();
    pair.settle();
    pair.disconnect();
    pair.connect();
    pair.settle();
    let of_server = pair.bench.server.sessions().next().unwrap();
    assert_eq!(pair.bench.server.connection(of_server), Some(conn(2)));
    pair.check(&[session]);
}

/// The client says that it is there while it plays inside the connection too, so our two halves do not
/// need the media for it: not when the host has none to send, and not for a stream of its own.
#[test]
fn the_client_keeps_a_session_that_plays_without_media() {
    for has_media in [false, true] {
        let mut pair = Pair::new(super::bench::config());
        let now = pair.bench.now;
        let session = pair.client.open(Startup::Pipelined).unwrap();
        pair.client
            .setup(session, &uri(&track(0)), host::interleaved(0), now)
            .unwrap();
        pair.client
            .play(session, &uri(MOVIE), PlayRequest::new(), now)
            .unwrap();
        pair.settle();
        let of_server = pair.bench.server.sessions().next().unwrap();
        let stream = pair.bench.server.streams(of_server)[0].0;
        let mut heard = BTreeSet::new();
        for _ in 0..600 {
            if has_media {
                pair.bench.server.send_rtp(stream, b"media").unwrap();
            }
            pair.bench.wait(Duration::from_secs(1));
            pair.client.on_deadline(pair.bench.now);
            for _ in 0..3 {
                pair.flow(usize::MAX);
            }
            heard.extend(pair.bench.server.last_heard(of_server));
        }
        pair.check(&[session]);
        assert_eq!(pair.client.state(session), Some(SessionState::Play));
        // One about every half of the 60 seconds.
        assert!((19..=22).contains(&heard.len()), "{heard:?}");
    }
}

#[test]
fn client_and_server_agree_whenever_all_is_answered() {
    for seed in 1..=runs(400) {
        let mut random = Random::new(seed);
        let mut pair = Pair::new(small_config());
        let mut keys: Vec<SessionKey> = Vec::new();
        for _ in 0..STEPS {
            let now = pair.bench.now;
            if keys.is_empty() || keys.len() < 3 && random.one_in(8) {
                let startup = [Startup::Pipelined, Startup::Sequential][random.below(2)];
                keys.extend(pair.client.open(startup));
            }
            let Some(key) = keys.get(random.below(keys.len().max(1))).copied() else {
                continue;
            };
            let number = u8::try_from(random.below(TRACKS)).unwrap();
            let target = if random.one_in(2) {
                uri(MOVIE)
            } else {
                uri(&track(number))
            };
            let channel = u8::try_from(random.below(200)).unwrap();
            let stream = uri(&track(number));
            let request = host::interleaved(channel);
            let made = match random.below(9) {
                0..=2 => pair.client.setup(key, &stream, request, now).is_ok(),
                3 | 4 => pair
                    .client
                    .play(key, &target, PlayRequest::new(), now)
                    .is_ok(),
                5 => pair.client.pause(key, &target, now).is_ok(),
                6 => pair.client.teardown(key, &target, now).is_ok(),
                7 => pair.client.options(Some(key), &target, now).is_ok(),
                _ => pair
                    .client
                    .get_parameter(Some(key), &target, Default::default(), now)
                    .is_ok(),
            };
            pair.log.push(format!("{key} {target} {channel}: {made}"));
            let mood = match random.below(12) {
                0 => Mood::Refuses,
                1 if random.one_in(3) => Mood::Redirects,
                _ => Mood::Willing,
            };
            pair.flow(1 + random.below(400));
            pair.answer(mood);
            if random.one_in(4) {
                pair.settle();
                for event in core::mem::take(&mut pair.events) {
                    if let Event::SessionEnded { session, .. } = event {
                        keys.retain(|key| *key != session);
                    }
                }
                pair.check(&keys);
                if random.one_in(6) {
                    pair.disconnect();
                    pair.connect();
                    pair.settle();
                    pair.check(&keys);
                }
            }
        }
    }
}

// --- Deadlines --------------------------------------------------------------

/// After `on_deadline(now)`, `next_deadline` is `None` or later than `now`, whether the clock stands
/// still or jumps, and whatever is waiting.
#[test]
fn no_deadline_is_left_due_after_on_deadline() {
    const JUMPS: [u64; 6] = [0, 1, 700, 5_000, 10_000, 1_000_000];
    for seed in 1..=runs(400) {
        let mut world = World::new(seed);
        for _ in 0..STEPS {
            let connection = world.connection();
            let request = world.request();
            let text = world.write(&request);
            let cut = world.random.below(text.len() + 1);
            // Half of the messages stay incomplete, and many questions stay open.
            world.bench.feed(connection, &text.as_bytes()[..cut]);
            if world.random.one_in(3) {
                for event in world.bench.events() {
                    if let Some((request, answer)) = movie(&world.bench.server, &event) {
                        // The connection of an older question may be over.
                        let _ = world.bench.server.respond(request, answer, world.bench.now);
                    }
                }
            }
            // `wait` asserts it.
            let jump = JUMPS[world.random.below(JUMPS.len())];
            world.bench.wait(Duration::from_millis(jump));
            let _ = world.bench.received(connection);
            let closed = &world.bench.closed;
            world.open.retain(|number| !closed.contains(&conn(*number)));
        }
    }
}
