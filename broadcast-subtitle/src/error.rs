//! Errors reported by the subtitle decoder.

use thiserror::Error as ThisError;

/// A failure that is an error rather than a `Damage` report.
#[derive(Debug, Clone, Copy, PartialEq, Eq, ThisError)]
#[non_exhaustive]
pub enum Error {
    /// The caller's pending-event bound (`SubtitleLimits::max_pending_events`)
    /// is full: drain events with `poll` and push again. The decoder state is
    /// unchanged by the refused push (back-pressure, never a drop).
    #[error("the pending-event queue is full; poll before pushing more")]
    Full,
    /// The PMT descriptor entry does not describe a subtitle service of this
    /// crate's kinds (EN 300 468 Table 26 DVB subtitles, or Table 102
    /// teletext_type 0x02 / 0x05).
    #[error("the descriptor entry is not a subtitle service")]
    NotSubtitles,
    /// One PES's own upper bound on the events it can complete
    /// (`events`) is larger than the caller's pending-event bound
    /// (`limit`), so the PES cannot be accepted even into an empty queue.
    /// The decoder state is unchanged by the refused push. Raise
    /// `max_pending_events` to at least `events` and push the same PES
    /// again; the PES is never split and the bound is never overshot.
    #[error("PES can complete {events} events, more than the pending-event bound {limit}")]
    #[non_exhaustive]
    PesExceedsPendingBound {
        /// Upper bound on the events this one PES can complete.
        events: usize,
        /// The caller's `SubtitleLimits::max_pending_events`.
        limit: usize,
    },
}

/// Convenience result type for this crate.
pub type Result<T> = core::result::Result<T, Error>;
