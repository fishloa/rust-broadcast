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

/// What one engine event means to the source, in one shape for RTSP 1.0 and 2.0.
pub(super) enum Out {
    /// Bytes for the host connection.
    Send(Vec<u8>),
    /// The answer to the request that was out.
    Answer(Answer),
    /// Interleaved media.
    Media { channel: u8, data: Vec<u8> },
    /// A report the engine made about what the peer sent.
    Damage(Box<broadcast_core::damage::Damage>),
    /// The 2.0 engine could not send its keep-alive: the session may be gone on the server.
    #[cfg(feature = "rtsp2")]
    KeepAliveNotSent,
    /// The 2.0 engine's connection ended with the peer's input unreadable (or over a limit, or a
    /// refused report): the connection is lost and the next one plays on.
    #[cfg(feature = "rtsp2")]
    ConnectionLost,
    /// The 2.0 engine's connection ended in an orderly way (the peer closed, a session ended).
    #[cfg(feature = "rtsp2")]
    ConnectionOver,
    /// A 2.0 server asked for something the pull only tells the host: it does not end the
    /// connection by itself.
    #[cfg(feature = "rtsp2")]
    Notice(crate::rtsp_version::RtspNotice),
    /// The engine ended the connection. `notice` is what a 2.0 server asked (end of stream,
    /// redirect, teardown); `close` says the engine still asks the host to close the connection.
    Ended {
        #[cfg(feature = "rtsp2")]
        notice: Option<crate::rtsp_version::RtspNotice>,
        close: bool,
    },
    /// The 2.0 engine answered a request in 1.0: the request had no effect and the connection
    /// goes on as 1.0.
    #[cfg(feature = "rtsp2")]
    AnsweredInRtsp1,
    /// The 2.0 probe found no answer.
    #[cfg(feature = "rtsp2")]
    ProbeNoAnswer(rtsp_runtime::v2::NoAnswerReason),
    /// The 2.0 probe was answered in 1.0; the connection goes on as 1.0 at `next_cseq`, with
    /// `leftover` bytes to read first.
    #[cfg(feature = "rtsp2")]
    ProbeAnswered1 {
        reason: crate::rtsp_version::RtspVersionReason,
        next_cseq: u32,
        leftover: Vec<u8>,
    },
    /// The 2.0 probe was answered in 2.0; the engine runs on this connection.
    #[cfg(feature = "rtsp2")]
    ProbeAnswered2(Box<rtsp_runtime::v2::Client>),
}

/// What the engines of the source are built from: the caller's limits and, with `rtsp2`, the
/// version policy.
#[derive(Clone, Copy)]
pub(super) struct Build {
    pub(super) limits: rtsp_runtime::RtspLimits,
    #[cfg(feature = "rtsp2")]
    pub(super) policy: crate::rtsp_version::RtspVersionPolicy,
}

/// One RTSP connection and the engine that runs it.
pub(super) struct Conn {
    engine: Engine,
    /// The 1.0 engine holds credentials a 401 is answered with: its own retry replays the request.
    authed: bool,
    /// The engine gave the connection up and the host is still to close it (2.0's `Close`).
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

/// The RTSP 2.0 engine of a connection and what the source keeps of it.
#[cfg(feature = "rtsp2")]
pub(super) struct V2 {
    pub(super) client: rtsp_runtime::v2::Client,
    pub(super) session: rtsp_runtime::v2::SessionKey,
    /// The request the source waits for.
    pub(super) awaited: Option<rtsp_runtime::v2::RequestId>,
    /// The `Location` a 2.0 answer last named, for the source's redirect.
    pub(super) location: Option<Url>,
    /// The credentials the server asked for that the engine would not send.
    pub(super) withheld: Option<crate::rtsp_version::RtspWithheld>,
}

#[cfg(feature = "rtsp2")]
const SDP_TYPE: &str = "application/sdp";

impl Build {
    /// A 1.0 engine on a connection not yet started, whose first request is `CSeq: initial_cseq`.
    fn v1(&self, now: Instant, initial_cseq: u32) -> Result<rtsp_runtime::v1::Client, ()> {
        let config =
            rtsp_runtime::RtspClientConfig::new(self.limits).with_initial_cseq(initial_cseq);
        let session = rtsp_runtime::ClientSession::new(config).map_err(|_| ())?;
        let mut client = rtsp_runtime::v1::Client::from_session(
            session,
            rtsp_runtime::v1::Timings::for_profile(broadcast_core::Profile::Headend)
                .with_idle(Duration::ZERO),
            rtsp_runtime::v1::Bounds::for_profile(broadcast_core::Profile::Headend),
        );
        client.on_connected(now).map_err(|_| ())?;
        Ok(client)
    }

    /// A probe that asks `server` which RTSP version it speaks, with the 2.0 client it becomes.
    #[cfg(feature = "rtsp2")]
    fn probe(
        &self,
        server: &Url,
        tls: bool,
        patience: Duration,
        now: Instant,
    ) -> Result<rtsp_runtime::v2::Probe, ()> {
        let settings = self.policy.settings().ok_or(())?;
        let config = rtsp_runtime::v2::ClientConfig::new(server, settings.limits, settings.timings)
            .map_err(|_| ())?;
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

    /// A 2.0 engine connected at `now` without a probe: for a server that answered 2.0 before.
    #[cfg(feature = "rtsp2")]
    fn v2_direct(
        &self,
        server: &Url,
        tls: bool,
        now: Instant,
        creds: Option<(&broadcast_auth::Credentials, Option<&str>)>,
    ) -> Option<V2> {
        let settings = self.policy.settings()?;
        let config =
            rtsp_runtime::v2::ClientConfig::new(server, settings.limits, settings.timings).ok()?;
        let security = if tls {
            rtsp_runtime::v2::Security::Tls
        } else {
            rtsp_runtime::v2::Security::Plain
        };
        let mut client = rtsp_runtime::v2::Client::new(config);
        if client.on_connected(security, now).is_err() {
            return None;
        }
        let session = client.open(rtsp_runtime::v2::Startup::Sequential).ok()?;
        if let Some((creds, challenge)) = creds {
            let _ = match challenge {
                Some(challenge) => client.set_credentials_for(creds.clone(), challenge),
                None => {
                    client.set_credentials(creds.clone());
                    Ok(())
                }
            };
        }
        Some(V2 {
            client,
            session,
            awaited: None,
            location: None,
            withheld: None,
        })
    }

    /// A 2.0 engine from a probe's client: a session opened, the credentials applied.
    #[cfg(feature = "rtsp2")]
    fn v2(
        &self,
        client: Box<rtsp_runtime::v2::Client>,
        creds: Option<(&broadcast_auth::Credentials, Option<&str>)>,
    ) -> Option<V2> {
        let mut client = *client;
        let session = client.open(rtsp_runtime::v2::Startup::Sequential).ok()?;
        if let Some((creds, challenge)) = creds {
            // A challenge they cannot answer leaves them set for the next one.
            let _ = match challenge {
                Some(challenge) => client.set_credentials_for(creds.clone(), challenge),
                None => {
                    client.set_credentials(creds.clone());
                    Ok(())
                }
            };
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
    /// A connection whose engine is a fresh RTSP 1.0 engine, connected at `now`.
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

    /// The connection's engine is the version probe, still waiting for its answer.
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

    /// Gives the 1.0 engine credentials: answers `challenge` first when one was shown before, and
    /// holds them for the next challenge.
    pub(super) fn authenticate(
        &mut self,
        creds: broadcast_auth::Credentials,
        challenge: Option<&str>,
    ) {
        #[cfg(feature = "rtsp2")]
        if let Engine::V2(v2) = &mut self.engine {
            let _ = match challenge {
                Some(challenge) => v2.client.set_credentials_for(creds, challenge),
                None => {
                    v2.client.set_credentials(creds);
                    Ok(())
                }
            };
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

    /// Whether the 1.0 engine holds credentials a 401 is answered with.
    pub(super) const fn authed(&self) -> bool {
        self.authed
    }

    /// Starts RTSP 2.0 on this connection at once, without a probe (the server answered 2.0 on
    /// a connection before): a connected 2.0 client with a session opened.
    #[cfg(feature = "rtsp2")]
    pub(super) fn start_v2(
        &mut self,
        build: &Build,
        server: &Url,
        tls: bool,
        now: Instant,
        creds: Option<(&broadcast_auth::Credentials, Option<&str>)>,
    ) -> bool {
        let Some(v2) = build.v2_direct(server, tls, now, creds) else {
            return false;
        };
        self.engine = Engine::V2(v2);
        true
    }

    /// Starts asking the server which RTSP version it speaks.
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

    /// Turns the 2.0 client the probe handed over into this connection's engine.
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

    /// Replaces the engine by a 1.0 one on the same connection, whose `CSeq` starts at 1.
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

    /// The host stopped or resumed reading the connection.
    pub(super) fn set_reading(&mut self, reading: bool, now: Instant) {
        #[cfg(feature = "rtsp2")]
        if let Engine::V2(v2) = &mut self.engine {
            v2.client.set_reading(reading, now);
        }
        let _ = (reading, now);
    }

    /// When the engine's own timer (keep-alive, session timeout, answer timeout, probe deadline)
    /// falls due.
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

    /// The host's clock reached `now`: the engine's timers are due.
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

    /// The host's connection ended.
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

    /// Bytes from the server.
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

    /// Sends a DESCRIBE.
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
                if let Some(id) = sent {
                    v2.awaited = Some(id);
                    true
                } else {
                    false
                }
            }
        }
    }

    /// Sends a SETUP: in 1.0 the request with its transport, in 2.0 the offer of the interleaved
    /// channels on the track's control URI `stream` (which is `uri` there).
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
                if let Some(id) = sent {
                    v2.awaited = Some(id);
                    true
                } else {
                    false
                }
            }
        }
    }

    /// Sends a PLAY.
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
                if let Some(id) = sent {
                    v2.awaited = Some(id);
                    true
                } else {
                    false
                }
            }
        }
    }

    /// Asks the engine to end the session with a TEARDOWN: the engine queues the bytes.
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

    /// Reads what the engine produced: its bytes, then its events.
    pub(super) fn drain(&mut self, now: Instant) -> Vec<Out> {
        let mut out = Vec::new();
        match &mut self.engine {
            Engine::V1(client) => {
                while let Some(action) = broadcast_net::connection::Connection::poll(client, now) {
                    if let broadcast_net::connection::Action::Send(bytes) = action {
                        out.push(Out::Send(bytes.into_bytes()));
                    }
                }
                while let Some(event) = broadcast_net::connection::Connection::next_event(client) {
                    v1_event(client, event, &mut out);
                }
            }
            #[cfg(feature = "rtsp2")]
            Engine::Probing(probe) => {
                while let Some(action) = probe.poll(now) {
                    if let broadcast_net::connection::Action::Send(bytes) = action {
                        out.push(Out::Send(bytes.into_bytes()));
                    }
                }
                while let Some(event) = probe.next_event() {
                    if let rtsp_runtime::v2::ProbeEvent::Outcome(outcome) = event {
                        match *outcome {
                            rtsp_runtime::v2::ProbeOutcome::V2 { client, .. } => {
                                out.push(Out::ProbeAnswered2(client));
                            }
                            rtsp_runtime::v2::ProbeOutcome::V1 {
                                cause,
                                next_cseq,
                                leftover,
                                ..
                            } => out.push(Out::ProbeAnswered1 {
                                reason: crate::rtsp_version::RtspVersionReason::from_v1(cause),
                                next_cseq,
                                leftover,
                            }),
                            rtsp_runtime::v2::ProbeOutcome::NoAnswer(reason) => {
                                out.push(Out::ProbeNoAnswer(reason));
                            }
                            _ => out.push(Out::Ended {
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
                            out.push(Out::Send(bytes.into_bytes()));
                        }
                        rtsp_runtime::v2::Action::Close => {
                            self.closing = true;
                        }
                        _ => {}
                    }
                }
                while let Some(event) = v2.client.next_event() {
                    v2_event(v2, event, &mut out);
                }
            }
        }
        out
    }
}

/// An answer to the request that was out, as one shape for RTSP 1.0 and 2.0.
pub(super) struct Answer {
    pub(super) method: Method,
    pub(super) status: rtsp_runtime::StatusCode,
    pub(super) body: Vec<u8>,
    /// The `Location` of a 3xx answer.
    pub(super) location: Option<alloc::string::String>,
    /// The `Content-Base` of a 200 to DESCRIBE (1.0).
    pub(super) content_base: Option<alloc::string::String>,
    /// The `WWW-Authenticate` challenge of a 401.
    pub(super) challenge: Option<alloc::string::String>,
    /// The 2.0 401 the engine would not answer with its credentials: why.
    #[cfg(feature = "rtsp2")]
    pub(super) withheld: Option<crate::rtsp_version::RtspWithheld>,
    /// The `RTP-Info` entries of a 200 to PLAY, in the 1.0 form (2.0 reads its own).
    pub(super) rtp_info: Vec<rtsp_runtime::RtpInfoEntry>,
    /// The transport a 1.0 200 to SETUP picked.
    pub(super) transport: Option<rtsp_runtime::Transport>,
    /// The 2.0 answer, for its control URIs, RTP-Info and transport.
    #[cfg(feature = "rtsp2")]
    pub(super) v2: Option<Box<rtsp_runtime::v2::Answer>>,
}

/// What one event of the 1.0 engine means to the source.
fn v1_event(
    client: &mut rtsp_runtime::v1::Client,
    event: rtsp_runtime::v1::ClientEvent,
    out: &mut Vec<Out>,
) {
    match event {
        ClientEvent::Response {
            method,
            status,
            body,
            ..
        } => out.push(Out::Answer(Answer {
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
        ClientEvent::Media { channel, data } => out.push(Out::Media {
            channel,
            data: data.to_vec(),
        }),
        ClientEvent::Damage(damage) => out.push(Out::Damage(damage)),
        ClientEvent::KeepAliveRefused { .. } | ClientEvent::ServerRequest { .. } => {}
        ClientEvent::Disconnected(reason) => out.push(Out::Ended {
            #[cfg(feature = "rtsp2")]
            notice: None,
            close: !matches!(reason, rtsp_runtime::v1::Disconnect::Closed),
        }),
        _ => {}
    }
}

/// What one event of the 2.0 engine means to the source.
#[cfg(feature = "rtsp2")]
fn v2_event(v2: &mut V2, event: rtsp_runtime::v2::Event, out: &mut Vec<Out>) {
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
            out.push(Out::Answer(Answer {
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
        Event::Media { frame, .. } => out.push(Out::Media {
            channel: frame.channel,
            data: frame.payload.to_vec(),
        }),
        Event::Damage(damage) => out.push(Out::Damage(damage)),
        Event::AnsweredInRtsp1 { .. } => out.push(Out::AnsweredInRtsp1),
        Event::Notified { notification, .. } => {
            let notice = match notification.reason() {
                NotifyReason::EndOfStream => crate::rtsp_version::RtspNotice::EndOfStream,
                NotifyReason::MediaPropertiesUpdate => {
                    crate::rtsp_version::RtspNotice::MediaPropertiesChanged
                }
                NotifyReason::ScaleChange => crate::rtsp_version::RtspNotice::ScaleChanged,
                _ => return,
            };
            out.push(Out::Notice(notice));
        }
        Event::Redirected { redirect, .. } => {
            let after = match redirect.due() {
                RedirectDue::At(due) => Some(due.saturating_duration_since(Instant::ZERO)),
                _ => None,
            };
            let location = redirect
                .location()
                .map(|location| crate::redirect::request_url(location.url().clone()));
            out.push(Out::Notice(crate::rtsp_version::RtspNotice::Redirect {
                location,
                after,
            }));
        }
        Event::TornDownByServer { .. } => {
            out.push(Out::Notice(crate::rtsp_version::RtspNotice::TornDown));
        }
        Event::SessionEnded { .. } => out.push(Out::ConnectionOver),
        Event::KeepAliveNotSent { .. } => out.push(Out::KeepAliveNotSent),
        Event::Disconnected(
            Disconnect::Unreadable(_) | Disconnect::Damage(_) | Disconnect::Limit(_),
        ) => out.push(Out::ConnectionLost),
        Event::Disconnected(_) => out.push(Out::ConnectionOver),
        _ => {}
    }
}
