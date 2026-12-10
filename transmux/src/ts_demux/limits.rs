/// The caller's memory bounds for [`StreamingTsDemux`]. There is no default:
/// the caller states each one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct TsDemuxLimits {
    /// Ceiling on one PID's in-progress PES buffer, or `None` for none. A PES
    /// runs from one `payload_unit_start_indicator` to the next
    /// ([`mpeg_pes::PesAssembler`]'s doc), and the unbounded-video case
    /// (`PES_packet_length = 0`) has no in-band length, so a PID that never
    /// sends another PUSI grows that buffer for the life of the stream: a
    /// caller that treats its input as hostile sets a ceiling. A unit that
    /// would grow past it is dropped (never emitted), a
    /// [`DemuxEvent::Discontinuity`] with
    /// [`DiscontinuityKind::BudgetExceeded`] is raised for the PID, and
    /// reassembly resyncs at the next PUSI. Section buffering needs no
    /// equivalent: [`mpeg_ts::ts::SectionReassembler`] is bounded by
    /// `section_length`.
    pub max_pes_unit_bytes: NonZeroUsize,
    /// Bytes of access units one PID may hold while its codec config is
    /// still unknown or its track waits its declaration-order turn. A PID
    /// past it is abandoned ([`DemuxEvent::TrackAbandoned`] with
    /// [`AbandonReason::BudgetExceeded`]); half of it is also where a silent
    /// or unframeable video head stops holding the PIDs behind it. A silent
    /// or sparse non-video head is bounded by
    /// [`Self::max_step_over_bytes`] instead.
    pub max_probe_backlog_bytes: usize,
    /// Most input a silent or sparse non-video PID may hold the PIDs behind
    /// it for, in bytes; a silent head is stepped over at half of it. Kept
    /// apart from [`Self::max_probe_backlog_bytes`] because that bound is
    /// sized for one 4K access unit, which says nothing about how long a
    /// stalled head should keep later tracks waiting. The presets carry the
    /// pre-#4809 per-PID backlog: 1 MiB on Embedded, 4 MiB elsewhere.
    pub max_step_over_bytes: usize,
    /// Bytes of access units all PIDs together may hold that way. A PMT
    /// names the PIDs, so without this a hostile one multiplies
    /// [`Self::max_probe_backlog_bytes`]; the PID whose backlog takes the
    /// total past it is abandoned the same way.
    pub max_probe_backlog_total_bytes: usize,
    /// Bytes of payload held for PIDs no PMT has claimed yet (a capture that
    /// starts before its PAT/PMT); past it the oldest payloads are evicted.
    pub max_unattributed_bytes: usize,
    /// [`DemuxEvent::InputDegraded`] events that may sit undrained in the
    /// queue. Once this many are queued, further `InputDegraded` events are
    /// dropped and counted in
    /// [`StreamingTsDemux::degraded_events_dropped`] instead of growing the
    /// queue; every other event kind is unaffected (their volume is bounded
    /// by the input itself, and dropping a sample or track event would corrupt
    /// the stream). The cap is enforced at the end of each `feed`/`finish`, so
    /// one call may transiently queue more than this.
    pub max_degraded_events: usize,
    /// Programmes (PMT PIDs named by the PAT) tracked at once. A programme
    /// past it is reported as [`DamageKind::LimitReached`] and not followed,
    /// so a PAT naming thousands of them cannot grow the per-programme state.
    pub max_programs: usize,
    /// Elementary PIDs declared by the PMTs and tracked at once. A PID past
    /// it is reported as [`DamageKind::LimitReached`] and not followed.
    pub max_es_pids: usize,
    /// Bytes the in-progress PES buffers of every PID may hold together,
    /// counted by capacity (what is allocated, not what has arrived). The
    /// PID whose buffer takes the total past it loses its unit, with a
    /// [`DiscontinuityKind::BudgetExceeded`] and a
    /// [`DamageKind::LimitReached`], and resynchronises at its next PUSI.
    pub max_pes_total_bytes: usize,
    /// What becomes of an elementary-stream unit that lost packets (a
    /// continuity gap inside it) or ended short of its declared length, for
    /// live packets and for packets held from before their PMT alike. Not a
    /// bound: it rides in this struct because every consumer already passes
    /// the struct down. [`UnitLossPolicy::Drop`] drops the unit and reports
    /// the loss;
    /// [`UnitLossPolicy::DeliverFlagged`] delivers it with
    /// [`SampleFlags::damaged`] set and a [`DamageKind::MediaUnitDamaged`]
    /// report. A scrambled packet is dropped and reported under both.
    pub damaged_units: UnitLossPolicy,
}


/// Every profile: 64 MiB, a ceiling not an allocation, so one 4K or contribution-rate intra access unit is never dropped.
const TS_DEMUX_MAX_PES_UNIT_BYTES: core::num::NonZeroUsize =
    crate::units::non_zero(broadcast_core::units::UNIT_BYTES_4K);
/// Every profile: 64 MiB, so one largest access unit is held while its codec config resolves.
const TS_DEMUX_MAX_PROBE_BACKLOG_BYTES: usize = broadcast_core::units::UNIT_BYTES_4K;
/// Embedded: 1 MiB, the pre-#4809 Embedded per-PID backlog.
const TS_DEMUX_MAX_STEP_OVER_BYTES_EMBEDDED: usize = crate::units::BYTES_PER_MIB;
/// Device: 4 MiB, the pre-#4809 per-PID backlog.
const TS_DEMUX_MAX_STEP_OVER_BYTES_DEVICE: usize = STEP_OVER_HORIZON_BYTES;
/// Server: 4 MiB, the pre-#4809 per-PID backlog.
const TS_DEMUX_MAX_STEP_OVER_BYTES_SERVER: usize = STEP_OVER_HORIZON_BYTES;
/// Headend: 4 MiB, the pre-#4809 per-PID backlog.
const TS_DEMUX_MAX_STEP_OVER_BYTES_HEADEND: usize = STEP_OVER_HORIZON_BYTES;
/// Every profile: 64 MiB across all PIDs, room for one largest access unit while a PMT naming many PIDs cannot multiply the per-PID bound.
const TS_DEMUX_MAX_PROBE_BACKLOG_TOTAL_BYTES: usize = broadcast_core::units::UNIT_BYTES_4K;
/// Every profile: the shared 4K-safe per-unit unattributed PES unit ceiling (#4809).
const TS_DEMUX_MAX_UNATTRIBUTED_BYTES: usize = broadcast_core::units::UNIT_BYTES_4K;
/// Embedded: 1024 queued degradation events between drains. Measured (#4834): exercised on a real fixture by the Embedded harness.
const TS_DEMUX_MAX_DEGRADED_EVENTS_EMBEDDED: usize = 1024;
/// Device: 65 536 queued degradation events between drains.
const TS_DEMUX_MAX_DEGRADED_EVENTS_DEVICE: usize = 65_536;
/// Server: 1 048 576, the origin's queued degradation events.
const TS_DEMUX_MAX_DEGRADED_EVENTS_SERVER: usize = 1 << 20;
/// Headend: 1 048 576 queued degradation events across a multiplex.
const TS_DEMUX_MAX_DEGRADED_EVENTS_HEADEND: usize = 1 << 20;
/// Embedded: 8 programmes, room for a small MPTS around the one played. Measured (#4834): exercised on a real fixture by the Embedded harness.
const TS_DEMUX_MAX_PROGRAMS_EMBEDDED: usize = 8;
/// Device: 64 programmes, above any terrestrial or satellite multiplex a player tunes.
const TS_DEMUX_MAX_PROGRAMS_DEVICE: usize = 64;
/// Server: 512 programmes, far above a real multiplex.
const TS_DEMUX_MAX_PROGRAMS_SERVER: usize = 512;
/// Headend: 512 programmes, far above a real multiplex.
const TS_DEMUX_MAX_PROGRAMS_HEADEND: usize = 512;
/// Embedded: 32 elementary PIDs, a few per programme. Measured (#4834): exercised on a real fixture by the Embedded harness.
const TS_DEMUX_MAX_ES_PIDS_EMBEDDED: usize = 32;
/// Device: 256 elementary PIDs across the programmes it follows.
const TS_DEMUX_MAX_ES_PIDS_DEVICE: usize = 256;
/// Server: 2048 elementary PIDs.
const TS_DEMUX_MAX_ES_PIDS_SERVER: usize = 2048;
/// Headend: 2048 elementary PIDs, a whole multiplex.
const TS_DEMUX_MAX_ES_PIDS_HEADEND: usize = 2048;
/// Embedded: 64 MiB of in-progress PES across its few PIDs, room for one largest access unit. Measured (#4834): exercised on a real fixture by the Embedded harness.
const TS_DEMUX_MAX_PES_TOTAL_BYTES_EMBEDDED: usize = 64 * crate::units::BYTES_PER_MIB;
/// Device: 64 MiB of in-progress PES across one service's PIDs, room for one largest access unit.
const TS_DEMUX_MAX_PES_TOTAL_BYTES_DEVICE: usize = 64 * crate::units::BYTES_PER_MIB;
/// Server: 64 MiB of in-progress PES across every PID.
const TS_DEMUX_MAX_PES_TOTAL_BYTES_SERVER: usize = 64 * crate::units::BYTES_PER_MIB;
/// Headend: 64 MiB of in-progress PES across a whole multiplex.
const TS_DEMUX_MAX_PES_TOTAL_BYTES_HEADEND: usize = 64 * crate::units::BYTES_PER_MIB;
/// Every profile delivers a damaged unit flagged; dropping it is the caller's opt-in.
const TS_DEMUX_DAMAGED_UNITS: UnitLossPolicy = UnitLossPolicy::DeliverFlagged;

impl TsDemuxLimits {
    /// The [`broadcast_core::Profile`] preset: every field is a documented constant of
    /// this module, replaceable through its `with_*` setter.
    #[must_use]
    pub const fn for_profile(profile: broadcast_core::Profile) -> Self {
        Self {
            max_pes_unit_bytes: TS_DEMUX_MAX_PES_UNIT_BYTES,
            max_probe_backlog_bytes: TS_DEMUX_MAX_PROBE_BACKLOG_BYTES,
            max_step_over_bytes: profile.select(
                TS_DEMUX_MAX_STEP_OVER_BYTES_EMBEDDED,
                TS_DEMUX_MAX_STEP_OVER_BYTES_DEVICE,
                TS_DEMUX_MAX_STEP_OVER_BYTES_SERVER,
                TS_DEMUX_MAX_STEP_OVER_BYTES_HEADEND,
            ),
            max_probe_backlog_total_bytes: TS_DEMUX_MAX_PROBE_BACKLOG_TOTAL_BYTES,
            max_unattributed_bytes: TS_DEMUX_MAX_UNATTRIBUTED_BYTES,
            max_degraded_events: profile.select(
                TS_DEMUX_MAX_DEGRADED_EVENTS_EMBEDDED,
                TS_DEMUX_MAX_DEGRADED_EVENTS_DEVICE,
                TS_DEMUX_MAX_DEGRADED_EVENTS_SERVER,
                TS_DEMUX_MAX_DEGRADED_EVENTS_HEADEND,
            ),
            max_programs: profile.select(
                TS_DEMUX_MAX_PROGRAMS_EMBEDDED,
                TS_DEMUX_MAX_PROGRAMS_DEVICE,
                TS_DEMUX_MAX_PROGRAMS_SERVER,
                TS_DEMUX_MAX_PROGRAMS_HEADEND,
            ),
            max_es_pids: profile.select(
                TS_DEMUX_MAX_ES_PIDS_EMBEDDED,
                TS_DEMUX_MAX_ES_PIDS_DEVICE,
                TS_DEMUX_MAX_ES_PIDS_SERVER,
                TS_DEMUX_MAX_ES_PIDS_HEADEND,
            ),
            max_pes_total_bytes: profile.select(
                TS_DEMUX_MAX_PES_TOTAL_BYTES_EMBEDDED,
                TS_DEMUX_MAX_PES_TOTAL_BYTES_DEVICE,
                TS_DEMUX_MAX_PES_TOTAL_BYTES_SERVER,
                TS_DEMUX_MAX_PES_TOTAL_BYTES_HEADEND,
            ),
            damaged_units: TS_DEMUX_DAMAGED_UNITS,
        }
    }

    /// Replace [`Self::max_pes_unit_bytes`].
    #[must_use]
    pub const fn with_max_pes_unit_bytes(
        mut self,
        max_pes_unit_bytes: core::num::NonZeroUsize,
    ) -> Self {
        self.max_pes_unit_bytes = max_pes_unit_bytes;
        self
    }

    /// Replace [`Self::max_probe_backlog_bytes`].
    #[must_use]
    pub const fn with_max_probe_backlog_bytes(mut self, max_probe_backlog_bytes: usize) -> Self {
        self.max_probe_backlog_bytes = max_probe_backlog_bytes;
        self
    }

    /// Replace [`Self::max_step_over_bytes`].
    #[must_use]
    pub const fn with_max_step_over_bytes(mut self, max_step_over_bytes: usize) -> Self {
        self.max_step_over_bytes = max_step_over_bytes;
        self
    }

    /// Replace [`Self::max_probe_backlog_total_bytes`].
    #[must_use]
    pub const fn with_max_probe_backlog_total_bytes(
        mut self,
        max_probe_backlog_total_bytes: usize,
    ) -> Self {
        self.max_probe_backlog_total_bytes = max_probe_backlog_total_bytes;
        self
    }

    /// Replace [`Self::max_unattributed_bytes`].
    #[must_use]
    pub const fn with_max_unattributed_bytes(mut self, max_unattributed_bytes: usize) -> Self {
        self.max_unattributed_bytes = max_unattributed_bytes;
        self
    }

    /// Replace [`Self::max_degraded_events`].
    #[must_use]
    pub const fn with_max_degraded_events(mut self, max_degraded_events: usize) -> Self {
        self.max_degraded_events = max_degraded_events;
        self
    }

    /// Replace [`Self::max_programs`].
    #[must_use]
    pub const fn with_max_programs(mut self, max_programs: usize) -> Self {
        self.max_programs = max_programs;
        self
    }

    /// Replace [`Self::max_es_pids`].
    #[must_use]
    pub const fn with_max_es_pids(mut self, max_es_pids: usize) -> Self {
        self.max_es_pids = max_es_pids;
        self
    }

    /// Replace [`Self::max_pes_total_bytes`].
    #[must_use]
    pub const fn with_max_pes_total_bytes(mut self, max_pes_total_bytes: usize) -> Self {
        self.max_pes_total_bytes = max_pes_total_bytes;
        self
    }
}

#[cfg(test)]
mod ts_demux_limits_presets {
    use super::*;
    use broadcast_core::Profile;

    #[test]
    fn step_over_bound_is_a_preset_field_the_caller_can_set() {
        assert_eq!(
            TsDemuxLimits::for_profile(Profile::Embedded).max_step_over_bytes,
            TS_DEMUX_MAX_STEP_OVER_BYTES_EMBEDDED
        );
        for profile in [Profile::Device, Profile::Server, Profile::Headend] {
            assert_eq!(
                TsDemuxLimits::for_profile(profile).max_step_over_bytes,
                STEP_OVER_HORIZON_BYTES
            );
        }
        let limits = TsDemuxLimits::for_profile(Profile::Device).with_max_step_over_bytes(7);
        assert_eq!(limits.max_step_over_bytes, 7);
    }

    #[test]
    fn every_field_is_its_named_constant() {
        {
            let limits = TsDemuxLimits::for_profile(Profile::Embedded);
            assert_eq!(
                limits.max_pes_unit_bytes, TS_DEMUX_MAX_PES_UNIT_BYTES,
                "max_pes_unit_bytes"
            );
            assert_eq!(
                limits.max_probe_backlog_bytes, TS_DEMUX_MAX_PROBE_BACKLOG_BYTES,
                "max_probe_backlog_bytes"
            );
            assert_eq!(
                limits.max_probe_backlog_total_bytes, TS_DEMUX_MAX_PROBE_BACKLOG_TOTAL_BYTES,
                "max_probe_backlog_total_bytes"
            );
            assert_eq!(
                limits.max_unattributed_bytes, TS_DEMUX_MAX_UNATTRIBUTED_BYTES,
                "max_unattributed_bytes"
            );
            assert_eq!(
                limits.max_degraded_events, TS_DEMUX_MAX_DEGRADED_EVENTS_EMBEDDED,
                "max_degraded_events"
            );
            assert_eq!(
                limits.max_programs, TS_DEMUX_MAX_PROGRAMS_EMBEDDED,
                "max_programs"
            );
            assert_eq!(
                limits.max_es_pids, TS_DEMUX_MAX_ES_PIDS_EMBEDDED,
                "max_es_pids"
            );
            assert_eq!(
                limits.max_pes_total_bytes, TS_DEMUX_MAX_PES_TOTAL_BYTES_EMBEDDED,
                "max_pes_total_bytes"
            );
            assert_eq!(
                limits.damaged_units, TS_DEMUX_DAMAGED_UNITS,
                "damaged_units"
            );
        }
        {
            let limits = TsDemuxLimits::for_profile(Profile::Device);
            assert_eq!(
                limits.max_pes_unit_bytes, TS_DEMUX_MAX_PES_UNIT_BYTES,
                "max_pes_unit_bytes"
            );
            assert_eq!(
                limits.max_probe_backlog_bytes, TS_DEMUX_MAX_PROBE_BACKLOG_BYTES,
                "max_probe_backlog_bytes"
            );
            assert_eq!(
                limits.max_probe_backlog_total_bytes, TS_DEMUX_MAX_PROBE_BACKLOG_TOTAL_BYTES,
                "max_probe_backlog_total_bytes"
            );
            assert_eq!(
                limits.max_unattributed_bytes, TS_DEMUX_MAX_UNATTRIBUTED_BYTES,
                "max_unattributed_bytes"
            );
            assert_eq!(
                limits.max_degraded_events, TS_DEMUX_MAX_DEGRADED_EVENTS_DEVICE,
                "max_degraded_events"
            );
            assert_eq!(
                limits.max_programs, TS_DEMUX_MAX_PROGRAMS_DEVICE,
                "max_programs"
            );
            assert_eq!(
                limits.max_es_pids, TS_DEMUX_MAX_ES_PIDS_DEVICE,
                "max_es_pids"
            );
            assert_eq!(
                limits.max_pes_total_bytes, TS_DEMUX_MAX_PES_TOTAL_BYTES_DEVICE,
                "max_pes_total_bytes"
            );
            assert_eq!(
                limits.damaged_units, TS_DEMUX_DAMAGED_UNITS,
                "damaged_units"
            );
        }
        {
            let limits = TsDemuxLimits::for_profile(Profile::Server);
            assert_eq!(
                limits.max_pes_unit_bytes, TS_DEMUX_MAX_PES_UNIT_BYTES,
                "max_pes_unit_bytes"
            );
            assert_eq!(
                limits.max_probe_backlog_bytes, TS_DEMUX_MAX_PROBE_BACKLOG_BYTES,
                "max_probe_backlog_bytes"
            );
            assert_eq!(
                limits.max_probe_backlog_total_bytes, TS_DEMUX_MAX_PROBE_BACKLOG_TOTAL_BYTES,
                "max_probe_backlog_total_bytes"
            );
            assert_eq!(
                limits.max_unattributed_bytes, TS_DEMUX_MAX_UNATTRIBUTED_BYTES,
                "max_unattributed_bytes"
            );
            assert_eq!(
                limits.max_degraded_events, TS_DEMUX_MAX_DEGRADED_EVENTS_SERVER,
                "max_degraded_events"
            );
            assert_eq!(
                limits.max_programs, TS_DEMUX_MAX_PROGRAMS_SERVER,
                "max_programs"
            );
            assert_eq!(
                limits.max_es_pids, TS_DEMUX_MAX_ES_PIDS_SERVER,
                "max_es_pids"
            );
            assert_eq!(
                limits.max_pes_total_bytes, TS_DEMUX_MAX_PES_TOTAL_BYTES_SERVER,
                "max_pes_total_bytes"
            );
            assert_eq!(
                limits.damaged_units, TS_DEMUX_DAMAGED_UNITS,
                "damaged_units"
            );
        }
        {
            let limits = TsDemuxLimits::for_profile(Profile::Headend);
            assert_eq!(
                limits.max_pes_unit_bytes, TS_DEMUX_MAX_PES_UNIT_BYTES,
                "max_pes_unit_bytes"
            );
            assert_eq!(
                limits.max_probe_backlog_bytes, TS_DEMUX_MAX_PROBE_BACKLOG_BYTES,
                "max_probe_backlog_bytes"
            );
            assert_eq!(
                limits.max_probe_backlog_total_bytes, TS_DEMUX_MAX_PROBE_BACKLOG_TOTAL_BYTES,
                "max_probe_backlog_total_bytes"
            );
            assert_eq!(
                limits.max_unattributed_bytes, TS_DEMUX_MAX_UNATTRIBUTED_BYTES,
                "max_unattributed_bytes"
            );
            assert_eq!(
                limits.max_degraded_events, TS_DEMUX_MAX_DEGRADED_EVENTS_HEADEND,
                "max_degraded_events"
            );
            assert_eq!(
                limits.max_programs, TS_DEMUX_MAX_PROGRAMS_HEADEND,
                "max_programs"
            );
            assert_eq!(
                limits.max_es_pids, TS_DEMUX_MAX_ES_PIDS_HEADEND,
                "max_es_pids"
            );
            assert_eq!(
                limits.max_pes_total_bytes, TS_DEMUX_MAX_PES_TOTAL_BYTES_HEADEND,
                "max_pes_total_bytes"
            );
            assert_eq!(
                limits.damaged_units, TS_DEMUX_DAMAGED_UNITS,
                "damaged_units"
            );
        }
    }

    #[test]
    fn per_unit_caps_are_equal_on_every_profile() {
        for profile in Profile::ALL {
            let limits = TsDemuxLimits::for_profile(profile);
            assert_eq!(limits.max_pes_unit_bytes.get(), 64 << 20, "{profile:?}");
            assert_eq!(limits.max_probe_backlog_bytes, 64 << 20, "{profile:?}");
            assert!(limits.max_probe_backlog_total_bytes >= limits.max_probe_backlog_bytes);
            assert!(limits.max_pes_total_bytes >= limits.max_pes_unit_bytes.get());
        }
    }

    #[test]
    fn capacities_grow_with_the_profile() {
        let v = Profile::ALL.map(|p| TsDemuxLimits::for_profile(p).max_probe_backlog_total_bytes);
        assert!(
            v.windows(2).all(|w| w[0] <= w[1]),
            "max_probe_backlog_total_bytes: {v:?}"
        );
        let v = Profile::ALL.map(|p| TsDemuxLimits::for_profile(p).max_unattributed_bytes);
        assert!(
            v.windows(2).all(|w| w[0] <= w[1]),
            "max_unattributed_bytes: {v:?}"
        );
        let v = Profile::ALL.map(|p| TsDemuxLimits::for_profile(p).max_degraded_events);
        assert!(
            v.windows(2).all(|w| w[0] <= w[1]),
            "max_degraded_events: {v:?}"
        );
        let v = Profile::ALL.map(|p| TsDemuxLimits::for_profile(p).max_programs);
        assert!(v.windows(2).all(|w| w[0] <= w[1]), "max_programs: {v:?}");
        let v = Profile::ALL.map(|p| TsDemuxLimits::for_profile(p).max_es_pids);
        assert!(v.windows(2).all(|w| w[0] <= w[1]), "max_es_pids: {v:?}");
        let v = Profile::ALL.map(|p| TsDemuxLimits::for_profile(p).max_pes_total_bytes);
        assert!(
            v.windows(2).all(|w| w[0] <= w[1]),
            "max_pes_total_bytes: {v:?}"
        );
    }

    #[test]
    fn each_setter_changes_only_its_field() {
        {
            let base = TsDemuxLimits::for_profile(Profile::Server);
            let value = crate::units::non_zero(1);
            let changed = base.with_max_pes_unit_bytes(value);
            assert_eq!(changed.max_pes_unit_bytes, value);
            assert_eq!(
                changed.max_probe_backlog_bytes, base.max_probe_backlog_bytes,
                "max_probe_backlog_bytes"
            );
            assert_eq!(
                changed.max_probe_backlog_total_bytes, base.max_probe_backlog_total_bytes,
                "max_probe_backlog_total_bytes"
            );
            assert_eq!(
                changed.max_unattributed_bytes, base.max_unattributed_bytes,
                "max_unattributed_bytes"
            );
            assert_eq!(
                changed.max_degraded_events, base.max_degraded_events,
                "max_degraded_events"
            );
            assert_eq!(changed.max_programs, base.max_programs, "max_programs");
            assert_eq!(changed.max_es_pids, base.max_es_pids, "max_es_pids");
            assert_eq!(
                changed.max_pes_total_bytes, base.max_pes_total_bytes,
                "max_pes_total_bytes"
            );
            assert_eq!(changed.damaged_units, base.damaged_units, "damaged_units");
        }
        {
            let base = TsDemuxLimits::for_profile(Profile::Server);
            let value = 1;
            let changed = base.with_max_probe_backlog_bytes(value);
            assert_eq!(changed.max_probe_backlog_bytes, value);
            assert_eq!(
                changed.max_pes_unit_bytes, base.max_pes_unit_bytes,
                "max_pes_unit_bytes"
            );
            assert_eq!(
                changed.max_probe_backlog_total_bytes, base.max_probe_backlog_total_bytes,
                "max_probe_backlog_total_bytes"
            );
            assert_eq!(
                changed.max_unattributed_bytes, base.max_unattributed_bytes,
                "max_unattributed_bytes"
            );
            assert_eq!(
                changed.max_degraded_events, base.max_degraded_events,
                "max_degraded_events"
            );
            assert_eq!(changed.max_programs, base.max_programs, "max_programs");
            assert_eq!(changed.max_es_pids, base.max_es_pids, "max_es_pids");
            assert_eq!(
                changed.max_pes_total_bytes, base.max_pes_total_bytes,
                "max_pes_total_bytes"
            );
            assert_eq!(changed.damaged_units, base.damaged_units, "damaged_units");
        }
        {
            let base = TsDemuxLimits::for_profile(Profile::Server);
            let value = 1;
            let changed = base.with_max_probe_backlog_total_bytes(value);
            assert_eq!(changed.max_probe_backlog_total_bytes, value);
            assert_eq!(
                changed.max_pes_unit_bytes, base.max_pes_unit_bytes,
                "max_pes_unit_bytes"
            );
            assert_eq!(
                changed.max_probe_backlog_bytes, base.max_probe_backlog_bytes,
                "max_probe_backlog_bytes"
            );
            assert_eq!(
                changed.max_unattributed_bytes, base.max_unattributed_bytes,
                "max_unattributed_bytes"
            );
            assert_eq!(
                changed.max_degraded_events, base.max_degraded_events,
                "max_degraded_events"
            );
            assert_eq!(changed.max_programs, base.max_programs, "max_programs");
            assert_eq!(changed.max_es_pids, base.max_es_pids, "max_es_pids");
            assert_eq!(
                changed.max_pes_total_bytes, base.max_pes_total_bytes,
                "max_pes_total_bytes"
            );
            assert_eq!(changed.damaged_units, base.damaged_units, "damaged_units");
        }
        {
            let base = TsDemuxLimits::for_profile(Profile::Server);
            let value = 1;
            let changed = base.with_max_unattributed_bytes(value);
            assert_eq!(changed.max_unattributed_bytes, value);
            assert_eq!(
                changed.max_pes_unit_bytes, base.max_pes_unit_bytes,
                "max_pes_unit_bytes"
            );
            assert_eq!(
                changed.max_probe_backlog_bytes, base.max_probe_backlog_bytes,
                "max_probe_backlog_bytes"
            );
            assert_eq!(
                changed.max_probe_backlog_total_bytes, base.max_probe_backlog_total_bytes,
                "max_probe_backlog_total_bytes"
            );
            assert_eq!(
                changed.max_degraded_events, base.max_degraded_events,
                "max_degraded_events"
            );
            assert_eq!(changed.max_programs, base.max_programs, "max_programs");
            assert_eq!(changed.max_es_pids, base.max_es_pids, "max_es_pids");
            assert_eq!(
                changed.max_pes_total_bytes, base.max_pes_total_bytes,
                "max_pes_total_bytes"
            );
            assert_eq!(changed.damaged_units, base.damaged_units, "damaged_units");
        }
        {
            let base = TsDemuxLimits::for_profile(Profile::Server);
            let value = 1;
            let changed = base.with_max_degraded_events(value);
            assert_eq!(changed.max_degraded_events, value);
            assert_eq!(
                changed.max_pes_unit_bytes, base.max_pes_unit_bytes,
                "max_pes_unit_bytes"
            );
            assert_eq!(
                changed.max_probe_backlog_bytes, base.max_probe_backlog_bytes,
                "max_probe_backlog_bytes"
            );
            assert_eq!(
                changed.max_probe_backlog_total_bytes, base.max_probe_backlog_total_bytes,
                "max_probe_backlog_total_bytes"
            );
            assert_eq!(
                changed.max_unattributed_bytes, base.max_unattributed_bytes,
                "max_unattributed_bytes"
            );
            assert_eq!(changed.max_programs, base.max_programs, "max_programs");
            assert_eq!(changed.max_es_pids, base.max_es_pids, "max_es_pids");
            assert_eq!(
                changed.max_pes_total_bytes, base.max_pes_total_bytes,
                "max_pes_total_bytes"
            );
            assert_eq!(changed.damaged_units, base.damaged_units, "damaged_units");
        }
        {
            let base = TsDemuxLimits::for_profile(Profile::Server);
            let value = 1;
            let changed = base.with_max_programs(value);
            assert_eq!(changed.max_programs, value);
            assert_eq!(
                changed.max_pes_unit_bytes, base.max_pes_unit_bytes,
                "max_pes_unit_bytes"
            );
            assert_eq!(
                changed.max_probe_backlog_bytes, base.max_probe_backlog_bytes,
                "max_probe_backlog_bytes"
            );
            assert_eq!(
                changed.max_probe_backlog_total_bytes, base.max_probe_backlog_total_bytes,
                "max_probe_backlog_total_bytes"
            );
            assert_eq!(
                changed.max_unattributed_bytes, base.max_unattributed_bytes,
                "max_unattributed_bytes"
            );
            assert_eq!(
                changed.max_degraded_events, base.max_degraded_events,
                "max_degraded_events"
            );
            assert_eq!(changed.max_es_pids, base.max_es_pids, "max_es_pids");
            assert_eq!(
                changed.max_pes_total_bytes, base.max_pes_total_bytes,
                "max_pes_total_bytes"
            );
            assert_eq!(changed.damaged_units, base.damaged_units, "damaged_units");
        }
        {
            let base = TsDemuxLimits::for_profile(Profile::Server);
            let value = 1;
            let changed = base.with_max_es_pids(value);
            assert_eq!(changed.max_es_pids, value);
            assert_eq!(
                changed.max_pes_unit_bytes, base.max_pes_unit_bytes,
                "max_pes_unit_bytes"
            );
            assert_eq!(
                changed.max_probe_backlog_bytes, base.max_probe_backlog_bytes,
                "max_probe_backlog_bytes"
            );
            assert_eq!(
                changed.max_probe_backlog_total_bytes, base.max_probe_backlog_total_bytes,
                "max_probe_backlog_total_bytes"
            );
            assert_eq!(
                changed.max_unattributed_bytes, base.max_unattributed_bytes,
                "max_unattributed_bytes"
            );
            assert_eq!(
                changed.max_degraded_events, base.max_degraded_events,
                "max_degraded_events"
            );
            assert_eq!(changed.max_programs, base.max_programs, "max_programs");
            assert_eq!(
                changed.max_pes_total_bytes, base.max_pes_total_bytes,
                "max_pes_total_bytes"
            );
            assert_eq!(changed.damaged_units, base.damaged_units, "damaged_units");
        }
        {
            let base = TsDemuxLimits::for_profile(Profile::Server);
            let value = 1;
            let changed = base.with_max_pes_total_bytes(value);
            assert_eq!(changed.max_pes_total_bytes, value);
            assert_eq!(
                changed.max_pes_unit_bytes, base.max_pes_unit_bytes,
                "max_pes_unit_bytes"
            );
            assert_eq!(
                changed.max_probe_backlog_bytes, base.max_probe_backlog_bytes,
                "max_probe_backlog_bytes"
            );
            assert_eq!(
                changed.max_probe_backlog_total_bytes, base.max_probe_backlog_total_bytes,
                "max_probe_backlog_total_bytes"
            );
            assert_eq!(
                changed.max_unattributed_bytes, base.max_unattributed_bytes,
                "max_unattributed_bytes"
            );
            assert_eq!(
                changed.max_degraded_events, base.max_degraded_events,
                "max_degraded_events"
            );
            assert_eq!(changed.max_programs, base.max_programs, "max_programs");
            assert_eq!(changed.max_es_pids, base.max_es_pids, "max_es_pids");
            assert_eq!(changed.damaged_units, base.damaged_units, "damaged_units");
        }
    }

    /// The Vec-based frame-period median the fixed window replaced, used as
    /// an executable oracle over randomized and real capture steps.
    #[test]
    fn frame_period_window_matches_vec_oracle() {
        let mut state = 0x243F_6A88_85A3_08D3u64;
        let mut next = || {
            state = state
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            state
        };
        let mut steps: Vec<u64> = (0..256).map(|_| next() % 3_000_000).collect();
        let media = test_harness::collect::media_from_ts(&test_fixtures::read("ts/h264-aac.ts"))
            .expect("fixture demuxes");
        for track in &media.tracks {
            let mut previous = None;
            for sample in &track.samples {
                let dts = sample
                    .timing
                    .and_then(|timing| timing.dts())
                    .unwrap_or_default()
                    .unsigned_abs();
                if let Some(prev) = previous {
                    steps.push(dts.wrapping_sub(prev));
                }
                previous = Some(dts);
            }
        }
        let mut old: Vec<u64> = Vec::new();
        let mut new = FramePeriodWindow::new();
        for period in steps {
            if old.len() == FRAME_PERIOD_WINDOW {
                old.remove(0);
            }
            old.push(period);
            new.push(period);
            let mut sorted = old.clone();
            sorted.sort_unstable();
            assert_eq!(
                new.median(),
                sorted[sorted.len() / MEDIAN_INDEX_DIVISOR],
                "median drifted from the Vec oracle"
            );
        }
    }

    /// Old `check_cc` copied verbatim from origin/main, with only the
    /// receiver turned into an explicit demux argument.
    fn oracle_check_cc(
        demux: &mut StreamingTsDemux,
        pid: Pid,
        cc: ContinuityCounter,
        raw: &[u8; TS_PACKET_SIZE],
        discontinuity_signalled: bool,
        packet_index: u64,
    ) -> CcVerdict {
        let track = demux.live_track_id(pid);
        let media = demux.streams.get(&pid).and_then(StreamState::media_time);
        match demux.cc_states.entry(pid) {
            Entry::Occupied(mut e) => {
                let state = e.get_mut();
                if !state.initialized {
                    state.initialized = true;
                    state.last_cc = cc;
                    state.last_packet = Some(*raw);
                    return CcVerdict::Deliver;
                }
                // §2.4.3.3: a legal duplicate repeats the previous packet
                // byte-for-byte (PCR field excepted), same continuity_counter.
                // The decoder shall discard it — it carries no new data, and
                // feeding it to the reassembler duplicated 184 payload bytes
                // into the access unit under construction (r04-W49).
                //
                // `pkt.payload` alone cannot decide this: a duplicate's PCR is
                // legally re-encoded, so the comparison must cover the whole
                // packet. `check_duplicate` also folds in the "two, and only
                // two consecutive" rule — a third identical repeat is an error,
                // not a duplicate.
                if cc == state.last_cc
                    && let Some(prev) = state.last_packet
                {
                    match mpeg_ts::ts_dup::check_duplicate(&prev, raw, state.dup_used_for_last) {
                        // §2.4.3.3's one legal repeat. `dup_used_for_last`
                        // records that this PID has now spent it.
                        mpeg_ts::ts_dup::DuplicateVerdict::Legal => {
                            state.dup_used_for_last = true;
                            state.last_packet = Some(*raw);
                            return CcVerdict::Duplicate;
                        }
                        // A third (or later) identical repeat: "two, and only
                        // two" consecutive packets (§2.4.3.3; TR 101 290 1.4
                        // "duplicate more than twice") makes it a continuity
                        // fault, reported once PER excess packet. No packet
                        // was lost - it is a redundant copy - so its payload
                        // is discarded like a duplicate rather than dropping
                        // the access unit under construction, and the run
                        // stays "spent" (`dup_used_for_last` is NOT reset),
                        // so a 5-packet run reports 3 faults, not an
                        // alternating legal/illegal pattern.
                        mpeg_ts::ts_dup::DuplicateVerdict::IllegalThirdRepeat => {
                            if !discontinuity_signalled {
                                report_degradation(
                                    &mut demux.events,
                                    track,
                                    media,
                                    InputDegradation::ContinuityGap {
                                        expected: state.last_cc.next().value(),
                                        got: cc.value(),
                                    },
                                    EventProvenance {
                                        pid: Some(pid),
                                        packet_index: Some(packet_index),
                                        program_number: None,
                                    },
                                );
                            }
                            state.last_packet = Some(*raw);
                            return CcVerdict::Duplicate;
                        }
                        _ => {}
                    }
                }
                let expected = state.last_cc.next();
                let mut verdict = CcVerdict::Deliver;
                if !discontinuity_signalled && cc != expected {
                    report_degradation(
                        &mut demux.events,
                        track,
                        media,
                        InputDegradation::ContinuityGap {
                            expected: expected.value(),
                            got: cc.value(),
                        },
                        EventProvenance {
                            pid: Some(pid),
                            packet_index: Some(packet_index),
                            program_number: None,
                        },
                    );
                    // The gap lost at least one packet, so the access unit the
                    // reassembler is part-way through is missing bytes. Let it
                    // be delivered as if complete and it is corrupt — the
                    // coarse timeline repair (`rebase`) cannot tell a complete
                    // PES from a truncated one. Request the drop, matching
                    // `rtp_stream`'s own response to loss.
                    verdict = CcVerdict::Gap;
                }
                state.last_cc = cc;
                state.last_packet = Some(*raw);
                state.dup_used_for_last = false;
                verdict
            }
            Entry::Vacant(e) => {
                e.insert(CcState {
                    initialized: true,
                    last_cc: cc,
                    last_packet: Some(*raw),
                    dup_used_for_last: false,
                });
                CcVerdict::Deliver
            }
        }
    }

    #[test]
    fn pid_indexed_cc_matches_verbatim_oracle_including_reports_and_removals() {
        let mut state = 0xA076_1D64_78BD_642Fu64;
        let mut next = || {
            state = state
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            state
        };
        let mut packets: Vec<(Pid, ContinuityCounter, [u8; TS_PACKET_SIZE], bool)> = Vec::new();
        let mut template = [0u8; TS_PACKET_SIZE];
        for byte in &mut template {
            *byte = (next() & 0xFF) as u8;
        }
        let repeated = Pid::from_wire_masked(0x0100);
        let counter = ContinuityCounter::from_wire_masked(3);
        for _ in 0..6 {
            packets.push((repeated, counter, template, false));
        }
        let mut templates: Vec<[u8; TS_PACKET_SIZE]> = vec![template];
        for _ in 0..512 {
            let word = next();
            let pid = Pid::from_wire_masked((word & 0x1FFF) as u16);
            let cc = ContinuityCounter::from_wire_masked((word >> 16) as u8);
            if templates.is_empty() || word % 3 == 0 {
                let mut raw = [0u8; TS_PACKET_SIZE];
                for byte in &mut raw {
                    *byte = (next() & 0xFF) as u8;
                }
                templates.push(raw);
            }
            let raw = templates[(word as usize) % templates.len()];
            packets.push((pid, cc, raw, word % 11 == 0));
        }
        let ts = test_fixtures::read("ts/h264-aac.ts");
        for raw in ts.chunks_exact(TS_PACKET_SIZE) {
            let raw: &[u8; TS_PACKET_SIZE] = raw.try_into().expect("188-byte packet");
            if let Ok(pkt) = TsPacket::parse(raw) {
                packets.push((pkt.header.pid, pkt.header.continuity_counter, *raw, false));
            }
        }

        let mut actual_demux = StreamingTsDemux::new(test_limits());
        let mut oracle_demux = StreamingTsDemux::new(test_limits());
        for (index, (pid, cc, raw, signalled)) in packets.into_iter().enumerate() {
            let actual = actual_demux.check_cc(pid, cc, &raw, signalled, index as u64);
            let expected =
                oracle_check_cc(&mut oracle_demux, pid, cc, &raw, signalled, index as u64);
            assert_eq!(actual, expected, "CC verdict drifted at packet {index}");
            let actual_events: Vec<String> = actual_demux
                .events
                .iter()
                .map(|event| format!("{event:?}"))
                .collect();
            let expected_events: Vec<String> = oracle_demux
                .events
                .iter()
                .map(|event| format!("{event:?}"))
                .collect();
            assert_eq!(actual_events, expected_events, "reports drifted at {index}");
            assert_eq!(
                actual_demux.cc_states.len(),
                oracle_demux.cc_states.len(),
                "state count drifted at {index}"
            );
            for (pid, state) in &actual_demux.cc_states {
                let theirs = oracle_demux.cc_states.get(pid).expect("same state set");
                assert_eq!(state.last_cc, theirs.last_cc, "last_cc drifted at {index}");
                assert_eq!(
                    state.last_packet, theirs.last_packet,
                    "duplicate baseline drifted at {index}"
                );
                assert_eq!(
                    state.dup_used_for_last, theirs.dup_used_for_last,
                    "duplicate budget drifted at {index}"
                );
            }
            // A PMT withdrawing the PID, then a timeline restart: both
            // implementations must drop the same state.
            if index % 97 == 96 {
                actual_demux.cc_states.remove(&pid);
                oracle_demux.cc_states.remove(&pid);
            }
            if index % 193 == 192 {
                actual_demux.cc_states.clear();
                oracle_demux.cc_states.clear();
            }
        }
    }

    #[test]
    fn cc_state_does_not_leak_when_a_pid_is_toggled() {
        let cc = ContinuityCounter::from_wire_masked(3);
        let mut raw = [0u8; TS_PACKET_SIZE];
        raw[0] = 0x47;
        let mut demux = StreamingTsDemux::new(test_limits());
        for index in 0..10_000u64 {
            let pid = Pid::from_wire_masked(0x0100 + (index % 64) as u16);
            demux.check_cc(pid, cc, &raw, false, index);
            demux.remove_track_state(pid).expect("PMT removal succeeds");
            assert!(
                demux.cc_states.len() <= 1,
                "CC state leaked after {} PID flips: {}",
                index + 1,
                demux.cc_states.len()
            );
        }
        let live = Pid::from_wire_masked(0x0100);
        demux.check_cc(live, cc, &raw, false, 10_000);
        assert_eq!(demux.cc_states.len(), 1, "only the live PID remains");
    }
}
