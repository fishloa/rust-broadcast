//! What one RTSP connection holds: the engine it plays on, RTSP 1.0, RTSP 2.0, or the version
//! probe that chooses between them ([`v1`], [`v2`], [`probe`], each on the `Connection` contract
//! of `broadcast_net::connection`). Keep-alive, the 401 retry, CSeq matching, the session
//! timeout and framing come from the engines; the source's own policy (tracks, depacketiser,
//! aligner, stall timers, redirects, backoff, the version a server was found to speak) belongs
//! to [`super::RtspSource`]. A new connection is a new [`Conn`].
//!
//! An engine's inputs (`on_data`, `on_deadline`, `on_closed`) return no output: what they produce
//! is read back through [`Connection::poll`] and [`Connection::next_event`], as the contract
//! (`docs/ENGINES.md`) says, one engine-agnostic [`drain`] loop for all three.

use alloc::boxed::Box;
use alloc::vec::Vec;

use broadcast_core::stage::Instant;
use broadcast_net::connection::{Action, Connection};
use core::time::Duration;
use rtsp_runtime::Method;
use url::Url;

pub(super) mod probe;
pub(super) mod v1;
pub(super) mod v2;

use v2::State as V2State;

/// What one engine event means to the source, in one shape for RTSP 1.0 and 2.0.
pub(super) enum Out {
    /// Bytes for the host connection.
    Send(Vec<u8>),
    /// The answer to the request that was out.
    Answer(Box<Answer>),
    /// Interleaved media.
    Media(rtsp_runtime::InterleavedFrame),
    /// A report the engine made about what the peer sent.
    Damage(Box<broadcast_core::damage::Damage>),
    /// The 2.0 engine could not send its keep-alive: the session may be gone on the server.
    KeepAliveNotSent,
    /// A 2.0 server asked for something the pull only tells the host: it does not end the
    /// connection by itself.
    Notice(crate::rtsp_version::RtspNotice),
    /// The 2.0 engine ended its connection on its own (the peer closed, a session ended): a
    /// connection waiting for credentials stays waiting; any other is lost.
    ConnectionOver,
    /// The engine ended the connection. `notice` is what a 2.0 server asked (end of stream,
    /// redirect, teardown); `close` says the engine still asks the host to close the connection.
    Ended {
        notice: Option<crate::rtsp_version::RtspNotice>,
        close: bool,
    },
    /// The 2.0 engine answered a request in 1.0: the connection goes on as 1.0.
    AnsweredInRtsp1,
    /// The 1.0 engine sent a request again, with credentials, after a `401`: a second stale
    /// challenge is not answered again.
    AuthRetry,
    /// The 2.0 probe found no answer.
    ProbeNoAnswer(rtsp_runtime::v2::NoAnswerReason),
    /// The 2.0 probe was answered in 1.0; the connection goes on as 1.0 at `next_cseq`, with
    /// `leftover` bytes to read first.
    ProbeAnswered1 {
        reason: crate::rtsp_version::RtspVersionReason,
        next_cseq: u32,
        leftover: Vec<u8>,
    },
    /// The 2.0 probe was answered in 2.0; the engine runs on this connection.
    ProbeAnswered2(Box<rtsp_runtime::v2::Client>),
}

/// What the engines of the source are built from: the caller's limits, profile and version policy.
#[derive(Clone, Copy)]
pub(super) struct Build {
    pub(super) limits: rtsp_runtime::RtspLimits,
    pub(super) profile: broadcast_core::Profile,
    pub(super) policy: crate::rtsp_version::RtspVersionPolicy,
}

pub(super) struct Conn {
    engine: Engine,
}

/// The engine one connection runs on, with what the source keeps beside the 2.0 client.
pub(super) enum Engine {
    V1(rtsp_runtime::v1::Client),
    Probing(Box<rtsp_runtime::v2::Probe>),
    V2(rtsp_runtime::v2::Client, V2State),
}

/// Outs handed to the source per turn: a read of many interleaved frames is processed in
/// batches this size so its events are never all held at once.
pub(super) const DRAIN_BATCH: usize = 64;
pub(super) const SDP_TYPE: &str = "application/sdp";

/// Reads up to `max` events of `engine` into `out`, after its bytes, with the source state that
/// reads them. `false` when the engine had nothing more. One loop for every engine that is on
/// the `Connection` contract.
fn drain<E, S>(
    engine: &mut E,
    state: &mut S,
    now: Instant,
    out: &mut Vec<Out>,
    max: usize,
    mut take: impl FnMut(&mut S, E::Event, &mut Vec<Out>),
) -> bool
where
    E: Connection,
    E::Bytes: AsRef<[u8]>,
{
    while let Some(action) = engine.poll(now) {
        if let Action::Send(bytes) = action {
            out.push(Out::Send(bytes.as_ref().to_vec()));
        }
    }
    let mut taken = 0usize;
    while taken < max {
        let Some(event) = engine.next_event() else {
            break;
        };
        taken += 1;
        take(state, event, out);
    }
    taken > 0
}

impl Build {
    fn v1_engine(self, now: Instant, initial_cseq: u32) -> Result<Engine, ()> {
        let config =
            rtsp_runtime::RtspClientConfig::new(self.limits).with_initial_cseq(initial_cseq);
        let session = rtsp_runtime::ClientSession::new(config).map_err(|_| ())?;
        let mut client = rtsp_runtime::v1::Client::from_session(
            session,
            rtsp_runtime::v1::Timings::for_profile(self.profile).with_idle(Duration::ZERO),
            rtsp_runtime::v1::Bounds::for_profile(self.profile),
        );
        client.on_connected(now).map_err(|_| ())?;
        Ok(Engine::V1(client))
    }

    /// A 1.0 engine on the same connection, whose `CSeq` starts at `initial_cseq`, with the
    /// credentials given when there are any.
    pub(super) fn downgrade(
        self,
        now: Instant,
        initial_cseq: u32,
        creds: Option<(&broadcast_auth::Credentials, Option<&str>)>,
    ) -> Result<Engine, ()> {
        let mut client = match self.v1_engine(now, initial_cseq)? {
            Engine::V1(client) => client,
            _ => return Err(()),
        };
        if let Some((creds, challenge)) = creds {
            v1::authenticate(&mut client, creds.clone(), challenge);
        }
        Ok(Engine::V1(client))
    }

    /// A 2.0 engine for a connection the server answered 2.0 on before: connected at `now`.
    pub(super) fn start_v2(
        self,
        server: &Url,
        tls: bool,
        now: Instant,
        creds: Option<(&broadcast_auth::Credentials, Option<&str>)>,
    ) -> Result<Engine, ()> {
        let config = self.v2_config(server).ok_or(())?;
        let mut client = rtsp_runtime::v2::Client::new(config);
        client
            .on_connected(Build::security(tls), now)
            .map_err(|_| ())?;
        self.adopt_v2(Box::new(client), creds)
    }

    /// Takes the 2.0 client the probe handed over as the engine.
    pub(super) fn adopt_v2(
        self,
        client: Box<rtsp_runtime::v2::Client>,
        creds: Option<(&broadcast_auth::Credentials, Option<&str>)>,
    ) -> Result<Engine, ()> {
        let (client, state) = self.v2(*client, creds).ok_or(())?;
        Ok(Engine::V2(client, state))
    }

    fn v2_config(self, server: &Url) -> Option<rtsp_runtime::v2::ClientConfig> {
        let settings = self.policy.settings()?;
        rtsp_runtime::v2::ClientConfig::new(server, settings.limits, settings.timings).ok()
    }

    fn security(tls: bool) -> rtsp_runtime::v2::Security {
        if tls {
            rtsp_runtime::v2::Security::Tls
        } else {
            rtsp_runtime::v2::Security::Plain
        }
    }

    /// A 2.0 engine and its state for a client that is connected: a session opened, the
    /// credentials applied.
    fn v2(
        self,
        client: rtsp_runtime::v2::Client,
        creds: Option<(&broadcast_auth::Credentials, Option<&str>)>,
    ) -> Option<(rtsp_runtime::v2::Client, V2State)> {
        V2State::new(client, creds)
    }

    /// The probe that asks the server which RTSP version it speaks.
    pub(super) fn probe(
        self,
        server: &Url,
        tls: bool,
        patience: Duration,
        now: Instant,
    ) -> Result<Engine, ()> {
        let settings = self.policy.settings().ok_or(())?;
        let config = self.v2_config(server).ok_or(())?;
        let probe = rtsp_runtime::v2::ProbeConfig::new(
            config,
            server.clone(),
            Self::security(tls),
            settings.limits.transport,
        );
        rtsp_runtime::v2::Probe::new(probe, patience, now)
            .map(|probe| Engine::Probing(Box::new(probe)))
            .map_err(|_| ())
    }
}

impl Conn {
    /// A connection whose engine is a fresh RTSP 1.0 engine, connected at `now`.
    pub(super) fn v1(build: Build, now: Instant) -> Result<Self, ()> {
        Ok(Self {
            engine: build.v1_engine(now, rtsp_runtime::FIRST_CSEQ)?,
        })
    }

    /// Replaces the engine of the connection with `engine`, built by a [`Build`].
    pub(super) fn set_engine(&mut self, engine: Engine) {
        self.engine = engine;
    }

    /// The connection's engine is the version probe.
    pub(super) const fn is_probing(&self) -> bool {
        matches!(self.engine, Engine::Probing(_))
    }

    pub(super) const fn is_2_0(&self) -> bool {
        matches!(self.engine, Engine::V2(..))
    }

    /// Whether the engine has a server session, so a TEARDOWN is worth sending.
    pub(super) fn has_session(&self) -> bool {
        match &self.engine {
            Engine::V1(client) => client.session_id().is_some(),
            Engine::V2(..) => true,
            Engine::Probing(_) => false,
        }
    }

    /// The engine is given credentials: the challenge that was shown before first (so the next
    /// request answers it), else held for the next challenge.
    pub(super) fn authenticate(
        &mut self,
        creds: broadcast_auth::Credentials,
        challenge: Option<&str>,
    ) {
        match &mut self.engine {
            Engine::V1(client) => v1::authenticate(client, creds, challenge),
            Engine::V2(client, _) => v2::apply_credentials(client, creds, challenge),
            Engine::Probing(_) => {}
        }
    }

    /// The host stopped or resumed reading the connection.
    pub(super) fn set_reading(&mut self, reading: bool, now: Instant) {
        if let Engine::V2(client, _) = &mut self.engine {
            client.set_reading(reading, now);
        }
    }

    pub(super) fn next_deadline(&self) -> Option<Instant> {
        match &self.engine {
            Engine::V1(client) => client.next_deadline(),
            Engine::Probing(probe) => probe.next_deadline(),
            Engine::V2(client, _) => client.next_deadline(),
        }
    }

    pub(super) fn on_deadline(&mut self, now: Instant) {
        match &mut self.engine {
            Engine::V1(client) => client.on_deadline(now),
            Engine::Probing(probe) => probe.on_deadline(now),
            Engine::V2(client, _) => client.on_deadline(now),
        }
    }

    pub(super) fn on_closed(&mut self, now: Instant) {
        match &mut self.engine {
            Engine::V1(client) => client.on_closed(now),
            Engine::Probing(probe) => probe.on_closed(now),
            Engine::V2(client, _) => client.on_closed(now),
        }
    }

    pub(super) fn on_data(&mut self, bytes: &[u8], now: Instant) {
        match &mut self.engine {
            Engine::V1(client) => client.on_data(bytes, now),
            Engine::Probing(probe) => {
                let _ = probe.on_data(bytes, now);
            }
            Engine::V2(client, _) => {
                let _ = client.on_data(bytes, now);
            }
        }
    }

    pub(super) fn send_describe(&mut self, uri: &str, now: Instant) -> bool {
        match &mut self.engine {
            Engine::V1(client) => v1::describe(client, uri, now),
            Engine::V2(client, state) => v2::describe(client, state, uri, now),
            Engine::Probing(_) => false,
        }
    }

    pub(super) fn send_setup(
        &mut self,
        uri: &str,
        transport: &rtsp_runtime::Transport,
        channels: (u8, u8),
        now: Instant,
    ) -> bool {
        match &mut self.engine {
            Engine::V1(client) => v1::setup(client, uri, transport, now),
            Engine::V2(client, state) => v2::setup(client, state, uri, channels, now),
            Engine::Probing(_) => false,
        }
    }

    pub(super) fn send_play(&mut self, uri: &str, now: Instant) -> bool {
        match &mut self.engine {
            Engine::V1(client) => v1::play(client, uri, now),
            Engine::V2(client, state) => v2::play(client, state, uri, now),
            Engine::Probing(_) => false,
        }
    }

    pub(super) fn teardown(&mut self, uri: &str, aggregate: &Url, now: Instant) -> bool {
        match &mut self.engine {
            Engine::V1(client) => v1::teardown(client, uri, now),
            Engine::V2(client, state) => v2::teardown(client, state, aggregate, now),
            Engine::Probing(_) => false,
        }
    }

    /// Reads up to `max` things the engine produced into `out`; `false` when the engine had no
    /// more. A flood of frames is handed over a batch at a time, never all held at once.
    pub(super) fn drain_batch(&mut self, now: Instant, out: &mut Vec<Out>, max: usize) -> bool {
        match &mut self.engine {
            Engine::V1(client) => drain(client, &mut (), now, out, max, |_, event, out| {
                v1::take_event(event, out);
            }),
            Engine::Probing(probe) => {
                drain(probe.as_mut(), &mut (), now, out, max, |_, event, out| {
                    probe::take_event(event, out);
                })
            }
            Engine::V2(client, state) => drain(client, state, now, out, max, V2State::take_event),
        }
    }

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
    pub(super) withheld: Option<crate::rtsp_version::RtspWithheld>,
    pub(super) rtp_info: Vec<rtsp_runtime::RtpInfoEntry>,
    pub(super) transport: Option<rtsp_runtime::Transport>,
    pub(super) v2: Option<Box<rtsp_runtime::v2::Answer>>,
}
