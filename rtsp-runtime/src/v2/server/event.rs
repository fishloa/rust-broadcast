//! What the server asks of its host and tells it.

use core::fmt;
use core::net::SocketAddr;

use broadcast_core::damage::Damage;
use url::Url;

use super::answer::AnswerError;
use crate::client::RequestBytes;
use crate::interleaved::InterleavedFrame;
use crate::v2::{
    AcceptRanges, HeaderFault, HeaderName, RangeFormat, Scale, SeekStyle, SessionEnd, SessionState,
    Speed, TimeRange, TransportSpec,
};
use crate::{Method, StatusCode};

macro_rules! number {
    ($(#[$doc:meta])* $ty:ident) => {
        $(#[$doc])*
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
        pub struct $ty(pub(super) u64);

        impl $ty {
            /// The number.
            #[must_use]
            pub const fn get(self) -> u64 {
                self.0
            }
        }

        impl fmt::Display for $ty {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                write!(f, "{}", self.0)
            }
        }
    };
}

number!(
    /// A connection, by the number the host gives it in [`Server::on_accept`](super::Server::on_accept).
    ConnectionId
);

impl ConnectionId {
    /// The connection the host calls `number`. A number may be used again once the connection is
    /// over.
    #[must_use]
    pub const fn new(number: u64) -> Self {
        Self(number)
    }
}

number!(
    /// A session of one [`Server`](super::Server), never used for another. It is not the identifier on
    /// the wire, which is a secret: [`Server::session_id`](super::Server::session_id).
    SessionHandle
);

number!(
    /// One media stream of one session, never used for another. A stream keeps it when its transport
    /// changes.
    StreamHandle
);

/// A request that waits for the host's answer: [`Server::respond`](super::Server::respond).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Ticket {
    pub(super) connection: ConnectionId,
    pub(super) number: u64,
}

impl Ticket {
    /// The connection it came over.
    #[must_use]
    pub const fn connection(self) -> ConnectionId {
        self.connection
    }
}

/// Who sent a request.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Requester {
    pub(super) peer: SocketAddr,
    pub(super) user: Option<String>,
}

impl Requester {
    /// The address the connection came from.
    #[must_use]
    pub const fn peer(&self) -> SocketAddr {
        self.peer
    }

    /// The user that [`ServerConfig::with_verifier`](super::ServerConfig::with_verifier) has verified.
    /// `None` without a verifier, and with one whose scheme names nobody
    /// ([`Verifier::user`](broadcast_auth::Verifier::user)).
    #[must_use]
    pub fn user(&self) -> Option<&str> {
        self.user.as_deref()
    }
}

/// The URI of a request, without user information and fragment.
///
/// [`Deref`](core::ops::Deref) gives all of it. `Debug` hides the query, which only the host can read
/// and which may hold a secret, such as the signature of a signed URL.
#[derive(Clone, PartialEq, Eq, Hash)]
pub struct RequestUri(pub(super) Url);

impl RequestUri {
    /// The URI, with its query.
    #[must_use]
    pub const fn url(&self) -> &Url {
        &self.0
    }

    /// The URI, with its query.
    #[must_use]
    pub fn into_url(self) -> Url {
        self.0
    }
}

impl core::ops::Deref for RequestUri {
    type Target = Url;

    fn deref(&self) -> &Url {
        &self.0
    }
}

impl fmt::Debug for RequestUri {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        const HIDDEN: &str = "redacted";
        let mut shown = self.0.clone();
        if shown.query().is_some() {
            shown.set_query(Some(HIDDEN));
        }
        f.debug_tuple("RequestUri").field(&shown.as_str()).finish()
    }
}

/// What the host does next, in order.
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ServerAction {
    /// Write these bytes, whole and in order. `Debug` prints only their number, since they may hold a
    /// session identifier.
    #[non_exhaustive]
    Write {
        /// To this connection.
        connection: ConnectionId,
        /// The bytes.
        bytes: RequestBytes,
    },
    /// Read nothing more from the connection: the server holds as many bytes of it as
    /// [`max_inbound_bytes`](crate::RtspLimits::max_inbound_bytes) allows, and what is in them has to
    /// wait. What was read already may still be given to the server.
    StopReading(ConnectionId),
    /// Read from the connection again.
    ResumeReading(ConnectionId),
    /// Close the connection. It is over for the server: do not call
    /// [`on_closed`](super::Server::on_closed) for it.
    Close(ConnectionId),
}

/// Something that happened, or a request to answer. The host answers each [`Ticket`] once.
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq)]
pub enum ServerEvent {
    /// OPTIONS about a resource. One about the server the engine answers itself. Answer with an
    /// [`OptionsAnswer`](super::OptionsAnswer), or say that there is no such resource.
    #[non_exhaustive]
    Options {
        /// What to answer.
        request: Ticket,
        /// Who asks.
        from: Requester,
        /// The resource.
        uri: RequestUri,
    },
    /// DESCRIBE. Answer with a [`DescribeAnswer`](super::DescribeAnswer).
    #[non_exhaustive]
    Describe {
        /// What to answer.
        request: Ticket,
        /// Who asks.
        from: Requester,
        /// The resource.
        uri: RequestUri,
        /// The media types the client can read, as it wrote them; any without. 406 is the answer when
        /// there is none of them (RFC 7826 §18.1).
        accept: Option<String>,
    },
    /// SETUP, for a new stream or a new transport of an old one. Answer with a
    /// [`SetupAnswer`](super::SetupAnswer).
    #[non_exhaustive]
    Setup {
        /// What to answer.
        request: Ticket,
        /// Who asks.
        from: Requester,
        /// The session. It exists once the answer to the first SETUP was a success.
        session: SessionHandle,
        /// The stream, likewise.
        stream: StreamHandle,
        /// The URI of the stream.
        uri: RequestUri,
        /// `None` when the stream is new. Otherwise its transport is to change, in this state. A server
        /// that does not do that answers 455 (RFC 7826 §13.3.1).
        change: Option<SessionState>,
        /// What the client offers and the engine lets through, the preferred one first, at least one.
        /// Interleaved channels are free on this connection, and a unicast destination has the address
        /// of the client. A multicast destination is what the client wrote: check that the media may go
        /// there (§21.2.1).
        offers: Vec<TransportSpec>,
        /// The time formats the client can read.
        accept_ranges: AcceptRanges,
    },
    /// PLAY, to start or to change what is played. Answer with a [`PlayAnswer`](super::PlayAnswer), or
    /// a [`PlayErrorAnswer`](super::PlayErrorAnswer).
    #[non_exhaustive]
    Play {
        /// What to answer.
        request: Ticket,
        /// Who asks.
        from: Requester,
        /// The session.
        session: SessionHandle,
        /// The state it is in.
        state: SessionState,
        /// The range. `None` is from the pause point to the end; no start is from the current point.
        range: Option<TimeRange>,
        /// The format the `Range` of the answer should have. It must when the request has a range.
        format: RangeFormat,
        /// How to find the start. One the host does not know is to be ignored.
        seek_style: Option<SeekStyle>,
        /// The scale asked for.
        scale: Option<Scale>,
        /// The speed asked for.
        speed: Option<Speed>,
    },
    /// The engine refuses a PLAY, and the client is to be told where the session stands. Answer with a
    /// [`Position`](super::Position).
    #[non_exhaustive]
    PlayRefused {
        /// What to answer.
        request: Ticket,
        /// Who asks.
        from: Requester,
        /// The session.
        session: SessionHandle,
        /// The state it is in, and stays in.
        state: SessionState,
        /// What the client will be told.
        status: StatusCode,
        /// The format the `Range` of the position should have.
        format: RangeFormat,
        /// The formats it may have: those of the media that the client can read.
        formats: AcceptRanges,
    },
    /// PAUSE. Answer with a [`PauseAnswer`](super::PauseAnswer).
    #[non_exhaustive]
    Pause {
        /// What to answer.
        request: Ticket,
        /// Who asks.
        from: Requester,
        /// The session.
        session: SessionHandle,
        /// The state it is in: in Ready it stays paused where it is.
        state: SessionState,
        /// The format the `Range` of the answer should have.
        format: RangeFormat,
    },
    /// GET_PARAMETER for the values of headers. Answer with a
    /// [`ParameterAnswer`](super::ParameterAnswer).
    #[non_exhaustive]
    GetParameter {
        /// What to answer.
        request: Ticket,
        /// Who asks.
        from: Requester,
        /// The session, if the client named one.
        session: Option<SessionHandle>,
        /// The URI.
        uri: RequestUri,
        /// The headers whose values are wanted.
        queries: Vec<HeaderName>,
        /// The format a `Range` is wanted in, or should have. `None` when the client names neither a
        /// format nor a session.
        format: Option<RangeFormat>,
    },
    /// A request will not be answered by the host any more: its connection ended, or its session was
    /// forgotten. Nothing it asked for has happened, so what the host prepared for it is to be undone.
    Cancelled(Ticket),
    /// The client took one stream out of a session, which goes on. The stream does not play.
    #[non_exhaustive]
    StreamRemoved {
        /// The session.
        session: SessionHandle,
        /// The stream.
        stream: StreamHandle,
    },
    /// The connection that carried the media of a stream is over. The session is as it was, and a
    /// SETUP over another connection gives the stream a new transport.
    #[non_exhaustive]
    StreamDetached {
        /// The session.
        session: SessionHandle,
        /// The stream.
        stream: StreamHandle,
    },
    /// A session is over: stop its media at once.
    #[non_exhaustive]
    SessionEnded {
        /// The session.
        session: SessionHandle,
        /// Why.
        reason: SessionEnd,
    },
    /// A request that the engine refused. RFC 7826 §18.54 wants the attempts that get a 463 logged.
    #[non_exhaustive]
    Refused {
        /// Where it came from.
        connection: ConnectionId,
        /// The address of the client.
        peer: SocketAddr,
        /// Its method, if it could be read.
        method: Option<Method>,
        /// The answer.
        status: StatusCode,
    },
    /// One `$` frame from the client (RFC 7826 §14): RTCP, as far as it is defined.
    #[non_exhaustive]
    Media {
        /// Where it came from.
        connection: ConnectionId,
        /// The frame.
        frame: InterleavedFrame,
        /// Whose channel it is. `None` for one that is not in use.
        stream: Option<StreamHandle>,
    },
    /// The server closes a connection: [`ServerAction::Close`] says so to the host.
    #[non_exhaustive]
    Disconnected {
        /// The connection.
        connection: ConnectionId,
        /// Why.
        reason: ConnectionEnd,
    },
    /// Something was passed over: a response that no request waits for.
    #[non_exhaustive]
    Damage {
        /// Where it came from.
        connection: ConnectionId,
        /// The report.
        damage: Box<Damage>,
    },
}

/// Why the server closes a connection.
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ConnectionEnd {
    /// What was received cannot be followed any more. It was answered with a 4xx or a 505.
    Unreadable,
    /// The next part of a message did not come (RFC 7826 §10.3).
    Incomplete,
    /// It had no session and was silent (RFC 7826 §10.3).
    Idle,
    /// The client sent `Connection: close` (RFC 7826 §18.12).
    ClientCloses,
    /// The host went on reading after [`ServerAction::StopReading`], until the server held twice what
    /// it may.
    Overrun,
    /// The host asked for it: [`Server::disconnect`](super::Server::disconnect).
    Host,
}

impl ConnectionEnd {
    /// A short label for the reason.
    #[must_use]
    pub const fn name(&self) -> &'static str {
        match self {
            Self::Unreadable => "unreadable",
            Self::Incomplete => "incomplete message",
            Self::Idle => "idle",
            Self::ClientCloses => "client closes",
            Self::Overrun => "overrun",
            Self::Host => "host",
        }
    }
}

broadcast_core::impl_spec_display!(ConnectionEnd);

/// What a call to the server was refused for. Nothing has changed.
#[non_exhaustive]
#[derive(Debug, thiserror::Error)]
pub enum ServerError {
    /// The connection is over, or was never accepted.
    #[error("no connection {0}")]
    UnknownConnection(ConnectionId),
    /// The number belongs to a connection that is not over.
    #[error("connection {0} exists")]
    ConnectionInUse(ConnectionId),
    /// The request was answered or cancelled.
    #[error("no request waits for this answer")]
    UnknownRequest(Ticket),
    /// The session is over, or its first SETUP was never answered.
    #[error("no session {0}")]
    UnknownSession(SessionHandle),
    /// The stream is over, or its first SETUP was never answered.
    #[error("no stream {0}")]
    UnknownStream(StreamHandle),
    /// The stream has no such channel: it is not interleaved, its connection ended, or RTCP is not
    /// used.
    #[error("stream {0} has no such channel")]
    NoChannel(StreamHandle),
    /// RTP outside of the Play state.
    #[error("stream {0} does not play")]
    NotPlaying(StreamHandle),
    /// One of the caller's limits is reached.
    #[error(transparent)]
    Limit(#[from] broadcast_core::error::LimitExceeded),
    /// The answer does not fit the request, which still waits for one.
    #[error(transparent)]
    Answer(#[from] AnswerError),
    /// A value cannot be written in a header.
    #[error("invalid header value")]
    Header(#[from] HeaderFault),
    /// Any other failure.
    #[error(transparent)]
    Engine(#[from] crate::Error),
}
