//! One RTSP client for both versions: it asks the server which version it speaks, plays in 2.0
//! when answered in 2.0, goes on in 1.0 on the same connection when answered in 1.x or 505, and
//! connects once more in 1.0 when the probe goes unanswered.
//!
//! The engines it switches between are [`crate::v1::Client`], [`crate::v2::Client`] and
//! [`crate::v2::Probe`], each on the [`broadcast_net::connection::Connection`] contract; this
//! module owns them and the policy of [`version`]. A host keeps a [`KnownServers`] across
//! connections: what a server answered is remembered there, and each new [`AutoClient`] is told
//! what is known of its server.

use std::boxed::Box;
use std::collections::VecDeque;
use std::string::{String, ToString};
use std::vec::Vec;

use broadcast_core::stage::Instant;
use broadcast_net::connection::{Action, Connection};
use url::Url;

mod answer;
#[cfg(feature = "tokio")]
pub mod drive;
pub mod version;

mod probe;
mod v1;
mod v2;

pub use answer::{AutoAnswer, AutoControls};

const SDP_TYPE: &str = "application/sdp";
const TLS_SCHEME: &str = "rtsps";

use v2::State as V2State;
use version::{
    Rtsp2Settings, RtspNotice, RtspVersion, RtspVersionChosen, RtspVersionPolicy,
    RtspVersionReason, RtspWithheld,
};

/// What one engine event means to the client, in one shape for RTSP 1.0, 2.0 and the probe.
enum Out {
    /// The answer to the request that was out.
    Answer(Box<AutoAnswer>),
    /// Interleaved media.
    Media(crate::InterleavedFrame),
    /// A report the engine made about what the peer sent.
    Damage(Box<broadcast_core::damage::Damage>),
    /// The 2.0 engine could not send its keep-alive: the session may be gone on the server.
    KeepAliveNotSent,
    /// A 2.0 server asked for something the host only tells its caller: it does not end the
    /// connection by itself.
    Notice(RtspNotice),
    /// The 2.0 engine ended its connection on its own.
    ConnectionOver,
    /// The engine ended the connection. `notice` is what a 2.0 server asked (end of stream,
    /// redirect, teardown); `close` says the engine still asks the host to close the connection.
    Ended {
        notice: Option<RtspNotice>,
        close: bool,
    },
    /// The 2.0 engine answered a request in 1.0: the connection goes on as 1.0.
    AnsweredInRtsp1,
    /// The 1.0 engine sent a request again, with credentials, after a `401`: a second stale
    /// challenge is not answered again.
    AuthRetry,
    /// The 2.0 probe found no answer.
    ProbeNoAnswer(crate::v2::NoAnswerReason),
    /// The 2.0 probe was answered in 1.0; the connection goes on as 1.0 at `next_cseq`, with
    /// `leftover` bytes to read first.
    ProbeAnswered1 {
        reason: RtspVersionReason,
        next_cseq: u32,
        leftover: Vec<u8>,
    },
    /// The 2.0 probe was answered in 2.0; the engine runs on this connection.
    ProbeAnswered2(Box<crate::v2::Client>),
}

/// What the client's host is told.
#[non_exhaustive]
pub enum AutoEvent {
    /// The answer to the request that was out.
    Answer(Box<AutoAnswer>),
    /// Interleaved media.
    Media(crate::InterleavedFrame),
    /// A report the engine made about what the peer sent.
    Damage(Box<broadcast_core::damage::Damage>),
    /// The 2.0 engine could not send its keep-alive: the session may be gone on the server.
    KeepAliveNotSent,
    /// A 2.0 server asked for something the host only tells its caller: it does not end the
    /// connection by itself.
    Notice(RtspNotice),
    /// The 2.0 engine ended its connection on its own (the peer closed, a session ended): a
    /// connection waiting for credentials stays waiting; any other is lost.
    ConnectionOver,
    /// The engine ended the connection. `notice` is what a 2.0 server asked (end of stream,
    /// redirect, teardown); `close` says the engine still asks the host to close the connection.
    /// `again` is a reason to connect once more in 1.0: at once, on a new connection, same server.
    Disconnected {
        /// Why to connect once more in 1.0, when the connection ended for that.
        again: Option<RtspVersionReason>,
        /// What a 2.0 server asked the host before the end.
        notice: Option<RtspNotice>,
        /// Whether the engine asks the host to close the connection.
        close: bool,
    },
    /// The 2.0 engine answered a request in 1.0: the connection goes on as 1.0.
    AnsweredInRtsp1,
    /// The 1.0 engine sent a request again, with credentials, after a `401`: a second stale
    /// challenge is not answered again.
    AuthRetry,
    /// The version this connection plays in and why.
    VersionChosen(RtspVersionChosen),
    /// The policy is [`RtspVersionPolicy::Rtsp2Only`] and the server does not play 2.0. `fatal` for
    /// an answer in 1.x or 505, not fatal for no answer (the reconnect rules retry).
    VersionUnavailable {
        /// Why.
        reason: RtspVersionReason,
        /// Whether the connection is over for good.
        fatal: bool,
    },
}

/// Why a client cannot be made.
#[non_exhaustive]
#[derive(Debug, thiserror::Error)]
pub enum AutoError {
    /// The caller's limits are refused (a bound of zero).
    #[error("the client's limits are refused")]
    Limits,
    /// The probe could not be made.
    #[error(transparent)]
    Probe(#[from] crate::v2::ProbeError),
    /// The server URL carries user information that cannot be removed from it.
    #[error("the server URL's user information cannot be removed")]
    Server,
}

/// What the client is built from: the server, the caller's bounds, the version policy and, when
/// the server wants a login, the credentials.
///
/// Built with [`AutoConfig::new`] from the server and a [`broadcast_core::Profile`]; every other
/// part changes with its `with_*` method.
#[derive(Clone)]
#[non_exhaustive]
pub struct AutoConfig {
    /// The server: scheme, host and port name it; the whole URL is the request URI, without its
    /// user information (see [`AutoClient::new`]). The scheme `rtsps` means the connection is over
    /// TLS, so Basic in 2.0 is allowed.
    pub server: Url,
    /// The 1.0 engine's bounds.
    pub limits: crate::RtspLimits,
    /// The 1.0 engine's timings, as the caller built them.
    pub timings: crate::v1::Timings,
    /// The 1.0 engine's queue bounds, as the caller built them.
    pub bounds: crate::v1::Bounds,
    /// The version policy.
    pub policy: RtspVersionPolicy,
    /// What is known of the server ([`KnownServers::get`]): the version it answered before, if any.
    pub known: Option<RtspVersion>,
    /// The last probe of this server went unanswered with this reason: this connection goes on in
    /// 1.0 without probing, and its first sample confirms the server as a 1.0 server.
    pub again: Option<RtspVersionReason>,
    /// The login for the server. It is never sent before the version is known, and a 2.0
    /// connection over plain TCP withholds Basic.
    pub credentials: Option<broadcast_auth::Credentials>,
}

impl core::fmt::Debug for AutoConfig {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("AutoConfig")
            .field(
                "server",
                &broadcast_auth::strip_userinfo(&self.server).map_or_else(
                    |_| String::from("<unprintable>"),
                    |server| server.to_string(),
                ),
            )
            .field("limits", &self.limits)
            .field("timings", &self.timings)
            .field("bounds", &self.bounds)
            .field("policy", &self.policy)
            .field("known", &self.known)
            .field("again", &self.again)
            .field(
                "credentials",
                &self.credentials.as_ref().map(|_| "<redacted>"),
            )
            .finish()
    }
}

impl AutoConfig {
    /// A configuration for `server` with the presets of `profile`:
    /// [`RtspVersionPolicy::Rtsp2Preferred`], nothing known of the server, no credentials.
    #[must_use]
    pub fn new(server: Url, profile: broadcast_core::Profile) -> Self {
        Self {
            server,
            limits: crate::RtspLimits::for_profile(profile),
            timings: crate::v1::Timings::for_profile(profile),
            bounds: crate::v1::Bounds::for_profile(profile),
            policy: RtspVersionPolicy::Rtsp2Preferred(Rtsp2Settings::preset(profile)),
            known: None,
            again: None,
            credentials: None,
        }
    }

    /// Replaces the 1.0 engine's bounds.
    #[must_use]
    pub const fn with_limits(mut self, limits: crate::RtspLimits) -> Self {
        self.limits = limits;
        self
    }

    /// Replaces the 1.0 engine's timings.
    #[must_use]
    pub const fn with_timings(mut self, timings: crate::v1::Timings) -> Self {
        self.timings = timings;
        self
    }

    /// Replaces the 1.0 engine's queue bounds.
    #[must_use]
    pub const fn with_bounds(mut self, bounds: crate::v1::Bounds) -> Self {
        self.bounds = bounds;
        self
    }

    /// Replaces the version policy.
    #[must_use]
    pub const fn with_policy(mut self, policy: RtspVersionPolicy) -> Self {
        self.policy = policy;
        self
    }

    /// Tells the client which version the server answered in before.
    #[must_use]
    pub const fn with_known(mut self, known: Option<RtspVersion>) -> Self {
        self.known = known;
        self
    }

    /// Tells the client that the last probe of this server went unanswered, and why.
    #[must_use]
    pub const fn with_again(mut self, again: Option<RtspVersionReason>) -> Self {
        self.again = again;
        self
    }

    /// Gives the client the login for the server.
    #[must_use]
    pub fn with_credentials(mut self, credentials: broadcast_auth::Credentials) -> Self {
        self.credentials = Some(credentials);
        self
    }
}

/// The RTSP client that chooses the version: RTSP 1.0 or 2.0, one connection.
pub struct AutoClient {
    engine: Engine,
    config: AutoConfig,
    credentials: Option<broadcast_auth::Credentials>,
    challenge: Option<String>,
    events: VecDeque<AutoEvent>,
    /// Sends this client made itself (the `DESCRIBE` after a probe or before a remembered 2.0).
    pending: VecDeque<Action<crate::RequestBytes>>,
    /// Bytes of the probe's answer to read first on the 1.0 engine that follows it.
    leftover: Option<Vec<u8>>,
    /// The host was told the connection ended.
    ended: bool,
    /// A `DESCRIBE` is already out on the 1.0 engine (after the probe answered in 1.0): the host
    /// does not send a second one.
    described: bool,
    /// [`AutoClient::on_connected`] was called.
    connected: bool,
    /// The clock of the last call that drove the engine: the engine still has events to hand over
    /// in later batches.
    at: Instant,
}

/// The engine one connection runs on, with what this client keeps beside the 2.0 client.
enum Engine {
    V1(crate::v1::Client),
    Probing(Box<crate::v2::Probe>),
    V2(crate::v2::Client, V2State),
}

fn security(server: &Url) -> crate::v2::Security {
    if server.scheme() == TLS_SCHEME {
        crate::v2::Security::Tls
    } else {
        crate::v2::Security::Plain
    }
}

fn v1_engine(
    config: &AutoConfig,
    now: Instant,
    initial_cseq: u32,
) -> Result<crate::v1::Client, AutoError> {
    let cfg = crate::RtspClientConfig::new(config.limits).with_initial_cseq(initial_cseq);
    let session = crate::ClientSession::new(cfg).map_err(|_| AutoError::Limits)?;
    let mut client = crate::v1::Client::from_session(session, config.timings, config.bounds);
    client.on_connected(now).map_err(|_| AutoError::Limits)?;
    Ok(client)
}

fn v2_config(config: &AutoConfig) -> Option<crate::v2::ClientConfig> {
    let settings = config.policy.settings()?;
    crate::v2::ClientConfig::new(&config.server, settings.limits, settings.timings).ok()
}

fn adopt_v2(
    client: crate::v2::Client,
    creds: Option<(&broadcast_auth::Credentials, Option<&str>)>,
) -> Option<(crate::v2::Client, V2State)> {
    V2State::new(client, creds)
}

fn start_v2(
    config: &AutoConfig,
    now: Instant,
    creds: Option<(&broadcast_auth::Credentials, Option<&str>)>,
) -> Result<(crate::v2::Client, V2State), AutoError> {
    let cfg = v2_config(config).ok_or(AutoError::Limits)?;
    let mut client = crate::v2::Client::new(cfg);
    client
        .on_connected(security(&config.server), now)
        .map_err(|_| AutoError::Limits)?;
    adopt_v2(client, creds).ok_or(AutoError::Limits)
}

fn probe_engine(
    config: &AutoConfig,
    patience: core::time::Duration,
    now: Instant,
) -> Result<crate::v2::Probe, AutoError> {
    let settings = config.policy.settings().ok_or(AutoError::Limits)?;
    let v2 = v2_config(config).ok_or(AutoError::Limits)?;
    let probe = crate::v2::ProbeConfig::new(
        v2,
        config.server.clone(),
        security(&config.server),
        settings.limits.transport,
    );
    Ok(crate::v2::Probe::new(probe, patience, now)?)
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Server {
    scheme: String,
    host: String,
    port: u16,
}

impl Server {
    fn of(url: &Url) -> Self {
        let port = url.port().unwrap_or(if url.scheme() == "rtsps" {
            crate::RTSPS_DEFAULT_PORT
        } else {
            crate::RTSP_DEFAULT_PORT
        });
        Self {
            scheme: url.scheme().to_owned(),
            host: url.host_str().unwrap_or_default().to_owned(),
            port,
        }
    }
}

/// What the client remembers of the servers it connected to, across connections: a scheme, a host
/// and a port, with the version the server answered in. A plain value the host keeps between
/// connections: it is told what is known of the server with [`AutoConfig::known`] and learns from
/// the events ([`KnownServers::learn`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KnownServers {
    most: usize,
    remembered: VecDeque<(Server, RtspVersion)>,
}

impl KnownServers {
    /// A memory of at most `most` servers: the most a chain of redirects can visit.
    #[must_use]
    pub fn new(most: usize) -> Self {
        Self {
            most: most.max(1),
            remembered: VecDeque::new(),
        }
    }

    /// The version the server answered in before, if any.
    #[must_use]
    pub fn get(&self, server: &Url) -> Option<RtspVersion> {
        let server = Server::of(server);
        self.remembered
            .iter()
            .find(|(s, _)| *s == server)
            .map(|(_, version)| *version)
    }

    /// Remembers the version of `server`.
    pub fn remember(&mut self, server: &Url, version: RtspVersion) {
        let server = Server::of(server);
        self.remembered.retain(|(s, _)| *s != server);
        while self.remembered.len() >= self.most {
            self.remembered.pop_front();
        }
        self.remembered.push_back((server, version));
    }

    /// Forgets what is known of `server`: a connection to it failed before its first sample.
    pub fn forget(&mut self, server: &Url) {
        let server = Server::of(server);
        self.remembered.retain(|(s, _)| *s != server);
    }

    /// Learns from an event of an [`AutoClient`] connected to `server`.
    pub fn learn(&mut self, server: &Url, event: &AutoEvent) {
        match event {
            AutoEvent::VersionChosen(chosen)
                if !matches!(chosen.reason, RtspVersionReason::NoAnswer(_)) =>
            {
                self.remember(server, chosen.version);
            }
            AutoEvent::Disconnected {
                again: Some(RtspVersionReason::Answered1 | RtspVersionReason::VersionNotSupported),
                ..
            } => self.remember(server, RtspVersion::V1),
            _ => {}
        }
    }
}

/// Outs taken from the engine per turn: a read of many interleaved frames is handed over in
/// batches this size, so its events are never all held at once.
const DRAIN_BATCH: usize = 64;

/// `uri` as it may be written on a request line: user information would give the credentials
/// away.
fn request_uri(uri: &str) -> std::borrow::Cow<'_, str> {
    match Url::parse(uri) {
        Ok(url) if !url.username().is_empty() || url.password().is_some() => {
            broadcast_auth::strip_userinfo(&url).map_or(std::borrow::Cow::Borrowed(uri), |clean| {
                std::borrow::Cow::Owned(clean.into())
            })
        }
        _ => std::borrow::Cow::Borrowed(uri),
    }
}

/// Moves what the engine asks to send to `pending`; whether it asked for anything.
fn drain_actions<E: Connection>(
    engine: &mut E,
    now: Instant,
    pending: &mut VecDeque<Action<crate::RequestBytes>>,
) -> bool
where
    E::Bytes: Into<crate::RequestBytes>,
{
    let mut any = false;
    while let Some(action) = engine.poll(now) {
        if let Action::Send(bytes) = action {
            pending.push_back(Action::Send(bytes.into()));
            any = true;
        }
    }
    any
}

fn take_events<E: Connection>(
    engine: &mut E,
    out: &mut Vec<Out>,
    mut take: impl FnMut(E::Event, &mut Vec<Out>),
) {
    while out.len() < DRAIN_BATCH {
        let Some(event) = engine.next_event() else {
            break;
        };
        take(event, out);
    }
}

impl AutoClient {
    /// A client for one connection to `config.server`, made at `now`. It waits for
    /// [`on_connected`](Self::on_connected) before it starts on its engine (the probe, 2.0 or 1.0),
    /// so what is timed from the start of the connection (the probe's answer) does not run while
    /// the host is still connecting.
    ///
    /// # Errors
    /// [`AutoError::Limits`] when the caller's limits are refused (a bound of zero), and
    /// [`AutoError::Probe`] when the probe cannot be made.
    pub fn new(mut config: AutoConfig, now: Instant) -> Result<Self, AutoError> {
        if !config.server.username().is_empty() || config.server.password().is_some() {
            config.server =
                broadcast_auth::strip_userinfo(&config.server).map_err(|_| AutoError::Server)?;
        }
        let engine = v1_engine(&config, now, crate::FIRST_CSEQ)?;
        let credentials = config.credentials.take();
        let mut client = Self {
            engine: Engine::V1(engine),
            config,
            credentials,
            challenge: None,
            events: VecDeque::new(),
            pending: VecDeque::new(),
            leftover: None,
            ended: false,
            described: false,
            connected: false,
            at: now,
        };
        client.give_v1_credentials();
        Ok(client)
    }

    /// The host's connection stands at `now`: the client starts on its engine, and the probe's
    /// time to be answered runs from here. A repeat is ignored.
    ///
    /// # Errors
    /// [`AutoError::Limits`] and [`AutoError::Probe`], as [`new`](Self::new) did before.
    pub fn on_connected(&mut self, now: Instant) -> Result<(), AutoError> {
        if std::mem::replace(&mut self.connected, true) {
            return Ok(());
        }
        self.begin(now)
    }

    fn begin(&mut self, now: Instant) -> Result<(), AutoError> {
        if self.config.policy.settings().is_none() {
            return Ok(());
        }
        if let Some(reason) = self.config.again.take() {
            self.chosen(RtspVersion::V1, reason);
            return Ok(());
        }
        match self.config.known {
            Some(RtspVersion::V1) => {
                self.chosen(RtspVersion::V1, RtspVersionReason::Remembered);
                Ok(())
            }
            Some(RtspVersion::V2) => {
                let creds = self.credentials_pair();
                let creds_ref = creds.as_ref().map(|(c, ch)| (c, ch.as_deref()));
                let (client, state) = start_v2(&self.config, now, creds_ref)?;
                self.enter_v2(client, state, RtspVersionReason::Remembered, now);
                Ok(())
            }
            None => {
                let patience = self
                    .config
                    .policy
                    .settings()
                    .map_or(core::time::Duration::ZERO, |s| s.probe_timeout);
                let probe = probe_engine(&self.config, patience, now)?;
                self.engine = Engine::Probing(Box::new(probe));
                self.drive(now);
                Ok(())
            }
        }
    }

    fn chosen(&mut self, version: RtspVersion, reason: RtspVersionReason) {
        self.events
            .push_back(AutoEvent::VersionChosen(RtspVersionChosen::new(
                version, reason,
            )));
    }

    fn give_v1_credentials(&mut self) {
        if let (Engine::V1(client), Some(creds)) = (&mut self.engine, self.credentials.clone()) {
            v1::authenticate(client, creds, self.challenge.as_deref());
        }
    }

    fn credentials_pair(&self) -> Option<(broadcast_auth::Credentials, Option<String>)> {
        self.credentials
            .clone()
            .map(|creds| (creds, self.challenge.clone()))
    }

    /// Sets the credentials the client is given: the challenge that was shown before first (so the
    /// next request answers it), else held for the next challenge.
    pub fn set_credentials(&mut self, creds: broadcast_auth::Credentials, challenge: Option<&str>) {
        if let Some(challenge) = challenge {
            self.challenge = Some(challenge.to_owned());
        }
        self.credentials = Some(creds.clone());
        match &mut self.engine {
            Engine::V1(client) => v1::authenticate(client, creds, challenge),
            Engine::V2(client, _) => v2::apply_credentials(client, creds, challenge),
            Engine::Probing(_) => {}
        }
    }

    /// Whether the connection is playing in RTSP 2.0.
    pub const fn is_2_0(&self) -> bool {
        matches!(self.engine, Engine::V2(..))
    }

    /// Whether the host is to send `DESCRIBE` now: `Some(true)` on a plain 1.0 connection;
    /// `Some(false)` when a `DESCRIBE` is already out or under way (the probe's own, a remembered
    /// 2.0 server's, the probe's answer in 1.0); `None` while the probe waits for its answer.
    pub fn host_describes(&self) -> Option<bool> {
        match &self.engine {
            Engine::V1(_) => Some(!self.described),
            Engine::Probing(_) => None,
            Engine::V2(..) => Some(false),
        }
    }

    /// Whether the engine has a server session, so a TEARDOWN is worth sending.
    pub fn has_session(&self) -> bool {
        match &self.engine {
            Engine::V1(client) => client.session_id().is_some(),
            Engine::V2(..) => true,
            Engine::Probing(_) => false,
        }
    }

    /// The host stopped or resumed reading the connection.
    pub fn set_reading(&mut self, reading: bool, now: Instant) {
        if let Engine::V2(client, _) = &mut self.engine {
            client.set_reading(reading, now);
        }
    }

    /// Sends `DESCRIBE` for `uri` on the version the connection plays.
    pub fn describe(&mut self, uri: &str, now: Instant) -> bool {
        let uri = &request_uri(uri);
        self.simple(now, |e| match e {
            Engine::V1(client) => v1::describe(client, uri, now),
            Engine::V2(client, state) => v2::describe(client, state, uri, now),
            Engine::Probing(_) => false,
        })
    }

    /// Sends `SETUP` for one track.
    pub fn setup(
        &mut self,
        uri: &str,
        transport: &crate::Transport,
        channels: (u8, u8),
        now: Instant,
    ) -> bool {
        let uri = &request_uri(uri);
        self.simple(now, |e| match e {
            Engine::V1(client) => v1::setup(client, uri, transport, now),
            Engine::V2(client, state) => v2::setup(client, state, uri, channels, now),
            Engine::Probing(_) => false,
        })
    }

    /// Sends `PLAY`.
    pub fn play(&mut self, uri: &str, now: Instant) -> bool {
        let uri = &request_uri(uri);
        self.simple(now, |e| match e {
            Engine::V1(client) => v1::play(client, uri, now),
            Engine::V2(client, state) => v2::play(client, state, uri, now),
            Engine::Probing(_) => false,
        })
    }

    /// Sends `TEARDOWN`.
    pub fn teardown(&mut self, uri: &str, aggregate: &Url, now: Instant) -> bool {
        let uri = &request_uri(uri);
        self.simple(now, |e| match e {
            Engine::V1(client) => v1::teardown(client, uri, now),
            Engine::V2(client, state) => v2::teardown(client, state, aggregate, now),
            Engine::Probing(_) => false,
        })
    }

    fn simple(&mut self, now: Instant, send: impl FnOnce(&mut Engine) -> bool) -> bool {
        let sent = send(&mut self.engine);
        if sent {
            self.drive(now);
        }
        sent
    }

    /// Drains what the engine has: sends queued, events turned into [`AutoEvent`]s, and the switch
    /// of engine when the probe answered or a 2.0 server answered in 1.0.
    fn drive(&mut self, now: Instant) {
        self.at = now;
        while !self.ended {
            if let Some(bytes) = self.leftover.take()
                && let Engine::V1(client) = &mut self.engine
            {
                client.on_data(&bytes, now);
            }
            let mut out = Vec::new();
            let polled = match &mut self.engine {
                Engine::V1(client) => {
                    let polled = drain_actions(client, now, &mut self.pending);
                    take_events(client, &mut out, v1::take_event);
                    polled
                }
                Engine::Probing(probe) => {
                    let polled = drain_actions(probe.as_mut(), now, &mut self.pending);
                    take_events(probe.as_mut(), &mut out, probe::take_event);
                    polled
                }
                Engine::V2(client, state) => {
                    let polled = drain_actions(client, now, &mut self.pending);
                    take_events(client, &mut out, |e, out| state.take_event(e, out));
                    polled
                }
            };
            let full = out.len() >= DRAIN_BATCH;
            for o in out {
                self.on_out(o, now);
            }
            if full || !polled {
                break;
            }
        }
    }

    fn poll_engine(&mut self, now: Instant) {
        match &mut self.engine {
            Engine::V1(client) => drain_actions(client, now, &mut self.pending),
            Engine::Probing(probe) => drain_actions(probe.as_mut(), now, &mut self.pending),
            Engine::V2(client, _) => drain_actions(client, now, &mut self.pending),
        };
    }

    fn end_without_again(&mut self) {
        self.ended = true;
        self.events.push_back(AutoEvent::Disconnected {
            again: None,
            notice: None,
            close: true,
        });
    }

    fn on_out(&mut self, out: Out, now: Instant) {
        match out {
            Out::Answer(answer) => self.events.push_back(AutoEvent::Answer(answer)),
            Out::Media(frame) => self.events.push_back(AutoEvent::Media(frame)),
            Out::Damage(damage) => self.events.push_back(AutoEvent::Damage(damage)),
            Out::KeepAliveNotSent => self.events.push_back(AutoEvent::KeepAliveNotSent),
            Out::Notice(notice) => self.events.push_back(AutoEvent::Notice(notice)),
            Out::ConnectionOver => self.events.push_back(AutoEvent::ConnectionOver),
            Out::Ended { notice, close } => {
                self.ended = true;
                self.events.push_back(AutoEvent::Disconnected {
                    again: None,
                    notice,
                    close,
                });
            }
            Out::AuthRetry => self.events.push_back(AutoEvent::AuthRetry),
            Out::AnsweredInRtsp1 => self.answered_in_1_x(),
            Out::ProbeNoAnswer(reason) => self.probe_no_answer(reason),
            Out::ProbeAnswered1 {
                reason,
                next_cseq,
                leftover,
            } => self.probe_answered_1(reason, next_cseq, leftover, now),
            Out::ProbeAnswered2(client) => self.probe_answered_2(client, now),
        }
    }

    fn probe_no_answer(&mut self, reason: crate::v2::NoAnswerReason) {
        let reason = RtspVersionReason::NoAnswer(reason);
        self.ended = true;
        if matches!(self.config.policy, RtspVersionPolicy::Rtsp2Only(_)) {
            self.events.push_back(AutoEvent::VersionUnavailable {
                reason,
                fatal: false,
            });
            self.events.push_back(AutoEvent::Disconnected {
                again: None,
                notice: None,
                close: true,
            });
        } else {
            self.events.push_back(AutoEvent::Disconnected {
                again: Some(reason),
                notice: None,
                close: true,
            });
        }
    }

    fn probe_answered_1(
        &mut self,
        reason: RtspVersionReason,
        next_cseq: u32,
        leftover: Vec<u8>,
        now: Instant,
    ) {
        if matches!(self.config.policy, RtspVersionPolicy::Rtsp2Only(_)) {
            self.events.push_back(AutoEvent::VersionUnavailable {
                reason,
                fatal: true,
            });
            return;
        }
        let Ok(mut client) = v1_engine(&self.config, now, next_cseq) else {
            self.end_without_again();
            return;
        };
        if let Some(creds) = self.credentials.clone() {
            v1::authenticate(&mut client, creds, self.challenge.as_deref());
        }
        self.engine = Engine::V1(client);
        self.chosen(RtspVersion::V1, reason);
        self.leftover = (!leftover.is_empty()).then_some(leftover);
        self.drive(now);
        if !self.ended {
            let uri = self.config.server.to_string();
            if !self.describe(&uri, now) {
                self.end_without_again();
            }
            self.described = true;
        }
    }

    fn probe_answered_2(&mut self, client: Box<crate::v2::Client>, now: Instant) {
        let creds = self.credentials_pair();
        let creds_ref = creds.as_ref().map(|(c, ch)| (c, ch.as_deref()));
        let Some((client, state)) = adopt_v2(*client, creds_ref) else {
            self.end_without_again();
            return;
        };
        self.enter_v2(client, state, RtspVersionReason::Answered2, now);
    }

    fn enter_v2(
        &mut self,
        client: crate::v2::Client,
        state: V2State,
        reason: RtspVersionReason,
        now: Instant,
    ) {
        self.engine = Engine::V2(client, state);
        self.chosen(RtspVersion::V2, reason);
        let uri = self.config.server.to_string();
        if !self.describe(&uri, now) {
            self.end_without_again();
        }
    }

    fn answered_in_1_x(&mut self) {
        if matches!(self.config.policy, RtspVersionPolicy::Rtsp2Only(_)) {
            self.events.push_back(AutoEvent::VersionUnavailable {
                reason: RtspVersionReason::Answered1,
                fatal: true,
            });
            return;
        }
        self.ended = true;
        self.events.push_back(AutoEvent::Disconnected {
            again: Some(RtspVersionReason::Answered1),
            notice: None,
            close: true,
        });
    }
}

impl Connection for AutoClient {
    type Event = AutoEvent;
    type Bytes = crate::RequestBytes;

    fn on_data(&mut self, data: &[u8], now: Instant) {
        match &mut self.engine {
            Engine::V1(client) => client.on_data(data, now),
            Engine::Probing(probe) => {
                let _ = probe.on_data(data, now);
            }
            Engine::V2(client, _) => {
                let _ = client.on_data(data, now);
            }
        }
        self.drive(now);
    }

    fn on_closed(&mut self, now: Instant) {
        match &mut self.engine {
            Engine::V1(client) => client.on_closed(now),
            Engine::Probing(probe) => probe.on_closed(now),
            Engine::V2(client, _) => client.on_closed(now),
        }
        self.drive(now);
    }

    fn on_deadline(&mut self, now: Instant) {
        match &mut self.engine {
            Engine::V1(client) => client.on_deadline(now),
            Engine::Probing(probe) => probe.on_deadline(now),
            Engine::V2(client, _) => client.on_deadline(now),
        }
        self.drive(now);
    }

    fn poll(&mut self, now: Instant) -> Option<Action<Self::Bytes>> {
        self.at = now;
        self.poll_engine(now);
        self.pending.pop_front()
    }

    fn next_event(&mut self) -> Option<Self::Event> {
        if self.events.is_empty() {
            self.drive(self.at);
        }
        self.events.pop_front()
    }

    fn next_deadline(&self) -> Option<Instant> {
        match &self.engine {
            Engine::V1(client) => client.next_deadline(),
            Engine::Probing(probe) => probe.next_deadline(),
            Engine::V2(client, _) => client.next_deadline(),
        }
    }

    fn queued(&self) -> usize {
        let pending: usize = self
            .pending
            .iter()
            .map(|action| match action {
                Action::Send(bytes) => bytes.as_ref().len(),
                _ => 0,
            })
            .sum();
        let engine = match &self.engine {
            Engine::V1(client) => client.queued(),
            Engine::Probing(probe) => probe.queued(),
            Engine::V2(client, _) => client.queued(),
        };
        pending + engine
    }
}
