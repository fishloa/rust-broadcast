#[cfg(test)]
mod trunk_limits_presets {
    use crate::trunk::presets_impl::*;
    use crate::trunk::*;
    use broadcast_core::Profile;

    #[test]
    fn every_field_is_its_named_constant() {
        {
            let limits = TrunkLimits::for_profile(Profile::Embedded);
            assert_eq!(
                limits.timed_capacity, TRUNK_TIMED_CAPACITY_EMBEDDED,
                "timed_capacity"
            );
            assert_eq!(
                limits.sparse_capacity, TRUNK_SPARSE_CAPACITY_EMBEDDED,
                "sparse_capacity"
            );
            assert_eq!(
                limits.segment_capacity, TRUNK_SEGMENT_CAPACITY_EMBEDDED,
                "segment_capacity"
            );
            assert_eq!(
                limits.event_capacity, TRUNK_EVENT_CAPACITY_EMBEDDED,
                "event_capacity"
            );
            assert_eq!(
                limits.part_capacity, TRUNK_PART_CAPACITY_EMBEDDED,
                "part_capacity"
            );
            assert_eq!(
                limits.waiter_capacity, TRUNK_WAITER_CAPACITY_EMBEDDED,
                "waiter_capacity"
            );
            assert_eq!(
                limits.handover_log_capacity, TRUNK_HANDOVER_LOG_CAPACITY_EMBEDDED,
                "handover_log_capacity"
            );
            assert_eq!(
                limits.track_change_log_capacity, TRUNK_TRACK_CHANGE_LOG_CAPACITY_EMBEDDED,
                "track_change_log_capacity"
            );
            assert_eq!(
                limits.stall_ingest_max_wait, TRUNK_STALL_INGEST_MAX_WAIT_EMBEDDED,
                "stall_ingest_max_wait"
            );
        }
        {
            let limits = TrunkLimits::for_profile(Profile::Device);
            assert_eq!(
                limits.timed_capacity, TRUNK_TIMED_CAPACITY_DEVICE,
                "timed_capacity"
            );
            assert_eq!(
                limits.sparse_capacity, TRUNK_SPARSE_CAPACITY_DEVICE,
                "sparse_capacity"
            );
            assert_eq!(
                limits.segment_capacity, TRUNK_SEGMENT_CAPACITY_DEVICE,
                "segment_capacity"
            );
            assert_eq!(
                limits.event_capacity, TRUNK_EVENT_CAPACITY_DEVICE,
                "event_capacity"
            );
            assert_eq!(
                limits.part_capacity, TRUNK_PART_CAPACITY_DEVICE,
                "part_capacity"
            );
            assert_eq!(
                limits.waiter_capacity, TRUNK_WAITER_CAPACITY_DEVICE,
                "waiter_capacity"
            );
            assert_eq!(
                limits.handover_log_capacity, TRUNK_HANDOVER_LOG_CAPACITY_DEVICE,
                "handover_log_capacity"
            );
            assert_eq!(
                limits.track_change_log_capacity, TRUNK_TRACK_CHANGE_LOG_CAPACITY_DEVICE,
                "track_change_log_capacity"
            );
            assert_eq!(
                limits.stall_ingest_max_wait, TRUNK_STALL_INGEST_MAX_WAIT_DEVICE,
                "stall_ingest_max_wait"
            );
        }
        {
            let limits = TrunkLimits::for_profile(Profile::Server);
            assert_eq!(
                limits.timed_capacity, TRUNK_TIMED_CAPACITY_SERVER,
                "timed_capacity"
            );
            assert_eq!(
                limits.sparse_capacity, TRUNK_SPARSE_CAPACITY_SERVER,
                "sparse_capacity"
            );
            assert_eq!(
                limits.segment_capacity, TRUNK_SEGMENT_CAPACITY_SERVER,
                "segment_capacity"
            );
            assert_eq!(
                limits.event_capacity, TRUNK_EVENT_CAPACITY_SERVER,
                "event_capacity"
            );
            assert_eq!(
                limits.part_capacity, TRUNK_PART_CAPACITY_SERVER,
                "part_capacity"
            );
            assert_eq!(
                limits.waiter_capacity, TRUNK_WAITER_CAPACITY_SERVER,
                "waiter_capacity"
            );
            assert_eq!(
                limits.handover_log_capacity, TRUNK_HANDOVER_LOG_CAPACITY_SERVER,
                "handover_log_capacity"
            );
            assert_eq!(
                limits.track_change_log_capacity, TRUNK_TRACK_CHANGE_LOG_CAPACITY_SERVER,
                "track_change_log_capacity"
            );
            assert_eq!(
                limits.stall_ingest_max_wait, TRUNK_STALL_INGEST_MAX_WAIT_SERVER,
                "stall_ingest_max_wait"
            );
        }
        {
            let limits = TrunkLimits::for_profile(Profile::Headend);
            assert_eq!(
                limits.timed_capacity, TRUNK_TIMED_CAPACITY_HEADEND,
                "timed_capacity"
            );
            assert_eq!(
                limits.sparse_capacity, TRUNK_SPARSE_CAPACITY_HEADEND,
                "sparse_capacity"
            );
            assert_eq!(
                limits.segment_capacity, TRUNK_SEGMENT_CAPACITY_HEADEND,
                "segment_capacity"
            );
            assert_eq!(
                limits.event_capacity, TRUNK_EVENT_CAPACITY_HEADEND,
                "event_capacity"
            );
            assert_eq!(
                limits.part_capacity, TRUNK_PART_CAPACITY_HEADEND,
                "part_capacity"
            );
            assert_eq!(
                limits.waiter_capacity, TRUNK_WAITER_CAPACITY_HEADEND,
                "waiter_capacity"
            );
            assert_eq!(
                limits.handover_log_capacity, TRUNK_HANDOVER_LOG_CAPACITY_HEADEND,
                "handover_log_capacity"
            );
            assert_eq!(
                limits.track_change_log_capacity, TRUNK_TRACK_CHANGE_LOG_CAPACITY_HEADEND,
                "track_change_log_capacity"
            );
            assert_eq!(
                limits.stall_ingest_max_wait, TRUNK_STALL_INGEST_MAX_WAIT_HEADEND,
                "stall_ingest_max_wait"
            );
        }
    }

    #[test]
    fn capacities_grow_with_the_profile() {
        let v = Profile::ALL.map(|p| TrunkLimits::for_profile(p).timed_capacity);
        assert!(v.windows(2).all(|w| w[0] <= w[1]), "timed_capacity: {v:?}");
        let v = Profile::ALL.map(|p| TrunkLimits::for_profile(p).sparse_capacity);
        assert!(v.windows(2).all(|w| w[0] <= w[1]), "sparse_capacity: {v:?}");
        let v = Profile::ALL.map(|p| TrunkLimits::for_profile(p).segment_capacity);
        assert!(
            v.windows(2).all(|w| w[0] <= w[1]),
            "segment_capacity: {v:?}"
        );
        let v = Profile::ALL.map(|p| TrunkLimits::for_profile(p).event_capacity);
        assert!(v.windows(2).all(|w| w[0] <= w[1]), "event_capacity: {v:?}");
        let v = Profile::ALL.map(|p| TrunkLimits::for_profile(p).part_capacity);
        assert!(v.windows(2).all(|w| w[0] <= w[1]), "part_capacity: {v:?}");
        let v = Profile::ALL.map(|p| TrunkLimits::for_profile(p).waiter_capacity);
        assert!(v.windows(2).all(|w| w[0] <= w[1]), "waiter_capacity: {v:?}");
        let v = Profile::ALL.map(|p| TrunkLimits::for_profile(p).handover_log_capacity);
        assert!(
            v.windows(2).all(|w| w[0] <= w[1]),
            "handover_log_capacity: {v:?}"
        );
        let v = Profile::ALL.map(|p| TrunkLimits::for_profile(p).track_change_log_capacity);
        assert!(
            v.windows(2).all(|w| w[0] <= w[1]),
            "track_change_log_capacity: {v:?}"
        );
        let v = Profile::ALL.map(|p| TrunkLimits::for_profile(p).stall_ingest_max_wait);
        assert!(
            v.windows(2).all(|w| w[0] <= w[1]),
            "stall_ingest_max_wait: {v:?}"
        );
    }

    #[test]
    fn each_setter_changes_only_its_field() {
        {
            let base = TrunkLimits::for_profile(Profile::Server);
            let value = crate::preset_units::non_zero(1);
            let changed = base.with_timed_capacity(value);
            assert_eq!(changed.timed_capacity, value);
            assert_eq!(
                changed.sparse_capacity, base.sparse_capacity,
                "sparse_capacity"
            );
            assert_eq!(
                changed.segment_capacity, base.segment_capacity,
                "segment_capacity"
            );
            assert_eq!(
                changed.event_capacity, base.event_capacity,
                "event_capacity"
            );
            assert_eq!(changed.part_capacity, base.part_capacity, "part_capacity");
            assert_eq!(
                changed.waiter_capacity, base.waiter_capacity,
                "waiter_capacity"
            );
            assert_eq!(
                changed.handover_log_capacity, base.handover_log_capacity,
                "handover_log_capacity"
            );
            assert_eq!(
                changed.track_change_log_capacity, base.track_change_log_capacity,
                "track_change_log_capacity"
            );
            assert_eq!(
                changed.stall_ingest_max_wait, base.stall_ingest_max_wait,
                "stall_ingest_max_wait"
            );
        }
        {
            let base = TrunkLimits::for_profile(Profile::Server);
            let value = crate::preset_units::non_zero(1);
            let changed = base.with_sparse_capacity(value);
            assert_eq!(changed.sparse_capacity, value);
            assert_eq!(
                changed.timed_capacity, base.timed_capacity,
                "timed_capacity"
            );
            assert_eq!(
                changed.segment_capacity, base.segment_capacity,
                "segment_capacity"
            );
            assert_eq!(
                changed.event_capacity, base.event_capacity,
                "event_capacity"
            );
            assert_eq!(changed.part_capacity, base.part_capacity, "part_capacity");
            assert_eq!(
                changed.waiter_capacity, base.waiter_capacity,
                "waiter_capacity"
            );
            assert_eq!(
                changed.handover_log_capacity, base.handover_log_capacity,
                "handover_log_capacity"
            );
            assert_eq!(
                changed.track_change_log_capacity, base.track_change_log_capacity,
                "track_change_log_capacity"
            );
            assert_eq!(
                changed.stall_ingest_max_wait, base.stall_ingest_max_wait,
                "stall_ingest_max_wait"
            );
        }
        {
            let base = TrunkLimits::for_profile(Profile::Server);
            let value = crate::preset_units::non_zero(1);
            let changed = base.with_segment_capacity(value);
            assert_eq!(changed.segment_capacity, value);
            assert_eq!(
                changed.timed_capacity, base.timed_capacity,
                "timed_capacity"
            );
            assert_eq!(
                changed.sparse_capacity, base.sparse_capacity,
                "sparse_capacity"
            );
            assert_eq!(
                changed.event_capacity, base.event_capacity,
                "event_capacity"
            );
            assert_eq!(changed.part_capacity, base.part_capacity, "part_capacity");
            assert_eq!(
                changed.waiter_capacity, base.waiter_capacity,
                "waiter_capacity"
            );
            assert_eq!(
                changed.handover_log_capacity, base.handover_log_capacity,
                "handover_log_capacity"
            );
            assert_eq!(
                changed.track_change_log_capacity, base.track_change_log_capacity,
                "track_change_log_capacity"
            );
            assert_eq!(
                changed.stall_ingest_max_wait, base.stall_ingest_max_wait,
                "stall_ingest_max_wait"
            );
        }
        {
            let base = TrunkLimits::for_profile(Profile::Server);
            let value = crate::preset_units::non_zero(1);
            let changed = base.with_event_capacity(value);
            assert_eq!(changed.event_capacity, value);
            assert_eq!(
                changed.timed_capacity, base.timed_capacity,
                "timed_capacity"
            );
            assert_eq!(
                changed.sparse_capacity, base.sparse_capacity,
                "sparse_capacity"
            );
            assert_eq!(
                changed.segment_capacity, base.segment_capacity,
                "segment_capacity"
            );
            assert_eq!(changed.part_capacity, base.part_capacity, "part_capacity");
            assert_eq!(
                changed.waiter_capacity, base.waiter_capacity,
                "waiter_capacity"
            );
            assert_eq!(
                changed.handover_log_capacity, base.handover_log_capacity,
                "handover_log_capacity"
            );
            assert_eq!(
                changed.track_change_log_capacity, base.track_change_log_capacity,
                "track_change_log_capacity"
            );
            assert_eq!(
                changed.stall_ingest_max_wait, base.stall_ingest_max_wait,
                "stall_ingest_max_wait"
            );
        }
        {
            let base = TrunkLimits::for_profile(Profile::Server);
            let value = crate::preset_units::non_zero(1);
            let changed = base.with_part_capacity(value);
            assert_eq!(changed.part_capacity, value);
            assert_eq!(
                changed.timed_capacity, base.timed_capacity,
                "timed_capacity"
            );
            assert_eq!(
                changed.sparse_capacity, base.sparse_capacity,
                "sparse_capacity"
            );
            assert_eq!(
                changed.segment_capacity, base.segment_capacity,
                "segment_capacity"
            );
            assert_eq!(
                changed.event_capacity, base.event_capacity,
                "event_capacity"
            );
            assert_eq!(
                changed.waiter_capacity, base.waiter_capacity,
                "waiter_capacity"
            );
            assert_eq!(
                changed.handover_log_capacity, base.handover_log_capacity,
                "handover_log_capacity"
            );
            assert_eq!(
                changed.track_change_log_capacity, base.track_change_log_capacity,
                "track_change_log_capacity"
            );
            assert_eq!(
                changed.stall_ingest_max_wait, base.stall_ingest_max_wait,
                "stall_ingest_max_wait"
            );
        }
        {
            let base = TrunkLimits::for_profile(Profile::Server);
            let value = crate::preset_units::non_zero(1);
            let changed = base.with_waiter_capacity(value);
            assert_eq!(changed.waiter_capacity, value);
            assert_eq!(
                changed.timed_capacity, base.timed_capacity,
                "timed_capacity"
            );
            assert_eq!(
                changed.sparse_capacity, base.sparse_capacity,
                "sparse_capacity"
            );
            assert_eq!(
                changed.segment_capacity, base.segment_capacity,
                "segment_capacity"
            );
            assert_eq!(
                changed.event_capacity, base.event_capacity,
                "event_capacity"
            );
            assert_eq!(changed.part_capacity, base.part_capacity, "part_capacity");
            assert_eq!(
                changed.handover_log_capacity, base.handover_log_capacity,
                "handover_log_capacity"
            );
            assert_eq!(
                changed.track_change_log_capacity, base.track_change_log_capacity,
                "track_change_log_capacity"
            );
            assert_eq!(
                changed.stall_ingest_max_wait, base.stall_ingest_max_wait,
                "stall_ingest_max_wait"
            );
        }
        {
            let base = TrunkLimits::for_profile(Profile::Server);
            let value = crate::preset_units::non_zero(1);
            let changed = base.with_handover_log_capacity(value);
            assert_eq!(changed.handover_log_capacity, value);
            assert_eq!(
                changed.timed_capacity, base.timed_capacity,
                "timed_capacity"
            );
            assert_eq!(
                changed.sparse_capacity, base.sparse_capacity,
                "sparse_capacity"
            );
            assert_eq!(
                changed.segment_capacity, base.segment_capacity,
                "segment_capacity"
            );
            assert_eq!(
                changed.event_capacity, base.event_capacity,
                "event_capacity"
            );
            assert_eq!(changed.part_capacity, base.part_capacity, "part_capacity");
            assert_eq!(
                changed.waiter_capacity, base.waiter_capacity,
                "waiter_capacity"
            );
            assert_eq!(
                changed.track_change_log_capacity, base.track_change_log_capacity,
                "track_change_log_capacity"
            );
            assert_eq!(
                changed.stall_ingest_max_wait, base.stall_ingest_max_wait,
                "stall_ingest_max_wait"
            );
        }
        {
            let base = TrunkLimits::for_profile(Profile::Server);
            let value = crate::preset_units::non_zero(1);
            let changed = base.with_track_change_log_capacity(value);
            assert_eq!(changed.track_change_log_capacity, value);
            assert_eq!(
                changed.timed_capacity, base.timed_capacity,
                "timed_capacity"
            );
            assert_eq!(
                changed.sparse_capacity, base.sparse_capacity,
                "sparse_capacity"
            );
            assert_eq!(
                changed.segment_capacity, base.segment_capacity,
                "segment_capacity"
            );
            assert_eq!(
                changed.event_capacity, base.event_capacity,
                "event_capacity"
            );
            assert_eq!(changed.part_capacity, base.part_capacity, "part_capacity");
            assert_eq!(
                changed.waiter_capacity, base.waiter_capacity,
                "waiter_capacity"
            );
            assert_eq!(
                changed.handover_log_capacity, base.handover_log_capacity,
                "handover_log_capacity"
            );
            assert_eq!(
                changed.stall_ingest_max_wait, base.stall_ingest_max_wait,
                "stall_ingest_max_wait"
            );
        }
        {
            let base = TrunkLimits::for_profile(Profile::Server);
            let value = core::time::Duration::from_millis(1);
            let changed = base.with_stall_ingest_max_wait(value);
            assert_eq!(changed.stall_ingest_max_wait, value);
            assert_eq!(
                changed.timed_capacity, base.timed_capacity,
                "timed_capacity"
            );
            assert_eq!(
                changed.sparse_capacity, base.sparse_capacity,
                "sparse_capacity"
            );
            assert_eq!(
                changed.segment_capacity, base.segment_capacity,
                "segment_capacity"
            );
            assert_eq!(
                changed.event_capacity, base.event_capacity,
                "event_capacity"
            );
            assert_eq!(changed.part_capacity, base.part_capacity, "part_capacity");
            assert_eq!(
                changed.waiter_capacity, base.waiter_capacity,
                "waiter_capacity"
            );
            assert_eq!(
                changed.handover_log_capacity, base.handover_log_capacity,
                "handover_log_capacity"
            );
            assert_eq!(
                changed.track_change_log_capacity, base.track_change_log_capacity,
                "track_change_log_capacity"
            );
        }
    }
}
