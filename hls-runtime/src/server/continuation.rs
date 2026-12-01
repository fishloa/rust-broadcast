//! Where the next origin of a programme starts its public numbering.
//!
//! A replacement origin (a reconnect, or the route a reload replaced) runs over a fresh
//! `Trunk` that numbers its segments from 1, so the Media Sequence Number and the Discontinuity
//! Sequence Number clients see must be carried over or they would decrease
//! (RFC 8216bis §6.2.2). The arithmetic is here, sans-IO and clock-free; the caller supplies
//! the facts it holds (the previous origin's tail, and the lower bounds an archive imposes) as
//! plain values.

use super::{HlsOrigin, HlsOriginConfig};

/// The largest Media Sequence Number an origin can start from: every origin sequence number is
/// a `u32`, and `offset + u32::MAX` must fit a `u64`.
pub const MAX_MEDIA_SEQUENCE_OFFSET: u64 = u64::MAX - u32::MAX as u64;

/// What an origin leaves for its successor: the facts [`HlsContinuation::after`] reads.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OriginTail {
    next_media_sequence: u64,
    discontinuity_sequence_after: u64,
}

impl OriginTail {
    /// The tail of `origin` now: its [`HlsOrigin::next_media_sequence`] (the number its *open*
    /// segment was shown with is skipped, as its parts were already served) and its
    /// [`HlsOrigin::discontinuity_sequence_after`].
    pub fn of(origin: &HlsOrigin) -> Self {
        OriginTail {
            next_media_sequence: origin.next_media_sequence().value(),
            discontinuity_sequence_after: origin.discontinuity_sequence_after(),
        }
    }

    /// The tail of an origin whose numbers the caller already holds.
    pub const fn new(next_media_sequence: u64, discontinuity_sequence_after: u64) -> Self {
        OriginTail {
            next_media_sequence,
            discontinuity_sequence_after,
        }
    }

    /// The next Media Sequence Number the origin would have shown.
    pub const fn next_media_sequence(&self) -> u64 {
        self.next_media_sequence
    }

    /// The Discontinuity Sequence Number of the origin's newest segment.
    pub const fn discontinuity_sequence_after(&self) -> u64 {
        self.discontinuity_sequence_after
    }
}

/// The numbering a successor origin starts from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HlsContinuation {
    media_sequence_offset: u64,
    discontinuity_sequence: u64,
}

/// Why [`HlsContinuation::after`] could not continue the numbering.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum ContinuationError {
    /// The numbering to continue from is above [`MAX_MEDIA_SEQUENCE_OFFSET`]: no origin can show
    /// a number above it, and clamping would reissue numbers already served.
    #[error(
        "the media sequence to continue from ({requested}) leaves no room for u32 sequence numbers"
    )]
    #[non_exhaustive]
    MediaSequenceExhausted {
        /// The offset the inputs asked for.
        requested: u64,
    },
}

impl ContinuationError {
    /// Builds [`Self::MediaSequenceExhausted`].
    #[must_use]
    pub fn media_sequence_exhausted(requested: u64) -> Self {
        Self::MediaSequenceExhausted { requested }
    }
}

impl HlsContinuation {
    /// The numbering after `previous` (if any), never at or below any of `lower_bounds`: the
    /// numbers the previous origin showed, then whatever a DVR archive or an earlier recorder of
    /// the same archive already holds. The discontinuity sequence is the previous origin's, or
    /// `0` without one.
    ///
    /// # Errors
    /// [`ContinuationError::MediaSequenceExhausted`] when the offset would exceed
    /// [`MAX_MEDIA_SEQUENCE_OFFSET`].
    pub fn after(
        previous: Option<OriginTail>,
        lower_bounds: &[u64],
    ) -> Result<Self, ContinuationError> {
        let media_sequence_offset = lower_bounds
            .iter()
            .copied()
            .chain(previous.map(|p| p.next_media_sequence))
            .max()
            .unwrap_or(0);
        if media_sequence_offset > MAX_MEDIA_SEQUENCE_OFFSET {
            return Err(ContinuationError::MediaSequenceExhausted {
                requested: media_sequence_offset,
            });
        }
        Ok(HlsContinuation {
            media_sequence_offset,
            discontinuity_sequence: previous.map_or(0, |p| p.discontinuity_sequence_after),
        })
    }

    /// The Media Sequence Number offset: `HlsOrigin::media_sequence_offset` of the successor.
    pub const fn media_sequence_offset(&self) -> u64 {
        self.media_sequence_offset
    }

    /// The Discontinuity Sequence Number the successor's playlist starts at.
    pub const fn discontinuity_sequence(&self) -> u64 {
        self.discontinuity_sequence
    }
}

impl HlsOriginConfig {
    /// Starts this origin's numbering where `continuation` says: the media sequence offset and
    /// the discontinuity sequence together.
    #[must_use]
    pub fn with_continuation(self, continuation: HlsContinuation) -> Self {
        self.with_media_sequence_offset(continuation.media_sequence_offset)
            .with_discontinuity_sequence(continuation.discontinuity_sequence)
    }
}
