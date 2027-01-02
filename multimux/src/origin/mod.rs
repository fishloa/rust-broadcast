//! HTTP origin server for stream delivery.
//!
//! Wires a per-stream [`crate::route::RouteHandle`] to the axum sub-routers of
//! each stream's configured [`crate::output::Output`]s (LL-HLS, DASH — issue
//! #663 P4), mounting under `/{stream}/`:
//! - the **shared resource route** (`resource`) — `init-*.mp4`/`seg-*.m4s`/
//!   `part-*.m4s` byte serving, identical for every output since LL-HLS and
//!   DASH are both fMP4/CMAF over the same produced bytes. Mounted **once
//!   per stream**, not per-output (two outputs each mounting their own
//!   `/:file` catch-all under the same nest previously panicked axum — the
//!   "multi-output nest collision" this module fixes).
//! - each configured output's **manifest routes**
//!   ([`crate::output::Output::manifest_routes`]) — `master.m3u8`/
//!   `media.m3u8` for LL-HLS ([`crate::output::hls`]), `manifest.mpd` for
//!   DASH ([`crate::output::dash`]).
//!
//! Also mounts three root-level (not `/{stream}/`-scoped) operability
//! endpoints (issue #663, P1c) — see [`router`]:
//! - `GET /metrics` — Prometheus text exposition ([`crate::prometheus`]).
//! - `GET /healthz` — liveness.
//! - `GET /readyz` — readiness.
//!
//! Every request the origin serves (root endpoints included) passes through
//! `track_http`, an axum middleware layer recording HTTP request/latency/
//! byte metrics.
//!
//! # Shared output auth (issue #663 "shared output auth")
//!
//! When [`crate::config::Config::output_auth`] is configured, one
//! [`broadcast_auth::Verifier`] gates **every** media output route
//! (`/{stream}/…` — manifests and the shared resource route alike, across
//! every configured stream) via `output_auth_gate`, mounted on the
//! per-stream nests *before* they are merged with the root endpoints. The
//! liveness/readiness probes (`/healthz`/`/readyz`) stay open — an
//! orchestrator must be able to probe the process regardless of output auth
//! — while `/metrics`, which renders every route name and counter, is gated
//! by the same verifier (audit 20 finding 64).
//! This is intentionally independent of any route's own ingest auth
//! (`crate::config::AuthSpec`/URL userinfo): one output credential guards
//! every stream this origin serves (e.g. 40 cameras under
//! `/camN/index.m3u8`), regardless of how differently each camera
//! authenticates its own upstream feed. `output_auth: None` (the default)
//! leaves every output route open, unchanged from pre-#663 behaviour.

pub mod admin;
#[cfg(all(test, feature = "whip", feature = "whep"))]
pub mod limit;
#[cfg(not(all(test, feature = "whip", feature = "whep")))]
mod limit;
mod refusal_log;
pub(crate) mod resource;
pub mod supervisor;
pub(crate) mod track;
pub(crate) mod write_stall;

#[cfg(all(test, feature = "whip", feature = "whep"))]
mod tests;

use crate::route::RouteConfig;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

#[cfg(all(test, feature = "whip", feature = "whep"))]
use broadcast_core::ids::TrackId;

use axum::Router;
use axum::body::Body;
use axum::extract::{Request, State};
use axum::http::{HeaderValue, Method, StatusCode, header};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use broadcast_auth::{AuthResult, Verifier};
use metrics_exporter_prometheus::PrometheusHandle;
use tower_http::compression::CompressionLayer;
use tower_http::limit::RequestBodyLimitLayer;
use tower_http::timeout::TimeoutLayer;

use crate::output::Output;
use crate::registry::{AuthCtx, InputCtx, OutputCtx, SchemeRegistry};
use crate::route::RouteHandle;
use crate::source::pull_target::{PullDrive, PullRoute};
use supervisor::Backoff;

/// Realm advertised by the shared output-auth `Verifier`'s Basic/Digest
/// challenge (`crate::config::OutputAuthSpec`) — fixed rather than
/// per-config, since it names the origin itself, not any individual camera.
const OUTPUT_AUTH_REALM: &str = "multimux";

/// `Cache-Control: max-age` for an immutable, instance-named media resource:
/// one year.
const IMMUTABLE_MAX_AGE: Duration = Duration::from_secs(31_536_000);

/// `Cache-Control: max-age` for a token-less (catch-up) media resource.
const TOKENLESS_MAX_AGE: Duration = Duration::from_secs(10);

/// Split count that splits a string exactly once.
const SPLIT_ONCE: usize = 2;

/// Target duration, part target, window and init length of the
/// `limit_budget_test_app` harness route.
#[cfg(all(test, feature = "whip", feature = "whep"))]
const HARNESS_TARGET_DURATION: Duration = Duration::from_secs(4);
#[cfg(all(test, feature = "whip", feature = "whep"))]
const HARNESS_PART_TARGET: Duration = Duration::from_millis(500);
#[cfg(all(test, feature = "whip", feature = "whep"))]
const HARNESS_WINDOW_SEGMENTS: usize = 4;
#[cfg(all(test, feature = "whip", feature = "whep"))]
const HARNESS_INIT_LEN: usize = 4;
/// Byte the harness init is filled with: any non-empty init will do.
#[cfg(all(test, feature = "whip", feature = "whep"))]
const HARNESS_INIT_BYTE: u8 = 0xAA;

/// HTTP-layer resource limits applied process-wide by [`router`] (issue #663
/// P5, audit-concurrency #3: "slow-loris kills all routes" — with no cap
/// anywhere, one client opening many connections and never completing a
/// request, or drip-feeding one slowly, exhausts the tokio task pool/file
/// descriptors for *every* route, not just a misbehaving source). Three
/// independent bounds, applied together:
///
/// - [`Self::request_timeout`] — [`tower_http::timeout::TimeoutLayer`]:
///   unlike `tower::timeout`, this returns a `408 Request Timeout` response
///   rather than erroring the connection, so it composes directly with
///   axum's `Infallible`-error `Router` with no `HandleErrorLayer`. Must stay
///   above the LL-HLS blocking-reload cap (5 s —
///   `output::hls`/`origin::resource`'s own `BLOCKING_RELOAD_TIMEOUT`) so
///   a legitimate long-poll `_HLS_msn`/`_HLS_part` blocking request is never
///   killed by this layer instead of resolving normally or falling back at
///   its own 5 s cap — [`crate::config::Config::validate`] enforces this.
/// - [`Self::max_concurrent_requests`] —
///   [`tower::limit::ConcurrencyLimitLayer`]: bounds how many requests (across
///   every route) are serviced at once; beyond the limit, a new request
///   simply waits for a slot rather than spawning unbounded concurrent work.
/// - [`Self::max_request_body_bytes`] —
///   [`tower_http::limit::RequestBodyLimitLayer`]: the origin only ever
///   serves `GET`s, so any non-trivial request body is already anomalous; an
///   oversized body (by `Content-Length`, checked before the body is read)
///   gets an immediate `413 Payload Too Large`.
///
/// Config-surfaced via [`crate::config::Config`] (sane defaults below);
/// [`AppState::new`] applies [`HttpLimits::default`] so existing call sites
/// (tests, examples) are unaffected, and [`AppState::with_limits`] overrides
/// it with `Config`'s configured values (wired by [`crate::Server`]).
#[derive(Debug, Clone, Copy)]
#[non_exhaustive]
pub struct HttpLimits {
    /// Per-request timeout — see the struct docs.
    pub request_timeout: Duration,
    /// Maximum requests serviced concurrently, across every route.
    pub max_concurrent_requests: usize,
    /// Maximum concurrent requests from one peer IP (#4953), or `None` for
    /// no per-peer cap. Keeps one client from holding the whole ordinary pool
    /// with many h2 streams; see `Config::max_concurrent_requests_per_ip`.
    pub max_concurrent_requests_per_ip: Option<usize>,
    /// Maximum LL-HLS blocking-reload requests parked at once on any one
    /// route; each route has its own pool, so a reload flood on one route
    /// cannot shed another's.
    pub max_blocking_reloads_per_route: usize,
    /// Maximum accepted request body size, in bytes.
    pub max_request_body_bytes: usize,
    /// How long a request may wait for a concurrency permit before it is shed
    /// with `503` (issue #1083, B) — see `limit::BudgetLimitLayer::new`.
    /// Config-surfaced so an operator can tighten or loosen it.
    pub queue_timeout: Duration,
    /// How long a client may take nothing of a response before its connection
    /// is closed, which frees its connection slot and every request permit on
    /// it — see [`DEFAULT_IDLE_WRITE_TIMEOUT`]. It is measured in bytes at the
    /// socket, up to the last byte of the last response, and runs only while
    /// the origin has bytes to write (#5186). A client must also take
    /// [`MIN_WRITE_BYTES_PER_SEC`] averaged over this time. On HTTP/2 it
    /// applies to each stream as well, so one whose flow-control window stays
    /// shut ends its connection (#4953).
    pub idle_write_timeout: Duration,
    /// How long an h2 connection may stay open with no active stream, even if
    /// it keeps answering PINGs (#4954).
    pub h2_idle_timeout: Duration,
}

impl HttpLimits {
    /// Replace [`Self::request_timeout`].
    #[must_use]
    pub const fn with_request_timeout(mut self, request_timeout: Duration) -> Self {
        self.request_timeout = request_timeout;
        self
    }

    /// Replace [`Self::max_concurrent_requests`].
    #[must_use]
    pub const fn with_max_concurrent_requests(mut self, max_concurrent_requests: usize) -> Self {
        self.max_concurrent_requests = max_concurrent_requests;
        self
    }

    /// Replace [`Self::max_concurrent_requests_per_ip`].
    #[must_use]
    pub const fn with_max_concurrent_requests_per_ip(
        mut self,
        max_concurrent_requests_per_ip: usize,
    ) -> Self {
        self.max_concurrent_requests_per_ip = Some(max_concurrent_requests_per_ip);
        self
    }

    /// Replace [`Self::max_blocking_reloads_per_route`].
    #[must_use]
    pub const fn with_max_blocking_reloads_per_route(
        mut self,
        max_blocking_reloads_per_route: usize,
    ) -> Self {
        self.max_blocking_reloads_per_route = max_blocking_reloads_per_route;
        self
    }

    /// Replace [`Self::max_request_body_bytes`].
    #[must_use]
    pub const fn with_max_request_body_bytes(mut self, max_request_body_bytes: usize) -> Self {
        self.max_request_body_bytes = max_request_body_bytes;
        self
    }

    /// Replace [`Self::queue_timeout`].
    #[must_use]
    pub const fn with_queue_timeout(mut self, queue_timeout: Duration) -> Self {
        self.queue_timeout = queue_timeout;
        self
    }

    /// Replace [`Self::idle_write_timeout`].
    #[must_use]
    pub const fn with_idle_write_timeout(mut self, idle_write_timeout: Duration) -> Self {
        self.idle_write_timeout = idle_write_timeout;
        self
    }

    /// Replace [`Self::h2_idle_timeout`].
    #[must_use]
    pub const fn with_h2_idle_timeout(mut self, h2_idle_timeout: Duration) -> Self {
        self.h2_idle_timeout = h2_idle_timeout;
        self
    }
}

/// Default per-request timeout: comfortably above the 5 s LL-HLS
/// blocking-reload cap (double it) so an ordinary long-poll request is never
/// affected, while still bounding a genuinely stuck connection.
pub const DEFAULT_REQUEST_TIMEOUT: Duration = Duration::from_secs(10);

/// Default concurrent-request bound, across every configured route.
pub const DEFAULT_MAX_CONCURRENT_REQUESTS: usize = 4096;

/// Default per-route blocking-reload bound.
pub const DEFAULT_MAX_BLOCKING_RELOADS_PER_ROUTE: usize =
    limit::DEFAULT_MAX_BLOCKING_RELOADS_PER_ROUTE;

/// Default request-body cap: 16 KiB — comfortably above anything a
/// legitimate `GET` needs (query string only, no body) and far below what a
/// slow-loris-style oversized POST would need to pressure memory.
pub const DEFAULT_MAX_REQUEST_BODY_BYTES: usize = 16 * 1024;

/// Default concurrency-queue wait — re-exported from `limit` so a config
/// reader and the limit itself cannot drift.
pub const DEFAULT_QUEUE_TIMEOUT: Duration = limit::DEFAULT_QUEUE_TIMEOUT;

/// Default write-stall deadline — re-exported from `limit` so
/// `Config` and the layer use the same value.
pub const DEFAULT_IDLE_WRITE_TIMEOUT: Duration = limit::IDLE_WRITE_TIMEOUT;

pub use write_stall::MIN_WRITE_BYTES_PER_SEC;

/// Default h2 connection idle deadline (#4954): an h2 peer that keeps a
/// connection open without any active stream is closed after this long.
pub const DEFAULT_H2_IDLE_TIMEOUT: Duration = Duration::from_secs(60);

/// Back-off between protocol-sniff peeks. `peek` does not consume bytes, so
/// the socket stays readable and a tight `readable()` loop would spin forever.
const H2_SNIFF_POLL_INTERVAL: Duration = Duration::from_millis(10);

impl Default for HttpLimits {
    fn default() -> Self {
        HttpLimits {
            request_timeout: DEFAULT_REQUEST_TIMEOUT,
            max_concurrent_requests: DEFAULT_MAX_CONCURRENT_REQUESTS,
            max_concurrent_requests_per_ip: None,
            max_blocking_reloads_per_route: DEFAULT_MAX_BLOCKING_RELOADS_PER_ROUTE,
            max_request_body_bytes: DEFAULT_MAX_REQUEST_BODY_BYTES,
            queue_timeout: DEFAULT_QUEUE_TIMEOUT,
            idle_write_timeout: limit::IDLE_WRITE_TIMEOUT,
            h2_idle_timeout: DEFAULT_H2_IDLE_TIMEOUT,
        }
    }
}

impl From<&crate::config::Config> for HttpLimits {
    fn from(cfg: &crate::config::Config) -> Self {
        // `Duration::from_secs_f64` PANICS on a negative, NaN or overflowing
        // value. A `Config` reaching here is normally validated, but
        // `HttpLimits::from` is also reachable from an unvalidated one
        // (a caller-constructed `Config`), so convert defensively (item 7):
        // clamp into a sane range instead of panicking.
        HttpLimits {
            request_timeout: timeout_or_default(cfg.request_timeout, DEFAULT_REQUEST_TIMEOUT),
            max_concurrent_requests: cfg.max_concurrent_requests,
            max_concurrent_requests_per_ip: cfg.max_concurrent_requests_per_ip(),
            max_blocking_reloads_per_route: cfg.max_blocking_reloads_per_route,
            max_request_body_bytes: cfg.max_request_body_bytes,
            queue_timeout: timeout_or_default(cfg.concurrency_queue, DEFAULT_QUEUE_TIMEOUT),
            idle_write_timeout: timeout_or_default(
                cfg.idle_write_timeout,
                limit::IDLE_WRITE_TIMEOUT,
            ),
            h2_idle_timeout: timeout_or_default(cfg.h2_idle_timeout, DEFAULT_H2_IDLE_TIMEOUT),
        }
    }
}

/// `timeout` when positive, or `fallback` for a zero value — never a panic. A
/// `Duration` is finite and non-negative already (item 7).
fn timeout_or_default(timeout: Duration, fallback: Duration) -> Duration {
    if timeout.is_zero() { fallback } else { timeout }
}

/// How long `serve` waits for a route's supervisor task to notice shutdown
/// and return on its own, after axum has finished draining in-flight HTTP
/// requests, before forcibly aborting it. Generous relative to the tiny
/// `tokio::select!` the supervisor uses to make its backoff sleep
/// cancellable — this is just a backstop for a task wedged in a connect()
/// or pipeline call that doesn't itself observe shutdown mid-flight.
const SUPERVISOR_SHUTDOWN_GRACE: Duration = Duration::from_secs(5);

pub(crate) async fn join_supervisor(handle: tokio::task::JoinHandle<()>, label: &str) {
    let abort_handle = handle.abort_handle();
    if tokio::time::timeout(SUPERVISOR_SHUTDOWN_GRACE, handle)
        .await
        .is_err()
    {
        tracing::warn!(
            %label,
            "task did not exit within the shutdown grace period; aborting"
        );
        abort_handle.abort();
    }
}

/// One stream's shared store plus the `Output`s configured to serve it.
pub type StreamRoute = (Arc<RouteHandle>, Vec<Arc<dyn Output>>);

/// Shared HTTP origin state: one [`RouteHandle`] plus its configured
/// [`Output`]s per served stream name, keyed by the stream name used in the
/// URL path (`/:stream/...`), plus the process-wide Prometheus metrics handle
/// rendered by `GET /metrics`.
pub struct AppState {
    /// Served stream name -> its rolling in-RAM store and the outputs
    /// serving it.
    pub streams: HashMap<String, StreamRoute>,
    /// Renders the current Prometheus text-exposition snapshot of every
    /// metric recorded anywhere in the process (see [`crate::prometheus`]).
    pub metrics_handle: PrometheusHandle,
    /// HTTP-layer resource limits [`router`] applies (issue #663 P5). Defaults
    /// via [`HttpLimits::default`]; see [`Self::with_limits`].
    limits: HttpLimits,
    /// Shared output-auth verifier (issue #663 "shared output auth") gating
    /// every media output route — `None` (the default) leaves every route
    /// open. See [`Self::with_output_auth`] and this module's docs.
    output_auth: Option<Arc<Verifier>>,
}

impl AppState {
    /// Build a new `AppState` serving `streams`, installing (or — if one is
    /// already installed in this process, e.g. by another `AppState` built
    /// earlier in the same test binary — reusing) the process-wide
    /// Prometheus recorder via [`crate::prometheus::install`]. Applies
    /// [`HttpLimits::default`] and no output auth — use [`Self::with_limits`]/
    /// [`Self::with_output_auth`] to override either.
    pub fn new(streams: HashMap<String, StreamRoute>) -> Self {
        AppState {
            streams,
            metrics_handle: crate::prometheus::install(),
            limits: HttpLimits::default(),
            output_auth: None,
        }
    }

    /// Overrides the default [`HttpLimits`] — [`crate::Server`] uses this to apply
    /// `Config`'s configured request-timeout/concurrency/body-size limits;
    /// callers that only want the defaults (most tests/examples) keep using
    /// [`Self::new`] unchanged.
    #[must_use]
    pub fn with_limits(mut self, limits: HttpLimits) -> Self {
        self.limits = limits;
        self
    }

    /// Gates every media output route behind `verifier` (issue #663 "shared
    /// output auth") — [`crate::Server`] uses this when
    /// [`crate::config::Config::output_auth`] is configured; callers that
    /// only want the default open behaviour (most tests/examples) keep using
    /// [`Self::new`] unchanged.
    #[must_use]
    pub fn with_output_auth(mut self, verifier: Arc<Verifier>) -> Self {
        self.output_auth = Some(verifier);
        self
    }
}

/// Build the axum router serving `state`'s streams plus the root operability
/// endpoints:
///
/// - For each stream, the shared resource route (`resource::router`) is
///   merged with every configured `Output`'s manifest routes
///   ([`Output::manifest_routes`]) — all sharing that stream's one
///   [`RouteHandle`] — into **one** router, wrapped in
///   `add_response_headers`, then `nest`ed under `/{stream}/` **once**
///   (merging first, rather than nesting each output separately, is what
///   avoids axum's duplicate-nest panic — see this module's docs). A request
///   for a stream name not present in `state.streams` matches no nest and
///   404s, same as an unknown filename within a known stream 404s inside the
///   merged router's own fallback.
/// - `GET /metrics`, `GET /healthz`, `GET /readyz` are mounted at the root
///   (never under `/{stream}/`) — see `metrics_handler`, `healthz`,
///   `readyz` (all crate-private handlers, below). `/metrics` sits behind
///   `output_auth_gate` when the app state carries an `output_auth`
///   verifier.
///
/// Every request — matched or not, root or per-stream — passes through, in
/// order (outermost to innermost): `track_http` (HTTP request/duration/byte
/// metrics; applied via `.layer`, which wraps the whole router including its
/// 404 fallback, unlike `.route_layer` which only wraps matched routes),
/// [`HttpLimits::max_request_body_bytes`] (rejects an oversized body by
/// `Content-Length` before it is read or a concurrency slot is spent),
/// [`HttpLimits::request_timeout`] (so the timeout clock only runs once a
/// request holds a concurrency slot) — see [`HttpLimits`] (issue #663 P5,
/// audit-concurrency #3).
///
/// [`HttpLimits::max_concurrent_requests`] is applied here, via
/// `limit::BudgetLimitLayer`, whose semaphores live behind `Arc`s and are
/// therefore shared by every per-endpoint clone (`Router::layer` clones a
/// layer once per route) — that is exactly why it can be a `Router::layer`
/// where [`tower::limit::ConcurrencyLimitLayer`] could not (it owns its
/// `Semaphore`, so each clone built a fresh one — audit run 7, W4). Applying
/// it here (rather than only at a serve boundary) means a library caller that
/// drives `router()` directly — a test, or an embedder's own server — gets
/// the same bound a `serve*` entry point does.
pub fn router(state: Arc<AppState>) -> Router {
    router_with_budget(state.clone(), budget_layer_for(state.limits))
}

/// [`router`] over a caller-owned concurrency budget. The admin registry
/// keeps one `limit::BudgetLimitLayer` for the process and passes a clone on
/// every rebuild, so the ordinary pool (and its in-flight permits) survives a
/// route add/remove; only the per-route blocking-reload pools are rebuilt.
/// Building a fresh layer per rebuild would give each router its own pool and
/// double the effective bound.
pub(crate) fn router_with_budget(state: Arc<AppState>, budget: limit::BudgetLimitLayer) -> Router {
    let limits = state.limits;
    let mut router = Router::new();
    for (name, (store, outputs)) in &state.streams {
        let mut stream_router = resource::router(store.clone());
        for output in outputs {
            stream_router = stream_router.merge(output.manifest_routes(store.clone()));
        }
        // Shared output auth (issue #663 "shared output auth") gates every
        // route in this stream's router — layered *inside*
        // `add_response_headers` (added next) so a `401` this gate produces
        // still gets the same CORS/`Cache-Control` headers as any other
        // response (a cross-origin browser client needs the CORS headers on
        // the `401` itself to see the status/`WWW-Authenticate` at all, not
        // just on a successful `200`). Never applied to the root ops
        // endpoints (`/metrics`/`/healthz`/`/readyz`, merged in below,
        // outside this per-stream loop) — see this module's docs.
        stream_router = stream_router.layer(middleware::from_fn_with_state(
            state.output_auth.clone(),
            output_auth_gate,
        ));
        // gzip layer (inner) runs first and may add `Vary: Accept-Encoding`;
        // `add_response_headers` (outer) appends `Vary: Origin` so neither
        // clobbers the other (see `add_response_headers`).
        stream_router =
            stream_router.layer(CompressionLayer::new().compress_when(compress_playlist_response));
        stream_router = stream_router.layer(middleware::from_fn(add_response_headers));
        router = router.nest(&format!("/{name}"), stream_router);
    }

    // Liveness/readiness stay open — an orchestrator's probe must answer even
    // while output auth is on. `/metrics` renders every route name and
    // counter, so it is behind the same `output_auth` gate as the media
    // routes when one is configured (audit 20 finding 64); with no
    // `output_auth` it stays open, exactly as before.
    let ops = Router::new()
        .route("/healthz", get(healthz))
        .route("/readyz", get(readyz));
    let metrics = Router::new().route("/metrics", get(metrics_handler)).layer(
        middleware::from_fn_with_state(state.output_auth.clone(), output_auth_gate),
    );
    let root = ops.merge(metrics).with_state(state.clone());

    router
        .merge(root)
        .layer(TimeoutLayer::with_status_code(
            StatusCode::REQUEST_TIMEOUT,
            limits.request_timeout,
        ))
        .layer(RequestBodyLimitLayer::new(limits.max_request_body_bytes))
        .layer(middleware::from_fn_with_state(state.clone(), track_http))
        // The concurrency bound is outermost: it must see every request
        // including its own `503` (which `track_http` never observes, being
        // layered inside it), and it must be *outside* the timeout layer so
        // the queue wait is bounded by the limit's own timeout, not the
        // request timeout. `budget`'s ordinary pool is shared across every
        // rebuild; only the blocking-reload pools are re-keyed per route set.
        .layer(budget.with_routes(state.streams.keys().map(String::as_str)))
}

/// A real [`router`] over a one-stream (`cam1`) state with `ordinary`
/// concurrent ordinary-request permits and a `queue` wait — the harness
/// `multimux/src/seam_tests/limit_budgets.rs` drives to hold a permit in an unread response
/// body and prove the shared pool sheds a cross-route request.
#[cfg(all(test, feature = "whip", feature = "whep"))]
pub fn limit_budget_test_app(ordinary: usize, queue: Duration) -> Router {
    let store = Arc::new(RouteHandle::new(
        RouteConfig::default()
            .with_target_duration(HARNESS_TARGET_DURATION)
            .with_part_target(HARNESS_PART_TARGET)
            .with_window_segments(HARNESS_WINDOW_SEGMENTS),
    ));
    store.publish_new_program(crate::route::SPTS_PROGRAM_ID);
    store.set_init(
        crate::route::SPTS_PROGRAM_ID,
        vec![HARNESS_INIT_BYTE; HARNESS_INIT_LEN],
    );
    let mut streams = HashMap::new();
    streams.insert(
        "cam1".to_string(),
        (
            store,
            vec![Arc::new(crate::output::hls::HlsOutput::low_latency(
                crate::output::hls::DEFAULT_PLAYLIST_NAME,
            )) as Arc<dyn Output>],
        ),
    );
    let state = AppState::new(streams).with_limits(HttpLimits {
        max_concurrent_requests: ordinary,
        queue_timeout: queue,
        ..HttpLimits::default()
    });
    router(Arc::new(state))
}

/// The ONE construction path for the request budget. Every server entry point
/// (plain and admin-configured) and every router rebuild takes the layer from
/// here, so a new limit on `HttpLimits` cannot be applied to only one of them.
pub(crate) fn budget_layer_for(limits: HttpLimits) -> limit::BudgetLimitLayer {
    let layer = limit::BudgetLimitLayer::new(
        limits.max_concurrent_requests,
        limits.max_blocking_reloads_per_route,
        limits.queue_timeout,
    );
    match limits.max_concurrent_requests_per_ip {
        Some(share) => layer.with_max_per_peer(share),
        None => layer,
    }
}

/// The local address of the accepted connection, injected per connection by
/// the server (`serve_hyper_util`; a handler reachable only through an axum
/// `Router` has no stream to ask).
#[derive(Clone, Copy, Debug)]
pub struct LocalAddr(std::net::SocketAddr);

impl LocalAddr {
    /// Wrap the local address of an accepted connection.
    #[must_use]
    pub const fn new(address: std::net::SocketAddr) -> Self {
        Self(address)
    }

    /// The local address.
    #[must_use]
    pub const fn get(self) -> std::net::SocketAddr {
        self.0
    }
}

/// The exact 24-byte HTTP/2 connection preface. The origin's protocol sniff
/// reads at most this much before handing the stream to hyper-util.
/// Carriage return and line feed bytes of the HTTP/2 connection preface.
const CR: u8 = 13;
const LF: u8 = 10;

const fn h2_preface() -> [u8; 24] {
    let mut out = [0u8; 24];
    let head = b"PRI * HTTP/2.0";
    let mut index = 0;
    while index < head.len() {
        out[index] = head[index];
        index += 1;
    }
    out[index] = CR;
    index += 1;
    out[index] = LF;
    index += 1;
    out[index] = CR;
    index += 1;
    out[index] = LF;
    index += 1;
    out[index] = b'S';
    index += 1;
    out[index] = b'M';
    index += 1;
    out[index] = CR;
    index += 1;
    out[index] = LF;
    index += 1;
    out[index] = CR;
    index += 1;
    out[index] = LF;
    out
}

const H2_PREFACE: [u8; 24] = h2_preface();

/// How long a client may take to finish its request header before the
/// connection is closed (SP2.1). `axum::serve` sets none.
pub const HEADER_READ_TIMEOUT: Duration = Duration::from_secs(10);

/// Hard cap on concurrent live connections (accepted and being served). A
/// connection accepted past this cap is closed immediately, at `accept`,
/// rather than parked in the kernel backlog.
pub const MAX_CONNECTIONS: usize = 1024;

/// Hard cap on concurrent live connections from one peer IP, where an IPv6 peer
/// is its /64 prefix (one host can use every address in it). A single host
/// otherwise holds every [`MAX_CONNECTIONS`] slot (and every pool permit the
/// bodies they never read) and stops every route; a connection past this cap
/// is closed at `accept`, like the global one. The per-IP table is pruned as
/// connections close, so it is bounded by the IPs actually connected.
pub const MAX_CONNECTIONS_PER_IP: usize = 64;

/// HTTP/2 SETTINGS_MAX_CONCURRENT_STREAMS advertised to clients on every h2
/// connection (hyper's own default). Named constant rather than pulled from
/// `Config`: multimux has no per-stream h2 knob today.
pub const DEFAULT_H2_MAX_CONCURRENT_STREAMS: u32 = 200;

/// HTTP/2 keep-alive PING interval on every h2 connection.
pub const H2_KEEP_ALIVE_INTERVAL: Duration = Duration::from_secs(20);

/// HTTP/2 keep-alive PING acknowledgement timeout on every h2 connection.
pub const H2_KEEP_ALIVE_TIMEOUT: Duration = Duration::from_secs(20);

/// How long, once shutdown begins, an already-streaming connection is given
/// to finish before it is force-closed. Only applies to connections in
/// flight at shutdown; a long-lived media response is never truncated before
/// this bound, and never at all if it finishes inside it.
pub const DRAIN_DEADLINE: Duration = Duration::from_secs(30);

/// Back-off between `accept()` attempts after a transient error (EMFILE,
/// ECONNABORTED, ENFILE). An accept error must never end the listener. Shared
/// with the RTMP accept pump (`crate::source::rtmp::accept_pump`), which has
/// the same rule.
pub(crate) const ACCEPT_BACKOFF: Duration = Duration::from_millis(100);

/// Serve `app` on `listener` through hyper-util's auto builder with a Tokio
/// timer, [`HEADER_READ_TIMEOUT`], a [`MAX_CONNECTIONS`] connection cap
/// enforced at `accept`, and graceful shutdown on `token` that drains
/// in-flight responses up to [`DRAIN_DEADLINE`] before force-closing. There
/// is deliberately NO total per-connection deadline: the origin serves
/// long-lived responses (LL-HLS blocking reload, DVR catch-up, TS streams)
/// whose bodies a hard cap would truncate mid-stream.
///
/// HTTP/1 connections are served with half-close enabled: a client that shuts
/// down its write side once its request is sent must still receive the
/// response. Without it hyper reads the peer's FIN before the response is
/// written and drops the pending answer as an unexpected EOF, which loses the
/// status code of an accepted or refused upload.
///
/// `ConnectInfo<SocketAddr>` (read by `output_auth_gate`) is injected by
/// wrapping the router in `axum::Extension` per connection — the same
/// mechanism axum's own `IntoMakeServiceWithConnectInfo` uses, built here
/// because `axum::serve::IncomingStream` cannot be constructed outside axum
/// (private fields, axum 0.8.9 `serve/mod.rs:424`).
///
/// The origin's listeners are served through hyper-util's auto builder, so
/// one listener accepts both HTTP/1.1 and h2c prior-knowledge connections.
macro_rules! router_service_factory {
    ($app:expr) => {{
        let app = $app.clone();
        move |remote: std::net::SocketAddr, local: Option<std::net::SocketAddr>| {
            let app = app.clone();
            std::future::ready({
                use axum::extract::connect_info::ConnectInfo;
                use tower::Layer as _;
                axum::Extension(ConnectInfo(remote))
                    .layer(axum::Extension(local.map(LocalAddr::new)).layer(app))
            })
        }
    }};
}

/// Every timeout, cap and h2 setting one accepted connection is served with.
/// ONE builder in `serve_impl_with_task_gauge` consumes this, so the plain
/// listener, the admin media listener and the admin listener cannot diverge.
#[derive(Clone, Copy)]
pub(crate) struct ServeConfig {
    header_read: Duration,
    drain: Duration,
    max_connections: usize,
    max_per_ip: usize,
    h2_idle: Duration,
    idle_write: Duration,
    refusal_log_interval: Duration,
}

impl ServeConfig {
    /// Build the server's connection policy from the caller's HTTP limits.
    #[must_use]
    pub(crate) fn from_limits(limits: HttpLimits) -> Self {
        Self {
            header_read: HEADER_READ_TIMEOUT,
            drain: DRAIN_DEADLINE,
            max_connections: MAX_CONNECTIONS,
            max_per_ip: MAX_CONNECTIONS_PER_IP,
            h2_idle: limits.h2_idle_timeout,
            idle_write: limits.idle_write_timeout,
            refusal_log_interval: crate::defaults::DAMAGE_LOG_INTERVAL,
        }
    }
}

#[cfg(all(test, feature = "whip", feature = "whep"))]
impl ServeConfig {
    pub(crate) fn with_drain(mut self, drain: Duration) -> Self {
        self.drain = drain;
        self
    }

    pub(crate) fn idle_write(&self) -> Duration {
        self.idle_write
    }
}

impl Default for ServeConfig {
    fn default() -> Self {
        Self::from_limits(HttpLimits::default())
    }
}

pub(crate) async fn serve_hyper_util(
    listener: tokio::net::TcpListener,
    app: axum::Router,
    token: tokio_util::sync::CancellationToken,
) -> std::io::Result<()> {
    serve_hyper_util_with_config(listener, app, token, ServeConfig::default()).await
}

pub(crate) async fn serve_hyper_util_with_config(
    listener: tokio::net::TcpListener,
    app: axum::Router,
    token: tokio_util::sync::CancellationToken,
    config: ServeConfig,
) -> std::io::Result<()> {
    serve_impl_with_task_gauge(
        listener,
        token,
        config,
        None,
        None,
        |l: Arc<tokio::net::TcpListener>| Box::pin(async move { l.accept().await }),
        router_service_factory!(app),
    )
    .await
}

#[cfg(all(test, feature = "whip", feature = "whep"))]
pub(crate) struct ServeOptions {
    pub header_read: Duration,
    pub drain: Duration,
    pub max_connections: usize,
    pub max_per_ip: usize,
    pub live_tasks: Option<Arc<std::sync::atomic::AtomicUsize>>,
    pub h2_idle: Duration,
    pub idle_write: Duration,
    pub refusal_log_interval: Duration,
    pub sniff_peeks: Option<Arc<std::sync::atomic::AtomicUsize>>,
}

#[cfg(all(test, feature = "whip", feature = "whep"))]
impl ServeOptions {
    pub fn new(header_read: Duration, drain: Duration) -> Self {
        Self {
            header_read,
            drain,
            max_connections: MAX_CONNECTIONS,
            max_per_ip: MAX_CONNECTIONS_PER_IP,
            live_tasks: None,
            h2_idle: DEFAULT_H2_IDLE_TIMEOUT,
            idle_write: DEFAULT_IDLE_WRITE_TIMEOUT,
            refusal_log_interval: crate::defaults::DAMAGE_LOG_INTERVAL,
            sniff_peeks: None,
        }
    }
}

#[cfg(all(test, feature = "whip", feature = "whep"))]
type AcceptFuture = std::pin::Pin<
    Box<
        dyn std::future::Future<
                Output = std::io::Result<(tokio::net::TcpStream, std::net::SocketAddr)>,
            > + Send,
    >,
>;

#[cfg(all(test, feature = "whip", feature = "whep"))]
pub(crate) fn default_accept_source() -> impl Fn(Arc<tokio::net::TcpListener>) -> AcceptFuture {
    |listener: Arc<tokio::net::TcpListener>| Box::pin(async move { listener.accept().await })
}

/// The test seam for every `serve_hyper_util` variant: explicit timeouts,
/// connection caps, a live-task gauge and an injectable accept source.
#[cfg(all(test, feature = "whip", feature = "whep"))]
pub(crate) async fn serve_hyper_util_with<A, Fut>(
    listener: tokio::net::TcpListener,
    app: axum::Router,
    token: tokio_util::sync::CancellationToken,
    opts: ServeOptions,
    accept_source: A,
) -> std::io::Result<()>
where
    A: Fn(Arc<tokio::net::TcpListener>) -> Fut + Send + Sync + 'static,
    Fut: std::future::Future<Output = std::io::Result<(tokio::net::TcpStream, std::net::SocketAddr)>>
        + Send
        + 'static,
{
    let config = ServeConfig {
        header_read: opts.header_read,
        drain: opts.drain,
        max_connections: opts.max_connections,
        max_per_ip: opts.max_per_ip,
        h2_idle: opts.h2_idle,
        idle_write: opts.idle_write,
        refusal_log_interval: opts.refusal_log_interval,
    };
    serve_impl_with_task_gauge(
        listener,
        token,
        config,
        opts.live_tasks,
        opts.sniff_peeks.clone(),
        accept_source,
        router_service_factory!(app),
    )
    .await
}

/// Drop a peer's entry once it holds no permit: the per-IP table is bounded by
/// the addresses connected right now, not every address ever seen.
fn retain_connected_peers<K: Eq + std::hash::Hash>(
    table: &mut std::collections::HashMap<K, Arc<tokio::sync::Semaphore>>,
    max_connections_per_ip: usize,
) {
    table.retain(|_, sem| sem.available_permits() < max_connections_per_ip);
}

/// The one accept/drain loop: the gauge is
/// incremented when a connection task is spawned and decremented when it
/// finishes, so a test can assert the finished-task set is reaped (bounded)
/// rather than accumulating one entry per connection.
async fn serve_impl_with_task_gauge<A, Fut, Make, MakeFut, S>(
    listener: tokio::net::TcpListener,
    token: tokio_util::sync::CancellationToken,
    config: ServeConfig,
    live_tasks: Option<Arc<std::sync::atomic::AtomicUsize>>,
    sniff_peeks: Option<Arc<std::sync::atomic::AtomicUsize>>,
    accept_source: A,
    make_service: Make,
) -> std::io::Result<()>
where
    A: Fn(Arc<tokio::net::TcpListener>) -> Fut + Send + Sync + 'static,
    Fut: std::future::Future<Output = std::io::Result<(tokio::net::TcpStream, std::net::SocketAddr)>>
        + Send
        + 'static,
    Make: Fn(std::net::SocketAddr, Option<std::net::SocketAddr>) -> MakeFut + Send + Sync + 'static,
    MakeFut: std::future::Future<Output = S> + Send + 'static,
    S: tower::Service<
            hyper::Request<hyper::body::Incoming>,
            Response = axum::response::Response,
            Error = std::convert::Infallible,
        > + Clone
        + Send
        + 'static,
    S::Future: Send + 'static,
{
    let header_read = config.header_read;
    let drain = config.drain;
    let max_connections = config.max_connections;
    let max_connections_per_ip = config.max_per_ip;
    let h2_idle = config.h2_idle;
    let idle_write = config.idle_write;
    let connection_token = token.clone();
    use std::net::SocketAddr;
    use std::sync::Arc;

    use hyper_util::rt::{TokioIo, TokioTimer};
    use hyper_util::service::TowerToHyperService;

    let listener = Arc::new(listener);
    let make_service = Arc::new(make_service);
    let conns = Arc::new(tokio::sync::Semaphore::new(max_connections));
    let per_ip_conns = parking_lot::Mutex::new(std::collections::HashMap::<
        limit::PeerKey,
        Arc<tokio::sync::Semaphore>,
    >::new());
    let mut tasks = tokio::task::JoinSet::new();
    let refusals = Arc::new(parking_lot::Mutex::new(refusal_log::RefusalLog::default()));
    let mut refusal_summary = tokio::time::interval(config.refusal_log_interval);

    loop {
        // Reap finished connection tasks continuously (never `join_next` only
        // after the loop exits): a long-running listener would otherwise retain
        // one finished entry per connection ever accepted. The gauge (when
        // present) decrements by the number reaped so it reflects the LIVE
        // (unreaped) set exactly.
        if let Some(gauge) = &live_tasks {
            let mut reaped = 0usize;
            while tasks.try_join_next().is_some() {
                reaped += 1;
            }
            gauge.fetch_sub(reaped, std::sync::atomic::Ordering::Relaxed);
        } else {
            while tasks.try_join_next().is_some() {}
        }
        // A peer's entry is dropped once it holds no permit, so the table is
        // bounded by the IPs connected right now, not every IP ever seen.
        retain_connected_peers(&mut per_ip_conns.lock(), max_connections_per_ip);

        let accepted = tokio::select! {
            () = token.cancelled() => break,
            _ = refusal_summary.tick() => {
                refusals.lock().summarise();
                continue;
            }
            accepted = accept_source(Arc::clone(&listener)) => accepted,
        };
        let (stream, remote_addr) = match accepted {
            Ok(ok) => ok,
            Err(e) => {
                tracing::warn!(error = %e, "origin: accept error; backing off and continuing");
                // Back off (bounded) so a transient EMFILE/ENFILE storm does
                // not spin; the listener itself is never torn down.
                tokio::select! {
                    () = token.cancelled() => break,
                    () = tokio::time::sleep(ACCEPT_BACKOFF) => {}
                }
                continue;
            }
        };

        // Enforce the connection cap AT accept: a connection past the cap is
        // closed here (dropped), not left unaccepted in the kernel backlog.
        let permit = match conns.clone().try_acquire_owned() {
            Ok(p) => p,
            Err(_) => {
                refusals
                    .lock()
                    .note(refusal_log::Refusal::ConnectionCap, remote_addr.ip());
                drop(stream);
                continue;
            }
        };

        // The same rule per peer: one host cannot take every slot. The
        // semaphore lives in the table (and the permit in the connection
        // task), so it is released exactly when that connection closes.
        let ip_permit = {
            let mut table = per_ip_conns.lock();
            let sem = Arc::clone(
                table
                    .entry(limit::PeerKey::from(remote_addr))
                    .or_insert_with(|| {
                        Arc::new(tokio::sync::Semaphore::new(max_connections_per_ip))
                    }),
            );
            match sem.try_acquire_owned() {
                Ok(p) => p,
                Err(_) => {
                    refusals
                        .lock()
                        .note(refusal_log::Refusal::PeerCap, remote_addr.ip());
                    drop(stream);
                    continue;
                }
            }
        };

        let make_service = Arc::clone(&make_service);
        if let Some(gauge) = &live_tasks {
            gauge.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        }
        let sniff_peeks = sniff_peeks.clone();
        let refusals = Arc::clone(&refusals);
        let closing_token = connection_token.clone();
        tasks.spawn(async move {
            let _permit = permit;
            let _ip_permit = ip_permit;
            let local_addr = stream.local_addr().ok();
            let svc = make_service(remote_addr as SocketAddr, local_addr).await;
            let mut builder =
                hyper_util::server::conn::auto::Builder::new(hyper_util::rt::TokioExecutor::new());
            builder
                .http1()
                .timer(TokioTimer::new())
                .header_read_timeout(Some(header_read))
                .keep_alive(true)
                .half_close(true);
            builder
                .http2()
                .timer(TokioTimer::new())
                .max_concurrent_streams(Some(DEFAULT_H2_MAX_CONCURRENT_STREAMS))
                .keep_alive_interval(Some(H2_KEEP_ALIVE_INTERVAL))
                .keep_alive_timeout(H2_KEEP_ALIVE_TIMEOUT);
            // The auto builder's protocol sniff waits for the whole h2
            // preface and starts its HTTP/1 header timer only after picking a
            // protocol. A peer that sends a prefix and stops would otherwise
            // hold a connection slot forever, so bound the WHOLE sniff, not
            // just the first byte. `peek` does not consume bytes, so the
            // socket stays readable: back off between peeks instead of
            // spinning on a readiness that never changes.
            let sniff = tokio::time::timeout(header_read, async {
                loop {
                    if let Some(counter) = &sniff_peeks {
                        counter.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    }
                    let mut prefix = [0u8; H2_PREFACE.len()];
                    let read = stream.peek(&mut prefix).await?;
                    if read == 0 {
                        return Ok::<bool, std::io::Error>(false);
                    }
                    let compared = read.min(H2_PREFACE.len());
                    if prefix[..compared] != H2_PREFACE[..compared] {
                        return Ok(false);
                    }
                    if compared == H2_PREFACE.len() {
                        return Ok(true);
                    }
                    tokio::time::sleep(H2_SNIFF_POLL_INTERVAL).await;
                }
            })
            .await;
            let is_h2 = match sniff {
                Ok(Ok(value)) => value,
                Ok(Err(e)) => {
                    tracing::debug!(error = %e, "origin: protocol sniff failed");
                    refusals
                        .lock()
                        .note(refusal_log::Refusal::SniffFailed, remote_addr.ip());
                    return;
                }
                Err(_) => return,
            };
            let shutdown = limit::ConnectionShutdown::new();
            let stalled = shutdown.clone();
            let activity = Arc::new(std::sync::atomic::AtomicIsize::new(0));
            let svc = limit::WithConnectionShutdown::new(
                svc,
                shutdown,
                Arc::clone(&activity),
                idle_write,
            );
            write_stall::report_progress_early(&stream);
            let io = TokioIo::new(write_stall::StallGuard::new(stream, idle_write));
            let mut conn = Box::pin(builder.serve_connection(io, TowerToHyperService::new(svc)));
            let closing = closing_token;
            // A stalled h2 stream cancels the connection (resetting the stream
            // and dropping its pinned body), also while it drains. Shutdown
            // and h2 idleness instead call `graceful_shutdown`, which sends
            // GOAWAY and drains in-flight streams rather than cutting them.
            let serve = async {
                loop {
                    let idle = tokio::time::sleep(h2_idle);
                    tokio::select! {
                        () = closing.cancelled() => break,
                        result = conn.as_mut() => { let _ = result; return; }
                        // Idle means ZERO open streams at the end of the
                        // interval, not merely no new request: a long download
                        // must survive.
                        () = idle, if is_h2 => {
                            if activity.load(std::sync::atomic::Ordering::Acquire) == 0 {
                                break;
                            }
                        }
                    }
                }
                conn.as_mut().graceful_shutdown();
                // The h2 GOAWAY handshake waits for a PING answer, which a
                // peer that reads nothing never sends.
                loop {
                    tokio::select! {
                        result = conn.as_mut() => { let _ = result; return; }
                        () = tokio::time::sleep(idle_write), if is_h2 => {
                            if activity.load(std::sync::atomic::Ordering::Acquire) == 0 {
                                return;
                            }
                        }
                    }
                }
            };
            tokio::select! {
                () = stalled.cancelled() => {}
                () = serve => {}
            }
        });
    }

    // Stop accepting (loop exited). Every connection task watches `token`
    // and has already begun its graceful shutdown; drain them up to the
    // drain deadline, then force-close any straggler still open past it.
    let drained =
        tokio::time::timeout(drain, async { while tasks.join_next().await.is_some() {} }).await;
    if drained.is_err() {
        tracing::warn!("origin: draining connections past the deadline; force-closing");
        tasks.abort_all();
        while tasks.join_next().await.is_some() {}
    }
    drop(conns);
    Ok(())
}

/// The admin media listener's per-connection service factory, served through
/// the same accept loop as the media router. It shares the connection caps,
/// half-close handling and graceful drain with every other listener.
pub(crate) async fn serve_hyper_util_service<S, F, Fut>(
    listener: tokio::net::TcpListener,
    build: F,
    token: tokio_util::sync::CancellationToken,
    config: ServeConfig,
) -> std::io::Result<()>
where
    F: Fn(std::net::SocketAddr) -> Fut + Send + Sync + 'static,
    Fut: std::future::Future<Output = S> + Send + 'static,
    S: tower::Service<
            hyper::Request<hyper::body::Incoming>,
            Response = axum::response::Response,
            Error = std::convert::Infallible,
        > + Clone
        + Send
        + 'static,
    S::Future: Send + 'static,
{
    let build = Arc::new(build);
    serve_impl_with_task_gauge(
        listener,
        token,
        config,
        None,
        None,
        |l: Arc<tokio::net::TcpListener>| Box::pin(async move { l.accept().await }),
        move |remote, _local| build(remote),
    )
    .await
}

#[cfg(all(test, feature = "whip", feature = "whep"))]
pub(crate) async fn serve_hyper_util_service_with<S, F, Fut>(
    listener: tokio::net::TcpListener,
    build: F,
    token: tokio_util::sync::CancellationToken,
    opts: ServeOptions,
) -> std::io::Result<()>
where
    F: Fn(std::net::SocketAddr) -> Fut + Send + Sync + 'static,
    Fut: std::future::Future<Output = S> + Send + 'static,
    S: tower::Service<
            hyper::Request<hyper::body::Incoming>,
            Response = axum::response::Response,
            Error = std::convert::Infallible,
        > + Clone
        + Send
        + 'static,
    S::Future: Send + 'static,
{
    let build = Arc::new(build);
    let config = ServeConfig {
        header_read: opts.header_read,
        drain: opts.drain,
        max_connections: opts.max_connections,
        max_per_ip: opts.max_per_ip,
        h2_idle: opts.h2_idle,
        idle_write: opts.idle_write,
        refusal_log_interval: opts.refusal_log_interval,
    };
    serve_impl_with_task_gauge(
        listener,
        token,
        config,
        opts.live_tasks,
        opts.sniff_peeks.clone(),
        |l: Arc<tokio::net::TcpListener>| Box::pin(async move { l.accept().await }),
        move |remote, _local| build(remote),
    )
    .await
}

/// Middleware gating every route in the router it wraps (see [`router`], the
/// only caller — applied to the per-stream nests, never the root ops
/// endpoints) behind the app state's `output_auth` (issue #663 "shared output auth"):
/// a no-op pass-through when it is `None`.
///
/// `OPTIONS` (CORS preflight) requests always bypass the check: a browser's
/// preflight for a cross-origin request carrying a custom `Authorization`
/// header is itself sent *without* one (RFC 9110/Fetch — preflight never
/// includes the credentials of the request it precedes), so gating it would
/// make the preflight fail and the browser would never send the real,
/// authenticated request at all. [`resource::cors_preflight`]/each `Output`'s
/// own `OPTIONS` handler still runs, so the preflight's CORS response is
/// unaffected.
pub(crate) async fn output_auth_gate(
    State(verifier): State<Option<Arc<Verifier>>>,
    req: Request,
    next: Next,
) -> Response {
    let refusal = verifier
        .as_deref()
        .and_then(|verifier| check_output_auth(verifier, &req));
    match refusal {
        None => next.run(req).await,
        Some(resp) => resp,
    }
}

/// The output-auth decision: `None` when `req` is authorized or is an
/// `OPTIONS` preflight (which never carries the request's credentials),
/// otherwise the refusal. Used by [`output_auth_gate`] and the DASH-IF
/// handlers.
pub(crate) fn check_output_auth(verifier: &Verifier, req: &Request) -> Option<Response> {
    if req.method() == Method::OPTIONS {
        return None;
    }
    verify_request(verifier, req)
}

/// `None` when `verifier` accepts `req`, otherwise the `400` or `401` (with
/// its challenge) to answer with. Shared by the output gate and the admin
/// gate.
///
/// Builds a [`broadcast_auth::RequestContext`] carrying every request header
/// (not just `Authorization`) plus the transport peer address (from
/// [`ConnectInfo`], present when [`crate::Server`] wires the router through
/// `into_make_service_with_connect_info` — `None` in a test harness that
/// `oneshot`s the router directly), so a `Forwarded`-scheme verifier
/// (`crate::config::OutputAuthSpec::Forwarded`) can read `X-Forwarded-User`/
/// `X-Forwarded-For` the same way Basic/Digest/Bearer read `Authorization` —
/// all through the one [`Verifier::verify`] call, keeping every scheme's
/// logic inside `broadcast-auth` rather than duplicated here.
pub(crate) fn verify_request(verifier: &Verifier, req: &Request) -> Option<Response> {
    let method = req.method().as_str().to_string();
    // Use the pre-`nest`-rewrite URI (`OriginalUri`, e.g. `/cam1/master.m3u8`)
    // for the Digest `uri` check, not `req.uri()` (which — inside a nested
    // stream router — has had the `/cam1` prefix already stripped down to
    // `/master.m3u8` by the time this middleware runs): a real client's
    // Digest `Authorization` header is computed against the full request
    // target it actually sent, so verifying against anything else would
    // reject every legitimate Digest request.
    let uri = req
        .extensions()
        .get::<axum::extract::OriginalUri>()
        .map(|o| o.0.clone())
        .unwrap_or_else(|| req.uri().clone());
    let uri = uri
        .path_and_query()
        .map(|pq| pq.as_str().to_string())
        .unwrap_or_else(|| uri.path().to_string());
    let headers: Vec<(&str, &str)> = req
        .headers()
        .iter()
        .map(|(name, value)| (name.as_str(), value.to_str().unwrap_or_default()))
        .collect();
    let peer_addr = req
        .extensions()
        .get::<axum::extract::ConnectInfo<std::net::SocketAddr>>()
        .map(|ci| ci.0);
    let mut ctx = broadcast_auth::RequestContext::new(&method, &uri).with_headers(&headers);
    if let Some(peer_addr) = peer_addr {
        ctx = ctx.with_peer_addr(peer_addr);
    }
    // Observability only (see `Verifier::forwarded_for`'s docs): surfaces
    // the proxy-forwarded client IP for a `Forwarded`-scheme verifier, no
    // trust decision is made here or in `broadcast-auth` from this value.
    if let Some(forwarded_for) = verifier.forwarded_for(&ctx) {
        tracing::debug!(%forwarded_for, "output-auth: forwarded-for header");
    }
    match verifier.verify(&ctx) {
        AuthResult::Ok => None,
        AuthResult::BadRequest => Some(StatusCode::BAD_REQUEST.into_response()),
        AuthResult::Unauthorized => {
            let mut resp = StatusCode::UNAUTHORIZED.into_response();
            // `challenge_for` (not `challenge`): an expired nonce must be
            // answered with its own fresh nonce carrying `stale=true` (RFC
            // 7616 §3.3), which only `challenge_for` can tell from any other
            // Unauthorized cause — it re-inspects the caller's own `ctx`, the
            // same request `verify` just rejected.
            if let Ok(value) = HeaderValue::from_str(&verifier.challenge_for(&ctx)) {
                resp.headers_mut().insert(header::WWW_AUTHENTICATE, value);
            }
            Some(resp)
        }
        // `AuthResult` is `#[non_exhaustive]` (broadcast-auth may add finer-
        // grained outcomes later, e.g. a rate-limited variant) — default-deny
        // any variant this middleware doesn't yet know how to treat as
        // authenticated, rather than silently letting an unrecognized
        // outcome through.
        _ => Some(StatusCode::UNAUTHORIZED.into_response()),
    }
}
/// Predicate for [`CompressionLayer`]: compress only HLS playlists (and
/// DASH MPDs), never media segments/init/parts or anything else.
fn compress_playlist_response(
    _status: axum::http::StatusCode,
    _version: axum::http::Version,
    headers: &axum::http::HeaderMap,
    _extensions: &axum::http::Extensions,
) -> bool {
    let content_type = headers
        .get(axum::http::header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .unwrap_or("");
    let media_type = content_type
        .split(';')
        .next()
        .unwrap_or(content_type)
        .trim()
        .to_ascii_lowercase();
    media_type == crate::http::PLAYLIST_CONTENT_TYPE || media_type == "application/dash+xml"
}

/// Router-wide middleware (mounted via `.layer` on each stream's *merged*
/// router in [`router`], so it wraps every route this stream serves —
/// manifests, resources, and the `:file` catch-all's 404 fallback alike):
/// adds `Access-Control-Allow-*` (permissive CORS — LL-HLS/DASH players are
/// commonly browsers on a different origin than the API, e.g. hls.js/dash.js)
/// and a `Cache-Control` appropriate to the resource kind — `no-cache` for a
/// manifest (`.m3u8`/`.mpd`; must always be re-fetched for liveness),
/// `max-age=31536000, immutable` for init/segment/part byte ranges (a
/// produced segment/part never changes) — to every response this router
/// serves. Applied once at the origin level (not per-`Output`) precisely
/// because it must cover the shared resource route too, which no single
/// `Output` owns.
async fn add_response_headers(req: Request, next: Next) -> Response {
    use headers::HeaderMapExt as _;

    let path = req.uri().path().to_string();
    let mut resp = next.run(req).await;
    let cache_control = cache_control_for(&path, resp.status());
    let headers = resp.headers_mut();
    headers.typed_insert(headers::AccessControlAllowOrigin::ANY);
    headers.typed_insert(
        [Method::GET, Method::HEAD, Method::OPTIONS]
            .into_iter()
            .collect::<headers::AccessControlAllowMethods>(),
    );
    // An explicit header list, not `*`: the Fetch spec's `*` wildcard never
    // covers `Authorization`, so a browser player sending Basic or Bearer
    // output auth cross-origin fails the preflight (audit run 7, W18). `Range`
    // covers byte-range fetches; `Content-Type` a preflight for a body.
    //
    // No `Access-Control-Allow-Credentials`: it is meaningless (and the Fetch
    // spec forbids it) with the `*` origin wildcard this origin sends, and
    // these are not credentialed requests — the browser sends the auth header
    // explicitly, not as an ambient cookie.
    headers.typed_insert(
        [header::AUTHORIZATION, header::RANGE, header::CONTENT_TYPE]
            .into_iter()
            .collect::<headers::AccessControlAllowHeaders>(),
    );
    // Let a browser read the response metadata a media client needs
    // (byte-range and cache validators), which CORS otherwise hides.
    headers.typed_insert(
        [
            header::CONTENT_LENGTH,
            header::CONTENT_RANGE,
            header::DATE,
            header::ETAG,
        ]
        .into_iter()
        .collect::<headers::AccessControlExposeHeaders>(),
    );
    // The `Access-Control-Allow-Origin: *` value does not vary by request, but
    // `Vary` is still set so a shared cache never serves a response whose CORS
    // headers were computed for a different `Origin`.
    // Append, not insert: the response may already carry a `Vary` (e.g. from a
    // compression layer), and `insert` would drop it.
    headers.append(header::VARY, HeaderValue::from_static("Origin"));
    headers.typed_insert(cache_control);
    resp
}

/// The `Cache-Control` for a response to `path` with `status`, as a typed
/// [`headers::CacheControl`].
///
/// | resource | success | otherwise |
/// |---|---|---|
/// | manifest / playlist (`.m3u8`, `.mpd`) | `no-cache` | `no-cache` |
/// | instance-named init/segment/part (`init-{t}-{instance}-{gen}.mp4`, `seg-{t}-{instance}-{msn}.*`, `part-{t}-{instance}-{msn}.{i}.*`) | `max-age=31536000, immutable` | `no-cache` |
/// | token-less `seg-{t}-{msn}.*`, `part-{t}-{msn}.{i}.*` (DASH/Smooth templates cannot carry the token), `catchup/seg-*` (archive *or* live tail) | `max-age=10` | `no-cache` |
/// | `track-{t}-{name}`, one track of the resource `{name}` | as `{name}` | `no-cache` |
/// | bare `init-{t}.mp4` (the *current* init) and anything else | `no-cache` | `no-cache` |
///
/// `immutable` only where the name carries the origin's instance token
/// (`hls_runtime::server::HlsOrigin::instance`), which differs for every
/// origin built — across reconnects and process restarts — so a name never
/// maps to other bytes (audit r09-C2, issue #1030). Where uniqueness cannot be
/// guaranteed the response gets a finite `max-age` without `immutable`. Every
/// non-success response (a `404` for a part that does not exist *yet*, `401`,
/// `503`) is `no-cache`: a year-long `immutable` on a transient error let a
/// CDN keep serving it after the resource appeared.
fn cache_control_for(path: &str, status: StatusCode) -> headers::CacheControl {
    let file = path.rsplit('/').next().unwrap_or(path);
    let manifest = file.ends_with(".m3u8") || file.ends_with(".mpd") || !status.is_success();
    let kind = if manifest {
        MediaName::Other
    } else {
        media_name_kind(path)
    };
    match kind {
        MediaName::InstanceNamed => headers::CacheControl::new()
            .with_immutable()
            .with_max_age(IMMUTABLE_MAX_AGE),
        MediaName::TokenLess => headers::CacheControl::new().with_max_age(TOKENLESS_MAX_AGE),
        MediaName::Other => headers::CacheControl::new().with_no_cache(),
    }
}

enum MediaName {
    InstanceNamed,
    TokenLess,
    Other,
}

/// Classify a media resource path through `hls_runtime`'s resource grammar:
/// a name with the origin's instance token is immutable, a token-less segment
/// or part (and anything under `catchup/`'s own `seg-` names) is short-lived.
fn media_name_kind(path: &str) -> MediaName {
    let file = path.rsplit('/').next().unwrap_or(path);
    let (_, file) = track::split_name(file);
    match hls_runtime::server::ResourceFile::parse_any_container(file) {
        Some(resource) if resource.instance_named() => MediaName::InstanceNamed,
        Some(hls_runtime::server::ResourceFile::Init(_)) | None => {
            if file.starts_with(hls_runtime::server::SEGMENT_PREFIX) && path.contains("/catchup/") {
                MediaName::TokenLess
            } else {
                MediaName::Other
            }
        }
        Some(_) => MediaName::TokenLess,
    }
}

/// `Cache-Control` for manifests (`master.m3u8`/`media.m3u8`/`manifest.mpd`):
/// they must always be re-fetched for liveness, never served stale from a
/// cache.
#[cfg(all(test, feature = "whip", feature = "whep"))]
const CACHE_CONTROL_MANIFEST: &str = "no-cache";

/// `Cache-Control` for instance-named init/segment/part byte ranges: the name
/// carries the origin's instance token, so it maps to one origin's bytes for
/// ever (see [`cache_control_for`]).
#[cfg(all(test, feature = "whip", feature = "whep"))]
const CACHE_CONTROL_IMMUTABLE: &str = "immutable, max-age=31536000";

/// `Cache-Control` for media whose name cannot be proven unique to its bytes
/// (see [`cache_control_for`]'s table): a short, finite `max-age`.
#[cfg(all(test, feature = "whip", feature = "whep"))]
const CACHE_CONTROL_SHORT: &str = "max-age=10";

/// `GET /metrics` — the process's current Prometheus text-exposition
/// snapshot: every metric recorded anywhere in the process via the `metrics`
/// crate's macros (ingest health/reconnects, segment/part production,
/// blocking-request concurrency, HTTP request volume/latency/bytes — see
/// [`crate::prometheus`]).
async fn metrics_handler(State(state): State<Arc<AppState>>) -> Response {
    let body = state.metrics_handle.render();
    ([(header::CONTENT_TYPE, "text/plain; version=0.0.4")], body).into_response()
}

/// `GET /healthz` — liveness: `200 OK` whenever the process is up and
/// answering HTTP requests at all, regardless of any route's ingest state.
/// A process manager restarts the origin if this ever stops responding.
async fn healthz() -> StatusCode {
    StatusCode::OK
}

/// `GET /readyz` — readiness: `200 OK` once **at least one** configured
/// route's [`HealthState`](crate::route::HealthState) is serving (`Live`, or `Ended` with its media retained), `503 Service Unavailable` otherwise
/// (including before any route has ever connected, and if every route is
/// currently down). Chosen policy: an origin serving several streams has
/// *something* playable to offer as soon as any one of them is live, so a
/// load balancer should start sending it traffic — per-route health for
/// routing/alerting decisions on a *specific* stream is exposed separately
/// via the [`crate::prometheus::ROUTE_UP`] gauge, not this endpoint. An
/// origin configured with zero routes is never ready. A route that is served
/// and not fully recorded ([`RouteHandle::recording_error`]) counts like any other, and
/// so does one with a WHEP output whose address cannot be bound; the body says
/// how many there are.
async fn readyz(State(state): State<Arc<AppState>>) -> Response {
    let any_live = state
        .streams
        .values()
        .any(|(store, _)| store.health().is_serving());
    let status = if any_live {
        StatusCode::OK
    } else {
        StatusCode::SERVICE_UNAVAILABLE
    };
    let mut note = String::new();
    for (what, is) in [
        (
            "not fully recorded: DVR archive unreadable",
            RouteHandle::has_unreadable_archive as fn(&RouteHandle) -> bool,
        ),
        (
            "not fully recorded: DVR recorder cannot be created",
            RouteHandle::has_uncreatable_recorder,
        ),
        (
            "with an output that cannot listen",
            RouteHandle::has_deaf_output,
        ),
    ] {
        let affected = state
            .streams
            .values()
            .filter(|(store, _)| is(store))
            .count();
        if affected > 0 {
            note.push_str(&format!(
                "{affected} of {} routes {what}\n",
                state.streams.len()
            ));
        }
    }
    (status, note).into_response()
}

/// Classify a request path into `(route, path-kind)` labels for the HTTP
/// metrics [`track_http`] records, keeping cardinality bounded: `route` is
/// either a name present in `state.streams` or the fixed token `"unknown"`
/// (never an arbitrary/attacker-controlled path segment), and the returned
/// path-kind is one of a small fixed set — never a raw filename/URI.
fn classify_path(state: &AppState, path: &str) -> (String, &'static str) {
    match path {
        "/metrics" => return ("-".to_string(), "metrics"),
        "/healthz" | "/readyz" => return ("-".to_string(), "health"),
        _ => {}
    }
    let mut segments = path.trim_start_matches('/').splitn(SPLIT_ONCE, '/');
    let first = segments.next().unwrap_or("");
    let rest = segments.next().unwrap_or("");
    let route = if state.streams.contains_key(first) {
        first.to_string()
    } else {
        "unknown".to_string()
    };
    let kind = if rest.ends_with("master.m3u8")
        || rest.ends_with("media.m3u8")
        || rest.ends_with("iframe.m3u8")
    {
        "playlist"
    } else {
        hls_runtime::server::ResourceFile::parse_any_container(track::split_name(rest).1)
            .map_or("other", |resource| resource.kind().name())
    };
    (route, kind)
}

/// Global HTTP middleware (mounted via `.layer` in [`router`]): records
/// [`crate::prometheus::HTTP_REQUESTS_TOTAL`],
/// [`crate::prometheus::HTTP_REQUEST_DURATION_SECONDS`], and
/// [`crate::prometheus::BYTES_SERVED_TOTAL`] for *every* request the origin
/// serves — root endpoints and per-stream routes alike, matched or 404.
///
/// The response body is **never buffered** (audit r07-C10, issue #1083): the
/// byte count is taken from the frames as they pass through, and recorded
/// when the body ends or is dropped (a client that disconnects mid-stream
/// still counts the bytes it was sent). Collecting it first would hold an
/// in-progress LL-DASH segment (`stream_in_progress_segment`) back until it
/// had fully closed and defeat chunked low-latency delivery (#721).
///
/// A body with a known exact length but no `Content-Length` header gets one
/// here: re-wrapping the body as a stream hides its size from hyper, which
/// would otherwise switch every such response to chunked transfer coding.
async fn track_http(State(state): State<Arc<AppState>>, req: Request, next: Next) -> Response {
    let path = req.uri().path().to_string();
    let start = std::time::Instant::now();
    let resp = next.run(req).await;
    let elapsed = start.elapsed();

    let (route, kind) = classify_path(&state, &path);
    let status = resp.status().as_u16().to_string();

    metrics::counter!(
        crate::prometheus::HTTP_REQUESTS_TOTAL,
        "route" => route.clone(),
        "path" => kind,
        "status" => status,
    )
    .increment(1);
    metrics::histogram!(
        crate::prometheus::HTTP_REQUEST_DURATION_SECONDS,
        "route" => route.clone(),
        "path" => kind,
    )
    .record(elapsed.as_secs_f64());

    let mut counter = BytesServedGuard {
        route,
        kind,
        bytes: 0,
    };
    // A method call, not a field assignment: closures capture disjoint
    // fields, so `counter.bytes += ..` would move a copy of the integer and
    // leave the guard (and its `Drop`) behind in this function.
    restream_body(resp, move |data| counter.add(data.len()))
}

/// Re-wrap `resp`'s body as a pass-through stream, calling `on_chunk` for each
/// data chunk as it goes by — never collecting the body, so a streaming
/// response keeps streaming. `on_chunk` (and anything it owns, e.g. a
/// concurrency permit or a metrics guard) is dropped when the body ends or
/// is abandoned.
///
/// A body with a known exact length but no `Content-Length` header gets one:
/// the stream wrapper hides the size from hyper, which would otherwise answer
/// every such response with chunked transfer coding.
pub(crate) fn restream_body(
    resp: Response,
    mut on_chunk: impl FnMut(&axum::body::Bytes) + Send + 'static,
) -> Response {
    use axum::body::HttpBody;
    use futures_util::StreamExt;

    let (mut parts, body) = resp.into_parts();
    if let Some(exact) = body.size_hint().exact()
        && !parts.headers.contains_key(header::CONTENT_LENGTH)
    {
        parts
            .headers
            .insert(header::CONTENT_LENGTH, HeaderValue::from(exact));
    }
    let stream = body.into_data_stream().map(move |chunk| {
        if let Ok(data) = &chunk {
            on_chunk(data);
        }
        chunk
    });
    Response::from_parts(parts, Body::from_stream(stream))
}

/// Records [`crate::prometheus::BYTES_SERVED_TOTAL`] when dropped — i.e. when
/// the response body has been fully sent, or abandoned mid-stream.
struct BytesServedGuard {
    route: String,
    kind: &'static str,
    bytes: u64,
}

impl BytesServedGuard {
    fn add(&mut self, len: usize) {
        self.bytes = self
            .bytes
            .saturating_add(u64::try_from(len).unwrap_or(u64::MAX));
    }
}

impl Drop for BytesServedGuard {
    fn drop(&mut self) {
        metrics::counter!(
            crate::prometheus::BYTES_SERVED_TOTAL,
            "route" => std::mem::take(&mut self.route),
            "path" => self.kind,
        )
        .increment(self.bytes);
    }
}

/// Which [`transmux::Container`] `route` must be served as (issue
/// #887): [`transmux::Container::MpegTs`] if
/// [`crate::config::Route::outputs`] names [`crate::output::OutputKind::TsHls`],
/// else [`transmux::Container::Fmp4`]. `ts_hls` is mutually
/// exclusive with `llhls`/`dash`/`ll_dash` on the same route
/// (`crate::config::Route::validate_standalone`, enforced before this ever
/// runs), so this check is always unambiguous. Shared by
/// [`crate::Server`]'s own per-route loop and
/// [`admin::RouteRegistry::spawn_route`] — the runtime `POST /admin/routes`/
/// reload path — so a `ts_hls` route added or reloaded at runtime gets
/// exactly the same container a route configured at startup does.
pub(crate) fn route_container(route: &crate::config::Route) -> transmux::Container {
    if route
        .outputs
        .iter()
        .any(|k| matches!(k, crate::output::OutputKind::TsHls))
    {
        transmux::Container::MpegTs
    } else {
        transmux::Container::Fmp4
    }
}

/// Build the [`Output`]s a route's [`crate::config::Route::outputs`] names,
/// resolving any [`crate::output::OutputKind::Custom`] entry via `registry`
/// (issue #663 external scheme plugin registry) and every built-in kind via
/// [`crate::output::OutputKind::build_with_playlist_name`] — the fallible
/// counterpart [`crate::Server`] uses in place of a bare
/// `build_with_playlist_name` call (which would panic on `Custom`; see that
/// method's docs).
fn build_output(
    kind: &crate::output::OutputKind,
    playlist_name: &str,
    registry: &SchemeRegistry,
) -> crate::Result<Arc<dyn Output>> {
    match kind {
        crate::output::OutputKind::Custom { type_tag, params } => {
            let factory =
                registry
                    .output(type_tag)
                    .ok_or_else(|| crate::MultimuxError::UnknownScheme {
                        kind: "output",
                        tag: type_tag.clone(),
                    })?;
            factory(&OutputCtx {
                params: params.clone(),
                playlist_name,
            })
        }
        builtin => builtin.build_with_playlist_name(playlist_name),
    }
}

/// Resolves `spec` into a real [`Verifier`] — `Custom` via `registry`'s
/// `auth` factory ([`crate::registry::SchemeRegistry::auth`]), every
/// built-in scheme via [`crate::config::OutputAuthSpec::build_verifier`].
/// Shared by the shared-output-auth verifier ([`crate::Server`]) and
/// the mandatory admin-auth verifier ([`admin::serve_with_admin`], issue
/// #749) — one resolution path, so the two can never drift.
fn resolve_verifier(
    spec: &crate::config::OutputAuthSpec,
    realm: &str,
    registry: &SchemeRegistry,
) -> crate::Result<broadcast_auth::Verifier> {
    match spec {
        crate::config::OutputAuthSpec::Custom { type_tag, params } => {
            let factory =
                registry
                    .auth(type_tag)
                    .ok_or_else(|| crate::MultimuxError::UnknownScheme {
                        kind: "auth",
                        tag: type_tag.clone(),
                    })?;
            factory(&AuthCtx {
                params: params.clone(),
                realm,
            })
        }
        builtin => builtin.build_verifier(realm),
    }
}

/// The one way to construct and drive a `multimux` origin: config, registry, and an optional file for admin reload.
pub mod serve_request;

pub use serve_request::ServeRequest;
pub use serve_request::Server;

/// Pre-bound listeners for the pre-bound serve path (SP7.1): a caller binds
/// `127.0.0.1:0`, reads the live address, and passes the listener in, so no
/// test reserves a port and then races to re-bind it.
pub(crate) struct PreboundListeners {
    /// The media (shared-router) listener.
    pub media: tokio::net::TcpListener,
    /// The admin-API listener, when `config.admin` is set.
    pub admin: Option<tokio::net::TcpListener>,
}

pub(crate) fn route_handle_for(
    route: &crate::config::Route,
    config: &crate::config::Config,
    archives: crate::dvr::ArchiveStart,
) -> Arc<RouteHandle> {
    let route_config = RouteConfig::default()
        .with_target_duration(config.target_duration)
        .with_part_target(config.part_target)
        .with_window_segments(config.window_segments)
        .with_container(route_container(route))
        .with_ts_cut_policy(route.ts_hls_cut.into())
        .with_ts_idr_fallback(route.ts_hls_idr_fallback)
        .with_program_date_time(config.program_date_time)
        .with_hold_cold_playlist(config.hold_cold_playlist)
        .with_max_concurrent_warms(config.max_concurrent_warms_per_route)
        .with_blocking_wait(config.blocking_wait)
        .with_damage_log_interval(config.damage_log_interval)
        .with_declared_bandwidth_bps(route.declared_bandwidth_bps)
        .with_audio_renditions(route.audio_renditions.clone())
        .with_closed_caption_overrides(route.closed_caption_overrides.clone())
        .with_audio_rendition_sources(route.audio_rendition_sources.clone())
        .with_audio_profiles(route.audio_profiles.clone())
        .with_subtitles(route.subtitles);
    Arc::new(
        RouteHandle::new(route_config)
            .with_name(route.name.clone())
            .with_input_kind(admin::input_kind_name(&route.input))
            .with_live_multiplex(route.input.is_live_multiplex())
            .with_source_secrets(route.input.secrets())
            .with_dvr(route.dvr.clone())
            .with_archive_start(archives),
    )
}

async fn route_startup(
    config: &crate::config::Config,
    registry: &SchemeRegistry,
    cancel: &tokio_util::sync::CancellationToken,
) -> crate::Result<(
    HashMap<String, StreamRoute>,
    Vec<Arc<RouteHandle>>,
    Vec<(String, tokio::task::JoinHandle<()>)>,
    Option<Arc<Verifier>>,
)> {
    crate::prometheus::install();
    let mut streams = HashMap::new();
    let mut supervisor_handles = Vec::new();
    let mut stores = Vec::new();

    // Resolved once, ahead of the per-route loop, so `spawn_whep_outputs`
    // gates viewers with the same `Verifier` `AppState::output_auth` holds
    // (issue r07-C11) — previously this was only built after every route's
    // WHEP listener had already been spawned unauthenticated.
    let output_auth: Option<Arc<Verifier>> = config
        .output_auth
        .as_ref()
        .map(|spec| resolve_verifier(spec, OUTPUT_AUTH_REALM, registry))
        .transpose()?
        .map(Arc::new);

    for route in &config.routes {
        // Segment numbers must stay above what the DVR archive already holds
        // (a previous process's), or the archive and any HTTP cache would
        // see numbers reused for different media (audit r07-C5, #1083).
        let archives = admin::archives_of(route).await?;
        let store = route_handle_for(route, config, archives);
        let outputs: Vec<Arc<dyn Output>> = route
            .outputs
            .iter()
            .filter(|k| !k.is_push() && !k.is_whep())
            .map(|k| build_output(k, &config.playlist_name, registry))
            .collect::<crate::Result<Vec<_>>>()?;
        streams.insert(route.name.clone(), (store.clone(), outputs));
        stores.push(Arc::clone(&store));

        let (push_handles, _statuses) = spawn_push_outputs(route, Arc::clone(&store), cancel)?;
        for h in push_handles {
            supervisor_handles.push((route.name.clone(), h));
        }
        let whep_handles = spawn_whep_outputs(
            route,
            Arc::clone(&store),
            cancel,
            output_auth.clone(),
            config,
        );
        for h in whep_handles {
            supervisor_handles.push((route.name.clone(), h));
        }

        let name = route.name.clone();
        let handle = spawn_ingest(route, store, config, registry, cancel.clone())?;
        supervisor_handles.push((name, handle));
    }

    Ok((streams, stores, supervisor_handles, output_auth))
}

async fn serve_with_registry_impl(
    config: crate::config::Config,
    registry: SchemeRegistry,
    config_path: Option<PathBuf>,
    prebound: Option<PreboundListeners>,
) -> crate::Result<()> {
    config.validate()?;

    if config.admin.is_some() {
        return admin::serve_with_admin(config, registry, config_path, prebound).await;
    }
    let prebound_media = prebound.map(|p| p.media);

    tracing::info!(
        bind = %config.bind,
        routes = config.routes.len(),
        "multimux origin starting"
    );

    let cancel = tokio_util::sync::CancellationToken::new();
    let (streams, stores, supervisor_handles, output_auth) =
        route_startup(&config, &registry, &cancel).await?;

    let mut app_state = AppState::new(streams).with_limits(HttpLimits::from(&config));
    if let Some(verifier) = output_auth {
        app_state = app_state.with_output_auth(verifier);
    }
    let state = Arc::new(app_state);
    let listener = match prebound_media {
        Some(listener) => listener,
        None => tokio::net::TcpListener::bind(config.bind.as_str()).await?,
    };
    // The shutdown watcher races the server but is not part of it: firing
    // `cancel` makes `serve_hyper_util` stop accepting AND drain its in-flight
    // connections (up to `DRAIN_DEADLINE`) before it returns.
    let serve_cancel = cancel.clone();
    let shutdown_cancel = cancel.clone();
    let shutdown_future = async move {
        shutdown_signal().await;
        tracing::info!("shutdown signal received, draining");
        shutdown_cancel.cancel();
    };
    // The server runs on `serve_hyper_util` (SP2.1), which injects the
    // `ConnectInfo<SocketAddr>` extension `output_auth_gate` reads for
    // `RequestContext::peer_addr` (issue #663 extensibility wave part 1) —
    // without it, `peer_addr` would always be `None`, same as it is in tests
    // that `oneshot` the router directly.
    //
    // The concurrency bound is applied inside `router()` itself (audit run
    // 7, W4/B), so it is present whether this entry point or a library
    // caller's own server drives it.
    let shutdown_task = tokio::spawn(shutdown_future);
    let serve_config = ServeConfig::from_limits(state.limits);
    let serve_result =
        serve_hyper_util_with_config(listener, router(state.clone()), serve_cancel, serve_config)
            .await;
    shutdown_task.abort();

    // axum has stopped accepting connections and drained in-flight requests
    // by the time `.await` above returns (whether that's because shutdown
    // fired, or because the accept loop itself errored out) — join every
    // route's supervisor task in orderly fashion, aborting any stragglers
    // rather than leaving them running detached past `serve`'s return.
    for (name, handle) in supervisor_handles {
        join_supervisor(handle, &name).await;
    }

    for store in stores {
        store.finish_dvr().await;
    }

    serve_result?;
    Ok(())
}

/// Builds and spawns the ingest task for one configured route — pulled out of
/// [`crate::Server`]'s per-route loop (issue #805 task 2) so the
/// per-`InputSpec` wiring is callable, and individually testable, without
/// spinning up the whole HTTP server (see this module's own tests for the
/// `media_plane`-ported input kinds).
///
/// Every built-in variant drives [`supervisor::supervise_driver`] with the
/// matching `crate::source::*::run_*` entry point;
use crate::defaults::EGRESS_REBIND_GRACE;

/// Run an egress (`run`) against the route's current `Trunk` and keep it
/// bound to the route's *current* one (audit r07-C4, issue #1083).
///
/// A source reconnect builds a fresh `Trunk` and publishes it over the old
/// program; an egress that subscribed to the first `Trunk` and never looked
/// again drains a dead ring forever, silently. Here the egress is cancelled
/// (via a child of `cancel`, so a route shutdown still stops it) as soon as
/// the route's first program is bound to a different `Trunk`, given
/// [`EGRESS_REBIND_GRACE`] to finish, and started again over the new one.
/// Returns when `cancel` fires, or when an egress run ends by itself
/// (permanently failed) — exactly as before.
async fn follow_trunk<F, Fut>(
    store: Arc<RouteHandle>,
    cancel: tokio_util::sync::CancellationToken,
    run: F,
) where
    F: Fn(Arc<media_plane::trunk::Trunk>, tokio_util::sync::CancellationToken) -> Fut,
    Fut: std::future::Future<Output = ()>,
{
    let mut trunk = tokio::select! {
        trunk = store.await_first_trunk() => trunk,
        () = cancel.cancelled() => return,
    };
    loop {
        let child = cancel.child_token();
        let mut task = std::pin::pin!(run(Arc::clone(&trunk), child.clone()));
        tokio::select! {
            () = &mut task => return,
            () = cancel.cancelled() => {
                let _ = tokio::time::timeout(EGRESS_REBIND_GRACE, &mut task).await;
                return;
            }
            next = store.await_trunk_change(&trunk) => {
                tracing::info!("source Trunk replaced — rebinding egress to the new one");
                child.cancel();
                let _ = tokio::time::timeout(EGRESS_REBIND_GRACE, &mut task).await;
                trunk = next;
            }
        }
    }
}

/// Spawn one [`crate::push::drive_push`] task per push output on `route`,
/// each awaiting the route's first `Trunk` (via
/// [`RouteHandle::await_first_trunk`]) before subscribing. Returns a
/// `JoinHandle` per push output; empty vec when `route` has no push outputs.
/// The tasks of a route's push outputs and the status each one keeps.
type SpawnedPushOutputs = (
    Vec<tokio::task::JoinHandle<()>>,
    Vec<Arc<crate::push::status::PushOutputStatus>>,
);

fn spawn_push_outputs(
    route: &crate::config::Route,
    store: Arc<RouteHandle>,
    cancel: &tokio_util::sync::CancellationToken,
) -> crate::Result<SpawnedPushOutputs> {
    let mut statuses = Vec::new();
    match spawn_push_outputs_into(route, store, cancel, &mut statuses) {
        Ok(handles) => Ok((handles, statuses)),
        Err(error) => {
            for status in &statuses {
                status.retire();
            }
            Err(error)
        }
    }
}

fn spawn_push_outputs_into(
    route: &crate::config::Route,
    store: Arc<RouteHandle>,
    cancel: &tokio_util::sync::CancellationToken,
    statuses: &mut Vec<Arc<crate::push::status::PushOutputStatus>>,
) -> crate::Result<Vec<tokio::task::JoinHandle<()>>> {
    let mut handles = Vec::new();
    for (index, kind) in route.outputs.iter().enumerate() {
        let mut new_status = || {
            let status =
                crate::push::status::PushOutputStatus::new(&route.name, kind.name(), index);
            statuses.push(Arc::clone(&status));
            status
        };
        match kind {
            crate::output::OutputKind::SrtPush {
                url,
                format: _,
                reconnect,
                socket,
                encryption,
            } => {
                let encryption = encryption.clone();
                let udp = socket
                    .to_srt_options(crate::error::ConfigField::RoutesOutputsRecvBufferBytes)?;
                let url = url.clone();
                let reconnect = reconnect
                    .clone()
                    .unwrap_or_else(crate::config::default_push_reconnect);
                let status = new_status();
                handles.push(spawn_following(&store, cancel, move |trunk, cancel| {
                    let status = Arc::clone(&status);
                    let (url, reconnect, udp) = (url.clone(), reconnect.clone(), udp.clone());
                    let encryption = encryption.clone();
                    async move {
                        tracing::info!(url = %crate::redact::redact_destination(&url), "SRT push output starting");
                        let config = crate::push::SrtTransportConfig::default()
                            .with_udp(udp)
                            .with_encryption(encryption);
                        crate::push::drive_push_reporting::<crate::push::SrtTransport>(
                            trunk, url, config, reconnect, cancel, status,
                        )
                        .await;
                    }
                }));
            }
            crate::output::OutputKind::RtmpPush {
                url,
                format: _,
                reconnect,
                tls,
            } => {
                let tls = tls.clone();
                let url = url.clone();
                let reconnect = reconnect
                    .clone()
                    .unwrap_or_else(crate::config::default_push_reconnect);
                let status = new_status();
                handles.push(spawn_following(&store, cancel, move |trunk, cancel| {
                    let status = Arc::clone(&status);
                    let (url, reconnect) = (url.clone(), reconnect.clone());
                    let tls = tls.clone();
                    async move {
                        tracing::info!(url = %crate::redact::redact_destination(&url), "RTMP push output starting");
                        let default_app = "live".to_string();
                        let default_key = String::new();
                        let target = match rtmp_runtime::target::RtmpTarget::parse_or_default(
                            &url,
                            &default_app,
                            &default_key,
                        ) {
                            Ok(target) => target,
                            Err(err) => {
                                tracing::error!(
                                    url = %crate::redact::redact_destination(&url),
                                    error = %err,
                                    "RTMP push output skipped: URL cannot be parsed"
                                );
                                return;
                            }
                        };
                        let config = crate::push::RtmpTransportConfig::new(
                            target,
                            crate::source::default_timeouts(),
                        )
                        .with_tls(tls);
                        crate::push::drive_push_reporting::<crate::push::RtmpTransport>(
                            trunk, url, config, reconnect, cancel, status,
                        )
                        .await;
                    }
                }));
            }
            crate::output::OutputKind::RtspPush {
                url,
                format: _,
                reconnect,
                pacer,
                tls,
            } => {
                let tls = tls.clone();
                let url = url.clone();
                let reconnect = reconnect
                    .clone()
                    .unwrap_or_else(crate::config::default_push_reconnect);
                let pacer = match pacer {
                    Some(spec) => spec.resolve()?,
                    None => crate::push::PacerSpec::live_edge(),
                };
                let status = new_status();
                handles.push(spawn_following(&store, cancel, move |trunk, cancel| {
                    let status = Arc::clone(&status);
                    let (url, reconnect, pacer) = (url.clone(), reconnect.clone(), pacer.clone());
                    let tls = tls.clone();
                    async move {
                        tracing::info!(url = %crate::redact::redact_destination(&url), "RTSP push output starting");
                        let config = crate::push::RtspTransportConfig::default()
                            .with_pacer(pacer)
                            .with_tls(tls);
                        crate::push::drive_push_reporting::<crate::push::RtspTransport>(
                            trunk, url, config, reconnect, cancel, status,
                        )
                        .await;
                    }
                }));
            }
            crate::output::OutputKind::UdpPush {
                url,
                format: _,
                reconnect,
                socket,
                datagram_packets,
                pacer,
            } => {
                let datagram_packets =
                    datagram_packets.unwrap_or(crate::defaults::PUSH_DATAGRAM_PACKETS);
                let udp = crate::config::push_udp_options(
                    socket,
                    socket.send_ttl.or(Some(crate::defaults::PUSH_SEND_TTL)),
                    socket.send_interface.as_deref(),
                )?;
                let pacer = match pacer {
                    Some(spec) => spec.resolve()?,
                    None => crate::push::PacerSpec::live_edge(),
                };
                let url = url.clone();
                let reconnect = reconnect
                    .clone()
                    .unwrap_or_else(crate::config::default_push_reconnect);
                let status = new_status();
                handles.push(spawn_following(&store, cancel, move |trunk, cancel| {
                    let status = Arc::clone(&status);
                    let (url, reconnect) = (url.clone(), reconnect.clone());
                    let (udp, pacer) = (udp.clone(), pacer.clone());
                    async move {
                        tracing::info!(url = %crate::redact::redact_destination(&url), "UDP/RTP push output starting");
                        let config = crate::push::UdpTransportConfig::default()
                            .with_udp(udp)
                            .with_datagram_packets(datagram_packets)
                            .with_pacer(pacer);
                        crate::push::drive_push_reporting::<crate::push::UdpTransport>(
                            trunk, url, config, reconnect, cancel, status,
                        )
                        .await;
                    }
                }));
            }
            crate::output::OutputKind::DashifCmafPush(spec) => {
                let spec = spec.clone();
                let target = store.target_duration();
                let status = new_status();
                handles.push(spawn_following(&store, cancel, move |trunk, cancel| {
                    let spec = spec.clone();
                    let status = Arc::clone(&status);
                    async move {
                        crate::push::cmaf::run_cmaf_push(
                            &spec,
                            trunk,
                            target,
                            crate::config::default_push_reconnect(),
                            cancel,
                            &status,
                        )
                        .await;
                    }
                }));
            }
            crate::output::OutputKind::DashifPush(spec) => {
                let spec = spec.clone();
                let store_push = Arc::clone(&store);
                let status = new_status();
                handles.push(spawn_following(&store, cancel, move |trunk, cancel| {
                    let store = Arc::clone(&store_push);
                    let spec = spec.clone();
                    let status = Arc::clone(&status);
                    async move {
                        let route = store.name().to_string();
                        let interval = store.damage_log_interval();
                        let init = move || store.init_bytes(crate::route::SPTS_PROGRAM_ID);
                        crate::push::dashif::run_dashif_push(
                            &spec,
                            trunk,
                            init,
                            crate::config::default_push_reconnect(),
                            cancel,
                            crate::push::dashif::DamageLogging {
                                route: &route,
                                interval,
                                status: Some(&status),
                            },
                        )
                        .await;
                    }
                }));
            }
            _ => {}
        }
    }
    Ok(handles)
}

/// Spawn [`follow_trunk`] for `run` on the runtime.
fn spawn_following<F, Fut>(
    store: &Arc<RouteHandle>,
    cancel: &tokio_util::sync::CancellationToken,
    run: F,
) -> tokio::task::JoinHandle<()>
where
    F: Fn(Arc<media_plane::trunk::Trunk>, tokio_util::sync::CancellationToken) -> Fut
        + Send
        + 'static,
    Fut: std::future::Future<Output = ()> + Send + 'static,
{
    tokio::spawn(follow_trunk(Arc::clone(store), cancel.clone(), run))
}

/// Spawn one `crate::output::whep::run_whep` task per `OutputKind::Whep`
/// output on `route` (issue #743) — the egress-side mirror of
/// [`spawn_ingest`]'s WHIP handling: unlike [`spawn_push_outputs`]'s
/// dial-out-to-a-fixed-URL outputs, WHEP *accepts* inbound viewer
/// connections, so it gets its own listen socket rather than a
/// `crate::push::drive_push` task. Each awaits the route's first `Trunk`
/// (via [`RouteHandle::await_first_trunk`]) before serving, exactly like
/// [`spawn_push_outputs`]. Returns a `JoinHandle` per `whep` output; empty
/// vec when `route` has none — including unconditionally whenever the
/// `whep` Cargo feature is off, in which case `OutputKind::Whep` does not
/// exist and this function's body is a no-op by construction (not just an
/// empty loop) — see the two `#[cfg]` bodies below.
#[cfg(feature = "whep")]
fn spawn_whep_outputs(
    route: &crate::config::Route,
    store: Arc<RouteHandle>,
    cancel: &tokio_util::sync::CancellationToken,
    output_auth: Option<Arc<Verifier>>,
    config: &crate::config::Config,
) -> Vec<tokio::task::JoinHandle<()>> {
    let mut handles = Vec::new();
    for kind in &route.outputs {
        if let crate::output::OutputKind::Whep { listen } = kind {
            // A `test-hooks` caller may have bound this exact listen address
            // itself and handed the live listener in (`Config::prebound`), so
            // the route consumes it rather than racing reserve-then-rebind.
            let route_cfg = Arc::new(
                match config.prebound_tcp(listen) {
                    Some(listener) => crate::output::whep::WhepRoute::with_listener(
                        "whep",
                        listener,
                        crate::output::whep::DEFAULT_WHEP_MAX_SESSIONS,
                    ),
                    None => crate::output::whep::WhepRoute::new(listen.clone()),
                }
                .with_media_sockets_per_ip(config.whep_media_sockets_per_ip)
                .with_signalling_limits(config.signalling_limits())
                .with_reconnect(crate::source::ReconnectPacing {
                    first_wait: config.reconnect_first_wait,
                    max_wait: config.reconnect_max_wait,
                    growth: config.reconnect_growth,
                    healthy: config.healthy_connection,
                }),
            );
            let output_auth = output_auth.clone();
            let health = Arc::clone(&store);
            handles.push(spawn_following(&store, cancel, move |trunk, cancel| {
                let (route_cfg, output_auth) = (Arc::clone(&route_cfg), output_auth.clone());
                let store = Arc::clone(&health);
                async move {
                    let listen = route_cfg.listen();
                    tracing::info!(%listen, "WHEP egress starting");
                    crate::output::whep::run_whep_with_tracker(
                        &route_cfg,
                        trunk,
                        cancel,
                        output_auth,
                        tokio_util::task::TaskTracker::new(),
                        &|error| store.report_whep_listener(listen, error),
                    )
                    .await;
                    store.whep_listener_ended(listen);
                }
            }));
        }
    }
    handles
}

/// The `whep`-feature-off stub: see the feature-gated overload's own doc.
#[cfg(not(feature = "whep"))]
fn spawn_whep_outputs(
    route: &crate::config::Route,
    store: Arc<RouteHandle>,
    cancel: &tokio_util::sync::CancellationToken,
    output_auth: Option<Arc<Verifier>>,
    config: &crate::config::Config,
) -> Vec<tokio::task::JoinHandle<()>> {
    let _ = (route, store, cancel, output_auth, config);
    Vec::new()
}

/// [`crate::config::InputSpec::Custom`] resolves its `type_tag` through
/// `registry` and calls the registered [`crate::registry::InputFactory`] instead,
/// which builds and spawns the equivalent `supervise_driver`-wrapped loop
/// itself — see [`crate::Server`]'s own doc for the full picture.
fn spawn_ingest(
    route: &crate::config::Route,
    store: Arc<RouteHandle>,
    config: &crate::config::Config,
    registry: &SchemeRegistry,
    cancel: tokio_util::sync::CancellationToken,
) -> crate::Result<tokio::task::JoinHandle<()>> {
    let name = route.name.clone();
    let timeouts = crate::source::ingest_timeouts(config);
    let max_pes_unit_bytes = config.max_ingest_pes_unit_bytes;
    let damaged_units = config.damaged_units;
    let limits = config.pull_limits();
    let ctx = IngestSpawn {
        name: name.clone(),
        store,
        cancel,
        window_segments: config.window_segments,
        timeouts,
        damage_policy: route.damage_policy.policy(),
        damaged_units,
        healthy_connection: config.healthy_connection,
        reconnect: crate::source::ReconnectPacing {
            first_wait: config.reconnect_first_wait,
            max_wait: config.reconnect_max_wait,
            growth: config.reconnect_growth,
            healthy: config.healthy_connection,
        },
    };

    Ok(match &route.input {
        crate::config::InputSpec::Rtsp {
            url,
            auth,
            rtsp_version,
            tls,
        } => {
            let route_cfg = pull_route::<crate::source::rtsp::RtspKind>(
                name,
                url,
                max_pes_unit_bytes,
                auth,
                &ctx,
                limits,
            )
            .with_tls(tls.clone())
            .with_rtsp_version(*rtsp_version);
            spawn_pull(route_cfg, ctx)
        }
        crate::config::InputSpec::Rtp {
            addr,
            sdp,
            multicast_group,
            socket,
        } => {
            let bind = crate::source::udp::bind_options(
                addr,
                multicast_group.as_deref(),
                &socket.to_bind_options()?,
            )?;
            let route_cfg = match config.prebound_udp(addr) {
                Some(socket) => {
                    crate::source::rtp_udp::RtpUdpRoute::with_socket(name, sdp.clone(), socket)
                }
                None => crate::source::rtp_udp::RtpUdpRoute::new(name, addr.clone(), sdp.clone()),
            }
            .with_socket_options(bind)
            .with_timeouts(timeouts)
            .with_live_event_queue_bytes(limits.live_event_queue_bytes);
            spawn_supervised(
                route_cfg,
                ctx,
                |cfg, trunk_config, handshake, handle, cancel| async move {
                    Err(crate::source::rtp_udp::run_rtp_udp(
                        &cfg,
                        trunk_config,
                        handshake,
                        &handle,
                        cancel,
                    )
                    .await)
                },
            )
        }
        crate::config::InputSpec::TsUdp {
            addr,
            multicast_group,
            socket,
        } => {
            let bind = crate::source::udp::bind_options(
                addr,
                multicast_group.as_deref(),
                &socket.to_bind_options()?,
            )?;
            // A `test-hooks` caller may have bound this exact `addr` itself and
            // handed the live socket in (`Config::prebound`), so the route
            // consumes it rather than racing reserve-then-rebind. A configured
            // `multicast_group` cannot be joined on a caller-bound socket, so
            // its join stays on the route's options: `bind` then rejects the
            // contradiction instead of silently dropping the group.
            let route_cfg = match config.prebound_udp(addr) {
                Some(socket) => crate::source::ts_udp::TsUdpRoute::with_socket(name, socket)
                    .with_socket_options(bind)
                    .with_timeouts(timeouts)
                    .with_max_pes_unit_bytes(max_pes_unit_bytes)
                    .with_damaged_units(damaged_units)
                    .with_live_event_queue_bytes(limits.live_event_queue_bytes),
                None => crate::source::ts_udp::TsUdpRoute::new(name, addr.clone())
                    .with_socket_options(bind)
                    .with_timeouts(timeouts)
                    .with_max_pes_unit_bytes(max_pes_unit_bytes)
                    .with_damaged_units(damaged_units)
                    .with_live_event_queue_bytes(limits.live_event_queue_bytes),
            };
            spawn_supervised(
                route_cfg,
                ctx,
                |cfg, trunk_config, handshake, handle, cancel| async move {
                    Err(crate::source::ts_udp::run_ts_udp(
                        &cfg,
                        trunk_config,
                        handshake,
                        &handle,
                        cancel,
                    )
                    .await)
                },
            )
        }
        crate::config::InputSpec::TsHttp { url, auth } => {
            let route_cfg = pull_route::<crate::source::ts_http::TsHttpKind>(
                name,
                url,
                max_pes_unit_bytes,
                auth,
                &ctx,
                limits,
            );
            spawn_pull(route_cfg, ctx)
        }
        crate::config::InputSpec::Srt {
            listen,
            remote,
            stream_id,
            latency,
            socket,
            encryption,
        } => {
            // `config.validate()` (called at the top of the serve path)
            // already enforced exactly one of `listen`/`remote` is `Some`.
            let is_listener = listen.is_some();
            if is_listener && !encryption.is_on() {
                tracing::warn!(
                    route = %name,
                    "SRT ingest listener is running with no passphrase/auth of any kind — \
                     any caller that can reach this port may publish"
                );
            }
            let srt_route = match (listen, remote) {
                (Some(l), None) => {
                    crate::source::srt::SrtRoute::new_listener(name.clone(), l.clone())
                }
                (None, Some(r)) => {
                    crate::source::srt::SrtRoute::new_caller(name.clone(), r.clone())
                }
                _ => unreachable!("config.validate() enforces exactly one of Srt listen/remote"),
            }
            .with_stream_id(stream_id.clone())
            .with_latency(*latency)
            .with_encryption(encryption.clone())
            .with_udp_options(
                socket.to_srt_options(crate::error::ConfigField::RoutesInputRecvBufferBytes)?,
            )
            .with_timeouts(timeouts)
            .with_max_pes_unit_bytes(max_pes_unit_bytes)
            .with_damaged_units(damaged_units)
            .with_live_event_queue_bytes(limits.live_event_queue_bytes);
            spawn_supervised(
                srt_route,
                ctx,
                move |cfg, trunk_config, handshake, handle, cancel| async move {
                    if is_listener {
                        crate::source::srt::run_srt_listener_once(
                            &cfg,
                            trunk_config,
                            handshake,
                            &handle,
                            cancel,
                        )
                        .await
                    } else {
                        crate::source::srt::run_srt_caller(
                            &cfg,
                            trunk_config,
                            handshake,
                            &handle,
                            cancel,
                        )
                        .await
                    }
                },
            )
        }
        crate::config::InputSpec::HlsPull { url, auth } => {
            let route_cfg = pull_route::<crate::source::hls_pull::HlsPullKind>(
                name,
                url,
                max_pes_unit_bytes,
                auth,
                &ctx,
                limits,
            );
            spawn_pull(route_cfg, ctx)
        }
        crate::config::InputSpec::DashPull {
            url,
            auth,
            allow_cross_origin,
        } => {
            let route_cfg = pull_route::<crate::source::dash_pull::DashPullKind>(
                name,
                url,
                max_pes_unit_bytes,
                auth,
                &ctx,
                limits,
            )
            .with_cross_origin_urls(*allow_cross_origin);
            spawn_pull(route_cfg, ctx)
        }
        crate::config::InputSpec::SmoothPull { url, auth } => {
            let route_cfg = pull_route::<crate::source::smooth_pull::SmoothPullKind>(
                name,
                url,
                max_pes_unit_bytes,
                auth,
                &ctx,
                limits,
            );
            spawn_pull(route_cfg, ctx)
        }
        crate::config::InputSpec::Rtmp {
            listen,
            app,
            stream_key,
        } => {
            if stream_key.is_none() {
                // See `InputSpec::Rtmp`'s own doc: with no `stream_key`, this
                // listener authenticates nobody.
                tracing::warn!(
                    route = %name,
                    "RTMP ingest listener is running with no stream_key configured — \
                     any publisher that can reach this port may publish"
                );
            }
            let route_cfg = match config.prebound_tcp(listen) {
                Some(listener) => crate::source::rtmp::RtmpRoute::with_listener(name, listener),
                None => crate::source::rtmp::RtmpRoute::new(name, listen.clone()),
            }
            .with_app(app.clone())
            .with_stream_key(stream_key.clone())
            .with_timeouts(timeouts);
            spawn_supervised(
                route_cfg,
                ctx,
                |cfg, trunk_config, handshake, handle, _cancel| async move {
                    Err(crate::source::rtmp::run_rtmp(&cfg, trunk_config, handshake, &handle).await)
                },
            )
        }
        #[cfg(feature = "whip")]
        crate::config::InputSpec::Whip { listen } => {
            // See `InputSpec::Whip`'s own doc: this cut has no auth knob at
            // all, so every WHIP ingest listener is unconditionally open.
            tracing::warn!(
                route = %name,
                "WHIP ingest listener is running with no authentication of any kind — \
                 any publisher that can reach this endpoint may publish"
            );
            let route_cfg = match config.prebound_tcp(listen) {
                Some(listener) => crate::source::whip::WhipRoute::with_listener(
                    name,
                    listener,
                    crate::source::whip::DEFAULT_WHIP_MAX_SESSIONS,
                )
                .with_timeouts(timeouts),
                None => crate::source::whip::WhipRoute::new(name, listen.clone())
                    .with_timeouts(timeouts),
            }
            .with_signalling_limits(config.signalling_limits())
            .with_segment_target(config.target_duration);
            spawn_supervised(
                route_cfg,
                ctx,
                |cfg, trunk_config, handshake, handle, _cancel| async move {
                    Err(crate::source::whip::run_whip(&cfg, trunk_config, handshake, &handle).await)
                },
            )
        }
        crate::config::InputSpec::DashifIngest {
            listen,
            publishing_point,
            auth,
            max_object_bytes,
            body_timeout_secs,
        } => {
            let ingest_auth = auth
                .as_ref()
                .map(|spec| resolve_verifier(spec, "multimux-ingest", registry).map(Arc::new))
                .transpose()?;
            if ingest_auth.is_none() {
                tracing::warn!(
                    route = %name,
                    "DASH-IF ingest listener is running with no authentication of any kind — \
                     any publisher that can reach this endpoint may publish"
                );
            } else {
                tracing::info!(
                    route = %name,
                    "DASH-IF ingest listener is running with authentication enabled"
                );
            }
            let route_cfg = match config.prebound_tcp(listen) {
                Some(listener) => crate::source::dashif_ingest::DashifIngestRoute::with_listener(
                    name,
                    listener,
                    publishing_point.clone(),
                )
                .with_timeouts(timeouts)
                .with_auth(ingest_auth.clone())
                .with_max_object_bytes(max_object_bytes.map_or(
                    crate::source::dashif_ingest::DEFAULT_MAX_OBJECT_BYTES,
                    |n| n as usize,
                ))
                .with_body_timeout(body_timeout_secs.map(tokio::time::Duration::from_secs_f64)),
                None => crate::source::dashif_ingest::DashifIngestRoute::new(
                    name,
                    listen.clone(),
                    publishing_point.clone(),
                )
                .with_timeouts(timeouts)
                .with_auth(ingest_auth.clone())
                .with_max_object_bytes(max_object_bytes.map_or(
                    crate::source::dashif_ingest::DEFAULT_MAX_OBJECT_BYTES,
                    |n| n as usize,
                ))
                .with_body_timeout(body_timeout_secs.map(tokio::time::Duration::from_secs_f64)),
            };
            spawn_supervised(
                route_cfg,
                ctx,
                |cfg, trunk_config, handshake, handle, _cancel| async move {
                    Err(crate::source::dashif_ingest::run_dashif_ingest(
                        &cfg,
                        trunk_config,
                        handshake,
                        &handle,
                    )
                    .await)
                },
            )
        }
        crate::config::InputSpec::DashifInterface2 {
            listen,
            publishing_point,
            auth,
            max_object_bytes,
            max_stored_objects,
            max_stored_bytes,
            on_full,
            body_timeout_secs,
            max_in_flight_bytes,
        } => {
            let read_auth = config
                .output_auth
                .as_ref()
                .map(|spec| resolve_verifier(spec, OUTPUT_AUTH_REALM, registry).map(Arc::new))
                .transpose()?;
            let in_flight = max_in_flight_bytes
                .unwrap_or(crate::source::dashif_ingest::DEFAULT_BUFFERED_BUDGET_BYTES);
            let ingest_auth = auth
                .as_ref()
                .map(|spec| resolve_verifier(spec, "multimux-ingest", registry).map(Arc::new))
                .transpose()?;
            let receiver = crate::source::dashif_interface2::receiver_config(
                publishing_point,
                *max_object_bytes,
                *max_stored_objects,
                *max_stored_bytes,
                *on_full,
            )?;
            let body_timeout = body_timeout_secs.map_or(
                crate::source::dashif_interface2::DEFAULT_BODY_TIMEOUT,
                tokio::time::Duration::from_secs_f64,
            );
            let route_cfg = match config.prebound_tcp(listen) {
                Some(listener) => {
                    crate::source::dashif_interface2::DashifInterface2Route::with_listener(
                        name,
                        listener,
                        receiver,
                        body_timeout,
                        in_flight,
                    )
                }
                None => crate::source::dashif_interface2::DashifInterface2Route::new(
                    name,
                    listen.clone(),
                    receiver,
                    body_timeout,
                    in_flight,
                ),
            }
            .with_auth(ingest_auth)
            .with_read_auth(read_auth);
            spawn_supervised(
                route_cfg,
                ctx,
                |cfg, _trunk_config, _handshake, _handle, cancel| async move {
                    Err(crate::source::dashif_interface2::run_dashif_interface2(&cfg, cancel).await)
                },
            )
        }
        crate::config::InputSpec::File { path, loop_file } => {
            let window_segments = ctx.window_segments;
            let loop_file = *loop_file;
            spawn_supervised(
                path.clone(),
                ctx,
                move |path, _trunk_config, handshake, handle, _cancel| async move {
                    Err(crate::source::file_reader::run_file_source(
                        &path,
                        loop_file,
                        window_segments,
                        handshake,
                        &handle,
                    )
                    .await)
                },
            )
        }
        crate::config::InputSpec::Custom { type_tag, params } => {
            let factory =
                registry
                    .input(type_tag)
                    .ok_or_else(|| crate::MultimuxError::UnknownScheme {
                        kind: "input",
                        tag: type_tag.clone(),
                    })?;
            factory(InputCtx {
                name,
                params: params.clone(),
                store: ctx.store,
                target_duration: config.target_duration,
                part_target: config.part_target,
                cancel: ctx.cancel,
            })?
        }
    })
}

/// What [`spawn_supervised`] needs besides a route's own config: the route's
/// name, handle and shutdown signal, and the two settings every built-in
/// input derives its per-attempt `TrunkConfig` and handshake budget from.
struct IngestSpawn {
    name: String,
    store: Arc<RouteHandle>,
    cancel: tokio_util::sync::CancellationToken,
    window_segments: usize,
    timeouts: broadcast_net::timeouts::Timeouts,
    /// The route's own damage policy, handed to each input that carries one.
    damage_policy: broadcast_core::damage::DamagePolicy,
    /// What the TS demuxers do with a damaged access unit.
    damaged_units: transmux::UnitLossPolicy,
    /// How long a connection must stay up before its reconnect series restarts.
    healthy_connection: Duration,
    /// The supervisor's reconnect pacing for a pull route.
    reconnect: crate::source::ReconnectPacing,
}

/// Spawn one built-in input's [`supervisor::supervise_driver`] loop — the
/// wrapper every `InputSpec` arm of [`spawn_ingest`] used to spell out in full
/// (audit r07-O1, issue #1083). Each attempt builds a fresh `TrunkConfig` and
/// handshake budget and hands them, with the route's own config, to `run`.
fn spawn_supervised<R, F, Fut>(
    route_cfg: R,
    ctx: IngestSpawn,
    run: F,
) -> tokio::task::JoinHandle<()>
where
    R: Send + Sync + 'static,
    F: Fn(
            Arc<R>,
            media_plane::trunk::TrunkConfig,
            media_plane::ingress::HandshakePolicy,
            Arc<RouteHandle>,
            tokio_util::sync::CancellationToken,
        ) -> Fut
        + Send
        + 'static,
    Fut: std::future::Future<Output = crate::Result<()>> + Send + 'static,
{
    spawn_supervised_with(
        crate::source::driver_trunk_config,
        route_cfg,
        ctx,
        crate::source::ReconnectPacing::default(),
        run,
    )
}

/// Spawn a pull route's supervised ingest loop; every [`PullDrive`] kind
/// shares this one path, differing only in its `Trunk` shape and drive loop.
fn spawn_pull<K: PullDrive>(
    route_cfg: PullRoute<K>,
    ctx: IngestSpawn,
) -> tokio::task::JoinHandle<()>
where
    PullRoute<K>: Send + Sync,
{
    let trunk_config_for = if K::SEGMENTED {
        crate::source::pull_trunk_config
    } else {
        crate::source::driver_trunk_config
    };
    let reconnect = route_cfg.target.reconnect;
    spawn_supervised_with(
        trunk_config_for,
        route_cfg,
        ctx,
        reconnect,
        |cfg, trunk_config, handshake, handle, cancel| {
            K::drive(cfg, trunk_config, handshake, handle, cancel)
        },
    )
}

fn pull_route<K: PullDrive>(
    name: String,
    url: &str,
    max_pes_unit_bytes: Option<std::num::NonZeroUsize>,
    auth: &Option<crate::config::AuthSpec>,
    ctx: &IngestSpawn,
    limits: crate::source::PullLimits,
) -> PullRoute<K> {
    PullRoute::new(name, url)
        .with_limits(limits)
        .with_timeouts(ctx.timeouts)
        .with_max_pes_unit_bytes(max_pes_unit_bytes)
        .with_damaged_units(ctx.damaged_units)
        .with_damage_policy(ctx.damage_policy.clone())
        .with_reconnect(ctx.reconnect)
        .with_auth(auth.as_ref().map(crate::config::AuthSpec::to_credentials))
}

fn spawn_supervised_with<R, F, Fut>(
    trunk_config_for: fn(usize) -> media_plane::trunk::TrunkConfig,
    route_cfg: R,
    ctx: IngestSpawn,
    reconnect: crate::source::ReconnectPacing,
    run: F,
) -> tokio::task::JoinHandle<()>
where
    R: Send + Sync + 'static,
    F: Fn(
            Arc<R>,
            media_plane::trunk::TrunkConfig,
            media_plane::ingress::HandshakePolicy,
            Arc<RouteHandle>,
            tokio_util::sync::CancellationToken,
        ) -> Fut
        + Send
        + 'static,
    Fut: std::future::Future<Output = crate::Result<()>> + Send + 'static,
{
    let IngestSpawn {
        name,
        store,
        cancel,
        window_segments,
        timeouts,
        healthy_connection,
        ..
    } = ctx;
    let route_cfg = Arc::new(route_cfg);
    let cancel_for_run = cancel.clone();
    let reconnect = crate::source::ReconnectPacing {
        healthy: healthy_connection,
        ..reconnect
    };
    tokio::spawn(supervisor::supervise_driver(
        move |route_handle| {
            let cancel_for_run = cancel_for_run.clone();
            let trunk_config = trunk_config_for(window_segments);
            let handshake = crate::source::handshake_policy(timeouts.connect);
            run(
                Arc::clone(&route_cfg),
                trunk_config,
                handshake,
                route_handle,
                cancel_for_run,
            )
        },
        store,
        Backoff::new(
            reconnect.first_wait,
            reconnect.max_wait,
            reconnect.growth,
            reconnect.healthy,
        ),
        name,
        cancel,
    ))
}

/// Resolves once an external shutdown signal is received: Ctrl-C
/// (`SIGINT`) on every platform, plus `SIGTERM` on unix (the signal a
/// process manager / `docker stop` / `systemd` sends for a graceful stop).
async fn shutdown_signal() {
    let ctrl_c = async {
        if let Err(error) = tokio::signal::ctrl_c().await {
            tracing::warn!(%error, "failed to install the Ctrl-C handler");
            std::future::pending::<()>().await;
        }
    };

    #[cfg(unix)]
    let terminate = async {
        match tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()) {
            Ok(mut signal) => {
                signal.recv().await;
            }
            Err(error) => {
                tracing::warn!(%error, "failed to install the SIGTERM handler");
                std::future::pending::<()>().await;
            }
        }
    };
    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();

    tokio::select! {
        () = ctrl_c => {}
        () = terminate => {}
    }
}
