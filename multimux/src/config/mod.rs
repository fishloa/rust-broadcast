//! multimux configuration: routes + segmentation/window/bind parameters.
//!
//! CLI-first with an optional JSON config file. A route maps one input
//! ([`InputSpec`] — RTSP pull, raw RTP/UDP, MPEG-TS/UDP, MPEG-TS/HTTP,
//! HLS-pull, or RTMP push) to a served stream name.

#[cfg(all(test, feature = "whip", feature = "whep"))]
mod tests;

pub(crate) mod keys;
mod srt;

use crate::dvr::DvrConfig;
use crate::error::{ConfigField, MultimuxError, Result};
use crate::output::OutputKind;
use broadcast_auth::Credentials;
use serde::Deserialize;
pub(crate) use srt::SrtEncryptionKey;
pub use srt::SrtEncryptionSpec;
use std::net::{IpAddr, SocketAddr};
use std::num::NonZeroU32;
use std::path::Path;
use std::time::Duration;

pub(crate) fn invalid(field: ConfigField, reason: impl Into<String>) -> MultimuxError {
    MultimuxError::config_invalid(field, reason)
}

/// The Digest nonce lifetime (one hour) and replay-table size (65 536 pairs, about 8 MiB) every
/// multimux Digest output and ingest verifier is built with.
pub const DEFAULT_DIGEST_LIMITS: broadcast_auth::DigestLimits =
    broadcast_auth::DigestLimits::for_profile(broadcast_core::Profile::Headend)
        .with_nonce_lifetime(Duration::from_secs(3600))
        .with_nc_capacity(65_536);

/// Default [`Route::outputs`] when a route's config omits the field: LL-HLS
/// only, preserving pre-#663-P4 behaviour for every existing config.
fn default_outputs() -> Vec<OutputKind> {
    vec![OutputKind::LlHls]
}

/// Default [`Route::subtitles`]: on.
fn default_subtitles() -> bool {
    true
}

/// Default [`InputSpec::File::loop_file`] when a config omits the field:
/// restart from the beginning at EOF (`true`), matching `default_outputs`.
fn default_file_loop() -> bool {
    true
}

/// The healthy-connection span a config gets when it omits
/// `healthy_connection_secs`: half a minute, long enough that a route
/// connecting and dropping a second later keeps climbing its series rather
/// than starting over on every drop.
pub const DEFAULT_HEALTHY_CONNECTION: Duration = Duration::from_secs(30);

/// Default [`Config::healthy_connection`]: [`DEFAULT_HEALTHY_CONNECTION`].
fn default_healthy_connection() -> Duration {
    DEFAULT_HEALTHY_CONNECTION
}

/// Default [`Config::blocking_wait`]: 5 s, held in `defaults`.
fn default_blocking_wait() -> Duration {
    crate::defaults::BLOCKING_WAIT_TIMEOUT
}

/// Default [`Config::damage_log_interval`]: 10 s, held in `defaults`.
fn default_damage_log_interval() -> Duration {
    crate::defaults::DAMAGE_LOG_INTERVAL
}

/// Default [`Config::reconnect_first_wait`]:
/// [`crate::source::DEFAULT_RECONNECT_FIRST_WAIT`].
fn default_reconnect_first_wait() -> Duration {
    crate::source::DEFAULT_RECONNECT_FIRST_WAIT
}

/// Default [`Config::reconnect_max_wait`]:
/// [`crate::source::DEFAULT_RECONNECT_MAX_WAIT`].
fn default_reconnect_max_wait() -> Duration {
    crate::source::DEFAULT_RECONNECT_MAX_WAIT
}

/// Default [`Config::reconnect_growth`]:
/// [`crate::source::DEFAULT_RECONNECT_GROWTH`].
fn default_reconnect_growth() -> f64 {
    crate::source::DEFAULT_RECONNECT_GROWTH
}

/// One route's ingest transport (issue #663 P3a/P3c): tagged so a JSON
/// config can name which transport a route uses (`"type": "rtsp" | "rtp" |
/// "ts_udp" | "ts_http" | "hls_pull"`).
///
/// - [`InputSpec::Rtsp`] pulls a live RTSP source (DESCRIBE/SETUP/PLAY,
///   interleaved TCP) — see [`crate::source::rtsp`].
/// - [`InputSpec::Rtp`] receives raw RTP over UDP (uni/multicast), depayloaded
///   using an out-of-band SDP (inline text, or `@path` to a file) that
///   supplies the codec/fmtp a DESCRIBE would otherwise provide — see
///   [`crate::source::rtp_udp`].
/// - [`InputSpec::TsUdp`] receives an MPEG-2 Transport Stream over UDP
///   (uni/multicast); the track set comes from the stream's own in-band PMT,
///   so no SDP is needed — see [`crate::source::ts_udp`].
/// - [`InputSpec::TsHttp`] receives an MPEG-2 Transport Stream over a
///   streaming HTTP GET (chunked/progressive) — see
///   [`crate::source::ts_http`].
/// - [`InputSpec::HlsPull`] pulls a remote (LL-)HLS Media Playlist — see
///   [`crate::source::hls_pull`].
/// - [`InputSpec::DashPull`] pulls a remote MPEG-DASH presentation (issue
///   #758) — see [`crate::source::dash_pull`].
/// - [`InputSpec::SmoothPull`] pulls a remote Microsoft Smooth Streaming
///   (MS-SSTR) presentation (issue #759) — see
///   [`crate::source::smooth_pull`]. PlayReady/PIFF sample-encrypted sources
///   are rejected with [`crate::MultimuxError::Encrypted`] rather than
///   silently emitting garbage samples — see that module's doc for the
///   detection heuristic.
/// - [`InputSpec::Rtmp`] accepts an inbound RTMP push publisher (a *push*
///   input — see [`crate::source::rtmp`].
/// - [`InputSpec::Srt`] receives an SRT-carried MPEG-2 Transport Stream, in
///   either listener mode (a *push* input, exactly like [`InputSpec::Rtmp`])
///   or caller mode (dials out, like every other variant) — see
///   [`crate::source::srt`]. Encrypted SRT is out of scope: no passphrase
///   field is exposed.
///
/// [`InputSpec::TsHttp`]/[`InputSpec::HlsPull`]/[`InputSpec::DashPull`] all
/// may carry `user:pass@` URL userinfo (Basic/Digest, answered
/// by the session), redacted the same way [`InputSpec::Rtsp`]'s
/// URL is.
///
/// [`InputSpec::Rtsp`]/[`InputSpec::TsHttp`]/[`InputSpec::HlsPull`]/
/// [`InputSpec::DashPull`] each also take an optional config-supplied `auth`
/// ([`AuthSpec`]) — the only way to supply a Bearer token (RFC 6750 has no
/// URL-userinfo form) and, when present, taking precedence over any URL
/// userinfo.
/// [`InputSpec::Rtp`]/[`InputSpec::TsUdp`] are raw UDP transports with no
/// HTTP/RTSP request line to attach credentials to, so they carry no `auth`
/// field.
///
/// - [`InputSpec::Custom`] (issue #663 external scheme plugin registry) names
///   an external input scheme by an opaque `type_tag`, resolved at
///   `crate::Server` time via
///   [`crate::registry::SchemeRegistry::input`] — the escape hatch that lets
///   a third-party crate add a new ingest transport without editing this
///   crate. `params` is passed through unexamined to the registered factory.
#[non_exhaustive]
#[derive(Clone, Deserialize, PartialEq)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum InputSpec {
    /// Pull a live RTSP source.
    Rtsp {
        /// RTSP source URL to pull. May carry `user:pass@` userinfo — see
        /// [`InputSpec`]'s `Debug` impl, which redacts it.
        url: String,
        /// Config-supplied credentials, overriding any URL userinfo. See
        /// [`AuthSpec`].
        #[serde(default)]
        auth: Option<AuthSpec>,
        /// Which RTSP version the pull plays in: `"auto"` (the default) asks the server
        /// and plays RTSP 2.0 when it answers 2.0, else 1.0; `"1.0"` and `"2.0"` fix it.
        #[serde(default)]
        rtsp_version: RtspInputVersion,
        /// How an `rtsps://` server is verified and what is presented to it,
        /// as sibling keys (`ca_certificate_pem_file`, `client_certificate`).
        #[serde(default, flatten)]
        tls: TlsClientSpec,
    },
    /// Receive raw RTP over UDP (uni/multicast), depayloaded per an
    /// out-of-band SDP.
    Rtp {
        /// `host:port` to bind the UDP socket to.
        addr: String,
        /// The SDP describing the stream's codec/fmtp: either inline SDP
        /// text, or `@path` to a file containing one (read fresh on every
        /// connect/reconnect).
        sdp: String,
        /// Multicast group to join, if the stream is multicast rather than
        /// unicast (must be a multicast IP address of `addr`'s family).
        #[serde(default)]
        multicast_group: Option<String>,
        /// Socket options for the UDP bind (SP1.6) — see
        /// [`UdpSocketSpec`]'s fields.
        #[serde(default, flatten)]
        socket: UdpSocketSpec,
    },
    /// Receive an MPEG-2 Transport Stream over UDP (uni/multicast).
    TsUdp {
        /// `host:port` to bind the UDP socket to.
        addr: String,
        /// Multicast group to join, if the stream is multicast rather than
        /// unicast (must be a multicast IP address of `addr`'s family).
        #[serde(default)]
        multicast_group: Option<String>,
        /// Socket options for the UDP bind (SP1.6) — see
        /// [`UdpSocketSpec`]'s fields.
        #[serde(default, flatten)]
        socket: UdpSocketSpec,
    },
    /// Receive an MPEG-2 Transport Stream over a streaming HTTP GET
    /// (chunked/progressive).
    TsHttp {
        /// `http://` or `https://` URL to GET. May carry `user:pass@`
        /// userinfo — see [`InputSpec`]'s `Debug` impl, which redacts it.
        url: String,
        /// Config-supplied credentials, overriding any URL userinfo. See
        /// [`AuthSpec`].
        #[serde(default)]
        auth: Option<AuthSpec>,
    },
    /// Pull a remote (LL-)HLS Media Playlist.
    HlsPull {
        /// `http://` or `https://` Media Playlist URL to pull. May carry
        /// `user:pass@` userinfo — see [`InputSpec`]'s `Debug` impl, which
        /// redacts it.
        url: String,
        /// Config-supplied credentials, overriding any URL userinfo. See
        /// [`AuthSpec`].
        #[serde(default)]
        auth: Option<AuthSpec>,
    },
    /// Pull a remote MPEG-DASH presentation (issue #758) — see
    /// [`crate::source::dash_pull`].
    DashPull {
        /// `http://` or `https://` MPD URL to pull. May carry `user:pass@`
        /// userinfo — see [`InputSpec`]'s `Debug` impl, which redacts it.
        url: String,
        /// Config-supplied credentials, overriding any URL userinfo. See
        /// [`AuthSpec`].
        #[serde(default)]
        auth: Option<AuthSpec>,
        /// Let the MPD name `BaseURL`, segment and `UTCTiming` URLs on another
        /// origin (scheme, host, port) than its own. Off by default: a
        /// server-side pull must not fetch whatever address a remote manifest
        /// names, so a Representation whose URLs leave the MPD's origin is
        /// dropped. Turn it on for an MPD served from one host and segments
        /// from a CDN.
        #[serde(default)]
        allow_cross_origin: bool,
    },
    /// Pull a remote Microsoft Smooth Streaming (MS-SSTR) client Manifest
    /// (issue #759) — see [`crate::source::smooth_pull`].
    SmoothPull {
        /// `http://` or `https://` client Manifest URL to pull. May carry
        /// `user:pass@` userinfo — see [`InputSpec`]'s `Debug` impl, which
        /// redacts it.
        url: String,
        /// Config-supplied credentials, overriding any URL userinfo. See
        /// [`AuthSpec`].
        #[serde(default)]
        auth: Option<AuthSpec>,
    },
    /// Accept an inbound RTMP push publisher (issue #738).
    ///
    /// `stream_key` is this route's only ingest authentication: leaving it
    /// `None` means **anyone who can reach `listen` may publish** (and, since
    /// a route only ever serves its first live publisher — see
    /// `crate::route::RouteHandle::publish_program` — the first connection to
    /// publish wins the route). A startup log line warns when a route is
    /// wired up this way; set `stream_key` for any listener reachable outside
    /// a trusted network. [`Config::validate`] refuses such a route on a
    /// non-loopback `listen` address unless [`Config::allow_open_ingest`] is
    /// set.
    Rtmp {
        /// `host:port` to bind the RTMP listen socket to (e.g.
        /// `"0.0.0.0:1935"`, the IANA-assigned RTMP port).
        listen: String,
        /// If set, the publisher's `connect` `app` name must match exactly
        /// or the route's `connect()` fails.
        #[serde(default)]
        app: Option<String>,
        /// If set, the publisher's `publish` stream key must match exactly
        /// (enforced by the RTMP session itself — a mismatch never reaches
        /// this crate as a `Publish`/`Media` event, and the session is closed
        /// after a few mismatched attempts — see `rtmp_runtime::server`).
        /// `None` means this ingest listener requires no authentication at
        /// all — see this variant's own doc.
        #[serde(default)]
        stream_key: Option<String>,
    },
    /// Accept an inbound WHIP (RFC 9725) publisher (issue #740): an HTTP
    /// `POST`ed SDP offer answered over ICE + DTLS-SRTP — see
    /// [`crate::source::whip`]. **Video (H.264) only** in this cut: a WHIP
    /// publisher's audio is essentially always Opus, and this workspace has
    /// no RTP/Opus depacketiser yet (see that module's doc). Only compiled
    /// in behind this crate's own `whip` Cargo feature, which (unlike this
    /// crate's default build) needs rustc >= 1.88 — see `Cargo.toml`'s
    /// `whip` feature doc.
    ///
    /// This cut exposes **no ingest authentication at all**: any `POST` to
    /// `listen` may publish (only the first, per-route — see
    /// `crate::route::RouteHandle::publish_program`). A startup log line
    /// warns every time this input kind is wired up, unconditionally; only
    /// run it behind a trusted network or a fronting proxy that adds auth
    /// until this crate grows a WHIP Bearer-token config knob.
    /// [`Config::validate`] refuses this input on a non-loopback `listen`
    /// address unless [`Config::allow_open_ingest`] is set.
    #[cfg(feature = "whip")]
    Whip {
        /// `host:port` to bind the WHIP publish HTTP endpoint to (e.g.
        /// `"0.0.0.0:8080"`). Any request path is accepted — this is a
        /// single-route listener, not a multi-tenant path router.
        listen: String,
    },
    /// Receive a DASH-IF Live Media Ingest (Interface-1) push (issue #dashif):
    /// an HTTP listener accepting CMAF objects under `publishing_point`.
    DashifIngest {
        /// `host:port` to bind the ingest HTTP endpoint to (e.g.
        /// `"0.0.0.0:8080"`).
        listen: String,
        /// Path prefix under which objects are POSTed (default `"/"`).
        /// Validated: starts with `/`, no `?`, no `//`.
        #[serde(default = "default_dashif_publishing_point")]
        publishing_point: String,
        /// Optional server-side auth gating every ingest request. Reuses
        /// [`OutputAuthSpec`] (Basic/Digest/Bearer/Forwarded/SignedUrl/Custom).
        /// `None` (the default) leaves the listener open (subject to
        /// `allow_open_ingest` on non-loopback binds).
        ///
        /// §5.3.4 of the DASH-IF spec names 403 for auth/permission problems,
        /// but a Basic/Digest challenge must be 401 + `WWW-Authenticate`
        /// (RFC 9110 §15.5.2), so the origin's existing
        /// `crate::origin::check_output_auth` gate semantics are reused
        /// verbatim: a request with NO credentials (or an expired/invalid
        /// challenge answer) gets 401 with a `WWW-Authenticate` challenge, and
        /// a request with WRONG credentials gets 401 as well (the verifier
        /// cannot distinguish "no credential" from "bad credential" at the
        /// status level — both are `Unauthorized`).
        #[serde(default)]
        auth: Option<OutputAuthSpec>,
        /// Cap on a single ingested object's body, in bytes. `None` (the
        /// default) keeps the 64 MiB built-in cap. Validated: non-zero and
        /// at most 1 GiB.
        #[serde(default)]
        max_object_bytes: Option<u64>,
        /// Total deadline, in seconds, to receive one object's body. `None`
        /// (the default) keeps 30 s. Validated: finite and > 0.
        #[serde(default)]
        body_timeout_secs: Option<f64>,
    },
    /// Receive a DASH-IF Live Media Ingest Interface-2 push (#4538): an HTTP
    /// listener that holds the DASH or HLS objects a source PUTs, POSTs and
    /// DELETEs under `publishing_point`, and serves them back with GET and
    /// HEAD on the same listener, as received. Nothing is repackaged, so the
    /// route has no outputs: [`Config::validate`] requires `"outputs": []`.
    DashifInterface2 {
        /// `host:port` to bind the listener to.
        listen: String,
        /// Path prefix every object lives under (default `"/"`); an object
        /// outside it is refused with 403. Validated like
        /// [`InputSpec::DashifIngest`]'s.
        #[serde(default = "default_dashif_publishing_point")]
        publishing_point: String,
        /// Optional auth guarding PUT, POST and DELETE (GET and HEAD stay
        /// open, for players).
        #[serde(default)]
        auth: Option<OutputAuthSpec>,
        /// Cap on one object, in bytes. `None` keeps the 64 MiB built-in
        /// cap. Validated: non-zero and at most 1 GiB.
        #[serde(default)]
        max_object_bytes: Option<u64>,
        /// Objects held at once. `None` keeps the Server preset of
        /// `dash_runtime`'s receiver limits.
        #[serde(default)]
        max_stored_objects: Option<usize>,
        /// Bytes held at once. `None` keeps the Server preset.
        #[serde(default)]
        max_stored_bytes: Option<u64>,
        /// What a full store does (default `evict_oldest_media`: a source
        /// that never DELETEs, as FFmpeg's DASH output by default, keeps
        /// streaming).
        #[serde(default)]
        on_full: Interface2StoreFull,
        /// Total deadline, in seconds, to receive one object's body. `None`
        /// keeps 30 s. Validated: finite, > 0 and within `Duration`'s range.
        #[serde(default)]
        body_timeout_secs: Option<f64>,
        /// Bytes of request bodies the listener holds at once, across every
        /// upload in flight; over it is `503`. `None` keeps 64 MiB, the
        /// Interface-1 listener's budget. Validated: > 0.
        #[serde(default)]
        max_in_flight_bytes: Option<usize>,
    },
    /// Receive an SRT-carried MPEG-2 Transport Stream (issue #739), in
    /// either listener mode (`listen` set — binds and accepts inbound
    /// Callers, a push input) or caller mode (`remote` set — dials out);
    /// exactly one of `listen`/`remote` must be set, enforced at config
    /// validation time. The track set comes from the stream's own in-band
    /// PMT, exactly like [`InputSpec::TsUdp`].
    ///
    /// With a `passphrase` (see [`SrtEncryptionSpec`]) the stream is
    /// encrypted, and a listener admits only a Caller that has the same one.
    /// In listener mode without one **any Caller may publish** (only the
    /// first, per-route): a startup log line warns of it, and
    /// [`Config::validate`] refuses such a route on a non-loopback address
    /// unless [`Config::allow_open_ingest`] is set.
    Srt {
        /// Listener bind address (e.g. `"0.0.0.0:9000"`) — mutually
        /// exclusive with `remote`.
        #[serde(default)]
        listen: Option<String>,
        /// Caller dial-out address (e.g. `"remote-host:9000"`) — mutually
        /// exclusive with `listen`.
        #[serde(default)]
        remote: Option<String>,
        /// Stream ID to advertise (caller mode only — `draft-sharabayko-srt-01`
        /// §3.2.1.3).
        #[serde(default)]
        stream_id: Option<String>,
        /// Overrides the TSBPD latency, in whole milliseconds on the wire;
        /// `None` keeps the handshake's default.
        #[serde(default)]
        #[serde(with = "latency_ms")]
        latency: Option<Duration>,
        /// Socket options for the route's UDP socket, as sibling keys on the
        /// input (`recv_buffer_bytes`, `reuse_address`, `reuse_port`; see
        /// [`UdpSocketSpec`]). Omitted keeps every option at the system's
        /// value. `multicast_interface` is refused: SRT does not join a group.
        /// A live link at broadcast bitrates needs `recv_buffer_bytes` sized
        /// for the longest burst the process can be late reading, and the
        /// kernel may grant less than asked (the startup log line names the
        /// granted size).
        #[serde(default, flatten)]
        socket: UdpSocketSpec,
        /// The encryption of the link, as sibling keys (`passphrase`,
        /// `pbkeylen`); omitted is an unencrypted link.
        #[serde(default, flatten)]
        encryption: SrtEncryptionSpec,
    },
    /// External input scheme resolved at runtime via
    /// [`crate::registry::SchemeRegistry`]. `type_tag` selects the registered
    /// factory; `params` is passed opaquely to it. JSON:
    /// `{ "type": "custom", "type_tag": "webrtc", "params": { ... } }`.
    Custom {
        /// Selects the registered factory in
        /// [`crate::registry::SchemeRegistry`] that builds this input.
        type_tag: String,
        /// Opaque config passed to the registered factory verbatim — may
        /// carry external-scheme credentials, so it is always redacted (as
        /// `"<params>"`) in `Debug`, never rendered.
        #[serde(default)]
        params: serde_json::Value,
    },
    /// Play a media file from local disk as a source.
    File {
        /// Path to the media file.
        path: String,
        /// Restart from the beginning at EOF. Defaults to `true` — a slate or
        /// filler asset is normally expected to run until the schedule moves
        /// on.
        #[serde(default = "default_file_loop", rename = "loop")]
        loop_file: bool,
    },
}

/// The RTSP version an `rtsp` input plays in (`rtsp_version`): chosen by the pull, RTSP 1.0
/// only, or RTSP 2.0 only.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[non_exhaustive]
pub enum RtspInputVersion {
    /// Ask the server with an unauthenticated RTSP 2.0 `OPTIONS`: play 2.0 when it answers in
    /// 2.0, 1.0 on the same connection when it answers in 1.x or 505, and 1.0 on one more
    /// connection when the probe goes unanswered (closed, silent or unreadable). A 1.0
    /// connection that follows an unanswered probe makes its server a 1.0 server for the
    /// session once it has produced a sample.
    #[default]
    #[serde(rename = "auto")]
    Auto,
    /// RTSP 1.0 (RFC 2326) only: nothing is probed.
    #[serde(rename = "1.0")]
    V1,
    /// RTSP 2.0 (RFC 7826) only: a server that answers 1.0 or 505, or does not answer the
    /// probe, is not played.
    #[serde(rename = "2.0")]
    V2,
}

impl RtspInputVersion {
    /// A short label.
    #[must_use]
    pub const fn name(&self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::V1 => "1.0",
            Self::V2 => "2.0",
        }
    }

    /// Every value the key `rtsp_version` takes, as it is written.
    pub const NAMES: [&'static str; 3] = ["auto", "1.0", "2.0"];

    /// The version policy of a pull at `profile` this input asks for:
    /// [`broadcast_client::rtsp_version::RtspVersionPolicy::Rtsp2Preferred`] with the profile's
    /// preset for `"auto"`, `Rtsp1Only` for `"1.0"` and `Rtsp2Only` with the preset for `"2.0"`.
    #[must_use]
    pub fn policy(
        &self,
        profile: broadcast_core::Profile,
    ) -> broadcast_client::rtsp_version::RtspVersionPolicy {
        use broadcast_client::rtsp_version::{Rtsp2Settings, RtspVersionPolicy};
        let settings = Rtsp2Settings::preset(profile);
        match self {
            Self::Auto => RtspVersionPolicy::Rtsp2Preferred(settings),
            Self::V1 => RtspVersionPolicy::Rtsp1Only,
            Self::V2 => RtspVersionPolicy::Rtsp2Only(settings),
        }
    }
}

broadcast_core::impl_spec_display!(RtspInputVersion);

/// Config-supplied credentials for an [`InputSpec::Rtsp`]/
/// [`InputSpec::TsHttp`]/[`InputSpec::HlsPull`] route (client-side
/// multi-scheme auth, issue #663): either a username/password — answered as
/// Basic or Digest, whichever the server's own `WWW-Authenticate` challenge
/// asks for (RFC 7617/RFC 7616) — or a bearer token (RFC 6750). A bearer
/// token has no URL-userinfo form, so config is its only source; a
/// username/password pair may instead come from the route's own URL
/// userinfo, but an explicit `auth` here always wins over that.
///
/// Socket options for a UDP ingest bind (SP1.6), flattened into
/// [`InputSpec::Rtp`]/[`InputSpec::TsUdp`] so they are set as sibling keys on
/// the input object. All optional; the defaults are the pre-SP1.6 behaviour
/// except for the receive buffer, which is only requested when set.
#[derive(Clone, Deserialize, serde::Serialize, PartialEq, Default)]
#[serde(deny_unknown_fields)]
#[non_exhaustive]
pub struct UdpSocketSpec {
    /// Requested `SO_RCVBUF` in bytes (a request: the kernel may clamp or
    /// double it). `None` leaves the OS default.
    #[serde(default)]
    pub recv_buffer_bytes: Option<usize>,
    /// Set `SO_REUSEADDR` before bind. Defaults to `false`.
    #[serde(default)]
    pub reuse_address: bool,
    /// Interface to join a multicast group on: an IPv4 literal, or an IPv6
    /// interface index as a decimal string. `None` joins on any interface.
    #[serde(default)]
    pub multicast_interface: Option<String>,
    /// Set `SO_REUSEPORT` before bind (Unix only; ignored elsewhere). See
    /// `source::udp`'s per-OS multicast-sharing note. Defaults to `false`.
    #[serde(default)]
    pub reuse_port: bool,
    /// Send TTL (IPv4 multicast TTL / IPv6 hop limit) of a `udp_push` or
    /// `rtp_push` socket; `None` keeps the OS default (1).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub send_ttl: Option<u32>,
    /// Interface a `udp_push` socket sends datagrams from: the interface's
    /// IPv4 address for an IPv4 destination or its interface index (a
    /// decimal number) for an IPv6 destination; `None` leaves the OS route's
    /// choice. A system interface name is refused.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub send_interface: Option<String>,
}

impl std::fmt::Debug for UdpSocketSpec {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("UdpSocketSpec")
            .field("recv_buffer_bytes", &self.recv_buffer_bytes)
            .field("reuse_address", &self.reuse_address)
            .field("multicast_interface", &self.multicast_interface)
            .field("reuse_port", &self.reuse_port)
            .field("send_ttl", &self.send_ttl)
            .field("send_interface", &self.send_interface)
            .finish()
    }
}

impl UdpSocketSpec {
    /// Set the requested `SO_RCVBUF` in bytes.
    #[must_use]
    pub fn with_recv_buffer_bytes(mut self, recv_buffer_bytes: usize) -> Self {
        self.recv_buffer_bytes = Some(recv_buffer_bytes);
        self
    }

    /// Set `SO_REUSEADDR`.
    #[must_use]
    pub fn with_reuse_address(mut self, reuse_address: bool) -> Self {
        self.reuse_address = reuse_address;
        self
    }

    /// Set the multicast join interface.
    #[must_use]
    pub fn with_multicast_interface(mut self, multicast_interface: String) -> Self {
        self.multicast_interface = Some(multicast_interface);
        self
    }

    /// Set `SO_REUSEPORT`.
    #[must_use]
    pub fn with_reuse_port(mut self, reuse_port: bool) -> Self {
        self.reuse_port = reuse_port;
        self
    }

    /// Set the send TTL (IPv4 multicast TTL / IPv6 hop limit) of a UDP/RTP
    /// push socket.
    #[must_use]
    pub fn with_send_ttl(mut self, send_ttl: u32) -> Self {
        self.send_ttl = Some(send_ttl);
        self
    }

    /// Set the interface a UDP/RTP push socket sends from.
    #[must_use]
    pub fn with_send_interface(mut self, send_interface: String) -> Self {
        self.send_interface = Some(send_interface);
        self
    }
}

impl UdpSocketSpec {
    /// The socket options these settings describe. A
    /// `multicast_interface` is an IPv4 address, else an IPv6 interface
    /// index (a decimal number), else a system interface name the host
    /// resolves.
    ///
    /// # Errors
    ///
    /// [`MultimuxError::ConfigInvalid`] when the interface is written like an
    /// IPv4 address or an index but is neither.
    pub(crate) fn to_bind_options(&self) -> Result<broadcast_net::net::UdpOptions> {
        self.to_options(ConfigField::RoutesInputRecvBufferBytes)
    }

    /// The socket options of an SRT socket: [`Self::to_bind_options`] minus
    /// the multicast join, which SRT has no use for and so refuses. `field`
    /// names the receive-buffer key in an error.
    ///
    /// # Errors
    ///
    /// [`MultimuxError::ConfigInvalid`] for an unusable receive buffer, or for
    /// a `multicast_interface`.
    pub(crate) fn to_srt_options(
        &self,
        field: ConfigField,
    ) -> Result<broadcast_net::net::UdpOptions> {
        if self.multicast_interface.is_some() {
            return Err(invalid(
                ConfigField::RoutesInputMulticastInterface,
                "an SRT socket does not join a multicast group",
            ));
        }
        if self.send_ttl.is_some() || self.send_interface.is_some() {
            return Err(invalid(
                ConfigField::RoutesOutputsSendTtl,
                "an SRT socket has no datagram send TTL or send interface",
            ));
        }
        self.to_options(field)
    }

    /// The socket options of a UDP/RTP push's sending socket: the receive
    /// buffer and reuse flags.
    ///
    /// # Errors
    ///
    /// [`MultimuxError::ConfigInvalid`] for an unusable receive buffer.
    pub(crate) fn to_send_options(&self) -> Result<broadcast_net::net::UdpOptions> {
        self.to_options(ConfigField::RoutesOutputsRecvBufferBytes)
    }

    fn to_options(&self, field: ConfigField) -> Result<broadcast_net::net::UdpOptions> {
        let mut options = broadcast_net::net::UdpOptions::new()
            .with_reuse_address(self.reuse_address)
            .with_reuse_port(self.reuse_port);
        if let Some(bytes) = self.recv_buffer_bytes {
            let bytes = u32::try_from(bytes)
                .ok()
                .and_then(NonZeroU32::new)
                .ok_or_else(|| invalid(field, "must be between 1 and 4294967295"))?;
            options = options.with_recv_buffer_bytes(bytes);
        }
        if let Some(text) = self.multicast_interface.as_deref() {
            let interface =
                broadcast_net::net::MulticastInterface::parse(text).map_err(|error| {
                    invalid(
                        ConfigField::RoutesInputMulticastInterface,
                        error.to_string(),
                    )
                })?;
            options = options.with_join(
                broadcast_net::net::MulticastJoin::new(std::net::IpAddr::V4(
                    std::net::Ipv4Addr::UNSPECIFIED,
                ))
                .with_interface(interface),
            );
        }
        Ok(options)
    }

    /// Validate the send keys of a `udp_push` output the way the bind applies
    /// them: a `send_ttl` of 1 to 255, and a `send_interface` matching the
    /// destination's address family (`ipv4` from the destination URL) —
    /// [`broadcast_net::net::UdpOptions::validate_send_interface`] — over the
    /// socket options [`Self::to_send_options`] applies.
    fn validate_send(&self, ipv4: bool) -> Result<()> {
        if self.multicast_interface.is_some() {
            return Err(invalid(
                ConfigField::RoutesInputMulticastInterface,
                "a UDP push output does not join a multicast group",
            ));
        }
        let options = push_udp_options(self, self.send_ttl, self.send_interface.as_deref())?;
        options
            .validate_send_interface(ipv4)
            .map_err(|error| invalid(ConfigField::RoutesOutputsSendInterface, error.to_string()))
    }

    /// Reject a zero receive buffer (a request for a zero-length buffer is
    /// never what an operator means) and a `multicast_interface` that is
    /// written like an address or an index but is neither.
    fn validate(&self) -> Result<()> {
        if self.send_ttl == Some(0) {
            return Err(invalid(
                ConfigField::RoutesOutputsSendTtl,
                "must be greater than zero",
            ));
        }
        if self.send_ttl.is_some() || self.send_interface.is_some() {
            // An ingest bind or an SRT socket has no send TTL or send
            // interface: only a UDP/RTP push uses them.
            return Err(invalid(
                ConfigField::RoutesOutputsSendTtl,
                "send_ttl and send_interface belong to a udp_push output",
            ));
        }
        if self.recv_buffer_bytes == Some(0) {
            return Err(invalid(
                ConfigField::RoutesInputRecvBufferBytes,
                "must be greater than zero",
            ));
        }
        self.to_bind_options()?;
        Ok(())
    }
}

/// Optional `pacer` keys on a `udp_push`/`rtp_push` output (and the
/// `pacer` key of `rtsp_push`): overrides over the live-edge PCR preset
/// [`crate::push::pacer_defaults`]. Absent keys keep the preset's value.
#[non_exhaustive]
#[derive(Clone, Deserialize, serde::Serialize, PartialEq, Default, Debug)]
#[serde(deny_unknown_fields)]
pub struct PacerSpec {
    /// `max_anchor_offset` in seconds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_anchor_offset_secs: Option<f64>,
    /// `drift_rebase_interval` in seconds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub drift_rebase_interval_secs: Option<f64>,
    /// `drift_rebase_tolerance` in seconds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub drift_rebase_tolerance_secs: Option<f64>,
    /// `pcr_step_max` in seconds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pcr_step_max_secs: Option<f64>,
    /// `behind_threshold` in seconds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub behind_threshold_secs: Option<f64>,
    /// `offset_settle` in seconds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub offset_settle_secs: Option<f64>,
    /// `latency_budget` in seconds; zero is the live edge.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub latency_budget_secs: Option<f64>,
    /// `latency_decay_windows`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub latency_decay_windows: Option<u32>,
    /// `max_slew_rate` in seconds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_slew_rate_secs: Option<f64>,
}

fn seconds_option(value: f64, field: &'static str) -> Result<Duration> {
    if !value.is_finite() || value < 0.0 {
        return Err(invalid(
            ConfigField::RoutesOutputsPacer,
            format!("pacer {field} must be a non-negative number of seconds"),
        ));
    }
    Ok(Duration::from_secs_f64(value))
}

impl PacerSpec {
    /// Resolve the keys over the live-edge preset and check the pacer's
    /// policy rules.
    ///
    /// # Errors
    ///
    /// [`MultimuxError::ConfigInvalid`] naming the offending key.
    pub(crate) fn resolve(&self) -> Result<crate::push::PacerSpec> {
        let secs = |value: Option<f64>, field: &'static str| match value {
            Some(value) => seconds_option(value, field).map(Some),
            None => Ok(None),
        };
        let mut config = crate::push::pacer_defaults();
        let set = |value: Option<Duration>, current: Duration| value.unwrap_or(current);
        let refs = (
            secs(self.max_anchor_offset_secs, "max_anchor_offset")?,
            secs(self.drift_rebase_interval_secs, "drift_rebase_interval")?,
            secs(self.drift_rebase_tolerance_secs, "drift_rebase_tolerance")?,
            secs(self.pcr_step_max_secs, "pcr_step_max")?,
            secs(self.behind_threshold_secs, "behind_threshold")?,
            secs(self.offset_settle_secs, "offset_settle")?,
            secs(self.latency_budget_secs, "latency_budget")?,
            secs(self.max_slew_rate_secs, "max_slew_rate")?,
        );
        let bad = |key: &str| {
            invalid(
                ConfigField::RoutesOutputsPacer,
                format!("pacer {key} is outside the pacer's accepted range"),
            )
        };
        config = config
            .with_max_anchor_offset(set(refs.0, config.max_anchor_offset))
            .map_err(|_| bad("max_anchor_offset"))?;
        config = config
            .with_drift_rebase_interval(set(refs.1, config.drift_rebase_interval))
            .map_err(|_| bad("drift_rebase_interval"))?;
        config = config
            .with_drift_rebase_tolerance(set(refs.2, config.drift_rebase_tolerance))
            .map_err(|_| bad("drift_rebase_tolerance"))?;
        config = config
            .with_pcr_step_max(set(refs.3, config.pcr_step_max))
            .map_err(|_| bad("pcr_step_max"))?;
        config = config
            .with_behind_threshold(set(refs.4, config.behind_threshold))
            .map_err(|_| bad("behind_threshold"))?;
        config = config
            .with_offset_settle(set(refs.5, config.offset_settle))
            .map_err(|_| bad("offset_settle"))?;
        config = config
            .with_latency_budget(set(refs.6, config.latency_budget))
            .map_err(|_| bad("latency_budget"))?;
        if let Some(windows) = self.latency_decay_windows {
            config = config
                .with_latency_decay_windows(windows)
                .map_err(|_| bad("latency_decay_windows"))?;
        }
        config = config
            .with_max_slew_rate(set(refs.7, config.max_slew_rate))
            .map_err(|_| bad("max_slew_rate"))?;
        Ok(crate::push::PacerSpec::from_config(config))
    }
}

fn hidden_auth<S: serde::Serializer>(
    _: &Option<AuthSpec>,
    json: S,
) -> std::result::Result<S::Ok, S::Error> {
    json.serialize_str(crate::redact::HIDDEN)
}

/// JSON shape is untagged — either
/// `{ "username": "...", "password": "..." }` or
/// `{ "bearer_token": "..." }`.
#[non_exhaustive]
#[derive(Clone, Deserialize, PartialEq)]
#[serde(untagged, deny_unknown_fields)]
pub enum AuthSpec {
    /// Username/password, answered as Basic or Digest per the server's
    /// challenge.
    Password {
        /// Account username.
        username: String,
        /// Account password.
        password: String,
    },
    /// A bearer token (RFC 6750), sent verbatim as `Authorization: Bearer
    /// <token>` with no challenge round-trip.
    Bearer {
        /// The opaque bearer token.
        bearer_token: String,
    },
}

/// Manual `Debug` (rather than `#[derive(Debug)]`): both variants carry a
/// secret (`password`/`bearer_token`) that must never render verbatim.
impl std::fmt::Debug for AuthSpec {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            AuthSpec::Password { username, .. } => f
                .debug_struct("Password")
                .field("username", username)
                .field("password", &"***")
                .finish(),
            AuthSpec::Bearer { .. } => f
                .debug_struct("Bearer")
                .field("bearer_token", &"***")
                .finish(),
        }
    }
}

/// A `dashif_push` output (#4538): the publishing point and how the
/// sender authenticates there.
#[derive(Clone, Deserialize, serde::Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
#[non_exhaustive]
pub struct DashifPushSpec {
    /// The publishing point URL (`http` or `https`). Userinfo in it is used
    /// as Basic/Digest credentials, as `auth` would be.
    #[serde(serialize_with = "crate::redact::serialize_destination")]
    pub url: String,
    /// The media playlist's name without its extension (default `"media"`).
    #[serde(default)]
    pub playlist_name: Option<String>,
    /// Seconds after a segment leaves the playlist window before it is
    /// DELETEd (§7.1.1); omitted leaves uploaded segments in place.
    #[serde(default)]
    pub delete_after_secs: Option<f64>,
    /// Credentials answering the receiver's challenge (DASH-IF ingest §5.2
    /// items 6-7: Basic or Digest from a password, or a Bearer token).
    /// Serialized as `***`.
    #[serde(
        default,
        serialize_with = "hidden_auth",
        skip_serializing_if = "Option::is_none"
    )]
    pub auth: Option<AuthSpec>,
    /// A TLS client certificate for mutual authentication (§5.2 items 6-7).
    #[serde(default)]
    pub client_certificate: Option<ClientCertificateSpec>,
    /// The manifest uploaded with the segments: `hls` (the default) or
    /// `dash` (#4880).
    #[serde(default)]
    pub manifest: PushManifest,
}

/// A `dashif_cmaf_push` output (#4882): the route's tracks uploaded as CMAF
/// tracks to a DASH-IF Live Media Ingest Interface-1 receiving entity.
#[derive(Clone, Deserialize, serde::Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
#[non_exhaustive]
pub struct DashifCmafPushSpec {
    /// The publishing point URL (`http` or `https`).
    #[serde(serialize_with = "crate::redact::serialize_destination")]
    pub url: String,
    /// `streams` (the default: no manifest; every object of a track goes to
    /// `Streams(<track>.cmf?)`, §6.2 items 2 and 9; the naming the DASH-IF
    /// reference receiver takes) or `manifest` (a DASH manifest goes up and
    /// every object is named by its one pair of templates,
    /// `<track>/init.mp4` and `<track>/<number>.m4s`, §6.2 item 16).
    #[serde(default)]
    pub naming: CmafPushNaming,
    /// Credentials answering the receiver's challenge. Serialized as
    /// `***`.
    #[serde(
        default,
        serialize_with = "hidden_auth",
        skip_serializing_if = "Option::is_none"
    )]
    pub auth: Option<AuthSpec>,
    /// A TLS client certificate for mutual authentication.
    #[serde(default)]
    pub client_certificate: Option<ClientCertificateSpec>,
}

impl DashifCmafPushSpec {
    /// A push to `url` with every other setting at its default.
    pub fn new(url: impl Into<String>) -> Self {
        Self {
            url: url.into(),
            naming: CmafPushNaming::Streams,
            auth: None,
            client_certificate: None,
        }
    }
}

impl std::fmt::Debug for DashifCmafPushSpec {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DashifCmafPushSpec")
            .field("url", &crate::redact::redact_destination(&self.url))
            .field("naming", &self.naming)
            .field("auth", &self.auth)
            .field("client_certificate", &self.client_certificate)
            .finish()
    }
}

/// How a `dashif_cmaf_push` output names its objects.
#[non_exhaustive]
#[derive(Clone, Copy, Debug, Default, Deserialize, serde::Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum CmafPushNaming {
    /// A DASH manifest and its one pair of templates (DASH-IF ingest §6.2
    /// item 16).
    Manifest,
    /// No manifest: each track's objects go to `Streams(<id>.<ext>)`
    /// (DASH-IF ingest §6.2 items 2 and 9).
    #[default]
    Streams,
}

impl CmafPushNaming {
    /// The JSON token.
    pub fn name(&self) -> &'static str {
        match self {
            Self::Manifest => "manifest",
            Self::Streams => "streams",
        }
    }
}

broadcast_core::impl_spec_display!(CmafPushNaming);

/// The manifest a `dashif_push` output uploads (DASH-IF ingest §7.2, §7.3).
#[non_exhaustive]
#[derive(Clone, Copy, Debug, Default, Deserialize, serde::Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum PushManifest {
    /// An HLS media playlist (`.m3u8`).
    #[default]
    Hls,
    /// A DASH MPD (`.mpd`).
    Dash,
}

impl PushManifest {
    /// The JSON token.
    pub fn name(&self) -> &'static str {
        match self {
            Self::Hls => "hls",
            Self::Dash => "dash",
        }
    }
}

broadcast_core::impl_spec_display!(PushManifest);

impl DashifPushSpec {
    /// A push to `url` with every other setting at its default.
    pub fn new(url: impl Into<String>) -> Self {
        Self {
            url: url.into(),
            playlist_name: None,
            delete_after_secs: None,
            auth: None,
            client_certificate: None,
            manifest: PushManifest::Hls,
        }
    }
}

impl std::fmt::Debug for DashifPushSpec {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DashifPushSpec")
            .field("url", &crate::redact::redact_destination(&self.url))
            .field("playlist_name", &self.playlist_name)
            .field("delete_after_secs", &self.delete_after_secs)
            .field("auth", &self.auth)
            .field("client_certificate", &self.client_certificate)
            .field("manifest", &self.manifest)
            .finish()
    }
}

/// A TLS client certificate and its private key, each a PEM file.
#[derive(Clone, Debug, Deserialize, serde::Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
#[non_exhaustive]
pub struct ClientCertificateSpec {
    /// The PEM file holding the certificate chain, leaf first.
    pub certificate_pem_file: String,
    /// The PEM file holding the certificate's private key.
    pub private_key_pem_file: String,
}

impl ClientCertificateSpec {
    /// A certificate chain and key read from these two PEM files.
    pub fn new(
        certificate_pem_file: impl Into<String>,
        private_key_pem_file: impl Into<String>,
    ) -> Self {
        Self {
            certificate_pem_file: certificate_pem_file.into(),
            private_key_pem_file: private_key_pem_file.into(),
        }
    }

    fn files(&self) -> impl Iterator<Item = &str> {
        [&self.certificate_pem_file, &self.private_key_pem_file]
            .into_iter()
            .map(String::as_str)
    }
}

/// The TLS side of an `rtsps://` pull or push or an `rtmps://` push, flattened
/// into [`InputSpec::Rtsp`], [`crate::output::OutputKind::RtspPush`] and
/// [`crate::output::OutputKind::RtmpPush`]. The server
/// is always verified; without a CA file it is verified against the operating
/// system's trust store. The files are read when the configuration is checked
/// and again for each connection, so a renewed certificate is taken up by the
/// next one.
#[derive(Clone, Debug, Default, Deserialize, serde::Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
#[non_exhaustive]
pub struct TlsClientSpec {
    /// A PEM file of the CA certificates (or the server's own self-signed
    /// one) to trust for this server, in place of the system's trust store.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ca_certificate_pem_file: Option<String>,
    /// The certificate to present to a server that asks for one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client_certificate: Option<ClientCertificateSpec>,
}

impl TlsClientSpec {
    /// Trust the CA certificates in this PEM file instead of the system's.
    #[must_use]
    pub fn with_ca_certificate_pem_file(mut self, path: impl Into<String>) -> Self {
        self.ca_certificate_pem_file = Some(path.into());
        self
    }

    /// Present this certificate to a server that asks for one.
    #[must_use]
    pub fn with_client_certificate(mut self, certificate: ClientCertificateSpec) -> Self {
        self.client_certificate = Some(certificate);
        self
    }

    fn files(&self) -> impl Iterator<Item = (&str, TlsClientKey)> {
        let client = self
            .client_certificate
            .iter()
            .flat_map(ClientCertificateSpec::files);
        self.ca_certificate_pem_file
            .iter()
            .map(|path| (path.as_str(), TlsClientKey::CaCertificate))
            .chain(client.map(|path| (path, TlsClientKey::ClientCertificate)))
    }

    /// Reads the files. Settings for a URL that is not of the TLS `scheme`
    /// would be ignored, so they are refused.
    fn validate(
        &self,
        url: &str,
        scheme: &str,
        field: fn(TlsClientKey) -> ConfigField,
    ) -> Result<()> {
        let Some((_, key)) = self.files().next() else {
            return Ok(());
        };
        if !url::Url::parse(url).is_ok_and(|url| url.scheme() == scheme) {
            return Err(invalid(
                field(key),
                format!("is for an {scheme}:// URL only"),
            ));
        }
        crate::source::client_host::check_tls_files(self)
            .map_err(|(key, reason)| invalid(field(key), reason))
    }
}

/// Which key of an [`TlsClientSpec`] an error is about.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum TlsClientKey {
    CaCertificate,
    ClientCertificate,
}

fn input_srt_field(key: SrtEncryptionKey) -> ConfigField {
    match key {
        SrtEncryptionKey::Passphrase => ConfigField::RoutesInputPassphrase,
        SrtEncryptionKey::Pbkeylen => ConfigField::RoutesInputPbkeylen,
    }
}

fn output_srt_field(key: SrtEncryptionKey) -> ConfigField {
    match key {
        SrtEncryptionKey::Passphrase => ConfigField::RoutesOutputsPassphrase,
        SrtEncryptionKey::Pbkeylen => ConfigField::RoutesOutputsPbkeylen,
    }
}

fn input_tls_field(key: TlsClientKey) -> ConfigField {
    match key {
        TlsClientKey::CaCertificate => ConfigField::RoutesInputCaCertificatePemFile,
        TlsClientKey::ClientCertificate => ConfigField::RoutesInputClientCertificate,
    }
}

fn output_tls_field(key: TlsClientKey) -> ConfigField {
    match key {
        TlsClientKey::CaCertificate => ConfigField::RoutesOutputsCaCertificatePemFile,
        TlsClientKey::ClientCertificate => ConfigField::RoutesOutputsClientCertificate,
    }
}

impl AuthSpec {
    /// Converts to the scheme-agnostic [`Credentials`] the RTSP source /
    /// HTTP sources actually authenticate with.
    ///
    /// Called from the per-route ingest wiring in
    /// `crate::Server` for every input kind that carries
    /// an `AuthSpec` (RTSP, TS-HTTP, HLS/DASH/Smooth pull) — see the
    /// `with_auth(auth.as_ref().map(AuthSpec::to_credentials))` call sites in
    /// `src/origin/mod.rs`.
    pub(crate) fn to_credentials(&self) -> Credentials {
        match self {
            AuthSpec::Password { username, password } => {
                Credentials::new(username.clone(), password.clone())
            }
            AuthSpec::Bearer { bearer_token } => Credentials::bearer(bearer_token.clone()),
        }
    }
}

/// Container format for a push output.
/// Only [`PushFormat::Ts`] is implemented — `crate::push::drive_push` builds
/// a `transmux::TsMuxStage` unconditionally. `Mp4`/`Mkv` are reserved config
/// surface for a later phase; selecting either is rejected at config-validate
/// time (`Route::validate_standalone`, issue #744/M1c) rather than silently
/// downgraded to TS.
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Deserialize, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum PushFormat {
    /// MPEG-2 Transport Stream. The only variant currently implemented.
    Ts,
    /// Fragmented MP4 / CMAF. Not yet implemented — rejected at config
    /// validation time.
    Mp4,
    /// Matroska / WebM. Not yet implemented — rejected at config validation
    /// time.
    Mkv,
}

impl PushFormat {
    /// The spec token used in config dumps and admin status for this push format.
    pub fn name(&self) -> &'static str {
        match self {
            PushFormat::Ts => "ts",
            PushFormat::Mp4 => "mp4",
            PushFormat::Mkv => "mkv",
        }
    }
}

broadcast_core::impl_spec_display!(PushFormat);

use broadcast_net::backoff::ReconnectPolicy;

const DEFAULT_PUSH_BACKOFF_INITIAL: Duration = Duration::from_secs(1);
const DEFAULT_PUSH_BACKOFF_CAP: Duration = Duration::from_secs(30);

/// The reconnect policy a push output uses when its route names none: delays
/// doubling from 1 s up to a 30 s cap, retried for ever.
#[must_use]
pub fn default_push_reconnect() -> ReconnectPolicy {
    ReconnectPolicy::doubling(
        DEFAULT_PUSH_BACKOFF_INITIAL,
        DEFAULT_PUSH_BACKOFF_CAP,
        broadcast_net::backoff::RetryLimit::Forever,
    )
}

/// The socket a UDP/RTP push output sends from: the route's
/// [`UdpSocketSpec`] (receive buffer and reuse flags) plus the send TTL
/// (IPv4 multicast TTL / IPv6 hop limit) and send interface, applied by
/// [`broadcast_net::udp_bind::bind_udp`].
pub(crate) fn push_udp_options(
    socket: &UdpSocketSpec,
    send_ttl: Option<u32>,
    send_interface: Option<&str>,
) -> Result<broadcast_net::net::UdpOptions> {
    let mut options = socket.to_send_options()?;
    if let Some(ttl) = send_ttl {
        let ttl = NonZeroU32::new(ttl).ok_or_else(|| {
            invalid(
                ConfigField::RoutesOutputsSendTtl,
                "must be greater than zero",
            )
        })?;
        let max = u32::from(u8::MAX);
        if ttl.get() > max {
            return Err(invalid(
                ConfigField::RoutesOutputsSendTtl,
                format!("must be between 1 and {max}"),
            ));
        }
        options = options.with_send_ttl(ttl);
    }
    if let Some(text) = send_interface {
        let interface = broadcast_net::net::MulticastInterface::parse(text)
            .map_err(|e| invalid(ConfigField::RoutesOutputsSendInterface, e.to_string()))?;
        options = options.with_send_interface(interface);
    }
    Ok(options)
}

/// Validate a push output's [`ReconnectPolicy`] (audit run 7, W19): a zero step
/// reconnects with no delay — a storm against the destination. Named separate
/// from the policy itself because it belongs to the [`Config`] validation pass,
/// not to the shared plain config value.
pub(crate) fn validate_push_reconnect(policy: &ReconnectPolicy) -> Result<()> {
    if policy.backoff.steps.iter().any(|d| d.is_zero()) {
        return Err(invalid(
            ConfigField::RoutesOutputsReconnectBackoffSteps,
            "must be greater than 0 (a zero backoff reconnects with no delay)",
        ));
    }
    if policy.backoff.cap.is_zero() {
        return Err(invalid(
            ConfigField::RoutesOutputsReconnectBackoffCap,
            "must be greater than 0 (a zero max backoff reconnects with no delay)",
        ));
    }
    const MAX_BACKOFF: std::time::Duration = std::time::Duration::from_secs(86_400); // 24 h
    if policy.backoff.cap > MAX_BACKOFF {
        return Err(invalid(
            ConfigField::RoutesOutputsReconnectBackoffCap,
            "backoff must not exceed 86_400 s (24 h)",
        ));
    }
    Ok(())
}

/// Server-side output auth (issue #663 "shared output auth"): configures one
/// [`broadcast_auth::Verifier`] gating **every** media output route
/// (`/{stream}/…` — manifests and init/segment/part bytes alike, across
/// every configured route) — independent of, and unrelated to, any given
/// route's own ingest [`AuthSpec`]/URL-userinfo credentials. `None` (the
/// default) leaves every output route open, unchanged from pre-#663
/// behaviour. Liveness and readiness (`/healthz`/`/readyz`) are never
/// gated by this; `/metrics` is, because it lists every route name — see
/// `crate::origin::router`'s docs.
///
/// Unlike [`AuthSpec`] (which lets the *server*'s own challenge pick Basic vs
/// Digest), this is the *server* issuing the challenge, so the scheme itself
/// must be explicit — the `scheme` tag selects which
/// [`broadcast_auth::Credentials`] variant `to_credentials` builds.
///
/// JSON shape is tagged on `scheme`: `{ "scheme": "basic", "username": "...",
/// "password": "..." }`, `{ "scheme": "digest", "username": "...", "password":
/// "..." }`, `{ "scheme": "bearer", "token": "..." }`, or
/// `{ "scheme": "forwarded", "user_header": "...", "forwarded_for_header":
/// "..." }` (see [`OutputAuthSpec::Forwarded`]).
#[non_exhaustive]
#[derive(Clone, Deserialize, PartialEq)]
#[serde(tag = "scheme", rename_all = "snake_case", deny_unknown_fields)]
pub enum OutputAuthSpec {
    /// HTTP Basic (RFC 7617) — credentials compared in constant time.
    Basic {
        /// Account username.
        username: String,
        /// Account password.
        password: String,
    },
    /// HTTP Digest (RFC 7616) — a fresh, time-limited nonce is issued on
    /// every challenge and an expired one is answered `stale=true` so a
    /// compliant client retries without re-prompting (see
    /// `broadcast_auth::Verifier`'s "Nonce handling" module doc, and
    /// `crate::origin::output_auth_gate`/`crate::origin::admin::admin_auth_gate`,
    /// which challenge via `Verifier::challenge_for`, not `Verifier::challenge`,
    /// specifically so an expired nonce gets `stale=true`).
    Digest {
        /// Account username.
        username: String,
        /// Account password.
        password: String,
    },
    /// Bearer (RFC 6750) — token compared in constant time.
    Bearer {
        /// The opaque bearer token.
        token: String,
    },
    /// Reverse-proxy forwarded-auth (issue #663 extensibility wave part 1,
    /// `broadcast_auth::Verifier::forwarded_from`): trusts that a fronting
    /// reverse proxy has already authenticated the caller and forwards the
    /// authenticated username in `user_header`. Authenticated iff that
    /// header is present and non-empty; unlike Basic/Digest/Bearer there is
    /// no credential configured here at all and no `WWW-Authenticate`
    /// challenge/response round-trip a direct client could answer.
    ///
    /// # Trust assumption
    ///
    /// **The proxy must strip any client-supplied copies of `user_header`
    /// (and `forwarded_for_header`, if set) before forwarding.** multimux
    /// performs no such stripping, but it only honours `user_header` from a
    /// peer listed in `trusted_proxies` (default: loopback), so a client
    /// reaching the origin directly cannot forge it.
    Forwarded {
        /// Header naming the proxy-authenticated username. Defaults to
        /// `"X-Forwarded-User"` when omitted.
        #[serde(default = "default_forwarded_user_header")]
        user_header: String,
        /// Header the proxy uses to forward the original client's address,
        /// read back for observability (tracing) only — never used for any
        /// trust decision. Defaults to `Some("X-Forwarded-For")`; set to
        /// `null` to disable reading it at all.
        #[serde(default = "default_forwarded_for_header")]
        forwarded_for_header: Option<String>,
        /// IPs and CIDR blocks (`"10.0.0.0/8"`, `"192.0.2.7"`, `"::1"`) of the
        /// reverse proxies allowed to set `user_header`. A request whose
        /// transport peer is not listed is `401` even with the header set;
        /// IPv4-mapped IPv6 peers match their IPv4 block. Omitted (`null`)
        /// means loopback only (`127.0.0.0/8` and `::1`), so a proxy on the
        /// same host needs no configuration. An explicit list must not be
        /// empty.
        #[serde(default)]
        trusted_proxies: Option<Vec<String>>,
    },
    /// HMAC signed-URL (issue #747, `broadcast_auth::Verifier::signed_url`):
    /// a CDN-style, short-lived, tamper-proof token carried in the request's
    /// own query string (`?exp=...&kid=...&sig=...[&ip=...]`) — no
    /// `Authorization` header at all, so a player can fetch segments/parts
    /// without carrying a credential. `keys` is the full set of currently
    /// valid `(kid, secret)` pairs; listing more than one lets keys rotate
    /// without invalidating URLs already handed out under an older
    /// (still-listed) key. A token covers the method, the path and every query
    /// parameter, so a catch-up URL is signed with its own parameters, e.g.
    /// `keys.sign("k", "GET", "/cam1/catchup.m3u8", &[("program", "7"), ("window_secs", "60")], exp, None)`.
    /// See `broadcast_auth::signed_url` for the wire
    /// form and canonical string a token is minted against.
    ///
    /// JSON: `{ "scheme": "signed_url", "keys": [{ "kid": "...", "secret":
    /// "..." }, ...] }`.
    SignedUrl {
        /// The currently valid signing keys. Each `secret` must be at least
        /// `broadcast_auth::SignedUrlKeySet::MIN_SECRET_LEN` (32) bytes —
        /// checked at config `validate()` time, not per-request.
        keys: Vec<SignedUrlKeySpec>,
    },
    /// External output-auth scheme resolved at runtime via
    /// [`crate::registry::SchemeRegistry`] (issue #663 external scheme
    /// plugin registry) — the escape hatch that lets a third-party crate add
    /// a new server-side output-auth scheme without editing this crate.
    /// `type_tag` selects the registered factory; `params` is passed
    /// opaquely to it. JSON: `{ "scheme": "custom", "type_tag": "hmac",
    /// "params": { ... } }`.
    Custom {
        /// Selects the registered factory in
        /// [`crate::registry::SchemeRegistry`] that builds this
        /// `broadcast_auth::Verifier`.
        type_tag: String,
        /// Opaque config passed to the registered factory verbatim — may
        /// carry external-scheme credentials, so it is always redacted (as
        /// `"<params>"`) in `Debug`, never rendered.
        #[serde(default)]
        params: serde_json::Value,
    },
}

/// One HMAC signed-URL key (issue #747): a `kid` (key id, selects this entry
/// out of [`OutputAuthSpec::SignedUrl`]'s `keys`) and its `secret`, taken as
/// this string's raw UTF-8 bytes (the same convention `AuthSpec`/
/// `OutputAuthSpec`'s other secret fields use — a plain config string, not a
/// separately-encoded byte blob).
#[derive(Clone, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
#[non_exhaustive]
pub struct SignedUrlKeySpec {
    /// The key id a token's `kid` query parameter selects.
    pub kid: String,
    /// The HMAC secret, as raw UTF-8 bytes — must be at least
    /// `broadcast_auth::SignedUrlKeySet::MIN_SECRET_LEN` (32) bytes.
    pub secret: String,
}

impl SignedUrlKeySpec {
    /// Build a signed-URL key from its id and secret.
    #[must_use]
    pub fn new(kid: String, secret: String) -> Self {
        Self { kid, secret }
    }
}

/// Manual `Debug` (rather than `#[derive(Debug)]`): `secret` must never
/// render verbatim; `kid` is not secret and renders as-is.
impl std::fmt::Debug for SignedUrlKeySpec {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SignedUrlKeySpec")
            .field("kid", &self.kid)
            .field("secret", &"***")
            .finish()
    }
}

/// [`OutputAuthSpec::Forwarded`]'s default `user_header` when the config
/// omits the field.
fn default_forwarded_user_header() -> String {
    "X-Forwarded-User".to_string()
}

/// [`OutputAuthSpec::Forwarded`]'s default `forwarded_for_header` when the
/// config omits the field (`null` explicitly disables it instead).
fn default_forwarded_for_header() -> Option<String> {
    Some("X-Forwarded-For".to_string())
}

/// Manual `Debug` (rather than `#[derive(Debug)]`): the Basic/Digest/Bearer
/// variants each carry a secret (`password`/`token`) that must never render
/// verbatim; `Forwarded`'s header names aren't secret and render as-is.
impl std::fmt::Debug for OutputAuthSpec {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            OutputAuthSpec::Basic { username, .. } => f
                .debug_struct("Basic")
                .field("username", username)
                .field("password", &"***")
                .finish(),
            OutputAuthSpec::Digest { username, .. } => f
                .debug_struct("Digest")
                .field("username", username)
                .field("password", &"***")
                .finish(),
            OutputAuthSpec::Bearer { .. } => {
                f.debug_struct("Bearer").field("token", &"***").finish()
            }
            OutputAuthSpec::Forwarded {
                user_header,
                forwarded_for_header,
                trusted_proxies,
            } => f
                .debug_struct("Forwarded")
                .field("user_header", user_header)
                .field("forwarded_for_header", forwarded_for_header)
                .field("trusted_proxies", trusted_proxies)
                .finish(),
            OutputAuthSpec::SignedUrl { keys } => f
                .debug_struct("SignedUrl")
                .field(
                    "kids",
                    &keys.iter().map(|k| k.kid.as_str()).collect::<Vec<_>>(),
                )
                .finish(),
            OutputAuthSpec::Custom { type_tag, .. } => f
                .debug_struct("Custom")
                .field("type_tag", type_tag)
                .field("params", &"<params>")
                .finish(),
        }
    }
}

impl OutputAuthSpec {
    /// Builds the [`broadcast_auth::Verifier`] this spec configures —
    /// Basic/Digest/Bearer via a [`Credentials`] + `realm` (the scheme is
    /// preserved exactly: unlike [`AuthSpec::to_credentials`], this is the
    /// server side, so it must issue the challenge for the scheme it was
    /// actually configured with, not whichever the client's challenge
    /// implies); `Forwarded` via [`broadcast_auth::Verifier::forwarded_from`]
    /// (no credential/challenge round-trip at all — see that variant's
    /// trust-assumption docs); `SignedUrl` via
    /// [`broadcast_auth::Verifier::signed_url`].
    ///
    /// `SignedUrl`'s `broadcast_auth::SignedUrlKeySet::new` call is
    /// infallible *here*: [`Self::validate`] already enforces every key's
    /// minimum secret length before this is ever called (see
    /// [`Config::validate`]'s call site, always before any `build_verifier`
    /// call) — the `.expect` below documents that invariant rather than
    /// re-deriving a `Result` this method's signature (matching every other
    /// builtin scheme) doesn't carry.
    pub(crate) fn build_verifier(&self, realm: &str) -> Result<broadcast_auth::Verifier> {
        let auth_error = |e: broadcast_auth::Error| MultimuxError::Auth(e);
        Ok(match self {
            OutputAuthSpec::Basic { username, password } => broadcast_auth::Verifier::new(
                Credentials::Basic {
                    username: username.clone(),
                    password: password.clone(),
                },
                realm,
            )
            .map_err(auth_error)?,
            OutputAuthSpec::Digest { username, password } => broadcast_auth::Verifier::digest(
                username.clone(),
                password.clone(),
                realm,
                crate::config::DEFAULT_DIGEST_LIMITS,
                jiff::Timestamp::now,
            )
            .map_err(auth_error)?,
            OutputAuthSpec::Bearer { token } => {
                broadcast_auth::Verifier::new(Credentials::bearer(token.clone()), realm)
                    .map_err(auth_error)?
            }
            OutputAuthSpec::Forwarded {
                user_header,
                forwarded_for_header,
                trusted_proxies,
            } => {
                let proxies = match trusted_proxies {
                    Some(entries) => entries
                        .iter()
                        .map(|entry| {
                            entry
                                .parse()
                                .expect("trusted_proxies entries are checked by validate()")
                        })
                        .collect(),
                    None => broadcast_auth::TrustedProxy::loopback(),
                };
                broadcast_auth::Verifier::forwarded_from(
                    user_header.clone(),
                    forwarded_for_header.clone(),
                    proxies,
                )
            }
            OutputAuthSpec::SignedUrl { keys } => {
                let key_pairs = keys
                    .iter()
                    .map(|k| (k.kid.clone(), k.secret.clone().into_bytes()));
                let keyset = broadcast_auth::SignedUrlKeySet::new(key_pairs).expect(
                    "OutputAuthSpec::validate already enforces the minimum signed-url secret \
                     length before build_verifier is ever called",
                );
                broadcast_auth::Verifier::signed_url(keyset, jiff::Timestamp::now)
            }
            OutputAuthSpec::Custom { .. } => unreachable!(
                "OutputAuthSpec::Custom cannot build a Verifier without a SchemeRegistry — \
                 crate::Server resolves it via `registry.auth(type_tag)` \
                 before this method is ever called on a Custom variant"
            ),
        })
    }

    /// Rejects an empty `username`/`token`/`user_header` (an empty `password`
    /// is left unvalidated, mirroring [`validate_auth`]); an explicitly-set
    /// but empty `forwarded_for_header` is also rejected (use `null` to
    /// disable it instead of an empty string). `SignedUrl` additionally
    /// rejects an empty `keys` list, an empty `kid`, and any `secret` shorter
    /// than `broadcast_auth::SignedUrlKeySet::MIN_SECRET_LEN` — checked here,
    /// at config-load time, so [`Self::build_verifier`] never has to.
    fn validate(&self) -> Result<()> {
        match self {
            OutputAuthSpec::Basic { username, .. } | OutputAuthSpec::Digest { username, .. }
                if username.is_empty() =>
            {
                Err(invalid(
                    ConfigField::OutputAuthUsername,
                    "must not be empty",
                ))
            }
            OutputAuthSpec::Bearer { token } if token.trim().is_empty() => Err(invalid(
                ConfigField::OutputAuthToken,
                "must not be empty or blank",
            )),
            OutputAuthSpec::Forwarded { user_header, .. } if user_header.is_empty() => Err(
                invalid(ConfigField::OutputAuthUserHeader, "must not be empty"),
            ),
            OutputAuthSpec::Forwarded {
                forwarded_for_header: Some(header),
                ..
            } if header.is_empty() => Err(invalid(
                ConfigField::OutputAuthForwardedForHeader,
                "must not be empty (use null to disable)",
            )),
            OutputAuthSpec::Forwarded {
                trusted_proxies: Some(proxies),
                ..
            } => {
                if proxies.is_empty() {
                    return Err(invalid(
                        ConfigField::OutputAuthTrustedProxies,
                        "must not be empty (omit it for loopback only)",
                    ));
                }
                for entry in proxies {
                    if let Err(e) = entry.parse::<broadcast_auth::TrustedProxy>() {
                        return Err(invalid(
                            ConfigField::OutputAuthTrustedProxies,
                            e.to_string(),
                        ));
                    }
                }
                Ok(())
            }
            OutputAuthSpec::SignedUrl { keys } if keys.is_empty() => {
                Err(invalid(ConfigField::OutputAuthKeys, "must not be empty"))
            }
            OutputAuthSpec::SignedUrl { keys } => {
                for key in keys {
                    if key.kid.is_empty() {
                        return Err(invalid(ConfigField::OutputAuthKeysKid, "must not be empty"));
                    }
                    if key.secret.len() < broadcast_auth::SignedUrlKeySet::MIN_SECRET_LEN {
                        return Err(invalid(
                            ConfigField::OutputAuthKeysSecret,
                            format!(
                                "must be at least {} bytes, got {}",
                                broadcast_auth::SignedUrlKeySet::MIN_SECRET_LEN,
                                key.secret.len()
                            ),
                        ));
                    }
                }
                Ok(())
            }
            _ => Ok(()),
        }
    }
}

/// Runtime admin API configuration (issue #749) — opt-in: omit this field
/// entirely (the default, `None`) and no admin listener is ever bound, no
/// admin route ever exists. See [`crate::origin::admin`]'s module doc for
/// the full design (add/remove/list routes + reload without restarting the
/// origin) and this crate's README for the security posture.
///
/// # Two hard rules, both enforced structurally
///
/// - **Separate listener.** [`Self::bind`] must differ from
///   [`Config::bind`] (the media listener) — [`Config::validate`] rejects a
///   config where they're equal. The admin API must never be reachable on
///   the public media port.
/// - **Mandatory auth.** [`Self::auth`] is a plain [`OutputAuthSpec`], not
///   `Option<OutputAuthSpec>` — a config that enables the admin API without
///   naming a scheme fails to *deserialize* (a missing required field),
///   before the process ever binds a socket. There is no way to start the
///   admin listener unauthenticated.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
#[non_exhaustive]
pub struct AdminSpec {
    /// `host:port` the admin HTTP API binds. Must differ from
    /// [`Config::bind`] — see this struct's own docs.
    pub bind: String,
    /// Mandatory auth gating every admin request. Reuses [`OutputAuthSpec`]
    /// (the same scheme set that gates media output routes) rather than a
    /// parallel type, since the shape (Basic/Digest/Bearer/Forwarded/Custom)
    /// is identical; this is a *separate* [`broadcast_auth::Verifier`]
    /// instance from [`Config::output_auth`], so the admin credential can
    /// (and should) differ from whatever gates media playback.
    pub auth: OutputAuthSpec,
    /// Filesystem roots a route accepted by the admin API may read from and
    /// write under: [`InputSpec::File`]'s `path`, an `@path` RTP/WHIP `sdp`
    /// reference, and an enabled [`DvrConfig::archive_root`]. Empty (the
    /// default) leaves the admin API's filesystem access unconfined — the
    /// admin caller is trusted with it — and is documented here so that
    /// boundary is explicit rather than accidental. A non-empty list confines
    /// all three, canonicalising each path (or, for a path not created yet,
    /// its nearest existing parent) and requiring it to start with one of
    /// these roots; every root must exist. The same roots apply to routes
    /// added at runtime and to `POST /admin/reload`.
    #[serde(default)]
    pub allowed_roots: Vec<String>,
}

impl AdminSpec {
    /// Build the admin API configuration from its bind address and mandatory
    /// auth.
    #[must_use]
    pub fn new(bind: String, auth: OutputAuthSpec) -> Self {
        Self {
            bind,
            auth,
            allowed_roots: Vec::new(),
        }
    }

    /// Confine the admin API's filesystem access to `roots` — see
    /// [`Self::allowed_roots`].
    #[must_use]
    pub fn with_allowed_roots(mut self, roots: Vec<String>) -> Self {
        self.allowed_roots = roots;
        self
    }

    /// [`Self::allowed_roots`] canonicalised, so a confinement check compares
    /// real paths (no `..` or symlink escape). Every root must exist.
    pub(crate) fn resolved_allowed_roots(&self) -> Result<Vec<std::path::PathBuf>> {
        self.allowed_roots
            .iter()
            .map(|root| {
                std::path::Path::new(root).canonicalize().map_err(|e| {
                    invalid(
                        ConfigField::AdminAllowedRoots,
                        format!("{root:?} cannot be resolved: {e}"),
                    )
                })
            })
            .collect()
    }

    /// Reject a route whose local paths leave [`Self::allowed_roots`].
    pub(crate) fn check_route_paths(&self, route: &Route) -> Result<()> {
        check_route_paths(&self.resolved_allowed_roots()?, route)
    }
}

/// Reject a route whose local filesystem paths leave `roots` (already
/// canonicalised). An empty `roots` accepts every route: unconfined is the
/// documented default.
pub(crate) fn check_route_paths(roots: &[std::path::PathBuf], route: &Route) -> Result<()> {
    if roots.is_empty() {
        return Ok(());
    }
    let mut paths: Vec<(&std::path::Path, ConfigField)> = Vec::new();
    match &route.input {
        InputSpec::File { path, .. } => {
            paths.push((std::path::Path::new(path), ConfigField::RoutesInputPath));
        }
        InputSpec::Rtp { sdp, .. } => {
            if let Some(path) = sdp.strip_prefix('@') {
                paths.push((std::path::Path::new(path), ConfigField::RoutesInputSdp));
            }
        }
        InputSpec::Rtsp { tls, .. } => paths.extend(
            tls.files()
                .map(|(path, key)| (std::path::Path::new(path), input_tls_field(key))),
        ),
        _ => {}
    }
    for output in &route.outputs {
        let certificate = match output {
            OutputKind::RtspPush { tls, .. } | OutputKind::RtmpPush { tls, .. } => {
                paths.extend(
                    tls.files()
                        .map(|(path, key)| (std::path::Path::new(path), output_tls_field(key))),
                );
                None
            }
            OutputKind::DashifPush(spec) => spec.client_certificate.as_ref(),
            OutputKind::DashifCmafPush(spec) => spec.client_certificate.as_ref(),
            _ => None,
        };
        let files = certificate
            .into_iter()
            .flat_map(ClientCertificateSpec::files);
        paths.extend(files.map(|path| {
            (
                std::path::Path::new(path),
                ConfigField::RoutesOutputsClientCertificate,
            )
        }));
    }
    if route.dvr.enabled {
        paths.push((
            std::path::Path::new(&route.dvr.archive_root),
            ConfigField::ArchiveRoot,
        ));
    }
    for (path, field) in paths {
        let resolved = resolve_for_confinement(path).ok_or_else(|| {
            invalid(
                field,
                format!("{path:?} cannot be resolved for the allowed_roots check"),
            )
        })?;
        if !roots.iter().any(|root| resolved.starts_with(root)) {
            return Err(invalid(
                field,
                format!("{path:?} is outside admin.allowed_roots (resolved to {resolved:?})"),
            ));
        }
    }
    Ok(())
}

/// How many links to a missing target one path may lead through.
const MAX_MISSING_LINKS: usize = 40;

/// `path` canonicalised, or — for a path that does not exist yet or cannot
/// be reached, such as a DVR archive root or a file on a disk that is not
/// mounted — its nearest existing parent canonicalised with the missing
/// components appended, so it cannot escape a root through `..`, a symlinked
/// parent or a link to a missing target.
fn resolve_for_confinement(path: &std::path::Path) -> Option<std::path::PathBuf> {
    let mut absolute = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir().ok()?.join(path)
    };
    for _ in 0..=MAX_MISSING_LINKS {
        let mut missing = Vec::new();
        let mut existing = absolute.as_path();
        while existing.symlink_metadata().is_err() {
            missing.push(existing.file_name()?);
            existing = existing.parent()?;
        }
        let missing = missing.into_iter().rev();
        if let Ok(mut resolved) = existing.canonicalize() {
            resolved.extend(missing);
            return Some(resolved);
        }
        let mut target = existing.parent()?.join(existing.read_link().ok()?);
        target.extend(missing);
        absolute = target;
    }
    None
}

impl InputSpec {
    /// What the text of this input's failures must not show.
    pub(crate) fn secrets(&self) -> crate::redact::SourceSecrets {
        fn strings(value: &serde_json::Value, into: &mut Vec<String>) {
            match value {
                serde_json::Value::String(text) => into.push(text.clone()),
                serde_json::Value::Array(items) => items.iter().for_each(|v| strings(v, into)),
                serde_json::Value::Object(map) => map.values().for_each(|v| strings(v, into)),
                _ => {}
            }
        }
        let secrets = crate::redact::SourceSecrets::default();
        match self {
            InputSpec::Rtsp { url, auth, .. }
            | InputSpec::TsHttp { url, auth }
            | InputSpec::HlsPull { url, auth }
            | InputSpec::DashPull { url, auth, .. }
            | InputSpec::SmoothPull { url, auth } => {
                let secrets = secrets.with_url(url);
                match auth {
                    Some(AuthSpec::Password { username, password }) => {
                        secrets.with_words([username, password])
                    }
                    Some(AuthSpec::Bearer { bearer_token }) => secrets.with_words([bearer_token]),
                    None => secrets,
                }
            }
            InputSpec::Rtmp { stream_key, .. } => secrets.with_words(stream_key),
            InputSpec::Srt {
                remote,
                stream_id,
                encryption,
                ..
            } => remote
                .iter()
                .fold(secrets, |secrets, url| secrets.with_url(url))
                .with_words(stream_id)
                .with_words(&encryption.passphrase),
            InputSpec::Custom { params, .. } => {
                let mut texts = Vec::new();
                strings(params, &mut texts);
                let (urls, words): (Vec<String>, Vec<String>) =
                    texts.into_iter().partition(|text| text.contains("://"));
                urls.iter()
                    .fold(secrets, |secrets, url| secrets.with_url(url))
                    .with_words(&words)
            }
            _ => secrets,
        }
    }
}

/// Manual `Debug` (rather than `#[derive(Debug)]`): [`InputSpec::Rtsp`]'s
/// `url` may carry a live camera's `user:pass@` userinfo, so it must never
/// render verbatim; the UDP variants carry no secret but get a tidy summary
/// (the SDP body's length rather than its full text, which can be sizeable).
impl std::fmt::Debug for InputSpec {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            InputSpec::Rtsp {
                url,
                auth,
                rtsp_version,
                tls,
            } => f
                .debug_struct("Rtsp")
                .field("url", &crate::redact::redact_url(url))
                .field("auth", auth)
                .field("rtsp_version", rtsp_version)
                .field("tls", tls)
                .finish(),
            InputSpec::Rtp {
                addr,
                sdp,
                multicast_group,
                socket,
            } => f
                .debug_struct("Rtp")
                .field("addr", addr)
                .field("sdp_len", &sdp.len())
                .field("multicast_group", multicast_group)
                .field("socket", socket)
                .finish(),
            InputSpec::TsUdp {
                addr,
                multicast_group,
                socket,
            } => f
                .debug_struct("TsUdp")
                .field("addr", addr)
                .field("multicast_group", multicast_group)
                .field("socket", socket)
                .finish(),
            InputSpec::TsHttp { url, auth } => f
                .debug_struct("TsHttp")
                .field("url", &crate::redact::redact_url(url))
                .field("auth", auth)
                .finish(),
            InputSpec::HlsPull { url, auth } => f
                .debug_struct("HlsPull")
                .field("url", &crate::redact::redact_url(url))
                .field("auth", auth)
                .finish(),
            InputSpec::DashPull {
                url,
                auth,
                allow_cross_origin,
            } => f
                .debug_struct("DashPull")
                .field("url", &crate::redact::redact_url(url))
                .field("auth", auth)
                .field("allow_cross_origin", allow_cross_origin)
                .finish(),
            InputSpec::SmoothPull { url, auth } => f
                .debug_struct("SmoothPull")
                .field("url", &crate::redact::redact_url(url))
                .field("auth", auth)
                .finish(),
            InputSpec::Rtmp {
                listen,
                app,
                stream_key,
            } => f
                .debug_struct("Rtmp")
                .field("listen", listen)
                .field("app", app)
                .field("stream_key", &stream_key.as_ref().map(|_| "***"))
                .finish(),
            #[cfg(feature = "whip")]
            InputSpec::Whip { listen } => f.debug_struct("Whip").field("listen", listen).finish(),
            InputSpec::DashifIngest {
                listen,
                publishing_point,
                auth,
                max_object_bytes,
                body_timeout_secs,
            } => f
                .debug_struct("DashifIngest")
                .field("listen", listen)
                .field("publishing_point", publishing_point)
                .field("auth", auth)
                .field("max_object_bytes", max_object_bytes)
                .field("body_timeout_secs", body_timeout_secs)
                .finish(),
            InputSpec::DashifInterface2 {
                listen,
                publishing_point,
                auth,
                max_object_bytes,
                max_stored_objects,
                max_stored_bytes,
                on_full,
                body_timeout_secs,
                max_in_flight_bytes,
            } => f
                .debug_struct("DashifInterface2")
                .field("listen", listen)
                .field("publishing_point", publishing_point)
                .field("auth", auth)
                .field("max_object_bytes", max_object_bytes)
                .field("max_stored_objects", max_stored_objects)
                .field("max_stored_bytes", max_stored_bytes)
                .field("on_full", on_full)
                .field("body_timeout_secs", body_timeout_secs)
                .field("max_in_flight_bytes", max_in_flight_bytes)
                .finish(),
            InputSpec::Srt {
                listen,
                remote,
                stream_id,
                latency,
                socket,
                encryption,
            } => f
                .debug_struct("Srt")
                .field("listen", listen)
                .field("remote", remote)
                .field("stream_id", stream_id)
                .field("latency", latency)
                .field("socket", socket)
                .field("encryption", encryption)
                .finish(),
            InputSpec::Custom { type_tag, .. } => f
                .debug_struct("Custom")
                .field("type_tag", type_tag)
                .field("params", &"<params>")
                .finish(),
            InputSpec::File { path, loop_file } => f
                .debug_struct("File")
                .field("path", path)
                .field("loop_file", loop_file)
                .finish(),
        }
    }
}

impl InputSpec {
    /// Validates this input's fields in isolation (no I/O — reachability is
    /// checked at connect time, not here): an RTSP URL must parse with an
    /// `rtsp`/`rtsps` scheme; a UDP `addr` must parse as a socket address; a
    /// `multicast_group`, if present, must be a multicast IP; an [`Rtp`]
    /// input's `sdp` must be non-empty, and — unless it's an `@path`
    /// reference (existence checked at connect time) — parseable SDP.
    ///
    /// [`Rtp`]: InputSpec::Rtp
    fn validate(&self) -> Result<()> {
        match self {
            InputSpec::Rtsp { url, auth, tls, .. } => {
                validate_rtsp_url(url)?;
                tls.validate(url, crate::push::rtsp::RTSPS_SCHEME, input_tls_field)?;
                validate_auth(auth)
            }
            InputSpec::Rtp {
                addr,
                sdp,
                multicast_group,
                socket,
            } => {
                validate_udp_addr(addr)?;
                validate_sdp(sdp)?;
                socket.validate()?;
                if let Some(group) = multicast_group {
                    validate_multicast_group(group)?;
                }
                Ok(())
            }
            InputSpec::TsUdp {
                addr,
                multicast_group,
                socket,
            } => {
                validate_udp_addr(addr)?;
                socket.validate()?;
                if let Some(group) = multicast_group {
                    validate_multicast_group(group)?;
                }
                Ok(())
            }
            InputSpec::TsHttp { url, auth } => {
                validate_http_url(url)?;
                validate_auth(auth)
            }
            InputSpec::HlsPull { url, auth } => {
                validate_http_url(url)?;
                validate_auth(auth)
            }
            InputSpec::DashPull { url, auth, .. } => {
                validate_http_url(url)?;
                validate_auth(auth)
            }
            InputSpec::SmoothPull { url, auth } => {
                validate_http_url(url)?;
                validate_auth(auth)
            }
            InputSpec::Rtmp { listen, .. } => validate_listen_addr(listen),
            #[cfg(feature = "whip")]
            InputSpec::Whip { listen } => validate_listen_addr(listen),
            InputSpec::DashifIngest {
                listen,
                publishing_point,
                auth,
                max_object_bytes,
                body_timeout_secs,
            } => validate_dashif_listener(
                listen,
                publishing_point,
                auth.as_ref(),
                *max_object_bytes,
                *body_timeout_secs,
            ),
            InputSpec::DashifInterface2 {
                listen,
                publishing_point,
                auth,
                max_object_bytes,
                max_stored_objects,
                max_stored_bytes,
                body_timeout_secs,
                max_in_flight_bytes,
                ..
            } => {
                validate_dashif_listener(
                    listen,
                    publishing_point,
                    auth.as_ref(),
                    *max_object_bytes,
                    *body_timeout_secs,
                )?;
                validate_interface2_stores(
                    *max_stored_objects,
                    *max_stored_bytes,
                    *max_in_flight_bytes,
                )
            }
            InputSpec::Srt {
                listen,
                remote,
                socket,
                encryption,
                ..
            } => {
                socket.to_srt_options(ConfigField::RoutesInputRecvBufferBytes)?;
                encryption
                    .resolve()
                    .map_err(|(key, reason)| invalid(input_srt_field(key), reason))?;
                validate_srt_endpoint(listen.as_deref(), remote.as_deref())
            }
            // Always structurally valid: the registered factory (resolved at
            // `crate::Server` time, not here) validates
            // `params` itself.
            InputSpec::Custom { .. } => Ok(()),
            // Path existence/reachability is checked at connect time, not
            // here; only the empty path is rejected at validate time (an
            // empty path is always invalid and would otherwise spin the
            // supervisor's retry forever).
            InputSpec::File { path, .. } => {
                if path.trim().is_empty() {
                    Err(invalid(
                        ConfigField::RoutesInputPath,
                        "file input path must not be empty",
                    ))
                } else {
                    Ok(())
                }
            }
        }
    }
}

impl InputSpec {
    /// Whether the input delivers its tracks together as they are made: a
    /// multiplex or a session received as it is sent. The inputs that fetch
    /// or receive each track in pieces of its own (HLS, DASH, Smooth, DASH-IF
    /// ingest) and those that read at their own pace do not.
    pub(crate) fn is_live_multiplex(&self) -> bool {
        match self {
            InputSpec::Rtsp { .. }
            | InputSpec::Rtp { .. }
            | InputSpec::TsUdp { .. }
            | InputSpec::TsHttp { .. }
            | InputSpec::Rtmp { .. }
            | InputSpec::Srt { .. } => true,
            #[cfg(feature = "whip")]
            InputSpec::Whip { .. } => true,
            InputSpec::HlsPull { .. }
            | InputSpec::DashPull { .. }
            | InputSpec::SmoothPull { .. }
            | InputSpec::DashifIngest { .. }
            | InputSpec::DashifInterface2 { .. }
            | InputSpec::Custom { .. }
            | InputSpec::File { .. } => false,
        }
    }

    /// The `listen` address of an ingest listener that admits a publisher
    /// with no authentication: an RTMP route without a `stream_key`, a WHIP
    /// route (no ingest auth), or a listener-mode SRT route without a
    /// `passphrase`.
    /// `None` for every other input.
    pub(crate) fn open_ingest_listen(&self) -> Option<&str> {
        match self {
            InputSpec::Rtmp {
                listen,
                stream_key: None,
                ..
            } => Some(listen),
            #[cfg(feature = "whip")]
            InputSpec::Whip { listen } => Some(listen),
            InputSpec::DashifIngest { listen, auth, .. }
            | InputSpec::DashifInterface2 { listen, auth, .. } => {
                if auth.is_none() {
                    Some(listen)
                } else {
                    None
                }
            }
            InputSpec::Srt {
                listen: Some(listen),
                encryption,
                ..
            } if !encryption.is_on() => Some(listen),
            _ => None,
        }
    }
}

/// Whether `listen` (a `host:port` socket address) is a loopback address. An
/// unparseable address is not loopback (validation reports it separately).
fn listen_is_loopback(listen: &str) -> bool {
    listen
        .parse::<SocketAddr>()
        .is_ok_and(|addr| addr.ip().is_loopback())
}

/// An RTSP URL must parse and use the `rtsp`/`rtsps` scheme (RFC 2326 §1 /
/// IANA).
fn validate_rtsp_url(url: &str) -> Result<()> {
    let parsed = url::Url::parse(url).map_err(|e| {
        invalid(
            ConfigField::RoutesInputUrl,
            format!("bad rtsp(s) URL {:?}: {e}", crate::redact::redact_url(url)),
        )
    })?;
    match parsed.scheme() {
        "rtsp" | "rtsps" => Ok(()),
        other => Err(invalid(
            ConfigField::RoutesInputUrl,
            format!("scheme must be rtsp or rtsps, got {other:?}"),
        )),
    }
}

/// A TS-over-HTTP/HLS-pull URL must parse and use the `http`/`https` scheme.
fn validate_http_url(url: &str) -> Result<()> {
    let parsed = url::Url::parse(url).map_err(|e| {
        invalid(
            ConfigField::RoutesInputUrl,
            format!("bad http(s) URL {:?}: {e}", crate::redact::redact_url(url)),
        )
    })?;
    match parsed.scheme() {
        "http" | "https" => Ok(()),
        other => Err(invalid(
            ConfigField::RoutesInputUrl,
            format!("scheme must be http or https, got {other:?}"),
        )),
    }
}

/// An `rtsp_push` output URL: must parse, use the `rtsp` scheme (or `rtsps`
/// in a build with the `tls` feature), and
/// name a host (a cannot-be-a-base URL such as `rtsp:cam` parses but has no
/// authority, and the push transport cannot build a control URL or a dial
/// address from it). Returns a plain reason string so the caller can attach
/// the `routes.outputs[].url` field.
pub(crate) fn validate_rtsp_push_url(url: &str) -> std::result::Result<(), String> {
    let parsed = url::Url::parse(url).map_err(|e| {
        format!(
            "bad rtsp(s) push URL {:?}: {e}",
            crate::redact::redact_destination(url)
        )
    })?;
    match parsed.scheme() {
        "rtsp" => {}
        crate::push::rtsp::RTSPS_SCHEME if cfg!(feature = "tls") => {}
        crate::push::rtsp::RTSPS_SCHEME => {
            return Err(crate::push::rtsp::RtspConnectError::TlsNotBuilt.to_string());
        }
        other => return Err(format!("scheme must be rtsp or rtsps, got {other:?}")),
    }
    if parsed.host_str().is_none() {
        return Err(format!(
            "rtsp push URL {:?} has no host (expected `rtsp://host[:port]/path`)",
            crate::redact::redact_destination(url)
        ));
    }
    Ok(())
}

/// A config-supplied [`AuthSpec`], if present, must not carry an empty
/// `username`/`bearer_token` (an empty `password` is left unvalidated — some
/// devices genuinely use a blank password). `None` (no config auth — the
/// route falls back to URL userinfo, if any) always passes.
fn validate_auth(auth: &Option<AuthSpec>) -> Result<()> {
    match auth {
        None => Ok(()),
        Some(AuthSpec::Password { username, .. }) if username.is_empty() => Err(invalid(
            ConfigField::RoutesInputAuthUsername,
            "must not be empty",
        )),
        Some(AuthSpec::Bearer { bearer_token }) if bearer_token.trim().is_empty() => Err(invalid(
            ConfigField::RoutesInputAuthBearerToken,
            "must not be empty or blank",
        )),
        Some(_) => Ok(()),
    }
}

/// [`Config::playlist_name`] must be non-empty, end in `.m3u8`, and contain
/// no path separator (it names a single path segment under `/{stream}/`, not
/// a sub-path) — issue #663 "configurable `playlist_name`".
fn validate_playlist_name(name: &str) -> Result<()> {
    if name.is_empty() {
        return Err(invalid(ConfigField::PlaylistName, "must not be empty"));
    }
    if !name.ends_with(".m3u8") {
        return Err(invalid(
            ConfigField::PlaylistName,
            format!("must end in .m3u8, got {name:?}"),
        ));
    }
    if name.contains('/') {
        return Err(invalid(
            ConfigField::PlaylistName,
            format!("must not contain a slash, got {name:?}"),
        ));
    }
    // `HlsOutput::manifest_routes` mounts `master.m3u8` and `playlist_name`
    // as two separate axum routes on the same per-stream router; the same
    // name for both would panic axum at router-build time (a route
    // conflict) rather than fail with a clean config error, so reject it
    // here instead.
    if name == "master.m3u8" {
        return Err(invalid(
            ConfigField::PlaylistName,
            "must not be \"master.m3u8\" (that name is the master playlist route)",
        ));
    }
    if name == "iframe.m3u8" {
        return Err(invalid(
            ConfigField::PlaylistName,
            "must not be \"iframe.m3u8\" (that name is the I-frame playlist route)",
        ));
    }
    Ok(())
}

/// A UDP bind address must parse as `host:port`.
fn validate_udp_addr(addr: &str) -> Result<()> {
    addr.parse::<SocketAddr>().map(|_| ()).map_err(|e| {
        invalid(
            ConfigField::RoutesInputAddr,
            format!("bad UDP address {addr:?}: {e}"),
        )
    })
}

fn default_dashif_publishing_point() -> String {
    "/".to_string()
}

/// The listener settings both DASH-IF ingest inputs share: the listen
/// address, the publishing point, the auth spec, the object cap and the
/// body deadline.
fn validate_dashif_listener(
    listen: &str,
    publishing_point: &str,
    auth: Option<&OutputAuthSpec>,
    max_object_bytes: Option<u64>,
    body_timeout_secs: Option<f64>,
) -> Result<()> {
    validate_listen_addr(listen)?;
    let reason = if !publishing_point.starts_with('/') {
        Some("must start with '/'")
    } else if publishing_point.contains('?') {
        Some("must not contain '?'")
    } else if publishing_point.contains("//") {
        Some("must not contain '//'")
    } else {
        None
    };
    if let Some(reason) = reason {
        return Err(invalid(ConfigField::RoutesInputPublishingPoint, reason));
    }
    if let Some(spec) = auth {
        spec.validate()?;
    }
    if let Some(n) = max_object_bytes {
        let reason = if n == 0 {
            Some("must be greater than zero")
        } else if n > MAX_OBJECT_BYTES {
            Some("must not exceed 1 GiB")
        } else {
            None
        };
        if let Some(reason) = reason {
            return Err(invalid(ConfigField::RoutesInputMaxObjectBytes, reason));
        }
    }
    if let Some(t) = body_timeout_secs
        && (t <= 0.0 || Duration::try_from_secs_f64(t).is_err())
    {
        return Err(invalid(
            ConfigField::RoutesInputBodyTimeoutSecs,
            "must be finite, greater than zero and within range",
        ));
    }
    Ok(())
}

/// What a full DASH-IF Interface-2 store does (`on_full`), mirroring
/// `dash_runtime::ingest::interface2::receiver::StoreFull`.
#[non_exhaustive]
#[derive(Clone, Copy, Debug, Default, Deserialize, serde::Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Interface2StoreFull {
    /// Refuse the object with 507.
    Refuse,
    /// Evict the oldest media objects no stored manifest names.
    #[default]
    EvictOldestMedia,
}

impl Interface2StoreFull {
    /// The JSON token.
    pub fn name(&self) -> &'static str {
        match self {
            Self::Refuse => "refuse",
            Self::EvictOldestMedia => "evict_oldest_media",
        }
    }

    /// The engine's policy.
    pub fn policy(self) -> dash_runtime::ingest::interface2::receiver::StoreFull {
        use dash_runtime::ingest::interface2::receiver::StoreFull;
        match self {
            Self::Refuse => StoreFull::Refuse,
            Self::EvictOldestMedia => StoreFull::EvictOldestMedia,
        }
    }
}

broadcast_core::impl_spec_display!(Interface2StoreFull);

/// A `listen` address must parse as a socket address (same shape as
/// [`validate_udp_addr`], distinct field name for a clearer error message).
fn validate_listen_addr(addr: &str) -> Result<()> {
    addr.parse::<SocketAddr>().map(|_| ()).map_err(|e| {
        invalid(
            ConfigField::RoutesInputListen,
            format!("bad listen address {:?}: {e}", shown_endpoint(addr)),
        )
    })
}

/// `addr` for an error: a query or userinfo written there may hold a secret.
fn shown_endpoint(addr: &str) -> &str {
    if addr.contains('@') {
        return "<redacted>";
    }
    addr.split('?').next().unwrap_or_default()
}

/// A caller-mode SRT `remote` may be a hostname (`SrtSocket::connect` resolves
/// it via `ToSocketAddrs`, unlike a bind address, which must be a literal
/// socket address), so it is checked as a bare `host:port` by the crate that
/// owns the SRT authority syntax, [`srt_runtime::SrtUrl::parse_endpoint`]. See
/// [`InputSpec::Srt`]'s `remote` doc (`"remote-host:9000"`).
fn validate_host_port(addr: &str) -> Result<()> {
    srt_runtime::SrtUrl::parse_endpoint(addr)
        .map(|_| ())
        .map_err(|rejection| {
            let shown = shown_endpoint(addr);
            let hint = if addr.contains('?') {
                "; settings are keys beside `remote`: `passphrase`, `stream_id`, `latency`"
            } else {
                ""
            };
            invalid(
                ConfigField::RoutesInputRemote,
                format!("bad host:port {shown:?}: {rejection}{hint}"),
            )
        })
}

/// A multicast group must parse as an IP address and actually be multicast
/// (RFC 1112 §4 IPv4 224.0.0.0/4; RFC 4291 §2.7 IPv6 `ff00::/8`) — a unicast
/// address here would silently fail (or worse, do nothing useful) at the
/// OS-level `IP_ADD_MEMBERSHIP`/`IPV6_JOIN_GROUP` join, so it's rejected at
/// config time instead.
fn validate_multicast_group(group: &str) -> Result<()> {
    let ip: IpAddr = group.parse().map_err(|e| {
        invalid(
            ConfigField::RoutesInputMulticastGroup,
            format!("bad multicast group {group:?}: {e}"),
        )
    })?;
    if !ip.is_multicast() {
        return Err(invalid(
            ConfigField::RoutesInputMulticastGroup,
            format!("{group} is not a multicast address"),
        ));
    }
    Ok(())
}

/// An [`InputSpec::Rtp`] SDP must be non-empty; an inline body (not an
/// `@path` file reference) must also parse as SDP (RFC 4566) — this is the
/// full codec/fmtp source for that route, so a config with unparseable SDP
/// would never usefully connect. A `@path` reference is only checked for
/// non-emptiness of the path itself: the file may not exist yet at
/// config-validation time (mirrors how an RTSP URL's reachability is never
/// checked here either), and is read + parsed fresh at connect time by
/// [`crate::source::sdp::load_sdp`] and `transmux::sdp_track`.
fn validate_sdp(sdp: &str) -> Result<()> {
    if sdp.is_empty() {
        return Err(invalid(ConfigField::RoutesInputSdp, "must not be empty"));
    }
    let Some(path) = sdp.strip_prefix('@') else {
        return sdp_types::Session::parse(sdp.as_bytes())
            .map(|_| ())
            .map_err(|e| {
                invalid(
                    ConfigField::RoutesInputSdp,
                    format!("unparsable inline SDP: {e}"),
                )
            });
    };
    if path.is_empty() {
        return Err(invalid(
            ConfigField::RoutesInputSdp,
            "@ file reference must name a path",
        ));
    }
    Ok(())
}

/// One input→output route: an [`InputSpec`] served under `name`, packaged to
/// every [`OutputKind`] in [`Self::outputs`] (issue #663 P4 — "ingest-once,
/// many-outputs": ` outputs` is **per-route** rather than one global
/// default, since different routes plausibly want different output sets,
/// e.g. a DASH-only route feeding an existing DASH-only player fleet
/// alongside an LL-HLS+DASH route for a browser audience — a single
/// process-wide default couldn't express that).
#[derive(Clone, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Route {
    /// Served stream name (URL path segment).
    pub name: String,
    /// The ingest transport this route pulls from.
    pub input: InputSpec,
    /// Which delivery protocol(s) to package this route's ingested media as.
    /// Defaults to LL-HLS only (`default_outputs`), preserving every
    /// existing config's behaviour unchanged. Validated non-empty by
    /// [`Config::validate`].
    #[serde(default = "default_outputs")]
    pub outputs: Vec<OutputKind>,
    /// Operator-declared peak bitrate (bits/second) for this route's HLS
    /// master playlist `BANDWIDTH`, used until a segment with a measurable
    /// duration has been published (and as a floor afterwards). `None` (the
    /// default) means "unknown": the master playlist returns 503 until a
    /// measurable segment exists. Must be `> 0` and `<= u32::MAX` when set.
    #[serde(default)]
    pub declared_bandwidth_bps: Option<u64>,
    /// Audio renditions advertised in this route's HLS master playlist
    /// (issue #1428 slice 1). Empty by default (no audio rendition lines).
    /// Staged rollout/testing only: the audio playlist URIs 404 until the
    /// split-mux slices land.
    #[serde(default)]
    pub audio_renditions: Vec<hls_runtime::server::AudioRenditionDecl>,
    /// Opt-in split-mux (issue #1428 slice 2b): when non-empty, one selector
    /// per `audio_renditions` entry (same order) names the source audio track
    /// that rendition serves as its own media playlist, and the primary
    /// (video) playlist stops carrying those tracks. Requires an `llhls`-only
    /// fMP4 route. Empty by default: output is unchanged.
    #[serde(default)]
    pub audio_rendition_sources: Vec<transmux::audio_profile::AudioTrackSelector>,
    /// Per-`INSTREAM-ID` `NAME`/`LANGUAGE` overrides for the closed captions
    /// (CEA-608/708) the route's video is seen to carry (issue #1428). Empty
    /// by default: a detected stream is advertised with `NAME` = its
    /// `INSTREAM-ID` and no `LANGUAGE` (the bitstream has none; set it here
    /// to meet Apple authoring rule 4.4). An override never advertises a
    /// stream the video does not carry.
    #[serde(default)]
    pub closed_caption_overrides: Vec<hls_runtime::server::ClosedCaptionDecl>,
    /// Per-track HE-AAC declarations (issue #1428): an ADTS audio track named
    /// here gets explicit SBR / SBR+PS signalling in its fMP4 init and HLS
    /// `CODECS`, whatever the PMT says. Empty by default: output is unchanged.
    #[serde(default)]
    pub audio_profiles: Vec<transmux::audio_profile::AudioProfileOverride>,
    /// Serve the teletext subtitle pages of the route's input as WebVTT
    /// `EXT-X-MEDIA TYPE=SUBTITLES` renditions (issue #1428): one per page the
    /// PMT's teletext descriptor lists as a subtitle page or a subtitle page
    /// for hearing impaired people, on a route whose primary output is fMP4.
    /// On by default; `false` leaves the master playlist and the segments as
    /// they were without subtitles. A route with no teletext is unaffected
    /// either way.
    #[serde(default = "default_subtitles")]
    pub subtitles: bool,
    /// DVR durable segment archive (issue #746). Off by default — set
    /// `"enabled": true` and configure an `archive_root` and at least one
    /// retention limit to enable recording.
    #[serde(default)]
    pub dvr: DvrConfig,
    /// Which pictures a `ts_hls` output may open a segment on. Defaults to
    /// `"idr_only"` (Apple HLS Authoring Spec 7.4: every segment starts on an
    /// IDR); `"any_rap"` restores the older rule that also cuts on open-GOP
    /// random-access points (recovery-point SEI, CRA/BLA). Ignored by every
    /// fMP4/CMAF output, which always cut on any random-access point.
    #[serde(default)]
    pub ts_hls_cut: TsHlsCutPolicy,
    /// What an `idr_only` `ts_hls` output does when the stream carries no IDR
    /// picture (open-GOP H.264 with recovery-point SEI): `"auto"` (default)
    /// falls back to any random-access point after
    /// [`IDR_FALLBACK_TARGETS`] target durations (at least
    /// [`IDR_FALLBACK_MIN`] long), `{"targets": N}` picks the number
    /// of target durations, `"never"` keeps waiting for an IDR. Either way the
    /// route reports `ts_hls_idr` in its admin status and bumps
    /// `multimux_ts_hls_non_idr_total` once the wait passes the bound.
    #[serde(default)]
    pub ts_hls_idr_fallback: TsHlsIdrFallback,
    /// What each damage report from this route's input means. `"report"` (the
    /// default for every severity) counts it and logs it and keeps ingesting;
    /// `"fail"` ends this input's run at the report, which the supervisor then
    /// restarts like any other input failure — never the whole origin.
    ///
    /// Only the pull-family inputs (`hls_pull`, `dash_pull`, `smooth_pull`)
    /// carry it today; every other input keeps the default until its own route
    /// type carries the policy.
    #[serde(default)]
    pub damage_policy: DamagePolicyConfig,
}

/// What a route does with one damage report: `"report"` keeps ingesting and
/// publishes it, `"fail"` ends the input's run at the report.
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize)]
pub enum DispositionConfig {
    /// Continue and publish the report. `"Report"` is read too.
    #[default]
    #[serde(rename = "report", alias = "Report")]
    Report,
    /// End the run at the report. `"Fail"` is read too.
    #[serde(rename = "fail", alias = "Fail")]
    Fail,
}

/// The kinds of damage a route's policy can name.
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
pub enum DamageKindConfig {
    /// Metadata was skipped.
    MetadataSkipped,
    /// Metadata was carried uninterpreted.
    MetadataUninterpreted,
    /// A media unit was dropped.
    MediaUnitDropped,
    /// A media unit was damaged.
    MediaUnitDamaged,
    /// The reader resynchronised.
    Resynchronised,
    /// The input was truncated.
    InputTruncated,
    /// A timeline was repaired.
    TimelineRepaired,
    /// A track was dropped.
    TrackDropped,
    /// A limit was reached.
    LimitReached,
}

impl DispositionConfig {
    /// The configuration token.
    #[must_use]
    pub fn name(&self) -> &'static str {
        match self {
            Self::Report => "report",
            Self::Fail => "fail",
        }
    }
}
broadcast_core::impl_spec_display!(DispositionConfig);

impl DamageKindConfig {
    /// The configuration token.
    #[must_use]
    pub fn name(&self) -> &'static str {
        match self {
            Self::MetadataSkipped => "MetadataSkipped",
            Self::MetadataUninterpreted => "MetadataUninterpreted",
            Self::MediaUnitDropped => "MediaUnitDropped",
            Self::MediaUnitDamaged => "MediaUnitDamaged",
            Self::Resynchronised => "Resynchronised",
            Self::InputTruncated => "InputTruncated",
            Self::TimelineRepaired => "TimelineRepaired",
            Self::TrackDropped => "TrackDropped",
            Self::LimitReached => "LimitReached",
        }
    }
}
broadcast_core::impl_spec_display!(DamageKindConfig);

/// A route's damage policy as it is written in the JSON configuration; the
/// config maps it to `broadcast_core::damage::DamagePolicy`, which carries no
/// config format of its own.
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Eq, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct DamagePolicyConfig {
    /// What every informational report means.
    pub informational: DispositionConfig,
    /// What every degraded report means.
    pub degraded: DispositionConfig,
    /// Per-kind overrides, applied after the severities.
    pub kinds: Vec<(DamageKindConfig, DispositionConfig)>,
}

impl DamagePolicyConfig {
    /// Set what every degraded report means.
    #[must_use]
    pub fn with_degraded(mut self, disposition: DispositionConfig) -> Self {
        self.degraded = disposition;
        self
    }

    /// The policy this configuration states.
    #[must_use]
    pub fn policy(&self) -> broadcast_core::damage::DamagePolicy {
        use broadcast_core::damage::{DamageKind, Disposition, Severity};
        let disposition = |d: DispositionConfig| match d {
            DispositionConfig::Report => Disposition::Report,
            DispositionConfig::Fail => Disposition::Fail,
        };
        let kind = |k: DamageKindConfig| match k {
            DamageKindConfig::MetadataSkipped => DamageKind::MetadataSkipped,
            DamageKindConfig::MetadataUninterpreted => DamageKind::MetadataUninterpreted,
            DamageKindConfig::MediaUnitDropped => DamageKind::MediaUnitDropped,
            DamageKindConfig::MediaUnitDamaged => DamageKind::MediaUnitDamaged,
            DamageKindConfig::Resynchronised => DamageKind::Resynchronised,
            DamageKindConfig::InputTruncated => DamageKind::InputTruncated,
            DamageKindConfig::TimelineRepaired => DamageKind::TimelineRepaired,
            DamageKindConfig::TrackDropped => DamageKind::TrackDropped,
            DamageKindConfig::LimitReached => DamageKind::LimitReached,
        };
        let mut policy = broadcast_core::damage::DamagePolicy::default()
            .with_severity(Severity::Informational, disposition(self.informational))
            .with_severity(Severity::Degraded, disposition(self.degraded));
        for (k, d) in &self.kinds {
            policy = policy.with_kind(kind(*k), disposition(*d));
        }
        policy
    }
}

/// Target durations an `auto` [`TsHlsIdrFallback`] waits for the first IDR.
pub const IDR_FALLBACK_TARGETS: u32 = 3;

/// Floor on the `auto` [`TsHlsIdrFallback`] bound: a stream with an IDR every
/// few seconds is not "IDR-less" merely because the target is short.
pub const IDR_FALLBACK_MIN: std::time::Duration = std::time::Duration::from_secs(6);

/// What an IDR-only TS-HLS output does when the stream carries no IDR picture
/// (open-GOP H.264 with recovery-point SEI): serde values `"auto"` (default),
/// `"never"` and `{"targets": N}`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum TsHlsIdrFallback {
    /// Fall back after [`IDR_FALLBACK_TARGETS`] target durations, at least
    /// [`IDR_FALLBACK_MIN`] (default).
    #[default]
    Auto,
    /// Fall back after this many target durations.
    Targets(u32),
    /// Never fall back: wait for an IDR forever, but still report the wait.
    Never,
}

impl TsHlsIdrFallback {
    /// The label of the setting.
    #[must_use]
    pub fn name(&self) -> &'static str {
        match self {
            TsHlsIdrFallback::Auto => "auto",
            TsHlsIdrFallback::Targets(_) => "targets",
            TsHlsIdrFallback::Never => "never",
        }
    }

    /// How much IDR-less media the route tolerates before it reports (and,
    /// unless the setting is `never`, falls back).
    #[must_use]
    pub fn bound(&self, target_duration: std::time::Duration) -> std::time::Duration {
        self.for_segmenter().bound(target_duration)
    }

    /// The setting as the segmenter's own type.
    #[must_use]
    pub fn for_segmenter(self) -> media_plane::segmenter::program::TsHlsIdrFallback {
        use media_plane::segmenter::program::{IdrWaitBound, TsHlsIdrFallback as Segmenter};
        let auto = IdrWaitBound {
            targets: IDR_FALLBACK_TARGETS,
            floor: IDR_FALLBACK_MIN,
        };
        match self {
            TsHlsIdrFallback::Auto => Segmenter::After(auto),
            TsHlsIdrFallback::Targets(targets) => Segmenter::After(IdrWaitBound {
                targets,
                floor: std::time::Duration::ZERO,
            }),
            TsHlsIdrFallback::Never => Segmenter::Never(auto),
        }
    }
}

broadcast_core::impl_spec_display!(TsHlsIdrFallback);

/// The `ts_hls` segment cut rule selected by [`Route::ts_hls_cut`]; the
/// serde values are `"idr_only"` (default) and `"any_rap"`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum TsHlsCutPolicy {
    /// Cut only on an IDR picture (default).
    #[default]
    IdrOnly,
    /// Cut on any random-access point, as before Apple conformance (#1425).
    AnyRap,
}

impl TsHlsCutPolicy {
    /// The config token for this policy.
    pub fn name(&self) -> &'static str {
        match self {
            TsHlsCutPolicy::IdrOnly => "idr_only",
            TsHlsCutPolicy::AnyRap => "any_rap",
        }
    }
}

broadcast_core::impl_spec_display!(TsHlsCutPolicy);

impl From<TsHlsCutPolicy> for transmux::SegmentCutPolicy {
    fn from(policy: TsHlsCutPolicy) -> Self {
        match policy {
            TsHlsCutPolicy::IdrOnly => transmux::SegmentCutPolicy::IdrOnly,
            TsHlsCutPolicy::AnyRap => transmux::SegmentCutPolicy::AnyRap,
        }
    }
}

/// Manual `Debug` (rather than `#[derive(Debug)]`): [`InputSpec`] already
/// redacts what needs redacting; this just forwards to it so `Route` values
/// embedded in `Config`'s (derived) `Debug` and ad-hoc `{:?}` logging never
/// leak a credential either.
impl std::fmt::Debug for Route {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Route")
            .field("name", &self.name)
            .field("input", &self.input)
            .field("outputs", &self.outputs)
            .finish()
    }
}

/// Maximum accepted [`Route`] name length, in bytes. Long enough for any real
/// camera/route identifier, short enough that a name can never approach a
/// filesystem's `NAME_MAX` or a URL segment's practical bound.
pub const MAX_ROUTE_NAME_LEN: usize = 255;

/// Windows reserved device names (case-insensitive), matched with or without
/// an extension — `CON`, `con.txt`, `COM1`, etc. (item 7).
const WINDOWS_RESERVED_NAMES: [&str; 22] = [
    "CON", "PRN", "AUX", "NUL", "COM1", "COM2", "COM3", "COM4", "COM5", "COM6", "COM7", "COM8",
    "COM9", "LPT1", "LPT2", "LPT3", "LPT4", "LPT5", "LPT6", "LPT7", "LPT8", "LPT9",
];

/// Whether `name` is (or starts with, before the first `.`) a Windows
/// reserved device name — case-insensitive.
fn is_windows_reserved_name(name: &str) -> bool {
    let stem = name.split('.').next().unwrap_or(name).to_ascii_uppercase();
    WINDOWS_RESERVED_NAMES.contains(&stem.as_str())
}

impl Route {
    fn validate_audio_profiles(&self) -> Result<()> {
        let mut seen = std::collections::HashSet::new();
        for decl in &self.audio_profiles {
            if !seen.insert(decl.track) {
                return Err(invalid(
                    ConfigField::AudioProfiles,
                    format!("duplicate track selector {:?}", decl.track),
                ));
            }
        }
        Ok(())
    }

    pub(crate) fn validate_audio_rendition_sources(&self, playlist_name: &str) -> Result<()> {
        if self.audio_rendition_sources.is_empty() {
            return Ok(());
        }
        let invalid = |reason: String| invalid(ConfigField::AudioRenditionSources, reason);
        if self.audio_rendition_sources.len() != self.audio_renditions.len() {
            return Err(invalid(format!(
                "needs exactly one selector per audio rendition: {} selectors for {} renditions",
                self.audio_rendition_sources.len(),
                self.audio_renditions.len()
            )));
        }
        if self.outputs.iter().any(|k| !matches!(k, OutputKind::LlHls)) {
            return Err(invalid(
                "split audio is served by the llhls output only; remove every other output".into(),
            ));
        }
        let mut uris = std::collections::HashSet::new();
        for decl in &self.audio_renditions {
            let uri = decl.uri.as_str();
            let reserved = matches!(uri, "master.m3u8" | "iframe.m3u8") || uri == playlist_name;
            let unsafe_path = uri.starts_with('/')
                || uri
                    .split('/')
                    .any(|seg| seg.is_empty() || seg == "." || seg == "..");
            if reserved || unsafe_path || !uris.insert(uri) {
                return Err(invalid(format!(
                    "audio rendition uri {uri:?} must be a unique relative path that is not \
                     master.m3u8, iframe.m3u8 or the media playlist name"
                )));
            }
        }
        let mut seen = std::collections::HashSet::new();
        for sel in &self.audio_rendition_sources {
            if !seen.insert(*sel) {
                return Err(invalid(format!("duplicate selector {sel:?}")));
            }
        }
        Ok(())
    }

    /// Semantic validation for one route in isolation — no other route's
    /// name is visible here, so the duplicate-name check stays in
    /// [`Config::validate`]'s own loop. Reused by that loop (so every startup
    /// route is checked exactly the same way) and by the runtime admin API
    /// (`crate::origin::admin`, issue #749) for a `POST /admin/routes` body
    /// and every route a `POST /admin/reload` would add or restart —
    /// validated before any of them touch the live registry. Includes
    /// [`Self::validate_dvr`], so a route added at runtime meets the same
    /// DVR rules as one in the startup config.
    fn validate_route_name(&self) -> Result<()> {
        if self.name.is_empty() {
            return Err(invalid(ConfigField::RoutesName, "must not be empty"));
        }
        // The name becomes a URL path segment (`/{name}/…`, `origin::router`'s
        // `nest`) AND a filesystem path component (`archive_root/{name}`, the
        // DVR/catch-up archive dir) — so it must be a single, safe path
        // segment, not merely "any string without a slash". Without this, a
        // name of `".."` (or `"a/../.."`, `.`-routed) walks out of
        // `archive_root` and the DVR writes `pN.*` wherever the traversal
        // lands (audit run 7, W5). `*` in a name also panics axum's
        // nest-wildcard handling at build time. A NUL byte (which a JSON
        // string can carry as ` `) truncates an OS path, so it is
        // rejected by the same charset check.
        if self.name.len() > MAX_ROUTE_NAME_LEN {
            return Err(invalid(
                ConfigField::RoutesName,
                format!(
                    "must be at most {MAX_ROUTE_NAME_LEN} bytes, got {}",
                    self.name.len()
                ),
            ));
        }
        if !self
            .name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
        {
            return Err(invalid(
                ConfigField::RoutesName,
                format!(
                    "must contain only ASCII letters, digits, '.', '_' or '-' (it is both a \
                     URL path segment and an on-disk directory name), got {:?}",
                    self.name
                ),
            ));
        }
        if self.name == "." || self.name == ".." {
            return Err(invalid(
                ConfigField::RoutesName,
                format!(
                    "{:?} is a path-traversal component, not a route name (the DVR/catch-up \
                     archive dir would escape archive_root)",
                    self.name
                ),
            ));
        }
        // A trailing '.' or ' ' is dropped by Windows and confuses some
        // shells/tools; reject it portably rather than only on Windows
        // (item 7).
        if self.name.ends_with('.') || self.name.ends_with(' ') {
            return Err(invalid(
                ConfigField::RoutesName,
                format!("must not end with '.' or a space, got {:?}", self.name),
            ));
        }
        // Windows reserved device names (case-insensitive, with or without an
        // extension) are not usable as a directory component on Windows and
        // must not become an archive directory (item 7).
        if is_windows_reserved_name(&self.name) {
            return Err(invalid(
                ConfigField::RoutesName,
                format!(
                    "{:?} is a reserved device name on Windows (CON, PRN, AUX, NUL, COM1-9, LPT1-9) and cannot be a route/archive directory name",
                    self.name
                ),
            ));
        }
        Ok(())
    }

    fn validate_container_exclusivity(&self) -> Result<()> {
        // Issue #887: `ts_hls` is mutually exclusive with `llhls`/`dash`/
        // `ll_dash` on the same route. Container (fMP4 vs. classic TS) is a
        // per-*route* property (`crate::route::RouteHandle::with_container`),
        // not per-output, because a `media_plane::Trunk` has exactly ONE
        // segment ring per program — a program's samples are segmented into
        // fMP4 *or* TS, never both, without a second ring. Serving both
        // containers from one ingest is a legitimate future want, but it
        // needs a `Trunk` change (a second, container-keyed ring group) and
        // belongs in its own issue; today the workaround is to run two routes
        // against the same source, one per container. See
        // `crate::output`/`crate::route`'s own module docs for the same
        // constraint from the serving side.
        if self.outputs.iter().any(|k| matches!(k, OutputKind::TsHls))
            && self.outputs.iter().any(|k| {
                matches!(
                    k,
                    OutputKind::LlHls | OutputKind::Dash | OutputKind::LlDash | OutputKind::Smooth
                )
            })
        {
            return Err(invalid(
                ConfigField::RoutesOutputs,
                format!(
                    "route {:?} configures both \"ts_hls\" and an fMP4-based output \
                     (\"llhls\"/\"dash\"/\"ll_dash\"/\"smooth\") — a route's container (fMP4 vs. classic \
                     TS) is one property shared by every output on it, since a Trunk has only \
                     one segment ring per program; run two routes against the same source \
                     instead, one per container",
                    self.name
                ),
            ));
        }
        // Issue #900: `"catchup"` serves the route's DVR archive — without
        // DVR enabled there is no archive to read, so reject the
        // combination here rather than mounting an output that would 404
        // every request.
        if self
            .outputs
            .iter()
            .any(|k| matches!(k, OutputKind::Catchup))
            && !self.dvr.enabled
        {
            return Err(invalid(
                ConfigField::RoutesOutputs,
                format!(
                    "route {:?} configures the \"catchup\" output but has no DVR archive \
                     enabled (\"routes.dvr.enabled\": true) — there would be nothing to serve",
                    self.name
                ),
            ));
        }
        Ok(())
    }

    fn validate_push_outputs(&self) -> Result<()> {
        self.validate_push_format()?;
        self.validate_push_reconnect_policies()?;
        self.validate_srt_push_outputs()?;
        self.validate_rtmp_push_outputs()?;
        self.validate_dashif_push_outputs()?;
        self.validate_push_destinations()?;
        self.validate_whep_listeners()?;
        Ok(())
    }

    /// An unimplemented push container is refused here, not silently
    /// downgraded to TS when the push task starts.
    fn validate_push_format(&self) -> Result<()> {
        // Issue #744/M1c: `PushFormat::Mp4`/`PushFormat::Mkv` are declared
        // config surface with no muxer behind them — `crate::push::drive_push`
        // only ever builds a `transmux::TsMuxStage` and silently ignores the
        // configured format (`let _ = _format;`). Selecting either downgrades
        // an operator's "mp4"/"mkv" request to TS with no signal that
        // happened, so reject them here instead of at push-task spawn time,
        // where the mismatch would otherwise be invisible until packets hit
        // the wire in the wrong container.
        for kind in &self.outputs {
            let format = match kind {
                OutputKind::SrtPush { format, .. }
                | OutputKind::RtmpPush { format, .. }
                | OutputKind::RtspPush { format, .. }
                | OutputKind::UdpPush { format, .. } => *format,
                _ => None,
            };
            if let Some(bad @ (PushFormat::Mp4 | PushFormat::Mkv)) = format {
                return Err(invalid(
                    ConfigField::RoutesOutputsFormat,
                    format!(
                        "push output format {:?} is not implemented — only \"ts\" is \
                         currently supported for push outputs (srt_push/rtmp_push/rtsp_push/udp_push)",
                        bad.name()
                    ),
                ));
            }
        }
        Ok(())
    }

    /// Every push output's reconnect backoff.
    fn validate_push_reconnect_policies(&self) -> Result<()> {
        // Audit run 7, W19: a zero backoff (either bound) reconnects with no
        // delay — a reconnect storm against the destination. Reject it here,
        // at config-validation time, rather than letting a push task spin.
        for kind in &self.outputs {
            let reconnect = match kind {
                OutputKind::SrtPush { reconnect, .. }
                | OutputKind::RtmpPush { reconnect, .. }
                | OutputKind::RtspPush { reconnect, .. }
                | OutputKind::UdpPush { reconnect, .. } => reconnect.as_ref(),
                _ => None,
            };
            if let Some(policy) = reconnect {
                validate_push_reconnect(policy)?;
            }
        }
        Ok(())
    }

    /// An `srt_push` URL and socket options.
    fn validate_srt_push_outputs(&self) -> Result<()> {
        // Audit W17: an `srt_push` URL is parsed/validated at config time so a
        // bad host/port/query surfaces as a config error (also on admin
        // add/reload), not when the push task first dials.
        for kind in &self.outputs {
            if let OutputKind::SrtPush {
                url,
                socket,
                encryption,
                ..
            } = kind
            {
                socket.to_srt_options(ConfigField::RoutesOutputsRecvBufferBytes)?;
                encryption
                    .resolve()
                    .map_err(|(key, reason)| invalid(output_srt_field(key), reason))?;
                crate::push::validate_srt_url(url, encryption)
                    .map_err(|reason| invalid(ConfigField::RoutesOutputsUrl, reason))?;
            }
        }
        Ok(())
    }

    /// The TLS side of an `rtmp_push`: an `rtmps://` target needs a build with
    /// the `tls` feature.
    fn validate_rtmp_push_outputs(&self) -> Result<()> {
        use rtmp_runtime::target::{RtmpTarget, SCHEME_RTMPS};
        for kind in &self.outputs {
            if let OutputKind::RtmpPush { url, tls, .. } = kind {
                let encrypted = RtmpTarget::from_parts(url, "", "").is_ok_and(|target| target.tls);
                if encrypted && !cfg!(feature = "tls") {
                    return Err(invalid(
                        ConfigField::RoutesOutputsUrl,
                        crate::push::rtmp::RtmpConnectError::TlsNotBuilt.to_string(),
                    ));
                }
                tls.validate(url, SCHEME_RTMPS, output_tls_field)?;
            }
        }
        Ok(())
    }

    /// A `dashif_push` or `dashif_cmaf_push` output, through the engine's
    /// own configuration rules (#4538).
    fn validate_dashif_push_outputs(&self) -> Result<()> {
        // A `dashif_push` output is validated by the engine's own
        // configuration rules (#4538), so a bad URL or playlist name is a
        // config error rather than a push task that never starts.
        for kind in &self.outputs {
            if let OutputKind::DashifCmafPush(spec) = kind {
                crate::push::cmaf::sender_config(spec)
                    .map_err(|(field, reason)| invalid(field, reason))?;
                if let Some(identity) = &spec.client_certificate {
                    crate::source::client_host::client_identity(identity).map_err(|reason| {
                        invalid(ConfigField::RoutesOutputsClientCertificate, reason)
                    })?;
                }
            }
            if let OutputKind::DashifPush(spec) = kind {
                crate::push::dashif::sender_config(spec, jiff::Timestamp::UNIX_EPOCH)
                    .map_err(|(field, reason)| invalid(field, reason))?;
                if let Some(identity) = &spec.client_certificate {
                    crate::source::client_host::client_identity(identity).map_err(|reason| {
                        invalid(ConfigField::RoutesOutputsClientCertificate, reason)
                    })?;
                }
            }
        }
        Ok(())
    }

    /// The destination URL, socket and pacer of an `rtsp_push` or `udp_push`.
    fn validate_push_destinations(&self) -> Result<()> {
        // An `rtsp_push` URL is parsed/validated at config time too, so a URL
        // with no authority (`rtsp:cam`, which `url` parses but which names no
        // host) surfaces as a config error, not a panic when the push task
        // first builds its control URL.
        for kind in &self.outputs {
            match kind {
                OutputKind::RtspPush {
                    url, pacer, tls, ..
                } => {
                    validate_rtsp_push_url(url)
                        .map_err(|reason| invalid(ConfigField::RoutesOutputsUrl, reason))?;
                    tls.validate(url, crate::push::rtsp::RTSPS_SCHEME, output_tls_field)?;
                    if let Some(spec) = pacer {
                        spec.resolve()?;
                    }
                }
                OutputKind::UdpPush {
                    url,
                    socket,
                    datagram_packets,
                    pacer,
                    ..
                } => {
                    let (addr, _) =
                        crate::push::UdpTransport::parse_url(url).map_err(|reason| {
                            invalid(ConfigField::RoutesOutputsUrl, reason.to_string())
                        })?;
                    socket.validate_send(addr.is_ipv4())?;
                    if let Some(packets) = datagram_packets
                        && !(crate::defaults::PUSH_DATAGRAM_PACKETS_RANGE.0
                            ..=crate::defaults::PUSH_DATAGRAM_PACKETS_RANGE.1)
                            .contains(packets)
                    {
                        return Err(invalid(
                            ConfigField::RoutesOutputsDatagramPackets,
                            "must be between 1 and 7",
                        ));
                    }
                    if let Some(spec) = pacer {
                        spec.resolve()?;
                    }
                }
                _ => {}
            }
        }
        Ok(())
    }

    /// Issue #743: `OutputKind::Whep`'s `listen` needs the same `host:port`
    /// validation `InputSpec::Whip`'s own `listen` gets.
    #[cfg(feature = "whep")]
    fn validate_whep_listeners(&self) -> Result<()> {
        for kind in &self.outputs {
            if let OutputKind::Whep { listen } = kind {
                validate_listen_addr(listen)?;
            }
        }
        Ok(())
    }

    #[cfg(not(feature = "whep"))]
    fn validate_whep_listeners(&self) -> Result<()> {
        Ok(())
    }

    fn validate_unique_paths(&self, playlist_name: &str) -> Result<()> {
        // Two outputs that mount the SAME axum path panic `Router::merge`
        // with "Overlapping method route" at BUILD time (audit run 7, W5),
        // which for a startup route is a process panic and for
        // `POST /admin/routes` a poisoned registry (see `admin`). The check
        // is on the *paths* each output mounts, not on the output kind:
        // `"outputs": ["llhls","llhls"]` collides on `/media.m3u8`, but two
        // `srt_push` (or `rtmp_push`/`rtsp_push`/`custom`/`whep`) outputs
        // mount no path at all and are legitimate multi-destination
        // configurations — a `mem::discriminant`-based check wrongly
        // rejected those. `playlist_name` colliding with an output's own
        // path (`"catchup.m3u8"` on a route with a `catchup` output) is the
        // same collision and is caught here too (`manifest_paths` includes
        // it).
        let mut seen_paths = std::collections::HashSet::new();
        for path in self.manifest_paths(playlist_name) {
            if !seen_paths.insert(path.clone()) {
                return Err(invalid(
                    ConfigField::RoutesOutputs,
                    format!(
                        "route {:?} mounts {path:?} from more than one output (or from \
                         playlist_name); each path may be served by exactly one output",
                        self.name
                    ),
                ));
            }
        }
        Ok(())
    }

    pub(crate) fn validate_standalone(&self, playlist_name: &str) -> Result<()> {
        self.validate_audio_rendition_sources(playlist_name)?;
        self.validate_audio_profiles()?;
        self.validate_route_name()?;
        self.validate_no_placeholder()?;
        let holds_objects = matches!(self.input, InputSpec::DashifInterface2 { .. });
        if holds_objects && !self.outputs.is_empty() {
            return Err(invalid(
                ConfigField::RoutesOutputs,
                format!(
                    "route {:?} receives DASH-IF Interface-2 objects, which are served as \
                     received: set \"outputs\": []",
                    self.name
                ),
            ));
        }
        if !holds_objects && self.outputs.is_empty() {
            return Err(invalid(
                ConfigField::RoutesOutputs,
                format!("route {:?} has no outputs configured", self.name),
            ));
        }
        if let Some(declared) = self.declared_bandwidth_bps
            && (declared == 0 || declared > u64::from(u32::MAX))
        {
            return Err(invalid(
                ConfigField::RoutesDeclaredBandwidthBps,
                "must be > 0 and <= u32::MAX",
            ));
        }
        self.validate_container_exclusivity()?;
        self.validate_push_outputs()?;
        self.validate_unique_paths(playlist_name)?;
        self.validate_dvr()?;
        self.input.validate()
    }

    /// A URL or plug-in parameters read back from the admin API or a log hold
    /// a placeholder where the secret was, and would run without it.
    fn validate_no_placeholder(&self) -> Result<()> {
        use crate::redact::{HIDDEN, PLACEHOLDER_REFUSED, holds_placeholder};
        let refuse = |field, found: bool| match found {
            true => Err(invalid(field, PLACEHOLDER_REFUSED)),
            false => Ok(()),
        };
        match &self.input {
            InputSpec::Rtsp { url, .. }
            | InputSpec::TsHttp { url, .. }
            | InputSpec::HlsPull { url, .. }
            | InputSpec::DashPull { url, .. }
            | InputSpec::SmoothPull { url, .. } => {
                refuse(ConfigField::RoutesInputUrl, holds_placeholder(url))?;
            }
            InputSpec::Custom { params, .. } => {
                refuse(ConfigField::RoutesInput, *params == HIDDEN)?;
            }
            _ => {}
        }
        for kind in &self.outputs {
            let url = match kind {
                OutputKind::SrtPush { url, .. }
                | OutputKind::RtmpPush { url, .. }
                | OutputKind::RtspPush { url, .. }
                | OutputKind::UdpPush { url, .. } => url,
                OutputKind::DashifPush(spec) => &spec.url,
                OutputKind::DashifCmafPush(spec) => &spec.url,
                OutputKind::Custom { params, .. } => {
                    refuse(ConfigField::RoutesOutputs, *params == HIDDEN)?;
                    continue;
                }
                _ => continue,
            };
            refuse(ConfigField::RoutesOutputsUrl, holds_placeholder(url))?;
        }
        Ok(())
    }

    /// Every media path this route's outputs mount under `/{name}/`, plus the
    /// configurable `playlist_name` itself — the set `Config::validate` /
    /// `Route::validate_standalone` check for collisions so two outputs (or an
    /// output and the playlist name) can never mount the same axum path and
    /// panic the router build (audit run 7, W5).
    pub(crate) fn manifest_paths(&self, playlist_name: &str) -> Vec<String> {
        let mut paths = Vec::new();
        for kind in &self.outputs {
            match kind {
                OutputKind::LlHls => {
                    paths.push("/master.m3u8".to_string());
                    paths.push(format!("/{playlist_name}"));
                    paths.push("/iframe.m3u8".to_string());
                }
                OutputKind::TsHls => {
                    paths.push("/master.m3u8".to_string());
                    paths.push(format!("/{playlist_name}"));
                }
                OutputKind::Dash => paths.push("/manifest.mpd".to_string()),
                OutputKind::LlDash => {
                    paths.push(format!(
                        "/{}",
                        crate::output::ll_dash::LL_DASH_MANIFEST_NAME
                    ));
                }
                OutputKind::Smooth => paths.push("/Manifest".to_string()),
                OutputKind::Catchup => paths.push("/catchup.m3u8".to_string()),
                // Push outputs and `Custom`/`Whep` mount no HTTP manifest
                // under the stream router (WHEP is its own listener; push is
                // outbound; a `Custom` output's own routes are its business,
                // not statically knowable here).
                _ => {}
            }
        }
        paths
    }

    /// Validate any DVR config on this route — separate so the admin API can
    /// call it independently. A route with DVR enabled is at most
    /// [`crate::dvr::MAX_DVR_ROUTE_NAME_LEN`] bytes, so the archive name of
    /// each of its programs (`<name>@<id>`, see `crate::dvr`) is valid.
    pub(crate) fn validate_dvr(&self) -> Result<()> {
        if let Err(reason) = self.dvr.validate() {
            return Err(invalid(ConfigField::RoutesDvr, reason.to_string()));
        }
        if self.dvr.enabled && self.name.len() > crate::dvr::MAX_DVR_ROUTE_NAME_LEN {
            return Err(invalid(
                ConfigField::RoutesName,
                format!(
                    "must be at most {} bytes when DVR is enabled (each program's archive is \
                     named `<route>@<program_number>`), got {}",
                    crate::dvr::MAX_DVR_ROUTE_NAME_LEN,
                    self.name.len()
                ),
            ));
        }
        Ok(())
    }
}

/// Where a route's live HLS playlists get their
/// `#EXT-X-PROGRAM-DATE-TIME` values from (issue #1423 part B2b; Apple
/// authoring 8.4 makes PDT a MUST for live playlists).
///
/// - [`ProgramDateTimeSource::Arrival`] (the default): wall-clock at
///   arrival. The origin stamps the first closed segment with
///   `now - its duration` (sampled once, at origin construction) and
///   advances later segments on the trunk's continuous segment timeline.
///   This is **wall-clock-at-arrival accuracy, NOT broadcast airtime** —
///   it tracks when media arrived at this origin, not when it was
///   originally broadcast. Use it for live origin output where no
///   authoritative broadcast clock is available.
/// - [`ProgramDateTimeSource::Off`]: no arrival source; PDTs come only from
///   an explicit trunk time anchor (if any), otherwise none are emitted.
///   Restores the pre-#1423 output.
#[non_exhaustive]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ProgramDateTimeSource {
    /// Wall-clock-at-arrival (default).
    Arrival,
    /// No arrival source; previous behaviour.
    Off,
}

impl ProgramDateTimeSource {
    /// The wire/label string for this source (`"arrival"` or `"off"`).
    pub fn name(&self) -> &'static str {
        match self {
            ProgramDateTimeSource::Arrival => "arrival",
            ProgramDateTimeSource::Off => "off",
        }
    }
}

broadcast_core::impl_spec_display!(ProgramDateTimeSource);
/// An optional TSBPD latency in the JSON as whole milliseconds (the `srt://`
/// `latency` query unit), or `null` for the handshake's default.
mod latency_ms {
    use serde::{Deserialize, Deserializer};
    use std::time::Duration;

    pub(super) fn deserialize<'de, D: Deserializer<'de>>(
        d: D,
    ) -> Result<Option<Duration>, D::Error> {
        Ok(Option::<u16>::deserialize(d)?.map(|ms| Duration::from_millis(u64::from(ms))))
    }
}

/// `Duration` in the JSON as whole milliseconds (the LL-HLS part target's
/// long-standing wire unit and key name).
mod millis_duration {
    use serde::{Deserialize, Deserializer};
    use std::time::Duration;

    pub(super) fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Duration, D::Error> {
        let ms = u32::deserialize(d)?;
        Ok(Duration::from_millis(u64::from(ms)))
    }
}

/// Reads a JSON number of whole-and-fractional seconds (`4.0`, `0.5`) into a
/// `Duration`, keeping the wire key and unit the field has always had.
pub(super) mod seconds_duration {
    use serde::{Deserialize, Deserializer};
    use std::time::Duration;

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Duration, D::Error> {
        let secs = f64::deserialize(d)?;
        Duration::try_from_secs_f64(secs).map_err(serde::de::Error::custom)
    }
}

/// multimux runtime configuration.
#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
#[non_exhaustive]
pub struct Config {
    /// `host:port` the HTTP origin binds.
    pub bind: String,
    /// Target full-segment duration. The JSON key stays `target_duration_secs`
    /// and its value stays seconds.
    #[serde(rename = "target_duration_secs", with = "seconds_duration")]
    pub target_duration: Duration,
    /// LL-HLS part target. The JSON key stays `part_target_ms` and its value
    /// stays whole milliseconds.
    #[serde(rename = "part_target_ms", with = "millis_duration")]
    pub part_target: Duration,
    /// Rolling window depth (full segments retained in RAM).
    pub window_segments: usize,
    /// Input→output routes.
    pub routes: Vec<Route>,
    /// Per-request HTTP timeout, in seconds (issue #663 P5, audit-concurrency
    /// #3) — see [`crate::origin::HttpLimits::request_timeout`]. Must exceed
    /// 5.0 (the LL-HLS blocking-reload cap,
    /// `output::hls`/`origin::resource`'s `BLOCKING_RELOAD_TIMEOUT`) or a
    /// legitimate long-poll blocking request would be cut off by this layer
    /// before it ever gets the chance to resolve or fall back on its own —
    /// enforced by [`Config::validate`].
    #[serde(rename = "request_timeout_secs", with = "seconds_duration")]
    pub request_timeout: Duration,
    /// Maximum number of requests serviced concurrently, across every route
    /// — see [`crate::origin::HttpLimits::max_concurrent_requests`].
    pub max_concurrent_requests: usize,
    /// Maximum requests one peer IP may hold at once, across every route
    /// (#4953) — see [`crate::origin::HttpLimits::max_concurrent_requests_per_ip`].
    /// Absent (the default) means no per-IP cap: one peer may use the whole
    /// `max_concurrent_requests` pool. When set it must be positive and no
    /// greater than `max_concurrent_requests`.
    ///
    /// An origin that viewers reach directly, not through a CDN or reverse
    /// proxy, should set it: without it one IP can open enough h2 streams to
    /// hold the whole pool and every other viewer is shed with `503`. Behind
    /// a CDN or proxy every viewer arrives from the proxy's IP, so a share
    /// there caps all viewers together; leave it unset or size it for them.
    #[serde(default)]
    pub max_concurrent_requests_per_ip: Option<usize>,
    /// Maximum LL-HLS blocking-reload requests parked at once on any one
    /// route — see [`crate::origin::HttpLimits::max_blocking_reloads_per_route`].
    /// Must be positive.
    #[serde(default = "default_max_blocking_reloads_per_route")]
    pub max_blocking_reloads_per_route: usize,
    /// Maximum cold-egress warm-ups (`ServedEgress::prepare`) one route runs on
    /// the blocking pool at once — see [`crate::route::RouteHandle::with_max_concurrent_warms`].
    /// Must be positive.
    #[serde(default = "default_max_concurrent_warms_per_route")]
    pub max_concurrent_warms_per_route: usize,
    /// UDP media sockets a WHEP output binds per advertised IP; its viewers are spread over them
    /// round-robin. More sockets spread the viewers' SRTP sends across cores (one socket's send
    /// path serialises them: with 1000 real viewers on one socket the slowest received 54% of
    /// the frames) at the cost of one file descriptor and one receive task per socket. Must be
    /// positive; see [`crate::output::whep::WhepRoute::with_media_sockets_per_ip`].
    #[serde(default = "default_whep_media_sockets_per_ip")]
    pub whep_media_sockets_per_ip: usize,
    /// Maximum accepted request body size, in bytes — see
    /// [`crate::origin::HttpLimits::max_request_body_bytes`].
    pub max_request_body_bytes: usize,
    /// Ceiling on the in-progress PES unit a network TS source
    /// ([`InputSpec::TsUdp`], [`InputSpec::TsHttp`], [`InputSpec::Srt`],
    /// [`InputSpec::HlsPull`]) may accumulate for one PID — see
    /// `transmux::TsDemuxLimits::max_pes_unit_bytes`, which this crate
    /// passes to `media_plane::ts_session::TsIngestSession::new` and
    /// `broadcast_client::tshttp::Config::ts_demux`. `None` sets no
    /// ceiling. Defaults to
    /// [`DEFAULT_MAX_INGEST_PES_UNIT_BYTES`] (4 MiB), the bound every
    /// network TS source applied before this field existed, so an existing
    /// config keeps it; a caller may raise it, lower it, or set `None` to
    /// remove it. File playout keeps the demux's unlimited default.
    #[serde(default = "default_max_ingest_pes_unit_bytes")]
    pub max_ingest_pes_unit_bytes: Option<std::num::NonZeroUsize>,
    /// What the MPEG-TS demuxer of every TS-carrying input (`ts_udp`, `ts_http`,
    /// `srt`, `hls_pull` segments) does with an access unit that lost packets
    /// or ended short of its declared length: `"deliver-flagged"` (the
    /// default for a live origin: the sample is marked damaged and each loss
    /// is a typed `Damage` report) or `"drop"` (the unit is dropped and
    /// reported; the strict choice).
    #[serde(default = "default_damaged_units")]
    pub damaged_units: transmux::UnitLossPolicy,
    /// Largest resource or manifest response body one pull input (`hls_pull`,
    /// `dash_pull`, `smooth_pull`) reads into memory, in bytes; a larger or
    /// longer body is refused. Defaults to
    /// [`crate::source::DEFAULT_MAX_HTTP_BODY_BYTES`] (64 MiB), and sizes the
    /// segmented inputs' queue of delivered samples at twice this.
    #[serde(default = "default_max_http_body_bytes")]
    pub max_http_body_bytes: std::num::NonZeroUsize,
    /// How many fetches one pull input launches at once. Defaults to
    /// [`crate::source::DEFAULT_MAX_INFLIGHT_FETCHES`] (8).
    #[serde(default = "default_max_inflight_fetches")]
    pub max_inflight_fetches: std::num::NonZeroUsize,
    /// Sample bytes one live (continuous) input (`rtsp`, `rtp`, `ts_udp`,
    /// `ts_http`, `srt`) may hold queued for the origin while it drains.
    /// Defaults to [`crate::source::DEFAULT_LIVE_EVENT_QUEUE_BYTES`] (32 MiB).
    #[serde(default = "default_live_event_queue_bytes")]
    pub live_event_queue_bytes: std::num::NonZeroUsize,
    /// Concurrent in-flight signalling requests one WHIP or WHEP listener
    /// accepts. Defaults to 256.
    #[serde(default = "default_signalling_max_pending_requests")]
    pub signalling_max_pending_requests: std::num::NonZeroUsize,
    /// Largest signalling request body (an SDP offer) one WHIP or WHEP
    /// listener reads, in bytes; a larger body is refused `413`. Defaults to
    /// 64 KiB.
    #[serde(default = "default_signalling_max_body_bytes")]
    pub signalling_max_body_bytes: std::num::NonZeroUsize,
    /// How long one WHIP or WHEP signalling request may take, in seconds,
    /// before it is closed `408`. Defaults to 10 s; must be positive.
    #[serde(
        default = "default_signalling_read_timeout_secs",
        rename = "signalling_read_timeout_secs",
        with = "seconds_duration"
    )]
    pub signalling_read_timeout: Duration,
    /// How long a WHIP or WHEP session may take from its `201` to a completed
    /// DTLS handshake, in seconds, before it ends and frees its session slot.
    /// Defaults to 15 s; must be positive. See
    /// [`SignallingLimits::establish_timeout`].
    #[serde(
        default = "default_signalling_establish_timeout_secs",
        rename = "signalling_establish_timeout_secs",
        with = "seconds_duration"
    )]
    pub signalling_establish_timeout: Duration,
    /// How long a request may wait for a concurrency permit before the origin
    /// sheds it with `503 Service Unavailable` (and `Retry-After`) — see
    /// [`crate::origin::HttpLimits::queue_timeout`] and
    /// `crate::origin::limit`. Defaults to 5 s. Must be positive; a
    /// non-positive value is rejected by [`Config::validate`].
    #[serde(
        default = "default_concurrency_queue_timeout_secs",
        rename = "concurrency_queue_timeout_secs",
        with = "seconds_duration"
    )]
    pub concurrency_queue: Duration,
    /// How long a client may take nothing of a response before its connection
    /// is closed, in seconds (#4953, #5186) — see
    /// [`crate::origin::HttpLimits::idle_write_timeout`]. Defaults to 30 s.
    /// Must be positive; `HttpLimits::from` falls back to the default if not.
    #[serde(
        default = "default_idle_write_timeout_secs",
        rename = "idle_write_timeout_secs",
        with = "seconds_duration"
    )]
    pub idle_write_timeout: Duration,
    /// How long an h2 connection with no active stream may stay open, in
    /// seconds (#4954), even while it keeps answering PINGs. Defaults to
    /// 60 s; zero is refused by [`Config::validate`].
    #[serde(
        default = "default_h2_idle_timeout_secs",
        rename = "h2_idle_timeout_secs",
        with = "seconds_duration"
    )]
    pub h2_idle_timeout: Duration,
    /// Ingest connect timeout, in seconds, applied to every route's source
    /// (issue #663 P5, audit-ingest #3) — see
    /// [`broadcast_net::timeouts::Timeouts::connect`]. The TLS handshake that
    /// follows a connect is bounded by `Timeouts::handshake`. The JSON value
    /// stays seconds.
    #[serde(rename = "ingest_connect_timeout_secs", with = "seconds_duration")]
    pub ingest_connect_timeout: Duration,
    /// Ingest per-read timeout, in seconds, applied to every route's source
    /// — see [`broadcast_net::timeouts::Timeouts::read_idle`]. The JSON value
    /// stays seconds.
    #[serde(rename = "ingest_read_timeout_secs", with = "seconds_duration")]
    pub ingest_read_timeout: Duration,
    /// How long an ingest connection, or a push connection, must stay up
    /// before it counts as healthy and restarts its reconnect series from its
    /// first step (issue #4243) — see
    /// [`broadcast_net::backoff::ConnectionState`]. A route that connects
    /// and drops a second later, repeatedly, is failing; only a life at least
    /// this long earns a fresh schedule. Defaults to
    /// [`DEFAULT_HEALTHY_CONNECTION`]; the JSON value stays seconds.
    #[serde(
        rename = "healthy_connection_secs",
        default = "default_healthy_connection",
        with = "seconds_duration"
    )]
    pub healthy_connection: Duration,
    /// How long a request may wait for a part, segment or playlist reload
    /// that does not exist yet, in seconds (LL-HLS blocking reload, preload
    /// hints, in-progress LL-DASH segments, Smooth and DASH waits). Must be
    /// below [`Self::request_timeout`]. Defaults to
    /// 5 s.
    #[serde(
        rename = "blocking_wait_timeout_secs",
        default = "default_blocking_wait",
        with = "seconds_duration"
    )]
    pub blocking_wait: Duration,
    /// How often the damage reports of an input are summarised in the log, in
    /// seconds: the first report of each kind on a route is logged at once, the
    /// rest of an interval as one line with the number of each kind, and what is
    /// left when the pull ends as a last line. Every report is still counted as
    /// `multimux_source_damage_total`. Defaults to 10 s.
    #[serde(
        rename = "damage_log_interval_secs",
        default = "default_damage_log_interval",
        with = "seconds_duration"
    )]
    pub damage_log_interval: Duration,
    /// A pull route's first reconnect wait, in seconds: its supervisor
    /// restarts at this delay and grows it by
    /// [`Self::reconnect_growth`] on every failed attempt, never past
    /// [`Self::reconnect_max_wait`]. Defaults to
    /// [`crate::source::DEFAULT_RECONNECT_FIRST_WAIT`]; the JSON value stays
    /// seconds.
    #[serde(
        rename = "reconnect_first_wait_secs",
        default = "default_reconnect_first_wait",
        with = "seconds_duration"
    )]
    pub reconnect_first_wait: Duration,
    /// The cap on a pull route's reconnect wait, in seconds. Defaults to
    /// [`crate::source::DEFAULT_RECONNECT_MAX_WAIT`]; the JSON value stays
    /// seconds.
    #[serde(
        rename = "reconnect_max_wait_secs",
        default = "default_reconnect_max_wait",
        with = "seconds_duration"
    )]
    pub reconnect_max_wait: Duration,
    /// A pull route's reconnect growth factor: each wait is the previous one
    /// grown by this, up to [`Self::reconnect_max_wait`]. Defaults to
    /// [`crate::source::DEFAULT_RECONNECT_GROWTH`].
    #[serde(rename = "reconnect_growth", default = "default_reconnect_growth")]
    pub reconnect_growth: f64,
    /// The media-playlist filename served at `/{stream}/{playlist_name}`
    /// (issue #663 "configurable `playlist_name`") — `master.m3u8`'s
    /// `#EXT-X-STREAM-INF` reference follows suit
    /// (`crate::output::hls::HlsOutput::low_latency`). Applies to whichever of
    /// [`OutputKind::LlHls`]/[`OutputKind::TsHls`] a route configures (issue
    /// #887: the two are mutually exclusive on one route, so this is never
    /// ambiguous). Defaults to
    /// [`crate::output::hls::DEFAULT_PLAYLIST_NAME`] (`"media.m3u8"`),
    /// preserving every existing config's behaviour unchanged. `master.m3u8`
    /// itself is not configurable, and DASH's `manifest.mpd` is unaffected.
    /// Validated non-empty, `.m3u8`-suffixed, and slash-free by
    /// [`Config::validate`].
    #[serde(default = "default_playlist_name")]
    pub playlist_name: String,
    /// Where this route's live HLS playlists get their
    /// `#EXT-X-PROGRAM-DATE-TIME` values from (issue #1423 part B2b; Apple
    /// authoring 8.4 makes PDT a MUST for live playlists). Defaults to
    /// [`ProgramDateTimeSource::Arrival`]. `Arrival` is wall-clock-at-arrival
    /// accuracy (the first segment is stamped `now - its duration`, later ones
    /// advance on the continuous segment timeline), **not** broadcast airtime;
    /// `Off` restores the previous output (no PDT unless an explicit trunk
    /// time anchor supplies one).
    #[serde(default = "default_program_date_time")]
    pub program_date_time: ProgramDateTimeSource,
    /// Whether a media-playlist request without `_HLS_msn`/`_HLS_part` made
    /// before the playlist holds a closed segment is held until the first
    /// segment closes (see `hls_runtime::server::HlsOriginConfig::with_hold_cold_playlist`),
    /// bounded by the blocking-reload timeout and answered `503` after it.
    /// Defaults to `true`: clients that ignore Partial Segments (ffmpeg, VLC)
    /// cannot open a playlist with no `EXTINF` and do not retry. Set `false`
    /// when only Low-Latency clients are served, so their cold start does not
    /// wait one segment.
    #[serde(default = "default_hold_cold_playlist")]
    pub hold_cold_playlist: bool,
    /// Server-side output auth (issue #663 "shared output auth") gating
    /// every media output route (`/{stream}/…`) across every configured
    /// route — see [`OutputAuthSpec`]. `None` (the default) leaves every
    /// output route open, unchanged from pre-#663 behaviour.
    #[serde(default)]
    pub output_auth: Option<OutputAuthSpec>,
    /// Runtime admin API (issue #749): add/remove/list routes and reload the
    /// config file without restarting — see [`AdminSpec`] and
    /// [`crate::origin::admin`]. `None` (the default): no admin listener, no
    /// admin routes, at all.
    #[serde(default)]
    pub admin: Option<AdminSpec>,
    /// Permit ingest listeners that accept a publisher with no authentication
    /// (an [`InputSpec::Rtmp`] without `stream_key`, an [`InputSpec::Whip`], a
    /// listener-mode [`InputSpec::Srt`]) on a **non-loopback** address.
    /// `false` (the default): [`Config::validate`] rejects such a route, so a
    /// config never exposes an open publish point by accident (issue #1142).
    /// A listener bound to a loopback address is always allowed. Set `true`
    /// only for a trusted network or behind a proxy that authenticates
    /// publishers.
    #[serde(default)]
    pub allow_open_ingest: bool,
    /// Caller-bound sockets for a config-driven route's own listen address
    /// (test-only, never serialized): an integration test binds
    /// `127.0.0.1:0`, reads the live port, writes it into the route's own
    /// `listen`/`addr` string, and hands the still-bound socket in here.
    /// `spawn_ingest`/`spawn_whep_outputs` consume the matching entry instead
    /// of re-binding, so no test reserves a port and then races to re-bind it
    /// (SP7.1). Keyed by the exact `host:port` string the route configures.
    ///
    /// **Feature-unification hazard.** `Config` is `#[non_exhaustive]`, and
    /// this field exists only when some crate in
    /// the build graph enables `test-seams`. So a downstream that enables it
    /// *anywhere* (including transitively, e.g. via `test-hooks`) makes every
    /// `Config { .. }` struct literal outside this crate fail to compile. Gating
    /// the field keeps it out of the default published API, but it cannot keep
    /// it out of a graph that opted in. Use `Config::default()` + the `with_*`
    /// builders (or field assignment) at construction sites that must survive
    /// the feature being toggled.
    #[cfg(all(test, feature = "whip", feature = "whep"))]
    #[serde(skip)]
    pub(crate) prebound: PreboundBinds,
}

/// Caller-bound sockets a `test-seams`-enabled test hands to a config-driven
/// route so it consumes them instead of binding its own listen address — see
/// [`Config::prebound`]. Empty in every production build (the field does not
/// exist without `test-seams`, nor outside this crate's own unit tests). The
/// inner maps are behind an `Arc<Mutex<…>>` so a `Config` clone still observes
/// the same slots and a route can `take` its socket from a shared `&Config`.
#[cfg(all(test, feature = "whip", feature = "whep"))]
#[derive(Debug, Clone, Default)]
pub(crate) struct PreboundBinds {
    /// TCP listeners keyed by the route's `listen` string
    /// (`Whip`/`Whep`/`Rtmp`/`DashifIngest`).
    pub tcp: std::sync::Arc<
        parking_lot::Mutex<std::collections::HashMap<String, tokio::net::TcpListener>>,
    >,
    /// UDP sockets keyed by the route's `addr` string (`TsUdp`).
    pub udp: std::sync::Arc<
        parking_lot::Mutex<std::collections::HashMap<String, tokio::net::UdpSocket>>,
    >,
}

#[cfg(all(test, feature = "whip", feature = "whep"))]
impl PreboundBinds {
    /// Insert a pre-bound TCP listener under the route `listen` string that
    /// would otherwise be re-bound; returns `&mut Self` so calls chain.
    pub fn with_tcp(&mut self, listen: impl Into<String>, l: tokio::net::TcpListener) -> &mut Self {
        self.tcp.lock().insert(listen.into(), l);
        self
    }

    /// Insert a pre-bound UDP socket under the route `addr` string.
    pub fn with_udp(&mut self, addr: impl Into<String>, s: tokio::net::UdpSocket) -> &mut Self {
        self.udp.lock().insert(addr.into(), s);
        self
    }

    /// Take the TCP listener registered for `listen`, if any.
    pub fn take_tcp(&self, listen: &str) -> Option<tokio::net::TcpListener> {
        self.tcp.lock().remove(listen)
    }

    /// Take the UDP socket registered for `addr`, if any.
    pub fn take_udp(&self, addr: &str) -> Option<tokio::net::UdpSocket> {
        self.udp.lock().remove(addr)
    }
}

/// Default [`Config::playlist_name`] when a config omits the field:
/// [`crate::output::hls::DEFAULT_PLAYLIST_NAME`], preserving every
/// pre-#663 config's `/media.m3u8` behaviour unchanged.
/// Default [`Config::whep_media_sockets_per_ip`].
pub const DEFAULT_WHEP_MEDIA_SOCKETS_PER_IP: usize = 8;

fn default_whep_media_sockets_per_ip() -> usize {
    DEFAULT_WHEP_MEDIA_SOCKETS_PER_IP
}

/// Default [`Config::max_concurrent_warms_per_route`].
fn default_max_concurrent_warms_per_route() -> usize {
    crate::route::DEFAULT_MAX_CONCURRENT_WARMS
}

/// Default [`Config::max_blocking_reloads_per_route`].
fn default_max_blocking_reloads_per_route() -> usize {
    crate::origin::DEFAULT_MAX_BLOCKING_RELOADS_PER_ROUTE
}

/// Default [`Config::concurrency_queue`] — the limit's own
/// default, so the two cannot drift.
fn default_concurrency_queue_timeout_secs() -> Duration {
    crate::origin::DEFAULT_QUEUE_TIMEOUT
}

/// Default [`Config::idle_write_timeout`] — the limit's own default.
fn default_idle_write_timeout_secs() -> Duration {
    crate::origin::DEFAULT_IDLE_WRITE_TIMEOUT
}

/// Default [`Config::h2_idle_timeout`].
fn default_h2_idle_timeout_secs() -> Duration {
    crate::origin::DEFAULT_H2_IDLE_TIMEOUT
}

fn default_playlist_name() -> String {
    crate::output::hls::DEFAULT_PLAYLIST_NAME.to_string()
}

/// Default [`Config::program_date_time`] when a config omits the field:
/// [`ProgramDateTimeSource::Arrival`] (Apple 8.4 makes PDT a MUST for live).
fn default_program_date_time() -> ProgramDateTimeSource {
    ProgramDateTimeSource::Arrival
}

/// Cap on a configured maximum object size: 1 GiB.
const MAX_OBJECT_BYTES: u64 = 1024 * 1024 * 1024;

/// Default target segment duration.
const DEFAULT_TARGET_DURATION: Duration = Duration::from_secs(4);

/// The default target segment duration, for a route that starts without a
/// config (`WhipRoute::new`).
#[cfg(feature = "whip")]
pub(crate) const fn default_target_duration() -> Duration {
    DEFAULT_TARGET_DURATION
}

/// Default part target duration.
const DEFAULT_PART_TARGET: Duration = Duration::from_millis(500);

/// One kibibyte in bytes, the unit [`DEFAULT_MAX_INGEST_PES_UNIT_BYTES`] is
/// built from.
const BYTES_PER_KIB: usize = 1024;

/// One mebibyte in bytes.
const BYTES_PER_MIB: usize = 1024 * BYTES_PER_KIB;

/// Default [`Config::max_ingest_pes_unit_bytes`]: 4 MiB, the bound network TS
/// ingest has always applied to one PID's in-progress PES.
pub const DEFAULT_MAX_INGEST_PES_UNIT_BYTES: usize = 4 * BYTES_PER_MIB;

/// Default [`Config::max_ingest_pes_unit_bytes`] in the demux's limit
/// representation.
/// A live origin delivers a damaged TS unit flagged (#5053), so a config
/// without the key keeps every unit a decoder could conceal.
fn default_damaged_units() -> transmux::UnitLossPolicy {
    transmux::UnitLossPolicy::DeliverFlagged
}

fn default_max_ingest_pes_unit_bytes() -> Option<std::num::NonZeroUsize> {
    std::num::NonZeroUsize::new(DEFAULT_MAX_INGEST_PES_UNIT_BYTES)
}

const fn non_zero(n: usize) -> std::num::NonZeroUsize {
    match std::num::NonZeroUsize::new(n) {
        Some(n) => n,
        None => std::num::NonZeroUsize::MIN,
    }
}

fn default_max_http_body_bytes() -> std::num::NonZeroUsize {
    non_zero(crate::source::DEFAULT_MAX_HTTP_BODY_BYTES)
}

fn default_max_inflight_fetches() -> std::num::NonZeroUsize {
    non_zero(crate::source::DEFAULT_MAX_INFLIGHT_FETCHES)
}

/// The bounds on one WHIP/WHEP signalling listener's HTTP requests.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct SignallingLimits {
    /// Concurrent in-flight signalling requests for the listener (a shared
    /// request-concurrency pool, not a TCP
    /// connection cap). A flood of requests that never complete cannot spawn
    /// an unbounded number of concurrent handler tasks.
    pub max_pending_requests: usize,
    /// Body cap for a signalling request (SDP offer/answer). A request
    /// claiming a larger body is rejected `413` before any body byte is read.
    pub max_body_bytes: usize,
    /// Bounds an entire signalling request (headers + body): a peer that stops
    /// sending mid-request is closed rather than held open indefinitely.
    pub read_timeout: std::time::Duration,
    /// Bounds an answered session until its DTLS handshake completes: an offer
    /// nobody follows up frees its session slot after this.
    pub establish_timeout: std::time::Duration,
}

/// Embedded: 16 concurrent signalling requests, a few publishers at once. No run-time cost: a timing or retry count.
const SIGNALLING_MAX_PENDING_REQUESTS_EMBEDDED: usize = 16;
/// Device: 64 concurrent signalling requests.
const SIGNALLING_MAX_PENDING_REQUESTS_DEVICE: usize = 64;
/// Server: 256 concurrent signalling requests, the value the origin always used.
const SIGNALLING_MAX_PENDING_REQUESTS_SERVER: usize = 256;
/// Headend: 1024 concurrent signalling requests.
const SIGNALLING_MAX_PENDING_REQUESTS_HEADEND: usize = 1024;
/// Every profile: a 64 KiB body, far above an SDP offer with many ICE candidates.
const SIGNALLING_MAX_BODY_BYTES: usize = 64 * 1024;
/// Every profile: 10 s for a whole signalling request, so a stalled peer is closed.
const SIGNALLING_READ_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(10);
/// Every profile: 15 s from the `201` to a completed DTLS handshake. A slow
/// mobile network meets it: ICE checks go out every 200 ms, and a DTLS flight
/// lost three times in a row costs 1 + 2 + 4 s (RFC 6347 §4.2.4.1), which
/// leaves 8 s for the checks and the round trips.
const SIGNALLING_ESTABLISH_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(15);

impl SignallingLimits {
    /// The [`broadcast_core::Profile`] preset, replaceable through its `with_*`
    /// setters.
    #[must_use]
    pub const fn for_profile(profile: broadcast_core::Profile) -> Self {
        Self {
            max_pending_requests: profile.select(
                SIGNALLING_MAX_PENDING_REQUESTS_EMBEDDED,
                SIGNALLING_MAX_PENDING_REQUESTS_DEVICE,
                SIGNALLING_MAX_PENDING_REQUESTS_SERVER,
                SIGNALLING_MAX_PENDING_REQUESTS_HEADEND,
            ),
            max_body_bytes: SIGNALLING_MAX_BODY_BYTES,
            read_timeout: SIGNALLING_READ_TIMEOUT,
            establish_timeout: SIGNALLING_ESTABLISH_TIMEOUT,
        }
    }

    /// Replace [`Self::max_pending_requests`].
    #[must_use]
    pub const fn with_max_pending_requests(mut self, max_pending_requests: usize) -> Self {
        self.max_pending_requests = max_pending_requests;
        self
    }

    /// Replace [`Self::max_body_bytes`].
    #[must_use]
    pub const fn with_max_body_bytes(mut self, max_body_bytes: usize) -> Self {
        self.max_body_bytes = max_body_bytes;
        self
    }

    /// Replace [`Self::read_timeout`].
    #[must_use]
    pub const fn with_read_timeout(mut self, read_timeout: std::time::Duration) -> Self {
        self.read_timeout = read_timeout;
        self
    }

    /// Replace [`Self::establish_timeout`].
    #[must_use]
    pub const fn with_establish_timeout(mut self, establish_timeout: std::time::Duration) -> Self {
        self.establish_timeout = establish_timeout;
        self
    }
}

fn default_signalling_max_pending_requests() -> std::num::NonZeroUsize {
    non_zero(SignallingLimits::for_profile(broadcast_core::Profile::Server).max_pending_requests)
}

fn default_signalling_max_body_bytes() -> std::num::NonZeroUsize {
    non_zero(SignallingLimits::for_profile(broadcast_core::Profile::Server).max_body_bytes)
}

fn default_signalling_read_timeout_secs() -> Duration {
    SignallingLimits::for_profile(broadcast_core::Profile::Server).read_timeout
}

fn default_signalling_establish_timeout_secs() -> Duration {
    SignallingLimits::for_profile(broadcast_core::Profile::Server).establish_timeout
}

fn default_live_event_queue_bytes() -> std::num::NonZeroUsize {
    non_zero(crate::source::DEFAULT_LIVE_EVENT_QUEUE_BYTES)
}

impl Config {
    /// The request bounds of every WHIP and WHEP signalling listener, from
    /// this configuration.
    #[must_use]
    pub fn signalling_limits(&self) -> SignallingLimits {
        SignallingLimits {
            max_pending_requests: self.signalling_max_pending_requests.get(),
            max_body_bytes: self.signalling_max_body_bytes.get(),
            read_timeout: self.signalling_read_timeout,
            establish_timeout: self.signalling_establish_timeout,
        }
    }

    /// The memory-bearing bounds of every pull and live input, from this
    /// configuration.
    #[must_use]
    pub fn pull_limits(&self) -> crate::source::PullLimits {
        crate::source::PullLimits {
            max_http_body_bytes: self.max_http_body_bytes.get(),
            max_inflight_fetches: self.max_inflight_fetches.get(),
            live_event_queue_bytes: self.live_event_queue_bytes.get(),
        }
    }
}

fn default_hold_cold_playlist() -> bool {
    hls_runtime::server::HOLD_COLD_PLAYLIST_DEFAULT
}

impl Default for Config {
    fn default() -> Self {
        Config {
            bind: "0.0.0.0:8080".to_string(),
            target_duration: DEFAULT_TARGET_DURATION,
            part_target: DEFAULT_PART_TARGET,
            window_segments: crate::route::DEFAULT_WINDOW_SEGMENTS,
            routes: Vec::new(),
            request_timeout: crate::origin::DEFAULT_REQUEST_TIMEOUT,
            max_concurrent_requests: crate::origin::DEFAULT_MAX_CONCURRENT_REQUESTS,
            max_concurrent_requests_per_ip: None,
            max_blocking_reloads_per_route: default_max_blocking_reloads_per_route(),
            max_concurrent_warms_per_route: default_max_concurrent_warms_per_route(),
            whep_media_sockets_per_ip: default_whep_media_sockets_per_ip(),
            max_request_body_bytes: crate::origin::DEFAULT_MAX_REQUEST_BODY_BYTES,
            max_ingest_pes_unit_bytes: default_max_ingest_pes_unit_bytes(),
            damaged_units: default_damaged_units(),
            max_http_body_bytes: default_max_http_body_bytes(),
            max_inflight_fetches: default_max_inflight_fetches(),
            live_event_queue_bytes: default_live_event_queue_bytes(),
            signalling_max_pending_requests: default_signalling_max_pending_requests(),
            signalling_max_body_bytes: default_signalling_max_body_bytes(),
            signalling_read_timeout: default_signalling_read_timeout_secs(),
            signalling_establish_timeout: default_signalling_establish_timeout_secs(),
            concurrency_queue: crate::origin::DEFAULT_QUEUE_TIMEOUT,
            idle_write_timeout: crate::origin::DEFAULT_IDLE_WRITE_TIMEOUT,
            h2_idle_timeout: crate::origin::DEFAULT_H2_IDLE_TIMEOUT,
            ingest_connect_timeout: crate::source::DEFAULT_CONNECT_TIMEOUT,
            ingest_read_timeout: crate::source::DEFAULT_READ_TIMEOUT,
            healthy_connection: default_healthy_connection(),
            blocking_wait: default_blocking_wait(),
            damage_log_interval: default_damage_log_interval(),
            reconnect_first_wait: default_reconnect_first_wait(),
            reconnect_max_wait: default_reconnect_max_wait(),
            reconnect_growth: default_reconnect_growth(),
            playlist_name: default_playlist_name(),
            program_date_time: default_program_date_time(),
            hold_cold_playlist: default_hold_cold_playlist(),
            output_auth: None,
            admin: None,
            allow_open_ingest: false,
            #[cfg(all(test, feature = "whip", feature = "whep"))]
            prebound: PreboundBinds::default(),
        }
    }
}

/// Largest JSON config file accepted. A real config is a few KiB; the cap
/// stops an operator-supplied path (`/dev/zero`, a runaway log) from growing
/// the process.
const CONFIG_FILE_MAX_BYTES: u64 = 16 * 1024 * 1024;

impl Config {
    /// Set the `host:port` the HTTP origin binds.
    #[must_use]
    pub fn with_bind(mut self, bind: String) -> Self {
        self.bind = bind;
        self
    }

    /// Set the target full-segment duration.
    #[must_use]
    pub fn with_target_duration(mut self, target_duration: Duration) -> Self {
        self.target_duration = target_duration;
        self
    }

    /// Set the LL-HLS part target.
    #[must_use]
    pub fn with_part_target(mut self, part_target: Duration) -> Self {
        self.part_target = part_target;
        self
    }

    /// Set the rolling window depth.
    #[must_use]
    pub fn with_window_segments(mut self, window_segments: usize) -> Self {
        self.window_segments = window_segments;
        self
    }

    /// Set the input→output routes.
    #[must_use]
    pub fn with_routes(mut self, routes: Vec<Route>) -> Self {
        self.routes = routes;
        self
    }

    /// Set the per-request HTTP timeout.
    #[must_use]
    pub fn with_request_timeout(mut self, request_timeout: Duration) -> Self {
        self.request_timeout = request_timeout;
        self
    }

    /// Set the maximum number of requests serviced concurrently.
    #[must_use]
    pub fn with_max_concurrent_requests(mut self, max_concurrent_requests: usize) -> Self {
        self.max_concurrent_requests = max_concurrent_requests;
        self
    }

    /// Replace [`Self::max_concurrent_requests_per_ip`].
    #[must_use]
    pub fn with_max_concurrent_requests_per_ip(
        mut self,
        max_concurrent_requests_per_ip: usize,
    ) -> Self {
        self.max_concurrent_requests_per_ip = Some(max_concurrent_requests_per_ip);
        self
    }

    /// The effective per-peer share: `None` (no per-IP cap) when the field
    /// is absent or zero (#4953).
    #[must_use]
    pub fn max_concurrent_requests_per_ip(&self) -> Option<usize> {
        self.max_concurrent_requests_per_ip
            .filter(|share| *share > 0)
    }

    /// Set the maximum blocking-reload requests parked per route.
    #[must_use]
    pub fn with_max_blocking_reloads_per_route(
        mut self,
        max_blocking_reloads_per_route: usize,
    ) -> Self {
        self.max_blocking_reloads_per_route = max_blocking_reloads_per_route;
        self
    }

    /// Set the maximum cold-egress warm-ups per route.
    #[must_use]
    pub fn with_max_concurrent_warms_per_route(
        mut self,
        max_concurrent_warms_per_route: usize,
    ) -> Self {
        self.max_concurrent_warms_per_route = max_concurrent_warms_per_route;
        self
    }

    /// Set the UDP media sockets a WHEP output binds per advertised IP.
    #[must_use]
    pub fn with_whep_media_sockets_per_ip(mut self, whep_media_sockets_per_ip: usize) -> Self {
        self.whep_media_sockets_per_ip = whep_media_sockets_per_ip;
        self
    }

    /// Set the maximum accepted request body size (bytes).
    #[must_use]
    pub fn with_max_request_body_bytes(mut self, max_request_body_bytes: usize) -> Self {
        self.max_request_body_bytes = max_request_body_bytes;
        self
    }

    /// Set the network TS ingest PES unit ceiling; `None` is unlimited.
    #[must_use]
    pub fn with_max_ingest_pes_unit_bytes(
        mut self,
        max_ingest_pes_unit_bytes: Option<std::num::NonZeroUsize>,
    ) -> Self {
        self.max_ingest_pes_unit_bytes = max_ingest_pes_unit_bytes;
        self
    }

    /// Set what the TS demuxers do with a damaged access unit.
    #[must_use]
    pub fn with_damaged_units(mut self, damaged_units: transmux::UnitLossPolicy) -> Self {
        self.damaged_units = damaged_units;
        self
    }

    /// Set the concurrency-queue timeout.
    #[must_use]
    pub fn with_concurrency_queue_timeout(mut self, concurrency_queue_timeout: Duration) -> Self {
        self.concurrency_queue = concurrency_queue_timeout;
        self
    }

    /// Replace [`Self::idle_write_timeout`].
    #[must_use]
    pub fn with_idle_write_timeout(mut self, idle_write_timeout: Duration) -> Self {
        self.idle_write_timeout = idle_write_timeout;
        self
    }

    /// Replace [`Self::h2_idle_timeout`].
    #[must_use]
    pub fn with_h2_idle_timeout(mut self, h2_idle_timeout: Duration) -> Self {
        self.h2_idle_timeout = h2_idle_timeout;
        self
    }

    /// Set the ingest connect-handshake timeout.
    #[must_use]
    pub fn with_ingest_connect_timeout(mut self, ingest_connect_timeout: Duration) -> Self {
        self.ingest_connect_timeout = ingest_connect_timeout;
        self
    }

    /// Set the ingest per-read timeout.
    #[must_use]
    pub fn with_ingest_read_timeout(mut self, ingest_read_timeout: Duration) -> Self {
        self.ingest_read_timeout = ingest_read_timeout;
        self
    }

    /// Set [`Self::damage_log_interval`].
    #[must_use]
    pub fn with_damage_log_interval(mut self, damage_log_interval: Duration) -> Self {
        self.damage_log_interval = damage_log_interval;
        self
    }

    /// Set [`Self::blocking_wait`].
    #[must_use]
    pub fn with_blocking_wait_timeout(mut self, blocking_wait: Duration) -> Self {
        self.blocking_wait = blocking_wait;
        self
    }

    /// Set the healthy-connection span a reconnect series restarts after.
    #[must_use]
    pub fn with_healthy_connection(mut self, healthy_connection: Duration) -> Self {
        self.healthy_connection = healthy_connection;
        self
    }

    /// Set a pull route's first reconnect wait, its cap and the factor it
    /// grows by.
    #[must_use]
    pub fn with_reconnect_backoff(
        mut self,
        first_wait: Duration,
        max_wait: Duration,
        growth: f64,
    ) -> Self {
        self.reconnect_first_wait = first_wait;
        self.reconnect_max_wait = max_wait;
        self.reconnect_growth = growth;
        self
    }

    /// Set the media-playlist filename served at `/{stream}/{playlist_name}`.
    #[must_use]
    pub fn with_playlist_name(mut self, playlist_name: String) -> Self {
        self.playlist_name = playlist_name;
        self
    }

    /// Set where live HLS playlists' `#EXT-X-PROGRAM-DATE-TIME` come from.
    #[must_use]
    pub fn with_program_date_time(mut self, program_date_time: ProgramDateTimeSource) -> Self {
        self.program_date_time = program_date_time;
        self
    }

    /// Set whether a cold media-playlist request is held until the first
    /// segment closes.
    #[must_use]
    pub fn with_hold_cold_playlist(mut self, hold_cold_playlist: bool) -> Self {
        self.hold_cold_playlist = hold_cold_playlist;
        self
    }

    /// Set the server-side output auth.
    #[must_use]
    pub fn with_output_auth(mut self, output_auth: OutputAuthSpec) -> Self {
        self.output_auth = Some(output_auth);
        self
    }

    /// Set the runtime admin API.
    #[must_use]
    pub fn with_admin(mut self, admin: AdminSpec) -> Self {
        self.admin = Some(admin);
        self
    }

    /// Permit ingest listeners on a non-loopback address with no auth.
    #[must_use]
    pub fn with_allow_open_ingest(mut self, allow_open_ingest: bool) -> Self {
        self.allow_open_ingest = allow_open_ingest;
        self
    }
}

/// Lower bound [`Config::validate`] enforces on `request_timeout_secs`: the
/// LL-HLS engine's own blocking-reload cap (5 s —
/// `output::hls`/`origin::resource`'s `BLOCKING_RELOAD_TIMEOUT`). The
/// global HTTP timeout must stay strictly above it, or the global layer
/// would cut off a legitimate long-poll blocking request before the LL-HLS
/// engine's own cap ever gets a chance to resolve it or fall back.
const MIN_REQUEST_TIMEOUT_SECS: f64 = 5.0;

/// Documented maximum for every timeout/backoff duration in seconds (24 h) —
/// anything larger is rejected at validation, and `Duration::try_from_secs_f64`
/// (which fails above the `Duration` range) is the backstop for a value that
/// slipped through unvalidated.
pub(crate) const MAX_TIMEOUT_SECS: f64 = 86_400.0;

/// Upper bound [`Config::validate`] enforces on `target_duration_secs`
/// (24 h). Named separately from [`MAX_TIMEOUT_SECS`] even though the two
/// currently agree: this is a *policy* limit on a segment duration (a window
/// longer than a day is nonsensical for a live origin), not the `Duration`
/// overflow guard the timeout cap exists for (`Duration::try_from_secs_f64`
/// only overflows past ~1.8e19 s). Keeping them distinct means the two can
/// move independently without one silently redefining the other.
const MAX_TARGET_DURATION_SECS: f64 = 86_400.0;

/// `MAX_TIMEOUT_SECS` as the `Duration` the config fields hold.
fn max_timeout() -> Duration {
    Duration::from_secs_f64(MAX_TIMEOUT_SECS)
}

/// `MAX_TARGET_DURATION_SECS` as the `Duration` the target field holds.
fn max_target_duration() -> Duration {
    Duration::from_secs_f64(MAX_TARGET_DURATION_SECS)
}

/// Validate a timeout: non-zero and `<= MAX_TIMEOUT_SECS`. A `Duration` is
/// already finite and non-negative, so only the zero and the upper bound can
/// fail (audit W19).
/// The three optional DASH-IF Interface-2 store bounds: present means a real
/// bound, so zero is a configuration error rather than "unbounded".
fn validate_interface2_stores(
    max_stored_objects: Option<usize>,
    max_stored_bytes: Option<u64>,
    max_in_flight_bytes: Option<usize>,
) -> Result<()> {
    if max_stored_objects == Some(0) {
        return Err(invalid(
            ConfigField::RoutesInputMaxStoredObjects,
            "must be greater than zero",
        ));
    }
    if max_in_flight_bytes == Some(0) {
        return Err(invalid(
            ConfigField::RoutesInputMaxInFlightBytes,
            "must be greater than zero",
        ));
    }
    if max_stored_bytes == Some(0) {
        return Err(invalid(
            ConfigField::RoutesInputMaxStoredBytes,
            "must be greater than zero",
        ));
    }
    Ok(())
}

/// An SRT input is a listener or a caller, never both and never neither.
fn validate_srt_endpoint(listen: Option<&str>, remote: Option<&str>) -> Result<()> {
    match (listen, remote) {
        (Some(_), Some(_)) => Err(invalid(
            ConfigField::RoutesInputListen,
            "exactly one of listen/remote must be set, got both",
        )),
        (None, None) => Err(invalid(
            ConfigField::RoutesInputListen,
            "exactly one of listen/remote must be set, got neither",
        )),
        (Some(listen), None) => validate_listen_addr(listen),
        (None, Some(remote)) => validate_host_port(remote),
    }
}

fn validate_timeout(field: ConfigField, timeout: Duration) -> Result<()> {
    if timeout.is_zero() || timeout > max_timeout() {
        return Err(invalid(
            field,
            format!(
                "must be a positive number of seconds in (0, {MAX_TIMEOUT_SECS}], got {} s",
                timeout.as_secs_f64()
            ),
        ));
    }
    Ok(())
}

impl Config {
    /// Take the pre-bound TCP listener a `test-seams` test registered for
    /// `listen`, if any — always `None` without `test-seams` (see
    /// [`Config::prebound`]).
    #[cfg(all(test, feature = "whip", feature = "whep"))]
    pub(crate) fn prebound_tcp(&self, listen: &str) -> Option<tokio::net::TcpListener> {
        self.prebound.take_tcp(listen)
    }

    /// The `test-seams`-off shape: no pre-bound socket ever exists.
    #[cfg(not(all(test, feature = "whip", feature = "whep")))]
    pub(crate) fn prebound_tcp(&self, _listen: &str) -> Option<tokio::net::TcpListener> {
        None
    }

    /// Take the pre-bound UDP socket a `test-seams` test registered for
    /// `addr`, if any — always `None` without `test-seams`.
    #[cfg(all(test, feature = "whip", feature = "whep"))]
    pub(crate) fn prebound_udp(&self, addr: &str) -> Option<tokio::net::UdpSocket> {
        self.prebound.take_udp(addr)
    }

    /// The `test-seams`-off shape: no pre-bound socket ever exists.
    #[cfg(not(all(test, feature = "whip", feature = "whep")))]
    pub(crate) fn prebound_udp(&self, _addr: &str) -> Option<tokio::net::UdpSocket> {
        None
    }

    /// Load a JSON config file.
    pub fn from_json_file(path: &Path) -> Result<Config> {
        let bytes = broadcast_common::bounded::read_file_bounded(
            path,
            broadcast_common::bounded::Limit::new("multimux config", CONFIG_FILE_MAX_BYTES),
        )
        .map_err(|error| match error {
            broadcast_common::bounded::BoundedReadError::Io(source) => MultimuxError::ConfigRead {
                path: path.to_path_buf(),
                source,
            },
            other => MultimuxError::ConfigParse {
                path: path.to_path_buf(),
                reason: other.to_string(),
            },
        })?;
        let cfg = keys::read_config(&bytes).map_err(|reason| MultimuxError::ConfigParse {
            path: path.to_path_buf(),
            reason,
        })?;
        cfg.validate()?;
        Ok(cfg)
    }

    /// Reject empty route sets, duplicate stream names, nonsensical timing,
    /// and any route whose [`InputSpec`] fails its own field validation.
    pub fn validate(&self) -> Result<()> {
        self.validate_geometry()?;
        self.validate_limits()?;
        validate_playlist_name(&self.playlist_name)?;
        if let Some(output_auth) = &self.output_auth {
            output_auth.validate()?;
        }
        // Case-insensitive duplicate detection: `Cam1` and `cam1` share
        // `archive_root/<name>` on a case-insensitive filesystem (APFS's
        // default, NTFS), so their DVR archives would silently collide even
        // though the two names are distinct URL segments. Fold to lowercase
        // (Unicode-aware) for the collision key.
        self.validate_routes()?;
        self.validate_open_ingest()?;
        self.validate_admin()?;
        Ok(())
    }

    /// The segment geometry: at least one route, and a part that fits
    /// inside a segment of a sane length.
    fn validate_geometry(&self) -> Result<()> {
        if self.routes.is_empty() {
            return Err(invalid(ConfigField::Routes, "no routes configured"));
        }
        if self.target_duration.is_zero() {
            return Err(invalid(ConfigField::TargetDurationSecs, "must be positive"));
        }
        // Upper bound too: an unreasonably large target duration is nonsensical
        // for a live origin (24 h is a policy choice, not a `Duration` overflow
        // guard — that would only bite past ~1.8e19 s), and it would also fail
        // the DASH `xs:duration` render and 404 the manifest. Reject it up
        // front, with a clear error.
        if self.target_duration > max_target_duration() {
            return Err(invalid(
                ConfigField::TargetDurationSecs,
                format!(
                    "must not exceed {MAX_TARGET_DURATION_SECS} seconds (24 h), got {} s",
                    self.target_duration.as_secs_f64()
                ),
            ));
        }
        if self.part_target.is_zero() {
            return Err(invalid(ConfigField::PartTarget, "must be positive"));
        }
        // A part/chunk must fit inside a whole segment: `LlDashPackager::new`
        // (transmux/src/ll_dash/mpd.rs) rejects `chunk_duration > segment_duration`,
        // and `crate::output::ll_dash` builds the packager with
        // `chunk = part_target_ms / 1000` and `segment = target_duration_secs`.
        // Reject the combination here, where it can carry a clear error, rather
        // than letting every MPD request for an `ll_dash` route fail at runtime.
        if self.part_target > self.target_duration {
            return Err(invalid(
                ConfigField::PartTarget,
                format!(
                    "a part/chunk duration of {} s must not exceed target_duration_secs ({} s) \
                     — a part is a sub-division of a whole segment",
                    self.part_target.as_secs_f64(),
                    self.target_duration.as_secs_f64()
                ),
            ));
        }
        if self.window_segments == 0 {
            return Err(invalid(ConfigField::WindowSegments, "must be positive"));
        }
        Ok(())
    }

    /// Every timeout, concurrency cap and reconnect knob of the origin.
    fn validate_limits(&self) -> Result<()> {
        validate_timeout(ConfigField::BlockingWaitTimeoutSecs, self.blocking_wait)?;
        validate_timeout(ConfigField::DamageLogIntervalSecs, self.damage_log_interval)?;
        if self.request_timeout <= self.blocking_wait {
            return Err(invalid(
                ConfigField::RequestTimeoutSecs,
                format!(
                    "must exceed blocking_wait_timeout_secs ({} s), got {} s",
                    self.blocking_wait.as_secs_f64(),
                    self.request_timeout.as_secs_f64()
                ),
            ));
        }
        if self.request_timeout <= Duration::from_secs_f64(MIN_REQUEST_TIMEOUT_SECS) {
            return Err(invalid(
                ConfigField::RequestTimeoutSecs,
                format!(
                    "must exceed {MIN_REQUEST_TIMEOUT_SECS} (the LL-HLS blocking-reload cap), \
                     got {} s",
                    self.request_timeout.as_secs_f64()
                ),
            ));
        }
        if self.max_concurrent_requests == 0 {
            return Err(invalid(
                ConfigField::MaxConcurrentRequests,
                "must be positive",
            ));
        }
        if self
            .max_concurrent_requests_per_ip
            .is_some_and(|share| share == 0 || share > self.max_concurrent_requests)
        {
            return Err(invalid(
                ConfigField::MaxConcurrentRequestsPerIp,
                "must be positive and no greater than max_concurrent_requests",
            ));
        }
        if self.whep_media_sockets_per_ip == 0 {
            return Err(invalid(
                ConfigField::WhepMediaSocketsPerIp,
                "must be positive",
            ));
        }
        if self.max_concurrent_warms_per_route == 0 {
            return Err(invalid(
                ConfigField::MaxConcurrentWarmsPerRoute,
                "must be positive",
            ));
        }
        if self.max_blocking_reloads_per_route == 0 {
            return Err(invalid(
                ConfigField::MaxBlockingReloadsPerRoute,
                "must be positive",
            ));
        }
        if self.max_request_body_bytes == 0 {
            return Err(invalid(
                ConfigField::MaxRequestBodyBytes,
                "must be positive",
            ));
        }
        validate_timeout(
            ConfigField::IngestConnectTimeoutSecs,
            self.ingest_connect_timeout,
        )?;
        validate_timeout(ConfigField::IngestReadTimeoutSecs, self.ingest_read_timeout)?;
        validate_timeout(ConfigField::HealthyConnectionSecs, self.healthy_connection)?;
        validate_timeout(
            ConfigField::ReconnectFirstWaitSecs,
            self.reconnect_first_wait,
        )?;
        validate_timeout(ConfigField::ReconnectMaxWaitSecs, self.reconnect_max_wait)?;
        if self.reconnect_max_wait < self.reconnect_first_wait {
            return Err(invalid(
                ConfigField::ReconnectMaxWaitSecs,
                "must not be below reconnect_first_wait_secs",
            ));
        }
        if !self.reconnect_growth.is_finite() || self.reconnect_growth < 1.0 {
            return Err(invalid(
                ConfigField::ReconnectGrowth,
                "must be a finite factor of at least 1",
            ));
        }
        validate_timeout(
            ConfigField::ConcurrencyQueueTimeoutSecs,
            self.concurrency_queue,
        )?;
        validate_timeout(ConfigField::IdleWriteTimeoutSecs, self.idle_write_timeout)?;
        validate_timeout(ConfigField::H2IdleTimeoutSecs, self.h2_idle_timeout)?;
        validate_timeout(
            ConfigField::SignallingReadTimeoutSecs,
            self.signalling_read_timeout,
        )?;
        validate_timeout(
            ConfigField::SignallingEstablishTimeoutSecs,
            self.signalling_establish_timeout,
        )?;
        Ok(())
    }

    /// Every route, and the name collisions between them.
    fn validate_routes(&self) -> Result<()> {
        let mut seen = std::collections::HashSet::new();
        for r in &self.routes {
            let key = r.name.to_lowercase();
            if !seen.insert(key) {
                return Err(invalid(
                    ConfigField::Routes,
                    format!(
                        "duplicate stream name {:?} (names are compared case-insensitively \
                         — two names differing only in case would share one DVR archive \
                         directory)",
                        r.name
                    ),
                ));
            }
            if let Some(admin) = &self.admin {
                admin.check_route_paths(r)?;
            }
            r.validate_standalone(&self.playlist_name)?;
            r.validate_dvr()?;
            let validate = if r.audio_rendition_sources.is_empty() {
                hls_runtime::server::validate_audio_renditions(&r.audio_renditions)
            } else {
                hls_runtime::server::validate_audio_renditions_relaxed(&r.audio_renditions)
            };
            validate.map_err(|e| invalid(ConfigField::AudioRenditions, e.to_string()))?;
            hls_runtime::server::validate_closed_caption_overrides(&r.closed_caption_overrides)
                .map_err(|e| invalid(ConfigField::ClosedCaptionOverrides, e.to_string()))?;
        }
        Ok(())
    }

    /// Refuse an unauthenticated publisher listener on a non-loopback
    /// address unless the operator has opted in.
    fn validate_open_ingest(&self) -> Result<()> {
        if !self.allow_open_ingest {
            for r in &self.routes {
                if let Some(listen) = r.input.open_ingest_listen()
                    && !listen_is_loopback(listen)
                {
                    return Err(invalid(
                        ConfigField::RoutesInput,
                        format!(
                            "route {:?} accepts publishers with no authentication on the \
                             non-loopback address {listen:?}; bind a loopback address, set \
                             an authentication knob (an RTMP stream_key, an SRT passphrase), or set \
                             allow_open_ingest to true to accept the risk",
                            r.name
                        ),
                    ));
                }
            }
        }
        Ok(())
    }

    /// The runtime admin API's own listener and auth.
    fn validate_admin(&self) -> Result<()> {
        if let Some(admin) = &self.admin {
            if admin.bind.is_empty() {
                return Err(invalid(ConfigField::AdminBind, "must not be empty"));
            }
            if admin.bind == self.bind {
                return Err(invalid(
                    ConfigField::AdminBind,
                    format!(
                        "must differ from bind (both {:?}) — the runtime admin API must never \
                         be reachable on the media listener",
                        admin.bind
                    ),
                ));
            }
            admin.auth.validate()?;
            admin.resolved_allowed_roots()?;
        }
        Ok(())
    }
}
