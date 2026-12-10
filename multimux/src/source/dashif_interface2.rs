//! DASH-IF Live Media Ingest Interface-2 receiving entity (#4538): an HTTP
//! listener over [`dash_runtime::ingest::interface2::receiver::Receiver`].
//!
//! The engine decides every answer; this adapter reads the request head and
//! a bounded body, hands them over, and writes the engine's status back. The
//! same listener serves the held objects to players with GET and HEAD, since
//! an Interface-2 presentation is served as received (DASH-IF Live Media
//! Ingest v1.3 §7). Authentication, when configured, guards the writes
//! (PUT, POST, DELETE) only.

use std::sync::Arc;

use axum::Router;
use axum::extract::State;
use axum::http::{HeaderValue, Method, Request, StatusCode, header};
use axum::response::{IntoResponse, Response};
use bytes::Bytes;
use dash_runtime::ingest::interface2::receiver::{
    ALLOWED_METHODS, Admission, Receiver, ReceiverConfig, ReceiverLimits, RequestHead,
};
use parking_lot::Mutex;
use tokio::net::TcpListener;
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
    auth: Option<Arc<broadcast_auth::Verifier>>,
    body_timeout: tokio::time::Duration,
}

impl std::fmt::Debug for DashifInterface2Route {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DashifInterface2Route")
            .field("name", &self.name)
            .field("listen", &self.listen)
            .field("receiver", &self.receiver)
            .field("body_timeout", &self.body_timeout)
            .finish()
    }
}

impl DashifInterface2Route {
    /// A route bound to `listen` when it starts.
    pub fn new(
        name: impl Into<String>,
        listen: impl Into<String>,
        receiver: ReceiverConfig,
        body_timeout: tokio::time::Duration,
    ) -> Self {
        Self {
            name: name.into(),
            listen: listen.into(),
            prebound: Mutex::new(None),
            receiver,
            auth: None,
            body_timeout,
        }
    }

    /// A route over a listener the caller already bound.
    pub fn with_listener(
        name: impl Into<String>,
        listener: TcpListener,
        receiver: ReceiverConfig,
        body_timeout: tokio::time::Duration,
    ) -> Self {
        let listen = listener
            .local_addr()
            .map(|a| a.to_string())
            .unwrap_or_default();
        let route = Self::new(name, listen, receiver, body_timeout);
        *route.prebound.lock() = Some(listener);
        route
    }

    /// Guard PUT, POST and DELETE with `auth`; `None` leaves them open.
    #[must_use]
    pub fn with_auth(mut self, auth: Option<Arc<broadcast_auth::Verifier>>) -> Self {
        self.auth = auth;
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
    receiver: Arc<Mutex<Receiver>>,
    auth: Option<Arc<broadcast_auth::Verifier>>,
    body_timeout: tokio::time::Duration,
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
    let receiver = Arc::new(Mutex::new(Receiver::new(route.receiver.clone())));
    let app = router(
        receiver,
        route.auth.clone(),
        route.body_timeout,
        &route.name,
    );
    let result = crate::origin::serve_hyper_util(listener, app, cancel).await;
    MultimuxError::Connect {
        reason: match result {
            Ok(()) => "dashif interface-2 listener stopped".into(),
            Err(e) => format!("dashif interface-2 listener: {e}"),
        },
    }
}

/// The listener's service over `receiver`: writes guarded by `auth`, each
/// body read within `body_timeout`, log lines naming `route`.
pub(crate) fn router(
    receiver: Arc<Mutex<Receiver>>,
    auth: Option<Arc<broadcast_auth::Verifier>>,
    body_timeout: tokio::time::Duration,
    route: &str,
) -> Router {
    let state = HandlerState {
        receiver,
        auth,
        body_timeout,
        route: Arc::from(route),
    };
    Router::new()
        .fallback(handle)
        .with_state(state)
        .layer(tower_http::decompression::RequestDecompressionLayer::new())
}

async fn handle(State(state): State<HandlerState>, req: Request<axum::body::Body>) -> Response {
    let writes = matches!(*req.method(), Method::PUT | Method::POST | Method::DELETE);
    if writes
        && let Some(verifier) = &state.auth
        && let Some(refusal) = crate::origin::check_output_auth(verifier, &req)
    {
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
            let mut response = refusal.status().into_response();
            if refusal.status() == StatusCode::METHOD_NOT_ALLOWED {
                response
                    .headers_mut()
                    .insert(header::ALLOW, HeaderValue::from_static(ALLOWED_METHODS));
            }
            drained(req, response).await
        }
        Ok(Admission::Store(ticket)) => {
            let limit = state.receiver.lock().config().limits().max_object_bytes;
            let read = tokio::time::timeout(
                state.body_timeout,
                axum::body::to_bytes(req.into_body(), limit),
            )
            .await;
            let body: Bytes = match read {
                Ok(Ok(body)) => body,
                Ok(Err(_)) => return StatusCode::BAD_REQUEST.into_response(),
                Err(_) => return StatusCode::REQUEST_TIMEOUT.into_response(),
            };
            let outcome = state.receiver.lock().store(ticket.clone(), body);
            match outcome {
                Ok(stored) => {
                    if !stored.missing_references.is_empty() {
                        tracing::warn!(
                            route = %state.route,
                            playlist = ticket.path(),
                            missing = ?stored.missing_references,
                            "dashif interface-2: playlist names objects not yet received (§7.3.4)"
                        );
                    }
                    for path in &stored.evicted {
                        tracing::info!(route = %state.route, path, "dashif interface-2: evicted");
                    }
                    stored.status().into_response()
                }
                Err(refusal) => refusal.status().into_response(),
            }
        }
        Ok(Admission::Delete { path }) => {
            let deleted = state.receiver.lock().delete(&path);
            drained(req, deleted.status().into_response()).await
        }
        Ok(Admission::Fetch { path, head_only }) => {
            let found = state
                .receiver
                .lock()
                .fetch(&path)
                .map(|o| (o.bytes().clone(), o.content_type().map(str::to_owned)));
            match found {
                Err(refusal) => refusal.status().into_response(),
                Ok((bytes, content_type)) => {
                    let length = bytes.len();
                    let mut response = if head_only {
                        Response::new(axum::body::Body::empty())
                    } else {
                        Response::new(axum::body::Body::from(bytes))
                    };
                    if let Some(value) = content_type.and_then(|t| HeaderValue::from_str(&t).ok()) {
                        response.headers_mut().insert(header::CONTENT_TYPE, value);
                    }
                    response
                        .headers_mut()
                        .insert(header::CONTENT_LENGTH, HeaderValue::from(length));
                    response
                }
            }
        }
        Ok(_) => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
    }
}

/// Answer `response` after reading what is left of the request body
/// (bounded), so the answer is not lost to a reset.
async fn drained(req: Request<axum::body::Body>, response: Response) -> Response {
    let mut body = std::pin::pin!(req.into_body());
    crate::source::dashif_ingest::discard_refused_body(body.as_mut()).await;
    response
}
