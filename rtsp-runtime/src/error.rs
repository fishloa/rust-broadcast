//! Error types for the RTSP session engine.
//!
//! Structured [`thiserror`] errors covering the failure surface of the sans-IO
//! engine: RTSP message parse/serialize, state-machine violations (RFC 2326
//! Appendix A — see `private/specs-verified/rtp/rtsp-runtime/state-machines.md`),
//! CSeq correlation, missing/invalid `Session`, `Transport` header parsing
//! (§12.39 — `private/specs-verified/rtp/rtsp-runtime/transport-header.md`),
//! interleaved framing (§10.12 — `private/specs-verified/rtp/rtsp-runtime/interleaved-framing.md`),
//! and authentication (§14 — `private/specs-verified/rtp/rtsp-runtime/auth.md`).

use crate::Method;
use crate::StatusCode;
use crate::state::SessionState;

/// Result alias for the engine's fallible operations.
pub type Result<T> = core::result::Result<T, Error>;

/// A caller-supplied header value, rejected when it holds a control character
/// that would forge a header or a header terminator once serialized
/// (RFC 2326 §15.1 `qdtext` excludes CTLs). `header` names the field.
pub(crate) fn header_value(value: &str, header: &'static str) -> Result<String> {
    if crate::lex::has_ctl(value) {
        return Err(Error::HeaderSerialize(HeaderSerializeError::ControlChar(
            format!("{header} header value contains a control character"),
        )));
    }
    Ok(value.to_string())
}

/// Errors produced by the RTSP session engine.
#[non_exhaustive]
#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// The caller's [`broadcast_core::damage::DamagePolicy`] refused a damage
    /// report: the session ends with the same report inside this error.
    #[error(transparent)]
    Damage(#[from] broadcast_core::damage::DamageError),

    /// The interleaved RTP send pacer refused the frame: an empty frame, or a
    /// send clock (DTS) behind the previous frame's.
    #[cfg(feature = "tokio")]
    #[error(transparent)]
    Pacing(#[from] buffering_runtime::pacer::RtpSendError),

    /// The OS random source failed while a `Session` id was being allocated; the request is not
    /// answered, since a predictable id would let another client take the session over.
    #[error("the OS random source is unavailable")]
    RandomSource,

    /// A `Session` header's id token is not the 16 hex digits a
    /// [`SessionId`](crate::SessionId) renders (RFC 2326 §3.4).
    #[error("malformed session id {text:?}: 16 hex digits expected")]
    #[non_exhaustive]
    SessionIdParse {
        /// The rejected id token.
        text: String,
    },

    /// An RTSP message could not be parsed or framed; `source` carries the
    /// codec's or the framing check's own error.
    #[error("failed to parse RTSP {what}")]
    #[non_exhaustive]
    MessageParse {
        /// What was being parsed.
        what: MessageKind,
        /// What went wrong.
        source: MessageParseError,
    },

    /// The RTSP message could not be serialized by the underlying codec.
    #[error("failed to serialize RTSP message")]
    #[non_exhaustive]
    MessageWrite {
        /// The codec's own error.
        #[source]
        source: Box<dyn std::error::Error + Send + Sync>,
    },

    /// The SDP session description could not be written (RFC 4566 §5):
    /// `what` names the step (`"write"`, or `"utf-8"` when the writer's bytes
    /// were not valid UTF-8).
    #[error("failed to render the SDP session description ({what})")]
    #[non_exhaustive]
    SdpWrite {
        /// Which step failed.
        what: &'static str,
        /// The underlying IO error.
        #[source]
        source: std::io::Error,
    },

    /// A method was invoked (client) or received (server) that is not permitted
    /// in the current session state. The server maps this to `455 Method Not
    /// Valid In This State` (RFC 2326 §11.3.6, Appendix A).
    #[error("method {method:?} not valid in state {state:?}")]
    #[non_exhaustive]
    MethodNotValidInState {
        /// The offending method.
        method: Method,
        /// The state the object was in when the method was attempted.
        state: SessionState,
    },

    /// The `Transport` header value could not be parsed per RFC 2326 §12.39.
    #[error("invalid Transport header: {0}")]
    TransportParse(TransportParseError),

    /// A header value could not be serialized safely (control character in a value,
    /// or a name that is not an RFC 2326 §15.1 token / session-id character).
    #[error("cannot serialize header: {0}")]
    HeaderSerialize(HeaderSerializeError),

    /// The `Session` header value could not be parsed per RFC 2326 §12.37.
    #[error("invalid Session header: {0}")]
    SessionParse(SessionParseError),

    /// An interleaved `$` frame was malformed (RFC 2326 §10.12).
    #[error("invalid interleaved frame: {0}")]
    InterleavedFrame(FrameError),

    /// A request in a multi-request flow (e.g.
    /// `AsyncRtspClient::start_record`)
    /// was answered with a non-2xx status.
    #[error("{method:?} rejected with {status:?}")]
    #[non_exhaustive]
    UnexpectedResponse {
        /// The method that was rejected.
        method: Method,
        /// The status the server answered with.
        status: StatusCode,
    },

    /// A request in a multi-request flow was answered with something other
    /// than a response (RFC 2326 §7.1).
    #[error("unexpected event for a request: {event:?}")]
    #[non_exhaustive]
    UnexpectedEvent {
        /// The event the flow did not expect.
        event: crate::client::ClientEvent,
    },

    /// A caller-supplied URL cannot be used for the request it names (e.g. a
    /// cannot-be-a-base `rtsp:cam` has no authority to derive a control URL
    /// on, RFC 2326 Appendix C.1.1).
    #[error("invalid URL: {what}")]
    #[non_exhaustive]
    InvalidUrl {
        /// What is wrong with the URL.
        what: &'static str,
    },

    /// A caller-supplied [`RtspLimits`](crate::RtspLimits) field is zero, so no
    /// session could run with it.
    #[error("invalid RTSP limits: {field} must be non-zero")]
    #[non_exhaustive]
    InvalidLimits {
        /// The offending field.
        field: &'static str,
    },

    /// The SDP body returned by `DESCRIBE` could not be parsed.
    #[error("invalid SDP: {0}")]
    InvalidSdp(SdpParseError),

    /// Two tracks negotiated the same interleaved channel.
    #[error("interleaved channel collision: {channel}")]
    #[non_exhaustive]
    InterleavedChannelCollision {
        /// The channel that collided.
        channel: u8,
    },

    /// A `SETUP` answer's `Transport` is not interleaved TCP with two distinct
    /// channels, or names a setup the plan does not have (RFC 2326 §12.39).
    #[error("unusable negotiated transport")]
    UnusableTransport,

    /// A 2xx `SETUP` answer carried no usable `Transport` header, which RFC
    /// 2326 §12.39 requires in the reply.
    #[error("SETUP answer carried no Transport header")]
    MissingTransport,

    /// The interleaved channel pairs for the tracks of a play flow do not fit
    /// in the `u8` channel space from the requested first channel (§10.12).
    #[error("interleaved channels exhausted")]
    InterleavedChannelExhausted,

    /// Authentication failed: no credentials were configured, the challenge
    /// could not be parsed, or the digest computation failed (RFC 2326 §14).
    #[error("authentication failure")]
    Auth(#[from] broadcast_auth::Error),

    /// The server answered `401 Unauthorized` without a `WWW-Authenticate`
    /// challenge, so there is nothing to answer (RFC 2326 §14).
    #[error("authentication failure: 401 without WWW-Authenticate")]
    MissingAuthChallenge,

    /// A socket IO operation failed in the async adapter (feature `tokio`).
    #[error("socket IO error during {context}")]
    #[non_exhaustive]
    Io {
        /// The operation that failed.
        context: IoContext,
        /// The underlying socket error.
        #[source]
        source: std::io::Error,
    },

    /// A bounded wait in the async adapter expired (feature `tokio`).
    #[error("timed out waiting for {what}")]
    #[non_exhaustive]
    Timeout {
        /// Which bounded wait expired: `"connect"`, `"handshake"`, `"read"` or `"write"`.
        what: &'static str,
    },

    /// The server name for an `rtsps://` connection is not a valid TLS server
    /// name (feature `tls`).
    #[error("TLS error: invalid server name {server_name:?}")]
    #[cfg(feature = "tls")]
    #[non_exhaustive]
    Tls {
        /// The server name that was rejected.
        server_name: String,
        /// Why it is not a valid server name.
        #[source]
        source: Box<dyn std::error::Error + Send + Sync>,
    },

    /// The default `rtsps://` client TLS configuration could not be built: the crypto provider
    /// refused the safe default protocol versions (feature `tls`).
    #[error("TLS client configuration failed")]
    #[cfg(feature = "tls")]
    #[non_exhaustive]
    TlsConfig {
        /// The TLS library's own error.
        #[source]
        source: Box<dyn std::error::Error + Send + Sync>,
    },

    /// The server answered `454 Session Not Found` (RFC 2326 §11.3.5) to a
    /// request on our session — the session is gone (timed out, or torn down
    /// server-side), so the caller must re-`SETUP`. Surfaced by the send-only
    /// push drain (a `GET_PARAMETER` keepalive is the usual trigger) instead
    /// of being silently discarded.
    #[error("RTSP session not found (454 {method:?}): the session is gone; re-SETUP")]
    #[non_exhaustive]
    SessionNotFound {
        /// The method whose request the server rejected with 454.
        method: Method,
    },
}

impl std::panic::UnwindSafe for Error {}
impl std::panic::RefUnwindSafe for Error {}

impl Error {
    /// Builds [`Self::Timeout`].
    #[must_use]
    pub fn timeout(what: &'static str) -> Self {
        Self::Timeout { what }
    }

    /// Builds [`Self::InvalidUrl`].
    #[must_use]
    pub fn invalid_url(what: &'static str) -> Self {
        Self::InvalidUrl { what }
    }
    /// Builds [`Self::MessageParse`].
    #[must_use]
    pub fn message_parse(what: MessageKind, source: MessageParseError) -> Self {
        Self::MessageParse { what, source }
    }

    /// Builds [`Self::SessionNotFound`].
    #[must_use]
    pub fn session_not_found(method: Method) -> Self {
        Self::SessionNotFound { method }
    }
}

/// What an [`Error::Io`] was doing when the socket operation failed.
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IoContext {
    /// Dialling the peer.
    Connect,
    /// The TLS handshake over an established connection.
    TlsHandshake,
    /// The peer closed the connection while a response or message was awaited.
    Read,
    /// A read or write failure surfaced by the framed codec.
    Socket,
}

impl IoContext {
    /// The label shown in [`Error::Io`]'s message.
    pub fn name(&self) -> &'static str {
        match self {
            Self::Connect => "connect",
            Self::TlsHandshake => "TLS handshake",
            Self::Read => "read",
            Self::Socket => "socket",
        }
    }
}

impl Error {
    pub(crate) fn message_write(source: rtsp_types::WriteError) -> Self {
        Self::MessageWrite {
            source: Box::new(source),
        }
    }
}

impl MessageParseError {
    pub(crate) fn codec(error: &rtsp_types::ParseError) -> Self {
        Self::Codec {
            message: error.to_string(),
        }
    }
}

impl core::fmt::Display for IoContext {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str(self.name())
    }
}

/// A [`Error::MessageParse`] failure: the codec's own error, or a bound the framed message broke.
#[non_exhaustive]
#[derive(Debug, thiserror::Error)]
pub enum MessageParseError {
    /// The RTSP codec refused the message.
    #[error("{message}")]
    #[non_exhaustive]
    Codec {
        /// The codec's description of what it refused.
        message: String,
    },
    /// A message of at least `at_least` bytes exceeds `limit`.
    #[error("a message of at least {at_least} bytes exceeds the {limit}-byte maximum")]
    #[non_exhaustive]
    TooLarge {
        /// The message size named by the codec's incomplete answer.
        at_least: usize,
        /// The crate's maximum.
        limit: usize,
    },
    /// The inbound buffer exceeded the crate's bound with no complete message in it.
    #[error("a buffered {buffered}-byte inbound stream exceeds the {limit}-byte maximum")]
    #[non_exhaustive]
    Buffered {
        /// Bytes buffered without a message.
        buffered: usize,
        /// The crate's maximum.
        limit: usize,
    },
    /// A complete message carried no header block.
    #[error("a header block of at least {at_least} bytes carries no terminator")]
    #[non_exhaustive]
    HeaderUnterminated {
        /// Bytes read with no terminator.
        at_least: usize,
        /// The crate's maximum.
        limit: usize,
    },
    /// The server read a message that is not a request.
    #[error("expected an RTSP request")]
    NotARequest,
}

/// What an [`Error::MessageParse`] was parsing.
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MessageKind {
    /// An inbound request (server side).
    Request,
    /// An inbound response (client side).
    Response,
    /// A message whose direction is not yet known: the shared header framing check.
    Framing,
}

impl MessageKind {
    /// The label shown in [`Error::MessageParse`]'s message.
    pub fn name(&self) -> &'static str {
        match self {
            Self::Request => "request",
            Self::Response => "response",
            Self::Framing => "message framing",
        }
    }
}

impl core::fmt::Display for MessageKind {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str(self.name())
    }
}

impl From<std::io::Error> for Error {
    fn from(e: std::io::Error) -> Self {
        Error::Io {
            context: IoContext::Socket,
            source: e,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::error::Error as _;

    #[test]
    fn io_keeps_its_source_and_kind() {
        let err = Error::from(std::io::Error::from(std::io::ErrorKind::ConnectionReset));
        let src = err
            .source()
            .and_then(|s| s.downcast_ref::<std::io::Error>());
        assert_eq!(
            src.map(std::io::Error::kind),
            Some(std::io::ErrorKind::ConnectionReset)
        );
    }

    #[test]
    fn message_parse_keeps_the_codec_error() {
        let err = Error::MessageParse {
            what: MessageKind::Response,
            source: MessageParseError::codec(&rtsp_types::ParseError::Error),
        };
        assert!(matches!(
            err.source()
                .and_then(|s| s.downcast_ref::<MessageParseError>()),
            Some(MessageParseError::Codec { message }) if message == "Parse Error"
        ));
    }

    #[test]
    fn message_write_keeps_the_codec_error() {
        let io = std::io::Error::from(std::io::ErrorKind::BrokenPipe);
        let err = Error::message_write(rtsp_types::WriteError::IoError(io));
        assert!(
            err.source()
                .is_some_and(|s| s.downcast_ref::<rtsp_types::WriteError>().is_some())
        );
    }

    fn chain(err: &Error) -> Vec<String> {
        let mut out = vec![err.to_string()];
        let mut cur = err.source();
        while let Some(e) = cur {
            out.push(e.to_string());
            cur = e.source();
        }
        out
    }

    /// The invalid server name a `tls` test needs: `rustls` refuses it.
    #[cfg(feature = "tls")]
    fn invalid_server_name(source: &'static str) -> Box<dyn std::error::Error + Send + Sync> {
        Box::new(
            <&str as TryInto<rustls::pki_types::ServerName<'static>>>::try_into(source)
                .expect_err("not a server name"),
        )
    }

    #[test]
    fn no_message_in_a_source_chain_repeats_an_inner_one() {
        let io = || std::io::Error::new(std::io::ErrorKind::BrokenPipe, "pipe gone");
        let head = [
            Error::MessageParse {
                what: MessageKind::Request,
                source: MessageParseError::codec(&rtsp_types::ParseError::Error),
            },
            Error::message_write(rtsp_types::WriteError::IoError(io())),
            Error::Io {
                context: IoContext::Connect,
                source: io(),
            },
            Error::from(io()),
            Error::Auth(broadcast_auth::Error::ChallengeParse(
                broadcast_auth::HttpAuthError::new("bad".into()),
            )),
        ];
        let tail = [
            #[cfg(feature = "tls")]
            Error::Tls {
                server_name: "bad name".into(),
                source: invalid_server_name("bad name"),
            },
        ];
        let errors: Vec<Error> = head.into_iter().chain(tail).collect();
        for err in &errors {
            let msgs = chain(err);
            let (own, inner) = msgs.split_first().unwrap();
            for message in inner {
                assert!(
                    !own.contains(message.as_str()),
                    "{own:?} repeats {message:?}"
                );
            }
        }
    }

    #[cfg(feature = "tls")]
    #[test]
    fn the_tls_error_names_the_server_name() {
        let tls = Error::Tls {
            server_name: "bad name".into(),
            source: invalid_server_name("bad name"),
        };
        assert!(tls.to_string().contains("bad name"));
    }

    #[test]
    fn contexts_name_what_was_being_done() {
        let parse = Error::MessageParse {
            what: MessageKind::Request,
            source: MessageParseError::NotARequest,
        };
        assert!(parse.to_string().contains("request"));
        assert_eq!(IoContext::TlsHandshake.to_string(), "TLS handshake");
    }

    #[test]
    fn every_transport_parse_error_renders_its_facts() {
        assert_eq!(
            TransportParseError::UnsupportedProtocol.to_string(),
            "unsupported transport protocol (only RTP)"
        );
        assert_eq!(
            TransportParseError::UnknownProfile.to_string(),
            "unsupported profile (only AVP)"
        );
        assert_eq!(
            TransportParseError::UnknownLowerTransport {
                value: "SCTP".into()
            }
            .to_string(),
            "unknown lower-transport \"SCTP\""
        );
        assert_eq!(
            TransportParseError::MissingValue {
                param: "ttl".into()
            }
            .to_string(),
            "ttl requires a value"
        );
        assert_eq!(
            TransportParseError::TtlNotSingle.to_string(),
            "ttl is a single value"
        );
        assert_eq!(
            TransportParseError::BadPortRange {
                param: "client_port".into(),
                reason: "reversed range".into()
            }
            .to_string(),
            "client_port: reversed range"
        );
        assert_eq!(
            TransportParseError::NoSpecs.to_string(),
            "no transport-specs"
        );
    }

    #[test]
    fn every_other_parse_error_renders_its_facts() {
        assert_eq!(
            HeaderSerializeError::ControlChar("a\r\nb".into()).to_string(),
            "a\r\nb"
        );
        assert_eq!(
            HeaderSerializeError::NotToken {
                value: "a b".into()
            }
            .to_string(),
            "\"a b\" is not a token"
        );
        assert_eq!(SessionParseError::Empty.to_string(), "empty session id");
        assert_eq!(
            SessionParseError::Malformed("x y".into()).to_string(),
            "x y"
        );
        assert_eq!(
            FrameError::BadMagic { found: 0x52 }.to_string(),
            "expected '$' (0x24), found 0x52"
        );
        assert_eq!(
            FrameError::TooLong { len: 70_000 }.to_string(),
            "payload of 70000 bytes exceeds 16-bit length field"
        );
        assert_eq!(
            SdpParseError::Utf8("bad utf8".into()).to_string(),
            "bad utf8"
        );
        assert_eq!(
            SdpParseError::Parse("bad sdp".into()).to_string(),
            "bad sdp"
        );
    }

    #[test]
    fn the_remaining_parse_error_variants_render_their_text() {
        assert_eq!(
            TransportParseError::NotTransportSpec {
                detail: "no slash".into()
            }
            .to_string(),
            "no slash"
        );
        assert_eq!(
            TransportParseError::UnexpectedValue {
                param: "unicast".into()
            }
            .to_string(),
            "unicast takes no value"
        );
        assert_eq!(
            TransportParseError::InvalidModeMethod {
                method: "P LAY".into()
            }
            .to_string(),
            "invalid mode method \"P LAY\""
        );
        assert_eq!(TransportParseError::Lex("lex".into()).to_string(), "lex");
        assert_eq!(
            TransportParseError::Other("other".into()).to_string(),
            "other"
        );
        assert_eq!(HeaderSerializeError::Other("o".into()).to_string(), "o");
        assert_eq!(SessionParseError::Lex("l".into()).to_string(), "l");
        assert_eq!(SessionParseError::Other("o".into()).to_string(), "o");
        assert_eq!(FrameError::Other("f".into()).to_string(), "f");
        assert_eq!(SdpParseError::Other("s".into()).to_string(), "s");
    }
}

/// Reason a `Transport` header value could not be parsed (RFC 2326 §12.39).
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum TransportParseError {
    /// The transport-spec did not have the form `transport/profile[/lower]`.
    #[error("{detail}")]
    #[non_exhaustive]
    NotTransportSpec {
        /// Diagnostic detail.
        detail: String,
    },
    /// The transport protocol was not `RTP`.
    #[error("unsupported transport protocol (only RTP)")]
    UnsupportedProtocol,
    /// The profile was not `AVP`.
    #[error("unsupported profile (only AVP)")]
    UnknownProfile,
    /// The lower-transport token was not `TCP`/`UDP`.
    #[error("unknown lower-transport {value:?}")]
    #[non_exhaustive]
    UnknownLowerTransport {
        /// The rejected token.
        value: String,
    },
    /// A parameter that requires a value was given none.
    #[error("{param} requires a value")]
    #[non_exhaustive]
    MissingValue {
        /// The parameter name.
        param: String,
    },
    /// A flag parameter was given a value.
    #[error("{param} takes no value")]
    #[non_exhaustive]
    UnexpectedValue {
        /// The parameter name.
        param: String,
    },
    /// `ttl` was given a range instead of a single value.
    #[error("ttl is a single value")]
    TtlNotSingle,
    /// A `mode` method token was not a valid token.
    #[error("invalid mode method {method:?}")]
    #[non_exhaustive]
    InvalidModeMethod {
        /// The rejected token.
        method: String,
    },
    /// A port/channel/ttl range failed its range check.
    #[error("{param}: {reason}")]
    #[non_exhaustive]
    BadPortRange {
        /// The parameter name.
        param: String,
        /// The underlying lexer error.
        reason: String,
    },
    /// The header contained no transport-specs.
    #[error("no transport-specs")]
    NoSpecs,
    /// A lexer error not otherwise classified.
    #[error("{0}")]
    Lex(String),
    /// Any other parse failure.
    #[error("{0}")]
    Other(String),
}

/// Reason a header value could not be serialized safely.
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum HeaderSerializeError {
    /// A control character in a value.
    #[error("{0}")]
    ControlChar(String),
    /// A name that is not an RFC 2326 §15.1 token.
    #[error("{value:?} is not a token")]
    #[non_exhaustive]
    NotToken {
        /// The rejected value.
        value: String,
    },
    /// Any other serialization failure.
    #[error("{0}")]
    Other(String),
}

/// Reason a `Session` header value could not be parsed (RFC 2326 §12.37).
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum SessionParseError {
    /// The session id was empty.
    #[error("empty session id")]
    Empty,
    /// A malformed value.
    #[error("{0}")]
    Malformed(String),
    /// A lexer error.
    #[error("{0}")]
    Lex(String),
    /// Any other parse failure.
    #[error("{0}")]
    Other(String),
}

/// Reason an interleaved `$` frame was malformed (RFC 2326 §10.12).
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum FrameError {
    /// The leading byte was not the `$` magic.
    #[error("expected '$' (0x24), found 0x{found:02X}")]
    #[non_exhaustive]
    BadMagic {
        /// The byte that was found.
        found: u8,
    },
    /// The payload exceeded the 16-bit length field.
    #[error("payload of {len} bytes exceeds 16-bit length field")]
    #[non_exhaustive]
    TooLong {
        /// The payload length.
        len: usize,
    },
    /// Any other framing failure.
    #[error("{0}")]
    Other(String),
}

/// Reason an SDP body could not be parsed.
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum SdpParseError {
    /// The body was not valid UTF-8.
    #[error("{0}")]
    Utf8(String),
    /// The SDP parser rejected the body.
    #[error("{0}")]
    Parse(String),
    /// The body is longer than the caller's `max_sdp_bytes`.
    #[error("SDP of {size} bytes exceeds the limit of {limit}")]
    #[non_exhaustive]
    TooLarge {
        /// The limit that was set.
        limit: usize,
        /// The length of the body.
        size: usize,
    },
    /// Any other failure.
    #[error("{0}")]
    Other(String),
}
