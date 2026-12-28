#![no_main]

use broadcast_core::Profile;
use broadcast_core::stage::Instant;
use broadcast_net::connection::{Action, Connection};
use broadcast_net::timeouts::Timeouts;
use libfuzzer_sys::fuzz_target;
use rtsp_runtime::v1::{Server, Timings};
use rtsp_runtime::{RtspLimits, RtspServerConfig, SessionIdSource};

// The RTSP 1.0 server engine of the contract: a script of host calls and client bytes in
// any order with a made-up clock. Whatever the client does: no panic, nothing after
// `Action::Close`, no deadline left at or before the `now` of `on_deadline`, bounded queue.

const OPERATIONS: u8 = 7;
const PIECE_LIMIT: usize = 64;

struct Run {
    server: Server,
    now: Instant,
    closed: bool,
    piece: usize,
}

impl Run {
    fn new(flags: u8) -> Self {
        let limits = RtspLimits::for_profile(Profile::Device);
        let timeouts = Timeouts::for_profile(Profile::Device);
        let config = RtspServerConfig::new(limits, timeouts)
            .with_session_ids(SessionIdSource::counter(0xABCD));
        let timings = Timings::for_profile(Profile::Server)
            .with_read_idle(core::time::Duration::from_secs(10))
            .with_handshake(core::time::Duration::from_secs(10));
        let mut server = Server::new(config, timings).expect("valid limits");
        let _ = server.on_connected(Instant::from_millis(1));
        Self {
            server,
            now: Instant::from_millis(1),
            closed: false,
            piece: usize::from(flags >> 1).clamp(1, PIECE_LIMIT),
        }
    }

    fn drain(&mut self) {
        while let Some(action) = self.server.poll(self.now) {
            if self.closed {
                panic!("something after Close: {action:?}");
            }
            if matches!(action, Action::Close) {
                self.closed = true;
            }
        }
        while self.server.next_event().is_some() {}
    }

    fn step(&mut self, operation: u8, argument: u8, bytes: &[u8]) {
        let now = self.now;
        match operation % OPERATIONS {
            0 => {
                let _ = self.server.on_connected(now);
            }
            1 => {
                self.server.on_closed(now);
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
            3 | 4 => {
                for piece in bytes.chunks(self.piece) {
                    if self.server.on_data(piece, now).is_err() {
                        break;
                    }
                }
            }
            5 => {
                self.now = Instant::from_nanos(u64::from(argument) << 24);
                self.server.on_deadline(self.now);
                if let Some(next) = self.server.next_deadline() {
                    assert!(next > self.now, "deadline {next:?} not after {now:?}");
                }
            }
            _ => {
                let _ = self.server.state();
            }
        }
        self.drain();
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
