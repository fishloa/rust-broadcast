//! RTSP 2.0 (RFC 7826) for the RTSP source: which version a connection plays, under the
//! caller's [`RtspVersionPolicy`] (feature `rtsp2`).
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
use rtsp_runtime::sdp::SdpDescription;
use rtsp_runtime::v2::{Answer, Client, NoAnswerReason, Route, TransportSpec};
use url::Url;

use super::{AuthState, Phase, Req, RtspSource, effective_port};
use crate::events::{ErrorKind, Event, Status};
use crate::rtsp_version::{
    RtspNotice, RtspVersion, RtspVersionChosen, RtspVersionPolicy, RtspVersionReason,
};

const CONTROL: &str = "control";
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

pub(super) struct Version {
    policy: RtspVersionPolicy,
    /// What servers answered, the latest last. As many as one chain of redirects can visit.
    remembered: VecDeque<(Server, RtspVersion)>,
    /// The next connection goes to the same server at once and is 1.0, for this reason.
    switch: Option<RtspVersionReason>,
    /// The credentials the pull holds, for a fresh 2.0 session that is opened.
    credentials: Option<Credentials>,
    /// The server has announced that it moves the session: however the connection ends, the pull does.
    redirected: bool,
    /// The connection's engine is RTSP 2.0 (the version probe answered 2.0).
    two: bool,
}

impl Version {
    pub(super) const fn new(policy: RtspVersionPolicy, _now: Instant) -> Self {
        Self {
            policy,
            remembered: VecDeque::new(),
            switch: None,
            credentials: None,
            redirected: false,
            two: false,
        }
    }

    pub(super) const fn policy(&self) -> RtspVersionPolicy {
        self.policy
    }

    pub(super) fn forget_connection(&mut self) {
        self.two = false;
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
    /// The connection's engine runs RTSP 2.0.
    pub(super) fn is_2_0(&self) -> bool {
        self.version.two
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
        let now = self.last_byte_at;
        self.drop_connection(false, now);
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

    fn invalid_limits(&mut self) {
        self.phase = Phase::Closed;
        self.events.push_back(Event::Error {
            kind: ErrorKind::RtspLimitsInvalid,
            fatal: true,
        });
    }

    /// The connection is up: ask which version (a 2.0 probe where the policy allows 2.0), or go
    /// on with the one an earlier connection found. `true` when this took over from the 1.0
    /// request the caller would send next.
    pub(super) fn begin_version(&mut self, now: Instant) -> bool {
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
                let creds = self.credentials();
                let creds_ref = creds.as_ref().map(|(c, ch)| (c, ch.as_deref()));
                let build = self.build();
                let (server, tls) = (self.request_url.clone(), self.tls);
                let started = self
                    .live
                    .as_mut()
                    .is_some_and(|live| live.conn.start_v2(&build, &server, tls, now, creds_ref));
                if !started {
                    self.fail_connection(now);
                    return true;
                }
                self.version.two = true;
                self.chosen(RtspVersion::V2, RtspVersionReason::Remembered);
                if !self.send(Req::Describe, now) {
                    self.fail_connection(now);
                }
                true
            }
            None => {
                let _ = settings;
                let build = self.build();
                let (server, tls) = (self.request_url.clone(), self.tls);
                let patience = self.cfg.start_timeout;
                let probed = self
                    .live
                    .as_mut()
                    .is_some_and(|live| live.conn.probe(&build, &server, tls, patience, now));
                if !probed {
                    self.invalid_limits();
                    return true;
                }
                self.probe_sent(now);
                true
            }
        }
    }

    /// A probe was started on the connection: its bytes go out and the source waits for its
    /// answer under its own start timeout.
    fn probe_sent(&mut self, now: Instant) {
        self.phase = Phase::Awaiting(Req::Describe);
        if let Some(conn) = self.conn {
            self.pump(conn, now, None);
        }
    }

    /// The probe's own time (the source's start timeout) ran out: it reports `NoAnswer`.
    pub(super) fn probe_deadline(&mut self, now: Instant) -> bool {
        let Some(live) = self.live.as_ref() else {
            return false;
        };
        if !live.conn.is_probing() {
            return false;
        }
        let due = live.conn.next_deadline().is_some_and(|due| now >= due);
        if due {
            if let Some(live) = self.live.as_mut() {
                live.conn.on_deadline(now);
            }
            if let Some(conn) = self.conn {
                self.pump(conn, now, None);
            }
        }
        true
    }

    /// The host connection closed while a probe ran: the probe's own outcome is its `NoAnswer`.
    pub(super) fn probe_closed(&mut self, now: Instant) -> bool {
        let Some(live) = self.live.as_ref() else {
            return false;
        };
        if !live.conn.is_probing() {
            return false;
        }
        if let Some(conn) = self.conn {
            self.pump(conn, now, None);
        }
        true
    }

    /// The probe found no answer.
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
            self.phase = Phase::Backoff(Some(now));
        }
    }

    /// The probe was answered in RTSP 1.0.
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
        let downgraded = self
            .live
            .as_mut()
            .is_some_and(|live| live.conn.downgrade(&build, now, next_cseq, creds_ref));
        if !downgraded {
            self.invalid_limits();
            return;
        }
        self.version.two = false;
        if !leftover.is_empty()
            && let Some(conn) = self.conn
        {
            if let Some(live) = self.live.as_mut() {
                live.conn.on_data(leftover, now);
            }
            self.pump(conn, now, auth);
            if self.conn.is_none() {
                return;
            }
        }
        if self.phase == Phase::Awaiting(Req::Describe) && !self.send(Req::Describe, now) {
            self.fail_connection(now);
        }
    }

    /// The probe was answered in RTSP 2.0: try the connection as 2.0.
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
        let adopted = self
            .live
            .as_mut()
            .is_some_and(|live| live.conn.adopt_v2(&build, client, creds_ref));
        if !adopted {
            self.fail_connection(now);
            return;
        }
        self.version.two = true;
        self.chosen(RtspVersion::V2, RtspVersionReason::Answered2);
        if let Some(conn) = self.conn {
            self.pump(conn, now, auth);
        }
        if self.conn.is_some() && !self.send(Req::Describe, now) {
            self.fail_connection(now);
        }
    }

    /// The 2.0 engine answered a request in 1.0: the connection goes on as 1.0, or the pull ends
    /// when the policy is 2.0 only.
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
        self.phase = Phase::Backoff(Some(now));
    }

    /// A 2.0 server ended the connection or asked for it: act as on a 1.0 server's close or
    /// redirect.
    pub(super) fn on_notice(&mut self, notice: RtspNotice, now: Instant) {
        let ends_the_stream = matches!(notice, RtspNotice::EndOfStream);
        if matches!(notice, RtspNotice::Redirect { .. }) {
            self.version.redirected = true;
        }
        self.events.push_back(Event::RtspNotice(notice));
        if ends_the_stream && self.phase == Phase::Playing {
            self.flush_depacketiser(now);
            self.drop_connection(true, now);
            self.after_connection_end(now);
        }
    }

    /// The 2.0 answer to DESCRIBE gave the control URIs: the aggregate URI the PLAY goes to and
    /// each track's setup URI. `false` when the answer carries no readable description.
    pub(super) fn describe_uris_2_0(&mut self, answer: &Answer) -> bool {
        let Some(live) = self.live.as_mut() else {
            return false;
        };
        let Some(text) = core::str::from_utf8(answer.body()).ok() else {
            return false;
        };
        let Ok(description) = SdpDescription::parse_limited(text, self.limits.max_sdp_bytes) else {
            return false;
        };
        let aggregate = answer
            .control_uri(description.get_first_attribute_value(CONTROL).flatten())
            .unwrap_or_else(|| self.request_url.clone());
        let Some(plan) = live.plan.as_ref() else {
            return false;
        };
        let indices: Vec<usize> = plan.setups().iter().map(|s| s.media_index).collect();
        live.aggregate = aggregate;
        live.streams.clear();
        for (index, media_index) in indices.into_iter().enumerate() {
            let control = description
                .medias
                .get(media_index)
                .and_then(|media| media.get_first_attribute_value(CONTROL).flatten());
            let url = answer.control_uri(control);
            if let (Some(url), Some(track)) = (&url, live.tracks.get_mut(index)) {
                track.setup_uri = url.to_string();
            }
            live.streams.push(url);
        }
        true
    }

    /// The 2.0 interleaved channels of a SETUP answer, if it has a usable pair.
    pub(super) fn channels_2_0(answer: &Answer) -> Option<(u8, u8)> {
        let Some(Route::Interleaved(channels)) = answer.transport().map(TransportSpec::route)
        else {
            return None;
        };
        let rtp = channels.rtp();
        let rtcp = channels.rtcp().or_else(|| rtp.checked_add(NEXT_CHANNEL))?;
        Some((rtp, rtcp))
    }

    /// The `RTP-Info` of a 2.0 PLAY answer, as `(stream URL, rtptime)`.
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
    /// The 2.0 description is in: take the control URIs out of it, drop the sections that have
    /// none, and send the first SETUP on its stream URI.
    pub(super) fn begin_setups_2_0(&mut self, now: Instant) -> bool {
        let Some(live) = self.live.as_ref() else {
            return false;
        };
        let Some(answer) = live.answer.clone() else {
            return false;
        };
        if !self.describe_uris_2_0(&answer) {
            return false;
        }
        let missing: Vec<usize> = self
            .live
            .as_ref()
            .map(|l| {
                l.streams
                    .iter()
                    .enumerate()
                    .filter_map(|(i, url)| url.is_none().then_some(i))
                    .collect()
            })
            .unwrap_or_default();
        for index in missing {
            if !self.mark_dropped(index, now) {
                return false;
            }
        }
        let first = self.next_undropped(0);
        first < self.tracks().len() && self.send(Req::Setup(first), now)
    }

    /// The 2.0 SETUP answer: its interleaved channels, if no track took them yet.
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

    /// The 2.0 RTP-Info of the PLAY answer: the tracks' rtptime by their setup URI.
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
        self.aligner.note_rtp_info(&times);
    }
}
