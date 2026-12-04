//! Client numbers shared by this application's sources and outputs, taken from
//! `broadcast_core::Profile::Server` presets. Nothing here chooses a different
//! deployment class; a caller that needs one builds its own configuration.

use core::num::NonZeroUsize;
use core::time::Duration;

use broadcast_core::Profile;

/// The RTMP chunk size announced by an ingest or push session (§5.4.1).
pub const RTMP_CHUNK_SIZE: u32 = 4096;
/// Window Acknowledgement Size announced by an RTMP session (§5.4.4).
pub const RTMP_WINDOW_ACK_SIZE: u32 = 2_500_000;
/// Buffer length announced before `play` (§6.7 SetBufferLength).
pub const RTMP_PLAY_BUFFER: Duration = Duration::from_secs(3);
/// Most bytes the FLV demuxer scans behind a damaged tag header (1 MiB).
pub const RTMP_FLV_MAX_RESYNC_BYTES: NonZeroUsize =
    match NonZeroUsize::new(1 << 20) {
        Some(value) => value,
        None => NonZeroUsize::MIN,
    };

/// The RTMP AMF0 decode bounds (§5.3.1), the Server preset.
pub const RTMP_AMF0_LIMITS: rtmp_runtime::amf0::Amf0Limits =
    rtmp_runtime::amf0::Amf0Limits {
        max_depth: 32,
        max_values: 4096,
    };

/// LiveCC `MAXBW` of an SRT connection, 1 Gbit/s.
pub const SRT_MAX_BW_BYTES_PER_SEC: u64 = 125_000_000;

/// Fresh in-sequence packets per TSBPD drift-sampling window, the Server preset.
pub const SRT_DRIFT_SAMPLE_COUNT: u32 = 1000;

/// Every bounded channel of an SRT connection and listener at the Server preset:
/// 4096 inbound datagrams, 1024 unrouted, 1024 outbound, 4096 delivered, 64
/// pending accepts.
pub const SRT_CHANNELS: srt_runtime::io::ChannelCapacities =
    srt_runtime::io::ChannelCapacities {
        rx: match NonZeroUsize::new(4096) {
            Some(value) => value,
            None => NonZeroUsize::MIN,
        },
        unrouted: match NonZeroUsize::new(1024) {
            Some(value) => value,
            None => NonZeroUsize::MIN,
        },
        send: match NonZeroUsize::new(1024) {
            Some(value) => value,
            None => NonZeroUsize::MIN,
        },
        deliver: match NonZeroUsize::new(4096) {
            Some(value) => value,
            None => NonZeroUsize::MIN,
        },
        accept: match NonZeroUsize::new(64) {
            Some(value) => value,
            None => NonZeroUsize::MIN,
        },
    };

/// The SRT handshake this origin advertises, from the Server preset.
#[must_use]
pub fn srt_handshake_config() -> srt_runtime::HandshakeConfig {
    srt_runtime::HandshakeConfig::for_profile(Profile::Server)
}

/// The RTMP ingest session settings, from the Server preset.
#[must_use]
pub fn rtmp_server_session_config() -> rtmp_runtime::server::RtmpServerConfig {
    rtmp_runtime::server::RtmpServerConfig::new(
        rtmp_runtime::server::ServerLimits::for_profile(Profile::Server),
        RTMP_CHUNK_SIZE,
        RTMP_WINDOW_ACK_SIZE,
        RTMP_WINDOW_ACK_SIZE,
    )
}

/// The RTMP play session settings, from the Server preset.
#[must_use]
pub fn rtmp_client_session_config() -> rtmp_runtime::client::RtmpClientConfig {
    rtmp_runtime::client::RtmpClientConfig::new(
        rtmp_runtime::client::ClientLimits::for_profile(Profile::Server),
        RTMP_CHUNK_SIZE,
        RTMP_WINDOW_ACK_SIZE,
        RTMP_PLAY_BUFFER,
    )
}

/// The controller configuration this origin's client sessions use.
#[must_use]
pub fn controller_config() -> buffering_runtime::ControllerConfig {
    buffering_runtime::ControllerConfig::for_profile(Profile::Server)
}

/// The FLV demux bounds this origin uses for RTMP sources.
#[must_use]
pub fn flv_demux_limits() -> transmux::FlvDemuxLimits {
    transmux::FlvDemuxLimits::new(RTMP_AMF0_LIMITS, RTMP_FLV_MAX_RESYNC_BYTES)
}
