//! What one RTSP connection holds: the engine it plays on, RTSP 1.0 or (behind the `rtsp2`
//! feature) RTSP 2.0 with the version probe that chooses it. Keep-alive, the 401 retry, CSeq
//! matching, the session timeout and framing come from the engines; the source's own policy
//! (tracks, depacketiser, aligner, stall timers, redirects, backoff, the version a server was
//! found to speak) belongs to [`super::RtspSource`]. A new connection is a new [`Conn`].
//!
//! An engine's inputs (`on_data`, `on_deadline`, `on_closed`) return no output: what they produce
//! is read back through [`Conn::drain`], which polls the engine for its bytes and takes its
//! events, as the contract (`docs/ENGINES.md`) says.

use alloc::boxed::Box;
use alloc::vec::Vec;

use broadcast_core::stage::Instant;
use core::time::Duration;
use rtsp_runtime::Method;
use rtsp_runtime::v1::ClientEvent;
use url::Url;

pub(super) enum Out {
    Send(Vec<u8>),
    Answer(Answer),
    Media {
        channel: u8,
        data: Vec<u8>,
    },
    Damage(Box<broadcast_core::damage::Damage>),
    #[cfg(feature = "rtsp2")]
    KeepAliveNotSent,
    #[cfg(feature = "rtsp2")]
    ConnectionLost,
    #[cfg(feature = "rtsp2")]
    ConnectionOver,
    #[cfg(feature = "rtsp2")]
    Notice(crate::rtsp_version::RtspNotice),
    Ended {
        #[cfg(feature = "rtsp2")]
        notice: Option<crate::rtsp_version::RtspNotice>,
        close: bool,
    },
    #[cfg(feature = "rtsp2")]
    AnsweredInRtsp1,
    #[cfg(feature = "rtsp2")]
    ProbeNoAnswer(rtsp_runtime::v2::NoAnswerReason),
    #[cfg(feature = "rtsp2")]
    ProbeAnswered1 {
        reason: crate::rtsp_version::RtspVersionReason,
        next_cseq: u32,
        leftover: Vec<u8>,
    },
    #[cfg(feature = "rtsp2")]
    ProbeAnswered2(Box<rtsp_runtime::v2::Client>),
}

#[derive(Clone, Copy)]
pub(super) struct Build {
    pub(super) limits: rtsp_runtime::RtspLimits,
    pub(super) profile: broadcast_core::Profile,
    #[cfg(feature = "rtsp2")]
    pub(super) policy: crate::rtsp_version::RtspVersionPolicy,
}

pub(super) struct Conn {
    engine: Engine,
    authed: bool,
    #[cfg(feature = "rtsp2")]
    pub(super) closing: bool,
}

enum Engine {
    V1(rtsp_runtime::v1::Client),
    #[cfg(feature = "rtsp2")]
    Probing(Box<rtsp_runtime::v2::Probe>),
    #[cfg(feature = "rtsp2")]
    V2(V2),
}

#[cfg(feature = "rtsp2")]
impl V2 {
    fn awaited(&mut self, id: Option<rtsp_runtime::v2::RequestId>) -> bool {
        self.awaited = id;
        id.is_some()
    }
}

#[cfg(feature = "rtsp2")]
pub(super) struct V2 {
    pub(super) client: rtsp_runtime::v2::Client,
    pub(super) session: rtsp_runtime::v2::SessionKey,
    pub(super) awaited: Option<rtsp_runtime::v2::RequestId>,
    pub(super) location: Option<Url>,
    pub(super) withheld: Option<crate::rtsp_version::RtspWithheld>,
}

#[cfg(feature = "rtsp2")]
#[cfg(feature = "rtsp2")]
const SDP_TYPE: &str = "application/sdp";

/// Outs handed to the source per turn: a read of many interleaved frames is processed in
/// batches this size so its events are never all held at once.
pub(super) const DRAIN_BATCH: usize = 64;

#[cfg(feature = "rtsp2")]
fn apply_v2_credentials(
    client: &mut rtsp_runtime::v2::Client,
    creds: broadcast_auth::Credentials,
    challenge: Option<&str>,
) {
    let _ = match challenge {
        Some(challenge) => client.set_credentials_for(creds, challenge),
        None => {
            client.set_credentials(creds);
            Ok(())
        }
    };
}

impl Build {
    fn v1(&self, now: Instant, initial_cseq: u32) -> Result<rtsp_runtime::v1::Client, ()> {
        let config =
            rtsp_runtime::RtspClientConfig::new(self.limits).with_initial_cseq(initial_cseq);
        let session = rtsp_runtime::ClientSession::new(config).map_err(|_| ())?;
        let mut client = rtsp_runtime::v1::Client::from_session(
            session,
            rtsp_runtime::v1::Timings::for_profile(self.profile).with_idle(Duration::ZERO),
            rtsp_runtime::v1::Bounds::for_profile(self.profile),
        );
        client.on_connected(now).map_err(|_| ())?;
        Ok(client)
    }

    #[cfg(feature = "rtsp2")]
    fn probe(
        &self,
        server: &Url,
        tls: bool,
        patience: Duration,
        now: Instant,
    ) -> Result<rtsp_runtime::v2::Probe, ()> {
        let settings = self.policy.settings().ok_or(())?;
        let config = self.v2_config(server).ok_or(())?;
        let security = if tls {
            rtsp_runtime::v2::Security::Tls
        } else {
            rtsp_runtime::v2::Security::Plain
        };
        let probe = rtsp_runtime::v2::ProbeConfig::new(
            config,
            server.clone(),
            security,
            settings.limits.transport,
        );
        rtsp_runtime::v2::Probe::new(probe, patience, now).map_err(|_| ())
    }

    #[cfg(feature = "rtsp2")]
    fn v2_config(&self, server: &Url) -> Option<rtsp_runtime::v2::ClientConfig> {
        let settings = self.policy.settings()?;
        rtsp_runtime::v2::ClientConfig::new(server, settings.limits, settings.timings).ok()
    }

    #[cfg(feature = "rtsp2")]
    fn v2(
        &self,
        client: Box<rtsp_runtime::v2::Client>,
        creds: Option<(&broadcast_auth::Credentials, Option<&str>)>,
    ) -> Option<V2> {
        let mut client = *client;
        let session = client.open(rtsp_runtime::v2::Startup::Sequential).ok()?;
        if let Some((creds, challenge)) = creds {
            apply_v2_credentials(&mut client, creds.clone(), challenge);
        }
        Some(V2 {
            client,
            session,
            awaited: None,
            location: None,
            withheld: None,
        })
    }
}

impl Conn {
    pub(super) fn v1(build: &Build, now: Instant) -> Result<Self, ()> {
        Ok(Self {
            engine: Engine::V1(build.v1(now, rtsp_runtime::FIRST_CSEQ)?),
            authed: false,
            #[cfg(feature = "rtsp2")]
            closing: false,
        })
    }

    #[cfg(feature = "rtsp2")]
    pub(super) const fn is_2_0(&self) -> bool {
        #[cfg(feature = "rtsp2")]
        if matches!(self.engine, Engine::V2(_)) {
            return true;
        }
        false
    }

    #[cfg(feature = "rtsp2")]
    pub(super) const fn is_probing(&self) -> bool {
        matches!(self.engine, Engine::Probing(_))
    }

    pub(super) fn v1_mut(&mut self) -> Option<&mut rtsp_runtime::v1::Client> {
        match &mut self.engine {
            Engine::V1(client) => Some(client),
            #[cfg(feature = "rtsp2")]
            _ => None,
        }
    }

    pub(super) fn authenticate(
        &mut self,
        creds: broadcast_auth::Credentials,
        challenge: Option<&str>,
    ) {
        #[cfg(feature = "rtsp2")]
        if let Engine::V2(v2) = &mut self.engine {
            apply_v2_credentials(&mut v2.client, creds, challenge);
            return;
        }
        #[cfg(not(feature = "rtsp2"))]
        let Engine::V1(client) = &mut self.engine;
        #[cfg(feature = "rtsp2")]
        let Engine::V1(client) = &mut self.engine else {
            return;
        };
        self.authed = true;
        if let Some(challenge) = challenge
            && client
                .session_mut()
                .authenticate_with(creds.clone(), Some(challenge))
                .is_ok()
        {
            return;
        }
        client.set_credentials(creds);
    }

    pub(super) const fn authed(&self) -> bool {
        self.authed
    }

    #[cfg(feature = "rtsp2")]
    pub(super) fn start_v2(
        &mut self,
        build: &Build,
        server: &Url,
        tls: bool,
        now: Instant,
        creds: Option<(&broadcast_auth::Credentials, Option<&str>)>,
    ) -> bool {
        let Some(config) = build.v2_config(server) else {
            return false;
        };
        let security = if tls {
            rtsp_runtime::v2::Security::Tls
        } else {
            rtsp_runtime::v2::Security::Plain
        };
        let mut client = rtsp_runtime::v2::Client::new(config);
        if client.on_connected(security, now).is_err() {
            return false;
        }
        let Some(v2) = build.v2(Box::new(client), creds) else {
            return false;
        };
        self.engine = Engine::V2(v2);
        true
    }

    #[cfg(feature = "rtsp2")]
    pub(super) fn probe(
        &mut self,
        build: &Build,
        server: &Url,
        tls: bool,
        patience: Duration,
        now: Instant,
    ) -> bool {
        let Ok(probe) = build.probe(server, tls, patience, now) else {
            return false;
        };
        self.engine = Engine::Probing(Box::new(probe));
        true
    }

    #[cfg(feature = "rtsp2")]
    pub(super) fn adopt_v2(
        &mut self,
        build: &Build,
        client: Box<rtsp_runtime::v2::Client>,
        creds: Option<(&broadcast_auth::Credentials, Option<&str>)>,
    ) -> bool {
        let Some(v2) = build.v2(client, creds) else {
            return false;
        };
        self.engine = Engine::V2(v2);
        true
    }

    #[cfg(feature = "rtsp2")]
    pub(super) fn downgrade(
        &mut self,
        build: &Build,
        now: Instant,
        initial_cseq: u32,
        creds: Option<(&broadcast_auth::Credentials, Option<&str>)>,
    ) -> bool {
        let Ok(mut client) = build.v1(now, initial_cseq) else {
            return false;
        };
        if let Some((creds, challenge)) = creds {
            if let Some(challenge) = challenge
                && client
                    .session_mut()
                    .authenticate_with(creds.clone(), Some(challenge))
                    .is_ok()
            {
            } else {
                client.set_credentials(creds.clone());
            }
        }
        self.engine = Engine::V1(client);
        self.authed = creds.is_some();
        true
    }

    pub(super) fn set_reading(&mut self, reading: bool, now: Instant) {
        #[cfg(feature = "rtsp2")]
        if let Engine::V2(v2) = &mut self.engine {
            v2.client.set_reading(reading, now);
        }
        let _ = (reading, now);
    }

    pub(super) fn next_deadline(&self) -> Option<Instant> {
        match &self.engine {
            Engine::V1(client) => broadcast_net::connection::Connection::next_deadline(client),
            #[cfg(feature = "rtsp2")]
            Engine::Probing(probe) => {
                broadcast_net::connection::Connection::next_deadline(probe.as_ref())
            }
            #[cfg(feature = "rtsp2")]
            Engine::V2(v2) => v2.client.next_deadline(),
        }
    }

    pub(super) fn on_deadline(&mut self, now: Instant) {
        match &mut self.engine {
            Engine::V1(client) => broadcast_net::connection::Connection::on_deadline(client, now),
            #[cfg(feature = "rtsp2")]
            Engine::Probing(probe) => {
                broadcast_net::connection::Connection::on_deadline(probe.as_mut(), now)
            }
            #[cfg(feature = "rtsp2")]
            Engine::V2(v2) => v2.client.on_deadline(now),
        }
    }

    pub(super) fn on_closed(&mut self, now: Instant) {
        match &mut self.engine {
            Engine::V1(client) => broadcast_net::connection::Connection::on_closed(client, now),
            #[cfg(feature = "rtsp2")]
            Engine::Probing(probe) => {
                broadcast_net::connection::Connection::on_closed(probe.as_mut(), now)
            }
            #[cfg(feature = "rtsp2")]
            Engine::V2(v2) => v2.client.on_closed(now),
        }
    }

    pub(super) fn on_data(&mut self, bytes: &[u8], now: Instant) {
        match &mut self.engine {
            Engine::V1(client) => {
                broadcast_net::connection::Connection::on_data(client, bytes, now);
            }
            #[cfg(feature = "rtsp2")]
            Engine::Probing(probe) => {
                let _ = probe.on_data(bytes, now);
            }
            #[cfg(feature = "rtsp2")]
            Engine::V2(v2) => {
                let _ = v2.client.on_data(bytes, now);
            }
        }
    }

    pub(super) fn send_describe(&mut self, uri: &str, now: Instant) -> bool {
        match &mut self.engine {
            Engine::V1(client) => client.describe(uri, now).is_ok(),
            #[cfg(feature = "rtsp2")]
            Engine::Probing(_) => false,
            #[cfg(feature = "rtsp2")]
            Engine::V2(v2) => {
                let Ok(uri) = Url::parse(uri) else {
                    return false;
                };
                let sent = rtsp_runtime::v2::DescribeRequest::new()
                    .with_accept(SDP_TYPE)
                    .ok()
                    .and_then(|request| v2.client.describe(&uri, request, now).ok());
                v2.awaited(sent)
            }
        }
    }

    pub(super) fn send_setup(
        &mut self,
        uri: &str,
        transport: &rtsp_runtime::Transport,
        channels: (u8, u8),
        now: Instant,
    ) -> bool {
        let _ = channels;
        match &mut self.engine {
            Engine::V1(client) => {
                let _ = client.session_mut().take_negotiated_transport();
                client.setup(uri, transport, now).is_ok()
            }
            #[cfg(feature = "rtsp2")]
            Engine::Probing(_) => false,
            #[cfg(feature = "rtsp2")]
            Engine::V2(v2) => {
                let Ok(uri) = Url::parse(uri) else {
                    return false;
                };
                let offer = rtsp_runtime::v2::InterleavedChannels::new(channels.0, channels.1)
                    .ok()
                    .map(|c| {
                        rtsp_runtime::v2::TransportSpec::interleaved(
                            rtsp_runtime::v2::RtpProfile::Avp,
                            c,
                        )
                    })
                    .and_then(|spec| rtsp_runtime::v2::TransportOffer::new([spec]).ok());
                let ranges =
                    rtsp_runtime::v2::AcceptRanges::new([rtsp_runtime::v2::RangeFormat::Npt]).ok();
                let sent = match (offer, ranges) {
                    (Some(offer), Some(ranges)) => v2
                        .client
                        .setup(
                            v2.session,
                            &uri,
                            rtsp_runtime::v2::SetupRequest::new(offer, ranges),
                            now,
                        )
                        .ok(),
                    _ => None,
                };
                v2.awaited(sent)
            }
        }
    }

    pub(super) fn send_play(&mut self, uri: &str, aggregate: &Url, now: Instant) -> bool {
        let _ = aggregate;
        match &mut self.engine {
            Engine::V1(client) => client.play(uri, now).is_ok(),
            #[cfg(feature = "rtsp2")]
            Engine::Probing(_) => false,
            #[cfg(feature = "rtsp2")]
            Engine::V2(v2) => {
                let Ok(uri) = Url::parse(uri) else {
                    return false;
                };
                let sent = v2
                    .client
                    .play(v2.session, &uri, rtsp_runtime::v2::PlayRequest::new(), now)
                    .ok();
                v2.awaited(sent)
            }
        }
    }

    pub(super) fn teardown(&mut self, uri: &str, aggregate: &Url, now: Instant) -> bool {
        let _ = aggregate;
        match &mut self.engine {
            Engine::V1(client) => client.teardown(uri, now).is_ok(),
            #[cfg(feature = "rtsp2")]
            Engine::Probing(_) => false,
            #[cfg(feature = "rtsp2")]
            Engine::V2(v2) => {
                let streams = v2.client.streams(v2.session);
                v2.client
                    .teardown(v2.session, aggregate, now)
                    .or_else(|first| {
                        streams.first().map_or(Err(first), |stream| {
                            v2.client.teardown(v2.session, stream, now)
                        })
                    })
                    .is_ok()
            }
        }
    }

    /// Reads up to `max` things the engine produced into `out`; `false` when the engine had no
    /// more. A flood of frames is handed over a batch at a time, never all held at once.
    pub(super) fn drain_batch(&mut self, now: Instant, out: &mut Vec<Out>, max: usize) -> bool {
        let mut emit = |item: Out| out.push(item);
        match &mut self.engine {
            Engine::V1(client) => {
                while let Some(action) = broadcast_net::connection::Connection::poll(client, now) {
                    if let broadcast_net::connection::Action::Send(bytes) = action {
                        emit(Out::Send(bytes.into_bytes()));
                    }
                }
                let mut taken = 0usize;
                while taken < max
                    && let Some(event) = broadcast_net::connection::Connection::next_event(client)
                {
                    taken += 1;
                    v1_event(client, event, &mut emit);
                }
            }
            #[cfg(feature = "rtsp2")]
            Engine::Probing(probe) => {
                while let Some(action) = probe.poll(now) {
                    if let broadcast_net::connection::Action::Send(bytes) = action {
                        emit(Out::Send(bytes.into_bytes()));
                    }
                }
                let mut taken = 0usize;
                while taken < max
                    && let Some(event) = probe.next_event()
                {
                    taken += 1;
                    if let rtsp_runtime::v2::ProbeEvent::Outcome(outcome) = event {
                        match *outcome {
                            rtsp_runtime::v2::ProbeOutcome::V2 { client, .. } => {
                                emit(Out::ProbeAnswered2(client));
                            }
                            rtsp_runtime::v2::ProbeOutcome::V1 {
                                cause,
                                next_cseq,
                                leftover,
                                ..
                            } => emit(Out::ProbeAnswered1 {
                                reason: crate::rtsp_version::RtspVersionReason::from_v1(cause),
                                next_cseq,
                                leftover,
                            }),
                            rtsp_runtime::v2::ProbeOutcome::NoAnswer(reason) => {
                                emit(Out::ProbeNoAnswer(reason));
                            }
                            _ => emit(Out::Ended {
                                #[cfg(feature = "rtsp2")]
                                notice: None,
                                close: true,
                            }),
                        }
                    }
                }
            }
            #[cfg(feature = "rtsp2")]
            Engine::V2(v2) => {
                while let Some(action) = v2.client.poll(now) {
                    match action {
                        rtsp_runtime::v2::Action::Send(bytes) => {
                            emit(Out::Send(bytes.into_bytes()));
                        }
                        rtsp_runtime::v2::Action::Close => {
                            self.closing = true;
                        }
                        _ => {}
                    }
                }
                let mut taken = 0usize;
                while taken < max
                    && let Some(event) = v2.client.next_event()
                {
                    taken += 1;
                    v2_event(v2, event, &mut emit);
                }
            }
        }
        !out.is_empty()
    }
}

impl Conn {
    /// Hands everything the engine produced to `sink`, a batch at a time.
    pub(super) fn drain(&mut self, now: Instant, sink: &mut dyn FnMut(Out)) {
        let mut batch: Vec<Out> = Vec::new();
        loop {
            batch.clear();
            let more = self.drain_batch(now, &mut batch, DRAIN_BATCH);
            for out in batch.drain(..) {
                sink(out);
            }
            if !more {
                return;
            }
        }
    }
}

pub(super) struct Answer {
    pub(super) method: Method,
    pub(super) status: rtsp_runtime::StatusCode,
    pub(super) body: Vec<u8>,
    pub(super) location: Option<alloc::string::String>,
    pub(super) content_base: Option<alloc::string::String>,
    pub(super) challenge: Option<alloc::string::String>,
    #[cfg(feature = "rtsp2")]
    pub(super) withheld: Option<crate::rtsp_version::RtspWithheld>,
    pub(super) rtp_info: Vec<rtsp_runtime::RtpInfoEntry>,
    pub(super) transport: Option<rtsp_runtime::Transport>,
    #[cfg(feature = "rtsp2")]
    pub(super) v2: Option<Box<rtsp_runtime::v2::Answer>>,
}

fn v1_event(
    client: &mut rtsp_runtime::v1::Client,
    event: rtsp_runtime::v1::ClientEvent,
    out: &mut dyn FnMut(Out),
) {
    match event {
        ClientEvent::Response {
            method,
            status,
            body,
            ..
        } => out(Out::Answer(Answer {
            method,
            status,
            body,
            location: client
                .session()
                .redirect_location()
                .map(alloc::string::ToString::to_string),
            content_base: client
                .session()
                .content_base()
                .map(alloc::string::ToString::to_string),
            challenge: client
                .session()
                .last_challenge()
                .map(alloc::string::ToString::to_string),
            #[cfg(feature = "rtsp2")]
            withheld: None,
            rtp_info: client.session_mut().take_rtp_info(),
            transport: client.session_mut().take_negotiated_transport(),
            #[cfg(feature = "rtsp2")]
            v2: None,
        })),
        ClientEvent::Media { channel, data } => out(Out::Media {
            channel,
            data: data.to_vec(),
        }),
        ClientEvent::Damage(damage) => out(Out::Damage(damage)),
        ClientEvent::KeepAliveRefused { .. } | ClientEvent::ServerRequest { .. } => {}
        ClientEvent::Disconnected(reason) => out(Out::Ended {
            #[cfg(feature = "rtsp2")]
            notice: None,
            close: !matches!(reason, rtsp_runtime::v1::Disconnect::Closed),
        }),
        _ => {}
    }
}

#[cfg(feature = "rtsp2")]
fn v2_event(v2: &mut V2, event: rtsp_runtime::v2::Event, out: &mut dyn FnMut(Out)) {
    use rtsp_runtime::v2::{Disconnect, Event, NotifyReason, RedirectDue, Withheld};
    match event {
        Event::Response {
            request,
            method,
            answer,
            ..
        } => {
            if v2.awaited != Some(request) {
                return;
            }
            v2.awaited = None;
            let status = answer.status();
            let body = answer.body().to_vec();
            let location = answer.location().map(|location| location.url().to_string());
            let challenge = answer
                .www_authenticate()
                .map(alloc::string::ToString::to_string);
            let rtp_info: Vec<rtsp_runtime::RtpInfoEntry> = match answer.rtp_info() {
                Some(_) => Vec::new(),
                None => answer.rtp_info_1_0().to_vec(),
            };
            if let Some(url) = location.as_deref().and_then(|l| Url::parse(l).ok()) {
                v2.location = Some(url);
            }
            let withheld = if status == rtsp_runtime::StatusCode::Unauthorized {
                v2.withheld.take()
            } else {
                None
            };
            out(Out::Answer(Answer {
                method: method.clone(),
                status,
                body,
                location,
                content_base: answer.control_uri(None).map(|url| url.to_string()),
                challenge,
                withheld,
                rtp_info,
                transport: None,
                v2: Some(answer),
            }));
        }
        Event::CredentialsWithheld { reason, .. } => {
            v2.withheld = Some(match reason {
                Withheld::InsecureConnection => {
                    crate::rtsp_version::RtspWithheld::InsecureConnection
                }
                _ => crate::rtsp_version::RtspWithheld::UnusableChallenge,
            });
        }
        Event::Media { frame, .. } => out(Out::Media {
            channel: frame.channel,
            data: frame.payload.to_vec(),
        }),
        Event::Damage(damage) => out(Out::Damage(damage)),
        Event::AnsweredInRtsp1 { .. } => out(Out::AnsweredInRtsp1),
        Event::Notified { notification, .. } => {
            let notice = match notification.reason() {
                NotifyReason::EndOfStream => crate::rtsp_version::RtspNotice::EndOfStream,
                NotifyReason::MediaPropertiesUpdate => {
                    crate::rtsp_version::RtspNotice::MediaPropertiesChanged
                }
                NotifyReason::ScaleChange => crate::rtsp_version::RtspNotice::ScaleChanged,
                _ => return,
            };
            out(Out::Notice(notice));
        }
        Event::Redirected { redirect, .. } => {
            let after = match redirect.due() {
                RedirectDue::At(due) => Some(due.saturating_duration_since(Instant::ZERO)),
                _ => None,
            };
            let location = redirect
                .location()
                .map(|location| crate::redirect::request_url(location.url().clone()));
            out(Out::Notice(crate::rtsp_version::RtspNotice::Redirect {
                location,
                after,
            }));
        }
        Event::TornDownByServer { .. } => {
            out(Out::Notice(crate::rtsp_version::RtspNotice::TornDown));
        }
        Event::SessionEnded { .. } => out(Out::ConnectionOver),
        Event::KeepAliveNotSent { .. } => out(Out::KeepAliveNotSent),
        Event::Disconnected(
            Disconnect::Unreadable(_) | Disconnect::Damage(_) | Disconnect::Limit(_),
        ) => out(Out::ConnectionLost),
        Event::Disconnected(_) => out(Out::ConnectionOver),
        _ => {}
    }
}
