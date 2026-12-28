//! RTSP source: DESCRIBE, per-track SETUP and PLAY over one TCP connection with RTP/RTCP
//! interleaved in `$` frames (RFC 2326 section 10.12), depayloaded by
//! [`transmux::RtpStreamDepacketiser`].
//!
//! The adapter is sans-IO: it asks the host for a TCP connection and byte writes through
//! [`Action::TcpConnect`] / [`Action::Send`] and reacts to the host's `on_connected` / `on_data` /
//! `on_closed`. The reconnect and stall policy is the TS-over-HTTP one (same [`TsConfig`]).

use alloc::borrow::Cow;
use alloc::collections::{BTreeSet, VecDeque};
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use core::time::Duration;

use crate::ConnId;
use crate::tshttp::StarveKind;
use crate::tshttp::TsHttpConfig as TsConfig;
use broadcast_auth::Credentials;
use broadcast_core::ids::TrackId;
use rtsp_runtime::{ClientEvent, ClientSession, Method, PlayPlan, StatusCode};
use transmux::{
    AlignOut, CodecConfig, RtpLossEvent, RtpStreamDepacketiser, RtpStreamLimits, RtpStreamTrack,
    Sample, TrackAligner,
};
use url::{Host, Url};

use crate::events::{Action, ErrorKind, Event, RequestPhase, Status};
use crate::redirect;
use crate::source::fetch::retry::ReconnectTimer;
use crate::source::rtp_sdp::loss_damage;
use crate::source::rtsp_sdp::{
    ParsedSdp, SdpError, SkippedMedia, TrackInit, UnsupportedMode, parse_tracks,
};
use broadcast_auth::{AuthDecision, AuthState};
use broadcast_core::stage::Instant;
use broadcast_net::backoff::mix_seed;

const SCHEME_RTSPS: &str = "rtsps";
const RTSP_DEFAULT_PORT: u16 = 554;
const RTSPS_DEFAULT_PORT: u16 = 322;
const FIRST_CONN_ID: u32 = 1;

use http::HeaderMap;

#[cfg(feature = "rtsp2")]
mod v2;

const STATUS_UNAUTHORIZED: u16 = 401;
const STATUS_FORBIDDEN: u16 = 403;
const STATUS_NOT_FOUND: u16 = 404;
const STATUS_PROXY_AUTH_REQUIRED: u16 = 407;

fn challenge_headers<'a>(lines: impl Iterator<Item = &'a str>) -> HeaderMap {
    let mut map = HeaderMap::new();
    for line in lines {
        if let Ok(value) = http::HeaderValue::from_str(line) {
            map.append(http::header::WWW_AUTHENTICATE, value);
        }
    }
    map
}

/// The 1-based position of an SDP media section, as `TrackDropped` names it.
fn section_id(media_index: usize) -> TrackId {
    TrackId::new(u32::try_from(media_index.saturating_add(1)).unwrap_or(u32::MAX))
}

fn unsupported_mode_event(section: &UnsupportedMode, fatal: bool) -> Event {
    Event::Error {
        kind: ErrorKind::UnsupportedRtpMode {
            track_id: section_id(section.media_index),
            mode: section.mode,
        },
        fatal,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Req {
    Describe,
    Setup(usize),
    Play,
}

impl Req {
    fn phase(self) -> RequestPhase {
        match self {
            Self::Describe => RequestPhase::Describe,
            Self::Setup(_) => RequestPhase::Setup,
            Self::Play => RequestPhase::Play,
        }
    }

    fn answers(self, method: &Method) -> bool {
        match self {
            Self::Describe => *method == Method::Describe,
            Self::Setup(_) => *method == Method::Setup,
            Self::Play => *method == Method::Play,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Phase {
    Connecting,
    Awaiting(Req),
    Playing,
    Backoff(Option<Instant>),
    WaitingAuth(Req),
    Closed,
}

pub(crate) struct RtspSource {
    /// The caller's depacketiser bounds.
    rtp_limits: RtpStreamLimits,
    /// The caller's bound on samples the aligner holds.
    align_held_samples: usize,
    limits: rtsp_runtime::RtspLimits,
    max_tracks: usize,
    original_url: Url,
    max_redirects: u32,
    redirects: u32,
    credentials_in_scope: bool,
    discontinuity_pending: bool,
    request_url: Url,
    uri: String,
    host: String,
    port: u16,
    tls: bool,
    cfg: TsConfig,
    phase: Phase,
    conn: Option<ConnId>,
    next_conn: u32,
    connections: u32,
    client: ClientSession,
    challenge: Option<String>,
    stale_replayed: bool,
    tracks: Vec<TrackInit>,
    reported_drops: BTreeSet<(usize, Option<String>)>,
    reported_more_drops: usize,
    plan: Option<PlayPlan>,
    /// The session's damage policy, carried into every fresh client session.
    depa: Option<RtpStreamDepacketiser>,
    aligner: TrackAligner,
    /// Whether a malformed RTCP datagram has been reported on this connection.
    malformed_rtcp_reported: bool,
    /// Whether the provisional (arrival-time) A/V alignment has been reported.
    provisional_reported: bool,
    pre_sample: Vec<Event>,
    tracks_dirty: bool,
    seen_first_sample: bool,
    stalled: bool,
    attempt: u32,
    /// The workspace's one reconnect timer: the backoff series and the rule
    /// that only a connection that stayed up for its healthy span restarts it
    /// (issue #2471). Reported through `attempt`, this source's own label.
    retry: ReconnectTimer,
    connected_at: Instant,
    last_byte_at: Instant,
    last_sample_at: Instant,
    notices: crate::tshttp::notices::StallNotices,
    /// The session engine's keepalive deadline (`None` before SETUP, after
    /// TEARDOWN, or before a request was written). The interval is never
    /// computed here: `rtsp-runtime` owns the schedule, and its deadline is
    /// carried as the [`Instant`] it returns so a wake computed from it can
    /// never fire before it.
    keepalive_wake: Option<Instant>,
    starved_data_fired: bool,
    starved_nodata_fired: bool,
    /// Tracks whose waiting for parameter sets has been reported on this connection.
    waiting_reported: BTreeSet<TrackId>,
    wake_pending: Option<Instant>,
    /// The host stopped reading this connection for the read-ahead gate: the
    /// stall timers are held until it resumes.
    read_paused: bool,
    loss_events: u64,
    malformed_frames: u64,
    rtcp_frames: u64,
    /// Bytes of interleaved media since [`Self::take_media_bytes`].
    media_bytes: usize,
    actions: VecDeque<Action>,
    events: VecDeque<Event>,
    #[cfg(feature = "rtsp2")]
    version: v2::Version,
}

fn control_uri<'a>(plan: Option<&'a PlayPlan>, request_uri: &'a str) -> Cow<'a, str> {
    redirect::request_uri(plan.map_or(request_uri, PlayPlan::play_uri))
}

fn effective_port(url: &Url) -> u16 {
    url.port().unwrap_or(if url.scheme() == SCHEME_RTSPS {
        RTSPS_DEFAULT_PORT
    } else {
        RTSP_DEFAULT_PORT
    })
}

impl RtspSource {
    /// # Errors
    ///
    /// [`Error::InvalidConfig`] when the configured retry schedule is not one a
    /// [`crate::source::fetch::retry::RetrySchedule`] can run with; reported, never repaired.
    pub(crate) fn new(
        url: &Url,
        cfg: &TsConfig,
        max_redirects: u32,
        now: Instant,
        max_loss_events: core::num::NonZeroUsize,
        limits: rtsp_runtime::RtspLimits,
        max_tracks: usize,
        #[cfg(feature = "rtsp2")] policy: crate::rtsp_version::RtspVersionPolicy,
    ) -> Result<Self, crate::Error> {
        let now_us = now.as_micros();
        let tls = url.scheme() == SCHEME_RTSPS;
        let default_port = if tls {
            RTSPS_DEFAULT_PORT
        } else {
            RTSP_DEFAULT_PORT
        };
        let host = match url.host() {
            Some(Host::Domain(d)) => d.to_string(),
            Some(Host::Ipv4(a)) => a.to_string(),
            Some(Host::Ipv6(a)) => a.to_string(),
            None => String::new(),
        };
        let request_url = redirect::request_url(url.clone());
        let mut me = Self {
            rtp_limits: {
                let mut limits = cfg.rtp;
                limits.max_loss_events = max_loss_events;
                limits
            },
            align_held_samples: cfg.rtp_align_held_samples,
            original_url: request_url.clone(),
            max_redirects,
            redirects: 0,
            credentials_in_scope: true,
            discontinuity_pending: false,
            uri: request_url.to_string(),
            request_url,
            host,
            port: url.port().unwrap_or(default_port),
            tls,
            cfg: cfg.clone(),
            phase: Phase::Backoff(Some(now)),
            conn: None,
            next_conn: FIRST_CONN_ID,
            connections: 0,
            client: Self::new_client(limits)?,
            limits,
            max_tracks,
            challenge: None,
            stale_replayed: false,
            tracks: Vec::new(),
            reported_drops: BTreeSet::new(),
            reported_more_drops: 0,
            plan: None,
            depa: None,
            aligner: TrackAligner::default(),
            malformed_rtcp_reported: false,
            provisional_reported: false,
            pre_sample: Vec::new(),
            tracks_dirty: false,
            seen_first_sample: false,
            stalled: false,
            attempt: 0,
            retry: ReconnectTimer::new(&cfg.backoff, cfg.healthy_connection, mix_seed(now_us))
                .map_err(|_| crate::Error::InvalidConfig(crate::error::ConfigField::Backoff))?,
            connected_at: now,
            last_byte_at: now,
            last_sample_at: now,
            notices: crate::tshttp::notices::StallNotices::new(
                cfg.stall_notice_repeat,
                cfg.stall_notice_growth,
            ),
            keepalive_wake: None,
            starved_data_fired: false,
            waiting_reported: BTreeSet::new(),
            starved_nodata_fired: false,
            wake_pending: None,
            read_paused: false,
            loss_events: 0,
            malformed_frames: 0,
            rtcp_frames: 0,
            media_bytes: 0,
            actions: VecDeque::new(),
            events: VecDeque::new(),
            #[cfg(feature = "rtsp2")]
            version: v2::Version::new(policy, now),
        };
        me.start_connect(now, None);
        Ok(me)
    }

    pub(crate) fn take_actions(&mut self) -> VecDeque<Action> {
        core::mem::take(&mut self.actions)
    }

    pub(crate) fn take_events(&mut self) -> VecDeque<Event> {
        core::mem::take(&mut self.events)
    }

    /// The media bytes received since the last call: what the read-ahead gate counts, without the
    /// answers, keep-alives and RTCP that share the connection.
    pub(crate) fn take_media_bytes(&mut self) -> usize {
        core::mem::take(&mut self.media_bytes)
    }

    pub(crate) fn loss_events(&self) -> u64 {
        self.loss_events
    }

    pub(crate) fn malformed_frames(&self) -> u64 {
        self.malformed_frames
    }

    pub(crate) fn rtcp_frames(&self) -> u64 {
        self.rtcp_frames
    }

    pub(crate) fn rtcp_rejected(&self) -> u64 {
        self.depa
            .as_ref()
            .map_or(0, RtpStreamDepacketiser::rejected_sender_reports)
            .saturating_add(self.aligner.skew_rejections())
    }

    /// The one TCP connection this source's interleaved media arrives on.
    pub(crate) fn conn(&self) -> Option<ConnId> {
        self.conn
    }

    /// Hold or release the stall timers because the host stopped or resumed
    /// reading this connection for the read-ahead gate. While held no stall
    /// notice, no no-data starvation and no stall reconnect can fire;
    /// releasing restarts them cleanly from `now`.
    pub(crate) fn set_read_paused(&mut self, paused: bool, now: Instant) {
        if self.read_paused == paused {
            return;
        }
        self.read_paused = paused;
        if !paused {
            self.last_byte_at = now;
            self.last_sample_at = now;
            self.notices.reset();
            self.starved_data_fired = false;
            self.starved_nodata_fired = false;
            self.stalled = false;
        }
        #[cfg(feature = "rtsp2")]
        self.hold_answers_2_0(paused, now);
    }

    pub(crate) fn poll(&mut self, now: Instant, auth: &AuthState) {
        if self.phase == Phase::Closed {
            return;
        }
        self.reconnect_if_due(now, auth);
        self.run_timers(now);
        self.reconnect_if_due(now, auth);
    }

    pub(crate) fn on_connected(&mut self, conn: ConnId, now: Instant) {
        if self.conn != Some(conn) || self.phase != Phase::Connecting {
            return;
        }
        self.connections = self.connections.saturating_add(1);
        self.events.push_back(Event::Status(Status::Establishing));
        self.connected_at = now;
        self.last_byte_at = now;
        self.last_sample_at = now;
        #[cfg(feature = "rtsp2")]
        if self.begin_version(now) {
            return;
        }
        if !self.send(Req::Describe) {
            self.fail_connection(now);
        }
    }

    /// Whether a protocol error ended the live connection and the next connection's media will
    /// be preceded by [`Event::Discontinuity`].
    pub(crate) fn on_data(
        &mut self,
        conn: ConnId,
        bytes: &[u8],
        now: Instant,
        auth: &mut AuthState,
    ) -> bool {
        if self.conn != Some(conn) {
            return false;
        }
        #[cfg(feature = "rtsp2")]
        if let Some(lost) = self.on_data_2_0(conn, bytes, now, auth) {
            return lost;
        }
        self.on_data_1_0(conn, bytes, now, auth)
    }

    fn on_data_1_0(
        &mut self,
        conn: ConnId,
        bytes: &[u8],
        now: Instant,
        auth: &mut AuthState,
    ) -> bool {
        let outcome = self.client.handle_data(bytes);
        for event in outcome.events {
            if self.conn != Some(conn) {
                return false;
            }
            self.on_client_event(event, now, auth);
        }
        if outcome.error.is_some() && self.conn == Some(conn) {
            self.connection_lost(now);
            return self.discontinuity_pending;
        }
        false
    }

    /// Whether the live connection ended and the next connection's media will be preceded by
    /// [`Event::Discontinuity`].
    pub(crate) fn on_closed(&mut self, conn: ConnId, now: Instant) -> bool {
        if self.conn != Some(conn) {
            return false;
        }
        #[cfg(feature = "rtsp2")]
        if self.probe_closed(now) {
            return self.discontinuity_pending;
        }
        #[cfg(feature = "rtsp2")]
        if self.closed_2_0(now) {
            return self.discontinuity_pending;
        }
        match self.phase {
            Phase::WaitingAuth(_) => {
                self.conn = None;
                false
            }
            Phase::Connecting | Phase::Awaiting(_) | Phase::Playing => {
                self.flush_depacketiser(now);
                self.conn = None;
                self.forget_connection_state();
                self.after_connection_end(now);
                self.discontinuity_pending
            }
            Phase::Backoff(_) | Phase::Closed => false,
        }
    }

    pub(crate) fn on_credentials(&mut self, now: Instant, auth: &AuthState) {
        self.stale_replayed = false;
        if let Some(creds) = auth
            .credentials()
            .filter(|_| self.credentials_in_scope)
            .cloned()
        {
            #[cfg(feature = "rtsp2")]
            self.hold_credentials(&creds);
            Self::apply_credentials(&mut self.client, creds, self.challenge.as_deref());
        }
        let Phase::WaitingAuth(req) = self.phase else {
            return;
        };
        if self.conn.is_none() {
            self.start_connect(now, Some(auth));
            return;
        }
        self.connected_at = now;
        self.retry.on_connected(now);
        self.last_byte_at = now;
        self.last_sample_at = now;
        if !self.send(req) {
            self.fail_connection(now);
        }
    }

    pub(crate) fn reconnect(&mut self, now: Instant) {
        match self.phase {
            Phase::Backoff(_) | Phase::Closed | Phase::WaitingAuth(_) => {}
            Phase::Connecting | Phase::Awaiting(_) | Phase::Playing => {
                self.flush_depacketiser(now);
                self.discontinuity_pending |= self.seen_first_sample;
                self.drop_connection(true);
                self.backoff_after_played(now);
            }
        }
    }

    pub(crate) fn close(&mut self) {
        if self.phase == Phase::Closed {
            return;
        }
        self.drop_connection(true);
        self.phase = Phase::Closed;
    }

    pub(crate) fn sync_wake(&mut self, now: Instant) {
        let Some(deadline) = self.next_deadline() else {
            return;
        };
        // The wake names the deadline itself, so it can never fire before it. A deadline the
        // clock has already reached is due now, not pending, and the send that reads it arms
        // the next one; arming it again would only queue a wake the session drops on the same
        // poll. A wake still in the future that lands at or before this deadline is kept: the
        // deadline that matters is the earlier.
        let outstanding = self
            .wake_pending
            .is_some_and(|w| w == deadline || (now < w && w <= deadline));
        if !outstanding {
            self.actions.push_back(Action::WakeAt(deadline));
            self.wake_pending = Some(deadline);
        }
    }

    /// The next instant this source has to act on: the retry backoff's due time,
    /// or the start/notice/reconnect deadline of an open connection, whichever
    /// the keepalive deadline comes first.
    ///
    /// Deadlines are `checked_add`: a deadline that ran past the last
    /// representable instant has none, so it never fires and has no wake here.
    fn next_deadline(&self) -> Option<Instant> {
        match self.phase {
            Phase::Backoff(due) => due,
            Phase::Awaiting(_) | Phase::Playing => {
                // A deadline that does not fit the clock can never be reached: it is no
                // deadline, so whoever sends this phase on (the start timeout, the stall
                // reconnect) still owns the session; the keepalive is only ever a conjunction.
                let deadline = if self.read_paused {
                    None
                } else if self.seen_first_sample {
                    let notice = self.last_byte_at.checked_add(self.cfg.stall_notice);
                    let reconnect = self.last_byte_at.checked_add(self.cfg.stall_reconnect);
                    match (self.notices.next().or(notice), reconnect) {
                        (Some(notice), Some(reconnect)) => Some(notice.min(reconnect)),
                        (Some(one), None) | (None, Some(one)) => Some(one),
                        (None, None) => None,
                    }
                } else {
                    self.connected_at.checked_add(self.cfg.start_timeout)
                };
                match (deadline, self.keepalive_wake) {
                    (Some(due), Some(wake)) => Some(due.min(wake)),
                    (Some(due), None) => Some(due),
                    (None, wake) => wake,
                }
            }
            Phase::Connecting | Phase::WaitingAuth(_) | Phase::Closed => None,
        }
    }

    fn backoff_after_played(&mut self, now: Instant) {
        #[cfg(feature = "rtsp2")]
        if self.redirect_ends_pull() {
            return;
        }
        let lasted = now.saturating_duration_since(self.connected_at);
        let floor = self.cfg.min_reconnect_interval.saturating_sub(lasted);
        self.attempt = 0;
        // The connection played, so the retry series restarts from its floor
        // (the shared timer's healthy-connection rule).
        self.retry.reset();
        self.discontinuity_pending = true;
        self.events
            .push_back(Event::Status(Status::Reconnecting { attempt: 0 }));
        self.phase = Phase::Backoff(now.checked_add(floor));
    }

    fn reconnect_if_due(&mut self, now: Instant, auth: &AuthState) {
        if let Phase::Backoff(Some(due)) = self.phase
            && now >= due
        {
            #[cfg(feature = "rtsp2")]
            if self.version.is_switching() {
                self.start_connect(now, Some(auth));
                return;
            }
            self.retarget(self.original_url.clone());
            self.redirects = 0;
            self.start_connect(now, Some(auth));
        }
    }

    fn apply_credentials(client: &mut ClientSession, creds: Credentials, challenge: Option<&str>) {
        if client.authenticate_with(creds.clone(), challenge).is_err() {
            client.set_credentials(creds);
        }
    }

    fn new_client(limits: rtsp_runtime::RtspLimits) -> Result<ClientSession, crate::Error> {
        ClientSession::new(rtsp_runtime::RtspClientConfig::new(limits))
            .map_err(|_| crate::Error::InvalidConfig(crate::error::ConfigField::RtspLimits))
    }

    fn start_connect(&mut self, now: Instant, auth: Option<&AuthState>) {
        let mut client = match Self::new_client(self.limits) {
            Ok(client) => client,
            Err(_) => {
                self.phase = Phase::Closed;
                self.events.push_back(Event::Error {
                    kind: crate::ErrorKind::RtspLimitsInvalid,
                    fatal: true,
                });
                return;
            }
        };
        if let Some(creds) = auth
            .and_then(AuthState::credentials)
            .filter(|_| self.credentials_in_scope)
        {
            #[cfg(feature = "rtsp2")]
            self.hold_credentials(creds);
            Self::apply_credentials(&mut client, creds.clone(), self.challenge.as_deref());
        }
        self.client = client;
        self.stale_replayed = false;
        self.forget_connection_state();
        self.seen_first_sample = false;
        self.connected_at = now;
        self.last_byte_at = now;
        self.last_sample_at = now;
        let conn = self.alloc_conn();
        self.conn = Some(conn);
        self.phase = Phase::Connecting;
        self.actions.push_back(Action::TcpConnect {
            conn,
            host: self.host.clone(),
            port: self.port,
            tls: self.tls,
            identity: None,
        });
    }

    fn alloc_conn(&mut self) -> ConnId {
        loop {
            let candidate = self.next_conn;
            self.next_conn = candidate.checked_add(1).unwrap_or(FIRST_CONN_ID);
            if Some(ConnId::new(candidate)) != self.conn {
                return ConnId::new(candidate);
            }
        }
    }

    fn forget_connection_state(&mut self) {
        self.tracks.clear();
        self.plan = None;
        self.depa = None;
        self.aligner = TrackAligner::default();
        self.pre_sample.clear();
        self.tracks_dirty = false;
        self.stalled = false;
        self.notices.reset();
        self.keepalive_wake = None;
        self.starved_data_fired = false;
        self.starved_nodata_fired = false;
        self.waiting_reported.clear();
        #[cfg(feature = "rtsp2")]
        self.version.forget_connection();
    }

    fn drop_connection(&mut self, teardown: bool) {
        if let Some(conn) = self.conn.take() {
            if teardown
                && self.client.session_id().is_some()
                && let Ok(bytes) = self
                    .client
                    .teardown(&control_uri(self.plan.as_ref(), &self.uri))
            {
                self.actions.push_back(Action::Send { conn, bytes });
            }
            #[cfg(feature = "rtsp2")]
            if teardown {
                self.teardown_2_0(conn);
            }
            self.actions.push_back(Action::Close { conn });
        }
        self.forget_connection_state();
    }

    fn send(&mut self, req: Req) -> bool {
        let Some(conn) = self.conn else {
            return false;
        };
        #[cfg(feature = "rtsp2")]
        if self.is_2_0() {
            return self.send_2_0(req);
        }
        let built = match req {
            Req::Describe => self.client.describe(&self.uri),
            Req::Setup(index) => {
                let Some(setup) = self.plan.as_ref().and_then(|p| p.setups().get(index)) else {
                    return false;
                };
                let (uri, transport) = (setup.control.clone(), setup.transport.clone());
                let _ = self.client.take_negotiated_transport();
                self.client.setup(&redirect::request_uri(&uri), &transport)
            }
            Req::Play => self
                .client
                .play(&control_uri(self.plan.as_ref(), &self.uri)),
        };
        match built {
            Ok(bytes) => {
                self.actions.push_back(Action::Send { conn, bytes });
                self.phase = Phase::Awaiting(req);
                true
            }
            Err(_) => false,
        }
    }

    fn on_client_event(&mut self, event: ClientEvent, now: Instant, auth: &mut AuthState) {
        match event {
            ClientEvent::AuthRetry { request, .. } => {
                self.stale_replayed = true;
                if let Some(conn) = self.conn {
                    self.actions.push_back(Action::Send {
                        conn,
                        bytes: request.into_bytes(),
                    });
                }
            }
            ClientEvent::ServerRequest { response, .. } => {
                if let Some(conn) = self.conn {
                    self.actions.push_back(Action::Send {
                        conn,
                        bytes: response,
                    });
                }
            }
            ClientEvent::Response {
                method,
                status,
                body,
                ..
            } => self.on_response(&method, status, &body, now, auth),
            ClientEvent::MediaData { channel, data } => self.on_media(channel, &data, now),
            ClientEvent::Damage(damage) => self.events.push_back(Event::Damage(*damage)),
            _ => {}
        }
    }

    fn on_response(
        &mut self,
        method: &Method,
        status: StatusCode,
        body: &[u8],
        now: Instant,
        auth: &mut AuthState,
    ) {
        if self.phase == Phase::Playing {
            self.stale_replayed = false;
            return;
        }
        let Phase::Awaiting(req) = self.phase else {
            return;
        };
        if !req.answers(method) {
            return;
        }
        let code = u16::from(status);
        if crate::redirect::REDIRECT_STATUSES.contains(&code) {
            self.follow_redirect(now, auth);
            return;
        }
        if code == STATUS_UNAUTHORIZED || code == STATUS_PROXY_AUTH_REQUIRED {
            if !self.credentials_in_scope {
                self.fail_connection(now);
                return;
            }
            self.on_unauthorized(code, req, now, auth);
            return;
        }
        if code == STATUS_FORBIDDEN {
            self.events.push_back(Event::Forbidden {
                status: http::StatusCode::FORBIDDEN,
            });
            self.fail_connection(now);
            return;
        }
        if code == STATUS_NOT_FOUND && req == Req::Describe {
            self.events.push_back(Event::Status(Status::NotFound));
            self.fail_connection(now);
            return;
        }
        if !status.is_success() {
            if let Req::Setup(index) = req
                && self.drop_track(index)
            {
                return;
            }
            self.events.push_back(Event::Error {
                kind: ErrorKind::RequestRefused {
                    method: req.phase(),
                    status: status.to_string(),
                },
                fatal: false,
            });
            self.fail_connection(now);
            return;
        }
        self.stale_replayed = false;
        self.note_written(now);
        let proceeded = match req {
            Req::Describe => self.on_describe_ok(body),
            Req::Setup(index) => self.on_setup_ok(index),
            Req::Play => {
                self.on_play_ok(now);
                true
            }
        };
        if !proceeded {
            self.fail_connection(now);
        }
    }

    fn retarget(&mut self, url: Url) {
        let default_port = if url.scheme() == SCHEME_RTSPS {
            RTSPS_DEFAULT_PORT
        } else {
            RTSP_DEFAULT_PORT
        };
        self.tls = url.scheme() == SCHEME_RTSPS;
        self.host = match url.host() {
            Some(Host::Domain(d)) => d.to_string(),
            Some(Host::Ipv4(a)) => a.to_string(),
            Some(Host::Ipv6(a)) => a.to_string(),
            None => String::new(),
        };
        self.port = url.port().unwrap_or(default_port);
        self.uri = url.to_string();
        self.credentials_in_scope = url.scheme() == self.original_url.scheme()
            && url.host() == self.original_url.host()
            && effective_port(&url) == effective_port(&self.original_url);
        self.request_url = url;
    }

    fn follow_redirect(&mut self, now: Instant, auth: &AuthState) {
        let location = self.redirect_location();
        let target = location.as_deref().and_then(|location| {
            redirect::resolve_rtsp(
                &self.request_url,
                location,
                self.redirects,
                self.max_redirects,
            )
        });
        let Some(target) = target else {
            self.fail_connection(now);
            return;
        };
        self.drop_connection(false);
        self.retarget(target);
        self.redirects = self.redirects.saturating_add(1);
        self.start_connect(now, Some(auth));
    }

    fn on_unauthorized(&mut self, code: u16, req: Req, now: Instant, auth: &mut AuthState) {
        let had_credentials = auth.credentials().is_some();
        if let Some(line) = self.challenge_line() {
            self.challenge = Some(line);
        }
        let headers = challenge_headers(self.challenge.iter().map(String::as_str));
        let Ok(status) = http::StatusCode::from_u16(code) else {
            self.fail_connection(now);
            return;
        };
        match auth.handle_unauthorized(status, &headers, had_credentials, self.stale_replayed) {
            AuthDecision::Wait(events) => {
                self.events.extend(events.into_iter().map(Event::from));
                self.phase = Phase::WaitingAuth(req);
            }
            AuthDecision::ReplayStale => {
                self.stale_replayed = true;
                if !self.send(req) {
                    self.fail_connection(now);
                }
            }
            _ => {}
        }
    }

    fn on_describe_ok(&mut self, body: &[u8]) -> bool {
        let content_base = self.content_base();
        let parsed = parse_tracks(
            body,
            &self.request_url,
            content_base.as_deref(),
            self.max_tracks,
            self.limits.max_sdp_bytes,
        );
        let ParsedSdp {
            plan,
            tracks,
            skipped,
            skipped_more,
            unsupported_modes,
        } = match parsed {
            Ok(parsed) => parsed,
            Err(SdpError::Unparsable) => return false,
            Err(SdpError::TooLarge { limit, size }) => {
                self.events.push_back(Event::Error {
                    kind: ErrorKind::SdpTooLarge { limit, size },
                    fatal: true,
                });
                self.close();
                return true;
            }
            Err(SdpError::NothingPlayable {
                skipped,
                skipped_more,
                unsupported_modes,
            }) => {
                self.report_dropped(&skipped, skipped_more, &[]);
                if let Some(first) = unsupported_modes.first() {
                    self.events.push_back(unsupported_mode_event(first, true));
                    self.close();
                    return true;
                }
                let codec = skipped
                    .iter()
                    .find(|m| m.codec_unsupported)
                    .and_then(|m| m.codec.clone());
                let Some(fourcc) = codec else {
                    return false;
                };
                self.events.push_back(Event::Error {
                    kind: ErrorKind::UnsupportedCodec { fourcc },
                    fatal: true,
                });
                self.close();
                return true;
            }
        };
        self.report_dropped(&skipped, skipped_more, &unsupported_modes);
        self.plan = Some(plan);
        self.tracks = tracks;
        self.begin_setups()
    }

    fn begin_setups(&mut self) -> bool {
        #[cfg(feature = "rtsp2")]
        if self.is_2_0() {
            return self.begin_setups_2_0();
        }
        self.send(Req::Setup(0))
    }

    fn content_base(&self) -> Option<String> {
        self.client.content_base().map(str::to_owned)
    }

    fn redirect_location(&self) -> Option<String> {
        #[cfg(feature = "rtsp2")]
        if self.is_2_0() {
            return self.redirect_location_2_0();
        }
        self.client.redirect_location().map(str::to_owned)
    }

    fn challenge_line(&self) -> Option<String> {
        #[cfg(feature = "rtsp2")]
        if self.is_2_0() {
            return self.challenge_line_2_0();
        }
        self.client.last_challenge().map(str::to_owned)
    }

    /// One non-fatal `TrackDropped` for each section skipped and not reported
    /// before, followed by its RTP mode when `modes` (in section order) names
    /// it, and one summary counting the `more` sections skipped without a
    /// report of their own.
    fn report_dropped(&mut self, skipped: &[SkippedMedia], more: usize, modes: &[UnsupportedMode]) {
        let current: BTreeSet<(usize, Option<String>)> = skipped
            .iter()
            .map(|media| (media.media_index, media.codec.clone()))
            .collect();
        for media in skipped {
            if self
                .reported_drops
                .contains(&(media.media_index, media.codec.clone()))
            {
                continue;
            }
            self.events.push_back(Event::Damage(
                broadcast_core::damage::Damage::new(
                    broadcast_core::damage::DamageKind::TrackDropped,
                    broadcast_core::damage::Severity::Degraded,
                    "SDP media section this session cannot play",
                )
                .with_ordinal(u64::from(section_id(media.media_index).value())),
            ));
            self.events.push_back(Event::Error {
                kind: ErrorKind::TrackDropped {
                    track_id: section_id(media.media_index),
                    stream_type: None,
                    fourcc: None,
                },
                fatal: false,
            });
            if let Ok(at) = modes.binary_search_by_key(&media.media_index, |m| m.media_index)
                && let Some(mode) = modes.get(at)
            {
                self.events.push_back(unsupported_mode_event(mode, false));
            }
        }
        self.reported_drops = current;
        if more > 0 && more != self.reported_more_drops {
            self.events.push_back(Event::Damage(
                broadcast_core::damage::Damage::new(
                    broadcast_core::damage::DamageKind::TrackDropped,
                    broadcast_core::damage::Severity::Degraded,
                    "SDP media sections this session cannot play, not reported one by one",
                )
                .with_count(u64::try_from(more).unwrap_or(u64::MAX)),
            ));
        }
        self.reported_more_drops = more;
    }

    /// The server refused media section `index`'s `SETUP`: that track is
    /// dropped (reported, so the player knows which one) and the remaining
    /// sections still set up. `true` when the session continues; `false` when
    /// no track is left, which the caller answers as a refused request and a
    /// reconnect (a transport that was refused once may be accepted on the
    /// next attempt).
    fn drop_track(&mut self, index: usize) -> bool {
        if self.tracks.get(index).is_some_and(|t| t.dropped) {
            return true;
        }
        if !self.mark_dropped(index) {
            return false;
        }
        self.advance_setup(index)
    }

    /// Drops media section `index` and reports it. `true` when a section is left to play.
    fn mark_dropped(&mut self, index: usize) -> bool {
        let position = index.saturating_add(1);
        let Some(track) = self.tracks.get_mut(index) else {
            return false;
        };
        if track.dropped {
            return true;
        }
        track.dropped = true;
        let track_id = TrackId::new(u32::try_from(position).unwrap_or(u32::MAX));
        self.events.push_back(Event::Damage(
            broadcast_core::damage::Damage::new(
                broadcast_core::damage::DamageKind::TrackDropped,
                broadcast_core::damage::Severity::Degraded,
                "RTSP media section",
            )
            .with_ordinal(u64::try_from(position).unwrap_or(u64::MAX)),
        ));
        self.events.push_back(Event::Error {
            kind: ErrorKind::TrackDropped {
                track_id,
                stream_type: None,
                fourcc: None,
            },
            fatal: false,
        });
        self.tracks.iter().any(|t| !t.dropped)
    }

    /// Send the next media section's `SETUP`, or `PLAY` when none is left.
    fn advance_setup(&mut self, index: usize) -> bool {
        let next = self.next_undropped(index.saturating_add(1));
        if next < self.tracks.len() {
            return self.send(Req::Setup(next));
        }
        self.finish_setups()
    }

    /// The next media section at or after `from` that is still expected to set
    /// up, or `self.tracks.len()` when none is.
    fn next_undropped(&self, from: usize) -> usize {
        let mut at = from;
        while at < self.tracks.len() && self.tracks[at].dropped {
            at = at.saturating_add(1);
        }
        at
    }

    fn on_setup_ok(&mut self, index: usize) -> bool {
        #[cfg(feature = "rtsp2")]
        if self.is_2_0() {
            return self.on_setup_ok_2_0(index);
        }
        let Some(negotiated) = self.client.take_negotiated_transport() else {
            return false;
        };
        let Some(plan) = self.plan.as_mut() else {
            return false;
        };
        if plan.accept_setup(index, Some(&negotiated)).is_err() {
            return false;
        }
        let (Some((channel, rtcp_channel)), Some(track)) =
            (plan.channels(index), self.tracks.get_mut(index))
        else {
            return false;
        };
        track.channel = channel;
        track.rtcp_channel = rtcp_channel;
        self.advance_setup(index)
    }

    /// Every section that will set up has: build the demuxer and the aligner
    /// over the tracks that are left and start playing.
    fn finish_setups(&mut self) -> bool {
        self.depa = Some(RtpStreamDepacketiser::new(
            self.tracks
                .iter()
                .filter(|t| !t.dropped)
                .map(|t| RtpStreamTrack::new(t.track_id, t.kind, t.config.clone(), t.clock_rate))
                .collect(),
            self.rtp_limits,
        ));
        self.malformed_rtcp_reported = false;
        self.provisional_reported = false;
        self.aligner = TrackAligner::new(
            &self
                .tracks
                .iter()
                .filter(|t| !t.dropped)
                .map(|t| {
                    (
                        t.track_id,
                        matches!(t.config, CodecConfig::Avc { .. }),
                        t.clock_rate,
                    )
                })
                .collect::<Vec<_>>(),
            self.align_held_samples,
        );
        self.send(Req::Play)
    }

    fn note_rtp_info(&mut self) {
        #[cfg(feature = "rtsp2")]
        if self.is_2_0() {
            return self.note_rtp_info_2_0();
        }
        let entries = self.client.take_rtp_info();
        self.note_rtp_info_entries(&entries);
    }

    fn note_rtp_info_entries(&mut self, entries: &[rtsp_runtime::RtpInfoEntry]) {
        let times: Vec<(TrackId, u32)> = entries
            .iter()
            .filter_map(|entry| {
                let rtptime = entry.rtptime?;
                let uri = redirect::request_url(Url::parse(&entry.uri).ok()?);
                let track = self
                    .tracks
                    .iter()
                    .find(|t| Url::parse(&t.setup_uri).is_ok_and(|u| u == uri))?;
                Some((track.track_id, rtptime))
            })
            .collect();
        self.aligner.note_rtp_info(&times);
    }

    fn on_play_ok(&mut self, now: Instant) {
        self.note_rtp_info();
        self.phase = Phase::Playing;
        self.redirects = 0;
        self.tracks_dirty = true;
        self.last_byte_at = now;
        self.last_sample_at = now;
        self.announce_discontinuity();
        self.announce_tracks();
    }

    fn route(&self, channel: u8) -> Option<(TrackId, bool)> {
        self.tracks.iter().filter(|t| !t.dropped).find_map(|t| {
            if t.channel == channel {
                Some((t.track_id, false))
            } else if t.rtcp_channel == channel {
                Some((t.track_id, true))
            } else {
                None
            }
        })
    }

    fn on_media(&mut self, channel: u8, data: &[u8], now: Instant) {
        if self.phase != Phase::Playing {
            return;
        }
        let Some((track, is_rtcp)) = self.route(channel) else {
            return;
        };
        let Some(depa) = self.depa.as_mut() else {
            return;
        };
        if is_rtcp {
            self.rtcp_frames = self.rtcp_frames.saturating_add(1);
            if !depa.push_rtcp(track, data) && !self.malformed_rtcp_reported {
                // One report per connection: a peer sending nonsense on its
                // control channel says nothing new after the first datagram.
                self.malformed_rtcp_reported = true;
                self.events.push_back(Event::Damage(
                    broadcast_core::damage::Damage::new(
                        broadcast_core::damage::DamageKind::MetadataSkipped,
                        broadcast_core::damage::Severity::Informational,
                        "RTSP RTCP packet",
                    )
                    .with_track(track),
                ));
            }
            self.aligner.note_rtcp();
            return;
        }
        self.media_bytes = self.media_bytes.saturating_add(data.len());
        self.last_byte_at = now;
        if self.stalled {
            self.stalled = false;
            self.notices.reset();
            self.starved_nodata_fired = false;
            self.events.push_back(Event::Status(Status::Live));
        }
        let samples = match depa.push(track, data) {
            Ok(samples) => samples,
            Err(_) => {
                self.malformed_frames = self.malformed_frames.saturating_add(1);
                Vec::new()
            }
        };
        while let Some(event) = depa.poll_loss_event() {
            if matches!(
                event,
                RtpLossEvent::SequenceGap { .. }
                    | RtpLossEvent::DamagedAccessUnit { .. }
                    | RtpLossEvent::DroppedAccessUnit { .. }
            ) {
                self.loss_events = self.loss_events.saturating_add(1);
            }
            if let Some(damage) = loss_damage(depa, event) {
                self.events.push_back(Event::Damage(damage));
            }
        }
        let produced = !samples.is_empty();
        for sample in samples {
            if !self.try_complete_video_config(track, &sample) {
                if self.waiting_reported.insert(track) {
                    self.events.push_back(Event::Damage(
                        broadcast_core::damage::Damage::new(
                            broadcast_core::damage::DamageKind::MediaUnitDropped,
                            broadcast_core::damage::Severity::Degraded,
                            "video access units dropped until the parameter sets a decoder needs arrive",
                        )
                        .with_ordinal(u64::from(track.value())),
                    ));
                }
                continue;
            }
            self.maybe_update_avc_dims(track, &sample);
            self.align_and_emit(track, sample, now);
        }
        if !produced
            && !self.starved_data_fired
            && now.saturating_duration_since(self.last_sample_at) >= self.cfg.stall_notice
        {
            self.events.push_back(Event::Starved(StarveKind::Data));
            self.starved_data_fired = true;
        }
    }

    fn maybe_update_avc_dims(&mut self, track: TrackId, sample: &Sample) {
        let Some(track_init) = self.tracks.iter_mut().find(|t| t.track_id == track) else {
            return;
        };
        let is_unknown = matches!(
            &track_init.config,
            CodecConfig::Avc { width, height, .. } if *width == 0 && *height == 0
        );
        if !is_unknown {
            return;
        }
        if let Some((w, h)) = transmux::avc_access_unit_dimensions(&sample.data) {
            if let CodecConfig::Avc { width, height, .. } = &mut track_init.config {
                *width = w;
                *height = h;
            }
            let config = track_init.config.clone();
            if let Some(depa) = &mut self.depa {
                depa.set_track_config(track, config);
            }
            self.tracks_dirty = true;
        }
    }

    fn try_complete_video_config(&mut self, track: TrackId, sample: &Sample) -> bool {
        let Some(track_init) = self.tracks.iter_mut().find(|t| t.track_id == track) else {
            return true;
        };
        if transmux::video_config_is_complete(&track_init.config) {
            return true;
        }
        if !transmux::complete_avc_config(&mut track_init.config, sample)
            || !transmux::complete_hevc_config(&mut track_init.config, sample)
        {
            return false;
        }
        let config = track_init.config.clone();
        if let Some(depa) = &mut self.depa {
            depa.set_track_config(track, config);
        }
        self.tracks_dirty = true;
        true
    }

    fn announce_discontinuity(&mut self) {
        if self.discontinuity_pending && !self.seen_first_sample {
            self.discontinuity_pending = false;
            self.events.push_back(Event::Discontinuity);
        }
    }

    fn announce_tracks(&mut self) {
        if self.tracks_dirty {
            let mut specs = self
                .depa
                .as_ref()
                .map(RtpStreamDepacketiser::track_specs)
                .unwrap_or_default();
            // Hardware decoders reject an empty avcC or hvcC.
            specs.retain(|spec| transmux::video_config_is_complete(&spec.config));
            if !specs.is_empty() {
                self.events.push_back(Event::Tracks(specs));
            }
            self.tracks_dirty = false;
        }
    }

    fn align_and_emit(&mut self, track: TrackId, sample: Sample, now: Instant) {
        self.announce_discontinuity();
        self.announce_tracks();
        let Some(depa) = self.depa.as_ref() else {
            self.emit_sample(track, sample, now);
            return;
        };
        let placed = self.aligner.push(depa, track, sample);
        self.emit_aligned(placed, now);
    }

    fn emit_aligned(&mut self, placed: Vec<AlignOut>, now: Instant) {
        for out in placed {
            match out {
                AlignOut::Sample(track, sample) => self.emit_sample(track, sample, now),
                AlignOut::Discontinuity => self.pre_sample.push(Event::Discontinuity),
                AlignOut::State(state) => {
                    // Provisional placement is arrival-time placement: the
                    // tracks are lined up by when their first samples showed
                    // up, not by the senders' own clocks.
                    if state == transmux::AvSync::Provisional && !self.provisional_reported {
                        self.provisional_reported = true;
                        self.events
                            .push_back(Event::Damage(broadcast_core::damage::Damage::new(
                                broadcast_core::damage::DamageKind::TimelineRepaired,
                                broadcast_core::damage::Severity::Informational,
                                "RTSP A/V alignment",
                            )));
                    }
                    self.pre_sample.push(Event::AvSync(state));
                }
                _ => {}
            }
        }
    }

    fn emit_sample(&mut self, track: TrackId, sample: Sample, now: Instant) {
        self.announce_discontinuity();
        self.announce_tracks();
        if !self.seen_first_sample {
            self.events.push_back(Event::Status(Status::Live));
            self.seen_first_sample = true;
            self.attempt = 0;
        }
        self.last_sample_at = now;
        self.starved_data_fired = false;
        self.starved_nodata_fired = false;
        self.notices.reset();
        self.events.extend(self.pre_sample.drain(..));
        self.events.push_back(Event::Sample {
            track,
            sample,
            join: None,
        });
    }

    fn flush_depacketiser(&mut self, now: Instant) {
        if self.phase != Phase::Playing {
            return;
        }
        let Some(depa) = self.depa.as_mut() else {
            return;
        };
        let ids: Vec<TrackId> = depa.track_specs().iter().map(|s| s.track_id).collect();
        let mut flushed = Vec::new();
        for id in ids {
            if let Ok(samples) = depa.flush(id) {
                flushed.extend(samples.into_iter().map(|sample| (id, sample)));
            }
        }
        for (id, sample) in flushed {
            self.align_and_emit(id, sample, now);
        }
        let Some(depa) = self.depa.as_ref() else {
            return;
        };
        let placed = self.aligner.flush(depa);
        self.emit_aligned(placed, now);
    }

    fn run_timers(&mut self, now: Instant) {
        #[cfg(feature = "rtsp2")]
        if self.probe_deadline(now) {
            return;
        }
        match self.phase {
            Phase::Awaiting(_) | Phase::Playing => {}
            _ => return,
        }
        if !self.read_paused {
            if self.seen_first_sample {
                if self.check_stall(now) {
                    return;
                }
            } else if now.saturating_duration_since(self.connected_at) >= self.cfg.start_timeout {
                self.fail_connection(now);
                return;
            }
        }
        self.send_keepalive_if_due(now);
    }

    fn check_stall(&mut self, now: Instant) -> bool {
        let idle = now.saturating_duration_since(self.last_byte_at);
        if idle < self.cfg.stall_notice {
            return false;
        }
        if !self.starved_nodata_fired {
            self.events.push_back(Event::Starved(StarveKind::NoData));
            self.starved_nodata_fired = true;
        }
        for at in self.notices.due(now, self.cfg.max_stall_notices_per_poll) {
            self.push_stalled(at.saturating_duration_since(self.last_byte_at));
        }
        self.notices.rearm_ahead(now);
        if idle >= self.cfg.stall_reconnect {
            self.flush_depacketiser(now);
            self.drop_connection(true);
            self.backoff_after_played(now);
            return true;
        }
        false
    }

    fn push_stalled(&mut self, stalled: Duration) {
        self.events
            .push_back(Event::Status(Status::Stalled { stalled }));
        self.stalled = true;
    }

    fn send_keepalive_if_due(&mut self, now: Instant) {
        #[cfg(feature = "rtsp2")]
        if self.is_2_0() {
            return self.keep_alive_2_0(now);
        }
        if self.phase != Phase::Playing {
            return;
        }
        if self.keepalive_wake.is_some_and(|wake| now < wake) {
            return;
        }
        // The engine holds the activity instant as a `Instant`; answer it at the end of that
        // same reading so it cannot see the request as older than the clock it was due on.
        match self.client.on_deadline(now) {
            Ok(Some(bytes)) => {
                if let Some(conn) = self.conn {
                    self.actions.push_back(Action::Send { conn, bytes });
                }
            }
            Ok(None) => return,
            Err(_) => {
                self.drop_connection(true);
                self.backoff_after_played(now);
                return;
            }
        }
        self.arm_keepalive_wake(now);
    }

    /// Re-reads the engine's keepalive deadline after a request exchange. The
    /// engine re-arms on the request it builds, so the new deadline is always
    /// ahead of `now`; `max(now + 1)` keeps a coarse clock from waking in a
    /// loop. A `now` at the end of the clock has no next instant, so the wake
    /// never fires (`checked_add`), never a saturated one due forever.
    fn arm_keepalive_wake(&mut self, now: Instant) {
        let next = now.checked_add(Duration::from_nanos(1));
        #[cfg(feature = "rtsp2")]
        let engine_deadline = if self.is_2_0() {
            self.deadline_2_0()
        } else {
            self.client.next_deadline()
        };
        #[cfg(not(feature = "rtsp2"))]
        let engine_deadline = self.client.next_deadline();
        self.keepalive_wake = engine_deadline.map(|due| next.map_or(due, |next| due.max(next)));
    }

    fn note_written(&mut self, now: Instant) {
        #[cfg(feature = "rtsp2")]
        if self.is_2_0() {
            return self.arm_keepalive_wake(now);
        }
        self.client.mark_activity(now);
        self.arm_keepalive_wake(now);
    }

    fn fail_connection(&mut self, now: Instant) {
        self.drop_connection(true);
        self.fail_before_playing(now);
    }

    fn connection_lost(&mut self, now: Instant) {
        self.flush_depacketiser(now);
        self.drop_connection(false);
        self.after_connection_end(now);
    }

    fn after_connection_end(&mut self, now: Instant) {
        if self.seen_first_sample {
            self.backoff_after_played(now);
        } else {
            self.fail_before_playing(now);
        }
    }

    fn fail_before_playing(&mut self, now: Instant) {
        #[cfg(feature = "rtsp2")]
        {
            self.forget_server();
            if self.redirect_ends_pull() {
                return;
            }
        }
        self.attempt = self.attempt.saturating_add(1);
        if self
            .cfg
            .max_reconnect_attempts
            .exhausted(self.attempt.saturating_sub(1))
        {
            self.phase = Phase::Closed;
            self.events.push_back(Event::Error {
                kind: crate::ErrorKind::ReconnectAttemptsExhausted {
                    attempts: self.attempt,
                },
                fatal: true,
            });
            return;
        }
        let wait = self.retry.on_disconnected(now);
        self.events.push_back(Event::Status(Status::Reconnecting {
            attempt: self.retry.attempts(),
        }));
        self.phase = Phase::Backoff(now.checked_add(wait));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rtsp_source(url: &Url) -> RtspSource {
        RtspSource::new(
            url,
            &crate::test_support::ts_http_config(),
            0,
            Instant::ZERO,
            core::num::NonZeroUsize::MAX,
            crate::test_support::DEFAULT_RTSP_LIMITS,
            crate::test_support::DEFAULT_MAX_SDP_TRACKS,
            #[cfg(feature = "rtsp2")]
            crate::rtsp_version::RtspVersionPolicy::Rtsp1Only,
        )
        .unwrap_or_else(|_| panic!("the default schedule is accepted"))
    }

    /// A reconnect timer that would land past the end of the clock is no timer
    /// at all: the source reports no deadline and never reconnects early on a
    /// saturated instant, instead of reading the end of the clock as "due now".
    #[test]
    fn a_reconnect_that_does_not_fit_the_clock_never_fires() {
        let url = Url::parse("rtsp://cam.test/live/").unwrap();
        let mut source = rtsp_source(&url);
        source.take_actions();
        source.on_connected(ConnId::new(1), Instant::from_micros(u64::MAX));
        source.take_actions();
        source.seen_first_sample = true;
        source.after_connection_end(Instant::from_micros(u64::MAX));

        assert_eq!(source.phase, Phase::Backoff(None));
        assert_eq!(source.next_deadline(), None);
        source.reconnect_if_due(
            Instant::from_micros(u64::MAX),
            &AuthState::new(
                url.clone(),
                Vec::new(),
                crate::test_support::DEFAULT_AUTH_LIMITS,
            ),
        );
        assert_eq!(source.phase, Phase::Backoff(None));
    }

    #[test]
    fn many_skipped_sections_are_reported_by_a_summary_past_the_track_limit() {
        const SECTIONS: usize = 60_000;
        const SECTION: &str =
            "m=video 0 RTP/AVP 96\r\na=rtpmap:96 H265/90000\r\na=fmtp:96 tx-mode=MSST\r\n";
        let mut sdp = String::from("v=0\r\no=- 0 0 IN IP4 127.0.0.1\r\ns=-\r\nt=0 0\r\n");
        for _ in 0..SECTIONS {
            sdp.push_str(SECTION);
        }
        let url = Url::parse("rtsp://cam.test/live/").unwrap();
        let limit = crate::test_support::DEFAULT_MAX_SDP_TRACKS;
        let Err(SdpError::NothingPlayable {
            skipped,
            skipped_more,
            unsupported_modes,
        }) = parse_tracks(sdp.as_bytes(), &url, None, limit, sdp.len())
        else {
            panic!("nothing is playable");
        };
        assert_eq!(skipped.len(), limit);
        assert_eq!(skipped_more, SECTIONS - limit);
        assert_eq!(unsupported_modes.len(), limit);

        let mut source = rtsp_source(&url);
        source.events.clear();
        source.report_dropped(&skipped, skipped_more, &unsupported_modes);
        let events = source.events.len();
        assert_eq!(events, limit * 3 + 1);
        let summary = source
            .events
            .iter()
            .filter_map(|event| match event {
                Event::Damage(damage) => damage.location().count(),
                _ => None,
            })
            .collect::<Vec<_>>();
        assert_eq!(summary, [(SECTIONS - limit) as u64]);
    }

    #[test]
    fn an_sdp_over_the_limit_ends_the_attempt_with_a_permanent_error_naming_it() {
        let url = Url::parse("rtsp://cam.test/live/").unwrap();
        let mut source = rtsp_source(&url);
        source.events.clear();
        let limit = source.limits.max_sdp_bytes;
        let body = vec![b'x'; limit + 1];
        assert!(source.on_describe_ok(&body));
        let errors: Vec<_> = source
            .events
            .iter()
            .filter_map(|event| match event {
                Event::Error { kind, fatal } => Some((kind.clone(), *fatal)),
                _ => None,
            })
            .collect();
        assert_eq!(
            errors,
            [(
                ErrorKind::SdpTooLarge {
                    limit,
                    size: limit + 1
                },
                true
            )]
        );
        assert!(errors[0].0.is_permanent());
    }

    #[test]
    fn reconnect_never_reuses_the_live_connection_id() {
        let url = Url::parse("rtsp://cam.test/live/").unwrap();
        let mut source = rtsp_source(&url);
        source.take_actions();
        source.next_conn = u32::MAX;
        source.conn = Some(ConnId::new(u32::MAX));
        source.start_connect(Instant::ZERO, None);
        assert_ne!(source.conn, Some(ConnId::new(u32::MAX)));
        assert!(source.conn.is_some());
    }

    #[test]
    fn connection_ids_wrap_to_one_and_skip_zero() {
        let url = Url::parse("rtsp://cam.test/live/").unwrap();
        let mut source = rtsp_source(&url);
        source.conn = None;
        source.next_conn = u32::MAX;
        source.start_connect(Instant::ZERO, None);
        assert_eq!(source.conn, Some(ConnId::new(u32::MAX)));
        source.conn = None;
        source.start_connect(Instant::ZERO, None);
        assert_eq!(source.conn, Some(ConnId::new(1)));
    }

    fn placeholder_avc() -> CodecConfig {
        let text = "v=0\r\no=- 0 0 IN IP4 127.0.0.1\r\ns=-\r\nt=0 0\r\n\
                    m=video 0 RTP/AVP 96\r\na=rtpmap:96 H264/90000\r\n";
        let session = rtsp_runtime::sdp::SdpDescription::parse(text).expect("sdp");
        transmux::sdp_track(&session.medias[0])
            .expect("a placeholder track")
            .config
    }

    fn track_init() -> TrackInit {
        TrackInit {
            track_id: TrackId::new(1),
            kind: transmux::rtp::RtpMediaKind::H264,
            config: placeholder_avc(),
            clock_rate: broadcast_core::timescale::Timescale::try_new(90_000).expect("timescale"),
            setup_uri: "rtsp://cam.test/live/trackID=1".to_string(),
            channel: 0,
            rtcp_channel: 1,
            dropped: false,
        }
    }

    #[test]
    fn on_connected_ignores_another_connection_and_a_later_phase() {
        let url = Url::parse("rtsp://cam.test/live/").unwrap();
        let mut source = rtsp_source(&url);
        source.take_actions();
        let conn = source.conn.expect("a connecting socket");
        source.on_connected(ConnId::new(conn.0 + 1), Instant::ZERO);
        assert!(
            source.take_actions().is_empty(),
            "another connection's event must not start a handshake"
        );
        source.on_connected(conn, Instant::ZERO);
        assert!(
            !source.take_actions().is_empty(),
            "the connecting socket sends DESCRIBE"
        );
        source.on_connected(conn, Instant::ZERO);
        assert!(
            source.take_actions().is_empty(),
            "an established connection ignores a repeat on_connected"
        );
    }

    #[test]
    fn forget_connection_state_clears_tracks_and_timers() {
        let url = Url::parse("rtsp://cam.test/live/").unwrap();
        let mut source = rtsp_source(&url);
        source.take_actions();
        source.tracks.push(track_init());
        source.tracks_dirty = true;
        source.stalled = true;
        let _ = source.notices.due(Instant::ZERO, 1);
        source.keepalive_wake = Some(Instant::ZERO);
        source.starved_data_fired = true;
        source.starved_nodata_fired = true;
        source.pre_sample.push(Event::Discontinuity);
        source.forget_connection_state();
        assert!(source.tracks.is_empty());
        assert!(source.plan.is_none());
        assert!(!source.tracks_dirty);
        assert!(!source.stalled);
        assert!(!source.notices.armed());
        assert_eq!(source.keepalive_wake, None);
        assert!(!source.starved_data_fired);
        assert!(!source.starved_nodata_fired);
        assert!(source.pre_sample.is_empty());
    }

    #[test]
    fn the_engines_auth_retry_cap_is_the_configs_and_its_exhaustion_is_final() {
        let url = Url::parse("rtsp://cam.test/live/").unwrap();
        let mut limits = crate::test_support::DEFAULT_RTSP_LIMITS;
        limits.max_auth_retries = 1;
        let mut source = RtspSource::new(
            &url,
            &crate::test_support::ts_http_config(),
            0,
            Instant::ZERO,
            core::num::NonZeroUsize::MAX,
            limits,
            crate::test_support::DEFAULT_MAX_SDP_TRACKS,
            #[cfg(feature = "rtsp2")]
            crate::rtsp_version::RtspVersionPolicy::Rtsp1Only,
        )
        .unwrap_or_else(|_| panic!("the limits are accepted"));
        source.conn = Some(ConnId::new(1));
        source
            .client
            .set_credentials(broadcast_auth::Credentials::new("admin", "s3cret"));
        let uri = source.uri.clone();
        source.client.describe(&uri).expect("DESCRIBE");
        source.phase = Phase::Awaiting(Req::Describe);
        source.take_actions();
        let mut auth = AuthState::new(
            url.clone(),
            Vec::new(),
            crate::test_support::DEFAULT_AUTH_LIMITS,
        );
        auth.set_credentials(broadcast_auth::Credentials::new("admin", "s3cret"));
        let stale = |cseq: u32| {
            format!(
                "RTSP/1.0 401 Unauthorized\r\nCSeq: {cseq}\r\nWWW-Authenticate: Digest realm=\"cam\", nonce=\"n{cseq}\", qop=\"auth\", stale=true\r\n\r\n"
            )
        };
        let events = source.client.handle_data(stale(1).as_bytes()).events;
        assert!(
            matches!(events.as_slice(), [ClientEvent::AuthRetry { cseq: 2, .. }]),
            "{events:?}"
        );
        for event in events {
            source.on_client_event(event, Instant::ZERO, &mut auth);
        }
        assert_eq!(
            source.take_actions().len(),
            1,
            "the one configured replay is written"
        );
        let events = source.client.handle_data(stale(2).as_bytes()).events;
        assert!(
            matches!(events.as_slice(), [ClientEvent::Response { .. }]),
            "the engine's cap is spent: {events:?}"
        );
        for event in events {
            source.on_client_event(event, Instant::ZERO, &mut auth);
        }
        assert!(
            source.take_actions().is_empty(),
            "a spent lineage is not replayed again by the auth state"
        );
        assert!(source.take_events().iter().any(|e| matches!(
            e,
            Event::AuthRejected { status } if *status == http::StatusCode::UNAUTHORIZED
        )));
    }

    #[test]
    fn a_ping_of_the_camera_is_answered() {
        let url = Url::parse("rtsp://cam.test/live/").unwrap();
        let mut source = rtsp_source(&url);
        source.conn = Some(ConnId::new(1));
        source.phase = Phase::Playing;
        source.take_actions();
        let mut auth = AuthState::new(
            url.clone(),
            Vec::new(),
            crate::test_support::DEFAULT_AUTH_LIMITS,
        );
        let ping = b"GET_PARAMETER rtsp://cam.test/live/ RTSP/1.0\r\nCSeq: 5\r\n\r\n";
        for event in source.client.handle_data(ping).events {
            source.on_client_event(event, Instant::ZERO, &mut auth);
        }
        let actions = Vec::from(source.take_actions());
        let [Action::Send { bytes, .. }] = actions.as_slice() else {
            panic!("expected one answer, got {actions:?}");
        };
        assert!(bytes.starts_with(b"RTSP/1.0 200 OK\r\n"));
    }

    #[test]
    fn a_stale_rechallenge_is_replayed_once() {
        let url = Url::parse("rtsp://cam.test/live/").unwrap();
        let mut source = rtsp_source(&url);
        source.conn = Some(ConnId::new(1));
        source.phase = Phase::Awaiting(Req::Describe);
        source.challenge =
            Some("Digest realm=\"cam\", nonce=\"n1\", qop=\"auth\", stale=true".to_string());
        source.take_actions();
        let mut auth = AuthState::new(
            url.clone(),
            Vec::new(),
            crate::test_support::DEFAULT_AUTH_LIMITS,
        );
        auth.set_credentials(broadcast_auth::Credentials::new("admin", "s3cret"));
        source.on_unauthorized(
            STATUS_PROXY_AUTH_REQUIRED,
            Req::Describe,
            Instant::ZERO,
            &mut auth,
        );
        assert!(source.stale_replayed);
        assert_eq!(
            source.take_actions().len(),
            1,
            "the stale challenge replays the request once"
        );
        source.on_unauthorized(
            STATUS_PROXY_AUTH_REQUIRED,
            Req::Describe,
            Instant::ZERO,
            &mut auth,
        );
        assert!(
            source.take_actions().is_empty(),
            "a second stale challenge is not replayed"
        );
    }

    #[test]
    fn a_401_with_credentials_does_not_replay() {
        let url = Url::parse("rtsp://cam.test/live/").unwrap();
        let mut source = rtsp_source(&url);
        source.conn = Some(ConnId::new(1));
        source.phase = Phase::Awaiting(Req::Describe);
        source.challenge = Some("Digest realm=\"cam\", nonce=\"n1\", qop=\"auth\"".to_string());
        source.take_actions();
        let mut auth = AuthState::new(
            url.clone(),
            Vec::new(),
            crate::test_support::DEFAULT_AUTH_LIMITS,
        );
        auth.set_credentials(broadcast_auth::Credentials::new("admin", "s3cret"));
        source.on_unauthorized(STATUS_UNAUTHORIZED, Req::Describe, Instant::ZERO, &mut auth);
        assert!(
            source.take_actions().is_empty(),
            "credentials the server already rejected are not replayed"
        );
        assert!(!source.stale_replayed);
        assert!(source.take_events().iter().any(|e| matches!(
            e,
            Event::AuthRejected { status } if *status == http::StatusCode::UNAUTHORIZED
        )));
    }

    #[test]
    fn a_stall_notice_burst_is_capped_and_rearmed_ahead() {
        const CAP: u32 = 3;
        let url = Url::parse("rtsp://cam.test/live/").unwrap();
        let mut source = rtsp_source(&url);
        source.take_actions();
        source.seen_first_sample = true;
        source.starved_nodata_fired = true;
        source.last_byte_at = Instant::ZERO;
        source.cfg.stall_notice = Duration::from_secs(5);
        source.cfg.stall_reconnect = Duration::from_secs(1_000_000);
        source.cfg.max_stall_notices_per_poll = CAP;
        source.check_stall(Instant::from_micros(5_000_000));
        let _ = source.take_events();
        let now = Instant::from_micros(100_000_000);
        source.check_stall(now);
        let notices = source
            .take_events()
            .iter()
            .filter(|e| matches!(e, Event::Status(Status::Stalled { .. })))
            .count();
        assert_eq!(
            notices,
            usize::try_from(CAP).unwrap(),
            "one poll emits exactly the caller's cap"
        );
        assert!(
            source.notices.next().is_some_and(|next| next > now),
            "the next notice is ahead of this instant"
        );
    }

    #[test]
    fn stall_notices_back_off_as_they_do_for_ts_over_http() {
        let url = Url::parse("rtsp://cam.test/live/").unwrap();
        let mut source = rtsp_source(&url);
        source.take_actions();
        source.seen_first_sample = true;
        source.starved_nodata_fired = true;
        source.last_byte_at = Instant::ZERO;
        source.cfg.stall_notice = Duration::from_secs(5);
        source.cfg.stall_reconnect = Duration::from_secs(1_000_000);
        let mut reported = Vec::new();
        for second in 5..=14u64 {
            source.check_stall(Instant::from_micros(second * 1_000_000));
            let count = source
                .take_events()
                .iter()
                .filter(|e| matches!(e, Event::Status(Status::Stalled { .. })))
                .count();
            if count > 0 {
                reported.push(second);
            }
        }
        assert_eq!(reported, vec![5, 6, 8, 12]);
    }

    #[test]
    fn avc_config_needs_both_parameter_sets_before_it_is_used() {
        let url = Url::parse("rtsp://cam.test/live/").unwrap();
        let mut source = rtsp_source(&url);
        source.take_actions();
        source.tracks.push(track_init());
        let data = test_fixtures::read("ts/h264-aac.ts");
        let media = test_harness::collect::media_from_ts(&data[..]).expect("demux the fixture");
        let sps = media
            .tracks
            .iter()
            .find_map(|t| match &t.spec.config {
                CodecConfig::Avc { config, .. } => config.config.sps.first().cloned(),
                _ => None,
            })
            .expect("an SPS in the fixture");
        let nal = &sps.get();
        let mut au = Vec::new();
        au.extend_from_slice(&u32::try_from(nal.len()).unwrap().to_be_bytes());
        au.extend_from_slice(nal);
        let sample = Sample::timed(au, 0, 0, None);
        assert!(
            !source.try_complete_video_config(TrackId::new(1), &sample),
            "an SPS without a PPS is not a usable config"
        );
        match &source.tracks[0].config {
            CodecConfig::Avc { config, .. } => assert!(
                config.config.sps.is_empty(),
                "the placeholder must not take the SPS alone"
            ),
            _ => panic!("an AVC track"),
        }
    }

    fn feeding_source(url: &Url) -> RtspSource {
        let mut source = rtsp_source(url);
        source.take_actions();
        source.phase = Phase::Playing;
        source.tracks.push(track_init());
        source.depa = Some(RtpStreamDepacketiser::new(
            vec![RtpStreamTrack::new(
                TrackId::new(1),
                transmux::rtp::RtpMediaKind::H264,
                placeholder_avc(),
                broadcast_core::timescale::Timescale::try_new(90_000).expect("timescale"),
            )],
            test_harness::collect::rtp_limits(),
        ));
        source.cfg.stall_notice = Duration::from_secs(5);
        source.cfg.stall_reconnect = Duration::from_secs(1_000_000);
        source
    }

    fn starved_data(source: &mut RtspSource) -> usize {
        source
            .take_events()
            .iter()
            .filter(|e| matches!(e, Event::Starved(StarveKind::Data)))
            .count()
    }

    #[test]
    fn bytes_without_a_sample_starve_once_after_the_notice() {
        let url = Url::parse("rtsp://cam.test/live/").unwrap();
        let mut source = feeding_source(&url);
        source.on_media(0, &[0xFF], Instant::from_micros(4_000_000));
        assert_eq!(starved_data(&mut source), 0, "not due before the notice");
        source.on_media(0, &[0xFF], Instant::from_micros(6_000_000));
        assert_eq!(starved_data(&mut source), 1, "one notice at the deadline");
        assert!(source.starved_data_fired);
        source.on_media(0, &[0xFF], Instant::from_micros(7_000_000));
        assert_eq!(starved_data(&mut source), 0, "not repeated while starved");
    }

    #[test]
    fn an_avc_track_without_an_sps_is_not_announced() {
        let url = Url::parse("rtsp://cam.test/live/").unwrap();
        let mut source = rtsp_source(&url);
        source.take_actions();
        source.take_events();
        source.depa = Some(RtpStreamDepacketiser::new(
            vec![RtpStreamTrack::new(
                TrackId::new(1),
                transmux::rtp::RtpMediaKind::H264,
                placeholder_avc(),
                broadcast_core::timescale::Timescale::try_new(90_000).expect("timescale"),
            )],
            test_harness::collect::rtp_limits(),
        ));
        source.tracks_dirty = true;
        source.announce_tracks();
        assert!(
            source.take_events().is_empty(),
            "a hardware decoder cannot use an empty avcC"
        );
    }
}
