//! A multi-input, multi-output live repackaging HTTP origin. This crate is the
//! application layer: it builds tokio+axum servers over `media-plane`'s trunks
//! and cursors, drives `rtsp-runtime`, `rtmp-runtime`, `srt-runtime`,
//! `hls-runtime`, `dash-runtime` and `smooth-runtime` ingest sessions, and
//! renders manifests from the segment summaries those runtimes emit. It depends
//! on `broadcast-auth`, `broadcast-net` and `transmux`; the `multimux-cli`
//! binary consumes this crate. It defines no wire format of its own.
//!
//! # Quickstart
//!
//! Load and validate a config in code, then hand it to [`Server`]:
//!
//! ```
//! use multimux::config::{Config, InputSpec};
//!
//! let config = Config::from_json_file(std::path::Path::new("examples/multi-output.json")).unwrap();
//! config.validate().unwrap();
//! assert!(!config.routes.is_empty());
//! assert!(matches!(config.routes[0].input, InputSpec::Rtsp { .. }));
//!
//! // Running it inside a tokio runtime:
//! // let request = multimux::ServeRequest::new(config);
//! // multimux::Server::new(request).serve().await?;
//! ```
//!
//! `ServeRequest::from_json_file` instead keeps the file path so
//! `POST /admin/reload` can re-read it. Nothing binds until [`Server::serve`].
//!
//! # How do I...
//!
//! - **Load, validate and inspect a config?** [`config::Config`],
//!   `examples/load_config.rs`.
//! - **Serve an RTSP source to HTTP outputs?** [`Source`], [`Server`],
//!   `examples/serve_rtsp.rs`.
//! - **Serve many inputs and outputs from one JSON file?** [`ServeRequest`],
//!   `examples/multi-output.json` (loaded by `examples/load_config.rs`).
//! - **Add an input, output or auth scheme from another crate?**
//!   [`SchemeRegistry`] and [`InputFactory`], `examples/custom_scheme.rs`.
//! - **Push a trunk to a remote RTMP/RTSP/SRT server?** [`push::PushTransport`],
//!   `examples/broadcast-origin.json`.
//! - **Expose health and Prometheus metrics?** [`prometheus`] and
//!   [`origin::router`], `examples/broadcast-origin.md`.
//! - **Inspect or change routes at runtime?** [`RouteHandle`] and
//!   [`origin::admin`], `examples/broadcast-origin.md`.
//!
//! # Modules
//!
//! Configuration and startup:
//! - [`config`]: JSON-shaped configuration, validation and typed spec enums.
//! - [`presets`]: this application's client numbers, taken from the libraries' deployment presets.
//! - [`dvr`]: the archive writer bridge and catch-up index a route owns.
//! - [`origin`]: router, admin API, server request and supervised route drivers.
//!
//! Data plane:
//! - [`source`]: ingest sessions for each input scheme and their supervision.
//! - [`route`]: per-programme serving state, renditions and the route handle.
//! - [`output`]: mux/segment outputs and the renderers that consume segment logs.
//! - [`push`]: push transports, their reconnect engine and the sans-IO push driver.
//!
//! Support:
//! - [`error`]: typed failures and the named config field each one names.
//! - [`registry`]: the external scheme plugin registry and its contexts.
//! - [`prometheus`]: metrics facade and exposition handlers.
//! - [`redact`]: credential-safe rendering of URLs and headers in logs.
//!
//! # Feature flags
//!
//! - `tls` (default): TLS for `rtsps://` sources through `rtsp-runtime`.
//! - `whip`: WHIP ingest via `webrtc-runtime`'s ICE/DTLS-SRTP media stack.
//! - `test-seams`: dependency-free pre-bound listener and test hooks; keep in dev builds.
//! - `test-hooks`: WHIP fault-injection and signalling seams; implies `test-seams` and `whip`.
//!
//! # Spec citations
//!
//! This crate is an HTTP application, not a wire parser. It renders HLS
//! playlists (RFC 8216 / RFC 8216bis), DASH MPDs (ISO/IEC 23009-1) and Smooth
//! manifests (MS-SSTR) through their own crates; RTSP session behaviour comes
//! from RFC 2326 via `rtsp-runtime`, and WHIP/WHEP signalling from RFC 9725
//! via `webrtc-runtime`. No standards text is duplicated here.
#![cfg_attr(docsrs, feature(doc_cfg))]
#![deny(missing_docs)]

pub mod presets;
pub(crate) mod clock;
pub mod config;
pub(crate) mod defaults;
pub mod dvr;
pub mod error;
mod http;
#[cfg(feature = "test-seams")]
#[doc(hidden)]
pub mod ingest_golden;
pub mod origin;
pub mod output;
pub mod prometheus;
pub mod push;
pub mod redact;
pub mod registry;
pub mod route;
mod secure_random;
pub mod source;
#[cfg(test)]
pub(crate) mod testutil;
#[cfg(any(feature = "whip", feature = "whep"))]
mod webrtc_session;
#[cfg(any(feature = "test-seams", feature = "test-hooks"))]
#[doc(hidden)]
pub mod test_seam {
    #[cfg(feature = "test-seams")]
    #[doc(hidden)]
    pub use crate::source::rtmp::serve_for_test_with_read_load as serve_rtmp_for_test_with_read_load;
    #[cfg(feature = "test-hooks")]
    #[doc(hidden)]
    pub use crate::source::whip::{
        parse_offer_for_test, render_answer_for_test, serve_for_test as serve_whip_for_test,
        serve_for_test_with_read_load as serve_whip_for_test_with_read_load,
        serve_for_test_with_read_load_and_max_sessions, serve_for_test_with_read_load_and_timeout,
        serve_for_test_with_read_load_timeout_and_policy, serve_for_test_with_read_timeout,
        whip_router_for_test,
    };
    #[cfg(all(any(feature = "whip", feature = "whep"), feature = "test-hooks"))]
    #[doc(hidden)]
    pub use crate::webrtc_session::restart_fragment_for_test;

    #[cfg(feature = "whep")]
    #[doc(hidden)]
    pub use crate::output::whep;
    #[cfg(feature = "test-seams")]
    #[doc(hidden)]
    pub use crate::push::rtmp::tc_url_for_test;
    #[cfg(feature = "test-seams")]
    #[doc(hidden)]
    pub use crate::push::rtsp::{control_url_for_test, push_media_for_test, push_sdp_for_test};
    #[cfg(feature = "test-seams")]
    #[doc(hidden)]
    pub use crate::push::srt::parse_srt_url_for_test;
}

pub use error::{ConfigField, MultimuxError, Result};
/// What [`Server::new`] takes: the config, the registry, and (test-only)
/// pre-bound listeners.
pub use origin::ServeRequest;
/// The one way to run the origin: [`Server::new`] takes a
/// [`origin::ServeRequest`] (an in-memory config, or `from_json_file` so
/// `POST /admin/reload` keeps working, plus its [`SchemeRegistry`]).
pub use origin::Server;
/// [`supervisor::supervise_driver`](origin::supervisor::supervise_driver) is
/// the one supported way to drive a [`registry::InputFactory`]'s ingest task
/// (issue #805 task 5 deleted the old `SourceConnector`/`supervise` pair, the
/// last user of which was a `Custom`-scheme factory) — see
/// `examples/custom_scheme.rs` for a complete external input scheme built on
/// it over a small `media_plane::ingress::Dialer`/`IngestSession` of its own.
pub use origin::supervisor::{Backoff, supervise_driver};
pub use output::Output;
pub use registry::{
    AuthCtx, AuthFactory, InputCtx, InputFactory, OutputCtx, OutputFactory, SchemeRegistry,
};
pub use route::{AddSegmentError, HealthState, RouteConfig, RouteHandle};
pub use source::Source;
