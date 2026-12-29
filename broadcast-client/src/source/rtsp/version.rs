//! RTSP 2.0 (RFC 7826) for the RTSP source: which version a connection plays, under the
//! caller's [`RtspVersionPolicy`].
//!
//! What the version changes is the engine a connection runs on ([`super::conn`]); the source's
//! own policy (tracks, depacketiser, aligner, stall timers, reconnect, redirects, track choice)
//! is one code path for both. This module holds what only 2.0 has: what each server answered and
//! the one connection that follows a 2.0 attempt that lost its connection in 1.0; the credentials
//! a fresh 2.0 session is given; the control URIs and RTP-Info a 2.0 answer carries; and the
//! notices a 2.0 server sends.

use alloc::boxed::Box;
use alloc::collections::VecDeque;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use broadcast_auth::Credentials;
use broadcast_core::stage::Instant;
use rtsp_runtime::v2::{Answer, Client, NoAnswerReason, Route, TransportSpec};
use url::Url;

use super::{AuthState, Phase, Req, RtspSource, effective_port};
use crate::events::{ErrorKind, Event, Status};
use crate::rtsp_version::{
    RtspNotice, RtspVersion, RtspVersionChosen, RtspVersionPolicy, RtspVersionReason,
};

const NEXT_CHANNEL: u8 = 1;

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

pub(super) struct Version {
    policy: RtspVersionPolicy,
    remembered: VecDeque<(Server, RtspVersion)>,
    switch: Option<RtspVersionReason>,
    /// The live connection went on in 1.0 after a probe nobody answered: once it produces a
    /// sample, its server is remembered as a 1.0 server.
    confirm: bool,
    credentials: Option<Credentials>,
    redirected: bool,
}

impl Version {
    pub(super) const fn new(policy: RtspVersionPolicy) -> Self {
        Self {
            policy,
            remembered: VecDeque::new(),
            switch: None,
            confirm: false,
            credentials: None,
            redirected: false,
        }
    }

    pub(super) const fn policy(&self) -> RtspVersionPolicy {
        self.policy
    }

    pub(super) const fn is_switching(&self) -> bool {
        self.switch.is_some()
    }

    fn known(&self, server: &Server) -> Option<RtspVersion> {
        self.remembered
            .iter()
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

impl RtspSource {
    pub(super) fn is_2_0(&self) -> bool {
        self.live.as_ref().is_some_and(|live| live.conn.is_2_0())
    }

    pub(super) fn hold_credentials(&mut self, credentials: &Credentials) {
        self.version.credentials = Some(credentials.clone());
    }

    fn credentials(&self) -> Option<(Credentials, Option<String>)> {
        self.version
            .credentials
            .clone()
            .filter(|_| self.credentials_in_scope)
            .map(|creds| (creds, self.challenge.clone()))
    }

    fn chosen(&mut self, version: RtspVersion, reason: RtspVersionReason) {
        self.events
            .push_back(Event::RtspVersion(RtspVersionChosen::new(version, reason)));
    }

    pub(super) fn fatal(&mut self, kind: ErrorKind) {
        self.events.push_back(Event::Error { kind, fatal: true });
        let now = self
            .live
            .as_ref()
            .map_or(Instant::ZERO, |live| live.last_byte_at);
        self.drop_connection(false, now);
        self.standby = super::Standby::Closed;
    }

    fn remember(&mut self, version: RtspVersion) {
        let most = usize::try_from(self.max_redirects)
            .unwrap_or_default()
            .saturating_add(1);
        let server = Server::of(&self.request_url);
        self.version.remember(server, version, most);
    }

    pub(super) fn forget_server(&mut self) {
        self.version.forget(&Server::of(&self.request_url));
    }

    pub(super) fn redirect_ends_pull(&mut self) -> bool {
        let redirected = self.version.redirected;
        if redirected {
            self.fatal(ErrorKind::RtspRedirected);
        }
        redirected
    }

    fn invalid_limits(&mut self) {
        self.standby = super::Standby::Closed;
        self.events.push_back(Event::Error {
            kind: ErrorKind::RtspLimitsInvalid,
            fatal: true,
        });
    }

    pub(super) fn begin_version(&mut self, now: Instant) -> bool {
        self.version.redirected = false;
        if self.version.policy.settings().is_none() {
            return false;
        }
        if let Some(reason) = self.version.switch.take() {
            self.version.confirm = true;
            self.chosen(RtspVersion::V1, reason);
            return false;
        }
        match self.version.known(&Server::of(&self.request_url)) {
            Some(RtspVersion::V1) => {
                self.chosen(RtspVersion::V1, RtspVersionReason::Remembered);
                false
            }
            Some(RtspVersion::V2) => {
                let creds = self.credentials();
                let creds_ref = creds.as_ref().map(|(c, ch)| (c, ch.as_deref()));
                let build = self.build();
                let (server, tls) = (self.request_url.clone(), self.tls());
                let started = self.start_engine(build.start_v2(&server, tls, now, creds_ref));
                if !started {
                    self.fail_connection(now);
                    return true;
                }
                self.chosen(RtspVersion::V2, RtspVersionReason::Remembered);
                if !self.send(Req::Describe, now) {
                    self.fail_connection(now);
                }
                true
            }
            None => {
                let build = self.build();
                let (server, tls) = (self.request_url.clone(), self.tls());
                let patience = self
                    .version
                    .policy
                    .settings()
                    .map_or(self.cfg.start_timeout, |settings| {
                        settings.probe_timeout.min(self.cfg.start_timeout)
                    });
                let probed = self.start_engine(build.probe(&server, tls, patience, now));
                if !probed {
                    self.invalid_limits();
                    return true;
                }
                self.probe_sent(now);
                true
            }
        }
    }

    /// Sets the engine a [`Build`] made on the live connection; `false` when there is no
    /// live connection or the build refused it.
    fn start_engine(&mut self, built: Result<super::conn::Engine, ()>) -> bool {
        match (built, self.live.as_mut()) {
            (Ok(engine), Some(live)) => {
                live.conn.set_engine(engine);
                true
            }
            _ => false,
        }
    }

    fn probe_sent(&mut self, now: Instant) {
        let Some(live) = self.live.as_mut() else {
            return;
        };
        live.phase = Phase::Awaiting(Req::Describe);
        let conn = live.id;
        self.pump(conn, now, None);
    }

    pub(super) fn probe_deadline(&mut self, now: Instant) -> bool {
        let Some(live) = self.live.as_mut() else {
            return false;
        };
        if !live.conn.is_probing() {
            return false;
        }
        if live.conn.next_deadline().is_some_and(|due| now >= due) {
            live.conn.on_deadline(now);
            let conn = live.id;
            self.pump(conn, now, None);
        }
        true
    }

    pub(super) fn probe_closed(&mut self, now: Instant) -> bool {
        let Some(live) = self.live.as_mut() else {
            return false;
        };
        if !live.conn.is_probing() {
            return false;
        }
        let conn = live.id;
        self.pump(conn, now, None);
        true
    }

    pub(super) fn probe_no_answer(&mut self, reason: NoAnswerReason, now: Instant) {
        let reason = RtspVersionReason::NoAnswer(reason);
        if self.version.is_only() {
            self.events.push_back(Event::Error {
                kind: ErrorKind::RtspVersionUnavailable { reason },
                fatal: false,
            });
            self.drop_connection(false, now);
            self.fail_before_playing(now);
        } else {
            self.drop_connection(false, now);
            self.version.switch = Some(reason);
            self.events
                .push_back(Event::Status(Status::Reconnecting { attempt: 0 }));
            self.standby = super::Standby::Backoff(Some(now));
        }
    }

    pub(super) fn probe_answered_1(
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
        let creds = self.credentials();
        let build = self.build();
        let creds_ref = creds.as_ref().map(|(c, ch)| (c, ch.as_deref()));
        let downgraded = self.start_engine(build.downgrade(now, next_cseq, creds_ref));
        if !downgraded {
            self.invalid_limits();
            return;
        }
        if !leftover.is_empty()
            && let Some(conn) = self.conn()
        {
            if let Some(live) = self.live.as_mut() {
                live.conn.on_data(leftover, now);
            }
            self.pump(conn, now, auth);
            if self.conn().is_none() {
                return;
            }
        }
        let awaiting = self
            .live
            .as_ref()
            .is_some_and(|live| live.phase == Phase::Awaiting(Req::Describe));
        if awaiting && !self.send(Req::Describe, now) {
            self.fail_connection(now);
        }
    }

    pub(super) fn probe_answered_2(
        &mut self,
        client: Box<Client>,
        now: Instant,
        auth: Option<&mut AuthState>,
    ) {
        self.remember(RtspVersion::V2);
        let creds = self.credentials();
        let build = self.build();
        let creds_ref = creds.as_ref().map(|(c, ch)| (c, ch.as_deref()));
        let adopted = self.start_engine(build.adopt_v2(client, creds_ref));
        if !adopted {
            self.fail_connection(now);
            return;
        }
        self.chosen(RtspVersion::V2, RtspVersionReason::Answered2);
        if let Some(conn) = self.conn() {
            self.pump(conn, now, auth);
        }
        if self.conn().is_some() && !self.send(Req::Describe, now) {
            self.fail_connection(now);
        }
    }

    pub(super) fn answered_in_1_x(&mut self, now: Instant) {
        if self.version.is_only() {
            self.fatal(ErrorKind::RtspVersionUnavailable {
                reason: RtspVersionReason::Answered1,
            });
            return;
        }
        self.remember(RtspVersion::V1);
        self.drop_connection(false, now);
        self.version.switch = Some(RtspVersionReason::Answered1);
        self.events
            .push_back(Event::Status(Status::Reconnecting { attempt: 0 }));
        self.standby = super::Standby::Backoff(Some(now));
    }

    pub(super) fn confirms_v1(&self) -> bool {
        self.version.confirm
    }

    pub(super) fn confirm_v1(&mut self) {
        if self.live.as_ref().is_some_and(|live| live.confirms_v1) {
            self.remember(RtspVersion::V1);
        }
    }

    pub(super) fn on_notice(&mut self, notice: RtspNotice, now: Instant) {
        let ends_the_stream = matches!(notice, RtspNotice::EndOfStream);
        if matches!(notice, RtspNotice::Redirect { .. }) {
            self.version.redirected = true;
        }
        self.events.push_back(Event::RtspNotice(notice));
        let playing = self
            .live
            .as_ref()
            .is_some_and(|live| live.phase == Phase::Playing);
        if ends_the_stream && playing {
            self.flush_depacketiser(now);
            let ended = self.end_of();
            self.drop_connection(true, now);
            self.after_connection_end(ended, now);
        }
    }

    pub(super) fn channels_2_0(answer: &Answer) -> Option<(u8, u8)> {
        let Some(Route::Interleaved(channels)) = answer.transport().map(TransportSpec::route)
        else {
            return None;
        };
        let rtp = channels.rtp();
        let rtcp = channels.rtcp().or_else(|| rtp.checked_add(NEXT_CHANNEL))?;
        Some((rtp, rtcp))
    }

    pub(super) fn rtp_info_2_0(answer: &Answer) -> Vec<(String, u32)> {
        if let Some(info) = answer.rtp_info() {
            return info
                .streams()
                .iter()
                .filter_map(|stream| {
                    let url = stream.resolve(answer.request_uri()).ok()?;
                    let rtptime = stream.ssrcs().iter().find_map(|ssrc| ssrc.rtptime())?;
                    Some((crate::redirect::request_url(url).to_string(), rtptime))
                })
                .collect();
        }
        answer
            .rtp_info_1_0()
            .iter()
            .filter_map(|entry| {
                let url = crate::redirect::request_url(Url::parse(&entry.uri).ok()?);
                Some((url.to_string(), entry.rtptime?))
            })
            .collect()
    }
}

impl RtspSource {
    pub(super) fn begin_setups_2_0(&mut self, now: Instant) -> bool {
        let Some(live) = self.live.as_mut() else {
            return false;
        };
        let Some(answer) = live.answer.clone() else {
            return false;
        };
        if !live.describe_uris_2_0(&answer, self.limits.max_sdp_bytes, &self.request_url) {
            return false;
        }
        let missing: Vec<usize> = live
            .streams
            .iter()
            .enumerate()
            .filter_map(|(i, url)| url.is_none().then_some(i))
            .collect();
        for index in missing {
            if !self.mark_dropped(index, now) {
                return false;
            }
        }
        let first = self.next_undropped(0);
        first < self.tracks().len() && self.send(Req::Setup(first), now)
    }

    pub(super) fn on_setup_ok_2_0(&mut self, index: usize, now: Instant) -> bool {
        let Some(answer) = self.live.as_ref().and_then(|l| l.answer.clone()) else {
            return false;
        };
        let Some((rtp, rtcp)) = Self::channels_2_0(&answer) else {
            return false;
        };
        let taken = self.tracks().iter().enumerate().any(|(other, track)| {
            other != index
                && !track.dropped
                && other < index
                && [track.channel, track.rtcp_channel]
                    .iter()
                    .any(|used| *used == rtp || *used == rtcp)
        });
        if taken {
            return false;
        }
        let Some(track) = self.tracks_mut().get_mut(index) else {
            return false;
        };
        track.channel = rtp;
        track.rtcp_channel = rtcp;
        self.advance_setup(index, now)
    }

    pub(super) fn note_rtp_info_2_0(&mut self) {
        let Some(answer) = self.live.as_ref().and_then(|l| l.answer.clone()) else {
            return;
        };
        let entries = Self::rtp_info_2_0(&answer);
        let times: Vec<(broadcast_core::ids::TrackId, u32)> = entries
            .iter()
            .filter_map(|(url, rtptime)| {
                let url = Url::parse(url).ok()?;
                let track = self
                    .tracks()
                    .iter()
                    .find(|t| Url::parse(&t.setup_uri).is_ok_and(|u| u == url))?;
                Some((track.track_id, *rtptime))
            })
            .collect();
        if let Some(live) = self.live.as_mut() {
            live.aligner.note_rtp_info(&times);
        }
    }
}
