//! DASH-IF Live Media Ingest Interface-2 push output (#4538): the route's
//! fMP4 segments uploaded as an HLS presentation to a receiving entity.
//!
//! [`dash_runtime::ingest::interface2::sender::Sender`] decides every
//! request, retry, give-up and delete; this driver feeds it the `Trunk`'s
//! finished segments and the route's init segment, performs the requests it
//! asks for with an HTTP client that follows no redirect itself (the engine
//! does, §5.3 item 6), and logs what it reports.

use std::sync::Arc;

use bytes::Bytes;
use dash_runtime::ingest::interface2::sender::{
    DeletePolicy, OutboundRequest, OutgoingSegment, ResponseHead, Sender, SenderConfig,
    SenderEvent, SenderLimits, SenderTimings, TransportFailure,
};
use media_plane::trunk::{SegmentCursorItem, Trunk};
use tokio_util::sync::CancellationToken;

use crate::clock::{HostClock, SystemHostClock};
use crate::defaults::TRUNK_WAKE_CAP;
use crate::route::RouteHandle;

/// The media playlist name when the config gives none.
const DEFAULT_PLAYLIST_NAME: &str = "media";

/// The `User-Agent` every request carries (§5.1).
const USER_AGENT: &str = concat!("multimux/", env!("CARGO_PKG_VERSION"));

/// The engine configuration of a `dashif_push` output whose session started
/// at `started`, or the config field and reason it is refused for.
pub(crate) fn sender_config(
    url: &str,
    playlist_name: Option<&str>,
    delete_after_secs: Option<f64>,
    started: jiff::Timestamp,
) -> Result<SenderConfig, (crate::error::ConfigField, String)> {
    use crate::error::ConfigField;
    let publishing_point = url::Url::parse(url)
        .map_err(|e| (ConfigField::RoutesOutputsUrl, format!("bad URL: {e}")))?;
    let session = SenderConfig::session_url_at(&publishing_point, started)
        .map_err(|e| (ConfigField::RoutesOutputsUrl, e.to_string()))?;
    let delete = match delete_after_secs {
        None => DeletePolicy::Never,
        Some(secs) => {
            DeletePolicy::After(std::time::Duration::try_from_secs_f64(secs).map_err(|_| {
                (
                    ConfigField::RoutesOutputsDeleteAfterSecs,
                    "must be finite and not negative".to_owned(),
                )
            })?)
        }
    };
    SenderConfig::new(
        session,
        playlist_name.unwrap_or(DEFAULT_PLAYLIST_NAME),
        USER_AGENT,
        SenderTimings::for_profile(broadcast_core::Profile::Server),
        SenderLimits::for_profile(broadcast_core::Profile::Server),
        delete,
    )
    .map_err(|e| (ConfigField::RoutesOutputsPlaylistName, e.to_string()))
}

/// Drive one Interface-2 push session over `trunk` until `cancel` fires or a
/// 403 stops it (§5.2 item 8).
pub(crate) async fn drive_dashif_push(
    store: Arc<RouteHandle>,
    trunk: Arc<Trunk>,
    config: SenderConfig,
    cancel: CancellationToken,
) {
    let client = match crate::source::client_host::http_client() {
        Ok(client) => client,
        Err(error) => {
            tracing::error!(%error, "dashif push: no HTTP client");
            return;
        }
    };
    let clock = SystemHostClock::new();
    let now = || broadcast_core::stage::Instant::from_micros(clock.mono_us());
    let session = config.session_url().clone();
    let mut sender = Sender::new(config);
    let mut cursor = trunk.subscribe_segments();
    let mut last_init: Option<Bytes> = None;
    let mut lost = false;
    tracing::info!(session = %crate::redact::redact_destination(session.as_str()), "dashif push starting");
    loop {
        if cancel.is_cancelled() || sender.is_stopped() {
            return;
        }
        while let Some(item) = cursor.poll() {
            match item {
                SegmentCursorItem::Segment(entry) => {
                    let init = store.init_bytes(crate::route::SPTS_PROGRAM_ID);
                    if init.is_some() && init != last_init {
                        if let Some(bytes) = init.clone() {
                            sender.on_init(bytes, now());
                        }
                        last_init = init;
                    }
                    let segment = OutgoingSegment::new(entry.bytes.clone(), entry.duration)
                        .with_discontinuous(entry.discontinuous || lost);
                    lost = false;
                    sender.on_segment(segment, now());
                }
                SegmentCursorItem::Terminated => return,
                other => {
                    if let Some(damage) = other.damage() {
                        tracing::warn!(?damage, "dashif push: segments lost before upload");
                    }
                    lost = true;
                }
            }
        }
        while let Some(request) = sender.poll(now()) {
            perform(&client, &mut sender, request, &now).await;
        }
        while let Some(event) = sender.next_event() {
            log_event(&event);
        }
        let wait = sender
            .next_deadline()
            .map(|at| at.saturating_duration_since(now()))
            .unwrap_or(TRUNK_WAKE_CAP)
            .min(TRUNK_WAKE_CAP);
        tokio::select! {
            () = cancel.cancelled() => return,
            () = tokio::time::sleep(wait) => {}
            () = async {
                if let Some(listener) = trunk.listen() {
                    listener.await;
                } else {
                    std::future::pending::<()>().await;
                }
            } => {}
        }
    }
}

async fn perform<F>(
    client: &reqwest::Client,
    sender: &mut Sender,
    request: OutboundRequest,
    now: &F,
) where
    F: Fn() -> broadcast_core::stage::Instant,
{
    let mut builder = client
        .request(request.method.clone(), request.url.clone())
        .header(reqwest::header::USER_AGENT, request.user_agent.as_str())
        .body(request.body.clone());
    if let Some(content_type) = request.content_type {
        builder = builder.header(reqwest::header::CONTENT_TYPE, content_type);
    }
    if let Some(deadline) = request.deadline {
        builder = builder.timeout(deadline.saturating_duration_since(now()));
    }
    match builder.send().await {
        Ok(response) => {
            let location = response
                .headers()
                .get(reqwest::header::LOCATION)
                .and_then(|v| v.to_str().ok())
                .map(str::to_owned);
            let mut head = ResponseHead::new(response.status());
            if let Some(location) = location.as_deref() {
                head = head.with_location(location);
            }
            sender.on_response(request.id, &head, now());
        }
        Err(error) => {
            let failure = if error.is_timeout() {
                TransportFailure::Timeout
            } else {
                TransportFailure::Aborted
            };
            sender.on_failure(request.id, failure, now());
        }
    }
}

fn log_event(event: &SenderEvent) {
    match event {
        SenderEvent::Uploaded { .. } | SenderEvent::Deleted { .. } => {
            tracing::debug!(?event, "dashif push");
        }
        SenderEvent::Stopped { status } => {
            tracing::error!(%status, "dashif push stopped: the receiver refused the credentials");
        }
        other => tracing::warn!(event = ?other, "dashif push"),
    }
}
