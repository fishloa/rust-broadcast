#![no_main]

use std::collections::BTreeSet;
use std::net::SocketAddr;

use broadcast_auth::{Credentials, Verifier};
use broadcast_core::Profile;
use broadcast_core::stage::Instant;
use libfuzzer_sys::fuzz_target;
use rtsp_runtime::v2::{
    AcceptRanges, ConnectionEnd, ConnectionId, ConnectionRedirect, ContentModification, Date, DescribeAnswer, ErrorAnswer,
    Interval, MediaExtent, MediaProperties, MediaRange, MessageTag, Notice, NptTime, OptionsAnswer,
    ParameterAnswer, ParameterName, PauseAnswer, PlayAnswer, PlayErrorAnswer, Position, RandomAccess,
    RangeFormat, RedirectAnswer, Redirection, Retention, RtpInfo, Rtsp2ServerLimits,
    Rtsp2ServerTimings, Scale, Security, SeekStyle, Server, ServerAction, ServerAnswer, ServerConfig,
    ServerError, ServerEvent, ServerRequestId, SessionAccess, SessionRedirect, SetParameterAnswer,
    SetupAnswer, SsrcInfo, StreamHandle, StreamInfo, TerminateCause, TerminateReason, TextParameter,
    TextParameters, Ticket, TimeRange, UtcTime, Validators,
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
const MAX_ASKED: usize = 2;
const OPERATIONS: u8 = 19;

// RFC 7826 server engine: a script of host calls and client bytes. Each step is an operation byte and
// an argument byte; the byte strings of a client follow a length byte. Whatever the clients do: no
// panic, no more connections, sessions, streams, open questions or unanswered requests to the client than
// the caller allows, each question answered or cancelled once, each request to the client with one outcome, nothing due after `on_deadline`, no secret in any debug output,
// and the same events and actions however the bytes are cut.
struct Run {
    server: Server,
    now: Instant,
    open: BTreeSet<Ticket>,
    /// SETUPs with a condition that were answered: the server may undo them.
    conditional: BTreeSet<Ticket>,
    questions: Vec<ServerEvent>,
    /// Requests of the server without an outcome.
    asked: BTreeSet<ServerRequestId>,
    events: Vec<ServerEvent>,
    actions: Vec<(ConnectionId, ServerAction)>,
    piece: usize,
}

const REQUESTS: [&str; 24] = [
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
    "SET_PARAMETER rtsp://h/m/ RTSP/2.0\r\nSession: @\r\nContent-Type: text/parameters\r\nContent-Length: 16\r\n~a: fuzz-secret\r\n",
    "GET_PARAMETER rtsp://h/m/ RTSP/2.0\r\nMedia-Range:\r\nContent-Type: text/parameters\r\nContent-Length: 6\r\n~a\r\nb\r\n",
    "SET_PARAMETER rtsp://h/m/ RTSP/2.0\r\nSession: @\r\nContent-Type: text/parameters\r\nContent-Length: 2\r\n~\r\n",
    "SETUP rtsp://h/m/1 RTSP/2.0\r\nIf-Match: \"b\"\r\nTransport: RTP/AVP/TCP;unicast;interleaved=0-1\r\nAccept-Ranges: npt\r\n",
    "SETUP rtsp://h/m/2 RTSP/2.0\r\nSession: @\r\nIf-None-Match: \"a\"\r\nTransport: RTP/AVP/TCP;unicast;interleaved=0-1\r\nAccept-Ranges: npt\r\n",
    "SETUP rtsp://h/m/1 RTSP/2.0\r\nIf-Modified-Since: Fri, 15 Jan 2027 08:00:00 GMT\r\nTransport: RTP/AVP/TCP;unicast;interleaved=0-1\r\nAccept-Ranges: npt\r\n",
    "DESCRIBE rtsp://h/m/ RTSP/2.0\r\nIf-None-Match: W/\"a\", \"c\"\r\n",
    "SETUP rtsp://h/m/1 RTSP/2.0\r\nRequire: play.basic\r\nTransport: RTP/AVP/TCP;unicast;interleaved=0-1\r\nAccept-Ranges: npt\r\n",
];

/// What a client says to a request of the server.
const STATUSES: [&str; 8] = [
    "RTSP/2.0 200", "RTSP/2.0 200", "RTSP/2.0 200", "RTSP/1.0 200", "RTSP/2.0 100", "RTSP/2.0 454",
    "RTSP/2.0 501", "RTSP/9.9 200",
];

fn rtp_info(streams: &[(StreamHandle, Url)]) -> RtpInfo {
    let streams = streams.iter();
    RtpInfo::new(streams.filter_map(|(_, url)| StreamInfo::new(url, SsrcInfo::new(1, 2, 3)).ok()))
}

fn reason(argument: u8) -> TerminateReason {
    let reason = TerminateReason::new(TerminateCause::ServerAdmin);
    if argument & 4 == 0 {
        return reason;
    }
    let time = jiff::Timestamp::from_second(1_800_000_000 + i64::from(argument)).expect("in range");
    reason.with_time(UtcTime::new(time).expect("in range"))
}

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
        .with_max_queued_requests(MAX_QUEUED)
        .with_max_unanswered_requests_per_session(MAX_ASKED);
    let timings = Rtsp2ServerTimings::rfc7826()
        .with_session_grace(core::time::Duration::from_secs(u64::from(flags >> 6)));
    let config = ServerConfig::new(limits, timings).expect("above zero");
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

/// A version of the presentation, or none.
fn version(argument: u8) -> Validators {
    let tag = |text: &str| MessageTag::new(text).expect("a tag");
    let changed = jiff::Timestamp::from_second(1_800_000_000).expect("in range");
    let changed = Date::new(changed).expect("in range");
    match argument >> 1 & 3 {
        0 => Validators::new(),
        1 => Validators::new().with_tag(tag("a")),
        2 => Validators::new().with_tag(tag("b").into_weak()).with_last_modified(changed),
        _ => Validators::new().with_tag(tag("b")).with_last_modified(changed),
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
        3 if argument & 1 == 0 => {
            let names = ["a", "b"].map(|name| ParameterName::try_from(name).expect("a name"));
            return Some(ErrorAnswer::parameters_not_understood(names).ok()?.into());
        }
        _ => {}
    }
    let extent = MediaExtent::Unchanged;
    Some(match event {
        ServerEvent::Options { .. } => OptionsAnswer::new().into(),
        ServerEvent::Describe { .. } => DescribeAnswer::new("application/sdp", TOKEN)
            .ok()?
            .with_validators(version(argument))
            .into(),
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
            answer
                .with_aggregate(Url::parse("rtsp://h/m/").ok()?)
                .with_validators(version(argument))
                .into()
        }
        ServerEvent::Play { .. } => PlayAnswer::new(npt(3), SeekStyle::Rap, extent).ok()?.into(),
        ServerEvent::Pause { .. } => PauseAnswer::new(npt(3), extent).ok()?.into(),
        ServerEvent::PlayRefused { .. } => position()?.into(),
        ServerEvent::SetParameter { .. } => SetParameterAnswer::new().into(),
        _ => ParameterAnswer::new()
            .with_parameters(match event {
                ServerEvent::GetParameter { parameters, .. } => {
                    let names = parameters.iter().cloned();
                    let values = names.filter_map(|name| TextParameter::new(name, "1").ok());
                    TextParameters::new(values)
                }
                _ => TextParameters::default(),
            })
            .with_rtp_info(RtpInfo::query())
            .with_media_range(whole)
            .with_range(npt(2))
            .ok()?
            .into(),
    })
}

impl Run {
    fn new(flags: u8, piece: usize) -> Self {
        let now = Instant::from_millis(1);
        let mut server = Server::new(config(flags));
        if flags & 4 == 0 {
            let utc = jiff::Timestamp::from_second(1_800_000_000).expect("in range");
            server.set_wall_clock(utc, now);
        }
        Self {
            server,
            now,
            open: BTreeSet::new(),
            conditional: BTreeSet::new(),
            questions: Vec::new(),
            asked: BTreeSet::new(),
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
                    let question = self.questions.remove(at);
                    if let ServerEvent::Setup { conditions, .. } = question
                        && !conditions.is_empty()
                    {
                        self.conditional.insert(request);
                    }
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
                let request = REQUESTS[usize::from(argument >> 1) % REQUESTS.len()];
                let request = request.replace('@', &id);
                let user = argument & 1;
                let (head, body) = request.split_once('~').unwrap_or((&request, ""));
                let text = format!(
                    "{head}CSeq: 1\r\nX-User: {user}\r\nAuthorization: Bearer {TOKEN}\r\n\r\n{body}"
                );
                self.feed(connection, text.as_bytes());
            }
            11 | 12 => {
                if let Some(session) = session {
                    let streams = self.server.streams(session);
                    let info = rtp_info(&streams);
                    let until = NptTime::at(core::time::Duration::from_secs(9)).expect("small");
                    let until = TimeRange::Npt(Interval::Until(until));
                    let stored = MediaProperties::new(
                        RandomAccess::NoSeeking,
                        ContentModification::Immutable,
                        Retention::Unlimited,
                    );
                    let whole = MediaRange::new([npt(0)]);
                    let notice = match argument & 3 {
                        0 => Notice::end_of_stream(StatusCode::Ok, "OK", until, info),
                        1 => Notice::media_properties_update(stored, whole, npt(1)),
                        2 => Notice::scale_change(Scale::NORMAL, npt(1), info),
                        _ => Notice::end_of_stream(StatusCode::Ok, "OK", until, rtp_info(&streams[..1]))
                            .map(|notice| notice.for_stream(streams[0].0)),
                    };
                    let notice = notice.expect("whole");
                    let sent = self.server.notify(session, &notice, now);
                    self.asked(sent);
                }
            }
            13 => {
                if let Some(session) = session {
                    let there = Url::parse("rtsp://i/x").expect("a URL");
                    let redirect = SessionRedirect::new(there, reason(argument)).expect("a path");
                    let sent = self.server.redirect(session, &redirect, now);
                    self.asked(sent);
                }
            }
            14 => {
                let redirect = ConnectionRedirect::new(reason(argument));
                let sent = self.server.redirect_connection(connection, &redirect, now);
                self.asked(sent);
            }
            15 => {
                let sent = if argument & 8 == 0 {
                    self.server.terminate_connection(connection, &reason(argument), now)
                } else {
                    let Some(session) = session else { return };
                    let sent = self.server.terminate(session, &reason(argument), now);
                    assert!(sent.is_err() || self.server.state(session).is_none());
                    assert!(!matches!(sent, Err(ServerError::Limit(_))), "a session can be ended");
                    sent
                };
                self.asked(sent);
            }
            16 | 17 => {
                let status = STATUSES[usize::from(argument >> 5)];
                let cseq = argument >> 2 & 7;
                let text = format!("{status} X\r\nCSeq: {cseq}\r\nContent-Length: 1\r\n\r\nx");
                self.feed(connection, text.as_bytes());
            }
            _ => self.feed(connection, bytes),
        }
        self.drain();
    }

    fn asked(&mut self, sent: Result<ServerRequestId, ServerError>) {
        if let Ok(sent) = sent {
            assert!(self.asked.insert(sent), "a number is used once");
        }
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
            .extend(core::iter::from_fn(|| self.server.poll(self.now)));
        while let Some(event) = self.server.next_event() {
            if let Some(request) = ticket(&event) {
                assert!(self.open.insert(request), "asked twice");
                self.questions.push(event.clone());
            }
            if let ServerEvent::Cancelled(request) = &event {
                assert!(
                    self.open.remove(request) || self.conditional.remove(request),
                    "cancelled without a question"
                );
                self.questions.retain(|open| ticket(open) != Some(*request));
            }
            if let ServerEvent::Answered { request, .. } | ServerEvent::Unanswered { request, .. } = &event {
                assert!(self.asked.remove(request), "one outcome for {request}");
            }
            self.events.push(event);
        }
        let connections = self.server.connections().count();
        assert!(connections <= MAX_CONNECTIONS);
        assert!(self.server.sessions().count() <= MAX_SESSIONS);
        assert!(self.open.len() <= connections, "one question for a connection");
        // A TEARDOWN has room of its own.
        assert!(self.asked.len() <= connections * MAX_ASKED * (MAX_SESSIONS + 1));
        for session in self.server.sessions() {
            let streams = self.server.streams(session).len();
            assert!((1..=MAX_STREAMS).contains(&streams));
            assert!(self.server.last_heard(session) <= Some(self.now));
        }
    }

    fn finish(mut self) -> (Vec<ServerEvent>, Vec<(ConnectionId, ServerAction)>) {
        let ids: Vec<_> = self
            .server
            .sessions()
            .filter_map(|session| Some(self.server.session_id(session)?.to_string()))
            .collect();
        // The payload of a frame is media, and shows.
        let is_no_media = |event: &&ServerEvent| !matches!(event, ServerEvent::Media { .. });
        let events: Vec<_> = self.events.iter().filter(is_no_media).collect();
        let debug = format!("{:?} {:?} {events:?}", self.server, self.actions);
        assert!(!debug.contains(TOKEN));
        assert!(!ids.iter().any(|id| debug.contains(id)));
        for connection in self.server.connections().collect::<Vec<_>>() {
            self.server
                .on_closed(connection, self.now)
                .expect("it exists");
        }
        self.drain();
        assert!(self.open.is_empty(), "no outcome for {:?}", self.open);
        assert!(self.asked.is_empty(), "no outcome for {:?}", self.asked);
        // Nobody is there any more, and every session goes by itself.
        while let Some(due) = self.server.next_deadline() {
            assert!(due > self.now, "still due");
            self.now = due;
            self.server.on_deadline(due);
        }
        self.drain();
        if self.now.as_nanos() < u64::MAX / 2 {
            assert_eq!(self.server.sessions().count(), 0);
        }
        (self.events, self.actions)
    }
}

fn run(flags: u8, piece: usize, mut script: &[u8]) -> (Vec<ServerEvent>, Vec<(ConnectionId, ServerAction)>) {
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

fn assert_same<T: PartialEq + core::fmt::Debug>(whole: &[T], pieces: &[T]) {
    let at = whole.iter().zip(pieces).take_while(|(a, b)| a == b).count();
    let from = at.saturating_sub(1);
    let show = |all: &[T]| format!("{:#?}", all.iter().skip(from).take(4).collect::<Vec<_>>());
    assert!(whole == pieces, "at {at}: {}\n{}", show(whole), show(pieces));
}

fuzz_target!(|data: &[u8]| {
    let Some((&flags, script)) = data.split_first() else {
        return;
    };
    let whole = run(flags, usize::MAX, script);
    let pieces = run(flags, usize::from(flags >> 1) + 1, script);
    // An answer that is taken out from behind a full queue once it is whole makes room again, so how much is
    // held at the most depends on the pieces: whether a host that reads on after `StopReading` goes over
    // twice the limit, and when it is told to stop.
    let is_overrun = |event: &ServerEvent| {
        matches!(event, ServerEvent::Disconnected { reason: ConnectionEnd::Overrun, .. })
    };
    if whole.0.iter().chain(&pieces.0).any(is_overrun) {
        return;
    }
    assert_same(&whole.0, &pieces.0);
    let writes = |actions: Vec<(ConnectionId, ServerAction)>| {
        let is_flow = |(_, action): &(ConnectionId, ServerAction)| {
            matches!(action, ServerAction::PauseRead | ServerAction::ResumeRead)
        };
        actions.into_iter().filter(|entry| !is_flow(entry)).collect::<Vec<_>>()
    };
    assert_same(&writes(whole.1), &writes(pieces.1));
});
