//! Error type for [`crate::Session`].

use thiserror::Error;

/// Errors returned by [`crate::Session::open`].
#[non_exhaustive]
#[derive(Debug, Error, Clone, PartialEq, Eq)]
pub enum Error {
    /// The session URL uses a scheme that is not supported in BC-1.
    #[error("unsupported scheme: {scheme}")]
    #[non_exhaustive]
    UnsupportedScheme {
        /// The offending scheme.
        scheme: String,
    },
    /// The session URL could not be parsed.
    #[error("invalid url: {0}")]
    InvalidUrl(String),
    /// A UDP/RTP bind URL names a host rather than a literal IP address. A receive
    /// socket binds an address, and this session never resolves a name (only the
    /// host does, for a [`crate::Action::UdpConnect`] peer): use a literal IP in
    /// the URL.
    #[error("{scheme}://{host}: a datagram bind needs a literal IP address, not a host name")]
    #[non_exhaustive]
    DatagramHostNotIp {
        /// The URL scheme (`udp` or `rtp`).
        scheme: &'static str,
        /// The host name that is not an IP address.
        host: String,
    },
    /// The operation needs an adaptive-bitrate session (HLS or DASH): `select_variant` and
    /// `select_audio_rendition` act on a master playlist or an MPD's Representations, which
    /// TS-over-HTTP and RTSP sessions do not have.
    #[error("operation requires an HLS or DASH session")]
    NotHls,
    /// The variant index does not exist (or no master playlist was seen yet).
    #[error("no such variant: {0}")]
    NoSuchVariant(usize),
    /// The audio rendition index does not exist for the chosen variant (or no master playlist
    /// was seen yet).
    #[error("no such audio rendition")]
    NoSuchRendition,
    /// A custom header name is owned by the session and cannot be set by the caller.
    #[error("reserved header: {name}")]
    #[non_exhaustive]
    ReservedHeader {
        /// The offending header name.
        name: String,
    },
    /// The credentials cannot be sent as an HTTP header value (control characters in the token,
    /// user name or password).
    #[error("credentials contain characters that cannot be sent in a header")]
    InvalidCredentials,
    /// A custom header or initial cookie is not a valid HTTP field name or value.
    #[error("invalid header: {name}")]
    #[non_exhaustive]
    InvalidHeader {
        /// The offending header (or cookie) name.
        name: String,
    },
    /// A [`crate::Config`] field holds a value no session can run with.
    #[error("invalid config: {0}")]
    InvalidConfig(ConfigField),
    /// Every media section of `udp.sdp` that names a played codec is sent in an RTP mode the
    /// client does not read (RFC 7798 §7.1).
    #[error("no playable SDP media section: unsupported RTP mode ({0})")]
    UnsupportedRtpMode(transmux::UnsupportedRtpMode),
}

/// Which [`crate::Config`] field failed validation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum ConfigField {
    /// `backoff` is not a schedule the retry driver can run with.
    Backoff,
    /// `rtsp_limits` holds a zero bound.
    RtspLimits,
    /// `rtsp_version` settings hold a zero probe timeout.
    RtspProbeTimeout,
    /// `keep_lane_ceiling` is zero.
    KeepLaneCeiling,
    /// `wake_tick` is zero.
    WakeTick,
    /// `max_passes_per_instant` is zero.
    MaxPassesPerInstant,
    /// `client_identity` cannot be read as usable TLS material.
    ClientIdentity,
    /// `srt.entropy_seed` is not set (SRT encryption needs it).
    SrtEntropySeed,
    /// `srt.timeouts.handshake` is zero.
    SrtHandshakeTimeout,
    /// `srt.timeouts.read_idle` is zero.
    SrtReadIdleTimeout,
    /// `srt.encryption.passphrase` is empty.
    SrtPassphrase,
    /// `tracks_hold_max_input_bytes` is zero or below the quiet floor.
    TracksHoldMaxInputBytes,
    /// `tracks_hold_quiet_input_bytes` is zero.
    TracksHoldQuietInputBytes,
    /// `tracks_hold_settle` is zero.
    TracksHoldSettle,
    /// `udp.options.join` is set on a unicast bind.
    UdpJoin,
    /// `udp.options.join.interface` is unusable.
    UdpJoinInterface,
    /// `udp.options.join.source` is unusable.
    UdpJoinSource,
    /// `udp.options.join.group` is unusable.
    UdpJoinGroup,
    /// `udp.sdp` is supplied for a non-RTP bind.
    UdpSdp,
    /// `udp.reorder_packets` is zero or above the cap.
    UdpReorderPackets,
    /// `udp.reorder_bytes` is zero.
    UdpReorderBytes,
    /// `udp.reorder_wait` is zero.
    UdpReorderWait,
    /// `max_queued_events` is zero.
    MaxQueuedEvents,
    /// `max_queued_bytes` is zero.
    MaxQueuedBytes,
    /// The TS-over-HTTP `read_ahead` limit is empty or a bound is zero.
    ReadAhead,
    /// `max_recorded_buffer_inputs` is zero.
    MaxRecordedBufferInputs,
    /// `max_manifest_bytes` is zero.
    MaxManifestBytes,
    /// `max_segment_bytes` is zero.
    MaxSegmentBytes,
    /// `max_key_bytes` is zero.
    MaxKeyBytes,
    /// `request_timeout` is zero.
    RequestTimeout,
    /// `segment_timeout` is zero.
    SegmentTimeout,
    /// `segment_inactivity_timeout` is zero.
    SegmentInactivityTimeout,
    /// `hls_key_timeout` is zero.
    HlsKeyTimeout,
    /// `buffer` is not a controller config the buffer can run with.
    Buffer,
    /// `timeline_jump.backward` is zero.
    TimelineJumpBackward,
    /// `timeline_jump.forward_slack` is zero.
    TimelineJumpForwardSlack,
    /// `dash.utc_timeout` is zero.
    DashUtcTimeout,
    /// `dash.utc_wait` is zero.
    DashUtcWait,
    /// `dash.utc_max_rtt` is zero.
    DashUtcMaxRtt,
    /// `dash.utc_resync` is zero.
    DashUtcResync,
    /// `dash.early_retry` is zero.
    DashEarlyRetry,
    /// `dash.min_mpd_refresh` is zero.
    DashMinMpdRefresh,
    /// A `dash` field not separately named.
    Dash,
    /// A `ts_http` value [`crate::TsHttpConfigError`] names.
    TsHttp(crate::tshttp::TsHttpConfigError),
    /// `max_inflight_segments` is zero.
    MaxInflightSegments,
    /// `max_key_failures` is zero.
    MaxKeyFailures,
}

impl ConfigField {
    /// Stable, dot-separated label for the field.
    #[must_use]
    pub fn name(&self) -> &'static str {
        match self {
            Self::Backoff => "backoff",
            Self::RtspLimits => "rtsp_limits",
            Self::RtspProbeTimeout => "rtsp_version.probe_timeout",
            Self::KeepLaneCeiling => "keep_lane_ceiling",
            Self::WakeTick => "wake_tick",
            Self::MaxPassesPerInstant => "max_passes_per_instant",
            Self::ClientIdentity => "client_identity",
            Self::SrtEntropySeed => "srt.entropy_seed",
            Self::SrtHandshakeTimeout => "srt.timeouts.handshake",
            Self::SrtReadIdleTimeout => "srt.timeouts.read_idle",
            Self::SrtPassphrase => "srt.encryption.passphrase",
            Self::TracksHoldMaxInputBytes => "tracks_hold_max_input_bytes",
            Self::TracksHoldQuietInputBytes => "tracks_hold_quiet_input_bytes",
            Self::TracksHoldSettle => "tracks_hold_settle",
            Self::UdpJoin => "udp.options.join",
            Self::UdpJoinInterface => "udp.options.join.interface",
            Self::UdpJoinSource => "udp.options.join.source",
            Self::UdpJoinGroup => "udp.options.join.group",
            Self::UdpSdp => "udp.sdp",
            Self::UdpReorderPackets => "udp.reorder_packets",
            Self::UdpReorderBytes => "udp.reorder_bytes",
            Self::UdpReorderWait => "udp.reorder_wait",
            Self::MaxQueuedEvents => "max_queued_events",
            Self::MaxQueuedBytes => "max_queued_bytes",
            Self::ReadAhead => "read_ahead",
            Self::MaxRecordedBufferInputs => "max_recorded_buffer_inputs",
            Self::MaxManifestBytes => "max_manifest_bytes",
            Self::MaxSegmentBytes => "max_segment_bytes",
            Self::MaxKeyBytes => "max_key_bytes",
            Self::RequestTimeout => "request_timeout",
            Self::SegmentTimeout => "segment_timeout",
            Self::SegmentInactivityTimeout => "segment_inactivity_timeout",
            Self::HlsKeyTimeout => "hls_key_timeout",
            Self::Buffer => "buffer",
            Self::TimelineJumpBackward => "timeline_jump.backward",
            Self::TimelineJumpForwardSlack => "timeline_jump.forward_slack",
            Self::DashUtcTimeout => "dash.utc_timeout",
            Self::DashUtcWait => "dash.utc_wait",
            Self::DashUtcMaxRtt => "dash.utc_max_rtt",
            Self::DashUtcResync => "dash.utc_resync",
            Self::DashEarlyRetry => "dash.early_retry",
            Self::DashMinMpdRefresh => "dash.min_mpd_refresh",
            Self::Dash => "dash",
            Self::TsHttp(e) => e.name(),
            Self::MaxInflightSegments => "max_inflight_segments",
            Self::MaxKeyFailures => "max_key_failures",
        }
    }
}

broadcast_core::impl_spec_display!(ConfigField);

/// Why a connection ended, as the host reports it to
/// [`crate::Session::on_closed`].
///
/// Typed rather than a `String` so the reconnect policy and the host's metrics
/// can tell a TLS failure from a reset without matching on text. The session
/// itself does not branch on the kind (any error is a close); a host can.
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum TransportError {
    /// The peer or the network refused the connection (ECONNREFUSED, a proxy 502).
    #[error("refused")]
    Refused,
    /// The peer reset or aborted the connection mid-stream.
    #[error("reset")]
    Reset,
    /// A read or connect deadline expired.
    #[error("timed out")]
    TimedOut,
    /// Name resolution failed.
    #[error("dns: {host}")]
    #[non_exhaustive]
    Dns {
        /// The host name that did not resolve.
        host: String,
    },
    /// The TLS handshake or the TLS layer failed.
    #[error("tls: {reason}")]
    #[non_exhaustive]
    Tls {
        /// What the TLS stack reported.
        reason: String,
    },
    /// The peer closed cleanly, before the body or stream was complete.
    #[error("eof")]
    Eof,
    /// Anything the host cannot classify better, kept as its own description.
    #[error("other: {reason}")]
    #[non_exhaustive]
    Other {
        /// The host's description.
        reason: String,
    },
}

impl TransportError {
    /// Builds [`Self::Other`].
    #[must_use]
    pub fn other(reason: String) -> Self {
        Self::Other { reason }
    }

    /// Stable label, for a metric or a log field.
    #[must_use]
    pub fn name(&self) -> &'static str {
        match self {
            Self::Refused => "refused",
            Self::Reset => "reset",
            Self::TimedOut => "timed out",
            Self::Dns { .. } => "dns",
            Self::Tls { .. } => "tls",
            Self::Eof => "eof",
            Self::Other { .. } => "other",
        }
    }

    /// The host's description of the failure, when it carried one.
    #[must_use]
    pub fn reason(&self) -> Option<&str> {
        match self {
            Self::Dns { host } => Some(host),
            Self::Tls { reason } | Self::Other { reason } => Some(reason),
            Self::Refused | Self::Reset | Self::TimedOut | Self::Eof => None,
        }
    }
}

impl From<&str> for TransportError {
    fn from(reason: &str) -> Self {
        Self::Other {
            reason: reason.to_string(),
        }
    }
}

impl From<String> for TransportError {
    fn from(reason: String) -> Self {
        Self::Other { reason }
    }
}

#[cfg(test)]
mod tests {
    use super::TransportError;

    #[test]
    fn a_transport_error_carries_its_kind_without_text_matching() {
        // each kind is its own value, so a host branches on the variant
        assert_eq!(TransportError::Refused.name(), "refused");
        assert_eq!(TransportError::Reset.name(), "reset");
        assert_eq!(TransportError::TimedOut.name(), "timed out");
        assert_eq!(TransportError::Eof.name(), "eof");
        assert_eq!(
            TransportError::Dns {
                host: "cam.test".into()
            }
            .name(),
            "dns"
        );
        assert_ne!(
            TransportError::Tls {
                reason: "bad cert".into()
            },
            TransportError::Reset,
            "a TLS failure is not a reset"
        );
        // the display names the kind, and the reason only when there is one
        assert_eq!(TransportError::Reset.to_string(), "reset");
        assert_eq!(
            TransportError::Tls {
                reason: "bad cert".into()
            }
            .to_string(),
            "tls: bad cert"
        );
        assert_eq!(TransportError::Refused.reason(), None);
        assert_eq!(TransportError::Refused.to_string(), "refused");
        assert_eq!(TransportError::TimedOut.to_string(), "timed out");
        assert_eq!(TransportError::Eof.to_string(), "eof");
        assert_eq!(
            TransportError::Dns {
                host: "cam.test".into()
            }
            .to_string(),
            "dns: cam.test"
        );
        assert_eq!(
            TransportError::Other {
                reason: "boom".into()
            }
            .to_string(),
            "other: boom"
        );
        assert_eq!(
            TransportError::from("connection reset by peer"),
            TransportError::Other {
                reason: "connection reset by peer".into()
            }
        );
    }
}
