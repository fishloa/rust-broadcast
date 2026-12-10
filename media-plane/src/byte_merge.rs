//! [`ByteMerge`] — the one bounded multi-input primitive in the byte layer.
//!
//! # Why this exists, and why it is the only one
//!
//! Rev 1 of the media-plane architecture claimed there was no multi-input
//! shape below the IR layer; rev 2 conceded that was already false — ST
//! 2022-7 hitless (2-input) and RIST bonding (N-input) are on the roadmap,
//! and rev 1 had *cited* 2022-7 to justify one-writer-per-`Trunk` while
//! ignoring that its own inputs are multiple. `ByteMerge` is rev 2's honest
//! answer: **N byte sources reduce to one byte stream at exactly one place**,
//! the byte layer, via exactly one primitive. Every layer above this one
//! (demux, IR transforms, `Trunk`) stays strictly single-input — if a third
//! multi-input shape is ever needed above the byte layer, that is a sign this
//! design is wrong and a real DAG is the answer, not a reason to bolt another
//! ad-hoc merge point onto some other layer.
//!
//! # Messages, not a byte soup
//!
//! **`ByteMerge` operates on discrete messages (one [`bytes::Bytes`] unit per
//! [`ByteMerge::feed`] call), not an undelimited byte stream.** Both policies
//! implemented here need message boundaries to make sense of: [`MergePolicy::FirstArrival`]
//! interleaves whole messages (there is no meaningful "first arrival" of a
//! byte offset inside an undelimited stream), and [`MergePolicy::Failover`]
//! forwards or drops whole messages depending on which source is currently
//! active. A future deduplicating policy needs this even more directly — you
//! cannot recognise two copies of the same datagram by comparing byte
//! ranges, only by comparing whole messages (or, for ST 2022-7 specifically,
//! RTP sequence numbers inside them; see below). The API shape enforces this
//! itself: [`ByteMerge::feed`] takes one `Bytes` per call, not a `&[u8]`
//! slice a caller could concatenate several messages into.
//!
//! # `Hitless2022_7` is deliberately absent, not stubbed
//!
//! SMPTE ST 2022-7 seamless switching dedupes two identical RTP streams by
//! comparing RTP sequence numbers, selecting whichever copy of each sequence
//! number arrives first and discarding the duplicate. Raw `Bytes` cannot
//! express that: telling two arrivals apart as "the same sequence number"
//! needs an RTP header parse and per-stream sequence-number bookkeeping this
//! layer does not have (and should not grow just to make room for a variant —
//! see the "no correct producer" note below). That work lands with #752,
//! where it gets a real implementation. Until then, this crate's
//! [`MergePolicy`] simply does not have a `Hitless2022_7` variant — it is not
//! present as an empty/unimplemented arm, a `todo!()`, or a doc-only stub.
//! This project has already been bitten more than once by shipping a variant
//! with no correct producer behind it; the fix here is to not create another,
//! rather than to add one and hope nobody constructs it. [`MergePolicy`] is
//! `#[non_exhaustive]` specifically so adding `Hitless2022_7` later is
//! additive, not a breaking change to every match arm in the workspace.
//!
//! # Bounding
//!
//! Both types in the byte layer eat remote input directly, and this
//! project's unbounded-allocation incidents have all been in code doing
//! exactly that. `ByteMerge` holds two kinds of state, both bounded
//! independently of call volume:
//!
//! - **Per-source state** (`last_seen`) is a fixed-size array sized at
//!   construction (`num_sources`) — flooding one source with any number of
//!   `feed` calls updates one entry in place, it never grows the array.
//! - **The output queue** is capped at `max_queued`; once full,
//!   [`ByteMerge::feed`] rejects the call outright with
//!   [`MergeError::QueueFull`] rather than growing past the cap or silently
//!   evicting (unlike [`crate::ByteTap`] — a merge feeds a demux pipeline
//!   that is expected to apply its own back-pressure via `demand()`
//!   upstream, so there is no "producer must never see a rejection" contract
//!   here the way there is for a tap).

use alloc::collections::VecDeque;
use alloc::vec;
use alloc::vec::Vec;
use broadcast_core::stage::Instant;
use bytes::Bytes;
use core::time::Duration;
use thiserror::Error;

/// Identifies one of the `N` sources feeding a [`ByteMerge`].
///
/// `ByteMerge` has no notion of what a source *is* — a UDP socket, an RTP
/// session, a T2-MI PLP — only that it is one of `0..num_sources`, assigned
/// by whoever constructs the merge and calls [`ByteMerge::feed`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct SourceId(usize);

impl SourceId {
    /// The source at index `index` of the merge.
    #[must_use]
    pub const fn new(index: usize) -> Self {
        Self(index)
    }

    /// The source's index.
    #[must_use]
    pub const fn get(self) -> usize {
        self.0
    }
}

/// Policy [`ByteMerge`] uses to reduce `N` sources to one output stream.
///
/// `#[non_exhaustive]`: see the [module docs](self) on why `Hitless2022_7`
/// is deliberately not a variant here yet, and why that makes this attribute
/// load-bearing rather than decorative — adding it in #752 must not break
/// every exhaustive `match` in the workspace.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum MergePolicy {
    /// Forward every message from every source, in the order [`ByteMerge::feed`]
    /// is called, with no preference and no deduplication. The plain fan-in
    /// case: whichever source's message arrives first is emitted first.
    FirstArrival,
    /// Prefer `primary`; forward `secondary`'s messages only while `primary`
    /// is considered silent.
    ///
    /// # Silence detection
    ///
    /// `primary` is silent once `silence_timeout` has elapsed since the last
    /// message `primary` produced, checked via [`ByteMerge::on_deadline`]
    /// (there is no background timer — this crate is sans-IO, like
    /// [`crate::ByteStage`], so a driver must call `on_deadline` itself; see
    /// [`ByteMerge::next_deadline`]). A single message from `primary` — even
    /// one that arrives close to the timeout — resets the silence clock, so
    /// a merge does not switch away from a primary that is merely running
    /// late rather than actually down. Before `primary` has produced its
    /// first message at all, the silence clock runs from the arrival time of
    /// the first message either named source (`primary` or `secondary`) fed the merge (a sans-IO merge has no
    /// construction instant of its own), so a primary that is down from the
    /// start is failed over from exactly like one that went quiet later:
    /// the merge reports no deadline only until the very first message
    /// arrives, because until then there is nothing to forward either way.
    /// Secondary traffic arriving inside that initial window is dropped,
    /// exactly as it is while a live primary is within its timeout.
    ///
    /// # Switch-back rule
    ///
    /// **The instant `primary` produces a message again, it immediately
    /// reclaims active status** — that message is forwarded, and any
    /// subsequent `secondary` traffic is dropped until `primary` goes silent
    /// again. This is chosen because "prefer a primary source" only means
    /// something if the merge actually prefers it whenever it is alive, and
    /// no separate hold-down timer is needed to avoid flapping on the
    /// switch-*back* direction: the switch *away* from primary already
    /// required a full `silence_timeout` of no traffic, so a real message
    /// arriving is evidence the source recovered, not jitter — the flapping
    /// this project cares about (switching away on a single late packet) is
    /// what the silence-clock reset above already prevents.
    Failover {
        /// The source [`ByteMerge`] prefers whenever it is producing.
        primary: SourceId,
        /// The source forwarded only while `primary` is silent.
        secondary: SourceId,
        /// How long `primary` must be silent before `secondary` takes over.
        silence_timeout: Duration,
    },
    // `Hitless2022_7` intentionally NOT a variant — see the module docs.
}

/// Errors [`ByteMerge::feed`] can return.
#[derive(Debug, Error, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum MergeError {
    /// `source` is not one of `0..num_sources` for this merge.
    #[error("source {source_id:?} is out of range for a merge with {num_sources} sources")]
    #[non_exhaustive]
    UnknownSource {
        /// The out-of-range source that was fed.
        source_id: SourceId,
        /// How many sources this merge was constructed with.
        num_sources: usize,
    },
    /// The bounded output queue already holds `max_queued` messages awaiting
    /// [`ByteMerge::poll`]; the call was rejected outright and nothing from
    /// it was buffered.
    #[error("merge output queue full: {max_queued} messages already queued for poll()")]
    #[non_exhaustive]
    QueueFull {
        /// The configured queue bound.
        max_queued: usize,
    },
}

/// Reason a [`ByteMerge`] configuration is invalid.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum MergeConfigError {
    /// `num_sources == 0`: a merge with no source can never produce output.
    #[error("ByteMerge num_sources must be > 0")]
    ZeroSources,
    /// `max_queued == 0`: a zero-length output queue rejects every message.
    #[error("ByteMerge max_queued must be > 0")]
    ZeroMaxQueued,
    /// A `Failover` source is outside `0..num_sources`.
    #[error(
        "failover source out of range: primary {primary:?}, secondary {secondary:?} for {num_sources} sources"
    )]
    #[non_exhaustive]
    FailoverOutOfRange {
        /// The configured primary.
        primary: SourceId,
        /// The configured secondary.
        secondary: SourceId,
        /// How many sources this merge was constructed with.
        num_sources: usize,
    },
}

impl MergeConfigError {
    /// The label shown in `Display` (alloc-free, so the `no_std` build has
    /// it too).
    pub fn name(&self) -> &'static str {
        match self {
            Self::ZeroSources => "ByteMerge num_sources must be > 0",
            Self::ZeroMaxQueued => "ByteMerge max_queued must be > 0",
            Self::FailoverOutOfRange { .. } => "failover source out of range",
        }
    }
}

/// The one bounded multi-input primitive in the byte layer: `N` byte sources
/// reduced to one output stream. See the [module docs](self).
#[derive(Debug)]
pub struct ByteMerge {
    policy: MergePolicy,
    num_sources: usize,
    /// Last arrival time seen from each source, indexed by `SourceId.0`.
    /// Fixed-size at construction — bounded per-source state (module docs).
    last_seen: Vec<Option<Instant>>,
    /// Arrival time of the first message from a source *named by the
    /// `Failover` policy* (`primary` or `secondary`; accepted or not). The `Failover` silence clock's origin
    /// while `primary` has not yet been heard from.
    first_seen: Option<Instant>,
    /// Which source `Failover` currently forwards; meaningless (unused)
    /// under `FirstArrival`.
    active: usize,
    queue: VecDeque<(Bytes, Instant)>,
    max_queued: usize,
}

impl ByteMerge {
    /// Construct a merge for `num_sources` sources (`0..num_sources`),
    /// applying `policy`, with its output queue bounded to `max_queued`
    /// messages.
    ///
    /// # Errors
    ///
    /// Returns [`MergeConfigError::ZeroSources`] when `num_sources` is zero
    /// and [`MergeConfigError::ZeroMaxQueued`] when `max_queued` is zero
    /// (both of which the former panicking constructor asserted), and
    /// [`MergeConfigError::FailoverOutOfRange`] when (for
    /// [`MergePolicy::Failover`]) `primary`/`secondary` are not both within
    /// `0..num_sources`.
    pub fn new(
        policy: MergePolicy,
        num_sources: usize,
        max_queued: usize,
    ) -> Result<Self, MergeConfigError> {
        if num_sources == 0 {
            return Err(MergeConfigError::ZeroSources);
        }
        if max_queued == 0 {
            return Err(MergeConfigError::ZeroMaxQueued);
        }
        let active = match &policy {
            MergePolicy::Failover {
                primary, secondary, ..
            } => {
                if primary.0 >= num_sources || secondary.0 >= num_sources {
                    return Err(MergeConfigError::FailoverOutOfRange {
                        primary: *primary,
                        secondary: *secondary,
                        num_sources,
                    });
                }
                primary.0
            }
            MergePolicy::FirstArrival => 0,
        };
        Ok(ByteMerge {
            policy,
            num_sources,
            last_seen: vec![None; num_sources],
            first_seen: None,
            active,
            queue: VecDeque::new(),
            max_queued,
        })
    }

    /// How many sources this merge accepts `feed` calls from.
    pub fn num_sources(&self) -> usize {
        self.num_sources
    }

    /// Messages currently queued, awaiting [`ByteMerge::poll`]. Never
    /// exceeds the `max_queued` bound this merge was constructed with.
    pub fn len(&self) -> usize {
        self.queue.len()
    }

    /// `true` if no messages are currently queued.
    pub fn is_empty(&self) -> bool {
        self.queue.is_empty()
    }

    /// Feed one discrete message from `source`, observed at `at`.
    ///
    /// Whether it is forwarded to [`ByteMerge::poll`] depends on the policy:
    /// every message is forwarded under [`MergePolicy::FirstArrival`]; under
    /// [`MergePolicy::Failover`] only the currently-active source's messages
    /// are (see that variant's docs for exactly when that is, and the
    /// switch-back rule).
    ///
    /// Returns [`MergeError::UnknownSource`] if `source` is out of range, or
    /// [`MergeError::QueueFull`] if the output queue is already at its bound
    /// — in both cases nothing from this call is buffered **and no state
    /// changes**: a rejected message does not reset the `Failover` silence
    /// clock or reclaim the active source (otherwise a primary whose traffic
    /// is being discarded under back-pressure would keep the merge from ever
    /// failing over).
    pub fn feed(&mut self, source: SourceId, msg: Bytes, at: Instant) -> Result<(), MergeError> {
        if source.0 >= self.num_sources {
            return Err(MergeError::UnknownSource {
                source_id: source,
                num_sources: self.num_sources,
            });
        }

        // Decide first, mutate after: a message rejected for `QueueFull`
        // must leave `last_seen`/`first_seen`/`active` untouched.
        let (forward, new_active) = match &self.policy {
            MergePolicy::FirstArrival => (true, self.active),
            MergePolicy::Failover {
                primary, secondary, ..
            } => {
                if source.0 == primary.0 {
                    // Switch-back rule: primary reclaims active status the
                    // instant it produces a message.
                    (true, primary.0)
                } else if source.0 == secondary.0 {
                    (self.active == secondary.0, self.active)
                } else {
                    // Neither named source: Failover only defines behaviour
                    // for its two named sources, so a third source's traffic
                    // is silently uninvolved rather than an error.
                    (false, self.active)
                }
            }
        };

        if forward && self.queue.len() >= self.max_queued {
            return Err(MergeError::QueueFull {
                max_queued: self.max_queued,
            });
        }
        self.last_seen[source.0] = Some(at);
        // Only the two named sources arm the clock: a third source's
        // traffic is "uninvolved" under `Failover`, so it must not start
        // `primary`'s silence clock either.
        if let MergePolicy::Failover {
            primary, secondary, ..
        } = &self.policy
            && (source.0 == primary.0 || source.0 == secondary.0)
        {
            self.first_seen.get_or_insert(at);
        }
        self.active = new_active;
        if forward {
            self.queue.push_back((msg, at));
        }
        Ok(())
    }

    /// Pull the next merged message, in the order it was forwarded by
    /// [`ByteMerge::feed`].
    pub fn poll(&mut self) -> Option<(Bytes, Instant)> {
        self.queue.pop_front()
    }

    /// When [`ByteMerge::on_deadline`] should next be called to check a
    /// [`MergePolicy::Failover`] silence timeout.
    ///
    /// `None` under [`MergePolicy::FirstArrival`] (arrival-driven, no clock
    /// needed) and under `Failover` before any source has produced a first
    /// message (see that variant's docs).
    pub fn next_deadline(&self) -> Option<Instant> {
        match &self.policy {
            MergePolicy::FirstArrival => None,
            MergePolicy::Failover {
                primary,
                silence_timeout,
                ..
            } => self
                .primary_clock_origin(primary.0)
                .map(|t| t.saturating_add(*silence_timeout)),
        }
    }

    /// Where `primary`'s silence clock starts: its last message, or, if it
    /// has never spoken, the first message any source delivered.
    fn primary_clock_origin(&self, primary: usize) -> Option<Instant> {
        self.last_seen[primary].or(self.first_seen)
    }

    /// Drive time-based transitions: under [`MergePolicy::Failover`], switch
    /// to `secondary` if `primary` has been silent for at least
    /// `silence_timeout` as of `now`. A no-op under [`MergePolicy::FirstArrival`].
    pub fn on_deadline(&mut self, now: Instant) {
        if let MergePolicy::Failover {
            primary,
            secondary,
            silence_timeout,
        } = &self.policy
            && let Some(last) = self.primary_clock_origin(primary.0)
            && now.saturating_duration_since(last) >= *silence_timeout
        {
            self.active = secondary.0;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::format;

    /// `FirstArrival` must interleave two sources exactly in the order
    /// `feed` was called, regardless of which source each call came from.
    #[test]
    fn first_arrival_interleaves_two_sources_in_arrival_order() {
        let mut merge = ByteMerge::new(MergePolicy::FirstArrival, 2, 8).unwrap();
        let a = SourceId::new(0);
        let b = SourceId::new(1);

        merge
            .feed(a, Bytes::from_static(b"a0"), Instant::from_nanos(0))
            .unwrap();
        merge
            .feed(b, Bytes::from_static(b"b0"), Instant::from_nanos(1))
            .unwrap();
        merge
            .feed(a, Bytes::from_static(b"a1"), Instant::from_nanos(2))
            .unwrap();
        merge
            .feed(b, Bytes::from_static(b"b1"), Instant::from_nanos(3))
            .unwrap();

        assert_eq!(
            merge.poll(),
            Some((Bytes::from_static(b"a0"), Instant::from_nanos(0)))
        );
        assert_eq!(
            merge.poll(),
            Some((Bytes::from_static(b"b0"), Instant::from_nanos(1)))
        );
        assert_eq!(
            merge.poll(),
            Some((Bytes::from_static(b"a1"), Instant::from_nanos(2)))
        );
        assert_eq!(
            merge.poll(),
            Some((Bytes::from_static(b"b1"), Instant::from_nanos(3)))
        );
        assert_eq!(merge.poll(), None);
    }

    /// `Failover` must not switch before the silence timeout, must not flap
    /// on a single late (but still-within-timeout) primary message, must
    /// switch once the timeout genuinely elapses, and must switch straight
    /// back the instant primary is heard from again.
    #[test]
    fn failover_switches_after_timeout_not_on_single_late_message_then_switches_back() {
        let primary = SourceId::new(0);
        let secondary = SourceId::new(1);
        let silence_timeout = Duration::from_millis(100);
        let mut merge = ByteMerge::new(
            MergePolicy::Failover {
                primary,
                secondary,
                silence_timeout,
            },
            2,
            8,
        )
        .unwrap();

        // t=0: primary speaks. Active is primary; forwarded.
        merge
            .feed(primary, Bytes::from_static(b"p0"), Instant::from_nanos(0))
            .unwrap();
        assert_eq!(
            merge.poll(),
            Some((Bytes::from_static(b"p0"), Instant::from_nanos(0)))
        );

        // While primary is active, secondary's traffic is dropped, not queued.
        merge
            .feed(
                secondary,
                Bytes::from_static(b"s-dropped"),
                Instant::from_nanos(10),
            )
            .unwrap();
        assert_eq!(merge.poll(), None);

        // t=50ms: well within the 100ms timeout — must not switch.
        merge.on_deadline(Instant::from_nanos(50_000_000));

        // t=90ms: primary speaks again — "a single late message" arriving
        // close to (but before) the timeout. This MUST reset the silence
        // clock rather than merely being noted: if it didn't, the next
        // on_deadline at t=150ms (60ms after t=90ms, well under the 100ms
        // timeout) would incorrectly see 150ms since t=0 and switch.
        merge
            .feed(
                primary,
                Bytes::from_static(b"p-late"),
                Instant::from_nanos(90_000_000),
            )
            .unwrap();
        assert_eq!(
            merge.poll(),
            Some((
                Bytes::from_static(b"p-late"),
                Instant::from_nanos(90_000_000)
            ))
        );

        // t=150ms: only 60ms since the t=90ms reset — must NOT have switched.
        merge.on_deadline(Instant::from_nanos(150_000_000));
        merge
            .feed(
                secondary,
                Bytes::from_static(b"s-still-dropped"),
                Instant::from_nanos(150_000_000),
            )
            .unwrap();
        assert_eq!(
            merge.poll(),
            None,
            "must not have flapped to secondary on a single late primary message"
        );

        // t=200ms: 110ms since t=90ms — genuinely silent past the timeout.
        merge.on_deadline(Instant::from_nanos(200_000_000));
        merge
            .feed(
                secondary,
                Bytes::from_static(b"s0"),
                Instant::from_nanos(200_000_000),
            )
            .unwrap();
        assert_eq!(
            merge.poll(),
            Some((Bytes::from_static(b"s0"), Instant::from_nanos(200_000_000))),
            "must have switched to secondary once genuinely silent past the timeout"
        );

        // Primary returns: reclaims active status immediately (switch-back
        // rule), and secondary is dropped again from this point on.
        merge
            .feed(
                primary,
                Bytes::from_static(b"p-back"),
                Instant::from_nanos(210_000_000),
            )
            .unwrap();
        assert_eq!(
            merge.poll(),
            Some((
                Bytes::from_static(b"p-back"),
                Instant::from_nanos(210_000_000)
            ))
        );
        merge
            .feed(
                secondary,
                Bytes::from_static(b"s-dropped-again"),
                Instant::from_nanos(220_000_000),
            )
            .unwrap();
        assert_eq!(merge.poll(), None);
    }

    /// Per-source state must be bounded: flooding one source far beyond the
    /// queue cap must not grow `num_sources()`, and the output queue itself
    /// must stay capped, rejecting the overflow outright.
    #[test]
    fn per_source_state_and_output_queue_are_bounded_under_flood() {
        let max_queued = 4;
        let mut merge = ByteMerge::new(MergePolicy::FirstArrival, 2, max_queued).unwrap();

        let mut full_errors = 0usize;
        for i in 0..10_000u64 {
            match merge.feed(
                SourceId::new(0),
                Bytes::from_static(b"x"),
                Instant::from_nanos(i),
            ) {
                Ok(()) => {}
                Err(MergeError::QueueFull { max_queued: cap }) => {
                    assert_eq!(cap, max_queued);
                    full_errors += 1;
                }
                Err(other) => panic!("unexpected error: {other:?}"),
            }
            assert!(
                merge.len() <= max_queued,
                "queue exceeded its bound mid-flood"
            );
        }

        // Fixed per-source state never grew from the flood.
        assert_eq!(merge.num_sources(), 2);
        // The queue is exactly full (never more), and the flood was mostly
        // rejected once it was.
        assert_eq!(merge.len(), max_queued);
        assert!(full_errors > 0, "flood should have hit the queue bound");

        let mut drained = 0usize;
        while merge.poll().is_some() {
            drained += 1;
        }
        assert_eq!(drained, max_queued);
    }

    /// W4: a primary that is down from the start must still be failed over
    /// from. Reverting `primary_clock_origin`'s `first_seen` fallback makes
    /// `next_deadline` `None` and secondary traffic dropped forever.
    #[test]
    fn failover_covers_a_primary_that_never_spoke() {
        let primary = SourceId::new(0);
        let secondary = SourceId::new(1);
        let mut merge = ByteMerge::new(
            MergePolicy::Failover {
                primary,
                secondary,
                silence_timeout: Duration::from_millis(100),
            },
            2,
            8,
        )
        .unwrap();
        assert_eq!(merge.next_deadline(), None, "nothing seen yet");
        merge
            .feed(
                secondary,
                Bytes::from_static(b"s0"),
                Instant::from_nanos(1_000_000),
            )
            .unwrap();
        assert_eq!(merge.poll(), None, "inside the initial window: dropped");
        assert_eq!(
            merge.next_deadline(),
            Some(Instant::from_nanos(101_000_000))
        );
        merge.on_deadline(Instant::from_nanos(101_000_000));
        merge
            .feed(
                secondary,
                Bytes::from_static(b"s1"),
                Instant::from_nanos(102_000_000),
            )
            .unwrap();
        assert_eq!(
            merge.poll(),
            Some((Bytes::from_static(b"s1"), Instant::from_nanos(102_000_000)))
        );
    }

    /// W5: a primary message rejected with `QueueFull` must not reset the
    /// silence clock, and a rejected secondary-side flip must not occur.
    #[test]
    fn rejected_message_does_not_mutate_failover_state() {
        let primary = SourceId::new(0);
        let secondary = SourceId::new(1);
        let mut merge = ByteMerge::new(
            MergePolicy::Failover {
                primary,
                secondary,
                silence_timeout: Duration::from_millis(100),
            },
            2,
            1,
        )
        .unwrap();
        merge
            .feed(primary, Bytes::from_static(b"p0"), Instant::from_nanos(0))
            .unwrap();
        // Queue (cap 1) is now full; every further primary message is rejected.
        let err = merge
            .feed(
                primary,
                Bytes::from_static(b"p1"),
                Instant::from_nanos(90_000_000),
            )
            .unwrap_err();
        assert_eq!(err, MergeError::QueueFull { max_queued: 1 });
        assert_eq!(
            merge.next_deadline(),
            Some(Instant::from_nanos(100_000_000)),
            "rejected message must not have moved the silence clock"
        );
        // Drain; at t=100ms primary (last accepted at 0) is silent -> secondary.
        assert_eq!(
            merge.poll().map(|(b, _)| b),
            Some(Bytes::from_static(b"p0"))
        );
        merge.on_deadline(Instant::from_nanos(100_000_000));
        merge
            .feed(
                secondary,
                Bytes::from_static(b"s0"),
                Instant::from_nanos(100_000_001),
            )
            .unwrap();
        assert_eq!(
            merge.poll(),
            Some((Bytes::from_static(b"s0"), Instant::from_nanos(100_000_001)))
        );
        // Rejected primary return must not reclaim active either.
        merge
            .feed(
                secondary,
                Bytes::from_static(b"s1"),
                Instant::from_nanos(100_000_002),
            )
            .unwrap();
        let err = merge
            .feed(
                primary,
                Bytes::from_static(b"p-back"),
                Instant::from_nanos(100_000_003),
            )
            .unwrap_err();
        assert_eq!(err, MergeError::QueueFull { max_queued: 1 });
        assert_eq!(
            merge.poll().map(|(b, _)| b),
            Some(Bytes::from_static(b"s1"))
        );
        merge
            .feed(
                secondary,
                Bytes::from_static(b"s2"),
                Instant::from_nanos(100_000_004),
            )
            .unwrap();
        assert_eq!(
            merge.poll(),
            Some((Bytes::from_static(b"s2"), Instant::from_nanos(100_000_004))),
            "rejected primary message must not have reclaimed active"
        );
    }

    fn failover_merge() -> ByteMerge {
        ByteMerge::new(
            MergePolicy::Failover {
                primary: SourceId::new(0),
                secondary: SourceId::new(1),
                silence_timeout: Duration::from_millis(100),
            },
            3,
            8,
        )
        .unwrap()
    }

    fn feed_at(m: &mut ByteMerge, src: usize, tag: &'static [u8], ns: u64) {
        m.feed(
            SourceId::new(src),
            Bytes::from_static(tag),
            Instant::from_nanos(ns),
        )
        .unwrap();
    }

    fn polled(m: &mut ByteMerge) -> Option<&'static [u8]> {
        m.poll().map(|(b, _)| match &b[..] {
            b"p0" => &b"p0"[..],
            b"p1" => b"p1",
            b"s0" => b"s0",
            b"s1" => b"s1",
            b"x" => b"x",
            _ => b"?",
        })
    }

    /// (a) primary speaks first: its own `last_seen` governs, not the
    /// (earlier) secondary arrival.
    #[test]
    fn primary_last_seen_wins_over_first_seen() {
        let mut m = failover_merge();
        feed_at(&mut m, 1, b"s0", 0); // dropped, arms first_seen = 0
        feed_at(&mut m, 0, b"p0", 90_000_000);
        assert_eq!(polled(&mut m), Some(&b"p0"[..]));
        assert_eq!(m.next_deadline(), Some(Instant::from_nanos(190_000_000)));
        m.on_deadline(Instant::from_nanos(150_000_000));
        feed_at(&mut m, 1, b"s1", 150_000_000);
        assert_eq!(
            polled(&mut m),
            None,
            "primary spoke at 90ms: not silent yet"
        );
    }

    /// (b) primary starts late, inside the initial window, and reclaims.
    #[test]
    fn primary_starting_inside_the_initial_window_stays_active() {
        let mut m = failover_merge();
        feed_at(&mut m, 1, b"s0", 0);
        assert_eq!(polled(&mut m), None);
        feed_at(&mut m, 0, b"p0", 50_000_000);
        assert_eq!(polled(&mut m), Some(&b"p0"[..]));
        m.on_deadline(Instant::from_nanos(120_000_000));
        feed_at(&mut m, 1, b"s1", 120_000_000);
        assert_eq!(polled(&mut m), None, "clock restarted at primary's 50ms");
    }

    /// (c) switch-back after failing over from a never-spoken primary.
    #[test]
    fn primary_reclaims_after_failover_from_never_spoken() {
        let mut m = failover_merge();
        feed_at(&mut m, 1, b"s0", 0);
        m.on_deadline(Instant::from_nanos(100_000_000));
        feed_at(&mut m, 1, b"s1", 100_000_000);
        assert_eq!(polled(&mut m), Some(&b"s1"[..]));
        feed_at(&mut m, 0, b"p0", 110_000_000);
        assert_eq!(polled(&mut m), Some(&b"p0"[..]));
        feed_at(&mut m, 1, b"s0", 120_000_000);
        assert_eq!(polled(&mut m), None, "primary reclaimed active");
    }

    /// (d) a third source's traffic must not arm the primary's clock.
    #[test]
    fn third_source_does_not_arm_the_failover_clock() {
        let mut m = failover_merge();
        feed_at(&mut m, 2, b"x", 0);
        assert_eq!(m.next_deadline(), None);
        m.on_deadline(Instant::from_nanos(1_000_000_000));
        feed_at(&mut m, 1, b"s0", 1_000_000_000);
        assert_eq!(polled(&mut m), None, "never failed over: nothing armed");
        assert_eq!(
            m.next_deadline(),
            Some(Instant::from_nanos(1_100_000_000)),
            "clock armed by the secondary's first message, not the third's"
        );
    }

    #[test]
    fn unknown_source_is_rejected() {
        let mut merge = ByteMerge::new(MergePolicy::FirstArrival, 2, 4).unwrap();
        let err = merge
            .feed(SourceId::new(5), Bytes::from_static(b"x"), Instant::ZERO)
            .unwrap_err();
        assert_eq!(
            err,
            MergeError::UnknownSource {
                source_id: SourceId::new(5),
                num_sources: 2,
            }
        );
        assert!(merge.is_empty());
    }

    /// The typed replacement for the former `zero_sources_panics`: a zero
    /// source count is [`MergeConfigError::ZeroSources`], not a panic.
    #[test]
    fn zero_sources_is_error() {
        let err = ByteMerge::new(MergePolicy::FirstArrival, 0, 4).unwrap_err();
        assert_eq!(err, MergeConfigError::ZeroSources);
        assert_eq!(err.name(), "ByteMerge num_sources must be > 0");
    }

    /// The typed replacement for the former `zero_max_queued_panics`: a zero
    /// output-queue bound is [`MergeConfigError::ZeroMaxQueued`], not a panic.
    #[test]
    fn zero_max_queued_is_error() {
        let err = ByteMerge::new(MergePolicy::FirstArrival, 2, 0).unwrap_err();
        assert_eq!(err, MergeConfigError::ZeroMaxQueued);
        assert_eq!(err.name(), "ByteMerge max_queued must be > 0");
    }

    #[test]
    fn failover_out_of_range_source_is_error() {
        let err = ByteMerge::new(
            MergePolicy::Failover {
                primary: SourceId::new(0),
                secondary: SourceId::new(9),
                silence_timeout: Duration::from_millis(1),
            },
            2,
            4,
        )
        .unwrap_err();
        assert!(matches!(err, MergeConfigError::FailoverOutOfRange { .. }));
        assert_eq!(err.name(), "failover source out of range");
    }

    #[test]
    fn first_arrival_needs_no_deadline_and_ignores_one() {
        let mut merge = ByteMerge::new(MergePolicy::FirstArrival, 2, 4).unwrap();
        merge
            .feed(SourceId::new(1), Bytes::from_static(b"x"), Instant::ZERO)
            .unwrap();
        assert_eq!(merge.next_deadline(), None);
        merge.on_deadline(Instant::from_nanos(u64::MAX));
        assert_eq!(
            merge.poll(),
            Some((Bytes::from_static(b"x"), Instant::ZERO))
        );
    }

    #[test]
    fn a_source_id_reports_its_index() {
        assert_eq!(SourceId::new(3).get(), 3);
    }

    /// A merge with a queued forwarded message is not empty; draining it
    /// empties it again.
    #[test]
    fn a_merge_is_empty_only_while_its_output_queue_is() {
        let mut merge = ByteMerge::new(MergePolicy::FirstArrival, 2, 4).unwrap();
        assert!(merge.is_empty(), "a fresh merge holds nothing");
        merge
            .feed(SourceId::new(0), Bytes::from_static(b"x"), Instant::ZERO)
            .unwrap();
        assert!(!merge.is_empty(), "a forwarded message is queued");
        assert_eq!(
            merge.poll(),
            Some((Bytes::from_static(b"x"), Instant::ZERO))
        );
        assert!(merge.is_empty(), "a drained merge holds nothing again");
    }

    /// Every [`MergeConfigError`] renders a `Display` message naming the
    /// field it constrains (never an empty string).
    #[test]
    fn merge_config_error_display_names_its_field() {
        assert_eq!(
            format!("{}", MergeConfigError::ZeroSources),
            "ByteMerge num_sources must be > 0"
        );
        assert_eq!(
            format!("{}", MergeConfigError::ZeroMaxQueued),
            "ByteMerge max_queued must be > 0"
        );
        let out_of_range = format!(
            "{}",
            MergeConfigError::FailoverOutOfRange {
                primary: SourceId::new(0),
                secondary: SourceId::new(9),
                num_sources: 2,
            }
        );
        assert_eq!(
            out_of_range,
            "failover source out of range: primary SourceId(0), secondary SourceId(9) for 2 sources"
        );
    }
}
