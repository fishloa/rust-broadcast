//! The DASH-IF Live Media Ingest Interface-1 (CMAF ingest) source: uploads
//! CMAF tracks to a receiving entity, one CMAF header and then one CMAF
//! segment per request body, per track, and answers each response as §5.3
//! and §6.2 direct (#4882).
//!
//! DASH-IF Live Media Ingest v1.3
//! (`private/specs-verified/dash/dashif-ingest/dashif-live-media-ingest-v1.3.md`):
//! - §6.2 item 1: the session starts with an empty request to the
//!   publishing point.
//! - §6.2 item 2: with [`CmafNaming::Manifest`], a DASH manifest with a
//!   `.mpd` extension goes up to the publishing point next, shaped as item 16
//!   requires: one Period at `PT0S` (16e, 16h), `availabilityStartTime` the
//!   Unix epoch (16e), no `BaseURL` (16d), one AdaptationSet per track (a
//!   switching set of one, 16f), and the same `SegmentTemplate@initialization`
//!   (`$RepresentationID$/init.mp4`) and `@media`
//!   (`$RepresentationID$/$Number$.m4s`) on every one (16a-c). With
//!   [`CmafNaming::Extensions`] no manifest is sent (item 2 is a SHOULD; the
//!   grouping is then trivial) and each track's objects take its CMAF file
//!   extension (`.cmfv`, `.cmfa`, `.cmft`, `.cmfm`) under its own path.
//! - §6.2 item 2: the session is initiated by at least one CMAF header for
//!   every track: no segment goes up before each track's header has.
//! - §6.2 items 3, 9, 11: one CMAF segment per request body, under the
//!   track's own relative path, numbered from 1 up by one.
//! - §6.2 item 6 and §5.3 item 2: after an error response or a transport
//!   failure on a track, its CMAF header goes up again before its next
//!   segment; a failed segment is resent until three segment durations have
//!   passed since its first attempt, then left behind.
//! - §5.2 items 6-8, §5.3 items 1 and 6: credentials, the `403` stop, the
//!   connect bound and redirects as the Interface-2 sender handles them
//!   ([`crate::ingest::interface2::sender`]).
//! - §5.2 item 20: the tracks go up in parallel, one request in flight per
//!   track (the host may give each its own connection).
//!
//! The sender passes the CMAF segments it is given unchanged: the `prft`
//! (§6.2 item 21), `lmsg` (item 18) and `slat` (item 17) signalling are the
//! producer's to write.

use std::collections::VecDeque;
use std::time::Duration;

use broadcast_auth::{Authenticator, Credentials, RequestContext};
use broadcast_core::impl_spec_display;
use broadcast_core::stage::Instant;
use broadcast_dash::{
    AdaptationSet, Mpd, Period, PresentationType, Representation, SegmentTemplate,
};
use bytes::Bytes;
use http::{Method, StatusCode};
use url::Url;

use super::interface2::sender::{
    OutboundRequest, RequestId, ResponseHead, SenderLimits, SenderTimings, TransportFailure,
    may_redirect_to,
};

/// §6.2 item 16a: the one initialization template.
const INIT_TEMPLATE: &str = "$RepresentationID$/init.mp4";
/// §6.2 item 16a: the one media template, `$Number$` addressed.
const MEDIA_TEMPLATE: &str = "$RepresentationID$/$Number$.m4s";
/// §6.2 item 11: segment numbers start at one and increase by one.
const FIRST_SEGMENT_NUMBER: u64 = 1;
/// §5.3 item 2: a failed segment is resent while less than three segment
/// durations have passed.
const RESEND_SEGMENT_DURATIONS: u32 = 3;
/// The full profile (ISO/IEC 23009-1 §8.2).
const DASH_FULL_PROFILE: &str = "urn:mpeg:dash:profile:full:2011";
/// The MPD's Period id.
const PERIOD_ID: &str = "0";

/// How objects are named under the publishing point.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum CmafNaming {
    /// A DASH manifest (`manifest.mpd`) names every object through the one
    /// pair of templates §6.2 item 16 requires.
    Manifest,
    /// No manifest; each track's objects take its CMAF file extension.
    Extensions,
}

impl CmafNaming {
    /// The lowercase naming label.
    #[must_use]
    pub fn name(&self) -> &'static str {
        match self {
            CmafNaming::Manifest => "manifest",
            CmafNaming::Extensions => "extensions",
        }
    }
}

impl_spec_display!(CmafNaming);

/// What a CMAF track carries, for its MIME type and file extension.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum CmafMedia {
    /// Video (`video/mp4`, `.cmfv`).
    Video,
    /// Audio (`audio/mp4`, `.cmfa`).
    Audio,
    /// Timed text (`application/mp4`, `.cmft`).
    Text,
    /// Timed metadata (`application/mp4`, `.cmfm`).
    Metadata,
}

impl CmafMedia {
    /// The lowercase media label, also the DASH `@contentType`.
    #[must_use]
    pub fn name(&self) -> &'static str {
        match self {
            CmafMedia::Video => "video",
            CmafMedia::Audio => "audio",
            CmafMedia::Text => "text",
            CmafMedia::Metadata => "metadata",
        }
    }

    fn mime_type(self) -> &'static str {
        match self {
            CmafMedia::Video => super::interface2::object::MIME_VIDEO_MP4,
            CmafMedia::Audio => super::interface2::object::MIME_AUDIO_MP4,
            CmafMedia::Text | CmafMedia::Metadata => {
                super::interface2::object::MIME_APPLICATION_MP4
            }
        }
    }

    fn extension(self) -> super::interface2::object::Extension {
        use super::interface2::object::Extension;
        match self {
            CmafMedia::Video => Extension::Cmfv,
            CmafMedia::Audio => Extension::Cmfa,
            CmafMedia::Text => Extension::Cmft,
            CmafMedia::Metadata => Extension::Cmfm,
        }
    }
}

impl_spec_display!(CmafMedia);

/// One CMAF track to upload.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct CmafTrack {
    /// Its `Representation@id`, also its relative path.
    pub id: String,
    /// What it carries.
    pub media: CmafMedia,
    /// Its media timescale (the `mdhd` timescale).
    pub timescale: u32,
    /// Its nominal segment duration, for `SegmentTemplate@duration`.
    pub segment_duration: Duration,
    /// `Representation@bandwidth`, bits per second.
    pub bandwidth: u64,
    /// `Representation@codecs`, when known.
    pub codecs: Option<String>,
}

impl CmafTrack {
    /// A track `id` carrying `media` in `timescale`, segmented every
    /// `segment_duration`, at `bandwidth` bits per second.
    #[must_use]
    pub fn new(
        id: impl Into<String>,
        media: CmafMedia,
        timescale: u32,
        segment_duration: Duration,
        bandwidth: u64,
    ) -> Self {
        Self {
            id: id.into(),
            media,
            timescale,
            segment_duration,
            bandwidth,
            codecs: None,
        }
    }

    /// Set `Representation@codecs`.
    #[must_use]
    pub fn with_codecs(mut self, codecs: impl Into<String>) -> Self {
        self.codecs = Some(codecs.into());
        self
    }
}

/// Why a CMAF sender configuration was refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum CmafSenderConfigError {
    /// The publishing point is not an `http(s)` URL ending in `/`.
    #[error("publishing point must be an http(s) URL ending in '/'")]
    InvalidPublishingPoint,
}

/// A CMAF ingest source's configuration.
#[derive(Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct CmafSenderConfig {
    publishing_point: Url,
    naming: CmafNaming,
    credentials: Option<Credentials>,
    redirect_origins: Vec<url::Origin>,
    user_agent: String,
    timings: SenderTimings,
    limits: SenderLimits,
}

impl std::fmt::Debug for CmafSenderConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CmafSenderConfig")
            .field("publishing_point", &self.publishing_point.as_str())
            .field("naming", &self.naming)
            .field("credentials", &self.credentials.as_ref().map(|_| "***"))
            .field("redirect_origins", &self.redirect_origins)
            .field("user_agent", &self.user_agent)
            .field("timings", &self.timings)
            .field("limits", &self.limits)
            .finish()
    }
}

impl CmafSenderConfig {
    /// Upload to `publishing_point` (a directory URL, `POST_URL` of §6.2),
    /// naming objects as `naming` says, every request carrying `user_agent`
    /// (§5.1). Userinfo in the URL becomes the credentials.
    ///
    /// # Errors
    /// [`CmafSenderConfigError::InvalidPublishingPoint`].
    pub fn new(
        publishing_point: Url,
        naming: CmafNaming,
        user_agent: &str,
        timings: SenderTimings,
        limits: SenderLimits,
    ) -> Result<Self, CmafSenderConfigError> {
        let http = matches!(publishing_point.scheme(), "http" | "https");
        if !http || !publishing_point.path().ends_with('/') || publishing_point.cannot_be_a_base() {
            return Err(CmafSenderConfigError::InvalidPublishingPoint);
        }
        let credentials = broadcast_auth::credentials_from_url(&publishing_point)
            .map_err(|_| CmafSenderConfigError::InvalidPublishingPoint)?;
        let publishing_point = broadcast_auth::strip_userinfo(&publishing_point)
            .map_err(|_| CmafSenderConfigError::InvalidPublishingPoint)?;
        Ok(Self {
            publishing_point,
            naming,
            credentials,
            redirect_origins: Vec::new(),
            user_agent: user_agent.to_owned(),
            timings,
            limits,
        })
    }

    /// Answer the receiver's challenges with `credentials`.
    #[must_use]
    pub fn with_credentials(mut self, credentials: Credentials) -> Self {
        self.credentials = Some(credentials);
        self
    }

    /// Follow a redirect to `origin` as well as to the publishing point's.
    #[must_use]
    pub fn with_redirect_origin(mut self, origin: url::Origin) -> Self {
        self.redirect_origins.push(origin);
        self
    }

    /// The publishing point, without userinfo.
    #[must_use]
    pub fn publishing_point(&self) -> &Url {
        &self.publishing_point
    }

    /// The timings, for the host's connection setup.
    #[must_use]
    pub fn timings(&self) -> &SenderTimings {
        &self.timings
    }
}

/// What the CMAF sender reports.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum CmafSenderEvent {
    /// An object was uploaded.
    Uploaded {
        /// Its track, `None` for the probe and the manifest.
        track: Option<String>,
        /// Where it went.
        url: Url,
    },
    /// A segment was left behind after its resend window, or refused.
    GaveUp {
        /// Its track.
        track: String,
        /// Where it was going.
        url: Url,
        /// The last status, `None` after a transport failure.
        status: Option<StatusCode>,
    },
    /// The session stopped on an authentication failure (§5.2 item 8,
    /// §5.3 item 4).
    Stopped {
        /// The last status.
        status: StatusCode,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Probe,
    Manifest,
    Header,
    Segment,
}

#[derive(Debug, Clone)]
struct Pending {
    kind: Kind,
    url: Url,
    body: Bytes,
    content_type: Option<&'static str>,
    not_before: Instant,
    give_up_at: Option<Instant>,
    duration: Duration,
    client_errors: u32,
    redirects: u32,
    challenged: bool,
}

#[derive(Debug)]
struct TrackState {
    track: CmafTrack,
    header: Option<Bytes>,
    header_sent: bool,
    header_ever_sent: bool,
    next_number: u64,
    queue: VecDeque<Pending>,
    in_flight: Option<(RequestId, Pending)>,
}

/// The CMAF ingest source of one live stream session.
#[derive(Debug)]
pub struct CmafSender {
    config: CmafSenderConfig,
    authenticator: Option<Authenticator>,
    session: VecDeque<Pending>,
    session_in_flight: Option<(RequestId, Pending)>,
    tracks: Vec<TrackState>,
    next_request: u64,
    stopped: bool,
    events: VecDeque<CmafSenderEvent>,
}

impl CmafSender {
    /// A session for `tracks`: the probe (§6.2 item 1) and, with
    /// [`CmafNaming::Manifest`], the manifest (item 2) are queued first.
    #[must_use]
    pub fn new(config: CmafSenderConfig, tracks: Vec<CmafTrack>, now: Instant) -> Self {
        let authenticator = match &config.credentials {
            Some(credentials @ Credentials::Bearer { .. }) => {
                Authenticator::from_challenge("", credentials.clone()).ok()
            }
            _ => None,
        };
        let mut sender = Self {
            config,
            authenticator,
            session: VecDeque::new(),
            session_in_flight: None,
            tracks: tracks
                .into_iter()
                .map(|track| TrackState {
                    track,
                    header: None,
                    header_sent: false,
                    header_ever_sent: false,
                    next_number: FIRST_SEGMENT_NUMBER,
                    queue: VecDeque::new(),
                    in_flight: None,
                })
                .collect(),
            next_request: 0,
            stopped: false,
            events: VecDeque::new(),
        };
        let probe = sender.pending(
            Kind::Probe,
            sender.config.publishing_point.clone(),
            Bytes::new(),
            None,
            now,
        );
        sender.session.push_back(probe);
        if sender.config.naming == CmafNaming::Manifest {
            let url = sender.join("manifest.mpd");
            let body = Bytes::from(sender.render_manifest().into_bytes());
            let manifest = sender.pending(
                Kind::Manifest,
                url,
                body,
                Some(super::interface2::object::MIME_MPD),
                now,
            );
            sender.session.push_back(manifest);
        }
        sender
    }

    /// Whether an authentication failure stopped the session.
    #[must_use]
    pub fn is_stopped(&self) -> bool {
        self.stopped
    }

    fn join(&self, name: &str) -> Url {
        self.config
            .publishing_point
            .join(name)
            .unwrap_or_else(|_| self.config.publishing_point.clone())
    }

    fn pending(
        &self,
        kind: Kind,
        url: Url,
        body: Bytes,
        content_type: Option<&'static str>,
        now: Instant,
    ) -> Pending {
        Pending {
            kind,
            url,
            body,
            content_type,
            not_before: now,
            give_up_at: None,
            duration: Duration::ZERO,
            client_errors: 0,
            redirects: 0,
            challenged: false,
        }
    }

    fn object_name(&self, track: &CmafTrack, stem: &str) -> String {
        match self.config.naming {
            CmafNaming::Manifest => {
                let template = if stem == "init" {
                    INIT_TEMPLATE
                } else {
                    MEDIA_TEMPLATE
                };
                let number = stem.parse::<u64>().ok();
                broadcast_dash::template::substitute(
                    template,
                    &track.id,
                    number,
                    None,
                    track.bandwidth,
                )
                .unwrap_or_default()
            }
            CmafNaming::Extensions => {
                format!("{}/{stem}.{}", track.id, track.media.extension().name())
            }
        }
    }

    /// The DASH manifest of §6.2 item 16.
    #[must_use]
    pub fn render_manifest(&self) -> String {
        let mut period = Period::default();
        period.id = Some(PERIOD_ID.to_owned());
        period.start = Some(Duration::ZERO);
        for state in &self.tracks {
            let track = &state.track;
            let mut template = SegmentTemplate::default();
            template.initialization = Some(INIT_TEMPLATE.to_owned());
            template.media = Some(MEDIA_TEMPLATE.to_owned());
            template.multi.start_number = Some(FIRST_SEGMENT_NUMBER);
            template.multi.base.timescale =
                broadcast_core::timescale::Timescale::new(track.timescale);
            let ticks = track
                .segment_duration
                .as_nanos()
                .saturating_mul(u128::from(track.timescale))
                / Duration::from_secs(1).as_nanos();
            template.multi.duration = u64::try_from(ticks).ok();
            let mut rep = Representation::default();
            rep.id = track.id.clone();
            rep.bandwidth = track.bandwidth;
            rep.common.codecs = track.codecs.clone();
            rep.segment.template = Some(template);
            let mut set = AdaptationSet::default();
            set.content_type = Some(track.media.name().to_owned());
            set.common.mime_type = Some(track.media.mime_type().to_owned());
            set.segment_alignment = true;
            set.representations.push(rep);
            period.adaptation_sets.push(set);
        }
        let mut mpd = Mpd::default();
        mpd.kind = PresentationType::Dynamic;
        mpd.profiles = vec![DASH_FULL_PROFILE.to_owned()];
        mpd.availability_start_time = jiff::Timestamp::from_second(0).ok();
        mpd.min_buffer_time = self.tracks.iter().map(|t| t.track.segment_duration).max();
        mpd.periods.push(period);
        mpd.to_xml().unwrap_or_default()
    }

    /// Track `id`'s CMAF header; it goes up before the track's next segment,
    /// and again after any error on the track (§6.2 items 2 and 6).
    pub fn on_header(&mut self, id: &str, bytes: Bytes, _now: Instant) {
        if let Some(state) = self.tracks.iter_mut().find(|t| t.track.id == id)
            && state.header.as_ref() != Some(&bytes)
        {
            state.header = Some(bytes);
            state.header_sent = false;
        }
    }

    /// One CMAF segment of track `id`, of `duration`.
    pub fn on_segment(&mut self, id: &str, bytes: Bytes, duration: Duration, now: Instant) {
        if self.stopped {
            return;
        }
        let Some(index) = self.tracks.iter().position(|t| t.track.id == id) else {
            return;
        };
        let number = self.tracks[index].next_number;
        self.tracks[index].next_number += 1;
        let name = self.object_name(&self.tracks[index].track, &number.to_string());
        let mime = self.tracks[index].track.media.mime_type();
        let url = self.join(&name);
        let mut pending = self.pending(Kind::Segment, url, bytes, Some(mime), now);
        pending.duration = duration;
        pending.give_up_at = now.checked_add(duration.saturating_mul(RESEND_SEGMENT_DURATIONS));
        let state = &mut self.tracks[index];
        state.queue.push_back(pending);
        while state.queue.len() > self.config.limits.max_queued {
            if let Some(dropped) = state.queue.pop_front() {
                self.events.push_back(CmafSenderEvent::GaveUp {
                    track: id.to_owned(),
                    url: dropped.url,
                    status: None,
                });
            }
        }
    }

    /// The next request to perform: the probe and manifest first, then each
    /// track's header and segments, one in flight per track.
    pub fn poll(&mut self, now: Instant) -> Option<OutboundRequest> {
        if self.stopped {
            return None;
        }
        if self.session_in_flight.is_some() {
            return None;
        }
        if let Some(front) = self.session.front()
            && front.not_before <= now
        {
            let pending = self.session.pop_front()?;
            let request = self.request(&pending, now);
            self.session_in_flight = Some((request.id, pending));
            return Some(request);
        }
        if !self.session.is_empty() {
            return None;
        }
        let initiated = self.tracks.iter().all(|t| t.header_ever_sent);
        for index in 0..self.tracks.len() {
            if self.tracks[index].in_flight.is_some() {
                continue;
            }
            self.expire(index, now);
            let state = &self.tracks[index];
            let header_due = !state.header_sent && state.header.is_some();
            let due = if header_due && !state.header_ever_sent {
                true
            } else {
                initiated && state.queue.front().is_some_and(|p| p.not_before <= now)
            };
            if !due {
                continue;
            }
            let pending = if header_due {
                let name = self.object_name(&state.track, "init");
                let mime = state.track.media.mime_type();
                let body = state.header.clone().unwrap_or_default();
                self.pending(Kind::Header, self.join(&name), body, Some(mime), now)
            } else {
                let Some(pending) = self.tracks[index].queue.pop_front() else {
                    continue;
                };
                pending
            };
            let request = self.request(&pending, now);
            self.tracks[index].in_flight = Some((request.id, pending));
            return Some(request);
        }
        None
    }

    fn expire(&mut self, index: usize, now: Instant) {
        while let Some(front) = self.tracks[index].queue.front() {
            if front.give_up_at.is_none_or(|at| at > now) {
                break;
            }
            if let Some(gone) = self.tracks[index].queue.pop_front() {
                let track = self.tracks[index].track.id.clone();
                self.events.push_back(CmafSenderEvent::GaveUp {
                    track,
                    url: gone.url,
                    status: None,
                });
            }
        }
    }

    fn request(&mut self, pending: &Pending, now: Instant) -> OutboundRequest {
        let id = RequestId::from_counter(self.next_request);
        self.next_request += 1;
        let authorization = self.authenticator.as_mut().and_then(|a| {
            let ctx = RequestContext::new(Method::PUT.as_str(), pending.url.path())
                .with_body(&pending.body);
            a.authorization(&ctx).ok()
        });
        let span = if pending.duration.is_zero() {
            self.config.timings.connect_timeout
        } else {
            pending.duration
        };
        OutboundRequest {
            id,
            method: Method::PUT,
            url: pending.url.clone(),
            content_type: pending.content_type,
            user_agent: self.config.user_agent.clone(),
            authorization,
            body: pending.body.clone(),
            connect_timeout: self.config.timings.connect_timeout,
            deadline: pending.give_up_at.or_else(|| now.checked_add(span)),
        }
    }

    /// When the engine next has a request due, if it is waiting for one.
    #[must_use]
    pub fn next_deadline(&self) -> Option<Instant> {
        if self.stopped {
            return None;
        }
        let session = self.session.front().map(|p| p.not_before);
        let tracks = self
            .tracks
            .iter()
            .filter(|t| t.in_flight.is_none())
            .filter_map(|t| t.queue.front().map(|p| p.not_before));
        session.into_iter().chain(tracks).min()
    }

    /// The response to request `id`.
    pub fn on_response(&mut self, id: RequestId, response: &ResponseHead<'_>, now: Instant) {
        let Some((track, mut pending)) = self.take(id) else {
            return;
        };
        let status = response.status;
        if status.is_success() {
            self.complete(track, pending);
            return;
        }
        if let Some(index) = track {
            self.tracks[index].header_sent = false;
        }
        if status.is_redirection() {
            let target = response.location.and_then(|l| pending.url.join(l).ok());
            match target {
                Some(target)
                    if pending.redirects < self.config.limits.max_redirects
                        && may_redirect_to(
                            &self.config.publishing_point,
                            &target,
                            &self.config.redirect_origins,
                        ) =>
                {
                    pending.redirects += 1;
                    pending.url = target;
                    pending.not_before = now;
                    self.requeue(track, pending);
                }
                _ => self.give_up(track, pending, Some(status)),
            }
        } else if status == StatusCode::UNAUTHORIZED {
            if !pending.challenged && self.answer(response.www_authenticate) {
                pending.challenged = true;
                pending.not_before = now;
                self.requeue(track, pending);
            } else {
                self.stop(status);
            }
        } else if status.is_client_error() {
            if pending.client_errors < self.config.limits.client_error_retries {
                pending.client_errors += 1;
                self.retry(track, pending, now);
            } else if status == StatusCode::FORBIDDEN {
                self.stop(status);
            } else {
                self.give_up(track, pending, Some(status));
            }
        } else {
            self.retry(track, pending, now);
        }
    }

    /// Request `id` ended without a response (§6.2 item 5).
    pub fn on_failure(&mut self, id: RequestId, _failure: TransportFailure, now: Instant) {
        if let Some((track, pending)) = self.take(id) {
            if let Some(index) = track {
                self.tracks[index].header_sent = false;
            }
            self.retry(track, pending, now);
        }
    }

    fn take(&mut self, id: RequestId) -> Option<(Option<usize>, Pending)> {
        if self
            .session_in_flight
            .as_ref()
            .is_some_and(|(r, _)| *r == id)
        {
            return self.session_in_flight.take().map(|(_, p)| (None, p));
        }
        let index = self
            .tracks
            .iter()
            .position(|t| t.in_flight.as_ref().is_some_and(|(r, _)| *r == id))?;
        self.tracks[index]
            .in_flight
            .take()
            .map(|(_, p)| (Some(index), p))
    }

    fn answer(&mut self, challenge: Option<&str>) -> bool {
        let (Some(challenge), Some(credentials)) = (challenge, self.config.credentials.clone())
        else {
            return false;
        };
        match Authenticator::from_challenge(challenge, credentials) {
            Ok(authenticator) => {
                self.authenticator = Some(authenticator);
                true
            }
            Err(_) => false,
        }
    }

    fn retry(&mut self, track: Option<usize>, mut pending: Pending, now: Instant) {
        if pending.give_up_at.is_some_and(|at| at <= now) {
            self.give_up(track, pending, None);
            return;
        }
        pending.not_before = now
            .checked_add(self.config.timings.retry_interval)
            .unwrap_or(now);
        self.requeue(track, pending);
    }

    fn requeue(&mut self, track: Option<usize>, pending: Pending) {
        match track {
            None => self.session.push_front(pending),
            Some(index) if pending.kind == Kind::Header => {
                if let Some(front) = self.tracks[index].queue.front_mut() {
                    front.not_before = front.not_before.max(pending.not_before);
                }
            }
            Some(index) => self.tracks[index].queue.push_front(pending),
        }
    }

    fn give_up(&mut self, track: Option<usize>, pending: Pending, status: Option<StatusCode>) {
        if let Some(index) = track
            && pending.kind == Kind::Header
            && let Some(blocked) = self.tracks[index].queue.pop_front()
        {
            let name = self.tracks[index].track.id.clone();
            self.events.push_back(CmafSenderEvent::GaveUp {
                track: name,
                url: blocked.url,
                status,
            });
        }
        let name = track
            .map(|i| self.tracks[i].track.id.clone())
            .unwrap_or_default();
        self.events.push_back(CmafSenderEvent::GaveUp {
            track: name,
            url: pending.url,
            status,
        });
    }

    fn stop(&mut self, status: StatusCode) {
        self.stopped = true;
        self.session.clear();
        for state in &mut self.tracks {
            state.queue.clear();
        }
        self.events.push_back(CmafSenderEvent::Stopped { status });
    }

    fn complete(&mut self, track: Option<usize>, pending: Pending) {
        if let Some(index) = track
            && pending.kind == Kind::Header
        {
            self.tracks[index].header_sent = true;
            self.tracks[index].header_ever_sent = true;
        }
        self.events.push_back(CmafSenderEvent::Uploaded {
            track: track.map(|i| self.tracks[i].track.id.clone()),
            url: pending.url,
        });
    }

    /// The next event, oldest first.
    pub fn next_event(&mut self) -> Option<CmafSenderEvent> {
        self.events.pop_front()
    }
}
