use super::*;

/// Embedded: 32 timed samples of headroom for one sample-level consumer. Measured (#4834): exercised on a real fixture by the Embedded harness.
pub(crate) const TRUNK_TIMED_CAPACITY_EMBEDDED: core::num::NonZeroUsize =
    crate::preset_units::non_zero(32);
/// Device: 64 timed samples, the origin's live ring.
pub(crate) const TRUNK_TIMED_CAPACITY_DEVICE: core::num::NonZeroUsize =
    crate::preset_units::non_zero(64);
/// Server: 64 timed samples, the origin's live ring; the segmenter publishes segments, not samples.
pub(crate) const TRUNK_TIMED_CAPACITY_SERVER: core::num::NonZeroUsize =
    crate::preset_units::non_zero(64);
/// Headend: 2048 timed samples, a whole fetched segment of 60 fps video plus audio.
pub(crate) const TRUNK_TIMED_CAPACITY_HEADEND: core::num::NonZeroUsize =
    crate::preset_units::non_zero(2048);
/// Embedded: 8 sparse samples. Measured (#4834): exercised on a real fixture by the Embedded harness.
pub(crate) const TRUNK_SPARSE_CAPACITY_EMBEDDED: core::num::NonZeroUsize =
    crate::preset_units::non_zero(8);
/// Device: 16 sparse samples, the origin's value.
pub(crate) const TRUNK_SPARSE_CAPACITY_DEVICE: core::num::NonZeroUsize =
    crate::preset_units::non_zero(16);
/// Server: 16 sparse samples, the origin's value.
pub(crate) const TRUNK_SPARSE_CAPACITY_SERVER: core::num::NonZeroUsize =
    crate::preset_units::non_zero(16);
/// Headend: 64 sparse samples for a multiplex's subtitle and data PIDs.
pub(crate) const TRUNK_SPARSE_CAPACITY_HEADEND: core::num::NonZeroUsize =
    crate::preset_units::non_zero(64);
/// Embedded: 4 segments, the shortest window a live playlist advertises. Measured (#4834): exercised on a real fixture by the Embedded harness.
pub(crate) const TRUNK_SEGMENT_CAPACITY_EMBEDDED: core::num::NonZeroUsize =
    crate::preset_units::non_zero(4);
/// Device: 8 segments, the origin's base window.
pub(crate) const TRUNK_SEGMENT_CAPACITY_DEVICE: core::num::NonZeroUsize =
    crate::preset_units::non_zero(8);
/// Server: 8 segments, the origin's base window before a route sets its own.
pub(crate) const TRUNK_SEGMENT_CAPACITY_SERVER: core::num::NonZeroUsize =
    crate::preset_units::non_zero(8);
/// Headend: 16 segments for a longer advertised window.
pub(crate) const TRUNK_SEGMENT_CAPACITY_HEADEND: core::num::NonZeroUsize =
    crate::preset_units::non_zero(16);
/// Embedded: 16 events. Measured (#4834): exercised on a real fixture by the Embedded harness.
pub(crate) const TRUNK_EVENT_CAPACITY_EMBEDDED: core::num::NonZeroUsize =
    crate::preset_units::non_zero(16);
/// Device: 64 events, the origin's value.
pub(crate) const TRUNK_EVENT_CAPACITY_DEVICE: core::num::NonZeroUsize =
    crate::preset_units::non_zero(64);
/// Server: 64 events, the origin's value.
pub(crate) const TRUNK_EVENT_CAPACITY_SERVER: core::num::NonZeroUsize =
    crate::preset_units::non_zero(64);
/// Headend: 256 events for a multiplex's cue traffic.
pub(crate) const TRUNK_EVENT_CAPACITY_HEADEND: core::num::NonZeroUsize =
    crate::preset_units::non_zero(256);
/// Embedded: 16 live parts. Measured (#4834): exercised on a real fixture by the Embedded harness.
pub(crate) const TRUNK_PART_CAPACITY_EMBEDDED: core::num::NonZeroUsize =
    crate::preset_units::non_zero(16);
/// Device: 64 live parts, the origin's value.
pub(crate) const TRUNK_PART_CAPACITY_DEVICE: core::num::NonZeroUsize =
    crate::preset_units::non_zero(64);
/// Server: 64 live parts, the origin's value.
pub(crate) const TRUNK_PART_CAPACITY_SERVER: core::num::NonZeroUsize =
    crate::preset_units::non_zero(64);
/// Headend: 256 live parts for a longer window.
pub(crate) const TRUNK_PART_CAPACITY_HEADEND: core::num::NonZeroUsize =
    crate::preset_units::non_zero(256);
/// Embedded: 16 concurrent listeners on one device. No run-time cost: a timing or retry count.
pub(crate) const TRUNK_WAITER_CAPACITY_EMBEDDED: core::num::NonZeroUsize =
    crate::preset_units::non_zero(16);
/// Device: 64 concurrent listeners within one player.
pub(crate) const TRUNK_WAITER_CAPACITY_DEVICE: core::num::NonZeroUsize =
    crate::preset_units::non_zero(64);
/// Server: 65 536 concurrent listeners, a resource-exhaustion backstop.
pub(crate) const TRUNK_WAITER_CAPACITY_SERVER: core::num::NonZeroUsize =
    crate::preset_units::non_zero(65_536);
/// Headend: 65 536 concurrent listeners, the production headend backstop.
pub(crate) const TRUNK_WAITER_CAPACITY_HEADEND: core::num::NonZeroUsize =
    crate::preset_units::non_zero(65_536);
/// Embedded: 8 source reconnects a cursor may fall behind. Measured (#4834): exercised on a real fixture by the Embedded harness.
pub(crate) const TRUNK_HANDOVER_LOG_CAPACITY_EMBEDDED: core::num::NonZeroUsize =
    crate::preset_units::non_zero(8);
/// Device: 32 source reconnects a cursor may fall behind.
pub(crate) const TRUNK_HANDOVER_LOG_CAPACITY_DEVICE: core::num::NonZeroUsize =
    crate::preset_units::non_zero(32);
/// Server: 32 source reconnects, the origin's value.
pub(crate) const TRUNK_HANDOVER_LOG_CAPACITY_SERVER: core::num::NonZeroUsize =
    crate::preset_units::non_zero(32);
/// Headend: 32 source reconnects, the production headend value.
pub(crate) const TRUNK_HANDOVER_LOG_CAPACITY_HEADEND: core::num::NonZeroUsize =
    crate::preset_units::non_zero(32);
/// Embedded: 64 track-change markers. Measured (#4834): exercised on a real fixture by the Embedded harness.
pub(crate) const TRUNK_TRACK_CHANGE_LOG_CAPACITY_EMBEDDED: core::num::NonZeroUsize =
    crate::preset_units::non_zero(64);
/// Device: 256 track-change markers.
pub(crate) const TRUNK_TRACK_CHANGE_LOG_CAPACITY_DEVICE: core::num::NonZeroUsize =
    crate::preset_units::non_zero(256);
/// Server: 1024 track-change markers, the origin's value.
pub(crate) const TRUNK_TRACK_CHANGE_LOG_CAPACITY_SERVER: core::num::NonZeroUsize =
    crate::preset_units::non_zero(1024);
/// Headend: 1024 track-change markers, the production headend value.
pub(crate) const TRUNK_TRACK_CHANGE_LOG_CAPACITY_HEADEND: core::num::NonZeroUsize =
    crate::preset_units::non_zero(1024);
/// Embedded: 5 s, so a stalled archive pin cannot hold a small device's ingest long. No run-time cost: a timing or retry count.
pub(crate) const TRUNK_STALL_INGEST_MAX_WAIT_EMBEDDED: core::time::Duration =
    core::time::Duration::from_secs(5);
/// Device: 10 s of a stalled archive pin before ingest evicts anyway.
pub(crate) const TRUNK_STALL_INGEST_MAX_WAIT_DEVICE: core::time::Duration =
    core::time::Duration::from_secs(10);
/// Server: 30 s, the origin's value.
pub(crate) const TRUNK_STALL_INGEST_MAX_WAIT_SERVER: core::time::Duration =
    core::time::Duration::from_secs(30);
/// Headend: 30 s, the production headend value.
pub(crate) const TRUNK_STALL_INGEST_MAX_WAIT_HEADEND: core::time::Duration =
    core::time::Duration::from_secs(30);

impl TrunkLimits {
    /// The [`broadcast_core::Profile`] preset: every field is a documented constant of
    /// this module, replaceable through its `with_*` setter.
    #[must_use]
    pub const fn for_profile(profile: broadcast_core::Profile) -> Self {
        Self {
            timed_capacity: profile.select(
                TRUNK_TIMED_CAPACITY_EMBEDDED,
                TRUNK_TIMED_CAPACITY_DEVICE,
                TRUNK_TIMED_CAPACITY_SERVER,
                TRUNK_TIMED_CAPACITY_HEADEND,
            ),
            sparse_capacity: profile.select(
                TRUNK_SPARSE_CAPACITY_EMBEDDED,
                TRUNK_SPARSE_CAPACITY_DEVICE,
                TRUNK_SPARSE_CAPACITY_SERVER,
                TRUNK_SPARSE_CAPACITY_HEADEND,
            ),
            segment_capacity: profile.select(
                TRUNK_SEGMENT_CAPACITY_EMBEDDED,
                TRUNK_SEGMENT_CAPACITY_DEVICE,
                TRUNK_SEGMENT_CAPACITY_SERVER,
                TRUNK_SEGMENT_CAPACITY_HEADEND,
            ),
            event_capacity: profile.select(
                TRUNK_EVENT_CAPACITY_EMBEDDED,
                TRUNK_EVENT_CAPACITY_DEVICE,
                TRUNK_EVENT_CAPACITY_SERVER,
                TRUNK_EVENT_CAPACITY_HEADEND,
            ),
            part_capacity: profile.select(
                TRUNK_PART_CAPACITY_EMBEDDED,
                TRUNK_PART_CAPACITY_DEVICE,
                TRUNK_PART_CAPACITY_SERVER,
                TRUNK_PART_CAPACITY_HEADEND,
            ),
            waiter_capacity: profile.select(
                TRUNK_WAITER_CAPACITY_EMBEDDED,
                TRUNK_WAITER_CAPACITY_DEVICE,
                TRUNK_WAITER_CAPACITY_SERVER,
                TRUNK_WAITER_CAPACITY_HEADEND,
            ),
            handover_log_capacity: profile.select(
                TRUNK_HANDOVER_LOG_CAPACITY_EMBEDDED,
                TRUNK_HANDOVER_LOG_CAPACITY_DEVICE,
                TRUNK_HANDOVER_LOG_CAPACITY_SERVER,
                TRUNK_HANDOVER_LOG_CAPACITY_HEADEND,
            ),
            track_change_log_capacity: profile.select(
                TRUNK_TRACK_CHANGE_LOG_CAPACITY_EMBEDDED,
                TRUNK_TRACK_CHANGE_LOG_CAPACITY_DEVICE,
                TRUNK_TRACK_CHANGE_LOG_CAPACITY_SERVER,
                TRUNK_TRACK_CHANGE_LOG_CAPACITY_HEADEND,
            ),
            stall_ingest_max_wait: profile.select(
                TRUNK_STALL_INGEST_MAX_WAIT_EMBEDDED,
                TRUNK_STALL_INGEST_MAX_WAIT_DEVICE,
                TRUNK_STALL_INGEST_MAX_WAIT_SERVER,
                TRUNK_STALL_INGEST_MAX_WAIT_HEADEND,
            ),
        }
    }

    /// Replace [`Self::timed_capacity`].
    #[must_use]
    pub const fn with_timed_capacity(mut self, timed_capacity: core::num::NonZeroUsize) -> Self {
        self.timed_capacity = timed_capacity;
        self
    }

    /// Replace [`Self::sparse_capacity`].
    #[must_use]
    pub const fn with_sparse_capacity(mut self, sparse_capacity: core::num::NonZeroUsize) -> Self {
        self.sparse_capacity = sparse_capacity;
        self
    }

    /// Replace [`Self::segment_capacity`].
    #[must_use]
    pub const fn with_segment_capacity(
        mut self,
        segment_capacity: core::num::NonZeroUsize,
    ) -> Self {
        self.segment_capacity = segment_capacity;
        self
    }

    /// Replace [`Self::event_capacity`].
    #[must_use]
    pub const fn with_event_capacity(mut self, event_capacity: core::num::NonZeroUsize) -> Self {
        self.event_capacity = event_capacity;
        self
    }

    /// Replace [`Self::part_capacity`].
    #[must_use]
    pub const fn with_part_capacity(mut self, part_capacity: core::num::NonZeroUsize) -> Self {
        self.part_capacity = part_capacity;
        self
    }

    /// Replace [`Self::waiter_capacity`].
    #[must_use]
    pub const fn with_waiter_capacity(mut self, waiter_capacity: core::num::NonZeroUsize) -> Self {
        self.waiter_capacity = waiter_capacity;
        self
    }

    /// Replace [`Self::handover_log_capacity`].
    #[must_use]
    pub const fn with_handover_log_capacity(
        mut self,
        handover_log_capacity: core::num::NonZeroUsize,
    ) -> Self {
        self.handover_log_capacity = handover_log_capacity;
        self
    }

    /// Replace [`Self::track_change_log_capacity`].
    #[must_use]
    pub const fn with_track_change_log_capacity(
        mut self,
        track_change_log_capacity: core::num::NonZeroUsize,
    ) -> Self {
        self.track_change_log_capacity = track_change_log_capacity;
        self
    }

    /// Replace [`Self::stall_ingest_max_wait`].
    #[must_use]
    pub const fn with_stall_ingest_max_wait(
        mut self,
        stall_ingest_max_wait: core::time::Duration,
    ) -> Self {
        self.stall_ingest_max_wait = stall_ingest_max_wait;
        self
    }
}
