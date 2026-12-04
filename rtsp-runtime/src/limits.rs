//! The caller's bounds on one RTSP session: framing caps, queue depths and the
//! keepalive floor. The library supplies no number, so there is no `Default`.

use core::time::Duration;

use crate::error::Error;

/// Embedded: short RTSP headers on a small device. Provisional until measured on armv7/wasm32 (#4766).
const RTSP_MAX_HEAD_BYTES_EMBEDDED: usize = 8 << 10;
/// Device: a normal SDP DESCRIBE response head.
const RTSP_MAX_HEAD_BYTES_DEVICE: usize = 32 << 10;
/// Server: a head with long session headers.
const RTSP_MAX_HEAD_BYTES_SERVER: usize = 128 << 10;
/// Headend: the widest head a proxy forwards.
const RTSP_MAX_HEAD_BYTES_HEADEND: usize = 512 << 10;

/// Embedded: a small SDP body. Provisional until measured on armv7/wasm32 (#4766).
const RTSP_MAX_MESSAGE_BYTES_EMBEDDED: usize = 64 << 10;
/// Device: one service's SDP.
const RTSP_MAX_MESSAGE_BYTES_DEVICE: usize = 1 << 20;
/// Server: a multi-track SDP.
const RTSP_MAX_MESSAGE_BYTES_SERVER: usize = 4 << 20;
/// Headend: the largest SDP carried.
const RTSP_MAX_MESSAGE_BYTES_HEADEND: usize = 16 << 20;

/// Embedded: one maximum-size interleaved frame (4-byte header plus a 65 535-byte payload). Provisional until measured on armv7/wasm32 (#4766).
const RTSP_MAX_INBOUND_BYTES_EMBEDDED: usize = 128 << 10;
/// Device: one interleaved frame.
const RTSP_MAX_INBOUND_BYTES_DEVICE: usize = 1 << 20;
/// Server: several frames in flight.
const RTSP_MAX_INBOUND_BYTES_SERVER: usize = 4 << 20;
/// Headend: the largest inbound buffer carried.
const RTSP_MAX_INBOUND_BYTES_HEADEND: usize = 16 << 20;

/// Embedded: one request at a time. Provisional until measured on armv7/wasm32 (#4766).
const RTSP_MAX_PENDING_REQUESTS_EMBEDDED: usize = 4;
/// Device: a client's SETUP sequence.
const RTSP_MAX_PENDING_REQUESTS_DEVICE: usize = 16;
/// Server: several concurrent sessions' requests.
const RTSP_MAX_PENDING_REQUESTS_SERVER: usize = 64;
/// Headend: a whole multiplex's requests.
const RTSP_MAX_PENDING_REQUESTS_HEADEND: usize = 256;

/// Embedded: a few warnings. Provisional until measured on armv7/wasm32 (#4766).
const RTSP_MAX_SESSION_WARNINGS_EMBEDDED: usize = 8;
/// Device: one session's warnings.
const RTSP_MAX_SESSION_WARNINGS_DEVICE: usize = 32;
/// Server: several sessions' warnings.
const RTSP_MAX_SESSION_WARNINGS_SERVER: usize = 128;
/// Headend: the full warning history.
const RTSP_MAX_SESSION_WARNINGS_HEADEND: usize = 512;

/// Embedded: the established one-second keepalive floor, below any usable server `timeout=`. Provisional until measured on armv7/wasm32 (#4766).
const RTSP_MIN_KEEPALIVE_INTERVAL_EMBEDDED: Duration = Duration::from_secs(1);
/// Device: the same floor; a longer one would outlive a short session timeout.
const RTSP_MIN_KEEPALIVE_INTERVAL_DEVICE: Duration = Duration::from_secs(1);
/// Server: the same floor.
const RTSP_MIN_KEEPALIVE_INTERVAL_SERVER: Duration = Duration::from_secs(1);
/// Headend: the same floor.
const RTSP_MIN_KEEPALIVE_INTERVAL_HEADEND: Duration = Duration::from_secs(1);

/// Embedded: a few interleaved frames. Provisional until measured on armv7/wasm32 (#4766).
const RTSP_MAX_PENDING_MEDIA_FRAMES_EMBEDDED: usize = 8;
/// Device: one service's frames.
const RTSP_MAX_PENDING_MEDIA_FRAMES_DEVICE: usize = 32;
/// Server: a few channels' frames.
const RTSP_MAX_PENDING_MEDIA_FRAMES_SERVER: usize = 128;
/// Headend: a whole multiplex's frames.
const RTSP_MAX_PENDING_MEDIA_FRAMES_HEADEND: usize = 512;

/// Embedded: a small socket read batch. Provisional until measured on armv7/wasm32 (#4766).
const RTSP_MAX_DRAIN_ITEMS_EMBEDDED: usize = 16;
/// Device: a normal socket read batch.
const RTSP_MAX_DRAIN_ITEMS_DEVICE: usize = 64;
/// Server: a busy endpoint's read batch.
const RTSP_MAX_DRAIN_ITEMS_SERVER: usize = 256;
/// Headend: the largest read batch.
const RTSP_MAX_DRAIN_ITEMS_HEADEND: usize = 1024;

/// Embedded: one stale nonce retry. Provisional until measured on armv7/wasm32 (#4766).
const RTSP_MAX_AUTH_RETRIES_EMBEDDED: u8 = 1;
/// Device: a challenge and its refresh.
const RTSP_MAX_AUTH_RETRIES_DEVICE: u8 = 2;
/// Server: a few stale refreshes.
const RTSP_MAX_AUTH_RETRIES_SERVER: u8 = 4;
/// Headend: the full stale refresh budget.
const RTSP_MAX_AUTH_RETRIES_HEADEND: u8 = 8;

/// Embedded: a few challenges. Provisional until measured on armv7/wasm32 (#4766).
const RTSP_MAX_AUTH_CHALLENGES_EMBEDDED: usize = 4;
/// Device: Basic plus Digest.
const RTSP_MAX_AUTH_CHALLENGES_DEVICE: usize = 8;
/// Server: several schemes on one endpoint.
const RTSP_MAX_AUTH_CHALLENGES_SERVER: usize = 16;
/// Headend: every challenge a proxy forwards.
const RTSP_MAX_AUTH_CHALLENGES_HEADEND: usize = 32;

/// Size and queue bounds of a client or server session.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RtspLimits {
    /// Longest header block (start line plus headers, up to and including the
    /// blank line) accepted; a longer head, terminated or not, is rejected.
    pub max_head_bytes: usize,
    /// Largest complete message (headers plus body) the server codec waits for.
    pub max_message_bytes: usize,
    /// Most bytes the client keeps while waiting for a complete response or
    /// interleaved frame.
    pub max_inbound_bytes: usize,
    /// Most unanswered requests a client remembers at once; once full the
    /// oldest `CSeq` is evicted and a late response for it is dropped.
    pub max_pending_requests: usize,
    /// Most recent `Session` warnings a client keeps.
    pub max_session_warnings: usize,
    /// Shortest keepalive interval, whatever the session timeout says.
    pub min_keepalive_interval: Duration,
    /// Most interleaved media frames the async client holds awaiting
    /// `recv_interleaved`; the oldest is dropped past it.
    pub max_pending_media_frames: usize,
    /// Most items one `drain_inbound` call consumes from the socket.
    pub max_drain_items: usize,
    /// Most replays of one request a client signs after a `401`: the first answers the
    /// challenge, each further one a `stale=true` nonce refresh; a server that keeps answering
    /// stale then has its `401` reach the caller. Zero never replays.
    pub max_auth_retries: u8,
    /// Most challenges read from one `WWW-Authenticate` header when looking for `stale=true`.
    pub max_auth_challenges: usize,
}

impl RtspLimits {
    /// The [`broadcast_core::Profile`] preset: every field is a documented constant of
    /// this module, replaceable through its `with_*` setter.
    #[must_use]
    pub fn for_profile(profile: broadcast_core::Profile) -> Self {
        Self {
            max_head_bytes: profile.select(
                RTSP_MAX_HEAD_BYTES_EMBEDDED,
                RTSP_MAX_HEAD_BYTES_DEVICE,
                RTSP_MAX_HEAD_BYTES_SERVER,
                RTSP_MAX_HEAD_BYTES_HEADEND,
            ),
            max_message_bytes: profile.select(
                RTSP_MAX_MESSAGE_BYTES_EMBEDDED,
                RTSP_MAX_MESSAGE_BYTES_DEVICE,
                RTSP_MAX_MESSAGE_BYTES_SERVER,
                RTSP_MAX_MESSAGE_BYTES_HEADEND,
            ),
            max_inbound_bytes: profile.select(
                RTSP_MAX_INBOUND_BYTES_EMBEDDED,
                RTSP_MAX_INBOUND_BYTES_DEVICE,
                RTSP_MAX_INBOUND_BYTES_SERVER,
                RTSP_MAX_INBOUND_BYTES_HEADEND,
            ),
            max_pending_requests: profile.select(
                RTSP_MAX_PENDING_REQUESTS_EMBEDDED,
                RTSP_MAX_PENDING_REQUESTS_DEVICE,
                RTSP_MAX_PENDING_REQUESTS_SERVER,
                RTSP_MAX_PENDING_REQUESTS_HEADEND,
            ),
            max_session_warnings: profile.select(
                RTSP_MAX_SESSION_WARNINGS_EMBEDDED,
                RTSP_MAX_SESSION_WARNINGS_DEVICE,
                RTSP_MAX_SESSION_WARNINGS_SERVER,
                RTSP_MAX_SESSION_WARNINGS_HEADEND,
            ),
            min_keepalive_interval: profile.select(
                RTSP_MIN_KEEPALIVE_INTERVAL_EMBEDDED,
                RTSP_MIN_KEEPALIVE_INTERVAL_DEVICE,
                RTSP_MIN_KEEPALIVE_INTERVAL_SERVER,
                RTSP_MIN_KEEPALIVE_INTERVAL_HEADEND,
            ),
            max_pending_media_frames: profile.select(
                RTSP_MAX_PENDING_MEDIA_FRAMES_EMBEDDED,
                RTSP_MAX_PENDING_MEDIA_FRAMES_DEVICE,
                RTSP_MAX_PENDING_MEDIA_FRAMES_SERVER,
                RTSP_MAX_PENDING_MEDIA_FRAMES_HEADEND,
            ),
            max_drain_items: profile.select(
                RTSP_MAX_DRAIN_ITEMS_EMBEDDED,
                RTSP_MAX_DRAIN_ITEMS_DEVICE,
                RTSP_MAX_DRAIN_ITEMS_SERVER,
                RTSP_MAX_DRAIN_ITEMS_HEADEND,
            ),
            max_auth_retries: profile.select(
                RTSP_MAX_AUTH_RETRIES_EMBEDDED,
                RTSP_MAX_AUTH_RETRIES_DEVICE,
                RTSP_MAX_AUTH_RETRIES_SERVER,
                RTSP_MAX_AUTH_RETRIES_HEADEND,
            ),
            max_auth_challenges: profile.select(
                RTSP_MAX_AUTH_CHALLENGES_EMBEDDED,
                RTSP_MAX_AUTH_CHALLENGES_DEVICE,
                RTSP_MAX_AUTH_CHALLENGES_SERVER,
                RTSP_MAX_AUTH_CHALLENGES_HEADEND,
            ),
        }
    }

    /// Replace [`Self::max_head_bytes`].
    #[must_use]
    pub fn with_max_head_bytes(mut self, max_head_bytes: usize) -> Self {
        self.max_head_bytes = max_head_bytes;
        self
    }

    /// Replace [`Self::max_message_bytes`].
    #[must_use]
    pub fn with_max_message_bytes(mut self, max_message_bytes: usize) -> Self {
        self.max_message_bytes = max_message_bytes;
        self
    }

    /// Replace [`Self::max_inbound_bytes`].
    #[must_use]
    pub fn with_max_inbound_bytes(mut self, max_inbound_bytes: usize) -> Self {
        self.max_inbound_bytes = max_inbound_bytes;
        self
    }

    /// Replace [`Self::max_pending_requests`].
    #[must_use]
    pub fn with_max_pending_requests(mut self, max_pending_requests: usize) -> Self {
        self.max_pending_requests = max_pending_requests;
        self
    }

    /// Replace [`Self::max_session_warnings`].
    #[must_use]
    pub fn with_max_session_warnings(mut self, max_session_warnings: usize) -> Self {
        self.max_session_warnings = max_session_warnings;
        self
    }

    /// Replace [`Self::min_keepalive_interval`].
    #[must_use]
    pub fn with_min_keepalive_interval(mut self, min_keepalive_interval: Duration) -> Self {
        self.min_keepalive_interval = min_keepalive_interval;
        self
    }

    /// Replace [`Self::max_pending_media_frames`].
    #[must_use]
    pub fn with_max_pending_media_frames(mut self, max_pending_media_frames: usize) -> Self {
        self.max_pending_media_frames = max_pending_media_frames;
        self
    }

    /// Replace [`Self::max_drain_items`].
    #[must_use]
    pub fn with_max_drain_items(mut self, max_drain_items: usize) -> Self {
        self.max_drain_items = max_drain_items;
        self
    }

    /// Replace [`Self::max_auth_retries`].
    #[must_use]
    pub fn with_max_auth_retries(mut self, max_auth_retries: u8) -> Self {
        self.max_auth_retries = max_auth_retries;
        self
    }

    /// Replace [`Self::max_auth_challenges`].
    #[must_use]
    pub fn with_max_auth_challenges(mut self, max_auth_challenges: usize) -> Self {
        self.max_auth_challenges = max_auth_challenges;
        self
    }

    /// Reject limits no session can run with.
    ///
    /// # Errors
    /// [`Error::InvalidLimits`] naming the first zero field.
    pub fn validate(&self) -> Result<(), Error> {
        let nonzero = |value: usize, field| {
            if value == 0 {
                Err(Error::InvalidLimits { field })
            } else {
                Ok(())
            }
        };
        nonzero(self.max_head_bytes, "max_head_bytes")?;
        nonzero(self.max_message_bytes, "max_message_bytes")?;
        nonzero(self.max_inbound_bytes, "max_inbound_bytes")?;
        nonzero(self.max_pending_requests, "max_pending_requests")?;
        nonzero(self.max_session_warnings, "max_session_warnings")?;
        nonzero(self.max_pending_media_frames, "max_pending_media_frames")?;
        nonzero(self.max_drain_items, "max_drain_items")?;
        nonzero(self.max_auth_challenges, "max_auth_challenges")?;
        if self.min_keepalive_interval.is_zero() {
            return Err(Error::InvalidLimits {
                field: "min_keepalive_interval",
            });
        }
        Ok(())
    }
}

#[cfg(test)]
mod presets {
    use super::*;
    use broadcast_core::Profile;

    #[test]
    fn presets_pin_every_server_field_as_a_literal() {
        let server = RtspLimits::for_profile(Profile::Server);
        assert_eq!(server.max_head_bytes, 128 * 1024);
        assert_eq!(server.max_message_bytes, 4 * 1024 * 1024);
        assert_eq!(server.max_inbound_bytes, 4 * 1024 * 1024);
        assert_eq!(server.max_pending_requests, 64);
        assert_eq!(server.max_session_warnings, 128);
        assert_eq!(server.min_keepalive_interval, Duration::from_secs(1));
        assert_eq!(server.max_pending_media_frames, 128);
        assert_eq!(server.max_drain_items, 256);
        assert_eq!(server.max_auth_retries, 4);
        assert_eq!(server.max_auth_challenges, 16);
    }

    #[test]
    fn presets_pin_every_headend_field_as_a_literal() {
        let headend = RtspLimits::for_profile(Profile::Headend);
        assert_eq!(headend.max_head_bytes, 512 * 1024);
        assert_eq!(headend.max_message_bytes, 16 * 1024 * 1024);
        assert_eq!(headend.max_inbound_bytes, 16 * 1024 * 1024);
        assert_eq!(headend.max_pending_requests, 256);
        assert_eq!(headend.max_session_warnings, 512);
        assert_eq!(headend.min_keepalive_interval, Duration::from_secs(1));
        assert_eq!(headend.max_pending_media_frames, 512);
        assert_eq!(headend.max_drain_items, 1024);
        assert_eq!(headend.max_auth_retries, 8);
        assert_eq!(headend.max_auth_challenges, 32);
    }

    #[test]
    fn caps_grow_with_the_profile() {
        let values = Profile::ALL.map(|p| {
            let l = RtspLimits::for_profile(p);
            [
                l.max_head_bytes,
                l.max_message_bytes,
                l.max_inbound_bytes,
                l.max_pending_requests,
                l.max_session_warnings,
                l.max_pending_media_frames,
                l.max_drain_items,
                usize::from(l.max_auth_retries),
                l.max_auth_challenges,
            ]
        });
        assert!(
            values
                .windows(2)
                .all(|w| w[0].iter().zip(w[1].iter()).all(|(a, b)| a <= b))
        );
    }
}
