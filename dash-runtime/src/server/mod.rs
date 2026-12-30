//! DASH live-origin engine (issue #4229): Period planning, the MPD assembly
//! over [`broadcast_dash`] and the per-program state a dynamic MPD is served
//! from — the DASH counterpart of `hls_runtime::server`.
//!
//! # Sans-IO shape
//!
//! Nothing here is async, opens a socket or reads a clock. A caller drains its
//! segment window into a [`DashState`], assembles the periods with
//! [`period_plans`]/[`render_period_document`] and places them in one MPD with
//! [`assemble_mpd`], passing the presentation `origin` (the wall-clock instant
//! the presentation began) to every render so a golden can freeze
//! `MPD@availabilityStartTime`. An adapter (an HTTP origin's DASH route) keeps
//! only the glue: resolve the program, call [`render_mpd_at`], turn `None`
//! into its own error status.
//!
//! # Periods
//!
//! Each run of consecutive media segments of one DASH Period becomes one
//! `Period` element (ISO/IEC 23009-1 §5.3.2). A Period opens at the first
//! segment after a gap placeholder and at the first segment of a new init
//! generation; [`PeriodAnchor`] is fixed when it opens, so an MPD update never
//! changes its `@id`, `@start`, `SegmentTemplate@startNumber` or
//! `@presentationTimeOffset` (§5.4.1).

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
use broadcast_core::units::{NANOS_PER_MILLI, NANOS_PER_SEC};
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

/// `SegmentTemplate@startNumber` of a presentation whose program never
/// recorded an epoch: a `Trunk` numbers its segments from `1` and never
/// renumbers.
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
    /// Standard DASH: no low-latency signalling, refreshed once per whole
    /// segment (`minimumUpdatePeriod` at the segment target).
    Standard,
    /// Low-latency DASH: adds only the LL fields on top of the same MPD — a
    /// `ServiceDescription`/`Latency` target derived from the part target,
    /// per-segment `availabilityTimeOffset` (segment target minus chunk) with
    /// `availabilityTimeComplete="false"`, and `minimumUpdatePeriod` at the
    /// chunk interval so a client refreshes the MPD as chunks land rather
    /// than once per segment.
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
    /// This segment's absolute start on the program's own monotonic timeline,
    /// in nanoseconds: `0` for the program's first segment, never reset as the
    /// window slides.
    pub timeline_position_ns: u64,
    /// The number a resource route and an HLS playlist show this segment
    /// under: the program's number plus the offset carried over from a program
    /// a reconnect replaced, so it keeps counting up across a reconnect.
    pub public_seq: u64,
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
    /// Where each track's samples in the segment start and how long they last,
    /// in the track's own timescale: what the MPD's `SegmentTimeline` states.
    pub tracks: Arc<[(TrackId, TrackSpan)]>,
}

impl DashWindowSegment {
    /// The segment's number and position on its program's timeline, every
    /// other field its default: a gap placeholder cut before any Period
    /// opened, which the caller then completes with [`Self::in_period`].
    pub fn new(
        segment_seq: SegmentSeq,
        duration_secs: f64,
        timeline_position_ns: u64,
        public_seq: u64,
    ) -> Self {
        DashWindowSegment {
            segment_seq,
            duration_secs,
            timeline_position_ns,
            public_seq,
            gap: false,
            init_generation: Generation::new(1),
            period: None,
            instance: 0,
            tracks: Arc::default(),
        }
    }

    /// Where this segment ends on the program's timeline, nanoseconds.
    pub fn end_ns(&self) -> u64 {
        let lasting = Duration::try_from_secs_f64(self.duration_secs).unwrap_or(Duration::ZERO);
        self.timeline_position_ns
            .saturating_add(u64::try_from(lasting.as_nanos()).unwrap_or(u64::MAX))
    }

    /// This segment's tracks start and last as `tracks` says.
    pub fn with_tracks(mut self, tracks: impl Into<Arc<[(TrackId, TrackSpan)]>>) -> Self {
        self.tracks = tracks.into();
        self
    }

    /// This segment as cut under `init_generation`, listed in `period`.
    pub fn in_period(mut self, period: Option<PeriodAnchor>, init_generation: Generation) -> Self {
        self.period = period;
        self.init_generation = init_generation;
        self
    }

    /// This segment as a gap placeholder.
    pub fn as_gap(mut self) -> Self {
        self.gap = true;
        self
    }

    /// This segment as cut by the origin `instance`.
    pub fn of_instance(mut self, instance: u64) -> Self {
        self.instance = instance;
        self
    }
}

/// Where a segment stands: its public number, its start on the program's
/// timeline and where each track's samples in it start.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct SegmentPlace {
    /// The segment's public number.
    pub number: u64,
    /// The segment's start on the program's timeline, nanoseconds.
    pub position_ns: u64,
    /// The segment's tracks, as in [`DashWindowSegment::tracks`].
    pub tracks: Arc<[(TrackId, TrackSpan)]>,
}

impl SegmentPlace {
    /// The place of a segment about which only its number and position are
    /// known.
    pub fn at(number: u64, position_ns: u64) -> Self {
        SegmentPlace {
            number,
            position_ns,
            tracks: Arc::default(),
        }
    }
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

impl PeriodAnchor {
    /// The presentation's first Period: [`first_period`]'s value.
    pub fn first(first_number: u64) -> Self {
        PeriodAnchor {
            ordinal: 0,
            first: SegmentPlace::at(first_number, 0),
            connected_to: None,
            asset: None,
        }
    }

    /// This Period with `ordinal` as its `Period@id`, keeping everything else.
    pub fn with_ordinal(self, ordinal: u64) -> Self {
        PeriodAnchor { ordinal, ..self }
    }
}

/// The presentation's first Period: `id="0"`, at the first number the
/// presentation ever served.
pub fn first_period(first_number: u64) -> PeriodAnchor {
    PeriodAnchor::first(first_number)
}

impl PresentationEpoch {
    /// The epoch a program publishes under: its own public numbers before its
    /// first segment, its media timeline start, the presentation's first
    /// public number (`startNumber`) and the presentation's start, all taken
    /// from the program the caller published.
    ///
    /// `startNumber` comes from the caller's epoch, never from
    /// [`Self::first`]: a program whose numbering begins above
    /// [`FIRST_SEGMENT_NUMBER`] (a DVR archive floor, a replacement's
    /// carried-over numbering) advertises that number.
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
    /// Without a `previous` epoch this is the presentation's first programme: `startNumber` is
    /// its first public number (`seq_offset + 1`, so an archive floor above 0 is advertised),
    /// its media timeline starts at 0 and `first_origin` (the caller's wall clock reading) is
    /// the presentation's start. With one, `startNumber` and the start are the presentation's
    /// own, and the media timeline starts where `previous` ends: `previous` stands for the point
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
    pub fn anchor_for(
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
    pub fn advance(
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

    /// The Period now open, if one opened.
    pub fn anchor(&self) -> Option<PeriodAnchor> {
        self.anchor.clone()
    }
}

/// One `Period` element's plan: the Period's identity and the track specs its
/// `Representation` is selected from.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct PeriodPlan {
    /// The Period's identity.
    pub anchor: PeriodAnchor,
    /// The origin instance (`HlsOrigin::instance`) whose init segment the
    /// Period names, and its generation there.
    pub instance: u64,
    /// The init generation the Period's last segment was cut under.
    pub init_generation: Generation,
    /// The segment being cut, when it belongs to this Period: after its last closed segment,
    /// under the same init generation, on the same media timeline.
    pub open: Option<OpenSegment>,
    /// The track specs the Period describes.
    pub specs: Vec<TrackSpec>,
    /// The segments of the window the Period lists.
    pub segments: Vec<DashWindowSegment>,
    /// Where the Period's last listed segment ends, when a later Period or a
    /// gap follows: `@duration` ends there.
    pub end_ns: Option<u64>,
}

/// One Period of the MPD: a run of consecutive media segments of one Period,
/// closed by the gap placeholder or the first segment of the next Period that
/// follows it (if any).
#[derive(Debug, Clone, Copy)]
#[non_exhaustive]
pub struct PeriodRun<'a> {
    /// The run's media segments.
    pub segments: &'a [DashWindowSegment],
    /// The gap placeholder or the first segment of the next Period that closed
    /// the run, if any.
    pub ended_by: Option<&'a DashWindowSegment>,
}

/// Split `window` into the runs that each become one Period: a run ends at a
/// gap placeholder (which belongs to no Period) and where the next Period
/// opens (an init generation change, see [`PeriodAnchor`]).
pub fn period_runs(window: &[DashWindowSegment]) -> Vec<PeriodRun<'_>> {
    let mut runs = Vec::new();
    let mut start = 0;
    for (at, segment) in window.iter().enumerate() {
        let period_boundary = at > 0 && at > start && segment.period != window[at - 1].period;
        if segment.gap || period_boundary {
            if start < at {
                runs.push(PeriodRun {
                    segments: &window[start..at],
                    ended_by: Some(segment),
                });
            }
            if segment.gap {
                start = at + 1;
            } else {
                start = at;
            }
        }
    }
    if start < window.len() {
        runs.push(PeriodRun {
            segments: &window[start..],
            ended_by: None,
        });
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

/// Something a multi-Period MPD needs of the programs beyond one
/// [`DashState`]: the segments of a replaced program the window still lists,
/// and the init the program's own first Period opens under.
///
/// The two lookups answer from different programs (a retained predecessor's
/// own state, not this program's), which is why they are handed in rather than
/// read from the state.
pub trait DashServing {
    /// The track specs that describe `segment` of the retained program that
    /// cut segments under `instance`, or `None` if no retained program did.
    fn retained_track_specs_at(&self, instance: u64, segment: SegmentSeq)
    -> Option<Vec<TrackSpec>>;

    /// The Period this program's first segment will open or join.
    fn first_period(&self) -> PeriodAnchor;

    /// The init generation the program's current init segment is.
    fn current_init_generation(&self) -> Generation;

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
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct OpenSegment {
    /// The media its parts hold so far.
    pub held: Duration,
    /// The init generation it is cut under.
    pub generation: Generation,
    /// It opens a new media timeline.
    pub discontinuous: bool,
}

impl OpenSegment {
    /// A segment cut under `generation` that holds `held` of media.
    pub const fn new(held: Duration, generation: Generation, discontinuous: bool) -> Self {
        OpenSegment {
            held,
            generation,
            discontinuous,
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
    /// Where this program's media timeline starts: the time the manifest
    /// derives for its first number, `(first public number - startNumber)`
    /// nominal segments. `0` for the first program.
    pub media_start_ns: u64,
    /// The first public number the presentation ever served:
    /// `SegmentTemplate@startNumber`.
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
            let public_seq = self
                .epoch
                .seq_offset
                .saturating_add(u64::from(entry.sequence_number.value()));
            let gap = entry.bytes.is_empty();
            let init_generation = generation_of(entry.sequence_number);
            let spans = segment_track_spans(&entry.bytes, limits).unwrap_or_default();
            self.rates.measure(&entry.bytes, entry.duration, &spans);
            let place = SegmentPlace {
                number: public_seq,
                position_ns: entry.timeline_position.as_nanos(),
                tracks: spans.into(),
            };
            kept.push_back(DashWindowSegment {
                segment_seq: entry.sequence_number,
                duration_secs: entry.duration.as_secs_f64(),
                timeline_position_ns: place.position_ns,
                public_seq,
                gap,
                init_generation,
                period: period.advance(gap, init_generation, &place, entry.discontinuous),
                instance: self.instance,
                tracks: place.tracks,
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

    /// The Period this program's first segment will open or join, for an MPD
    /// rendered before any segment closed: a continued program's next number
    /// and media start are its epoch's.
    pub fn first_period(&self, generation: Generation) -> PeriodAnchor {
        lock(&self.period).anchor_for(generation, &self.program_start(), false)
    }

    /// This program's first segment: its public number and its media start.
    pub fn program_start(&self) -> SegmentPlace {
        SegmentPlace::at(
            self.epoch.seq_offset.saturating_add(1),
            self.epoch.media_start_ns,
        )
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

/// Keeps an unrepresentable Period a missing MPD, not a caller error.
fn period_or_none(
    result: Result<Option<String>, DurationError>,
) -> Result<Option<String>, DurationError> {
    match result {
        Ok(value) => Ok(value),
        Err(DurationError::Unrepresentable) => Ok(None),
        Err(error) => Err(error),
    }
}

/// Render the MPD for a program's window, with the presentation `origin` for
/// `availabilityStartTime` so a golden can freeze the wall-clock value.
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
/// `timeShiftBufferDepth` is the time the window spans.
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
/// recorded yet, or every recorded track is opaque) or a Period cannot be
/// rendered.
pub fn render_mpd_at(
    name: &str,
    state: &DashState,
    window: &[DashWindowSegment],
    origin: Timestamp,
    target_duration: Duration,
    part_target: Duration,
    min_buffer_time: Duration,
    flavour: DashFlavour,
    serving: Option<&dyn DashServing>,
    limits: &broadcast_dash::limits::Limits,
) -> Result<Option<String>, DurationError> {
    period_or_none(render_periods(
        name,
        state,
        window,
        origin,
        target_duration,
        part_target,
        min_buffer_time,
        flavour,
        serving,
        limits,
    ))
}

fn render_periods(
    name: &str,
    state: &DashState,
    window: &[DashWindowSegment],
    origin: Timestamp,
    target_duration: Duration,
    part_target: Duration,
    min_buffer_time: Duration,
    flavour: DashFlavour,
    serving: Option<&dyn DashServing>,
    limits: &broadcast_dash::limits::Limits,
) -> Result<Option<String>, DurationError> {
    let plans = period_plans(state, window, serving);
    let serves_tracks = serving.is_some_and(DashServing::serves_tracks);
    let mut template: Option<Mpd> = None;
    let mut periods: Vec<Period> = Vec::new();
    let mut rendered: Vec<u64> = Vec::new();
    let mut published_ns = window.last().map_or(0, DashWindowSegment::end_ns);
    for plan in &plans {
        let start_number = plan
            .segments
            .first()
            .map_or(plan.anchor.first.number, |segment| segment.public_seq);
        let open = plan.open.filter(|_| flavour == DashFlavour::LowLatency);
        let Some(mut parsed) = tracks::render_period(
            &plan.segments,
            &plan.specs,
            &state.rates,
            &plan.anchor,
            PeriodDocument::new(
                start_number,
                plan.instance,
                plan.init_generation,
                origin,
                target_duration,
                part_target,
                min_buffer_time,
                flavour,
            )?
            .with_serves_tracks(serves_tracks)
            .with_open_segment(open.map(|open| open.held)),
            limits,
        )?
        else {
            continue;
        };
        if parsed.periods.is_empty() {
            continue;
        }
        let mut period = parsed.periods.remove(0);
        if let Some(open) = open {
            let lasting = lasting_of_open_segment(open.held, target_duration, part_target);
            published_ns = published_ns.max(
                plan.segments
                    .last()
                    .map_or(0, DashWindowSegment::end_ns)
                    .saturating_add(u64::try_from(lasting.as_nanos()).unwrap_or(u64::MAX)),
            );
        }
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
            identifier.value = Some(format!("{name}/{asset}"));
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
    let Some(template) = template else {
        return Ok(None);
    };
    Ok(assemble_mpd(
        &template,
        periods,
        origin,
        published_ns,
        time_shift_buffer_depth(window).max(target_duration),
    ))
}

/// How much time the segments of `window` span, from the first one's start to
/// the last one's end.
fn time_shift_buffer_depth(window: &[DashWindowSegment]) -> Duration {
    match (window.first(), window.last()) {
        (Some(first), Some(last)) => {
            Duration::from_nanos(last.end_ns().saturating_sub(first.timeline_position_ns))
        }
        _ => Duration::ZERO,
    }
}

/// The plans, one per Period element, of `window`.
pub fn period_plans(
    state: &DashState,
    window: &[DashWindowSegment],
    serving: Option<&dyn DashServing>,
) -> Vec<PeriodPlan> {
    let runs = period_runs(window);
    let first = first_period(state.epoch.first_number);
    let mut plans: Vec<PeriodPlan> = Vec::new();
    for run in &runs {
        let head = &run.segments[0];
        let Some(last) = run.segments.last() else {
            continue;
        };
        let specs = if last.instance == state.instance {
            if run.ended_by.is_some() {
                state.track_specs_at(head.segment_seq)
            } else {
                state.track_specs()
            }
        } else {
            serving
                .and_then(|s| s.retained_track_specs_at(last.instance, last.segment_seq))
                .unwrap_or_default()
        };
        plans.push(PeriodPlan {
            anchor: head.period.clone().unwrap_or_else(|| first.clone()),
            instance: last.instance,
            init_generation: last.init_generation,
            open: serving
                .filter(|_| run.ended_by.is_none() && last.instance == state.instance)
                .and_then(DashServing::open_segment)
                .filter(|open| open.generation == last.init_generation && !open.discontinuous),
            specs,
            segments: run.segments.to_vec(),
            end_ns: run.ended_by.map(|_| last.end_ns()),
        });
    }
    let own_segments = window.iter().any(|s| s.instance == state.instance);
    if !own_segments {
        let anchor = match serving {
            Some(s) => s.first_period(),
            None => first.clone(),
        };
        if plans.last().is_none_or(|last| last.anchor != anchor) {
            if let Some(previous) = plans.last_mut()
                && let Some(last) = runs.last().and_then(|run| run.segments.last())
            {
                previous.end_ns = Some(last.end_ns());
            }
            plans.push(PeriodPlan {
                anchor,
                instance: state.instance,
                init_generation: serving
                    .map_or_else(|| FIRST_INIT_GENERATION, |s| s.current_init_generation()),
                open: None,
                specs: state.track_specs(),
                segments: Vec::new(),
                end_ns: None,
            });
        }
    }
    plans
}

/// Assemble the MPD document holding `periods`, with the presentation `origin`
/// as `availabilityStartTime`, `published_ns` after it as `publishTime` and
/// `time_shift_buffer_depth` as the depth of the buffer.
///
/// `template` is the document the periods were taken out of: its MPD-level
/// attributes (the `minBufferTime` every dynamic MPD declares, the
/// low-latency `ServiceDescription`) belong to the presentation, not to one
/// Period.
pub fn assemble_mpd(
    template: &Mpd,
    periods: Vec<Period>,
    origin: Timestamp,
    published_ns: u64,
    time_shift_buffer_depth: Duration,
) -> Option<String> {
    let mut mpd = template.clone();
    mpd.kind = PresentationType::Dynamic;
    mpd.availability_start_time = Some(origin);
    mpd.time_shift_buffer_depth = Some(time_shift_buffer_depth);
    mpd.publish_time = Some(publish_timestamp(origin, published_ns).ok()?);
    mpd.periods = periods;
    mpd.to_xml().ok()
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

/// `MPD@publishTime` (ISO/IEC 23009-1 §5.3.1.2 Table 3: shall be present for
/// `@type="dynamic"`, and an MPD with a later value shall be an update of one
/// with an earlier value).
///
/// The stamp is `origin` plus `end_ns`, the end of the last segment the MPD states: later
/// after every segment that closes and every time the segment under way is stated longer,
/// and `origin` itself for an MPD that states none.
pub fn publish_timestamp(origin: Timestamp, end_ns: u64) -> Result<Timestamp, DateTimeError> {
    let millis = i64::try_from(end_ns / NANOS_PER_MILLI).unwrap_or(i64::MAX);
    origin
        .checked_add(jiff::SignedDuration::from_millis(millis))
        .map_err(|_| DateTimeError::OutOfRange)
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
    /// The Period cannot be represented with the caller's track specs,
    /// limits or sequence bounds.
    #[error("the DASH period cannot be represented")]
    Unrepresentable,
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

/// What one `Period` element is rendered from, beside the segments the
/// window holds and the track specs it describes.
#[derive(Clone, Copy, Debug)]
#[non_exhaustive]
pub struct PeriodDocument {
    /// The Period's `SegmentTemplate@startNumber`.
    start_number: u64,
    /// The origin instance whose init segment the Period names.
    instance: u64,
    /// The init generation the Period's last segment was cut under.
    init_generation: Generation,
    /// The presentation start.
    origin: Timestamp,
    /// The configured target full-segment duration.
    target_duration: Duration,
    /// The configured part target.
    part_target: Duration,
    /// `MPD@minBufferTime` the document declares: the caller's number.
    min_buffer_time: Duration,
    /// The flavour to render.
    flavour: DashFlavour,
    /// The origin serves the tracks of a multiplexed segment one by one.
    serves_tracks: bool,
    /// The media already in the segment under way, when the Period lists it last.
    open_segment: Option<Duration>,
}

impl PeriodDocument {
    /// A Period document rendered in `flavour`, from a presentation starting at
    /// `origin`, its segments cut by `instance` under `init_generation`, its
    /// `SegmentTemplate@startNumber` `start_number`.
    pub fn new(
        start_number: u64,
        instance: u64,
        init_generation: Generation,
        origin: Timestamp,
        target_duration: Duration,
        part_target: Duration,
        min_buffer_time: Duration,
        flavour: DashFlavour,
    ) -> Result<Self, DurationError> {
        if target_duration.is_zero() {
            return Err(DurationError::ZeroDuration {
                field: "target_duration",
            });
        }
        if part_target.is_zero() {
            return Err(DurationError::ZeroDuration {
                field: "part_target",
            });
        }
        Ok(Self {
            start_number,
            instance,
            init_generation,
            origin,
            target_duration,
            part_target,
            min_buffer_time,
            flavour,
            serves_tracks: false,
            open_segment: None,
        })
    }

    /// Sets whether the origin serves one track of a multiplexed segment, see
    /// [`DashServing::serves_tracks`].
    #[must_use]
    pub const fn with_serves_tracks(mut self, serves_tracks: bool) -> Self {
        self.serves_tracks = serves_tracks;
        self
    }

    /// Lists the segment under way, which holds `lasting` of media, after the closed ones: a
    /// low-latency player asks for it while it is cut, and the next document states its
    /// length (ISO/IEC 23009-1:2026 5.3.9.6.2). It is stated as long as the target, or, when
    /// it holds more, as what it holds and one part more, so that no chunk lies outside it.
    #[must_use]
    pub const fn with_open_segment(mut self, lasting: Option<Duration>) -> Self {
        self.open_segment = lasting;
        self
    }

    /// The Period's `SegmentTemplate@startNumber`.
    #[must_use]
    pub const fn start_number(&self) -> u64 {
        self.start_number
    }

    /// The origin instance whose init segment the Period names.
    #[must_use]
    pub const fn instance(&self) -> u64 {
        self.instance
    }

    /// The init generation the Period's last segment was cut under.
    #[must_use]
    pub const fn init_generation(&self) -> Generation {
        self.init_generation
    }

    /// The presentation start.
    #[must_use]
    pub const fn origin(&self) -> Timestamp {
        self.origin
    }

    /// The configured target full-segment duration.
    #[must_use]
    pub const fn target_duration(&self) -> Duration {
        self.target_duration
    }

    /// The configured part target.
    #[must_use]
    pub const fn part_target(&self) -> Duration {
        self.part_target
    }

    /// `MPD@minBufferTime` the document declares.
    #[must_use]
    pub const fn min_buffer_time(&self) -> Duration {
        self.min_buffer_time
    }

    /// The flavour to render.
    #[must_use]
    pub const fn flavour(&self) -> DashFlavour {
        self.flavour
    }
}

/// One `Period`'s MPD document, from `specs` and the `segments` of the window
/// the Period lists.
///
/// `@id` is forced to [`DEFAULT_REPRESENTATION_TRACK`] regardless of which track
/// the source numbered it (see [`select_representable_track`]), so the media
/// and init templates name the same `init-<id>-….mp4`/`seg-<id>-<N>.m4s`
/// resources however the source numbers its tracks.
///
/// `SegmentTemplate@startNumber` is the number of the first of `segments`, and
/// its `SegmentTimeline` states each of them as it is (§5.3.9.6). `anchor`
/// fixes `@presentationTimeOffset`. A Period with no segment yet states one
/// nominal `@duration`.
///
/// `Ok(None)` when no spec is representable or the packager refuses the track.
/// `Err(DurationError)` when a duration is zero or rounds to zero ticks.
pub fn render_period_document(
    segments: &[DashWindowSegment],
    specs: &[TrackSpec],
    anchor: &PeriodAnchor,
    period: PeriodDocument,
    limits: &broadcast_dash::limits::Limits,
) -> Result<Option<String>, DurationError> {
    Ok(tracks::render_period(
        segments,
        specs,
        &TrackRates::default(),
        anchor,
        period,
        limits,
    )?
    .and_then(|mut mpd| {
        let end_ns = segments.last().map_or(0, DashWindowSegment::end_ns);
        mpd.publish_time = Some(publish_timestamp(period.origin(), end_ns).ok()?);
        mpd.to_xml().ok()
    }))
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

/// How long the segment under way is stated: the target, or what it holds rounded up to a
/// whole number of parts and one more.
fn lasting_of_open_segment(held: Duration, target: Duration, part: Duration) -> Duration {
    let parts = held.as_nanos().div_ceil(part.as_nanos().max(1)) + 1;
    let covered =
        u64::try_from(parts * part.as_nanos()).map_or(Duration::MAX, Duration::from_nanos);
    target.max(covered)
}

/// `duration` in `timescale` ticks.
fn ticks_of(
    target_duration: Duration,
    timescale: broadcast_core::timescale::Timescale,
) -> Result<u64, DurationError> {
    let scaled = target_duration
        .as_nanos()
        .saturating_mul(u128::from(timescale.get()))
        .saturating_add(u128::from(NANOS_PER_SEC) / 2)
        / u128::from(NANOS_PER_SEC);
    match u64::try_from(scaled) {
        Ok(ticks) if ticks > 0 => Ok(ticks),
        _ => Err(DurationError::ZeroTicks {
            secs: target_duration.as_secs_f64(),
        }),
    }
}

/// The segments of `run` as `track` states them: the number of leading segments without it,
/// and one `(start, duration)` for each segment from the first that has it. A segment holds
/// its own duration; a segment without the track keeps its number and lasts as the segment
/// does, and time without media shows as the step to the next start. A segment that lasts
/// nothing, or starts before the one before it ends, cannot be stated: the list begins after
/// it, and after the oldest segments when it holds more than `max_entries`.
fn track_timeline(
    run: &[DashWindowSegment],
    track: &TrackId,
    timescale: broadcast_core::timescale::Timescale,
    max_entries: usize,
) -> Result<(usize, Vec<(u64, u64)>), DurationError> {
    let mut skipped = 0;
    let mut parts: Vec<(u64, u64)> = Vec::new();
    let mut end = 0;
    for (slot, segment) in run.iter().enumerate() {
        let span = segment
            .tracks
            .iter()
            .find(|(id, _)| id == track)
            .map(|(_, span)| *span);
        let (start, lasting) = match span {
            Some(span) => (span.start, span.duration),
            None if parts.is_empty() => {
                skipped = slot + 1;
                continue;
            }
            None => (
                end,
                ticks_of(
                    Duration::try_from_secs_f64(segment.duration_secs).unwrap_or_default(),
                    timescale,
                )
                .map_or(1, |ticks| ticks.max(1)),
            ),
        };
        if lasting == 0 || (start < end && !parts.is_empty()) {
            parts.clear();
            skipped = slot + usize::from(lasting == 0);
        }
        if lasting > 0 {
            parts.push((start, lasting));
            end = start.saturating_add(lasting);
        }
    }
    let dropped = parts.len().saturating_sub(max_entries);
    parts.drain(..dropped);
    Ok((skipped + dropped, parts))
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

/// One `Representation`: the segments of `run` as the track's fragments state them. `None`
/// when the track has no segment in `run` to state.
fn render_representation(
    run: &[DashWindowSegment],
    described: &Described,
    period: PeriodDocument,
    limits: &broadcast_dash::limits::Limits,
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
    let target_duration = period.target_duration();
    let target_duration_secs = target_duration.as_secs_f64();
    let flavour = period.flavour();
    let part_target = period.part_target();
    let (skipped, mut parts) = track_timeline(
        run,
        source_track,
        timescale,
        limits
            .max_timeline_entries
            .saturating_sub(usize::from(period.open_segment.is_some())),
    )?;
    let Some(&(start, lasted)) = parts.last() else {
        return Ok(None);
    };
    if let Some(open) = period.open_segment {
        let open = lasting_of_open_segment(open, target_duration, part_target);
        parts.push((start.saturating_add(lasted), ticks_of(open, timescale)?));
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
        period.instance(),
        period.init_generation().value()
    );
    let media_template = format!("{prefix}seg-{file_track}-$Number$.m4s");
    let Ok(availability_start_time) = format_iso8601(period.origin()) else {
        return Ok(None);
    };
    let mut packager = DashPackager {
        dynamic: true,
        addressing: Addressing::Timeline,
        start_number: period.start_number() + skipped as u64,
        init_template,
        media_template: media_template.clone(),
        media_template_time: media_template,
        publish_time: Some(availability_start_time.clone()),
        availability_start_time: Some(availability_start_time),
        minimum_update_period: Some(xs_duration_secs(if flavour == DashFlavour::LowLatency {
            part_target.as_secs_f64().max(MIN_DURATION_SECS)
        } else {
            target_duration_secs
        })?),
        segments: vec![TrackSegments {
            track_id: spec.track_id,
            durations: parts.iter().map(|(_, duration)| *duration).collect(),
        }],
        ..DashPackager::new(period.min_buffer_time())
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
            template.multi.base.availability_time_offset = Some(
                ((target_duration_secs - part_target.as_secs_f64()).max(0.0) * MILLIS_PER_SEC_F64)
                    .round()
                    / MILLIS_PER_SEC_F64,
            );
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
