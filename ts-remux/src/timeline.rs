//! One input's timeline on the output clock.
//!
//! The first PCR of the input's master PCR PID is the anchor: the output tick at which it may first
//! leave. Each later master PCR advances the timeline by its own modular distance (read across the
//! wrap by `broadcast_common::clock33`), and the packets between two PCRs are placed by linear
//! interpolation over their position in the input. A step that is not forward, or wider than the
//! caller's limit without a `discontinuity_indicator` is not adopted at once: it becomes a candidate,
//! and the timeline re-anchors only when the next PCR carries on from it (a corrupt single PCR never
//! gets that confirmation).

use alloc::collections::{BTreeMap, BTreeSet};

use broadcast_common::clock33::pcr_signed_distance;
use mpeg_ts::pid::Pid;

#[derive(Debug, Default)]
pub(crate) struct Timeline {
    anchor: Option<u64>,
    offset: u64,
    last_idx: u64,
    last_pcr: u64,
    last_ideal: u64,
    candidate: Option<u64>,
    pub(crate) k: BTreeMap<Pid, u64>,
    pub(crate) reset: BTreeSet<Pid>,
}

/// What a master PCR did to the timeline, and how the packets waiting for a time are placed.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Step {
    /// The first PCR: every waiting packet leaves at `ideal`.
    Anchored { ideal: u64 },
    /// A flagged discontinuity: waiting packets leave at `old_ideal`, then the timeline restarts.
    Reanchored { ideal: u64, old_ideal: u64 },
    /// Waiting packets between `prev_idx` and `idx` are interpolated from `prev_ideal` to `ideal`.
    Advanced {
        ideal: u64,
        prev_idx: u64,
        prev_ideal: u64,
    },
    /// The PCR is not adopted and the packet waits for the next one.
    Ignored,
}

impl Timeline {
    pub(crate) fn anchored(&self) -> bool {
        self.anchor.is_some()
    }

    pub(crate) fn frontier(&self) -> Option<u64> {
        self.anchor.map(|_| self.last_ideal)
    }

    pub(crate) fn last_ideal(&self) -> u64 {
        self.last_ideal
    }

    pub(crate) fn restart(&mut self, pcr_pids: &BTreeSet<Pid>) {
        self.anchor = None;
        self.offset = 0;
        self.reset.extend(pcr_pids.iter().copied());
    }

    fn set_anchor(&mut self, idx: u64, pcr: u64, anchor_tick: u64) -> u64 {
        let ideal = anchor_tick.max(self.last_ideal);
        self.anchor = Some(ideal);
        self.offset = 0;
        self.last_idx = idx;
        self.last_pcr = pcr;
        self.last_ideal = ideal;
        ideal
    }

    pub(crate) fn anchor_free_running(&mut self, anchor_tick: u64) -> u64 {
        if self.anchor.is_none() {
            let ideal = anchor_tick.max(self.last_ideal);
            self.anchor = Some(ideal);
            self.last_ideal = ideal;
        }
        self.last_ideal
    }

    pub(crate) fn master_pcr(
        &mut self,
        idx: u64,
        pcr: u64,
        flagged: bool,
        anchor_tick: u64,
        limit_ticks: u64,
    ) -> Step {
        let Some(base) = self.anchor else {
            return Step::Anchored {
                ideal: self.set_anchor(idx, pcr, anchor_tick),
            };
        };
        if flagged {
            let old_ideal = self.last_ideal;
            return Step::Reanchored {
                ideal: self.set_anchor(idx, pcr, anchor_tick),
                old_ideal,
            };
        }
        let step = pcr_signed_distance(self.last_pcr, pcr);
        if step <= 0 || step.unsigned_abs() > limit_ticks {
            let confirms = self.candidate.is_some_and(|c| {
                let onward = pcr_signed_distance(c, pcr);
                onward > 0 && onward.unsigned_abs() <= limit_ticks
            });
            if confirms {
                self.candidate = None;
                let old_ideal = self.last_ideal;
                return Step::Reanchored {
                    ideal: self.set_anchor(idx, pcr, anchor_tick),
                    old_ideal,
                };
            }
            self.candidate = Some(pcr);
            return Step::Ignored;
        }
        self.candidate = None;
        self.offset = self.offset.saturating_add(step.unsigned_abs());
        let prev_idx = self.last_idx;
        let prev_ideal = self.last_ideal;
        self.last_idx = idx;
        self.last_pcr = pcr;
        let ideal = base.saturating_add(self.offset).max(prev_ideal);
        self.last_ideal = ideal;
        Step::Advanced {
            ideal,
            prev_idx,
            prev_ideal,
        }
    }
}

/// The ideal time of the packet at input position `idx` between two PCR packets.
pub(crate) fn interpolate(
    idx: u64,
    prev_idx: u64,
    prev_ideal: u64,
    next_idx: u64,
    next_ideal: u64,
) -> u64 {
    let span = next_idx.saturating_sub(prev_idx);
    if span == 0 {
        return next_ideal;
    }
    let into = idx.saturating_sub(prev_idx).min(span);
    let rise = u128::from(next_ideal.saturating_sub(prev_ideal));
    prev_ideal.saturating_add(
        u64::try_from(rise * u128::from(into) / u128::from(span)).unwrap_or(u64::MAX),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use broadcast_common::clock33::PCR_WRAP_27MHZ;

    const LIMIT: u64 = 2_700_000;

    #[test]
    fn the_first_pcr_anchors_and_later_ones_advance_by_their_distance() {
        let mut t = Timeline::default();
        assert_eq!(
            t.master_pcr(0, 1000, false, 500, LIMIT),
            Step::Anchored { ideal: 500 }
        );
        assert_eq!(
            t.master_pcr(10, 1000 + 270_000, false, 9_999, LIMIT),
            Step::Advanced {
                ideal: 500 + 270_000,
                prev_idx: 0,
                prev_ideal: 500
            }
        );
        assert_eq!(interpolate(5, 0, 500, 10, 270_500), 135_500);
    }

    #[test]
    fn the_wrap_is_a_small_forward_step() {
        let mut t = Timeline::default();
        t.master_pcr(0, PCR_WRAP_27MHZ - 100, false, 0, LIMIT);
        assert!(matches!(
            t.master_pcr(1, 200, false, 0, LIMIT),
            Step::Advanced { ideal: 300, .. }
        ));
    }

    #[test]
    fn an_unflagged_jump_waits_for_confirmation_and_a_flagged_one_reanchors() {
        let fresh = || {
            let mut t = Timeline::default();
            t.master_pcr(0, 0, false, 0, LIMIT);
            t.master_pcr(1, 100_000, false, 0, LIMIT);
            t
        };
        let mut t = fresh();
        assert_eq!(
            t.master_pcr(2, 100_000 + LIMIT + 1, false, 0, LIMIT),
            Step::Ignored
        );
        assert!(matches!(
            t.master_pcr(3, 100_000 + LIMIT + 2_000, false, 0, LIMIT),
            Step::Reanchored {
                old_ideal: 100_000,
                ..
            }
        ));
        let mut t = fresh();
        assert_eq!(
            t.master_pcr(2, 100_000 + LIMIT + 1, false, 0, LIMIT),
            Step::Ignored
        );
        assert!(matches!(
            t.master_pcr(3, 200_000, false, 0, LIMIT),
            Step::Advanced { .. }
        ));
        let mut t = fresh();
        assert!(matches!(
            t.master_pcr(2, 50_000_000, true, 0, LIMIT),
            Step::Reanchored {
                old_ideal: 100_000,
                ..
            }
        ));
    }
}
