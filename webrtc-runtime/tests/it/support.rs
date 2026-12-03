#![cfg(feature = "media")]
use std::time::Instant;
use webrtc_runtime::media::{MAX_REMOTE_CANDIDATES, MediaTransportBounds};

pub fn bounds() -> MediaTransportBounds {
    MediaTransportBounds {
        epoch: Instant::now(),
        max_remote_candidates: MAX_REMOTE_CANDIDATES,
        timer_floor: core::time::Duration::from_millis(1),
        replay_window: 1024,
        max_consecutive_bad_dtls_records: 8,
    }
}
