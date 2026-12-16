//! Alternative MPD events: the reference processing model of ISO/IEC
//! 23009-1:2026 clause 5.16.2 for Insertion (5.16.3) and Replacement
//! (5.16.4) events, as a sans-IO scheduler.
//!
//! **Spec:** 5.16.2.1 Table 57 (variables), 5.16.2.2.2 Table 58 (event
//! table `T`, execution queue `QE`, `alt_client.E`), 5.16.2.2.3 (queue
//! reset), 5.16.2.2.4 (on-receive), 5.16.2.2.5 (playhead-triggered
//! processing), 5.16.2.2.6 (execution), 5.16.2.2.7 (playhead reset and
//! no-jump events), 5.16.5 Table 63; Annex I.4.2 Table I.5 for the
//! `execution-delta`, `expected-duration` and `execution-count` states.
//! Verbatim text: `private/specs-verified/dash/23009-1-2026/05-16-alternative-media-presentations.md`.
//!
//! [`crate::client::DashClient`] drives the model: it feeds the events
//! each MPD carries, fetches the alternative MPDs the model says are due,
//! executes the event at the playhead and returns to the main presentation
//! at the resumption time. The public surface here is [`AltKind`], which
//! [`crate::client::Output::AlternativeStarted`] reports. All times are media
//! times of the main presentation, relative to the start of the Period that
//! carries the event.
//!
//! Readings the code takes:
//!
//! * An event executes when the playhead enters its active interval
//!   (5.16.2.2.1: a join, a seek, or reaching PRT). The resumption time RT
//!   can lie inside the interval of the event just played (always for an
//!   insertion) or of an event around it; returning there is not an entry,
//!   so each event executed in the current traversal of its interval stays
//!   out of the queue until the playhead leaves the interval or seeks.
//! * A replacement without `@returnOffset` resumes at `PRTA + APDA`, as
//!   Table 62 (`@returnOffset`, with its NOTE 1: the playhead of the main
//!   presentation when the alternative ended), the 5.16.4 introduction and
//!   G.29.1 say. Table 57's `@clip` line (`PRT + APDA`) disagrees with all
//!   three and would rewind a late execution by `PRTA - PRT`; it is not
//!   followed (recorded in `docs/dash-runtime/DESIGN.md` section 14).
//! * An absent `Event@duration` makes the event active until the end of its
//!   Period (5.16.3, 5.16.4); the caller passes that end, `None` when the
//!   Period is open-ended.
//! * `@maxDuration` absent is infinity (Table 63), so `APDmax` is
//!   `Option<Duration>` with `None` unbounded; a live alternative
//!   presentation has no APD either, and its `APDA` is then `APDmax`.
//! * The client holds the main presentation at PRT while the event's
//!   alternative MPD is being resolved, so an active event that is not
//!   resolved yet waits (5.16.2.2.6 lets resolution run up to PRTA, and
//!   PRTA is when the switch happens); a failed resolution drops it.
//! * Execution counts as successful when the switch is made; a failed
//!   start takes the count back (5.16.2.2.6 NOTE 3).
//! * `execution-delta` is written in seconds with up to six decimals.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::time::Duration;

use broadcast_core::impl_spec_display;
use broadcast_dash::{EventPayload, EventStatus, EventStream, StreamEvent};

/// 5.16.3: the Insertion event scheme.
pub(crate) const SCHEME_INSERT: &str = "urn:mpeg:dash:event:alternativeMPD:insert:2025";
/// 5.16.4: the Replacement event scheme.
pub(crate) const SCHEME_REPLACE: &str = "urn:mpeg:dash:event:alternativeMPD:replace:2025";
/// ISO/IEC 23009-1:2026 §5.16.5 Table 63: `@earliestResolutionTimeOffset`
/// defaults to 60 seconds.
pub(crate) const DEFAULT_EARLIEST_RESOLUTION: Duration = Duration::from_secs(60);
/// Annex I.4.2 prefix of the client state identifiers.
pub(crate) const STATE_PREFIX: &str = "urn:mpeg:dash:state:";
const STATE_EXECUTION_DELTA: &str = "execution-delta#";
const STATE_EXPECTED_DURATION: &str = "expected-duration#";
const STATE_EXECUTION_COUNT: &str = "execution-count#";
/// Table I.5: the value of an unknown `execution-delta`.
const UNKNOWN_DELTA: &str = "0";
/// Table I.5: the value of an unknown `expected-duration` or `execution-count`.
const UNKNOWN: &str = "-1";
const NANOS_PER_SECOND: u128 = 1_000_000_000;
const MICROS_PER_SECOND: u64 = 1_000_000;
const DELTA_DECIMALS: usize = 6;
/// Table 63 `@noJump` values.
const NO_JUMP_ALL: i64 = 1;
const NO_JUMP_LATEST: i64 = 2;

/// Which Alternative MPD scheme an event belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum AltKind {
    /// Insertion (5.16.3): the main presentation is time-shifted.
    Insert,
    /// Replacement (5.16.4): the main presentation's time runs on unseen.
    Replace,
}

impl AltKind {
    /// Stable label.
    #[must_use]
    pub fn name(&self) -> &'static str {
        match self {
            Self::Insert => "insert",
            Self::Replace => "replace",
        }
    }
}
impl_spec_display!(AltKind);

/// Why an event of an Alternative MPD scheme cannot be scheduled.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub(crate) enum AltEventError {
    /// `Event@id` is required (5.16.3, 5.16.4).
    #[error("Alternative MPD event without @id")]
    MissingId,
    /// The event carries no `InsertPresentation`/`ReplacePresentation` of
    /// its scheme.
    #[error("Alternative MPD event without its presentation element")]
    MissingPresentation,
}

/// One Alternative MPD event, its Table 57 and Table 58 inputs.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub(crate) struct AltEvent {
    /// `Event@id`.
    pub id: u64,
    /// The scheme.
    pub kind: AltKind,
    /// `@uri`: the alternative MPD, possibly with MPD anchors (C.4).
    pub uri: String,
    /// PRT.
    pub prt: Duration,
    /// EAP; `None` when the event is active to an open-ended Period's end.
    pub eap: Option<Duration>,
    /// ERT.
    pub ert: Duration,
    /// APDmax; `None` is infinity.
    pub apd_max: Option<Duration>,
    /// `@clip` (replacement; default true).
    pub clip: bool,
    /// `@returnOffset` (replacement).
    pub return_offset: Option<Duration>,
    /// `@startWithOffset` (replacement; default false).
    pub start_with_offset: bool,
    /// `@executeOnce` (default false).
    pub execute_once: bool,
    /// `@noJump` (default 0).
    pub no_jump: i64,
}

fn ticks(value: u64, timescale: u32) -> Duration {
    let nanos = u128::from(value) * NANOS_PER_SECOND / u128::from(timescale.max(1));
    Duration::from_nanos(u64::try_from(nanos).unwrap_or(u64::MAX))
}

impl AltEvent {
    /// The Alternative MPD event `event` of `stream`, or `None` for an event
    /// of another scheme. `period_end` is the end of the Period, relative to
    /// its start, when known.
    ///
    /// # Errors
    /// [`AltEventError`] for an event of an Alternative MPD scheme that lacks
    /// its `@id` or its presentation element.
    pub fn from_mpd(
        stream: &EventStream,
        event: &StreamEvent,
        period_end: Option<Duration>,
    ) -> Option<Result<Self, AltEventError>> {
        let kind = match stream.scheme_id_uri.as_str() {
            SCHEME_INSERT => AltKind::Insert,
            SCHEME_REPLACE => AltKind::Replace,
            _ => return None,
        };
        Some(Self::build(stream, event, period_end, kind))
    }

    fn build(
        stream: &EventStream,
        event: &StreamEvent,
        period_end: Option<Duration>,
        kind: AltKind,
    ) -> Result<Self, AltEventError> {
        let id = event.id.ok_or(AltEventError::MissingId)?;
        let (alt, replace) = match (&event.payload, kind) {
            (Some(EventPayload::InsertPresentation(a)), AltKind::Insert) => (a, None),
            (Some(EventPayload::ReplacePresentation(r)), AltKind::Replace) => {
                (&r.alternative, Some(r))
            }
            _ => return Err(AltEventError::MissingPresentation),
        };
        let ts = stream.timescale.map_or(1, |t| t.get());
        let pto = stream.presentation_time_offset.unwrap_or(0);
        let prt = ticks(event.presentation_time.saturating_sub(pto), ts);
        let eap = match event.duration {
            Some(d) => Some(prt.saturating_add(ticks(d, ts))),
            None => period_end,
        };
        let eap = match (eap, period_end) {
            (Some(e), Some(end)) => Some(e.min(end)),
            (e, _) => e,
        };
        let ert_offset = alt
            .earliest_resolution_time_offset
            .map_or(DEFAULT_EARLIEST_RESOLUTION, |o| ticks(o, ts));
        Ok(Self {
            id,
            kind,
            uri: alt.uri.clone(),
            prt,
            eap,
            ert: prt.saturating_sub(ert_offset),
            apd_max: alt.max_duration.map(|d| ticks(d, ts)),
            clip: replace.and_then(|r| r.clip).unwrap_or(true),
            return_offset: replace.and_then(|r| r.return_offset).map(|o| ticks(o, ts)),
            start_with_offset: replace.and_then(|r| r.start_with_offset).unwrap_or(false),
            execute_once: alt.execute_once.unwrap_or(false),
            no_jump: alt.no_jump.unwrap_or(0),
        })
    }

    fn active_at(&self, php: Duration) -> bool {
        self.prt <= php && self.eap.is_none_or(|e| php < e)
    }

    fn before_end(&self, php: Duration) -> bool {
        self.eap.is_none_or(|e| php < e)
    }
}

/// The time-shift buffer of a live main presentation (Table 57 TSBS and
/// PHPLE), to which a replacement's resumption time is clipped (5.16.4).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub(crate) struct LiveWindow {
    /// TSBS: the earliest available media time.
    pub start: Duration,
    /// PHPLE: the live edge.
    pub live_edge: Duration,
}

impl LiveWindow {
    /// A window from `start` to `live_edge`.
    #[must_use]
    pub fn new(start: Duration, live_edge: Duration) -> Self {
        Self { start, live_edge }
    }
}

/// What the host does next.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub(crate) enum AltStep {
    /// Switch to the alternative presentation (5.16.2.2.6).
    Execute {
        /// `Event@id`.
        id: u64,
        /// The scheme.
        kind: AltKind,
        /// The alternative MPD.
        uri: String,
        /// PRTA, Period-relative.
        prta: Duration,
        /// ASO: where in the alternative presentation playback starts.
        start_offset: Duration,
        /// APDA; `None` while unbounded.
        duration: Option<Duration>,
    },
    /// Leave the alternative presentation and play the main one from `at`
    /// (RT, 5.16.2.2.5 step 1).
    Resume {
        /// `Event@id`.
        id: u64,
        /// RT, clipped to the live window.
        at: Duration,
    },
}

impl AltStep {
    /// Stable label.
    #[must_use]
    pub fn name(&self) -> &'static str {
        match self {
            Self::Execute { .. } => "execute",
            Self::Resume { .. } => "resume",
        }
    }
}
impl_spec_display!(AltStep);

#[derive(Debug, Clone, PartialEq, Eq)]
struct Entry {
    event: AltEvent,
    count: u32,
    resolved: bool,
    apd: Option<Duration>,
    prta: Option<Duration>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Playing {
    event: AltEvent,
    prta: Duration,
    apda: Option<Duration>,
    apd: Option<Duration>,
    /// A no-jump execution resumes at the seek target.
    resume_at: Option<Duration>,
}

/// The 5.16.2 processing model of one Alternative MPD event stream.
#[derive(Debug, Clone, Default)]
pub(crate) struct AltScheduler {
    table: BTreeMap<u64, Entry>,
    queue: Vec<u64>,
    playing: Option<Playing>,
    seeking: Option<Duration>,
    /// Events executed during the current traversal of their active
    /// interval: a return into the interval is not an entry (5.16.2.2.1).
    entered: BTreeSet<u64>,
    /// No-jump events a forward seek skipped, to execute in order once
    /// resolved (5.16.2.2.7).
    pending_no_jump: VecDeque<u64>,
    /// Where the seek that skipped `pending_no_jump` landed.
    seek_target: Duration,
    /// The playhead of the last queue rebuild. New events at that same
    /// playhead are inserted in order instead of rebuilding the queue for
    /// every event of one MPD (5.16.2.2.3).
    last_queue_php: Option<Duration>,
}

fn apda(event: &AltEvent, apd: Option<Duration>, prta: Duration) -> Option<Duration> {
    let late = prta.saturating_sub(event.prt);
    let min = |a: Option<Duration>, b: Option<Duration>| match (a, b) {
        (Some(x), Some(y)) => Some(x.min(y)),
        (x, None) | (None, x) => x,
    };
    match event.kind {
        AltKind::Insert => min(apd, event.apd_max),
        AltKind::Replace => {
            let aso = if event.start_with_offset {
                late
            } else {
                Duration::ZERO
            };
            let adj = if event.clip {
                event.apd_max.map(|m| m.saturating_sub(late))
            } else {
                event.apd_max
            };
            min(apd.map(|a| a.saturating_sub(aso)), adj)
        }
    }
}

fn resumption(
    event: &AltEvent,
    prta: Duration,
    apda: Duration,
    window: Option<LiveWindow>,
) -> Duration {
    let rt = match (event.kind, event.return_offset) {
        (AltKind::Insert, _) => prta,
        (AltKind::Replace, Some(ro)) => event.prt.saturating_add(ro),
        (AltKind::Replace, None) => prta.saturating_add(apda),
    };
    match (event.kind, window) {
        (AltKind::Replace, Some(w)) => rt.clamp(w.start, w.live_edge.max(w.start)),
        _ => rt,
    }
}

fn seconds(d: Duration) -> String {
    let micros = d.as_micros() % u128::from(MICROS_PER_SECOND);
    let text = format!("{}.{micros:0width$}", d.as_secs(), width = DELTA_DECIMALS);
    text.trim_end_matches('0').trim_end_matches('.').to_owned()
}

impl AltScheduler {
    /// 5.16.2.2.3: rebuild the queue from the table at `php`.
    fn reset_queue(&mut self, php: Duration) {
        let mut ids: Vec<(Duration, u64)> = self
            .table
            .values()
            .filter(|e| e.event.before_end(php))
            .filter(|e| !e.event.execute_once || e.count == 0)
            .filter(|e| !self.entered.contains(&e.event.id))
            .map(|e| (e.event.prt, e.event.id))
            .collect();
        ids.sort_unstable();
        self.queue = ids.into_iter().map(|(_, id)| id).collect();
        self.last_queue_php = Some(php);
    }

    fn queueable(&self, id: u64, php: Duration) -> bool {
        self.table.get(&id).is_some_and(|e| {
            e.event.before_end(php)
                && (!e.event.execute_once || e.count == 0)
                && !self.entered.contains(&id)
        })
    }

    fn insert_queued(&mut self, id: u64, php: Duration) {
        if !self.queueable(id, php) {
            return;
        }
        let prt = self.table.get(&id).map(|e| e.event.prt).unwrap_or_default();
        let at = self.queue.partition_point(|q| {
            self.table
                .get(q)
                .is_some_and(|e| (e.event.prt, *q) < (prt, id))
        });
        self.queue.insert(at, id);
    }

    /// Drop events no longer named by the MPD, except one still playing.
    pub(crate) fn prune(&mut self, keep: &BTreeSet<u64>, playing: Option<u64>) {
        self.table
            .retain(|id, _| keep.contains(id) || playing == Some(*id));
        self.entered.retain(|id| self.table.contains_key(id));
        self.queue.retain(|id| self.table.contains_key(id));
        self.pending_no_jump
            .retain(|id| self.table.contains_key(id));
    }

    #[must_use]
    pub(crate) fn table_len(&self) -> usize {
        self.table.len()
    }

    /// 5.16.2.2.4: an event arrived in an MPD (or an update of it) at
    /// playhead `php`. A known event changes only when `status` is
    /// `update`; the playing presentation takes the new APDA and RT only.
    pub fn on_receive(&mut self, event: AltEvent, status: Option<EventStatus>, php: Duration) {
        let id = event.id;
        let inserted = match self.table.get_mut(&id) {
            None => {
                self.table.insert(
                    id,
                    Entry {
                        event,
                        count: 0,
                        resolved: false,
                        apd: None,
                        prta: None,
                    },
                );
                true
            }
            Some(old) if status == Some(EventStatus::Update) && old.event != event => {
                if old.event.uri != event.uri {
                    old.resolved = false;
                    old.apd = None;
                }
                old.event = event.clone();
                if let Some(p) = self.playing.as_mut().filter(|p| p.event.id == id) {
                    let keep = (p.event.uri.clone(), p.event.prt);
                    p.event = event;
                    (p.event.uri, p.event.prt) = keep;
                    p.apda = apda(&p.event, p.apd, p.prta);
                }
                false
            }
            Some(_) => return,
        };
        if inserted && self.last_queue_php == Some(php) {
            self.insert_queued(id, php);
        } else {
            self.reset_queue(php);
        }
    }

    /// The events whose alternative MPD should be fetched now: queued,
    /// unresolved, with `ERT <= php < PRT` (5.16.2.2.6), or active and
    /// unresolved (a late join), as `(id, uri)`.
    #[must_use]
    pub fn due_resolutions(&self, php: Duration) -> Vec<(u64, String)> {
        let skipped = self
            .pending_no_jump
            .iter()
            .filter_map(|id| self.table.get(id))
            .filter(|e| !e.resolved);
        let queued = self
            .queue
            .iter()
            .filter_map(|id| self.table.get(id))
            .filter(|e| !e.resolved && e.event.ert <= php && e.event.before_end(php));
        skipped
            .chain(queued)
            .map(|e| (e.event.id, e.event.uri.clone()))
            .collect()
    }

    /// The alternative MPD of `id` resolved; `apd` is its duration APD
    /// (C.4 anchors applied by the host), `None` for a live presentation.
    pub fn on_resolved(&mut self, id: u64, apd: Option<Duration>) {
        if let Some(e) = self.table.get_mut(&id) {
            e.resolved = true;
            e.apd = apd;
        }
    }

    /// The alternative MPD of `id` must be fetched again before its next
    /// execution (5.16.2.2.6: it is resolved at each execution).
    pub fn forget_resolution(&mut self, id: u64) {
        if let Some(e) = self.table.get_mut(&id) {
            e.resolved = false;
            e.apd = None;
        }
    }

    /// The alternative MPD of `id` could not be fetched or is invalid: the
    /// event leaves the queue (5.16.2.2.1 step 2).
    pub fn on_resolution_failed(&mut self, id: u64) {
        self.queue.retain(|q| *q != id);
        self.pending_no_jump.retain(|q| *q != id);
    }

    /// The host could not start the presentation of the last
    /// [`AltStep::Execute`]: the count is taken back and the main
    /// presentation continues (5.16.2.2.6).
    pub fn on_start_failed(&mut self, id: u64) {
        if self.playing.as_ref().is_some_and(|p| p.event.id == id) {
            self.playing = None;
            if let Some(e) = self.table.get_mut(&id) {
                e.count = e.count.saturating_sub(1);
            }
        }
    }

    /// PRT of the first queued event.
    #[must_use]
    pub fn next_prt(&self) -> Option<Duration> {
        if !self.pending_no_jump.is_empty() {
            return Some(Duration::ZERO);
        }
        self.queue
            .first()
            .and_then(|id| self.table.get(id))
            .map(|e| e.event.prt)
    }

    /// Whether skipped no-jump events wait to run.
    #[must_use]
    pub fn has_pending_no_jump(&self) -> bool {
        !self.pending_no_jump.is_empty()
    }

    /// `@uri` of event `id`.
    #[must_use]
    pub fn uri_of(&self, id: u64) -> Option<&str> {
        self.table.get(&id).map(|e| e.event.uri.as_str())
    }

    /// `Event@id` of the first queued event.
    #[must_use]
    pub fn next_id(&self) -> Option<u64> {
        self.pending_no_jump
            .front()
            .or_else(|| self.queue.first())
            .copied()
    }

    /// 5.16.2.2.5 step 2: the main playhead moved to `php`.
    pub fn on_playhead(&mut self, php: Duration) -> Option<AltStep> {
        if self.playing.is_some() || self.seeking.is_some() {
            return None;
        }
        let table = &self.table;
        self.entered
            .retain(|id| table.get(id).is_some_and(|e| e.event.before_end(php)));
        while let Some(&id) = self.pending_no_jump.front() {
            if !self.table.get(&id).is_some_and(|e| e.resolved) {
                return None;
            }
            self.pending_no_jump.pop_front();
            if let Some(step) = self.execute_no_jump(id, php) {
                return Some(step);
            }
        }
        while let Some(&id) = self.queue.first() {
            let entry = self.table.get(&id)?;
            if entry.event.prt > php {
                return None;
            }
            if entry.event.active_at(php) && !entry.resolved {
                return None;
            }
            self.queue.remove(0);
            if !entry.event.active_at(php) {
                continue;
            }
            if let Some(step) = self.execute(id, php) {
                return Some(step);
            }
        }
        None
    }

    fn execute(&mut self, id: u64, prta: Duration) -> Option<AltStep> {
        let entry = self.table.get_mut(&id)?;
        if !entry.resolved || (entry.event.execute_once && entry.count > 0) {
            return None;
        }
        let duration = apda(&entry.event, entry.apd, prta);
        if duration == Some(Duration::ZERO) {
            return None;
        }
        entry.count += 1;
        entry.prta = Some(prta);
        self.entered.insert(id);
        let late = prta.saturating_sub(entry.event.prt);
        let start_offset = if entry.event.kind == AltKind::Replace && entry.event.start_with_offset
        {
            late
        } else {
            Duration::ZERO
        };
        self.playing = Some(Playing {
            event: entry.event.clone(),
            prta,
            apda: duration,
            apd: entry.apd,
            resume_at: None,
        });
        Some(AltStep::Execute {
            id,
            kind: entry.event.kind,
            uri: entry.event.uri.clone(),
            prta,
            start_offset,
            duration,
        })
    }

    /// A no-jump execution after a seek past the event (owner decision
    /// 2026-12-11): the alternative content plays from its start for the
    /// duration an on-time execution would allow (`min(APD, APDmax)`, clip
    /// arithmetic not applied), and the main presentation resumes at the
    /// seek target.
    fn execute_no_jump(&mut self, id: u64, prta: Duration) -> Option<AltStep> {
        let entry = self.table.get_mut(&id)?;
        if !entry.resolved || (entry.event.execute_once && entry.count > 0) {
            return None;
        }
        let duration = apda(&entry.event, entry.apd, entry.event.prt);
        if duration == Some(Duration::ZERO) {
            return None;
        }
        entry.count += 1;
        entry.prta = Some(prta);
        self.entered.insert(id);
        self.playing = Some(Playing {
            event: entry.event.clone(),
            prta,
            apda: duration,
            apd: entry.apd,
            resume_at: Some(self.seek_target),
        });
        Some(AltStep::Execute {
            id,
            kind: entry.event.kind,
            uri: entry.event.uri.clone(),
            prta,
            start_offset: Duration::ZERO,
            duration,
        })
    }

    /// The alternative presentation ended after `played` (its end,
    /// an error or the user: APDE), whichever is first with APDA.
    pub fn on_alt_ended(
        &mut self,
        played: Duration,
        window: Option<LiveWindow>,
    ) -> Option<AltStep> {
        let p = self.playing.as_ref()?;
        let played = p.apda.map_or(played, |a| a.min(played));
        self.finish(played, window)
    }

    fn finish(&mut self, played: Duration, window: Option<LiveWindow>) -> Option<AltStep> {
        let p = self.playing.take()?;
        let at = p
            .resume_at
            .unwrap_or_else(|| resumption(&p.event, p.prta, played, window));
        self.reset_queue(at);
        Some(AltStep::Resume { id: p.event.id, at })
    }

    /// 5.16.2.2.7: a seek starts at `from`; the queue is emptied, an
    /// alternative presentation playing is abandoned, and the playhead will
    /// enter whatever interval it lands in anew.
    pub fn on_seek_start(&mut self, from: Duration) {
        self.queue.clear();
        self.entered.clear();
        self.pending_no_jump.clear();
        self.playing = None;
        self.seeking = Some(from);
    }

    /// 5.16.2.2.7: the seek ended at `to`. The no-jump events a forward
    /// seek skipped (`from <= PRT` and `EAP <= to`) are executed at `to`:
    /// with `@noJump` 1 every one, in PRT order, one after the other; with 2
    /// only the latest. One that is not resolved yet waits for its
    /// alternative MPD ([`Self::due_resolutions`] names it). Then the queue
    /// is reset and the playhead processed.
    pub fn on_seek_end(&mut self, to: Duration) -> Option<AltStep> {
        let from = self.seeking.take()?;
        let mut skipped: Vec<(Duration, u64, i64)> = self
            .table
            .values()
            .filter(|e| matches!(e.event.no_jump, NO_JUMP_ALL | NO_JUMP_LATEST))
            .filter(|e| from <= e.event.prt && e.event.eap.is_some_and(|eap| eap <= to))
            .filter(|e| !e.event.execute_once || e.count == 0)
            .map(|e| (e.event.prt, e.event.id, e.event.no_jump))
            .collect();
        skipped.sort_unstable();
        if skipped.iter().any(|s| s.2 == NO_JUMP_LATEST) {
            skipped = skipped.split_off(skipped.len() - 1);
        }
        self.pending_no_jump = skipped.into_iter().map(|(_, id, _)| id).collect();
        self.seek_target = to;
        self.reset_queue(to);
        self.on_playhead(to)
    }

    /// E.c of event `id`.
    #[must_use]
    pub fn execution_count(&self, id: u64) -> Option<u32> {
        self.table.get(&id).map(|e| e.count)
    }

    /// PRTA - PRT of `id` as known at playhead `php`: the last execution's,
    /// else the one an execution now would have, `max(php - PRT, 0)`, while
    /// the event is not past its active interval (5.16.2.2.6 NOTE 6 lets
    /// the client predict it for the request of the alternative MPD).
    #[must_use]
    pub fn execution_delta_at(&self, id: u64, php: Duration) -> Option<Duration> {
        let e = self.table.get(&id)?;
        if let Some(p) = e.prta {
            return Some(p.saturating_sub(e.event.prt));
        }
        e.event
            .before_end(php)
            .then(|| php.saturating_sub(e.event.prt))
    }

    /// APDA of `id`: of the playing presentation, else of an execution at
    /// PRT.
    #[must_use]
    pub fn expected_duration(&self, id: u64) -> Option<Duration> {
        if let Some(p) = self.playing.as_ref().filter(|p| p.event.id == id) {
            return p.apda;
        }
        let e = self.table.get(&id)?;
        if !e.resolved {
            return None;
        }
        apda(&e.event, e.apd, e.event.prt)
    }

    /// The Annex I.4 value of a `urn:mpeg:dash:state:` identifier this
    /// scheduler knows (`execution-delta#id`, `expected-duration#id`,
    /// `execution-count#id`), with Table I.5's unknown values; `None` for
    /// any other identifier. Pass it as the
    /// [`State`](crate::mpd::urls::State) of
    /// [`alternative_mpd_request_params`](crate::mpd::urls::alternative_mpd_request_params).
    /// `php` is the main playhead when the request is made, from which an
    /// `execution-delta` not yet executed is predicted.
    #[must_use]
    pub fn state(&self, identifier: &str, php: Duration) -> Option<String> {
        let rest = identifier.strip_prefix(STATE_PREFIX)?;
        let id = |s: &str| s.parse::<u64>().ok();
        if let Some(n) = rest.strip_prefix(STATE_EXECUTION_DELTA) {
            return Some(
                id(n)
                    .and_then(|i| self.execution_delta_at(i, php))
                    .map_or_else(|| UNKNOWN_DELTA.to_owned(), seconds),
            );
        }
        if let Some(n) = rest.strip_prefix(STATE_EXPECTED_DURATION) {
            return Some(
                id(n)
                    .and_then(|i| self.expected_duration(i))
                    .map_or_else(|| UNKNOWN.to_owned(), seconds),
            );
        }
        if let Some(n) = rest.strip_prefix(STATE_EXECUTION_COUNT) {
            return Some(
                id(n)
                    .and_then(|i| self.execution_count(i))
                    .map_or_else(|| UNKNOWN.to_owned(), |c| c.to_string()),
            );
        }
        None
    }
}

#[cfg(test)]
#[path = "alt_mpd_tests.rs"]
mod tests;
