//! What the server asks of its host and tells it.

use core::fmt;
use core::net::SocketAddr;

use broadcast_core::damage::Damage;
use url::Url;

use super::answer::AnswerError;
use super::request::{ServerMethod, ServerRequestError};
use crate::client::RequestBytes;
use crate::interleaved::InterleavedFrame;
use crate::v2::{
    AcceptRanges, Conditions, HeaderFault, HeaderName, ParameterName, RangeFormat, Scale,
    SeekStyle, SessionEnd, SessionState, Speed, TextParameters, TimeRange, TransportSpec,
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

number!(
    /// A request of the server to a client, never used for another. It is not the `CSeq`, of which each
    /// connection has its own.
    ServerRequestId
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
        /// The versions of the description that the client has.
        conditions: Conditions,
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
        /// The versions of the presentation it is for. When the answer has another one, the engine refuses
        /// the SETUP with 412 or 304 and [`ServerEvent::Cancelled`] follows: nothing was set up.
        conditions: Conditions,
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
    /// GET_PARAMETER for values. Answer with a [`ParameterAnswer`](super::ParameterAnswer), or with
    /// [`ErrorAnswer::parameters_not_understood`](super::ErrorAnswer::parameters_not_understood).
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
        /// The parameters whose values are wanted, from a body in `text/parameters` (RFC 7826 App. F).
        /// RFC 7826 defines none.
        parameters: Vec<ParameterName>,
        /// The versions of the answer that the client has.
        conditions: Conditions,
    },
    /// SET_PARAMETER with parameters. Set all of them and answer with a
    /// [`SetParameterAnswer`](super::SetParameterAnswer), or none and answer with
    /// [`ErrorAnswer::parameters_not_understood`](super::ErrorAnswer::parameters_not_understood) or
    /// [`ErrorAnswer::parameters_read_only`](super::ErrorAnswer::parameters_read_only) (RFC 7826
    /// §13.9). One without a body is a keep-alive, which the engine answers.
    #[non_exhaustive]
    SetParameter {
        /// What to answer.
        request: Ticket,
        /// Who asks.
        from: Requester,
        /// The session, if the client named one.
        session: Option<SessionHandle>,
        /// The URI.
        uri: RequestUri,
        /// The parameters, at least one, from a body in `text/parameters` (RFC 7826 App. F). One
        /// without a colon has no value.
        parameters: TextParameters,
    },
    /// The client has answered a request of the server.
    #[non_exhaustive]
    Answered {
        /// The request.
        request: ServerRequestId,
        /// The connection it was sent over.
        connection: ConnectionId,
        /// The session it was about, which may be over. `None` when it was about the connection.
        session: Option<SessionHandle>,
        /// Its method.
        method: ServerMethod,
        /// The final status. Only a 2xx says that the client did what it was asked: 501 is for a method
        /// it does not have, and is not to be tried again (RFC 7826 §13).
        status: StatusCode,
    },
    /// A request of the server has no answer, and is not sent again. Nobody knows whether the client has
    /// seen it.
    #[non_exhaustive]
    Unanswered {
        /// The request.
        request: ServerRequestId,
        /// The connection it was sent over.
        connection: ConnectionId,
        /// The session it was about, which may be over. `None` when it was about the connection.
        session: Option<SessionHandle>,
        /// Its method.
        method: ServerMethod,
        /// Why.
        reason: NoAnswer,
    },
    /// A request will not be answered by the host any more: its connection ended, or its session was
    /// forgotten. Or it was a SETUP whose [`Conditions`] the answer does not meet. Nothing it asked for
    /// has happened, so what the host prepared for it is to be undone.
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
    /// Something was passed over: a response that cannot be used, or that no request waits for, such as
    /// one that comes after [`ServerEvent::Unanswered`], or again. Or an answer is in RTSP/1.0, which is
    /// taken all the same and follows as [`ServerEvent::Answered`].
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
    /// The host has ended every session on it, and the client has answered or did not in time:
    /// [`Server::terminate_connection`](super::Server::terminate_connection).
    Terminated,
    /// The client was sent elsewhere at once, and has agreed or did not answer in time:
    /// [`Server::redirect_connection`](super::Server::redirect_connection).
    Redirected,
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
            Self::Terminated => "terminated",
            Self::Redirected => "redirected",
        }
    }
}

broadcast_core::impl_spec_display!(ConnectionEnd);

/// Why a request of the server has no answer.
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum NoAnswer {
    /// The client took longer than
    /// [`Rtsp2ServerTimings::response_timeout`](super::Rtsp2ServerTimings::response_timeout), or put the
    /// answer off for [`response_limit`](super::Rtsp2ServerTimings::response_limit). The
    /// connection goes on, except after a request that ends it.
    TimedOut,
    /// The connection ended.
    ConnectionEnded,
    /// The host did not take an immediate REDIRECT from [`Server::poll`](super::Server::poll) for the
    /// whole [`response_limit`](super::Rtsp2ServerTimings::response_limit), so it was taken back. Nothing
    /// has ended.
    NotWritten,
    /// A TEARDOWN whose answer nobody waits for any more, because more of them followed than
    /// [`Rtsp2ServerLimits::max_unanswered_requests_per_session`](super::Rtsp2ServerLimits::max_unanswered_requests_per_session)
    /// allows. The session it was about is over all the same.
    Displaced,
}

impl NoAnswer {
    /// A short label for the reason.
    #[must_use]
    pub const fn name(&self) -> &'static str {
        match self {
            Self::TimedOut => "timed out",
            Self::ConnectionEnded => "connection ended",
            Self::NotWritten => "not written",
            Self::Displaced => "displaced",
        }
    }
}

broadcast_core::impl_spec_display!(NoAnswer);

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
    /// There is no connection to send a request of this session over, or the client reads no more
    /// requests on it, or the session was made over TLS and is controlled over a connection without
    /// (RFC 7826 §19.3.1). Nothing was sent, and nothing will be (RFC 7826 §10.2).
    #[error("session {0} has no connection")]
    NoConnection(SessionHandle),
    /// A request for the whole connection, which has no TLS and controls a session that was made over
    /// TLS. What is about that session may only go over TLS (RFC 7826 §19.3.1).
    /// [`Server::forget`](super::Server::forget) ends it without telling the client, and
    /// [`Server::disconnect`](super::Server::disconnect) closes the connection and keeps it.
    #[error("session {0} was made over TLS, and its connection has none")]
    NeedsTls(SessionHandle),
    /// The server or the client is about to close the connection.
    #[error("connection {0} is ending")]
    ConnectionEnding(ConnectionId),
    /// A PLAY_NOTIFY outside of the Play state (RFC 7826 §13.5, App. B.4).
    #[error("session {0} does not play")]
    SessionNotPlaying(SessionHandle),
    /// The request has to have a `Date`, and the server has no clock (RFC 7826 §13.5.2, §13.5.3, §13.10):
    /// [`Server::set_wall_clock`](super::Server::set_wall_clock).
    #[error("the request needs the time of day")]
    NoWallClock,
    /// Every `CSeq` of the connection is used: only another connection helps.
    #[error("the CSeq numbers of connection {0} are used up")]
    NumbersUsedUp(ConnectionId),
    /// The request to the client cannot be built, or does not fit the session.
    #[error(transparent)]
    Request(#[from] ServerRequestError),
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
