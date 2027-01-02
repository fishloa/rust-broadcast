use alloc::collections::BTreeMap;
use alloc::vec::Vec;

use broadcast_core::ids::TrackId;

use crate::ir::{CodecConfig, Sample, SampleTiming, TrackSpec};

pub(crate) const SATURATED_SAMPLE_DURATION: u32 = !0;

/// The span from one sample's timestamp to the next, or `None` past the
/// sample-duration field's range.
pub(crate) fn one_behind_span(previous: i128, next: i128) -> Option<u32> {
    u32::try_from(next.saturating_sub(previous).max(0)).ok()
}

#[derive(Debug, Default)]
struct TrackState {
    data: bool,
    pid: Option<u16>,
    held: Option<Sample>,
    last_ts: Option<i64>,
    last_gap: u32,
}

/// Holds a timed data sample with no stated length until the next sample of
/// its track (or a discontinuity, or the end) gives its length; every other
/// sample passes through at once and untouched.
#[derive(Debug, Default)]
pub(crate) struct OneBehind {
    tracks: BTreeMap<TrackId, TrackState>,
    held_order: Vec<TrackId>,
    active: bool,
}

impl OneBehind {
    pub(crate) fn new() -> Self {
        Self {
            active: true,
            ..Self::default()
        }
    }

    pub(crate) fn disabled() -> Self {
        Self::default()
    }

    pub(crate) fn from_specs(specs: &[TrackSpec]) -> Self {
        let mut this = Self::new();
        for spec in specs {
            this.track(spec);
        }
        this
    }

    pub(crate) fn track(&mut self, spec: &TrackSpec) {
        if !self.active {
            return;
        }
        if !matches!(spec.config, CodecConfig::Data { .. }) {
            self.tracks.remove(&spec.track_id);
            return;
        }
        let state = self.tracks.entry(spec.track_id).or_default();
        state.data = true;
        state.pid = spec.source_pid.map(|pid| pid.value());
    }

    pub(crate) fn push(&mut self, track: TrackId, sample: Sample) -> [Option<Sample>; 2] {
        let Some(state) = self.active.then(|| self.tracks.get_mut(&track)).flatten() else {
            return [Some(sample), None];
        };
        let mut ready: [Option<Sample>; 2] = [None, None];
        let here = sample_timestamp(&sample);
        if let Some(mut previous) = state.held.take() {
            let duration = match (sample_timestamp(&previous), here) {
                (Some(previous), Some(next)) => {
                    one_behind_span(i128::from(previous), i128::from(next))
                        .unwrap_or(SATURATED_SAMPLE_DURATION)
                }
                _ => state.last_gap,
            };
            set_duration(&mut previous, duration);
            ready[0] = Some(previous);
        }
        if state.data
            && let Some(here) = here
        {
            if let Some(previous) = state.last_ts {
                state.last_gap = one_behind_span(i128::from(previous), i128::from(here))
                    .unwrap_or(SATURATED_SAMPLE_DURATION);
            }
            state.last_ts = Some(here);
        }
        let held = state.data
            && here.is_some()
            && sample.timing.and_then(|timing| timing.duration()).is_none();
        if held {
            if !self.held_order.contains(&track) {
                self.held_order.push(track);
            }
            state.held = Some(sample);
        } else {
            self.held_order.retain(|&id| id != track);
            if ready[0].is_some() {
                ready[1] = Some(sample);
            } else {
                ready[0] = Some(sample);
            }
        }
        ready
    }

    pub(crate) fn discontinuity(&mut self, track: Option<TrackId>) -> Vec<(TrackId, Sample)> {
        let mut out = Vec::new();
        if !self.active {
            return out;
        }
        let ids = core::mem::take(&mut self.held_order);
        for id in ids {
            if track.is_some_and(|named| named != id) {
                self.held_order.push(id);
                continue;
            }
            let Some(state) = self.tracks.get_mut(&id) else {
                continue;
            };
            if let Some(mut held) = state.held.take() {
                set_duration(&mut held, state.last_gap);
                out.push((id, held));
            }
            state.last_ts = None;
            state.last_gap = 0;
        }
        if let Some(named) = track
            && let Some(state) = self.tracks.get_mut(&named)
        {
            state.last_ts = None;
            state.last_gap = 0;
        }
        out
    }

    pub(crate) fn finish(&mut self) -> Vec<(TrackId, Sample)> {
        let mut out = Vec::new();
        if !self.active {
            return out;
        }
        let mut ids = core::mem::take(&mut self.held_order);
        ids.sort_by_key(|id| self.tracks.get(id).and_then(|state| state.pid));
        for id in ids {
            let Some(state) = self.tracks.get_mut(&id) else {
                continue;
            };
            if let Some(mut held) = state.held.take() {
                set_duration(&mut held, state.last_gap);
                out.push((id, held));
            }
            state.last_ts = None;
            state.last_gap = 0;
        }
        out
    }
}

fn sample_timestamp(sample: &Sample) -> Option<i64> {
    sample
        .timing
        .and_then(|timing| timing.pts().or_else(|| timing.dts()))
}

fn set_duration(sample: &mut Sample, duration: u32) {
    let Some(timing) = sample.timing else {
        return;
    };
    let dts = timing.dts().unwrap_or_default();
    let pts = timing.pts().unwrap_or_default();
    sample.timing = Some(SampleTiming::timed_with_duration(dts, pts, duration));
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ir::{DataCarriage, DataIdentity};
    use broadcast_core::timescale::Timescale;

    fn data_spec(id: u32) -> TrackSpec {
        TrackSpec::new(
            TrackId::new(id),
            Timescale::try_new(90_000).expect("timescale"),
            CodecConfig::Data {
                identity: DataIdentity::Ts {
                    stream_type: 0x06,
                    descriptors: Vec::new(),
                    carriage: DataCarriage::Pes,
                },
            },
        )
    }

    fn video_spec(id: u32) -> TrackSpec {
        let base = crate::units::avc_track_spec(90_000);
        TrackSpec::new(TrackId::new(id), base.timescale, base.config)
    }

    fn timed(byte: u8, ts: i64, duration: Option<u32>) -> Sample {
        Sample::timed(
            alloc::vec![byte],
            ts,
            ts,
            duration.and_then(core::num::NonZeroU32::new),
        )
    }

    fn untimed(byte: u8) -> Sample {
        Sample::new(alloc::vec![byte], None, None, None, false).expect("sample")
    }

    fn durations(samples: &[Sample]) -> Vec<Option<u32>> {
        samples
            .iter()
            .map(|sample| sample.timing.and_then(|timing| timing.duration()))
            .collect()
    }

    #[test]
    fn three_data_samples_are_held_one_behind_and_flushed_at_end() {
        let track = TrackId::new(1);
        let mut behind = OneBehind::from_specs(&[data_spec(1)]);
        assert_eq!(
            behind
                .push(track, timed(1, 1_000, None))
                .into_iter()
                .flatten()
                .count(),
            0
        );
        let second: Vec<Sample> = behind
            .push(track, timed(2, 1_300, None))
            .into_iter()
            .flatten()
            .collect();
        assert_eq!(durations(&second), [Some(300)]);
        assert_eq!(&second[0].data[..], &[1]);
        let third: Vec<Sample> = behind
            .push(track, timed(3, 1_600, None))
            .into_iter()
            .flatten()
            .collect();
        assert_eq!(durations(&third), [Some(300)]);
        assert_eq!(&third[0].data[..], &[2]);
        let end: Vec<(TrackId, Sample)> = behind.finish();
        assert_eq!(end.len(), 1);
        assert_eq!(end[0].0, track);
        assert_eq!(durations(&[end[0].1.clone()]), [Some(300)]);
        assert_eq!(&end[0].1.data[..], &[3]);
    }

    #[test]
    fn a_video_sample_passes_at_once_untouched() {
        let data = TrackId::new(1);
        let video = TrackId::new(2);
        let mut behind = OneBehind::from_specs(&[data_spec(1), video_spec(2)]);
        assert_eq!(
            behind
                .push(data, timed(1, 1_000, None))
                .into_iter()
                .flatten()
                .count(),
            0
        );
        let ready: Vec<Sample> = behind
            .push(video, timed(9, 2_000, None))
            .into_iter()
            .flatten()
            .collect();
        assert_eq!(ready.len(), 1);
        assert_eq!(&ready[0].data[..], &[9]);
        assert_eq!(durations(&ready), [None]);
        let released: Vec<Sample> = behind
            .push(data, timed(2, 1_300, None))
            .into_iter()
            .flatten()
            .collect();
        assert_eq!(durations(&released), [Some(300)]);
        assert_eq!(&released[0].data[..], &[1]);
    }

    #[test]
    fn an_untimed_sample_passes_and_flushes_with_the_previous_gap() {
        let track = TrackId::new(1);
        let mut behind = OneBehind::from_specs(&[data_spec(1)]);
        behind.push(track, timed(1, 1_000, None));
        behind.push(track, timed(2, 1_500, None));
        let ready: Vec<Sample> = behind
            .push(track, untimed(3))
            .into_iter()
            .flatten()
            .collect();
        assert_eq!(ready.len(), 2);
        assert_eq!(&ready[0].data[..], &[2]);
        assert_eq!(durations(&ready), [Some(500), None]);
        assert_eq!(&ready[1].data[..], &[3]);
    }

    #[test]
    fn a_stated_length_passes_untouched_after_the_held_sample() {
        let track = TrackId::new(1);
        let mut behind = OneBehind::from_specs(&[data_spec(1)]);
        behind.push(track, timed(1, 1_000, None));
        let ready: Vec<Sample> = behind
            .push(track, timed(2, 1_400, Some(77)))
            .into_iter()
            .flatten()
            .collect();
        assert_eq!(durations(&ready), [Some(400), Some(77)]);
        assert_eq!(&ready[1].data[..], &[2]);
        behind.push(track, timed(3, 1_600, None));
        let end: Vec<(TrackId, Sample)> = behind.finish();
        assert_eq!(durations(&[end[0].1.clone()]), [Some(200)]);
    }

    #[test]
    fn a_discontinuity_hands_on_the_held_sample() {
        let track = TrackId::new(1);
        let mut behind = OneBehind::from_specs(&[data_spec(1)]);
        behind.push(track, timed(1, 1_000, None));
        behind.push(track, timed(2, 1_400, None));
        let flushed: Vec<(TrackId, Sample)> = behind.discontinuity(Some(track));
        assert_eq!(flushed.len(), 1);
        assert_eq!(durations(&[flushed[0].1.clone()]), [Some(400)]);
        assert_eq!(&flushed[0].1.data[..], &[2]);
        assert!(behind.finish().is_empty());
    }
}
