//! Brings a track that lost media back in step with the others.
//!
//! A segmenter places a sample where the last one of its track ended. When one track lost media,
//! that puts everything after the gap too early against the other tracks, for good. [`TrackGaps`]
//! reads the source's own decode times and says when a track must leave time out.
//!
//! One time stamp proves nothing: it may be wrong, and a step may be the whole source's, which takes
//! no time. So a step forward counts only once the track and another one have gone on beside each
//! other for [`SURE_US`], neither with a step meanwhile. By then a step of the whole source has left
//! the two together, and what is between them is what one lost and the other did not. A track whose
//! times are wrong from one sample on also comes ahead of the other by as much, and is left alone.
//! Until a gap is certain, and whenever it never is, the media stays where the segmenter puts it.

use std::collections::BTreeMap;

use broadcast_core::ids::TrackId;
use broadcast_core::timescale::{Rounding, Timescale, rescale, rescale_i64};
use transmux::pipeline::{Sample, TrackSpec};

/// A larger distance between where a sample ends and the next one starts is a step; a smaller one is
/// jitter or the rounding of a container's times.
const STEP_US: i128 = 100_000;
/// Tracks closer than this are left as they are: time stamps that jitter reach as far.
const APART_US: i128 = 400_000;
/// How long a track goes on after a gap, and another one beyond it, before it is taken for one.
const SURE_US: i128 = 2_000_000;

/// Time that a track leaves out before its next sample.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Gap {
    pub(super) ticks: i64,
    /// How much further behind the source the track is then served than when the media clock was last
    /// taken from the track ([`TrackGaps::anchored`]).
    pub(super) past_anchor: i64,
}

struct Track {
    timescale: Timescale,
    is_video: bool,
    /// Where the last sample ends on the source's timeline; `None` before the first.
    end: Option<i64>,
    /// Whether the last sample states a duration.
    measured: bool,
    /// Where the media since the last step starts; zero before one.
    since: i64,
    /// How far the track is served behind the source (below zero: ahead of it).
    level: i64,
    /// `level` when the media clock was last taken from the track.
    anchored: i64,
    /// How much further behind than `level` says it is: a segmenter puts the
    /// first samples of its tracks together, wherever the source has them.
    off_us: i128,
    /// The furthest that its media came ahead of another track's while they were in step.
    ahead_us: i128,
    /// Whether the last step is still to be judged.
    unsure: bool,
    /// What the steps still to be judged come to: no more than that is left out,
    /// whatever else is between the tracks.
    lost: i64,
    /// Whether the track has come ahead of the other one by its last step, which
    /// is a wrong time then.
    wrong: bool,
    /// Ticks to leave out before the next sample that can follow a gap.
    owes: i64,
}

impl Track {
    fn new(timescale: Timescale, is_video: bool) -> Self {
        Self {
            timescale,
            is_video,
            end: None,
            measured: false,
            since: 0,
            level: 0,
            anchored: 0,
            off_us: 0,
            ahead_us: i128::MIN,
            unsure: false,
            lost: 0,
            wrong: false,
            owes: 0,
        }
    }

    fn us(&self, ticks: i64) -> i128 {
        rescale(
            i128::from(ticks),
            self.timescale,
            Timescale::MICROS,
            Rounding::Nearest,
        )
    }

    fn ticks(&self, us: i128) -> i64 {
        let us = i64::try_from(us).unwrap_or(0);
        rescale_i64(us, Timescale::MICROS, self.timescale, Rounding::Nearest)
    }

    fn end_us(&self) -> i128 {
        self.us(self.end.unwrap_or(0))
    }

    /// Where the track is served, its debt paid.
    fn level_us(&self) -> i128 {
        self.us(self.level.saturating_add(self.owes))
    }

    /// Whether the two tracks have media beside each other without a step for [`SURE_US`].
    fn goes_on_beside(&self, other: &Self) -> bool {
        let from_us = self.us(self.since).max(other.us(other.since));
        self.end_us().min(other.end_us()) >= from_us + SURE_US
    }
}

#[derive(Default)]
pub(super) struct TrackGaps {
    tracks: BTreeMap<TrackId, Track>,
    /// When the first sample decodes, in microseconds.
    starts: Option<i128>,
}

impl TrackGaps {
    /// Learn the audio and video tracks. When they are not the ones known, all start anew: where
    /// a track goes on that was replaced or joins is not this rule's to say.
    pub(super) fn on_tracks(&mut self, specs: &[TrackSpec]) {
        let media = specs
            .iter()
            .filter(|s| s.config.is_video() || s.config.audio_sample_rate().is_some());
        let tracks: BTreeMap<_, _> = media
            .map(|s| (s.track_id, Track::new(s.timescale, s.config.is_video())))
            .collect();
        let same = |((a, x), (b, y)): ((&TrackId, &Track), (&TrackId, &Track))| {
            a == b && x.timescale == y.timescale
        };
        if tracks.len() != self.tracks.len() || !tracks.iter().zip(&self.tracks).all(same) {
            self.tracks = tracks;
        }
    }

    /// Every track starts anew with its next sample, in a segmenter that has none yet.
    pub(super) fn restart(&mut self) {
        for track in self.tracks.values_mut() {
            *track = Track::new(track.timescale, track.is_video);
        }
    }

    /// The media clock is taken anew from the last sample of `id`.
    pub(super) fn anchored(&mut self, id: TrackId) {
        if let Some(track) = self.tracks.get_mut(&id) {
            track.anchored = track.level;
        }
    }

    /// The time that `id` has to leave out before `sample`.
    pub(super) fn before(&mut self, id: TrackId, sample: &Sample) -> Option<Gap> {
        let beside = self.beside(id).map(Track::level_us);
        let track = self.tracks.get_mut(&id)?;
        let at = sample.timing.and_then(|t| t.dts())?;
        let lasts = sample.timing.and_then(|t| t.duration()).unwrap_or(0);
        match track.end {
            // No segmenter takes a picture before the first key frame.
            None if track.is_video && !sample.flags.is_sync => return None,
            None => {
                track.level = beside.map_or(0, |level| track.ticks(level));
                track.anchored = track.level;
                let starts = self.starts.get_or_insert(track.us(at));
                track.off_us = *starts - track.us(at) - track.us(track.level);
            }
            Some(end) if track.measured => {
                let step = at.saturating_sub(end);
                track.level = track.level.saturating_sub(step);
                if track.us(step).abs() > STEP_US {
                    track.unsure = true;
                    track.since = at;
                    let before = if track.wrong { 0 } else { track.lost };
                    track.lost = before.saturating_add(step);
                    track.wrong = false;
                    if step < 0 {
                        track.owes = 0;
                    }
                }
            }
            Some(_) => {}
        }
        track.measured = lasts > 0;
        track.end = Some(at.saturating_add(i64::from(lasts)));
        let mut gap = None;
        if track.owes > 0 && (!track.is_video || sample.flags.is_sync) {
            let ticks = std::mem::take(&mut track.owes);
            track.level = track.level.saturating_add(ticks);
            gap = Some(Gap {
                ticks,
                past_anchor: track.level.saturating_sub(track.anchored),
            });
            track.anchored = track.level;
        }
        self.measure_ahead(id);
        self.settle(id);
        gap
    }

    /// How far the others are ahead when `came` has had a sample: while it has
    /// none they run ahead of it without a wrong time.
    fn measure_ahead(&mut self, came: TrackId) {
        let Some((level_us, end_us, is_video)) = self
            .tracks
            .get(&came)
            .map(|t| (t.level_us(), t.end_us(), t.is_video))
        else {
            return;
        };
        let has_video = self.tracks.values().any(|t| t.is_video && t.end.is_some());
        for (id, track) in &mut self.tracks {
            let compared = is_video || track.is_video || !has_video;
            if *id != came
                && compared
                && track.end.is_some()
                && (track.level_us() - level_us).abs() <= STEP_US
            {
                track.ahead_us = track.ahead_us.max(track.end_us() - end_us);
            }
        }
    }

    /// The track to compare `id` with: the video, or without one the first that has media.
    fn beside(&self, id: TrackId) -> Option<&Track> {
        self.others(id).min_by_key(|t| !t.is_video)
    }

    fn others(&self, id: TrackId) -> impl Iterator<Item = &Track> {
        let others = move |(other, t): &(&TrackId, &Track)| **other != id && t.end.is_some();
        self.tracks.iter().filter(others).map(|(_, t)| t)
    }

    /// Judge the steps after a sample of `came`. That a track is not ahead any more says nothing
    /// while it has no media, so a time that was wrong stays so until its own next sample.
    fn settle(&mut self, came: TrackId) {
        let unsure =
            |(id, t): (&TrackId, &Track)| (t.unsure && (!t.wrong || *id == came)).then_some(*id);
        let ids: Vec<TrackId> = self.tracks.iter().filter_map(unsure).collect();
        for id in ids {
            let Some(track) = self.tracks.get(&id) else {
                continue;
            };
            let over = if track.is_video {
                self.others(id).find(|t| track.goes_on_beside(t))
            } else {
                self.beside(id).filter(|t| track.goes_on_beside(t))
            };
            let Some(over) = over else {
                continue;
            };
            let apart_us = over.level_us() - track.level_us();
            let ahead_us = track.end_us() - over.end_us();
            let further_us = ahead_us.saturating_sub(track.ahead_us);
            let wrong = further_us > apart_us.saturating_sub(further_us);
            let owes_us = apart_us.min(track.us(track.lost));
            let now_us = apart_us + over.off_us - track.off_us;
            let better = (now_us - owes_us).abs() < now_us.abs();
            let Some(track) = self.tracks.get_mut(&id) else {
                continue;
            };
            track.wrong = wrong;
            if wrong {
                continue;
            }
            track.unsure = false;
            track.lost = track.ticks(owes_us).max(0);
            if owes_us > APART_US && better {
                track.owes = track.owes.saturating_add(track.lost);
                track.lost = 0;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ingress::ProgramId;
    use crate::segmenter::program::ProgramSegmenter;
    use crate::segmenter::program::tests::segmenter_tests::{
        NO_SIBLINGS, aac_track_spec, data_track_spec, fmp4_config, segmenter_for, track_spec,
        video_trunk,
    };
    use crate::trunk::Trunk;
    use std::sync::Arc;

    const VIDEO: u32 = 1;
    const AUDIO: u32 = 2;

    fn specs() -> [TrackSpec; 2] {
        [
            track_spec(TrackId::new(VIDEO)),
            aac_track_spec(TrackId::new(AUDIO)),
        ]
    }

    struct Rig {
        gaps: TrackGaps,
        specs: [TrackSpec; 2],
    }

    impl Rig {
        fn new() -> Self {
            let mut rig = Self {
                gaps: TrackGaps::default(),
                specs: specs(),
            };
            rig.gaps.on_tracks(&rig.specs);
            rig
        }

        /// Both tracks have played ten seconds.
        fn playing() -> Self {
            let mut rig = Self::new();
            rig.both(0..100);
            rig
        }

        /// A sample of a tenth of a second at `at` tenths: the time left out before it, in
        /// milliseconds.
        fn at(&mut self, id: u32, at: f64, sync: bool) -> i64 {
            let scale = f64::from(self.track(id).timescale.get());
            let dts = (at * scale / 10.0) as i64;
            let lasts = Some((scale / 10.0) as u32);
            let sample = Sample::new(vec![0], Some(dts), Some(dts), lasts, sync);
            let gap = self
                .gaps
                .before(TrackId::new(id), &sample.expect("valid timing"));
            gap.map_or(0, |gap| (gap.ticks as f64 / scale * 1_000.0).round() as i64)
        }

        fn one(&mut self, id: u32, tenths: std::ops::Range<i32>) -> Vec<(i32, i64)> {
            let gaps = tenths.map(|at| (at, self.at(id, f64::from(at), true)));
            gaps.filter(|(_, gap)| *gap > 0).collect()
        }

        fn both(&mut self, tenths: std::ops::Range<i32>) {
            for at in tenths {
                for id in [VIDEO, AUDIO] {
                    assert_eq!(self.at(id, f64::from(at), true), 0, "track {id} at {at}");
                }
            }
        }

        fn track(&self, id: u32) -> &Track {
            &self.gaps.tracks[&TrackId::new(id)]
        }
    }

    #[test]
    fn a_gap_is_left_out_once_both_tracks_went_on_for_two_seconds() {
        for (lost, kept) in [(VIDEO, AUDIO), (AUDIO, VIDEO)] {
            let mut rig = Rig::playing();
            assert!(rig.one(kept, 100..200).is_empty());
            assert!(rig.one(lost, 200..225).is_empty(), "nothing tells yet");
            assert!(rig.one(kept, 200..219).is_empty());
            assert_eq!(rig.at(lost, 225.0, true), 0, "a tenth is missing");
            assert!(rig.one(kept, 219..221).is_empty());
            assert_eq!(rig.one(lost, 226..240), [(226, 10_000)]);
            assert_eq!(rig.track(lost).level, 0);
        }
    }

    #[test]
    fn the_track_itself_goes_on_for_two_seconds_first() {
        let mut rig = Rig::playing();
        rig.one(VIDEO, 100..300);
        assert_eq!(rig.one(AUDIO, 200..230), [(220, 10_000)]);
    }

    #[test]
    fn the_video_leaves_a_gap_out_at_a_key_frame() {
        let mut rig = Rig::playing();
        rig.one(AUDIO, 100..300);
        for at in 200..230 {
            assert_eq!(rig.at(VIDEO, f64::from(at), false), 0);
        }
        assert_eq!(rig.at(VIDEO, 230.0, true), 10_000);
    }

    #[test]
    fn a_step_of_both_tracks_takes_no_time_whichever_takes_it_first() {
        for by in [15, 45, 300, 36_000, -50] {
            for late in [-30, 0, 30] {
                let mut rig = Rig::playing();
                let mut arrivals: Vec<(i32, u32, i32)> = Vec::new();
                for at in 100..400 {
                    let stamp = if at < 200 { at } else { at + by };
                    arrivals.push((at, VIDEO, stamp));
                    arrivals.push((at + late, AUDIO, stamp));
                }
                arrivals.sort_unstable();
                for (_, id, at) in arrivals {
                    assert_eq!(rig.at(id, f64::from(at), true), 0, "{by} {late} {id} {at}");
                }
            }
        }
    }

    /// What one track lost more than the other is left out in that one.
    #[test]
    fn an_outage_of_both_tracks_of_different_length() {
        let mut rig = Rig::playing();
        rig.one(AUDIO, 130..300);
        assert_eq!(rig.one(VIDEO, 200..260), [(220, 7_000)]);
        assert!(rig.one(AUDIO, 300..400).is_empty());
    }

    #[test]
    fn a_sample_with_a_wrong_time_is_no_gap() {
        for by in [10.0, 80.0, 1_500.0, -20.0] {
            for id in [VIDEO, AUDIO] {
                let mut rig = Rig::playing();
                for at in 100..2_000 {
                    for track in [VIDEO, AUDIO] {
                        let wrong = track == id && at == 150;
                        let stamp = f64::from(at) + if wrong { by } else { 0.0 };
                        assert_eq!(rig.at(track, stamp, true), 0, "{by} track {id} at {at}");
                    }
                }
            }
        }
    }

    /// Its media never paused, so it is not late: the times are wrong from one sample on.
    #[test]
    fn a_track_whose_times_run_ahead_from_one_sample_on_is_left_alone() {
        for by in [10.0, 80.0, 1_500.0] {
            let mut rig = Rig::playing();
            for at in 100..2_000 {
                assert_eq!(rig.at(VIDEO, f64::from(at), true), 0);
                let stamp = f64::from(at) + if at >= 150 { by } else { 0.0 };
                assert_eq!(rig.at(AUDIO, stamp, true), 0, "{by} at {at}");
            }
        }
    }

    /// The audio's times are 3 s ahead from one sample on, and later it loses 5 s in two pieces: what
    /// is between the tracks is 8 s then, but only 5 s of it are lost.
    #[test]
    fn a_wrong_time_is_not_left_out_with_a_later_gap() {
        let mut rig = Rig::playing();
        let mut left = 0;
        for at in 100..600 {
            assert_eq!(rig.at(VIDEO, f64::from(at), true), 0);
            if !(300..330).contains(&at) && !(340..360).contains(&at) {
                let stamp = if at < 150 { at } else { at + 30 };
                left += rig.at(AUDIO, f64::from(stamp), true);
            }
        }
        assert_eq!(left, 5_000);
    }

    /// A gap is paid once: the video steps back and forth by itself afterwards.
    #[test]
    fn what_was_left_out_is_not_left_out_again() {
        let mut rig = Rig::playing();
        rig.one(AUDIO, 100..260);
        assert_eq!(rig.one(VIDEO, 200..260), [(220, 10_000)]);
        for at in 260..500 {
            assert_eq!(rig.at(AUDIO, f64::from(at - 80), true), 0);
            assert_eq!(rig.at(VIDEO, f64::from(at) + 1.5, true), 0, "{at}");
        }
    }

    #[test]
    fn jitter_leaves_nothing_out() {
        for jitter in [0.3, 1.9] {
            let mut rig = Rig::playing();
            for at in 100..3_000 {
                assert_eq!(rig.at(VIDEO, f64::from(at), true), 0);
                let by = [0.0, jitter, -jitter, jitter / 2.0][at as usize / 25 % 4];
                assert_eq!(
                    rig.at(AUDIO, f64::from(at) + by, true),
                    0,
                    "{jitter} at {at}"
                );
            }
        }
    }

    /// Small losses are left as they are until they add up.
    #[test]
    fn what_is_left_out_is_all_that_is_between_the_tracks() {
        let mut rig = Rig::playing();
        rig.one(VIDEO, 100..500);
        for at in 0..100 {
            assert_eq!(rig.at(AUDIO, 103.7 + f64::from(at), true), 0, "0.37 s");
        }
        assert_eq!(rig.one(AUDIO, 205..300), [(225, 500)]);
        assert!(rig.one(AUDIO, 300..400).is_empty());
    }

    /// Nothing says which of them is wrong when a track slips a little again and again.
    #[test]
    fn a_step_of_less_than_a_tenth_of_a_second_is_no_gap() {
        let mut rig = Rig::playing();
        rig.one(VIDEO, 100..500);
        for n in 0..300 {
            let slipped = 0.8 * f64::from(n / 30);
            assert_eq!(
                rig.at(AUDIO, 100.0 + f64::from(n) + slipped, true),
                0,
                "{n}"
            );
        }
    }

    /// A segmenter puts the first samples of its tracks together.
    #[test]
    fn where_a_track_is_really_served() {
        let mut rig = Rig::new();
        rig.one(AUDIO, 0..100);
        rig.one(AUDIO, 200..300);
        rig.one(VIDEO, 300..320);
        let place = |t: &Track| (t.level_us() + t.off_us) / 1_000;
        assert_eq!(place(rig.track(AUDIO)), -10_000);
        assert_eq!(rig.track(VIDEO).level_us(), -10_000_000);
        assert_eq!(place(rig.track(VIDEO)), -30_000);
    }

    /// The audio is served 2 s early from the start. Without half a second of video it is nearer
    /// its place, without 10 s it is not.
    #[test]
    fn a_gap_that_puts_a_track_nearer_its_place_is_not_left_out() {
        for (lost, left) in [(5, 0), (25, 0), (100, 10_000)] {
            let mut rig = Rig::new();
            rig.one(VIDEO, 0..20);
            rig.both(20..100);
            rig.one(AUDIO, 100..400);
            let gaps = rig.one(VIDEO, 100 + lost..400);
            assert_eq!(gaps.iter().map(|(_, ms)| ms).sum::<i64>(), left, "{lost}");
        }
    }

    #[test]
    fn a_step_back_is_not_left_out_later() {
        let mut rig = Rig::playing();
        rig.one(VIDEO, 100..200);
        for at in 150..170 {
            assert_eq!(rig.at(AUDIO, f64::from(at), true), 0);
        }
        assert!(rig.one(AUDIO, 100..200).is_empty());
    }

    #[test]
    fn a_track_alone_has_no_gap() {
        for from in [0, -1_000] {
            let mut rig = Rig::new();
            assert!(rig.one(VIDEO, from..from + 100).is_empty());
            assert!(rig.one(VIDEO, from + 200..from + 300).is_empty());
            assert!(rig.one(AUDIO, from + 300..from + 400).is_empty());
            assert!(rig.one(VIDEO, from + 300..from + 400).is_empty());
        }
    }

    #[test]
    fn a_gap_is_told_in_spite_of_small_jitter() {
        let mut rig = Rig::playing();
        rig.one(VIDEO, 100..300);
        let late = |at: i32| f64::from(at) + [0.0, 0.2, 0.0, -0.2][at as usize % 4];
        let gaps: Vec<i64> = (200..260).map(|at| rig.at(AUDIO, late(at), true)).collect();
        let left: i64 = gaps.iter().sum();
        assert!((9_970..=10_030).contains(&left), "{left}");
    }

    /// The other track has a wrong time just when the gap could be told.
    #[test]
    fn a_wrong_time_in_the_other_track_does_not_hide_a_gap() {
        let mut rig = Rig::playing();
        rig.one(AUDIO, 100..210);
        assert!(rig.one(VIDEO, 200..240).is_empty());
        assert_eq!(rig.at(AUDIO, 900.0, true), 0);
        assert!(rig.one(AUDIO, 211..300).is_empty());
        assert_eq!(rig.one(VIDEO, 240..300), [(240, 10_000)]);
    }

    #[test]
    fn a_gap_is_told_while_the_video_waits_for_a_key_frame() {
        let mut rig = Rig::playing();
        rig.one(AUDIO, 100..230);
        for at in 200..300 {
            assert_eq!(rig.at(VIDEO, f64::from(at), false), 0);
        }
        assert_eq!(rig.one(AUDIO, 260..300), [(280, 3_000)]);
        assert_eq!(rig.at(VIDEO, 300.0, true), 10_000);
    }

    /// The video's times were wrong for a while, and are right again before a key frame.
    #[test]
    fn a_debt_is_forgotten_when_the_times_go_back() {
        let mut rig = Rig::playing();
        rig.one(AUDIO, 100..230);
        for at in (200..230).chain(130..150) {
            assert_eq!(rig.at(VIDEO, f64::from(at), false), 0);
        }
        assert_eq!(rig.at(VIDEO, 150.0, true), 0);
    }

    #[test]
    fn a_second_gap_before_a_key_frame_is_added() {
        let mut rig = Rig::playing();
        rig.one(AUDIO, 100..400);
        for at in (200..230).chain(280..310) {
            assert_eq!(rig.at(VIDEO, f64::from(at), false), 0);
        }
        assert_eq!(rig.at(VIDEO, 310.0, true), 15_000);
    }

    #[test]
    fn a_track_that_slips_after_a_gap_is_left_as_it_is() {
        let mut rig = Rig::playing();
        rig.one(VIDEO, 100..500);
        assert_eq!(rig.one(AUDIO, 200..230), [(220, 10_000)]);
        for n in 0..20 {
            let at = 230.0 + f64::from(n) * 1.5;
            assert_eq!(rig.at(AUDIO, at, true), 0, "{at}");
        }
    }

    const THIRD: u32 = 3;

    /// `gone` loses 10 s: it has no media for 100..200 of its own while the other track plays on.
    /// It comes back at 200, at a key frame at 230 when it is the video. One stamp of the other
    /// track at 250 is 3 s late, and its stamps after it stay 3 s late.
    fn lost_and_then_a_wrong_time(gone: u32, kept: u32) -> Vec<(i32, u32, f64, bool)> {
        let mut arrived = Vec::new();
        for at in 0..400 {
            for id in [VIDEO, AUDIO, THIRD] {
                if id != kept && id != gone {
                    continue;
                }
                if id == gone && (100..200).contains(&at) {
                    continue;
                }
                let late = if id == kept && at >= 250 { 30.0 } else { 0.0 };
                let key = at == 0 || id == VIDEO && at == 230;
                arrived.push((at, id, f64::from(at) + late, key));
            }
        }
        arrived
    }

    /// Samples `arrived` through `rig`: every time left out, as `(track, at, ms)`.
    fn drive(rig: &mut Rig, arrived: Vec<(i32, u32, f64, bool)>) -> Vec<(u32, i32, i64)> {
        let mut gap = None;
        for (at, id, stamp, key) in arrived {
            let ms = rig.at(id, stamp, key);
            if ms > 0 {
                assert!(
                    gap.is_none(),
                    "one gap only: {gap:?} and {id} at {at}: {ms} ms"
                );
                gap = Some((id, at, ms));
            }
        }
        gap.into_iter().collect()
    }

    /// The video loses 10 s and comes back at a key frame; 5 s later one audio stamp is 3 s late
    /// and its stamps after it stay there. Only the video's 10 s are left out, at its key frame;
    /// the audio leaves out nothing, so it is served the 3 s ahead the source has it.
    #[test]
    fn a_wrong_time_after_the_other_track_was_away() {
        let mut rig = Rig::playing();
        let gaps = drive(&mut rig, lost_and_then_a_wrong_time(VIDEO, AUDIO));
        assert_eq!(gaps, [(VIDEO, 230, 10_000)]);
        assert_eq!(
            rig.track(VIDEO).level_us() - rig.track(AUDIO).level_us(),
            3_000_000
        );
    }

    /// The same with audio and video exchanged: the audio loses 10 s and right after it is back
    /// the video's stamps step 3 s late.
    #[test]
    fn a_wrong_time_of_the_video_after_the_audio_was_away() {
        let mut rig = Rig::playing();
        let gaps = drive(&mut rig, lost_and_then_a_wrong_time(AUDIO, VIDEO));
        assert_eq!(gaps, [(AUDIO, 220, 10_000)]);
        assert_eq!(
            rig.track(VIDEO).level_us() - rig.track(AUDIO).level_us(),
            -3_000_000
        );
    }

    /// The same with two audio tracks and no video at all.
    #[test]
    fn a_wrong_time_after_the_other_audio_track_was_away() {
        for (gone, kept) in [(AUDIO, THIRD), (THIRD, AUDIO)] {
            let mut rig = Rig::new();
            rig.gaps.on_tracks(&[
                aac_track_spec(TrackId::new(AUDIO)),
                aac_track_spec(TrackId::new(THIRD)),
            ]);
            let gaps = drive(&mut rig, lost_and_then_a_wrong_time(gone, kept));
            assert_eq!(gaps, [(gone, 220, 10_000)], "{gone}");
            assert_eq!(
                rig.track(gone).level_us() - rig.track(kept).level_us(),
                3_000_000
            );
        }
    }

    /// With the video there an audio track is measured against the video only, not against the
    /// other audio tracks: one of them coming 3 s ahead does not move the other's `ahead_us`.
    #[test]
    fn an_audio_track_is_not_measured_against_another_one() {
        let mut rig = Rig::playing();
        rig.gaps.on_tracks(&[
            track_spec(TrackId::new(VIDEO)),
            aac_track_spec(TrackId::new(AUDIO)),
            aac_track_spec(TrackId::new(THIRD)),
        ]);
        for at in 0..400 {
            let late = if at >= 220 { 30.0 } else { 0.0 };
            assert_eq!(rig.at(VIDEO, f64::from(at), true), 0, "{at}");
            assert_eq!(rig.at(AUDIO, f64::from(at), true), 0, "{at}");
            assert_eq!(rig.at(THIRD, f64::from(at) + late, true), 0, "{at}");
        }
        assert_eq!(rig.track(THIRD).ahead_us, -100_000);
        assert_eq!(rig.track(AUDIO).ahead_us, -100_000);
    }

    /// The tracks come in turns of five seconds, and the video loses one in the middle of its turn.
    #[test]
    fn a_track_delivered_ahead_is_not_wrong() {
        let mut rig = Rig::new();
        for from in [0, 50] {
            rig.one(VIDEO, from..from + 50);
            rig.one(AUDIO, from..from + 50);
        }
        assert!(rig.one(VIDEO, 100..105).is_empty());
        assert!(rig.one(VIDEO, 115..150).is_empty());
        assert!(rig.one(AUDIO, 100..135).is_empty());
        assert_eq!(rig.one(VIDEO, 150..151), [(150, 1_000)]);
    }

    /// The first track's times are wrong from one sample on.
    #[test]
    fn a_track_is_compared_with_the_video() {
        const FIRST: u32 = 0;
        const SECOND: u32 = 3;
        let mut rig = Rig::new();
        rig.gaps.on_tracks(&[
            track_spec(TrackId::new(VIDEO)),
            aac_track_spec(TrackId::new(FIRST)),
            aac_track_spec(TrackId::new(AUDIO)),
            aac_track_spec(TrackId::new(SECOND)),
        ]);
        let mut left = Vec::new();
        for at in 0..300 {
            let wrong = if at < 50 { at } else { at - 300 };
            assert_eq!(rig.at(FIRST, f64::from(wrong), true), 0);
            assert_eq!(rig.at(VIDEO, f64::from(at), true), 0);
            if !(100..200).contains(&at) {
                left.extend(rig.one(AUDIO, at..at + 1));
            }
            if at >= 80 {
                assert!(rig.one(SECOND, at..at + 1).is_empty());
            }
        }
        assert_eq!(left, [(220, 10_000)]);
        assert_eq!(rig.track(SECOND).level_us(), rig.track(VIDEO).level_us());
    }

    /// The video comes late, so the two audio tracks are beside each other first.
    #[test]
    fn two_audio_tracks_that_lost_the_same_are_both_put_back() {
        const SECOND: u32 = 3;
        let mut rig = Rig::new();
        rig.gaps.on_tracks(&[
            track_spec(TrackId::new(VIDEO)),
            aac_track_spec(TrackId::new(AUDIO)),
            aac_track_spec(TrackId::new(SECOND)),
        ]);
        let mut left = [0; 2];
        for at in 0..300 {
            for (id, left) in [AUDIO, SECOND].into_iter().zip(&mut left) {
                if !(100..200).contains(&at) {
                    *left += rig.at(id, f64::from(at), true);
                }
            }
            if at >= 10 {
                assert_eq!(rig.at(VIDEO, f64::from(at - 10), true), 0);
            }
        }
        assert_eq!(left, [10_000; 2]);
    }

    #[test]
    fn the_video_is_compared_with_an_audio_track_that_still_plays() {
        const SECOND: u32 = 3;
        let mut rig = Rig::new();
        rig.gaps.on_tracks(&[
            track_spec(TrackId::new(VIDEO)),
            aac_track_spec(TrackId::new(AUDIO)),
            aac_track_spec(TrackId::new(SECOND)),
        ]);
        rig.both(0..50);
        rig.one(SECOND, 0..300);
        rig.one(VIDEO, 50..100);
        assert_eq!(rig.one(VIDEO, 200..300), [(220, 10_000)]);
    }

    /// Nothing says how far it is ahead before the other one starts.
    #[test]
    fn a_track_that_started_first_is_ahead_by_what_it_is_once_the_other_plays() {
        let mut rig = Rig::new();
        rig.one(AUDIO, 1_000..1_100);
        for at in 1_100..1_900 {
            assert_eq!(rig.at(VIDEO, f64::from(at), true), 0);
            let stamp = if at < 1_200 { at } else { at + 300 };
            assert_eq!(rig.at(AUDIO, f64::from(stamp), true), 0, "{at}");
        }
    }

    #[test]
    fn only_audio_and_video_have_gaps() {
        let mut rig = Rig::playing();
        let mut specs = rig.specs.to_vec();
        specs.push(data_track_spec(TrackId::new(3)));
        rig.gaps.on_tracks(&specs);
        assert_eq!(rig.gaps.tracks.len(), 2);
    }

    #[test]
    fn a_track_that_starts_later_is_in_step_from_there() {
        let mut rig = Rig::new();
        rig.one(VIDEO, 0..100);
        rig.one(VIDEO, 200..240);
        assert!(rig.one(AUDIO, 200..250).is_empty());
        assert_eq!(rig.track(AUDIO).level_us(), rig.track(VIDEO).level_us());
        rig.one(VIDEO, 240..400);
        assert_eq!(rig.one(AUDIO, 300..340), [(320, 5_000)]);
    }

    const TWO_TRACKS: [TrackId; 2] = [TrackId::new(VIDEO), TrackId::new(AUDIO)];

    fn gaps(segmenter: &mut ProgramSegmenter) -> &mut TrackGaps {
        segmenter.gaps.as_mut().expect("one segment for all tracks")
    }

    fn tenth(at: i64, sync: bool) -> Sample {
        let dts = Some(at * 9_000);
        Sample::new(vec![0], dts, dts, Some(9_000), sync).expect("valid timing")
    }

    fn trunk_of(tracks: &[TrackSpec]) -> (Arc<Trunk>, crate::trunk::TrunkWriter) {
        let (trunk, writer) = video_trunk();
        writer.set_tracks(tracks.to_vec());
        (trunk, writer)
    }

    fn at_90k(id: TrackId) -> TrackSpec {
        let mut spec = aac_track_spec(id);
        spec.timescale = transmux::VIDEO_CLOCK_TIMESCALE;
        spec
    }

    /// The video lost ten seconds and waits for a key frame.
    fn owing() -> (Arc<Trunk>, crate::trunk::TrunkWriter, ProgramSegmenter) {
        let (trunk, writer) = trunk_of(&[track_spec(TWO_TRACKS[0]), at_90k(TWO_TRACKS[1])]);
        let mut segmenter = segmenter_for(&trunk, fmp4_config());
        for at in 0..300 {
            if !(100..200).contains(&at) {
                let gap = gaps(&mut segmenter).before(TWO_TRACKS[0], &tenth(at, at == 0));
                assert_eq!(gap, None);
            }
            assert_eq!(
                gaps(&mut segmenter).before(TWO_TRACKS[1], &tenth(at, true)),
                None
            );
        }
        (trunk, writer, segmenter)
    }

    #[test]
    fn a_debt_ends_with_the_segmenter_it_was_made_in() {
        let key = tenth(300, true);
        let (_trunk, _writer, mut segmenter) = owing();
        assert!(gaps(&mut segmenter).before(TWO_TRACKS[0], &key).is_some());

        for fmp4 in [true, false] {
            let (_trunk, _writer, mut segmenter) = owing();
            segmenter.rearm_start_gate(fmp4);
            assert_eq!(gaps(&mut segmenter).before(TWO_TRACKS[0], &key), None);
        }

        let (trunk, _writer, mut segmenter) = owing();
        segmenter.enter_gap(ProgramId::new(0), &trunk, &mut Vec::new(), &NO_SIBLINGS);
        assert_eq!(gaps(&mut segmenter).before(TWO_TRACKS[0], &key), None);
    }

    #[test]
    fn a_track_that_comes_later_is_kept_in_step() {
        let (trunk, writer) = trunk_of(&[track_spec(TWO_TRACKS[0])]);
        let mut segmenter = segmenter_for(&trunk, fmp4_config());
        writer.set_tracks(vec![track_spec(TWO_TRACKS[0]), at_90k(TWO_TRACKS[1])]);
        let now = broadcast_core::stage::Instant::ZERO;
        segmenter.pump(
            ProgramId::new(0),
            &trunk,
            &mut Vec::new(),
            &NO_SIBLINGS,
            now,
        );
        let mut left = Vec::new();
        for at in 0..300 {
            if !(100..200).contains(&at) {
                left.extend(gaps(&mut segmenter).before(TWO_TRACKS[1], &tenth(at, true)));
            }
            assert_eq!(
                gaps(&mut segmenter).before(TWO_TRACKS[0], &tenth(at, true)),
                None
            );
        }
        assert_eq!(left.iter().map(|gap| gap.ticks).sum::<i64>(), 900_000);
    }

    /// The source went over to another timescale than the init segment declares.
    #[test]
    fn a_gap_is_left_in_the_declared_timescale() {
        let (trunk, _writer) = trunk_of(&[track_spec(TWO_TRACKS[0])]);
        let mut segmenter = segmenter_for(&trunk, fmp4_config());
        let mut segments = trunk.subscribe_segments();
        let slow = Timescale::try_new(45_000).expect("non-zero");
        segmenter.ingest_sample(TWO_TRACKS[0], tenth(0, true));
        let moves = (transmux::VIDEO_CLOCK_TIMESCALE, slow);
        segmenter.timescale_moves.insert(TWO_TRACKS[0], moves);
        let gap = Gap {
            ticks: 180_000,
            past_anchor: 0,
        };
        let left = segmenter.leave_gap(TWO_TRACKS[0], gap);
        left.expect("a gap");
        let told: Vec<_> = segmenter.without_media.values().copied().collect();
        assert_eq!(told, [std::time::Duration::from_secs(2)]);
        segmenter.flush(broadcast_core::stage::Instant::ZERO);
        let Some(crate::trunk::SegmentCursorItem::Segment(entry)) = segments.poll() else {
            panic!("a segment");
        };
        // The segmenter still counts the track in 90 kHz.
        assert_eq!(entry.duration, std::time::Duration::from_millis(1_100));
        assert_eq!(entry.without_media, std::time::Duration::from_secs(2));
    }

    /// More pictures without a key frame than a segmenter may hold.
    #[test]
    fn the_time_of_refused_samples_is_kept_only_under_the_rule() {
        for rule in [true, false] {
            let (trunk, _writer) = trunk_of(&[track_spec(TWO_TRACKS[0])]);
            let mut segmenter = segmenter_for(&trunk, fmp4_config());
            segmenter.gaps = segmenter.gaps.filter(|_| rule);
            for at in 0..10_000 {
                segmenter.ingest_sample(TWO_TRACKS[0], tenth(at, at == 0));
            }
            assert_eq!(segmenter.without_media.is_empty(), !rule);
        }
    }

    /// The durations of the segments are those of the video, or without one of the audio.
    #[test]
    fn a_segment_tells_the_time_without_media_of_the_track_it_is_timed_by() {
        let [video, audio] = TWO_TRACKS;
        for (tracks, lost, told) in [
            (vec![track_spec(video), at_90k(audio)], video, true),
            (vec![track_spec(video), at_90k(audio)], audio, false),
            (vec![at_90k(audio)], audio, true),
        ] {
            let (trunk, _writer) = trunk_of(&tracks);
            let mut segmenter = segmenter_for(&trunk, fmp4_config());
            segmenter.pass_time(lost, 90_000).expect("a gap");
            segmenter.pass_time(lost, 90_000).expect("a gap");
            let total: std::time::Duration = segmenter.without_media.values().sum();
            assert_eq!(total.as_secs(), if told { 2 } else { 0 }, "{lost}");
        }
    }

    #[test]
    fn a_new_segmenter_starts_anew() {
        let mut rig = Rig::playing();
        rig.one(AUDIO, 100..300);
        rig.one(VIDEO, 200..220);
        assert!(rig.track(VIDEO).owes > 0);
        rig.gaps.restart();
        assert!(rig.one(VIDEO, 500..540).is_empty());
        assert!(rig.one(AUDIO, 510..540).is_empty());
        assert_eq!(rig.track(VIDEO).level, 0);
        assert_eq!(
            rig.track(AUDIO).level,
            0,
            "at restart() the audio owes nothing and is served as the video is"
        );
        assert_eq!(
            rig.track(AUDIO).ahead_us,
            i128::MIN,
            "nothing of the time before restart() is kept: before it the audio was last at \
             53.9 s and the video at 50.9 s, a lead of 3 s, but after restart() the video's \
             samples 50.0..53.9 s all come before the audio's 51.0..53.9 s, so the audio is \
             never measured against the video and nothing is ahead"
        );
    }

    #[test]
    fn a_change_of_the_tracks_starts_anew_and_a_data_track_is_none() {
        let mut rig = Rig::playing();
        rig.one(AUDIO, 100..300);
        rig.one(VIDEO, 200..220);
        let mut specs = rig.specs.to_vec();
        specs.push(data_track_spec(TrackId::new(3)));
        rig.gaps.on_tracks(&specs);
        assert_eq!(rig.at(VIDEO, 220.0, true), 10_000);

        for change in 0..3 {
            let mut rig = Rig::playing();
            rig.one(AUDIO, 100..300);
            rig.one(VIDEO, 200..220);
            let mut specs = rig.specs.to_vec();
            match change {
                0 => specs.push(aac_track_spec(TrackId::new(3))),
                1 => specs[1].track_id = TrackId::new(3),
                _ => specs[0].timescale = Timescale::MICROS,
            }
            rig.gaps.on_tracks(&specs);
            assert!(rig.one(VIDEO, 220..240).is_empty(), "{change}");
        }
    }

    /// A video that joins between two key frames and loses ten seconds before the next one.
    #[test]
    fn a_video_starts_with_its_first_key_frame() {
        let mut rig = Rig::new();
        for at in 0..310 {
            rig.one(AUDIO, at..at + 1);
            if (100..150).contains(&at) || at >= 250 {
                let key = at == 250 || at == 300;
                assert_eq!(rig.at(VIDEO, f64::from(at), key), 0, "{at}");
            }
        }
    }

    /// The segmenter measures a sample without a duration from the one before it.
    #[test]
    fn samples_without_a_duration_are_left_to_the_segmenter() {
        for every in [1, 2] {
            let mut rig = Rig::playing();
            for at in 100..500_i64 {
                let dts = Some(at * 9_000);
                let lasts = (at % every != 0).then_some(9_000);
                let sample = Sample::new(vec![0], dts, dts, lasts, true).expect("valid timing");
                assert_eq!(rig.gaps.before(TrackId::new(VIDEO), &sample), None);
            }
            assert_eq!(rig.track(VIDEO).level, 0);
        }
    }
}
