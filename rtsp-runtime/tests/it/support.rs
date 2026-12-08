use core::time::Duration;

use broadcast_net::timeouts::Timeouts;
use rtsp_runtime::{ClientSession, RtspClientConfig, RtspLimits, RtspServerConfig};

pub fn limits() -> RtspLimits {
    RtspLimits::for_profile(broadcast_core::Profile::Headend)
        .with_max_head_bytes(64 * 1024)
        .with_max_message_bytes(2 * 1024 * 1024)
        .with_max_inbound_bytes(1024 * 1024)
        .with_max_pending_requests(64)
        .with_max_session_warnings(16)
        .with_min_keepalive_interval(Duration::from_secs(1))
        .with_max_pending_media_frames(1024)
        .with_max_drain_items(64)
        .with_max_auth_retries(3)
        .with_max_auth_challenges(16)
}

pub fn timeouts() -> Timeouts {
    Timeouts::for_profile(broadcast_core::Profile::Headend)
        .with_connect(Duration::from_secs(10))
        .with_handshake(Duration::from_secs(10))
        .with_read_idle(Duration::from_secs(30))
        .with_write(Duration::from_secs(10))
}

pub fn client_config() -> RtspClientConfig {
    RtspClientConfig::new(limits())
}

pub fn session() -> ClientSession {
    ClientSession::new(client_config()).expect("a session")
}

pub fn server_config() -> RtspServerConfig {
    RtspServerConfig::new(limits(), timeouts())
}

#[cfg(feature = "tokio")]
pub fn io_config() -> rtsp_runtime::RtspClientIoConfig {
    rtsp_runtime::RtspClientIoConfig::new(session(), timeouts())
}
