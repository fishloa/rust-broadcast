//! Three-budget concurrent-request classification (audit run 7, W4/B; SP2.5).
//!
//! [`tower::limit::ConcurrencyLimitLayer`] cannot express a **global** bound:
//! `Router::layer` calls `Layer::layer` once per *route*, so each route would
//! build its own `Semaphore` and the documented bound ("across every route",
//! issue #663 P5) would really be `bound × routes × methods × streams`. This
//! module therefore owns the pools itself, in [`BudgetLimitLayer`], and hands
//! every clone the same `Arc<Semaphore>`s.
//!
//! # Three separate budgets (audit run 7, B)
//!
//! A single pool cannot serve an HTTP origin with long-polls in it:
//!
//! - **Liveness/readiness routes** (`/healthz`, `/readyz`) are *exempt*: they
//!   must answer `200` even while the pool is saturated, or an orchestrator's
//!   liveness probe fails and the process is restarted — turning a load spike
//!   into an outage. `/metrics` is NOT exempt: a scrape is an ordinary request
//!   that can be made as often as a client likes, so it draws from the same
//!   ordinary pool as media requests. The admin API is a separate listener
//!   with its own router and never passes through here at all.
//! - **Blocking-reload** requests (LL-HLS `_HLS_msn`/`_HLS_part`,
//!   RFC 8216bis §6.2.5.2) get their own pools, one per route. A blocking
//!   reload legitimately holds its connection up to the LL-HLS cap, so a few
//!   thousand viewers can occupy every main permit; with a shared pool they
//!   would then `503` every ordinary manifest/segment request too. Separating
//!   the two means a reload flood starves only other reloads, and keying the
//!   pool by route means it starves only that route's reloads. A request for a
//!   path that names no registered route draws from one shared `unrouted`
//!   pool, so the pool count is fixed by configuration, never by the client.
//! - **Ordinary** requests share one pool.
//!
//! A request that cannot acquire a permit within the queue timeout is
//! answered `503 Service Unavailable` (RFC 9110 §15.6.4, "temporary
//! overloading") with a `Retry-After` header (RFC 9110 §10.2.3) rather than
//! waiting forever. The permit is pinned to the **response body**
//! ([`PermitBody`]), so it bounds the entire response — a streamed body
//! included, not merely the headers.

use std::collections::HashMap;
use std::convert::Infallible;
use std::future::Future;
use std::net::Ipv4Addr;
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicU64, AtomicUsize, Ordering};
use std::task::{Context, Poll};
use std::time::Duration;

use axum::body::{Body, Bytes, HttpBody};
use axum::extract::ConnectInfo;
use axum::http::{Request, Response, Uri};
use http_body::{Frame, SizeHint};
use tokio::sync::{OwnedSemaphorePermit, Semaphore};
use tokio_util::sync::CancellationToken;
use tower::ServiceExt as _;

pub(crate) use crate::prometheus::HTTP_SHED_TOTAL;

/// How long a response body may make no progress — produce no frame at all —
/// before it is failed and the connection closed. This is the write side of
/// the request bound: without it a client that asks for a large resource
/// (segment, catch-up, TS stream, LL-HLS part) and never reads it holds its
/// connection and its pool permit for as long as it likes.
pub const IDLE_WRITE_TIMEOUT: Duration = Duration::from_secs(30);

/// Default queue wait before a request with no free permit is shed —
/// deliberately short: the point of the bound is to shed load a slow-loris is
/// trying to accumulate, so waiting long enough to defeat that defeats the
/// limit too.
pub const DEFAULT_QUEUE_TIMEOUT: Duration = Duration::from_secs(5);

/// Default per-route size of the blocking-reload budget. Blocking reloads
/// hold a permit for up to the LL-HLS cap, so they are bounded separately
/// from the burst capacity ordinary requests want.
pub const DEFAULT_MAX_BLOCKING_RELOADS_PER_ROUTE: usize = 1024;

/// The `Retry-After` value as a static header value.
const RETRY_AFTER: axum::http::HeaderValue = axum::http::HeaderValue::from_static("1");

/// The liveness/readiness endpoints an orchestrator probes. These answer even
/// while every data permit is held — a `503` here means a container restart,
/// which turns a load spike into an outage. `/metrics` is deliberately not
/// here: an unauthenticated, locally-unbounded scrape target was audit 20
/// finding 64, so it takes an ordinary permit.
const OPS_PATHS: [&str; 2] = ["/healthz", "/readyz"];

/// Which pool a request draws from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Budget {
    /// Not limited at all: the ops/supervision endpoints.
    Exempt,
    /// An LL-HLS blocking-reload long-poll.
    BlockingReload,
    /// Everything else.
    Ordinary,
}

impl Budget {
    /// A stable label for the `kind` metric label.
    pub fn label(self) -> &'static str {
        match self {
            Budget::Exempt => "exempt",
            Budget::BlockingReload => "blocking_reload",
            Budget::Ordinary => "ordinary",
        }
    }
}

/// The 3-budget classification (the one thing this module keeps): ops routes
/// are exempt; a request carrying an `_HLS_msn`/`_HLS_part` query KEY (typed
/// form parse, never a substring scan) is a blocking reload; the rest are
/// ordinary. Allocation-free when there is no query string.
pub fn classify(uri: &Uri) -> Budget {
    if OPS_PATHS.contains(&uri.path()) {
        return Budget::Exempt;
    }
    let blocking = uri.query().is_some_and(|q| {
        url::form_urlencoded::parse(q.as_bytes()).any(|(k, _)| k == "_HLS_msn" || k == "_HLS_part")
    });
    if blocking {
        Budget::BlockingReload
    } else {
        Budget::Ordinary
    }
}

/// `503` + `Retry-After` (RFC 9110 §15.6.4 / §10.2.3) + the existing
/// `HTTP_SHED_TOTAL` counter (label `kind`). The mapping lives here because
/// `BudgetLimit::call` must return `Infallible`.
fn shed_into_response(budget: Budget) -> Response<Body> {
    metrics::counter!(HTTP_SHED_TOTAL, "kind" => budget.label()).increment(1);
    let mut resp =
        axum::response::IntoResponse::into_response(axum::http::StatusCode::SERVICE_UNAVAILABLE);
    resp.headers_mut()
        .insert(axum::http::header::RETRY_AFTER, RETRY_AFTER);
    resp
}

/// The layer OWNS the two pools. `Router::layer` calls `Layer::layer` once
/// per route, so pools created inside `layer()` would be one pool per route
/// (no shared budget at all); the layer holds the `Arc<Semaphore>`s and each
/// produced service clones them — the same shape as tower's
/// `GlobalConcurrencyLimitLayer::with_semaphore`.
#[derive(Clone)]
pub struct BudgetLimitLayer {
    ordinary: Arc<Semaphore>,
    reload: Arc<ReloadPools>,
    reload_permits: usize,
    queue_timeout: Duration,
    idle_write_timeout: Duration,
    max_per_peer: Option<usize>,
    peers: Arc<parking_lot::Mutex<HashMap<PeerKey, Arc<Semaphore>>>>,
}

/// IPv6 peers are keyed by their /64 prefix: a single host can use millions
/// of addresses inside one prefix, so keying by full address would let it
/// evade the per-peer share entirely (RFC 4291 §2.5.1, the subnet prefix).
const IPV6_PREFIX_BYTES: usize = 8;

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum PeerKey {
    V4(Ipv4Addr),
    V6([u8; IPV6_PREFIX_BYTES]),
}

impl From<std::net::SocketAddr> for PeerKey {
    fn from(addr: std::net::SocketAddr) -> Self {
        match addr.ip() {
            std::net::IpAddr::V4(ip) => Self::V4(ip),
            std::net::IpAddr::V6(ip) => {
                let octets = ip.octets();
                let mut prefix = [0u8; IPV6_PREFIX_BYTES];
                prefix.copy_from_slice(&octets[..IPV6_PREFIX_BYTES]);
                Self::V6(prefix)
            }
        }
    }
}

/// The blocking-reload pools: one per registered route plus the shared
/// `unrouted` pool for any other path. Immutable after construction.
struct ReloadPools {
    per_route: HashMap<Box<str>, Arc<Semaphore>>,
    unrouted: Arc<Semaphore>,
}

impl ReloadPools {
    fn new<'a>(permits: usize, routes: impl IntoIterator<Item = &'a str>) -> Self {
        let permits = permits.max(1);
        ReloadPools {
            per_route: routes
                .into_iter()
                .map(|name| (Box::from(name), Arc::new(Semaphore::new(permits))))
                .collect(),
            unrouted: Arc::new(Semaphore::new(permits)),
        }
    }

    fn pool_for(&self, path: &str) -> Arc<Semaphore> {
        let route = path.trim_start_matches('/').split('/').next().unwrap_or("");
        Arc::clone(self.per_route.get(route).unwrap_or(&self.unrouted))
    }
}

impl BudgetLimitLayer {
    /// A bound admitting `ordinary` ordinary requests at once, and `reload`
    /// blocking reloads per route (see [`BudgetLimitLayer::with_routes`]),
    /// with `queue_timeout` before either pool sheds. `0` is meaningless for
    /// `Semaphore` (every request would be rejected) so both are clamped up
    /// to `1`. Until routes are registered every blocking reload draws from
    /// the one `unrouted` pool.
    pub fn new(ordinary: usize, reload: usize, queue_timeout: Duration) -> Self {
        Self {
            ordinary: Arc::new(Semaphore::new(ordinary.max(1))),
            reload: Arc::new(ReloadPools::new(reload, [])),
            reload_permits: reload,
            queue_timeout,
            idle_write_timeout: IDLE_WRITE_TIMEOUT,
            max_per_peer: None,
            peers: Arc::new(parking_lot::Mutex::new(HashMap::new())),
        }
    }

    /// Override [`IDLE_WRITE_TIMEOUT`] — the longest a response body may make
    /// no progress before its permit is released and the connection closed.
    /// Also bounds a body hyper never polls at all (h2 send-window starvation).
    #[must_use]
    pub fn with_idle_write_timeout(mut self, timeout: Duration) -> Self {
        self.idle_write_timeout = timeout;
        self
    }

    /// Bound how many requests one peer IP may hold at once (#4953), shared
    /// by every clone of this layer. A peer past its share is shed with `503`
    /// like a request past the global pool. Without it no peer is capped
    /// below the pools themselves.
    #[must_use]
    pub fn with_max_per_peer(mut self, permits: usize) -> Self {
        self.max_per_peer = Some(permits.max(1));
        self
    }

    /// Give each of `routes` its own blocking-reload pool of the size passed
    /// to [`BudgetLimitLayer::new`].
    #[must_use]
    pub fn with_routes<'a>(mut self, routes: impl IntoIterator<Item = &'a str>) -> Self {
        self.reload = Arc::new(ReloadPools::new(self.reload_permits, routes));
        self
    }

    /// Free ordinary permits (test-only diagnostic).
    #[cfg(all(test, feature = "whip", feature = "whep"))]
    pub(crate) fn ordinary_available(&self) -> usize {
        self.ordinary.available_permits()
    }

    /// Test-only read-back of the idle deadline (admin entry-point guard).
    #[cfg(all(test, feature = "whip", feature = "whep"))]
    pub(crate) fn idle_write_timeout(&self) -> Duration {
        self.idle_write_timeout
    }

    /// Test-only read-back of the per-peer share (admin entry-point guard).
    #[cfg(all(test, feature = "whip", feature = "whep"))]
    pub(crate) fn max_per_peer(&self) -> Option<usize> {
        self.max_per_peer
    }
}

impl<S> tower::Layer<S> for BudgetLimitLayer {
    type Service = BudgetLimit<S>;
    fn layer(&self, inner: S) -> BudgetLimit<S> {
        BudgetLimit {
            inner,
            ordinary: Arc::clone(&self.ordinary),
            reload: Arc::clone(&self.reload),
            queue_timeout: self.queue_timeout,
            idle_write_timeout: self.idle_write_timeout,
            max_per_peer: self.max_per_peer,
            peers: Arc::clone(&self.peers),
        }
    }
}

/// The service [`BudgetLimitLayer`] produces: a classify + acquire wrapper
/// over `inner` sharing the layer's pools.
#[derive(Clone)]
pub struct BudgetLimit<S> {
    inner: S,
    ordinary: Arc<Semaphore>,
    reload: Arc<ReloadPools>,
    queue_timeout: Duration,
    idle_write_timeout: Duration,
    max_per_peer: Option<usize>,
    peers: Arc<parking_lot::Mutex<HashMap<PeerKey, Arc<Semaphore>>>>,
}

tokio::task_local! {
    static PARKING: Parking;
}

/// What one admitted request holds and may exchange: its pooled permit, its
/// per-peer permit and the route's blocking pool. A handler that finds it must
/// wait for something that does not exist yet calls [`park`] before waiting,
/// which swaps the pooled permit for one from the blocking pool; the per-peer
/// permit stays with the request.
#[derive(Clone)]
struct Parking {
    held: Arc<parking_lot::Mutex<Option<Permits>>>,
    blocking_pool: Arc<Semaphore>,
    in_blocking_pool: Arc<std::sync::atomic::AtomicBool>,
}

/// The permits an admitted request holds until its body is done: the pooled
/// one, and the per-peer one when a per-peer share is configured.
struct Permits {
    pooled: OwnedSemaphorePermit,
    _peer: Option<OwnedSemaphorePermit>,
}

/// A handle, injected on every connection, that lets a stalled response end
/// the whole connection so hyper resets its h2 stream instead of keeping an
/// unread body (and its pinned bytes) alive.
#[derive(Clone)]
pub struct ConnectionShutdown(CancellationToken);

impl ConnectionShutdown {
    /// Create a handle for one accepted connection.
    pub(crate) fn new() -> Self {
        Self(CancellationToken::new())
    }

    /// A future that resolves when a stalled response cancels the connection.
    pub(crate) fn cancelled(&self) -> impl std::future::Future<Output = ()> + '_ {
        self.0.cancelled()
    }

    /// Cancel the connection this handle belongs to.
    pub fn cancel(&self) {
        self.0.cancel();
    }
}

/// Service wrapper that gives every request on one connection the handle that
/// can end that connection when a response stalls, and counts active streams
/// so an h2 idle timer means "no open stream", not "no new request".
#[derive(Clone)]
pub(crate) struct WithConnectionShutdown<S> {
    inner: S,
    shutdown: ConnectionShutdown,
    activity: Arc<AtomicIsize>,
}

impl<S> WithConnectionShutdown<S> {
    pub(crate) fn new(inner: S, shutdown: ConnectionShutdown, activity: Arc<AtomicIsize>) -> Self {
        Self {
            inner,
            shutdown,
            activity,
        }
    }
}

/// One open stream on a connection: counted when the request is admitted and
/// released exactly once, when the guard drops. It travels from the request
/// future into the response body, so a request dropped before it has a
/// response (a client `RST_STREAM` during a blocking reload) releases it too.
struct StreamGuard(Arc<AtomicIsize>);

impl StreamGuard {
    fn open(activity: &Arc<AtomicIsize>) -> Self {
        activity.fetch_add(1, Ordering::AcqRel);
        Self(Arc::clone(activity))
    }
}

impl Drop for StreamGuard {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::AcqRel);
    }
}

/// A response body that holds its stream's [`StreamGuard`] until the body is
/// completed or dropped.
struct ActivityBody {
    inner: Body,
    _stream: StreamGuard,
}

impl HttpBody for ActivityBody {
    type Data = Bytes;
    type Error = axum::Error;

    fn poll_frame(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Bytes>, axum::Error>>> {
        Pin::new(&mut self.get_mut().inner).poll_frame(cx)
    }

    fn is_end_stream(&self) -> bool {
        self.inner.is_end_stream()
    }

    fn size_hint(&self) -> SizeHint {
        self.inner.size_hint()
    }
}

impl<S, B> tower::Service<Request<B>> for WithConnectionShutdown<S>
where
    B: Send + 'static,
    S: tower::Service<Request<B>, Response = axum::response::Response> + Clone + Send + 'static,
    S::Future: Send + 'static,
{
    type Response = axum::response::Response;
    type Error = S::Error;
    type Future = Pin<Box<dyn Future<Output = Result<axum::response::Response, S::Error>> + Send>>;

    fn poll_ready(&mut self, cx: &mut Context<'_>) -> Poll<Result<(), Self::Error>> {
        self.inner.poll_ready(cx)
    }

    fn call(&mut self, mut req: Request<B>) -> Self::Future {
        let stream = StreamGuard::open(&self.activity);
        req.extensions_mut().insert(self.shutdown.clone());
        let future = self.inner.call(req);
        Box::pin(async move {
            let response = future.await?;
            let (parts, body) = response.into_parts();
            Ok(axum::response::Response::from_parts(
                parts,
                Body::new(ActivityBody {
                    inner: body,
                    _stream: stream,
                }),
            ))
        })
    }
}

impl Parking {
    fn new(
        pooled: OwnedSemaphorePermit,
        peer: Option<OwnedSemaphorePermit>,
        blocking_pool: Arc<Semaphore>,
        in_blocking_pool: bool,
    ) -> Self {
        Self {
            held: Arc::new(parking_lot::Mutex::new(Some(Permits {
                pooled,
                _peer: peer,
            }))),
            blocking_pool,
            in_blocking_pool: Arc::new(std::sync::atomic::AtomicBool::new(in_blocking_pool)),
        }
    }

    fn park(&self) -> bool {
        use std::sync::atomic::Ordering::AcqRel;
        if self.in_blocking_pool.swap(true, AcqRel) {
            return true;
        }
        match Arc::clone(&self.blocking_pool).try_acquire_owned() {
            Ok(pooled) => {
                let mut held = self.held.lock();
                if let Some(permits) = held.as_mut() {
                    permits.pooled = pooled;
                }
                true
            }
            Err(_) => {
                self.in_blocking_pool
                    .store(false, std::sync::atomic::Ordering::Release);
                false
            }
        }
    }

    fn take(&self) -> Option<Permits> {
        self.held.lock().take()
    }
}

/// Move the calling request into its route's blocking pool before it waits
/// (see [`Parking`]). `Err` carries the `503` + `Retry-After` the handler
/// returns when the pool is full; a request outside [`BudgetLimit`] (a test
/// calling the handler directly) is not accounted and is always `Ok`.
pub(crate) fn park() -> Result<(), Box<Response<Body>>> {
    match PARKING.try_with(Parking::park) {
        Ok(false) => Err(Box::new(shed_into_response(Budget::BlockingReload))),
        Ok(true) | Err(_) => Ok(()),
    }
}

/// Shared state between a response body and its watchdog. The watchdog owns
/// the permits until the body is done, so a body hyper never polls (an h2
/// stream with no send window) cannot hold them past the idle-write deadline.
struct Progress {
    permits: parking_lot::Mutex<Option<Permits>>,
    done: AtomicBool,
    stalled: AtomicBool,
    generation: tokio::sync::watch::Sender<u64>,
    version: AtomicU64,
    shutdown: Option<ConnectionShutdown>,
    watchdogs_alive: Option<Arc<AtomicUsize>>,
}
impl Progress {
    fn build(
        permits: Permits,
        shutdown: Option<ConnectionShutdown>,
        watchdogs_alive: Option<Arc<AtomicUsize>>,
    ) -> Self {
        let (generation, _) = tokio::sync::watch::channel(0);
        Self {
            permits: parking_lot::Mutex::new(Some(permits)),
            done: AtomicBool::new(false),
            stalled: AtomicBool::new(false),
            generation,
            version: AtomicU64::new(0),
            shutdown,
            watchdogs_alive,
        }
    }

    fn advanced(&self) {
        let next = self.version.fetch_add(1, Ordering::AcqRel).wrapping_add(1);
        self.generation.send_replace(next);
    }

    fn take(&self) -> Option<Permits> {
        self.permits.lock().take()
    }

    fn finish(&self) {
        self.done.store(true, Ordering::Release);
        self.advanced();
    }
}

/// The receiver is subscribed BEFORE spawning: a body that finishes before
/// the task first runs must not leave a watchdog sleeping for the full idle.
fn watch_progress(progress: Arc<Progress>, idle: Duration) {
    let changes = progress.generation.subscribe();
    let counter = progress.watchdogs_alive.clone();
    if let Some(counter) = &counter {
        counter.fetch_add(1, Ordering::AcqRel);
    }
    tokio::spawn(async move {
        let end = || {
            if let Some(counter) = &counter {
                counter.fetch_sub(1, Ordering::AcqRel);
            }
        };
        if progress.done.load(Ordering::Acquire) {
            end();
            return;
        }
        let mut changes = changes;
        loop {
            tokio::select! {
                () = tokio::time::sleep(idle) => {
                    if progress.done.load(Ordering::Acquire) {
                        end();
                        return;
                    }
                    progress.stalled.store(true, Ordering::Release);
                    drop(progress.take());
                    if let Some(shutdown) = &progress.shutdown {
                        shutdown.cancel();
                    }
                    end();
                    return;
                }
                Ok(()) = changes.changed() => {
                    if progress.done.load(Ordering::Acquire) {
                        end();
                        return;
                    }
                }
            }
        }
    });
}

/// A response body that owns the request's permits.
pub struct PermitBody {
    inner: Body,
    progress: Arc<Progress>,
}

/// Marker extension: this response's body holds a permit.
#[derive(Clone)]
pub struct PermitHeld;

impl PermitBody {
    /// Wrap `resp`'s body in an idle-write timeout and then a [`PermitBody`]
    /// carrying `permits`, and record the [`PermitHeld`] marker in the response
    /// extensions. The watchdog starts here, not in `poll_frame`: hyper may
    /// never poll a body whose send window is zero.
    fn pin_permit(
        resp: Response<Body>,
        permits: Permits,
        idle_write_timeout: Duration,
        shutdown: Option<ConnectionShutdown>,
        watchdogs_alive: Option<Arc<AtomicUsize>>,
    ) -> Response<Body> {
        let (mut parts, body) = resp.into_parts();
        parts.extensions.insert(PermitHeld);
        let progress = Arc::new(Progress::build(permits, shutdown, watchdogs_alive));
        watch_progress(Arc::clone(&progress), idle_write_timeout);
        Response::from_parts(
            parts,
            Body::new(PermitBody {
                inner: Body::new(StallTimeoutBody::new(body, idle_write_timeout)),
                progress,
            }),
        )
    }
}

impl Drop for PermitBody {
    fn drop(&mut self) {
        self.progress.finish();
        drop(self.progress.take());
    }
}

/// The body of [`WriteStalled`]: a response body that produced no frame for
/// the whole idle-write timeout.
#[derive(Debug, thiserror::Error)]
#[error("response body made no progress within the idle write timeout")]
pub struct WriteStalled;

/// A response body that fails once it has made no progress — yielded no frame
/// — for `idle`. Each frame restarts the window; the body's own end stream is
/// a frame like any other.
struct StallTimeoutBody {
    inner: Body,
    idle: Duration,
    deadline: Option<Pin<Box<tokio::time::Sleep>>>,
}

impl StallTimeoutBody {
    fn new(inner: Body, idle: Duration) -> Self {
        StallTimeoutBody {
            inner,
            idle,
            deadline: None,
        }
    }
}

impl HttpBody for StallTimeoutBody {
    type Data = Bytes;
    type Error = axum::Error;
    fn poll_frame(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Bytes>, axum::Error>>> {
        let this = self.get_mut();
        match Pin::new(&mut this.inner).poll_frame(cx) {
            Poll::Ready(frame) => {
                this.deadline = None;
                Poll::Ready(frame)
            }
            Poll::Pending => {
                let idle = this.idle;
                let deadline = this
                    .deadline
                    .get_or_insert_with(|| Box::pin(tokio::time::sleep(idle)));
                match deadline.as_mut().poll(cx) {
                    Poll::Ready(()) => Poll::Ready(Some(Err(axum::Error::new(WriteStalled)))),
                    Poll::Pending => Poll::Pending,
                }
            }
        }
    }
    fn is_end_stream(&self) -> bool {
        self.inner.is_end_stream()
    }
    fn size_hint(&self) -> SizeHint {
        self.inner.size_hint()
    }
}

impl HttpBody for PermitBody {
    type Data = Bytes;
    type Error = axum::Error;
    fn poll_frame(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Bytes>, axum::Error>>> {
        let this = self.get_mut();
        if this.progress.stalled.load(Ordering::Acquire) {
            return Poll::Ready(Some(Err(axum::Error::new(WriteStalled))));
        }
        // `axum::body::Body` is `Unpin`, so `PermitBody` is too.
        let polled = Pin::new(&mut this.inner).poll_frame(cx);
        if !matches!(polled, Poll::Pending) {
            this.progress.advanced();
            if matches!(polled, Poll::Ready(None | Some(Err(_)))) {
                this.progress.finish();
            }
        }
        polled
    }
    fn is_end_stream(&self) -> bool {
        self.inner.is_end_stream()
    }
    fn size_hint(&self) -> SizeHint {
        self.inner.size_hint()
    }
}

impl<S, B> tower::Service<Request<B>> for BudgetLimit<S>
where
    B: Send + 'static,
    S: tower::Service<Request<B>, Response = Response<Body>, Error = Infallible>
        + Clone
        + Send
        + 'static,
    S::Future: Send + 'static,
{
    type Response = Response<Body>;
    type Error = Infallible;
    type Future = Pin<Box<dyn Future<Output = Result<Response<Body>, Infallible>> + Send>>;

    fn poll_ready(&mut self, cx: &mut Context<'_>) -> Poll<Result<(), Infallible>> {
        self.inner.poll_ready(cx)
    }

    fn call(&mut self, req: Request<B>) -> Self::Future {
        let budget = classify(req.uri());
        let queue_timeout = self.queue_timeout;
        let idle_write_timeout = self.idle_write_timeout;
        let blocking_pool = self.reload.pool_for(req.uri().path());
        let peer = req
            .extensions()
            .get::<ConnectInfo<std::net::SocketAddr>>()
            .map(|info| PeerKey::from(info.0))
            .unwrap_or(PeerKey::V4(Ipv4Addr::UNSPECIFIED));
        let peer_pool = self.max_per_peer.map(|share| {
            let mut peers = self.peers.lock();
            peers.retain(|_, sem| sem.available_permits() < share);
            Arc::clone(
                peers
                    .entry(peer)
                    .or_insert_with(|| Arc::new(Semaphore::new(share))),
            )
        });
        let shutdown = req.extensions().get::<ConnectionShutdown>().cloned();
        let watchdog_counter = req
            .extensions()
            .get::<WatchdogCounter>()
            .map(|counter| Arc::clone(&counter.0));
        let pool = match budget {
            Budget::Exempt => {
                let mut svc = self.inner.clone();
                return Box::pin(async move { svc.ready().await?.call(req).await });
            }
            Budget::BlockingReload => Arc::clone(&blocking_pool),
            Budget::Ordinary => Arc::clone(&self.ordinary),
        };
        let mut svc = self.inner.clone();
        Box::pin(async move {
            let permits = match tokio::time::timeout(queue_timeout, async {
                let peer = match peer_pool {
                    Some(pool) => Some(pool.acquire_owned().await.ok()?),
                    None => None,
                };
                let pooled = pool.acquire_owned().await.ok()?;
                Some((pooled, peer))
            })
            .await
            {
                Ok(Some(permits)) => permits,
                Ok(None) | Err(_) => return Ok(shed_into_response(budget)),
            };
            let parking = Parking::new(
                permits.0,
                permits.1,
                blocking_pool,
                budget == Budget::BlockingReload,
            );
            let resp = PARKING
                .scope(parking.clone(), async {
                    svc.ready().await?.call(req).await
                })
                .await?;
            match parking.take() {
                Some(permits) => Ok(PermitBody::pin_permit(
                    resp,
                    permits,
                    idle_write_timeout,
                    shutdown,
                    watchdog_counter,
                )),
                None => Ok(resp),
            }
        })
    }
}

/// Test-only handle for asserting a fast response leaves no watchdog task.
#[derive(Clone)]
struct WatchdogCounter(Arc<AtomicUsize>);

#[cfg(all(test, feature = "whip", feature = "whep"))]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use tower::Service as _;

    #[test]
    fn write_stalled_displays_the_idle_timeout_message() {
        assert_eq!(
            WriteStalled.to_string(),
            "response body made no progress within the idle write timeout"
        );
    }

    fn uri(s: &str) -> Uri {
        s.parse().expect("uri")
    }

    /// The metric label of each budget is the literal the dashboards select
    /// on.
    #[test]
    fn budget_labels_are_the_metric_tokens() {
        assert_eq!(Budget::Exempt.label(), "exempt");
        assert_eq!(Budget::BlockingReload.label(), "blocking_reload");
        assert_eq!(Budget::Ordinary.label(), "ordinary");
    }

    /// The idle-write wrapper forwards the inner body's exact size: hyper
    /// then emits `Content-Length` for a whole-segment response instead of
    /// falling back to chunked transfer.
    #[test]
    fn the_stall_timeout_body_forwards_the_size_hint() {
        let inner: Body = vec![0u8; 4096].into();
        let wrapped = Body::new(StallTimeoutBody::new(
            inner,
            std::time::Duration::from_secs(30),
        ));
        assert_eq!(wrapped.size_hint().exact(), Some(4096));
    }

    /// Liveness/readiness routes classify as `Exempt`; a stream named `healthz`
    /// is not, and `/metrics` is an ordinary (bounded) request.
    #[test]
    fn ops_paths_are_exempt_from_the_bound() {
        assert_eq!(classify(&uri("/healthz")), Budget::Exempt);
        assert_eq!(classify(&uri("/readyz")), Budget::Exempt);
        assert_eq!(classify(&uri("/metrics")), Budget::Ordinary);
        assert_eq!(classify(&uri("/cam1/healthz")), Budget::Ordinary);
    }

    /// An I-frame playlist path is classified like the media playlist path.
    #[test]
    fn iframe_playlist_classifies_blocking_by_query_key() {
        assert_eq!(
            classify(&uri("/cam1/iframe.m3u8?_HLS_msn=5")),
            Budget::BlockingReload
        );
        assert_eq!(classify(&uri("/cam1/iframe.m3u8")), Budget::Ordinary);
    }

    /// A blocking-reload request is classified by its `_HLS_msn`/`_HLS_part`
    /// query KEY, not a substring anywhere in the query.
    #[test]
    fn blocking_reload_query_classifies_as_blocking_by_key() {
        assert_eq!(
            classify(&uri("/cam1/media.m3u8?_HLS_msn=5")),
            Budget::BlockingReload
        );
        assert_eq!(
            classify(&uri("/cam1/media.m3u8?_HLS_msn=5&_HLS_part=2")),
            Budget::BlockingReload
        );
        assert_eq!(
            classify(&uri("/cam1/media.m3u8?_HLS_part=2")),
            Budget::BlockingReload
        );
        assert_eq!(classify(&uri("/cam1/media.m3u8")), Budget::Ordinary);
        // A value that merely CONTAINS the marker is not a key.
        assert_eq!(
            classify(&uri("/cam1/media.m3u8?_HLS_msnx=1")),
            Budget::Ordinary
        );
        assert_eq!(
            classify(&uri("/cam1/media.m3u8?file=_HLS_msn")),
            Budget::Ordinary
        );
    }

    /// The shed response carries a `Retry-After` header (RFC 9110 §10.2.3).
    #[test]
    fn a_shed_response_carries_retry_after() {
        let resp = shed_into_response(Budget::Ordinary);
        assert_eq!(resp.status(), axum::http::StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(
            resp.headers()
                .get(axum::http::header::RETRY_AFTER)
                .and_then(|v| v.to_str().ok()),
            Some("1")
        );
    }

    /// The service sheds with `503` once the ordinary pool is exhausted, the
    /// shed request never reaches the inner service, and a freed permit lets
    /// the next request through.
    #[tokio::test]
    async fn service_sheds_with_503_and_skips_the_inner_service() {
        const BOUND: usize = 1;
        const QUEUE_WAIT: Duration = Duration::from_millis(20);
        let calls = Arc::new(AtomicUsize::new(0));
        let inner = tower::service_fn({
            let calls = Arc::clone(&calls);
            move |_req: Request<Body>| {
                calls.fetch_add(1, Ordering::SeqCst);
                std::future::ready(Ok::<_, Infallible>(Response::new(Body::empty())))
            }
        });
        let layer = BudgetLimitLayer::new(BOUND, 1, QUEUE_WAIT);
        let mut svc = tower::Layer::layer(&layer, inner);
        let req = || {
            Request::builder()
                .uri("/cam1/media.m3u8")
                .body(Body::empty())
                .unwrap()
        };

        // Hold the only permit by a response whose body is never polled.
        let held = svc.call(req()).await.expect("infallible");
        let resp = svc.call(req()).await.expect("infallible");
        assert_eq!(resp.status(), axum::http::StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(
            calls.load(Ordering::SeqCst),
            1,
            "a shed request never reaches inner"
        );

        drop(held);
        let resp = svc.call(req()).await.expect("infallible");
        assert_eq!(resp.status(), axum::http::StatusCode::OK);
        assert_eq!(calls.load(Ordering::SeqCst), 2);
    }

    /// A bound of N admits exactly N ordinary requests; the N+1th is shed with
    /// `503` (never parked indefinitely), and a freed permit is reused.
    #[tokio::test]
    async fn a_full_queue_is_rejected_after_the_timeout() {
        const BOUND: usize = 2;
        const QUEUE_WAIT: Duration = Duration::from_millis(50);
        let inner = tower::service_fn(|_req: Request<Body>| {
            std::future::ready(Ok::<_, Infallible>(Response::new(Body::empty())))
        });
        let mut svc = tower::Layer::layer(&BudgetLimitLayer::new(BOUND, 1, QUEUE_WAIT), inner);
        let req = || {
            Request::builder()
                .uri("/cam1/media.m3u8")
                .body(Body::empty())
                .unwrap()
        };

        // Two permits are free and both are admitted (their bodies held).
        let first = svc.call(req()).await.expect("infallible");
        let second = svc.call(req()).await.expect("infallible");
        assert_eq!(first.status(), axum::http::StatusCode::OK);
        assert_eq!(second.status(), axum::http::StatusCode::OK);

        // The third has no permit free: it waits the queue timeout, then shed
        // (never parked indefinitely).
        let started = std::time::Instant::now();
        let third = svc.call(req()).await.expect("infallible");
        assert_eq!(
            third.status(),
            axum::http::StatusCode::SERVICE_UNAVAILABLE,
            "the 3rd request must be shed, not queued"
        );
        assert!(
            started.elapsed() >= QUEUE_WAIT,
            "the shed must have waited the full queue timeout, waited {:?}",
            started.elapsed()
        );

        // A freed permit is reused.
        drop(first);
        let fourth = svc.call(req()).await.expect("infallible");
        assert_eq!(fourth.status(), axum::http::StatusCode::OK);
        drop(second);
        drop(fourth);
    }

    /// A blocking reload draws from its own pool: saturating the ordinary
    /// pool does not shed a reload, and saturating the reload pool does not
    /// touch the ordinary pool.
    #[tokio::test]
    async fn blocking_reloads_have_their_own_pool() {
        let inner = tower::service_fn(|_req: Request<Body>| {
            std::future::ready(Ok::<_, Infallible>(Response::new(Body::empty())))
        });
        // ordinary bound 2, reload bound 1.
        let mut svc = tower::Layer::layer(
            &BudgetLimitLayer::new(2, 1, Duration::from_millis(20)),
            inner,
        );
        let ordinary = || {
            Request::builder()
                .uri("/cam1/media.m3u8")
                .body(Body::empty())
                .unwrap()
        };
        let reload = || {
            Request::builder()
                .uri("/cam1/media.m3u8?_HLS_msn=5")
                .body(Body::empty())
                .unwrap()
        };

        // Exhaust the ordinary pool entirely (2 held).
        let a = svc.call(ordinary()).await.expect("infallible");
        let b = svc.call(ordinary()).await.expect("infallible");
        // A reload is admitted even with the ordinary pool exhausted (separate).
        let r1 = svc.call(reload()).await.expect("infallible");
        assert_eq!(
            r1.status(),
            axum::http::StatusCode::OK,
            "a reload must be admitted even with the ordinary pool exhausted"
        );
        // The reload pool is its own bound: a second reload is shed.
        let r2 = svc.call(reload()).await.expect("infallible");
        assert_eq!(
            r2.status(),
            axum::http::StatusCode::SERVICE_UNAVAILABLE,
            "the reload pool is its own bound"
        );
        drop(a);
        drop(b);
        drop(r1);
        drop(r2);
    }

    /// The permit is held until the inner service has produced its response
    /// (which, in this origin, includes collecting the body): a second request
    /// issued while the first is still being produced is shed.
    #[tokio::test]
    async fn the_permit_is_held_until_the_response_is_produced() {
        const QUEUE_WAIT: Duration = Duration::from_millis(20);
        let (entered_tx, entered_rx) = tokio::sync::oneshot::channel::<()>();
        let entered_tx = Arc::new(std::sync::Mutex::new(Some(entered_tx)));
        let inner = tower::service_fn(move |_req: Request<Body>| {
            let entered_tx = Arc::clone(&entered_tx);
            async move {
                if let Some(tx) = entered_tx.lock().expect("tx").take() {
                    let _ = tx.send(());
                }
                // A response that never resolves (still "producing"), so the
                // permit is held for the whole test.
                std::future::pending::<Result<Response<Body>, Infallible>>().await
            }
        });
        let mut svc = tower::Layer::layer(&BudgetLimitLayer::new(1, 1, QUEUE_WAIT), inner);
        let req = || {
            Request::builder()
                .uri("/cam1/media.m3u8")
                .body(Body::empty())
                .unwrap()
        };

        let first = tokio::spawn({
            let mut svc = svc.clone();
            async move { svc.call(req()).await }
        });
        // HANDSHAKE: the first request entered the inner service (holds the
        // permit).
        tokio::time::timeout(Duration::from_secs(10), entered_rx)
            .await
            .expect("the first request must reach the inner service")
            .expect("the handshake sender must not be dropped");

        let resp = tokio::time::timeout(Duration::from_secs(10), svc.call(req()))
            .await
            .expect("the second request must not hang")
            .expect("infallible");
        assert_eq!(
            resp.status(),
            axum::http::StatusCode::SERVICE_UNAVAILABLE,
            "a second request must be shed while the first still holds its permit"
        );
        first.abort();
    }

    /// The permit covers the whole response, body included: while a streamed
    /// response is still open its permit stays taken (a second request is
    /// shed); once the body ends it is released.
    #[tokio::test]
    async fn the_permit_is_held_until_the_response_body_ends() {
        use axum::Router;
        use axum::routing::get;
        use tower::ServiceExt;

        let (tx, rx) = tokio::sync::mpsc::channel::<axum::body::Bytes>(4);
        let rx = Arc::new(std::sync::Mutex::new(Some(rx)));
        let app = Router::new()
            .route(
                "/stream",
                get(move || {
                    let rx = rx.lock().unwrap().take().expect("one streaming request");
                    async move {
                        Body::from_stream(futures_util::stream::unfold(rx, |mut rx| async move {
                            rx.recv().await.map(|c| (Ok::<_, Infallible>(c), rx))
                        }))
                    }
                }),
            )
            .route("/fast", get(|| async { "ok" }))
            .layer(BudgetLimitLayer::new(1, 1, Duration::from_millis(50)));
        let req = |path: &str| Request::builder().uri(path).body(Body::empty()).unwrap();

        tx.send(axum::body::Bytes::from_static(b"chunk"))
            .await
            .unwrap();
        let streaming = app.clone().oneshot(req("/stream")).await.unwrap();
        assert_eq!(streaming.status(), axum::http::StatusCode::OK);

        let shed = app.clone().oneshot(req("/fast")).await.unwrap();
        assert_eq!(
            shed.status(),
            axum::http::StatusCode::SERVICE_UNAVAILABLE,
            "the streaming response still holds the only permit"
        );

        drop(tx);
        let body = tokio::time::timeout(
            Duration::from_secs(10),
            axum::body::to_bytes(streaming.into_body(), usize::MAX),
        )
        .await
        .expect("body ends once the producer is done")
        .unwrap();
        assert_eq!(&body[..], b"chunk");

        let after = app.oneshot(req("/fast")).await.unwrap();
        assert_eq!(
            after.status(),
            axum::http::StatusCode::OK,
            "permit released at body end"
        );
    }

    /// A client that disconnects mid-stream drops the response body: the
    /// permit it held must come back (the producer is still open, so the body
    /// never ends by itself).
    #[tokio::test]
    async fn dropping_the_response_body_mid_stream_releases_the_permit() {
        use axum::Router;
        use axum::routing::get;
        use tower::ServiceExt;

        let (tx, rx) = tokio::sync::mpsc::channel::<axum::body::Bytes>(4);
        let rx = Arc::new(std::sync::Mutex::new(Some(rx)));
        let app = Router::new()
            .route(
                "/stream",
                get(move || {
                    let rx = rx.lock().unwrap().take().expect("one streaming request");
                    async move {
                        Body::from_stream(futures_util::stream::unfold(rx, |mut rx| async move {
                            rx.recv().await.map(|c| (Ok::<_, Infallible>(c), rx))
                        }))
                    }
                }),
            )
            .route("/fast", get(|| async { "ok" }))
            .layer(BudgetLimitLayer::new(1, 1, Duration::from_millis(50)));
        let req = |path: &str| Request::builder().uri(path).body(Body::empty()).unwrap();
        tx.send(axum::body::Bytes::from_static(b"chunk"))
            .await
            .unwrap();
        let streaming = app.clone().oneshot(req("/stream")).await.unwrap();
        let shed = app.clone().oneshot(req("/fast")).await.unwrap();
        assert_eq!(
            shed.status(),
            axum::http::StatusCode::SERVICE_UNAVAILABLE,
            "permit held"
        );

        // The client goes away with the stream still open (`tx` alive).
        let mut stream = streaming.into_body().into_data_stream();
        let first = futures_util::StreamExt::next(&mut stream)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(&first[..], b"chunk");
        drop(stream);

        let after = app.oneshot(req("/fast")).await.unwrap();
        assert_eq!(
            after.status(),
            axum::http::StatusCode::OK,
            "permit returned on drop"
        );
        drop(tx);
    }

    /// A body that never produces a frame is failed once the idle-write
    /// timeout passes, so a client that requests a resource and never reads
    /// it cannot hold the connection (and its permit) indefinitely (audit 20
    /// finding 7). MUTATION VERIFIED: not wrapping the body at all makes the
    /// `to_bytes` call below wait until the outer bound, so the test fails on
    /// the old shape.
    #[tokio::test]
    async fn a_response_body_that_stops_making_progress_is_failed() {
        const IDLE: Duration = Duration::from_millis(20);
        const OUTER_BOUND: Duration = Duration::from_secs(5);

        struct PendingBody;
        impl http_body::Body for PendingBody {
            type Data = Bytes;
            type Error = Infallible;
            fn poll_frame(
                self: Pin<&mut Self>,
                _cx: &mut Context<'_>,
            ) -> Poll<Option<Result<Frame<Bytes>, Infallible>>> {
                Poll::Pending
            }
        }

        let inner = tower::service_fn(|_req: Request<Body>| {
            std::future::ready(Ok::<_, Infallible>(Response::new(Body::new(PendingBody))))
        });
        let layer =
            BudgetLimitLayer::new(4, 1, Duration::from_millis(20)).with_idle_write_timeout(IDLE);
        let mut svc = tower::Layer::layer(&layer, inner);
        let req = || {
            Request::builder()
                .uri("/cam1/media.m3u8")
                .body(Body::empty())
                .unwrap()
        };
        let resp = svc.call(req()).await.expect("infallible");
        let err = tokio::time::timeout(
            OUTER_BOUND,
            axum::body::to_bytes(resp.into_body(), usize::MAX),
        )
        .await
        .expect("the stalled body must fail rather than hang")
        .expect_err("a body with no progress is an error");
        assert!(
            err.to_string().contains("idle write timeout"),
            "the error names the stall: {err}"
        );
    }
    /// #4953: one source IP may hold only its share of the ordinary budget.
    /// Saturating that share must shed the same peer while another peer still
    /// gets a response, even when the global pool has free permits.
    #[tokio::test]
    async fn a_peer_past_its_share_is_shed_while_another_peer_is_served() {
        const BOUND: usize = 3;
        const PER_IP: usize = 2;
        let inner = tower::service_fn(|_req: Request<Body>| {
            std::future::ready(Ok::<_, Infallible>(Response::new(Body::empty())))
        });
        let layer = BudgetLimitLayer::new(BOUND, 1, Duration::from_millis(20))
            .with_max_per_peer(PER_IP)
            .with_idle_write_timeout(Duration::from_secs(30));
        let mut svc = tower::Layer::layer(&layer, inner);
        let request = |ip: [u8; 4]| {
            let mut req = Request::builder()
                .uri("/cam1/media.m3u8")
                .body(Body::empty())
                .unwrap();
            req.extensions_mut()
                .insert(ConnectInfo(std::net::SocketAddr::new(
                    std::net::IpAddr::V4(std::net::Ipv4Addr::new(ip[0], ip[1], ip[2], ip[3])),
                    1234,
                )));
            req
        };

        let held_a = svc.call(request([10, 0, 0, 1])).await.expect("infallible");
        let held_b = svc.call(request([10, 0, 0, 1])).await.expect("infallible");
        assert_eq!(held_a.status(), axum::http::StatusCode::OK);
        assert_eq!(held_b.status(), axum::http::StatusCode::OK);

        // An over-share request must wait WITHOUT holding the last global
        // permit: a peer that floods past its share cannot make other peers
        // queue behind it.
        let mut flood_svc = svc.clone();
        let flood = tokio::spawn(async move {
            let mut req = Request::builder()
                .uri("/cam1/media.m3u8")
                .body(Body::empty())
                .unwrap();
            req.extensions_mut()
                .insert(ConnectInfo(std::net::SocketAddr::new(
                    std::net::IpAddr::V4(std::net::Ipv4Addr::new(10, 0, 0, 1)),
                    1234,
                )));
            flood_svc.call(req).await.expect("infallible").status()
        });
        for _ in 0..20 {
            tokio::task::yield_now().await;
        }
        let started = tokio::time::Instant::now();
        let other = svc.call(request([10, 0, 0, 2])).await.expect("infallible");
        let waited = started.elapsed();
        assert_eq!(
            other.status(),
            axum::http::StatusCode::OK,
            "another peer must still be served"
        );
        assert!(
            waited < Duration::from_millis(10),
            "peer B waited {waited:?}; global permits must not be held by peer A's overflow"
        );
        assert_eq!(
            flood.await.expect("flood task"),
            axum::http::StatusCode::SERVICE_UNAVAILABLE
        );
    }

    /// #4953: IPv6 peers share the /64 prefix, so changing the interface id
    /// cannot evade the per-peer share; a different prefix is another peer.
    #[tokio::test]
    async fn ipv6_peers_share_their_64_bit_prefix() {
        const BOUND: usize = 8;
        const PER_IP: usize = 2;
        let inner = tower::service_fn(|_req: Request<Body>| {
            std::future::ready(Ok::<_, Infallible>(Response::new(Body::empty())))
        });
        let layer = BudgetLimitLayer::new(BOUND, 1, Duration::from_millis(20))
            .with_max_per_peer(PER_IP)
            .with_idle_write_timeout(Duration::from_secs(30));
        let mut svc = tower::Layer::layer(&layer, inner);
        let request = |prefix_group: u16, interface_id: u16| {
            let mut req = Request::builder()
                .uri("/cam1/media.m3u8")
                .body(Body::empty())
                .unwrap();
            req.extensions_mut()
                .insert(ConnectInfo(std::net::SocketAddr::new(
                    std::net::IpAddr::V6(std::net::Ipv6Addr::new(
                        0x2001,
                        0xdb8,
                        1,
                        prefix_group,
                        0,
                        0,
                        0,
                        interface_id,
                    )),
                    1234,
                )));
            req
        };

        let held_a = svc.call(request(2, 1)).await.expect("infallible");
        let held_b = svc.call(request(2, 2)).await.expect("infallible");
        assert_eq!(held_a.status(), axum::http::StatusCode::OK);
        assert_eq!(held_b.status(), axum::http::StatusCode::OK);
        let shed = svc.call(request(2, 3)).await.expect("infallible");
        assert_eq!(
            shed.status(),
            axum::http::StatusCode::SERVICE_UNAVAILABLE,
            "another address in the same /64 must share the peer budget"
        );
        let other = svc.call(request(3, 4)).await.expect("infallible");
        assert_eq!(
            other.status(),
            axum::http::StatusCode::OK,
            "a different /64 is a different peer"
        );
    }

    /// #4953: a body that finishes before the watchdog task first runs must
    /// not leave that task sleeping for the whole idle timeout.
    #[tokio::test]
    async fn a_fast_response_leaves_no_watchdog_task_behind() {
        const IDLE: Duration = Duration::from_secs(30);
        let alive = Arc::new(AtomicUsize::new(0));
        let inner = tower::service_fn(|_req: Request<Body>| {
            std::future::ready(Ok::<_, Infallible>(Response::new(Body::empty())))
        });
        let layer =
            BudgetLimitLayer::new(4, 1, Duration::from_millis(20)).with_idle_write_timeout(IDLE);
        let mut svc = tower::Layer::layer(&layer, inner);
        let mut req = Request::builder()
            .uri("/cam1/media.m3u8")
            .body(Body::empty())
            .unwrap();
        req.extensions_mut()
            .insert(WatchdogCounter(Arc::clone(&alive)));
        let resp = svc.call(req).await.expect("infallible");
        drop(resp);
        for _ in 0..100 {
            if alive.load(Ordering::Acquire) == 0 {
                return;
            }
            tokio::task::yield_now().await;
        }
        assert_eq!(
            alive.load(Ordering::Acquire),
            0,
            "a completed response left an idle watchdog task behind"
        );
    }

    /// #4953: the idle deadline must end the whole connection, not merely
    /// free the permits: a body hyper never polls would otherwise keep its
    /// pinned bytes alive in the transport buffer.
    #[tokio::test]
    async fn a_stalled_response_cancels_its_connection() {
        struct PendingBody;
        impl http_body::Body for PendingBody {
            type Data = Bytes;
            type Error = Infallible;
            fn poll_frame(
                self: Pin<&mut Self>,
                _cx: &mut Context<'_>,
            ) -> Poll<Option<Result<Frame<Bytes>, Infallible>>> {
                Poll::Pending
            }
        }
        let inner = tower::service_fn(|_req: Request<Body>| {
            std::future::ready(Ok::<_, Infallible>(Response::new(Body::new(PendingBody))))
        });
        let layer = BudgetLimitLayer::new(4, 1, Duration::from_millis(20))
            .with_idle_write_timeout(Duration::from_millis(20));
        let mut svc = tower::Layer::layer(&layer, inner);
        let shutdown = ConnectionShutdown::new();
        let mut req = Request::builder()
            .uri("/cam1/media.m3u8")
            .body(Body::empty())
            .unwrap();
        req.extensions_mut().insert(shutdown.clone());
        let _held = svc.call(req).await.expect("infallible");
        tokio::time::timeout(Duration::from_millis(300), shutdown.cancelled())
            .await
            .expect("a stalled response must end its connection");
    }
    /// #4954: a request future dropped before it produced a response (the
    /// client reset the stream while it waited) must release its stream count,
    /// or the connection's h2 idle close never fires.
    #[tokio::test]
    async fn a_request_dropped_before_its_response_releases_its_stream() {
        let activity = Arc::new(AtomicIsize::new(0));
        let inner = tower::service_fn(|_req: Request<Body>| {
            std::future::pending::<Result<Response<Body>, Infallible>>()
        });
        let mut svc =
            WithConnectionShutdown::new(inner, ConnectionShutdown::new(), Arc::clone(&activity));
        let future = svc.call(
            Request::builder()
                .uri("/cam1/media.m3u8")
                .body(Body::empty())
                .unwrap(),
        );
        assert_eq!(
            activity.load(Ordering::Acquire),
            1,
            "a pending request is an open stream"
        );
        drop(future);
        assert_eq!(
            activity.load(Ordering::Acquire),
            0,
            "a request dropped before its response closes its stream"
        );
    }
    /// #4954: active streams are counted by the response body's lifetime, so
    /// a long download keeps the connection alive until it finishes.
    #[tokio::test]
    async fn an_active_stream_is_counted_until_its_body_is_dropped() {
        let activity = Arc::new(AtomicIsize::new(0));
        let inner = tower::service_fn(|_req: Request<Body>| {
            std::future::ready(Ok::<_, Infallible>(Response::new(Body::empty())))
        });
        let mut svc =
            WithConnectionShutdown::new(inner, ConnectionShutdown::new(), Arc::clone(&activity));
        let response = svc
            .call(
                Request::builder()
                    .uri("/cam1/media.m3u8")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .expect("infallible");
        assert_eq!(
            activity.load(Ordering::Acquire),
            1,
            "a live response is an open stream"
        );
        drop(response);
        assert_eq!(
            activity.load(Ordering::Acquire),
            0,
            "a completed response closes its stream"
        );
    }
}
