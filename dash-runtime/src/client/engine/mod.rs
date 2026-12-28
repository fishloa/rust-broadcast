//! [`DashClient`]: the sans-IO engine for static (VOD) and dynamic (live)
//! presentations. The live half (clock ladder, refresh, join, availability)
//! is in `live`.

mod alt;
mod live;
mod place;

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::sync::Arc;
use std::time::Duration;

use broadcast_core::ids::TrackId;
use broadcast_core::timescale::Timescale;
use container_probe::segment;
use jiff::{SignedDuration, Timestamp as WallTimestamp};
use transmux::TrackSpec;
use url::Url;

use self::place::Place;
use super::action::{Action, RepId, ResourceId};
use super::config::{DashConfig, PullLimits};
use super::demux::{self, SegmentStage, Staged};
use super::error::{Error, FailureClass, FailureKind, FatalKind, Rejection, Result};
use super::meta::ResponseMeta;
use super::output::{AudioRendition, DropCause, ManifestSelection, Notice, Output, VariantInfo};
use crate::address::base_index;
use crate::address::{AddressError, PlanError, PlanOptions, SegmentPlan, plan_representation};
use crate::mpd::urls::{BaseCandidate, REQUEST_MPD_LINK, append_query, representation_candidates};
use crate::selection::{RepRef, Selection, SetClass, select};
use crate::timing::clock::UtcClock;
use crate::timing::period::{duration_micros, period_timings};
use broadcast_core::ParseWith;
use broadcast_core::range::ByteRange;
use broadcast_core::stage::Instant;
use broadcast_dash::descriptors::SCHEME_PERIOD_CONTINUITY;
use broadcast_dash::error::Unsupported;
use broadcast_dash::inherit::{SegmentInfo, effective_common, resolve_segment_info};
use broadcast_dash::{ByteRangeSpec, Descriptor, Mpd, PresentationType};
use broadcast_net::failures::Failure;
use broadcast_net::failures::{Attempts, FailureCounter, Verdict, verdict};
use broadcast_net::range_conv::byte_range_from_spec;
use broadcast_net::url_ref;
use broadcast_net::weighted_queue::WeightedQueue;

const START_WITH_SAP_1: u8 = 1;
const START_WITH_SAP_2: u8 = 2;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Phase {
    NeedMpd,
    Running,
    Ended,
    Fatal,
}

enum Candidate {
    Ready(i128),
    Wait(i128),
    Idle,
    Unaddressable(&'static str),
}

/// The media end of the last list of a Representation accepted, in
/// `@timescale` ticks of that list.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(super) struct Tail {
    pub(super) end: u64,
    pub(super) timescale: Timescale,
    period_start_us: i128,
    number: u64,
    /// `@publishTime` of the MPD this list came in, when it said one.
    published: Option<jiff::Timestamp>,
}

impl Tail {
    /// Media end of the last segment listed in `plan`.
    pub(super) fn of(plan: &SegmentPlan) -> Option<Self> {
        let last = plan.len()?.checked_sub(1)?;
        let seg = plan.get(last).ok().flatten()?;
        Some(Self {
            end: seg.time_ticks.saturating_add(seg.duration_ticks),
            timescale: seg.timescale,
            period_start_us: plan.period_start_micros(),
            number: seg.number,
            published: None,
        })
    }

    /// Notes `@publishTime` of the MPD the list came in.
    pub(super) fn published_in(mut self, published: Option<jiff::Timestamp>) -> Self {
        self.published = published;
        self
    }

    /// Keeps the newest `@publishTime` seen among the lists accepted.
    pub(super) fn newest_published(self, older: Option<Self>) -> Self {
        let published = older.and_then(|o| o.published).max(self.published);
        Self { published, ..self }
    }

    /// Whether `published` lies before the `@publishTime` of the MPD this list
    /// came in: an older copy of the MPD from an edge that lags.
    pub(super) fn is_older_than(&self, published: Option<jiff::Timestamp>) -> bool {
        matches!((published, self.published), (Some(n), Some(o)) if n < o)
    }

    /// Whether `plan` ends after this tail by more than `tolerance`, in
    /// microseconds.
    pub(super) fn lies_after(&self, plan: &SegmentPlan, tolerance: i128) -> bool {
        let Some(other) = Self::of(plan) else {
            return false;
        };
        if other.timescale != self.timescale || other.period_start_us != self.period_start_us {
            return false;
        }
        let ahead = i128::from(other.end).saturating_sub(i128::from(self.end));
        if ahead <= 0 {
            return false;
        }
        crate::timing::availability::ticks_to_micros(ahead, self.timescale) > tolerance
    }

    /// Whether `plan` ends before this tail by more than `tolerance`, in
    /// microseconds.
    pub(super) fn lies_before(&self, plan: &SegmentPlan, tolerance: i128) -> bool {
        let Some(other) = Self::of(plan) else {
            return false;
        };
        if other.timescale != self.timescale || other.period_start_us != self.period_start_us {
            return false;
        }
        let end = i128::from(self.end);
        let then = i128::from(other.end);
        let ticks = then.saturating_sub(end);
        if ticks >= 0 || other.number < self.number {
            return false;
        }
        let behind = crate::timing::availability::ticks_to_micros(-ticks, self.timescale);
        behind > tolerance
    }
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
struct InitKey {
    url: Url,
    range: Option<ByteRange>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum InitState {
    Wanted,
    InFlight,
    Ready,
}

struct InitEntry {
    state: InitState,
    bytes: Option<Arc<Vec<u8>>>,
    specs: Vec<TrackSpec>,
    skipped_reported: BTreeSet<(Option<u32>, String)>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ReqKind {
    Init,
    Index,
    Segment,
}

struct ReqInfo {
    rep: RepId,
    reference: String,
    range: Option<ByteRange>,
    kind: ReqKind,
    avail_from: Option<WallTimestamp>,
    avail_until: Option<WallTimestamp>,
    /// A Media Segment's place and its duration (CMCD `d` and `nor`).
    segment: Option<(Place, core::time::Duration)>,
    /// End of a Media Segment, presentation time in microseconds.
    end_us: Option<i128>,
}

struct IndexReq {
    range: ByteRangeSpec,
}

struct RepState {
    id: RepId,
    at: RepRef,
    candidates: Vec<BaseCandidate>,
    cand: usize,
    cand_failures: u32,
    query: Option<String>,
    params: crate::mpd::urls::RequestParams,
    plan: Option<SegmentPlan>,
    index: Option<IndexReq>,
    init_key: InitKey,
    next_issue: u64,
    start_time: Option<SignedDuration>,
    dead: bool,
    set_id: Option<u64>,
    set_pos: usize,
    rep_key: String,
    joined: bool,
    /// Whether a superseded representation was drained and its plan freed.
    released: bool,
    /// Whether a seek target has been applied to `next_issue`.
    positioned: bool,
    /// The segment before `next_issue`; a new MPD's plan is entered after it.
    last: Option<Place>,
    /// End of the media timeline of the last list accepted for this Representation.
    tail: Option<Tail>,
    /// [`ResourceId::Segment`]'s number of the last segment requested.
    last_number: Option<u64>,
    demux: Option<SegmentStage>,
}

enum SlotState {
    Issued,
    Held(Vec<u8>),
    Staged(Staged),
    Skipped { marker: bool },
    Marker,
}

struct Slot {
    id: Option<ResourceId>,
    rep: usize,
    state: SlotState,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
struct TrackIdentity {
    kind: SetClass,
    set_id: Option<u64>,
    group: Option<u64>,
    lang: Option<String>,
    roles: Vec<(String, Option<String>)>,
}

struct Lane {
    kind: SetClass,
    set_id: Option<u64>,
    identity: TrackIdentity,
    reps: Vec<RepState>,
    queue: VecDeque<Slot>,
    base: u32,
    count: u32,
    announced_rep: Option<usize>,
    announced_init: Option<InitKey>,
    expired_run: u32,
    /// End of the latest Media Segment this lane requested, presentation
    /// time in microseconds.
    issued_end_us: i128,
    gap: Gap,
    /// Whether the last answer for a segment was a failure.
    failing: bool,
    /// Where in its Period the lane goes on, carrying on from the lane of
    /// the Period before (microseconds from the Period start).
    resume_us: Option<i128>,
}

/// Whether media of a lane is missing since its last samples.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Gap {
    None,
    /// [`Output::Discontinuity`] says so.
    Reported,
    /// More is missing since, with output of another lane in between.
    Grown,
}

impl Lane {
    fn places(&self) -> usize {
        self.queue
            .iter()
            .filter(|s| !matches!(s.state, SlotState::Marker))
            .count()
    }

    fn current(&self) -> Option<&RepState> {
        self.reps.last().filter(|r| !r.dead)
    }

    fn skip_to_end(&mut self) {
        if let Some(rep) = self.reps.last_mut()
            && let Some(len) = rep.plan.as_ref().and_then(SegmentPlan::len)
        {
            rep.next_issue = rep.next_issue.max(len);
            rep.joined = true;
        }
    }

    fn exhausted(&self) -> bool {
        match self.current() {
            None => true,
            Some(rep) => rep
                .plan
                .as_ref()
                .is_some_and(|p| p.len().is_some_and(|n| rep.next_issue >= n)),
        }
    }
}

struct PeriodRun {
    index: usize,
    id: Option<String>,
    start_us: i128,
    lanes: Vec<Lane>,
    selection: Selection,
    notices: Vec<Output>,
    /// Reports for the notices above, published with them so a policy sees
    /// the loss at the same point in the output order.
    damage: Vec<broadcast_core::damage::Damage>,
    started: bool,
    issue_done: bool,
    finished: bool,
    /// Where a seek put the playhead, from the Period start, in
    /// microseconds; each Representation starts at the segment holding it.
    seek_us: Option<i128>,
    /// Samples presented before this Period-relative time are cut (a seek
    /// or a return lands inside a segment).
    trim_from_us: Option<i128>,
    /// Samples presented from this Period-relative time on are cut (an
    /// Alternative MPD event executes there).
    trim_until_us: Option<i128>,
    /// Where playback of this run started (a seek target or a live join),
    /// Period-relative.
    entry_us: Option<i128>,
    /// End of the latest sample output, Period-relative.
    emitted_until_us: i128,
    /// Whether `trim_until_us` dropped samples.
    cut_dropped: bool,
}

/// The Representations a Period was playing.
struct Kept {
    index: usize,
    video: Option<RepRef>,
    audio: Option<RepRef>,
}

/// A Linked Period (5.3.2.6) whose imported MPD is not resolved yet.
struct PendingImport {
    id: u32,
    period: usize,
    url: Url,
    /// Playhead position, in microseconds, from which it may be requested
    /// (Table 5).
    ready_us: i128,
}

struct PrevPeriod {
    id: Option<String>,
    lanes: Vec<(SetClass, Option<u64>, InitKey)>,
}

/// The sizes of a [`DashClient`]'s bookkeeping, see [`DashClient::state_size`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[non_exhaustive]
pub struct StateSize {
    /// Period runs held (finished ones are dropped).
    pub periods: usize,
    /// Resources with a request on record.
    pub requests: usize,
    /// Requests awaiting an answer.
    pub inflight: usize,
    /// Failed resources awaiting the caller's retry.
    pub parked: usize,
    /// Resources with a consecutive-failure count.
    pub failures: usize,
    /// Delivered resources remembered for duplicate detection.
    pub done: usize,
    /// Initialization Segments held.
    pub inits: usize,
    /// Representations indexed.
    pub reps: usize,
    /// Representation states held by the lanes, superseded ones included.
    pub rep_states: usize,
    /// Fetches queued for the next poll.
    pub queued: usize,
    /// Outputs not yet drained.
    pub outputs: usize,
    /// Live-only bookkeeping entries (early waits, missing-segment flags).
    pub live: usize,
    /// Alternative MPD events held in the scheduler tables.
    pub alt_events: usize,
    /// Track identities holding an allocated `TrackId` range (current and previous Period only).
    pub track_identities: usize,
}

/// The sans-IO DASH client for static and dynamic presentations.
///
/// Drive it like `hls_runtime::client::HlsClient`: call [`DashClient::poll`]
/// for the next fetch, perform it, feed the result to the matching `on_*`
/// call (or [`DashClient::on_failure`]), and drain
/// [`DashClient::next_output`]. The core never opens a socket and never
/// reads a clock; the `now` arguments are the caller's monotonic clock.
/// A static presentation ignores it; a dynamic one maps it to UTC through an
/// anchor (a `UTCTiming` sample the client takes through its own requests,
/// [`DashClient::set_wall_clock`], or the MPD response `Date`) and uses that
/// to join near the live edge, never request a segment before it exists,
/// refresh the MPD and classify early, expired and missing segments. After
/// each batch of calls ask [`DashClient::next_deadline`] when to call
/// [`DashClient::poll`] again if nothing else happens first.
pub struct DashClient {
    cfg: PullLimits,
    dash: DashConfig,
    mpd_url: Url,
    doc_url: Option<Url>,
    /// The origin and scheme pin of the presentation being played. An
    /// alternative presentation keeps the main MPD's pin while resolving
    /// its own URLs against its document.
    policy_doc: Option<Url>,
    mpd_query: Option<String>,
    phase: Phase,
    want_mpd: bool,
    mpd_inflight: bool,
    mpd: Option<Mpd>,
    /// Linked Periods awaiting their imported MPD, in document order.
    pending_imports: Vec<PendingImport>,
    import_inflight: Option<u32>,
    /// Presentation time, in microseconds, of the latest Media Segment start
    /// requested: the playhead a Linked Period's resolution waits for.
    issued_us: i128,
    /// The last MPD request: the MPD URL, the URL sent with its Annex I
    /// parameters, and the query those parameters added.
    mpd_sent: Option<(Url, Url, Option<String>)>,
    periods: Vec<PeriodRun>,
    issue: usize,
    deliver: usize,
    next_rep: u32,
    next_track_id: u32,
    track_ids: BTreeMap<TrackIdentity, (u32, u32)>,
    previous_identities: Vec<TrackIdentity>,
    reqs: BTreeMap<ResourceId, ReqInfo>,
    queue: VecDeque<ResourceId>,
    inflight: BTreeSet<ResourceId>,
    parked: BTreeSet<ResourceId>,
    failures: FailureCounter<ResourceId, ()>,
    done: BTreeSet<ResourceId>,
    inits: BTreeMap<InitKey, InitEntry>,
    rep_loc: BTreeMap<RepId, (usize, usize, usize)>,
    outputs: WeightedQueue<Output>,
    max_queued_output_bytes: core::num::NonZeroUsize,
    /// What each damage report means for this presentation.
    damage_policy: broadcast_core::damage::DamagePolicy,
    announced_tracks: Option<String>,
    prev: Option<PrevPeriod>,
    any_started: bool,
    outstanding: usize,
    notices_sent: Vec<Notice>,
    /// Timeline run breaks already reported, by representation and break.
    reported_boundaries: std::collections::BTreeSet<BoundaryKey>,
    clock: UtcClock,
    mpd_failures: Attempts,
    live: Option<live::Live>,
    next_utc_id: u32,
    last_was_discontinuity: bool,
    remembered_done: VecDeque<ResourceId>,
    /// The session id the host generated for CMCD (Table K.8 step 2).
    cmcd_session: Option<String>,
    /// CMCD values only the host knows.
    cmcd_host: crate::cmcd::CmcdPayload,
    /// Alternative MPD events: schedulers, resolutions, the presentation
    /// playing (5.16).
    alt: alt::AltState,
    /// First id of this client's `RepId`, `UtcId` and imported-MPD ranges
    /// (non-zero for the client playing an alternative presentation).
    id_base: u32,
    /// Presentation time no segment of this client may start at (the end
    /// of an alternative presentation's APDA), microseconds.
    stop_at_us: Option<i128>,
    /// Whether a segment was held back at `stop_at_us`.
    stop_reached: bool,
    /// End of the latest Media Segment requested, presentation time in
    /// microseconds.
    issued_end_us: i128,
    /// The `now` of the last call that had one.
    last_now: Instant,
    /// Non-linear selections already dispatched.
    selections_seen: BTreeSet<(Option<String>, Option<u64>, core::time::Duration)>,
    /// Supplementary video Preselections already dispatched.
    supplementary_seen: BTreeSet<(Option<String>, Option<String>)>,
}

fn output_weight(output: &Output) -> usize {
    match output {
        Output::Samples { samples, .. } => transmux::samples_weight(samples),
        _ => 1,
    }
}

pub(crate) fn filter_candidates(
    candidates: Vec<BaseCandidate>,
    doc_url: Option<&Url>,
    cross_origin_urls: bool,
) -> Vec<BaseCandidate> {
    if cross_origin_urls {
        return candidates;
    }
    let Some(doc) = doc_url else {
        return candidates;
    };
    candidates
        .into_iter()
        .filter(|c| {
            c.resolve(Some(doc), "")
                .ok()
                .and_then(|r| match r {
                    crate::mpd::base_url::ResolvedRef::Absolute(u) => Some(u),
                    crate::mpd::base_url::ResolvedRef::Relative(_) => None,
                })
                .map(|p| url_ref::same_origin(doc, &p))
                .unwrap_or(false)
        })
        .collect()
}

fn address_name(e: &AddressError) -> &'static str {
    match e {
        AddressError::InvalidTemplate { .. } => "invalid_template",
        AddressError::MissingTemplateValue { .. } => "missing_template_value",
        AddressError::Unsupported(u) => u.name(),
        AddressError::MissingMediaTemplate => "missing_media_template",
        AddressError::MissingDuration => "missing_duration",
        AddressError::TimelineNotIncreasing { .. } => "timeline_not_increasing",
        AddressError::NumberNotIncreasing { .. } => "number_not_increasing",
        AddressError::TimelineTooLong { .. } => "timeline_too_long",
        AddressError::ListTimelineMismatch { .. } => "list_timeline_mismatch",
        AddressError::Sidx(_) => "bad_sidx",
        AddressError::SidxZeroTimescale => "sidx_zero_timescale",
        AddressError::Overflow => "overflow",
        AddressError::IndexRequired => "index_required",
        AddressError::EmptySegmentUrl => "empty_segment_url",
        AddressError::ZeroSegmentDuration => "zero_segment_duration",
        _ => "unsupported_feature",
    }
}

fn plan_error_name(e: &PlanError) -> &'static str {
    match e {
        PlanError::NoSuchRepresentation => "no_such_representation",
        PlanError::Inherit(_) => "inherit",
        PlanError::Address(a) => address_name(a),
        PlanError::PeriodUnresolved => "period_unresolved",
        PlanError::MissingAvailabilityStartTime => "missing_availability_start_time",
    }
}

fn range_pair(r: Option<ByteRangeSpec>) -> std::result::Result<Option<ByteRange>, DropCause> {
    r.map(|r| byte_range_from_spec(r).map_err(|u| DropCause::Addressing(u.name())))
        .transpose()
}

/// The requested end of the lane, among the previous Period's `(kind,
/// AdaptationSet@id, end)`, that a new lane of `kind` and `set_id` continues.
/// Adaptation Sets of two Periods with the same `@id` are associated
/// (ISO/IEC 23009-1:2026 5.3.2.4, `private/specs-verified/dash/23009-1-2026/05-3-2-period.md`),
/// so that lane is the counterpart (the clause also asks for equivalent Asset
/// Identifiers, which are not compared here). Without one, the only lane of the same
/// kind is: the media timeline it requested still goes on. With several of
/// that kind and none associated there is no counterpart, and the lane
/// starts as a new one.
fn counterpart_end(
    ends: &[(SetClass, Option<u64>, i128)],
    kind: SetClass,
    set_id: Option<u64>,
) -> Option<i128> {
    if set_id.is_some()
        && let Some((_, _, end)) = ends.iter().find(|(k, id, _)| *k == kind && *id == set_id)
    {
        return Some(*end);
    }
    let mut same_kind = ends.iter().filter(|(k, _, _)| *k == kind);
    match (same_kind.next(), same_kind.next()) {
        (Some((_, _, end)), None) => Some(*end),
        _ => None,
    }
}

/// The segment of `plan` holding `at_us`, from the Period start.
fn index_holding(plan: &SegmentPlan, at_us: i128) -> u64 {
    let at = SignedDuration::from_micros(i64::try_from(at_us).unwrap_or(i64::MAX));
    plan.index_at_or_before(at).ok().flatten().unwrap_or(0)
}

/// The first segment of `plan` that does not end by `end_us`, from the Period
/// start.
fn index_after(plan: &SegmentPlan, end_us: i128) -> u64 {
    let index = index_holding(plan, end_us);
    match plan.get(index) {
        Ok(Some(s)) if s.start.as_micros() + duration_micros(s.duration) <= end_us => {
            index.saturating_add(1)
        }
        _ => index,
    }
}

fn continuity_signals(set: &broadcast_dash::AdaptationSet, previous: &str) -> bool {
    let named = |d: &Descriptor| {
        d.scheme_id_uri == SCHEME_PERIOD_CONTINUITY && d.value.as_deref() == Some(previous)
    };
    set.supplemental_properties.iter().any(named) || set.essential_properties.iter().any(named)
}

/// What a [`DashClient`] is configured by: the MPD it follows, the playback
/// configuration and the pull limits.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct DashClientConfig {
    /// The MPD URL to follow.
    pub mpd_url: Url,
    /// Playback configuration.
    pub dash: DashConfig,
    /// Bounds on what the client pulls.
    pub limits: PullLimits,
    /// What each damage report means: `Report` (the default for everything)
    /// publishes it as [`Output::Damage`] and keeps playing; `Fail` ends the
    /// presentation with `Fatal(FatalKind::Damage)` carrying the same report.
    pub damage_policy: broadcast_core::damage::DamagePolicy,
}

impl DashClientConfig {
    /// A config following `mpd_url` with the caller's [`DashConfig`] and
    /// [`PullLimits`] (whose `max_queued_output_bytes` is the output bound).
    pub fn new(mpd_url: Url, dash: DashConfig, limits: PullLimits) -> Self {
        DashClientConfig {
            mpd_url,
            dash,
            limits,
            damage_policy: broadcast_core::damage::DamagePolicy::default(),
        }
    }

    /// Replace [`DashClientConfig::dash`].
    #[must_use]
    pub fn with_dash(mut self, dash: DashConfig) -> Self {
        self.dash = dash;
        self
    }

    /// Replace [`DashClientConfig::limits`].
    #[must_use]
    pub fn with_limits(mut self, limits: PullLimits) -> Self {
        self.limits = limits;
        self
    }

    /// Set what each damage report means (see [`DashClientConfig::damage_policy`]).
    #[must_use]
    pub fn with_damage_policy(
        mut self,
        damage_policy: broadcast_core::damage::DamagePolicy,
    ) -> Self {
        self.damage_policy = damage_policy;
        self
    }
}

/// One reported `SegmentTimeline` gap: (period, set, representation, media
/// time it ends at, ticks).
type BoundaryKey = (usize, usize, usize, u64, u64);

fn boundary_key(at: RepRef, ends_at: u64, ticks: u64) -> BoundaryKey {
    (at.period, at.set, at.rep, ends_at, ticks)
}

/// Forget the reported gaps of `at` that its plan no longer carries: a live
/// window slides past them, so keeping them would grow the set by one key per
/// gap.
fn retain_current_boundaries(
    reported: &mut std::collections::BTreeSet<BoundaryKey>,
    at: RepRef,
    current: &std::collections::BTreeSet<BoundaryKey>,
) {
    reported.retain(|key| {
        (key.0, key.1, key.2) != (at.period, at.set, at.rep) || current.contains(key)
    });
}

/// `url` without a trailing `applied` query the client added itself: a
/// redirect that keeps the query must not make the parameters part of the
/// MPD URL, or the next request would carry them twice.
fn without_query_suffix(mut url: Url, applied: &str) -> Url {
    let kept = match url.query() {
        Some(q) if q == applied => None,
        Some(q) => match q
            .strip_suffix(applied)
            .and_then(|rest| rest.strip_suffix(PARAMETER_SEPARATOR))
        {
            Some(rest) => Some(rest.to_owned()),
            None => return url,
        },
        None => return url,
    };
    url.set_query(kept.as_deref());
    url
}

/// Annex I.3.5.2: the separator between parameters of a query.
const PARAMETER_SEPARATOR: char = '&';

impl DashClient {
    /// A client for the MPD in `config`. Performs no I/O.
    #[must_use]
    pub fn new(config: DashClientConfig) -> Self {
        let DashClientConfig {
            mpd_url,
            dash,
            limits,
            damage_policy,
        } = config;
        let max_queued_output_bytes = limits.max_queued_output_bytes;
        let doc_url = Some(mpd_url.clone());
        let mpd_query = mpd_url.query().map(str::to_owned);
        Self {
            cfg: limits,
            dash,
            mpd_url,
            doc_url,
            policy_doc: None,
            mpd_query,
            phase: Phase::NeedMpd,
            want_mpd: true,
            mpd_inflight: false,
            mpd: None,
            pending_imports: Vec::new(),
            import_inflight: None,
            issued_us: 0,
            mpd_sent: None,
            periods: Vec::new(),
            issue: 0,
            deliver: 0,
            next_rep: 0,
            next_track_id: 1,
            track_ids: BTreeMap::new(),
            previous_identities: Vec::new(),
            reqs: BTreeMap::new(),
            queue: VecDeque::new(),
            inflight: BTreeSet::new(),
            parked: BTreeSet::new(),
            failures: FailureCounter::new(),
            mpd_failures: Attempts::default(),
            done: BTreeSet::new(),
            inits: BTreeMap::new(),
            rep_loc: BTreeMap::new(),
            outputs: WeightedQueue::new(output_weight),
            max_queued_output_bytes,
            damage_policy,
            announced_tracks: None,
            prev: None,
            any_started: false,
            outstanding: 0,
            notices_sent: Vec::new(),
            reported_boundaries: std::collections::BTreeSet::new(),
            clock: UtcClock::new(),
            live: None,
            next_utc_id: 0,
            last_was_discontinuity: false,
            remembered_done: VecDeque::new(),
            cmcd_session: None,
            cmcd_host: crate::cmcd::CmcdPayload::new(),
            alt: alt::AltState::default(),
            id_base: 0,
            stop_at_us: None,
            stop_reached: false,
            issued_end_us: 0,
            last_now: Instant::ZERO,
            selections_seen: BTreeSet::new(),
            supplementary_seen: BTreeSet::new(),
        }
    }

    /// The playhead of this sans-IO client: the presentation time, from the
    /// presentation start, of the latest Media Segment requested.
    #[must_use]
    pub fn playhead(&self) -> Duration {
        Duration::from_micros(u64::try_from(self.issued_us.max(0)).unwrap_or(u64::MAX))
    }

    /// Set the CMCD session id (CTA-5004-B `sid`): the UUID the host
    /// generated for the session, used when the MPD names none (ISO/IEC
    /// 23009-1:2026 Table K.8). The core has no random source, so without
    /// it and without an MPD value no `sid` is reported.
    pub fn set_cmcd_session(&mut self, session_id: String) {
        self.cmcd_session = Some(session_id);
    }

    /// Set the CMCD values only the host knows (buffer length, measured
    /// throughput, play state, ...). They are reported as given on every
    /// request that reports CMCD, filtered by the MPD's `@keys`; the keys the
    /// client derives itself (`ot`, `br`, `tb`, `lb`, `d`, `nor`, `sf`, `st`,
    /// `sid`, `cid`, `v`) and the Event-mode keys are ignored here.
    pub fn set_cmcd_values(&mut self, values: crate::cmcd::CmcdPayload) {
        self.cmcd_host = values;
    }

    pub(super) fn cmcd_signalled(&self) -> super::cmcd::Signalled {
        match self.mpd.as_ref() {
            Some(mpd) => {
                super::cmcd::plan(mpd, self.mpd_query.as_deref(), self.cmcd_session.as_deref())
            }
            None => super::cmcd::Signalled::None,
        }
    }

    /// Attach CMCD to a request; returns the query argument it appended.
    pub(super) fn cmcd_decorate(
        &self,
        req: &super::cmcd::CmcdRequest<'_>,
        url: &mut Url,
        headers: &mut Vec<(String, String)>,
    ) -> Option<String> {
        let super::cmcd::Signalled::Plan(plan, _) = self.cmcd_signalled() else {
            return None;
        };
        let before = url.query().map(str::to_owned);
        plan.decorate(req, &self.cmcd_host, url, headers);
        let after = url.query()?;
        match before {
            Some(b) if b == after => None,
            Some(b) => after
                .strip_prefix(b.as_str())
                .map(|s| s.trim_start_matches(PARAMETER_SEPARATOR).to_owned()),
            None => Some(after.to_owned()),
        }
    }

    /// Dispatch the events of the MPD held now that this client interprets
    /// (5.10.2 on-receive): Alternative MPD events (5.16), non-linear
    /// playback selections (Annex L) and supplementary video Preselections
    /// (5.8.5.16), each once until it changes. Returns whether an event
    /// stream of another scheme, or an `InbandEventStream`, remains.
    pub(super) fn surface_mpd_events(&mut self) -> bool {
        let Some(mpd) = self.mpd.as_ref() else {
            return false;
        };
        let scan = scan_mpd_events(
            mpd,
            &period_timings(mpd),
            &mut self.selections_seen,
            &mut self.supplementary_seen,
        );
        for n in scan.notices {
            self.notice_once(n);
        }
        self.rename_alt_periods();
        self.prune_alt_events(&scan.alt_periods, &scan.alt_events);
        for (period, event, status) in scan.received {
            self.receive_alt_event(period, event, status);
        }
        self.selections_seen
            .retain(|key| scan.selection_keys.contains(key));
        self.supplementary_seen
            .retain(|key| scan.preselection_keys.contains(key));
        self.alt_apply_update(self.last_now);
        for o in scan.out {
            self.outputs.push_back(o);
        }
        scan.unhandled
    }

    /// The MPD URL given to [`DashClient::new`].
    #[must_use]
    pub fn mpd_url(&self) -> &Url {
        &self.mpd_url
    }

    /// Use `base` (the URL the MPD was finally served from, after redirects)
    /// as the document URL every relative reference resolves against
    /// (23009-1 A.11).
    pub fn set_mpd_base(&mut self, base: Url) {
        self.doc_url = Some(base);
    }

    /// `Some(true)` for a static MPD, `Some(false)` for a dynamic one, `None`
    /// before the MPD arrived.
    #[must_use]
    pub fn is_static(&self) -> Option<bool> {
        self.mpd
            .as_ref()
            .map(|m| m.kind == PresentationType::Static)
    }

    /// Whether [`Output::EndOfStream`] was produced.
    #[must_use]
    pub fn presentation_ended(&self) -> bool {
        self.phase == Phase::Ended
    }

    /// The `@maxSegmentDuration` of the MPD, whole seconds rounded up.
    #[must_use]
    pub fn max_segment_duration_secs(&self) -> Option<u64> {
        let d = self.mpd.as_ref()?.max_segment_duration?;
        Some(d.as_secs() + u64::from(d.subsec_nanos() > 0))
    }

    /// The sizes of the client's bookkeeping, for tests and monitoring: every
    /// collection is bounded by the in-flight window and the Periods in play
    /// (a live session of any length does not grow them).
    #[must_use]
    pub fn state_size(&self) -> StateSize {
        StateSize {
            periods: self.periods.len(),
            requests: self.reqs.len(),
            inflight: self.inflight.len(),
            parked: self.parked.len(),
            failures: self.failures.len(),
            done: self.done.len(),
            inits: self.inits.len(),
            reps: self.rep_loc.len(),
            rep_states: self
                .periods
                .iter()
                .flat_map(|p| &p.lanes)
                .map(|l| l.reps.len())
                .sum(),
            queued: self.queue.len(),
            outputs: self.outputs.len(),
            live: self.live.as_ref().map_or(0, live::Live::bookkeeping),
            alt_events: self.alt_event_count(),
            track_identities: self.track_ids.len(),
        }
    }

    /// Whether the client still waits for the answer to the fetch of `id`.
    /// An MPD reset (or a rejoin) abandons the requests of the old timeline:
    /// a caller may cancel those downloads; a late answer is rejected with
    /// [`Error::UnrequestedResource`] either way.
    #[must_use]
    pub fn awaits(&self, id: ResourceId) -> bool {
        if id.rep().get() >= alt::ALT_ID_BASE && self.id_base < alt::ALT_ID_BASE {
            return self.alt.playing_child().is_some_and(|c| c.awaits(id));
        }
        self.inflight.contains(&id)
    }

    /// The next drained output, if any.
    pub fn next_output(&mut self) -> Option<Output> {
        if self.outputs.is_empty() && self.alt.playing.is_some() {
            self.alt_drain(self.last_now);
        }
        self.outputs.pop_front()
    }

    /// Queued [`Output`] weight: sample bytes, one for every other output.
    #[must_use]
    pub fn queued_output_bytes(&self) -> usize {
        self.outputs.weight()
    }

    /// Whether the queued output has reached the caller's bound, so [`Self::poll`]
    /// hands out no fetch until [`Self::next_output`] drains it.
    #[must_use]
    pub fn output_backlogged(&self) -> bool {
        self.outputs.is_full(self.max_queued_output_bytes)
    }

    fn stopped(&self) -> bool {
        matches!(self.phase, Phase::Ended | Phase::Fatal)
    }

    fn ensure_live(&self) -> Result<()> {
        if self.stopped() {
            Err(Error::Stopped)
        } else {
            Ok(())
        }
    }

    /// Hand one report to the caller's policy: publish it, or end the
    /// presentation with it when the policy says `Fail`.
    fn publish_damage(&mut self, damage: broadcast_core::damage::Damage) {
        // Nothing follows the presentation's terminal output: a loss noticed
        // while tearing down (a skip that never had media to lose, a report
        // the caller's policy raises after the end) has no player left to
        // tell.
        if self.stopped() {
            return;
        }
        match self.damage_policy.admit(damage) {
            Ok(damage) => self.outputs.push_back(Output::Damage(damage)),
            Err(error) => self.go_fatal(FatalKind::Damage(error)),
        }
    }

    /// The report for a segment the session will never deliver: its number is
    /// the only location the plan gives it (the media time is the plan's, not
    /// the segment's own).
    fn report_segment_lost(&mut self, id: ResourceId) {
        let damage = broadcast_core::damage::Damage::new(
            broadcast_core::damage::DamageKind::MediaUnitDropped,
            broadcast_core::damage::Severity::Degraded,
            "DASH segment",
        );
        let damage = match id {
            ResourceId::Segment { number, .. } => damage.with_ordinal(number),
            ResourceId::Init { .. } | ResourceId::Index { .. } => damage,
        };
        self.publish_damage(damage);
    }

    /// Report each `SegmentTimeline` gap this plan bridged, once per
    /// representation and gap: media DASH declares but no segment addresses,
    /// which nothing can fetch, so the plan carries on at the next run.)
    fn report_timeline_boundaries(&mut self, at: RepRef, plan: &SegmentPlan) {
        let gaps: Vec<_> = plan
            .timeline_boundaries()
            .into_iter()
            .filter_map(|gap| Some((gap, plan.get(gap.index).ok().flatten()?)))
            .collect();
        let current: std::collections::BTreeSet<BoundaryKey> = gaps
            .iter()
            .map(|(gap, segment)| boundary_key(at, segment.time_ticks, gap.ticks))
            .collect();
        retain_current_boundaries(&mut self.reported_boundaries, at, &current);
        for (boundary, segment) in gaps {
            let key = boundary_key(at, segment.time_ticks, boundary.ticks);
            if !self.reported_boundaries.insert(key) {
                continue;
            }
            let start = i64::try_from(segment.time_ticks).unwrap_or(i64::MAX);
            let span = i64::try_from(boundary.ticks).unwrap_or(i64::MAX);
            let damage = broadcast_core::damage::Damage::new(
                broadcast_core::damage::DamageKind::TimelineRepaired,
                broadcast_core::damage::Severity::Degraded,
                "DASH timeline gap",
            )
            .with_media_time(broadcast_core::damage::MediaTimeRange::new(
                segment.timescale,
                start,
                start.saturating_add(span),
            ))
            .with_ordinal(boundary.index);
            self.publish_damage(damage);
        }
    }

    fn go_fatal(&mut self, kind: FatalKind) {
        if self.phase == Phase::Fatal {
            return;
        }
        self.phase = Phase::Fatal;
        self.queue.clear();
        self.live = None;
        self.outputs.push_back(Output::Fatal(kind));
    }

    fn discontinuity(&mut self) {
        if !self.last_was_discontinuity {
            self.last_was_discontinuity = true;
            self.outputs.push_back(Output::Discontinuity);
        }
    }

    fn mark_done(&mut self, id: ResourceId) {
        if self.done.insert(id) {
            self.remembered_done.push_back(id);
            while self.remembered_done.len() > self.dash.max_remembered_done {
                if let Some(old) = self.remembered_done.pop_front() {
                    self.done.remove(&old);
                }
            }
        }
    }

    /// Publish a notice once, with the report it stands for: the notice names
    /// the structure, the report is what a caller's policy decides on and what
    /// a host counting losses sees.
    fn notice_once(&mut self, n: Notice) {
        if !self.notices_sent.contains(&n) {
            self.notices_sent.push(n);
            self.outputs.push_back(Output::Notice(n));
            self.publish_damage(n.damage());
        }
    }

    // MPD ------------------------------------------------------------------

    /// Feed the MPD body of a response with no headers of interest (a static
    /// presentation, or a caller with no `Date`, `ETag` or redirect to
    /// report). See [`DashClient::on_mpd_with`].
    ///
    /// # Errors
    /// As [`DashClient::on_mpd_with`].
    pub fn on_mpd(&mut self, bytes: &[u8], now: Instant) -> Result<()> {
        self.on_mpd_with(bytes, &ResponseMeta::at(now), now)
    }

    /// Feed the MPD body with what the caller measured and read: the first
    /// MPD starts the presentation, a later one is a refresh of a dynamic
    /// presentation.
    ///
    /// # Errors
    /// [`Error::Mpd`] for a body that does not parse (request it again with
    /// [`DashClient::retry_mpd`]; the MPD already held stays in force);
    /// [`Error::MpdNotAwaited`] when no MPD is awaited; [`Error::Stopped`].
    pub fn on_mpd_with(
        &mut self,
        bytes: &[u8],
        meta: &ResponseMeta<'_>,
        now: Instant,
    ) -> Result<()> {
        self.ensure_live()?;
        if !self.mpd_inflight {
            return Err(Error::MpdNotAwaited);
        }
        self.mpd_inflight = false;
        let mpd = match Mpd::parse_with(bytes, &self.cfg.limits) {
            Ok(m) => m,
            Err(e) => {
                self.mpd_failed(now);
                return Err(Error::Mpd(e));
            }
        };
        if self.mpd.is_some() {
            self.refresh_mpd(now, mpd, bytes, meta);
            return Ok(());
        }
        if mpd.kind == PresentationType::List {
            if let Some(u) = meta.final_url.and_then(|f| self.accept_final_url(f)) {
                self.adopt_final_url(u);
            }
            self.mpd = Some(mpd);
            if let Err(reason) = self.prepare_list(now) {
                self.go_fatal(FatalKind::MpdInvalid { reason });
            }
            return Ok(());
        }
        if mpd.periods.is_empty() {
            self.go_fatal(FatalKind::MpdInvalid {
                reason: "no_period",
            });
            return Ok(());
        }
        let dynamic = mpd.kind == PresentationType::Dynamic;
        if dynamic && mpd.availability_start_time.is_none() {
            self.go_fatal(FatalKind::MpdInvalid {
                reason: "missing_availability_start_time",
            });
            return Ok(());
        }
        let features = mpd.features;
        let event_streams = mpd.has_event_streams();
        let preselections = mpd.has_preselections();
        let patch_location = mpd.has_patch_location();
        self.mpd = Some(mpd);
        self.phase = Phase::Running;
        if matches!(self.cmcd_signalled(), super::cmcd::Signalled::Plan(_, true)) {
            self.notice_once(Notice::CmcdVersion1AnsweredWithVersion2);
        }
        let unhandled = self.surface_mpd_events();
        let event_streams = event_streams && unhandled;
        if event_streams {
            self.notice_once(Notice::EventStreamIgnored);
        }
        if preselections {
            self.notice_once(Notice::PreselectionIgnored);
        }
        if patch_location {
            self.notice_once(Notice::PatchIgnored);
        }
        if dynamic && features.low_latency {
            self.notice_once(Notice::LowLatencyIgnored);
        }
        if dynamic {
            self.start_live(now, bytes, meta);
        } else {
            if let Some(u) = meta.final_url.and_then(|f| self.accept_final_url(f)) {
                self.adopt_final_url(u);
            }
            self.activate(0);
            self.issue = 0;
        }
        Ok(())
    }

    /// Queue the Linked Periods of a list MPD (5.3.2.6) and start playing the
    /// Periods before the first of them. Each import is requested once the
    /// playhead reaches its earliest resolution time (Table 5); exceeding the
    /// caller's bound is a typed MPD error rather than a silent cap.
    fn prepare_list(&mut self, _now: Instant) -> std::result::Result<(), &'static str> {
        self.phase = Phase::Running;
        let document = self.doc_url.clone().unwrap_or_else(|| self.mpd_url.clone());
        let limit = self.dash.max_imported_mpds;
        let mpd = self.mpd.as_ref().ok_or("no_mpd")?;
        let timings = period_timings(mpd);
        let mut pending = Vec::new();
        let mut coerced = false;
        let mut refused = Vec::new();
        for (index, period) in mpd.periods.iter().enumerate() {
            let Some(import) = &period.imported_mpd else {
                continue;
            };
            if pending.len() == limit {
                return Err("too_many_imported_mpds");
            }
            let url = document
                .join(&import.url)
                .map_err(|_| "bad_imported_mpd_url")?;
            if self.policy_url(url.clone()).is_err() {
                refused.push(index);
                continue;
            }
            let start = timings.get(index).and_then(|t| t.start).unwrap_or_default();
            let resolution = crate::mpd::list::earliest_resolution(period, start);
            coerced |= resolution.coerced;
            let ready_us = duration_micros(resolution.at);
            let id = u32::try_from(pending.len())
                .ok()
                .and_then(|n| self.id_base.checked_add(n))
                .ok_or("too_many_imported_mpds")?;
            pending.push(PendingImport {
                id,
                period: index,
                url,
                ready_us,
            });
        }
        self.pending_imports = pending;
        for index in refused.into_iter().rev() {
            self.fallback_period(index);
        }
        if coerced {
            self.notice_once(Notice::ResolutionOffsetCoerced);
        }
        self.start_list_periods();
        Ok(())
    }

    /// Activate the first Period once it is not waiting for its import.
    fn start_list_periods(&mut self) {
        if !self.periods.is_empty() || self.pending_imports.iter().any(|p| p.period == 0) {
            return;
        }
        if self.mpd.as_ref().is_some_and(|m| !m.periods.is_empty()) {
            self.activate(0);
            self.issue = 0;
        }
    }

    /// The playhead of a list MPD: where the next request would start. The
    /// start of the first Period before any request, the start of the next
    /// Period once the current one has issued everything.
    fn list_playhead_us(&self) -> i128 {
        let Some(mpd) = self.mpd.as_ref() else {
            return self.issued_us;
        };
        let timings = period_timings(mpd);
        let start_of = |index: usize| {
            timings
                .get(index)
                .and_then(|t| t.start)
                .map_or(0, duration_micros)
        };
        match self.periods.get(self.issue) {
            None => start_of(0).max(self.issued_us),
            Some(run) if run.issue_done => start_of(run.index + 1).max(self.issued_us),
            Some(run) => run.start_us.max(self.issued_us),
        }
    }

    fn import_action(&mut self) -> Option<Action> {
        if self.import_inflight.is_some() {
            return None;
        }
        let playhead = self.list_playhead_us();
        let at = self
            .pending_imports
            .iter()
            .position(|p| p.ready_us <= playhead)?;
        let (id, period, url) = {
            let p = &self.pending_imports[at];
            (p.id, p.period, p.url.clone())
        };
        let (url, headers, _) = self.with_params(&url, REQUEST_MPD_LINK, |mpd, query| {
            match mpd.periods.get(period) {
                Some(p) => crate::mpd::urls::period_request_params(mpd, p, query),
                None => crate::mpd::urls::mpd_request_params(mpd, query),
            }
        });
        self.import_inflight = Some(id);
        Some(Action::FetchImportedMpd { id, url, headers })
    }

    /// Whether Period `index` still waits for its imported MPD.
    pub(super) fn awaiting_import(&self, index: usize) -> bool {
        self.pending_imports.iter().any(|p| p.period == index)
    }

    /// Deliver an imported MPD. A failed resolution leaves the Linked Period
    /// as a regular Period (5.3.2.6.3 step 2).
    pub fn on_imported_mpd(
        &mut self,
        id: u32,
        bytes: &[u8],
        now: Instant,
    ) -> std::result::Result<(), Error> {
        self.on_imported_mpd_with(id, bytes, None, now)
    }

    /// Deliver an imported MPD with the URL that actually answered (a
    /// redirect changes the BaseURL resolution anchor, 5.3.2.6.3 step 3e).
    pub fn on_imported_mpd_with(
        &mut self,
        id: u32,
        bytes: &[u8],
        final_url: Option<&str>,
        now: Instant,
    ) -> std::result::Result<(), Error> {
        if let Some(child) = self.alt_child(id) {
            let r = child.on_imported_mpd_with(id, bytes, final_url, now);
            self.alt_drain(now);
            return r;
        }
        let Some(at) = self.pending_imports.iter().position(|p| p.id == id) else {
            return Err(Error::UnrequestedImportedMpd { id });
        };
        if self.import_inflight == Some(id) {
            self.import_inflight = None;
        }
        let pending = self.pending_imports.remove(at);
        let url = match final_url {
            Some(text) => Url::parse(text)
                .ok()
                .and_then(|url| self.policy_url(url).ok()),
            None => self.policy_url(pending.url.clone()).ok(),
        };
        if let Some(url) = url {
            let merged = match Mpd::parse_with(bytes, &self.cfg.limits) {
                Ok(imported) if crate::mpd::list::importable_at(&imported, self.utc_at(now)) => {
                    match self.mpd.as_mut() {
                        Some(target) => {
                            crate::mpd::list::merge(target, pending.period, &imported, &url)
                        }
                        None => false,
                    }
                }
                _ => false,
            };
            if !merged {
                self.fallback_period(pending.period);
            }
        } else {
            self.fallback_period(pending.period);
        }
        self.start_list_periods();
        Ok(())
    }

    fn fallback_period(&mut self, index: usize) {
        let remove = self
            .mpd
            .as_ref()
            .and_then(|m| m.periods.get(index))
            .is_some_and(|p| {
                p.adaptation_sets.is_empty() && p.duration != Some(std::time::Duration::ZERO)
            });
        if let Some(mpd) = self.mpd.as_mut() {
            if remove && index < mpd.periods.len() {
                mpd.periods.remove(index);
                for pending in &mut self.pending_imports {
                    if pending.period > index {
                        pending.period -= 1;
                    }
                }
            } else if let Some(period) = mpd.periods.get_mut(index) {
                period.imported_mpd = None;
            }
        }
    }

    /// Fail an imported MPD fetch: the Linked Period falls back (step 2).
    pub fn on_imported_mpd_failure(
        &mut self,
        id: u32,
        _failure: Failure,
        _now: Instant,
    ) -> FailureClass {
        if let Some(child) = self.alt_child(id) {
            return child.on_imported_mpd_failure(id, _failure, _now);
        }
        if self.import_inflight == Some(id) {
            self.import_inflight = None;
        }
        if let Some(at) = self.pending_imports.iter().position(|p| p.id == id) {
            let pending = self.pending_imports.remove(at);
            self.fallback_period(pending.period);
            self.start_list_periods();
        }
        FailureClass::GiveUp
    }

    /// The MPD fetch failed; nothing is counted against the presentation, an
    /// MPD is never given up on. The caller backs off and calls
    /// [`DashClient::retry_mpd`]. The returned class carries the count of
    /// consecutive MPD failures.
    pub fn on_mpd_failure(&mut self, failure: Failure, now: Instant) -> FailureClass {
        self.mpd_inflight = false;
        self.want_mpd = false;
        let attempt = self.mpd_failed(now);
        let kind = live::failure_kind(failure);
        FailureClass::Retry { attempt, kind }
    }

    /// Ask for the MPD again after a rejected body or a failed fetch.
    pub fn retry_mpd(&mut self, _now: Instant) {
        if self.mpd_inflight || self.stopped() {
            return;
        }
        let waiting = self.phase == Phase::NeedMpd
            || self.live.as_ref().is_some_and(|l| l.refresh.awaiting_retry);
        if waiting {
            self.want_mpd = true;
        }
    }

    // Poll -----------------------------------------------------------------

    /// The next fetch the caller must perform, if any. Call it until it
    /// returns `None`, then wait for a response or for
    /// [`DashClient::next_deadline`], whichever is first.
    pub fn poll(&mut self, now: Instant) -> Option<Action> {
        if self.stopped() {
            return None;
        }
        self.tick(now);
        if self.stopped() || self.output_backlogged() {
            return None;
        }
        if let Some(a) = self.mpd_action(now) {
            return Some(a);
        }
        if let Some(a) = self.import_action() {
            return Some(a);
        }
        if self.phase != Phase::Running {
            return None;
        }
        if let Some(a) = self.utc_action(now) {
            return Some(a);
        }
        self.last_now = now;
        if self.alt.playing.is_none() {
            self.follow_clock(now);
        }
        if self.alt.playing.is_some() {
            if let Some(a) = self.alt_after_fill(now) {
                return Some(a);
            }
            if self.alt.playing.is_some() {
                return None;
            }
        }
        if let Some(a) = self.alt_resolution_action() {
            return Some(a);
        }
        let mut alt_checked = false;
        loop {
            if self.queue.is_empty() {
                self.fill_queue(now);
                if self.queue.is_empty() {
                    self.drain();
                }
            }
            let Some(id) = self.next_queued() else {
                if alt_checked {
                    return None;
                }
                alt_checked = true;
                if let Some(a) = self.alt_after_fill(now) {
                    return Some(a);
                }
                if self.alt.playing.is_some() {
                    return None;
                }
                continue;
            };
            if let Some(action) = self.emit(id) {
                return Some(action);
            }
            if self.stopped() {
                return None;
            }
        }
    }

    /// A live Period that follows the one just played goes on where the
    /// media already requested ends, never from a live-edge join of its own.
    /// A refresh that names the next Period late (after segments past its
    /// start were requested under the open Period before it, whose addresses
    /// the presentation may share) would otherwise fetch and deliver that
    /// media a second time, a jump back in the timeline (#4967).
    /// Each lane goes on from the end of what its own counterpart in Period
    /// run `prev` requested (see [`counterpart_end`]): lanes with different
    /// segment durations reach different ends.
    fn continue_from_issued(&mut self, prev: usize, pi: usize) {
        if !self.is_live_mpd() || prev == pi {
            return;
        }
        let ends: Vec<(SetClass, Option<u64>, i128)> = self.periods[prev]
            .lanes
            .iter()
            .filter(|l| l.issued_end_us > 0)
            .map(|l| (l.kind, l.set_id, l.issued_end_us))
            .collect();
        let run = &mut self.periods[pi];
        let start_us = run.start_us;
        for lane in &mut run.lanes {
            if let Some(end) = counterpart_end(&ends, lane.kind, lane.set_id) {
                lane.resume_us = Some(end.saturating_sub(start_us).max(0));
            }
        }
    }

    /// Move a Representation that has not issued yet to the segment holding
    /// the seek target of its Period.
    pub(super) fn position_after_seek(&mut self, pi: usize, li: usize) {
        let resume = self.periods[pi].lanes[li].resume_us;
        let Some(seek) = resume.or(self.periods[pi].seek_us) else {
            return;
        };
        let lane = &mut self.periods[pi].lanes[li];
        let Some(ri) = lane.reps.len().checked_sub(1) else {
            return;
        };
        let rep = &mut lane.reps[ri];
        if rep.positioned || rep.dead || rep.next_issue != 0 {
            return;
        }
        let Some(plan) = rep.plan.as_ref() else {
            return;
        };
        let index = match resume {
            Some(end) => index_after(plan, end),
            None => index_holding(plan, seek),
        };
        rep.last = index
            .checked_sub(1)
            .and_then(|i| plan.get(i).ok().flatten())
            .map(|s| Place::of(&s));
        rep.next_issue = index;
        rep.joined = true;
        rep.positioned = true;
        lane.resume_us = None;
        let run = &mut self.periods[pi];
        if run
            .lanes
            .iter()
            .all(|l| l.current().is_none_or(|r| r.positioned))
        {
            run.seek_us = None;
        }
    }

    /// Continue the presentation from `at` (from the presentation start):
    /// everything requested so far is dropped, the Period holding `at` is
    /// selected again and each Representation starts at the Media Segment
    /// holding `at`, after a [`Output::Discontinuity`]. A static
    /// presentation reaches its whole duration; a dynamic one the time-shift
    /// window up to the live edge (5.3.9.5), measured on the client's UTC
    /// clock at `now`.
    ///
    /// # Errors
    /// [`Error::SeekOutOfRange`] before an MPD is held, past the end of a
    /// static presentation or outside a dynamic one's window.
    pub fn seek_to(&mut self, at: Duration, now: Instant) -> Result<()> {
        let origin = self.alt_seek_origin();
        let period = self.seek_core(at, now)?;
        let start = self
            .mpd
            .as_ref()
            .and_then(|m| period_timings(m).get(period).and_then(|t| t.start))
            .unwrap_or_default();
        let to = at.saturating_sub(start);
        self.alt_on_seek(origin, period, to, at, now);
        Ok(())
    }

    /// The presentation times a seek may reach: the whole duration of a
    /// static presentation; for a dynamic one the time-shift window up to
    /// the newest segment that is available whole (the live edge less
    /// `@maxSegmentDuration`, 5.3.9.5), on the client's UTC clock at `now`.
    /// `None` without an MPD or, for a dynamic one, without a clock.
    pub(super) fn seek_bounds(&self, now: Instant) -> Option<(Option<Duration>, Option<Duration>)> {
        let mpd = self.mpd.as_ref()?;
        if mpd.kind != PresentationType::Dynamic {
            return Some((
                Some(Duration::ZERO),
                period_timings(mpd).last().and_then(|t| t.end),
            ));
        }
        let utc = self.utc_now(now)?;
        let ast = mpd.availability_start_time?;
        let edge = utc
            - i128::from(ast.as_microsecond())
            - mpd.max_segment_duration.map_or(0, duration_micros);
        let earliest = mpd
            .time_shift_buffer_depth
            .map(|d| (edge - duration_micros(d)).max(0));
        Some((
            earliest.and_then(|e| u64::try_from(e).ok().map(Duration::from_micros)),
            u64::try_from(edge.max(0)).ok().map(Duration::from_micros),
        ))
    }

    /// [`Self::seek_to`] without the Alternative MPD seek rules; returns the
    /// Period index it landed in.
    pub(super) fn seek_core(&mut self, at: Duration, now: Instant) -> Result<usize> {
        let out_of_range = |earliest, latest| Error::SeekOutOfRange {
            at,
            earliest,
            latest,
        };
        let Some(mpd) = self.mpd.as_ref().filter(|_| self.phase == Phase::Running) else {
            return Err(out_of_range(None, None));
        };
        let Some((earliest, latest)) = self.seek_bounds(now) else {
            return Err(out_of_range(None, None));
        };
        let inside = earliest.is_none_or(|e| at >= e)
            && latest.is_none_or(|l| at < l || (mpd.kind == PresentationType::Dynamic && at <= l));
        if !inside {
            return Err(out_of_range(earliest, latest));
        }
        let timings = period_timings(mpd);
        let Some(index) = timings
            .iter()
            .rposition(|t| t.start.is_some_and(|s| s <= at))
        else {
            return Err(out_of_range(earliest, latest));
        };
        let start = timings[index].start.unwrap_or_default();
        self.clear_requests();
        self.activate(index);
        if let Some(run) = self.periods.last_mut() {
            let target = duration_micros(at.saturating_sub(start));
            run.seek_us = Some(target);
            run.trim_from_us = Some(target);
            run.entry_us = Some(target);
        }
        self.issued_us = duration_micros(at);
        self.discontinuity();
        Ok(index)
    }

    /// Drop every Period run and request (a seek, a presentation reset).
    pub(super) fn clear_requests(&mut self) {
        self.periods.clear();
        self.issue = 0;
        self.deliver = 0;
        self.queue.clear();
        self.reqs.clear();
        self.inflight.clear();
        self.parked.clear();
        self.failures.clear_all();
        self.done.clear();
        self.remembered_done.clear();
        self.outstanding = 0;
        self.issued_end_us = 0;
        self.rep_loc.clear();
        self.prev = None;
        self.inits.clear();
        if let Some(live) = self.live.as_mut() {
            live.early.clear();
            live.missing_seen.clear();
            live.reach = live::Reach::default();
            live.astray = None;
        }
    }

    /// Whether lane `li` may take one more place of the window. In a live
    /// presentation a lane leaves one for every other lane that has none, so
    /// that one whose requests fail does not hold up the others. In a window
    /// with fewer places than lanes, a request that waits to be sent again
    /// gives its place up.
    fn has_place(&self, pi: usize, li: usize, now: Instant) -> bool {
        let window = self.cfg.window();
        if !self.is_live_mpd() {
            return self.outstanding < window;
        }
        if self.runs_ahead(pi, li, now) {
            return false;
        }
        let lanes = &self.periods[pi].lanes;
        let own = lanes[li].places();
        let open = self.period_open(pi, now);
        let others = || {
            let going_on = |l: &&Lane| l.current().is_some() && (open || !l.exhausted());
            let other = |&(i, _): &(usize, &Lane)| i != li;
            lanes
                .iter()
                .enumerate()
                .filter(other)
                .map(|(_, l)| l)
                .filter(going_on)
        };
        let rivals = others().count();
        if window <= rivals {
            let here: usize = lanes.iter().map(Lane::places).sum();
            return own == 0 && self.outstanding == here && self.segments_held(None) < window;
        }
        let kept_free = others().filter(|l| l.places() == 0).count();
        self.outstanding < window && (own == 0 || self.outstanding + kept_free < window)
    }

    /// Segments requested or arrived and not delivered, without `but` and
    /// those that wait to be sent again.
    fn segments_held(&self, but: Option<ResourceId>) -> usize {
        let waits = |id: &ResourceId| {
            self.parked.contains(id) || self.live.as_ref().is_some_and(|l| l.waits(id))
        };
        self.reqs
            .iter()
            .filter(|(id, r)| r.kind == ReqKind::Segment && Some(**id) != but && !waits(id))
            .count()
    }

    /// The next request to send: a segment sent again waits for a place while
    /// another one is on its way.
    fn next_queued(&mut self) -> Option<ResourceId> {
        let window = self.cfg.window();
        let segment = |id: &ResourceId| matches!(id, ResourceId::Segment { .. });
        let free = self.outstanding <= window || !self.inflight.iter().any(segment);
        let at = self.queue.iter().position(|id| {
            !segment(id)
                || free
                || self
                    .segments_held(Some(*id))
                    .saturating_sub(self.queued_segments(id))
                    < window
        })?;
        self.queue.remove(at)
    }

    fn queued_segments(&self, but: &ResourceId) -> usize {
        self.queue
            .iter()
            .filter(|id| *id != but && matches!(id, ResourceId::Segment { .. }))
            .count()
    }

    fn fill_queue(&mut self, now: Instant) {
        self.reset_wake();
        loop {
            let Some(pi) = (self.issue < self.periods.len()).then_some(self.issue) else {
                return;
            };
            if self.live_blocked() {
                return;
            }
            self.leave_lost_lanes(pi, now);
            let exhausted = self.periods[pi].lanes.iter().all(Lane::exhausted);
            if self.periods[pi].issue_done || (exhausted && !self.period_open(pi, now)) {
                self.periods[pi].issue_done = true;
                let next = self.periods[pi].index + 1;
                if self.can_activate(next) {
                    self.activate(next);
                    self.issue = self.periods.len() - 1;
                    self.continue_from_issued(pi, self.issue);
                    continue;
                }
                return;
            }
            if exhausted {
                self.note_exhausted(now);
                return;
            }
            let Some(li) = self.pick_lane(pi, now) else {
                let lanes = &self.periods[pi].lanes;
                if lanes.iter().all(Lane::exhausted) {
                    continue;
                }
                let held_up = lanes.iter().any(|l| l.failing && !l.exhausted());
                if held_up && lanes.iter().any(Lane::exhausted) {
                    self.note_exhausted(now);
                }
                return;
            };
            if !self.issue_segment(pi, li) {
                if self.stopped() || self.periods[pi].lanes[li].current().is_some() {
                    return;
                }
                continue;
            }
        }
    }

    /// When the other lanes have all of a live Period that has ended, a lane
    /// that has lost a segment and got none since goes on to the next one
    /// with them, instead of trying each segment left in turn.
    fn leave_lost_lanes(&mut self, pi: usize, now: Instant) {
        if !self.is_live_mpd()
            || self.period_open(pi, now)
            || !self.can_activate(self.periods[pi].index + 1)
        {
            return;
        }
        let lanes = &mut self.periods[pi].lanes;
        let lost = |l: &Lane| l.failing && l.gap != Gap::None;
        if lanes.iter().any(Lane::exhausted) && lanes.iter().all(|l| l.exhausted() || lost(l)) {
            lanes.iter_mut().for_each(Lane::skip_to_end);
        }
    }

    /// The lane of period `pi` whose next segment starts earliest, among those
    /// ready before the alternative-MPD gate and the stop point. `None` means
    /// there is nothing to issue this pass, including because the client
    /// stopped while reporting an unaddressable segment.
    fn pick_lane(&mut self, pi: usize, now: Instant) -> Option<usize> {
        let utc = self.utc_now(now);
        let mut pick: Option<(usize, i128)> = None;
        let gate = self.alt_gate_us(pi);
        let stop = self.stop_at_us.map(|s| s - self.periods[pi].start_us);
        for li in 0..self.periods[pi].lanes.len() {
            if !self.has_place(pi, li, now) {
                continue;
            }
            match self.lane_candidate(pi, li, utc, now) {
                Candidate::Ready(start_us) if gate.is_some_and(|g| start_us >= g) => {}
                Candidate::Ready(start_us) if stop.is_some_and(|s| start_us >= s) => {
                    self.stop_reached = true;
                }
                Candidate::Ready(start_us) => {
                    if pick.is_none_or(|(_, best)| start_us < best) {
                        pick = Some((li, start_us));
                    }
                }
                Candidate::Wait(at_utc_us) => self.note_wake(at_utc_us),
                Candidate::Idle => {}
                Candidate::Unaddressable(reason) => {
                    self.rep_segment_error(pi, li, reason);
                    if self.stopped() {
                        return None;
                    }
                    match self.lane_candidate(pi, li, utc, now) {
                        Candidate::Ready(start_us) => pick = Some((li, start_us)),
                        Candidate::Wait(at_utc_us) => self.note_wake(at_utc_us),
                        Candidate::Idle | Candidate::Unaddressable(_) => {}
                    }
                }
            }
        }
        pick.map(|(li, _)| li)
    }

    fn lane_candidate(
        &mut self,
        pi: usize,
        li: usize,
        utc: Option<i128>,
        now: Instant,
    ) -> Candidate {
        match utc {
            Some(utc) if self.is_live_mpd() => self.live_lane_candidate(pi, li, utc, now),
            _ => {
                self.position_after_seek(pi, li);
                let lane = &self.periods[pi].lanes[li];
                let Some(rep) = lane.current() else {
                    return Candidate::Idle;
                };
                let Some(plan) = rep.plan.as_ref() else {
                    return Candidate::Idle;
                };
                match plan.get(rep.next_issue) {
                    Ok(Some(s)) => Candidate::Ready(s.start.as_micros()),
                    Ok(None) => Candidate::Idle,
                    Err(e) => Candidate::Unaddressable(address_name(&e)),
                }
            }
        }
    }

    fn issue_segment(&mut self, pi: usize, li: usize) -> bool {
        let period_start_us = self.periods[pi].start_us;
        let issued_us = &mut self.issued_us;
        let lane = &mut self.periods[pi].lanes[li];
        let ri = lane.reps.len() - 1;
        let rep = &mut lane.reps[ri];
        let seg = match rep.plan.as_ref().map(|p| p.get(rep.next_issue)) {
            Some(Ok(Some(seg))) => seg,
            Some(Err(e)) => {
                let reason = address_name(&e);
                self.rep_segment_error(pi, li, reason);
                return false;
            }
            _ => return false,
        };
        let range = match range_pair(seg.byte_range) {
            Ok(r) => r,
            Err(cause) => {
                let reason = match cause {
                    DropCause::Addressing(r) => r,
                    _ => "unusable_url",
                };
                self.go_fatal(FatalKind::UnsupportedAddressing { reason });
                return false;
            }
        };
        let number = rep.last_number.map_or(seg.partial_number, |last| {
            seg.partial_number.max(last.saturating_add(1))
        });
        let id = ResourceId::Segment {
            rep: rep.id,
            number,
        };
        let place = Place::of(&seg);
        rep.next_issue += 1;
        rep.last = Some(place);
        rep.last_number = Some(number);
        *issued_us = (*issued_us).max(period_start_us + seg.start.as_micros());
        let end_us = period_start_us + seg.start.as_micros() + duration_micros(seg.duration);
        self.issued_end_us = self.issued_end_us.max(end_us);
        let rep_id = rep.id;
        lane.issued_end_us = lane.issued_end_us.max(end_us);
        lane.queue.push_back(Slot {
            id: Some(id),
            rep: ri,
            state: SlotState::Issued,
        });
        self.outstanding += 1;
        self.reqs.insert(
            id,
            ReqInfo {
                rep: rep_id,
                reference: seg.reference,
                range,
                kind: ReqKind::Segment,
                avail_from: seg.available_from,
                avail_until: seg.available_until,
                segment: Some((place, seg.duration)),
                end_us: Some(end_us),
            },
        );
        self.queue.push_back(id);
        self.note_requested(seg.available_from, seg.duration);
        true
    }

    fn rep(&self, id: RepId) -> Option<&RepState> {
        let (p, l, r) = *self.rep_loc.get(&id)?;
        self.periods.get(p)?.lanes.get(l)?.reps.get(r)
    }

    fn rep_mut(&mut self, id: RepId) -> Option<&mut RepState> {
        let (p, l, r) = *self.rep_loc.get(&id)?;
        self.periods.get_mut(p)?.lanes.get_mut(l)?.reps.get_mut(r)
    }

    /// Demux one media segment of `rep` through its long-lived stage, creating
    /// the stage from `init` on first use. A stage the reader refuses is
    /// dropped, so a retried or following segment starts from a fresh one
    /// rather than inheriting the refusal.
    fn demux_segment(
        &mut self,
        rep: RepId,
        init: &[u8],
        bytes: &[u8],
    ) -> std::result::Result<Staged, transmux::Error> {
        let Some((pi, li, ri)) = self.rep_loc.get(&rep).copied() else {
            return Err(transmux::Error::InvalidInput(
                "segment for an unknown representation",
            ));
        };
        if self.periods[pi].lanes[li].reps[ri].demux.is_none() {
            let stage = SegmentStage::new(init, self.cfg.isobmff_limits)?;
            self.periods[pi].lanes[li].reps[ri].demux = Some(stage);
        }
        let result = match self.periods[pi].lanes[li].reps[ri].demux.as_mut() {
            Some(stage) => stage.demux(bytes),
            None => Err(transmux::Error::InvalidInput("MP4 demux stage missing")),
        };
        if result.is_err() {
            self.periods[pi].lanes[li].reps[ri].demux = None;
        }
        result
    }

    /// Drop every Representation's demux stage that was fed `key`'s init, so
    /// the next segment is demuxed under the init bytes just received.
    fn reset_stages(&mut self, key: &InitKey) {
        for period in &mut self.periods {
            for lane in &mut period.lanes {
                for rep in &mut lane.reps {
                    if &rep.init_key == key {
                        rep.demux = None;
                    }
                }
            }
        }
    }

    fn rep_segment_error(&mut self, pi: usize, li: usize, reason: &'static str) -> bool {
        if self.periods[pi].lanes[li].current().is_none() {
            return false;
        }
        self.drop_rep(pi, li, DropCause::Addressing(reason));
        if self
            .periods
            .iter()
            .all(|p| p.lanes.iter().all(|l| l.current().is_none()))
        {
            self.go_fatal(FatalKind::UnsupportedAddressing { reason });
        }
        true
    }

    fn drop_rep(&mut self, pi: usize, li: usize, cause: DropCause) {
        if let Some(ri) = self.periods[pi].lanes[li].reps.len().checked_sub(1) {
            self.drop_rep_at(pi, li, ri, cause);
        }
        self.note_wake(i128::MIN);
    }

    fn drop_rep_in(&mut self, rep: RepId, cause: DropCause) {
        if let Some((pi, li, _)) = self.rep_loc.get(&rep).copied() {
            self.drop_rep(pi, li, cause);
        }
    }

    fn drop_rep_at(&mut self, pi: usize, li: usize, ri: usize, cause: DropCause) {
        let rep = &mut self.periods[pi].lanes[li].reps[ri];
        rep.dead = true;
        rep.demux = None;
        let at = self.periods[pi].lanes[li].reps[ri].at;
        self.outputs.push_back(Output::TrackDropped {
            period: self.periods[pi].index,
            set: at.set,
            rep: Some(at.rep),
            cause,
        });
    }

    /// A superseded representation keeps its plan while a queued slot or a
    /// request still refers to it; once drained, the plan, candidates and
    /// index are freed, its id is removed from the address table and its
    /// state is removed wherever it sits, so one that is still needed (the
    /// holder of an unfetched shared initialization) does not keep the
    /// drained ones after it.
    fn prune_superseded(&mut self, pi: usize, li: usize) {
        let last = self.periods[pi].lanes[li].reps.len().checked_sub(1);
        let Some(last) = last else {
            return;
        };
        for ri in 0..last {
            if self.periods[pi].lanes[li].reps[ri].released {
                continue;
            }
            let rep_id = self.periods[pi].lanes[li].reps[ri].id;
            let queued = self.periods[pi].lanes[li]
                .queue
                .iter()
                .any(|slot| slot.rep == ri);
            let in_use = |id: &ResourceId| id.rep() == rep_id;
            if queued
                || self.reqs.keys().any(in_use)
                || self.inflight.iter().any(in_use)
                || self.parked.iter().any(in_use)
            {
                continue;
            }
            self.failures.retain(|id| !in_use(id));
            self.rep_loc.remove(&rep_id);
            if let Some(live) = &mut self.live {
                live.missing_seen.remove(&rep_id);
            }
            let rep = &mut self.periods[pi].lanes[li].reps[ri];
            rep.released = true;
            rep.dead = true;
            rep.plan = None;
            rep.candidates.clear();
            rep.index = None;
            rep.demux = None;
        }
        for ri in (0..last).rev() {
            if !self.periods[pi].lanes[li].reps[ri].released {
                continue;
            }
            self.periods[pi].lanes[li].reps.remove(ri);
            for slot in &mut self.periods[pi].lanes[li].queue {
                if slot.rep > ri {
                    slot.rep -= 1;
                }
            }
            for loc in self.rep_loc.values_mut() {
                if loc.0 == pi && loc.1 == li && loc.2 > ri {
                    loc.2 -= 1;
                }
            }
            let lane = &mut self.periods[pi].lanes[li];
            lane.announced_rep = match lane.announced_rep {
                Some(announced) if announced == ri => None,
                Some(announced) if announced > ri => Some(announced - 1),
                other => other,
            };
        }
    }

    fn resolve(
        &self,
        rep: &RepState,
        reference: &str,
        media: bool,
    ) -> std::result::Result<Url, DropCause> {
        self.resolve_with(
            &rep.candidates,
            rep.cand,
            rep.query.as_ref(),
            reference,
            media,
        )
    }

    /// [`Self::resolve`] over the parts of a Representation it reads, so a
    /// reference can be resolved before its [`RepState`] is built (the init key
    /// is resolved first, then the state carries it).
    fn resolve_with(
        &self,
        candidates: &[BaseCandidate],
        cand: usize,
        query: Option<&String>,
        reference: &str,
        media: bool,
    ) -> std::result::Result<Url, DropCause> {
        let cand = candidates
            .get(cand % candidates.len().max(1))
            .ok_or(DropCause::UnusableUrl)?;
        let mut url = match cand.resolve(self.doc_url.as_ref(), reference) {
            Err(_) => return Err(DropCause::UnusableUrl),
            Ok(crate::mpd::base_url::ResolvedRef::Absolute(url)) => url,
            Ok(crate::mpd::base_url::ResolvedRef::Relative(_)) => {
                return Err(DropCause::UnusableUrl);
            }
        };
        if media && let Some(q) = query {
            let text = append_query(url.as_str(), q);
            url = Url::parse(&text).map_err(|_| DropCause::UnusableUrl)?;
        }
        self.policy_url(url)
    }

    /// The one policy applied to every MPD-derived URL: alternative MPDs,
    /// imported MPDs, BaseURLs, templates and `Location` share it.
    fn policy_url(&self, url: Url) -> std::result::Result<Url, DropCause> {
        if url.scheme() == "data" {
            return Err(DropCause::Unsupported(Unsupported::DataUrl));
        }
        if !matches!(url.scheme(), "http" | "https") {
            return Err(DropCause::UnusableUrl);
        }
        if self.downgrades(&url) {
            return Err(DropCause::SchemeDowngrade);
        }
        if !self.dash.cross_origin_urls
            && let Some(doc) = self.policy_doc.as_ref().or(self.doc_url.as_ref())
            && !url_ref::same_origin(doc, &url)
        {
            return Err(DropCause::CrossOrigin);
        }
        Ok(url)
    }

    /// Adopt the URL that produced the 2xx MPD response. I.2.2.2 builds
    /// `useMPDUrlQuery` from that URL, not from the originally requested one.
    pub(super) fn adopt_final_url(&mut self, url: Url) {
        self.mpd_query = url.query().map(str::to_owned);
        self.doc_url = Some(url);
    }

    pub(super) fn downgrades(&self, url: &Url) -> bool {
        !self.dash.allow_scheme_downgrade
            && url.scheme() == "http"
            && self
                .policy_doc
                .as_ref()
                .or(self.doc_url.as_ref())
                .is_some_and(|d| d.scheme() == "https")
    }

    /// `url` with the Annex I parameters of request type `kind` that
    /// `params` computes from the MPD held now (I.3.5), and their headers.
    pub(super) fn with_params(
        &self,
        url: &Url,
        kind: &str,
        params: impl Fn(
            &Mpd,
            Option<&str>,
        ) -> std::result::Result<
            crate::mpd::urls::RequestParams,
            crate::mpd::urls::UrlQueryNotUnderstood,
        >,
    ) -> (Url, Vec<(String, String)>, Option<String>) {
        let (Some(mpd), Some(document)) = (self.mpd.as_ref(), self.doc_url.as_ref()) else {
            return (url.clone(), Vec::new(), None);
        };
        let Ok(all) = params(mpd, self.mpd_query.as_deref()) else {
            return (url.clone(), Vec::new(), None);
        };
        let chosen = all.for_request(kind, url, document);
        let query = chosen.query().filter(|q| !q.is_empty());
        let joined = query
            .as_deref()
            .and_then(|q| Url::parse(&append_query(url.as_str(), q)).ok());
        match joined {
            Some(out) => (out, chosen.headers(), query),
            None => (url.clone(), chosen.headers(), None),
        }
    }

    pub(super) fn accept_final_url(&self, final_url: &str) -> Option<Url> {
        let parsed = Url::parse(final_url).ok()?;
        // The URL the client sent carries its Annex I parameters; holding it
        // as the MPD URL would apply them again on the next request.
        let parsed = match &self.mpd_sent {
            Some((base, sent, _)) if *sent == parsed => base.clone(),
            Some((_, _, Some(applied))) => without_query_suffix(parsed, applied),
            _ => parsed,
        };
        if !matches!(parsed.scheme(), "http" | "https") || self.downgrades(&parsed) {
            return None;
        }
        let pinned_elsewhere = !self.dash.cross_origin_urls
            && self
                .doc_url
                .as_ref()
                .is_some_and(|d| !url_ref::same_origin(d, &parsed));
        (!pinned_elsewhere).then_some(parsed)
    }

    /// The URL and headers one request goes out with: the resolved candidate,
    /// the representation's URL query/header parameters when they apply to
    /// this request kind, and the CMCD keys. `None` means the addressing is
    /// unusable and the client has gone fatal.
    fn request_url(
        &mut self,
        id: ResourceId,
        rep_id: RepId,
        reference: &str,
        kind: ReqKind,
    ) -> Option<(Url, Vec<(String, String)>)> {
        let rep = self.rep(rep_id)?;
        let request_kind = match kind {
            ReqKind::Init => "init",
            ReqKind::Index => "index",
            ReqKind::Segment => "segment",
        };
        let applies = rep.params.includes(request_kind);
        let mut url = match self.resolve_with(
            &rep.candidates,
            rep.cand,
            None,
            reference,
            kind == ReqKind::Segment,
        ) {
            Ok(u) => u,
            Err(cause) => {
                let reason = match cause {
                    DropCause::CrossOrigin => "cross_origin",
                    DropCause::Unsupported(u) => u.name(),
                    _ => "unusable_url",
                };
                self.go_fatal(FatalKind::UnsupportedAddressing { reason });
                return None;
            }
        };
        let mut headers = Vec::new();
        if applies && let Some(document) = self.doc_url.as_ref() {
            let params = rep.params.for_request(request_kind, &url, document);
            if let Some(q) = params.query().as_deref().filter(|q| !q.is_empty()) {
                let text = append_query(url.as_str(), q);
                if let Ok(joined) = url::Url::parse(&text) {
                    url = joined;
                }
            }
            headers = params.headers();
        }
        let segment = self.reqs.get(&id).and_then(|r| r.segment);
        let signalled = matches!(self.cmcd_signalled(), super::cmcd::Signalled::Plan(..));
        let next = segment.filter(|_| signalled).and_then(|(place, _)| {
            let plan = rep.plan.as_ref()?;
            let next = plan.get(place.next_in(plan)).ok()??;
            self.resolve_with(&rep.candidates, rep.cand, None, &next.reference, true)
                .ok()
        });
        let set = self
            .mpd
            .as_ref()
            .and_then(|m| rep.at.resolve(m))
            .map(|(_, set, r)| (set, r.bandwidth));
        let req = super::cmcd::CmcdRequest {
            kind: request_kind,
            set: set.map(|(s, _)| s),
            bandwidth: set.map(|(_, b)| b),
            service_location: rep
                .candidates
                .get(rep.cand)
                .and_then(|c| c.service_location.as_deref()),
            duration: segment.map(|(_, d)| d),
            next,
        };
        self.cmcd_decorate(&req, &mut url, &mut headers);
        Some((url, headers))
    }

    fn emit(&mut self, id: ResourceId) -> Option<Action> {
        let (rep_id, reference, range, kind) = {
            let info = self.reqs.get(&id)?;
            (info.rep, info.reference.clone(), info.range, info.kind)
        };
        let (url, param_headers) = self.request_url(id, rep_id, &reference, kind)?;
        self.parked.remove(&id);
        self.inflight.insert(id);
        match kind {
            ReqKind::Init => {
                let key = self.rep(rep_id)?.init_key.clone();
                if let Some(e) = self.inits.get_mut(&key) {
                    e.state = InitState::InFlight;
                }
                Some(Action::FetchInit {
                    id,
                    url,
                    byte_range: range,
                    headers: param_headers.clone(),
                })
            }
            ReqKind::Index => Some(Action::FetchIndex {
                id,
                url,
                byte_range: range,
                headers: param_headers,
            }),
            ReqKind::Segment => Some(Action::FetchSegment {
                id,
                url,
                byte_range: range,
                headers: param_headers,
            }),
        }
    }

    // Period activation ----------------------------------------------------

    /// One period lane: the representation this client will fetch, with the
    /// track identity the chosen `AdaptationSet` gives it.
    fn build_lane(&mut self, kind: SetClass, at: RepRef) -> std::result::Result<Lane, DropCause> {
        let rep = self.build_rep(at)?;
        if let Some(plan) = &rep.plan {
            self.report_timeline_boundaries(at, plan);
        }
        let resolved = at.resolve(self.mpd.as_ref().expect("mpd present"));
        Ok(Lane {
            kind,
            set_id: resolved.and_then(|(_, s, _)| s.id),
            identity: track_identity(kind, resolved.map(|(_, s, _)| s)),
            reps: vec![rep],
            queue: VecDeque::new(),
            base: 0,
            count: 0,
            announced_rep: None,
            announced_init: None,
            expired_run: 0,
            issued_end_us: 0,
            gap: Gap::None,
            failing: false,
            resume_us: None,
        })
    }

    fn activate(&mut self, index: usize) {
        self.activate_keeping(index, None);
    }

    /// [`Self::activate`] with the Representations of `kept`, when it names
    /// this Period, in place of the policy's choice.
    fn activate_keeping(&mut self, index: usize, kept: Option<Kept>) {
        let kept = kept.filter(|k| k.index == index);
        let Some(mpd) = self.mpd.as_ref() else { return };
        let timing = period_timings(mpd).get(index).copied();
        let start_us = timing.and_then(|t| t.start).map_or(0, duration_micros);
        let mut selection = select(
            mpd,
            index,
            &self.cfg.policy,
            self.cfg.preferred_audio_language.as_deref(),
        );
        if let Some(kept) = &kept {
            let held = kept
                .video
                .and_then(|at| selection.variants.iter().position(|v| *v == at));
            selection.chosen_variant = held.or(selection.chosen_variant);
            selection.chosen_audio = kept.audio.or(selection.chosen_audio);
        }
        let period_id = mpd.periods.get(index).and_then(|p| p.id.clone());
        let (notices, damage) = dropped_track_notices(index, &selection);
        let video = selection
            .chosen_variant
            .and_then(|i| selection.variants.get(i).copied());
        let audio = selection.chosen_audio;
        let mut run = PeriodRun {
            index,
            id: period_id,
            start_us,
            lanes: Vec::new(),
            selection,
            notices,
            damage,
            started: false,
            issue_done: false,
            seek_us: None,
            trim_from_us: None,
            trim_until_us: None,
            entry_us: None,
            emitted_until_us: 0,
            cut_dropped: false,
            finished: false,
        };
        let pi = self.periods.len();
        for (kind, at) in [(SetClass::Video, video), (SetClass::Audio, audio)] {
            let Some(at) = at else { continue };
            match self.build_lane(kind, at) {
                Ok(lane) => run.lanes.push(lane),
                Err(cause) => run.notices.push(Output::TrackDropped {
                    period: index,
                    set: at.set,
                    rep: Some(at.rep),
                    cause,
                }),
            }
        }
        self.periods.push(run);
        for li in 0..self.periods[pi].lanes.len() {
            self.register_rep(pi, li, 0);
        }
        if kept.is_some_and(|k| k.audio.is_none()) {
            let run = &mut self.periods[pi];
            run.selection.chosen_audio = None;
            for lane in run.lanes.iter_mut().filter(|l| l.kind == SetClass::Audio) {
                if let Some(rep) = lane.reps.last_mut() {
                    rep.dead = true;
                }
            }
        }
    }

    fn init_reference(
        mpd: &Mpd,
        at: RepRef,
        planned: &std::result::Result<crate::address::PlannedRepresentation, PlanError>,
    ) -> std::result::Result<Option<(String, Option<ByteRangeSpec>)>, DropCause> {
        match planned {
            Ok(p) => Ok(p.plan.init().map(|r| (r.reference, r.byte_range))),
            Err(PlanError::Address(AddressError::IndexRequired)) => {
                let Some((period, set, rep)) = at.resolve(mpd) else {
                    return Ok(None);
                };
                Ok(match resolve_segment_info(period, set, rep).ok() {
                    Some(SegmentInfo::Base(b)) => b
                        .initialization
                        .as_ref()
                        .map(|u| (u.source_url.clone().unwrap_or_default(), u.range)),
                    _ => None,
                })
            }
            Err(e) => Err(DropCause::Addressing(plan_error_name(e))),
        }
    }

    fn build_rep(&mut self, at: RepRef) -> std::result::Result<RepState, DropCause> {
        let mpd = self.mpd.as_ref().expect("mpd present");
        let (period, set, rep) = at
            .resolve(mpd)
            .ok_or(DropCause::Addressing("no_such_representation"))?;
        let candidates = filter_candidates(
            representation_candidates(mpd, period, set, rep, self.dash.address.max_base_candidates),
            self.doc_url.as_ref(),
            self.dash.cross_origin_urls,
        );
        if candidates.is_empty() && !self.dash.cross_origin_urls {
            return Err(DropCause::CrossOrigin);
        }
        let params =
            crate::mpd::urls::request_params(mpd, period, set, rep, self.mpd_query.as_deref())
                .map_err(|_| DropCause::UnusableUrl)?;
        let applies = params.includes("segment");
        let query = applies.then(|| params.query()).flatten();
        let planned = plan_representation(mpd, at, &self.plan_options().after_restart())
            .ok()
            .filter(|p| self.may_start_after(p.plan.restart()))
            .map_or_else(|| plan_representation(mpd, at, &self.plan_options()), Ok);
        let init = Self::init_reference(mpd, at, &planned)?.ok_or(DropCause::NoInitialization)?;
        let (plan, index) = match planned {
            Ok(p) => {
                if p.plan.len().is_none() && mpd.kind != PresentationType::Dynamic {
                    return Err(DropCause::UnboundedPlan);
                }
                (Some(p.plan), None)
            }
            Err(PlanError::Address(AddressError::IndexRequired)) => {
                let info = resolve_segment_info(period, set, rep)
                    .map_err(|_| DropCause::Addressing("inherit"))?;
                let range = match info {
                    SegmentInfo::Base(b) => b.index_range,
                    _ => None,
                };
                let range = range.ok_or(DropCause::Addressing("index_required"))?;
                (None, Some(IndexReq { range }))
            }
            Err(e) => return Err(DropCause::Addressing(plan_error_name(&e))),
        };
        let init_range = range_pair(init.1)?;
        // Resolve the init reference first: the state carries the resolved key
        // from construction, so there is no placeholder value and no panic path.
        let init_url = self.resolve_with(&candidates, 0, query.as_ref(), &init.0, false)?;
        let mut init_key_url = init_url;
        init_key_url.set_query(None);
        init_key_url.set_fragment(None);
        let id = RepId(self.next_rep);
        self.next_rep = self.next_rep.saturating_add(1);
        let state = RepState {
            id,
            at,
            candidates,
            cand: 0,
            cand_failures: 0,
            query,
            params,
            plan,
            index,
            init_key: InitKey {
                url: init_key_url,
                range: init_range,
            },
            next_issue: 0,
            start_time: None,
            dead: false,
            set_id: set.id,
            set_pos: at.set,
            rep_key: rep.id.clone(),
            joined: mpd.kind != PresentationType::Dynamic,
            released: false,
            positioned: false,
            last: None,
            tail: None,
            last_number: None,
            demux: None,
        };
        if let Some(ix) = &state.index {
            range_pair(Some(ix.range))?;
            self.resolve(&state, "", false)?;
        }
        let first = state
            .plan
            .as_ref()
            .map(|p| p.get(0))
            .transpose()
            .map_err(|e| DropCause::Addressing(address_name(&e)))?
            .flatten();
        if let Some(seg) = first {
            range_pair(seg.byte_range)?;
            self.resolve(&state, &seg.reference, true)?;
        }
        Ok(state)
    }

    fn register_rep(&mut self, pi: usize, li: usize, ri: usize) {
        let rep = &self.periods[pi].lanes[li].reps[ri];
        let rep_id = rep.id;
        let key = rep.init_key.clone();
        let has_index = rep.index.is_some();
        let index_range = rep.index.as_ref().map(|i| i.range);
        let init_reference = {
            let mpd = self.mpd.as_ref().expect("mpd present");
            let planned = rep.plan.as_ref().map(|p| p.init());
            match planned {
                Some(init) => init.map(|r| (r.reference, r.byte_range)),
                None => Self::init_reference(
                    mpd,
                    rep.at,
                    &Err(PlanError::Address(AddressError::IndexRequired)),
                )
                .ok()
                .flatten(),
            }
        };
        self.rep_loc.insert(rep_id, (pi, li, ri));
        if let std::collections::btree_map::Entry::Vacant(v) = self.inits.entry(key) {
            v.insert(InitEntry {
                state: InitState::Wanted,
                bytes: None,
                specs: Vec::new(),
                skipped_reported: BTreeSet::new(),
            });
            let (reference, range) = init_reference.unwrap_or_default();
            let init_id = ResourceId::Init { rep: rep_id };
            self.reqs.insert(
                init_id,
                ReqInfo {
                    rep: rep_id,
                    reference,
                    range: range.and_then(|r| byte_range_from_spec(r).ok()),
                    kind: ReqKind::Init,
                    avail_from: None,
                    avail_until: None,
                    segment: None,
                    end_us: None,
                },
            );
            self.queue.push_back(init_id);
        }
        if has_index && let Some(r) = index_range {
            let index_id = ResourceId::Index { rep: rep_id };
            self.reqs.insert(
                index_id,
                ReqInfo {
                    rep: rep_id,
                    reference: String::new(),
                    range: byte_range_from_spec(r).ok(),
                    kind: ReqKind::Index,
                    avail_from: None,
                    avail_until: None,
                    segment: None,
                    end_us: None,
                },
            );
            self.queue.push_back(index_id);
        }
    }

    // Deliveries -----------------------------------------------------------

    fn requested(&self, id: ResourceId) -> Result<()> {
        if self.done.contains(&id) {
            return Err(Error::DuplicateResource { id });
        }
        if !self.inflight.contains(&id) {
            return Err(Error::UnrequestedResource { id });
        }
        Ok(())
    }

    fn body_rejection(&self, id: ResourceId, bytes: &[u8]) -> Option<Rejection> {
        if bytes.len() > self.cfg.max_segment_bytes {
            return Some(Rejection::TooLarge);
        }
        let range = self.reqs.get(&id).and_then(|r| r.range)?;
        (u64::try_from(bytes.len()).ok() != Some(range.len())).then_some(Rejection::WrongLength)
    }

    fn max_failures(&self, id: ResourceId) -> u32 {
        match id {
            ResourceId::Segment { .. } => self.cfg.max_segment_failures,
            ResourceId::Init { .. } | ResourceId::Index { .. } => self.cfg.max_init_failures,
        }
    }

    fn count_failure(
        &mut self,
        now: Instant,
        id: ResourceId,
        kind: FailureKind,
        status: Option<http::StatusCode>,
    ) -> FailureClass {
        self.inflight.remove(&id);
        let mut rotated = false;
        let count = self.failures.record(id, ()).count;
        if verdict(count, self.max_failures(id)) == Verdict::GiveUp {
            if self.is_live_mpd() && matches!(id, ResourceId::Segment { .. }) {
                return self.give_up_live_segment(id, status);
            }
            let fatal = match id {
                ResourceId::Segment { .. } => FatalKind::SegmentFetchFailed { id, status },
                ResourceId::Init { .. } | ResourceId::Index { .. } => {
                    FatalKind::InitFetchFailed { id, status }
                }
            };
            self.go_fatal(fatal);
            return FailureClass::GiveUp;
        }
        let doc = self.doc_url.clone();
        let cross = self.dash.cross_origin_urls;
        let rotate_after = self.dash.rotate_after_failures;
        if let Some(rep) = self.rep_mut(id.rep()) {
            rep.cand_failures += 1;
            if rep.cand_failures >= rotate_after
                && rep.candidates.len() > 1
                && let Some(next) = next_same_origin_candidate(rep, doc.as_ref(), cross)
            {
                rep.cand = next;
                rep.cand_failures = 0;
                rotated = true;
            }
        }
        if rotated {
            self.after_rotation(now);
        }
        self.parked.insert(id);
        FailureClass::Retry {
            attempt: count,
            kind,
        }
    }

    fn reject(&mut self, now: Instant, id: ResourceId, reason: Rejection) -> Error {
        let class = self.count_failure(now, id, FailureKind::Invalid, None);
        Error::Rejected { id, reason, class }
    }

    fn clear_success(&mut self, id: ResourceId) {
        self.inflight.remove(&id);
        self.parked.remove(&id);
        self.failures.clear(&id);
        self.mark_done(id);
    }

    /// Feed an Initialization Segment.
    ///
    /// # Errors
    /// [`Error::Rejected`] for an unusable body (counted; see
    /// [`FailureClass`]), also for a segment held for this init that the
    /// demuxer then refused; [`Error::UnrequestedResource`],
    /// [`Error::DuplicateResource`], [`Error::Stopped`].
    pub fn on_init(&mut self, id: ResourceId, bytes: &[u8], now: Instant) -> Result<()> {
        if let Some(child) = self.alt_child(id.rep().get()) {
            let r = child.on_init(id, bytes, now);
            self.alt_drain(now);
            return r;
        }
        self.ensure_live()?;
        let ResourceId::Init { rep } = id else {
            return Err(Error::UnrequestedResource { id });
        };
        self.requested(id)?;
        if let Some(r) = self.body_rejection(id, bytes) {
            return Err(self.reject(now, id, r));
        }
        if !segment::progressive_movie(bytes) {
            return Err(self.reject(now, id, Rejection::InitUndecodable));
        }
        let info = match demux::init_info(bytes, self.cfg.isobmff_limits) {
            Ok(i) => i,
            Err(_) => return Err(self.reject(now, id, Rejection::DemuxFailed)),
        };
        let key = self
            .rep(rep)
            .ok_or(Error::UnrequestedResource { id })?
            .init_key
            .clone();
        if let Some(e) = self.inits.get_mut(&key) {
            e.state = InitState::Ready;
            e.bytes = Some(Arc::new(bytes.to_vec()));
            e.specs = info.specs;
            for s in info.skipped {
                let k = (s.track_id.map(TrackId::value), s.fourcc.clone());
                if e.skipped_reported.insert(k) {
                    self.outputs.push_back(Output::TrackSkipped {
                        track_id: None,
                        fourcc: s.fourcc,
                        reason: s.reason,
                    });
                }
            }
        }
        self.clear_success(id);
        self.reqs.remove(&id);
        self.reset_stages(&key);
        let held = self.demux_held(now, &key);
        self.drain();
        held
    }

    fn demux_held(&mut self, now: Instant, key: &InitKey) -> Result<()> {
        let Some(init) = self.inits.get(key).and_then(|e| e.bytes.clone()) else {
            return Ok(());
        };
        let mut first_error = None;
        let from = self.deliver.min(self.periods.len());
        for pi in from..self.periods.len() {
            for li in 0..self.periods[pi].lanes.len() {
                for qi in 0..self.periods[pi].lanes[li].queue.len() {
                    let Some((id, rep_id, bytes)) = self.take_held(pi, li, qi, key) else {
                        continue;
                    };
                    match self.demux_segment(rep_id, &init, &bytes) {
                        Ok(staged) => {
                            self.periods[pi].lanes[li].queue[qi].state = SlotState::Staged(staged);
                        }
                        Err(_) => {
                            if let Some(id) = id {
                                self.inflight.insert(id);
                                let e = self.reject(now, id, Rejection::DemuxFailed);
                                first_error.get_or_insert(e);
                            }
                        }
                    }
                }
            }
        }
        match first_error {
            Some(e) => Err(e),
            None => Ok(()),
        }
    }

    /// Take the bytes of one queue slot that is held on `key`'s init segment,
    /// marking it issued. `None` means the slot is not held on this init.
    fn take_held(
        &mut self,
        pi: usize,
        li: usize,
        qi: usize,
        key: &InitKey,
    ) -> Option<(Option<ResourceId>, RepId, Vec<u8>)> {
        let lane = &mut self.periods[pi].lanes[li];
        let slot = &lane.queue[qi];
        if !matches!(slot.state, SlotState::Held(_))
            || lane.reps.get(slot.rep).is_none_or(|r| &r.init_key != key)
        {
            return None;
        }
        let rep_id = lane.reps.get(slot.rep).map(|r| r.id)?;
        let slot = &mut lane.queue[qi];
        let SlotState::Held(bytes) = std::mem::replace(&mut slot.state, SlotState::Issued) else {
            return None;
        };
        Some((slot.id, rep_id, bytes))
    }

    /// Feed the `sidx` of a `SegmentBase` Representation.
    ///
    /// # Errors
    /// As [`DashClient::on_init`].
    pub fn on_index(&mut self, id: ResourceId, bytes: &[u8], now: Instant) -> Result<()> {
        if let Some(child) = self.alt_child(id.rep().get()) {
            let r = child.on_index(id, bytes, now);
            self.alt_drain(now);
            return r;
        }
        self.ensure_live()?;
        let ResourceId::Index { rep } = id else {
            return Err(Error::UnrequestedResource { id });
        };
        self.requested(id)?;
        if let Some(r) = self.body_rejection(id, bytes) {
            return Err(self.reject(now, id, r));
        }
        let sidx = match base_index::parse_index(bytes) {
            Ok(s) => s,
            Err(_) => return Err(self.reject(now, id, Rejection::BadIndex)),
        };
        let (at, range) = {
            let r = self.rep(rep).ok_or(Error::UnrequestedResource { id })?;
            let range = r.index.as_ref().map(|i| i.range);
            (r.at, range)
        };
        let Some(range) = range else {
            return Err(Error::UnrequestedResource { id });
        };
        let anchor = match base_index::anchor_after(&range) {
            Ok(a) => a,
            Err(_) => return Err(self.reject(now, id, Rejection::BadIndex)),
        };
        let planned = {
            let mpd = self.mpd.as_ref().expect("mpd present");
            plan_representation(mpd, at, &self.plan_options().with_index(&sidx, anchor))
        };
        self.clear_success(id);
        self.reqs.remove(&id);
        match planned {
            Ok(p) => {
                let start = self.rep_mut(rep).and_then(|r| r.start_time.take());
                match start.map_or(Ok(None), |t| p.plan.index_at_or_before(t)) {
                    Ok(index) => {
                        if let Some(r) = self.rep_mut(rep) {
                            r.next_issue = index.unwrap_or(0);
                            r.plan = Some(p.plan);
                        }
                    }
                    Err(e) => self.drop_rep_in(rep, DropCause::Addressing(address_name(&e))),
                }
            }
            Err(e) => self.drop_rep_in(rep, DropCause::Addressing(plan_error_name(&e))),
        }
        self.drain();
        Ok(())
    }

    /// Feed a Media Segment.
    ///
    /// # Errors
    /// As [`DashClient::on_init`]; a progressive MP4 additionally ends the
    /// presentation.
    pub fn on_segment(&mut self, id: ResourceId, bytes: &[u8], now: Instant) -> Result<()> {
        if let Some(child) = self.alt_child(id.rep().get()) {
            let r = child.on_segment(id, bytes, now);
            self.alt_drain(now);
            return r;
        }
        self.ensure_live()?;
        let ResourceId::Segment { rep, .. } = id else {
            return Err(Error::UnrequestedResource { id });
        };
        self.requested(id)?;
        if let Some(r) = self.body_rejection(id, bytes) {
            return Err(self.reject(now, id, r));
        }
        if segment::progressive_movie(bytes) {
            self.inflight.remove(&id);
            self.go_fatal(FatalKind::NonFragmentedMp4 { id });
            return Err(Error::Rejected {
                id,
                reason: Rejection::NonFragmentedMp4,
                class: FailureClass::GiveUp,
            });
        }
        if !segment::media_fragment(bytes) {
            return Err(self.reject(now, id, Rejection::NotMedia));
        }
        let key = self
            .rep(rep)
            .ok_or(Error::UnrequestedResource { id })?
            .init_key
            .clone();
        let init = self.inits.get(&key).and_then(|e| e.bytes.clone());
        let state = match init {
            Some(init) => match self.demux_segment(rep, &init, bytes) {
                Ok(staged) => SlotState::Staged(staged),
                Err(_) => return Err(self.reject(now, id, Rejection::DemuxFailed)),
            },
            None => SlotState::Held(bytes.to_vec()),
        };
        let Some(slot) = self.slot_mut(id) else {
            return Err(Error::UnrequestedResource { id });
        };
        slot.state = state;
        self.inflight.remove(&id);
        self.parked.remove(&id);
        self.failures.clear(&id);
        self.mark_done(id);
        self.segment_delivered(id);
        self.drain();
        Ok(())
    }

    fn slot_mut(&mut self, id: ResourceId) -> Option<&mut Slot> {
        let (p, l, _) = *self.rep_loc.get(&id.rep())?;
        self.periods
            .get_mut(p)?
            .lanes
            .get_mut(l)?
            .queue
            .iter_mut()
            .find(|s| s.id == Some(id))
    }

    /// Report a failed fetch.
    ///
    /// # Errors
    /// [`Error::UnrequestedResource`] when `id` is not outstanding;
    /// [`Error::Stopped`].
    pub fn on_failure(
        &mut self,
        id: ResourceId,
        failure: Failure,
        now: Instant,
    ) -> Result<FailureClass> {
        if let Some(child) = self.alt_child(id.rep().get()) {
            let r = child.on_failure(id, failure, now);
            self.alt_drain(now);
            return r;
        }
        self.ensure_live()?;
        if !self.inflight.contains(&id) {
            return Err(Error::UnrequestedResource { id });
        }
        if self.is_live_mpd() && matches!(id, ResourceId::Segment { .. }) {
            return self.live_segment_failure(now, id, failure);
        }
        let status = live::status_of(failure);
        if status.is_some_and(|s| matches!(s, http::StatusCode::NOT_FOUND | http::StatusCode::GONE))
            && self.is_missing_tail(id)
        {
            self.inflight.remove(&id);
            self.failures.clear(&id);
            if let Some(live) = self.live.as_mut() {
                live.early.remove(&id);
            }
            self.mark_done(id);
            if let Some(slot) = self.slot_mut(id) {
                slot.state = SlotState::Skipped { marker: false };
            }
            self.report_segment_lost(id);
            self.drain();
            return Ok(FailureClass::EndTail);
        }
        Ok(self.count_failure(now, id, live::failure_kind(failure), status))
    }

    fn is_missing_tail(&self, id: ResourceId) -> bool {
        let ResourceId::Segment { rep, .. } = id else {
            return false;
        };
        let Some((pi, li, _)) = self.rep_loc.get(&rep).copied() else {
            return false;
        };
        let lane = &self.periods[pi].lanes[li];
        let Some(slot) = lane.queue.iter().find(|s| s.id == Some(id)) else {
            return false;
        };
        let Some(r) = lane.reps.get(slot.rep) else {
            return false;
        };
        let Some(plan) = r.plan.as_ref() else {
            return false;
        };
        let Some((place, duration)) = self.reqs.get(&id).and_then(|r| r.segment) else {
            return false;
        };
        plan.len()
            .is_some_and(|n| n > 1 && place.next_in(plan) >= n)
            && duration < self.dash.missing_tail_max
    }

    /// Request again a resource that [`DashClient::on_failure`] or a
    /// rejection classified [`FailureClass::Retry`], after the caller's
    /// backoff. `false` when `id` is not waiting for a retry, or when its
    /// segment has left the live MPD, which names another one by its URL now:
    /// that one is lost ([`Output::SegmentLost`]).
    pub fn retry(&mut self, id: ResourceId, _now: Instant) -> bool {
        if let Some(child) = self.alt_child(id.rep().get()) {
            return child.retry(id, _now);
        }
        if self.stopped() || !self.parked.remove(&id) {
            return false;
        }
        if !self.address_again(id) {
            self.give_up_live_segment(id, None);
            return false;
        }
        self.queue.push_front(id);
        true
    }

    /// Name a segment to request again as the MPD held now does: without
    /// `@startNumber` its old `$Number$` may name another one by now. `false`
    /// when the MPD no longer lists the segment and gives its URL to another.
    pub(super) fn address_again(&mut self, id: ResourceId) -> bool {
        let Some((place, _)) = self.reqs.get(&id).and_then(|r| r.segment) else {
            return true;
        };
        let Some(plan) = self.rep(id.rep()).and_then(|r| r.plan.as_ref()) else {
            return true;
        };
        let at = |index| plan.get(index).ok().flatten();
        let listed = place.same_in(plan).and_then(at);
        let successor = at(place.same_number_in(plan));
        let Some(request) = self.reqs.get_mut(&id) else {
            return true;
        };
        let Some(segment) = listed else {
            return successor.is_none_or(|s| {
                s.reference != request.reference || range_pair(s.byte_range) != Ok(request.range)
            });
        };
        if let Ok(range) = range_pair(segment.byte_range) {
            request.reference = segment.reference.clone();
            request.range = range;
            request.segment = Some((Place::of(&segment), segment.duration));
        }
        true
    }

    /// Give up on one segment: it counts as delivered and a
    /// [`Output::Discontinuity`] marks the gap. `false` when `id` is not a
    /// segment waiting for a retry.
    pub fn skip(&mut self, id: ResourceId, _now: Instant) -> bool {
        if let Some(child) = self.alt_child(id.rep().get()) {
            return child.skip(id, _now);
        }
        if self.stopped() || !matches!(id, ResourceId::Segment { .. }) || !self.parked.remove(&id) {
            return false;
        }
        self.failures.clear(&id);
        if let Some(live) = self.live.as_mut() {
            live.early.remove(&id);
        }
        self.mark_done(id);
        if let Some(slot) = self.slot_mut(id) {
            slot.state = SlotState::Skipped { marker: true };
        }
        self.report_segment_lost(id);
        self.drain();
        true
    }

    // Delivery -------------------------------------------------------------

    fn drain(&mut self) {
        loop {
            if self.phase != Phase::Running {
                return;
            }
            let Some(pi) = (self.deliver < self.periods.len()).then_some(self.deliver) else {
                return;
            };
            if !self.periods[pi].started {
                if !self.ready_to_start(pi) {
                    return;
                }
                self.start_period(pi);
            }
            self.deliver_slots(pi);
            let p = &self.periods[pi];
            let complete = p.issue_done && p.lanes.iter().all(|l| l.queue.is_empty());
            if !complete {
                return;
            }
            self.periods[pi].finished = true;
            self.periods[pi].lanes.clear();
            let total = self.mpd.as_ref().map_or(0, |m| m.periods.len());
            let last_of_mpd = self.periods[pi].index + 1 >= total;
            self.deliver += 1;
            self.prune_finished();
            if last_of_mpd {
                if self.live_open() {
                    return;
                }
                if self.any_started {
                    self.outputs.push_back(Output::EndOfStream);
                    self.phase = Phase::Ended;
                    self.live = None;
                } else {
                    self.go_fatal(FatalKind::MpdInvalid {
                        reason: "no_playable_representation",
                    });
                }
                return;
            }
        }
    }

    fn prune_finished(&mut self) {
        while self.deliver > 0 && self.issue > 0 && self.periods.first().is_some_and(|p| p.finished)
        {
            self.periods.remove(0);
            self.deliver -= 1;
            self.issue -= 1;
            self.rep_loc.retain(|_, loc| loc.0 != 0);
            for loc in self.rep_loc.values_mut() {
                loc.0 -= 1;
            }
        }
        let mut keep: BTreeSet<InitKey> = self
            .periods
            .iter()
            .flat_map(|p| p.lanes.iter())
            .flat_map(|l| l.reps.iter())
            .map(|r| r.init_key.clone())
            .collect();
        if let Some(prev) = &self.prev {
            keep.extend(prev.lanes.iter().map(|(_, _, k)| k.clone()));
        }
        self.inits.retain(|k, _| keep.contains(k));
    }

    fn ready_to_start(&self, pi: usize) -> bool {
        !self.live_blocked()
            && self.periods[pi].lanes.iter().all(|lane| {
                lane.current().is_none_or(|rep| {
                    self.inits
                        .get(&rep.init_key)
                        .is_some_and(|e| e.state == InitState::Ready)
                })
            })
    }

    fn start_period(&mut self, pi: usize) {
        self.periods[pi].started = true;
        let mut assignments: Vec<(usize, u32, u32)> = Vec::new();
        let mut used_ranges: Vec<(u32, u32)> = Vec::new();
        for li in 0..self.periods[pi].lanes.len() {
            let n = self.periods[pi].lanes[li]
                .current()
                .and_then(|r| self.inits.get(&r.init_key))
                .map_or(0, |e| u32::try_from(e.specs.len()).unwrap_or(u32::MAX));
            let identity = self.periods[pi].lanes[li].identity.clone();
            let base = allocate_track_base(
                &mut self.track_ids,
                &mut self.next_track_id,
                &mut used_ranges,
                identity,
                n,
            );
            assignments.push((li, base, n));
        }
        for (li, base, n) in assignments {
            let lane = &mut self.periods[pi].lanes[li];
            lane.base = base;
            lane.count = n;
        }
        let current: Vec<TrackIdentity> = self.periods[pi]
            .lanes
            .iter()
            .map(|lane| lane.identity.clone())
            .collect();
        prune_track_ids(
            &mut self.track_ids,
            current.iter().chain(self.previous_identities.iter()),
        );
        self.previous_identities = current;
        let notices = std::mem::take(&mut self.periods[pi].notices);
        self.outputs.extend(notices);
        let damage = std::mem::take(&mut self.periods[pi].damage);
        for report in damage {
            self.publish_damage(report);
        }
        let live: Vec<usize> = (0..self.periods[pi].lanes.len())
            .filter(|&li| self.periods[pi].lanes[li].current().is_some())
            .collect();
        if live.is_empty() {
            self.periods[pi].issue_done = true;
            return;
        }
        let first = !self.any_started;
        self.any_started = true;
        let continuous = !first && self.is_continuous(pi);
        let manifest = self.manifest(pi);
        let p = &self.periods[pi];
        self.outputs.push_back(Output::Manifest(manifest));
        self.outputs.push_back(Output::PeriodChanged {
            index: p.index,
            id: p.id.clone(),
            start: Duration::from_micros(u64::try_from(p.start_us.max(0)).unwrap_or(u64::MAX)),
            continuous,
        });
        if !first && !continuous {
            self.discontinuity();
        }
        let mut summary = Vec::new();
        for li in live {
            let lane = &mut self.periods[pi].lanes[li];
            let ri = lane.reps.len() - 1;
            let key = lane.reps[ri].init_key.clone();
            summary.push((lane.kind, lane.set_id, key.clone()));
            if !continuous && let Some(bytes) = self.inits.get(&key).and_then(|e| e.bytes.as_ref())
            {
                self.outputs.push_back(Output::Init(bytes.as_ref().clone()));
            }
            lane.announced_init = Some(key);
            lane.announced_rep = Some(ri);
        }
        self.announce_tracks(pi);
        self.forget_other_lanes(pi);
        self.prev = Some(PrevPeriod {
            id: self.periods[pi].id.clone(),
            lanes: summary,
        });
    }

    fn is_continuous(&self, pi: usize) -> bool {
        let Some(prev) = &self.prev else { return false };
        let Some(prev_id) = prev.id.as_deref() else {
            return false;
        };
        let Some(mpd) = self.mpd.as_ref() else {
            return false;
        };
        let p = &self.periods[pi];
        let live: Vec<&Lane> = p.lanes.iter().filter(|l| l.current().is_some()).collect();
        if live.len() != prev.lanes.len() {
            return false;
        }
        live.iter()
            .zip(&prev.lanes)
            .all(|(lane, (kind, set_id, key))| {
                let Some(rep) = lane.current() else {
                    return false;
                };
                let Some((_, set, _)) = rep.at.resolve(mpd) else {
                    return false;
                };
                lane.kind == *kind
                    && lane.set_id.is_some()
                    && lane.set_id == *set_id
                    && &rep.init_key == key
                    && continuity_signals(set, prev_id)
            })
    }

    fn announce_tracks(&mut self, pi: usize) {
        let mut specs: Vec<TrackSpec> = Vec::new();
        for lane in &self.periods[pi].lanes {
            let Some(rep) = lane.current() else { continue };
            let Some(entry) = self.inits.get(&rep.init_key) else {
                continue;
            };
            for (pos, spec) in entry.specs.iter().enumerate() {
                let pos = u32::try_from(pos).unwrap_or(u32::MAX);
                if pos >= lane.count {
                    break;
                }
                let mut s = spec.clone();
                s.track_id = TrackId::new(lane.base.saturating_add(pos));
                specs.push(s);
            }
        }
        let fingerprint = format!("{specs:?}");
        if self.announced_tracks.as_deref() != Some(fingerprint.as_str()) {
            self.announced_tracks = Some(fingerprint);
            self.outputs.push_back(Output::Tracks(specs));
        }
    }

    fn deliver_slots(&mut self, pi: usize) {
        for li in 0..self.periods[pi].lanes.len() {
            while self.periods[pi].lanes[li]
                .queue
                .front()
                .is_some_and(|f| !matches!(f.state, SlotState::Issued | SlotState::Held(_)))
            {
                let Some(slot) = self.periods[pi].lanes[li].queue.pop_front() else {
                    break;
                };
                if !matches!(slot.state, SlotState::Marker) {
                    self.outstanding = self.outstanding.saturating_sub(1);
                }
                let info = slot.id.and_then(|id| self.reqs.remove(&id));
                match slot.state {
                    SlotState::Marker => self.report_gap(pi, li),
                    SlotState::Skipped { marker } => {
                        if marker {
                            self.report_gap(pi, li);
                        }
                    }
                    SlotState::Staged(staged) => {
                        let gap = &mut self.periods[pi].lanes[li].gap;
                        if std::mem::replace(gap, Gap::None) == Gap::Grown {
                            self.discontinuity();
                        }
                        if let Some(info) = info {
                            self.note_delivered(pi, li, &info);
                        }
                        self.emit_staged(pi, li, slot.rep, slot.id, staged);
                    }
                    SlotState::Issued | SlotState::Held(_) => {}
                }
            }
            self.prune_superseded(pi, li);
        }
    }

    /// Media of lane `li` is missing here. A run of it is one discontinuity
    /// where it begins, and one more where the lane goes on when the run is
    /// longer and other lanes were output meanwhile.
    fn report_gap(&mut self, pi: usize, li: usize) {
        let adjacent = self.last_was_discontinuity;
        let gap = &mut self.periods[pi].lanes[li].gap;
        match gap {
            Gap::None => {
                *gap = Gap::Reported;
                self.discontinuity();
            }
            Gap::Reported if !adjacent => *gap = Gap::Grown,
            Gap::Reported | Gap::Grown => {}
        }
    }

    fn announce_rep_init(&mut self, pi: usize, li: usize, rep_idx: usize) {
        if self.periods[pi].lanes[li].announced_rep == Some(rep_idx) {
            return;
        }
        let key = self.periods[pi].lanes[li].reps[rep_idx].init_key.clone();
        if self.periods[pi].lanes[li].announced_init.as_ref() != Some(&key) {
            if let Some(bytes) = self.inits.get(&key).and_then(|e| e.bytes.as_ref()) {
                self.outputs.push_back(Output::Init(bytes.as_ref().clone()));
            }
            self.periods[pi].lanes[li].announced_init = Some(key);
        }
        self.periods[pi].lanes[li].announced_rep = Some(rep_idx);
        self.announce_tracks(pi);
    }

    fn emit_staged(
        &mut self,
        pi: usize,
        li: usize,
        rep_idx: usize,
        id: Option<ResourceId>,
        staged: Staged,
    ) {
        self.announce_rep_init(pi, li, rep_idx);
        let lane = &self.periods[pi].lanes[li];
        let key = &lane.reps[rep_idx].init_key;
        let locals: Vec<u32> = self
            .inits
            .get(key)
            .map(|e| e.specs.iter().map(|s| s.track_id.value()).collect())
            .unwrap_or_default();
        let (base, count) = (lane.base, lane.count);
        let map = |local: u32| -> Option<TrackId> {
            let pos = locals.iter().position(|l| *l == local)?;
            let pos = u32::try_from(pos).ok()?;
            (pos < count).then(|| TrackId::new(base.saturating_add(pos)))
        };
        for damage in staged.damage {
            self.publish_damage(damage);
        }
        if staged.damaged > 0
            && let Some(id) = id
        {
            self.outputs.push_back(Output::FragmentDamaged {
                id,
                skipped: staged.damaged,
            });
        }
        for s in staged.skipped {
            let k = (s.track_id.map(TrackId::value), s.fourcc.clone());
            let first = self
                .inits
                .get_mut(&self.periods[pi].lanes[li].reps[rep_idx].init_key.clone())
                .is_some_and(|e| e.skipped_reported.insert(k));
            if first {
                self.outputs.push_back(Output::TrackSkipped {
                    track_id: s.track_id.and_then(|t| map(t.value())),
                    fourcc: s.fourcc,
                    reason: s.reason,
                });
            }
        }
        let rep = &self.periods[pi].lanes[li].reps[rep_idx];
        let offset_us = rep.plan.as_ref().map_or(0, |plan| {
            ticks_micros(plan.presentation_time_offset(), plan.timescale().get())
        });
        let timescales: Vec<(u32, u32)> = self
            .inits
            .get(&rep.init_key)
            .map(|e| {
                e.specs
                    .iter()
                    .map(|s| (s.track_id.value(), s.timescale.get()))
                    .collect()
            })
            .unwrap_or_default();
        let (from, until) = (
            self.periods[pi].trim_from_us,
            self.periods[pi].trim_until_us,
        );
        for (local, mut samples) in staged.tracks {
            let ts = timescales
                .iter()
                .find(|(t, _)| *t == local)
                .map(|(_, ts)| *ts);
            let trimmed = ts.map_or(Trimmed::default(), |ts| {
                trim_to_window(&mut samples, ts, offset_us, from, until)
            });
            if trimmed.cut {
                self.periods[pi].cut_dropped = true;
            }
            if let Some(end) = trimmed.end_us {
                let run = &mut self.periods[pi];
                run.emitted_until_us = run.emitted_until_us.max(end);
            }
            let present_from = trimmed.present_from;
            if samples.is_empty() {
                continue;
            }
            if let Some(track_id) = map(local) {
                self.last_was_discontinuity = false;
                if let Some(pts) = present_from {
                    self.outputs
                        .push_back(Output::PresentFrom { track_id, pts });
                }
                self.outputs
                    .push_back(Output::Samples { track_id, samples });
            }
        }
    }

    // Manifest and switching ----------------------------------------------

    fn init_url_of(&self, at: RepRef) -> std::result::Result<Option<String>, DropCause> {
        let Some(mpd) = self.mpd.as_ref() else {
            return Ok(None);
        };
        let planned = plan_representation(mpd, at, &self.plan_options().after_restart());
        let Some((reference, _)) = Self::init_reference(mpd, at, &planned)? else {
            return Ok(None);
        };
        let Some((period, set, rep)) = at.resolve(mpd) else {
            return Ok(None);
        };
        let cands = filter_candidates(
            representation_candidates(mpd, period, set, rep, self.dash.address.max_base_candidates),
            self.doc_url.as_ref(),
            self.dash.cross_origin_urls,
        );
        Ok(cands.first().and_then(|c| {
            c.resolve(self.doc_url.as_ref(), &reference)
                .ok()
                .map(|r| match r {
                    crate::mpd::base_url::ResolvedRef::Absolute(u) => u.to_string(),
                    crate::mpd::base_url::ResolvedRef::Relative(s) => s,
                })
        }))
    }

    /// One `VariantInfo` per selected video Representation, in selection order.
    fn variant_infos(
        &self,
        mpd: &Mpd,
        p: &PeriodRun,
        audio_group: Option<&str>,
    ) -> Vec<VariantInfo> {
        p.selection
            .variants
            .iter()
            .filter_map(|&at| {
                let (_, set, rep) = at.resolve(mpd)?;
                let common = effective_common(set, rep);
                Some(VariantInfo {
                    rep: at,
                    init_url: self.init_url_of(at).ok().flatten(),
                    bandwidth: rep.bandwidth,
                    resolution: common.width.zip(common.height),
                    codecs: common.codecs,
                    audio_group: audio_group.map(str::to_owned),
                })
            })
            .collect()
    }

    /// One `AudioRendition` per selected audio `AdaptationSet`, named by its
    /// first label, else its language, else its first Representation's id.
    fn audio_renditions(
        &self,
        mpd: &Mpd,
        period: &broadcast_dash::Period,
        p: &PeriodRun,
    ) -> Vec<AudioRendition> {
        p.selection
            .audio_sets
            .iter()
            .filter_map(|a| {
                let set = period.adaptation_sets.get(a.set)?;
                let first = a.reps.first()?;
                let (_, _, first_rep) = first.resolve(mpd)?;
                let chosen = p
                    .selection
                    .chosen_audio
                    .filter(|c| c.set == a.set)
                    .unwrap_or(*first);
                Some(AudioRendition {
                    set: a.set,
                    group: set.group.or(set.id).map(|g| g.to_string()),
                    name: set
                        .labels
                        .first()
                        .map(|l| l.text.clone())
                        .or_else(|| set.lang.clone())
                        .unwrap_or_else(|| first_rep.id.clone()),
                    language: set.lang.clone(),
                    default: a.is_main,
                    autoselect: true,
                    init_url: self.init_url_of(chosen).ok().flatten(),
                    reps: a.reps.clone(),
                })
            })
            .collect()
    }

    fn manifest(&self, pi: usize) -> ManifestSelection {
        let mpd = self.mpd.as_ref().expect("mpd present");
        let p = &self.periods[pi];
        let period = &mpd.periods[p.index];
        let audio_group = p
            .selection
            .chosen_audio
            .and_then(|a| period.adaptation_sets.get(a.set))
            .and_then(|s| s.group.or(s.id))
            .map(|g| g.to_string());
        let variants = self.variant_infos(mpd, p, audio_group.as_deref());
        let audio = self.audio_renditions(mpd, period, p);
        let chosen_audio = p
            .selection
            .chosen_audio
            .and_then(|c| p.selection.audio_sets.iter().position(|a| a.set == c.set));
        ManifestSelection {
            period: p.index,
            variants,
            chosen: p.selection.chosen_variant,
            audio,
            chosen_audio,
        }
    }

    /// Switch the video lane to variant `index` of the latest
    /// [`Output::Manifest`]. Segments already requested keep their
    /// Representation; the new one continues from the segment containing the
    /// next unrequested media time, its init is fetched, and the track set is
    /// re-announced (DESIGN 5.6). A switch that is not segment-aligned
    /// (`@segmentAlignment` with `@startWithSAP` 1 or 2 on the new set) is
    /// marked with a [`Output::Discontinuity`].
    ///
    /// # Errors
    /// [`Error::NoSuchVariant`]; [`Error::NotSwitchable`] when the Period
    /// being played is not the one being fetched, there is no video lane, or
    /// nothing is left to fetch; [`Error::Stopped`].
    pub fn select_representation(&mut self, index: usize) -> Result<()> {
        self.ensure_live()?;
        let pi = self.switchable_period()?;
        let at = *self.periods[pi]
            .selection
            .variants
            .get(index)
            .ok_or(Error::NoSuchVariant)?;
        self.switch_lane(pi, SetClass::Video, at)?;
        self.periods[pi].selection.chosen_variant = Some(index);
        Ok(())
    }

    /// Play audio set `index` of the latest [`Output::Manifest`]'s `audio`
    /// list, or stop audio with `None`. The best Representation of the set
    /// the codec policy allows is used; segments already requested keep their
    /// Representation, the new one continues from the segment containing the
    /// next unrequested media time and the track set is re-announced. The
    /// audio track ids keep their numbers. `None` stops requesting audio
    /// segments (those already requested are still delivered); a later
    /// `Some` starts audio again.
    ///
    /// # Errors
    /// [`Error::NoSuchAudio`] for an index outside the list;
    /// [`Error::NotSwitchable`] when the Period being played is not the one
    /// being fetched or it has no audio lane; [`Error::Stopped`].
    pub fn select_audio(&mut self, index: Option<usize>) -> Result<()> {
        self.ensure_live()?;
        let pi = self.switchable_period()?;
        let Some(index) = index else {
            let lane = self.periods[pi]
                .lanes
                .iter_mut()
                .find(|l| l.kind == SetClass::Audio)
                .ok_or(Error::NotSwitchable)?;
            if let Some(rep) = lane.reps.last_mut() {
                rep.dead = true;
            }
            self.periods[pi].selection.chosen_audio = None;
            return Ok(());
        };
        let at = self.best_audio_rep(pi, index)?;
        self.switch_lane(pi, SetClass::Audio, at)?;
        self.periods[pi].selection.chosen_audio = Some(at);
        Ok(())
    }

    fn switchable_period(&self) -> Result<usize> {
        let pi = self.deliver;
        if pi != self.issue || self.periods.get(pi).is_none_or(|p| !p.started) {
            return Err(Error::NotSwitchable);
        }
        Ok(pi)
    }

    fn best_audio_rep(&self, pi: usize, index: usize) -> Result<RepRef> {
        let mpd = self.mpd.as_ref().expect("mpd present");
        let set = self.periods[pi]
            .selection
            .audio_sets
            .get(index)
            .ok_or(Error::NoSuchAudio)?;
        let bandwidth = |r: &RepRef| r.resolve(mpd).map_or(0, |(_, _, rep)| rep.bandwidth);
        set.reps
            .iter()
            .max_by_key(|r| bandwidth(r))
            .copied()
            .ok_or(Error::NoSuchAudio)
    }

    fn switch_lane(&mut self, pi: usize, kind: SetClass, at: RepRef) -> Result<()> {
        let revive = kind == SetClass::Audio;
        let li = self.periods[pi]
            .lanes
            .iter()
            .position(|l| l.kind == kind && (revive || l.current().is_some()))
            .ok_or(Error::NotSwitchable)?;
        let read = {
            let lane = &self.periods[pi].lanes[li];
            let cur = lane.reps.last().ok_or(Error::NotSwitchable)?;
            let plan = cur.plan.as_ref().ok_or(Error::NotSwitchable)?;
            let end = plan
                .len()
                .and_then(|n| n.checked_sub(1))
                .map_or(Ok(None), |last| plan.get(last));
            (cur.at, cur.dead, plan.get(cur.next_issue), end)
        };
        let (current_at, was_dead, current, end) = read;
        let switch = match current {
            Ok(Some(seg)) => Place::of(&seg),
            found => {
                let end = end.map_err(|_| Error::NotSwitchable)?;
                let end = end.ok_or(Error::NotSwitchable)?;
                if let Err(e) = found {
                    self.rep_segment_error(pi, li, address_name(&e));
                    return Err(Error::NotSwitchable);
                }
                Place::end_of(&end)
            }
        };
        if current_at == at && !was_dead {
            return Ok(());
        }
        let aligned = {
            let mpd = self.mpd.as_ref().expect("mpd present");
            at.resolve(mpd).is_some_and(|(_, set, _)| {
                set.segment_alignment
                    && matches!(
                        set.start_with_sap,
                        Some(START_WITH_SAP_1 | START_WITH_SAP_2)
                    )
            })
        };
        let mut rep = match self.build_rep(at) {
            Ok(r) => r,
            Err(cause) => {
                self.drop_rep(pi, li, cause);
                return Err(Error::NotSwitchable);
            }
        };
        match rep.plan.as_ref() {
            Some(plan) => {
                rep.next_issue = switch.index_in(plan);
                rep.joined = true;
                let last = rep
                    .next_issue
                    .checked_sub(1)
                    .map_or(Ok(None), |i| plan.get(i))
                    .map_err(|_| Error::NotSwitchable)?;
                rep.last = last.map(|s| Place::of(&s));
            }
            None => rep.start_time = Some(switch.start()),
        }
        if !aligned {
            self.periods[pi].lanes[li].queue.push_back(Slot {
                id: None,
                rep: 0,
                state: SlotState::Marker,
            });
        }
        self.prune_superseded(pi, li);
        let ri = self.periods[pi].lanes[li].reps.len();
        self.periods[pi].lanes[li].reps.push(rep);
        self.periods[pi].issue_done = false;
        self.register_rep(pi, li, ri);
        self.prune_superseded(pi, li);
        Ok(())
    }
}

fn next_same_origin_candidate(rep: &RepState, doc: Option<&Url>, cross: bool) -> Option<usize> {
    let len = rep.candidates.len();
    if len <= 1 {
        return None;
    }
    let mut next = (rep.cand + 1) % len;
    for _ in 0..len {
        let ok = cross
            || doc.is_none_or(|d| {
                rep.candidates[next]
                    .resolve(Some(d), "")
                    .ok()
                    .and_then(|r| match r {
                        crate::mpd::base_url::ResolvedRef::Absolute(u) => Some(u),
                        crate::mpd::base_url::ResolvedRef::Relative(_) => None,
                    })
                    .map(|p| url_ref::same_origin(d, &p))
                    .unwrap_or(false)
            });
        if ok && next != rep.cand {
            return Some(next);
        }
        next = (next + 1) % len;
    }
    None
}

#[derive(Default)]
struct Trimmed {
    present_from: Option<i64>,
    cut: bool,
    end_us: Option<i128>,
}

fn trim_to_window(
    samples: &mut Vec<transmux::Sample>,
    ts: u32,
    offset_us: i128,
    from: Option<i128>,
    until: Option<i128>,
) -> Trimmed {
    let mut result = Trimmed::default();
    let at = |s: &transmux::Sample| {
        s.timing
            .and_then(|t| t.pts())
            .and_then(|p| u64::try_from(p).ok())
            .map(|p| ticks_micros(p, ts) - offset_us)
    };
    if from.is_some() || until.is_some() {
        samples.retain(|s| at(s).is_some());
    }
    if let Some(f) = from {
        match samples.iter().position(|s| at(s).is_some_and(|p| p >= f)) {
            None => samples.clear(),
            Some(k) => {
                let head = samples[..=k]
                    .iter()
                    .rposition(|s| s.flags.is_sync)
                    .unwrap_or(0);
                samples.drain(..head);
                if samples.iter().any(|s| at(s).is_some_and(|p| p < f)) {
                    result.present_from = Some(micros_ticks(f + offset_us, ts));
                }
            }
        }
    }
    if let Some(u) = until
        && let Some(j) = samples.iter().position(|s| at(s).is_some_and(|p| p >= u))
    {
        samples.truncate(j);
        result.cut = true;
    }
    result.end_us = samples
        .iter()
        .filter_map(|s| {
            let d = s.timing.and_then(|t| t.duration()).unwrap_or(0);
            Some(at(s)? + ticks_micros(u64::from(d), ts))
        })
        .max();
    result
}

/// Microseconds as ticks of a `timescale` clock.
fn micros_ticks(us: i128, timescale: u32) -> i64 {
    i64::try_from(us * i128::from(timescale) / i128::from(MICROS_PER_SECOND)).unwrap_or(i64::MAX)
}

/// `ticks` of a `timescale` clock in microseconds.
fn ticks_micros(ticks: u64, timescale: u32) -> i128 {
    i128::from(ticks) * i128::from(MICROS_PER_SECOND) / i128::from(timescale.max(1))
}

const MICROS_PER_SECOND: u32 = 1_000_000;

fn ranges_overlap(a_base: u32, a_len: u32, b_base: u32, b_len: u32) -> bool {
    let a_end = a_base.saturating_add(a_len);
    let b_end = b_base.saturating_add(b_len);
    a_base < b_end && b_base < a_end
}

fn allocate_track_base(
    track_ids: &mut BTreeMap<TrackIdentity, (u32, u32)>,
    next_track_id: &mut u32,
    used: &mut Vec<(u32, u32)>,
    identity: TrackIdentity,
    n: u32,
) -> u32 {
    if n == 0 {
        return 0;
    }
    if let Some((existing, len)) = track_ids.get(&identity).copied()
        && len >= n
        && !used.iter().any(|&(b, l)| ranges_overlap(existing, n, b, l))
    {
        used.push((existing, n));
        return existing;
    }
    let base = *next_track_id;
    *next_track_id = next_track_id.saturating_add(n);
    track_ids.insert(identity, (base, n));
    used.push((base, n));
    base
}

/// Drops identities outside `keep`. `next_track_id` is never lowered, so a
/// pruned identity that returns gets a fresh range and no id is announced for
/// two identities. `next_track_id` saturates at `u32::MAX`; at 20 tracks per
/// Period and one Period every 10 s that takes over 700 years.
fn prune_track_ids<'a>(
    track_ids: &mut BTreeMap<TrackIdentity, (u32, u32)>,
    keep: impl Iterator<Item = &'a TrackIdentity>,
) {
    let keep: BTreeSet<&TrackIdentity> = keep.collect();
    track_ids.retain(|identity, _| keep.contains(identity));
}

#[cfg(test)]
mod tests;

/// What one pass over an MPD's event streams and preselections found: the
/// outputs to emit, the notices to raise once, the alternative-MPD events to
/// receive, and the keys that are still live (anything else is pruned).
#[derive(Default)]
struct MpdScan {
    out: Vec<Output>,
    notices: Vec<Notice>,
    received: Vec<(
        usize,
        crate::alt_mpd::AltEvent,
        Option<broadcast_dash::EventStatus>,
    )>,
    alt_periods: BTreeSet<crate::client::engine::alt::PeriodKey>,
    alt_events: BTreeSet<u64>,
    selection_keys: BTreeSet<(Option<String>, Option<u64>, core::time::Duration)>,
    preselection_keys: BTreeSet<(Option<String>, Option<String>)>,
    unhandled: bool,
}

/// Walk every period's `EventStream`s and `Preselection`s once. `*_seen` are
/// the engine's own "already emitted" sets, taken by reference so this needs
/// no borrow of the whole engine while the MPD is borrowed.
fn scan_mpd_events(
    mpd: &Mpd,
    timings: &[crate::timing::period::PeriodTiming],
    selections_seen: &mut BTreeSet<(Option<String>, Option<u64>, core::time::Duration)>,
    supplementary_seen: &mut BTreeSet<(Option<String>, Option<String>)>,
) -> MpdScan {
    let mut scan = MpdScan {
        unhandled: mpd.features.inband_event_stream,
        ..MpdScan::default()
    };
    for (index, period) in mpd.periods.iter().enumerate() {
        let period_key = alt::period_key(mpd, index);
        scan.alt_periods.extend(period_key.clone());
        let length = timings
            .get(index)
            .and_then(|t| Some(t.end?.saturating_sub(t.start?)));
        for stream in &period.event_streams {
            let mut known = false;
            for event in &stream.events {
                known |= scan_event(
                    index,
                    period,
                    period_key.as_ref(),
                    stream,
                    event,
                    length,
                    selections_seen,
                    &mut scan,
                );
            }
            scan.unhandled |= !known;
        }
        for pre in &period.preselections {
            if let Some(video) = crate::supplementary::SupplementaryVideo::of(pre) {
                let key = (period_key.clone(), pre.id.clone());
                scan.preselection_keys.insert(key.clone());
                if supplementary_seen.insert(key) {
                    scan.out.push(Output::SupplementaryVideo {
                        period: index,
                        video,
                    });
                }
            }
        }
    }
    scan
}

/// One `Event`: an alternative-MPD event, a non-linear selection, or neither.
/// `true` means this crate understood it.
fn scan_event(
    index: usize,
    period: &broadcast_dash::Period,
    period_key: Option<&alt::PeriodKey>,
    stream: &broadcast_dash::EventStream,
    event: &broadcast_dash::StreamEvent,
    length: Option<core::time::Duration>,
    selections_seen: &mut BTreeSet<(Option<String>, Option<u64>, core::time::Duration)>,
    scan: &mut MpdScan,
) -> bool {
    if let Some(alt) = crate::alt_mpd::AltEvent::from_mpd(stream, event, length) {
        if alt_event_uses_url(event) {
            scan.notices.push(Notice::AlternativeMpdUrlAttribute);
        }
        match alt {
            Ok(alt) => {
                scan.alt_events.insert(alt.id);
                scan.received.push((index, alt, event.status));
            }
            Err(_) => scan.notices.push(Notice::AlternativeMpdEventInvalid),
        }
        return true;
    }
    let Some(sel) = crate::nonlinear::NonLinearSelection::from_mpd(stream, event) else {
        return false;
    };
    match sel {
        Ok(sel) => {
            let key = (period_key.cloned(), sel.id, sel.start);
            scan.selection_keys.insert(key.clone());
            if selections_seen.insert(key) {
                scan.out.push(Output::NonLinearSelection {
                    period: index,
                    period_id: period.id.clone(),
                    selection: sel,
                });
            }
        }
        Err(_) => scan.notices.push(Notice::NonLinearSelectionInvalid),
    }
    true
}

/// An alternative-MPD event that points at its MPD by `@url` rather than by
/// the `@id` this client resolves.
fn alt_event_uses_url(event: &broadcast_dash::StreamEvent) -> bool {
    matches!(
        &event.payload,
        Some(broadcast_dash::EventPayload::InsertPresentation(a))
            if a.uri_attribute == broadcast_dash::UriAttribute::Url
    ) || matches!(
        &event.payload,
        Some(broadcast_dash::EventPayload::ReplacePresentation(r))
            if r.alternative.uri_attribute == broadcast_dash::UriAttribute::Url
    )
}

/// The `TrackDropped` outputs for everything selection left out, with the
/// damage reports the reasons that carry one produce.
fn dropped_track_notices(
    index: usize,
    selection: &crate::selection::Selection,
) -> (Vec<Output>, Vec<broadcast_core::damage::Damage>) {
    let mut notices = Vec::new();
    let mut encryption = false;
    for d in &selection.dropped {
        if d.reason == crate::selection::DropReason::UnsupportedEncryption {
            encryption = true;
        }
        notices.push(Output::TrackDropped {
            period: index,
            set: d.set,
            rep: d.rep,
            cause: DropCause::Selection(d.reason),
        });
    }
    let mut damage = Vec::new();
    if encryption {
        notices.push(Output::Notice(Notice::UnsupportedEncryption));
        damage.push(Notice::UnsupportedEncryption.damage());
    }
    if selection
        .dropped
        .iter()
        .any(|d| d.reason == crate::selection::DropReason::UnresolvedXlink)
    {
        notices.push(Output::Notice(Notice::XlinkSkipped));
        damage.push(Notice::XlinkSkipped.damage());
    }
    (notices, damage)
}

/// The identity a lane carries: its kind plus what its `AdaptationSet`
/// declares, or kind alone when the set no longer resolves.
fn track_identity(kind: SetClass, set: Option<&broadcast_dash::AdaptationSet>) -> TrackIdentity {
    let Some(set) = set else {
        return TrackIdentity {
            kind,
            set_id: None,
            group: None,
            lang: None,
            roles: Vec::new(),
        };
    };
    TrackIdentity {
        kind,
        set_id: set.id,
        group: set.group,
        lang: set.lang.clone(),
        roles: set
            .roles
            .iter()
            .map(|d| (d.scheme_id_uri.clone(), d.value.clone()))
            .collect(),
    }
}
