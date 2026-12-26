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
use dash_runtime::ingest::cmaf_source::CmafSource;
use dash_runtime::ingest::interface2::sender::{
    OutboundRequest, ResponseHead, SenderLimits, SenderTimings, TransportFailure,
};
use media_plane::trunk::{SampleCursorItem, Trunk};
use tokio_util::sync::CancellationToken;

use crate::clock::{HostClock, SystemHostClock};
use crate::config::{CmafPushNaming, DashifCmafPushSpec};
use crate::defaults::{CMAF_PUSH_MAX_FILL, TRUNK_WAKE_CAP};
use crate::push::dashif::{note_response, transport_failure_text};
use crate::push::status::{PushOutputStatus, PushState};
use crate::push::{RefusalBackoff, RefusalStep};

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
        CmafPushNaming::Manifest => CmafNaming::Manifest,
        _ => CmafNaming::Streams,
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
    reconnect: broadcast_net::backoff::ReconnectPolicy,
    cancel: CancellationToken,
    status: &PushOutputStatus,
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
    drive_cmaf_push(
        &client,
        trunk,
        target,
        config,
        reconnect,
        cancel,
        Some(status),
    )
    .await;
}

/// Drive one Interface-1 push session: the Trunk's samples, losses and
/// track set go to the engine, its requests to `client`.
pub(crate) async fn drive_cmaf_push(
    client: &reqwest::Client,
    trunk: Arc<Trunk>,
    target: Duration,
    config: CmafSenderConfig,
    reconnect: broadcast_net::backoff::ReconnectPolicy,
    cancel: CancellationToken,
    status: Option<&PushOutputStatus>,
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
        config,
        &specs,
        target,
        CMAF_PUSH_MAX_FILL,
        isobmff::Limits::for_profile(broadcast_core::Profile::Server),
        wall,
        now(),
    );
    let mut in_flight = tokio::task::JoinSet::new();
    let mut closing: Option<broadcast_core::stage::Instant> = None;
    let mut refusals = RefusalBackoff::new(reconnect);
    loop {
        if source.sender().is_stopped() {
            log_events(&mut source, status);
            if closing.is_some() || cancel.is_cancelled() {
                return;
            }
            match refusals.on_stopped() {
                RefusalStep::GiveUp => {
                    tracing::warn!(
                        attempts = refusals.attempts(),
                        "dashif cmaf push gives up: the receiver kept refusing the credentials"
                    );
                    if let Some(status) = status {
                        status.set_state(PushState::GivenUp);
                    }
                    return;
                }
                RefusalStep::Resume => source.sender().restart(),
                RefusalStep::Wait(_) => {}
            }
        }
        if closing.is_none() && cancel.is_cancelled() {
            source.finish(now());
            closing = now().checked_add(target);
        }
        if let Some(until) = closing
            && (source.sender().is_idle() || until <= now())
        {
            log_events(&mut source, status);
            return;
        }
        if closing.is_none() {
            source.on_tracks(&trunk.tracks(), now());
            while let Some(item) = cursor.poll() {
                hand(&mut source, item, now());
            }
        }
        while let Some(request) = source.sender().poll(now()) {
            let timeout = request
                .deadline
                .map(|deadline| deadline.saturating_duration_since(now()));
            in_flight.spawn(perform(client.clone(), request, timeout));
        }
        log_events(&mut source, status);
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
                if let Ok((id, outcome, body_len)) = done {
                    match outcome {
                        Ok(head) => {
                            if let Some(status) = status {
                                note_response(status, head.status, body_len);
                            }
                            let mut response = ResponseHead::new(head.status);
                            if let Some(location) = head.location.as_deref() {
                                response = response.with_location(location);
                            }
                            if let Some(challenge) = head.challenge.as_deref() {
                                response = response.with_www_authenticate(challenge);
                            }
                            source.sender().on_response(id, &response, now());
                        }
                        Err(failure) => {
                            if let Some(status) = status {
                                status.set_error(transport_failure_text(failure).to_owned());
                                status.set_state(PushState::BackingOff);
                            }
                            source.sender().on_failure(id, failure, now());
                        }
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

/// Hand one item of the Trunk's sample stream to the source: a sample, lost
/// samples, or a writer hand-off (the next writer's decode times do not
/// continue the last one's), also when the hand-off markers themselves
/// were lost.
fn hand(source: &mut CmafSource, item: SampleCursorItem, now: broadcast_core::stage::Instant) {
    match item {
        SampleCursorItem::Timed { track_id, sample } => source.on_sample(track_id, sample, now),
        SampleCursorItem::Lagged { .. } => source.on_lost(now),
        SampleCursorItem::Discontinuity | SampleCursorItem::HandoversLagged { .. } => {
            source.on_discontinuity(now);
        }
        _ => {}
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
    u64,
) {
    let id = request.id;
    let body_len = request.body.len() as u64;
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
    (id, outcome, body_len)
}

fn log_events(source: &mut CmafSource, status: Option<&PushOutputStatus>) {
    while let Some(event) = source.next_event() {
        tracing::warn!(?event, "dashif cmaf push");
    }
    let sender = source.sender();
    while let Some(event) = sender.next_event() {
        log_event(&event);
        if let Some(status) = status {
            note_event(status, &event);
        }
    }
}

fn note_event(status: &PushOutputStatus, event: &CmafSenderEvent) {
    match event {
        CmafSenderEvent::Uploaded { track: Some(_), .. } => status.add_units_sent(1),
        CmafSenderEvent::GaveUp { track: Some(_), .. } => status.add_units_dropped(1),
        CmafSenderEvent::TrackFailed { status: code, .. } => {
            status.set_error(match code {
                Some(code) => format!("the receiver answered {code}"),
                None => "the connection failed".to_owned(),
            });
            status.set_state(PushState::Refused);
        }
        CmafSenderEvent::Stopped { status: code } => {
            status.set_error(format!("the receiver answered {code}"));
            status.set_state(PushState::Refused);
        }
        _ => {}
    }
}

fn log_event(event: &CmafSenderEvent) {
    let redacted = |url: &url::Url| crate::redact::redact_destination(url.as_str());
    match event {
        CmafSenderEvent::Uploaded { track, url } => {
            tracing::debug!(event = "Uploaded", track, url = %redacted(url), "dashif cmaf push");
        }
        CmafSenderEvent::GaveUp { track, url, status } => {
            tracing::warn!(
                event = "GaveUp",
                track,
                url = %redacted(url),
                status = status.map(|s| s.as_u16()),
                "dashif cmaf push"
            );
        }
        CmafSenderEvent::TrackRefused { track } => {
            tracing::warn!(event = "TrackRefused", track, "dashif cmaf push");
        }
        CmafSenderEvent::ManifestUnrenderable => {
            tracing::warn!(event = "ManifestUnrenderable", "dashif cmaf push");
        }
        CmafSenderEvent::Stopped { status } => {
            tracing::warn!(%status, "dashif cmaf push stopped: the receiver refused the credentials; trying again after a backoff");
        }
        CmafSenderEvent::TrackFailed { track, status } => {
            tracing::error!(
                track,
                status = status.map(|s| s.as_u16()),
                "dashif cmaf push: the receiver refused the track's CMAF header; nothing of the track goes up until it takes one"
            );
        }
        _ => tracing::warn!(event = "other", "dashif cmaf push"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use broadcast_core::stage::Instant;
    use dash_runtime::ingest::interface2::sender::ResponseHead;

    #[cfg(all(feature = "whip", feature = "whep"))]
    #[test]
    fn no_event_logs_the_secrets_of_its_url() {
        let url = || {
            url::Url::parse("https://admin:hunter2@cdn.example/app/STREAMKEY123/v/1?token=abc")
                .expect("url")
        };
        let events = [
            CmafSenderEvent::Uploaded {
                track: Some("v".into()),
                url: url(),
            },
            CmafSenderEvent::GaveUp {
                track: None,
                url: url(),
                status: Some(http::StatusCode::NOT_FOUND),
            },
        ];
        let logs = crate::testutil::logged(|| events.iter().for_each(log_event));
        assert_eq!(
            logs.matches("https://cdn.example/<redacted>").count(),
            events.len(),
            "{logs}"
        );
        crate::testutil::assert_no_push_secret(&logs);
    }

    const WALL: i64 = 1_765_000_000;
    const SCALE: u32 = 90_000;

    fn tfdt(segment: &[u8]) -> u64 {
        let child = |body: &[u8], kind: &[u8; 4]| {
            isobmff::BoxIter::new(body)
                .filter_map(Result::ok)
                .find(|b| b.header.box_type.is(kind))
                .map(|b| b.body.to_vec())
                .expect("box")
        };
        let moof = child(segment, &isobmff::segments::MOOF);
        let traf = child(&moof, &isobmff::movie_fragment::TRAF);
        let body = child(&traf, &isobmff::movie_fragment::TFDT);
        isobmff::movie_fragment::TrackFragmentBaseMediaDecodeTimeBox::parse_body(&body)
            .expect("tfdt")
            .base_media_decode_time()
    }

    /// Review 3 m7: a writer hand-off in the Trunk's sample stream (a source
    /// reconnect whose decode times start again) reaches the producer as a
    /// discontinuity: the media after it is anchored to the wall clock
    /// again instead of being run on from the old timeline, and lost
    /// hand-off markers count the same.
    #[test]
    fn a_writer_handoff_reaches_the_producer_as_a_discontinuity() {
        for handoff in [
            SampleCursorItem::Discontinuity,
            SampleCursorItem::HandoversLagged { skipped: 1 },
        ] {
            let track = broadcast_core::ids::TrackId::new(1);
            let spec = transmux::pipeline::TrackSpec::new(
                track,
                std::num::NonZeroU32::new(SCALE).expect("timescale"),
                transmux::CodecConfig::Avc {
                    config: isobmff::avc_config::AVCConfigurationBox::new(
                        isobmff::avc_config::AVCDecoderConfigurationRecord {
                            configuration_version: 1,
                            profile_indication: 0,
                            profile_compatibility: 0,
                            level_indication: 0,
                            length_size_minus_one: 3,
                            sps: Vec::new(),
                            pps: Vec::new(),
                            chroma_format: None,
                            bit_depth_luma_minus8: None,
                            bit_depth_chroma_minus8: None,
                            sps_ext: Vec::new(),
                        },
                    ),
                    width: 16,
                    height: 16,
                },
            );
            let mut point = DashifCmafPushSpec::new("http://h/pp/");
            point.naming = CmafPushNaming::Streams;
            let mut source = CmafSource::new(
                sender_config(&point).expect("config"),
                std::slice::from_ref(&spec),
                Duration::from_secs(1),
                Duration::ZERO,
                isobmff::Limits::for_profile(broadcast_core::Profile::Server),
                jiff::Timestamp::from_second(WALL).expect("wall"),
                Instant::from_millis(0),
            );
            let run = |source: &mut CmafSource, now: Instant| {
                for n in 0..90_i64 {
                    let sample = transmux::Sample::new(
                        vec![0u8; 8],
                        Some(n * 3000),
                        Some(n * 3000),
                        Some(3000),
                        n % 30 == 0,
                    )
                    .expect("sample");
                    hand(
                        source,
                        SampleCursorItem::Timed {
                            track_id: track,
                            sample,
                        },
                        now,
                    );
                }
            };
            let mut starts = Vec::new();
            let mut drain = |source: &mut CmafSource, now: Instant| {
                while let Some(request) = source.sender().poll(now) {
                    if request.body.windows(4).any(|w| w == b"moof") {
                        starts.push(tfdt(&request.body));
                    }
                    source.sender().on_response(
                        request.id,
                        &ResponseHead::new(http::StatusCode::OK),
                        now,
                    );
                }
            };
            run(&mut source, Instant::from_millis(0));
            drain(&mut source, Instant::from_millis(0));
            hand(&mut source, handoff, Instant::from_millis(30_000));
            run(&mut source, Instant::from_millis(30_000));
            source.finish(Instant::from_millis(30_000));
            drain(&mut source, Instant::from_millis(30_000));
            assert_eq!(starts[0], WALL as u64 * SCALE as u64);
            assert!(
                starts.contains(&((WALL as u64 + 30) * SCALE as u64)),
                "anchored again at the hand-off: {starts:?}"
            );
            assert!(starts.windows(2).all(|w| w[0] < w[1]), "{starts:?}");
        }
    }
}
