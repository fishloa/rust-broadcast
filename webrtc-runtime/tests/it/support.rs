#![cfg(feature = "media")]
use std::time::Instant;
use webrtc_runtime::media::{MAX_REMOTE_CANDIDATES, MediaTransportBounds};

pub fn bounds() -> MediaTransportBounds {
    MediaTransportBounds::for_profile(broadcast_core::Profile::Headend, Instant::now())
        .with_max_remote_candidates(MAX_REMOTE_CANDIDATES)
        .with_timer_floor(core::time::Duration::from_millis(1))
        .with_replay_window(1024)
        .with_max_consecutive_bad_dtls_records(8)
}
