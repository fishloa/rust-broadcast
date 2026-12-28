//! The live half of [`DashClient`]: the clock ladder, `UTCTiming` sampling,
//! MPD refresh, the join near the live edge, availability gating and the
//! classification of early, expired and missing segments.
//!
//! **Spec:** ISO/IEC 23009-1:2026 5.3.9.5.3 (availability), 5.4 (MPD
//! updates and Reset), 5.8.5.7 (`UTCTiming`), Annex A.2, A.7, A.11;
//! DASH-IF IOP v4.3 4.3.3, 4.4.4, 4.7, 4.8; RFC 8470. Verbatim text:
//! `private/specs-verified/dash/23009-1-2026/` and
//! `private/specs-verified/dash/dashif-iop-4.3/`. Design:
//! `docs/dash-runtime/DESIGN.md` sections 3, 5.2-5.4 and 12.

use std::collections::{BTreeMap, BTreeSet};

use url::Url;

use super::*;

/// Divisor splitting a measured round trip into its outbound half.
const RTT_HALVING_DIVISOR: u32 = 2;

use crate::client::action::{MpdValidators, UtcId};
use crate::client::config::DashClockPolicy;
use crate::client::meta::UtcResponse;
use crate::client::utc_sampler::{Step, UtcSampler};
use crate::mpd::urls::REQUEST_MPD;
use crate::timing::clock::{AdoptReason, Anchor, ClockSource, OfferOutcome, OfferPolicy};
use crate::timing::live_edge::{join_index, oldest_in_window, presentation_delay};
use crate::timing::period::duration_micros;
use crate::timing::utc_timing::{Exchange, UtcSample, sample_from_date_header};
use core::time::Duration;

use crate::address::plan::SegmentRef;
use crate::address::timeline::Restart;
use broadcast_core::stage::Instant;
use broadcast_dash::descriptors::SCHEME_RESET;
use broadcast_net::url_ref;

/// Expiries in a row on one lane before the client rejoins the live edge.
const EXPIRED_REJOIN_RUN: u32 = 3;
/// A closed Period's lists are final this many segment durations (or one
/// `minimumUpdatePeriod`, if longer) after its end (23009-1 5.4.1).
const PERIOD_FINAL_SEGMENTS: i128 = 2;
/// Bound on the steps one lane evaluation may take.
const MAX_LANE_STEPS: usize = 8;

#[derive(Default)]
pub(super) struct Refresh {
    pub(super) next_at: Option<Instant>,
    pub(super) forced_at: Option<Instant>,
    pub(super) last_request: Option<Instant>,
    pub(super) publish_time: Option<jiff::Timestamp>,
    pub(super) body: Vec<u8>,
    pub(super) validators: MpdValidators,
    pub(super) redirect_url: Option<String>,
    pub(super) awaiting_retry: bool,
    /// Since when every MPD received has been older than the one held.
    stale_since: Option<Instant>,
}

#[derive(Default, Clone, Copy)]
pub(super) struct Early {
    attempts: u32,
    retry_at: Option<Instant>,
    since: Option<Instant>,
}

/// How far the requests went, in UTC, against which the clock is checked: a
/// segment is requested only once the clock says it exists, so a clock that
/// reads earlier than a request's availability time has gone back since.
#[derive(Default)]
pub(super) struct Reach {
    /// Latest availability start of a requested segment, microseconds.
    requested: Option<i128>,
    /// Latest availability start of a segment the origin served.
    delivered: Option<i128>,
    /// Duration of the longest segment requested.
    longest: Duration,
    /// End of the last segment output by each lane, presentation time in
    /// microseconds.
    ends: Vec<(SetClass, Option<u64>, i128)>,
    /// Since when the clock reads earlier than segments already served.
    disputed_since: Option<Instant>,
    /// Since when the rejoin waits for segments the clock does not dispute.
    finishing_since: Option<Instant>,
}

/// A `SegmentTimeline` that lists nothing the lanes can go on with.
#[derive(Clone, Copy)]
pub(super) struct Astray {
    since: Instant,
    /// Availability start of the last segment in the latest such list,
    /// microseconds.
    listed: i128,
}

/// When the last segment of a timeline is available by the availability start
/// in force, microseconds.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct Listed {
    from: i128,
    until: Option<i128>,
}

type LaneRestarts = Vec<(SetClass, Option<u64>, Restart)>;

/// Which lane of the Period a step back belongs to.
#[derive(Clone, Copy, PartialEq, Eq)]
struct StepLane {
    kind: SetClass,
    set_id: Option<u64>,
}

impl StepLane {
    fn of(lane: &Lane) -> Self {
        Self {
            kind: lane.kind,
            set_id: lane.set_id,
        }
    }
}

/// A step back within one list: its `S@t` goes back and the media before and
/// after it are listed, not followed yet.
struct Within {
    lane: StepLane,
    at: Restart,
    /// Media time of the last segment listed when it was first seen.
    tail: u64,
    /// Whether a later MPD had the same step and listed more after it.
    proven: bool,
}

/// A step back between two MPDs: the new list ends before the last accepted
/// one, not followed yet.
struct Between {
    lane: StepLane,
    /// The step as `Within` names it: at the media end of the accepted list.
    at: Restart,
    /// Media time of the last segment listed when it was first seen.
    tail: u64,
    /// The last segment of the newest MPD of the step: its availability start
    /// and end, which the lanes of the clock go by while the list waits.
    pending: (Option<i128>, Option<i128>),
    /// Whether a later MPD had the same step and listed more after it.
    proven: bool,
}

/// A step back in the list of a lane, not followed yet.
enum StepBack {
    Within(Within),
    Between(Between),
}

impl StepBack {
    fn lane(&self) -> StepLane {
        match self {
            Self::Within(w) => w.lane,
            Self::Between(b) => b.lane,
        }
    }

    fn is_of(&self, lane: &Lane) -> bool {
        self.lane() == StepLane::of(lane)
    }

    fn at(&self) -> Restart {
        match self {
            Self::Within(w) => w.at,
            Self::Between(b) => b.at,
        }
    }

    fn proven(&self) -> bool {
        match self {
            Self::Within(w) => w.proven,
            Self::Between(b) => b.proven,
        }
    }

    fn is_between(&self) -> bool {
        matches!(self, Self::Between(_))
    }
}

/// The Periods an MPD lists, by id and start, and the media end of the last
/// segment the newest of them lists.
#[derive(Clone, PartialEq, Eq)]
struct PeriodStep {
    periods: Vec<(Option<String>, Option<i64>)>,
    tail: Option<u64>,
}

/// What became of the Periods of the MPD taken last, against the runs held.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Remap {
    Ok,
    /// The Periods could not be told apart from the runs held.
    Failed,
    /// A Period of a run held is gone while a later one is listed: the list
    /// has moved past the Period played.
    Follow,
    /// The newest Period listed is before the Period of a run held, which is
    /// not finished: the list went back below the Period played.
    Gone,
}

/// How far a timeline runs behind the clock that `@availabilityStartTime`
/// puts it on.
#[derive(Clone, Copy)]
struct Lag {
    stated: jiff::Timestamp,
    by_us: i128,
}

pub(super) struct Live {
    pub(super) ready: bool,
    sampler: Option<UtcSampler>,
    next_resync: Option<Instant>,
    last_forced_resync: Option<Instant>,
    pub(super) refresh: Refresh,
    pub(super) early: BTreeMap<ResourceId, Early>,
    pub(super) missing_seen: BTreeSet<RepId>,
    announced_clock: Option<ClockSource>,
    wake_utc: Option<i128>,
    mpd_exchange: Exchange,
    fetch_utc_us: Option<i128>,
    pub(super) reach: Reach,
    pub(super) astray: Option<Astray>,
    /// Where the timeline of each lane went back, already followed.
    restarts: LaneRestarts,
    steps: Vec<StepBack>,
    lag: Option<Lag>,
    /// An MPD whose Periods went back below the one played, waiting for a
    /// second MPD that has the same Periods and lists more after them.
    period_step: Option<PeriodStep>,
}

impl Lag {
    fn start(self) -> Option<jiff::Timestamp> {
        timestamp_from_micros_i128(
            i128_from_i64(self.stated.as_microsecond()).saturating_add(self.by_us),
        )
    }
}

impl Live {
    pub(super) fn waits(&self, id: &ResourceId) -> bool {
        self.early.get(id).is_some_and(|e| e.retry_at.is_some())
    }

    pub(super) fn bookkeeping(&self) -> usize {
        self.early.len() + self.missing_seen.len()
    }

    fn new(now: Instant) -> Self {
        Self {
            ready: false,
            sampler: None,
            next_resync: None,
            last_forced_resync: None,
            refresh: Refresh::default(),
            early: BTreeMap::new(),
            missing_seen: BTreeSet::new(),
            announced_clock: None,
            wake_utc: None,
            mpd_exchange: Exchange::new(now, now),
            fetch_utc_us: None,
            reach: Reach::default(),
            astray: None,
            restarts: LaneRestarts::new(),
            steps: Vec::new(),
            lag: None,
            period_step: None,
        }
    }
}

const STATUS_NOT_FOUND: http::StatusCode = http::StatusCode::NOT_FOUND;
const STATUS_GONE: http::StatusCode = http::StatusCode::GONE;
const STATUS_TOO_EARLY: http::StatusCode = http::StatusCode::TOO_EARLY;

pub(super) fn status_of(failure: Failure) -> Option<http::StatusCode> {
    match failure {
        Failure::Status(s) => http::StatusCode::from_u16(s).ok(),
        _ => None,
    }
}

pub(super) fn failure_kind(failure: Failure) -> FailureKind {
    match failure {
        Failure::Status(s) if s == STATUS_NOT_FOUND.as_u16() || s == STATUS_GONE.as_u16() => {
            FailureKind::Missing
        }
        Failure::Status(s) if s == STATUS_TOO_EARLY.as_u16() => FailureKind::TooEarly,
        Failure::Status(_) => FailureKind::Server,
        Failure::TooLarge => FailureKind::Invalid,
        _ => FailureKind::Transport,
    }
}

fn i128_from_i64(v: i64) -> i128 {
    i128::from(v)
}

pub(super) fn timestamp_from_micros_i128(us: i128) -> Option<jiff::Timestamp> {
    let us = i64::try_from(us.clamp(i128::from(i64::MIN), i128::from(i64::MAX))).ok()?;
    jiff::Timestamp::from_microsecond(us).ok()
}

fn micros(d: core::time::Duration) -> u64 {
    u64::try_from(d.as_micros()).unwrap_or(u64::MAX)
}

fn span_micros(d: core::time::Duration) -> i128 {
    i128::from(micros(d))
}

fn resync_deadline(resync: Option<core::time::Duration>, now: Instant) -> Option<Instant> {
    now.checked_add(resync.unwrap_or(core::time::Duration::MAX))
}

impl DashClient {
    // Public surface ---------------------------------------------------------

    /// At the monotonic instant `now` the host's UTC clock read `unix`
    /// (POSIX, no leap seconds). Both reads must be taken back to back. Callable at any time and repeatedly
    /// (at open, every ten minutes, on a system clock-change notification):
    /// a dynamic presentation uses it when no `UTCTiming` answer is available
    /// (or first, with [`DashClockPolicy::PreferHost`]); a static one ignores
    /// it.
    pub fn set_wall_clock(&mut self, unix: jiff::Timestamp, now: Instant) {
        if self.stopped() {
            return;
        }
        let sample = UtcSample {
            mono: now,
            utc: unix,
            uncertainty: self.dash.host_clock_uncertainty,
        };
        let allow_downgrade = self.dash.clock_policy == DashClockPolicy::PreferHost;
        let outcome = self.clock.offer(
            sample,
            ClockSource::Host,
            now,
            OfferPolicy::new_or_never(self.dash.utc_resync, allow_downgrade),
        );
        let stepped = matches!(outcome, OfferOutcome::Adopted(AdoptReason::Step));
        let Some(live) = self.live.as_mut() else {
            return;
        };
        if allow_downgrade && !live.ready {
            let gating = live.sampler.as_ref().is_some_and(|s| s.gating);
            if gating {
                live.sampler = None;
                self.finish_ladder(now);
            }
        }
        if stepped {
            self.force_refresh(now);
        }
        self.announce_clock();
    }

    /// The current clock anchor of a dynamic presentation.
    #[must_use]
    pub fn clock_anchor(&self) -> Option<Anchor> {
        self.clock.anchor().copied()
    }

    /// UTC at the monotonic instant `now`, once an anchor exists.
    #[must_use]
    pub fn utc_at(&self, now: Instant) -> Option<jiff::Timestamp> {
        self.clock.utc_at(now)
    }

    /// The earliest monotonic instant at which [`DashClient::poll`] may have
    /// something to do although no response arrived: a refresh due, a
    /// segment becoming available, an early retry, a `UTCTiming` timeout or
    /// resync. `None` when only a response (or a delivery) can move the client.
    #[must_use]
    pub fn next_deadline(&self) -> Option<Instant> {
        let live = self.live.as_ref()?;
        if self.stopped() || self.output_backlogged() {
            return None;
        }
        let mut best: Option<Instant> = None;
        let mut take = |t: Instant| best = Some(best.map_or(t, |b| b.min(t)));
        if let Some(t) = self.refresh_due_at() {
            take(t);
        }
        if let Some(s) = live.sampler.as_ref() {
            if let Some(d) = s.deadline() {
                take(d);
            }
            if let Some(w) = s.wait_deadline.filter(|_| s.gating) {
                take(w);
            }
        } else if live.ready
            && let Some(t) = live.next_resync
        {
            take(t);
        }
        for e in live.early.values() {
            if let Some(t) = e.retry_at {
                take(t);
            }
        }
        if let Some(since) = live.reach.disputed_since
            && self.alt.playing.is_none()
            && live.reach.finishing_since.is_none()
            && let Some(t) = self.dispute_ends(since)
        {
            take(t);
        }
        if let Some(since) = live.reach.finishing_since
            && self.alt.playing.is_none()
            && let Some(t) = since.checked_add(self.dash.max_doubt)
        {
            take(t);
        }
        if let Some(w) = live.wake_utc
            && let Some(ts) = timestamp_from_micros_i128(w)
            && let Some(m) = self.clock.mono_for_utc(ts)
        {
            take(m);
        }
        best
    }

    /// Report a `UTCTiming` answer.
    ///
    /// # Errors
    /// [`Error::UnrequestedUtc`] when `id` is not the request awaited;
    /// [`Error::Stopped`].
    pub fn on_utc_response(
        &mut self,
        id: UtcId,
        response: &UtcResponse<'_>,
        now: Instant,
    ) -> Result<()> {
        if let Some(child) = self.alt_child(id.get()) {
            return child.on_utc_response(id, response, now);
        }
        self.ensure_live()?;
        let dash = self.dash;
        let sample = {
            let sampler = self
                .live
                .as_mut()
                .and_then(|l| l.sampler.as_mut())
                .filter(|s| s.awaits(id))
                .ok_or(Error::UnrequestedUtc { id })?;
            sampler.on_response(id, response, &dash)
        };
        if let Some(sample) = sample {
            self.utc_sample(now, sample);
        }
        Ok(())
    }

    /// Report a failed `UTCTiming` request (the client abandons it by itself
    /// after `DashConfig::utc_timeout`; a late answer then returns
    /// [`Error::UnrequestedUtc`], which the caller ignores).
    ///
    /// # Errors
    /// [`Error::UnrequestedUtc`] when `id` is not the request awaited;
    /// [`Error::Stopped`].
    pub fn on_utc_failure(&mut self, id: UtcId, failure: Failure, _now: Instant) -> Result<()> {
        if let Some(child) = self.alt_child(id.get()) {
            return child.on_utc_failure(id, failure, _now);
        }
        self.ensure_live()?;
        let sampler = self
            .live
            .as_mut()
            .and_then(|l| l.sampler.as_mut())
            .filter(|s| s.awaits(id))
            .ok_or(Error::UnrequestedUtc { id })?;
        sampler.on_failure(id, failure);
        Ok(())
    }

    /// The MPD request was answered `304`: the held MPD is current. The
    /// exchange moves `FetchTime` forward (23009-1 A.2).
    ///
    /// # Errors
    /// [`Error::MpdNotAwaited`]; [`Error::Stopped`].
    pub fn on_mpd_unchanged(&mut self, meta: &ResponseMeta<'_>, now: Instant) -> Result<()> {
        self.ensure_live()?;
        if !self.mpd_inflight || self.live.is_none() {
            return Err(Error::MpdNotAwaited);
        }
        self.mpd_inflight = false;
        self.note_exchange(now, meta);
        self.schedule_refresh(now);
        Ok(())
    }

    // Predicates --------------------------------------------------------------

    pub(super) fn is_live_mpd(&self) -> bool {
        self.mpd
            .as_ref()
            .is_some_and(|m| m.kind == PresentationType::Dynamic)
    }

    pub(super) fn live_blocked(&self) -> bool {
        self.is_live_mpd() && self.live.as_ref().is_none_or(|l| !l.ready)
    }

    pub(super) fn live_open(&self) -> bool {
        self.mpd.as_ref().is_some_and(|m| {
            m.kind == PresentationType::Dynamic
                && m.minimum_update_period.is_some()
                && m.media_presentation_duration.is_none()
        })
    }

    /// Whether more segments may still be added to Period `pi` by a refresh:
    /// its end is unknown, or it is closed but its lists do not yet reach the
    /// end and the grace after which 5.4.1 makes them final has not passed.
    pub(super) fn period_open(&self, pi: usize, now: Instant) -> bool {
        if !self.live_open() {
            return false;
        }
        let Some(mpd) = self.mpd.as_ref() else {
            return false;
        };
        let run = &self.periods[pi];
        let Some(end_us) = period_timings(mpd)
            .get(run.index)
            .and_then(|t| t.end.map(duration_micros))
        else {
            return true;
        };
        let len = end_us.saturating_sub(run.start_us);
        let reaches = run.lanes.iter().filter_map(Lane::current).all(|r| {
            r.plan.as_ref().is_some_and(|p| {
                p.len()
                    .and_then(|n| n.checked_sub(1))
                    .map_or(Ok(None), |last| p.get(last))
                    .ok()
                    .flatten()
                    .is_some_and(|s| {
                        s.start
                            .as_micros()
                            .saturating_add(duration_micros(s.duration))
                            .saturating_add(duration_micros(self.dash.missing_tail_max))
                            >= len
                    })
            })
        });
        if reaches {
            return false;
        }
        let Some(utc) = self.utc_now(now) else {
            return false;
        };
        let ast = mpd
            .availability_start_time
            .map_or(0, |t| i128_from_i64(t.as_microsecond()));
        let mup = mpd.minimum_update_period.map_or(0, duration_micros);
        let seg = mpd.max_segment_duration.map_or(0, duration_micros);
        let grace = mup.max(seg.saturating_mul(PERIOD_FINAL_SEGMENTS));
        utc < ast.saturating_add(end_us).saturating_add(grace)
    }

    pub(super) fn can_activate(&self, next: usize) -> bool {
        let Some(mpd) = self.mpd.as_ref() else {
            return false;
        };
        if next >= mpd.periods.len() || self.awaiting_import(next) {
            return false;
        }
        mpd.kind == PresentationType::Static
            || period_timings(mpd)
                .get(next)
                .is_some_and(|t| t.start.is_some())
    }

    pub(super) fn utc_now(&self, now: Instant) -> Option<i128> {
        self.clock
            .utc_at(now)
            .map(|t| i128_from_i64(t.as_microsecond()))
    }

    pub(super) fn plan_options(&self) -> PlanOptions<'static> {
        let mut o = PlanOptions::new(self.dash.address)
            .with_availability_time_offset(self.dash.use_availability_time_offset);
        if let Some(h) = self.horizon() {
            o = o.with_horizon(h);
        }
        o
    }

    fn horizon(&self) -> Option<jiff::Timestamp> {
        let mpd = self.mpd.as_ref()?;
        let mup = duration_micros(mpd.minimum_update_period?);
        let fetch = self.live.as_ref()?.fetch_utc_us?;
        timestamp_from_micros_i128(fetch.saturating_add(mup))
    }

    // Wake bookkeeping --------------------------------------------------------

    pub(super) fn reset_wake(&mut self) {
        if let Some(l) = self.live.as_mut() {
            l.wake_utc = None;
        }
    }

    pub(super) fn note_wake(&mut self, at_utc_us: i128) {
        if let Some(l) = self.live.as_mut() {
            l.wake_utc = Some(l.wake_utc.map_or(at_utc_us, |w| w.min(at_utc_us)));
        }
    }

    pub(super) fn note_exhausted(&mut self, now: Instant) {
        if !self.live_open() {
            return;
        }
        let mut failed: Vec<(usize, DropCause)> = Vec::new();
        let tail = self
            .periods
            .get(self.issue)
            .map(|p| {
                p.lanes
                    .iter()
                    .enumerate()
                    .filter_map(|(li, l)| {
                        let r = l.current()?;
                        let plan = r.plan.as_ref()?;
                        let last = plan.len()?.checked_sub(1)?;
                        match plan.get(last) {
                            Ok(s) => s.map(|s| s.duration),
                            Err(e) => {
                                failed.push((li, DropCause::Addressing(address_name(&e))));
                                None
                            }
                        }
                    })
                    .max()
                    .unwrap_or(Duration::ZERO)
            })
            .unwrap_or(Duration::ZERO);
        for (li, cause) in failed {
            self.drop_rep(self.issue, li, cause);
        }
        self.force_refresh_after(now, tail);
    }

    // Timers ------------------------------------------------------------------

    fn refresh_due_at(&self) -> Option<Instant> {
        let live = self.live.as_ref()?;
        if !self.live_open() || self.mpd_inflight || self.want_mpd || live.refresh.awaiting_retry {
            return None;
        }
        match (live.refresh.next_at, live.refresh.forced_at) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        }
    }

    pub(super) fn tick(&mut self, now: Instant) {
        if self.live.is_none() {
            return;
        }
        let gate_expired = self
            .live
            .as_ref()
            .and_then(|l| l.sampler.as_ref())
            .is_some_and(|s| s.gating && s.wait_deadline.is_some_and(|d| now >= d));
        if gate_expired {
            if let Some(l) = self.live.as_mut() {
                l.sampler = None;
                l.next_resync = resync_deadline(self.dash.utc_resync, now);
            }
            self.finish_ladder(now);
            if self.stopped() {
                return;
            }
        }
        let resync_due = self.live.as_ref().is_some_and(|l| {
            l.ready && l.sampler.is_none() && l.next_resync.is_some_and(|t| now >= t)
        });
        if resync_due {
            if let Some(l) = self.live.as_mut() {
                l.next_resync = None;
            }
            self.start_sampler(now, false);
        }
        let mut due: Vec<ResourceId> = Vec::new();
        if let Some(l) = self.live.as_mut() {
            for (id, e) in &mut l.early {
                if e.retry_at.is_some_and(|t| now >= t) {
                    e.retry_at = None;
                    due.push(*id);
                }
            }
        }
        for id in due.into_iter().rev() {
            if self.reqs.contains_key(&id) && !self.inflight.contains(&id) {
                if self.address_again(id) {
                    self.queue.push_front(id);
                } else {
                    self.give_up_live_segment(id, None);
                }
            }
        }
        if self.refresh_due_at().is_some_and(|t| now >= t) {
            self.want_mpd = true;
        }
    }

    pub(super) fn mpd_action(&mut self, now: Instant) -> Option<Action> {
        if !self.want_mpd || self.mpd_inflight {
            return None;
        }
        self.want_mpd = false;
        self.mpd_inflight = true;
        let mut url = self.mpd_url.clone();
        let mut validators = MpdValidators::default();
        if let Some(live) = self.live.as_mut() {
            live.refresh.last_request = Some(now);
            live.refresh.next_at = None;
            live.refresh.forced_at = None;
            validators = live.refresh.validators.clone();
        }
        if let Some(u) = self.update_url() {
            url = u;
        }
        let (mut sent, mut headers, applied) = self.with_params(&url, REQUEST_MPD, |mpd, query| {
            crate::mpd::urls::mpd_request_params(mpd, query)
        });
        let cmcd = crate::client::cmcd::CmcdRequest {
            kind: REQUEST_MPD,
            ..Default::default()
        };
        let applied = match (applied, self.cmcd_decorate(&cmcd, &mut sent, &mut headers)) {
            (Some(a), Some(c)) => Some(format!("{a}&{c}")),
            (a, c) => a.or(c),
        };
        self.mpd_sent = Some((url, sent.clone(), applied));
        Some(Action::FetchMpd {
            url: sent,
            validators,
            headers,
        })
    }

    fn update_url(&self) -> Option<Url> {
        let mpd = self.mpd.as_ref()?;
        if let Some(loc) = mpd.locations.first().map(|l| l.url.as_str()) {
            let base = self.doc_url.as_ref();
            let resolved = match base {
                Some(b) => broadcast_net::url_ref::resolve(b, loc).ok(),
                None => Url::parse(loc).ok(),
            };
            if let Some(parsed) = resolved
                && matches!(parsed.scheme(), "http" | "https")
                && !self.downgrades(&parsed)
            {
                let pin = !self.dash.cross_origin_urls;
                let origin_ok = !pin
                    || self
                        .doc_url
                        .as_ref()
                        .is_none_or(|d| url_ref::same_origin(d, &parsed));
                if origin_ok {
                    return Some(parsed);
                }
            }
        }
        self.live
            .as_ref()?
            .refresh
            .redirect_url
            .as_deref()
            .and_then(|r| Url::parse(r).ok())
    }

    pub(super) fn utc_action(&mut self, now: Instant) -> Option<Action> {
        let dash = self.dash;
        let step = {
            let live = self.live.as_mut()?;
            let sampler = live.sampler.as_mut()?;
            sampler.poll(now, &mut self.next_utc_id, &dash)
        };
        match step {
            Step::Fetch(a) => Some(a),
            Step::Sample(sample) => {
                self.utc_sample(now, sample);
                None
            }
            Step::Exhausted => {
                self.sampler_exhausted(now);
                None
            }
            Step::Idle => None,
        }
    }

    // Clock ladder --------------------------------------------------------------

    pub(super) fn start_live(&mut self, now: Instant, bytes: &[u8], meta: &ResponseMeta<'_>) {
        self.live = Some(Live::new(now));
        if let Some(f) = meta.final_url
            && let Some(u) = self.accept_final_url(f)
        {
            if let Some(l) = self.live.as_mut() {
                l.refresh.redirect_url = Some(u.to_string());
            }
            self.adopt_final_url(u);
        }
        self.note_exchange(now, meta);
        if let Some(l) = self.live.as_mut() {
            l.refresh.body = bytes.to_vec();
            l.refresh.publish_time = self.mpd.as_ref().and_then(|m| m.publish_time);
            l.refresh.last_request = Some(meta.sent.min(meta.received));
        }
        self.speculative_activate(now);
        let want_sampler = self.begin_sampler(now, meta);
        if !want_sampler {
            self.finish_ladder(now);
        }
        self.schedule_refresh(now);
    }

    fn note_exchange(&mut self, now: Instant, meta: &ResponseMeta<'_>) {
        let adopted = meta.final_url.and_then(|f| self.accept_final_url(f));
        if let Some(u) = adopted {
            if let Some(l) = self.live.as_mut() {
                l.refresh.redirect_url = Some(u.to_string());
            }
            self.adopt_final_url(u);
        }
        let Some(live) = self.live.as_mut() else {
            return;
        };
        live.mpd_exchange = Exchange::new(meta.sent.min(meta.received), meta.received);
        if let Some(etag) = meta.etag.clone() {
            live.refresh.validators.etag = Some(etag);
        }
        if let Some(modified) = meta.last_modified.clone() {
            live.refresh.validators.last_modified = Some(modified);
        }
        if let Some(date) = meta.date {
            let exch = live.mpd_exchange;
            if let Ok(sample) = sample_from_date_header(date, exch, self.dash.utc_max_rtt) {
                self.clock.offer(
                    sample,
                    ClockSource::MpdDate,
                    now,
                    OfferPolicy::new_or_never(self.dash.utc_resync, false),
                );
            }
        }
        let mid = self.live.as_ref().map_or(now, |l| {
            let half = l
                .mpd_exchange
                .received
                .saturating_duration_since(l.mpd_exchange.sent)
                / RTT_HALVING_DIVISOR;
            l.mpd_exchange
                .sent
                .checked_add(half)
                .unwrap_or(l.mpd_exchange.sent)
        });
        let fetch_utc = self
            .clock
            .utc_at(mid)
            .map(|t| i128_from_i64(t.as_microsecond()))
            .or_else(|| {
                self.mpd
                    .as_ref()
                    .and_then(|m| m.publish_time)
                    .map(|t| i128_from_i64(t.as_microsecond()))
            });
        if let Some(l) = self.live.as_mut() {
            l.fetch_utc_us = fetch_utc;
        }
    }

    fn begin_sampler(&mut self, now: Instant, meta: &ResponseMeta<'_>) -> bool {
        let _ = meta;
        let host_first = self.dash.clock_policy == DashClockPolicy::PreferHost
            && self
                .clock
                .anchor()
                .is_some_and(|a| a.source == ClockSource::Host);
        if host_first {
            return false;
        }
        self.start_sampler(now, true)
    }

    fn start_sampler(&mut self, now: Instant, gating: bool) -> bool {
        let host_holds = self.dash.clock_policy == DashClockPolicy::PreferHost
            && self
                .clock
                .anchor()
                .is_some_and(|a| a.source == ClockSource::Host);
        if !gating && (host_holds || !self.is_live_mpd()) {
            return false;
        }
        let Some(mpd) = self.mpd.as_ref() else {
            return false;
        };
        let elements = mpd.utc_timings.clone();
        let unsupported = elements.iter().any(|e| {
            matches!(
                e.scheme,
                broadcast_dash::utc_timing::UtcScheme::Ntp
                    | broadcast_dash::utc_timing::UtcScheme::Sntp
                    | broadcast_dash::utc_timing::UtcScheme::Unknown
            )
        });
        let doc = self.doc_url.clone();
        let pin = !self.dash.cross_origin_urls;
        let mut cross = false;
        let allow_downgrade = self.dash.allow_scheme_downgrade;
        let mut downgraded = false;
        let exchange = self
            .live
            .as_ref()
            .map_or(Exchange::new(now, now), |l| l.mpd_exchange);
        let mut accept = |value: &str| -> Option<Url> {
            let url = match &doc {
                Some(d) => broadcast_net::url_ref::resolve(d, value).ok()?,
                None => Url::parse(value).ok()?,
            };
            if !allow_downgrade
                && url.scheme() == "http"
                && doc.as_ref().is_some_and(|d| d.scheme() == "https")
            {
                downgraded = true;
                return None;
            }
            if pin
                && let Some(d) = &doc
                && !url_ref::same_origin(d, &url)
            {
                cross = true;
                return None;
            }
            matches!(url.scheme(), "http" | "https").then_some(url)
        };
        let mut sampler = UtcSampler::new(&elements, &mut accept, exchange);
        if unsupported || downgraded {
            self.notice_once(Notice::UtcSchemeUnsupported);
        }
        if cross {
            self.notice_once(Notice::UtcCrossOrigin);
        }
        if sampler.is_empty() {
            return false;
        }
        sampler.gating = gating;
        if gating {
            sampler.wait_deadline = now.checked_add(self.dash.utc_wait);
        }
        if let Some(l) = self.live.as_mut() {
            l.sampler = Some(sampler);
        }
        true
    }

    fn utc_sample(&mut self, now: Instant, sample: UtcSample) {
        let outcome = self.clock.offer(
            sample,
            ClockSource::UtcTiming,
            now,
            OfferPolicy::new_or_never(self.dash.utc_resync, false),
        );
        let stepped = matches!(outcome, OfferOutcome::Adopted(AdoptReason::Step));
        let ready = {
            let Some(live) = self.live.as_mut() else {
                return;
            };
            live.sampler = None;
            live.next_resync = resync_deadline(self.dash.utc_resync, now);
            live.ready
        };
        if stepped {
            self.force_refresh(now);
        }
        if ready {
            self.announce_clock();
        } else {
            self.finish_ladder(now);
        }
    }

    fn sampler_exhausted(&mut self, now: Instant) {
        let ready = {
            let Some(live) = self.live.as_mut() else {
                return;
            };
            live.sampler = None;
            live.next_resync = resync_deadline(self.dash.utc_resync, now);
            live.ready
        };
        if !ready {
            self.finish_ladder(now);
        }
    }

    fn finish_ladder(&mut self, now: Instant) {
        if self.clock.anchor().is_none() {
            self.go_fatal(FatalKind::ClockUnavailable);
            return;
        }
        if let Some(live) = self.live.as_mut() {
            if live.ready {
                return;
            }
            live.ready = true;
        }
        self.announce_clock();
        self.on_clock_ready(now);
    }

    fn announce_clock(&mut self) {
        if self.stopped() {
            return;
        }
        let Some(anchor) = self.clock.anchor().copied() else {
            return;
        };
        let Some(live) = self.live.as_mut() else {
            return;
        };
        if !live.ready || live.announced_clock == Some(anchor.source) {
            return;
        }
        live.announced_clock = Some(anchor.source);
        self.outputs.push_back(Output::ClockSynced {
            source: anchor.source,
            uncertainty: anchor.uncertainty,
        });
    }

    fn request_resync(&mut self, now: Instant) {
        let Some(live) = self.live.as_mut() else {
            return;
        };
        if !live.ready || live.sampler.is_some() {
            return;
        }
        let spaced = live.last_forced_resync.is_none_or(|t| {
            t.checked_add(self.dash.forced_resync_min_gap)
                .is_none_or(|gap| now >= gap)
        });
        if spaced {
            live.last_forced_resync = Some(now);
            live.next_resync = Some(now);
        }
    }

    // Join ----------------------------------------------------------------------

    fn delay(&self, plan_hint: Duration) -> Duration {
        let Some(mpd) = self.mpd.as_ref() else {
            return Duration::ZERO;
        };
        let max_seg = mpd.max_segment_duration.unwrap_or(plan_hint);
        presentation_delay(
            mpd.suggested_presentation_delay,
            max_seg,
            mpd.time_shift_buffer_depth,
            self.dash.live_delay,
        )
    }

    /// The longest wait for the next segment that is not a clock gone back:
    /// the presentation delay, the media a player holds when it joins, within
    /// [`DashConfig::max_doubt`] and at least one segment.
    fn longest_wait(&self) -> Duration {
        let longest = self
            .live
            .as_ref()
            .map_or(Duration::ZERO, |l| l.reach.longest);
        self.delay(longest).min(self.dash.max_doubt).max(longest)
    }

    /// Whether lane `li` of a live presentation is ahead of another one, whose
    /// oldest segment has not come, by more than [`DashConfig::max_doubt`],
    /// and behind the live edge, so that it would run on.
    pub(super) fn runs_ahead(&self, pi: usize, li: usize, now: Instant) -> bool {
        let lanes = &self.periods[pi].lanes;
        let next = lanes[li].current().filter(|r| r.joined).and_then(|r| {
            let next = r.plan.as_ref()?.get(r.next_issue).ok()?;
            next.map(|s| (Place::of(&s).presented_us(), available_from(&s)))
        });
        let (Some((next, Some(from))), Some(utc)) = (next, self.utc_now(now)) else {
            return false;
        };
        let most = span_micros(self.dash.max_doubt);
        utc.saturating_sub(from) > most
            && lanes
                .iter()
                .enumerate()
                .filter(|(i, _)| *i != li)
                .filter_map(|(_, l)| l.queue.iter().find_map(|s| s.id))
                .filter_map(|id| self.reqs.get(&id)?.segment)
                .any(|(place, _)| next.saturating_sub(place.presented_us()) > most)
    }

    /// When a clock reading contradicted by the segments served since `since`
    /// is followed after all: once the segment after them has left the
    /// time-shift buffer, so waiting for the clock to be corrected can no
    /// longer play on without a gap, and after [`DashConfig::max_doubt`] at the
    /// latest.
    fn dispute_ends(&self, since: Instant) -> Option<Instant> {
        let window = self.mpd.as_ref()?.time_shift_buffer_depth;
        let most = self.dash.max_doubt;
        since.checked_add(window.map_or(most, |w| w.max(self.longest_wait()).min(most)))
    }

    pub(super) fn note_requested(&mut self, from: Option<jiff::Timestamp>, duration: Duration) {
        let Some(live) = self.live.as_mut() else {
            return;
        };
        let from = from.map(|f| i128_from_i64(f.as_microsecond()));
        live.reach.requested = live.reach.requested.max(from);
        live.reach.longest = live.reach.longest.max(duration);
    }

    pub(super) fn note_delivered(&mut self, pi: usize, li: usize, info: &ReqInfo) {
        let lane = &self.periods[pi].lanes[li];
        let (Some(live), Some(end)) = (self.live.as_mut(), info.end_us) else {
            return;
        };
        let from = info.avail_from.map(|f| i128_from_i64(f.as_microsecond()));
        live.reach.delivered = live.reach.delivered.max(from);
        let ends = &mut live.reach.ends;
        match ends
            .iter_mut()
            .find(|(k, id, _)| *k == lane.kind && *id == lane.set_id)
        {
            Some(held) => held.2 = end,
            None => ends.push((lane.kind, lane.set_id, end)),
        }
    }

    /// Start measuring the clock's reach afresh, remembering where each lane
    /// last delivered: a rejoin does not go back before that.
    pub(super) fn reach_afresh(&mut self) {
        if let Some(live) = self.live.as_mut() {
            let ends = std::mem::take(&mut live.reach.ends);
            live.reach = Reach::default();
            live.reach.ends = ends;
        }
    }

    pub(super) fn forget_other_lanes(&mut self, pi: usize) {
        let lanes = &self.periods[pi].lanes;
        if let Some(live) = self.live.as_mut() {
            live.reach
                .ends
                .retain(|(k, id, _)| lanes.iter().any(|l| l.kind == *k && l.set_id == *id));
        }
    }

    /// Join the live edge again when the clock reads so much earlier than it
    /// did at the last request that waiting for the next segment would
    /// outlast [`Self::longest_wait`].
    ///
    /// Segments requested that exist by the new reading too are finished first.
    /// When the origin served the later ones, it is the new reading that is
    /// in doubt: the clock is looked at again, and the client rejoins only
    /// once [`Self::dispute_ends`].
    pub(super) fn follow_clock(&mut self, now: Instant) {
        if !self.is_live_mpd() {
            return;
        }
        let Some(utc) = self.utc_now(now) else {
            return;
        };
        let bound = self.longest_wait();
        let Some(live) = self.live.as_mut().filter(|l| l.ready) else {
            return;
        };
        let limit = utc.saturating_add(span_micros(bound));
        if live.reach.requested.is_none_or(|r| r <= limit) {
            live.reach.disputed_since = None;
            live.reach.finishing_since = None;
            return;
        }
        if live.reach.delivered.is_some_and(|d| d > limit) {
            let first = live.reach.disputed_since.is_none();
            let since = *live.reach.disputed_since.get_or_insert(now);
            if first {
                self.request_resync(now);
            }
            if self.dispute_ends(since).is_none_or(|due| now < due) {
                return;
            }
        }
        let finishing = self.reqs.values().any(|r| {
            r.kind == ReqKind::Segment
                && r.avail_from
                    .is_none_or(|f| i128_from_i64(f.as_microsecond()) <= limit)
        });
        let most = self.dash.max_doubt;
        let finishing = finishing
            && self.live.as_mut().is_some_and(|live| {
                let since = *live.reach.finishing_since.get_or_insert(now);
                since.checked_add(most).is_none_or(|due| now < due)
            });
        if !finishing {
            self.rejoin_presentation(utc);
        }
    }

    /// Start again at the live edge of the clock's reading `utc`, or where
    /// the output stopped when that lies after the join point and is reached
    /// within the wait `bound`.
    fn rejoin_presentation(&mut self, utc: i128) {
        let mut ends = self
            .live
            .as_ref()
            .map(|l| l.reach.ends.clone())
            .unwrap_or_default();
        let Some(ast) = self.mpd.as_ref().and_then(|m| m.availability_start_time) else {
            return;
        };
        let edge = utc.saturating_sub(i128_from_i64(ast.as_microsecond()));
        let join = edge.saturating_sub(duration_micros(self.delay(Duration::ZERO)));
        ends.retain(|(_, _, end)| *end > join);
        let at = ends.iter().map(|(_, _, end)| *end).min().unwrap_or(join);
        if let Some(index) = self.period_holding(at) {
            self.start_again(index, &ends);
        }
    }

    /// Drop every request and start Period `index` again with the
    /// Representations playing, each lane after its counterpart in `ends`,
    /// else at the live edge.
    fn start_again(&mut self, index: usize, ends: &[(SetClass, Option<u64>, i128)]) {
        let kept = self.periods.get(self.issue).map(|run| Kept {
            index: run.index,
            video: run
                .selection
                .chosen_variant
                .and_then(|i| run.selection.variants.get(i).copied()),
            audio: run.selection.chosen_audio,
        });
        self.clear_requests();
        self.issued_us = 0;
        self.activate_keeping(index, kept);
        if let Some(run) = self.periods.last_mut() {
            let start_us = run.start_us;
            for lane in &mut run.lanes {
                lane.resume_us = counterpart_end(ends, lane.kind, lane.set_id)
                    .map(|end| end.saturating_sub(start_us).max(0));
            }
        }
    }

    /// Start again on a `SegmentTimeline` that went back: one whose segments
    /// all lie before the last one requested, or have left the time-shift
    /// buffer by the clock.
    ///
    /// A list that itself goes back, with the media before and after, proves
    /// it ([`Self::admits`]) and is followed at once. Any other may be an older copy of the MPD,
    /// which comes to the next segment by itself: it is followed only after
    /// [`DashConfig::max_doubt`]. An MPD that goes on with the segments requested,
    /// or ends with them, ends the wait, and a list that did not grow is not
    /// followed.
    fn follow_timeline(&mut self, now: Instant, doubted_since: Instant) {
        let pi = self.issue;
        if self.alt.playing.is_some() || pi >= self.periods.len() || !self.period_open(pi, now) {
            return;
        }
        let Some(utc) = self.utc_now(now) else {
            return;
        };
        let latest = utc.saturating_add(span_micros(self.longest_wait()));
        let Some(live) = self.live.as_mut().filter(|l| l.ready) else {
            return;
        };
        let lanes = &self.periods[pi].lanes;
        let restarts = restarts_in(lanes, &live.restarts);
        let mut listed: Option<Listed> = None;
        let mut proven = false;
        let mut sequences_restarted = false;
        let mut at_the_end = false;
        for lane in lanes {
            if let Some((Some(from), until)) = live.steps.iter().find_map(|s| match s {
                StepBack::Between(b) if b.lane == StepLane::of(lane) && !b.proven => {
                    Some(b.pending)
                }
                _ => None,
            }) {
                listed = listed.max(Some(Listed { from, until }));
                continue;
            }
            let Some((rep, plan)) = lane.current().and_then(|r| Some((r, r.plan.as_ref()?))) else {
                continue;
            };
            let at = |index| plan.get(index).ok().flatten();
            let Some(tail) = plan.len().and_then(|n| at(n.checked_sub(1)?)) else {
                continue;
            };
            let until = tail
                .available_until
                .map(|u| i128_from_i64(u.as_microsecond()));
            let gone = until.is_some_and(|u| u < utc);
            let pending = live.steps.iter().any(|s| s.is_between() && s.is_of(lane));
            if rep
                .last
                .is_some_and(|last| last.same_in(plan) == Some(tail.index))
                && !pending
            {
                at_the_end |= !gone;
                continue;
            }
            let Some(from) = available_from(&tail) else {
                continue;
            };
            let next = at(rep.last.map_or(0, |last| last.next_in(plan)));
            if let Some(next) = next.as_ref().filter(|_| !gone) {
                if available_from(next).is_none_or(|f| f <= latest) {
                    live.astray = None;
                    live.restarts = restarts;
                    let passed = std::mem::take(&mut live.steps);
                    let (passed, seen): (Vec<StepBack>, Vec<StepBack>) =
                        passed.into_iter().partition(StepBack::proven);
                    live.steps = seen
                        .into_iter()
                        .filter(|s| matches!(s, StepBack::Within(_)))
                        .collect();
                    self.mark_steps(pi, &passed);
                    return;
                }
                if live.lag.is_none() {
                    continue;
                }
            }
            proven |= live.steps.iter().any(|s| s.proven() && s.is_of(lane));
            let before = tail.index.checked_sub(1).and_then(at);
            let has_sequences = tail.sub_number > 0 || before.is_some_and(|s| s.sub_number > 0);
            sequences_restarted |= has_sequences
                && live
                    .steps
                    .iter()
                    .any(|s| s.proven() && !s.is_between() && s.is_of(lane));
            listed = listed.max(Some(Listed { from, until }));
        }
        let Some(listed) = listed else {
            if at_the_end {
                live.astray = None;
            }
            return;
        };
        let astray = live.astray.get_or_insert(Astray {
            since: doubted_since,
            listed: listed.from,
        });
        let grew = listed.from > std::mem::replace(&mut astray.listed, listed.from);
        let waited = astray
            .since
            .checked_add(self.dash.max_doubt)
            .is_some_and(|due| now >= due);
        if proven || (waited && grew) {
            let between: Vec<StepLane> = self.live.as_ref().map_or(Vec::new(), |live| {
                live.steps
                    .iter()
                    .filter(|s| s.is_between())
                    .map(StepBack::lane)
                    .collect()
            });
            if let Some(live) = self.live.as_mut() {
                live.restarts = restarts;
                for s in std::mem::take(&mut live.steps) {
                    let lane = s.lane();
                    live.restarts
                        .retain(|(kind, id, _)| (*kind, *id) != (lane.kind, lane.set_id));
                    live.restarts.push((lane.kind, lane.set_id, s.at()));
                }
            }
            self.start_on_timeline(utc, listed, sequences_restarted);
            if let Some(run) = self.periods.last_mut() {
                for lane in &mut run.lanes {
                    if between.contains(&StepLane::of(lane)) {
                        for rep in &mut lane.reps {
                            rep.tail = None;
                        }
                    }
                }
            }
        }
    }

    /// The lanes that go on past a step back without starting again have a
    /// break in their media there.
    fn mark_steps(&mut self, pi: usize, passed: &[StepBack]) {
        for lane in &mut self.periods[pi].lanes {
            if passed.iter().any(|s| s.is_of(lane)) {
                push_marker(lane);
            }
        }
    }

    /// Start the Period again on its timeline. When the last segment listed is
    /// out of the time-shift buffer by the availability start stated, or a list of Segment
    /// Sequences has started again (`sequences`), the timeline is taken to lag the clock by as much
    /// as that segment lies before `utc`. Without that a client finds the part that is about to
    /// expire, for ever the last of its Sequence.
    fn start_on_timeline(&mut self, utc: i128, listed: Listed, sequences: bool) {
        let held = self.live.as_ref().and_then(|l| l.lag);
        let Some(start) = self.mpd.as_ref().and_then(|m| m.availability_start_time) else {
            return;
        };
        let stated = held.map_or(start, |l| l.stated);
        let held_us = held.map_or(0, |l| l.by_us);
        let from = listed.from.saturating_sub(held_us);
        let kept = listed
            .until
            .is_none_or(|u| u.saturating_sub(held_us) >= utc);
        let lag = (sequences || !kept).then(|| Lag {
            stated,
            by_us: utc.saturating_sub(from),
        });
        if let Some(live) = self.live.as_mut() {
            live.lag = lag;
        }
        if let Some(mpd) = self.mpd.as_mut() {
            mpd.availability_start_time = lag.map_or(Some(stated), Lag::start);
        }
        let index = self.periods[self.issue].index;
        self.start_again(index, &[]);
    }

    fn choose_join_period(&self, utc: i128) -> Option<usize> {
        let mpd = self.mpd.as_ref()?;
        let ast = mpd
            .availability_start_time
            .map(|t| i128_from_i64(t.as_microsecond()))?;
        self.period_holding(
            utc.saturating_sub(duration_micros(self.delay(Duration::ZERO)))
                .saturating_sub(ast),
        )
    }

    /// The last Period started by the presentation time `target`, or the
    /// first one with a known start.
    fn period_holding(&self, target: i128) -> Option<usize> {
        let mpd = self.mpd.as_ref()?;
        let timings = period_timings(mpd);
        let mut chosen: Option<usize> = None;
        for (i, t) in timings.iter().enumerate() {
            let Some(start) = t.start else { continue };
            if chosen.is_none() || duration_micros(start) <= target {
                chosen = Some(i);
            }
        }
        chosen
    }

    fn speculative_activate(&mut self, now: Instant) {
        let provisional = self.utc_now(now);
        let pick = provisional
            .and_then(|u| self.choose_join_period(u))
            .or_else(|| {
                let mpd = self.mpd.as_ref()?;
                period_timings(mpd).iter().rposition(|t| t.start.is_some())
            });
        if let Some(index) = pick {
            self.activate(index);
            self.issue = self.periods.len() - 1;
        }
    }

    fn on_clock_ready(&mut self, now: Instant) {
        self.on_clock_ready_after(now, &[]);
    }

    /// [`Self::on_clock_ready`], carrying on after `ends` (presentation time)
    /// for each lane that they were at.
    fn on_clock_ready_after(&mut self, now: Instant, ends: &[(SetClass, Option<u64>, i128)]) {
        let Some(utc) = self.utc_now(now) else {
            return;
        };
        let target = self.choose_join_period(utc);
        let current = self.periods.last().map(|p| p.index);
        let started = self.periods.last().is_some_and(|p| p.started);
        match (target, current) {
            (Some(t), Some(c)) if t != c && !started => {
                self.abandon_last_run();
                self.activate(t);
            }
            (Some(t), None) => self.activate(t),
            _ => {}
        }
        if let Some(run) = self.periods.last_mut() {
            let start_us = run.start_us;
            for lane in &mut run.lanes {
                // An end before this Period says nothing about it: all lanes join it by the clock.
                lane.resume_us = counterpart_end(ends, lane.kind, lane.set_id)
                    .filter(|end| *end > start_us)
                    .map(|end| end.saturating_sub(start_us));
            }
        }
        if !self.periods.is_empty() {
            self.issue = self.periods.len() - 1;
            if self.deliver >= self.periods.len() {
                self.deliver = self.periods.len() - 1;
            }
        }
        self.replan_all();
        self.drain();
    }

    fn abandon_last_run(&mut self) {
        let Some(run) = self.periods.pop() else {
            return;
        };
        let pi = self.periods.len();
        let mut ids: Vec<RepId> = Vec::new();
        for lane in &run.lanes {
            for rep in &lane.reps {
                ids.push(rep.id);
            }
        }
        self.rep_loc.retain(|_, (p, _, _)| *p != pi);
        let rep_set: BTreeSet<RepId> = ids.iter().copied().collect();
        let gone: Vec<ResourceId> = self
            .reqs
            .iter()
            .filter(|(_, i)| rep_set.contains(&i.rep))
            .map(|(id, _)| *id)
            .collect();
        for id in gone {
            self.reqs.remove(&id);
            self.inflight.remove(&id);
            self.parked.remove(&id);
            self.queue.retain(|q| *q != id);
        }
        let used: BTreeSet<InitKey> = self
            .periods
            .iter()
            .flat_map(|p| p.lanes.iter())
            .flat_map(|l| l.reps.iter())
            .map(|r| r.init_key.clone())
            .collect();
        self.inits
            .retain(|k, e| e.state == InitState::Ready || used.contains(k));
        self.issue = self.periods.len().saturating_sub(1);
    }

    pub(super) fn live_lane_candidate(
        &mut self,
        pi: usize,
        li: usize,
        utc: i128,
        now: Instant,
    ) -> Candidate {
        let margin = span_micros(self.dash.availability_margin);
        for _ in 0..MAX_LANE_STEPS {
            self.position_after_seek(pi, li);
            let lane = &self.periods[pi].lanes[li];
            let Some(rep) = lane.current() else {
                return Candidate::Idle;
            };
            let Some(plan) = rep.plan.as_ref() else {
                return Candidate::Idle;
            };
            if !rep.joined {
                let hint = match plan.get(0) {
                    Ok(Some(s)) => s.duration,
                    Ok(None) => Duration::ZERO,
                    Err(e) => return Candidate::Unaddressable(address_name(&e)),
                };
                let delay = self.delay(hint);
                let utc_ts = match timestamp_from_micros_i128(utc) {
                    Some(t) => t,
                    None => return Candidate::Idle,
                };
                let issued = lane.issued_end_us.saturating_sub(self.periods[pi].start_us);
                let joined = join_index(plan, utc_ts, delay);
                match joined.map(|idx| idx.max(index_after(plan, issued))) {
                    Some(idx) => {
                        let last = match idx.checked_sub(1).map_or(Ok(None), |i| plan.get(i)) {
                            Ok(s) => s.map(|s| Place::of(&s)),
                            Err(e) => return Candidate::Unaddressable(address_name(&e)),
                        };
                        let entry = plan.get(idx).ok().flatten().map(|s| s.start.as_micros());
                        let run = &mut self.periods[pi];
                        if run.entry_us.is_none() {
                            run.entry_us = entry;
                        }
                        let lane = &mut run.lanes[li];
                        let ri = lane.reps.len() - 1;
                        let rep = &mut lane.reps[ri];
                        rep.next_issue = idx;
                        rep.joined = true;
                        rep.last = last;
                        continue;
                    }
                    None => {
                        let first = match plan.get(0) {
                            Ok(s) => s,
                            Err(e) => return Candidate::Unaddressable(address_name(&e)),
                        };
                        let first = first
                            .and_then(|s| s.available_from)
                            .map(|a| i128_from_i64(a.as_microsecond()).saturating_add(margin));
                        return match first {
                            Some(a) if a > utc => Candidate::Wait(a),
                            _ if !self.period_open(pi, now) => {
                                self.periods[pi].lanes[li].skip_to_end();
                                Candidate::Idle
                            }
                            _ => {
                                self.force_refresh(now);
                                self.request_resync(now);
                                Candidate::Idle
                            }
                        };
                    }
                }
            }
            let seg = match plan.get(rep.next_issue) {
                Ok(Some(seg)) => seg,
                Ok(None) => return Candidate::Idle,
                Err(e) => return Candidate::Unaddressable(address_name(&e)),
            };
            if seg
                .available_until
                .is_some_and(|u| i128_from_i64(u.as_microsecond()) < utc)
            {
                self.expire_before_request(pi, li, utc);
                continue;
            }
            let from = seg
                .available_from
                .map(|a| i128_from_i64(a.as_microsecond()).saturating_add(margin))
                .unwrap_or(i128::MIN);
            if utc < from {
                return Candidate::Wait(from);
            }
            return Candidate::Ready(seg.start.as_micros());
        }
        Candidate::Idle
    }

    fn expire_before_request(&mut self, pi: usize, li: usize, utc: i128) {
        let utc_ts = timestamp_from_micros_i128(utc);
        let (oldest, next) = {
            let lane = &self.periods[pi].lanes[li];
            let Some(rep) = lane.current() else { return };
            let Some(plan) = rep.plan.as_ref() else {
                return;
            };
            let oldest = utc_ts.and_then(|t| oldest_in_window(plan, t));
            (oldest, rep.next_issue)
        };
        self.outputs.push_back(Output::Notice(Notice::FellBehind));
        self.publish_damage(Notice::FellBehind.damage());
        let lane = &mut self.periods[pi].lanes[li];
        lane.expired_run = lane.expired_run.saturating_add(1);
        let rejoin = lane.expired_run >= EXPIRED_REJOIN_RUN || oldest.is_none();
        match oldest {
            Some(o) if o > next && !rejoin => {
                let ri = lane.reps.len() - 1;
                lane.reps[ri].next_issue = o;
                let read = {
                    let rep = &lane.reps[ri];
                    rep.plan.as_ref().map(|p| {
                        let at_o = p.get(o);
                        let before = o.checked_sub(1).map_or(Ok(None), |i| p.get(i));
                        (at_o, before)
                    })
                };
                let fail = match &read {
                    Some((Err(e), _)) | Some((_, Err(e))) => {
                        Some(DropCause::Addressing(address_name(e)))
                    }
                    _ => None,
                };
                let last = match &read {
                    Some((Ok(_), Ok(last))) => last.as_ref().map(Place::of),
                    _ => None,
                };
                lane.reps[ri].last = last;
                push_marker(lane);
                if let Some(cause) = fail {
                    self.drop_rep(pi, li, cause);
                }
            }
            _ => self.rejoin_lane(pi, li),
        }
    }

    fn rejoin_lane(&mut self, pi: usize, li: usize) {
        let lane = &mut self.periods[pi].lanes[li];
        lane.expired_run = 0;
        if let Some(rep) = lane.reps.last_mut() {
            rep.joined = false;
            rep.next_issue = 0;
        }
        push_marker(lane);
    }

    pub(super) fn segment_delivered(&mut self, id: ResourceId) {
        let rep = id.rep();
        if let Some(live) = self.live.as_mut() {
            live.early.remove(&id);
            live.missing_seen.remove(&rep);
        }
        if let Some((pi, li, _)) = self.rep_loc.get(&rep).copied() {
            if let Some(lane) = self.periods.get_mut(pi).and_then(|p| p.lanes.get_mut(li)) {
                lane.expired_run = 0;
                lane.failing = false;
            }
            self.note_accepted(pi, li, id);
        }
    }

    fn note_accepted(&mut self, pi: usize, li: usize, id: ResourceId) {
        let (kind, set_id) = {
            let Some(lane) = self.periods.get(pi).and_then(|p| p.lanes.get(li)) else {
                return;
            };
            (lane.kind, lane.set_id)
        };
        let (Some(live), Some(info)) = (self.live.as_mut(), self.reqs.get(&id)) else {
            return;
        };
        let Some(end) = info.end_us else {
            return;
        };
        if let Some(from) = info.avail_from {
            live.reach.delivered = live
                .reach
                .delivered
                .max(Some(i128_from_i64(from.as_microsecond())));
        }
        let ends = &mut live.reach.ends;
        match ends.iter_mut().find(|(k, s, _)| *k == kind && *s == set_id) {
            Some(held) => held.2 = held.2.max(end),
            None => ends.push((kind, set_id, end)),
        }
    }

    // Failures ------------------------------------------------------------------

    pub(super) fn live_segment_failure(
        &mut self,
        now: Instant,
        id: ResourceId,
        failure: Failure,
    ) -> Result<FailureClass> {
        if let Some((pi, li, _)) = self.rep_loc.get(&id.rep()).copied() {
            self.periods[pi].lanes[li].failing = true;
        }
        let status = status_of(failure);
        if matches!(
            status,
            Some(STATUS_NOT_FOUND | STATUS_GONE | STATUS_TOO_EARLY)
        ) && let Some(utc) = self.utc_now(now)
        {
            let (from, until) = self
                .reqs
                .get(&id)
                .map_or((None, None), |r| (r.avail_from, r.avail_until));
            let grace = self.dash.early_grace;
            let past_window = until.is_some_and(|u| utc > i128_from_i64(u.as_microsecond()));
            let refused_past_window = past_window
                && status == Some(STATUS_TOO_EARLY)
                && self
                    .clock
                    .anchor()
                    .is_some_and(|a| a.source == ClockSource::UtcTiming);
            let early = !refused_past_window
                && (status == Some(STATUS_TOO_EARLY)
                    || from.is_some_and(|f| {
                        f.saturating_add(
                            jiff::SignedDuration::try_from(grace)
                                .unwrap_or(jiff::SignedDuration::MAX),
                        )
                        .map_or(true, |fw| utc < i128_from_i64(fw.as_microsecond()))
                    }));
            if early {
                return Ok(self.early_wait(now, id, from, utc));
            }
            if past_window {
                return Ok(self.expired_segment(now, id, utc));
            }
        }
        let kind = failure_kind(failure);
        if kind == FailureKind::Missing {
            let first = self
                .live
                .as_mut()
                .is_some_and(|l| l.missing_seen.insert(id.rep()));
            if first {
                self.force_refresh(now);
            }
            self.request_resync(now);
        }
        Ok(self.count_failure(now, id, kind, status))
    }

    fn early_wait(
        &mut self,
        now: Instant,
        id: ResourceId,
        from: Option<jiff::Timestamp>,
        utc: i128,
    ) -> FailureClass {
        self.inflight.remove(&id);
        let base = self.dash.early_retry;
        let cap = self.dash.early_retry_cap.max(base);
        let retry_at = {
            let Some(live) = self.live.as_mut() else {
                return FailureClass::Retry {
                    attempt: 1,
                    kind: FailureKind::TooEarly,
                };
            };
            let e = live.early.entry(id).or_default();
            e.attempts = e.attempts.saturating_add(1);
            let since = *e.since.get_or_insert(now);
            let doubted = from.is_none_or(|f| utc >= i128_from_i64(f.as_microsecond()))
                && since
                    .checked_add(self.dash.max_doubt)
                    .is_some_and(|due| now >= due);
            if doubted {
                return self.count_failure(now, id, FailureKind::TooEarly, None);
            }
            let delay = 1u32
                .checked_shl(e.attempts.saturating_sub(1))
                .map_or(cap, |factor| base.saturating_mul(factor).min(cap));
            let at = now.checked_add(delay);
            e.retry_at = at;
            at
        };
        if from.is_some_and(|f| utc >= i128_from_i64(f.as_microsecond())) {
            self.request_resync(now);
        }
        match retry_at {
            Some(retry_at) => FailureClass::NotYetAvailable { retry_at },
            None => self.count_failure(now, id, FailureKind::TooEarly, None),
        }
    }

    fn expired_segment(&mut self, _now: Instant, id: ResourceId, utc: i128) -> FailureClass {
        self.inflight.remove(&id);
        self.failures.clear(&id);
        if let Some(live) = self.live.as_mut() {
            live.early.remove(&id);
        }
        self.mark_done(id);
        if let Some(slot) = self.slot_mut(id) {
            slot.state = SlotState::Skipped { marker: true };
        }
        self.outputs.push_back(Output::Notice(Notice::FellBehind));
        self.publish_damage(Notice::FellBehind.damage());
        let utc_ts = timestamp_from_micros_i128(utc);
        if let Some((pi, li, _)) = self.rep_loc.get(&id.rep()).copied() {
            let (oldest, next) = {
                let lane = &self.periods[pi].lanes[li];
                match lane.current().and_then(|r| r.plan.as_ref().map(|p| (r, p))) {
                    Some((r, p)) => (utc_ts.and_then(|t| oldest_in_window(p, t)), r.next_issue),
                    None => (None, 0),
                }
            };
            let lane = &mut self.periods[pi].lanes[li];
            lane.expired_run = lane.expired_run.saturating_add(1);
            let rejoin = lane.expired_run >= EXPIRED_REJOIN_RUN || oldest.is_none();
            match oldest {
                Some(o) if o > next && !rejoin => {
                    let ri = lane.reps.len() - 1;
                    lane.reps[ri].next_issue = o;
                    let read = lane.reps[ri]
                        .plan
                        .as_ref()
                        .map(|p| o.checked_sub(1).map_or(Ok(None), |i| p.get(i)))
                        .unwrap_or(Ok(None));
                    let fail = match read {
                        Ok(s) => {
                            lane.reps[ri].last = s.map(|s| Place::of(&s));
                            None
                        }
                        Err(e) => Some(DropCause::Addressing(address_name(&e))),
                    };
                    if let Some(cause) = fail {
                        self.drop_rep(pi, li, cause);
                    }
                }
                Some(o) if o <= next && !rejoin => {}
                _ => self.rejoin_lane(pi, li),
            }
        }
        self.drain();
        FailureClass::Expired
    }

    pub(super) fn give_up_live_segment(
        &mut self,
        id: ResourceId,
        status: Option<http::StatusCode>,
    ) -> FailureClass {
        self.inflight.remove(&id);
        self.failures.clear(&id);
        if let Some(live) = self.live.as_mut() {
            live.early.remove(&id);
        }
        self.mark_done(id);
        if let Some(slot) = self.slot_mut(id) {
            slot.state = SlotState::Skipped { marker: true };
        }
        self.outputs.push_back(Output::SegmentLost { id, status });
        self.report_segment_lost(id);
        self.drain();
        FailureClass::SegmentSkipped
    }

    pub(super) fn after_rotation(&mut self, now: Instant) {
        if self.is_live_mpd() {
            self.force_refresh(now);
        }
    }

    pub(super) fn mpd_failed(&mut self, _now: Instant) -> u32 {
        let first = self.mpd_failures.is_zero();
        let attempt = self.mpd_failures.bump();
        if let Some(live) = self.live.as_mut() {
            live.refresh.awaiting_retry = true;
        }
        // The held MPD is all the client has until a refresh succeeds: the
        // start of a run of failures is reported once (not once per attempt),
        // because a window that cannot advance eventually costs segments. A
        // *first* MPD that never arrives has nothing to report against — the
        // presentation never started.
        if first && self.mpd.is_some() {
            self.publish_damage(broadcast_core::damage::Damage::new(
                broadcast_core::damage::DamageKind::MetadataSkipped,
                broadcast_core::damage::Severity::Degraded,
                "DASH MPD refresh",
            ));
        }
        attempt
    }

    // Refresh ---------------------------------------------------------------------

    fn force_refresh(&mut self, now: Instant) {
        self.force_refresh_after(now, Duration::ZERO);
    }

    fn force_refresh_after(&mut self, now: Instant, extra: Duration) {
        let floor = self.dash.min_mpd_refresh.max(extra);
        let live_open = self.live_open();
        let Some(live) = self.live.as_mut() else {
            return;
        };
        if !live_open {
            return;
        }
        let earliest = live
            .refresh
            .last_request
            .and_then(|t| t.checked_add(floor))
            .map_or(now, |t| t.max(now));
        live.refresh.forced_at = Some(live.refresh.forced_at.map_or(earliest, |f| f.min(earliest)));
    }

    fn schedule_refresh(&mut self, _now: Instant) {
        let floor = self.dash.min_mpd_refresh;
        let mup = self.mpd.as_ref().and_then(|m| m.minimum_update_period);
        let Some(live) = self.live.as_mut() else {
            return;
        };
        self.mpd_failures.reset();
        live.refresh.awaiting_retry = false;
        let ex = live.mpd_exchange;
        let half = ex.received.saturating_duration_since(ex.sent) / RTT_HALVING_DIVISOR;
        let mid = ex.sent.checked_add(half).unwrap_or(ex.sent);
        live.refresh.next_at = mup.and_then(|m| mid.checked_add(m.max(floor)));
    }

    pub(super) fn refresh_mpd(
        &mut self,
        now: Instant,
        new: Mpd,
        bytes: &[u8],
        meta: &ResponseMeta<'_>,
    ) {
        if self.live.is_none() {
            return;
        }
        self.note_exchange(now, meta);
        let (stale, same) = {
            let live = self.live.as_ref().expect("live present");
            let stale = matches!(
                (new.publish_time, live.refresh.publish_time),
                (Some(n), Some(o)) if n < o
            );
            (stale, live.refresh.body == bytes)
        };
        let doubted = stale && {
            let most = self.dash.max_doubt;
            self.live.as_mut().is_some_and(|live| {
                let since = *live.refresh.stale_since.get_or_insert(now);
                since.checked_add(most).is_none_or(|due| now < due)
            })
        };
        if doubted {
            self.schedule_refresh(now);
            let floor = self.dash.min_mpd_refresh;
            if let Some(l) = self.live.as_mut() {
                l.refresh.next_at = now.checked_add(floor);
            }
            return;
        }
        self.schedule_refresh(now);
        if same {
            return;
        }
        let mut doubted_since = now;
        if let Some(l) = self.live.as_mut() {
            l.refresh.body = bytes.to_vec();
            doubted_since = l.refresh.stale_since.take().unwrap_or(now);
            l.refresh.publish_time = new.publish_time.or(l.refresh.publish_time);
        }
        self.apply_mpd(now, new);
        self.follow_timeline(now, doubted_since);
        self.refresh_schedule_after_apply(now);
    }

    fn refresh_schedule_after_apply(&mut self, now: Instant) {
        self.schedule_refresh(now);
    }

    fn apply_mpd(&mut self, now: Instant, mut new: Mpd) {
        if new.periods.is_empty() {
            return;
        }
        let dynamic = new.kind == PresentationType::Dynamic;
        if dynamic && new.availability_start_time.is_none() {
            return;
        }
        if let Some(live) = self.live.as_mut() {
            live.lag = live
                .lag
                .filter(|l| new.availability_start_time == Some(l.stated));
            if let Some(lag) = live.lag {
                new.availability_start_time = lag.start();
            }
        }
        let patch_location = new.has_patch_location();
        let event_streams = new.has_event_streams();
        let reset = {
            let old = self.mpd.as_ref().expect("mpd present");
            let ids_differ = matches!((&old.id, &new.id), (Some(a), Some(b)) if a != b);
            let has_reset = new
                .essential_properties
                .iter()
                .chain(new.supplemental_properties.iter())
                .any(|d| d.scheme_id_uri == SCHEME_RESET);
            let old_dynamic = old.kind == PresentationType::Dynamic;
            (old_dynamic && dynamic && old.availability_start_time != new.availability_start_time)
                || ids_differ
                || has_reset
        };
        let old = self.mpd.take();
        self.mpd = Some(new);
        if patch_location {
            self.notice_once(Notice::PatchIgnored);
        }
        let unhandled = self.surface_mpd_events();
        if event_streams && unhandled {
            self.notice_once(Notice::EventStreamIgnored);
        }
        if reset {
            self.reset_presentation(now);
            return;
        }
        let r = self.remap_periods();
        match r {
            Remap::Ok => {
                if let Some(live) = self.live.as_mut() {
                    live.period_step = None;
                }
            }
            Remap::Failed => {
                self.reset_presentation(now);
                return;
            }
            Remap::Follow => {
                self.reset_presentation_after(now);
                return;
            }
            Remap::Gone => {
                if self.period_list_went_back(old) {
                    return;
                }
                self.reset_presentation_after(now);
                return;
            }
        }
        self.replan_all();
        self.drain();
    }

    fn remap_periods(&mut self) -> Remap {
        let Some(mpd) = self.mpd.as_ref() else {
            return Remap::Failed;
        };
        let timings = period_timings(mpd);
        let mut moves: Vec<(usize, usize)> = Vec::new();
        for (pi, run) in self.periods.iter().enumerate() {
            if run.finished && pi + 1 < self.periods.len() {
                continue;
            }
            let start_of = |i: usize| timings.get(i).and_then(|t| t.start).map(duration_micros);
            let found = mpd
                .periods
                .iter()
                .enumerate()
                .filter(|(i, p)| match (&run.id, &p.id) {
                    (Some(a), Some(b)) => a == b,
                    (None, None) => start_of(*i) == Some(run.start_us),
                    _ => false,
                })
                .map(|(i, _)| i)
                .rev()
                .min_by_key(|i| {
                    start_of(*i).map_or(i128::MAX, |start| {
                        start.saturating_sub(run.start_us).saturating_abs()
                    })
                });
            let later = || (0..mpd.periods.len()).any(|i| start_of(i) > Some(run.start_us));
            let older =
                || (0..mpd.periods.len()).all(|i| start_of(i).is_some_and(|s| s < run.start_us));
            match found {
                Some(ni) => moves.push((pi, ni)),
                None if run.finished && !later() => {}
                None if older() && !run.finished => return Remap::Gone,
                None if later() && !run.finished => return Remap::Follow,
                None => return Remap::Failed,
            }
        }
        let mut vanished: Vec<(usize, usize)> = Vec::new();
        for (pi, ni) in moves {
            let policy = self.cfg.policy.clone();
            let mpd = self.mpd.as_ref().expect("mpd present");
            let selection = select(
                mpd,
                ni,
                &policy,
                self.cfg.preferred_audio_language.as_deref(),
            );
            let period = &mpd.periods[ni];
            let run = &mut self.periods[pi];
            run.index = ni;
            let mut kept_audio: Option<Option<RepRef>> = None;
            for (li, lane) in run.lanes.iter_mut().enumerate() {
                let audio_lane = lane.kind == SetClass::Audio;
                let last = lane.reps.len().saturating_sub(1);
                for (ri, rep) in lane.reps.iter_mut().enumerate() {
                    let current = ri == last;
                    if rep.released && !current {
                        continue;
                    }
                    let new_set = period
                        .adaptation_sets
                        .iter()
                        .position(|s| match rep.set_id {
                            Some(id) => s.id == Some(id),
                            None => false,
                        });
                    let new_set = new_set.or_else(|| {
                        (rep.set_id.is_none() && rep.set_pos < period.adaptation_sets.len())
                            .then_some(rep.set_pos)
                    });
                    let found = new_set.and_then(|si| {
                        period.adaptation_sets[si]
                            .representations
                            .iter()
                            .position(|r| r.id == rep.rep_key)
                            .map(|rj| (si, rj))
                    });
                    match found {
                        Some((si, rj)) => {
                            rep.at = RepRef::at(ni, si, rj);
                            rep.set_pos = si;
                            if audio_lane && current {
                                kept_audio = Some((!rep.dead).then_some(rep.at));
                            }
                            if let Some((p, s, r)) = rep.at.resolve(mpd) {
                                rep.candidates = super::filter_candidates(
                                    representation_candidates(
                                        mpd,
                                        p,
                                        s,
                                        r,
                                        self.dash.address.max_base_candidates,
                                    ),
                                    self.doc_url.as_ref(),
                                    self.dash.cross_origin_urls,
                                );
                            }
                        }
                        None if current => vanished.push((pi, li)),
                        None => {}
                    }
                }
            }
            let chosen = run
                .lanes
                .iter()
                .filter_map(|l| l.current())
                .map(|r| r.at)
                .collect::<Vec<_>>();
            run.selection = selection;
            if let Some(audio) = kept_audio {
                run.selection.chosen_audio = audio;
            }
            for at in chosen {
                if let Some(pos) = run.selection.variants.iter().position(|v| *v == at) {
                    run.selection.chosen_variant = Some(pos);
                }
            }
        }
        for (pi, li) in vanished {
            self.replace_vanished(pi, li);
        }
        Remap::Ok
    }

    fn replace_vanished(&mut self, pi: usize, li: usize) {
        let (kind, index) = {
            let lane = &self.periods[pi].lanes[li];
            (lane.kind, self.periods[pi].index)
        };
        let replacement = {
            let sel = &self.periods[pi].selection;
            match kind {
                SetClass::Video => sel
                    .chosen_variant
                    .and_then(|i| sel.variants.get(i).copied()),
                _ => sel.chosen_audio,
            }
        };
        let switch = {
            let lane = &self.periods[pi].lanes[li];
            lane.current()
                .and_then(|c| c.plan.as_ref().map(|p| p.get(c.next_issue)))
        };
        let switch = match switch {
            Some(Ok(seg)) => seg.map(|s| Place::of(&s)),
            Some(Err(e)) => {
                self.drop_rep(pi, li, DropCause::Addressing(address_name(&e)));
                None
            }
            None => None,
        };
        let Some(at) = replacement.filter(|a| a.period == index) else {
            if let Some(rep) = self.periods[pi].lanes[li].reps.last_mut() {
                rep.dead = true;
            }
            return;
        };
        match self.build_rep(at) {
            Ok(mut rep) => {
                if let (Some(plan), Some(switch)) = (rep.plan.as_ref(), switch) {
                    rep.next_issue = switch.index_in(plan);
                    rep.joined = true;
                    match rep
                        .next_issue
                        .checked_sub(1)
                        .map_or(Ok(None), |i| plan.get(i))
                    {
                        Ok(seg) => {
                            rep.last = seg.map(|s| Place::of(&s));
                        }
                        Err(e) => {
                            self.outputs.push_back(Output::TrackDropped {
                                period: index,
                                set: at.set,
                                rep: Some(at.rep),
                                cause: DropCause::Addressing(address_name(&e)),
                            });
                            if let Some(r) = self.periods[pi].lanes[li].reps.last_mut() {
                                r.dead = true;
                            }
                            return;
                        }
                    }
                }
                self.prune_superseded(pi, li);
                let ri = self.periods[pi].lanes[li].reps.len();
                push_marker(&mut self.periods[pi].lanes[li]);
                self.periods[pi].lanes[li].reps.push(rep);
                self.periods[pi].issue_done = false;
                self.register_rep(pi, li, ri);
                self.prune_superseded(pi, li);
            }
            Err(cause) => {
                self.outputs.push_back(Output::TrackDropped {
                    period: index,
                    set: at.set,
                    rep: Some(at.rep),
                    cause,
                });
                if let Some(rep) = self.periods[pi].lanes[li].reps.last_mut() {
                    rep.dead = true;
                }
            }
        }
    }

    pub(super) fn replan_all(&mut self) {
        let mut targets: Vec<(usize, usize, usize)> = Vec::new();
        for (pi, run) in self.periods.iter().enumerate() {
            if run.finished {
                continue;
            }
            for (li, lane) in run.lanes.iter().enumerate() {
                for (ri, rep) in lane.reps.iter().enumerate() {
                    if !rep.dead {
                        targets.push((pi, li, ri));
                    }
                }
            }
        }
        for (pi, li, ri) in targets {
            self.replan_rep(pi, li, ri);
        }
    }

    /// Whether the client may go on with `plan`. One that is what follows a
    /// step back in the list ([`SegmentPlan::restart`]) may come of a
    /// malformed MPD, and is taken only once a second MPD has the same step
    /// and lists more after it. A step followed already is known, unless the
    /// lane has come to the end of the media before it again, not listed after
    /// it (a source that loops).
    fn admits(&mut self, pi: usize, li: usize, plan: &SegmentPlan) -> bool {
        let tolerance = self.step_tolerance();
        let synthetic = plan.restart().is_none()
            && self.periods[pi].lanes[li].current().is_some_and(|r| {
                r.joined && r.tail.is_some_and(|t| t.lies_before(plan, tolerance))
            });
        // Without a word from the numbers a second MPD proves nothing: two copies from one lagging
        // edge agree and go on as well. The step is then followed once the timeline before it has
        // stayed away for `max_doubt`.
        let told = self.periods[pi].lanes[li]
            .current()
            .and_then(|r| r.tail)
            .is_some_and(|tail| tail.numbers_go_on(plan));
        let lane_lane = StepLane::of(&self.periods[pi].lanes[li]);
        let Some(at) = plan.restart().or_else(|| {
            synthetic.then(|| {
                let end = self.periods[pi].lanes[li].current()?.tail?.end;
                Some(Restart { end, start: end })
            })?
        }) else {
            if let Some(live) = self.live.as_mut() {
                live.steps
                    .retain(|s| !s.is_between() || s.lane() != lane_lane);
            }
            return true;
        };
        let lane = &self.periods[pi].lanes[li];
        let Some(live) = self.live.as_mut() else {
            return false;
        };
        let last = lane.current().and_then(|r| r.last);
        let again = !synthetic
            && last.is_some_and(|last| {
                last.ends_at(at.end, plan.timescale()) && last.same_in(plan).is_none()
            });
        if !again && live.restarts.contains(&(lane.kind, lane.set_id, at)) {
            return true;
        }
        let tail = plan.len().and_then(|n| plan.get(n.checked_sub(1)?).ok()?);
        let Some(tail) = tail.map(|s| s.time_ticks) else {
            return false;
        };
        let lane_key = StepLane::of(lane);
        match live.steps.iter_mut().find(|s| s.is_of(lane)) {
            Some(StepBack::Within(step)) if !synthetic && step.at == at => {
                step.proven |= tail > step.tail;
                step.proven
            }
            Some(StepBack::Between(step)) if synthetic && step.at == at => {
                step.proven |= tail > step.tail && told;
                step.pending = pending_of(plan);
                step.proven
            }
            held => {
                let step = if synthetic {
                    StepBack::Between(Between {
                        lane: lane_key,
                        at,
                        tail,
                        pending: pending_of(plan),
                        proven: false,
                    })
                } else {
                    StepBack::Within(Within {
                        lane: lane_key,
                        at,
                        tail,
                        proven: false,
                    })
                };
                match held {
                    Some(held) => *held = step,
                    None => live.steps.push(step),
                }
                false
            }
        }
    }

    /// Whether a list in the MPD `new` lies ahead of the accepted tail by more
    /// than the step tolerance, while the timeline was taken to lag the clock:
    /// a fresh edge answering where the lagging one did, so the timeline no
    /// longer runs behind the clock.
    /// Difference, in microseconds, below which two timelines are taken to be
    /// the same media.
    fn step_tolerance(&self) -> i128 {
        span_micros(self.longest_wait()).saturating_add(span_micros(self.dash.max_doubt))
    }

    /// Whether a Representation may start on a list that steps back at
    /// `restart`: one followed already, or the list a client joins with.
    pub(super) fn may_start_after(&self, restart: Option<Restart>) -> bool {
        restart.is_none_or(|at| {
            self.is_live_mpd()
                && (!self.any_started
                    || self
                        .live
                        .as_ref()
                        .is_some_and(|l| l.restarts.iter().any(|(_, _, r)| *r == at)))
        })
    }

    /// Whether `plan` lies ahead of the timeline followed since the media time
    /// went back: an MPD from before that, out of an edge that lags.
    fn lists_an_old_timeline(&self, plan: &SegmentPlan) -> bool {
        let latest = self
            .utc_now(self.last_now)
            .map(|utc| utc.saturating_add(span_micros(self.longest_wait())));
        let first = plan.get(0).ok().flatten().and_then(|s| available_from(&s));
        self.live.as_ref().is_some_and(|l| l.lag.is_some())
            && first
                .zip(latest)
                .is_some_and(|(first, latest)| first > latest)
    }

    fn replan_rep(&mut self, pi: usize, li: usize, ri: usize) {
        let (at, has_index) = {
            let rep = &self.periods[pi].lanes[li].reps[ri];
            (rep.at, rep.index.is_some())
        };
        if has_index {
            return;
        }
        let planned = {
            let mpd = self.mpd.as_ref().expect("mpd present");
            let lane = &self.periods[pi].lanes[li];
            let listed = at
                .resolve(mpd)
                .is_some_and(|(_, _, r)| r.id == lane.reps[ri].rep_key);
            if !listed && ri + 1 != lane.reps.len() {
                return;
            }
            plan_representation(mpd, at, &self.plan_options().after_restart())
        };
        if let Ok(p) = planned
            && self.admits(pi, li, &p.plan)
        {
            let current = ri + 1 == self.periods[pi].lanes[li].reps.len();
            if !current {
                let tail = Tail::of(&p.plan);
                let rep = &mut self.periods[pi].lanes[li].reps[ri];
                rep.plan = Some(p.plan);
                rep.tail = tail.or(rep.tail);
                return;
            }
            let unreached = self.lists_an_old_timeline(&p.plan);
            let tolerance = self.step_tolerance();
            let stepped = {
                let rep = &self.periods[pi].lanes[li].reps[ri];
                rep.joined && rep.tail.is_some_and(|t| t.lies_before(&p.plan, tolerance))
            };
            let tail = Tail::of(&p.plan);
            let marker = {
                let rep = &mut self.periods[pi].lanes[li].reps[ri];
                if rep.joined && !stepped {
                    rep.next_issue = rep.last.map_or(0, |last| last.next_in(&p.plan));
                }
                let first = p.plan.get(0).ok().flatten();
                let missed = rep
                    .last
                    .zip(first)
                    .is_some_and(|(last, first)| !last.leads_to(&first));
                rep.plan = Some(p.plan);
                if !unreached {
                    rep.tail = tail.or(rep.tail);
                }
                rep.joined && !unreached && rep.next_issue == 0 && missed
            };
            if marker {
                push_marker(&mut self.periods[pi].lanes[li]);
            }
        }
    }

    /// Whether the MPD taken last lists the Periods a shorter list back than
    /// the one played, which `remap_periods` refused: an old copy across a
    /// Period change, or a Period gone while its run is not finished.
    /// Followed only once a second MPD has the same Periods and lists more
    /// after them; until then the MPD held before stays.
    fn period_list_went_back(&mut self, old: Option<Mpd>) -> bool {
        let Some(mpd) = self.mpd.as_ref() else {
            return false;
        };
        let step = self.period_step_of(mpd);
        let Some(live) = self.live.as_mut() else {
            return false;
        };
        let proven = live.period_step.as_ref().is_some_and(|held| {
            held.periods == step.periods
                && match (held.tail, step.tail) {
                    (Some(was), Some(now)) => now > was,
                    _ => false,
                }
        });
        if proven {
            live.period_step = None;
            return false;
        }
        live.period_step = Some(step);
        self.mpd = old;
        true
    }

    /// The Periods an MPD lists, by id and start, and the media end of the
    /// last segment the newest of them lists.
    fn period_step_of(&self, mpd: &Mpd) -> PeriodStep {
        let timings = period_timings(mpd);
        let periods: Vec<(Option<String>, Option<i64>)> = mpd
            .periods
            .iter()
            .enumerate()
            .map(|(i, p)| {
                (
                    p.id.clone(),
                    timings
                        .get(i)
                        .and_then(|t| t.start)
                        .map(|s| duration_micros(s) as i64),
                )
            })
            .collect();
        let mut tail = None;
        let last = mpd.periods.len().saturating_sub(1);
        'sets: for (si, set) in mpd.periods[last].adaptation_sets.iter().enumerate() {
            for ri in 0..set.representations.len() {
                if let Ok(p) = plan_representation(
                    mpd,
                    RepRef::at(last, si, ri),
                    &self.plan_options().after_restart(),
                ) {
                    tail = Tail::of(&p.plan).map(|t| t.end);
                    break 'sets;
                }
            }
        }
        PeriodStep { periods, tail }
    }

    fn reset_presentation(&mut self, now: Instant) {
        self.clear_requests();
        self.on_clock_ready(now);
    }

    /// [`Self::reset_presentation`] after the list of Periods went back and
    /// was proven: each lane goes on where it was accepted, not from the
    /// clock alone, so nothing accepted is played again.
    fn reset_presentation_after(&mut self, now: Instant) {
        let ends = self
            .live
            .as_ref()
            .map(|l| l.reach.ends.clone())
            .unwrap_or_default();
        self.clear_requests();
        self.on_clock_ready_after(now, &ends);
    }
}

/// Where the list of each lane goes back now, else where it did in `known`.
fn restarts_in(lanes: &[Lane], known: &LaneRestarts) -> LaneRestarts {
    lanes
        .iter()
        .filter_map(|lane| {
            let listed = lane
                .current()
                .and_then(|r| r.plan.as_ref()?.restart())
                .map(|r| (lane.kind, lane.set_id, r));
            let held = || {
                known
                    .iter()
                    .find(|(kind, id, _)| *kind == lane.kind && *id == lane.set_id)
                    .copied()
            };
            listed.or_else(held)
        })
        .collect()
}

/// Availability start and end of the last segment listed in `plan`.
fn pending_of(plan: &SegmentPlan) -> (Option<i128>, Option<i128>) {
    let Some(seg) = plan
        .len()
        .and_then(|n| n.checked_sub(1))
        .and_then(|i| plan.get(i).ok().flatten())
    else {
        return (None, None);
    };
    (
        available_from(&seg),
        seg.available_until
            .map(|u| i128_from_i64(u.as_microsecond())),
    )
}

fn available_from(segment: &SegmentRef) -> Option<i128> {
    segment
        .available_from
        .map(|t| i128_from_i64(t.as_microsecond()))
}

fn push_marker(lane: &mut Lane) {
    if !lane
        .queue
        .back()
        .is_some_and(|s| matches!(s.state, SlotState::Marker))
    {
        lane.queue.push_back(Slot {
            id: None,
            rep: 0,
            state: SlotState::Marker,
        });
    }
}

#[cfg(test)]
mod live_decision_tests {
    use super::*;
    use crate::client::DashClient;
    use crate::client::config::{DashClockPolicy, DashConfig};
    use crate::client::engine::DashClientConfig;
    use crate::client::meta::ResponseMeta;
    use crate::timing::clock::ClockSource;

    const NS: &str = "urn:mpeg:dash:schema:mpd:2011";
    const WALL_US: i64 = 1_767_225_600 * 1_000_000;

    fn mono(us: u64) -> Instant {
        Instant::from_micros(us)
    }

    fn wall() -> jiff::Timestamp {
        jiff::Timestamp::from_microsecond(WALL_US).unwrap()
    }

    fn mpd_of(attrs: &str, body: &str) -> String {
        format!(r#"<?xml version="1.0"?><MPD xmlns="{NS}" {attrs}>{body}</MPD>"#)
    }

    fn dynamic(attrs: &str, body: &str) -> String {
        mpd_of(
            &format!(
                r#"type="dynamic" availabilityStartTime="2026-01-01T00:00:00Z" minBufferTime="PT2S" {attrs}"#
            ),
            body,
        )
    }

    fn single_period(mup: bool) -> String {
        let mup = if mup {
            r#" minimumUpdatePeriod="PT2S""#
        } else {
            ""
        };
        dynamic(
            mup,
            r#"<Period id="P0" start="PT0S"><AdaptationSet contentType="video" mimeType="video/mp4">
               <SegmentTemplate timescale="1000" duration="2000" initialization="seg/init.mp4" media="seg/$Number$.m4s"/>
               <Representation id="V" bandwidth="1" codecs="avc1.4d400d"/></AdaptationSet></Period>"#,
        )
    }

    fn utc_element(body: &str) -> String {
        format!(
            r#"<UTCTiming schemeIdUri="urn:mpeg:dash:utc:http-xsdate:2014" value="http://dash.test/utc"/>{body}"#
        )
    }

    fn fresh(now: Instant, text: &str) -> DashClient {
        let mut c = DashClient::new(DashClientConfig::new(
            Url::parse("http://dash.test/manifest.mpd").unwrap(),
            crate::client::test_support::dash_config(),
            (crate::client::test_support::pull_limits())
                .with_max_queued_output_bytes(core::num::NonZeroUsize::MAX),
        ));
        c.set_wall_clock(wall(), now);
        let _ = c.poll(now);
        c.on_mpd(text.as_bytes(), now).unwrap();
        c
    }

    #[test]
    fn a_segment_requested_again_has_the_url_and_range_of_the_mpd_held_now() {
        let list = |file: &str, first: u64| {
            let urls: String = (0..5)
                .map(|n| {
                    let from = first + n * 100;
                    let to = from + 99;
                    format!(r#"<SegmentURL media="{file}" mediaRange="{from}-{to}"/>"#)
                })
                .collect();
            mpd_of(
                r#"type="dynamic" availabilityStartTime="2025-12-31T23:59:00Z" minBufferTime="PT2S" minimumUpdatePeriod="PT2S" timeShiftBufferDepth="PT60S""#,
                &format!(
                    r#"<Period id="P0" start="PT0S"><AdaptationSet contentType="video" mimeType="video/mp4"><SegmentList timescale="1"><Initialization sourceURL="init.mp4"/><SegmentTimeline><S t="50" d="2" r="4"/></SegmentTimeline>{urls}</SegmentList><Representation id="V" bandwidth="1" codecs="avc1.4d400d"/></AdaptationSet></Period>"#
                ),
            )
        };
        let request = |c: &mut DashClient, now: Instant| {
            std::iter::from_fn(|| c.poll(now)).find_map(|a| match a {
                Action::FetchSegment {
                    id,
                    url,
                    byte_range,
                    ..
                } => Some((
                    id,
                    url.path().to_owned(),
                    byte_range.expect("a range").offset(),
                )),
                _ => None,
            })
        };
        let mut c = fresh(mono(0), &list("one.mp4", 1_000));
        let (id, path, start) = request(&mut c, mono(0)).expect("a segment");
        assert_eq!(path, "/one.mp4");
        let nth = start - 1_000;
        c.on_failure(id, Failure::Status(503), mono(0)).unwrap();
        while let Some(action) = c.poll(mono(3_000_000)) {
            if matches!(action, Action::FetchMpd { .. }) {
                c.on_mpd(list("two.mp4", 7_000).as_bytes(), mono(3_000_000))
                    .unwrap();
            }
        }
        assert!(c.retry(id, mono(3_000_000)));
        assert_eq!(
            request(&mut c, mono(3_000_000)),
            Some((id, "/two.mp4".to_owned(), 7_000 + nth))
        );
    }

    #[test]
    fn a_segment_that_left_the_mpd_is_requested_again_unless_its_url_names_another() {
        let listed = |media: &str, from: u64| {
            mpd_of(
                r#"type="dynamic" availabilityStartTime="2025-12-31T23:59:00Z" minBufferTime="PT2S" minimumUpdatePeriod="PT2S" timeShiftBufferDepth="PT60S""#,
                &format!(
                    r#"<Period id="P0" start="PT0S"><AdaptationSet contentType="video" mimeType="video/mp4"><SegmentTemplate media="{media}.m4s" initialization="init.mp4"><SegmentTimeline><S t="{from}" d="2" r="4"/></SegmentTimeline></SegmentTemplate><Representation id="V" bandwidth="1" codecs="avc1.4d400d"/></AdaptationSet></Period>"#
                ),
            )
        };
        for (media, kept) in [("$Time$", true), ("$Number$", false)] {
            let mut c = fresh(mono(0), &listed(media, 50));
            let mut segments = Vec::new();
            while let Some(action) = c.poll(mono(0)) {
                if let Action::FetchSegment { id, url, .. } = action {
                    segments.push((id, url));
                }
            }
            let (id, url) = segments.last().cloned().expect("a segment");
            c.on_failure(id, Failure::Status(503), mono(0)).unwrap();
            let later = mono(12_000_000);
            while let Some(action) = c.poll(later) {
                if matches!(action, Action::FetchMpd { .. }) {
                    c.on_mpd(listed(media, 62).as_bytes(), later).unwrap();
                }
            }
            assert_eq!(c.retry(id, later), kept, "{media}");
            let again = std::iter::from_fn(|| c.poll(later)).find_map(|a| match a {
                Action::FetchSegment { id: i, url, .. } if i == id => Some(url),
                _ => None,
            });
            assert_eq!(again, kept.then_some(url), "{media}");
        }
    }

    #[test]
    fn failure_kind_maps_the_status_that_matters() {
        assert_eq!(failure_kind(Failure::Status(425)), FailureKind::TooEarly);
        assert_eq!(failure_kind(Failure::Status(404)), FailureKind::Missing);
        assert_eq!(failure_kind(Failure::Status(410)), FailureKind::Missing);
        assert_eq!(failure_kind(Failure::Status(500)), FailureKind::Server);
        assert_eq!(failure_kind(Failure::Transport), FailureKind::Transport);
        assert_eq!(failure_kind(Failure::TooLarge), FailureKind::Invalid);
    }

    #[test]
    fn live_bookkeeping_counts_the_early_waits_and_the_missing_flags() {
        let mut live = Live::new(mono(0));
        assert_eq!(live.bookkeeping(), 0);
        live.early.insert(
            ResourceId::Segment {
                rep: crate::client::action::RepId(1),
                number: 7,
            },
            Early::default(),
        );
        live.missing_seen.insert(crate::client::action::RepId(2));
        assert_eq!(live.bookkeeping(), 2);
        live.missing_seen.insert(crate::client::action::RepId(3));
        assert_eq!(live.bookkeeping(), 3);
    }

    #[test]
    fn utc_at_is_none_until_a_clock_exists_and_exact_afterwards() {
        let mut c = DashClient::new(DashClientConfig::new(
            Url::parse("http://dash.test/manifest.mpd").unwrap(),
            crate::client::test_support::dash_config(),
            (crate::client::test_support::pull_limits())
                .with_max_queued_output_bytes(core::num::NonZeroUsize::MAX),
        ));
        assert_eq!(c.utc_at(mono(0)), None);
        c.set_wall_clock(wall(), mono(1_000));
        assert_eq!(c.utc_at(mono(1_000)), Some(wall()));
        assert_eq!(
            c.utc_at(mono(1_500)),
            Some(jiff::Timestamp::from_microsecond(WALL_US + 500).unwrap())
        );
    }

    #[test]
    fn a_host_clock_alone_does_not_drop_a_gating_sampler_under_auto() {
        let now = mono(0);
        let mut c = fresh(
            now,
            &dynamic(
                r#"minimumUpdatePeriod="PT2S""#,
                &utc_element(
                    r#"<Period id="P0" start="PT0S"><AdaptationSet contentType="video" mimeType="video/mp4">
                   <SegmentTemplate timescale="1000" duration="2000" media="seg/$Number$.m4s"/>
                   <Representation id="V" bandwidth="1" codecs="avc1.4d400d"/></AdaptationSet></Period>"#,
                ),
            ),
        );
        assert!(
            c.start_sampler(now, true),
            "the gating sampler starts when the MPD announces a UTCTiming"
        );
        c.set_wall_clock(wall(), mono(1_000));
        assert!(
            c.live.as_ref().and_then(|l| l.sampler.as_ref()).is_some(),
            "Auto keeps asking the server"
        );
    }

    #[test]
    fn prefer_host_drops_the_gating_sampler_and_finishes_the_ladder() {
        let now = mono(0);
        let mut c = DashClient::new(DashClientConfig::new(
            Url::parse("http://dash.test/manifest.mpd").unwrap(),
            DashConfig {
                clock_policy: DashClockPolicy::PreferHost,
                ..crate::client::test_support::dash_config()
            },
            (crate::client::test_support::pull_limits())
                .with_max_queued_output_bytes(core::num::NonZeroUsize::MAX),
        ));
        let _ = c.poll(now);
        c.on_mpd(dynamic(
                r#"minimumUpdatePeriod="PT2S""#,
                &utc_element(
                    r#"<Period id="P0" start="PT0S"><AdaptationSet contentType="video" mimeType="video/mp4">
                   <SegmentTemplate timescale="1000" duration="2000" media="seg/$Number$.m4s"/>
                   <Representation id="V" bandwidth="1" codecs="avc1.4d400d"/></AdaptationSet></Period>"#,
                ),
            )
            .as_bytes(), now,)
        .unwrap();
        assert!(c.start_sampler(now, true));
        c.set_wall_clock(wall(), mono(1_000));
        let live = c.live.as_ref().expect("live");
        assert!(live.sampler.is_none(), "PreferHost takes the host clock");
        assert!(live.ready, "the ladder finished on the host clock");
    }

    #[test]
    fn on_mpd_unchanged_needs_an_in_flight_mpd_and_a_live_presentation() {
        let now = mono(0);
        let meta = ResponseMeta::new(mono(0), mono(10));
        let mut c = fresh(now, &single_period(true));
        assert_eq!(
            c.on_mpd_unchanged(&meta, now),
            Err(Error::MpdNotAwaited),
            "no MPD fetch is outstanding"
        );
        let mut static_c = DashClient::new(DashClientConfig::new(
            Url::parse("http://dash.test/manifest.mpd").unwrap(),
            crate::client::test_support::dash_config(),
            (crate::client::test_support::pull_limits())
                .with_max_queued_output_bytes(core::num::NonZeroUsize::MAX),
        ));
        let _ = static_c.poll(now);
        assert_eq!(
            static_c.on_mpd_unchanged(&meta, now),
            Err(Error::MpdNotAwaited),
            "a static presentation has no live state"
        );
    }

    #[test]
    fn can_activate_needs_a_known_period_start_for_a_dynamic_mpd() {
        let now = mono(0);
        let early = dynamic(
            r#"minimumUpdatePeriod="PT2S""#,
            r#"<Period id="A" start="PT0S"/><Period id="B"/>"#,
        );
        let c = fresh(now, &early);
        assert!(!c.can_activate(1), "Period B has no PeriodStart yet");
        assert!(!c.can_activate(2), "past the end");
        let known = dynamic(
            r#"minimumUpdatePeriod="PT2S""#,
            r#"<Period id="A" start="PT0S"/><Period id="B" start="PT4S"/>"#,
        );
        let c = fresh(now, &known);
        assert!(c.can_activate(1));
    }

    #[test]
    fn refresh_due_at_honours_each_slot_and_the_gates() {
        let now = mono(0);
        let mut c = fresh(now, &single_period(true));
        {
            let live = c.live.as_mut().expect("live");
            live.refresh.next_at = Some(mono(5_000));
            live.refresh.forced_at = Some(mono(3_000));
        }
        assert_eq!(c.refresh_due_at(), Some(mono(3_000)));
        {
            let live = c.live.as_mut().expect("live");
            live.refresh.forced_at = None;
        }
        assert_eq!(c.refresh_due_at(), Some(mono(5_000)));
        c.mpd_inflight = true;
        assert_eq!(c.refresh_due_at(), None, "an MPD fetch is outstanding");
        c.mpd_inflight = false;
        c.want_mpd = true;
        assert_eq!(c.refresh_due_at(), None, "an MPD fetch is already wanted");
        c.want_mpd = false;
        if let Some(live) = c.live.as_mut() {
            live.refresh.awaiting_retry = true;
        }
        assert_eq!(c.refresh_due_at(), None, "the caller is backing off");
        if let Some(live) = c.live.as_mut() {
            live.refresh.awaiting_retry = false;
        }
        assert_eq!(c.refresh_due_at(), Some(mono(5_000)));
    }

    #[test]
    fn refresh_is_never_due_when_the_period_cannot_grow() {
        let now = mono(0);
        let mut c = fresh(now, &single_period(false));
        if let Some(live) = c.live.as_mut() {
            live.refresh.next_at = Some(mono(1));
        }
        assert_eq!(
            c.refresh_due_at(),
            None,
            "a dynamic MPD without a minimumUpdatePeriod never refreshes"
        );
    }

    #[test]
    fn tick_keeps_a_sampler_that_does_not_gate_the_ladder() {
        let now = mono(10_000);
        let mut c = fresh(
            now,
            &dynamic(
                r#"minimumUpdatePeriod="PT2S""#,
                &utc_element(
                    r#"<Period id="P0" start="PT0S"><AdaptationSet contentType="video" mimeType="video/mp4">
                   <SegmentTemplate timescale="1000" duration="2000" media="seg/$Number$.m4s"/>
                   <Representation id="V" bandwidth="1" codecs="avc1.4d400d"/></AdaptationSet></Period>"#,
                ),
            ),
        );
        c.set_wall_clock(wall(), mono(0));
        assert!(
            c.start_sampler(mono(0), false),
            "a non-gating resync sampler starts"
        );
        if let Some(s) = c.live.as_mut().and_then(|l| l.sampler.as_mut()) {
            s.gating = false;
            s.wait_deadline = Some(mono(5_000));
        }
        c.tick(now);
        assert!(
            c.live.as_ref().and_then(|l| l.sampler.as_ref()).is_some(),
            "a non-gating sampler is not dropped by the gate timer"
        );
    }

    #[test]
    fn a_due_early_retry_with_no_request_on_record_queues_nothing() {
        let mut c = lane_client(10);
        let id = ResourceId::Segment {
            rep: crate::client::action::RepId(999),
            number: 1,
        };
        c.live.as_mut().expect("live").early.insert(
            id,
            Early {
                attempts: 1,
                retry_at: Some(mono(0)),
                since: None,
            },
        );
        c.queue.clear();
        c.tick(mono(10));
        assert!(
            c.queue.is_empty(),
            "an early entry whose request is gone is not requeued"
        );
    }

    #[test]
    fn the_fetch_instant_is_the_exchange_midpoint() {
        let now = mono(0);
        let mut c = DashClient::new(DashClientConfig::new(
            Url::parse("http://dash.test/manifest.mpd").unwrap(),
            crate::client::test_support::dash_config(),
            (crate::client::test_support::pull_limits())
                .with_max_queued_output_bytes(core::num::NonZeroUsize::MAX),
        ));
        c.set_wall_clock(wall(), mono(0));
        let _ = c.poll(now);
        let meta = ResponseMeta::new(mono(0), mono(4));
        c.on_mpd_with(single_period(true).as_bytes(), &meta, now)
            .unwrap();
        assert_eq!(
            c.live.as_ref().and_then(|l| l.fetch_utc_us),
            Some(i128::from(WALL_US) + 2),
            "the MPD FetchTime sits at sent + rtt/2"
        );
    }

    #[test]
    fn announce_clock_waits_until_the_ladder_is_ready() {
        let now = mono(0);
        let mut c = DashClient::new(DashClientConfig::new(
            Url::parse("http://dash.test/manifest.mpd").unwrap(),
            crate::client::test_support::dash_config(),
            (crate::client::test_support::pull_limits())
                .with_max_queued_output_bytes(core::num::NonZeroUsize::MAX),
        ));
        c.set_wall_clock(wall(), now);
        assert_eq!(c.clock.anchor().map(|a| a.source), Some(ClockSource::Host));
        let before = c
            .outputs
            .iter()
            .filter(|o| matches!(o, Output::ClockSynced { .. }))
            .count();
        assert_eq!(before, 0, "not ready yet");
        c.announce_clock();
        assert_eq!(
            c.outputs
                .iter()
                .filter(|o| matches!(o, Output::ClockSynced { .. }))
                .count(),
            0,
            "announcing again while not ready changes nothing"
        );
        c.live = Some(Live::new(now));
        c.announce_clock();
        assert_eq!(
            c.outputs
                .iter()
                .filter(|o| matches!(o, Output::ClockSynced { .. }))
                .count(),
            0,
            "a live presentation whose ladder has not finished announces nothing"
        );
    }

    #[test]
    fn request_resync_waits_until_the_ladder_is_ready() {
        let now = mono(0);
        let mut c = DashClient::new(DashClientConfig::new(
            Url::parse("http://dash.test/manifest.mpd").unwrap(),
            crate::client::test_support::dash_config(),
            (crate::client::test_support::pull_limits())
                .with_max_queued_output_bytes(core::num::NonZeroUsize::MAX),
        ));
        c.set_wall_clock(wall(), now);
        let mut l = Live::new(now);
        l.ready = false;
        c.live = Some(l);
        c.request_resync(now);
        assert_eq!(
            c.live.as_ref().and_then(|l| l.next_resync),
            None,
            "not ready: no resync is requested"
        );
        if let Some(l) = c.live.as_mut() {
            l.ready = true;
        }
        c.request_resync(now);
        assert_eq!(c.live.as_ref().and_then(|l| l.next_resync), Some(now));
    }

    #[test]
    fn an_exhausted_sampler_without_a_clock_is_fatal() {
        let now = mono(0);
        let mut c = DashClient::new(DashClientConfig::new(
            Url::parse("http://dash.test/manifest.mpd").unwrap(),
            crate::client::test_support::dash_config(),
            (crate::client::test_support::pull_limits())
                .with_max_queued_output_bytes(core::num::NonZeroUsize::MAX),
        ));
        c.live = Some(Live::new(now));
        c.sampler_exhausted(now);
        assert!(
            matches!(
                c.outputs.back(),
                Some(Output::Fatal(FatalKind::ClockUnavailable))
            ),
            "{:?}",
            c.outputs
        );
    }

    #[test]
    fn the_speculative_period_is_activated_at_index_len_minus_one() {
        let now = mono(0);
        let mut c = DashClient::new(DashClientConfig::new(
            Url::parse("http://dash.test/manifest.mpd").unwrap(),
            crate::client::test_support::dash_config(),
            (crate::client::test_support::pull_limits())
                .with_max_queued_output_bytes(core::num::NonZeroUsize::MAX),
        ));
        c.mpd = Some(
            Mpd::parse_with(
                single_period(true).as_bytes(),
                &test_harness::limits::dash(),
            )
            .expect("MPD parses"),
        );
        c.speculative_activate(now);
        assert_eq!(c.periods.len(), 1);
        assert_eq!(c.issue, 0, "the issue cursor is the last Period");
    }

    #[test]
    fn on_clock_ready_without_a_period_is_a_no_op() {
        let now = mono(0);
        let mut c = DashClient::new(DashClientConfig::new(
            Url::parse("http://dash.test/manifest.mpd").unwrap(),
            crate::client::test_support::dash_config(),
            (crate::client::test_support::pull_limits())
                .with_max_queued_output_bytes(core::num::NonZeroUsize::MAX),
        ));
        c.set_wall_clock(wall(), now);
        c.on_clock_ready(now);
        assert!(c.periods.is_empty());
    }

    #[test]
    fn on_clock_ready_keeps_the_deliver_cursor_within_the_periods() {
        let now = mono(0);
        let two = dynamic(
            r#"minimumUpdatePeriod="PT2S""#,
            r#"<Period id="A" start="PT0S"><AdaptationSet contentType="video" mimeType="video/mp4">
               <SegmentTemplate timescale="1000" duration="2000" media="a/$Number$.m4s"/>
               <Representation id="V" bandwidth="1" codecs="avc1.4d400d"/></AdaptationSet></Period>
               <Period id="B" start="PT30S"><AdaptationSet contentType="video" mimeType="video/mp4">
               <SegmentTemplate timescale="1000" duration="2000" media="b/$Number$.m4s"/>
               <Representation id="W" bandwidth="1" codecs="avc1.4d400d"/></AdaptationSet></Period>"#,
        );
        let mut c = DashClient::new(DashClientConfig::new(
            Url::parse("http://dash.test/manifest.mpd").unwrap(),
            DashConfig {
                clock_policy: DashClockPolicy::PreferHost,
                ..crate::client::test_support::dash_config()
            },
            (crate::client::test_support::pull_limits())
                .with_max_queued_output_bytes(core::num::NonZeroUsize::MAX),
        ));
        c.set_wall_clock(wall(), now);
        let _ = c.poll(now);
        c.on_mpd(two.as_bytes(), now).unwrap();
        c.periods.clear();
        c.issue = 0;
        c.rep_loc.clear();
        c.activate(0);
        assert_eq!(c.periods.len(), 1);
        if let Some(p) = c.periods.last_mut() {
            p.started = true;
        }
        c.deliver = 0;
        c.on_clock_ready(now);
        assert_eq!(c.deliver, 0, "a deliver cursor inside the runs is kept");
        c.deliver = 7;
        c.on_clock_ready(now);
        assert_eq!(c.deliver, c.periods.len() - 1);
    }

    #[test]
    fn abandoning_the_last_run_drops_its_bookkeeping() {
        let now = mono(0);
        let mut c = fresh(now, &single_period(true));
        assert_eq!(c.periods.len(), 1);
        assert!(!c.rep_loc.is_empty(), "the period registered its reps");
        assert!(!c.queue.is_empty(), "its init fetch is queued");
        let key = c
            .periods
            .first()
            .and_then(|p| p.lanes.first())
            .and_then(|l| l.reps.first())
            .map(|r| r.init_key.clone());
        if let Some(key) = key {
            c.inits.insert(
                key,
                crate::client::engine::InitEntry {
                    state: crate::client::engine::InitState::Ready,
                    bytes: None,
                    specs: Vec::new(),
                    skipped_reported: BTreeSet::new(),
                },
            );
        }
        c.abandon_last_run();
        assert!(c.periods.is_empty(), "the run is gone");
        assert!(
            c.rep_loc.is_empty(),
            "its representation locations are gone"
        );
        assert!(c.queue.is_empty(), "its queued fetches are gone");
        assert_eq!(
            c.inits
                .values()
                .filter(|e| e.state == crate::client::engine::InitState::Ready)
                .count(),
            1,
            "a Ready init the presentation no longer uses is kept"
        );
    }

    const SEC: i128 = 1_000_000;

    fn lane_client(tsb_s: u64) -> DashClient {
        fresh(
            mono(0),
            &dynamic(
                &format!(r#"minimumUpdatePeriod="PT2S" timeShiftBufferDepth="PT{tsb_s}S""#),
                r#"<Period id="P0" start="PT0S"><AdaptationSet contentType="video" mimeType="video/mp4">
                   <SegmentTemplate timescale="1000" duration="2000" initialization="seg/init.mp4" media="seg/$Number$.m4s"/>
                   <Representation id="V" bandwidth="1" codecs="avc1.4d400d"/></AdaptationSet></Period>"#,
            ),
        )
    }

    fn wall_us() -> i128 {
        i128::from(WALL_US)
    }

    fn set_issue(c: &mut DashClient, next_issue: u64, expired_run: u32) {
        let lane = &mut c.periods[0].lanes[0];
        let rep = lane.reps.last_mut().expect("a representation");
        rep.joined = true;
        rep.next_issue = next_issue;
        lane.expired_run = expired_run;
    }

    fn lane_state(c: &DashClient) -> (u64, bool, u32, Option<i128>, bool) {
        let lane = &c.periods[0].lanes[0];
        let rep = lane.reps.last().expect("a representation");
        (
            rep.next_issue,
            rep.joined,
            lane.expired_run,
            rep.last.map(|l| l.start().as_millis()),
            c.outputs
                .iter()
                .any(|o| matches!(o, Output::Notice(Notice::FellBehind))),
        )
    }

    #[test]
    fn a_segment_at_its_availability_instant_is_ready() {
        let mut c = lane_client(10);
        set_issue(&mut c, 3, 0);
        let from = wall_us() + 4 * 2 * SEC;
        let mut c1 = c;
        let ready = c1.live_lane_candidate(0, 0, from, mono(0));
        assert!(
            matches!(ready, Candidate::Ready(_)),
            "at the availability instant the segment is ready"
        );
        let waiting = c1.live_lane_candidate(0, 0, from - 1, mono(0));
        assert!(
            matches!(waiting, Candidate::Wait(a) if a == from),
            "one microsecond earlier it waits"
        );
    }

    #[test]
    fn a_segment_whose_window_ends_now_is_not_expired() {
        let mut c = lane_client(10);
        set_issue(&mut c, 3, 0);
        let until = wall_us() + (3 + 2) * 2 * SEC + 10 * SEC;
        let v = c.live_lane_candidate(0, 0, until, mono(0));
        assert!(
            matches!(v, Candidate::Ready(_)),
            "the window end itself is still inside"
        );
        assert!(!lane_state(&c).4, "no FellBehind at the boundary");
        let _ = c.live_lane_candidate(0, 0, until + 1, mono(0));
        assert!(lane_state(&c).4, "past the window end is a FellBehind");
    }

    #[test]
    fn a_lane_that_has_not_joined_waits_for_its_first_segment() {
        let mut c = lane_client(10);
        {
            let lane = &mut c.periods[0].lanes[0];
            let rep = lane.reps.last_mut().expect("a representation");
            rep.joined = false;
        }
        let from = wall_us() + 2 * SEC;
        let v = c.live_lane_candidate(0, 0, from - 1, mono(0));
        assert!(matches!(v, Candidate::Wait(a) if a == from));
        let v = c.live_lane_candidate(0, 0, from, mono(0));
        assert!(
            matches!(v, Candidate::Ready(_)),
            "at the first availability the join lands on the oldest segment"
        );
    }

    #[test]
    fn expiring_before_the_request_jumps_to_the_oldest_segment() {
        let mut c = lane_client(10);
        set_issue(&mut c, 0, 0);
        let utc = wall_us() + (3 + 2) * 2 * SEC + 10 * SEC;
        c.expire_before_request(0, 0, utc);
        let (next, joined, _, last, noticed) = lane_state(&c);
        assert_eq!(next, 3, "the lane jumps to the oldest segment in window");
        assert!(joined, "it keeps its join");
        assert_eq!(last, Some(4000), "the previous segment's media time");
        assert!(noticed);
    }

    #[test]
    fn expiring_exactly_at_the_next_segment_rejoins() {
        let mut c = lane_client(10);
        set_issue(&mut c, 3, 0);
        let utc = wall_us() + (3 + 2) * 2 * SEC + 10 * SEC;
        c.expire_before_request(0, 0, utc);
        let (next, joined, run, _, _) = lane_state(&c);
        assert_eq!(next, 0, "a lane that rejoins has no place");
        assert!(!joined, "nothing was skipped, so the lane rejoins");
        assert_eq!(run, 0);
    }

    #[test]
    fn three_expiries_in_a_row_rejoin_even_past_a_skippable_gap() {
        let mut c = lane_client(10);
        set_issue(&mut c, 0, 3);
        let utc = wall_us() + (3 + 2) * 2 * SEC + 10 * SEC;
        c.expire_before_request(0, 0, utc);
        let (next, joined, run, _, _) = lane_state(&c);
        assert_eq!(next, 0, "a rejoin does not jump");
        assert!(!joined);
        assert_eq!(run, 0);
    }

    #[test]
    fn two_expiries_in_a_row_still_jump() {
        let mut c = lane_client(10);
        set_issue(&mut c, 0, 1);
        let utc = wall_us() + (3 + 2) * 2 * SEC + 10 * SEC;
        c.expire_before_request(0, 0, utc);
        let (next, joined, run, _, _) = lane_state(&c);
        assert_eq!(next, 3, "two is below the rejoin run");
        assert!(joined);
        assert_eq!(run, 2);
    }

    fn seg_id(c: &DashClient) -> ResourceId {
        let rep = c.periods[0].lanes[0].reps.last().expect("a rep").id;
        ResourceId::Segment { rep, number: 1 }
    }

    #[test]
    fn an_expired_response_jumps_to_the_oldest_segment() {
        let mut c = lane_client(10);
        set_issue(&mut c, 0, 0);
        let id = seg_id(&c);
        let utc = wall_us() + (3 + 2) * 2 * SEC + 10 * SEC;
        let class = c.expired_segment(mono(0), id, utc);
        assert_eq!(class, FailureClass::Expired);
        let (next, joined, _, last, noticed) = lane_state(&c);
        assert_eq!(next, 3);
        assert!(joined);
        assert_eq!(last, Some(4000));
        assert!(noticed);
    }

    #[test]
    fn an_expired_response_behind_the_next_segment_changes_nothing() {
        let mut c = lane_client(10);
        set_issue(&mut c, 3, 0);
        let id = seg_id(&c);
        let utc = wall_us() + (3 + 2) * 2 * SEC + 10 * SEC;
        let class = c.expired_segment(mono(0), id, utc);
        assert_eq!(class, FailureClass::Expired);
        let (next, joined, _, last, _) = lane_state(&c);
        assert_eq!(next, 3, "the cursor is not moved backwards");
        assert!(joined, "nothing was skipped");
        assert_eq!(last, None, "no media time is recorded");
        assert!(
            c.periods[0].lanes[0].queue.is_empty(),
            "no gap marker is queued"
        );
    }

    #[test]
    fn an_expired_response_past_the_next_segment_but_rejoining_does_not_skip() {
        let mut c = lane_client(10);
        set_issue(&mut c, 5, 2);
        let id = seg_id(&c);
        let utc = wall_us() + (3 + 2) * 2 * SEC + 10 * SEC;
        let class = c.expired_segment(mono(0), id, utc);
        assert_eq!(class, FailureClass::Expired);
        let (next, joined, run, last, _) = lane_state(&c);
        assert_eq!(next, 0, "a lane that rejoins has no place");
        assert!(!joined, "the lane rejoins");
        assert_eq!(run, 0);
        assert_eq!(last, None);
    }

    #[test]
    fn a_run_of_expired_responses_rejoins_the_live_edge() {
        let mut c = lane_client(10);
        set_issue(&mut c, 0, 2);
        let id = seg_id(&c);
        let utc = wall_us() + (3 + 2) * 2 * SEC + 10 * SEC;
        let class = c.expired_segment(mono(0), id, utc);
        assert_eq!(class, FailureClass::Expired);
        let (next, joined, run, _, _) = lane_state(&c);
        assert_eq!(next, 0, "a rejoin does not jump");
        assert!(!joined);
        assert_eq!(run, 0);
    }

    fn request_at(c: &mut DashClient, from: jiff::Timestamp, until: jiff::Timestamp) -> ResourceId {
        let id = seg_id(c);
        let rep = id.rep();
        c.reqs.insert(
            id,
            crate::client::engine::ReqInfo {
                rep,
                reference: String::new(),
                range: None,
                kind: crate::client::engine::ReqKind::Segment,
                avail_from: Some(from),
                avail_until: Some(until),
                segment: None,
                end_us: None,
            },
        );
        id
    }

    fn ts(us: i128) -> jiff::Timestamp {
        jiff::Timestamp::from_microsecond(i64::try_from(us).unwrap()).unwrap()
    }

    #[test]
    fn a_404_at_the_window_end_is_still_counted_not_expired() {
        let mut c = lane_client(10);
        let id = request_at(&mut c, ts(wall_us() - SEC), ts(wall_us()));
        let class = c
            .live_segment_failure(mono(0), id, Failure::Status(404))
            .unwrap();
        assert!(
            matches!(
                class,
                FailureClass::Retry {
                    kind: FailureKind::Missing,
                    ..
                }
            ),
            "the window end itself has not passed: {class:?}"
        );
    }

    #[test]
    fn a_404_exactly_at_the_end_of_the_grace_is_counted_not_early() {
        let mut c = lane_client(10);
        let id = request_at(&mut c, ts(wall_us() - SEC), ts(wall_us() + 10 * SEC));
        let class = c
            .live_segment_failure(mono(0), id, Failure::Status(404))
            .unwrap();
        assert!(
            matches!(
                class,
                FailureClass::Retry {
                    kind: FailureKind::Missing,
                    ..
                }
            ),
            "the grace has run out: {class:?}"
        );
    }

    fn two_lane_mpd(publish: &str) -> String {
        format!(
            r#"<?xml version="1.0"?><MPD xmlns="{NS}" type="dynamic" availabilityStartTime="2026-01-01T00:00:00Z" publishTime="2026-01-01T00:00:{publish}Z" minimumUpdatePeriod="PT2S" minBufferTime="PT2S"><Period id="P0" start="PT0S"><AdaptationSet id="0" contentType="video" mimeType="video/mp4"><SegmentTemplate timescale="1000" duration="2000" initialization="v-init.mp4" media="v-$Number$.m4s"/><Representation id="V" bandwidth="2" codecs="avc1.4d400d"/></AdaptationSet><AdaptationSet id="1" contentType="audio" mimeType="audio/mp4" lang="en"><SegmentTemplate timescale="1000" duration="2000" initialization="a-init.mp4" media="a-$Number$.m4s"/><Representation id="A" bandwidth="1" codecs="mp4a.40.2"/></AdaptationSet></Period></MPD>"#
        )
    }

    #[test]
    fn a_refresh_keeps_the_audio_rendition_as_the_chosen_one() {
        let mut c = fresh(mono(0), &two_lane_mpd("00"));
        let new_text = two_lane_mpd("01");
        let new = Mpd::parse_with(new_text.as_bytes(), &test_harness::limits::dash())
            .expect("the refreshed MPD parses");
        let meta = ResponseMeta::new(mono(0), mono(10));
        c.refresh_mpd(mono(1_000), new, new_text.as_bytes(), &meta);
        let m = c.manifest(0);
        assert_eq!(
            m.chosen_audio,
            Some(0),
            "audio is still the chosen rendition"
        );
        assert_eq!(
            m.variants[0].audio_group.as_deref(),
            Some("1"),
            "the audio group on the video variant names the audio set"
        );
    }

    #[test]
    fn a_closed_period_stays_open_for_the_grace_after_its_end() {
        let text = format!(
            r#"<?xml version="1.0"?><MPD xmlns="{NS}" type="dynamic" availabilityStartTime="2026-01-01T00:00:00Z" minimumUpdatePeriod="PT2S" maxSegmentDuration="PT2S" minBufferTime="PT2S"><Period id="P0" start="PT0S" duration="PT10S"><AdaptationSet contentType="video" mimeType="video/mp4"><SegmentTemplate timescale="1000" initialization="seg/init.mp4" media="seg/$Time$.m4s"><SegmentTimeline><S t="0" d="2000" r="1"/></SegmentTimeline></SegmentTemplate><Representation id="V" bandwidth="1" codecs="avc1.4d400d"/></AdaptationSet></Period></MPD>"#
        );
        let mut c = DashClient::new(DashClientConfig::new(
            Url::parse("http://dash.test/manifest.mpd").unwrap(),
            DashConfig {
                clock_policy: DashClockPolicy::PreferHost,
                ..crate::client::test_support::dash_config()
            },
            (crate::client::test_support::pull_limits())
                .with_max_queued_output_bytes(core::num::NonZeroUsize::MAX),
        ));
        let at = |us: i64| jiff::Timestamp::from_microsecond(WALL_US + us).unwrap();
        c.set_wall_clock(at(13_000_000), mono(0));
        let _ = c.poll(mono(0));
        c.on_mpd(text.as_bytes(), mono(0)).unwrap();
        c.periods.clear();
        c.issue = 0;
        c.rep_loc.clear();
        c.activate(0);
        assert!(c.live_open());
        c.set_wall_clock(at(14_000_000), mono(1_000));
        assert!(
            c.period_open(0, mono(999)),
            "one microsecond inside the grace"
        );
        assert!(
            !c.period_open(0, mono(1_000)),
            "the grace (4 s) after a 10 s Period is over"
        );
    }

    #[test]
    fn retry_mpd_does_not_set_the_want_flag_while_a_fetch_is_in_flight() {
        let now = mono(0);
        let mut c = fresh(now, &single_period(true));
        c.mpd_inflight = true;
        if let Some(live) = c.live.as_mut() {
            live.refresh.awaiting_retry = true;
        }
        c.retry_mpd(now);
        assert!(!c.want_mpd, "the in-flight MPD already answers the retry");
    }

    #[test]
    fn a_dynamic_mpd_without_low_latency_gets_no_notice() {
        let now = mono(0);
        let c = fresh(now, &single_period(true));
        assert_eq!(
            c.outputs
                .iter()
                .filter(|o| matches!(o, Output::Notice(Notice::LowLatencyIgnored)))
                .count(),
            0,
            "no availabilityTimeOffset means no low-latency notice"
        );
        let ll = dynamic(
            r#"minimumUpdatePeriod="PT2S""#,
            r#"<BaseURL availabilityTimeOffset="1.0">http://dash.test/live/</BaseURL><Period id="P0" start="PT0S"><AdaptationSet contentType="video" mimeType="video/mp4">
               <SegmentTemplate timescale="1000" duration="2000" initialization="seg/init.mp4" media="seg/$Number$.m4s"/>
               <Representation id="V" bandwidth="1" codecs="avc1.4d400d"/></AdaptationSet></Period>"#,
        );
        let c = fresh(now, &ll);
        assert_eq!(
            c.outputs
                .iter()
                .filter(|o| matches!(o, Output::Notice(Notice::LowLatencyIgnored)))
                .count(),
            1,
            "a low-latency MPD is noticed once"
        );
    }

    #[test]
    fn fill_queue_with_no_period_returns_instead_of_indexing() {
        let now = mono(0);
        let mut c = fresh(now, &single_period(true));
        c.periods.clear();
        c.issue = 0;
        c.rep_loc.clear();
        c.queue.clear();
        c.fill_queue(now);
        assert!(c.queue.is_empty());
    }

    #[test]
    fn two_lanes_with_equal_starts_issue_the_first_lane_first() {
        let text = format!(
            r#"<?xml version="1.0"?><MPD xmlns="{NS}" type="static" mediaPresentationDuration="PT4S" minBufferTime="PT2S"><Period id="P0" start="PT0S"><AdaptationSet id="0" contentType="video" mimeType="video/mp4"><SegmentTemplate timescale="1000" duration="2000" initialization="v-init.mp4" media="v-$Number$.m4s"/><Representation id="V" bandwidth="2" codecs="avc1.4d400d"/></AdaptationSet><AdaptationSet id="1" contentType="audio" mimeType="audio/mp4" lang="en"><SegmentTemplate timescale="1000" duration="2000" initialization="a-init.mp4" media="a-$Number$.m4s"/><Representation id="A" bandwidth="1" codecs="mp4a.40.2"/></AdaptationSet></Period></MPD>"#
        );
        let now = mono(0);
        let mut c = fresh(now, &text);
        c.queue.clear();
        for lane in &mut c.periods[0].lanes {
            lane.queue.clear();
            for rep in &mut lane.reps {
                rep.next_issue = 0;
            }
        }
        c.periods[0].issue_done = false;
        c.fill_queue(now);
        let video = c.periods[0].lanes[0].reps.last().map(|r| r.id);
        let first = c.queue.front().copied();
        assert!(first.is_some(), "the fill issues at least one segment");
        assert_eq!(
            first.map(|id| id.rep()),
            video,
            "an equal start keeps the first lane's order"
        );
    }

    #[test]
    fn on_clock_ready_does_not_retarget_a_period_that_has_started() {
        let now = mono(0);
        let two = dynamic(
            r#"minimumUpdatePeriod="PT2S""#,
            r#"<Period id="A" start="PT0S"><AdaptationSet contentType="video" mimeType="video/mp4">
               <SegmentTemplate timescale="1000" duration="2000" media="a/$Number$.m4s"/>
               <Representation id="V" bandwidth="1" codecs="avc1.4d400d"/></AdaptationSet></Period>
               <Period id="B" start="PT30S"><AdaptationSet contentType="video" mimeType="video/mp4">
               <SegmentTemplate timescale="1000" duration="2000" media="b/$Number$.m4s"/>
               <Representation id="W" bandwidth="1" codecs="avc1.4d400d"/></AdaptationSet></Period>"#,
        );
        let mut c = DashClient::new(DashClientConfig::new(
            Url::parse("http://dash.test/manifest.mpd").unwrap(),
            DashConfig {
                clock_policy: DashClockPolicy::PreferHost,
                live_delay: Some(Duration::ZERO),
                ..crate::client::test_support::dash_config()
            },
            (crate::client::test_support::pull_limits())
                .with_max_queued_output_bytes(core::num::NonZeroUsize::MAX),
        ));
        c.set_wall_clock(wall(), now);
        let _ = c.poll(now);
        c.on_mpd(two.as_bytes(), now).unwrap();
        c.periods.clear();
        c.issue = 0;
        c.rep_loc.clear();
        c.activate(0);
        if let Some(p) = c.periods.last_mut() {
            p.started = true;
        }
        c.set_wall_clock(
            jiff::Timestamp::from_microsecond(WALL_US + 40 * 1_000_000).unwrap(),
            mono(1_000),
        );
        c.on_clock_ready(mono(1_000));
        assert_eq!(
            c.periods.last().map(|p| p.index),
            Some(0),
            "a started Period is not abandoned"
        );
    }

    #[test]
    fn on_clock_ready_retargets_a_period_that_has_not_started() {
        let now = mono(0);
        let two = dynamic(
            r#"minimumUpdatePeriod="PT2S""#,
            r#"<Period id="A" start="PT0S"><AdaptationSet contentType="video" mimeType="video/mp4">
               <SegmentTemplate timescale="1000" duration="2000" media="a/$Number$.m4s"/>
               <Representation id="V" bandwidth="1" codecs="avc1.4d400d"/></AdaptationSet></Period>
               <Period id="B" start="PT30S"><AdaptationSet contentType="video" mimeType="video/mp4">
               <SegmentTemplate timescale="1000" duration="2000" media="b/$Number$.m4s"/>
               <Representation id="W" bandwidth="1" codecs="avc1.4d400d"/></AdaptationSet></Period>"#,
        );
        let mut c = DashClient::new(DashClientConfig::new(
            Url::parse("http://dash.test/manifest.mpd").unwrap(),
            DashConfig {
                clock_policy: DashClockPolicy::PreferHost,
                live_delay: Some(Duration::ZERO),
                ..crate::client::test_support::dash_config()
            },
            (crate::client::test_support::pull_limits())
                .with_max_queued_output_bytes(core::num::NonZeroUsize::MAX),
        ));
        c.set_wall_clock(wall(), now);
        let _ = c.poll(now);
        c.on_mpd(two.as_bytes(), now).unwrap();
        c.periods.clear();
        c.issue = 0;
        c.rep_loc.clear();
        c.activate(0);
        assert_eq!(c.periods.last().map(|p| p.index), Some(0));
        c.set_wall_clock(
            jiff::Timestamp::from_microsecond(WALL_US + 40 * 1_000_000).unwrap(),
            mono(1_000),
        );
        c.on_clock_ready(mono(1_000));
        assert_eq!(
            c.periods.last().map(|p| p.index),
            Some(1),
            "the join moves to the Period that contains the live edge"
        );
    }
}
