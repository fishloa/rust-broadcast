//! The numbers these tests pass: the library supplies none.

use core::time::Duration;

use rtmp_runtime::amf0::Amf0Limits;
use rtmp_runtime::chunk::ChunkLimits;
use rtmp_runtime::client::{ClientLimits, RtmpClientConfig};
use rtmp_runtime::server::{RtmpServerConfig, ServerLimits};

pub const MAX_CHUNK_SIZE: u32 = 16 * 1024 * 1024;
pub const MAX_COMMAND_LEN: usize = 64 * 1024;
pub const MAX_AMF0_VALUES: usize = 4096;
pub const AMF0_LIMITS: Amf0Limits = Amf0Limits::for_profile(broadcast_core::Profile::Headend)
    .with_max_depth(32)
    .with_max_values(MAX_AMF0_VALUES);
pub const CHUNK_LIMITS: ChunkLimits = ChunkLimits::for_profile(broadcast_core::Profile::Headend)
    .with_max_chunk_size(MAX_CHUNK_SIZE)
    .with_max_message_len(8 * 1024 * 1024)
    .with_max_csids(64)
    .with_max_in_progress_bytes(16 * 1024 * 1024);
pub const SERVER_LIMITS: ServerLimits = ServerLimits::for_profile(broadcast_core::Profile::Headend)
    .with_chunk(CHUNK_LIMITS)
    .with_amf0(AMF0_LIMITS)
    .with_max_command_len(MAX_COMMAND_LEN)
    .with_max_failed_publish_attempts(3);

pub fn server_config() -> RtmpServerConfig {
    RtmpServerConfig::for_profile(broadcast_core::Profile::Headend)
        .with_limits(SERVER_LIMITS)
        .with_chunk_size(4096)
        .with_window_ack_size(2_500_000)
        .with_peer_bandwidth(2_500_000)
}

pub fn client_config() -> RtmpClientConfig {
    RtmpClientConfig::for_profile(broadcast_core::Profile::Headend)
        .with_limits(
            ClientLimits::for_profile(broadcast_core::Profile::Headend)
                .with_chunk(CHUNK_LIMITS)
                .with_amf0(AMF0_LIMITS),
        )
        .with_chunk_size(4096)
        .with_window_ack_size(2_500_000)
        .with_play_buffer(Duration::from_secs(3))
}
