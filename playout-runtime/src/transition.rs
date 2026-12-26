//! Transition planning: given a [`Schedule`] and
//! the current channel-timeline position, what transition happens next, at
//! what instant, and what timeline-continuity actions it implies.
//!
//! Issue [#748](https://github.com/fishloa/rust-broadcast/issues/748)'s
//! framing: **the hard part is the transition, not the schedule.** Joining
//! two sources means timeline continuity across the join — a PTS-rebase
//! offset so the incoming source's own clock lands continuously on the
//! shared channel timeline (the parameter `transmux`'s IR transform would
//! consume to actually rewrite sample timestamps — this crate computes the
//! number, it does not touch sample bytes), plus a discontinuity flag when
//! the codec configuration changes across the join (the signal
//! `broadcast_hls::mark_init_discontinuities` would act on downstream). "A
//! schedule that plays the right thing at the wrong timestamp is worse than
//! no scheduler" — so [`TransitionPlan`] is the primary thing this crate's
//! tests hold to timeline-correctness, not the schedule bookkeeping.

use crate::schedule::{Playhead, Schedule, ScheduleEntry};

/// The computed plan for joining `from` into `to` at [`Self::at_pts`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TransitionPlan {
    /// The channel-timeline instant the join happens at — `to`'s
    /// `planned_start`.
    pub at_pts: u64,
    /// Add this to one of `to`'s own PTS values to place it on the shared
    /// channel timeline (see [`Self::rebase`]). `i128` so it can hold the
    /// full possible difference of two `u64` instants without clamping —
    /// this crate never silently narrows a rebase computation. May be
    /// negative when `to`'s own clock numbering starts after the channel
    /// instant it is joining at (an unusual but not-impossible schedule).
    pub pts_rebase_offset: i128,
    /// Whether `from` and `to` carry different
    /// [`CodecConfigId`](crate::schedule::CodecConfigId)s — a discontinuity
    /// that must be signalled downstream (init-segment change / new codec
    /// config), never something this crate transcodes or conforms away.
    pub discontinuity: bool,
}

impl TransitionPlan {
    /// Plan the transition from `from` into `to`. `to.planned_start` is the
    /// channel-timeline instant the join happens at; the rebase offset is
    /// derived so that `to.source_start_pts`, once rebased, lands exactly on
    /// that instant.
    #[must_use]
    pub fn plan(from: &ScheduleEntry, to: &ScheduleEntry) -> Self {
        let at_pts = to.planned_start;
        let pts_rebase_offset = i128::from(at_pts) - i128::from(to.source_start_pts);
        TransitionPlan {
            at_pts,
            pts_rebase_offset,
            discontinuity: from.codec_config != to.codec_config,
        }
    }

    /// Map one of `to`'s own PTS values onto the shared channel timeline
    /// (`source_pts + pts_rebase_offset`).
    ///
    /// Returns `None` rather than wrapping if the rebased instant would fall
    /// outside `u64`'s range (e.g. a source PTS before the source's own
    /// declared start, rebasing to before the join instant) — this crate
    /// never silently produces a timeline instant that doesn't correspond to
    /// the input.
    ///
    /// # `source_pts` must already be unwrapped (PLAY-W2, #1126)
    ///
    /// `pts_rebase_offset` is fixed once, at [`Self::plan`], from
    /// `to.source_start_pts`. If `to` is a live or long-running source whose
    /// own PTS numbering wraps mid-entry (e.g. a 33-bit MPEG PTS every
    /// ~26.5 h) and `source_pts` here is the *raw, wrapped* value, the
    /// result is off by the wrap modulus — silently landing far from the
    /// true timeline position ("the right thing at the wrong timestamp",
    /// exactly what this module's own doc warns against). This crate has no
    /// way to detect that from a single `source_pts` value: `rebase` is
    /// pure, with no memory of previously-seen values to compare against.
    /// The caller must unroll any source-clock wrap *before* calling this
    /// (`timed_metadata::Timeline` already does exactly this for 33-bit MPEG PTS)
    /// so every `source_pts` passed here is monotonic within the entry — or
    /// use [`Self::rebase_wrapped`], which does the unroll for a raw 33-bit PTS.
    #[must_use]
    pub fn rebase(&self, source_pts: u64) -> Option<u64> {
        let rebased = i128::from(source_pts) + self.pts_rebase_offset;
        u64::try_from(rebased).ok()
    }

    /// [`Self::rebase`] for a **raw, still-wrapped** 33-bit source PTS
    /// (PLAY-W2 hardening): `raw_pts` is unrolled against
    /// `last_unwrapped_pts` (the previous *unwrapped* source PTS of this
    /// entry, e.g. `to.source_start_pts` for the first sample) with
    /// [`broadcast_common::clock33::unwrap_delta`], then rebased. Handles one
    /// wrap in either direction, so a source straddling 2^33 lands on the
    /// right timeline instant instead of off by the modulus.
    ///
    /// Returns `None` if `raw_pts` is not a 33-bit value (`>= 2^33`, i.e.
    /// it is not a raw wire PTS) or the result is out of `u64` range.
    #[must_use]
    pub fn rebase_wrapped(&self, raw_pts: u64, last_unwrapped_pts: u64) -> Option<u64> {
        use broadcast_common::clock33::{WRAP_33BIT, unwrap_delta};
        if raw_pts >= WRAP_33BIT {
            return None;
        }
        let prev_raw = last_unwrapped_pts % WRAP_33BIT;
        let unwrapped = unwrap_delta(i128::from(last_unwrapped_pts), prev_raw, raw_pts);
        u64::try_from(unwrapped + self.pts_rebase_offset).ok()
    }
}

/// A planned transition together with the two entries either side of it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PlannedTransition<'a> {
    /// The entry currently playing.
    pub from: &'a ScheduleEntry,
    /// The entry the channel joins into.
    pub to: &'a ScheduleEntry,
    /// The computed plan for that join.
    pub plan: TransitionPlan,
}

/// Find and plan the next transition due at or after `now`.
///
/// `now` is read in the schedule's own unit unless the schedule declares one
/// ([`Schedule::with_timescale`]), in which case it is converted, rounding down.
///
/// Returns `None` if `now` precedes every entry, or if the entry active at
/// `now` is the schedule's last entry (nothing scheduled to follow it yet).
#[must_use]
pub fn next_transition(schedule: &Schedule, now: Playhead) -> Option<PlannedTransition<'_>> {
    let idx = schedule.active_index_at(schedule.ticks_of(now))?;
    let entries = schedule.entries();
    let to = entries.get(idx + 1)?;
    let from = &entries[idx];
    Some(PlannedTransition {
        from,
        to,
        plan: TransitionPlan::plan(from, to),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::schedule::{CodecConfigId, EntryKind, Playhead, ScheduleEntry};
    use broadcast_core::timescale::Timescale;

    fn entry(
        id: &str,
        kind: EntryKind,
        planned_start: u64,
        source_start_pts: u64,
        codec_config: u64,
    ) -> ScheduleEntry {
        ScheduleEntry {
            id: id.into(),
            kind,
            planned_start,
            source_start_pts,
            codec_config: CodecConfigId::new(codec_config),
        }
    }

    /// The primary property under test: continuity across a join. Once
    /// rebased, the incoming source's own PTS sequence must land exactly on
    /// the channel timeline with no gap and no overlap — `rebase(start) ==
    /// at_pts`, and every later source PTS advances the channel timeline by
    /// exactly the same amount it advanced on the source's own clock.
    #[test]
    fn rebase_lands_the_incoming_source_continuously_on_the_channel_timeline() {
        let programme = entry("prog-1", EntryKind::Programme, 0, 0, 1);
        // The ad's own asset timeline starts at PTS 5_000 (e.g. it is itself
        // a clip cut from a longer source), and is scheduled to join the
        // channel at channel-timeline instant 1_000_000.
        let ad = entry("ad-1", EntryKind::Ad, 1_000_000, 5_000, 1);

        let plan = TransitionPlan::plan(&programme, &ad);
        assert_eq!(plan.at_pts, 1_000_000);

        // The ad's very first sample lands exactly at the join instant.
        assert_eq!(plan.rebase(5_000), Some(1_000_000));
        // One second later (90 kHz) on the ad's own clock is one second
        // later on the channel timeline too — no drift introduced by the
        // rebase itself.
        assert_eq!(plan.rebase(5_000 + 90_000), Some(1_090_000));
        // Ten seconds later.
        assert_eq!(plan.rebase(5_000 + 900_000), Some(1_900_000));
    }

    #[test]
    fn rebase_offset_can_be_negative_when_source_starts_after_the_join_instant() {
        // A degenerate but legal schedule: the source's own clock numbering
        // starts past the channel instant it joins at.
        let from = entry("prog-1", EntryKind::Programme, 0, 0, 1);
        let to = entry("ad-1", EntryKind::Ad, 100, 500, 1);
        let plan = TransitionPlan::plan(&from, &to);
        assert_eq!(plan.pts_rebase_offset, -400);
        assert_eq!(plan.rebase(500), Some(100));
        // A source PTS below its own declared start rebases to a negative
        // channel instant — reported as `None`, never wrapped.
        assert_eq!(plan.rebase(300), None);
    }

    #[test]
    fn rebase_returns_none_rather_than_wrapping_out_of_range() {
        let from = entry("prog-1", EntryKind::Programme, 0, 0, 1);
        let to = entry("ad-1", EntryKind::Ad, 0, u64::MAX, 1);
        let plan = TransitionPlan::plan(&from, &to);

        // The source's own declared start rebases exactly onto the join
        // instant, even though the raw offset is a huge negative i128.
        assert_eq!(plan.rebase(u64::MAX), Some(0));
        // Anything before the source's own start would rebase to a negative
        // channel instant — reported honestly as `None`, not wrapped into a
        // huge bogus `u64`.
        assert_eq!(plan.rebase(0), None);
    }

    #[test]
    fn discontinuity_flags_a_codec_config_change_across_the_join() {
        let from = entry("prog-1", EntryKind::Programme, 0, 0, 1);
        let same = entry("prog-2", EntryKind::Programme, 1_000, 0, 1);
        let different = entry("ad-1", EntryKind::Ad, 1_000, 0, 2);

        assert!(!TransitionPlan::plan(&from, &same).discontinuity);
        assert!(TransitionPlan::plan(&from, &different).discontinuity);
    }

    #[test]
    fn next_transition_walks_the_schedule() {
        let mut sched = Schedule::default();
        sched
            .push(entry("prog-1", EntryKind::Programme, 0, 0, 1))
            .unwrap();
        sched
            .push(entry("ad-1", EntryKind::Ad, 1_000, 0, 2))
            .unwrap();
        sched
            .push(entry("prog-2", EntryKind::Programme, 2_000, 0, 1))
            .unwrap();

        let at = Playhead::new(500, Timescale::MICROS);
        let t = next_transition(&sched, at).unwrap();
        assert_eq!(t.from.id, "prog-1");
        assert_eq!(t.to.id, "ad-1");
        assert!(t.plan.discontinuity);

        let t = next_transition(&sched, Playhead::new(1_500, Timescale::MICROS)).unwrap();
        assert_eq!(t.from.id, "ad-1");
        assert_eq!(t.to.id, "prog-2");

        // No entry follows the last one yet.
        assert!(next_transition(&sched, Playhead::new(2_500, Timescale::MICROS)).is_none());
        // pts 0 IS prog-1's start, so the next transition is still found.
        assert!(next_transition(&sched, Playhead::new(0, Timescale::MICROS)).is_some());
    }

    #[test]
    fn a_playhead_on_another_timescale_names_another_instant() {
        let mut sched = Schedule::with_timescale(broadcast_core::timescale!(90_000));
        sched
            .push(entry("prog-1", EntryKind::Programme, 0, 0, 1))
            .unwrap();
        sched
            .push(entry("ad-1", EntryKind::Ad, 90_000, 0, 2))
            .unwrap();
        let clock = broadcast_core::timescale!(90_000);
        let name = |t: &PlannedTransition<'_>| t.from.id.clone();
        let before = next_transition(&sched, Playhead::new(500_000, Timescale::MICROS));
        let after = next_transition(&sched, Playhead::new(4_500, clock));
        assert_eq!(
            before.as_ref().map(name),
            after.as_ref().map(name),
            "0.5 s and 4 500 ticks at 90 kHz are the same instant"
        );
    }

    /// PLAY-W2: a raw 33-bit source PTS that wrapped mid-entry must land on
    /// the right channel instant (values straddling 2^33), not off by 2^33.
    #[test]
    fn rebase_wrapped_handles_a_source_pts_wrap() {
        use broadcast_common::clock33::WRAP_33BIT;
        let start = WRAP_33BIT - 90_000;
        let from = entry("prog-1", EntryKind::Programme, 0, 0, 1);
        let to = entry("prog-2", EntryKind::Programme, 1_000_000, start, 1);
        let plan = TransitionPlan::plan(&from, &to);
        // Before the wrap: same as plain rebase.
        assert_eq!(plan.rebase_wrapped(start, start), Some(1_000_000));
        // Two seconds later the raw PTS has wrapped to 90_000.
        assert_eq!(
            plan.rebase_wrapped(90_000, start),
            Some(1_000_000 + 180_000)
        );
        // The naive (documented-unsafe) call lands ~2^33 away.
        assert_ne!(plan.rebase(90_000), Some(1_180_000));
        // A later sample after the unwrapped accumulator crossed the wrap.
        assert_eq!(
            plan.rebase_wrapped(180_000, WRAP_33BIT + 90_000),
            Some(1_000_000 + 270_000)
        );
        // Not a 33-bit wire value.
        assert_eq!(plan.rebase_wrapped(WRAP_33BIT, start), None);
    }
}
