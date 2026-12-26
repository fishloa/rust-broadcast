//! The DASH-IF Live Media Ingest Interface-1 producer side (#4882): a
//! stream's tracks, muxed one CMAF track each, handed to a [`CmafSender`].
//!
//! DASH-IF Live Media Ingest v1.3
//! (`private/specs-verified/dash/dashif-ingest/dashif-live-media-ingest-v1.3.md`):
//! - §6.2 items 3 and 16f: each video or audio track is one CMAF track, a
//!   switching set of its own; a track of any other kind is not carried.
//! - §6.2 item 14 (CMAF track structure): a video track's first fragment,
//!   and its first fragment after lost media, open on a sync sample; the
//!   samples before it are dropped ([`transmux::live_join::SyncGate`], one
//!   gate per track).
//! - §6.2 items 10 and 11: one `transmux` CMAF muxer per track, one
//!   fragment per CMAF segment. A video track is cut before a sync sample
//!   once the target duration has passed. Every other track is cut where
//!   the first video track was (§6.9: one segment duration for all the
//!   tracks, their boundaries together), at its first sample from that
//!   boundary on, and by the target duration itself when there is no video
//!   or the video has stalled; no track starts before the first video
//!   track has (one [`transmux::live_join::SyncGate`] over the session,
//!   and nothing decoded before the sample that opened it). The `mfhd` sequence number goes up by one for every
//!   fragment of a track for the whole session, across lost media and a
//!   changed track, while `tfdt` is the decode time the media really has:
//!   a receiver that sees the sequence go on and the decode time jump has
//!   found a discontinuity.
//! - §6.2 item 16e and item 22: media time is anchored to the Unix epoch.
//!   The first sample of the session is placed at the wall-clock time it
//!   arrived at, and every track keeps that one offset, so `tfdt` counts
//!   from 1970-01-01T00:00:00Z as the manifest's `availabilityStartTime`
//!   states. A source timeline that starts again
//!   ([`CmafSource::on_discontinuity`]) is anchored again.
//! - §6.2 item 18: where media was lost, a video track is filled up to the
//!   caller's bound with replacement content, the last sync sample shown
//!   for the missing time, and every segment that holds some of it carries
//!   the `slat` brand in its `styp`. Nothing here can make replacement
//!   audio (this crate has no encoder), and a longer video gap is not
//!   filled: those stay a jump in `tfdt`
//!   ([`CmafSourceEvent::Discontinuity`]).
//! - §6.2 item 19: the last segment of a track that ends
//!   ([`CmafSource::finish`], or a track that leaves the stream) carries
//!   the `lmsg` brand.
//! - §6.2 item 16g: a track announced later is added (and the manifest
//!   sent again), a track removed is ended, a changed one goes on under
//!   its name with a new CMAF header.
//!
//! The host reads the samples and performs the requests the sender asks
//! for ([`CmafSource::sender`]).

use std::collections::{HashMap, HashSet, VecDeque};
use std::time::Duration;

use broadcast_core::Serialize;
use broadcast_core::ids::TrackId;
use broadcast_core::stage::{Instant, Stage};
use bytes::Bytes;
use transmux::ir::SampleTiming;
use transmux::live_join::SyncGate;
use transmux::mux_stage::{MuxInput, MuxOutput};
use transmux::{CmafMuxStage, FragmentCut, Sample, TrackSpec};

use super::cmaf_sender::{CmafMedia, CmafSender, CmafSenderConfig, CmafTrack};

/// The `Representation@bandwidth` a track declares before its first
/// segment is measured ([`CmafSender::render_manifest`]).
const UNMEASURED_BANDWIDTH: u64 = 1;

/// §6.2 item 11: the `moof` sequence number of a track's first fragment.
const FIRST_FRAGMENT: u32 = 1;

/// §6.2 item 18: the `styp` brand of a segment that holds filler or
/// replacement content.
const SLATE_BRAND: [u8; isobmff::box_types::BOX_TYPE_SIZE] = *b"slat";

/// §6.2 item 19: the `styp` brand of the last segment of a track.
const LAST_SEGMENT_BRAND: [u8; isobmff::box_types::BOX_TYPE_SIZE] =
    isobmff::registered::Brand::Lmsg.fourcc();

/// A filler run is cut into pieces of the target duration; the last piece
/// takes what is left when that is less than this many target durations.
const LAST_FILLER_TARGETS: u64 = 2;

/// A held fragment the next one starts less than the target divided by
/// this after is a sliver: it goes up with that fragment, never on its own
/// (#4976).
const SLIVER_TARGET_DIVISOR: u32 = 2;

/// A track that follows the video's boundaries is cut by itself once its
/// open fragment is this many target durations long: the video has stalled.
const STALLED_TARGETS: u64 = 2;

/// Nanoseconds in a second, for the epoch offset.
const NANOS_PER_SEC: i128 = broadcast_core::units::NANOS_PER_SEC as i128;

/// A fragment kept back from the sender. A source wrap can flush a
/// one-frame fragment into the same nominal segment as the next one; the
/// two go up together under the earlier `tfdt` instead of repeating a
/// number (§6.2 item 16b), and the decode timeline stays continuous.
struct HeldSegment {
    bytes: Bytes,
    duration: Duration,
    slate: bool,
    number: u64,
    /// The decode time the fragment starts at.
    start: u64,
    /// Two fragments already went together into this one.
    merged: bool,
}

/// One track's muxer, the engine id its output goes to, and where its
/// timeline stands.
struct TrackMux {
    id: String,
    spec: TrackSpec,
    video: bool,
    mux: CmafMuxStage,
    gate: SyncGate,
    /// A fragment held until the next one is known, so two fragments never
    /// land in the same nominal segment.
    held: Option<HeldSegment>,
    /// A held fragment the next one starts less than this after goes up
    /// with it.
    sliver: Duration,
    /// Where the track's timeline stood when the source signalled a
    /// discontinuity: a fragment that starts before it and one that starts
    /// from it on never go up as one segment (#4989).
    seam: Option<u64>,
    /// A track added mid-session sends its first fragment at once: the
    /// manifest that names it goes up on that fragment (§6.2 item 16g).
    flush_first: bool,
    /// The `mfhd` sequence number of the track's next fragment.
    sequence: u32,
    /// Ticks added to a sample's decode time: the epoch offset in this
    /// track's timescale, `None` until it is derived from the session's.
    offset: Option<i64>,
    /// The decode time the track's timeline has reached.
    end: Option<u64>,
    /// Media may be missing before the next sample.
    resync: bool,
    /// The decode times before the next sample belong to another timeline
    /// (a changed track, a source discontinuity): one that falls before
    /// `end` moves the session's offset.
    rebase: bool,
    /// The last sync sample, for replacement content.
    keyframe: Option<Sample>,
    /// The open fragment holds replacement content.
    slate: bool,
    /// The decode time the open fragment started at.
    open: Option<u64>,
    /// The video boundaries this track has not reached yet, in its own
    /// timescale (a track that is not video).
    cuts: VecDeque<u64>,
}

/// What the source refused, dropped or had to do about lost media.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum CmafSourceEvent {
    /// A track no CMAF track type carries here, or whose muxer refused it.
    /// Reported once for as long as the stream announces the track.
    TrackSkipped {
        /// The track.
        track: TrackId,
    },
    /// A sample the track's muxer refused, or one without a decode time.
    SampleRefused {
        /// The track.
        track: TrackId,
    },
    /// Lost media was replaced by filler (§6.2 item 18): the track's
    /// timeline goes on without a gap.
    Filled {
        /// The track.
        track: TrackId,
        /// How much media time the filler covers.
        duration: Duration,
    },
    /// Lost media left a gap: the track's next fragment starts later than
    /// the one before it ended.
    Discontinuity {
        /// The track.
        track: TrackId,
        /// How much media time is missing.
        missing: Duration,
    },
}

/// The Interface-1 producer of one live stream session.
pub struct CmafSource {
    sender: CmafSender,
    muxes: HashMap<TrackId, TrackMux>,
    skipped: HashSet<TrackId>,
    /// Holds every track back until the first video sync sample.
    gate: SyncGate,
    /// The media time, in nanoseconds on the source's own timeline, of the
    /// video sync sample that opened the session gate: a track that is not
    /// video starts there, not before.
    origin: Option<i128>,
    /// How many video boundaries a track keeps ahead of itself.
    max_cuts: usize,
    target: Duration,
    max_fill: Duration,
    limits: isobmff::Limits,
    /// The wall-clock time, in nanoseconds since the Unix epoch, of `start`.
    wall: i128,
    start: Instant,
    /// Nanoseconds added to a sample's decode time to place it on the
    /// epoch timeline; `None` until the first sample (again after a source
    /// discontinuity).
    offset: Option<i128>,
    finished: bool,
    events: Vec<CmafSourceEvent>,
}

impl std::fmt::Debug for CmafSource {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CmafSource")
            .field("sender", &self.sender)
            .field("tracks", &self.muxes.len())
            .field("target", &self.target)
            .finish_non_exhaustive()
    }
}

/// The engine's view of one track, or `None` for a track no CMAF track type
/// carries here. The id is the media name and the track id (`video1`).
fn cmaf_track(spec: &TrackSpec, target: Duration) -> Option<CmafTrack> {
    let media = if spec.config.is_video() {
        CmafMedia::Video
    } else if spec.config.is_audio() {
        CmafMedia::Audio
    } else {
        return None;
    };
    let id = format!("{}{}", media.name(), spec.track_id.value());
    let track = CmafTrack::new(
        id,
        media,
        spec.timescale.get(),
        target,
        UNMEASURED_BANDWIDTH,
    );
    Some(match transmux::dash::rfc6381_track_codec_string(spec) {
        Ok(codecs) => track.with_codecs(codecs),
        Err(_) => track,
    })
}

/// `ticks` of `timescale` as a duration.
pub(super) fn ticks_to_duration(ticks: u64, timescale: u32) -> Duration {
    let nanos =
        u128::from(ticks) * Duration::from_secs(1).as_nanos() / u128::from(timescale.max(1));
    Duration::from_nanos(u64::try_from(nanos).unwrap_or(u64::MAX))
}

/// `duration` in ticks of `timescale`, rounded down.
fn duration_to_ticks(duration: Duration, timescale: u32) -> u64 {
    let ticks = duration.as_nanos() * u128::from(timescale) / Duration::from_secs(1).as_nanos();
    u64::try_from(ticks).unwrap_or(u64::MAX)
}

/// `segment` with `brand` among the compatible brands of its `styp`
/// (ISO/IEC 14496-12:2026 §8.14.2); unchanged when it does not start with
/// one or already carries the brand.
fn with_brand(segment: Bytes, brand: [u8; isobmff::box_types::BOX_TYPE_SIZE]) -> Bytes {
    let Some(Ok(first)) = isobmff::BoxIter::new(&segment).next() else {
        return segment;
    };
    let Ok(len) = usize::try_from(first.header.size) else {
        return segment;
    };
    let Some(head) = segment.get(..len) else {
        return segment;
    };
    let Ok(mut styp) = isobmff::segments::SegmentTypeBox::parse_box(head) else {
        return segment;
    };
    if styp.compatible_brands.contains(&brand) {
        return segment;
    }
    styp.compatible_brands.push(brand);
    let mut out = vec![0; styp.serialized_len()];
    if styp.serialize_into(&mut out).is_err() {
        return segment;
    }
    out.extend_from_slice(&segment[len..]);
    Bytes::from(out)
}

/// Write the next fragment sequence numbers into a segment that may hold
/// several fragments. A merged segment has two `moof`s; the receiver reads
/// every one, and a muxer restarted at a hand-off can reuse the number it
/// last wrote. Numbering here makes the wire monotonic even then.
fn number_fragments(bytes: &mut [u8], first: u32) -> u32 {
    let header = isobmff::box_types::BOX_HEADER_MIN_SIZE;
    let name = isobmff::box_types::BOX_TYPE_SIZE;
    let full = isobmff::box_types::FULLBOX_EXTRA_SIZE;
    let mut outer = 0;
    let mut sequence = first;
    while outer + header <= bytes.len() {
        let Some(size) = bytes
            .get(outer..outer + core::mem::size_of::<u32>())
            .and_then(|field| field.try_into().ok())
            .map(u32::from_be_bytes)
        else {
            break;
        };
        let size = usize::try_from(size).unwrap_or(0);
        if size < header || outer + size > bytes.len() {
            break;
        }
        if bytes[outer + name..outer + header] == isobmff::segments::MOOF {
            let end = outer + size;
            let mut inner = outer + header;
            while inner + header <= end {
                let Some(child) = bytes
                    .get(inner..inner + core::mem::size_of::<u32>())
                    .and_then(|field| field.try_into().ok())
                    .map(u32::from_be_bytes)
                    .and_then(|size| usize::try_from(size).ok())
                else {
                    break;
                };
                if child < header || inner + child > end {
                    break;
                }
                if bytes[inner + name..inner + header] == isobmff::movie_fragment::MFHD
                    && inner + child >= header + full + core::mem::size_of::<u32>()
                {
                    bytes[inner + header + full
                        ..inner + header + full + core::mem::size_of::<u32>()]
                        .copy_from_slice(&sequence.to_be_bytes());
                    sequence = sequence.saturating_add(1);
                    break;
                }
                inner += child;
            }
        }
        outer += size;
    }
    sequence
}

/// Send a held segment, numbering its fragments on the wire and applying
/// the brands the segment's contents call for.
fn send_held(
    state: &mut TrackMux,
    sender: &mut CmafSender,
    piece: HeldSegment,
    mark_last: bool,
    now: Instant,
) {
    let mut bytes = piece.bytes.to_vec();
    state.sequence = number_fragments(&mut bytes, state.sequence);
    let mut bytes = Bytes::from(bytes);
    if piece.slate {
        bytes = with_brand(bytes, SLATE_BRAND);
    }
    if mark_last {
        bytes = with_brand(bytes, LAST_SEGMENT_BRAND);
    }
    sender.on_segment(&state.id, bytes, piece.duration, now);
}

/// Hand the muxer's finished output to the sender: the header, and each
/// segment labelled `slat` when it holds replacement content and `lmsg`
/// when `last` and it is the final one.
///
/// A fragment stays held until the next one is known. Two fragments that
/// fall in the same nominal one-second segment (a source wrap can put a
/// one-frame sliver beside the next fragment) go up as one segment under
/// the earlier `tfdt`, never as two with a repeated number (§6.2 item 16).
/// A sliver the next fragment starts just after goes up with it too, also
/// across a whole second or a re-anchored timeline: a receiver that numbers
/// by the nearest segment boundary gives the two the same number (#4976).
/// Neither merge crosses a discontinuity the source signalled: the decode
/// timeline may jump there, and one segment never holds the jump. A sliver
/// that ends the old timeline goes up with the fragment before it instead,
/// unless that segment already took a sliver: a segment is one fragment
/// and at most one sliver (#4989).
fn drain(state: &mut TrackMux, sender: &mut CmafSender, last: bool, now: Instant) -> usize {
    let mut outputs = Vec::new();
    while let Some(output) = state.mux.poll() {
        outputs.push(output);
    }
    let mut held = state.held.take();
    if state.flush_first
        && let Some(piece) = held.take()
    {
        state.flush_first = false;
        send_held(state, sender, piece, false, now);
    }
    let mut segments = 0;
    let mut produced = 0;
    let mut seam_reached = false;
    for output in outputs {
        match output {
            MuxOutput::Init(bytes) => sender.on_header(&state.id, bytes, now),
            MuxOutput::Segment(segment) => {
                let summary = &segment.summary;
                let duration = ticks_to_duration(summary.duration, summary.timescale);
                let length = summary.duration;
                let slate = std::mem::take(&mut state.slate);
                let start = crate::ingest::cmaf_sender::first_decode_time(&segment.bytes)
                    .unwrap_or_default();
                let number = start / u64::from(state.spec.timescale.get());
                produced += 1;
                if state.seam.is_some_and(|seam| start >= seam) {
                    seam_reached = true;
                }
                let current = HeldSegment {
                    bytes: segment.bytes.clone(),
                    duration,
                    slate,
                    number,
                    start,
                    merged: false,
                };
                if let Some(previous) = held.take() {
                    let apart = ticks_to_duration(
                        start.saturating_sub(previous.start),
                        state.spec.timescale.get(),
                    );
                    let across = state
                        .seam
                        .is_some_and(|seam| previous.start < seam && start >= seam);
                    let closes = state
                        .seam
                        .is_some_and(|seam| start < seam && start.saturating_add(length) >= seam);
                    let tail = closes && duration < state.sliver && !previous.merged;
                    if !across && (previous.number == number || apart < state.sliver || tail) {
                        let mut bytes = previous.bytes.to_vec();
                        bytes.extend_from_slice(&current.bytes);
                        held = Some(HeldSegment {
                            bytes: Bytes::from(bytes),
                            duration: previous.duration + current.duration,
                            slate: previous.slate || current.slate,
                            number: previous.number,
                            start: previous.start,
                            merged: true,
                        });
                        continue;
                    }
                    send_held(state, sender, previous, false, now);
                    segments += 1;
                }
                held = Some(current);
            }
            _ => {}
        }
    }
    if last && let Some(piece) = held.take() {
        send_held(state, sender, piece, true, now);
        segments += 1;
    }
    state.held = held;
    if seam_reached {
        state.seam = None;
    }
    if produced > 0 {
        state.open = None;
    }
    segments
}

impl CmafSource {
    /// A session over `specs`, cutting fragments every `target`, filling at
    /// most `max_fill` of lost video with replacement content (§6.2 item
    /// 18; zero fills nothing, a longer loss stays a gap), each muxer
    /// bounded by `limits`. `wall` is the wall-clock time at `now`: the
    /// media timeline is anchored to the Unix epoch through it (§6.2 item
    /// 16e).
    #[must_use]
    pub fn new(
        config: CmafSenderConfig,
        specs: &[TrackSpec],
        target: Duration,
        max_fill: Duration,
        limits: isobmff::Limits,
        wall: jiff::Timestamp,
        now: Instant,
    ) -> Self {
        let max_cuts = config.limits().max_queued.max(1);
        let mut source = Self {
            sender: CmafSender::new(config, Vec::new(), now),
            muxes: HashMap::new(),
            skipped: HashSet::new(),
            gate: SyncGate::new(specs.iter().any(|s| s.config.is_video())),
            origin: None,
            max_cuts,
            target,
            max_fill,
            limits,
            wall: wall.as_nanosecond(),
            start: now,
            offset: None,
            finished: false,
            events: Vec::new(),
        };
        for spec in specs {
            source.add(spec, now);
        }
        source
    }

    fn skip(&mut self, track: TrackId) {
        if self.skipped.insert(track) {
            self.events.push(CmafSourceEvent::TrackSkipped { track });
        }
    }

    /// A muxer for `spec` whose first fragment is numbered `sequence`: a
    /// video track cuts itself, any other is cut by [`Self::feed`].
    fn muxer(&self, spec: &TrackSpec, sequence: u32, now: Instant) -> Option<CmafMuxStage> {
        let cut = if spec.config.is_video() {
            FragmentCut::AnchorKeyframe {
                track: spec.track_id,
                target: self.target,
            }
        } else {
            FragmentCut::OnFlush
        };
        let mut mux = CmafMuxStage::new(spec.timescale, cut, sequence, self.limits);
        mux.feed(MuxInput::Track(Box::new(spec.clone())), now)
            .ok()?;
        Some(mux)
    }

    fn add(&mut self, spec: &TrackSpec, now: Instant) {
        let Some(track) = cmaf_track(spec, self.target) else {
            self.skip(spec.track_id);
            return;
        };
        let Some(mux) = self.muxer(spec, FIRST_FRAGMENT, now) else {
            self.skip(spec.track_id);
            return;
        };
        let id = track.id.clone();
        let video = track.media == CmafMedia::Video;
        self.sender.add_track(track, now);
        self.muxes.insert(
            spec.track_id,
            TrackMux {
                id,
                spec: spec.clone(),
                video,
                mux,
                gate: SyncGate::new(video),
                held: None,
                sliver: self.target / SLIVER_TARGET_DIVISOR,
                seam: None,
                flush_first: !self.muxes.is_empty(),
                sequence: FIRST_FRAGMENT,
                offset: None,
                end: None,
                resync: false,
                rebase: false,
                keyframe: None,
                slate: false,
                open: None,
                cuts: VecDeque::new(),
            },
        );
    }

    /// Track `spec.track_id` goes on as `spec`: its open fragment is closed,
    /// a muxer for the changed track continues its sequence numbers, and
    /// its timeline goes on from where it stood.
    fn replace(&mut self, spec: &TrackSpec, now: Instant) {
        let Some(track) = cmaf_track(spec, self.target) else {
            self.end_track(spec.track_id, now);
            self.skip(spec.track_id);
            return;
        };
        let Some(mut state) = self.muxes.remove(&spec.track_id) else {
            return;
        };
        if track.id != state.id {
            self.muxes.insert(spec.track_id, state);
            self.end_track(spec.track_id, now);
            self.add(spec, now);
            return;
        }
        let _ = state.mux.finish();
        drain(&mut state, &mut self.sender, false, now);
        let Some(mux) = self.muxer(spec, state.sequence, now) else {
            self.sender.remove_track(&state.id, now);
            self.skip(spec.track_id);
            return;
        };
        let (old, new) = (state.spec.timescale.get(), spec.timescale.get());
        let rescale = |at: u64| {
            let scaled = (u128::from(at) * u128::from(new)).div_ceil(u128::from(old.max(1)));
            u64::try_from(scaled).unwrap_or(u64::MAX)
        };
        state.end = state.end.map(rescale);
        state.seam = state.seam.map(rescale);
        state.video = track.media == CmafMedia::Video;
        state.gate = SyncGate::new(state.video);
        state.mux = mux;
        state.spec = spec.clone();
        state.open = None;
        state.cuts.clear();
        state.offset = None;
        state.resync = true;
        state.rebase = true;
        state.keyframe = None;
        self.sender.replace_track(track, now);
        self.muxes.insert(spec.track_id, state);
    }

    /// Track `id` ends: its open fragment goes up as its last segment
    /// (§6.2 item 19) and the sender lets it go.
    fn end_track(&mut self, id: TrackId, now: Instant) {
        if let Some(mut state) = self.muxes.remove(&id) {
            let _ = state.mux.finish();
            drain(&mut state, &mut self.sender, true, now);
            self.sender.remove_track(&state.id, now);
        }
    }

    /// The stream's track set now: a new track is added, a removed one
    /// ended, a changed one replaced.
    pub fn on_tracks(&mut self, specs: &[TrackSpec], now: Instant) {
        if self.finished {
            return;
        }
        let gone: Vec<TrackId> = self
            .muxes
            .keys()
            .filter(|id| !specs.iter().any(|s| s.track_id == **id))
            .copied()
            .collect();
        for id in gone {
            self.end_track(id, now);
        }
        self.skipped
            .retain(|id| specs.iter().any(|s| s.track_id == *id));
        for spec in specs {
            match self.muxes.get(&spec.track_id) {
                Some(state) if state.spec == *spec => {}
                Some(_) => {
                    if let Some(state) = self.muxes.get_mut(&spec.track_id)
                        && let Some(piece) = state.held.take()
                    {
                        send_held(state, &mut self.sender, piece, false, now);
                    }
                    self.replace(spec, now);
                }
                None if self.skipped.contains(&spec.track_id) => {}
                None => self.add(spec, now),
            }
        }
    }

    /// The wall-clock time at `now`, in nanoseconds since the Unix epoch.
    fn wall_at(&self, now: Instant) -> i128 {
        let elapsed = now.saturating_duration_since(self.start).as_nanos();
        self.wall
            .saturating_add(i128::try_from(elapsed).unwrap_or(i128::MAX))
    }

    /// The session's epoch offset, set from a sample of `timescale` decoded
    /// at `dts` and arriving at `now` when there is none.
    fn session_offset(&mut self, dts: i64, timescale: u32, now: Instant) -> i128 {
        if let Some(offset) = self.offset {
            return offset;
        }
        let media = i128::from(dts) * NANOS_PER_SEC / i128::from(timescale.max(1));
        let offset = self.wall_at(now).saturating_sub(media);
        self.set_offset(offset);
        offset
    }

    /// Move the session to `offset`: every track derives its own again and
    /// checks its timeline at its next sample.
    fn set_offset(&mut self, offset: i128) {
        self.offset = Some(offset);
        for state in self.muxes.values_mut() {
            state.offset = None;
            state.resync = state.end.is_some();
        }
    }

    /// One sample of `track`, in decode order.
    pub fn on_sample(&mut self, track: TrackId, mut sample: Sample, now: Instant) {
        if self.finished {
            return;
        }
        let Some(state) = self.muxes.get(&track) else {
            return;
        };
        let timescale = state.spec.timescale.get();
        let Some(dts) = sample.timing.and_then(|t| t.dts()) else {
            self.events.push(CmafSourceEvent::SampleRefused { track });
            return;
        };
        let session = self.session_offset(dts, timescale, now);
        let ticks = |offset: i128| {
            i64::try_from(offset * i128::from(timescale) / NANOS_PER_SEC).unwrap_or(i64::MAX)
        };
        let nanos = |ticks: i64| i128::from(ticks) * NANOS_PER_SEC / i128::from(timescale.max(1));
        let arrival = ticks(self.wall_at(now).saturating_sub(nanos(dts)));
        let Some(state) = self.muxes.get_mut(&track) else {
            return;
        };
        let waiting = self.gate.is_awaiting();
        if !self.gate.admit(state.video, sample.flags.is_sync)
            || !state.gate.admit(state.video, sample.flags.is_sync)
        {
            return;
        }
        if waiting {
            self.origin = Some(nanos(dts));
        }
        if !state.video
            && state.end.is_none()
            && self.origin.is_some_and(|origin| nanos(dts) < origin)
        {
            return;
        }
        let mut offset = state.offset.unwrap_or_else(|| ticks(session));
        let behind = state
            .end
            .and_then(|end| i64::try_from(end).ok())
            .filter(|end| dts.saturating_add(offset) < *end);
        if std::mem::take(&mut state.rebase)
            && let Some(end) = behind
        {
            offset = arrival.max(end.saturating_sub(dts));
            self.set_offset(nanos(offset));
        }
        let Some(state) = self.muxes.get_mut(&track) else {
            return;
        };
        state.offset = Some(offset);
        if let Some(timing) = sample.timing.as_mut() {
            timing.shift(offset);
        }
        let dts = dts.saturating_add(offset);
        if std::mem::take(&mut state.resync)
            && let Some(end) = state.end
            && let Some(missing) = u64::try_from(dts).ok().and_then(|d| d.checked_sub(end))
            && missing > 0
        {
            self.bridge(track, end, missing, now);
        }
        self.feed(track, sample, false, now);
    }

    /// `missing` ticks of `track` are gone after `end`: fill them with
    /// replacement content when the track has some and the gap is within
    /// the caller's bound (§6.2 item 18), else restart its muxer so the gap
    /// shows as a jump in `tfdt` with the sequence going on (items 10-11).
    fn bridge(&mut self, track: TrackId, end: u64, missing: u64, now: Instant) {
        let Some(state) = self.muxes.get(&track) else {
            return;
        };
        let timescale = state.spec.timescale.get();
        let span = ticks_to_duration(missing, timescale);
        let filler = state
            .keyframe
            .clone()
            .filter(|_| state.video && span <= self.max_fill);
        let Some(filler) = filler else {
            self.restart(track, now);
            self.events.push(CmafSourceEvent::Discontinuity {
                track,
                missing: span,
            });
            return;
        };
        let lead = filler
            .timing
            .and_then(|t| Some(t.pts()?.saturating_sub(t.dts()?)))
            .unwrap_or(0);
        let piece = duration_to_ticks(self.target, timescale).max(1);
        let (mut at, mut left) = (end, missing);
        while left > 0 {
            let take = if left < piece.saturating_mul(LAST_FILLER_TARGETS) {
                left
            } else {
                piece
            };
            let Ok(duration) = u32::try_from(take) else {
                break;
            };
            let dts = i64::try_from(at).unwrap_or(i64::MAX);
            let mut sample = filler.clone();
            sample.timing = Some(SampleTiming::timed_with_duration(
                dts,
                dts.saturating_add(lead),
                duration,
            ));
            self.feed(track, sample, true, now);
            at = at.saturating_add(take);
            left -= take;
        }
        self.events.push(CmafSourceEvent::Filled {
            track,
            duration: span,
        });
    }

    /// Close `track`'s open fragment and start a muxer that continues its
    /// sequence numbers: its first fragment takes the decode time of its
    /// first sample.
    fn restart(&mut self, track: TrackId, now: Instant) {
        let Some(mut state) = self.muxes.remove(&track) else {
            return;
        };
        let _ = state.mux.finish();
        drain(&mut state, &mut self.sender, false, now);
        state.open = None;
        if let Some(mux) = self.muxer(&state.spec, state.sequence, now) {
            state.mux = mux;
        }
        self.muxes.insert(track, state);
    }

    /// The first video track: the one whose fragment boundaries the tracks
    /// that are not video follow.
    fn leader(&self) -> Option<TrackId> {
        self.muxes
            .iter()
            .filter(|(_, t)| t.video)
            .map(|(id, _)| *id)
            .min()
    }

    /// Feed one sample to `track`'s muxer and pass on what it finished. A
    /// track that is not video is cut first when the sample has reached a
    /// video boundary, or the target duration when it follows none.
    fn feed(&mut self, track: TrackId, sample: Sample, filler: bool, now: Instant) {
        let leader = self.leader();
        let Some(state) = self.muxes.get_mut(&track) else {
            return;
        };
        let timescale = state.spec.timescale.get();
        let at = sample
            .timing
            .and_then(|t| t.dts())
            .and_then(|dts| u64::try_from(dts).ok());
        if !state.video
            && let Some(at) = at
        {
            let mut cut = false;
            while state.cuts.front().is_some_and(|boundary| *boundary <= at) {
                state.cuts.pop_front();
                cut = true;
            }
            let own = duration_to_ticks(self.target, timescale)
                .saturating_mul(leader.map_or(1, |_| STALLED_TARGETS));
            cut |= state
                .open
                .is_some_and(|open| at.saturating_sub(open) >= own);
            if cut {
                let _ = state.mux.feed(MuxInput::Flush, now);
                drain(state, &mut self.sender, false, now);
            }
        }
        if state.video && sample.flags.is_sync && !filler {
            state.keyframe = Some(sample.clone());
        }
        if state
            .mux
            .feed(MuxInput::Sample { track, sample }, now)
            .is_err()
        {
            self.events.push(CmafSourceEvent::SampleRefused { track });
        }
        drain(state, &mut self.sender, false, now);
        state.slate |= filler;
        state.end = state.mux.next_decode_time(track).or(state.end);
        let opened = state.open.is_none();
        if opened {
            state.open = at;
        }
        let boundary = at
            .filter(|_| opened && leader == Some(track))
            .map(|at| u128::from(at) * NANOS_PER_SEC.unsigned_abs() / u128::from(timescale.max(1)));
        if let Some(boundary) = boundary {
            for other in self.muxes.values_mut().filter(|t| !t.video) {
                let scale = u128::from(other.spec.timescale.get());
                let ticks = boundary * scale / NANOS_PER_SEC.unsigned_abs();
                other
                    .cuts
                    .push_back(u64::try_from(ticks).unwrap_or(u64::MAX));
                while other.cuts.len() > self.max_cuts {
                    other.cuts.pop_front();
                }
            }
        }
    }

    /// Samples were lost before they reached the source: each video track
    /// goes on at its next sync sample, and what is missing is filled or
    /// left as a gap (§6.2 items 10, 11 and 18).
    pub fn on_lost(&mut self, _now: Instant) {
        for state in self.muxes.values_mut() {
            state.resync = state.end.is_some();
            state.gate = SyncGate::new(state.video);
        }
    }

    /// The source's timeline starts again (a reconnect, a new programme):
    /// decode times no longer continue the ones before. The next sample is
    /// anchored to the wall clock again, and each track goes on as after
    /// lost media.
    pub fn on_discontinuity(&mut self, now: Instant) {
        self.offset = None;
        self.origin = None;
        for state in self.muxes.values_mut() {
            state.offset = None;
            state.rebase = true;
            state.seam = state.end;
        }
        self.on_lost(now);
    }

    /// The session ends: every track's open fragment goes up as its last
    /// segment, labelled `lmsg` (§6.2 item 19). Later samples are ignored;
    /// the host keeps performing the sender's requests until
    /// [`CmafSender::is_idle`].
    pub fn finish(&mut self, now: Instant) {
        if std::mem::replace(&mut self.finished, true) {
            return;
        }
        for state in self.muxes.values_mut() {
            let _ = state.mux.finish();
            drain(state, &mut self.sender, true, now);
        }
    }

    /// The sender: the host performs the requests it asks for and hands it
    /// their outcomes.
    pub fn sender(&mut self) -> &mut CmafSender {
        &mut self.sender
    }

    /// The next thing the source refused, dropped or did about lost media,
    /// oldest first.
    pub fn next_event(&mut self) -> Option<CmafSourceEvent> {
        (!self.events.is_empty()).then(|| self.events.remove(0))
    }
}
