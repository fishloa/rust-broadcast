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
use broadcast_core::impl_spec_display;
use broadcast_core::units::{NANOS_PER_MILLI, NANOS_PER_SEC};
use broadcast_dash::duration::xs_duration;
use broadcast_dash::xs_datetime::DateTimeError;
use broadcast_dash::xs_datetime::format_xs_datetime;
use broadcast_dash::{Descriptor, Mpd, Period, PresentationType};
use jiff::Timestamp;
use media_plane::ids::{Generation, SegmentSeq};
use media_plane::trunk::SegmentCursorItem;
use transmux::mux_stage::TrackPart;
use transmux::segment_log::{LogCapacity, SegmentSummaryLog};
use transmux::{Addressing, DashPackager, TrackSegments, TrackSpec};

mod rates;
mod tracks;

pub use rates::TrackRates;

/// Divisor of the rounding term added before a nanosecond-to-tick conversion.
const ROUNDING_DIVISOR: u128 = 2;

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
#[derive(Debug, Clone, Copy)]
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
        }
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

/// The identity of one DASH Period, fixed when the Period opens and never
/// changed by an MPD update: ISO/IEC 23009-1 §5.4.1 keeps `Period@id` across
/// updates, and the Period's `@start`, `SegmentTemplate@startNumber` and
/// `@presentationTimeOffset` are derived from its first segment, so neither
/// may move as the window slides past that segment (§5.3.2.1/§5.3.2.2).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct PeriodAnchor {
    /// How many Periods the presentation opened before this one: `Period@id`.
    pub ordinal: u64,
    /// The public number of the Period's first segment:
    /// `SegmentTemplate@startNumber`.
    pub first_public_seq: u64,
    /// The media time of that segment's earliest sample, nanoseconds:
    /// `@presentationTimeOffset` once scaled to the Representation's
    /// timescale.
    pub media_start_ns: u64,
    /// The ordinal of the Period this one is period-connected to (ISO/IEC
    /// 23009-1 §5.3.2.4): the previous Period, when this one opened only
    /// because the numbering skipped the replaced program's unfinished segment
    /// and the init segment stayed the same.
    pub connected_to: Option<u64>,
    /// The ordinal of the first Period of the run of period-connected Periods
    /// this one belongs to, which names their shared asset (§5.8.4.10).
    pub asset: Option<u64>,
    /// How much later than its number says the Period starts, nanoseconds: the
    /// time before it that segments lasted without media
    /// (`SegmentEntry::without_media`), which no number stands for.
    pub without_media_ns: u64,
    /// How much earlier than its number says the Period starts, nanoseconds:
    /// the time by which segments before it ended short of the nominal
    /// duration (`SegmentEntry::short_by`).
    pub short_ns: u64,
}

impl PeriodAnchor {
    /// The presentation's first Period: [`first_period`]'s value.
    pub const fn first(first_number: u64) -> Self {
        PeriodAnchor {
            ordinal: 0,
            first_public_seq: first_number,
            media_start_ns: 0,
            connected_to: None,
            asset: None,
            without_media_ns: 0,
            short_ns: 0,
        }
    }

    /// This Period with `ordinal` as its `Period@id`, keeping everything else.
    pub const fn with_ordinal(self, ordinal: u64) -> Self {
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
    /// The successor's numbering starts below the presentation's first number: the numbering went
    /// backwards, which a continuation never does.
    #[error(
        "the successor starts at number {next_number}, below the presentation's first number {first_number}"
    )]
    #[non_exhaustive]
    NumberingRegressed {
        /// The first public number the successor would serve.
        next_number: u64,
        /// The presentation's `startNumber`.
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
    /// own, and the media timeline starts `(seq_offset + 1 - startNumber)` nominal segments of
    /// `target_duration` in, which is the time the manifest derives for the first number.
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
        let slots = next_number.checked_sub(previous.first_number).ok_or(
            EpochError::NumberingRegressed {
                next_number,
                first_number: previous.first_number,
            },
        )?;
        let media_start_ns = u128::from(slots)
            .checked_mul(target_duration.as_nanos())
            .and_then(|nanos| u64::try_from(nanos).ok())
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
/// unfinished segment, which no origin serves, or when the segment before it
/// lasted longer than its media, so that the numbers no longer give the times;
/// otherwise it joins the open one.
#[derive(Debug, Clone, Copy, Default)]
#[non_exhaustive]
pub struct PeriodCursor {
    anchor: Option<PeriodAnchor>,
    last: Option<(bool, Generation, u64)>,
    skipped_numbers: bool,
    /// The last segment had time without media.
    late: bool,
    without_media_ns: u64,
    short_ns: u64,
}

impl PeriodCursor {
    /// The Period a media segment `segment` (`(public number, media start
    /// ns)`), cut under `generation`, would be listed in. `program_start` is
    /// the program's first segment: the presentation's first Period opens
    /// there even when the segments before `segment` were never drained.
    ///
    /// A Period opened only because numbers were skipped keeps the init
    /// segment, so it is period-connected to the open one (§5.3.2.4:
    /// equivalent Initialization Segments, timestamps non-continuous across
    /// the skipped segment; DASH-IF IOP 4.3 4.11.4.2). A segment the
    /// segmenter marked discontinuous also opens a new Period: the source
    /// timeline broke, and `@presentationTimeOffset` on the new Period is the
    /// media time the new segment starts at.
    pub fn anchor_for(
        &self,
        generation: Generation,
        segment: (u64, u64),
        program_start: (u64, u64),
        discontinuous: bool,
    ) -> PeriodAnchor {
        let same_init = matches!(self.last, Some((false, last, _)) if last == generation);
        let (first_public_seq, media_start_ns) = if self.last.is_none() {
            program_start
        } else {
            segment
        };
        match self.anchor {
            Some(open) if same_init && !self.skipped_numbers && !self.late && !discontinuous => {
                open
            }
            previous => {
                let connected = previous.filter(|_| same_init);
                PeriodAnchor {
                    ordinal: previous.map_or(0, |p| p.ordinal.saturating_add(1)),
                    first_public_seq,
                    media_start_ns,
                    connected_to: connected.map(|p| p.ordinal),
                    asset: connected.map(|p| p.asset.unwrap_or(p.ordinal)),
                    without_media_ns: self.without_media_ns,
                    short_ns: self.short_ns,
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
        segment: (u64, u64),
        program_start: (u64, u64),
        discontinuous: bool,
    ) -> Option<PeriodAnchor> {
        if !gap {
            self.anchor = Some(self.anchor_for(generation, segment, program_start, discontinuous));
        }
        self.last = Some((gap, generation, segment.0));
        self.skipped_numbers = false;
        self.late = false;
        self.anchor
    }

    /// The segment last taken lasted `time` longer than its media: the next
    /// one opens a Period, which starts that much later than its number says.
    pub fn time_without_media(&mut self, time: Duration) {
        let nanos = u64::try_from(time.as_nanos()).unwrap_or(0);
        self.late |= nanos > 0;
        self.without_media_ns = self.without_media_ns.saturating_add(nanos);
    }

    /// The segment last taken ended `time` short of the nominal duration at a
    /// cut that the numbers do not follow: the next one opens a Period, which
    /// starts that much earlier than its number says.
    pub fn time_short(&mut self, time: Duration) {
        let nanos = u64::try_from(time.as_nanos()).unwrap_or(0);
        self.late |= nanos > 0;
        self.short_ns = self.short_ns.saturating_add(nanos);
    }

    /// This cursor as the successor program sees it: its origin numbers init
    /// generations from the first generation again, with the predecessor's
    /// last init seeded as that generation, and its first segment is
    /// `first_public_seq`.
    pub fn continued(self, first_public_seq: u64) -> Self {
        PeriodCursor {
            anchor: self.anchor,
            last: self
                .last
                .map(|(gap, _, number)| (gap, FIRST_INIT_GENERATION, number)),
            skipped_numbers: self
                .last
                .is_some_and(|(_, _, number)| number.saturating_add(1) != first_public_seq),
            late: self.late,
            without_media_ns: self.without_media_ns,
            short_ns: self.short_ns,
        }
    }

    /// The Period now open, if one opened.
    pub fn anchor(&self) -> Option<PeriodAnchor> {
        self.anchor
    }
}

/// `SegmentTemplate@startNumber`: the public number of the first segment a
/// presentation ever served, unchanged by a source reconnect. The numbers keep
/// counting through the reconnect (a resource route, an HLS playlist and a DVR
/// archive share them), `availabilityStartTime` and the Period are unchanged,
/// and only the segments still in the window are advertised.
///
/// `first_number` is the program's own epoch value ([`PresentationEpoch`]);
/// `None` (a program that never recorded one) falls back to
/// [`FIRST_SEGMENT_NUMBER`].
pub fn start_number(first_number: Option<u64>) -> u64 {
    first_number.unwrap_or(FIRST_SEGMENT_NUMBER)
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
    /// The track specs the Period describes.
    pub specs: Vec<TrackSpec>,
    /// The Period lists at least one media segment.
    pub has_segments: bool,
    /// The number after the Period's last listed segment, when a later Period
    /// or a gap follows: `@duration` ends there.
    pub end_seq: Option<u64>,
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
            window: Mutex::new(kept.iter().copied().collect()),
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
            self.rates.measure(&entry.bytes, entry.duration);
            let init_generation = generation_of(entry.sequence_number);
            let timeline_position_ns = entry.timeline_position.as_nanos();
            kept.push_back(DashWindowSegment {
                segment_seq: entry.sequence_number,
                duration_secs: entry.duration.as_secs_f64(),
                timeline_position_ns,
                public_seq,
                gap,
                init_generation,
                period: period.advance(
                    gap,
                    init_generation,
                    (public_seq, timeline_position_ns),
                    self.program_start(),
                    entry.discontinuous,
                ),
                instance: self.instance,
            });
            period.time_without_media(entry.without_media);
            period.time_short(entry.short_by);
        }
        if let Some(oldest) = kept.iter().find(|s| s.instance == self.instance) {
            self.retire_track_specs_before(oldest.segment_seq);
        }
    }

    /// Every segment currently in the window, oldest first.
    pub fn window_segments(&self) -> Vec<DashWindowSegment> {
        lock(&self.window).iter().copied().collect()
    }

    /// The Period cursor after every segment published so far.
    pub fn period_cursor(&self) -> PeriodCursor {
        *lock(&self.period)
    }

    /// The Period this program's first segment will open or join, for an MPD
    /// rendered before any segment closed: a continued program's next number
    /// and media start are its epoch's.
    pub fn first_period(&self, generation: Generation) -> PeriodAnchor {
        lock(&self.period).anchor_for(
            generation,
            self.program_start(),
            self.program_start(),
            false,
        )
    }

    /// This program's `(public number, media start ns)` for its first segment.
    pub fn program_start(&self) -> (u64, u64) {
        (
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
/// The Period that opened at the presentation's first segment is `id="0"`,
/// `start="PT0S"` with the presentation's `startNumber` and no
/// `@presentationTimeOffset`. Every later Period is identified by its
/// [`PeriodAnchor`], fixed when it opened, so an MPD update never changes it
/// (§5.4.1):
///
/// - `@id` is the Period's ordinal in the presentation (§5.3.2.2: unique,
///   present and unchanged in a dynamic MPD);
/// - `@start` is its first segment's nominal MPD start, `(number - startNumber)
///   * @duration` of the presentation's numbering, and a Period followed by
///   another or by a gap carries `@duration` to the end of its last listed
///   segment (§5.3.2.1: an early terminated Period when a replaced program's
///   unfinished last segment leaves a hole before the next `@start`);
/// - a replaced program's Period stays listed, with its own init URL, while
///   its segments are in the window, so nothing inside the time-shift buffer
///   is withdrawn (§5.3.9.5.3);
/// - `SegmentTemplate@startNumber` is its first segment's number and
///   `@presentationTimeOffset` that segment's media start in the template's
///   timescale, so the first segment presents at the Period start (§5.3.9.5;
///   DASH-IF IOP 4.3 4.11.4.2).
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
/// segment, as DASH-IF IOP 4.3 4.11.4.2 prescribes for a `@duration` live
/// service whose media resumes after an outage: the same
/// `AdaptationSet@id` and `Representation@id`, an equivalent
/// `AssetIdentifier` ([`ASSET_ID_SCHEME`]) on both Periods so their Adaptation
/// Sets are associated, and a `urn:mpeg:dash:period-connectivity:2015`
/// descriptor naming the earlier Period's `@id` while that Period is listed
/// (§5.3.2.4: the identical init allows connectivity; the skipped segment
/// rules out continuity). A `SegmentTimeline` cannot express the hole instead:
/// `$Number$` there numbers segments consecutively, and `S@n` would change the
/// addressing every client of this `@duration` MPD relies on (§5.3.9.6).
///
/// `Err(DurationError)` when a duration the MPD needs is zero or invalid.
/// `Ok(None)` if no track in the window's specs is representable (nothing
/// recorded yet, or every recorded track is opaque) or a Period cannot be
/// rendered, on the single-Period and the multi-Period path alike.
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
    let first_number = state.epoch.first_number;
    let serves_tracks = serving.is_some_and(DashServing::serves_tracks);
    if let [only] = plans.as_slice()
        && only.end_seq.is_none()
        && only.anchor == first_period(first_number)
    {
        return tracks::render_period(
            window,
            &only.specs,
            &state.rates,
            PeriodDocument::new(
                first_number,
                only.has_segments,
                only.instance,
                only.init_generation,
                origin,
                target_duration,
                part_target,
                min_buffer_time,
                flavour,
            )?
            .with_serves_tracks(serves_tracks),
            limits,
        );
    }
    let mut periods: Vec<Period> = Vec::new();
    let mut xml_of_first = String::new();
    let mut rendered: Vec<u64> = Vec::new();
    for (index, plan) in plans.iter().enumerate() {
        let Some(xml) = tracks::render_period(
            window,
            &plan.specs,
            &state.rates,
            PeriodDocument::new(
                plan.anchor.first_public_seq,
                plan.has_segments,
                plan.instance,
                plan.init_generation,
                origin,
                target_duration,
                part_target,
                min_buffer_time,
                flavour,
            )?
            .with_serves_tracks(serves_tracks),
            limits,
        )?
        else {
            return Ok(None);
        };
        if periods.is_empty() {
            xml_of_first = xml.clone();
        }
        let parsed =
            Mpd::parse_with(xml.as_bytes(), limits).map_err(|_| DurationError::Unrepresentable)?;
        if parsed.periods.is_empty() {
            continue;
        }
        let mut period = parsed
            .periods
            .first()
            .ok_or(DurationError::Unrepresentable)?
            .clone();
        let nominal_secs = target_duration.as_secs_f64();
        let off_its_number = |anchor: &PeriodAnchor, at: Duration| {
            at.checked_add(Duration::from_nanos(anchor.without_media_ns))?
                .checked_sub(Duration::from_nanos(anchor.short_ns))
        };
        let start = period_start(plan.anchor.first_public_seq, first_number, nominal_secs)
            .and_then(|start| off_its_number(&plan.anchor, start))
            .ok_or(DurationError::Unrepresentable)?;
        let next = plans.get(index + 1).map_or(plan.anchor, |next| next.anchor);
        period.id = Some(plan.anchor.ordinal.to_string());
        period.start = Some(start);
        period.duration = match plan.end_seq {
            Some(end) => Some(
                period_start(end, first_number, nominal_secs)
                    .and_then(|end| off_its_number(&next, end)?.checked_sub(start))
                    .ok_or(DurationError::Unrepresentable)?,
            ),
            None => None,
        };
        if set_presentation_time_offset(&mut period, plan.anchor.media_start_ns).is_none() {
            return Err(DurationError::Unrepresentable);
        }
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
    let Ok(template) = Mpd::parse_with(xml_of_first.as_bytes(), limits) else {
        return Ok(None);
    };
    Ok(assemble_mpd(&template, periods, origin, window))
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
        let head = run.segments[0];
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
            anchor: head.period.unwrap_or(first),
            instance: last.instance,
            init_generation: last.init_generation,
            specs,
            has_segments: true,
            end_seq: run.ended_by.map(|_| last.public_seq.saturating_add(1)),
        });
    }
    let own_segments = window.iter().any(|s| s.instance == state.instance);
    if !own_segments {
        let anchor = match serving {
            Some(s) => s.first_period(),
            None => first,
        };
        if plans.last().is_none_or(|last| last.anchor != anchor) {
            if let Some(previous) = plans.last_mut()
                && let Some(last) = runs.last().and_then(|run| run.segments.last())
            {
                previous.end_seq = Some(last.public_seq.saturating_add(1));
            }
            plans.push(PeriodPlan {
                anchor,
                instance: state.instance,
                init_generation: serving
                    .map_or_else(|| FIRST_INIT_GENERATION, |s| s.current_init_generation()),
                specs: state.track_specs(),
                has_segments: anchor != first,
                end_seq: None,
            });
        }
    }
    plans
}

/// Assemble the MPD document holding `periods`, with the presentation `origin`
/// as `availabilityStartTime` and `window`'s newest segment as `publishTime`.
///
/// `template` is the document the periods were taken out of: its MPD-level
/// attributes (the `minBufferTime` every dynamic MPD declares, the
/// low-latency `ServiceDescription`) belong to the presentation, not to one
/// Period.
pub fn assemble_mpd(
    template: &Mpd,
    periods: Vec<Period>,
    origin: Timestamp,
    window: &[DashWindowSegment],
) -> Option<String> {
    let mut mpd = template.clone();
    mpd.kind = PresentationType::Dynamic;
    mpd.availability_start_time = Some(origin);
    mpd.publish_time = Some(publish_timestamp(origin, window).ok()?);
    mpd.periods = periods;
    mpd.to_xml().ok()
}

/// Set `@presentationTimeOffset` on every `SegmentTemplate` of `period` to
/// `media_start_ns` in that template's timescale, rounded to the nearest tick
/// (left absent when it is zero, the attribute's default). `None` if the
/// offset does not fit the attribute.
fn set_presentation_time_offset(period: &mut Period, media_start_ns: u64) -> Option<()> {
    for adaptation_set in &mut period.adaptation_sets {
        let templates = core::iter::once(&mut adaptation_set.segment).chain(
            adaptation_set
                .representations
                .iter_mut()
                .map(|r| &mut r.segment),
        );
        for template in templates.filter_map(|layer| layer.template.as_mut()) {
            let timescale = template.multi.base.effective_timescale();
            let nanos_per_sec = u128::from(NANOS_PER_SEC);
            let ticks = (u128::from(media_start_ns) * u128::from(timescale.get())
                + nanos_per_sec / ROUNDING_DIVISOR)
                / nanos_per_sec;
            let ticks = u64::try_from(ticks).ok()?;
            template.multi.base.presentation_time_offset = (ticks > 0).then_some(ticks);
        }
    }
    Some(())
}

/// `public_seq`'s nominal MPD start: `(number - first_number)` segments of
/// `nominal_secs` each.
fn period_start(public_seq: u64, first_number: u64, nominal_secs: f64) -> Option<Duration> {
    let segments = public_seq.saturating_sub(first_number);
    Duration::try_from_secs_f64(nominal_secs * segments as f64).ok()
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
/// The MPD only changes when a segment closes, so the stamp is the wall-clock
/// instant the newest listed segment became available (`origin` plus that
/// segment's end on the program timeline): identical for an unchanged window,
/// strictly later after every new segment. A window with no segment stamps the
/// `origin` itself.
pub fn publish_timestamp(
    origin: Timestamp,
    window: &[DashWindowSegment],
) -> Result<Timestamp, DateTimeError> {
    let Some(last) = window.last() else {
        return timestamp_of(origin, 0);
    };
    let dur = Duration::try_from_secs_f64(last.duration_secs).unwrap_or(Duration::ZERO);
    let end_ms =
        u128::from(last.timeline_position_ns / NANOS_PER_MILLI).saturating_add(dur.as_millis());
    let millis = i64::try_from(end_ms.min(u128::try_from(i64::MAX).unwrap_or(u128::MAX)))
        .unwrap_or_default();
    timestamp_of(origin, millis)
}

/// `origin` moved `millis` milliseconds forward.
fn timestamp_of(origin: Timestamp, millis: i64) -> Result<Timestamp, DateTimeError> {
    origin
        .checked_add(jiff::SignedDuration::from_millis(millis))
        .map_err(|_| DateTimeError::OutOfRange)
}

/// [`publish_timestamp`] in the `xs:dateTime` wire spelling the MPD uses.
pub fn publish_time(
    origin: Timestamp,
    window: &[DashWindowSegment],
) -> Result<String, DateTimeError> {
    format_xs_datetime(publish_timestamp(origin, window)?)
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
    /// The Period lists at least one media segment.
    has_segments: bool,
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
}

impl PeriodDocument {
    /// A Period document rendered in `flavour`, from a presentation starting at
    /// `origin`, its segments cut by `instance` under `init_generation`, its
    /// `SegmentTemplate@startNumber` `start_number`, and describing a segment
    /// when `has_segments`.
    pub fn new(
        start_number: u64,
        has_segments: bool,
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
            has_segments,
            instance,
            init_generation,
            origin,
            target_duration,
            part_target,
            min_buffer_time,
            flavour,
            serves_tracks: false,
        })
    }

    /// Sets whether the origin serves one track of a multiplexed segment, see
    /// [`DashServing::serves_tracks`].
    #[must_use]
    pub const fn with_serves_tracks(mut self, serves_tracks: bool) -> Self {
        self.serves_tracks = serves_tracks;
        self
    }

    /// The Period's `SegmentTemplate@startNumber`.
    #[must_use]
    pub const fn start_number(&self) -> u64 {
        self.start_number
    }

    /// Whether the Period lists at least one media segment.
    #[must_use]
    pub const fn has_segments(&self) -> bool {
        self.has_segments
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

/// One `Period`'s MPD document, from `specs` and the segments `window` holds.
///
/// `@id` is forced to [`DEFAULT_REPRESENTATION_TRACK`] regardless of which track
/// the source numbered it (see [`select_representable_track`]), so the media
/// and init templates name the same `init-<id>-….mp4`/`seg-<id>-<N>.m4s`
/// resources however the source numbers its tracks.
///
/// `@startNumber` is `start_number`, the number of the first segment the
/// presentation ever published, fixed for its life — never the window's
/// oldest. ISO/IEC 23009-1 §5.3.9.5.3: with `@duration` addressing segment N
/// starts at `(N - startNumber) * @duration` from the Period start (and is
/// available `AST + (N - startNumber + 1) * @duration`), so a client computes
/// the live edge from `availabilityStartTime` + `startNumber`. A startNumber
/// that slid with the window while AST stayed fixed made it request segments
/// that do not exist once the window slid. `@duration` is the nominal target,
/// constant across MPD refreshes.
///
/// `Ok(None)` when no spec is representable or the packager refuses the track.
/// `Err(DurationError)` when a duration is zero or rounds to zero ticks.
pub fn render_period_document(
    window: &[DashWindowSegment],
    specs: &[TrackSpec],
    period: PeriodDocument,
    limits: &broadcast_dash::limits::Limits,
) -> Result<Option<String>, DurationError> {
    tracks::render_period(window, specs, &TrackRates::default(), period, limits)
}

/// One `Representation`: its track, how its resources are named and its rate.
struct Described {
    spec: TrackSpec,
    /// What comes before the ordinary resource names.
    prefix: &'static str,
    /// The track id the ordinary resource names carry.
    file_track: &'static str,
    bits_per_second: Option<u64>,
}

fn render_representation(
    window: &[DashWindowSegment],
    described: &Described,
    period: PeriodDocument,
    limits: &broadcast_dash::limits::Limits,
) -> Result<Option<String>, DurationError> {
    let start_number = period.start_number();
    let has_segments = period.has_segments();
    let instance = period.instance();
    let init_generation = period.init_generation();
    let origin = period.origin();
    let target_duration = period.target_duration();
    let part_target = period.part_target();
    let min_buffer_time = period.min_buffer_time();
    let flavour = period.flavour();
    let target_duration_secs = target_duration.as_secs_f64();
    let Described {
        spec,
        prefix,
        file_track,
        bits_per_second,
    } = described;
    let timescale = spec.timescale;
    let scaled = target_duration
        .as_nanos()
        .saturating_mul(u128::from(timescale.get()))
        .saturating_add(u128::from(NANOS_PER_SEC) / ROUNDING_DIVISOR)
        / u128::from(NANOS_PER_SEC);
    let nominal_ticks = match u64::try_from(scaled) {
        Ok(ticks) if ticks > 0 => ticks,
        _ => {
            return Err(DurationError::ZeroTicks {
                secs: target_duration_secs,
            });
        }
    };
    let mut log = SegmentSummaryLog::with_capacity(LogCapacity::Unbounded);
    if has_segments || flavour == DashFlavour::LowLatency {
        let push_result = log
            .push_part(
                &TrackPart {
                    track: spec.track_id,
                    start: 0,
                    duration: nominal_ticks,
                    timescale: timescale.get(),
                    bytes: bits_per_second
                        .map_or(0, |rate| rates::bytes_over(rate, nominal_ticks, timescale)),
                    samples: 0,
                },
                true,
            )
            .ok();
        if push_result.is_none() {
            return Ok(None);
        }
    }
    let time_shift_buffer_depth_secs = target_duration_secs * (window.len().max(1) as f64);
    let init_template = format!(
        "{prefix}init-{file_track}-{}-{}.mp4",
        instance,
        init_generation.value()
    );
    let (Ok(availability_start_time), Ok(published)) =
        (format_iso8601(origin), publish_time(origin, window))
    else {
        return Ok(None);
    };
    let mut packager = DashPackager {
        dynamic: true,
        addressing: Addressing::Number,
        start_number,
        init_template,
        media_template: format!("{prefix}seg-{file_track}-$Number$.m4s"),
        availability_start_time: Some(availability_start_time),
        publish_time: Some(published),
        minimum_update_period: Some(xs_duration_secs(if flavour == DashFlavour::LowLatency {
            part_target.as_secs_f64().max(MIN_DURATION_SECS)
        } else {
            target_duration_secs
        })?),
        time_shift_buffer_depth: Some(xs_duration_secs(time_shift_buffer_depth_secs)?),
        segments: log
            .track(spec.track_id)
            .filter(|_| has_segments || flavour == DashFlavour::LowLatency)
            .map(|_| {
                vec![TrackSegments {
                    track_id: spec.track_id,
                    durations: vec![nominal_ticks],
                }]
            })
            .unwrap_or_default(),
        ..DashPackager::new(min_buffer_time)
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
    if flavour != DashFlavour::LowLatency {
        return Ok(match bits_per_second {
            Some(rate) if !has_segments => rates::state_bandwidth(&xml, *rate, limits),
            _ => Some(xml),
        });
    }
    let part_target_ms = u32::try_from(part_target.as_millis().max(1)).unwrap_or(u32::MAX);
    let chunk_duration_secs = f64::from(part_target_ms) / MILLIS_PER_SEC_F64;
    let latency_target_ms =
        u32::try_from(u64::from(part_target_ms) * LATENCY_TARGET_PARTS).unwrap_or(u32::MAX);
    let ato = (target_duration_secs - chunk_duration_secs).max(0.0);
    let ato = (ato * MILLIS_PER_SEC_F64).round() / MILLIS_PER_SEC_F64;
    let Ok(mut mpd) = Mpd::parse_with(xml.as_bytes(), limits) else {
        return Ok(None);
    };
    for template in mpd
        .periods
        .iter_mut()
        .flat_map(|p| p.adaptation_sets.iter_mut())
        .flat_map(|a| a.representations.iter_mut())
        .filter_map(|r| r.segment.template.as_mut())
    {
        template.multi.base.availability_time_offset = Some(ato);
        template.multi.base.availability_time_complete = Some(false);
    }
    if mpd.service_descriptions.is_empty() {
        use broadcast_dash::{Latency, ServiceDescription};
        let mut latency = Latency::default();
        latency.target = Some(u64::from(latency_target_ms));
        let mut sd = ServiceDescription::default();
        sd.id = Some(0);
        sd.latencies.push(latency);
        mpd.service_descriptions.push(sd);
    }
    Ok(mpd.to_xml().ok())
}
