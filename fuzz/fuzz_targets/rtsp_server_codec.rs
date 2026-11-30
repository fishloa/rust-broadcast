#![no_main]

use libfuzzer_sys::fuzz_target;
use rtsp_runtime::fuzz_support::ServerFraming;

const MAX_MESSAGE_BYTES: usize = 2 * 1024 * 1024;
const TOTAL_BYTES: usize = 3 * MAX_MESSAGE_BYTES;

// The server codec fed arbitrary bytes in arbitrary splits, the input repeated until it has
// seen more than the message cap: no panic, and the buffer never exceeds the cap plus the
// chunk just fed (a peer past a cap gets the typed error, never an unbounded buffer).
fuzz_target!(|data: &[u8]| {
    let Some((&split, body)) = data.split_first() else {
        return;
    };
    let chunk = usize::from(split).max(1).min(body.len().max(1));
    let mut framing = ServerFraming::new();
    let mut fed = 0;
    while fed < TOTAL_BYTES {
        for piece in body.chunks(chunk) {
            fed += piece.len();
            if framing.feed(piece).is_err() {
                return;
            }
            assert!(framing.buffered() <= MAX_MESSAGE_BYTES + chunk);
        }
        if body.is_empty() {
            return;
        }
    }
});
