//! DASH-IF Live Media Ingest Interface-2 receiving entity (#4538): an HTTP
//! listener over [`dash_runtime::ingest::interface2::receiver::Receiver`].
//!
//! The engine decides every answer; this adapter reads the request head and
//! a bounded body, hands them over, and writes the engine's status back. The
//! same listener serves the held objects to players with GET and HEAD, since
//! an Interface-2 presentation is served as received (DASH-IF Live Media
//! Ingest v1.3 §7).
//!
//! - Writes (PUT, POST, DELETE) are guarded by the input's `auth`. A request
//!   with no credentials is challenged (`401` with `WWW-Authenticate`,
//!   RFC 9110 §15.5.2), so a client can learn the scheme; one whose
//!   credentials are refused is `403`, as §5.3 item 4 requires.
//! - Reads (GET, HEAD) are guarded by the route's output auth
//!   (`Config::output_auth`), like every other multimux output; key files
//!   included.
//! - Every answer carries `X-Content-Type-Options: nosniff`, and an object
//!   is served with the engine's media type for its extension, never the
//!   type a client sent.
//! - Bodies in flight are charged to one byte budget per route, the
//!   Interface-1 listener's (`dashif_ingest::read_limited`): over it is
//!   `503`; over the object cap, a broken body or one that stalls past its
//!   deadline is `400` (§5.3 item 5e).
//! - A manifest is read (`ReceiverConfig::prepare`) before the store's lock
//!   is taken, so reads never wait on a parse.
//! - An upload is stored frame by frame as it arrives (`Receiver::begin`,
//!   `append`, `finish`), and a GET of an object still arriving is answered
//!   with the bytes so far and then follows the upload until it completes
//!   (#4881); a reader that waits longer than the body deadline for more, or
//!   whose upload is dropped or replaced, has its response cut short.

use std::collections::HashMap;
use std::sync::Arc;

use axum::Router;
use axum::extract::State;
use axum::http::{HeaderValue, Method, Request, StatusCode, header};
use axum::response::{IntoResponse, Response};
use bytes::Bytes;
use dash_runtime::ingest::interface2::receiver::{
    ALLOWED_METHODS, Admission, FollowCursor, Followed, ReadSource, Receiver, ReceiverConfig,
    ReceiverLimits, RequestHead, UploadId,
};
use parking_lot::Mutex;
use tokio::net::TcpListener;
use tokio::sync::Semaphore;

use crate::source::dashif_ingest::{ReadBodyError, read_frames};
use tokio_util::sync::CancellationToken;

use crate::error::MultimuxError;

/// The body deadline when the config gives none: 30 s, the same as the
/// Interface-1 listener's.
pub(crate) const DEFAULT_BODY_TIMEOUT: tokio::time::Duration = tokio::time::Duration::from_secs(30);

/// The engine configuration of a `dashif_interface2` input: the Server
/// preset of the receiver limits, with the object cap the Interface-1
/// listener uses by default, and each value the config gives.
pub(crate) fn receiver_config(
    publishing_point: &str,
    max_object_bytes: Option<u64>,
    max_stored_objects: Option<usize>,
    max_stored_bytes: Option<u64>,
    on_full: crate::config::Interface2StoreFull,
) -> crate::Result<ReceiverConfig> {
    let mut limits = ReceiverLimits::for_profile(broadcast_core::Profile::Server)
        .with_max_object_bytes(crate::source::dashif_ingest::DEFAULT_MAX_OBJECT_BYTES);
    if let Some(n) = max_object_bytes.and_then(|n| usize::try_from(n).ok()) {
        limits = limits.with_max_object_bytes(n);
    }
    if let Some(n) = max_stored_objects {
        limits = limits.with_max_objects(n);
    }
    if let Some(n) = max_stored_bytes {
        limits = limits.with_max_stored_bytes(n);
    }
    ReceiverConfig::new(publishing_point, limits, on_full.policy()).map_err(|e| {
        MultimuxError::ConfigInvalid {
            field: crate::error::ConfigField::RoutesInputPublishingPoint,
            reason: e.to_string(),
        }
    })
}

/// One Interface-2 receiving route.
pub struct DashifInterface2Route {
    name: String,
    listen: String,
    prebound: Mutex<Option<TcpListener>>,
    receiver: ReceiverConfig,
    write_auth: Option<Arc<broadcast_auth::Verifier>>,
    read_auth: Option<Arc<broadcast_auth::Verifier>>,
    body_timeout: tokio::time::Duration,
    in_flight_bytes: usize,
}

impl std::fmt::Debug for DashifInterface2Route {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DashifInterface2Route")
            .field("name", &self.name)
            .field("listen", &self.listen)
            .field("receiver", &self.receiver)
            .field("body_timeout", &self.body_timeout)
            .field("in_flight_bytes", &self.in_flight_bytes)
            .finish()
    }
}

impl DashifInterface2Route {
    /// A route bound to `listen` when it starts, holding at most
    /// `in_flight_bytes` of request bodies at once.
    pub fn new(
        name: impl Into<String>,
        listen: impl Into<String>,
        receiver: ReceiverConfig,
        body_timeout: tokio::time::Duration,
        in_flight_bytes: usize,
    ) -> Self {
        Self {
            name: name.into(),
            listen: listen.into(),
            prebound: Mutex::new(None),
            receiver,
            write_auth: None,
            read_auth: None,
            body_timeout,
            in_flight_bytes,
        }
    }

    /// A route over a listener the caller already bound.
    pub fn with_listener(
        name: impl Into<String>,
        listener: TcpListener,
        receiver: ReceiverConfig,
        body_timeout: tokio::time::Duration,
        in_flight_bytes: usize,
    ) -> Self {
        let listen = listener
            .local_addr()
            .map(|a| a.to_string())
            .unwrap_or_default();
        let route = Self::new(name, listen, receiver, body_timeout, in_flight_bytes);
        *route.prebound.lock() = Some(listener);
        route
    }

    /// Guard PUT, POST and DELETE with `auth`; `None` leaves them open.
    #[must_use]
    pub fn with_auth(mut self, auth: Option<Arc<broadcast_auth::Verifier>>) -> Self {
        self.write_auth = auth;
        self
    }

    /// Guard GET and HEAD with the route's output `auth`; `None` leaves them
    /// open.
    #[must_use]
    pub fn with_read_auth(mut self, auth: Option<Arc<broadcast_auth::Verifier>>) -> Self {
        self.read_auth = auth;
        self
    }

    fn take_listener(&self) -> std::io::Result<TcpListener> {
        if let Some(listener) = self.prebound.lock().take() {
            return Ok(listener);
        }
        let std_listener = std::net::TcpListener::bind(&self.listen)?;
        std_listener.set_nonblocking(true)?;
        TcpListener::from_std(std_listener)
    }
}

#[derive(Clone)]
struct HandlerState {
    config: Arc<ReceiverConfig>,
    receiver: Arc<Mutex<Receiver>>,
    write_auth: Option<Arc<broadcast_auth::Verifier>>,
    read_auth: Option<Arc<broadcast_auth::Verifier>>,
    body_timeout: tokio::time::Duration,
    budget: Arc<Semaphore>,
    wakers: Arc<Mutex<HashMap<UploadId, Arc<tokio::sync::Notify>>>>,
    route: Arc<str>,
}

/// Serve the route until the listener fails or `cancel` fires.
pub async fn run_dashif_interface2(
    route: &DashifInterface2Route,
    cancel: CancellationToken,
) -> MultimuxError {
    let listener = match route.take_listener() {
        Ok(listener) => listener,
        Err(e) => {
            return MultimuxError::Connect {
                reason: format!("bind: {e}"),
            };
        }
    };
    let state = HandlerState {
        config: Arc::new(route.receiver.clone()),
        receiver: Arc::new(Mutex::new(Receiver::new(route.receiver.clone()))),
        write_auth: route.write_auth.clone(),
        read_auth: route.read_auth.clone(),
        body_timeout: route.body_timeout,
        budget: Arc::new(Semaphore::new(route.in_flight_bytes)),
        wakers: Arc::new(Mutex::new(HashMap::new())),
        route: Arc::from(route.name.as_str()),
    };
    let app = Router::new()
        .fallback(handle)
        .with_state(state)
        .layer(tower_http::decompression::RequestDecompressionLayer::new());
    let result = crate::origin::serve_hyper_util(listener, app, cancel).await;
    MultimuxError::Connect {
        reason: match result {
            Ok(()) => "dashif interface-2 listener stopped".into(),
            Err(e) => format!("dashif interface-2 listener: {e}"),
        },
    }
}

async fn handle(State(state): State<HandlerState>, req: Request<axum::body::Body>) -> Response {
    let mut response = answer(&state, req).await;
    response.headers_mut().insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    response
}

/// The engine's status, except that an object over the byte limit is `413` here: the listener
/// states a body over its limit as such, whatever its framing or `Content-Encoding`.
fn status_of(refusal: &dash_runtime::ingest::interface2::receiver::Refusal) -> StatusCode {
    match refusal {
        dash_runtime::ingest::interface2::receiver::Refusal::ObjectTooLarge(_) => {
            StatusCode::PAYLOAD_TOO_LARGE
        }
        other => other.status(),
    }
}

async fn answer(state: &HandlerState, req: Request<axum::body::Body>) -> Response {
    let writes = matches!(*req.method(), Method::PUT | Method::POST | Method::DELETE);
    let verifier = if writes {
        &state.write_auth
    } else {
        &state.read_auth
    };
    if let Some(verifier) = verifier
        && let Some(refusal) = crate::origin::check_output_auth(verifier, &req)
    {
        let refused_credentials = writes && req.headers().contains_key(header::AUTHORIZATION);
        let refusal = if refused_credentials {
            StatusCode::FORBIDDEN.into_response()
        } else {
            refusal
        };
        return drained(req, refusal).await;
    }
    let content_type = req
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .map(str::to_owned);
    let content_length =
        headers::HeaderMapExt::typed_get::<headers::ContentLength>(req.headers()).map(|n| n.0);
    let path = req.uri().path().to_owned();
    let admission = {
        let mut head = RequestHead::new(req.method(), &path);
        if let Some(content_type) = content_type.as_deref() {
            head = head.with_content_type(content_type);
        }
        if let Some(length) = content_length {
            head = head.with_content_length(length);
        }
        state.receiver.lock().admit(&head)
    };
    match admission {
        Err(refusal) => {
            let mut response = status_of(&refusal).into_response();
            if refusal.status() == StatusCode::METHOD_NOT_ALLOWED {
                response
                    .headers_mut()
                    .insert(header::ALLOW, HeaderValue::from_static(ALLOWED_METHODS));
            }
            drained(req, response).await
        }
        Ok(Admission::Store(ticket)) => {
            let path = ticket.path().to_owned();
            let waker = Arc::new(tokio::sync::Notify::new());
            let begun = {
                let mut receiver = state.receiver.lock();
                let replaced = match receiver.read_at(&path, 0).map(|read| read.source) {
                    Ok(ReadSource::Growing(upload)) => Some(upload),
                    _ => None,
                };
                let begun = receiver.begin(ticket);
                if let Ok(id) = &begun {
                    let mut wakers = state.wakers.lock();
                    wakers.insert(*id, Arc::clone(&waker));
                    if let Some(replaced) = replaced.and_then(|upload| wakers.get(&upload)) {
                        replaced.notify_waiters();
                    }
                }
                begun
            };
            let id = match begun {
                Ok(id) => id,
                Err(refusal) => return drained(req, status_of(&refusal).into_response()).await,
            };
            let limit = state.config.limits().max_object_bytes;
            let read = tokio::time::timeout(
                state.body_timeout,
                read_frames(req.into_body(), limit, &state.budget, |data| {
                    let appended = state.receiver.lock().append(id, data);
                    waker.notify_waiters();
                    appended.map_err(|refusal| match refusal {
                        dash_runtime::ingest::interface2::receiver::Refusal::ObjectTooLarge(_) => {
                            ReadBodyError::TooLarge
                        }
                        _ => ReadBodyError::Broken,
                    })
                }),
            )
            .await;
            let refusal = match read {
                Ok(Ok(_hold)) => None,
                Ok(Err(ReadBodyError::OverBudget)) => Some(
                    (
                        StatusCode::SERVICE_UNAVAILABLE,
                        [(header::RETRY_AFTER, "1")],
                        Bytes::new(),
                    )
                        .into_response(),
                ),
                Ok(Err(ReadBodyError::TooLarge)) => {
                    Some(StatusCode::PAYLOAD_TOO_LARGE.into_response())
                }
                Ok(Err(ReadBodyError::Broken)) | Err(_) => {
                    Some(StatusCode::BAD_REQUEST.into_response())
                }
            };
            if let Some(refusal) = refusal {
                state.receiver.lock().abort(id);
                state.wakers.lock().remove(&id);
                waker.notify_waiters();
                return refusal;
            }
            let finished = state.receiver.lock().finish(id);
            let outcome = finished
                .and_then(|(ticket, body)| state.config.prepare(ticket, body))
                .and_then(|prepared| state.receiver.lock().commit(prepared));
            if outcome.is_err() {
                state.receiver.lock().abort(id);
            }
            state.wakers.lock().remove(&id);
            waker.notify_waiters();
            match outcome {
                Ok(stored) => {
                    log_stored(&state.route, &path, &stored);
                    stored.status().into_response()
                }
                Err(refusal) => status_of(&refusal).into_response(),
            }
        }
        Ok(Admission::Delete { path }) => {
            let deleted = {
                let mut receiver = state.receiver.lock();
                if let Ok(read) = receiver.read_at(&path, 0)
                    && let ReadSource::Growing(upload) = read.source
                    && let Some(waker) = state.wakers.lock().get(&upload)
                {
                    waker.notify_waiters();
                }
                receiver.delete(&path)
            };
            drained(req, deleted.status().into_response()).await
        }
        Ok(Admission::Fetch { path, head_only }) => serve(state, path, head_only),
        Ok(_) => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
    }
}

/// Answer a GET or HEAD: a complete object whole, an upload in progress as
/// a stream that follows it.
fn serve(state: &HandlerState, path: String, head_only: bool) -> Response {
    let (first, waker) = {
        let receiver = state.receiver.lock();
        let first = receiver.read_at(&path, 0);
        let waker = match first.as_ref().map(|read| &read.source) {
            Ok(ReadSource::Growing(upload)) => state.wakers.lock().get(upload).cloned(),
            _ => None,
        };
        (first, waker)
    };
    let read = match first {
        Ok(read) => read,
        Err(refusal) => return refusal.status().into_response(),
    };
    let content_type = read.content_type;
    let complete = read.source == ReadSource::Complete;
    let length = complete.then_some(read.bytes.len());
    let body = match read.source {
        _ if head_only => axum::body::Body::empty(),
        ReadSource::Growing(upload) => {
            let waker = waker.unwrap_or_default();
            let follower = Follower {
                state: state.clone(),
                path,
                cursor: FollowCursor::new(upload, read.bytes.len()),
                waker,
                pending: Some(read.bytes),
            };
            axum::body::Body::from_stream(futures_util::stream::unfold(follower, Follower::next))
        }
        _ => axum::body::Body::from(read.bytes),
    };
    let mut response = Response::new(body);
    let headers = response.headers_mut();
    headers.insert(header::CONTENT_TYPE, HeaderValue::from_static(content_type));
    if let Some(length) = length {
        headers.insert(header::CONTENT_LENGTH, HeaderValue::from(length));
    }
    response
}

/// Why a reader following an upload stopped before its end.
#[derive(Debug, thiserror::Error)]
enum FollowError {
    /// The upload was dropped or replaced.
    #[error("the upload this response followed is gone")]
    Gone,
    /// Nothing arrived within the body deadline.
    #[error("the upload this response followed stalled")]
    Stalled,
}

/// A response body following one upload in progress until it completes:
/// the engine decides every step (`Receiver::follow`); this only waits for
/// the upload's own wake-up, bounded by the body deadline.
struct Follower {
    state: HandlerState,
    path: String,
    cursor: FollowCursor,
    waker: Arc<tokio::sync::Notify>,
    pending: Option<Bytes>,
}

impl Follower {
    async fn next(mut self) -> Option<(Result<Bytes, FollowError>, Self)> {
        if let Some(bytes) = self.pending.take()
            && !bytes.is_empty()
        {
            return Some((Ok(bytes), self));
        }
        loop {
            let waker = Arc::clone(&self.waker);
            let notified = waker.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            let step = self
                .state
                .receiver
                .lock()
                .follow(&self.path, &mut self.cursor);
            match step {
                Followed::Bytes(bytes) => return Some((Ok(bytes), self)),
                Followed::Waiting => {
                    if tokio::time::timeout(self.state.body_timeout, notified)
                        .await
                        .is_err()
                    {
                        return Some((Err(FollowError::Stalled), self));
                    }
                }
                Followed::Done => return None,
                _ => return Some((Err(FollowError::Gone), self)),
            }
        }
    }
}

fn log_stored(
    route: &str,
    path: &str,
    stored: &dash_runtime::ingest::interface2::receiver::Stored,
) {
    if !stored.missing_references.is_empty() {
        tracing::warn!(
            route,
            playlist = path,
            missing = ?stored.missing_references,
            "dashif interface-2: playlist names objects not yet received (§7.3.4)"
        );
    }
    if stored.manifest_unreadable {
        tracing::warn!(
            route,
            manifest = path,
            "dashif interface-2: manifest could not be read; it protects nothing from eviction"
        );
    }
    for evicted in &stored.evicted {
        tracing::info!(route, path = evicted, "dashif interface-2: evicted");
    }
}

/// Answer `response` after reading what is left of the request body
/// (bounded), so the answer is not lost to a reset.
async fn drained(req: Request<axum::body::Body>, response: Response) -> Response {
    let mut body = std::pin::pin!(req.into_body());
    crate::source::dashif_ingest::discard_refused_body(body.as_mut()).await;
    response
}
