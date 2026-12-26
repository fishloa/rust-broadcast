//! DASH-IF Live Media Ingest (Interface-1) HTTP listener (increment P2b-1).

use std::convert::Infallible;
use std::sync::Arc;

use parking_lot::Mutex;

use axum::Router;
use axum::extract::State;
use axum::http::{Method, Request, StatusCode};
use axum::response::IntoResponse;
use broadcast_core::stage::{self, Demand, Stage};
use bytes::{Buf as _, Bytes};
use media_plane::ingress::{HandshakePolicy, IngestSession, SessionEvent};
use media_plane::trunk::TrunkConfig;
use tokio::net::TcpListener;
use tokio::sync::{OwnedSemaphorePermit, Semaphore, mpsc, oneshot};
use tokio_util::sync::CancellationToken;

use crate::error::MultimuxError;
use crate::origin;
use crate::route::RouteHandle;
use crate::source::DriverProgress;
use dash_runtime::ingest::session::SessionError;
use dash_runtime::ingest::takeover::{Offer, Posted, Successor, Takeover, TakeoverTimings};
use dash_runtime::ingest::{
    DashifIngestConfig, DashifIngestSession, IngestError, IngestObject, ManifestFormat, ObjectKind,
    SegmentHandle, SegmentStart, Timeline,
};
use dash_runtime::ingest::{ManifestGrouping, RequestMeta, classify};

use media_plane::ingress::IngestDriver;

/// Bounded channel between HTTP handlers and the per-publishing-point pump.
const CHANNEL_CAPACITY: usize = 64;

/// Default per-object body timeout of a published object.
/// Hard cap on one ingested object's body unless the route sets one.
pub(crate) const DEFAULT_MAX_OBJECT_BYTES: usize = 64 * 1024 * 1024;
const DEFAULT_MAX_BUFFERED_OBJECT_BYTES: usize = 8 * 1024 * 1024;
pub(crate) const DEFAULT_BUFFERED_BUDGET_BYTES: usize = 64 * 1024 * 1024;
const DEFAULT_MAX_BUFFERED_SAMPLES: usize = 64;
const DEFAULT_MAX_READ_BYTES: usize = 65_536;

fn default_ingest() -> DashifIngestConfig {
    DashifIngestConfig::new(
        dash_runtime::ingest::DashifIngestLimits::for_profile(broadcast_core::Profile::Headend)
            .with_max_object_bytes(DEFAULT_MAX_OBJECT_BYTES)
            .with_max_buffered_object_bytes(DEFAULT_MAX_BUFFERED_OBJECT_BYTES)
            .with_buffered_budget_bytes(DEFAULT_BUFFERED_BUDGET_BYTES)
            .with_max_buffered_samples(DEFAULT_MAX_BUFFERED_SAMPLES)
            .with_max_read_bytes(DEFAULT_MAX_READ_BYTES),
        isobmff::Limits::for_profile(broadcast_core::Profile::Server),
        broadcast_client::Config::for_profile(
            broadcast_core::Profile::Server,
            broadcast_client::SourceKind::Auto,
        )
        .dash_limits,
    )
}

/// How long the running source must have been silent before one with other
/// settings may take its place: the library's preset. It also bounds how long
/// a connection that died without closing holds it, as a route has no
/// `body_timeout_secs` unless its configuration sets one.
const DEFAULT_TAKEOVER: TakeoverTimings =
    TakeoverTimings::for_profile(broadcast_core::Profile::Server);

const DEFAULT_BODY_TIMEOUT: tokio::time::Duration = tokio::time::Duration::from_secs(30);

/// A job handed from an HTTP handler to the pump task.
enum Job {
    /// Buffered (non-segment) object: whole body at once.
    Whole {
        kind: dash_runtime::ingest::ObjectKind,
        bytes: Bytes,
        resp: oneshot::Sender<Result<(), SessionError>>,
    },
    /// Start a streamed segment (P3b).
    Begin {
        kind: dash_runtime::ingest::ObjectKind,
        upload: u64,
        resp: oneshot::Sender<Result<(), SessionError>>,
    },
    /// One body frame of an in-progress segment.
    Chunk {
        rep_id: String,
        upload: u64,
        bytes: Bytes,
        resp: oneshot::Sender<Result<(), SessionError>>,
    },
    /// Finalise an in-progress segment.
    Finish {
        rep_id: String,
        upload: u64,
        resp: oneshot::Sender<Result<(), SessionError>>,
    },
    /// Discard the partial remainder of one upload; a newer upload of the same
    /// representation is left alone.
    Abort { rep_id: String, upload: u64 },
}

/// The outcome of awaiting a pump reply.
enum Reply<T> {
    /// The pump answered.
    Got(T),
    /// The body deadline elapsed before the pump answered.
    Timeout,
    /// The pump dropped the reply sender.
    Closed,
}

/// Await one pump reply under the route's body deadline.
async fn wait_reply<T>(
    rx: oneshot::Receiver<T>,
    deadline: Option<tokio::time::Duration>,
) -> Reply<T> {
    match deadline {
        Some(d) => match tokio::time::timeout(d, rx).await {
            Ok(Ok(v)) => Reply::Got(v),
            Ok(Err(_)) => Reply::Closed,
            Err(_) => Reply::Timeout,
        },
        None => match rx.await {
            Ok(v) => Reply::Got(v),
            Err(_) => Reply::Closed,
        },
    }
}

/// The open uploads of the pump, one per representation, each under the id of
/// the request that began it.
struct Uploads<H> {
    open: std::collections::HashMap<String, (u64, H)>,
}

impl<H> Uploads<H> {
    fn new() -> Self {
        Self {
            open: std::collections::HashMap::new(),
        }
    }

    fn is_open(&self, rep_id: &str) -> bool {
        self.open.contains_key(rep_id)
    }

    fn insert(&mut self, rep_id: String, upload: u64, handle: H) {
        self.open.insert(rep_id, (upload, handle));
    }

    fn get_mut(&mut self, rep_id: &str, upload: u64) -> Option<&mut H> {
        match self.open.get_mut(rep_id) {
            Some((id, handle)) if *id == upload => Some(handle),
            _ => None,
        }
    }

    fn take(&mut self, rep_id: &str, upload: u64) -> Option<H> {
        match self.open.get(rep_id) {
            Some((id, _)) if *id == upload => self.open.remove(rep_id).map(|(_, h)| h),
            _ => None,
        }
    }
}

/// Relinquishes an upload when the handler future ends before `Finish` was
/// answered: dropped (a publisher disconnect), or timed out waiting for the pump.
/// Made before `Begin` is queued, so no window is left between queueing and
/// the reply.
struct SegmentGuard {
    tx: mpsc::Sender<Job>,
    rep_id: String,
    upload: u64,
    armed: bool,
}

impl SegmentGuard {
    fn new(tx: mpsc::Sender<Job>, rep_id: String, upload: u64) -> Self {
        Self {
            tx,
            rep_id,
            upload,
            armed: true,
        }
    }

    fn disarm(&mut self) {
        self.armed = false;
    }
}

impl Drop for SegmentGuard {
    fn drop(&mut self) {
        if self.armed {
            let job = Job::Abort {
                rep_id: self.rep_id.clone(),
                upload: self.upload,
            };
            if let Err(mpsc::error::TrySendError::Full(job)) = self.tx.try_send(job)
                && let Ok(runtime) = tokio::runtime::Handle::try_current()
            {
                let tx = self.tx.clone();
                runtime.spawn(async move {
                    let _ = tx.send(job).await;
                });
            }
        }
    }
}

/// One DASH-IF ingest route.
pub struct DashifIngestRoute {
    name: String,
    listen: String,
    prebound: Mutex<Option<TcpListener>>,
    publishing_point: String,
    timeouts: broadcast_net::timeouts::Timeouts,
    auth: Option<Arc<broadcast_auth::Verifier>>,
    ingest: DashifIngestConfig,
    body_timeout: Option<tokio::time::Duration>,
    takeover: TakeoverTimings,
}

impl std::fmt::Debug for DashifIngestRoute {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DashifIngestRoute")
            .field("name", &self.name)
            .field("listen", &self.listen)
            .field("publishing_point", &self.publishing_point)
            .field("ingest", &self.ingest)
            .field("body_timeout", &self.body_timeout)
            .field("takeover", &self.takeover)
            .finish()
    }
}

impl DashifIngestRoute {
    /// Builds a DASH-IF ingest route bound to `listen` with the given route name and publishing point.
    pub fn new(
        name: impl Into<String>,
        listen: impl Into<String>,
        publishing_point: impl Into<String>,
    ) -> Self {
        DashifIngestRoute {
            name: name.into(),
            listen: listen.into(),
            prebound: Mutex::new(None),
            publishing_point: publishing_point.into(),
            timeouts: crate::source::default_timeouts(),
            auth: None,
            ingest: default_ingest(),
            body_timeout: Some(DEFAULT_BODY_TIMEOUT),
            takeover: DEFAULT_TAKEOVER,
        }
    }

    /// Builds a DASH-IF ingest route from a listener already bound by the caller.
    pub fn with_listener(
        name: impl Into<String>,
        listener: TcpListener,
        publishing_point: impl Into<String>,
    ) -> Self {
        let listen = listener
            .local_addr()
            .map(|a| a.to_string())
            .unwrap_or_else(|_| "127.0.0.1:0".to_string());
        DashifIngestRoute {
            name: name.into(),
            listen,
            prebound: Mutex::new(Some(listener)),
            publishing_point: publishing_point.into(),
            timeouts: crate::source::default_timeouts(),
            auth: None,
            ingest: default_ingest(),
            body_timeout: Some(DEFAULT_BODY_TIMEOUT),
            takeover: DEFAULT_TAKEOVER,
        }
    }

    #[must_use]
    /// Replaces the timeouts applied to this route's HTTP requests.
    pub fn with_timeouts(mut self, timeouts: broadcast_net::timeouts::Timeouts) -> Self {
        self.timeouts = timeouts;
        self
    }

    #[must_use]
    /// Replaces the verifier used to authenticate ingest requests; `None` leaves the route open.
    pub fn with_auth(mut self, auth: Option<Arc<broadcast_auth::Verifier>>) -> Self {
        self.auth = auth;
        self
    }

    #[must_use]
    /// Sets the largest single object this route accepts from an ingest request.
    pub fn with_max_object_bytes(mut self, n: usize) -> Self {
        self.ingest = self.ingest.with_max_object_bytes(n);
        self
    }

    /// The cap on one buffered (non-segment) object.
    #[must_use]
    pub fn with_max_buffered_object_bytes(mut self, n: usize) -> Self {
        self.ingest = self.ingest.with_max_buffered_object_bytes(n);
        self
    }

    /// The bytes of buffered objects this route holds at once.
    #[must_use]
    pub fn with_buffered_budget_bytes(mut self, n: usize) -> Self {
        self.ingest = self.ingest.with_buffered_budget_bytes(n);
        self
    }

    #[must_use]
    /// Sets the body-read timeout; `None` leaves the request without one.
    pub fn with_body_timeout(mut self, t: Option<tokio::time::Duration>) -> Self {
        self.body_timeout = t;
        self
    }

    /// How long the running source must have been silent before another
    /// presentation may take its place.
    #[must_use]
    pub fn with_takeover_timings(mut self, takeover: TakeoverTimings) -> Self {
        self.takeover = takeover;
        self
    }

    fn take_listener(&self) -> std::io::Result<TcpListener> {
        if let Some(l) = self.prebound.lock().take() {
            return Ok(l);
        }
        let std_listener = std::net::TcpListener::bind(&self.listen)?;
        std_listener.set_nonblocking(true)?;
        tokio::net::TcpListener::from_std(std_listener)
    }
}

/// Wraps [`DashifIngestSession`] so a per-request protocol error (a 400/412/…
/// answer for ONE POST) is handed back to the HTTP handler instead of failing
/// the `IngestDriver`: a driver treats any `Stage::feed` error as the end of
/// the session, which would let one bad request from one sender poison the
/// whole publishing point.
struct TolerantSession {
    inner: DashifIngestSession,
    last_error: Option<SessionError>,
}

impl TolerantSession {
    fn new(config: DashifIngestConfig) -> Self {
        TolerantSession {
            inner: DashifIngestSession::new(config),
            last_error: None,
        }
    }

    /// The error of the most recent `feed` or `on_deadline`, if it failed (cleared by this
    /// call).
    fn take_last_error(&mut self) -> Option<SessionError> {
        self.last_error.take()
    }
}

impl Stage for TolerantSession {
    type In<'a> = IngestObject<'a>;
    type Out = SessionEvent;
    type Error = Infallible;

    fn feed(&mut self, input: IngestObject<'_>, now: stage::Instant) -> Result<(), Infallible> {
        self.last_error = self.inner.feed(input, now).err();
        Ok(())
    }

    fn poll(&mut self) -> Option<SessionEvent> {
        self.inner.poll()
    }

    fn finish(&mut self) -> Result<(), Infallible> {
        // The inner `finish` is infallible in practice; a failure is not a
        // per-request error and has no request to answer.
        let _ = self.inner.finish();
        Ok(())
    }

    fn next_deadline(&self) -> Option<stage::Instant> {
        self.inner.next_deadline()
    }

    fn on_deadline(&mut self, now: stage::Instant) -> Result<(), Self::Error> {
        self.last_error = self.inner.on_deadline(now).err();
        Ok(())
    }

    fn demand(&self) -> Demand {
        self.inner.demand()
    }
}

impl IngestSession for TolerantSession {
    type Request = Infallible;
}

/// Why reading a request body stopped.
pub(crate) enum ReadBodyError {
    /// More than the cap.
    TooLarge,
    /// The route's buffered-bytes budget is spent by other requests.
    OverBudget,
    /// The client's body failed or was cut short.
    Broken,
}

/// How much of a refused request's body this route reads and discards before
/// it closes the connection.
const REFUSED_DRAIN_BYTES: usize = 8 * 1024 * 1024;

/// How long the route waits for those bytes to arrive.
const REFUSED_DRAIN_TIME: tokio::time::Duration = tokio::time::Duration::from_secs(1);

/// Read and discard whatever a refused request has left of its body, bounded
/// in bytes and time.
///
/// Closing a connection that still has unread request body resets it, and the
/// reset discards the answer the client has not read yet: a refused upload
/// then never learns why it was refused. Draining first means the answer is
/// followed by an orderly close. A client that keeps sending past either
/// bound is cut off.
pub(crate) async fn discard_refused_body<B>(mut body: std::pin::Pin<&mut B>)
where
    B: http_body::Body,
{
    let start = tokio::time::Instant::now();
    let mut drained = 0usize;
    while drained < REFUSED_DRAIN_BYTES {
        let remaining = REFUSED_DRAIN_TIME.saturating_sub(start.elapsed());
        if remaining.is_zero() {
            return;
        }
        let frame = std::future::poll_fn(|cx| http_body::Body::poll_frame(body.as_mut(), cx));
        match tokio::time::timeout(remaining, frame).await {
            Ok(Some(Ok(frame))) => {
                if let Ok(data) = frame.into_data() {
                    drained = drained.saturating_add(data.remaining());
                }
            }
            Ok(Some(Err(_)) | None) | Err(_) => return,
        }
    }
}

/// The buffered bytes a request holds against its route's budget; dropping it
/// returns them.
pub(crate) struct BudgetHold(Option<OwnedSemaphorePermit>);

impl BudgetHold {
    /// Reserve `n` more bytes, or `false` when the route's budget is spent.
    fn reserve(&mut self, budget: &Arc<Semaphore>, n: usize) -> bool {
        let Ok(n) = u32::try_from(n) else {
            return false;
        };
        let Ok(more) = Arc::clone(budget).try_acquire_many_owned(n) else {
            return false;
        };
        match self.0.as_mut() {
            Some(held) => held.merge(more),
            None => self.0 = Some(more),
        }
        true
    }
}

/// Collect `body` into one buffer, refusing more than `max` bytes — checked
/// per frame, so an oversized chunked body is rejected without buffering it —
/// and more than `budget` allows across this route's concurrent requests.
/// The returned hold keeps the bytes reserved until it is dropped. A refused
/// body is drained (bounded) first, so the refusal is not lost to a reset.
pub(crate) async fn read_limited(
    body: axum::body::Body,
    max: usize,
    budget: &Arc<Semaphore>,
) -> Result<(Bytes, BudgetHold), ReadBodyError> {
    let mut buf: Vec<u8> = Vec::new();
    let hold = read_frames(body, max, budget, |data| {
        buf.extend_from_slice(&data);
        Ok(())
    })
    .await?;
    Ok((Bytes::from(buf), hold))
}

/// Hand each frame of `body` to `on_data` as it arrives, under the same
/// per-frame `max` and `budget` checks as [`read_limited`]; a refusal of
/// `on_data` ends the read like a refusal of the checks.
pub(crate) async fn read_frames<F>(
    body: axum::body::Body,
    max: usize,
    budget: &Arc<Semaphore>,
    mut on_data: F,
) -> Result<BudgetHold, ReadBodyError>
where
    F: FnMut(Bytes) -> Result<(), ReadBodyError>,
{
    let mut body = std::pin::pin!(body);
    let mut hold = BudgetHold(None);
    let mut total = 0usize;
    while let Some(frame) =
        std::future::poll_fn(|cx| http_body::Body::poll_frame(body.as_mut(), cx)).await
    {
        let frame = match frame {
            Ok(frame) => frame,
            Err(_) => return Err(ReadBodyError::Broken),
        };
        if let Ok(data) = frame.into_data() {
            let len = data.len();
            let refusal = if total.saturating_add(len) > max {
                Some(ReadBodyError::TooLarge)
            } else if !hold.reserve(budget, len) {
                Some(ReadBodyError::OverBudget)
            } else {
                on_data(data).err()
            };
            if let Some(refusal) = refusal {
                discard_refused_body(body.as_mut()).await;
                return Err(refusal);
            }
            total += len;
        }
    }
    Ok(hold)
}

#[derive(Clone)]
struct HandlerState {
    tx: mpsc::Sender<Job>,
    publishing_point: String,
    grouping: Arc<Mutex<Option<ManifestGrouping>>>,
    auth: Option<Arc<broadcast_auth::Verifier>>,
    max_object_bytes: usize,
    max_buffered_object_bytes: usize,
    buffered_budget: Arc<Semaphore>,
    body_timeout: Option<tokio::time::Duration>,
    next_upload: Arc<std::sync::atomic::AtomicU64>,
}

/// The groupings whose object names are taken beside the running session's:
/// those of the presentations that may replace it, newest first
/// ([`Takeover::groupings`]), and of the one it replaced.
#[derive(Clone, Default)]
struct OtherGroupings(Arc<Mutex<Vec<ManifestGrouping>>>);

/// What `meta` is by the object names of the running session, or else by the
/// `others`.
fn classify_request(
    meta: &RequestMeta<'_>,
    running: Option<&ManifestGrouping>,
    others: &[ManifestGrouping],
) -> Result<ObjectKind, IngestError> {
    classify(meta, running).or_else(|refusal| {
        others
            .iter()
            .find_map(|grouping| classify(meta, Some(grouping)).ok())
            .ok_or(refusal)
    })
}

/// The most manifests and headers that wait at once for the running source to
/// be known gone; one more is refused with a 5xx.
const MAX_WAITING_OBJECTS: usize = CHANNEL_CAPACITY;

/// A header that waits until the running source is known to be gone.
struct Waiting {
    posted: Posted,
    since: stage::Instant,
    until: stage::Instant,
    resp: oneshot::Sender<Result<(), SessionError>>,
}

/// One upload the pump has begun.
enum OpenSegment {
    Session(SegmentHandle),
    /// Whose segment it is depends on its first fragment
    /// ([`Takeover::is_open_question`]).
    Undecided {
        number: Option<u64>,
        time: Option<u64>,
        start: SegmentStart,
        heard: stage::Instant,
    },
}

/// The one task that owns a publishing point's session: every request reaches
/// it as a [`Job`].
struct Pump {
    config: DashifIngestConfig,
    trunk_config: TrunkConfig,
    handshake: HandshakePolicy,
    route: Arc<RouteHandle>,
    grouping: Arc<Mutex<Option<ManifestGrouping>>>,
    others: OtherGroupings,
    replaced: Option<ManifestGrouping>,
    driver: IngestDriver<TolerantSession>,
    progress: DriverProgress,
    /// In-progress segments keyed by representation id (P3b).
    uploads: Uploads<OpenSegment>,
    takeover: Takeover,
    max_silence: std::time::Duration,
    waiting: Vec<Waiting>,
    start: tokio::time::Instant,
}

impl Pump {
    fn new(
        route: &DashifIngestRoute,
        trunk_config: TrunkConfig,
        handshake: HandshakePolicy,
        route_handle: Arc<RouteHandle>,
        grouping: Arc<Mutex<Option<ManifestGrouping>>>,
        others: OtherGroupings,
    ) -> Self {
        let config = route.ingest;
        Pump {
            config,
            driver: new_driver(config, trunk_config, handshake),
            trunk_config,
            handshake,
            route: route_handle,
            grouping,
            others,
            replaced: None,
            progress: DriverProgress::new(),
            uploads: Uploads::new(),
            takeover: Takeover::new(route.takeover),
            max_silence: route.takeover.max_silence,
            waiting: Vec::new(),
            start: tokio::time::Instant::now(),
        }
    }

    fn now(&self) -> stage::Instant {
        stage::Instant::after_epoch(self.start.elapsed())
    }

    async fn run(mut self, mut rx: mpsc::Receiver<Job>) {
        loop {
            let wake = self
                .waiting
                .iter()
                .map(|w| w.until)
                .min()
                .and_then(|until| self.start.checked_add(until.since_epoch()));
            let job = match wake {
                Some(wake) => match tokio::time::timeout_at(wake, rx.recv()).await {
                    Ok(job) => job.map(Some),
                    Err(_) => Some(None),
                },
                None => rx.recv().await.map(Some),
            };
            let Some(job) = job else { return };
            if let Some(job) = job {
                self.handle(job).await;
            }
            self.retry_waiting().await;
        }
    }

    /// Let the handlers know the object names now taken; before the answer
    /// that lets the source send the next one.
    fn share_groupings(&self) {
        let mut others = self.others.0.lock();
        others.clear();
        others.extend(self.takeover.groupings().cloned());
        others.extend(self.replaced.clone());
    }

    async fn handle(&mut self, job: Job) {
        match job {
            Job::Whole { kind, bytes, resp } => {
                let posted = Posted::read(kind, bytes, &self.config);
                let now = self.now();
                self.whole(posted, now, resp).await;
            }
            Job::Begin { kind, upload, resp } => {
                let result = self.begin(kind, upload).await;
                let _ = resp.send(result);
            }
            Job::Chunk {
                rep_id,
                upload,
                bytes,
                resp,
            } => {
                let result = self.chunk(&rep_id, upload, &bytes).await;
                let _ = resp.send(result);
            }
            Job::Finish {
                rep_id,
                upload,
                resp,
            } => {
                let result = self.finish(&rep_id, upload).await;
                self.advance().await;
                let _ = resp.send(result);
            }
            Job::Abort { rep_id, upload } => self.abort(&rep_id, upload),
        }
    }

    /// Answer a manifest, header or probe, or keep it until it can be.
    async fn whole(
        &mut self,
        posted: Posted,
        since: stage::Instant,
        resp: oneshot::Sender<Result<(), SessionError>>,
    ) {
        let now = self.now();
        let offer = self.takeover.offer(&posted, since, now);
        self.share_groupings();
        let result = match offer {
            Offer::Taken => Ok(()),
            Offer::Wait(until) if self.waiting.len() < MAX_WAITING_OBJECTS => {
                self.waiting.push(Waiting {
                    posted,
                    since,
                    until,
                    resp,
                });
                return;
            }
            Offer::Wait(_) => Err(IngestError::Internal.into()),
            _ => self.feed(&posted, now).await,
        };
        let _ = resp.send(result);
    }

    /// Offer every waiting header again, oldest first.
    async fn retry_waiting(&mut self) {
        for waiting in std::mem::take(&mut self.waiting) {
            if !waiting.resp.is_closed() {
                self.whole(waiting.posted, waiting.since, waiting.resp)
                    .await;
            }
        }
    }

    async fn feed(&mut self, posted: &Posted, now: stage::Instant) -> Result<(), SessionError> {
        let object = IngestObject {
            kind: posted.kind().clone(),
            bytes: posted.body(),
        };
        self.driver.feed(object, stage::Instant::ZERO);
        let result = match self.driver.session_mut().take_last_error() {
            Some(e) => Err(e),
            None if self.driver.health().is_running() => Ok(()),
            None => Err(IngestError::Internal.into()),
        };
        if result.is_ok() {
            self.takeover.accepted(posted, now);
        }
        self.publish().await;
        result
    }

    async fn begin(&mut self, kind: ObjectKind, upload: u64) -> Result<(), SessionError> {
        let ObjectKind::Segment {
            representation_id: rep_id,
            number,
            time,
            ..
        } = kind
        else {
            return Err(IngestError::BadRequest.into());
        };
        let now = self.now();
        self.end_dead_upload(&rep_id, now);
        if self.uploads.is_open(&rep_id) {
            return Err(IngestError::SegmentInProgress.into());
        }
        if self.takeover.is_open_question(&rep_id) {
            let undecided = OpenSegment::Undecided {
                number,
                time,
                start: SegmentStart::default(),
                heard: now,
            };
            self.uploads.insert(rep_id, upload, undecided);
            return Ok(());
        }
        let handle = self
            .driver
            .session_mut()
            .inner
            .begin_segment(&rep_id, number, time)?;
        self.takeover.began(upload, &rep_id, now);
        self.uploads
            .insert(rep_id, upload, OpenSegment::Session(handle));
        self.advance().await;
        Ok(())
    }

    /// End the open upload of `rep_id` when no byte has arrived on it for
    /// [`TakeoverTimings::max_silence`]: its connection died without closing.
    fn end_dead_upload(&mut self, rep_id: &str, now: stage::Instant) {
        let Some((upload, open)) = self.uploads.open.get(rep_id) else {
            return;
        };
        let upload = *upload;
        let live = match open {
            OpenSegment::Session(_) => self.takeover.is_live(upload, now),
            OpenSegment::Undecided { heard, .. } => {
                now.saturating_duration_since(*heard) < self.max_silence
            }
        };
        if !live {
            self.abort(rep_id, upload);
        }
    }

    async fn chunk(&mut self, rep_id: &str, upload: u64, bytes: &[u8]) -> Result<(), SessionError> {
        let now = self.now();
        match self.uploads.get_mut(rep_id, upload) {
            Some(OpenSegment::Session(_)) => self.push(rep_id, upload, bytes).await,
            Some(OpenSegment::Undecided { start, heard, .. }) => {
                *heard = now;
                if start.push(bytes) || start.bytes().len() > self.config.max_buffered_object_bytes
                {
                    return self.decide(rep_id, upload).await;
                }
                Ok(())
            }
            None => Err(IngestError::Internal.into()),
        }
    }

    async fn push(&mut self, rep_id: &str, upload: u64, bytes: &[u8]) -> Result<(), SessionError> {
        let now = self.now();
        if let Some(successor) = self.takeover.going_on(upload, now) {
            self.replace(successor).await?;
            self.share_groupings();
        }
        let Some(OpenSegment::Session(handle)) = self.uploads.get_mut(rep_id, upload) else {
            return Err(IngestError::Internal.into());
        };
        let session = &mut self.driver.session_mut().inner;
        let result = session.push_segment_bytes(handle, bytes);
        self.takeover.received(upload, handle.timeline(), now);
        self.advance().await;
        result
    }

    /// Begin the segment whose start has been read, in the running session or
    /// as the first one of the next.
    async fn decide(&mut self, rep_id: &str, upload: u64) -> Result<(), SessionError> {
        let Some(OpenSegment::Undecided {
            number,
            time,
            start,
            ..
        }) = self.uploads.take(rep_id, upload)
        else {
            return Err(IngestError::Internal.into());
        };
        let now = self.now();
        let session = &self.driver.session().inner;
        let timeline: Option<Timeline> = session.timeline(rep_id, start.bytes());
        if let Some(successor) = self.takeover.segment(rep_id, timeline, now) {
            self.replace(successor).await?;
        }
        self.share_groupings();
        let handle = self
            .driver
            .session_mut()
            .inner
            .begin_segment(rep_id, number, time)?;
        self.takeover.began(upload, rep_id, now);
        self.uploads
            .insert(rep_id.to_string(), upload, OpenSegment::Session(handle));
        self.push(rep_id, upload, start.bytes()).await
    }

    async fn finish(&mut self, rep_id: &str, upload: u64) -> Result<(), SessionError> {
        if let Some(OpenSegment::Undecided { .. }) = self.uploads.get_mut(rep_id, upload) {
            let decided = self.decide(rep_id, upload).await;
            if decided.is_err() {
                self.abort(rep_id, upload);
                return decided;
            }
        }
        let Some(OpenSegment::Session(handle)) = self.uploads.take(rep_id, upload) else {
            return Err(IngestError::Internal.into());
        };
        self.takeover.ended(upload, handle.media(), self.now());
        self.driver.session_mut().inner.finish_segment(handle)
    }

    fn abort(&mut self, rep_id: &str, upload: u64) {
        if let Some(OpenSegment::Session(handle)) = self.uploads.take(rep_id, upload) {
            self.takeover.ended(upload, handle.media(), self.now());
            if let Err(error) = self.driver.session_mut().inner.abort_segment(handle) {
                tracing::warn!(%error, "dashif-ingest: aborted segment refused");
            }
        }
    }

    /// End the running session and go on with a new one: its Trunk takes the
    /// old one's place on the route once every track has its header, as a
    /// reconnecting RTMP publisher's does.
    async fn replace(&mut self, successor: Successor) -> Result<(), SessionError> {
        tracing::info!(
            route = self.route.name(),
            tracks = successor.tracks.len(),
            "dashif-ingest: the source started again with other tracks or headers; \
             a new session replaces the old one"
        );
        self.driver.finish();
        self.publish().await;
        crate::source::release_route(&self.driver, &self.route);
        self.replaced = self.driver.session().inner.grouping();
        self.driver = new_driver(self.config, self.trunk_config, self.handshake);
        self.progress = DriverProgress::new();

        let session = &mut self.driver.session_mut().inner;
        let mut feed =
            |kind, bytes: &Bytes| session.feed(IngestObject { kind, bytes }, stage::Instant::ZERO);
        feed(
            ObjectKind::Manifest(ManifestFormat::Dash),
            &successor.manifest,
        )?;
        for (representation_id, header) in successor.tracks {
            feed(ObjectKind::Header { representation_id }, &header)?;
        }
        self.uploads.open.retain(|_, (upload, open)| match open {
            OpenSegment::Session(handle) => {
                successor.uploads.contains(upload) && session.resume_segment(handle).is_ok()
            }
            OpenSegment::Undecided { .. } => true,
        });
        self.advance().await;
        Ok(())
    }

    /// Hand on what a call made straight on the session queued.
    async fn advance(&mut self) {
        self.driver.feed(
            IngestObject {
                kind: ObjectKind::Probe,
                bytes: &[],
            },
            stage::Instant::ZERO,
        );
        self.publish().await;
    }

    async fn publish(&mut self) {
        if let Some(grouping) = self.driver.session().inner.grouping() {
            *self.grouping.lock() = Some(grouping);
        }
        crate::source::advance_route(&mut self.driver, &self.route, &mut self.progress).await;
    }
}

fn new_driver(
    config: DashifIngestConfig,
    trunk_config: TrunkConfig,
    handshake: HandshakePolicy,
) -> IngestDriver<TolerantSession> {
    IngestDriver::new(
        TolerantSession::new(config),
        crate::source::base_ingest_config(handshake).with_trunk(trunk_config),
    )
}

/// Serves the DASH-IF ingest route until the listener fails or the host abandons the task.
pub async fn run_dashif_ingest(
    route: &DashifIngestRoute,
    trunk_config: TrunkConfig,
    handshake: HandshakePolicy,
    route_handle: &Arc<RouteHandle>,
) -> MultimuxError {
    let listener = match route.take_listener() {
        Ok(l) => l,
        Err(e) => {
            return MultimuxError::Connect {
                reason: format!("bind: {e}"),
            };
        }
    };

    let (tx, rx) = mpsc::channel::<Job>(CHANNEL_CAPACITY);
    let grouping = Arc::new(Mutex::new(None::<ManifestGrouping>));
    let others = OtherGroupings::default();

    let cancel = CancellationToken::new();
    let pump = Pump::new(
        route,
        trunk_config,
        handshake,
        Arc::clone(route_handle),
        Arc::clone(&grouping),
        others.clone(),
    );
    let pump_handle = tokio::spawn(pump.run(rx));

    let state = HandlerState {
        tx: tx.clone(),
        publishing_point: route.publishing_point.clone(),
        grouping: Arc::clone(&grouping),
        auth: route.auth.clone(),
        max_object_bytes: route.ingest.max_object_bytes,
        max_buffered_object_bytes: route.ingest.max_buffered_object_bytes,
        buffered_budget: Arc::new(Semaphore::new(route.ingest.buffered_budget_bytes)),
        body_timeout: route.body_timeout,
        next_upload: Arc::new(std::sync::atomic::AtomicU64::new(0)),
    };

    let app = Router::new()
        .fallback(dashif_handler)
        .layer(axum::Extension(others))
        .with_state(state);
    let app = app.layer(tower_http::decompression::RequestDecompressionLayer::new());

    let serve_res = origin::serve_hyper_util(listener, app, cancel.clone()).await;
    pump_handle.abort();
    let _ = serve_res;
    MultimuxError::Connect {
        reason: "dashif ingest listener stopped".into(),
    }
}

/// What the method, prefix and declared-length checks make of one request.
enum Admission {
    /// Serve it: its method, and its path inside the publishing point.
    Serve(dash_runtime::ingest::IngestMethod, String),
    /// Answer it with this, without reading its body.
    Refuse(axum::response::Response),
}

/// The method and the path inside the publishing point this request carries,
/// or the answer it is refused with.
///
/// Every refusal here is decided without reading a byte of the body, so the
/// caller drains the body before it answers. Authentication comes FIRST —
/// before method, path or body handling — because no unauthenticated object
/// may be read, classified or fed.
fn admit(
    state: &HandlerState,
    req: &Request<axum::body::Body>,
    content_length: Option<u64>,
) -> Admission {
    if let Some(verifier) = &state.auth
        && let Some(resp) = crate::origin::check_output_auth(verifier, req)
    {
        return Admission::Refuse(resp);
    }

    let ingest_method = match *req.method() {
        Method::POST => dash_runtime::ingest::IngestMethod::Post,
        Method::PUT => dash_runtime::ingest::IngestMethod::Put,
        _ => {
            return Admission::Refuse(
                (
                    StatusCode::METHOD_NOT_ALLOWED,
                    [("allow", "POST, PUT")],
                    Bytes::new(),
                )
                    .into_response(),
            );
        }
    };

    let path = req.uri().path();
    let pp = state.publishing_point.as_str();
    let relative = if pp == "/" {
        if !path.starts_with('/') {
            return Admission::Refuse(StatusCode::NOT_FOUND.into_response());
        }
        path.to_string()
    } else {
        let base = pp.trim_end_matches('/');
        if path != pp && !path.starts_with(&format!("{}/", base)) {
            return Admission::Refuse(StatusCode::NOT_FOUND.into_response());
        }
        let rel = &path[pp.len()..];
        if rel.is_empty() {
            "/".to_string()
        } else {
            rel.to_string()
        }
    };

    if content_length.is_some_and(|n| n > state.max_object_bytes as u64) {
        return Admission::Refuse(StatusCode::PAYLOAD_TOO_LARGE.into_response());
    }

    let relative = if relative == "/" {
        relative
    } else {
        relative.trim_start_matches('/').to_string()
    };
    Admission::Serve(ingest_method, relative)
}

async fn dashif_handler(
    State(state): State<HandlerState>,
    req: Request<axum::body::Body>,
) -> impl IntoResponse {
    let content_length =
        headers::HeaderMapExt::typed_get::<headers::ContentLength>(req.headers()).map(|n| n.0);
    let chunked = content_length.is_none()
        && headers::HeaderMapExt::typed_get::<headers::TransferEncoding>(req.headers())
            .is_some_and(|encoding| encoding.is_chunked());

    let (ingest_method, relative) = match admit(&state, &req, content_length) {
        Admission::Serve(ingest_method, relative) => (ingest_method, relative),
        Admission::Refuse(refusal) => {
            let mut body = std::pin::pin!(req.into_body());
            discard_refused_body(body.as_mut()).await;
            return refusal;
        }
    };

    // Early classification (body assumed non-empty) to decide whether this is
    // a streamed Segment object (P3b). Non-segment objects keep the buffered path.
    let others = req
        .extensions()
        .get::<OtherGroupings>()
        .cloned()
        .unwrap_or_default();
    let others_early = others.0.lock().clone();
    let grouping_early = state.grouping.lock().clone();
    let mut early_meta = RequestMeta::new(ingest_method, &relative);
    early_meta.content_length = content_length;
    early_meta.chunked = chunked;
    let early_kind = classify_request(&early_meta, grouping_early.as_ref(), &others_early).ok();
    let segment = match early_kind {
        Some(kind @ dash_runtime::ingest::ObjectKind::Segment { .. }) => Some(kind),
        _ => None,
    };

    if let Some(kind) = segment {
        let rep_id = match &kind {
            dash_runtime::ingest::ObjectKind::Segment {
                representation_id, ..
            } => representation_id.clone(),
            // Unreachable by construction (matched above); a typed refusal
            // rather than a panic if that ever changes.
            _ => return StatusCode::INTERNAL_SERVER_ERROR.into_response(),
        };

        let timeout = state.body_timeout;
        let tx = state.tx.clone();
        // Begin (wait for its Result).
        let (btx, brx) = oneshot::channel();
        let upload = state
            .next_upload
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let begin_job = Job::Begin {
            kind: kind.clone(),
            upload,
            resp: btx,
        };
        let mut guard = SegmentGuard::new(tx.clone(), rep_id.clone(), upload);
        let begin = if tx.try_send(begin_job).is_err() {
            guard.disarm();
            Some(
                (
                    StatusCode::SERVICE_UNAVAILABLE,
                    [("retry-after", "1")],
                    Bytes::new(),
                )
                    .into_response(),
            )
        } else {
            match wait_reply(brx, timeout).await {
                Reply::Got(Ok(())) => None,
                Reply::Got(Err(SessionError::Ingest(e))) => {
                    guard.disarm();
                    Some(e.status().into_response())
                }
                Reply::Got(Err(SessionError::Demux(_))) => {
                    guard.disarm();
                    Some(StatusCode::UNSUPPORTED_MEDIA_TYPE.into_response())
                }
                Reply::Got(Err(_)) => {
                    guard.disarm();
                    Some(StatusCode::INTERNAL_SERVER_ERROR.into_response())
                }
                Reply::Timeout => Some(StatusCode::REQUEST_TIMEOUT.into_response()),
                Reply::Closed => Some(StatusCode::INTERNAL_SERVER_ERROR.into_response()),
            }
        };
        if let Some(refusal) = begin {
            drop(guard);
            let mut body = std::pin::pin!(req.into_body());
            discard_refused_body(body.as_mut()).await;
            return refusal;
        }
        // Stream the body frame by frame.
        let max = state.max_object_bytes;
        let mut body = std::pin::pin!(req.into_body());
        let start = tokio::time::Instant::now();
        let mut total: usize = 0;
        let mut read_result: Result<(), StatusCode> = Ok(());
        loop {
            let frame_fut =
                std::future::poll_fn(|cx| http_body::Body::poll_frame(body.as_mut(), cx));
            let frame_opt = if let Some(d) = timeout {
                let remaining = d.saturating_sub(start.elapsed());
                match tokio::time::timeout(remaining, frame_fut).await {
                    Ok(v) => v,
                    Err(_) => {
                        read_result = Err(StatusCode::REQUEST_TIMEOUT);
                        break;
                    }
                }
            } else {
                frame_fut.await
            };
            let Some(frame) = frame_opt else {
                break;
            };
            let frame = match frame {
                Ok(f) => f,
                Err(_) => {
                    read_result = Err(StatusCode::BAD_REQUEST);
                    break;
                }
            };
            if let Ok(data) = frame.into_data() {
                if total.saturating_add(data.len()) > max {
                    read_result = Err(StatusCode::PAYLOAD_TOO_LARGE);
                    break;
                }
                total += data.len();
                let (ctx, crx) = oneshot::channel();
                let chunk_job = Job::Chunk {
                    rep_id: rep_id.clone(),
                    upload,
                    bytes: data,
                    resp: ctx,
                };
                if tx.try_send(chunk_job).is_err() {
                    read_result = Err(StatusCode::SERVICE_UNAVAILABLE);
                    break;
                }
                let remaining = timeout.map(|d| d.saturating_sub(start.elapsed()));
                match wait_reply(crx, remaining).await {
                    Reply::Got(Ok(())) => {}
                    Reply::Got(Err(SessionError::Ingest(e))) => {
                        read_result = Err(e.status());
                        break;
                    }
                    Reply::Got(Err(SessionError::Demux(_))) => {
                        read_result = Err(StatusCode::UNSUPPORTED_MEDIA_TYPE);
                        break;
                    }
                    Reply::Got(Err(_)) => {
                        read_result = Err(StatusCode::INTERNAL_SERVER_ERROR);
                        break;
                    }
                    Reply::Timeout => {
                        read_result = Err(StatusCode::REQUEST_TIMEOUT);
                        break;
                    }
                    Reply::Closed => {
                        read_result = Err(StatusCode::INTERNAL_SERVER_ERROR);
                        break;
                    }
                }
            }
        }

        if let Err(status) = read_result {
            discard_refused_body(body.as_mut()).await;
            return status.into_response();
        }

        // Finish.
        let (ftx, frx) = oneshot::channel();
        let finish_job = Job::Finish {
            rep_id: rep_id.clone(),
            upload,
            resp: ftx,
        };
        if tx.try_send(finish_job).is_err() {
            return (
                StatusCode::SERVICE_UNAVAILABLE,
                [("retry-after", "1")],
                Bytes::new(),
            )
                .into_response();
        }
        let remaining = timeout.map(|d| d.saturating_sub(start.elapsed()));
        let reply = wait_reply(frx, remaining).await;
        if let Reply::Got(_) = &reply {
            guard.disarm();
        }
        match reply {
            Reply::Got(Ok(())) => StatusCode::OK.into_response(),
            Reply::Got(Err(SessionError::Ingest(e))) => e.status().into_response(),
            Reply::Got(Err(SessionError::Demux(_))) => {
                StatusCode::UNSUPPORTED_MEDIA_TYPE.into_response()
            }
            Reply::Got(Err(_)) => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
            Reply::Timeout => StatusCode::REQUEST_TIMEOUT.into_response(),
            Reply::Closed => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
        }
    } else {
        // Buffered path (non-segment objects).
        let body = {
            let max = state.max_object_bytes.min(state.max_buffered_object_bytes);
            let timeout = state.body_timeout;
            let fut = read_limited(req.into_body(), max, &state.buffered_budget);
            let res = if let Some(d) = timeout {
                match tokio::time::timeout(d, fut).await {
                    Ok(r) => r,
                    Err(_) => return StatusCode::REQUEST_TIMEOUT.into_response(),
                }
            } else {
                fut.await
            };
            match res {
                Ok(held) => held,
                Err(ReadBodyError::TooLarge) => {
                    return StatusCode::PAYLOAD_TOO_LARGE.into_response();
                }
                Err(ReadBodyError::OverBudget) => {
                    return (
                        StatusCode::SERVICE_UNAVAILABLE,
                        [("retry-after", "1")],
                        Bytes::new(),
                    )
                        .into_response();
                }
                Err(ReadBodyError::Broken) => return StatusCode::BAD_REQUEST.into_response(),
            }
        };
        let (body, _budget_hold) = body;
        let body_empty = body.is_empty();

        let mut meta = RequestMeta::new(ingest_method, &relative);
        meta.content_length = content_length;
        meta.chunked = chunked;
        meta.body_empty = body_empty;
        let meta = meta.with_body(&body);

        let others = others.0.lock().clone();
        let grouping = state.grouping.lock().clone();
        let kind = match classify_request(&meta, grouping.as_ref(), &others) {
            Ok(k) => k,
            Err(e) => return e.status().into_response(),
        };

        let (tx, rx) = oneshot::channel();
        let job = Job::Whole {
            kind,
            bytes: body.clone(),
            resp: tx,
        };
        if state.tx.try_send(job).is_err() {
            return (
                StatusCode::SERVICE_UNAVAILABLE,
                [("retry-after", "1")],
                Bytes::new(),
            )
                .into_response();
        }
        match rx.await {
            Ok(Ok(())) => StatusCode::OK.into_response(),
            Ok(Err(SessionError::Ingest(e))) => e.status().into_response(),
            Ok(Err(SessionError::Demux(_))) => StatusCode::UNSUPPORTED_MEDIA_TYPE.into_response(),
            Ok(Err(_)) => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
            Err(_) => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
        }
    }
}

#[cfg(all(test, feature = "whip", feature = "whep"))]
mod tests {
    use super::*;

    fn ample() -> Arc<Semaphore> {
        Arc::new(Semaphore::new(1024))
    }

    /// The tolerant wrapper forwards the inner demand exactly, so a driver
    /// asking how much input the session wants gets the real answer.
    #[test]
    fn a_tolerant_session_forwards_the_inner_demand() {
        let session = TolerantSession::new(default_ingest());
        assert_eq!(session.demand(), Demand::Next { hint: 65_536 });
    }

    /// The inner DASH-IF session has no timer of its own; the wrapper must
    /// not invent one.
    #[test]
    fn a_tolerant_session_has_no_deadline() {
        let session = TolerantSession::new(default_ingest());
        assert!(session.next_deadline().is_none());
    }

    fn body_of(frames: Vec<&'static [u8]>) -> axum::body::Body {
        axum::body::Body::from_stream(futures_util::stream::iter(
            frames
                .into_iter()
                .map(|f| Ok::<Bytes, std::io::Error>(Bytes::from_static(f))),
        ))
    }

    /// `read_limited` caps the body per frame: exactly the limit passes, one
    /// byte more is `TooLarge` — including when the body is chunked into many
    /// small frames (no `Content-Length` to pre-check).
    #[tokio::test]
    async fn read_limited_enforces_the_cap_across_frames() {
        let ok = read_limited(body_of(vec![b"abc", b"de"]), 5, &ample()).await;
        assert!(matches!(ok, Ok((ref b, _)) if b.as_ref() == b"abcde"));
        let too_big = read_limited(body_of(vec![b"abc", b"def"]), 5, &ample()).await;
        assert!(matches!(too_big, Err(ReadBodyError::TooLarge)));
        let empty = read_limited(body_of(vec![]), 5, &ample()).await;
        assert!(matches!(empty, Ok((ref b, _)) if b.is_empty()));
    }

    #[tokio::test]
    async fn read_limited_reports_a_broken_body() {
        let stream = futures_util::stream::iter(vec![
            Ok::<Bytes, std::io::Error>(Bytes::from_static(b"ab")),
            Err(std::io::Error::other("reset")),
        ]);
        let r = read_limited(axum::body::Body::from_stream(stream), 100, &ample()).await;
        assert!(matches!(r, Err(ReadBodyError::Broken)));
    }

    /// Concurrent requests share one route's budget: a body that does not fit
    /// beside the bytes another request holds is refused, and the bytes return
    /// when that request is done.
    #[tokio::test]
    async fn the_route_budget_is_shared_across_requests() {
        let budget = Arc::new(Semaphore::new(8));
        let Ok(first) = read_limited(body_of(vec![b"abcde"]), 100, &budget).await else {
            panic!("5 of 8 bytes fit");
        };
        assert_eq!(budget.available_permits(), 3);
        let second = read_limited(body_of(vec![b"abcd"]), 100, &budget).await;
        assert!(matches!(second, Err(ReadBodyError::OverBudget)));
        assert_eq!(
            budget.available_permits(),
            3,
            "a refused request holds nothing"
        );
        drop(first);
        assert_eq!(budget.available_permits(), 8);
        let third = read_limited(body_of(vec![b"abcd"]), 100, &budget).await;
        assert!(third.is_ok());
    }

    fn grouping() -> dash_runtime::ingest::ManifestGrouping {
        dash_runtime::ingest::ManifestGrouping {
            init_template: "$RepresentationID$/init.mp4".to_string(),
            media_template: "$RepresentationID$/seg-$Number$.m4s".to_string(),
            addressing: dash_runtime::ingest::Addressing::Number,
            switching_sets: vec![vec!["v1".to_string()]],
            availability_start_time: None,
            period_start: None,
        }
    }

    fn handler_state(
        tx: mpsc::Sender<Job>,
        body_timeout: Option<tokio::time::Duration>,
    ) -> HandlerState {
        HandlerState {
            tx,
            publishing_point: "/".to_string(),
            grouping: Arc::new(Mutex::new(Some(grouping()))),
            auth: None,
            max_object_bytes: 1 << 20,
            max_buffered_object_bytes: 1 << 20,
            buffered_budget: ample(),
            body_timeout,
            next_upload: Arc::new(std::sync::atomic::AtomicU64::new(0)),
        }
    }

    fn segment_request() -> Request<axum::body::Body> {
        Request::builder()
            .method(Method::PUT)
            .uri("/v1/seg-1.m4s")
            .header(axum::http::header::CONTENT_LENGTH, "4")
            .body(body_of(vec![b"abcd"]))
            .expect("request builds")
    }

    /// A publisher disconnect drops the handler future while its segment is
    /// still open; the pump must see `Job::Abort`, or every later segment for
    /// that representation is refused with `SegmentInProgress`.
    #[tokio::test]
    async fn a_dropped_handler_aborts_the_open_segment() {
        let (tx, mut rx) = mpsc::channel::<Job>(CHANNEL_CAPACITY);
        let state = handler_state(tx, None);
        let task = tokio::spawn(async move {
            dashif_handler(State(state), segment_request())
                .await
                .into_response()
        });

        let job = rx.recv().await.expect("begin job");
        let Job::Begin { resp, .. } = job else {
            panic!("expected Begin");
        };
        let _ = resp.send(Ok(()));
        let job = rx.recv().await.expect("chunk job");
        let Job::Chunk { resp, .. } = job else {
            panic!("expected Chunk");
        };
        task.abort();
        let _ = task.await;
        drop(resp);

        let Job::Abort { rep_id, .. } =
            tokio::time::timeout(tokio::time::Duration::from_secs(5), rx.recv())
                .await
                .expect("abort observed")
                .expect("channel open")
        else {
            panic!("expected Abort");
        };
        assert_eq!(rep_id, "v1");
    }

    /// An unanswered pump reply must not park the handler forever: the body
    /// deadline turns it into 408 and the open segment is aborted.
    #[tokio::test]
    async fn an_unanswered_pump_reply_times_out_and_aborts() {
        let (tx, mut rx) = mpsc::channel::<Job>(CHANNEL_CAPACITY);
        let state = handler_state(tx, Some(tokio::time::Duration::from_millis(50)));
        let task = tokio::spawn(async move {
            dashif_handler(State(state), segment_request())
                .await
                .into_response()
        });

        let job = rx.recv().await.expect("begin job");
        let Job::Begin { resp, .. } = job else {
            panic!("expected Begin");
        };
        let _ = resp.send(Ok(()));
        let job = rx.recv().await.expect("chunk job");
        let Job::Chunk { resp, .. } = job else {
            panic!("expected Chunk");
        };

        let response = tokio::time::timeout(tokio::time::Duration::from_secs(5), task)
            .await
            .expect("handler returns")
            .expect("handler joins");
        assert_eq!(response.status(), StatusCode::REQUEST_TIMEOUT);
        drop(resp);

        let Job::Abort { rep_id, .. } =
            tokio::time::timeout(tokio::time::Duration::from_secs(5), rx.recv())
                .await
                .expect("abort observed")
                .expect("channel open")
        else {
            panic!("expected Abort");
        };
        assert_eq!(rep_id, "v1");
    }

    fn apply(open: &mut Uploads<()>, job: Job) {
        match job {
            Job::Begin { kind, upload, resp } => {
                let dash_runtime::ingest::ObjectKind::Segment {
                    representation_id, ..
                } = kind
                else {
                    panic!("a segment");
                };
                if open.is_open(&representation_id) {
                    let _ = resp.send(Err(SessionError::Ingest(
                        dash_runtime::ingest::IngestError::SegmentInProgress,
                    )));
                } else {
                    open.insert(representation_id, upload, ());
                    let _ = resp.send(Ok(()));
                }
            }
            Job::Chunk {
                rep_id,
                upload,
                resp,
                ..
            } => {
                let _ = resp.send(match open.get_mut(&rep_id, upload) {
                    Some(()) => Ok(()),
                    None => Err(SessionError::Ingest(
                        dash_runtime::ingest::IngestError::Internal,
                    )),
                });
            }
            Job::Finish {
                rep_id,
                upload,
                resp,
            } => {
                let _ = resp.send(match open.take(&rep_id, upload) {
                    Some(()) => Ok(()),
                    None => Err(SessionError::Ingest(
                        dash_runtime::ingest::IngestError::Internal,
                    )),
                });
            }
            Job::Abort { rep_id, upload } => {
                open.take(&rep_id, upload);
            }
            Job::Whole { .. } => panic!("no whole object"),
        }
    }

    async fn next_job(rx: &mut mpsc::Receiver<Job>) -> Job {
        tokio::time::timeout(tokio::time::Duration::from_secs(5), rx.recv())
            .await
            .expect("a job arrives")
            .expect("channel open")
    }

    async fn settle() {
        for _ in 0..16 {
            tokio::task::yield_now().await;
        }
    }

    /// An abort of an older upload leaves the newer upload of the same
    /// representation open.
    #[test]
    fn an_abort_releases_only_its_own_upload() {
        let mut open = Uploads::new();
        open.insert("v1".to_string(), 2, ());
        assert!(open.take("v1", 1).is_none());
        assert!(open.is_open("v1"));
        assert!(open.get_mut("v1", 1).is_none());
        assert!(open.take("v1", 2).is_some());
        assert!(!open.is_open("v1"));
    }

    /// Cancelled while `Begin` is queued and the pump has not run.
    #[tokio::test(flavor = "current_thread")]
    async fn a_request_dropped_while_begin_is_queued_leaves_nothing_open() {
        let (tx, mut rx) = mpsc::channel::<Job>(CHANNEL_CAPACITY);
        let state = handler_state(tx, None);
        let task = tokio::spawn(async move {
            dashif_handler(State(state), segment_request())
                .await
                .into_response()
        });
        settle().await;
        task.abort();
        let _ = task.await;

        let mut open = Uploads::new();
        while let Ok(job) = rx.try_recv() {
            apply(&mut open, job);
        }
        assert!(!open.is_open("v1"));
    }

    /// Begin accepted by the pump and answered, then the request is dropped
    /// before the handler reads the answer.
    #[tokio::test(flavor = "current_thread")]
    async fn a_request_dropped_after_begin_was_accepted_leaves_nothing_open() {
        let (tx, mut rx) = mpsc::channel::<Job>(CHANNEL_CAPACITY);
        let state = handler_state(tx, None);
        let task = tokio::spawn(async move {
            dashif_handler(State(state), segment_request())
                .await
                .into_response()
        });
        let mut open = Uploads::new();
        apply(&mut open, next_job(&mut rx).await);
        assert!(open.is_open("v1"));
        task.abort();
        let _ = task.await;
        apply(&mut open, next_job(&mut rx).await);
        assert!(!open.is_open("v1"));
    }

    /// The reply to Begin takes longer than the body deadline: the 408 must
    /// also release the upload the pump starts later.
    #[tokio::test(flavor = "current_thread")]
    async fn a_begin_that_times_out_leaves_nothing_open() {
        let (tx, mut rx) = mpsc::channel::<Job>(CHANNEL_CAPACITY);
        let state = handler_state(tx, Some(tokio::time::Duration::from_millis(50)));
        let task = tokio::spawn(async move {
            dashif_handler(State(state), segment_request())
                .await
                .into_response()
        });
        let begin = next_job(&mut rx).await;
        let response = task.await.expect("handler joins");
        assert_eq!(response.status(), StatusCode::REQUEST_TIMEOUT);

        let mut open = Uploads::new();
        apply(&mut open, begin);
        assert!(open.is_open("v1"));
        apply(&mut open, next_job(&mut rx).await);
        assert!(!open.is_open("v1"));
    }

    /// The queue is full when the request ends: the abort waits for room
    /// instead of being dropped.
    #[tokio::test(flavor = "current_thread")]
    async fn an_abort_met_by_a_full_queue_is_still_delivered() {
        let (tx, mut rx) = mpsc::channel::<Job>(1);
        let state = handler_state(tx.clone(), None);
        let task = tokio::spawn(async move {
            dashif_handler(State(state), segment_request())
                .await
                .into_response()
        });
        let mut open = Uploads::new();
        apply(&mut open, next_job(&mut rx).await);
        let chunk = next_job(&mut rx).await;
        tx.try_send(Job::Abort {
            rep_id: "other".to_string(),
            upload: u64::MAX,
        })
        .expect("room for one");
        task.abort();
        let _ = task.await;
        settle().await;
        apply(&mut open, chunk);
        apply(&mut open, next_job(&mut rx).await);
        apply(&mut open, next_job(&mut rx).await);
        assert!(!open.is_open("v1"));
    }

    /// A late abort of a cancelled upload does not release the upload that
    /// replaced it.
    #[tokio::test(flavor = "current_thread")]
    async fn a_late_abort_leaves_the_next_upload_open() {
        let (tx, mut rx) = mpsc::channel::<Job>(CHANNEL_CAPACITY);
        let state = handler_state(tx, None);
        let first = {
            let state = state.clone();
            tokio::spawn(async move {
                dashif_handler(State(state), segment_request())
                    .await
                    .into_response()
            })
        };
        let mut open = Uploads::new();
        apply(&mut open, next_job(&mut rx).await);
        let chunk = next_job(&mut rx).await;
        first.abort();
        let _ = first.await;
        let late_abort = next_job(&mut rx).await;
        open.take("v1", 0);
        let second = tokio::spawn(async move {
            dashif_handler(State(state), segment_request())
                .await
                .into_response()
        });
        apply(&mut open, next_job(&mut rx).await);
        assert!(open.is_open("v1"));
        drop(chunk);
        apply(&mut open, late_abort);
        assert!(open.is_open("v1"), "the newer upload survives");
        second.abort();
    }

    const DAMAGE_ROUTE: &str = "dashif-ingest-damage-probe";
    const DAMAGE_KIND: &str = "dashif_ingest";
    const METRIC_POLL: std::time::Duration = std::time::Duration::from_millis(10);
    const METRIC_CEILING: std::time::Duration = std::time::Duration::from_secs(10);

    fn ingest_trunk_config() -> TrunkConfig {
        let nz = |n: usize| std::num::NonZeroUsize::new(n).expect("a non-zero capacity");
        crate::source::base_trunk_config()
            .with_timed_capacity(nz(64))
            .with_sparse_capacity(nz(16))
            .with_segment_capacity(nz(8))
            .with_event_capacity(nz(8))
            .with_part_capacity(nz(8))
    }

    /// A skip the session makes (an HLS manifest it does not use) is handed
    /// up through the route to its damage metric.
    #[tokio::test]
    async fn a_skipped_hls_manifest_reaches_the_route_damage_metric() {
        crate::prometheus::install();
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let addr = listener.local_addr().expect("local addr");
        let route = DashifIngestRoute::with_listener(DAMAGE_ROUTE, listener, "/live");
        let route_handle = Arc::new(
            RouteHandle::new(crate::route::RouteConfig::default())
                .with_name(DAMAGE_ROUTE)
                .with_input_kind(DAMAGE_KIND),
        );
        let runner = tokio::spawn(async move {
            run_dashif_ingest(
                &route,
                ingest_trunk_config(),
                HandshakePolicy::establish_by(stage::Instant::from_nanos(u64::MAX)),
                &route_handle,
            )
            .await
        });
        let client = crate::source::client_host::http_client().expect("client");
        let posted = client
            .post(format!("http://{addr}/live/index.m3u8"))
            .body("#EXTM3U\n")
            .send()
            .await
            .expect("the manifest is posted");
        assert!(posted.status().is_success(), "{}", posted.status());

        let deadline = tokio::time::Instant::now() + METRIC_CEILING;
        let line = loop {
            if let Some(line) = crate::testutil::rendered_line(
                "multimux_source_damage_total",
                &[("route", DAMAGE_ROUTE), ("source", DAMAGE_KIND)],
            ) {
                break line;
            }
            assert!(
                tokio::time::Instant::now() < deadline,
                "a skipped manifest must reach the route's damage metric"
            );
            tokio::time::sleep(METRIC_POLL).await;
        };
        assert!(line.contains(r#"kind="metadata skipped""#), "{line}");
        runner.abort();
    }
}
