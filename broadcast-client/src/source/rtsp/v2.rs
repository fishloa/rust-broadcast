//! RTSP 2.0 (RFC 7826) for the RTSP source, under the caller's [`RtspVersionPolicy`]
//! (feature `rtsp2`).
//!
//! The 2.0 engine replaces the 1.0 `ClientSession` for one connection: it writes the requests and
//! reads the answers. Everything after that is the source's own: the same `RtspSource::on_response`
//! reads the status, the same track selection (`parse_tracks`), depacketiser, reorder buffer,
//! A/V alignment, loss counting, stall timers and reconnect timer run on the media it delivers.
//! A connection is a fresh [`Client`] with one session; a reconnect makes new ones, and no session
//! is resumed.

use alloc::boxed::Box;
use alloc::collections::VecDeque;
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use core::time::Duration;

use broadcast_auth::{AuthState, Credentials};
use broadcast_core::ids::TrackId;
use broadcast_core::stage::Instant;
use rtsp_runtime::sdp::SdpDescription;
use rtsp_runtime::v2::{
    AcceptRanges, Action as ClientAction, Answer, Client, ClientConfig, ClientError,
    DescribeRequest, Disconnect, Event as ClientEvent, InterleavedChannels, NotifyReason,
    PlayRequest, Probe, ProbeAction, ProbeConfig, ProbeOutcome, RangeFormat, RedirectDue,
    RequestId, Route, RtpProfile, Security, SessionEnd, SessionKey, SetupRequest, Startup,
    TransportOffer, TransportSpec, Withheld,
};
use rtsp_runtime::{Method, StatusCode};
use url::Url;

use super::{Phase, Req, RtspSource, effective_port};
use crate::events::{Action, ErrorKind, Event, Status};
use crate::rtsp_version::{
    RtspNotice, RtspVersion, RtspVersionChosen, RtspVersionPolicy, RtspVersionReason, RtspWithheld,
};

const CONTROL: &str = "control";
const SDP_TYPE: &str = "application/sdp";
const NEXT_CHANNEL: u8 = 1;
/// A sign of life goes out at half the session timeout, as both engines have it (RFC 7826 §10.5).
const KEEP_ALIVE_FRACTION: u32 = 2;

/// The server a version was found for.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Server {
    scheme: String,
    host: String,
    port: u16,
}

impl Server {
    fn of(url: &Url) -> Self {
        Self {
            scheme: url.scheme().to_owned(),
            host: url.host_str().unwrap_or_default().to_owned(),
            port: effective_port(url),
        }
    }
}

/// The host does not read the connection, or only just began to again: an answer it has not handed in
/// says nothing about the server, so the engine's response timeout is not asked. The session is kept
/// alive meanwhile as in 1.0, by requests on the timer alone.
#[derive(Debug, Clone, Copy)]
struct Hold {
    next_keep_alive: Option<Instant>,
    /// Set when reading resumes: what waited in the socket has one response time to come in.
    until: Option<Instant>,
}

pub(super) enum Wire {
    V1,
    Probing(Box<Probe>),
    V2(Box<Engine>),
}

/// The 2.0 engine of one connection and what the source keeps beside it.
pub(super) struct Engine {
    client: Client,
    session: SessionKey,
    awaited: Option<RequestId>,
    answer: Option<Box<Answer>>,
    challenge: Option<String>,
    location: Option<Url>,
    withheld: Option<RtspWithheld>,
    streams: Vec<Option<Url>>,
    aggregate: Url,
    teardown_sent: bool,
}

pub(super) struct Version {
    policy: RtspVersionPolicy,
    /// What servers answered, the latest last. As many as one chain of redirects can visit.
    remembered: VecDeque<(Server, RtspVersion)>,
    /// The next connection goes to the same server at once and is 1.0, for this reason.
    switch: Option<RtspVersionReason>,
    wire: Wire,
    clock: Instant,
    credentials: Option<Credentials>,
    /// The server has announced that it moves the session: however the connection ends, the pull does.
    redirected: bool,
    redirect_at: Option<Instant>,
    hold: Option<Hold>,
}

impl Version {
    pub(super) const fn new(policy: RtspVersionPolicy, now: Instant) -> Self {
        Self {
            policy,
            remembered: VecDeque::new(),
            switch: None,
            wire: Wire::V1,
            clock: now,
            credentials: None,
            redirected: false,
            redirect_at: None,
            hold: None,
        }
    }

    pub(super) fn forget_connection(&mut self) {
        self.wire = Wire::V1;
        self.hold = None;
    }

    pub(super) const fn is_switching(&self) -> bool {
        self.switch.is_some()
    }

    fn known(&self, server: &Server) -> Option<RtspVersion> {
        let mut found = self.remembered.iter();
        found
            .find(|(s, _)| s == server)
            .map(|(_, version)| *version)
    }

    fn forget(&mut self, server: &Server) {
        self.remembered.retain(|(s, _)| s != server);
    }

    fn remember(&mut self, server: Server, version: RtspVersion, most: usize) {
        self.forget(&server);
        while self.remembered.len() >= most.max(1) {
            self.remembered.pop_front();
        }
        self.remembered.push_back((server, version));
    }

    const fn is_only(&self) -> bool {
        matches!(self.policy, RtspVersionPolicy::Rtsp2Only(_))
    }
}

fn withheld_of(reason: Withheld) -> RtspWithheld {
    match reason {
        Withheld::InsecureConnection => RtspWithheld::InsecureConnection,
        _ => RtspWithheld::UnusableChallenge,
    }
}

fn stripped(url: &Url) -> Url {
    let mut url = url.clone();
    let _ = url.set_username("");
    let _ = url.set_password(None);
    url
}

impl RtspSource {
    pub(super) const fn is_2_0(&self) -> bool {
        matches!(self.version.wire, Wire::V2(_))
    }

    pub(super) fn hold_credentials(&mut self, credentials: &Credentials) {
        self.version.credentials = Some(credentials.clone());
        if let Wire::V2(engine) = &mut self.version.wire {
            engine.client.set_credentials(credentials.clone());
        }
    }

    fn engine(&mut self) -> Option<&mut Engine> {
        match &mut self.version.wire {
            Wire::V2(engine) => Some(engine),
            _ => None,
        }
    }

    fn chosen(&mut self, version: RtspVersion, reason: RtspVersionReason) {
        self.events
            .push_back(Event::RtspVersion(RtspVersionChosen::new(version, reason)));
    }

    fn fatal(&mut self, kind: ErrorKind) {
        self.events.push_back(Event::Error { kind, fatal: true });
        self.drop_connection(false);
        self.phase = Phase::Closed;
    }

    fn remember(&mut self, version: RtspVersion) {
        let most = usize::try_from(self.max_redirects)
            .unwrap_or_default()
            .saturating_add(1);
        let server = Server::of(&self.request_url);
        self.version.remember(server, version, most);
    }

    /// The connection failed before a sample: the server is asked again, and by the backoff.
    pub(super) fn forget_server(&mut self) {
        self.version.switch = None;
        self.version.forget(&Server::of(&self.request_url));
    }

    /// Ends the pull when the server has redirected it.
    pub(super) fn redirect_ends_pull(&mut self) -> bool {
        let redirected = self.version.redirected;
        if redirected {
            self.fatal(ErrorKind::RtspRedirected);
        }
        redirected
    }

    /// Goes on in 1.0 on one new connection to the same server. It is the only connection that does
    /// not wait for the backoff, and a 1.0 connection never leads to another.
    fn switch_to_1_0(&mut self, reason: RtspVersionReason, now: Instant) {
        self.drop_connection(false);
        self.version.switch = Some(reason);
        self.events
            .push_back(Event::Status(Status::Reconnecting { attempt: 0 }));
        self.phase = Phase::Backoff(Some(now));
    }

    fn client_config(&self) -> Option<ClientConfig> {
        let settings = self.version.policy.settings()?;
        ClientConfig::new(&self.request_url, settings.limits, settings.timings)
            .ok()
            .map(|config| config.with_damage_policy(self.damage_policy.clone()))
    }

    fn security(&self) -> Security {
        if self.tls {
            Security::Tls
        } else {
            Security::Plain
        }
    }

    fn write_to_conn(&mut self, bytes: Vec<u8>) {
        if let Some(conn) = self.conn {
            self.actions.push_back(Action::Send { conn, bytes });
        }
    }

    fn invalid_limits(&mut self) {
        self.phase = Phase::Closed;
        self.events.push_back(Event::Error {
            kind: ErrorKind::RtspLimitsInvalid,
            fatal: true,
        });
    }

    /// The connection is up: ask which version, or go on with the one an earlier connection found.
    /// `true` when this took over from the 1.0 request the caller would send next.
    pub(super) fn begin_version(&mut self, now: Instant) -> bool {
        self.version.clock = now;
        self.version.redirected = false;
        self.version.redirect_at = None;
        let Some(settings) = self.version.policy.settings().copied() else {
            return false;
        };
        if let Some(reason) = self.version.switch.take() {
            self.chosen(RtspVersion::V1, reason);
            return false;
        }
        match self.version.known(&Server::of(&self.request_url)) {
            Some(RtspVersion::V1) => {
                self.chosen(RtspVersion::V1, RtspVersionReason::Remembered);
                false
            }
            Some(RtspVersion::V2) => {
                let Some(config) = self.client_config() else {
                    self.invalid_limits();
                    return true;
                };
                let mut client = Client::new(config);
                if client.on_connected(self.security(), now).is_err() {
                    self.fail_connection(now);
                    return true;
                }
                if !self.start_2_0(client, RtspVersionReason::Remembered)
                    || !self.send(Req::Describe)
                {
                    self.fail_connection(now);
                }
                true
            }
            None => {
                let Some(client) = self.client_config() else {
                    self.invalid_limits();
                    return true;
                };
                let probe = ProbeConfig::new(
                    client,
                    self.request_url.clone(),
                    self.security(),
                    settings.limits.transport,
                );
                match Probe::new(probe, self.cfg.start_timeout, now) {
                    Ok(mut probe) => {
                        while let Some(action) = probe.poll() {
                            if let ProbeAction::Write(bytes) = action {
                                self.write_to_conn(bytes);
                            }
                        }
                        self.version.wire = Wire::Probing(Box::new(probe));
                        self.phase = Phase::Awaiting(Req::Describe);
                    }
                    Err(_) => self.fail_connection(now),
                }
                true
            }
        }
    }

    fn start_2_0(&mut self, mut client: Client, reason: RtspVersionReason) -> bool {
        let Ok(session) = client.open(Startup::Sequential) else {
            return false;
        };
        if let Some(credentials) = self
            .version
            .credentials
            .clone()
            .filter(|_| self.credentials_in_scope)
        {
            // A challenge they cannot answer leaves them set for the next one.
            let _ = match &self.challenge {
                Some(challenge) => client.set_credentials_for(credentials, challenge),
                None => {
                    client.set_credentials(credentials);
                    Ok(())
                }
            };
        }
        self.version.wire = Wire::V2(Box::new(Engine {
            client,
            session,
            awaited: None,
            answer: None,
            challenge: None,
            location: None,
            withheld: None,
            streams: Vec::new(),
            aggregate: self.request_url.clone(),
            teardown_sent: false,
        }));
        self.chosen(RtspVersion::V2, reason);
        true
    }

    pub(super) fn probe_closed(&mut self, now: Instant) -> bool {
        let Wire::Probing(probe) = &mut self.version.wire else {
            return false;
        };
        probe.on_closed();
        self.settle_probe(now, None);
        true
    }

    /// `true` while the probe is the whole of the connection's business.
    pub(super) fn probe_deadline(&mut self, now: Instant) -> bool {
        let Wire::Probing(probe) = &mut self.version.wire else {
            return false;
        };
        probe.on_deadline(now);
        self.settle_probe(now, None);
        true
    }

    fn settle_probe(&mut self, now: Instant, auth: Option<&mut AuthState>) {
        let Wire::Probing(probe) = &mut self.version.wire else {
            return;
        };
        let Some(outcome) = probe.take_outcome() else {
            return;
        };
        self.version.wire = Wire::V1;
        match outcome {
            ProbeOutcome::V2 { client, events, .. } => {
                self.remember(RtspVersion::V2);
                if !self.start_2_0(*client, RtspVersionReason::Answered2) {
                    self.fail_connection(now);
                    return;
                }
                for event in events {
                    self.handle_2_0(event, now, None);
                }
                self.pump_2_0(now, auth);
                if self.is_2_0() && !self.send(Req::Describe) {
                    self.fail_connection(now);
                }
            }
            ProbeOutcome::V1 {
                cause,
                next_cseq,
                leftover,
                ..
            } => self.downgrade_after_answer(
                RtspVersionReason::from_v1(cause),
                next_cseq,
                &leftover,
                now,
                auth,
            ),
            ProbeOutcome::NoAnswer(reason) => {
                let reason = RtspVersionReason::NoAnswer(reason);
                if self.version.is_only() {
                    self.events.push_back(Event::Error {
                        kind: ErrorKind::RtspVersionUnavailable { reason },
                        fatal: false,
                    });
                    self.drop_connection(false);
                    self.fail_before_playing(now);
                } else {
                    self.switch_to_1_0(reason, now);
                }
            }
            _ => self.fail_connection(now),
        }
    }

    fn downgrade_after_answer(
        &mut self,
        reason: RtspVersionReason,
        next_cseq: u32,
        leftover: &[u8],
        now: Instant,
        auth: Option<&mut AuthState>,
    ) {
        if self.version.is_only() {
            self.fatal(ErrorKind::RtspVersionUnavailable { reason });
            return;
        }
        self.remember(RtspVersion::V1);
        self.chosen(RtspVersion::V1, reason);
        let config = rtsp_runtime::RtspClientConfig::new(self.limits)
            .with_damage_policy(self.damage_policy.clone())
            .with_initial_cseq(next_cseq);
        let Ok(mut client) = rtsp_runtime::ClientSession::new(config) else {
            self.invalid_limits();
            return;
        };
        if let Some(credentials) = self
            .version
            .credentials
            .clone()
            .filter(|_| self.credentials_in_scope)
        {
            Self::apply_credentials(&mut client, credentials, self.challenge.as_deref());
        }
        self.client = client;
        if !leftover.is_empty()
            && let (Some(conn), Some(auth)) = (self.conn, auth)
        {
            self.on_data_1_0(conn, leftover, now, auth);
        }
        if self.conn.is_some()
            && self.phase == Phase::Awaiting(Req::Describe)
            && !self.send(Req::Describe)
        {
            self.fail_connection(now);
        }
    }

    pub(super) fn on_data_2_0(
        &mut self,
        conn: crate::ConnId,
        bytes: &[u8],
        now: Instant,
        auth: &mut AuthState,
    ) -> Option<bool> {
        self.version.clock = now;
        match &mut self.version.wire {
            Wire::V1 => None,
            Wire::Probing(probe) => {
                let _ = probe.on_data(bytes, now);
                self.settle_probe(now, Some(auth));
                Some(self.conn != Some(conn) && self.discontinuity_pending)
            }
            Wire::V2(engine) => {
                let result = engine.client.on_data(bytes, now);
                self.pump_2_0(now, Some(auth));
                if let Err(error) = result {
                    self.v2_error(&error, conn, now);
                }
                Some(self.conn != Some(conn) && self.discontinuity_pending)
            }
        }
    }

    fn v2_error(&mut self, error: &ClientError, conn: crate::ConnId, now: Instant) {
        let refused = match error {
            ClientError::Engine(rtsp_runtime::Error::Damage(refused))
            | ClientError::Connection(rtsp_runtime::Error::Damage(refused)) => Some(refused),
            _ => None,
        };
        if let Some(refused) = refused.filter(|_| self.phase != Phase::Closed) {
            self.events
                .push_back(Event::Damage(refused.damage().clone()));
            self.events.push_back(Event::Error {
                kind: ErrorKind::DamageRefused,
                fatal: true,
            });
            self.close();
            return;
        }
        if self.conn == Some(conn) {
            self.connection_lost(now);
        }
    }

    pub(super) fn send_2_0(&mut self, req: Req) -> bool {
        let now = self.version.clock;
        let Wire::V2(engine) = &mut self.version.wire else {
            return false;
        };
        let sent = match req {
            Req::Describe => DescribeRequest::new()
                .with_accept(SDP_TYPE)
                .map_err(|_| ())
                .and_then(|request| {
                    engine
                        .client
                        .describe(&self.request_url, request, now)
                        .map_err(|_| ())
                }),
            Req::Setup(index) => {
                let (Some(Some(url)), Some(track)) =
                    (engine.streams.get(index), self.tracks.get(index))
                else {
                    return false;
                };
                let offer = InterleavedChannels::new(track.channel, track.rtcp_channel)
                    .ok()
                    .map(|channels| TransportSpec::interleaved(RtpProfile::Avp, channels))
                    .and_then(|spec| TransportOffer::new([spec]).ok());
                let formats = AcceptRanges::new([RangeFormat::Npt]).ok();
                match (offer, formats) {
                    (Some(offer), Some(formats)) => engine
                        .client
                        .setup(engine.session, url, SetupRequest::new(offer, formats), now)
                        .map_err(|_| ()),
                    _ => Err(()),
                }
            }
            Req::Play => engine
                .client
                .play(engine.session, &engine.aggregate, PlayRequest::new(), now)
                .map_err(|_| ()),
        };
        let Ok(id) = sent else {
            return false;
        };
        engine.awaited = Some(id);
        self.phase = Phase::Awaiting(req);
        self.pump_2_0(now, None);
        true
    }

    /// Hands the engine's writes to the host and reads what it has to say, until it has nothing left.
    pub(super) fn pump_2_0(&mut self, now: Instant, mut auth: Option<&mut AuthState>) {
        loop {
            let Wire::V2(engine) = &mut self.version.wire else {
                return;
            };
            let mut writes = Vec::new();
            while let Some(action) = engine.client.poll() {
                if let ClientAction::Write(bytes) = action {
                    writes.push(bytes.into_bytes());
                }
            }
            let event = engine.client.next_event();
            for bytes in writes {
                self.write_to_conn(bytes);
            }
            let Some(event) = event else {
                break;
            };
            self.handle_2_0(event, now, auth.as_deref_mut());
        }
        if let Wire::V2(engine) = &self.version.wire {
            let is_overdue = engine.client.next_deadline().is_some_and(|due| due <= now);
            let resumed = self.version.hold.is_some_and(|hold| hold.until.is_some());
            if resumed && !is_overdue {
                self.version.hold = None;
            }
            self.arm_keepalive_wake(now);
        }
    }

    fn handle_2_0(&mut self, event: ClientEvent, now: Instant, auth: Option<&mut AuthState>) {
        match event {
            ClientEvent::Response {
                request,
                method,
                answer,
                ..
            } => self.on_answer_2_0(request, &method, answer, now, auth),
            ClientEvent::Media { frame, .. } => self.on_media(frame.channel, &frame.payload, now),
            ClientEvent::Damage(damage) => self.events.push_back(Event::Damage(*damage)),
            ClientEvent::AnsweredInRtsp1 { request, .. } => self.answered_in_1_x(request, now),
            ClientEvent::CredentialsWithheld { reason, .. } => {
                if let Some(engine) = self.engine() {
                    engine.withheld = Some(withheld_of(reason));
                }
            }
            ClientEvent::Notified { notification, .. } => {
                self.on_notification(notification.reason(), now);
            }
            ClientEvent::Redirected { redirect, .. } => {
                let due = match redirect.due() {
                    RedirectDue::At(due) => Some(due),
                    _ => None,
                };
                let after = due.map(|due| due.saturating_duration_since(now));
                let location = redirect.location().map(|location| stripped(location.url()));
                self.version.redirected = true;
                self.version.redirect_at = due;
                self.events
                    .push_back(Event::RtspNotice(RtspNotice::Redirect { location, after }));
            }
            ClientEvent::TornDownByServer { .. } => self
                .events
                .push_back(Event::RtspNotice(RtspNotice::TornDown)),
            ClientEvent::SessionEnded { reason, .. } => self.session_ended(reason, now),
            ClientEvent::Disconnected(why) => self.disconnected(why, now),
            _ => {}
        }
    }

    fn on_answer_2_0(
        &mut self,
        request: RequestId,
        method: &Method,
        answer: Box<Answer>,
        now: Instant,
        auth: Option<&mut AuthState>,
    ) {
        let Some(engine) = self.engine() else {
            return;
        };
        if engine.awaited != Some(request) {
            return;
        }
        engine.awaited = None;
        let status: StatusCode = answer.status();
        let body = answer.body().to_vec();
        engine.challenge = answer.www_authenticate().map(str::to_owned);
        engine.location = answer.location().map(|location| location.url().clone());
        engine.answer = Some(answer);
        if status == StatusCode::Unauthorized
            && let Some(reason) = engine.withheld
        {
            self.fatal(ErrorKind::RtspCredentialsWithheld { reason });
            return;
        }
        if let Some(auth) = auth {
            self.on_response(method, status, &body, now, auth);
        }
    }

    fn on_notification(&mut self, reason: &NotifyReason, now: Instant) {
        match reason {
            NotifyReason::EndOfStream => {
                self.events
                    .push_back(Event::RtspNotice(RtspNotice::EndOfStream));
                if self.phase == Phase::Playing {
                    self.flush_depacketiser(now);
                    self.drop_connection(true);
                    self.after_connection_end(now);
                }
            }
            NotifyReason::MediaPropertiesUpdate => self
                .events
                .push_back(Event::RtspNotice(RtspNotice::MediaPropertiesChanged)),
            NotifyReason::ScaleChange => self
                .events
                .push_back(Event::RtspNotice(RtspNotice::ScaleChanged)),
            _ => {}
        }
    }

    fn answered_in_1_x(&mut self, request: RequestId, now: Instant) {
        if self.engine().is_none_or(|e| e.awaited != Some(request)) {
            return;
        }
        if self.version.is_only() {
            self.fatal(ErrorKind::RtspVersionUnavailable {
                reason: RtspVersionReason::Answered1,
            });
            return;
        }
        self.remember(RtspVersion::V1);
        self.switch_to_1_0(RtspVersionReason::Answered1, now);
    }

    fn session_ended(&mut self, reason: SessionEnd, now: Instant) {
        let ours = self
            .engine()
            .is_some_and(|engine| engine.teardown_sent && reason == SessionEnd::TornDown);
        if ours {
            return;
        }
        self.connection_over(now);
    }

    fn disconnected(&mut self, _why: Disconnect, now: Instant) {
        self.connection_over(now);
    }

    fn connection_over(&mut self, now: Instant) {
        if matches!(self.phase, Phase::WaitingAuth(_)) {
            self.drop_connection(false);
            return;
        }
        self.connection_lost(now);
    }

    pub(super) fn begin_setups_2_0(&mut self) -> bool {
        let Wire::V2(engine) = &mut self.version.wire else {
            return false;
        };
        let (Some(answer), Some(plan)) = (engine.answer.take(), self.plan.as_ref()) else {
            return false;
        };
        let Some(description) = core::str::from_utf8(answer.body())
            .ok()
            .and_then(|text| SdpDescription::parse(text).ok())
        else {
            return false;
        };
        engine.aggregate = answer
            .control_uri(description.get_first_attribute_value(CONTROL).flatten())
            .unwrap_or_else(|| self.request_url.clone());
        engine.streams.clear();
        for (index, setup) in plan.setups().iter().enumerate() {
            let control = description
                .medias
                .get(setup.media_index)
                .and_then(|media| media.get_first_attribute_value(CONTROL).flatten());
            let url = answer.control_uri(control);
            if let (Some(url), Some(track)) = (&url, self.tracks.get_mut(index)) {
                track.setup_uri = url.to_string();
            }
            engine.streams.push(url);
        }
        let missing: Vec<usize> = engine
            .streams
            .iter()
            .enumerate()
            .filter_map(|(index, url)| url.is_none().then_some(index))
            .collect();
        for index in missing {
            if !self.mark_dropped(index) {
                return false;
            }
        }
        let first = self.next_undropped(0);
        first < self.tracks.len() && self.send(Req::Setup(first))
    }

    pub(super) fn on_setup_ok_2_0(&mut self, index: usize) -> bool {
        let Some(answer) = self.engine().and_then(|engine| engine.answer.take()) else {
            return false;
        };
        let Some(TransportSpec { .. }) = answer.transport() else {
            return false;
        };
        let Some(Route::Interleaved(channels)) = answer.transport().map(TransportSpec::route)
        else {
            return false;
        };
        let rtp = channels.rtp();
        let Some(rtcp) = channels.rtcp().or_else(|| rtp.checked_add(NEXT_CHANNEL)) else {
            return false;
        };
        let taken = self.tracks.iter().enumerate().any(|(other, track)| {
            other != index
                && !track.dropped
                && other < index
                && [track.channel, track.rtcp_channel]
                    .iter()
                    .any(|used| *used == rtp || *used == rtcp)
        });
        let Some(track) = self.tracks.get_mut(index) else {
            return false;
        };
        if taken {
            return false;
        }
        track.channel = rtp;
        track.rtcp_channel = rtcp;
        self.advance_setup(index)
    }

    pub(super) fn note_rtp_info_2_0(&mut self) {
        let Some(answer) = self.engine().and_then(|engine| engine.answer.take()) else {
            return;
        };
        let Some(info) = answer.rtp_info() else {
            self.note_rtp_info_entries(answer.rtp_info_1_0());
            return;
        };
        let times: Vec<(TrackId, u32)> =
            info.streams()
                .iter()
                .filter_map(|stream| {
                    let url = stream.resolve(answer.request_uri()).ok()?;
                    let rtptime = stream.ssrcs().iter().find_map(|ssrc| ssrc.rtptime())?;
                    let track = self.tracks.iter().find(|track| {
                        Url::parse(&track.setup_uri).is_ok_and(|setup| setup == url)
                    })?;
                    Some((track.track_id, rtptime))
                })
                .collect();
        self.aligner.note_rtp_info(&times);
    }

    pub(super) fn redirect_location_2_0(&self) -> Option<String> {
        match &self.version.wire {
            Wire::V2(engine) => engine.location.as_ref().map(Url::to_string),
            _ => None,
        }
    }

    pub(super) fn challenge_line_2_0(&self) -> Option<String> {
        match &self.version.wire {
            Wire::V2(engine) => engine.challenge.clone(),
            _ => None,
        }
    }

    /// The host stopped or resumed reading the connection.
    pub(super) fn hold_answers_2_0(&mut self, paused: bool, now: Instant) {
        let Wire::V2(engine) = &self.version.wire else {
            return;
        };
        let next_keep_alive = match self.version.hold {
            Some(hold) => hold.next_keep_alive,
            None => engine.client.next_deadline(),
        };
        let timings = self.version.policy.settings().map(|s| s.timings);
        let until = timings
            .filter(|_| !paused)
            .and_then(|timings| now.checked_add(timings.response_timeout));
        self.version.hold = Some(Hold {
            next_keep_alive,
            until,
        });
        self.arm_keepalive_wake(now);
    }

    /// Does what is due while the answers cannot be read. `false` when they can be waited for again.
    fn keep_alive_held(&mut self, now: Instant) -> bool {
        let is_due = |at: Option<Instant>| at.is_some_and(|at| at <= now);
        let Some(hold) = self.version.hold else {
            return false;
        };
        if is_due(self.version.redirect_at) {
            self.connection_over(now);
            return true;
        }
        if is_due(hold.until) {
            self.version.hold = None;
            return false;
        }
        let Wire::V2(engine) = &mut self.version.wire else {
            return false;
        };
        if is_due(hold.next_keep_alive) {
            let floor = self.version.policy.settings().map_or(Duration::ZERO, |s| {
                s.limits.transport.min_keepalive_interval
            });
            let interval = engine
                .client
                .session_timeout(engine.session)
                .map_or(floor, |timeout| (timeout / KEEP_ALIVE_FRACTION).max(floor));
            self.version.hold = Some(Hold {
                next_keep_alive: now.checked_add(interval),
                ..hold
            });
            let session = Some(engine.session);
            if engine
                .client
                .options(session, &engine.aggregate, now)
                .is_err()
            {
                self.drop_connection(true);
                self.after_connection_end(now);
                return true;
            }
        }
        self.pump_2_0(now, None);
        true
    }

    pub(super) fn deadline_2_0(&self) -> Option<Instant> {
        if let Some(hold) = self.version.hold {
            let due = [hold.next_keep_alive, hold.until, self.version.redirect_at];
            return due.into_iter().flatten().min();
        }
        match &self.version.wire {
            Wire::V2(engine) => engine.client.next_deadline(),
            _ => None,
        }
    }

    pub(super) fn keep_alive_2_0(&mut self, now: Instant) {
        self.version.clock = now;
        if self.keepalive_wake.is_some_and(|wake| now < wake) {
            return;
        }
        if self.keep_alive_held(now) {
            return;
        }
        let Wire::V2(engine) = &mut self.version.wire else {
            return;
        };
        if engine.client.on_deadline(now).is_err() {
            self.pump_2_0(now, None);
            if self.is_2_0() {
                self.drop_connection(true);
                self.after_connection_end(now);
            }
            return;
        }
        self.pump_2_0(now, None);
    }

    pub(super) fn teardown_2_0(&mut self, conn: crate::ConnId) {
        let now = self.version.clock;
        let Wire::V2(engine) = &mut self.version.wire else {
            return;
        };
        if engine.teardown_sent || engine.client.session_id(engine.session).is_none() {
            return;
        }
        let streams = engine.client.streams(engine.session);
        let sent = engine
            .client
            .teardown(engine.session, &engine.aggregate, now)
            .or_else(|first| {
                streams.first().map_or(Err(first), |stream| {
                    engine.client.teardown(engine.session, stream, now)
                })
            });
        if sent.is_err() {
            return;
        }
        engine.teardown_sent = true;
        while let Some(action) = engine.client.poll() {
            if let ClientAction::Write(bytes) = action {
                self.actions.push_back(Action::Send {
                    conn,
                    bytes: bytes.into_bytes(),
                });
            }
        }
    }
}
