#![cfg(feature = "rtsp2")]

//! What a client can make `v2::Server` hold and do by the way it answers: never, wrongly, too often, or
//! in small pieces behind a queue that is full. The bounds are the caller's, and the time does not grow
//! with what is held.

use core::time::Duration;

use broadcast_core::Profile;
use broadcast_core::stage::Instant;
use rtsp_runtime::StatusCode;
use rtsp_runtime::v2::{
    AcceptRanges, ConnectionId, ContentModification, Interval, MediaExtent, MediaProperties,
    Notice, NptTime, PlayAnswer, RandomAccess, RangeFormat, Retention, RtpInfo, Rtsp2ServerLimits,
    Rtsp2ServerTimings, Security, SeekStyle, Server, ServerAction, ServerConfig, ServerEvent,
    SessionHandle, SetupAnswer, SsrcInfo, StreamInfo, TerminateCause, TerminateReason, TimeRange,
};

#[global_allocator]
static ALLOC: test_alloc::ProcessPeak = test_alloc::ProcessPeak::new();

const CONNECTION: ConnectionId = ConnectionId::new(1);
const STREAM: &str = "rtsp://h/m";
const SECOND: Duration = Duration::from_secs(1);
/// What one unanswered request may cost, with the map it is in.
const PER_REQUEST: usize = 1 << 10;

struct Host {
    server: Server,
    now: Instant,
    written: Vec<u8>,
    wakes: usize,
    connection: ConnectionId,
    is_stopped: bool,
}

fn npt(seconds: u64) -> NptTime {
    NptTime::at(Duration::from_secs(seconds)).unwrap()
}

impl Host {
    fn new(limits: Rtsp2ServerLimits) -> Self {
        let config = ServerConfig::new(limits, Rtsp2ServerTimings::rfc7826()).unwrap();
        let mut server = Server::new(config);
        let now = Instant::from_millis(1);
        let peer = "192.0.2.1:1".parse().unwrap();
        server
            .on_accept(CONNECTION, peer, Security::Plain, now)
            .unwrap();
        Self {
            server,
            now,
            written: Vec::with_capacity(16 << 10),
            wakes: 0,
            connection: CONNECTION,
            is_stopped: false,
        }
    }

    /// Time passes, and the server is woken when it wants to be.
    fn pass(&mut self, time: Duration) {
        let until = self.now.checked_add(time).unwrap();
        while let Some(due) = self.server.next_deadline().filter(|due| *due <= until) {
            self.now = self.now.max(due);
            self.server.on_deadline(self.now);
            self.wakes += 1;
            assert!(self.server.next_deadline().is_none_or(|due| due > self.now));
        }
        self.now = until;
    }

    /// The events that are no questions about media, and how many.
    fn drain(&mut self) -> usize {
        self.written.clear();
        while let Some(action) = self.server.poll(self.now) {
            match action {
                ServerAction::Write { bytes, .. } => self.written.extend_from_slice(&bytes),
                ServerAction::StopReading(_) => self.is_stopped = true,
                _ => {}
            }
        }
        core::iter::from_fn(|| self.server.next_event()).count()
    }

    fn send(&mut self, text: &str) {
        let now = self.now;
        self.server
            .on_data(self.connection, text.as_bytes(), now)
            .unwrap();
    }

    fn set_up(&mut self) -> (SessionHandle, String) {
        self.set_up_on(0)
    }

    /// A session on the pair of channels `at`.
    fn set_up_on(&mut self, at: usize) -> (SessionHandle, String) {
        let (rtp, rtcp) = (2 * at, 2 * at + 1);
        self.send(&format!(
            "SETUP {STREAM} RTSP/2.0\r\nCSeq: 1\r\nAccept-Ranges: npt\r\n\
             Transport: RTP/AVP/TCP;unicast;interleaved={rtp}-{rtcp}\r\n\r\n"
        ));
        let Some(ServerEvent::Setup {
            request,
            session,
            offers,
            ..
        }) = self.server.next_event()
        else {
            panic!("a SETUP")
        };
        let media = MediaProperties::new(
            RandomAccess::NoSeeking,
            ContentModification::Immutable,
            Retention::Unlimited,
        );
        let formats = AcceptRanges::new([RangeFormat::Npt]).unwrap();
        let transport = offers[0].clone();
        let answer = SetupAnswer::new(transport, formats, media, MediaExtent::Unchanged).unwrap();
        self.server.respond(request, answer, self.now).unwrap();
        let id = self.server.session_id(session).unwrap().to_string();
        (session, id)
    }

    fn playing(&mut self) -> (SessionHandle, String) {
        let (session, id) = self.set_up();
        self.send(&format!(
            "PLAY {STREAM} RTSP/2.0\r\nCSeq: 2\r\nSession: {id}\r\n\r\n"
        ));
        let Some(ServerEvent::Play { request, .. }) = self.server.next_event() else {
            panic!("a PLAY")
        };
        let range = TimeRange::Npt(Interval::From(npt(0)));
        let answer = PlayAnswer::new(range, SeekStyle::Rap, MediaExtent::Unchanged).unwrap();
        self.server.respond(request, answer, self.now).unwrap();
        self.drain();
        (session, id)
    }
}

fn limits() -> Rtsp2ServerLimits {
    Rtsp2ServerLimits::for_profile(Profile::Device)
}

fn ended() -> Notice {
    let source = SsrcInfo::from_seq(1, 2);
    let stream = StreamInfo::new(&STREAM.parse().unwrap(), source).unwrap();
    let range = TimeRange::Npt(Interval::Until(npt(9)));
    Notice::end_of_stream(StatusCode::Ok, "OK", range, RtpInfo::new([stream])).unwrap()
}

#[test]
fn hostile_answers_cost_what_the_caller_allows() {
    for part in [
        never_answers,
        puts_off_for_ever,
        is_terminated_again_and_again,
        floods_with_answers,
        trickles_behind_a_full_queue,
        all_take_what_they_can,
    ] {
        let start = std::time::Instant::now();
        part();
        println!("{:?}", start.elapsed());
    }
}

/// The host goes on telling a client that never answers.
fn never_answers() {
    let mut host = Host::new(limits());
    let (session, id) = host.playing();
    let notice = ended();
    let keep_alive = format!("SET_PARAMETER {STREAM} RTSP/2.0\r\nCSeq: 3\r\nSession: {id}\r\n\r\n");
    let round = |host: &mut Host, notice: &Notice| {
        let mut sent = 0;
        for _ in 0..20 {
            let now = host.now;
            sent += usize::from(host.server.notify(session, notice, now).is_ok());
        }
        host.drain();
        host.pass(SECOND);
        host.send(&keep_alive);
        host.drain();
        sent
    };
    let before = ALLOC.live();
    let mut sent = 0;
    for _ in 0..3_000 {
        sent += round(&mut host, &notice);
        let held = ALLOC.live().saturating_sub(before);
        assert!(held <= 10 * PER_REQUEST + (16 << 10), "{held} bytes held");
    }
    // Ten at a time, and each of them for ten seconds.
    assert_eq!(sent, 3_000);
    // One wake for each round that times out.
    assert!(host.wakes <= 600, "{} wakes", host.wakes);
}

/// §10.4 has a requester wait after a 100, so a client can keep a notice open, but neither for longer than
/// the caller allows nor the server busy.
fn puts_off_for_ever() {
    const LIMIT: u32 = 60;
    let mut host = Host::new(limits());
    let (session, id) = host.playing();
    let keep_alive = format!("SET_PARAMETER {STREAM} RTSP/2.0\r\nCSeq: 3\r\nSession: {id}\r\n\r\n");
    let before = ALLOC.live();
    for cseq in 0..500 {
        let now = host.now;
        host.server.notify(session, &ended(), now).unwrap();
        host.drain();
        for _ in 0..LIMIT / 9 {
            host.pass(9 * SECOND);
            host.send(&format!("RTSP/2.0 100 Continue\r\nCSeq: {cseq}\r\n\r\n"));
            host.send(&keep_alive);
            assert_eq!(host.drain(), 0);
        }
        host.pass(LIMIT % 9 * SECOND);
        assert_eq!(host.drain(), 1, "given up at the limit");
    }
    assert!(ALLOC.live() <= before + PER_REQUEST);
    assert_eq!(host.wakes, 500);
}

/// The client makes a session, the host ends it, and the client says nothing to that. Every one of them
/// can be ended, and what waits for its answer is what the caller allows.
fn is_terminated_again_and_again() {
    let mut host = Host::new(limits());
    let reason = TerminateReason::new(TerminateCause::ServerAdmin);
    let most = limits().max_unanswered_requests_per_session;
    let before = ALLOC.live();
    let mut outcomes = 0;
    for _ in 0..5_000 {
        let (session, _) = host.set_up();
        host.drain();
        let now = host.now;
        host.server.terminate(session, &reason, now).unwrap();
        host.pass(Duration::from_millis(100));
        // The end of the session, and what became of an older request.
        outcomes += host.drain() - 1;
        let held = ALLOC.live().saturating_sub(before);
        assert!(held <= (most + 4) * PER_REQUEST, "{held} bytes held");
        assert_eq!(host.server.sessions().count(), 0);
    }
    assert_eq!(outcomes, 5_000 - most);
}

/// Answers nobody waits for, in one piece as large as the server takes and byte by byte.
fn floods_with_answers() {
    const ANSWER: &str = "RTSP/2.0 200 OK\r\nCSeq: 7\r\n\r\n";
    let mut host = Host::new(limits());
    host.playing();
    let flood = ANSWER.repeat(1_000);
    // The queue of events keeps the room that one flood needs, and no more.
    host.send(&flood);
    host.drain();
    let before = ALLOC.live();
    for _ in 0..50 {
        host.send(&flood);
        assert_eq!(host.drain(), 1_000, "each is told once");
    }
    for byte in flood.as_bytes() {
        let now = host.now;
        host.server.on_data(CONNECTION, &[*byte], now).unwrap();
        host.drain();
    }
    let held = ALLOC.live().saturating_sub(before);
    assert!(held <= PER_REQUEST, "{held} bytes held");
}

/// The queue is full, and behind it come answers and requests byte by byte, up to all that the server
/// takes. A search that began anew with every byte would take hours.
fn trickles_behind_a_full_queue() {
    let engine = limits().engine;
    let transport = engine.transport;
    let max = transport.max_inbound_bytes;
    let mut host = Host::new(limits().with_max_queued_requests(1));
    host.playing();
    host.send(&format!("DESCRIBE {STREAM} RTSP/2.0\r\nCSeq: 1\r\n\r\n"));
    assert_eq!(host.drain(), 1);
    let head = transport.max_head_bytes - 200;
    let long_head = format!(
        "RTSP/2.0 200 OK\r\nCSeq: 7\r\nX: {}\r\n\r\n",
        "x".repeat(head)
    );
    let long_body = format!(
        "RTSP/2.0 200 OK\r\nCSeq: 7\r\nContent-Length: {head}\r\n\r\n{}",
        "y".repeat(head)
    );
    let request = format!("OPTIONS * RTSP/2.0\r\nCSeq: 2\r\nContent-Length: {head}\r\n\r\n");
    let request = request + &"z".repeat(head);
    let small = "RTSP/2.0 200 OK\r\nCSeq: 7\r\n\r\n".repeat(1_000);
    let mut events = 0;
    let before = ALLOC.live();
    for text in [&long_head, &long_body, &request, &small, &long_head] {
        for byte in text.as_bytes() {
            let now = host.now;
            host.server.on_data(CONNECTION, &[*byte], now).unwrap();
            events += host.drain();
        }
    }
    assert_eq!(events, 1 + 1 + 1_000 + 1, "every answer was found");
    let held = ALLOC.live().saturating_sub(before);
    // The request stays, in a buffer that may be twice as long as what is in it at the most.
    assert!(held <= 4 * request.len(), "{held} bytes held");
    assert!(request.len() < max);
}

/// As many clients as there may be, each with as many sessions as it can have and one that plays, notices
/// it does not answer, a request at the host made of the headers that cost most, and more behind it until
/// the server reads no more. When they are gone nothing is left.
fn all_take_what_they_can() {
    for profile in [Profile::Embedded, Profile::Device] {
        let limits = Rtsp2ServerLimits::for_profile(profile);
        let transport = limits.engine.transport;
        let mut host = Host::new(limits);
        let now = host.now;
        host.server.on_closed(CONNECTION, now).unwrap();
        host.drain();
        let before = ALLOC.live();
        let tags = "\"\",".repeat(
            limits
                .engine
                .header
                .max_list_items
                .min(transport.max_head_bytes / 4),
        );
        let greedy = format!(
            "DESCRIBE {STREAM} RTSP/2.0\r\nCSeq: 5\r\nIf-None-Match: {}\r\n\r\n",
            tags.trim_end_matches(',')
        );
        let mut sessions = 0;
        for number in 0..limits.max_connections as u64 {
            let connection = ConnectionId::new(number);
            let peer = "192.0.2.1:1".parse().unwrap();
            host.server
                .on_accept(connection, peer, Security::Plain, now)
                .unwrap();
            host.connection = connection;
            let left = limits.engine.max_sessions - sessions;
            let own = left.min(limits.max_sessions_per_connection);
            for at in 0..own {
                let session = if at == 0 {
                    host.playing().0
                } else {
                    host.set_up_on(at).0
                };
                if at == 0 {
                    while host.server.notify(session, &ended(), now).is_ok() {}
                }
                host.drain();
            }
            sessions += own;
            let mut given = 0;
            while given < 2 * transport.max_inbound_bytes && !host.is_stopped {
                host.send(&greedy);
                given += greedy.len();
                host.drain();
            }
            assert!(host.is_stopped);
            host.is_stopped = false;
        }
        assert_eq!(host.server.connections().count(), limits.max_connections);
        assert_eq!(host.server.sessions().count(), sessions);
        let held = ALLOC.live().saturating_sub(before);
        let each = held / limits.max_connections;
        println!(
            "{profile:?}: {} connections, {sessions} sessions, {held} bytes, {each} for each connection of which \
             it may hold {} received",
            limits.max_connections, transport.max_inbound_bytes
        );
        // The bytes themselves in buffers that may be half empty, one request parsed, and the sessions.
        let of_tags = 128 * limits.engine.header.max_list_items;
        let of_sessions = (sessions / limits.max_connections + 10) * 4 * PER_REQUEST;
        assert!(
            each <= 4 * transport.max_inbound_bytes + of_tags + of_sessions,
            "{each}"
        );
        for number in 0..limits.max_connections as u64 {
            host.server
                .on_closed(ConnectionId::new(number), now)
                .unwrap();
        }
        host.pass(Duration::from_secs(100));
        host.drain();
        assert_eq!(host.server.sessions().count(), 0);
        let held = ALLOC.live().saturating_sub(before);
        assert!(held <= 256 << 10, "{held} bytes left");
    }
}
