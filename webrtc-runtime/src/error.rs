//! Error types for WHIP/WHEP signalling.

/// Errors produced during WHIP/WHEP session signalling.
#[derive(Debug, thiserror::Error, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Error {
    /// A response or request was missing a header required by the spec.
    #[error("missing required header: {header}")]
    #[non_exhaustive]
    MissingHeader {
        /// Name of the missing header.
        header: &'static str,
    },

    /// A Trickle ICE SDP fragment (`application/trickle-ice-sdpfrag`) could not be parsed.
    #[error("invalid SDP fragment: {reason}")]
    #[non_exhaustive]
    InvalidSdpFragment {
        /// Human-readable description of why the fragment was rejected.
        reason: alloc::string::String,
    },

    /// An SDP document could not be rendered: `what` names the step
    /// (`"write"`, or `"utf-8"` when the rendered bytes were not UTF-8 —
    /// reported, never replaced lossily), and `reason` the writer's own
    /// message.
    #[error("failed to render the SDP document ({what}): {reason}")]
    #[non_exhaustive]
    SdpWrite {
        /// Which step failed.
        what: &'static str,
        /// The underlying failure, as the writer describes it.
        reason: alloc::string::String,
    },

    /// An operation was attempted while the session state machine was in an
    /// incompatible state.
    #[error("wrong session state for {operation}: currently {state}")]
    #[non_exhaustive]
    WrongState {
        /// Name of the operation that was attempted.
        operation: &'static str,
        /// Name of the state the session was actually in.
        state: &'static str,
    },

    /// The `ETag` supplied on a request did not match the session's current
    /// resource `ETag`.
    #[error("ETag mismatch: expected {expected:?}, got {got:?}")]
    #[non_exhaustive]
    ETagMismatch {
        /// The `ETag` the session expected.
        expected: alloc::string::String,
        /// The `ETag` actually supplied.
        got: alloc::string::String,
    },

    /// A conditional request was required but carried no `If-Match` header
    /// (RFC 9725 section 4.3.1: a session that supports ICE restarts answers
    /// a `PATCH` without an entity-tag with `428 Precondition Required`,
    /// RFC 6585 section 3).
    #[error("precondition required: {operation} needs an If-Match header")]
    #[non_exhaustive]
    PreconditionRequired {
        /// Name of the operation that was attempted.
        operation: &'static str,
    },

    /// A `POST` whose `Content-Type` is not `application/sdp`, which RFC 9725
    /// section 4.2 has the endpoint refuse; `415 Unsupported Media Type`
    /// (RFC 9110 section 15.5.16) is the status that says so.
    #[error("the offer's content type must be application/sdp, not {got:?}")]
    #[non_exhaustive]
    UnsupportedMediaType {
        /// The `Content-Type` the request carried.
        got: alloc::string::String,
    },

    /// A header value could not be parsed as (or built into) its typed form.
    #[error("invalid {header} header")]
    #[non_exhaustive]
    InvalidHeader {
        /// The header name.
        header: &'static str,
    },

    /// A WHEP client requested playback but no publisher is active for the resource.
    #[error("no active publisher")]
    NoPublisher,

    /// A `401 Unauthorized` the client could not answer: no credentials, a
    /// session URL off the endpoint's origin, no challenge the configured
    /// credentials may answer, or a second `401` for a request already
    /// replayed with credentials (RFC 9110 §15.5.2).
    #[error("unauthorized: {cause}")]
    #[non_exhaustive]
    Unauthorized {
        /// Why the challenge was not answered.
        cause: AuthFailure,
    },

    /// The remote peer returned an unexpected HTTP status code.
    #[error("HTTP error: {status}")]
    #[non_exhaustive]
    Http {
        /// The HTTP status code returned.
        status: u16,
    },

    /// An ICE, DTLS, or SRTP media-transport operation failed (feature
    /// `media`, see [`crate::media`]).
    #[cfg(feature = "media")]
    #[error("media transport error: {0}")]
    Media(#[from] MediaError),
}

impl Error {
    /// Builds [`Self::Unauthorized`].
    #[must_use]
    pub fn unauthorized(cause: AuthFailure) -> Self {
        Self::Unauthorized { cause }
    }
    /// Builds [`Self::ETagMismatch`].
    #[must_use]
    pub fn etag_mismatch(expected: alloc::string::String, got: alloc::string::String) -> Self {
        Self::ETagMismatch { expected, got }
    }

    /// Builds [`Self::InvalidSdpFragment`].
    #[must_use]
    pub fn invalid_sdp_fragment(reason: alloc::string::String) -> Self {
        Self::InvalidSdpFragment { reason }
    }

    /// Builds [`Self::PreconditionRequired`].
    #[must_use]
    pub fn precondition_required(operation: &'static str) -> Self {
        Self::PreconditionRequired { operation }
    }

    /// Builds [`Self::UnsupportedMediaType`].
    #[must_use]
    pub fn unsupported_media_type(got: alloc::string::String) -> Self {
        Self::UnsupportedMediaType { got }
    }

    /// Builds [`Self::WrongState`].
    #[must_use]
    pub fn wrong_state(operation: &'static str, state: &'static str) -> Self {
        Self::WrongState { operation, state }
    }
}

/// Why a `401 Unauthorized` was not answered ([`Error::Unauthorized`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum AuthFailure {
    /// The client was configured without credentials.
    NoCredentials,
    /// The request went to an origin other than the configured endpoint's,
    /// which never receives the credentials.
    CrossOrigin,
    /// No challenge the configured credentials may answer: `Basic` and
    /// `Bearer` are sent pre-emptively and answer no challenge, and `Digest`
    /// answers only a `Digest` challenge (never downgraded to `Basic`).
    UnsupportedChallenge,
    /// The request already carried credentials answering a challenge and was
    /// refused again, or carried pre-emptive `Basic`/`Bearer` credentials.
    Rejected,
}

impl AuthFailure {
    /// A short label for this failure.
    pub fn name(&self) -> &'static str {
        match self {
            Self::NoCredentials => "no credentials",
            Self::CrossOrigin => "cross-origin request",
            Self::UnsupportedChallenge => "unsupported challenge",
            Self::Rejected => "credentials rejected",
        }
    }
}

broadcast_core::impl_spec_display!(AuthFailure);

/// Typed media-transport failures (ICE, DTLS, SRTP, RTP parsing).
#[cfg(feature = "media")]
#[derive(Debug, thiserror::Error, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum MediaError {
    /// An ICE agent operation failed.
    #[error("ice: {0}")]
    Ice(alloc::string::String),
    /// A DTLS operation failed.
    #[error("dtls: {0}")]
    Dtls(alloc::string::String),
    /// The DTLS peer's certificate key is on an elliptic curve the DTLS
    /// library cannot verify (it handles P-256 and P-384 only), for example the
    /// P-224 key of a GnuTLS-built publisher; the handshake is refused before
    /// it would fail as an opaque signature mismatch.
    #[error("dtls: peer certificate key curve {curve} is not supported")]
    #[non_exhaustive]
    UnsupportedCertificateCurve {
        /// The curve's name (`secp224r1`) or its dotted OID when unnamed.
        curve: alloc::string::String,
    },
    /// An SRTP encrypt/decrypt operation failed.
    #[error("srtp: {0}")]
    Srtp(alloc::string::String),
    /// An inbound RTP packet could not be parsed.
    #[error("rtp parse: {0}")]
    RtpParse(#[from] rtp_packet::Error),
    /// A caller-supplied bound cannot work: refused when the transport is built, never repaired.
    #[error("invalid media bound {field}: {rule}")]
    #[non_exhaustive]
    InvalidBounds {
        /// The offending field.
        field: &'static str,
        /// The rule it breaks.
        rule: &'static str,
    },
    /// Any other media-transport failure.
    #[error("{0}")]
    Other(alloc::string::String),
}

#[cfg(feature = "media")]
impl From<alloc::string::String> for MediaError {
    fn from(s: alloc::string::String) -> Self {
        MediaError::Other(s)
    }
}

#[cfg(feature = "media")]
impl From<&str> for MediaError {
    fn from(s: &str) -> Self {
        MediaError::Other(s.to_string())
    }
}
