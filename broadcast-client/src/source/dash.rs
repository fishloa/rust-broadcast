//! Adapter over [`dash_runtime::client::DashClient`]: per-request connection table, bounded body
//! accumulation, timeouts, retry pacing, and the Output-to-Event mapping (`docs/dash-runtime/
//! DESIGN.md` section 6).
//!
//! The core owns the failure counters, the in-flight window, the availability gating and the
//! early/expired/missing classification; this adapter owns what is not DASH at all: the wire
//! requests, the cookie/auth/redirect layer, the backoff arithmetic and `Retry-After`, and the
//! translation of the core's outputs into session events.

use alloc::collections::{BTreeMap, BTreeSet, VecDeque};
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use core::time::Duration;

use http::{HeaderMap, StatusCode};

use broadcast_core::ids::TrackId;
use broadcast_dash::error::MpdError;
use broadcast_hls::MediaType;
use broadcast_net::failures::Failure as CoreFailure;
use dash_runtime::client::{
    Action as DashAction, DashClient, DropCause, Error as CoreError, FailureClass, FatalKind,
    ManifestSelection, Notice, Output, PullLimits, Rejection, ResourceId, ResponseMeta, UtcId,
    UtcMethod, UtcResponse,
};
use dash_runtime::selection::DropReason;
use hls_runtime::client::{MasterSelection, RenditionInfo, VariantInfo};
use transmux::TrackSpec;
use url::Url;

use crate::ConnId;
use crate::error::{Error, TransportError};
use crate::events::{Action, Config, ErrorKind, Event, ReadAhead, Status};
use crate::playout::Source;
use crate::source::fetch::conn::ConnAlloc;
use crate::source::fetch::deadline;
use crate::source::fetch::duration_us;
use crate::source::fetch::inflight::{
    self, HeadRoute, InFlight, Outbox, PurposeKind, ResponseHead, TimeoutClass, Timeouts,
};
use crate::source::fetch::resume::{HeadOutcome, Stash, accept_head};
use crate::source::fetch::retry::{Backoff, RefusedCapture, retry_after};
use broadcast_auth::AuthState;
use broadcast_core::stage::Instant;
use broadcast_core::units::MICROS_PER_MILLI;
use broadcast_net::failures::{Attempts, Verdict, verdict};
use broadcast_net::mono_utc::MonoUtc;

const STATUS_FORBIDDEN: StatusCode = StatusCode::FORBIDDEN;
const STATUS_NOT_FOUND: StatusCode = StatusCode::NOT_FOUND;
const STATUS_GONE: StatusCode = StatusCode::GONE;
const STATUS_NOT_MODIFIED: StatusCode = StatusCode::NOT_MODIFIED;
const STATUS_RANGE_NOT_SATISFIABLE: StatusCode = StatusCode::RANGE_NOT_SATISFIABLE;

const METHOD_GET: http::Method = http::Method::GET;
const METHOD_HEAD: http::Method = http::Method::HEAD;
const HEADER_IF_NONE_MATCH: &str = "If-None-Match";
const HEADER_IF_MODIFIED_SINCE: &str = "If-Modified-Since";

const MIN_WAKE_STEP_US: u64 = MICROS_PER_MILLI;
const MAX_ADVANCE_ROUNDS: usize = 64;

const ENCRYPTED_SAMPLE_ENTRIES: [&str; 2] = ["encv", "enca"];
const UNNAMED_TRACK_ID: TrackId = TrackId::new(0);
const FIELD_MAX_MANIFEST_BYTES: &str = "max_manifest_bytes";
const FIELD_MAX_SEGMENT_BYTES: &str = "max_segment_bytes";
const REASON_NON_FRAGMENTED_MP4: &str = "non_fragmented_mp4";
const REASON_DAMAGED_FRAGMENT: &str = "damaged_fragment";
const REASON_INVALID_UTF8: &str = "invalid_utf8";
const REASON_XML: &str = "xml";
const REASON_NOT_MPD: &str = "not_mpd";
const REASON_INVALID: &str = "invalid";
const REASON_TOO_LARGE: &str = "too_large";
const REASON_UNKNOWN: &str = "unknown";
const REASON_NO_PLAYABLE: &str = "no_playable_representation";
const REASON_CONTENT_PROTECTION: &str = "content_protection";
const FEATURE_PRESELECTION: &str = "preselection";
const FEATURE_XLINK: &str = "xlink";
const FEATURE_MPD_PATCH: &str = "mpd_patch";
const FEATURE_EVENT_STREAM: &str = "event_stream";
const FEATURE_LOW_LATENCY: &str = "low_latency";
const FEATURE_UTC_SCHEME: &str = "utc_timing_scheme";
const FEATURE_UTC_CROSS_ORIGIN: &str = "utc_cross_origin";
const FEATURE_NONLINEAR_PLAYBACK: &str = "nonlinear_playback";
const FEATURE_SUPPLEMENTARY_VIDEO: &str = "supplementary_video";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Purpose {
    Mpd,
    Imported(u32),
    Alternative(u64),
    Utc(UtcId),
    Resource(ResourceId),
}

impl PurposeKind for Purpose {
    fn is_media(self) -> bool {
        matches!(self, Self::Resource(_))
    }

    fn is_payload(self) -> bool {
        matches!(self, Self::Resource(ResourceId::Segment { .. }))
    }

    fn oversize_field(self) -> Option<&'static str> {
        match self {
            Self::Mpd | Self::Imported(_) | Self::Alternative(_) => Some(FIELD_MAX_MANIFEST_BYTES),
            Self::Resource(_) => Some(FIELD_MAX_SEGMENT_BYTES),
            Self::Utc(_) => None,
        }
    }

    fn timeout_class(self) -> TimeoutClass {
        match self {
            Self::Mpd
            | Self::Imported(_)
            | Self::Alternative(_)
            | Self::Resource(ResourceId::Init { .. } | ResourceId::Index { .. }) => {
                TimeoutClass::Manifest
            }
            Self::Resource(_) => TimeoutClass::Segment,
            Self::Utc(_) => TimeoutClass::Aux,
        }
    }
}

#[derive(Debug, Clone, Copy)]
struct BodyLimits {
    manifest: usize,
    segment: usize,
}

#[derive(Debug, Clone, Default)]
struct Head {
    date: Option<jiff::Timestamp>,
    etag: Option<String>,
    last_modified: Option<String>,
}

impl Head {
    fn of(headers: &HeaderMap) -> Self {
        let text = |name| headers.get(name).and_then(|v| v.to_str().ok());
        Self {
            date: text(http::header::DATE)
                .and_then(|t| broadcast_net::http_date::parse_http_date(t).ok()),
            etag: text(http::header::ETAG).map(str::to_owned),
            last_modified: text(http::header::LAST_MODIFIED).map(str::to_owned),
        }
    }
}

struct DashExtra {
    method: http::Method,
    conditional: Vec<(String, String)>,
    received_us: u64,
    head: Head,
}

type Req = inflight::Req<Purpose, DashExtra>;

fn new_req(
    purpose: Purpose,
    method: http::Method,
    url: Url,
    byte_range: Option<broadcast_core::range::ByteRange>,
    body_limit: usize,
) -> Req {
    Req::new(
        purpose,
        url,
        byte_range,
        body_limit,
        DashExtra {
            method,
            conditional: Vec::new(),
            received_us: 0,
            head: Head::default(),
        },
    )
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct VariantKey {
    bandwidth: u64,
    resolution: Option<(u32, u32)>,
    codecs: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct AudioKey {
    name: String,
    language: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum AudioMode {
    Auto,
    Manual(Option<usize>),
}

#[derive(Default)]
struct Known {
    variants: Vec<VariantKey>,
    chosen: Option<usize>,
    audio: Vec<AudioKey>,
    chosen_audio: Option<usize>,
}

pub(crate) struct DashSource {
    client: DashClient,
    mpd_url: Url,
    dash_config: dash_runtime::client::DashConfig,
    max_retry_after: Duration,
    max_refused_reason_bytes: usize,
    pull: PullLimits,
    output_bound: core::num::NonZeroUsize,
    body_limits: BodyLimits,
    /// The session's damage policy, carried across a Representation rebuild
    /// of the engine.
    backoff: Backoff,
    max_redirects: u32,
    max_key_failures: u32,
    utc_credentials: bool,
    mpd_failures: Attempts,
    mpd_accepted: bool,
    retry_after: Option<Duration>,
    refused_captures: BTreeMap<ConnId, RefusedCapture>,
    flight: InFlight<Purpose, DashExtra>,
    stash: Stash<Purpose>,
    parked: Vec<Req>,
    retries: BTreeMap<ResourceId, u64>,
    read_paused: bool,
    /// A read-ahead limit is configured: media requests are paced, one in flight
    /// per representation at most, so the gate can close before the runtime's
    /// whole segment list has been requested.
    paced: bool,
    held: VecDeque<DashAction>,
    mpd_retry_at: Option<u64>,
    wake_pushed: Option<u64>,
    reported: BTreeSet<&'static str>,
    features_reported: BTreeSet<&'static str>,
    drop_errors: Vec<ErrorKind>,
    skipped_reported: crate::report_once::ReportOnce<(Option<u32>, String)>,
    skipped_kind: Option<ErrorKind>,
    damaged_reported: bool,
    oversize_reported: BTreeSet<&'static str>,
    init_undecodable: BTreeSet<ResourceId>,
    encryption_seen: bool,
    tracks: Vec<TrackSpec>,
    audio_stopped: bool,
    known: Known,
    manual_variant: Option<VariantKey>,
    pending_variant: Option<usize>,
    audio_mode: AudioMode,
    manual_audio: Option<AudioKey>,
    pending_audio: Option<Option<usize>>,
    announced_audio: Option<usize>,
    anchor: Option<(Instant, jiff::Timestamp)>,
    established: bool,
    live: bool,
    ended: bool,
    fatal: bool,
    actions: VecDeque<Action>,
    events: VecDeque<Event>,
}

impl DashSource {
    /// # Errors
    ///
    /// [`crate::Error::InvalidConfig`] when the configured retry schedule is not one a
    /// [`crate::source::fetch::retry::RetrySchedule`] can run with; reported, never repaired.
    pub(crate) fn new(
        url: &Url,
        config: &Config,
        conn_alloc: ConnAlloc,
        seed: u64,
    ) -> Result<Self, crate::Error> {
        let mut limits = config.dash_limits;
        limits.xml.max_bytes = config.max_manifest_bytes;
        let pull = PullLimits::for_profile(config.profile)
            .with_policy(config.variant_policy.clone())
            .with_preferred_audio_language(config.preferred_audio_language.clone())
            .with_limits(limits)
            .with_isobmff_limits(config.isobmff_limits)
            .with_max_segment_bytes(config.max_segment_bytes)
            .with_max_inflight_segments(config.max_inflight_segments)
            .with_max_segment_failures(config.max_segment_failures)
            .with_max_init_failures(config.max_key_failures);
        let output_bound = config.output_bound()?;
        let client = DashClient::new(dash_runtime::client::DashClientConfig::new(
            url.clone(),
            config.dash,
            (pull.clone()).with_max_queued_output_bytes(output_bound),
        ));
        let backoff = Backoff::new(&config.backoff, seed)
            .map_err(|_| crate::Error::InvalidConfig(crate::error::ConfigField::Backoff))?;
        let mut source = Self {
            client,
            mpd_url: url.clone(),
            dash_config: config.dash,
            max_retry_after: config.ts_http.max_retry_after,
            max_refused_reason_bytes: config.ts_http.max_refused_reason_bytes,
            pull,
            output_bound,
            body_limits: BodyLimits {
                manifest: config.max_manifest_bytes,
                segment: config.max_segment_bytes,
            },
            backoff,
            max_redirects: config.max_redirects,
            max_key_failures: config.max_key_failures,
            utc_credentials: config.utc_timing_credentials,
            mpd_failures: Attempts::default(),
            mpd_accepted: false,
            retry_after: None,
            refused_captures: BTreeMap::new(),
            flight: InFlight::new(
                Timeouts {
                    manifest_us: duration_us(config.request_timeout),
                    segment_us: duration_us(config.segment_timeout),
                    aux_us: u64::try_from(config.dash.utc_timeout.as_micros()).unwrap_or(u64::MAX),
                },
                duration_us(config.segment_inactivity_timeout),
                conn_alloc,
            ),
            stash: Stash::with_segment_budget(
                config.max_segment_bytes,
                config.parked_segments,
                config.max_parked_prefixes,
            ),
            parked: Vec::new(),
            retries: BTreeMap::new(),
            read_paused: false,
            paced: matches!(config.ts_http.read_ahead, ReadAhead::Limit { .. }),
            held: VecDeque::new(),
            mpd_retry_at: None,
            wake_pushed: None,
            reported: BTreeSet::new(),
            features_reported: BTreeSet::new(),
            drop_errors: Vec::new(),
            skipped_reported: crate::report_once::ReportOnce::new(config.max_reported_notices),
            skipped_kind: None,
            damaged_reported: false,
            oversize_reported: BTreeSet::new(),
            init_undecodable: BTreeSet::new(),
            encryption_seen: false,
            tracks: Vec::new(),
            audio_stopped: false,
            known: Known::default(),
            manual_variant: None,
            pending_variant: None,
            audio_mode: if config.auto_select_audio {
                AudioMode::Auto
            } else {
                AudioMode::Manual(None)
            },
            manual_audio: None,
            pending_audio: None,
            announced_audio: None,
            anchor: None,
            established: false,
            live: false,
            ended: false,
            fatal: false,
            actions: VecDeque::new(),
            events: VecDeque::new(),
        };
        source.drain_outputs();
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

    pub(crate) fn is_ended(&self) -> bool {
        self.ended
    }

    pub(crate) fn playout_source(&self) -> Source {
        if self.client.is_static() == Some(true) {
            Source::Vod
        } else {
            Source::Live {
                target_duration_secs: self
                    .client
                    .max_segment_duration_secs()
                    .map(|s| u32::try_from(s).unwrap_or(u32::MAX)),
            }
        }
    }

    pub(crate) fn set_cmcd(
        &mut self,
        session: Option<String>,
        values: Option<dash_runtime::cmcd::CmcdPayload>,
    ) {
        if let Some(sid) = session {
            self.client.set_cmcd_session(sid);
        }
        if let Some(v) = values {
            self.client.set_cmcd_values(v);
        }
    }

    pub(crate) fn set_wall_clock(&mut self, now: Instant, unix: jiff::Timestamp) {
        self.anchor = Some((now, unix));
        if self.fatal {
            return;
        }
        self.client.set_wall_clock(unix, now);
        self.drain_outputs();
    }

    pub(crate) fn poll(&mut self, now: u64, auth: &mut AuthState) {
        if self.fatal || auth.is_waiting() {
            return;
        }
        self.expire(now);
        self.advance(now, auth);
    }

    /// Hold or release new segment fetches for the read-ahead gate. A request already in flight
    /// completes; a held segment is issued once the gate reopens.
    pub(crate) fn set_read_paused(&mut self, paused: bool) {
        self.read_paused = paused;
    }

    pub(crate) fn delivers_payload(&self, conn: ConnId) -> bool {
        self.flight.delivers_payload(conn)
    }

    pub(crate) fn control_body_open(&self) -> bool {
        self.flight.control_body_open()
    }

    pub(crate) fn media_bytes_in_flight(&self) -> u64 {
        self.flight
            .bytes_of(|purpose| matches!(purpose, Purpose::Resource(_)))
            .unwrap_or(0) as u64
    }

    pub(crate) fn select_variant(
        &mut self,
        index: usize,
        now: u64,
        auth: &mut AuthState,
    ) -> Result<(), Error> {
        let Some(key) = self.known.variants.get(index).cloned() else {
            return Err(Error::NoSuchVariant(index));
        };
        if self.fatal || self.ended {
            return Ok(());
        }
        self.manual_variant = Some(key);
        self.pending_variant = Some(index);
        self.try_pending();
        self.drain_outputs();
        if !auth.is_waiting() {
            self.advance(now, auth);
        }
        Ok(())
    }

    pub(crate) fn select_audio(
        &mut self,
        choice: Option<usize>,
        now: u64,
        auth: &mut AuthState,
    ) -> Result<(), Error> {
        if self.known.audio.is_empty() || choice.is_some_and(|i| i >= self.known.audio.len()) {
            return Err(Error::NoSuchRendition);
        }
        if self.fatal || self.ended {
            return Ok(());
        }
        self.audio_mode = AudioMode::Manual(choice);
        self.manual_audio = choice.and_then(|i| self.known.audio.get(i).cloned());
        self.pending_audio = Some(choice);
        self.try_pending();
        self.drain_outputs();
        if !auth.is_waiting() {
            self.advance(now, auth);
        }
        Ok(())
    }

    pub(crate) fn reconnect(&mut self, now: u64, auth: &mut AuthState) {
        if self.fatal || self.ended {
            return;
        }
        self.reset_in_flight();
        let mut client = DashClient::new(dash_runtime::client::DashClientConfig::new(
            self.mpd_url.clone(),
            self.dash_config,
            (self.pull.clone()).with_max_queued_output_bytes(self.output_bound),
        ));
        if let Some((mono, unix)) = self.anchor {
            client.set_wall_clock(unix, mono);
        }
        self.client = client;
        self.mpd_accepted = false;
        self.mpd_failures.reset();
        self.init_undecodable.clear();
        self.known = Known::default();
        self.announced_audio = None;
        self.pending_variant = None;
        self.pending_audio = None;
        self.events.push_back(Event::Discontinuity);
        self.drain_outputs();
        if !auth.is_waiting() {
            self.advance(now, auth);
        }
    }

    pub(crate) fn resume(&mut self, now: u64, auth: &mut AuthState) {
        if self.fatal {
            return;
        }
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
        now: u64,
        wall: Option<&MonoUtc>,
        auth: &mut AuthState,
    ) {
        if self.fatal {
            return;
        }
        let Some(req) = self.flight.reqs.remove(&conn) else {
            return;
        };
        auth.receive_cookies(&req.url, headers, Instant::from_micros(now));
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
            HeadRoute::RedirectsExhausted(req) => self.fail(req, now, CoreFailure::Transport),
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
        now: u64,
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
                    self.fail(req, now, CoreFailure::Status(status.as_u16()));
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
                    self.fail(req, now, CoreFailure::TooLarge);
                }
                HeadOutcome::Accepted => {
                    req.responded_ok = true;
                    req.extra.received_us = now;
                    req.last_activity_us = now;
                    req.extra.head = Head::of(headers);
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
        } else if status == STATUS_NOT_MODIFIED && req.purpose == Purpose::Mpd {
            self.actions.push_back(Action::Close { conn });
            req.extra.received_us = now;
            self.deliver_unchanged(&req, now);
        } else {
            if status == STATUS_FORBIDDEN {
                self.events.push_back(Event::Forbidden { status });
            }
            if req.purpose == Purpose::Mpd
                && !self.mpd_accepted
                && (status == STATUS_NOT_FOUND || status == STATUS_GONE)
            {
                self.events.push_back(Event::Status(Status::NotFound));
            }
            let ra = retry_after(
                status,
                headers,
                Instant::from_micros(now),
                wall,
                self.max_retry_after,
            );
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
            self.fail(req, now, CoreFailure::Status(status.as_u16()));
            self.retry_after = None;
        }
    }

    pub(crate) fn on_data(&mut self, conn: ConnId, bytes: &[u8], now: u64, auth: &mut AuthState) {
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
            self.fail(req, now, CoreFailure::TooLarge);
            if !auth.is_waiting() {
                self.advance(now, auth);
            }
        }
    }

    pub(crate) fn on_closed(
        &mut self,
        conn: ConnId,
        error: Option<&TransportError>,
        now: u64,
        auth: &mut AuthState,
    ) {
        if self.fatal {
            return;
        }
        if let Some(cap) = self.refused_captures.remove(&conn) {
            self.events.push_back(cap.into_event());
        }
        let Some(mut req) = self.flight.reqs.remove(&conn) else {
            return;
        };
        let head_request = req.extra.method == METHOD_HEAD;
        let truncated = !head_request && req.body.is_truncated();
        if error.is_some() || !req.responded_ok || truncated {
            self.fail(req, now, CoreFailure::Transport);
        } else if req.body.finish() {
            self.deliver(req, now);
        } else {
            self.fail(req, now, CoreFailure::Transport);
        }
        if !auth.is_waiting() {
            self.advance(now, auth);
        }
    }

    fn body_limit(&self, purpose: Purpose) -> usize {
        match purpose {
            Purpose::Mpd | Purpose::Imported(_) | Purpose::Alternative(_) => {
                self.body_limits.manifest
            }
            Purpose::Utc(_) => self.dash_config.utc_max_body_bytes,
            Purpose::Resource(_) => self.body_limits.segment,
        }
    }

    fn deliver(&mut self, req: Req, now: u64) {
        match req.purpose {
            Purpose::Mpd => self.deliver_mpd(&req, now),
            Purpose::Imported(id) => {
                let final_url = req.url.as_str();
                if self
                    .client
                    .on_imported_mpd_with(
                        id,
                        req.body.as_slice(),
                        Some(final_url),
                        Instant::from_micros(now),
                    )
                    .is_err()
                {
                    self.fail_purpose(Purpose::Imported(id), now, CoreFailure::Transport);
                }
            }
            Purpose::Alternative(id) => {
                if self
                    .client
                    .on_alternative_mpd(id, req.body.as_slice(), Instant::from_micros(now))
                    .is_err()
                {
                    self.fail_purpose(Purpose::Alternative(id), now, CoreFailure::Transport);
                }
            }
            Purpose::Utc(id) => self.deliver_utc(id, &req, now),
            Purpose::Resource(id) => self.deliver_resource(id, req.body.as_slice(), now),
        }
        self.drain_outputs();
    }

    fn meta<'r>(req: &'r Req, final_url: Option<&'r str>) -> ResponseMeta<'r> {
        let mut meta = ResponseMeta::new(
            Instant::from_micros(req.started_us),
            Instant::from_micros(req.extra.received_us),
        );
        if let Some(date) = req.extra.head.date {
            meta = meta.with_date(date);
        }
        if let Some(etag) = req.extra.head.etag.clone() {
            meta = meta.with_etag(etag);
        }
        if let Some(last_modified) = req.extra.head.last_modified.clone() {
            meta = meta.with_last_modified(last_modified);
        }
        if let Some(url) = final_url {
            meta = meta.with_final_url(url);
        }
        meta
    }

    fn deliver_unchanged(&mut self, req: &Req, now: u64) {
        let meta = Self::meta(req, None);
        let _ = self
            .client
            .on_mpd_unchanged(&meta, Instant::from_micros(now));
        self.mpd_failures.reset();
        self.drain_outputs();
    }

    fn deliver_mpd(&mut self, req: &Req, now: u64) {
        let final_url = (req.url.as_str() != req.original_url).then(|| req.url.to_string());
        let meta = Self::meta(req, final_url.as_deref());
        match self
            .client
            .on_mpd_with(req.body.as_slice(), &meta, Instant::from_micros(now))
        {
            Ok(()) => {
                self.mpd_failures.reset();
                self.mpd_accepted = true;
            }
            Err(CoreError::Mpd(error)) => self.mpd_rejected(&error, now),
            Err(_) => {}
        }
    }

    fn mpd_rejected(&mut self, error: &MpdError, now: u64) {
        let (kind, definitive) = match error {
            MpdError::Unsupported(unsupported) => (
                ErrorKind::UnsupportedAddressing {
                    reason: unsupported.name(),
                },
                !self.mpd_accepted,
            ),
            other => (
                ErrorKind::MpdParse {
                    reason: mpd_reason(other),
                },
                false,
            ),
        };
        let attempt = self.mpd_failures.bump();
        if definitive || verdict(attempt, self.max_key_failures) == Verdict::GiveUp {
            self.go_fatal(kind);
            return;
        }
        if self.reported.insert(kind.name()) {
            self.events.push_back(Event::Error { kind, fatal: false });
        }
        self.schedule_mpd_retry(now, attempt);
    }

    fn deliver_utc(&mut self, id: UtcId, req: &Req, now: u64) {
        let mut response = UtcResponse::new(
            Instant::from_micros(req.started_us),
            Instant::from_micros(req.extra.received_us),
            req.body.as_slice(),
        );
        if let Some(date) = req.extra.head.date {
            response = response.with_date(date);
        }
        let _ = self
            .client
            .on_utc_response(id, &response, Instant::from_micros(now));
    }

    fn deliver_resource(&mut self, id: ResourceId, body: &[u8], now: u64) {
        let result = match id {
            ResourceId::Init { .. } => self.client.on_init(id, body, Instant::from_micros(now)),
            ResourceId::Index { .. } => self.client.on_index(id, body, Instant::from_micros(now)),
            _ => self.client.on_segment(id, body, Instant::from_micros(now)),
        };
        match result {
            Ok(()) => {
                self.init_undecodable.remove(&id);
            }
            Err(CoreError::Rejected {
                id, reason, class, ..
            }) => {
                self.rejected(id, reason, class, now);
            }
            Err(_) => {}
        }
    }

    fn rejected(&mut self, id: ResourceId, reason: Rejection, class: FailureClass, now: u64) {
        match reason {
            Rejection::TooLarge => {
                if self.oversize_reported.insert(FIELD_MAX_SEGMENT_BYTES) {
                    self.events.push_back(Event::Error {
                        kind: ErrorKind::BodyTooLarge {
                            field: FIELD_MAX_SEGMENT_BYTES,
                        },
                        fatal: false,
                    });
                }
            }
            Rejection::InitUndecodable => {
                self.init_undecodable.insert(id);
                if self.reported.insert(ErrorKind::InitDecodeFailed.name()) {
                    self.events.push_back(Event::Error {
                        kind: ErrorKind::InitDecodeFailed,
                        fatal: false,
                    });
                }
            }
            _ => {
                self.init_undecodable.remove(&id);
            }
        }
        self.after_class(id, class, now);
    }

    fn fail(&mut self, req: Req, now: u64, failure: CoreFailure) {
        self.fail_purpose(req.purpose, now, failure);
    }

    fn fail_purpose(&mut self, purpose: Purpose, now: u64, failure: CoreFailure) {
        match purpose {
            Purpose::Alternative(id) => {
                self.client
                    .on_alternative_mpd_failure(id, failure, Instant::from_micros(now));
            }
            Purpose::Imported(id) => {
                let class =
                    self.client
                        .on_imported_mpd_failure(id, failure, Instant::from_micros(now));
                if let FailureClass::Retry { attempt, .. } = class {
                    self.schedule_mpd_retry(now, attempt);
                }
            }
            Purpose::Mpd => {
                let class = self
                    .client
                    .on_mpd_failure(failure, Instant::from_micros(now));
                if let FailureClass::Retry { attempt, .. } = class {
                    self.schedule_mpd_retry(now, attempt);
                }
            }
            Purpose::Utc(id) => {
                let _ = self
                    .client
                    .on_utc_failure(id, failure, Instant::from_micros(now));
            }
            Purpose::Resource(id) => {
                self.init_undecodable.remove(&id);
                if let Ok(class) = self
                    .client
                    .on_failure(id, failure, Instant::from_micros(now))
                {
                    self.after_class(id, class, now);
                }
            }
        }
        self.drain_outputs();
    }

    fn after_class(&mut self, id: ResourceId, class: FailureClass, now: u64) {
        if !keeps_parked_prefix(class) {
            self.stash.discard(&Purpose::Resource(id));
        }
        if let FailureClass::Retry { attempt, .. } = class {
            let wait = self
                .backoff
                .delay(attempt)
                .max(self.retry_after.unwrap_or_default());
            // A deadline past the end of the clock can never be reached: the retry never fires.
            if let Some(at) = deadline(Instant::from_micros(now), wait) {
                self.retries.insert(id, at.as_micros());
                self.events
                    .push_back(Event::Status(Status::Reconnecting { attempt }));
                self.actions.push_back(Action::WakeAt(at));
            }
        }
    }

    fn schedule_mpd_retry(&mut self, now: u64, attempt: u32) {
        let wait = self
            .backoff
            .delay(attempt)
            .max(self.retry_after.unwrap_or_default());
        // A deadline past the end of the clock can never be reached: the retry never fires.
        let Some(at) = deadline(Instant::from_micros(now), wait) else {
            return;
        };
        self.mpd_retry_at = Some(at.as_micros());
        self.events
            .push_back(Event::Status(Status::Reconnecting { attempt }));
        self.actions.push_back(Action::WakeAt(at));
    }

    fn go_fatal(&mut self, kind: ErrorKind) {
        self.events.push_back(Event::Error { kind, fatal: true });
        self.fatal = true;
        self.reset_in_flight();
    }

    fn run_due_retries(&mut self, now: u64) {
        if let Some(at) = self.mpd_retry_at
            && now >= at
        {
            self.mpd_retry_at = None;
            self.client.retry_mpd(Instant::from_micros(now));
        }
        let due: Vec<ResourceId> = self
            .retries
            .iter()
            .filter(|(_, at)| **at <= now)
            .map(|(id, _)| *id)
            .collect();
        for id in due {
            self.retries.remove(&id);
            if !self.client.retry(id, Instant::from_micros(now)) {
                self.stash.discard(&Purpose::Resource(id));
            }
        }
    }

    fn expire(&mut self, now: u64) {
        for conn in self.flight.overdue(now) {
            if let Some(req) = self.flight.reqs.remove(&conn) {
                self.actions.push_back(Action::Close { conn });
                self.fail(req, now, CoreFailure::Timeout);
            }
        }
        self.expire_inactive(now);
    }

    fn expire_inactive(&mut self, now: u64) {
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
                self.fail(req, now, CoreFailure::Timeout);
            }
        }
    }

    fn advance(&mut self, now: u64, auth: &mut AuthState) {
        self.release_held(now, auth);
        for _ in 0..MAX_ADVANCE_ROUNDS {
            if self.fatal {
                return;
            }
            self.run_due_retries(now);
            let mut issued = false;
            let backlogged = self.client.output_backlogged();
            while let Some(action) = self.client.poll(Instant::from_micros(now)) {
                if let DashAction::FetchSegment { id, .. } = &action
                    && (self.read_paused || (self.paced && self.segment_in_flight(*id)))
                {
                    self.held.push_back(action);
                    continue;
                }
                issued = true;
                self.issue(action, now, auth);
                if self.fatal {
                    return;
                }
            }
            self.drain_outputs();
            if !issued && !backlogged {
                break;
            }
        }
        self.sync_wake(now);
    }

    /// Issue the held media actions that may go now. None while the read-ahead
    /// gate is closed, and, for a paced session, never a second segment for a
    /// representation whose previous one is still in flight: the runtime offers a
    /// static presentation's whole segment list at once, so without this the gate
    /// would only close after the last request was already made.
    fn release_held(&mut self, now: u64, auth: &mut AuthState) {
        if self.read_paused {
            return;
        }
        let mut released = Vec::new();
        let mut index = 0;
        while index < self.held.len() {
            let ready = match &self.held[index] {
                DashAction::FetchSegment { id, .. } => !self.paced || !self.segment_in_flight(*id),
                _ => true,
            };
            if ready {
                if let Some(action) = self.held.remove(index) {
                    released.push(action);
                }
            } else {
                index = index.saturating_add(1);
            }
        }
        for action in released {
            self.issue(action, now, auth);
        }
    }

    /// Whether a media segment of the same Representation is still in flight.
    fn segment_in_flight(&self, id: ResourceId) -> bool {
        let ResourceId::Segment { rep, .. } = id else {
            return self
                .flight
                .reqs
                .values()
                .any(|req| req.purpose == Purpose::Resource(id));
        };
        self.flight.reqs.values().any(|req| match req.purpose {
            Purpose::Resource(ResourceId::Segment { rep: other, .. }) => other == rep,
            _ => false,
        })
    }

    fn sync_wake(&mut self, now: u64) {
        if self.fatal {
            return;
        }
        let Some(wake) = self.client.next_deadline() else {
            return;
        };
        let at = if wake > Instant::from_micros(now) {
            wake
        } else {
            match deadline(
                Instant::from_micros(now),
                Duration::from_micros(MIN_WAKE_STEP_US),
            ) {
                Some(at) => at,
                None => return,
            }
        };
        if self.wake_pushed != Some(at.as_micros()) {
            self.wake_pushed = Some(at.as_micros());
            self.actions.push_back(Action::WakeAt(at));
        }
    }

    fn issue(&mut self, action: DashAction, now: u64, auth: &mut AuthState) {
        let (purpose, method, url, byte_range, conditional) = match action {
            DashAction::FetchMpd {
                url,
                validators,
                headers: param_headers,
            } => {
                let mut conditional = param_headers;
                if let Some(etag) = validators.etag {
                    conditional.push((HEADER_IF_NONE_MATCH.to_string(), etag));
                }
                if let Some(modified) = validators.last_modified {
                    conditional.push((HEADER_IF_MODIFIED_SINCE.to_string(), modified));
                }
                (Purpose::Mpd, METHOD_GET, url, None, conditional)
            }
            DashAction::FetchImportedMpd {
                id,
                url,
                headers: param_headers,
            } => (Purpose::Imported(id), METHOD_GET, url, None, param_headers),
            DashAction::FetchAlternativeMpd {
                id,
                url,
                headers: param_headers,
            } => (
                Purpose::Alternative(id),
                METHOD_GET,
                url,
                None,
                param_headers,
            ),
            DashAction::FetchUtcTiming {
                id, url, method, ..
            } => {
                let method = match method {
                    UtcMethod::Head => METHOD_HEAD,
                    _ => METHOD_GET,
                };
                (Purpose::Utc(id), method, url, None, Vec::new())
            }
            DashAction::FetchInit {
                id,
                url,
                byte_range,
                headers: param_headers,
            }
            | DashAction::FetchIndex {
                id,
                url,
                byte_range,
                headers: param_headers,
            }
            | DashAction::FetchSegment {
                id,
                url,
                byte_range,
                headers: param_headers,
            } => {
                let mut all = Vec::new();
                all.extend(param_headers);
                (Purpose::Resource(id), METHOD_GET, url, byte_range, all)
            }
            _ => return,
        };
        let mut req = new_req(purpose, method, url, byte_range, self.body_limit(purpose));
        req.extra.conditional = conditional;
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

    fn send(&mut self, mut req: Req, auth: &mut AuthState, now: u64) {
        self.flush_refused();
        let mut headers = auth.request_headers(&req.url, Instant::from_micros(now));
        if !self.utc_credentials && matches!(req.purpose, Purpose::Utc(_)) {
            headers.retain(|(name, _)| !is_credential_header(name));
        }
        req.authed = broadcast_auth::carries_credentials(&crate::headers::to_header_map(&headers));
        headers.extend(req.extra.conditional.iter().cloned());
        let method = req.extra.method.clone();
        self.flight
            .start(req, headers, method, now, &mut self.actions);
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
        self.retries.clear();
        self.mpd_retry_at = None;
        self.held.clear();
    }

    fn try_pending(&mut self) {
        if let Some(index) = self.pending_variant {
            match self.client.select_representation(index) {
                Ok(()) => {
                    self.known.chosen = Some(index);
                    self.pending_variant = None;
                }
                Err(CoreError::NotSwitchable) => {}
                Err(_) => self.pending_variant = None,
            }
        }
        if let Some(choice) = self.pending_audio {
            match self.client.select_audio(choice) {
                Ok(()) => {
                    self.pending_audio = None;
                    self.audio_changed(choice);
                }
                Err(CoreError::NotSwitchable) => {}
                Err(_) => self.pending_audio = None,
            }
        }
    }

    fn audio_changed(&mut self, choice: Option<usize>) {
        self.known.chosen_audio = choice;
        let stopped = choice.is_none();
        if stopped != self.audio_stopped {
            self.audio_stopped = stopped;
            let specs = self.visible_tracks();
            self.events.push_back(Event::Tracks(specs));
        }
        self.announce_audio();
    }

    fn announce_audio(&mut self) {
        if self.announced_audio == self.known.chosen_audio {
            return;
        }
        self.announced_audio = self.known.chosen_audio;
        let active = self
            .known
            .chosen_audio
            .and_then(|i| self.known.audio.get(i));
        self.events.push_back(Event::AudioRendition {
            index: self.known.chosen_audio,
            name: active.map(|a| a.name.clone()),
            language: active.and_then(|a| a.language.clone()),
        });
    }

    fn visible_tracks(&self) -> Vec<TrackSpec> {
        self.tracks
            .iter()
            .filter(|s| !(self.audio_stopped && s.config.audio_sample_rate().is_some()))
            .cloned()
            .collect()
    }

    fn on_manifest(&mut self, selection: &ManifestSelection) {
        self.known.variants = selection
            .variants
            .iter()
            .map(|v| VariantKey {
                bandwidth: v.bandwidth,
                resolution: v.resolution,
                codecs: v.codecs.clone(),
            })
            .collect();
        self.known.chosen = selection.chosen;
        self.known.audio = selection
            .audio
            .iter()
            .map(|a| AudioKey {
                name: a.name.clone(),
                language: a.language.clone(),
            })
            .collect();
        self.known.chosen_audio = selection.chosen_audio;
        if let Some(key) = &self.manual_variant
            && let Some(index) = self.known.variants.iter().position(|v| v == key)
            && Some(index) != selection.chosen
        {
            self.pending_variant = Some(index);
        }
        let desired = match self.audio_mode {
            AudioMode::Manual(None) if !self.known.audio.is_empty() => Some(None),
            AudioMode::Manual(Some(_)) => self
                .manual_audio
                .as_ref()
                .and_then(|key| self.known.audio.iter().position(|a| a == key))
                .filter(|index| Some(*index) != selection.chosen_audio)
                .map(Some),
            _ => None,
        };
        if let Some(choice) = desired {
            self.pending_audio = Some(choice);
        }
        self.known.chosen_audio = desired.unwrap_or(selection.chosen_audio);
        self.events
            .push_back(Event::Variants(master_selection(selection)));
        self.announce_audio();
    }

    fn drain_outputs(&mut self) {
        loop {
            while let Some(output) = self.client.next_output() {
                self.map_output(output);
                if self.fatal {
                    return;
                }
            }
            if self.pending_variant.is_none() && self.pending_audio.is_none() {
                break;
            }
            let before = (self.pending_variant, self.pending_audio);
            self.try_pending();
            if (self.pending_variant, self.pending_audio) == before {
                break;
            }
        }
    }

    fn map_output(&mut self, output: Output) {
        match output {
            Output::Manifest(selection) => self.on_manifest(&selection),
            Output::Tracks(specs) => {
                self.tracks = specs;
                let visible = self.visible_tracks();
                if visible.is_empty()
                    && let Some(kind) = self.skipped_kind.clone()
                {
                    self.go_fatal(kind);
                    return;
                }
                self.events.push_back(Event::Tracks(visible));
            }
            Output::Samples { track_id, samples } => self.on_samples(track_id, samples),
            Output::Discontinuity => self.events.push_back(Event::Discontinuity),
            Output::PresentFrom { track_id, pts } => self.events.push_back(Event::PresentFrom {
                track: track_id,
                pts,
            }),
            Output::TrackDropped { cause, .. } => self.on_dropped(cause),
            Output::TrackSkipped {
                track_id, fourcc, ..
            } => {
                let track_id = track_id.map(TrackId::value);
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
            Output::Notice(notice) => self.on_notice(notice),
            Output::ClockSynced {
                source,
                uncertainty,
            } => self.events.push_back(Event::ClockSynced {
                source,
                uncertainty_us: u64::try_from(uncertainty.as_micros()).unwrap_or(u64::MAX),
            }),
            Output::SegmentLost { status, .. } => self.events.push_back(Event::Error {
                kind: ErrorKind::SegmentFetchFailed { status },
                fatal: false,
            }),
            Output::Fatal(kind) => {
                let mapped = self.fatal_kind(kind);
                self.go_fatal(mapped);
            }
            Output::EndOfStream => {
                self.ended = true;
                self.events.push_back(Event::Status(Status::Ended));
            }
            Output::NonLinearSelection { .. } => self.report_feature(FEATURE_NONLINEAR_PLAYBACK),
            Output::SupplementaryVideo { .. } => self.report_feature(FEATURE_SUPPLEMENTARY_VIDEO),
            _ => {}
        }
    }

    fn on_samples(&mut self, track_id: TrackId, samples: Vec<transmux::Sample>) {
        if samples.is_empty() {
            return;
        }
        if self.audio_stopped
            && self
                .tracks
                .iter()
                .any(|s| s.track_id == track_id && s.config.audio_sample_rate().is_some())
        {
            return;
        }
        self.reported.clear();
        if !self.live {
            self.live = true;
            self.events.push_back(Event::Status(Status::Live));
        }
        for sample in samples {
            self.events.push_back(Event::Sample {
                track: track_id,
                sample,
                join: None,
            });
        }
    }

    fn on_dropped(&mut self, cause: DropCause) {
        if cause == DropCause::Selection(DropReason::UnsupportedEncryption) {
            self.encryption_seen = true;
        }
        let kind = match cause {
            DropCause::Selection(DropReason::UnsupportedEncryption) => {
                ErrorKind::UnsupportedEncryption {
                    method: REASON_CONTENT_PROTECTION.to_string(),
                }
            }
            DropCause::Addressing(reason) => ErrorKind::UnsupportedAddressing { reason },
            DropCause::CrossOrigin | DropCause::UnusableUrl => ErrorKind::UnsupportedAddressing {
                reason: cause.name(),
            },
            _ => ErrorKind::TrackDropped {
                track_id: UNNAMED_TRACK_ID,
                stream_type: None,
                fourcc: None,
            },
        };
        if self.drop_errors.contains(&kind) {
            return;
        }
        self.drop_errors.push(kind.clone());
        self.events.push_back(Event::Error { kind, fatal: false });
    }

    fn on_notice(&mut self, notice: Notice) {
        let feature = match notice {
            Notice::PreselectionIgnored => FEATURE_PRESELECTION,
            Notice::XlinkSkipped => FEATURE_XLINK,
            Notice::PatchIgnored => FEATURE_MPD_PATCH,
            Notice::EventStreamIgnored => FEATURE_EVENT_STREAM,
            Notice::LowLatencyIgnored => FEATURE_LOW_LATENCY,
            Notice::UtcSchemeUnsupported => FEATURE_UTC_SCHEME,
            Notice::UtcCrossOrigin => FEATURE_UTC_CROSS_ORIGIN,
            Notice::FellBehind => {
                if self.reported.insert(ErrorKind::LiveEdgeLost.name()) {
                    self.events.push_back(Event::Error {
                        kind: ErrorKind::LiveEdgeLost,
                        fatal: false,
                    });
                }
                return;
            }
            _ => return,
        };
        self.report_feature(feature);
    }

    /// A DASH feature this session leaves to the application, once.
    fn report_feature(&mut self, feature: &'static str) {
        if self.features_reported.insert(feature) {
            self.events.push_back(Event::Error {
                kind: ErrorKind::UnsupportedFeature { feature },
                fatal: false,
            });
        }
    }

    fn fatal_kind(&self, kind: FatalKind) -> ErrorKind {
        match kind {
            FatalKind::ClockUnavailable => ErrorKind::ClockUnavailable,
            FatalKind::MpdInvalid { reason }
                if reason == REASON_NO_PLAYABLE && self.encryption_seen =>
            {
                ErrorKind::UnsupportedEncryption {
                    method: REASON_CONTENT_PROTECTION.to_string(),
                }
            }
            FatalKind::MpdInvalid { reason } => ErrorKind::MpdInvalid { reason },
            FatalKind::Unsupported(u) => ErrorKind::UnsupportedAddressing { reason: u.name() },
            FatalKind::UnsupportedAddressing { reason } => {
                ErrorKind::UnsupportedAddressing { reason }
            }
            FatalKind::SegmentFetchFailed { status, .. } => {
                ErrorKind::SegmentFetchFailed { status }
            }
            FatalKind::InitFetchFailed { id, status } => {
                if self.init_undecodable.contains(&id) {
                    ErrorKind::InitDecodeFailed
                } else {
                    ErrorKind::InitFetchFailed { status }
                }
            }
            FatalKind::NonFragmentedMp4 { .. } => ErrorKind::UnsupportedContainer {
                reason: REASON_NON_FRAGMENTED_MP4,
            },
            _ => ErrorKind::MpdInvalid {
                reason: REASON_UNKNOWN,
            },
        }
    }
}

fn mpd_reason(error: &MpdError) -> &'static str {
    match error {
        MpdError::InvalidUtf8 { .. } => REASON_INVALID_UTF8,
        MpdError::Xml { .. } => REASON_XML,
        MpdError::NotMpd { .. } => REASON_NOT_MPD,
        MpdError::Invalid { .. } => REASON_INVALID,
        MpdError::TooLarge { .. } => REASON_TOO_LARGE,
        _ => REASON_UNKNOWN,
    }
}

fn keeps_parked_prefix(class: FailureClass) -> bool {
    matches!(class, FailureClass::Retry { .. })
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

fn master_selection(selection: &ManifestSelection) -> MasterSelection {
    let variants: Vec<VariantInfo> = selection
        .variants
        .iter()
        .filter(|v| {
            v.init_url
                .as_deref()
                .is_some_and(|url| Url::parse(url).is_ok())
        })
        .map(|v| {
            let uri = v
                .init_url
                .as_deref()
                .and_then(|url| Url::parse(url).ok())
                .map(crate::redirect::request_url);
            VariantInfo::new(uri, v.bandwidth)
                .with_resolution_opt(v.resolution)
                .with_codecs_opt(v.codecs.clone())
                .with_audio_group_opt(v.audio_group.clone())
        })
        .collect();
    let renditions = selection
        .audio
        .iter()
        .map(|a| {
            let mut info = RenditionInfo::new(
                MediaType::Audio,
                a.group.clone().unwrap_or_else(|| a.set.to_string()),
                a.name.clone(),
            );
            info.language = a.language.clone();
            info.default = a.default;
            info.autoselect = a.autoselect;
            info.url = a
                .init_url
                .as_deref()
                .map(|url| crate::redirect::request_uri(url).into_owned());
            info
        })
        .collect();
    let chosen = selection.chosen.unwrap_or(0);
    MasterSelection {
        chosen,
        variant: variants
            .get(chosen)
            .map(|v| v.variant.clone())
            .unwrap_or_default(),
        variants,
        renditions,
    }
}

/// Headers that carry the session's credentials or state: never sent to a `UTCTiming` server,
/// which the MPD names (RFC 9110 17.16.2 puts credentials in the hands of the origin the user
/// configured, not of whatever address a remote manifest points at).
fn is_credential_header(name: &str) -> bool {
    ["authorization", "proxy-authorization", "cookie"]
        .iter()
        .any(|credential| name.eq_ignore_ascii_case(credential))
}

#[cfg(test)]
mod tests {
    use super::*;
    use dash_runtime::client::FailureKind;

    #[test]
    fn only_a_resource_awaiting_retry_keeps_its_parked_prefix() {
        assert!(keeps_parked_prefix(FailureClass::Retry {
            attempt: 1,
            kind: FailureKind::Transport
        }));
        for class in [
            FailureClass::GiveUp,
            FailureClass::Expired,
            FailureClass::SegmentSkipped,
            FailureClass::EndTail,
            FailureClass::NotYetAvailable {
                retry_at: Instant::from_micros(5),
            },
        ] {
            assert!(!keeps_parked_prefix(class), "{class:?}");
        }
    }
}
