//! Executing Alternative MPD events (ISO/IEC 23009-1:2026 5.16) inside the
//! client: the scheduler of `crate::alt_mpd` decides, this module fetches
//! the alternative MPD, plays it through a second client whose ids live in
//! their own range, and returns to the main presentation with
//! [`DashClient::seek_to`].
//!
//! Main segments that start at or past the PRT of a queued event are held
//! back. Once the event's alternative MPD is resolved, main samples whose
//! presentation time reaches PRT are cut from the output, so the event
//! executes at PRT (PRTA = PRT) or, for a join or seek inside its active
//! interval, at the entry point; the return lands on the segment holding RT
//! and the samples before RT are cut, so the host receives one stream with
//! no repeated media and a [`Output::Discontinuity`] at each switch.
//!
//! Schedulers are keyed by Period identity (`Period@id`, else PeriodStart),
//! which survives live MPD updates that renumber Periods.
//!
//! The alternative MPD URL is `@uri` resolved against the MPD URL, with the
//! Annex I `altmpd` parameters of the MPD, Period and `EventStream` levels;
//! the `urn:mpeg:dash:state:` identifiers are the scheduler's (I.4.2). The
//! alternative presentation's duration APD is `@mediaPresentationDuration`
//! (else the end of its last Period) for a static MPD and unbounded for a
//! dynamic one; MPD anchors (C.4) in `@uri` are not applied. An MPD update
//! during the alternative presentation that changes its APDA moves its end,
//! and ends it at once when the new end has passed (5.16.2.2.4 NOTE 1).

use std::collections::{BTreeMap, BTreeSet};

use super::*;
use crate::alt_mpd::{AltEvent, AltScheduler, AltStep, LiveWindow, SCHEME_INSERT, SCHEME_REPLACE};
use crate::mpd::urls::{REQUEST_ALT_MPD, alternative_mpd_request_params};

/// The id range of the client playing an alternative presentation: its
/// `RepId`s, `UtcId`s and imported-MPD ids start here, so the main client
/// routes each answer by its id alone.
pub(crate) const ALT_ID_BASE: u32 = 1 << (u32::BITS - 2);

/// A Period's identity across MPD updates.
pub(super) type PeriodKey = String;

const KEY_ID: &str = "id:";
const KEY_START: &str = "start:";

/// `Period@id`, else its PeriodStart in microseconds; also the latter for a
/// Period with the `@id` of one before it.
pub(super) fn period_key(mpd: &Mpd, index: usize) -> Option<PeriodKey> {
    let id = mpd.periods.get(index)?.id.as_ref();
    match id.filter(|_| mpd.periods[..index].iter().all(|p| p.id.as_ref() != id)) {
        Some(id) => Some(format!("{KEY_ID}{id}")),
        None => start_key(mpd, index),
    }
}

fn start_key(mpd: &Mpd, index: usize) -> Option<PeriodKey> {
    period_timings(mpd)
        .get(index)?
        .start
        .map(|s| format!("{KEY_START}{}", duration_micros(s)))
}

fn period_index(mpd: &Mpd, key: &str) -> Option<usize> {
    (0..mpd.periods.len()).find(|&i| period_key(mpd, i).as_deref() == Some(key))
}

/// The alternative presentation being played.
pub(super) struct Playing {
    pub(super) id: u64,
    key: PeriodKey,
    pub(super) child: Box<DashClient>,
    /// ASO, microseconds into the alternative presentation.
    start_us: i128,
    /// A no-jump execution returns to the seek target, not to RT.
    resume_at: Option<Duration>,
    /// APDA, when bounded.
    duration_us: Option<i128>,
    /// An MPD update moved the end behind the playhead.
    terminate: bool,
}

/// Alternative MPD state of the main client.
#[derive(Default)]
pub(super) struct AltState {
    /// One scheduler per Period holding Alternative MPD events.
    schedulers: BTreeMap<PeriodKey, AltScheduler>,
    /// Resolved alternative MPDs, by event id: the URL and the document.
    resolved: BTreeMap<u64, (Url, Vec<u8>)>,
    /// Requests in flight, by event id: the Period and the URL sent.
    fetching: BTreeMap<u64, (PeriodKey, Url)>,
    /// Event ids whose resolution failed for this execution.
    failed: BTreeSet<u64>,
    /// Requests made for each event's alternative MPD in this execution.
    attempts: BTreeMap<u64, u32>,
    /// The presentation time of the last user seek: where a no-jump
    /// execution returns.
    seek_target: Option<Duration>,
    pub(super) playing: Option<Playing>,
}

impl AltState {
    /// The alternative client, when one plays.
    pub(super) fn playing_child(&self) -> Option<&DashClient> {
        self.playing.as_ref().map(|p| p.child.as_ref())
    }
}

fn micros(d: Duration) -> i128 {
    duration_micros(d)
}

fn duration_of(us: i128) -> Duration {
    Duration::from_micros(u64::try_from(us.max(0)).unwrap_or(u64::MAX))
}

impl DashClient {
    fn key_of(&self, index: usize) -> Option<PeriodKey> {
        period_key(self.mpd.as_ref()?, index)
    }

    /// Feed the Alternative MPD event `event` of Period `period` to its
    /// scheduler (5.16.2.2.4).
    pub(super) fn receive_alt_event(
        &mut self,
        period: usize,
        event: AltEvent,
        status: Option<broadcast_dash::EventStatus>,
    ) {
        let Some(key) = self.key_of(period) else {
            return;
        };
        let php = self.alt_playhead(period).unwrap_or_default();
        let id = event.id;
        let known = self
            .alt
            .schedulers
            .get(&key)
            .is_some_and(|s| s.uri_of(id).is_some());
        if !known && self.alt_event_count() >= self.dash.max_alternative_events {
            self.notice_once(Notice::AlternativeMpdFailed);
            return;
        }
        let sched = self.alt.schedulers.entry(key).or_default();
        let new_uri = status == Some(broadcast_dash::EventStatus::Update)
            && sched.uri_of(id).is_some_and(|u| u != event.uri);
        sched.on_receive(event, status, php);
        if new_uri {
            self.alt.resolved.remove(&id);
            self.alt.failed.remove(&id);
            self.alt.attempts.remove(&id);
        }
    }

    #[must_use]
    pub(super) fn alt_event_count(&self) -> usize {
        self.alt
            .schedulers
            .values()
            .map(AltScheduler::table_len)
            .sum()
    }

    /// Give the state of a Period known by its start the key it has now that
    /// the Period of the same `@id` before it has left the MPD.
    pub(super) fn rename_alt_periods(&mut self) {
        let Some(mpd) = self.mpd.as_ref() else {
            return;
        };
        for index in 0..mpd.periods.len() {
            let (Some(old), Some(new)) = (start_key(mpd, index), period_key(mpd, index)) else {
                continue;
            };
            let Some(sched) = self.alt.schedulers.remove(&old) else {
                continue;
            };
            self.alt.schedulers.insert(new.clone(), sched);
            self.alt.fetching.retain(|_, (key, _)| *key != new);
            for (key, _) in self.alt.fetching.values_mut() {
                if *key == old {
                    *key = new.clone();
                }
            }
            if let Some(p) = self.alt.playing.as_mut().filter(|p| p.key == old) {
                p.key = new;
            }
        }
    }

    /// Drop the state of Periods and events the new MPD no longer names. An
    /// event still playing keeps its state until the alternative ends.
    pub(super) fn prune_alt_events(
        &mut self,
        periods: &BTreeSet<PeriodKey>,
        events: &BTreeSet<u64>,
    ) {
        let playing = self.alt.playing.as_ref().map(|p| p.id);
        self.alt.schedulers.retain(|key, _| periods.contains(key));
        for sched in self.alt.schedulers.values_mut() {
            sched.prune(events, playing);
        }
        self.alt
            .resolved
            .retain(|id, _| events.contains(id) || playing == Some(*id));
        self.alt.failed.retain(|id| events.contains(id));
        self.alt.attempts.retain(|id, _| events.contains(id));
        self.alt
            .fetching
            .retain(|id, (key, _)| periods.contains(key) && events.contains(id));
    }

    /// The main playhead in Period `period`: the start of the next Media
    /// Segment of the run playing it, Period-relative.
    fn alt_playhead(&self, period: usize) -> Option<Duration> {
        let run = self.periods.iter().rev().find(|r| r.index == period)?;
        let mut best: Option<i128> = None;
        for lane in &run.lanes {
            let Some(rep) = lane.current() else { continue };
            if !rep.joined {
                return None;
            }
            let Some(plan) = rep.plan.as_ref() else {
                continue;
            };
            let start = match plan.get(rep.next_issue) {
                Ok(Some(s)) => s.start.as_micros(),
                _ => continue,
            };
            best = Some(best.map_or(start, |b: i128| b.min(start)));
        }
        best.map(duration_of)
    }

    fn scheduler_of_run(&self, pi: usize) -> Option<&AltScheduler> {
        let key = self.key_of(self.periods.get(pi)?.index)?;
        self.alt.schedulers.get(&key)
    }

    /// The Period-relative time main segments must not reach in run `pi`:
    /// the PRT of the first queued event of its Period. Once that event is
    /// resolved, the run's samples from PRT on are cut from the output.
    pub(super) fn alt_gate_us(&mut self, pi: usize) -> Option<i128> {
        let sched = self.scheduler_of_run(pi)?;
        let gate = sched.next_prt().map(micros)?;
        if sched
            .next_id()
            .is_some_and(|id| self.alt.resolved.contains_key(&id))
        {
            let run = &mut self.periods[pi];
            run.trim_until_us = Some(gate.max(run.entry_us.unwrap_or(0)));
        }
        Some(gate)
    }

    /// Whether an alternative presentation is playing.
    #[must_use]
    pub fn alternative_playing(&self) -> bool {
        self.alt.playing.is_some()
    }

    /// The request for the next alternative MPD to resolve (5.16.2.2.6), if
    /// one is due.
    pub(super) fn alt_resolution_action(&mut self) -> Option<Action> {
        if self.alt.playing.is_some() {
            return None;
        }
        let mpd = self.mpd.as_ref()?;
        let document = self.doc_url.as_ref()?;
        let mut found = None;
        let mut unusable = Vec::new();
        'periods: for (key, sched) in &self.alt.schedulers {
            let Some(index) = period_index(mpd, key) else {
                continue;
            };
            let Some(php) = self.alt_playhead(index) else {
                continue;
            };
            for (id, uri) in sched.due_resolutions(php) {
                if self.alt.fetching.contains_key(&id)
                    || self.alt.resolved.contains_key(&id)
                    || self.alt.failed.contains(&id)
                {
                    continue;
                }
                let Ok(base) = document.join(&uri) else {
                    unusable.push((key.clone(), id));
                    continue;
                };
                let p = &mpd.periods[index];
                let stream = p.event_streams.iter().find(|s| {
                    matches!(s.scheme_id_uri.as_str(), SCHEME_INSERT | SCHEME_REPLACE)
                        && s.events.iter().any(|e| e.id == Some(id))
                });
                let state = |name: &str| sched.state(name, php);
                let params = stream.and_then(|s| {
                    alternative_mpd_request_params(mpd, p, s, self.mpd_query.as_deref(), &state)
                        .ok()
                });
                let (url, headers) = match params {
                    Some(all) => {
                        let chosen = all.for_request(REQUEST_ALT_MPD, &base, document);
                        let url = chosen
                            .query()
                            .filter(|q| !q.is_empty())
                            .and_then(|q| Url::parse(&append_query(base.as_str(), &q)).ok())
                            .unwrap_or_else(|| base.clone());
                        (url, chosen.headers())
                    }
                    None => (base, Vec::new()),
                };
                if self.policy_url(url.clone()).is_err() {
                    unusable.push((key.clone(), id));
                    continue;
                }
                found = Some((key.clone(), id, url, headers));
                break 'periods;
            }
        }
        for (key, id) in unusable {
            self.alt_resolution_failed(&key, id);
        }
        let (key, id, url, headers) = found?;
        self.alt.fetching.insert(id, (key, url.clone()));
        Some(Action::FetchAlternativeMpd { id, url, headers })
    }

    fn alt_resolution_failed(&mut self, key: &str, id: u64) {
        let attempts = self.alt.attempts.entry(id).or_default();
        *attempts += 1;
        if *attempts < self.dash.alternative_mpd_attempts {
            return;
        }
        self.alt.attempts.remove(&id);
        if let Some(s) = self.alt.schedulers.get_mut(key) {
            s.on_resolution_failed(id);
        }
        self.alt.failed.insert(id);
        self.notice_once(Notice::AlternativeMpdFailed);
    }

    /// After the main queue ran dry: request a due alternative MPD, execute
    /// a due event, or hand out the alternative client's next fetch.
    pub(super) fn alt_after_fill(&mut self, now: Instant) -> Option<Action> {
        if self.alt.playing.is_none() {
            if let Some(a) = self.alt_resolution_action() {
                return Some(a);
            }
            self.alt_try_execute(now);
        }
        let p = self.alt.playing.as_mut()?;
        let id = p.id;
        let action = p.child.poll(now).map(|a| match a {
            Action::FetchMpd { url, headers, .. } => {
                Action::FetchAlternativeMpd { id, url, headers }
            }
            other => other,
        });
        self.alt_drain(now);
        action
    }

    /// Deliver the alternative MPD of event `id` (an answer to
    /// [`Action::FetchAlternativeMpd`]).
    ///
    /// # Errors
    /// [`Error::UnrequestedAlternativeMpd`] when no such request is
    /// outstanding.
    pub fn on_alternative_mpd(&mut self, id: u64, bytes: &[u8], now: Instant) -> Result<()> {
        if let Some(p) = self.alt.playing.as_mut().filter(|p| p.id == id) {
            let r = p.child.on_mpd(bytes, now);
            self.alt_drain(now);
            return r;
        }
        let Some((key, url)) = self.alt.fetching.remove(&id) else {
            return Err(Error::UnrequestedAlternativeMpd { id });
        };
        match Mpd::parse_with(bytes, &self.cfg.limits) {
            Ok(alt) => {
                let apd = match alt.kind {
                    PresentationType::Dynamic => None,
                    _ => alt
                        .media_presentation_duration
                        .or_else(|| period_timings(&alt).last().and_then(|t| t.end)),
                };
                self.alt
                    .schedulers
                    .entry(key)
                    .or_default()
                    .on_resolved(id, apd);
                self.alt.attempts.remove(&id);
                self.alt.resolved.insert(id, (url, bytes.to_vec()));
            }
            Err(_) => self.alt_resolution_failed(&key, id),
        }
        Ok(())
    }

    /// The request for the alternative MPD of event `id` failed: the event
    /// is not executed (5.16.2.2.1 step 2).
    pub fn on_alternative_mpd_failure(&mut self, id: u64, failure: Failure, now: Instant) {
        if let Some(p) = self.alt.playing.as_mut().filter(|p| p.id == id) {
            p.child.on_mpd_failure(failure, now);
            p.child.retry_mpd(now);
            return;
        }
        if let Some((key, _)) = self.alt.fetching.remove(&id) {
            self.alt_resolution_failed(&key, id);
        }
    }

    /// Execute the event due at the main playhead, once everything before
    /// it is delivered (5.16.2.2.5 step 2); no-jump events a seek skipped
    /// come first, whatever Period they belong to (5.16.2.2.7). When the
    /// due event does not execute, the cut at its PRT is released.
    pub(super) fn alt_try_execute(&mut self, now: Instant) {
        if self.alt.playing.is_some() || self.outstanding != 0 {
            return;
        }
        let Some(pi) = self.periods.len().checked_sub(1) else {
            return;
        };
        let period = self.periods[pi].index;
        let Some(php) = self.alt_playhead(period) else {
            return;
        };
        let skipped = self
            .alt
            .schedulers
            .iter()
            .find(|(_, s)| s.has_pending_no_jump())
            .map(|(k, s)| (k.clone(), s.next_id()));
        if let Some((key, next)) = skipped {
            if next.is_some_and(|id| self.alt.fetching.contains_key(&id)) {
                return;
            }
            let step = self
                .alt
                .schedulers
                .get_mut(&key)
                .and_then(|s| s.on_playhead(php));
            let resume = self.alt.seek_target;
            if step.is_some() {
                self.alt_start(key, step, now, resume);
            }
            return;
        }
        let Some(key) = self.key_of(period) else {
            return;
        };
        let Some(sched) = self.alt.schedulers.get(&key) else {
            return;
        };
        let Some(prt) = sched.next_prt() else {
            return;
        };
        if prt > php {
            return;
        }
        if sched
            .next_id()
            .is_some_and(|id| self.alt.fetching.contains_key(&id))
        {
            return;
        }
        let prta = prt.max(duration_of(self.periods[pi].entry_us.unwrap_or(0)));
        let step = self
            .alt
            .schedulers
            .get_mut(&key)
            .and_then(|s| s.on_playhead(prta));
        if step.is_none() {
            self.alt_release_cut(now);
            return;
        }
        self.alt_start(key, step, now, None);
    }

    /// The event at the cut did not execute: stop cutting, and when samples
    /// past the cut were already dropped, fetch them again from the cut.
    fn alt_release_cut(&mut self, now: Instant) {
        let Some(run) = self.periods.last_mut() else {
            return;
        };
        let Some(until) = run.trim_until_us.take() else {
            return;
        };
        if core::mem::take(&mut run.cut_dropped) {
            let at = duration_of(run.start_us + until);
            if self.seek_core(at, now).is_err() {
                self.notice_once(Notice::AlternativeMpdFailed);
            }
        }
    }

    /// Start playing the alternative presentation `step` names.
    fn alt_start(
        &mut self,
        key: PeriodKey,
        step: Option<AltStep>,
        now: Instant,
        resume_at: Option<Duration>,
    ) {
        let Some(AltStep::Execute {
            id,
            start_offset,
            duration,
            kind,
            uri,
            prta,
        }) = step
        else {
            return;
        };
        let failed = |this: &mut Self| {
            if let Some(s) = this.alt.schedulers.get_mut(&key) {
                s.on_start_failed(id);
            }
            this.notice_once(Notice::AlternativeMpdFailed);
            this.alt_release_cut(now);
        };
        let Some((url, bytes)) = self.alt.resolved.get(&id).cloned() else {
            failed(self);
            return;
        };
        let mut child = DashClient::new(
            DashClientConfig::new(url, self.dash, self.cfg.clone())
                .with_damage_policy(self.damage_policy.clone()),
        );
        child.policy_doc = self.policy_doc.clone().or_else(|| self.doc_url.clone());
        child.id_base = ALT_ID_BASE;
        child.next_rep = ALT_ID_BASE;
        child.next_utc_id = ALT_ID_BASE;
        child.clock = self.clock;
        child.cmcd_session = self.cmcd_session.clone();
        child.cmcd_host = self.cmcd_host.clone();
        let _ = child.poll(now);
        let start_us = micros(start_offset);
        let started = child.on_mpd(&bytes, now).is_ok()
            && !child.stopped()
            && (start_us == 0 || child.seek_core(start_offset, now).is_ok());
        if !started {
            failed(self);
            return;
        }
        let duration_us = duration.map(micros);
        child.stop_at_us = duration_us.map(|d| start_us.saturating_add(d));
        self.discontinuity();
        let mpd = self.mpd.as_ref();
        let index = mpd.and_then(|m| period_index(m, &key)).unwrap_or_default();
        let period_start = mpd
            .and_then(|m| period_timings(m).get(index).and_then(|t| t.start))
            .unwrap_or_default();
        self.outputs.push_back(Output::AlternativeStarted {
            period: index,
            id,
            kind,
            uri,
            at: period_start.saturating_add(prta),
            start_offset,
            duration,
        });
        self.alt.playing = Some(Playing {
            id,
            key,
            child: Box::new(child),
            start_us,
            resume_at,
            duration_us,
            terminate: false,
        });
        self.alt_drain(now);
    }

    /// After an MPD update: apply a changed APDA of the playing event
    /// (5.16.2.2.4 step 2), moving the alternative presentation's end, or
    /// ending it at once when that end is already behind (NOTE 1).
    pub(super) fn alt_apply_update(&mut self, now: Instant) {
        let Some(p) = self.alt.playing.as_mut() else {
            return;
        };
        let Some(sched) = self.alt.schedulers.get(&p.key) else {
            return;
        };
        let apda = sched.expected_duration(p.id).map(micros);
        if apda == p.duration_us {
            return;
        }
        p.duration_us = apda;
        p.child.stop_at_us = apda.map(|d| p.start_us.saturating_add(d));
        let elapsed = p.child.issued_us - p.start_us;
        if apda.is_some_and(|d| elapsed >= d) {
            p.terminate = true;
        }
        self.alt_drain(now);
    }

    /// Move the alternative client's outputs to the main queue and, once it
    /// is done, return to the main presentation (5.16.2.2.5 step 1).
    pub(super) fn alt_drain(&mut self, now: Instant) {
        let Some(p) = self.alt.playing.as_mut() else {
            return;
        };
        let mut failed = false;
        while let Some(o) = p.child.next_output() {
            match o {
                Output::EndOfStream => {}
                Output::Fatal(_) => failed = true,
                other => {
                    self.last_was_discontinuity = matches!(other, Output::Discontinuity);
                    self.outputs.push_back(other);
                }
            }
        }
        let child = &p.child;
        let ended = child.presentation_ended() || child.stopped();
        let at_stop = child.stop_reached && child.outstanding == 0 && child.queue.is_empty();
        if !(ended || at_stop || failed || p.terminate) {
            return;
        }
        let played = (child.issued_end_us - p.start_us).max(0);
        let played = p.duration_us.map_or(played, |d| played.min(d));
        let (id, key, no_jump_return) = (p.id, p.key.clone(), p.resume_at);
        self.alt.playing = None;
        self.alt.resolved.remove(&id);
        if let Some(s) = self.alt.schedulers.get_mut(&key) {
            s.forget_resolution(id);
        }
        if failed {
            self.notice_once(Notice::AlternativeMpdFailed);
        }
        let Some(index) = self.mpd.as_ref().and_then(|m| period_index(m, &key)) else {
            return;
        };
        let window = self.alt_live_window(index, now);
        let Some(AltStep::Resume { at, .. }) = self
            .alt
            .schedulers
            .get_mut(&key)
            .and_then(|s| s.on_alt_ended(duration_of(played), window))
        else {
            return;
        };
        let start = self
            .mpd
            .as_ref()
            .and_then(|m| period_timings(m).get(index).and_then(|t| t.start))
            .unwrap_or_default();
        let mut resume_at = no_jump_return.unwrap_or_else(|| start.saturating_add(at));
        let live = self.is_live_mpd();
        if live && let Some((earliest, latest)) = self.seek_bounds(now) {
            if let Some(l) = latest {
                resume_at = resume_at.min(l);
            }
            if let Some(e) = earliest {
                resume_at = resume_at.max(e);
            }
        }
        self.outputs
            .push_back(Output::AlternativeEnded { id, resume_at });
        self.announced_tracks = None;
        match self.seek_core(resume_at, now) {
            Ok(_) => {}
            Err(Error::SeekOutOfRange {
                latest: Some(end), ..
            }) if resume_at >= end && !live => {
                self.outputs.push_back(Output::EndOfStream);
                self.phase = Phase::Ended;
            }
            Err(_) => self.notice_once(Notice::AlternativeMpdFailed),
        }
    }

    /// The live main presentation's time-shift window, Period-relative.
    fn alt_live_window(&self, period: usize, now: Instant) -> Option<LiveWindow> {
        let mpd = self.mpd.as_ref()?;
        if mpd.kind != PresentationType::Dynamic {
            return None;
        }
        let start = period_timings(mpd).get(period)?.start?;
        let (earliest, latest) = self.seek_bounds(now)?;
        Some(LiveWindow::new(
            earliest.unwrap_or_default().saturating_sub(start),
            latest?.saturating_sub(start),
        ))
    }

    /// Route a resource answer to the alternative client when its id is in
    /// that client's range.
    pub(super) fn alt_child(&mut self, rep: u32) -> Option<&mut DashClient> {
        if rep < ALT_ID_BASE || self.id_base >= ALT_ID_BASE {
            return None;
        }
        self.alt.playing.as_mut().map(|p| p.child.as_mut())
    }

    /// The scheduler side of a user seek (5.16.2.2.7): an alternative
    /// presentation playing is abandoned; every Period's scheduler empties
    /// its queue; the no-jump events the seek passed in the origin Period
    /// (from `from` to its end, when the seek left it) and in the target
    /// Period (from `from` or its start to `to`) run first, then the main
    /// presentation continues at the seek target `at`.
    pub(super) fn alt_on_seek(
        &mut self,
        origin: Option<(usize, Duration)>,
        period: usize,
        to: Duration,
        at: Duration,
        now: Instant,
    ) {
        if let Some(p) = self.alt.playing.take() {
            self.alt.resolved.remove(&p.id);
            if let Some(s) = self.alt.schedulers.get_mut(&p.key) {
                s.forget_resolution(p.id);
            }
        }
        self.alt.failed.clear();
        self.alt.attempts.clear();
        self.alt.seek_target = Some(at);
        let target = self.key_of(period);
        let origin_key = origin.and_then(|(p, from)| Some((p, self.key_of(p)?, from)));
        let origin_length = origin.and_then(|(p, _)| {
            let t = *self.mpd.as_ref().map(period_timings)?.get(p)?;
            Some(t.end?.saturating_sub(t.start?))
        });
        let mut first = None;
        let target_from = match origin {
            Some((p, from)) if p == period => from,
            Some((p, _)) if p > period => to,
            _ => Duration::ZERO,
        };
        for (key, sched) in &mut self.alt.schedulers {
            let (from, end) = match &origin_key {
                Some((p, k, from)) if k == key && *p < period => {
                    (*from, origin_length.unwrap_or(Duration::MAX))
                }
                _ if target.as_ref() == Some(key) => (target_from, to),
                _ => (Duration::ZERO, Duration::ZERO),
            };
            sched.on_seek_start(from);
            let step = sched.on_seek_end(end);
            if first.is_none() && step.is_some() {
                first = Some((key.clone(), step));
            }
        }
        if let Some((key, step)) = first {
            self.alt_start(key, step, now, Some(at));
        }
    }

    /// Where a user seek starts: the Period and the Period-relative end of
    /// the media output so far (the request position runs ahead of it), or
    /// the entry point when nothing was output.
    pub(super) fn alt_seek_origin(&self) -> Option<(usize, Duration)> {
        let run = self.periods.last()?;
        let at = if run.emitted_until_us > 0 {
            run.emitted_until_us
        } else {
            run.entry_us.unwrap_or(0)
        };
        Some((run.index, duration_of(at)))
    }
}

#[cfg(test)]
mod period_key_tests {
    use super::super::*;
    use super::*;
    use broadcast_core::ParseWith;

    fn mpd(starts: &[u64]) -> Mpd {
        let periods: String = starts
            .iter()
            .map(|s| format!("<Period id=\"p\" start=\"PT{s}S\"/>"))
            .collect();
        let text = format!(
            "<MPD xmlns=\"urn:mpeg:dash:schema:mpd:2011\" type=\"dynamic\" availabilityStartTime=\"2026-01-01T00:00:00Z\">{periods}</MPD>"
        );
        Mpd::parse_with(text.as_bytes(), &test_harness::limits::dash()).expect("MPD")
    }

    #[test]
    fn periods_of_one_id_keep_their_own_state_when_the_first_leaves() {
        let mut client = DashClient::new(DashClientConfig::new(
            Url::parse("http://dash.test/live.mpd").unwrap(),
            crate::client::test_support::dash_config(),
            crate::client::test_support::pull_limits(),
        ));
        let both = mpd(&[0, 60]);
        let keys: Vec<_> = (0..2).filter_map(|i| period_key(&both, i)).collect();
        assert_eq!(keys.len(), 2);
        assert_ne!(keys[0], keys[1]);
        let url = |name: &str| Url::parse(&format!("http://dash.test/{name}.mpd")).unwrap();
        client
            .alt
            .fetching
            .insert(1, (keys[0].clone(), url("first")));
        client
            .alt
            .fetching
            .insert(2, (keys[1].clone(), url("second")));
        client
            .alt
            .schedulers
            .insert(keys[1].clone(), Default::default());
        client.mpd = Some(mpd(&[60]));
        client.rename_alt_periods();
        let left = period_key(client.mpd.as_ref().unwrap(), 0).unwrap();
        assert_eq!(client.alt.fetching[&2].0, left);
        assert!(client.alt.schedulers.contains_key(&left));
        assert_eq!(client.alt.schedulers.len(), 1);
        assert_eq!(client.alt.fetching.len(), 1, "the first Period has left");
    }
}
