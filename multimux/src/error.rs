//! Error type for multimux.
//!
//! Field-carrying [`thiserror`] variants (workspace convention — see
//! `rtsp-runtime/src/error.rs`) so callers can match on failure *kind*
//! instead of parsing a string. **No variant ever carries a credential** —
//! call sites that build these from a `rtsp://user:pass@host/...` URL must
//! redact it first (this crate's internal `redact_url` helper, or
//! [`crate::source::rtsp`]'s userinfo-stripping) before it reaches an error
//! message, since these render into logs (`tracing`), `Display`, and process
//! exit output.

use std::path::PathBuf;
use thiserror::Error;

/// Errors from configuration, RTSP ingest, segmentation, or the HTTP origin.
#[derive(Debug, Error)]
#[non_exhaustive]
pub enum MultimuxError {
    /// The config file could not be read from disk.
    #[error("failed to read config file {path:?}: {source}")]
    #[non_exhaustive]
    ConfigRead {
        /// The config file path that failed to read.
        path: PathBuf,
        /// The underlying I/O error.
        #[source]
        source: std::io::Error,
    },

    /// The config file's bytes could not be parsed as JSON.
    #[error("failed to parse config file {path:?}: {reason}")]
    #[non_exhaustive]
    ConfigParse {
        /// The config file path that failed to parse.
        path: PathBuf,
        /// The parse failure (e.g. the `serde_json::Error` message).
        reason: String,
    },

    /// A parsed config (or CLI-built config) failed semantic validation.
    #[error("invalid config field {field:?}: {reason}")]
    #[non_exhaustive]
    ConfigInvalid {
        /// The offending field.
        field: ConfigField,
        /// Why it's invalid.
        reason: String,
    },

    /// Transport-level connect failure: DNS, TCP connect, or TLS handshake.
    #[error("connect failed: {reason}")]
    #[non_exhaustive]
    Connect {
        /// What went wrong. Never includes URL userinfo.
        reason: String,
    },

    /// An RTSP/HTTP protocol exchange failed (e.g. DESCRIBE/SETUP/PLAY returned a
    /// non-2xx status, or the server's response was unusable).
    #[error("{phase} failed: {kind}")]
    #[non_exhaustive]
    Protocol {
        /// Which phase failed.
        phase: Phase,
        /// Why it failed.
        kind: ProtocolFailure,
    },

    /// The DESCRIBE SDP body could not be parsed, or described media this
    /// crate doesn't support.
    #[error("SDP error: {0}")]
    Sdp(
        /// Why the SDP was rejected.
        #[source]
        SdpError,
    ),

    /// Credential extraction/decoding failed, or the source rejected the
    /// configured credentials (e.g. a `401` that persisted after the
    /// engine's own challenge/response retry).
    #[error("authentication error: {0}")]
    Auth(
        /// Why authentication failed. Never includes the raw credential.
        #[source]
        broadcast_auth::Error,
    ),

    /// An ingest FLV tag stream (the `rtmp::RtmpRoute` publisher's media)
    /// failed to demux; the `transmux::FlvError` is kept as the source.
    #[error("rtmp/flv: {0}")]
    Flv(#[from] transmux::FlvError),

    /// A `transmux` error: RTP depayloading on the WHIP ingest path, or a
    /// downstream segmentation/mux failure.
    #[error("transmux: {0}")]
    Transmux(#[from] transmux::Error),

    /// An `hls_runtime::client::HlsClient` (`source::hls_pull`, plan
    /// step 5a round 3) rejected a fed playlist/resource — malformed
    /// playlist text, a demux failure, or a resource delivered for an id it
    /// never requested (a driver bug).
    #[error("hls-pull client: {0}")]
    LlHls(#[from] hls_runtime::client::Error),

    /// A `broadcast_client::Session` reported an error that retrying cannot fix (undecryptable
    /// or unsupported content, a bad key) or that ended the session.
    #[error("{what}: {kind:?}")]
    #[non_exhaustive]
    Session {
        /// Which source reported it.
        what: &'static str,
        /// The session's own classification.
        kind: broadcast_client::ErrorKind,
    },

    /// An I/O error (socket, bind) not already covered by [`Self::Connect`]
    /// or [`Self::ConfigRead`].
    #[error("io: {0}")]
    Io(#[from] std::io::Error),

    /// A Smooth-pull source (issue #759) declared or exhibited PlayReady/
    /// PIFF sample encryption, which this crate does not decrypt — see
    /// `crate::source::smooth_pull`'s module doc for the detection
    /// heuristics (a manifest `<Protection>` element, or a fragment
    /// carrying CENC/PIFF sample-encryption boxes) and rationale. Returned
    /// instead of silently demuxing garbage (encrypted) sample bytes into
    /// the pipeline.
    #[error("{reason}")]
    #[non_exhaustive]
    Encrypted {
        /// Names the specific limitation/signal that triggered this error.
        reason: String,
    },

    /// A config's `Custom { type_tag, .. }` variant (`InputSpec`/
    /// `OutputKind`/`OutputAuthSpec`, issue #663 external scheme plugin
    /// registry) named a `type_tag` with no matching factory registered in
    /// the [`crate::registry::SchemeRegistry`] passed to
    /// [`crate::Server`] (or in the empty registry
    /// [`crate::Server`] uses).
    #[error("unknown {kind} scheme {tag:?} — no factory registered")]
    #[non_exhaustive]
    UnknownScheme {
        /// Which registry this was: `"input"`, `"output"`, or `"auth"`.
        kind: &'static str,
        /// The unresolved `type_tag`.
        tag: String,
    },

    /// An `InputSpec::File` route's ingest (issue #748 WP5) failed to read,
    /// probe, or demux its media file — surfaced through the route's
    /// supervisor so the route retries rather than dying silently.
    #[error("file route ingest failed: {0}")]
    FileRoute(
        /// The underlying file-reader error (probe / demux / playout).
        #[from]
        media_plane::file_source::FileReaderError,
    ),

    /// A file route's media file could not be read from disk (missing,
    /// permissions, I/O).
    #[error("failed to read file {path:?}: {source}")]
    #[non_exhaustive]
    FileRead {
        /// The path that failed to read.
        path: PathBuf,
        /// The underlying I/O error.
        #[source]
        source: std::io::Error,
    },

    /// A file route's trunk had already given up its writer: a `Trunk` has
    /// exactly one sample/event writer, so a second file reader over one
    /// `Arc<Trunk>` cannot publish.
    #[error("the configured trunk's writer is already claimed")]
    FileWriterUnavailable,

    /// A file route's path is not a regular file: a character device, FIFO,
    /// socket or directory cannot be played as a bounded media file.
    #[error("path {path:?} is not a regular file (kind: {kind})")]
    #[non_exhaustive]
    FileNotRegular {
        /// The path that is not a regular file.
        path: PathBuf,
        /// The file-type label the metadata reported.
        kind: &'static str,
    },

    /// A file route's file was a different container when the reader
    /// re-probed it for the next pass: one streaming session drives one
    /// demuxer for its whole run.
    #[error("file {path:?} changed container between passes")]
    #[non_exhaustive]
    FileChangedContainer {
        /// The path whose container changed.
        path: PathBuf,
    },

    /// A file reader's run was cancelled (its spawned reader was dropped)
    /// before it finished.
    #[error("file reader cancelled")]
    FileReaderCancelled,

    /// An output cannot carry a codec the ingested program delivered, so the
    /// output was failed instead of emitting an invalid stream (Apple HLS
    /// Authoring Spec 1.5 requires fMP4 for HEVC, so an HEVC program needs an
    /// LL-HLS or CMAF HLS route; AV1 has no MPEG-TS carriage here
    /// (`private/specs-verified/hls/apple/hls-authoring-spec.md`, section 1.5)).
    /// Known only once the program's tracks arrive.
    #[error("{output} output cannot carry {codec}: {reason}")]
    #[non_exhaustive]
    UnsupportedCodec {
        /// The output kind that rejected the program (`"ts_hls"`).
        output: &'static str,
        /// The offending codec (`"HEVC"`, `"AV1"`).
        codec: &'static str,
        /// Why the output cannot carry it.
        reason: &'static str,
    },

    /// The runtime admin API's `POST /admin/routes`
    /// (`crate::origin::admin::RouteRegistry::add_route`) named a route
    /// already present in the registry — mapped to `409 Conflict`. The
    /// existing route is left completely untouched; adding a route never
    /// implicitly replaces one already live.
    #[error("route {name:?} already exists")]
    #[non_exhaustive]
    RouteExists {
        /// The duplicate route name.
        name: String,
    },

    /// The runtime admin API's `GET`/`DELETE /admin/routes/{name}`
    /// (`crate::origin::admin::RouteRegistry`) named a route not present in
    /// the registry — mapped to `404 Not Found`.
    #[error("route {name:?} not found")]
    #[non_exhaustive]
    RouteNotFound {
        /// The unknown route name.
        name: String,
    },
    /// An [`crate::output::OutputKind`] that has no [`crate::output::Output`]
    /// trait object (push outputs, WHEP, or a `Custom` needing a registry).
    #[error("{kind} output cannot be built into an Output trait object")]
    #[non_exhaustive]
    OutputNotBuildable {
        /// The output kind's name.
        kind: String,
    },
    /// A route's DVR archive scan did not run to completion (runtime
    /// shutdown, or the scan panicked), so its segment numbering cannot
    /// continue above what the archive already holds.
    #[error("archive scan: {reason}")]
    #[non_exhaustive]
    ArchiveScan {
        /// Why the scan task ended.
        reason: String,
    },
    /// A route's DVR archive root exists but could not be listed, so the
    /// sequence floors of its program archives are unknown.
    #[error("archive root {root} cannot be listed: {source}")]
    #[non_exhaustive]
    ArchiveList {
        /// The archive root.
        root: String,
        /// Why the listing failed.
        #[source]
        source: std::io::Error,
    },
    /// A program archive, or one of its period playlists, exists but could
    /// not be read, so its sequence floor is unknown.
    #[error("archive {archive} cannot be read: {source}")]
    #[non_exhaustive]
    ArchiveRead {
        /// The program archive's directory name.
        archive: String,
        /// Why the read failed.
        #[source]
        source: dvr_runtime::read::ReadError,
    },
}

impl MultimuxError {
    /// Builds [`Self::ConfigInvalid`].
    #[must_use]
    pub fn config_invalid(field: ConfigField, reason: impl Into<String>) -> Self {
        Self::ConfigInvalid {
            field,
            reason: reason.into(),
        }
    }

    /// Builds [`Self::UnknownScheme`].
    #[must_use]
    pub fn unknown_scheme(kind: &'static str, tag: String) -> Self {
        Self::UnknownScheme { kind, tag }
    }
}

/// Which config field failed validation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum ConfigField {
    /// The config field `admin.bind` failed validation.
    AdminBind,
    /// The config field `admin.allowed_roots` failed validation.
    AdminAllowedRoots,
    /// The config field `admin.reload` failed validation.
    AdminReload,
    /// The config field `audio_profiles` failed validation.
    AudioProfiles,
    /// The config field `audio_rendition_sources` failed validation.
    AudioRenditionSources,
    /// The config field `audio_renditions` failed validation.
    AudioRenditions,
    /// The config field `archive_root` failed validation.
    ArchiveRoot,
    /// The config field `closed_caption_overrides` failed validation.
    ClosedCaptionOverrides,
    /// The config field `concurrency_queue_timeout_secs` failed validation.
    ConcurrencyQueueTimeoutSecs,
    /// The config field `idle_write_timeout_secs` failed validation.
    IdleWriteTimeoutSecs,
    /// The config field `h2_idle_timeout_secs` failed validation.
    H2IdleTimeoutSecs,
    /// The config field `max_concurrent_requests_per_ip` failed validation.
    MaxConcurrentRequestsPerIp,
    /// The config field `signalling_read_timeout_secs` failed validation.
    SignallingReadTimeoutSecs,
    /// The config field `signalling_establish_timeout_secs` failed validation.
    SignallingEstablishTimeoutSecs,
    /// The config field `dvr` failed validation.
    Dvr,
    /// The config field `healthy_connection_secs` failed validation.
    HealthyConnectionSecs,
    /// The config field `blocking_wait_timeout_secs` failed validation.
    BlockingWaitTimeoutSecs,
    /// The config field `damage_log_interval_secs` failed validation.
    DamageLogIntervalSecs,
    /// The config field `ingest_connect_timeout_secs` failed validation.
    IngestConnectTimeoutSecs,
    /// The config field `ingest_read_timeout_secs` failed validation.
    IngestReadTimeoutSecs,
    /// The config field `max_blocking_reloads_per_route` failed validation.
    MaxBlockingReloadsPerRoute,
    /// The config field `max_concurrent_requests` failed validation.
    MaxConcurrentRequests,
    /// The config field `max_concurrent_warms_per_route` failed validation.
    MaxConcurrentWarmsPerRoute,
    /// The config field `max_request_body_bytes` failed validation.
    MaxRequestBodyBytes,
    /// The config field `output_auth.forwarded_for_header` failed validation.
    OutputAuthForwardedForHeader,
    /// The config field `output_auth.keys` failed validation.
    OutputAuthKeys,
    /// The config field `output_auth.keys[].kid` failed validation.
    OutputAuthKeysKid,
    /// The config field `output_auth.keys[].secret` failed validation.
    OutputAuthKeysSecret,
    /// The config field `output_auth.token` failed validation.
    OutputAuthToken,
    /// The config field `output_auth.trusted_proxies` failed validation.
    OutputAuthTrustedProxies,
    /// The config field `output_auth.user_header` failed validation.
    OutputAuthUserHeader,
    /// The config field `output_auth.username` failed validation.
    OutputAuthUsername,
    /// The config field `reconnect_first_wait_secs` failed validation.
    ReconnectFirstWaitSecs,
    /// The config field `reconnect_growth` failed validation.
    ReconnectGrowth,
    /// The config field `reconnect_max_wait_secs` failed validation.
    ReconnectMaxWaitSecs,
    /// The config field `outputs` failed validation.
    Outputs,
    /// The config field `part_target` failed validation.
    PartTarget,
    /// The config field `period_duration_secs` failed validation.
    PeriodDurationSecs,
    /// The config field `playlist_name` failed validation.
    PlaylistName,
    /// The config field `request_timeout_secs` failed validation.
    RequestTimeoutSecs,
    /// The config field `retention` failed validation.
    Retention,
    /// The config field `route_name` failed validation.
    RouteName,
    /// The config field `rtsp` failed validation.
    Rtsp,
    /// The config field `routes` failed validation.
    Routes,
    /// The config field `routes.declared_bandwidth_bps` failed validation.
    RoutesDeclaredBandwidthBps,
    /// The config field `routes.dvr` failed validation.
    RoutesDvr,
    /// The config field `routes.input` failed validation.
    RoutesInput,
    /// The config field `routes.input.addr` failed validation.
    RoutesInputAddr,
    /// The config field `routes.input.auth.bearer_token` failed validation.
    RoutesInputAuthBearerToken,
    /// The config field `routes.input.auth.username` failed validation.
    RoutesInputAuthUsername,
    /// The config field `routes.input.body_timeout_secs` failed validation.
    RoutesInputBodyTimeoutSecs,
    /// The config field `routes.input.listen` failed validation.
    RoutesInputListen,
    /// The config field `routes.input.max_object_bytes` failed validation.
    RoutesInputMaxObjectBytes,
    /// The config field `routes.input.max_in_flight_bytes` failed validation.
    RoutesInputMaxInFlightBytes,
    /// The config field `routes.input.max_stored_objects` failed validation.
    RoutesInputMaxStoredObjects,
    /// The config field `routes.input.max_stored_bytes` failed validation.
    RoutesInputMaxStoredBytes,
    /// The config field `routes.input.multicast_group` failed validation.
    RoutesInputMulticastGroup,
    /// The config field `routes.input.multicast_interface` failed validation.
    RoutesInputMulticastInterface,
    /// The config field `routes.input.path` failed validation.
    RoutesInputPath,
    /// The config field `routes.input.publishing_point` failed validation.
    RoutesInputPublishingPoint,
    /// The config field `routes.input.recv_buffer_bytes` failed validation.
    RoutesInputRecvBufferBytes,
    /// The config field `routes.input.remote` failed validation.
    RoutesInputRemote,
    /// The config field `routes.input.sdp` failed validation.
    RoutesInputSdp,
    /// The config field `routes.input.url` failed validation.
    RoutesInputUrl,
    /// The config field `routes.name` failed validation.
    RoutesName,
    /// The config field `routes.outputs` failed validation.
    RoutesOutputs,
    /// The config field `routes.outputs[].format` failed validation.
    RoutesOutputsFormat,
    /// The config field `routes.outputs[].recv_buffer_bytes` failed validation.
    RoutesOutputsRecvBufferBytes,
    /// The config field `routes.outputs[].reconnect.backoff.cap` failed validation.
    RoutesOutputsReconnectBackoffCap,
    /// The config field `routes.outputs[].reconnect.backoff.steps` failed validation.
    RoutesOutputsReconnectBackoffSteps,
    /// The config field `routes.outputs[].url` failed validation.
    RoutesOutputsUrl,
    /// The config field `routes.outputs[].datagram_packets` failed validation.
    RoutesOutputsDatagramPackets,
    /// The config field `routes.outputs[].send_ttl` failed validation.
    RoutesOutputsSendTtl,
    /// The config field `routes.outputs[].send_interface` failed validation.
    RoutesOutputsSendInterface,
    /// The config field `routes.outputs[].pacer` failed validation.
    RoutesOutputsPacer,
    /// The config field `routes.outputs[].client_certificate` failed validation.
    RoutesOutputsClientCertificate,
    /// The config field `routes.outputs[].delete_after_secs` failed validation.
    RoutesOutputsDeleteAfterSecs,
    /// The config field `routes.outputs[].playlist_name` failed validation.
    RoutesOutputsPlaylistName,
    /// The config field `target_duration_secs` failed validation.
    TargetDurationSecs,
    /// The config field `whep_media_sockets_per_ip` failed validation.
    WhepMediaSocketsPerIp,
    /// The config field `window_segments` failed validation.
    WindowSegments,
    /// The config field `routes.input.ca_certificate_pem_file` failed validation.
    RoutesInputCaCertificatePemFile,
    /// The config field `routes.input.client_certificate` failed validation.
    RoutesInputClientCertificate,
    /// The config field `routes.outputs[].ca_certificate_pem_file` failed validation.
    RoutesOutputsCaCertificatePemFile,
    /// The config field `routes.input.passphrase` failed validation.
    RoutesInputPassphrase,
    /// The config field `routes.input.pbkeylen` failed validation.
    RoutesInputPbkeylen,
    /// The config field `routes.outputs[].passphrase` failed validation.
    RoutesOutputsPassphrase,
    /// The config field `routes.outputs[].pbkeylen` failed validation.
    RoutesOutputsPbkeylen,
}

impl ConfigField {
    /// Stable, dotted field path for the field.
    #[must_use]
    pub fn name(&self) -> &'static str {
        match self {
            Self::AdminBind => "admin.bind",
            Self::AdminAllowedRoots => "admin.allowed_roots",
            Self::AdminReload => "admin.reload",
            Self::AudioProfiles => "audio_profiles",
            Self::AudioRenditionSources => "audio_rendition_sources",
            Self::AudioRenditions => "audio_renditions",
            Self::ArchiveRoot => "archive_root",
            Self::ClosedCaptionOverrides => "closed_caption_overrides",
            Self::ConcurrencyQueueTimeoutSecs => "concurrency_queue_timeout_secs",
            Self::IdleWriteTimeoutSecs => "idle_write_timeout_secs",
            Self::H2IdleTimeoutSecs => "h2_idle_timeout_secs",
            Self::MaxConcurrentRequestsPerIp => "max_concurrent_requests_per_ip",
            Self::SignallingReadTimeoutSecs => "signalling_read_timeout_secs",
            Self::SignallingEstablishTimeoutSecs => "signalling_establish_timeout_secs",
            Self::Dvr => "dvr",
            Self::HealthyConnectionSecs => "healthy_connection_secs",
            Self::BlockingWaitTimeoutSecs => "blocking_wait_timeout_secs",
            Self::DamageLogIntervalSecs => "damage_log_interval_secs",
            Self::IngestConnectTimeoutSecs => "ingest_connect_timeout_secs",
            Self::IngestReadTimeoutSecs => "ingest_read_timeout_secs",
            Self::MaxBlockingReloadsPerRoute => "max_blocking_reloads_per_route",
            Self::MaxConcurrentRequests => "max_concurrent_requests",
            Self::MaxConcurrentWarmsPerRoute => "max_concurrent_warms_per_route",
            Self::MaxRequestBodyBytes => "max_request_body_bytes",
            Self::OutputAuthForwardedForHeader => "output_auth.forwarded_for_header",
            Self::OutputAuthKeys => "output_auth.keys",
            Self::OutputAuthKeysKid => "output_auth.keys[].kid",
            Self::OutputAuthKeysSecret => "output_auth.keys[].secret",
            Self::OutputAuthToken => "output_auth.token",
            Self::OutputAuthTrustedProxies => "output_auth.trusted_proxies",
            Self::OutputAuthUserHeader => "output_auth.user_header",
            Self::OutputAuthUsername => "output_auth.username",
            Self::ReconnectFirstWaitSecs => "reconnect_first_wait_secs",
            Self::ReconnectGrowth => "reconnect_growth",
            Self::ReconnectMaxWaitSecs => "reconnect_max_wait_secs",
            Self::Outputs => "outputs",
            Self::PartTarget => "part_target",
            Self::PeriodDurationSecs => "period_duration_secs",
            Self::PlaylistName => "playlist_name",
            Self::RequestTimeoutSecs => "request_timeout_secs",
            Self::Retention => "retention",
            Self::RouteName => "route_name",
            Self::Rtsp => "rtsp",
            Self::Routes => "routes",
            Self::RoutesDeclaredBandwidthBps => "routes.declared_bandwidth_bps",
            Self::RoutesDvr => "routes.dvr",
            Self::RoutesInput => "routes.input",
            Self::RoutesInputAddr => "routes.input.addr",
            Self::RoutesInputAuthBearerToken => "routes.input.auth.bearer_token",
            Self::RoutesInputAuthUsername => "routes.input.auth.username",
            Self::RoutesInputBodyTimeoutSecs => "routes.input.body_timeout_secs",
            Self::RoutesInputListen => "routes.input.listen",
            Self::RoutesInputMaxObjectBytes => "routes.input.max_object_bytes",
            Self::RoutesInputMaxInFlightBytes => "routes.input.max_in_flight_bytes",
            Self::RoutesInputMaxStoredObjects => "routes.input.max_stored_objects",
            Self::RoutesInputMaxStoredBytes => "routes.input.max_stored_bytes",
            Self::RoutesInputMulticastGroup => "routes.input.multicast_group",
            Self::RoutesInputMulticastInterface => "routes.input.multicast_interface",
            Self::RoutesInputPath => "routes.input.path",
            Self::RoutesInputPublishingPoint => "routes.input.publishing_point",
            Self::RoutesInputRecvBufferBytes => "routes.input.recv_buffer_bytes",
            Self::RoutesInputRemote => "routes.input.remote",
            Self::RoutesInputSdp => "routes.input.sdp",
            Self::RoutesInputUrl => "routes.input.url",
            Self::RoutesName => "routes.name",
            Self::RoutesOutputs => "routes.outputs",
            Self::RoutesOutputsFormat => "routes.outputs[].format",
            Self::RoutesOutputsRecvBufferBytes => "routes.outputs[].recv_buffer_bytes",
            Self::RoutesOutputsReconnectBackoffCap => "routes.outputs[].reconnect.backoff.cap",
            Self::RoutesOutputsReconnectBackoffSteps => "routes.outputs[].reconnect.backoff.steps",
            Self::RoutesOutputsUrl => "routes.outputs[].url",
            Self::RoutesOutputsDatagramPackets => "routes.outputs[].datagram_packets",
            Self::RoutesOutputsSendTtl => "routes.outputs[].send_ttl",
            Self::RoutesOutputsSendInterface => "routes.outputs[].send_interface",
            Self::RoutesOutputsPacer => "routes.outputs[].pacer",
            Self::RoutesOutputsClientCertificate => "routes.outputs[].client_certificate",
            Self::RoutesOutputsDeleteAfterSecs => "routes.outputs[].delete_after_secs",
            Self::RoutesOutputsPlaylistName => "routes.outputs[].playlist_name",
            Self::TargetDurationSecs => "target_duration_secs",
            Self::WhepMediaSocketsPerIp => "whep_media_sockets_per_ip",
            Self::WindowSegments => "window_segments",
            Self::RoutesInputCaCertificatePemFile => "routes.input.ca_certificate_pem_file",
            Self::RoutesInputClientCertificate => "routes.input.client_certificate",
            Self::RoutesOutputsCaCertificatePemFile => "routes.outputs[].ca_certificate_pem_file",
            Self::RoutesInputPassphrase => "routes.input.passphrase",
            Self::RoutesInputPbkeylen => "routes.input.pbkeylen",
            Self::RoutesOutputsPassphrase => "routes.outputs[].passphrase",
            Self::RoutesOutputsPbkeylen => "routes.outputs[].pbkeylen",
        }
    }
}

broadcast_core::impl_spec_display!(ConfigField);

/// Which phase of an ingest/protocol exchange failed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Phase {
    /// RTSP DESCRIBE.
    Describe,
    /// RTSP SETUP.
    Setup,
    /// RTSP PLAY.
    Play,
    /// Receiving media bytes.
    Recv,
    /// Any other phase (carries its label).
    Other(&'static str),
}

impl Phase {
    /// The wire/label string for this phase.
    pub fn name(&self) -> &'static str {
        match self {
            Phase::Describe => "DESCRIBE",
            Phase::Setup => "SETUP",
            Phase::Play => "PLAY",
            Phase::Recv => "recv",
            Phase::Other(s) => s,
        }
    }
}

broadcast_core::impl_spec_display!(Phase);

/// Why a [`MultimuxError::Protocol`] failed.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum ProtocolFailure {
    /// A non-success HTTP/RTSP status code.
    #[error("non-success status {0}")]
    Status(http::StatusCode),
    /// No data arrived within the configured read timeout.
    #[error("no data within {0:?}")]
    RecvTimeout(std::time::Duration),
    /// An RTSP runtime error.
    #[error(transparent)]
    Rtsp(#[from] rtsp_runtime::Error),
    /// An RTMP runtime error.
    #[error(transparent)]
    Rtmp(#[from] rtmp_runtime::RtmpError),
    /// Any other protocol failure, carrying its description.
    #[error("{reason}")]
    Other {
        /// The failure description.
        reason: String,
    },
}

/// Error carrying an SDP rejection reason.
#[derive(Debug, thiserror::Error)]
#[error("{0}")]
pub struct SdpError(String);

impl SdpError {
    /// Build an error carrying an SDP rejection reason.
    #[must_use]
    pub fn new(reason: String) -> Self {
        Self(reason)
    }

    /// The rejection reason.
    #[must_use]
    pub fn get(&self) -> &str {
        &self.0
    }
}

impl From<String> for SdpError {
    fn from(s: String) -> Self {
        Self::new(s)
    }
}

impl From<&str> for SdpError {
    fn from(s: &str) -> Self {
        Self::new(s.to_string())
    }
}

/// multimux result alias.
pub type Result<T> = core::result::Result<T, MultimuxError>;

/// `error` and each of its causes that its text does not already carry, for a log line.
pub(crate) fn with_causes(error: &dyn std::error::Error) -> String {
    let mut text = error.to_string();
    let mut cause = error.source();
    while let Some(error) = cause {
        let next = error.to_string();
        if !text.contains(&next) {
            text.push_str(": ");
            text.push_str(&next);
        }
        cause = error.source();
    }
    text
}

#[cfg(all(test, feature = "whip", feature = "whep"))]
mod phase_tests {
    use super::*;

    #[test]
    fn sdp_error_accessor_and_conversions() {
        assert_eq!(SdpError::new("rejected".into()).get(), "rejected");
        assert_eq!(SdpError::from("rejected").get(), "rejected");
    }

    #[test]
    fn a_cause_is_named_once() {
        #[derive(Debug, Error)]
        #[error("connect failed: {0}")]
        struct Outer(#[source] Inner);
        #[derive(Debug, Error)]
        #[error("handshake")]
        struct Inner(#[source] std::io::Error);
        let error = Outer(Inner(std::io::Error::other("bad certificate")));
        assert_eq!(
            with_causes(&error),
            "connect failed: handshake: bad certificate"
        );
    }

    #[test]
    fn phase_labels_are_exact() {
        assert_eq!(Phase::Describe.name(), "DESCRIBE");
        assert_eq!(Phase::Setup.name(), "SETUP");
        assert_eq!(Phase::Play.name(), "PLAY");
        assert_eq!(Phase::Recv.name(), "recv");
        assert_eq!(Phase::Other("x").name(), "x");
        assert_eq!(Phase::Play.to_string(), "PLAY");
    }
}
