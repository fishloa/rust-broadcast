#![no_main]

use broadcast_core::Profile;
use broadcast_core::stage::Instant;
use broadcast_net::connection::{Action, Connection};
use libfuzzer_sys::fuzz_target;
use rtsp_runtime::v1::{Bounds, Client, ClientEvent, Timings};
use rtsp_runtime::{
    ClientEvent as SessionEvent, ClientSession, RtspClientConfig, RtspLimits, RtspServerConfig,
    ServerSession, SessionIdSource, Transport, TransportSpec,
};

// The RTSP 1.0 client engine of the contract: a script of host calls, server bytes and a
// present `ServerSession` as the peer, in any order with a made-up clock. Whatever the server
// does: no panic, nothing after `Action::Close`, `Err` from `on_data` only after Close or
// `on_closed`, no deadline left at or before the `now` of `on_deadline`, `Disconnected` last
// and told once, the queue bounded, and the events of the present `ClientSession` are all
// there (none lost or added).

const OPERATIONS: u8 = 16;
const MAX_QUEUED_BYTES: usize = 64 << 10;
const PIECE_LIMIT: usize = 64;
const URI: &str = "rtsp://127.0.0.1/stream";
const TRACK: &str = "rtsp://127.0.0.1/stream/trackID=0";

fn kind(event: &ClientEvent) -> Option<&'static str> {
    match event {
        ClientEvent::Response { .. } => Some("response"),
        ClientEvent::ServerRequest { .. } => Some("server request"),
        ClientEvent::Media { .. } => Some("media"),
        ClientEvent::Damage(_) => Some("damage"),
        _ => None,
    }
}

fn session_kind(event: &SessionEvent) -> Option<&'static str> {
    match event {
        SessionEvent::Response { .. } => Some("response"),
        SessionEvent::AuthRetry { .. } => None,
        SessionEvent::ServerRequest { .. } => Some("server request"),
        SessionEvent::MediaData { .. } => Some("media"),
        SessionEvent::Damage(_) => Some("damage"),
        _ => None,
    }
}

struct Run {
    client: Client,
    mirror: ClientSession,
    peer: ServerSession,
    /// Bytes the host has polled and not yet handed to the peer.
    sent: Vec<u8>,
    /// The CSeqs of the keep-alives the engine's session sent itself: their answers are no
    /// events of the engine.
    keepalives: Vec<u32>,
    now: Instant,
    closed: bool,
    ended: bool,
    host_closed: bool,
    piece: usize,
}

impl Run {
    fn new(flags: u8) -> Self {
        let limits = RtspLimits::for_profile(Profile::Device);
        let config = RtspClientConfig::new(limits);
        let timings = Timings::for_profile(Profile::Server)
            .with_read_idle(core::time::Duration::from_secs(10))
            .with_handshake(core::time::Duration::from_secs(10));
        let bounds = Bounds::for_profile(Profile::Server).with_max_queued_bytes(MAX_QUEUED_BYTES);
        let mut client = Client::new(config.clone(), timings, bounds).expect("valid limits");
        let _ = client.on_connected(Instant::from_millis(1));
        let mut mirror = ClientSession::new(config).expect("valid limits");
        if flags & 1 != 0 && client.options(URI, Instant::from_millis(1)).is_ok() {
            let _ = mirror.options(URI);
            mirror.mark_activity(Instant::from_millis(1));
        }
        let peer = ServerSession::new(
            RtspServerConfig::new(limits, broadcast_net::timeouts::Timeouts::for_profile(
                Profile::Device,
            ))
            .with_session_ids(SessionIdSource::counter(0xABCD)),
        )
        .expect("a server session");
        Self {
            client,
            mirror,
            peer,
            sent: Vec::new(),
            keepalives: Vec::new(),
            now: Instant::from_millis(1),
            closed: false,
            ended: false,
            host_closed: false,
            piece: usize::from(flags >> 1).clamp(1, PIECE_LIMIT),
        }
    }

    /// Drains the actions and the events of the engine, and returns the events.
    fn drain(&mut self) -> Vec<ClientEvent> {
        let mut events = Vec::new();
        while let Some(event) = self.client.next_event() {
            if let ClientEvent::Disconnected(_) = &event {
                assert!(!self.ended, "Disconnected told twice");
                self.ended = true;
                assert!(
                    self.client.next_event().is_none(),
                    "an event after Disconnected"
                );
            }
            events.push(event);
        }
        while let Some(action) = self.client.poll(self.now) {
            if self.closed {
                panic!("something after Close: {action:?}");
            }
            match action {
                Action::Send(bytes) => self.sent.extend_from_slice(bytes.as_ref()),
                Action::Close => self.closed = true,
                _ => {}
            }
        }
        while let Some(event) = self.client.next_event() {
            assert!(!self.ended || matches!(event, ClientEvent::Disconnected(_)));
            events.push(event);
        }
        events
    }

    fn feed(&mut self, data: &[u8], now: Instant) {
        for piece in data.chunks(self.piece) {
            if self.ended || self.closed {
                let r = self.client.on_data(piece, now);
                if self.closed || self.host_closed {
                    assert!(r.is_err(), "on_data after Close was Ok");
                } else {
                    assert!(r.is_ok(), "on_data after the end was Err: {r:?}");
                }
                continue;
            }
            let outcome = self.mirror.handle_data(piece);
            let r = self.client.on_data(piece, now);
            let events = self.drain();
            assert!(r.is_ok(), "on_data: {r:?}");
            let engine: Vec<&'static str> = events.iter().filter_map(kind).collect();
            let session: Vec<&'static str> = outcome
                .events
                .iter()
                .filter(|event| match event {
                    SessionEvent::Response { cseq, .. } => !self.keepalives.contains(cseq),
                    _ => true,
                })
                .filter_map(session_kind)
                .collect();
            assert_eq!(
                engine, session,
                "the engine's events differ from the session's"
            );
            if outcome.error.is_some() {
                assert!(
                    events
                        .iter()
                        .any(|event| matches!(event, ClientEvent::Disconnected(_))),
                    "a session error did not end the connection"
                );
            }
        }
    }

    fn step(&mut self, operation: u8, argument: u8, bytes: &[u8]) {
        let now = self.now;
        let transport = Transport::single(TransportSpec::rtp_avp_tcp_interleaved(0, 1));
        let mut did_request = false;
        match operation % OPERATIONS {
            0 => {
                let _ = self.client.on_connected(now);
            }
            1 => {
                self.client.on_closed(now);
                self.host_closed = true;
            }
            2 => {
                if let Some(due) = self.client.next_deadline() {
                    let jump = u64::from(argument) << 20;
                    self.now = Instant::from_nanos(due.as_nanos().saturating_add(jump));
                }
                let cseq = self.mirror.peek_next_cseq();
                let keepalive = self
                    .mirror
                    .on_deadline(self.now)
                    .ok()
                    .flatten()
                    .is_some();
                if keepalive {
                    self.keepalives.push(cseq);
                }
                self.client.on_deadline(self.now);
                if let Some(next) = self.client.next_deadline() {
                    assert!(
                        next > self.now,
                        "deadline {next:?} is not after the on_deadline {now:?}"
                    );
                }
            }
            3 => {
                if self.client.options(URI, now).is_ok() {
                    let _ = self.mirror.options(URI);
                    did_request = true;
                }
            }
            4 => {
                if self.client.describe(URI, now).is_ok() {
                    let _ = self.mirror.describe(URI);
                    did_request = true;
                }
            }
            5 => {
                if self.client.setup(TRACK, &transport, now).is_ok() {
                    let _ = self.mirror.setup(TRACK, &transport);
                    did_request = true;
                }
            }
            6 => {
                if self.client.play(URI, now).is_ok() {
                    let _ = self.mirror.play(URI);
                    did_request = true;
                }
            }
            7 => {
                if self.client.pause(URI, now).is_ok() {
                    let _ = self.mirror.pause(URI);
                    did_request = true;
                }
            }
            8 => {
                if self.client.teardown(URI, now).is_ok() {
                    let _ = self.mirror.teardown(URI);
                    did_request = true;
                }
            }
            9 => {
                let _ = self.client.send_frame(argument, bytes);
            }
            10 => {
                if self.client.get_parameter(URI, bytes, now).is_ok() {
                    let _ = self.mirror.get_parameter(URI, bytes);
                    did_request = true;
                }
            }
            11 => {
                if self.client.announce(URI, "v=0\r\n", now).is_ok() {
                    let _ = self.mirror.announce(URI, "v=0\r\n");
                    did_request = true;
                }
            }
            12 | 13 => self.feed(bytes, now),
            _ => {
                if self.client.record(URI, now).is_ok() {
                    let _ = self.mirror.record(URI);
                    did_request = true;
                }
            }
        }
        if did_request {
            self.mirror.mark_activity(now);
        }
        let _ = self.drain();
        // The present server as the peer: it answers what the engine sent.
        if operation % OPERATIONS == 15 {
            let sent = core::mem::take(&mut self.sent);
            if !sent.is_empty()
                && let Ok((reply, _)) = self.peer.handle_request(&sent)
                && !reply.is_empty()
            {
                self.feed(&reply, now);
            }
        }
    }
}

fn run(flags: u8, script: &[u8]) {
    let mut run = Run::new(flags);
    let mut script = script;
    while let [operation, argument, rest @ ..] = script {
        let taken = match operation % OPERATIONS {
            9 | 10 | 12 | 13 => usize::from(*argument).min(rest.len()),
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
