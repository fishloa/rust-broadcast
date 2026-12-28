//! What the client asks of its host and tells it.

use core::fmt;
use std::sync::Arc;

use broadcast_core::damage::Damage;
use url::Url;

use super::answer::Answer;
use super::incoming::{Location, Notification, Redirect, ServerTeardown};
use crate::client::RequestBytes;
use crate::interleaved::InterleavedFrame;
use crate::v2::state::{Refusal, SessionState};
use crate::v2::value::Veiled;
use crate::{Method, StatusCode};

/// A request the caller made, for as long as the [`Client`](super::Client) lives. A request that is
/// sent again to answer a 401 keeps it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct RequestId(pub(super) u64);

impl RequestId {
    /// The number, counted from 0.
    #[must_use]
    pub const fn get(self) -> u64 {
        self.0
    }
}

impl fmt::Display for RequestId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0)
    }
}

/// A session of one [`Client`](super::Client). It exists before the server has given the session an
/// identifier, and is never used for another session.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct SessionKey(pub(super) u64);

impl SessionKey {
    /// The number, counted from 0.
    #[must_use]
    pub const fn get(self) -> u64 {
        self.0
    }
}

impl fmt::Display for SessionKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0)
    }
}

/// What the host does next, in order. All of it is about the connection of the last
/// [`on_connected`](super::Client::on_connected). It is [`broadcast_net::connection::Action`] with
/// [`RequestBytes`] as its bytes, so a host drives the client as it drives any engine of the
/// engine contract; `Debug` of the bytes prints only their number, since they may hold
/// credentials.
pub type Action = broadcast_net::connection::Action<RequestBytes>;

/// Something that happened.
#[non_exhaustive]
#[derive(Debug)]
pub enum Event {
    /// The final answer to a request, whatever its status.
    #[non_exhaustive]
    Response {
        /// The request.
        request: RequestId,
        /// The session it was made in.
        session: Option<SessionKey>,
        /// Its method.
        method: Method,
        /// The answer.
        answer: Box<Answer>,
    },
    /// The server is still working on a request (1xx). The final answer follows.
    #[non_exhaustive]
    Interim {
        /// The request.
        request: RequestId,
        /// The status.
        status: StatusCode,
    },
    /// The connection ended before a request was answered. The server may have carried it out. It is
    /// not sent again (RFC 7826 §10.1).
    #[non_exhaustive]
    Lost {
        /// The request.
        request: RequestId,
        /// The session it was made in.
        session: Option<SessionKey>,
        /// Its method.
        method: Method,
    },
    /// The answer to a request came from an RTSP 1.0 server. The request had no effect. One to the
    /// client's own keep-alive is an [`Event::KeepAliveRefused`].
    #[non_exhaustive]
    AnsweredInRtsp1 {
        /// The request.
        request: RequestId,
        /// The status.
        status: StatusCode,
    },
    /// A session is over, and its key is not valid any more.
    #[non_exhaustive]
    SessionEnded {
        /// The session.
        session: SessionKey,
        /// Why.
        reason: SessionEnd,
        /// Where a redirection leads, if the server said; see [`Location`] for the credentials it may hold.
        location: Option<Box<Location>>,
    },
    /// The server refused the request that keeps a session alive, so the session may time out.
    #[non_exhaustive]
    KeepAliveRefused {
        /// The session.
        session: SessionKey,
        /// The status.
        status: StatusCode,
    },
    /// The client could not send the request that keeps a session alive, so the session may time
    /// out. Told once for each attempt that failed.
    #[non_exhaustive]
    KeepAliveNotSent {
        /// The session.
        session: SessionKey,
        /// What refused the request: the numbers of the connection are used up, or it cannot be
        /// written. Not a mistake of the server.
        error: Box<ClientError>,
    },
    /// The server wants credentials and the client has some, but does not send them. The 401 follows
    /// as [`Event::Response`].
    #[non_exhaustive]
    CredentialsWithheld {
        /// The request.
        request: RequestId,
        /// Why.
        reason: Withheld,
    },
    /// The server sent a PLAY_NOTIFY (RFC 7826 §13.5). The session stays in
    /// [`SessionState::Play`], whatever has ended.
    #[non_exhaustive]
    Notified {
        /// The session.
        session: SessionKey,
        /// What it says.
        notification: Box<Notification>,
    },
    /// The server sent a REDIRECT (RFC 7826 §13.10). The client does not follow it. When it
    /// [takes effect](Redirect::due), each session it is about ends with
    /// [`SessionEnd::Redirected`]. Another one, for the same session or for the connection, takes its
    /// place.
    ///
    /// Once a redirection has taken effect the connection is on its way out: it is closed
    /// ([`Disconnect::Redirected`]) as soon as no request waits and no session of it is left, however
    /// much later the last one goes, and so is the answer to a TEARDOWN of that last session. RFC 7826
    /// §10.3 would let a host set up another session on the connection in between; to do that, set
    /// it up before the last one ends, or connect again.
    #[non_exhaustive]
    Redirected {
        /// The session, or `None` for the connection and every session on it.
        session: Option<SessionKey>,
        /// Where to, when and why.
        redirect: Box<Redirect>,
    },
    /// The server sent a TEARDOWN (RFC 7826 §13.7.2). An [`Event::SessionEnded`] follows for each
    /// session.
    #[non_exhaustive]
    TornDownByServer {
        /// The session, or `None` for the connection and every session on it.
        session: Option<SessionKey>,
        /// Why.
        teardown: Box<ServerTeardown>,
    },
    /// The connection is over, whoever ended it; [`Action::Close`] says so to the host. This is
    /// the last event of that connection.
    Disconnected(Disconnect),
    /// One `$` frame (RFC 7826 §14).
    #[non_exhaustive]
    Media {
        /// The frame.
        frame: InterleavedFrame,
        /// Whose it is, as things were when it arrived. `None` for a channel that was not in use.
        owner: Option<ChannelOwner>,
    },
    /// Something was left out or passed over. The reports about an answer come before it.
    Damage(Box<Damage>),
}

/// Why a session ended.
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SessionEnd {
    /// The client tore it down.
    TornDown,
    /// The server does not know it: 454 (RFC 7826 §17.4.18).
    NotFound,
    /// The server sent a TEARDOWN (RFC 7826 §13.7.2).
    TerminatedByServer,
    /// The client gave no sign of life for the session timeout (RFC 7826 §10.5). Only a server tells
    /// this: a client learns of it as [`NotFound`](Self::NotFound).
    TimedOut,
    /// The server sent a REDIRECT, or answered a request in the session with a redirection. After a
    /// REDIRECT without a time the server has ended the session itself. Otherwise the client tears it down as a whole
    /// (RFC 7826 §17.3): by the aggregate control URI if a request with it has succeeded, else stream
    /// by stream, each after the answer to the one before. What the connection does not live to see is
    /// left to the server's timeout.
    Redirected,
}

impl SessionEnd {
    /// A short label for the reason.
    #[must_use]
    pub const fn name(&self) -> &'static str {
        match self {
            Self::TornDown => "torn down",
            Self::NotFound => "session not found",
            Self::TerminatedByServer => "terminated by the server",
            Self::TimedOut => "timed out",
            Self::Redirected => "redirected",
        }
    }
}

broadcast_core::impl_spec_display!(SessionEnd);

/// Why credentials were not sent.
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Withheld {
    /// The server asked for a scheme that gives the secret away, on a connection without TLS
    /// (RFC 7826 §19.1 for Basic, RFC 6750 §5.3 for Bearer).
    InsecureConnection,
    /// There is no challenge, or none that these credentials can answer.
    UnusableChallenge,
}

impl Withheld {
    /// A short label for the reason.
    #[must_use]
    pub const fn name(&self) -> &'static str {
        match self {
            Self::InsecureConnection => "connection without TLS",
            Self::UnusableChallenge => "unusable challenge",
        }
    }
}

broadcast_core::impl_spec_display!(Withheld);

/// Why a connection ended.
#[non_exhaustive]
#[derive(Debug)]
pub enum Disconnect {
    /// A request was not answered within the response timeout (RFC 7826 §10.4).
    Unresponsive,
    /// The server announced `Connection: close` (RFC 7826 §18.12).
    ServerCloses,
    /// The server ended every session of the connection (RFC 7826 §13.7.2).
    ServerTerminates,
    /// The server redirected the connection, or every session on it, and no request waits for an
    /// answer any more (RFC 7826 §13.10).
    Redirected,
    /// What the server sent cannot be parsed or followed: a message the codec refuses, or a
    /// received stream that cannot be read any more. A head, a message or a backlog over the
    /// caller's limit is [`Disconnect::Limit`], not this.
    Unreadable(Box<crate::Error>),
    /// The caller's damage policy refused a report. The connection ends and the report is here.
    Damage(Box<broadcast_core::damage::Damage>),
    /// The server exceeded a limit the caller set: a head, a message or an inbound backlog over
    /// its cap, or more requests than the caller lets wait unanswered
    /// ([`Rtsp2Limits::max_unwritten_answers_per_session`](crate::v2::Rtsp2Limits::max_unwritten_answers_per_session),
    /// RFC 7826 §10.2). The name of the limit is in [`LimitExceeded::what`](broadcast_core::error::LimitExceeded::what).
    Limit(Box<broadcast_core::error::LimitExceeded>),
    /// The host said that the connection ended (a read of zero bytes, a reset):
    /// [`Client::on_closed`](super::Client::on_closed).
    Closed,
}

impl Disconnect {
    /// A short label for the reason.
    #[must_use]
    pub const fn name(&self) -> &'static str {
        match self {
            Self::Unresponsive => "server unresponsive",
            Self::ServerCloses => "server closes",
            Self::ServerTerminates => "server ends every session",
            Self::Redirected => "redirected",
            Self::Unreadable(_) => "unreadable message",
            Self::Damage(_) => "report refused",
            Self::Limit(_) => "limit exceeded",
            Self::Closed => "connection closed",
        }
    }
}

broadcast_core::impl_spec_display!(Disconnect);

/// What a call to the client was refused for: a mistake of the caller. What the server, the
/// network or the time does is never an error here: it is an [`Event`].
#[non_exhaustive]
#[derive(Debug, thiserror::Error)]
pub enum ClientError {
    /// There is no connection.
    #[error("not connected")]
    NotConnected,
    /// There is a connection already.
    #[error("already connected")]
    AlreadyConnected,
    /// The connection has no TLS, and the server URL is `rtsps` (RFC 7826 §19.2) or there is a session
    /// that was made over TLS (§19.3.1). Without the latter
    /// ([`Client::forget`](super::Client::forget)) another connection will do.
    #[error("the server or one of the sessions needs a TLS connection")]
    TlsRequired,
    /// The session ended or belongs to another client.
    #[error("no session {0}")]
    UnknownSession(SessionKey),
    /// The session has no identifier yet and was not opened for pipelining.
    #[error("the session identifier is not known yet")]
    SessionIdPending,
    /// A TEARDOWN is on its way that may have ended the session when a SETUP arrives. The server would
    /// make a new session of it, which nobody would know. Wait for the answer to the TEARDOWN.
    #[error("the session may be ending")]
    SessionEnding,
    /// The session cannot be in a state that allows the method (RFC 7826 App. B), counting on every
    /// request sent so far to succeed.
    #[error("{method} in state {state}: {refusal}")]
    #[non_exhaustive]
    NotAllowed {
        /// The method.
        method: Method,
        /// The state the session will be in.
        state: SessionState,
        /// What is wrong.
        refusal: Refusal,
    },
    /// A URI is not `rtsp` or `rtsps` with a host.
    #[error("not an RTSP URI with a host")]
    NotAnRtspUri,
    /// A request URI names a server other than the one of this client.
    #[error("the request URI names another server")]
    AnotherServer,
    /// Every number of one connection is used: open a new one.
    #[error("{0} numbers are used up on this connection")]
    NumbersUsedUp(&'static str),
    /// One of the caller's limits is reached.
    #[error(transparent)]
    Limit(#[from] broadcast_core::error::LimitExceeded),
    /// A value cannot be written in a header.
    #[error("invalid header value")]
    Header(#[from] crate::v2::HeaderFault),
    /// Any other failure.
    #[error(transparent)]
    Engine(#[from] crate::Error),
}

/// Whose media comes on an interleaved channel.
#[derive(Clone, PartialEq, Eq)]
pub struct ChannelOwner {
    pub(super) session: SessionKey,
    pub(super) uri: Arc<Url>,
}

impl core::fmt::Debug for ChannelOwner {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("ChannelOwner")
            .field("session", &self.session)
            .field("uri", &Veiled(Url::clone(&self.uri)))
            .finish()
    }
}

impl ChannelOwner {
    /// The session.
    #[must_use]
    pub const fn session(&self) -> SessionKey {
        self.session
    }

    /// The URI the stream was set up with.
    #[must_use]
    pub fn uri(&self) -> &Url {
        &self.uri
    }
}
