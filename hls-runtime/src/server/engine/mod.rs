//! [`HlsOrigin`] — the LL-HLS origin [`ServedEgress`] (plan step 4):
//! blocking-reload/part-availability *decision* logic and playlist rendering,
//! rendered directly from a shared [`Trunk`] instead of the deleted
//! `MediaStore` push-fed rolling window.
//!
//! Master/media playlist tags are RFC 8216 §4.3.4 (`#EXT-X-STREAM-INF`) and
//! §4.3.3 (`#EXTM3U`/`#EXT-X-VERSION`, rendered by [`MediaPlaylist::to_m3u8`]);
//! the blocking reload query parameters (`_HLS_msn`/`_HLS_part`) are the
//! Blocking Playlist Reload mechanism of RFC 8216bis §6.2.5.2 — the client
//! asks the origin to hold the response open until the requested Media
//! Sequence Number/part is available, bounded by the caller's own
//! [`AwaitPolicy`] so the origin never hangs indefinitely.
//!
//! # Cold playlist hold
//!
//! A Media Playlist request without `_HLS_msn`/`_HLS_part` made before the
//! window holds a closed segment is answered [`EgressResponse::Await`], like a
//! blocking reload, until the first segment closes (see
//! [`HlsOriginConfig::with_hold_cold_playlist`]): clients that ignore Partial
//! Segments cannot open a playlist with no `EXTINF`. The hold shares the
//! blocking-reload bound; once the caller's [`AwaitPolicy`] expires the answer
//! is [`EgressResponse::NotFound`], which the adapter turns into `503 Service
//! Unavailable`. Spec: RFC 8216bis §4
//! (`private/specs-verified/hls/ietf/rfc8216bis-playlists.md`) and §6.2.5.2
//! (`private/specs-verified/hls/ietf/rfc8216bis-server-requirements.md`).
//!
//! # What comes straight from the `Trunk`, with no cache at all
//!
//! Every part-availability and blocking-reload decision reads the `Trunk`
//! directly, `&self`-shaped, every call:
//!
//! - **Live parts of the open segment** — [`Trunk::part_bytes`]/
//!   [`Trunk::parts_in_segment`] (step 3b-iv's live-part log). This is the
//!   whole reason step 3b-iv exists: before it, nothing in `Trunk` could
//!   answer "does part 3 of the segment currently being written exist",
//!   which is exactly what forced `MediaStore` to keep its own
//!   `live_parts`/`recent_parts` buffers in the first place.
//! - **Whether a segment has closed** — [`Trunk::last_closed_segment`].
//! - **The "in-progress-or-last-active segment" `MediaStore::latest_progress`
//!   used to track as a push-fed field** — [`HlsOrigin::live_edge`] derives
//!   it from the two queries above alone (`last_closed_segment() + 1`, probed
//!   via `parts_in_segment`), needing no field of its own. See that method's
//!   doc for the derivation and why it is exact, not a heuristic.
//! - **A just-closed segment's final part still resolving** — falls out of
//!   [`Trunk::part_bytes`] for free: [`media_plane::trunk::SegmentWriter::publish_segment`]
//!   deliberately never touches the live-part log (see `trunk`'s own module
//!   doc, "The live-part log"), so this crate no longer needs `MediaStore`'s
//!   separate `recent_parts` buffer at all — that buffer existed *only* to
//!   simulate exactly the guarantee the `Trunk` now gives natively.
//!
//! # The one thing that genuinely cannot come from the `Trunk` alone
//!
//! [`Trunk::subscribe_segments`] hands back a moving, single-consumer
//! [`SegmentCursor`] — there is no snapshot query over the segment log the
//! way [`Trunk::events_between`] gives the event log (see
//! `media_plane::egress`'s own module doc, "`ServedEgress::resolve` does not
//! take `&Trunk`", which anticipated exactly this). Rendering a Media
//! Playlist needs the **window** of currently-advertised closed segments
//! (their bytes, durations, and discontinuity bits), plus two numbers that
//! must survive eviction from that window: the lifetime-max segment
//! duration (RFC 8216bis §4.4.3.1's `TARGETDURATION` MUST) and the
//! cumulative discontinuity count that has rolled off the front
//! (`#EXT-X-DISCONTINUITY-SEQUENCE`, RFC 8216 §4.3.3.3). None of that is
//! answerable by a fresh `&self` call on `Trunk` — it has to be assembled by
//! draining a cursor over time.
//!
//! `Window` is that assembly, and it is **not** a second `MediaStore`: it
//! holds only bytes/duration/discontinuity-bit for the segments currently in
//! the advertised window, fed by exactly **one** [`SegmentCursor`] this
//! `HlsOrigin` owns — precisely the shape `media_plane::egress`'s module
//! doc prescribes ("a `ServedEgress` implementation... keeps its own
//! resolvable window in sync by draining [cursors]... `resolve` only ever
//! reads that already-synced state"). It carries none of `MediaStore`'s
//! other fields (`health`, `track_specs`, `created_at`, `window_segments()`
//! diagnostics) — those served `multimux`'s DASH/ll-DASH outputs, not
//! LL-HLS rendering, and are out of this step's scope (Step 5's problem, if
//! still needed once `multimux` is rewritten).
//!
//! The fMP4 **init segment** bytes are the other thing this module holds
//! outside the `Trunk`: an init segment is neither a sample, a finished
//! segment, an event, nor a live part — it is produced once by the
//! segmenter and never changes, so it was never in scope for any of
//! `Trunk`'s four rings. [`HlsOrigin::set_init`] is the (small, honest) side
//! channel for it — not a duplicate of anything `Trunk` holds.

use broadcast_core::ids::TrackId;
use broadcast_hls::PartIndex;
use media_plane::ids::{Generation, SegmentSeq};
use std::collections::{BTreeMap, HashMap, VecDeque};
use std::num::NonZeroUsize;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError, Weak};
use std::time::Duration;
use transmux::Container;

use broadcast_common::bcp47_language;
use broadcast_common::clock33::PTS_HZ;
use broadcast_core::timescale::Timescale;
use broadcast_core::units::{MILLIS_PER_SEC, NANOS_PER_SEC};

/// Whole nanoseconds in one [`timed_metadata::MediaTime`] tick (90 kHz).
const NANOS_PER_PTS_TICK: u128 = (NANOS_PER_SEC / PTS_HZ) as u128;
use super::resource::{
    IFRAME_SEGMENT_PREFIX, InitFile, PART_PREFIX, PartFile, ResourceFile, SEGMENT_PREFIX,
    SegmentFile,
};
use broadcast_core::stage;
use broadcast_core::stage::Stage;
use broadcast_hls::{
    ClosedCaptionsRef, DecimalSeconds, FrameRate, LowLatencyConfig, MapTag, MasterPlaylist,
    MediaPlaylist, MediaRendition, MediaSegment, MediaType, OpenSegment, PartSpec, SubRange,
    Variant, VideoRange,
};
use bytes::Bytes;
use media_plane::egress::{AwaitPolicy, CachePolicy, EgressResponse, ServedEgress};
use media_plane::trunk::{PartEntry, SegmentCursor, SegmentCursorItem, SegmentEntry, Trunk};

/// [`HlsOrigin`]'s `drained_through` before any drain has run: no real head
/// (`u32::MAX + 1` at most) equals it, so the first drain always happens.
const UNDRAINED: u64 = u64::MAX;

/// Lock `m`, recovering the guard from a poisoned mutex.
///
/// Every critical section in this module leaves its data structurally
/// consistent at each step (plain pushes/pops/assignments), so a panic in
/// some other thread that held the lock must not turn into a panic in every
/// later request (audit r09-O4 / T6, issues #1089/#1134).
fn locked<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Track id for the single rendition served per stream (no multi-track/
/// multi-rendition support yet).
pub const DEFAULT_TRACK_ID: TrackId = TrackId::new(1);

/// RFC 8216bis §6.2.2: the server MUST NOT remove a Media Segment from a live
/// Playlist if that would leave a Playlist shorter than three times the
/// Target Duration.
const LEAST_TARGET_DURATIONS: u32 = 3;

/// A segment is cut at (about) the target duration, so a window of fewer
/// segments cannot last [`LEAST_TARGET_DURATIONS`].
const MIN_WINDOW_SEGMENTS: usize = LEAST_TARGET_DURATIONS as usize;

/// RFC 8216bis §6.2.2: `EXT-X-PART` tags SHOULD be removed once they are
/// greater than three Target Durations from the end of the Playlist (and the
/// part must stay downloadable for as long again).
const PART_RETENTION_TARGET_DURATIONS: f64 = 3.0;

/// RFC 8216bis §6.2.6 (SHOULD): answer Not Found for a resource it cannot
/// find that no `EXT-X-PRELOAD-HINT` names. The live-edge
/// (open) segment is the one after the last closed segment, and a hinted part
/// is in it or in the one right after it — so a part more than this many
/// segments past the last closed one is refused rather than held open.
const FUTURE_PART_SEGMENT_BOUND: u32 = 2;

/// RFC 8216bis §6.2.5.2: the Advance Part Limit is 3 divided by the Part
/// Target Duration when that is under one second, and 3 otherwise. Expressed against the part target in milliseconds.
const ADVANCE_PART_LIMIT_NUMERATOR: u64 = 3;

/// RFC 8216bis §6.2.5.2 (SHOULD): a `_HLS_msn` in excess of the last Media
/// Segment's Media Sequence Number in the current Playlist plus two should be
/// rejected rather than always blocking to the caller's
/// timeout — a legitimate client only ever asks for the segment/part right
/// after the one it already has, so anything more than two segments beyond
/// the current last closed segment is either a malfunctioning client or abuse.
const ABUSE_MSN_FUTURE_BOUND: u64 = 2;

/// Default of [`HlsOriginConfig::with_hold_cold_playlist`].
pub const HOLD_COLD_PLAYLIST_DEFAULT: bool = true;

/// RFC 8216bis / Apple LL-HLS §4.4.3.7: `#EXT-X-SERVER-CONTROL`'s
/// `PART-HOLD-BACK` attribute MUST be at least 3x the part target duration
/// (`#EXT-X-PART-INF`'s `PART-TARGET`).
const PART_HOLD_BACK_MULTIPLIER: f64 = 3.0;

/// RFC 8216bis §4.4.3.8: `HOLD-BACK` MUST be at least three times the Target
/// Duration.
const HOLD_BACK_MULTIPLIER: f64 = 3.0;

/// RFC 8216bis §4.4.3.8: the Skip Boundary is at least six times the Target
/// Duration (advertised as `CAN-SKIP-UNTIL`).
const SKIP_BOUNDARY_MULTIPLIER: f64 = 6.0;

/// A minimal single-variant master playlist pointing at `media_playlist_name`
/// (the caller's configured media-playlist filename — e.g. multimux's
/// `Config::playlist_name`, defaulting to `"media.m3u8"`) — the same
/// regardless of any stream state (no multi-rendition support yet), so this
/// takes no `Trunk`/origin argument.
///
/// # Errors
/// [`broadcast_hls::Error::InvalidUri`] when `media_playlist_name` carries a
/// `"`, CR or LF: it is rendered as a URI line, so a newline would inject a
/// tag into the playlist instead of naming a resource (audit 20 finding 31,
/// issue #2842).
pub fn master_playlist_m3u8(
    media_playlist_name: &str,
    bandwidth_bps: u32,
) -> Result<String, broadcast_hls::Error> {
    let master = MasterPlaylist {
        variants: vec![Variant {
            bandwidth: bandwidth_bps,
            uri: media_playlist_name.to_string(),
            ..Default::default()
        }],
        ..Default::default()
    };
    master.to_m3u8()
}

/// Typed value of the `_HLS_skip` Delivery Directive (RFC 8216bis §6.2.5.1):
/// `YES` requests a delta update that skips older Media Segments, `v2` also
/// skips older `EXT-X-DATERANGE` tags.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum SkipDirective {
    /// Skip older Media Segments only (`_HLS_skip=YES`).
    Yes,
    /// Skip older Media Segments and older `EXT-X-DATERANGE` tags
    /// (`_HLS_skip=v2`).
    V2,
}

impl SkipDirective {
    /// The spec token for this directive value.
    pub fn name(&self) -> &'static str {
        match self {
            SkipDirective::Yes => "YES",
            SkipDirective::V2 => "v2",
        }
    }
}

broadcast_core::impl_spec_display!(SkipDirective);

/// HTTP Priority signalling data for an LL-HLS response (RFC 8216bis §6.2.6
/// / §6.3): the extensible priority scheme (RFC 9218) urgency the adapter
/// should attach to the response. Playlists MUST have urgency 1; Media
/// Segments urgencies 2 through 6; Partial Segments share the segment's
/// urgency band.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HttpPriority {
    /// RFC 9218 urgency value (lower is more urgent).
    pub urgency: u8,
    /// Whether the response may be delivered incrementally.
    pub incremental: bool,
}

impl HttpPriority {
    /// Urgency for a Media Playlist response.
    pub const PLAYLIST: Self = Self {
        urgency: 1,
        incremental: false,
    };
    /// Urgency for a Partial Segment or whole Media Segment response.
    pub const SEGMENT: Self = Self {
        urgency: 2,
        incremental: true,
    };
}

/// Blocking playlist reload query parameters (RFC 8216bis §6.2.5.2) — the
/// sans-IO counterpart of an adapter's own (likely serde-`Deserialize`)
/// query-string type; the adapter maps its wire query params into this.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct BlockingQuery {
    /// The Media Sequence Number the client already has, plus one — the
    /// origin should not respond until a segment/part beyond this is ready.
    pub hls_msn: Option<u64>,
    /// The part index (within `hls_msn`) the client is waiting for.
    pub hls_part: Option<u32>,
    /// The `_HLS_skip` Delivery Directive (RFC 8216bis §6.2.5.1), if any.
    pub hls_skip: Option<SkipDirective>,
    /// The `_HLS_primary` / `_HLS_primary_id` value (RFC 8216bis Appendix D.4),
    /// carried opaquely; the origin does not alter playlist rendering for it.
    pub hls_primary: Option<String>,
}

/// A whole segment a caller may still serve ahead of its close, as named by
/// [`HlsOrigin::stream_in_progress_segment`].
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct InProgressSegment {
    /// The request's wire name, exactly as it appeared.
    pub name: String,
    /// The served track id the name leads with.
    pub track: TrackId,
    /// The segment, numbered as the media playlist numbers it: the number
    /// its part names carry.
    pub number: broadcast_hls::MediaSequence,
}

impl InProgressSegment {
    /// The name of this segment's part `index`: the request's own segment
    /// name with its last field (`{seq}.{ext}`) replaced by `{index}.{ext}`.
    /// Both wire forms keep their fields, so this is
    /// `part-{track}-{seq}.{index}.{ext}` for the legacy name and
    /// `part-{track}-{instance}-{seq}.{index}.{ext}` for the instance-named
    /// one -- the two shapes [`HlsOrigin::resolve`] parses as a part.
    #[must_use]
    pub fn part_name(&self, index: PartIndex, ext: &str) -> String {
        let rest = self.name.strip_prefix(SEGMENT_PREFIX).unwrap_or(&self.name);
        match rest.rsplit_once('-') {
            Some((head, tail)) => {
                let last = tail.strip_suffix(&format!(".{ext}")).unwrap_or(tail);
                format!("{PART_PREFIX}{head}-{last}.{index}.{ext}")
            }
            None => format!("{PART_PREFIX}{}-{}.{index}.{ext}", self.track, self.number),
        }
    }
}

/// [`ServedEgress::Request`] for [`HlsOrigin`]: which wire resource is
/// being asked for. A data-carrying dispatch ADT (matches this crate's
/// `client::action::Action`/`ResourceId` convention) — see
/// `workspace-guards/tests/guards/label.rs`'s SKIP list.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum HlsRequest {
    /// `GET <media playlist>`, optionally carrying a blocking-reload query.
    Playlist {
        /// The track id to render the playlist for (a naming parameter only —
        /// see [`DEFAULT_TRACK_ID`]).
        track_id: TrackId,
        /// The blocking-reload query parameters, if any.
        query: BlockingQuery,
    },
    /// `GET` a dynamic origin resource by its wire filename (`init-{track}.mp4`,
    /// `seg-{track}-{seq}.m4s`, `part-{track}-{seq}.{idx}.m4s`).
    Resource {
        /// The requested filename, exactly as it appeared in the request path.
        name: String,
    },
    /// `GET <iframe playlist>` for `track_id`, optionally carrying a
    /// blocking-reload query.
    IFramePlaylist {
        /// The track id to render the I-frame playlist for.
        track_id: TrackId,
        /// The blocking-reload query parameters, if any.
        query: BlockingQuery,
        /// Filename of the primary (media) playlist this I-frame playlist's
        /// `#EXT-X-RENDITION-REPORT` points at (RFC 8216bis §4.4.5.4).
        media_playlist_name: String,
    },
}

/// [`ServedEgress::Body`] for [`HlsOrigin`]: the resolved body, typed by
/// which [`HlsRequest`] produced it. A data-carrying ADT — see
/// `workspace-guards/tests/guards/label.rs`'s SKIP list.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum HlsBody {
    /// A rendered Media Playlist (`#EXTM3U` text).
    Playlist(String),
    /// Resolved resource bytes (init/segment/part).
    Resource(Bytes),
}

/// One playlist-window-resident **closed** segment's identity/bytes —
/// `Window`'s per-entry shape. Deliberately narrower than the old
/// `MediaStore`'s `SegmentInfo`-derived window entries: this crate only ever
/// needs bytes + duration + the discontinuity bit to render a Media
/// Playlist, so that is all this holds.
#[derive(Clone)]
struct WindowSegment {
    sequence_number: SegmentSeq,
    /// The init-segment generation this segment was cut against (see
    /// [`InitStore`]).
    init_gen: Generation,
    bytes: Bytes,
    duration: Duration,
    discontinuous: bool,
    /// `SegmentEntry::break_after`.
    break_after: Option<Duration>,
    /// Byte length of the leading I-frame slice of this segment's first
    /// video sample, when the segment is usable in an I-frame playlist;
    /// `None` otherwise (audio-first, non-sync first sample, parse failure,
    /// or no video track).
    iframe_len: Option<u64>,
    /// The segment starts without any picture: no bytes, or no sample of the
    /// video track in its first fragment.
    pictureless: bool,
    /// This segment's `SegmentEntry::timeline_position`, in nanoseconds —
    /// carried through so [`HlsOrigin::closed_segments`] can hand it to a
    /// caller doing time-based windowing over a *different* source of
    /// segments (e.g. multimux's DVR archive, issue #900), without that
    /// caller needing a second cursor of its own just to learn it, with the
    /// timebase it was assigned on.
    start: timed_metadata::MediaTime,
    /// Mean video frame rate of this segment in millihertz, measured when the
    /// stream's SPS carries no VUI timing; `None` when not measurable.
    video_millihertz: Option<u32>,
    /// The start the writer reported for this segment, read when it drained into the window:
    /// the trunk's boundary table is bounded by `event_capacity`, the window is not.
    media_anchor: Option<timed_metadata::MediaTime>,
}

/// The date of one instant of a programme's timeline: `(timeline position,
/// wall epoch ms)`, taken when the first segment of any origin that holds a
/// clone arrives ([`HlsOriginConfig::with_arrival_anchor`]).
#[derive(Clone, Debug, Default)]
pub struct ArrivalAnchor(Arc<Mutex<Option<(timed_metadata::MediaTime, i64)>>>);

/// One closed segment's identity/metadata as tracked by this origin's
/// `Window` — [`HlsOrigin::closed_segments`]'s return shape. Deliberately
/// excludes the segment's bytes: a caller merging this with another
/// segment source (issue #900) fetches bytes through the normal
/// [`ServedEgress::resolve`] resource path when it needs them, not through
/// this snapshot.
#[derive(Debug, Clone, Copy, PartialEq)]
#[non_exhaustive]
pub struct ClosedSegment {
    /// This segment's sequence number (`_HLS_msn`-addressable).
    pub sequence_number: SegmentSeq,
    /// `SegmentEntry::timeline_position` — the `Trunk`'s absolute timeline,
    /// for time-based windowing across sources that share the same `Trunk`
    /// (e.g. multimux's DVR archive, whose own `IndexEntry::start` is exactly
    /// this same media time).
    pub start: timed_metadata::MediaTime,
    /// This segment's duration, as the `Duration` the `Trunk` cut it with.
    pub duration: core::time::Duration,
    /// Whether `#EXT-X-DISCONTINUITY` precedes this segment (RFC 8216
    /// §4.3.2.3).
    pub discontinuous: bool,
    /// The init-segment generation this segment was cut against (see
    /// [`HlsOrigin::init_name`]).
    pub init_generation: Generation,
}

impl ClosedSegment {
    /// Construct a [`ClosedSegment`] — needed because the type is
    /// `#[non_exhaustive]` (a struct-literal outside this crate does not
    /// typecheck), for a caller building test fixtures over the shape
    /// [`HlsOrigin::closed_segments`] returns (e.g. multimux's own
    /// catch-up merge tests, issue #900) without depending on this
    /// module's private `Window`.
    pub fn new(
        sequence_number: SegmentSeq,
        start: timed_metadata::MediaTime,
        duration: core::time::Duration,
        discontinuous: bool,
    ) -> Self {
        ClosedSegment {
            sequence_number,
            start,
            duration,
            discontinuous,
            init_generation: Generation::new(1),
        }
    }
}

/// The small per-[`HlsOrigin`] synced window this module's own doc
/// ("The one thing that genuinely cannot come from the `Trunk` alone")
/// explains the need for — fed by draining exactly one [`SegmentCursor`],
/// never pushed into directly.
struct Window {
    segments: VecDeque<WindowSegment>,
    capacity: usize,
    /// Largest segment duration ever drained, surviving window eviction —
    /// RFC 8216bis §4.4.3.1's `TARGETDURATION` MUST holds for *every*
    /// segment this origin has ever advertised, not just the ones still in
    /// the window (mirrors the deleted `MediaStore::max_segment_duration`).
    max_segment_duration_secs: f64,
    /// Highest per-segment bitrate (bits/second, rounded up) ever drained,
    /// surviving eviction — what a master playlist's `BANDWIDTH` (RFC 8216
    /// §4.3.4.2: an upper bound of the peak segment bitrate) is built from.
    /// `0` until a segment with a measurable duration has been drained.
    peak_bandwidth_bps: u64,
    /// Cumulative bytes of every segment ever drained, surviving window
    /// eviction — the numerator of the master playlist's
    /// `AVERAGE-BANDWIDTH` (RFC 8216bis §4.4.6.2, Apple authoring item 9.14:
    /// the average segment bit rate over the whole stream, not just the
    /// window).
    total_bytes: u64,
    /// Cumulative duration of every segment ever drained whose duration was
    /// non-zero, in nanoseconds, surviving eviction — the denominator of
    /// `AVERAGE-BANDWIDTH`. `0` until such a segment has been drained.
    total_duration_nanos: u128,
    /// Cumulative peak per-I-frame bitrate (bits/second, rounded up) over
    /// every I-frame-playlist-usable segment ever drained, surviving window
    /// eviction — `BANDWIDTH` of an `#EXT-X-I-FRAME-STREAM-INF`.
    iframe_peak_bandwidth_bps: u64,
    /// Cumulative byte length of every I-frame slice ever drained, surviving
    /// window eviction — the numerator (in bytes, converted to bits) of an
    /// I-frame variant's `AVERAGE-BANDWIDTH`.
    iframe_total_bytes: u64,
    /// Cumulative duration of every I-frame-playlist-usable segment ever
    /// drained whose duration was non-zero, in nanoseconds, surviving
    /// window eviction — the denominator of an I-frame variant's
    /// `AVERAGE-BANDWIDTH`.
    iframe_total_duration_nanos: u128,
    /// Cumulative count of discontinuities that have rolled off the front of
    /// the window — RFC 8216 §4.3.3.3's `#EXT-X-DISCONTINUITY-SEQUENCE`.
    /// Incremented exactly once per **evicted** entry whose
    /// [`WindowSegment::discontinuous`] was `true`; a discontinuity still
    /// inside the window is rendered as a per-segment `#EXT-X-DISCONTINUITY`
    /// tag instead (see [`MediaPlaylist::to_m3u8`]), never double-counted
    /// here.
    discontinuity_sequence: u64,
    /// The cursor reported lost segments (`Lagged`/`Gap`) since the last
    /// push: the next segment does not follow the window's last one.
    gap_pending: bool,
    /// The numbering goes on from another origin's, whose playlists clients may have seen.
    continues_another: bool,
}

impl Window {
    fn new(capacity: NonZeroUsize) -> Self {
        Window {
            segments: VecDeque::new(),
            capacity: capacity.get().max(MIN_WINDOW_SEGMENTS),
            max_segment_duration_secs: 0.0,
            peak_bandwidth_bps: 0,
            total_bytes: 0,
            total_duration_nanos: 0,
            iframe_peak_bandwidth_bps: 0,
            iframe_total_bytes: 0,
            iframe_total_duration_nanos: 0,
            discontinuity_sequence: 0,
            gap_pending: false,
            continues_another: false,
        }
    }

    /// The segment pushed last starts without any picture.
    fn note_pictureless(&mut self) {
        if let Some(last) = self.segments.back_mut() {
            last.pictureless = true;
        }
    }

    /// Record that the cursor lost segments: whatever is pushed next does not
    /// follow the current window contents.
    fn note_gap(&mut self) {
        self.gap_pending = true;
    }

    fn max_video_millihertz(&self) -> Option<u32> {
        self.segments
            .iter()
            .filter_map(|segment| segment.video_millihertz)
            .max()
    }

    /// Drop every window entry (they roll off the front, so their
    /// discontinuities count towards the discontinuity sequence).
    fn clear_rolling_off(&mut self) {
        let discontinuities = self.segments.iter().filter(|s| s.discontinuous).count();
        self.discontinuity_sequence = self
            .discontinuity_sequence
            .saturating_add(u64::try_from(discontinuities).unwrap_or(u64::MAX));
        self.segments.clear();
    }

    /// Absorb one drained [`SegmentEntry`]. At `capacity` the oldest entries go
    /// first, as long as what stays lasts three times the `target_duration` that
    /// the playlist states (RFC 8216bis §6.2.2): a window of short segments holds
    /// more of them. An entry without duration keeps none: one goes for it.
    ///
    /// A playlist numbers its segments implicitly (`EXT-X-MEDIA-SEQUENCE` +
    /// index, RFC 8216 §4.3.3.2), so the window must hold consecutive
    /// sequence numbers. An entry that does not directly follow the last one
    /// (numbers skipped, a repeat or a decrease), or that follows reported
    /// lost segments, starts a new run: the old entries are cleared and the
    /// entry is marked discontinuous (RFC 8216 §4.3.2.3) rather than being
    /// appended under a wrong implied number. Segments lost before the first
    /// one any playlist showed are no discontinuity: nothing precedes it.
    fn push(
        &mut self,
        entry: SegmentEntry,
        init_gen: Generation,
        iframe_len: Option<u64>,
        video_millihertz: Option<u32>,
        media_start: Option<timed_metadata::MediaTime>,
        target_duration: Duration,
    ) {
        let follows = self
            .segments
            .back()
            .is_none_or(|last| last.sequence_number.checked_next() == Some(entry.sequence_number));
        let mut discontinuous = entry.discontinuous;
        if !follows || self.gap_pending {
            discontinuous |= !self.segments.is_empty() || self.continues_another;
            self.clear_rolling_off();
        }
        self.gap_pending = false;
        // RFC 8216bis §4.4.4.5: a different Media Initialization Section
        // starts a new timeline segment — `EXT-X-DISCONTINUITY` precedes the
        // first segment that uses it (audit r09-C2, issue #1030).
        if self
            .segments
            .back()
            .is_some_and(|last| last.init_gen != init_gen)
        {
            discontinuous = true;
        }

        self.max_segment_duration_secs = self
            .max_segment_duration_secs
            .max(entry.duration.as_secs_f64());
        if let Some(bps) = segment_bandwidth_bps(entry.bytes.len(), entry.duration) {
            self.peak_bandwidth_bps = self.peak_bandwidth_bps.max(bps);
        }
        // Totals are cumulative over every drained segment and are never
        // reset on eviction (or on a discontinuity): `AVERAGE-BANDWIDTH`
        // describes the whole stream. A zero-duration segment has no
        // measurable bit rate, so it contributes to neither total.
        if !entry.duration.is_zero() {
            self.total_bytes = self
                .total_bytes
                .saturating_add(u64::try_from(entry.bytes.len()).unwrap_or(u64::MAX));
            self.total_duration_nanos = self
                .total_duration_nanos
                .saturating_add(entry.duration.as_nanos());
        }
        // I-frame accounting: per usable entry, bits = iframe_len * 8 over the
        // segment's EXTINF duration. Cumulative over every drained segment,
        // surviving eviction (mirrors the media totals above).
        if let Some(len) = iframe_len {
            if let Some(bps) =
                segment_bandwidth_bps(usize::try_from(len).unwrap_or(usize::MAX), entry.duration)
            {
                self.iframe_peak_bandwidth_bps = self.iframe_peak_bandwidth_bps.max(bps);
            }
            if !entry.duration.is_zero() {
                self.iframe_total_bytes = self.iframe_total_bytes.saturating_add(len);
                self.iframe_total_duration_nanos = self
                    .iframe_total_duration_nanos
                    .saturating_add(entry.duration.as_nanos());
            }
        }
        let least = target_duration.saturating_mul(LEAST_TARGET_DURATIONS);
        let mut stays: Duration = self.segments.iter().map(|s| s.duration).sum();
        stays = stays.saturating_add(entry.duration);
        while self.segments.len() >= self.capacity
            && let Some(front) = self.segments.front()
        {
            stays = stays.saturating_sub(front.duration);
            let lasts = !front.duration.is_zero() && !entry.duration.is_zero();
            if lasts && stays < least {
                break;
            }
            self.discontinuity_sequence = self
                .discontinuity_sequence
                .saturating_add(u64::from(front.discontinuous));
            self.segments.pop_front();
            if entry.duration.is_zero() {
                break;
            }
        }
        self.segments.push_back(WindowSegment {
            sequence_number: entry.sequence_number,
            init_gen,
            bytes: entry.bytes,
            duration: entry.duration,
            discontinuous,
            break_after: entry.break_after,
            start: timed_metadata::MediaTime::from_90khz_ticks(
                u64::try_from(u128::from(entry.timeline_position.as_nanos()) / NANOS_PER_PTS_TICK)
                    .unwrap_or(u64::MAX),
            ),
            iframe_len,
            pictureless: false,
            video_millihertz,
            media_anchor: media_start,
        });
    }

    /// The bytes of segment `sequence_number`; none for a gap placeholder,
    /// whose request RFC 8216bis §4.4.4.7 forbids and which has no body to
    /// serve. The window holds consecutive
    /// sequence numbers (see [`Self::push`]), so the number identifies at
    /// most one entry; it is addressed by offset from the front and the
    /// entry's own number is re-checked.
    fn bytes_of(&self, sequence_number: SegmentSeq) -> Option<Bytes> {
        let front = self.segments.front()?.sequence_number;
        let index = usize::try_from(sequence_number.checked_distance_from(front)?).ok()?;
        let segment = self.segments.get(index)?;
        (segment.sequence_number == sequence_number && !segment.bytes.is_empty())
            .then(|| segment.bytes.clone())
    }
}

enum Prepared {
    Segment(PreparedSegment),
    Gap,
}

/// The video-side bandwidth figures a master playlist variant is built from.
struct MasterBandwidth {
    video_part_peak: u64,
    video_avg: Option<u32>,
}

/// The per-playlist attributes every master playlist variant carries.
struct MasterExtra {
    primary_codecs: Option<String>,
    subtitles_group: Option<String>,
    closed_captions: Option<ClosedCaptionsRef>,
    extra_attrs: Vec<(String, broadcast_hls::AttrValue)>,
}

/// The live edge as one render sees it: the open segment's sequence number
/// and the live parts the `Trunk` holds for it.
struct LiveEdge {
    seq: SegmentSeq,
    parts: Vec<PartEntry>,
    /// Whether the open segment and its preload hint may be advertised.
    ///
    /// Only once the live edge is genuinely a not-yet-closed segment with at
    /// least one live part -- never an already-closed segment's lingering
    /// parts (the `Trunk`'s live-part log deliberately does not evict them on
    /// close; see `trunk`'s own module doc). Classic HLS (no
    /// `.low_latency(...)` call, issue #873) never advertises an in-progress
    /// segment at all: RFC 8216bis section 4.4.4.9's trailing-`#EXT-X-PART`-only
    /// representation is itself an LL-HLS directive, so it is gated on low
    /// latency being enabled, not merely on the Trunk happening to have live
    /// parts.
    open: bool,
    low_latency: bool,
}

/// One drained segment, ready to be pushed into the window.
struct PreparedSegment {
    entry: SegmentEntry,
    init_gen: Generation,
    iframe_len: Option<u64>,
    pictureless: bool,
    video_rate: Option<u32>,
    media_start: Option<timed_metadata::MediaTime>,
}

/// A copy of the window state `render_playlist` reads (see
/// [`HlsOrigin::window_view`]).
struct WindowView {
    segments: VecDeque<WindowSegment>,
    capacity: usize,
    max_segment_duration_secs: f64,
    discontinuity_sequence: u64,
}

/// The init segments this origin has served, by generation.
///
/// A resource name must always map to the same bytes for `Immutable` to be
/// true (audit r09-C2, issue #1030), so a changed init segment gets a new
/// generation and a new versioned name,
/// `init-{track}-{instance}-{generation}.mp4`; the
/// bare `init-{track}.mp4` always means "the current one" and is served
/// [`CachePolicy::NoCache`].
struct InitStore {
    /// How many superseded generations stay resolvable.
    keep: usize,
    /// Generation of `current` (`0` = no init set yet); starts at `1`.
    generation: Generation,
    current: Option<Bytes>,
    /// The last `keep` generations' bytes, oldest first.
    history: VecDeque<(Generation, Bytes)>,
    /// `(first origin sequence number cut against it, generation)`, oldest
    /// first: segment `seq` belongs to the last entry whose first number is
    /// `<= seq`.
    starts: VecDeque<(SegmentSeq, Generation)>,
}

impl InitStore {
    fn new(keep: usize) -> Self {
        Self {
            keep,
            generation: Generation::default(),
            current: None,
            history: VecDeque::new(),
            starts: VecDeque::new(),
        }
    }

    /// Record `bytes`; a new generation only if they differ from the current
    /// init. `next_seq` is the first segment not yet closed.
    fn set(&mut self, bytes: Bytes, next_seq: SegmentSeq) {
        if self.current.as_ref() == Some(&bytes) {
            return;
        }
        self.generation = Generation::new(self.generation.value().saturating_add(1));
        // The very first init covers every segment ever seen.
        let first_seq = if self.current.is_none() {
            SegmentSeq::new(0)
        } else {
            next_seq
        };
        self.current = Some(bytes.clone());
        self.history.push_back((self.generation, bytes));
        self.starts.push_back((first_seq, self.generation));
        while self.history.len() > self.keep {
            self.history.pop_front();
        }
        while self.starts.len() > self.keep {
            self.starts.pop_front();
        }
    }

    /// The generation segment `seq` was cut against (`1` before any init).
    fn generation_for(&self, seq: SegmentSeq) -> Generation {
        self.starts
            .iter()
            .rev()
            .find(|(first, _)| *first <= seq)
            .or_else(|| self.starts.front())
            .map_or(Generation::new(1), |&(_, generation)| generation)
    }

    fn bytes_of(&self, generation: Generation) -> Option<Bytes> {
        self.history
            .iter()
            .find(|(g, _)| *g == generation)
            .map(|(_, b)| b.clone())
    }
}

/// `SUPPLEMENTAL-CODECS` compatibility brand of a Dolby Vision stream whose
/// base layer is HDR10 (`dv_bl_signal_compatibility_id` 1)
/// (`private/specs-verified/hls/apple/hls-authoring-spec.md`, "The
/// SUPPLEMENTAL-CODECS attribute").
const DV_BRAND_HDR10: &str = "db1p";
/// Brand for an HLG-compatible base layer (id 4), same table.
const DV_BRAND_HLG: &str = "db4h";
/// `SUPPLEMENTAL-CODECS` compatibility brand announcing HDR10+ dynamic
/// metadata (`private/specs-verified/hls/apple/hls-authoring-spec.md`, "The
/// SUPPLEMENTAL-CODECS attribute": adding a brand of `cdm4` signals HDR10+
/// metadata).
const HDR10PLUS_BRAND: &str = "cdm4";
/// ITU-T H.273 `transfer_characteristics` of SMPTE ST 2084 (PQ).
const TRANSFER_PQ: u8 = 16;
const MILLIHERTZ_PER_HZ: u128 = 1000;
/// Whole nanoseconds in one millisecond.
const NANOS_PER_MILLI: u128 = (NANOS_PER_SEC / MILLIS_PER_SEC) as u128;
/// Rounding term for a nanosecond-to-millisecond conversion: half a
/// millisecond in nanoseconds.
const MILLI_ROUNDING_NANOS: u128 = NANOS_PER_MILLI / 2;

/// `trun` sample flag `sample_is_non_sync_sample` (ISO/IEC 14496-12:2026
/// §8.8.3.1, bit 16).
const SAMPLE_FLAG_IS_NON_SYNC: u32 = 1 << 16;

const MIN_SAMPLES_FOR_RATE: u64 = 2;

const SUPPLEMENTAL_CODECS_ATTR: &str = "SUPPLEMENTAL-CODECS";

/// How a Dolby Vision video track is announced in the multivariant playlist.
struct DolbyVisionHls {
    codecs: String,
    supplemental_codecs: Option<String>,
    video_range: VideoRange,
}

/// Apple HLS authoring spec "The SUPPLEMENTAL-CODECS attribute": a
/// compatible base layer keeps its own codec string in `CODECS` and names the
/// Dolby Vision codec plus brand in `SUPPLEMENTAL-CODECS`, with `VIDEO-RANGE`
/// matching the brand (HDR10 base: PQ, HLG base: HLG). A base layer that is not
/// SDR/HDR compliant (id 0, profile 5) is announced as `dvh1.PP.LL` in `CODECS`
/// with `VIDEO-RANGE=PQ`
/// (`private/specs-verified/dolby/vision/dolby-vision-streams-in-hls-v2.0-2018-11.md`
/// section 3 examples). Other compatibility ids have no brand in the verified
/// text and are not signalled.
fn dolby_vision_hls(spec: &transmux::TrackSpec) -> Option<DolbyVisionHls> {
    use isobmff::DoviBlSignalCompatibilityId as Ccid;
    let record = spec.dovi.as_ref()?;
    if !record.is_single_layer() || !record.is_hevc_profile() {
        return None;
    }
    let dv = record.codec_string()?;
    match record.bl_signal_compatibility_id {
        Ccid::None => Some(DolbyVisionHls {
            codecs: dv,
            supplemental_codecs: None,
            video_range: VideoRange::Pq,
        }),
        Ccid::Hdr10 => Some(DolbyVisionHls {
            codecs: transmux::rfc6381_codec_string(&spec.config).ok()?,
            supplemental_codecs: Some(format!("{dv}/{DV_BRAND_HDR10}")),
            video_range: VideoRange::Pq,
        }),
        Ccid::Hlg => Some(DolbyVisionHls {
            codecs: transmux::rfc6381_codec_string(&spec.config).ok()?,
            supplemental_codecs: Some(format!("{dv}/{DV_BRAND_HLG}")),
            video_range: VideoRange::Hlg,
        }),
        _ => None,
    }
}

/// `SUPPLEMENTAL-CODECS` value of an HDR10+ HEVC track: the track's own HEVC
/// codec string plus the `cdm4` brand. Apple prints this form only for AV1
/// (`av01.0.05M.10.0.112/cdm4`); applying the same rule to HEVC
/// (`hvc1.2.4.L153.B0/cdm4`) is an INFERENCE from the rule, not an Apple
/// example (`private/specs-verified/smpte/hdr10plus/hdr10plus-manifest-signalling.md`).
/// Only a PQ stream is announced, since HDR10+ rides on an HDR10 base layer
/// and HLS has no separate `VIDEO-RANGE` value for it.
fn hdr10plus_supplemental_codecs(spec: &transmux::TrackSpec) -> Option<String> {
    if !spec.hdr10plus
        || !matches!(
            spec.config,
            transmux::CodecConfig::Hevc { .. } | transmux::CodecConfig::Av1 { .. }
        )
    {
        return None;
    }
    let transfer = spec
        .display
        .as_ref()?
        .video_signal
        .as_ref()?
        .colour()?
        .transfer()
        .code();
    if transfer != TRANSFER_PQ {
        return None;
    }
    let codec = transmux::rfc6381_codec_string(&spec.config).ok()?;
    Some(format!("{codec}/{HDR10PLUS_BRAND}"))
}

fn dedupe_rendition_names(mut media: Vec<MediaRendition>) -> Vec<MediaRendition> {
    let mut seen: std::collections::BTreeSet<(String, String)> = std::collections::BTreeSet::new();
    for m in &mut media {
        let base = m.name.clone();
        let mut n = 1u32;
        while !seen.insert((m.group_id.clone(), m.name.clone())) {
            n += 1;
            m.name = format!("{base} ({n})");
        }
    }
    media
}

fn channel_count_string(config: &transmux::CodecConfig) -> Option<String> {
    let n = match config {
        transmux::CodecConfig::Aac { channel_count, .. }
        | transmux::CodecConfig::Ac3 { channel_count, .. }
        | transmux::CodecConfig::Eac3 { channel_count, .. }
        | transmux::CodecConfig::Opus { channel_count, .. }
        | transmux::CodecConfig::Flac { channel_count, .. }
        | transmux::CodecConfig::Ac4 { channel_count, .. }
        | transmux::CodecConfig::MpegH { channel_count, .. }
        | transmux::CodecConfig::MpegAudio { channel_count, .. } => *channel_count,
        _ => return None,
    };
    Some(n.to_string())
}

/// The top-level `moof` of `segment` and its offset.
fn first_moof(
    segment: &[u8],
    limits: &isobmff::Limits,
) -> Option<(u64, isobmff::movie_fragment::MovieFragmentBox)> {
    let found = isobmff::BoxIter::clamped(segment)
        .filter_map(|b| b.ok())
        .find(|b| b.header.box_type.is(&isobmff::segments::MOOF))?;
    let moof_off = found.start as u64;
    let body = &segment[found.payload_start()..found.end];
    let moof = isobmff::movie_fragment::MovieFragmentBox::parse_body_budgeted(body, &mut {
        limits.max_zero_width_trun_samples
    })
    .ok()?;
    Some((moof_off, moof))
}

/// Mean video frame rate of one segment in millihertz, rounded to three
/// decimal places (RFC 8216bis section 4.4.6.2): `samples * timescale / ticks`.
fn segment_frame_rate_millihertz(
    samples: u64,
    ticks: u64,
    timescale: Timescale,
    max_millihertz: u32,
) -> Option<u32> {
    if samples < MIN_SAMPLES_FOR_RATE || ticks == 0 {
        return None;
    }
    let ticks = u128::from(ticks);
    let millihertz =
        (u128::from(samples) * u128::from(timescale.get()) * MILLIHERTZ_PER_HZ + ticks / 2) / ticks;
    u32::try_from(millihertz)
        .ok()
        .filter(|mh| *mh <= max_millihertz)
}

/// Every track spec an fMP4 Media Initialization Section announces, or `None`
/// when the bytes are not one.
///
/// The stage is fed the init alone: as soon as the `moov` is parsed it exposes
/// every track it holds with its unrefined spec, which is what the origin
/// advertises until the first segment arrives.
fn init_track_specs(plain: &[u8], limits: isobmff::Limits) -> Option<Vec<transmux::TrackSpec>> {
    let mut demux =
        transmux::mp4_demux::Mp4Demux::sequential(transmux::mp4_demux::Mp4DemuxConfig::new(limits));
    demux
        .feed(
            transmux::mp4_demux::Mp4Input::Next(plain),
            stage::Instant::ZERO,
        )
        .ok()?;
    Some(demux.init_tracks().cloned().collect())
}

/// The `segment`'s video sample ranges, resolved against its first `moof`
/// and its `mdat`s under `limits`. `None` when it will not parse.
fn video_sample_ranges(
    segment: &[u8],
    video_track_id: TrackId,
    limits: &isobmff::Limits,
) -> Option<Vec<isobmff::frag_offsets::FragmentSampleRange>> {
    let (moof_off, moof) = first_moof(segment, limits)?;
    let mdats = isobmff::frag_offsets::mdat_ranges(segment);
    isobmff::frag_offsets::sample_ranges_in(
        moof_off,
        &moof,
        video_track_id,
        &mdats,
        isobmff::frag_offsets::sample_bytes_budget(segment.len() as u64),
    )
    .ok()
}

/// Mean video frame rate of an fMP4 `segment` from its `trun` durations, or
/// `None` when the segment cannot be parsed or holds no video samples.
fn fmp4_video_rate(
    segment: &[u8],
    video_track_id: TrackId,
    timescale: Timescale,
    max_millihertz: u32,
    limits: &isobmff::Limits,
) -> Option<u32> {
    let samples = video_sample_ranges(segment, video_track_id, limits)?;
    let ticks: u64 = samples.iter().map(|r| u64::from(r.duration)).sum();
    segment_frame_rate_millihertz(
        u64::try_from(samples.len()).ok()?,
        ticks,
        timescale,
        max_millihertz,
    )
}

/// Mean video frame rate of a self-initialising MPEG-TS `segment` from the
/// demuxed video samples' ticks, which `StreamingTsDemux` unwraps through
/// `broadcast_common::clock33`.
fn ts_video_rate(
    segment: &[u8],
    max_millihertz: u32,
    probe: transmux::TsDemuxLimits,
) -> Option<u32> {
    let whole = segment.len();
    let mut demux = transmux::StreamingTsDemux::new(
        probe
            .with_max_pes_unit_bytes(
                core::num::NonZeroUsize::new(whole).unwrap_or(core::num::NonZeroUsize::MIN),
            )
            .with_max_probe_backlog_bytes(whole)
            .with_max_probe_backlog_total_bytes(whole)
            .with_max_unattributed_bytes(whole)
            .with_max_degraded_events(whole)
            .with_max_programs(whole)
            .with_max_es_pids(whole)
            .with_max_pes_total_bytes(whole)
            .with_damaged_units(transmux::UnitLossPolicy::DeliverFlagged),
    );
    demux.feed(segment).ok()?;
    demux.finish().ok()?;
    let mut video: Option<(TrackId, Timescale)> = None;
    let mut samples: u64 = 0;
    let mut ticks: u64 = 0;
    while let Some(event) = demux.poll_event() {
        match event {
            transmux::DemuxEvent::TrackAdded(spec) if spec.config.is_video() => {
                video = Some((spec.track_id, spec.timescale));
            }
            transmux::DemuxEvent::Sample {
                track_id, sample, ..
            } if Some(track_id) == video.map(|(id, _)| id) => {
                samples += 1;
                ticks += u64::from(
                    sample
                        .timing
                        .and_then(|timing| timing.duration())
                        .unwrap_or(0),
                );
            }
            _ => {}
        }
    }
    let (_, timescale) = video?;
    segment_frame_rate_millihertz(samples, ticks, timescale, max_millihertz)
}

/// Compute the byte length of the leading I-frame slice of `segment`'s first
/// video sample, or `None` when the segment cannot back an I-frame playlist
/// entry (audio-first layout, non-sync first sample, parse failure, or no
/// usable mdat/moof).
fn compute_iframe_len(
    segment: &[u8],
    video_track_id: TrackId,
    limits: &isobmff::Limits,
) -> Option<u64> {
    let samples = video_sample_ranges(segment, video_track_id, limits)?;
    if samples.is_empty() {
        return None;
    }
    let first = samples[0];
    // A sample is a sync sample when bit 16 of its flags is clear.
    if first.flags & SAMPLE_FLAG_IS_NON_SYNC != 0 {
        return None;
    }
    // The first video sample must start exactly at an mdat payload start: no
    // other track's bytes may precede it.
    let sample_start = usize::try_from(first.start).ok()?;
    let mdat_payload_start = u64::try_from(mdat_payload_start_for(segment, sample_start)?).ok()?;
    if first.start != mdat_payload_start {
        return None;
    }
    Some(first.end)
}

/// Whether `segment` starts without any picture: it has no bytes, or its
/// first fragment has no sample of the video track.
fn starts_without_pictures(
    segment: &[u8],
    video_track_id: TrackId,
    limits: &isobmff::Limits,
) -> bool {
    segment.is_empty()
        || video_sample_ranges(segment, video_track_id, limits).is_some_and(|s| s.is_empty())
}

/// Byte offset of the `mdat` payload that contains `sample_start`, if any.
fn mdat_payload_start_for(segment: &[u8], sample_start: usize) -> Option<usize> {
    isobmff::BoxIter::clamped(segment)
        .filter_map(|b| b.ok())
        .filter(|b| b.header.box_type.is(&isobmff::segments::MDAT))
        .find(|b| (b.payload_start()..b.end).contains(&sample_start))
        .map(|b| b.payload_start())
}

/// The mean segment bitrate in bits/second over the whole stream — RFC
/// 8216bis §4.4.6.2 `AVERAGE-BANDWIDTH` (Apple authoring item 9.14) — rounded
/// to nearest, or `None` when no measurable segment has been drained
/// (`total_duration_nanos == 0`) or the figure does not fit
/// a `u32`.
///
/// Exact integer arithmetic: `bits * 1e9` is computed in `u128` (a `u64` byte
/// total times 8e9 cannot overflow it) before the single division.
fn average_bandwidth_bps(total_bytes: u64, total_duration_nanos: u128) -> Option<u32> {
    if total_duration_nanos == 0 {
        return None;
    }
    let bits_nanos = u128::from(total_bytes)
        .checked_mul(8)?
        .checked_mul(NANOS_PER_SEC as u128)?;
    let mean = bits_nanos.checked_add(total_duration_nanos / 2)? / total_duration_nanos;
    u32::try_from(mean).ok()
}

/// A segment's bitrate in bits/second, rounded up (so a `BANDWIDTH` built
/// from it is never below the true value), or `None` for a zero duration or
/// an overflowing figure.
fn segment_bandwidth_bps(len: usize, duration: Duration) -> Option<u64> {
    let nanos = duration.as_nanos();
    if nanos == 0 {
        return None;
    }
    let bits = u128::try_from(len).ok()?.checked_mul(8)?;
    let bps = bits.checked_mul(NANOS_PER_SEC as u128)?.div_ceil(nanos);
    u64::try_from(bps).ok()
}

/// Error returned by [`HlsOrigin::new`] for an invalid configuration — never a
/// silently-defaulted value (issue #873).
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum HlsOriginBuildError {
    /// [`HlsOriginConfig::for_profile`]'s `target_duration` was zero:
    /// `EXT-X-TARGETDURATION` must be a positive integer (RFC 8216bis
    /// §4.4.3.1). A `Duration` is finite and non-negative by construction.
    #[error("HlsOriginConfig::new(.., target_duration, .., 7, 16) must be positive")]
    InvalidTargetDuration,
    /// [`HlsOriginConfig::with_low_latency`] was given a part target of `0`:
    /// `#EXT-X-PART-INF`'s `PART-TARGET` must be a positive duration (RFC
    /// 8216bis §4.4.3.7), and the Advance Part Limit divides by it.
    #[error(
        "HlsOriginConfig::new(.., 7, 16).with_low_latency(Duration::ZERO): the part target must be positive"
    )]
    ZeroPartTarget,
    /// [`HlsOriginConfig::with_media_sequence_offset`] is so large that
    /// `offset + u32::MAX` (the largest origin sequence number) would not fit
    /// a `u64` Media Sequence Number.
    #[error(
        "HlsOriginConfig::new(.., 7, 16).with_media_sequence_offset(...) leaves no room for u32 sequence numbers"
    )]
    MediaSequenceOffsetTooLarge,
    /// [`HlsOriginConfig::with_declared_bandwidth_bps`] was given `0` or a value
    /// greater than `u32::MAX`.
    #[error(
        "HlsOriginConfig::new(.., 7, 16).with_declared_bandwidth_bps(...) must be > 0 and <= u32::MAX"
    )]
    InvalidDeclaredBandwidth,
    /// An audio rendition's `group_id` is empty.
    #[error(
        "HlsOriginConfig::new(.., 7, 16).with_audio_renditions(...): group_id must be non-empty"
    )]
    EmptyAudioRenditionGroupId,
    /// An audio rendition's `name` is empty.
    #[error("HlsOriginConfig::new(.., 7, 16).with_audio_renditions(...): name must be non-empty")]
    EmptyAudioRenditionName,
    /// Two audio renditions in one group share a `NAME`.
    #[error(
        "HlsOriginConfig::new(.., 7, 16).with_audio_renditions(...): duplicate NAME in a group"
    )]
    DuplicateAudioRenditionName,
    /// An audio rendition group does not have exactly one `DEFAULT=YES` member.
    #[error(
        "HlsOriginConfig::new(.., 7, 16).with_audio_renditions(...): a group must have exactly one DEFAULT=YES member"
    )]
    AudioRenditionDefaultCount,
    /// A `DEFAULT=YES` audio rendition is not `AUTOSELECT=YES` (RFC 8216bis §4.4.6.1).
    #[error(
        "HlsOriginConfig::new(.., 7, 16).with_audio_renditions(...): DEFAULT=YES requires AUTOSELECT=YES"
    )]
    AudioRenditionDefaultNotAutoselect,
    /// An audio rendition's `language` is empty.
    #[error(
        "HlsOriginConfig::new(.., 7, 16).with_audio_renditions(...): language must be non-empty"
    )]
    EmptyAudioRenditionLanguage,
    /// An audio rendition's `uri` is empty.
    #[error("HlsOriginConfig::new(.., 7, 16).with_audio_renditions(...): uri must be non-empty")]
    EmptyAudioRenditionUri,
    /// Audio rendition groups do not all have the same members (RFC 8216bis §4.4.6.1).
    #[error(
        "HlsOriginConfig::new(.., 7, 16).with_audio_renditions(...): every group must have the same members, differing only in URI and CHANNELS"
    )]
    AudioRenditionGroupsDiffer,
    /// A subtitle rendition's `name` is empty.
    #[error(
        "HlsOriginConfig::new(.., 7, 16).with_subtitle_renditions(...): name must be non-empty"
    )]
    EmptySubtitleRenditionName,
    /// A subtitle rendition's `language` is empty (Apple HLS Authoring Spec 4.7).
    #[error(
        "HlsOriginConfig::new(.., 7, 16).with_subtitle_renditions(...): language must be non-empty"
    )]
    EmptySubtitleRenditionLanguage,
    /// A subtitle rendition's `uri` is empty.
    #[error("HlsOriginConfig::new(.., 7, 16).with_subtitle_renditions(...): uri must be non-empty")]
    EmptySubtitleRenditionUri,
    /// Two subtitle renditions share a `NAME`.
    #[error("HlsOriginConfig::new(.., 7, 16).with_subtitle_renditions(...): duplicate NAME")]
    DuplicateSubtitleRenditionName,
    /// Two subtitle renditions share a `URI`.
    #[error("HlsOriginConfig::new(.., 7, 16).with_subtitle_renditions(...): duplicate URI")]
    DuplicateSubtitleRenditionUri,
    /// A `DEFAULT=YES` subtitle rendition is not `AUTOSELECT=YES` (RFC 8216 §4.3.4.1.1).
    #[error(
        "HlsOriginConfig::new(.., 7, 16).with_subtitle_renditions(...): DEFAULT=YES requires AUTOSELECT=YES"
    )]
    SubtitleRenditionDefaultNotAutoselect,
    /// More than one subtitle rendition is `DEFAULT=YES` (RFC 8216 §4.3.4.1.1).
    #[error(
        "HlsOriginConfig::new(.., 7, 16).with_subtitle_renditions(...): at most one DEFAULT=YES member"
    )]
    MultipleDefaultSubtitleRenditions,
    /// `subtitle_sibling_origins` is non-empty but not one per declared rendition.
    #[error(
        "HlsOriginConfig::new(.., 7, 16).with_subtitle_sibling_origins(...): one origin per declared subtitle rendition"
    )]
    SubtitleSiblingCountMismatch,
    /// A subtitle sibling origin is not a [`Container::WebVtt`] origin.
    #[error(
        "HlsOriginConfig::new(.., 7, 16).with_subtitle_sibling_origins(...): sibling must be a WebVtt origin"
    )]
    SubtitleSiblingNotWebVtt,
    /// A subtitle sibling's `EXT-X-TARGETDURATION` differs from this origin's
    /// (Apple HLS Authoring Spec 5.6).
    #[error(
        "HlsOriginConfig::new(.., 7, 16).with_subtitle_sibling_origins(...): sibling target duration must equal this origin's"
    )]
    SubtitleSiblingTargetDurationMismatch,
    /// A closed-caption override's `instream_id` is not `CC1`..`CC4` or
    /// `SERVICE1`..`SERVICE63`.
    #[error(
        "HlsOriginConfig::new(.., 7, 16).with_closed_caption_overrides(...): invalid INSTREAM-ID"
    )]
    InvalidClosedCaptionInstreamId,
    /// Two closed-caption overrides name the same `INSTREAM-ID`.
    #[error(
        "HlsOriginConfig::new(.., 7, 16).with_closed_caption_overrides(...): duplicate INSTREAM-ID"
    )]
    DuplicateClosedCaptionInstreamId,
}

/// Error returned by [`HlsOrigin::master_playlist`].
#[derive(Debug, PartialEq, thiserror::Error, Clone)]
#[non_exhaustive]
pub enum HlsMasterError {
    /// No segment with a measurable duration has been published yet and no
    /// declared bandwidth was configured, so `BANDWIDTH` cannot be
    /// determined.
    #[error("BANDWIDTH unknown: no measured segment and no declared bandwidth")]
    BandwidthUnknown,
    /// The measured peak segment bitrate does not fit the `u32` `BANDWIDTH`
    /// of a master playlist variant.
    #[error("measured BANDWIDTH {bandwidth} exceeds u32")]
    #[non_exhaustive]
    BandwidthOverflow {
        /// The measured peak segment bitrate, bits per second.
        bandwidth: u64,
    },
    /// The master playlist could not be rendered (a field carries a
    /// character forbidden in an HLS quoted string).
    #[error("master playlist render failed: {0}")]
    Render(broadcast_hls::Error),
    /// An audio rendition's `uri` equals the media playlist name.
    #[error("audio rendition uri must not equal the media playlist name")]
    AudioRenditionUriEqualsMediaPlaylist,
}

/// Validate a list of audio rendition declarations (RFC 8216bis §4.4.6.1).
pub fn validate_audio_renditions(decls: &[AudioRenditionDecl]) -> Result<(), HlsOriginBuildError> {
    validate_audio_renditions_inner(decls, true)
}

/// Relaxed validation for split-audio routes where `LANGUAGE`/`NAME`/`CHANNELS`
/// may be left empty to be derived from the sibling audio track at render time
/// (issue #1428 slice 3). Only structural rules that do not depend on those
/// fields are enforced.
pub fn validate_audio_renditions_relaxed(
    decls: &[AudioRenditionDecl],
) -> Result<(), HlsOriginBuildError> {
    validate_audio_renditions_inner(decls, false)
}

fn validate_audio_renditions_inner(
    decls: &[AudioRenditionDecl],
    strict: bool,
) -> Result<(), HlsOriginBuildError> {
    use std::collections::{BTreeMap, BTreeSet};
    let mut groups: BTreeMap<&str, Vec<&AudioRenditionDecl>> = BTreeMap::new();
    for decl in decls {
        if decl.group_id.is_empty() {
            return Err(HlsOriginBuildError::EmptyAudioRenditionGroupId);
        }
        if strict && decl.name.is_empty() {
            return Err(HlsOriginBuildError::EmptyAudioRenditionName);
        }
        if strict && decl.language.is_empty() {
            return Err(HlsOriginBuildError::EmptyAudioRenditionLanguage);
        }
        if decl.uri.is_empty() {
            return Err(HlsOriginBuildError::EmptyAudioRenditionUri);
        }
        if decl.default && !decl.autoselect {
            return Err(HlsOriginBuildError::AudioRenditionDefaultNotAutoselect);
        }
        groups.entry(&decl.group_id).or_default().push(decl);
    }
    let mut signatures = BTreeSet::new();
    for members in groups.values() {
        let mut names = BTreeSet::new();
        if strict && !members.iter().all(|m| names.insert(m.name.as_str())) {
            return Err(HlsOriginBuildError::DuplicateAudioRenditionName);
        }
        if members.iter().filter(|m| m.default).count() != 1 {
            return Err(HlsOriginBuildError::AudioRenditionDefaultCount);
        }
        if strict {
            let mut signature: Vec<_> = members
                .iter()
                .map(|m| {
                    (
                        m.name.as_str(),
                        m.language.as_str(),
                        m.default,
                        m.autoselect,
                        m.characteristics.as_slice(),
                    )
                })
                .collect();
            signature.sort();
            signatures.insert(signature);
        }
    }
    if signatures.len() > 1 {
        return Err(HlsOriginBuildError::AudioRenditionGroupsDiffer);
    }
    Ok(())
}

/// A typed declaration of one audio rendition for a multivariant playlist
/// (RFC 8216bis §4.4.6.1, Apple HLS authoring spec items 9.5-9.8). Consumed
/// by [`HlsOriginConfig::with_audio_renditions`].
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct AudioRenditionDecl {
    /// `GROUP-ID` of the audio rendition group.
    pub group_id: String,
    /// `NAME` of the rendition. On a split-audio route it may be left empty
    /// and is then derived from the track (the language, plus ` (AD)` for an
    /// audio-description track), made unique within its group.
    pub name: String,
    /// `LANGUAGE` of the rendition; must be non-empty (`"und"` for
    /// undetermined) unless split-audio derivation is active, which then
    /// fills it from the track's PMT `ISO_639_language_descriptor`,
    /// canonicalised to a BCP 47 (RFC 5646) primary language subtag via
    /// [`bcp47_language`] (ISO 639-2/B and 639-2/T are mapped to ISO 639-1
    /// when one exists).
    pub language: String,
    /// `DEFAULT` attribute.
    pub default: bool,
    /// `AUTOSELECT` attribute.
    pub autoselect: bool,
    /// `CHANNELS` attribute (e.g. `"2"` or `"JOC 3/2.0.2"`). `None` on a
    /// split-audio route derives the codec config's channel count.
    pub channels: Option<String>,
    /// URI of the audio media playlist.
    pub uri: String,
    /// `CHARACTERISTICS` MCTs. Empty on a split-audio route derives
    /// `public.accessibility.describes-video` for an audio-description
    /// track; a non-empty value always wins.
    pub characteristics: Vec<String>,
}

/// `GROUP-ID` of the `EXT-X-MEDIA TYPE=SUBTITLES` group the master playlist
/// advertises for declared subtitle renditions.
pub const SUBTITLES_GROUP_ID: &str = "subs";

/// `CHARACTERISTICS` of a subtitles track for deaf or hard-of-hearing viewers
/// (Apple HLS Authoring Spec item 4.5).
const HEARING_IMPAIRED_CHARACTERISTICS: [&str; 2] = [
    "public.accessibility.transcribes-spoken-dialog",
    "public.accessibility.describes-music-and-sound",
];

/// `CODECS` token naming WebVTT subtitles (Apple HLS Authoring Spec item 5.10).
const WEBVTT_CODEC: &str = "wvtt";

/// A typed declaration of one WebVTT subtitle rendition for a multivariant
/// playlist (RFC 8216 §4.3.4.1, Apple HLS Authoring Spec items 4.5-4.7, 5.11).
/// Consumed by [`HlsOriginConfig::with_subtitle_renditions`]. All renditions share
/// the group [`SUBTITLES_GROUP_ID`].
///
/// `hearing_impaired` emits the item 4.5 `CHARACTERISTICS` and forces
/// `AUTOSELECT=YES` (item 4.6); `forced` emits `FORCED=YES` and forces
/// `AUTOSELECT=YES` (item 5.11).
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct SubtitleRenditionDecl {
    /// `NAME` of the rendition.
    pub name: String,
    /// `LANGUAGE` (BCP 47); required (Apple HLS Authoring Spec item 4.7).
    pub language: String,
    /// URI of the subtitle media playlist.
    pub uri: String,
    /// `DEFAULT` attribute.
    pub default: bool,
    /// `AUTOSELECT` attribute.
    pub autoselect: bool,
    /// `FORCED` attribute.
    pub forced: bool,
    /// Subtitles for deaf or hard-of-hearing viewers.
    pub hearing_impaired: bool,
}

impl SubtitleRenditionDecl {
    /// A plain subtitle rendition: `DEFAULT=NO`, `AUTOSELECT=YES`, not forced,
    /// not for the hard of hearing.
    pub fn new(
        name: impl Into<String>,
        language: impl Into<String>,
        uri: impl Into<String>,
    ) -> Self {
        SubtitleRenditionDecl {
            name: name.into(),
            language: language.into(),
            uri: uri.into(),
            default: false,
            autoselect: true,
            forced: false,
            hearing_impaired: false,
        }
    }

    fn effective_autoselect(&self) -> bool {
        self.autoselect || self.forced || self.hearing_impaired
    }
}

/// Validate subtitle rendition declarations (RFC 8216 §4.3.4.1.1; Apple HLS
/// Authoring Spec item 4.7).
pub fn validate_subtitle_renditions(
    decls: &[SubtitleRenditionDecl],
) -> Result<(), HlsOriginBuildError> {
    use std::collections::BTreeSet;
    let mut names = BTreeSet::new();
    let mut uris = BTreeSet::new();
    let mut defaults = 0usize;
    for decl in decls {
        if decl.name.is_empty() {
            return Err(HlsOriginBuildError::EmptySubtitleRenditionName);
        }
        if decl.language.is_empty() {
            return Err(HlsOriginBuildError::EmptySubtitleRenditionLanguage);
        }
        if decl.uri.is_empty() {
            return Err(HlsOriginBuildError::EmptySubtitleRenditionUri);
        }
        if decl.default && !decl.effective_autoselect() {
            return Err(HlsOriginBuildError::SubtitleRenditionDefaultNotAutoselect);
        }
        if !names.insert(decl.name.as_str()) {
            return Err(HlsOriginBuildError::DuplicateSubtitleRenditionName);
        }
        if !uris.insert(decl.uri.as_str()) {
            return Err(HlsOriginBuildError::DuplicateSubtitleRenditionUri);
        }
        defaults += usize::from(decl.default);
    }
    if defaults > 1 {
        return Err(HlsOriginBuildError::MultipleDefaultSubtitleRenditions);
    }
    Ok(())
}

/// `GROUP-ID` of the `EXT-X-MEDIA TYPE=CLOSED-CAPTIONS` group the master
/// playlist advertises for detected captions.
pub const CLOSED_CAPTIONS_GROUP_ID: &str = "cc";
/// Operator override of how one detected caption stream is advertised
/// (RFC 8216bis §4.4.6.1, Apple HLS authoring spec item 4.4). It never makes
/// a stream appear: a stream is advertised only once the video is seen to
/// carry it. Consumed by [`HlsOriginConfig::with_closed_caption_overrides`].
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct ClosedCaptionDecl {
    /// The `INSTREAM-ID` this override applies to: `"CC1"`..`"CC4"` or
    /// `"SERVICE1"`..`"SERVICE63"`.
    pub instream_id: String,
    /// `NAME`; empty keeps the default, the `INSTREAM-ID` itself.
    pub name: String,
    /// `LANGUAGE` (BCP 47); empty omits the attribute. The bitstream carries
    /// no language, and Apple's `mediastreamvalidator` flags the placeholder
    /// `"und"` as an unrecognised subtag, so none is invented; Apple's
    /// authoring rule 4.4 asks for one, which is what this field is for.
    pub language: String,
}

/// Validate closed-caption overrides: well-formed, unique `INSTREAM-ID`s.
pub fn validate_closed_caption_overrides(
    decls: &[ClosedCaptionDecl],
) -> Result<(), HlsOriginBuildError> {
    let mut seen: Vec<broadcast_hls::InstreamId> = Vec::new();
    for decl in decls {
        let id = broadcast_hls::InstreamId::parse_closed_captions(&decl.instream_id)
            .map_err(|_| HlsOriginBuildError::InvalidClosedCaptionInstreamId)?;
        if seen.contains(&id) {
            return Err(HlsOriginBuildError::DuplicateClosedCaptionInstreamId);
        }
        seen.push(id);
    }
    Ok(())
}

/// A sibling rendition's origin + the URI of its media playlist, used to
/// render `#EXT-X-RENDITION-REPORT` (RFC 8216bis §4.4.5.4) into this
/// origin's media playlist. Stored as a [`Weak`] reference so origins can
/// refer to each other without forming a reference cycle.
#[derive(Clone)]
pub struct RenditionSibling {
    /// Weak handle to the sibling origin.
    pub origin: Weak<HlsOrigin>,
    /// URI of the sibling's media playlist, relative to the same stream root
    /// as this origin's own playlist.
    pub playlist_uri: String,
}

/// Everything an [`HlsOrigin`] is built from: the [`Trunk`] it serves and the
/// required `EXT-X-TARGETDURATION` floor and advertised window, set by
/// [`HlsOriginConfig::for_profile`], plus the optional container/LL/rendition settings
/// set with `with_*` and consumed by [`HlsOrigin::new`] (issue #873, #2661 2.3).
///
/// The required values are constructor arguments (as `SmoothOriginConfig::new`
/// takes them), so "a required field was never set" is not representable and
/// there is no missing-field build error. The advertised window is never
/// shorter than three Target Durations, whatever `window_segments` says (RFC
/// 8216bis §6.2.2): where segments are shorter than the target it holds more.
///
/// ```
/// # use std::num::NonZeroUsize;
/// # use std::sync::Arc;
/// # use hls_runtime::server::{HlsOrigin, HlsOriginConfig};
/// # use transmux::Container;
/// # use media_plane::trunk::{Trunk, TrunkConfig};
/// # let nz = |n: usize| NonZeroUsize::new(n).unwrap();
/// # let trunk = Arc::new(Trunk::new(media_plane::trunk::TrunkConfig::new(media_plane::trunk::TrunkLimits::for_profile(broadcast_core::Profile::Server)
///     .with_timed_capacity(nz(16))
///     .with_sparse_capacity(nz(4))
///     .with_segment_capacity(nz(8))
///     .with_event_capacity(nz(4))
///     .with_part_capacity(nz(16))
///     .with_waiter_capacity(nz(1024))
///     .with_handover_log_capacity(nz(32))
///     .with_track_change_log_capacity(nz(1024))
///     .with_stall_ingest_max_wait(std::time::Duration::from_secs(30)))));
/// let classic_ts = HlsOrigin::new(
///     HlsOriginConfig::for_profile(broadcast_core::Profile::Headend, Arc::clone(&trunk), core::time::Duration::from_secs(6), nz(4), 7, isobmff::Limits::for_profile(broadcast_core::Profile::Server) .with_max_depth(16) .with_max_moov_bytes(1 << 20) .with_max_samples_per_track(1 << 20) .with_max_sample_bytes(1 << 20) .with_max_fragment_bytes(1 << 20) .with_max_metadata_item_bytes(1 << 20) .with_max_items(1 << 12) .with_max_properties(1 << 12) .with_max_references(1 << 12) .with_max_fragment_samples(1 << 20) .with_max_item_ranges(1 << 12) .with_max_zero_width_trun_samples(1 << 16) .with_max_remembered_indexes(16) .with_max_carried_box_bytes(0) .with_max_resync_scan_bytes(1 << 20) .with_max_mdat_ranges_per_fragment(1 << 10) .with_max_top_level_boxes(1 << 16)).with_max_cached_renders(16).with_init_history(8).with_max_frame_rate_millihertz(300_000)
///         .with_container(Container::MpegTs),
///     // `.with_low_latency(..)` omitted entirely -> classic HLS.
/// )
/// .expect("valid configuration");
/// # let _ = classic_ts;
/// ```
#[non_exhaustive]
pub struct HlsOriginConfig {
    trunk: Arc<Trunk>,
    target_duration: Duration,
    window_segments: NonZeroUsize,
    container: Container,
    part_target: Option<Duration>,
    media_sequence_offset: u64,
    discontinuity_sequence: u64,
    instance: u64,
    max_cached_renders: usize,
    isobmff_limits: isobmff::Limits,
    init_history: usize,
    max_frame_rate_millihertz: u32,
    ts_probe: transmux::TsDemuxLimits,
    arrival_clock: Option<Arc<dyn Fn() -> i64 + Send + Sync>>,
    arrival_anchor: ArrivalAnchor,
    declared_bandwidth_bps: Option<u64>,
    audio_renditions: Vec<AudioRenditionDecl>,
    audio_sibling_origins: Vec<Arc<HlsOrigin>>,
    subtitle_renditions: Vec<SubtitleRenditionDecl>,
    subtitle_sibling_origins: Vec<Arc<HlsOrigin>>,
    playlist_uri: Option<String>,
    rendition_siblings: Vec<RenditionSibling>,
    closed_captions_none: bool,
    closed_caption_overrides: Vec<ClosedCaptionDecl>,
    hold_cold_playlist: bool,
}

/// Embedded: a small render cache. Provisional until measured (#4834): an LL-HLS origin run would exercise it.
const ORIGIN_MAX_CACHED_RENDERS_EMBEDDED: usize = 2;
/// Device: one service's rendered variants.
const ORIGIN_MAX_CACHED_RENDERS_DEVICE: usize = 4;
/// Server: a few programs' rendered variants.
const ORIGIN_MAX_CACHED_RENDERS_SERVER: usize = 16;
/// Headend: the same cache; more renders do not help a whole multiplex.
const ORIGIN_MAX_CACHED_RENDERS_HEADEND: usize = 16;

/// Embedded: a short init history. Provisional until measured (#4834): an LL-HLS origin run would exercise it.
const ORIGIN_INIT_HISTORY_EMBEDDED: usize = 2;
/// Device: one service's init generations.
const ORIGIN_INIT_HISTORY_DEVICE: usize = 4;
/// Server: superseded init generations players still hold.
const ORIGIN_INIT_HISTORY_SERVER: usize = 8;
/// Headend: the same history players still hold.
const ORIGIN_INIT_HISTORY_HEADEND: usize = 8;

/// Embedded: 300 000 millihertz (300 Hz), a timing-sanity ceiling with no memory cost. No run-time cost: a timing or retry count.
const ORIGIN_MAX_FRAME_RATE_MILLIHERTZ_EMBEDDED: u32 = 300_000;
/// Device: the same ceiling; 100 and 120 Hz streams stay valid.
const ORIGIN_MAX_FRAME_RATE_MILLIHERTZ_DEVICE: u32 = 300_000;
/// Server: the same ceiling for a live origin.
const ORIGIN_MAX_FRAME_RATE_MILLIHERTZ_SERVER: u32 = 300_000;
/// Headend: the same ceiling in production.
const ORIGIN_MAX_FRAME_RATE_MILLIHERTZ_HEADEND: u32 = 300_000;

impl HlsOriginConfig {
    /// The [`broadcast_core::Profile`] preset for the origin's limits, with the
    /// caller's `trunk`, target duration, playlist window, instance token and
    /// ISO BMFF bounds. The limit numbers are documented constants of this
    /// module; `with_*` setters replace the other settings.
    #[must_use]
    pub fn for_profile(
        profile: broadcast_core::Profile,
        trunk: Arc<Trunk>,
        target_duration: Duration,
        window_segments: NonZeroUsize,
        instance: u64,
        isobmff_limits: isobmff::Limits,
    ) -> Self {
        Self::new(
            trunk,
            target_duration,
            window_segments,
            instance,
            profile.select(
                ORIGIN_MAX_CACHED_RENDERS_EMBEDDED,
                ORIGIN_MAX_CACHED_RENDERS_DEVICE,
                ORIGIN_MAX_CACHED_RENDERS_SERVER,
                ORIGIN_MAX_CACHED_RENDERS_HEADEND,
            ),
            isobmff_limits,
            profile.select(
                ORIGIN_INIT_HISTORY_EMBEDDED,
                ORIGIN_INIT_HISTORY_DEVICE,
                ORIGIN_INIT_HISTORY_SERVER,
                ORIGIN_INIT_HISTORY_HEADEND,
            ),
            profile.select(
                ORIGIN_MAX_FRAME_RATE_MILLIHERTZ_EMBEDDED,
                ORIGIN_MAX_FRAME_RATE_MILLIHERTZ_DEVICE,
                ORIGIN_MAX_FRAME_RATE_MILLIHERTZ_SERVER,
                ORIGIN_MAX_FRAME_RATE_MILLIHERTZ_HEADEND,
            ),
            transmux::TsDemuxLimits::for_profile(profile),
        )
    }

    /// Replace how many rendered playlists are cached per stamp (`0` caches none).
    #[must_use]
    pub fn with_max_cached_renders(mut self, max_cached_renders: usize) -> Self {
        self.max_cached_renders = max_cached_renders;
        self
    }

    /// Replace the ISO BMFF reader's bounds for the init segments the origin reads.
    #[must_use]
    pub fn with_isobmff_limits(mut self, isobmff_limits: isobmff::Limits) -> Self {
        self.isobmff_limits = isobmff_limits;
        self
    }

    /// Replace how many superseded init segments stay resolvable by their
    /// versioned name.
    #[must_use]
    pub fn with_init_history(mut self, init_history: usize) -> Self {
        self.init_history = init_history;
        self
    }

    /// Replace the largest per-segment frame rate, in millihertz, a
    /// measurement may report in `FRAME-RATE`.
    #[must_use]
    pub fn with_max_frame_rate_millihertz(mut self, max_frame_rate_millihertz: u32) -> Self {
        self.max_frame_rate_millihertz = max_frame_rate_millihertz;
        self
    }

    /// Replace the bounds of the TS demultiplexer that measures a classic-TS
    /// segment's frame rate. Its sizes are raised to the segment being
    /// measured; every other bound is taken from here.
    #[must_use]
    pub fn with_ts_probe(mut self, ts_probe: transmux::TsDemuxLimits) -> Self {
        self.ts_probe = ts_probe;
        self
    }

    /// A config over `trunk` with the required settings — the
    /// `EXT-X-TARGETDURATION` floor `target_duration_secs` (RFC 8216bis
    /// §4.4.3.1) and how many closed segments the playlist advertises
    /// `window_segments` (independent of
    /// [`media_plane::trunk::TrunkConfig::segment_capacity`], the `Trunk`'s own
    /// retention bound), the per-origin [`HlsOrigin::instance`] token
    /// `instance` and the bound `max_cached_renders` on distinct renders cached
    /// per stamp (`0` caches none), the ISO BMFF reader's `isobmff_limits` for the init segments it reads, how many superseded init segments `init_history` stay resolvable by their versioned name (segments and playlists that name an older generation are still cached by players and CDNs after a mid-stream codec change), the largest per-segment frame rate `max_frame_rate_millihertz` a measurement may report in `FRAME-RATE` (a reading above it is broken timing, not a frame rate, and is dropped) — and every optional setting at its default.
    /// Pass it to [`HlsOrigin::new`].
    ///
    /// `instance` must differ for every origin whose resource names a client
    /// may still hold (across restarts too): the engine reads no clock, so
    /// the caller derives it, or takes [`crate::process_unique_instance`] (feature
    /// `std`).
    #[must_use]
    pub(crate) fn new(
        trunk: Arc<Trunk>,
        target_duration: Duration,
        window_segments: NonZeroUsize,
        instance: u64,
        max_cached_renders: usize,
        isobmff_limits: isobmff::Limits,
        init_history: usize,
        max_frame_rate_millihertz: u32,
        ts_probe: transmux::TsDemuxLimits,
    ) -> Self {
        HlsOriginConfig {
            trunk,
            target_duration,
            window_segments,
            container: Container::default(),
            part_target: None,
            media_sequence_offset: 0,
            discontinuity_sequence: 0,
            instance,
            max_cached_renders,
            isobmff_limits,
            init_history,
            max_frame_rate_millihertz,
            ts_probe,
            arrival_clock: None,
            arrival_anchor: ArrivalAnchor::default(),
            declared_bandwidth_bps: None,
            audio_renditions: Vec::new(),
            audio_sibling_origins: Vec::new(),
            subtitle_renditions: Vec::new(),
            subtitle_sibling_origins: Vec::new(),
            playlist_uri: None,
            rendition_siblings: Vec::new(),
            closed_captions_none: false,
            closed_caption_overrides: Vec::new(),
            hold_cold_playlist: HOLD_COLD_PLAYLIST_DEFAULT,
        }
    }

    /// Whether a Media Playlist request without `_HLS_msn`/`_HLS_part` is held
    /// (answered [`EgressResponse::Await`], bounded by the caller's
    /// [`AwaitPolicy`]) until the playlist holds its first closed segment
    /// instead of being answered at once with a playlist that carries no
    /// `EXTINF`. Clients that ignore Partial Segments (ffmpeg, VLC) cannot open
    /// such a playlist and do not retry. Requests that carry `_HLS_msn` keep
    /// their blocking-reload semantics either way, and nothing changes once a
    /// segment exists. Default [`HOLD_COLD_PLAYLIST_DEFAULT`] (`true`); turn it
    /// off for a deployment that serves only Low-Latency clients, whose cold
    /// start then no longer waits one segment.
    pub fn with_hold_cold_playlist(mut self, hold_cold_playlist: bool) -> Self {
        self.hold_cold_playlist = hold_cold_playlist;
        self
    }

    /// `#EXT-X-TARGETDURATION`'s configured floor (RFC 8216bis §4.4.3.1) —
    /// required; this is an argument of [`HlsOriginConfig::for_profile`].
    /// The actually-rendered value is raised to the largest real segment
    /// duration seen, if that ever exceeds this (see `render_playlist`).
    ///
    /// Which container this origin serves segments/parts as. Defaults to
    /// [`Container::Fmp4`] if never called, matching every pre-#873 caller's
    /// behaviour. Orthogonal to [`Self::with_low_latency`] — all four
    /// `{Fmp4, MpegTs} x {classic, low-latency}` combinations are valid.
    pub fn with_container(mut self, container: Container) -> Self {
        self.container = container;
        self
    }

    /// Opt into LL-HLS: `part_target` becomes `#EXT-X-PART-INF`'s
    /// `PART-TARGET` (whole milliseconds are rendered). **Omit this call entirely for classic
    /// HLS** — no `#EXT-X-PART`/`#EXT-X-PART-INF`/`#EXT-X-SERVER-CONTROL`/
    /// `#EXT-X-PRELOAD-HINT` tags are then rendered, regardless of
    /// [`Self::with_container`]. This is what the old constructor's mandatory
    /// `part_target` positional could not express.
    pub fn with_low_latency(mut self, part_target: Duration) -> Self {
        self.part_target = Some(part_target);
        self
    }

    /// Add `offset` to every Media Sequence Number this origin shows: the
    /// playlist's `EXT-X-MEDIA-SEQUENCE`, the numbers in segment/part URIs and
    /// the `_HLS_msn` it answers to. Default `0`.
    ///
    /// A fresh [`Trunk`] restarts its segment numbers at `1`; the offset is
    /// the mechanism that keeps the Media Sequence Number a client sees
    /// increasing across a replacement origin (RFC 8216bis §6.2.2: it MUST NOT
    /// decrease). Pass `previous.next_media_sequence()` — not `- 1`: the number
    /// the previous origin's *open* segment was shown with is skipped too, as
    /// its parts were already served (see [`HlsOrigin::next_media_sequence`]).
    pub fn with_media_sequence_offset(mut self, offset: u64) -> Self {
        self.media_sequence_offset = offset;
        self
    }

    /// Start the playlist's `EXT-X-DISCONTINUITY-SEQUENCE` at `base` instead of
    /// `0`. An origin replacing another (a reconnect) passes
    /// `previous.discontinuity_sequence_after()` so the value clients see
    /// never decreases (RFC 8216bis section 6.2.2).
    pub fn with_discontinuity_sequence(mut self, base: u64) -> Self {
        self.discontinuity_sequence = base;
        self
    }

    /// Configure an **arrival** wall-clock source for `#EXT-X-PROGRAM-DATE-TIME`
    /// (Apple authoring 8.4 MUST — PDT present in live playlists). `clock`
    /// returns Unix epoch milliseconds; it is invoked **at most once** over the
    /// origin's lifetime (to stamp the first drained segment), never per
    /// request, so the caller supplies whatever wall clock it wants (e.g. a
    /// closure over the host clock or a test counter) without the
    /// sans-IO engine touching a clock itself. When omitted (the default) no
    /// arrival source is used and PDTs come only from an explicit trunk
    /// `time_anchor` (B1); when both are absent no PDT is emitted.
    ///
    /// The arrival source anchors PDTs to the trunk's own continuous segment
    /// timeline rather than to a (possibly jumping) source media clock, so a
    /// source-clock discontinuity never makes the date↔segment mapping
    /// ambiguous (server-requirements.md item 26).
    pub fn with_program_date_time_arrival(
        mut self,
        clock: Arc<dyn Fn() -> i64 + Send + Sync>,
    ) -> Self {
        self.arrival_clock = Some(clock);
        self
    }

    /// The origins of one programme's renditions date their segments from
    /// one anchor: give each of them a clone of the same [`ArrivalAnchor`].
    /// The same instant of the programme's timeline then has the same
    /// `EXT-X-PROGRAM-DATE-TIME` in every rendition, by which a client aligns
    /// them (RFC 8216 section 4.3.2.6). Without it an origin has an anchor of
    /// its own, taken when its own first segment arrives.
    #[must_use]
    pub fn with_arrival_anchor(mut self, anchor: ArrivalAnchor) -> Self {
        self.arrival_anchor = anchor;
        self
    }

    /// Operator-declared peak bitrate (bits/second) for this origin's
    /// variant stream, used as a floor for `BANDWIDTH` in the master
    /// playlist before any segment with a measurable duration has been
    /// published (and as a lower bound afterwards). Validated at
    /// [`HlsOrigin::new`] (`> 0` and `<= u32::MAX`).
    pub fn with_declared_bandwidth_bps(mut self, declared_bandwidth_bps: u64) -> Self {
        self.declared_bandwidth_bps = Some(declared_bandwidth_bps);
        self
    }

    /// Declare the audio renditions this origin's master playlist advertises
    /// (RFC 8216bis §4.4.6.1). Each entry becomes one `#EXT-X-MEDIA:TYPE=AUDIO`
    /// line, emitted before the variants; the video variant's `AUDIO` attribute
    /// is set to the entry's `group_id`. Empty by default (no audio
    /// rendition lines, byte-identical to the pre-existing output).
    pub fn with_audio_renditions(mut self, audio_renditions: Vec<AudioRenditionDecl>) -> Self {
        self.audio_renditions = audio_renditions;
        self
    }

    /// Sibling audio origins (issue #1428 slice 3) whose measured peak/average
    /// bandwidth and `CODECS` are folded into this (video) origin's
    /// multivariant playlist for split-audio routes. One per declared
    /// rendition, in the same order. Each group's `EXT-X-STREAM-INF` carries
    /// `BANDWIDTH` = video peak + the group's largest audio peak and
    /// `AVERAGE-BANDWIDTH` likewise over averages (Apple authoring items
    /// 9.13/9.14); `CODECS` is the video codec plus the group's distinct audio
    /// codecs. [`HlsOriginConfig::with_declared_bandwidth_bps`] floors the video
    /// part only, never the audio part. Empty (the default) keeps the slice 1
    /// behaviour: declared-only `CODECS`/`BANDWIDTH`.
    pub fn with_audio_sibling_origins(mut self, origins: Vec<Arc<HlsOrigin>>) -> Self {
        self.audio_sibling_origins = origins;
        self
    }

    /// Declare the WebVTT subtitle renditions this origin's master playlist
    /// advertises: one `#EXT-X-MEDIA:TYPE=SUBTITLES` per declaration in group
    /// [`SUBTITLES_GROUP_ID`], placed after the audio renditions, with every
    /// variant's `SUBTITLES` attribute set and `wvtt` added to its `CODECS`
    /// (Apple HLS Authoring Spec item 5.10) when `CODECS` is known. Empty by
    /// default: the master is byte-identical to the pre-existing output.
    pub fn with_subtitle_renditions(
        mut self,
        subtitle_renditions: Vec<SubtitleRenditionDecl>,
    ) -> Self {
        self.subtitle_renditions = subtitle_renditions;
        self
    }

    /// The [`Container::WebVtt`] origins serving the declared subtitle
    /// renditions, one per declaration in the same order. Checked at
    /// [`HlsOrigin::new`]: each must be a `WebVtt` origin whose
    /// `EXT-X-TARGETDURATION` equals this origin's (Apple HLS Authoring Spec
    /// item 5.6 — live subtitle playlists must match the other media).
    /// Subtitle bandwidth is not folded into `BANDWIDTH`.
    pub fn with_subtitle_sibling_origins(mut self, origins: Vec<Arc<HlsOrigin>>) -> Self {
        self.subtitle_sibling_origins = origins;
        self
    }

    /// URI of this origin's own media playlist, relative to the stream root
    /// (e.g. `"media.m3u8"` or `"audio/a0.m3u8"`). Used to compute the
    /// relative `URI` of [`RenditionSibling`] entries when rendering
    /// `#EXT-X-RENDITION-REPORT` (RFC 8216bis §4.4.5.4). Defaults to
    /// `"media.m3u8"` when unset.
    pub fn with_playlist_uri(mut self, playlist_uri: impl Into<String>) -> Self {
        self.playlist_uri = Some(playlist_uri.into());
        self
    }

    /// Sibling renditions whose live edge is reported by this origin's media
    /// playlist (RFC 8216bis §4.4.5.4). Each entry is a weak handle plus the
    /// sibling's playlist URI. Empty by default.
    pub fn with_rendition_siblings(mut self, siblings: Vec<RenditionSibling>) -> Self {
        self.rendition_siblings = siblings;
        self
    }

    /// When `true`, emit `CLOSED-CAPTIONS=NONE` on the video variant
    /// (RFC 8216bis §4.4.6.2). Default `false` leaves the attribute omitted,
    /// matching the pre-existing output.
    pub fn with_closed_captions_none(mut self, closed_captions_none: bool) -> Self {
        self.closed_captions_none = closed_captions_none;
        self
    }

    /// Override `NAME`/`LANGUAGE` of detected caption streams (see
    /// [`ClosedCaptionDecl`]). Empty by default.
    pub fn with_closed_caption_overrides(mut self, overrides: Vec<ClosedCaptionDecl>) -> Self {
        self.closed_caption_overrides = overrides;
        self
    }
}

/// What one cached render is keyed by within a [`RenderStamp`].
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
enum RenderKey {
    Media {
        track_id: TrackId,
        skip: Option<SkipDirective>,
    },
    IFrame {
        track_id: TrackId,
        media_playlist_name: String,
    },
}

/// The state a rendered playlist was produced from; see
/// [`HlsOrigin::render_stamp`].
#[derive(Debug, Clone, PartialEq, Eq)]
struct RenderStamp {
    own: (u64, u64, u64),
    siblings: Vec<(u64, u64, u64)>,
}

/// Why a playlist cannot be rendered (always resolved to `NotFound` by the
/// caller, never differentiated on message text).
#[derive(Debug, Clone, PartialEq, thiserror::Error)]
enum PlaylistRenderError {
    /// The requested variant is not an fMP4 container.
    #[error("not fmp4")]
    NotFmp4,
    /// The video track id is not set.
    #[error("no video track")]
    NoVideoTrack,
    /// The window carries no I-frame entry.
    #[error("no iframe entry")]
    NoIframeEntry,
    /// Rendering the playlist text failed.
    #[error(transparent)]
    Serialization(#[from] broadcast_hls::Error),
}

type RenderCell = Arc<OnceLock<core::result::Result<String, PlaylistRenderError>>>;

#[derive(Default)]
struct RenderCache {
    stamp: Option<RenderStamp>,
    entries: HashMap<RenderKey, RenderCell>,
}

/// The LL-HLS origin [`ServedEgress`]: renders playlists and resolves
/// blocking-reload/part-availability requests for one stream, backed by a
/// shared [`Trunk`]. See this module's own doc for exactly what comes
/// straight from the `Trunk` and what needs the small synced `Window`.
pub struct HlsOrigin {
    trunk: Arc<Trunk>,
    /// This origin's **one** [`SegmentCursor`] — see [`Trunk::subscribe_segments`]'s
    /// own docs (and this crate's `media_plane::egress` module doc) for why a
    /// `ServedEgress` must never take one per request/peer.
    cursor: Mutex<SegmentCursor>,
    /// `last closed segment + 1` (`0` = none) at the end of the last full
    /// drain; [`Self::drain`] returns at once while the `Trunk` still shows
    /// the same head. [`UNDRAINED`] before the first drain.
    drained_through: AtomicU64,
    /// Serialises whole drains, so a concurrent caller waits for the window to
    /// be populated instead of rendering from a half-drained one.
    drain_gate: Mutex<()>,
    /// Bumped by every setter that changes what a playlist renders; part of
    /// the [`RenderStamp`] a cached render is keyed by.
    epoch: AtomicU64,
    /// Rendered media and I-frame playlists, valid for one [`RenderStamp`].
    render_cache: Mutex<RenderCache>,
    /// Test probe: playlist renders actually performed (cache misses).
    #[cfg(test)]
    renders: std::sync::atomic::AtomicUsize,
    // Lock order (never the reverse): `drain_gate` -> `cursor` -> `window` -> `arrival_origin`
    // -> `init`; `codecs` is taken alone. No `Trunk` call is made while
    // `window` is held except inside `drain` (the cursor poll).
    isobmff_limits: isobmff::Limits,
    max_frame_rate_millihertz: u32,
    ts_probe: transmux::TsDemuxLimits,
    window: Mutex<Window>,
    /// The fMP4 init segment — see this module's doc for why this, alone, is
    /// not answerable by any `Trunk` ring.
    init: Mutex<InitStore>,
    /// The `CODECS` value (RFC 6381, comma-joined) for the master playlist,
    /// known once track specs have been supplied; `None` = unknown, so the
    /// attribute is omitted rather than invented.
    codecs: Mutex<Option<String>>,
    /// `CODECS` value for the I-frame variant: the video-only codec string
    /// (the first video track by track_id), or `None` when unknown.
    video_codecs: Mutex<Option<String>>,
    /// `VIDEO-RANGE` for the master playlist, derived from the first video
    /// track (in track-id order) whose display carries a colour description;
    /// `None` = unknown / SDR, so the attribute is omitted rather than
    /// invented (RFC 8216bis §4.4.6.2).
    video_range: Mutex<Option<VideoRange>>,
    /// `SUPPLEMENTAL-CODECS` for the master playlist variants: the Dolby
    /// Vision codec and brand of a compatible-base-layer track.
    supplemental_codecs: Mutex<Option<String>>,
    resolution: Mutex<Option<(u32, u32)>>,
    /// `FRAME-RATE` for the master playlist, derived as the maximum across
    /// all video tracks. Emitted only when an H.264 track's SPS carries VUI
    /// `timing_info`; HEVC and codecs without VUI timing omit it.
    frame_rate: Mutex<Option<FrameRate>>,
    /// The first video track (in track-id order) supplied via
    /// [`Self::set_track_specs`], used to locate the video traf when
    /// computing an I-frame playlist's byte ranges. `None` until track specs
    /// are known (or when there is no video track).
    video_track_id: Mutex<Option<TrackId>>,
    target_duration_secs: f64,
    container: Container,
    /// `Some(part_target)` enables LL-HLS; `None` renders classic HLS —
    /// no `#EXT-X-PART`/`#EXT-X-PART-INF`/`#EXT-X-SERVER-CONTROL`/
    /// `#EXT-X-PRELOAD-HINT` at all, orthogonal to [`Self::container`] (issue
    /// #873).
    part_target: Option<Duration>,
    /// Raises this origin's own `PART-TARGET` above `part_target` (zero = no
    /// override); see [`Self::set_part_target`].
    part_target_override_ns: AtomicU64,
    /// Added to every shown Media Sequence Number (see
    /// [`HlsOriginConfig::with_media_sequence_offset`]); validated at build so
    /// `offset + u32::MAX` fits a `u64`.
    media_sequence_offset: u64,
    /// See [`Self::instance`].
    instance: u64,
    max_cached_renders: usize,
    /// Optional arrival wall-clock source (see
    /// [`HlsOriginConfig::with_program_date_time_arrival`]). `None` => no arrival
    /// source.
    arrival_clock: Option<Arc<dyn Fn() -> i64 + Send + Sync>>,
    /// Set once, the first time a segment drains into the window of an
    /// origin that shares it while an arrival clock is configured; never
    /// reset. Lock order: `window` -> `arrival_origin` (arrival_origin is
    /// never taken before window).
    arrival_origin: ArrivalAnchor,
    /// Operator-declared peak bitrate (see
    /// [`HlsOriginConfig::with_declared_bandwidth_bps`]) — `None` means none.
    declared_bandwidth_bps: Option<u64>,
    /// Declared audio renditions (issue #1428 slice 1).
    audio_renditions: Vec<AudioRenditionDecl>,
    /// Sibling audio origins (issue #1428 slice 3).
    audio_sibling_origins: Vec<Arc<HlsOrigin>>,
    /// Declared WebVTT subtitle renditions.
    subtitle_renditions: Mutex<Vec<SubtitleRenditionDecl>>,
    /// URI of this origin's own media playlist.
    playlist_uri: String,
    /// Sibling renditions whose live edge this origin reports.
    rendition_siblings: Mutex<Vec<RenditionSibling>>,
    /// Stored track specs (issue #1428 slice 3), for audio metadata derivation.
    track_specs: Mutex<Vec<transmux::TrackSpec>>,
    /// Emit `CLOSED-CAPTIONS=NONE` (issue #1428 slice 1).
    closed_captions_none: bool,
    closed_caption_overrides: Vec<ClosedCaptionDecl>,
    /// See [`HlsOriginConfig::with_hold_cold_playlist`].
    hold_cold_playlist: bool,
    /// Caption streams the video has been seen to carry, in advertising
    /// order. Taken alone (never while `window` or `codecs` is held).
    detected_closed_captions: Mutex<Option<Vec<broadcast_hls::InstreamId>>>,
    /// BCP 47 `LANGUAGE` the stream itself declares per caption stream; a
    /// [`ClosedCaptionDecl`] language wins over it.
    declared_closed_caption_languages: Mutex<Vec<(broadcast_hls::InstreamId, String)>>,
    /// Frozen `EXT-X-TARGETDURATION` (seconds, pre-rounding) captured the
    /// first time a playlist is rendered with at least one segment in the
    /// window: RFC 8216 §4.3.3.1 forbids the tag changing once published,
    /// so later (possibly longer) segments never move it. `None` until then.
    frozen_target_duration_secs: Mutex<Option<f64>>,
    /// Number of segments whose (rounded) duration exceeded the frozen
    /// `EXT-X-TARGETDURATION` after first publication — a conformance
    /// degradation counter (RFC 8216 §4.3.3.1). Incremented once per such
    /// segment at drain time.
    target_duration_violations: AtomicU64,
}

impl HlsOrigin {
    /// Build the [`HlsOrigin`] from `config`, subscribing its one
    /// [`SegmentCursor`] immediately (so the window starts empty but never
    /// misses a segment published from this point on).
    ///
    /// # Errors
    /// [`HlsOriginBuildError`], never a silently-defaulted value, for a
    /// zero `target_duration`, a zero
    /// [`HlsOriginConfig::with_low_latency`] part target, an offset that cannot
    /// hold the `u32` sequence range, an out-of-range declared bandwidth, or an
    /// inconsistent rendition/sibling declaration.
    ///
    /// Part retention is not checked here: the part ring's capacity belongs to
    /// the [`Trunk`] and is not observable from it; the playlist only
    /// advertises the parts of a closed segment while all of them are still
    /// resident.
    pub fn new(config: HlsOriginConfig) -> Result<HlsOrigin, HlsOriginBuildError> {
        if config.target_duration.is_zero() {
            return Err(HlsOriginBuildError::InvalidTargetDuration);
        }
        let target_duration_secs = config.target_duration.as_secs_f64();
        let window_segments = config.window_segments;
        if config.part_target.is_some_and(|p| p.is_zero()) {
            return Err(HlsOriginBuildError::ZeroPartTarget);
        }
        if config
            .media_sequence_offset
            .checked_add(u64::from(u32::MAX))
            .is_none()
        {
            return Err(HlsOriginBuildError::MediaSequenceOffsetTooLarge);
        }
        if let Some(declared) = config.declared_bandwidth_bps
            && (declared == 0 || declared > u64::from(u32::MAX))
        {
            return Err(HlsOriginBuildError::InvalidDeclaredBandwidth);
        }
        if config.audio_sibling_origins.is_empty() {
            validate_audio_renditions(&config.audio_renditions)?;
        } else {
            validate_audio_renditions_relaxed(&config.audio_renditions)?;
        }
        validate_closed_caption_overrides(&config.closed_caption_overrides)?;
        validate_subtitle_renditions(&config.subtitle_renditions)?;
        if !config.subtitle_sibling_origins.is_empty() {
            if config.subtitle_sibling_origins.len() != config.subtitle_renditions.len() {
                return Err(HlsOriginBuildError::SubtitleSiblingCountMismatch);
            }
            let target = target_duration_secs.ceil();
            for sibling in &config.subtitle_sibling_origins {
                if sibling.container != Container::WebVtt {
                    return Err(HlsOriginBuildError::SubtitleSiblingNotWebVtt);
                }
                if sibling.target_duration_secs.ceil() != target {
                    return Err(HlsOriginBuildError::SubtitleSiblingTargetDurationMismatch);
                }
            }
        }
        let cursor = config.trunk.subscribe_segments();
        Ok(HlsOrigin {
            trunk: config.trunk,
            cursor: Mutex::new(cursor),
            drained_through: AtomicU64::new(UNDRAINED),
            drain_gate: Mutex::new(()),
            epoch: AtomicU64::new(0),
            render_cache: Mutex::new(RenderCache::default()),
            #[cfg(test)]
            renders: std::sync::atomic::AtomicUsize::new(0),
            window: Mutex::new({
                let mut window = Window::new(window_segments);
                window.discontinuity_sequence = config.discontinuity_sequence;
                window.continues_another =
                    config.media_sequence_offset > 0 || config.discontinuity_sequence > 0;
                window
            }),
            init: Mutex::new(InitStore::new(config.init_history)),
            codecs: Mutex::new(None),
            video_codecs: Mutex::new(None),
            video_range: Mutex::new(None),
            supplemental_codecs: Mutex::new(None),
            resolution: Mutex::new(None),
            frame_rate: Mutex::new(None),
            video_track_id: Mutex::new(None),
            target_duration_secs,
            container: config.container,
            part_target: config.part_target,
            part_target_override_ns: AtomicU64::new(0),
            media_sequence_offset: config.media_sequence_offset,
            instance: config.instance,
            isobmff_limits: config.isobmff_limits,
            max_frame_rate_millihertz: config.max_frame_rate_millihertz,
            ts_probe: config.ts_probe,
            max_cached_renders: config.max_cached_renders,
            arrival_clock: config.arrival_clock,
            arrival_origin: config.arrival_anchor,
            declared_bandwidth_bps: config.declared_bandwidth_bps,
            audio_renditions: config.audio_renditions,
            audio_sibling_origins: config.audio_sibling_origins,
            subtitle_renditions: Mutex::new(config.subtitle_renditions),
            playlist_uri: config
                .playlist_uri
                .unwrap_or_else(|| "media.m3u8".to_string()),
            rendition_siblings: Mutex::new(config.rendition_siblings),
            track_specs: Mutex::new(Vec::new()),
            closed_captions_none: config.closed_captions_none,
            closed_caption_overrides: config.closed_caption_overrides,
            hold_cold_playlist: config.hold_cold_playlist,
            detected_closed_captions: Mutex::new(None),
            declared_closed_caption_languages: Mutex::new(Vec::new()),
            frozen_target_duration_secs: Mutex::new(None),
            target_duration_violations: AtomicU64::new(0),
        })
    }

    /// Store the init segment bytes — see this module's doc for why an init
    /// segment is not something any `Trunk` ring holds.
    ///
    /// **Documented no-op under [`Container::MpegTs`]**: this origin's
    /// `MpegTs` grammar has no init resource and never emits `#EXT-X-MAP`
    /// by default (see [`Container`]'s own doc), so bytes stored here are
    /// never advertised or served in that mode. The method stays callable
    /// regardless of container so a caller sharing one code path across
    /// both (e.g. a segmenter that always calls `set_init` once available)
    /// does not need to branch on which container it configured.
    ///
    /// Under [`Container::Fmp4`] the init segment is also parsed for its
    /// tracks, from which the master playlist's `CODECS` is derived (see
    /// [`Self::master_playlist`]); bytes that do not parse (or a track whose
    /// codec string cannot be built) make `CODECS` unknown (omitted, and any
    /// value from an earlier init is dropped), never guessed at.
    pub fn set_init(&self, bytes: impl Into<Bytes>) {
        let next_seq = self
            .trunk
            .last_closed_segment()
            .unwrap_or(SegmentSeq::new(0))
            .saturating_next();
        self.set_init_from(bytes, next_seq);
    }

    /// [`Self::set_init`] for a caller that knows which segment the new init
    /// really starts at: segments the segmenter has closed but not yet
    /// published (a stalled `ArchiveOverrun::StallIngest` pin) are not in the
    /// trunk, so the trunk's own last-closed segment would put the init (and
    /// its discontinuity) too early.
    pub fn set_init_from(&self, bytes: impl Into<Bytes>, first_segment: SegmentSeq) {
        let bytes = bytes.into();
        if self.container == Container::Fmp4 {
            let derived = init_track_specs(bytes.as_ref(), self.isobmff_limits)
                .map(|specs| self.with_known_es_info(specs))
                .and_then(|specs| self.set_track_specs(&specs).ok());
            if derived.is_none() {
                // A new init that cannot be read must not leave the previous
                // init's codecs (or VIDEO-RANGE) advertised.
                *locked(&self.codecs) = None;
                *locked(&self.video_codecs) = None;
                *locked(&self.video_range) = None;
                *locked(&self.supplemental_codecs) = None;
                *locked(&self.resolution) = None;
                *locked(&self.frame_rate) = None;
                *locked(&self.video_track_id) = None;
                *locked(&self.track_specs) = Vec::new();
            }
        }
        locked(&self.init).set(bytes, first_segment);
        self.bump_epoch();
    }

    /// Tell the origin which tracks it serves, so the master playlist can
    /// carry `CODECS` (RFC 8216 §4.3.4.2: every `EXT-X-STREAM-INF` SHOULD) —
    /// derived from each track's codec config with the RFC 6381 builders
    /// `transmux` uses for DASH. Opaque data/subtitle tracks have no codec
    /// string and are left out. [`Self::set_init`] does this itself for
    /// fMP4; call this for a [`Container::MpegTs`] origin, whose segments
    /// carry no init segment to read the codecs from.
    ///
    /// # Errors
    /// The `transmux` error for a track whose codec string cannot be built
    /// (for example a malformed AAC `esds`); `CODECS` is then left as it was.
    pub fn set_track_specs(&self, specs: &[transmux::TrackSpec]) -> Result<(), transmux::Error> {
        let mut ordered: Vec<&transmux::TrackSpec> = specs.iter().collect();
        ordered.sort_by_key(|spec| spec.track_id);
        let stored_track_specs: Vec<transmux::TrackSpec> =
            ordered.iter().map(|s| (*s).clone()).collect();

        // Video-only codec string for the I-frame variant, VIDEO-RANGE and
        // SUPPLEMENTAL-CODECS all come from the first video track by track_id
        // (RFC 8216bis §4.4.6.3 / Apple 9.3). Dolby Vision on that track names
        // the range itself and wins over any colour description.
        let first_video = ordered.iter().copied().find(|s| s.config.is_video());
        *locked(&self.video_track_id) = first_video.map(|spec| spec.track_id);
        let dolby_vision = first_video.and_then(dolby_vision_hls);
        let video_codecs = match first_video.map(rfc6381_or_skip).transpose()? {
            Some(codec) => codec.map(|c| dolby_vision.as_ref().map_or(c, |dv| dv.codecs.clone())),
            None => None,
        };
        let supplemental_codecs = match (&dolby_vision, first_video) {
            (Some(dv), _) => dv.supplemental_codecs.clone(),
            (None, Some(spec)) => hdr10plus_supplemental_codecs(spec),
            (None, None) => None,
        };
        // VIDEO-RANGE is otherwise derived from the first track (in track-id
        // order) whose display carries a colour description (RFC 8216bis
        // §4.4.6.2). `None` when no such track exists OR its transfer code has
        // no defined mapping (attribute omitted). An alternative transfer
        // characteristics SEI message replaces the VUI value (ITU-T H.265
        // D.3.38 / H.264 D.2.32: decoders use the preferred value).
        let video_range = match &dolby_vision {
            Some(dv) => Some(dv.video_range),
            // The first track carrying a colour description decides, even
            // when its transfer code has no mapping: an unmapped code omits
            // the attribute rather than deferring to a later track.
            None => ordered
                .iter()
                .find_map(|spec| {
                    let vui = spec
                        .display
                        .as_ref()
                        .and_then(|d| d.video_signal.as_ref())
                        .and_then(|v| v.colour())
                        .map(|colour| colour.transfer());
                    match &spec.hdr {
                        Some(hdr) => hdr.effective_transfer(vui),
                        None => vui,
                    }
                })
                .and_then(|transfer| VideoRange::from_transfer_characteristics(transfer.code())),
        };
        let resolution = ordered.iter().find_map(|spec| {
            let (w, h) = match &spec.config {
                transmux::CodecConfig::Avc { width, height, .. }
                | transmux::CodecConfig::Hevc { width, height, .. } => (*width, *height),
                _ => return None,
            };
            Some(transmux::presentation_size(spec.display.as_ref(), w, h))
        });
        // FRAME-RATE is the maximum across all video tracks (RFC 8216bis
        // §4.4.6.2). Source is H.264 SPS VUI timing only; HEVC and other
        // codecs yield None and never contribute.
        let frame_rate = ordered
            .iter()
            .filter_map(|spec| transmux::nominal_frame_rate_millihertz(&spec.config))
            .max()
            .map(FrameRate::from_millihertz);

        let mut codecs: Vec<String> = Vec::new();
        for spec in &ordered {
            let Some(codec) = rfc6381_or_skip(spec)? else {
                continue;
            };
            let is_first_video = first_video.is_some_and(|v| v.track_id == spec.track_id);
            codecs.push(match (&dolby_vision, is_first_video) {
                (Some(dv), true) => dv.codecs.clone(),
                _ => codec,
            });
        }

        *locked(&self.codecs) = (!codecs.is_empty()).then(|| codecs.join(","));
        *locked(&self.video_codecs) = video_codecs;
        *locked(&self.video_range) = video_range;
        *locked(&self.supplemental_codecs) = supplemental_codecs;
        *locked(&self.resolution) = resolution;
        *locked(&self.frame_rate) = frame_rate;
        *locked(&self.track_specs) = stored_track_specs;
        self.bump_epoch();
        Ok(())
    }

    /// An init segment carries no PMT `ES_info` and no HDR10+ marker (the
    /// dynamic metadata lives in the samples); keep what an earlier
    /// [`Self::set_track_specs`] recorded for the same track so the language
    /// and role of a split audio rendition and the HDR10+ flag survive the init
    /// re-derivation.
    fn with_known_es_info(&self, mut specs: Vec<transmux::TrackSpec>) -> Vec<transmux::TrackSpec> {
        let known = locked(&self.track_specs);
        for spec in &mut specs {
            if let Some(prev) = known.iter().find(|k| k.track_id == spec.track_id) {
                spec.hdr10plus |= prev.hdr10plus;
            }
            if !spec.es_info_descriptors.is_empty() {
                continue;
            }
            if let Some(prev) = known.iter().find(|k| k.track_id == spec.track_id) {
                spec.source_pid = prev.source_pid;
                spec.es_info_descriptors = prev.es_info_descriptors.clone();
            }
        }
        specs
    }

    /// One `Window` lock, one consistent snapshot: peak bits/sec, total bytes
    /// and total duration (nanoseconds).
    fn window_snapshot(&self) -> (u64, u64, u128) {
        let w = locked(&self.window);
        (w.peak_bandwidth_bps, w.total_bytes, w.total_duration_nanos)
    }

    /// Record the caption streams the video is now known to carry. The next
    /// master playlist advertises exactly these, one
    /// `EXT-X-MEDIA TYPE=CLOSED-CAPTIONS` per stream in group
    /// [`CLOSED_CAPTIONS_GROUP_ID`], and every variant references the group.
    /// An empty list means the video was scanned and carries none: the master
    /// then states `CLOSED-CAPTIONS=NONE` on every variant (RFC 8216bis
    /// section 4.4.6.2). Until this is called the master claims nothing either
    /// way, unless [`HlsOriginConfig::with_closed_captions_none`] is set.
    pub fn set_detected_closed_captions(&self, detected: Vec<broadcast_hls::InstreamId>) {
        *locked(&self.detected_closed_captions) = Some(detected);
        self.bump_epoch();
    }

    /// Record the BCP 47 `LANGUAGE` the stream declares for each caption
    /// stream (the ATSC `caption_service_descriptor` in the PMT). A rendition
    /// takes it unless a [`ClosedCaptionDecl`] override names a language.
    pub fn set_declared_closed_caption_languages(
        &self,
        languages: Vec<(broadcast_hls::InstreamId, String)>,
    ) {
        *locked(&self.declared_closed_caption_languages) = languages;
        self.bump_epoch();
    }

    /// Replace the declared WebVTT subtitle renditions after construction, for
    /// a host that learns them only once the stream is seen (for example from
    /// a teletext descriptor). The next master playlist advertises exactly
    /// these in group [`SUBTITLES_GROUP_ID`]; an empty list removes the group.
    ///
    /// # Errors
    /// The same [`HlsOriginBuildError`] variants as
    /// [`HlsOriginConfig::with_subtitle_renditions`] at `build()`; the previous
    /// declarations are kept on error.
    pub fn set_subtitle_renditions(
        &self,
        decls: Vec<SubtitleRenditionDecl>,
    ) -> Result<(), HlsOriginBuildError> {
        validate_subtitle_renditions(&decls)?;
        *locked(&self.subtitle_renditions) = decls;
        self.bump_epoch();
        Ok(())
    }

    /// The master playlist for this origin, pointing at `media_playlist_name`:
    /// one `#EXT-X-STREAM-INF` whose `BANDWIDTH` is the highest segment
    /// bitrate this origin has published (RFC 8216 §4.3.4.2: an upper bound
    /// of the peak segment bitrate, measured as segment bytes over its
    /// duration, rounded up) or the operator-declared bandwidth, whichever is
    /// larger. Returns [`HlsMasterError::BandwidthUnknown`] until a segment
    /// with a measurable duration has closed and no declared bandwidth was
    /// configured.
    ///
    /// # Errors
    /// [`HlsMasterError::BandwidthUnknown`] when no measurable segment has
    /// been published and no declared bandwidth was configured;
    /// [`HlsMasterError::BandwidthOverflow`] when the measured `BANDWIDTH`
    /// does not fit the `u32` of a master playlist variant;
    /// [`HlsMasterError::Render`] when the playlist cannot be rendered.
    pub fn master_playlist(&self, media_playlist_name: &str) -> Result<String, HlsMasterError> {
        self.master_playlist_inner(media_playlist_name, None)
    }

    /// Like [`Self::master_playlist`], but additionally advertises an
    /// `#EXT-X-I-FRAME-STREAM-INF` variant pointing at
    /// `iframe_playlist_name` when an I-frame playlist is currently
    /// available for this origin (fMP4, a video track, and at least one
    /// usable entry with no mid-stream gap). The plain variant is unchanged.
    ///
    /// # Errors
    /// As for [`Self::master_playlist`].
    pub fn master_playlist_with_iframes(
        &self,
        media_playlist_name: &str,
        iframe_playlist_name: &str,
    ) -> Result<String, HlsMasterError> {
        self.master_playlist_inner(media_playlist_name, Some(iframe_playlist_name))
    }

    fn master_playlist_inner(
        &self,
        media_playlist_name: &str,
        iframe_playlist_name: Option<&str>,
    ) -> Result<String, HlsMasterError> {
        self.drain();
        let (video_peak, video_bytes, video_duration) = self.master_window_snapshot();
        let declared = self.declared_bandwidth_bps.unwrap_or(0);
        let video_part_peak = video_peak.max(declared);
        if video_part_peak == 0 {
            return Err(HlsMasterError::BandwidthUnknown);
        }
        let video_avg = average_bandwidth_bps(video_bytes, video_duration);
        let primary_codecs = locked(&self.codecs).clone();
        let mut extra_attrs = self.master_hdr_extra_attrs();
        if let Some(supplemental) = locked(&self.supplemental_codecs).clone() {
            extra_attrs.push((
                String::from(SUPPLEMENTAL_CODECS_ATTR),
                broadcast_hls::AttrValue::for_attr(SUPPLEMENTAL_CODECS_ATTR, supplemental)
                    .map_err(HlsMasterError::Render)?,
            ));
        }

        for decl in &self.audio_renditions {
            if decl.uri == media_playlist_name {
                return Err(HlsMasterError::AudioRenditionUriEqualsMediaPlaylist);
            }
        }

        let (media, closed_captions) = self.master_media();
        let subtitles_group =
            (!locked(&self.subtitle_renditions).is_empty()).then(|| SUBTITLES_GROUP_ID.to_string());
        let audio_groups = self.audio_groups();

        let variants = self.master_variants(
            media_playlist_name,
            &audio_groups,
            MasterBandwidth {
                video_part_peak,
                video_avg,
            },
            &MasterExtra {
                primary_codecs,
                subtitles_group,
                closed_captions,
                extra_attrs,
            },
        )?;

        // I-frame variant, only when the I-frame playlist is available.
        let iframe_variants: Vec<broadcast_hls::IFrameVariant> = self
            .iframe_master_variant(iframe_playlist_name)?
            .into_iter()
            .collect();

        let master = MasterPlaylist {
            media,
            variants,
            iframe_variants,
            ..Default::default()
        };
        master.to_m3u8().map_err(HlsMasterError::Render)
    }

    fn master_media(&self) -> (Vec<MediaRendition>, Option<ClosedCaptionsRef>) {
        let audio: Vec<MediaRendition> = self
            .audio_renditions
            .iter()
            .enumerate()
            .map(|(i, decl)| self.audio_media_rendition(i, decl))
            .collect();
        let mut media = dedupe_rendition_names(audio);
        media.extend(self.subtitle_media_renditions());
        let detected_captions = locked(&self.detected_closed_captions).clone();
        let scanned_without_captions = detected_captions.as_ref().is_some_and(Vec::is_empty);
        let caption_media =
            self.closed_caption_renditions(detected_captions.as_deref().unwrap_or_default());
        let captions_advertised = !caption_media.is_empty();
        media.extend(caption_media);
        let closed_captions = if captions_advertised {
            Some(ClosedCaptionsRef::Group(
                CLOSED_CAPTIONS_GROUP_ID.to_string(),
            ))
        } else if self.closed_captions_none || scanned_without_captions {
            Some(ClosedCaptionsRef::None)
        } else {
            None
        };
        (media, closed_captions)
    }

    fn master_window_snapshot(&self) -> (u64, u64, u128) {
        let window = locked(&self.window);
        (
            window.peak_bandwidth_bps,
            window.total_bytes,
            window.total_duration_nanos,
        )
    }

    fn master_variants(
        &self,
        media_playlist_name: &str,
        audio_groups: &[String],
        bandwidth: MasterBandwidth,
        extra: &MasterExtra,
    ) -> Result<Vec<Variant>, HlsMasterError> {
        let groups: Vec<Option<String>> = if audio_groups.is_empty() {
            vec![None]
        } else {
            audio_groups.iter().cloned().map(Some).collect()
        };
        let has_siblings = !self.audio_sibling_origins.is_empty();
        let mut variants: Vec<Variant> = Vec::with_capacity(groups.len());
        for audio in groups {
            let (audio_peak_max, audio_avg_max, audio_codecs) = match &audio {
                Some(group) => self.audio_group_totals(group),
                None => (0, 0, Vec::new()),
            };
            let group_peak = bandwidth.video_part_peak.saturating_add(audio_peak_max);
            let bandwidth_bpm =
                u32::try_from(group_peak).map_err(|_| HlsMasterError::BandwidthOverflow {
                    bandwidth: group_peak,
                })?;
            let average_bandwidth = match &audio {
                Some(_) => {
                    let candidate =
                        bandwidth.video_avg.unwrap_or(0) as u64 + u64::from(audio_avg_max);
                    if candidate == 0 {
                        None
                    } else {
                        Some(
                            u32::try_from(candidate.min(u64::from(bandwidth_bpm)))
                                .unwrap_or(bandwidth_bpm),
                        )
                    }
                }
                None => bandwidth.video_avg.map(|a| a.min(bandwidth_bpm)),
            };
            let group_codecs = if has_siblings && audio.is_some() {
                let mut all: Vec<String> = extra.primary_codecs.iter().cloned().collect();
                all.extend(audio_codecs);
                if all.is_empty() {
                    None
                } else {
                    Some(all.join(","))
                }
            } else {
                extra.primary_codecs.clone()
            };
            let codecs = match (&extra.subtitles_group, group_codecs) {
                (Some(_), Some(c)) => Some(format!("{c},{WEBVTT_CODEC}")),
                (_, c) => c,
            };
            variants.push(Variant {
                bandwidth: bandwidth_bpm,
                average_bandwidth,
                codecs,
                uri: media_playlist_name.to_string(),
                audio,
                video: None,
                subtitles: extra.subtitles_group.clone(),
                closed_captions: extra.closed_captions.clone(),
                extra_attrs: extra.extra_attrs.to_vec(),
                resolution: *locked(&self.resolution),
                frame_rate: self.effective_frame_rate(),
            });
        }
        Ok(variants)
    }

    fn master_hdr_extra_attrs(&self) -> Vec<(String, broadcast_hls::AttrValue)> {
        match *locked(&self.video_range) {
            Some(range) if matches!(range, VideoRange::Hlg | VideoRange::Pq) => vec![range.attr()],
            _ => Vec::new(),
        }
    }

    fn audio_media_rendition(&self, index: usize, decl: &AudioRenditionDecl) -> MediaRendition {
        let sibling = self.audio_sibling_origins.get(index);
        let audio_spec = sibling.and_then(|s| {
            locked(&s.track_specs)
                .iter()
                .find(|t| !t.config.is_video())
                .cloned()
        });
        let meta = audio_spec.as_ref().map(|t| t.audio_metadata());
        let role = meta
            .as_ref()
            .map(|m| m.role)
            .unwrap_or(transmux::AudioRole::Unknown);
        let derived_iso = meta
            .as_ref()
            .and_then(|m| m.languages.first().map(|l| l.language.clone()))
            .unwrap_or_else(|| "und".to_string());
        // LANGUAGE must be a BCP 47 tag: canonicalise the ISO 639-2
        // code from the PMT. NAME keeps the source code as before.
        let derived_lang = bcp47_language(&derived_iso).unwrap_or_else(|| "und".to_string());
        let language = if decl.language.is_empty() {
            derived_lang.clone()
        } else {
            decl.language.clone()
        };
        let name_source = if decl.language.is_empty() {
            derived_iso.clone()
        } else {
            decl.language.clone()
        };
        let name = if decl.name.is_empty() {
            if role == transmux::AudioRole::AudioDescription {
                format!("{} (AD)", name_source)
            } else {
                name_source.clone()
            }
        } else {
            decl.name.clone()
        };
        let characteristics = if decl.characteristics.is_empty() {
            if role == transmux::AudioRole::AudioDescription {
                vec!["public.accessibility.describes-video".to_string()]
            } else {
                Vec::new()
            }
        } else {
            decl.characteristics.clone()
        };
        let channels = decl.channels.clone().or_else(|| {
            audio_spec
                .as_ref()
                .and_then(|t| channel_count_string(&t.config))
        });
        let mut m = MediaRendition::default();
        m.media_type = MediaType::Audio;
        m.uri = Some(decl.uri.clone());
        m.group_id = decl.group_id.clone();
        m.language = Some(language);
        m.name = name;
        m.default = decl.default;
        m.autoselect = decl.autoselect;
        m.channels = channels;
        m.characteristics = characteristics;
        m
    }

    fn audio_groups(&self) -> Vec<String> {
        let mut g: Vec<String> = Vec::new();
        for decl in &self.audio_renditions {
            if !g.contains(&decl.group_id) {
                g.push(decl.group_id.clone());
            }
        }
        g
    }

    fn audio_group_totals(&self, group: &str) -> (u64, u32, Vec<String>) {
        // Audio peak/average max over this group's sibling origins.
        let mut audio_peak_max = 0u64;
        let mut audio_avg_max = 0u32;
        let mut audio_codecs: Vec<String> = Vec::new();
        for (i, decl) in self.audio_renditions.iter().enumerate() {
            if decl.group_id != group {
                continue;
            }
            if let Some(sib) = self.audio_sibling_origins.get(i) {
                sib.drain();
                let (peak, tb, td) = sib.window_snapshot();
                audio_peak_max = audio_peak_max.max(peak);
                if let Some(avg) = average_bandwidth_bps(tb, td) {
                    audio_avg_max = audio_avg_max.max(avg);
                }
                if let Some(codec) = locked(&sib.codecs).clone()
                    && !audio_codecs.contains(&codec)
                {
                    audio_codecs.push(codec);
                }
            }
        }
        (audio_peak_max, audio_avg_max, audio_codecs)
    }

    fn iframe_master_variant(
        &self,
        iframe_playlist_name: Option<&str>,
    ) -> Result<Option<broadcast_hls::IFrameVariant>, HlsMasterError> {
        if let Some(iframe_name) = iframe_playlist_name
            && self.iframe_playlist_available()
        {
            let (iframe_measured, iframe_total_bytes, iframe_total_duration_nanos) = {
                let window = locked(&self.window);
                (
                    window.iframe_peak_bandwidth_bps,
                    window.iframe_total_bytes,
                    window.iframe_total_duration_nanos,
                )
            };
            if iframe_measured != 0 {
                let iframe_bandwidth = u32::try_from(iframe_measured).map_err(|_| {
                    HlsMasterError::BandwidthOverflow {
                        bandwidth: iframe_measured,
                    }
                })?;
                let iframe_average =
                    average_bandwidth_bps(iframe_total_bytes, iframe_total_duration_nanos)
                        .map(|avg| avg.min(iframe_bandwidth));
                return Ok(Some(broadcast_hls::IFrameVariant {
                    bandwidth: iframe_bandwidth,
                    average_bandwidth: iframe_average,
                    codecs: locked(&self.video_codecs).clone(),
                    resolution: *locked(&self.resolution),
                    uri: iframe_name.to_string(),
                    extra_attrs: self.master_hdr_extra_attrs(),
                }));
            }
        }
        Ok(None)
    }

    fn subtitle_media_renditions(&self) -> Vec<MediaRendition> {
        locked(&self.subtitle_renditions)
            .iter()
            .map(|decl| {
                let mut m = MediaRendition::default();
                m.media_type = MediaType::Subtitles;
                m.uri = Some(decl.uri.clone());
                m.group_id = SUBTITLES_GROUP_ID.to_string();
                m.language = Some(decl.language.clone());
                m.name = decl.name.clone();
                m.default = decl.default;
                m.autoselect = decl.effective_autoselect();
                m.forced = decl.forced;
                if decl.hearing_impaired {
                    m.characteristics = HEARING_IMPAIRED_CHARACTERISTICS
                        .iter()
                        .map(|c| (*c).to_string())
                        .collect();
                }
                m
            })
            .collect()
    }

    fn closed_caption_renditions(
        &self,
        detected: &[broadcast_hls::InstreamId],
    ) -> Vec<MediaRendition> {
        let stream_languages = locked(&self.declared_closed_caption_languages).clone();
        let renditions = detected
            .iter()
            .map(|id| {
                let rendered = id.render();
                let declared = self.closed_caption_overrides.iter().find(|d| {
                    broadcast_hls::InstreamId::parse_closed_captions(&d.instream_id).as_ref()
                        == Ok(id)
                });
                let pick = |value: Option<&String>, default: &str| match value {
                    Some(v) if !v.is_empty() => v.clone(),
                    _ => default.to_string(),
                };
                let mut m = MediaRendition::default();
                m.media_type = MediaType::ClosedCaptions;
                m.group_id = CLOSED_CAPTIONS_GROUP_ID.to_string();
                m.name = pick(declared.map(|d| &d.name), &rendered);
                m.language = declared
                    .map(|d| d.language.clone())
                    .filter(|l| !l.is_empty())
                    .or_else(|| {
                        stream_languages
                            .iter()
                            .find(|(declared_id, _)| declared_id == id)
                            .map(|(_, language)| language.clone())
                    });
                m.autoselect = false;
                m.instream_id = Some(id.clone());
                m
            })
            .collect();
        dedupe_rendition_names(renditions)
    }

    fn iframe_playlist_available(&self) -> bool {
        if self.container != Container::Fmp4 {
            return false;
        }
        if locked(&self.video_track_id).is_none() {
            return false;
        }
        let window = self.window_view();
        self.iframe_entries(&window).is_some()
    }

    /// Shared D3' rule: collect I-frame entries, allowing leading `None`s but
    /// rejecting a `None` after the first entry, unless that segment starts
    /// without any picture: it is an entry without an I-frame (`EXT-X-GAP`,
    /// RFC 8216bis section 4.4.4.7). Returns `None` when there is no usable
    /// entry.
    fn iframe_entries(&self, window: &WindowView) -> Option<Vec<(WindowSegment, Option<u64>)>> {
        let mut entries: Vec<(WindowSegment, Option<u64>)> = Vec::new();
        for s in window.segments.iter() {
            match s.iframe_len {
                Some(len) => entries.push((s.clone(), Some(len))),
                None if entries.is_empty() => {}
                None if s.pictureless => entries.push((s.clone(), None)),
                None => return None,
            }
        }
        if entries.is_empty() {
            None
        } else {
            Some(entries)
        }
    }

    /// This origin's instance token: a number that differs for every origin
    /// built, in this process and across restarts (the caller supplies it to
    /// [`HlsOriginConfig::for_profile`]), and is part of **every resource name
    /// served `immutable`** — `init-{track}-{instance}-{generation}.mp4`,
    /// `seg-{track}-{instance}-{msn}.{ext}`,
    /// `part-{track}-{instance}-{msn}.{idx}.{ext}`. A name therefore maps to
    /// one origin's bytes for ever: a reconnect (new `Trunk`, numbers
    /// restarting, possibly a different SPS/ASC), a process restart with no
    /// DVR, a replacement origin reusing the open segment's number — none can
    /// put new bytes under a name a cache may already hold. Playlists name
    /// these URIs, so players are unaffected. A request carrying another
    /// instance's token is `NotFound`. The unnamed legacy forms
    /// (`seg-{track}-{msn}`, `part-{track}-{msn}.{idx}`, used by DASH/Smooth
    /// templates that cannot carry the token) still resolve but are
    /// [`CachePolicy::NoCache`]; the bare `init-{track}.mp4` is the current
    /// init, also [`CachePolicy::NoCache`].
    pub fn instance(&self) -> u64 {
        self.instance
    }

    /// The wire name of this origin's I-frame playlist for `track_id`.
    pub fn iframe_playlist_name(&self, track_id: TrackId) -> String {
        format!("iframe-{}.m3u8", track_id)
    }

    /// The wire name of init generation `generation` for `track_id`.
    pub fn init_name(&self, track_id: TrackId, generation: Generation) -> String {
        InitFile::versioned_name(track_id, self.instance, generation)
    }

    fn segment_name(&self, track_id: TrackId, seq: SegmentSeq, ext: &str) -> String {
        self.prefixed_segment_name(SEGMENT_PREFIX, track_id, seq, ext)
    }

    fn prefixed_segment_name(
        &self,
        prefix: &str,
        track_id: TrackId,
        seq: SegmentSeq,
        ext: &str,
    ) -> String {
        SegmentFile::name(
            prefix,
            track_id,
            self.instance,
            self.public_msn(seq).value(),
            ext,
        )
    }

    /// The wire name of the I-frame (trick-play) resource for `track_id`'s
    /// segment `seq` (issue #1422): `iframe-seg-{track}-{instance}-{seq}.{ext}`,
    /// the same grammar as `segment_name` but under the
    /// [`IFRAME_SEGMENT_PREFIX`] prefix, so the bytes it resolves to are
    /// always the stored segment bytes and never the `emsg`-spliced ones.
    pub fn iframe_segment_name(&self, track_id: TrackId, seq: SegmentSeq, ext: &str) -> String {
        self.prefixed_segment_name(IFRAME_SEGMENT_PREFIX, track_id, seq, ext)
    }

    fn part_name(&self, track_id: TrackId, seq: SegmentSeq, idx: PartIndex, ext: &str) -> String {
        PartFile::name(
            track_id,
            self.instance,
            self.public_msn(seq).value(),
            idx,
            ext,
        )
    }

    /// Playlist-relative reference to a resource served at the stream root:
    /// a playlist in a subdirectory (`audio/a0.m3u8`) must climb back to it
    /// (RFC 8216bis §4.1, URIs resolve against the playlist's URI).
    fn root_relative(&self, name: String) -> String {
        let depth = self.playlist_uri.rfind('/').map_or(0, |i| {
            self.playlist_uri[..i]
                .split('/')
                .filter(|s| !s.is_empty())
                .count()
        });
        format!("{}{name}", "../".repeat(depth))
    }

    fn init_uri(&self, track_id: TrackId, generation: Generation) -> String {
        self.root_relative(self.init_name(track_id, generation))
    }

    fn segment_uri(&self, track_id: TrackId, seq: SegmentSeq, ext: &str) -> String {
        self.root_relative(self.segment_name(track_id, seq, ext))
    }

    fn iframe_segment_uri(&self, track_id: TrackId, seq: SegmentSeq, ext: &str) -> String {
        self.root_relative(self.iframe_segment_name(track_id, seq, ext))
    }

    fn part_uri(&self, track_id: TrackId, seq: SegmentSeq, idx: PartIndex, ext: &str) -> String {
        self.root_relative(self.part_name(track_id, seq, idx, ext))
    }

    /// The offset added to every Media Sequence Number this origin shows (see
    /// [`HlsOriginConfig::with_media_sequence_offset`]): the number in a segment's
    /// URI/playlist is this plus its origin sequence number
    /// ([`ClosedSegment::sequence_number`]).
    pub fn media_sequence_offset(&self) -> u64 {
        self.media_sequence_offset
    }

    /// The Media Sequence Number the next closed segment will be shown with
    /// (last closed segment + 1, plus the configured offset).
    ///
    /// A fresh [`Trunk`] numbers its segments from `1` again, so an origin
    /// replacing this one over a new `Trunk` (a reconnect) must pass
    /// `next_media_sequence()` to
    /// [`HlsOriginConfig::with_media_sequence_offset`]: the new origin's first
    /// segment (sequence number one) is then shown one above this value — the
    /// number this origin's *open* segment was shown with is skipped, since
    /// its parts were already served — and the Media Sequence Number clients
    /// see keeps increasing (RFC 8216bis §6.2.2).
    pub fn next_media_sequence(&self) -> broadcast_hls::MediaSequence {
        self.public_msn(
            self.trunk
                .last_closed_segment()
                .unwrap_or(SegmentSeq::new(0))
                .saturating_next(),
        )
    }

    /// The Discontinuity Sequence Number of the newest segment in the window:
    /// the value to pass to [`HlsOriginConfig::with_discontinuity_sequence`] for
    /// an origin that replaces this one.
    pub fn discontinuity_sequence_after(&self) -> u64 {
        self.drain();
        let window = locked(&self.window);
        let tagged = window.segments.iter().filter(|s| s.discontinuous).count();
        window
            .discontinuity_sequence
            .saturating_add(u64::try_from(tagged).unwrap_or(u64::MAX))
    }

    /// HTTP Priority signalling for `request` (RFC 8216bis §6.2.6): the
    /// urgency the adapter should attach to the response. Playlists get
    /// urgency 1, parts and segments urgency 2.
    pub fn http_priority(&self, request: &HlsRequest) -> HttpPriority {
        match request {
            HlsRequest::Playlist { .. } | HlsRequest::IFramePlaylist { .. } => {
                HttpPriority::PLAYLIST
            }
            HlsRequest::Resource { .. } => HttpPriority::SEGMENT,
        }
    }

    /// The whole segment an in-progress-segment request names: a `seg-…`
    /// filename that is not (yet) a closed segment of this origin, which a
    /// caller may serve ahead of its close by streaming the
    /// [`InProgressSegment::part_name`] parts of its own segment in order. Playlists only ever name a segment that
    /// exists, so an adapter calls this after its own
    /// [`resolve`](ServedEgress::resolve) answered `NotFound` with that name.
    /// `None` for any other resource, or for a segment another instance
    /// named.
    pub fn stream_in_progress_segment(&self, request: &HlsRequest) -> Option<InProgressSegment> {
        let HlsRequest::Resource { name } = request else {
            return None;
        };
        let ResourceFile::Segment(segment) = ResourceFile::parse(name, self.container)? else {
            return None;
        };
        if segment.instance.is_some_and(|e| e != self.instance) {
            return None;
        }
        let number = broadcast_hls::MediaSequence::new(segment.number);
        self.internal_sequence(number)?;
        Some(InProgressSegment {
            name: name.clone(),
            track: segment.track,
            number,
        })
    }

    /// The Media Sequence Number shown for origin sequence number `seq`.
    fn public_msn(&self, seq: SegmentSeq) -> broadcast_hls::MediaSequence {
        // `media_sequence_offset + u32::MAX` fits a `u64` (checked in `build`).
        broadcast_hls::MediaSequence::new(
            self.media_sequence_offset
                .saturating_add(u64::from(seq.value())),
        )
    }

    /// The origin sequence number a shown Media Sequence Number refers to, or
    /// `None` when it lies outside the `u32` range this origin numbers in.
    ///
    /// The one place a public number becomes a Trunk sequence: a caller that
    /// holds a [`broadcast_hls::MediaSequence`] (a playlist or `seg-` name's
    /// number) converts it here before comparing it with any Trunk progress.
    pub fn internal_sequence(&self, public: broadcast_hls::MediaSequence) -> Option<SegmentSeq> {
        u32::try_from(public.value().checked_sub(self.media_sequence_offset)?)
            .ok()
            .map(SegmentSeq::new)
    }

    /// How many parts past the live edge a request may name (RFC 8216bis
    /// §6.2.5.2's Advance Part Limit): three over the part target in seconds
    /// when that is under one second, else three. Zero when this origin is
    /// not low-latency.
    fn advance_part_limit(&self) -> u64 {
        let Some(part_target) = self.effective_part_target() else {
            return 0;
        };
        if part_target.is_zero() {
            return 0;
        }
        let ms = part_target.as_millis() as u64;
        if ms < MILLIS_PER_SEC {
            (ADVANCE_PART_LIMIT_NUMERATOR * MILLIS_PER_SEC).div_ceil(ms.max(1))
        } else {
            ADVANCE_PART_LIMIT_NUMERATOR
        }
    }

    /// Number of segments whose (rounded) duration exceeded the frozen
    /// `EXT-X-TARGETDURATION` after first publication — a conformance
    /// degradation count (RFC 8216 §4.3.3.1).
    pub fn target_duration_violations(&self) -> u64 {
        self.target_duration_violations.load(Ordering::Relaxed)
    }

    /// The `EXT-X-TARGETDURATION` this origin's Media Playlists carry (or will
    /// carry): the frozen value once published, otherwise the largest of its
    /// own, its longest segment so far and its sibling renditions'. Unlike a
    /// render it never freezes the value. RFC 8216bis section 6.2.5.2 measures
    /// a blocking reload's patience in these.
    pub fn published_target_duration(&self) -> Duration {
        let frozen = *locked(&self.frozen_target_duration_secs);
        let secs = frozen.unwrap_or_else(|| {
            let sibling = locked(&self.rendition_siblings)
                .iter()
                .filter_map(|s| s.origin.upgrade())
                .map(|o| o.target_duration_candidate_secs())
                .fold(0.0, f64::max);
            self.target_duration_candidate_secs().max(sibling)
        });
        Duration::from_secs(secs.ceil().clamp(0.0, f64::from(u32::MAX)) as u64)
    }

    /// Raise this origin's `PART-TARGET` to `part_target` when that exceeds
    /// the configured or previously raised value. An audio rendition whose
    /// frames do not divide the part target needs a Part Target Duration of a
    /// whole number of frames, because RFC 8216bis §4.4.4.9 requires every
    /// Partial Segment to be no longer than it. A reconnect may announce a
    /// shorter target, but `PART-TARGET` is constant for the playlist's life,
    /// so the largest value ever raised stays. Has no effect on a
    /// classic-HLS origin.
    pub fn set_part_target(&self, part_target: Duration) {
        let ns = u64::try_from(part_target.as_nanos()).unwrap_or(u64::MAX);
        self.part_target_override_ns
            .fetch_max(ns, Ordering::Relaxed);
        self.bump_epoch();
    }

    fn effective_part_target(&self) -> Option<Duration> {
        let override_ns = self.part_target_override_ns.load(Ordering::Relaxed);
        self.part_target
            .map(|base| base.max(Duration::from_nanos(override_ns)))
    }

    /// The largest Part Target Duration across this origin and its sibling
    /// renditions: the `PART-HOLD-BACK` every playlist carries is three
    /// times it (RFC 8216bis §4.4.3.8, §6.2.4).
    fn max_part_target(&self) -> Option<Duration> {
        let own = self.effective_part_target()?;
        let siblings = locked(&self.rendition_siblings).clone();
        Some(
            siblings
                .iter()
                .filter_map(|s| s.origin.upgrade())
                .filter_map(|o| o.effective_part_target())
                .fold(own, Duration::max),
        )
    }

    fn part_timing(&self) -> Option<(DecimalSeconds, DecimalSeconds)> {
        let part_target = self.effective_part_target()?;
        let hold_basis = self.max_part_target().unwrap_or(part_target);
        Some((
            DecimalSeconds::from_duration(part_target),
            DecimalSeconds::from_duration_scaled(hold_basis, PART_HOLD_BACK_MULTIPLIER),
        ))
    }

    /// Replace the sibling renditions whose live edge this origin reports.
    pub fn set_rendition_siblings(&self, siblings: Vec<RenditionSibling>) {
        *locked(&self.rendition_siblings) = siblings;
        self.bump_epoch();
    }

    /// Snapshot of this origin's current live edge as `(LAST-MSN, LAST-PART)`,
    /// suitable for an `#EXT-X-RENDITION-REPORT` (RFC 8216bis §4.4.5.4).
    /// Drains this origin first and queries only this origin's own `Trunk`,
    /// so callers never hold another origin's lock.
    pub fn current_live_edge(&self) -> (u64, Option<broadcast_hls::PartIndex>) {
        self.drain();
        let LiveEdge {
            seq,
            parts: open_parts,
            ..
        } = self.live_edge();
        if !open_parts.is_empty() {
            let msn = self.public_msn(seq);
            let last_part = open_parts
                .last()
                .map(|p| broadcast_hls::PartIndex::new(p.part_index.value()));
            return (u64::from(msn), last_part);
        }
        // Live edge is a closed segment: report its last part (if any) so
        // the sibling's partial segments are accounted for (RFC 8216bis
        // §4.4.5.4; Apple's validator requires LAST-PART whenever the
        // rendition carries partial segments).
        let last_closed = self
            .trunk
            .last_closed_segment()
            .unwrap_or(SegmentSeq::new(0));
        let msn = self.public_msn(last_closed);
        let closed_parts = self.trunk.parts_in_segment(last_closed);
        let last_part = closed_parts
            .last()
            .map(|p| broadcast_hls::PartIndex::new(p.part_index.value()));
        (u64::from(msn), last_part)
    }

    /// The fMP4 init segment bytes, if set.
    pub fn init_bytes(&self) -> Option<Bytes> {
        locked(&self.init).current.clone()
    }

    /// Drain this origin's [`SegmentCursor`] into `Window` — called at the
    /// top of every [`ServedEgress::resolve`] so a render always reflects
    /// whatever has published since the last call. Non-blocking, bounded by
    /// however many segments actually published since the last drain.
    ///
    /// A [`SegmentCursorItem::Lagged`] report (this origin's `window_segments`/
    /// polling cadence fell behind the `Trunk`'s own
    /// `segment_capacity` eviction) is accepted, not treated as an error:
    /// exactly like every other lossy cursor in this workspace, the honest
    /// response is to resume from the next segment, not to fabricate the
    /// lost entries' duration/discontinuity data.
    fn drain_head(&self) -> u64 {
        self.trunk
            .last_closed_segment()
            .map_or(0, |n| u64::from(n.value()).saturating_add(1))
    }

    fn drain(&self) {
        // Nothing published since the last drain: skip both locks. The head
        // is read *before* draining and stored after, so a segment published
        // in between just makes the next call drain once more (audit r09-O4).
        let head = self.drain_head();
        if self.drained_through.load(Ordering::Acquire) == head {
            return;
        }
        let _gate = locked(&self.drain_gate);
        if self.drained_through.load(Ordering::Acquire) == head {
            return;
        }
        let polled = self.drain_polled();
        let prepared = self.prepare_drained(polled);
        let target_duration = self.published_target_duration();

        let mut window = locked(&self.window);
        for item in prepared {
            match item {
                Prepared::Segment(segment) => {
                    self.record_arrival_origin(&segment.entry);
                    let reach = segment.entry.duration.as_secs_f64().round();
                    window.push(
                        segment.entry,
                        segment.init_gen,
                        segment.iframe_len,
                        segment.video_rate,
                        segment.media_start,
                        target_duration,
                    );
                    if segment.pictureless {
                        window.note_pictureless();
                    }
                    if let Some(frozen) = *locked(&self.frozen_target_duration_secs)
                        && reach > frozen.round()
                    {
                        self.target_duration_violations
                            .fetch_add(1, Ordering::Relaxed);
                    }
                }
                Prepared::Gap => window.note_gap(),
            }
        }
        self.drained_through.store(head, Ordering::Release);
    }

    fn prepare_drained(&self, polled: Vec<SegmentCursorItem>) -> Vec<Prepared> {
        let video_track_id = *locked(&self.video_track_id);
        let signalled_rate = locked(&self.frame_rate).is_some();
        let video_timescale = locked(&self.track_specs)
            .iter()
            .find(|spec| spec.config.is_video())
            .map(|spec| spec.timescale);
        polled
            .into_iter()
            .map(|item| match item {
                SegmentCursorItem::Segment(entry) => Prepared::Segment(PreparedSegment {
                    init_gen: locked(&self.init).generation_for(entry.sequence_number),
                    iframe_len: video_track_id.and_then(|track_id| {
                        compute_iframe_len(&entry.bytes, track_id, &self.isobmff_limits)
                    }),
                    pictureless: video_track_id.is_some_and(|track_id| {
                        starts_without_pictures(&entry.bytes, track_id, &self.isobmff_limits)
                    }),
                    video_rate: self.segment_video_rate(
                        signalled_rate,
                        &entry,
                        video_track_id,
                        video_timescale,
                    ),
                    media_start: self.trunk.segment_start_time(entry.sequence_number),
                    entry,
                }),
                // `Lagged`/`Gap`/anything newer: segments were lost, so the
                // next one does not follow the window's contents.
                _ => Prepared::Gap,
            })
            .collect()
    }

    fn drain_polled(&self) -> Vec<SegmentCursorItem> {
        // Poll the cursor first, so the heavy I-frame byte scan below runs
        // without holding the window lock (and without holding the cursor
        // lock while the init store is consulted).
        let mut cursor = locked(&self.cursor);
        let mut polled = Vec::new();
        while let Some(item) = cursor.poll() {
            polled.push(item);
        }
        polled
    }

    fn segment_video_rate(
        &self,
        signalled_rate: bool,
        entry: &SegmentEntry,
        video_track_id: Option<TrackId>,
        video_timescale: Option<Timescale>,
    ) -> Option<u32> {
        if signalled_rate {
            None
        } else {
            match self.container {
                Container::MpegTs => {
                    ts_video_rate(&entry.bytes, self.max_frame_rate_millihertz, self.ts_probe)
                }
                _ => video_track_id
                    .zip(video_timescale)
                    .and_then(|(track_id, timescale)| {
                        fmp4_video_rate(
                            &entry.bytes,
                            track_id,
                            timescale,
                            self.max_frame_rate_millihertz,
                            &self.isobmff_limits,
                        )
                    }),
            }
        }
    }

    fn record_arrival_origin(&self, entry: &SegmentEntry) {
        // Record the arrival origin exactly once, the first time a
        // segment drains into the window while an arrival clock is
        // configured. "this segment ended about now, so it started
        // duration ago" (issue #1423 B2a).
        if self.arrival_clock.is_some() {
            let mut origin = locked(&self.arrival_origin.0);
            if origin.is_none()
                && let Some(clock) = &self.arrival_clock
                && let Ok(ticks) = u64::try_from(
                    u128::from(entry.timeline_position.as_nanos()) / NANOS_PER_PTS_TICK,
                )
            {
                let now_ms = clock();
                let dur_nanos = entry.duration.as_nanos();
                let dur_ms = (dur_nanos + MILLI_ROUNDING_NANOS) / NANOS_PER_MILLI;
                let dur_ms = i64::try_from(dur_ms).unwrap_or(i64::MAX);
                let epoch_ms = now_ms.saturating_sub(dur_ms);
                *origin = Some((timed_metadata::MediaTime::from_90khz_ticks(ticks), epoch_ms));
            }
        }
    }

    /// A counter that changes whenever a setter changes what this origin
    /// renders (init, track specs, part target, siblings, caption and
    /// subtitle declarations). A cache of anything derived from this origin
    /// and its [`Trunk`] keys on it together with [`Trunk::generation`].
    pub fn render_epoch(&self) -> u64 {
        self.epoch.load(Ordering::Acquire)
    }

    fn bump_epoch(&self) {
        self.epoch.fetch_add(1, Ordering::Release);
    }

    /// Everything a rendered media or I-frame playlist depends on besides the
    /// request: the trunk's publish counter, this origin's setter epoch, the
    /// drained head, and the same triple for each rendition sibling (whose
    /// state `EXT-X-RENDITION-REPORT` quotes). Read **before** rendering, so a
    /// change that lands mid-render only ever leaves the cached entry older
    /// than its stamp claims, never newer.
    fn render_stamp(&self) -> RenderStamp {
        let own = self.stamp_part();
        let siblings = locked(&self.rendition_siblings)
            .iter()
            .filter_map(|sibling| sibling.origin.upgrade())
            .map(|origin| origin.stamp_part())
            .collect();
        RenderStamp { own, siblings }
    }

    fn stamp_part(&self) -> (u64, u64, u64) {
        (
            self.trunk.generation(),
            self.epoch.load(Ordering::Acquire),
            self.drained_through.load(Ordering::Acquire),
        )
    }

    /// `render`'s result for `key`, computed once per [`RenderStamp`]: a
    /// concurrent request for the same key waits for the one render rather
    /// than repeating it. The cache lock is held only to find or insert the
    /// cell, never across a render.
    fn cached_render(
        &self,
        key: RenderKey,
        render: impl FnOnce() -> core::result::Result<String, PlaylistRenderError>,
    ) -> core::result::Result<String, PlaylistRenderError> {
        let stamp = self.render_stamp();
        let cell = {
            let mut cache = locked(&self.render_cache);
            if cache.stamp.as_ref() != Some(&stamp) {
                cache.entries.clear();
                cache.stamp = Some(stamp);
            }
            match cache.entries.get(&key) {
                Some(cell) => Arc::clone(cell),
                None if cache.entries.len() >= self.max_cached_renders => return render(),
                None => {
                    let cell = Arc::new(OnceLock::new());
                    cache.entries.insert(key, Arc::clone(&cell));
                    cell
                }
            }
        };
        cell.get_or_init(render).clone()
    }

    /// `FRAME-RATE` of the video variants: the SPS VUI timing rate when the
    /// stream signals one, else the highest per-segment mean rate measured over
    /// the segments currently in the playlist window (fMP4 `trun` durations, or MPEG-TS DTS deltas). For
    /// a constant-rate stream that mean is the rate; for a variable-rate one it
    /// is the maximum, as the attribute requires, and a single long gap lowers
    /// only its own segment. Apple HLS
    /// authoring spec item 9.15 requires it on every `EXT-X-STREAM-INF` with
    /// video, and RFC 8216bis section 4.4.6.2 defines it as the maximum frame
    /// rate of the variant's video.
    fn effective_frame_rate(&self) -> Option<FrameRate> {
        if let Some(signalled) = *locked(&self.frame_rate) {
            return Some(signalled);
        }
        let millihertz = locked(&self.window).max_video_millihertz()?;
        Some(FrameRate::from_millihertz(millihertz))
    }

    /// What `render_playlist` needs from the window, copied out so the window
    /// lock is not held while the `Trunk` is queried. Segment bytes are
    /// `Bytes` (reference-counted), so the copy shares them.
    fn window_view(&self) -> WindowView {
        let w = locked(&self.window);
        WindowView {
            segments: w.segments.clone(),
            capacity: w.capacity,
            max_segment_duration_secs: w.max_segment_duration_secs,
            discontinuity_sequence: w.discontinuity_sequence,
        }
    }

    /// Private PDT helper shared by the media, open-segment and I-frame
    /// renderers so the three can never disagree (issue #1423 B2a, Apple
    /// 9.x/8.15). `seq` is the segment's sequence number (needed for the
    /// explicit-anchor path); `start` is the segment's position on the
    /// trunk's continuous timeline.
    fn segment_pdt(
        &self,
        seq: SegmentSeq,
        start: timed_metadata::MediaTime,
        window_anchor: Option<timed_metadata::MediaTime>,
    ) -> Option<broadcast_hls::ProgramDateTime> {
        // (1) Explicit trunk time anchor wins.
        if let Some(anchor) = self.trunk.time_anchor()
            && let Some(media_start) = window_anchor.or_else(|| self.trunk.segment_start_time(seq))
            && let Ok(ts) = jiff::Timestamp::from_millisecond(anchor.media_to_epoch_ms(media_start))
        {
            return Some(broadcast_hls::ProgramDateTime::from_timestamp(ts));
        }
        // (2) Arrival origin.
        let origin = *locked(&self.arrival_origin.0);
        if let Some((origin_start, origin_epoch_ms)) = origin {
            let delta_ms = (i128::from(start.ticks_90khz())
                - i128::from(origin_start.ticks_90khz()))
                * i128::from(MILLIS_PER_SEC)
                / i128::from(PTS_HZ);
            let epoch_ms = i128::from(origin_epoch_ms) + delta_ms;
            let epoch_ms: i64 = epoch_ms.try_into().ok()?;
            if let Ok(ts) = jiff::Timestamp::from_millisecond(epoch_ms) {
                return Some(broadcast_hls::ProgramDateTime::from_timestamp(ts));
            }
        }
        // (3) None.
        None
    }

    /// A snapshot of this origin's currently-advertised closed segments
    /// (drains the cursor first, same as `render_playlist`) — ascending by
    /// sequence number.
    ///
    /// Exists for a caller that needs to merge this origin's live window
    /// with a *different* source of segments over the same numbering
    /// (multimux's DVR archive, issue #900: catch-up serving must present
    /// one continuous playlist spanning the archive and the still-live
    /// tail that hasn't been archived yet). Reuses the one cursor `drain`
    /// already maintains rather than making the caller open a second
    /// cursor on the same `Trunk` just to learn the same window
    /// `render_playlist` itself renders — `media_plane`'s own module doc:
    /// writer cost is O(N) in cursor count, so a cursor is per distinct
    /// consumer, never per peer, and never duplicated for data another
    /// cursor already tracks.
    pub fn closed_segments(&self) -> Vec<ClosedSegment> {
        self.drain();
        locked(&self.window)
            .segments
            .iter()
            .map(|s| ClosedSegment {
                sequence_number: s.sequence_number,
                start: s.start,
                duration: s.duration,
                discontinuous: s.discontinuous,
                init_generation: s.init_gen,
            })
            .collect()
    }

    /// The init-segment generation a segment `seq` was cut against.
    pub fn init_generation_for(&self, seq: SegmentSeq) -> Generation {
        self.drain();
        if let Some(g) = locked(&self.window)
            .segments
            .iter()
            .find(|s| s.sequence_number == seq)
            .map(|s| s.init_gen)
        {
            return g;
        }
        let g = locked(&self.init).generation_for(seq);
        generation_or_first(g)
    }

    /// The current init-segment generation.
    pub fn current_init_generation(&self) -> Generation {
        let g = locked(&self.init).generation;
        generation_or_first(g)
    }

    /// `(in-progress-or-last-active segment sequence number, its currently
    /// resident live parts)` — the `Trunk`-only replacement for the deleted
    /// `MediaStore::latest_progress`.
    ///
    /// Derivation: the open segment is [`Trunk::open_segment`], the lowest
    /// segment above [`Trunk::last_closed_segment`] that has resident parts
    /// (not simply `last_closed + 1`, which a segmenter whose first segment is
    /// numbered above 1 never reaches). If there is none (nothing has started
    /// for the next segment yet — e.g. the instant after a close, before its
    /// successor's first part lands), the answer falls back to
    /// `last_closed_segment` itself, with an empty part list — exactly the
    /// degenerate state `MediaStore::latest_progress` also returned right after `add_segment` cleared `live_parts`.
    fn live_edge(&self) -> LiveEdge {
        let last_closed = self
            .trunk
            .last_closed_segment()
            .unwrap_or(SegmentSeq::new(0));
        let (seq, parts) = match self.trunk.open_segment() {
            Some(open) => (open, self.trunk.parts_in_segment(open)),
            None => (last_closed, Vec::new()),
        };
        let low_latency = self.part_target.is_some();
        LiveEdge {
            seq,
            open: low_latency && !parts.is_empty(),
            parts,
            low_latency,
        }
    }

    /// The `EXT-X-PART` entries of a closed segment, taken from the parts the
    /// `Trunk` still holds. Empty unless *all* of them are resident, as a
    /// run `0..n`: a part ring that already evicted some of this segment's
    /// parts cannot back the playlist's promise that they stay downloadable
    /// (RFC 8216bis §6.2.2), and a run with a hole would number the parts
    /// wrongly.
    fn resident_part_specs(&self, track_id: TrackId, seq: SegmentSeq, ext: &str) -> Vec<PartSpec> {
        // Keyed by index: a stale entry reusing a number is overwritten by
        // the newer one (publish order).
        let by_index: BTreeMap<PartIndex, PartEntry> = self
            .trunk
            .parts_in_segment(seq)
            .into_iter()
            .map(|p| (p.part_index, p))
            .collect();
        let contiguous = by_index
            .keys()
            .copied()
            .zip(0u32..)
            .all(|(index, expected)| index.value() == expected);
        if by_index.is_empty() || !contiguous {
            return Vec::new();
        }
        by_index
            .values()
            .map(|p| self.part_spec(track_id, p, ext))
            .collect()
    }

    /// The `EXT-X-PART` of `part`; one without bytes is time without media
    /// (`GAP=YES`, RFC 8216bis §4.4.4.9).
    fn part_spec(&self, track_id: TrackId, part: &PartEntry, ext: &str) -> PartSpec {
        PartSpec::new(
            self.part_uri(track_id, part.segment_number, part.part_index, ext),
            DecimalSeconds::from_duration(part.duration),
        )
        .with_independent(part.independent)
        .with_gap(part.bytes.is_empty())
    }

    /// This origin's own `EXT-X-TARGETDURATION` before sibling renditions are
    /// considered: the frozen value once published. Every Media Playlist of a
    /// Multivariant Playlist carries the same `EXT-X-SERVER-CONTROL`
    /// attributes (RFC 8216bis §6.2.4), and `HOLD-BACK` and `CAN-SKIP-UNTIL`
    /// are multiples of the Target Duration, so renditions share the largest.
    fn target_duration_candidate_secs(&self) -> f64 {
        let own = self
            .target_duration_secs
            .max(locked(&self.window).max_segment_duration_secs);
        (*locked(&self.frozen_target_duration_secs)).unwrap_or(own)
    }

    /// Resolve the `EXT-X-TARGETDURATION` to publish for `window`, freezing
    /// it at the first render that carries at least one segment (RFC 8216
    /// §4.3.3.1): once published it never changes, even as later (possibly
    /// longer) segments ratchet `max_segment_duration_secs`.
    fn published_target_duration_secs(&self, window: &WindowView) -> f64 {
        let siblings = locked(&self.rendition_siblings).clone();
        let sibling_target = siblings
            .iter()
            .filter_map(|s| s.origin.upgrade())
            .map(|o| o.target_duration_candidate_secs())
            .fold(0.0, f64::max);
        let candidate = self
            .target_duration_secs
            .max(window.max_segment_duration_secs)
            .max(sibling_target);
        let mut frozen = locked(&self.frozen_target_duration_secs);
        if let Some(existing) = *frozen {
            existing
        } else if window.segments.is_empty() {
            candidate
        } else {
            *frozen = Some(candidate);
            candidate
        }
    }

    /// Render the LL-HLS media playlist for `track_id` from this origin's
    /// current `Window` (closed segments) and the `Trunk`'s live edge (open
    /// segment's parts + preload hint).
    ///
    /// RFC 8216bis §4.4.4.9: an in-progress (not yet closed) segment MUST NOT
    /// be advertised with an `#EXTINF`/URI pair — that segment has no
    /// fetchable resource yet — it may only appear as trailing `#EXT-X-PART`
    /// lines. `broadcast_hls::MediaPlaylist::open_segment` is exactly this
    /// representation: its parts render as trailing `#EXT-X-PART` lines with
    /// no `#EXTINF`/URI, so the in-progress segment's parts and the
    /// `#EXT-X-PRELOAD-HINT` for the next, not-yet-available part are both
    /// rendered by `to_m3u8()` itself — this method only supplies the URI
    /// scheme (`part-<track>-<seq>.<idx>.m4s`) and the part metadata.
    /// Returns the rendered playlist, or a human-readable reason the
    /// playlist could not be rendered (a field carrying a character
    /// forbidden in an HLS quoted-string/URI — audit BH-W7, issue
    /// #1111; unreachable for this origin, which only ever supplies
    /// its own generated URIs).
    fn render_playlist(
        &self,
        track_id: TrackId,
        skip: Option<SkipDirective>,
    ) -> core::result::Result<String, PlaylistRenderError> {
        self.drain();
        self.cached_render(RenderKey::Media { track_id, skip }, || {
            self.render_playlist_uncached(track_id, skip)
        })
    }

    fn dateranges_in_segment(&self, seq: SegmentSeq) -> Vec<(String, String)> {
        let Some(anchor) = self.trunk.time_anchor() else {
            return Vec::new();
        };
        let timeline = timed_metadata::Timeline::new(anchor);
        self.trunk
            .events_in_segment(seq)
            .iter()
            .filter_map(|entry| daterange_pair(&timeline, &entry.event))
            .collect()
    }

    fn collect_dateranges(&self, window: &WindowView) -> Vec<Vec<(String, String)>> {
        let Some(anchor) = self.trunk.time_anchor() else {
            return window.segments.iter().map(|_| Vec::new()).collect();
        };
        let timeline = timed_metadata::Timeline::new(anchor);
        let mut ranges: Vec<Vec<(String, String)>> = window
            .segments
            .iter()
            .map(|segment| self.dateranges_in_segment(segment.sequence_number))
            .collect();
        let Some(first) = window.segments.front() else {
            return ranges;
        };
        let window_start_media = first
            .media_anchor
            .or_else(|| self.trunk.segment_start_time(first.sequence_number))
            .unwrap_or(first.start);
        let window_start_ms = anchor.media_to_epoch_ms(window_start_media);
        let mut kept: Vec<(String, String)> = Vec::new();
        let window_start_next = match window_start_media.ticks_90khz().checked_add(1) {
            Some(next) => timed_metadata::MediaTime::from_90khz_ticks(next),
            None => timed_metadata::MediaTime::from_90khz_ticks(window_start_media.ticks_90khz()),
        };
        for entry in self.trunk.events_between(
            timed_metadata::MediaTime::from_90khz_ticks(0),
            window_start_next,
        ) {
            let Some((tag, id)) = daterange_pair(&timeline, &entry.event) else {
                continue;
            };
            if ranges.iter().flatten().any(|(_, listed)| listed == &id)
                || kept.iter().any(|(_, listed)| listed == &id)
            {
                continue;
            }
            let Some(end_ms) = daterange_end_ms(&timeline, &entry.event) else {
                continue;
            };
            // An unknown end (neither DURATION nor END-DATE), like an end after
            // the window's start, keeps the range listed (RFC 8216bis §4.4.5.1,
            // §6.2.1).
            if end_ms.is_none_or(|end| end > window_start_ms) {
                kept.push((tag, id));
            }
        }
        // The kept ranges belong to no segment in the window; they ride on
        // the last entry (dropped by `media_extra_tags` only for an omitted
        // segment), so they are listed in the delta update too, before the
        // first kept segment.
        if let Some(dest) = ranges.last_mut() {
            dest.extend(kept);
        }
        ranges
    }

    /// The date ranges that left the playlist in the last `boundary_secs`
    /// seconds of the stream (RFC 8216bis §6.2.5.1), which a client drops from
    /// the copy it holds. The ones a delta update leaves out are not among
    /// them: they are still in the playlist.
    ///
    /// A date range leaves with its segment, and in a full window each closed
    /// segment put one out.
    fn recently_removed_dateranges(
        &self,
        window: &WindowView,
        listed: &[Vec<(String, String)>],
        boundary_secs: f64,
    ) -> Vec<String> {
        let (Some(front), true) = (
            window.segments.front(),
            window.segments.len() >= window.capacity,
        ) else {
            return Vec::new();
        };
        let mut removed: Vec<String> = Vec::new();
        let mut closed_since_secs = 0.0_f64;
        for (back, segment) in window.segments.iter().rev().enumerate() {
            if closed_since_secs > boundary_secs {
                break;
            }
            closed_since_secs += segment.duration.as_secs_f64();
            let Some(gone) = front.sequence_number.checked_sub(back as u32 + 1) else {
                break;
            };
            for (_, id) in self.dateranges_in_segment(gone) {
                let still_listed = listed.iter().flatten().any(|(_, other)| *other == id);
                if !still_listed && !removed.contains(&id) {
                    removed.push(id);
                }
            }
        }
        removed
    }

    fn next_part_hint(
        &self,
        track_id: TrackId,
        edge: &LiveEdge,
        any_closed_parts: bool,
    ) -> Option<String> {
        let ext = self.container.segment_extension();
        let (open_parts, open_seq) = (&edge.parts[..], edge.seq);
        let (has_open_parts, low_latency_enabled) = (edge.open, edge.low_latency);
        // RFC 8216bis Appendix B.1: a Playlist with an EXT-X-PART tag and no
        // EXT-X-ENDLIST also carries an EXT-X-PRELOAD-HINT naming the next
        // Partial Segment expected in the Playlist. Right after a segment
        // closes and before its successor has a part, the playlist still
        // carries the closed segments' EXT-X-PART tags, so the hint names
        // part 0 of the next Media Sequence Number (section 4.4.5.3).
        if has_open_parts {
            let next_idx = open_parts
                .iter()
                .map(|p| p.part_index)
                .max()
                .map(PartIndex::saturating_next)
                .unwrap_or(PartIndex::new(0));
            Some(self.part_uri(track_id, open_seq, next_idx, ext))
        } else if low_latency_enabled && any_closed_parts {
            Some(self.part_uri(track_id, open_seq.saturating_next(), PartIndex::new(0), ext))
        } else {
            None
        }
    }

    fn closed_segment_parts(
        &self,
        track_id: TrackId,
        window: &WindowView,
        edge: &LiveEdge,
        target_duration: u32,
    ) -> Vec<Vec<PartSpec>> {
        let ext = self.container.segment_extension();
        let (open_parts, low_latency_enabled) = (&edge.parts[..], edge.low_latency);
        // RFC 8216bis §6.2.2: EXT-X-PART tags stay in the Playlist until they
        // are more than three Target Durations from its end — so a closed
        // segment keeps its parts while the media after it (later closed
        // segments plus the open segment's parts) is within that distance.
        let retention_secs = PART_RETENTION_TARGET_DURATIONS * f64::from(target_duration);
        let mut behind_secs: f64 = if low_latency_enabled && !open_parts.is_empty() {
            open_parts.iter().map(|p| p.duration.as_secs_f64()).sum()
        } else {
            0.0
        };
        let mut closed_parts: Vec<Vec<PartSpec>> = Vec::with_capacity(window.segments.len());
        for s in window.segments.iter().rev() {
            let keep = low_latency_enabled && behind_secs <= retention_secs && !s.bytes.is_empty();
            closed_parts.push(if keep {
                self.resident_part_specs(track_id, s.sequence_number, ext)
            } else {
                Vec::new()
            });
            behind_secs += s.duration.as_secs_f64();
        }
        closed_parts.reverse();
        closed_parts
    }

    fn skip_boundary_and_omitted(
        window: &WindowView,
        low_latency_enabled: bool,
        target_duration: u32,
        skip: Option<SkipDirective>,
    ) -> (Option<f64>, usize) {
        // RFC 8216bis §6.2.5.1: the Skip Boundary is at least six times the
        // Target Duration (advertised as CAN-SKIP-UNTIL). A delta update skips
        // the Media Segments further from the end of the last segment than
        // this boundary.
        let skip_boundary = if low_latency_enabled {
            Some(f64::from(target_duration) * SKIP_BOUNDARY_MULTIPLIER)
        } else {
            None
        };
        // RFC 8216bis §6.2.5.1: a segment is replaced when it is further from
        // the end of the last segment than the boundary, that is when its own
        // end is; a segment that reaches into the boundary stays.
        let omitted = match (skip, skip_boundary) {
            (Some(_), Some(boundary)) => {
                let mut behind_end: f64 = window
                    .segments
                    .iter()
                    .map(|s| s.duration.as_secs_f64())
                    .sum();
                window
                    .segments
                    .iter()
                    .take_while(|s| {
                        behind_end -= s.duration.as_secs_f64();
                        behind_end > boundary
                    })
                    .count()
            }
            _ => 0,
        };
        (skip_boundary, omitted)
    }

    fn render_playlist_uncached(
        &self,
        track_id: TrackId,
        skip: Option<SkipDirective>,
    ) -> core::result::Result<String, PlaylistRenderError> {
        #[cfg(test)]
        self.renders
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        // Snapshot the window and release its lock before any `Trunk` call:
        // `live_edge`, the part lookups and the event lookups below take the
        // `Trunk`'s own lock, which must not nest inside this origin's
        // (audit r09-O4).
        let window = self.window_view();
        let edge = self.live_edge();

        let media_sequence = window
            .segments
            .front()
            .map(|s| self.public_msn(s.sequence_number))
            .or_else(|| edge.open.then(|| self.public_msn(edge.seq)))
            .unwrap_or_else(|| self.public_msn(SegmentSeq::new(1)));
        let target_duration = self.published_target_duration_u32(&window);
        let (skip_boundary, omitted) =
            Self::skip_boundary_and_omitted(&window, edge.low_latency, target_duration, skip);

        let closed_parts = self.closed_segment_parts(track_id, &window, &edge, target_duration);
        let any_closed_parts = closed_parts.iter().any(|parts| !parts.is_empty());
        let segments = self.closed_media_segments(track_id, &window, closed_parts, omitted);
        let open_segment = self.open_media_segment(track_id, &window, &edge);
        let next_part_hint = self.next_part_hint(track_id, &edge, any_closed_parts);

        // Date-range tags, collected per segment so a Playlist Delta
        // Update can drop the ones belonging to skipped segments.
        let segment_dateranges = self.collect_dateranges(&window);
        let extra_tags = self.media_extra_tags(
            track_id,
            &segments,
            open_segment.is_some(),
            &segment_dateranges,
            omitted,
            skip,
        );
        let skip_info = (omitted > 0).then(|| {
            let mut info = broadcast_hls::SkipInfo::new(omitted as u64);
            if skip == Some(SkipDirective::V2) {
                info.states_removed_dateranges = true;
                info.recently_removed_daterange_ids = self.recently_removed_dateranges(
                    &window,
                    &segment_dateranges,
                    skip_boundary.unwrap_or_default(),
                );
            }
            info
        });

        let playlist = MediaPlaylist {
            // No explicit floor: `broadcast_hls::MediaPlaylist::to_m3u8`
            // computes `EXT-X-VERSION` from the content actually emitted
            // (RFC 8216bis §8) rather than this origin choosing a value
            // ahead of time (issue #871) — none of the LL-HLS directives
            // below (`EXT-X-PART`/`EXT-X-PART-INF`/`EXT-X-PRELOAD-HINT`/
            // `EXT-X-SERVER-CONTROL`) carry any version requirement at all.
            target_duration,
            msn: media_sequence,
            discontinuity_sequence: window.discontinuity_sequence,
            always_emit_discontinuity_sequence: true,
            segments,
            open_segment,
            endlist: false,
            extra_tags,
            low_latency: self.low_latency_config(target_duration, next_part_hint, skip_boundary),
            iframes_only: false,
            skip: skip_info,
            rendition_reports: self.rendition_reports(),
            ..Default::default()
        };
        playlist.to_m3u8().map_err(PlaylistRenderError::from)
    }

    fn published_target_duration_u32(&self, window: &WindowView) -> u32 {
        // RFC 8216bis §4.4.3.1 (MUST): every Media Segment's EXTINF duration,
        // rounded to the nearest integer, MUST be <= TARGETDURATION. The
        // segmenter cuts on the next keyframe *after* the configured target,
        // so a real segment routinely exceeds it — advertising the
        // configured target alone can under-declare. Use whichever is
        // larger. RFC 8216 §4.3.3.1: `EXT-X-TARGETDURATION` is frozen once
        // published, so it is rounded up to leave headroom for a later,
        // slightly longer segment.
        let target_duration = self.published_target_duration_secs(window);
        // `target_duration_secs` is validated finite and positive at build
        // and segment durations come from `Duration`, so this is finite;
        // the clamp makes the float->int conversion exact-or-saturating.
        target_duration.ceil().clamp(0.0, f64::from(u32::MAX)) as u32
    }

    fn low_latency_config(
        &self,
        target_duration: u32,
        next_part_hint: Option<String>,
        skip_boundary: Option<f64>,
    ) -> Option<LowLatencyConfig> {
        self.part_timing().map(|(part_target, part_hold_back)| {
            let mut cfg = LowLatencyConfig::default()
                .with_part_target(part_target)
                .with_part_hold_back(part_hold_back)
                .with_can_block_reload(true)
                .with_can_skip_dateranges(true);
            // RFC 8216bis §4.4.3.8: HOLD-BACK MUST be >= 3x the Target
            // Duration; Apple's validator also requires it in LL mode.
            cfg.hold_back =
                DecimalSeconds::new(f64::from(target_duration) * HOLD_BACK_MULTIPLIER).ok();
            cfg.preload_hint_part = next_part_hint;
            cfg.can_skip_until = skip_boundary.and_then(|b| DecimalSeconds::new(b).ok());
            cfg
        })
    }

    /// `#EXT-X-MAP` for the init generation `generation`, under fMP4 only.
    fn map_for(
        &self,
        track_id: TrackId,
        generation: Generation,
    ) -> Option<broadcast_hls::SharedMap> {
        (self.container == Container::Fmp4)
            .then(|| MapTag {
                uri: self.init_uri(track_id, generation),
                byte_range: None,
                extra_attrs: Vec::new(),
            })
            .map(broadcast_hls::SharedMap::new)
    }

    fn closed_media_segments(
        &self,
        track_id: TrackId,
        window: &WindowView,
        closed_parts: Vec<Vec<PartSpec>>,
        omitted: usize,
    ) -> Vec<MediaSegment> {
        let ext = self.container.segment_extension();
        // PDT per segment: explicit trunk time anchor (B1) wins, else the
        // arrival wall-clock source (B2a), else none. One private helper
        // keeps the media, open-segment and I-frame renderers in agreement.
        let segments: Vec<MediaSegment> = window
            .segments
            .iter()
            .zip(closed_parts)
            .map(|(s, parts)| {
                let program_date_time =
                    self.segment_pdt(s.sequence_number, s.start, s.media_anchor);
                MediaSegment {
                    map: self.map_for(track_id, s.init_gen),
                    uri: self.segment_uri(track_id, s.sequence_number, ext),
                    duration: DecimalSeconds::from_duration(s.duration),
                    discontinuous: s.discontinuous,
                    parts,
                    program_date_time,
                    // A segment published with no media bytes is a gap placeholder
                    // (issue #1428 slice 2b): it occupies its MSN in the
                    // playlist without carrying media, so the client skips it.
                    gap: s.bytes.is_empty(),
                    ..Default::default()
                }
            })
            .collect::<Vec<_>>();
        // Playlist Delta Update (RFC 8216bis §6.2.5.1): drop the segments
        // older than the Skip Boundary; MEDIA-SEQUENCE stays at the original
        // first segment's number and EXT-X-SKIP records how many were omitted.
        if omitted > 0 {
            segments.into_iter().skip(omitted).collect()
        } else {
            segments
        }
    }

    fn open_media_segment(
        &self,
        track_id: TrackId,
        window: &WindowView,
        edge: &LiveEdge,
    ) -> Option<OpenSegment> {
        let ext = self.container.segment_extension();
        let (open_seq, open_parts, has_open_parts) = (edge.seq, &edge.parts[..], edge.open);
        let last = window.segments.back();
        let follows =
            |s: &&WindowSegment| s.sequence_number.value().saturating_add(1) >= open_seq.value();
        let broke = last.filter(follows).and_then(|s| s.break_after);
        if !has_open_parts {
            return broke.filter(|_| self.part_target.is_some()).map(|_| {
                let mut open = OpenSegment::new(Vec::new());
                open.discontinuous = true;
                open
            });
        }
        has_open_parts.then(|| {
            // The open segment is cut against the init generation that covers its
            // sequence number (`#EXT-X-MAP` carries forward, so this repeats the
            // last closed segment's unless the init changed in between).
            let open_gen = locked(&self.init).generation_for(open_seq);
            let mut open = OpenSegment::new(
                open_parts
                    .iter()
                    .map(|p| self.part_spec(track_id, p, ext))
                    .collect(),
            );
            open.discontinuous =
                broke.is_some() || open_parts.first().is_some_and(|p| p.discontinuous);
            if let Some(map) = self.map_for(track_id, open_gen) {
                open = open.with_map(map);
            }
            // Open (in-progress) segment PDT. The arrival path uses the last
            // closed segment's start + its duration (B2a), and the time
            // without media after it when the timeline breaks there; with no
            // closed segment yet it is omitted. The explicit-anchor path is
            // handled inside `segment_pdt` via `segment_start_time(open_seq)`.
            let open_start = last.map(|s| {
                let lasts = s.duration.saturating_add(broke.unwrap_or_default());
                timed_metadata::MediaTime::from_90khz_ticks(s.start.ticks_90khz().saturating_add(
                    u64::try_from(lasts.as_nanos() / NANOS_PER_PTS_TICK).unwrap_or(u64::MAX),
                ))
            });
            open.program_date_time = match open_start {
                Some(start) => self.segment_pdt(open_seq, start, None),
                None => {
                    // No closed segment: explicit anchor only.
                    if self.trunk.time_anchor().is_some() {
                        self.segment_pdt(
                            open_seq,
                            timed_metadata::MediaTime::from_90khz_ticks(0),
                            None,
                        )
                    } else {
                        None
                    }
                }
            };
            open
        })
    }

    fn media_extra_tags(
        &self,
        track_id: TrackId,
        segments: &[MediaSegment],
        has_open_segment: bool,
        segment_dateranges: &[Vec<(String, String)>],
        omitted: usize,
        skip: Option<SkipDirective>,
    ) -> Vec<String> {
        // `#EXT-X-MAP`: unconditional under Fmp4 (RFC 8216bis §3.1.2 MUST);
        // omitted under MpegTs by default (§3.1.1's PAT/PMT-or-MAP
        // disjunction — see `Container`'s own doc for why this is a default,
        // not a hard restriction). Then any SCTE-35 cues published to the
        // trunk's event ring for this window render as `#EXT-X-DATERANGE`
        // tag lines (issue #965): they carry a wall-clock `START-DATE` only
        // once the trunk's `time_anchor` has been set, so events are
        // silently skipped while the anchor is absent (their `to_daterange`
        // fails the same way it does for a non-SCTE-35 source).
        // The map rides on the segments (each one names the init generation
        // it was cut against, so a changed init is announced together with its
        // `EXT-X-DISCONTINUITY`); only a playlist with no segment at all
        // carries it as a bare tag.
        let mut extra_tags = Vec::new();
        if self.container == Container::Fmp4 && segments.is_empty() && !has_open_segment {
            let generation = locked(&self.init).generation.max(Generation::new(1));
            extra_tags.push(format!(
                "#EXT-X-MAP:URI=\"{}\"",
                self.init_uri(track_id, generation)
            ));
        }
        for (idx, tags) in segment_dateranges.iter().enumerate() {
            // RFC 8216bis §6.2.5.1: only `_HLS_skip=v2` additionally omits
            // `EXT-X-DATERANGE` tags; with `YES` every daterange stays.
            if idx < omitted && skip == Some(SkipDirective::V2) {
                continue;
            }
            for (tag, _) in tags {
                extra_tags.push(tag.clone());
            }
        }
        extra_tags
    }

    fn rendition_reports(&self) -> Vec<broadcast_hls::RenditionReport> {
        // #EXT-X-RENDITION-REPORT for sibling renditions (RFC 8216bis
        // §4.4.5.4): one per OTHER rendition, snapshotted under each
        // sibling's own lock at render time.
        if self.part_target.is_none() {
            return Vec::new();
        }
        self.sibling_rendition_reports(&self.playlist_uri)
    }

    /// One `#EXT-X-RENDITION-REPORT` per sibling rendition other than this
    /// origin's own, each URI relative to `from_uri` and each live edge read
    /// under that sibling's own lock.
    fn sibling_rendition_reports(&self, from_uri: &str) -> Vec<broadcast_hls::RenditionReport> {
        let siblings = locked(&self.rendition_siblings).clone();
        let mut reports = Vec::with_capacity(siblings.len());
        for sibling in siblings {
            let Some(origin) = sibling.origin.upgrade() else {
                continue;
            };
            if sibling.playlist_uri == self.playlist_uri {
                continue;
            }
            let (last_msn, last_part) = origin.current_live_edge();
            reports.push(rendition_report(
                relative_playlist_uri(from_uri, &sibling.playlist_uri),
                last_msn,
                last_part,
            ));
        }
        reports
    }

    fn check_blocking_query(
        &self,
        query: &BlockingQuery,
        edge_msn: broadcast_hls::MediaSequence,
    ) -> Option<EgressResponse<HlsBody>> {
        if query.hls_part.is_some() && query.hls_msn.is_none() {
            return Some(EgressResponse::BadRequest {
                reason: "_HLS_part without _HLS_msn is meaningless",
            });
        }
        if let Some(msn) = query.hls_msn
            && msn > edge_msn.value().saturating_add(ABUSE_MSN_FUTURE_BOUND)
        {
            return Some(EgressResponse::BadRequest {
                reason: "_HLS_msn unreasonably far beyond the live edge",
            });
        }
        None
    }

    fn resolve_playlist(
        &self,
        track_id: TrackId,
        query: BlockingQuery,
        now: stage::Instant,
        await_policy: AwaitPolicy,
    ) -> EgressResponse<HlsBody> {
        let LiveEdge {
            seq: in_progress_seg,
            parts: live_parts,
            ..
        } = self.live_edge();
        let in_progress = self.public_msn(in_progress_seg);
        if let Some(response) = self.check_blocking_query(&query, in_progress) {
            return response;
        }
        if let Some(msn) = query.hls_msn {
            let edge_parts = if live_parts.is_empty() {
                self.trunk.parts_in_segment(in_progress_seg).len()
            } else {
                live_parts.len()
            };
            // RFC 8216bis §6.2.5.2 (SHOULD): an `_HLS_part` that exceeds the
            // last Partial Segment in the Playlist by the Advance Part Limit
            // is a Bad Request at once, not a request to park. Measured
            // against the live-edge segment's parts (none exist yet for a
            // later `_HLS_msn`).
            if let Some(part) = query.hls_part
                && msn >= in_progress.value()
            {
                let existing = if msn == in_progress.value() {
                    u64::try_from(edge_parts).unwrap_or(u64::MAX)
                } else {
                    0
                };
                let limit = existing
                    .saturating_sub(1)
                    .saturating_add(self.advance_part_limit());
                if u64::from(part) > limit {
                    return EgressResponse::BadRequest {
                        reason: "_HLS_part beyond the Advance Part Limit",
                    };
                }
            }
            let satisfied = match query.hls_part {
                Some(part) => {
                    in_progress.value() > msn
                        || (in_progress.value() == msn
                            && u64::try_from(edge_parts).unwrap_or(u64::MAX) > u64::from(part))
                }
                None => self.window_reaches(broadcast_hls::MediaSequence::new(msn)),
            };
            if !satisfied {
                return EgressResponse::pending(await_policy, now, now);
            }
        } else if self.hold_cold_playlist && !self.has_closed_segment() {
            return EgressResponse::pending(await_policy, now, now);
        }
        match self.render_playlist(track_id, query.hls_skip) {
            Ok(playlist) => EgressResponse::Ready {
                body: HlsBody::Playlist(playlist),
                cache: CachePolicy::NoCache,
            },
            // A field the renderer would have to quote carries a character
            // forbidden there (audit BH-W7, issue #1111) — unreachable for
            // this origin's own generated URIs, but never emitted mangled.
            // Answered as a plain miss, never a debug panic: a hostile or
            // malformed data-driven field must not take the origin down.
            Err(_) => EgressResponse::NotFound,
        }
    }

    fn window_reaches(&self, msn: broadcast_hls::MediaSequence) -> bool {
        self.drain();
        locked(&self.window)
            .segments
            .back()
            .is_some_and(|newest| self.public_msn(newest.sequence_number) >= msn)
    }

    fn has_closed_segment(&self) -> bool {
        self.drain();
        !locked(&self.window).segments.is_empty()
    }

    fn resolve_iframe_playlist(
        &self,
        track_id: TrackId,
        query: BlockingQuery,
        media_playlist_name: String,
        now: stage::Instant,
        await_policy: AwaitPolicy,
    ) -> EgressResponse<HlsBody> {
        if query.hls_msn.is_none() && self.hold_cold_playlist && !self.has_closed_segment() {
            return EgressResponse::pending(await_policy, now, now);
        }
        // RFC 8216bis §6.2.5.2: `_HLS_part` without `_HLS_msn` MUST be a Bad
        // Request. With `_HLS_msn` it is legitimate on a playlist without
        // Partial Segments (Apple's validator sends `_HLS_msn=M&_HLS_part=N`
        // to the I-frame playlist): a Part Index past the parent's final part
        // is treated as Part 0 of the next parent, so it waits on the MSN only.
        let last_closed = self
            .trunk
            .last_closed_segment()
            .unwrap_or(SegmentSeq::new(0));
        if let Some(response) = self.check_blocking_query(&query, self.public_msn(last_closed)) {
            return response;
        }
        if let Some(msn) = query.hls_msn
            && !self.window_reaches(broadcast_hls::MediaSequence::new(msn))
        {
            return EgressResponse::pending(await_policy, now, now);
        }
        match self.render_iframe_playlist(track_id, &media_playlist_name) {
            Ok(playlist) => EgressResponse::Ready {
                body: HlsBody::Playlist(playlist),
                cache: CachePolicy::NoCache,
            },
            Err(_) => EgressResponse::NotFound,
        }
    }

    /// Render the I-frame trick-play playlist for `track_id`.
    fn render_iframe_playlist(
        &self,
        track_id: TrackId,
        media_playlist_name: &str,
    ) -> core::result::Result<String, PlaylistRenderError> {
        self.drain();
        self.cached_render(
            RenderKey::IFrame {
                track_id,
                media_playlist_name: media_playlist_name.to_string(),
            },
            || self.render_iframe_playlist_uncached(track_id, media_playlist_name),
        )
    }

    fn render_iframe_playlist_uncached(
        &self,
        track_id: TrackId,
        media_playlist_name: &str,
    ) -> core::result::Result<String, PlaylistRenderError> {
        #[cfg(test)]
        self.renders
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        if self.container != Container::Fmp4 {
            return Err(PlaylistRenderError::NotFmp4);
        }
        if locked(&self.video_track_id).is_none() {
            return Err(PlaylistRenderError::NoVideoTrack);
        }
        let window = self.window_view();
        // D3': collect entries; a `None` is allowed only before the first entry.
        let Some(entries) = self.iframe_entries(&window) else {
            return Err(PlaylistRenderError::NoIframeEntry);
        };

        let target_duration = self.published_target_duration_u32(&window);

        let first_entry_seq = entries[0].0.sequence_number;
        let media_sequence = self.public_msn(first_entry_seq);
        let segments: Vec<MediaSegment> = entries
            .iter()
            .map(|(s, len)| MediaSegment {
                map: self.map_for(track_id, s.init_gen),
                uri: self.iframe_segment_uri(
                    track_id,
                    s.sequence_number,
                    self.container.segment_extension(),
                ),
                duration: DecimalSeconds::from_duration(s.duration),
                discontinuous: s.discontinuous,
                byte_range: len.map(|length| SubRange {
                    length,
                    offset: Some(0),
                }),
                gap: len.is_none(),
                parts: Vec::new(),
                program_date_time: self.segment_pdt(s.sequence_number, s.start, s.media_anchor),
                ..Default::default()
            })
            .collect();

        // The I-frame playlist carries no preload hint: it has no parts.
        let low_latency = self.low_latency_config(
            target_duration,
            None,
            Some(f64::from(target_duration) * SKIP_BOUNDARY_MULTIPLIER),
        );

        // RFC 8216bis Appendix B.1: a Media Playlist carries one
        // EXT-X-RENDITION-REPORT tag per Media Playlist of the Multivariant
        // Playlist, leaving out itself and any EXT-X-I-FRAMES-ONLY Playlist.
        // This I-frame playlist is a
        // Media Playlist, so it reports the primary media playlist, with the
        // media playlist's own live edge (section 4.4.5.4: LAST-MSN is the
        // last Partial Segment's Media Sequence Number and LAST-PART is
        // "REQUIRED if the Rendition contains a Partial Segment").
        // The reverse, a media playlist reporting this I-frame playlist, is
        // only a SHOULD, and Apple's validator rejects it as "Unknown
        // rendition report" (issue #1595).
        let rendition_reports = if self.part_target.is_some() {
            let (last_msn, last_part) = self.current_live_edge();
            let mut reports = vec![rendition_report(
                media_playlist_name.to_string(),
                last_msn,
                last_part,
            )];
            // Split-audio routes: report each audio sibling rendition as well
            // (RFC 8216bis §4.4.5.4), keeping the iframe->media report above
            // unchanged.
            reports.extend(self.sibling_rendition_reports(&self.iframe_playlist_name(track_id)));
            reports
        } else {
            Vec::new()
        };

        let playlist = MediaPlaylist {
            target_duration,
            msn: media_sequence,
            discontinuity_sequence: window.discontinuity_sequence,
            always_emit_discontinuity_sequence: true,
            segments,
            open_segment: None,
            endlist: false,
            extra_tags: Vec::new(),
            low_latency,
            rendition_reports,
            iframes_only: true,
            ..Default::default()
        };
        playlist.to_m3u8().map_err(PlaylistRenderError::from)
    }

    /// A part request is the preload-hinted Partial Segment a client fetches
    /// ahead of time (RFC 8216bis §6.2.2, §6.3.1). If the origin promised it
    /// via `#EXT-X-PRELOAD-HINT` but hasn't produced it yet,
    /// [`EgressResponse::Await`] — the caller should hold the request open
    /// (not 404 immediately, which spams errors and defeats low latency).
    /// [`EgressResponse::NotFound`] is returned **promptly** (without the
    /// caller needing to wait out its own [`AwaitPolicy`]) once the part can
    /// no longer appear: its segment has closed (now only addressable as a
    /// whole segment via `seg-…`) — a legitimate 404 the client answers by
    /// fetching the next segment/part.
    /// A `part-…` name: its bytes, or the decision to park the request until
    /// the part appears rather than answer `NotFound` now.
    fn resolve_part(
        &self,
        part: PartFile,
        now: stage::Instant,
        await_policy: AwaitPolicy,
    ) -> EgressResponse<HlsBody> {
        let epoch = part.instance;
        let idx = part.index;
        // Another instance's token never resolves here; the legacy
        // (token-less) form resolves but is not `immutable`.
        if epoch.is_some_and(|e| e != self.instance) {
            return EgressResponse::NotFound;
        }
        let Some(seq) = self.internal_sequence(broadcast_hls::MediaSequence::new(part.number))
        else {
            return EgressResponse::NotFound;
        };
        if let Some(bytes) = self.trunk.part_bytes(seq, idx) {
            if bytes.is_empty() {
                return EgressResponse::NotFound;
            }
            return EgressResponse::Ready {
                body: HlsBody::Resource(bytes),
                cache: if epoch.is_some() {
                    CachePolicy::Immutable
                } else {
                    CachePolicy::NoCache
                },
            };
        }
        // A classic (non-LL) origin has no parts at all.
        if self.part_target.is_none() {
            return EgressResponse::NotFound;
        }
        // The requested part's segment has already closed (whether or
        // not this origin's own `Window` still retains its bytes) -> it
        // will never be produced. `Trunk::last_closed_segment` answers
        // this exactly, with no dependence on `Window`'s retention.
        let never_will = self.trunk.last_closed_segment().is_some_and(|c| c >= seq);
        if never_will {
            return EgressResponse::NotFound;
        }
        // Only a part a client could have been hinted at is worth holding
        // a request open for (RFC 8216bis §6.2.6): the hinted next part,
        // in the open segment or the one after it. Anything else is not
        // found at once rather than parked for the whole blocking
        // timeout.
        let last_closed = self
            .trunk
            .last_closed_segment()
            .unwrap_or(SegmentSeq::new(0));
        if last_closed
            .checked_add(FUTURE_PART_SEGMENT_BOUND)
            .is_some_and(|limit| seq > limit)
        {
            return EgressResponse::NotFound;
        }
        // Exactly one part is ever hinted: the one after the last part
        // the ring holds for that segment (index 0 when it holds none).
        // A lower index that is not resident was evicted (or never
        // existed) and will not come back; a higher one was never hinted.
        let next_hinted = self
            .trunk
            .parts_in_segment(seq)
            .iter()
            .map(|p| p.part_index)
            .max()
            .map_or(PartIndex::new(0), PartIndex::saturating_next);
        if idx != next_hinted {
            return EgressResponse::NotFound;
        }
        EgressResponse::pending(await_policy, now, now)
    }

    fn resolve_resource(
        &self,
        name: &str,
        now: stage::Instant,
        await_policy: AwaitPolicy,
    ) -> EgressResponse<HlsBody> {
        let resource = ResourceFile::parse(name, self.container);
        if let Some(ResourceFile::Part(part)) = resource {
            return self.resolve_part(part, now, await_policy);
        }
        self.drain();
        // `Immutable` only where the name can never map to other bytes: the
        // instance-named init/segment forms (see `Self::instance`). The
        // token-less forms and the bare `init-{track}.mp4` can.
        let (bytes, cache) = match resource {
            Some(ResourceFile::Init(InitFile::Current { .. })) => {
                (self.init_bytes(), CachePolicy::NoCache)
            }
            Some(ResourceFile::Init(InitFile::Versioned {
                instance,
                generation,
                ..
            })) if instance == self.instance => (
                locked(&self.init).bytes_of(generation),
                CachePolicy::Immutable,
            ),
            // `iframe-seg-…` resolves to the *same* stored segment bytes as
            // `seg-…` (issue #1422): the I-frame playlist advertises a byte
            // range measured on the stored bytes, so its URI is never
            // transformed by an adapter's `emsg` splice.
            Some(ResourceFile::Segment(segment) | ResourceFile::IFrameSegment(segment))
                if segment.instance.is_none_or(|e| e == self.instance) =>
            {
                (
                    self.internal_sequence(broadcast_hls::MediaSequence::new(segment.number))
                        .and_then(|s| locked(&self.window).bytes_of(s)),
                    if segment.instance.is_some() {
                        CachePolicy::Immutable
                    } else {
                        CachePolicy::NoCache
                    },
                )
            }
            _ => (None, CachePolicy::NoCache),
        };
        match bytes {
            Some(bytes) => EgressResponse::Ready {
                body: HlsBody::Resource(bytes),
                cache,
            },
            None => EgressResponse::NotFound,
        }
    }
}

impl ServedEgress for HlsOrigin {
    type Request = HlsRequest;
    type Body = HlsBody;

    fn resolve(
        &self,
        request: HlsRequest,
        now: stage::Instant,
        await_policy: AwaitPolicy,
    ) -> EgressResponse<HlsBody> {
        match request {
            HlsRequest::Playlist { track_id, query } => {
                self.resolve_playlist(track_id, query, now, await_policy)
            }
            HlsRequest::IFramePlaylist {
                track_id,
                query,
                media_playlist_name,
            } => self.resolve_iframe_playlist(
                track_id,
                query,
                media_playlist_name,
                now,
                await_policy,
            ),
            HlsRequest::Resource { name } => self.resolve_resource(&name, now, await_policy),
        }
    }

    fn is_warm(&self, _request: &HlsRequest) -> bool {
        self.drained_through.load(Ordering::Acquire) == self.drain_head()
    }

    fn prepare(&self, _request: HlsRequest) {
        self.drain();
    }
}

/// Relative URI from one playlist to another (RFC 3986 relative reference),
/// computed over slash-separated path segments. The carrying playlist's own
/// filename is dropped before differencing, so two playlists in the same
/// directory resolve to a bare filename.
/// `spec`'s RFC 6381 codec string, or `None` for a codec with no HLS
/// spelling (which is left out of the attribute rather than refused).
fn rfc6381_or_skip(spec: &transmux::TrackSpec) -> Result<Option<String>, transmux::Error> {
    match transmux::rfc6381_codec_string(&spec.config) {
        Ok(codec) => Ok(Some(codec)),
        Err(transmux::Error::UnsupportedCodec { .. }) => Ok(None),
        Err(other) => Err(other),
    }
}

/// A generation, treating the "no init stored yet" zero as the first one: a
/// playlist always names a real generation.
fn generation_or_first(generation: Generation) -> Generation {
    if generation.value() == 0 {
        Generation::new(1)
    } else {
        generation
    }
}

/// A `#EXT-X-RENDITION-REPORT` for `uri`, carrying `LAST-PART` only when the
/// rendition has a Partial Segment (RFC 8216bis §4.4.5.4).
fn rendition_report(
    uri: String,
    last_msn: u64,
    last_part: Option<broadcast_hls::PartIndex>,
) -> broadcast_hls::RenditionReport {
    let report =
        broadcast_hls::RenditionReport::new(uri, broadcast_hls::MediaSequence::new(last_msn));
    match last_part {
        Some(lp) => report.with_last_part(lp),
        None => report,
    }
}

fn relative_playlist_uri(from: &str, to: &str) -> String {
    let from_dir: Vec<&str> = match from.rfind('/') {
        Some(i) => from[..i].split('/').filter(|s| !s.is_empty()).collect(),
        None => Vec::new(),
    };
    let to_segs: Vec<&str> = to.split('/').filter(|s| !s.is_empty()).collect();
    let mut common = 0usize;
    while common < from_dir.len() && common < to_segs.len() && from_dir[common] == to_segs[common] {
        common += 1;
    }
    let mut parts: Vec<&str> = Vec::new();
    parts.extend(std::iter::repeat_n(
        "..",
        from_dir.len().saturating_sub(common),
    ));
    parts.extend(&to_segs[common..]);
    if parts.is_empty() {
        // Same path: emit the target's last segment (or empty).
        to_segs.last().copied().unwrap_or("").to_string()
    } else {
        parts.join("/")
    }
}

/// RFC 8216bis section 6.2.5.2: a Server unable to deliver the requested
/// Playlist after blocking past three Target Durations should answer Service
/// Unavailable.
pub const BLOCKING_RELOAD_TARGET_DURATIONS: u32 = 3;

/// How long a Playlist blocking reload waits on an origin: three of its
/// published Target Durations, never less than the caller's `floor` (which
/// also covers the time before the first segment fixes a target).
pub fn playlist_reload_timeout(origin: &HlsOrigin, floor: Duration) -> Duration {
    (origin.published_target_duration() * BLOCKING_RELOAD_TARGET_DURATIONS).max(floor)
}

#[cfg(test)]
mod tests;

fn daterange_pair(
    timeline: &timed_metadata::Timeline,
    event: &timed_metadata::TimedEvent,
) -> Option<(String, String)> {
    let range = timeline.to_daterange(event).ok()?;
    Some((range.to_tag_line().ok()?, range.id().to_string()))
}

fn daterange_end_ms(
    timeline: &timed_metadata::Timeline,
    event: &timed_metadata::TimedEvent,
) -> Option<Option<i64>> {
    let range = timeline.to_daterange(event).ok()?;
    let start_ms = range.start()?.timestamp().as_millisecond();
    match (range.end(), range.duration()) {
        (Some(end), _) => Some(Some(end.timestamp().as_millisecond())),
        (None, Some(duration)) => {
            Some(start_ms.checked_add((duration.get() * MILLIS_PER_SEC as f64).round() as i64))
        }
        (None, None) => Some(None),
    }
}
