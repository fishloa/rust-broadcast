//! The caller's bounds on RTSP 2.0: one header, one engine, and the timings of a connection.

use core::time::Duration;

use crate::RtspLimits;

/// Every profile: longest header value read, 64 KiB, a hostile-input bound. The largest legitimate
/// one is a `Transport` with several base64 MIKEY messages.
const HEADER_MAX_VALUE_BYTES: usize = 64 << 10;
/// Every profile: parameters of one list element; RFC 7826 §18.54 defines 13 for `Transport`.
const HEADER_MAX_PARAMETERS: usize = 32;

/// Embedded: one service's streams or transport offers.
const HEADER_MAX_LIST_ITEMS_EMBEDDED: usize = 32;
/// Device: the same with several formats per stream.
const HEADER_MAX_LIST_ITEMS_DEVICE: usize = 64;
/// Server: an aggregate of many streams.
const HEADER_MAX_LIST_ITEMS_SERVER: usize = 256;
/// Headend: a whole multiplex as one aggregate.
const HEADER_MAX_LIST_ITEMS_HEADEND: usize = 1024;

/// What a peer may make one header parse cost. A header over a limit is refused in both
/// [`Reading`](super::Reading) modes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct HeaderLimits {
    /// Longest header value read.
    pub max_value_bytes: usize,
    /// Most elements of one list: `Transport` specifications, `RTP-Info` streams, `Media-Range`
    /// ranges, feature tags, `Scales` entries. Empty elements count.
    pub max_list_items: usize,
    /// Most parameters of one element, and most SSRCs of one stream.
    pub max_parameters: usize,
}

impl HeaderLimits {
    /// The [`broadcast_core::Profile`] preset: every field is a documented constant of this module,
    /// replaceable through its `with_*` setter.
    #[must_use]
    pub const fn for_profile(profile: broadcast_core::Profile) -> Self {
        Self {
            max_value_bytes: HEADER_MAX_VALUE_BYTES,
            max_list_items: profile.select(
                HEADER_MAX_LIST_ITEMS_EMBEDDED,
                HEADER_MAX_LIST_ITEMS_DEVICE,
                HEADER_MAX_LIST_ITEMS_SERVER,
                HEADER_MAX_LIST_ITEMS_HEADEND,
            ),
            max_parameters: HEADER_MAX_PARAMETERS,
        }
    }

    /// Replace [`Self::max_value_bytes`].
    #[must_use]
    pub const fn with_max_value_bytes(mut self, max_value_bytes: usize) -> Self {
        self.max_value_bytes = max_value_bytes;
        self
    }

    /// Replace [`Self::max_list_items`].
    #[must_use]
    pub const fn with_max_list_items(mut self, max_list_items: usize) -> Self {
        self.max_list_items = max_list_items;
        self
    }

    /// Replace [`Self::max_parameters`].
    #[must_use]
    pub const fn with_max_parameters(mut self, max_parameters: usize) -> Self {
        self.max_parameters = max_parameters;
        self
    }
}

/// Embedded: one presentation and its replacement.
const MAX_SESSIONS_EMBEDDED: usize = 2;
/// Device: single-service playback, with streams the server does not aggregate.
const MAX_SESSIONS_DEVICE: usize = 8;
/// Server: several programs from one upstream.
const MAX_SESSIONS_SERVER: usize = 64;
/// Headend: one session per service of a whole multiplex.
const MAX_SESSIONS_HEADEND: usize = 256;

/// Embedded: video, a few audio languages and subtitles.
const MAX_STREAMS_EMBEDDED: usize = 16;
/// Device: the same with several versions of each.
const MAX_STREAMS_DEVICE: usize = 32;
/// Server: a program with every version of every stream.
const MAX_STREAMS_SERVER: usize = 128;
/// Headend: a whole multiplex as one aggregate.
const MAX_STREAMS_HEADEND: usize = 1024;

/// RFC 7826 §10.2: an agent should not have more than 10 requests outstanding per session, and as many
/// that belong to none.
const OUTSTANDING_REQUESTS_RFC7826: usize = 10;

const fn outstanding_requests(sessions: usize) -> usize {
    OUTSTANDING_REQUESTS_RFC7826 * (sessions + 1)
}

/// Embedded: what RFC 7826 §10.2 grants the peer for the sessions of the preset.
const MAX_UNWRITTEN_ANSWERS_EMBEDDED: usize = outstanding_requests(MAX_SESSIONS_EMBEDDED);
/// Device: the same.
const MAX_UNWRITTEN_ANSWERS_DEVICE: usize = outstanding_requests(MAX_SESSIONS_DEVICE);
/// Server: the same.
const MAX_UNWRITTEN_ANSWERS_SERVER: usize = outstanding_requests(MAX_SESSIONS_SERVER);
/// Headend: the same.
const MAX_UNWRITTEN_ANSWERS_HEADEND: usize = outstanding_requests(MAX_SESSIONS_HEADEND);

/// What an RTSP 2.0 engine may hold.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct Rtsp2Limits {
    /// The bounds both RTSP versions share. The client uses `max_head_bytes`, `max_inbound_bytes`,
    /// `max_pending_requests` (over it a request is refused; RFC 7826 §10.2 recommends at most 10
    /// per session), `max_auth_retries` and `max_auth_challenges`. The rest is for RTSP 1.0 and for
    /// adapters.
    pub transport: RtspLimits,
    /// The bounds on one header.
    pub header: HeaderLimits,
    /// Most sessions at once.
    pub max_sessions: usize,
    /// Most media streams in one session.
    pub max_streams: usize,
    /// Most answers to requests of the peer that the host has not polled yet. The peer that sends more
    /// loses the connection and keeps its sessions. An answer is about as long as its request
    /// and what the host has the client say of itself.
    pub max_unwritten_answers: usize,
}

impl Rtsp2Limits {
    /// The [`broadcast_core::Profile`] preset: every field is a documented constant or the same
    /// profile's preset of its type, replaceable through its `with_*` setter.
    #[must_use]
    pub const fn for_profile(profile: broadcast_core::Profile) -> Self {
        Self {
            transport: RtspLimits::for_profile(profile),
            header: HeaderLimits::for_profile(profile),
            max_sessions: profile.select(
                MAX_SESSIONS_EMBEDDED,
                MAX_SESSIONS_DEVICE,
                MAX_SESSIONS_SERVER,
                MAX_SESSIONS_HEADEND,
            ),
            max_streams: profile.select(
                MAX_STREAMS_EMBEDDED,
                MAX_STREAMS_DEVICE,
                MAX_STREAMS_SERVER,
                MAX_STREAMS_HEADEND,
            ),
            max_unwritten_answers: profile.select(
                MAX_UNWRITTEN_ANSWERS_EMBEDDED,
                MAX_UNWRITTEN_ANSWERS_DEVICE,
                MAX_UNWRITTEN_ANSWERS_SERVER,
                MAX_UNWRITTEN_ANSWERS_HEADEND,
            ),
        }
    }

    /// Replace [`Self::transport`].
    #[must_use]
    pub const fn with_transport(mut self, transport: RtspLimits) -> Self {
        self.transport = transport;
        self
    }

    /// Replace [`Self::header`].
    #[must_use]
    pub const fn with_header(mut self, header: HeaderLimits) -> Self {
        self.header = header;
        self
    }

    /// Replace [`Self::max_sessions`].
    #[must_use]
    pub const fn with_max_sessions(mut self, max_sessions: usize) -> Self {
        self.max_sessions = max_sessions;
        self
    }

    /// Replace [`Self::max_streams`].
    #[must_use]
    pub const fn with_max_streams(mut self, max_streams: usize) -> Self {
        self.max_streams = max_streams;
        self
    }

    /// Replace [`Self::max_unwritten_answers`].
    #[must_use]
    pub const fn with_max_unwritten_answers(mut self, max_unwritten_answers: usize) -> Self {
        self.max_unwritten_answers = max_unwritten_answers;
        self
    }

    /// Reject limits no engine can run with.
    ///
    /// # Errors
    /// [`Error::InvalidLimits`](crate::Error::InvalidLimits) naming the first zero field.
    pub fn validate(&self) -> crate::Result<()> {
        self.transport.validate()?;
        let caps = [
            (self.max_sessions, "max_sessions"),
            (self.max_streams, "max_streams"),
            (self.max_unwritten_answers, "max_unwritten_answers"),
        ];
        match caps.into_iter().find(|(value, _)| *value == 0) {
            Some((_, field)) => Err(crate::Error::InvalidLimits { field }),
            None => Ok(()),
        }
    }
}

/// RFC 7826 §10.4: a requester waits at least 10 seconds for a response.
const RESPONSE_TIMEOUT_RFC7826: Duration = Duration::from_secs(10);

/// How long an RTSP 2.0 engine waits.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct Rtsp2Timings {
    /// How long after a request, or after an interim answer to it, the other side counts as
    /// unresponsive and the connection is given up.
    pub response_timeout: Duration,
}

impl Rtsp2Timings {
    /// The value RFC 7826 §10.4 gives.
    #[must_use]
    pub const fn rfc7826() -> Self {
        Self {
            response_timeout: RESPONSE_TIMEOUT_RFC7826,
        }
    }

    /// Replace [`Self::response_timeout`]. §10.4 asks for more than 10 seconds on a slow network.
    #[must_use]
    pub const fn with_response_timeout(mut self, response_timeout: Duration) -> Self {
        self.response_timeout = response_timeout;
        self
    }
}
