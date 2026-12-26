//! Timeline-jump detection: a new timeline announced by the media alone, with no TS
//! discontinuity flag (origin restart, a recorder looping a file, a channel swap behind one URL).

use alloc::collections::{BTreeMap, BTreeSet};
use alloc::vec::Vec;
use core::time::Duration;

use crate::JoinDecision;
use crate::Sample;
use crate::TrackSpec;
use broadcast_core::ids::TrackId;
use broadcast_core::timescale::{Rounding, Timescale, rescale};

/// A span as whole microseconds, saturating past the `i128` range.
fn span_us(span: Duration) -> i128 {
    i128::try_from(span.as_micros()).unwrap_or(i128::MAX)
}

/// Thresholds of the timeline-jump detector, see `broadcast-client::Config::timeline_jump`.
///
/// Between two consecutive kept samples of a track, with `step = pts - previous pts` converted
/// to microseconds, a new timeline starts when `step < -backward` or
/// `step > elapsed + forward_slack`, where `elapsed` is the session clock time between
/// the deliveries of the two samples (zero inside one burst).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct TimelineJumpConfig {
    /// A backward step larger than this is a new timeline. B-frame reordering stays far below
    /// a sensible value.
    pub backward: Duration,
    /// A forward step larger than the elapsed delivery time plus this is a new timeline.
    pub forward_slack: Duration,
}

/// Every profile: a step back over 1 s is a new timeline; B-frame reordering stays well under it.
const TIMELINE_JUMP_BACKWARD: Duration = Duration::from_secs(1);
/// Every profile: a step forward over the elapsed delivery time plus 5 s is a new timeline, so a stalled live feed resuming is not one.
const TIMELINE_JUMP_FORWARD_SLACK: Duration = Duration::from_secs(5);

impl TimelineJumpConfig {
    /// Thresholds from the caller: a backward step larger than `backward`, or a
    /// forward step larger than the elapsed delivery time plus `forward_slack`,
    /// marks a new timeline.
    #[must_use]
    pub(crate) const fn new(backward: Duration, forward_slack: Duration) -> Self {
        Self {
            backward,
            forward_slack,
        }
    }

    /// The [`broadcast_core::Profile`] preset, replaceable through its `with_*`
    /// setters. Every profile keeps the thresholds `transmux` always applied,
    /// so B-frame reordering and a delivery stall are never mistaken for a new
    /// timeline.
    #[must_use]
    pub fn for_profile(_profile: broadcast_core::Profile) -> Self {
        Self::new(TIMELINE_JUMP_BACKWARD, TIMELINE_JUMP_FORWARD_SLACK)
    }

    /// Replace [`Self::backward`].
    #[must_use]
    pub const fn with_backward(mut self, backward: Duration) -> Self {
        self.backward = backward;
        self
    }

    /// Replace [`Self::forward_slack`].
    #[must_use]
    pub const fn with_forward_slack(mut self, forward_slack: Duration) -> Self {
        self.forward_slack = forward_slack;
        self
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Role {
    Video,
    Audio,
    Other,
}

#[derive(Debug, Clone, Copy)]
struct TrackInfo {
    role: Role,
    timescale: Timescale,
}

#[derive(Debug, Clone, Copy)]
struct Last {
    pts_us: i128,
    now_us: u64,
}

struct Epoch {
    reference_us: i128,
    window_us: i128,
    stale: BTreeSet<TrackId>,
}

/// Per-track timeline-jump detector.
///
/// Detects a new timeline from media alone (origin restart, looping recorder,
/// channel swap behind one URL) using broadcast-client semantics.
pub struct JumpDetector {
    config: Option<TimelineJumpConfig>,
    tracks: BTreeMap<TrackId, TrackInfo>,
    audio_order: Vec<TrackId>,
    rendered: Option<BTreeSet<TrackId>>,
    last: BTreeMap<TrackId, Last>,
    delivered: BTreeSet<TrackId>,
    post_reset: BTreeSet<TrackId>,
    epoch: Option<Epoch>,
    handled: bool,
}

impl JumpDetector {
    /// Create a detector using the caller's thresholds; `None` disables
    /// jump detection entirely.
    pub fn new(config: Option<TimelineJumpConfig>) -> Self {
        Self {
            config,
            tracks: BTreeMap::new(),
            audio_order: Vec::new(),
            rendered: None,
            last: BTreeMap::new(),
            delivered: BTreeSet::new(),
            post_reset: BTreeSet::new(),
            epoch: None,
            handled: false,
        }
    }

    /// Learn the current track set, roles and timescales, dropping ordering
    /// state for tracks that disappeared.
    pub fn on_tracks(&mut self, specs: &[TrackSpec]) {
        self.tracks.clear();
        self.audio_order.clear();
        for spec in specs {
            let role = if spec.config.is_video() {
                Role::Video
            } else if spec.config.audio_sample_rate().is_some() {
                self.audio_order.push(spec.track_id);
                Role::Audio
            } else {
                Role::Other
            };
            self.tracks.insert(
                spec.track_id,
                TrackInfo {
                    role,
                    timescale: spec.timescale,
                },
            );
        }
        let present = &self.tracks;
        self.last.retain(|t, _| present.contains_key(t));
    }

    /// Restrict audio jump detection to the rendered tracks, so a muted
    /// audio track cannot trigger a timeline reset. `None` watches all.
    pub fn set_rendered(&mut self, tracks: Option<&[TrackId]>) {
        self.rendered = tracks.map(|t| t.iter().copied().collect());
    }

    /// Forget all per-track history and any open epoch without changing the
    /// configured thresholds or learned tracks.
    pub fn clear(&mut self) {
        self.last.clear();
        self.post_reset.clear();
        self.epoch = None;
        self.handled = false;
    }

    /// Open a new-timeline epoch at `sample`'s PTS, marking all other
    /// already-delivered tracks as stale until their PTS lands within the
    /// configured forward slack of that reference.
    pub fn begin_epoch(&mut self, jumped: TrackId, sample: &Sample) {
        let (Some(cfg), Some(pts), Some(info)) = (
            self.config,
            sample.timing.and_then(|t| t.pts()),
            self.tracks.get(&jumped).copied(),
        ) else {
            return;
        };
        let stale: BTreeSet<TrackId> = self
            .delivered
            .iter()
            .copied()
            .filter(|t| *t != jumped && self.tracks.contains_key(t))
            .collect();
        self.delivered.clear();
        self.epoch = Some(Epoch {
            reference_us: Self::to_us(pts, info.timescale),
            window_us: span_us(cfg.forward_slack),
            stale,
        });
    }

    /// Return whether a stale track's sample belongs to the new epoch.
    /// Samples within the epoch window are accepted and clear the track's
    /// stale mark; tracks already in the epoch always pass.
    pub fn screen(&mut self, track: TrackId, sample: &Sample) -> bool {
        let Some(epoch) = self.epoch.as_mut() else {
            return true;
        };
        if !epoch.stale.contains(&track) {
            return true;
        }
        let (Some(pts), Some(info)) =
            (sample.timing.and_then(|t| t.pts()), self.tracks.get(&track))
        else {
            return true;
        };
        let offset = Self::to_us(pts, info.timescale) - epoch.reference_us;
        if offset.abs() <= epoch.window_us {
            epoch.stale.remove(&track);
            return true;
        }
        false
    }

    /// Record that the caller has already handled a timeline jump, so
    /// [`Self::already_handled`] suppresses a second decision.
    pub fn note_reset(&mut self) {
        self.post_reset.clear();
        self.handled = true;
    }

    /// Whether the caller has reported a handled jump since the last
    /// [`Self::clear`].
    pub fn already_handled(&self) -> bool {
        self.handled
    }

    fn has_video(&self) -> bool {
        self.tracks.values().any(|i| i.role == Role::Video)
    }

    fn first_rendered_audio(&self) -> Option<TrackId> {
        match &self.rendered {
            Some(set) => self.audio_order.iter().copied().find(|t| set.contains(t)),
            None => self.audio_order.first().copied(),
        }
    }

    fn watched(&self, track: TrackId, join: Option<JoinDecision>) -> Option<TrackInfo> {
        if matches!(join, Some(JoinDecision::Drop(_))) {
            return None;
        }
        let info = *self.tracks.get(&track)?;
        let eligible = match info.role {
            Role::Video => true,
            Role::Audio => !self.has_video() && self.first_rendered_audio() == Some(track),
            Role::Other => false,
        };
        eligible.then_some(info)
    }

    /// Whether `track` is one whose jumps [`Self::is_jump`] reports: a video
    /// track, or without one the first rendered audio track.
    #[must_use]
    pub fn watches(&self, track: TrackId) -> bool {
        self.watched(track, None).is_some()
    }

    fn to_us(pts: i64, timescale: Timescale) -> i128 {
        rescale(
            i128::from(pts),
            timescale,
            Timescale::MICROS,
            Rounding::TowardZero,
        )
    }

    /// Return whether this sample starts a new timeline for `track`: its PTS
    /// step in microseconds is either more than `backward` behind the kept
    /// sample, or ahead of the elapsed delivery time plus `forward_slack`.
    /// Video and one rendered audio track are watched; `now_us` is the
    /// caller's monotonic delivery time in microseconds.
    pub fn is_jump(
        &self,
        track: TrackId,
        sample: &Sample,
        join: Option<JoinDecision>,
        now_us: u64,
    ) -> bool {
        let (Some(cfg), Some(pts)) = (self.config, sample.timing.and_then(|t| t.pts())) else {
            return false;
        };
        let Some(info) = self.watched(track, join) else {
            return false;
        };
        let Some(prev) = self.last.get(&track) else {
            return false;
        };
        let step = Self::to_us(pts, info.timescale) - prev.pts_us;
        let elapsed = i128::from(now_us.saturating_sub(prev.now_us));
        step < -span_us(cfg.backward) || step > elapsed + span_us(cfg.forward_slack)
    }

    /// Remember a delivered sample's PTS and delivery time for later
    /// [`Self::is_jump`] comparisons, and note that the track was delivered
    /// in the current epoch.
    pub fn record(
        &mut self,
        track: TrackId,
        sample: &Sample,
        join: Option<JoinDecision>,
        now_us: u64,
    ) {
        self.delivered.insert(track);
        let Some(pts) = sample.timing.and_then(|t| t.pts()) else {
            return;
        };
        let Some(info) = self.watched(track, join) else {
            return;
        };
        let continued = self.last.contains_key(&track) && self.post_reset.contains(&track);
        self.last.insert(
            track,
            Last {
                pts_us: Self::to_us(pts, info.timescale),
                now_us,
            },
        );
        self.post_reset.insert(track);
        if continued {
            self.handled = false;
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn timeline_jump_preset_literals_are_pinned() {
        use broadcast_core::Profile;
        let server = TimelineJumpConfig::for_profile(Profile::Server);
        assert_eq!(server.backward, Duration::from_secs(1));
        assert_eq!(server.forward_slack, Duration::from_secs(5));
        for profile in Profile::ALL {
            assert_eq!(TimelineJumpConfig::for_profile(profile), server);
        }
    }

    fn test_jump() -> TimelineJumpConfig {
        TimelineJumpConfig::new(
            core::time::Duration::from_secs(1),
            core::time::Duration::from_secs(5),
        )
    }

    use super::*;
    use crate::live_join::DropReason;
    use crate::live_join::LiveJoin;

    const VIDEO_TS: i64 = 90_000;
    const T0: u64 = 7_000_000;

    struct Fixture {
        video: TrackSpec,
        audio: TrackSpec,
        sample: Sample,
    }

    fn fixture() -> Fixture {
        let data = test_fixtures::read("ts/h264-aac.ts");
        let media = crate::collect::media_from_ts(&data[..]).unwrap();
        let mut video = None;
        let mut audio = None;
        for t in media.tracks {
            if LiveJoin::for_config(&t.spec.config).is_some() {
                video = Some((t.spec, t.samples));
            } else {
                audio = Some(t.spec);
            }
        }
        let (video, samples) = video.unwrap();
        Fixture {
            video,
            audio: audio.unwrap(),
            sample: samples[0].clone(),
        }
    }

    fn at(f: &Fixture, pts: i64) -> Sample {
        let mut s = f.sample.clone();
        if let Some(t) = s.timing.as_mut() {
            t.shift(pts - t.pts().unwrap_or(pts));
        }
        s
    }

    fn detector(f: &Fixture, config: TimelineJumpConfig) -> JumpDetector {
        let mut d = JumpDetector::new(Some(config));
        d.on_tracks(&[f.video.clone(), f.audio.clone()]);
        d
    }

    fn jump_after(
        d: &mut JumpDetector,
        f: &Fixture,
        first_us: u64,
        pts: i64,
        second_us: u64,
    ) -> bool {
        let id = f.video.track_id;
        d.clear();
        d.record(id, &at(f, 0), Some(JoinDecision::Keep), first_us);
        d.is_jump(id, &at(f, pts), Some(JoinDecision::Keep), second_us)
    }

    #[test]
    fn it_watches_the_video_or_without_one_the_first_audio_track() {
        let f = fixture();
        let both = detector(&f, test_jump());
        assert!(both.watches(f.video.track_id));
        assert!(!both.watches(f.audio.track_id));
        assert!(!both.watches(TrackId::new(9_999)));
        let mut second = f.audio.clone();
        second.track_id = TrackId::new(f.audio.track_id.value() + 1);
        let mut sound = JumpDetector::new(Some(test_jump()));
        sound.on_tracks(&[f.audio.clone(), second.clone()]);
        assert!(sound.watches(f.audio.track_id));
        assert!(!sound.watches(second.track_id));
    }

    #[test]
    fn the_backward_threshold_is_exclusive_and_exact() {
        let f = fixture();
        let mut d = detector(&f, test_jump());
        assert!(!jump_after(&mut d, &f, T0, -VIDEO_TS, T0), "exactly -1 s");
        assert!(
            jump_after(&mut d, &f, T0, -VIDEO_TS - 1, T0),
            "one tick past -1 s"
        );
        assert!(!jump_after(&mut d, &f, T0, -VIDEO_TS + 1, T0));
    }

    #[test]
    fn the_forward_threshold_is_elapsed_plus_slack_exclusive() {
        let f = fixture();
        let mut d = detector(&f, test_jump());
        let slack_ticks = 5 * VIDEO_TS;
        assert!(
            !jump_after(&mut d, &f, T0, slack_ticks, T0),
            "exactly +5 s, no elapsed"
        );
        assert!(jump_after(&mut d, &f, T0, slack_ticks + 1, T0));
        let elapsed_ticks = 2 * VIDEO_TS;
        assert!(
            !jump_after(&mut d, &f, T0, slack_ticks + elapsed_ticks, T0 + 2_000_000),
            "exactly elapsed + 5 s"
        );
        assert!(jump_after(
            &mut d,
            &f,
            T0,
            slack_ticks + elapsed_ticks + 1,
            T0 + 2_000_000
        ));
    }

    #[test]
    fn a_dropped_sample_neither_triggers_nor_is_remembered() {
        let f = fixture();
        let mut d = detector(&f, test_jump());
        let id = f.video.track_id;
        d.record(id, &at(&f, 0), Some(JoinDecision::Keep), T0);
        let dropped = Some(JoinDecision::Drop(DropReason::BeforeRandomAccessPoint));
        let far = 100 * VIDEO_TS;
        assert!(!d.is_jump(id, &at(&f, far), dropped, T0));
        d.record(id, &at(&f, far), dropped, T0);
        assert!(!d.is_jump(id, &at(&f, 1), Some(JoinDecision::Keep), T0));
        assert!(d.is_jump(id, &at(&f, far), Some(JoinDecision::Keep), T0));
    }

    #[test]
    fn a_disabled_detector_never_fires() {
        let f = fixture();
        let mut d = JumpDetector::new(None);
        d.on_tracks(std::slice::from_ref(&f.video));
        let id = f.video.track_id;
        d.record(id, &at(&f, 0), Some(JoinDecision::Keep), T0);
        assert!(!d.is_jump(id, &at(&f, 1_000 * VIDEO_TS), Some(JoinDecision::Keep), T0));
    }

    #[test]
    fn audio_is_watched_only_without_video() {
        let f = fixture();
        let audio = f.audio.track_id;
        let rate = i64::from(f.audio.timescale.get());
        let mut with_video = detector(&f, test_jump());
        with_video.record(audio, &at(&f, 0), None, T0);
        assert!(!with_video.is_jump(audio, &at(&f, 100 * rate), None, T0));
        let mut only_audio = JumpDetector::new(Some(test_jump()));
        only_audio.on_tracks(std::slice::from_ref(&f.audio));
        only_audio.record(audio, &at(&f, 0), None, T0);
        assert!(only_audio.is_jump(audio, &at(&f, 100 * rate), None, T0));
    }

    #[test]
    fn the_constructor_sets_the_thresholds_it_is_given() {
        let config = TimelineJumpConfig::new(
            core::time::Duration::from_millis(250),
            core::time::Duration::from_secs(9),
        );
        assert_eq!(config.backward, core::time::Duration::from_millis(250));
        assert_eq!(config.forward_slack, core::time::Duration::from_secs(9));

        let f = fixture();
        let mut d = detector(&f, config);
        // -300 ms is past the configured 250 ms backward threshold.
        assert!(jump_after(&mut d, &f, T0, -27_000, T0));
        // +8 s is inside the configured 9 s slack.
        assert!(!jump_after(&mut d, &f, T0, 720_000, T0));
    }

    #[test]
    fn stale_tracks_are_screened_against_the_jumped_reference() {
        let f = fixture();
        let mut d = detector(&f, test_jump());
        let video = f.video.track_id;
        let audio = f.audio.track_id;
        let rate = i64::from(f.audio.timescale.get());
        let at_audio = |seconds: i64| at(&f, seconds * rate);
        let epoch = |d: &mut JumpDetector| {
            d.record(audio, &at_audio(0), None, T0);
            d.begin_epoch(video, &at(&f, 1_000 * VIDEO_TS));
        };

        // Before an epoch every sample passes.
        assert!(d.screen(audio, &at_audio(0)));

        d.record(video, &at(&f, 0), Some(JoinDecision::Keep), T0);
        d.record(audio, &at_audio(0), None, T0);
        d.begin_epoch(video, &at(&f, 1_000 * VIDEO_TS));
        // Old-timeline audio is far from the new reference and is dropped.
        assert!(!d.screen(audio, &at_audio(0)));
        // A sample within the slack joins the new timeline and leaves `stale`,
        // so a following far sample passes again.
        assert!(d.screen(audio, &at_audio(1_003)));
        assert!(d.screen(audio, &at_audio(0)));
        // The jumped track and an untracked one are never screened.
        assert!(d.screen(video, &at(&f, 0)));
        assert!(d.screen(TrackId::new(99), &at(&f, 0)));

        // Exactly `forward_slack` above the reference passes; one second past
        // it does not.
        epoch(&mut d);
        assert!(d.screen(audio, &at_audio(1_005)));
        epoch(&mut d);
        assert!(!d.screen(audio, &at_audio(1_006)));
        // The same below the reference: the boundary passes, one second past
        // it does not.
        epoch(&mut d);
        assert!(d.screen(audio, &at_audio(995)));
        epoch(&mut d);
        assert!(!d.screen(audio, &at_audio(994)));

        // With no config an epoch is a no-op: nothing is ever screened.
        let mut disabled = JumpDetector::new(None);
        disabled.on_tracks(&[f.video.clone(), f.audio.clone()]);
        disabled.record(audio, &at_audio(0), None, T0);
        disabled.begin_epoch(video, &at(&f, 1_000 * VIDEO_TS));
        assert!(disabled.screen(audio, &at_audio(0)));
    }

    #[test]
    fn clear_resets_the_detector() {
        let f = fixture();
        let mut d = detector(&f, test_jump());
        let video = f.video.track_id;
        d.record(video, &at(&f, 0), Some(JoinDecision::Keep), T0);
        d.note_reset();
        assert!(d.is_jump(video, &at(&f, 100 * VIDEO_TS), Some(JoinDecision::Keep), T0));

        d.clear();
        assert!(
            !d.already_handled(),
            "clear re-arms the discontinuity latch"
        );
        assert!(
            !d.is_jump(video, &at(&f, 100 * VIDEO_TS), Some(JoinDecision::Keep), T0),
            "clear forgets the previous sample"
        );
    }

    #[test]
    fn the_handled_latch_rearms_only_on_a_continued_track() {
        let f = fixture();
        let mut d = detector(&f, test_jump());
        let video = f.video.track_id;
        assert!(!d.already_handled());
        d.record(video, &at(&f, 0), Some(JoinDecision::Keep), T0);
        d.note_reset();
        assert!(d.already_handled());
        d.record(video, &at(&f, 1), Some(JoinDecision::Keep), T0);
        assert!(
            d.already_handled(),
            "the first post-reset record of a known track keeps the latch"
        );
        d.record(video, &at(&f, 2), Some(JoinDecision::Keep), T0);
        assert!(!d.already_handled(), "the second post-reset record re-arms");
    }

    #[test]
    fn the_rendered_audio_track_selects_which_audio_is_watched() {
        let f = fixture();
        let mut second = f.audio.clone();
        second.track_id = TrackId::new(5);
        let first_id = f.audio.track_id;
        let second_id = second.track_id;
        let rate = i64::from(f.audio.timescale.get());
        let mut d = JumpDetector::new(Some(test_jump()));
        d.on_tracks(&[f.audio.clone(), second]);

        d.record(first_id, &at(&f, 0), None, T0);
        assert!(
            d.is_jump(first_id, &at(&f, 100 * rate), None, T0),
            "the first audio track is watched by default"
        );
        assert!(
            !d.is_jump(second_id, &at(&f, 100 * rate), None, T0),
            "the second is not watched by default"
        );

        d.set_rendered(Some(&[second_id]));
        d.record(second_id, &at(&f, 0), None, T0);
        assert!(
            d.is_jump(second_id, &at(&f, 100 * rate), None, T0),
            "the rendered second track is watched"
        );
        assert!(
            !d.is_jump(first_id, &at(&f, 200 * rate), None, T0),
            "the first is no longer watched"
        );

        d.set_rendered(None);
        d.record(first_id, &at(&f, 0), None, T0);
        assert!(
            d.is_jump(first_id, &at(&f, 300 * rate), None, T0),
            "clearing the selection restores the first track"
        );
    }

    #[test]
    fn a_non_zero_previous_pts_is_subtracted() {
        let f = fixture();
        let mut d = detector(&f, test_jump());
        let video = f.video.track_id;
        d.clear();
        d.record(video, &at(&f, 10 * VIDEO_TS), Some(JoinDecision::Keep), T0);
        assert!(
            !d.is_jump(video, &at(&f, 10 * VIDEO_TS), Some(JoinDecision::Keep), T0),
            "the same pts is not a jump"
        );
        assert!(
            !d.is_jump(video, &at(&f, 9 * VIDEO_TS), Some(JoinDecision::Keep), T0),
            "one second back is within the backward threshold"
        );
        assert!(
            d.is_jump(
                video,
                &at(&f, 15 * VIDEO_TS + 1),
                Some(JoinDecision::Keep),
                T0
            ),
            "one tick past five seconds is a jump"
        );
    }
}
