//! What a [`Client`](super::Client) is built from.

use broadcast_core::damage::DamagePolicy;
use url::Url;

use super::event::ClientError;
use crate::config::DEFAULT_USER_AGENT;
use crate::error::header_value;
use crate::v2::value::Veiled;
use crate::v2::{CSeq, PipelineId, Rtsp2Limits, Rtsp2Timings, Supported};

const SCHEMES: [&str; 2] = ["rtsp", "rtsps"];

/// The scheme of RTSP over TLS (RFC 7826 §19.2).
pub(super) const TLS_SCHEME: &str = "rtsps";

/// `uri` as it may be written on a request line: without user information, which would give the
/// credentials away, and without a fragment (RFC 7826 §4.2).
pub(super) fn request_uri(uri: &Url) -> Result<Url, ClientError> {
    if !SCHEMES.contains(&uri.scheme()) || !uri.has_host() {
        return Err(ClientError::NotAnRtspUri);
    }
    let mut uri = broadcast_auth::strip_userinfo(uri).map_err(crate::Error::from)?;
    uri.set_fragment(None);
    Ok(uri)
}

/// The configuration of a [`Client`](super::Client).
#[derive(Debug, Clone)]
pub struct ClientConfig {
    pub(super) server: Veiled,
    pub(in crate::v2) limits: Rtsp2Limits,
    pub(super) timings: Rtsp2Timings,
    pub(super) user_agent: String,
    pub(in crate::v2) first_cseq: CSeq,
    pub(super) first_pipeline: PipelineId,
    pub(super) supported: Option<Supported>,
    pub(super) damage_policy: DamagePolicy,
}

impl ClientConfig {
    /// A client of the server that `server` names by scheme, host and port. The rest of the URL is
    /// not used, and user information in it is dropped:
    /// [`credentials_from_url`](broadcast_auth::credentials_from_url) reads it.
    ///
    /// # Errors
    /// [`ClientError::NotAnRtspUri`], and [`ClientError::Engine`] for a limit of zero.
    pub fn new(
        server: &Url,
        limits: Rtsp2Limits,
        timings: Rtsp2Timings,
    ) -> Result<Self, ClientError> {
        limits.validate()?;
        Ok(Self {
            server: Veiled(request_uri(server)?),
            limits,
            timings,
            user_agent: DEFAULT_USER_AGENT.to_owned(),
            first_cseq: CSeq::FIRST,
            first_pipeline: PipelineId::FIRST,
            supported: None,
            damage_policy: DamagePolicy::default(),
        })
    }

    /// The `User-Agent` of every request.
    ///
    /// # Errors
    /// [`ClientError::Engine`] when it holds a control character.
    pub fn with_user_agent(mut self, user_agent: &str) -> Result<Self, ClientError> {
        self.user_agent = header_value(user_agent, "User-Agent")?;
        Ok(self)
    }

    /// The `CSeq` of the first request on each connection, 0 unless set.
    #[must_use]
    pub const fn with_first_cseq(mut self, first: CSeq) -> Self {
        self.first_cseq = first;
        self
    }

    /// The first `Pipelined-Requests` identifier of each connection, 1 unless set.
    #[must_use]
    pub const fn with_first_pipeline_id(mut self, first: PipelineId) -> Self {
        self.first_pipeline = first;
        self
    }

    /// The features to announce in OPTIONS requests and to a server that asks (RFC 7826 §18.51), and
    /// to accept in its `Require`. Without this the client announces none and answers every `Require`
    /// with 551. `play.basic` stands for all of RFC 7826, which this client does not have: SRTP is
    /// missing.
    #[must_use]
    pub fn with_supported(mut self, supported: Supported) -> Self {
        self.supported = Some(supported);
        self
    }

    /// What each [`Event::Damage`](super::Event::Damage) means: `Report`, unless set, publishes it
    /// and goes on, `Fail` ends the connection.
    #[must_use]
    pub fn with_damage_policy(mut self, damage_policy: DamagePolicy) -> Self {
        self.damage_policy = damage_policy;
        self
    }
}
