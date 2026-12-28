#![no_main]

use broadcast_core::Profile;
use broadcast_core::stage::Instant;
use broadcast_net::connection::{Action, Connection};
use broadcast_net::timeouts::Timeouts;
use libfuzzer_sys::fuzz_target;
use rtsp_runtime::v1::{Bounds, Server, ServerEvent, Timings};
use rtsp_runtime::{
    ClientSession, RtspClientConfig, RtspLimits, RtspServerConfig, ServerEvent as SessionEvent,
    ServerSession, SessionIdSource, Transport, TransportSpec,
};

// The RTSP 1.0 server engine of the contract: a script of host calls, client bytes and a
// present `ClientSession` as the peer, in any order with a made-up clock. Whatever the client
// does: no panic, nothing after `Action::Close`, `Err` from `on_data` only after Close or
// `on_closed`, no deadline left at or before the `now` of `on_deadline`, `Disconnected` last
// and told once, and the events of the present `ServerSession` for the same request are all
// there (none lost or added).

const OPERATIONS: u8 = 10;
const MAX_QUEUED_BYTES: usize = 64 << 10;
const PIECE_LIMIT: usize = 64;
const URI: &str = "rtsp://127.0.0.1/stream";
const TRACK: &str = "rtsp://127.0.0.1/stream/trackID=0";

fn limits() -> RtspLimits {
    RtspLimits::for_profile(Profile::Device)
}

fn server_config() -> RtspServerConfig {
    RtspServerConfig::new(limits(), Timeouts::for_profile(Profile::Device))
        .with_session_ids(SessionIdSource::counter(0xABCD))
}

struct Run {
    server: Server,
    mirror: ServerSession,
    peer: ClientSession,
    /// A second server engine that only receives raw bytes: arbitrary input without the
    /// present-session comparison, which a partial message would break.
    raw: Server,
    now: Instant,
    closed: bool,
    ended: bool,
    host_closed: bool,
    piece: usize,
}

impl Run {
    fn new(flags: u8) -> Self {
        let timings = Timings::for_profile(Profile::Server)
            .with_read_idle(core::time::Duration::from_secs(10))
            .with_handshake(core::time::Duration::from_secs(10));
        let bounds = Bounds::for_profile(Profile::Server).with_max_queued_bytes(MAX_QUEUED_BYTES);
        let mut server = Server::new(server_config(), timings, bounds).expect("valid limits");
        let _ = server.on_connected(Instant::from_millis(1));
        let mut raw = Server::new(server_config(), timings, bounds).expect("valid limits");
        let _ = raw.on_connected(Instant::from_millis(1));
        Self {
            server,
            mirror: ServerSession::new(server_config()).expect("a server session"),
            peer: ClientSession::new(RtspClientConfig::new(limits())).expect("a client"),
            raw,
            now: Instant::from_millis(1),
            closed: false,
            ended: false,
            host_closed: false,
            piece: usize::from(flags >> 1).clamp(1, PIECE_LIMIT),
        }
    }

    /// Drains the actions and the events of the engine, and returns the events.
    fn drain(&mut self) -> Vec<ServerEvent> {
        let mut events = Vec::new();
        while let Some(event) = self.server.next_event() {
            if let ServerEvent::Disconnected(_) = &event {
                assert!(!self.ended, "Disconnected told twice");
                self.ended = true;
                assert!(
                    self.server.next_event().is_none(),
                    "an event after Disconnected"
                );
            }
            events.push(event);
        }
        while let Some(action) = self.server.poll(self.now) {
            if self.closed {
                panic!("something after Close: {action:?}");
            }
            match action {
                Action::Send(_) => {}
                Action::Close => self.closed = true,
                _ => {}
            }
        }
        events
    }

    /// Feeds one whole request to the engine and to the present session: the session's events
    /// must be the engine's session events.
    fn feed_whole(&mut self, request: &[u8], now: Instant) {
        if self.ended || self.closed {
            let r = self.server.on_data(request, now);
            if self.closed || self.host_closed {
                assert!(r.is_err(), "on_data after Close was Ok");
            } else {
                assert!(r.is_ok(), "on_data after the end was Err: {r:?}");
            }
            return;
        }
        let mirrored = self.mirror.handle_request(request);
        let r = self.server.on_data(request, now);
        let events = self.drain();
        assert!(r.is_ok(), "on_data: {r:?}");
        let engine_session: Vec<&SessionEvent> = events
            .iter()
            .filter_map(|event| match event {
                ServerEvent::Session(event) => Some(event),
                _ => None,
            })
            .collect();
        match mirrored {
            Ok((_, session_events)) => {
                assert_eq!(
                    engine_session.len(),
                    session_events.len(),
                    "the engine lost or added a session event"
                );
                for (engine, session) in engine_session.iter().zip(&session_events) {
                    assert_eq!(*engine, session, "a session event differs");
                }
            }
            Err(_) => {
                assert!(engine_session.is_empty(), "an error left events");
                assert!(
                    events
                        .iter()
                        .any(|event| matches!(event, ServerEvent::Disconnected(_))),
                    "a session error did not end the connection"
                );
            }
        }
    }

    /// Feeds arbitrary bytes to the raw server engine: no present-session comparison (a
    /// partial message would drift the two apart), the invariants still hold.
    fn feed_raw(&mut self, data: &[u8], now: Instant) {
        for piece in data.chunks(self.piece) {
            let r = self.raw.on_data(piece, now);
            if r.is_err() {
                break;
            }
        }
        let mut ended = false;
        while let Some(event) = self.raw.next_event() {
            if let ServerEvent::Disconnected(_) = &event {
                assert!(!ended, "Disconnected told twice");
                ended = true;
                assert!(self.raw.next_event().is_none(), "an event after Disconnected");
            }
        }
        let mut close = false;
        while let Some(action) = self.raw.poll(now) {
            if close {
                panic!("something after Close: {action:?}");
            }
            if matches!(action, Action::Close) {
                close = true;
            }
        }
    }

    fn step(&mut self, operation: u8, argument: u8, bytes: &[u8]) {
        let now = self.now;
        let transport = Transport::single(TransportSpec::rtp_avp_tcp_interleaved(0, 1));
        match operation % OPERATIONS {
            0 => {
                let _ = self.server.on_connected(now);
            }
            1 => {
                self.server.on_closed(now);
                self.host_closed = true;
            }
            2 => {
                if let Some(due) = self.server.next_deadline() {
                    let jump = u64::from(argument) << 20;
                    self.now = Instant::from_nanos(due.as_nanos().saturating_add(jump));
                }
                self.server.on_deadline(self.now);
                if let Some(next) = self.server.next_deadline() {
                    assert!(
                        next > self.now,
                        "deadline {next:?} is not after the on_deadline {now:?}"
                    );
                }
            }
            3 | 4 => self.feed_raw(bytes, now),
            5 => {
                self.now = Instant::from_nanos(u64::from(argument) << 24);
                self.server.on_deadline(self.now);
                if let Some(next) = self.server.next_deadline() {
                    assert!(next > self.now, "deadline {next:?} not after {now:?}");
                }
            }
            6 | 7 | 8 => {
                // The present `ClientSession` as the peer: one whole request, sent to the
                // engine.
                let request = match argument % 8 {
                    0 => self.peer.options(URI),
                    1 => self.peer.describe(URI),
                    2 => self.peer.setup(TRACK, &transport),
                    3 => self.peer.play(URI),
                    4 => self.peer.pause(URI),
                    5 => self.peer.teardown(URI),
                    6 => self.peer.announce(URI, "v=0\r\n"),
                    _ => self.peer.record(URI),
                };
                if let Ok(request) = request {
                    self.feed_whole(&request, now);
                }
            }
            _ => {
                let _ = self.server.state();
            }
        }
        let _ = self.drain();
    }
}

fn run(flags: u8, script: &[u8]) {
    let mut run = Run::new(flags);
    let mut script = script;
    while let [operation, argument, rest @ ..] = script {
        let taken = match operation % OPERATIONS {
            3 | 4 => usize::from(*argument).min(rest.len()),
            _ => 0,
        };
        let (bytes, rest) = rest.split_at(taken);
        run.step(*operation, *argument, bytes);
        script = rest;
    }
    let _ = run.now;
    let _ = run.closed;
}

fuzz_target!(|data: &[u8]| {
    let Some((&flags, script)) = data.split_first() else {
        return;
    };
    run(flags, script);
});
