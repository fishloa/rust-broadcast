//! Host over [`hls_runtime::client::HlsSession`]: per-request connection table, bounded body
//! accumulation, timeouts, retry pacing, and Output-to-Event mapping.

use alloc::collections::{BTreeMap, BTreeSet, VecDeque};
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use core::time::Duration;

use http::{HeaderMap, StatusCode};

use broadcast_core::ids::TrackId;
use hls_runtime::client::{
    Error as CoreError, FetchId, HlsClientConfig, HlsSession, Notice, Output,
    Request as HlsRequest, ResourceId, SessionError, SessionLimits,
};
use url::Url;

use crate::ConnId;
use crate::error::{Error, TransportError};
use crate::events::{AUDIO_TRACK_ID_OFFSET, Action, Config, ErrorKind, Event, Status};
use crate::source::fetch::BodyLimits;
use crate::source::fetch::conn::ConnAlloc;
use crate::source::fetch::deadline;
use crate::source::fetch::inflight::{
    self, HeadRoute, InFlight, Outbox, PurposeKind, ResponseHead, TimeoutClass, Timeouts,
};
use crate::source::fetch::resume::{HeadOutcome, Stash, accept_head};
use crate::source::fetch::retry::{Backoff, RefusedCapture, RetryGate, retry_after};
use crate::source::fetch::whole_micros;
use broadcast_auth::AuthState;
use broadcast_core::stage::Instant;
use broadcast_net::failures::{Attempts, Failure};
use broadcast_net::mono_utc::MonoUtc;

const STATUS_FORBIDDEN: StatusCode = StatusCode::FORBIDDEN;
const STATUS_NOT_FOUND: StatusCode = StatusCode::NOT_FOUND;
const STATUS_GONE: StatusCode = StatusCode::GONE;
const STATUS_RANGE_NOT_SATISFIABLE: StatusCode = StatusCode::RANGE_NOT_SATISFIABLE;

const METHOD_GET: http::Method = http::Method::GET;

const ENCRYPTED_SAMPLE_ENTRIES: [&str; 2] = ["encv", "enca"];
const UNNAMED_TRACK_ID: TrackId = TrackId::new(0);
const FIELD_MAX_MANIFEST_BYTES: &str = "max_manifest_bytes";
const FIELD_MAX_SEGMENT_BYTES: &str = "max_segment_bytes";
const REASON_DAMAGED_FRAGMENT: &str = "damaged_fragment";
const REASON_NON_FRAGMENTED_MP4: &str = "non_fragmented_mp4";
const REASON_TOO_LARGE: &str = "too_large";

/// Which playlist an adapter plays.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Role {
    Main,
    Audio,
}

impl PurposeKind for FetchId {
    fn is_media(self) -> bool {
        !matches!(self, Self::Playlist)
    }

    fn oversize_field(self) -> Option<&'static str> {
        match self {
            Self::Playlist => Some(FIELD_MAX_MANIFEST_BYTES),
            Self::Resource(_) => Some(FIELD_MAX_SEGMENT_BYTES),
            Self::Key(_) | _ => None,
        }
    }

    fn timeout_class(self) -> TimeoutClass {
        match self {
            Self::Playlist | Self::Resource(ResourceId::Init) => TimeoutClass::Manifest,
            Self::Resource(_) => TimeoutClass::Segment,
            Self::Key(_) | _ => TimeoutClass::Aux,
        }
    }
}

type Req = inflight::Req<FetchId, ()>;

pub(crate) struct HlsSource {
    session: HlsSession,
    max_retry_after: Duration,
    max_refused_reason_bytes: usize,
    max_passes: u32,
    body_limits: BodyLimits,
    retry_after: Option<Duration>,
    reserved_id_reported: bool,
    dropped_reported: crate::report_once::ReportOnce<TrackId>,
    skipped_reported: crate::report_once::ReportOnce<(Option<u32>, String)>,
    skipped_kind: Option<ErrorKind>,
    damaged_reported: bool,
    oversize_reported: BTreeSet<&'static str>,
    backoff: Backoff,
    attempt: Attempts,
    max_redirects: u32,
    flight: InFlight<FetchId, ()>,
    stash: Stash<FetchId>,
    parked: Vec<Req>,
    gate: RetryGate,
    refused_captures: BTreeMap<ConnId, RefusedCapture>,
    established: bool,
    live: bool,
    role: Role,
    read_paused: bool,
    actions: VecDeque<Action>,
    events: VecDeque<Event>,
}

impl HlsSource {
    pub(crate) fn new(
        url: &Url,
        config: &Config,
        conn_alloc: ConnAlloc,
        role: Role,
        seed: u64,
    ) -> Result<Self, Error> {
        let limits = SessionLimits::for_profile(config.profile)
            .with_max_in_flight(
                core::num::NonZeroUsize::new(config.max_inflight_segments).ok_or(
                    Error::InvalidConfig(crate::error::ConfigField::MaxInflightSegments),
                )?,
            )
            .with_max_failures(config.max_key_failures);
        let session = HlsSession::new(
            HlsClientConfig::new(
                url.clone(),
                config.ts_http.ts_demux,
                config.hls_limits,
                config
                    .hls_bounds
                    .with_max_segment_failures(config.max_segment_failures),
                config.isobmff_limits,
            )
            .with_max_queued_output_bytes(config.output_bound()?)
            .with_variant_policy(config.variant_policy.clone()),
            limits,
        );
        let backoff = Backoff::new(&config.backoff, seed)
            .map_err(|_| Error::InvalidConfig(crate::error::ConfigField::Backoff))?;
        Ok(Self {
            session,
            max_retry_after: config.ts_http.max_retry_after,
            max_refused_reason_bytes: config.ts_http.max_refused_reason_bytes,
            max_passes: config.max_passes_per_instant,
            body_limits: BodyLimits::from_config(config),
            retry_after: None,
            reserved_id_reported: false,
            dropped_reported: crate::report_once::ReportOnce::new(config.max_reported_notices),
            skipped_reported: crate::report_once::ReportOnce::new(config.max_reported_notices),
            skipped_kind: None,
            damaged_reported: false,
            oversize_reported: BTreeSet::new(),
            backoff,
            attempt: Attempts::default(),
            max_redirects: config.max_redirects,
            flight: InFlight::new(
                Timeouts {
                    manifest: whole_micros(config.request_timeout),
                    segment: whole_micros(config.segment_timeout),
                    aux: whole_micros(config.hls_key_timeout),
                },
                config.segment_inactivity_timeout,
                conn_alloc,
            ),
            stash: Stash::with_segment_budget(
                config.max_segment_bytes,
                config.parked_segments,
                config.max_parked_prefixes,
            ),
            parked: Vec::new(),
            gate: RetryGate::default(),
            refused_captures: BTreeMap::new(),
            established: false,
            live: false,
            role,
            read_paused: false,
            actions: VecDeque::new(),
            events: VecDeque::new(),
        })
    }

    pub(crate) fn take_actions(&mut self) -> VecDeque<Action> {
        core::mem::take(&mut self.actions)
    }

    pub(crate) fn take_events(&mut self) -> VecDeque<Event> {
        core::mem::take(&mut self.events)
    }

    pub(crate) fn conns(&self) -> Vec<ConnId> {
        self.flight
            .reqs
            .keys()
            .chain(self.refused_captures.keys())
            .copied()
            .collect()
    }

    pub(crate) fn owns(&self, conn: ConnId) -> bool {
        self.flight.reqs.contains_key(&conn) || self.refused_captures.contains_key(&conn)
    }

    pub(crate) fn endlist_seen(&self) -> bool {
        self.session.endlist_seen()
    }

    pub(crate) fn target_duration_secs(&self) -> Option<u32> {
        self.session.target_duration_secs()
    }

    pub(crate) fn is_fatal(&self) -> bool {
        self.session.is_fatal()
    }

    pub(crate) fn halt(&mut self) {
        self.session.halt();
        self.drain_session(Instant::ZERO);
        self.reset_in_flight();
    }

    /// Hold or release new segment fetches for the read-ahead gate. A request already in flight
    /// completes; the queued ones are issued once the gate reopens.
    pub(crate) fn set_read_paused(&mut self, paused: bool) {
        self.read_paused = paused;
    }

    pub(crate) fn media_bytes_in_flight(&self) -> u64 {
        self.flight
            .bytes_of(|purpose| matches!(purpose, FetchId::Resource(_)))
            .map_or(0, |bytes| {
                bytes.saturating_add(self.session.held_bytes()) as u64
            })
    }

    pub(crate) fn poll(&mut self, now: Instant, auth: &mut AuthState) {
        if self.session.is_fatal() || auth.is_waiting() {
            return;
        }
        self.expire(now);
        self.advance(now, auth);
    }

    pub(crate) fn select_variant(
        &mut self,
        index: usize,
        now: Instant,
        auth: &mut AuthState,
    ) -> Result<(), Error> {
        self.session
            .select_variant(index)
            .map_err(|_| Error::NoSuchVariant(index))?;
        if self.session.is_fatal() {
            return Ok(());
        }
        self.reset_in_flight();
        self.attempt.reset();
        self.drain_session(now);
        if !auth.is_waiting() {
            self.advance(now, auth);
        }
        Ok(())
    }

    pub(crate) fn reconnect(&mut self, now: Instant, auth: &mut AuthState) {
        if self.session.is_fatal() {
            return;
        }
        self.session.reconnect();
        self.reset_in_flight();
        self.attempt.reset();
        self.drain_session(now);
        if !auth.is_waiting() {
            self.advance(now, auth);
        }
    }

    pub(crate) fn resume(&mut self, now: Instant, auth: &mut AuthState) {
        if self.session.is_fatal() {
            return;
        }
        self.attempt.reset();
        let parked: Vec<Req> = core::mem::take(&mut self.parked);
        for req in parked {
            self.send(req, auth, now);
        }
        self.advance(now, auth);
    }

    pub(crate) fn on_response(
        &mut self,
        conn: ConnId,
        status: StatusCode,
        headers: &HeaderMap,
        now: Instant,
        wall: Option<&MonoUtc>,
        auth: &mut AuthState,
    ) {
        if self.session.is_fatal() {
            return;
        }
        let Some(req) = self.flight.reqs.remove(&conn) else {
            return;
        };
        auth.receive_cookies(&req.url, headers, now);
        let head = ResponseHead {
            conn,
            status,
            headers,
        };
        match inflight::route_head(
            req,
            head,
            self.max_redirects,
            auth,
            Outbox {
                actions: &mut self.actions,
                events: &mut self.events,
            },
            &mut self.parked,
        ) {
            HeadRoute::Send(req) => self.send(req, auth, now),
            HeadRoute::RedirectsExhausted(req) => self.fail(req, now, Failure::Transport),
            HeadRoute::Parked => {}
            HeadRoute::Other(req) => self.on_head(req, head, now, wall, auth),
        }
        if !auth.is_waiting() {
            self.advance(now, auth);
        }
    }

    fn on_head(
        &mut self,
        mut req: Req,
        head: ResponseHead<'_>,
        now: Instant,
        wall: Option<&MonoUtc>,
        auth: &mut AuthState,
    ) {
        let ResponseHead {
            conn,
            status,
            headers,
        } = head;
        if status.is_success() {
            match accept_head(
                &mut req.body,
                &mut req.basis,
                &mut req.resume_from,
                status,
                headers,
                req.byte_range,
            ) {
                HeadOutcome::Refused => {
                    self.actions.push_back(Action::Close { conn });
                    self.fail(req, now, Failure::Status(status.as_u16()));
                }
                HeadOutcome::Fallback => {
                    self.actions.push_back(Action::Close { conn });
                    self.send(req, auth, now);
                }
                HeadOutcome::Oversize => {
                    self.actions.push_back(Action::Close { conn });
                    if let Some(field) = req.purpose.oversize_field()
                        && self.oversize_reported.insert(field)
                    {
                        self.events.push_back(Event::Error {
                            kind: ErrorKind::BodyTooLarge { field },
                            fatal: false,
                        });
                    }
                    self.fail(req, now, Failure::TooLarge);
                }
                HeadOutcome::Accepted => {
                    req.responded_ok = true;
                    req.last_activity = now;
                    if !self.established {
                        self.established = true;
                        self.events.push_back(Event::Status(Status::Establishing));
                    }
                    self.flight.reqs.insert(conn, req);
                }
            }
        } else if status == STATUS_RANGE_NOT_SATISFIABLE && req.resume_from.is_some() {
            self.actions.push_back(Action::Close { conn });
            req.resume_from = None;
            self.send(req, auth, now);
        } else {
            if status == STATUS_FORBIDDEN {
                self.events.push_back(Event::Forbidden { status });
            }
            if self.role == Role::Main
                && req.purpose == FetchId::Playlist
                && (status == STATUS_NOT_FOUND || status == STATUS_GONE)
            {
                self.events.push_back(Event::Status(Status::NotFound));
            }
            let ra = retry_after(status, headers, now, wall, self.max_retry_after);
            self.retry_after = ra;
            inflight::record_refusal(
                head,
                ra,
                &mut self.refused_captures,
                self.max_refused_reason_bytes,
                Outbox {
                    actions: &mut self.actions,
                    events: &mut self.events,
                },
            );
            self.fail(req, now, Failure::Status(status.as_u16()));
            self.retry_after = None;
        }
    }

    pub(crate) fn on_data(
        &mut self,
        conn: ConnId,
        bytes: &[u8],
        now: Instant,
        auth: &mut AuthState,
    ) {
        if self.session.is_fatal() {
            return;
        }
        let failed = self.flight.on_data(
            conn,
            bytes,
            now,
            &mut self.refused_captures,
            &mut self.oversize_reported,
            Outbox {
                actions: &mut self.actions,
                events: &mut self.events,
            },
        );
        if let Some(req) = failed {
            self.fail(req, now, Failure::TooLarge);
            if !auth.is_waiting() {
                self.advance(now, auth);
            }
        }
    }

    pub(crate) fn on_closed(
        &mut self,
        conn: ConnId,
        error: Option<&TransportError>,
        now: Instant,
        auth: &mut AuthState,
    ) {
        if self.session.is_fatal() {
            return;
        }
        if let Some(cap) = self.refused_captures.remove(&conn) {
            self.events.push_back(cap.into_event());
        }
        let Some(req) = self.flight.reqs.remove(&conn) else {
            return;
        };
        if error.is_some() || !req.responded_ok || req.body.is_truncated() {
            self.fail(req, now, Failure::Transport);
        } else {
            let mut req = req;
            if req.body.finish() {
                self.deliver(req, now);
            } else {
                self.fail(req, now, Failure::Transport);
            }
        }
        if !auth.is_waiting() {
            self.advance(now, auth);
        }
    }

    fn body_limit(&self, purpose: FetchId) -> usize {
        match purpose {
            FetchId::Playlist => self.body_limits.manifest,
            FetchId::Resource(_) => self.body_limits.segment,
            FetchId::Key(_) | _ => self.body_limits.key,
        }
    }

    fn deliver(&mut self, req: Req, now: Instant) {
        let base = (req.purpose == FetchId::Playlist).then(|| req.url.clone());
        self.session
            .on_body(req.purpose, base, req.body.into_bytes(), now);
        self.drain_session(now);
    }

    fn fail(&mut self, req: Req, now: Instant, failure: Failure) {
        self.session.on_failure(req.purpose, failure);
        self.drain_session(now);
    }

    fn drain_session(&mut self, now: Instant) {
        while let Some(notice) = self.session.next_notice() {
            self.handle_notice(now, notice);
        }
    }

    fn handle_notice(&mut self, now: Instant, notice: Notice) {
        match notice {
            Notice::Error { error, fatal } => {
                let kind = error_kind(error);
                self.events.push_back(Event::Error { kind, fatal });
            }
            Notice::Retry { attempt } => self.schedule_retry(now, attempt),
            Notice::Cancel(id) => {
                let conns: Vec<ConnId> = self
                    .flight
                    .reqs
                    .iter()
                    .filter(|(_, req)| req.purpose == id)
                    .map(|(conn, _)| *conn)
                    .collect();
                for conn in conns {
                    self.flight.reqs.remove(&conn);
                    self.actions.push_back(Action::Close { conn });
                }
                self.parked.retain(|req| req.purpose != id);
                if let FetchId::Resource(_) = id {
                    self.stash.discard(&id);
                }
            }
            Notice::Progress => self.attempt.reset(),
            Notice::Output(output) => self.deliver_output(output),
            _ => {}
        }
    }

    fn schedule_retry(&mut self, now: Instant, segment_attempt: Option<u32>) {
        let attempt = match segment_attempt {
            Some(count) => count,
            None => self.attempt.bump(),
        };
        let wait = self
            .backoff
            .delay(attempt)
            .max(self.retry_after.unwrap_or_default());
        let Some(at) = deadline(now, wait) else {
            return;
        };
        self.events
            .push_back(Event::Status(Status::Reconnecting { attempt }));
        self.gate.hold_from(at);
        self.actions.push_back(Action::WakeAt(at));
    }

    fn expire(&mut self, now: Instant) {
        for conn in self.flight.overdue(now) {
            if let Some(req) = self.flight.reqs.remove(&conn) {
                self.actions.push_back(Action::Close { conn });
                self.fail(req, now, Failure::Timeout);
            }
        }
        self.expire_inactive(now);
    }

    fn expire_inactive(&mut self, now: Instant) {
        for conn in self.flight.stalled_conns(now, &mut self.actions) {
            let stalled = self.flight.stall(
                conn,
                &mut self.stash,
                Outbox {
                    actions: &mut self.actions,
                    events: &mut self.events,
                },
            );
            if let Some(req) = stalled {
                self.fail(req, now, Failure::Timeout);
            }
        }
    }

    fn advance(&mut self, now: Instant, auth: &mut AuthState) {
        if self.session.is_fatal() {
            return;
        }
        // A zero retry delay is no hold, so the request it armed lands in this
        // very pass; the loop must still come back to the caller before a
        // second one does, which is what the pass count bounds.
        self.gate.lift_at(now);
        let mut passes = 0u32;
        loop {
            if !self.gate.lifted(now) || passes >= self.max_passes {
                return;
            }
            passes = passes.saturating_add(1);
            let Some(request) = self.session.next_request(!self.read_paused) else {
                return;
            };
            match request {
                HlsRequest::Fetch {
                    id,
                    url,
                    byte_range,
                } => {
                    self.issue(id, &url, byte_range, now, auth);
                }
                HlsRequest::Wait(wait) => {
                    let Some(at) = deadline(now, wait) else {
                        return;
                    };
                    self.gate.hold_from(at);
                    self.actions.push_back(Action::WakeAt(at));
                }
                _ => return,
            }
        }
    }

    fn issue(
        &mut self,
        id: FetchId,
        url: &Url,
        byte_range: Option<broadcast_core::range::ByteRange>,
        now: Instant,
        auth: &mut AuthState,
    ) {
        let mut req = Req::new(id, url.clone(), byte_range, self.body_limit(id), ());
        if let Some(parked) = self.stash.take(&id, &req.original_url, byte_range) {
            req.resume_from = Some(u64::try_from(parked.body.len()).unwrap_or(u64::MAX));
            req.body = parked.body;
            req.basis = Some(parked.basis);
        }
        self.send(req, auth, now);
    }

    fn flush_refused(&mut self) {
        for (conn, cap) in core::mem::take(&mut self.refused_captures) {
            self.events.push_back(cap.into_event());
            self.actions.push_back(Action::Close { conn });
        }
    }

    fn send(&mut self, mut req: Req, auth: &mut AuthState, now: Instant) {
        self.flush_refused();
        let headers = auth.request_headers(&req.url, now);
        req.authed = broadcast_auth::carries_credentials(&crate::headers::to_header_map(&headers));
        self.flight
            .start(req, headers, METHOD_GET, now, &mut self.actions);
    }

    fn reset_in_flight(&mut self) {
        let mut conns: Vec<ConnId> = self.flight.reqs.keys().copied().collect();
        conns.sort_unstable();
        for conn in conns {
            self.actions.push_back(Action::Close { conn });
        }
        self.flight.clear();
        self.stash.clear();
        self.parked.clear();
        self.gate.clear();
    }

    fn remap(&self, id: TrackId) -> TrackId {
        match self.role {
            Role::Main => id,
            Role::Audio => TrackId::new(id.value().saturating_add(AUDIO_TRACK_ID_OFFSET)),
        }
    }

    fn is_reserved(&self, id: TrackId) -> bool {
        self.role == Role::Main && id.value() >= AUDIO_TRACK_ID_OFFSET
    }

    fn deliver_output(&mut self, output: Output) {
        match output {
            Output::Master(mut selection) => {
                for variant in &mut selection.variants {
                    variant.uri = variant.uri.take().map(crate::redirect::request_url);
                }
                for url in selection
                    .renditions
                    .iter_mut()
                    .filter_map(|r| r.url.as_mut())
                {
                    *url = crate::redirect::request_uri(url).into_owned();
                }
                self.events.push_back(Event::Variants(selection));
            }
            Output::Tracks(specs) => {
                let (kept, rejected): (Vec<_>, Vec<_>) = specs
                    .into_iter()
                    .partition(|spec| !self.is_reserved(spec.track_id));
                if let Some(first) = rejected.first()
                    && !self.reserved_id_reported
                {
                    self.reserved_id_reported = true;
                    self.events.push_back(Event::Error {
                        kind: ErrorKind::TrackIdReserved {
                            track_id: first.track_id,
                        },
                        fatal: false,
                    });
                }
                let mut specs = kept;
                for spec in &mut specs {
                    spec.track_id = self.remap(spec.track_id);
                }
                if specs.is_empty()
                    && let Some(kind) = self.skipped_kind.clone()
                {
                    self.events.push_back(Event::Error { kind, fatal: true });
                    self.session.halt();
                    return;
                }
                self.events.push_back(Event::Tracks(specs));
            }
            Output::Samples { track_id, .. } | Output::DisplayChanged { track_id, .. }
                if self.is_reserved(track_id) => {}
            Output::Samples { track_id, samples } => {
                if !self.live && !samples.is_empty() {
                    self.live = true;
                    self.events.push_back(Event::Status(Status::Live));
                }
                for sample in samples {
                    self.events.push_back(Event::Sample {
                        track: self.remap(track_id),
                        sample,
                        join: None,
                    });
                }
            }
            Output::DisplayChanged {
                track_id,
                pts,
                display,
            } => self.events.push_back(Event::DisplayChanged {
                track: self.remap(track_id),
                pts,
                display,
            }),
            Output::TrackDropped {
                track_id,
                stream_type,
            } => {
                let track_id = self.remap(track_id);
                if self.dropped_reported.first(track_id) {
                    self.events.push_back(Event::Error {
                        kind: ErrorKind::TrackDropped {
                            track_id,
                            stream_type,
                            fourcc: None,
                        },
                        fatal: false,
                    });
                }
            }
            Output::TrackSkipped {
                track_id, fourcc, ..
            } => {
                let track_id = track_id.map(|id| self.remap(id).value());
                if self.skipped_reported.first((track_id, fourcc.clone())) {
                    let kind = skipped_kind(track_id, fourcc);
                    self.skipped_kind.get_or_insert_with(|| kind.clone());
                    self.events.push_back(Event::Error { kind, fatal: false });
                }
            }
            Output::Damage(damage) => {
                self.events.push_back(Event::Damage(damage));
            }
            Output::FragmentDamaged { .. } if !self.damaged_reported => {
                self.damaged_reported = true;
                self.events.push_back(Event::Error {
                    kind: ErrorKind::UnsupportedContainer {
                        reason: REASON_DAMAGED_FRAGMENT,
                    },
                    fatal: false,
                });
            }
            Output::Discontinuity => self.events.push_back(Event::Discontinuity),
            Output::EndOfStream => self.events.push_back(Event::Status(Status::Ended)),
            _ => {}
        }
    }
}

fn skipped_kind(track_id: Option<u32>, fourcc: String) -> ErrorKind {
    if ENCRYPTED_SAMPLE_ENTRIES.contains(&fourcc.as_str()) {
        ErrorKind::UnsupportedEncryption { method: fourcc }
    } else {
        ErrorKind::TrackDropped {
            track_id: track_id.map_or(UNNAMED_TRACK_ID, TrackId::new),
            stream_type: None,
            fourcc: Some(fourcc),
        }
    }
}

/// The one place the session's errors become the client's.
fn error_kind(error: SessionError) -> ErrorKind {
    let status = |failure: Failure| match failure {
        Failure::Status(code) => StatusCode::from_u16(code).ok(),
        _ => None,
    };
    match error {
        SessionError::KeyFetch(failure) => ErrorKind::KeyFetchFailed {
            status: status(failure),
        },
        SessionError::InitFetch(failure) => ErrorKind::InitFetchFailed {
            status: status(failure),
        },
        SessionError::InitUndecodable => ErrorKind::InitDecodeFailed,
        SessionError::PlaylistFetch(failure) => ErrorKind::PlaylistFetchFailed {
            status: status(failure),
        },
        SessionError::ResourceFetch(failure) => ErrorKind::SegmentFetchFailed {
            status: status(failure),
        },
        SessionError::Client(CoreError::NotFragmented { .. }) => ErrorKind::UnsupportedContainer {
            reason: REASON_NON_FRAGMENTED_MP4,
        },
        SessionError::Client(CoreError::DecryptFailed { .. }) => ErrorKind::DecryptFailed,
        SessionError::Client(CoreError::BadKeyLength { .. }) => ErrorKind::BadKey,
        SessionError::Client(CoreError::UnsupportedEncryption { method, .. }) => {
            ErrorKind::UnsupportedEncryption {
                method: method.name().to_string(),
            }
        }
        SessionError::Client(CoreError::PlaylistParse(
            broadcast_hls::Error::UnsupportedKeyFormat { keyformat, .. },
        )) => ErrorKind::UnsupportedEncryption {
            method: keyformat.to_string(),
        },
        SessionError::Client(CoreError::PlaylistParse(broadcast_hls::Error::KeyWithoutUri {
            method,
            ..
        })) => ErrorKind::UnsupportedEncryption {
            method: method.name().to_string(),
        },
        _ => ErrorKind::PlaylistParse {
            reason: REASON_TOO_LARGE,
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::source::fetch::body::BodyAcc;
    use crate::source::fetch::resume::{Basis, Parked};

    /// A fixed jitter seed, so a test asserting an exact retry delay is reproducible.
    const TEST_SEED: u64 = 0x5EED;
    const MAX_TEST_BODY: usize = 1024;
    use crate::source::fetch::deadlines::{SLACK_FACTOR, SLACK_FLOOR};

    fn source_with_auth() -> (HlsSource, AuthState, Url) {
        let url = Url::parse("http://o.test/p.m3u8").unwrap();
        let auth = AuthState::new(
            url.clone(),
            Vec::new(),
            crate::test_support::DEFAULT_AUTH_LIMITS,
        );
        let source = HlsSource::new(
            &url,
            &crate::test_support::config(),
            ConnAlloc::new(),
            Role::Main,
            TEST_SEED,
        )
        .unwrap_or_else(|_| panic!("the default schedule is accepted"));
        (source, auth, url)
    }

    fn at(us: u64) -> Instant {
        Instant::from_micros(us)
    }

    #[test]
    fn the_deadline_heap_stays_proportional_to_live_requests() {
        let (mut source, mut auth, url) = source_with_auth();
        for now in 0..10_000u64 {
            source.send(
                Req::new(FetchId::Playlist, url.clone(), None, MAX_TEST_BODY, ()),
                &mut auth,
                at(now),
            );
            let conn = source.flight.reqs.keys().next().copied().unwrap();
            source.flight.reqs.remove(&conn);
        }
        assert!(
            source.flight.deadlines.len() <= SLACK_FLOOR + SLACK_FACTOR,
            "{} stale deadlines kept",
            source.flight.deadlines.len()
        );
    }

    #[test]
    fn expire_fails_only_the_overdue_live_request() {
        let (mut source, mut auth, url) = source_with_auth();
        let timeout = source.flight.timeouts.manifest;
        let deadline = at(0).checked_add(timeout).unwrap();
        source.send(
            Req::new(FetchId::Playlist, url.clone(), None, MAX_TEST_BODY, ()),
            &mut auth,
            at(0),
        );
        let overdue = source.flight.reqs.keys().next().copied().unwrap();
        source.send(
            Req::new(FetchId::Playlist, url.clone(), None, MAX_TEST_BODY, ()),
            &mut auth,
            at(10),
        );
        let completed = source
            .flight
            .reqs
            .keys()
            .find(|c| **c != overdue)
            .copied()
            .unwrap();
        source.flight.reqs.remove(&completed);
        source.take_actions();

        source.expire(deadline.checked_sub(Duration::from_micros(1)).unwrap());
        assert!(source.take_actions().is_empty());
        assert!(source.flight.reqs.contains_key(&overdue));

        source.expire(deadline);
        let closes: Vec<ConnId> = source
            .take_actions()
            .into_iter()
            .filter_map(|a| match a {
                Action::Close { conn } => Some(conn),
                _ => None,
            })
            .collect();
        assert_eq!(closes, vec![overdue]);

        source.expire(deadline.checked_add(timeout).unwrap());
        assert!(
            !source
                .take_actions()
                .iter()
                .any(|a| matches!(a, Action::Close { .. })),
            "a request that completed before its deadline is never expired"
        );
    }
    #[test]
    fn a_stale_deadline_never_expires_a_newer_request_on_a_reused_id() {
        let (mut source, mut auth, url) = source_with_auth();
        let timeout = source.flight.timeouts.manifest;
        source.send(
            Req::new(FetchId::Playlist, url.clone(), None, MAX_TEST_BODY, ()),
            &mut auth,
            at(0),
        );
        let conn = source.flight.reqs.keys().next().copied().unwrap();
        source.flight.reqs.remove(&conn);
        let mut newer = Req::new(FetchId::Playlist, url, None, MAX_TEST_BODY, ());
        newer.started = at(0).checked_add(timeout / 2).unwrap();
        source.flight.reqs.insert(conn, newer);
        source.take_actions();

        source.expire(at(0).checked_add(timeout).unwrap());
        assert!(source.take_actions().is_empty());
        assert!(source.flight.reqs.contains_key(&conn));
    }

    fn parked_prefix(url: &Url) -> Parked {
        let mut headers = HeaderMap::new();
        headers.insert(http::header::ETAG, http::HeaderValue::from_static("\"v1\""));
        headers.insert(
            http::header::ACCEPT_RANGES,
            http::HeaderValue::from_static("bytes"),
        );
        headers.insert(
            http::header::CONTENT_LENGTH,
            http::HeaderValue::from_static("100"),
        );
        let mut body = BodyAcc::new(MAX_TEST_BODY);
        body.push(&[0u8; 10]).unwrap();
        Parked {
            url: url.to_string(),
            byte_range: None,
            body,
            basis: Basis::of(StatusCode::OK, &headers).unwrap(),
        }
    }

    /// The session hands back what it gave up on or no longer waits for, and the part of its body
    /// kept for a resumed request goes with it.
    #[test]
    fn a_cancelled_resource_drops_its_parked_prefix() {
        let (mut source, _auth, url) = source_with_auth();
        let part = |msn| {
            FetchId::Resource(ResourceId::Part {
                msn: broadcast_hls::MediaSequence::new(msn),
                part: broadcast_hls::PartIndex::new(0),
            })
        };
        for msn in [7, 8] {
            source.stash.put(part(msn), parked_prefix(&url));
        }
        source.handle_notice(at(0), Notice::Cancel(part(7)));
        let mut parked = |id| source.stash.take(&id, url.as_str(), None);
        assert!(parked(part(7)).is_none());
        assert!(
            parked(part(8)).is_some(),
            "only the cancelled one is dropped"
        );
    }
}
