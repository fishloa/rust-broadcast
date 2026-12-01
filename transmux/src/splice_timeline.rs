//! The run-length timeline [`crate::splice::SpliceTrack`] keeps in place of one
//! record per sample.
//!
//! Consecutive samples that share a sync flag and a duration and whose decode
//! timestamps follow on from each other (or are all absent) form one run, so a
//! track of a million constant-rate frames is a handful of runs. A video track
//! with composition reordering breaks a run only at a sync sample, because the
//! planner reads a video presentation time only at a sync sample (the cut
//! snaps to one); every other track also breaks a run where the composition
//! offset changes, so a presentation time is always exact there. A sample whose
//! presentation time the timeline cannot state exactly reports `None`.

use alloc::vec::Vec;
use core::num::NonZeroU32;

use crate::splice::SpliceSample;

#[derive(Debug, Clone)]
struct Run {
    first_index: usize,
    count: usize,
    first_dts: Option<i64>,
    first_pts: Option<i64>,
    duration: Option<NonZeroU32>,
    is_sync: bool,
    pts_uniform: bool,
    duration_before: u64,
}

impl Run {
    fn step(&self) -> i128 {
        i128::from(self.duration.map_or(0, NonZeroU32::get))
    }

    fn dts_at(&self, k: usize) -> Option<i64> {
        let first = self.first_dts?;
        let offset = self.step().checked_mul(i128::try_from(k).ok()?)?;
        i64::try_from(i128::from(first).checked_add(offset)?).ok()
    }

    fn pts_at(&self, k: usize) -> Option<i64> {
        if k == 0 {
            return self.first_pts;
        }
        if !self.pts_uniform {
            return None;
        }
        let first = self.first_pts?;
        let offset = self.step().checked_mul(i128::try_from(k).ok()?)?;
        i64::try_from(i128::from(first).checked_add(offset)?).ok()
    }

    fn sample_at(&self, k: usize) -> SpliceSample {
        SpliceSample {
            dts: self.dts_at(k),
            pts: self.pts_at(k),
            duration: self.duration,
            is_sync: self.is_sync,
        }
    }
}

fn clamp_non_negative(value: i128) -> u64 {
    u64::try_from(value.max(0)).unwrap_or(u64::MAX)
}

#[derive(Debug, Clone)]
pub(crate) struct SampleTimeline {
    runs: Vec<Run>,
    count: usize,
    duration_sum: u64,
    any_dts: bool,
    exact_pts: bool,
}

impl SampleTimeline {
    pub(crate) fn new(exact_pts: bool) -> Self {
        Self {
            runs: Vec::new(),
            count: 0,
            duration_sum: 0,
            any_dts: false,
            exact_pts,
        }
    }

    pub(crate) fn len(&self) -> usize {
        self.count
    }

    pub(crate) fn run_count(&self) -> usize {
        self.runs.len()
    }

    pub(crate) fn duration_sum(&self) -> u64 {
        self.duration_sum
    }

    pub(crate) fn any_dts(&self) -> bool {
        self.any_dts
    }

    pub(crate) fn push(&mut self, sample: SpliceSample) {
        self.any_dts |= sample.dts.is_some();
        let offset = |dts: Option<i64>, pts: Option<i64>| match (dts, pts) {
            (Some(dts), Some(pts)) => Some(i128::from(pts) - i128::from(dts)),
            _ => None,
        };
        let extends = self.runs.last_mut().is_some_and(|run| {
            if run.is_sync != sample.is_sync || run.duration != sample.duration {
                return false;
            }
            let continues = match (run.first_dts, sample.dts) {
                (Some(_), Some(dts)) => run.dts_at(run.count) == Some(dts),
                (None, None) => true,
                _ => false,
            };
            if !continues {
                return false;
            }
            let same_offset =
                offset(run.first_dts, run.first_pts) == offset(sample.dts, sample.pts);
            if !same_offset {
                if self.exact_pts {
                    return false;
                }
                run.pts_uniform = false;
            }
            run.count += 1;
            true
        });
        if !extends {
            self.runs.push(Run {
                first_index: self.count,
                count: 1,
                first_dts: sample.dts,
                first_pts: sample.pts,
                duration: sample.duration,
                is_sync: sample.is_sync,
                pts_uniform: true,
                duration_before: self.duration_sum,
            });
        }
        self.count += 1;
        self.duration_sum = self
            .duration_sum
            .saturating_add(u64::from(sample.duration.map_or(0, NonZeroU32::get)));
    }

    fn run_of(&self, index: usize) -> Option<(&Run, usize)> {
        let at = self
            .runs
            .partition_point(|run| run.first_index <= index)
            .checked_sub(1)?;
        let run = self.runs.get(at)?;
        let k = index - run.first_index;
        (k < run.count).then_some((run, k))
    }

    pub(crate) fn get(&self, index: usize) -> Option<SpliceSample> {
        let (run, k) = self.run_of(index)?;
        Some(run.sample_at(k))
    }

    pub(crate) fn first(&self) -> Option<SpliceSample> {
        self.get(0)
    }

    pub(crate) fn last(&self) -> Option<SpliceSample> {
        self.get(self.count.checked_sub(1)?)
    }

    pub(crate) fn iter(&self) -> impl Iterator<Item = SpliceSample> + '_ {
        self.runs
            .iter()
            .flat_map(|run| (0..run.count).map(move |k| run.sample_at(k)))
    }

    pub(crate) fn duration_before(&self, index: usize) -> u64 {
        match self.run_of(index) {
            Some((run, k)) => run
                .duration_before
                .saturating_add(u64::from(run.duration.map_or(0, NonZeroU32::get)) * k as u64),
            None => self.duration_sum,
        }
    }

    pub(crate) fn index_at_absolute_dts(&self, start: u64, cut_ticks: u64) -> usize {
        let cut = i128::from(cut_ticks);
        for run in &self.runs {
            let base = match run.first_dts {
                Some(dts) => i128::from(dts),
                None => i128::from(start) + i128::from(run.duration_before),
            };
            let step = run.step();
            let k = if base >= cut {
                Some(0)
            } else if step == 0 {
                None
            } else {
                usize::try_from((cut - base + step - 1) / step)
                    .ok()
                    .filter(|k| *k < run.count)
            };
            if let Some(k) = k {
                return run.first_index + k;
            }
        }
        self.count
    }

    pub(crate) fn snap_to_preceding_sync(&self, start: u64, at_ticks: u64) -> Option<(u64, usize)> {
        if self.count == 0 {
            return None;
        }
        let at = i128::from(at_ticks);
        let mut fallback = i128::from(start);
        let mut best = (start, 0);
        for run in &self.runs {
            let step = run.step();
            let base = run.first_dts.map_or(fallback, i128::from);
            let within = if base > at {
                0
            } else if step == 0 {
                run.count
            } else {
                usize::try_from((at - base) / step + 1)
                    .unwrap_or(run.count)
                    .min(run.count)
            };
            let dts_of = |k: usize| {
                let raw = base + step * k as i128;
                match run.first_dts {
                    Some(_) => clamp_non_negative(raw),
                    None => u64::try_from(raw).unwrap_or(u64::MAX),
                }
            };
            if run.is_sync && within > 0 {
                best = (dts_of(within - 1), run.first_index + within - 1);
            }
            if within < run.count {
                break;
            }
            fallback = i128::from(dts_of(run.count - 1)) + step;
        }
        Some(best)
    }

    pub(crate) fn index_at_duration(&self, offset_ticks: u64) -> usize {
        let cut = i128::from(offset_ticks);
        for run in &self.runs {
            let base = i128::from(run.duration_before);
            let step = run.step();
            let k = if base >= cut {
                Some(0)
            } else if step == 0 {
                None
            } else {
                usize::try_from((cut - base + step - 1) / step)
                    .ok()
                    .filter(|k| *k < run.count)
            };
            if let Some(k) = k {
                return run.first_index + k;
            }
        }
        self.count
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lcg(state: &mut u64) -> u64 {
        *state = state
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        *state >> 33
    }

    fn random_samples(seed: u64, len: usize, with_reorder: bool) -> Vec<SpliceSample> {
        let mut state = seed;
        let mut dts: i64 = (lcg(&mut state) % 5000) as i64 - 100;
        let mut out = Vec::new();
        let mut timed = !lcg(&mut state).is_multiple_of(4);
        let mut duration = 1 + (lcg(&mut state) % 3) as u32;
        let mut sync = true;
        for _ in 0..len {
            match lcg(&mut state) % 40 {
                0 => timed = !timed,
                1 => duration = (lcg(&mut state) % 4) as u32,
                2 => dts += (lcg(&mut state) % 50) as i64 - 25,
                3 | 4 => sync = !sync,
                _ => {}
            }
            let offset = if with_reorder {
                (lcg(&mut state) % 3) as i64
            } else {
                0
            };
            out.push(SpliceSample {
                dts: timed.then_some(dts),
                pts: timed.then_some(dts + offset),
                duration: NonZeroU32::new(duration),
                is_sync: sync,
            });
            dts += i64::from(duration);
        }
        out
    }

    fn naive_snap(samples: &[SpliceSample], start: u64, at: u64) -> Option<(u64, usize)> {
        if samples.is_empty() {
            return None;
        }
        let mut fallback = start;
        let mut best = (start, 0);
        for (i, s) in samples.iter().enumerate() {
            let dts = s
                .dts
                .map(|d| u64::try_from(d).unwrap_or(0))
                .unwrap_or(fallback);
            if dts > at {
                break;
            }
            if s.is_sync {
                best = (dts, i);
            }
            fallback = dts.saturating_add(u64::from(s.duration.map_or(0, NonZeroU32::get)));
        }
        Some(best)
    }

    fn naive_index_at(samples: &[SpliceSample], start: u64, cut: u64) -> usize {
        let mut acc = start;
        for (i, s) in samples.iter().enumerate() {
            let absolute = match s.dts {
                Some(dts) => i128::from(dts),
                None => i128::from(acc),
            };
            if absolute >= i128::from(cut) {
                return i;
            }
            acc = acc.saturating_add(u64::from(s.duration.map_or(0, NonZeroU32::get)));
        }
        samples.len()
    }

    fn build(samples: &[SpliceSample], exact_pts: bool) -> SampleTimeline {
        let mut timeline = SampleTimeline::new(exact_pts);
        for s in samples {
            timeline.push(*s);
        }
        timeline
    }

    #[test]
    fn every_query_matches_the_per_sample_reference() {
        for seed in 0..300u64 {
            for with_reorder in [false, true] {
                let samples = random_samples(seed, 1 + (seed as usize % 90), with_reorder);
                let timeline = build(&samples, true);
                let start = seed % 700;
                assert_eq!(timeline.len(), samples.len());
                assert_eq!(timeline.iter().collect::<Vec<_>>(), samples, "seed {seed}");
                for (i, s) in samples.iter().enumerate() {
                    assert_eq!(timeline.get(i), Some(*s), "seed {seed} index {i}");
                }
                assert_eq!(timeline.get(samples.len()), None);
                let mut prefix = 0u64;
                for (i, s) in samples.iter().enumerate() {
                    assert_eq!(timeline.duration_before(i), prefix, "seed {seed} {i}");
                    prefix += u64::from(s.duration.map_or(0, NonZeroU32::get));
                }
                assert_eq!(timeline.duration_before(samples.len()), prefix);
                assert_eq!(timeline.duration_sum(), prefix);
                for probe in (0..6000u64).step_by(37) {
                    assert_eq!(
                        timeline.index_at_absolute_dts(start, probe),
                        naive_index_at(&samples, start, probe),
                        "seed {seed} cut {probe}"
                    );
                    assert_eq!(
                        timeline.snap_to_preceding_sync(start, probe),
                        naive_snap(&samples, start, probe),
                        "seed {seed} at {probe}"
                    );
                }
            }
        }
    }

    #[test]
    fn a_video_timeline_keeps_exact_times_at_run_starts_and_never_invents_the_rest() {
        for seed in 0..200u64 {
            let samples = random_samples(seed, 60, true);
            let timeline = build(&samples, false);
            for (i, s) in samples.iter().enumerate() {
                let got = timeline.get(i).expect("in range");
                assert_eq!(
                    (got.dts, got.duration, got.is_sync),
                    (s.dts, s.duration, s.is_sync)
                );
                assert!(got.pts == s.pts || got.pts.is_none(), "seed {seed} {i}");
            }
            for probe in (0..6000u64).step_by(41) {
                assert_eq!(
                    timeline.snap_to_preceding_sync(0, probe),
                    naive_snap(&samples, 0, probe)
                );
            }
        }
    }

    #[test]
    fn a_constant_rate_track_is_one_run_whatever_its_length() {
        let mut timeline = SampleTimeline::new(true);
        for i in 0..1_000_000i64 {
            timeline.push(SpliceSample {
                dts: Some(i * 1024),
                pts: Some(i * 1024),
                duration: NonZeroU32::new(1024),
                is_sync: true,
            });
        }
        assert_eq!(timeline.len(), 1_000_000);
        assert_eq!(timeline.run_count(), 1);
        assert_eq!(timeline.duration_sum(), 1_000_000 * 1024);
    }
}
