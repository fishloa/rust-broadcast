#![no_main]

use broadcast_core::Profile;
use broadcast_core::stage::Instant;
use broadcast_net::connection::{Action, Connection};
use libfuzzer_sys::fuzz_target;
use rtsp_runtime::v1::{Bounds, Client, Timings};
use rtsp_runtime::{RtspClientConfig, RtspLimits, Transport, TransportSpec};

// The RTSP 1.0 client engine of the contract: a script of host calls and server bytes in any
// order with a made-up clock. Whatever the server does: no panic, nothing after
// `Action::Close`, no deadline left at or before the `now` of `on_deadline`, bounded queue.

const OPERATIONS: u8 = 14;
const MAX_QUEUED_BYTES: usize = 64 << 10;
const PIECE_LIMIT: usize = 64;
const URI: &str = "rtsp://127.0.0.1/stream";
const TRACK: &str = "rtsp://127.0.0.1/stream/trackID=0";

struct Run {
    client: Option<Client>,
    now: Instant,
    closed: bool,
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
        let mut client = Client::new(config, timings, bounds).expect("valid limits");
        let _ = client.on_connected(Instant::from_millis(1));
        if flags & 1 != 0 {
            let _ = client.options(URI, Instant::from_millis(1));
        }
        Self {
            client: Some(client),
            now: Instant::from_millis(1),
            closed: false,
            piece: usize::from(flags >> 1).clamp(1, PIECE_LIMIT),
        }
    }

    fn drain(&mut self) {
        let Some(client) = &mut self.client else {
            return;
        };
        while let Some(action) = client.poll(self.now) {
            if self.closed {
                panic!("something after Close: {action:?}");
            }
            if matches!(action, Action::Close) {
                self.closed = true;
            }
        }
        while client.next_event().is_some() {}
    }

    fn step(&mut self, operation: u8, argument: u8, bytes: &[u8]) {
        let now = self.now;
        let Some(client) = &mut self.client else {
            return;
        };
        let transport = Transport::single(TransportSpec::rtp_avp_tcp_interleaved(0, 1));
        match operation % OPERATIONS {
            0 => {
                let _ = client.on_connected(now);
            }
            1 => {
                client.on_closed(now);
            }
            2 => {
                if let Some(due) = client.next_deadline() {
                    let jump = u64::from(argument) << 20;
                    self.now = Instant::from_nanos(due.as_nanos().saturating_add(jump));
                }
                client.on_deadline(self.now);
                if let Some(next) = client.next_deadline() {
                    assert!(
                        next > self.now,
                        "deadline {next:?} is not after the on_deadline {now:?}"
                    );
                }
            }
            3 => {
                let _ = client.options(URI, now);
            }
            4 => {
                let _ = client.describe(URI, now);
            }
            5 => {
                let _ = client.setup(TRACK, &transport, now);
            }
            6 => {
                let _ = client.play(URI, now);
            }
            7 => {
                let _ = client.pause(URI, now);
            }
            8 => {
                let _ = client.teardown(URI, now);
            }
            9 => {
                let _ = client.send_frame(argument, bytes);
            }
            10 => {
                let _ = client.get_parameter(URI, bytes, now);
            }
            11 => {
                let _ = client.announce(URI, "v=0\r\n", now);
            }
            12 => {
                for piece in bytes.chunks(self.piece) {
                    if client.on_data(piece, now).is_err() {
                        break;
                    }
                }
            }
            _ => {
                let _ = client.record(URI, now);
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
            9 | 10 | 12 => usize::from(*argument).min(rest.len()),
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
