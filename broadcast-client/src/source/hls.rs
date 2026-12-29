//! Host over [`hls_runtime::client::HlsSession`]: per-request connection table, bounded body
//! accumulation, timeouts, retry pacing, and Output-to-Event mapping.

use alloc::collections::VecDeque;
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
use crate::source::fetch::conn::ConnAlloc;
use crate::source::fetch::deadline;
use crate::source::fetch::inflight::{PurposeKind, TimeoutClass};
use crate::source::fetch::requests::{Outcome, Plain, Requests, Settings};
use crate::source::fetch::retry::{Backoff, RetryGate};
use broadcast_auth::AuthState;
use broadcast_core::stage::Instant;
use broadcast_net::failures::{Attempts, Failure};
use broadcast_net::mono_utc::MonoUtc;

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

/// The purpose of a HLS request and the playlist role it is made for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct HlsPurpose {
    id: FetchId,
    role: Role,
}

impl PurposeKind for HlsPurpose {
    fn is_media(self) -> bool {
        self.id.is_media()
    }

    fn oversize_field(self) -> Option<&'static str> {
        self.id.oversize_field()
    }

    fn timeout_class(self) -> TimeoutClass {
        self.id.timeout_class()
    }

    fn reports_not_found(self, status: StatusCode) -> bool {
        self.role == Role::Main
            && self.id == FetchId::Playlist
            && (status == StatusCode::NOT_FOUND || status == StatusCode::GONE)
    }
}

type Req = crate::source::fetch::inflight::Req<HlsPurpose, ()>;

pub(crate) struct HlsSource {
    session: HlsSession,
    max_passes: u32,
    retry_after: Option<Duration>,
    reserved_id_reported: bool,
    dropped_reported: crate::report_once::ReportOnce<TrackId>,
    skipped_reported: crate::report_once::ReportOnce<(Option<u32>, String)>,
    skipped_kind: Option<ErrorKind>,
    damaged_reported: bool,
    backoff: Backoff,
    attempt: Attempts,
    requests: Requests<HlsPurpose, ()>,
    gate: RetryGate,
    live: bool,
    role: Role,
    read_paused: bool,
    actions: VecDeque<Action>,
    events: VecDeque<Event>,
}

struct Work<'a> {
    session: &'a mut HlsSession,
    backoff: &'a mut Backoff,
    attempt: &'a mut Attempts,
    gate: &'a mut RetryGate,
    retry_after: &'a mut Option<Duration>,
    role: Role,
    live: &'a mut bool,
    reserved_id_reported: &'a mut bool,
    dropped_reported: &'a mut crate::report_once::ReportOnce<TrackId>,
    skipped_reported: &'a mut crate::report_once::ReportOnce<(Option<u32>, String)>,
    skipped_kind: &'a mut Option<ErrorKind>,
    damaged_reported: &'a mut bool,
}

impl Work<'_> {
    fn remap(&self, id: TrackId) -> TrackId {
        match self.role {
            Role::Main => id,
            Role::Audio => TrackId::new(id.value().saturating_add(AUDIO_TRACK_ID_OFFSET)),
        }
    }

    fn is_reserved(&self, id: TrackId) -> bool {
        self.role == Role::Main && id.value() >= AUDIO_TRACK_ID_OFFSET
    }

    fn outcome(
        &mut self,
        requests: &mut Requests<HlsPurpose, ()>,
        outcome: Outcome<HlsPurpose, ()>,
        now: Instant,
        actions: &mut VecDeque<Action>,
        events: &mut VecDeque<Event>,
    ) {
        match outcome {
            Outcome::Body(req) => self.deliver(requests, req, now, actions, events),
            Outcome::Unchanged(_) => {}
            Outcome::Failed {
                req,
                failure,
                retry_after,
            } => {
                *self.retry_after = retry_after;
                self.fail(requests, req, now, failure, actions, events);
                *self.retry_after = None;
            }
        }
    }

    fn deliver(
        &mut self,
        requests: &mut Requests<HlsPurpose, ()>,
        req: Req,
        now: Instant,
        actions: &mut VecDeque<Action>,
        events: &mut VecDeque<Event>,
    ) {
        let id = req.purpose.id;
        let base = (id == FetchId::Playlist).then(|| req.url.clone());
        self.session.on_body(id, base, req.body.into_bytes(), now);
        self.drain_session(requests, now, actions, events);
    }

    fn fail(
        &mut self,
        requests: &mut Requests<HlsPurpose, ()>,
        req: Req,
        now: Instant,
        failure: Failure,
        actions: &mut VecDeque<Action>,
        events: &mut VecDeque<Event>,
    ) {
        self.session.on_failure(req.purpose.id, failure);
        self.drain_session(requests, now, actions, events);
    }

    fn drain_session(
        &mut self,
        requests: &mut Requests<HlsPurpose, ()>,
        now: Instant,
        actions: &mut VecDeque<Action>,
        events: &mut VecDeque<Event>,
    ) {
        while let Some(notice) = self.session.next_notice() {
            self.handle_notice(requests, now, notice, actions, events);
        }
    }

    fn handle_notice(
        &mut self,
        requests: &mut Requests<HlsPurpose, ()>,
        now: Instant,
        notice: Notice,
        actions: &mut VecDeque<Action>,
        events: &mut VecDeque<Event>,
    ) {
        match notice {
            Notice::Error { error, fatal } => {
                let kind = error_kind(error);
                events.push_back(Event::Error { kind, fatal });
            }
            Notice::Retry { attempt } => self.schedule_retry(now, attempt, actions, events),
            Notice::Cancel(id) => {
                let conns: Vec<ConnId> = requests
                    .flight
                    .reqs
                    .iter()
                    .filter(|(_, req)| req.purpose.id == id)
                    .map(|(conn, _)| *conn)
                    .collect();
                for conn in conns {
                    requests.flight.reqs.remove(&conn);
                    actions.push_back(Action::Close { conn });
                }
                requests.remove_parked(|purpose| purpose.id != id);
                if let FetchId::Resource(_) = id {
                    let role = self.role;
                    requests.discard_stash(&HlsPurpose { id, role });
                }
            }
            Notice::Progress => self.attempt.reset(),
            Notice::Output(output) => self.deliver_output(output, events),
            _ => {}
        }
    }

    fn schedule_retry(
        &mut self,
        now: Instant,
        segment_attempt: Option<u32>,
        actions: &mut VecDeque<Action>,
        events: &mut VecDeque<Event>,
    ) {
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
        events.push_back(Event::Status(Status::Reconnecting { attempt }));
        self.gate.hold_from(at);
        actions.push_back(Action::WakeAt(at));
    }

    fn deliver_output(&mut self, output: Output, events: &mut VecDeque<Event>) {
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
                events.push_back(Event::Variants(selection));
            }
            Output::Tracks(specs) => {
                let (kept, rejected): (Vec<_>, Vec<_>) = specs
                    .into_iter()
                    .partition(|spec| !self.is_reserved(spec.track_id));
                if let Some(first) = rejected.first()
                    && !*self.reserved_id_reported
                {
                    *self.reserved_id_reported = true;
                    events.push_back(Event::Error {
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
                    events.push_back(Event::Error { kind, fatal: true });
                    self.session.halt();
                    return;
                }
                events.push_back(Event::Tracks(specs));
            }
            Output::Samples { track_id, .. } | Output::DisplayChanged { track_id, .. }
                if self.is_reserved(track_id) => {}
            Output::Samples { track_id, samples } => {
                if !*self.live && !samples.is_empty() {
                    *self.live = true;
                    events.push_back(Event::Status(Status::Live));
                }
                for sample in samples {
                    events.push_back(Event::Sample {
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
            } => events.push_back(Event::DisplayChanged {
                track: self.remap(track_id),
                pts,
                display,
            }),
            Output::TrackDropped {
                track_id,
                stream_type,
            } => {
                let track_id = Work::remap(self, track_id);
                if self.dropped_reported.first(track_id) {
                    events.push_back(Event::Error {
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
                let track_id = track_id.map(|id| Work::remap(self, id).value());
                if self.skipped_reported.first((track_id, fourcc.clone())) {
                    let kind = skipped_kind(track_id, fourcc);
                    self.skipped_kind.get_or_insert_with(|| kind.clone());
                    events.push_back(Event::Error { kind, fatal: false });
                }
            }
            Output::Damage(damage) => {
                events.push_back(Event::Damage(damage));
            }
            Output::FragmentDamaged { .. } if !*self.damaged_reported => {
                *self.damaged_reported = true;
                events.push_back(Event::Error {
                    kind: ErrorKind::UnsupportedContainer {
                        reason: REASON_DAMAGED_FRAGMENT,
                    },
                    fatal: false,
                });
            }
            Output::Discontinuity => events.push_back(Event::Discontinuity),
            Output::EndOfStream => events.push_back(Event::Status(Status::Ended)),
            _ => {}
        }
    }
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
        let mut settings = Settings::from_config(config);
        settings.aux_timeout = crate::source::fetch::whole_micros(config.hls_key_timeout);
        Ok(Self {
            session,
            max_passes: config.max_passes_per_instant,
            retry_after: None,
            reserved_id_reported: false,
            dropped_reported: crate::report_once::ReportOnce::new(config.max_reported_notices),
            skipped_reported: crate::report_once::ReportOnce::new(config.max_reported_notices),
            skipped_kind: None,
            damaged_reported: false,
            backoff,
            attempt: Attempts::default(),
            requests: Requests::new(&settings, conn_alloc),
            gate: RetryGate::default(),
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
        self.requests.connects()
    }

    pub(crate) fn owns(&self, conn: ConnId) -> bool {
        self.requests.owns(conn)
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
        self.drain_here(Instant::ZERO);
        self.reset_in_flight();
    }

    fn drain_here(&mut self, now: Instant) {
        let mut actions = core::mem::take(&mut self.actions);
        let mut events = core::mem::take(&mut self.events);
        let mut work = Work {
            session: &mut self.session,
            backoff: &mut self.backoff,
            attempt: &mut self.attempt,
            gate: &mut self.gate,
            retry_after: &mut self.retry_after,
            role: self.role,
            live: &mut self.live,
            reserved_id_reported: &mut self.reserved_id_reported,
            dropped_reported: &mut self.dropped_reported,
            skipped_reported: &mut self.skipped_reported,
            skipped_kind: &mut self.skipped_kind,
            damaged_reported: &mut self.damaged_reported,
        };
        work.drain_session(&mut self.requests, now, &mut actions, &mut events);
        self.actions = actions;
        self.events = events;
    }

    /// Hold or release new segment fetches for the read-ahead gate. A request already in flight
    /// completes; the queued ones are issued once the gate reopens.
    pub(crate) fn set_read_paused(&mut self, paused: bool) {
        self.read_paused = paused;
    }

    pub(crate) fn media_bytes_in_flight(&self) -> u64 {
        self.requests
            .media_bytes(|purpose| matches!(purpose.id, FetchId::Resource(_)))
            .saturating_add(self.session.held_bytes() as u64)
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
        self.drain_here(now);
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
        self.drain_here(now);
        if !auth.is_waiting() {
            self.advance(now, auth);
        }
    }

    pub(crate) fn resume(&mut self, now: Instant, auth: &mut AuthState) {
        if self.session.is_fatal() {
            return;
        }
        self.attempt.reset();
        let parked = self.requests.take_parked();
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
        let mut actions = core::mem::take(&mut self.actions);
        let mut events = core::mem::take(&mut self.events);
        let mut work = Work {
            session: &mut self.session,
            backoff: &mut self.backoff,
            attempt: &mut self.attempt,
            gate: &mut self.gate,
            retry_after: &mut self.retry_after,
            role: self.role,
            live: &mut self.live,
            reserved_id_reported: &mut self.reserved_id_reported,
            dropped_reported: &mut self.dropped_reported,
            skipped_reported: &mut self.skipped_reported,
            skipped_kind: &mut self.skipped_kind,
            damaged_reported: &mut self.damaged_reported,
        };
        self.requests.on_response(
            conn,
            status,
            headers,
            now,
            wall,
            auth,
            Plain,
            &mut actions,
            &mut events,
            &mut |requests, outcome, now, actions, events| {
                work.outcome(requests, outcome, now, actions, events);
            },
        );
        self.actions = actions;
        self.events = events;
        if !auth.is_waiting() {
            self.advance(now, auth);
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
        let failed = self
            .requests
            .on_data(conn, bytes, now, &mut self.actions, &mut self.events);
        if let Some(req) = failed {
            let mut actions = core::mem::take(&mut self.actions);
            let mut events = core::mem::take(&mut self.events);
            let mut work = Work {
                session: &mut self.session,
                backoff: &mut self.backoff,
                attempt: &mut self.attempt,
                gate: &mut self.gate,
                retry_after: &mut self.retry_after,
                role: self.role,
                live: &mut self.live,
                reserved_id_reported: &mut self.reserved_id_reported,
                dropped_reported: &mut self.dropped_reported,
                skipped_reported: &mut self.skipped_reported,
                skipped_kind: &mut self.skipped_kind,
                damaged_reported: &mut self.damaged_reported,
            };
            work.fail(
                &mut self.requests,
                req,
                now,
                Failure::TooLarge,
                &mut actions,
                &mut events,
            );
            self.actions = actions;
            self.events = events;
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
        let mut actions = core::mem::take(&mut self.actions);
        let mut events = core::mem::take(&mut self.events);
        let outcome = self
            .requests
            .on_closed(conn, error, now, &mut actions, &mut events, Plain);
        if let Some(outcome) = outcome {
            let mut work = Work {
                session: &mut self.session,
                backoff: &mut self.backoff,
                attempt: &mut self.attempt,
                gate: &mut self.gate,
                retry_after: &mut self.retry_after,
                role: self.role,
                live: &mut self.live,
                reserved_id_reported: &mut self.reserved_id_reported,
                dropped_reported: &mut self.dropped_reported,
                skipped_reported: &mut self.skipped_reported,
                skipped_kind: &mut self.skipped_kind,
                damaged_reported: &mut self.damaged_reported,
            };
            work.outcome(&mut self.requests, outcome, now, &mut actions, &mut events);
        }
        self.actions = actions;
        self.events = events;
        if !auth.is_waiting() {
            self.advance(now, auth);
        }
    }

    fn expire(&mut self, now: Instant) {
        let mut actions = core::mem::take(&mut self.actions);
        let mut events = core::mem::take(&mut self.events);
        let mut work = Work {
            session: &mut self.session,
            backoff: &mut self.backoff,
            attempt: &mut self.attempt,
            gate: &mut self.gate,
            retry_after: &mut self.retry_after,
            role: self.role,
            live: &mut self.live,
            reserved_id_reported: &mut self.reserved_id_reported,
            dropped_reported: &mut self.dropped_reported,
            skipped_reported: &mut self.skipped_reported,
            skipped_kind: &mut self.skipped_kind,
            damaged_reported: &mut self.damaged_reported,
        };
        self.requests.expire(
            now,
            &mut actions,
            &mut events,
            &mut |requests, outcome, now, actions, events| {
                work.outcome(requests, outcome, now, actions, events);
            },
        );
        self.actions = actions;
        self.events = events;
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
        self.issue_prepared(id, url, byte_range, now, auth)
    }

    fn issue_prepared(
        &mut self,
        id: FetchId,
        url: &Url,
        byte_range: Option<broadcast_core::range::ByteRange>,
        now: Instant,
        auth: &mut AuthState,
    ) {
        let purpose = HlsPurpose {
            id,
            role: self.role,
        };
        let limit = body_limit(&self.requests, id);
        let mut req = Req::new(purpose, url.clone(), byte_range, limit, ());
        self.requests.park_into(&mut req);
        self.send(req, auth, now);
    }

    fn send(&mut self, req: Req, auth: &mut AuthState, now: Instant) {
        self.requests
            .send(req, Plain, auth, now, &mut self.actions, &mut self.events);
    }

    fn reset_in_flight(&mut self) {
        self.requests.reset(&mut self.actions);
        self.gate.clear();
    }
}

fn body_limit(requests: &Requests<HlsPurpose, ()>, id: FetchId) -> usize {
    let limits = requests.body_limits();
    match id {
        FetchId::Playlist => limits.manifest,
        FetchId::Resource(_) => limits.segment,
        FetchId::Key(_) | _ => limits.key,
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

    fn purpose(role: Role) -> HlsPurpose {
        HlsPurpose {
            id: FetchId::Playlist,
            role,
        }
    }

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
                Req::new(purpose(Role::Main), url.clone(), None, MAX_TEST_BODY, ()),
                &mut auth,
                at(now),
            );
            let conn = source.requests.flight.reqs.keys().next().copied().unwrap();
            source.requests.flight.reqs.remove(&conn);
        }
        assert!(
            source.requests.flight.deadlines.len() <= SLACK_FLOOR + SLACK_FACTOR,
            "{} stale deadlines kept",
            source.requests.flight.deadlines.len()
        );
    }

    #[test]
    fn expire_fails_only_the_overdue_live_request() {
        let (mut source, mut auth, url) = source_with_auth();
        let timeout = source.requests.flight.timeouts.manifest;
        let deadline = at(0).checked_add(timeout).unwrap();
        source.send(
            Req::new(purpose(Role::Main), url.clone(), None, MAX_TEST_BODY, ()),
            &mut auth,
            at(0),
        );
        let overdue = source.requests.flight.reqs.keys().next().copied().unwrap();
        source.send(
            Req::new(purpose(Role::Main), url.clone(), None, MAX_TEST_BODY, ()),
            &mut auth,
            at(10),
        );
        let completed = source
            .requests
            .flight
            .reqs
            .keys()
            .find(|c| **c != overdue)
            .copied()
            .unwrap();
        source.requests.flight.reqs.remove(&completed);
        source.take_actions();

        source.expire(deadline.checked_sub(Duration::from_micros(1)).unwrap());
        assert!(source.take_actions().is_empty());
        assert!(source.requests.flight.reqs.contains_key(&overdue));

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
        let timeout = source.requests.flight.timeouts.manifest;
        source.send(
            Req::new(purpose(Role::Main), url.clone(), None, MAX_TEST_BODY, ()),
            &mut auth,
            at(0),
        );
        let conn = source.requests.flight.reqs.keys().next().copied().unwrap();
        source.requests.flight.reqs.remove(&conn);
        let mut newer = Req::new(purpose(Role::Main), url, None, MAX_TEST_BODY, ());
        newer.started = at(0).checked_add(timeout / 2).unwrap();
        source.requests.flight.reqs.insert(conn, newer);
        source.take_actions();

        source.expire(at(0).checked_add(timeout).unwrap());
        assert!(source.take_actions().is_empty());
        assert!(source.requests.flight.reqs.contains_key(&conn));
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
        let key = |msn| HlsPurpose {
            id: part(msn),
            role: Role::Main,
        };
        let role = source.role;
        let _ = role;
        for msn in [7, 8] {
            source.requests.put_stash(key(msn), parked_prefix(&url));
        }
        let mut actions = VecDeque::new();
        let mut events = VecDeque::new();
        let mut work = Work {
            session: &mut source.session,
            backoff: &mut source.backoff,
            attempt: &mut source.attempt,
            gate: &mut source.gate,
            retry_after: &mut source.retry_after,
            role: source.role,
            live: &mut source.live,
            reserved_id_reported: &mut source.reserved_id_reported,
            dropped_reported: &mut source.dropped_reported,
            skipped_reported: &mut source.skipped_reported,
            skipped_kind: &mut source.skipped_kind,
            damaged_reported: &mut source.damaged_reported,
        };
        work.handle_notice(
            &mut source.requests,
            at(0),
            Notice::Cancel(part(7)),
            &mut actions,
            &mut events,
        );
        let mut parked = |id| source.requests.take_stash(&id, url.as_str(), None);
        assert!(parked(key(7)).is_none());
        assert!(
            parked(key(8)).is_some(),
            "only the cancelled one is dropped"
        );
    }
}
