#![no_main]

use broadcast_core::Profile;
use broadcast_core::stage::Instant;
use broadcast_net::connection::{Action, Connection};
use libfuzzer_sys::fuzz_target;
use rtmp_runtime::amf0::Amf0Value;
use rtmp_runtime::engine::{Bounds, Client, Timings};
use rtmp_runtime::ids::Timestamp;

// The RTMP client engine of the contract: a script of host calls and server bytes in any
// order with a made-up clock. Whatever the server does:
// - no panic;
// - nothing is sent after `Action::Close` and `Close` is the last action;
// - `next_deadline` after `on_deadline` never goes back to or before the `now` given, so a
//   host that waits for the deadline does not spin;
// - the queue the engine holds stays bounded by the caller's `Bounds`.

const OPERATIONS: u8 = 12;
const MAX_QUEUED_BYTES: usize = 64 << 10;
const PIECE_LIMIT: usize = 64;

struct Run {
    client: Client,
    now: Instant,
    closed: bool,
    piece: usize,
}

impl Run {
    fn new(flags: u8) -> Self {
        let mut config = test_harness::rtmp_client_config();
        config.app = "live".into();
        config.stream_key = "key".into();
        config.tc_url = Some("rtmp://h/live".into());
        let timings = Timings::for_profile(Profile::Server)
            .with_handshake(core::time::Duration::from_secs(10))
            .with_read_idle(core::time::Duration::from_secs(10));
        let bounds = Bounds::for_profile(Profile::Server).with_max_queued_bytes(MAX_QUEUED_BYTES);
        let mut client = Client::new(config, timings, bounds);
        let _ = client.on_connected(Instant::from_millis(1));
        if flags & 1 != 0 {
            let _ = client.on_closed(Instant::from_millis(1));
        }
        Self {
            client,
            now: Instant::from_millis(1),
            closed: false,
            piece: usize::from(flags >> 1).clamp(1, PIECE_LIMIT),
        }
    }

    fn drain(&mut self) {
        while let Some(action) = self.client.poll(self.now) {
            if self.closed {
                panic!("something after Close: {action:?}");
            }
            if matches!(action, Action::Close) {
                self.closed = true;
            }
        }
        while let Some(event) = self.client.next_event() {
            let _ = event;
        }
    }

    fn step(&mut self, operation: u8, argument: u8, bytes: &[u8]) {
        let now = self.now;
        match operation % OPERATIONS {
            0 => {
                let _ = self.client.on_connected(now);
            }
            1 => {
                self.client.on_closed(now);
            }
            2 => {
                if let Some(due) = self.client.next_deadline() {
                    let jump = u64::from(argument) << 20;
                    self.now = Instant::from_nanos(due.as_nanos().saturating_add(jump));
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
                let _ = self.client.send_audio(
                    Timestamp::from_millis(u32::from(argument)),
                    bytes,
                    now,
                );
            }
            4 => {
                let _ = self.client.send_video(
                    Timestamp::from_millis(u32::from(argument)),
                    bytes,
                    now,
                );
            }
            5 => {
                let metadata = [("k".to_string(), Amf0Value::Number(f64::from(argument)))];
                let _ = self.client.send_metadata(&metadata, now);
            }
            6 => {
                let _ = self.client.close_publish(now);
            }
            7 => {
                for piece in bytes.chunks(self.piece) {
                    if self.client.on_data(piece, now).is_err() {
                        break;
                    }
                }
            }
            8 => {
                for piece in bytes.chunks(self.piece) {
                    if self.client.on_data(piece, now).is_err() {
                        break;
                    }
                }
            }
            9 => {
                // A randomly made-up instant, in either direction.
                self.now = Instant::from_nanos(u64::from(argument) << 24);
                self.client.on_deadline(self.now);
                if let Some(next) = self.client.next_deadline() {
                    assert!(next > self.now, "deadline {next:?} not after {now:?}");
                }
            }
            10 => {
                let _ = self.client.is_publishing();
            }
            _ => {
                let _ = self.client.send_publish_message(
                    &rtmp_runtime::flv::PublishMessage::Metadata(bytes.to_vec()),
                    now,
                );
            }
        }
        self.drain();
        let inbound = self.client.session().pending_len();
        assert!(inbound <= MAX_QUEUED_BYTES, "session holds {inbound} bytes");
    }
}

fn run(flags: u8, script: &[u8]) -> Run {
    let mut run = Run::new(flags);
    let mut script = script;
    while let [operation, argument, rest @ ..] = script {
        let taken = match operation % OPERATIONS {
            3 | 4 | 7 | 8 | 11 => usize::from(*argument).min(rest.len()),
            _ => 0,
        };
        let (bytes, rest) = rest.split_at(taken);
        run.step(*operation, *argument, bytes);
        script = rest;
    }
    run
}

fuzz_target!(|data: &[u8]| {
    let Some((&flags, script)) = data.split_first() else {
        return;
    };
    let run = run(flags, script);
    let _ = run.now;
});
