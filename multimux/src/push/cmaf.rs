//! DASH-IF Live Media Ingest Interface-1 push output (#4882): the route's
//! tracks muxed one CMAF track each and uploaded to a receiving entity.
//!
//! [`dash_runtime::ingest::cmaf_sender::CmafSender`] decides every request,
//! its order and every retry; this driver reads the `Trunk`'s samples, runs
//! one `transmux` CMAF muxer per track (a fragment cut before a sync sample
//! once the route's target duration has passed), hands each CMAF header and
//! segment to the engine, and performs the requests it asks for, one in
//! flight per track, as the Interface-2 push does.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use broadcast_core::ids::TrackId;
use broadcast_core::stage::Stage;
use dash_runtime::ingest::cmaf_sender::{
    CmafMedia, CmafNaming, CmafSender, CmafSenderConfig, CmafSenderEvent, CmafTrack,
};
use dash_runtime::ingest::interface2::sender::{
    OutboundRequest, ResponseHead, SenderLimits, SenderTimings, TransportFailure,
};
use media_plane::trunk::{SampleCursorItem, Trunk};
use tokio_util::sync::CancellationToken;
use transmux::mux_stage::{MuxInput, MuxOutput};
use transmux::{CmafMuxStage, FragmentCut, TrackSpec};

use crate::clock::{HostClock, SystemHostClock};
use crate::config::{CmafPushNaming, DashifCmafPushSpec};
use crate::defaults::TRUNK_WAKE_CAP;

/// The `User-Agent` every request carries (§5.1).
const USER_AGENT: &str = concat!("multimux/", env!("CARGO_PKG_VERSION"));

/// The `Representation@bandwidth` a track declares before any of its
/// segments is measured: the manifest goes up first (§6.2 item 2).
const UNMEASURED_BANDWIDTH: u64 = 1;

/// The `moof` sequence number of each track's first fragment (§6.2 item
/// 11: sequence numbers start at one).
const FIRST_FRAGMENT: u32 = 1;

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
        CmafPushNaming::Extensions => CmafNaming::Extensions,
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

/// The engine's view of one route track, or `None` for a track no CMAF
/// track type carries here.
fn cmaf_track(spec: &TrackSpec, target: Duration) -> Option<CmafTrack> {
    let media = if spec.config.is_video() {
        CmafMedia::Video
    } else if spec.config.is_audio() {
        CmafMedia::Audio
    } else {
        return None;
    };
    let id = format!("{}{}", media.name(), spec.track_id.value());
    let track = CmafTrack::new(
        id,
        media,
        spec.timescale.get(),
        target,
        UNMEASURED_BANDWIDTH,
    );
    Some(match transmux::dash::rfc6381_track_codec_string(spec) {
        Ok(codecs) => track.with_codecs(codecs),
        Err(_) => track,
    })
}

/// One track's muxer and the engine id its output goes to.
struct TrackMux {
    id: String,
    mux: CmafMuxStage,
}

/// Run one `dashif_cmaf_push` output over `trunk` until `cancel` fires or an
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

/// Drive one Interface-1 push session.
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
    let mut muxes: HashMap<TrackId, TrackMux> = HashMap::new();
    let mut tracks = Vec::new();
    for spec in specs.iter() {
        let Some(track) = cmaf_track(spec, target) else {
            continue;
        };
        let cut = FragmentCut::AnchorKeyframe {
            track: spec.track_id,
            target,
        };
        let mut mux = CmafMuxStage::new(
            spec.timescale,
            cut,
            FIRST_FRAGMENT,
            isobmff::Limits::for_profile(broadcast_core::Profile::Server),
        );
        if mux
            .feed(
                MuxInput::Track(Box::new(spec.clone())),
                broadcast_core::stage::Instant::ZERO,
            )
            .is_err()
        {
            continue;
        }
        tracks.push(track.clone());
        muxes.insert(spec.track_id, TrackMux { id: track.id, mux });
    }
    tracing::info!(
        point = %crate::redact::redact_destination(config.publishing_point().as_str()),
        tracks = tracks.len(),
        "dashif cmaf push starting"
    );
    let mut sender = CmafSender::new(config, tracks, now());
    let mut in_flight = tokio::task::JoinSet::new();
    loop {
        if sender.is_stopped() || cancel.is_cancelled() {
            return;
        }
        while let Some(item) = cursor.poll() {
            if let SampleCursorItem::Timed { track_id, sample } = item
                && let Some(track) = muxes.get_mut(&track_id)
            {
                let fed = track.mux.feed(
                    MuxInput::Sample {
                        track: track_id,
                        sample,
                    },
                    now(),
                );
                if let Err(error) = fed {
                    tracing::warn!(%error, track = track.id, "dashif cmaf push: sample refused");
                }
                while let Some(output) = track.mux.poll() {
                    match output {
                        MuxOutput::Init(bytes) => sender.on_header(&track.id, bytes, now()),
                        MuxOutput::Segment(segment) => {
                            let summary = &segment.summary;
                            let ticks = u128::from(summary.duration);
                            let scale = u128::from(summary.timescale.max(1));
                            let nanos = ticks * Duration::from_secs(1).as_nanos() / scale;
                            let duration =
                                Duration::from_nanos(u64::try_from(nanos).unwrap_or_default());
                            sender.on_segment(&track.id, segment.bytes.clone(), duration, now());
                        }
                        _ => {}
                    }
                }
            }
        }
        while let Some(request) = sender.poll(now()) {
            let timeout = request
                .deadline
                .map(|deadline| deadline.saturating_duration_since(now()));
            in_flight.spawn(perform(client.clone(), request, timeout));
        }
        log_events(&mut sender);
        let wait = sender
            .next_deadline()
            .map(|at| at.saturating_duration_since(now()))
            .unwrap_or(TRUNK_WAKE_CAP)
            .min(TRUNK_WAKE_CAP);
        tokio::select! {
            () = cancel.cancelled() => {}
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
                            sender.on_response(id, &response, now());
                        }
                        Err(failure) => sender.on_failure(id, failure, now()),
                    }
                }
            }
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

fn log_events(sender: &mut CmafSender) {
    while let Some(event) = sender.next_event() {
        match &event {
            CmafSenderEvent::Uploaded { .. } => tracing::debug!(?event, "dashif cmaf push"),
            CmafSenderEvent::Stopped { status } => {
                tracing::error!(%status, "dashif cmaf push stopped: the receiver refused the credentials");
            }
            other => tracing::warn!(event = ?other, "dashif cmaf push"),
        }
    }
}
