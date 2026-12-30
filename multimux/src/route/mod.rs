//! One route's shared state: a [`ProgramId`]-keyed registry of
//! `ProgramServing` bundles — each one the `media_plane::Trunk` a program's
//! samples land in, the sans-IO LL-HLS origin over it
//! ([`hls_runtime::server::HlsOrigin`], plan step 4), and the small
//! `Trunk`-drained window DASH/LL-DASH need beyond what any `Trunk` ring
//! holds (`DashState`, below) — plus this route's [`HealthState`], which is
//! route-wide, not per-program.
//!
//! Replaces the deleted `hls_runtime::server::{MediaStore, HealthState}`
//! (step 5b): `MediaStore`'s playlist-rendering half moved into
//! [`HlsOrigin`] (step 4, reusing it rather than reimplementing it here —
//! see this crate's `http` module docs); its DASH-only fields
//! (`track_specs`/`created_at`/the closed-segment window) have no `Trunk`
//! ring of their own (a `Trunk` carries samples/segments/parts/events, never
//! codec metadata or a route's start time) and are recreated here, in
//! exactly the same "one small synced window, fed by draining one
//! `SegmentCursor`, never a second cache of the `Trunk`'s own data" shape
//! [`HlsOrigin`]'s own `Window` already established — see that type's
//! module doc, "The one thing that genuinely cannot come from the `Trunk`
//! alone". [`HealthState`] (route up/down) is also recreated here: it is
//! *not* [`media_plane::ingress::HealthState`], which is generic over one
//! ingest session's own error type and cannot give a homogeneous "is this
//! route live" answer across routes fed by different connectors.
//!
//! # No pre-first-program placeholder (issue #805 task 6)
//!
//! Earlier revisions of this type owned a single `Trunk`/`HlsOrigin`/
//! `DashState` triple, built eagerly in [`RouteHandle::new`] before any
//! program was known, with a `publish_owned_trunk` method to register that
//! placeholder into the (separately added) program registry once a caller had
//! written test data into it. That shape is gone. [`RouteHandle::new`] now
//! builds *no* serving state at all — a `ProgramServing` bundle is created
//! the instant (and only the instant) [`RouteHandle::publish_program`] is
//! called for that [`ProgramId`], exactly mirroring
//! `media_plane::IngestDriver` minting a `Trunk` the instant it observes
//! `media_plane::SessionEvent::NewProgram`.
//!
//! This closes the **publish-or-hang footgun** for good: previously, a
//! producer that wrote directly into the placeholder `Trunk` but forgot to
//! publish it left every request blocking on
//! `ProgramResolution::NotYetAnnounced` forever — a hang, not an error
//! (issue #805 task 2 caught exactly this bug twice, in both of that era's
//! production writers). That is now structurally impossible: there is no
//! `Trunk`/`HlsOrigin`/`DashState` to write into, resolvably or not, until
//! [`RouteHandle::publish_program`] creates one. A test or plugin that wants
//! to drive a program's serving state directly (rather than through a real
//! `media_plane::IngestDriver`) calls [`RouteHandle::publish_new_program`],
//! which mints a `Trunk` sized like this route's own configured ring
//! capacities and publishes it in one step — there is no way to get a
//! `Trunk` handle back from this type without it already being registered.
//!
//! # MPTS addressing (issue #805 task 6 — decided: documented, not implemented)
//!
//! With per-program serving state in place, one `RouteHandle`/one HTTP route
//! can genuinely serve several programs (several call sites already
//! exercise this — see `two_programs_resolve_independently_to_different_trunks`/
//! `two_programs_on_one_route_segment_independently`/
//! `two_programs_serve_distinct_media`). What is **not** wired up
//! is a way for an HTTP request to *select* a non-default program: every
//! egress call site in this crate (`crate::http::resolve_route_program`,
//! `crate::output::hls`/`dash`/`ll_dash`, `crate::origin::resource`)
//! resolves the fixed `SPTS_PROGRAM_ID` — a request with no program
//! selector at all resolves to it exactly as before, and there is currently
//! no *other* selector a request can carry. Three ways to add one, in
//! ascending order of both flexibility and implementation cost:
//!
//! 1. **A URL path segment** (e.g. `/{stream}/program/{n}/media.m3u8`) — the
//!    most RESTful option and the easiest to cache/proxy correctly (the
//!    program identity is part of the resource's own address), but it changes
//!    every existing URL shape and needs a routing change in every output
//!    module plus the shared resource route.
//! 2. **A query parameter** (e.g. `?program=2`) — additive: every existing
//!    URL keeps working unchanged (no query parameter == `SPTS_PROGRAM_ID`),
//!    and it slots into the existing `Query<..>` extractors
//!    (`crate::output::hls::BlockingReloadQuery` already does this for
//!    blocking-reload parameters). The natural "MVP" choice.
//! 3. **A config-declared per-program route** — `crate::config::Route` grows
//!    a second name/output set bound to a specific non-default `ProgramId` on
//!    the same input, so an MPTS route's second program gets its own
//!    first-class `{stream-name}` entry (and therefore its own URL namespace)
//!    rather than being a variant of the first program's. Most explicit, but
//!    it means the operator must already know an MPTS input's program
//!    numbers at config time (from an EPG/PMT dump, e.g.), which a query
//!    parameter or path segment does not require.
//!
//! **Recommendation:** option 2 (query parameter) first — it is additive, it
//! reuses the extractor pattern this crate already has, and it does not
//! require an operator to know a stream's program numbers before the route
//! exists (unlike option 3), nor a routing rewrite across every output module
//! (unlike option 1). Option 1 or 3 can still be layered in later without
//! contradicting it (a query parameter and a path segment are not mutually
//! exclusive; a config-declared route could simply pre-select one via the
//! same query mechanism internally).
//!
//! The catch-up output (`crate::output::catchup`) takes option 2 already:
//! its `program` query parameter selects the program whose own DVR archive
//! it reads, since every program of a route records into its own archive
//! (`crate::dvr`, issue #3950).
//!
//! # Known gap: `NotYetAnnounced` is derived from "the registry is empty"
//!
//! `RouteHandle::resolve_program`'s `ProgramResolution::NotYetAnnounced`
//! vs. `ProgramResolution::NotFound` split (see that enum's own doc) is
//! computed from whether *any* program has been published yet, because that
//! is all this registry knows — it has no visibility into what the transport
//! itself has promised. On an MPTS route where program 1 has already been
//! minted and published but program 2 has not yet appeared (its PAT entry
//! exists but its PMT hasn't arrived, e.g.), resolving program 2 today returns
//! `ProgramResolution::NotFound` — a permanent 404 — when it arguably should
//! be `ProgramResolution::NotYetAnnounced` (a program the transport has
//! already promised, just not fully announced yet). Fixing this needs the
//! registry (or its caller) to know the transport's own promised program set
//! (e.g. the PAT's program list), not just which `Trunk`s have actually been
//! minted — out of scope here, recorded so a future MPTS-addressing task
//! does not have to rediscover it.

#[cfg(all(test, feature = "whip", feature = "whep"))]
mod tests;

mod recording;

use parking_lot::{Mutex, RwLock};
use recording::{ArchiveFaults, ArchiveUse};
use std::collections::{BTreeMap, HashMap};
use std::num::NonZeroUsize;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Weak};
use std::time::Duration;

/// Distinct playlist renders each HLS origin caches per stamp.
const HLS_CACHED_RENDERS: usize = 16;
/// Superseded init segments the HLS origin keeps resolvable by their versioned name.
const HLS_INIT_HISTORY: usize = 8;
/// Largest per-segment frame rate, in millihertz, the HLS origin advertises in `FRAME-RATE`.
const HLS_MAX_FRAME_RATE_MILLIHERTZ: u32 = 300_000;

static LAST_INSTANCE: AtomicU64 = AtomicU64::new(0);

/// A token that differs for every origin built in this process and across
/// restarts: the wall clock in milliseconds, forced strictly above the previous
/// token handed out.
pub(crate) fn next_instance_token() -> u64 {
    let now_ms = u64::try_from(jiff::Timestamp::now().as_millisecond()).unwrap_or(0);
    let mut previous = LAST_INSTANCE.load(Ordering::Relaxed);
    loop {
        let token = now_ms.max(previous.saturating_add(1));
        match LAST_INSTANCE.compare_exchange_weak(
            previous,
            token,
            Ordering::AcqRel,
            Ordering::Relaxed,
        ) {
            Ok(_) => return token,
            Err(actual) => previous = actual,
        }
    }
}
#[cfg(all(test, feature = "whip", feature = "whep"))]
use broadcast_core::ids::TrackId;

use broadcast_core::stage;
use bytes::Bytes;
use hls_runtime::server::{HlsOrigin, HlsOriginConfig};
use media_plane::trunk::{PartEntry, SegmentCursor, SegmentEntry, SegmentWriter, TrunkConfig};
use media_plane::{ProgramId, Trunk};
use transmux::Container;
use transmux::TrackSpec;

use dvr_runtime::fs::RecorderSlot;
use dvr_runtime::lifecycle::FlushCause;

/// Default for [`RouteHandle::with_max_concurrent_warms`].
pub const DEFAULT_MAX_CONCURRENT_WARMS: usize = 8;

/// [`RouteConfig`]'s default advertised-window depth (segments), and so the
/// default segment capacity of every trunk a route builds.
pub const DEFAULT_WINDOW_SEGMENTS: usize = 8;

/// Default part target duration.
const DEFAULT_PART_TARGET: Duration = Duration::from_millis(250);

/// Track id of the first sibling audio origin: id 1 is the video track.
const SIBLING_TRACK_ID_BASE: usize = 2;

/// [`RouteHandle::name`]'s value until [`RouteHandle::with_name`] sets a real
/// one — matches `crate::origin::mod`'s own `"unknown"` fallback token for an
/// unrecognized route in its HTTP-path metrics labelling, so a route driven
/// directly (skipping `crate::Server`, e.g. a bare unit
/// test) still labels its own metrics with a clearly-synthetic, never-blank
/// value rather than an empty string.
const DEFAULT_ROUTE_NAME: &str = "unknown";

/// The input kind a route reports in the damage metric before it states its
/// own (see [`RouteHandle::input_kind`]): a fixed token, so the label's
/// cardinality stays bounded by the input set, never by a URL.
pub const DEFAULT_INPUT_KIND: &str = "unknown";

/// The [`ProgramId`] every single-program-route (SPTS) publishes its `Trunk`
/// under in [`RouteHandle`]'s registry (issue #805 task 2) — every
/// driver-backed route (all nine input kinds, via
/// [`crate::source::report_driver_progress`]) publishes here, so egress
/// resolves every route uniformly through [`RouteHandle::resolve_program`].
///
/// A single named constant rather than a bare `ProgramId::new(0)` scattered across
/// call sites: this is the SPTS default. Resolving a request to a
/// *non-default* program (MPTS: N programs on one route) is the addressing
/// question this module's own doc records the options for (issue #805 task
/// 6) — when a selector is added, this constant becomes just the fallback a
/// request with no explicit program selector resolves to, not something
/// every call site independently hardcodes.
pub(crate) const SPTS_PROGRAM_ID: ProgramId = ProgramId::new(0);

/// This route's ingest health — distinct from
/// [`media_plane::ingress::HealthState`] (generic over one session's own
/// connector error type); this is the homogeneous "is *this route*
/// currently serving live media" status `crate::origin::readyz` and
/// `crate::prometheus::ROUTE_UP` need, regardless of which connector feeds
/// it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum HealthState {
    /// Not yet connected (or reconnecting for the first time this process).
    Connecting,
    /// Connected and actively producing media.
    Live,
    /// Lost its connection/ingest and is retrying with backoff. Transient by
    /// definition — a failure that cannot resolve itself becomes
    /// [`HealthState::Failed`] instead; see
    /// `crate::origin::supervisor::supervise_driver`.
    Reconnecting,
    /// Stopped retrying because the failure cannot resolve itself: repeated
    /// RTSP authentication rejections (a wrong password never becomes right)
    /// or a `404` on DESCRIBE (a wrong path never appears). Issue #957 — the
    /// supervisor previously retried these forever, so an operator typo
    /// produced an endless warn-level loop instead of a visible failure.
    ///
    /// Surfaced through the admin API's route status, so it is diagnosable
    /// without reading logs.
    Failed,
    /// The source finished cleanly and will not produce more media (an HLS
    /// playlist that reached `#EXT-X-ENDLIST`, a static DASH/Smooth manifest).
    /// The route keeps serving what it published and is not reconnected —
    /// re-pulling a finite source only repeats the same content.
    Ended,
}

impl HealthState {
    /// Whether the route has media to serve: still being produced
    /// ([`HealthState::Live`]) or finished and retained ([`HealthState::Ended`]).
    pub fn is_serving(&self) -> bool {
        matches!(self, HealthState::Live | HealthState::Ended)
    }

    /// The spec/field-enum label (workspace #204 convention).
    pub fn name(&self) -> &'static str {
        match self {
            HealthState::Connecting => "connecting",
            HealthState::Live => "live",
            HealthState::Reconnecting => "reconnecting",
            HealthState::Failed => "failed",
            HealthState::Ended => "ended",
        }
    }
}

broadcast_core::impl_spec_display!(HealthState);

use media_plane::segmenter::program::TsHlsIdrStatus;

/// The outcome of resolving one [`ProgramId`] against a route's
/// [`RouteHandle::resolve_program`] registry.
///
/// Deliberately **not** an `Option<Arc<ProgramServing>>`: a bare `Option` can
/// only say "here it is" or "no" — it cannot distinguish two `None`-shaped
/// situations that need opposite egress treatment. "No program has been
/// announced on this route at all yet" (ingest may still be dialing/
/// connecting/negotiating — a **transient** condition) and "this route has at
/// least one live program, but not the one that was asked for" (a
/// **permanent** condition — the requested [`ProgramId`] will not spring into
/// existence later) look identical as `None`, but the first should make a
/// caller wait or answer not-ready (exactly
/// [`media_plane::EgressResponse::Await`]'s own case), while the second is a
/// genuine 404. Collapsing them would make an ordinary SPTS route mid-connect
/// indistinguishable from a client misaddressing an MPTS program that will
/// never exist on this route. (See this module's own doc for the one known
/// gap in this split: it cannot yet distinguish "MPTS program not minted yet"
/// from "this program will never exist".)
///
/// Not given a `name()`/`Display` under the workspace's #204 spec/field-enum
/// label convention: like [`media_plane::EgressResponse`] (whose module doc
/// gives the same rationale, and whose crate's `workspace-guards/tests/guards/label.rs`
/// skip-list names it for exactly this reason), this is a **data-carrying**
/// control-flow ADT — [`ProgramResolution::Found`] carries the resolved
/// [`ProgramServing`] bundle itself — not a static token decoded from a cited
/// spec; a caller already matches the typed variant instead of formatting a
/// label. `multimux` has no `workspace-guards/tests/guards/label.rs` drift-guard of its own
/// yet (unlike every sibling crate) to enforce or record that exemption
/// mechanically — see this task's own report.
///
/// Read by every migrated egress call site (`crate::output::hls`/`dash`/
/// `ll_dash`, `crate::origin::resource`, via
/// `crate::http::resolve_route_program`): `Found` resolves and serves;
/// `NotYetAnnounced` is a wait/`503`-style "not ready"; `NotFound` is a
/// genuine `404` — see each call site for how it maps these.
#[non_exhaustive]
pub(crate) enum ProgramResolution {
    /// `program` is registered; here is its serving bundle.
    Found(Arc<ProgramServing>),
    /// No program has been announced on this route at all yet. Not a 404 —
    /// see this type's own doc for why a caller should treat this as
    /// "not ready", not "will never exist".
    NotYetAnnounced,
    /// At least one program is registered on this route, but not `program`.
    /// Unlike [`ProgramResolution::NotYetAnnounced`], this is a genuine,
    /// permanent 404: the route is live and simply does not carry the
    /// requested [`ProgramId`].
    NotFound,
}

use dash_runtime::server::DashWindowSegment;

/// The MPEG-2 `program_number` `trunk`'s tracks were declared under, if any.
fn program_number_of(trunk: &Trunk) -> Option<u16> {
    trunk
        .tracks()
        .iter()
        .find_map(|track| track.program_number)
        .map(|program_number| program_number.value())
}

/// What a program's successor needs of it to continue its numbering and timeline: the next media
/// sequence number, the discontinuity sequence of its newest segment, its epoch, its init segment
/// and where its DASH Periods stand. Taken from
/// the live [`ProgramServing`] on a reconnect, or from the route this one replaces
/// ([`RouteHandle::continue_from`]).
#[derive(Clone)]
pub(crate) struct ProgramContinuation {
    tail: hls_runtime::server::OriginTail,
    epoch: dash_runtime::server::PresentationEpoch,
    /// The predecessor's current init segment.
    init: Option<Bytes>,
    /// The predecessor's DASH Period position after its last segment.
    period: dash_runtime::server::PeriodCursor,
    /// The predecessor's DASH window, its own segments and any it still lists of earlier ones.
    window: Vec<DashWindowSegment>,
    /// The programs that cut the segments of `window`, which keep serving them.
    servings: Vec<RetainedServing>,
}

impl ProgramContinuation {
    /// Let go of the replaced media, keeping the numbering and timeline.
    fn release_media(&mut self) {
        self.window.clear();
        self.servings.clear();
    }
}

/// A replaced program that keeps serving what it published until no window
/// lists it, and no longer than `until`.
#[derive(Clone)]
struct RetainedServing {
    serving: Weak<ProgramServing>,
    /// What keeps the program alive. `None` once the holder was itself
    /// replaced: its successor holds the program from then on, and a request
    /// still in flight on the holder finds it through `serving`.
    kept: Option<Arc<ProgramServing>>,
    /// When the program is freed even if nothing replaced its segments in the
    /// window; see [`ProgramServing::retention`].
    until: Option<tokio::time::Instant>,
}

impl RetainedServing {
    fn expired(&self, now: tokio::time::Instant) -> bool {
        self.until.is_some_and(|until| until <= now)
    }
}

/// Why [`RouteHandle::add_segment`] could not publish a segment.
#[derive(Debug, thiserror::Error, Clone)]
#[non_exhaustive]
pub enum AddSegmentError {
    /// No program with this id has been published on the route yet.
    #[error("program not published yet")]
    ProgramNotPublished,
    /// The program's Trunk segment writer is held by a running ProgramSegmenter.
    #[error("segment writer unavailable (held by a running ProgramSegmenter)")]
    WriterUnavailable,
    /// The Trunk refused the segment (would stall a DVR pin, or non-monotonic number).
    #[error(transparent)]
    Publish(#[from] media_plane::trunk::TryPublishSegmentError),
}

/// One program's complete serving state: its `Trunk`, the sans-IO
/// [`HlsOrigin`] built over it, and the [`DashState`] window drained from
/// it — grouped in one struct (rather than three parallel
/// `ProgramId`-keyed maps that could disagree with each other about which
/// `Trunk` a given program's `ll_hls`/`dash` are actually bound to) because
/// they are always created, read, and replaced together: see
/// [`RouteHandle::publish_program`], the only place one of these is built.
///
/// `pub(crate)`: read by `crate::http::resolve_route_program` (the one place
/// every egress call site resolves one of these from a `RouteHandle`) and by
/// this crate's own tests; never named outside this crate.
pub(crate) struct ProgramServing {
    trunk: Arc<Trunk>,
    ll_hls: Arc<HlsOrigin>,
    dash: dash_runtime::server::DashState,
    /// The `Trunk` segment drain that feeds [`Self::dash`].
    dash_cursor: Mutex<SegmentCursor>,
    /// Segments with SCTE-35 `emsg` boxes spliced in, shared by every request.
    pub(crate) spliced: crate::origin::resource::SplicedSegments,
    /// The Smooth origin over this program, with the plan and fragments it has
    /// cached; built by the first Smooth request.
    pub(crate) smooth: std::sync::OnceLock<Arc<crate::output::smooth::SmoothServing>>,
    /// The route's bound on concurrent [`ServedEgress::prepare`](media_plane::egress::ServedEgress::prepare)
    /// runs on the blocking pool, shared by every egress of the route.
    warms: Arc<tokio::sync::Semaphore>,
    /// Test probe: MPD renders actually performed (cache misses).
    #[cfg(all(test, feature = "whip", feature = "whep"))]
    pub(crate) mpd_renders: std::sync::atomic::AtomicUsize,
    /// Whether the program has muxable media now. Cleared when the source
    /// drops every muxable track; the specs and segments already published
    /// are unaffected.
    tracks_active: std::sync::atomic::AtomicBool,
    /// This program's route name — labels the DVR-failure metric recorded when
    /// a panic during persist stops recording for this program (I1).
    route_name: String,
    /// Test-only (I1): when set, the next `poll_dvr_blocking` persist panics,
    /// so the fail-closed path can be exercised without a real DVR bug.
    #[cfg(all(test, feature = "whip", feature = "whep"))]
    panic_on_persist: std::sync::atomic::AtomicBool,
    /// Test-only: runs once inside the next `poll_dvr_blocking`, right after
    /// it read the queued init generations, to interleave a `set_init_from`.
    #[cfg(all(test, feature = "whip", feature = "whep"))]
    after_init_snapshot: Mutex<Option<Box<dyn FnOnce() + Send>>>,
    /// Test-only: how many of the next polls fail before touching the
    /// recorder, as a failed store would.
    #[cfg(all(test, feature = "whip", feature = "whep"))]
    fail_next_polls: std::sync::atomic::AtomicU32,
    /// Test-only: how many of the next recorder creates are refused as if the
    /// archive directory were locked.
    #[cfg(all(test, feature = "whip", feature = "whep"))]
    refuse_next_starts: std::sync::atomic::AtomicU32,
    /// The id the route registers this program under.
    program: ProgramId,
    /// The MPEG-2 `program_number` this program's tracks were declared
    /// under; `None` on a non-TS source.
    program_number: Option<u16>,
    /// Which archive of the route this program records into (issue #3950):
    /// `Unnamed` or `Withheld` for a program that is not recorded. Changes once, from the
    /// default archive to `<route>@<program_number>`, when an input without
    /// `dvb_service_id` turns out to carry several programs
    /// ([`Self::move_archive`]).
    archive: Mutex<ArchiveUse>,
    /// The archive this program moves to, taken over at its next archive
    /// poll.
    dvr_moving: Mutex<Option<ArchiveMove>>,
    /// DVR durable segment archive (issue #746): this program's recorder
    /// slot, `None` when the program is not recorded. Driven by
    /// [`Self::poll_dvr`] on the blocking pool.
    dvr: Mutex<Option<RecorderSlot>>,
    /// What the ingest side hands this program's recorder (init changes and
    /// the TS bytes its EIT programme is tracked from), queued without
    /// waiting for a poll; `None` when the program is not recorded.
    dvr_feed: Option<dvr_runtime::RecorderFeed>,
    /// How many final polls this program's recorder gets when it ends.
    dvr_final_polls: u8,
    /// The monotonic clock the recorder's period age is measured on.
    dvr_clock: crate::clock::SystemHostClock,
    /// The faults of the route's archives, where a recorder that cannot be
    /// created is reported.
    archive_faults: Arc<ArchiveFaults>,
    /// Whether `dvr` still holds a recorder; cleared when a persist panic
    /// drops it.
    dvr_recording: std::sync::atomic::AtomicBool,
    /// The program this one replaced on a reconnect, until the first persist
    /// of this program's recorder has flushed the segments it had closed but
    /// not yet archived (see [`Self::flush_predecessor`]).
    predecessor: Mutex<Option<Arc<ProgramServing>>>,
    /// The replaced programs whose segments this program's DASH window still lists: they keep
    /// serving those segments and their init segments until the segments age out of the window
    /// (see [`Self::dash_window_segments`]), and at most for [`Self::retention`].
    retained: Mutex<Vec<RetainedServing>>,
    /// Frees the entries of `retained` whose time is up; see
    /// [`Self::release_retained_in_time`].
    retained_timer: Mutex<Option<tokio_util::task::AbortOnDropHandle<()>>>,
    /// How many entries of `retained` ran out of time while still listed: each
    /// changes the MPD without a publish.
    retained_expiries: AtomicU64,
    /// Lazily-acquired write handle for [`RouteHandle::add_segment`]/
    /// [`RouteHandle::add_part`] (this crate's own direct-`Trunk`-write test
    /// helpers, standing in for a real `crate::source::segment::ProgramSegmenter`).
    /// `None` until the first such call — **not** acquired eagerly at
    /// publish time, because a driver-backed program's segment writer is
    /// taken by its own real `ProgramSegmenter` immediately after
    /// `crate::source::report_driver_progress` publishes it
    /// (`crate::source::segment::drive_program_segmenters`, the very next
    /// call in the same iteration); grabbing it here first would starve that
    /// real segmenter of the one live segment/part writer a `Trunk` hands
    /// out (`media_plane::Trunk::segment_writer` returns `None` while a
    /// previously-issued writer is still alive). A program driven by a real segmenter never calls
    /// [`RouteHandle::add_segment`]/[`add_part`](RouteHandle::add_part), so
    /// the two writers never actually contend in practice.
    segment_writer: Mutex<Option<SegmentWriter>>,
    /// Cumulative nanoseconds of segment duration published so far via
    /// [`RouteHandle::add_segment`] — the only honest source for
    /// [`media_plane::trunk::SegmentEntry::timeline_position`] a test writing
    /// straight through it has (it never itself computes an
    /// absolute-timeline position). Independent per program, since each
    /// program's own timeline starts at zero.
    next_timeline_ns: AtomicU64,
    /// Sibling audio renditions (issue #1428 slice 2b).
    pub(crate) audio_rendition_servings: Vec<AudioServing>,
    /// Segments with one track taken out, for the DASH viewers.
    pub(crate) track_segments: crate::origin::track::TrackSegments,
    /// Sibling WebVTT subtitle renditions, declared once the stream shows its
    /// teletext subtitle pages (issue #1428).
    subtitle_servings: Mutex<Vec<SubtitleServing>>,
    /// What a sibling origin needs to match this program's primary.
    sibling_params: SiblingParams,
}

/// The primary origin's settings every sibling origin repeats.
#[derive(Clone)]
struct SiblingParams {
    target_duration: Duration,
    part_target: Duration,
    window_segments: NonZeroUsize,
    continuation: hls_runtime::server::HlsContinuation,
    program_date_time: crate::config::ProgramDateTimeSource,
    hold_cold_playlist: bool,
    dated_from: hls_runtime::server::ArrivalAnchor,
}

pub(crate) use crate::defaults::MAX_SUBTITLE_RENDITIONS;

/// First `track_id` embedded in the segment filenames of a subtitle sibling
/// (slot `n` uses `SUBTITLE_TRACK_BASE + n`), clear of the primary's and the
/// audio siblings' ids.
const SUBTITLE_TRACK_BASE: u32 = 1000;

/// One WebVTT subtitle rendition served from its own sibling `Trunk` and
/// `HlsOrigin` (issue #1428).
#[derive(Clone)]
pub struct SubtitleServing {
    /// The subtitle rendition declaration rendered into the master playlist.
    pub decl: hls_runtime::server::SubtitleRenditionDecl,
    /// Stable identity of this rendition across reloads.
    pub identity: String,
    /// The track id carried in this rendition's init, part and segment filenames.
    pub track_id: broadcast_core::ids::TrackId,
    /// The sibling trunk holding this rendition's parts and segments.
    pub trunk: std::sync::Arc<Trunk>,
    /// The origin that renders this rendition's media playlist.
    pub origin: std::sync::Arc<hls_runtime::server::HlsOrigin>,
}

/// One separate audio rendition served from its own sibling `Trunk`/`HlsOrigin`
/// (issue #1428 slice 2b). `track_id` is the value embedded in the
/// rendition's init/segment/part filenames, so the shared resource route can
/// pick the right origin.
#[derive(Clone)]
pub struct AudioServing {
    /// The audio rendition declaration rendered into the master playlist.
    pub decl: hls_runtime::server::AudioRenditionDecl,
    /// The track id carried in this rendition's init, part and segment filenames.
    pub track_id: broadcast_core::ids::TrackId,
    /// The sibling trunk holding this rendition's parts and segments.
    pub trunk: std::sync::Arc<Trunk>,
    /// The origin that renders this rendition's media playlist.
    pub origin: std::sync::Arc<hls_runtime::server::HlsOrigin>,
}

/// Wire rendition-report siblings (RFC 8216bis §4.4.5.4): every origin
/// reports every OTHER rendition's live edge. `others` are the siblings of the
/// primary, each with its media playlist URI.
fn wire_rendition_siblings(primary: &Arc<HlsOrigin>, others: &[(Arc<HlsOrigin>, String)]) {
    use hls_runtime::server::RenditionSibling;
    let mut entries: Vec<(Arc<HlsOrigin>, String)> = Vec::with_capacity(others.len() + 1);
    entries.push((
        Arc::clone(primary),
        crate::output::hls::DEFAULT_PLAYLIST_NAME.to_string(),
    ));
    entries.extend(others.iter().cloned());
    for (origin, self_uri) in &entries {
        let siblings: Vec<RenditionSibling> = entries
            .iter()
            .filter(|(_, uri)| uri != self_uri)
            .map(|(o, uri)| RenditionSibling {
                origin: Arc::downgrade(o),
                playlist_uri: uri.clone(),
            })
            .collect();
        origin.set_rendition_siblings(siblings);
    }
}

impl ProgramServing {
    /// The program's DASH origin state.
    pub(crate) fn dash_state(&self) -> &dash_runtime::server::DashState {
        &self.dash
    }

    /// `render`'s MPD for `flavour`, computed once per
    /// [`MpdStamp`](dash_runtime::server::MpdStamp): a concurrent request
    /// waits for the one render rather than repeating it, and no lock is held
    /// across a render.
    pub(crate) fn cached_mpd(
        &self,
        flavour: dash_runtime::server::DashFlavour,
        render: impl FnOnce() -> Option<String>,
    ) -> Option<String> {
        self.release_expired();
        let stamp = dash_runtime::server::MpdStamp::of(
            &self.dash,
            self.trunk.generation(),
            self.ll_hls
                .render_epoch()
                .wrapping_add(self.retained_expiries.load(Ordering::SeqCst)),
        );
        self.dash.cached_mpd(&stamp, flavour, || {
            #[cfg(all(test, feature = "whip", feature = "whep"))]
            self.mpd_renders
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            render()
        })
    }

    /// Build a fresh bundle over `trunk`: the [`HlsOrigin`] and
    /// [`DashState`] every egress call site reads, both bound to `trunk` from
    /// construction, plus an optional DVR recorder if `dvr_config` is
    /// provided. The one and only place either is created — see
    /// [`RouteHandle::publish_program`].
    ///
    /// `previous` is the program this one continues (a reconnect, or the route a reload
    /// replaced). Its last init segment seeds the origin's first init generation before any
    /// segment is cut, and its DASH Period carries on: a byte-identical init stays in that
    /// generation and Period, a different one opens the next of each at this program's first
    /// segment (see [`PeriodCursor`]).
    fn build_audio_siblings(
        route: &RouteHandle,
        params: &SiblingParams,
        decls: &[hls_runtime::server::AudioRenditionDecl],
    ) -> Result<
        (Vec<AudioServing>, Vec<Arc<hls_runtime::server::HlsOrigin>>),
        hls_runtime::server::HlsOriginBuildError,
    > {
        let mut servings = Vec::with_capacity(decls.len());
        let mut origins = Vec::with_capacity(decls.len());
        for (idx, decl) in decls.iter().enumerate() {
            let trunk = Arc::new(Trunk::new(route.trunk_config));
            let track_id = broadcast_core::ids::TrackId::new(
                u32::try_from(idx + SIBLING_TRACK_ID_BASE).unwrap_or(u32::MAX),
            );
            let config = Self::base_hls_config(params, Arc::clone(&trunk), Container::Fmp4)
                .with_playlist_uri(decl.uri.clone());
            let origin = Arc::new(HlsOrigin::new(config)?);
            origins.push(Arc::clone(&origin));
            servings.push(AudioServing {
                decl: decl.clone(),
                track_id,
                trunk: Arc::clone(&trunk),
                origin,
            });
        }
        Ok((servings, origins))
    }

    fn build_dvr_slot(
        route: &RouteHandle,
        params: &SiblingParams,
        program: ProgramId,
        archive: ArchiveUse,
        previous: Option<&ProgramContinuation>,
        trunk: &Arc<Trunk>,
    ) -> (
        Option<dvr_runtime::fs::RecorderSlot>,
        Option<dvr_runtime::RecorderFeed>,
        u8,
    ) {
        let route_name = route.name.as_str();
        let dvr_config = route.dvr_config().cloned();
        if dvr_config.is_some() && archive == ArchiveUse::Unnamed {
            tracing::warn!(
                route = %route_name,
                ?program,
                "DVR: this program has no program_number to name its archive by; not recorded"
            );
        }
        let recorded = dvr_config.as_ref().zip(archive.recorded());
        let described = recorded.and_then(|(cfg, archive)| {
            describe_archive(
                cfg,
                route_name,
                archive,
                route.container,
                params.target_duration,
                params.continuation.media_sequence_offset(),
            )
            .map(|(name, config)| (cfg.archive_root.clone(), name, config, cfg.lock_retry()))
        });
        let final_polls = dvr_config
            .as_ref()
            .map_or(crate::dvr::DEFAULT_FINAL_POLL_ATTEMPTS, |config| {
                config.final_poll_attempts
            });
        let feed = described.as_ref().map(|(_, _, config, _)| {
            let feed =
                dvr_runtime::RecorderFeed::new(config.programme_service, config.max_queued_inits);
            if let Some(init) = previous.and_then(|p| p.init.clone()) {
                feed.on_init(media_plane::ids::SegmentSeq::new(0), init);
            }
            feed
        });
        let slot = described
            .zip(feed.clone())
            .map(|((root, name, config, lock_retry), feed)| {
                RecorderSlot::new(
                    std::path::Path::new(&root),
                    name,
                    config,
                    trunk,
                    feed,
                    lock_retry,
                )
            });
        (slot, feed, final_polls)
    }

    fn base_hls_config(
        params: &SiblingParams,
        trunk: Arc<Trunk>,
        container: Container,
    ) -> HlsOriginConfig {
        let mut config = HlsOriginConfig::for_profile(
            broadcast_core::Profile::Headend,
            trunk,
            params.target_duration,
            params.window_segments,
            next_instance_token(),
            isobmff::Limits::for_profile(broadcast_core::Profile::Server),
        )
        .with_max_cached_renders(HLS_CACHED_RENDERS)
        .with_init_history(HLS_INIT_HISTORY)
        .with_max_frame_rate_millihertz(HLS_MAX_FRAME_RATE_MILLIHERTZ)
        .with_container(container)
        .with_continuation(params.continuation)
        .with_hold_cold_playlist(params.hold_cold_playlist);
        if params.program_date_time == crate::config::ProgramDateTimeSource::Arrival {
            let now = Arc::new(|| jiff::Timestamp::now().as_millisecond());
            config = config
                .with_program_date_time_arrival(now)
                .with_arrival_anchor(params.dated_from.clone());
        }
        if matches!(container, Container::Fmp4 | Container::WebVtt) {
            config = config.with_low_latency(params.part_target);
        }
        config
    }

    fn new(
        program: ProgramId,
        program_number: Option<u16>,
        archive: ArchiveUse,
        trunk: Arc<Trunk>,
        route: &RouteHandle,
        epoch: dash_runtime::server::PresentationEpoch,
        hls_continuation: hls_runtime::server::HlsContinuation,
        previous: Option<&ProgramContinuation>,
    ) -> Result<Arc<Self>, hls_runtime::server::HlsOriginBuildError> {
        let target_duration = route.target_duration;
        let part_target = route.part_target;
        let window_segments = route.window_segments_cap;
        let container = route.container;
        let route_name = route.name.as_str();
        let program_date_time = route.program_date_time;
        let declared_bandwidth_bps = route.declared_bandwidth_bps;
        let audio_renditions = &route.audio_renditions;
        let closed_caption_overrides = &route.closed_caption_overrides;
        let split_audio = !route.audio_rendition_sources.is_empty();
        let hold_cold_playlist = route.hold_cold_playlist;
        let warms = Arc::clone(&route.warms);
        let params = SiblingParams {
            target_duration,
            part_target,
            window_segments,
            continuation: hls_continuation,
            program_date_time,
            hold_cold_playlist,
            dated_from: Default::default(),
        };
        let mut builder = Self::base_hls_config(&params, Arc::clone(&trunk), container);
        if let Some(declared) = declared_bandwidth_bps {
            builder = builder.with_declared_bandwidth_bps(declared);
        }
        if !audio_renditions.is_empty() {
            builder = builder.with_audio_renditions(audio_renditions.clone());
        }
        if !closed_caption_overrides.is_empty() {
            builder = builder.with_closed_caption_overrides(closed_caption_overrides.clone());
        }
        builder = builder.with_playlist_uri(crate::output::hls::DEFAULT_PLAYLIST_NAME);
        // Sibling trunks + origins for the split audio renditions (issue #1428
        // slice 2b). Each carries one audio track's fMP4 and is served by its
        // own `HlsOrigin`; the primary trunk carries the remaining (video)
        // tracks.
        let sibling_decls: &[hls_runtime::server::AudioRenditionDecl] =
            if split_audio { audio_renditions } else { &[] };
        let (audio_servings, sibling_origins) =
            Self::build_audio_siblings(route, &params, sibling_decls)?;

        if !sibling_origins.is_empty() {
            builder = builder.with_audio_sibling_origins(sibling_origins);
        }
        // `build` rejects a non-finite/non-positive target duration, a zero
        // part target and an offset with no room for u32 — all reachable
        // from caller-supplied numbers, so surfaced, never `expect`ed.
        let ll_hls = Arc::new(HlsOrigin::new(builder)?);
        if let Some(init) = previous.and_then(|p| p.init.clone()) {
            ll_hls.set_init(init);
        }

        let audio_entries: Vec<(Arc<HlsOrigin>, String)> = audio_servings
            .iter()
            .map(|a| (Arc::clone(&a.origin), a.decl.uri.clone()))
            .collect();
        wire_rendition_siblings(&ll_hls, &audio_entries);

        let period = previous.map_or_else(dash_runtime::server::PeriodCursor::default, |p| {
            p.period.continued(epoch.seq_offset.saturating_add(1))
        });
        let dash_cursor = trunk.subscribe_segments();
        let dash = dash_runtime::server::DashState::new(
            window_segments,
            epoch,
            period,
            ll_hls.instance(),
            previous.map_or(&[][..], |p| p.window.as_slice()),
        );
        if let Some(replaced) = previous
            .and_then(|p| p.servings.last())
            .and_then(|retained| retained.serving.upgrade())
        {
            dash.rates().inherit(replaced.dash.rates());
        }

        let (slot, dvr_feed, dvr_final_polls) =
            Self::build_dvr_slot(route, &params, program, archive, previous, &trunk);

        Ok(Arc::new(ProgramServing {
            warms,
            #[cfg(all(test, feature = "whip", feature = "whep"))]
            mpd_renders: std::sync::atomic::AtomicUsize::new(0),
            trunk,
            ll_hls,
            dash,
            dash_cursor: Mutex::new(dash_cursor),
            spliced: crate::origin::resource::spliced_segments(),
            smooth: std::sync::OnceLock::new(),
            tracks_active: std::sync::atomic::AtomicBool::new(true),
            route_name: route_name.to_string(),
            program,
            program_number,
            archive: Mutex::new(archive),
            dvr_moving: Mutex::new(None),
            #[cfg(all(test, feature = "whip", feature = "whep"))]
            panic_on_persist: std::sync::atomic::AtomicBool::new(false),
            #[cfg(all(test, feature = "whip", feature = "whep"))]
            after_init_snapshot: Mutex::new(None),
            #[cfg(all(test, feature = "whip", feature = "whep"))]
            fail_next_polls: std::sync::atomic::AtomicU32::new(0),
            #[cfg(all(test, feature = "whip", feature = "whep"))]
            refuse_next_starts: std::sync::atomic::AtomicU32::new(0),
            archive_faults: Arc::clone(&route.archive_faults),
            dvr_recording: std::sync::atomic::AtomicBool::new(slot.is_some()),
            dvr_feed,
            dvr_final_polls,
            dvr: Mutex::new(slot),
            dvr_clock: crate::clock::SystemHostClock::new(),
            predecessor: Mutex::new(None),
            retained: Mutex::new(previous.map(|p| p.servings.clone()).unwrap_or_default()),
            retained_timer: Mutex::new(None),
            retained_expiries: AtomicU64::new(0),
            segment_writer: Mutex::new(None),
            next_timeline_ns: AtomicU64::new(epoch.media_start_ns),
            audio_rendition_servings: audio_servings,
            track_segments: Default::default(),
            subtitle_servings: Mutex::new(Vec::new()),
            sibling_params: params,
        }))
    }

    pub(crate) fn warms(&self) -> &tokio::sync::Semaphore {
        &self.warms
    }

    /// This program's `Trunk` — the same `Arc` `crate::http::resolve_route_program`
    /// hands to [`crate::http::resolve_blocking`].
    pub(crate) fn trunk(&self) -> Arc<Trunk> {
        Arc::clone(&self.trunk)
    }

    /// This program's sans-IO LL-HLS origin.
    pub(crate) fn ll_hls(&self) -> Arc<HlsOrigin> {
        Arc::clone(&self.ll_hls)
    }

    fn set_init(&self, bytes: impl Into<Bytes>) {
        let first_seq = self
            .trunk
            .last_closed_segment()
            .unwrap_or(media_plane::ids::SegmentSeq::new(0))
            .saturating_next();
        self.set_init_from(bytes, first_seq);
    }

    fn set_init_from(&self, bytes: impl Into<Bytes>, first_seq: media_plane::ids::SegmentSeq) {
        let bytes = bytes.into();
        if let Some(feed) = &self.dvr_feed {
            feed.on_init(first_seq, bytes.clone());
        }
        self.ll_hls.set_init_from(bytes, first_seq);
    }

    fn dvr_now(&self) -> stage::Instant {
        use crate::clock::HostClock;
        stage::Instant::from_micros(self.dvr_clock.mono_us())
    }

    /// Hold this program's recorder slot as an archive poll does.
    #[cfg(all(test, feature = "whip", feature = "whep"))]
    pub(crate) fn hold_recorder(&self) -> parking_lot::MutexGuard<'_, Option<RecorderSlot>> {
        self.dvr.lock()
    }

    #[cfg(all(test, feature = "whip", feature = "whep"))]
    fn init_log_len(&self) -> usize {
        self.dvr_feed
            .as_ref()
            .map_or(0, dvr_runtime::RecorderFeed::queued_inits)
    }

    /// Stop recording this program for good: nothing more is queued for it.
    fn stop_recording(&self) {
        self.dvr_recording.store(false, Ordering::SeqCst);
        if let Some(feed) = &self.dvr_feed {
            feed.close();
        }
    }

    /// Archive what the predecessor closed but had not archived, then take
    /// its directory lock over when it recorded the same archive: the lock
    /// passes straight to this program's recorder slot and is never released
    /// in between. A predecessor of another archive (this program moved away
    /// from the default archive) is released.
    fn flush_predecessor(&self) {
        let predecessor = self.predecessor.lock().take();
        let Some(handover) = predecessor.and_then(|p| p.finish_recorder()) else {
            return;
        };
        let mut guard = self.dvr.lock();
        let offered = match guard.as_mut() {
            Some(slot) => slot.adopt(handover),
            None => Err(Box::new(handover)),
        };
        match offered {
            Ok(event) => self.record_dvr(std::iter::once(event)),
            Err(handover) => {
                drop(guard);
                self.retire_archive(*handover);
            }
        }
    }

    /// Release an archive no program of this route records any more.
    fn retire_archive(&self, handover: dvr_runtime::fs::Handover) {
        self.record_dvr(std::iter::once(handover.retire_event()));
    }

    /// Log, and count where a metric exists, what the recorder's life decided.
    fn record_dvr(&self, events: impl IntoIterator<Item = dvr_runtime::lifecycle::LifecycleEvent>) {
        for event in events {
            log_lifecycle_event(&self.route_name, &event);
        }
    }

    /// Finish this program's recorder for good: its final polls archive what
    /// it closed but had not archived and close its open period. A flush that
    /// leaves segments unarchived is logged and counted. Returns what the
    /// slot leaves (the archive's lock, for a successor of the same archive).
    fn finish_recorder(&self) -> Option<dvr_runtime::fs::Handover> {
        self.flush_predecessor();
        let slot = self.dvr.lock().take()?;
        self.dvr_moving.lock().take();
        let attempts = self
            .dvr_final_polls
            .saturating_sub(self.injected_failures(&slot));
        let now = self.dvr_now();
        let report = slot.finish_guarded(attempts, now, Some(jiff::Timestamp::now()));
        self.stop_recording();
        self.record_dvr(report.events);
        report.handover
    }

    /// How many of `slot`'s final polls a test made fail.
    #[cfg(all(test, feature = "whip", feature = "whep"))]
    fn injected_failures(&self, slot: &RecorderSlot) -> u8 {
        let waiting = slot.retry_at().is_some();
        let take = |counter: &std::sync::atomic::AtomicU32| {
            counter
                .fetch_update(Ordering::SeqCst, Ordering::SeqCst, |n| n.checked_sub(1))
                .is_ok()
        };
        let mut failed = 0;
        for _ in 0..self.dvr_final_polls {
            if take(&self.fail_next_polls) || (waiting && take(&self.refuse_next_starts)) {
                failed += 1;
            }
        }
        failed
    }

    #[cfg(not(all(test, feature = "whip", feature = "whep")))]
    fn injected_failures(&self, _slot: &RecorderSlot) -> u8 {
        0
    }

    /// Whether the route's shared resource route (which serves the default
    /// program id) serves this program's live resources.
    pub(crate) fn is_default_program(&self) -> bool {
        self.program == SPTS_PROGRAM_ID
    }

    /// The archive this program records into, if any.
    pub(crate) fn archive(&self) -> Option<crate::dvr::ProgramArchive> {
        self.archive.lock().recorded()
    }

    /// The archive this program records into, or would if it could be used.
    fn named_archive(&self) -> Option<crate::dvr::ProgramArchive> {
        self.archive.lock().named()
    }

    /// Whether this program waited for an archive that can be used now. It is
    /// told once: the source is opened again, and the program that follows
    /// this one is recorded.
    fn stop_waiting(&self, faults: &ArchiveFaults) -> bool {
        let mut archive = self.archive.lock();
        let usable = archive.withheld().is_some_and(|a| !faults.blocks(a));
        if usable {
            *archive = ArchiveUse::Unnamed;
        }
        usable
    }

    /// Move this recording program from the default archive to `to`: the
    /// move is queued here (no I/O, so it can run under the programs lock)
    /// with a cursor taken now, so nothing closed from here on is missed, and
    /// the slot moves at the next archive poll, after a final poll of the
    /// current recorder; what was recorded in the default archive stays
    /// there. A program that is not recorded because its archive cannot be used
    /// waits for `to` from now on ([`RouteHandle::retry_archives`]).
    fn move_archive(
        &self,
        to: crate::dvr::ProgramArchive,
        config: &crate::dvr::DvrConfig,
        container: Container,
    ) {
        let mut archive = self.archive.lock();
        if let Some(from) = archive.withheld() {
            if from != to {
                *archive = ArchiveUse::Withheld(to);
            }
            return;
        }
        if *archive == ArchiveUse::Recorded(to) || !self.dvr_recording.load(Ordering::SeqCst) {
            return;
        }
        let Some((name, config)) = describe_archive(
            config,
            &self.route_name,
            to,
            container,
            self.sibling_params.target_duration,
            self.ll_hls.media_sequence_offset(),
        ) else {
            return;
        };
        *self.dvr_moving.lock() = Some(ArchiveMove {
            name,
            config,
            cursor: self.trunk.subscribe_segments(),
        });
        *archive = ArchiveUse::Recorded(to);
    }

    /// Finish this program's recorder and release its archive, pruned to its
    /// retention limits, for a program that no successor continues.
    fn retire_recorder(&self) {
        if let Some(handover) = self.finish_recorder() {
            self.retire_archive(handover);
        }
    }

    pub(crate) fn set_audio_init(&self, index: usize, bytes: impl Into<Bytes>) {
        if let Some(serving) = self.audio_rendition_servings.get(index) {
            serving.origin.set_init(bytes);
        }
    }

    pub(crate) fn audio_servings(&self) -> &[AudioServing] {
        &self.audio_rendition_servings
    }

    /// Before the first segment closes, `Representation@bandwidth` is estimated
    /// from its finished parts.
    pub(crate) fn estimate_rates(&self) {
        let rates = self.dash.rates();
        if rates.is_measured() {
            return;
        }
        let (open, _) = self.latest_progress();
        let parts = self.trunk.parts_in_segment(open);
        let duration = parts.iter().map(|part| part.duration).sum();
        let bytes: Vec<Bytes> = parts.into_iter().map(|part| part.bytes).collect();
        let limits = isobmff::Limits::for_profile(broadcast_core::Profile::Server);
        rates.estimate(&bytes.concat(), duration, &limits);
    }

    pub(crate) fn subtitle_servings(&self) -> Vec<SubtitleServing> {
        self.subtitle_servings.lock().clone()
    }

    pub(crate) fn subtitle_by_track(
        &self,
        track_id: broadcast_core::ids::TrackId,
    ) -> Option<SubtitleServing> {
        self.subtitle_servings
            .lock()
            .iter()
            .find(|s| s.track_id == track_id)
            .cloned()
    }

    /// Builds the sibling `Trunk`/`HlsOrigin` of each declaration (once: a
    /// later call returns the servings already built), points the primary's
    /// master playlist at them and wires rendition reports between every
    /// origin. `None` when a sibling cannot be built or the declarations are
    /// invalid.
    pub(crate) fn declare_subtitles(
        &self,
        decls: &[hls_runtime::server::SubtitleRenditionDecl],
        identities: &[String],
    ) -> Option<Vec<SubtitleServing>> {
        let mut servings = self.subtitle_servings.lock();
        if !servings.is_empty() {
            let declared: Vec<_> = servings.iter().map(|s| &s.identity).collect();
            if declared.iter().copied().ne(identities.iter()) {
                tracing::warn!(
                    route = %self.route_name,
                    "subtitle renditions already declared for this program; keeping them"
                );
            }
            return Some(servings.clone());
        }
        if decls.is_empty()
            || decls.len() > MAX_SUBTITLE_RENDITIONS
            || decls.len() != identities.len()
        {
            return None;
        }
        let params = self.sibling_params.clone();
        let mut built = Vec::with_capacity(decls.len());
        for (slot, (decl, identity)) in decls.iter().zip(identities).enumerate() {
            let trunk = Trunk::new(crate::source::live_trunk_config(params.window_segments));
            let builder =
                ProgramServing::base_hls_config(&params, Arc::clone(&trunk), Container::WebVtt)
                    .with_playlist_uri(decl.uri.clone());
            let origin = match HlsOrigin::new(builder) {
                Ok(origin) => Arc::new(origin),
                Err(error) => {
                    tracing::warn!(%error, "subtitle rendition origin build failed");
                    return None;
                }
            };
            let slot_id = u32::try_from(slot).unwrap_or(u32::MAX);
            built.push(SubtitleServing {
                decl: decl.clone(),
                identity: identity.clone(),
                track_id: broadcast_core::ids::TrackId::new(
                    SUBTITLE_TRACK_BASE.saturating_add(slot_id),
                ),
                trunk,
                origin,
            });
        }
        if let Err(error) = self.ll_hls.set_subtitle_renditions(decls.to_vec()) {
            tracing::warn!(%error, "subtitle renditions rejected by the master playlist");
            return None;
        }
        let mut others: Vec<(Arc<HlsOrigin>, String)> = self
            .audio_rendition_servings
            .iter()
            .map(|a| (Arc::clone(&a.origin), a.decl.uri.clone()))
            .collect();
        others.extend(
            built
                .iter()
                .map(|s| (Arc::clone(&s.origin), s.decl.uri.clone())),
        );
        wire_rendition_siblings(&self.ll_hls, &others);
        *servings = built.clone();
        Some(built)
    }

    pub(crate) fn audio_by_track(
        &self,
        track_id: broadcast_core::ids::TrackId,
    ) -> Option<&AudioServing> {
        self.audio_rendition_servings
            .iter()
            .find(|s| s.track_id == track_id)
    }

    pub(crate) fn init_bytes(&self) -> Option<Bytes> {
        self.ll_hls.init_bytes()
    }

    fn set_track_specs(
        &self,
        specs: Vec<TrackSpec>,
        mapped: &[(usize, TrackSpec)],
        first_segment: Option<media_plane::ids::SegmentSeq>,
    ) {
        // The HLS master playlist's `CODECS` comes from the same specs (the
        // only source for a TS-HLS origin, which has no init segment to read).
        // With separate audio renditions the primary playlist carries only the
        // unmapped tracks, so its `CODECS` must not name the mapped audio.
        let primary = if mapped.is_empty() {
            specs.clone()
        } else {
            media_plane::segmenter::audio::leader_tracks(&specs, mapped)
        };
        if let Err(error) = self.ll_hls.set_track_specs(&primary) {
            tracing::warn!(%error, "HLS master CODECS unavailable for these track specs");
        }
        for (rendition, source) in mapped {
            let Some(serving) = self.audio_rendition_servings.get(*rendition) else {
                continue;
            };
            let mut spec = source.clone();
            spec.track_id = serving.track_id;
            if let Err(error) = serving.origin.set_track_specs(std::slice::from_ref(&spec)) {
                tracing::warn!(%error, "audio rendition CODECS unavailable for these track specs");
            }
        }
        match first_segment {
            Some(first) => self.dash.begin_track_specs(first, specs),
            None => self.dash.set_track_specs(specs),
        }
    }

    pub(crate) fn track_specs(&self) -> Vec<TrackSpec> {
        self.dash.track_specs()
    }

    /// The track specs that describe `segment` of this program's window.
    pub(crate) fn track_specs_at(&self, segment: media_plane::ids::SegmentSeq) -> Vec<TrackSpec> {
        self.dash.track_specs_at(segment)
    }

    fn set_tracks_active(&self, active: bool) {
        self.tracks_active.store(active, Ordering::SeqCst);
    }

    fn tracks_active(&self) -> bool {
        self.tracks_active.load(Ordering::SeqCst)
    }

    /// This program's own segments in the DASH window.
    pub(crate) fn window_segments(&self) -> Vec<DashWindowSegment> {
        let instance = self.ll_hls.instance();
        self.dash_window_segments()
            .into_iter()
            .filter(|segment| segment.instance == instance)
            .collect()
    }

    /// The DASH window: this program's segments, after those of replaced programs it still
    /// lists. A replaced program stops being retained once none of its segments is listed, and
    /// its segments stop being listed once it is no longer retained.
    pub(crate) fn dash_window_segments(&self) -> Vec<DashWindowSegment> {
        {
            let mut cursor = self.dash_cursor.lock();
            let limits = isobmff::Limits::for_profile(broadcast_core::Profile::Server);
            self.dash
                .drain(&mut std::iter::from_fn(|| cursor.poll()), &limits, |seq| {
                    self.ll_hls.init_generation_for(seq)
                });
        }
        self.release_expired();
        let mut window = self.dash.window_segments();
        let mut served = vec![self.ll_hls.instance()];
        self.retained.lock().retain(|retained| {
            let listed = retained
                .serving
                .upgrade()
                .map(|serving| serving.ll_hls.instance())
                .filter(|instance| window.iter().any(|segment| segment.instance == *instance));
            served.extend(listed);
            listed.is_some()
        });
        window.retain(|segment| served.contains(&segment.instance));
        window
    }

    /// Every retained replaced program, newest first.
    pub(crate) fn retained_servings(&self) -> Vec<Arc<ProgramServing>> {
        self.retained
            .lock()
            .iter()
            .rev()
            .filter_map(|retained| retained.serving.upgrade())
            .collect()
    }

    /// How long a program replaced now is retained at most: one full window plus one segment, by
    /// the segments `window` lists or by the target duration, whichever is longer. A window
    /// that kept moving has dropped its segments by then, and a client that loaded the last
    /// playlist naming them has had RFC 8216 §6.2.2's time to fetch them (the segment's duration
    /// plus the playlist's), so this frees the replaced media of a source that fell silent.
    fn retention(&self, window: &[DashWindowSegment]) -> Duration {
        let durations = || {
            window
                .iter()
                .map(|s| Duration::try_from_secs_f64(s.duration_secs).unwrap_or_default())
        };
        let listed = durations()
            .chain(durations().max())
            .fold(Duration::ZERO, Duration::saturating_add);
        let segments = self.sibling_params.window_segments.saturating_add(1).get();
        let nominal = self
            .sibling_params
            .target_duration
            .saturating_mul(u32::try_from(segments).unwrap_or(u32::MAX));
        listed.max(nominal)
    }

    /// Free the retained programs whose time is up; the next time one will be.
    fn release_expired(&self) -> Option<tokio::time::Instant> {
        let now = tokio::time::Instant::now();
        let mut retained = self.retained.lock();
        let held = retained.len();
        retained.retain(|entry| !entry.expired(now));
        if retained.len() < held {
            self.retained_expiries.fetch_add(1, Ordering::SeqCst);
        }
        retained.iter().filter_map(|entry| entry.until).min()
    }

    /// Free each retained program when its time is up, whether or not this program publishes or
    /// is ever requested. Outside a runtime there is no timer, and only a request or the next
    /// replacement frees them.
    fn release_retained_in_time(self: &Arc<Self>) {
        if self.retained.lock().is_empty() {
            return;
        }
        let Ok(runtime) = tokio::runtime::Handle::try_current() else {
            return;
        };
        let program = Arc::downgrade(self);
        let timer = runtime.spawn(async move {
            while let Some(next) = program.upgrade().and_then(|p| p.release_expired()) {
                tokio::time::sleep_until(next).await;
            }
        });
        *self.retained_timer.lock() = Some(tokio_util::task::AbortOnDropHandle::new(timer));
    }

    /// This program was replaced: its successor keeps the programs it retained, so that two
    /// generations never hold each other in a chain.
    fn hand_over_retained(&self) {
        self.retained_timer.lock().take();
        for retained in self.retained.lock().iter_mut() {
            retained.kept = None;
        }
    }

    fn presentation_origin(&self) -> jiff::Timestamp {
        self.dash.presentation_origin()
    }

    fn epoch(&self) -> dash_runtime::server::PresentationEpoch {
        self.dash.epoch()
    }

    /// The segment being cut: the media its parts hold, the init generation it is cut under and
    /// whether it opens a new media timeline. `None` once the part ring has dropped its first parts:
    /// what is left cannot be fetched as the segment.
    pub(crate) fn open_segment(&self) -> Option<dash_runtime::server::OpenSegment> {
        let segment = self.trunk.open_segment()?;
        let parts = self.trunk.parts_in_segment(segment);
        let first = parts.first()?;
        if first.part_index.value() > 0 {
            return None;
        }
        let limits = isobmff::Limits::for_profile(broadcast_core::Profile::Server);
        let mut tracks: Vec<(
            broadcast_core::ids::TrackId,
            isobmff::track_select::TrackSpan,
        )> = Vec::new();
        for part in &parts {
            let spans = isobmff::track_select::segment_track_spans(&part.bytes, &limits)
                .unwrap_or_default();
            for (track, span) in spans {
                match tracks.iter_mut().find(|(id, _)| *id == track) {
                    Some((_, held)) => {
                        held.duration = held.duration.saturating_add(span.duration);
                    }
                    None => tracks.push((track, span)),
                }
            }
        }
        Some(dash_runtime::server::OpenSegment::new(
            self.epoch().seq_offset + u64::from(segment.value()),
            self.ll_hls.init_generation_for(segment),
            first.discontinuous,
            tracks,
        ))
    }

    fn continuation(self: &Arc<Self>) -> ProgramContinuation {
        let window = self.dash_window_segments();
        let mut servings = self.retained.lock().clone();
        servings.push(RetainedServing {
            serving: Arc::downgrade(self),
            kept: Some(Arc::clone(self)),
            until: tokio::time::Instant::now().checked_add(self.retention(&window)),
        });
        let epoch = window.last().map_or_else(
            || self.epoch(),
            |last| self.epoch().continued(last.place.number, last.end_ns()),
        );
        ProgramContinuation {
            window,
            servings,
            tail: hls_runtime::server::OriginTail::of(&self.ll_hls),
            epoch,
            init: self.init_bytes(),
            period: self.dash.period_cursor(),
        }
    }

    /// Runs `f` against this program's `Trunk` segment writer, acquiring it
    /// (from the `Trunk` itself) on first use. `None` if the writer is
    /// unavailable — already taken by a real `crate::source::segment::ProgramSegmenter`
    /// on this same `Trunk` (see this struct's own `segment_writer` field
    /// doc) — in which case the caller logs rather than panics: a test
    /// mis-mixing both write paths on one `Trunk` is a test-construction bug,
    /// not something that should take the whole process down.
    fn with_segment_writer<R>(&self, f: impl FnOnce(&SegmentWriter) -> R) -> Option<R> {
        let mut guard = self.segment_writer.lock();
        if guard.is_none() {
            *guard = self.trunk.segment_writer();
        }
        guard.as_ref().map(f)
    }

    fn add_part(&self, info: transmux::ll_hls::PartInfo) {
        let published = self.with_segment_writer(|writer| {
            writer.publish_part(PartEntry::new(
                info.bytes,
                media_plane::ids::SegmentSeq::new(info.segment_seq),
                broadcast_hls::PartIndex::new(info.part_index.value()),
                info.duration,
                info.independent,
            ));
        });
        if published.is_none() {
            tracing::warn!(
                "RouteHandle::add_part: this program's Trunk segment writer is unavailable \
                 (already taken by a real ProgramSegmenter?)"
            );
        }
    }

    /// Non-blocking: uses [`SegmentWriter::try_publish_segment`], never the
    /// blocking [`SegmentWriter::publish_segment`] (issue #1082's T7
    /// finding — this can run on a shared tokio worker thread same as
    /// `crate::source::segment::ProgramSegmenter`, which must never park
    /// one on a stalled `ArchiveOverrun::StallIngest` DVR pin). Unlike that
    /// type, this path has no retry queue of its own: a segment that
    /// cannot go through right now (or whose `sequence_number` turns out
    /// non-monotonic) is returned as an error, not queued — this is the
    /// test/fallback direct-write path for a `Trunk` with no real
    /// `ProgramSegmenter` running on it (see this struct's own doc), not
    /// the production ingest pipeline, so losing one segment here is far
    /// preferable to adding queueing machinery a real caller never
    /// exercises.
    fn add_segment(&self, info: transmux::ll_hls::SegmentInfo) -> Result<(), AddSegmentError> {
        let duration = info.duration;
        let start_ns = self.next_timeline_ns.fetch_add(
            u64::try_from(duration.as_nanos()).unwrap_or(u64::MAX),
            Ordering::SeqCst,
        );
        let published = self.with_segment_writer(|writer| {
            writer.try_publish_segment(SegmentEntry::new(
                info.bytes,
                media_plane::ids::SegmentSeq::new(info.segment_seq),
                duration,
                stage::Instant::from_nanos(start_ns),
                info.discontinuous,
            ))
        });
        match published {
            None => Err(AddSegmentError::WriterUnavailable),
            Some(Err(e)) => Err(AddSegmentError::Publish(e)),
            Some(Ok(())) => Ok(()),
        }
    }

    /// `(in-progress-or-last-closed segment sequence number, its currently
    /// resident live-part count)` — mirrors
    /// `hls_runtime::server::HlsOrigin::live_edge`'s own derivation,
    /// directly against the `Trunk` (no cache): the abuse-bound check
    /// `crate::origin::resource`'s chunked-transfer whole-segment route
    /// (issue #721) needs.
    pub(crate) fn latest_progress(&self) -> (media_plane::ids::SegmentSeq, usize) {
        let last_closed = self
            .trunk
            .last_closed_segment()
            .unwrap_or(media_plane::ids::SegmentSeq::new(0));
        let candidate = last_closed.saturating_next();
        let parts = self.trunk.parts_in_segment(candidate);
        if parts.is_empty() {
            (last_closed, 0)
        } else {
            (candidate, parts.len())
        }
    }

    /// Poll this program's DVR recorder slot (if DVR is enabled) and persist
    /// any new finished segments to disk. Called by the route's supervise
    /// loop after `drive_program_segmenters`.
    ///
    /// Async and `spawn_blocking`-dispatched (issue #1083, W3): persisting a
    /// segment is real synchronous disk I/O. Taking the slot's mutex inside
    /// the blocking closure keeps the ingest task from holding it across the
    /// I/O.
    pub(crate) async fn poll_dvr(self: &Arc<Self>) {
        let latest = self.trunk.last_closed_segment();
        {
            // A `try_lock`: a poll in flight on the blocking pool covers this
            // segment.
            let Some(guard) = self.dvr.try_lock() else {
                return;
            };
            let moving = self.dvr_moving.lock().is_some();
            match guard.as_ref() {
                _ if moving => {}
                None => return,
                Some(slot) if !slot.needs_poll(self.dvr_now(), latest) => return,
                Some(_) => {}
            }
        }
        let this = Arc::clone(self);
        if let Err(e) = tokio::task::spawn_blocking(move || this.poll_dvr_blocking()).await {
            tracing::error!("DVR persist task failed: {e}; recording may be incomplete");
        }
    }

    /// The synchronous body of [`Self::poll_dvr`], run on the blocking pool:
    /// a queued archive move first, then one poll.
    fn poll_dvr_blocking(&self) {
        if let Some(next) = self.dvr_moving.lock().take() {
            let now = self.dvr_now();
            let handover = self.dvr.lock().as_mut().map(|slot| {
                slot.retarget(
                    next.name,
                    next.config,
                    next.cursor,
                    self.dvr_final_polls,
                    now,
                    Some(jiff::Timestamp::now()),
                )
            });
            if let Some(mut handover) = handover {
                self.record_dvr(handover.loss_event(FlushCause::Move));
                self.retire_archive(handover);
            }
        }
        self.poll_recorder_blocking();
    }

    /// One archive poll of this program's recorder slot.
    ///
    /// `dvr_runtime` decides what a fault means (a panic or a failed creation
    /// stops the slot for good, a locked directory waits); this drops the slot
    /// on a stop verdict and logs and counts the events it returns.
    fn poll_recorder_blocking(&self) {
        self.flush_predecessor();
        let mut dvr_guard = self.dvr.lock();
        let Some(slot) = dvr_guard.as_mut() else {
            return;
        };
        #[cfg(all(test, feature = "whip", feature = "whep"))]
        if self
            .fail_next_polls
            .fetch_update(Ordering::SeqCst, Ordering::SeqCst, |n| n.checked_sub(1))
            .is_ok()
        {
            return;
        }
        #[cfg(all(test, feature = "whip", feature = "whep"))]
        if slot.retry_at().is_some()
            && self
                .refuse_next_starts
                .fetch_update(Ordering::SeqCst, Ordering::SeqCst, |n| n.checked_sub(1))
                .is_ok()
        {
            return;
        }
        #[cfg(all(test, feature = "whip", feature = "whep"))]
        if let Some(hook) = self.after_init_snapshot.lock().take() {
            hook();
        }
        let now = self.dvr_now();
        #[cfg(all(test, feature = "whip", feature = "whep"))]
        let before = || {
            if self
                .panic_on_persist
                .swap(false, std::sync::atomic::Ordering::SeqCst)
            {
                panic!("injected DVR persist panic (test)");
            }
        };
        #[cfg(not(all(test, feature = "whip", feature = "whep")))]
        let before = || {};
        let report = slot.poll_guarded(now, Some(jiff::Timestamp::now()), before);
        let failed = report.events.iter().find_map(|event| match event {
            dvr_runtime::lifecycle::LifecycleEvent::CreationFailed { error } => {
                Some(crate::dvr::creation_fault(slot.archive(), error))
            }
            _ => None,
        });
        if report.verdict == dvr_runtime::lifecycle::Verdict::Stop {
            *dvr_guard = None;
            self.stop_recording();
        }
        drop(dvr_guard);
        self.record_dvr(report.events);
        if let Some(fault) = failed {
            self.withhold(fault);
        }
    }

    /// No recorder can be created for this program: it waits for its archive.
    fn withhold(&self, fault: String) {
        self.dvr_moving.lock().take();
        let mut archive = self.archive.lock();
        if let Some(named) = archive.recorded() {
            *archive = ArchiveUse::Withheld(named);
            drop(archive);
            self.archive_faults
                .creation_failed(&self.route_name, named, fault);
        }
    }

    /// Feed raw TS bytes to this program's DVR recorder for EIT p/f
    /// tracking (issue #903): a no-op when DVR is disabled, or when
    /// `DvrConfig::dvb_service_id` was never set. Only queues the bytes on
    /// the recorder's feed: a programme change rolls the period in the next
    /// archive poll, on the blocking pool, never here on the ingest task.
    pub(crate) fn feed_si(&self, ts_bytes: &[u8]) {
        if let Some(feed) = &self.dvr_feed {
            feed.feed_ts(ts_bytes);
        }
    }
}

fn has_program_archive<'a>(
    mut archives: impl Iterator<Item = &'a crate::dvr::ProgramArchive>,
) -> bool {
    archives.any(|archive| matches!(archive, crate::dvr::ProgramArchive::Program(_)))
}

/// An archive move queued by [`ProgramServing::move_archive`].
struct ArchiveMove {
    name: dvr_runtime::ArchiveName,
    config: dvr_runtime::ArchiveConfig,
    cursor: media_plane::trunk::SegmentCursor,
}

/// The archive name and configuration of `archive` of route `route_name`;
/// `None`, logged, when the configuration cannot name or describe it.
fn describe_archive(
    config: &crate::dvr::DvrConfig,
    route_name: &str,
    archive: crate::dvr::ProgramArchive,
    container: Container,
    target_duration: Duration,
    seq_offset: u64,
) -> Option<(dvr_runtime::ArchiveName, dvr_runtime::ArchiveConfig)> {
    let described = crate::dvr::program_archive_name(route_name, archive).and_then(|name| {
        let program_config = config.for_program(archive);
        let existing = dvr_runtime::fs::FsArchive::open(
            std::path::Path::new(&config.archive_root),
            &name,
            crate::dvr::archive_container(container),
            program_config.cache_limits(),
        );
        let discontinuities = match existing.discontinuity_total() {
            Ok(total) => total,
            Err(e) => {
                tracing::warn!(
                    route = %route_name,
                    ?archive,
                    error = %e,
                    "DVR could not count the archive's discontinuities; the count restarts from zero"
                );
                0
            }
        };
        Ok((
            name,
            program_config
                .to_archive_config(container, target_duration, seq_offset)?
                .with_discontinuity_base(discontinuities),
        ))
    });
    match described {
        Ok(described) => Some(described),
        Err(e) => {
            tracing::error!(
                route = %route_name,
                ?archive,
                error = %e,
                "DVR configuration rejected; recording disabled for this program"
            );
            None
        }
    }
}

/// Log, and count where a metric exists, one event of a recorder's life.
fn count(metric: &'static str, route: &str, n: u64) {
    metrics::counter!(metric, "route" => route.to_string()).increment(n);
}

pub(crate) fn log_lifecycle_event(route: &str, event: &dvr_runtime::lifecycle::LifecycleEvent) {
    use dvr_runtime::lifecycle::LifecycleEvent;
    match event {
        LifecycleEvent::Writer(event) => log_writer_event(route, *event),
        LifecycleEvent::Started => tracing::info!(route, "DVR recording started"),
        LifecycleEvent::ArchiveLocked { lock, retry_in } => {
            count(crate::prometheus::DVR_ARCHIVE_LOCKED_TOTAL, route, 1);
            tracing::warn!(
                route,
                lock = %lock.display(),
                ?retry_in,
                "DVR archive is locked by another recorder; recording waits for it"
            );
        }
        LifecycleEvent::ProgrammeRetry { error } => {
            count(crate::prometheus::DVR_SI_ERRORS_TOTAL, route, 1);
            tracing::warn!(
                route,
                error = %error,
                "DVR could not act on an EIT programme change; retried on the next poll"
            );
        }
        LifecycleEvent::CreationFailed { .. } => {}
        LifecycleEvent::PollFailed { error } => tracing::error!(
            route,
            error = %error,
            "DVR poll failed; the segment is retried on the next poll"
        ),
        LifecycleEvent::Panicked => {
            count(crate::prometheus::DVR_FAILED_TOTAL, route, 1);
            tracing::error!(
                route,
                "DVR persist panicked; recording stopped for this program \
                 rather than risk a corrupt archive"
            );
        }
        LifecycleEvent::FinalFlushPanicked => {
            count(crate::prometheus::DVR_FAILED_TOTAL, route, 1);
            tracing::error!(
                route,
                "DVR final flush panicked; its archive is released as it stands"
            );
        }
        LifecycleEvent::FlushIncomplete {
            archive,
            lost,
            error,
            cause: FlushCause::Finish,
        } => {
            count(
                crate::prometheus::DVR_PREDECESSOR_FLUSH_FAILED_TOTAL,
                route,
                1,
            );
            count(crate::prometheus::DVR_GAP_SEGMENTS_TOTAL, route, *lost);
            tracing::error!(
                route,
                %archive,
                lost,
                error = ?error,
                "DVR could not archive a finished program's last segments; they are lost"
            );
        }
        LifecycleEvent::FlushIncomplete {
            lost, error, cause, ..
        } => tracing::warn!(
            route,
            lost,
            error = ?error,
            %cause,
            "DVR could not archive the last segments before moving this program's archive"
        ),
        LifecycleEvent::HandedOver { .. } => {}
        LifecycleEvent::HandoverRefused { error } => {
            tracing::error!(route, error = %error, "DVR handover refused");
        }
        LifecycleEvent::Retired { archive, evicted } if *evicted > 0 => tracing::info!(
            route,
            %archive,
            evicted,
            "DVR retention pruned an archive no program records any more"
        ),
        LifecycleEvent::Retired { .. } => {}
        LifecycleEvent::RetireFailed { archive, error } => tracing::warn!(
            route,
            %archive,
            error = %error,
            "DVR retention could not prune an archive no program records any more"
        ),
        LifecycleEvent::FloorRepaired { archive, repair } => tracing::warn!(
            route,
            %archive,
            period = repair.period.value(),
            floor = repair.floor.value(),
            kept_records = repair.kept_records,
            basis = %repair.basis,
            counted = repair.counted,
            cause = %repair.cause,
            "DVR archive's newest playlist is damaged: the sequence floor was rebuilt from the media file and the route restarts above it; the damaged playlist is left as it is"
        ),
        other => tracing::debug!(route, event = %other, "DVR lifecycle event"),
    }
}

/// Log, and count where a metric exists, one decision of the archive writer.
fn log_writer_event(route: &str, event: dvr_runtime::WriterEvent) {
    use dvr_runtime::WriterEvent;
    match event {
        WriterEvent::PeriodOpened { period, reason } => {
            tracing::info!(route, period = period.value(), %reason, "DVR period opened");
        }
        WriterEvent::PeriodClosed { period } => {
            tracing::debug!(route, period = period.value(), "DVR period closed");
        }
        WriterEvent::Evicted { period } => {
            tracing::debug!(
                route,
                period = period.value(),
                "DVR period evicted by retention"
            );
        }
        WriterEvent::EvictionFailed { period } => {
            tracing::warn!(
                route,
                period = period.value(),
                "DVR retention could not remove a period; it is kept and retried"
            );
        }
        WriterEvent::Gap { skipped } => {
            count(crate::prometheus::DVR_GAP_SEGMENTS_TOTAL, route, skipped);
            tracing::warn!(
                route,
                skipped,
                "DVR gap: segments were lost before the recorder consumed them"
            );
        }
        WriterEvent::Rearmed { skipped } => {
            count(crate::prometheus::DVR_PIN_REARMED_TOTAL, route, 1);
            tracing::warn!(
                route,
                policy = "stall",
                skipped_segments = skipped,
                "DVR StallIngest pin force-expired by the non-blocking safety valve \
                     (ingest stalled past the bound) — re-arming at the live edge; \
                     segments produced while unpinned are lost"
            );
        }
        WriterEvent::StaleTempPlaylistRemoved { period } => {
            tracing::warn!(
                route,
                period = period.value(),
                "DVR removed a temporary playlist a crash left behind"
            );
        }
        WriterEvent::Terminated => {
            tracing::info!(route, policy = "terminate", "DVR recording terminated");
        }
        WriterEvent::WithoutMedia { seq } => {
            tracing::debug!(
                route,
                seq = seq.value(),
                "DVR did not record a segment without media; the next opens a period"
            );
        }
        WriterEvent::SkippedBeforeInit { seq } => {
            tracing::debug!(
                route,
                seq = seq.value(),
                "DVR skipped a segment closed before any init"
            );
        }
        WriterEvent::NotDurable { op, period, kind } => {
            tracing::warn!(
                route,
                %op,
                period = period.map(dvr_runtime::PeriodNum::value),
                ?kind,
                "DVR archive write took effect but could not be made durable"
            );
        }
        other => {
            tracing::debug!(route, ?other, "DVR writer event");
        }
    }
}

/// One route's shared state — replaces the deleted `MediaStore`. Built once
/// per configured route ([`crate::Server`]), then shared
/// (via `Arc`) between whatever ingest publishes into it (every
/// driver-backed `crate::source::*::run_*`, via `crate::source::report_driver_progress`/
/// `crate::source::segment::drive_program_segmenters` — or the single
/// [`crate::source::advance_route`] facade over both) and every
/// [`crate::output::Output`]/the shared resource route that reads from it.
///
/// The route-wide settings [`RouteHandle::new`] records: the segmenter's
/// target duration, part target and advertised-window depth, plus every
/// serving/output option a configured route can set. A plain struct with a
/// [`Default`] and `with_*` builders, so the one constructor takes a value
/// rather than a dozen positional arguments, and a test builds only the
/// fields it cares about.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct RouteConfig {
    /// Target duration of a closed segment, in wall-clock time.
    pub target_duration: Duration,
    /// Target duration of an LL-HLS part, in wall-clock time.
    pub part_target: Duration,
    /// Advertised-window depth: the segment log's capacity, the playlist
    /// window's article, and the segment capacity of every program/trunk
    /// this route builds — one number, one source of truth. Clamped up to
    /// `1`.
    pub window_segments: usize,
    /// Output container family: fMP4/CMAF or classic MPEG-TS.
    pub container: Container,
    /// Where a classic-TS segment may be cut: IDR-only or any random-access point.
    pub ts_cut_policy: transmux::SegmentCutPolicy,
    /// Fallback policy when a TS-HLS stream carries no IDR picture.
    pub ts_idr_fallback: crate::config::TsHlsIdrFallback,
    /// Source of `EXT-X-PROGRAM-DATE-TIME` values in the playlist.
    pub program_date_time: crate::config::ProgramDateTimeSource,
    /// Whether an unprimed playlist is held until the first programme is published.
    pub hold_cold_playlist: bool,
    /// Declared bandwidth rendered in the master playlist; `None` leaves it to the renderer.
    pub declared_bandwidth_bps: Option<u64>,
    /// Audio renditions declared to the master playlist.
    pub audio_renditions: Vec<hls_runtime::server::AudioRenditionDecl>,
    /// Selectors naming source tracks for split-mux audio renditions.
    pub audio_rendition_sources: Vec<transmux::audio_profile::AudioTrackSelector>,
    /// Closed-caption declarations overriding those discovered in the media.
    pub closed_caption_overrides: Vec<hls_runtime::server::ClosedCaptionDecl>,
    /// Audio profile overrides declared by the host before segmentation.
    pub audio_profiles: Vec<transmux::audio_profile::AudioProfileOverride>,
    /// Whether teletext-to-WebVTT subtitle renditions are built.
    pub subtitles: bool,
    /// How long a request waits for something not produced yet; see
    /// [`RouteHandle::blocking_wait`].
    pub blocking_wait: Duration,
    /// How often an input's damage reports are summarised in the log; see
    /// [`RouteHandle::damage_log_interval`].
    pub damage_log_interval: Duration,
    /// Concurrency bound for cold-egress warm-ups; see
    /// [`RouteHandle::with_max_concurrent_warms`].
    pub warms: Arc<tokio::sync::Semaphore>,
}

impl Default for RouteConfig {
    fn default() -> Self {
        RouteConfig {
            target_duration: Duration::from_secs(1),
            part_target: DEFAULT_PART_TARGET,
            window_segments: DEFAULT_WINDOW_SEGMENTS,
            container: Container::default(),
            ts_cut_policy: transmux::SegmentCutPolicy::default(),
            ts_idr_fallback: crate::config::TsHlsIdrFallback::default(),
            program_date_time: crate::config::ProgramDateTimeSource::Off,
            hold_cold_playlist: hls_runtime::server::HOLD_COLD_PLAYLIST_DEFAULT,
            declared_bandwidth_bps: None,
            audio_renditions: Vec::new(),
            audio_rendition_sources: Vec::new(),
            closed_caption_overrides: Vec::new(),
            audio_profiles: Vec::new(),
            subtitles: true,
            blocking_wait: crate::defaults::BLOCKING_WAIT_TIMEOUT,
            damage_log_interval: crate::defaults::DAMAGE_LOG_INTERVAL,
            warms: Arc::new(tokio::sync::Semaphore::new(DEFAULT_MAX_CONCURRENT_WARMS)),
        }
    }
}

impl RouteConfig {
    #[must_use]
    /// Sets the target duration of a closed segment.
    pub fn with_target_duration(mut self, v: Duration) -> Self {
        self.target_duration = v;
        self
    }

    #[must_use]
    /// Sets the target duration of an LL-HLS part.
    pub fn with_part_target(mut self, v: Duration) -> Self {
        self.part_target = v;
        self
    }

    /// Sets the advertised-window depth (and so every trunk's segment
    /// capacity; a zero is clamped up to `1`).
    #[must_use]
    pub fn with_window_segments(mut self, segments: usize) -> Self {
        self.window_segments = segments;
        self
    }

    /// Sets how long a request waits for a part, segment or playlist that does
    /// not exist yet ([`crate::config::Config::blocking_wait`]).
    #[must_use]
    pub fn with_blocking_wait(mut self, v: Duration) -> Self {
        self.blocking_wait = v;
        self
    }

    /// Sets how often an input's damage reports are summarised in the log
    /// ([`crate::config::Config::damage_log_interval`]).
    #[must_use]
    pub fn with_damage_log_interval(mut self, v: Duration) -> Self {
        self.damage_log_interval = v;
        self
    }

    #[must_use]
    /// Sets the output container family.
    pub fn with_container(mut self, v: Container) -> Self {
        self.container = v;
        self
    }

    #[must_use]
    /// Sets where a classic-TS segment may be cut.
    pub fn with_ts_cut_policy(mut self, v: transmux::SegmentCutPolicy) -> Self {
        self.ts_cut_policy = v;
        self
    }

    #[must_use]
    /// Sets the fallback policy for TS-HLS streams with no IDR.
    pub fn with_ts_idr_fallback(mut self, v: crate::config::TsHlsIdrFallback) -> Self {
        self.ts_idr_fallback = v;
        self
    }

    #[must_use]
    /// Sets the source of `EXT-X-PROGRAM-DATE-TIME` values.
    pub fn with_program_date_time(mut self, v: crate::config::ProgramDateTimeSource) -> Self {
        self.program_date_time = v;
        self
    }

    #[must_use]
    /// Sets whether a cold playlist is held until the first programme.
    pub fn with_hold_cold_playlist(mut self, v: bool) -> Self {
        self.hold_cold_playlist = v;
        self
    }

    #[must_use]
    /// Sets the bandwidth declared in the master playlist.
    pub fn with_declared_bandwidth_bps(mut self, v: Option<u64>) -> Self {
        self.declared_bandwidth_bps = v;
        self
    }

    #[must_use]
    /// Sets the audio renditions declared to the master playlist.
    pub fn with_audio_renditions(
        mut self,
        v: Vec<hls_runtime::server::AudioRenditionDecl>,
    ) -> Self {
        self.audio_renditions = v;
        self
    }

    #[must_use]
    /// Sets the selectors naming split-mux audio rendition sources.
    pub fn with_audio_rendition_sources(
        mut self,
        v: Vec<transmux::audio_profile::AudioTrackSelector>,
    ) -> Self {
        self.audio_rendition_sources = v;
        self
    }

    #[must_use]
    /// Sets the closed-caption declarations that override discovered captions.
    pub fn with_closed_caption_overrides(
        mut self,
        v: Vec<hls_runtime::server::ClosedCaptionDecl>,
    ) -> Self {
        self.closed_caption_overrides = v;
        self
    }

    #[must_use]
    /// Sets the audio profile overrides applied before segmentation.
    pub fn with_audio_profiles(
        mut self,
        v: Vec<transmux::audio_profile::AudioProfileOverride>,
    ) -> Self {
        self.audio_profiles = v;
        self
    }

    #[must_use]
    /// Enables or disables teletext-to-WebVTT subtitle renditions.
    pub fn with_subtitles(mut self, v: bool) -> Self {
        self.subtitles = v;
        self
    }

    /// Sets the cold-egress warm-up concurrency bound; a zero is clamped up
    /// to `1`.
    #[must_use]
    pub fn with_max_concurrent_warms(mut self, permits: usize) -> Self {
        self.warms = Arc::new(tokio::sync::Semaphore::new(permits.max(1)));
        self
    }
}
/// The RTSP version an `rtsp` input chose, as `Event::RtspVersion` told it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct RtspVersionStatus {
    /// `"RTSP/1.0"` or `"RTSP/2.0"`.
    pub version: &'static str,
    /// The reason, as [`broadcast_client::rtsp_version::RtspVersionReason::name`] gives it.
    pub reason: &'static str,
    /// Whether the input preferred RTSP 2.0 and the connection plays in 1.0.
    pub downgrade: bool,
}

/// Owns **no** `Trunk`/`HlsOrigin`/`DashState` of its own — see this
/// module's own "No pre-first-program placeholder" doc. Every program's
/// serving state lives in `Self::programs` (the `programs` field, below),
/// created only by [`Self::publish_program`].
pub struct RouteHandle {
    /// This route's catch-up scan permits; built by the first catch-up request.
    catchup_scans: std::sync::OnceLock<Arc<tokio::sync::Semaphore>>,
    /// This route's DVR archive reader of each program and its parsed-playlist
    /// cache; each built by the first catch-up request for its program and
    /// released with the route. Bounded by the programs the route serves or
    /// found archived (see [`Self::catchup_archive`]).
    catchup_archives: Mutex<BTreeMap<crate::dvr::ProgramArchive, Arc<dvr_runtime::fs::FsArchive>>>,
    /// See [`Self::with_max_concurrent_warms`].
    blocking_wait: Duration,
    damage_log_interval: Duration,
    warms: Arc<tokio::sync::Semaphore>,
    /// Fires when this route is replaced or removed; see [`Self::retire`].
    retired: tokio_util::sync::CancellationToken,
    health: Mutex<HealthState>,
    target_duration: Duration,
    part_target: Duration,
    /// Stored so [`Self::publish_program`]/[`Self::publish_new_program`] can
    /// build every program's [`ProgramServing`]/`Trunk` with the same
    /// advertised-window depth [`Self::new`] was given.
    window_segments_cap: NonZeroUsize,
    /// Which container every program on this route is served as — set via
    /// [`Self::with_container`], defaulting to [`Container::Fmp4`] (every
    /// pre-#887 route's behaviour, unchanged). A route-wide property, not a
    /// per-program one (see issue #887 / `crate::config::Route::outputs`'s
    /// exclusivity rule): a `Trunk` has one segment ring per program, so a
    /// program's samples are segmented into fMP4 *or* TS, never both.
    container: Container,
    /// Segment cut rule of this route's classic-TS segmenter, set via
    /// [`Self::with_ts_cut_policy`]; unused by the fMP4 container.
    ts_cut_policy: transmux::SegmentCutPolicy,
    /// What an `idr_only` classic-TS output does when no IDR arrives
    /// ([`crate::config::TsHlsIdrFallback`]).
    ts_idr_fallback: crate::config::TsHlsIdrFallback,
    /// Set once an `idr_only` classic-TS output has passed its IDR-wait bound
    /// without an IDR ([`TsHlsIdrStatus`]); `None` while IDR-aligned.
    ts_idr_status: Mutex<Option<TsHlsIdrStatus>>,
    /// The RTSP version an `rtsp` input last chose, why, and whether it is a downgrade
    /// ([`RtspVersionStatus`]).
    rtsp_version: Mutex<Option<RtspVersionStatus>>,
    /// Display text of the typed error that failed this route's output (see
    /// [`Self::fail_output`]); `None` while the output is healthy.
    output_error: Mutex<Option<String>>,
    source_error: Mutex<Option<String>>,
    source_secrets: crate::redact::SourceSecrets,
    /// Why each WHEP output that cannot listen now cannot, by its address.
    deaf_outputs: Mutex<BTreeMap<String, String>>,
    /// The archives that cannot be recorded into (see
    /// [`Self::recording_error`]).
    archive_faults: Arc<ArchiveFaults>,
    created_at: jiff::Timestamp,
    /// Egress-resolvable `ProgramId -> Arc<ProgramServing>` registry:
    /// `media_plane::IngestDriver` mints one `Trunk` per program the instant
    /// it observes `media_plane::SessionEvent::NewProgram`, while this
    /// `RouteHandle` is built *before* any program is known
    /// (`crate::Server` constructs one per configured
    /// route, ahead of dialing/listening). This map is how those two
    /// lifetimes reconcile without forcing either one to change when the
    /// other becomes ready: [`RouteHandle::publish_program`] is the ingest
    /// side's write (every driver-backed `run_*` calls it via
    /// `crate::source::report_driver_progress`), [`RouteHandle::resolve_program`]
    /// is the egress side's read (every migrated egress call site resolves
    /// through it, via `crate::http::resolve_route_program`).
    ///
    /// A `HashMap`, not a single slot: MPTS carries an unbounded (bounded
    /// only by `media_plane::IngestDriver::max_programs`) number of programs
    /// per one route/`RouteHandle`, so the registry's shape must already be
    /// "N programs" even though most routes wired up so far are SPTS (exactly
    /// one program). See this module's own doc for the MPTS *addressing*
    /// question this leaves open (selecting a non-default program from an
    /// HTTP request) — the registry itself already supports N programs today.
    ///
    /// # Why `RwLock<HashMap<..>>`, not `Mutex` (unlike this struct's
    /// `Mutex<HealthState>` field, above)
    ///
    /// [`RouteHandle::resolve_program`] is the hottest read path this handle
    /// exposes: unlike `health` (touched once per connection-state
    /// transition), a route's program registry is read on *every* served
    /// HTTP request, across however many concurrent viewers that route has.
    /// A `Mutex` would serialize all of those mutually non-conflicting reads
    /// against one another for no reason; `RwLock` lets an unbounded number
    /// of concurrent readers proceed together and blocks only around the
    /// rare write — at most once per announced program, bounded by
    /// `max_programs`, never a steady-state cost.
    programs: RwLock<BTreeMap<ProgramId, Arc<ProgramServing>>>,
    /// This route's name, for labelling metrics that are per-route but
    /// recorded from code with no other way to know it (issue #809:
    /// `crate::source::segment::drive_program_segmenters`'s parts/segments
    /// counters). Defaults to [`DEFAULT_ROUTE_NAME`] until [`Self::with_name`]
    /// sets a real one; `crate::Server` always does, for
    /// every production route.
    name: String,
    /// The input kind this route pulls from (`"hls_pull"`, `"rtmp"`, ...),
    /// for the damage metric's `source` label — the admin API's fixed token
    /// set, [`DEFAULT_INPUT_KIND`] until [`Self::with_input_kind`] is called.
    input_kind: &'static str,
    /// The input delivers its tracks together as they are made (see
    /// [`Self::with_live_multiplex`]).
    live_multiplex: bool,
    /// Per-route DVR config — `None` when not configured, passed to every
    /// [`ProgramServing::new`] built by [`Self::publish_program`].
    dvr_config: Option<crate::dvr::DvrConfig>,
    /// The highest sequence number each program's DVR archive already holds
    /// (see [`Self::with_archive_floors`]); a program's Media Sequence
    /// Numbers start above its own, so a process restart does not reuse
    /// numbers the archive and any CDN already know for other media.
    archive_floors: Mutex<crate::dvr::ArchiveFloors>,
    /// The recording programs of the route this one replaced, and programs
    /// of this route displaced by a reconnect, keyed by archive, until a
    /// program of the same archive takes their recorder over or
    /// [`Self::settle_archive_predecessors`] retires them.
    archive_predecessors: Mutex<BTreeMap<crate::dvr::ProgramArchive, Arc<ProgramServing>>>,
    /// Whether this route's input has carried more than one numbered program
    /// (or the route found per-program archives at start, or replaced a route
    /// that had): without `dvb_service_id`, every numbered program then
    /// records into `<route>@<program_number>` ([`crate::dvr::ProgramArchive::of`]).
    multi_program: std::sync::atomic::AtomicBool,
    /// Where this route's live HLS playlists get their
    /// `#EXT-X-PROGRAM-DATE-TIME` values from (see
    /// [`Self::with_program_date_time`]). Defaults to
    /// [`crate::config::ProgramDateTimeSource::Off`] for a bare
    /// [`Self::new`] (tests), so existing test behaviour is unchanged;
    /// production routes set it from [`crate::config::Config::program_date_time`].
    program_date_time: crate::config::ProgramDateTimeSource,
    /// See [`Self::with_hold_cold_playlist`].
    hold_cold_playlist: bool,
    /// Operator-declared peak bitrate (bits/second) for this route's HLS
    /// master playlist (see [`HlsOriginConfig::with_declared_bandwidth_bps`]).
    /// `None` means none.
    declared_bandwidth_bps: Option<u64>,
    /// Audio renditions advertised in this route's HLS master playlist
    /// (issue #1428 slice 1).
    audio_renditions: Vec<hls_runtime::server::AudioRenditionDecl>,
    /// Source track per audio rendition for the opt-in split-mux (issue
    /// #1428 slice 2b); empty means no split.
    audio_rendition_sources: Vec<transmux::audio_profile::AudioTrackSelector>,
    /// Sibling (audio/subtitle rendition) trunk capacities (issue #2554): taken
    /// from this route's [`SegmenterConfig::trunk_config`] so a host can size
    /// every sibling trunk consistently. Defaults to the standard capacities.
    trunk_config: TrunkConfig,
    /// `NAME`/`LANGUAGE` overrides for detected closed captions (issue #1428).
    closed_caption_overrides: Vec<hls_runtime::server::ClosedCaptionDecl>,
    /// Operator-declared HE-AAC profile per audio track (issue #1428).
    audio_profiles: Vec<transmux::audio_profile::AudioProfileOverride>,
    /// Serve teletext subtitle pages as WebVTT renditions (issue #1428).
    subtitles: bool,
    /// Notifies waiters when a new program is published via
    /// [`Self::publish_program`] — used by push output tasks that need to
    /// discover a `Trunk` to subscribe to (issue #744).
    program_notify: tokio::sync::Notify,
    /// Which `Trunk` currently holds publish rights for each `ProgramId` —
    /// deliberately tracked separately from `programs` (issue W7: a
    /// route must reject a second concurrent publisher rather than let it
    /// take over or freeze the one it is already serving). Kept apart so a
    /// publisher's own disconnect ([`Self::release_program`]) never disturbs
    /// `programs`' already-served content — a route with no live
    /// publisher stays resolvable with whatever it last served, exactly as
    /// before this check existed; only a *new* [`Self::publish_program`]
    /// call for the same `ProgramId` is affected by this map at all.
    active_publisher: RwLock<HashMap<ProgramId, Arc<Trunk>>>,
    /// The programs of the route this one replaces ([`Self::continue_from`]): each program's
    /// first publication on this route continues their numbering and timeline.
    /// Their media is let go once a program continued it, or once its time is up
    /// ([`ProgramServing::retention`]) for one that never does.
    predecessor: Arc<Mutex<HashMap<ProgramId, ProgramContinuation>>>,
    /// The next Media Sequence Number of each program
    /// [`Self::retire_program`] took off this route, for its return.
    retired_sequences: Mutex<HashMap<ProgramId, u64>>,
}

impl RouteHandle {
    /// Build a fresh route: no program known yet, an empty registry, and this
    /// route's target duration/part target/window depth recorded so every
    /// later [`Self::publish_program`] builds each program's `Trunk`/
    /// `HlsOrigin`/`DashState` consistently.
    pub fn new(config: RouteConfig) -> Self {
        let window_segments =
            NonZeroUsize::new(config.window_segments).unwrap_or(NonZeroUsize::MIN);
        let RouteConfig {
            target_duration,
            part_target,
            container,
            ts_cut_policy,
            ts_idr_fallback,
            program_date_time,
            hold_cold_playlist,
            declared_bandwidth_bps,
            audio_renditions,
            audio_rendition_sources,
            closed_caption_overrides,
            audio_profiles,
            subtitles,
            blocking_wait,
            damage_log_interval,
            warms,
            ..
        } = config;
        RouteHandle {
            catchup_scans: std::sync::OnceLock::new(),
            catchup_archives: Mutex::new(BTreeMap::new()),
            warms,
            blocking_wait,
            damage_log_interval,
            retired: tokio_util::sync::CancellationToken::new(),
            health: Mutex::new(HealthState::Connecting),
            target_duration,
            part_target,
            window_segments_cap: window_segments,
            container,
            ts_cut_policy,
            ts_idr_fallback,
            ts_idr_status: Mutex::new(None),
            rtsp_version: Mutex::new(None),
            output_error: Mutex::new(None),
            source_error: Mutex::new(None),
            source_secrets: Default::default(),
            deaf_outputs: Mutex::new(BTreeMap::new()),
            archive_faults: Arc::default(),
            created_at: jiff::Timestamp::now(),
            programs: RwLock::new(BTreeMap::new()),
            name: DEFAULT_ROUTE_NAME.to_string(),
            input_kind: DEFAULT_INPUT_KIND,
            live_multiplex: false,
            dvr_config: None,
            archive_floors: Mutex::new(crate::dvr::ArchiveFloors::new()),
            archive_predecessors: Mutex::new(BTreeMap::new()),
            multi_program: std::sync::atomic::AtomicBool::new(false),
            program_date_time,
            hold_cold_playlist,
            declared_bandwidth_bps,
            audio_renditions,
            audio_rendition_sources,
            trunk_config: crate::source::live_trunk_config(window_segments),
            closed_caption_overrides,
            audio_profiles,
            subtitles,
            program_notify: tokio::sync::Notify::new(),
            active_publisher: RwLock::new(HashMap::new()),
            predecessor: Arc::new(Mutex::new(HashMap::new())),
            retired_sequences: Mutex::new(HashMap::new()),
        }
    }

    /// Names this route (see [`Self::name`]'s own field doc) — a consuming
    /// builder so `crate::Server`'s one production call
    /// site can chain it straight onto [`Self::new`] before wrapping the
    /// result in an `Arc`.
    pub fn with_name(mut self, name: impl Into<String>) -> Self {
        self.name = name.into();
        self
    }

    /// Set [`Self::input_kind`], the input kind token this route pulls from
    /// (already the admin API's fixed token set).
    #[must_use]
    pub fn with_input_kind(mut self, input_kind: &'static str) -> Self {
        self.input_kind = input_kind;
        self
    }

    /// Says that the input delivers its tracks together as they are made, so
    /// that video which delivers nothing while the sound goes on is lost and
    /// not only later: the LL-HLS parts then go on without it. Off until
    /// called; an input that fetches each track in pieces of its own leaves
    /// it off.
    #[must_use]
    pub fn with_live_multiplex(mut self, live_multiplex: bool) -> Self {
        self.live_multiplex = live_multiplex;
        self
    }

    /// Whether the input delivers its tracks together as they are made.
    #[must_use]
    pub fn live_multiplex(&self) -> bool {
        self.live_multiplex
    }

    /// This route's input kind token — [`DEFAULT_INPUT_KIND`] when the route
    /// never stated one.
    #[must_use]
    pub fn input_kind(&self) -> &'static str {
        self.input_kind
    }

    /// This route's name (see the `name` field's own doc) —
    /// `DEFAULT_ROUTE_NAME` (`"unknown"`) if [`Self::with_name`] was never
    /// called.
    pub fn name(&self) -> &str {
        &self.name
    }

    /// Sets which container every program on this route is served as
    /// (issue #887) — a consuming builder, chained onto [`Self::new`] the
    /// same way as [`Self::with_name`]. Every program [`Self::publish_program`]
    /// builds from this point on gets an [`hls_runtime::server::HlsOrigin`]
    /// configured with this container (see `ProgramServing::new`).
    /// Defaults to [`Container::Fmp4`] if never called.
    pub fn with_container(mut self, container: Container) -> Self {
        self.container = container;
        self
    }

    /// Bounds how many cold-egress warm-ups (`ServedEgress::prepare`: the
    /// I-frame and bitrate scans of a new HLS segment, the first Smooth plan)
    /// this route runs on the blocking pool at once; another route's warm-ups
    /// are unaffected. Clamped up to `1`. Defaults to
    /// [`DEFAULT_MAX_CONCURRENT_WARMS`]; routes set it from
    /// [`crate::config::Config::max_concurrent_warms_per_route`]. Applies to
    /// programs published after the call.
    #[must_use]
    pub fn with_max_concurrent_warms(mut self, permits: usize) -> Self {
        self.warms = Arc::new(tokio::sync::Semaphore::new(permits.max(1)));
        self
    }

    /// Makes this (new) route continue `old`: the first publication of each program `old` served
    /// carries on from it with the next media sequence number, the discontinuity sequence of
    /// `old`'s newest segment, its DASH start number and presentation origin, and the segmenter
    /// marks the first segment discontinuous (`EXT-X-DISCONTINUITY`), exactly as a reconnect on
    /// the same route does. DASH stays in `old`'s Period when the first init is byte-identical to
    /// `old`'s, and opens a new Period at the first segment otherwise (issue #2611). Call before
    /// the first program is published.
    pub(crate) fn continue_from(&self, old: &RouteHandle) {
        let continuations: HashMap<ProgramId, ProgramContinuation> = old
            .programs
            .read()
            .iter()
            .map(|(program, serving)| (*program, serving.continuation()))
            .collect();
        let last = continuations
            .values()
            .flat_map(|continuation| continuation.servings.iter().filter_map(|s| s.until))
            .max();
        *self.predecessor.lock() = continuations;
        if let (Some(last), Ok(runtime)) = (last, tokio::runtime::Handle::try_current()) {
            let predecessor = Arc::downgrade(&self.predecessor);
            runtime.spawn(async move {
                tokio::time::sleep_until(last).await;
                if let Some(predecessor) = predecessor.upgrade() {
                    predecessor
                        .lock()
                        .values_mut()
                        .for_each(ProgramContinuation::release_media);
                }
            });
        }
        *self.retired_sequences.lock() = old.retired_sequences.lock().clone();
        let mut parked = std::mem::take(&mut *old.archive_predecessors.lock());
        for serving in old.programs.read().values() {
            if let Some(archive) = serving.archive()
                && serving.dvr_recording.load(Ordering::SeqCst)
            {
                parked.insert(archive, Arc::clone(serving));
            }
        }
        *self.archive_predecessors.lock() = parked;
        old.archive_faults.replaced();
        if old.dvr_config().is_some() {
            self.archive_faults.publish(&self.name);
        }
        if old.multi_program.load(Ordering::SeqCst) {
            self.multi_program.store(true, Ordering::SeqCst);
        }
    }

    #[cfg(all(test, feature = "whip", feature = "whep"))]
    pub(crate) fn warm_permits(&self) -> usize {
        self.warms.available_permits()
    }

    /// Retire every parked archive predecessor ([`Self::continue_from`], or
    /// a program displaced by a reconnect) that no program of this route has
    /// taken over: archive what it closed, release its recorder (and the
    /// archive's lock) and raise that archive's floor above what it showed,
    /// so a later program of the same archive numbers above it. Called after
    /// every program announcement: a program not in the announcement is not
    /// parked waiting for one that may never come.
    /// The retirement runs on the blocking pool when called inside a runtime
    /// (its handle is returned), inline otherwise.
    pub(crate) fn settle_archive_predecessors(&self) -> Option<tokio::task::JoinHandle<()>> {
        let parked = std::mem::take(&mut *self.archive_predecessors.lock());
        if parked.is_empty() {
            return None;
        }
        {
            let mut floors = self.archive_floors.lock();
            for (archive, serving) in &parked {
                let shown =
                    u32::try_from(serving.ll_hls.next_media_sequence().value()).unwrap_or(u32::MAX);
                let floor = floors.entry(*archive).or_default();
                *floor = (*floor).max(shown);
            }
        }
        let retire = move || {
            for serving in parked.values() {
                serving.retire_recorder();
            }
        };
        match tokio::runtime::Handle::try_current() {
            Ok(handle) => Some(handle.spawn_blocking(retire)),
            Err(_) => {
                retire();
                None
            }
        }
    }

    /// The sequence number each program of a replacement of this route must number above: the
    /// highest media sequence number the program has shown (the open segment's included), and
    /// what its DVR archive already held when the route started. A replacement built with
    /// [`Self::with_archive_floors`] of these values continues the numbering, so a client's
    /// `_HLS_msn` for a program means the same segment on the replacement.
    pub(crate) fn media_sequence_floors(&self) -> crate::dvr::ArchiveFloors {
        let parked: Vec<Arc<ProgramServing>> =
            self.archive_predecessors.lock().values().cloned().collect();
        let mut shown = crate::dvr::ArchiveFloors::new();
        for serving in self.programs.read().values().chain(parked.iter()) {
            if let Some(archive) = serving.named_archive() {
                let next =
                    u32::try_from(serving.ll_hls.next_media_sequence().value()).unwrap_or(u32::MAX);
                let floor = shown.entry(archive).or_default();
                *floor = (*floor).max(next);
            }
        }
        crate::dvr::merge_floors(shown, &self.archive_floors.lock())
    }

    /// The archive floor of `archive` (see [`Self::with_archive_floors`]).
    fn archive_floor(&self, archive: Option<crate::dvr::ProgramArchive>) -> u32 {
        archive
            .and_then(|archive| self.archive_floors.lock().get(&archive).copied())
            .unwrap_or(0)
    }

    /// Marks this route as replaced or removed: the admin media service drops every request it
    /// is still serving from this route (a parked blocking reload included) and serves it again
    /// against the route registered under the name now.
    pub(crate) fn retire(&self) {
        self.retired.cancel();
        for serving in self.programs.read().values() {
            serving.hand_over_retained();
        }
    }

    /// The token [`Self::retire`] fires.
    pub(crate) fn retired_token(&self) -> tokio_util::sync::CancellationToken {
        self.retired.clone()
    }

    /// Sets the segment cut rule of this route's classic-TS segmenter
    /// ([`transmux::SegmentCutPolicy`]); `multimux` passes
    /// [`crate::config::Route::ts_hls_cut`] here, whose default is
    /// `IdrOnly`. A bare [`Self::new`] keeps `AnyRap`.
    #[must_use]
    pub fn with_ts_cut_policy(mut self, policy: transmux::SegmentCutPolicy) -> Self {
        self.ts_cut_policy = policy;
        self
    }

    /// The configured classic-TS cut rule (see [`Self::with_ts_cut_policy`]).
    pub fn ts_cut_policy(&self) -> transmux::SegmentCutPolicy {
        self.ts_cut_policy
    }

    /// Select the `idr_only` no-IDR behaviour (see
    /// [`crate::config::Route::ts_hls_idr_fallback`]).
    #[must_use]
    pub fn with_ts_idr_fallback(mut self, fallback: crate::config::TsHlsIdrFallback) -> Self {
        self.ts_idr_fallback = fallback;
        self
    }

    /// The configured no-IDR behaviour.
    pub fn ts_idr_fallback(&self) -> crate::config::TsHlsIdrFallback {
        self.ts_idr_fallback
    }

    /// Record that the classic-TS output passed its IDR-wait bound without an
    /// IDR. Returns `true` only the first time, so the caller logs once.
    pub(crate) fn note_ts_idr_missing(&self, status: TsHlsIdrStatus) -> bool {
        let mut slot = self.ts_idr_status.lock();
        if slot.is_some() {
            return false;
        }
        *slot = Some(status);
        true
    }

    /// Whether the classic-TS output is not IDR-aligned, and how it copes
    /// (`None` while it is, or when there is nothing to report).
    pub fn ts_idr_status(&self) -> Option<TsHlsIdrStatus> {
        *self.ts_idr_status.lock()
    }

    /// The RTSP version an `rtsp` input last chose for its connection, why, and whether it
    /// was a downgrade; `None` before the first connection chose and for other inputs.
    pub fn rtsp_version(&self) -> Option<RtspVersionStatus> {
        *self.rtsp_version.lock()
    }

    /// Records the RTSP version the latest connection chose.
    pub(crate) fn note_rtsp_version(&self, status: RtspVersionStatus) {
        *self.rtsp_version.lock() = Some(status);
    }

    pub(crate) fn fail_output_message(&self, message: String) -> bool {
        let mut slot = self.output_error.lock();
        if slot.is_some() {
            return false;
        }
        *slot = Some(message);
        true
    }

    /// The text of the typed error that failed this route's output, if any,
    /// and why a WHEP output cannot listen, while it cannot.
    pub fn output_error(&self) -> Option<String> {
        let failed = self.output_error.lock().clone();
        let deaf = self.deaf_outputs.lock();
        let all: Vec<String> = failed.into_iter().chain(deaf.values().cloned()).collect();
        (!all.is_empty()).then(|| all.join("; "))
    }

    /// Why the source is not delivering: the error the last attempt to open it
    /// ended with (a refused login, a wrong path, no answer), until the route
    /// serves again. Never holds the credentials.
    pub fn source_error(&self) -> Option<String> {
        self.source_error.lock().clone()
    }

    /// Sets what no text about this route's source may show.
    #[must_use]
    pub(crate) fn with_source_secrets(mut self, secrets: crate::redact::SourceSecrets) -> Self {
        self.source_secrets = secrets;
        self
    }

    /// `error` of this route's source as it may be logged and shown.
    pub(crate) fn describe_source_error(&self, error: &crate::MultimuxError) -> String {
        self.source_secrets.scrub(&error.to_string())
    }

    pub(crate) fn fail_source(&self, described: &str) {
        *self.source_error.lock() = Some(described.to_owned());
    }

    pub(crate) fn has_deaf_output(&self) -> bool {
        !self.deaf_outputs.lock().is_empty()
    }

    /// A WHEP output listens on `listen`, or cannot.
    #[cfg(feature = "whep")]
    pub(crate) fn report_whep_listener(&self, listen: &str, error: Option<&std::io::Error>) {
        let mut deaf = self.deaf_outputs.lock();
        match error {
            Some(error) => {
                let why = format!("whep output cannot listen on {listen}: {error}");
                deaf.insert(listen.to_string(), why);
            }
            None => {
                deaf.remove(listen);
            }
        }
        self.set_whep_listening(listen, error.is_none());
    }

    /// The WHEP output on `listen` stopped.
    #[cfg(feature = "whep")]
    pub(crate) fn whep_listener_ended(&self, listen: &str) {
        self.deaf_outputs.lock().remove(listen);
        self.set_whep_listening(listen, false);
    }

    #[cfg(feature = "whep")]
    fn set_whep_listening(&self, listen: &str, listening: bool) {
        metrics::gauge!(
            crate::prometheus::WHEP_LISTENING,
            "route" => self.name.clone(),
            "listen" => listen.to_string()
        )
        .set(if listening { 1.0 } else { 0.0 });
    }

    /// Why this route, or a program of it, is served but not recorded: each
    /// DVR archive that could not be read as the route started, by name
    /// (`<route>` or `<route>@<program_number>`), and each one no recorder can
    /// be created for while it runs; `None` once all can be used.
    ///
    /// Without its archive a program's last sequence number is unknown, and
    /// recording from a guess could reuse numbers it holds. The archive is not
    /// touched, and the route's other programs are recorded. It is read again
    /// while the route runs, and the source is opened again when that succeeds
    /// for a program of the input, so the recording starts above what the
    /// archive holds.
    pub fn recording_error(&self) -> Option<String> {
        self.archive_faults.describe()
    }

    pub(crate) fn has_unreadable_archive(&self) -> bool {
        self.archive_faults.kinds().0
    }

    pub(crate) fn has_uncreatable_recorder(&self) -> bool {
        self.archive_faults.kinds().1
    }

    /// Take what the route found of its archives; before the first program.
    #[must_use]
    pub(crate) fn with_archive_start(self, start: crate::dvr::ArchiveStart) -> Self {
        if self.dvr_config().is_some() {
            self.archive_faults.read_all(&self.name, &start);
        }
        if has_program_archive(start.faults.keys()) {
            self.multi_program.store(true, Ordering::SeqCst);
        }
        self.with_archive_floors(start.floors)
    }

    /// Try the archives that cannot be recorded into again. Returns whether the
    /// source is to be opened again: a program that is not recorded could be
    /// now, numbered above its archive.
    pub(crate) async fn retry_archives(&self) -> bool {
        let Some(config) = self.dvr_config() else {
            return false;
        };
        let faults = &self.archive_faults;
        let read = match faults.untouchable() {
            None => crate::dvr::read_archives(config, &self.name, self.container).await,
            Some(unreadable) => {
                let retry = crate::dvr::ArchiveRetry {
                    unreadable,
                    uncreatable: faults.uncreatable(),
                    known: self.known_archives(),
                };
                crate::dvr::read_archives_again(config, &self.name, self.container, retry).await
            }
        };
        match read {
            Ok(start) => {
                self.raise_archive_floors(&start.floors);
                faults.read_again(&self.name, &start);
            }
            Err(error) => {
                tracing::error!(route = %self.name, %error, "DVR archives could not be read again");
            }
        }
        self.programs
            .read()
            .values()
            .filter(|serving| serving.stop_waiting(faults))
            .count()
            > 0
    }

    /// The archives this route has seen numbers of, or has a recorder for.
    fn known_archives(&self) -> std::collections::BTreeSet<crate::dvr::ProgramArchive> {
        let recorded: Vec<_> = self
            .programs
            .read()
            .values()
            .filter_map(|serving| serving.archive())
            .collect();
        self.archive_floors
            .lock()
            .iter()
            .filter(|(_, floor)| **floor > 0)
            .map(|(archive, _)| *archive)
            .chain(recorded)
            .collect()
    }

    fn raise_archive_floors(&self, floors: &crate::dvr::ArchiveFloors) {
        if has_program_archive(floors.keys()) {
            self.multi_program.store(true, Ordering::SeqCst);
        }
        let mut known = self.archive_floors.lock();
        let merged = crate::dvr::merge_floors(floors.clone(), &known);
        *known = merged;
    }

    /// Waits until an archive of this route cannot be recorded into.
    pub(crate) async fn archive_fault(&self) {
        self.archive_faults.wait().await;
    }

    /// Attach DVR config to this route (issue #746) — a consuming builder,
    /// chained onto [`Self::new`] the same way as [`Self::with_name`].
    /// Every program [`Self::publish_program`] builds from this point on
    /// gets a DVR recorder created alongside its `ProgramServing`.
    pub fn with_dvr(mut self, dvr_config: crate::dvr::DvrConfig) -> Self {
        self.dvr_config = Some(dvr_config);
        self
    }

    /// Start the default program's Media Sequence Numbers above `floor`, the
    /// highest sequence number its DVR archive already holds. A consuming
    /// builder like [`Self::with_dvr`]; every other program numbers above its
    /// own archive floor. The floor is an RFC 8216 §4.3.3.2
    /// [`MediaSequence`](broadcast_hls::MediaSequence), clamped to the
    /// `u32` sequence-number domain every consumer uses.
    #[must_use]
    pub fn with_archive_floor(mut self, floor: broadcast_hls::MediaSequence) -> Self {
        self.archive_floors.get_mut().insert(
            crate::dvr::ProgramArchive::Default,
            u32::try_from(floor.value()).unwrap_or(u32::MAX),
        );
        self
    }

    /// Start each program's Media Sequence Numbers above its floor, the
    /// highest sequence number that program's DVR archive already holds (see
    /// `crate::dvr::read_archives`). Without it a process restart
    /// renumbers from `1` while the archive and any HTTP cache still hold the
    /// previous process's `1..=N` for different media (audit r07-C5/C2, issue
    /// #1083). A program with no floor starts above `0`.
    #[must_use]
    pub(crate) fn with_archive_floors(mut self, floors: crate::dvr::ArchiveFloors) -> Self {
        if has_program_archive(floors.keys()) {
            *self.multi_program.get_mut() = true;
        }
        *self.archive_floors.get_mut() = floors;
        self
    }

    /// Sets whether a media-playlist request without `_HLS_msn`/`_HLS_part`
    /// is held until the first segment closes, and a playlist request made before the route
    /// announces its program until it does (bounded by the blocking-reload timeout, then `503`);
    /// defaults to
    /// [`hls_runtime::server::HOLD_COLD_PLAYLIST_DEFAULT`] and production
    /// routes set it from [`crate::config::Config::hold_cold_playlist`].
    #[must_use]
    pub fn with_hold_cold_playlist(mut self, hold: bool) -> Self {
        self.hold_cold_playlist = hold;
        self
    }

    /// How often this route's input damage reports are summarised in the log
    /// ([`crate::config::Config::damage_log_interval`]).
    #[must_use]
    pub fn damage_log_interval(&self) -> Duration {
        self.damage_log_interval
    }

    /// How long a request waits for a part, segment or playlist reload that
    /// does not exist yet ([`crate::config::Config::blocking_wait`]).
    #[must_use]
    pub fn blocking_wait(&self) -> Duration {
        self.blocking_wait
    }

    pub(crate) fn holds_cold_playlist(&self) -> bool {
        self.hold_cold_playlist
    }

    /// Where this route's live HLS playlists get their
    /// `#EXT-X-PROGRAM-DATE-TIME` values from (issue #1423 part B2b) — a
    /// consuming builder, chained onto [`Self::new`] the same way as
    /// [`Self::with_archive_floor`]. Defaults to
    /// [`crate::config::ProgramDateTimeSource::Off`] (no arrival source)
    /// when never called, so a bare [`Self::new`] (tests) keeps the
    /// previous output. Production routes set it from
    /// [`crate::config::Config::program_date_time`].
    #[must_use]
    pub fn with_program_date_time(mut self, source: crate::config::ProgramDateTimeSource) -> Self {
        self.program_date_time = source;
        self
    }

    /// Sets this route's operator-declared peak bitrate (bits/second) for its
    /// HLS master playlist (see [`crate::config::Route::declared_bandwidth_bps`]).
    /// Accepts either a `u64` or an `Option<u64>`.
    pub fn with_declared_bandwidth_bps<V>(mut self, value: V) -> Self
    where
        V: IntoDeclaredBandwidth,
    {
        self.declared_bandwidth_bps = value.into_declared_bandwidth();
        self
    }

    /// Sets this route's audio renditions (issue #1428 slice 1) — a consuming
    /// builder, chained onto [`Self::new`] like [`Self::with_declared_bandwidth_bps`].
    #[must_use]
    pub fn with_audio_renditions(
        mut self,
        value: Vec<hls_runtime::server::AudioRenditionDecl>,
    ) -> Self {
        self.audio_renditions = value;
        self
    }

    /// Sets the source audio track of each audio rendition (issue #1428 slice
    /// 2b), enabling the split-mux when non-empty — a consuming builder.
    #[must_use]
    pub fn with_audio_rendition_sources(
        mut self,
        value: Vec<transmux::audio_profile::AudioTrackSelector>,
    ) -> Self {
        self.audio_rendition_sources = value;
        self
    }

    /// Sets the `NAME`/`LANGUAGE` overrides applied to detected closed
    /// captions (issue #1428) — a consuming builder.
    #[must_use]
    pub fn with_closed_caption_overrides(
        mut self,
        value: Vec<hls_runtime::server::ClosedCaptionDecl>,
    ) -> Self {
        self.closed_caption_overrides = value;
        self
    }

    /// Turns the WebVTT subtitle renditions built from a stream's teletext
    /// subtitle pages on or off (issue #1428; on by default) — a consuming
    /// builder.
    #[must_use]
    pub fn with_subtitles(mut self, value: bool) -> Self {
        self.subtitles = value;
        self
    }

    /// Whether this route builds teletext-to-WebVTT subtitle renditions.
    pub fn subtitles_enabled(&self) -> bool {
        self.subtitles
    }

    /// Sets the [`TrunkConfig`] used for sibling (audio/subtitle rendition)
    /// trunks built by [`Self::publish_program`] (issue #2554): capacities
    /// propagate to every sibling trunk.
    #[must_use]
    pub fn with_trunk_config(mut self, value: TrunkConfig) -> Self {
        self.trunk_config = value;
        self
    }

    /// The ring bounds applied to every sibling trunk this route builds.
    pub fn trunk_config(&self) -> &TrunkConfig {
        &self.trunk_config
    }

    /// Declares the HE-AAC profile of audio tracks (issue #1428) — a consuming
    /// builder; an empty list leaves every track as the source states it.
    #[must_use]
    pub fn with_audio_profiles(
        mut self,
        value: Vec<transmux::audio_profile::AudioProfileOverride>,
    ) -> Self {
        self.audio_profiles = value;
        self
    }

    /// `tracks` with this route's declared HE-AAC profiles applied
    /// ([`transmux::audio_profile::apply_overrides`]), logging what did not apply.
    pub(crate) fn with_declared_audio_profiles(&self, tracks: Vec<TrackSpec>) -> Vec<TrackSpec> {
        let applied = transmux::audio_profile::apply_overrides(&self.audio_profiles, tracks);
        for declared in &applied.unmatched {
            tracing::warn!(
                route = self.name.as_str(),
                selector = %declared.track,
                "audio_profiles entry matches no audio track; ignoring until one appears"
            );
        }
        for (declared, error) in &applied.refused {
            tracing::warn!(
                route = self.name.as_str(),
                selector = %declared.track,
                profile = %declared.audio_profile,
                %error,
                "audio_profiles entry cannot be applied to this track; leaving it as the source states it"
            );
        }
        applied.tracks
    }

    pub(crate) fn audio_rendition_sources(&self) -> &[transmux::audio_profile::AudioTrackSelector] {
        &self.audio_rendition_sources
    }

    pub(crate) fn audio_profiles_for_segmenter(
        &self,
    ) -> Vec<transmux::audio_profile::AudioProfileOverride> {
        self.audio_profiles.clone()
    }

    /// This route's configured container (see [`Self::with_container`]) —
    /// needed by [`crate::source::segment::drive_program_segmenters`] to pick
    /// the fMP4 (`LlHlsSegmenter`) or classic-TS
    /// (`transmux::ts_hls::StreamingTsHlsSegmenter`) segmenter path for every
    /// program on this route.
    pub(crate) fn container(&self) -> Container {
        self.container
    }

    /// This route's DVR archive config (see [`Self::with_dvr`]) — `Some`
    /// only when DVR recording is actually enabled
    /// (`crate::dvr::DvrConfig::enabled`), never `Some` with `enabled ==
    /// false`, so a caller never needs to check that field itself. Needed
    /// by [`crate::output::catchup::CatchupOutput`] (issue #900) to find
    /// the on-disk archive root — the recorder itself reads
    /// `self.dvr_config` directly, not through this accessor, since it is
    /// built once at [`Self::publish_program`] time.
    pub(crate) fn catchup_scans(&self) -> &std::sync::OnceLock<Arc<tokio::sync::Semaphore>> {
        &self.catchup_scans
    }

    pub(crate) fn multi_program(&self) -> bool {
        self.multi_program.load(std::sync::atomic::Ordering::SeqCst)
    }

    pub(crate) fn dvr_config(&self) -> Option<&crate::dvr::DvrConfig> {
        self.dvr_config.as_ref().filter(|c| c.enabled)
    }

    /// The reader of `archive`: `None` when DVR is off, the route name
    /// cannot name an archive, or `archive` is neither the default program's,
    /// one a program of this route records into, one parked for a successor,
    /// nor one the route found on disk when it started. One per archive and
    /// route, so its cache is released with the route; the bound keeps a
    /// request for an arbitrary `program_number` from growing the map.
    pub(crate) fn catchup_archive(
        &self,
        archive: crate::dvr::ProgramArchive,
    ) -> Option<Arc<dvr_runtime::fs::FsArchive>> {
        let dvr = self.dvr_config()?;
        let known = archive == crate::dvr::ProgramArchive::Default
            || self.archive_floors.lock().contains_key(&archive)
            || self.archive_faults.names(archive)
            || self.archive_predecessors.lock().contains_key(&archive)
            || self
                .programs
                .read()
                .values()
                .any(|serving| serving.archive() == Some(archive));
        if !known {
            return None;
        }
        let mut archives = self.catchup_archives.lock();
        if let Some(reader) = archives.get(&archive) {
            return Some(Arc::clone(reader));
        }
        let name = crate::dvr::program_archive_name(&self.name, archive).ok()?;
        let reader = Arc::new(dvr_runtime::fs::FsArchive::open(
            std::path::Path::new(&dvr.archive_root),
            &name,
            crate::dvr::archive_container(self.container),
            dvr.cache_limits(),
        ));
        archives.insert(archive, Arc::clone(&reader));
        Some(reader)
    }

    /// Test-only: how many archive readers [`Self::catchup_archive`] built.
    #[cfg(all(test, feature = "whip", feature = "whep"))]
    pub(crate) fn catchup_archive_count(&self) -> usize {
        self.catchup_archives.lock().len()
    }

    /// The live program recording into `archive`, resolved as
    /// [`Self::resolve_program`] resolves a program id.
    pub(crate) fn resolve_archive(&self, archive: crate::dvr::ProgramArchive) -> ProgramResolution {
        let programs = self.programs.read();
        match programs
            .values()
            .find(|serving| serving.archive() == Some(archive))
        {
            Some(serving) => ProgramResolution::Found(Arc::clone(serving)),
            None if programs.is_empty() => ProgramResolution::NotYetAnnounced,
            None => ProgramResolution::NotFound,
        }
    }

    /// This route's configured advertised-window depth (see
    /// [`Self::window_segments_cap`]'s own field doc) — needed by
    /// [`crate::source::segment::drive_program_segmenters`] to size a
    /// `StreamingTsHlsSegmenter`'s own internal rolling-playlist window
    /// consistently with every other per-route capacity.
    pub(crate) fn window_segments_cap(&self) -> NonZeroUsize {
        self.window_segments_cap
    }

    fn continue_numbering(
        &self,
        previous: Option<&ProgramContinuation>,
        lower_bounds: &[u64],
        program: ProgramId,
        trunk: &Arc<Trunk>,
    ) -> Option<(
        hls_runtime::server::HlsContinuation,
        dash_runtime::server::PresentationEpoch,
    )> {
        hls_runtime::server::HlsContinuation::after(previous.map(|p| p.tail), lower_bounds)
            .map_err(|e| e.to_string())
            .and_then(|hls| {
                dash_runtime::server::PresentationEpoch::successor(
                    previous.map(|p| p.epoch),
                    hls.media_sequence_offset(),
                    self.target_duration,
                    jiff::Timestamp::now(),
                )
                .map(|epoch| (hls, epoch))
                .map_err(|e| e.to_string())
            })
            .map_err(|error| {
                tracing::error!(
                    route = %self.name,
                    ?program,
                    %error,
                    "cannot continue this program's numbering; program not published"
                );
                self.release_publisher(program, trunk);
            })
            .ok()
    }

    fn relocate_default_archives(
        &self,
        programs: &BTreeMap<ProgramId, Arc<ProgramServing>>,
        program: ProgramId,
        multi_program: bool,
        dvb_service_id: Option<u16>,
    ) {
        if !multi_program || dvb_service_id.is_some() {
            return;
        }
        let Some(config) = self.dvr_config() else {
            return;
        };
        for (id, other) in programs {
            if *id != program
                && other.named_archive() == Some(crate::dvr::ProgramArchive::Default)
                && let Some(number) = other.program_number
            {
                other.move_archive(
                    crate::dvr::ProgramArchive::Program(number),
                    config,
                    self.container,
                );
            }
        }
    }

    fn release_publisher(&self, program: ProgramId, trunk: &Arc<Trunk>) {
        let mut active = self.active_publisher.write();
        if active
            .get(&program)
            .is_some_and(|owner| Arc::ptr_eq(owner, trunk))
        {
            active.remove(&program);
        }
    }

    /// Publish `program`'s `Trunk` into this route's registry, building its
    /// `ProgramServing` bundle (`HlsOrigin`+`DashState`) the first time —
    /// the ingest side's write. Two kinds of caller: every driver-backed
    /// `run_*`, via `crate::source::report_driver_progress`, once
    /// `media_plane::IngestDriver` reports `media_plane::SessionEvent::NewProgram`
    /// and mints a `Trunk` for it; and [`Self::publish_new_program`], which
    /// mints its own `Trunk` and calls this — this crate's own tests' way of
    /// getting a program registered without a real driver.
    ///
    /// A repeat call for a `program` already bound to the exact same `Arc`
    /// is a no-op (does not rebuild the bundle, which would silently discard
    /// whatever was already written through it) — `media_plane::IngestDriver`
    /// itself keeps one stable `Trunk` per `ProgramId` for the life of a
    /// session (a repeat `NewProgram` for an already-known program does not
    /// mint a second `Trunk`), so in practice this is called once per program
    /// with a stable `Arc`, then repeatedly as a harmless idempotent check.
    ///
    /// A call with a **different** `Arc` while `active_publisher` still holds
    /// a *different* `Trunk` for this `program` — not yet freed by
    /// [`Self::release_program`] — is a second, concurrent publisher trying
    /// to take over a program this route is already actively receiving from —
    /// rejected, not bound: `programs`' existing entry (and the
    /// publisher behind it) is left exactly as it was, and the rejected
    /// caller's own session is expected to be reaped once its driver-level
    /// admission loop notices it never got published (see
    /// `crate::source::report_driver_progress`, whose `Listener`-backed
    /// callers cap concurrent admission at `Listener::max_sessions` but do not
    /// themselves limit *this* route to one active publisher — this check is
    /// what does). Once the active publisher's session ends,
    /// [`Self::release_program`] frees `active_publisher`'s slot (**not**
    /// `programs`' — see that field's own doc), so a *subsequent*
    /// `publish_program` call — a legitimate reconnect, or a backup encoder
    /// taking over from a primary that just died — rebuilds `programs`' entry
    /// over the new `Trunk`, exactly like the plain, no-rival case.
    pub fn publish_program(&self, program: ProgramId, trunk: Arc<Trunk>) {
        {
            let mut active = self.active_publisher.write();
            match active.get(&program) {
                Some(owner) if Arc::ptr_eq(owner, &trunk) => {}
                Some(_) => {
                    tracing::warn!(
                        route = %self.name,
                        ?program,
                        "rejecting a second concurrent publisher for this program — \
                         this route is already receiving from another connection"
                    );
                    return;
                }
                None => {
                    active.insert(program, Arc::clone(&trunk));
                }
            }
        }
        let mut programs = self.programs.write();
        let already_bound = programs
            .get(&program)
            .is_some_and(|existing| Arc::ptr_eq(&existing.trunk, &trunk));
        if already_bound {
            return;
        }
        // A replacement for an already-served program (a reconnect over a
        // fresh `Trunk`, which numbers its segments from 1 again) continues
        // the previous origin's Media Sequence Number, so clients never see
        // it decrease (RFC 8216bis §6.2.2).
        // The same holds for the first program of a route that replaces another one.
        let previous = programs
            .get(&program)
            .map(|previous| previous.continuation())
            .or_else(|| self.predecessor.lock().get(&program).cloned());
        let program_number = program_number_of(&trunk);
        let dvb_service_id = self.dvr_config().and_then(|config| config.dvb_service_id);
        if dvb_service_id.is_none() && program_number.is_some() {
            let others = programs.iter().any(|(id, serving)| {
                *id != program
                    && serving
                        .program_number
                        .is_some_and(|n| Some(n) != program_number)
            });
            if others {
                self.multi_program.store(true, Ordering::SeqCst);
            }
        }
        let multi_program = self.multi_program.load(Ordering::SeqCst);
        let archive =
            crate::dvr::program_archive(program, program_number, dvb_service_id, multi_program)
                .map_or(ArchiveUse::Unnamed, |archive| {
                    if self.archive_faults.blocks(archive) {
                        ArchiveUse::Withheld(archive)
                    } else {
                        ArchiveUse::Recorded(archive)
                    }
                });
        let archive_predecessor =
            self.take_archive_predecessor(&programs, program, archive.recorded());
        let archive_floors = [
            u64::from(self.archive_floor(archive.named())),
            u64::from(self.archive_floor(program_number.map(crate::dvr::ProgramArchive::Program))),
        ];
        let archive_predecessor_next = archive_predecessor
            .as_ref()
            .map(|p| p.ll_hls.next_media_sequence().value());
        let lower_bounds: Vec<u64> = archive_predecessor_next
            .into_iter()
            .chain(archive_floors)
            .chain(self.retired_sequences.lock().get(&program).copied())
            .collect();
        let Some((hls_continuation, epoch)) =
            self.continue_numbering(previous.as_ref(), &lower_bounds, program, &trunk)
        else {
            return;
        };
        let serving = match ProgramServing::new(
            program,
            program_number,
            archive,
            Arc::clone(&trunk),
            self,
            epoch,
            hls_continuation,
            previous.as_ref(),
        ) {
            Ok(serving) => serving,
            Err(e) => {
                // An unservable configuration (e.g. a NaN target duration
                // that bypassed `Config::validate`): refuse to publish, and
                // give the publish slot back so a corrected retry can bind.
                tracing::error!(
                    route = %self.name,
                    ?program,
                    error = %e,
                    "cannot build this program's serving state; program not published"
                );
                self.release_publisher(program, &trunk);
                return;
            }
        };
        // The program that recorded into the same archive (a reconnect, or
        // the replaced route's) holds the archive directory's lock until this
        // program's first poll archives its tail and releases it.
        if serving.dvr_recording.load(Ordering::SeqCst)
            && let Some(previous) = archive_predecessor
        {
            *serving.predecessor.lock() = Some(previous);
        }
        self.relocate_default_archives(&programs, program, multi_program, dvb_service_id);
        serving.release_retained_in_time();
        if let Some(continued) = self.predecessor.lock().get_mut(&program) {
            continued.release_media();
        }
        let displaced = programs.insert(program, serving);
        if let Some(displaced) = &displaced {
            displaced.hand_over_retained();
        }
        if let Some(displaced) = displaced
            && let Some(displaced_archive) = displaced.archive()
            && archive != ArchiveUse::Recorded(displaced_archive)
            && displaced.dvr_recording.load(Ordering::SeqCst)
        {
            self.archive_predecessors
                .lock()
                .insert(displaced_archive, displaced);
        }
        self.program_notify.notify_waiters();
    }

    /// The recording program whose recorder a new program of `archive`
    /// registered as `program` takes over: the program it displaces when that
    /// recorded into the same archive, another program of this route still
    /// registered for that archive (a reconnect that renumbered the
    /// programs), or one parked for it.
    fn take_archive_predecessor(
        &self,
        programs: &BTreeMap<ProgramId, Arc<ProgramServing>>,
        program: ProgramId,
        archive: Option<crate::dvr::ProgramArchive>,
    ) -> Option<Arc<ProgramServing>> {
        let archive = archive?;
        let recording = |serving: &&Arc<ProgramServing>| {
            serving.archive() == Some(archive) && serving.dvr_recording.load(Ordering::SeqCst)
        };
        programs
            .get(&program)
            .filter(recording)
            .or_else(|| programs.values().find(recording))
            .cloned()
            .or_else(|| self.archive_predecessors.lock().remove(&archive))
    }

    /// Test-only: how many programs currently hold an `active_publisher`
    /// slot (M1's assertion that every scaffold exit path releases it).
    #[cfg(all(test, feature = "whip", feature = "whep"))]
    pub(crate) fn active_publisher_len(&self) -> usize {
        self.active_publisher.read().len()
    }

    /// Test-only: whether a fresh publisher for `program` would be accepted
    /// (i.e. the `active_publisher` slot is free) — the reconnect check I-E
    /// asserts.
    #[cfg(all(test, feature = "whip", feature = "whep"))]
    pub(crate) fn publish_program_is_free_for_test(&self, program: ProgramId) -> bool {
        !self.active_publisher.read().contains_key(&program)
    }

    /// Release `program`'s `active_publisher` slot, if (and only if)
    /// it still holds exactly `trunk` — the counterpart to
    /// [`Self::publish_program`]'s rejection of a second concurrent
    /// publisher, called once a driver-backed session that owned `trunk` has
    /// been reaped (see `crate::source::release_route`). Deliberately does
    /// **not** touch `programs`: the route keeps serving whatever
    /// that publisher last produced (exactly as it would have before this
    /// active-publisher check existed — a disconnected publisher's content
    /// was never un-served just because the connection ended), only a
    /// *future* [`Self::publish_program`] call is affected, letting a new
    /// publisher for the same `program` bind instead of being rejected. A
    /// no-op when `program`'s slot is already free, or held by a different
    /// `Trunk` (this session lost the take-over race in `publish_program`
    /// and so never held it) — so a caller may call this speculatively,
    /// exactly like [`Self::publish_program`].
    pub fn release_program(&self, program: ProgramId, trunk: &Arc<Trunk>) {
        let mut active = self.active_publisher.write();
        let still_owned = active
            .get(&program)
            .is_some_and(|owner| Arc::ptr_eq(owner, trunk));
        if still_owned {
            active.remove(&program);
        }
    }

    /// Take `program` off this route when it still serves `trunk`: the ingest
    /// driver gave the place of a program with no track left to a new one.
    /// Its recorder goes to the next program of the same archive, or is
    /// finished by [`Self::settle_archive_predecessors`], and a later
    /// publication of the same program numbers its segments above these.
    pub(crate) fn retire_program(&self, program: ProgramId, trunk: &Arc<Trunk>) {
        self.release_program(program, trunk);
        let mut programs = self.programs.write();
        if !programs
            .get(&program)
            .is_some_and(|serving| Arc::ptr_eq(&serving.trunk, trunk))
        {
            return;
        }
        let Some(serving) = programs.remove(&program) else {
            return;
        };
        drop(programs);
        self.retired_sequences
            .lock()
            .insert(program, serving.ll_hls.next_media_sequence().value());
        if serving.dvr_recording.load(Ordering::SeqCst)
            && let Some(archive) = serving.archive()
        {
            self.archive_predecessors.lock().insert(archive, serving);
        }
    }

    /// Free every program's `active_publisher` slot, leaving `programs`
    /// serving what was last published. For a supervisor whose attempt has
    /// ended: no publisher of this route is alive any more, so the next
    /// attempt's `publish_program` is a legitimate reconnect, not a rival.
    pub(crate) fn release_all_publishers(&self) {
        self.active_publisher.write().clear();
    }

    /// The `Trunk` of this route's lowest-numbered published program — the
    /// one push and WHEP egress follow — or `None` while nothing is published.
    fn first_trunk(&self) -> Option<Arc<Trunk>> {
        self.programs
            .read()
            .iter()
            .min_by_key(|(id, _)| **id)
            .map(|(_, serving)| serving.trunk())
    }

    /// Wait until at least one program is published on this route, then return
    /// the first program's `Trunk`. Used by push output tasks (issue #744).
    pub async fn await_first_trunk(&self) -> Arc<Trunk> {
        self.await_trunk_other_than(None).await
    }

    /// Wait until the route's first program is bound to a `Trunk` other than
    /// `current` (a source reconnect publishes a fresh `Trunk`, audit r07-C4,
    /// issue #1083), and return it. Push and WHEP egress use this to notice
    /// that the `Trunk` they were draining is dead and re-subscribe to the new
    /// one instead of going silent.
    pub async fn await_trunk_change(&self, current: &Arc<Trunk>) -> Arc<Trunk> {
        self.await_trunk_other_than(Some(current)).await
    }

    /// [`Self::resolve_program`], parking a `NotYetAnnounced` answer until a program is published
    /// or `timeout` passes when the route holds cold playlist requests (see
    /// [`Self::with_hold_cold_playlist`]); a timeout answers `NotYetAnnounced`.
    pub(crate) async fn resolve_program_held(
        &self,
        program: ProgramId,
        timeout: Duration,
    ) -> ProgramResolution {
        let deadline = tokio::time::Instant::now() + timeout;
        loop {
            let notified = self.program_notify.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            match self.resolve_program(program) {
                ProgramResolution::NotYetAnnounced if self.hold_cold_playlist => {}
                resolved => return resolved,
            }
            if tokio::time::timeout_at(deadline, notified).await.is_err() {
                return self.resolve_program(program);
            }
        }
    }

    async fn await_trunk_other_than(&self, current: Option<&Arc<Trunk>>) -> Arc<Trunk> {
        loop {
            // Register interest *before* looking, so a publish landing
            // between the check and the wait is not lost
            // (`Notify::notify_waiters` stores no permit).
            let notified = self.program_notify.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            if let Some(trunk) = self.first_trunk()
                && current.is_none_or(|c| !Arc::ptr_eq(c, &trunk))
            {
                return trunk;
            }
            notified.await;
        }
    }

    /// Test/plugin convenience: mint a fresh `Trunk` sized like this route's
    /// own configured ring capacities, publish it under `program` in one
    /// step, and return the `Arc<Trunk>` so a caller can also grab its own
    /// `media_plane::trunk::SegmentCursor`/`SegmentWriter` directly if it
    /// wants to feed or read raw data outside [`Self::add_segment`]/
    /// [`Self::add_part`]/[`Self::set_init`].
    ///
    /// There is no way to get an unpublished `Trunk` handle back from this
    /// type — the mint and the publish happen in the same call, so a caller
    /// can never forget the second half (the "publish-or-hang" footgun this
    /// module's own doc describes is structurally impossible now, not just
    /// avoided by convention).
    pub fn publish_new_program(&self, program: ProgramId) -> Arc<Trunk> {
        let trunk_config = crate::source::live_trunk_config(self.window_segments_cap);
        let trunk = Trunk::new(trunk_config);
        self.publish_program(program, Arc::clone(&trunk));
        trunk
    }

    /// Test-only: as [`Self::publish_new_program`], for a program whose
    /// tracks were declared under `program_number` (an MPTS service).
    #[cfg(all(test, feature = "whip", feature = "whep"))]
    pub(crate) fn publish_new_service(
        &self,
        program: ProgramId,
        program_number: u16,
    ) -> Arc<Trunk> {
        let trunk = Trunk::new(crate::source::live_trunk_config(self.window_segments_cap));
        if let Some(writer) = trunk.writer() {
            writer.set_tracks(vec![
                crate::testutil::video_spec(TrackId::new(1))
                    .with_program(transmux::ProgramNumber::new(program_number)),
            ]);
        }
        self.publish_program(program, Arc::clone(&trunk));
        trunk
    }

    /// Read-only lookup of `program`'s [`ProgramServing`] bundle, if
    /// registered. The shared implementation behind [`Self::resolve_program`]
    /// and every per-program convenience accessor below.
    pub(crate) fn serving(&self, program: ProgramId) -> Option<Arc<ProgramServing>> {
        self.programs.read().get(&program).cloned()
    }

    /// Resolve `program` against this route's registry — the egress side's
    /// read (see [`ProgramResolution`] for why this returns a three-way enum
    /// rather than `Option<Arc<ProgramServing>>`, and `programs`'s
    /// own doc for why the lock is a `RwLock`). Every migrated egress call
    /// site resolves through `crate::http::resolve_route_program`, which
    /// wraps this.
    pub(crate) fn resolve_program(&self, program: ProgramId) -> ProgramResolution {
        let programs = self.programs.read();
        match programs.get(&program) {
            Some(serving) => ProgramResolution::Found(Arc::clone(serving)),
            None if programs.is_empty() => ProgramResolution::NotYetAnnounced,
            None => ProgramResolution::NotFound,
        }
    }

    /// `program`'s sans-IO LL-HLS origin, if registered — `#[cfg(all(test, feature = "whip", feature = "whep"))]` only:
    /// used directly by this crate's own tests (e.g. `crate::source::segment`'s
    /// `render_playlist` helper); every HTTP-facing egress call site instead
    /// resolves the whole [`ProgramServing`] bundle via
    /// `crate::http::resolve_route_program` (trunk + `ll_hls` together,
    /// atomically, from one registry read), so this has no production caller.
    #[cfg(all(test, feature = "whip", feature = "whep"))]
    pub(crate) fn ll_hls(&self, program: ProgramId) -> Option<Arc<HlsOrigin>> {
        self.serving(program).map(|s| s.ll_hls())
    }

    /// Store `program`'s fMP4 init segment bytes — forwards to
    /// [`HlsOrigin::set_init`]. A no-op (logged) if `program` has not been
    /// published yet — there is nowhere for the bytes to land until
    /// [`Self::publish_program`]/[`Self::publish_new_program`] creates the
    /// bundle.
    pub fn set_init(&self, program: ProgramId, bytes: impl Into<Bytes>) {
        match self.serving(program) {
            Some(serving) => serving.set_init(bytes),
            None => tracing::warn!(?program, "RouteHandle::set_init: program not published yet"),
        }
    }

    pub(crate) fn set_init_from(
        &self,
        program: ProgramId,
        bytes: impl Into<Bytes>,
        first_segment: media_plane::ids::SegmentSeq,
    ) {
        match self.serving(program) {
            Some(serving) => serving.set_init_from(bytes, first_segment),
            None => tracing::warn!(
                ?program,
                "RouteHandle::set_init_from: program not published yet"
            ),
        }
    }

    /// Hand the caption streams detected in `program`'s video to its master
    /// playlist. `false` when the program is not published yet (the caller
    /// retries).
    pub fn note_closed_captions(
        &self,
        program: ProgramId,
        detected: Vec<broadcast_hls::InstreamId>,
    ) -> bool {
        match self.serving(program) {
            Some(serving) => {
                serving.ll_hls.set_detected_closed_captions(detected);
                true
            }
            None => false,
        }
    }

    /// Hand the `LANGUAGE` (BCP 47) the stream declares for each caption
    /// stream of `program` to its master playlist. `false` when the program
    /// is not published yet.
    pub fn note_closed_caption_languages(
        &self,
        program: ProgramId,
        languages: Vec<(broadcast_hls::InstreamId, String)>,
    ) -> bool {
        match self.serving(program) {
            Some(serving) => {
                serving
                    .ll_hls
                    .set_declared_closed_caption_languages(languages);
                true
            }
            None => false,
        }
    }

    pub(crate) fn set_part_target_ms(&self, program: ProgramId, part_target: Duration) -> bool {
        match self.serving(program) {
            Some(serving) => {
                serving.ll_hls.set_part_target(part_target);
                true
            }
            None => false,
        }
    }

    /// Publishes init bytes for one audio rendition of a programme; a programme not yet published is warned about, never created here.
    pub fn set_audio_init(&self, program: ProgramId, index: usize, bytes: impl Into<Bytes>) {
        match self.serving(program) {
            Some(serving) => serving.set_audio_init(index, bytes),
            None => tracing::warn!(
                ?program,
                "RouteHandle::set_audio_init: program not published yet"
            ),
        }
    }

    /// Sibling audio rendition servings for `program` (issue #1428 slice 2b).
    pub fn audio_servings(&self, program: ProgramId) -> Vec<AudioServing> {
        self.serving(program)
            .map(|s| s.audio_servings().to_vec())
            .unwrap_or_default()
    }

    /// Sibling subtitle rendition servings for `program` (issue #1428).
    pub fn subtitle_servings(&self, program: ProgramId) -> Vec<SubtitleServing> {
        self.serving(program)
            .map(|s| s.subtitle_servings())
            .unwrap_or_default()
    }

    /// Declares the subtitle renditions of the program served from `trunk`
    /// and returns their servings, in the order first declared (see
    /// `ProgramServing::declare_subtitles`).
    pub(crate) fn declare_subtitles_for_trunk(
        &self,
        trunk: &Trunk,
        decls: &[hls_runtime::server::SubtitleRenditionDecl],
        identities: &[String],
    ) -> Option<Vec<SubtitleServing>> {
        let serving = self
            .programs
            .read()
            .values()
            .find(|s| std::ptr::eq(std::sync::Arc::as_ptr(&s.trunk), trunk))
            .cloned()?;
        serving.declare_subtitles(decls, identities)
    }

    pub(crate) fn audio_renditions(&self) -> &[hls_runtime::server::AudioRenditionDecl] {
        &self.audio_renditions
    }

    pub(crate) fn audio_servings_for_trunk(&self, trunk: &Trunk) -> Vec<AudioServing> {
        self.programs
            .read()
            .values()
            .find(|s| std::ptr::eq(std::sync::Arc::as_ptr(&s.trunk), trunk))
            .map(|s| s.audio_servings().to_vec())
            .unwrap_or_default()
    }

    /// `program`'s fMP4 init segment bytes, if set and if `program` is
    /// registered.
    pub fn init_bytes(&self, program: ProgramId) -> Option<Bytes> {
        self.serving(program)?.init_bytes()
    }

    /// Record `program`'s track specs (issue #663 P4: DASH's `codecs` string
    /// derivation) — the one piece of codec metadata no `Trunk` ring holds. A
    /// no-op (logged) if `program` has not been published yet.
    pub fn set_track_specs(&self, program: ProgramId, specs: Vec<TrackSpec>) {
        self.record_track_specs(program, specs, None);
    }

    /// [`Self::set_track_specs`] for a track set that starts a new init
    /// generation at `first_segment`: the specs already recorded keep
    /// describing the segments before it.
    pub(crate) fn begin_track_specs(
        &self,
        program: ProgramId,
        specs: Vec<TrackSpec>,
        first_segment: media_plane::ids::SegmentSeq,
    ) {
        self.record_track_specs(program, specs, Some(first_segment));
    }

    fn record_track_specs(
        &self,
        program: ProgramId,
        specs: Vec<TrackSpec>,
        first_segment: Option<media_plane::ids::SegmentSeq>,
    ) {
        let specs = self.with_declared_audio_profiles(specs);
        match self.serving(program) {
            Some(serving) => {
                let mapped = crate::source::split_audio::resolve_sources(self, &specs);
                serving.set_track_specs(specs, &mapped, first_segment)
            }
            None => {
                tracing::warn!(
                    ?program,
                    "RouteHandle::set_track_specs: program not published yet"
                )
            }
        }
    }

    /// Record whether `program` has muxable media now. `false` after the
    /// source drops every muxable track; the segments already published and
    /// the specs describing them are untouched.
    pub(crate) fn set_tracks_active(&self, program: ProgramId, active: bool) {
        if let Some(serving) = self.serving(program) {
            serving.set_tracks_active(active);
        }
    }

    /// `true` while `program` has muxable media; `false` once the source has
    /// dropped every muxable track (and until it announces one again), or if
    /// `program` is not registered.
    pub fn has_active_tracks(&self, program: ProgramId) -> bool {
        self.serving(program).is_some_and(|s| s.tracks_active())
    }

    /// `program`'s recorded track specs — empty if `program` is not
    /// registered or none have been recorded yet.
    pub fn track_specs(&self, program: ProgramId) -> Vec<TrackSpec> {
        self.serving(program)
            .map(|s| s.track_specs())
            .unwrap_or_default()
    }

    /// Publish one live part (`transmux::ll_hls::LlHlsSegmenter::take_ready_parts`)
    /// into `program`'s `Trunk` live-part log. A no-op (logged) if `program`
    /// has not been published yet, or if its `Trunk`'s segment writer is
    /// already held by a real `crate::source::segment::ProgramSegmenter` (see
    /// `ProgramServing`'s own doc).
    pub fn add_part(&self, program: ProgramId, info: transmux::ll_hls::PartInfo) {
        match self.serving(program) {
            Some(serving) => serving.add_part(info),
            None => tracing::warn!(?program, "RouteHandle::add_part: program not published yet"),
        }
    }

    /// Publish one finished segment (`transmux::ll_hls::LlHlsSegmenter::take_ready_segments`)
    /// into `program`'s `Trunk` segment log. Returns [`AddSegmentError`]
    /// instead of publishing if `program` has not been published yet, if its
    /// `Trunk`'s segment writer is already held by a real
    /// `crate::source::segment::ProgramSegmenter`, or if the `Trunk` refused
    /// the segment.
    pub fn add_segment(
        &self,
        program: ProgramId,
        info: transmux::ll_hls::SegmentInfo,
    ) -> Result<(), AddSegmentError> {
        match self.serving(program) {
            Some(serving) => serving.add_segment(info),
            None => Err(AddSegmentError::ProgramNotPublished),
        }
    }

    /// `program`'s currently-resident closed-segment window, oldest first —
    /// the `Trunk`-drained replacement for `MediaStore::window_segments`.
    /// Empty if `program` is not registered.
    pub fn window_segments(&self, program: ProgramId) -> Vec<DashWindowSegment> {
        self.serving(program)
            .map(|serving| serving.window_segments())
            .unwrap_or_default()
    }

    /// Configured target full-segment duration, seconds — route-wide (every
    /// program on a route shares one segmenter configuration), so this needs
    /// no [`ProgramId`].
    pub fn target_duration(&self) -> Duration {
        self.target_duration
    }

    /// Configured LL-HLS part target — route-wide, see
    /// [`Self::target_duration`].
    pub fn part_target(&self) -> Duration {
        self.part_target
    }

    /// The wall-clock instant `program`'s presentation began (its first
    /// `Trunk` was minted; a reconnect keeps it) — `MPD@availabilityStartTime`'s source
    /// (`crate::output::dash`/`crate::output::ll_dash`, ISO/IEC 23009-1
    /// §5.3.1.2). `None` if `program` is not registered. Unlike
    /// [`Self::created_at`] it starts with ingest, not with the route.
    pub fn presentation_origin(&self, program: ProgramId) -> Option<jiff::Timestamp> {
        self.serving(program).map(|s| s.presentation_origin())
    }

    /// The DASH presentation epoch of `program`, or `None` when it is not registered.
    pub fn epoch(&self, program: ProgramId) -> Option<dash_runtime::server::PresentationEpoch> {
        self.serving(program).map(|s| s.epoch())
    }

    /// When this route was constructed (admin status only; NOT the DASH
    /// `availabilityStartTime` — see [`Self::presentation_origin`]).
    pub fn created_at(&self) -> jiff::Timestamp {
        self.created_at
    }

    /// This route's current [`HealthState`] — route-wide ingest health, not
    /// per-program.
    pub fn health(&self) -> HealthState {
        *self.health.lock()
    }

    /// Transition this route's [`HealthState`].
    ///
    /// Also mirrors the state into the `crate::prometheus::ROUTE_UP` gauge
    /// for this route's name: `Live` is reached from the ingest facade
    /// (`crate::source::report_driver_progress`), which has no route name of
    /// its own, so the supervisor — the only other writer — never saw the
    /// transition and the gauge never read `1` (issue #1083).
    pub fn set_health(&self, state: HealthState) {
        *self.health.lock() = state;
        if state.is_serving() {
            self.source_error.lock().take();
        }
        let up = if state.is_serving() { 1.0 } else { 0.0 };
        metrics::gauge!(crate::prometheus::ROUTE_UP, "route" => self.name.clone()).set(up);
    }

    /// Finish every recorder of this route for good (a removed route, or the
    /// process shutting down): each one's final polls archive what it closed
    /// but had not archived and close its open period with
    /// `#EXT-X-ENDLIST`, then every archive of the route is brought within
    /// its retention limits and released. Runs on the blocking pool; call it
    /// once the route's ingest has stopped.
    pub(crate) async fn finish_dvr(&self) {
        let Some(config) = self.dvr_config().filter(|c| c.enabled).cloned() else {
            return;
        };
        let mut servings: Vec<Arc<ProgramServing>> =
            self.programs.read().values().cloned().collect();
        servings.extend(std::mem::take(&mut *self.archive_predecessors.lock()).into_values());
        let name = self.name.clone();
        let container = self.container;
        let unreadable = self.archive_faults.untouchable();
        let finish = move || {
            for serving in &servings {
                serving.retire_recorder();
            }
            if let Some(unreadable) = unreadable {
                crate::dvr::prune_family(&config, &name, container, &|archive| {
                    unreadable.contains(&archive)
                });
            }
        };
        if let Err(e) = tokio::task::spawn_blocking(finish).await {
            tracing::error!("DVR final flush task failed: {e}; recording may be incomplete");
        }
    }

    /// Drain every published program's DVR pinning cursor (if DVR is
    /// enabled on this route) — called by
    /// [`crate::source::advance_route`] once per iteration, after
    /// `drive_program_segmenters` has published any new segments.
    ///
    /// Async (issue #1083, W3): each program's persist runs on the blocking
    /// pool rather than on the calling runtime worker. Programs are drained
    /// sequentially so their recordings stay in publish order.
    pub(crate) async fn drain_dvr(&self) {
        let servings: Vec<Arc<ProgramServing>> = self.programs.read().values().cloned().collect();
        for serving in servings {
            serving.poll_dvr().await;
        }
    }

    /// Feed raw TS bytes to every published program's DVR recorder for EIT
    /// p/f tracking (issue #903) — called by the TS-carrying ingest
    /// sources (`source::ts_udp`/`source::ts_http`/`source::srt`) with
    /// exactly the same bytes they feed their `IngestDriver`. A no-op for
    /// every route with DVR disabled or `DvrConfig::dvb_service_id` unset
    /// — which is every non-DVB source, since only `source::ts_udp`/
    /// `source::ts_http`/`source::srt` call this at all.
    ///
    /// This route's `DvrConfig` (including `dvb_service_id`) is shared
    /// across every program on the route, so on a genuinely multi-program
    /// (MPTS) route every program's recorder sees the same bytes and only
    /// the one tracking a matching `service_id` reacts — see the module
    /// doc on `dvr` for this limitation.
    pub(crate) fn feed_si_ts(&self, ts_bytes: &[u8]) {
        let programs = self.programs.read();
        for serving in programs.values() {
            serving.feed_si(ts_bytes);
        }
    }
}

/// Conversion helper so [`RouteHandle::with_declared_bandwidth_bps`] accepts
/// either a `u64` or an `Option<u64>`.
pub trait IntoDeclaredBandwidth {
    /// Converts a `u64` or `Option<u64>` into the optional declared bandwidth.
    fn into_declared_bandwidth(self) -> Option<u64>;
}

impl IntoDeclaredBandwidth for u64 {
    fn into_declared_bandwidth(self) -> Option<u64> {
        Some(self)
    }
}

impl IntoDeclaredBandwidth for Option<u64> {
    fn into_declared_bandwidth(self) -> Option<u64> {
        self
    }
}

impl AsRef<RouteHandle> for RouteHandle {
    fn as_ref(&self) -> &RouteHandle {
        self
    }
}
