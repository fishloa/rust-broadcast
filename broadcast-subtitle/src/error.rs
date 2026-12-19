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
}

/// Convenience result type for this crate.
pub type Result<T> = core::result::Result<T, Error>;
