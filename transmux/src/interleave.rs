//! The one decode-order interleave: [`InterleaveStage`] merges the samples
//! of several tracks by exact decode time, in front of any muxer.
//!
//! A muxer that writes one interleaved byte stream (an MPEG-2 TS, an FLV or
//! RTMP stream, a progressive file read forward) needs its samples in decode
//! order across tracks, while a demuxer hands them over in source order. This
//! stage is that merge, and the only one in the workspace: it speaks
//! [`MuxInput`] on both sides, so it composes in front of a muxer, through
//! [`MuxChain`](crate::mux_stage::MuxChain) or on its own.

use alloc::collections::{BTreeMap, VecDeque};
use alloc::vec::Vec;
use core::num::NonZeroUsize;

use broadcast_core::damage::{Damage, DamageKind, DamageLocation, Severity};
use broadcast_core::stage::{Instant, Stage};
use broadcast_core::timescale::{Rounding, Timescale, cmp_ticks, from_duration, rescale_i64};

use crate::error::{Error, Result};
use crate::ir::Sample;
use crate::mux_stage::MuxInput;
use crate::one_behind::OneBehind;
use broadcast_core::ids::TrackId;

const LIMIT_DAMAGE: &str =
    "interleave hold reached the caller's limit; samples released out of order";

const LEAD_DAMAGE: &str =
    "a track stayed silent past the caller's lead; released without waiting for it";

/// What an [`InterleaveStage`] may hold before it releases out of order.
///
/// A plain value the caller builds: the library has no default for either
/// number.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct InterleaveLimits {
    /// The most samples held at once.
    pub max_held_samples: NonZeroUsize,
    /// The most sample bytes held at once.
    pub max_held_bytes: NonZeroUsize,
    /// The most media time the other tracks may advance while a track
    /// holding them back stays silent, before that track is given up on.
    pub max_lead: core::time::Duration,
}

/// How an [`InterleaveStage`] orders one track's own samples.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum InterleaveOrder {
    /// A track's samples keep the order they arrived in.
    Arrival,
    /// A track's held samples are sorted by decode time before release, for a
    /// demuxer that may hand a track a sample out of decode order.
    SortedWithinTrack,
}

impl InterleaveOrder {
    /// The spec-neutral label of the order.
    #[must_use]
    pub fn name(&self) -> &'static str {
        match self {
            InterleaveOrder::Arrival => "arrival",
            InterleaveOrder::SortedWithinTrack => "sorted within track",
        }
    }
}

broadcast_core::impl_spec_display!(InterleaveOrder);

#[derive(Debug)]
struct HeldTrack {
    track: TrackId,
    timescale: Timescale,
    queue: VecDeque<(i64, Sample)>,
    sorted: BTreeMap<(i64, u64), Sample>,
    seq: u64,
    head: Vec<Sample>,
    running: i64,
    seen_timed: bool,
    watermark: Option<i64>,
    last_dts: Option<i64>,
    /// The latest media decode time of the stream when this track last sent
    /// a sample, or when it was first found holding the others: how far the
    /// stream has advanced since says how long the track has been silent.
    silent_since: Option<(i64, Timescale)>,
    media: bool,
    untimed: bool,
    stalled: bool,
}

impl HeldTrack {
    fn new(track: TrackId, timescale: Timescale, media: bool) -> Self {
        Self {
            track,
            timescale,
            queue: VecDeque::new(),
            sorted: BTreeMap::new(),
            seq: 0,
            head: Vec::new(),
            running: 0,
            seen_timed: false,
            watermark: None,
            last_dts: None,
            silent_since: None,
            media,
            untimed: !media,
            stalled: false,
        }
    }

    fn enqueue(&mut self, order: InterleaveOrder, key: i64, sample: Sample) {
        match order {
            InterleaveOrder::SortedWithinTrack => {
                self.sorted.insert((key, self.seq), sample);
                self.seq = self.seq.saturating_add(1);
            }
            InterleaveOrder::Arrival => self.queue.push_back((key, sample)),
        }
    }

    fn front_key(&self) -> Option<i64> {
        if let Some((&(key, _), _)) = self.sorted.first_key_value() {
            return Some(key);
        }
        self.queue.front().map(|(key, _)| *key)
    }

    fn pop(&mut self) -> Option<Sample> {
        if let Some((_, sample)) = self.sorted.pop_first() {
            return Some(sample);
        }
        self.queue.pop_front().map(|(_, sample)| sample)
    }

    fn front_is_timed(&self) -> bool {
        let front = match self.sorted.first_key_value() {
            Some((_, sample)) => Some(sample),
            None => self.queue.front().map(|(_, sample)| sample),
        };
        front.is_some_and(|sample| sample.timing.is_some())
    }

    fn is_queued(&self) -> bool {
        self.front_key().is_some()
    }

    fn promote_head(&mut self, order: InterleaveOrder) {
        let mut key = self.running;
        for head in core::mem::take(&mut self.head) {
            let step = duration_ticks(&head);
            self.enqueue(order, key, head);
            key = key.saturating_add(step);
        }
    }

    fn holds(&self) -> bool {
        !self.untimed && !self.stalled
    }

    fn push(&mut self, order: InterleaveOrder, sample: Sample) {
        self.stalled = false;
        self.untimed = sample.timing.is_none() || !self.media;
        let duration = duration_ticks(&sample);
        if let Some(dts) = sample.timing.and_then(|timing| timing.dts()) {
            if !self.seen_timed {
                self.seen_timed = true;
                let head_span = self
                    .head
                    .iter()
                    .fold(0i64, |sum, head| sum.saturating_add(duration_ticks(head)));
                let mut key = dts.saturating_sub(head_span);
                for head in core::mem::take(&mut self.head) {
                    let step = duration_ticks(&head);
                    self.enqueue(order, key, head);
                    key = key.saturating_add(step);
                }
            }
            self.running = dts.saturating_add(duration);
            self.watermark = Some(self.running);
            self.last_dts = Some(dts);
            self.enqueue(order, dts, sample);
        } else if sample.timing.is_none() {
            let key = self.running;
            self.enqueue(order, key, sample);
        } else if self.seen_timed {
            let key = self.running;
            self.running = self.running.saturating_add(duration);
            self.watermark = Some(self.running);
            self.enqueue(order, key, sample);
        } else {
            self.head.push(sample);
        }
    }
}

fn duration_ticks(sample: &Sample) -> i64 {
    sample
        .timing
        .and_then(|timing| timing.duration())
        .map_or(0, i64::from)
}

/// A stage that merges the samples of several tracks into decode order.
///
/// # Order
///
/// Samples leave in ascending decode time. Times compare exactly across track
/// timescales (a rational comparison, never a rounded unit); equal times
/// leave in track announcement order, then in arrival order. A sample with no
/// `dts` placed after the track's timed samples takes the track's running
/// decode time; one that arrives before the track's first timed sample is held
/// until that sample fixes where the head plays. A sample with no timing at
/// all (a section-carried sample, [`Sample::timing`] `None`) carries no decode
/// time to place it by: it takes its track's running time, and a track whose
/// last sample was such a sample does not hold the other tracks' samples back
/// until it sends a timed one.
///
/// A track announced as neither audio nor video (subtitles, SCTE-35, opaque
/// data) never holds the other tracks back: it is sparse, and its silence says
/// nothing about where the media is.
///
/// # Release
///
/// A held sample is released once no sample still to arrive could precede it:
/// every other live track either has a sample queued or has been seen past
/// the candidate's decode time (the end of its last sample).
///
/// # Bound
///
/// The hold is the caller's ([`InterleaveLimits`]). A track that stays silent
/// would otherwise stall the merge for ever, so when either count limit is
/// reached the earliest held sample is released out of turn, and a track
/// that holds the earliest sample back while staying silent as the other
/// tracks advance more than [`InterleaveLimits::max_lead`] is given up on
/// until it sends again (an ended or silent track then costs at most that
/// lead). A track that keeps sending is waited for however far behind the
/// others its samples run, so its samples are never released behind theirs.
/// Each event is reported through [`InterleaveStage::take_damage`]: nothing is
/// dropped and nothing is held without bound.
///
/// [`MuxInput::Discontinuity`], [`MuxInput::Flush`] and
/// [`MuxInput::TrackRemoved`] release everything held, in order, and then
/// pass through; [`Stage::finish`] releases everything held.
#[derive(Debug)]
pub struct InterleaveStage {
    limits: InterleaveLimits,
    order: InterleaveOrder,
    tracks: Vec<HeldTrack>,
    held_samples: usize,
    held_bytes: usize,
    ready: VecDeque<MuxInput>,
    degraded: u64,
    stalls: u64,
    damage: Option<Damage>,
    lead_damage: Option<Damage>,
    one_behind: OneBehind,
}

impl InterleaveStage {
    /// A stage holding at most `limits`, ordering each track by `order`.
    #[must_use]
    pub fn new(limits: InterleaveLimits, order: InterleaveOrder) -> Self {
        Self {
            limits,
            order,
            tracks: Vec::new(),
            held_samples: 0,
            held_bytes: 0,
            ready: VecDeque::new(),
            degraded: 0,
            stalls: 0,
            damage: None,
            lead_damage: None,
            one_behind: OneBehind::new(),
        }
    }

    /// The report of samples released out of order since the last call, then
    /// (once none is waiting) of tracks given up on for trailing more than the
    /// caller's lead; `None` when the hold never reached a limit.
    ///
    /// Reports coalesce per kind: one report covers every degraded release
    /// (or every track given up on) since the previous call, names the track
    /// of the latest, and its ordinal is the running count, so a long silent
    /// track costs one pending report, not one per sample. A call returns one
    /// report; call again for the next.
    pub fn take_damage(&mut self) -> Option<Damage> {
        self.damage.take().or_else(|| self.lead_damage.take())
    }

    /// The number of samples released out of order, over the stage's life.
    #[must_use]
    pub fn degraded_releases(&self) -> u64 {
        self.degraded
    }

    /// The samples held right now.
    #[must_use]
    pub fn held_samples(&self) -> usize {
        self.held_samples
    }

    /// The sample bytes held right now.
    #[must_use]
    pub fn held_bytes(&self) -> usize {
        self.held_bytes
    }

    fn index_of(&self, track: TrackId) -> Option<usize> {
        self.tracks.iter().position(|held| held.track == track)
    }

    fn announce(&mut self, spec: &crate::ir::TrackSpec) {
        self.one_behind.track(spec);
        match self.index_of(spec.track_id) {
            Some(index) => {
                if self.tracks[index].timescale != spec.timescale {
                    self.release_all();
                    self.tracks[index].timescale = spec.timescale;
                }
                let media = spec.config.is_audio() || spec.config.is_video();
                let held = &mut self.tracks[index];
                held.media = media;
                held.untimed = held.untimed || !media;
            }
            None => self.tracks.push(HeldTrack::new(
                spec.track_id,
                spec.timescale,
                spec.config.is_audio() || spec.config.is_video(),
            )),
        }
    }

    fn account(&mut self, sample: &Sample, held: bool) {
        let bytes = sample.data.len();
        if held {
            self.held_samples = self.held_samples.saturating_add(1);
            self.held_bytes = self.held_bytes.saturating_add(bytes);
        } else {
            self.held_samples = self.held_samples.saturating_sub(1);
            self.held_bytes = self.held_bytes.saturating_sub(bytes);
        }
    }

    fn earliest(&self) -> Option<usize> {
        self.earliest_where(|_| true)
    }

    /// The track whose front sample is the earliest one with timing: an
    /// untimed sample is never compared with the lead.
    fn earliest_timed(&self) -> Option<usize> {
        self.earliest_where(HeldTrack::front_is_timed)
    }

    fn earliest_where(&self, eligible: impl Fn(&HeldTrack) -> bool) -> Option<usize> {
        let mut best: Option<(usize, i64, Timescale)> = None;
        for (index, held) in self.tracks.iter().enumerate() {
            if !eligible(held) {
                continue;
            }
            let Some(key) = held.front_key() else {
                continue;
            };
            let earlier = best.is_none_or(|(_, best_key, best_scale)| {
                cmp_ticks(key, held.timescale, best_key, best_scale).is_lt()
            });
            if earlier {
                best = Some((index, key, held.timescale));
            }
        }
        best.map(|(index, _, _)| index)
    }

    fn safe_to_release(&self, candidate: usize) -> bool {
        let Some(key) = self.tracks[candidate].front_key() else {
            return false;
        };
        let scale = self.tracks[candidate].timescale;
        self.tracks.iter().enumerate().all(|(index, other)| {
            if index == candidate || other.is_queued() || !other.holds() {
                return true;
            }
            match other.watermark {
                Some(seen) => match cmp_ticks(seen, other.timescale, key, scale) {
                    core::cmp::Ordering::Greater => true,
                    core::cmp::Ordering::Equal => candidate < index,
                    core::cmp::Ordering::Less => false,
                },
                None => false,
            }
        })
    }

    fn release_one(&mut self, index: usize) -> Option<TrackId> {
        let held = &mut self.tracks[index];
        let sample = held.pop()?;
        let track = held.track;
        self.account(&sample, false);
        self.ready.push_back(MuxInput::Sample { track, sample });
        Some(track)
    }

    fn release_ready(&mut self) {
        while let Some(index) = self.earliest() {
            if !self.safe_to_release(index) {
                return;
            }
            if self.release_one(index).is_none() {
                return;
            }
        }
    }

    fn release_all(&mut self) {
        let order = self.order;
        for held in &mut self.tracks {
            held.promote_head(order);
        }
        while let Some(index) = self.earliest() {
            if self.release_one(index).is_none() {
                return;
            }
        }
    }

    fn over_limit(&self) -> bool {
        self.held_samples > self.limits.max_held_samples.get()
            || self.held_bytes > self.limits.max_held_bytes.get()
    }

    fn enforce_limits(&mut self) {
        while self.over_limit() {
            let order = self.order;
            let index = match self.earliest() {
                Some(index) => index,
                None => {
                    for held in &mut self.tracks {
                        held.promote_head(order);
                    }
                    match self.earliest() {
                        Some(index) => index,
                        None => return,
                    }
                }
            };
            let Some(track) = self.release_one(index) else {
                return;
            };
            self.degraded = self.degraded.saturating_add(1);
            self.damage = Some(
                Damage::new(DamageKind::LimitReached, Severity::Degraded, LIMIT_DAMAGE)
                    .with_location(
                        DamageLocation::new()
                            .with_track(track)
                            .with_ordinal(self.degraded),
                    ),
            );
            self.release_ready();
        }
    }

    /// The latest decode time any media track has sent since its last
    /// discontinuity, from timed samples only.
    fn latest(&self) -> Option<(i64, Timescale)> {
        let mut latest: Option<(i64, Timescale)> = None;
        for held in self.tracks.iter().filter(|held| held.media) {
            let Some(dts) = held.last_dts else {
                continue;
            };
            let later = latest
                .is_none_or(|(best, scale)| cmp_ticks(dts, held.timescale, best, scale).is_gt());
            if later {
                latest = Some((dts, held.timescale));
            }
        }
        latest
    }

    /// Whether the stream has advanced more than the caller's lead from
    /// `since` to `latest`.
    fn advanced_past_lead(&self, since: (i64, Timescale), latest: (i64, Timescale)) -> bool {
        let (latest, latest_scale) = latest;
        let (since, scale) = since;
        let latest = rescale_i64(latest, latest_scale, scale, Rounding::Floor);
        let lead = from_duration(self.limits.max_lead, scale, Rounding::Ceil);
        i128::from(latest) - i128::from(since) > i128::from(lead)
    }

    /// Give up on every track that holds the earliest timed sample back and
    /// has stayed silent while the stream advanced past the caller's lead. A
    /// track that is still sending is waited for, however far behind its
    /// samples run (a multiplex may carry one track well behind another):
    /// releasing ahead of it would leave its next samples behind those
    /// already released.
    fn enforce_lead(&mut self) {
        while let Some(candidate) = self.earliest_timed() {
            if self.safe_to_release(candidate) {
                return;
            }
            let (Some(key), Some(latest)) = (self.tracks[candidate].front_key(), self.latest())
            else {
                return;
            };
            let scale = self.tracks[candidate].timescale;
            let mut given_up = None;
            for index in 0..self.tracks.len() {
                let other = &self.tracks[index];
                if index == candidate || other.is_queued() || !other.holds() {
                    continue;
                }
                let behind = other
                    .watermark
                    .is_none_or(|seen| cmp_ticks(seen, other.timescale, key, scale).is_le());
                if !behind {
                    continue;
                }
                match other.silent_since {
                    None => self.tracks[index].silent_since = Some(latest),
                    Some(since) if self.advanced_past_lead(since, latest) => {
                        self.tracks[index].stalled = true;
                        given_up = Some(self.tracks[index].track);
                    }
                    Some(_) => {}
                }
            }
            let Some(track) = given_up else {
                return;
            };
            self.stalls = self.stalls.saturating_add(1);
            self.lead_damage = Some(
                Damage::new(DamageKind::LimitReached, Severity::Degraded, LEAD_DAMAGE)
                    .with_location(
                        DamageLocation::new()
                            .with_track(track)
                            .with_ordinal(self.stalls),
                    ),
            );
            self.release_ready();
        }
    }

    fn push_sample(&mut self, track: TrackId, sample: Sample) -> Result<()> {
        let index = self
            .index_of(track)
            .ok_or(Error::UnannouncedTrack { track })?;
        self.account(&sample, true);
        let order = self.order;
        self.tracks[index].push(order, sample);
        self.tracks[index].silent_since = self.latest();
        self.release_ready();
        self.enforce_lead();
        self.enforce_limits();
        Ok(())
    }
}

impl Stage for InterleaveStage {
    type In<'a> = MuxInput;
    type Out = MuxInput;
    type Error = Error;

    fn feed(&mut self, input: MuxInput, _now: Instant) -> Result<()> {
        match input {
            MuxInput::Track(spec) => {
                self.announce(&spec);
                self.ready.push_back(MuxInput::Track(spec));
            }
            MuxInput::Sample { track, sample } => {
                for sample in self.one_behind.push(track, sample).into_iter().flatten() {
                    self.push_sample(track, sample)?;
                }
            }
            MuxInput::TrackRemoved { track } => {
                for (sample_track, sample) in self.one_behind.discontinuity(Some(track)) {
                    self.push_sample(sample_track, sample)?;
                }
                self.release_all();
                if let Some(index) = self.index_of(track) {
                    self.tracks.remove(index);
                }
                self.ready.push_back(MuxInput::TrackRemoved { track });
            }
            MuxInput::Discontinuity { track } => {
                for (sample_track, sample) in self.one_behind.discontinuity(track) {
                    self.push_sample(sample_track, sample)?;
                }
                self.release_all();
                for held in &mut self.tracks {
                    held.silent_since = None;
                    if track.is_none_or(|named| named == held.track) {
                        held.watermark = None;
                        held.last_dts = None;
                        held.running = 0;
                    }
                }
                self.ready.push_back(MuxInput::Discontinuity { track });
            }
            MuxInput::Flush => {
                for (track, sample) in self.one_behind.finish() {
                    self.push_sample(track, sample)?;
                }
                self.release_all();
                self.ready.push_back(MuxInput::Flush);
            }
        }
        Ok(())
    }

    fn poll(&mut self) -> Option<MuxInput> {
        self.ready.pop_front()
    }

    fn finish(&mut self) -> Result<()> {
        for (track, sample) in self.one_behind.finish() {
            self.push_sample(track, sample)?;
        }
        self.release_all();
        Ok(())
    }
}

/// Embedded: 256 samples, a few seconds of one programme's tracks. Measured (#4834): exercised on a real fixture by the Embedded harness.
const INTERLEAVE_MAX_HELD_SAMPLES_EMBEDDED: core::num::NonZeroUsize = crate::units::non_zero(256);
/// Device: 512 samples, the origin's push interleave depth.
const INTERLEAVE_MAX_HELD_SAMPLES_DEVICE: core::num::NonZeroUsize = crate::units::non_zero(512);
/// Server: 512 samples, the origin's push interleave depth.
const INTERLEAVE_MAX_HELD_SAMPLES_SERVER: core::num::NonZeroUsize = crate::units::non_zero(512);
/// Headend: 65 536 samples, the packager's interleave depth.
const INTERLEAVE_MAX_HELD_SAMPLES_HEADEND: core::num::NonZeroUsize =
    crate::units::non_zero(1 << 16);
/// Embedded: 3 s, about what [`INTERLEAVE_MAX_HELD_SAMPLES_EMBEDDED`] holds of a
/// 25 frame/s video and 48 kHz AAC programme (72 samples a second).
const INTERLEAVE_MAX_LEAD_EMBEDDED: core::time::Duration = core::time::Duration::from_secs(3);
/// Device: 7 s, about what [`INTERLEAVE_MAX_HELD_SAMPLES_DEVICE`] holds of a
/// 25 frame/s video and 48 kHz AAC programme (72 samples a second).
const INTERLEAVE_MAX_LEAD_DEVICE: core::time::Duration = core::time::Duration::from_secs(7);
/// Server: 7 s, about what [`INTERLEAVE_MAX_HELD_SAMPLES_SERVER`] holds of a
/// 25 frame/s video and 48 kHz AAC programme (72 samples a second).
const INTERLEAVE_MAX_LEAD_SERVER: core::time::Duration = core::time::Duration::from_secs(7);
/// Headend: 900 s, about what [`INTERLEAVE_MAX_HELD_SAMPLES_HEADEND`] holds of
/// a 25 frame/s video and 48 kHz AAC programme (72 samples a second), so a
/// file whose tracks are stored apart still interleaves exactly.
const INTERLEAVE_MAX_LEAD_HEADEND: core::time::Duration = core::time::Duration::from_secs(900);
/// Every profile: the shared 4K unit ceiling, so one 4K access unit can be held (#4809).
const INTERLEAVE_MAX_HELD_BYTES: core::num::NonZeroUsize =
    crate::units::non_zero(broadcast_core::units::UNIT_BYTES_4K);

impl InterleaveLimits {
    /// The [`broadcast_core::Profile`] preset: every field is a documented constant of
    /// this module, replaceable through its `with_*` setter.
    #[must_use]
    pub const fn for_profile(profile: broadcast_core::Profile) -> Self {
        Self {
            max_held_samples: profile.select(
                INTERLEAVE_MAX_HELD_SAMPLES_EMBEDDED,
                INTERLEAVE_MAX_HELD_SAMPLES_DEVICE,
                INTERLEAVE_MAX_HELD_SAMPLES_SERVER,
                INTERLEAVE_MAX_HELD_SAMPLES_HEADEND,
            ),
            max_held_bytes: INTERLEAVE_MAX_HELD_BYTES,
            max_lead: profile.select(
                INTERLEAVE_MAX_LEAD_EMBEDDED,
                INTERLEAVE_MAX_LEAD_DEVICE,
                INTERLEAVE_MAX_LEAD_SERVER,
                INTERLEAVE_MAX_LEAD_HEADEND,
            ),
        }
    }

    /// Replace [`Self::max_held_samples`].
    #[must_use]
    pub const fn with_max_held_samples(
        mut self,
        max_held_samples: core::num::NonZeroUsize,
    ) -> Self {
        self.max_held_samples = max_held_samples;
        self
    }

    /// Replace [`Self::max_lead`].
    #[must_use]
    pub const fn with_max_lead(mut self, max_lead: core::time::Duration) -> Self {
        self.max_lead = max_lead;
        self
    }

    /// Replace [`Self::max_held_bytes`].
    #[must_use]
    pub const fn with_max_held_bytes(mut self, max_held_bytes: core::num::NonZeroUsize) -> Self {
        self.max_held_bytes = max_held_bytes;
        self
    }
}

#[cfg(test)]
mod interleave_limits_presets {
    use super::*;
    use broadcast_core::Profile;

    #[test]
    fn every_field_is_its_named_constant() {
        {
            let limits = InterleaveLimits::for_profile(Profile::Embedded);
            assert_eq!(
                limits.max_held_samples, INTERLEAVE_MAX_HELD_SAMPLES_EMBEDDED,
                "max_held_samples"
            );
            assert_eq!(limits.max_lead, INTERLEAVE_MAX_LEAD_EMBEDDED, "max_lead");
            assert_eq!(
                limits.max_held_bytes, INTERLEAVE_MAX_HELD_BYTES,
                "max_held_bytes"
            );
        }
        {
            let limits = InterleaveLimits::for_profile(Profile::Device);
            assert_eq!(
                limits.max_held_samples, INTERLEAVE_MAX_HELD_SAMPLES_DEVICE,
                "max_held_samples"
            );
            assert_eq!(limits.max_lead, INTERLEAVE_MAX_LEAD_DEVICE, "max_lead");
            assert_eq!(
                limits.max_held_bytes, INTERLEAVE_MAX_HELD_BYTES,
                "max_held_bytes"
            );
        }
        {
            let limits = InterleaveLimits::for_profile(Profile::Server);
            assert_eq!(
                limits.max_held_samples, INTERLEAVE_MAX_HELD_SAMPLES_SERVER,
                "max_held_samples"
            );
            assert_eq!(limits.max_lead, INTERLEAVE_MAX_LEAD_SERVER, "max_lead");
            assert_eq!(
                limits.max_held_bytes, INTERLEAVE_MAX_HELD_BYTES,
                "max_held_bytes"
            );
        }
        {
            let limits = InterleaveLimits::for_profile(Profile::Headend);
            assert_eq!(
                limits.max_held_samples, INTERLEAVE_MAX_HELD_SAMPLES_HEADEND,
                "max_held_samples"
            );
            assert_eq!(limits.max_lead, INTERLEAVE_MAX_LEAD_HEADEND, "max_lead");
            assert_eq!(
                limits.max_held_bytes, INTERLEAVE_MAX_HELD_BYTES,
                "max_held_bytes"
            );
        }
    }

    #[test]
    fn capacities_grow_with_the_profile() {
        let v = Profile::ALL.map(|p| InterleaveLimits::for_profile(p).max_held_samples);
        assert!(
            v.windows(2).all(|w| w[0] <= w[1]),
            "max_held_samples: {v:?}"
        );
        let v = Profile::ALL.map(|p| InterleaveLimits::for_profile(p).max_held_bytes);
        assert!(v.windows(2).all(|w| w[0] <= w[1]), "max_held_bytes: {v:?}");
        let v = Profile::ALL.map(|p| InterleaveLimits::for_profile(p).max_lead);
        assert!(v.windows(2).all(|w| w[0] <= w[1]), "max_lead: {v:?}");
    }

    #[test]
    fn each_setter_changes_only_its_field() {
        {
            let base = InterleaveLimits::for_profile(Profile::Server);
            let value = crate::units::non_zero(1);
            let changed = base.with_max_held_samples(value);
            assert_eq!(changed.max_held_samples, value);
            assert_eq!(
                changed.max_held_bytes, base.max_held_bytes,
                "max_held_bytes"
            );
        }
        {
            let base = InterleaveLimits::for_profile(Profile::Server);
            let value = crate::units::non_zero(1);
            let changed = base.with_max_held_bytes(value);
            assert_eq!(changed.max_held_bytes, value);
            assert_eq!(
                changed.max_held_samples, base.max_held_samples,
                "max_held_samples"
            );
        }
        {
            let base = InterleaveLimits::for_profile(Profile::Server);
            let value = core::time::Duration::from_millis(1);
            let changed = base.with_max_lead(value);
            assert_eq!(changed.max_lead, value);
            assert_eq!(
                (changed.max_held_samples, changed.max_held_bytes),
                (base.max_held_samples, base.max_held_bytes),
                "count limits"
            );
        }
    }
}
