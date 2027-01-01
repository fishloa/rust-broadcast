//! DASH live-origin engine (issue #4229): Period planning, the MPD assembly
//! over [`broadcast_dash`] and the per-program state a dynamic MPD is served
//! from — the DASH counterpart of `hls_runtime::server`.
//!
//! # Sans-IO shape
//!
//! Nothing here is async, opens a socket or reads a clock. A caller drains its
//! segments into a [`DashState`] and renders the window with [`render_mpd_at`]
//! from an [`MpdRequest`], which carries every instant the MPD states: the
//! presentation's start and the time of the render. An adapter (an HTTP
//! origin's DASH route) keeps only the glue: resolve the program, render, turn
//! `None` into its own error status.
//!
//! # Periods
//!
//! Each run of consecutive media segments of one DASH Period becomes one
//! `Period` element (ISO/IEC 23009-1 §5.3.2). A Period opens at the first
//! segment after a gap placeholder and at the first segment of a new init
//! generation; [`PeriodAnchor`] is fixed when it opens, so an MPD update never
//! changes its `@id`, `@start` or `@presentationTimeOffset` (§5.4.1).
//! `SegmentTemplate@startNumber` is the oldest segment still listed and moves up as the window slides.

use std::collections::HashMap;
use std::collections::VecDeque;
use std::num::NonZeroUsize;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use broadcast_core::ParseWith;
use broadcast_core::ids::TrackId;
use broadcast_core::impl_spec_display;
use broadcast_core::timescale::{Rounding, Timescale, from_duration, to_duration};
use broadcast_dash::duration::xs_duration;
use broadcast_dash::xs_datetime::DateTimeError;
use broadcast_dash::xs_datetime::format_xs_datetime;
use broadcast_dash::{Descriptor, Mpd, Period, PresentationType, TimelineEntry};
use isobmff::Limits;
use isobmff::track_select::{TrackSpan, segment_track_spans};
use jiff::Timestamp;
use media_plane::ids::{Generation, SegmentSeq};
use media_plane::trunk::SegmentCursorItem;
use transmux::mux_stage::TrackPart;
use transmux::segment_log::{LogCapacity, SegmentSummaryLog};
use transmux::{Addressing, DashPackager, TrackSegments, TrackSpec};

mod rates;
mod tracks;

pub use rates::TrackRates;

/// Milliseconds in one second, as the float the xs:duration writer and the
/// millisecond truncation work in.
const MILLIS_PER_SEC_F64: f64 = 1000.0;

/// `Latency@target` as a multiple of the part target (ISO/IEC 23009-1
/// low-latency mode).
const LATENCY_TARGET_PARTS: u64 = 3;

/// The init generation a fresh program numbers its first init segment with.
const FIRST_INIT_GENERATION: Generation = Generation::new(1);

/// The first public number of a presentation that starts afresh: a `Trunk`
/// numbers its segments from `1` and never renumbers.
pub const FIRST_SEGMENT_NUMBER: u64 = 1;

/// The `track_id` every rendered `Representation` carries (see
/// [`select_representable_track`]).
///
/// `$RepresentationID$` is substituted by the DASH *client*, so the origin's
/// init/media templates resolve to `init-1-….mp4` and `seg-1-<N>.m4s`, the
/// names a shared resource route serves whatever the source's own track
/// numbering is.
pub const DEFAULT_REPRESENTATION_TRACK: u32 = 1;

/// `AssetIdentifier@schemeIdUri` naming a route's run of period-connected
/// Periods (ISO/IEC 23009-1 §5.8.4.10; DASH-IF IOP 4.3 5.5.1).
pub const ASSET_ID_SCHEME: &str =
    "https://github.com/fishloa/rust-broadcast/multimux/dash-asset-id";

/// Smallest duration an MPD may advertise, in seconds: a positive
/// `minimumUpdatePeriod`.
const MIN_DURATION_SECS: f64 = 0.001;

/// Which manifest flavour a render produces. Either flavour builds the MPD
/// model the same way: the Period split at a gap placeholder and at each new
/// init generation, the per-init-generation `initialization` URL and the
/// SCTE-35 inband event declaration are common to both.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
#[non_exhaustive]
pub enum DashFlavour {
    /// Standard DASH: the closed segments, no low-latency signalling, and
    /// `minimumUpdatePeriod="PT0S"`: a new MPD may come at any time.
    Standard,
    /// Low-latency DASH: the same MPD with the segment being cut listed last,
    /// a `ServiceDescription`/`Latency` target derived from the part target,
    /// `availabilityTimeOffset` (segment target minus part target) with
    /// `availabilityTimeComplete="false"`, `minimumUpdatePeriod` at the part
    /// target, and a `suggestedPresentationDelay` of the length stated for the
    /// segment being cut plus that offset.
    LowLatency,
}

impl DashFlavour {
    /// The flavour's `name()` label.
    pub fn name(&self) -> &'static str {
        match self {
            DashFlavour::Standard => "standard",
            DashFlavour::LowLatency => "low-latency",
        }
    }
}

impl_spec_display!(DashFlavour);

/// One closed segment's identity, as a DASH `Representation` needs it —
/// bytes are never held here (a manifest only names segments).
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct DashWindowSegment {
    /// The program's own segment number.
    pub segment_seq: SegmentSeq,
    /// The segment's duration, as seconds.
    pub duration_secs: f64,
    /// Its public number, its start on the program's timeline and its tracks.
    pub place: SegmentPlace,
    /// The segment is a gap placeholder (no media bytes): it ends a DASH
    /// Period.
    pub gap: bool,
    /// The init-segment generation this segment was cut against, for versioned
    /// init URLs.
    pub init_generation: Generation,
    /// The DASH Period this segment is listed in; `None` only for a gap
    /// placeholder cut before the program's first Period opened.
    pub period: Option<PeriodAnchor>,
    /// The origin instance (`hls_runtime::server::HlsOrigin::instance`) of
    /// the program that cut this segment: this program's own, or a
    /// predecessor's whose segments are still in the DASH window.
    pub instance: u64,
}

impl DashWindowSegment {
    /// Where this segment ends on the program's timeline, nanoseconds.
    pub fn end_ns(&self) -> u64 {
        let lasting = Duration::try_from_secs_f64(self.duration_secs).unwrap_or(Duration::ZERO);
        self.place
            .position_ns
            .saturating_add(u64::try_from(lasting.as_nanos()).unwrap_or(u64::MAX))
    }
}

/// Where a segment stands on the presentation.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct SegmentPlace {
    /// The number a resource route and an HLS playlist show the segment
    /// under: the program's number plus the offset carried over from a program
    /// a reconnect replaced, so it keeps counting up across a reconnect.
    pub number: u64,
    /// The segment's start on the program's own monotonic timeline, in
    /// nanoseconds: `0` for the program's first segment, never reset as the
    /// window slides.
    pub position_ns: u64,
    /// The media time, on the `tfdt` clock, at which the segment starts, in
    /// nanoseconds: the media clock may start anew, unlike `position_ns`;
    /// `None` when the segmenter did not state it.
    pub media_start_ns: Option<u64>,
    /// Where each track's samples in the segment start and how long they last,
    /// in the track's own timescale: what the MPD's `SegmentTimeline` states.
    pub tracks: Arc<[(TrackId, TrackSpan)]>,
}

/// The identity of one DASH Period, fixed when the Period opens and never
/// changed by an MPD update: ISO/IEC 23009-1 §5.4.1 keeps `Period@id` across
/// updates, and the Period's `@start` and `@presentationTimeOffset` are derived
/// from its first segment, so neither may move as the window slides past that
/// segment (§5.3.2.1/§5.3.2.2).
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct PeriodAnchor {
    /// How many Periods the presentation opened before this one: `Period@id`.
    pub ordinal: u64,
    /// The Period's first segment: its position is `Period@start`, and the
    /// media time its tracks start at is `@presentationTimeOffset`.
    pub first: SegmentPlace,
    /// The ordinal of the Period this one is period-connected to (ISO/IEC
    /// 23009-1 §5.3.2.4): the previous Period, when this one opened only
    /// because the numbering skipped the replaced program's unfinished segment
    /// and the init segment stayed the same.
    pub connected_to: Option<u64>,
    /// The ordinal of the first Period of the run of period-connected Periods
    /// this one belongs to, which names their shared asset (§5.8.4.10).
    pub asset: Option<u64>,
}

impl PresentationEpoch {
    /// The epoch a program publishes under: the public numbers before its
    /// first segment, its media timeline start, the first public number the
    /// presentation ever served and the presentation's start.
    ///
    /// `first_number` is above [`FIRST_SEGMENT_NUMBER`] for a presentation
    /// whose numbering begins higher (a DVR archive floor).
    pub const fn of(
        seq_offset: u64,
        media_start_ns: u64,
        first_number: u64,
        presentation_origin: Timestamp,
    ) -> Self {
        PresentationEpoch {
            seq_offset,
            media_start_ns,
            first_number,
            presentation_origin,
        }
    }

    /// The first program of a presentation: segment numbering starts at
    /// [`FIRST_SEGMENT_NUMBER`], the media timeline at zero.
    pub const fn first(presentation_origin: Timestamp) -> Self {
        PresentationEpoch {
            seq_offset: 0,
            media_start_ns: 0,
            first_number: FIRST_SEGMENT_NUMBER,
            presentation_origin,
        }
    }
}

impl PresentationEpoch {
    /// The successor program's epoch: its first public number follows the
    /// predecessor's `seq_offset` segments, and its media timeline starts
    /// `media_start_ns` in, while the presentation keeps its first number and
    /// start.
    pub const fn continued(self, seq_offset: u64, media_start_ns: u64) -> Self {
        PresentationEpoch {
            seq_offset,
            media_start_ns,
            first_number: self.first_number,
            presentation_origin: self.presentation_origin,
        }
    }
}

/// Why [`PresentationEpoch::successor`] could not place the next programme.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum EpochError {
    /// The first public number would not fit a `u64`.
    #[error("the first public number does not fit a u64")]
    NumberOverflow,
    /// The successor's numbering starts below the number the predecessor's numbering has reached:
    /// the numbering went backwards, which a continuation never does.
    #[error(
        "the successor starts at number {next_number}, below the number {first_number} the predecessor reached"
    )]
    #[non_exhaustive]
    NumberingRegressed {
        /// The first public number the successor would serve.
        next_number: u64,
        /// The first public number the predecessor's numbering leaves free.
        first_number: u64,
    },
    /// The media timeline start does not fit a `u64` of nanoseconds.
    #[error("the media timeline start does not fit a u64 of nanoseconds")]
    MediaStartOverflow,
}

impl EpochError {
    /// Builds [`Self::NumberingRegressed`].
    #[must_use]
    pub fn numbering_regressed(next_number: u64, first_number: u64) -> Self {
        Self::NumberingRegressed {
            next_number,
            first_number,
        }
    }
}

impl PresentationEpoch {
    /// The epoch of the programme that publishes with public numbers after `seq_offset`.
    ///
    /// Without a `previous` epoch this is the presentation's first programme: the presentation's
    /// first number is its own (`seq_offset + 1`, so an archive floor above 0 counts),
    /// its media timeline starts at 0 and `first_origin` (the caller's wall clock reading) is
    /// the presentation's start. With one, the first number and the start are the
    /// presentation's own, and the media timeline starts where `previous` ends: `previous` stands for the point
    /// the numbering and the timeline have reached (its first number and start, or, once
    /// continued with [`Self::continued`], the end of its last segment), plus one
    /// `target_duration` for each number the successor skips.
    ///
    /// # Errors
    /// [`EpochError`] for a number or a time that does not fit a `u64`, or a `seq_offset` below
    /// the presentation's first number; nothing wraps or clamps.
    pub fn successor(
        previous: Option<PresentationEpoch>,
        seq_offset: u64,
        target_duration: Duration,
        first_origin: Timestamp,
    ) -> Result<Self, EpochError> {
        let next_number = seq_offset
            .checked_add(1)
            .ok_or(EpochError::NumberOverflow)?;
        let Some(previous) = previous else {
            return Ok(PresentationEpoch::of(
                seq_offset,
                0,
                next_number,
                first_origin,
            ));
        };
        let own_first = previous
            .seq_offset
            .checked_add(1)
            .ok_or(EpochError::NumberOverflow)?;
        let slots = next_number
            .checked_sub(own_first)
            .ok_or(EpochError::NumberingRegressed {
                next_number,
                first_number: own_first,
            })?;
        let media_start_ns = u128::from(slots)
            .checked_mul(target_duration.as_nanos())
            .and_then(|nanos| u64::try_from(nanos).ok())
            .and_then(|nanos| nanos.checked_add(previous.media_start_ns))
            .ok_or(EpochError::MediaStartOverflow)?;
        Ok(previous.continued(seq_offset, media_start_ns))
    }
}

impl MpdStamp {
    /// The stamp of the state `state` is in now.
    pub fn of(state: &DashState, media: u64, origin: u64) -> Self {
        MpdStamp {
            media,
            origin,
            tracks: state.track_epoch(),
        }
    }

    /// This stamp with a newer media publish counter.
    pub const fn with_media(self, media: u64) -> Self {
        MpdStamp { media, ..self }
    }
}

/// Where a program's DASH Periods stand: the Period now open and what the
/// last segment was cut under.
///
/// A media segment opens a new Period after a gap placeholder, when its init
/// generation differs from the previous segment's (a Period has one fixed set
/// of encoded versions, ISO/IEC 23009-1 §5.3.2.4), or when it is a continued
/// program's first segment and the numbering skipped the replaced program's
/// unfinished segment, which no origin serves; otherwise it joins the open one.
#[derive(Debug, Clone, Default)]
#[non_exhaustive]
pub struct PeriodCursor {
    anchor: Option<PeriodAnchor>,
    last: Option<(bool, Generation, u64)>,
    skipped_numbers: bool,
}

impl PeriodCursor {
    /// The Period a media segment at `segment`, cut under `generation`, would
    /// be listed in.
    ///
    /// A Period opened only because numbers were skipped keeps the init
    /// segment, so it is period-connected to the open one (§5.3.2.4:
    /// equivalent Initialization Segments, timestamps non-continuous across
    /// the skipped segment; DASH-IF IOP 4.3 4.11.4.2). A segment the
    /// segmenter marked discontinuous also opens a new Period: the source
    /// timeline broke.
    fn anchor_for(
        &self,
        generation: Generation,
        segment: &SegmentPlace,
        discontinuous: bool,
    ) -> PeriodAnchor {
        let same_init = matches!(self.last, Some((false, last, _)) if last == generation);
        match &self.anchor {
            Some(open) if same_init && !self.skipped_numbers && !discontinuous => open.clone(),
            previous => {
                let connected = previous.as_ref().filter(|_| same_init);
                PeriodAnchor {
                    ordinal: previous.as_ref().map_or(0, |p| p.ordinal.saturating_add(1)),
                    first: segment.clone(),
                    connected_to: connected.map(|p| p.ordinal),
                    asset: connected.map(|p| p.asset.unwrap_or(p.ordinal)),
                }
            }
        }
    }

    /// Take one drained segment: a media segment adopts the Period it belongs
    /// in, a gap placeholder only records what came before it.
    fn advance(
        &mut self,
        gap: bool,
        generation: Generation,
        segment: &SegmentPlace,
        discontinuous: bool,
    ) -> Option<PeriodAnchor> {
        if !gap {
            self.anchor = Some(self.anchor_for(generation, segment, discontinuous));
        }
        self.last = Some((gap, generation, segment.number));
        self.skipped_numbers = false;
        self.anchor.clone()
    }

    /// This cursor as the successor program sees it: its origin numbers init
    /// generations from the first generation again, with the predecessor's
    /// last init seeded as that generation, and its first segment is
    /// `first_public_seq`.
    pub fn continued(&self, first_public_seq: u64) -> Self {
        PeriodCursor {
            anchor: self.anchor.clone(),
            skipped_numbers: self
                .last
                .is_some_and(|(_, _, number)| number.saturating_add(1) != first_public_seq),
            last: self
                .last
                .map(|(gap, _, number)| (gap, FIRST_INIT_GENERATION, number)),
        }
    }
}

/// One `Period` element's plan: the Period's identity and the track specs its
/// `Representation` is selected from.
struct PeriodPlan<'a> {
    anchor: PeriodAnchor,
    /// The origin instance (`HlsOrigin::instance`) whose init segment the
    /// Period names.
    instance: u64,
    /// The init generation the Period's last segment was cut under.
    init_generation: Generation,
    /// The segment being cut, when it belongs to this Period: the next after its last closed
    /// segment, under the same init generation, on the same media timeline.
    open: Option<OpenSegment>,
    specs: Vec<TrackSpec>,
    /// The segments of the window the Period lists, at least one.
    segments: &'a [DashWindowSegment],
    /// Where the Period's last listed segment ends, when a later Period or a
    /// gap follows: `@duration` ends there.
    end_ns: Option<u64>,
}

/// One Period of the MPD: a run of consecutive media segments of one Period.
struct PeriodRun<'a> {
    segments: &'a [DashWindowSegment],
    /// A gap placeholder or the first segment of the next Period follows it.
    ended: bool,
}

/// Split `window` into the runs that each become one Period: a run ends at a
/// gap placeholder (which belongs to no Period) and where the next Period
/// opens (an init generation change, see [`PeriodAnchor`]).
fn period_runs(window: &[DashWindowSegment]) -> Vec<PeriodRun<'_>> {
    let mut runs: Vec<PeriodRun<'_>> = window
        .chunk_by(|one, next| one.gap == next.gap && one.period == next.period)
        .filter(|run| !run[0].gap)
        .map(|segments| PeriodRun {
            segments,
            ended: true,
        })
        .collect();
    if let (Some(last), Some(newest)) = (runs.last_mut(), window.last()) {
        last.ended = newest.gap;
    }
    runs
}

/// Select the first of `specs` that produces a derivable RFC 6381 codec
/// string, preferring a video-shaped codec over any other kind (audio, or a
/// future codec this classifier doesn't recognise).
///
/// Two passes over `specs`, each in original (PMT) order: video-classified
/// tracks first, then every other track. Within each pass, the first track
/// that [`DashPackager`] accepts wins. A routine multiplex's first
/// elementary stream is often teletext, DSM-CC or SCTE-35 — an opaque data
/// track with no derivable codec string — and rejecting the whole MPD for it
/// would serve a permanent error even though a representable video or audio
/// track sits right behind it.
pub fn select_representable_track(specs: &[TrackSpec]) -> Option<TrackSpec> {
    specs
        .iter()
        .filter(|s| s.config.is_video())
        .find(|s| track_is_representable(s))
        .or_else(|| specs.iter().find(|s| track_is_representable(s)))
        .cloned()
}

/// `true` if `spec`'s codec produces a derivable RFC 6381 codec string —
/// determined by actually trial-packaging a one-track MPD through the real
/// [`DashPackager`], rather than re-deriving its (private) codec-support list
/// here, which could silently drift from it.
fn track_is_representable(spec: &TrackSpec) -> bool {
    // The rendered document is discarded: only whether the track packages
    // matters, so the declared buffer time is immaterial.
    DashPackager::new(Duration::ZERO)
        .render(
            core::slice::from_ref(spec),
            &SegmentSummaryLog::with_capacity(LogCapacity::Unbounded),
        )
        .is_ok()
}

/// What an MPD needs beyond one [`DashState`]: the track specs of a replaced
/// program whose segments the window still lists, the segment being cut, and
/// how the origin serves tracks.
pub trait DashServing {
    /// The track specs that describe `segment` of the retained program that
    /// cut segments under `instance`, or `None` if no retained program did.
    fn retained_track_specs_at(&self, instance: u64, segment: SegmentSeq)
    -> Option<Vec<TrackSpec>>;

    /// Whether the origin answers for one track of a multiplexed segment: the
    /// names `track-{track_id}-{name}`, where `{name}` is an ordinary init or
    /// segment name, serve that resource with the one track in it.
    ///
    /// Then each audio and video track of a multiplexed program is an
    /// `AdaptationSet` of its own, as DASH-IF IOP 4.3 asks (3.2.1: only
    /// non-multiplexed Representations, each with a single media component); a
    /// browser refuses a segment with more tracks than its `Representation`
    /// names. Otherwise the MPD describes one track of the program.
    fn serves_tracks(&self) -> bool {
        false
    }

    /// The segment being cut, or `None` when none is.
    fn open_segment(&self) -> Option<OpenSegment> {
        None
    }
}

/// The segment a program is cutting: what a low-latency MPD lists after the closed ones.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct OpenSegment {
    /// Its public number, see [`SegmentPlace::number`].
    pub number: u64,
    /// The init generation it is cut under.
    pub generation: Generation,
    /// It opens a new media timeline.
    pub discontinuous: bool,
    /// Where each track's samples in the parts so far start and how long they last.
    pub tracks: Arc<[(TrackId, TrackSpan)]>,
}

impl OpenSegment {
    /// The segment `number`, cut under `generation`, that holds `tracks`.
    pub fn new(
        number: u64,
        generation: Generation,
        discontinuous: bool,
        tracks: impl Into<Arc<[(TrackId, TrackSpan)]>>,
    ) -> Self {
        OpenSegment {
            number,
            generation,
            discontinuous,
            tracks: tracks.into(),
        }
    }
}

/// One program's DASH origin state: the window of closed segments, the
/// track-spec log, the Period cursor and the rendered-MPD cache, all shared by
/// every request for the program's manifest.
pub struct DashState {
    window: Mutex<VecDeque<DashWindowSegment>>,
    capacity: usize,
    track_specs: Mutex<Vec<(u32, Vec<TrackSpec>)>>,
    track_epoch: AtomicU64,
    presentation_origin: Timestamp,
    epoch: PresentationEpoch,
    period: Mutex<PeriodCursor>,
    instance: u64,
    cache: Mutex<MpdCache>,
    rates: TrackRates,
}

/// What a replacement program continues from its predecessor: the public
/// segment numbering (the HLS media sequence offset, the DVR archive's index,
/// DASH `startNumber`) and the program timeline (the DASH window and the DVR's
/// `start_pts_ns`), which a fresh program would otherwise restart from
/// segment 1 and position 0.
#[derive(Debug, Clone, Copy)]
#[non_exhaustive]
pub struct PresentationEpoch {
    /// The public numbers before this program's first segment.
    pub seq_offset: u64,
    /// Where this program's media timeline starts: the end of the last segment of the program it
    /// continues. `0` for the first program.
    pub media_start_ns: u64,
    /// The first public number the presentation ever served.
    pub first_number: u64,
    /// The presentation's start: `MPD@availabilityStartTime`, which an update
    /// of a dynamic MPD must not change (ETSI TS 103 285 4.8.3).
    pub presentation_origin: Timestamp,
}

impl DashState {
    /// `inherited` is the predecessor's DASH window: its newest segments stay
    /// listed (and age out as this program's segments arrive) so a Period
    /// whose segments are still inside the time-shift buffer is not withdrawn
    /// (ISO/IEC 23009-1 §5.3.9.5.3, §5.4.1).
    pub fn new(
        window_segments: NonZeroUsize,
        epoch: PresentationEpoch,
        period: PeriodCursor,
        instance: u64,
        inherited: &[DashWindowSegment],
    ) -> Self {
        let capacity = window_segments.get();
        let kept = &inherited[inherited.len().saturating_sub(capacity)..];
        DashState {
            epoch,
            period: Mutex::new(period),
            instance,
            window: Mutex::new(kept.iter().cloned().collect()),
            capacity,
            track_specs: Mutex::new(Vec::new()),
            track_epoch: AtomicU64::new(0),
            presentation_origin: epoch.presentation_origin,
            cache: Mutex::new(MpdCache::default()),
            rates: TrackRates::default(),
        }
    }

    /// The bit rates `Representation@bandwidth` states.
    pub fn rates(&self) -> &TrackRates {
        &self.rates
    }

    /// The presentation's start: `MPD@availabilityStartTime`'s source.
    pub fn presentation_origin(&self) -> Timestamp {
        self.presentation_origin
    }

    /// The presentation numbering this program continues.
    pub fn epoch(&self) -> PresentationEpoch {
        self.epoch
    }

    /// The origin instance of the program this state belongs to.
    pub fn instance(&self) -> u64 {
        self.instance
    }

    /// The configured window depth, segments.
    pub fn capacity(&self) -> usize {
        self.capacity
    }

    /// A counter bumped by every change to the track-spec log: part of an MPD
    /// cache stamp.
    pub fn track_epoch(&self) -> u64 {
        self.track_epoch.load(Ordering::Acquire)
    }

    /// Replace the newest track specs (the log's latest entry).
    pub fn set_track_specs(&self, specs: Vec<TrackSpec>) {
        let mut log = lock(&self.track_specs);
        match log.last_mut() {
            Some((_, latest)) => *latest = specs,
            None => log.push((0, specs)),
        }
        self.track_epoch.fetch_add(1, Ordering::Release);
    }

    /// Start a track-spec entry describing the segments from `first_segment`
    /// on, and append its later changes to that entry.
    pub fn begin_track_specs(&self, first_segment: SegmentSeq, specs: Vec<TrackSpec>) {
        let first = first_segment.value();
        let mut log = lock(&self.track_specs);
        match log.last_mut() {
            Some((from, latest)) if *from >= first => *latest = specs,
            _ => log.push((first, specs)),
        }
        self.track_epoch.fetch_add(1, Ordering::Release);
    }

    /// The newest track specs.
    pub fn track_specs(&self) -> Vec<TrackSpec> {
        lock(&self.track_specs)
            .last()
            .map(|(_, specs)| specs.clone())
            .unwrap_or_default()
    }

    /// The track specs that describe `segment`.
    pub fn track_specs_at(&self, segment: SegmentSeq) -> Vec<TrackSpec> {
        let log = lock(&self.track_specs);
        log.iter()
            .rev()
            .find(|(from, _)| *from <= segment.value())
            .or_else(|| log.first())
            .map(|(_, specs)| specs.clone())
            .unwrap_or_default()
    }

    /// How many entries the track-spec log holds.
    pub fn track_spec_log_len(&self) -> usize {
        lock(&self.track_specs).len()
    }

    fn retire_track_specs_before(&self, oldest: SegmentSeq) {
        let mut log = lock(&self.track_specs);
        while log.len() > 1 && log[1].0 <= oldest.value() {
            log.remove(0);
            self.track_epoch.fetch_add(1, Ordering::Release);
        }
    }

    /// Absorb every media segment `window` yields, in order — the segments a
    /// caller's `Trunk` segment cursor produced since its last drain
    /// (`media_plane::Trunk::subscribe_segments`). Every segment passes
    /// through here once, so this is where its DASH Period is fixed;
    /// `generation_of` names the init generation each segment was cut under.
    pub fn drain(
        &self,
        window: &mut impl Iterator<Item = SegmentCursorItem>,
        limits: &Limits,
        generation_of: impl Fn(SegmentSeq) -> Generation,
    ) {
        let mut kept = lock(&self.window);
        let mut period = lock(&self.period);
        for item in window {
            let SegmentCursorItem::Segment(entry) = item else {
                continue;
            };
            if kept.len() == self.capacity {
                kept.pop_front();
            }
            let gap = entry.bytes.is_empty();
            let init_generation = generation_of(entry.sequence_number);
            let spans = segment_track_spans(&entry.bytes, limits).unwrap_or_default();
            self.rates.measure(&entry.bytes, entry.duration, &spans);
            let place = SegmentPlace {
                number: self
                    .epoch
                    .seq_offset
                    .saturating_add(u64::from(entry.sequence_number.value())),
                position_ns: entry.timeline_position.as_nanos(),
                media_start_ns: entry
                    .media_start
                    .map(|start| u64::try_from(start.as_nanos()).unwrap_or(u64::MAX)),
                tracks: spans.into(),
            };
            kept.push_back(DashWindowSegment {
                segment_seq: entry.sequence_number,
                duration_secs: entry.duration.as_secs_f64(),
                gap,
                init_generation,
                period: period.advance(gap, init_generation, &place, entry.discontinuous),
                place,
                instance: self.instance,
            });
        }
        if let Some(oldest) = kept.iter().find(|s| s.instance == self.instance) {
            self.retire_track_specs_before(oldest.segment_seq);
        }
    }

    /// Every segment currently in the window, oldest first.
    pub fn window_segments(&self) -> Vec<DashWindowSegment> {
        lock(&self.window).iter().cloned().collect()
    }

    /// The Period cursor after every segment published so far.
    pub fn period_cursor(&self) -> PeriodCursor {
        lock(&self.period).clone()
    }

    /// The MPD `flavour` rendered from the state `stamp` was read from,
    /// computed once per [`MpdStamp`]: a concurrent request waits for the one
    /// render rather than repeating it, and the cache lock is never held
    /// across a render.
    ///
    /// `render` is what produces the MPD; it is called only on a cache miss.
    pub fn cached_mpd(
        &self,
        stamp: &MpdStamp,
        flavour: DashFlavour,
        render: impl FnOnce() -> Option<String>,
    ) -> Option<String> {
        let mut cache = lock(&self.cache);
        if cache.stamp.as_ref() != Some(stamp) {
            cache.entries.clear();
            cache.stamp = Some(stamp.clone());
        }
        let cell = Arc::clone(cache.entries.entry(flavour).or_default());
        drop(cache);
        cell.get_or_init(render).clone()
    }
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// What a rendered MPD was produced from: the media publish counter, the
/// origin's setter epoch and the track-spec log's epoch, read **before**
/// rendering so a change that lands mid-render only ever leaves the cached MPD
/// older than its stamp claims.
#[derive(Clone, PartialEq, Eq, Debug)]
#[non_exhaustive]
pub struct MpdStamp {
    /// The media timeline's publish counter (`media_plane::Trunk::generation`).
    pub media: u64,
    /// The origin's setter epoch (`hls_runtime::server::HlsOrigin::render_epoch`).
    pub origin: u64,
    /// The track-spec log's epoch ([`DashState::track_epoch`]).
    pub tracks: u64,
}

#[derive(Default)]
struct MpdCache {
    stamp: Option<MpdStamp>,
    entries: HashMap<DashFlavour, Arc<OnceLock<Option<String>>>>,
}

/// What an MPD is rendered from, beside the program's [`DashState`].
///
/// The target and the part target have no default: [`render_mpd_at`] refuses a request without
/// them.
#[derive(Clone, Copy)]
#[non_exhaustive]
pub struct MpdRequest<'a> {
    /// The presentation's name, which its `AssetIdentifier` carries.
    pub name: &'a str,
    /// The segments to list, oldest first ([`DashState::window_segments`]).
    pub window: &'a [DashWindowSegment],
    /// The limits the MPD keeps to.
    pub limits: &'a broadcast_dash::limits::Limits,
    /// The presentation's start: `MPD@availabilityStartTime`.
    pub origin: Timestamp,
    /// The time of the render: `MPD@publishTime`.
    pub published: Timestamp,
    /// The configured target of a full segment.
    pub target_duration: Duration,
    /// The configured target of a part.
    pub part_target: Duration,
    /// `MPD@minBufferTime`.
    pub min_buffer_time: Duration,
    /// The flavour to render.
    pub flavour: DashFlavour,
    /// What the origin serves beside the program's own closed segments.
    pub serving: Option<&'a dyn DashServing>,
}

impl<'a> MpdRequest<'a> {
    /// The standard MPD of `window`, rendered at the presentation's start `origin`.
    #[must_use]
    pub const fn new(
        name: &'a str,
        window: &'a [DashWindowSegment],
        origin: Timestamp,
        limits: &'a broadcast_dash::limits::Limits,
    ) -> Self {
        MpdRequest {
            name,
            window,
            limits,
            origin,
            published: origin,
            target_duration: Duration::ZERO,
            part_target: Duration::ZERO,
            min_buffer_time: Duration::ZERO,
            flavour: DashFlavour::Standard,
            serving: None,
        }
    }

    /// Sets [`Self::published`].
    #[must_use]
    pub const fn with_published(mut self, published: Timestamp) -> Self {
        self.published = published;
        self
    }

    /// Sets [`Self::target_duration`].
    #[must_use]
    pub const fn with_target_duration(mut self, target_duration: Duration) -> Self {
        self.target_duration = target_duration;
        self
    }

    /// Sets [`Self::part_target`].
    #[must_use]
    pub const fn with_part_target(mut self, part_target: Duration) -> Self {
        self.part_target = part_target;
        self
    }

    /// Sets [`Self::min_buffer_time`].
    #[must_use]
    pub const fn with_min_buffer_time(mut self, min_buffer_time: Duration) -> Self {
        self.min_buffer_time = min_buffer_time;
        self
    }

    /// Sets [`Self::flavour`].
    #[must_use]
    pub const fn with_flavour(mut self, flavour: DashFlavour) -> Self {
        self.flavour = flavour;
        self
    }

    /// Sets [`Self::serving`].
    #[must_use]
    pub const fn with_serving(mut self, serving: &'a dyn DashServing) -> Self {
        self.serving = Some(serving);
        self
    }
}

/// Render the MPD of a program's window.
///
/// Each run of media segments of one Period is its own `Period` element
/// (ISO/IEC 23009-1 §5.3.2). A Period opens at the first segment after a gap
/// placeholder and at the first segment of a new init generation, including
/// the first segment of a reloaded program whose init differs from the one it
/// replaced.
///
/// Every segment is stated as it is: a `SegmentTimeline` whose `S@t` is the
/// segment's own media time and `S@d` its real duration, addressed by
/// `$Number$` from the window's oldest segment of the Period (§5.3.9.6), so the
/// MPD is true whatever the key frame spacing makes the segments last.
/// `timeShiftBufferDepth` is the time the listed segments span and, until the
/// window has filled once, at least the capacity of the window in target
/// durations; it is never less than the `suggestedPresentationDelay`.
///
/// A Period is identified by its [`PeriodAnchor`], fixed when it opened, so an
/// MPD update never changes it (§5.4.1):
///
/// - `@id` is the Period's ordinal in the presentation (§5.3.2.2: unique,
///   present and unchanged in a dynamic MPD);
/// - `@start` is its first segment's place on the program's timeline, which
///   already counts any time the source had no media, and a Period followed
///   by another or by a gap carries `@duration` to the end of its last listed
///   segment (§5.3.2.1);
/// - a replaced program's Period stays listed, with its own init URL, while
///   its segments are in the window, so nothing inside the time-shift buffer
///   is withdrawn (§5.3.9.5.3);
/// - `@presentationTimeOffset` is the media time its tracks started at, so the
///   first segment presents at the Period start (§5.3.9.5; DASH-IF IOP 4.3
///   4.11.4.2).
///
/// A Period opened at an init change is neither period-continuous nor
/// period-connected (§5.3.2.4: both need functionally equivalent
/// Initialization Segments), so no
/// `urn:mpeg:dash:period-continuity:2015`/`period-connectivity:2015`
/// descriptor is written, and no `AssetIdentifier` (DASH-IF IOP 5.5.1 forbids
/// one for a Period without a known continuation).
///
/// A continued program whose init is unchanged stays in the open Period unless
/// its numbering skipped the replaced program's unfinished segment, which no
/// origin serves. Then the open Period is early terminated at its last
/// finished segment (§5.3.2.1) and the next Period opens at the first new
/// segment, as DASH-IF IOP 4.3 4.11.4.2 prescribes for a service whose media
/// resumes after an outage: the same `AdaptationSet@id` and
/// `Representation@id`, an equivalent `AssetIdentifier` ([`ASSET_ID_SCHEME`])
/// on both Periods so their Adaptation Sets are associated, and a
/// `urn:mpeg:dash:period-connectivity:2015` descriptor naming the earlier
/// Period's `@id` while that Period is listed (§5.3.2.4: the identical init
/// allows connectivity; the skipped segment rules out continuity).
///
/// `Err(DurationError)` when a duration the MPD needs is zero or invalid.
/// `Ok(None)` if no track in the window's specs is representable (nothing
/// recorded yet, or every recorded track is opaque), no segment has closed or
/// a Period cannot be rendered.
pub fn render_mpd_at(
    state: &DashState,
    request: &MpdRequest<'_>,
) -> Result<Option<String>, DurationError> {
    for (field, duration) in [
        ("target_duration", request.target_duration),
        ("part_target", request.part_target),
    ] {
        if duration.is_zero() {
            return Err(DurationError::ZeroDuration { field });
        }
    }
    let plans = period_plans(state, request);
    let mut template: Option<Mpd> = None;
    let mut periods: Vec<Period> = Vec::new();
    let mut rendered: Vec<u64> = Vec::new();
    let mut delay = None;
    for plan in &plans {
        let Some(mut parsed) = tracks::render_period(request, plan, &state.rates)? else {
            continue;
        };
        if parsed.periods.is_empty() {
            continue;
        }
        let mut period = parsed.periods.remove(0);
        delay = delay.max(parsed.suggested_presentation_delay);
        template.get_or_insert(parsed);
        let start = Duration::from_nanos(plan.anchor.first.position_ns);
        period.id = Some(plan.anchor.ordinal.to_string());
        period.start = Some(start);
        period.duration = plan
            .end_ns
            .map(|end| Duration::from_nanos(end.saturating_sub(plan.anchor.first.position_ns)));
        let asset = plan.anchor.asset.or_else(|| {
            plans
                .iter()
                .any(|later| later.anchor.asset == Some(plan.anchor.ordinal))
                .then_some(plan.anchor.ordinal)
        });
        if let Some(asset) = asset {
            let mut identifier = Descriptor::default();
            identifier.scheme_id_uri = ASSET_ID_SCHEME.to_owned();
            identifier.value = Some(format!("{}/{asset}", request.name));
            period.asset_identifier = Some(identifier);
        }
        if let Some(previous) = plan.anchor.connected_to
            && rendered.contains(&previous)
        {
            for adaptation_set in &mut period.adaptation_sets {
                let mut connectivity = Descriptor::default();
                connectivity.scheme_id_uri =
                    broadcast_dash::descriptors::SCHEME_PERIOD_CONNECTIVITY.to_owned();
                connectivity.value = Some(previous.to_string());
                adaptation_set.supplemental_properties.push(connectivity);
            }
        }
        rendered.push(plan.anchor.ordinal);
        periods.push(period);
    }
    let Some(mut template) = template else {
        return Ok(None);
    };
    template.kind = PresentationType::Dynamic;
    template.availability_start_time = Some(request.origin);
    template.publish_time = Some(request.published);
    template.suggested_presentation_delay = delay;
    template.time_shift_buffer_depth =
        Some(time_shift_buffer_depth(state, request).max(delay.unwrap_or_default()));
    template.periods = periods;
    Ok(template.to_xml().ok())
}

/// How far back a player may seek: the time the listed segments span and, until the
/// presentation has published a window of segments, at least the time the window will hold (a player
/// that read the little there is would take a live edge older than the clock).
fn time_shift_buffer_depth(state: &DashState, request: &MpdRequest<'_>) -> Duration {
    let target = request.target_duration;
    let (Some(first), Some(last)) = (request.window.first(), request.window.last()) else {
        return target;
    };
    let span = Duration::from_nanos(last.end_ns().saturating_sub(first.place.position_ns));
    let published = (last.place.number + 1).saturating_sub(state.epoch.first_number);
    if published >= state.capacity as u64 {
        return span.max(target);
    }
    let capacity = u32::try_from(state.capacity).unwrap_or(u32::MAX);
    span.max(target.saturating_mul(capacity))
}

/// The plans, one per Period element, of the window.
fn period_plans<'a>(state: &DashState, request: &MpdRequest<'a>) -> Vec<PeriodPlan<'a>> {
    let mut plans = Vec::new();
    for run in period_runs(request.window) {
        let (Some(head), Some(last)) = (run.segments.first(), run.segments.last()) else {
            continue;
        };
        let Some(anchor) = head.period.clone() else {
            continue;
        };
        let own = last.instance == state.instance;
        let specs = if own && run.ended {
            state.track_specs_at(head.segment_seq)
        } else if own {
            state.track_specs()
        } else {
            request
                .serving
                .and_then(|s| s.retained_track_specs_at(last.instance, last.segment_seq))
                .unwrap_or_default()
        };
        let follows = |open: &OpenSegment| {
            Some(open.number) == last.place.number.checked_add(1)
                && open.generation == last.init_generation
                && !open.discontinuous
        };
        plans.push(PeriodPlan {
            anchor,
            instance: last.instance,
            init_generation: last.init_generation,
            open: request
                .serving
                .filter(|_| own && !run.ended && request.flavour == DashFlavour::LowLatency)
                .and_then(DashServing::open_segment)
                .filter(follows),
            specs,
            segments: run.segments,
            end_ns: run.ended.then(|| last.end_ns()),
        });
    }
    plans
}

/// Format `t` as an ISO-8601 UTC timestamp (`YYYY-MM-DDTHH:MM:SSZ`), the
/// `MPD@availabilityStartTime`/`@publishTime` wire format (ISO/IEC 23009-1
/// §5.3.1.2 Table 3).
///
/// The spelling of [`format_xs_datetime`], the workspace's one `xs:dateTime`
/// writer; the `availabilityStartTime` every frozen golden pins is its
/// whole-second form of a whole-second origin.
///
/// # Errors
/// [`DateTimeError`] for an instant it cannot render.
pub fn format_iso8601(t: Timestamp) -> Result<String, DateTimeError> {
    format_xs_datetime(t)
}

/// Why an `xs:duration` could not be rendered.
#[derive(Debug, Clone, Copy, PartialEq, thiserror::Error)]
#[non_exhaustive]
pub enum DurationError {
    /// `secs` was NaN, infinite, negative, or too large to represent as a
    /// [`Duration`].
    #[error("invalid xs:duration input: {secs}")]
    #[non_exhaustive]
    InvalidInput {
        /// The rejected value.
        secs: f64,
    },
    /// A duration the MPD requires to be positive was zero.
    #[error("invalid xs:duration input: {field} is zero")]
    #[non_exhaustive]
    ZeroDuration {
        /// The named field the caller left at zero.
        field: &'static str,
    },
    /// A positive duration rounds to zero ticks at the selected timescale.
    #[error("target duration is shorter than one tick at the selected timescale")]
    #[non_exhaustive]
    ZeroTicks {
        /// The rejected duration in seconds.
        secs: f64,
    },
}

/// A whole/fractional second count as an `xs:duration` via
/// [`broadcast_dash::duration::xs_duration`] (the workspace's one
/// `xs:duration` spelling rule), without panicking on a bad input.
///
/// `secs` must be finite, strictly positive, and within [`Duration`]'s range
/// (`Duration::from_secs_f64` PANICS on NaN/negative/overflow — this returns
/// [`DurationError::InvalidInput`] instead). A zero/negative input is NOT
/// silently collapsed to `PT0S`: an invalid duration is a caller error, not a
/// valid zero.
pub fn xs_duration_secs(secs: f64) -> Result<String, DurationError> {
    if !secs.is_finite() || secs <= 0.0 {
        return Err(DurationError::InvalidInput { secs });
    }
    // `Duration::try_from_secs_f64` rejects NaN/inf/negative/overflow — far
    // larger than any realisable segment duration — as an `Err`, unlike the
    // panicking `from_secs_f64`.
    let d = Duration::try_from_secs_f64(secs).map_err(|_| DurationError::InvalidInput { secs })?;
    Ok(xs_duration(d))
}

/// One `Representation`: its track, how its resources are named and its rate.
struct Described {
    spec: TrackSpec,
    /// The track as the segments' own fragments number it.
    source_track: TrackId,
    /// What comes before the ordinary resource names.
    prefix: &'static str,
    /// The track id the ordinary resource names carry.
    file_track: &'static str,
    bits_per_second: Option<u64>,
    /// `@presentationTimeOffset`, in the track's timescale.
    presentation_time_offset: Option<u64>,
}

/// How long the segment under way is stated for a track: the target, or what the track holds of
/// it rounded up to a whole number of parts and one more.
fn lasting_of_open_segment(held: Duration, target: Duration, part: Duration) -> Duration {
    let parts = held.as_nanos().div_ceil(part.as_nanos().max(1)) + 1;
    let covered =
        u64::try_from(parts * part.as_nanos()).map_or(Duration::MAX, Duration::from_nanos);
    target.max(covered)
}

/// What a track states of a run: the number of leading segments left out, one `(start, duration)`
/// for each segment stated, and whether the last of them is the newest segment of the run.
struct Timeline {
    skipped: usize,
    parts: Vec<(u64, u64)>,
    to_the_newest: bool,
}

/// The segments of `run` as `track` states them. A segment holds its own start and duration; one
/// without the track keeps its number, see [`state_between`], and time without media shows as the
/// step to the next start. A segment that lasts nothing, or decodes before the one before it,
/// cannot be stated: the list begins after it, and after the oldest segments when it holds more
/// than `max_entries`.
fn track_timeline(
    run: &[DashWindowSegment],
    track: &TrackId,
    timescale: Timescale,
    max_entries: usize,
) -> Timeline {
    let mut skipped = 0;
    let mut parts: Vec<(u64, u64)> = Vec::new();
    let mut without: Vec<u64> = Vec::new();
    let mut decoded_before = 0;
    for (slot, segment) in run.iter().enumerate() {
        let Some((_, span)) = segment.place.tracks.iter().find(|(id, _)| id == track) else {
            if parts.is_empty() {
                skipped = slot + 1;
            } else {
                let lasting =
                    Duration::try_from_secs_f64(segment.duration_secs).unwrap_or_default();
                without.push(from_duration(lasting, timescale, Rounding::Nearest).max(1));
            }
            continue;
        };
        let follows = parts.is_empty() || span.start >= decoded_before;
        if span.duration == 0 || !follows || !state_between(&mut parts, &without, span.shown) {
            parts.clear();
            skipped = slot + usize::from(span.duration == 0);
        }
        without.clear();
        if span.duration > 0 {
            let end = parts.last().map_or(0, |(at, lasts)| at + lasts);
            parts.push((span.shown.max(end), span.duration));
            decoded_before = span.start;
        }
    }
    let dropped = parts.len().saturating_sub(max_entries);
    parts.drain(..dropped);
    Timeline {
        skipped: skipped + dropped,
        parts,
        to_the_newest: without.is_empty(),
    }
}

/// States the segments without the track, which last `without`, between the last of `parts` and
/// the next segment with it, at `next`: each as long as it is, and shorter where there is less
/// time, down to a tick taken from the end of the last of `parts` (a segment may hold the sound of
/// the ones after it). `false` when there is no such time.
fn state_between(parts: &mut Vec<(u64, u64)>, without: &[u64], next: u64) -> bool {
    let (Some(last), false) = (parts.last_mut(), without.is_empty()) else {
        return true;
    };
    let mut until = next.saturating_sub(without.len() as u64);
    if until <= last.0 {
        return false;
    }
    last.1 = last.1.min(until - last.0);
    let mut at = last.0 + last.1;
    for lasting in without {
        until += 1;
        let lasting = (*lasting).min(until - at);
        parts.push((at, lasting));
        at += lasting;
    }
    true
}

/// The `S` entries that state `parts`: a start only where it is not the end of the entry
/// before, a run for equal durations.
fn timeline_entries(parts: &[(u64, u64)]) -> Vec<TimelineEntry> {
    let mut entries: Vec<TimelineEntry> = Vec::new();
    let mut end = None;
    for &(start, duration) in parts {
        match entries.last_mut() {
            Some(last) if end == Some(start) && last.d == Some(duration) => last.r += 1,
            _ => {
                let mut entry = TimelineEntry::new(duration);
                entry.t = (end != Some(start)).then_some(start);
                entries.push(entry);
            }
        }
        end = Some(start.saturating_add(duration));
    }
    entries
}

/// One `Representation`: the segments of `plan` as the track's fragments state them. `None`
/// when the track has no segment there to state.
fn render_representation(
    request: &MpdRequest<'_>,
    plan: &PeriodPlan<'_>,
    described: &Described,
) -> Result<Option<Mpd>, DurationError> {
    let Described {
        spec,
        source_track,
        prefix,
        file_track,
        bits_per_second,
        presentation_time_offset,
    } = described;
    let timescale = spec.timescale;
    let MpdRequest {
        limits,
        target_duration,
        part_target,
        flavour,
        ..
    } = *request;
    let open = plan.open.as_ref();
    let Timeline {
        skipped,
        mut parts,
        to_the_newest,
    } = track_timeline(
        plan.segments,
        source_track,
        timescale,
        limits
            .max_timeline_entries
            .saturating_sub(usize::from(open.is_some())),
    );
    let Some(&(start, lasted)) = parts.last() else {
        return Ok(None);
    };
    let under_way = open
        .filter(|_| to_the_newest)
        .and_then(|open| Some(open.tracks.iter().find(|(id, _)| id == source_track)?.1));
    let mut open_lasting = None;
    if let Some(span) = under_way {
        let held = to_duration(span.duration, timescale, Rounding::Floor);
        let lasting = lasting_of_open_segment(held, target_duration, part_target);
        let ticks = from_duration(lasting, timescale, Rounding::Nearest);
        if ticks == 0 {
            return Err(DurationError::ZeroTicks {
                secs: lasting.as_secs_f64(),
            });
        }
        open_lasting = Some(lasting);
        let end = start.saturating_add(lasted);
        parts.push((span.shown.max(end), ticks));
    }
    let mut log = SegmentSummaryLog::with_capacity(LogCapacity::Unbounded);
    for (start, duration) in &parts {
        let part = TrackPart {
            track: spec.track_id,
            start: *start,
            duration: *duration,
            timescale: timescale.get(),
            bytes: bits_per_second.map_or(0, |rate| rates::bytes_over(rate, *duration, timescale)),
            samples: 0,
        };
        if log.push_part(&part, true).is_err() {
            return Ok(None);
        }
    }
    let init_template = format!(
        "{prefix}init-{file_track}-{}-{}.mp4",
        plan.instance,
        plan.init_generation.value()
    );
    let media_template = format!("{prefix}seg-{file_track}-$Number$.m4s");
    let Ok(availability_start_time) = format_iso8601(request.origin) else {
        return Ok(None);
    };
    let mut packager = DashPackager {
        dynamic: true,
        addressing: Addressing::Timeline,
        start_number: plan.segments[0].place.number + skipped as u64,
        init_template,
        media_template: media_template.clone(),
        media_template_time: media_template,
        publish_time: Some(availability_start_time.clone()),
        availability_start_time: Some(availability_start_time),
        minimum_update_period: Some(if flavour == DashFlavour::LowLatency {
            xs_duration_secs(part_target.as_secs_f64().max(MIN_DURATION_SECS))?
        } else {
            xs_duration(Duration::ZERO)
        }),
        segments: vec![TrackSegments {
            track_id: spec.track_id,
            durations: parts.iter().map(|(_, duration)| *duration).collect(),
        }],
        ..DashPackager::new(request.min_buffer_time)
    };
    packager
        .inband_event_streams
        .push(transmux::InbandEventStream {
            scheme_id_uri: "urn:scte:scte35:2013:bin".to_string(),
            value: None,
        });
    let Ok(xml) = packager.render(core::slice::from_ref(spec), &log) else {
        return Ok(None);
    };
    let Ok(mut mpd) = Mpd::parse_with(xml.as_bytes(), limits) else {
        return Ok(None);
    };
    let entries = timeline_entries(&parts);
    let lead_secs = ((target_duration.as_secs_f64() - part_target.as_secs_f64()).max(0.0)
        * MILLIS_PER_SEC_F64)
        .round()
        / MILLIS_PER_SEC_F64;
    if flavour == DashFlavour::LowLatency {
        mpd.suggested_presentation_delay =
            open_lasting.map(|lasting| lasting + Duration::from_secs_f64(lead_secs));
    }
    for template in mpd
        .periods
        .iter_mut()
        .flat_map(|p| p.adaptation_sets.iter_mut())
        .flat_map(|a| a.representations.iter_mut())
        .filter_map(|r| r.segment.template.as_mut())
    {
        if let Some(timeline) = template.multi.timeline.as_mut() {
            timeline.entries.clone_from(&entries);
        }
        template.multi.base.presentation_time_offset =
            presentation_time_offset.filter(|ticks| *ticks > 0);
        if flavour == DashFlavour::LowLatency {
            template.multi.base.availability_time_offset = Some(lead_secs);
            template.multi.base.availability_time_complete = Some(false);
        }
    }
    if flavour == DashFlavour::LowLatency && mpd.service_descriptions.is_empty() {
        use broadcast_dash::{Latency, ServiceDescription};
        let part_target_ms = u32::try_from(part_target.as_millis().max(1)).unwrap_or(u32::MAX);
        let mut latency = Latency::default();
        latency.target = Some(u64::from(part_target_ms) * LATENCY_TARGET_PARTS);
        let mut sd = ServiceDescription::default();
        sd.id = Some(0);
        sd.latencies.push(latency);
        mpd.service_descriptions.push(sd);
    }
    Ok(Some(mpd))
}
