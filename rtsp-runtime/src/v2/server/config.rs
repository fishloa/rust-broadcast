//! What a [`Server`](super::Server) is built from.

use core::fmt;
use core::time::Duration;

use broadcast_auth::Verifier;

use super::event::ServerError;
use crate::error::header_value;
use crate::server_config::DEFAULT_SERVER_HEADER;
use crate::v2::{
    CSeq, DEFAULT_SESSION_TIMEOUT, DeltaSeconds, FeatureTag, HeaderFault, ParameterLimits,
    Rtsp2Limits, Supported,
};

/// Embedded: a few viewers of one device.
const MAX_CONNECTIONS_EMBEDDED: usize = 8;
/// Device: the viewers of a home or a small office.
const MAX_CONNECTIONS_DEVICE: usize = 32;
/// Server: one origin's viewers.
const MAX_CONNECTIONS_SERVER: usize = 1024;
/// Headend: the viewers of a whole multiplex.
const MAX_CONNECTIONS_HEADEND: usize = 4096;

/// Embedded: two for each connection.
const MAX_SESSIONS_EMBEDDED: usize = 16;
/// Device: two for each connection.
const MAX_SESSIONS_DEVICE: usize = 64;
/// Server: two for each connection, so that the sessions of viewers who are gone leave room.
const MAX_SESSIONS_SERVER: usize = 2048;
/// Headend: two for each connection.
const MAX_SESSIONS_HEADEND: usize = 8192;

/// Embedded: one presentation and its replacement.
const MAX_SESSIONS_PER_CONNECTION_EMBEDDED: usize = 2;
/// Device: a presentation whose streams are controlled one by one.
const MAX_SESSIONS_PER_CONNECTION_DEVICE: usize = 4;
/// Server: a client with several presentations.
const MAX_SESSIONS_PER_CONNECTION_SERVER: usize = 8;
/// Headend: a gateway that takes several services over one connection.
const MAX_SESSIONS_PER_CONNECTION_HEADEND: usize = 16;

/// Embedded: half of what RFC 7826 §10.2 lets a client have unanswered in one session.
const MAX_QUEUED_REQUESTS_EMBEDDED: usize = 5;
/// Device: the 10 requests that RFC 7826 §10.2 recommends as the most for one session.
const MAX_QUEUED_REQUESTS_DEVICE: usize = 10;
/// Server: the same, and the 10 it recommends outside of any session.
const MAX_QUEUED_REQUESTS_SERVER: usize = 20;
/// Headend: several sessions on one connection.
const MAX_QUEUED_REQUESTS_HEADEND: usize = 64;

/// Embedded: the longest head read. A request has a few hundred bytes.
const MAX_HEAD_BYTES_EMBEDDED: usize = 16 << 10;
/// Device: the longest header value that is read, in a head of its own.
const MAX_HEAD_BYTES_DEVICE: usize = 64 << 10;
/// Server: the same.
const MAX_HEAD_BYTES_SERVER: usize = 64 << 10;
/// Headend: the same.
const MAX_HEAD_BYTES_HEADEND: usize = 64 << 10;

/// Embedded: a head and as much again for a body, which holds a few parameters.
const MAX_MESSAGE_BYTES_EMBEDDED: usize = 32 << 10;
/// Device: the same.
const MAX_MESSAGE_BYTES_DEVICE: usize = 128 << 10;
/// Server: the same.
const MAX_MESSAGE_BYTES_SERVER: usize = 128 << 10;
/// Headend: a body with the parameters of a whole multiplex.
const MAX_MESSAGE_BYTES_HEADEND: usize = 256 << 10;

/// Embedded: two messages. With every connection the preset allows, 1 MiB in all.
const MAX_INBOUND_BYTES_EMBEDDED: usize = 64 << 10;
/// Device: two messages.
const MAX_INBOUND_BYTES_DEVICE: usize = 256 << 10;
/// Server: two messages. With every connection the preset allows, half a GiB at the worst.
const MAX_INBOUND_BYTES_SERVER: usize = 256 << 10;
/// Headend: two messages.
const MAX_INBOUND_BYTES_HEADEND: usize = 512 << 10;

/// RFC 7826 §10.2: at most 10 requests outstanding for a session, and as many outside of any.
const MAX_UNANSWERED_REQUESTS_PER_SESSION: usize = 10;

/// What a [`Server`](super::Server) may hold.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct Rtsp2ServerLimits {
    /// The bounds both RTSP 2.0 engines share. Here `max_sessions` counts the sessions of all
    /// connections, and `max_unwritten_answers_per_session` is not used. Of the transport bounds the
    /// server uses `max_head_bytes`, `max_message_bytes` (a head and its body), and
    /// `max_inbound_bytes`: how many bytes of one connection may wait, as queued requests or behind
    /// them. Reading stops there ([`ServerAction::StopReading`](super::ServerAction::StopReading)).
    /// Hand in pieces that are smaller.
    ///
    /// **What a connection can cost** is about twice `max_inbound_bytes`, since a buffer that grows has
    /// room for up to as much again, and a few KiB for each session and each unanswered request. A host
    /// that goes on reading after `StopReading` can bring it to four times: the connection is closed
    /// ([`ConnectionEnd::Overrun`](super::ConnectionEnd::Overrun)) only when it holds more than twice
    /// `max_inbound_bytes`. Times `max_connections` that is what all clients together can take. What waits
    /// to be written, and the events, are the host's to take out, and do not count here.
    pub engine: Rtsp2Limits,
    /// Most connections at once.
    pub max_connections: usize,
    /// Most sessions that one connection answers for when it asks for another: the ones it made,
    /// wherever they are controlled from by now, and the ones it took over. A session that is over
    /// does not count, and one whose connections are all gone counts against `max_sessions` alone.
    pub max_sessions_per_connection: usize,
    /// Most requests of one connection that are taken up and wait for their answer. What comes behind
    /// them stays among the bytes that `max_inbound_bytes` bounds.
    pub max_queued_requests: usize,
    /// Most requests of the server to the client that wait for their answer, in one session. Another
    /// is refused. A connection has as many again for each of the sessions that
    /// `max_sessions_per_connection` allows, and once more for what is about no session or about one
    /// that is over. TEARDOWN has as many of its own and is never refused: one more gives up the oldest
    /// ([`NoAnswer::Displaced`](super::NoAnswer::Displaced)).
    pub max_unanswered_requests_per_session: usize,
    /// The bounds on the parameters in the body of a request (RFC 7826 App. F).
    pub parameters: ParameterLimits,
}

impl Rtsp2ServerLimits {
    /// The [`broadcast_core::Profile`] preset: every field is a documented constant or the same
    /// profile's preset of its type, replaceable through its `with_*` setter.
    #[must_use]
    pub const fn for_profile(profile: broadcast_core::Profile) -> Self {
        let engine = Rtsp2Limits::for_profile(profile);
        let transport = engine
            .transport
            .with_max_head_bytes(profile.select(
                MAX_HEAD_BYTES_EMBEDDED,
                MAX_HEAD_BYTES_DEVICE,
                MAX_HEAD_BYTES_SERVER,
                MAX_HEAD_BYTES_HEADEND,
            ))
            .with_max_message_bytes(profile.select(
                MAX_MESSAGE_BYTES_EMBEDDED,
                MAX_MESSAGE_BYTES_DEVICE,
                MAX_MESSAGE_BYTES_SERVER,
                MAX_MESSAGE_BYTES_HEADEND,
            ))
            .with_max_inbound_bytes(profile.select(
                MAX_INBOUND_BYTES_EMBEDDED,
                MAX_INBOUND_BYTES_DEVICE,
                MAX_INBOUND_BYTES_SERVER,
                MAX_INBOUND_BYTES_HEADEND,
            ));
        let max_sessions = profile.select(
            MAX_SESSIONS_EMBEDDED,
            MAX_SESSIONS_DEVICE,
            MAX_SESSIONS_SERVER,
            MAX_SESSIONS_HEADEND,
        );
        Self {
            engine: engine
                .with_transport(transport)
                .with_max_sessions(max_sessions),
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
            max_unanswered_requests_per_session: MAX_UNANSWERED_REQUESTS_PER_SESSION,
            parameters: ParameterLimits::for_profile(profile),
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

    /// Replace [`Self::max_unanswered_requests_per_session`].
    #[must_use]
    pub const fn with_max_unanswered_requests_per_session(mut self, per_session: usize) -> Self {
        self.max_unanswered_requests_per_session = per_session;
        self
    }

    /// Replace [`Self::parameters`].
    #[must_use]
    pub const fn with_parameters(mut self, parameters: ParameterLimits) -> Self {
        self.parameters = parameters;
        self
    }

    /// Most unanswered requests on one connection, without the TEARDOWNs.
    pub(super) const fn max_unanswered_requests(&self) -> usize {
        let shares = self.max_sessions_per_connection.saturating_add(1);
        self.max_unanswered_requests_per_session
            .saturating_mul(shares)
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
            (
                self.max_unanswered_requests_per_session,
                "max_unanswered_requests_per_session",
            ),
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
/// RFC 7826 §10.3 lets a server close a connection whose message is not completed in a reasonable time
/// and sets no number. 300 seconds takes the largest message any profile reads (256 KiB, the headend's
/// `max_message_bytes`) at 1 KiB/s (8 kbit/s, a slow but real link): 256 seconds, rounded up.
const MESSAGE_LIMIT_RFC7826: Duration = Duration::from_secs(300);
/// RFC 7826 §10.3: a server waits at least 10 seconds after the TEARDOWN of the last session before it
/// closes the connection.
const LINGER_RFC7826: Duration = Duration::from_secs(10);

/// RFC 7826 §10.4: a requester waits at least 10 seconds for a response.
const RESPONSE_TIMEOUT_RFC7826: Duration = Duration::from_secs(10);
/// RFC 7826 has no bound for a client that puts an answer off, by 100 (Continue) or by keeping the server
/// from reading it. This is the time after which §18.49 lets a server give up a session.
const RESPONSE_LIMIT_RFC7826: Duration = DEFAULT_SESSION_TIMEOUT;
/// RFC 7826 §10.5: the timeout is all that the server waits for a sign of life. It has no grace.
const SESSION_GRACE_RFC7826: Duration = Duration::ZERO;

/// How long a [`Server`](super::Server) waits.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct Rtsp2ServerTimings {
    /// How long a request may wait for its answer before a 100 (Continue), and between two of them.
    pub continue_interval: Duration,
    /// How long the next part of a message may take before the connection is closed.
    pub message_timeout: Duration,
    /// How long one message may take from its first byte to its last on a connection that has no
    /// session (RFC 7826 §10.3: "completion of a message"), whatever the pace of its pieces. A
    /// connection with a session keeps `message_timeout` alone. It should allow the largest message
    /// the limits admit at the slowest pace the host serves: the preset assumes 1 KiB/s for 256 KiB.
    pub message_limit: Duration,
    /// How long a connection that has no session may go without a request that is let in before it
    /// is closed (RFC 7826 §10.3), counted from the connection or its last such request, not from
    /// its last byte. A message that is half received is not timed by this but by
    /// [`message_timeout`](Self::message_timeout) between its pieces.
    pub linger: Duration,
    /// How long the client may take to answer a request of the server, from when the host
    /// [took it to write it](super::Server::poll), or to follow an interim answer
    /// to a PLAY_NOTIFY up.
    pub response_timeout: Duration,
    /// How long the answer to a request of the server may take in all, from when the host asked for it.
    /// `response_timeout` begins again with an interim answer to a PLAY_NOTIFY and does not go on while
    /// the reading is stopped, and a client can bring about both. This goes on whatever happens.
    pub response_limit: Duration,
    /// How much longer than its timeout a session is kept without a sign of life, for one that was sent
    /// in time and is late. It may be zero.
    pub session_grace: Duration,
}

impl Rtsp2ServerTimings {
    /// The values RFC 7826 §10.3, §10.4 and §10.5 give.
    #[must_use]
    pub const fn rfc7826() -> Self {
        Self {
            continue_interval: CONTINUE_INTERVAL_RFC7826,
            message_timeout: MESSAGE_TIMEOUT_RFC7826,
            message_limit: MESSAGE_LIMIT_RFC7826,
            linger: LINGER_RFC7826,
            response_timeout: RESPONSE_TIMEOUT_RFC7826,
            response_limit: RESPONSE_LIMIT_RFC7826,
            session_grace: SESSION_GRACE_RFC7826,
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

    /// Replace [`Self::message_limit`].
    #[must_use]
    pub const fn with_message_limit(mut self, message_limit: Duration) -> Self {
        self.message_limit = message_limit;
        self
    }

    /// Replace [`Self::linger`].
    #[must_use]
    pub const fn with_linger(mut self, linger: Duration) -> Self {
        self.linger = linger;
        self
    }

    /// Replace [`Self::response_timeout`]. RFC 7826 §10.4 asks for more than 10 seconds on a slow network.
    #[must_use]
    pub const fn with_response_timeout(mut self, response_timeout: Duration) -> Self {
        self.response_timeout = response_timeout;
        self
    }

    /// Replace [`Self::response_limit`].
    #[must_use]
    pub const fn with_response_limit(mut self, response_limit: Duration) -> Self {
        self.response_limit = response_limit;
        self
    }

    /// Replace [`Self::session_grace`].
    #[must_use]
    pub const fn with_session_grace(mut self, session_grace: Duration) -> Self {
        self.session_grace = session_grace;
        self
    }

    fn validate(&self) -> crate::Result<()> {
        let times = [
            (self.continue_interval, "continue_interval"),
            (self.message_timeout, "message_timeout"),
            (self.message_limit, "message_limit"),
            (self.linger, "linger"),
            (self.response_timeout, "response_timeout"),
            (self.response_limit, "response_limit"),
        ];
        match times.into_iter().find(|(time, _)| time.is_zero()) {
            Some((_, field)) => Err(crate::Error::InvalidLimits { field }),
            None => Ok(()),
        }
    }
}

/// From where a session may be used by whoever knows its identifier.
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SessionAccess {
    /// From any address, as a client that moves needs (RFC 7826 §13.3.1).
    AnyAddress,
    /// From the IP address that made it, any port. Clients behind one address translator share it.
    SameAddress,
}

impl SessionAccess {
    /// A short label.
    #[must_use]
    pub const fn name(&self) -> &'static str {
        match self {
            Self::AnyAddress => "any address",
            Self::SameAddress => "same address",
        }
    }
}

broadcast_core::impl_spec_display!(SessionAccess);

type Entropy = Box<dyn FnMut(&mut [u8]) -> crate::Result<()> + Send + Sync>;

/// The configuration of a [`Server`](super::Server).
pub struct ServerConfig {
    pub(super) limits: Rtsp2ServerLimits,
    pub(super) timings: Rtsp2ServerTimings,
    pub(super) server_header: String,
    pub(super) session_timeout: Option<DeltaSeconds>,
    pub(super) supported: Supported,
    pub(super) verifier: Option<Verifier>,
    pub(super) session_access: SessionAccess,
    pub(super) entropy: Entropy,
    pub(super) first_cseq: CSeq,
}

impl fmt::Debug for ServerConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ServerConfig")
            .field("limits", &self.limits)
            .field("timings", &self.timings)
            .field("server_header", &self.server_header)
            .field("session_timeout", &self.session_timeout)
            .field("supported", &self.supported)
            .field("session_access", &self.session_access)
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
            supported: Supported::new([FeatureTag::PlayBasic])?,
            verifier: None,
            session_access: SessionAccess::AnyAddress,
            entropy: Box::new(|bytes| {
                getrandom::fill(bytes).map_err(|_| crate::Error::RandomSource)
            }),
            first_cseq: CSeq::FIRST,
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

    /// The features the server has besides `play.basic`, which stands for the setup and the control of
    /// playback (RFC 7826 §11.1) and is always there: what `Supported` is answered with, and what a
    /// client may `Require` without getting a 551.
    ///
    /// With `play.scale` and `play.speed` a [`PlayAnswer`](super::PlayAnswer) has to tell the value in
    /// use when the client asks for one, and `setup.rtp.rtcp.mux` lets transports with `RTCP-mux`
    /// through.
    #[must_use]
    pub fn with_supported(mut self, supported: Supported) -> Self {
        self.supported = supported.including(FeatureTag::PlayBasic);
        self
    }

    /// Who may use the server. Every request has to pass, except one that cannot be read (400) or is
    /// in another version (505). Basic and Bearer are accepted over TLS only (RFC 7826 §19.1): on
    /// other connections such a server answers 403.
    ///
    /// A session then belongs to the user who made it ([`Verifier::user`]): to everybody else it is not
    /// there, 454. Only `Forwarded` tells users apart: Basic and Digest have one account, and a Bearer
    /// token or a signed URL names nobody, so that all who pass with one of those are the same user.
    #[must_use]
    pub fn with_verifier(mut self, verifier: Verifier) -> Self {
        self.verifier = Some(verifier);
        self
    }

    /// From where a session may be used, any address unless set. A request from elsewhere gets 454, as
    /// for a session that is not there.
    #[must_use]
    pub const fn with_session_access(mut self, access: SessionAccess) -> Self {
        self.session_access = access;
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

    /// The `CSeq` of the first request to the client on each connection, 0 unless set.
    #[must_use]
    pub const fn with_first_cseq(mut self, first: CSeq) -> Self {
        self.first_cseq = first;
        self
    }

    /// How long a session lasts without a sign of life.
    pub(super) fn session_lifetime(&self) -> Duration {
        let timeout = self.session_timeout.map(DeltaSeconds::as_duration);
        let timeout = timeout.unwrap_or(DEFAULT_SESSION_TIMEOUT);
        timeout.saturating_add(self.timings.session_grace)
    }

    pub(super) fn has(&self, feature: &FeatureTag) -> bool {
        self.supported.tags().contains(feature)
    }
}
