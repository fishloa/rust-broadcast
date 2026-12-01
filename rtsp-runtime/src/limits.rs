//! The caller's bounds on one RTSP session: framing caps, queue depths and the
//! keepalive floor. The library supplies no number, so there is no `Default`.

use core::time::Duration;

use crate::error::Error;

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
