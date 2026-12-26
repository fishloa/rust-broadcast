//! The `Output` abstraction: one implementation per delivery protocol
//! (LL-HLS, DASH, LL-DASH, classic TS-HLS) layered over the protocol-neutral
//! [`crate::route::RouteHandle`] (step 5b's replacement for the deleted
//! `hls_runtime::server::MediaStore` — see that module's own docs).
//!
//! Each `Output` renders only its own **manifest** (m3u8 / MPD) — the
//! init/segment/part byte serving is mounted **once per stream** by the
//! origin itself (`crate::origin::resource`), not per-output; see that
//! module's docs for why (the "multi-output nest collision" this split fixes
//! — issue #663 P4). LL-HLS and DASH share that one shared resource route
//! because they are both fMP4/CMAF over the same produced bytes;
//! [`hls::HlsOutput`] (segmented flavour) (issue #887) shares the exact same route, but the
//! bytes it references are classic whole-segment `.ts` instead — the
//! resource route itself is container-agnostic (resolved through the route's
//! `hls_runtime::server::HlsOrigin`, which already dispatches on its own
//! configured `Container`), so no separate resource route is needed for it.
//! [`OutputKind::TsHls`] is mutually exclusive with
//! [`OutputKind::LlHls`]/[`OutputKind::Dash`]/[`OutputKind::LlDash`] on one
//! route (`crate::config::Route::validate_standalone`) — see that check's own
//! doc for why.

pub mod catchup;
pub mod dash;
pub mod hls;
pub mod ll_dash;
pub mod smooth;
// WHEP egress (issue #743): a raw listen-socket output (HTTP POST + SDP +
// ICE/DTLS-SRTP, mirroring `crate::source::whip`'s ingest side) rather than
// an axum-manifest `Output` — see `OutputKind::Whep`/`OutputKind::is_whep`
// below and `whep`'s own module doc. Only compiled behind this crate's
// `whep` Cargo feature (needs rustc >= 1.88 — see `Cargo.toml`'s `whep`
// feature doc).
#[cfg(feature = "whep")]
pub mod whep;
#[cfg(feature = "whep")]
mod whep_probes;
#[cfg(feature = "whep")]
mod whep_socket;

use std::sync::Arc;

use axum::Router;

use crate::route::RouteHandle;

/// Which delivery protocol an [`Output`] implements — used for config
/// (`crate::config::Route::outputs`) and diagnostics; never for dispatch
/// (the manifest routes an `Output` mounts are the actual behaviour).
///
/// [`OutputKind::Custom`] (issue #663 external scheme plugin registry) names
/// an external delivery protocol by an opaque `type_tag`, resolved at
/// `crate::Server` time via
/// [`crate::registry::SchemeRegistry::output`] — the escape hatch that lets a
/// third-party crate add a new output without editing this crate. Its
/// `params` is a `serde_json::Value`, which is `Clone` but not `Copy`, so this
/// enum can no longer derive `Copy`/`Hash` (a breaking change from the
/// pre-registry `OutputKind`); `PartialEq` (via `serde_json::Value`'s own) is
/// still derived — the runtime admin API's reload diffing
/// (`crate::origin::admin`, issue #749) compares a whole `crate::config::Route`
/// (which embeds `Vec<OutputKind>`) for equality to decide whether a route's
/// config actually changed.
#[non_exhaustive]
#[derive(Clone, PartialEq, serde::Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
pub enum OutputKind {
    /// Low-Latency HLS (`master.m3u8` + `media.m3u8`).
    #[serde(rename = "llhls")]
    LlHls,
    /// MPEG-DASH (`manifest.mpd`).
    #[serde(rename = "dash")]
    Dash,
    /// Low-latency DASH (`manifest-ll.mpd`) — issue #663 P4.2 / #721. True
    /// chunked-transfer LL-DASH: see [`ll_dash`]'s module docs for how a
    /// whole-segment `SegmentTemplate` is served over HTTP chunked
    /// transfer-encoding while the segment is still being produced.
    #[serde(rename = "ll_dash")]
    LlDash,
    /// Microsoft Smooth Streaming (MS-SSTR) — `Manifest` plus fragment
    /// responses from the shared `Trunk`'s segment ring (the same fMP4
    /// bytes every other output shares). Issue #742.
    #[serde(rename = "smooth")]
    Smooth,
    /// Classic MPEG-TS HLS (`master.m3u8` + `media.m3u8` referencing `.ts`
    /// media segments instead of fMP4) — issue #887. Container is a
    /// per-*route* property (`crate::route::RouteHandle::with_container`),
    /// not per-output, so this kind is mutually exclusive with
    /// [`OutputKind::LlHls`]/[`OutputKind::Dash`]/[`OutputKind::LlDash`] on
    /// the same route — see `crate::config::Route::validate_standalone` for
    /// why (one `Trunk` segment ring per program, fMP4 *or* TS, never both).
    #[serde(rename = "ts_hls")]
    TsHls,
    /// Catch-up / time-shift / VOD-from-live serving over the route's DVR
    /// durable archive (issue #900) — `GET /catchup.m3u8`, `GET
    /// /vod/p{N}.m3u8`, `GET /catchup/seg-{seq}.{ext}` (see
    /// [`catchup::CatchupOutput`]). Requires `crate::config::Route::dvr` to
    /// be `enabled` — `crate::config::Route::validate_standalone` rejects
    /// this kind otherwise, since there would be no archive to serve.
    #[serde(rename = "catchup")]
    Catchup,
    /// Push to a remote SRT Listener (Caller mode). Issue #744.
    #[serde(rename = "srt_push")]
    SrtPush {
        /// Destination URL of the SRT listener that receives this output.
        #[serde(serialize_with = "crate::redact::serialize_destination")]
        url: String,
        #[serde(default)]
        /// Container format to push; omitted means the route's default push format.
        format: Option<crate::config::PushFormat>,
        #[serde(default)]
        /// Reconnect timing for a dropped SRT push; omitted uses the route's policy.
        reconnect: Option<broadcast_net::backoff::ReconnectPolicy>,
        /// Socket options for the push's UDP socket, as sibling keys
        /// (`recv_buffer_bytes`, `reuse_address`, `reuse_port`); omitted keeps
        /// every option at the system's value.
        #[serde(default, flatten)]
        socket: crate::config::UdpSocketSpec,
        /// The encryption of the link, as sibling keys (`passphrase`,
        /// `pbkeylen`); omitted is an unencrypted link.
        #[serde(default, flatten)]
        encryption: crate::config::SrtEncryptionSpec,
    },
    /// Push to a remote RTMP server (client publish): `rtmp://`, or `rtmps://`
    /// for RTMP over TLS with the server's certificate verified (feature
    /// `tls`). Issue #744.
    #[serde(rename = "rtmp_push")]
    RtmpPush {
        /// Destination URL of the RTMP server that receives this output.
        #[serde(serialize_with = "crate::redact::serialize_destination")]
        url: String,
        #[serde(default)]
        /// Container format to push; omitted means the route's default push format.
        format: Option<crate::config::PushFormat>,
        #[serde(default)]
        /// Reconnect timing for a dropped RTMP push; omitted uses the route's policy.
        reconnect: Option<broadcast_net::backoff::ReconnectPolicy>,
        /// How an `rtmps://` server is verified and what is presented to it,
        /// as sibling keys (`ca_certificate_pem_file`, `client_certificate`).
        #[serde(default, flatten)]
        tls: crate::config::TlsClientSpec,
    },
    /// Push to a remote RTSP server (ANNOUNCE/RECORD): `rtsp://`, or `rtsps://`
    /// for RTSP over TLS with the server's certificate verified (feature `tls`).
    /// Issue #744.
    #[serde(rename = "rtsp_push")]
    RtspPush {
        /// Destination URL of the RTSP server that receives this output.
        #[serde(serialize_with = "crate::redact::serialize_destination")]
        url: String,
        #[serde(default)]
        /// Container format to push; omitted means the route's default push format.
        format: Option<crate::config::PushFormat>,
        #[serde(default)]
        /// Reconnect timing for a dropped RTSP push; omitted uses the route's policy.
        reconnect: Option<broadcast_net::backoff::ReconnectPolicy>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        /// Overrides over the live-edge PCR pacer preset; omitted uses the preset.
        pacer: Option<crate::config::PacerSpec>,
        /// How an `rtsps://` server is verified and what is presented to it,
        /// as sibling keys (`ca_certificate_pem_file`, `client_certificate`).
        #[serde(default, flatten)]
        tls: crate::config::TlsClientSpec,
    },
    /// Push raw MPEG-2 TS in UDP datagrams (`udp://host:port`) or RFC 2250
    /// RTP (`rtp://host:port`). Issue #5018.
    ///
    /// For an `rtp://` destination the RTP data goes to `port` and the RTCP
    /// sender reports go to `port + 1` (RFC 3550 §11); there is no RTCP-mux
    /// option, so the destination must keep `port + 1` free for RTCP, port
    /// 65535 is refused at config validation, and an odd port is accepted
    /// though §11 recommends an even one (RTCP on `port + 2` then). A raw
    /// `udp://` destination needs no RTCP port.
    #[serde(rename = "udp_push")]
    UdpPush {
        /// Destination URL: `udp://host:port` (raw TS) or `rtp://host:port`
        /// (RFC 2250 RTP; RTCP sender reports go to `port + 1`, RFC 3550 §11).
        #[serde(serialize_with = "crate::redact::serialize_destination")]
        url: String,
        #[serde(default)]
        /// Container format to push; omitted means the route's default push format.
        format: Option<crate::config::PushFormat>,
        #[serde(default)]
        /// Reconnect timing for a dropped push; omitted uses the route's policy.
        reconnect: Option<broadcast_net::backoff::ReconnectPolicy>,
        /// Socket options of the sending socket, as sibling keys.
        #[serde(default, flatten)]
        socket: crate::config::UdpSocketSpec,
        /// Whole 188-byte TS packets per datagram, 1 to 7 (default 7).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        datagram_packets: Option<u8>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        /// Overrides over the live-edge PCR pacer preset; omitted uses the preset.
        pacer: Option<crate::config::PacerSpec>,
    },
    /// Push the route as an HLS presentation of its fMP4 segments to a
    /// DASH-IF Live Media Ingest Interface-2 receiving entity (#4538), driven
    /// by `dash_runtime::ingest::interface2::sender::Sender`. Each run
    /// uploads under `<url>/<start time in Unix seconds>/` so object names
    /// never repeat across sessions (§7.1.2). Needs an fMP4 route.
    #[serde(rename = "dashif_push")]
    DashifPush(crate::config::DashifPushSpec),
    /// Push the route's tracks as CMAF tracks to a DASH-IF Live Media
    /// Ingest Interface-1 receiving entity (#4882), driven by
    /// `dash_runtime::ingest::cmaf_sender::CmafSender`. Needs an fMP4 route.
    #[serde(rename = "dashif_cmaf_push")]
    DashifCmafPush(crate::config::DashifCmafPushSpec),
    /// External output scheme resolved at runtime via
    /// [`crate::registry::SchemeRegistry`]. `type_tag` selects the registered
    /// factory; `params` is passed opaquely to it. JSON (this variant is not
    /// internally tagged like [`crate::config::InputSpec`], since the other
    /// three variants are plain strings): `{ "custom": { "type_tag": "webrtc",
    /// "params": { ... } } }`.
    #[serde(rename = "custom")]
    Custom {
        /// Selects the registered factory in
        /// [`crate::registry::SchemeRegistry`] that builds this output.
        type_tag: String,
        /// Opaque config passed to the registered factory verbatim. Serialized
        /// as `***`, because it may hold a secret.
        #[serde(default, serialize_with = "crate::redact::serialize_params")]
        params: serde_json::Value,
    },
    /// WHEP (draft-ietf-wish-whep) egress (issue #743): accepts an inbound
    /// viewer's HTTP `POST`ed SDP offer, answers over ICE + DTLS-SRTP, and
    /// pushes this route's `Trunk` samples out as SRTP RTP — see
    /// [`crate::output::whep`]. **Video (H.264) only** in this cut, the same
    /// constraint [`crate::config::InputSpec::Whip`] documents in reverse:
    /// this workspace has no RTP/Opus *packetiser* either. Only compiled in
    /// behind this crate's own `whep` Cargo feature, which (unlike this
    /// crate's default build) needs rustc >= 1.88 — see `Cargo.toml`'s
    /// `whep` feature doc.
    #[cfg(feature = "whep")]
    #[serde(rename = "whep")]
    Whep {
        /// `host:port` to bind the WHEP viewer HTTP endpoint to (e.g.
        /// `"0.0.0.0:8081"`). Any request path is accepted — this is a
        /// single-route listener, not a multi-tenant path router.
        listen: String,
    },
}

/// Manual `Debug` (not derived): a push `url` can carry credentials in its
/// userinfo and a stream key in its path or query, and a `Custom` output's
/// `params` may carry anything — none of it may reach a log or panic message
/// verbatim (audit T14, #1142). Push URLs render as `scheme://host[:port]/<redacted>`
/// (see `crate::redact::redact_destination`); `params` render as `***`.
impl std::fmt::Debug for OutputKind {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            OutputKind::LlHls => f.write_str("LlHls"),
            OutputKind::Dash => f.write_str("Dash"),
            OutputKind::LlDash => f.write_str("LlDash"),
            OutputKind::Smooth => f.write_str("Smooth"),
            OutputKind::TsHls => f.write_str("TsHls"),
            OutputKind::Catchup => f.write_str("Catchup"),
            OutputKind::SrtPush {
                url,
                format,
                reconnect,
                socket,
                encryption,
            } => f
                .debug_struct("SrtPush")
                .field("url", &crate::redact::redact_destination(url))
                .field("format", format)
                .field("reconnect", reconnect)
                .field("socket", socket)
                .field("encryption", encryption)
                .finish(),
            OutputKind::RtmpPush {
                url,
                format,
                reconnect,
                tls,
            } => f
                .debug_struct("RtmpPush")
                .field("url", &crate::redact::redact_destination(url))
                .field("format", format)
                .field("reconnect", reconnect)
                .field("tls", tls)
                .finish(),
            OutputKind::RtspPush {
                url,
                format,
                reconnect,
                pacer,
                tls,
            } => f
                .debug_struct("RtspPush")
                .field("url", &crate::redact::redact_destination(url))
                .field("format", format)
                .field("reconnect", reconnect)
                .field("pacer", pacer)
                .field("tls", tls)
                .finish(),
            OutputKind::UdpPush {
                url,
                format,
                reconnect,
                socket,
                datagram_packets,
                pacer,
            } => f
                .debug_struct("UdpPush")
                .field("url", &crate::redact::redact_destination(url))
                .field("format", format)
                .field("reconnect", reconnect)
                .field("socket", socket)
                .field("datagram_packets", datagram_packets)
                .field("pacer", pacer)
                .finish(),
            OutputKind::DashifPush(spec) => f.debug_tuple("DashifPush").field(spec).finish(),
            OutputKind::DashifCmafPush(spec) => {
                f.debug_tuple("DashifCmafPush").field(spec).finish()
            }
            OutputKind::Custom { type_tag, .. } => f
                .debug_struct("Custom")
                .field("type_tag", type_tag)
                .field("params", &"***")
                .finish(),
            #[cfg(feature = "whep")]
            OutputKind::Whep { listen } => f.debug_struct("Whep").field("listen", listen).finish(),
        }
    }
}

impl OutputKind {
    /// The spec/field-enum label (workspace #204 convention): a stable,
    /// lowercase token per kind, suitable for logs/config.
    /// [`OutputKind::Custom`] labels itself by its own `type_tag` rather than
    /// a fixed token, which is why this borrows from `self` (`&str`) instead
    /// of returning `&'static str` like most `name()` methods in this
    /// workspace.
    pub fn name(&self) -> &str {
        match self {
            OutputKind::LlHls => "llhls",
            OutputKind::Dash => "dash",
            OutputKind::LlDash => "ll_dash",
            OutputKind::Smooth => "smooth",
            OutputKind::TsHls => "ts_hls",
            OutputKind::Catchup => "catchup",
            OutputKind::SrtPush { .. } => "srt_push",
            OutputKind::RtmpPush { .. } => "rtmp_push",
            OutputKind::RtspPush { .. } => "rtsp_push",
            OutputKind::UdpPush { .. } => "udp_push",
            OutputKind::DashifPush(_) => "dashif_push",
            OutputKind::DashifCmafPush(_) => "dashif_cmaf_push",
            OutputKind::Custom { type_tag, .. } => type_tag,
            #[cfg(feature = "whep")]
            OutputKind::Whep { .. } => "whep",
        }
    }

    /// Whether this output is a push output (SRT, RTMP, RTSP or DASH-IF
    /// push) rather than an HTTP-served output — push outputs are driven by
    /// [`crate::push::drive_push`] (DASH-IF: `crate::push::dashif`), not built into an [`Output`] trait object.
    pub fn is_push(&self) -> bool {
        matches!(
            self,
            OutputKind::SrtPush { .. }
                | OutputKind::RtmpPush { .. }
                | OutputKind::RtspPush { .. }
                | OutputKind::UdpPush { .. }
                | OutputKind::DashifPush(_)
                | OutputKind::DashifCmafPush(_)
        )
    }

    /// Whether this is [`OutputKind::Whep`] — a raw listen-socket output
    /// (like [`Self::is_push`]'s outputs, no [`Output`] trait object, no
    /// axum manifest routes) but, unlike a push output, one that *accepts*
    /// inbound viewer connections rather than dialing out to a fixed URL —
    /// see the serve path's output-spawning
    /// split. Defined unconditionally (returning `false` when the `whep`
    /// feature is off) so call sites never need their own `#[cfg]`.
    pub fn is_whep(&self) -> bool {
        #[cfg(feature = "whep")]
        {
            matches!(self, OutputKind::Whep { .. })
        }
        #[cfg(not(feature = "whep"))]
        {
            false
        }
    }

    /// Build the [`Output`] this kind names, using
    /// [`hls::DEFAULT_PLAYLIST_NAME`] for LL-HLS's media playlist filename.
    /// Use [`Self::build_with_playlist_name`] to serve it under a
    /// configured name instead (`crate::config::Config::playlist_name`).
    ///
    /// # Panics
    ///
    /// Panics if `self` is [`OutputKind::Custom`] — a custom output cannot be
    /// built without a [`crate::registry::SchemeRegistry`]; use
    /// `crate::Server`, which resolves it via
    /// `registry.output(type_tag)` instead of calling this method.
    pub fn build(&self) -> crate::Result<Arc<dyn Output>> {
        self.build_with_playlist_name(hls::DEFAULT_PLAYLIST_NAME)
    }

    /// Build the [`Output`] this kind names, serving LL-HLS's media playlist
    /// at `playlist_name` (ignored for [`OutputKind::Dash`]/[`OutputKind::LlDash`],
    /// neither of which has an equivalent configurable filename —
    /// `manifest.mpd`/`manifest-ll.mpd` are fixed).
    ///
    /// # Panics
    ///
    /// Panics if `self` is [`OutputKind::Custom`] — see [`Self::build`].
    pub fn build_with_playlist_name(&self, playlist_name: &str) -> crate::Result<Arc<dyn Output>> {
        match self {
            OutputKind::LlHls => Ok(Arc::new(hls::HlsOutput::low_latency(playlist_name))),
            OutputKind::Dash => Ok(Arc::new(dash::DashOutput)),
            OutputKind::LlDash => Ok(Arc::new(ll_dash::LlDashOutput)),
            OutputKind::Smooth => Ok(Arc::new(smooth::SmoothOutput)),
            OutputKind::TsHls => Ok(Arc::new(hls::HlsOutput::segmented(playlist_name))),
            OutputKind::Catchup => Ok(Arc::new(catchup::CatchupOutput)),
            OutputKind::SrtPush { .. }
            | OutputKind::RtmpPush { .. }
            | OutputKind::RtspPush { .. }
            | OutputKind::UdpPush { .. }
            | OutputKind::DashifPush(_)
            | OutputKind::DashifCmafPush(_) => Err(crate::MultimuxError::OutputNotBuildable {
                kind: self.name().to_string(),
            }),
            OutputKind::Custom { .. } => Err(crate::MultimuxError::OutputNotBuildable {
                kind: self.name().to_string(),
            }),
            #[cfg(feature = "whep")]
            OutputKind::Whep { .. } => Err(crate::MultimuxError::OutputNotBuildable {
                kind: self.name().to_string(),
            }),
        }
    }
}

broadcast_core::impl_spec_display!(OutputKind);

/// One delivery protocol's axum **manifest** routes for a single stream,
/// mounted by the origin under `/{stream}/` alongside every other configured
/// output's manifest routes and the one shared resource route (see this
/// module's docs).
pub trait Output: Send + Sync + 'static {
    /// This output's kind — for diagnostics/config round-tripping only.
    fn kind(&self) -> OutputKind;

    /// Build the axum routes this output serves for one stream's manifest,
    /// sharing the one `route`. The origin merges the returned router with
    /// every other configured output's manifest routes and the shared
    /// resource route, then mounts the whole thing under `/{stream}/`, so
    /// routes here are relative (e.g. `/media.m3u8`, not `/:stream/media.m3u8`)
    /// and must never collide with another enabled output's manifest
    /// filename or with the shared `/:file` catch-all (a bare numeric/opaque
    /// filename would; `master.m3u8`/`media.m3u8`/`manifest.mpd`/
    /// `manifest-ll.mpd` don't).
    ///
    /// # At most one output may set a fallback
    ///
    /// The origin `merge`s these routers, and **axum panics when two merged
    /// routers both set a fallback**. `smooth` sets one, because Smooth's
    /// parenthesised `QualityLevels(…)/Fragments(…)` segments cannot be
    /// expressed as literal axum routes. It is therefore currently the only
    /// output that may — and because the collision panics at *startup* rather
    /// than failing to compile, a second one would take the server down on
    /// every route that enables both, not fail in CI.
    ///
    /// A new output needing multi-segment paths must either extend `smooth`'s
    /// fallback to dispatch on prefix, or the merge must move to a dispatching
    /// parent router. `every_output_kind_merges_without_panicking` pins this.
    fn manifest_routes(&self, route: Arc<RouteHandle>) -> Router;
}

#[cfg(all(test, feature = "whip", feature = "whep"))]
mod tests {
    use super::*;
    use crate::route::RouteConfig;

    /// #3679: only the three push kinds are push outputs.
    #[test]
    fn is_push_is_true_for_exactly_the_push_kinds() {
        let push = |kind: fn(String) -> OutputKind| kind("x://h".to_string()).is_push();
        assert!(push(|url| OutputKind::SrtPush {
            encryption: Default::default(),
            socket: crate::config::UdpSocketSpec::default(),
            url,
            format: None,
            reconnect: None
        }));
        assert!(push(|url| OutputKind::RtmpPush {
            tls: Default::default(),
            url,
            format: None,
            reconnect: None
        }));
        assert!(push(|url| OutputKind::RtspPush {
            url,
            format: None,
            reconnect: None,
            pacer: None,
            tls: Default::default(),
        }));
        assert!(push(|url| OutputKind::UdpPush {
            socket: crate::config::UdpSocketSpec::default(),
            url,
            format: None,
            reconnect: None,
            datagram_packets: None,
            pacer: None,
        }));
        for http in [
            OutputKind::LlHls,
            OutputKind::TsHls,
            OutputKind::Dash,
            OutputKind::LlDash,
            OutputKind::Smooth,
            OutputKind::Catchup,
        ] {
            assert!(!http.is_push(), "{http:?}");
        }
    }

    /// Audit T14 (#1142): `Debug` of a push output must not print its
    /// credentials or stream key, nor a custom output's opaque params.
    #[test]
    fn output_kind_debug_redacts_push_urls_and_custom_params() {
        let rtmp = OutputKind::RtmpPush {
            tls: Default::default(),
            url: "rtmp://admin:hunter2@live.example:1935/app/STREAMKEY123".to_string(),
            format: None,
            reconnect: None,
        };
        let srt = OutputKind::SrtPush {
            encryption: Default::default(),
            socket: crate::config::UdpSocketSpec::default(),
            url: "srt://host:9000?streamid=secret-stream".to_string(),
            format: None,
            reconnect: None,
        };
        let rtsp = OutputKind::RtspPush {
            url: "rtsp://u:p4ss@cam.example/ingest/KEY".to_string(),
            format: None,
            reconnect: None,
            pacer: None,
            tls: Default::default(),
        };
        let udp = OutputKind::UdpPush {
            socket: crate::config::UdpSocketSpec::default(),
            url: "udp://u:p4ss@239.0.0.1:5000/KEY".to_string(),
            format: None,
            reconnect: None,
            datagram_packets: None,
            pacer: None,
        };
        let custom = OutputKind::Custom {
            type_tag: "plugin".to_string(),
            params: serde_json::json!({"api_key": "k-123456"}),
        };
        let all = format!("{rtmp:?} {srt:?} {rtsp:?} {udp:?} {custom:?}");
        for secret in [
            "hunter2",
            "admin",
            "STREAMKEY123",
            "secret-stream",
            "p4ss",
            "KEY",
            "k-123456",
            "api_key",
        ] {
            assert!(!all.contains(secret), "{secret} leaked into Debug: {all}");
        }
        assert!(all.contains("rtmp://live.example:1935/<redacted>"), "{all}");
        assert!(all.contains("srt://host:9000/<redacted>"), "{all}");
        assert!(all.contains("plugin"), "{all}");
    }

    #[test]
    fn output_kind_name_and_display_agree() {
        for (kind, label) in [
            (OutputKind::LlHls, "llhls"),
            (OutputKind::Dash, "dash"),
            (OutputKind::LlDash, "ll_dash"),
            (OutputKind::Smooth, "smooth"),
            (OutputKind::TsHls, "ts_hls"),
            (OutputKind::Catchup, "catchup"),
        ] {
            assert_eq!(kind.name(), label);
            assert_eq!(kind.to_string(), label);
        }
    }

    /// Characterization (#4538): the label, `Debug` and `build` refusal of
    /// every non-HTTP kind, pinned before a push kind is added.
    #[test]
    fn non_http_kinds_have_their_labels_and_are_not_buildable() {
        let srt = OutputKind::SrtPush {
            encryption: Default::default(),
            socket: crate::config::UdpSocketSpec::default(),
            url: "srt://h:9000".into(),
            format: None,
            reconnect: None,
        };
        let rtmp = OutputKind::RtmpPush {
            tls: Default::default(),
            url: "rtmp://h/app/key".into(),
            format: None,
            reconnect: None,
        };
        let rtsp = OutputKind::RtspPush {
            url: "rtsp://h/x".into(),
            format: None,
            reconnect: None,
            pacer: None,
            tls: Default::default(),
        };
        let udp = OutputKind::UdpPush {
            socket: crate::config::UdpSocketSpec::default(),
            url: "udp://239.0.0.1:5000".into(),
            format: None,
            reconnect: None,
            datagram_packets: None,
            pacer: None,
        };
        let whep = OutputKind::Whep {
            listen: "127.0.0.1:0".into(),
        };
        for (kind, label) in [
            (&srt, "srt_push"),
            (&rtmp, "rtmp_push"),
            (&rtsp, "rtsp_push"),
            (&udp, "udp_push"),
            (&whep, "whep"),
        ] {
            assert_eq!(kind.name(), label);
            assert!(matches!(
                kind.build(),
                Err(crate::MultimuxError::OutputNotBuildable { kind }) if kind == label
            ));
        }
        assert_eq!(format!("{:?}", OutputKind::Dash), "Dash");
        assert_eq!(format!("{:?}", OutputKind::Catchup), "Catchup");
        assert_eq!(format!("{whep:?}"), "Whep { listen: \"127.0.0.1:0\" }");
    }

    /// Merging every output's manifest routes must not panic.
    ///
    /// `Router::merge` panics at runtime when both routers set a fallback, and
    /// `smooth` sets one — its parenthesised `QualityLevels(…)/Fragments(…)`
    /// segments cannot be literal axum routes. A second fallback-setting
    /// output would take down every route enabling both, and it would do so at
    /// **startup**, where nothing in CI exercises it. This is the check that
    /// turns that into a test failure instead.
    #[test]
    fn every_output_kind_merges_without_panicking() {
        let route = Arc::new(RouteHandle::new(
            RouteConfig::default()
                .with_target_duration(std::time::Duration::from_secs(1))
                .with_part_target(std::time::Duration::from_millis(250))
                .with_window_segments(8),
        ));

        // The maximal set a route may actually configure. `ts_hls` is excluded
        // deliberately: it is mutually exclusive with the fMP4 outputs (it
        // serves `/media.m3u8` too, so merging it with `llhls` panics with
        // "Overlapping method route"), and `Config::validate` rejects that
        // combination before a router is ever built.
        let mut merged = Router::new();
        for kind in [
            OutputKind::LlHls,
            OutputKind::Dash,
            OutputKind::LlDash,
            OutputKind::Smooth,
            OutputKind::Catchup,
        ] {
            merged = merged.merge(kind.build().unwrap().manifest_routes(route.clone()));
        }
        // Consuming the merged router is the assertion: `merge` panics on a
        // duplicate fallback, so reaching here is the pass condition.
        let _: Router = merged;

        // `ts_hls` alone, the other permitted shape.
        let _: Router =
            Router::new().merge(OutputKind::TsHls.build().unwrap().manifest_routes(route));
    }

    #[test]
    fn output_kind_serde_round_trips() {
        // `OutputKind` no longer derives `PartialEq` (its `Custom` variant
        // carries a `serde_json::Value`, so instances are compared by
        // `name()` instead of `==` — see the type's doc comment).
        for kind in [
            OutputKind::LlHls,
            OutputKind::Dash,
            OutputKind::LlDash,
            OutputKind::Smooth,
            OutputKind::TsHls,
            OutputKind::Catchup,
        ] {
            let json = serde_json::to_string(&kind).unwrap();
            let back: OutputKind = serde_json::from_str(&json).unwrap();
            assert_eq!(back.name(), kind.name());
        }
        assert_eq!(
            serde_json::to_string(&OutputKind::LlHls).unwrap(),
            "\"llhls\""
        );
        assert_eq!(
            serde_json::to_string(&OutputKind::TsHls).unwrap(),
            "\"ts_hls\""
        );
    }

    #[test]
    fn output_kind_build_matches_kind() {
        assert!(matches!(
            OutputKind::LlHls.build().unwrap().kind(),
            OutputKind::LlHls
        ));
        assert!(matches!(
            OutputKind::Dash.build().unwrap().kind(),
            OutputKind::Dash
        ));
        assert!(matches!(
            OutputKind::LlDash.build().unwrap().kind(),
            OutputKind::LlDash
        ));
        assert!(matches!(
            OutputKind::TsHls.build().unwrap().kind(),
            OutputKind::TsHls
        ));
        assert!(matches!(
            OutputKind::Catchup.build().unwrap().kind(),
            OutputKind::Catchup
        ));
    }

    // --- issue #663 external scheme plugin registry: `OutputKind::Custom` ---

    /// `OutputKind::Custom` deserializes with the right `type_tag`/`params`.
    #[test]
    fn output_kind_custom_deserializes_with_type_tag_and_params() {
        let json = r#"{ "custom": { "type_tag": "webrtc", "params": { "k": "v" } } }"#;
        let kind: OutputKind = serde_json::from_str(json).unwrap();
        match &kind {
            OutputKind::Custom { type_tag, params } => {
                assert_eq!(type_tag, "webrtc");
                assert_eq!(params.get("k").and_then(|v| v.as_str()), Some("v"));
            }
            other => panic!("expected OutputKind::Custom, got {other:?}"),
        }
        assert_eq!(kind.name(), "webrtc");
    }

    #[test]
    fn output_kind_custom_build_returns_err() {
        let kind = OutputKind::Custom {
            type_tag: "webrtc".into(),
            params: serde_json::Value::Null,
        };
        assert!(kind.build().is_err());
    }
}
