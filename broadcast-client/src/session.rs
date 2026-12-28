//! Public [`Session`] implementation.

use alloc::collections::{BTreeSet, VecDeque};
use alloc::string::String;
use alloc::vec::Vec;
use std::collections::{HashMap, HashSet};

use http::{HeaderMap, StatusCode};
use url::Url;

use crate::ClientIdentityScope;
use crate::ConnId;
use crate::error::{Error, TransportError};
use crate::events::{Action, Config, ErrorKind, Event, SourceKind, Status};
use crate::headers;
use crate::playout::{Playout, Source};
use crate::queue::EventQueue;
use crate::read_ahead::{Pull, ReadAheadTracker};
use crate::redirect;
use crate::source::adaptive::Adaptive;
use crate::source::dash::DashSource;
use crate::source::datagram::Datagram;
use crate::source::fetch::conn::ConnAlloc;
use crate::source::fetch::inflight::{STATUS_PROXY_AUTH_REQUIRED, STATUS_UNAUTHORIZED};
use crate::source::hls_session::HlsSession;
use crate::source::rtmp::{RtmpSource, SCHEME_RTMP, SCHEME_RTMPS};
use crate::source::rtsp::RtspSource;
use crate::source::smooth::SmoothSource;
use crate::source::srt::Notice;
use crate::source::ts_http::TsHttpSource;
use crate::source::ts_http_hold::{HoldLimits, StreamKind};
use broadcast_auth::AuthState;
use broadcast_core::ids::TrackId;
use broadcast_net::mono_utc::MonoUtc;
use buffering_runtime::Hint;
use rtmp_runtime::target::RTMPS_DEFAULT_PORT;
use transmux::JumpDetector;
use transmux::{JoinDecision, Sample, TrackSpec};

use crate::tshttp::Action as TsAction;
use broadcast_common::clock33::Clock27;
use broadcast_core::stage::Instant;
use broadcast_core::timescale::Timescale;
use core::time::Duration;

const SCHEME_HTTP: &str = "http";
const SCHEME_HTTPS: &str = "https";
const SCHEME_RTSP: &str = "rtsp";
const SCHEME_RTSPS: &str = "rtsps";
const SCHEME_UDP: &str = "udp";
const SCHEME_RTP: &str = "rtp";
const SCHEME_SRT: &str = "srt";
const RTSPS_DEFAULT_PORT: u16 = 322;
const HTTPS_DEFAULT_PORT: u16 = 443;
const FIRST_CONN_ID: u32 = 1;
const STATUS_TOO_MANY_REQUESTS: StatusCode = StatusCode::TOO_MANY_REQUESTS;
const STATUS_SERVICE_UNAVAILABLE: StatusCode = StatusCode::SERVICE_UNAVAILABLE;

#[derive(Debug, Clone, Copy, Default)]
struct ConnAuth {
    authed: bool,
    stale_replayed: bool,
    replays: u32,
}

fn replay_allowed(
    lineage: ConnAuth,
    replay_is_authenticated: bool,
    max_unauthenticated_replays: u32,
) -> bool {
    replay_is_authenticated || lineage.replays < max_unauthenticated_replays
}

/// Where the read-ahead gate lands for this session's source.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ReadGate {
    /// Nothing to hold: a source that is not paced (RTMP, UDP, RTP, SRT) or a
    /// connection not open yet.
    Idle,
    /// Hold the next segment or fragment fetch of a segment-pull source (HLS,
    /// DASH, Smooth); the playback position is known here, the scheduling is
    /// not.
    Fetch,
    /// Ask the host to stop reading this connection's socket (TS-over-HTTP,
    /// RTSP over interleaved TCP).
    Conn(ConnId),
}

/// The source a session plays, one of them.
enum Src {
    /// TS over HTTP.
    TsHttp(TsHttpSource),
    /// A UDP, RTP or SRT socket, with the TS source it feeds.
    Datagram {
        datagram: Box<Datagram>,
        ts: TsHttpSource,
    },
    /// HLS, DASH or Smooth.
    Adaptive(Adaptive),
    /// RTSP over TCP.
    Rtsp(Box<RtspSource>),
    /// RTMP play.
    Rtmp(Box<RtmpSource>),
}

/// The kind of source a URL and a [`SourceKind`] name.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    TsHttp,
    Datagram,
    Hls,
    Dash,
    Smooth,
    Rtsp,
    Rtmp,
}

impl Kind {
    fn is_adaptive(self) -> bool {
        matches!(self, Self::Hls | Self::Dash | Self::Smooth)
    }
}

fn source_kind(url: &Url, kind: SourceKind) -> Result<Kind, Error> {
    let scheme = url.scheme();
    let by_url = match scheme {
        SCHEME_RTSP | SCHEME_RTSPS => Some(Kind::Rtsp),
        SCHEME_RTMP | SCHEME_RTMPS => Some(Kind::Rtmp),
        SCHEME_UDP | SCHEME_RTP | SCHEME_SRT => Some(Kind::Datagram),
        SCHEME_HTTP | SCHEME_HTTPS => Some(if has_playlist_extension(url) {
            Kind::Hls
        } else if has_mpd_extension(url) {
            Kind::Dash
        } else if is_smooth_manifest(url) {
            Kind::Smooth
        } else {
            Kind::TsHttp
        }),
        _ => None,
    };
    let allowed = match (by_url, kind) {
        (None, _) => false,
        (Some(_), SourceKind::Auto) => true,
        (Some(Kind::Rtsp), SourceKind::Rtsp) => true,
        (Some(Kind::Rtmp), SourceKind::Rtmp) => true,
        (Some(Kind::Datagram), SourceKind::Udp) => scheme == SCHEME_UDP,
        (Some(Kind::Datagram), SourceKind::Rtp) => scheme == SCHEME_RTP,
        (Some(Kind::Datagram), SourceKind::Srt) => scheme == SCHEME_SRT,
        (
            Some(Kind::TsHttp | Kind::Hls | Kind::Dash | Kind::Smooth),
            SourceKind::TsHttp | SourceKind::Hls | SourceKind::Dash | SourceKind::Smooth,
        ) => true,
        _ => false,
    };
    if !allowed {
        return Err(Error::UnsupportedScheme {
            scheme: scheme.to_string(),
        });
    }
    let chosen = match (kind, by_url) {
        (SourceKind::TsHttp, Some(_)) => Kind::TsHttp,
        (SourceKind::Hls, Some(_)) => Kind::Hls,
        (SourceKind::Dash, Some(_)) => Kind::Dash,
        (SourceKind::Smooth, Some(_)) => Kind::Smooth,
        (_, Some(by_url)) => by_url,
        (_, None) => {
            return Err(Error::UnsupportedScheme {
                scheme: scheme.to_string(),
            });
        }
    };
    Ok(chosen)
}

fn build_source(
    kind: Kind,
    url: &Url,
    config: &Config,
    now: Instant,
    seed: u64,
    auth: &AuthState,
) -> Result<Src, Error> {
    let ts = || {
        TsHttpSource::with_seed(
            url.clone(),
            config.ts_http.clone(),
            now,
            seed,
            HoldLimits::from_config(config),
        )
    };
    Ok(match kind {
        Kind::TsHttp => Src::TsHttp(ts()?),
        Kind::Datagram => {
            let datagram = match url.scheme() {
                SCHEME_SRT => Box::new(Datagram::srt(url, &config.srt, config.profile)?),
                scheme => Box::new(Datagram::udp(
                    url,
                    &config.udp,
                    scheme == SCHEME_RTP,
                    config.rtp_limits()?,
                    config.max_sdp_tracks,
                    config.rtsp_limits.max_sdp_bytes,
                )?),
            };
            Src::Datagram {
                datagram,
                ts: ts()?,
            }
        }
        Kind::Hls => Src::Adaptive(Adaptive::Hls(Box::new(HlsSession::new(url, config, seed)?))),
        Kind::Dash => Src::Adaptive(Adaptive::Dash(Box::new(DashSource::new(
            url,
            config,
            ConnAlloc::new(),
            seed,
        )?))),
        Kind::Smooth => Src::Adaptive(Adaptive::Smooth(Box::new(SmoothSource::new(
            url,
            config,
            ConnAlloc::new(),
            seed,
        )?))),
        Kind::Rtmp => Src::Rtmp(Box::new(RtmpSource::new(
            url,
            &config.ts_http,
            config.rtmp_play,
            config.profile,
            now.as_micros(),
        )?)),
        Kind::Rtsp => {
            let rtsp = Box::new(RtspSource::new(
                url,
                &config.ts_http,
                config.max_redirects,
                now,
                config.loss_event_bound()?,
                config.rtsp_limits,
                config.max_sdp_tracks,
                #[cfg(feature = "rtsp2")]
                config.rtsp_version,
            )?);
            let mut source = Src::Rtsp(rtsp);
            if let Src::Rtsp(r) = &mut source {
                r.on_credentials(now, auth);
            }
            source
        }
    })
}

/// Generic sans-IO client session.
///
/// The host calls [`Session::poll`] until it returns `None` and drains [`Session::next_event`]
/// after every callback (`on_response`, `on_data`, `on_closed`, `on_connected`,
/// `on_playback_position`, `set_credentials`, `reconnect`): actions and events are produced
/// inside the callbacks themselves, not only by `poll`.
pub struct Session {
    closed: bool,
    now_us: u64,
    config: Config,
    auth: AuthState,
    source: Src,
    identity: Option<alloc::sync::Arc<crate::ClientIdentity>>,
    redirect_count: u32,
    next_conn: u32,
    live_conn: Option<ConnId>,
    known_conns: HashMap<ConnId, Url>,
    encoding_refused: bool,
    sniffing: HashMap<ConnId, Sniffing>,
    suspect_encoding: Option<String>,
    held_event: Option<Event>,
    refused_conns: HashSet<ConnId>,
    conn_auth: HashMap<ConnId, ConnAuth>,
    ts_wake: Option<Instant>,
    actions: VecDeque<Action>,
    events: EventQueue,
    buffer: crate::buffer::Feeder,
    playout: Playout,
    jump: JumpDetector,
    declaration: crate::rendered::Declaration,
    stale_dropped: u64,
    hls_joins: crate::source::hls_join::HlsJoins,
    wall: Option<MonoUtc>,
    payload_bytes: u64,
    read_ahead: ReadAheadTracker,
    /// The last wake asked for on behalf of the read-ahead gate.
    read_ahead_wake: Option<Instant>,
    paused_conn: Option<ConnId>,
    track_timescales: alloc::collections::BTreeMap<TrackId, Timescale>,
}

impl Session {
    /// Open a session.
    pub fn open(url: Url, config: Config, now: Instant) -> Result<Self, Error> {
        Self::open_with_memory(url, config, now, None)
    }

    /// The seed every retry jitter in this session is drawn from.
    ///
    /// A session reads no clock, so it is a pure function of the caller's `now_us`: two sessions
    /// opened at one instant behave identically (which is what makes a caller's replay
    /// reproducible), while sessions opened a microsecond apart jitter apart.
    fn jitter_seed(now_us: u64) -> u64 {
        now_us
    }

    /// Open a session seeded with stall memory.
    pub fn open_with_memory(
        url: Url,
        config: Config,
        now: Instant,
        seed: Option<buffering_runtime::StallMemorySnapshot>,
    ) -> Result<Self, Error> {
        let now_us = now.as_micros();
        let userinfo = broadcast_auth::credentials_from_url(&url)
            .map_err(|e| Error::InvalidUrl(e.to_string()))?;
        if let Some(creds) = &userinfo {
            headers::validate_credentials(creds)?;
        }
        let url =
            broadcast_auth::strip_userinfo(&url).map_err(|e| Error::InvalidUrl(e.to_string()))?;
        headers::validate(&config.extra_headers)?;
        headers::validate_cookies(&config.initial_cookies)?;
        config.validate()?;
        let kind = source_kind(&url, config.kind)?;
        if kind == Kind::Rtsp && url.host().is_none() {
            return Err(Error::InvalidUrl("missing host".to_string()));
        }
        let config_identity = config.client_identity.clone().map(alloc::sync::Arc::new);
        let buffer_cfg = config.buffer;
        let start_pending_wait = config.start_pending_track_wait;
        let start_pending_hard_cap = config.start_pending_track_hard_cap;
        let max_reorder_ahead = config.max_reorder_ahead;
        let read_ahead = ReadAheadTracker::new(
            config.ts_http.read_ahead,
            config.ts_http.read_ahead_slice,
            config.ts_http.max_read_ahead_slices,
            if kind.is_adaptive() {
                Pull::Segments
            } else {
                Pull::Connection
            },
        );
        let config_silence_margin = config.track_silence_margin;
        let jump = JumpDetector::new(config.timeline_jump);
        let event_cap = config.max_queued_events;
        let config_keep_lane_ceiling = config.keep_lane_ceiling;
        let event_byte_budget = config.max_queued_bytes;
        let record_inputs = config.record_buffer_inputs;
        let record_cap = config.max_recorded_buffer_inputs;
        let mut playout = Playout::new(config.playout);
        let mut auth = AuthState::new(
            url.clone(),
            config.extra_headers.clone(),
            config.auth_limits,
        );
        auth.seed_cookies(&config.initial_cookies);
        if let Some(creds) = userinfo {
            auth.set_credentials(creds);
        }
        let source = build_source(kind, &url, &config, now, Self::jitter_seed(now_us), &auth)?;
        if kind.is_adaptive() {
            playout.engage(Source::Live {
                target_duration_secs: None,
            });
        }
        Ok(Self {
            closed: false,
            now_us,
            config,
            auth,
            source,
            identity: config_identity,
            redirect_count: 0,
            next_conn: FIRST_CONN_ID,
            live_conn: None,
            known_conns: HashMap::new(),
            encoding_refused: false,
            sniffing: HashMap::new(),
            suspect_encoding: None,
            held_event: None,
            refused_conns: HashSet::new(),
            conn_auth: HashMap::new(),
            ts_wake: None,
            actions: VecDeque::new(),
            events: EventQueue::new(event_cap, event_byte_budget, config_keep_lane_ceiling),
            buffer: {
                let mut feeder = crate::buffer::Feeder::new(
                    buffer_cfg,
                    seed,
                    start_pending_wait,
                    start_pending_hard_cap,
                    max_reorder_ahead,
                    config_silence_margin,
                );
                feeder.set_recording(record_inputs, record_cap);
                feeder
            },
            playout,
            jump,
            declaration: crate::rendered::Declaration::default(),
            stale_dropped: 0,
            hls_joins: crate::source::hls_join::HlsJoins::default(),
            wall: None,
            payload_bytes: 0,
            read_ahead,
            read_ahead_wake: None,
            paused_conn: None,
            track_timescales: alloc::collections::BTreeMap::new(),
        })
    }

    /// Poll next action.
    pub fn poll(&mut self, now: Instant) -> Option<Action> {
        let now_us = now.as_micros();
        if self.closed && self.actions.is_empty() {
            return None;
        }
        if !self.closed {
            self.now_us = now_us;
            match &mut self.source {
                Src::Rtsp(r) => {
                    r.poll(now, &self.auth);
                    self.flush_rtsp();
                }
                Src::Rtmp(r) => {
                    r.poll(now_us);
                    self.flush_rtmp();
                }
                Src::Adaptive(h) => {
                    h.poll(now_us, &mut self.auth);
                    let held = self.read_ahead.is_paused();
                    self.flush_adaptive();
                    // This poll released the gate: the requests it held go out now, there may be no
                    // other call before they are answered.
                    if held
                        && !self.read_ahead.is_paused()
                        && let Src::Adaptive(h) = &mut self.source
                    {
                        h.poll(now_us, &mut self.auth);
                        self.flush_adaptive();
                    }
                }
                Src::TsHttp(_) | Src::Datagram { .. } => {
                    if let Src::Datagram { datagram, .. } = &mut self.source {
                        let released = datagram.poll(now_us);
                        self.feed_released(released, now_us);
                        self.datagram_effects(now_us);
                    }
                    if !self.auth.is_waiting() {
                        self.release_sdp_start(now);
                        if let Src::TsHttp(ts) | Src::Datagram { ts, .. } = &mut self.source {
                            ts.on_deadline(Instant::from_micros(now_us));
                        }
                    }
                    self.drain_source();
                }
            }
            self.settle_buffer();
        }
        while let Some(mut action) = self.actions.pop_front() {
            if matches!(action, Action::WakeAt(at) if at <= now) {
                continue;
            }
            self.attach_identity(&mut action);
            if let Action::HttpRequest { headers, .. } = &mut action {
                crate::content_encoding::ask_for_identity(headers);
            }
            return Some(action);
        }
        None
    }

    /// Poll next event.
    pub fn next_event(&mut self) -> Option<Event> {
        if let Some(held) = self.held_event.take() {
            return Some(held);
        }
        if self.closed && self.events.is_empty() {
            return None;
        }
        if !self.closed && matches!(self.source, Src::TsHttp(_) | Src::Datagram { .. }) {
            self.drain_source();
            self.settle_buffer();
        }
        let event = self.events.pop_front();
        match &event {
            Some(Event::Sample { .. }) => {
                self.encoding_refused = false;
                self.suspect_encoding = None;
            }
            Some(failure) if failure.is_unreadable_body() => {
                if let Some(encoding) = self.suspect_encoding.take() {
                    self.held_event = event;
                    return Some(Event::Error {
                        kind: ErrorKind::ContentEncoding { encoding },
                        fatal: false,
                    });
                }
            }
            _ => {}
        }
        event
    }

    /// Response callback; `now` is the host clock when the response head arrived.
    pub fn on_response(
        &mut self,
        conn: ConnId,
        status: StatusCode,
        headers: &HeaderMap,
        now: Instant,
    ) {
        let now_us = now.as_micros();
        if self.closed
            || matches!(
                self.source,
                Src::Rtsp(_) | Src::Datagram { .. } | Src::Rtmp(_)
            )
        {
            return;
        }
        self.now_us = now_us;
        if status.is_success()
            && let Some(encoding) = crate::content_encoding::declared(headers)
            && self.is_pull_conn(conn)
        {
            self.sniffing.insert(
                conn,
                Sniffing {
                    status,
                    headers: headers.clone(),
                    encoding,
                    at: now,
                    body: Vec::new(),
                },
            );
            return;
        }
        if let Src::Adaptive(h) = &mut self.source {
            h.on_response(
                conn,
                status,
                headers,
                self.now_us,
                self.wall.as_ref(),
                &mut self.auth,
            );
            self.flush_adaptive();
            return;
        }
        let Some(req_url) = self.known_conns.get(&conn).cloned() else {
            return;
        };
        self.auth
            .receive_cookies(&req_url, headers, Instant::from_micros(self.now_us));
        let lineage = self.conn_auth.get(&conn).copied().unwrap_or_default();

        if crate::redirect::REDIRECT_STATUSES.contains(&status.as_u16()) {
            if let Some(target) = redirect::resolve(
                &req_url,
                headers,
                self.redirect_count,
                self.config.max_redirects,
            ) {
                self.redirect_count = self.redirect_count.saturating_add(1);
                self.known_conns.remove(&conn);
                let lineage = self.conn_auth.remove(&conn).unwrap_or_default();
                if self.live_conn == Some(conn) {
                    self.live_conn = None;
                    self.clear_read_ahead(Instant::from_micros(self.now_us));
                }
                self.actions.push_back(Action::Close { conn });
                let new_conn = self.alloc_conn(target.clone());
                let new_headers = self
                    .auth
                    .request_headers(&target, Instant::from_micros(self.now_us));
                let authed = has_authorization(&new_headers);
                self.conn_auth.insert(
                    new_conn,
                    ConnAuth {
                        authed,
                        stale_replayed: lineage.stale_replayed,
                        replays: lineage.replays,
                    },
                );
                self.actions.push_back(Action::HttpRequest {
                    conn: new_conn,
                    method: http::Method::GET,
                    url: target.clone(),
                    headers: crate::headers::to_header_map(&new_headers),
                    byte_range: None,
                    identity: None,
                });
            } else {
                self.fail_connect(conn);
            }
            return;
        }

        if status == STATUS_UNAUTHORIZED || status == STATUS_PROXY_AUTH_REQUIRED {
            if req_url.origin() != self.auth.origin().origin() {
                self.fail_connect(conn);
                return;
            }
            self.known_conns.remove(&conn);
            self.conn_auth.remove(&conn);
            if self.live_conn == Some(conn) {
                self.live_conn = None;
                self.clear_read_ahead(Instant::from_micros(self.now_us));
            }
            self.actions.push_back(Action::Close { conn });

            let decision = self.auth.handle_unauthorized(
                status,
                headers,
                lineage.authed,
                lineage.stale_replayed,
            );
            match decision {
                broadcast_auth::AuthDecision::Replay
                | broadcast_auth::AuthDecision::ReplayStale => {
                    let stale_replayed = lineage.stale_replayed
                        || matches!(decision, broadcast_auth::AuthDecision::ReplayStale);
                    let new_headers = self
                        .auth
                        .request_headers(&req_url, Instant::from_micros(self.now_us));
                    let authed = has_authorization(&new_headers);
                    if !replay_allowed(lineage, authed, self.config.max_unauthenticated_replays) {
                        self.signal_connect_failure();
                        return;
                    }
                    let new_conn = self.alloc_conn(req_url.clone());
                    self.conn_auth.insert(
                        new_conn,
                        ConnAuth {
                            authed,
                            stale_replayed,
                            replays: lineage.replays.saturating_add(1),
                        },
                    );
                    self.actions.push_back(Action::HttpRequest {
                        conn: new_conn,
                        method: http::Method::GET,
                        url: req_url.clone(),
                        headers: crate::headers::to_header_map(&new_headers),
                        byte_range: None,
                        identity: None,
                    });
                }
                broadcast_auth::AuthDecision::Wait(events) => {
                    self.events.extend(events.into_iter().map(Event::from));
                    self.actions.retain(|a| !matches!(a, Action::WakeAt(_)));
                    self.ts_wake = None;
                }
                _ => {}
            }
            return;
        }

        if status == StatusCode::FORBIDDEN {
            self.events.push_back(Event::Forbidden { status });
            self.fail_connect(conn);
            return;
        }

        if status.is_success() {
            self.redirect_count = 0;
            self.clear_read_ahead(Instant::from_micros(self.now_us));
            self.live_conn = Some(conn);
        } else {
            self.known_conns.remove(&conn);
            self.conn_auth.remove(&conn);
            if self.live_conn == Some(conn) {
                self.live_conn = None;
                self.clear_read_ahead(Instant::from_micros(self.now_us));
            }
            if status != STATUS_TOO_MANY_REQUESTS && status != STATUS_SERVICE_UNAVAILABLE {
                self.actions.push_back(Action::Close { conn });
            }
        }
        let Src::TsHttp(ts) = &mut self.source else {
            return;
        };
        ts.on_response(status, headers, Instant::from_micros(self.now_us));
        if status == STATUS_TOO_MANY_REQUESTS || status == STATUS_SERVICE_UNAVAILABLE {
            if ts.refused_wants_body() {
                self.refused_conns.insert(conn);
            } else {
                ts.flush_refused();
                self.actions.push_back(Action::Close { conn });
            }
        }
        self.drain_source();
    }

    fn is_pull_conn(&self, conn: ConnId) -> bool {
        match &self.source {
            Src::Adaptive(h) => h.conns().contains(&conn),
            _ => self.known_conns.contains_key(&conn),
        }
    }

    fn sniff_chunk(&mut self, conn: ConnId, bytes: &[u8], now: Instant) {
        let Some(held) = self.sniffing.get_mut(&conn) else {
            return;
        };
        held.body.extend_from_slice(bytes);
        match crate::content_encoding::sniff(&held.encoding, &held.body) {
            crate::content_encoding::Sniff::Undecided => {}
            crate::content_encoding::Sniff::Plain => self.release_sniffed(conn, now),
            crate::content_encoding::Sniff::Encoded => {
                if let Some(held) = self.sniffing.remove(&conn) {
                    self.refuse_encoded(conn, held.encoding, now);
                }
            }
        }
    }

    fn release_sniffed(&mut self, conn: ConnId, now: Instant) {
        let Some(held) = self.sniffing.remove(&conn) else {
            return;
        };
        let mut headers = held.headers;
        headers.remove(http::header::CONTENT_ENCODING);
        headers.remove(http::header::CONTENT_LENGTH);
        self.suspect_encoding = Some(held.encoding);
        self.on_response(conn, held.status, &headers, held.at);
        if !held.body.is_empty() {
            self.on_data(conn, &held.body, now);
        }
    }

    fn refuse_encoded(&mut self, conn: ConnId, encoding: String, now: Instant) {
        self.actions.push_back(Action::Close { conn });
        let reason = format!("content-encoding {encoding}");
        if !core::mem::replace(&mut self.encoding_refused, true) {
            self.events.push_back(Event::Error {
                kind: ErrorKind::ContentEncoding { encoding },
                fatal: false,
            });
        }
        self.on_closed(conn, Some(TransportError::other(reason)), now);
    }

    /// Data callback.
    ///
    /// Bytes are accepted even while [`Self::read_paused`] is true for `conn`
    /// (a pause tells the host to stop reading the socket; it never drops what
    /// the host already read), and they count toward the read-ahead measure.
    pub fn on_data(&mut self, conn: ConnId, bytes: &[u8], now: Instant) {
        let now_us = now.as_micros();
        if self.closed {
            return;
        }
        if self.sniffing.contains_key(&conn) {
            self.sniff_chunk(conn, bytes, now);
            return;
        }
        match &mut self.source {
            Src::Rtsp(r) => {
                self.now_us = now_us;
                self.payload_bytes = self.payload_bytes.saturating_add(bytes.len() as u64);
                let lost = r.on_data(conn, bytes, now, &mut self.auth);
                let media = r.take_media_bytes();
                self.read_ahead.on_bytes(media);
                self.flush_rtsp();
                self.buffer_chunk(now_us, bytes.len());
                if lost {
                    self.hint(Hint::SourceError, Instant::from_micros(now_us));
                }
            }
            Src::Rtmp(r) => {
                self.now_us = now_us;
                r.on_data(conn, bytes, now_us);
                self.flush_rtmp();
                self.buffer_chunk(now_us, bytes.len());
            }
            Src::Adaptive(h) => {
                self.now_us = now_us;
                self.payload_bytes = self.payload_bytes.saturating_add(bytes.len() as u64);
                h.on_data(conn, bytes, now_us, &mut self.auth);
                self.flush_adaptive();
            }
            Src::Datagram { datagram, .. } => {
                if !self.known_conns.contains_key(&conn) {
                    return;
                }
                self.now_us = now_us;
                let released = datagram.on_datagram(bytes, now_us);
                self.feed_released(released, now_us);
                self.datagram_effects(now_us);
            }
            Src::TsHttp(ts) => {
                if self.refused_conns.contains(&conn) {
                    self.now_us = now_us;
                    if ts.on_refused_body(bytes, Instant::from_micros(now_us)) {
                        self.refused_conns.remove(&conn);
                        ts.flush_refused();
                        self.actions.push_back(Action::Close { conn });
                        self.drain_source();
                    }
                    return;
                }
                if !self.known_conns.contains_key(&conn) {
                    return;
                }
                self.now_us = now_us;
                self.payload_bytes = self.payload_bytes.saturating_add(bytes.len() as u64);
                self.read_ahead.on_bytes(bytes.len());
                ts.on_data(bytes, Instant::from_micros(now_us));
                self.drain_source();
                if !bytes.is_empty() {
                    let Src::TsHttp(ts) = &self.source else {
                        return;
                    };
                    let pcrs = ts.pcrs();
                    self.buffer.on_chunk(now_us, bytes.len(), pcrs);
                    let evs = self.buffer.drain();
                    for e in evs {
                        self.events.push_back(e);
                    }
                }
            }
        }
    }

    fn buffer_chunk(&mut self, now_us: u64, len: usize) {
        if len == 0 {
            return;
        }
        self.buffer.on_chunk(now_us, len, &[]);
        let evs = self.buffer.drain();
        for e in evs {
            self.events.push_back(e);
        }
    }

    /// Closed callback.
    pub fn on_closed(&mut self, conn: ConnId, error: Option<TransportError>, now: Instant) {
        let now_us = now.as_micros();
        if self.closed {
            return;
        }
        self.release_sniffed(conn, now);
        let hint = if error.is_some() {
            Hint::SourceError
        } else {
            Hint::SourceEnded
        };
        match &mut self.source {
            Src::Rtsp(r) => {
                self.now_us = now_us;
                let ended = r.on_closed(conn, now);
                self.flush_rtsp();
                self.settle_buffer();
                if ended {
                    self.hint(hint, now);
                }
            }
            Src::Rtmp(r) => {
                self.now_us = now_us;
                let ended = r.on_closed(conn, error.as_ref(), now_us);
                self.flush_rtmp();
                self.settle_buffer();
                if ended {
                    self.hint(hint, now);
                }
            }
            Src::Adaptive(h) => {
                self.now_us = now_us;
                h.on_closed(conn, error.as_ref(), now_us, &mut self.auth);
                self.flush_adaptive();
            }
            Src::TsHttp(_) | Src::Datagram { .. } => {
                if self.refused_conns.remove(&conn) {
                    self.now_us = now_us;
                    if let Src::TsHttp(ts) | Src::Datagram { ts, .. } = &mut self.source {
                        ts.flush_refused();
                    }
                    self.drain_source();
                    return;
                }
                if !self.known_conns.contains_key(&conn) {
                    return;
                }
                self.known_conns.remove(&conn);
                self.conn_auth.remove(&conn);
                if self.live_conn == Some(conn) {
                    self.live_conn = None;
                    self.clear_read_ahead(now);
                }
                self.now_us = now_us;
                self.buffer.hint(now_us, hint);
                if let Src::TsHttp(ts) | Src::Datagram { ts, .. } = &mut self.source {
                    ts.on_closed(error.as_ref(), Instant::from_micros(now_us));
                }
                self.drain_source();
                self.settle_buffer();
            }
        }
    }

    /// The host established the TCP connection requested by [`Action::TcpConnect`] (RTSP).
    ///
    /// A failed connect is reported with [`Session::on_closed`] and an error instead.
    pub fn on_connected(&mut self, conn: ConnId) {
        if self.closed {
            return;
        }
        match &mut self.source {
            Src::Rtsp(r) => {
                r.on_connected(conn, Instant::from_micros(self.now_us));
                self.flush_rtsp();
            }
            Src::Rtmp(r) => {
                r.on_connected(conn, self.now_us);
                self.flush_rtmp();
            }
            Src::Datagram { .. } => {
                if self.known_conns.contains_key(&conn) {
                    self.live_conn = Some(conn);
                    if let Src::Datagram { ts, .. } = &mut self.source {
                        ts.on_response(
                            StatusCode::OK,
                            &HeaderMap::new(),
                            Instant::from_micros(self.now_us),
                        );
                    }
                    self.drain_source();
                    let link_error = if let Src::Datagram { datagram, .. } = &mut self.source {
                        datagram.on_connected(self.now_us).err()
                    } else {
                        None
                    };
                    self.datagram_effects(self.now_us);
                    if let Some(error) = link_error {
                        self.on_closed(
                            conn,
                            Some(TransportError::Other {
                                reason: error.to_string(),
                            }),
                            Instant::from_micros(self.now_us),
                        );
                    }
                }
            }
            Src::Adaptive(_) | Src::TsHttp(_) => {}
        }
    }

    /// Payload bytes the session has accepted from its source: HTTP body bytes of a
    /// TS-over-HTTP session, every response body byte of an HLS, DASH or Smooth session, every
    /// byte an RTSP connection delivers (replies and interleaved
    /// media), and the payloads a UDP, RTP or SRT session delivers after
    /// alignment checks, reordering and decryption. Control traffic (SRT keepalives, ACKs) and
    /// dropped datagrams do not count, so a host that measures stalls by this counter is not
    /// kept alive by a peer that only keeps the link up.
    #[must_use]
    pub fn payload_bytes(&self) -> u64 {
        self.payload_bytes
    }

    /// Whether read-ahead backpressure has stopped this connection: the host
    /// should not read its socket until [`Action::ResumeRead`] names it. A host
    /// may ask this instead of tracking [`Action::PauseRead`] and
    /// [`Action::ResumeRead`]; the answer is `false` for a connection the
    /// session no longer holds, and always `false` for a segment-pull session
    /// (HLS, DASH, Smooth), which stops scheduling fetches instead of pausing a
    /// connection.
    #[must_use]
    pub fn read_paused(&self, conn: ConnId) -> bool {
        self.paused_conn == Some(conn)
    }

    fn read_ahead_applies(&self) -> bool {
        self.read_ahead.enabled() && !matches!(self.source, Src::Rtmp(_) | Src::Datagram { .. })
    }

    /// Where this source's read-ahead gate lands. A segment-pull source is held
    /// before its next fetch is issued; a TS-over-HTTP or RTSP session stops the
    /// host reading the connection the media arrives on.
    fn read_gate(&self) -> ReadGate {
        match &self.source {
            Src::Adaptive(_) => ReadGate::Fetch,
            Src::Rtsp(rtsp) => rtsp.conn().map_or(ReadGate::Idle, ReadGate::Conn),
            Src::TsHttp(_) => self.live_conn.map_or(ReadGate::Idle, ReadGate::Conn),
            Src::Datagram { .. } | Src::Rtmp(_) => ReadGate::Idle,
        }
    }

    /// The read-ahead measure's view of one event: track timescales and sample
    /// ends feed the time and byte leads, and a discontinuity re-baselines the
    /// timeline the byte queue describes.
    fn note_read_ahead(&mut self, event: &Event) {
        if !self.read_ahead_applies() {
            return;
        }
        match event {
            // Only timed audio and video feed the measure: a data or subtitle
            // track may stamp its samples PTS 0, and as the first sample it
            // would set the origin and the anchor tens of thousands of
            // seconds before the media (#4859).
            Event::Tracks(specs) => {
                for spec in specs {
                    if spec.config.is_video() || spec.config.is_audio() {
                        self.track_timescales.insert(spec.track_id, spec.timescale);
                    } else {
                        self.track_timescales.remove(&spec.track_id);
                    }
                }
            }
            Event::Sample { track, sample, .. } => {
                let Some(&timescale) = self.track_timescales.get(track) else {
                    return;
                };
                let Some(pts) = sample.timing.and_then(|t| t.pts()) else {
                    return;
                };
                let duration = i64::from(sample.timing.and_then(|t| t.duration()).unwrap_or(0));
                self.read_ahead.on_sample(
                    pts,
                    pts.saturating_add(duration),
                    timescale,
                    sample.data.len(),
                );
            }
            Event::Discontinuity => self.read_ahead.reset_timeline(),
            _ => {}
        }
    }

    fn refresh_read_ahead(&mut self, now: Instant) {
        if !self.read_ahead_applies() {
            return;
        }
        let gate = self.read_gate();
        if matches!(gate, ReadGate::Idle) {
            self.clear_read_ahead(now);
            return;
        }
        if let ReadGate::Conn(conn) = gate
            && self.paused_conn.is_some_and(|paused| paused != conn)
        {
            self.clear_read_ahead(now);
        }
        if self.read_ahead.pause_due(now) {
            self.read_ahead.set_paused(true);
            self.set_read_gate(gate, true, now);
        } else if self.read_ahead.is_paused() && self.read_ahead.resume_due(now) {
            self.read_ahead.set_paused(false);
            self.set_read_gate(gate, false, now);
        }
        let wake = self.read_ahead.next_deadline(now);
        if wake != self.read_ahead_wake {
            self.read_ahead_wake = wake;
            self.actions.extend(wake.map(Action::WakeAt));
        }
    }

    /// Close or open `gate`: emit the action a host acts on and tell the source,
    /// so the TS-over-HTTP and RTSP timers stop counting a deliberate pause as a
    /// stall and a segment-pull source stops issuing media fetches.
    fn set_read_gate(&mut self, gate: ReadGate, paused: bool, now: Instant) {
        match gate {
            ReadGate::Idle => {}
            ReadGate::Fetch => {
                if let Src::Adaptive(h) = &mut self.source {
                    h.set_read_paused(paused);
                }
            }
            ReadGate::Conn(conn) => {
                match &mut self.source {
                    Src::Rtsp(rtsp) => rtsp.set_read_paused(paused, now),
                    Src::TsHttp(ts) => ts.set_read_paused(paused, now),
                    _ => {}
                }
                self.paused_conn = paused.then_some(conn);
                self.actions.push_back(if paused {
                    Action::PauseRead { conn }
                } else {
                    Action::ResumeRead { conn }
                });
            }
        }
    }

    /// Forget the read-ahead state without a `ResumeRead`: the connection it
    /// named is gone (a close, a reconnect or a new connection).
    fn clear_read_ahead(&mut self, now: Instant) {
        self.paused_conn = None;
        match &mut self.source {
            Src::Rtsp(rtsp) => rtsp.set_read_paused(false, now),
            Src::TsHttp(ts) => ts.set_read_paused(false, now),
            Src::Datagram { ts, .. } => ts.set_read_paused(false, now),
            Src::Adaptive(h) => h.set_read_paused(false),
            Src::Rtmp(_) => {}
        }
        self.read_ahead.reset();
        self.track_timescales.clear();
    }

    /// Datagram counters of a UDP, RTP or SRT session; all zero for any other source.
    #[must_use]
    pub fn datagram_stats(&self) -> crate::udp::DatagramStats {
        match &self.source {
            Src::Datagram { datagram, .. } => datagram.stats(),
            _ => Default::default(),
        }
    }

    fn datagram_effects(&mut self, now_us: u64) {
        self.publish_sdp_output();
        let Src::Datagram { datagram, .. } = &mut self.source else {
            return;
        };
        let effects = datagram.take_effects();
        let Some(conn) = self.live_conn else {
            return;
        };
        for bytes in effects.sends {
            self.actions.push_back(Action::Send { conn, bytes });
        }
        if let Some(notice) = effects.notices.into_iter().next() {
            let (kind, clean) = match notice {
                Notice::Rejected(reason) => (Some(ErrorKind::SrtRejected { reason }), false),
                Notice::HandshakeTimedOut => (Some(ErrorKind::SrtHandshakeTimeout), false),
                Notice::PeerIdle => (Some(ErrorKind::SrtPeerIdle), false),
                Notice::PeerShutdown => (None, true),
            };
            if let Some(kind) = kind {
                self.events.push_back(Event::Error { kind, fatal: false });
            }
            self.actions.push_back(Action::Close { conn });
            let error = (!clean).then(|| TransportError::Other {
                reason: "srt link lost".to_string(),
            });
            self.on_closed(conn, error, Instant::from_micros(now_us));
        }
    }

    /// At the start timeout, release the units an SDP-described RTP session holds back for their
    /// order or duration: a source that has sent some has started, however slow it is.
    fn release_sdp_start(&mut self, now: Instant) {
        let Src::Datagram { datagram, ts } = &mut self.source else {
            return;
        };
        if ts.start_due(now) && datagram.flush_sdp() {
            ts.on_media(0, true, now);
            self.publish_sdp_output();
        }
    }

    /// Publish what an SDP-described RTP session depacketised, after telling the source's status
    /// and timers of the media that arrived for it.
    fn publish_sdp_output(&mut self) {
        if self.config.udp.sdp.is_none() {
            return;
        }
        let Src::Datagram { datagram, .. } = &mut self.source else {
            return;
        };
        let sampled = datagram.has_sdp_sample();
        let (events, accepted) = datagram.take_sdp_output();
        if accepted > 0 {
            self.payload_bytes = self.payload_bytes.saturating_add(accepted);
            if let Src::Datagram { ts, .. } = &mut self.source {
                ts.on_media(
                    usize::try_from(accepted).unwrap_or(usize::MAX),
                    sampled,
                    Instant::from_micros(self.now_us),
                );
            }
            self.drain_source();
        }
        for event in events {
            self.screen_passthrough(event);
        }
        let drained = self.buffer.drain();
        self.events.extend(drained);
    }

    fn feed_released(&mut self, released: crate::source::datagram::Released, now_us: u64) {
        for damage in released.damage {
            self.publish_damage(damage);
            if self.closed {
                return;
            }
        }
        self.feed_payloads(&released.tail, now_us);
        if released.discontinuity {
            self.drain_source();
            self.buffer_reconnected();
            self.emit(Event::Discontinuity);
        }
        self.feed_payloads(&released.payloads, now_us);
    }

    fn feed_payloads(&mut self, payloads: &[Vec<u8>], now_us: u64) {
        for payload in payloads {
            self.payload_bytes = self.payload_bytes.saturating_add(payload.len() as u64);
            if let Src::Datagram { ts, .. } = &mut self.source {
                ts.on_data(payload, Instant::from_micros(now_us));
            }
            self.drain_source();
            if self.closed {
                return;
            }
            let Src::Datagram { ts, .. } = &self.source else {
                return;
            };
            let pcrs = ts.pcrs();
            self.buffer.on_chunk(now_us, payload.len(), pcrs);
            let evs = self.buffer.drain();
            for e in evs {
                self.events.push_back(e);
            }
        }
    }

    /// Hand one report to the caller's policy: publish it, or end the session at it. Every report
    /// of every source comes here and no engine is given a policy of its own, so a refused one
    /// reads the same everywhere: what was queued before it, the report, one fatal
    /// [`Event::Error`], and nothing after.
    fn publish_damage(&mut self, damage: broadcast_core::damage::Damage) {
        match self.config.damage_policy.admit(damage) {
            Ok(damage) => self.events.push_back(Event::Damage(damage)),
            Err(error) => {
                self.shut(Instant::from_micros(self.now_us));
                self.events.push_back(Event::Damage(error.into_damage()));
                self.events.push_back(Event::Error {
                    kind: crate::events::ErrorKind::DamageRefused,
                    fatal: true,
                });
                self.events.seal();
            }
        }
    }

    /// RTP packets the RTSP depayloader reported as lost or damaged so far (sequence gaps and
    /// unrecoverable access units); the stream continues past them.
    pub fn rtp_loss_count(&self) -> u64 {
        match &self.source {
            Src::Rtsp(r) => r.loss_events(),
            _ => 0,
        }
    }

    /// Interleaved RTP frames the RTSP depayloader rejected as malformed so far; each costs only
    /// itself.
    pub fn rtp_malformed_count(&self) -> u64 {
        match &self.source {
            Src::Rtsp(r) => r.malformed_frames(),
            _ => 0,
        }
    }

    /// Interleaved RTCP frames routed to the RTSP depayloader so far (sender reports etc.).
    pub fn rtcp_packet_count(&self) -> u64 {
        match &self.source {
            Src::Rtsp(r) => r.rtcp_frames(),
            _ => 0,
        }
    }

    /// Sender Reports the RTSP source could not use in this session: those carrying NTP time zero
    /// (an unsynchronised sender) plus each fresh set refused because the tracks' NTP clocks were
    /// more than an hour apart. Either leaves audio and video on their provisional placement.
    pub fn rtcp_rejected_count(&self) -> u64 {
        match &self.source {
            Src::Rtsp(r) => r.rtcp_rejected(),
            _ => 0,
        }
    }

    /// Set credentials. `now` is the host clock at the call, as for every other input: the
    /// requests and timers this call starts (an RTSP re-authentication, an HLS resume, a TS
    /// reconnect) are stamped with it, not with the last instant the session saw.
    ///
    /// # Errors
    /// [`Error::InvalidCredentials`] when the token, user name or password cannot be sent in an
    /// HTTP header; the previous credentials stay in force.
    pub fn set_credentials(
        &mut self,
        creds: broadcast_auth::Credentials,
        now: Instant,
    ) -> Result<(), Error> {
        if self.closed {
            return Ok(());
        }
        headers::validate_credentials(&creds)?;
        let was_waiting = self.auth.set_credentials(creds);
        if self.config.preemptive_basic {
            self.auth.preauthorize_basic();
        }
        if let Src::Rtsp(r) = &mut self.source {
            r.on_credentials(now, &self.auth);
            self.flush_rtsp();
            return Ok(());
        }
        // Every source resumes from the instant this call is given, not from the last one the
        // session saw: a host that idled would otherwise schedule its next request in the past.
        self.now_us = now.as_micros();
        if was_waiting && let Src::Adaptive(h) = &mut self.source {
            h.resume(self.now_us, &mut self.auth);
            self.flush_adaptive();
            return Ok(());
        }
        if was_waiting {
            if let Src::TsHttp(ts) | Src::Datagram { ts, .. } = &mut self.source {
                ts.reconnect(Instant::from_micros(self.now_us));
            }
            self.drain_source();
        }
        Ok(())
    }

    /// Tell the session the UTC time: at the monotonic instant `now` (the clock every other
    /// call takes) the host's UTC clock read `unix` (POSIX time, no leap seconds). The host
    /// reads both clocks back to back, so the pair is as
    /// tight as the host can make it; the session never reads a clock itself.
    ///
    /// Callable at any time and repeatedly (at open, every ten minutes, on a system clock-change
    /// notification or after a device wakes): each call replaces the previous anchor, a call
    /// whose `now` is earlier than the last one is accepted as it stands, and no value is
    /// rejected.
    /// [`Session::open`] performs no I/O, so a host calls this between `open` and the first
    /// [`Session::poll`].
    ///
    /// Sources that do not play DASH ignore the anchor, with one exception: an HTTP-date
    /// `Retry-After` on a `429`/`503` of an HLS request is counted against it (RFC 9110 10.2.3),
    /// and without an anchor against the response's own `Date` header. The anchor is also kept
    /// for the DASH source, which needs a clock only for dynamic MPDs (availability and the live
    /// edge) and ranks this one below a measured `UTCTiming` unless
    /// [`dash_runtime::client::config::DashConfig::clock_policy`] says otherwise.
    pub fn set_wall_clock(&mut self, unix: jiff::Timestamp, now: Instant) {
        self.wall = Some(MonoUtc::new(now, unix));
        if self.closed {
            return;
        }
        if let Src::Adaptive(a) = &mut self.source {
            a.set_wall_clock(now, unix);
            self.flush_adaptive();
        }
    }

    /// The CMCD session id of a DASH source (CTA-5004-B `sid`): the UUID the
    /// host generated for this playback session, used when the MPD names
    /// none (ISO/IEC 23009-1:2026 Table K.8). Other sources ignore it.
    pub fn set_cmcd_session(&mut self, session_id: String) {
        if let Src::Adaptive(a) = &mut self.source {
            a.set_cmcd(Some(session_id), None);
        }
    }

    /// The CMCD values only the host knows (buffer length, throughput, play
    /// state, ...) for the requests of a DASH source; see
    /// [`dash_runtime::client::DashClient::set_cmcd_values`].
    pub fn set_cmcd_values(&mut self, values: dash_runtime::cmcd::CmcdPayload) {
        if let Src::Adaptive(a) = &mut self.source {
            a.set_cmcd(None, Some(values));
        }
    }

    /// Live cookies as `(name, value)` pairs, for the host to persist and pass back as
    /// `Config::initial_cookies`. The values are secrets.
    pub fn cookies(&self) -> Vec<(String, String)> {
        self.auth.cookies(Instant::from_micros(self.now_us))
    }

    /// Caller-initiated reconnect.
    ///
    /// A finite TS source restarts even after [`Status::Ended`]; an HLS session that has reported
    /// `Ended` ignores the call.
    pub fn reconnect(&mut self, now: Instant) {
        let now_us = now.as_micros();
        if self.closed {
            return;
        }
        self.now_us = now_us;
        match &mut self.source {
            Src::Rtsp(r) => {
                r.reconnect(now);
                self.flush_rtsp();
                self.settle_buffer();
            }
            Src::Rtmp(r) => {
                r.reconnect(now_us);
                self.flush_rtmp();
                self.settle_buffer();
            }
            Src::Adaptive(h) => {
                h.reconnect(now_us, &mut self.auth);
                self.flush_adaptive();
            }
            Src::TsHttp(ts) | Src::Datagram { ts, .. } => {
                ts.reconnect(Instant::from_micros(now_us));
                self.drain_source();
                self.settle_buffer();
            }
        }
    }

    /// Switch to another variant of the last [`Event::Variants`]: an HLS variant of the master
    /// playlist, or a video Representation of the current DASH Period (the switch takes effect at the
    /// next segment boundary and is kept in later Periods). After [`Status::Ended`] a known index is
    /// accepted and ignored: nothing is started and nothing is emitted. `now` is the host clock at
    /// the call; the requests the switch schedules are stamped with it.
    ///
    /// # Errors
    /// [`Error::NotHls`] for a session that is neither HLS nor DASH, [`Error::NoSuchVariant`] for an
    /// unknown index.
    pub fn select_variant(&mut self, index: usize, now: Instant) -> Result<(), Error> {
        self.now_us = now.as_micros();
        let Src::Adaptive(h) = &mut self.source else {
            return Err(Error::NotHls);
        };
        if self.closed {
            return Ok(());
        }
        let ended = h.is_ended();
        h.select_variant(index, self.now_us, &mut self.auth)?;
        if !ended && h.variant_switch_restarts_playout() {
            self.playout.reset();
        }
        self.flush_adaptive();
        Ok(())
    }

    /// Select the separate audio rendition, or `None` for no separate audio.
    ///
    /// For HLS `index` addresses the renditions of the last [`Event::Variants`] filtered to the
    /// chosen variant's `AUDIO` group and to audio type, in master-playlist order. A rendition
    /// without a `URI` (carried inside the variant) is selectable but never fetched. For DASH it
    /// addresses every audio AdaptationSet of the current Period in MPD order, `None` stops requesting
    /// audio and a later `Some` starts it again. A manual selection replaces automatic selection
    /// until the session ends. After [`Status::Ended`] the call is accepted and ignored: nothing is
    /// started and nothing more is emitted. `now` is the host clock at the call; the requests the
    /// selection schedules are stamped with it.
    ///
    /// # Errors
    /// [`Error::NotHls`] for a session that is neither HLS nor DASH, [`Error::NoSuchRendition`] for
    /// an out-of-range index or when no master playlist (or MPD selection) was seen yet.
    pub fn select_audio_rendition(
        &mut self,
        index: Option<usize>,
        now: Instant,
    ) -> Result<(), Error> {
        self.now_us = now.as_micros();
        let Src::Adaptive(h) = &mut self.source else {
            return Err(Error::NotHls);
        };
        if self.closed {
            return Ok(());
        }
        h.select_audio(index, self.now_us, &mut self.auth)?;
        self.flush_adaptive();
        Ok(())
    }

    /// Playback position update: the player's current presentation time on
    /// the 27 MHz clock ([`Clock27`]; `None` while it has no position yet).
    pub fn on_playback_position(&mut self, position: Option<Clock27>, now: Instant) {
        let now_us = now.as_micros();
        if self.closed {
            return;
        }
        self.now_us = now_us;
        let pts = position.map(Clock27::ticks);
        self.read_ahead.on_position(pts, now);
        self.buffer.on_playback_position(now_us, pts);
        let evs = self.buffer.drain();
        for e in evs {
            self.events.push_back(e);
        }
        self.playout.on_position(pts);
        self.drain_playout();
        self.refresh_read_ahead(now);
    }

    /// Set rendered tracks. `now` is the host clock at the call, as for every other input; it
    /// stamps the buffer controller registrations this call makes.
    ///
    /// Before the first [`BufferEvent::Start`](crate::BufferEvent::Start), a track this call drops
    /// from the rendered set keeps holding the start (the buffer controller still waits for it)
    /// until it has had [`Config::start_pending_track_wait`] from the drop to deliver, or until
    /// that `Start`, whichever comes first; naming it again before then cancels the drop. So a
    /// host that declares `[video]` and then `[video, audio]` a few ms later never gets a `Start`
    /// judged on video alone, and a host that renders video only waits at most that long. After
    /// the first `Start` a dropped track stops counting at once.
    pub fn set_rendered_tracks(&mut self, tracks: &[TrackId], now: Instant) {
        let now_us = now.as_micros();
        if self.closed {
            return;
        }
        self.now_us = now_us;
        if matches!(self.source, Src::Adaptive(_) | Src::Rtsp(_) | Src::Rtmp(_)) {
            self.buffer.set_rendered(self.now_us, Some(tracks));
            self.jump.set_rendered(Some(tracks));
            self.playout.set_rendered(Some(tracks));
            self.drain_playout();
            return;
        }
        let resolution = self.declaration.declare(tracks);
        self.apply_rendered(resolution);
        self.sync_expected();
    }

    fn sync_expected(&mut self) {
        let missing = match &self.source {
            Src::TsHttp(ts) | Src::Datagram { ts, .. } => ts.unresolved_kinds(),
            _ => Default::default(),
        };
        let absent = missing.iter().any(|kind| match kind {
            StreamKind::Video => !self.buffer.has_video(),
            StreamKind::Audio => !self.buffer.has_audio(),
        });
        let audio_pending = missing.contains(&StreamKind::Audio) && !self.buffer.has_audio();
        let rendered = !self.buffer.rendered_explicit() || self.declaration.has_pending();
        self.buffer
            .set_expecting(self.now_us, absent && rendered, audio_pending);
    }

    fn apply_rendered(&mut self, resolution: crate::rendered::Resolution) {
        if resolution.changed {
            let rendered = resolution.rendered.as_deref();
            self.buffer.set_rendered(self.now_us, rendered);
            self.jump.set_rendered(rendered);
            self.playout.set_rendered(rendered);
        }
        for track in resolution.unknown {
            self.events.push_back(Event::Error {
                kind: ErrorKind::UnknownRenderedTrack { track_id: track },
                fatal: false,
            });
        }
        self.drain_playout();
    }

    /// The default rendered set: the lowest [`TrackId`] of each kind among the tracks announced so
    /// far, `(video, audio)`. It is what the buffer controller judges until
    /// [`set_rendered_tracks`](Self::set_rendered_tracks) is called, and it can change when a
    /// track with a lower id is announced later.
    #[must_use]
    pub fn default_rendered_tracks(&self) -> (Option<TrackId>, Option<TrackId>) {
        self.buffer.default_rendered()
    }

    /// Hint passthrough. `now` is the host clock at the call, which the buffer controller reads
    /// the hint at.
    pub fn hint(&mut self, h: Hint, now: Instant) {
        self.now_us = now.as_micros();
        if self.closed {
            return;
        }
        self.buffer.hint(self.now_us, h);
        let evs = self.buffer.drain();
        for e in evs {
            self.events.push_back(e);
        }
    }

    /// Re-arm join state without PcrDiscontinuity hint or controller reset. `now` is the host
    /// clock at the call, as for every other input.
    pub fn rejoin(&mut self, now: Instant) {
        self.now_us = now.as_micros();
        if self.closed {
            return;
        }
        self.buffer.rejoin();
        self.hls_joins.rejoin();
        self.playout.rejoin();
        self.jump.clear();
    }

    /// Inputs recorded and not yet drained, without removing them. Empty unless
    /// [`Config::record_buffer_inputs`] is set.
    #[cfg(feature = "test-seams")]
    #[doc(hidden)]
    pub fn buffer_input_log(&self) -> &[buffering_runtime::input_log::Input] {
        self.buffer.log.peek()
    }

    /// Hands over, oldest first, and clears the inputs the session fed to its buffering
    /// controller since the last drain. Empty unless [`Config::record_buffer_inputs`] is set.
    ///
    /// The queue holds at most [`Config::max_recorded_buffer_inputs`]; drain it regularly (it
    /// fills at the rate of chunk, media and tick calls). Inputs that arrive while it is full
    /// are dropped and counted by [`Session::dropped_buffer_inputs`].
    ///
    /// Collect them with [`Session::buffer_input_log_config`] and
    /// [`Session::buffer_input_log_seed`] into a `buffering_runtime::input_log::InputLog` to write
    /// a self-describing log that replays offline.
    pub fn drain_buffer_inputs(
        &mut self,
    ) -> impl Iterator<Item = buffering_runtime::input_log::Input> + '_ {
        self.buffer.log.drain()
    }

    /// The controller configuration to write as the `config` rows of an
    /// [`InputLog`](buffering_runtime::input_log::InputLog) built from
    /// [`Session::drain_buffer_inputs`]: the one the session's own controller was built from
    /// (see [`Config::controller_config`]).
    #[must_use]
    pub fn buffer_input_log_config(&self) -> buffering_runtime::ControllerConfig {
        self.buffer.replay_config()
    }

    /// The stall-memory seed the session's current controller was built with (the `seed` row of an
    /// [`InputLog`](buffering_runtime::input_log::InputLog)); `None` for a session opened without
    /// [`Session::open_with_memory`].
    #[must_use]
    pub fn buffer_input_log_seed(&self) -> Option<buffering_runtime::StallMemorySnapshot> {
        self.buffer.replay_seed()
    }

    /// Buffering inputs dropped because the queue held [`Config::max_recorded_buffer_inputs`].
    /// The first drop also emits a non-fatal [`Event::Error`] with
    /// [`ErrorKind::BufferInputsDropped`]. A log with drops no longer replays faithfully.
    #[must_use]
    pub fn dropped_buffer_inputs(&self) -> u64 {
        self.buffer.log.dropped()
    }

    /// Stall memory snapshot.
    pub fn stall_memory(&self) -> buffering_runtime::StallMemorySnapshot {
        self.buffer.stall_memory()
    }

    /// Buffer controller statistics (stalls, reprimes, discontinuities, longest freeze).
    #[must_use]
    pub fn buffer_stats(&self) -> crate::events::BufferStats {
        self.buffer.buffer_stats()
    }

    /// Terminal close.
    ///
    /// Queued actions other than [`Action::Close`] are dropped and every live connection gets
    /// exactly one `Close`; an RTSP session with a server-side session id first queues one
    /// [`Action::Send`] carrying `TEARDOWN`. Events queued before the call are not dropped:
    /// `next_event` keeps returning them in order (a fatal [`Event::Error`] last, once), and
    /// `poll` keeps returning the queued `Close` actions, until each queue is empty; after that
    /// both return `None`. Nothing is added to the queue after the call. `now` is the host clock
    /// at the call, which the farewell's own timers are stamped with.
    pub fn close(&mut self, now: Instant) {
        self.now_us = now.as_micros();
        if self.closed {
            return;
        }
        self.shut(now);
    }

    /// Close every connection and take no more input; the queued events stay.
    fn shut(&mut self, now: Instant) {
        self.closed = true;
        self.sniffing.clear();
        let mut seen: BTreeSet<ConnId> = BTreeSet::new();
        let mut order: Vec<ConnId> = Vec::new();
        for action in self.actions.drain(..) {
            if let Action::Close { conn } = action
                && seen.insert(conn)
            {
                order.push(conn);
            }
        }
        self.push_srt_shutdown();
        let mut live: Vec<ConnId> = self.known_conns.keys().copied().collect();
        live.extend(self.refused_conns.iter().copied());
        if let Src::Adaptive(h) = &self.source {
            live.extend(h.conns());
        }
        live.sort_unstable();
        order.extend(live.into_iter().filter(|c| seen.insert(*c)));
        self.actions
            .extend(order.into_iter().map(|conn| Action::Close { conn }));
        match &mut self.source {
            Src::Rtsp(r) => {
                r.take_actions();
                r.close();
                let actions = r.take_actions();
                self.actions.extend(actions);
            }
            Src::Rtmp(r) => {
                let conn = r.conn();
                r.take_actions();
                r.close();
                if let Some(conn) = conn
                    && !seen.contains(&conn)
                {
                    self.actions.push_back(Action::Close { conn });
                }
            }
            _ => {}
        }
        self.known_conns.clear();
        self.refused_conns.clear();
        self.conn_auth.clear();
        self.live_conn = None;
        self.clear_read_ahead(now);
    }

    fn flush_rtsp(&mut self) {
        if let Src::Rtsp(r) = &mut self.source {
            r.sync_wake(Instant::from_micros(self.now_us));
            self.actions.extend(r.take_actions());
            let events = r.take_events();
            for e in events {
                self.screen_passthrough(e);
            }
            let evs = self.buffer.drain();
            for e in evs {
                self.events.push_back(e);
            }
            self.refresh_read_ahead(Instant::from_micros(self.now_us));
        }
    }

    fn flush_rtmp(&mut self) {
        if let Src::Rtmp(r) = &mut self.source {
            r.sync_wake(self.now_us);
            self.actions.extend(r.take_actions());
            let events = r.take_events();
            for e in events {
                self.screen_passthrough(e);
            }
            let evs = self.buffer.drain();
            for e in evs {
                self.events.push_back(e);
            }
        }
    }

    fn screen_passthrough(&mut self, mut e: Event) {
        if self.closed {
            return;
        }
        if let Event::Damage(damage) = e {
            self.publish_damage(damage);
            return;
        }
        self.note_read_ahead(&e);
        match &mut e {
            Event::Tracks(specs) => {
                self.jump.on_tracks(specs);
                self.buffer_tracks(specs);
                let resolution = self.declaration.on_tracks(specs);
                self.apply_rendered(resolution);
            }
            Event::Discontinuity => {
                self.jump.clear();
                self.buffer_reconnected();
            }
            Event::Sample {
                track,
                sample,
                join,
            } => match self.buffer_sample(*track, sample) {
                Some(j) => *join = j,
                None => return,
            },
            _ => {}
        }
        self.events.push_back(e);
    }

    fn buffer_tracks(&mut self, specs: &[TrackSpec]) {
        self.buffer.retain_tracks(self.now_us, specs);
        for spec in specs {
            self.buffer.on_track_added(self.now_us, spec);
        }
    }

    /// Every sample handed to the host has its end reported to the controller in the same call;
    /// `on_data` does it at its chunk boundary, every other entry point that releases samples
    /// ends here.
    fn settle_buffer(&mut self) {
        self.buffer.flush_pending(self.now_us);
        let evs = self.buffer.drain();
        self.events.extend(evs);
    }

    fn buffer_reconnected(&mut self) {
        self.buffer.rejoin();
        self.buffer.hint(self.now_us, Hint::Reconnected);
    }

    fn buffer_sample(&mut self, track: TrackId, sample: &Sample) -> Option<Option<JoinDecision>> {
        if !self.jump.screen(track, sample) {
            self.stale_dropped = self.stale_dropped.saturating_add(1);
            return None;
        }
        let mut join = self.buffer.join_sample(track, sample);
        if self.jump.is_jump(track, sample, join, self.now_us) {
            let handled = self.jump.already_handled();
            self.emit(Event::Discontinuity);
            self.read_ahead.reset_timeline();
            self.jump.begin_epoch(track, sample);
            if !handled {
                self.buffer.on_demux_discontinuity(self.now_us);
                join = self.buffer.join_sample(track, sample);
            }
        }
        self.jump.record(track, sample, join, self.now_us);
        self.buffer.on_sample(track, sample, join);
        Some(join)
    }

    fn flush_adaptive(&mut self) {
        if let Src::Adaptive(h) = &self.source {
            self.read_ahead.set_in_flight(h.media_bytes_in_flight());
        }
        self.drain_adaptive();
        self.read_ahead.settle();
        self.refresh_read_ahead(Instant::from_micros(self.now_us));
    }

    fn drain_adaptive(&mut self) {
        let Src::Adaptive(h) = &mut self.source else {
            return;
        };
        self.actions.extend(h.take_actions());
        self.playout.set_source(h.playout_source());
        let events = h.take_events();
        for mut e in events {
            match &mut e {
                Event::Tracks(specs) => self.hls_joins.on_tracks(specs),
                Event::Discontinuity => self.hls_joins.rejoin(),
                Event::Sample {
                    track,
                    sample,
                    join,
                } => {
                    if !self.jump.screen(*track, sample) {
                        self.stale_dropped = self.stale_dropped.saturating_add(1);
                        continue;
                    }
                    *join = self.hls_joins.push(*track, sample);
                    if self.jump.is_jump(*track, sample, *join, self.now_us) {
                        self.emit(Event::Discontinuity);
                        self.jump.begin_epoch(*track, sample);
                        self.hls_joins.rejoin();
                        *join = self.hls_joins.push(*track, sample);
                    }
                    self.jump.record(*track, sample, *join, self.now_us);
                }
                _ => {}
            }
            self.emit(e);
        }
    }

    fn emit(&mut self, e: Event) {
        if self.closed {
            return;
        }
        if let Event::Damage(damage) = e {
            self.publish_damage(damage);
            return;
        }
        self.note_read_ahead(&e);
        match &e {
            Event::Tracks(specs) => {
                self.jump.on_tracks(specs);
                self.playout.on_tracks(specs);
            }
            Event::Sample {
                track,
                sample,
                join,
            } => self.playout.on_sample(*track, sample, *join),
            Event::Discontinuity => {
                self.jump.clear();
                self.playout.reset();
            }
            Event::Status(Status::Ended) => {
                self.playout.on_ended();
                self.drain_playout();
                self.events.push_back(e);
                return;
            }
            _ => {}
        }
        let announced = match &e {
            Event::Tracks(specs) if !matches!(self.source, Src::Adaptive(_)) => Some(specs.clone()),
            _ => None,
        };
        self.events.push_back(e);
        if let Some(specs) = announced {
            let resolution = self.declaration.on_tracks(&specs);
            self.apply_rendered(resolution);
        }
        self.drain_playout();
    }

    fn drain_playout(&mut self) {
        let evs = self.playout.drain();
        self.events.extend(evs);
    }

    fn alloc_conn(&mut self, url: Url) -> ConnId {
        let raw = loop {
            let candidate = self.next_conn;
            self.next_conn = candidate.checked_add(1).unwrap_or(FIRST_CONN_ID);
            if !self.known_conns.contains_key(&ConnId::new(candidate)) {
                break candidate;
            }
        };
        let id = ConnId::new(raw);
        self.known_conns.insert(id, url);
        id
    }

    fn attach_identity(&self, action: &mut Action) {
        let Some(identity) = &self.identity else {
            return;
        };
        let any = self.config.client_identity_scope == ClientIdentityScope::AnyHttps;
        let session = self.auth.origin();
        match action {
            Action::HttpRequest {
                url,
                identity: slot,
                ..
            } if url.scheme() == SCHEME_HTTPS && (any || url.origin() == session.origin()) => {
                *slot = Some(identity.clone());
            }
            Action::TcpConnect {
                host,
                port,
                tls: true,
                identity: slot,
                ..
            } => {
                let session_port = session.port().unwrap_or(match session.scheme() {
                    SCHEME_RTMPS => RTMPS_DEFAULT_PORT,
                    SCHEME_HTTPS => HTTPS_DEFAULT_PORT,
                    _ => RTSPS_DEFAULT_PORT,
                });
                let same_host = session
                    .host_str()
                    .is_some_and(|h| h.trim_matches(['[', ']']).eq_ignore_ascii_case(host));
                if any || (same_host && session_port == *port) {
                    *slot = Some(identity.clone());
                }
            }
            _ => {}
        }
    }

    fn push_srt_shutdown(&mut self) {
        let Some(conn) = self.live_conn else {
            return;
        };
        let Src::Datagram { datagram, .. } = &mut self.source else {
            return;
        };
        if let Some(bytes) = datagram.shutdown_datagram(self.now_us) {
            self.actions.push_back(Action::Send { conn, bytes });
        }
    }

    fn close_refused_conns(&mut self) {
        let mut conns: Vec<ConnId> = self.refused_conns.drain().collect();
        conns.sort_unstable();
        for conn in conns {
            self.actions.push_back(Action::Close { conn });
        }
    }

    fn fail_connect(&mut self, conn: ConnId) {
        self.known_conns.remove(&conn);
        self.conn_auth.remove(&conn);
        if self.live_conn == Some(conn) {
            self.live_conn = None;
            self.clear_read_ahead(Instant::from_micros(self.now_us));
        }
        self.actions.push_back(Action::Close { conn });
        self.signal_connect_failure();
    }

    fn signal_connect_failure(&mut self) {
        if let Src::TsHttp(ts) = &mut self.source {
            ts.on_failure(Instant::from_micros(self.now_us));
        }
        self.buffer.hint(self.now_us, Hint::SourceError);
        self.drain_source();
        let evs = self.buffer.drain();
        for e in evs {
            self.events.push_back(e);
        }
    }

    fn drain_source(&mut self) {
        while !self.closed {
            let item = match &mut self.source {
                Src::TsHttp(ts) | Src::Datagram { ts, .. } => ts.poll_item(),
                _ => return,
            };
            let Some(item) = item else {
                break;
            };
            let Some(e) = item else {
                self.buffer.on_demux_discontinuity(self.now_us);
                self.playout.reset();
                self.jump.note_reset();
                continue;
            };
            match e {
                Event::Finite { .. } => {
                    self.buffer.set_finite();
                    self.playout.engage(Source::Vod);
                    self.emit(e);
                }
                Event::Status(Status::Establishing) => {
                    self.buffer.new_connection();
                    self.playout.disengage();
                    self.clear_read_ahead(Instant::from_micros(self.now_us));
                    self.emit(e);
                }
                Event::Tracks(specs) => {
                    self.buffer_tracks(&specs);
                    self.emit(Event::Tracks(specs));
                }
                Event::Sample { track, sample, .. } => {
                    let Some(join) = self.buffer_sample(track, &sample) else {
                        continue;
                    };
                    self.emit(Event::Sample {
                        track,
                        sample,
                        join,
                    });
                }
                Event::Discontinuity => {
                    self.buffer_reconnected();
                    self.emit(e);
                }
                other => {
                    self.emit(other);
                }
            }
        }
        let evs = self.buffer.drain();
        for e in evs {
            self.events.push_back(e);
        }
        loop {
            let action = match &mut self.source {
                Src::TsHttp(ts) | Src::Datagram { ts, .. } => ts.poll_action(),
                _ => None,
            };
            match action {
                Some(ta) if !self.closed => self.map_source_action(ta),
                _ => break,
            }
        }
        self.sync_expected();
        let held = match &self.source {
            Src::TsHttp(ts) | Src::Datagram { ts, .. } => ts.holds_samples(),
            _ => false,
        };
        self.read_ahead.set_samples_held(held);
        self.refresh_read_ahead(Instant::from_micros(self.now_us));
        self.sync_ts_wake();
    }

    fn sync_ts_wake(&mut self) {
        if self.closed || self.auth.is_waiting() {
            return;
        }
        let (ts_deadline, datagram_deadline) = match &self.source {
            Src::TsHttp(ts) => (ts.next_deadline(), None),
            Src::Datagram { datagram, ts } => {
                (ts.next_deadline(), datagram.next_deadline(self.now_us))
            }
            _ => return,
        };
        let Some(deadline) = ts_deadline.into_iter().chain(datagram_deadline).min() else {
            return;
        };
        let now = Instant::from_micros(self.now_us);
        // A deadline already passed is due on this poll (which raises the work); re-poll one tick
        // out so the session that fired it re-arms the next one. A deadline that fits no instant
        // is no deadline and arms no wake.
        if deadline <= now {
            self.arm_ts_wake(now.checked_add(self.config.wake_tick));
            return;
        }
        self.arm_ts_wake(Some(deadline));
    }

    /// Emit [`Action::WakeAt`] for `at` unless a wake this poll already holds fires no later, and
    /// remember it. `None` is a wake the host clock cannot reach: it is never emitted.
    fn arm_ts_wake(&mut self, at: Option<Instant>) {
        let now = Instant::from_micros(self.now_us);
        let outstanding = self.ts_wake == at
            || at.is_some_and(|at| self.ts_wake.is_some_and(|w| w > now && w < at));
        if outstanding {
            return;
        }
        if let Some(at) = at {
            self.actions.push_back(Action::WakeAt(at));
        }
        self.ts_wake = at;
    }

    /// Wait `after` before reopening a TS source: the policy's own backoff, measured from the
    /// last instant the host gave the session.
    fn schedule_reconnect(&mut self, after: Duration) {
        let at = Instant::from_micros(self.now_us).checked_add(after);
        self.arm_ts_wake(at);
    }

    fn map_source_action(&mut self, a: TsAction) {
        match a {
            TsAction::Open { .. } if matches!(self.source, Src::Datagram { .. }) => {
                let target = match &self.source {
                    Src::Datagram { ts, .. } => ts.url().clone(),
                    _ => return,
                };
                let conn = self.alloc_conn(target);
                if let Src::Datagram { datagram, .. } = &mut self.source {
                    let bind = datagram.bind_action(conn);
                    self.actions.push_back(bind);
                }
                self.publish_sdp_output();
            }
            TsAction::Open { .. } => {
                self.redirect_count = 0;
                self.close_refused_conns();
                let Src::TsHttp(ts) = &mut self.source else {
                    return;
                };
                ts.flush_refused();
                let target = ts.url().clone();
                let conn = self.alloc_conn(target.clone());
                let headers = self
                    .auth
                    .request_headers(&target, Instant::from_micros(self.now_us));
                let authed = has_authorization(&headers);
                self.conn_auth.insert(
                    conn,
                    ConnAuth {
                        authed,
                        stale_replayed: false,
                        replays: 0,
                    },
                );
                self.actions.push_back(Action::HttpRequest {
                    conn,
                    method: http::Method::GET,
                    url: target.clone(),
                    headers: crate::headers::to_header_map(&headers),
                    byte_range: None,
                    identity: None,
                });
            }
            TsAction::Abort => {
                let mut conns: Vec<ConnId> = self.known_conns.keys().copied().collect();
                conns.sort_unstable();
                self.push_srt_shutdown();
                for conn in conns {
                    self.actions.push_back(Action::Close { conn });
                }
                self.known_conns.clear();
                self.conn_auth.clear();
                self.live_conn = None;
                self.clear_read_ahead(Instant::from_micros(self.now_us));
            }
            TsAction::Reconnect { after } => self.schedule_reconnect(after),
        }
    }

    /// Samples dropped because they still carried the timeline that a detected jump left: after
    /// [`Event::Discontinuity`] from a jump, every other track delivers nothing until its first
    /// sample lies within [`TimelineJumpConfig::forward_slack`](transmux::TimelineJumpConfig) of
    /// the new timeline's first sample.
    pub fn stale_samples_dropped(&self) -> u64 {
        self.stale_dropped
    }

    /// Samples dropped because the host did not drain the queue within
    /// [`Config::max_queued_events`]. A dropped sample leaves an [`Event::Discontinuity`] in its
    /// place; coalesced [`Event::Starved`] and transient [`Status`] events are not counted.
    pub fn dropped_events(&self) -> u64 {
        self.events.dropped()
    }
}

/// The head of a 2xx answer that declares a `Content-Encoding`, kept with the first bytes of its
/// body until they say whether the body is really encoded.
struct Sniffing {
    status: StatusCode,
    headers: HeaderMap,
    encoding: String,
    at: Instant,
    body: Vec<u8>,
}

fn has_authorization(headers: &[(String, String)]) -> bool {
    broadcast_auth::carries_credentials(&crate::headers::to_header_map(headers))
}

fn has_mpd_extension(url: &Url) -> bool {
    std::path::Path::new(url.path())
        .extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("mpd"))
}

fn has_playlist_extension(url: &Url) -> bool {
    std::path::Path::new(url.path())
        .extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("m3u8") || e.eq_ignore_ascii_case("m3u"))
}

fn is_smooth_manifest(url: &Url) -> bool {
    let seg = url.path().rsplit('/').next().unwrap_or("");
    if !seg.eq_ignore_ascii_case("Manifest") {
        return false;
    }
    !url.query_pairs()
        .any(|(key, _)| key.eq_ignore_ascii_case("format"))
}

impl core::fmt::Debug for Session {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("Session")
            .field("closed", &self.closed)
            .field("now_us", &self.now_us)
            .field("auth", &self.auth)
            .finish_non_exhaustive()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    trait TestSource {
        fn ts_source_mut(&mut self) -> &mut TsHttpSource;
    }

    impl TestSource for Session {
        fn ts_source_mut(&mut self) -> &mut TsHttpSource {
            let Src::TsHttp(ts) = &mut self.source else {
                panic!("a TS-over-HTTP session");
            };
            ts
        }
    }

    #[test]
    fn a_manifest_url_with_a_format_query_is_not_smooth_even_when_encoded() {
        for (url, smooth) in [
            ("http://h/a.ism/Manifest", true),
            ("http://h/a.ism/Manifest?x=1", true),
            ("http://h/a.ism/Manifest?format=mpd-time-csf", false),
            ("http://h/a.ism/Manifest?x=1&Format=m3u8", false),
            ("http://h/a.ism/Manifest?%66ormat=mpd", false),
            ("http://h/a.ism/Manifest?x=format%3Dmpd", true),
        ] {
            let url = Url::parse(url).expect("URL");
            assert_eq!(is_smooth_manifest(&url), smooth, "{url}");
        }
    }

    #[test]
    fn nothing_is_told_after_the_error_of_a_refused_report() {
        use broadcast_core::damage::{Damage, DamageKind, DamagePolicy, Severity};
        let policy = DamagePolicy::default().fail_on(Severity::Degraded);
        let mut session = Session::open(
            Url::parse("http://o.test/a.ts").expect("URL"),
            crate::test_support::config().with_damage_policy(policy),
            Instant::ZERO,
        )
        .expect("session");
        let lost = Damage::new(DamageKind::MediaUnitDropped, Severity::Degraded, "a unit");
        session.events.push_back(Event::Discontinuity);
        session.publish_damage(lost);
        session.events.push_back(Event::Discontinuity);
        let told: Vec<Event> = core::iter::from_fn(|| session.next_event()).collect();
        assert!(matches!(
            told[..],
            [
                Event::Discontinuity,
                Event::Damage(_),
                Event::Error { fatal: true, .. }
            ]
        ));
    }

    #[test]
    fn an_unauthenticated_replay_lineage_is_capped() {
        let fresh = ConnAuth::default();
        const CAP: u32 = 3;
        assert!(replay_allowed(fresh, false, CAP));
        let spent = ConnAuth {
            replays: CAP,
            ..ConnAuth::default()
        };
        assert!(!replay_allowed(spent, false, CAP));
        assert!(
            replay_allowed(spent, true, CAP),
            "an authenticated replay is not capped"
        );
    }

    #[test]
    fn alloc_conn_skips_live_ids_when_the_counter_wraps() {
        let mut session = Session::open(
            Url::parse("http://example/live.ts").unwrap(),
            crate::test_support::config(),
            Instant::ZERO,
        )
        .unwrap();
        let url = Url::parse("http://example/live.ts").unwrap();
        session.next_conn = u32::MAX;
        let a = session.alloc_conn(url.clone());
        assert_eq!(a, ConnId::new(u32::MAX));
        let b = session.alloc_conn(url.clone());
        assert_eq!(b, ConnId::new(FIRST_CONN_ID));
        session.next_conn = u32::MAX;
        let c = session.alloc_conn(url);
        assert!(c != a && c != b, "reused live id {c}");
        assert_ne!(c, ConnId::new(0));
    }

    #[test]
    fn set_rendered_tracks_on_hls_sets_the_buffer_rendered_set_directly() {
        let config = Config {
            kind: crate::SourceKind::Hls,
            ..crate::test_support::config()
        };
        let mut session = Session::open(
            Url::parse("http://example/live.m3u8").unwrap(),
            config,
            Instant::ZERO,
        )
        .unwrap();
        assert!(matches!(session.source, Src::Adaptive(_)));
        session.set_rendered_tracks(&[TrackId::new(7)], Instant::from_micros(1));
        assert!(
            session.buffer.rendered_explicit(),
            "the adaptive branch renders the declared set, not the default"
        );
    }

    #[test]
    fn set_rendered_tracks_on_rtsp_sets_the_buffer_rendered_set_directly() {
        let config = Config {
            kind: crate::SourceKind::Rtsp,
            ..crate::test_support::config()
        };
        let mut session = Session::open(
            Url::parse("rtsp://camera.example/live").unwrap(),
            config,
            Instant::ZERO,
        )
        .unwrap();
        assert!(matches!(session.source, Src::Rtsp(_)));
        session.set_rendered_tracks(&[TrackId::new(7)], Instant::from_micros(1));
        assert!(
            session.buffer.rendered_explicit(),
            "the RTSP branch renders the declared set, not the default"
        );
    }

    #[test]
    fn a_pending_declaration_does_not_expect_a_kind_that_is_not_missing() {
        let mut session = Session::open(
            Url::parse("http://example/live.ts").unwrap(),
            crate::test_support::config(),
            Instant::ZERO,
        )
        .unwrap();
        session.set_rendered_tracks(&[TrackId::new(999)], Instant::from_micros(1));
        assert!(
            !session.buffer.is_expecting(),
            "the source declares no unresolved kind, so nothing is awaited"
        );
        assert!(
            !session.buffer.is_audio_pending(),
            "audio is not missing, so no audio-only cap is armed"
        );
    }

    #[test]
    fn a_tls_connect_to_an_https_session_on_its_default_port_carries_the_identity() {
        let config = Config {
            client_identity: Some(crate::ClientIdentity::handle(7)),
            client_identity_scope: ClientIdentityScope::SessionOrigin,
            ..crate::test_support::config()
        };
        let session = Session::open(
            Url::parse("https://cam.example/live").unwrap(),
            config,
            Instant::ZERO,
        )
        .unwrap();
        let connect = |port| Action::TcpConnect {
            conn: ConnId::new(1),
            host: "cam.example".to_string(),
            port,
            tls: true,
            identity: None,
        };
        let mut default_port = connect(HTTPS_DEFAULT_PORT);
        session.attach_identity(&mut default_port);
        assert!(
            matches!(
                &default_port,
                Action::TcpConnect {
                    identity: Some(_),
                    ..
                }
            ),
            "https defaults to {HTTPS_DEFAULT_PORT}, the session origin's port"
        );
        let mut other_port = connect(8443);
        session.attach_identity(&mut other_port);
        assert!(
            matches!(&other_port, Action::TcpConnect { identity: None, .. }),
            "another port of the same host is not the session origin"
        );
    }

    #[test]
    fn a_tracks_event_without_a_track_removes_it_from_the_buffer_feeder() {
        let data = test_fixtures::read("ts/h264-aac.ts");
        let media = test_harness::collect::media_from_ts(&data[..]).unwrap();
        let specs: Vec<transmux::TrackSpec> = media.tracks.into_iter().map(|t| t.spec).collect();
        assert_eq!(specs.len(), 2);
        let mut session = Session::open(
            Url::parse("http://example/live.ts").unwrap(),
            crate::test_support::config(),
            Instant::ZERO,
        )
        .unwrap();
        session
            .ts_source_mut()
            .inject(Some(Event::Tracks(specs.clone())));
        session.drain_source();
        assert!(specs.iter().all(|s| session.buffer.has_track(s.track_id)));
        session
            .ts_source_mut()
            .inject(Some(Event::Tracks(specs[1..].to_vec())));
        session.drain_source();
        assert!(!session.buffer.has_track(specs[0].track_id));
        assert!(session.buffer.has_track(specs[1].track_id));
    }

    #[test]
    fn default_rendered_tracks_is_the_lowest_id_whatever_the_resolution_order() {
        const LOW_AUDIO: u32 = 20;
        const HIGH_AUDIO: u32 = 30;
        let data = test_fixtures::read("ts/h264-aac.ts");
        let media = test_harness::collect::media_from_ts(&data[..]).unwrap();
        let video = media
            .tracks
            .iter()
            .find(|t| transmux::LiveJoin::for_config(&t.spec.config).is_some())
            .unwrap()
            .spec
            .clone();
        let audio = media
            .tracks
            .iter()
            .find(|t| t.spec.config.audio_sample_rate().is_some())
            .unwrap()
            .spec
            .clone();
        let with_id = |spec: &transmux::TrackSpec, id: u32| {
            let mut s = spec.clone();
            s.track_id = TrackId::new(id);
            s
        };
        let low = with_id(&audio, LOW_AUDIO);
        let high = with_id(&audio, HIGH_AUDIO);
        let mut session = Session::open(
            Url::parse("http://example/live.ts").unwrap(),
            crate::test_support::config(),
            Instant::ZERO,
        )
        .unwrap();
        assert_eq!(session.default_rendered_tracks(), (None, None));
        session
            .ts_source_mut()
            .inject(Some(Event::Tracks(vec![high.clone()])));
        session.drain_source();
        assert_eq!(
            session.default_rendered_tracks(),
            (None, Some(high.track_id))
        );
        session.ts_source_mut().inject(Some(Event::Tracks(vec![
            high.clone(),
            video.clone(),
            low.clone(),
        ])));
        session.drain_source();
        assert_eq!(
            session.default_rendered_tracks(),
            (Some(video.track_id), Some(low.track_id))
        );
    }

    #[cfg(feature = "test-seams")]
    fn pcr_hints(session: &Session) -> usize {
        session
            .buffer_input_log()
            .iter()
            .filter(|l| {
                matches!(
                    l,
                    buffering_runtime::input_log::Input::Hint {
                        hint: Hint::PcrDiscontinuity,
                        ..
                    }
                )
            })
            .count()
    }

    #[cfg(feature = "test-seams")]
    #[test]
    fn a_pcr_discontinuity_coinciding_with_a_jump_hints_and_rearms_once() {
        const TICKS_PER_FRAME: i64 = 3_600;
        const JUMP_TICKS: i64 = 30 * 90_000;
        let data = test_fixtures::read("ts/h264-aac.ts");
        let media = test_harness::collect::media_from_ts(&data[..]).unwrap();
        let video = media
            .tracks
            .into_iter()
            .find(|t| transmux::LiveJoin::for_config(&t.spec.config).is_some())
            .unwrap();
        let id = video.spec.track_id;
        let at = |i: usize, pts: i64| {
            let mut s = video.samples[i].clone();
            if let Some(t) = s.timing.as_mut() {
                t.shift(pts - t.dts().unwrap_or(pts));
            } else {
                s.timing = Some(transmux::ir::SampleTiming::timed(pts, pts));
            }
            Event::Sample {
                track: id,
                sample: s,
                join: None,
            }
        };
        let config = Config {
            record_buffer_inputs: true,
            ..crate::test_support::config()
        };
        let mut session = Session::open(
            Url::parse("http://example/live.ts").unwrap(),
            config,
            Instant::ZERO,
        )
        .unwrap();
        session
            .ts_source_mut()
            .inject(Some(Event::Tracks(vec![video.spec.clone()])));
        for i in 0..6 {
            session
                .ts_source_mut()
                .inject(Some(at(i, i as i64 * TICKS_PER_FRAME)));
        }
        session.ts_source_mut().inject(None);
        session
            .ts_source_mut()
            .inject(Some(at(0, 6 * TICKS_PER_FRAME)));
        session
            .ts_source_mut()
            .inject(Some(at(1, 7 * TICKS_PER_FRAME + JUMP_TICKS)));
        session.drain_source();
        let mut discontinuities = 0;
        while let Some(e) = session.events.pop_front() {
            if matches!(e, Event::Discontinuity) {
                discontinuities += 1;
            }
        }
        assert_eq!(discontinuities, 1, "the host is told once");
        assert_eq!(
            pcr_hints(&session),
            1,
            "the demuxer already hinted and re-armed; the jump must not do it again"
        );
    }
}
