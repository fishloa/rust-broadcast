//! The numbers a [`crate::Config`] and its parts are built from. The library supplies none: the
//! host names every value as a literal of these plain groups, so a field added later breaks the
//! host until it states one.

use core::time::Duration;

use broadcast_net::backoff::BackoffSteps;
use broadcast_net::timeouts::Timeouts;
use transmux::{RtpStreamLimits, TsDemuxLimits};

/// Size, count and queue bounds of a session ([`crate::Config`]).
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct SessionLimits {
    /// See [`crate::Config::max_redirects`].
    pub max_redirects: u32,
    /// See [`crate::Config::max_manifest_bytes`].
    pub max_manifest_bytes: usize,
    /// See [`crate::Config::max_segment_bytes`].
    pub max_segment_bytes: usize,
    /// See [`crate::Config::max_key_bytes`].
    pub max_key_bytes: usize,
    /// See [`crate::Config::max_inflight_segments`].
    pub max_inflight_segments: usize,
    /// See [`crate::Config::max_queued_events`].
    pub max_queued_events: usize,
    /// See [`crate::Config::max_queued_bytes`].
    pub max_queued_bytes: usize,
    /// See [`crate::Config::max_recorded_buffer_inputs`].
    pub max_recorded_buffer_inputs: usize,
    /// See [`crate::Config::keep_lane_ceiling`].
    pub keep_lane_ceiling: usize,
    /// See [`crate::Config::max_reorder_ahead`].
    pub max_reorder_ahead: usize,
    /// See [`crate::Config::max_reported_notices`].
    pub max_reported_notices: usize,
    /// See [`crate::Config::max_sdp_tracks`].
    pub max_sdp_tracks: usize,
    /// See [`crate::Config::max_parked_prefixes`].
    pub max_parked_prefixes: usize,
    /// See [`crate::Config::parked_segments`].
    pub parked_segments: usize,
    /// See [`crate::Config::tracks_hold_max_input_bytes`].
    pub tracks_hold_max_input_bytes: usize,
    /// See [`crate::Config::tracks_hold_quiet_input_bytes`].
    pub tracks_hold_quiet_input_bytes: usize,
    /// See [`crate::Config::si_gate_capacity`].
    pub si_gate_capacity: core::num::NonZeroUsize,
}

/// Timeouts, waits and holds of a session ([`crate::Config`]).
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct SessionTimings {
    /// See [`crate::Config::request_timeout`].
    pub request_timeout: Duration,
    /// See [`crate::Config::segment_timeout`].
    pub segment_timeout: Duration,
    /// See [`crate::Config::segment_inactivity_timeout`].
    pub segment_inactivity_timeout: Duration,
    /// See [`crate::Config::hls_key_timeout`].
    pub hls_key_timeout: Duration,
    /// See [`crate::Config::wake_tick`].
    pub wake_tick: Duration,
    /// See [`crate::Config::track_silence_margin`].
    pub track_silence_margin: Duration,
    /// See [`crate::Config::start_pending_track_wait`].
    pub start_pending_track_wait: Duration,
    /// See [`crate::Config::start_pending_track_hard_cap`].
    pub start_pending_track_hard_cap: Duration,
    /// See [`crate::Config::tracks_hold`].
    pub tracks_hold: crate::TracksHold,
    /// See [`crate::Config::tracks_hold_settle`].
    pub tracks_hold_settle: Duration,
}

/// Retry and give-up bounds of a session ([`crate::Config`]).
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct RetryBounds {
    /// See [`crate::Config::backoff`].
    pub backoff: BackoffSteps,
    /// See [`crate::Config::healthy_connection`].
    pub healthy_connection: Duration,
    /// See [`crate::Config::max_key_failures`].
    pub max_key_failures: u32,
    /// See [`crate::Config::max_segment_failures`].
    pub max_segment_failures: u32,
    /// See [`crate::Config::max_unauthenticated_replays`].
    pub max_unauthenticated_replays: u32,
    /// See [`crate::Config::max_passes_per_instant`].
    pub max_passes_per_instant: u32,
}

/// The bounds of the protocol engines a session drives ([`crate::Config`]).
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct EngineBounds {
    /// See [`crate::Config::auth_limits`].
    pub auth_limits: broadcast_auth::AuthLimits,
    /// See [`crate::Config::hls_limits`].
    pub hls_limits: broadcast_hls::limits::Limits,
    /// See [`crate::Config::dash_limits`].
    pub dash_limits: broadcast_dash::limits::Limits,
    /// See [`crate::Config::hls_bounds`].
    pub hls_bounds: hls_runtime::client::ClientBounds,
    /// See [`crate::Config::isobmff_limits`].
    pub isobmff_limits: isobmff::Limits,
    /// See [`crate::Config::rtsp_limits`].
    pub rtsp_limits: rtsp_runtime::RtspLimits,
    /// See [`crate::Config::timeline_jump`].
    pub timeline_jump: Option<transmux::TimelineJumpConfig>,
    /// See [`crate::Config::rtmp_play`].
    pub rtmp_play: RtmpPlayBounds,
}

/// The numbers an RTMP play pull is built from ([`crate::Config::rtmp_play`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct RtmpPlayBounds {
    /// The chunk and AMF0 bounds the session holds the server to.
    pub limits: rtmp_runtime::client::ClientLimits,
    /// Outbound chunk size announced to the server (§5.4.1).
    pub chunk_size: u32,
    /// Window Acknowledgement Size announced to the server (§5.4.4).
    pub window_ack_size: u32,
    /// Playback buffer length announced before `play` (§6.7 SetBufferLength).
    pub play_buffer: Duration,
    /// The FLV demuxer's bounds: most bytes examined per feed looking for a
    /// tag chain behind a damaged header. Its AMF0 bound is always
    /// [`Self::limits`]' `amf0`, the one the session holds the server to.
    pub flv: transmux::FlvDemuxLimits,
}

/// The per-source parts of a [`crate::Config`], each built from its own groups.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct SourceTuning {
    /// See [`crate::Config::ts_http`].
    pub ts_http: crate::TsHttpConfig,
    /// See [`crate::Config::dash`].
    pub dash: dash_runtime::client::DashConfig,
    /// See [`crate::Config::smooth`].
    pub smooth: smooth_runtime::SmoothTuning,
    /// See [`crate::Config::udp`].
    pub udp: crate::udp::UdpConfig,
    /// See [`crate::Config::srt`].
    pub srt: crate::srt::SrtCallerConfig,
    /// See [`crate::Config::playout`].
    pub playout: crate::playout::PlayoutConfig,
}

/// Spans of [`crate::TsHttpConfig`].
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct TsHttpTimings {
    /// See [`crate::TsHttpConfig::start_timeout`].
    pub start_timeout: Duration,
    /// See [`crate::TsHttpConfig::stall_notice`].
    pub stall_notice: Duration,
    /// See [`crate::TsHttpConfig::stall_reconnect`].
    pub stall_reconnect: Duration,
    /// See [`crate::TsHttpConfig::min_reconnect_interval`].
    pub min_reconnect_interval: Duration,
    /// See [`crate::TsHttpConfig::max_retry_after`].
    pub max_retry_after: Duration,
    /// See [`crate::TsHttpConfig::stall_notice_repeat`].
    pub stall_notice_repeat: Duration,
    /// See [`crate::TsHttpConfig::read_ahead_slice`].
    pub read_ahead_slice: Duration,
    /// See [`crate::TsHttpConfig::min_span`].
    pub min_span: Duration,
}

/// Counts and bounds of [`crate::TsHttpConfig`].
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct TsHttpBounds {
    /// See [`crate::TsHttpConfig::backoff`].
    pub backoff: BackoffSteps,
    /// See [`crate::TsHttpConfig::healthy_connection`].
    pub healthy_connection: Duration,
    /// See [`crate::TsHttpConfig::ts_demux`].
    pub ts_demux: TsDemuxLimits,
    /// See [`crate::TsHttpConfig::rtp`].
    pub rtp: RtpStreamLimits,
    /// See [`crate::TsHttpConfig::rtp_align_held_samples`].
    pub rtp_align_held_samples: usize,
    /// See [`crate::TsHttpConfig::max_read_ahead_slices`].
    pub max_read_ahead_slices: usize,
    /// See [`crate::TsHttpConfig::stall_notice_growth`].
    pub stall_notice_growth: u32,
    /// See [`crate::TsHttpConfig::max_stall_notices_per_poll`].
    pub max_stall_notices_per_poll: u32,
    /// See [`crate::TsHttpConfig::max_reconnect_attempts`].
    pub max_reconnect_attempts: broadcast_net::backoff::RetryLimit,
    /// See [`crate::TsHttpConfig::max_refused_reason_bytes`].
    pub max_refused_reason_bytes: usize,
}

/// Leads of [`crate::PlayoutConfig`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PlayoutLeads {
    /// See [`crate::PlayoutConfig::vod_start_lead`].
    pub vod_start_lead: Duration,
    /// See [`crate::PlayoutConfig::live_start_lead`].
    pub live_start_lead: Duration,
    /// See [`crate::PlayoutConfig::pause_lead`].
    pub pause_lead: Duration,
}

/// Reorder bounds of [`crate::udp::UdpConfig`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct UdpReorderLimits {
    /// See [`crate::udp::UdpConfig::reorder_packets`].
    pub reorder_packets: usize,
    /// See [`crate::udp::UdpConfig::reorder_bytes`].
    pub reorder_bytes: usize,
    /// See [`crate::udp::UdpConfig::reorder_wait`].
    pub reorder_wait: Duration,
    /// See [`crate::udp::UdpConfig::source`].
    pub source: rtp_packet::SourceLimits,
}

impl UdpReorderLimits {
    /// The shared RTP reception bounds of `rtp_packet::IngestLimits` for `profile`.
    #[must_use]
    pub const fn from_limits(limits: rtp_packet::IngestLimits) -> Self {
        Self {
            reorder_packets: limits.reorder_packets,
            reorder_bytes: limits.reorder_bytes,
            reorder_wait: limits.reorder_wait,
            source: limits.source,
        }
    }

    /// The same four bounds as the shared RTP reception limits, for the profile `self` was
    /// built for.
    #[must_use]
    pub const fn into_limits(self, profile: broadcast_core::Profile) -> rtp_packet::IngestLimits {
        rtp_packet::IngestLimits::for_profile(profile)
            .with_reorder_packets(self.reorder_packets)
            .with_reorder_bytes(self.reorder_bytes)
            .with_reorder_wait(self.reorder_wait)
            .with_source(self.source)
    }
}

/// Timers of [`crate::srt::SrtCallerConfig`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct SrtTimings {
    /// See [`crate::srt::SrtCallerConfig::latency`].
    pub latency: Duration,
    /// See [`crate::srt::SrtCallerConfig::timeouts`].
    pub timeouts: Timeouts,
    /// See [`crate::srt::SrtCallerConfig::cadence`].
    pub cadence: srt_runtime::link::LinkCadence,
    /// See [`crate::srt::SrtCallerConfig::mtu`].
    pub mtu: u32,
    /// See [`crate::srt::SrtCallerConfig::max_flow_window_size`].
    pub max_flow_window_size: u32,
    /// See [`crate::srt::SrtCallerConfig::handshake_retransmit_after`].
    pub handshake_retransmit_after: Duration,
    /// See [`crate::srt::SrtCallerConfig::handshake_max_retries`].
    pub handshake_max_retries: u32,
    /// See [`crate::srt::SrtCallerConfig::arq`].
    pub arq: srt_runtime::arq::ArqBounds,
    /// See [`crate::srt::SrtCallerConfig::drift_window`].
    pub drift_window: core::num::NonZeroU32,
}
