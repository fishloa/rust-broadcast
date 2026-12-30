//! RTSP source: DESCRIBE, per-track SETUP and PLAY over one TCP connection with RTP/RTCP
//! interleaved in `$` frames (RFC 2326 section 10.12), depayloaded by
//! [`transmux::RtpStreamDepacketiser`].
//!
//! The adapter is sans-IO: it asks the host for a TCP connection and byte writes through
//! [`Action::TcpConnect`] / [`Action::Send`] and reacts to the host's `on_connected` / `on_data` /
//! `on_closed`. The reconnect and stall policy is the TS-over-HTTP one (same [`TsConfig`]).
//!
//! One connection is one [`conn::Conn`]: the engine that runs it on the engine contract
//! (`rtsp_runtime::v1::Client`, or `rtsp_runtime::v2::Client` under `Config::rtsp_version`) and the
//! tracks, plan and depacketiser built from its description. A new connection is a new value; the
//! source keeps only what outlives one: the URL, the caller's limits, the stall and reconnect
//! timers, the aligner's report flags and the version policy.

use alloc::collections::{BTreeSet, VecDeque};
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use crate::ConnId;
use crate::events::{Action, ErrorKind, Event, LossCause, RequestPhase, Status};
use crate::redirect;
use crate::source::fetch::retry::ReconnectTimer;
use crate::source::rtp_sdp::loss_damage;
use crate::source::rtsp_sdp::{
    ParsedSdp, SdpError, SkippedMedia, TrackInit, UnsupportedMode, parse_tracks,
};
use crate::source::wake::WakeSlot;
use crate::tshttp::StarveKind;
use crate::tshttp::TsHttpConfig as TsConfig;
use broadcast_auth::{AuthDecision, AuthState};
use broadcast_core::ids::TrackId;
use broadcast_core::stage::Instant;
use broadcast_net::backoff::mix_seed;
use rtsp_runtime::PlayPlan;
use transmux::{
    AlignOut, CodecConfig, RtpLossEvent, RtpStreamDepacketiser, RtpStreamLimits, RtpStreamTrack,
    Sample, TrackAligner,
};
use url::{Host, Url};

mod version;

use broadcast_net::connection::{Action as ConnAction, Connection};
use rtsp_runtime::auto::{AutoAnswer, AutoClient, AutoConfig, AutoEvent, KnownServers};

const SCHEME_RTSPS: &str = "rtsps";
const RTSP_DEFAULT_PORT: u16 = 554;
const RTSPS_DEFAULT_PORT: u16 = 322;
const FIRST_CONN_ID: u32 = 1;

const STATUS_UNAUTHORIZED: u16 = 401;
const STATUS_FORBIDDEN: u16 = 403;
const STATUS_NOT_FOUND: u16 = 404;
const STATUS_PROXY_AUTH_REQUIRED: u16 = 407;

fn challenge_headers<'a>(lines: impl Iterator<Item = &'a str>) -> http::HeaderMap {
    let mut map = http::HeaderMap::new();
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

fn effective_port(url: &Url) -> u16 {
    url.port().unwrap_or(if url.scheme() == SCHEME_RTSPS {
        RTSPS_DEFAULT_PORT
    } else {
        RTSP_DEFAULT_PORT
    })
}

fn host_of(url: &Url) -> String {
    match url.host() {
        Some(Host::Domain(d)) => d.to_string(),
        Some(Host::Ipv4(a)) => a.to_string(),
        Some(Host::Ipv6(a)) => a.to_string(),
        None => String::new(),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Req {
    Describe,
    Setup(usize),
    Play,
}

impl Req {
    const fn phase(self) -> RequestPhase {
        match self {
            Self::Describe => RequestPhase::Describe,
            Self::Setup(_) => RequestPhase::Setup,
            Self::Play => RequestPhase::Play,
        }
    }
}

/// Where a connection is in its life. A source without a connection is in [`Standby`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Phase {
    Connecting,
    Awaiting(Req),
    Playing,
    WaitingAuth(Req),
}

/// One connection of the source: the engine on it and everything that lives and dies with it
/// (the tracks and plan of its description, the depacketiser and aligner, its timers and its
/// flags). Dropped with the connection; a new connection makes a new one. `None` is no
/// connection.
struct Live {
    conn: AutoClient,
    /// The host connection this value is about.
    id: ConnId,
    phase: Phase,
    /// The tracks of the description, in SETUP order.
    tracks: Vec<TrackInit>,
    /// The plan the tracks came from: each section's control URI and transport.
    plan: Option<PlayPlan>,
    /// The control URI of each track, and the aggregate URI of the description.
    streams: Vec<Option<Url>>,
    aggregate: Url,
    depa: Option<RtpStreamDepacketiser>,
    aligner: TrackAligner,
    /// Events that wait for the next sample (alignment state and a jump).
    pre_sample: Vec<Event>,
    tracks_dirty: bool,
    /// Whether a malformed RTCP datagram has been reported on this connection.
    malformed_rtcp_reported: bool,
    /// Whether the provisional (arrival-time) A/V alignment has been reported.
    provisional_reported: bool,
    /// Tracks whose waiting for parameter sets has been reported on this connection.
    waiting_reported: BTreeSet<TrackId>,
    stalled: bool,
    notices: crate::tshttp::notices::StallNotices,
    starved_data_fired: bool,
    starved_nodata_fired: bool,
    connected_at: Instant,
    last_byte_at: Instant,
    last_sample_at: Instant,
    seen_first_sample: bool,
    /// The connection went on in 1.0 after a probe nobody answered: its first sample makes its
    /// server a 1.0 server.
    confirms_v1: bool,
    /// The host stopped reading this connection for the read-ahead gate: the
    /// stall timers are held until it resumes.
    read_paused: bool,
    /// A 401 replay was made on this connection (the engine's or the source's); a second stale
    /// challenge is not answered again.
    stale_replayed: bool,
    /// Bytes of interleaved media since [`RtspSource::take_media_bytes`].
    media_bytes: usize,
    /// The engine's next deadline, as last reported to the host: the engine's own timers are
    /// re-read only after it was driven, not on every poll.
    wake: Option<Instant>,
}

impl Live {
    const fn conn_id(&self) -> ConnId {
        self.id
    }
}

/// How a connection ended: whether it played, and when it started.
#[derive(Debug, Clone, Copy)]
struct Ended {
    played: bool,
    connected_at: Instant,
}

/// A source with no connection: waiting for the backoff to run out, or closed for good.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Standby {
    /// There is a connection (`live` is `Some`).
    Live,
    Backoff(Option<Instant>),
    /// Waiting for the host's credentials after a 401 that closed the connection (or a 401 that
    /// is not answered yet): the request to send again once they come.
    WaitingAuth(Req),
    Closed,
}

/// Why a field lives here rather than in [`Live`]: it is the caller's configuration, it outlives
/// a connection (the target, the redirect chain, what was already reported, the retry series, the
/// server's version), or it is a cumulative statistic or an output queue of the source.
pub(crate) struct RtspSource {
    /// Caller's depacketiser bounds, for every connection's depacketiser.
    rtp_limits: RtpStreamLimits,
    /// Caller's bound on samples the aligner holds.
    align_held_samples: usize,
    limits: rtsp_runtime::RtspLimits,
    max_tracks: usize,
    /// Caller's profile, for the engines' presets.
    profile: broadcast_core::Profile,
    /// Where the pull started: the next connection after a backoff goes back here.
    original_url: Url,
    max_redirects: u32,
    /// Redirects followed for this pull (reset when a connection plays or the source goes back
    /// to `original_url`).
    redirects: u32,
    /// Whether credentials may be sent to the current target (the redirect chain may leave the
    /// original authority).
    credentials_in_scope: bool,
    discontinuity_pending: bool,
    /// The target of the current request: follows redirects and survives the reconnect.
    request_url: Url,
    /// The caller's policy numbers (stall, start, backoff).
    cfg: TsConfig,
    /// The connection, or `None` when there is none.
    live: Option<Live>,
    /// What the source is doing without a connection: in backoff, waiting for credentials, or
    /// closed. `Standby::Live` means `live` is `Some`.
    standby: Standby,
    next_conn: u32,
    connections: u32,
    /// The last challenge the server gave: the next connection answers it at once.
    challenge: Option<String>,
    /// Dropped media sections already reported: a reconnect's DESCRIBE does not report them again.
    reported_drops: BTreeSet<(usize, Option<String>)>,
    reported_more_drops: usize,
    /// Failed attempts in a row (no sample played): the limit of `max_reconnect_attempts`.
    attempt: u32,
    /// The workspace's one reconnect timer: the backoff series and the rule
    /// that only a connection that stayed up for its healthy span restarts it
    /// (issue #2471). Reported through `attempt`, this source's own label.
    retry: ReconnectTimer,
    /// The wake last given to the session: an earlier one that is still to fire is not repeated.
    wake: WakeSlot,
    /// Cumulative counters the session reports (`rtp_loss_count`, `rtmp`-like statistics).
    loss_events: u64,
    malformed_frames: u64,
    rtcp_frames: u64,
    /// Output queues of the source.
    actions: VecDeque<Action>,
    events: VecDeque<Event>,
    read: Option<Said>,
    after: VecDeque<Said>,
    /// What servers answered about the RTSP version, and the caller's policy: outlives a
    /// connection.
    known: KnownServers,
    version: version::Version,
}

/// The engine's own deadline, one tick past the last byte: the engine re-arms on the request it
/// builds, so its deadline is ahead of that time; `max(now + 1)` keeps a coarse clock from
/// waking in a loop.
fn route(tracks: &[TrackInit], channel: u8) -> Option<(TrackId, bool)> {
    tracks.iter().filter(|t| !t.dropped).find_map(|t| {
        if t.channel == channel {
            Some((t.track_id, false))
        } else if t.rtcp_channel == channel {
            Some((t.track_id, true))
        } else {
            None
        }
    })
}

impl RtspSource {
    /// The URI of the current target, as the requests name it.
    fn uri(&self) -> String {
        self.request_url.to_string()
    }

    fn host(&self) -> String {
        host_of(&self.request_url)
    }

    fn port(&self) -> u16 {
        effective_port(&self.request_url)
    }

    fn tls(&self) -> bool {
        self.request_url.scheme() == SCHEME_RTSPS
    }

    pub(crate) fn new(
        url: &Url,
        cfg: &TsConfig,
        max_redirects: u32,
        now: Instant,
        max_loss_events: core::num::NonZeroUsize,
        limits: rtsp_runtime::RtspLimits,
        max_tracks: usize,
        profile: broadcast_core::Profile,
        policy: crate::rtsp_version::RtspVersionPolicy,
    ) -> Result<Self, crate::Error> {
        let now_us = now.as_micros();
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
            request_url,
            cfg: cfg.clone(),
            live: None,
            standby: Standby::Backoff(Some(now)),
            next_conn: FIRST_CONN_ID,
            connections: 0,
            limits,
            max_tracks,
            profile,
            challenge: None,
            reported_drops: BTreeSet::new(),
            reported_more_drops: 0,
            attempt: 0,
            retry: ReconnectTimer::new(&cfg.backoff, cfg.healthy_connection, mix_seed(now_us))
                .map_err(|_| crate::Error::InvalidConfig(crate::error::ConfigField::Backoff))?,
            wake: WakeSlot::default(),
            loss_events: 0,
            malformed_frames: 0,
            rtcp_frames: 0,
            actions: VecDeque::new(),
            events: VecDeque::new(),
            read: None,
            after: VecDeque::new(),
            known: KnownServers::new(
                usize::try_from(max_redirects)
                    .unwrap_or_default()
                    .saturating_add(1),
            ),
            version: version::Version::new(policy, cfg.start_timeout),
        };
        me.start_connect(now, None);
        Ok(me)
    }

    pub(crate) fn take_actions(&mut self) -> VecDeque<Action> {
        core::mem::take(&mut self.actions)
    }

    #[cfg(test)]
    pub(crate) fn take_events(&mut self) -> VecDeque<Event> {
        core::mem::take(&mut self.events)
    }

    /// The media bytes received since the last call: what the read-ahead gate counts, without the
    /// answers, keep-alives and RTCP that share the connection.
    pub(crate) fn take_media_bytes(&mut self) -> usize {
        self.live
            .as_mut()
            .map_or(0, |live| core::mem::take(&mut live.media_bytes))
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
        self.live.as_ref().map_or(0, |live| {
            live.depa
                .as_ref()
                .map_or(0, RtpStreamDepacketiser::rejected_sender_reports)
                .saturating_add(live.aligner.skew_rejections())
        })
    }

    /// The one TCP connection this source's interleaved media arrives on.
    fn conn(&self) -> Option<ConnId> {
        self.live.as_ref().map(Live::conn_id)
    }

    /// Hold or release the stall timers because the host stopped or resumed
    /// reading this connection for the read-ahead gate. While held no stall
    /// notice, no no-data starvation and no stall reconnect can fire;
    /// releasing restarts them cleanly from `now`.
    pub(crate) fn set_read_paused(&mut self, paused: bool, now: Instant) {
        let Some(live) = self.live.as_mut() else {
            return;
        };
        if live.read_paused == paused {
            return;
        }
        live.read_paused = paused;
        if !paused {
            live.last_byte_at = now;
            live.last_sample_at = now;
            live.notices.reset();
            live.starved_data_fired = false;
            live.starved_nodata_fired = false;
            live.stalled = false;
        }
        live.conn.set_reading(!paused, now);
        self.refresh_wake();
    }

    /// The tracks of the live connection (empty when there is none).
    fn tracks(&self) -> &[TrackInit] {
        self.live.as_ref().map_or(&[], |l| &l.tracks)
    }

    fn tracks_mut(&mut self) -> &mut [TrackInit] {
        self.live.as_mut().map_or(&mut [], |l| &mut l.tracks)
    }

    fn plan_mut(&mut self) -> Option<&mut PlayPlan> {
        self.live.as_mut().and_then(|l| l.plan.as_mut())
    }

    pub(crate) fn poll(&mut self, now: Instant, auth: &AuthState) {
        if self.standby == Standby::Closed {
            return;
        }
        self.reconnect_if_due(now, auth);
        self.run_timers(now, auth);
        self.reconnect_if_due(now, auth);
    }

    pub(crate) fn on_connected(&mut self, conn: ConnId, now: Instant) {
        let Some(live) = self.live.as_mut() else {
            return;
        };
        if live.id != conn || live.phase != Phase::Connecting {
            return;
        }
        self.connections = self.connections.saturating_add(1);
        self.events.push_back(Event::Status(Status::Establishing));
        live.connected_at = now;
        live.last_byte_at = now;
        live.last_sample_at = now;
        if live.conn.host_describes() == Some(true) {
            if !self.send(Req::Describe, now) {
                self.fail_connection(now, LossCause::Transport);
                return;
            }
        } else {
            live.phase = Phase::Awaiting(Req::Describe);
        }
        self.pump(conn, now, None);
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
        let Some(live) = self.live.as_mut() else {
            return false;
        };
        if live.id != conn {
            return false;
        }
        live.conn.on_data(bytes, now);
        self.pump(conn, now, Some(auth));
        if self.conn() != Some(conn) {
            return self.discontinuity_pending;
        }
        false
    }

    /// Whether the live connection ended and the next connection's media will be preceded by
    /// [`Event::Discontinuity`].
    pub(crate) fn on_closed(&mut self, conn: ConnId, now: Instant) -> bool {
        let Some(live) = self.live.as_mut() else {
            return false;
        };
        if live.id != conn {
            return false;
        }
        live.conn.on_closed(now);
        self.pump_with(conn, now, None, true);
        if self.conn() != Some(conn) {
            return self.discontinuity_pending;
        }
        let Some(live) = self.live.as_ref() else {
            return false;
        };
        match live.phase {
            Phase::WaitingAuth(req) => {
                self.live = None;
                self.standby = Standby::WaitingAuth(req);
                false
            }
            Phase::Connecting | Phase::Awaiting(_) | Phase::Playing => {
                self.flush_depacketiser(now);
                let ended = self.end_of();
                self.live = None;
                self.after_connection_end(ended, now);
                self.discontinuity_pending
            }
        }
    }

    pub(crate) fn on_credentials(&mut self, now: Instant, auth: &AuthState) {
        if let Some(live) = self.live.as_mut() {
            live.stale_replayed = false;
        }
        if let Some(creds) = auth
            .credentials()
            .filter(|_| self.credentials_in_scope)
            .cloned()
        {
            if let Some(live) = self.live.as_mut() {
                live.conn.set_credentials(creds, self.challenge.as_deref());
            }
            self.refresh_wake();
        }
        let Some(live) = self.live.as_mut() else {
            if let Standby::WaitingAuth(_) = self.standby {
                self.start_connect(now, Some(auth));
            }
            return;
        };
        let Phase::WaitingAuth(req) = live.phase else {
            return;
        };
        live.connected_at = now;
        self.retry.on_connected(now);
        live.last_byte_at = now;
        live.last_sample_at = now;
        if !self.send(req, now) {
            self.fail_connection(now, LossCause::Transport);
        }
    }

    pub(crate) fn reconnect(&mut self, now: Instant) {
        let Some(live) = self.live.as_ref() else {
            return;
        };
        match live.phase {
            Phase::WaitingAuth(_) => {}
            Phase::Connecting | Phase::Awaiting(_) | Phase::Playing => {
                let ended = self.end_of();
                self.discontinuity_pending |= ended.played;
                self.flush_depacketiser(now);
                self.drop_connection(true, now);
                self.backoff_after_played(ended.connected_at, now);
            }
        }
    }

    pub(crate) fn close(&mut self) {
        if self.standby == Standby::Closed {
            return;
        }
        let now = self.live.as_ref().map_or(Instant::ZERO, |l| l.last_byte_at);
        self.drop_connection(true, now);
        self.standby = Standby::Closed;
    }

    pub(crate) fn sync_wake(&mut self, now: Instant) {
        let Some(deadline) = self.next_deadline() else {
            return;
        };
        if let Some(wake) = self.wake.arm(now, deadline) {
            self.actions.push_back(wake);
        }
    }

    /// The next instant this source has to act on: the retry backoff's due time,
    /// or the start/notice/reconnect deadline of an open connection, or the
    /// engine's own keep-alive deadline, whichever comes first.
    ///
    /// Deadlines are `checked_add`: a deadline that ran past the last
    /// representable instant has none, so it never fires and has no wake here.
    fn next_deadline(&self) -> Option<Instant> {
        let Some(live) = self.live.as_ref() else {
            return match self.standby {
                Standby::Backoff(due) => due,
                Standby::Live | Standby::WaitingAuth(_) | Standby::Closed => None,
            };
        };
        match live.phase {
            Phase::Awaiting(_) | Phase::Playing => {
                // A deadline that does not fit the clock can never be reached: it is no
                // deadline, so whoever sends this phase on (the start timeout, the stall
                // reconnect) still owns the session; the engine's is only ever a conjunction.
                let own = if live.read_paused {
                    None
                } else if live.seen_first_sample {
                    let notice = live.last_byte_at.checked_add(self.cfg.stall_notice);
                    let reconnect = live.last_byte_at.checked_add(self.cfg.stall_reconnect);
                    match (live.notices.next().or(notice), reconnect) {
                        (Some(notice), Some(reconnect)) => Some(notice.min(reconnect)),
                        (Some(one), None) | (None, Some(one)) => Some(one),
                        (None, None) => None,
                    }
                } else {
                    live.connected_at.checked_add(self.cfg.start_timeout)
                };
                match (own, live.wake) {
                    (Some(due), Some(wake)) => Some(due.min(wake)),
                    (Some(due), None) => Some(due),
                    (None, wake) => wake,
                }
            }
            Phase::Connecting | Phase::WaitingAuth(_) => None,
        }
    }

    fn backoff_after_played(&mut self, connected_at: Instant, now: Instant) {
        if self.redirect_ends_pull() {
            return;
        }
        let lasted = now.saturating_duration_since(connected_at);
        let floor = self.cfg.min_reconnect_interval.saturating_sub(lasted);
        self.attempt = 0;
        // The connection played, so the retry series restarts from its floor
        // (the shared timer's healthy-connection rule).
        self.retry.reset();
        self.discontinuity_pending = true;
        self.events
            .push_back(Event::Status(Status::Reconnecting { attempt: 0 }));
        self.standby = Standby::Backoff(now.checked_add(floor));
    }

    fn reconnect_if_due(&mut self, now: Instant, auth: &AuthState) {
        if self.live.is_some() {
            return;
        }
        if let Standby::Backoff(Some(due)) = self.standby
            && now >= due
        {
            if self.version.is_switching() {
                self.start_connect(now, Some(auth));
                return;
            }
            self.retarget(self.original_url.clone());
            self.redirects = 0;
            self.start_connect(now, Some(auth));
        }
    }

    fn start_connect(&mut self, now: Instant, auth: Option<&AuthState>) {
        let mut conn = match self
            .auto_config()
            .and_then(|config| AutoClient::new(config, now).map_err(|_| ()))
        {
            Ok(conn) => conn,
            Err(()) => {
                self.standby = Standby::Closed;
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
            conn.set_credentials(creds.clone(), self.challenge.as_deref());
        }
        self.standby = Standby::Live;
        let id = self.alloc_conn();
        self.live = Some(Live {
            conn,
            id,
            phase: Phase::Connecting,
            tracks: Vec::new(),
            plan: None,
            streams: Vec::new(),
            aggregate: self.request_url.clone(),
            depa: None,
            aligner: TrackAligner::default(),
            pre_sample: Vec::new(),
            tracks_dirty: false,
            malformed_rtcp_reported: false,
            provisional_reported: false,
            waiting_reported: BTreeSet::new(),
            stalled: false,
            notices: crate::tshttp::notices::StallNotices::new(
                self.cfg.stall_notice_repeat,
                self.cfg.stall_notice_growth,
            ),
            starved_data_fired: false,
            starved_nodata_fired: false,
            connected_at: now,
            last_byte_at: now,
            last_sample_at: now,
            seen_first_sample: false,
            confirms_v1: false,
            read_paused: false,
            stale_replayed: false,
            media_bytes: 0,
            wake: None,
        });
        self.refresh_wake();
        self.actions.push_back(Action::TcpConnect {
            conn: id,
            host: self.host(),
            port: self.port(),
            tls: self.tls(),
            identity: None,
        });
    }

    pub(super) fn is_2_0(&self) -> bool {
        self.live.as_ref().is_some_and(|live| live.conn.is_2_0())
    }

    pub(super) fn forget_server(&mut self) {
        self.known.forget(&self.request_url);
    }

    /// The configuration a new connection's client is built from.
    fn auto_config(&mut self) -> Result<AutoConfig, ()> {
        let server = self.request_url.clone();
        let known = self.known.get(&server);
        let again = self.version.take_again();
        Ok(AutoConfig::new(server, self.profile)
            .with_limits(self.limits)
            .with_timings(
                rtsp_runtime::v1::Timings::for_profile(self.profile)
                    .with_idle(core::time::Duration::ZERO),
            )
            .with_policy(self.version.policy())
            .with_known(known)
            .with_again(again))
    }

    fn alloc_conn(&mut self) -> ConnId {
        loop {
            let candidate = self.next_conn;
            self.next_conn = candidate.checked_add(1).unwrap_or(FIRST_CONN_ID);
            if Some(ConnId::new(candidate)) != self.conn() {
                return ConnId::new(candidate);
            }
        }
    }

    /// Ends the connection: a TEARDOWN first when `teardown` and the engine has a session. The
    /// connection's value is dropped with it.
    fn drop_connection(&mut self, teardown: bool, now: Instant) {
        if let Some(mut live) = self.live.take() {
            let conn = live.id;
            if teardown
                && live.conn.has_session()
                && live
                    .conn
                    .teardown(live.aggregate.as_str(), &live.aggregate.clone(), now)
            {
                while let Some(ConnAction::Send(bytes)) = live.conn.poll(now) {
                    self.actions.push_back(Action::Send {
                        conn,
                        bytes: bytes.into_bytes(),
                    });
                }
            }
            self.actions.push_back(Action::Close { conn });
            self.standby = Standby::Closed;
        }
    }

    fn send(&mut self, req: Req, now: Instant) -> bool {
        let request_uri = self.uri();
        let Some(live) = self.live.as_mut() else {
            return false;
        };
        let sent = match req {
            Req::Describe => live.conn.describe(&request_uri, now),
            Req::Setup(index) => {
                let Some(setup) = live.plan.as_ref().and_then(|p| p.setups().get(index)) else {
                    return false;
                };
                let uri = setup.control.clone();
                let transport = setup.transport.clone();
                let channels = live
                    .tracks
                    .get(index)
                    .map_or((0, 1), |t| (t.channel, t.rtcp_channel));
                let target = live
                    .streams
                    .get(index)
                    .and_then(|url| url.as_ref())
                    .map_or_else(|| uri.clone(), Url::to_string);
                let target = redirect::request_uri(&target).into_owned();
                live.conn.setup(&target, &transport, channels, now)
            }
            Req::Play => {
                let target = live.aggregate.as_str();
                live.conn.play(target, now)
            }
        };
        if sent {
            if let Some(live) = self.live.as_mut() {
                live.phase = Phase::Awaiting(req);
            }
            if let Some(conn) = self.conn() {
                self.pump(conn, now, None);
            }
        }
        sent
    }

    /// Drains the engine on the connection: bytes go to the host, answers and media are handled,
    /// the end of the connection is acted on. `auth` is given only when the caller has it: an
    /// answer may need it for a 401, an engine event from `poll` or `on_closed` never does.
    fn pump(&mut self, conn: ConnId, now: Instant, auth: Option<&mut AuthState>) {
        self.pump_with(conn, now, auth, false);
    }

    /// Drains the engine; when the host itself closed the connection (`host_closed`), the
    /// engine's own `Ended` is not acted on: the caller is handling the end of the connection.
    fn pump_with(
        &mut self,
        conn: ConnId,
        now: Instant,
        mut auth: Option<&mut AuthState>,
        host_closed: bool,
    ) {
        let mut keep = true;
        loop {
            let mut sends = Vec::new();
            if let Some(live) = self.live.as_mut()
                && live.id == conn
            {
                while let Some(action) = live.conn.poll(now) {
                    if let ConnAction::Send(bytes) = action {
                        sends.push(bytes.into_bytes());
                    }
                }
            }
            for bytes in sends {
                self.actions.push_back(Action::Send { conn, bytes });
            }
            let mut took = false;
            loop {
                if !keep || self.conn() != Some(conn) {
                    self.refresh_wake();
                    return;
                }
                let event = match self.live.as_mut() {
                    Some(live) if live.id == conn => live.conn.next_event(),
                    _ => None,
                };
                let Some(event) = event else {
                    break;
                };
                took = true;
                self.on_event(event, now, auth.as_deref_mut(), host_closed, &mut keep);
            }
            if !took {
                self.refresh_wake();
                return;
            }
        }
    }

    /// Acts on one thing the client of the connection produced.
    fn on_event(
        &mut self,
        event: AutoEvent,
        now: Instant,
        auth: Option<&mut AuthState>,
        host_closed: bool,
        keep: &mut bool,
    ) {
        self.known.learn(&self.request_url, &event);
        match event {
            AutoEvent::Answer(answer) => self.on_answer(*answer, now, auth),
            AutoEvent::Media(frame) => self.on_media(frame.channel, &frame.payload, now),
            AutoEvent::Damage(damage) => self.events.push_back(Event::Damage(*damage)),
            AutoEvent::KeepAliveNotSent => {
                let ended = self.end_of();
                self.drop_connection(true, now);
                self.after_connection_end(ended, now);
                *keep = false;
            }
            AutoEvent::ConnectionOver => {
                if host_closed {
                    return;
                }
                match self.waiting_auth_req() {
                    Some(req) => {
                        self.drop_connection(false, now);
                        self.standby = Standby::WaitingAuth(req);
                    }
                    None => self.connection_lost(now),
                }
                *keep = false;
            }
            AutoEvent::Notice(notice) => self.on_notice(notice, now),
            AutoEvent::AuthRetry => {
                if let Some(live) = self.live.as_mut() {
                    live.stale_replayed = true;
                }
            }
            AutoEvent::Disconnected {
                again,
                notice,
                close,
            } => {
                if let Some(reason) = again {
                    self.drop_connection(false, now);
                    self.version.switch = Some(reason);
                    self.events.push_back(Event::ConnectionLost {
                        cause: LossCause::NoMedia,
                    });
                    self.events
                        .push_back(Event::Status(Status::Reconnecting { attempt: 0 }));
                    self.standby = Standby::Backoff(Some(now));
                    *keep = false;
                    return;
                }
                if host_closed {
                    let _ = notice;
                    return;
                }
                if let Some(notice) = notice {
                    self.on_notice(notice, now);
                    *keep = false;
                    return;
                }
                if close {
                    self.connection_lost(now);
                } else {
                    let ended = self.end_of();
                    self.live = None;
                    self.after_connection_end(ended, now);
                }
                *keep = false;
            }
            AutoEvent::VersionChosen(chosen) => {
                self.events.push_back(Event::RtspVersion(chosen));
                if let Some(live) = self.live.as_mut()
                    && matches!(
                        chosen.reason,
                        crate::rtsp_version::RtspVersionReason::NoAnswer(_)
                    )
                {
                    live.confirms_v1 = true;
                }
            }
            AutoEvent::VersionUnavailable { reason, fatal } => {
                if fatal {
                    self.fatal(ErrorKind::RtspVersionUnavailable { reason });
                } else {
                    self.events.push_back(Event::Error {
                        kind: ErrorKind::RtspVersionUnavailable { reason },
                        fatal: false,
                    });
                    self.drop_connection(false, now);
                    self.fail_before_playing(now, LossCause::NoMedia);
                    *keep = false;
                }
            }
            _ => {}
        }
    }

    /// The request waiting for credentials, while the connection is still open.
    const fn waiting_auth_req(&self) -> Option<Req> {
        match &self.live {
            Some(live) => match live.phase {
                Phase::WaitingAuth(req) => Some(req),
                _ => None,
            },
            None => None,
        }
    }

    /// The answer to the request that was out.
    fn on_answer(&mut self, answer: AutoAnswer, now: Instant, auth: Option<&mut AuthState>) {
        if let Some(reason) = answer.withheld() {
            self.fatal(ErrorKind::RtspCredentialsWithheld { reason });
            return;
        }
        self.on_response(answer, now, auth);
    }

    fn retarget(&mut self, url: Url) {
        self.credentials_in_scope = url.scheme() == self.original_url.scheme()
            && url.host() == self.original_url.host()
            && effective_port(&url) == effective_port(&self.original_url);
        self.request_url = url;
    }

    fn on_response(&mut self, answer: AutoAnswer, now: Instant, auth: Option<&mut AuthState>) {
        let method = answer.method();
        let status = answer.status();
        let Some(live) = self.live.as_mut() else {
            return;
        };
        if live.phase == Phase::Playing {
            live.stale_replayed = false;
            return;
        }
        let Phase::Awaiting(req) = live.phase else {
            return;
        };
        let code = u16::from(status);
        if crate::redirect::REDIRECT_STATUSES.contains(&code) {
            self.follow_redirect(answer.location(), now, auth);
            return;
        }
        if code == STATUS_UNAUTHORIZED || code == STATUS_PROXY_AUTH_REQUIRED {
            if !self.credentials_in_scope {
                self.fail_connection(now, LossCause::Refused);
                return;
            }
            self.on_unauthorized(code, req, answer.challenge(), now, auth);
            return;
        }
        if code == STATUS_FORBIDDEN {
            self.events.push_back(Event::Forbidden {
                status: http::StatusCode::FORBIDDEN,
            });
            self.fail_connection(now, LossCause::Refused);
            return;
        }
        if code == STATUS_NOT_FOUND && req == Req::Describe {
            self.events.push_back(Event::Status(Status::NotFound));
            self.fail_connection(now, LossCause::Refused);
            return;
        }
        if !status.is_success() {
            if let Req::Setup(index) = req
                && self.drop_track(index, now)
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
            self.fail_connection(now, LossCause::Refused);
            return;
        }
        live.stale_replayed = false;
        let proceeded = match req {
            Req::Describe => self.on_describe_ok(&answer, now),
            Req::Setup(index) => self.on_setup_ok(index, &answer, now),
            Req::Play => {
                self.on_play_ok(now, answer.rtp_info());
                true
            }
        };
        let _ = method;
        if !proceeded {
            self.fail_connection(now, LossCause::Refused);
        }
    }

    fn follow_redirect(
        &mut self,
        location: Option<&str>,
        now: Instant,
        auth: Option<&mut AuthState>,
    ) {
        let target = location.and_then(|location| {
            redirect::resolve_rtsp(
                &self.request_url,
                location,
                self.redirects,
                self.max_redirects,
            )
        });
        let Some(target) = target else {
            self.fail_connection(now, LossCause::Refused);
            return;
        };
        self.drop_connection(false, now);
        self.retarget(target);
        self.redirects = self.redirects.saturating_add(1);
        let auth = auth.map(|a| &*a);
        self.start_connect(now, auth);
    }

    fn on_unauthorized(
        &mut self,
        code: u16,
        req: Req,
        challenge: Option<&str>,
        now: Instant,
        auth: Option<&mut AuthState>,
    ) {
        let Some(auth) = auth else {
            return;
        };
        let had_credentials = auth.credentials().is_some();
        if let Some(line) = challenge {
            self.challenge = Some(line.to_owned());
        }
        let headers = challenge_headers(self.challenge.iter().map(String::as_str));
        let Ok(status) = http::StatusCode::from_u16(code) else {
            self.fail_connection(now, LossCause::Refused);
            return;
        };
        let Some(live) = self.live.as_mut() else {
            return;
        };
        match auth.handle_unauthorized(status, &headers, had_credentials, live.stale_replayed) {
            AuthDecision::Wait(events) => {
                self.events.extend(events.into_iter().map(Event::from));
                live.phase = Phase::WaitingAuth(req);
            }
            AuthDecision::ReplayStale if !live.stale_replayed => {
                live.stale_replayed = true;
                if !self.send(req, now) {
                    self.fail_connection(now, LossCause::Transport);
                }
            }
            _ => {}
        }
    }

    fn on_describe_ok(&mut self, answer: &AutoAnswer, now: Instant) -> bool {
        match self.parse_describe(answer.body(), answer.content_base(), now) {
            None => return true,
            Some(false) => return false,
            Some(true) => {}
        }
        let Some(plan) = self.live.as_ref().and_then(|live| live.plan.clone()) else {
            return false;
        };
        let Some(controls) = answer.controls(&plan, &self.request_url, self.limits.max_sdp_bytes)
        else {
            return false;
        };
        let missing: Vec<usize> = controls
            .streams
            .iter()
            .enumerate()
            .filter_map(|(index, url)| url.is_none().then_some(index))
            .collect();
        let clean = |url: &Url| Url::parse(&redirect::request_uri(url.as_str())).ok();
        let aggregate = clean(&controls.aggregate).unwrap_or(controls.aggregate);
        let streams: Vec<Option<Url>> = controls
            .streams
            .iter()
            .map(|url| url.as_ref().and_then(&clean))
            .collect();
        if let Some(live) = self.live.as_mut() {
            live.aggregate = aggregate;
            live.streams = streams;
            for (index, url) in live.streams.iter().enumerate() {
                if let (Some(url), Some(track)) = (url, live.tracks.get_mut(index)) {
                    track.setup_uri = url.to_string();
                }
            }
        }
        for index in missing {
            if !self.mark_dropped(index, now) {
                return false;
            }
        }
        let first = self.next_undropped(0);
        first < self.tracks().len() && self.send(Req::Setup(first), now)
    }

    /// Parses the description: `Some(true)` when a plan was made, `Some(false)` when the
    /// answer is refused, `None` when the answer ended the pull by itself.
    fn parse_describe(
        &mut self,
        body: &[u8],
        content_base: Option<&str>,
        _now: Instant,
    ) -> Option<bool> {
        let parsed = parse_tracks(
            body,
            &self.request_url,
            content_base,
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
            Err(SdpError::Unparsable) => return Some(false),
            Err(SdpError::TooLarge { limit, size }) => {
                self.events.push_back(Event::Error {
                    kind: ErrorKind::SdpTooLarge { limit, size },
                    fatal: true,
                });
                self.close();
                return None;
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
                    return None;
                }
                let codec = skipped
                    .iter()
                    .find(|m| m.codec_unsupported)
                    .and_then(|m| m.codec.clone());
                let Some(fourcc) = codec else {
                    return Some(false);
                };
                self.events.push_back(Event::Error {
                    kind: ErrorKind::UnsupportedCodec { fourcc },
                    fatal: true,
                });
                self.close();
                return None;
            }
        };
        self.report_dropped(&skipped, skipped_more, &unsupported_modes);
        if let Some(live) = self.live.as_mut() {
            live.plan = Some(plan);
            live.tracks = tracks;
        }
        Some(true)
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
    fn drop_track(&mut self, index: usize, now: Instant) -> bool {
        if self.tracks().get(index).is_some_and(|t| t.dropped) {
            return true;
        }
        if !self.mark_dropped(index, now) {
            return false;
        }
        self.advance_setup(index, now)
    }

    /// Drops media section `index` and reports it. `true` when a section is left to play.
    fn mark_dropped(&mut self, index: usize, now: Instant) -> bool {
        let position = index.saturating_add(1);
        let tracks = self.tracks_mut();
        let Some(track) = tracks.get_mut(index) else {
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
        let _ = now;
        self.tracks().iter().any(|t| !t.dropped)
    }

    /// Send the next media section's `SETUP`, or `PLAY` when none is left.
    fn advance_setup(&mut self, index: usize, now: Instant) -> bool {
        let next = self.next_undropped(index.saturating_add(1));
        if next < self.tracks().len() {
            return self.send(Req::Setup(next), now);
        }
        self.finish_setups(now)
    }

    /// The next media section at or after `from` that is still expected to set
    /// up, or `self.tracks.len()` when none is.
    fn next_undropped(&self, from: usize) -> usize {
        let mut at = from;
        let tracks = self.tracks();
        while at < tracks.len() && tracks[at].dropped {
            at = at.saturating_add(1);
        }
        at
    }

    fn on_setup_ok(&mut self, index: usize, answer: &AutoAnswer, now: Instant) -> bool {
        let negotiated = answer.transport();
        let Some(negotiated) = negotiated.as_ref() else {
            return false;
        };
        let (channel, rtcp_channel) = {
            let Some(plan) = self.plan_mut() else {
                return false;
            };
            if plan.accept_setup(index, Some(negotiated)).is_err() {
                return false;
            }
            let Some(channels) = plan.channels(index) else {
                return false;
            };
            channels
        };
        let Some(track) = self.tracks_mut().get_mut(index) else {
            return false;
        };
        track.channel = channel;
        track.rtcp_channel = rtcp_channel;
        self.advance_setup(index, now)
    }

    /// Every section that will set up has: build the demuxer and the aligner
    /// over the tracks that are left and start playing.
    fn finish_setups(&mut self, now: Instant) -> bool {
        let Some(live) = self.live.as_mut() else {
            return false;
        };
        live.depa = Some(RtpStreamDepacketiser::new(
            live.tracks
                .iter()
                .filter(|t| !t.dropped)
                .map(|t| RtpStreamTrack::new(t.track_id, t.kind, t.config.clone(), t.clock_rate))
                .collect(),
            self.rtp_limits,
        ));
        live.malformed_rtcp_reported = false;
        live.provisional_reported = false;
        live.aligner = TrackAligner::new(
            &live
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
        self.send(Req::Play, now)
    }

    fn note_rtp_info(&mut self, entries: &[rtsp_runtime::RtpInfoEntry]) {
        let times: Vec<(TrackId, u32)> = entries
            .iter()
            .filter_map(|entry| {
                let rtptime = entry.rtptime?;
                let uri = redirect::request_url(Url::parse(&entry.uri).ok()?);
                let track = self
                    .tracks()
                    .iter()
                    .find(|t| Url::parse(&t.setup_uri).is_ok_and(|u| u == uri))?;
                Some((track.track_id, rtptime))
            })
            .collect();
        if let Some(live) = self.live.as_mut() {
            live.aligner.note_rtp_info(&times);
        }
    }

    fn on_play_ok(&mut self, now: Instant, rtp_info: &[rtsp_runtime::RtpInfoEntry]) {
        self.note_rtp_info(rtp_info);
        let Some(live) = self.live.as_mut() else {
            return;
        };
        live.phase = Phase::Playing;
        self.redirects = 0;
        live.tracks_dirty = true;
        live.last_byte_at = now;
        live.last_sample_at = now;
        self.announce_discontinuity();
        self.announce_tracks();
    }

    fn on_media(&mut self, channel: u8, data: &[u8], now: Instant) {
        let Some(live) = self.live.as_mut() else {
            return;
        };
        if live.phase != Phase::Playing {
            return;
        }
        let Some((track, is_rtcp)) = route(&live.tracks, channel) else {
            return;
        };
        let Some(depa) = live.depa.as_mut() else {
            return;
        };
        if is_rtcp {
            self.rtcp_frames = self.rtcp_frames.saturating_add(1);
            if !depa.push_rtcp(track, data) && !live.malformed_rtcp_reported {
                // One report per connection: a peer sending nonsense on its
                // control channel says nothing new after the first datagram.
                live.malformed_rtcp_reported = true;
                self.events.push_back(Event::Damage(
                    broadcast_core::damage::Damage::new(
                        broadcast_core::damage::DamageKind::MetadataSkipped,
                        broadcast_core::damage::Severity::Informational,
                        "RTSP RTCP packet",
                    )
                    .with_track(track),
                ));
            }
            live.aligner.note_rtcp();
            return;
        }
        live.media_bytes = live.media_bytes.saturating_add(data.len());
        live.last_byte_at = now;
        if live.stalled {
            live.stalled = false;
            live.notices.reset();
            live.starved_nodata_fired = false;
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
                let Some(live) = self.live.as_mut() else {
                    return;
                };
                if live.waiting_reported.insert(track) {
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
        let notice = self.cfg.stall_notice;
        if let Some(live) = self.live.as_mut()
            && !produced
            && !live.starved_data_fired
            && now.saturating_duration_since(live.last_sample_at) >= notice
        {
            self.events.push_back(Event::Starved(StarveKind::Data));
            live.starved_data_fired = true;
        }
    }

    fn maybe_update_avc_dims(&mut self, track: TrackId, sample: &Sample) {
        let Some(track_init) = self.tracks_mut().iter_mut().find(|t| t.track_id == track) else {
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
            if let Some(live) = self.live.as_mut() {
                if let Some(depa) = &mut live.depa {
                    depa.set_track_config(track, config);
                }
                live.tracks_dirty = true;
            }
        }
    }

    fn try_complete_video_config(&mut self, track: TrackId, sample: &Sample) -> bool {
        let Some(track_init) = self.tracks_mut().iter_mut().find(|t| t.track_id == track) else {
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
        if let Some(live) = self.live.as_mut() {
            if let Some(depa) = &mut live.depa {
                depa.set_track_config(track, config);
            }
            live.tracks_dirty = true;
        }
        true
    }

    fn announce_discontinuity(&mut self) {
        let seen = self.live.as_ref().is_some_and(|l| l.seen_first_sample);
        if self.discontinuity_pending && !seen {
            self.discontinuity_pending = false;
            self.events.push_back(Event::Discontinuity);
        }
    }

    fn announce_tracks(&mut self) {
        let Some(live) = self.live.as_mut() else {
            return;
        };
        if live.tracks_dirty {
            let mut specs = live
                .depa
                .as_ref()
                .map(RtpStreamDepacketiser::track_specs)
                .unwrap_or_default();
            // Hardware decoders reject an empty avcC or hvcC.
            specs.retain(|spec| transmux::video_config_is_complete(&spec.config));
            if !specs.is_empty() {
                self.events.push_back(Event::Tracks(specs));
            }
            live.tracks_dirty = false;
        }
    }

    fn align_and_emit(&mut self, track: TrackId, sample: Sample, now: Instant) {
        self.announce_discontinuity();
        self.announce_tracks();
        let Some(live) = self.live.as_mut() else {
            return;
        };
        let Some(depa) = live.depa.as_ref() else {
            self.emit_sample(track, sample, now);
            return;
        };
        let placed = live.aligner.push(depa, track, sample);
        self.emit_aligned(placed, now);
    }

    fn emit_aligned(&mut self, placed: Vec<AlignOut>, now: Instant) {
        for out in placed {
            match out {
                AlignOut::Sample(track, sample) => self.emit_sample(track, sample, now),
                AlignOut::Discontinuity => {
                    if let Some(live) = self.live.as_mut() {
                        live.pre_sample.push(Event::Discontinuity);
                    }
                }
                AlignOut::State(state) => {
                    // Provisional placement is arrival-time placement: the
                    // tracks are lined up by when their first samples showed
                    // up, not by the senders' own clocks.
                    let Some(live) = self.live.as_mut() else {
                        return;
                    };
                    if state == transmux::AvSync::Provisional && !live.provisional_reported {
                        live.provisional_reported = true;
                        self.events
                            .push_back(Event::Damage(broadcast_core::damage::Damage::new(
                                broadcast_core::damage::DamageKind::TimelineRepaired,
                                broadcast_core::damage::Severity::Informational,
                                "RTSP A/V alignment",
                            )));
                    }
                    live.pre_sample.push(Event::AvSync(state));
                }
                _ => {}
            }
        }
    }

    fn emit_sample(&mut self, track: TrackId, sample: Sample, now: Instant) {
        self.announce_discontinuity();
        self.announce_tracks();
        let Some(live) = self.live.as_mut() else {
            return;
        };
        if !live.seen_first_sample {
            self.events.push_back(Event::Status(Status::Live));
            live.seen_first_sample = true;
            self.attempt = 0;
        }
        let confirmed = core::mem::take(&mut live.confirms_v1);
        live.last_sample_at = now;
        live.starved_data_fired = false;
        live.starved_nodata_fired = false;
        live.notices.reset();
        self.events.extend(live.pre_sample.drain(..));
        self.events.push_back(Event::Sample {
            track,
            sample,
            join: None,
        });
        if confirmed {
            self.known
                .remember(&self.request_url, crate::rtsp_version::RtspVersion::V1);
        }
    }

    fn flush_depacketiser(&mut self, now: Instant) {
        let Some(live) = self.live.as_mut() else {
            return;
        };
        if live.phase != Phase::Playing {
            return;
        }
        let Some(depa) = live.depa.as_mut() else {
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
        let Some(live) = self.live.as_mut() else {
            return;
        };
        let Some(depa) = live.depa.as_ref() else {
            return;
        };
        let placed = live.aligner.flush(depa);
        self.emit_aligned(placed, now);
    }

    fn run_timers(&mut self, now: Instant, auth: &AuthState) {
        let _ = auth;
        let (phase, read_paused, seen_first, connected_at) = match self.live.as_ref() {
            Some(live) => (
                live.phase,
                live.read_paused,
                live.seen_first_sample,
                live.connected_at,
            ),
            None => return,
        };
        match phase {
            Phase::Awaiting(_) | Phase::Playing => {}
            _ => return,
        }
        if !read_paused {
            if seen_first {
                if self.check_stall(now) {
                    return;
                }
            } else if now.saturating_duration_since(connected_at) >= self.cfg.start_timeout {
                self.fail_connection(now, LossCause::NoMedia);
                return;
            }
        }
        let probing = self
            .live
            .as_ref()
            .is_some_and(|l| l.conn.host_describes().is_none());
        if phase == Phase::Playing || probing || self.is_2_0() {
            self.engine_if_due(now);
        }
    }

    /// Gives the engine its clock when the engine's own timer (keep-alive, session timeout, the
    /// 2.0 answer timeout) has been reached, and drains what it did.
    fn engine_if_due(&mut self, now: Instant) {
        let Some(live) = self.live.as_mut() else {
            return;
        };
        let conn = live.id;
        if live.wake.is_none_or(|due| now < due) {
            return;
        }
        live.conn.on_deadline(now);
        self.pump(conn, now, None);
    }

    fn check_stall(&mut self, now: Instant) -> bool {
        let Some(live) = self.live.as_mut() else {
            return false;
        };
        let idle = now.saturating_duration_since(live.last_byte_at);
        if idle < self.cfg.stall_notice {
            return false;
        }
        if !live.starved_nodata_fired {
            self.events.push_back(Event::Starved(StarveKind::NoData));
            live.starved_nodata_fired = true;
        }
        for at in live.notices.due(now, self.cfg.max_stall_notices_per_poll) {
            let idle_at = at.saturating_duration_since(live.last_byte_at);
            self.events
                .push_back(Event::Status(Status::Stalled { stalled: idle_at }));
            live.stalled = true;
        }
        live.notices.rearm_ahead(now);
        if idle >= self.cfg.stall_reconnect {
            let ended = self.end_of();
            self.flush_depacketiser(now);
            self.drop_connection(true, now);
            self.events.push_back(Event::ConnectionLost {
                cause: LossCause::Stalled,
            });
            self.backoff_after_played(ended.connected_at, now);
            return true;
        }
        false
    }

    fn fail_connection(&mut self, now: Instant, cause: LossCause) {
        self.drop_connection(true, now);
        self.fail_before_playing(now, cause);
    }

    fn connection_lost(&mut self, now: Instant) {
        self.flush_depacketiser(now);
        let ended = self.end_of();
        self.drop_connection(false, now);
        self.after_connection_end(ended, now);
    }

    /// The connection is gone: `ended` says how it went. A connection that played is followed
    /// by the short reconnect; one that did not is a failed attempt.
    fn after_connection_end(&mut self, ended: Ended, now: Instant) {
        if ended.played {
            self.events.push_back(Event::ConnectionLost {
                cause: LossCause::Ended,
            });
            self.backoff_after_played(ended.connected_at, now);
        } else {
            self.fail_before_playing(now, LossCause::NoMedia);
        }
    }

    /// Re-reads the engine's next deadline after it was driven.
    fn refresh_wake(&mut self) {
        if let Some(live) = self.live.as_mut() {
            live.wake = live.conn.next_deadline();
        }
    }

    /// Whether the live connection has delivered a sample, and when it started: what the end of
    /// the connection is judged by once its value is gone.
    fn end_of(&self) -> Ended {
        match &self.live {
            Some(live) => Ended {
                played: live.seen_first_sample,
                connected_at: live.connected_at,
            },
            None => Ended {
                played: false,
                connected_at: Instant::ZERO,
            },
        }
    }

    fn fail_before_playing(&mut self, now: Instant, cause: LossCause) {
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
            self.standby = Standby::Closed;
            self.events.push_back(Event::Error {
                kind: crate::ErrorKind::ReconnectAttemptsExhausted {
                    attempts: self.attempt,
                },
                fatal: true,
            });
            return;
        }
        let wait = self.retry.on_disconnected(now);
        self.events.push_back(Event::ConnectionLost { cause });
        self.events.push_back(Event::Status(Status::Reconnecting {
            attempt: self.retry.attempts(),
        }));
        self.standby = Standby::Backoff(now.checked_add(wait));
    }
}

use crate::error::TransportError;
use crate::source::api::{Cx, Said, Source};
use buffering_runtime::Hint;

impl Source for RtspSource {
    fn on_connected(&mut self, conn: ConnId, cx: &mut Cx<'_>) {
        RtspSource::on_connected(self, conn, cx.now);
    }

    fn on_data(&mut self, conn: ConnId, bytes: &[u8], cx: &mut Cx<'_>) {
        let lost = RtspSource::on_data(self, conn, bytes, cx.now, cx.auth);
        self.read = Some(Said::Bytes {
            payload: bytes.len(),
            media: self.take_media_bytes(),
        });
        let len = bytes.len();
        self.after.extend((len > 0).then(|| Said::Chunk {
            len,
            pcrs: Vec::new(),
        }));
        self.after
            .extend(lost.then_some(Said::Hint(Hint::SourceError)));
    }

    fn on_closed(&mut self, conn: ConnId, error: Option<&TransportError>, cx: &mut Cx<'_>) {
        if RtspSource::on_closed(self, conn, cx.now) {
            self.after.push_back(Said::Hint(if error.is_some() {
                Hint::SourceError
            } else {
                Hint::SourceEnded
            }));
        }
    }

    fn on_deadline(&mut self, cx: &mut Cx<'_>) {
        self.poll(cx.now, cx.auth);
    }

    fn on_credentials(&mut self, cx: &mut Cx<'_>) {
        RtspSource::on_credentials(self, cx.now, cx.auth);
    }

    fn reconnect(&mut self, cx: &mut Cx<'_>) {
        RtspSource::reconnect(self, cx.now);
    }

    fn set_read_paused(&mut self, paused: bool, cx: &mut Cx<'_>) {
        RtspSource::set_read_paused(self, paused, cx.now);
        if let Some(conn) = self.conn() {
            self.actions.push_back(if paused {
                Action::PauseRead { conn }
            } else {
                Action::ResumeRead { conn }
            });
        }
    }

    fn farewell(&mut self, _now: Instant) -> Vec<Action> {
        self.actions.clear();
        self.close();
        self.take_actions().into()
    }

    fn next(&mut self, cx: &mut Cx<'_>) -> Option<Said> {
        if let Some(read) = self.read.take() {
            return Some(read);
        }
        if let Some(event) = self.events.pop_front() {
            return Some(match event {
                Event::Status(Status::Establishing) => Said::Connected,
                event => Said::Event(event),
            });
        }
        self.sync_wake(cx.now);
        let action = self.actions.pop_front().map(Said::Do);
        action.or_else(|| self.after.pop_front())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::time::Duration;

    /// A source whose first connection is up under `conn` (a 1.0 engine, connected), in `phase`.
    fn connected_source(url: &Url) -> RtspSource {
        let mut source = rtsp_source(url);
        source.take_actions();
        source.on_connected(ConnId::new(1), Instant::ZERO);
        source
    }

    fn rtsp_source(url: &Url) -> RtspSource {
        RtspSource::new(
            url,
            &crate::test_support::ts_http_config(),
            0,
            Instant::ZERO,
            core::num::NonZeroUsize::MAX,
            crate::test_support::DEFAULT_RTSP_LIMITS,
            crate::test_support::DEFAULT_MAX_SDP_TRACKS,
            broadcast_core::Profile::Headend,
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
        if let Some(live) = source.live.as_mut() {
            live.seen_first_sample = true;
        }
        source.after_connection_end(
            Ended {
                played: true,
                connected_at: Instant::from_micros(u64::MAX),
            },
            Instant::from_micros(u64::MAX),
        );

        assert_eq!(source.standby, Standby::Backoff(None));
        assert_eq!(source.next_deadline(), None);
        source.reconnect_if_due(
            Instant::from_micros(u64::MAX),
            &AuthState::new(
                url.clone(),
                Vec::new(),
                crate::test_support::DEFAULT_AUTH_LIMITS,
            ),
        );
        assert_eq!(source.standby, Standby::Backoff(None));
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
        assert_eq!(source.parse_describe(&body, None, Instant::ZERO), None);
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
        source.live.as_mut().expect("a connecting socket").id = ConnId::new(u32::MAX);
        source.start_connect(Instant::ZERO, None);
        assert_ne!(source.conn(), Some(ConnId::new(u32::MAX)));
        assert!(source.conn().is_some());
    }

    #[test]
    fn connection_ids_wrap_to_one_and_skip_zero() {
        let url = Url::parse("rtsp://cam.test/live/").unwrap();
        let mut source = rtsp_source(&url);
        source.live = None;
        source.next_conn = u32::MAX;
        source.start_connect(Instant::ZERO, None);
        assert_eq!(source.conn(), Some(ConnId::new(u32::MAX)));
        source.live = None;
        source.start_connect(Instant::ZERO, None);
        assert_eq!(source.conn(), Some(ConnId::new(1)));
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
        let conn = source.conn().expect("a connecting socket");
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
    fn dropping_the_connection_drops_tracks_and_timers_with_it() {
        let url = Url::parse("rtsp://cam.test/live/").unwrap();
        let mut source = rtsp_source(&url);
        source.take_actions();
        {
            let live = source.live.as_mut().expect("a connecting socket");
            live.tracks.push(track_init());
            live.tracks_dirty = true;
            live.stalled = true;
            let _ = live.notices.due(Instant::ZERO, 1);
            live.starved_data_fired = true;
            live.starved_nodata_fired = true;
            live.pre_sample.push(Event::Discontinuity);
        }
        source.drop_connection(false, Instant::ZERO);
        assert!(source.live.is_none(), "no connection is no value");
        assert!(source.tracks().is_empty());
        assert!(source.plan_mut().is_none());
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
            broadcast_core::Profile::Headend,
            crate::rtsp_version::RtspVersionPolicy::Rtsp1Only,
        )
        .unwrap_or_else(|_| panic!("the limits are accepted"));
        if let Some(live) = source.live.as_mut() {
            live.conn
                .set_credentials(broadcast_auth::Credentials::new("admin", "s3cret"), None);
        }
        let conn = source.conn().expect("a connecting socket");
        source.on_connected(conn, Instant::ZERO);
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
        source.on_data(conn, stale(1).as_bytes(), Instant::ZERO, &mut auth);
        assert_eq!(
            source.take_actions().len(),
            1,
            "the one configured replay is written"
        );
        source.on_data(conn, stale(2).as_bytes(), Instant::ZERO, &mut auth);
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
        let mut source = connected_source(&url);
        source.live.as_mut().expect("a connection").phase = Phase::Playing;
        source.take_actions();
        let conn = source.conn().expect("a connection");
        let mut auth = AuthState::new(
            url.clone(),
            Vec::new(),
            crate::test_support::DEFAULT_AUTH_LIMITS,
        );
        let ping = b"GET_PARAMETER rtsp://cam.test/live/ RTSP/1.0\r\nCSeq: 5\r\n\r\n";
        source.on_data(conn, ping, Instant::ZERO, &mut auth);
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
        source.live.as_mut().expect("a connecting socket").phase = Phase::Awaiting(Req::Describe);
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
            None,
            Instant::ZERO,
            Some(&mut auth),
        );
        assert!(source.live.as_ref().expect("a connection").stale_replayed);
        assert_eq!(
            source.take_actions().len(),
            1,
            "the stale challenge replays the request once"
        );
        source.on_unauthorized(
            STATUS_PROXY_AUTH_REQUIRED,
            Req::Describe,
            None,
            Instant::ZERO,
            Some(&mut auth),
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
        source.live.as_mut().expect("a connecting socket").phase = Phase::Awaiting(Req::Describe);
        source.challenge = Some("Digest realm=\"cam\", nonce=\"n1\", qop=\"auth\"".to_string());
        source.take_actions();
        let mut auth = AuthState::new(
            url.clone(),
            Vec::new(),
            crate::test_support::DEFAULT_AUTH_LIMITS,
        );
        auth.set_credentials(broadcast_auth::Credentials::new("admin", "s3cret"));
        source.on_unauthorized(
            STATUS_UNAUTHORIZED,
            Req::Describe,
            None,
            Instant::ZERO,
            Some(&mut auth),
        );
        assert!(
            source.take_actions().is_empty(),
            "credentials the server already rejected are not replayed"
        );
        assert!(!source.live.as_ref().expect("a connection").stale_replayed);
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
        {
            let live = source.live.as_mut().expect("a connecting socket");
            live.seen_first_sample = true;
            live.starved_nodata_fired = true;
            live.last_byte_at = Instant::ZERO;
        }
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
            source
                .live
                .as_mut()
                .expect("a connection")
                .notices
                .next()
                .is_some_and(|next| next > now),
            "the next notice is ahead of this instant"
        );
    }

    #[test]
    fn stall_notices_back_off_as_they_do_for_ts_over_http() {
        let url = Url::parse("rtsp://cam.test/live/").unwrap();
        let mut source = rtsp_source(&url);
        source.take_actions();
        {
            let live = source.live.as_mut().expect("a connecting socket");
            live.seen_first_sample = true;
            live.starved_nodata_fired = true;
            live.last_byte_at = Instant::ZERO;
        }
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
        if let Some(live) = source.live.as_mut() {
            live.tracks.push(track_init());
        }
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
        match &source.tracks()[0].config {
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
        {
            let live = source.live.as_mut().expect("a connecting socket");
            live.phase = Phase::Playing;
            live.tracks.push(track_init());
            live.depa = Some(RtpStreamDepacketiser::new(
                vec![RtpStreamTrack::new(
                    TrackId::new(1),
                    transmux::rtp::RtpMediaKind::H264,
                    placeholder_avc(),
                    broadcast_core::timescale::Timescale::try_new(90_000).expect("timescale"),
                )],
                test_harness::collect::rtp_limits(),
            ));
        }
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
        assert!(
            source
                .live
                .as_ref()
                .expect("a connection")
                .starved_data_fired
        );
        source.on_media(0, &[0xFF], Instant::from_micros(7_000_000));
        assert_eq!(starved_data(&mut source), 0, "not repeated while starved");
    }

    #[test]
    fn an_avc_track_without_an_sps_is_not_announced() {
        let url = Url::parse("rtsp://cam.test/live/").unwrap();
        let mut source = rtsp_source(&url);
        source.take_actions();
        source.take_events();
        {
            let live = source.live.as_mut().expect("a connecting socket");
            live.depa = Some(RtpStreamDepacketiser::new(
                vec![RtpStreamTrack::new(
                    TrackId::new(1),
                    transmux::rtp::RtpMediaKind::H264,
                    placeholder_avc(),
                    broadcast_core::timescale::Timescale::try_new(90_000).expect("timescale"),
                )],
                test_harness::collect::rtp_limits(),
            ));
            live.tracks_dirty = true;
        }
        source.announce_tracks();
        assert!(
            source.take_events().is_empty(),
            "a hardware decoder cannot use an empty avcC"
        );
    }
}
