#![no_main]

use std::collections::BTreeSet;
use std::net::SocketAddr;

use broadcast_auth::{Credentials, Verifier};
use broadcast_core::Profile;
use broadcast_core::stage::Instant;
use libfuzzer_sys::fuzz_target;
use rtsp_runtime::v2::{
    AcceptRanges, ConnectionId, ContentModification, DescribeAnswer, ErrorAnswer, Interval,
    MediaExtent, MediaProperties, MediaRange, NptTime, OptionsAnswer, ParameterAnswer,
    PauseAnswer, PlayAnswer, PlayErrorAnswer, Position, RandomAccess, RangeFormat, RedirectAnswer,
    Redirection, Retention, RtpInfo, Rtsp2ServerLimits, Rtsp2ServerTimings, Security, SeekStyle, SessionAccess,
    Server, ServerAction, ServerAnswer, ServerConfig, ServerEvent, SetupAnswer, Ticket, TimeRange,
};
use rtsp_runtime::{RtspLimits, StatusCode};
use url::Url;

const MAX_CONNECTIONS: usize = 3;
const MAX_SESSIONS: usize = 4;
const MAX_STREAMS: usize = 3;
const MAX_QUEUED: usize = 3;
const MAX_HEAD: usize = 2 << 10;
const MAX_INBOUND: usize = 4 << 10;
const TOKEN: &str = "fuzz-secret";
const OPERATIONS: u8 = 12;

// RFC 7826 server engine: a script of host calls and client bytes. Each step is an operation byte and
// an argument byte; the byte strings of a client follow a length byte. Whatever the clients do: no
// panic, no more connections, sessions, streams or open questions than the caller allows, each
// question answered or cancelled once, nothing due after `on_deadline`, no secret in any debug output,
// and the same events and actions however the bytes are cut.
struct Run {
    server: Server,
    now: Instant,
    open: BTreeSet<Ticket>,
    questions: Vec<ServerEvent>,
    events: Vec<ServerEvent>,
    actions: Vec<ServerAction>,
    piece: usize,
}

const REQUESTS: [&str; 16] = [
    "SETUP rtsp://h/m/1 RTSP/2.0\r\nTransport: RTP/AVP/TCP;unicast;interleaved=0-1\r\nAccept-Ranges: npt\r\nPipelined-Requests: 1\r\n",
    "SETUP rtsp://h/m/2 RTSP/2.0\r\nTransport: RTP/AVP/TCP;unicast;interleaved=0-1\r\nAccept-Ranges: npt\r\nPipelined-Requests: 1\r\n",
    "SETUP rtsp://h/m/1 RTSP/2.0\r\nTransport: RTP/AVP;unicast;dest_addr=\":1\"/\":2\"\r\nAccept-Ranges: npt\r\n",
    "SETUP rtsp://h/m/2 RTSP/2.0\r\nTransport: RTP/AVP/TCP;unicast;interleaved=4\r\nAccept-Ranges: npt\r\nSession: @\r\n",
    "PLAY rtsp://h/m/ RTSP/2.0\r\nPipelined-Requests: 1\r\n",
    "PLAY rtsp://h/m/ RTSP/2.0\r\nSession: @\r\nRange: npt=3-\r\nConnection: close\r\n",
    "PLAY rtsp://h/m/1 RTSP/2.0\r\nSession: @\r\n",
    "PAUSE rtsp://h/m/ RTSP/2.0\r\nPipelined-Requests: 1\r\n",
    "PAUSE rtsp://h/m/ RTSP/2.0\r\nSession: @\r\n",
    "TEARDOWN rtsp://h/m/ RTSP/2.0\r\nSession: @\r\n",
    "TEARDOWN rtsp://h/m/1 RTSP/2.0\r\nPipelined-Requests: 1\r\n",
    "OPTIONS * RTSP/2.0\r\nSupported: a\r\n",
    "OPTIONS rtsp://h/m/ RTSP/2.0\r\nSession: @\r\n",
    "DESCRIBE rtsp://h/m/ RTSP/2.0\r\nContent-Length: 2\r\n",
    "GET_PARAMETER rtsp://h/m/ RTSP/2.0\r\nSession: @\r\nRTP-Info:\r\n",
    "SET_PARAMETER rtsp://h/m/ RTSP/2.0\r\nSession: @\r\nRequire: a\r\n",
];

fn npt(seconds: u64) -> TimeRange {
    let at = NptTime::at(core::time::Duration::from_secs(seconds)).expect("small");
    TimeRange::Npt(Interval::From(at))
}

fn config(flags: u8) -> ServerConfig {
    let transport = RtspLimits::for_profile(Profile::Device)
        .with_max_head_bytes(MAX_HEAD)
        .with_max_message_bytes(MAX_INBOUND)
        .with_max_inbound_bytes(MAX_INBOUND);
    let limits = Rtsp2ServerLimits::for_profile(Profile::Device);
    let engine = limits
        .engine
        .with_transport(transport)
        .with_max_sessions(MAX_SESSIONS)
        .with_max_streams(MAX_STREAMS);
    let limits = limits
        .with_engine(engine)
        .with_max_connections(MAX_CONNECTIONS)
        .with_max_sessions_per_connection(MAX_SESSIONS - 1)
        .with_max_queued_requests(MAX_QUEUED);
    let config = ServerConfig::new(limits, Rtsp2ServerTimings::rfc7826()).expect("above zero");
    let mut count = 0u8;
    let config = config.with_entropy(move |bytes| {
        count = count.wrapping_add(1);
        bytes.fill(count);
        Ok(())
    });
    match flags & 3 {
        1 => {
            let verifier = Verifier::new(Credentials::bearer(TOKEN), "r").expect("a verifier");
            config.with_verifier(verifier)
        }
        2 => {
            let proxy = "192.0.2.0/24".parse().expect("a network");
            config.with_verifier(Verifier::forwarded_from("X-User", None, vec![proxy]))
        }
        3 => config.with_session_access(SessionAccess::SameAddress),
        _ => config,
    }
}

fn ticket(event: &ServerEvent) -> Option<Ticket> {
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

/// An answer of any kind, fitting or not.
fn answer(event: &ServerEvent, argument: u8) -> Option<ServerAnswer> {
    let whole = MediaRange::new([npt(0)]);
    let position = || Position::new(npt(1), whole.clone()).ok();
    let forbidden = ErrorAnswer::new(StatusCode::Forbidden).ok()?;
    match argument >> 5 {
        0 => return Some(forbidden.into()),
        1 => return Some(PlayErrorAnswer::new(forbidden, position()?).into()),
        2 if argument & 1 == 0 => {
            let there = Url::parse("rtsp://i/x").ok()?;
            return Some(RedirectAnswer::new(Redirection::Found, there).ok()?.into());
        }
        _ => {}
    }
    let extent = MediaExtent::Unchanged;
    Some(match event {
        ServerEvent::Options { .. } => OptionsAnswer::new().into(),
        ServerEvent::Describe { .. } => DescribeAnswer::new("application/sdp", "v=0").ok()?.into(),
        ServerEvent::Setup { offers, .. } => {
            let properties = MediaProperties::new(
                RandomAccess::NoSeeking,
                ContentModification::Immutable,
                Retention::Unlimited,
            );
            let transport = offers.first()?.clone();
            let transport = match transport.route() {
                rtsp_runtime::v2::Route::Udp { dest: Some(dest), .. } => {
                    let src = dest.clone();
                    transport.with_src(src).ok()?
                }
                _ => transport,
            };
            let formats = AcceptRanges::new([RangeFormat::Npt]).ok()?;
            let answer = SetupAnswer::new(transport, formats, properties, extent).ok()?;
            answer.with_aggregate(Url::parse("rtsp://h/m/").ok()?).into()
        }
        ServerEvent::Play { .. } => PlayAnswer::new(npt(3), SeekStyle::Rap, extent).ok()?.into(),
        ServerEvent::Pause { .. } => PauseAnswer::new(npt(3), extent).ok()?.into(),
        ServerEvent::PlayRefused { .. } => position()?.into(),
        _ => ParameterAnswer::new()
            .with_rtp_info(RtpInfo::query())
            .with_media_range(whole)
            .with_range(npt(2))
            .ok()?
            .into(),
    })
}

impl Run {
    fn new(flags: u8, piece: usize) -> Self {
        Self {
            server: Server::new(config(flags)),
            now: Instant::from_millis(1),
            open: BTreeSet::new(),
            questions: Vec::new(),
            events: Vec::new(),
            actions: Vec::new(),
            piece,
        }
    }

    fn step(&mut self, operation: u8, argument: u8, bytes: &[u8]) {
        let connection = ConnectionId::new(u64::from(argument) % 4);
        let session = self.server.sessions().nth(usize::from(argument >> 6));
        let now = self.now;
        match operation % OPERATIONS {
            0 => {
                let peer = SocketAddr::from(([192, 0, 2, argument >> 6 & 1], 5000));
                let security = [Security::Tls, Security::Plain][usize::from(argument >> 7)];
                let _ = self.server.on_accept(connection, peer, security, now);
            }
            1 => {
                let _ = self.server.on_closed(connection, now);
            }
            2 => {
                let due = self.server.next_deadline().unwrap_or(now).max(now);
                let late = u64::from(argument) << 27;
                self.now = Instant::from_nanos(due.as_nanos().saturating_add(late));
                self.server.on_deadline(self.now);
                let next = self.server.next_deadline();
                assert!(next.is_none_or(|next| next > self.now), "still due");
            }
            3 | 4 if !self.questions.is_empty() => {
                // The oldest question, or the newest.
                let at = [0, self.questions.len() - 1][usize::from(argument & 1)];
                let request = ticket(&self.questions[at]).expect("a question");
                let Some(answer) = answer(&self.questions[at], argument) else {
                    return;
                };
                if self.server.respond(request, answer, now).is_ok() {
                    self.questions.remove(at);
                    assert!(self.open.remove(&request), "answered twice");
                }
            }
            5 => {
                if let Some(session) = session {
                    self.server.forget(session, now).expect("it exists");
                }
            }
            6 => {
                let _ = self.server.disconnect(connection, now);
            }
            7 => {
                let streams = session.map(|session| self.server.streams(session));
                for (stream, _) in streams.unwrap_or_default() {
                    let _ = self.server.send_rtp(stream, &[argument]);
                    let _ = self.server.send_rtcp(stream, &[argument]);
                }
            }
            8..=10 => {
                let id = session.and_then(|session| self.server.session_id(session));
                let id = id.map_or_else(|| "nobody".to_owned(), ToString::to_string);
                let request = REQUESTS[usize::from(argument >> 2) % REQUESTS.len()];
                let request = request.replace('@', &id);
                let user = argument & 1;
                let text = format!(
                    "{request}CSeq: 1\r\nX-User: {user}\r\nAuthorization: Bearer {TOKEN}\r\n\r\n"
                );
                self.feed(connection, text.as_bytes());
            }
            _ => self.feed(connection, bytes),
        }
        self.drain();
    }

    fn feed(&mut self, connection: ConnectionId, bytes: &[u8]) {
        for piece in bytes.chunks(self.piece) {
            if self.server.on_data(connection, piece, self.now).is_err() {
                return;
            }
        }
    }

    fn drain(&mut self) {
        self.actions
            .extend(core::iter::from_fn(|| self.server.poll()));
        while let Some(event) = self.server.next_event() {
            if let Some(request) = ticket(&event) {
                assert!(self.open.insert(request), "asked twice");
                self.questions.push(event.clone());
            }
            if let ServerEvent::Cancelled(request) = &event {
                assert!(self.open.remove(request), "cancelled without a question");
                self.questions.retain(|open| ticket(open) != Some(*request));
            }
            self.events.push(event);
        }
        let connections = self.server.connections().count();
        assert!(connections <= MAX_CONNECTIONS);
        assert!(self.server.sessions().count() <= MAX_SESSIONS);
        assert!(self.open.len() <= connections, "one question for a connection");
        for session in self.server.sessions() {
            let streams = self.server.streams(session).len();
            assert!((1..=MAX_STREAMS).contains(&streams));
            assert!(self.server.last_heard(session) <= Some(self.now));
        }
    }

    fn finish(mut self) -> (Vec<ServerEvent>, Vec<ServerAction>) {
        let ids: Vec<_> = self
            .server
            .sessions()
            .filter_map(|session| Some(self.server.session_id(session)?.to_string()))
            .collect();
        let debug = format!("{:?} {:?}", self.server, self.actions);
        assert!(!debug.contains(TOKEN));
        assert!(!ids.iter().any(|id| debug.contains(id)));
        for connection in self.server.connections().collect::<Vec<_>>() {
            self.server
                .on_closed(connection, self.now)
                .expect("it exists");
        }
        self.drain();
        assert!(self.open.is_empty(), "no outcome for {:?}", self.open);
        assert_eq!(self.server.next_deadline(), None);
        (self.events, self.actions)
    }
}

fn run(flags: u8, piece: usize, mut script: &[u8]) -> (Vec<ServerEvent>, Vec<ServerAction>) {
    let mut run = Run::new(flags, piece);
    run.step(0, 0, &[]);
    while let [operation, argument, rest @ ..] = script {
        let is_bytes = operation % OPERATIONS == OPERATIONS - 1;
        let taken = if is_bytes {
            usize::from(*argument).min(rest.len())
        } else {
            0
        };
        let (bytes, rest) = rest.split_at(taken);
        run.step(*operation, *argument, bytes);
        script = rest;
    }
    run.finish()
}

fuzz_target!(|data: &[u8]| {
    let Some((&flags, script)) = data.split_first() else {
        return;
    };
    let whole = run(flags, usize::MAX, script);
    let pieces = run(flags, usize::from(flags >> 1) + 1, script);
    assert_eq!(whole, pieces);
});
