#![no_main]

use std::collections::BTreeSet;
use std::sync::OnceLock;

use broadcast_auth::Credentials;
use broadcast_core::Profile;
use broadcast_core::stage::Instant;
use libfuzzer_sys::fuzz_target;
use rtsp_runtime::RtspLimits;
use rtsp_runtime::v2::{
    AcceptRanges, Action, Client, ClientConfig, Event, InterleavedChannels, ParameterLimits,
    ParameterName, ParameterRequest, PlayRequest, RangeFormat, Reading, RequestId, Rtsp2Limits, Rtsp2Timings, RtpProfile, Security,
    SessionKey, SetupRequest, Startup, TextParameter, TextParameters, TransportOffer, TransportSpec,
};
use url::Url;

const MAX_SESSIONS: usize = 3;
const MAX_STREAMS: usize = 3;
const MAX_REQUESTS: usize = 6;
const MAX_INBOUND: usize = 8 << 10;
const OVER_THE_LIMIT: u8 = 2;
const ANSWERS_PER_SESSION: usize = 5;
const MAX_ANSWERS: usize = ANSWERS_PER_SESSION * (MAX_SESSIONS + 1);
const OPERATIONS: u8 = 18;
const PASSWORD: &str = "fuzz-secret";

// RFC 7826 client engine: a script of host calls and server bytes. Each step is an operation byte and
// an argument byte; the byte strings of the server follow a length byte. Whatever the server does:
// no panic, no more sessions, streams or unanswered requests than the caller allows, exactly one
// outcome for each request, no password in any debug output, and the same events and actions
// however the bytes are cut.
struct Run {
    client: Client,
    now: Instant,
    sessions: Vec<SessionKey>,
    open: BTreeSet<RequestId>,
    events: Vec<Event>,
    actions: Vec<Action>,
    piece: usize,
    /// What one connection still takes, so that no frame or message is over `MAX_INBOUND`. One that is
    /// fits when it comes in one piece and not otherwise.
    room: Option<usize>,
    /// The last event read was `Disconnected` and `on_connected` was not called since: no event may
    /// come (docs/ENGINES.md rule 4, #5315).
    ended: bool,
}

fn urls() -> &'static [Url; 4] {
    static URLS: OnceLock<[Url; 4]> = OnceLock::new();
    URLS.get_or_init(|| ["", "a", "b", "c"].map(|path| {
        Url::parse(&format!("rtsp://h/{path}")).expect("a URL")
    }))
}

fn config() -> ClientConfig {
    let transport = RtspLimits::for_profile(Profile::Device)
        .with_max_head_bytes(4 << 10)
        .with_max_inbound_bytes(MAX_INBOUND)
        .with_max_pending_requests(MAX_REQUESTS);
    let limits = Rtsp2Limits::for_profile(Profile::Device)
        .with_transport(transport)
        .with_max_sessions(MAX_SESSIONS)
        .with_max_unwritten_answers_per_session(ANSWERS_PER_SESSION)
        .with_max_streams(MAX_STREAMS);
    ClientConfig::new(&urls()[0], limits, Rtsp2Timings::rfc7826()).expect("limits above zero")
}

/// Good answers, which random bytes would not find.
const ANSWERS: [&str; 14] = [
    "200 OK\r\nSession: s;timeout=4\r\nTransport: RTP/AVP/TCP;unicast;interleaved=0-1\r\n",
    "200 OK\r\nSession: s;timeout=4\r\nTransport: RTP/AVP/TCP;unicast;interleaved=2-3\r\n",
    "200 OK\r\nSession: s\r\nRange: npt=0-\r\nSeek-Style: RAP\r\n",
    "200 OK\r\n",
    "200 OK\r\nSession: other\r\n",
    "100 Continue\r\n",
    "302 Found\r\nLocation: rtsp://i/\r\n",
    "401 No\r\nWWW-Authenticate: Digest realm=\"r\", nonce=\"n\", stale=true\r\n",
    "401 No\r\nWWW-Authenticate: Basic realm=\"r\"\r\n",
    "454 Gone\r\n",
    "501 No\r\n",
    "503 Later\r\nRetry-After: 9\r\nConnection: close\r\n",
    "200 OK\r\nContent-Type: text/parameters\r\nContent-Length: 11\r\n~a: 1\r\nb:2\r\n",
    "451 No\r\nContent-Type: text/parameters\r\nContent-Length: 5\r\n~a\n b\n",
];

const REQUESTS: [&str; 16] = [
    "OPTIONS * RTSP/2.0\r\nSupported: a\r\nTimestamp: 1.5\r\nProxy-Supported: b\r\n",
    "OPTIONS rtsp://h/ RTSP/2.0\r\nSession: s\r\nRequire: x\r\n",
    "OPTIONS * RTSP/1.0\r\nSession: s\r\n",
    "SET_PARAMETER * RTSP/2.0\r\nSession: s\r\nConnection: close\r\n",
    "PLAY_NOTIFY rtsp://h/ RTSP/2.0\r\nSession: s\r\nNotify-Reason: end-of-stream\r\nRequest-Status: cseq=1 status=200 reason=\"OK\"\r\n",
    "PLAY_NOTIFY rtsp://h/a RTSP/2.0\r\nSession: s\r\nNotify-Reason: scale-change\r\nScale: 0\r\n",
    "PLAY_NOTIFY rtsp://h/ RTSP/2.0\r\nSession: s\r\nNotify-Reason: x\r\n",
    "PLAY_NOTIFY rtsp://h/ RTSP/2.0\r\nNotify-Reason: end-of-stream\r\n",
    "REDIRECT rtsp://h/ RTSP/2.0\r\nSession: s\r\nLocation: rtsp://i/\r\nTerminate-Reason: Server-Admin\r\n",
    "REDIRECT rtsp://h/ RTSP/2.0\r\nSession: s\r\nLocation: rtsp://i/\r\nTerminate-Reason: Server-Admin;time=20131220T102034Z\r\nDate: Fri, 20 Dec 2013 10:20:32 GMT\r\n",
    "REDIRECT * RTSP/2.0\r\nTerminate-Reason: Server-Admin;time=20131220T102033.5Z\r\nDate: Fri, 20 Dec 2013 10:20:32 GMT\r\n",
    "REDIRECT * RTSP/2.0\r\nTerminate-Reason: Server-Admin;time=99991231T235959Z\r\nDate: Fri, 20 Dec 2013 10:20:32 GMT\r\n",
    "REDIRECT * RTSP/2.0\r\nLocation: rtsp://i\r\n",
    "TEARDOWN rtsp://h/ RTSP/2.0\r\nSession: s\r\nTerminate-Reason: Session-Timeout\r\n",
    "TEARDOWN rtsp://h/a RTSP/2.0\r\nSession: other\r\n",
    "TEARDOWN * RTSP/2.0\r\nTerminate-Reason: Internal-Error;user-msg=\"bye\"\r\n",
];

impl Run {
    fn new(flags: u8, piece: usize) -> Self {
        let mut client = Client::new(config());
        if flags & 1 != 0 {
            client.set_credentials(Credentials::new("u", PASSWORD));
        }
        Self {
            client,
            now: Instant::from_millis(1),
            sessions: Vec::new(),
            open: BTreeSet::new(),
            events: Vec::new(),
            actions: Vec::new(),
            piece,
            room: (flags & OVER_THE_LIMIT == 0).then_some(MAX_INBOUND),
            ended: false,
        }
    }

    fn step(&mut self, operation: u8, argument: u8, bytes: &[u8]) {
        let uri = &urls()[usize::from(argument >> 4) % 4];
        let session = self.sessions.get(usize::from(argument & 3)).copied();
        let now = self.now;
        let client = &mut self.client;
        let made = match (operation % OPERATIONS, session) {
            (0, _) => {
                let security = [Security::Plain, Security::Tls][usize::from(argument & 1)];
                if client.on_connected(security, now).is_ok() {
                    self.room = self.room.map(|_| MAX_INBOUND);
                    self.ended = false;
                }
                None
            }
            (1, _) => {
                client.on_closed(now);
                None
            }
            (2, _) => {
                let due = client.next_deadline().unwrap_or(now).max(now);
                self.now = Instant::from_nanos(
                    due.as_nanos().saturating_add(u64::from(argument) << 24),
                );
                client.on_deadline(self.now);
                let next = client.next_deadline();
                assert!(next.is_none_or(|next| next > self.now), "{next:?} left due");
                None
            }
            (3, _) => {
                let startup = [Startup::Pipelined, Startup::Sequential][usize::from(argument & 1)];
                self.sessions.extend(client.open(startup));
                None
            }
            (4, Some(session)) => {
                let channels = InterleavedChannels::new(0, 1).expect("in order");
                let spec = TransportSpec::interleaved(RtpProfile::Avp, channels);
                let offer = TransportOffer::new([spec]).expect("one");
                let formats = AcceptRanges::new([RangeFormat::Npt]).expect("one");
                client
                    .setup(session, uri, SetupRequest::new(offer, formats), now)
                    .ok()
            }
            (5, Some(session)) => client.play(session, uri, PlayRequest::new(), now).ok(),
            (6, Some(session)) => client.pause(session, uri, now).ok(),
            (7, Some(session)) => client.teardown(session, uri, now).ok(),
            (8, session) => client.options(session, uri, now).ok(),
            (9, session) => client
                .get_parameter(session, uri, ParameterRequest::new(), now)
                .ok(),
            (10, Some(session)) => {
                let _ = client.forget(session, now);
                None
            }
            (11 | 12, _) => {
                let answer = ANSWERS[usize::from(argument & 15) % ANSWERS.len()];
                let cseq = bytes.first().copied().unwrap_or(argument >> 4);
                let (head, body) = answer.split_once('~').unwrap_or((answer, ""));
                self.feed(format!("RTSP/2.0 {head}CSeq: {cseq}\r\n\r\n{body}").as_bytes());
                None
            }
            (13, _) => {
                self.feed(bytes);
                None
            }
            (14 | 15, _) => {
                let request = REQUESTS[usize::from(argument & 15)];
                let count = 1 + usize::from(argument >> 5);
                self.feed(format!("{request}CSeq: {argument}\r\n\r\n").repeat(count).as_bytes());
                None
            }
            (16, _) => {
                let utc = i64::from(argument) << 24;
                let utc = jiff::Timestamp::from_second(utc).expect("in range");
                client.set_wall_clock(utc, now);
                None
            }
            (17, session) => {
                let name = |text: &str| ParameterName::try_from(text).expect("a name");
                let parameter = TextParameter::new(name("b"), "2").expect("a value");
                let request = ParameterRequest::new();
                if argument & 4 == 0 {
                    let request = request.with_names([name("a"), name("b")]);
                    client.get_parameter(session, uri, request, now).ok()
                } else {
                    let request = request.with_parameters(&TextParameters::new([parameter]));
                    client.set_parameter(session, uri, request, now).ok()
                }
            }
            _ => None,
        };
        if let Some(request) = made {
            assert!(self.open.insert(request), "a request number is used once");
        }
        self.drain();
    }

    fn feed(&mut self, bytes: &[u8]) {
        if let Some(room) = &mut self.room {
            let Some(left) = room.checked_sub(bytes.len()) else {
                return;
            };
            *room = left;
        }
        for piece in bytes.chunks(self.piece) {
            if self.client.on_data(piece, self.now).is_err() {
                return;
            }
        }
    }

    fn drain(&mut self) {
        let mut answers = 0;
        let now = self.now;
        while let Some(action) = self.client.poll(now) {
            if let Action::Send(bytes) = &action {
                answers += usize::from(bytes.starts_with(b"RTSP/"));
            }
            self.actions.push(action);
        }
        assert!(answers <= MAX_ANSWERS, "{answers} answers waited");
        while let Some(event) = self.client.next_event() {
            assert!(
                !self.ended || matches!(event, Event::SessionEnded { .. }),
                "an event came after Disconnected, before on_connected: {event:?}"
            );
            if matches!(event, Event::Disconnected(_)) {
                assert!(
                    self.client.next_event().is_none(),
                    "Disconnected is the last event"
                );
                self.ended = true;
            }
            if let Event::Response { answer, .. } = &event {
                let limits = ParameterLimits::for_profile(Profile::Embedded);
                if let Some(Ok(parameters)) = answer.parameters(&limits) {
                    let text = parameters.value().to_string();
                    let again = TextParameters::parse(text.as_bytes(), &limits, Reading::Strict);
                    let again = again.expect("what is written can be read");
                    assert_eq!(again.value(), parameters.value());
                }
            }
            match &event {
                Event::Response { request, .. }
                | Event::Lost { request, .. }
                | Event::AnsweredInRtsp1 { request, .. } => {
                    assert!(self.open.remove(request), "one outcome for {request}");
                }
                Event::SessionEnded { session, .. } => {
                    assert_eq!(self.client.state(*session), None);
                    self.sessions.retain(|known| known != session);
                }
                _ => {}
            }
            self.events.push(event);
        }
        if let Some(close) = self.client.poll(now) {
            assert_eq!(close, Action::Close, "a close comes after the events");
            self.actions.push(close);
        }
        assert!(self.client.sessions().count() <= MAX_SESSIONS);
        assert!(self.open.len() <= MAX_REQUESTS);
        for session in self.client.sessions() {
            assert!(self.client.streams(session).len() <= MAX_STREAMS);
        }
        if self.client.next_deadline().is_some() && !self.client.is_connected() {
            assert!(self.client.sessions().next().is_some(), "only a redirection is due");
        }
    }

    fn finish(mut self) -> (Vec<Event>, Vec<Action>) {
        let now = self.now;
        self.client.on_closed(now);
        self.drain();
        assert!(self.open.is_empty(), "no outcome for {:?}", self.open);
        let debug = format!("{:?} {:?}", self.client, self.actions);
        assert!(!debug.contains(PASSWORD));
        (self.events, self.actions)
    }
}

fn run(flags: u8, piece: usize, mut script: &[u8]) -> (Vec<Event>, Vec<Action>) {
    let mut run = Run::new(flags, piece);
    while let [operation, argument, rest @ ..] = script {
        let taken = match operation % OPERATIONS {
            13 => usize::from(*argument).min(rest.len()),
            12 => rest.len().min(1),
            _ => 0,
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
    let pieces = run(flags, usize::from(flags >> 4) + 1, script);
    if flags & OVER_THE_LIMIT != 0 {
        return;
    }
    // Digest answers hold a random number, so with credentials only the number of writes compares.
    // Events have no `PartialEq`: their `Debug` text compares.
    let text = |events: &[Event]| events.iter().map(|event| format!("{event:?}")).collect::<Vec<_>>();
    assert_eq!(text(&whole.0), text(&pieces.0));
    assert_eq!(whole.1.len(), pieces.1.len());
    if flags & 1 == 0 {
        assert_eq!(whole.1, pieces.1);
    }
});
