use core::time::Duration;

use broadcast_common::timeouts::Timeouts;
use rtsp_runtime::{ClientSession, RtspClientConfig, RtspLimits, RtspServerConfig};

pub fn limits() -> RtspLimits {
    RtspLimits {
        max_head_bytes: 64 * 1024,
        max_message_bytes: 2 * 1024 * 1024,
        max_inbound_bytes: 1024 * 1024,
        max_pending_requests: 64,
        max_session_warnings: 16,
        min_keepalive_interval: Duration::from_secs(1),
        max_pending_media_frames: 1024,
        max_drain_items: 64,
        max_auth_retries: 3,
        max_auth_challenges: 16,
    }
}

pub fn timeouts() -> Timeouts {
    Timeouts::new(
        Duration::from_secs(10),
        Duration::from_secs(10),
        Duration::from_secs(30),
        Duration::from_secs(10),
    )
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
