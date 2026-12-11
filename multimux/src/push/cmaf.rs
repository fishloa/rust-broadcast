//! DASH-IF Live Media Ingest Interface-1 push output (#4882): the route's
//! tracks muxed one CMAF track each and uploaded to a receiving entity.
//!
//! [`dash_runtime::ingest::cmaf_source::CmafSource`] muxes the tracks and
//! decides every request, its order and every retry, where a track starts
//! and what lost media becomes; this driver hands it the `Trunk`'s samples,
//! losses, discontinuities and track set and the wall clock, and performs
//! the requests it asks for, one in flight per track, as the Interface-2
//! push does. When the output stops it lets the source send each track's
//! last segment.

use std::sync::Arc;
use std::time::Duration;

use dash_runtime::ingest::cmaf_sender::{CmafNaming, CmafSenderConfig, CmafSenderEvent};
use dash_runtime::ingest::cmaf_source::{CmafSource, CmafSourceConfig};
use dash_runtime::ingest::interface2::sender::{
    OutboundRequest, ResponseHead, SenderLimits, SenderTimings, TransportFailure,
};
use media_plane::trunk::{SampleCursorItem, Trunk};
use tokio_util::sync::CancellationToken;

use crate::clock::{HostClock, SystemHostClock};
use crate::config::{CmafPushNaming, DashifCmafPushSpec};
use crate::defaults::{CMAF_PUSH_MAX_FILL, TRUNK_WAKE_CAP};

/// The `User-Agent` every request carries (§5.1).
const USER_AGENT: &str = concat!("multimux/", env!("CARGO_PKG_VERSION"));

/// The engine configuration of a `dashif_cmaf_push` output, or the config
/// field and reason it is refused for.
pub(crate) fn sender_config(
    spec: &DashifCmafPushSpec,
) -> Result<CmafSenderConfig, (crate::error::ConfigField, String)> {
    use crate::error::ConfigField;
    let mut point = url::Url::parse(&spec.url)
        .map_err(|e| (ConfigField::RoutesOutputsUrl, format!("bad URL: {e}")))?;
    if !point.path().ends_with('/') {
        let path = format!("{}/", point.path());
        point.set_path(&path);
    }
    let naming = match spec.naming {
        CmafPushNaming::Streams => CmafNaming::Streams,
        _ => CmafNaming::Manifest,
    };
    let config = CmafSenderConfig::new(
        point,
        naming,
        USER_AGENT,
        SenderTimings::for_profile(broadcast_core::Profile::Server),
        SenderLimits::for_profile(broadcast_core::Profile::Server),
    )
    .map_err(|e| (ConfigField::RoutesOutputsUrl, e.to_string()))?;
    Ok(match &spec.auth {
        Some(auth) => config.with_credentials(auth.to_credentials()),
        None => config,
    })
}

/// Run one `dashif_cmaf_push` output over `trunk` until `cancel` fires (each
/// track's last segment then goes up, for at most one more `target`) or an
/// authentication failure stops it, cutting fragments every `target`.
pub(crate) async fn run_cmaf_push(
    spec: &DashifCmafPushSpec,
    trunk: Arc<Trunk>,
    target: Duration,
    cancel: CancellationToken,
) {
    let config = match sender_config(spec) {
        Ok(config) => config,
        Err((field, reason)) => {
            tracing::error!(%field, reason, "dashif cmaf push output skipped");
            return;
        }
    };
    let identity = match spec
        .client_certificate
        .as_ref()
        .map(crate::source::client_host::client_identity)
        .transpose()
    {
        Ok(identity) => identity,
        Err(reason) => {
            tracing::error!(
                reason,
                "dashif cmaf push output skipped: client certificate"
            );
            return;
        }
    };
    let client = match crate::source::client_host::http_client_with(
        identity,
        Some(config.timings().connect_timeout),
    ) {
        Ok(client) => client,
        Err(error) => {
            tracing::error!(%error, "dashif cmaf push: no HTTP client");
            return;
        }
    };
    drive_cmaf_push(&client, trunk, target, config, cancel).await;
}

/// Drive one Interface-1 push session: the Trunk's samples, losses and
/// track set go to the engine, its requests to `client`.
pub(crate) async fn drive_cmaf_push(
    client: &reqwest::Client,
    trunk: Arc<Trunk>,
    target: Duration,
    config: CmafSenderConfig,
    cancel: CancellationToken,
) {
    let clock = SystemHostClock::new();
    let now = || broadcast_core::stage::Instant::from_micros(clock.mono_us());
    let mut cursor = trunk.subscribe();
    let specs = loop {
        let specs = trunk.tracks();
        if !specs.is_empty() {
            break specs;
        }
        tokio::select! {
            () = cancel.cancelled() => return,
            () = tokio::time::sleep(TRUNK_WAKE_CAP) => {}
        }
    };
    tracing::info!(
        point = %crate::redact::redact_destination(config.publishing_point().as_str()),
        tracks = specs.len(),
        "dashif cmaf push starting"
    );
    let wall =
        jiff::Timestamp::from_microsecond(i64::try_from(clock.unix_us()).unwrap_or(i64::MAX))
            .unwrap_or(jiff::Timestamp::UNIX_EPOCH);
    let mut source = CmafSource::new(
        CmafSourceConfig::new(
            config,
            target,
            CMAF_PUSH_MAX_FILL,
            isobmff::Limits::for_profile(broadcast_core::Profile::Server),
        ),
        &specs,
        wall,
        now(),
    );
    let mut in_flight = tokio::task::JoinSet::new();
    let mut closing: Option<broadcast_core::stage::Instant> = None;
    loop {
        if source.sender().is_stopped() {
            return;
        }
        if closing.is_none() && cancel.is_cancelled() {
            source.finish(now());
            closing = now().checked_add(target);
        }
        if let Some(until) = closing
            && (source.sender().is_idle() || until <= now())
        {
            log_events(&mut source);
            return;
        }
        if closing.is_none() {
            source.on_tracks(&trunk.tracks(), now());
            while let Some(item) = cursor.poll() {
                match item {
                    SampleCursorItem::Timed { track_id, sample } => {
                        source.on_sample(track_id, sample, now());
                    }
                    SampleCursorItem::Lagged { .. } => source.on_lost(now()),
                    SampleCursorItem::Discontinuity => source.on_discontinuity(now()),
                    _ => {}
                }
            }
        }
        while let Some(request) = source.sender().poll(now()) {
            let timeout = request
                .deadline
                .map(|deadline| deadline.saturating_duration_since(now()));
            in_flight.spawn(perform(client.clone(), request, timeout));
        }
        log_events(&mut source);
        let wait = source
            .sender()
            .next_deadline()
            .map(|at| at.saturating_duration_since(now()))
            .unwrap_or(TRUNK_WAKE_CAP)
            .min(TRUNK_WAKE_CAP);
        tokio::select! {
            () = cancel.cancelled(), if closing.is_none() => {}
            () = tokio::time::sleep(wait) => {}
            Some(done) = in_flight.join_next(), if !in_flight.is_empty() => {
                if let Ok((id, outcome)) = done {
                    match outcome {
                        Ok(head) => {
                            let mut response = ResponseHead::new(head.status);
                            if let Some(location) = head.location.as_deref() {
                                response = response.with_location(location);
                            }
                            if let Some(challenge) = head.challenge.as_deref() {
                                response = response.with_www_authenticate(challenge);
                            }
                            source.sender().on_response(id, &response, now());
                        }
                        Err(failure) => source.sender().on_failure(id, failure, now()),
                    }
                }
            }
            () = async {
                if let Some(listener) = trunk.listen() {
                    listener.await;
                } else {
                    std::future::pending::<()>().await;
                }
            }, if closing.is_none() => {}
        }
    }
}

/// The parts of a response the engine reads.
struct Answer {
    status: http::StatusCode,
    location: Option<String>,
    challenge: Option<String>,
}

async fn perform(
    client: reqwest::Client,
    request: OutboundRequest,
    timeout: Option<Duration>,
) -> (
    dash_runtime::ingest::interface2::sender::RequestId,
    Result<Answer, TransportFailure>,
) {
    let id = request.id;
    let mut builder = client
        .request(request.method.clone(), request.url.clone())
        .header(reqwest::header::USER_AGENT, request.user_agent.as_str())
        .body(request.body.clone());
    if let Some(content_type) = request.content_type {
        builder = builder.header(reqwest::header::CONTENT_TYPE, content_type);
    }
    if let Some(authorization) = request.authorization.as_deref() {
        builder = builder.header(reqwest::header::AUTHORIZATION, authorization);
    }
    if let Some(timeout) = timeout {
        builder = builder.timeout(timeout);
    }
    let outcome = match builder.send().await {
        Ok(response) => {
            let header = |name: reqwest::header::HeaderName| {
                response
                    .headers()
                    .get(name)
                    .and_then(|v| v.to_str().ok())
                    .map(str::to_owned)
            };
            Ok(Answer {
                status: response.status(),
                location: header(reqwest::header::LOCATION),
                challenge: header(reqwest::header::WWW_AUTHENTICATE),
            })
        }
        Err(error) if error.is_timeout() => Err(TransportFailure::Timeout),
        Err(_) => Err(TransportFailure::Aborted),
    };
    (id, outcome)
}

fn log_events(source: &mut CmafSource) {
    while let Some(event) = source.next_event() {
        tracing::warn!(?event, "dashif cmaf push");
    }
    let sender = source.sender();
    while let Some(event) = sender.next_event() {
        match &event {
            CmafSenderEvent::Uploaded { .. } => tracing::debug!(?event, "dashif cmaf push"),
            CmafSenderEvent::Stopped { status } => {
                tracing::error!(%status, "dashif cmaf push stopped: the receiver refused the credentials");
            }
            CmafSenderEvent::TrackFailed { track, status } => {
                tracing::error!(
                    track,
                    status = status.map(|s| s.as_u16()),
                    "dashif cmaf push: the receiver refused the track's CMAF header; nothing of the track goes up until it takes one"
                );
            }
            other => tracing::warn!(event = ?other, "dashif cmaf push"),
        }
    }
}
