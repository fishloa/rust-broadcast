//! The queue a segmenter publishes through to a [`Trunk`](crate::trunk::Trunk)
//! without ever blocking: parts and finished segments wait here in stream
//! order and [`drain_publish_queue`] hands them to the [`SegmentWriter`] as far
//! as it will take them, force-expiring a stalled DVR pin when the queue has
//! waited too long or grown too deep, by the caller's [`PublishQueueLimits`].

use std::collections::VecDeque;
use std::time::Duration;

use broadcast_core::stage;

use transmux::ll_hls::PartInfo;

use crate::ids::SegmentSeq;
use crate::trunk::{PartEntry, SegmentEntry, SegmentWriter, TryPublishSegmentError};
use broadcast_hls::PartIndex;

/// The caller's bounds of a segmenter's pending-publish queue.
///
/// The library supplies no value for any field:
///
/// ```compile_fail
/// let _ = media_plane::publish_queue::PublishQueueLimits::default();
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct PublishQueueLimits {
    /// Hard cap on the number of **segments** (not parts: a part always rides
    /// behind its own segment, and a stuck segment cannot itself unstick a
    /// later part, so a queued part says nothing about how deep the real
    /// backlog is) queued in a segmenter's pending-publish queue. It bounds
    /// memory even before `max_wait` elapses, for a DVR pin that never
    /// advances at all (a permanently stalled disk, say): once that many
    /// segments have accumulated behind the stuck one, whichever
    /// `ArchiveOverrun::StallIngest` pin is blocking it is force-expired
    /// immediately.
    pub max_queued_segments: usize,
    /// How long the oldest entry in the queue may wait before the segmenter
    /// force-expires whichever `ArchiveOverrun::StallIngest` pin is blocking
    /// it ([`SegmentWriter::expire_stalled_pins`]) and retries: a stalled DVR
    /// pin must not freeze live output past this bound.
    pub max_wait: Duration,
}

/// One item queued by the segmenter's non-blocking publish —
/// either a live part or a finished segment, in the exact order they were
/// meant to reach [`SegmentWriter`], so a later segment's parts can never
/// appear before an earlier segment still stuck in the queue.
#[non_exhaustive]
pub enum PendingPublish {
    /// A closed LL-HLS part, held until the trunk can accept it.
    Part(PartEntry),
    /// A finished segment, held until the trunk's segment log can accept it.
    Segment(SegmentEntry),
}

/// Converts a closed part to the `Trunk`'s [`PartEntry`] shape.
pub fn part_entry(part: PartInfo) -> PartEntry {
    PartEntry::new(
        part.bytes,
        SegmentSeq::new(part.segment_seq),
        PartIndex::new(part.part_index.value()),
        part.duration,
        part.independent,
    )
}

/// Drain `pending` into `segment_writer` from the front for as long as items keep
/// going through, in order; see a segmenter's `drain_pending`.
pub fn drain_publish_queue(
    segment_writer: &mut SegmentWriter,
    pending: &mut VecDeque<PendingPublish>,
    pending_since: &mut Option<stage::Instant>,
    limits: PublishQueueLimits,
    now: stage::Instant,
) {
    loop {
        let Some(item) = pending.pop_front() else {
            *pending_since = None;
            return;
        };
        match item {
            PendingPublish::Part(part) => {
                segment_writer.publish_part(part);
                // The front item just published — whatever stall episode
                // `pending_since` was tracking (if any) is over. Reset it
                // here, not only when the queue drains empty, so a LATER
                // item that stalls starts its own fresh clock instead of
                // inheriting a stale timestamp from an earlier, already-
                // resolved stall (which would let `PublishQueueLimits::max_wait`
                // appear to have already elapsed for a stall that just
                // started).
                *pending_since = None;
            }
            PendingPublish::Segment(entry) => {
                match segment_writer.try_publish_segment(entry) {
                    Ok(()) => {
                        *pending_since = None;
                    }
                    Err(TryPublishSegmentError::NonMonotonic(e)) => {
                        // Should not happen: `try_new`/`apply_track_change`
                        // seed numbering from `next_sequence_number`. Not a
                        // reason to tear down the whole session — log and
                        // drop this one entry, exactly this crate's general
                        // "a segmentation defect on one program must not
                        // take the route down" posture.
                        tracing::error!(
                            error = %e,
                            "dropping a segment with a non-monotonic sequence_number"
                        );
                        *pending_since = None;
                    }
                    Err(TryPublishSegmentError::WouldStall(entry)) => {
                        pending.push_front(PendingPublish::Segment(entry));
                        let since = *pending_since.get_or_insert(now);
                        let waited_too_long =
                            now.saturating_duration_since(since) >= limits.max_wait;
                        // Segments only — see `PublishQueueLimits::max_queued_segments`'s
                        // own doc for why a queued part must not count
                        // toward this cap.
                        let queued_segments = pending
                            .iter()
                            .filter(|item| matches!(item, PendingPublish::Segment(_)))
                            .count();
                        let queue_too_deep = queued_segments >= limits.max_queued_segments;
                        if (waited_too_long || queue_too_deep)
                            && segment_writer.expire_stalled_pins() > 0
                        {
                            // The blocking pin just gave up (Terminated, not
                            // silently gapped — see `expire_stalled_pins`'s
                            // own doc): retry immediately rather than
                            // waiting for the next call.
                            continue;
                        }
                        return;
                    }
                }
            }
        }
    }
}

#[cfg(test)]
pub(crate) const TEST_PENDING_PUBLISH_QUEUE_CAP: usize = 8;
#[cfg(test)]
pub(crate) const TEST_PENDING_PUBLISH_MAX_WAIT: Duration = Duration::from_secs(30);

#[cfg(test)]
pub(crate) fn test_publish_limits() -> PublishQueueLimits {
    PublishQueueLimits {
        max_queued_segments: TEST_PENDING_PUBLISH_QUEUE_CAP,
        max_wait: TEST_PENDING_PUBLISH_MAX_WAIT,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::trunk::{ArchiveOverrun, Trunk, TrunkConfig};
    use broadcast_core::stage;

    use test_harness::values::nz;
    fn segment(seq: u32) -> SegmentEntry {
        SegmentEntry::new(
            vec![0u8; 4],
            SegmentSeq::new(seq),
            Duration::from_secs(1),
            stage::Instant::from_nanos(0),
            false,
        )
    }

    /// Parts and segments queued in stream order reach the writer in that order
    /// and leave the queue empty with its stall clock reset.
    #[test]
    fn a_drained_queue_is_empty_with_no_stall_clock() {
        let trunk = Trunk::new(
            TrunkConfig::for_test()
                .with_timed_capacity(nz(8))
                .with_sparse_capacity(nz(8))
                .with_segment_capacity(nz(8))
                .with_event_capacity(nz(8))
                .with_part_capacity(nz(8)),
        );
        let mut writer = trunk.segment_writer().expect("segment writer");
        let mut pending = VecDeque::from([PendingPublish::Segment(segment(1))]);
        let mut since = Some(stage::Instant::ZERO);
        drain_publish_queue(
            &mut writer,
            &mut pending,
            &mut since,
            test_publish_limits(),
            stage::Instant::ZERO,
        );
        assert!(pending.is_empty());
        assert!(since.is_none());
    }

    /// A queue deeper than [`TEST_PENDING_PUBLISH_QUEUE_CAP`] behind a
    /// `StallIngest` pin returns after force-expiring the pin and draining,
    /// rather than spinning on the same stalled entry: the depth bound is a
    /// real upper bound on memory even before the wall-clock deadline elapses.
    #[test]
    fn a_deep_queue_behind_a_stalled_pin_expires_it_and_drains() {
        let trunk = Trunk::new(
            TrunkConfig::for_test()
                .with_timed_capacity(nz(8))
                .with_sparse_capacity(nz(8))
                .with_segment_capacity(nz(1))
                .with_event_capacity(nz(8))
                .with_part_capacity(nz(8)),
        );
        let mut writer = trunk.segment_writer().expect("segment writer");
        let mut pin = trunk.pin_segments(ArchiveOverrun::StallIngest);
        writer
            .try_publish_segment(segment(1))
            .expect("the first segment fits");

        // Deeper than the cap, with the pin never advanced: the first retry
        // would stall, so only the depth bound can resolve it.
        let mut pending: VecDeque<PendingPublish> = (2..=TEST_PENDING_PUBLISH_QUEUE_CAP as u32 + 2)
            .map(|seq| PendingPublish::Segment(segment(seq)))
            .collect();
        let mut since = None;
        drain_publish_queue(
            &mut writer,
            &mut pending,
            &mut since,
            test_publish_limits(),
            stage::Instant::ZERO,
        );

        assert!(
            pending.is_empty(),
            "the stalled pin must be force-expired and the queue drained"
        );
        assert!(since.is_none());
        let mut terminated = false;
        for _ in 0..8 {
            match pin.poll() {
                Some(crate::trunk::SegmentCursorItem::Terminated) => {
                    terminated = true;
                    break;
                }
                Some(_) => continue,
                None => break,
            }
        }
        assert!(terminated, "the pin reports Terminated, not silent loss");
    }

    /// An injected clock past `max_wait` expires the blocking pin even when
    /// the queue is shallower than the depth bound.
    #[test]
    fn injected_clock_past_max_wait_expires_the_pin() {
        let trunk = Trunk::new(
            TrunkConfig::for_test()
                .with_timed_capacity(nz(8))
                .with_sparse_capacity(nz(8))
                .with_segment_capacity(nz(1))
                .with_event_capacity(nz(8))
                .with_part_capacity(nz(8)),
        );
        let mut writer = trunk.segment_writer().expect("segment writer");
        let mut pin = trunk.pin_segments(ArchiveOverrun::StallIngest);
        writer
            .try_publish_segment(segment(1))
            .expect("the first segment fits");

        let base = stage::Instant::ZERO;
        let mut pending = VecDeque::from([PendingPublish::Segment(segment(2))]);
        let mut since = Some(base);
        drain_publish_queue(
            &mut writer,
            &mut pending,
            &mut since,
            test_publish_limits(),
            base.checked_add(TEST_PENDING_PUBLISH_MAX_WAIT + Duration::from_secs(1))
                .expect("injected now fits the clock"),
        );
        assert!(pending.is_empty(), "the wait bound must unblock the queue");
        assert!(since.is_none());
        assert!(matches!(
            pin.poll(),
            Some(crate::trunk::SegmentCursorItem::Terminated)
        ));
    }
}

/// Embedded: 2 segments queued behind a stalled pin. Measured (#4834): exercised on a real fixture by the Embedded harness.
const PUBLISH_QUEUE_MAX_QUEUED_SEGMENTS_EMBEDDED: usize = 2;
/// Device: 4 segments queued behind a stalled pin.
const PUBLISH_QUEUE_MAX_QUEUED_SEGMENTS_DEVICE: usize = 4;
/// Server: 8 segments, the origin's value.
const PUBLISH_QUEUE_MAX_QUEUED_SEGMENTS_SERVER: usize = 8;
/// Headend: 16 segments for a longer window.
const PUBLISH_QUEUE_MAX_QUEUED_SEGMENTS_HEADEND: usize = 16;
/// Embedded: 5 s before a stalled pin is force-expired. No run-time cost: a timing or retry count.
const PUBLISH_QUEUE_MAX_WAIT_EMBEDDED: core::time::Duration = core::time::Duration::from_secs(5);
/// Device: 10 s before a stalled pin is force-expired.
const PUBLISH_QUEUE_MAX_WAIT_DEVICE: core::time::Duration = core::time::Duration::from_secs(10);
/// Server: 30 s, the origin's value.
const PUBLISH_QUEUE_MAX_WAIT_SERVER: core::time::Duration = core::time::Duration::from_secs(30);
/// Headend: 30 s, the production headend value.
const PUBLISH_QUEUE_MAX_WAIT_HEADEND: core::time::Duration = core::time::Duration::from_secs(30);

impl PublishQueueLimits {
    /// The [`broadcast_core::Profile`] preset: every field is a documented constant of
    /// this module, replaceable through its `with_*` setter.
    #[must_use]
    pub const fn for_profile(profile: broadcast_core::Profile) -> Self {
        Self {
            max_queued_segments: profile.select(
                PUBLISH_QUEUE_MAX_QUEUED_SEGMENTS_EMBEDDED,
                PUBLISH_QUEUE_MAX_QUEUED_SEGMENTS_DEVICE,
                PUBLISH_QUEUE_MAX_QUEUED_SEGMENTS_SERVER,
                PUBLISH_QUEUE_MAX_QUEUED_SEGMENTS_HEADEND,
            ),
            max_wait: profile.select(
                PUBLISH_QUEUE_MAX_WAIT_EMBEDDED,
                PUBLISH_QUEUE_MAX_WAIT_DEVICE,
                PUBLISH_QUEUE_MAX_WAIT_SERVER,
                PUBLISH_QUEUE_MAX_WAIT_HEADEND,
            ),
        }
    }

    /// Replace [`Self::max_queued_segments`].
    #[must_use]
    pub const fn with_max_queued_segments(mut self, max_queued_segments: usize) -> Self {
        self.max_queued_segments = max_queued_segments;
        self
    }

    /// Replace [`Self::max_wait`].
    #[must_use]
    pub const fn with_max_wait(mut self, max_wait: core::time::Duration) -> Self {
        self.max_wait = max_wait;
        self
    }
}

#[cfg(test)]
mod publish_queue_limits_presets {
    use super::*;
    use broadcast_core::Profile;

    #[test]
    fn every_field_is_its_named_constant() {
        {
            let limits = PublishQueueLimits::for_profile(Profile::Embedded);
            assert_eq!(
                limits.max_queued_segments, PUBLISH_QUEUE_MAX_QUEUED_SEGMENTS_EMBEDDED,
                "max_queued_segments"
            );
            assert_eq!(limits.max_wait, PUBLISH_QUEUE_MAX_WAIT_EMBEDDED, "max_wait");
        }
        {
            let limits = PublishQueueLimits::for_profile(Profile::Device);
            assert_eq!(
                limits.max_queued_segments, PUBLISH_QUEUE_MAX_QUEUED_SEGMENTS_DEVICE,
                "max_queued_segments"
            );
            assert_eq!(limits.max_wait, PUBLISH_QUEUE_MAX_WAIT_DEVICE, "max_wait");
        }
        {
            let limits = PublishQueueLimits::for_profile(Profile::Server);
            assert_eq!(
                limits.max_queued_segments, PUBLISH_QUEUE_MAX_QUEUED_SEGMENTS_SERVER,
                "max_queued_segments"
            );
            assert_eq!(limits.max_wait, PUBLISH_QUEUE_MAX_WAIT_SERVER, "max_wait");
        }
        {
            let limits = PublishQueueLimits::for_profile(Profile::Headend);
            assert_eq!(
                limits.max_queued_segments, PUBLISH_QUEUE_MAX_QUEUED_SEGMENTS_HEADEND,
                "max_queued_segments"
            );
            assert_eq!(limits.max_wait, PUBLISH_QUEUE_MAX_WAIT_HEADEND, "max_wait");
        }
    }

    #[test]
    fn capacities_grow_with_the_profile() {
        let v = Profile::ALL.map(|p| PublishQueueLimits::for_profile(p).max_queued_segments);
        assert!(
            v.windows(2).all(|w| w[0] <= w[1]),
            "max_queued_segments: {v:?}"
        );
        let v = Profile::ALL.map(|p| PublishQueueLimits::for_profile(p).max_wait);
        assert!(v.windows(2).all(|w| w[0] <= w[1]), "max_wait: {v:?}");
    }

    #[test]
    fn each_setter_changes_only_its_field() {
        {
            let base = PublishQueueLimits::for_profile(Profile::Server);
            let value = 1;
            let changed = base.with_max_queued_segments(value);
            assert_eq!(changed.max_queued_segments, value);
            assert_eq!(changed.max_wait, base.max_wait, "max_wait");
        }
        {
            let base = PublishQueueLimits::for_profile(Profile::Server);
            let value = core::time::Duration::from_millis(1);
            let changed = base.with_max_wait(value);
            assert_eq!(changed.max_wait, value);
            assert_eq!(
                changed.max_queued_segments, base.max_queued_segments,
                "max_queued_segments"
            );
        }
    }
}
