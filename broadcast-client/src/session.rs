//! Public [`Session`] implementation.

use alloc::collections::{BTreeSet, VecDeque};
use alloc::string::String;
use alloc::vec::Vec;
use std::collections::HashMap;

use http::{HeaderMap, StatusCode};
use url::Url;

use crate::ClientIdentityScope;
use crate::ConnId;
use crate::error::{Error, TransportError};
use crate::events::{Action, Config, ErrorKind, Event, ReadAhead, SourceKind, Status};
use crate::headers;
use crate::playout::Playout;
use crate::queue::EventQueue;
use crate::read_ahead::{Pull, ReadAheadTracker};
use crate::source::api::{Cx, Said, Source};
use crate::source::dash::DashSource;
use crate::source::datagram::Datagram;
use crate::source::datagram_pull::DatagramPull;
use crate::source::fetch::conn::ConnAlloc;
use crate::source::hls_session::HlsSession;
use crate::source::rtmp::{RtmpSource, SCHEME_RTMP, SCHEME_RTMPS};
use crate::source::rtsp::RtspSource;
use crate::source::smooth::SmoothSource;
use crate::source::ts_http::TsHttpSource;
use crate::source::ts_http_hold::{HoldLimits, StreamKind};
use crate::source::ts_http_pull::TsHttpPull;
use broadcast_auth::AuthState;
use broadcast_core::ids::TrackId;
use broadcast_net::mono_utc::MonoUtc;
use buffering_runtime::{Hint, instant_micros};
use rtmp_runtime::target::RTMPS_DEFAULT_PORT;
use transmux::JumpDetector;
use transmux::{JoinDecision, Sample, TrackSpec};

use broadcast_common::clock33::Clock27;
use broadcast_core::stage::Instant;
use broadcast_core::timescale::{Rounding, Timescale, rescale};

const SCHEME_HTTP: &str = "http";
const SCHEME_HTTPS: &str = "https";
const SCHEME_RTSP: &str = "rtsp";
const SCHEME_RTSPS: &str = "rtsps";
const SCHEME_UDP: &str = "udp";
const SCHEME_RTP: &str = "rtp";
const SCHEME_SRT: &str = "srt";
const RTSPS_DEFAULT_PORT: u16 = 322;
const HTTPS_DEFAULT_PORT: u16 = 443;

/// The source a session plays, one of them.
enum Src {
    /// TS over HTTP.
    TsHttp(Box<TsHttpPull>),
    /// A UDP, RTP or SRT socket, with the TS source it feeds.
    Datagram(Box<DatagramPull>),
    Hls(Box<HlsSession>),
    Dash(Box<DashSource>),
    Smooth(Box<SmoothSource>),
    /// RTSP over TCP.
    Rtsp(Box<RtspSource>),
    /// RTMP play.
    Rtmp(Box<RtmpSource>),
}

impl Src {
    fn source(&mut self) -> &mut dyn Source {
        match self {
            Self::TsHttp(source) => &mut **source,
            Self::Datagram(source) => &mut **source,
            Self::Hls(source) => &mut **source,
            Self::Dash(source) => &mut **source,
            Self::Smooth(source) => &mut **source,
            Self::Rtsp(source) => &mut **source,
            Self::Rtmp(source) => &mut **source,
        }
    }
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
    auth: &mut AuthState,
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
        Kind::TsHttp => Src::TsHttp(Box::new(TsHttpPull::new(ts()?, config))),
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
                    config.profile,
                )?),
            };
            Src::Datagram(Box::new(DatagramPull::new(datagram, ts()?, config)))
        }
        Kind::Hls => Src::Hls(Box::new(HlsSession::new(url, config, seed)?)),
        Kind::Dash => Src::Dash(Box::new(DashSource::new(
            url,
            config,
            ConnAlloc::new(),
            seed,
        )?)),
        Kind::Smooth => Src::Smooth(Box::new(SmoothSource::new(
            url,
            config,
            ConnAlloc::new(),
            seed,
        )?)),
        Kind::Rtmp => Src::Rtmp(Box::new(RtmpSource::new(
            url,
            &config.ts_http,
            config.rtmp_play,
            config.profile,
            now,
        )?)),
        Kind::Rtsp => {
            let mut rtsp = Box::new(RtspSource::new(
                url,
                &config.ts_http,
                config.max_redirects,
                now,
                config.loss_event_bound()?,
                config.rtsp_limits,
                config.max_sdp_tracks,
                config.profile,
                config.rtsp_version,
            )?);
            rtsp.on_credentials(&mut Cx {
                now,
                auth,
                wall: None,
            });
            Src::Rtsp(rtsp)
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
    now: Instant,
    config: Config,
    auth: AuthState,
    source: Src,
    identity: Option<alloc::sync::Arc<crate::ClientIdentity>>,
    open: BTreeSet<ConnId>,
    undeclared: BTreeSet<StreamKind>,
    encoding_refused: bool,
    sniffing: HashMap<ConnId, Sniffing>,
    suspect_encoding: Option<String>,
    held_event: Option<Event>,
    actions: VecDeque<Action>,
    events: EventQueue,
    buffer: crate::buffer::Feeder,
    playout: Playout,
    jump: JumpDetector,
    declaration: crate::rendered::Declaration,
    stale_dropped: u64,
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

    /// Open a session seeded with stall memory.
    pub fn open_with_memory(
        url: Url,
        config: Config,
        now: Instant,
        seed: Option<buffering_runtime::StallMemorySnapshot>,
    ) -> Result<Self, Error> {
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
        let (pull, read_ahead) = match kind {
            Kind::Hls | Kind::Dash | Kind::Smooth => (Pull::Segments, config.ts_http.read_ahead),
            Kind::TsHttp | Kind::Rtsp => (Pull::Connection, config.ts_http.read_ahead),
            Kind::Datagram | Kind::Rtmp => (Pull::Connection, ReadAhead::Unlimited),
        };
        let read_ahead = ReadAheadTracker::new(
            read_ahead,
            config.ts_http.read_ahead_slice,
            config.ts_http.max_read_ahead_slices,
            pull,
        );
        let config_silence_margin = config.track_silence_margin;
        let jump = JumpDetector::new(config.timeline_jump);
        let event_cap = config.max_queued_events;
        let config_keep_lane_ceiling = config.keep_lane_ceiling;
        let event_byte_budget = config.max_queued_bytes;
        let record_inputs = config.record_buffer_inputs;
        let record_cap = config.max_recorded_buffer_inputs;
        let playout = Playout::new(config.playout);
        let mut buffer = crate::buffer::Feeder::new(
            buffer_cfg,
            seed,
            start_pending_wait,
            start_pending_hard_cap,
            max_reorder_ahead,
            config_silence_margin,
        );
        buffer.set_recording(record_inputs, record_cap);
        let mut auth = AuthState::new(
            url.clone(),
            config.extra_headers.clone(),
            config.auth_limits,
        );
        auth.seed_cookies(&config.initial_cookies);
        if let Some(creds) = userinfo {
            auth.set_credentials(creds);
        }
        // The retry jitter is seeded from the open instant, so two sessions opened at one instant
        // behave identically and a caller's replay is reproducible.
        let jitter_seed = now.as_micros();
        let source = build_source(kind, &url, &config, now, jitter_seed, &mut auth)?;
        let mut session = Self {
            closed: false,
            now,
            config,
            auth,
            source,
            identity: config_identity,
            open: BTreeSet::new(),
            undeclared: BTreeSet::new(),
            encoding_refused: false,
            sniffing: HashMap::new(),
            suspect_encoding: None,
            held_event: None,
            actions: VecDeque::new(),
            events: EventQueue::new(event_cap, event_byte_budget, config_keep_lane_ceiling),
            buffer,
            playout,
            jump,
            declaration: crate::rendered::Declaration::default(),
            stale_dropped: 0,
            wall: None,
            payload_bytes: 0,
            read_ahead,
            read_ahead_wake: None,
            paused_conn: None,
            track_timescales: alloc::collections::BTreeMap::new(),
        };
        if pull == Pull::Segments {
            session.on_said(Said::Playout(crate::playout::Liveness::Live {
                target_duration_secs: None,
            }));
        }
        Ok(session)
    }

    /// Poll next action.
    pub fn poll(&mut self, now: Instant) -> Option<Action> {
        if self.closed && self.actions.is_empty() {
            return None;
        }
        if !self.closed {
            self.now = now;
            self.feed(now, |source, cx| source.on_deadline(cx));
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
        if self.closed {
            return;
        }
        self.now = now;
        if status.is_success()
            && let Some(encoding) = crate::content_encoding::declared(headers)
            && self.open.contains(&conn)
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
        self.feed(now, |source, cx| {
            source.on_response(conn, status, headers, cx);
        });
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
        self.act(Action::Close { conn });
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
        if self.closed {
            return;
        }
        if self.sniffing.contains_key(&conn) {
            self.sniff_chunk(conn, bytes, now);
            return;
        }
        self.feed(now, |source, cx| source.on_data(conn, bytes, cx));
    }

    /// Closed callback.
    pub fn on_closed(&mut self, conn: ConnId, error: Option<TransportError>, now: Instant) {
        if self.closed {
            return;
        }
        self.release_sniffed(conn, now);
        self.gone(conn);
        self.feed(now, |source, cx| source.on_closed(conn, error.as_ref(), cx));
    }

    /// The host established the TCP connection requested by [`Action::TcpConnect`] (RTSP).
    ///
    /// `now` is the host clock when the connection stood: what the source times from the start of
    /// the connection (RTSP's probe for version 2.0) runs from there, not from the connect request.
    /// A failed connect is reported with [`Session::on_closed`] and an error instead.
    pub fn on_connected(&mut self, conn: ConnId, now: Instant) {
        if self.closed {
            return;
        }
        self.feed(now, |source, cx| source.on_connected(conn, cx));
    }

    /// Payload bytes the session has accepted from its source: HTTP body bytes of a
    /// TS-over-HTTP session, every response body byte of an HLS, DASH or Smooth session, every
    /// byte an RTSP or RTMP connection delivers (replies and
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

    /// The read-ahead measure's view of one event: track timescales and sample
    /// ends feed the time and byte leads, and a discontinuity re-baselines the
    /// timeline the byte queue describes.
    fn note_read_ahead(&mut self, event: &Event) {
        if !self.read_ahead.enabled() {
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

    fn refresh_read_ahead(&mut self) -> bool {
        let now = self.now;
        if self.read_ahead.is_on_connection() && self.open.is_empty() {
            self.forget_read_ahead();
            return false;
        }
        let pause = self.read_ahead.pause_due(now);
        let turned = pause || self.read_ahead.resume_due(now);
        if turned {
            self.read_ahead.set_paused(pause);
            self.ask(now, |source, cx| source.set_read_paused(pause, cx));
        }
        let wake = self.read_ahead.next_deadline(now);
        if wake != self.read_ahead_wake {
            self.read_ahead_wake = wake;
            self.act_all(wake.map(Action::WakeAt));
        }
        turned
    }

    /// Datagram counters of a UDP, RTP or SRT session; all zero for any other source.
    #[must_use]
    pub fn datagram_stats(&self) -> crate::udp::DatagramStats {
        match &self.source {
            Src::Datagram(source) => source.datagram.stats(),
            _ => Default::default(),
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
                self.shut(self.now);
                self.events.push_back(Event::Damage(error.into_damage()));
                self.events.push_back(Event::Error {
                    kind: crate::events::ErrorKind::DamageRefused,
                    fatal: true,
                });
                self.events.seal();
            }
        }
    }

    fn rtsp(&self) -> Option<&RtspSource> {
        match &self.source {
            Src::Rtsp(rtsp) => Some(rtsp),
            _ => None,
        }
    }

    fn dash(&mut self) -> Option<&mut DashSource> {
        match &mut self.source {
            Src::Dash(dash) => Some(dash),
            _ => None,
        }
    }

    /// RTP packets the RTSP depayloader reported as lost or damaged so far (sequence gaps and
    /// unrecoverable access units); the stream continues past them.
    pub fn rtp_loss_count(&self) -> u64 {
        self.rtsp().map_or(0, RtspSource::loss_events)
    }

    /// Interleaved RTP frames the RTSP depayloader rejected as malformed so far; each costs only
    /// itself.
    pub fn rtp_malformed_count(&self) -> u64 {
        self.rtsp().map_or(0, RtspSource::malformed_frames)
    }

    /// Interleaved RTCP frames routed to the RTSP depayloader so far (sender reports etc.).
    pub fn rtcp_packet_count(&self) -> u64 {
        self.rtsp().map_or(0, RtspSource::rtcp_frames)
    }

    /// Sender Reports the RTSP source could not use in this session: those carrying NTP time zero
    /// (an unsynchronised sender) plus each fresh set refused because the tracks' NTP clocks were
    /// more than an hour apart. Either leaves audio and video on their provisional placement.
    pub fn rtcp_rejected_count(&self) -> u64 {
        self.rtsp().map_or(0, RtspSource::rtcp_rejected)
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
        self.auth.set_credentials(creds);
        if self.config.preemptive_basic {
            self.auth.preauthorize_basic();
        }
        self.feed(now, |source, cx| source.on_credentials(cx));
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
        if let Some(dash) = self.dash() {
            dash.set_wall_clock(now, unix);
            self.listen();
        }
    }

    /// The CMCD session id of a DASH source (CTA-5004-B `sid`): the UUID the
    /// host generated for this playback session, used when the MPD names
    /// none (ISO/IEC 23009-1:2026 Table K.8). Other sources ignore it.
    pub fn set_cmcd_session(&mut self, session_id: String) {
        if let Some(dash) = self.dash() {
            dash.set_cmcd(Some(session_id), None);
        }
    }

    /// The CMCD values only the host knows (buffer length, throughput, play
    /// state, ...) for the requests of a DASH source; see
    /// [`dash_runtime::client::DashClient::set_cmcd_values`].
    pub fn set_cmcd_values(&mut self, values: dash_runtime::cmcd::CmcdPayload) {
        if let Some(dash) = self.dash() {
            dash.set_cmcd(None, Some(values));
        }
    }

    /// Live cookies as `(name, value)` pairs, for the host to persist and pass back as
    /// `Config::initial_cookies`. The values are secrets.
    pub fn cookies(&self) -> Vec<(String, String)> {
        self.auth.cookies(self.now)
    }

    /// Caller-initiated reconnect.
    ///
    /// A finite TS source restarts even after [`Status::Ended`]; an HLS session that has reported
    /// `Ended` ignores the call.
    pub fn reconnect(&mut self, now: Instant) {
        if self.closed {
            return;
        }
        self.feed(now, |source, cx| source.reconnect(cx));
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
        self.select(now, |source, cx| source.select_variant(index, cx))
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
        self.select(now, |source, cx| source.select_audio(index, cx))
    }

    fn select(
        &mut self,
        now: Instant,
        pick: impl FnOnce(&mut dyn Source, &mut Cx<'_>) -> Result<(), Error>,
    ) -> Result<(), Error> {
        let pulls = matches!(self.source, Src::Hls(_) | Src::Dash(_) | Src::Smooth(_));
        if !pulls && self.closed {
            return Err(Error::NotHls);
        }
        let mut done = Ok(());
        self.feed(now, |source, cx| done = pick(source, cx));
        done
    }

    /// Playback position update: the player's current presentation time on
    /// the 27 MHz clock ([`Clock27`]; `None` while it has no position yet).
    pub fn on_playback_position(&mut self, position: Option<Clock27>, now: Instant) {
        if self.closed {
            return;
        }
        self.now = now;
        let pts = position.map(Clock27::ticks);
        self.read_ahead.on_position(pts, now);
        self.buffer.on_playback_position(now, pts);
        self.events.extend(self.buffer.drain());
        self.playout.on_position(pts);
        self.drain_playout();
        self.listen();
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
        if self.closed {
            return;
        }
        self.now = now;
        // A rendition's track is announced when its own playlist is read: the start waits for it.
        if !matches!(self.source, Src::TsHttp(_) | Src::Datagram { .. }) {
            self.buffer.set_rendered(self.now, Some(tracks));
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
        let missing = &self.undeclared;
        let absent = missing.iter().any(|kind| match kind {
            StreamKind::Video => !self.buffer.has_video(),
            StreamKind::Audio => !self.buffer.has_audio(),
        });
        let audio_pending = missing.contains(&StreamKind::Audio) && !self.buffer.has_audio();
        let rendered = !self.buffer.rendered_explicit() || self.declaration.has_pending();
        self.buffer
            .set_expecting(self.now, absent && rendered, audio_pending);
    }

    fn apply_rendered(&mut self, resolution: crate::rendered::Resolution) {
        if resolution.changed {
            let rendered = resolution.rendered.as_deref();
            self.buffer.set_rendered(self.now, rendered);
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
        self.now = now;
        if self.closed {
            return;
        }
        self.buffer.hint(self.now, h);
        self.events.extend(self.buffer.drain());
    }

    /// Re-arm join state without PcrDiscontinuity hint or controller reset. `now` is the host
    /// clock at the call, as for every other input.
    pub fn rejoin(&mut self, now: Instant) {
        self.now = now;
        if self.closed {
            return;
        }
        self.buffer.rejoin();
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
        self.now = now;
        if self.closed {
            return;
        }
        self.shut(now);
    }

    /// Close every connection and take no more input; the queued events stay.
    fn shut(&mut self, now: Instant) {
        self.closed = true;
        self.sniffing.clear();
        self.actions
            .retain(|action| matches!(action, Action::Close { .. }));
        for action in self.source.source().farewell(now) {
            self.act(action);
        }
        let open = core::mem::take(&mut self.open);
        self.actions
            .extend(open.into_iter().map(|conn| Action::Close { conn }));
        self.paused_conn = None;
    }

    /// Queue an action, keeping count of the connections the host holds for this session.
    fn act(&mut self, action: Action) {
        match &action {
            Action::HttpRequest { conn, .. }
            | Action::TcpConnect { conn, .. }
            | Action::UdpBind { conn, .. }
            | Action::UdpConnect { conn, .. } => {
                self.open.insert(*conn);
            }
            Action::Close { conn } if !self.gone(*conn) => return,
            Action::PauseRead { conn } => self.paused_conn = Some(*conn),
            Action::ResumeRead { .. } => self.paused_conn = None,
            _ => {}
        }
        self.actions.push_back(action);
    }

    /// `conn` is over. Whether the session held it.
    fn gone(&mut self, conn: ConnId) -> bool {
        let held = self.open.remove(&conn);
        if held && self.read_ahead.is_on_connection() {
            self.forget_read_ahead();
        }
        held
    }

    fn forget_read_ahead(&mut self) {
        self.paused_conn = None;
        self.read_ahead.reset();
        self.track_timescales.clear();
    }

    fn act_all(&mut self, actions: impl IntoIterator<Item = Action>) {
        for action in actions {
            self.act(action);
        }
    }

    /// Give the source one input and hear all it says to it.
    fn feed(&mut self, now: Instant, input: impl FnOnce(&mut dyn Source, &mut Cx<'_>)) {
        if self.closed {
            return;
        }
        self.now = now;
        self.ask(now, input);
        self.listen();
    }

    fn ask<T>(&mut self, now: Instant, input: impl FnOnce(&mut dyn Source, &mut Cx<'_>) -> T) -> T {
        let cx = &mut Cx {
            now,
            auth: &mut self.auth,
            wall: self.wall.as_ref(),
        };
        input(self.source.source(), cx)
    }

    /// Hear the source out. It does its next step only when asked again, so what it said before
    /// is settled first, and nothing follows the report that ended the session.
    fn listen(&mut self) {
        while !self.closed {
            if let Some(said) = self.ask(self.now, |source, cx| source.next(cx)) {
                self.on_said(said);
                continue;
            }
            self.sync_expected();
            self.settle_buffer();
            self.read_ahead.settle();
            if !self.refresh_read_ahead() {
                return;
            }
        }
    }

    fn on_said(&mut self, said: Said) {
        match said {
            Said::Do(action) => self.act(action),
            Said::Event(event) => self.hear(event),
            Said::Connected => {
                self.buffer.new_connection();
                self.playout.disengage();
                self.forget_read_ahead();
                self.hear(Event::Status(Status::Establishing));
            }
            Said::Playout(source) => {
                self.buffer.set_finite();
                self.playout.engage(source);
            }
            Said::InFlight(bytes) => self.read_ahead.set_in_flight(bytes),
            Said::Restarted => self.playout.reset(),
            Said::ClockJump(step) => {
                let jumps = step.is_none_or(|step| {
                    let moved = rescale(
                        i128::from(step.ticks()).abs(),
                        step.timescale(),
                        Timescale::MICROS,
                        Rounding::TowardZero,
                    );
                    moved > i128::from(instant_micros(self.config.buffer.jitter.discontinuity))
                });
                if jumps {
                    self.buffer.on_demux_discontinuity(self.now);
                    self.playout.reset();
                    self.jump.note_reset();
                }
            }
            Said::Bytes { payload, media } => {
                self.payload_bytes = self.payload_bytes.saturating_add(payload as u64);
                self.read_ahead.on_bytes(media);
            }
            Said::Chunk { len, pcrs } => {
                self.sync_expected();
                self.buffer.on_chunk(self.now, len, &pcrs);
                self.settle_buffer();
            }
            Said::Undeclared { kinds, held } => {
                self.undeclared = kinds;
                self.read_ahead.set_samples_held(held);
            }
            Said::Hint(hint) => {
                self.settle_buffer();
                self.buffer.hint(self.now, hint);
            }
        }
    }

    fn hear(&mut self, mut e: Event) {
        match &mut e {
            Event::Tracks(specs) => self.buffer_tracks(specs),
            Event::Discontinuity => self.buffer_reconnected(),
            Event::Sample {
                track,
                sample,
                join,
            } => match self.buffer_sample(*track, sample) {
                Some(decision) => *join = decision,
                None => return,
            },
            _ => {}
        }
        self.emit(e);
    }

    fn buffer_tracks(&mut self, specs: &[TrackSpec]) {
        self.buffer.retain_tracks(self.now, specs);
        for spec in specs {
            self.buffer.on_track_added(self.now, spec);
        }
    }

    /// Every sample handed to the host has its end reported to the controller in the same call;
    /// `on_data` does it at its chunk boundary, every other entry point that releases samples
    /// ends here.
    fn settle_buffer(&mut self) {
        self.buffer.flush_pending(self.now);
        self.events.extend(self.buffer.drain());
    }

    fn buffer_reconnected(&mut self) {
        self.buffer.rejoin();
        self.buffer.hint(self.now, Hint::Reconnected);
    }

    fn buffer_sample(&mut self, track: TrackId, sample: &Sample) -> Option<Option<JoinDecision>> {
        if !self.jump.screen(track, sample) {
            self.stale_dropped = self.stale_dropped.saturating_add(1);
            return None;
        }
        let mut join = self.buffer.join_sample(track, sample);
        if self.jump.is_jump(track, sample, join, self.now.as_micros()) {
            let handled = self.jump.already_handled();
            self.emit(Event::Discontinuity);
            self.read_ahead.reset_timeline();
            self.jump.begin_epoch(track, sample);
            if !handled {
                self.buffer.on_demux_discontinuity(self.now);
                join = self.buffer.join_sample(track, sample);
            }
        }
        self.jump.record(track, sample, join, self.now.as_micros());
        self.buffer.on_sample(track, sample, join);
        Some(join)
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
            Event::Tracks(specs) => Some(specs.clone()),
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
            .field("now", &self.now)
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
            &mut ts.feed.ts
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
        assert!(matches!(session.source, Src::Hls(_)));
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
        session.listen();
        assert!(specs.iter().all(|s| session.buffer.has_track(s.track_id)));
        session
            .ts_source_mut()
            .inject(Some(Event::Tracks(specs[1..].to_vec())));
        session.listen();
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
        session.listen();
        assert_eq!(
            session.default_rendered_tracks(),
            (None, Some(high.track_id))
        );
        session.ts_source_mut().inject(Some(Event::Tracks(vec![
            high.clone(),
            video.clone(),
            low.clone(),
        ])));
        session.listen();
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
        session.listen();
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
