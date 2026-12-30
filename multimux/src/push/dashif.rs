//! DASH-IF Live Media Ingest Interface-2 push output (#4538, #4880): the
//! route's fMP4 segments uploaded as an HLS or DASH presentation to a
//! receiving entity.
//!
//! [`dash_runtime::ingest::interface2::sender::Sender`] decides every
//! request, retry, give-up, redirect, challenge answer, discontinuity and
//! delete; this driver feeds it the `Trunk`'s finished segments, the route's
//! init segment and any loss its cursor reports, performs the requests it
//! asks for with an HTTP client that follows no redirect itself (the engine
//! does, §5.3 item 6) and presents the configured TLS client certificate,
//! and logs what it reports. When the output stops it ends the stream
//! (`EXT-X-ENDLIST`) and sends what is left before it returns.

use std::sync::Arc;

use bytes::Bytes;
use dash_runtime::ingest::interface2::sender::{
    DashManifest, DeletePolicy, ObjectKind, OutboundRequest, OutgoingSegment, ResponseHead, Sender,
    SenderConfig, SenderEvent, SenderLimits, SenderTimings, TransportFailure,
};
use media_plane::trunk::{SegmentCursorItem, SegmentEntry, Trunk};
use tokio_util::sync::CancellationToken;

use crate::clock::{HostClock, SystemHostClock};
use crate::config::DashifPushSpec;
use crate::defaults::TRUNK_WAKE_CAP;
use crate::push::status::{PushOutputStatus, PushState};
use crate::push::{RefusalBackoff, RefusalStep};
use crate::source::damage_log::DamageLog;

/// The media playlist name when the config gives none.
const DEFAULT_PLAYLIST_NAME: &str = "media";

/// The `User-Agent` every request carries (§5.1).
const USER_AGENT: &str = concat!("multimux/", env!("CARGO_PKG_VERSION"));

/// How long a stopping output keeps sending what is left: the end-of-stream
/// playlist and anything queued before it.
const END_DRAIN: std::time::Duration = std::time::Duration::from_secs(5);

/// The engine configuration of a `dashif_push` output whose session started
/// at `started`, or the config field and reason it is refused for.
pub(crate) fn sender_config(
    spec: &DashifPushSpec,
    started: jiff::Timestamp,
) -> Result<SenderConfig, (crate::error::ConfigField, String)> {
    use crate::error::ConfigField;
    let publishing_point = url::Url::parse(&spec.url)
        .map_err(|e| (ConfigField::RoutesOutputsUrl, format!("bad URL: {e}")))?;
    let session = SenderConfig::session_url_at(&publishing_point, started)
        .map_err(|e| (ConfigField::RoutesOutputsUrl, e.to_string()))?;
    let delete = match spec.delete_after_secs {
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
    let config = SenderConfig::new(
        session,
        spec.playlist_name
            .as_deref()
            .unwrap_or(DEFAULT_PLAYLIST_NAME),
        USER_AGENT,
        SenderTimings::for_profile(broadcast_core::Profile::Server),
        SenderLimits::for_profile(broadcast_core::Profile::Server),
        delete,
    )
    .map_err(|e| {
        let field = match e {
            dash_runtime::ingest::interface2::sender::SenderConfigError::InvalidSessionUrl => {
                ConfigField::RoutesOutputsUrl
            }
            dash_runtime::ingest::interface2::sender::SenderConfigError::DeleteWaitOutOfRange => {
                ConfigField::RoutesOutputsDeleteAfterSecs
            }
            _ => ConfigField::RoutesOutputsPlaylistName,
        };
        (field, e.to_string())
    })?;
    let config = match spec.manifest {
        crate::config::PushManifest::Dash => config.with_dash(DashManifest::new(started)),
        _ => config,
    };
    Ok(match &spec.auth {
        Some(auth) => config.with_credentials(auth.to_credentials()),
        None => config,
    })
}

/// Where and how often a push logs the segments it lost, and the status it
/// keeps up to date.
#[derive(Clone, Copy)]
pub(crate) struct DamageLogging<'a> {
    pub(crate) route: &'a str,
    pub(crate) interval: std::time::Duration,
    pub(crate) status: Option<&'a PushOutputStatus>,
}

/// Run one `dashif_push` output over `trunk`, its init segment read from
/// `init`, until `cancel` fires or `reconnect` gives up on a receiver that keeps refusing the credentials.
pub(crate) async fn run_dashif_push<I>(
    spec: &DashifPushSpec,
    trunk: Arc<Trunk>,
    init: I,
    reconnect: broadcast_net::backoff::ReconnectPolicy,
    cancel: CancellationToken,
    damage_log: DamageLogging<'_>,
) where
    I: Fn() -> Option<Bytes>,
{
    let config = match sender_config(spec, jiff::Timestamp::now()) {
        Ok(config) => config,
        Err((field, reason)) => {
            tracing::error!(%field, reason, "dashif push output skipped");
            return;
        }
    };
    let Some(client) = push_client(
        spec.client_certificate.as_ref(),
        config.timings().connect_timeout,
        "dashif push",
    ) else {
        return;
    };
    drive_dashif_push(&client, trunk, init, config, reconnect, cancel, damage_log).await;
}

/// Drive one Interface-2 push session.
pub(crate) async fn drive_dashif_push<I>(
    client: &reqwest::Client,
    trunk: Arc<Trunk>,
    init: I,
    config: SenderConfig,
    reconnect: broadcast_net::backoff::ReconnectPolicy,
    cancel: CancellationToken,
    damage_logging: DamageLogging<'_>,
) where
    I: Fn() -> Option<Bytes>,
{
    let mut damage_log = DamageLog::default();
    let clock = SystemHostClock::new();
    let now = || broadcast_core::stage::Instant::from_micros(clock.mono_us());
    tracing::info!(
        session = %crate::redact::redact_destination(config.session_url().as_str()),
        "dashif push starting"
    );
    let mut sender = Sender::new(config);
    let mut cursor = trunk.subscribe_segments();
    let mut refusals = RefusalBackoff::new(reconnect);
    let status = damage_logging.status;
    loop {
        if sender.is_stopped() {
            log_events(&mut sender, status);
            if cancel.is_cancelled() {
                return;
            }
            match refusals.on_stopped() {
                RefusalStep::GiveUp => {
                    tracing::warn!(
                        attempts = refusals.attempts(),
                        "dashif push gives up: the receiver kept refusing the credentials"
                    );
                    if let Some(status) = status {
                        status.set_state(PushState::GivenUp);
                    }
                    return;
                }
                RefusalStep::Resume => sender.restart(),
                RefusalStep::Wait(_) => {}
            }
        }
        if cancel.is_cancelled() {
            finish(client, &mut sender, &now, status).await;
            return;
        }
        while let Some(item) = cursor.poll() {
            match item {
                SegmentCursorItem::Segment(entry) => {
                    hand_segment(&mut sender, &entry, init(), now());
                }
                SegmentCursorItem::Terminated => {
                    finish(client, &mut sender, &now, status).await;
                    return;
                }
                other => {
                    if let Some(status) = status {
                        status.add_units_dropped(match &other {
                            SegmentCursorItem::Lagged { skipped }
                            | SegmentCursorItem::Gap { skipped } => *skipped,
                            _ => 1,
                        });
                    }
                    if let Some(damage) = other.damage() {
                        damage_log.note(
                            damage_logging.route,
                            "dashif_push",
                            "segments lost before upload",
                            &damage,
                            now(),
                        );
                    }
                    sender.on_lost();
                }
            }
        }
        while let Some(request) = sender.poll(now()) {
            perform(client, &mut sender, request, &now, status).await;
        }
        damage_log.tick(now(), damage_logging.interval);
        log_events(&mut sender, status);
        let wait = sender
            .next_deadline()
            .map(|at| at.saturating_duration_since(now()))
            .unwrap_or(TRUNK_WAKE_CAP)
            .min(TRUNK_WAKE_CAP);
        tokio::select! {
            () = cancel.cancelled() => {}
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

/// Hand one closed segment to the sender. A segment without bytes is time the
/// source did not deliver: nothing is uploaded for it and the next segment
/// carries the break, as for segments lost before they reached the sender.
fn hand_segment(
    sender: &mut Sender,
    entry: &SegmentEntry,
    init: Option<Bytes>,
    now: broadcast_core::stage::Instant,
) {
    if entry.bytes.is_empty() {
        sender.on_lost();
        return;
    }
    if let Some(bytes) = init {
        sender.on_init(bytes, now);
    }
    let segment = OutgoingSegment::new(entry.bytes.clone(), entry.duration)
        .with_discontinuous(entry.discontinuous);
    sender.on_segment(segment, now);
}

/// End the stream and send what is left, for at most [`END_DRAIN`].
async fn finish<F>(
    client: &reqwest::Client,
    sender: &mut Sender,
    now: &F,
    status: Option<&PushOutputStatus>,
) where
    F: Fn() -> broadcast_core::stage::Instant,
{
    sender.on_end(now());
    let drain = async {
        while !sender.is_stopped() {
            match sender.poll(now()) {
                Some(request) => perform(client, sender, request, now, status).await,
                None => match sender.next_deadline() {
                    Some(at) => tokio::time::sleep(at.saturating_duration_since(now())).await,
                    None => break,
                },
            }
        }
    };
    let _ = tokio::time::timeout(END_DRAIN, drain).await;
    log_events(sender, status);
}

async fn perform<F>(
    client: &reqwest::Client,
    sender: &mut Sender,
    request: OutboundRequest,
    now: &F,
    status: Option<&PushOutputStatus>,
) where
    F: Fn() -> broadcast_core::stage::Instant,
{
    let outcome = send(client, &request, now()).await;
    note_outcome(status, &outcome, request.body.len() as u64);
    match outcome {
        Ok(answer) => sender.on_response(request.id, &answer.head(), now()),
        Err(failure) => sender.on_failure(request.id, failure, now()),
    }
}

/// The HTTP client of a push: no redirect followed (the engine does), the
/// configured TLS client certificate presented. Logs and returns `None` when
/// it cannot be built.
pub(crate) fn push_client(
    certificate: Option<&crate::config::ClientCertificateSpec>,
    connect_timeout: std::time::Duration,
    what: &str,
) -> Option<reqwest::Client> {
    let identity = match certificate
        .map(crate::source::client_host::client_identity)
        .transpose()
    {
        Ok(identity) => identity,
        Err(reason) => {
            tracing::error!(reason, "{what} output skipped: client certificate");
            return None;
        }
    };
    match crate::source::client_host::http_client_with(identity, Some(connect_timeout)) {
        Ok(client) => Some(client),
        Err(error) => {
            tracing::error!(%error, "{what}: no HTTP client");
            None
        }
    }
}

/// The parts of a response the engine reads, owned so a task can return it.
pub(crate) struct Answer {
    status: http::StatusCode,
    location: Option<String>,
    challenge: Option<String>,
}

impl Answer {
    pub(crate) fn head(&self) -> ResponseHead<'_> {
        let mut head = ResponseHead::new(self.status);
        if let Some(location) = self.location.as_deref() {
            head = head.with_location(location);
        }
        if let Some(challenge) = self.challenge.as_deref() {
            head = head.with_www_authenticate(challenge);
        }
        head
    }
}

/// Send `request` at `now`, bounded by its deadline.
pub(crate) async fn send(
    client: &reqwest::Client,
    request: &OutboundRequest,
    now: broadcast_core::stage::Instant,
) -> Result<Answer, TransportFailure> {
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
    if let Some(deadline) = request.deadline {
        builder = builder.timeout(deadline.saturating_duration_since(now));
    }
    match builder.send().await {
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
    }
}

/// What the receiver's answer, or the lack of one, says about the push.
pub(crate) fn note_outcome(
    status: Option<&PushOutputStatus>,
    outcome: &Result<Answer, TransportFailure>,
    body_len: u64,
) {
    let Some(status) = status else { return };
    match outcome {
        Ok(answer) => note_response(status, answer.status, body_len),
        Err(failure) => {
            status.set_error(transport_failure_text(*failure).to_owned());
            status.set_state(PushState::BackingOff);
        }
    }
}

fn log_events(sender: &mut Sender, status: Option<&PushOutputStatus>) {
    while let Some(event) = sender.next_event() {
        log_event(&event);
        if let Some(status) = status {
            note_event(status, &event);
        }
    }
}

pub(crate) fn transport_failure_text(failure: TransportFailure) -> &'static str {
    match failure {
        TransportFailure::Timeout => "the request timed out",
        _ => "the connection failed",
    }
}

/// What one answer of the receiver says about the push: a `2xx` is live and
/// carries its body, a refusal of the credentials is `refused`, any other
/// error answer is `backing_off`; a redirect says nothing.
pub(crate) fn note_response(status: &PushOutputStatus, code: http::StatusCode, body_len: u64) {
    if code.is_success() {
        status.live_again();
        status.add_bytes_sent(body_len);
    } else if matches!(
        code,
        http::StatusCode::UNAUTHORIZED | http::StatusCode::FORBIDDEN
    ) {
        status.set_error(format!("the receiver answered {code}"));
        status.set_state(PushState::Refused);
    } else if code.is_client_error() || code.is_server_error() {
        status.set_error(format!("the receiver answered {code}"));
        status.set_state(PushState::BackingOff);
    }
}

fn note_event(status: &PushOutputStatus, event: &SenderEvent) {
    match event {
        SenderEvent::Uploaded {
            kind: ObjectKind::Segment,
            ..
        }
        | SenderEvent::LateUploaded { .. } => status.add_units_sent(1),
        SenderEvent::GaveUp {
            kind: ObjectKind::Segment,
            ..
        }
        | SenderEvent::BacklogDropped { .. } => status.add_units_dropped(1),
        SenderEvent::Stopped { status: code } => {
            status.set_error(format!("the receiver answered {code}"));
            status.set_state(PushState::Refused);
        }
        _ => {}
    }
}

fn log_event(event: &SenderEvent) {
    let redacted = |url: &url::Url| crate::redact::redact_destination(url.as_str());
    match event {
        SenderEvent::Uploaded { kind, url } => {
            tracing::debug!(event = "Uploaded", ?kind, url = %redacted(url), "dashif push");
        }
        SenderEvent::Deleted { url } => {
            tracing::debug!(event = "Deleted", url = %redacted(url), "dashif push");
        }
        SenderEvent::LateUploaded { url } => {
            tracing::warn!(event = "LateUploaded", url = %redacted(url), "dashif push");
        }
        SenderEvent::GaveUp { kind, url, cause } => {
            tracing::warn!(event = "GaveUp", ?kind, url = %redacted(url), ?cause, "dashif push");
        }
        SenderEvent::BacklogDropped { url } => {
            tracing::warn!(event = "BacklogDropped", url = %redacted(url), "dashif push");
        }
        SenderEvent::DeleteFailed { url } => {
            tracing::warn!(event = "DeleteFailed", url = %redacted(url), "dashif push");
        }
        SenderEvent::SessionMoved { url } => {
            tracing::warn!(event = "SessionMoved", url = %redacted(url), "dashif push");
        }
        SenderEvent::ManifestUnrenderable => {
            tracing::warn!(event = "ManifestUnrenderable", "dashif push");
        }
        SenderEvent::Stopped { status } => {
            tracing::warn!(%status, "dashif push stopped: the receiver refused the credentials; trying again after a backoff");
        }
        _ => tracing::warn!(event = "other", "dashif push"),
    }
}

#[cfg(all(test, feature = "whip", feature = "whep"))]
mod tests {
    use super::*;
    use dash_runtime::ingest::interface2::sender::{GiveUpCause, ObjectKind};

    #[test]
    fn no_event_logs_the_secrets_of_its_url() {
        let url = || {
            url::Url::parse("https://admin:hunter2@cdn.example/app/STREAMKEY123/s-1.m4s?token=abc")
                .expect("url")
        };
        let kind = ObjectKind::Segment;
        let events = [
            SenderEvent::Uploaded { kind, url: url() },
            SenderEvent::LateUploaded { url: url() },
            SenderEvent::GaveUp {
                kind,
                url: url(),
                cause: GiveUpCause::Expired,
            },
            SenderEvent::BacklogDropped { url: url() },
            SenderEvent::Deleted { url: url() },
            SenderEvent::DeleteFailed { url: url() },
            SenderEvent::SessionMoved { url: url() },
        ];
        let logs = crate::testutil::logged(|| events.iter().for_each(log_event));
        assert_eq!(
            logs.matches("https://cdn.example/<redacted>").count(),
            events.len(),
            "{logs}"
        );
        crate::testutil::assert_no_push_secret(&logs);
    }

    #[test]
    fn a_refused_push_logs_no_secret_of_its_url() {
        let spec =
            DashifPushSpec::new("https://admin:hunter2@cdn.example/app/STREAMKEY123?token=abc");
        let logs = crate::testutil::logged(|| {
            let mut errors = String::new();
            match sender_config(&spec, jiff::Timestamp::UNIX_EPOCH) {
                Ok(config) => {
                    let now = broadcast_core::stage::Instant::ZERO;
                    let mut sender = Sender::new(config);
                    let segment = OutgoingSegment::new(
                        Bytes::from_static(b"segment"),
                        std::time::Duration::from_secs(2),
                    );
                    sender.on_init(Bytes::from_static(b"init"), now);
                    sender.on_segment(segment, now);
                    while let Some(request) = sender.poll(now) {
                        let refused = ResponseHead::new(http::StatusCode::PERMANENT_REDIRECT);
                        sender.on_response(request.id, &refused, now);
                    }
                    log_events(&mut sender, None);
                }
                Err((_, reason)) => errors.push_str(&reason),
            }
            tracing::warn!(errors, ?spec, "config");
        });
        assert!(logs.contains("GaveUp"), "{logs}");
        crate::testutil::assert_no_push_secret(&logs);
    }

    #[test]
    fn segments_without_bytes_are_not_uploaded_and_break_the_timeline() {
        let spec = DashifPushSpec::new("https://cdn.example/app/STREAMKEY123");
        let config = sender_config(&spec, jiff::Timestamp::UNIX_EPOCH).expect("config");
        let mut sender = Sender::new(config);
        let now = broadcast_core::stage::Instant::ZERO;
        let secs = std::time::Duration::from_secs(2);
        let pattern = [false, true, true, false, true];
        let mut bodies: Vec<(String, Bytes)> = Vec::new();
        for (seq, empty) in (1u32..).zip(pattern) {
            let bytes = if empty {
                Bytes::new()
            } else {
                Bytes::from(vec![7u8; 16])
            };
            let entry = SegmentEntry::new(
                bytes,
                media_plane::ids::SegmentSeq::new(seq),
                secs,
                now,
                false,
            );
            hand_segment(&mut sender, &entry, Some(Bytes::from_static(b"init")), now);
            while let Some(request) = sender.poll(now) {
                bodies.push((request.url.path().to_owned(), request.body.clone()));
                let ok = ResponseHead::new(http::StatusCode::OK);
                sender.on_response(request.id, &ok, now);
            }
        }
        let segments: Vec<_> = bodies
            .iter()
            .filter(|(p, _)| p.contains("segment"))
            .collect();
        assert_eq!(segments.len(), 2, "{bodies:?}");
        assert!(
            segments.iter().all(|(_, body)| !body.is_empty()),
            "{bodies:?}"
        );
        let (_, playlist) = bodies
            .iter()
            .rev()
            .find(|(p, _)| p.ends_with(".m3u8"))
            .expect("a playlist");
        let playlist = String::from_utf8_lossy(playlist);
        assert_eq!(playlist.matches("#EXTINF").count(), 2, "{playlist}");
        let discontinuities = playlist.matches("#EXT-X-DISCONTINUITY\n").count();
        assert_eq!(discontinuities, 1, "{playlist}");
    }
}
