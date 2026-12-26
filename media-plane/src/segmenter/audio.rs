//! Split-mux audio followers (issue #1428 slice 2b).
//!
//! Each audio rendition is its own fMP4 timeline: an audio-only
//! [`LlHlsSegmenter`] in follower mode cuts where the video leader cut, so
//! both playlists share media sequence numbers, and writes into the
//! rendition's sibling `Trunk`. All renditions share one timeline origin, the
//! start of the leader's first segment, so the `tfdt` of audio and video
//! segments with the same sequence number agree to within one audio frame.
//!
//! A leader segment in which the audio track has no sample starting is
//! published as an empty segment, which the origin renders as `EXT-X-GAP`
//! (RFC 8216bis §4.4.4.7: the segment's media is unavailable and clients
//! must not request it), so the sequence numbers of both playlists stay
//! contiguous and aligned.
//!
//! The leader hands out each part boundary as it closes, and a follower cuts
//! the matching audio part as soon as its audio reaches the next boundary, so
//! an audio playlist's live edge trails the video's by at most one part
//! (RFC 8216bis §4.4.4.9: renditions carry matching media sequence numbers and
//! parts).
//!
//! Where the source's timeline breaks, the leader goes on with its own
//! (`Turn`). A follower reads the boundaries and the audio after the break on
//! the leader's timeline, so each segment holds the audio of the leader's
//! segment with the same number, whichever way the source's clock went and
//! whichever track brings the break first.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::sync::Arc;
use std::time::Duration;

use broadcast_core::damage::{Damage, DamageKind, Severity};
use broadcast_core::ids::TrackId;
use broadcast_core::stage;
use broadcast_core::timescale::{Rounding, Timescale, cmp_ticks, rescale_i64};
use transmux::audio_profile::AudioTrackSelector;
use transmux::ll_hls::{LlHlsSegmenter, PartCutReady, PartInfo, SegmentInfo};
use transmux::pipeline::{Sample, TrackSpec};

use crate::ids::SegmentSeq;
use crate::publish_queue::{PendingPublish, drain_publish_queue, part_entry};
use crate::trunk::{SegmentEntry, SegmentWriter, Trunk};
use broadcast_core::units::MILLIS_PER_SEC;

/// The caller's bounds of one [`AudioFollower`].
///
/// The library supplies no value for any field:
///
/// ```compile_fail
/// let _ = media_plane::segmenter::audio::AudioFollowerLimits::default();
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct AudioFollowerLimits {
    /// Leader part boundaries a follower may hold back waiting for its audio
    /// to catch up with the boundary before it applies them regardless (an
    /// audio track that went silent must not stall its playlist forever).
    pub max_queued_cuts: usize,
    /// Audio samples buffered before the first leader cut fixes the shared
    /// origin; older ones are dropped.
    pub max_held_samples: usize,
    /// The pending-publish queue's bounds.
    pub publish: crate::publish_queue::PublishQueueLimits,
    /// What the follower's segmenter may hold un-cut.
    pub pending: transmux::segmenter::PendingLimits,
}

/// Leader part durations keyed by their 1-based media sequence number, used
/// to size the follower's gap placeholders without holding leader samples.
pub type LeaderDurations = BTreeMap<u32, Duration>;

/// Maps each rendition to the source audio track its selector names.
/// Returns `(rendition index, source spec)` pairs; renditions whose selector
/// matches nothing (yet) are skipped with a warning, as is a track already
/// claimed by an earlier rendition. An empty result also when mapping every
/// muxable track would leave the leader with nothing to anchor on.
pub fn resolve_sources(
    route: &str,
    selectors: &[AudioTrackSelector],
    tracks: &[TrackSpec],
) -> Vec<(usize, TrackSpec)> {
    if selectors.is_empty() {
        return Vec::new();
    }
    let audio: Vec<&TrackSpec> = tracks
        .iter()
        .filter(|t| !t.config.is_video() && t.config.is_muxable_in_bmff())
        .collect();
    let mut mapped: Vec<(usize, TrackSpec)> = Vec::new();
    for (rendition, selector) in selectors.iter().enumerate() {
        let found = selector
            .position(audio.iter().map(|t| t.track_id))
            .map(|n| audio[n]);
        match found {
            Some(spec) if mapped.iter().any(|(_, m)| m.track_id == spec.track_id) => {
                tracing::warn!(
                    route,
                    rendition,
                    "audio rendition selector names a track another rendition already uses; ignoring"
                );
            }
            Some(spec) => mapped.push((rendition, spec.clone())),
            None => tracing::warn!(
                route,
                rendition,
                selector = %selector,
                "no audio track matches this rendition's selector; ignoring until one appears"
            ),
        }
    }
    let muxable = tracks
        .iter()
        .filter(|t| t.config.is_muxable_in_bmff())
        .count();
    if mapped.len() >= muxable {
        tracing::warn!(
            route,
            "every muxable track is mapped to an audio rendition, leaving the primary playlist \
             nothing to anchor on; serving the program muxed"
        );
        return Vec::new();
    }
    mapped
}

/// The tracks the primary (leader) playlist keeps: every fMP4-muxable track
/// except those mapped to a separate rendition.
pub fn leader_tracks(tracks: &[TrackSpec], mapped: &[(usize, TrackSpec)]) -> Vec<TrackSpec> {
    tracks
        .iter()
        .filter(|t| t.config.is_muxable_in_bmff())
        .filter(|t| !mapped.iter().any(|(_, m)| m.track_id == t.track_id))
        .cloned()
        .collect()
}

/// A break in the source's timeline: the leader's segment `seq` starts at
/// `source` on the source's new timeline and at `decode` on the leader's own.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Turn {
    pub(crate) seq: u32,
    pub(crate) source: (i64, Timescale),
    pub(crate) decode: (i64, Timescale),
}

/// One separate audio rendition being segmented.
pub struct AudioFollower {
    /// The source audio track whose samples this rendition segments.
    pub source_track_id: TrackId,
    seg: LlHlsSegmenter,
    writer: SegmentWriter,
    now: stage::Instant,
    pending: VecDeque<PendingPublish>,
    pending_since: Option<stage::Instant>,
    held: VecDeque<Sample>,
    origin: Option<(i64, broadcast_core::timescale::Timescale)>,
    timescale: broadcast_core::timescale::Timescale,
    cuts: VecDeque<PartCutReady>,
    newest_dts: Option<i64>,
    next_seq: u32,
    next_timeline_ns: u64,
    first_discontinuous: bool,
    breaks: BTreeSet<u32>,
    turns: VecDeque<Turn>,
    /// The last one of `turns` that the audio has passed.
    turned: Option<Turn>,
    /// Where the last sample ends on the source's timeline, and when it came.
    source_end: Option<(i64, stage::Instant)>,
    /// Audio past a jump that the leader has not told of yet.
    ahead: VecDeque<Sample>,
    jump: Option<transmux::TimelineJumpConfig>,
    /// Where the leader's timeline starts.
    start: Duration,
    target_duration: Duration,
    part_target: Duration,
    /// The leader's own part target, once it has handed one over: a follower
    /// part spans the leader part it is cut at.
    leader_part_target: Option<Duration>,
    /// The audio frame duration (ticks) of the first sample that carried one.
    frame_ticks: Option<u32>,
    /// The part target last handed out.
    sized_target: Option<Duration>,
    init: Option<Vec<u8>>,
    part_target_event: Option<Duration>,
    rendition: Option<usize>,
    limits: AudioFollowerLimits,
    damage: Vec<Damage>,
}

fn part_target_for_frame_ms(
    part_target: Duration,
    frame_ticks: u32,
    timescale: broadcast_core::timescale::Timescale,
) -> Option<u32> {
    if frame_ticks == 0 {
        return None;
    }
    let ticks = u128::from(frame_ticks);
    let scale = u128::from(timescale.get());
    let target_ticks = part_target.as_millis() * scale;
    let frames = target_ticks
        .div_ceil(ticks * (MILLIS_PER_SEC as u128))
        .max(1);
    let millis = (frames * ticks * (MILLIS_PER_SEC as u128)).div_ceil(scale);
    u32::try_from(millis).ok()
}

impl AudioFollower {
    pub(crate) fn set_now(&mut self, now: stage::Instant) {
        self.now = now;
    }

    /// Build a follower for `spec` that publishes into the sibling `trunk`; `None`
    /// when the trunk's segment writer is already taken or the segmenter cannot be built.
    pub fn try_new(
        spec: &TrackSpec,
        trunk: &Arc<Trunk>,
        target_duration: Duration,
        part_target: Duration,
        limits: AudioFollowerLimits,
        now: stage::Instant,
    ) -> Option<Self> {
        let writer = trunk.segment_writer()?;
        let next_seq = writer.next_sequence_number().value();
        let seg = match LlHlsSegmenter::with_part_target_at(
            vec![spec.clone()],
            transmux::VIDEO_CLOCK_TIMESCALE,
            target_duration,
            part_target,
            next_seq,
            next_seq,
            limits.pending,
        ) {
            Ok(seg) => seg,
            Err(e) => {
                tracing::warn!(error = %e, "audio follower segmenter build failed");
                return None;
            }
        };
        let init = match seg.init_segment() {
            Ok(init) => init,
            Err(e) => {
                tracing::warn!(error = %e, "audio follower init segment build failed");
                return None;
            }
        };
        Some(Self {
            source_track_id: spec.track_id,
            seg,
            writer,
            now,
            pending: VecDeque::new(),
            pending_since: None,
            held: VecDeque::new(),
            origin: None,
            timescale: spec.timescale,
            cuts: VecDeque::new(),
            newest_dts: None,
            next_seq,
            next_timeline_ns: 0,
            first_discontinuous: false,
            breaks: BTreeSet::new(),
            turns: VecDeque::new(),
            turned: None,
            source_end: None,
            ahead: VecDeque::new(),
            jump: None,
            start: Duration::ZERO,
            target_duration,
            part_target,
            leader_part_target: None,
            frame_ticks: None,
            sized_target: None,
            init: Some(init),
            part_target_event: None,
            rendition: None,
            limits,
            damage: Vec::new(),
        })
    }

    /// Tags the follower with the index of the declared rendition it serves.
    #[must_use]
    pub fn with_rendition(mut self, rendition: usize) -> Self {
        self.rendition = Some(rendition);
        self
    }

    /// The declared rendition this follower serves, when the host tagged it.
    pub fn rendition(&self) -> Option<usize> {
        self.rendition
    }

    /// Losses this follower suffered, in the workspace's one damage vocabulary.
    pub fn take_damage(&mut self) -> Vec<Damage> {
        std::mem::take(&mut self.damage)
    }

    fn report(&mut self, kind: DamageKind, what: &'static str) {
        self.damage
            .push(Damage::new(kind, Severity::Degraded, what));
    }

    /// The follower's init segment, once: the host serves it for the rendition.
    pub fn take_init(&mut self) -> Option<Vec<u8>> {
        self.init.take()
    }

    /// The part target the rendition's origin should advertise, after the
    /// first sample fixed the frame duration, and again when the leader's own
    /// part target turns out longer than the one this follower was built with.
    pub fn take_part_target(&mut self) -> Option<Duration> {
        self.part_target_event.take()
    }

    /// The leader's part target, which its parts stay within. A follower part
    /// spans the leader part it is cut at, so the follower states whole audio
    /// frames covering the longer of this and its own configured target
    /// (RFC 8216bis section 4.4.4.9: a part lasts at most the Part Target
    /// Duration its playlist states). The leader hands its target over with its
    /// first part boundary, before the follower publishes any part.
    pub fn set_leader_part_target(&mut self, part_target: Duration) {
        if self.leader_part_target != Some(part_target) {
            self.leader_part_target = Some(part_target);
            self.size_part_target();
        }
    }

    fn note_frame(&mut self, sample: &Sample) {
        if self.frame_ticks.is_some() {
            return;
        }
        let Some(frame_ticks) = sample.timing.and_then(|t| t.duration()) else {
            return;
        };
        self.frame_ticks = Some(frame_ticks);
        self.size_part_target();
    }

    fn size_part_target(&mut self) {
        let Some(frame_ticks) = self.frame_ticks else {
            return;
        };
        let basis = self
            .leader_part_target
            .map_or(self.part_target, |leader| leader.max(self.part_target));
        let Some(ms) = part_target_for_frame_ms(basis, frame_ticks, self.timescale) else {
            return;
        };
        let target = Duration::from_millis(u64::from(ms));
        if self.sized_target != Some(target) {
            self.sized_target = Some(target);
            self.part_target_event = Some(target);
        }
    }

    /// Anchors this rendition's fMP4 timeline at `start` (elapsed time since
    /// the programme's epoch); the next part is marked discontinuous.
    pub fn set_start_time(&mut self, start: Duration) {
        self.start = start;
        self.seg.set_start_time(start);
        self.next_timeline_ns = u64::try_from(start.as_nanos()).unwrap_or(u64::MAX);
        self.first_discontinuous = true;
    }

    /// The leader marked its segment `seq` discontinuous: the rendition's
    /// segment of the same number is marked too (RFC 8216bis section 6.2.4:
    /// matching discontinuities in every rendition).
    pub(crate) fn mark_discontinuous(&mut self, seq: u32) {
        self.breaks.insert(seq);
    }

    pub(crate) fn set_timeline_jump(&mut self, jump: Option<transmux::TimelineJumpConfig>) {
        self.jump = jump;
    }

    /// The source's timeline breaks in front of the leader's segment
    /// `turn.seq`.
    pub(crate) fn turn(&mut self, turn: Turn) {
        self.turns.push_back(turn);
        if self.turns.len() > self.limits.max_queued_cuts.max(1) {
            self.turns.pop_front();
        }
        for sample in std::mem::take(&mut self.ahead) {
            self.place(sample);
        }
    }

    /// The ticks of `timescale` from the source's timeline after `turn` to the
    /// one that the rendition's first segment started on.
    fn shift(&self, turn: Option<Turn>, timescale: Timescale) -> i64 {
        let (Some(turn), Some(origin)) = (turn, self.origin) else {
            return 0;
        };
        let ticks = |(at, from)| rescale_i64(at, from, timescale, Rounding::Nearest);
        let start = i64::try_from(self.start.as_nanos()).unwrap_or(i64::MAX);
        ticks(origin)
            .saturating_add(ticks(turn.decode))
            .saturating_sub(ticks((start, Timescale::NANOS)))
            .saturating_sub(ticks(turn.source))
    }

    /// `cut` on the timeline that the rendition's first segment started on.
    fn in_step(&self, cut: PartCutReady) -> PartCutReady {
        let before = |t: &&Turn| u64::from(t.seq) <= cut.msn.value();
        let turn = self.turns.iter().rev().find(before).copied();
        let start_dts = cut
            .start_dts
            .saturating_add(self.shift(turn, cut.timescale));
        PartCutReady { start_dts, ..cut }
    }

    /// The break the audio passes with a sample at `dts`: the new timeline that
    /// it is nearer to than to its own.
    fn turn_at(&self, dts: i64) -> Option<Turn> {
        let (end, _) = self.source_end?;
        let passed = self.turned.map_or(0, |t| t.seq);
        let source = |t: &Turn| {
            let (at, from) = t.source;
            rescale_i64(at, from, self.timescale, Rounding::Nearest).abs_diff(dts)
        };
        self.turns
            .iter()
            .filter(|t| t.seq > passed && source(t) < end.abs_diff(dts))
            .min_by_key(|t| source(t))
            .copied()
    }

    /// Whether the audio jumps with a sample at `dts`, by the rule the leader's
    /// jumps are found with, and no known break explains it.
    fn jumps_alone(&self, dts: i64) -> bool {
        let (Some(jump), Some((end, came))) = (self.jump, self.source_end) else {
            return false;
        };
        let step = Duration::from_nanos(
            u64::try_from(rescale_i64(
                i64::try_from(end.abs_diff(dts)).unwrap_or(i64::MAX),
                self.timescale,
                Timescale::NANOS,
                Rounding::Nearest,
            ))
            .unwrap_or(0),
        );
        let limit = if dts < end {
            jump.backward
        } else {
            let elapsed = self.now.saturating_duration_since(came);
            jump.forward_slack.saturating_add(elapsed)
        };
        step > limit && self.turn_at(dts).is_none()
    }

    /// Whether a sample at `dts` goes on where the held ones end, and not
    /// where the audio was before them.
    fn is_ahead(&self, dts: i64) -> bool {
        let held = self.ahead.back().and_then(|s| s.timing);
        let held = held.and_then(|t| Some(t.dts()? + i64::from(t.duration().unwrap_or(0))));
        match (held, self.source_end) {
            (Some(held), Some((end, _))) => held.abs_diff(dts) <= end.abs_diff(dts),
            _ => self.jumps_alone(dts),
        }
    }

    /// Whether the leader has played on past the place where the audio jumps:
    /// it does not jump there.
    fn leader_played_on(&self) -> bool {
        let (Some(jump), Some((end, _)), Some(cut)) =
            (self.jump, self.source_end, self.cuts.back())
        else {
            return false;
        };
        let cut = self.in_step(*cut);
        let end = end.saturating_add(self.shift(self.turned, self.timescale));
        let margin = i64::try_from(jump.backward.as_nanos()).unwrap_or(i64::MAX);
        let margin = rescale_i64(margin, Timescale::NANOS, cut.timescale, Rounding::Nearest);
        cmp_ticks(
            cut.start_dts.saturating_sub(margin),
            cut.timescale,
            end,
            self.timescale,
        )
        .is_ge()
    }

    fn place(&mut self, sample: Sample) {
        let dts = sample.timing.and_then(|t| t.dts());
        let waits = dts.is_some_and(|dts| self.is_ahead(dts));
        self.ahead.push_back(sample);
        if !waits || self.ahead.len() > self.limits.max_held_samples || self.leader_played_on() {
            self.release_ahead();
        }
    }

    /// The leader does not jump where the audio does: audio whose clock goes
    /// back goes on where it was, audio whose clock goes ahead leaves a gap.
    fn release_ahead(&mut self) {
        let first = self.ahead.front().and_then(|s| s.timing);
        if let (Some(dts), Some((end, _)), Some(origin)) =
            (first.and_then(|t| t.dts()), self.source_end, self.origin)
            && dts < end
            && self.jumps_alone(dts)
        {
            let nanos = |(at, from)| rescale_i64(at, from, Timescale::NANOS, Rounding::Nearest);
            let start = i64::try_from(self.start.as_nanos()).unwrap_or(i64::MAX);
            let end = end.saturating_add(self.shift(self.turned, self.timescale));
            let decode = nanos((end, self.timescale)).saturating_sub(nanos(origin));
            self.turned = Some(Turn {
                seq: self.turned.map_or(0, |t| t.seq),
                source: (dts, self.timescale),
                decode: (decode.saturating_add(start), Timescale::NANOS),
            });
            self.source_end = None;
        }
        for sample in std::mem::take(&mut self.ahead) {
            self.push_in_step(sample);
        }
    }

    fn push_in_step(&mut self, mut sample: Sample) {
        if let Some(timing) = sample.timing.as_mut()
            && let Some(dts) = timing.dts()
        {
            self.turned = self.turn_at(dts).or(self.turned);
            let lasts = i64::from(timing.duration().unwrap_or(0));
            self.source_end = Some((dts.saturating_add(lasts), self.now));
            timing.shift(self.shift(self.turned, self.timescale));
        }
        if !self.precedes_origin(&sample) {
            self.push_now(sample);
        }
    }

    /// Feeds one source audio sample. Samples before the shared origin are
    /// ignored; before the first cut they are held up to the caller's
    /// `max_held_samples`, with a `Damage` report on overflow.
    pub fn push(&mut self, sample: Sample, leaders: &LeaderDurations) {
        self.note_frame(&sample);
        if self.origin.is_none() {
            if self.held.len() >= self.limits.max_held_samples {
                self.held.pop_front();
                self.report(
                    DamageKind::LimitReached,
                    "audio follower held samples before the first cut",
                );
            }
            self.held.push_back(sample);
            return;
        }
        self.place(sample);
        self.release_cuts(false);
        self.publish_ready(leaders);
    }

    fn precedes_origin(&self, sample: &Sample) -> bool {
        match (self.origin, sample.timing.and_then(|t| t.dts())) {
            (Some((origin, origin_ts)), Some(dts)) => {
                cmp_ticks(dts, self.timescale, origin, origin_ts).is_lt()
            }
            _ => false,
        }
    }

    fn push_now(&mut self, sample: Sample) {
        if let Some(dts) = sample.timing.and_then(|t| t.dts()) {
            self.newest_dts = Some(self.newest_dts.map_or(dts, |n| n.max(dts)));
        }
        if let Err(e) = self.seg.push(self.source_track_id, sample) {
            self.report(DamageKind::MediaUnitDropped, "audio follower sample push");
            tracing::warn!(error = %e, "audio follower push failed");
        }
    }

    /// Applies part boundaries the leader has just cut, cutting matching
    /// audio parts as soon as the audio reaches each boundary.
    pub fn on_part_cuts(&mut self, cuts: Vec<PartCutReady>, leaders: &LeaderDurations) {
        self.cuts.extend(cuts);
        self.release_cuts(false);
        self.publish_ready(leaders);
    }

    fn caught_up(&self, cut: &PartCutReady) -> bool {
        self.newest_dts
            .is_some_and(|d| cmp_ticks(d, self.timescale, cut.start_dts, cut.timescale).is_ge())
    }

    /// Applies queued leader boundaries once the audio has reached them, so a
    /// segment is never closed before the audio it will contain has arrived.
    fn release_cuts(&mut self, force: bool) {
        while let Some(cut) = self.cuts.front().map(|cut| self.in_step(*cut)) {
            let ready = force
                || self.origin.is_none()
                || self.caught_up(&cut)
                || self.cuts.len() > self.limits.max_queued_cuts;
            if !ready {
                return;
            }
            self.cuts.pop_front();
            self.follow(&cut);
        }
    }

    /// The first leader boundary fixes the shared origin and puts the
    /// segmenter in follower mode before any sample reaches it, so it never
    /// cuts on its own.
    fn follow(&mut self, cut: &PartCutReady) {
        let first = self.origin.is_none();
        if first {
            self.next_seq = u32::try_from(cut.msn.value()).unwrap_or(u32::MAX);
            self.origin = Some((cut.start_dts, cut.timescale));
            self.seg.set_timeline_origin(cut.start_dts, cut.timescale);
        }
        let opens = |t: &Turn| u64::from(t.seq) == cut.msn.value();
        if !first && cut.part_index.value() == 0 && self.turns.iter().any(opens) {
            self.seg.reanchor_next_segment();
        }
        if let Err(e) = self
            .seg
            .follow_part(cut.msn, cut.part_index, cut.start_dts, cut.timescale)
        {
            self.report(DamageKind::TimelineRepaired, "audio follower leader cut");
            tracing::warn!(error = %e, "audio follower follow_part failed");
        }
        if first {
            for sample in std::mem::take(&mut self.held) {
                self.place(sample);
            }
        }
    }

    /// Close the trailing segment at end of stream and pad the playlist with
    /// gaps up to the leader's last segment.
    pub fn finish(&mut self, leaders: &LeaderDurations) {
        self.release_ahead();
        self.release_cuts(true);
        if let Err(e) = self.seg.flush() {
            tracing::warn!(error = %e, "audio follower flush failed");
        }
        self.publish_ready(leaders);
        if self.origin.is_some()
            && let Some(last) = leaders.keys().next_back().copied()
        {
            self.fill_gaps(last.saturating_add(1), leaders);
        }
        self.drain();
    }

    fn publish_ready(&mut self, leaders: &LeaderDurations) {
        let mut parts: VecDeque<PartInfo> = self.seg.take_ready_parts().into();
        let segments = self.seg.take_ready_segments();
        for SegmentInfo {
            bytes,
            duration,
            segment_seq,
            ..
        } in segments
        {
            self.fill_gaps(segment_seq, leaders);
            while parts.front().is_some_and(|p| p.segment_seq <= segment_seq) {
                if let Some(part) = parts.pop_front() {
                    self.queue_part(part);
                }
            }
            self.queue_segment(bytes, segment_seq, duration);
            self.next_seq = segment_seq.saturating_add(1);
        }
        for part in parts {
            self.queue_part(part);
        }
        self.drain();
    }

    fn fill_gaps(&mut self, upto: u32, leaders: &LeaderDurations) {
        for seq in self.next_seq..upto {
            let duration = leaders.get(&seq).copied().unwrap_or(self.target_duration);
            self.queue_segment(Vec::new(), seq, duration);
        }
        self.next_seq = self.next_seq.max(upto);
    }

    fn queue_part(&mut self, part: PartInfo) {
        let discontinuous = part.part_index.value() == 0 && self.breaks.contains(&part.segment_seq);
        self.pending.push_back(PendingPublish::Part(
            part_entry(part).with_discontinuous(discontinuous),
        ));
    }

    fn queue_segment(&mut self, bytes: Vec<u8>, seq: u32, duration: Duration) {
        let start_ns = self.next_timeline_ns;
        self.next_timeline_ns = self
            .next_timeline_ns
            .saturating_add(u64::try_from(duration.as_nanos()).unwrap_or(u64::MAX));
        let discontinuous =
            self.breaks.remove(&seq) | std::mem::take(&mut self.first_discontinuous);
        self.pending
            .push_back(PendingPublish::Segment(SegmentEntry::new(
                bytes,
                SegmentSeq::new(seq),
                duration,
                stage::Instant::from_nanos(start_ns),
                discontinuous,
            )));
    }

    fn drain(&mut self) {
        drain_publish_queue(
            &mut self.writer,
            &mut self.pending,
            &mut self.pending_since,
            self.limits.publish,
            self.now,
        );
    }
}

#[cfg(test)]
const TEST_MAX_QUEUED_CUTS: usize = 16;
#[cfg(test)]
const TEST_MAX_HELD_SAMPLES: usize = 8192;

#[cfg(test)]
fn test_limits() -> AudioFollowerLimits {
    AudioFollowerLimits {
        max_queued_cuts: TEST_MAX_QUEUED_CUTS,
        max_held_samples: TEST_MAX_HELD_SAMPLES,
        publish: crate::publish_queue::test_publish_limits(),
        pending: test_harness::pending_limits(),
    }
}

#[cfg(test)]
mod part_target_tests {
    use super::part_target_for_frame_ms;

    use std::time::Duration;
    use test_harness::values::timescale;

    /// Whole milliseconds as the part target the follower is configured with.
    fn ms(v: u64) -> Duration {
        Duration::from_millis(v)
    }

    #[test]
    fn rounds_up_to_whole_frames() {
        assert_eq!(
            part_target_for_frame_ms(ms(200), 1536, timescale(48_000)),
            Some(224)
        );
        assert_eq!(
            part_target_for_frame_ms(ms(200), 1024, timescale(48_000)),
            Some(214)
        );
        assert_eq!(
            part_target_for_frame_ms(ms(200), 960, timescale(48_000)),
            Some(200)
        );
        assert_eq!(
            part_target_for_frame_ms(ms(10), 1536, timescale(48_000)),
            Some(32)
        );
        assert_eq!(
            part_target_for_frame_ms(ms(200), 0, timescale(48_000)),
            None
        );
    }
}

#[cfg(test)]
mod follower_tests {
    use super::*;
    use crate::trunk::TrunkConfig;
    use crate::ts_session::test_support::{track_spec, trunk_config};
    use broadcast_hls::PartIndex;

    fn trunk() -> Arc<Trunk> {
        Trunk::new(trunk_config())
    }

    /// A follower no leader boundary ever anchored has no timeline to pad: at
    /// the end of the stream it publishes nothing, rather than one empty
    /// segment for every segment number the leader has reached (a rendition
    /// that joins at the end of a long stream asked for the whole history).
    #[test]
    fn an_unanchored_follower_does_not_pad_the_leaders_whole_history() {
        const LEADER_SEQ: u32 = 100_000;
        let trunk = trunk();
        let spec = track_spec(TrackId::new(2));
        let mut follower = AudioFollower::try_new(
            &spec,
            &trunk,
            Duration::from_secs(4),
            Duration::from_millis(500),
            test_limits(),
            stage::Instant::ZERO,
        )
        .expect("follower");
        let mut leaders = LeaderDurations::new();
        leaders.insert(LEADER_SEQ, Duration::from_secs(4));
        follower.finish(&leaders);
        assert_eq!(
            follower.writer.next_sequence_number().value(),
            1,
            "no segment was published for an unanchored follower"
        );
    }

    /// Audio of a second a sample, on a clock of seconds, behind a leader that
    /// has cut its first segment at zero.
    fn following(limits: AudioFollowerLimits) -> (AudioFollower, TrackSpec) {
        let mut spec = track_spec(TrackId::new(2));
        spec.timescale = test_harness::values::timescale(1);
        let mut follower = AudioFollower::try_new(
            &spec,
            &trunk(),
            Duration::from_secs(4),
            Duration::from_secs(1),
            limits,
            stage::Instant::ZERO,
        )
        .expect("follower");
        let jump = transmux::TimelineJumpConfig::for_profile(broadcast_core::Profile::Server);
        follower.set_timeline_jump(Some(jump));
        let first = PartCutReady {
            msn: broadcast_hls::MediaSequence::new(1),
            part_index: PartIndex::ZERO,
            start_dts: 0,
            timescale: spec.timescale,
        };
        follower.on_part_cuts(vec![first], &LeaderDurations::new());
        (follower, spec)
    }

    fn second(at: i64) -> Sample {
        Sample::new(vec![0; 4], Some(at), Some(at), Some(1), true).expect("timing")
    }

    /// Audio past a jump that the leader never tells of is held to the caller's
    /// bound, and no further.
    #[test]
    fn audio_ahead_of_the_leader_is_held_to_the_bound() {
        let bound = 3;
        let limits = AudioFollowerLimits {
            max_held_samples: bound,
            ..test_limits()
        };
        let (mut follower, _) = following(limits);
        follower.push(second(0), &LeaderDurations::new());
        for (held, at) in (1_000..).take(bound).enumerate() {
            follower.push(second(at), &LeaderDurations::new());
            assert_eq!(follower.ahead.len(), held + 1);
        }
        follower.push(second(1_000 + 3), &LeaderDurations::new());
        assert!(follower.ahead.is_empty());
    }

    /// What follows held audio is held behind it, however long the leader takes
    /// to come to the jump.
    #[test]
    fn audio_after_the_held_one_does_not_overtake_it() {
        let (mut follower, _) = following(test_limits());
        follower.push(second(0), &LeaderDurations::new());
        follower.push(second(1_000), &LeaderDurations::new());
        follower.set_now(stage::Instant::from_millis(2_000_000));
        follower.push(second(1_001), &LeaderDurations::new());
        assert_eq!(follower.ahead.len(), 2);
    }

    /// A source that keeps breaking its clock leaves a bounded number of breaks
    /// with a rendition whose audio never passes them.
    #[test]
    fn the_breaks_kept_are_bounded() {
        let (mut follower, spec) = following(test_limits());
        for seq in 2..1_000 {
            follower.turn(Turn {
                seq,
                source: (0, spec.timescale),
                decode: (i64::from(seq), spec.timescale),
            });
        }
        assert_eq!(follower.turns.len(), TEST_MAX_QUEUED_CUTS);
        assert_eq!(follower.turns.back().map(|t| t.seq), Some(999));
    }

    /// The init segment is handed out once, for the host to serve, and a
    /// second follower over the same sibling trunk is refused because the
    /// trunk's segment writer is already claimed.
    #[test]
    fn the_init_is_handed_out_once_and_a_trunk_has_one_follower() {
        let trunk = trunk();
        let spec = track_spec(TrackId::new(2));
        let mut follower = AudioFollower::try_new(
            &spec,
            &trunk,
            Duration::from_secs(4),
            Duration::from_millis(500),
            test_limits(),
            stage::Instant::ZERO,
        )
        .expect("follower");
        assert!(follower.take_init().is_some_and(|init| !init.is_empty()));
        assert!(follower.take_init().is_none());
        assert!(
            AudioFollower::try_new(
                &spec,
                &trunk,
                Duration::from_secs(4),
                Duration::from_millis(500),
                test_limits(),
                stage::Instant::ZERO
            )
            .is_none()
        );
    }

    fn ts_90k() -> broadcast_core::timescale::Timescale {
        broadcast_core::timescale::Timescale::try_new(90_000).expect("non-zero timescale")
    }

    fn frame(dts: i64) -> Sample {
        Sample::new(vec![0u8; 8], Some(dts), Some(dts), Some(3_000), false).expect("valid timing")
    }

    fn cut_part(msn: u64, part: u32, start_dts: i64) -> PartCutReady {
        PartCutReady {
            msn: broadcast_hls::MediaSequence::new(msn),
            part_index: broadcast_hls::PartIndex::new(part),
            start_dts,
            timescale: ts_90k(),
        }
    }

    fn cut(msn: u64, start_dts: i64) -> PartCutReady {
        cut_part(msn, 0, start_dts)
    }

    fn follower() -> (Arc<Trunk>, AudioFollower) {
        let trunk = trunk();
        let follower = AudioFollower::try_new(
            &track_spec(TrackId::new(2)),
            &trunk,
            Duration::from_secs(1),
            Duration::from_millis(250),
            test_limits(),
            stage::Instant::ZERO,
        )
        .expect("follower");
        (trunk, follower)
    }

    #[test]
    fn rendition_tag_round_trips() {
        let (_trunk, follower) = follower();
        assert_eq!(follower.rendition(), None);
        assert_eq!(follower.with_rendition(3).rendition(), Some(3));
    }

    #[test]
    fn part_target_is_sized_once_from_the_first_sample() {
        let (_trunk, mut follower) = follower();
        assert!(follower.take_part_target().is_none());
        follower.push(frame(0), &LeaderDurations::new());
        let target = follower.take_part_target().expect("sized target");
        assert_ne!(target, Duration::ZERO);
        assert!(follower.take_part_target().is_none(), "handed out once");
    }

    /// #4982: the leader raised its part target past the follower's own (a
    /// reorder group longer than the configured target), so its parts, and
    /// the follower parts cut at them, outlast the follower's frame-rounded
    /// target. The follower states whole frames covering the leader's target.
    #[test]
    fn part_target_covers_the_leaders_longer_one() {
        let (_trunk, mut follower) = follower();
        follower.push(frame(0), &LeaderDurations::new());
        assert_eq!(
            follower.take_part_target(),
            Some(Duration::from_millis(267))
        );
        follower.set_leader_part_target(Duration::from_millis(400));
        assert_eq!(
            follower.take_part_target(),
            Some(Duration::from_millis(400))
        );
        follower.set_leader_part_target(Duration::from_millis(400));
        assert!(follower.take_part_target().is_none(), "unchanged");
    }

    #[test]
    fn precedes_origin_compares_against_the_shared_origin() {
        let (_trunk, mut follower) = follower();
        follower.timescale = ts_90k();
        follower.origin = Some((48_000, ts_90k()));
        assert!(follower.precedes_origin(&frame(45_000)));
        assert!(!follower.precedes_origin(&frame(48_000)));
        follower.origin = None;
        assert!(!follower.precedes_origin(&frame(0)));
    }

    #[test]
    fn held_buffer_evicts_the_oldest_at_the_sample_cap() {
        let (_trunk, mut follower) = follower();
        let leaders = LeaderDurations::new();
        for i in 0..TEST_MAX_HELD_SAMPLES {
            follower.push(frame(i64::try_from(i).unwrap() * 3_000), &leaders);
        }
        assert_eq!(follower.held.len(), TEST_MAX_HELD_SAMPLES);
        assert_eq!(
            follower
                .held
                .front()
                .and_then(|s| s.timing.and_then(|t| t.dts())),
            Some(0)
        );
        follower.push(
            frame(i64::try_from(TEST_MAX_HELD_SAMPLES).unwrap() * 3_000),
            &leaders,
        );
        assert_eq!(follower.held.len(), TEST_MAX_HELD_SAMPLES);
        assert_eq!(
            follower
                .held
                .front()
                .and_then(|s| s.timing.and_then(|t| t.dts())),
            Some(3_000),
            "the oldest sample is dropped first"
        );
    }

    #[test]
    fn a_follower_reports_each_loss_instead_of_only_logging_it() {
        let (_trunk, mut follower) = follower();
        assert!(follower.take_damage().is_empty());

        let leaders = LeaderDurations::new();
        for index in 0..TEST_MAX_HELD_SAMPLES {
            follower.push(frame(i64::try_from(index).unwrap() * 3_000), &leaders);
        }
        follower.push(
            frame(i64::try_from(TEST_MAX_HELD_SAMPLES).unwrap() * 3_000),
            &leaders,
        );
        let evicted = follower.take_damage();
        assert_eq!(evicted.len(), 1);
        assert_eq!(evicted[0].kind(), DamageKind::LimitReached);

        follower.source_track_id = TrackId::new(99);
        follower.push_now(frame(0));
        let pushed = follower.take_damage();
        assert_eq!(pushed.len(), 1);
        assert_eq!(pushed[0].kind(), DamageKind::MediaUnitDropped);

        follower.follow(&cut(2, 0));
        follower.follow(&cut(1, 0));
        let cut_damage = follower.take_damage();
        assert!(
            cut_damage
                .iter()
                .any(|report| report.kind() == DamageKind::TimelineRepaired),
            "a backwards leader cut must be reported: {cut_damage:?}"
        );
        assert!(follower.take_damage().is_empty());
    }

    #[test]
    fn caught_up_compares_the_newest_audio_time_to_the_cut() {
        let (_trunk, mut follower) = follower();
        follower.timescale = ts_90k();
        follower.newest_dts = Some(48_000);
        assert!(follower.caught_up(&cut(1, 48_000)));
        assert!(!follower.caught_up(&cut(1, 96_000)));
    }

    #[test]
    fn release_cuts_waits_for_the_audio_then_follows() {
        let (_trunk, mut follower) = follower();
        follower.timescale = ts_90k();
        follower.origin = Some((0, ts_90k()));
        follower.newest_dts = Some(0);
        let leaders = LeaderDurations::new();
        follower.on_part_cuts(vec![cut(1, 90_000)], &leaders);
        assert_eq!(follower.cuts.len(), 1, "the audio has not reached the cut");

        follower.push(frame(90_000), &leaders);
        assert!(
            follower.cuts.is_empty(),
            "catching up releases the held boundary"
        );
    }

    #[test]
    fn release_cuts_forces_past_the_queue_cap() {
        let (_trunk, mut follower) = follower();
        follower.timescale = ts_90k();
        follower.origin = Some((0, ts_90k()));
        follower.newest_dts = Some(0);
        let leaders = LeaderDurations::new();
        for msn in 1..=u64::try_from(TEST_MAX_QUEUED_CUTS).unwrap() {
            follower.on_part_cuts(vec![cut(msn, 1_000_000)], &leaders);
        }
        assert_eq!(
            follower.cuts.len(),
            TEST_MAX_QUEUED_CUTS,
            "at the cap the boundaries are still held"
        );
        follower.on_part_cuts(
            vec![cut(
                u64::try_from(TEST_MAX_QUEUED_CUTS).unwrap() + 1,
                1_000_000,
            )],
            &leaders,
        );
        assert_eq!(
            follower.cuts.len(),
            TEST_MAX_QUEUED_CUTS,
            "one past the cap forces one boundary out"
        );
    }

    #[test]
    fn set_start_time_offsets_and_marks_the_first_published_segment() {
        let (trunk, mut follower) = follower();
        let mut cursor = trunk.subscribe_segments();
        follower.set_start_time(Duration::from_secs(5));
        follower.queue_segment(vec![0u8; 4], 1, Duration::from_secs(1));
        follower.drain();

        let entry = loop {
            match cursor.poll() {
                Some(crate::trunk::SegmentCursorItem::Segment(entry)) => break entry,
                Some(_) => continue,
                None => panic!("the queued segment was published"),
            }
        };
        assert_eq!(entry.timeline_position.as_nanos(), 5_000_000_000);
        assert!(entry.discontinuous, "a resumed run is discontinuous");
    }

    #[test]
    fn finish_flushes_the_tail_and_fills_gaps_to_the_leaders_last() {
        let (trunk, mut follower) = follower();
        follower.timescale = ts_90k();
        let leaders: LeaderDurations = (5..=7u32)
            .map(|seq| (seq, Duration::from_secs(1)))
            .collect();
        let mut cursor = trunk.subscribe_segments();

        follower.push(frame(0), &leaders);
        follower.on_part_cuts(vec![cut(5, 0)], &leaders);
        assert_eq!(follower.next_seq, 5, "following adopts the leader's number");
        follower.push(frame(90_000), &leaders);
        follower.finish(&leaders);

        let mut entries = Vec::new();
        while let Some(item) = cursor.poll() {
            if let crate::trunk::SegmentCursorItem::Segment(entry) = item {
                entries.push((
                    entry.sequence_number.value(),
                    entry.bytes.len(),
                    entry.duration,
                ));
            }
        }
        assert_eq!(
            entries.iter().map(|(seq, _, _)| *seq).collect::<Vec<_>>(),
            vec![5, 6, 7],
            "the real tail segment then gaps to the leader's last"
        );
        assert_ne!(entries[0].1, 0, "the tail segment carries audio");
        assert!(entries[1..].iter().all(|(_, len, _)| *len == 0));
        assert!(
            entries[1..]
                .iter()
                .all(|(_, _, duration)| *duration == Duration::from_secs(1))
        );
    }

    /// The follower writes into the trunk it was given, whatever capacities the
    /// host chose for it.
    #[test]
    fn publish_ready_queues_the_closed_segments_own_parts() {
        let (trunk, mut follower) = follower();
        follower.timescale = ts_90k();
        let leaders = LeaderDurations::new();

        follower.push(frame(0), &leaders);
        follower.push(frame(90_000), &leaders);
        follower.on_part_cuts(vec![cut_part(5, 0, 0), cut_part(5, 1, 30_000)], &leaders);
        follower.finish(&leaders);

        assert!(
            trunk
                .part_bytes(SegmentSeq::new(5), PartIndex::new(0))
                .is_some(),
            "the segment's own part (seq == segment) must be published, got {:?}",
            trunk.parts_in_segment(SegmentSeq::new(5))
        );
    }

    fn aac_spec(track_id: TrackId) -> TrackSpec {
        let bytes = test_fixtures::read("ts/h264-aac.ts");
        let media = test_harness::collect::media_from_ts(&bytes).expect("demux the fixture");
        let mut spec = media
            .tracks
            .iter()
            .find(|t| matches!(t.spec.config, transmux::pipeline::CodecConfig::Aac { .. }))
            .expect("the fixture carries AAC")
            .spec
            .clone();
        spec.track_id = track_id;
        spec
    }

    fn selectors(items: &[AudioTrackSelector]) -> Vec<AudioTrackSelector> {
        items.to_vec()
    }

    #[test]
    fn resolve_sources_maps_each_declared_rendition_to_its_own_track() {
        let tracks = vec![
            aac_spec(TrackId::new(2)),
            aac_spec(TrackId::new(3)),
            track_spec(TrackId::new(1)),
        ];
        let mapped = resolve_sources(
            "route",
            &selectors(&[AudioTrackSelector::Index(0), AudioTrackSelector::Index(1)]),
            &tracks,
        );
        assert_eq!(
            mapped
                .iter()
                .map(|(rendition, spec)| (*rendition, spec.track_id))
                .collect::<Vec<_>>(),
            vec![(0, TrackId::new(2)), (1, TrackId::new(3))]
        );
    }

    #[test]
    fn resolve_sources_ignores_a_track_another_rendition_already_uses() {
        let tracks = vec![aac_spec(TrackId::new(2)), aac_spec(TrackId::new(3))];
        let mapped = resolve_sources(
            "route",
            &selectors(&[AudioTrackSelector::Index(0), AudioTrackSelector::TrackId(2)]),
            &tracks,
        );
        assert_eq!(mapped.len(), 1, "the duplicate second selector is ignored");
        assert_eq!(mapped[0].1.track_id, TrackId::new(2));
    }

    #[test]
    fn resolve_sources_skips_an_out_of_range_index_and_keeps_the_last() {
        let tracks = vec![aac_spec(TrackId::new(2)), aac_spec(TrackId::new(3))];
        assert!(
            resolve_sources(
                "route",
                &selectors(&[AudioTrackSelector::Index(2)]),
                &tracks
            )
            .is_empty(),
            "index == len matches nothing"
        );
        let last = resolve_sources(
            "route",
            &selectors(&[AudioTrackSelector::Index(1)]),
            &tracks,
        );
        assert_eq!(last.len(), 1);
        assert_eq!(last[0].1.track_id, TrackId::new(3));
    }

    #[test]
    fn resolve_sources_refuses_to_leave_the_leader_nothing() {
        let tracks = vec![aac_spec(TrackId::new(2)), aac_spec(TrackId::new(3))];
        assert!(
            resolve_sources(
                "route",
                &selectors(&[AudioTrackSelector::Index(0), AudioTrackSelector::Index(1),]),
                &tracks,
            )
            .is_empty(),
            "mapping every muxable track leaves the primary playlist nothing"
        );
    }

    #[test]
    fn leader_tracks_keep_everything_except_the_mapped_rendition() {
        let tracks = vec![
            track_spec(TrackId::new(1)),
            aac_spec(TrackId::new(2)),
            aac_spec(TrackId::new(3)),
        ];
        let mapped = vec![(0, aac_spec(TrackId::new(2)))];
        assert_eq!(
            leader_tracks(&tracks, &mapped)
                .iter()
                .map(|t| t.track_id)
                .collect::<Vec<_>>(),
            vec![TrackId::new(1), TrackId::new(3)]
        );
    }

    /// The follower writes into the trunk it was given, whatever capacities the
    /// host chose for it.
    #[test]
    fn the_follower_publishes_into_the_given_trunk() {
        let config: TrunkConfig = trunk_config();
        let trunk = Trunk::new(config);
        let spec = track_spec(TrackId::new(2));
        let follower = AudioFollower::try_new(
            &spec,
            &trunk,
            Duration::from_secs(4),
            Duration::from_millis(500),
            test_limits(),
            stage::Instant::ZERO,
        );
        assert!(follower.is_some());
        assert_eq!(trunk.segment_len(), 0);
    }
}

/// Embedded: 8 leader cuts held for lagging audio. Provisional until measured (#4834): an audio rendition follower would exercise it.
const AUDIO_FOLLOWER_MAX_QUEUED_CUTS_EMBEDDED: usize = 8;
/// Device: 16 leader cuts, the origin's value.
const AUDIO_FOLLOWER_MAX_QUEUED_CUTS_DEVICE: usize = 16;
/// Server: 16 leader cuts, the origin's value.
const AUDIO_FOLLOWER_MAX_QUEUED_CUTS_SERVER: usize = 16;
/// Headend: 32 leader cuts.
const AUDIO_FOLLOWER_MAX_QUEUED_CUTS_HEADEND: usize = 32;
/// Embedded: 1024 audio samples before the first leader cut. Provisional until measured (#4834): an audio rendition follower would exercise it.
const AUDIO_FOLLOWER_MAX_HELD_SAMPLES_EMBEDDED: usize = 1024;
/// Device: 4096 audio samples.
const AUDIO_FOLLOWER_MAX_HELD_SAMPLES_DEVICE: usize = 4096;
/// Server: 8192 audio samples, the origin's value.
const AUDIO_FOLLOWER_MAX_HELD_SAMPLES_SERVER: usize = 8192;
/// Headend: 16 384 audio samples.
const AUDIO_FOLLOWER_MAX_HELD_SAMPLES_HEADEND: usize = 16_384;

impl AudioFollowerLimits {
    /// The [`broadcast_core::Profile`] preset: every field is a documented constant of
    /// this module, replaceable through its `with_*` setter.
    #[must_use]
    pub const fn for_profile(profile: broadcast_core::Profile) -> Self {
        Self {
            max_queued_cuts: profile.select(
                AUDIO_FOLLOWER_MAX_QUEUED_CUTS_EMBEDDED,
                AUDIO_FOLLOWER_MAX_QUEUED_CUTS_DEVICE,
                AUDIO_FOLLOWER_MAX_QUEUED_CUTS_SERVER,
                AUDIO_FOLLOWER_MAX_QUEUED_CUTS_HEADEND,
            ),
            max_held_samples: profile.select(
                AUDIO_FOLLOWER_MAX_HELD_SAMPLES_EMBEDDED,
                AUDIO_FOLLOWER_MAX_HELD_SAMPLES_DEVICE,
                AUDIO_FOLLOWER_MAX_HELD_SAMPLES_SERVER,
                AUDIO_FOLLOWER_MAX_HELD_SAMPLES_HEADEND,
            ),
            publish: crate::publish_queue::PublishQueueLimits::for_profile(profile),
            pending: transmux::segmenter::PendingLimits::for_profile(profile),
        }
    }

    /// Replace [`Self::max_queued_cuts`].
    #[must_use]
    pub const fn with_max_queued_cuts(mut self, max_queued_cuts: usize) -> Self {
        self.max_queued_cuts = max_queued_cuts;
        self
    }

    /// Replace [`Self::max_held_samples`].
    #[must_use]
    pub const fn with_max_held_samples(mut self, max_held_samples: usize) -> Self {
        self.max_held_samples = max_held_samples;
        self
    }

    /// Replace [`Self::publish`].
    #[must_use]
    pub const fn with_publish(mut self, publish: crate::publish_queue::PublishQueueLimits) -> Self {
        self.publish = publish;
        self
    }

    /// Replace [`Self::pending`].
    #[must_use]
    pub const fn with_pending(mut self, pending: transmux::segmenter::PendingLimits) -> Self {
        self.pending = pending;
        self
    }
}

#[cfg(test)]
mod audio_follower_limits_presets {
    use super::*;
    use broadcast_core::Profile;

    #[test]
    fn every_field_is_its_named_constant() {
        {
            let limits = AudioFollowerLimits::for_profile(Profile::Embedded);
            assert_eq!(
                limits.max_queued_cuts, AUDIO_FOLLOWER_MAX_QUEUED_CUTS_EMBEDDED,
                "max_queued_cuts"
            );
            assert_eq!(
                limits.max_held_samples, AUDIO_FOLLOWER_MAX_HELD_SAMPLES_EMBEDDED,
                "max_held_samples"
            );
            assert_eq!(
                limits.publish,
                crate::publish_queue::PublishQueueLimits::for_profile(Profile::Embedded),
                "publish"
            );
            assert_eq!(
                limits.pending,
                transmux::segmenter::PendingLimits::for_profile(Profile::Embedded),
                "pending"
            );
        }
        {
            let limits = AudioFollowerLimits::for_profile(Profile::Device);
            assert_eq!(
                limits.max_queued_cuts, AUDIO_FOLLOWER_MAX_QUEUED_CUTS_DEVICE,
                "max_queued_cuts"
            );
            assert_eq!(
                limits.max_held_samples, AUDIO_FOLLOWER_MAX_HELD_SAMPLES_DEVICE,
                "max_held_samples"
            );
            assert_eq!(
                limits.publish,
                crate::publish_queue::PublishQueueLimits::for_profile(Profile::Device),
                "publish"
            );
            assert_eq!(
                limits.pending,
                transmux::segmenter::PendingLimits::for_profile(Profile::Device),
                "pending"
            );
        }
        {
            let limits = AudioFollowerLimits::for_profile(Profile::Server);
            assert_eq!(
                limits.max_queued_cuts, AUDIO_FOLLOWER_MAX_QUEUED_CUTS_SERVER,
                "max_queued_cuts"
            );
            assert_eq!(
                limits.max_held_samples, AUDIO_FOLLOWER_MAX_HELD_SAMPLES_SERVER,
                "max_held_samples"
            );
            assert_eq!(
                limits.publish,
                crate::publish_queue::PublishQueueLimits::for_profile(Profile::Server),
                "publish"
            );
            assert_eq!(
                limits.pending,
                transmux::segmenter::PendingLimits::for_profile(Profile::Server),
                "pending"
            );
        }
        {
            let limits = AudioFollowerLimits::for_profile(Profile::Headend);
            assert_eq!(
                limits.max_queued_cuts, AUDIO_FOLLOWER_MAX_QUEUED_CUTS_HEADEND,
                "max_queued_cuts"
            );
            assert_eq!(
                limits.max_held_samples, AUDIO_FOLLOWER_MAX_HELD_SAMPLES_HEADEND,
                "max_held_samples"
            );
            assert_eq!(
                limits.publish,
                crate::publish_queue::PublishQueueLimits::for_profile(Profile::Headend),
                "publish"
            );
            assert_eq!(
                limits.pending,
                transmux::segmenter::PendingLimits::for_profile(Profile::Headend),
                "pending"
            );
        }
    }

    #[test]
    fn capacities_grow_with_the_profile() {
        let v = Profile::ALL.map(|p| AudioFollowerLimits::for_profile(p).max_queued_cuts);
        assert!(v.windows(2).all(|w| w[0] <= w[1]), "max_queued_cuts: {v:?}");
        let v = Profile::ALL.map(|p| AudioFollowerLimits::for_profile(p).max_held_samples);
        assert!(
            v.windows(2).all(|w| w[0] <= w[1]),
            "max_held_samples: {v:?}"
        );
    }

    #[test]
    fn each_setter_changes_only_its_field() {
        {
            let base = AudioFollowerLimits::for_profile(Profile::Server);
            let value = 1;
            let changed = base.with_max_queued_cuts(value);
            assert_eq!(changed.max_queued_cuts, value);
            assert_eq!(
                changed.max_held_samples, base.max_held_samples,
                "max_held_samples"
            );
            assert_eq!(changed.publish, base.publish, "publish");
            assert_eq!(changed.pending, base.pending, "pending");
        }
        {
            let base = AudioFollowerLimits::for_profile(Profile::Server);
            let value = 1;
            let changed = base.with_max_held_samples(value);
            assert_eq!(changed.max_held_samples, value);
            assert_eq!(
                changed.max_queued_cuts, base.max_queued_cuts,
                "max_queued_cuts"
            );
            assert_eq!(changed.publish, base.publish, "publish");
            assert_eq!(changed.pending, base.pending, "pending");
        }
        {
            let base = AudioFollowerLimits::for_profile(Profile::Server);
            let value = crate::publish_queue::PublishQueueLimits::for_profile(Profile::Embedded);
            let changed = base.with_publish(value);
            assert_eq!(changed.publish, value);
            assert_eq!(
                changed.max_queued_cuts, base.max_queued_cuts,
                "max_queued_cuts"
            );
            assert_eq!(
                changed.max_held_samples, base.max_held_samples,
                "max_held_samples"
            );
            assert_eq!(changed.pending, base.pending, "pending");
        }
        {
            let base = AudioFollowerLimits::for_profile(Profile::Server);
            let value = transmux::segmenter::PendingLimits::for_profile(Profile::Embedded);
            let changed = base.with_pending(value);
            assert_eq!(changed.pending, value);
            assert_eq!(
                changed.max_queued_cuts, base.max_queued_cuts,
                "max_queued_cuts"
            );
            assert_eq!(
                changed.max_held_samples, base.max_held_samples,
                "max_held_samples"
            );
            assert_eq!(changed.publish, base.publish, "publish");
        }
    }
}
