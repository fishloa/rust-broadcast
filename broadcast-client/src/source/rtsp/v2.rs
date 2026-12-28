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

use broadcast_auth::{AuthState, Credentials};
use broadcast_core::ids::TrackId;
use broadcast_core::stage::Instant;
use rtsp_runtime::sdp::SdpDescription;
use rtsp_runtime::v2::{
    AcceptRanges, Action as ClientAction, Answer, Client, ClientConfig, DescribeRequest,
    Disconnect, Event as ClientEvent, InterleavedChannels, NotifyReason, PlayRequest, Probe,
    ProbeAction, ProbeConfig, ProbeOutcome, RangeFormat, RedirectDue, RequestId, Route, RtpProfile,
    Security, SessionKey, SetupRequest, Startup, TransportOffer, TransportSpec, Withheld,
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

pub(super) enum Wire {
    V1,
    Probing(Box<Probe>),
    V2(Box<Engine>),
}

/// The call of the host that the events of the 2.0 engine are read after: what ended the connection
/// is told as an event of the client now, and the source handles it as it handled the error or the
/// event of that call on main (see `handle_2_0`).
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Call {
    /// `on_data`: bytes from the connection.
    Data,
    /// `on_deadline`: the keep-alive timer (or a response time that ran out).
    Deadline,
    /// Any other: a request sent, a connection opened, a probe, a teardown.
    Other,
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
        }
    }

    pub(super) fn forget_connection(&mut self) {
        self.wire = Wire::V1;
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
        ClientConfig::new(&self.request_url, settings.limits, settings.timings).ok()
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
                        while let Some(action) = probe.poll(now) {
                            if let ProbeAction::Send(bytes) = action {
                                self.write_to_conn(bytes.into_bytes());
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
        }));
        self.chosen(RtspVersion::V2, reason);
        true
    }

    pub(super) fn probe_closed(&mut self, now: Instant) -> bool {
        let Wire::Probing(probe) = &mut self.version.wire else {
            return false;
        };
        probe.on_closed(now);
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
        let Some(rtsp_runtime::v2::ProbeEvent::Outcome(outcome)) = probe.next_event() else {
            return;
        };
        self.version.wire = Wire::V1;
        match *outcome {
            ProbeOutcome::V2 { client, events, .. } => {
                self.remember(RtspVersion::V2);
                if !self.start_2_0(*client, RtspVersionReason::Answered2) {
                    self.fail_connection(now);
                    return;
                }
                for event in events {
                    self.handle_2_0(event, now, None, Call::Other);
                }
                self.pump_2_0(now, auth, Call::Other);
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
        let config = rtsp_runtime::RtspClientConfig::new(self.limits).with_initial_cseq(next_cseq);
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

    /// The host says the connection ended: the v2 client is told (`on_closed`) and what it
    /// reports meanwhile is handled as for any other event, the end of the connection itself
    /// aside: the host knows the connection ended, so no `Close` is asked for (the 1.0 client is
    /// not told at all). The phase of the source is then handled as for 1.0: `conn = None`,
    /// and for a live one the depacketiser flushed, the connection state forgotten and the
    /// backoff started.
    pub(super) fn closed_2_0(&mut self, now: Instant) -> bool {
        let Wire::V2(engine) = &mut self.version.wire else {
            return false;
        };
        engine.client.on_closed(now);
        loop {
            let Wire::V2(engine) = &mut self.version.wire else {
                return true;
            };
            let Some(event) = engine.client.next_event() else {
                return true;
            };
            if matches!(event, ClientEvent::Disconnected(_)) {
                continue;
            }
            self.handle_2_0(event, now, None, Call::Other);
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
                let _ = engine.client.on_data(bytes, now);
                self.pump_2_0(now, Some(auth), Call::Data);
                Some(self.conn != Some(conn) && self.discontinuity_pending)
            }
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
        self.pump_2_0(now, None, Call::Other);
        true
    }

    /// Hands the engine's writes to the host and reads what it has to say, until it has nothing left.
    pub(super) fn pump_2_0(&mut self, now: Instant, mut auth: Option<&mut AuthState>, call: Call) {
        loop {
            let Wire::V2(engine) = &mut self.version.wire else {
                return;
            };
            let mut writes = Vec::new();
            while let Some(action) = engine.client.poll(now) {
                if let ClientAction::Send(bytes) = action {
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
            self.handle_2_0(event, now, auth.as_deref_mut(), call);
        }
        if self.is_2_0() {
            self.arm_keepalive_wake(now);
        }
    }

    fn handle_2_0(
        &mut self,
        event: ClientEvent,
        now: Instant,
        auth: Option<&mut AuthState>,
        call: Call,
    ) {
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
                let location = redirect
                    .location()
                    .map(|location| crate::redirect::request_url(location.url().clone()));
                self.version.redirected = true;
                self.events
                    .push_back(Event::RtspNotice(RtspNotice::Redirect { location, after }));
            }
            ClientEvent::TornDownByServer { .. } => self
                .events
                .push_back(Event::RtspNotice(RtspNotice::TornDown)),
            ClientEvent::SessionEnded { .. } => self.connection_over(now),
            ClientEvent::Disconnected(reason) => self.disconnected_2_0(reason, now, call),
            ClientEvent::KeepAliveNotSent { .. } => {
                // As on main, where an `on_deadline` that failed (a keep-alive it could not
                // send) dropped the connection after a teardown and went on to the backoff.
                self.drop_connection(true);
                self.after_connection_end(now);
            }
            _ => {}
        }
    }

    /// The 2.0 client ended the connection. As on main: a failure that came back as an error of
    /// `on_data` (an unreadable message, a refused report) lost the connection
    /// (`connection_lost`); one that came back as an error of `on_deadline` (a report refused as
    /// the connection was given up) dropped it after a teardown (`drop_connection(true)`) and
    /// went on to the backoff; anything else is a connection that ended and is handled as a
    /// connection that ended (`connection_over`).
    fn disconnected_2_0(&mut self, reason: Disconnect, now: Instant, call: Call) {
        match (call, &reason) {
            (Call::Data, Disconnect::Unreadable(_) | Disconnect::Damage(_)) => {
                self.connection_lost(now);
            }
            (Call::Deadline, Disconnect::Damage(_)) => {
                self.drop_connection(true);
                self.after_connection_end(now);
            }
            _ => self.connection_over(now),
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
            .and_then(|text| SdpDescription::parse_limited(text, self.limits.max_sdp_bytes).ok())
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
        let times: Vec<(TrackId, u32)> = info
            .streams()
            .iter()
            .filter_map(|stream| {
                let url = crate::redirect::request_url(stream.resolve(answer.request_uri()).ok()?);
                let rtptime = stream.ssrcs().iter().find_map(|ssrc| ssrc.rtptime())?;
                let track = self
                    .tracks
                    .iter()
                    .find(|track| Url::parse(&track.setup_uri).is_ok_and(|setup| setup == url))?;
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
        let Wire::V2(engine) = &mut self.version.wire else {
            return;
        };
        engine.client.set_reading(!paused, now);
        self.arm_keepalive_wake(now);
    }

    pub(super) fn deadline_2_0(&self) -> Option<Instant> {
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
        let Wire::V2(engine) = &mut self.version.wire else {
            return;
        };
        engine.client.on_deadline(now);
        self.pump_2_0(now, None, Call::Deadline);
    }

    pub(super) fn teardown_2_0(&mut self, conn: crate::ConnId) {
        let now = self.version.clock;
        let Wire::V2(engine) = &mut self.version.wire else {
            return;
        };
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
        while let Some(action) = engine.client.poll(now) {
            if let ClientAction::Send(bytes) = action {
                self.actions.push_back(Action::Send {
                    conn,
                    bytes: bytes.into_bytes(),
                });
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn server(host: &str) -> Server {
        Server::of(&Url::parse(&format!("rtsp://{host}/")).unwrap())
    }

    #[test]
    fn the_servers_remembered_are_no_more_than_a_chain_of_redirects_can_visit() {
        let mut version = Version::new(RtspVersionPolicy::Rtsp1Only, Instant::from_millis(0));
        for host in ["a", "b", "c", "d"] {
            version.remember(server(host), RtspVersion::V2, 3);
        }
        assert_eq!(version.remembered.len(), 3);
        assert_eq!(version.known(&server("a")), None, "the oldest went first");
        for host in ["b", "c", "d"] {
            assert_eq!(version.known(&server(host)), Some(RtspVersion::V2));
        }
        version.remember(server("c"), RtspVersion::V1, 3);
        assert_eq!(version.remembered.len(), 3, "a server is held once");
        assert_eq!(version.known(&server("c")), Some(RtspVersion::V1));
        assert_eq!(version.known(&server("b")), Some(RtspVersion::V2));
        version.remember(server("e"), RtspVersion::V2, 0);
        assert_eq!(version.remembered.len(), 1, "never fewer than one");
    }
}
