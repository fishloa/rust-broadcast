//! What a [`Server`](super::Server) is built from.

use core::fmt;
use core::time::Duration;

use broadcast_auth::Verifier;

use super::event::ServerError;
use crate::error::header_value;
use crate::server_config::DEFAULT_SERVER_HEADER;
use crate::v2::{DeltaSeconds, FeatureTag, HeaderFault, Rtsp2Limits, Supported};

/// Embedded: a few viewers of one device.
const MAX_CONNECTIONS_EMBEDDED: usize = 8;
/// Device: the viewers of a home or a small office.
const MAX_CONNECTIONS_DEVICE: usize = 32;
/// Server: one origin's viewers.
const MAX_CONNECTIONS_SERVER: usize = 1024;
/// Headend: the viewers of a whole multiplex.
const MAX_CONNECTIONS_HEADEND: usize = 4096;

/// Embedded: one presentation and its replacement.
const MAX_SESSIONS_PER_CONNECTION_EMBEDDED: usize = 2;
/// Device: a presentation whose streams are controlled one by one.
const MAX_SESSIONS_PER_CONNECTION_DEVICE: usize = 4;
/// Server: a client with several presentations.
const MAX_SESSIONS_PER_CONNECTION_SERVER: usize = 16;
/// Headend: a gateway that takes several services over one connection.
const MAX_SESSIONS_PER_CONNECTION_HEADEND: usize = 64;

/// Embedded: half of what RFC 7826 §10.2 lets a client have unanswered in one session.
const MAX_QUEUED_REQUESTS_EMBEDDED: usize = 5;
/// Device: the 10 requests that RFC 7826 §10.2 recommends as the most for one session.
const MAX_QUEUED_REQUESTS_DEVICE: usize = 10;
/// Server: the same, and the 10 it recommends outside of any session.
const MAX_QUEUED_REQUESTS_SERVER: usize = 20;
/// Headend: several sessions on one connection.
const MAX_QUEUED_REQUESTS_HEADEND: usize = 64;

/// What a [`Server`](super::Server) may hold.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct Rtsp2ServerLimits {
    /// The bounds both RTSP 2.0 engines share. Here `max_sessions` counts the sessions of all
    /// connections. Of the transport bounds the server uses `max_head_bytes`, `max_message_bytes` (a
    /// head and its body), and `max_inbound_bytes`: what one connection may have waiting, as queued
    /// requests or unread.
    pub engine: Rtsp2Limits,
    /// Most connections at once.
    pub max_connections: usize,
    /// Most sessions that one connection may have at once. A session belongs to the connection that
    /// named it last.
    pub max_sessions_per_connection: usize,
    /// Most requests of one connection that wait for their answer. With that many the host is asked
    /// to stop reading.
    pub max_queued_requests: usize,
}

impl Rtsp2ServerLimits {
    /// The [`broadcast_core::Profile`] preset: every field is a documented constant or the same
    /// profile's preset of its type, replaceable through its `with_*` setter.
    #[must_use]
    pub const fn for_profile(profile: broadcast_core::Profile) -> Self {
        Self {
            engine: Rtsp2Limits::for_profile(profile),
            max_connections: profile.select(
                MAX_CONNECTIONS_EMBEDDED,
                MAX_CONNECTIONS_DEVICE,
                MAX_CONNECTIONS_SERVER,
                MAX_CONNECTIONS_HEADEND,
            ),
            max_sessions_per_connection: profile.select(
                MAX_SESSIONS_PER_CONNECTION_EMBEDDED,
                MAX_SESSIONS_PER_CONNECTION_DEVICE,
                MAX_SESSIONS_PER_CONNECTION_SERVER,
                MAX_SESSIONS_PER_CONNECTION_HEADEND,
            ),
            max_queued_requests: profile.select(
                MAX_QUEUED_REQUESTS_EMBEDDED,
                MAX_QUEUED_REQUESTS_DEVICE,
                MAX_QUEUED_REQUESTS_SERVER,
                MAX_QUEUED_REQUESTS_HEADEND,
            ),
        }
    }

    /// Replace [`Self::engine`].
    #[must_use]
    pub const fn with_engine(mut self, engine: Rtsp2Limits) -> Self {
        self.engine = engine;
        self
    }

    /// Replace [`Self::max_connections`].
    #[must_use]
    pub const fn with_max_connections(mut self, max_connections: usize) -> Self {
        self.max_connections = max_connections;
        self
    }

    /// Replace [`Self::max_sessions_per_connection`].
    #[must_use]
    pub const fn with_max_sessions_per_connection(mut self, max_sessions: usize) -> Self {
        self.max_sessions_per_connection = max_sessions;
        self
    }

    /// Replace [`Self::max_queued_requests`].
    #[must_use]
    pub const fn with_max_queued_requests(mut self, max_queued_requests: usize) -> Self {
        self.max_queued_requests = max_queued_requests;
        self
    }

    /// Reject limits no server can run with.
    ///
    /// # Errors
    /// [`Error::InvalidLimits`](crate::Error::InvalidLimits) naming the first zero field.
    pub fn validate(&self) -> crate::Result<()> {
        self.engine.validate()?;
        let caps = [
            (self.max_connections, "max_connections"),
            (
                self.max_sessions_per_connection,
                "max_sessions_per_connection",
            ),
            (self.max_queued_requests, "max_queued_requests"),
        ];
        match caps.into_iter().find(|(value, _)| *value == 0) {
            Some((_, field)) => Err(crate::Error::InvalidLimits { field }),
            None => Ok(()),
        }
    }
}

/// RFC 7826 §10.4: a responder that needs longer than 5 seconds sends 100 (Continue), and again every
/// 5 seconds.
const CONTINUE_INTERVAL_RFC7826: Duration = Duration::from_secs(5);
/// RFC 7826 §10.3: a server waits at least 10 seconds for the next part of a message.
const MESSAGE_TIMEOUT_RFC7826: Duration = Duration::from_secs(10);
/// RFC 7826 §10.3: a server waits at least 10 seconds after the TEARDOWN of the last session before it
/// closes the connection.
const LINGER_RFC7826: Duration = Duration::from_secs(10);

/// How long a [`Server`](super::Server) waits.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct Rtsp2ServerTimings {
    /// How long a request may wait for its answer before a 100 (Continue), and between two of them.
    pub continue_interval: Duration,
    /// How long the next part of a message may take before the connection is closed.
    pub message_timeout: Duration,
    /// How long a connection that has no session may be silent before it is closed.
    pub linger: Duration,
}

impl Rtsp2ServerTimings {
    /// The values RFC 7826 §10.3 and §10.4 give.
    #[must_use]
    pub const fn rfc7826() -> Self {
        Self {
            continue_interval: CONTINUE_INTERVAL_RFC7826,
            message_timeout: MESSAGE_TIMEOUT_RFC7826,
            linger: LINGER_RFC7826,
        }
    }

    /// Replace [`Self::continue_interval`].
    #[must_use]
    pub const fn with_continue_interval(mut self, continue_interval: Duration) -> Self {
        self.continue_interval = continue_interval;
        self
    }

    /// Replace [`Self::message_timeout`]. RFC 7826 §10.3 allows less under attack.
    #[must_use]
    pub const fn with_message_timeout(mut self, message_timeout: Duration) -> Self {
        self.message_timeout = message_timeout;
        self
    }

    /// Replace [`Self::linger`].
    #[must_use]
    pub const fn with_linger(mut self, linger: Duration) -> Self {
        self.linger = linger;
        self
    }

    fn validate(&self) -> crate::Result<()> {
        let times = [
            (self.continue_interval, "continue_interval"),
            (self.message_timeout, "message_timeout"),
            (self.linger, "linger"),
        ];
        match times.into_iter().find(|(time, _)| time.is_zero()) {
            Some((_, field)) => Err(crate::Error::InvalidLimits { field }),
            None => Ok(()),
        }
    }
}

type Entropy = Box<dyn FnMut(&mut [u8]) -> crate::Result<()> + Send + Sync>;

/// The configuration of a [`Server`](super::Server).
pub struct ServerConfig {
    pub(super) limits: Rtsp2ServerLimits,
    pub(super) timings: Rtsp2ServerTimings,
    pub(super) server_header: String,
    pub(super) session_timeout: Option<DeltaSeconds>,
    pub(super) supported: Supported,
    pub(super) verifier: Option<Verifier>,
    pub(super) entropy: Entropy,
}

impl fmt::Debug for ServerConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ServerConfig")
            .field("limits", &self.limits)
            .field("timings", &self.timings)
            .field("server_header", &self.server_header)
            .field("session_timeout", &self.session_timeout)
            .field("supported", &self.supported)
            .field("authenticates", &self.verifier.is_some())
            .finish_non_exhaustive()
    }
}

impl ServerConfig {
    /// A server that lets everybody in and draws its session identifiers from the operating system's
    /// random source.
    ///
    /// # Errors
    /// [`ServerError::Engine`] for a limit or a timing of zero.
    pub fn new(
        limits: Rtsp2ServerLimits,
        timings: Rtsp2ServerTimings,
    ) -> Result<Self, ServerError> {
        limits.validate()?;
        timings.validate()?;
        Ok(Self {
            limits,
            timings,
            server_header: DEFAULT_SERVER_HEADER.to_owned(),
            session_timeout: None,
            supported: Supported::new([])?,
            verifier: None,
            entropy: Box::new(|bytes| {
                getrandom::fill(bytes).map_err(|_| crate::Error::RandomSource)
            }),
        })
    }

    /// The `Server` header of every response.
    ///
    /// # Errors
    /// [`ServerError::Engine`] when it holds a control character.
    pub fn with_server_header(mut self, server_header: &str) -> Result<Self, ServerError> {
        self.server_header = header_value(server_header, "Server")?;
        Ok(self)
    }

    /// The session timeout to announce in SETUP responses. Without one a client assumes 60 seconds
    /// (RFC 7826 §18.49), and less than 30 is not recommended.
    ///
    /// # Errors
    /// [`ServerError::Header`] for zero.
    pub fn with_session_timeout(mut self, timeout: DeltaSeconds) -> Result<Self, ServerError> {
        if timeout.get() == 0 {
            return Err(HeaderFault::OutOfRange("timeout").into());
        }
        self.session_timeout = Some(timeout);
        Ok(self)
    }

    /// The features the server has: what `Supported` is answered with, and what a client may
    /// `Require` without getting a 551.
    ///
    /// `play.basic` stands for all of RFC 7826, which this server does not have yet: it sends no
    /// request and does not end a session by itself. Until it does, a client that requires
    /// `play.basic` is told so, unless the host names the feature here.
    /// With `play.scale` and `play.speed` a [`PlayAnswer`](super::PlayAnswer) has to tell the value in
    /// use when the client asks for one, and `setup.rtp.rtcp.mux` lets transports with `RTCP-mux`
    /// through.
    #[must_use]
    pub fn with_supported(mut self, supported: Supported) -> Self {
        self.supported = supported;
        self
    }

    /// Who may use the server. Every request has to pass, except one that cannot be read (400) or is
    /// in another version (505). Basic and Bearer are accepted over TLS only (RFC 7826 §19.1): on
    /// other connections such a server answers 403.
    #[must_use]
    pub fn with_verifier(mut self, verifier: Verifier) -> Self {
        self.verifier = Some(verifier);
        self
    }

    /// Where the 128 random bits of a session identifier come from. `fill` writes the whole slice.
    /// Whoever can guess them can take a session over (RFC 7826 §21.1), so anything but a
    /// cryptographic source is for tests.
    #[must_use]
    pub fn with_entropy(
        mut self,
        fill: impl FnMut(&mut [u8]) -> crate::Result<()> + Send + Sync + 'static,
    ) -> Self {
        self.entropy = Box::new(fill);
        self
    }

    pub(super) fn has(&self, feature: &FeatureTag) -> bool {
        self.supported.tags().contains(feature)
    }
}
