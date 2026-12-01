//! The monotonic-to-UTC anchor shared by the pull clients and the DASH
//! engine, moved here from `broadcast_common::time` (the `WallClock` and
//! `Anchor` aliases were deleted rather than carried over).

use broadcast_core::stage::Instant;

/// A pure (no clock read) mapping between a monotonic microsecond counter and
/// UTC, anchored by one observed pair: at monotonic [`mono`](Self::mono) the
/// UTC clock read [`utc`](Self::utc). Maps in both directions with wrap-safe
/// `i128` arithmetic, saturating at the range of each output type. The caller
/// supplies the anchor (this type never reads a clock).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MonoUtc {
    /// Monotonic instant at the anchor.
    pub mono: Instant,
    /// UTC instant at the anchor.
    pub utc: jiff::Timestamp,
}

impl MonoUtc {
    /// Build an anchor from a sampled pair.
    pub fn new(mono: Instant, utc: jiff::Timestamp) -> Self {
        Self { mono, utc }
    }

    /// UTC at monotonic instant `now`, saturating at the wall-clock range.
    #[must_use]
    pub fn utc_at(&self, now: Instant) -> jiff::Timestamp {
        let delta = i128::from(now.as_micros()) - i128::from(self.mono.as_micros());
        let us = i128::from(self.utc.as_microsecond()) + delta;
        let us = us.clamp(i128::from(i64::MIN), i128::from(i64::MAX));
        let us = i64::try_from(us).unwrap_or(i64::MAX);
        jiff::Timestamp::from_microsecond(us).unwrap_or(if us < 0 {
            jiff::Timestamp::MIN
        } else {
            jiff::Timestamp::MAX
        })
    }

    /// Monotonic instant at which UTC reaches `utc`, saturating at the
    /// monotonic range.
    #[must_use]
    pub fn mono_for_utc(&self, utc: jiff::Timestamp) -> Instant {
        let delta = i128::from(utc.as_microsecond()) - i128::from(self.utc.as_microsecond());
        let mono = i128::from(self.mono.as_micros()) + delta;
        let mono = mono.clamp(0, i128::from(u64::MAX));
        Instant::from_micros(u64::try_from(mono).unwrap_or(u64::MAX))
    }
}
