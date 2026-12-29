//! Which RTSP version a connection plays in, and what the host is told about it.
//!
//! [`RtspVersionPolicy`] is the caller's choice ([`AutoConfig`](super::AutoConfig)). With a policy
//! that allows RTSP 2.0 (RFC 7826) the client asks the server first with an `OPTIONS` in 2.0 that
//! carries no credentials (Appendix H), and tells the host what it chose and why in
//! [`AutoEvent::VersionChosen`](super::AutoEvent::VersionChosen).
//!
//! | Policy | Server answers in 2.0 | Server answers in 1.x, or 505 | No answer (closed, silent, unreadable) |
//! |---|---|---|---|
//! | [`RtspVersionPolicy::Rtsp1Only`] | not asked | 1.0 | 1.0 |
//! | [`RtspVersionPolicy::Rtsp2Preferred`] | 2.0 | 1.0 on the same connection, a downgrade | 1.0 on one new connection, a downgrade |
//! | [`RtspVersionPolicy::Rtsp2Only`] | 2.0 | fatal [`AutoEvent::VersionUnavailable`](super::AutoEvent::VersionUnavailable) | the same, not fatal: the host retries |
//!
//! # A downgrade is something an attacker on the path can cause
//!
//! The probe is unauthenticated and, in RTSP 1.0, so is the answer. A party that can answer first
//! in `RTSP/1.0`, or drop the request, makes a server that speaks 2.0 look like one that does not:
//! the connection then plays in 1.0, where Basic credentials cross a plain TCP connection in the
//! clear and answers are not bound to them, and the party can read and change everything a 1.0
//! session sends. Use `rtsps://` where credentials matter and [`RtspVersionPolicy::Rtsp2Only`]
//! where 1.0 must not be played. A downgrade is always reported ([`RtspVersionChosen::downgrade`])
//! and never silent.
//!
//! Credentials are not sent before the version is known. In 2.0 Basic goes over TLS only (RFC 7826
//! §19.1): [`AutoAnswer::withheld`](super::AutoAnswer::withheld).
//!
//! # When the version is looked for again
//!
//! What a server **answered** is remembered ([`KnownServers`](super::KnownServers)) for as long as
//! the host keeps it, and connections to it use that without a probe
//! ([`RtspVersionReason::Remembered`]). A server is a scheme, a host and a port: another one, such
//! as the target of a `302`, is asked for itself. Exceptions:
//!
//! - a connection that fails before it has produced a sample makes the host forget the version of
//!   its server;
//! - a server that answers a 2.0 request in 1.x is a 1.0 server from then on
//!   ([`RtspVersionReason::Answered1`]);
//! - a 1.0 connection that followed a probe nobody answered makes its server a 1.0 server once it
//!   has produced a sample ([`RtspVersionReason::Remembered`] from then on), so a probe close or
//!   timeout costs that once, not at each reconnect;
//! - silence alone is no answer: [`RtspVersionReason::NoAnswer`] allows 1.0 for the one connection
//!   that follows.
//!
//! # How long the probe waits
//!
//! [`Rtsp2Settings::probe_timeout`], never longer than the caller's start bound: an answer that
//! comes later only means the connection goes on in 1.0 from a new one.
//!
//! # How often a server is connected to
//!
//! The host decides when a server is connected to again. One connection does not wait: the one in
//! 1.0 that follows a 2.0 attempt that lost its connection finding out that the server does not
//! speak it (`again` in [`AutoEvent::Disconnected`](super::AutoEvent::Disconnected)).

use crate::v2::{NoAnswerReason, Rtsp2Limits, Rtsp2Timings, V1Cause};

/// The RTSP version of a pull.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum RtspVersion {
    /// RFC 2326.
    V1,
    /// RFC 7826.
    V2,
}

impl RtspVersion {
    /// The version as RTSP writes it.
    #[must_use]
    pub const fn name(&self) -> &'static str {
        match self {
            Self::V1 => "RTSP/1.0",
            Self::V2 => "RTSP/2.0",
        }
    }
}

broadcast_core::impl_spec_display!(RtspVersion);

/// What the caller's RTSP 2.0 pulls run with: the engine's own bounds, supplied by the caller.
///
/// The probe has its own bound, [`Self::probe_timeout`], never longer than the caller's start
/// bound: an answer that comes later than that only means the connection plays in 1.0, so waiting
/// for it as long as the whole start may take would delay every 2.0 pull to a server that ignores
/// the question, and would leave no time of `start_timeout` for the 1.0 play to start in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct Rtsp2Settings {
    /// The caps on sessions, streams, headers and the transport. The 1.0 engine's own limits bound
    /// it, also after a downgrade.
    pub limits: Rtsp2Limits,
    /// How long the server may leave a request unanswered.
    pub timings: Rtsp2Timings,
    /// How long the 2.0 probe waits for its answer before the pull goes on in 1.0 on a new
    /// connection. Never longer than the caller's start bound. Must be non-zero.
    pub probe_timeout: core::time::Duration,
}

impl Rtsp2Settings {
    /// Settings from the caller's groups and the probe's bound.
    #[must_use]
    pub const fn new(
        limits: Rtsp2Limits,
        timings: Rtsp2Timings,
        probe_timeout: core::time::Duration,
    ) -> Self {
        Self {
            limits,
            timings,
            probe_timeout,
        }
    }

    /// The [`broadcast_core::Profile`] preset: the engine's own preset for the limits, RFC 7826
    /// §10.4's response time, and a 2 s probe timeout.
    #[must_use]
    pub const fn preset(profile: broadcast_core::Profile) -> Self {
        Self {
            limits: Rtsp2Limits::for_profile(profile),
            timings: Rtsp2Timings::rfc7826(),
            probe_timeout: PROBE_TIMEOUT,
        }
    }

    /// Replace [`Self::probe_timeout`].
    #[must_use]
    pub const fn with_probe_timeout(mut self, probe_timeout: core::time::Duration) -> Self {
        self.probe_timeout = probe_timeout;
        self
    }
}

/// Every profile: how long the 2.0 probe waits for its answer, 2 s. A 2.0 server answers in one
/// round trip, in milliseconds on any network a pull plays from; one that has not answered by then
/// is a server the pull goes on in 1.0 for, so the wait is paid once, not at every reconnect.
const PROBE_TIMEOUT: core::time::Duration = core::time::Duration::from_secs(2);

/// Which RTSP version a pull may play in. See the [module](self) for what each does and what a
/// downgrade lets an attacker on the path do.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum RtspVersionPolicy {
    /// RTSP 1.0 only, as before. Nothing is probed and nothing new is sent.
    Rtsp1Only,
    /// RTSP 2.0, and 1.0 when the server does not answer in 2.0.
    Rtsp2Preferred(Rtsp2Settings),
    /// RTSP 2.0 or nothing.
    Rtsp2Only(Rtsp2Settings),
}

impl RtspVersionPolicy {
    /// A short label.
    #[must_use]
    pub const fn name(&self) -> &'static str {
        match self {
            Self::Rtsp1Only => "RTSP 1.0 only",
            Self::Rtsp2Preferred(_) => "RTSP 2.0 preferred",
            Self::Rtsp2Only(_) => "RTSP 2.0 only",
        }
    }

    /// The settings of a policy that allows 2.0.
    #[must_use]
    pub const fn settings(&self) -> Option<&Rtsp2Settings> {
        match self {
            Self::Rtsp1Only => None,
            Self::Rtsp2Preferred(settings) | Self::Rtsp2Only(settings) => Some(settings),
        }
    }
}

broadcast_core::impl_spec_display!(RtspVersionPolicy);

/// Why a connection plays in the version it does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum RtspVersionReason {
    /// The server answered the 2.0 probe in 2.0.
    Answered2,
    /// The server answered the probe, or another 2.0 request, in `RTSP/1.x`.
    Answered1,
    /// The server answered the probe with 505 (version not supported).
    VersionNotSupported,
    /// Nothing answered the probe: the connection closed, the time passed or the answer was not
    /// RTSP. Good for the 1.0 connection that followed, until that one produces a sample; the
    /// server is then remembered as a 1.0 server ([`Self::Remembered`]).
    NoAnswer(NoAnswerReason),
    /// The server answered an earlier connection of this session, and this one did not ask again.
    Remembered,
}

impl RtspVersionReason {
    /// A short label.
    #[must_use]
    pub const fn name(&self) -> &'static str {
        match self {
            Self::Answered2 => "the server answered in RTSP/2.0",
            Self::Answered1 => "the server answered in RTSP/1.x",
            Self::VersionNotSupported => "the server answered 505",
            Self::NoAnswer(_) => "the server did not answer the probe",
            Self::Remembered => "found by an earlier connection",
        }
    }

    pub(crate) const fn from_v1(cause: V1Cause) -> Self {
        match cause {
            V1Cause::VersionNotSupported => Self::VersionNotSupported,
            _ => Self::Answered1,
        }
    }
}

broadcast_core::impl_spec_display!(RtspVersionReason);

/// The version a connection plays in, reported by
/// [`AutoEvent::VersionChosen`](super::AutoEvent::VersionChosen) at the start of every connection
/// of a pull whose policy allows 2.0.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct RtspVersionChosen {
    /// The version.
    pub version: RtspVersion,
    /// Why.
    pub reason: RtspVersionReason,
    /// Whether the policy preferred 2.0 and the connection plays in 1.0.
    pub downgrade: bool,
}

impl RtspVersionChosen {
    pub(crate) const fn new(version: RtspVersion, reason: RtspVersionReason) -> Self {
        Self {
            version,
            reason,
            downgrade: matches!(version, RtspVersion::V1),
        }
    }
}

/// Something a 2.0 server said that the pull does not act on by itself. A pull never follows a
/// `REDIRECT`: the request is unauthenticated (RFC 7826 §19.1), so where to go is the host's
/// decision.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub enum RtspNotice {
    /// The media has ended (`PLAY_NOTIFY`, `end-of-stream`). The pull ends the connection and
    /// reconnects as it does when a 1.0 server closes one.
    EndOfStream,
    /// A `PLAY_NOTIFY` for new media properties.
    MediaPropertiesChanged,
    /// A `PLAY_NOTIFY` for a new scale.
    ScaleChanged,
    /// The server moves the session. The host ends the pull with its own redirected error when the
    /// redirection takes effect, or before that when the connection ends for any reason.
    #[non_exhaustive]
    Redirect {
        /// Where, without credentials, if the server said.
        location: Option<url::Url>,
        /// How long until it takes effect: `None` is at once, or never (a time that is out of
        /// range).
        after: Option<core::time::Duration>,
    },
    /// The server ended the session (`TEARDOWN` from the server). The pull reconnects.
    TornDown,
}

impl RtspNotice {
    /// A short label.
    #[must_use]
    pub const fn name(&self) -> &'static str {
        match self {
            Self::EndOfStream => "end of stream",
            Self::MediaPropertiesChanged => "media properties changed",
            Self::ScaleChanged => "scale changed",
            Self::Redirect { .. } => "redirect",
            Self::TornDown => "torn down by the server",
        }
    }
}

broadcast_core::impl_spec_display!(RtspNotice);

/// Why the 2.0 engine did not send credentials the pull holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum RtspWithheld {
    /// The connection is not TLS and the server offers Basic only (RFC 7826 §19.1).
    InsecureConnection,
    /// The challenge offers nothing these credentials can answer.
    UnusableChallenge,
}

impl RtspWithheld {
    /// A short label.
    #[must_use]
    pub const fn name(&self) -> &'static str {
        match self {
            Self::InsecureConnection => "connection without TLS",
            Self::UnusableChallenge => "unusable challenge",
        }
    }
}

broadcast_core::impl_spec_display!(RtspWithheld);
