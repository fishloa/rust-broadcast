//! A multi-input, multi-output live repackaging HTTP origin. This crate is the
//! application layer: it builds tokio+axum servers over `media-plane`'s trunks
//! and cursors, drives `rtsp-runtime`, `rtmp-runtime`, `srt-runtime`,
//! `hls-runtime`, `dash-runtime` and `smooth-runtime` ingest sessions, and
//! renders manifests from the segment summaries those runtimes emit. It depends
//! on `broadcast-auth`, `broadcast-net` and `transmux`; the `multimux`
//! program (feature `cli`) is built from it. It defines no wire format of its own.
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
//! - **Push a trunk to a remote RTMP/RTSP/SRT server, or MPEG-2 TS over UDP/RTP (`udp_push`, PCR-paced)?** [`push::PushTransport`],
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
//! # Pages
//!
//! The operator documentation, the same files as `multimux/docs/` in the
//! repository, is in [`pages`]: [`pages::getting_started`],
//! [`pages::configuration`], [`pages::inputs`], [`pages::outputs`],
//! [`pages::security`], [`pages::admin_api`], [`pages::recording`],
//! [`pages::production`] and [`pages::standards`].
//!
//! # Feature flags
//!
//! All four are on by default, so `cargo install multimux` gives the whole
//! program; a program that embeds the library takes `default-features = false`
//! and names what it needs.
//!
//! - `cli` (default): the `multimux` program (command line, logging subscriber).
//! - `tls` (default): TLS for `rtsps://` sources and push targets through `rtsp-runtime`.
//! - `whip` (default): WHIP ingest via `webrtc-runtime`'s ICE/DTLS-SRTP media stack.
//! - `whep` (default): WHEP playback through the same stack.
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

#[cfg(test)]
extern crate self as multimux;

#[cfg(feature = "cli")]
#[doc(hidden)]
pub mod cli;
pub(crate) mod clock;
pub mod config;
pub(crate) mod defaults;
pub mod dvr;
pub mod error;
mod http;
#[cfg(all(test, feature = "whip", feature = "whep"))]
mod ingest_golden;
pub mod origin;
pub mod output;
pub mod pages;
pub mod prometheus;
pub mod push;
pub mod redact;
pub mod registry;
mod repeat_log;
pub mod route;
mod secure_random;
pub mod source;
#[cfg(all(test, feature = "whip", feature = "whep"))]
pub(crate) mod testutil;
#[cfg(any(feature = "whip", feature = "whep"))]
mod webrtc_session;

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

#[cfg(test)]
#[doc = "Seam tests."]
pub mod seam_tests;
#[cfg(test)]
#[doc = "Test support."]
pub mod test_support;
#[cfg(test)]
pub use test_support as support;
