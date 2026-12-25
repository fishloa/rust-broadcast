use core::time::Duration;

use broadcast_net::timeouts::Timeouts;

use crate::limits::RtspLimits;

pub(crate) fn limits() -> RtspLimits {
    RtspLimits {
        max_head_bytes: 64 * 1024,
        max_message_bytes: 2 * 1024 * 1024,
        max_inbound_bytes: 1024 * 1024,
        max_sdp_bytes: 1024 * 1024,
        max_pending_requests: 64,
        max_session_warnings: 16,
        min_keepalive_interval: Duration::from_secs(1),
        max_pending_media_frames: 1024,
        max_drain_items: 64,
        max_auth_retries: 3,
        max_auth_challenges: 16,
    }
}

pub(crate) fn timeouts() -> Timeouts {
    Timeouts::for_profile(broadcast_core::Profile::Headend)
        .with_connect(Duration::from_secs(10))
        .with_handshake(Duration::from_secs(10))
        .with_read_idle(Duration::from_secs(30))
        .with_write(Duration::from_secs(10))
}

pub(crate) fn session() -> crate::client::ClientSession {
    crate::client::ClientSession::new(crate::config::RtspClientConfig::new(limits()))
        .expect("a session")
}

pub(crate) fn session_with(adjust: impl FnOnce(&mut RtspLimits)) -> crate::client::ClientSession {
    let mut limits = limits();
    adjust(&mut limits);
    crate::client::ClientSession::new(crate::config::RtspClientConfig::new(limits))
        .expect("a session")
}
