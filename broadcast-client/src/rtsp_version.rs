//! Which RTSP version a pull plays in, and what the host is told about it.
//!
//! [`RtspVersionPolicy`] is the caller's choice. A [`crate::Config`] built with
//! [`crate::Config::for_profile`] chooses by itself ([`RtspVersionPolicy::Rtsp2Preferred`] with the
//! profile's preset), and one built with [`crate::Config::new`] plays RTSP 1.0, as it always did,
//! and sends the same bytes. With a policy that allows RTSP 2.0 (RFC 7826) the session first asks
//! the server with an `OPTIONS` in 2.0 that carries no credentials (Appendix H), and tells the host
//! what it chose and why in [`crate::Event::RtspVersion`].
//!
//! # What the policy decides
//!
//! | Policy | Server answers in 2.0 | Server answers in 1.x, or 505 | No answer (closed, silent, unreadable) |
//! |---|---|---|---|
//! | [`RtspVersionPolicy::Rtsp1Only`] | not asked | 1.0 | 1.0 |
//! | [`RtspVersionPolicy::Rtsp2Preferred`] | 2.0 | 1.0 on the same connection, a downgrade | 1.0 on one new connection, a downgrade |
//! | [`RtspVersionPolicy::Rtsp2Only`] | 2.0 | fatal [`crate::ErrorKind::RtspVersionUnavailable`] | the same error, not fatal: the connection is retried by the reconnect rules |
//!
//! # A downgrade is something an attacker on the path can cause
//!
//! The probe is unauthenticated and, in RTSP 1.0, so is the answer. A party that can answer first in
//! `RTSP/1.0`, or drop the request, makes a server that speaks 2.0 look like one that does not, and
//! a party that can do either on every connection keeps it playing in 1.0. With
//! [`RtspVersionPolicy::Rtsp2Preferred`] the session then plays in 1.0, where Basic credentials cross
//! a plain TCP connection in the clear and the answers to the requests are not bound to them. Such
//! a party can also read and change everything a 1.0 session sends, which it could not on a TLS
//! connection (`rtsps://`) in either version. So: use `rtsps://` where credentials matter, and
//! [`RtspVersionPolicy::Rtsp2Only`] where a server that speaks 2.0 must not be played in 1.0. A
//! downgrade is always reported ([`RtspVersionChosen::downgrade`]) and never silent.
//!
//! The same holds for the version a server is remembered with: a party that closes or ignores one 2.0
//! probe makes the connection that follows play in 1.0, and once that connection has produced a
//! sample the server counts as a 1.0 server for the rest of the session (see below). It takes one
//! probe answered, closed or dropped, not every one.
//!
//! Credentials are not sent before the version is known. In 2.0 Basic goes over TLS only
//! (RFC 7826 §19.1): a server that offers nothing else over a plain connection ends the pull with
//! [`crate::ErrorKind::RtspCredentialsWithheld`].
//!
//! # When the version is looked for again
//!
//! What a server **answered** is remembered for the lifetime of the [`crate::Session`], and reconnects to
//! it use that without a probe ([`RtspVersionReason::Remembered`]). A server is a scheme, a host and a
//! port: another one, such as the target of a `302`, is asked for itself. Exceptions:
//!
//! - a connection that fails before it has produced a sample makes the session forget the version of its
//!   server, so the next one probes again and a server that was replaced or upgraded is found;
//! - a server that answers a 2.0 request in 1.x is a 1.0 server from then on
//!   ([`RtspVersionReason::Answered1`]), whatever it answered before;
//! - a 1.0 connection that followed a 2.0 probe nobody answered (closed, silent or unreadable) plays on
//!   the probe's own bound, and once it has produced a sample its server is remembered as a 1.0
//!   server for the session: every reconnect then sends 1.0 and reports
//!   [`RtspVersionReason::Remembered`], and closes, silence or an attacked probe cost one connection
//!   and one probe bound, once, instead of each reconnect. A server that is not remembered yet, or a
//!   probe answered in 1.x, has no such wait: the answer is there at once;
//! - silence alone is no answer: [`RtspVersionReason::NoAnswer`] allows 1.0 for the one connection that
//!   follows, and while that connection has produced no sample the next reconnect probes again.
//!
//! # How long the probe waits
//!
//! The probe waits for its answer as long as [`Rtsp2Settings::probe_timeout`] says, never longer than
//! [`crate::TsHttpConfig::start_timeout`]. An answer that comes later is not one that arrives in time
//! for the pull to play in 2.0 by it: the pull plays in 1.0 from a new connection, within the bound
//! every RTSP pull already has before it plays.
//!
//! # How often a server is connected to
//!
//! Every reconnect waits as [`crate::TsHttpConfig::backoff`] and
//! [`crate::TsHttpConfig::min_reconnect_interval`] say, and is told with
//! [`crate::Status::Reconnecting`]. One connection does not wait: the one in 1.0 that follows a 2.0
//! attempt which found out that the server does not speak it and lost its connection doing so. A 1.0
//! connection never leads to another such one.

use rtsp_runtime::v2::{NoAnswerReason, Rtsp2Limits, Rtsp2Timings, V1Cause};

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
/// The probe has its own bound, [`Self::probe_timeout`], never longer than
/// [`crate::TsHttpConfig::start_timeout`]: an answer that comes later than that only means the pull
/// plays in 1.0, so waiting for it as long as the whole start may take would delay every 2.0 pull
/// to a server that ignores the question, and would leave no time of `start_timeout` for the 1.0
/// play to start in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct Rtsp2Settings {
    /// The caps on sessions, streams, headers and the transport. [`crate::Config::rtsp_limits`] bounds
    /// the 1.0 engine only, also after a downgrade.
    pub limits: Rtsp2Limits,
    /// How long the server may leave a request unanswered.
    pub timings: Rtsp2Timings,
    /// How long the 2.0 probe waits for its answer before the pull goes on in 1.0 on a new
    /// connection. Never longer than [`crate::TsHttpConfig::start_timeout`]. Must be non-zero.
    pub probe_timeout: core::time::Duration,
}

impl Rtsp2Settings {
    /// Settings from the caller's two groups; the probe's bound is the preset's, which
    /// [`Self::with_probe_timeout`] replaces.
    #[must_use]
    pub const fn new(limits: Rtsp2Limits, timings: Rtsp2Timings) -> Self {
        Self {
            limits,
            timings,
            probe_timeout: PROBE_TIMEOUT,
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
/// round trip, in milliseconds on any network a pull plays from; one that has not answered by
/// then is a server the pull goes on in 1.0 for, so the wait is paid once, not at every reconnect.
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
    /// Nothing answered the probe: the connection closed, the time passed or the answer was not RTSP.
    /// Good for the 1.0 connection that followed, until that one produces a sample; the server is
    /// then remembered as a 1.0 server ([`Self::Remembered`]).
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

/// The version a connection plays in, reported by [`crate::Event::RtspVersion`] at the start of every
/// connection of a pull whose policy allows 2.0.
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
/// `REDIRECT`: the request is unauthenticated (RFC 7826 §19.1), so where to go is the host's decision.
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
    /// The server moves the session. The pull ends with [`crate::ErrorKind::RtspRedirected`] when the
    /// redirection takes effect, or before that when the connection ends for any reason.
    #[non_exhaustive]
    Redirect {
        /// Where, without credentials, if the server said.
        location: Option<url::Url>,
        /// How long until it takes effect: `None` is at once, or never (a time that is out of range).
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
