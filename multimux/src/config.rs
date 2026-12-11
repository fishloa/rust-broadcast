//! multimux configuration: routes + segmentation/window/bind parameters.
//!
//! CLI-first with an optional JSON config file. A route maps one input
//! ([`InputSpec`] — RTSP pull, raw RTP/UDP, MPEG-TS/UDP, MPEG-TS/HTTP,
//! HLS-pull, or RTMP push) to a served stream name.

use crate::dvr::DvrConfig;
use crate::error::{ConfigField, MultimuxError, Result};
use crate::output::OutputKind;
use broadcast_auth::Credentials;
use serde::Deserialize;
use std::net::{IpAddr, SocketAddr};
use std::num::NonZeroU32;
use std::path::Path;
use std::time::Duration;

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
#[serde(tag = "type", rename_all = "snake_case")]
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
    /// Encrypted SRT (`draft-sharabayko-srt-01` §6) is **out of scope**:
    /// [`srt_runtime::io`] does not yet apply the SEK to decrypt DATA
    /// payloads, so no passphrase field is exposed here — see
    /// [`crate::source::srt`]'s module doc. In listener mode this means
    /// **any Caller may publish** (only the first, per-route); a startup log
    /// line warns every time a listener-mode SRT route is wired up.
    /// [`Config::validate`] refuses a listener-mode route on a non-loopback
    /// address unless [`Config::allow_open_ingest`] is set.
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
}

impl std::fmt::Debug for UdpSocketSpec {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("UdpSocketSpec")
            .field("recv_buffer_bytes", &self.recv_buffer_bytes)
            .field("reuse_address", &self.reuse_address)
            .field("multicast_interface", &self.multicast_interface)
            .field("reuse_port", &self.reuse_port)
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
            return Err(MultimuxError::ConfigInvalid {
                field: ConfigField::RoutesInputMulticastInterface,
                reason: "an SRT socket does not join a multicast group".into(),
            });
        }
        self.to_options(field)
    }

    fn to_options(&self, field: ConfigField) -> Result<broadcast_net::net::UdpOptions> {
        let mut options = broadcast_net::net::UdpOptions::new()
            .with_reuse_address(self.reuse_address)
            .with_reuse_port(self.reuse_port);
        if let Some(bytes) = self.recv_buffer_bytes {
            let bytes = u32::try_from(bytes)
                .ok()
                .and_then(NonZeroU32::new)
                .ok_or_else(|| MultimuxError::ConfigInvalid {
                    field,
                    reason: "must be between 1 and 4294967295".into(),
                })?;
            options = options.with_recv_buffer_bytes(bytes);
        }
        if let Some(text) = self.multicast_interface.as_deref() {
            let interface =
                broadcast_net::net::MulticastInterface::parse(text).map_err(|error| {
                    MultimuxError::ConfigInvalid {
                        field: ConfigField::RoutesInputMulticastInterface,
                        reason: error.to_string(),
                    }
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

    /// Reject a zero receive buffer (a request for a zero-length buffer is
    /// never what an operator means) and a `multicast_interface` that is
    /// written like an address or an index but is neither.
    fn validate(&self) -> Result<()> {
        if self.recv_buffer_bytes == Some(0) {
            return Err(MultimuxError::ConfigInvalid {
                field: ConfigField::RoutesInputRecvBufferBytes,
                reason: "must be greater than zero".into(),
            });
        }
        self.to_bind_options()?;
        Ok(())
    }
}

/// JSON shape is untagged — either
/// `{ "username": "...", "password": "..." }` or
/// `{ "bearer_token": "..." }`.
#[non_exhaustive]
#[derive(Clone, Deserialize, PartialEq)]
#[serde(untagged)]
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
#[non_exhaustive]
pub struct DashifPushSpec {
    /// The publishing point URL (`http` or `https`). Userinfo in it is used
    /// as Basic/Digest credentials, as `auth` would be.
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
    /// Never written back out.
    #[serde(default, skip_serializing)]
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
#[non_exhaustive]
pub struct DashifCmafPushSpec {
    /// The publishing point URL (`http` or `https`).
    pub url: String,
    /// `streams` (the default: no manifest; every object of a track goes to
    /// `Streams(<track>.cmf?)`, §6.2 items 2 and 9; the naming the DASH-IF
    /// reference receiver takes) or `manifest` (a DASH manifest goes up and
    /// every object is named by its one pair of templates,
    /// `<track>/init.mp4` and `<track>/<number>.m4s`, §6.2 item 16).
    #[serde(default)]
    pub naming: CmafPushNaming,
    /// Credentials answering the receiver's challenge. Never written back
    /// out.
    #[serde(default, skip_serializing)]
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

/// Validate a push output's [`ReconnectPolicy`] (audit run 7, W19): a zero step
/// reconnects with no delay — a storm against the destination. Named separate
/// from the policy itself because it belongs to the [`Config`] validation pass,
/// not to the shared plain config value.
pub(crate) fn validate_push_reconnect(policy: &ReconnectPolicy) -> Result<()> {
    if policy.backoff.steps.iter().any(|d| d.is_zero()) {
        return Err(MultimuxError::ConfigInvalid {
            field: ConfigField::RoutesOutputsReconnectBackoffSteps,
            reason: "must be greater than 0 (a zero backoff reconnects with no delay)".into(),
        });
    }
    if policy.backoff.cap.is_zero() {
        return Err(MultimuxError::ConfigInvalid {
            field: ConfigField::RoutesOutputsReconnectBackoffCap,
            reason: "must be greater than 0 (a zero max backoff reconnects with no delay)".into(),
        });
    }
    const MAX_BACKOFF: std::time::Duration = std::time::Duration::from_secs(86_400); // 24 h
    if policy.backoff.cap > MAX_BACKOFF {
        return Err(MultimuxError::ConfigInvalid {
            field: ConfigField::RoutesOutputsReconnectBackoffCap,
            reason: "backoff must not exceed 86_400 s (24 h)".into(),
        });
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
#[serde(tag = "scheme", rename_all = "snake_case")]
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
                Err(MultimuxError::ConfigInvalid {
                    field: ConfigField::OutputAuthUsername,
                    reason: "must not be empty".into(),
                })
            }
            OutputAuthSpec::Bearer { token } if token.trim().is_empty() => {
                Err(MultimuxError::ConfigInvalid {
                    field: ConfigField::OutputAuthToken,
                    reason: "must not be empty or blank".into(),
                })
            }
            OutputAuthSpec::Forwarded { user_header, .. } if user_header.is_empty() => {
                Err(MultimuxError::ConfigInvalid {
                    field: ConfigField::OutputAuthUserHeader,
                    reason: "must not be empty".into(),
                })
            }
            OutputAuthSpec::Forwarded {
                forwarded_for_header: Some(header),
                ..
            } if header.is_empty() => Err(MultimuxError::ConfigInvalid {
                field: ConfigField::OutputAuthForwardedForHeader,
                reason: "must not be empty (use null to disable)".into(),
            }),
            OutputAuthSpec::Forwarded {
                trusted_proxies: Some(proxies),
                ..
            } => {
                if proxies.is_empty() {
                    return Err(MultimuxError::ConfigInvalid {
                        field: ConfigField::OutputAuthTrustedProxies,
                        reason: "must not be empty (omit it for loopback only)".into(),
                    });
                }
                for entry in proxies {
                    if let Err(e) = entry.parse::<broadcast_auth::TrustedProxy>() {
                        return Err(MultimuxError::ConfigInvalid {
                            field: ConfigField::OutputAuthTrustedProxies,
                            reason: e.to_string(),
                        });
                    }
                }
                Ok(())
            }
            OutputAuthSpec::SignedUrl { keys } if keys.is_empty() => {
                Err(MultimuxError::ConfigInvalid {
                    field: ConfigField::OutputAuthKeys,
                    reason: "must not be empty".into(),
                })
            }
            OutputAuthSpec::SignedUrl { keys } => {
                for key in keys {
                    if key.kid.is_empty() {
                        return Err(MultimuxError::ConfigInvalid {
                            field: ConfigField::OutputAuthKeysKid,
                            reason: "must not be empty".into(),
                        });
                    }
                    if key.secret.len() < broadcast_auth::SignedUrlKeySet::MIN_SECRET_LEN {
                        return Err(MultimuxError::ConfigInvalid {
                            field: ConfigField::OutputAuthKeysSecret,
                            reason: format!(
                                "must be at least {} bytes, got {}",
                                broadcast_auth::SignedUrlKeySet::MIN_SECRET_LEN,
                                key.secret.len()
                            ),
                        });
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
                    MultimuxError::ConfigInvalid {
                        field: ConfigField::AdminAllowedRoots,
                        reason: format!("{root:?} cannot be resolved: {e}"),
                    }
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
        _ => {}
    }
    if route.dvr.enabled {
        paths.push((
            std::path::Path::new(&route.dvr.archive_root),
            ConfigField::ArchiveRoot,
        ));
    }
    for (path, field) in paths {
        let resolved =
            resolve_for_confinement(path).ok_or_else(|| MultimuxError::ConfigInvalid {
                field,
                reason: format!("{path:?} cannot be resolved for the allowed_roots check"),
            })?;
        if !roots.iter().any(|root| resolved.starts_with(root)) {
            return Err(MultimuxError::ConfigInvalid {
                field,
                reason: format!(
                    "{path:?} is outside admin.allowed_roots (resolved to {resolved:?})"
                ),
            });
        }
    }
    Ok(())
}

/// `path` canonicalised, or — for a path that does not exist yet, such as a
/// DVR archive root — its nearest existing parent canonicalised with the
/// final component appended, so a not-yet-created directory cannot escape a
/// root through `..` or a symlinked parent.
fn resolve_for_confinement(path: &std::path::Path) -> Option<std::path::PathBuf> {
    if let Ok(resolved) = path.canonicalize() {
        return Some(resolved);
    }
    let absolute = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir().ok()?.join(path)
    };
    let parent = absolute.parent()?;
    let name = absolute.file_name()?;
    Some(parent.canonicalize().ok()?.join(name))
}

/// Manual `Debug` (rather than `#[derive(Debug)]`): [`InputSpec::Rtsp`]'s
/// `url` may carry a live camera's `user:pass@` userinfo, so it must never
/// render verbatim; the UDP variants carry no secret but get a tidy summary
/// (the SDP body's length rather than its full text, which can be sizeable).
impl std::fmt::Debug for InputSpec {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            InputSpec::Rtsp { url, auth } => f
                .debug_struct("Rtsp")
                .field("url", &crate::redact::redact_url(url))
                .field("auth", auth)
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
            } => f
                .debug_struct("Srt")
                .field("listen", listen)
                .field("remote", remote)
                .field("stream_id", stream_id)
                .field("latency", latency)
                .field("socket", socket)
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
            InputSpec::Rtsp { url, auth } => {
                validate_rtsp_url(url)?;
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
                if *max_stored_objects == Some(0) {
                    return Err(MultimuxError::ConfigInvalid {
                        field: ConfigField::RoutesInputMaxStoredObjects,
                        reason: "must be greater than zero".into(),
                    });
                }
                if *max_in_flight_bytes == Some(0) {
                    return Err(MultimuxError::ConfigInvalid {
                        field: ConfigField::RoutesInputMaxInFlightBytes,
                        reason: "must be greater than zero".into(),
                    });
                }
                if *max_stored_bytes == Some(0) {
                    return Err(MultimuxError::ConfigInvalid {
                        field: ConfigField::RoutesInputMaxStoredBytes,
                        reason: "must be greater than zero".into(),
                    });
                }
                Ok(())
            }
            InputSpec::Srt {
                listen,
                remote,
                socket,
                ..
            } => {
                socket.to_srt_options(ConfigField::RoutesInputRecvBufferBytes)?;
                match (listen, remote) {
                    (Some(_), Some(_)) => Err(MultimuxError::ConfigInvalid {
                        field: ConfigField::RoutesInputListen,
                        reason: "exactly one of listen/remote must be set, got both".into(),
                    }),
                    (None, None) => Err(MultimuxError::ConfigInvalid {
                        field: ConfigField::RoutesInputListen,
                        reason: "exactly one of listen/remote must be set, got neither".into(),
                    }),
                    (Some(listen), None) => validate_listen_addr(listen),
                    (None, Some(remote)) => validate_host_port(remote),
                }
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
                    Err(MultimuxError::ConfigInvalid {
                        field: ConfigField::RoutesInputPath,
                        reason: "file input path must not be empty".into(),
                    })
                } else {
                    Ok(())
                }
            }
        }
    }
}

impl InputSpec {
    /// The `listen` address of an ingest listener that admits a publisher
    /// with no authentication: an RTMP route without a `stream_key`, a WHIP
    /// route (no ingest auth), or a listener-mode SRT route (no passphrase).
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
                ..
            } => Some(listen),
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
    let parsed = url::Url::parse(url).map_err(|e| MultimuxError::ConfigInvalid {
        field: ConfigField::RoutesInputUrl,
        reason: format!("bad rtsp(s) URL {url:?}: {e}"),
    })?;
    match parsed.scheme() {
        "rtsp" | "rtsps" => Ok(()),
        other => Err(MultimuxError::ConfigInvalid {
            field: ConfigField::RoutesInputUrl,
            reason: format!("scheme must be rtsp or rtsps, got {other:?}"),
        }),
    }
}

/// A TS-over-HTTP/HLS-pull URL must parse and use the `http`/`https` scheme.
fn validate_http_url(url: &str) -> Result<()> {
    let parsed = url::Url::parse(url).map_err(|e| MultimuxError::ConfigInvalid {
        field: ConfigField::RoutesInputUrl,
        reason: format!("bad http(s) URL {url:?}: {e}"),
    })?;
    match parsed.scheme() {
        "http" | "https" => Ok(()),
        other => Err(MultimuxError::ConfigInvalid {
            field: ConfigField::RoutesInputUrl,
            reason: format!("scheme must be http or https, got {other:?}"),
        }),
    }
}

/// An `rtsp_push` output URL: must parse, use the `rtsp`/`rtsps` scheme, and
/// name a host (a cannot-be-a-base URL such as `rtsp:cam` parses but has no
/// authority, and the push transport cannot build a control URL or a dial
/// address from it). Returns a plain reason string so the caller can attach
/// the `routes.outputs[].url` field.
pub(crate) fn validate_rtsp_push_url(url: &str) -> std::result::Result<(), String> {
    let parsed = url::Url::parse(url).map_err(|e| format!("bad rtsp(s) push URL {url:?}: {e}"))?;
    match parsed.scheme() {
        "rtsp" | "rtsps" => {}
        other => return Err(format!("scheme must be rtsp or rtsps, got {other:?}")),
    }
    if parsed.host_str().is_none() {
        return Err(format!(
            "rtsp push URL {url:?} has no host (expected `rtsp://host[:port]/path`)"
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
        Some(AuthSpec::Password { username, .. }) if username.is_empty() => {
            Err(MultimuxError::ConfigInvalid {
                field: ConfigField::RoutesInputAuthUsername,
                reason: "must not be empty".into(),
            })
        }
        Some(AuthSpec::Bearer { bearer_token }) if bearer_token.trim().is_empty() => {
            Err(MultimuxError::ConfigInvalid {
                field: ConfigField::RoutesInputAuthBearerToken,
                reason: "must not be empty or blank".into(),
            })
        }
        Some(_) => Ok(()),
    }
}

/// [`Config::playlist_name`] must be non-empty, end in `.m3u8`, and contain
/// no path separator (it names a single path segment under `/{stream}/`, not
/// a sub-path) — issue #663 "configurable `playlist_name`".
fn validate_playlist_name(name: &str) -> Result<()> {
    if name.is_empty() {
        return Err(MultimuxError::ConfigInvalid {
            field: ConfigField::PlaylistName,
            reason: "must not be empty".into(),
        });
    }
    if !name.ends_with(".m3u8") {
        return Err(MultimuxError::ConfigInvalid {
            field: ConfigField::PlaylistName,
            reason: format!("must end in .m3u8, got {name:?}"),
        });
    }
    if name.contains('/') {
        return Err(MultimuxError::ConfigInvalid {
            field: ConfigField::PlaylistName,
            reason: format!("must not contain a slash, got {name:?}"),
        });
    }
    // `HlsOutput::manifest_routes` mounts `master.m3u8` and `playlist_name`
    // as two separate axum routes on the same per-stream router; the same
    // name for both would panic axum at router-build time (a route
    // conflict) rather than fail with a clean config error, so reject it
    // here instead.
    if name == "master.m3u8" {
        return Err(MultimuxError::ConfigInvalid {
            field: ConfigField::PlaylistName,
            reason: "must not be \"master.m3u8\" (that name is the master playlist route)".into(),
        });
    }
    if name == "iframe.m3u8" {
        return Err(MultimuxError::ConfigInvalid {
            field: ConfigField::PlaylistName,
            reason: "must not be \"iframe.m3u8\" (that name is the I-frame playlist route)".into(),
        });
    }
    Ok(())
}

/// A UDP bind address must parse as `host:port`.
fn validate_udp_addr(addr: &str) -> Result<()> {
    addr.parse::<SocketAddr>()
        .map(|_| ())
        .map_err(|e| MultimuxError::ConfigInvalid {
            field: ConfigField::RoutesInputAddr,
            reason: format!("bad UDP address {addr:?}: {e}"),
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
        return Err(MultimuxError::ConfigInvalid {
            field: ConfigField::RoutesInputPublishingPoint,
            reason: reason.into(),
        });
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
            return Err(MultimuxError::ConfigInvalid {
                field: ConfigField::RoutesInputMaxObjectBytes,
                reason: reason.into(),
            });
        }
    }
    if let Some(t) = body_timeout_secs
        && (t <= 0.0 || Duration::try_from_secs_f64(t).is_err())
    {
        return Err(MultimuxError::ConfigInvalid {
            field: ConfigField::RoutesInputBodyTimeoutSecs,
            reason: "must be finite, greater than zero and within range".into(),
        });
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
    addr.parse::<SocketAddr>()
        .map(|_| ())
        .map_err(|e| MultimuxError::ConfigInvalid {
            field: ConfigField::RoutesInputListen,
            reason: format!("bad listen address {addr:?}: {e}"),
        })
}

/// A caller-mode SRT `remote` may be a hostname (`SrtSocket::connect` resolves
/// it via `ToSocketAddrs`, unlike a bind address, which must be a literal
/// socket address), so it is checked as a bare `host:port` by the crate that
/// owns the SRT authority syntax, [`srt_runtime::SrtUrl::parse_endpoint`]. See
/// [`InputSpec::Srt`]'s `remote` doc (`"remote-host:9000"`).
fn validate_host_port(addr: &str) -> Result<()> {
    srt_runtime::SrtUrl::parse_endpoint(addr)
        .map(|_| ())
        .map_err(|rejection| MultimuxError::ConfigInvalid {
            field: ConfigField::RoutesInputRemote,
            reason: format!("bad host:port {addr:?}: {rejection}"),
        })
}

/// A multicast group must parse as an IP address and actually be multicast
/// (RFC 1112 §4 IPv4 224.0.0.0/4; RFC 4291 §2.7 IPv6 `ff00::/8`) — a unicast
/// address here would silently fail (or worse, do nothing useful) at the
/// OS-level `IP_ADD_MEMBERSHIP`/`IPV6_JOIN_GROUP` join, so it's rejected at
/// config time instead.
fn validate_multicast_group(group: &str) -> Result<()> {
    let ip: IpAddr = group.parse().map_err(|e| MultimuxError::ConfigInvalid {
        field: ConfigField::RoutesInputMulticastGroup,
        reason: format!("bad multicast group {group:?}: {e}"),
    })?;
    if !ip.is_multicast() {
        return Err(MultimuxError::ConfigInvalid {
            field: ConfigField::RoutesInputMulticastGroup,
            reason: format!("{group} is not a multicast address"),
        });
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
        return Err(MultimuxError::ConfigInvalid {
            field: ConfigField::RoutesInputSdp,
            reason: "must not be empty".into(),
        });
    }
    let Some(path) = sdp.strip_prefix('@') else {
        return sdp_types::Session::parse(sdp.as_bytes())
            .map(|_| ())
            .map_err(|e| MultimuxError::ConfigInvalid {
                field: ConfigField::RoutesInputSdp,
                reason: format!("unparsable inline SDP: {e}"),
            });
    };
    if path.is_empty() {
        return Err(MultimuxError::ConfigInvalid {
            field: ConfigField::RoutesInputSdp,
            reason: "@ file reference must name a path".into(),
        });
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
    /// Continue and publish the report.
    #[default]
    Report,
    /// End the run at the report.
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
            Self::Report => "Report",
            Self::Fail => "Fail",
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
#[serde(default)]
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
                return Err(MultimuxError::ConfigInvalid {
                    field: ConfigField::AudioProfiles,
                    reason: format!("duplicate track selector {:?}", decl.track),
                });
            }
        }
        Ok(())
    }

    pub(crate) fn validate_audio_rendition_sources(&self, playlist_name: &str) -> Result<()> {
        if self.audio_rendition_sources.is_empty() {
            return Ok(());
        }
        let invalid = |reason: String| MultimuxError::ConfigInvalid {
            field: ConfigField::AudioRenditionSources,
            reason,
        };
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
    pub(crate) fn validate_standalone(&self, playlist_name: &str) -> Result<()> {
        self.validate_audio_rendition_sources(playlist_name)?;
        self.validate_audio_profiles()?;
        if self.name.is_empty() {
            return Err(MultimuxError::ConfigInvalid {
                field: ConfigField::RoutesName,
                reason: "must not be empty".into(),
            });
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
            return Err(MultimuxError::ConfigInvalid {
                field: ConfigField::RoutesName,
                reason: format!(
                    "must be at most {MAX_ROUTE_NAME_LEN} bytes, got {}",
                    self.name.len()
                ),
            });
        }
        if !self
            .name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
        {
            return Err(MultimuxError::ConfigInvalid {
                field: ConfigField::RoutesName,
                reason: format!(
                    "must contain only ASCII letters, digits, '.', '_' or '-' (it is both a \
                     URL path segment and an on-disk directory name), got {:?}",
                    self.name
                ),
            });
        }
        if self.name == "." || self.name == ".." {
            return Err(MultimuxError::ConfigInvalid {
                field: ConfigField::RoutesName,
                reason: format!(
                    "{:?} is a path-traversal component, not a route name (the DVR/catch-up \
                     archive dir would escape archive_root)",
                    self.name
                ),
            });
        }
        // A trailing '.' or ' ' is dropped by Windows and confuses some
        // shells/tools; reject it portably rather than only on Windows
        // (item 7).
        if self.name.ends_with('.') || self.name.ends_with(' ') {
            return Err(MultimuxError::ConfigInvalid {
                field: ConfigField::RoutesName,
                reason: format!("must not end with '.' or a space, got {:?}", self.name),
            });
        }
        // Windows reserved device names (case-insensitive, with or without an
        // extension) are not usable as a directory component on Windows and
        // must not become an archive directory (item 7).
        if is_windows_reserved_name(&self.name) {
            return Err(MultimuxError::ConfigInvalid {
                field: ConfigField::RoutesName,
                reason: format!(
                    "{:?} is a reserved device name on Windows (CON, PRN, AUX, NUL, COM1-9, LPT1-9) and cannot be a route/archive directory name",
                    self.name
                ),
            });
        }
        let holds_objects = matches!(self.input, InputSpec::DashifInterface2 { .. });
        if holds_objects && !self.outputs.is_empty() {
            return Err(MultimuxError::ConfigInvalid {
                field: ConfigField::RoutesOutputs,
                reason: format!(
                    "route {:?} receives DASH-IF Interface-2 objects, which are served as \
                     received: set \"outputs\": []",
                    self.name
                ),
            });
        }
        if !holds_objects && self.outputs.is_empty() {
            return Err(MultimuxError::ConfigInvalid {
                field: ConfigField::RoutesOutputs,
                reason: format!("route {:?} has no outputs configured", self.name),
            });
        }
        if let Some(declared) = self.declared_bandwidth_bps
            && (declared == 0 || declared > u64::from(u32::MAX))
        {
            return Err(MultimuxError::ConfigInvalid {
                field: ConfigField::RoutesDeclaredBandwidthBps,
                reason: "must be > 0 and <= u32::MAX".into(),
            });
        }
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
            return Err(MultimuxError::ConfigInvalid {
                field: ConfigField::RoutesOutputs,
                reason: format!(
                    "route {:?} configures both \"ts_hls\" and an fMP4-based output \
                     (\"llhls\"/\"dash\"/\"ll_dash\"/\"smooth\") — a route's container (fMP4 vs. classic \
                     TS) is one property shared by every output on it, since a Trunk has only \
                     one segment ring per program; run two routes against the same source \
                     instead, one per container",
                    self.name
                ),
            });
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
            return Err(MultimuxError::ConfigInvalid {
                field: ConfigField::RoutesOutputs,
                reason: format!(
                    "route {:?} configures the \"catchup\" output but has no DVR archive \
                     enabled (\"routes.dvr.enabled\": true) — there would be nothing to serve",
                    self.name
                ),
            });
        }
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
                | OutputKind::RtspPush { format, .. } => *format,
                _ => None,
            };
            if let Some(bad @ (PushFormat::Mp4 | PushFormat::Mkv)) = format {
                return Err(MultimuxError::ConfigInvalid {
                    field: ConfigField::RoutesOutputsFormat,
                    reason: format!(
                        "push output format {:?} is not implemented — only \"ts\" is \
                         currently supported for push outputs (srt_push/rtmp_push/rtsp_push)",
                        bad.name()
                    ),
                });
            }
        }
        // Audit run 7, W19: a zero backoff (either bound) reconnects with no
        // delay — a reconnect storm against the destination. Reject it here,
        // at config-validation time, rather than letting a push task spin.
        for kind in &self.outputs {
            let reconnect = match kind {
                OutputKind::SrtPush { reconnect, .. }
                | OutputKind::RtmpPush { reconnect, .. }
                | OutputKind::RtspPush { reconnect, .. } => reconnect.as_ref(),
                _ => None,
            };
            if let Some(policy) = reconnect {
                validate_push_reconnect(policy)?;
            }
        }
        // Audit W17: an `srt_push` URL is parsed/validated at config time so a
        // bad host/port/query surfaces as a config error (also on admin
        // add/reload), not when the push task first dials.
        for kind in &self.outputs {
            if let OutputKind::SrtPush { url, socket, .. } = kind {
                socket.to_srt_options(ConfigField::RoutesOutputsRecvBufferBytes)?;
                crate::push::validate_srt_url(url).map_err(|reason| {
                    MultimuxError::ConfigInvalid {
                        field: ConfigField::RoutesOutputsUrl,
                        reason,
                    }
                })?;
            }
        }
        // A `dashif_push` output is validated by the engine's own
        // configuration rules (#4538), so a bad URL or playlist name is a
        // config error rather than a push task that never starts.
        for kind in &self.outputs {
            if let OutputKind::DashifCmafPush(spec) = kind {
                crate::push::cmaf::sender_config(spec)
                    .map_err(|(field, reason)| MultimuxError::ConfigInvalid { field, reason })?;
                if let Some(identity) = &spec.client_certificate {
                    crate::source::client_host::client_identity(identity).map_err(|reason| {
                        MultimuxError::ConfigInvalid {
                            field: ConfigField::RoutesOutputsClientCertificate,
                            reason,
                        }
                    })?;
                }
            }
            if let OutputKind::DashifPush(spec) = kind {
                crate::push::dashif::sender_config(spec, jiff::Timestamp::UNIX_EPOCH)
                    .map_err(|(field, reason)| MultimuxError::ConfigInvalid { field, reason })?;
                if let Some(identity) = &spec.client_certificate {
                    crate::source::client_host::client_identity(identity).map_err(|reason| {
                        MultimuxError::ConfigInvalid {
                            field: ConfigField::RoutesOutputsClientCertificate,
                            reason,
                        }
                    })?;
                }
            }
        }
        // An `rtsp_push` URL is parsed/validated at config time too, so a URL
        // with no authority (`rtsp:cam`, which `url` parses but which names no
        // host) surfaces as a config error, not a panic when the push task
        // first builds its control URL.
        for kind in &self.outputs {
            if let OutputKind::RtspPush { url, .. } = kind {
                validate_rtsp_push_url(url).map_err(|reason| MultimuxError::ConfigInvalid {
                    field: ConfigField::RoutesOutputsUrl,
                    reason,
                })?;
            }
        }
        // Issue #743: `OutputKind::Whep`'s `listen` field needs the same
        // `host:port` validation `InputSpec::Whip`'s own `listen` gets below.
        #[cfg(feature = "whep")]
        for kind in &self.outputs {
            if let OutputKind::Whep { listen } = kind {
                validate_listen_addr(listen)?;
            }
        }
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
                return Err(MultimuxError::ConfigInvalid {
                    field: ConfigField::RoutesOutputs,
                    reason: format!(
                        "route {:?} mounts {path:?} from more than one output (or from \
                         playlist_name); each path may be served by exactly one output",
                        self.name
                    ),
                });
            }
        }
        self.validate_dvr()?;
        self.input.validate()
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
            return Err(MultimuxError::ConfigInvalid {
                field: ConfigField::RoutesDvr,
                reason: reason.to_string(),
            });
        }
        if self.dvr.enabled && self.name.len() > crate::dvr::MAX_DVR_ROUTE_NAME_LEN {
            return Err(MultimuxError::ConfigInvalid {
                field: ConfigField::RoutesName,
                reason: format!(
                    "must be at most {} bytes when DVR is enabled (each program's archive is \
                     named `<route>@<program_number>`), got {}",
                    crate::dvr::MAX_DVR_ROUTE_NAME_LEN,
                    self.name.len()
                ),
            });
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
    /// or ended short of its declared length: `"drop"` (the default) drops it
    /// and reports it, `"deliver-flagged"` delivers it with its sample marked
    /// damaged. A config without the key behaves as it did before it existed.
    #[serde(default)]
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
    /// Ingest connect-handshake timeout, in seconds, applied to every route's
    /// source (issue #663 P5, audit-ingest #3) — see
    /// [`broadcast_net::timeouts::Timeouts::connect`]. The JSON value stays
    /// seconds.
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
            max_blocking_reloads_per_route: default_max_blocking_reloads_per_route(),
            max_concurrent_warms_per_route: default_max_concurrent_warms_per_route(),
            whep_media_sockets_per_ip: default_whep_media_sockets_per_ip(),
            max_request_body_bytes: crate::origin::DEFAULT_MAX_REQUEST_BODY_BYTES,
            max_ingest_pes_unit_bytes: default_max_ingest_pes_unit_bytes(),
            damaged_units: transmux::UnitLossPolicy::default(),
            max_http_body_bytes: default_max_http_body_bytes(),
            max_inflight_fetches: default_max_inflight_fetches(),
            live_event_queue_bytes: default_live_event_queue_bytes(),
            signalling_max_pending_requests: default_signalling_max_pending_requests(),
            signalling_max_body_bytes: default_signalling_max_body_bytes(),
            signalling_read_timeout: default_signalling_read_timeout_secs(),
            concurrency_queue: crate::origin::DEFAULT_QUEUE_TIMEOUT,
            ingest_connect_timeout: crate::source::DEFAULT_CONNECT_TIMEOUT,
            ingest_read_timeout: crate::source::DEFAULT_READ_TIMEOUT,
            healthy_connection: default_healthy_connection(),
            blocking_wait: default_blocking_wait(),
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
fn validate_timeout(field: ConfigField, timeout: Duration) -> Result<()> {
    if timeout.is_zero() || timeout > max_timeout() {
        return Err(MultimuxError::ConfigInvalid {
            field,
            reason: format!(
                "must be a positive number of seconds in (0, {MAX_TIMEOUT_SECS}], got {} s",
                timeout.as_secs_f64()
            ),
        });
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
        let cfg: Config =
            serde_json::from_slice(&bytes).map_err(|e| MultimuxError::ConfigParse {
                path: path.to_path_buf(),
                reason: e.to_string(),
            })?;
        cfg.validate()?;
        Ok(cfg)
    }

    /// Reject empty route sets, duplicate stream names, nonsensical timing,
    /// and any route whose [`InputSpec`] fails its own field validation.
    pub fn validate(&self) -> Result<()> {
        if self.routes.is_empty() {
            return Err(MultimuxError::ConfigInvalid {
                field: ConfigField::Routes,
                reason: "no routes configured".into(),
            });
        }
        if self.target_duration.is_zero() {
            return Err(MultimuxError::ConfigInvalid {
                field: ConfigField::TargetDurationSecs,
                reason: "must be positive".into(),
            });
        }
        // Upper bound too: an unreasonably large target duration is nonsensical
        // for a live origin (24 h is a policy choice, not a `Duration` overflow
        // guard — that would only bite past ~1.8e19 s), and it would also fail
        // the DASH `xs:duration` render and 404 the manifest. Reject it up
        // front, with a clear error.
        if self.target_duration > max_target_duration() {
            return Err(MultimuxError::ConfigInvalid {
                field: ConfigField::TargetDurationSecs,
                reason: format!(
                    "must not exceed {MAX_TARGET_DURATION_SECS} seconds (24 h), got {} s",
                    self.target_duration.as_secs_f64()
                ),
            });
        }
        if self.part_target.is_zero() {
            return Err(MultimuxError::ConfigInvalid {
                field: ConfigField::PartTarget,
                reason: "must be positive".into(),
            });
        }
        // A part/chunk must fit inside a whole segment: `LlDashPackager::new`
        // (transmux/src/ll_dash/mpd.rs) rejects `chunk_duration > segment_duration`,
        // and `crate::output::ll_dash` builds the packager with
        // `chunk = part_target_ms / 1000` and `segment = target_duration_secs`.
        // Reject the combination here, where it can carry a clear error, rather
        // than letting every MPD request for an `ll_dash` route fail at runtime.
        if self.part_target > self.target_duration {
            return Err(MultimuxError::ConfigInvalid {
                field: ConfigField::PartTarget,
                reason: format!(
                    "a part/chunk duration of {} s must not exceed target_duration_secs ({} s) \
                     — a part is a sub-division of a whole segment",
                    self.part_target.as_secs_f64(),
                    self.target_duration.as_secs_f64()
                ),
            });
        }
        if self.window_segments == 0 {
            return Err(MultimuxError::ConfigInvalid {
                field: ConfigField::WindowSegments,
                reason: "must be positive".into(),
            });
        }
        validate_timeout(ConfigField::BlockingWaitTimeoutSecs, self.blocking_wait)?;
        if self.request_timeout <= self.blocking_wait {
            return Err(MultimuxError::ConfigInvalid {
                field: ConfigField::RequestTimeoutSecs,
                reason: format!(
                    "must exceed blocking_wait_timeout_secs ({} s), got {} s",
                    self.blocking_wait.as_secs_f64(),
                    self.request_timeout.as_secs_f64()
                ),
            });
        }
        if self.request_timeout <= Duration::from_secs_f64(MIN_REQUEST_TIMEOUT_SECS) {
            return Err(MultimuxError::ConfigInvalid {
                field: ConfigField::RequestTimeoutSecs,
                reason: format!(
                    "must exceed {MIN_REQUEST_TIMEOUT_SECS} (the LL-HLS blocking-reload cap), \
                     got {} s",
                    self.request_timeout.as_secs_f64()
                ),
            });
        }
        if self.max_concurrent_requests == 0 {
            return Err(MultimuxError::ConfigInvalid {
                field: ConfigField::MaxConcurrentRequests,
                reason: "must be positive".into(),
            });
        }
        if self.whep_media_sockets_per_ip == 0 {
            return Err(MultimuxError::ConfigInvalid {
                field: ConfigField::WhepMediaSocketsPerIp,
                reason: "must be positive".into(),
            });
        }
        if self.max_concurrent_warms_per_route == 0 {
            return Err(MultimuxError::ConfigInvalid {
                field: ConfigField::MaxConcurrentWarmsPerRoute,
                reason: "must be positive".into(),
            });
        }
        if self.max_blocking_reloads_per_route == 0 {
            return Err(MultimuxError::ConfigInvalid {
                field: ConfigField::MaxBlockingReloadsPerRoute,
                reason: "must be positive".into(),
            });
        }
        if self.max_request_body_bytes == 0 {
            return Err(MultimuxError::ConfigInvalid {
                field: ConfigField::MaxRequestBodyBytes,
                reason: "must be positive".into(),
            });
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
            return Err(MultimuxError::ConfigInvalid {
                field: ConfigField::ReconnectMaxWaitSecs,
                reason: "must not be below reconnect_first_wait_secs".into(),
            });
        }
        if !self.reconnect_growth.is_finite() || self.reconnect_growth < 1.0 {
            return Err(MultimuxError::ConfigInvalid {
                field: ConfigField::ReconnectGrowth,
                reason: "must be a finite factor of at least 1".into(),
            });
        }
        if self.concurrency_queue.is_zero() || self.concurrency_queue > max_timeout() {
            return Err(MultimuxError::ConfigInvalid {
                field: ConfigField::ConcurrencyQueueTimeoutSecs,
                reason: "must be a finite, positive number of seconds".into(),
            });
        }
        if self.signalling_read_timeout.is_zero() || self.signalling_read_timeout > max_timeout() {
            return Err(MultimuxError::ConfigInvalid {
                field: ConfigField::SignallingReadTimeoutSecs,
                reason: "must be a finite, positive number of seconds".into(),
            });
        }
        validate_playlist_name(&self.playlist_name)?;
        if let Some(output_auth) = &self.output_auth {
            output_auth.validate()?;
        }
        // Case-insensitive duplicate detection: `Cam1` and `cam1` share
        // `archive_root/<name>` on a case-insensitive filesystem (APFS's
        // default, NTFS), so their DVR archives would silently collide even
        // though the two names are distinct URL segments. Fold to lowercase
        // (Unicode-aware) for the collision key.
        let mut seen = std::collections::HashSet::new();
        for r in &self.routes {
            let key = r.name.to_lowercase();
            if !seen.insert(key) {
                return Err(MultimuxError::ConfigInvalid {
                    field: ConfigField::Routes,
                    reason: format!(
                        "duplicate stream name {:?} (names are compared case-insensitively \
                         — two names differing only in case would share one DVR archive \
                         directory)",
                        r.name
                    ),
                });
            }
            r.validate_standalone(&self.playlist_name)?;
            r.validate_dvr()?;
            if let Some(admin) = &self.admin {
                admin.check_route_paths(r)?;
            }
            let validate = if r.audio_rendition_sources.is_empty() {
                hls_runtime::server::validate_audio_renditions(&r.audio_renditions)
            } else {
                hls_runtime::server::validate_audio_renditions_relaxed(&r.audio_renditions)
            };
            validate.map_err(|e| MultimuxError::ConfigInvalid {
                field: ConfigField::AudioRenditions,
                reason: e.to_string(),
            })?;
            hls_runtime::server::validate_closed_caption_overrides(&r.closed_caption_overrides)
                .map_err(|e| MultimuxError::ConfigInvalid {
                    field: ConfigField::ClosedCaptionOverrides,
                    reason: e.to_string(),
                })?;
        }
        if !self.allow_open_ingest {
            for r in &self.routes {
                if let Some(listen) = r.input.open_ingest_listen()
                    && !listen_is_loopback(listen)
                {
                    return Err(MultimuxError::ConfigInvalid {
                        field: ConfigField::RoutesInput,
                        reason: format!(
                            "route {:?} accepts publishers with no authentication on the \
                             non-loopback address {listen:?}; bind a loopback address, set \
                             an authentication knob (e.g. an RTMP stream_key), or set \
                             allow_open_ingest to true to accept the risk",
                            r.name
                        ),
                    });
                }
            }
        }
        if let Some(admin) = &self.admin {
            if admin.bind.is_empty() {
                return Err(MultimuxError::ConfigInvalid {
                    field: ConfigField::AdminBind,
                    reason: "must not be empty".into(),
                });
            }
            if admin.bind == self.bind {
                return Err(MultimuxError::ConfigInvalid {
                    field: ConfigField::AdminBind,
                    reason: format!(
                        "must differ from bind (both {:?}) — the runtime admin API must never \
                         be reachable on the media listener",
                        admin.bind
                    ),
                });
            }
            admin.auth.validate()?;
            admin.resolved_allowed_roots()?;
        }
        Ok(())
    }
}

#[cfg(all(test, feature = "whip", feature = "whep"))]
mod damage_policy_config_tests {
    use super::*;

    /// A route's `damage_policy` is plain JSON: the default reports
    /// everything, and `"fail"` on a severity is what ends that input's run.
    #[test]
    fn a_route_states_its_damage_policy_in_json() {
        let json = serde_json::json!({
            "name": "r",
            "outputs": ["llhls"],
            "input": { "type": "hls_pull", "url": "http://h/x.m3u8" },
        });
        let route: Route = serde_json::from_value(json.clone()).expect("a route");
        assert_eq!(
            route
                .damage_policy
                .policy()
                .decision(&broadcast_core::damage::Damage::new(
                    broadcast_core::damage::DamageKind::MediaUnitDropped,
                    broadcast_core::damage::Severity::Degraded,
                    "PES packet",
                )),
            broadcast_core::damage::Disposition::Report,
            "the default reports and keeps ingesting"
        );

        let mut fail = json;
        fail["damage_policy"] = serde_json::json!({ "degraded": "Fail" });
        let route: Route = serde_json::from_value(fail).expect("a route with a policy");
        assert_eq!(
            route
                .damage_policy
                .policy()
                .decision(&broadcast_core::damage::Damage::new(
                    broadcast_core::damage::DamageKind::MediaUnitDropped,
                    broadcast_core::damage::Severity::Degraded,
                    "PES packet",
                )),
            broadcast_core::damage::Disposition::Fail,
        );
    }
}

#[cfg(all(test, feature = "whip", feature = "whep"))]
mod tests {
    use super::*;

    fn config_with_input(input: &str, allow_open_ingest: bool) -> Config {
        let json = format!(
            r#"{{
                "allow_open_ingest": {allow_open_ingest},
                "routes": [
                    {{ "name": "cam", "input": {input}, "outputs": [ "llhls" ] }}
                ]
            }}"#
        );
        serde_json::from_str(&json).unwrap()
    }

    /// The three process-wide pull and live input bounds default to the values
    /// the server always used, are read from their JSON keys, and a zero is a
    /// parse error.
    #[test]
    fn the_input_bounds_default_parse_and_reject_zero() {
        let default = Config::default().pull_limits();
        assert_eq!(default, crate::source::PullLimits::default());
        let parsed: Config = serde_json::from_str(
            r#"{"routes": [], "max_http_body_bytes": 1000, "max_inflight_fetches": 3,
                "live_event_queue_bytes": 77}"#,
        )
        .unwrap();
        assert_eq!(
            parsed.pull_limits(),
            crate::source::PullLimits {
                max_http_body_bytes: 1000,
                max_inflight_fetches: 3,
                live_event_queue_bytes: 77,
            }
        );
        assert!(
            serde_json::from_str::<Config>(r#"{"routes": [], "max_inflight_fetches": 0}"#).is_err()
        );
    }

    /// The signalling bounds default to what the listeners always used, are
    /// read from their JSON keys, and a zero count or size is a parse error.
    #[test]
    fn the_signalling_bounds_default_parse_and_reject_zero() {
        assert_eq!(
            Config::default().signalling_limits(),
            SignallingLimits::for_profile(broadcast_core::Profile::Server)
        );
        let parsed: Config = serde_json::from_str(
            r#"{"routes": [], "signalling_max_pending_requests": 3,
                "signalling_max_body_bytes": 99, "signalling_read_timeout_secs": 2}"#,
        )
        .unwrap();
        assert_eq!(
            parsed.signalling_limits(),
            SignallingLimits {
                max_pending_requests: 3,
                max_body_bytes: 99,
                read_timeout: Duration::from_secs(2),
            }
        );
        assert!(
            serde_json::from_str::<Config>(r#"{"routes": [], "signalling_max_body_bytes": 0}"#)
                .is_err()
        );
    }

    #[test]
    fn the_idr_fallback_default_and_tokens() {
        let parse = |value: &str| -> TsHlsIdrFallback { serde_json::from_str(value).unwrap() };
        assert_eq!(parse("\"auto\""), TsHlsIdrFallback::default());
        assert_eq!(parse("\"never\""), TsHlsIdrFallback::Never);
        assert_eq!(parse("{\"targets\": 4}"), TsHlsIdrFallback::Targets(4));
        let target = Duration::from_secs(1);
        assert_eq!(
            TsHlsIdrFallback::Auto.for_segmenter().bound(target),
            IDR_FALLBACK_MIN
        );
    }

    /// The WHEP media socket count defaults to 8, is read from the JSON key and is rejected at
    /// zero, naming its field.
    #[test]
    fn the_whep_media_socket_count_defaults_parses_and_rejects_zero() {
        let default: Config = serde_json::from_str(r#"{"routes": []}"#).unwrap();
        assert_eq!(default.whep_media_sockets_per_ip, 8);
        let set: Config =
            serde_json::from_str(r#"{"routes": [], "whep_media_sockets_per_ip": 3}"#).unwrap();
        assert_eq!(set.whep_media_sockets_per_ip, 3);
        let mut zero = config_with_input(
            r#"{ "type": "rtsp", "url": "rtsp://127.0.0.1:554/s" }"#,
            false,
        );
        zero.validate().expect("the default is valid");
        zero.whep_media_sockets_per_ip = 0;
        assert!(matches!(
            zero.validate(),
            Err(MultimuxError::ConfigInvalid { field, .. }) if field == ConfigField::WhepMediaSocketsPerIp
        ));
    }

    /// Secure-by-default ingest (#1142): a listener that admits a publisher
    /// with no authentication is refused on a non-loopback address unless the
    /// config opts in with `allow_open_ingest`.
    ///
    /// Biting test: drop the check in `Config::validate` and the "refused"
    /// half fails; make the check ignore the flag and the opt-in half fails.
    #[test]
    fn open_ingest_on_a_public_address_needs_an_explicit_opt_in() {
        let open = [
            r#"{ "type": "rtmp", "listen": "0.0.0.0:1935" }"#,
            r#"{ "type": "rtmp", "listen": "[::]:1935", "app": "live" }"#,
            r#"{ "type": "srt", "listen": "192.0.2.10:9000" }"#,
        ];
        for input in open {
            let err = config_with_input(input, false)
                .validate()
                .expect_err(&format!("{input} must be refused"));
            assert!(
                matches!(&err, MultimuxError::ConfigInvalid { field: ConfigField::RoutesInput, reason }
                    if reason.contains("allow_open_ingest")),
                "{input}: {err:?}"
            );
            config_with_input(input, true)
                .validate()
                .unwrap_or_else(|e| panic!("{input} with the opt-in: {e:?}"));
        }
    }

    /// An authenticated RTMP listener, a loopback listener and a caller-mode
    /// SRT input are not open ingest and need no opt-in.
    #[test]
    fn authenticated_loopback_and_caller_inputs_need_no_opt_in() {
        for input in [
            r#"{ "type": "rtmp", "listen": "0.0.0.0:1935", "stream_key": "k" }"#,
            r#"{ "type": "rtmp", "listen": "127.0.0.1:1935" }"#,
            r#"{ "type": "rtmp", "listen": "[::1]:1935" }"#,
            r#"{ "type": "srt", "listen": "127.0.0.1:9000" }"#,
            r#"{ "type": "srt", "remote": "origin.example.com:9000" }"#,
        ] {
            config_with_input(input, false)
                .validate()
                .unwrap_or_else(|e| panic!("{input}: {e:?}"));
        }
    }

    /// `allow_open_ingest` defaults to `false`.
    #[test]
    fn allow_open_ingest_defaults_to_false() {
        assert!(!Config::default().allow_open_ingest);
        let cfg: Config = serde_json::from_str(r#"{ "routes": [] }"#).unwrap();
        assert!(!cfg.allow_open_ingest);
    }

    // --- W5 (audit run 7): route-name safety and router-build panics ---

    /// A route named `..` (or `.`) makes `<archive_root>/<name>` escape the
    /// archive root, so the DVR writes `pN.*` outside it. A name with a
    /// character outside `[A-Za-z0-9._-]` (notably `*`) panics axum's
    /// nest-wildcard handling at router build.
    ///
    /// Biting test: remove the charset/dot-segment check in
    /// `validate_standalone` and every case here validates `Ok`.
    #[test]
    fn route_name_traversal_and_exotic_chars_are_rejected() {
        for bad in ["..", ".", "a/b", "a*b", "a b", "a\u{00e9}b", ""] {
            let json = format!(
                r#"{{
                    "routes": [
                        {{
                          "name": {bad_json},
                          "input": {{ "type": "rtsp", "url": "rtsp://host/s1" }},
                          "outputs": [ "llhls" ]
                        }}
                    ]
                }}"#,
                bad_json = serde_json::to_string(bad).unwrap()
            );
            let cfg: Config = serde_json::from_str(&json).unwrap();
            let err = cfg
                .validate()
                .expect_err(&format!("route name {bad:?} must be rejected"));
            assert!(
                matches!(err, MultimuxError::ConfigInvalid { field, .. } if field == ConfigField::RoutesName),
                "route name {bad:?} gave the wrong error: {err:?}"
            );
        }
    }

    /// Case-insensitive duplicate names are rejected: `Cam1` and `cam1`
    /// share one DVR archive directory on a case-insensitive filesystem.
    ///
    /// Biting test: switch `Config::validate`'s seen-set back to
    /// `r.name.as_str()` and this config validates `Ok`.
    #[test]
    fn case_insensitive_duplicate_route_names_are_rejected() {
        let json = r#"{
            "routes": [
                { "name": "Cam1",
                  "input": { "type": "rtsp", "url": "rtsp://host/a" },
                  "outputs": [ "llhls" ] },
                { "name": "cam1",
                  "input": { "type": "rtsp", "url": "rtsp://host/b" },
                  "outputs": [ "llhls" ] }
            ]
        }"#;
        let cfg: Config = serde_json::from_str(json).unwrap();
        let err = cfg
            .validate()
            .expect_err("names differing only in case must collide");
        assert!(
            matches!(err, MultimuxError::ConfigInvalid { field, .. } if field == ConfigField::Routes),
            "got {err:?}"
        );
    }

    /// An over-long name, and names carrying a NUL or an encoded traversal
    /// component, are rejected as config errors (audit run 7, A4).
    ///
    /// Biting test: drop the length cap / charset check and these validate.
    #[test]
    fn over_long_and_nul_and_encoded_names_are_rejected() {
        let long = "a".repeat(MAX_ROUTE_NAME_LEN + 1);
        let nul = "cam x";
        for bad in [long.as_str(), nul, "cam%2e%2e", "cam "] {
            let json = format!(
                r#"{{
                    "routes": [
                        {{ "name": {name},
                           "input": {{ "type": "rtsp", "url": "rtsp://host/a" }},
                           "outputs": [ "llhls" ] }}
                    ]
                }}"#,
                name = serde_json::to_string(bad).unwrap()
            );
            let cfg: Config = serde_json::from_str(&json).unwrap();
            assert!(
                matches!(
                    cfg.validate(),
                    Err(crate::error::MultimuxError::ConfigInvalid { .. })
                ),
                "route name {bad:?} must be rejected"
            );
        }
    }

    /// Item 7: Windows reserved device names (case-insensitive, with or
    /// without an extension) and a trailing '.'/' ' are rejected as route
    /// names.
    ///
    /// Biting test: remove the reserved-name / trailing checks and every case
    /// validates.
    #[test]
    fn windows_reserved_and_trailing_dot_names_are_rejected() {
        for bad in [
            "CON", "con", "Con", "con.txt", "PRN", "AUX", "NUL", "COM1", "com9.log", "LPT1",
            "lpt9", "cam.", "cam ", "CAM1.",
        ] {
            let json = format!(
                r#"{{
                    "routes": [
                        {{ "name": {name},
                           "input": {{ "type": "rtsp", "url": "rtsp://host/a" }},
                           "outputs": [ "llhls" ] }}
                    ]
                }}"#,
                name = serde_json::to_string(bad).unwrap()
            );
            let cfg: Config = serde_json::from_str(&json).unwrap();
            assert!(
                matches!(
                    cfg.validate(),
                    Err(crate::error::MultimuxError::ConfigInvalid { .. })
                ),
                "route name {bad:?} must be rejected"
            );
        }
        // A name that merely CONTAINS a reserved token is fine.
        for good in ["contact", "console1", "cam.com1", "com"] {
            let json = format!(
                r#"{{
                    "routes": [
                        {{ "name": "{good}",
                           "input": {{ "type": "rtsp", "url": "rtsp://host/a" }},
                           "outputs": [ "llhls" ] }}
                    ]
                }}"#
            );
            let cfg: Config = serde_json::from_str(&json).unwrap();
            cfg.validate()
                .unwrap_or_else(|e| panic!("{good:?} must validate, got {e:?}"));
        }
    }

    /// Safe names still validate — the guard must not reject legitimate
    /// hostnames/IDs.
    #[test]
    fn ordinary_route_names_still_validate() {
        for good in ["cam1", "cam-1", "cam_1", "a.b.c", "CAM1"] {
            let json = format!(
                r#"{{
                    "routes": [
                        {{
                          "name": "{good}",
                          "input": {{ "type": "rtsp", "url": "rtsp://host/s1" }},
                          "outputs": [ "llhls" ]
                        }}
                    ]
                }}"#
            );
            let cfg: Config = serde_json::from_str(&json).unwrap();
            cfg.validate()
                .unwrap_or_else(|e| panic!("route name {good:?} must validate, got {e:?}"));
        }
    }

    /// A push output's `reconnect` keeps the config spelling multimux has always read:
    /// `max_attempts` as a number, `null` or absent for retry forever.
    #[test]
    fn push_reconnect_reads_max_attempts_as_before() {
        let parse = |reconnect: &str| {
            let json = format!(
                r#"{{
                    "routes": [
                        {{
                          "name": "cam1",
                          "input": {{ "type": "rtsp", "url": "rtsp://host/s1" }},
                          "outputs": [
                            "llhls",
                            {{ "srt_push": {{
                                "url": "srt://relay.example:9000",
                                "reconnect": {reconnect}
                            }} }}
                          ]
                        }}
                    ]
                }}"#
            );
            let cfg: Config = serde_json::from_str(&json).unwrap();
            let policy = cfg.routes[0]
                .outputs
                .iter()
                .find_map(|output| match output {
                    OutputKind::SrtPush { reconnect, .. } => reconnect.clone(),
                    _ => None,
                })
                .expect("the srt_push output carries its reconnect policy");
            assert_eq!(
                policy.backoff.steps,
                [Duration::from_secs(1), Duration::from_secs(2)]
            );
            assert_eq!(policy.backoff.cap, Duration::from_secs(30));
            policy.limit
        };
        let backoff = r#""backoff": {
            "steps": [{ "secs": 1, "nanos": 0 }, { "secs": 2, "nanos": 0 }],
            "cap": { "secs": 30, "nanos": 0 }
        }"#;
        assert_eq!(
            parse(&format!(r#"{{ {backoff}, "max_attempts": 3 }}"#)),
            broadcast_net::backoff::RetryLimit::AtMost(NonZeroU32::new(3).unwrap())
        );
        assert_eq!(
            parse(&format!(r#"{{ {backoff}, "max_attempts": null }}"#)),
            broadcast_net::backoff::RetryLimit::Forever
        );
        assert_eq!(
            parse(&format!(r#"{{ {backoff} }}"#)),
            broadcast_net::backoff::RetryLimit::Forever
        );
    }

    /// `"outputs": ["llhls","llhls"]` mounts the same axum route twice, which
    /// panics the router build ("Overlapping method route").
    ///
    /// Biting test: remove the manifest-path collision check in
    /// `validate_standalone` and this config validates `Ok` (and would panic
    /// at router build).
    #[test]
    fn duplicate_output_kinds_are_rejected() {
        for outputs in [r#"["llhls","llhls"]"#, r#"["dash","dash"]"#] {
            let json = format!(
                r#"{{
                    "routes": [
                        {{
                          "name": "cam1",
                          "input": {{ "type": "rtsp", "url": "rtsp://host/s1" }},
                          "outputs": {outputs}
                        }}
                    ]
                }}"#
            );
            let cfg: Config = serde_json::from_str(&json).unwrap();
            let err = cfg
                .validate()
                .expect_err("a duplicated mounting output must be rejected");
            match err {
                MultimuxError::ConfigInvalid { field, reason } => {
                    assert_eq!(field.name(), "routes.outputs");
                    assert!(
                        reason.contains("more than one output"),
                        "reason must explain the collision, got {reason:?}"
                    );
                }
                other => panic!("expected ConfigInvalid, got {other:?}"),
            }
        }
    }

    /// Multiple push (or `custom`/`whep`) outputs on ONE route are a
    /// legitimate multi-destination configuration — they mount no HTTP path
    /// at all, so there is nothing to collide. A `mem::discriminant`-based
    /// duplicate-kind check wrongly rejected them.
    ///
    /// Biting test: restore the discriminant check and every case here
    /// fails to validate.
    #[test]
    fn multiple_push_outputs_on_one_route_validate() {
        let json = r#"{
            "routes": [
                {
                  "name": "cam1",
                  "input": { "type": "rtsp", "url": "rtsp://host/s1" },
                  "outputs": [
                    { "srt_push": { "url": "srt://a:9000" } },
                    { "srt_push": { "url": "srt://b:9000" } },
                    { "rtmp_push": { "url": "rtmp://c/app/key" } },
                    { "rtsp_push": { "url": "rtsp://d/app/key" } }
                  ]
                }
            ]
        }"#;
        let cfg: Config = serde_json::from_str(json).unwrap();
        cfg.validate()
            .expect("multiple push outputs on one route must be accepted");
        assert_eq!(cfg.routes[0].outputs.len(), 4);
    }

    /// The configurable `playlist_name` can collide with another output's own
    /// manifest path (`catchup.m3u8`, `manifest.mpd`, `Manifest`, …) — the
    /// pre-fix code only guarded against `master.m3u8`.
    ///
    /// Biting test: remove the manifest-path collision check in
    /// `validate_standalone` and this config validates `Ok` (and would panic
    /// at router build with two routes on `/cam1/catchup.m3u8`).
    #[test]
    fn playlist_name_colliding_with_another_output_is_rejected() {
        let json = r#"{
            "playlist_name": "catchup.m3u8",
            "routes": [
                {
                  "name": "cam1",
                  "input": { "type": "rtsp", "url": "rtsp://host/s1" },
                  "outputs": [ "llhls", "catchup" ],
                  "dvr": { "enabled": true, "archive_root": "/srv/arch",
                           "retention_periods": 2 }
                }
            ]
        }"#;
        let cfg: Config = serde_json::from_str(json).unwrap();
        let err = cfg
            .validate()
            .expect_err("playlist_name colliding with a catchup output must be rejected");
        match err {
            MultimuxError::ConfigInvalid { field, reason } => {
                assert_eq!(field.name(), "routes.outputs");
                assert!(
                    reason.contains("catchup.m3u8"),
                    "reason must name the colliding path, got {reason:?}"
                );
            }
            other => panic!("expected ConfigInvalid, got {other:?}"),
        }
    }

    #[test]
    fn parses_json_config_with_rtsp_routes() {
        let json = r#"{
            "bind": "127.0.0.1:9000",
            "target_duration_secs": 2.0,
            "part_target_ms": 250,
            "window_segments": 6,
            "routes": [
                { "name": "cam1", "input": { "type": "rtsp", "url": "rtsp://host/stream1" } },
                { "name": "cam2", "input": { "type": "rtsp", "url": "rtsp://host/stream2" } }
            ]
        }"#;
        let cfg: Config = serde_json::from_str(json).unwrap();
        assert_eq!(cfg.bind, "127.0.0.1:9000");
        // the JSON key and unit are unchanged: `target_duration_secs` loads as
        // seconds into a `Duration`, `part_target_ms` as whole milliseconds.
        assert_eq!(cfg.target_duration, Duration::from_secs(2));
        assert_eq!(cfg.part_target, Duration::from_millis(250));
        assert_eq!(cfg.routes.len(), 2);
        assert_eq!(cfg.routes[1].name, "cam2");
        match &cfg.routes[1].input {
            InputSpec::Rtsp { url, .. } => assert_eq!(url, "rtsp://host/stream2"),
            other => panic!("expected InputSpec::Rtsp, got {other:?}"),
        }
        cfg.validate().unwrap();
    }

    /// The renamed `Duration` fields keep their old JSON key names and seconds
    /// unit: a config file written before the rename still parses, each value
    /// landing in its now-suffix-less field (#2731).
    #[test]
    fn renamed_duration_fields_still_load_from_their_old_json_keys() {
        let json = r#"{
            "target_duration_secs": 4.0,
            "request_timeout_secs": 30.0,
            "concurrency_queue_timeout_secs": 5.0,
            "ingest_connect_timeout_secs": 8.0,
            "ingest_read_timeout_secs": 15.0,
            "routes": [
                { "name": "cam1", "input": { "type": "rtsp", "url": "rtsp://host/stream1" } }
            ]
        }"#;
        let cfg: Config = serde_json::from_str(json).unwrap();
        assert_eq!(cfg.target_duration, Duration::from_secs(4));
        assert_eq!(cfg.request_timeout, Duration::from_secs(30));
        assert_eq!(cfg.concurrency_queue, Duration::from_secs(5));
        assert_eq!(cfg.ingest_connect_timeout, Duration::from_secs(8));
        assert_eq!(cfg.ingest_read_timeout, Duration::from_secs(15));
    }

    /// A zero or over-bound `target_duration` must be rejected by `validate()`:
    /// a `Duration` cannot be NaN, infinite or negative, so only those two
    /// remain rejectable (the former NaN/inf checks are unreachable by type).
    #[test]
    fn validate_rejects_zero_or_over_bound_target_duration() {
        let json = r#"{ "routes": [
            { "name": "cam1", "input": { "type": "rtsp", "url": "rtsp://host/stream1" } }
        ] }"#;
        let base: Config = serde_json::from_str(json).unwrap();
        base.validate().unwrap();
        for bad in [
            Duration::ZERO,
            // Over the 24 h bound: would overflow the DASH xs:duration render.
            Duration::from_secs(86_401),
            Duration::MAX,
        ] {
            let mut cfg = base.clone();
            cfg.target_duration = bad;
            match cfg.validate() {
                Err(MultimuxError::ConfigInvalid { field, .. }) => {
                    assert_eq!(field.name(), "target_duration_secs", "{bad:?}");
                }
                other => panic!("{bad:?}: expected ConfigInvalid, got {other:?}"),
            }
        }
        // The exact upper bound is accepted; just past it is rejected.
        let mut at_bound = base.clone();
        at_bound.target_duration = max_target_duration();
        // `part_target_ms` must not exceed the segment, so keep the part tiny.
        at_bound.part_target = Duration::from_millis(1);
        at_bound
            .validate()
            .expect("exactly the 24 h bound must be accepted");
        let mut just_over = base.clone();
        just_over.target_duration = max_target_duration() + Duration::from_millis(100);
        just_over.part_target = Duration::from_millis(1);
        let err = just_over
            .validate()
            .expect_err("just past the 24 h bound must be rejected");
        assert!(
            matches!(err, MultimuxError::ConfigInvalid { field, .. } if field == ConfigField::TargetDurationSecs),
            "got {err:?}"
        );
    }

    /// A part/chunk duration that exceeds a whole segment is rejected: it is
    /// exactly the combination `LlDashPackager::new` refuses, so without this
    /// check an `ll_dash` route would fail every MPD request at runtime.
    ///
    /// Biting test: remove the cross-check in `validate` and the
    /// `target_duration_secs = 0.5, part_target_ms = 1000` case validates `Ok`.
    #[test]
    fn validate_rejects_a_part_larger_than_a_segment() {
        // An otherwise-valid config: one route, positive durations.
        let json = r#"{ "routes": [
            { "name": "cam1", "input": { "type": "rtsp", "url": "rtsp://host/stream1" } }
        ] }"#;
        let base: Config = serde_json::from_str(json).unwrap();
        base.validate().unwrap();

        // Exactly one part long is fine; a part longer than the segment is not.
        let mut ok = base.clone();
        ok.target_duration = Duration::from_secs(1);
        ok.part_target = Duration::from_millis(1000);
        ok.validate().expect("a full-segment part is valid");

        let mut bad = base.clone();
        bad.target_duration = Duration::from_millis(500);
        bad.part_target = Duration::from_millis(1000);
        match bad.validate() {
            Err(MultimuxError::ConfigInvalid { field, reason }) => {
                assert_eq!(field.name(), "part_target");
                assert!(
                    reason.contains("must not exceed target_duration_secs"),
                    "unclear reason: {reason}"
                );
            }
            other => panic!("expected ConfigInvalid, got {other:?}"),
        }
    }

    // --- push-output format validation (issue #744) ---

    /// `PushFormat::Mp4`/`Mkv` are config surface with no muxer behind them —
    /// `push::drive_push` only ever builds a `TsMuxStage`. Selecting either used to
    /// silently downgrade to TS, so validation must reject them outright.
    ///
    /// Biting test: remove the check in `validate_standalone` and this fails,
    /// because the config is otherwise entirely valid.
    #[test]
    fn push_output_rejects_unimplemented_formats() {
        for bad in ["mp4", "mkv"] {
            for push in ["srt_push", "rtmp_push", "rtsp_push"] {
                let json = format!(
                    r#"{{
                        "routes": [
                            {{
                              "name": "cam1",
                              "input": {{ "type": "rtsp", "url": "rtsp://host/s1" }},
                              "outputs": [
                                {{ "{push}": {{ "url": "srt://host:9000", "format": "{bad}" }} }}
                              ]
                            }}
                        ]
                    }}"#
                );
                let cfg: Config = serde_json::from_str(&json).unwrap();
                let err = cfg
                    .validate()
                    .expect_err("mp4/mkv push format must be rejected");
                match err {
                    MultimuxError::ConfigInvalid { field, reason } => {
                        assert_eq!(field.name(), "routes.outputs[].format");
                        assert!(
                            reason.to_lowercase().contains(bad),
                            "reason should name the rejected format {bad}, got: {reason}"
                        );
                    }
                    other => panic!("expected ConfigInvalid for {push}/{bad}, got {other:?}"),
                }
            }
        }
    }

    /// The supported format, and an omitted format, both still validate — the
    /// rejection above must not have broken the working path.
    #[test]
    fn push_output_accepts_ts_and_default_format() {
        for fmt in [r#", "format": "ts""#, ""] {
            let json = format!(
                r#"{{
                    "routes": [
                        {{
                          "name": "cam1",
                          "input": {{ "type": "rtsp", "url": "rtsp://host/s1" }},
                          "outputs": [
                            {{ "srt_push": {{ "url": "srt://host:9000"{fmt} }} }}
                          ]
                        }}
                    ]
                }}"#
            );
            let cfg: Config = serde_json::from_str(&json).unwrap();
            cfg.validate()
                .unwrap_or_else(|e| panic!("ts/default push format must validate, got: {e:?}"));
        }
    }

    // --- issue #663 P5: HTTP-layer resource limits (audit-concurrency #3) ---

    /// A config omitting the new limit fields gets the same defaults
    /// [`crate::origin::HttpLimits::default`] applies — every pre-P5 config
    /// keeps working unchanged.
    #[test]
    fn http_limits_default_when_omitted() {
        let json = r#"{
            "routes": [
                { "name": "cam1", "input": { "type": "rtsp", "url": "rtsp://host/stream1" } }
            ]
        }"#;
        let cfg: Config = serde_json::from_str(json).unwrap();
        assert_eq!(cfg.request_timeout, crate::origin::DEFAULT_REQUEST_TIMEOUT);
        assert_eq!(
            cfg.max_concurrent_requests,
            crate::origin::DEFAULT_MAX_CONCURRENT_REQUESTS
        );
        assert_eq!(
            cfg.max_request_body_bytes,
            crate::origin::DEFAULT_MAX_REQUEST_BODY_BYTES
        );
        cfg.validate().unwrap();
    }

    /// A `request_timeout_secs` at or below the LL-HLS blocking-reload cap
    /// (5 s) must be rejected — it would cut off a legitimate long-poll
    /// blocking request before that engine ever gets a chance to resolve or
    /// fall back.
    #[test]
    fn validate_rejects_request_timeout_at_or_below_blocking_cap() {
        for bad in [Duration::from_secs(1), Duration::from_secs(5)] {
            let cfg = Config {
                routes: vec![Route {
                    damage_policy: Default::default(),
                    name: "x".into(),
                    input: InputSpec::Rtsp {
                        url: "rtsp://a".into(),
                        auth: None,
                    },
                    outputs: default_outputs(),
                    dvr: DvrConfig::default(),
                    ts_hls_cut: Default::default(),
                    ts_hls_idr_fallback: Default::default(),
                    declared_bandwidth_bps: None,
                    audio_renditions: Vec::new(),
                    audio_rendition_sources: Vec::new(),
                    closed_caption_overrides: Vec::new(),
                    audio_profiles: Vec::new(),
                    subtitles: true,
                }],
                request_timeout: bad,
                ..Config::default()
            };
            assert!(
                matches!(
                    cfg.validate(),
                    Err(crate::error::MultimuxError::ConfigInvalid { .. })
                ),
                "{bad:?} must be rejected"
            );
        }
    }

    #[test]
    fn validate_rejects_zero_max_concurrent_requests() {
        let cfg = Config {
            routes: vec![Route {
                damage_policy: Default::default(),
                name: "x".into(),
                input: InputSpec::Rtsp {
                    url: "rtsp://a".into(),
                    auth: None,
                },
                outputs: default_outputs(),
                dvr: DvrConfig::default(),
                ts_hls_cut: Default::default(),
                ts_hls_idr_fallback: Default::default(),
                declared_bandwidth_bps: None,
                audio_renditions: Vec::new(),
                audio_rendition_sources: Vec::new(),
                closed_caption_overrides: Vec::new(),
                audio_profiles: Vec::new(),
                subtitles: true,
            }],
            max_concurrent_requests: 0,
            ..Config::default()
        };
        assert!(matches!(
            cfg.validate(),
            Err(crate::error::MultimuxError::ConfigInvalid { .. })
        ));
    }

    #[test]
    fn validate_rejects_zero_max_request_body_bytes() {
        let cfg = Config {
            routes: vec![Route {
                damage_policy: Default::default(),
                name: "x".into(),
                input: InputSpec::Rtsp {
                    url: "rtsp://a".into(),
                    auth: None,
                },
                outputs: default_outputs(),
                dvr: DvrConfig::default(),
                ts_hls_cut: Default::default(),
                ts_hls_idr_fallback: Default::default(),
                declared_bandwidth_bps: None,
                audio_renditions: Vec::new(),
                audio_rendition_sources: Vec::new(),
                closed_caption_overrides: Vec::new(),
                audio_profiles: Vec::new(),
                subtitles: true,
            }],
            max_request_body_bytes: 0,
            ..Config::default()
        };
        assert!(matches!(
            cfg.validate(),
            Err(crate::error::MultimuxError::ConfigInvalid { .. })
        ));
    }

    /// The limit fields parse from JSON when given explicitly.
    #[test]
    fn parses_json_config_with_http_limits() {
        let json = r#"{
            "request_timeout_secs": 15.0,
            "max_concurrent_requests": 100,
            "max_request_body_bytes": 2048,
            "routes": [
                { "name": "cam1", "input": { "type": "rtsp", "url": "rtsp://host/stream1" } }
            ]
        }"#;
        let cfg: Config = serde_json::from_str(json).unwrap();
        assert_eq!(cfg.request_timeout, Duration::from_secs(15));
        assert_eq!(cfg.max_concurrent_requests, 100);
        assert_eq!(cfg.max_request_body_bytes, 2048);
        cfg.validate().unwrap();
    }

    /// A config without `damaged_units` drops damaged TS units, as every TS
    /// input did before the key existed; the key states the other choice.
    #[test]
    fn damaged_units_defaults_to_drop_and_parses_deliver_flagged() {
        let omitted: Config = serde_json::from_str("{}").unwrap();
        assert_eq!(omitted.damaged_units, transmux::UnitLossPolicy::Drop);
        assert_eq!(
            Config::default().damaged_units,
            transmux::UnitLossPolicy::Drop
        );
        let delivered: Config =
            serde_json::from_str(r#"{"damaged_units": "deliver-flagged"}"#).unwrap();
        assert_eq!(
            delivered.damaged_units,
            transmux::UnitLossPolicy::DeliverFlagged
        );
        assert!(serde_json::from_str::<Config>(r#"{"damaged_units": "keep"}"#).is_err());
    }

    /// The ingest PES ceiling defaults to [`DEFAULT_MAX_INGEST_PES_UNIT_BYTES`]
    /// and that constant is 4 MiB — the bound every network TS source applied
    /// before the ceiling became a config field, so no deployed origin loses it.
    #[test]
    fn max_ingest_pes_unit_bytes_defaults_to_four_mib() {
        assert_eq!(DEFAULT_MAX_INGEST_PES_UNIT_BYTES, 4 * 1024 * 1024);
        assert_eq!(
            Config::default().max_ingest_pes_unit_bytes,
            std::num::NonZeroUsize::new(DEFAULT_MAX_INGEST_PES_UNIT_BYTES)
        );
    }

    /// The field is optional in JSON: an omitted key keeps the 4 MiB default,
    /// an explicit number replaces it, and `null` removes the bound.
    #[test]
    fn max_ingest_pes_unit_bytes_parses_omitted_number_and_null() {
        let omitted: Config = serde_json::from_str("{}").unwrap();
        assert_eq!(
            omitted.max_ingest_pes_unit_bytes,
            std::num::NonZeroUsize::new(DEFAULT_MAX_INGEST_PES_UNIT_BYTES)
        );
        let explicit: Config =
            serde_json::from_str(r#"{"max_ingest_pes_unit_bytes": 1024}"#).unwrap();
        assert_eq!(
            explicit.max_ingest_pes_unit_bytes,
            std::num::NonZeroUsize::new(1024)
        );
        let unlimited: Config =
            serde_json::from_str(r#"{"max_ingest_pes_unit_bytes": null}"#).unwrap();
        assert_eq!(unlimited.max_ingest_pes_unit_bytes, None);
    }

    /// Audit W17: an `srt_push` URL is validated at config time — a bad host
    /// or unsupported query is a config error, not a silent dial failure.
    #[test]
    fn validate_rejects_bad_srt_push_url() {
        let mk = |url: &str| Config {
            routes: vec![Route {
                damage_policy: Default::default(),
                name: "x".into(),
                input: InputSpec::Rtsp {
                    url: "rtsp://a".into(),
                    auth: None,
                },
                outputs: vec![OutputKind::SrtPush {
                    socket: UdpSocketSpec::default(),
                    url: url.to_string(),
                    format: None,
                    reconnect: None,
                }],
                dvr: DvrConfig::default(),
                ts_hls_cut: Default::default(),
                ts_hls_idr_fallback: Default::default(),
                declared_bandwidth_bps: None,
                audio_renditions: Vec::new(),
                audio_rendition_sources: Vec::new(),
                closed_caption_overrides: Vec::new(),
                audio_profiles: Vec::new(),
                subtitles: true,
            }],
            ..Config::default()
        };
        assert!(
            matches!(
                mk("srt://").validate(),
                Err(crate::error::MultimuxError::ConfigInvalid { .. })
            ),
            "empty host"
        );
        assert!(
            matches!(
                mk("srt://h:notaport").validate(),
                Err(crate::error::MultimuxError::ConfigInvalid { .. })
            ),
            "bad port"
        );
        assert!(
            matches!(
                mk("srt://h:9000?passphrase=x").validate(),
                Err(crate::error::MultimuxError::ConfigInvalid { .. })
            ),
            "passphrase"
        );
        assert!(mk("srt://h:9000").validate().is_ok(), "a valid URL passes");
    }

    /// An `rtsp_push` URL is validated at config time: a cannot-be-a-base URL
    /// (`rtsp:cam`, no host) is a config error, not a panic when the push task
    /// builds its control URL.
    #[test]
    fn validate_rejects_rtsp_push_url_without_a_host() {
        let mk = |url: &str| Config {
            routes: vec![Route {
                damage_policy: Default::default(),
                name: "x".into(),
                input: InputSpec::Rtsp {
                    url: "rtsp://a".into(),
                    auth: None,
                },
                outputs: vec![OutputKind::RtspPush {
                    url: url.to_string(),
                    format: None,
                    reconnect: None,
                }],
                dvr: DvrConfig::default(),
                ts_hls_cut: Default::default(),
                ts_hls_idr_fallback: Default::default(),
                declared_bandwidth_bps: None,
                audio_renditions: Vec::new(),
                audio_rendition_sources: Vec::new(),
                closed_caption_overrides: Vec::new(),
                audio_profiles: Vec::new(),
                subtitles: true,
            }],
            ..Config::default()
        };
        let err = mk("rtsp:cam").validate().unwrap_err();
        assert!(
            matches!(
                &err,
                MultimuxError::ConfigInvalid { field: ConfigField::RoutesOutputsUrl, reason }
                    if reason.contains("no host")
            ),
            "a hostless rtsp push URL must be a config error: {err:?}"
        );
        assert!(
            mk("rtsp://cam/live").validate().is_ok(),
            "a valid rtsp push URL passes"
        );
    }

    /// The exact config string the reviewer cited (`rtsp:cam`) must be
    /// rejected by the URL validator itself.
    #[test]
    fn validate_rtsp_push_url_rejects_rtsp_cam() {
        assert!(validate_rtsp_push_url("rtsp:cam").is_err());
        assert!(validate_rtsp_push_url("rtsp://cam").is_ok());
    }

    /// Audit run 7, W19: a zero reconnect backoff is rejected (it would
    /// reconnect with no delay), and an extreme (non-finite) ingest timeout
    /// is rejected at validation rather than panicking later in
    /// `Duration::from_secs_f64`.
    #[test]
    fn validate_rejects_zero_backoff_and_non_finite_timeouts() {
        fn route_with(reconnect: ReconnectPolicy) -> Config {
            Config {
                routes: vec![Route {
                    damage_policy: Default::default(),
                    name: "x".into(),
                    input: InputSpec::Rtsp {
                        url: "rtsp://a".into(),
                        auth: None,
                    },
                    outputs: vec![OutputKind::RtmpPush {
                        url: "rtmp://a/live".into(),
                        format: None,
                        reconnect: Some(reconnect),
                    }],
                    dvr: DvrConfig::default(),
                    ts_hls_cut: Default::default(),
                    ts_hls_idr_fallback: Default::default(),
                    declared_bandwidth_bps: None,
                    audio_renditions: Vec::new(),
                    audio_rendition_sources: Vec::new(),
                    closed_caption_overrides: Vec::new(),
                    audio_profiles: Vec::new(),
                    subtitles: true,
                }],
                ..Config::default()
            }
        }

        // A reconnect schedule is a step table then a cap; a zero step or cap
        // means a reconnect with no delay, a storm against the destination.
        fn rp(steps: &[u64], cap_ms: u64) -> ReconnectPolicy {
            ReconnectPolicy::new(
                broadcast_net::backoff::BackoffSteps {
                    steps: steps
                        .iter()
                        .map(|&ms| std::time::Duration::from_millis(ms))
                        .collect(),
                    cap: std::time::Duration::from_millis(cap_ms),
                },
                broadcast_net::backoff::RetryLimit::Forever,
            )
        }
        assert!(route_with(rp(&[0, 1_000], 30_000)).validate().is_err());
        assert!(route_with(rp(&[1_000], 0)).validate().is_err());
        // A cap past 24 h is rejected.
        assert!(route_with(rp(&[1_000], u64::MAX)).validate().is_err());
        // The same policy is validated on SrtPush and RtspPush outputs too.
        for kind in [
            OutputKind::SrtPush {
                socket: UdpSocketSpec::default(),
                url: "srt://h:9000".into(),
                format: None,
                reconnect: Some(rp(&[0, 1_000], 30_000)),
            },
            OutputKind::RtspPush {
                url: "rtsp://h/live".into(),
                format: None,
                reconnect: Some(rp(&[0, 1_000], 30_000)),
            },
        ] {
            let cfg = Config {
                routes: vec![Route {
                    damage_policy: Default::default(),
                    name: "x".into(),
                    input: InputSpec::Rtsp {
                        url: "rtsp://a".into(),
                        auth: None,
                    },
                    outputs: vec![kind],
                    dvr: DvrConfig::default(),
                    ts_hls_cut: Default::default(),
                    ts_hls_idr_fallback: Default::default(),
                    declared_bandwidth_bps: None,
                    audio_renditions: Vec::new(),
                    audio_rendition_sources: Vec::new(),
                    closed_caption_overrides: Vec::new(),
                    audio_profiles: Vec::new(),
                    subtitles: true,
                }],
                ..Config::default()
            };
            assert!(
                cfg.validate().is_err(),
                "a zero backoff on any push output must be rejected"
            );
        }
        // A sane policy passes.
        route_with(default_push_reconnect()).validate().unwrap();

        // A zero and an overflowing timeout are both rejected (a `Duration`
        // cannot be NaN or negative, so only these remain reachable).
        for bad in [Duration::ZERO, Duration::MAX] {
            let cfg = Config {
                ingest_read_timeout: bad,
                ..route_with(default_push_reconnect())
            };
            assert!(
                cfg.validate().is_err(),
                "ingest_read_timeout_secs {bad:?} must be rejected"
            );
        }
    }

    /// An unvalidated config with an extreme timeout must not panic
    /// `Timeouts::from` — it falls back to the default.
    #[test]
    fn ingest_timeouts_from_extreme_config_does_not_panic() {
        let cfg = Config {
            ingest_connect_timeout: Duration::ZERO,
            ingest_read_timeout: Duration::ZERO,
            ..Config::default()
        };
        let timeouts = crate::source::ingest_timeouts(&cfg);
        assert_eq!(timeouts.connect, crate::source::DEFAULT_CONNECT_TIMEOUT);
        assert_eq!(timeouts.read_idle, crate::source::DEFAULT_READ_TIMEOUT);
    }

    // --- issue #663 P4: per-route `outputs` ---

    /// `OutputKind` no longer derives `PartialEq` (its `Custom` variant
    /// carries a `serde_json::Value` — see the type's doc comment), so tests
    /// compare a parsed `outputs` list by each kind's `name()` label instead
    /// of `==`.
    fn output_kind_names(kinds: &[OutputKind]) -> Vec<&str> {
        kinds.iter().map(OutputKind::name).collect()
    }

    /// A route with no `outputs` key defaults to LL-HLS only — every
    /// pre-#663-P4 config keeps working unchanged.
    #[test]
    fn route_outputs_defaults_to_llhls_only_when_omitted() {
        let json = r#"{
            "routes": [
                { "name": "cam1", "input": { "type": "rtsp", "url": "rtsp://host/stream1" } }
            ]
        }"#;
        let cfg: Config = serde_json::from_str(json).unwrap();
        assert_eq!(output_kind_names(&cfg.routes[0].outputs), vec!["llhls"]);
        cfg.validate().unwrap();
    }

    /// A route may name both outputs explicitly (issue #663 P4's headline
    /// config shape: one ingest, LL-HLS + DASH).
    #[test]
    fn route_outputs_parses_llhls_and_dash() {
        let json = r#"{
            "routes": [
                {
                    "name": "cam1",
                    "input": { "type": "rtsp", "url": "rtsp://host/stream1" },
                    "outputs": ["llhls", "dash"]
                }
            ]
        }"#;
        let cfg: Config = serde_json::from_str(json).unwrap();
        assert_eq!(
            output_kind_names(&cfg.routes[0].outputs),
            vec!["llhls", "dash"]
        );
        cfg.validate().unwrap();
    }

    /// A DASH-only route is valid too — `outputs` genuinely selects the set,
    /// it isn't just an LL-HLS toggle.
    #[test]
    fn route_outputs_dash_only_is_valid() {
        let json = r#"{
            "routes": [
                {
                    "name": "cam1",
                    "input": { "type": "rtsp", "url": "rtsp://host/stream1" },
                    "outputs": ["dash"]
                }
            ]
        }"#;
        let cfg: Config = serde_json::from_str(json).unwrap();
        assert_eq!(output_kind_names(&cfg.routes[0].outputs), vec!["dash"]);
        cfg.validate().unwrap();
    }

    /// Issue #663 P4.2: a route may name `ll_dash` alongside `llhls`/`dash` —
    /// the headline config shape for low-latency DASH.
    #[test]
    fn route_outputs_parses_ll_dash() {
        let json = r#"{
            "routes": [
                {
                    "name": "cam1",
                    "input": { "type": "rtsp", "url": "rtsp://host/stream1" },
                    "outputs": ["llhls", "dash", "ll_dash"]
                }
            ]
        }"#;
        let cfg: Config = serde_json::from_str(json).unwrap();
        assert_eq!(
            output_kind_names(&cfg.routes[0].outputs),
            vec!["llhls", "dash", "ll_dash"]
        );
        cfg.validate().unwrap();
    }

    /// An explicitly empty `outputs` list must be rejected at `validate()`
    /// time (a route with nothing to serve is a config mistake, not a
    /// silently-do-nothing route).
    #[test]
    fn validate_rejects_empty_outputs_list() {
        let json = r#"{
            "routes": [
                {
                    "name": "cam1",
                    "input": { "type": "rtsp", "url": "rtsp://host/stream1" },
                    "outputs": []
                }
            ]
        }"#;
        let cfg: Config = serde_json::from_str(json).unwrap();
        assert!(matches!(
            cfg.validate(),
            Err(crate::error::MultimuxError::ConfigInvalid { .. })
        ));
    }

    /// An unknown `outputs` token (e.g. a typo'd `"lldash"`, not yet
    /// implemented) is rejected at parse time, not silently dropped.
    #[test]
    fn rejects_unknown_output_kind() {
        let json = r#"{
            "routes": [
                {
                    "name": "cam1",
                    "input": { "type": "rtsp", "url": "rtsp://host/stream1" },
                    "outputs": ["lldash"]
                }
            ]
        }"#;
        let result: std::result::Result<Config, _> = serde_json::from_str(json);
        assert!(
            matches!(result, Err(e) if e.is_data()),
            "unknown output kind must be rejected"
        );
    }

    /// Issue #887: `"ts_hls"` is mutually exclusive with `"llhls"` (and with
    /// `"dash"`/`"ll_dash"`) on the same route — a `Trunk` has one segment
    /// ring per program, so a program's samples are segmented into fMP4 or
    /// classic TS, never both. Rejected at `Config::validate()` time with a
    /// message naming both offending kinds and the route.
    #[test]
    fn validate_rejects_ts_hls_combined_with_llhls_on_one_route() {
        let json = r#"{
            "routes": [
                {
                    "name": "cam1",
                    "input": { "type": "rtsp", "url": "rtsp://host/stream1" },
                    "outputs": ["ts_hls", "llhls"]
                }
            ]
        }"#;
        let cfg: Config = serde_json::from_str(json).unwrap();
        let err = cfg
            .validate()
            .expect_err("ts_hls + llhls on one route must be rejected");
        assert!(
            matches!(
                &err,
                MultimuxError::ConfigInvalid { field: ConfigField::RoutesOutputs, reason }
                    if reason.contains("\"cam1\"")
                        && reason.contains("ts_hls")
                        && reason.contains("llhls")
            ),
            "error must name the route and both offending output kinds: {err:?}"
        );
    }

    /// `"ts_hls"` alone (or alongside another `"ts_hls"`-only route) is fine
    /// — only combined with an fMP4-based output on the SAME route is
    /// rejected.
    #[test]
    fn validate_accepts_ts_hls_alone() {
        let json = r#"{
            "routes": [
                {
                    "name": "cam1",
                    "input": { "type": "rtsp", "url": "rtsp://host/stream1" },
                    "outputs": ["ts_hls"]
                }
            ]
        }"#;
        let cfg: Config = serde_json::from_str(json).unwrap();
        cfg.validate()
            .expect("a ts_hls-only route must be accepted");
    }

    // --- issue #900: "catchup" output requires routes.dvr.enabled ---

    /// Biting test: remove the check this test targets from
    /// `validate_standalone` and this fails, because the config is
    /// otherwise entirely valid (a plain rtsp route, one output kind).
    #[test]
    fn validate_rejects_catchup_output_without_dvr_enabled() {
        let json = r#"{
            "routes": [
                {
                    "name": "cam1",
                    "input": { "type": "rtsp", "url": "rtsp://host/stream1" },
                    "outputs": ["catchup"]
                }
            ]
        }"#;
        let cfg: Config = serde_json::from_str(json).unwrap();
        let err = cfg
            .validate()
            .expect_err("catchup without routes.dvr.enabled must be rejected");
        assert!(
            matches!(
                &err,
                MultimuxError::ConfigInvalid { field: ConfigField::RoutesOutputs, reason }
                    if reason.contains("\"cam1\"")
                        && reason.contains("catchup")
                        && reason.contains("DVR")
            ),
            "error must name the route, the offending output and why: {err:?}"
        );
    }

    #[test]
    fn validate_accepts_catchup_output_with_dvr_enabled() {
        let json = r#"{
            "routes": [
                {
                    "name": "cam1",
                    "input": { "type": "rtsp", "url": "rtsp://host/stream1" },
                    "outputs": ["catchup", "llhls"],
                    "dvr": {
                        "enabled": true,
                        "archive_root": "/srv/multimux-dvr",
                        "retention_periods": 8
                    }
                }
            ]
        }"#;
        let cfg: Config = serde_json::from_str(json).unwrap();
        cfg.validate()
            .expect("catchup with routes.dvr.enabled must be accepted");
    }

    #[test]
    fn parses_json_config_with_rtp_input() {
        let sdp = "v=0\r\no=- 0 0 IN IP4 127.0.0.1\r\ns=-\r\nt=0 0\r\n\
                   m=video 0 RTP/AVP 96\r\na=rtpmap:96 H264/90000\r\n\
                   a=fmtp:96 packetization-mode=1;sprop-parameter-sets=Z0IAKeKQFAe2AtwEBAaQeJEV,aM48gA==\r\n";
        let json = serde_json::json!({
            "bind": "127.0.0.1:9000",
            "target_duration_secs": 2.0,
            "part_target_ms": 250,
            "window_segments": 6,
            "routes": [
                {
                    "name": "cam-rtp",
                    "input": {
                        "type": "rtp",
                        "addr": "0.0.0.0:5004",
                        "sdp": sdp,
                        "multicast_group": "239.1.1.1"
                    }
                }
            ]
        });
        let cfg: Config = serde_json::from_value(json).unwrap();
        assert_eq!(cfg.routes.len(), 1);
        match &cfg.routes[0].input {
            InputSpec::Rtp {
                addr,
                sdp: parsed_sdp,
                multicast_group,
                socket: _,
            } => {
                assert_eq!(addr, "0.0.0.0:5004");
                assert_eq!(parsed_sdp, sdp);
                assert_eq!(multicast_group.as_deref(), Some("239.1.1.1"));
            }
            other => panic!("expected InputSpec::Rtp, got {other:?}"),
        }
        cfg.validate().unwrap();
    }

    #[test]
    fn parses_json_config_with_ts_udp_input() {
        let json = r#"{
            "routes": [
                {
                    "name": "cam-ts",
                    "input": { "type": "ts_udp", "addr": "0.0.0.0:5005" }
                }
            ]
        }"#;
        let cfg: Config = serde_json::from_str(json).unwrap();
        assert_eq!(cfg.routes.len(), 1);
        match &cfg.routes[0].input {
            InputSpec::TsUdp {
                addr,
                multicast_group,
                socket: _,
            } => {
                assert_eq!(addr, "0.0.0.0:5005");
                assert_eq!(*multicast_group, None);
            }
            other => panic!("expected InputSpec::TsUdp, got {other:?}"),
        }
        cfg.validate().unwrap();
    }

    #[test]
    fn an_srt_input_and_push_take_socket_options_as_sibling_keys() {
        let json = r#"{
            "routes": [
                {
                    "name": "cam-srt",
                    "input": { "type": "srt", "listen": "127.0.0.1:9000", "recv_buffer_bytes": 4194304 },
                    "outputs": [
                        { "srt_push": { "url": "srt://127.0.0.1:9001", "recv_buffer_bytes": 2097152, "reuse_address": true } }
                    ]
                }
            ]
        }"#;
        let cfg: Config = serde_json::from_str(json).unwrap();
        cfg.validate().unwrap();
        let InputSpec::Srt { socket, .. } = &cfg.routes[0].input else {
            panic!("expected InputSpec::Srt");
        };
        let options = socket
            .to_srt_options(ConfigField::RoutesInputRecvBufferBytes)
            .unwrap();
        assert_eq!(options.recv_buffer_bytes, NonZeroU32::new(4_194_304));
        let OutputKind::SrtPush { socket, .. } = &cfg.routes[0].outputs[0] else {
            panic!("expected OutputKind::SrtPush");
        };
        let options = socket
            .to_srt_options(ConfigField::RoutesOutputsRecvBufferBytes)
            .unwrap();
        assert_eq!(options.recv_buffer_bytes, NonZeroU32::new(2_097_152));
        assert!(options.reuse_address);
    }

    #[test]
    fn an_srt_config_that_omits_the_socket_options_leaves_the_system_defaults() {
        let json = r#"{
            "routes": [
                {
                    "name": "cam-srt",
                    "input": { "type": "srt", "listen": "127.0.0.1:9000" },
                    "outputs": [ { "srt_push": { "url": "srt://127.0.0.1:9001" } } ]
                }
            ]
        }"#;
        let cfg: Config = serde_json::from_str(json).unwrap();
        cfg.validate().unwrap();
        let InputSpec::Srt { socket, .. } = &cfg.routes[0].input else {
            panic!("expected InputSpec::Srt");
        };
        assert_eq!(
            socket
                .to_srt_options(ConfigField::RoutesInputRecvBufferBytes)
                .unwrap(),
            broadcast_net::net::UdpOptions::new()
        );
    }

    #[test]
    fn an_srt_socket_refuses_a_multicast_interface_and_a_zero_buffer() {
        for key in [
            r#""multicast_interface": "192.168.1.10""#,
            r#""recv_buffer_bytes": 0"#,
        ] {
            let json = format!(
                r#"{{ "routes": [ {{ "name": "x", "input": {{ "type": "srt", "remote": "h:9000", {key} }} }} ] }}"#
            );
            let cfg: Config = serde_json::from_str(&json).unwrap();
            assert!(cfg.validate().is_err(), "{key} must be refused");
        }
    }

    #[test]
    fn parses_json_config_with_udp_socket_options() {
        // SP1.6: the flattened socket options are sibling keys on the input.
        let json = r#"{
            "routes": [
                {
                    "name": "cam-udp",
                    "input": {
                        "type": "ts_udp",
                        "addr": "0.0.0.0:5005",
                        "multicast_group": "239.1.1.1",
                        "recv_buffer_bytes": 4194304,
                        "reuse_address": true,
                        "multicast_interface": "192.168.1.10"
                    }
                }
            ]
        }"#;
        let cfg: Config = serde_json::from_str(json).unwrap();
        match &cfg.routes[0].input {
            InputSpec::TsUdp {
                addr,
                multicast_group,
                socket,
            } => {
                assert_eq!(addr, "0.0.0.0:5005");
                assert_eq!(multicast_group.as_deref(), Some("239.1.1.1"));
                assert_eq!(socket.recv_buffer_bytes, Some(4_194_304));
                assert!(socket.reuse_address);
                assert_eq!(socket.multicast_interface.as_deref(), Some("192.168.1.10"));
                let opts = socket.to_bind_options().unwrap();
                assert_eq!(opts.recv_buffer_bytes, NonZeroU32::new(4_194_304));
                assert_eq!(
                    opts.join.unwrap().interface,
                    broadcast_net::net::MulticastInterface::V4(std::net::Ipv4Addr::new(
                        192, 168, 1, 10
                    ))
                );
            }
            other => panic!("expected InputSpec::TsUdp, got {other:?}"),
        }
        cfg.validate().unwrap();
    }

    #[test]
    fn a_zero_receive_buffer_is_rejected() {
        let json = r#"{
            "routes": [
                {
                    "name": "cam-udp",
                    "input": { "type": "ts_udp", "addr": "0.0.0.0:5005", "recv_buffer_bytes": 0 }
                }
            ]
        }"#;
        let cfg: Config = serde_json::from_str(json).unwrap();
        assert!(
            matches!(
                cfg.validate(),
                Err(crate::error::MultimuxError::ConfigInvalid { .. })
            ),
            "a zero SO_RCVBUF request is rejected"
        );
    }

    #[test]
    fn parses_json_config_with_ts_udp_multicast_group() {
        let json = r#"{
            "routes": [
                {
                    "name": "cam-ts-mc",
                    "input": {
                        "type": "ts_udp",
                        "addr": "0.0.0.0:5006",
                        "multicast_group": "239.2.2.2"
                    }
                }
            ]
        }"#;
        let cfg: Config = serde_json::from_str(json).unwrap();
        match &cfg.routes[0].input {
            InputSpec::TsUdp {
                multicast_group, ..
            } => assert_eq!(multicast_group.as_deref(), Some("239.2.2.2")),
            other => panic!("expected InputSpec::TsUdp, got {other:?}"),
        }
        cfg.validate().unwrap();
    }

    #[test]
    fn parses_json_config_with_ts_http_input() {
        let json = r#"{
            "routes": [
                {
                    "name": "cam-ts-http",
                    "input": { "type": "ts_http", "url": "http://host/stream.ts" }
                }
            ]
        }"#;
        let cfg: Config = serde_json::from_str(json).unwrap();
        assert_eq!(cfg.routes.len(), 1);
        match &cfg.routes[0].input {
            InputSpec::TsHttp { url, .. } => assert_eq!(url, "http://host/stream.ts"),
            other => panic!("expected InputSpec::TsHttp, got {other:?}"),
        }
        cfg.validate().unwrap();
    }

    #[test]
    fn parses_json_config_with_hls_pull_input() {
        let json = r#"{
            "routes": [
                {
                    "name": "cam-hls-pull",
                    "input": { "type": "hls_pull", "url": "https://origin/live/media.m3u8" }
                }
            ]
        }"#;
        let cfg: Config = serde_json::from_str(json).unwrap();
        assert_eq!(cfg.routes.len(), 1);
        match &cfg.routes[0].input {
            InputSpec::HlsPull { url, .. } => assert_eq!(url, "https://origin/live/media.m3u8"),
            other => panic!("expected InputSpec::HlsPull, got {other:?}"),
        }
        cfg.validate().unwrap();
    }

    #[test]
    fn dash_pull_refuses_cross_origin_urls_unless_the_route_opts_in() {
        let route = |extra: &str| {
            let json = format!(
                r#"{{ "routes": [ {{ "name": "d", "input": {{ "type": "dash_pull", "url": "https://origin/live/manifest.mpd"{extra} }} }} ] }}"#
            );
            let cfg: Config = serde_json::from_str(&json).unwrap();
            cfg.validate().unwrap();
            match &cfg.routes[0].input {
                InputSpec::DashPull {
                    allow_cross_origin, ..
                } => *allow_cross_origin,
                other => panic!("expected InputSpec::DashPull, got {other:?}"),
            }
        };
        assert!(!route(""), "off unless asked for");
        assert!(!route(r#", "allow_cross_origin": false"#));
        assert!(route(r#", "allow_cross_origin": true"#));
        let debug = format!(
            "{:?}",
            InputSpec::DashPull {
                url: "https://u:p@origin/m.mpd".into(),
                auth: None,
                allow_cross_origin: true
            }
        );
        assert!(debug.contains("allow_cross_origin: true"), "{debug}");
        assert!(!debug.contains(":p@"), "{debug}");
    }

    #[test]
    fn parses_json_config_with_smooth_pull_input() {
        let json = r#"{
            "routes": [
                {
                    "name": "cam-smooth-pull",
                    "input": { "type": "smooth_pull", "url": "https://origin/live.ism/Manifest" }
                }
            ]
        }"#;
        let cfg: Config = serde_json::from_str(json).unwrap();
        assert_eq!(cfg.routes.len(), 1);
        match &cfg.routes[0].input {
            InputSpec::SmoothPull { url, .. } => {
                assert_eq!(url, "https://origin/live.ism/Manifest")
            }
            other => panic!("expected InputSpec::SmoothPull, got {other:?}"),
        }
        cfg.validate().unwrap();
    }

    // --- issue #663 "Finish client-side multi-scheme auth": config-supplied
    // `auth` (`AuthSpec`) on `Rtsp`/`TsHttp`/`HlsPull` ---

    #[test]
    fn parses_json_config_with_password_auth() {
        let json = r#"{
            "routes": [
                {
                    "name": "cam-ts-http",
                    "input": {
                        "type": "ts_http",
                        "url": "http://host/stream.ts",
                        "auth": { "username": "admin", "password": "hunter2" }
                    }
                }
            ]
        }"#;
        let cfg: Config = serde_json::from_str(json).unwrap();
        match &cfg.routes[0].input {
            InputSpec::TsHttp { auth, .. } => match auth {
                Some(AuthSpec::Password { username, password }) => {
                    assert_eq!(username, "admin");
                    assert_eq!(password, "hunter2");
                }
                other => panic!("expected Some(AuthSpec::Password), got {other:?}"),
            },
            other => panic!("expected InputSpec::TsHttp, got {other:?}"),
        }
        cfg.validate().unwrap();
    }

    #[test]
    fn parses_json_config_with_bearer_auth() {
        let json = r#"{
            "routes": [
                {
                    "name": "cam-hls-pull",
                    "input": {
                        "type": "hls_pull",
                        "url": "https://origin/live/media.m3u8",
                        "auth": { "bearer_token": "tok123" }
                    }
                }
            ]
        }"#;
        let cfg: Config = serde_json::from_str(json).unwrap();
        match &cfg.routes[0].input {
            InputSpec::HlsPull { auth, .. } => match auth {
                Some(AuthSpec::Bearer { bearer_token }) => assert_eq!(bearer_token, "tok123"),
                other => panic!("expected Some(AuthSpec::Bearer), got {other:?}"),
            },
            other => panic!("expected InputSpec::HlsPull, got {other:?}"),
        }
        cfg.validate().unwrap();
    }

    /// `Rtsp` also takes config-supplied `auth` — the same field, same
    /// precedence-over-URL-userinfo rule, just for the RTSP transport.
    #[test]
    fn parses_json_config_with_rtsp_password_auth() {
        let json = r#"{
            "routes": [
                {
                    "name": "cam1",
                    "input": {
                        "type": "rtsp",
                        "url": "rtsp://host/stream",
                        "auth": { "username": "admin", "password": "hunter2" }
                    }
                }
            ]
        }"#;
        let cfg: Config = serde_json::from_str(json).unwrap();
        match &cfg.routes[0].input {
            InputSpec::Rtsp { auth, .. } => {
                assert!(matches!(auth, Some(AuthSpec::Password { .. })));
            }
            other => panic!("expected InputSpec::Rtsp, got {other:?}"),
        }
        cfg.validate().unwrap();
    }

    /// A route with no `auth` key at all still parses (backward
    /// compatibility with every pre-existing config) and defaults to `None`.
    #[test]
    fn auth_defaults_to_none_when_omitted() {
        let json = r#"{
            "routes": [
                {
                    "name": "cam-ts-http",
                    "input": { "type": "ts_http", "url": "http://host/stream.ts" }
                }
            ]
        }"#;
        let cfg: Config = serde_json::from_str(json).unwrap();
        match &cfg.routes[0].input {
            InputSpec::TsHttp { auth, .. } => assert!(auth.is_none()),
            other => panic!("expected InputSpec::TsHttp, got {other:?}"),
        }
    }

    #[test]
    fn validate_rejects_empty_auth_username() {
        let cfg = Config {
            routes: vec![Route {
                damage_policy: Default::default(),
                name: "x".into(),
                input: InputSpec::TsHttp {
                    url: "http://host/stream.ts".into(),
                    auth: Some(AuthSpec::Password {
                        username: String::new(),
                        password: "p".into(),
                    }),
                },
                outputs: default_outputs(),
                dvr: DvrConfig::default(),
                ts_hls_cut: Default::default(),
                ts_hls_idr_fallback: Default::default(),
                declared_bandwidth_bps: None,
                audio_renditions: Vec::new(),
                audio_rendition_sources: Vec::new(),
                closed_caption_overrides: Vec::new(),
                audio_profiles: Vec::new(),
                subtitles: true,
            }],
            ..Config::default()
        };
        assert!(matches!(
            cfg.validate(),
            Err(crate::error::MultimuxError::ConfigInvalid { .. })
        ));
    }

    #[test]
    fn validate_rejects_empty_bearer_token() {
        let cfg = Config {
            routes: vec![Route {
                damage_policy: Default::default(),
                name: "x".into(),
                input: InputSpec::HlsPull {
                    url: "https://host/media.m3u8".into(),
                    auth: Some(AuthSpec::Bearer {
                        bearer_token: String::new(),
                    }),
                },
                outputs: default_outputs(),
                dvr: DvrConfig::default(),
                ts_hls_cut: Default::default(),
                ts_hls_idr_fallback: Default::default(),
                declared_bandwidth_bps: None,
                audio_renditions: Vec::new(),
                audio_rendition_sources: Vec::new(),
                closed_caption_overrides: Vec::new(),
                audio_profiles: Vec::new(),
                subtitles: true,
            }],
            ..Config::default()
        };
        assert!(cfg.validate().is_err());
    }

    /// A `password` may legitimately be empty (some devices use a blank
    /// password) — only `username`/`bearer_token` are rejected when empty.
    #[test]
    fn validate_accepts_empty_password() {
        let cfg = Config {
            routes: vec![Route {
                damage_policy: Default::default(),
                name: "x".into(),
                input: InputSpec::TsHttp {
                    url: "http://host/stream.ts".into(),
                    auth: Some(AuthSpec::Password {
                        username: "admin".into(),
                        password: String::new(),
                    }),
                },
                outputs: default_outputs(),
                dvr: DvrConfig::default(),
                ts_hls_cut: Default::default(),
                ts_hls_idr_fallback: Default::default(),
                declared_bandwidth_bps: None,
                audio_renditions: Vec::new(),
                audio_rendition_sources: Vec::new(),
                closed_caption_overrides: Vec::new(),
                audio_profiles: Vec::new(),
                subtitles: true,
            }],
            ..Config::default()
        };
        cfg.validate().unwrap();
    }

    /// Biting test: config-supplied `auth` must never appear in `Debug`
    /// output — neither the password nor the bearer token.
    #[test]
    fn input_spec_debug_redacts_config_supplied_auth() {
        let password_auth = InputSpec::TsHttp {
            url: "http://host/stream.ts".into(),
            auth: Some(AuthSpec::Password {
                username: "admin".into(),
                password: "hunter2secret".into(),
            }),
        };
        let debug = format!("{password_auth:?}");
        assert!(debug.contains("admin"), "username may render: {debug}");
        assert!(
            !debug.contains("hunter2secret"),
            "debug leaked password: {debug}"
        );

        let bearer_auth = InputSpec::HlsPull {
            url: "https://host/media.m3u8".into(),
            auth: Some(AuthSpec::Bearer {
                bearer_token: "supersecrettoken".into(),
            }),
        };
        let debug = format!("{bearer_auth:?}");
        assert!(
            !debug.contains("supersecrettoken"),
            "debug leaked bearer token: {debug}"
        );
    }

    /// `AuthSpec::to_credentials` converts to the scheme-agnostic
    /// `broadcast_auth::Credentials` the sources actually authenticate with.
    #[test]
    fn auth_spec_to_credentials_converts_both_variants() {
        let password = AuthSpec::Password {
            username: "admin".into(),
            password: "hunter2".into(),
        };
        assert_eq!(
            password.to_credentials(),
            Credentials::new("admin", "hunter2")
        );

        let bearer = AuthSpec::Bearer {
            bearer_token: "tok".into(),
        };
        assert_eq!(bearer.to_credentials(), Credentials::bearer("tok"));
    }

    #[test]
    fn validate_rejects_bad_ts_http_scheme() {
        let cfg = Config {
            routes: vec![Route {
                damage_policy: Default::default(),
                name: "x".into(),
                input: InputSpec::TsHttp {
                    url: "rtsp://host/stream.ts".into(),
                    auth: None,
                },
                outputs: default_outputs(),
                dvr: DvrConfig::default(),
                ts_hls_cut: Default::default(),
                ts_hls_idr_fallback: Default::default(),
                declared_bandwidth_bps: None,
                audio_renditions: Vec::new(),
                audio_rendition_sources: Vec::new(),
                closed_caption_overrides: Vec::new(),
                audio_profiles: Vec::new(),
                subtitles: true,
            }],
            ..Config::default()
        };
        assert!(matches!(
            cfg.validate(),
            Err(crate::error::MultimuxError::ConfigInvalid { .. })
        ));
    }

    #[test]
    fn validate_rejects_bad_hls_pull_scheme() {
        let cfg = Config {
            routes: vec![Route {
                damage_policy: Default::default(),
                name: "x".into(),
                input: InputSpec::HlsPull {
                    url: "ftp://host/media.m3u8".into(),
                    auth: None,
                },
                outputs: default_outputs(),
                dvr: DvrConfig::default(),
                ts_hls_cut: Default::default(),
                ts_hls_idr_fallback: Default::default(),
                declared_bandwidth_bps: None,
                audio_renditions: Vec::new(),
                audio_rendition_sources: Vec::new(),
                closed_caption_overrides: Vec::new(),
                audio_profiles: Vec::new(),
                subtitles: true,
            }],
            ..Config::default()
        };
        assert!(matches!(
            cfg.validate(),
            Err(crate::error::MultimuxError::ConfigInvalid { .. })
        ));
    }

    #[test]
    fn validate_rejects_unparsable_ts_http_url() {
        let cfg = Config {
            routes: vec![Route {
                damage_policy: Default::default(),
                name: "x".into(),
                input: InputSpec::TsHttp {
                    url: "not a url".into(),
                    auth: None,
                },
                outputs: default_outputs(),
                dvr: DvrConfig::default(),
                ts_hls_cut: Default::default(),
                ts_hls_idr_fallback: Default::default(),
                declared_bandwidth_bps: None,
                audio_renditions: Vec::new(),
                audio_rendition_sources: Vec::new(),
                closed_caption_overrides: Vec::new(),
                audio_profiles: Vec::new(),
                subtitles: true,
            }],
            ..Config::default()
        };
        assert!(matches!(
            cfg.validate(),
            Err(crate::error::MultimuxError::ConfigInvalid { .. })
        ));
    }

    /// Biting test: an `InputSpec::TsHttp`/`HlsPull`'s credential must never
    /// appear in `Debug` output, mirroring `route_debug_redacts_rtsp_credentials`.
    #[test]
    fn route_debug_redacts_ts_http_and_hls_pull_credentials() {
        let ts_http = Route {
            damage_policy: Default::default(),
            name: "cam-ts-http".into(),
            input: InputSpec::TsHttp {
                url: "http://user:secretpass@host/stream.ts".into(),
                auth: None,
            },
            outputs: default_outputs(),
            dvr: DvrConfig::default(),
            ts_hls_cut: Default::default(),
            ts_hls_idr_fallback: Default::default(),
            declared_bandwidth_bps: None,
            audio_renditions: Vec::new(),
            audio_rendition_sources: Vec::new(),
            closed_caption_overrides: Vec::new(),
            audio_profiles: Vec::new(),
            subtitles: true,
        };
        let debug = format!("{ts_http:?}");
        assert!(!debug.contains("user"), "debug leaked username: {debug}");
        assert!(
            !debug.contains("secretpass"),
            "debug leaked password: {debug}"
        );
        assert!(debug.contains("***@host"), "debug: {debug}");

        let hls_pull = Route {
            damage_policy: Default::default(),
            name: "cam-hls-pull".into(),
            input: InputSpec::HlsPull {
                url: "https://user:secretpass@origin/media.m3u8".into(),
                auth: None,
            },
            outputs: default_outputs(),
            dvr: DvrConfig::default(),
            ts_hls_cut: Default::default(),
            ts_hls_idr_fallback: Default::default(),
            declared_bandwidth_bps: None,
            audio_renditions: Vec::new(),
            audio_rendition_sources: Vec::new(),
            closed_caption_overrides: Vec::new(),
            audio_profiles: Vec::new(),
            subtitles: true,
        };
        let debug = format!("{hls_pull:?}");
        assert!(!debug.contains("user"), "debug leaked username: {debug}");
        assert!(
            !debug.contains("secretpass"),
            "debug leaked password: {debug}"
        );
        assert!(debug.contains("***@origin"), "debug: {debug}");
    }

    #[test]
    fn validate_rejects_bad_rtsp_scheme() {
        let cfg = Config {
            routes: vec![Route {
                damage_policy: Default::default(),
                name: "x".into(),
                input: InputSpec::Rtsp {
                    url: "http://host/stream".into(),
                    auth: None,
                },
                outputs: default_outputs(),
                dvr: DvrConfig::default(),
                ts_hls_cut: Default::default(),
                ts_hls_idr_fallback: Default::default(),
                declared_bandwidth_bps: None,
                audio_renditions: Vec::new(),
                audio_rendition_sources: Vec::new(),
                closed_caption_overrides: Vec::new(),
                audio_profiles: Vec::new(),
                subtitles: true,
            }],
            ..Config::default()
        };
        assert!(matches!(
            cfg.validate(),
            Err(crate::error::MultimuxError::ConfigInvalid { .. })
        ));
    }

    #[test]
    fn validate_rejects_unparsable_udp_addr() {
        let cfg = Config {
            routes: vec![Route {
                damage_policy: Default::default(),
                name: "x".into(),
                input: InputSpec::TsUdp {
                    addr: "not-an-addr".into(),
                    multicast_group: None,
                    socket: Default::default(),
                },
                outputs: default_outputs(),
                dvr: DvrConfig::default(),
                ts_hls_cut: Default::default(),
                ts_hls_idr_fallback: Default::default(),
                declared_bandwidth_bps: None,
                audio_renditions: Vec::new(),
                audio_rendition_sources: Vec::new(),
                closed_caption_overrides: Vec::new(),
                audio_profiles: Vec::new(),
                subtitles: true,
            }],
            ..Config::default()
        };
        assert!(matches!(
            cfg.validate(),
            Err(crate::error::MultimuxError::ConfigInvalid { .. })
        ));
    }

    #[test]
    fn validate_rejects_non_multicast_group() {
        let cfg = Config {
            routes: vec![Route {
                damage_policy: Default::default(),
                name: "x".into(),
                input: InputSpec::TsUdp {
                    addr: "0.0.0.0:5005".into(),
                    // A unicast address, not a valid multicast group.
                    multicast_group: Some("10.0.0.1".into()),
                    socket: Default::default(),
                },
                outputs: default_outputs(),
                dvr: DvrConfig::default(),
                ts_hls_cut: Default::default(),
                ts_hls_idr_fallback: Default::default(),
                declared_bandwidth_bps: None,
                audio_renditions: Vec::new(),
                audio_rendition_sources: Vec::new(),
                closed_caption_overrides: Vec::new(),
                audio_profiles: Vec::new(),
                subtitles: true,
            }],
            ..Config::default()
        };
        assert!(cfg.validate().is_err());
    }

    #[test]
    fn validate_rejects_empty_rtp_sdp() {
        let cfg = Config {
            routes: vec![Route {
                damage_policy: Default::default(),
                name: "x".into(),
                input: InputSpec::Rtp {
                    addr: "0.0.0.0:5004".into(),
                    sdp: String::new(),
                    multicast_group: None,
                    socket: Default::default(),
                },
                outputs: default_outputs(),
                dvr: DvrConfig::default(),
                ts_hls_cut: Default::default(),
                ts_hls_idr_fallback: Default::default(),
                declared_bandwidth_bps: None,
                audio_renditions: Vec::new(),
                audio_rendition_sources: Vec::new(),
                closed_caption_overrides: Vec::new(),
                audio_profiles: Vec::new(),
                subtitles: true,
            }],
            ..Config::default()
        };
        assert!(matches!(
            cfg.validate(),
            Err(crate::error::MultimuxError::ConfigInvalid { .. })
        ));
    }

    #[test]
    fn validate_rejects_unparsable_inline_rtp_sdp() {
        let cfg = Config {
            routes: vec![Route {
                damage_policy: Default::default(),
                name: "x".into(),
                input: InputSpec::Rtp {
                    addr: "0.0.0.0:5004".into(),
                    sdp: "not an sdp body".into(),
                    multicast_group: None,
                    socket: Default::default(),
                },
                outputs: default_outputs(),
                dvr: DvrConfig::default(),
                ts_hls_cut: Default::default(),
                ts_hls_idr_fallback: Default::default(),
                declared_bandwidth_bps: None,
                audio_renditions: Vec::new(),
                audio_rendition_sources: Vec::new(),
                closed_caption_overrides: Vec::new(),
                audio_profiles: Vec::new(),
                subtitles: true,
            }],
            ..Config::default()
        };
        assert!(matches!(
            cfg.validate(),
            Err(crate::error::MultimuxError::ConfigInvalid { .. })
        ));
    }

    #[test]
    fn validate_accepts_at_path_rtp_sdp_reference_without_reading_it() {
        // The referenced file need not exist yet at validate() time — only
        // connect() reads/parses it (via `crate::source::sdp::load_sdp`).
        let cfg = Config {
            routes: vec![Route {
                damage_policy: Default::default(),
                name: "x".into(),
                input: InputSpec::Rtp {
                    addr: "0.0.0.0:5004".into(),
                    sdp: "@/no/such/file/does-not-exist.sdp".into(),
                    multicast_group: None,
                    socket: Default::default(),
                },
                outputs: default_outputs(),
                dvr: DvrConfig::default(),
                ts_hls_cut: Default::default(),
                ts_hls_idr_fallback: Default::default(),
                declared_bandwidth_bps: None,
                audio_renditions: Vec::new(),
                audio_rendition_sources: Vec::new(),
                closed_caption_overrides: Vec::new(),
                audio_profiles: Vec::new(),
                subtitles: true,
            }],
            ..Config::default()
        };
        cfg.validate().unwrap();
    }

    #[test]
    fn validate_rejects_duplicate_stream_names() {
        let cfg = Config {
            routes: vec![
                Route {
                    damage_policy: Default::default(),
                    name: "x".into(),
                    input: InputSpec::Rtsp {
                        url: "rtsp://a".into(),
                        auth: None,
                    },
                    outputs: default_outputs(),
                    dvr: DvrConfig::default(),
                    ts_hls_cut: Default::default(),
                    ts_hls_idr_fallback: Default::default(),
                    declared_bandwidth_bps: None,
                    audio_renditions: Vec::new(),
                    audio_rendition_sources: Vec::new(),
                    closed_caption_overrides: Vec::new(),
                    audio_profiles: Vec::new(),
                    subtitles: true,
                },
                Route {
                    damage_policy: Default::default(),
                    name: "x".into(),
                    input: InputSpec::Rtsp {
                        url: "rtsp://b".into(),
                        auth: None,
                    },
                    outputs: default_outputs(),
                    dvr: DvrConfig::default(),
                    ts_hls_cut: Default::default(),
                    ts_hls_idr_fallback: Default::default(),
                    declared_bandwidth_bps: None,
                    audio_renditions: Vec::new(),
                    audio_rendition_sources: Vec::new(),
                    closed_caption_overrides: Vec::new(),
                    audio_profiles: Vec::new(),
                    subtitles: true,
                },
            ],
            ..Config::default()
        };
        assert!(matches!(
            cfg.validate(),
            Err(crate::error::MultimuxError::ConfigInvalid { .. })
        ));
    }

    #[test]
    fn validate_rejects_no_routes() {
        assert!(matches!(
            Config::default().validate(),
            Err(crate::error::MultimuxError::ConfigInvalid { .. })
        ));
    }

    #[test]
    fn rejects_unknown_config_key() {
        // A typo'd key (e.g. "window_segment" instead of "window_segments")
        // must error rather than silently fall back to the default —
        // `#[serde(deny_unknown_fields)]` on `Config` enforces this.
        let json = r#"{
            "bind": "127.0.0.1:9000",
            "window_segment": 6,
            "routes": [
                { "name": "cam1", "input": { "type": "rtsp", "url": "rtsp://host/stream1" } }
            ]
        }"#;
        let result: std::result::Result<Config, _> = serde_json::from_str(json);
        assert!(
            matches!(result, Err(e) if e.is_data()),
            "unknown key must be rejected, not silently ignored"
        );
    }

    #[test]
    fn rejects_unknown_input_type() {
        // A typo'd/unsupported `type` discriminator (e.g. "rtmp") must be
        // rejected by serde's internally-tagged enum, not silently coerced
        // into one of the known variants.
        let json = r#"{
            "routes": [
                { "name": "cam1", "input": { "type": "rtmp", "url": "rtmp://host/stream1" } }
            ]
        }"#;
        let result: std::result::Result<Config, _> = serde_json::from_str(json);
        assert!(
            matches!(result, Err(e) if e.is_data()),
            "unknown input type must be rejected"
        );
    }

    /// Biting test: an `InputSpec::Rtsp`'s credential must never appear in
    /// its (and therefore `Route`'s) `Debug` output. Fails immediately if
    /// the manual `Debug` impl is reverted to `#[derive(Debug)]` (which
    /// would render `url` verbatim, userinfo included).
    #[test]
    fn route_debug_redacts_rtsp_credentials() {
        let route = Route {
            damage_policy: Default::default(),
            name: "cam1".into(),
            input: InputSpec::Rtsp {
                url: "rtsp://user:secretpass@host/s".into(),
                auth: None,
            },
            outputs: default_outputs(),
            dvr: DvrConfig::default(),
            ts_hls_cut: Default::default(),
            ts_hls_idr_fallback: Default::default(),
            declared_bandwidth_bps: None,
            audio_renditions: Vec::new(),
            audio_rendition_sources: Vec::new(),
            closed_caption_overrides: Vec::new(),
            audio_profiles: Vec::new(),
            subtitles: true,
        };
        let debug = format!("{route:?}");
        assert!(!debug.contains("user"), "debug leaked username: {debug}");
        assert!(
            !debug.contains("secretpass"),
            "debug leaked password: {debug}"
        );
        assert!(debug.contains("***@host"), "debug: {debug}");
    }

    /// Same biting property, but through `Config`'s *derived* `Debug` — this
    /// proves the redaction is wired end-to-end (a route embedded in a
    /// config, as it always is at runtime) and not just on a bare `Route`.
    #[test]
    fn config_debug_redacts_route_credentials() {
        let cfg = Config {
            routes: vec![Route {
                damage_policy: Default::default(),
                name: "cam1".into(),
                input: InputSpec::Rtsp {
                    url: "rtsp://user:secretpass@host/s".into(),
                    auth: None,
                },
                outputs: default_outputs(),
                dvr: DvrConfig::default(),
                ts_hls_cut: Default::default(),
                ts_hls_idr_fallback: Default::default(),
                declared_bandwidth_bps: None,
                audio_renditions: Vec::new(),
                audio_rendition_sources: Vec::new(),
                closed_caption_overrides: Vec::new(),
                audio_profiles: Vec::new(),
                subtitles: true,
            }],
            ..Config::default()
        };
        let debug = format!("{cfg:?}");
        assert!(!debug.contains("user"), "config debug leaked username");
        assert!(
            !debug.contains("secretpass"),
            "config debug leaked password"
        );
        assert!(debug.contains("***@host"));
    }

    /// A raw-RTP route's `Debug` must not dump the full SDP body verbatim
    /// (just its length) — keeps a route's `Debug`/log line short even when
    /// the SDP is large, mirroring the RTSP variant's "no giant blobs in
    /// logs" spirit even though the SDP itself carries no secret.
    #[test]
    fn route_debug_shows_sdp_length_not_full_body() {
        let long_sdp = "v=0\r\n".repeat(50);
        let route = Route {
            damage_policy: Default::default(),
            name: "cam-rtp".into(),
            input: InputSpec::Rtp {
                addr: "0.0.0.0:5004".into(),
                sdp: long_sdp.clone(),
                multicast_group: None,
                socket: Default::default(),
            },
            outputs: default_outputs(),
            dvr: DvrConfig::default(),
            ts_hls_cut: Default::default(),
            ts_hls_idr_fallback: Default::default(),
            declared_bandwidth_bps: None,
            audio_renditions: Vec::new(),
            audio_rendition_sources: Vec::new(),
            closed_caption_overrides: Vec::new(),
            audio_profiles: Vec::new(),
            subtitles: true,
        };
        let debug = format!("{route:?}");
        assert!(!debug.contains(&long_sdp), "debug: {debug}");
        assert!(
            debug.contains(&long_sdp.len().to_string()),
            "debug: {debug}"
        );
    }

    // --- issue #663 "configurable `playlist_name`" ---

    fn cfg_with_one_route() -> Config {
        Config {
            routes: vec![Route {
                damage_policy: Default::default(),
                name: "cam1".into(),
                input: InputSpec::Rtsp {
                    url: "rtsp://host/stream".into(),
                    auth: None,
                },
                outputs: default_outputs(),
                dvr: DvrConfig::default(),
                ts_hls_cut: Default::default(),
                ts_hls_idr_fallback: Default::default(),
                declared_bandwidth_bps: None,
                audio_renditions: Vec::new(),
                audio_rendition_sources: Vec::new(),
                closed_caption_overrides: Vec::new(),
                audio_profiles: Vec::new(),
                subtitles: true,
            }],
            ..Config::default()
        }
    }

    fn dashif_cfg(extra: &str) -> Result<Config> {
        let json = format!(
            r#"{{ "routes": [ {{ "name": "cam", "input": {{ "type": "dashif_ingest", "listen": "127.0.0.1:8081" {extra} }} }} ] }}"#
        );
        let cfg: Config = serde_json::from_str(&json).expect("parses");
        cfg.validate().map(|()| cfg)
    }

    /// DASH-IF ingest limits: defaults when omitted, the explicit values are
    /// kept, and each invalid value is rejected naming its field.
    #[test]
    fn dashif_ingest_limits_defaults_and_validation() {
        let cfg = dashif_cfg("").expect("defaults valid");
        let InputSpec::DashifIngest {
            auth,
            max_object_bytes,
            body_timeout_secs,
            publishing_point,
            ..
        } = &cfg.routes[0].input
        else {
            panic!("wrong input");
        };
        assert!(auth.is_none() && max_object_bytes.is_none() && body_timeout_secs.is_none());
        assert_eq!(publishing_point, "/");

        let cfg = dashif_cfg(r#", "max_object_bytes": 1024, "body_timeout_secs": 0.5"#)
            .expect("explicit valid");
        let InputSpec::DashifIngest {
            max_object_bytes,
            body_timeout_secs,
            ..
        } = &cfg.routes[0].input
        else {
            panic!("wrong input");
        };
        assert_eq!(*max_object_bytes, Some(1024));
        assert_eq!(*body_timeout_secs, Some(0.5));

        for (extra, field) in [
            (r#", "max_object_bytes": 0"#, "max_object_bytes"),
            (r#", "max_object_bytes": 1073741825"#, "max_object_bytes"),
            (r#", "body_timeout_secs": 0"#, "body_timeout_secs"),
            (r#", "body_timeout_secs": -1.0"#, "body_timeout_secs"),
        ] {
            match dashif_cfg(extra) {
                Err(MultimuxError::ConfigInvalid { field: f, .. }) => {
                    assert!(f.name().ends_with(field), "{extra}: field {f}");
                }
                other => panic!("{extra}: expected ConfigInvalid, got {other:?}"),
            }
        }
        // The 1 GiB bound itself is allowed.
        dashif_cfg(r#", "max_object_bytes": 1073741824"#).expect("1 GiB allowed");
    }

    fn interface2_cfg(input_extra: &str, route_extra: &str) -> Result<Config> {
        let json = format!(
            r#"{{ "routes": [ {{ "name": "store", "input": {{ "type": "dashif_interface2", "listen": "127.0.0.1:8082" {input_extra} }} {route_extra} }} ] }}"#
        );
        let cfg: Config = serde_json::from_str(&json).expect("parses");
        cfg.validate().map(|()| cfg)
    }

    /// A `dashif_interface2` route has no outputs: the defaults are kept, an
    /// output is refused, and each bad limit names its field.
    #[test]
    fn dashif_interface2_input_defaults_and_validation() {
        let cfg = interface2_cfg("", r#", "outputs": []"#).expect("valid");
        let InputSpec::DashifInterface2 {
            publishing_point,
            on_full,
            max_stored_objects,
            ..
        } = &cfg.routes[0].input
        else {
            panic!("wrong input");
        };
        assert_eq!(publishing_point, "/");
        assert_eq!(*on_full, Interface2StoreFull::EvictOldestMedia);
        assert_eq!(*max_stored_objects, None);
        assert_eq!(
            cfg.routes[0].input.open_ingest_listen(),
            Some("127.0.0.1:8082")
        );

        let cfg = interface2_cfg(r#", "on_full": "refuse""#, r#", "outputs": []"#).unwrap();
        let InputSpec::DashifInterface2 { on_full, .. } = &cfg.routes[0].input else {
            panic!("wrong input");
        };
        assert_eq!(
            on_full.policy(),
            dash_runtime::ingest::interface2::receiver::StoreFull::Refuse
        );
        assert_eq!(on_full.to_string(), "refuse");

        for (input_extra, route_extra, field) in [
            ("", "", ConfigField::RoutesOutputs),
            ("", r#", "outputs": ["llhls"]"#, ConfigField::RoutesOutputs),
            (
                r#", "max_stored_objects": 0"#,
                r#", "outputs": []"#,
                ConfigField::RoutesInputMaxStoredObjects,
            ),
            (
                r#", "max_stored_bytes": 0"#,
                r#", "outputs": []"#,
                ConfigField::RoutesInputMaxStoredBytes,
            ),
            (
                r#", "max_object_bytes": 0"#,
                r#", "outputs": []"#,
                ConfigField::RoutesInputMaxObjectBytes,
            ),
            (
                r#", "publishing_point": "x""#,
                r#", "outputs": []"#,
                ConfigField::RoutesInputPublishingPoint,
            ),
        ] {
            match interface2_cfg(input_extra, route_extra) {
                Err(MultimuxError::ConfigInvalid { field: f, .. }) => {
                    assert_eq!(f, field, "{input_extra} {route_extra}");
                }
                other => panic!("{input_extra} {route_extra}: got {other:?}"),
            }
        }
        let debug = format!(
            "{:?}",
            interface2_cfg("", r#", "outputs": []"#).unwrap().routes[0].input
        );
        assert!(debug.starts_with("DashifInterface2"), "{debug}");
    }

    /// Every other input still needs an output.
    #[test]
    fn an_ordinary_route_still_needs_an_output() {
        let json = r#"{ "routes": [ { "name": "cam", "input": { "type": "dashif_ingest", "listen": "127.0.0.1:8081" }, "outputs": [] } ] }"#;
        let cfg: Config = serde_json::from_str(json).unwrap();
        assert!(matches!(
            cfg.validate(),
            Err(MultimuxError::ConfigInvalid {
                field: ConfigField::RoutesOutputs,
                ..
            })
        ));
    }

    /// A `dashif_push` output is checked by the engine's own rules at
    /// config time.
    #[test]
    fn dashif_push_output_is_validated() {
        let cfg_with = |output: &str| -> Result<Config> {
            let json = format!(
                r#"{{ "routes": [ {{ "name": "cam", "input": {{ "type": "dashif_ingest", "listen": "127.0.0.1:8081" }}, "outputs": ["llhls", {output}] }} ] }}"#
            );
            let cfg: Config = serde_json::from_str(&json).expect("parses");
            cfg.validate().map(|()| cfg)
        };
        let cfg =
            cfg_with(r#"{ "dashif_push": { "url": "http://rx/live", "delete_after_secs": 10 } }"#)
                .expect("valid");
        assert!(cfg.routes[0].outputs[1].is_push());
        for (output, field) in [
            (
                r#"{ "dashif_push": { "url": "not a url" } }"#,
                ConfigField::RoutesOutputsUrl,
            ),
            (
                r#"{ "dashif_push": { "url": "rtmp://rx/live" } }"#,
                ConfigField::RoutesOutputsUrl,
            ),
            (
                r#"{ "dashif_push": { "url": "http://rx/live", "playlist_name": "a/b" } }"#,
                ConfigField::RoutesOutputsPlaylistName,
            ),
            (
                r#"{ "dashif_push": { "url": "http://rx/live", "delete_after_secs": -1 } }"#,
                ConfigField::RoutesOutputsDeleteAfterSecs,
            ),
        ] {
            match cfg_with(output) {
                Err(MultimuxError::ConfigInvalid { field: f, .. }) => {
                    assert_eq!(f, field, "{output}")
                }
                other => panic!("{output}: got {other:?}"),
            }
        }
    }

    /// Review m10: a body deadline `Duration` cannot hold is a config error,
    /// not a panic when the route starts.
    #[test]
    fn dashif_body_timeout_out_of_duration_range_is_refused() {
        match dashif_cfg(r#", "body_timeout_secs": 1e300"#) {
            Err(MultimuxError::ConfigInvalid { field, .. }) => {
                assert_eq!(field, ConfigField::RoutesInputBodyTimeoutSecs);
            }
            other => panic!("expected ConfigInvalid, got {other:?}"),
        }
    }

    /// Characterization (#4538): each malformed publishing point is refused
    /// naming the field.
    #[test]
    fn dashif_ingest_publishing_point_is_validated() {
        for point in ["live", "/live?x=1", "/a//b"] {
            match dashif_cfg(&format!(r#", "publishing_point": "{point}""#)) {
                Err(MultimuxError::ConfigInvalid { field, .. }) => {
                    assert_eq!(field, ConfigField::RoutesInputPublishingPoint, "{point}");
                }
                other => panic!("{point}: expected ConfigInvalid, got {other:?}"),
            }
        }
        dashif_cfg(r#", "publishing_point": "/live""#).expect("valid point");
    }

    /// The route's `Debug` never prints an ingest credential.
    #[test]
    fn dashif_ingest_debug_redacts_the_auth_secret() {
        let cfg = dashif_cfg(
            r#", "auth": { "scheme": "basic", "username": "alice", "password": "hunter2-secret" }"#,
        )
        .expect("valid");
        let shown = format!("{:?}", cfg.routes[0].input);
        assert!(!shown.contains("hunter2-secret"), "{shown}");
    }

    #[test]
    fn playlist_name_defaults_to_media_m3u8_when_omitted() {
        let json = r#"{
            "routes": [
                { "name": "cam1", "input": { "type": "rtsp", "url": "rtsp://host/stream1" } }
            ]
        }"#;
        let cfg: Config = serde_json::from_str(json).unwrap();
        assert_eq!(cfg.playlist_name, "media.m3u8");
        cfg.validate().unwrap();
    }

    #[test]
    fn playlist_name_parses_from_json() {
        let json = r#"{
            "playlist_name": "index.m3u8",
            "routes": [
                { "name": "cam1", "input": { "type": "rtsp", "url": "rtsp://host/stream1" } }
            ]
        }"#;
        let cfg: Config = serde_json::from_str(json).unwrap();
        assert_eq!(cfg.playlist_name, "index.m3u8");
        cfg.validate().unwrap();
    }

    #[test]
    fn validate_rejects_empty_playlist_name() {
        let cfg = Config {
            playlist_name: String::new(),
            ..cfg_with_one_route()
        };
        assert!(matches!(
            cfg.validate(),
            Err(crate::error::MultimuxError::ConfigInvalid { .. })
        ));
    }

    #[test]
    fn validate_rejects_playlist_name_without_m3u8_suffix() {
        let cfg = Config {
            playlist_name: "media.mpd".into(),
            ..cfg_with_one_route()
        };
        assert!(matches!(
            cfg.validate(),
            Err(crate::error::MultimuxError::ConfigInvalid { .. })
        ));
    }

    #[test]
    fn validate_rejects_playlist_name_with_slash() {
        let cfg = Config {
            playlist_name: "sub/media.m3u8".into(),
            ..cfg_with_one_route()
        };
        assert!(matches!(
            cfg.validate(),
            Err(crate::error::MultimuxError::ConfigInvalid { .. })
        ));
    }

    #[test]
    fn validate_rejects_playlist_name_master_m3u8_collision() {
        let cfg = Config {
            playlist_name: "master.m3u8".into(),
            ..cfg_with_one_route()
        };
        assert!(matches!(
            cfg.validate(),
            Err(crate::error::MultimuxError::ConfigInvalid { .. })
        ));
    }

    #[test]
    fn validate_rejects_playlist_name_iframe_m3u8_collision() {
        let cfg = Config {
            playlist_name: "iframe.m3u8".into(),
            ..cfg_with_one_route()
        };
        match cfg.validate() {
            Err(MultimuxError::ConfigInvalid { field, reason }) => {
                assert_eq!(field.name(), "playlist_name");
                assert!(reason.contains("iframe.m3u8"), "reason: {reason}");
            }
            other => panic!("expected the playlist_name collision error, got {other:?}"),
        }
    }

    #[test]
    fn validate_accepts_a_valid_non_default_playlist_name() {
        let cfg = Config {
            playlist_name: "index.m3u8".into(),
            ..cfg_with_one_route()
        };
        cfg.validate().unwrap();
    }

    // --- issue #663 "shared output auth" ---

    #[test]
    fn output_auth_defaults_to_none_when_omitted() {
        let json = r#"{
            "routes": [
                { "name": "cam1", "input": { "type": "rtsp", "url": "rtsp://host/stream1" } }
            ]
        }"#;
        let cfg: Config = serde_json::from_str(json).unwrap();
        assert!(cfg.output_auth.is_none());
        cfg.validate().unwrap();
    }

    #[test]
    fn output_auth_parses_basic() {
        let json = r#"{
            "output_auth": { "scheme": "basic", "username": "admin", "password": "hunter2" },
            "routes": [
                { "name": "cam1", "input": { "type": "rtsp", "url": "rtsp://host/stream1" } }
            ]
        }"#;
        let cfg: Config = serde_json::from_str(json).unwrap();
        match &cfg.output_auth {
            Some(OutputAuthSpec::Basic { username, password }) => {
                assert_eq!(username, "admin");
                assert_eq!(password, "hunter2");
            }
            other => panic!("expected Some(OutputAuthSpec::Basic), got {other:?}"),
        }
        cfg.validate().unwrap();
    }

    #[test]
    fn output_auth_parses_digest() {
        let json = r#"{
            "output_auth": { "scheme": "digest", "username": "admin", "password": "hunter2" },
            "routes": [
                { "name": "cam1", "input": { "type": "rtsp", "url": "rtsp://host/stream1" } }
            ]
        }"#;
        let cfg: Config = serde_json::from_str(json).unwrap();
        assert!(matches!(
            &cfg.output_auth,
            Some(OutputAuthSpec::Digest { .. })
        ));
        cfg.validate().unwrap();
    }

    #[test]
    fn output_auth_parses_bearer() {
        let json = r#"{
            "output_auth": { "scheme": "bearer", "token": "tok123" },
            "routes": [
                { "name": "cam1", "input": { "type": "rtsp", "url": "rtsp://host/stream1" } }
            ]
        }"#;
        let cfg: Config = serde_json::from_str(json).unwrap();
        match &cfg.output_auth {
            Some(OutputAuthSpec::Bearer { token }) => assert_eq!(token, "tok123"),
            other => panic!("expected Some(OutputAuthSpec::Bearer), got {other:?}"),
        }
        cfg.validate().unwrap();
    }

    /// Issue #663 extensibility wave part 1: the `forwarded` scheme parses
    /// with explicit header names.
    #[test]
    fn output_auth_parses_forwarded() {
        let json = r#"{
            "output_auth": {
                "scheme": "forwarded",
                "user_header": "X-Auth-User",
                "forwarded_for_header": "X-Real-IP"
            },
            "routes": [
                { "name": "cam1", "input": { "type": "rtsp", "url": "rtsp://host/stream1" } }
            ]
        }"#;
        let cfg: Config = serde_json::from_str(json).unwrap();
        match &cfg.output_auth {
            Some(OutputAuthSpec::Forwarded {
                user_header,
                forwarded_for_header,
                ..
            }) => {
                assert_eq!(user_header, "X-Auth-User");
                assert_eq!(forwarded_for_header.as_deref(), Some("X-Real-IP"));
            }
            other => panic!("expected Some(OutputAuthSpec::Forwarded), got {other:?}"),
        }
        cfg.validate().unwrap();
    }

    /// Omitting `user_header`/`forwarded_for_header` defaults to
    /// `X-Forwarded-User`/`Some("X-Forwarded-For")`.
    #[test]
    fn output_auth_forwarded_defaults_headers_when_omitted() {
        let json = r#"{
            "output_auth": { "scheme": "forwarded" },
            "routes": [
                { "name": "cam1", "input": { "type": "rtsp", "url": "rtsp://host/stream1" } }
            ]
        }"#;
        let cfg: Config = serde_json::from_str(json).unwrap();
        match &cfg.output_auth {
            Some(OutputAuthSpec::Forwarded {
                user_header,
                forwarded_for_header,
                ..
            }) => {
                assert_eq!(user_header, "X-Forwarded-User");
                assert_eq!(forwarded_for_header.as_deref(), Some("X-Forwarded-For"));
            }
            other => panic!("expected Some(OutputAuthSpec::Forwarded), got {other:?}"),
        }
        cfg.validate().unwrap();
    }

    /// `forwarded_for_header: null` explicitly disables reading it at all.
    #[test]
    fn output_auth_forwarded_for_header_can_be_disabled() {
        let json = r#"{
            "output_auth": {
                "scheme": "forwarded",
                "forwarded_for_header": null
            },
            "routes": [
                { "name": "cam1", "input": { "type": "rtsp", "url": "rtsp://host/stream1" } }
            ]
        }"#;
        let cfg: Config = serde_json::from_str(json).unwrap();
        match &cfg.output_auth {
            Some(OutputAuthSpec::Forwarded {
                forwarded_for_header,
                ..
            }) => assert_eq!(*forwarded_for_header, None),
            other => panic!("expected Some(OutputAuthSpec::Forwarded), got {other:?}"),
        }
        cfg.validate().unwrap();
    }

    #[test]
    fn output_auth_forwarded_trusted_proxies_parse_and_validate() {
        let json = |list: &str| {
            format!(
                r#"{{
                "output_auth": {{ "scheme": "forwarded", "trusted_proxies": {list} }},
                "routes": [
                    {{ "name": "cam1", "input": {{ "type": "rtsp", "url": "rtsp://host/stream1" }} }}
                ]
            }}"#
            )
        };
        let ok: Config = serde_json::from_str(&json(r#"["10.0.0.0/8", "::1"]"#)).unwrap();
        ok.validate().unwrap();
        for bad in ["[]", r#"["not-an-ip"]"#, r#"["10.0.0.0/40"]"#] {
            let cfg: Config = serde_json::from_str(&json(bad)).unwrap();
            assert!(
                matches!(
                    cfg.validate(),
                    Err(crate::error::MultimuxError::ConfigInvalid {
                        field: ConfigField::OutputAuthTrustedProxies,
                        ..
                    })
                ),
                "{bad}"
            );
        }
    }

    #[test]
    fn validate_rejects_blank_bearer_tokens() {
        for blank in ["", "   ", "\t"] {
            let output = Config {
                output_auth: Some(OutputAuthSpec::Bearer {
                    token: blank.into(),
                }),
                ..cfg_with_one_route()
            };
            assert!(
                matches!(
                    output.validate(),
                    Err(crate::error::MultimuxError::ConfigInvalid {
                        field: ConfigField::OutputAuthToken,
                        ..
                    })
                ),
                "{blank:?}"
            );
            assert!(
                validate_auth(&Some(AuthSpec::Bearer {
                    bearer_token: blank.into()
                }))
                .is_err(),
                "{blank:?}"
            );
        }
    }

    #[test]
    fn validate_rejects_output_auth_forwarded_empty_user_header() {
        let cfg = Config {
            output_auth: Some(OutputAuthSpec::Forwarded {
                user_header: String::new(),
                forwarded_for_header: None,
                trusted_proxies: None,
            }),
            ..cfg_with_one_route()
        };
        assert!(matches!(
            cfg.validate(),
            Err(crate::error::MultimuxError::ConfigInvalid { .. })
        ));
    }

    #[test]
    fn validate_rejects_output_auth_forwarded_empty_forwarded_for_header() {
        let cfg = Config {
            output_auth: Some(OutputAuthSpec::Forwarded {
                user_header: "X-Forwarded-User".into(),
                forwarded_for_header: Some(String::new()),
                trusted_proxies: None,
            }),
            ..cfg_with_one_route()
        };
        assert!(matches!(
            cfg.validate(),
            Err(crate::error::MultimuxError::ConfigInvalid { .. })
        ));
    }

    #[test]
    fn output_auth_rejects_unknown_scheme() {
        let json = r#"{
            "output_auth": { "scheme": "hmac", "username": "admin", "password": "p" },
            "routes": [
                { "name": "cam1", "input": { "type": "rtsp", "url": "rtsp://host/stream1" } }
            ]
        }"#;
        let result: std::result::Result<Config, _> = serde_json::from_str(json);
        assert!(
            matches!(result, Err(e) if e.is_data()),
            "unknown output_auth scheme must be rejected"
        );
    }

    #[test]
    fn validate_rejects_output_auth_empty_username() {
        let cfg = Config {
            output_auth: Some(OutputAuthSpec::Basic {
                username: String::new(),
                password: "p".into(),
            }),
            ..cfg_with_one_route()
        };
        assert!(cfg.validate().is_err());
    }

    #[test]
    fn validate_rejects_output_auth_empty_bearer_token() {
        let cfg = Config {
            output_auth: Some(OutputAuthSpec::Bearer {
                token: String::new(),
            }),
            ..cfg_with_one_route()
        };
        assert!(matches!(
            cfg.validate(),
            Err(crate::error::MultimuxError::ConfigInvalid { .. })
        ));
    }

    #[test]
    fn validate_accepts_output_auth_empty_password() {
        // Mirrors AuthSpec's own "empty password is allowed" rule.
        let cfg = Config {
            output_auth: Some(OutputAuthSpec::Basic {
                username: "admin".into(),
                password: String::new(),
            }),
            ..cfg_with_one_route()
        };
        cfg.validate().unwrap();
    }

    #[test]
    fn output_auth_spec_build_verifier_preserves_scheme_exactly() {
        // Unlike `AuthSpec::to_credentials` (which always builds a `Digest`
        // value regardless of what the caller intends, since the *client*
        // answers whichever scheme the server's challenge asks for),
        // `OutputAuthSpec` is the *server* side: it must issue the challenge
        // for the scheme actually configured, so `Basic` must produce a
        // `Verifier` whose challenge is `Basic`, not `Digest` — checked via
        // `Verifier::challenge`'s scheme-distinguishing prefix (the same
        // thing `crate::origin`'s output-auth gate sends on a `401`).
        let basic = OutputAuthSpec::Basic {
            username: "admin".into(),
            password: "p".into(),
        };
        assert!(
            basic
                .build_verifier("realm")
                .expect("verifier")
                .challenge()
                .starts_with("Basic ")
        );

        let digest = OutputAuthSpec::Digest {
            username: "admin".into(),
            password: "p".into(),
        };
        assert!(
            digest
                .build_verifier("realm")
                .expect("verifier")
                .challenge()
                .starts_with("Digest ")
        );

        let bearer = OutputAuthSpec::Bearer {
            token: "tok".into(),
        };
        assert_eq!(
            bearer
                .build_verifier("realm")
                .expect("verifier")
                .challenge(),
            "Bearer"
        );

        let forwarded = OutputAuthSpec::Forwarded {
            user_header: "X-Forwarded-User".into(),
            forwarded_for_header: Some("X-Forwarded-For".into()),
            trusted_proxies: None,
        };
        assert_eq!(
            forwarded
                .build_verifier("realm")
                .expect("verifier")
                .challenge(),
            "Forwarded"
        );
    }

    /// Biting test: `OutputAuthSpec`'s `Debug` must never render the
    /// password/token verbatim.
    #[test]
    fn output_auth_spec_debug_redacts_secret() {
        let basic = OutputAuthSpec::Basic {
            username: "admin".into(),
            password: "supersecretpass".into(),
        };
        let debug = format!("{basic:?}");
        assert!(debug.contains("admin"), "username may render: {debug}");
        assert!(!debug.contains("supersecretpass"), "debug: {debug}");

        let bearer = OutputAuthSpec::Bearer {
            token: "supersecrettoken".into(),
        };
        let debug = format!("{bearer:?}");
        assert!(!debug.contains("supersecrettoken"), "debug: {debug}");
    }

    /// `Forwarded` carries no secret, so its header names render plainly —
    /// still worth a biting test that `Debug` doesn't panic and does name
    /// both fields.
    #[test]
    fn output_auth_spec_forwarded_debug_shows_header_names() {
        let forwarded = OutputAuthSpec::Forwarded {
            user_header: "X-Forwarded-User".into(),
            forwarded_for_header: Some("X-Forwarded-For".into()),
            trusted_proxies: None,
        };
        let debug = format!("{forwarded:?}");
        assert!(debug.contains("X-Forwarded-User"), "debug: {debug}");
        assert!(debug.contains("X-Forwarded-For"), "debug: {debug}");
    }

    // --- issue #747 "signed-URL output auth" ---

    fn valid_signed_url_key() -> String {
        "01234567890123456789012345678901".to_string() // 32 bytes
    }

    #[test]
    fn output_auth_parses_signed_url() {
        let json = format!(
            r#"{{
                "output_auth": {{
                    "scheme": "signed_url",
                    "keys": [{{ "kid": "key-1", "secret": "{}" }}]
                }},
                "routes": [
                    {{ "name": "cam1", "input": {{ "type": "rtsp", "url": "rtsp://host/stream1" }} }}
                ]
            }}"#,
            valid_signed_url_key()
        );
        let cfg: Config = serde_json::from_str(&json).unwrap();
        match &cfg.output_auth {
            Some(OutputAuthSpec::SignedUrl { keys }) => {
                assert_eq!(keys.len(), 1);
                assert_eq!(keys[0].kid, "key-1");
                assert_eq!(keys[0].secret, valid_signed_url_key());
            }
            other => panic!("expected Some(OutputAuthSpec::SignedUrl), got {other:?}"),
        }
        cfg.validate().unwrap();
    }

    #[test]
    fn output_auth_parses_signed_url_with_multiple_keys_for_rotation() {
        let json = format!(
            r#"{{
                "output_auth": {{
                    "scheme": "signed_url",
                    "keys": [
                        {{ "kid": "old", "secret": "{}" }},
                        {{ "kid": "new", "secret": "{}" }}
                    ]
                }},
                "routes": [
                    {{ "name": "cam1", "input": {{ "type": "rtsp", "url": "rtsp://host/stream1" }} }}
                ]
            }}"#,
            valid_signed_url_key(),
            "abcdefghijabcdefghijabcdefghij01"
        );
        let cfg: Config = serde_json::from_str(&json).unwrap();
        match &cfg.output_auth {
            Some(OutputAuthSpec::SignedUrl { keys }) => assert_eq!(keys.len(), 2),
            other => panic!("expected Some(OutputAuthSpec::SignedUrl), got {other:?}"),
        }
        cfg.validate().unwrap();
    }

    #[test]
    fn validate_rejects_output_auth_signed_url_empty_keys() {
        let cfg = Config {
            output_auth: Some(OutputAuthSpec::SignedUrl { keys: vec![] }),
            ..cfg_with_one_route()
        };
        assert!(matches!(
            cfg.validate(),
            Err(crate::error::MultimuxError::ConfigInvalid { .. })
        ));
    }

    #[test]
    fn validate_rejects_output_auth_signed_url_empty_kid() {
        let cfg = Config {
            output_auth: Some(OutputAuthSpec::SignedUrl {
                keys: vec![SignedUrlKeySpec {
                    kid: String::new(),
                    secret: valid_signed_url_key(),
                }],
            }),
            ..cfg_with_one_route()
        };
        assert!(cfg.validate().is_err());
    }

    /// Biting test: the 32-byte minimum secret length is enforced at
    /// config-validate time, not silently accepted or deferred to a
    /// per-request failure.
    #[test]
    fn validate_rejects_output_auth_signed_url_secret_too_short() {
        let cfg = Config {
            output_auth: Some(OutputAuthSpec::SignedUrl {
                keys: vec![SignedUrlKeySpec {
                    kid: "key-1".into(),
                    secret: "too-short".into(),
                }],
            }),
            ..cfg_with_one_route()
        };
        assert!(cfg.validate().is_err());
    }

    #[test]
    fn validate_accepts_output_auth_signed_url_secret_exactly_min_len() {
        let cfg = Config {
            output_auth: Some(OutputAuthSpec::SignedUrl {
                keys: vec![SignedUrlKeySpec {
                    kid: "key-1".into(),
                    secret: valid_signed_url_key(),
                }],
            }),
            ..cfg_with_one_route()
        };
        cfg.validate().unwrap();
    }

    /// `build_verifier` produces a `SignedUrl`-scheme `Verifier` (bare
    /// scheme-name challenge, same as `Forwarded`) once `validate()` has
    /// already guaranteed every secret meets the minimum length.
    #[test]
    fn output_auth_spec_signed_url_build_verifier_produces_signed_url_scheme() {
        let spec = OutputAuthSpec::SignedUrl {
            keys: vec![SignedUrlKeySpec {
                kid: "key-1".into(),
                secret: valid_signed_url_key(),
            }],
        };
        spec.validate().unwrap();
        assert_eq!(
            spec.build_verifier("realm").expect("verifier").challenge(),
            "SignedUrl"
        );
    }

    /// Biting test: `OutputAuthSpec::SignedUrl`'s `Debug` must show `kid`s
    /// but never render a `secret`.
    #[test]
    fn output_auth_spec_signed_url_debug_redacts_secret() {
        let spec = OutputAuthSpec::SignedUrl {
            keys: vec![SignedUrlKeySpec {
                kid: "key-1".into(),
                secret: valid_signed_url_key(),
            }],
        };
        let debug = format!("{spec:?}");
        assert!(debug.contains("key-1"), "kid should render: {debug}");
        assert!(
            !debug.contains(&valid_signed_url_key()),
            "secret leaked: {debug}"
        );
    }

    // --- issue #663 external scheme plugin registry: `Custom` variants ---

    /// `InputSpec::Custom` deserializes with the right `type_tag`/`params`,
    /// and always validates (the registry checks `params` at build time, not
    /// `Config::validate`).
    #[test]
    fn input_spec_custom_deserializes_with_type_tag_and_params() {
        let json = r#"{
            "routes": [
                {
                    "name": "cam-custom",
                    "input": {
                        "type": "custom",
                        "type_tag": "webrtc",
                        "params": { "offer_url": "https://example/offer" }
                    }
                }
            ]
        }"#;
        let cfg: Config = serde_json::from_str(json).unwrap();
        match &cfg.routes[0].input {
            InputSpec::Custom { type_tag, params } => {
                assert_eq!(type_tag, "webrtc");
                assert_eq!(
                    params.get("offer_url").and_then(|v| v.as_str()),
                    Some("https://example/offer")
                );
            }
            other => panic!("expected InputSpec::Custom, got {other:?}"),
        }
        cfg.validate().unwrap();
    }

    /// `InputSpec::Custom`'s `params` defaults to `null` when omitted.
    #[test]
    fn input_spec_custom_params_defaults_to_null_when_omitted() {
        let json = r#"{
            "routes": [
                { "name": "cam-custom", "input": { "type": "custom", "type_tag": "webrtc" } }
            ]
        }"#;
        let cfg: Config = serde_json::from_str(json).unwrap();
        match &cfg.routes[0].input {
            InputSpec::Custom { params, .. } => assert!(params.is_null()),
            other => panic!("expected InputSpec::Custom, got {other:?}"),
        }
    }

    /// Biting test: `InputSpec::Custom`'s `Debug` must show `type_tag` but
    /// never render `params` (which may hold an external scheme's
    /// credentials) — checked with a secret planted in `params`.
    #[test]
    fn input_spec_custom_debug_redacts_params() {
        let spec = InputSpec::Custom {
            type_tag: "webrtc".into(),
            params: serde_json::json!({ "password": "s3cret" }),
        };
        let debug = format!("{spec:?}");
        assert!(debug.contains("webrtc"), "type_tag may render: {debug}");
        assert!(!debug.contains("s3cret"), "debug leaked params: {debug}");
    }

    /// `OutputAuthSpec::Custom` deserializes with the right `type_tag`/
    /// `params`, and always validates.
    #[test]
    fn output_auth_spec_custom_deserializes_with_type_tag_and_params() {
        let json = r#"{
            "output_auth": {
                "scheme": "custom",
                "type_tag": "hmac",
                "params": { "key_id": "abc" }
            },
            "routes": [
                { "name": "cam1", "input": { "type": "rtsp", "url": "rtsp://host/stream1" } }
            ]
        }"#;
        let cfg: Config = serde_json::from_str(json).unwrap();
        match &cfg.output_auth {
            Some(OutputAuthSpec::Custom { type_tag, params }) => {
                assert_eq!(type_tag, "hmac");
                assert_eq!(params.get("key_id").and_then(|v| v.as_str()), Some("abc"));
            }
            other => panic!("expected Some(OutputAuthSpec::Custom), got {other:?}"),
        }
        cfg.validate().unwrap();
    }

    /// Biting test: `OutputAuthSpec::Custom`'s `Debug` must show `type_tag`
    /// but never render `params`.
    #[test]
    fn output_auth_spec_custom_debug_redacts_params() {
        let spec = OutputAuthSpec::Custom {
            type_tag: "hmac".into(),
            params: serde_json::json!({ "shared_secret": "topsecret" }),
        };
        let debug = format!("{spec:?}");
        assert!(debug.contains("hmac"), "type_tag may render: {debug}");
        assert!(!debug.contains("topsecret"), "debug leaked params: {debug}");
    }

    /// `OutputAuthSpec::Custom`'s `build_verifier` is never called by
    /// production code (`crate::Server` resolves it via
    /// the registry first) — documented via `#[should_panic]` so a future
    /// refactor that accidentally routes a `Custom` value into
    /// `build_verifier` fails loudly instead of silently misbehaving.
    #[test]
    #[should_panic(expected = "SchemeRegistry")]
    fn output_auth_spec_custom_build_verifier_is_unreachable() {
        let spec = OutputAuthSpec::Custom {
            type_tag: "hmac".into(),
            params: serde_json::Value::Null,
        };
        let _ = spec.build_verifier("realm");
    }

    // --- issue #739 review: caller `remote` accepts a hostname ---

    fn srt_input(listen: Option<&str>, remote: Option<&str>) -> InputSpec {
        InputSpec::Srt {
            socket: UdpSocketSpec::default(),
            listen: listen.map(str::to_string),
            remote: remote.map(str::to_string),
            stream_id: None,
            latency: None,
        }
    }

    /// A caller-mode `remote` naming a hostname (not a literal `SocketAddr`)
    /// must pass `validate()` — `SrtSocket::connect` resolves it via
    /// `ToSocketAddrs`/DNS, exactly like the `InputSpec::Srt` doc's own
    /// `"remote-host:9000"` example, so rejecting it here would make that
    /// documented example itself invalid.
    #[test]
    fn srt_caller_remote_accepts_a_hostname() {
        let input = srt_input(None, Some("example.com:9000"));
        input.validate().expect("hostname remote must validate");
    }

    /// A literal `SocketAddr` `remote` (the strict shape) must also still
    /// validate — the looser host:port check must not regress the existing
    /// IP:port case.
    #[test]
    fn srt_caller_remote_accepts_a_literal_socket_addr() {
        let input = srt_input(None, Some("127.0.0.1:9000"));
        input
            .validate()
            .expect("literal socket addr remote must validate");
    }

    /// The `url`-crate host:port check must reject the shapes its OWN parser is
    /// looser about than the old `rsplit_once(':')` + `u16` parse: a path, a
    /// query, a fragment, and a userinfo prefix after/before the authority.
    /// (I10: adopting `url` silently accepted `host:9000/path` etc.)
    #[test]
    fn srt_caller_remote_rejects_a_non_bare_host_port() {
        for bad in [
            "host:9000/path",
            "host:9000/path/", // trailing slash normalised to a path
            "user@host:9000",
            "user:pass@host:9000",
            "host:9000?x=1",
            "host:9000#frag",
        ] {
            let input = srt_input(None, Some(bad));
            assert!(
                input.validate().is_err(),
                "{bad:?} must be rejected as not a bare host:port"
            );
        }
        // The bare forms still pass.
        for ok in ["example.com:9000", "127.0.0.1:9000", "[::1]:9000"] {
            srt_input(None, Some(ok))
                .validate()
                .unwrap_or_else(|e| panic!("{ok:?} must validate: {e:?}"));
        }
    }

    /// A `remote` with no `:port` at all must fail `validate()`, and the
    /// error's `field` must name `remote` (issue #739 review: the field was
    /// previously hardcoded to `"...listen"` even when `remote` is the
    /// branch that actually failed).
    #[test]
    fn srt_caller_remote_without_port_fails_with_remote_field() {
        let input = srt_input(None, Some("nonsense"));
        let err = input.validate().expect_err("remote with no port must fail");
        match err {
            MultimuxError::ConfigInvalid { field, .. } => {
                assert_eq!(
                    field,
                    ConfigField::RoutesInputRemote,
                    "field must name remote, got {err:?}"
                );
            }
            other => panic!("expected ConfigInvalid, got {other:?}"),
        }
    }

    /// A `remote` with an empty host (`":9000"`) must also fail, still
    /// against the `remote` field.
    #[test]
    fn srt_caller_remote_with_empty_host_fails_with_remote_field() {
        let input = srt_input(None, Some(":9000"));
        let err = input
            .validate()
            .expect_err("remote with empty host must fail");
        match err {
            MultimuxError::ConfigInvalid { field, .. } => {
                assert_eq!(field.name(), "routes.input.remote");
            }
            other => panic!("expected ConfigInvalid, got {other:?}"),
        }
    }

    /// A `remote` with a non-numeric port must fail against the `remote`
    /// field too.
    #[test]
    fn srt_caller_remote_with_non_numeric_port_fails_with_remote_field() {
        let input = srt_input(None, Some("example.com:notaport"));
        let err = input
            .validate()
            .expect_err("remote with a non-numeric port must fail");
        match err {
            MultimuxError::ConfigInvalid { field, .. } => {
                assert_eq!(field.name(), "routes.input.remote");
            }
            other => panic!("expected ConfigInvalid, got {other:?}"),
        }
    }

    /// Listener-mode `listen` keeps the strict `SocketAddr` validator — a
    /// bind address is never resolved via DNS, so a hostname there must
    /// still be rejected (unlike `remote`), against the `listen` field.
    #[test]
    fn srt_listener_listen_rejects_a_hostname() {
        let input = srt_input(Some("example.com:9000"), None);
        let err = input
            .validate()
            .expect_err("hostname listen address must fail");
        match err {
            MultimuxError::ConfigInvalid { field, .. } => {
                assert_eq!(field.name(), "routes.input.listen");
            }
            other => panic!("expected ConfigInvalid, got {other:?}"),
        }
    }

    // --- issue #748 WP5: the file input is the whole feature now ---

    /// A `File` route input parses with its path, and `loop` defaults to
    /// `true` when omitted.
    #[test]
    fn file_input_parses_with_loop_defaulting_to_true() {
        let json = r#"{
            "routes": [
                { "name": "file-route", "input": { "type": "file", "path": "/media/slate.ts" } }
            ]
        }"#;
        let cfg: Config = serde_json::from_str(json).unwrap();
        cfg.validate().unwrap();
        match &cfg.routes[0].input {
            InputSpec::File { path, loop_file } => {
                assert_eq!(path, "/media/slate.ts");
                assert!(*loop_file, "loop must default to true when omitted");
            }
            other => panic!("expected InputSpec::File, got {other:?}"),
        }
    }

    /// `loop: false` on a `File` input is honored (not silently left at the
    /// default), and the `Debug` arm renders the path without redacting it.
    #[test]
    fn file_input_loop_false_is_honored_and_debug_shows_path() {
        let json = r#"{
            "routes": [
                { "name": "file-route", "input": { "type": "file", "path": "/media/slate.ts", "loop": false } }
            ]
        }"#;
        let cfg: Config = serde_json::from_str(json).unwrap();
        cfg.validate().unwrap();
        match &cfg.routes[0].input {
            InputSpec::File { path, loop_file } => {
                assert_eq!(path, "/media/slate.ts");
                assert!(!*loop_file, "loop: false must be honored");
            }
            other => panic!("expected InputSpec::File, got {other:?}"),
        }
        let debug = format!("{:?}", cfg.routes[0].input);
        assert!(
            debug.contains("/media/slate.ts"),
            "the path is not a credential and must render: {debug}"
        );
    }

    /// An empty `path` on a `File` input is rejected at validate time — it is
    /// always invalid and would otherwise spin the route's supervisor retrying
    /// the same empty path forever.
    #[test]
    fn file_input_rejects_empty_path() {
        let json = r#"{
            "routes": [
                { "name": "file-route", "input": { "type": "file", "path": "" } }
            ]
        }"#;
        let cfg: Config = serde_json::from_str(json).unwrap();
        let err = cfg
            .validate()
            .expect_err("empty file path must fail validation");
        match err {
            MultimuxError::ConfigInvalid { field, .. } => {
                assert_eq!(field.name(), "routes.input.path");
            }
            other => panic!("expected ConfigInvalid, got {other:?}"),
        }
    }

    #[test]
    fn program_date_time_rejects_unknown_variant() {
        let err = serde_json::from_str::<Config>(r#"{"program_date_time":"bogus"}"#)
            .expect_err("unknown variant must be rejected");
        let msg = err.to_string();
        // serde's derived error does not repeat the field name; it does
        // name the bad value and the valid variants.
        assert!(msg.contains("bogus"), "bad value missing: {msg}");
        assert!(msg.contains("arrival"), "valid variant missing: {msg}");
        assert!(msg.contains("off"), "valid variant missing: {msg}");
    }
    /// The part target loads from the documented `part_target_ms` key in whole
    /// milliseconds, not a `Duration` struct.
    #[test]
    fn the_part_target_key_is_whole_milliseconds() {
        let cfg: Config = serde_json::from_str(r#"{"part_target_ms": 1500}"#).expect("parses");
        assert_eq!(cfg.part_target, Duration::from_secs(3) / 2);
        let missing: Config = serde_json::from_str("{}").expect("defaults");
        assert_eq!(missing.part_target, Config::default().part_target);
    }

    /// A temporary, existing root for the `admin.allowed_roots` tests.
    fn allowed_roots_dir(tag: &str) -> test_fixtures::process::Scratch {
        test_fixtures::process::scratch_dir(&format!("multimux-allowed-roots-{tag}"))
    }

    fn confined_config(root: &std::path::Path, input: &str) -> Config {
        let json = format!(
            r#"{{
                "routes": [ {{ "name": "cam", "input": {input}, "outputs": [ "llhls" ] }} ],
                "admin": {{
                    "bind": "127.0.0.1:1",
                    "auth": {{ "scheme": "bearer", "token": "t" }},
                    "allowed_roots": ["{}"]
                }}
            }}"#,
            root.display()
        );
        serde_json::from_str(&json).expect("parses")
    }

    /// `admin.allowed_roots` confines a `File` input path: inside is accepted,
    /// outside is rejected with the path field named (audit 20 finding 64 —
    /// an admin-created route could otherwise read any local file).
    /// MUTATION VERIFIED: with no confinement check the outside path
    /// validates and this fails.
    #[test]
    fn admin_allowed_roots_confines_a_file_input_path() {
        fn field_of(err: &MultimuxError) -> ConfigField {
            match err {
                MultimuxError::ConfigInvalid { field, .. } => *field,
                other => panic!("not a ConfigInvalid: {other}"),
            }
        }

        let root = allowed_roots_dir("file");
        let inside = root.join("clip.ts");
        std::fs::write(&inside, b"x").expect("inside file");
        confined_config(
            &root,
            &format!(r#"{{ "type": "file", "path": "{}" }}"#, inside.display()),
        )
        .validate()
        .expect("a path inside the root is accepted");

        let outside_dir = test_fixtures::process::scratch_dir("multimux-outside-clip");
        let outside = outside_dir.join("clip.ts");
        std::fs::write(&outside, b"x").expect("outside file");
        let err = confined_config(
            &root,
            &format!(r#"{{ "type": "file", "path": "{}" }}"#, outside.display()),
        )
        .validate()
        .expect_err("a path outside the root is rejected");
        assert_eq!(field_of(&err), ConfigField::RoutesInputPath, "{err}");
        let _ = std::fs::remove_dir_all(&root);
    }

    /// The same confinement covers an `@path` SDP reference and an enabled
    /// DVR `archive_root`.
    #[test]
    fn admin_allowed_roots_confines_sdp_and_archive_paths() {
        fn field_of(err: &MultimuxError) -> ConfigField {
            match err {
                MultimuxError::ConfigInvalid { field, .. } => *field,
                other => panic!("not a ConfigInvalid: {other}"),
            }
        }

        let root = allowed_roots_dir("sdp-archive");
        let outside = test_fixtures::process::scratch_dir("multimux-outside-root");
        let err = confined_config(
            &root,
            &format!(
                r#"{{ "type": "rtp", "addr": "127.0.0.1:5004", "sdp": "@{}" }}"#,
                outside.join("stream.sdp").display()
            ),
        )
        .validate()
        .expect_err("an SDP path outside the root is rejected");
        assert_eq!(field_of(&err), ConfigField::RoutesInputSdp, "{err}");

        let mut cfg = confined_config(&root, r#"{ "type": "rtsp", "url": "rtsp://host/s" }"#);
        cfg.routes[0].dvr = crate::dvr::DvrConfig {
            enabled: true,
            archive_root: outside.join("archive").display().to_string(),
            retention_periods: 1,
            period_duration_secs: 3600,
            ..crate::dvr::DvrConfig::default()
        };
        let err = cfg
            .validate()
            .expect_err("an archive root outside the allowed roots is rejected");
        assert_eq!(field_of(&err), ConfigField::ArchiveRoot, "{err}");

        cfg.routes[0].dvr.archive_root = root.join("archive").display().to_string();
        cfg.validate().expect("an archive root inside is accepted");
        let _ = std::fs::remove_dir_all(&root);
    }

    /// A configured `allowed_roots` entry that does not exist is a config
    /// error rather than a silently useless constraint.
    #[test]
    fn admin_allowed_roots_must_exist() {
        let parent = test_fixtures::process::scratch_dir("multimux-no-such-allowed-root");
        let missing = parent.join("absent");
        let cfg = confined_config(&missing, r#"{ "type": "rtsp", "url": "rtsp://host/s" }"#);
        let err = cfg.validate().expect_err("a missing root is rejected");
        match err {
            MultimuxError::ConfigInvalid { field, .. } => {
                assert_eq!(field, ConfigField::AdminAllowedRoots);
            }
            other => panic!("not a ConfigInvalid: {other}"),
        }
    }
}

#[cfg(all(test, feature = "whip", feature = "whep"))]
mod pinned_limits {
    use super::*;

    fn route_named(name: &str) -> Route {
        Route {
            damage_policy: Default::default(),
            name: name.into(),
            input: InputSpec::Rtsp {
                url: "rtsp://a".into(),
                auth: None,
            },
            outputs: default_outputs(),
            dvr: DvrConfig::default(),
            ts_hls_cut: Default::default(),
            ts_hls_idr_fallback: Default::default(),
            declared_bandwidth_bps: None,
            audio_renditions: Vec::new(),
            audio_rendition_sources: Vec::new(),
            closed_caption_overrides: Vec::new(),
            audio_profiles: Vec::new(),
            subtitles: true,
        }
    }

    fn route_with_outputs(outputs: Vec<OutputKind>) -> Route {
        Route {
            damage_policy: Default::default(),
            outputs,
            ..route_named("cam")
        }
    }

    fn valid_config() -> Config {
        Config {
            routes: vec![route_named("cam")],
            ..Config::default()
        }
    }

    fn is_invalid(result: Result<()>, expected: ConfigField) -> bool {
        matches!(result, Err(MultimuxError::ConfigInvalid { field, .. }) if field == expected)
    }

    fn enabled_dvr(root: &str) -> DvrConfig {
        DvrConfig::default()
            .with_enabled(true)
            .with_archive_root(root.into())
            .with_retention_periods(2)
    }

    /// #3666: an enabled DVR with no archive root is a route config error naming
    /// `routes.dvr`; a fully specified one validates.
    #[test]
    fn validate_dvr_rejects_an_enabled_dvr_without_an_archive_root() {
        let mut route = route_named("cam");
        route.dvr = enabled_dvr("");
        assert!(is_invalid(route.validate_dvr(), ConfigField::RoutesDvr));
        route.dvr = enabled_dvr("/var/archive");
        route.validate_dvr().expect("valid enabled dvr");
        route.dvr = DvrConfig::default();
        route.validate_dvr().expect("disabled dvr");
    }

    /// #3950: a non-default program archives into `<route>@<program_number>`.
    /// `@` is not a route-name character, so no route can be named like
    /// another route's program archive, and a DVR route name leaves room for
    /// the longest `program_number`.
    #[test]
    fn a_program_archive_name_can_never_be_a_route_name() {
        let derived =
            crate::dvr::program_archive_name("news", crate::dvr::ProgramArchive::Program(1538))
                .expect("program archive name");
        assert_eq!(derived.as_str(), "news@1538");
        let err = route_named("news@1538")
            .validate_standalone("media.m3u8")
            .expect_err("a route named like a program archive");
        assert!(is_invalid(Err(err), ConfigField::RoutesName));

        assert_eq!(crate::dvr::MAX_DVR_ROUTE_NAME_LEN, 249);
        let mut route = route_named(&"a".repeat(crate::dvr::MAX_DVR_ROUTE_NAME_LEN));
        route.dvr = enabled_dvr("/var/archive");
        route.validate_dvr().expect("at the DVR limit");
        let longest = crate::dvr::program_archive_name(
            &route.name,
            crate::dvr::ProgramArchive::Program(u16::MAX),
        )
        .expect("the longest program archive name is valid");
        assert_eq!(longest.as_str().len(), 255);
        route.name.push('a');
        assert!(is_invalid(route.validate_dvr(), ConfigField::RoutesName));
        route.dvr = DvrConfig::default();
        route.validate_dvr().expect("no DVR, no archive name limit");
    }

    /// #3667: a route name of exactly `MAX_ROUTE_NAME_LEN` bytes is accepted,
    /// one byte more is refused.
    #[test]
    fn route_name_length_boundary() {
        route_named(&"a".repeat(MAX_ROUTE_NAME_LEN))
            .validate_standalone("media.m3u8")
            .expect("at the limit");
        assert!(is_invalid(
            route_named(&"a".repeat(MAX_ROUTE_NAME_LEN + 1)).validate_standalone("media.m3u8"),
            ConfigField::RoutesName
        ));
        assert_eq!(MAX_ROUTE_NAME_LEN, 255);
    }

    /// #3667: `declared_bandwidth_bps` accepts 1..=u32::MAX only.
    #[test]
    fn declared_bandwidth_boundaries() {
        let check = |bps| {
            let mut r = route_named("cam");
            r.declared_bandwidth_bps = bps;
            r.validate_standalone("media.m3u8")
        };
        check(None).expect("unset");
        assert!(is_invalid(
            check(Some(0)),
            ConfigField::RoutesDeclaredBandwidthBps
        ));
        check(Some(1)).expect("1");
        check(Some(u64::from(u32::MAX))).expect("u32::MAX");
        assert!(is_invalid(
            check(Some(u64::from(u32::MAX) + 1)),
            ConfigField::RoutesDeclaredBandwidthBps
        ));
    }

    /// #3667: ingest timeouts and the concurrency queue accept exactly
    /// `max_timeout()` and refuse a nanosecond more; zero is refused.
    #[test]
    fn timeout_boundaries() {
        assert_eq!(MAX_TIMEOUT_SECS, 86_400.0);
        let over = max_timeout() + Duration::from_nanos(1);

        let mut cfg = valid_config();
        cfg.ingest_connect_timeout = max_timeout();
        cfg.validate().expect("connect timeout at the limit");
        cfg.ingest_connect_timeout = over;
        assert!(is_invalid(
            cfg.validate(),
            ConfigField::IngestConnectTimeoutSecs
        ));
        cfg.ingest_connect_timeout = Duration::ZERO;
        assert!(is_invalid(
            cfg.validate(),
            ConfigField::IngestConnectTimeoutSecs
        ));

        let mut cfg = valid_config();
        cfg.ingest_read_timeout = max_timeout();
        cfg.validate().expect("read timeout at the limit");
        cfg.ingest_read_timeout = over;
        assert!(is_invalid(
            cfg.validate(),
            ConfigField::IngestReadTimeoutSecs
        ));

        let mut cfg = valid_config();
        cfg.concurrency_queue = max_timeout();
        cfg.validate().expect("queue timeout at the limit");
        cfg.concurrency_queue = over;
        assert!(is_invalid(
            cfg.validate(),
            ConfigField::ConcurrencyQueueTimeoutSecs
        ));
        cfg.concurrency_queue = Duration::ZERO;
        assert!(is_invalid(
            cfg.validate(),
            ConfigField::ConcurrencyQueueTimeoutSecs
        ));
    }

    /// #3667: a push reconnect backoff cap of exactly 86_400 s is accepted,
    /// 86_401 s is refused.
    #[test]
    fn reconnect_backoff_cap_boundary() {
        let policy = |cap_secs| {
            ReconnectPolicy::doubling(
                Duration::from_secs(1),
                Duration::from_secs(cap_secs),
                broadcast_net::backoff::RetryLimit::Forever,
            )
        };
        validate_push_reconnect(&policy(86_400)).expect("24 h");
        assert!(is_invalid(
            validate_push_reconnect(&policy(86_401)),
            ConfigField::RoutesOutputsReconnectBackoffCap
        ));
    }

    fn rendition(uri: &str) -> hls_runtime::server::AudioRenditionDecl {
        hls_runtime::server::AudioRenditionDecl {
            group_id: "aac".into(),
            name: uri.into(),
            language: "en".into(),
            default: false,
            autoselect: true,
            channels: Some("2".into()),
            uri: uri.into(),
            characteristics: Vec::new(),
        }
    }

    fn split_audio_route(uris: &[&str]) -> Route {
        let mut r = route_named("cam");
        r.audio_renditions = uris.iter().map(|u| rendition(u)).collect();
        r.audio_rendition_sources = (0..uris.len() as u32)
            .map(transmux::audio_profile::AudioTrackSelector::Index)
            .collect();
        r
    }

    /// #3668: every unsafe or reserved audio rendition uri is refused with the
    /// split-audio field; a plain relative path is accepted.
    #[test]
    fn audio_rendition_uri_safety() {
        let check = |uris: &[&str]| split_audio_route(uris).validate_standalone("media.m3u8");
        check(&["en/audio.m3u8"]).expect("plain relative uri");
        check(&["en/audio.m3u8", "de/audio.m3u8"]).expect("two unique uris");
        for bad in [
            "/abs",
            "../x",
            "a/../b",
            "a//b",
            "./a",
            "master.m3u8",
            "iframe.m3u8",
            "media.m3u8",
        ] {
            assert!(
                is_invalid(check(&[bad]), ConfigField::AudioRenditionSources),
                "{bad:?}"
            );
        }
        assert!(is_invalid(
            check(&["a.m3u8", "a.m3u8"]),
            ConfigField::AudioRenditionSources
        ));
    }

    /// #3668: a selector count differing from the rendition count, a non-llhls
    /// output and a repeated selector are each refused.
    #[test]
    fn audio_rendition_selector_shape() {
        let mut r = split_audio_route(&["a.m3u8", "b.m3u8"]);
        r.audio_rendition_sources.pop();
        assert!(is_invalid(
            r.validate_standalone("media.m3u8"),
            ConfigField::AudioRenditionSources
        ));

        let mut r = split_audio_route(&["a.m3u8"]);
        r.outputs = vec![OutputKind::LlHls, OutputKind::Dash];
        assert!(is_invalid(
            r.validate_standalone("media.m3u8"),
            ConfigField::AudioRenditionSources
        ));

        let mut r = split_audio_route(&["a.m3u8", "b.m3u8"]);
        r.audio_rendition_sources = vec![
            transmux::audio_profile::AudioTrackSelector::Index(0),
            transmux::audio_profile::AudioTrackSelector::Index(0),
        ];
        assert!(is_invalid(
            r.validate_standalone("media.m3u8"),
            ConfigField::AudioRenditionSources
        ));
    }

    /// #3669: each output kind mounts exactly its expected manifest paths and
    /// two outputs that mount the same path are refused.
    #[test]
    fn manifest_paths_and_collisions() {
        let paths = |kind| route_with_outputs(vec![kind]).manifest_paths("media.m3u8");
        assert_eq!(
            paths(OutputKind::LlHls),
            ["/master.m3u8", "/media.m3u8", "/iframe.m3u8"]
        );
        assert_eq!(paths(OutputKind::TsHls), ["/master.m3u8", "/media.m3u8"]);
        assert_eq!(paths(OutputKind::Dash), ["/manifest.mpd"]);
        assert_eq!(
            paths(OutputKind::LlDash),
            [format!(
                "/{}",
                crate::output::ll_dash::LL_DASH_MANIFEST_NAME
            )]
        );
        assert_eq!(paths(OutputKind::Smooth), ["/Manifest"]);
        assert_eq!(paths(OutputKind::Catchup), ["/catchup.m3u8"]);

        for outputs in [
            vec![OutputKind::LlHls, OutputKind::TsHls],
            vec![OutputKind::TsHls, OutputKind::TsHls],
            vec![OutputKind::LlDash, OutputKind::LlDash],
            vec![OutputKind::Smooth, OutputKind::Smooth],
        ] {
            let label = format!("{outputs:?}");
            assert!(
                is_invalid(
                    route_with_outputs(outputs).validate_standalone("media.m3u8"),
                    ConfigField::RoutesOutputs
                ),
                "{label}"
            );
        }
        route_with_outputs(vec![
            OutputKind::LlHls,
            OutputKind::Dash,
            OutputKind::LlDash,
            OutputKind::Smooth,
        ])
        .validate_standalone("media.m3u8")
        .expect("distinct paths");
    }

    /// #3670: each `UdpSocketSpec` setter stores its argument.
    #[test]
    fn udp_socket_spec_setters_store_their_argument() {
        let spec = UdpSocketSpec::default()
            .with_recv_buffer_bytes(4096)
            .with_reuse_address(true)
            .with_reuse_port(true);
        assert_eq!(spec.recv_buffer_bytes, Some(4096));
        assert!(spec.reuse_address);
        assert!(spec.reuse_port);
        let off = spec.with_reuse_address(false).with_reuse_port(false);
        assert!(!off.reuse_address);
        assert!(!off.reuse_port);
        assert_eq!(off.recv_buffer_bytes, Some(4096));
    }

    /// #3670: each `Config` setter stores its argument and leaves the rest alone.
    #[test]
    fn config_setters_store_their_argument() {
        let base = Config::default();
        let cfg = Config::default()
            .with_bind("127.0.0.1:1".into())
            .with_request_timeout(Duration::from_secs(41))
            .with_max_concurrent_requests(42)
            .with_max_blocking_reloads_per_route(43)
            .with_whep_media_sockets_per_ip(44)
            .with_max_request_body_bytes(45)
            .with_concurrency_queue_timeout(Duration::from_secs(46))
            .with_ingest_connect_timeout(Duration::from_secs(47))
            .with_ingest_read_timeout(Duration::from_secs(48))
            .with_playlist_name("x.m3u8".into())
            .with_program_date_time(ProgramDateTimeSource::Off)
            .with_output_auth(OutputAuthSpec::Bearer { token: "t".into() })
            .with_allow_open_ingest(true);
        assert_eq!(cfg.bind, "127.0.0.1:1");
        assert_eq!(cfg.request_timeout, Duration::from_secs(41));
        assert_eq!(cfg.max_concurrent_requests, 42);
        assert_eq!(cfg.max_blocking_reloads_per_route, 43);
        assert_eq!(cfg.whep_media_sockets_per_ip, 44);
        assert_eq!(cfg.max_request_body_bytes, 45);
        assert_eq!(cfg.concurrency_queue, Duration::from_secs(46));
        assert_eq!(cfg.ingest_connect_timeout, Duration::from_secs(47));
        assert_eq!(cfg.ingest_read_timeout, Duration::from_secs(48));
        assert_eq!(cfg.playlist_name, "x.m3u8");
        assert_eq!(cfg.program_date_time, ProgramDateTimeSource::Off);
        assert!(matches!(
            cfg.output_auth,
            Some(OutputAuthSpec::Bearer { ref token }) if token == "t"
        ));
        assert!(cfg.allow_open_ingest);
        assert_eq!(cfg.target_duration, base.target_duration);
        assert_eq!(cfg.window_segments, base.window_segments);
        assert!(cfg.routes.is_empty());
    }

    /// #3670: `PreboundBinds::with_udp` registers the socket under its key and
    /// a take consumes it.
    #[cfg(all(test, feature = "whip", feature = "whep"))]
    #[tokio::test]
    async fn prebound_with_udp_registers_one_takeable_socket() {
        let sock = tokio::net::UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let mut binds = PreboundBinds::default();
        binds.with_udp("k", sock);
        assert!(binds.take_udp("other").is_none());
        assert!(binds.take_udp("k").is_some());
        assert!(binds.take_udp("k").is_none());
    }

    fn route_json(input: &str) -> Route {
        serde_json::from_str(&format!(r#"{{"name":"r","input":{input}}}"#)).unwrap()
    }

    /// #3671: an SRT input's `latency` is read as whole milliseconds, `null` and
    /// absence leave it unset, and a value past `u16` is a parse error.
    #[test]
    fn srt_latency_deserialises_as_milliseconds() {
        let latency = |input: &str| match route_json(input).input {
            InputSpec::Srt { latency, .. } => latency,
            other => panic!("not srt: {other:?}"),
        };
        assert_eq!(
            latency(r#"{"type":"srt","remote":"h:1","latency":200}"#),
            Some(Duration::from_millis(200))
        );
        assert_eq!(
            latency(r#"{"type":"srt","remote":"h:1","latency":null}"#),
            None
        );
        assert_eq!(latency(r#"{"type":"srt","remote":"h:1"}"#), None);
        assert!(
            serde_json::from_str::<Route>(
                r#"{"name":"r","input":{"type":"srt","remote":"h:1","latency":65536}}"#
            )
            .is_err()
        );
    }

    /// #3671: omitted `subtitles` is on, omitted `hold_cold_playlist` is the
    /// engine default, and both literals are pinned.
    #[test]
    fn serde_defaults_are_pinned() {
        let route = route_json(r#"{"type":"rtsp","url":"rtsp://a"}"#);
        assert!(route.subtitles);
        let cfg: Config = serde_json::from_str(r#"{"routes":[]}"#).unwrap();
        assert_eq!(
            cfg.hold_cold_playlist,
            hls_runtime::server::HOLD_COLD_PLAYLIST_DEFAULT
        );
        assert!(cfg.hold_cold_playlist);
        assert!(std::hint::black_box(
            hls_runtime::server::HOLD_COLD_PLAYLIST_DEFAULT
        ));
    }

    /// #3672: label strings are exact.
    #[test]
    fn config_labels_are_exact() {
        assert_eq!(TsHlsIdrFallback::Auto.name(), "auto");
        assert_eq!(TsHlsIdrFallback::Targets(2).name(), "targets");
        assert_eq!(TsHlsIdrFallback::Never.name(), "never");
        assert_eq!(TsHlsIdrFallback::Never.to_string(), "never");
        assert_eq!(ProgramDateTimeSource::Arrival.name(), "arrival");
        assert_eq!(ProgramDateTimeSource::Off.name(), "off");
        assert_eq!(ProgramDateTimeSource::Off.to_string(), "off");
    }

    /// #3672: `SignedUrlKeySpec`'s `Debug` shows the key id and never the secret.
    #[test]
    fn signed_url_key_debug_redacts_the_secret() {
        let key = SignedUrlKeySpec::new("kid-7".into(), "s3cr3t".into());
        let rendered = format!("{key:?}");
        assert!(rendered.contains("kid-7"), "{rendered}");
        assert!(rendered.contains("***"), "{rendered}");
        assert!(!rendered.contains("s3cr3t"), "{rendered}");
        assert_eq!(
            rendered,
            r#"SignedUrlKeySpec { kid: "kid-7", secret: "***" }"#
        );
    }
}
