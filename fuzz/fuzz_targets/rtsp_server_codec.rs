#![no_main]

use libfuzzer_sys::fuzz_target;
use rtsp_runtime::fuzz_support::ServerFraming;

const MAX_MESSAGE_BYTES: usize = 2 * 1024 * 1024;
const TOTAL_BYTES: usize = 3 * MAX_MESSAGE_BYTES;

// The shared inbound framer fed arbitrary bytes in arbitrary splits, through the server codec
// and through the client core, the input repeated until it has seen more than the message cap:
// no panic, and the server's buffer never exceeds the cap plus the chunk just fed (a peer past
// a cap gets the typed error, never an unbounded buffer).
fuzz_target!(|data: &[u8]| {
    let Some((&split, body)) = data.split_first() else {
        return;
    };
    let chunk = usize::from(split).max(1).min(body.len().max(1));
    let limits = rtsp_runtime::RtspLimits::for_profile(broadcast_core::Profile::Headend)
            .with_max_head_bytes(64 * 1024)
            .with_max_message_bytes(MAX_MESSAGE_BYTES)
            .with_max_inbound_bytes(1024 * 1024)
            .with_max_pending_requests(64)
            .with_max_session_warnings(16)
            .with_min_keepalive_interval(core::time::Duration::from_secs(1))
            .with_max_pending_media_frames(1024)
            .with_max_drain_items(64)
            .with_max_auth_retries(3)
            .with_max_auth_challenges(16);
    let mut framing = ServerFraming::new(limits);
    let mut client = rtsp_runtime::ClientSession::new(rtsp_runtime::RtspClientConfig::new(limits))
        .expect("limits the profile preset validates");
    let mut client_open = true;
    let mut fed = 0;
    while fed < TOTAL_BYTES {
        for piece in body.chunks(chunk) {
            fed += piece.len();
            if client_open && client.handle_data(piece).error.is_some() {
                client_open = false;
            }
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
