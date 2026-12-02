//! What each RTSP role is configured by (RFC 2326 §A): one config per role,
//! each built from its required arguments plus `with_*` setters and handed to that
//! role's [`ClientSession::new`](crate::ClientSession::new) or
//! [`ServerSession::new`](crate::ServerSession::new).

use core::mem::size_of;

#[cfg(feature = "tokio")]
use crate::client::ClientSession;
use crate::error::{Error, Result};
use crate::limits::RtspLimits;
use crate::session_id::SessionId;

/// The `User-Agent` a client announces when its config names none.
pub const DEFAULT_USER_AGENT: &str = "rtsp-runtime";

/// The `CSeq` a client's first request carries when its config names none.
pub const FIRST_CSEQ: u32 = 1;

/// What a `ClientSession` is configured by: the
/// `User-Agent` it announces and the `CSeq` its first request carries.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct RtspClientConfig {
    /// The session's `User-Agent` (RFC 2326 §12.40).
    pub user_agent: String,
    /// The `CSeq` of the first request; every later request advances it
    /// (RFC 2326 §C.1.1).
    pub initial_cseq: u32,
    /// What each damage report means: `Report` (the default for everything)
    /// publishes it as [`ClientEvent::Damage`](crate::ClientEvent::Damage)
    /// and keeps decoding; `Fail` ends the session with
    /// [`Error::Damage`] carrying the same report.
    pub damage_policy: broadcast_core::damage::DamagePolicy,
    /// The caller's size, queue and keepalive bounds.
    pub limits: RtspLimits,
}

impl RtspClientConfig {
    /// A config with the caller's `limits`, the default `User-Agent` and the
    /// first `CSeq` [`FIRST_CSEQ`].
    #[must_use]
    pub fn new(limits: RtspLimits) -> Self {
        RtspClientConfig {
            user_agent: DEFAULT_USER_AGENT.to_string(),
            initial_cseq: FIRST_CSEQ,
            damage_policy: broadcast_core::damage::DamagePolicy::default(),
            limits,
        }
    }

    /// Set what each damage report means (see [`RtspClientConfig::damage_policy`]).
    #[must_use]
    pub fn with_damage_policy(
        mut self,
        damage_policy: broadcast_core::damage::DamagePolicy,
    ) -> Self {
        self.damage_policy = damage_policy;
        self
    }

    /// Replace [`RtspClientConfig::user_agent`].
    ///
    /// # Errors
    /// [`Error::HeaderSerialize`] when `user_agent` holds a control character,
    /// which would inject a header (or end the header block) on the wire.
    pub fn with_user_agent(mut self, user_agent: impl Into<String>) -> Result<Self> {
        self.user_agent = crate::error::header_value(&user_agent.into(), "User-Agent")?;
        Ok(self)
    }

    /// Replace [`RtspClientConfig::initial_cseq`].
    #[must_use]
    pub fn with_initial_cseq(mut self, cseq: u32) -> Self {
        self.initial_cseq = cseq;
        self
    }
}

/// Where a [`ServerSession`](crate::ServerSession) draws its
/// [`SessionId`]s from (RFC 2326 §3.4).
///
/// The id is the only thing tying later requests to a session, so its source
/// must be cryptographically secure: an unpredictable id is what stops
/// another client taking a session over. [`SessionIdSource::OsRandom`] is the
/// default; [`SessionIdSource::Counter`] is a deterministic test source.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
#[non_exhaustive]
pub enum SessionIdSource {
    /// Each id is drawn from the OS cryptographically secure random source.
    /// A failing read surfaces on the `SETUP` that needed the id as
    /// [`Error::RandomSource`] and no session is created. The default.
    #[default]
    OsRandom,
    /// Each id is the seed plus the number of ids already allocated. For
    /// deterministic tests only: the ids are predictable, so a server that
    /// accepts real connections must never use it.
    Counter(u64),
}

impl SessionIdSource {
    /// Hands out `seed`, `seed + 1`, `seed + 2`, … — one per call.
    #[must_use]
    pub fn counter(seed: u64) -> Self {
        SessionIdSource::Counter(seed)
    }

    /// The id a session `allocated` ids in draws next: the seed plus
    /// `allocated` for a counter, the next OS random draw otherwise.
    ///
    /// # Errors
    ///
    /// [`Error::RandomSource`] when [`SessionIdSource::OsRandom`]'s read of
    /// the OS random source fails.
    pub(crate) fn next_id(&self, allocated: u64) -> Result<SessionId> {
        match self {
            SessionIdSource::Counter(seed) => Ok(SessionId::new(seed.wrapping_add(allocated))),
            SessionIdSource::OsRandom => os_random_id(),
        }
    }
}

/// Reads one id from the OS cryptographically secure random source.
fn os_random_id() -> Result<SessionId> {
    let mut bytes = [0u8; size_of::<u64>()];
    getrandom::fill(&mut bytes).map_err(|_| Error::RandomSource)?;
    Ok(SessionId::new(u64::from_ne_bytes(bytes)))
}

/// What an [`AsyncRtspClient`](crate::io::AsyncRtspClient) is configured by:
/// the session it drives and the [`Timeouts`](broadcast_net::timeouts::Timeouts)
/// on every awaited I/O.
///
/// The `tokio` adapter's config, not the sans-IO
/// [`RtspClientConfig`]: it adds the IO bounds to the protocol session.
#[cfg(feature = "tokio")]
#[derive(Debug)]
#[non_exhaustive]
pub struct RtspClientIoConfig {
    /// The protocol session, e.g. one carrying
    /// [`Credentials`](broadcast_auth::Credentials).
    pub session: ClientSession,
    /// Bounds on every awaited I/O; `connect` bounds the TCP connect and
    /// `handshake` the TLS handshake.
    pub timeouts: broadcast_net::timeouts::Timeouts,
}

#[cfg(feature = "tokio")]
impl RtspClientIoConfig {
    /// A config driving `session` under the caller's `timeouts`.
    #[must_use]
    pub fn new(session: ClientSession, timeouts: broadcast_net::timeouts::Timeouts) -> Self {
        RtspClientIoConfig { session, timeouts }
    }

    /// Replace [`RtspClientIoConfig::session`].
    #[must_use]
    pub fn with_session(mut self, session: ClientSession) -> Self {
        self.session = session;
        self
    }

    /// Replace [`RtspClientIoConfig::timeouts`].
    #[must_use]
    pub fn with_timeouts(mut self, timeouts: broadcast_net::timeouts::Timeouts) -> Self {
        self.timeouts = timeouts;
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_configured_initial_cseq_is_the_first_requests_cseq() {
        let config = RtspClientConfig::new(crate::test_support::limits()).with_initial_cseq(100);
        assert_eq!(config.initial_cseq, 100);
        let mut session = crate::client::ClientSession::new(config).expect("a session");
        let request = session.options("rtsp://h/s").expect("OPTIONS from Init");
        let text = String::from_utf8(request).expect("requests are UTF-8");
        assert!(
            text.contains("\r\nCSeq: 100\r\n"),
            "the first request must carry the configured CSeq: {text}"
        );
    }
}
