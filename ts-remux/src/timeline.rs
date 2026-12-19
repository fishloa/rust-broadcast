//! One input's timeline on the output clock.
//!
//! The first PCR of the input's master PCR PID is the anchor: the output tick at which it may first
//! leave. Each later master PCR advances the timeline by its own modular distance, and the packets
//! between two PCRs are placed by linear interpolation over their position in the input. The
//! anchoring, the 42-bit unwrap, the re-anchoring on a discontinuity (flagged, or an unflagged step
//! wider than the caller's limit) and the time of every PCR are [`mpeg_ts::pcr::PcrTimeline`]'s;
//! this type maps an input position to an output tick and keeps the per-PID output PCR offset.

use alloc::collections::{BTreeMap, BTreeSet};
use core::time::Duration;

use broadcast_common::clock33::Clock27;
use mpeg_ts::pcr::{PCR_BASE_LAST_BYTE, PcrTimeline, Placement};
use mpeg_ts::pid::Pid;
use mpeg_ts::ts::{TS_PACKET_SIZE, TsPacket};

/// A PID no programme names: [`PcrTimeline`] reads no PCR until the master PID is set.
const NO_PCR_PID: Pid = Pid::from_const(0x1FFF);

#[derive(Debug)]
pub(crate) struct Timeline {
    clock: PcrTimeline,
    master: Option<Pid>,
    anchor: Option<u64>,
    /// The input 27 MHz time the first anchor (or the last re-anchor) was at: input PCR times
    /// map to output ticks by their difference from it.
    origin: i128,
    /// The output tick of the last anchor (the timeline time `origin`).
    anchor_base: u64,
    last_ideal: u64,
    pub(crate) k: BTreeMap<Pid, u64>,
    pub(crate) reset: BTreeSet<Pid>,
}

/// What a master PCR did to the timeline, and how the packets waiting for a time are placed.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Step {
    /// The first PCR: every waiting packet leaves at `ideal`.
    Anchored { ideal: u64 },
    /// A flagged discontinuity or a jump: waiting packets leave at `old_ideal`, then the timeline
    /// restarts.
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

impl Default for Timeline {
    fn default() -> Self {
        Self {
            clock: PcrTimeline::new(NO_PCR_PID, Duration::ZERO),
            master: None,
            anchor: None,
            origin: 0,
            anchor_base: 0,
            last_ideal: 0,
            k: BTreeMap::new(),
            reset: BTreeSet::new(),
        }
    }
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
        self.reset.extend(pcr_pids.iter().copied());
    }

    /// The output tick an input PCR of timeline time `time` takes: the time offset by the
    /// anchor this timeline maps into the output (`origin` at `anchor_base`).
    fn output_tick(&self, time: i128) -> u64 {
        let shifted = (time - self.origin).saturating_add(i128::from(self.anchor_base));
        u64::try_from(shifted).unwrap_or(u64::MAX)
    }

    /// The first anchor, or a re-anchor of the input timeline: the PCR's stream 27 MHz time
    /// `time` is at output tick `anchor_tick` (never earlier than the last tick), and every
    /// waiting packet without a time leaves at that tick.
    fn anchor_at(
        &mut self,
        anchor_tick: u64,
        time: i128,
        stamp: &mut impl FnMut(u64, Option<(u64, u64)>),
    ) -> u64 {
        let ideal = anchor_tick.max(self.last_ideal);
        self.anchor = Some(ideal);
        self.origin = time;
        self.anchor_base = ideal;
        self.last_ideal = ideal;
        stamp(ideal, None);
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

    /// The input's master PCR PID is `pid`: [`PcrTimeline`] reads its PCRs and treats an
    /// unflagged step above `max_step` as a new time base.
    pub(crate) fn set_master(&mut self, pid: Pid, max_step: Duration) {
        if self.master != Some(pid) {
            self.clock = PcrTimeline::new_confirming(pid, max_step);
            self.master = Some(pid);
        }
        self.origin = 0;
        self.anchor = None;
    }

    /// Places `pkt`, the packet at input position `idx`, on [`PcrTimeline`], and stamps the
    /// waiting packets: all at the new anchor's tick, or from `prev_idx` at `prev_ideal` to
    /// `idx` at `ideal` by [`interpolate`].
    pub(crate) fn master_pcr(
        &mut self,
        pkt: &[u8; TS_PACKET_SIZE],
        pid: Pid,
        idx: u64,
        anchor_tick: u64,
        stamp: &mut impl FnMut(u64, Option<(u64, u64)>),
    ) -> Step {
        if self.master != Some(pid) {
            return Step::Ignored;
        }
        let Some((clock, discontinuity)) = pcr_of(pkt) else {
            return Step::Ignored;
        };
        let Some(placed) = self
            .clock
            .place(packet_byte(idx), clock, discontinuity, &mut |_| {})
        else {
            return Step::Ignored;
        };
        match placed {
            Placement::Anchored { time, .. } => {
                let ideal = self.anchor_at(anchor_tick, time, stamp);
                Step::Anchored { ideal }
            }
            Placement::Followed { .. } if self.anchor.is_none() => {
                let ideal = self.anchor_at(anchor_tick, i128::from(clock.ticks()), stamp);
                Step::Anchored { ideal }
            }
            Placement::Followed {
                time,
                previous_time,
                previous_pos,
                ..
            } => {
                let prev_idx = index_of(previous_pos);
                let prev_ideal = self.output_tick(previous_time);
                let ideal = self.output_tick(time).max(prev_ideal);
                stamp(ideal, Some((prev_idx, prev_ideal)));
                self.origin = time;
                self.anchor_base = ideal;
                self.last_ideal = ideal;
                Step::Advanced {
                    ideal,
                    prev_idx,
                    prev_ideal,
                }
            }
            Placement::Reanchored { time, .. } => {
                let old_ideal = self.last_ideal;
                let ideal = self.anchor_at(anchor_tick, time, stamp);
                Step::Reanchored { ideal, old_ideal }
            }
            Placement::Unconfirmed { .. } => Step::Ignored,
            _ => Step::Ignored,
        }
    }
}

fn pcr_of(pkt: &[u8; TS_PACKET_SIZE]) -> Option<(Clock27, bool)> {
    let ts = TsPacket::parse(pkt).ok()?;
    let af = ts.adaptation_field()?.ok()?;
    let clock = af.pcr?.to_clock27().ok()?;
    Some((clock, af.discontinuity_indicator))
}

fn packet_byte(idx: u64) -> u64 {
    idx.saturating_mul(TS_PACKET_SIZE as u64)
}

fn index_of(byte_pos: u64) -> u64 {
    byte_pos.saturating_sub(PCR_BASE_LAST_BYTE) / TS_PACKET_SIZE as u64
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
    use mpeg_ts::ts::Pcr;

    const LIMIT: u64 = 2_700_000;

    fn pcr_packet(pid: Pid, ticks: u64, discontinuity: bool) -> [u8; TS_PACKET_SIZE] {
        let mut pkt = [0xFF; TS_PACKET_SIZE];
        pkt[0] = 0x47;
        pkt[1] = u8::try_from(pid.value() >> 8).unwrap_or(0);
        pkt[2] = u8::try_from(pid.value() & 0xFF).unwrap_or(0);
        pkt[3] = 0x20;
        pkt[4] = 183;
        pkt[5] = if discontinuity { 0x90 } else { 0x10 };
        let pcr = Pcr::from_27mhz(ticks % PCR_WRAP_27MHZ).expect("a valid PCR");
        pkt[6..12].copy_from_slice(&pcr.to_field_bytes());
        pkt
    }

    fn timeline(pid: Pid) -> Timeline {
        let mut t = Timeline::default();
        t.set_master(pid, Duration::from_micros(LIMIT / 27));
        t
    }

    const MASTER: Pid = Pid::from_const(0x100);

    #[test]
    fn the_first_pcr_anchors_and_later_ones_advance_by_their_distance() {
        let mut t = timeline(MASTER);
        assert_eq!(
            t.master_pcr(
                &pcr_packet(MASTER, 1000, false),
                MASTER,
                0,
                500,
                &mut |_, _| {}
            ),
            Step::Anchored { ideal: 500 }
        );
        assert_eq!(
            t.master_pcr(
                &pcr_packet(MASTER, 1000 + 270_000, false),
                MASTER,
                10,
                9_999,
                &mut |_, _| {}
            ),
            Step::Advanced {
                ideal: 500 + 270_000,
                prev_idx: 0,
                prev_ideal: 500
            }
        );
        assert_eq!(interpolate(5, 0, 500, 10, 270_500), 135_500);
    }

    #[test]
    fn a_flagged_discontinuity_reanchors_and_waiting_packets_leave_at_the_old_time() {
        let mut t = timeline(MASTER);
        t.master_pcr(
            &pcr_packet(MASTER, 1000, false),
            MASTER,
            0,
            0,
            &mut |_, _| {},
        );
        t.master_pcr(
            &pcr_packet(MASTER, 1000 + 270_000, false),
            MASTER,
            5,
            0,
            &mut |_, _| {},
        );
        let before = t.last_ideal();
        assert_eq!(
            t.master_pcr(
                &pcr_packet(MASTER, 50_000_000, true),
                MASTER,
                9,
                0,
                &mut |_, _| {}
            ),
            Step::Reanchored {
                ideal: before,
                old_ideal: before
            }
        );
    }

    #[test]
    fn an_unflagged_jump_waits_for_confirmation_and_a_flagged_one_reanchors() {
        let fresh = || {
            let mut t = timeline(MASTER);
            t.master_pcr(&pcr_packet(MASTER, 0, false), MASTER, 0, 0, &mut |_, _| {});
            t.master_pcr(
                &pcr_packet(MASTER, 100_000, false),
                MASTER,
                1,
                0,
                &mut |_, _| {},
            );
            t
        };
        let mut t = fresh();
        assert_eq!(
            t.master_pcr(
                &pcr_packet(MASTER, 100_000 + LIMIT + 1, false),
                MASTER,
                2,
                0,
                &mut |_, _| {}
            ),
            Step::Ignored
        );
        assert!(matches!(
            t.master_pcr(
                &pcr_packet(MASTER, 100_000 + LIMIT + 2_000, false),
                MASTER,
                3,
                0,
                &mut |_, _| {}
            ),
            Step::Reanchored {
                old_ideal: 100_000,
                ..
            }
        ));
        let mut t = fresh();
        assert_eq!(
            t.master_pcr(
                &pcr_packet(MASTER, 100_000 + LIMIT + 1, false),
                MASTER,
                2,
                0,
                &mut |_, _| {}
            ),
            Step::Ignored
        );
        assert!(matches!(
            t.master_pcr(
                &pcr_packet(MASTER, 200_000, false),
                MASTER,
                3,
                0,
                &mut |_, _| {}
            ),
            Step::Advanced { .. }
        ));
        let mut t = fresh();
        assert!(matches!(
            t.master_pcr(
                &pcr_packet(MASTER, 50_000_000, true),
                MASTER,
                2,
                0,
                &mut |_, _| {}
            ),
            Step::Reanchored {
                old_ideal: 100_000,
                ..
            }
        ));
    }

    #[test]
    fn a_pcr_wrap_is_a_small_forward_step() {
        let mut t = timeline(MASTER);
        t.master_pcr(
            &pcr_packet(MASTER, PCR_WRAP_27MHZ - 100, false),
            MASTER,
            0,
            0,
            &mut |_, _| {},
        );
        let mut stamped = 0;
        assert_eq!(
            t.master_pcr(
                &pcr_packet(MASTER, 200, false),
                MASTER,
                1,
                0,
                &mut |at, _| { stamped = at }
            ),
            Step::Advanced {
                ideal: 300,
                prev_idx: 0,
                prev_ideal: 0
            }
        );
        assert_eq!(stamped, 300);
    }
}
