#![no_main]

use broadcast_core::Profile;
use broadcast_core::stage::Instant;
use broadcast_net::connection::{Action, Connection};
use libfuzzer_sys::fuzz_target;
use rtmp_runtime::client::ClientSession;
use rtmp_runtime::engine::{Bounds, Server, ServerEvent, Timings};
use rtmp_runtime::server::{ServerEvent as SessionServerEvent, ServerSession};

// The RTMP server engine of the contract: a script of host calls, client bytes and a present
// `ClientSession` as the peer, in any order with a made-up clock. Whatever the client does:
// - no panic;
// - nothing is sent after `Action::Close`, and `Err` from `on_data` only after Close is taken;
// - `next_deadline` after `on_deadline` is never at or before the `now` given (no busy loop);
// - `Disconnected` is the last event of the connection, told once;
// - the events of the session are the same as the present `ServerSession`'s for the same
//   input (nothing lost or changed);
// - the queue the engine holds stays bounded by the caller's `Bounds`.

const OPERATIONS: u8 = 9;
const MAX_QUEUED_BYTES: usize = 64 << 10;
const PIECE_LIMIT: usize = 64;

struct Run {
    server: Server,
    mirror: ServerSession,
    peer: ClientSession,
    /// Bytes the host has polled and not yet handed to the peer.
    sent: Vec<u8>,
    now: Instant,
    closed: bool,
    ended: bool,
    host_closed: bool,
    piece: usize,
}

impl Run {
    fn new(flags: u8) -> Self {
        let timings = Timings::for_profile(Profile::Server)
            .with_handshake(core::time::Duration::from_secs(10))
            .with_read_idle(core::time::Duration::from_secs(10));
        let bounds = Bounds::for_profile(Profile::Server).with_max_queued_bytes(MAX_QUEUED_BYTES);
        let mut server = Server::new(test_harness::rtmp_server_config(), timings, bounds);
        let _ = server.on_connected(Instant::from_millis(1));
        Self {
            server,
            mirror: ServerSession::new(test_harness::rtmp_server_config()),
            peer: ClientSession::new(test_harness::rtmp_client_config()),
            sent: Vec::new(),
            now: Instant::from_millis(1),
            closed: false,
            ended: false,
            host_closed: false,
            piece: usize::from(flags >> 1).clamp(1, PIECE_LIMIT),
        }
    }

    /// Drains the actions and the events of the engine, and returns the events. Nothing is
    /// sent after `Close`; `Disconnected` is the last event of the connection, told once.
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
                Action::Send(bytes) => self.sent.extend_from_slice(&bytes),
                Action::Close => self.closed = true,
                _ => {}
            }
        }
        events
    }

    /// Feeds `data` to the engine and to the present session in lockstep, in pieces of
    /// `piece`: the session's events must be the engine's session events, in order.
    fn feed(&mut self, data: &[u8], now: Instant) {
        for piece in data.chunks(self.piece) {
            if self.ended || self.closed {
                let r = self.server.on_data(piece, now);
                if self.closed || self.host_closed {
                    assert!(r.is_err(), "on_data after Close was Ok");
                } else {
                    assert!(r.is_ok(), "on_data after the end was Err: {r:?}");
                }
                continue;
            }
            let outcome = self.mirror.handle_data(piece);
            let r = self.server.on_data(piece, now);
            let events = self.drain();
            assert!(r.is_ok(), "on_data: {r:?}");
            let engine_session: Vec<&SessionServerEvent> = events
                .iter()
                .filter_map(|event| match event {
                    ServerEvent::Session(event) => Some(event),
                    _ => None,
                })
                .collect();
            match outcome {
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
                    assert!(engine_session.is_empty(), "a session error left events");
                    assert!(
                        events
                            .iter()
                            .any(|event| matches!(event, ServerEvent::Disconnected(_))),
                        "a session error did not end the connection"
                    );
                }
            }
        }
    }

    fn step(&mut self, operation: u8, argument: u8, bytes: &[u8]) {
        let now = self.now;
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
            3 | 4 => self.feed(bytes, now),
            5 => {
                // A randomly made-up instant, in either direction.
                self.now = Instant::from_nanos(u64::from(argument) << 24);
                self.server.on_deadline(self.now);
                if let Some(next) = self.server.next_deadline() {
                    assert!(next > self.now, "deadline {next:?} not after {now:?}");
                }
            }
            6 => {
                let request = rtmp_runtime::ertmp::ReconnectRequest::default();
                let _ = self.server.reconnect_request(&request, now);
            }
            7 => {
                let _ = self.server.session().pending_len();
            }
            _ => {
                // The present `ClientSession` as the peer: what the engine sent goes to it, and
                // its answer comes back.
                let sent = core::mem::take(&mut self.sent);
                if !sent.is_empty()
                    && let Ok((reply, _)) = self.peer.handle_data(&sent)
                    && !reply.is_empty()
                {
                    self.feed(&reply, now);
                }
            }
        }
        let _ = self.drain();
        let inbound = self.server.session().pending_len();
        assert!(inbound <= MAX_QUEUED_BYTES, "session holds {inbound} bytes");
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
