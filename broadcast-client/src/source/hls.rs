//! Adapter over [`hls_runtime::client::HlsClient`]: per-request connection table, bounded body
//! accumulation, timeouts, retry backoff, and Output-to-Event mapping.

use alloc::collections::{BTreeMap, BTreeSet, VecDeque};
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use core::time::Duration;

use http::{HeaderMap, StatusCode};

use broadcast_core::ids::TrackId;
use hls_runtime::client::{
    Action as HlsAction, Error as CoreError, FailedFetch, FailureVerdict, HlsClient,
    HlsClientConfig, KeyId, Output, ResourceId,
};
use url::Url;

use crate::ConnId;
use crate::error::{Error, TransportError};
use crate::events::{AUDIO_TRACK_ID_OFFSET, Action, Config, ErrorKind, Event, Status};
use crate::source::fetch::conn::ConnAlloc;
use crate::source::fetch::deadline;
use crate::source::fetch::inflight::{
    self, HeadRoute, InFlight, Outbox, PurposeKind, ResponseHead, TimeoutClass, Timeouts,
};
use crate::source::fetch::resume::{HeadOutcome, Stash, accept_head};
use crate::source::fetch::retry::{Backoff, RefusedCapture, RetryGate, retry_after};
use crate::source::fetch::window::{Lane, Lanes, Window};
use broadcast_auth::AuthState;
use broadcast_core::stage::Instant;
use broadcast_net::failures::{Attempts, Failure, Verdict, verdict};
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
const REASON_NON_FRAGMENTED_MP4: &str = "non_fragmented_mp4";
const REASON_DAMAGED_FRAGMENT: &str = "damaged_fragment";
const REASON_TOO_LARGE: &str = "too_large";

/// Which playlist an adapter plays.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Role {
    Main,
    Audio,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Purpose {
    Playlist,
    Resource(ResourceId),
    Key(KeyId),
}

impl PurposeKind for Purpose {
    fn is_media(self) -> bool {
        !matches!(self, Self::Playlist)
    }

    fn oversize_field(self) -> Option<&'static str> {
        match self {
            Self::Playlist => Some(FIELD_MAX_MANIFEST_BYTES),
            Self::Resource(_) => Some(FIELD_MAX_SEGMENT_BYTES),
            Self::Key(_) => None,
        }
    }

    fn timeout_class(self) -> TimeoutClass {
        match self {
            Self::Playlist | Self::Resource(ResourceId::Init) => TimeoutClass::Manifest,
            Self::Resource(_) => TimeoutClass::Segment,
            Self::Key(_) => TimeoutClass::Aux,
        }
    }
}

#[derive(Debug, Clone, Copy)]
struct BodyLimits {
    manifest: usize,
    segment: usize,
    key: usize,
}

type Req = inflight::Req<Purpose, ()>;

pub(crate) struct HlsSource {
    client: HlsClient,
    max_retry_after: Duration,
    max_refused_reason_bytes: usize,
    max_passes: u32,
    body_limits: BodyLimits,
    max_key_failures: u32,
    key_failures: Attempts,
    seg_retry: BTreeSet<ResourceId>,
    skip_error: Option<ErrorKind>,
    retry_after: Option<Duration>,
    reported: BTreeSet<&'static str>,
    fatal: bool,
    reserved_id_reported: bool,
    /// The last playlist was a delta the core refused, and the full one it asked for has not come.
    delta_refused: bool,
    dropped_reported: crate::report_once::ReportOnce<TrackId>,
    skipped_reported: crate::report_once::ReportOnce<(Option<u32>, String)>,
    skipped_kind: Option<ErrorKind>,
    damaged_reported: bool,
    oversize_reported: BTreeSet<&'static str>,
    backoff: Backoff,
    max_redirects: u32,
    flight: InFlight<Purpose, ()>,
    stash: Stash<Purpose>,
    parked: Vec<Req>,
    lanes: Lanes<HlsAction>,
    window: Window<ResourceId>,
    gate: RetryGate,
    retry_refetch: Option<(Instant, Url)>,
    refused_captures: BTreeMap<ConnId, RefusedCapture>,
    init_retry: bool,
    attempt: Attempts,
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
        let client = HlsClient::new(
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
        );
        let backoff = Backoff::new(&config.backoff, seed)
            .map_err(|_| Error::InvalidConfig(crate::error::ConfigField::Backoff))?;
        let mut source = Self {
            client,
            max_retry_after: config.ts_http.max_retry_after,
            max_refused_reason_bytes: config.ts_http.max_refused_reason_bytes,
            max_passes: config.max_passes_per_instant,
            body_limits: BodyLimits {
                manifest: config.max_manifest_bytes,
                segment: config.max_segment_bytes,
                key: config.max_key_bytes,
            },
            max_key_failures: config.max_key_failures,
            key_failures: Attempts::default(),
            seg_retry: BTreeSet::new(),
            skip_error: None,
            retry_after: None,
            reported: BTreeSet::new(),
            fatal: false,
            reserved_id_reported: false,
            delta_refused: false,
            dropped_reported: crate::report_once::ReportOnce::new(config.max_reported_notices),
            skipped_reported: crate::report_once::ReportOnce::new(config.max_reported_notices),
            skipped_kind: None,
            damaged_reported: false,
            oversize_reported: BTreeSet::new(),
            backoff,
            max_redirects: config.max_redirects,
            flight: InFlight::new(
                Timeouts {
                    manifest: config.request_timeout,
                    segment: config.segment_timeout,
                    aux: config.hls_key_timeout,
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
            lanes: Lanes::new(),
            window: Window::new(
                core::num::NonZeroUsize::new(config.max_inflight_segments).ok_or(
                    Error::InvalidConfig(crate::error::ConfigField::MaxInflightSegments),
                )?,
            ),
            gate: RetryGate::default(),
            retry_refetch: None,
            refused_captures: BTreeMap::new(),
            init_retry: false,
            attempt: Attempts::default(),
            established: false,
            live: false,
            role,
            read_paused: false,
            actions: VecDeque::new(),
            events: VecDeque::new(),
        };
        source.pump_core();
        Ok(source)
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
        self.client.endlist_seen()
    }

    pub(crate) fn target_duration_secs(&self) -> Option<u32> {
        self.client.target_duration_secs()
    }

    pub(crate) fn is_fatal(&self) -> bool {
        self.fatal
    }

    pub(crate) fn halt(&mut self) {
        self.fatal = true;
        self.reset_in_flight();
    }

    /// Hold or release new segment fetches for the read-ahead gate. A request already in flight
    /// completes; the queued ones are issued once the gate reopens.
    pub(crate) fn set_read_paused(&mut self, paused: bool) {
        self.read_paused = paused;
    }

    pub(crate) fn media_bytes_in_flight(&self) -> u64 {
        self.flight
            .bytes_of(|purpose| matches!(purpose, Purpose::Resource(_)))
            .map_or(0, |bytes| {
                bytes.saturating_add(self.window.held_bytes()) as u64
            })
    }

    pub(crate) fn poll(&mut self, now: Instant, auth: &mut AuthState) {
        if self.fatal || auth.is_waiting() {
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
        self.client
            .select_variant(index)
            .map_err(|_| Error::NoSuchVariant(index))?;
        if self.fatal {
            return Ok(());
        }
        self.reset_in_flight();
        self.attempt.reset();
        self.pump_core();
        self.drain_outputs();
        if !auth.is_waiting() {
            self.advance(now, auth);
        }
        Ok(())
    }

    pub(crate) fn reconnect(&mut self, now: Instant, auth: &mut AuthState) {
        if self.fatal {
            return;
        }
        let in_flight: Vec<Purpose> = self.flight.reqs.values().map(|r| r.purpose).collect();
        for purpose in in_flight {
            self.init_retry |= purpose == Purpose::Resource(ResourceId::Init);
            self.release_fetch(purpose);
        }
        self.reset_in_flight();
        self.attempt.reset();
        self.retry_refetch = Some((now, self.client.playlist_url().clone()));
        self.pump_core();
        self.drain_outputs();
        if !auth.is_waiting() {
            self.advance(now, auth);
        }
    }

    pub(crate) fn resume(&mut self, now: Instant, auth: &mut AuthState) {
        if self.fatal {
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
        if self.fatal {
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
                && req.purpose == Purpose::Playlist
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
        if self.fatal {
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
        if self.fatal {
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

    fn body_limit(&self, purpose: Purpose) -> usize {
        match purpose {
            Purpose::Playlist => self.body_limits.manifest,
            Purpose::Resource(_) => self.body_limits.segment,
            Purpose::Key(_) => self.body_limits.key,
        }
    }

    fn deliver(&mut self, req: Req, now: Instant) {
        match req.purpose {
            Purpose::Resource(id) if id != ResourceId::Init => {
                self.window.hold(id, req.body.into_bytes());
                self.release_ready(now);
            }
            Purpose::Key(id) => self.deliver_key(id, req.body.as_slice(), now),
            Purpose::Playlist => {
                self.client.set_playlist_base(req.url.clone());
                self.deliver_now(
                    Purpose::Playlist,
                    req.body.as_slice(),
                    Some(req.original_url),
                    now,
                );
            }
            purpose => self.deliver_now(purpose, req.body.as_slice(), Some(req.original_url), now),
        }
    }

    fn deliver_key(&mut self, id: KeyId, body: &[u8], now: Instant) {
        match self.client.on_key(id, body) {
            Ok(()) => {
                self.attempt.reset();
                self.pump_core();
                self.drain_outputs();
            }
            Err(CoreError::UnrequestedKey { .. }) => {}
            Err(CoreError::InitUndecodable) => {
                self.pump_core();
                self.drain_outputs();
                if !self.report(ErrorKind::InitDecodeFailed) {
                    self.retry_init_later(now);
                }
            }
            Err(e) => {
                self.pump_core();
                self.drain_outputs();
                if let Some(waited) = undecodable(&e) {
                    self.fail_waiting(waited, &e, now);
                    return;
                }
                if self.core_error(&e) {
                    return;
                }
                if matches!(
                    e,
                    CoreError::DecryptFailed {
                        id: ResourceId::Init,
                        ..
                    }
                ) {
                    self.retry_init_later(now);
                    return;
                }
                self.fail_purpose(Purpose::Key(id), None, now, Failure::Transport);
            }
        }
    }

    /// Fetch a segment again that waited for its key and did not decode.
    fn fail_waiting(&mut self, id: ResourceId, error: &CoreError, now: Instant) {
        self.window.requeue(id);
        if !self.core_error(error) {
            self.fail_purpose(Purpose::Resource(id), None, now, Failure::Transport);
        }
    }

    fn core_error(&mut self, error: &CoreError) -> bool {
        match classify(error) {
            Some((kind, true)) => {
                self.go_fatal(kind);
                true
            }
            Some((kind, false)) => self.report(kind),
            None => false,
        }
    }

    fn report(&mut self, kind: ErrorKind) -> bool {
        if verdict(self.key_failures.bump(), self.max_key_failures) == Verdict::GiveUp {
            self.go_fatal(kind);
            return true;
        }
        if self.reported.insert(kind.name()) {
            self.events.push_back(Event::Error { kind, fatal: false });
        }
        false
    }

    fn go_fatal(&mut self, kind: ErrorKind) {
        self.events.push_back(Event::Error { kind, fatal: true });
        self.fatal = true;
        self.reset_in_flight();
    }

    fn release_ready(&mut self, now: Instant) {
        while let Some((id, body)) = self.window.pop_ready() {
            self.deliver_now(Purpose::Resource(id), &body, None, now);
        }
    }

    /// Drop the media fetches the core no longer waits for, queued, held or in flight, as after
    /// an origin restart: a request window full of them would keep the new ones out. One the
    /// core asked for again by the same number stays on its way.
    fn drop_unawaited(&mut self) {
        let client = &self.client;
        let unawaited = |purpose: Purpose| match purpose {
            Purpose::Resource(id) => id != ResourceId::Init && !client.awaits(id),
            _ => false,
        };
        let conns: Vec<ConnId> = self
            .flight
            .reqs
            .iter()
            .filter(|(_, req)| unawaited(req.purpose))
            .map(|(conn, _)| *conn)
            .collect();
        for conn in conns {
            self.flight.reqs.remove(&conn);
            self.actions.push_back(Action::Close { conn });
        }
        self.parked.retain(|req| !unawaited(req.purpose));
        self.lanes.retain_resources(|action| match action {
            HlsAction::FetchResource { id, .. } => client.awaits(*id),
            _ => true,
        });
        for id in self.window.pending() {
            if !self.client.awaits(id) {
                self.retire_resource(id);
                self.seg_retry.remove(&id);
            }
        }
    }

    fn deliver_now(
        &mut self,
        purpose: Purpose,
        body: &[u8],
        retry_url: Option<String>,
        now: Instant,
    ) {
        let result = match purpose {
            Purpose::Playlist => self.client.on_playlist_at(body, now),
            Purpose::Resource(id) => self.client.on_resource(id, body),
            Purpose::Key(_) => Ok(()),
        };
        if purpose == Purpose::Playlist {
            self.drop_unawaited();
        }
        let waited = result
            .as_ref()
            .err()
            .and_then(undecodable)
            .filter(|id| purpose != Purpose::Resource(*id));
        if let (Some(waited), Err(error)) = (waited, &result) {
            self.pump_core();
            self.drain_outputs();
            self.fail_waiting(waited, error, now);
            return;
        }
        let delivered = result.is_ok();
        if delivered {
            if self.key_failures.is_zero() {
                self.attempt.reset();
            }
        } else if let Purpose::Resource(id) = purpose
            && id != ResourceId::Init
        {
            self.window.requeue(id);
        }
        self.pump_core();
        self.drain_outputs();
        if delivered {
            if purpose == Purpose::Playlist {
                self.delta_refused = false;
                self.purge_unrequested();
                self.release_ready(now);
            }
        } else {
            if matches!(&result, Err(CoreError::DeltaNotMergeable { .. }))
                && !core::mem::replace(&mut self.delta_refused, true)
            {
                return;
            }
            if purpose == Purpose::Resource(ResourceId::Init)
                && matches!(&result, Err(CoreError::InitUndecodable))
            {
                if !self.report(ErrorKind::InitDecodeFailed) {
                    self.retry_init_later(now);
                }
                return;
            }
            if let Err(e) = &result
                && self.core_error(e)
            {
                return;
            }
            if purpose == Purpose::Resource(ResourceId::Init) {
                self.retry_init_later(now);
                return;
            }
            self.fail_purpose(purpose, retry_url, now, Failure::Transport);
        }
    }

    fn purge_unrequested(&mut self) {
        let failed = self.window.failed();
        if failed.is_empty() {
            return;
        }
        let requested: BTreeSet<ResourceId> = self
            .lanes
            .resource_actions()
            .filter_map(|action| match action {
                HlsAction::FetchResource { id, .. } => Some(*id),
                _ => None,
            })
            .collect();
        for id in failed {
            if !requested.contains(&id) {
                self.retire_resource(id);
                self.seg_retry.remove(&id);
            }
        }
    }

    fn retire_resource(&mut self, id: ResourceId) {
        self.window.retire(&id);
        self.stash.discard(&Purpose::Resource(id));
    }

    fn release_fetch(&mut self, purpose: Purpose) {
        match purpose {
            Purpose::Playlist => self.client.on_abandoned(None),
            Purpose::Resource(id) => self.client.on_abandoned(Some(id)),
            Purpose::Key(id) => self.client.on_key_failure(id),
        }
    }

    fn fail(&mut self, req: Req, now: Instant, failure: Failure) {
        let status = status_of(failure);
        if let Purpose::Key(_) = req.purpose
            && status != Some(STATUS_FORBIDDEN)
            && self.report(ErrorKind::KeyFetchFailed { status })
        {
            return;
        }
        if req.purpose == Purpose::Resource(ResourceId::Init) {
            if !self.report(ErrorKind::InitFetchFailed { status }) {
                self.fail_init_fetch(now);
            }
            return;
        }
        if let Purpose::Resource(id) = req.purpose {
            self.window.fail(id);
        }
        self.fail_purpose(req.purpose, Some(req.original_url), now, failure);
    }

    fn fail_init_fetch(&mut self, now: Instant) {
        self.release_fetch(Purpose::Resource(ResourceId::Init));
        self.pump_core();
        self.drain_outputs();
        self.retry_init_later(now);
    }

    fn retry_init_later(&mut self, now: Instant) {
        self.init_retry = true;
        let refetch = (!self.chain_alive() && !self.client.endlist_seen())
            .then(|| self.client.playlist_url().to_string());
        self.schedule_retry(now, refetch, None);
    }

    fn fail_purpose(
        &mut self,
        purpose: Purpose,
        retry_url: Option<String>,
        now: Instant,
        failure: Failure,
    ) {
        let verdict = match purpose {
            Purpose::Key(id) => {
                self.client.on_key_failure(id);
                None
            }
            Purpose::Playlist => Some(self.client.on_failure(FailedFetch::Playlist, failure)),
            Purpose::Resource(id) => {
                Some(self.client.on_failure(FailedFetch::Resource(id), failure))
            }
        };
        if let Some(Ok(FailureVerdict::Skipped { last })) = &verdict {
            self.skip_error = Some(ErrorKind::SegmentFetchFailed {
                status: status_of(*last),
            });
        }
        self.pump_core();
        self.drain_outputs();
        match verdict {
            Some(Ok(FailureVerdict::GiveUp { last })) => {
                self.give_up(purpose, last);
                return;
            }
            Some(Ok(FailureVerdict::Skipped { .. })) => {
                if let Purpose::Resource(id) = purpose {
                    self.segment_skipped(id, now);
                }
                return;
            }
            Some(Ok(FailureVerdict::Retry { attempt })) => {
                if let Purpose::Resource(id) = purpose
                    && id != ResourceId::Init
                {
                    self.retry_segment(id, attempt, now);
                    return;
                }
            }
            Some(Ok(_)) | Some(Err(_)) | None => {}
        }
        let refetch = match purpose {
            _ if self.chain_alive() => None,
            Purpose::Playlist => retry_url,
            Purpose::Resource(_) | Purpose::Key(_) => Some(self.client.playlist_url().to_string()),
        };
        self.schedule_retry(now, refetch, None);
    }

    fn segment_skipped(&mut self, id: ResourceId, now: Instant) {
        self.retire_resource(id);
        self.seg_retry.remove(&id);
        self.release_ready(now);
    }

    fn retry_segment(&mut self, id: ResourceId, attempt: u32, now: Instant) {
        let refetch = if self.client.endlist_seen() {
            self.seg_retry.insert(id);
            None
        } else if self.chain_alive() {
            None
        } else {
            Some(self.client.playlist_url().to_string())
        };
        self.schedule_retry(now, refetch, Some(attempt));
    }

    fn give_up(&mut self, purpose: Purpose, last: Failure) {
        let status = status_of(last);
        let kind = match purpose {
            Purpose::Playlist => ErrorKind::PlaylistFetchFailed { status },
            Purpose::Resource(_) | Purpose::Key(_) => ErrorKind::SegmentFetchFailed { status },
        };
        self.go_fatal(kind);
    }

    fn chain_alive(&self) -> bool {
        self.retry_refetch.is_some()
            || self
                .lanes
                .any_other(|a| matches!(a, HlsAction::FetchPlaylist { .. }))
            || self
                .flight
                .reqs
                .values()
                .any(|r| r.purpose == Purpose::Playlist)
    }

    fn schedule_retry(
        &mut self,
        now: Instant,
        refetch: Option<String>,
        segment_attempt: Option<u32>,
    ) {
        let attempt = match segment_attempt {
            Some(count) => count,
            None => self.attempt.bump(),
        };
        let wait = self
            .backoff
            .delay(attempt)
            .max(self.retry_after.unwrap_or_default());
        // A deadline past the end of the clock can never be reached: the retry never fires.
        let Some(at) = deadline(now, wait) else {
            return;
        };
        self.events
            .push_back(Event::Status(Status::Reconnecting { attempt }));
        // A zero delay is no hold: the retry lands on this pass, which the
        // loop's pass bound lets happen once.
        self.gate.hold_from(at);
        if let Some(url) = refetch
            && self.retry_refetch.is_none()
            && let Ok(url) = Url::parse(&url)
        {
            self.retry_refetch = Some((at, url));
        }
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

    fn next_action(&mut self) -> Option<HlsAction> {
        self.lanes.next(self.window.is_open(), !self.read_paused)
    }

    fn advance(&mut self, now: Instant, auth: &mut AuthState) {
        if self.fatal {
            return;
        }
        if let Some((at, _)) = &self.retry_refetch
            && now >= *at
            && let Some((_, url)) = self.retry_refetch.take()
        {
            self.issue(Purpose::Playlist, &url, None, now, auth);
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

            if core::mem::take(&mut self.init_retry) && self.client.retry_init() {
                self.pump_core();
            }
            if !self.seg_retry.is_empty() {
                for id in core::mem::take(&mut self.seg_retry) {
                    self.client.retry_resource(id);
                }
                self.pump_core();
            }
            let Some(action) = self.next_action() else {
                return;
            };
            match action {
                HlsAction::FetchPlaylist { .. } => {
                    if let Some(url) = action.playlist_request_url() {
                        self.issue(Purpose::Playlist, &url, None, now, auth);
                    }
                }
                HlsAction::FetchResource {
                    id,
                    url,
                    byte_range,
                } => self.issue(Purpose::Resource(id), &url, byte_range, now, auth),
                HlsAction::FetchKey { id, url } => {
                    self.issue(Purpose::Key(id), &url, None, now, auth);
                }
                HlsAction::Wait(wait) => {
                    // A wait past the end of the clock can never end: no wake is armed for it.
                    let Some(at) = deadline(now, wait) else {
                        return;
                    };
                    self.gate.hold_from(at);
                    self.actions.push_back(Action::WakeAt(at));
                }
                _ => {}
            }
        }
    }

    fn issue(
        &mut self,
        purpose: Purpose,
        url: &Url,
        byte_range: Option<broadcast_core::range::ByteRange>,
        now: Instant,
        auth: &mut AuthState,
    ) {
        if let Purpose::Resource(id) = purpose
            && id != ResourceId::Init
        {
            self.window.issue(id);
        }
        let mut req = Req::new(
            purpose,
            url.clone(),
            byte_range,
            self.body_limit(purpose),
            (),
        );
        if let Some(parked) = self.stash.take(&purpose, &req.original_url, byte_range) {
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
        self.lanes.clear();
        self.window.clear();
        self.retry_refetch = None;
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

    fn pump_core(&mut self) {
        while let Some(action) = self.client.poll() {
            let lane = match &action {
                HlsAction::FetchResource { id, .. } if *id != ResourceId::Init => {
                    if self.window.pending().contains(id) {
                        continue;
                    }
                    self.lanes.retain_resources(|queued| {
                        !matches!(queued, HlsAction::FetchResource { id: other, .. } if other == id)
                    });
                    if self.window.contains(id) {
                        Lane::Retry
                    } else {
                        Lane::Fresh
                    }
                }
                _ => Lane::Other,
            };
            self.lanes.push(lane, action);
        }
    }

    fn drain_outputs(&mut self) {
        let backlogged = self.client.output_backlogged();
        self.drain_queued_outputs();
        if backlogged {
            self.pump_core();
            self.drain_outputs();
        }
    }

    fn drain_queued_outputs(&mut self) {
        while let Some(output) = self.client.next_output() {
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
                        self.go_fatal(kind);
                        return;
                    }
                    self.events.push_back(Event::Tracks(specs));
                }
                Output::Samples { track_id, .. } | Output::DisplayChanged { track_id, .. }
                    if self.is_reserved(track_id) => {}
                Output::Samples { track_id, samples } => {
                    if !samples.is_empty() {
                        self.key_failures.reset();
                        self.reported.clear();
                    }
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
                Output::Discontinuity => {
                    if let Some(kind) = self.skip_error.take() {
                        self.events.push_back(Event::Error { kind, fatal: false });
                    }
                    self.events.push_back(Event::Discontinuity);
                }
                Output::EndOfStream => self.events.push_back(Event::Status(Status::Ended)),
                _ => {}
            }
        }
    }
}

/// The segment whose bytes `error` says do not decode.
fn undecodable(error: &CoreError) -> Option<ResourceId> {
    match error {
        CoreError::DecryptFailed { id, .. } | CoreError::NotMedia { id, .. } => {
            Some(*id).filter(|id| *id != ResourceId::Init)
        }
        _ => None,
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

/// The reason a lost segment or part is reported with, from the HTTP status
/// the caller saw: no status means the fetch never completed.
fn status_of(failure: Failure) -> Option<StatusCode> {
    match failure {
        Failure::Status(code) => StatusCode::from_u16(code).ok(),
        _ => None,
    }
}

fn classify(error: &CoreError) -> Option<(ErrorKind, bool)> {
    match error {
        CoreError::NotFragmented { .. } => Some((
            ErrorKind::UnsupportedContainer {
                reason: REASON_NON_FRAGMENTED_MP4,
            },
            true,
        )),
        CoreError::DecryptFailed { .. } => Some((ErrorKind::DecryptFailed, false)),
        CoreError::BadKeyLength { .. } => Some((ErrorKind::BadKey, false)),
        CoreError::UnsupportedEncryption { method, .. } => Some((
            ErrorKind::UnsupportedEncryption {
                method: method.to_string(),
            },
            true,
        )),
        CoreError::PlaylistParse(broadcast_hls::Error::UnsupportedKeyFormat {
            keyformat, ..
        }) => Some((
            ErrorKind::UnsupportedEncryption {
                method: keyformat.to_string(),
            },
            true,
        )),
        CoreError::PlaylistParse(broadcast_hls::Error::KeyWithoutUri { method, .. }) => Some((
            ErrorKind::UnsupportedEncryption {
                method: method.to_string(),
            },
            true,
        )),
        CoreError::PlaylistTooLarge { .. } => Some((
            ErrorKind::PlaylistParse {
                reason: REASON_TOO_LARGE,
            },
            true,
        )),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A fixed jitter seed, so a test asserting an exact retry delay is reproducible.
    const TEST_SEED: u64 = 0x5EED;
    use crate::source::fetch::body::BodyAcc;
    use crate::source::fetch::resume::{Basis, Parked};

    fn at(us: u64) -> Instant {
        Instant::from_micros(us)
    }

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

    #[test]
    fn a_failed_segment_that_left_the_window_drops_its_parked_prefix() {
        let (mut source, _auth, url) = source_with_auth();
        let id = ResourceId::Part {
            msn: broadcast_hls::MediaSequence::new(7),
            part: broadcast_hls::PartIndex::new(0),
        };
        let neighbour = ResourceId::Part {
            msn: broadcast_hls::MediaSequence::new(8),
            part: broadcast_hls::PartIndex::new(0),
        };
        source.stash.put(Purpose::Resource(id), parked_prefix(&url));
        source
            .stash
            .put(Purpose::Resource(neighbour), parked_prefix(&url));
        source.window.fail(id);
        source.purge_unrequested();
        assert!(
            source
                .stash
                .take(&Purpose::Resource(id), url.as_str(), None)
                .is_none()
        );
        assert!(
            source
                .stash
                .take(&Purpose::Resource(neighbour), url.as_str(), None)
                .is_some(),
            "only the abandoned resource is dropped"
        );
    }

    #[test]
    fn a_given_up_segment_drops_its_parked_prefix() {
        let (mut source, _auth, url) = source_with_auth();
        let id = ResourceId::Part {
            msn: broadcast_hls::MediaSequence::new(7),
            part: broadcast_hls::PartIndex::new(0),
        };
        source.stash.put(Purpose::Resource(id), parked_prefix(&url));
        source.segment_skipped(id, at(0));
        assert!(
            source
                .stash
                .take(&Purpose::Resource(id), url.as_str(), None)
                .is_none()
        );
    }

    #[test]
    fn the_deadline_heap_stays_proportional_to_live_requests() {
        let (mut source, mut auth, url) = source_with_auth();
        for now in 0..10_000u64 {
            source.send(
                Req::new(Purpose::Playlist, url.clone(), None, MAX_TEST_BODY, ()),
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
            Req::new(Purpose::Playlist, url.clone(), None, MAX_TEST_BODY, ()),
            &mut auth,
            at(0),
        );
        let overdue = source.flight.reqs.keys().next().copied().unwrap();
        source.send(
            Req::new(Purpose::Playlist, url.clone(), None, MAX_TEST_BODY, ()),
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
            Req::new(Purpose::Playlist, url.clone(), None, MAX_TEST_BODY, ()),
            &mut auth,
            at(0),
        );
        let conn = source.flight.reqs.keys().next().copied().unwrap();
        source.flight.reqs.remove(&conn);
        let mut newer = Req::new(Purpose::Playlist, url, None, MAX_TEST_BODY, ());
        newer.started = at(0).checked_add(timeout / 2).unwrap();
        source.flight.reqs.insert(conn, newer);
        source.take_actions();

        source.expire(at(0).checked_add(timeout).unwrap());
        assert!(source.take_actions().is_empty());
        assert!(source.flight.reqs.contains_key(&conn));
    }
}
