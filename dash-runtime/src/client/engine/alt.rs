//! Executing Alternative MPD events (ISO/IEC 23009-1:2026 5.16) inside the
//! client: the scheduler of `crate::alt_mpd` decides, this module fetches
//! the alternative MPD, plays it through a second client whose ids live in
//! their own range, and returns to the main presentation with
//! [`DashClient::seek_to`].
//!
//! The playhead (PHP of Table 57) is the start of the next Media Segment the
//! main presentation would request: segments at or past the PRT of a queued
//! event are held back, and the event executes once everything before it is
//! delivered, so the host receives one stream with a
//! [`Output::Discontinuity`] at each switch.
//!
//! The alternative MPD URL is `@uri` resolved against the MPD URL, with the
//! Annex I `altmpd` parameters of the MPD, Period and `EventStream` levels;
//! the `urn:mpeg:dash:state:` identifiers are the scheduler's (I.4.2). The
//! alternative presentation's duration APD is `@mediaPresentationDuration`
//! (else the end of its last Period) for a static MPD and unbounded for a
//! dynamic one; MPD anchors (C.4) in `@uri` are not applied.

use std::collections::{BTreeMap, BTreeSet};

use super::*;
use crate::alt_mpd::{AltEvent, AltScheduler, AltStep, LiveWindow, SCHEME_INSERT, SCHEME_REPLACE};
use crate::mpd::urls::{REQUEST_ALT_MPD, alternative_mpd_request_params};

/// The id range of the client playing an alternative presentation: its
/// `RepId`s, `UtcId`s and imported-MPD ids start here, so the main client
/// routes each answer by its id alone.
pub(crate) const ALT_ID_BASE: u32 = 1 << (u32::BITS - 2);

/// The alternative presentation being played.
pub(super) struct Playing {
    pub(super) id: u64,
    period: usize,
    pub(super) child: Box<DashClient>,
    /// ASO, microseconds into the alternative presentation.
    start_us: i128,
    /// APDA, when bounded.
    duration_us: Option<i128>,
}

/// Alternative MPD state of the main client.
#[derive(Default)]
pub(super) struct AltState {
    /// One scheduler per Period index holding Alternative MPD events.
    schedulers: BTreeMap<usize, AltScheduler>,
    /// Resolved alternative MPDs, by event id: the URL and the document.
    resolved: BTreeMap<u64, (Url, Vec<u8>)>,
    /// Requests in flight, by event id: the Period and the URL sent.
    fetching: BTreeMap<u64, (usize, Url)>,
    /// Event ids whose resolution failed for this execution.
    failed: BTreeSet<u64>,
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
    /// Feed the Alternative MPD event `event` of Period `period` to its
    /// scheduler (5.16.2.2.4).
    pub(super) fn receive_alt_event(
        &mut self,
        period: usize,
        event: AltEvent,
        status: Option<broadcast_dash::EventStatus>,
    ) {
        let php = self.alt_playhead(period).unwrap_or_default();
        self.alt
            .schedulers
            .entry(period)
            .or_default()
            .on_receive(event, status, php);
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

    /// The Period-relative time main segments must not reach in run `pi`:
    /// the PRT of the first queued event of its Period.
    pub(super) fn alt_gate_us(&self, pi: usize) -> Option<i128> {
        let index = self.periods.get(pi)?.index;
        self.alt.schedulers.get(&index)?.next_prt().map(micros)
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
        'periods: for (&period, sched) in &self.alt.schedulers {
            let Some(php) = self.alt_playhead(period) else {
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
                    continue;
                };
                let Some(p) = mpd.periods.get(period) else {
                    continue;
                };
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
                found = Some((period, id, url, headers));
                break 'periods;
            }
        }
        let (period, id, url, headers) = found?;
        self.alt.fetching.insert(id, (period, url.clone()));
        Some(Action::FetchAlternativeMpd { id, url, headers })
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
        let Some((period, url)) = self.alt.fetching.remove(&id) else {
            return Err(Error::UnrequestedAlternativeMpd { id });
        };
        let sched = self.alt.schedulers.entry(period).or_default();
        match Mpd::parse_with(bytes, &self.cfg.limits) {
            Ok(alt) => {
                let apd = match alt.kind {
                    PresentationType::Dynamic => None,
                    _ => alt
                        .media_presentation_duration
                        .or_else(|| period_timings(&alt).last().and_then(|t| t.end)),
                };
                sched.on_resolved(id, apd);
                self.alt.resolved.insert(id, (url, bytes.to_vec()));
            }
            Err(_) => {
                sched.on_resolution_failed(id);
                self.alt.failed.insert(id);
                self.notice_once(Notice::AlternativeMpdFailed);
            }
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
        if let Some((period, _)) = self.alt.fetching.remove(&id) {
            if let Some(s) = self.alt.schedulers.get_mut(&period) {
                s.on_resolution_failed(id);
            }
            self.alt.failed.insert(id);
            self.notice_once(Notice::AlternativeMpdFailed);
        }
    }

    /// Execute the event due at the main playhead, once everything before
    /// it is delivered (5.16.2.2.5 step 2).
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
        let Some(sched) = self.alt.schedulers.get(&period) else {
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
        let step = self
            .alt
            .schedulers
            .get_mut(&period)
            .and_then(|s| s.on_playhead(php));
        self.alt_start(period, step, now);
    }

    /// Start playing the alternative presentation `step` names.
    fn alt_start(&mut self, period: usize, step: Option<AltStep>, now: Instant) {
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
            if let Some(s) = this.alt.schedulers.get_mut(&period) {
                s.on_start_failed(id);
            }
            this.notice_once(Notice::AlternativeMpdFailed);
        };
        let Some((url, bytes)) = self.alt.resolved.get(&id).cloned() else {
            failed(self);
            return;
        };
        let mut child = DashClient::new(
            DashClientConfig::new(url, self.dash, self.cfg.clone())
                .with_damage_policy(self.damage_policy.clone()),
        );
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
        let period_start = self
            .mpd
            .as_ref()
            .and_then(|m| period_timings(m).get(period).and_then(|t| t.start))
            .unwrap_or_default();
        self.outputs.push_back(Output::AlternativeStarted {
            period,
            id,
            kind,
            uri,
            at: period_start.saturating_add(prta),
            start_offset,
            duration,
        });
        self.alt.playing = Some(Playing {
            id,
            period,
            child: Box::new(child),
            start_us,
            duration_us,
        });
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
        if !(ended || at_stop || failed) {
            return;
        }
        let played = (child.issued_end_us - p.start_us).max(0);
        let played = p.duration_us.map_or(played, |d| played.min(d));
        let (id, period) = (p.id, p.period);
        self.alt.playing = None;
        self.alt.resolved.remove(&id);
        if let Some(s) = self.alt.schedulers.get_mut(&period) {
            s.forget_resolution(id);
        }
        if failed {
            self.notice_once(Notice::AlternativeMpdFailed);
        }
        let window = self.alt_live_window(period, now);
        let Some(AltStep::Resume { at, .. }) = self
            .alt
            .schedulers
            .get_mut(&period)
            .and_then(|s| s.on_alt_ended(duration_of(played), window))
        else {
            return;
        };
        let start = period_timings(self.mpd.as_ref().expect("held while playing"))
            .get(period)
            .and_then(|t| t.start)
            .unwrap_or_default();
        let resume_at = start.saturating_add(at);
        self.outputs
            .push_back(Output::AlternativeEnded { id, resume_at });
        self.announced_tracks = None;
        self.alt_seek(resume_at, now);
    }

    /// The live main presentation's time-shift window, Period-relative.
    fn alt_live_window(&self, period: usize, now: Instant) -> Option<LiveWindow> {
        let mpd = self.mpd.as_ref()?;
        if mpd.kind != PresentationType::Dynamic {
            return None;
        }
        let utc = self.utc_now(now)?;
        let ast = i128::from(mpd.availability_start_time?.as_microsecond());
        let start = period_timings(mpd).get(period)?.start.map(micros)?;
        let edge = utc - ast - start;
        let earliest = mpd
            .time_shift_buffer_depth
            .map_or(0, |d| edge - micros(d))
            .max(0);
        Some(LiveWindow::new(duration_of(earliest), duration_of(edge)))
    }

    /// Seek the main presentation to `at` without the scheduler's seek
    /// handling (a return from an alternative presentation is not a user
    /// seek, 5.16.2.2.5).
    fn alt_seek(&mut self, at: Duration, now: Instant) {
        if self.seek_core(at, now).is_err() {
            self.notice_once(Notice::AlternativeMpdFailed);
        }
    }

    /// Route a resource answer to the alternative client when its id is in
    /// that client's range.
    pub(super) fn alt_child(&mut self, rep: u32) -> Option<&mut DashClient> {
        if rep < ALT_ID_BASE || self.id_base >= ALT_ID_BASE {
            return None;
        }
        self.alt.playing.as_mut().map(|p| p.child.as_mut())
    }

    /// The scheduler side of a user seek (5.16.2.2.7): the queue empties at
    /// `from` and a no-jump event the seek passed executes at `to` (both
    /// Period-relative).
    pub(super) fn alt_on_seek(
        &mut self,
        period: usize,
        from: Duration,
        to: Duration,
        now: Instant,
    ) {
        self.alt.playing = None;
        self.alt.failed.clear();
        let Some(sched) = self.alt.schedulers.get_mut(&period) else {
            return;
        };
        sched.on_seek_start(from);
        let step = sched.on_seek_end(to);
        self.alt_start(period, step, now);
    }

    /// Where a user seek starts: the Period and the Period-relative start
    /// of the latest Media Segment requested.
    pub(super) fn alt_seek_origin(&self) -> Option<(usize, Duration)> {
        let run = self.periods.last()?;
        Some((run.index, duration_of(self.issued_us - run.start_us)))
    }
}
